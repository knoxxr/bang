//! 작업(task) 제어 — 취소 신호와 끼어들 수 있는 대기 (Phase 67 토대, Phase 69에서 표면화).
//!
//! 작업 하나는 처음부터 끝까지 한 스레드에서 돈다. 그래서 "지금 작업"은 스레드 지역 변수로 충분하다.
//! 기다리는 연산(Future 조인·채널·sleep)은 기다리기 전에 무엇을 기다리는지 등록해 두고, 취소하는 쪽이
//! 그것을 두드려(poke) 깨운다 — 주기적으로 깨어나 확인하는 일이 없다.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::runtime::{kind, RuntimeError};

/// 기다리는 대상을 깨우기. 구현은 "자기 잠금을 한 번 거친 뒤 모두 깨운다" — 확인과 대기 사이에 신호를 놓치지 않는다.
pub trait Poke: Send + Sync {
    fn poke(&self);
}

/// 한 번 켜지면 기다리던 쪽이 깨어나는 신호.
#[derive(Default)]
pub struct Signal {
    on: Mutex<bool>,
    cv: Condvar,
}

impl Signal {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn set(&self) {
        *self.on.lock().unwrap_or_else(|p| p.into_inner()) = true;
        self.cv.notify_all();
    }

    /// 신호·취소·시한 중 먼저 오는 것까지 기다린다. 시한이 지났으면 false.
    pub fn wait(self: &Arc<Self>, deadline: Option<Instant>) -> Result<bool, RuntimeError> {
        let _w = waiting_on(self.clone());
        let mut g = self.on.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if *g {
                return Ok(true);
            }
            check_cancel()?;
            match deadline {
                None => g = self.cv.wait(g).unwrap_or_else(|p| p.into_inner()),
                Some(t) => {
                    let now = Instant::now();
                    if now >= t {
                        return Ok(false);
                    }
                    g = self.cv.wait_timeout(g, t - now).unwrap_or_else(|p| p.into_inner()).0;
                }
            }
        }
    }
}

impl Poke for Signal {
    fn poke(&self) {
        drop(self.on.lock().unwrap_or_else(|p| p.into_inner()));
        self.cv.notify_all();
    }
}

/// 작업 하나의 제어 상태.
#[derive(Default)]
pub struct TaskCtl {
    cancelled: AtomicBool,
    waiting: Mutex<Option<Arc<dyn Poke>>>,
}

impl TaskCtl {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    #[inline]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// 취소 요청. 작업은 다음 안전 지점(반복·호출·대기)에서 멈춘다.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let w = self.waiting.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if let Some(w) = w {
            w.poke();
        }
    }

    /// 취소 표시를 잠시 내린다 (정리 코드를 실행하는 동안).
    pub fn take_cancel(&self) -> bool {
        self.cancelled.swap(false, Ordering::SeqCst)
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<TaskCtl>>> = const { RefCell::new(None) };
}

/// 이 스레드가 실행 중인 작업을 바꾼다. 돌려받은 값이 버려지면 이전 작업으로 되돌아간다.
pub fn enter(ctl: Arc<TaskCtl>) -> EnterGuard {
    EnterGuard { prev: CURRENT.with(|c| c.borrow_mut().replace(ctl)) }
}

pub struct EnterGuard {
    prev: Option<Arc<TaskCtl>>,
}

impl Drop for EnterGuard {
    fn drop(&mut self) {
        let prev = self.prev.take();
        CURRENT.with(|c| *c.borrow_mut() = prev);
    }
}

pub fn current() -> Option<Arc<TaskCtl>> {
    CURRENT.with(|c| c.borrow().clone())
}

/// 취소 에러 (catch로 잡히지 않는다).
#[cold]
pub fn cancelled_error() -> RuntimeError {
    let mut e = RuntimeError::no_span("작업이 취소됨").with_kind(kind::CANCELLED);
    e.fatal = true;
    e
}

/// 지금 작업이 취소됐으면 에러.
pub fn check_cancel() -> Result<(), RuntimeError> {
    CURRENT.with(|c| match &*c.borrow() {
        Some(t) if t.is_cancelled() => Err(cancelled_error()),
        _ => Ok(()),
    })
}

/// 기다릴 대상을 등록하고, 스케줄러에 이 스레드가 막힌다고 알린다. 값이 버려지면 풀린다.
/// 순서가 중요하다: 등록 → (대상 잠금) → 취소 확인 → 대기.
pub fn waiting_on(what: Arc<dyn Poke>) -> WaitGuard {
    WaitGuard { _reg: on_cancel(what), _block: crate::scheduler::blocking() }
}

pub struct WaitGuard {
    _reg: CancelReg,
    _block: crate::scheduler::BlockGuard,
}

/// 지금 작업이 취소되면 두드릴 대상을 등록한다 (막히지는 않음).
pub fn on_cancel(what: Arc<dyn Poke>) -> CancelReg {
    let ctl = current();
    if let Some(c) = &ctl {
        *c.waiting.lock().unwrap_or_else(|p| p.into_inner()) = Some(what);
    }
    CancelReg { ctl }
}

pub struct CancelReg {
    ctl: Option<Arc<TaskCtl>>,
}

impl Drop for CancelReg {
    fn drop(&mut self) {
        if let Some(c) = &self.ctl {
            *c.waiting.lock().unwrap_or_else(|p| p.into_inner()) = None;
        }
    }
}

/// 취소할 수 있는 sleep.
pub fn sleep(d: Duration) -> Result<(), RuntimeError> {
    Signal::new().wait(Some(Instant::now() + d)).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_wakes_a_sleeping_task() {
        let ctl = TaskCtl::new();
        let c2 = ctl.clone();
        let t0 = Instant::now();
        let h = std::thread::spawn(move || {
            let _g = enter(c2);
            sleep(Duration::from_secs(30))
        });
        std::thread::sleep(Duration::from_millis(30));
        ctl.cancel();
        let r = h.join().unwrap();
        assert!(r.is_err_and(|e| e.kind == kind::CANCELLED && e.fatal));
        assert!(t0.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn sleep_finishes_without_a_task() {
        assert!(sleep(Duration::from_millis(5)).is_ok());
    }
}
