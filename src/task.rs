//! 작업(task) 제어 — 취소 신호와 끼어들 수 있는 대기 (Phase 67 토대, Phase 69에서 표면화).
//!
//! 작업 하나는 처음부터 끝까지 한 스레드에서 돈다. 그래서 "지금 작업"은 스레드 지역 변수로 충분하다.
//! 기다리는 연산(Future 조인·채널·sleep)은 기다리기 전에 무엇을 기다리는지 등록해 두고, 취소하는 쪽이
//! 그것을 두드려(poke) 깨운다 — 주기적으로 깨어나 확인하는 일이 없다.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Once, OnceLock, Weak};
use std::time::{Duration, Instant};

use crate::deadlock::{self, Busy, InJob, On, SleepGuard};
use crate::future::VmFuture;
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
        self.wait_as(waiting_on(self.clone()), deadline)
    }

    /// 다른 작업이 켜 줄 신호를 기다린다 (`waiting_on_tasks` 참고).
    pub fn wait_for_tasks(self: &Arc<Self>, on: On) -> Result<(), RuntimeError> {
        let me = self.clone();
        let w = waiting_on_tasks(on, self.clone(), true, move || *lock(&me.on));
        self.wait_as(w, None).map(|_| ())
    }

    fn wait_as(&self, w: WaitGuard, deadline: Option<Instant>) -> Result<bool, RuntimeError> {
        let mut g = self.on.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if *g {
                return Ok(true);
            }
            w.check()?;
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
    /// 멈추게 된 까닭: (에러 종류, 메시지). 처음 것만 남는다.
    reason: OnceLock<(&'static str, String)>,
    waiting: Mutex<Option<Arc<dyn Poke>>>,
    children: Arc<Children>,
}

/// 작업이 시작한 자식들의 소식.
///
/// 결과를 받지 않는 자식(문장으로 쓴 `spawn f()`)의 실패를 볼 곳은 스코프의 끝뿐이다. 그런데 부모가 그 자식이
/// 보낼 값을 기다리고 있으면 끝에 닿지 못한다 — 그래서 실패를 여기에 적고, 다른 작업을 기다리는 부모를 깨워
/// 그 에러를 던지게 한다. 결과를 받아 둔 자식(`let f = spawn g()`)의 실패는 적어 두기만 한다: 부모가 나중에
/// 직접 볼 수 있다. 그런 부모가 교착에 빠지면 까닭으로 쓴다(deadlock.rs).
#[derive(Default)]
pub struct Children {
    /// 결과를 받지 않는 자식 중 아직 끝나지 않은 수
    live: AtomicUsize,
    failed: Mutex<Vec<Weak<VmFuture>>>,
    failed_held: Mutex<Vec<Weak<VmFuture>>>,
    waiting: Mutex<Option<Arc<dyn Poke>>>,
}

/// 목록에서 아직 아무도 받아 보지 않은 첫 에러를 꺼낸다.
fn claim(list: &Mutex<Vec<Weak<VmFuture>>>) -> Option<RuntimeError> {
    loop {
        let first = {
            let mut g = lock(list);
            if g.is_empty() {
                return None;
            }
            g.remove(0)
        };
        if let Some(e) = first.upgrade().and_then(|f| f.claim_error()) {
            return Some(e);
        }
    }
}

fn any_failed(list: &Mutex<Vec<Weak<VmFuture>>>) -> bool {
    lock(list).iter().any(|w| w.upgrade().is_some_and(|f| f.failed_unobserved()))
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Children {
    pub(crate) fn started(&self, held: bool) {
        if !held {
            self.live.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub(crate) fn finished(&self, child: &Arc<VmFuture>, held: bool) {
        if child.failed_unobserved() && !child.was_cancelled() {
            let mut g = lock(if held { &self.failed_held } else { &self.failed });
            // 스코프가 끝나 이미 치워진 것은 잊는다 — 오래 도는 서버에서 쌓이지 않게
            g.retain(|w| w.strong_count() > 0);
            g.push(Arc::downgrade(child));
            drop(g);
            let w = if held { None } else { lock(&self.waiting).clone() };
            if let Some(w) = w {
                w.poke();
            }
        }
        if !held {
            self.live.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// 결과를 받지 않는 자식이 실패했으면 그 에러 (한 번만 던진다).
    fn check(&self) -> Result<(), RuntimeError> {
        claim(&self.failed).map_or(Ok(()), Err)
    }

    pub(crate) fn has_failed(&self) -> bool {
        any_failed(&self.failed)
    }

    pub(crate) fn has_failed_held(&self) -> bool {
        any_failed(&self.failed_held)
    }

    pub(crate) fn claim_held(&self) -> Option<RuntimeError> {
        claim(&self.failed_held)
    }
}

impl TaskCtl {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// 지금 작업의 한 부분을 따로 멈출 수 있게 하는 제어 (timeout). 자식은 작업의 것 그대로다.
    pub fn part() -> Arc<Self> {
        let children = current().map(|c| c.children.clone()).unwrap_or_default();
        Arc::new(Self { children, ..Self::default() })
    }

    pub(crate) fn children(&self) -> &Arc<Children> {
        &self.children
    }

    #[inline]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// 취소 요청. 작업은 다음 안전 지점(반복·호출·대기)에서 멈춘다.
    pub fn cancel(&self) {
        self.stop(kind::CANCELLED, "작업이 취소됨");
    }

    /// 까닭을 달아 멈추게 한다 (시한·실행 한도).
    pub fn stop(&self, kind: &'static str, message: impl Into<String>) {
        self.reason.get_or_init(|| (kind, message.into()));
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

    /// 멈춤 에러. 이 작업 안에서는 catch로 잡히지 않는다(fatal).
    #[cold]
    pub fn error(&self) -> RuntimeError {
        let (kind, msg) = self.reason.get().cloned().unwrap_or((kind::CANCELLED, "작업이 취소됨".into()));
        let mut e = RuntimeError::no_span(msg).with_kind(kind);
        e.fatal = true;
        e
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<TaskCtl>>> = const { RefCell::new(None) };
}

/// 이 스레드가 실행 중인 작업을 바꾼다. 돌려받은 값이 버려지면 이전 작업으로 되돌아간다.
pub fn enter(ctl: Arc<TaskCtl>) -> EnterGuard {
    let prev = CURRENT.with(|c| c.borrow_mut().replace(ctl));
    let busy = (prev.is_none() && !InJob::is_counted()).then(Busy::new);
    EnterGuard { prev, _busy: busy }
}

pub struct EnterGuard {
    prev: Option<Arc<TaskCtl>>,
    /// 작업 풀 밖에서 들어온 스레드 (메인 프로그램 등)
    _busy: Option<Busy>,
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

/// 지금 작업이 취소됐으면 에러.
pub fn check_cancel() -> Result<(), RuntimeError> {
    CURRENT.with(|c| match &*c.borrow() {
        Some(t) if t.is_cancelled() => Err(t.error()),
        _ => Ok(()),
    })
}

/// 기다릴 대상을 등록하고, 스케줄러에 이 스레드가 막힌다고 알린다. 값이 버려지면 풀린다.
/// 순서가 중요하다: 등록 → (대상 잠금) → 취소 확인 → 대기.
pub fn waiting_on(what: Arc<dyn Poke>) -> WaitGuard {
    WaitGuard { _reg: on_cancel(what), children: None, asleep: None, _block: crate::scheduler::blocking() }
}

/// 다른 작업이 해 줄 일(채널에 값 넣기·결과 내기)을 기다린다. `ready`는 그 일이 이미 일어났는지 본다.
/// 대상의 잠금을 쥐지 않은 채 부른다.
///
/// - 모든 작업이 서로를 기다리기만 하면 `check`가 교착 에러를 돌려준다 (deadlock.rs).
/// - `heed`면 결과를 받지 않고 시작한 자식이 실패할 때 기다리기를 그만두고 그 에러를 돌려준다.
pub fn waiting_on_tasks(
    on: On,
    what: Arc<dyn Poke>,
    heed: bool,
    ready: impl Fn() -> bool + Send + Sync + 'static,
) -> WaitGuard {
    let ctl = current();
    let children = ctl.as_ref().filter(|_| heed).map(|c| {
        let children = c.children.clone();
        let prev = lock(&children.waiting).replace(what.clone());
        ChildReg { children, prev }
    });
    let reg = on_cancel(what.clone());
    let block = crate::scheduler::blocking();
    let asleep = ctl.map(|c| deadlock::sleep(c, on, what, heed, ready));
    WaitGuard { _reg: reg, children, asleep, _block: block }
}

/// 다른 작업을 기다리기 전의 확인: 취소됐거나, 결과를 받지 않고 시작한 자식이 실패했으면 에러.
pub fn check_tasks() -> Result<(), RuntimeError> {
    check_cancel()?;
    current().map_or(Ok(()), |c| c.children.check())
}

/// 결과를 받지 않고 시작한 자식 중 아직 도는 것이 있는가.
pub fn has_live_children() -> bool {
    current().is_some_and(|c| c.children.live.load(Ordering::SeqCst) > 0)
}

pub struct WaitGuard {
    _reg: CancelReg,
    children: Option<ChildReg>,
    asleep: Option<SleepGuard>,
    _block: crate::scheduler::BlockGuard,
}

impl WaitGuard {
    /// 더 기다려도 되는가. 대상의 잠금을 쥔 채, 기다리기 직전에 부른다. 에러면 기다림이 끝난 것이다.
    pub fn check(&self) -> Result<(), RuntimeError> {
        let r = check_cancel()
            .and_then(|_| self.children.as_ref().map_or(Ok(()), |c| c.children.check()))
            .and_then(|_| self.asleep.as_ref().map_or(Ok(()), |s| s.check()));
        if r.is_err() {
            self.wake();
        }
        r
    }

    /// 기다리던 것이 왔다: 꺼내기 전에, 대상의 잠금을 쥔 채 부른다.
    pub fn wake(&self) {
        if let Some(s) = &self.asleep {
            s.wake();
        }
    }
}

struct ChildReg {
    children: Arc<Children>,
    prev: Option<Arc<dyn Poke>>,
}

impl Drop for ChildReg {
    fn drop(&mut self) {
        *lock(&self.children.waiting) = self.prev.take();
    }
}

/// 지금 작업이 취소되면 두드릴 대상을 등록한다 (막히지는 않음).
pub fn on_cancel(what: Arc<dyn Poke>) -> CancelReg {
    let ctl = current();
    let prev = ctl.as_ref().and_then(|c| c.waiting.lock().unwrap_or_else(|p| p.into_inner()).replace(what));
    CancelReg { ctl, prev }
}

pub struct CancelReg {
    ctl: Option<Arc<TaskCtl>>,
    prev: Option<Arc<dyn Poke>>,
}

impl Drop for CancelReg {
    fn drop(&mut self) {
        if let Some(c) = &self.ctl {
            *c.waiting.lock().unwrap_or_else(|p| p.into_inner()) = self.prev.take();
        }
    }
}

/// 이 스레드가 하던 일을 잠시 맡은 안쪽 작업에 취소를 전한다.
struct Forward(Arc<TaskCtl>);

impl Poke for Forward {
    fn poke(&self) {
        self.0.cancel();
    }
}

/// 지금 작업이 취소되면 inner도 취소되게 한다 (안쪽 일을 같은 스레드에서 직접 실행할 때).
pub fn forward_cancel(inner: &Arc<TaskCtl>) -> CancelReg {
    let reg = on_cancel(Arc::new(Forward(inner.clone())));
    if check_cancel().is_err() {
        inner.cancel();
    }
    reg
}

// ── 타이머 ──────────────────────────────────────────────────────────────────

type Alarm = Box<dyn FnOnce() + Send>;

/// (시각, 일련번호)
type AlarmKey = (Instant, u64);

#[derive(Default)]
struct Timers {
    queue: Mutex<Alarms>,
    changed: Condvar,
}

/// 스레드 하나가 앞에서부터 처리한다.
#[derive(Default)]
struct Alarms {
    due: BTreeMap<AlarmKey, Alarm>,
    count: u64,
}

fn timers() -> &'static Timers {
    static TIMERS: OnceLock<Timers> = OnceLock::new();
    static THREAD: Once = Once::new();
    let t = TIMERS.get_or_init(Timers::default);
    THREAD.call_once(|| {
        let started = std::thread::Builder::new().name("bang-timer".into()).spawn(|| timers_loop(t));
        if started.is_err() {
            eprintln!("경고: 타이머 스레드를 만들 수 없어 시간 제한이 동작하지 않습니다");
        }
    });
    t
}

fn timers_loop(t: &Timers) {
    let mut g = t.queue.lock().unwrap_or_else(|p| p.into_inner());
    loop {
        let now = Instant::now();
        g = match g.due.first_key_value().map(|(k, _)| k.0) {
            Some(at) if at <= now => {
                let due = g.due.pop_first();
                drop(g);
                if let Some((_, f)) = due {
                    f();
                }
                t.queue.lock().unwrap_or_else(|p| p.into_inner())
            }
            Some(at) => t.changed.wait_timeout(g, at - now).unwrap_or_else(|p| p.into_inner()).0,
            None => t.changed.wait(g).unwrap_or_else(|p| p.into_inner()),
        };
    }
}

/// d가 지나면 f를 부른다 (타이머 스레드에서 — f는 금방 끝나야 한다). 돌려받은 값이 버려지면 취소된다.
#[must_use]
pub fn after(d: Duration, f: impl FnOnce() + Send + 'static) -> TimerGuard {
    let t = timers();
    let mut g = t.queue.lock().unwrap_or_else(|p| p.into_inner());
    g.count += 1;
    let key = (Instant::now() + d.min(Duration::from_secs(86_400 * 365)), g.count);
    g.due.insert(key, Box::new(f));
    drop(g);
    t.changed.notify_one();
    TimerGuard { key }
}

pub struct TimerGuard {
    key: AlarmKey,
}

impl Drop for TimerGuard {
    fn drop(&mut self) {
        timers().queue.lock().unwrap_or_else(|p| p.into_inner()).due.remove(&self.key);
    }
}

/// 중간에 끊을 수 없는 일(이름 해석·연결)을 다른 스레드에 맡기고 기다린다. 기다리는 쪽이 취소되면 바로
/// 돌아온다 — 맡긴 일은 혼자 끝나고 결과는 버려진다.
pub fn run_blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, RuntimeError> {
    let (done, slot) = (Signal::new(), Arc::new(Mutex::new(None)));
    let (d2, s2) = (done.clone(), slot.clone());
    crate::scheduler::global().spawn_task(move || {
        let _b = crate::scheduler::blocking();
        let r = f();
        *s2.lock().unwrap_or_else(|p| p.into_inner()) = Some(r);
        d2.set();
    });
    done.wait(None)?;
    let r = slot.lock().unwrap_or_else(|p| p.into_inner()).take();
    r.ok_or_else(|| RuntimeError::no_span("내부 오류: 맡긴 일의 결과가 없음"))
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
    fn timers_fire_in_order_and_can_be_dropped() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let add = |n: u64| {
            let l = log.clone();
            after(Duration::from_millis(n), move || l.lock().unwrap().push(n))
        };
        let (_a, dropped, _b) = (add(60), add(40), add(20));
        drop(dropped);
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(*log.lock().unwrap(), vec![20, 60]);
    }

    #[test]
    fn sleep_finishes_without_a_task() {
        assert!(sleep(Duration::from_millis(5)).is_ok());
    }
}
