//! 교착 감지 (Phase 75) — 모든 작업이 서로를 기다리기만 하면 프로그램은 영영 멈춘다. 멈추는 대신 에러를 던진다.
//!
//! 두 가지를 센다. **움직이는 것**([`Busy`]): 끝나지 않은 작업, 바깥에서 들어온 스레드, 걸어 둔 시한.
//! **잠든 것**([`Sleeper`]): 채널이나 Future처럼 다른 작업만이 깨울 수 있는 것을 기다리는 작업. 소켓·파일·`sleep`을
//! 기다리는 작업은 잠든 것이 아니다 — 바깥 세상이 깨울 수 있다. 움직이는 것이 모두 잠들었고 그중 누구도 깨어날
//! 까닭이 없으면 교착이다.
//!
//! 거짓 경보가 없어야 한다. 깨우는 쪽은 신호를 보낸 뒤 스스로 잠들 수 있으므로 수만 세지 않고, 잠든 것마다 기다리던
//! 일이 이미 일어났는지(`ready`) 다시 확인한다. 모두 잠들었으므로 확인하는 동안 상태가 바뀔 일은 없다.
//!
//! 잠금 순서: 명부 → 기다리는 대상(채널·Future). 그래서 대상의 잠금을 쥔 채 잠들거나(`sleep`) 깨지(drop) 않는다.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::runtime::{kind, RuntimeError};
use crate::task::{lock, Poke, TaskCtl};

static BUSY: AtomicUsize = AtomicUsize::new(0);
static ASLEEP: Mutex<Vec<Arc<Sleeper>>> = Mutex::new(Vec::new());

/// 움직이는 것 하나. 버려지면 준다.
pub struct Busy(());

impl Busy {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        BUSY.fetch_add(1, Ordering::SeqCst);
        Self(())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.fetch_sub(1, Ordering::SeqCst);
        look();
    }
}

thread_local! {
    static JOBS: Cell<usize> = const { Cell::new(0) };
}

/// 이 스레드가 이미 센 작업(Future의 일)을 실행하는 동안.
pub struct InJob(());

impl InJob {
    pub fn enter() -> Self {
        JOBS.with(|j| j.set(j.get() + 1));
        Self(())
    }

    /// 지금 스레드가 하는 일이 이미 세어졌는가.
    pub fn is_counted() -> bool {
        JOBS.with(|j| j.get()) > 0
    }
}

impl Drop for InJob {
    fn drop(&mut self) {
        JOBS.with(|j| j.set(j.get() - 1));
    }
}

/// 무엇을 기다리는가 (에러 메시지용).
#[derive(Clone, Copy, PartialEq)]
pub enum On {
    Recv,
    Send,
    Task,
    /// 기다리는 작업의 일을 이 스레드가 직접 실행하는 중 — 깨울 수 없다 (그 일이 깨어나야 한다)
    Inline,
}

/// 잠든 작업 하나.
pub struct Sleeper {
    ctl: Arc<TaskCtl>,
    on: On,
    target: Arc<dyn Poke>,
    /// 결과를 받지 않는 자식의 실패에 깨어나는가
    heed: bool,
    /// 기다리던 일이 일어났는가 (대상의 잠금을 거쳐 본다)
    ready: Box<dyn Fn() -> bool + Send + Sync>,
    /// 깨어나 움직이기 시작했다 — 명부에서 빠지기 전이라도 잠든 것이 아니다
    awake: AtomicBool,
    /// 교착을 깨려고 고른 작업
    chosen: AtomicBool,
}

pub struct SleepGuard(Arc<Sleeper>);

/// 지금 작업이 잠든다. 대상의 잠금을 쥐지 않은 채 부른다.
pub fn sleep(
    ctl: Arc<TaskCtl>,
    on: On,
    target: Arc<dyn Poke>,
    heed: bool,
    ready: impl Fn() -> bool + Send + Sync + 'static,
) -> SleepGuard {
    let s = Arc::new(Sleeper {
        ctl,
        on,
        target,
        heed,
        ready: Box::new(ready),
        awake: AtomicBool::new(false),
        chosen: AtomicBool::new(false),
    });
    lock(&ASLEEP).push(s.clone());
    look();
    SleepGuard(s)
}

impl SleepGuard {
    /// 깨어난다: 기다리던 것을 꺼내기 전에, 대상의 잠금을 쥔 채 부른다.
    pub fn wake(&self) {
        self.0.awake.store(true, Ordering::SeqCst);
    }

    /// 교착을 깨도록 골라졌으면 그 까닭.
    pub fn check(&self) -> Result<(), RuntimeError> {
        if !self.0.chosen.load(Ordering::SeqCst) {
            return Ok(());
        }
        // 받아 둔 작업이 실패한 탓일 때가 많다 — 그러면 그 에러가 참된 까닭이다
        Err(self.0.ctl.children().claim_held().unwrap_or_else(|| {
            let why = match self.0.on {
                On::Recv => "이 채널에 값을 보내거나 채널을 닫을 작업이 없음 (다 보냈으면 `close(ch)`)",
                On::Send => "이 채널이 가득 찼는데 값을 꺼낼 작업이 없음",
                On::Task | On::Inline => "기다리는 작업이 끝날 수 없음",
            };
            RuntimeError::no_span(format!("교착: 모든 작업이 서로를 기다림 — {why}")).with_kind(kind::DEADLOCK)
        }))
    }
}

impl Drop for SleepGuard {
    fn drop(&mut self) {
        let mut g = lock(&ASLEEP);
        if let Some(i) = g.iter().rposition(|s| Arc::ptr_eq(s, &self.0)) {
            g.remove(i);
        }
    }
}

/// 모두 잠들었는지 보고, 그렇다면 하나를 골라 깨운다.
fn look() {
    let g = lock(&ASLEEP);
    if g.is_empty() || g.len() < BUSY.load(Ordering::SeqCst) {
        return;
    }
    let moving = |s: &Arc<Sleeper>| {
        s.chosen.load(Ordering::SeqCst)
            || s.ctl.is_cancelled()
            || (s.heed && s.ctl.children().has_failed())
            || (s.ready)()
            || s.awake.load(Ordering::SeqCst)
    };
    if g.iter().any(moving) {
        return;
    }
    // 실패한 자식을 둔 작업, 채널을 기다리는 작업, 나머지 순. 같은 처지면 먼저 잠든 것.
    let chosen = g
        .iter()
        .find(|s| s.on != On::Inline && s.ctl.children().has_failed_held())
        .or_else(|| g.iter().find(|s| matches!(s.on, On::Recv | On::Send)))
        .or_else(|| g.iter().find(|s| s.on != On::Inline))
        .cloned();
    if let Some(s) = chosen {
        s.chosen.store(true, Ordering::SeqCst);
        drop(g);
        s.target.poke();
    }
}
