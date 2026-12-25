//! 레지스터 VM (Phase 67) — bang의 유일한 정본 실행 엔진.
//!
//! 모든 함수 호출은 하나의 레지스터 스택 위에 겹치는 창을 쓴다: 호출하는 쪽이 놓은 인자가 그대로
//! 피호출 함수의 앞쪽 레지스터가 된다. 호출마다 힙 할당이 없고, 재귀 깊이는 네이티브 스택과 무관하다.
//!
//! # 안전성
//! 실행 루프는 레지스터·코드·상수를 원시 포인터로 읽는다. 다음 불변식이 이를 정당화한다:
//! - 명령은 이 크레이트의 컴파일러만 만들며 op.rs에 적힌 범위 조건을 지킨다.
//! - `stack`의 모든 칸은 언제나 초기화된 VmValue다. 프레임을 만들 때 창 전체가 `stack` 안에 있음을 확인한다.
//! - 스택이 다시 할당될 수 있는 일(호출·콜백) 뒤에는 `load!()`로 포인터를 다시 얻는다.

use std::sync::atomic::{fence, Ordering};
use std::sync::{Arc, Mutex, Weak};

use crate::cycles::StateRef;
use crate::isolate::{isolate_closure, Isolator};
use crate::lexer::token::Span;
use crate::module::{new_modules, Modules};
use crate::op::{Arith, Cmp};
use crate::ops::{self, err};
use crate::runtime::{kind, RuntimeError, TraceFrame};
use crate::task::TaskCtl;

pub use crate::future::VmFuture;
pub(crate) use crate::ops::*;
pub use crate::stdlib::builtin_index;
pub use crate::value::*;

mod exec;

// ============================================================================
// 출력 대상
// ============================================================================

/// print의 출력 대상.
#[derive(Clone)]
pub enum Output {
    /// 표준 출력에 바로 쓴다 (쌓지 않음) — bang run / REPL / bang test
    Stdout,
    /// 줄을 목록에 모으고 화면에는 쓰지 않는다 — 테스트·내장용
    Capture(Arc<Mutex<Vec<String>>>),
}

impl From<Arc<Mutex<Vec<String>>>> for Output {
    fn from(buf: Arc<Mutex<Vec<String>>>) -> Self {
        Output::Capture(buf)
    }
}

impl Output {
    /// 한 줄 출력.
    pub fn write_line(&self, line: String) -> Result<(), String> {
        match self {
            Output::Stdout => {
                use std::io::Write;
                let mut out = std::io::stdout().lock();
                match writeln!(out, "{line}") {
                    Ok(()) => Ok(()),
                    // 읽는 쪽이 파이프를 닫음(bang x | head): Unix 관례대로 조용히 끝낸다 (128 + SIGPIPE)
                    Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => std::process::exit(141),
                    Err(e) => Err(format!("표준 출력 쓰기 실패: {e}")),
                }
            }
            Output::Capture(buf) => {
                buf.lock().unwrap_or_else(|p| p.into_inner()).push(line);
                Ok(())
            }
        }
    }
}

// ============================================================================
// Vm
// ============================================================================

/// 프레임이 실행하는 클로저. 전역 상수 함수는 참조 카운트를 건드리지 않고 빌려 쓴다 —
/// 호출마다 드는 원자적 증감 두 번을 없앤다(같은 함수를 여러 스레드가 부를 때의 경합도 없다).
pub(crate) struct Callee {
    ptr: std::ptr::NonNull<VmClosure>,
    owned: bool,
}

impl Callee {
    /// Safety: 이 값이 쓰이는 동안 다른 무엇이 클로저를 붙잡고 있어야 한다.
    unsafe fn borrowed(c: &Arc<VmClosure>) -> Self {
        Self { ptr: std::ptr::NonNull::from(&**c), owned: false }
    }
}

impl From<Arc<VmClosure>> for Callee {
    fn from(c: Arc<VmClosure>) -> Self {
        // Safety: Arc::into_raw는 널이 아니다.
        Self { ptr: unsafe { std::ptr::NonNull::new_unchecked(Arc::into_raw(c).cast_mut()) }, owned: true }
    }
}

impl std::ops::Deref for Callee {
    type Target = VmClosure;
    #[inline(always)]
    fn deref(&self) -> &VmClosure {
        // Safety: 소유했거나(owned) borrowed의 약속대로 살아 있다.
        unsafe { self.ptr.as_ref() }
    }
}

impl Drop for Callee {
    #[inline(always)]
    fn drop(&mut self) {
        if self.owned {
            // Safety: From에서 into_raw로 받은 참조를 한 번 돌려준다.
            unsafe { drop(Arc::from_raw(self.ptr.as_ptr())) }
        }
    }
}

// Safety: 가리키는 VmClosure가 Send + Sync이고, 수명은 borrowed의 약속이 보장한다.
unsafe impl Send for Callee {}

pub(crate) struct Frame {
    pub(crate) closure: Callee,
    /// 레지스터 창의 시작 (stack 안의 위치)
    base: usize,
    /// 다음에 실행할 명령 (다른 함수를 부르는 동안의 저장 자리)
    pc: usize,
    /// 반환값을 둘 stack 위치
    ret: usize,
    /// 작업·try·parallel을 쓴 적이 있어 돌아갈 때 정리가 필요한가
    dirty: bool,
}

struct Handler {
    /// 설정 시점의 프레임 수
    depth: usize,
    pc: usize,
    reg: usize,
    /// 설정 시점의 parallel 블록 수
    par: usize,
    fin: bool,
}

/// catch가 받은 맵과 그 에러가 처음 난 자리. 맵은 약하게 가리킨다: 고쳐 쓴 맵은 다른 에러다.
struct Caught {
    map: Weak<Map>,
    span: Span,
    file: Option<Arc<str>>,
    trace: Vec<TraceFrame>,
    /// 잡은 함수와, 그 안에서 에러가 지나간 명령
    func: Arc<CompiledFn>,
    depth: usize,
    pc: usize,
}

struct Suspended {
    depth: usize,
    error: RuntimeError,
    /// 에러가 난 명령 (다시 던질 때 호출 경로가 원래 줄을 가리키도록)
    pc: usize,
    /// 취소를 잠시 내려 두었는가
    cancelled: bool,
}

/// 재귀 깊이 상한. 넘으면 `limit` 에러 (메모리를 다 쓰고 죽는 대신).
const MAX_FRAMES: usize = 200_000;
/// 레지스터 스택 상한 (16바이트 × 32M = 512MB)
const MAX_STACK: usize = 32 << 20;

/// 젊은 세대 수집 주기 (후보 수)
const CYCLE_YOUNG_MAX: usize = 2048;
/// 늙은 세대 최소 수집 기준 — 수집 뒤 살아남은 수의 2배로 늘어난다 (분할 상환 O(1))
const CYCLE_OLD_MIN: usize = 8192;

pub struct Vm {
    /// 레지스터 스택. len 전체가 언제나 초기화되어 있다.
    stack: Vec<VmValue>,
    pub(crate) frames: Vec<Frame>,
    /// 루트 모듈의 전역. 실행 중 전역 접근은 현재 프레임 클로저의 globals를 쓴다.
    pub globals: Arc<Globals>,
    fixed_globals: bool,
    pub output: Output,
    /// 아직 조인하지 않은 작업들: (만들 때의 프레임 깊이, Future). 깊이 오름차순.
    tasks: Vec<(usize, Arc<VmFuture>)>,
    tasks_limit: usize,
    /// 실행 중인 parallel 블록들: (프레임 깊이, 진입 시점의 tasks 길이)
    par: Vec<(usize, usize)>,
    handlers: Vec<Handler>,
    /// finally 블록을 실행하는 동안 보관하는 에러
    suspended: Vec<Suspended>,
    /// 최근에 잡힌 에러 맵이 처음 난 자리 (`throw e`로 다시 던질 때 되살린다)
    caught: Vec<Caught>,
    pub(crate) modules: Arc<Mutex<Modules>>,
    ctl: Arc<TaskCtl>,
    fast: &'static [Option<crate::stdlib::FastFn>],
    /// 순환 참조 후보: 클로저가 붙잡은 채 버려진 변수 셀. CYCLE_YOUNG_MAX개 모이면 수집하고,
    /// 살아남은 것은 늙은 세대로 옮긴다.
    young: Vec<StateRef>,
    old: Vec<StateRef>,
    old_limit: usize,
}

/// 슬롯에 새 값을 쓴다. 이전 값이 힙 값이면 해제한다.
///
/// Safety: p는 초기화된 VmValue를 가리켜야 한다.
#[inline(always)]
unsafe fn put(p: *mut VmValue, v: VmValue) {
    if (*p).is_heap() {
        drop_slot(p);
    }
    std::ptr::write(p, v);
}

#[inline(never)]
unsafe fn drop_slot(p: *mut VmValue) {
    drop(std::ptr::replace(p, VmValue::Nil));
}

/// 혼자 쥔 Arc면 내용을 고칠 수 있는 참조를 준다 (Arc::get_mut과 같지만 원자적 쓰기가 없다).
#[inline(always)]
fn unique<T>(a: &mut Arc<T>) -> Option<&mut T> {
    if Arc::strong_count(a) == 1 && Arc::weak_count(a) == 0 {
        // 다른 스레드가 마지막 참조를 놓으며 남긴 쓰기를 본다 (x86에서는 비용 없음)
        fence(Ordering::Acquire);
        // Safety: 유일한 강한 참조를 &mut로 쥐고 있고 약한 참조도 없다 — 새 참조가 생길 길이 없다.
        Some(unsafe { &mut *(Arc::as_ptr(a) as *mut T) })
    } else {
        None
    }
}

fn is_shared(v: &VmValue) -> bool {
    match v {
        VmValue::List(a) => Arc::strong_count(a) > 1,
        VmValue::Map(a) => Arc::strong_count(a) > 1,
        VmValue::Str(a) => Arc::strong_count(a) > 1,
        VmValue::Bytes(a) => Arc::strong_count(a) > 1,
        _ => false,
    }
}

impl Vm {
    /// `_global_count`는 이전 호출 방식과의 호환용 — 전역 배치는 컴파일된 최상위 함수가 갖고 있다.
    pub fn new(_global_count: usize, output: impl Into<Output>) -> Self {
        Self::build(Globals::with_capacity(0), output.into(), 256)
    }

    /// 기존 전역을 이어 쓰는 VM — REPL이 입력 사이에 상태를 유지하는 데 쓴다.
    pub fn with_globals(globals: Arc<Globals>, output: impl Into<Output>) -> Self {
        let mut vm = Self::build(globals, output.into(), 256);
        vm.fixed_globals = true;
        vm
    }

    fn build(globals: Arc<Globals>, output: Output, stack: usize) -> Self {
        Self {
            stack: vec![VmValue::Nil; stack],
            frames: Vec::with_capacity(16),
            globals,
            fixed_globals: false,
            output,
            tasks: Vec::new(),
            tasks_limit: 64,
            par: Vec::new(),
            handlers: Vec::new(),
            suspended: Vec::new(),
            caught: Vec::new(),
            modules: new_modules(),
            ctl: crate::task::current().unwrap_or_default(),
            fast: crate::stdlib::fast_table(),
            young: Vec::new(),
            old: Vec::new(),
            old_limit: CYCLE_OLD_MIN,
        }
    }

    // ------------------------------------------------------------------
    // 진입점
    // ------------------------------------------------------------------

    pub fn run(&mut self, main_fn: Arc<CompiledFn>) -> Result<(), RuntimeError> {
        if !self.fixed_globals {
            if let Some(m) = &main_fn.module {
                self.globals = Globals::new(m.names.clone(), &m.vars);
            }
        }
        let closure = Arc::new(VmClosure { func: main_fn, upvals: Vec::new(), globals: self.globals.clone() });
        let _entered = crate::task::enter(self.ctl.clone());
        self.call_closure(closure.into(), std::iter::empty(), Span::new(0, 0)).map(|_| ())
    }

    /// 사용자 함수를 이 자리에서 부르되, ctl이 취소되면 멈추게 한다 (timeout).
    /// 같은 작업 안의 호출이므로 변수는 평범한 호출처럼 공유된다.
    pub(crate) fn call_with_ctl(
        &mut self,
        callee: &VmValue,
        ctl: Arc<TaskCtl>,
        span: Span,
    ) -> Result<VmValue, RuntimeError> {
        let _fwd = crate::task::forward_cancel(&ctl);
        let _entered = crate::task::enter(ctl.clone());
        let outer = std::mem::replace(&mut self.ctl, ctl);
        let r = self.call_value(callee, [], span).and_then(|v| auto_resolve(v, span));
        self.ctl = outer;
        r
    }

    /// `bang test`용: 전역 슬롯의 값이 클로저면 인자 없이 **격리 실행**한다 (spawn과 같은 격리 —
    /// 테스트끼리 전역 변경이 보이지 않는다). 클로저가 아니면 None.
    pub fn run_global_fn_isolated(&self, slot: usize) -> Option<Result<VmValue, RuntimeError>> {
        match self.globals.get(slot)? {
            VmValue::Closure(c) => {
                let (iso, states) = isolate_closure(&c);
                let ctl = crate::task::current().unwrap_or_default();
                let r = Vm::run_spawned(self.output.clone(), iso, Vec::new(), Span::new(0, 0), ctl);
                crate::cycles::collect(states);
                Some(r)
            }
            _ => None,
        }
    }

    /// 격리된 클로저를 새 VM에서 끝까지 실행한다 (작업의 몸통).
    /// `call_span`: 작업을 시작한 지점 (인자 수 에러 등 작업 시작 전 에러의 위치).
    pub(crate) fn run_spawned(
        output: Output,
        closure: Arc<VmClosure>,
        args: Vec<VmValue>,
        call_span: Span,
        ctl: Arc<TaskCtl>,
    ) -> Result<VmValue, RuntimeError> {
        Vm::task(output, closure.globals.clone(), ctl, |vm| {
            vm.call_closure(closure.into(), args.into_iter(), call_span)
        })
    }

    /// 새 VM에서 작업 하나의 일을 한다.
    pub(crate) fn task<T>(output: Output, globals: Arc<Globals>, ctl: Arc<TaskCtl>, f: impl FnOnce(&mut Vm) -> T) -> T {
        let _entered = crate::task::enter(ctl);
        let mut vm = Vm::build(globals, output, 64);
        let result = f(&mut vm);
        // 작업이 끝났다: VM을 버린 뒤 작업 안에서 생긴 순환을 수집 (결과 값은 외부 참조로 살아 있다)
        let mut states = std::mem::take(&mut vm.young);
        states.append(&mut vm.old);
        drop(vm);
        crate::cycles::collect(states);
        result
    }

    /// 실행 중인 함수가 적힌 파일 (메인 파일이면 None).
    pub(crate) fn current_file(&self) -> Option<Arc<str>> {
        self.frames.last().and_then(|f| f.closure.func.file.clone())
    }

    /// 내장 함수에서 사용자 함수를 부른다 (map·sort_by의 콜백 등).
    pub(crate) fn call_value(
        &mut self,
        callee: &VmValue,
        args: impl IntoIterator<Item = VmValue>,
        span: Span,
    ) -> Result<VmValue, RuntimeError> {
        match callee {
            VmValue::Closure(c) => {
                // Safety: callee를 빌린 동안(이 호출이 끝날 때까지) 클로저는 살아 있다.
                let c = unsafe { Callee::borrowed(c) };
                self.call_closure(c, args.into_iter(), span)
            }
            VmValue::Builtin(i) => {
                let args: Result<Vec<_>, _> = args.into_iter().map(|a| builtin_arg(*i, a, span)).collect();
                self.call_builtin(*i, args?, span)
            }
            VmValue::Future(f) => {
                let f = f.resolve()?;
                self.call_value(&f, args, span)
            }
            other => Err(not_callable(other, span)),
        }
    }

    fn call_closure(
        &mut self,
        c: Callee,
        args: impl Iterator<Item = VmValue>,
        span: Span,
    ) -> Result<VmValue, RuntimeError> {
        if crate::stack::is_low() {
            return Err(RuntimeError::new("콜백 중첩이 너무 깊음", span).with_kind(kind::LIMIT));
        }
        let at = self.frames.last().map_or(0, |f| f.base + f.closure.func.nregs);
        let mut n = 0;
        for a in args {
            self.reserve(at + n + 1)?;
            self.stack[at + n] = a;
            n += 1;
        }
        let depth = self.frames.len();
        if let Err(mut e) = self.push_frame(c, at, n, at) {
            (at..at + n).for_each(|i| self.stack[i] = VmValue::Nil);
            if e.span.line == 0 {
                e.span = span;
            }
            return Err(e);
        }
        self.exec(depth).map(|()| std::mem::take(&mut self.stack[at]))
    }

    /// 스택이 적어도 n칸이 되게 한다.
    #[inline]
    fn reserve(&mut self, n: usize) -> Result<(), RuntimeError> {
        if n > self.stack.len() {
            self.grow(n)?;
        }
        Ok(())
    }

    #[cold]
    fn grow(&mut self, n: usize) -> Result<(), RuntimeError> {
        if n > MAX_STACK {
            return Err(err(kind::LIMIT, "호출 스택 한도 초과 — 재귀가 끝나지 않는 것은 아닌지 확인하세요"));
        }
        self.stack.resize((n * 2).min(MAX_STACK), VmValue::Nil);
        Ok(())
    }

    /// 인자 argc개가 stack[base..]에 놓인 상태에서 프레임을 만든다.
    #[inline]
    fn push_frame(&mut self, c: Callee, base: usize, argc: usize, ret: usize) -> Result<(), RuntimeError> {
        let f = &c.func;
        let (arity, min, nregs) = (f.arity, f.min_arity, f.nregs);
        let rest = f.rest;
        if (argc != arity || rest) && (argc < min || (argc > arity && !rest)) {
            return Err(arity_error(f, argc));
        }
        self.reserve(base + nregs.max(argc))?;
        if self.frames.len() >= MAX_FRAMES {
            return Err(err(
                kind::LIMIT,
                format!("재귀가 너무 깊음 ({MAX_FRAMES}단계) — 끝나는 조건이 빠지지 않았는지 확인하세요"),
            ));
        }
        for i in argc..arity {
            self.stack[base + i] = VmValue::Undef;
        }
        if rest {
            let extra = (arity..argc).map(|i| std::mem::take(&mut self.stack[base + i])).collect();
            self.stack[base + arity] = VmValue::list(extra);
        }
        self.frames.push(Frame { closure: c, base, pc: 0, ret, dirty: false });
        Ok(())
    }

    // ------------------------------------------------------------------
    // 순환 수집
    // ------------------------------------------------------------------

    /// 순환 후보를 늙은 세대에 넣는다 (모듈 전역 등 오래 사는 상태).
    pub(crate) fn adopt_states(&mut self, states: Vec<StateRef>) {
        self.old.extend(states);
    }

    /// 버려지는 값이 붙잡힌 셀이면 순환 후보로 남긴다.
    fn discard(&mut self, v: VmValue) {
        if let VmValue::Cell(c) = v {
            if Arc::strong_count(&c) > 1 {
                self.young.push(StateRef::Cell(c));
                if self.young.len() >= CYCLE_YOUNG_MAX {
                    self.collect_cycles();
                }
            }
        }
    }

    pub(crate) fn collect_cycles(&mut self) {
        let mut candidates = std::mem::take(&mut self.young);
        let with_old = self.old.len() >= self.old_limit;
        if with_old {
            candidates.append(&mut self.old);
        }
        self.old.extend(crate::cycles::collect(candidates));
        if with_old {
            self.old_limit = (self.old.len() * 2).max(CYCLE_OLD_MIN);
        }
    }

    // ------------------------------------------------------------------
    // 작업 (구조적 동시성)
    // ------------------------------------------------------------------

    /// 만든 작업을 지금 스코프에 등록한다. 오래 도는 스코프(서버의 accept 반복)가 끝난 작업을 계속
    /// 쌓지 않도록, 목록이 길어지면 끝난 것을 걷어 낸다.
    fn register_task(&mut self, f: Arc<VmFuture>) {
        let depth = self.frames.len();
        self.tasks.push((depth, f));
        if let Some(f) = self.frames.last_mut() {
            f.dirty = true;
        }
        if self.tasks.len() >= self.tasks_limit {
            // parallel 블록은 시작 위치를 기억하므로 가장 안쪽 블록의 것만 걷어 낸다
            let start = self.par.last().map_or(0, |(_, s)| *s);
            let mut recent = self.tasks.split_off(start);
            let mut kept_err = false;
            recent.retain(|(d, t)| {
                if *d != depth || !t.is_done() {
                    return true;
                }
                if t.failed_unobserved() {
                    // 아무도 이 Future를 쥐고 있지 않으면 에러를 볼 길이 스코프 끝뿐이다 — 그 스코프가 끝나지
                    // 않을 수도 있으므로 지금 알린다. 첫 에러는 스코프 끝에서 던지려고 남겨 둔다.
                    if Arc::strong_count(t) > 1 {
                        return true;
                    }
                    if kept_err {
                        warn_task_error(t.join_unobserved());
                        return false;
                    }
                    kept_err = true;
                    return true;
                }
                false
            });
            self.tasks.append(&mut recent);
            // 끝난 작업의 결과(클 수 있다)가 많이 쌓이기 전에 다시 훑는다 — 훑는 비용은 spawn마다 몇 개꼴이다
            self.tasks_limit = self.tasks.len() + (self.tasks.len() / 8).max(64);
        }
    }

    /// from 이후의 작업을 모두 조인하고, 아직 아무도 받아 보지 않은 첫 에러를 돌려준다.
    /// 하나가 실패하면 아직 끝나지 않은 나머지는 취소한다.
    fn join_tasks(&mut self, from: usize) -> Result<(), RuntimeError> {
        let mut first = Ok(());
        let tasks = self.tasks.split_off(from);
        crate::future::Group::watch(&tasks);
        for (_, t) in tasks {
            let r = t.join_unobserved();
            // 형제의 실패 때문에 취소된 작업의 "취소됨"은 원인이 아니다
            if first.is_ok() && !r.as_ref().is_err_and(|e| e.kind == kind::CANCELLED && t.ctl().is_cancelled()) {
                first = r;
            }
        }
        // 기다리던 이 작업 자신이 취소됐다면 자식의 결과와 상관없이 여기서 멈춘다
        crate::task::check_cancel()?;
        first
    }

    fn spawn(&mut self, callee: VmValue, args: Vec<VmValue>, used: bool, span: Span) -> Result<VmValue, RuntimeError> {
        let closure = match auto_resolve(callee, span)? {
            VmValue::Closure(c) => c,
            other => return Err(err(kind::TYPE, format!("spawn: 클로저 필요, {} 발견", other.type_name()))),
        };
        // 호출 대상과 인자를 한 격리기로 — 인자 안의 객체가 대상과 상태를 공유하면 복사본에서도 공유
        let mut iso = Isolator::new();
        let closure = iso.closure(&closure);
        let args: Vec<VmValue> = args.into_iter().map(|a| iso.isolate(a)).collect();
        let states = iso.finish();
        let future = VmFuture::child(used);
        let (ctl, output) = (future.ctl().clone(), self.output.clone());
        future.start(move || {
            let r = Vm::run_spawned(output, closure, args, span, ctl);
            // 작업용으로 복사한 상태(모듈 전역 ↔ 함수 순환)를 정리
            crate::cycles::collect(states);
            r
        });
        self.register_task(future.clone());
        Ok(VmValue::Future(future))
    }

    // ------------------------------------------------------------------
    // 예외·되감기
    // ------------------------------------------------------------------

    /// 지금 실행 중인 함수가 직접 실행된 파일의 것인가 (모듈의 함수에는 파일 이름이 적혀 있다).
    pub(crate) fn in_main_file(&self) -> bool {
        self.frames.last().is_none_or(|f| f.closure.func.file.is_none())
    }

    pub(crate) fn current_span(&self) -> Span {
        self.frames.last().map_or(Span::new(0, 0), frame_span)
    }

    /// 실행: 프레임 수가 stop으로 돌아올 때까지. 이 구간 안에서 잡히는 예외는 여기서 처리한다.
    /// 잡히지 않으면 구간의 프레임을 모두 정리하고 (작업은 조인) 에러를 돌려준다.
    fn exec(&mut self, stop: usize) -> Result<(), RuntimeError> {
        loop {
            let Err(mut e) = self.run_loop(stop) else { return Ok(()) };
            // 위치가 없는 에러에는 실행 중이던 지점을, 파일은 그 함수의 소스 파일을 붙인다 (헌법 7조)
            // (이미 지나온 길이 적혀 있으면 자리가 정해진 에러다 — 파일이 비어 있는 것은 메인 파일이라는 뜻)
            if self.frames.len() > stop && e.trace.is_empty() {
                if e.span.line == 0 {
                    e.span = self.current_span();
                }
                if e.file.is_none() {
                    e.file = self.current_file();
                }
            }
            // 취소는 catch로 잡히지 않지만 finally는 실행한다
            while e.fatal && self.handlers.last().is_some_and(|h| h.depth > stop && !h.fin) {
                self.handlers.pop();
            }
            if self.handlers.last().is_some_and(|h| h.depth > stop) {
                let Some(h) = self.handlers.pop() else { continue };
                // 맵으로 잡히는 에러는 다시 던져질 수 있으니 여기까지 온 길을 남긴다
                if h.fin || e.thrown.as_ref().is_none_or(|v| matches!(**v, VmValue::Map(_))) {
                    self.push_trace(&mut e, h.depth);
                }
                self.unwind(h.depth, h.par);
                let value = if h.fin {
                    let cancelled = self.ctl.take_cancel();
                    let pc = self.frames.last().map_or(0, |f| f.pc);
                    self.suspended.push(Suspended { depth: h.depth, error: e, pc, cancelled });
                    VmValue::Nil
                } else {
                    // 사용자 throw는 던진 값 그대로, 내장 에러는 {kind, message, line, col} 맵
                    let v = e.thrown.take().map(|v| *v).unwrap_or_else(|| error_to_value(&e));
                    self.remember(&v, e, h.depth);
                    v
                };
                if let Some(f) = self.frames.last_mut() {
                    f.pc = h.pc;
                    // 핸들러 위의 레지스터는 모두 죽은 값이다 (블록 안에서 만든 셀 포함)
                    let (at, end) = (f.base + h.reg, f.base + f.closure.func.nregs);
                    for i in at..end {
                        let v = std::mem::take(&mut self.stack[i]);
                        self.discard(v);
                    }
                    self.stack[at] = value;
                }
                continue;
            }
            self.push_trace(&mut e, stop);
            let par = self.par.iter().take_while(|(d, _)| *d <= stop).count();
            self.unwind(stop, par);
            // 잡히지 않은 throw: 메시지를 만든다 (다시 던진 내장 에러 맵이면 원래 에러의 종류와 메시지로)
            if e.message.is_empty() {
                if let Some(v) = &e.thrown {
                    match ops::thrown_error(v) {
                        Some((kind, message)) => (e.kind, e.message) = (kind, message),
                        None => e.message = format!("잡히지 않은 예외: {v}"),
                    }
                }
            }
            return Err(e);
        }
    }

    /// 잡힌 맵이 어디서 온 에러인지 적어 둔다.
    fn remember(&mut self, v: &VmValue, e: RuntimeError, depth: usize) {
        const KEEP: usize = 4;
        let VmValue::Map(m) = v else { return };
        let Some(f) = depth.checked_sub(1).and_then(|i| self.frames.get(i)) else { return };
        let (func, pc) = (f.closure.func.clone(), f.pc);
        if self.caught.len() == KEEP {
            self.caught.remove(0);
        }
        self.caught.push(Caught {
            map: Arc::downgrade(m),
            span: e.span,
            file: e.file,
            trace: e.trace,
            func,
            depth,
            pc,
        });
    }

    /// 다시 던진 값이면 처음 난 자리와 호출 경로를 되살린다. 잡은 함수 안에서 던졌으면 에러가 지나간 명령도 돌려준다.
    #[cold]
    fn rethrow(&mut self, v: VmValue) -> (RuntimeError, Option<usize>) {
        let mut e = RuntimeError::no_span("");
        let mut pc = None;
        if let VmValue::Map(m) = &v {
            if let Some(i) = self.caught.iter().rposition(|c| c.map.as_ptr() == Arc::as_ptr(m)) {
                let c = self.caught.remove(i);
                (e.span, e.file, e.trace) = (c.span, c.file, c.trace);
                let here = self.frames.last().filter(|_| self.frames.len() == c.depth);
                pc = here.filter(|f| Arc::ptr_eq(&f.closure.func, &c.func)).map(|_| c.pc);
            }
        }
        e.thrown = Some(Box::new(v));
        (e, pc)
    }

    /// 지금까지의 호출 경로를 에러에 덧붙인다 (depth 위의 프레임, 안쪽부터).
    fn push_trace(&self, e: &mut RuntimeError, depth: usize) {
        const HEAD: usize = 24;
        const TAIL: usize = 8;
        let total = self.frames.len().saturating_sub(depth);
        for (i, f) in self.frames.iter().rev().take(total).enumerate() {
            if total > HEAD + TAIL + 1 && i >= HEAD && i < total - TAIL {
                if i == HEAD {
                    e.trace.push(TraceFrame {
                        func: Some(format!("… {}단계 생략 …", total - HEAD - TAIL)),
                        file: None,
                        span: Span::new(0, 0),
                    });
                }
                continue;
            }
            e.trace.push(TraceFrame {
                func: f.closure.func.name.clone(),
                file: f.closure.func.file.clone(),
                span: frame_span(f),
            });
        }
    }

    /// 프레임을 depth까지, parallel 블록을 par까지 되감는다. 그 안의 작업은 모두 취소하고 조인한다
    /// (작업 누수 불가 — 헌법 3조). 예외가 이미 전파 중이므로 작업의 에러는 경고로만 알린다.
    fn unwind(&mut self, depth: usize, par: usize) {
        let mut from = self.tasks.partition_point(|(d, _)| *d <= depth);
        if let Some((_, start)) = self.par.get(par) {
            from = from.min(*start);
        }
        self.par.truncate(par);
        if from < self.tasks.len() {
            let tasks = self.tasks.split_off(from);
            tasks.iter().for_each(|(_, t)| t.ctl().cancel());
            for (_, t) in tasks {
                match t.join_unobserved() {
                    Err(e) if e.kind == kind::CANCELLED => {}
                    r => warn_task_error(r),
                }
            }
        }
        while self.handlers.last().is_some_and(|h| h.depth > depth) {
            self.handlers.pop();
        }
        while self.suspended.last().is_some_and(|s| s.depth > depth) {
            self.suspended.pop();
        }
        while self.frames.len() > depth {
            if let Some(f) = self.frames.pop() {
                for i in f.base..f.base + f.closure.func.nregs {
                    let v = std::mem::take(&mut self.stack[i]);
                    self.discard(v);
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // 내장 함수
    // ------------------------------------------------------------------

    pub(crate) fn call_builtin(&mut self, idx: usize, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
        let Some(b) = crate::stdlib::BUILTINS.get(idx) else {
            return Err(RuntimeError::new(format!("알 수 없는 내장 함수 번호: {idx}"), span));
        };
        let n = args.len();
        if n < b.min as usize || (n > b.max as usize && b.max != crate::stdlib::MANY) {
            return Err(builtin_arity_error(b, n, span));
        }
        // 권한 모드: 모든 빌트인 호출이 여기를 지나므로 경로와 무관하게 같은 검사를 받는다
        if crate::permissions::active() {
            if let Err(m) = crate::permissions::check(b.name, &args) {
                return Err(RuntimeError::new(m, span).with_kind(kind::PERMISSION));
            }
        }
        let _waiting = crate::stdlib::may_block(idx).then(crate::scheduler::blocking);
        (b.func)(self, args, span).map_err(|e| {
            // 콜백 안에서 난 에러는 이미 제 종류를 갖고 있다
            if e.thrown.is_some() || !e.trace.is_empty() {
                e
            } else {
                crate::stdlib::categorize_error(b.name, e)
            }
        })
    }

    // ------------------------------------------------------------------
    // 느린 경로 (실행 루프 밖으로 뺀 일들)
    // ------------------------------------------------------------------

    /// 지금 프레임에서 더는 쓰이지 않는 임시 레지스터를 비운다. 죽은 임시 값이 컨테이너를 함께 쥐고 있으면
    /// 제자리 변경 대신 복사가 일어나므로, 복사하기 직전에만 부른다.
    #[cold]
    #[inline(never)]
    fn sweep(&mut self, pc: usize) {
        let Some(f) = self.frames.last() else { return };
        let func = &f.closure.func;
        let top = func.tops.get(pc).copied().unwrap_or(0) as usize;
        for v in &mut self.stack[f.base + top..f.base + func.nregs] {
            if !matches!(v, VmValue::Cell(_)) {
                *v = VmValue::Nil;
            }
        }
    }

    #[inline(never)]
    fn frame_exit(&mut self) -> Result<(), RuntimeError> {
        let depth = self.frames.len();
        while self.handlers.last().is_some_and(|h| h.depth >= depth) {
            self.handlers.pop();
        }
        while self.suspended.last().is_some_and(|s| s.depth >= depth) {
            self.suspended.pop();
        }
        while self.par.last().is_some_and(|(d, _)| *d >= depth) {
            self.par.pop();
        }
        let from = self.tasks.partition_point(|(d, _)| *d < depth);
        self.join_tasks(from)
    }
}

/// 내장 함수에 넘길 인자: Future는 기다려 값으로 바꾼다 (Future 자체를 다루는 내장 함수는 그대로).
#[inline]
fn builtin_arg(idx: usize, v: VmValue, span: Span) -> Result<VmValue, RuntimeError> {
    match &v {
        VmValue::Future(_) if !crate::stdlib::takes_future(idx) => auto_resolve(v, span),
        _ => Ok(v),
    }
}

fn frame_span(f: &Frame) -> Span {
    f.closure.func.spans.get(f.pc.saturating_sub(1)).copied().unwrap_or(Span::new(0, 0))
}

fn warn_task_error(r: Result<(), RuntimeError>) {
    if let Err(e) = r {
        crate::diagnostics::report(&e, "경고: spawn된 작업에서 처리되지 않은 에러");
    }
}

#[cold]
fn not_callable(v: &VmValue, span: Span) -> RuntimeError {
    RuntimeError::new(format!("호출할 수 없는 값: {}", v.type_name()), span).with_kind(kind::TYPE)
}

#[cold]
fn builtin_arity_error(b: &crate::stdlib::Builtin, got: usize, span: Span) -> RuntimeError {
    let need = match (b.min, b.max) {
        (lo, hi) if lo == hi => format!("{lo}개"),
        (lo, crate::stdlib::MANY) => format!("{lo}개 이상"),
        (lo, hi) => format!("{lo}~{hi}개"),
    };
    RuntimeError::new(format!("{}(): {need} 인자 필요, {got}개 전달", b.name), span).with_kind(kind::ARGUMENT)
}

#[cold]
fn arity_error(func: &CompiledFn, got: usize) -> RuntimeError {
    let need = if func.rest {
        format!("{}개 이상", func.min_arity)
    } else if func.min_arity == func.arity {
        format!("{}개", func.arity)
    } else {
        format!("{}~{}개", func.min_arity, func.arity)
    };
    err(kind::ARGUMENT, format!("인자 개수 불일치: {need} 기대, {got}개 전달"))
}

/// 덧셈의 느린 경로. dst == a면 a의 자리에서 이어 붙인다.
///
/// Safety: 세 포인터 모두 초기화된 레지스터.
#[inline(never)]
unsafe fn add_slow(dst: *mut VmValue, a: *mut VmValue, b: *const VmValue) -> Result<(), RuntimeError> {
    let resolved;
    let mut rhs = &*b;
    if let VmValue::Future(f) = rhs {
        resolved = f.resolve()?;
        rhs = &resolved;
    }
    if let VmValue::Future(f) = &*a {
        let l = f.resolve()?;
        put(dst, ops::add(&l, rhs)?);
        return Ok(());
    }
    if std::ptr::eq(dst, a) {
        if std::ptr::eq(a as *const VmValue, rhs) {
            let r = rhs.clone();
            return ops::add_assign(&mut *a, &r);
        }
        return ops::add_assign(&mut *a, rhs);
    }
    let v = ops::add(&*a, rhs)?;
    put(dst, v);
    Ok(())
}

#[inline(never)]
fn arith_slow(op: Arith, a: &VmValue, b: &VmValue) -> Result<VmValue, RuntimeError> {
    if matches!(a, VmValue::Future(_)) || matches!(b, VmValue::Future(_)) {
        // 왼쪽부터 기다린다
        let l = auto_resolve(a.clone(), Span::new(0, 0))?;
        let r = auto_resolve(b.clone(), Span::new(0, 0))?;
        return ops::arith(op, &l, &r);
    }
    ops::arith(op, a, b)
}

#[inline(never)]
fn compare_slow(c: Cmp, a: &VmValue, b: &VmValue) -> Result<bool, RuntimeError> {
    if matches!(a, VmValue::Future(_)) || matches!(b, VmValue::Future(_)) {
        let l = auto_resolve(a.clone(), Span::new(0, 0))?;
        let r = auto_resolve(b.clone(), Span::new(0, 0))?;
        return ops::compare(c, &l, &r);
    }
    ops::compare(c, a, b)
}

/// 레지스터의 Future를 결과 값으로 바꿔 둔다.
#[inline(always)]
fn settle(v: &mut VmValue) -> Result<(), RuntimeError> {
    if let VmValue::Future(f) = v {
        *v = f.resolve()?;
    }
    Ok(())
}

/// 참거짓 (Future는 기다린다).
#[inline(always)]
fn truthy(v: &VmValue) -> Result<bool, RuntimeError> {
    match v {
        VmValue::Bool(b) => Ok(*b),
        VmValue::Future(f) => f.resolve().map(|v| v.is_truthy()),
        v => Ok(v.is_truthy()),
    }
}

#[cold]
fn undefined_global(g: &Globals, slot: usize) -> RuntimeError {
    err(kind::ERROR, format!("'{}'은(는) 아직 정의되지 않음 — 선언이 실행되기 전에 사용했습니다", g.name(slot)))
}

/// 반복 준비: 대상이 순회 가능한지 확인한다.
fn for_prepare(v: &mut VmValue) -> Result<(), RuntimeError> {
    settle(v)?;
    match v {
        VmValue::List(_) | VmValue::Map(_) | VmValue::Str(_) | VmValue::Bytes(_) | VmValue::Channel(_) => Ok(()),
        other => Err(err(kind::TYPE, format!("for-in: List/Map/Str/Bytes/Channel 필요, {} 발견", other.type_name()))),
    }
}

/// 반복의 다음 원소. pos는 다음 위치로 갱신된다.
fn for_next(v: &VmValue, pos: &mut usize) -> Result<Option<VmValue>, RuntimeError> {
    let i = *pos;
    Ok(match v {
        VmValue::List(l) => {
            *pos += 1;
            l.get(i).cloned()
        }
        VmValue::Map(m) => m.next_from(i).map(|(k, _, next)| {
            *pos = next;
            key_value(k)
        }),
        // 위치는 바이트 단위
        VmValue::Str(s) => s.as_str()[i..].chars().next().map(|c| {
            *pos += c.len_utf8();
            char_value(&s.as_str()[i..*pos])
        }),
        VmValue::Bytes(b) => {
            *pos += 1;
            b.get(i).map(|x| VmValue::Int(*x as i64))
        }
        VmValue::Channel(ch) => ch.recv()?,
        _ => None,
    })
}

/// 정수 범위의 반복 횟수 (range(start, end, step)과 같은 규칙).
pub(crate) fn range_count(start: i64, end: i64, step: i64) -> i64 {
    let (s, e, st) = (start as i128, end as i128, step as i128);
    let n = if st > 0 { (e - s + st - 1).div_euclid(st) } else { (s - e - st - 1).div_euclid(-st) };
    n.clamp(0, i64::MAX as i128) as i64
}

/// 리스트를 n개로 분해.
fn unpack(v: &VmValue, n: usize) -> Result<Arc<List>, RuntimeError> {
    match v {
        VmValue::List(items) if items.len() == n => Ok(items.clone()),
        VmValue::List(items) => Err(err(kind::VALUE, format!("분해: 값 {n}개 기대, {}개 발견", items.len()))),
        other => Err(err(kind::VALUE, format!("분해: List 필요, {} 발견", other.type_name()))),
    }
}

/// 채널로 보낼 수 있는 값인지 — 함수·채널·Future·TCP 같은 참조 타입은 컨테이너 안에 있어도 에러.
pub(crate) fn check_sendable(v: &VmValue, span: Span) -> Result<(), RuntimeError> {
    match v {
        VmValue::Nil | VmValue::Bool(_) | VmValue::Int(_) | VmValue::Float(_) | VmValue::Str(_) | VmValue::Bytes(_) => {
            Ok(())
        }
        VmValue::List(l) => crate::stack::deep(|| l.iter().try_for_each(|x| check_sendable(x, span))),
        VmValue::Map(m) => crate::stack::deep(|| m.values().try_for_each(|x| check_sendable(x, span))),
        other => Err(RuntimeError::new(
            format!(
                "send(): {}은(는) 채널로 보낼 수 없음 (데이터 값만 전송 가능: int/float/bool/str/bytes/nil/list/map)",
                other.type_name()
            ),
            span,
        )
        .with_kind(kind::VALUE)),
    }
}
