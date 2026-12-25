// Bang — 런타임 공용 타입: RuntimeError, BangChannel

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use crate::deadlock::On;
use crate::lexer::token::Span;
use crate::task::{self, Poke, Signal};
use crate::value::VmValue;

// ============================================================================
// RuntimeError
// ============================================================================

#[derive(Debug, Clone)]
pub struct RuntimeError {
    pub message: String,
    pub span: Span,
    /// 에러 종류 (Phase 48). `catch e`에서 `e.kind`로 보인다. 목록은 [`kind`] 모듈 (SPEC 8.2).
    pub kind: &'static str,
    /// 에러가 난 소스 파일 (Phase 56) — import한 모듈 안의 에러면 그 모듈 경로. None이면 실행 중인 메인 파일.
    pub file: Option<std::sync::Arc<str>>,
    /// 잡히지 않은 사용자 `throw`의 원래 값 (Phase 62). 작업(spawn·parallel_map)이나 내장 함수의 콜백 경계를
    /// 건너 바깥 `catch`에 도달하면 에러 맵 대신 이 값이 그대로 바인딩된다 ("throw한 값은 그대로", SPEC 8.1).
    pub thrown: Option<Box<VmValue>>,
    /// 호출 경로 (안쪽부터) — 잡히지 않은 에러를 보여 줄 때 쓴다 (Phase 67).
    pub trace: Vec<TraceFrame>,
    /// 취소처럼 `catch`가 삼킬 수 없는 에러 (Phase 69). 되감기는 끝까지 간다.
    pub fatal: bool,
}

/// 호출 경로 한 칸: 어떤 함수의 어디를 실행하던 중이었는가.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceFrame {
    pub func: Option<String>,
    pub file: Option<Arc<str>>,
    pub span: Span,
}

/// `catch e`의 `e.kind` 값 (SPEC 8.2). 대외 계약이므로 이름을 바꾸지 않는다.
pub mod kind {
    /// 0으로 나누기 / 나머지
    pub const ZERO_DIVISION: &str = "zero_division";
    /// 정수 오버플로
    pub const OVERFLOW: &str = "overflow";
    /// 리스트/문자열/바이트 인덱스 범위 초과
    pub const INDEX: &str = "index";
    /// 맵에 없는 키 읽기/갱신
    pub const KEY: &str = "key";
    /// 연산·호출·접근 대상의 타입이 맞지 않음 (타입 힌트 위반 포함)
    pub const TYPE: &str = "type";
    /// 빌트인/함수 인자 개수·타입 잘못
    pub const ARGUMENT: &str = "argument";
    /// 형식은 맞지만 값이 잘못됨 (JSON/정규식 파싱, 분해 길이, 변환 실패 등)
    pub const VALUE: &str = "value";
    /// 파일·네트워크·프로세스
    pub const IO: &str = "io";
    /// assert / assert_eq 실패
    pub const ASSERTION: &str = "assertion";
    /// import 실패
    pub const IMPORT: &str = "import";
    /// 권한 모드에서 허가하지 않은 파일·네트워크·프로세스·환경 변수 접근 (Phase 64)
    pub const PERMISSION: &str = "permission";
    /// 실행 한도 초과 — 재귀 깊이 등 (Phase 67)
    pub const LIMIT: &str = "limit";
    /// 정해진 시간 안에 끝나지 않음 (Phase 69)
    pub const TIMEOUT: &str = "timeout";
    /// 작업이 취소됨 (Phase 69)
    pub const CANCELLED: &str = "cancelled";
    /// 모든 작업이 서로를 기다려 더 나아갈 수 없음 (Phase 75)
    pub const DEADLOCK: &str = "deadlock";
    /// 그 밖의 런타임 에러
    pub const ERROR: &str = "error";

    /// 전체 목록 (다시 던진 에러 맵 복원용).
    pub const ALL: &[&str] = &[
        ZERO_DIVISION,
        OVERFLOW,
        INDEX,
        KEY,
        TYPE,
        ARGUMENT,
        VALUE,
        IO,
        ASSERTION,
        IMPORT,
        PERMISSION,
        ERROR,
        LIMIT,
        TIMEOUT,
        CANCELLED,
        DEADLOCK,
    ];
}

impl RuntimeError {
    pub fn new(msg: impl Into<String>, span: Span) -> Self {
        Self { message: msg.into(), span, kind: kind::ERROR, file: None, thrown: None, trace: Vec::new(), fatal: false }
    }
    pub fn no_span(msg: impl Into<String>) -> Self {
        Self::new(msg, Span::new(0, 0))
    }
    /// 종류 지정 (빌더).
    pub fn with_kind(mut self, k: &'static str) -> Self {
        self.kind = k;
        self
    }
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.file, self.span.line) {
            (None, 0) => write!(f, "런타임 오류: {}", self.message),
            (None, _) => write!(f, "[{}:{}] 런타임 오류: {}", self.span.line, self.span.col, self.message),
            (Some(file), 0) => write!(f, "[{file}] 런타임 오류: {}", self.message),
            (Some(file), _) => write!(f, "[{file} {}:{}] 런타임 오류: {}", self.span.line, self.span.col, self.message),
        }
    }
}

impl std::error::Error for RuntimeError {}

// ============================================================================
// BangChannel — 작업 사이의 메시지 통로
// ============================================================================

struct ChannelState {
    queue: VecDeque<VmValue>,
    closed: bool,
    /// select가 기다리는 신호들 (값이 들어오거나 닫히면 깨운다)
    watchers: Vec<Arc<Signal>>,
}

/// 채널로 전달되는 값은 **데이터 전용**이다 (SPEC 6.4) — `check_sendable`을 지난 값만 넣는다.
/// 데이터는 COW라 Arc만 옮겨도 받는 쪽이 고치면 그때 복사된다 (관찰상 깊은 복사와 같다).
pub struct BangChannel {
    state: Mutex<ChannelState>,
    readable: Condvar,
    writable: Condvar,
    /// None = 무제한
    capacity: Option<usize>,
    /// 있으면 쌓지 않고 바로 넘긴다 (HTTP 응답 본문을 흘려 보낼 때)
    sink: Option<Box<Sink>>,
}

/// 채널에 보낸 값을 받는 함수.
pub type Sink = dyn Fn(VmValue) -> Result<(), RuntimeError> + Send + Sync;

impl fmt::Debug for BangChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<channel>")
    }
}

impl Poke for BangChannel {
    fn poke(&self) {
        drop(self.lock());
        self.readable.notify_all();
        self.writable.notify_all();
    }
}

/// 논블로킹 수신 결과.
pub enum TryRecv {
    Value(VmValue),
    /// 아직 값 없음 (열려 있음)
    Empty,
    /// 닫혔고 버퍼도 비어 있음
    Closed,
}

impl BangChannel {
    pub fn new(capacity: Option<usize>) -> Self {
        Self {
            state: Mutex::new(ChannelState { queue: VecDeque::new(), closed: false, watchers: Vec::new() }),
            readable: Condvar::new(),
            writable: Condvar::new(),
            capacity,
            sink: None,
        }
    }

    /// 보내기만 할 수 있는 채널: 보낸 값은 보낸 쪽 스레드에서 바로 f로 간다.
    pub fn to_sink(f: Box<Sink>) -> Self {
        Self { sink: Some(f), ..Self::new(None) }
    }

    fn lock(&self) -> MutexGuard<'_, ChannelState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// 보내기. 용량이 정해진 채널이 가득 차면 자리가 날 때까지 기다린다.
    pub fn send(self: &Arc<Self>, value: VmValue) -> Result<(), RuntimeError> {
        // 잠금(g)보다 먼저 선언해 나중에 버려지게 한다 — 기다림을 푸는 일은 채널의 잠금 밖에서
        let mut waiting = None;
        let mut g = self.lock();
        if let Some(f) = self.sink.as_ref().filter(|_| !g.closed) {
            drop(g);
            return f(value);
        }
        if self.is_full(&g) {
            drop(g);
            let me = self.clone();
            let w = task::waiting_on_tasks(On::Send, self.clone(), true, move || !me.is_full(&me.lock()));
            g = self.lock();
            let w = waiting.insert(w);
            while self.is_full(&g) {
                w.check()?;
                g = self.writable.wait(g).unwrap_or_else(|p| p.into_inner());
            }
            w.wake();
        }
        if g.closed {
            return Err(RuntimeError::no_span("채널이 닫혔습니다"));
        }
        g.queue.push_back(value);
        for w in g.watchers.drain(..) {
            w.set();
        }
        drop(g);
        self.readable.notify_one();
        Ok(())
    }

    /// 보내면 기다려야 하는가.
    fn is_full(&self, g: &ChannelState) -> bool {
        !g.closed && self.capacity.is_some_and(|cap| g.queue.len() >= cap)
    }

    /// 값이 올 때까지 기다려 받는다. 닫히고 비었으면 None.
    pub fn recv(self: &Arc<Self>) -> Result<Option<VmValue>, RuntimeError> {
        self.recv_as(|| {
            let me = self.clone();
            task::waiting_on_tasks(On::Recv, self.clone(), true, move || {
                let g = me.lock();
                g.closed || !g.queue.is_empty()
            })
        })
    }

    /// 런타임 안에서만 쓰는 채널에서 받는다 — 보내는 쪽이 bang 작업이 아니라 바깥 세상이다.
    pub fn recv_inner(self: &Arc<Self>) -> Result<Option<VmValue>, RuntimeError> {
        self.recv_as(|| task::waiting_on(self.clone()))
    }

    fn recv_as(&self, wait: impl FnOnce() -> task::WaitGuard) -> Result<Option<VmValue>, RuntimeError> {
        if self.sink.is_some() {
            return Err(RuntimeError::no_span("보내기만 할 수 있는 채널"));
        }
        match self.try_recv() {
            TryRecv::Value(v) => return Ok(Some(v)),
            TryRecv::Closed => return Ok(None),
            TryRecv::Empty => {}
        }
        let w = wait();
        let mut g = self.lock();
        loop {
            if !g.queue.is_empty() || g.closed {
                w.wake();
                let v = g.queue.pop_front();
                drop(g);
                self.writable.notify_one();
                return Ok(v);
            }
            w.check()?;
            g = self.readable.wait(g).unwrap_or_else(|p| p.into_inner());
        }
    }

    pub fn try_recv(&self) -> TryRecv {
        let mut g = self.lock();
        match g.queue.pop_front() {
            Some(v) => {
                drop(g);
                self.writable.notify_one();
                TryRecv::Value(v)
            }
            None if g.closed => TryRecv::Closed,
            None => TryRecv::Empty,
        }
    }

    /// 다음에 값이 들어오거나 닫힐 때 신호를 받는다 (select용).
    /// 등록 뒤에 다시 한 번 try_recv로 확인해야 놓치지 않는다.
    pub fn watch(&self, s: Arc<Signal>) {
        self.lock().watchers.push(s);
    }

    pub fn unwatch(&self, s: &Arc<Signal>) {
        self.lock().watchers.retain(|w| !Arc::ptr_eq(w, s));
    }

    pub fn close(&self) {
        let mut g = self.lock();
        g.closed = true;
        for w in g.watchers.drain(..) {
            w.set();
        }
        drop(g);
        self.readable.notify_all();
        self.writable.notify_all();
    }
}

/// 바이트 열 표시 형식: `<bytes N: 16진수>` — 앞 32바이트까지만 보이고 나머지는 `…`.
/// (리터럴 문법이 없으므로 표시는 디버깅용이며, 다시 파싱되는 형식이 아니다.)
pub fn fmt_bytes(f: &mut fmt::Formatter<'_>, b: &[u8]) -> fmt::Result {
    const SHOW: usize = 32;
    write!(f, "<bytes {}: ", b.len())?;
    for x in b.iter().take(SHOW) {
        write!(f, "{x:02x}")?;
    }
    if b.len() > SHOW {
        write!(f, "…")?;
    }
    write!(f, ">")
}
