//! 작업 스케줄러 (Phase 9, 28, 67에서 재작성).
//!
//! CPU 수만큼의 기본 워커가 큐의 작업을 끝까지 실행한다. 워커가 무언가를 기다리며 막히면(채널·sleep·소켓)
//! 그만큼 임시 워커를 더 띄워, 계산은 CPU 수만큼만 겹치고 기다림은 얼마든지 겹친다.
//! 막혔다고 알리지 않는 긴 계산이 워커를 모두 차지하면 감시 스레드가 천천히 워커를 늘린다 (굶주림 방지).
//!
//! 결과를 기다리는 작업은 아직 시작하지 않은 자식을 직접 실행하므로(future.rs) 풀이 가득 차도 멈추지 않는다.

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::Duration;

type Task = Box<dyn FnOnce() + Send + 'static>;

/// 임시 워커가 이만큼 쉬면 종료한다.
const IDLE_TIMEOUT: Duration = Duration::from_secs(10);
/// 워커 수 상한 — 채널·I/O를 기다리며 막혀 있는 작업이 이만큼까지 동시에 있을 수 있다.
const CAP: usize = 4096;
/// 큐가 이만큼 움직이지 않으면 감시 스레드가 워커를 하나 늘린다.
const STALL: Duration = Duration::from_millis(10);
/// 긴 계산 때문에 늘리는 워커 수의 상한.
const STALL_MAX: usize = 128;

struct State {
    queue: VecDeque<Task>,
    closed: bool,
    /// 일을 기다리는 워커 수
    idle: usize,
    /// 살아 있는 워커 수
    total: usize,
    /// 작업 안에서 무언가를 기다리며 막혀 있는 워커 수
    blocked: usize,
    base: usize,
    /// 지금까지 꺼낸 작업 수 (감시 스레드가 움직임을 확인하는 데 쓴다)
    taken: u64,
    watching: bool,
}

struct Pool {
    state: Mutex<State>,
    ready: Condvar,
}

thread_local! {
    /// 이 스레드가 전역 풀의 워커인가 (막힘 신고 대상)
    static WORKER: Cell<bool> = const { Cell::new(false) };
    /// 겹친 막힘 구간 깊이 — 가장 바깥 것만 센다
    static BLOCK_DEPTH: Cell<usize> = const { Cell::new(0) };
}

impl Pool {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// 큐에 일이 남아 있고 계산 중인 워커가 CPU 수보다 적으면 워커를 하나 더 띄운다.
    fn grow_if_starved(self: &Arc<Self>, mut g: MutexGuard<'_, State>, limit: usize) {
        if g.idle < g.queue.len() && g.total.saturating_sub(g.blocked) < limit && g.total < CAP {
            g.total += 1;
            drop(g);
            self.start_worker();
        }
    }

    /// 넉넉한 스택의 워커를 띄운다 (total은 이미 늘려 둔 상태). 스레드를 만들 수 없으면 있는 워커로 버틴다.
    fn start_worker(self: &Arc<Self>) {
        let pool = self.clone();
        let started = thread::Builder::new().name("bang-task".into()).stack_size(crate::stack::SIZE).spawn(move || {
            crate::stack::known(crate::stack::SIZE);
            WORKER.with(|w| w.set(true));
            pool.work();
        });
        if started.is_err() {
            self.lock().total -= 1;
        }
    }

    fn work(&self) {
        loop {
            let mut g = self.lock();
            let task = loop {
                if let Some(t) = g.queue.pop_front() {
                    g.taken += 1;
                    break t;
                }
                if g.closed {
                    g.total -= 1;
                    return;
                }
                g.idle += 1;
                let (g2, res) = self.ready.wait_timeout(g, IDLE_TIMEOUT).unwrap_or_else(|p| p.into_inner());
                g = g2;
                g.idle -= 1;
                if res.timed_out() && g.queue.is_empty() && g.total > g.base {
                    g.total -= 1;
                    return;
                }
            };
            drop(g);
            task();
        }
    }

    /// 큐가 멈춰 있으면 워커를 늘린다. 큐가 비면 끝난다.
    fn watch(self: &Arc<Self>) {
        let mut last = self.lock().taken;
        loop {
            thread::sleep(STALL);
            let mut g = self.lock();
            if g.queue.is_empty() || g.closed {
                g.watching = false;
                return;
            }
            let stalled = g.taken == last;
            last = g.taken;
            if stalled {
                let limit = g.base.max(STALL_MAX);
                self.grow_if_starved(g, limit);
            }
        }
    }
}

pub struct Scheduler {
    pool: Arc<Pool>,
}

impl Scheduler {
    pub fn new(num_threads: usize) -> Self {
        let base = num_threads.max(1);
        let state = State {
            queue: VecDeque::new(),
            closed: false,
            idle: 0,
            total: 0,
            blocked: 0,
            base,
            taken: 0,
            watching: false,
        };
        Self { pool: Arc::new(Pool { state: Mutex::new(state), ready: Condvar::new() }) }
    }

    /// 작업을 풀에 맡긴다.
    pub fn spawn_task(&self, f: impl FnOnce() + Send + 'static) {
        let mut g = self.pool.lock();
        g.queue.push_back(Box::new(f));
        if g.idle >= g.queue.len() {
            drop(g);
            self.pool.ready.notify_one();
            return;
        }
        if g.total.saturating_sub(g.blocked) >= g.base && !g.watching {
            g.watching = true;
            let pool = self.pool.clone();
            if thread::Builder::new().name("bang-watch".into()).spawn(move || pool.watch()).is_err() {
                g.watching = false;
            }
        }
        let limit = g.base;
        self.pool.grow_if_starved(g, limit);
    }

    /// 큐에 쌓인 작업 수 (테스트·진단용)
    pub fn queued(&self) -> usize {
        self.pool.lock().queue.len()
    }
}

impl Drop for Scheduler {
    fn drop(&mut self) {
        self.pool.lock().closed = true;
        self.pool.ready.notify_all();
    }
}

static GLOBAL: OnceLock<Scheduler> = OnceLock::new();

/// 전역 스케줄러 — 처음 부를 때 CPU 수에 맞춰 만든다 (워커는 일이 들어올 때 생긴다).
pub fn global() -> &'static Scheduler {
    GLOBAL.get_or_init(|| Scheduler::new(thread::available_parallelism().map_or(4, |p| p.get().max(2))))
}

/// 지금부터 이 스레드가 기다리며 막힌다고 알린다. 값이 버려지면 풀린다.
/// 풀의 워커라면 그동안 다른 워커가 대신 일한다.
pub fn blocking() -> BlockGuard {
    let outer = BLOCK_DEPTH.with(|d| d.replace(d.get() + 1)) == 0;
    let counted = outer && WORKER.with(|w| w.get());
    if counted {
        let pool = &global().pool;
        let mut g = pool.lock();
        g.blocked += 1;
        let limit = g.base;
        pool.grow_if_starved(g, limit);
    }
    BlockGuard { counted }
}

pub struct BlockGuard {
    counted: bool,
}

impl Drop for BlockGuard {
    fn drop(&mut self) {
        BLOCK_DEPTH.with(|d| d.set(d.get() - 1));
        if self.counted {
            global().pool.lock().blocked -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    #[test]
    fn runs_tasks() {
        let sched = Scheduler::new(2);
        let counter = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = std::sync::mpsc::channel();
        for _ in 0..10 {
            let (c, tx) = (counter.clone(), tx.clone());
            sched.spawn_task(move || {
                c.fetch_add(1, Ordering::SeqCst);
                tx.send(()).ok();
            });
        }
        for _ in 0..10 {
            rx.recv().unwrap();
        }
        assert_eq!(counter.load(Ordering::SeqCst), 10);
    }

    #[test]
    fn global_scheduler_overlaps_blocked_tasks() {
        let (tx, rx) = std::sync::mpsc::channel();
        let t0 = Instant::now();
        for _ in 0..200 {
            let tx = tx.clone();
            global().spawn_task(move || {
                let _b = blocking();
                thread::sleep(Duration::from_millis(50));
                tx.send(()).ok();
            });
        }
        for _ in 0..200 {
            rx.recv().unwrap();
        }
        assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    }

    #[test]
    fn long_computations_do_not_starve_the_queue() {
        let sched = Scheduler::new(1);
        let stop = Arc::new(AtomicUsize::new(0));
        for _ in 0..3 {
            let s = stop.clone();
            sched.spawn_task(move || {
                while s.load(Ordering::SeqCst) == 0 {
                    thread::yield_now();
                }
            });
        }
        let (tx, rx) = std::sync::mpsc::channel();
        sched.spawn_task(move || {
            tx.send(()).ok();
        });
        let got = rx.recv_timeout(Duration::from_secs(5));
        stop.store(1, Ordering::SeqCst);
        assert!(got.is_ok());
    }
}
