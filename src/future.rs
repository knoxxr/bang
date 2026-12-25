//! VmFuture — spawn 결과 핸들.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use crate::deadlock::{self, Busy, InJob, On};
use crate::isolate::{contains_closure, isolate_result};
use crate::runtime::{kind, RuntimeError};
use crate::task::{self, Children, Poke, TaskCtl};
use crate::value::VmValue;

pub type TaskResult = Result<VmValue, RuntimeError>;
type Job = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct State {
    result: Option<TaskResult>,
    /// 끝난 시점의 사본. 결과에 클로저(상태)가 있을 때만 만든다 — 다른 작업은 주인이 고치고 있을지도 모르는
    /// 살아 있는 결과 대신 아무도 건드리지 않는 이 사본에서 복사해 간다.
    pristine: Option<TaskResult>,
    /// 스코프가 끝나기를 기다리는 동안의 형제들
    group: Option<Arc<Group>>,
}

pub struct VmFuture {
    state: Mutex<State>,
    ready: Condvar,
    /// 아직 시작하지 않은 일. 스케줄러의 워커와 결과를 기다리는 쪽 중 먼저 가져간 쪽이 실행한다.
    job: Mutex<Option<Job>>,
    /// 작업 경계를 넘어온 Future: 원본의 결과를 처음 꺼낼 때 한 번 격리해 둔다.
    source: Option<Arc<VmFuture>>,
    /// 에러 결과를 누군가 이미 받아 봤는가 — 스코프 조인이 같은 에러를 두 번 던지지 않게.
    observed: AtomicBool,
    ctl: Arc<TaskCtl>,
    /// 실패를 알릴 부모와, 부모가 결과를 받아 두었는가
    parent: Option<(Arc<Children>, bool)>,
}

impl Poke for VmFuture {
    fn poke(&self) {
        drop(self.lock());
        self.ready.notify_all();
    }
}

/// 같은 스코프에서 함께 기다리는 작업들. 하나가 실패하면 나머지를 취소한다.
pub(crate) struct Group {
    ctls: Vec<Arc<TaskCtl>>,
}

impl Group {
    fn cancel(&self) {
        self.ctls.iter().for_each(|c| c.cancel());
    }

    /// 지금부터 이 작업들을 묶는다. 이미 실패한 것이 있으면 나머지를 바로 취소한다.
    pub(crate) fn watch(tasks: &[(usize, Arc<VmFuture>)]) {
        if tasks.len() < 2 {
            return;
        }
        let group = Arc::new(Group { ctls: tasks.iter().map(|(_, t)| t.ctl.clone()).collect() });
        for (_, t) in tasks {
            let mut g = t.lock();
            let failed = matches!(&g.result, Some(Err(_))) && !t.observed.load(Ordering::SeqCst);
            if g.result.is_none() {
                g.group = Some(group.clone());
            }
            drop(g);
            if failed {
                group.cancel();
            }
        }
    }
}

impl fmt::Debug for VmFuture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<future>")
    }
}

impl VmFuture {
    fn make(source: Option<Arc<VmFuture>>, ctl: Arc<TaskCtl>, parent: Option<(Arc<Children>, bool)>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State::default()),
            ready: Condvar::new(),
            job: Mutex::new(None),
            source,
            observed: AtomicBool::new(false),
            ctl,
            parent,
        })
    }

    pub fn new() -> Arc<Self> {
        Self::make(None, TaskCtl::new(), None)
    }

    /// 지금 작업의 자식 (spawn). held = 부모가 결과를 받아 두는가 (문장으로 쓴 spawn이면 아니다).
    pub(crate) fn child(held: bool) -> Arc<Self> {
        let parent = task::current().map(|c| (c.children().clone(), held));
        if let Some((p, held)) = &parent {
            p.started(*held);
        }
        Self::make(None, TaskCtl::new(), parent)
    }

    /// 다른 작업으로 넘기는 Future. 결과 안의 클로저 상태가 작업 사이에 공유되지 않게 한다.
    pub(crate) fn derived(src: &Arc<VmFuture>) -> Arc<Self> {
        let root = src.source.clone().unwrap_or_else(|| src.clone());
        let ctl = root.ctl.clone();
        Self::make(Some(root), ctl, None)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn ctl(&self) -> &Arc<TaskCtl> {
        &self.ctl
    }

    /// 일을 맡긴다: 풀에서 실행하되, 시작하기 전에 누가 결과를 기다리면 그 스레드가 직접 실행한다.
    /// 그래서 기다리는 작업이 풀을 가득 채워도 (재귀적으로 spawn하는 분할 정복 등) 멈추지 않는다.
    pub(crate) fn start(self: &Arc<Self>, job: impl FnOnce() -> TaskResult + Send + 'static) {
        let busy = Busy::new();
        let me = self.clone();
        // 끝났다고 세기 전에 결과를 알려야 한다 — 그래서 busy는 맨 나중에 버려진다
        let job = move || {
            let _busy = busy;
            me.run(job);
        };
        *self.job.lock().unwrap_or_else(|p| p.into_inner()) = Some(Box::new(job));
        let f = self.clone();
        crate::scheduler::global().spawn_task(move || {
            if let Some(job) = f.take_job() {
                job();
            }
        });
    }

    fn take_job(&self) -> Option<Job> {
        self.job.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    fn run(self: &Arc<Self>, job: impl FnOnce() -> TaskResult) {
        let _job = InJob::enter();
        // 런타임 버그로 스레드가 죽어도 기다리는 쪽이 영원히 멈추지 않게 에러로 바꾼다
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
            .unwrap_or_else(|_| Err(RuntimeError::no_span("내부 오류: 작업이 비정상 종료됨")));
        self.complete(r);
        if let Some((p, held)) = &self.parent {
            p.finished(self, *held);
        }
    }

    /// 끝났는가 (기다리지 않음).
    pub fn is_done(&self) -> bool {
        match &self.source {
            Some(s) => s.is_done(),
            None => self.lock().result.is_some(),
        }
    }

    /// 이미 성공으로 끝났고 결과에 클로저가 없는가 — 결코 바뀌지 않으므로 작업끼리 그대로 나눠 가져도 된다.
    pub(crate) fn is_plain_data(&self) -> bool {
        let g = self.lock();
        matches!(&g.result, Some(Ok(v)) if g.pristine.is_none() && !matches!(v, VmValue::Future(_)))
            && self.source.is_none()
    }

    /// 취소한다. 결과를 버린 것으로 치므로 스코프가 취소 에러를 다시 던지지 않는다.
    pub fn cancel(&self) {
        self.mark_observed();
        self.ctl.cancel();
    }

    pub fn complete(&self, mut r: TaskResult) {
        if let Err(e) = &mut r {
            // 취소·시한은 그 작업 안에서만 잡을 수 없다. 결과를 받는 쪽에게는 보통 에러다.
            e.fatal = false;
        }
        let stateful = match &r {
            Ok(v) => contains_closure(v),
            Err(e) => e.thrown.as_deref().is_some_and(contains_closure),
        };
        let pristine = stateful.then(|| isolate_result(&r));
        let mut g = self.lock();
        let group = if r.is_err() { g.group.take() } else { None };
        g.result = Some(r);
        g.pristine = pristine;
        drop(g);
        self.ready.notify_all();
        if let Some(group) = group {
            if !self.observed.load(Ordering::SeqCst) {
                group.cancel();
            }
        }
    }

    /// 값으로 꺼내기 (자동 대기·wait). 에러를 받으면 "받아 봤음"으로 표시한다.
    pub fn resolve(self: &Arc<Self>) -> TaskResult {
        let r = self.wait_result(true)?;
        if r.is_err() {
            // 이 작업이 멈추면서 자식까지 취소된 것이면, 자식의 에러가 아니라 이 작업이 멈춘 까닭을 알린다
            task::check_cancel()?;
            self.mark_observed();
        }
        r
    }

    fn mark_observed(&self) {
        self.observed.store(true, Ordering::SeqCst);
        if let Some(s) = &self.source {
            s.observed.store(true, Ordering::SeqCst);
        }
    }

    /// 아무도 받아 보지 않은 에러로 끝났는가 (기다리지 않음).
    pub(crate) fn failed_unobserved(&self) -> bool {
        !self.observed.load(Ordering::SeqCst) && matches!(&self.lock().result, Some(Err(_)))
    }

    /// 이 작업이 취소돼서 끝났는가 (기다리지 않음).
    pub(crate) fn was_cancelled(&self) -> bool {
        self.ctl.is_cancelled() && matches!(&self.lock().result, Some(Err(e)) if e.kind == kind::CANCELLED)
    }

    /// 아직 아무도 받아 보지 않은 에러를 받는다 (기다리지 않음).
    pub(crate) fn claim_error(&self) -> Option<RuntimeError> {
        match &self.lock().result {
            Some(Err(e)) if !self.observed.swap(true, Ordering::SeqCst) => Some(e.clone()),
            _ => None,
        }
    }

    /// 스코프 종료 시 조인: 끝날 때까지 기다리고, 아직 아무도 받아 보지 않은 에러만 돌려준다.
    /// 기다리는 쪽이 취소되면 이 작업도 취소하고 (끝까지) 기다린다 — 작업은 스코프를 벗어나지 못한다.
    pub(crate) fn join_unobserved(self: &Arc<Self>) -> Result<(), RuntimeError> {
        let r = match self.wait_result(false) {
            Ok(r) => r,
            Err(_) => {
                self.ctl.cancel();
                self.wait_uninterruptible()
            }
        };
        match r {
            Err(e) if !self.observed.swap(true, Ordering::SeqCst) => Err(e),
            _ => Ok(()),
        }
    }

    /// 취소를 무시하고 끝까지 기다린다.
    pub(crate) fn wait_uninterruptible(&self) -> TaskResult {
        let mut g = self.lock();
        loop {
            if let Some(r) = &g.result {
                return r.clone();
            }
            g = self.ready.wait(g).unwrap_or_else(|p| p.into_inner());
        }
    }

    /// 바깥 Err = 더 기다릴 수 없음 (기다리던 작업이 취소됐거나, heed일 때 결과를 받지 않은 자식이 실패함),
    /// 안쪽 = 작업의 결과.
    fn wait_result(self: &Arc<Self>, heed: bool) -> Result<TaskResult, RuntimeError> {
        if let Some(r) = &self.lock().result {
            return Ok(r.clone());
        }
        if let Some(src) = &self.source {
            let r = src.wait_pristine(heed)?;
            let mut g = self.lock();
            return Ok(g.result.get_or_insert(r).clone());
        }
        self.wait_ready(heed)?;
        Ok(self.wait_uninterruptible())
    }

    fn wait_ready(self: &Arc<Self>, heed: bool) -> Result<(), RuntimeError> {
        if self.lock().result.is_some() {
            return Ok(());
        }
        // 직접 실행하는 동안에는 다른 자식의 실패에 깨어날 수 없으므로, 그런 자식이 있으면 풀에 맡긴다.
        // 도는 자식이 있는지를 실패 확인보다 먼저 본다 — 그 사이에 끝난 자식의 실패는 아래 확인이 본다.
        let inline = !(heed && task::has_live_children());
        if heed {
            task::check_tasks()?;
        } else {
            task::check_cancel()?;
        }
        if inline && !crate::stack::is_low() {
            if let Some(job) = self.take_job() {
                // 실행하는 동안 이 작업이 취소되면 맡은 일도 취소한다
                let _w = task::forward_cancel(&self.ctl);
                let _asleep =
                    task::current().map(|c| deadlock::sleep(c, On::Inline, self.clone(), false, self.is_ready()));
                job();
                return Ok(());
            }
        }
        let w = task::waiting_on_tasks(On::Task, self.clone(), heed, self.is_ready());
        let mut g = self.lock();
        while g.result.is_none() {
            w.check()?;
            g = self.ready.wait(g).unwrap_or_else(|p| p.into_inner());
        }
        Ok(())
    }

    fn is_ready(self: &Arc<Self>) -> impl Fn() -> bool + Send + Sync + 'static {
        let me = self.clone();
        move || me.lock().result.is_some()
    }

    /// 다른 작업이 가져갈 격리된 결과 (원본 Future에서만 불린다).
    fn wait_pristine(self: &Arc<Self>, heed: bool) -> Result<TaskResult, RuntimeError> {
        self.wait_ready(heed)?;
        let g = self.lock();
        match (&g.pristine, &g.result) {
            (Some(p), _) => Ok(isolate_result(p)),
            (None, Some(r)) => Ok(r.clone()),
            (None, None) => Err(RuntimeError::no_span("내부 오류: 끝나지 않은 Future")),
        }
    }
}
