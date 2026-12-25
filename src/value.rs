//! 값 표현 (Phase 67) — VM이 다루는 모든 값과 그 저장소.
//!
//! 설계 원칙:
//! - `VmValue`는 16바이트: 정수·실수·참거짓은 그대로, 나머지는 Arc 포인터 하나.
//! - 컨테이너(list/map/str/bytes)는 값 의미론 + copy-on-write: clone은 Arc 공유(O(1)),
//!   변경은 `Arc::make_mut`으로 공유 중일 때만 실제 복사한다. 관찰되는 의미는 깊은 복사와 같다.
//! - 클로저가 붙잡은 변수는 변수 하나당 셀(`VarCell`) 하나. 모듈 전역은 `Globals`.
//!   둘 다 한 작업(스레드)만 접근한다 — 작업 경계에서 `Isolator`가 복사한다 (isolate.rs).

use std::cell::UnsafeCell;
use std::fmt;
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;

use crate::future::VmFuture;
use crate::lexer::token::Span;
use crate::omap::OrderedMap;
use crate::op::Op;
use crate::runtime::BangChannel;
use crate::types::{Type, TypeDef};

// ============================================================================
// StrObj — 불변 문자열 + 파생 정보 캐시
// ============================================================================

const UNKNOWN: usize = usize::MAX;

/// 문자열 저장소. UTF-8 바이트와 함께 "글자 수·해시·마지막으로 찾은 글자 위치"를 캐시한다.
/// 캐시는 모두 내용에서 다시 계산할 수 있는 값이라 Relaxed 원자 연산으로 충분하다.
pub struct StrObj {
    s: String,
    /// 글자 수 (UNKNOWN = 아직 세지 않음). 바이트 길이와 같으면 전부 ASCII.
    nchars: AtomicUsize,
    /// 0 = 아직 계산하지 않음
    hash: AtomicU64,
    /// 마지막 접근 위치 (글자 번호 << 32 | 바이트 위치) — s[0], s[1], ... 순차 접근을 O(1)로.
    cursor: AtomicU64,
}

impl StrObj {
    pub fn new(s: String) -> Self {
        Self { s, nchars: AtomicUsize::new(UNKNOWN), hash: AtomicU64::new(0), cursor: AtomicU64::new(0) }
    }

    pub fn as_str(&self) -> &str {
        &self.s
    }

    /// 글자 수 (len(s)) — 처음 한 번만 센다.
    pub fn char_len(&self) -> usize {
        let n = self.nchars.load(Ordering::Relaxed);
        if n != UNKNOWN {
            return n;
        }
        let n = if self.s.is_ascii() { self.s.len() } else { self.s.chars().count() };
        self.nchars.store(n, Ordering::Relaxed);
        n
    }

    pub fn hash64(&self) -> u64 {
        let h = self.hash.load(Ordering::Relaxed);
        if h != 0 {
            return h;
        }
        let h = crate::omap::hash_str(&self.s);
        self.hash.store(h, Ordering::Relaxed);
        h
    }

    /// i번째 글자의 바이트 위치 (0 ≤ i ≤ char_len).
    fn byte_offset(&self, i: usize) -> usize {
        if self.char_len() == self.s.len() {
            return i;
        }
        // 마지막 접근 위치에서 앞/뒤로 걷는다. 4GB 이상 문자열은 커서를 쓰지 않는다.
        let small = self.s.len() < u32::MAX as usize;
        let (mut ci, mut bi) = if small {
            let c = self.cursor.load(Ordering::Relaxed);
            ((c >> 32) as usize, (c & 0xffff_ffff) as usize)
        } else {
            (0, 0)
        };
        let b = self.s.as_bytes();
        if i < ci / 2 {
            ci = 0;
            bi = 0;
        }
        while ci < i {
            bi += 1;
            while bi < b.len() && (b[bi] & 0xC0) == 0x80 {
                bi += 1;
            }
            ci += 1;
        }
        while ci > i {
            bi -= 1;
            while (b[bi] & 0xC0) == 0x80 {
                bi -= 1;
            }
            ci -= 1;
        }
        if small {
            self.cursor.store(((ci as u64) << 32) | bi as u64, Ordering::Relaxed);
        }
        bi
    }

    /// i번째 글자 (범위는 호출자가 확인).
    pub fn char_at(&self, i: usize) -> &str {
        let start = self.byte_offset(i);
        let b = self.s.as_bytes();
        let mut end = start + 1;
        while end < b.len() && (b[end] & 0xC0) == 0x80 {
            end += 1;
        }
        &self.s[start..end]
    }

    /// 글자 범위 [start, end) (범위는 호출자가 확인).
    pub fn char_slice(&self, start: usize, end: usize) -> &str {
        let a = self.byte_offset(start);
        let b = self.byte_offset(end);
        &self.s[a..b]
    }

    /// 뒤에 이어 붙이기 (Arc::make_mut으로 얻은 단독 소유 상태에서만 불린다).
    pub fn push_str(&mut self, other: &StrObj) {
        let (a, b) = (*self.nchars.get_mut(), other.nchars.load(Ordering::Relaxed));
        *self.nchars.get_mut() = if a != UNKNOWN && b != UNKNOWN { a + b } else { UNKNOWN };
        *self.hash.get_mut() = 0;
        self.s.push_str(&other.s);
    }
}

impl Clone for StrObj {
    fn clone(&self) -> Self {
        Self {
            s: self.s.clone(),
            nchars: AtomicUsize::new(self.nchars.load(Ordering::Relaxed)),
            hash: AtomicU64::new(self.hash.load(Ordering::Relaxed)),
            cursor: AtomicU64::new(0),
        }
    }
}

impl Deref for StrObj {
    type Target = str;
    fn deref(&self) -> &str {
        &self.s
    }
}

impl PartialEq for StrObj {
    fn eq(&self, other: &Self) -> bool {
        self.s == other.s
    }
}

impl fmt::Debug for StrObj {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.s)
    }
}

impl fmt::Display for StrObj {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.s)
    }
}

pub type Str = Arc<StrObj>;

/// 한 글자 문자열 — ASCII는 스레드별 표에서 꺼내 할당하지 않는다 (s[i]·for c in s의 비용).
pub fn char_value(c: &str) -> VmValue {
    thread_local! {
        static ASCII: Vec<Str> = (0u8..128).map(|b| Arc::new(StrObj::new((b as char).to_string()))).collect();
    }
    let b = c.as_bytes();
    if b.len() == 1 {
        return VmValue::Str(ASCII.with(|t| t[(b[0] & 0x7f) as usize].clone()));
    }
    VmValue::str(c)
}

// ============================================================================
// 컨테이너 — 깊게 중첩돼도 해제가 네이티브 스택을 넘치지 않게
// ============================================================================

/// 리스트·맵의 내용. 원래 컬렉션처럼 쓰되(Deref), 버릴 때 깊은 중첩을 재귀 대신 반복으로 푼다.
#[derive(Clone, Debug, Default)]
pub struct Nest<T: Contents>(T);

pub type List = Nest<Vec<VmValue>>;
pub type Map = Nest<OrderedMap<VmValue>>;

pub trait Contents: Default {
    /// 다른 컨테이너나 클로저를 담고 있는가
    fn nested(&self) -> bool;
    /// 담고 있는 값을 모두 q로 옮긴다
    fn drain_to(&mut self, q: &mut Vec<VmValue>);
}

impl Contents for Vec<VmValue> {
    fn nested(&self) -> bool {
        self.iter().any(VmValue::is_nesting)
    }
    fn drain_to(&mut self, q: &mut Vec<VmValue>) {
        q.append(self);
    }
}

impl Contents for OrderedMap<VmValue> {
    fn nested(&self) -> bool {
        self.values().any(VmValue::is_nesting)
    }
    fn drain_to(&mut self, q: &mut Vec<VmValue>) {
        q.extend(self.iter_mut().map(|(_, v)| std::mem::take(v)));
    }
}

impl<T: Contents> Nest<T> {
    /// 내용을 꺼낸다 (혼자 쓰는 값이면 복사 없음).
    pub fn take(a: Arc<Self>) -> T
    where
        T: Clone,
    {
        match Arc::try_unwrap(a) {
            Ok(mut n) => std::mem::take(&mut n.0),
            Err(a) => a.0.clone(),
        }
    }
}

impl<T: Contents> std::ops::Deref for Nest<T> {
    type Target = T;
    #[inline(always)]
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: Contents> std::ops::DerefMut for Nest<T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

impl<T: Contents> Drop for Nest<T> {
    #[inline]
    fn drop(&mut self) {
        if self.0.nested() {
            let items = std::mem::take(&mut self.0);
            unwind_drop(items);
        }
    }
}

/// 이 깊이까지는 평범하게 재귀로 버린다.
const DROP_DEPTH: u32 = 64;

thread_local! {
    static DROP_LEVEL: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static DROP_QUEUE: std::cell::RefCell<Vec<VmValue>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// 내용을 버린다. 너무 깊으면 대기열에 옮겨 두고, 가장 바깥 호출이 하나씩 이어서 버린다.
fn unwind_drop<T: Contents>(mut items: T) {
    let level = DROP_LEVEL.try_with(|l| l.get()).unwrap_or(0);
    if level >= DROP_DEPTH {
        let moved = DROP_QUEUE.try_with(|q| q.try_borrow_mut().map(|mut q| items.drain_to(&mut q)).is_ok());
        if moved == Ok(true) {
            return;
        }
    }
    let _ = DROP_LEVEL.try_with(|l| l.set(level + 1));
    let mut rest = Vec::new();
    items.drain_to(&mut rest);
    rest.clear();
    if level == 0 {
        while let Some(v) = DROP_QUEUE.try_with(|q| q.try_borrow_mut().ok().and_then(|mut q| q.pop())).ok().flatten() {
            drop(v);
        }
    }
    let _ = DROP_LEVEL.try_with(|l| l.set(level));
}

// ============================================================================
// VmValue
// ============================================================================

#[derive(Clone, Debug, Default)]
pub enum VmValue {
    #[default]
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Builtin(usize),
    /// 내부 전용: 생략된 인자·아직 초기화되지 않은 전역 (사용자 값으로 새어 나가지 않는다)
    Undef,
    Str(Str),
    List(Arc<List>),
    Map(Arc<Map>),
    /// 불변 바이트 열
    Bytes(Arc<Vec<u8>>),
    Closure(Arc<VmClosure>),
    /// 상수 풀 전용 (클로저를 만드는 원본 코드)
    Function(Arc<CompiledFn>),
    /// 레지스터 전용: 클로저가 붙잡은 지역 변수의 셀
    Cell(Arc<VarCell>),
    Channel(Arc<BangChannel>),
    Future(Arc<VmFuture>),
    TcpListener(Arc<std::net::TcpListener>),
    TcpConn(Arc<crate::conn::Conn>),
    #[cfg(feature = "sqlite")]
    Db(Arc<crate::db::Db>),
    /// `type` 선언의 이름을 값으로 쓴 것 (불변)
    Type(Arc<TypeDef>),
}

impl VmValue {
    pub fn str(s: impl Into<String>) -> VmValue {
        VmValue::Str(Arc::new(StrObj::new(s.into())))
    }

    pub fn list(v: Vec<VmValue>) -> VmValue {
        VmValue::List(Arc::new(Nest(v)))
    }

    pub fn map(m: OrderedMap<VmValue>) -> VmValue {
        VmValue::Map(Arc::new(Nest(m)))
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            VmValue::Int(_) => "Int",
            VmValue::Float(_) => "Float",
            VmValue::Bool(_) => "Bool",
            VmValue::Str(_) => "Str",
            VmValue::Nil | VmValue::Undef => "Nil",
            VmValue::List(_) => "List",
            VmValue::Map(_) => "Map",
            VmValue::Bytes(_) => "Bytes",
            VmValue::Closure(_) | VmValue::Function(_) => "Function",
            VmValue::Cell(_) => "Cell",
            VmValue::Builtin(_) => "Builtin",
            VmValue::Channel(_) => "Channel",
            VmValue::Future(_) => "Future",
            VmValue::TcpListener(_) => "TcpListener",
            VmValue::TcpConn(_) => "TcpConn",
            #[cfg(feature = "sqlite")]
            VmValue::Db(_) => "Db",
            VmValue::Type(_) => "Type",
        }
    }

    /// 안에 다른 값을 더 품을 수 있는가
    #[inline(always)]
    pub(crate) fn is_nesting(&self) -> bool {
        matches!(self, VmValue::List(_) | VmValue::Map(_) | VmValue::Closure(_) | VmValue::Cell(_))
    }

    /// 해제할 것이 있는 값인가 (태그 비교 한 번)
    #[inline(always)]
    pub fn is_heap(&self) -> bool {
        !matches!(
            self,
            VmValue::Nil
                | VmValue::Bool(_)
                | VmValue::Int(_)
                | VmValue::Float(_)
                | VmValue::Builtin(_)
                | VmValue::Undef
        )
    }

    /// 참거짓 (Python 규칙) — false·nil·0·0.0·빈 문자열·빈 리스트·빈 맵·빈 bytes는 거짓.
    pub fn is_truthy(&self) -> bool {
        match self {
            VmValue::Bool(b) => *b,
            VmValue::Nil | VmValue::Undef => false,
            VmValue::Int(n) => *n != 0,
            VmValue::Float(x) => *x != 0.0,
            VmValue::Str(s) => !s.is_empty(),
            VmValue::List(l) => !l.is_empty(),
            VmValue::Map(m) => !m.is_empty(),
            VmValue::Bytes(b) => !b.is_empty(),
            _ => true,
        }
    }
}

impl fmt::Display for VmValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VmValue::Int(n) => write!(f, "{n}"),
            VmValue::Float(n) => f.write_str(&fmt_float(*n)),
            VmValue::Bool(b) => write!(f, "{b}"),
            VmValue::Str(s) => f.write_str(s),
            VmValue::Nil | VmValue::Undef => write!(f, "nil"),
            // 끝없이 깊은 값은 줄여서 보여 준다
            VmValue::List(_) | VmValue::Map(_) if crate::stack::is_low() => f.write_str("…"),
            VmValue::List(v) => {
                write!(f, "[")?;
                for (i, x) in v.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{x}")?;
                }
                write!(f, "]")
            }
            VmValue::Map(m) => {
                write!(f, "{{")?;
                for (i, (k, v)) in m.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{k}: {v}")?;
                }
                write!(f, "}}")
            }
            VmValue::Closure(c) => fmt_fn(f, &c.func),
            VmValue::Function(func) => fmt_fn(f, func),
            VmValue::Bytes(b) => crate::runtime::fmt_bytes(f, b),
            VmValue::Builtin(i) => write!(f, "<builtin {}>", crate::stdlib::builtin_name(*i).unwrap_or("?")),
            VmValue::Channel(_) => write!(f, "<channel>"),
            VmValue::Future(_) => write!(f, "<future>"),
            VmValue::Cell(_) => write!(f, "<cell>"),
            VmValue::TcpListener(_) => write!(f, "<tcp listener>"),
            VmValue::TcpConn(_) => write!(f, "<tcp conn>"),
            #[cfg(feature = "sqlite")]
            VmValue::Db(_) => write!(f, "<db>"),
            VmValue::Type(t) => write!(f, "<type {}>", t.name),
        }
    }
}

fn fmt_fn(f: &mut fmt::Formatter<'_>, func: &CompiledFn) -> fmt::Result {
    match &func.name {
        Some(n) => write!(f, "<fn {n}>"),
        None => write!(f, "<fn>"),
    }
}

/// float 표시: 정수 값이어도 소수점을 붙여 int와 구별한다 (4.0 → "4.0").
pub(crate) fn fmt_float(x: f64) -> String {
    if x.is_finite() && x.fract() == 0.0 && x.abs() < 1e16 {
        format!("{x:.1}")
    } else {
        format!("{x}")
    }
}

// ============================================================================
// VarCell — 클로저가 붙잡은 변수 하나
// ============================================================================

const FREE: u8 = 0;
const LOCKED: u8 = 1;

/// 변수 하나를 담는 셀. 작업 격리(Isolator) 덕에 실제 경합은 없지만, 격리에 결함이 있더라도
/// 메모리 안전이 깨지지 않도록 바이트 하나짜리 스핀락으로 지킨다 (std Mutex보다 원자 연산이 하나 적다).
pub struct VarCell {
    state: AtomicU8,
    v: UnsafeCell<VmValue>,
}

// Safety: v는 state를 LOCKED로 바꾼 스레드만 만진다 (with).
unsafe impl Send for VarCell {}
unsafe impl Sync for VarCell {}

struct Unlock<'a>(&'a AtomicU8);
impl Drop for Unlock<'_> {
    fn drop(&mut self) {
        self.0.store(FREE, Ordering::Release);
    }
}

impl Drop for VarCell {
    #[inline]
    fn drop(&mut self) {
        if self.v.get_mut().is_nesting() {
            unwind_drop(vec![std::mem::take(self.v.get_mut())]);
        }
    }
}

impl VarCell {
    pub fn new(v: VmValue) -> Self {
        Self { state: AtomicU8::new(FREE), v: UnsafeCell::new(v) }
    }

    /// 셀 내용을 잠근 채 f를 실행한다. f 안에서 같은 셀을 다시 만지면 안 된다
    /// (값을 버리는 일은 f 밖에서 — 버려지는 값이 다른 셀을 건드릴 수 있다).
    #[inline]
    pub fn with<R>(&self, f: impl FnOnce(&mut VmValue) -> R) -> R {
        let mut spins = 0u32;
        while self.state.compare_exchange_weak(FREE, LOCKED, Ordering::Acquire, Ordering::Relaxed).is_err() {
            spins += 1;
            if spins > 64 {
                std::thread::yield_now();
            } else {
                std::hint::spin_loop();
            }
        }
        let _g = Unlock(&self.state);
        // Safety: state가 LOCKED인 동안 이 스레드만 접근한다.
        f(unsafe { &mut *self.v.get() })
    }

    #[inline]
    pub fn get(&self) -> VmValue {
        self.with(|v| v.clone())
    }

    /// 새 값을 넣고 이전 값을 돌려준다 (이전 값은 잠금 밖에서 버린다).
    #[inline]
    pub fn replace(&self, new: VmValue) -> VmValue {
        self.with(|v| std::mem::replace(v, new))
    }
}

// ============================================================================
// Globals — 모듈 하나의 전역 변수들
// ============================================================================

/// 한 번만 대입되는 전역(함수·상수). 읽기에 잠금이 필요 없다.
pub struct ConstSlot {
    ready: AtomicU8,
    v: UnsafeCell<VmValue>,
}

// Safety: v는 ready가 0일 때 소유 작업이 한 번 쓰고 Release로 공개하며, 그 뒤에는 읽기만 한다.
unsafe impl Send for ConstSlot {}
unsafe impl Sync for ConstSlot {}

impl ConstSlot {
    fn new() -> Self {
        Self { ready: AtomicU8::new(0), v: UnsafeCell::new(VmValue::Nil) }
    }

    #[inline]
    pub fn get(&self) -> Option<&VmValue> {
        if self.ready.load(Ordering::Acquire) == 2 {
            // Safety: ready == 2 이후 쓰기 없음
            Some(unsafe { &*self.v.get() })
        } else {
            None
        }
    }

    /// 최초 한 번만 성공한다.
    fn set(&self, v: VmValue) -> bool {
        if self.ready.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
            return false;
        }
        // Safety: 0 → 1 전환에 성공한 스레드만 쓴다.
        unsafe { *self.v.get() = v };
        self.ready.store(2, Ordering::Release);
        true
    }

    /// Safety: 이 슬롯에 닿는 살아 있는 참조가 없어야 한다 (순환 수집기가 쓰레기로 판정한 뒤에만).
    unsafe fn clear(&self) -> VmValue {
        std::mem::take(&mut *self.v.get())
    }
}

pub enum GlobalSlot {
    Const(ConstSlot),
    Var(VarCell),
}

pub struct Globals {
    pub slots: Box<[GlobalSlot]>,
    pub names: Arc<[String]>,
}

impl Globals {
    /// `vars[i]`가 참이면 다시 대입되는 변수, 거짓이면 한 번만 대입되는 상수.
    pub fn new(names: Arc<[String]>, vars: &[bool]) -> Arc<Self> {
        let slots =
            vars.iter()
                .map(|&var| {
                    if var {
                        GlobalSlot::Var(VarCell::new(VmValue::Undef))
                    } else {
                        GlobalSlot::Const(ConstSlot::new())
                    }
                })
                .collect();
        Arc::new(Self { slots, names })
    }

    /// 모든 슬롯이 변수인 전역 (REPL — 이름이 나중에 늘어난다).
    pub fn with_capacity(n: usize) -> Arc<Self> {
        Self::new(Arc::from(Vec::new()), &vec![true; n])
    }

    /// 같은 모양의 빈 전역 (격리 복사용).
    pub(crate) fn same_shape(&self) -> Arc<Self> {
        let slots = self
            .slots
            .iter()
            .map(|s| match s {
                GlobalSlot::Var(_) => GlobalSlot::Var(VarCell::new(VmValue::Undef)),
                GlobalSlot::Const(_) => GlobalSlot::Const(ConstSlot::new()),
            })
            .collect();
        Arc::new(Self { slots, names: self.names.clone() })
    }

    /// 슬롯 값 (초기화 전이면 None).
    pub fn get(&self, slot: usize) -> Option<VmValue> {
        match self.slots.get(slot)? {
            GlobalSlot::Const(c) => c.get().cloned(),
            GlobalSlot::Var(c) => match c.get() {
                VmValue::Undef => None,
                v => Some(v),
            },
        }
    }

    /// 한 번만 대입되는 슬롯의 값 (복제하지 않는다).
    #[inline(always)]
    pub(crate) fn constant(&self, slot: usize) -> Option<&VmValue> {
        match self.slots.get(slot) {
            Some(GlobalSlot::Const(c)) => c.get(),
            _ => None,
        }
    }

    pub fn set(&self, slot: usize, v: VmValue) -> bool {
        match self.slots.get(slot) {
            Some(GlobalSlot::Const(c)) => c.set(v),
            Some(GlobalSlot::Var(c)) => {
                drop(c.replace(v));
                true
            }
            None => false,
        }
    }

    pub fn name(&self, slot: usize) -> &str {
        self.names.get(slot).map(|s| s.as_str()).unwrap_or("?")
    }

    /// 순환을 끊으려고 내용을 비운다.
    ///
    /// Safety: 순환 수집기가 "바깥에서 닿을 수 없음"으로 판정한 Globals에만 부른다.
    pub(crate) unsafe fn clear_garbage(&self) -> Vec<VmValue> {
        self.slots
            .iter()
            .map(|s| match s {
                GlobalSlot::Const(c) => c.clear(),
                GlobalSlot::Var(c) => c.replace(VmValue::Nil),
            })
            .collect()
    }
}

// ============================================================================
// CompiledFn / VmClosure
// ============================================================================

/// 클로저가 만들어질 때 변수를 어디서 붙잡는가.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpvalDesc {
    /// true = 바로 바깥 함수의 레지스터(셀), false = 바깥 함수가 이미 붙잡은 변수
    pub is_local: bool,
    pub index: u16,
}

/// 메서드 호출 지점 `x.name(...)`의 정적 정보.
#[derive(Debug, Clone)]
pub struct MethodSite {
    pub name: Str,
    /// name이 내장 함수면 그 번호 (맵에 그 키가 없을 때 name(x, ...)로 부른다)
    pub builtin: Option<usize>,
    /// 결과를 버리는데 순수 함수 — 부르면 에러 (xs.push(v) 습관 차단)
    pub useless: bool,
}

/// 모듈 하나의 전역 배치 (최상위 함수에만 있다).
#[derive(Debug, Clone)]
pub struct ModuleShape {
    pub names: Arc<[String]>,
    /// 슬롯마다: 다시 대입될 수 있는 변수인가
    pub vars: Vec<bool>,
}

#[derive(Debug, Clone, Default)]
pub struct CompiledFn {
    pub name: Option<String>,
    pub params: Vec<String>,
    pub arity: usize,
    /// 필수 인자 수 (기본값 매개변수가 있으면 arity보다 작다)
    pub min_arity: usize,
    /// 마지막 매개변수가 나머지 인자를 모두 받는가 (`...rest`, 레지스터 arity번. arity에는 세지 않는다)
    pub rest: bool,
    /// 이 함수의 소스 파일 (import 모듈이면 그 경로, 메인이면 None) — 에러 위치 표시용
    pub file: Option<Arc<str>>,
    /// 이 함수의 소스가 있는 디렉터리 — 상대 경로 import의 기준. None이면 현재 디렉터리.
    pub src_dir: Option<Arc<str>>,
    pub code: Vec<Op>,
    /// code와 나란한 소스 위치
    pub spans: Vec<Span>,
    /// code와 나란한 "그 명령 시점에 쓰이는 레지스터 수" — 그 위는 죽은 임시 값이라 비워도 된다
    pub tops: Vec<u16>,
    pub consts: Vec<VmValue>,
    pub methods: Vec<MethodSite>,
    pub types: Vec<Type>,
    pub info: FnInfo,
    pub module: Option<Arc<ModuleShape>>,
    /// 레지스터 창 크기
    pub nregs: usize,
    pub upvals: Vec<UpvalDesc>,
}

/// 함수가 스스로에 대해 아는 것 — `fn_info(f)`와 도구 스키마가 읽는다 (실행에는 쓰지 않는다).
#[derive(Debug, Clone, Default)]
pub struct FnInfo {
    pub doc: Option<String>,
    /// 매개변수마다: 타입, 설명, 상수 기본값
    pub params: Vec<ParamInfo>,
    /// `...나머지` 매개변수의 이름, 타입, 설명
    pub rest: Option<(String, ParamInfo)>,
    pub ret: Option<Type>,
}

#[derive(Debug, Clone, Default)]
pub struct ParamInfo {
    pub ty: Option<Type>,
    pub doc: Option<String>,
    pub default: Option<VmValue>,
}

pub struct VmClosure {
    pub func: Arc<CompiledFn>,
    pub upvals: Vec<Arc<VarCell>>,
    /// 이 함수가 속한 모듈의 전역 (import된 함수는 자기 모듈 전역을 들고 다닌다)
    pub globals: Arc<Globals>,
}

impl fmt::Debug for VmClosure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "VmClosure({:?})", self.func.name)
    }
}

impl fmt::Debug for VarCell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<cell>")
    }
}

const _: () = assert!(std::mem::size_of::<VmValue>() == 16);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn str_char_access_mixed_width() {
        let s = StrObj::new("a가b나🎉c".to_string());
        assert_eq!(s.char_len(), 6);
        let got: Vec<&str> = (0..6).map(|i| s.char_at(i)).collect();
        assert_eq!(got, ["a", "가", "b", "나", "🎉", "c"]);
        // 거꾸로·건너뛰며 접근해도 같다 (커서)
        for i in [5, 0, 3, 1, 4, 2, 2] {
            assert_eq!(s.char_at(i), got[i]);
        }
        assert_eq!(s.char_slice(1, 4), "가b나");
        assert_eq!(s.char_slice(6, 6), "");
    }

    #[test]
    fn str_push_keeps_cached_length() {
        let mut a = StrObj::new("ab".to_string());
        let b = StrObj::new("가".to_string());
        assert_eq!((a.char_len(), b.char_len()), (2, 1));
        a.push_str(&b);
        assert_eq!(a.char_len(), 3);
        assert_eq!(a.hash64(), StrObj::new("ab가".to_string()).hash64());
    }

    #[test]
    fn const_slot_sets_once() {
        let g = Globals::new(Arc::from(vec!["f".to_string(), "x".to_string()]), &[false, true]);
        assert!(g.get(0).is_none() && g.get(1).is_none());
        assert!(g.set(0, VmValue::Int(1)));
        assert!(!g.set(0, VmValue::Int(2)));
        assert!(matches!(g.get(0), Some(VmValue::Int(1))));
        assert!(g.set(1, VmValue::Int(3)) && g.set(1, VmValue::Int(4)));
        assert!(matches!(g.get(1), Some(VmValue::Int(4))));
    }
}
