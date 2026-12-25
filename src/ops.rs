//! 값 연산 (Phase 67) — 산술·비교·인덱스·경로 대입·Future 해소·에러 값 변환.
//!
//! VM 상태에 의존하지 않는 순수 함수들이다. 여기서 만드는 에러에는 위치가 없다 (Span 0,0) —
//! 실행 루프가 지금 실행 중이던 명령의 위치를 채운다. 빌트인용 인자 검사 함수만 호출 위치를 받는다.

use std::cmp::Ordering;
use std::sync::Arc;

use crate::lexer::token::Span;
use crate::omap::{Key, OrderedMap};
use crate::op::{Arith, Cmp, PathOp};
use crate::runtime::{kind, RuntimeError};
use crate::value::{char_value, List, Str, VmValue};

type Res<T> = Result<T, RuntimeError>;

#[cold]
pub(crate) fn err(k: &'static str, msg: impl Into<String>) -> RuntimeError {
    RuntimeError::no_span(msg).with_kind(k)
}

/// 정수 오버플로 에러 (try/catch로 잡힘). debug/release 의미 동일.
#[cold]
pub(crate) fn overflow_err(op: &str, span: Span) -> RuntimeError {
    RuntimeError::new(format!("정수 오버플로: {op} 결과가 64비트 범위를 벗어남"), span).with_kind(kind::OVERFLOW)
}

const NOWHERE: Span = Span { line: 0, col: 0 };

// ============================================================================
// 산술
// ============================================================================

fn num(v: &VmValue) -> Option<f64> {
    match v {
        VmValue::Int(n) => Some(*n as f64),
        VmValue::Float(n) => Some(*n),
        _ => None,
    }
}

/// `l += r` 를 제자리에서 (컨테이너는 공유 중일 때만 복사). 실패하면 l은 그대로다.
/// l과 r은 값이 필요한 지점까지 온 것이어야 한다 (Future 해소 후).
pub(crate) fn add_assign(l: &mut VmValue, r: &VmValue) -> Res<()> {
    match (&mut *l, r) {
        (VmValue::Str(a), VmValue::Str(b)) => {
            Arc::make_mut(a).push_str(b);
            return Ok(());
        }
        (VmValue::List(a), VmValue::List(b)) => {
            if a.is_empty() && Arc::strong_count(a) > 1 {
                *a = b.clone();
            } else {
                Arc::make_mut(a).extend(b.iter().cloned());
            }
            return Ok(());
        }
        (VmValue::Bytes(a), VmValue::Bytes(b)) => {
            Arc::make_mut(a).extend_from_slice(b);
            return Ok(());
        }
        _ => {}
    }
    *l = add_numbers(l, r)?;
    Ok(())
}

pub(crate) fn add(l: &VmValue, r: &VmValue) -> Res<VmValue> {
    if let (VmValue::Str(a), VmValue::Str(b)) = (l, r) {
        let mut s = String::with_capacity(a.len() + b.len());
        s.push_str(a);
        s.push_str(b);
        return Ok(VmValue::str(s));
    }
    let mut l = l.clone();
    add_assign(&mut l, r)?;
    Ok(l)
}

fn add_numbers(l: &VmValue, r: &VmValue) -> Res<VmValue> {
    if let (VmValue::Int(a), VmValue::Int(b)) = (l, r) {
        return a.checked_add(*b).map(VmValue::Int).ok_or_else(|| overflow_err("+", NOWHERE));
    }
    match (num(l), num(r)) {
        (Some(a), Some(b)) => Ok(VmValue::Float(a + b)),
        _ => Err(err(kind::TYPE, format!("+: {} + {} 연산 불가", l.type_name(), r.type_name()))),
    }
}

pub(crate) fn arith(op: Arith, l: &VmValue, r: &VmValue) -> Res<VmValue> {
    let sym = match op {
        Arith::Add => return add(l, r),
        Arith::Sub => '-',
        Arith::Mul => '*',
        Arith::Div => '/',
        Arith::Mod => '%',
    };
    // 숫자끼리만 — 암묵 변환 없음
    if let (VmValue::Int(a), VmValue::Int(b)) = (l, r) {
        return match op {
            Arith::Sub => a.checked_sub(*b).map(VmValue::Int).ok_or_else(|| overflow_err("-", NOWHERE)),
            Arith::Mul => a.checked_mul(*b).map(VmValue::Int).ok_or_else(|| overflow_err("*", NOWHERE)),
            // `/`는 항상 float. 정수 나눗셈은 idiv(a, b).
            Arith::Div if *b == 0 => Err(err(kind::ZERO_DIVISION, "0으로 나눌 수 없음")),
            Arith::Div => Ok(VmValue::Float(*a as f64 / *b as f64)),
            _ if *b == 0 => Err(err(kind::ZERO_DIVISION, "나머지: 0으로 나눌 수 없음")),
            _ => a.checked_rem(*b).map(VmValue::Int).ok_or_else(|| overflow_err("%", NOWHERE)),
        };
    }
    match (num(l), num(r)) {
        (Some(a), Some(b)) => Ok(VmValue::Float(match op {
            Arith::Sub => a - b,
            Arith::Mul => a * b,
            Arith::Div => a / b,
            _ => a % b,
        })),
        _ => Err(err(kind::TYPE, format!("{sym}: {} {sym} {} 연산 불가", l.type_name(), r.type_name()))),
    }
}

pub(crate) fn neg(v: &VmValue) -> Res<VmValue> {
    match v {
        VmValue::Int(n) => n.checked_neg().map(VmValue::Int).ok_or_else(|| overflow_err("단항 -", NOWHERE)),
        VmValue::Float(n) => Ok(VmValue::Float(-n)),
        other => Err(err(kind::TYPE, format!("단항 -: 숫자 필요, {} 발견", other.type_name()))),
    }
}

// ============================================================================
// 비교
// ============================================================================

pub(crate) fn vm_eq(l: &VmValue, r: &VmValue) -> bool {
    match (l, r) {
        (VmValue::Int(a), VmValue::Int(b)) => a == b,
        (VmValue::Float(a), VmValue::Float(b)) => a == b,
        (VmValue::Int(a), VmValue::Float(b)) => (*a as f64) == *b,
        (VmValue::Float(a), VmValue::Int(b)) => *a == (*b as f64),
        (VmValue::Bool(a), VmValue::Bool(b)) => a == b,
        (VmValue::Str(a), VmValue::Str(b)) => Arc::ptr_eq(a, b) || a.as_str() == b.as_str(),
        (VmValue::Bytes(a), VmValue::Bytes(b)) => a == b,
        (VmValue::Nil, VmValue::Nil) => true,
        (VmValue::List(a), VmValue::List(b)) => {
            let same = || a.iter().zip(b.iter()).all(|(x, y)| vm_eq(x, y));
            a.len() == b.len() && crate::stack::deep(same)
        }
        // 맵도 값이다: 같은 키 집합 + 키마다 같은 값 (순서 무관)
        (VmValue::Map(a), VmValue::Map(b)) => {
            let same = || a.iter().all(|(k, x)| b.get_key(k).is_some_and(|y| vm_eq(x, y)));
            a.len() == b.len() && crate::stack::deep(same)
        }
        // 참조 타입은 동일성(같은 Arc)으로 비교
        (VmValue::Closure(a), VmValue::Closure(b)) => Arc::ptr_eq(a, b),
        (VmValue::Builtin(a), VmValue::Builtin(b)) => a == b,
        (VmValue::Channel(a), VmValue::Channel(b)) => Arc::ptr_eq(a, b),
        (VmValue::Future(a), VmValue::Future(b)) => Arc::ptr_eq(a, b),
        (VmValue::TcpListener(a), VmValue::TcpListener(b)) => Arc::ptr_eq(a, b),
        (VmValue::TcpConn(a), VmValue::TcpConn(b)) => Arc::ptr_eq(a, b),
        #[cfg(feature = "sqlite")]
        (VmValue::Db(a), VmValue::Db(b)) => Arc::ptr_eq(a, b),
        (VmValue::Type(a), VmValue::Type(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

/// 순서 비교. NaN이 끼면 None.
fn partial(l: &VmValue, r: &VmValue) -> Res<Option<Ordering>> {
    match (l, r) {
        (VmValue::Int(a), VmValue::Int(b)) => Ok(Some(a.cmp(b))),
        (VmValue::Str(a), VmValue::Str(b)) => Ok(Some(a.as_str().cmp(b.as_str()))),
        _ => match (num(l), num(r)) {
            (Some(a), Some(b)) => Ok(a.partial_cmp(&b)),
            _ => Err(err(kind::TYPE, format!("비교: {} 와 {} 비교 불가", l.type_name(), r.type_name()))),
        },
    }
}

/// 정렬·최댓값 계열 빌트인용 전순서에 가까운 비교 (NaN은 같다고 본다).
pub(crate) fn vm_cmp(l: &VmValue, r: &VmValue, span: Span) -> Res<Ordering> {
    match partial(l, r) {
        Ok(o) => Ok(o.unwrap_or(Ordering::Equal)),
        Err(mut e) => {
            e.span = span;
            Err(e)
        }
    }
}

/// 비교 연산자 (IEEE: NaN이 끼면 !=만 참).
pub(crate) fn compare(c: Cmp, l: &VmValue, r: &VmValue) -> Res<bool> {
    Ok(match c {
        Cmp::Eq => vm_eq(l, r),
        Cmp::Ne => !vm_eq(l, r),
        Cmp::Lt => partial(l, r)? == Some(Ordering::Less),
        Cmp::Le => matches!(partial(l, r)?, Some(Ordering::Less | Ordering::Equal)),
        Cmp::Gt => partial(l, r)? == Some(Ordering::Greater),
        Cmp::Ge => matches!(partial(l, r)?, Some(Ordering::Greater | Ordering::Equal)),
    })
}

// ============================================================================
// 인덱스·필드·슬라이스·포함
// ============================================================================

/// 값 → 맵 키. str/int만 허용한다 (암묵 변환 없음).
pub(crate) fn to_key(v: &VmValue) -> Res<Key> {
    match v {
        VmValue::Str(s) => Ok(Key::Str(s.clone())),
        VmValue::Int(n) => Ok(Key::Int(*n)),
        other => Err(err(kind::TYPE, format!("맵 키는 str 또는 int여야 함, {} 발견", other.type_name()))),
    }
}

/// 맵 키 → 값 (keys()·for k in m).
pub(crate) fn key_value(k: &Key) -> VmValue {
    match k {
        Key::Str(s) => VmValue::Str(s.clone()),
        Key::Int(n) => VmValue::Int(*n),
    }
}

pub(crate) fn map_lookup<'a>(m: &'a OrderedMap<VmValue>, key: &VmValue) -> Res<Option<&'a VmValue>> {
    match key {
        VmValue::Str(s) => Ok(m.get_str(s)),
        VmValue::Int(n) => Ok(m.get_key(&Key::Int(*n))),
        other => to_key(other).map(|_| None),
    }
}

/// 없는 맵 키 읽기.
#[cold]
fn missing_key(key: &dyn std::fmt::Display) -> RuntimeError {
    err(kind::KEY, format!("맵에 키 '{key}' 없음 (없을 수 있으면 m[k] ?? 기본값)"))
}

fn position(what: &str, len: usize, i: i64) -> Res<usize> {
    let n = len as i64;
    let j = if i < 0 { n + i } else { i };
    if j < 0 || j >= n {
        return Err(err(kind::INDEX, format!("{what} 범위 초과: {j} (길이 {n})")));
    }
    Ok(j as usize)
}

pub(crate) fn index(obj: &VmValue, key: &VmValue) -> Res<VmValue> {
    match (obj, key) {
        (VmValue::List(items), VmValue::Int(i)) => Ok(items[position("인덱스", items.len(), *i)?].clone()),
        (VmValue::Map(m), _) => map_lookup(m, key)?.cloned().ok_or_else(|| missing_key(key)),
        (VmValue::Str(s), VmValue::Int(i)) => Ok(char_value(s.char_at(position("문자열 인덱스", s.char_len(), *i)?))),
        (VmValue::Bytes(b), VmValue::Int(i)) => Ok(VmValue::Int(b[position("바이트 인덱스", b.len(), *i)?] as i64)),
        _ => Err(err(kind::TYPE, format!("인덱스: {} [{}] 지원 안 됨", obj.type_name(), key.type_name()))),
    }
}

/// 없는 키·범위 밖이면 nil인 읽기 (`?.`, `??`). 대상의 종류가 맞지 않으면 여전히 에러다.
pub(crate) fn index_opt(obj: &VmValue, key: &VmValue, nil_ok: bool) -> Res<VmValue> {
    match (obj, key) {
        (VmValue::Nil, _) if nil_ok => Ok(VmValue::Nil),
        (VmValue::Map(m), _) => Ok(map_lookup(m, key)?.cloned().unwrap_or(VmValue::Nil)),
        // 이름 붙은 필드는 맵에만 있다: 다른 값에는 "없는 필드"다 (`e?.message` — throw한 값이 문자열일 수도 있다)
        (_, VmValue::Str(_)) if nil_ok => Ok(VmValue::Nil),
        (VmValue::Nil, _) => {
            Err(err(kind::TYPE, format!("nil에서 '{key}'을(를) 읽음 — nil일 수 있으면 `?.`를 쓰세요")))
        }
        _ => match index(obj, key) {
            Err(e) if e.kind == kind::INDEX => Ok(VmValue::Nil),
            r => r,
        },
    }
}

pub(crate) fn field(obj: &VmValue, name: &Str) -> Res<VmValue> {
    match obj {
        VmValue::Map(m) => m.get_str(name).cloned().ok_or_else(|| missing_key(name)),
        other => Err(err(kind::TYPE, format!("필드 접근: {} 에 필드 '{name}' 없음", other.type_name()))),
    }
}

/// 슬라이스 경계 해석: nil=기본값, 음수=끝에서부터, 범위 밖은 잘라냄 (Python과 같음).
fn slice_bounds(len: usize, start: &VmValue, end: &VmValue) -> Res<(usize, usize)> {
    let len = len as i64;
    let norm = |v: &VmValue, default: i64| -> Res<i64> {
        match v {
            VmValue::Nil => Ok(default),
            VmValue::Int(i) => {
                let i = if *i < 0 { len.saturating_add(*i) } else { *i };
                Ok(i.clamp(0, len))
            }
            other => {
                Err(err(kind::TYPE, format!("슬라이스 경계는 Int 또는 생략이어야 함, {} 발견", other.type_name())))
            }
        }
    };
    let s = norm(start, 0)?;
    let e = norm(end, len)?;
    Ok((s as usize, e.max(s) as usize))
}

pub(crate) fn slice(obj: &VmValue, start: &VmValue, end: &VmValue) -> Res<VmValue> {
    match obj {
        VmValue::List(items) => {
            let (s, e) = slice_bounds(items.len(), start, end)?;
            if s == 0 && e == items.len() {
                return Ok(obj.clone());
            }
            Ok(VmValue::list(items[s..e].to_vec()))
        }
        VmValue::Str(st) => {
            let (s, e) = slice_bounds(st.char_len(), start, end)?;
            Ok(VmValue::str(st.char_slice(s, e)))
        }
        VmValue::Bytes(b) => {
            let (s, e) = slice_bounds(b.len(), start, end)?;
            Ok(VmValue::Bytes(Arc::new(b[s..e].to_vec())))
        }
        other => Err(err(kind::TYPE, format!("슬라이스: List/Str/Bytes 필요, {} 발견", other.type_name()))),
    }
}

/// `needle in container`: 리스트 원소(==)·맵 키·부분 문자열·바이트 값/부분열.
pub(crate) fn contains(container: &VmValue, needle: &VmValue) -> Res<bool> {
    match (container, needle) {
        (VmValue::List(items), _) => Ok(items.iter().any(|x| vm_eq(x, needle))),
        (VmValue::Map(m), VmValue::Str(_) | VmValue::Int(_)) => Ok(map_lookup(m, needle)?.is_some()),
        (VmValue::Str(s), VmValue::Str(sub)) => Ok(s.contains(sub.as_str())),
        (VmValue::Bytes(b), VmValue::Int(x)) => Ok(u8::try_from(*x).is_ok_and(|x| b.contains(&x))),
        (VmValue::Bytes(b), VmValue::Bytes(sub)) => Ok(sub.is_empty() || find_subseq(b, sub).is_some()),
        (c, n) => Err(err(kind::TYPE, format!("in: {} 안에서 {} 찾기 지원 안 됨", c.type_name(), n.type_name()))),
    }
}

/// 바이트 슬라이스에서 부분열의 시작 위치를 찾는다.
pub(crate) fn find_subseq(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

// ============================================================================
// 경로 대입
// ============================================================================

/// root[k1][k2]...[kN] = val 을 제자리에서 수행한다 (공유 중인 단계만 복사).
/// 실패는 마지막 대입 전에 검출되므로 관찰 가능한 부분 변경이 없다.
/// want면 식의 값(저장한 값)을 돌려준다 — 아니면 nil (쓸데없는 공유를 만들지 않는다).
pub(crate) fn set_path(root: &mut VmValue, keys: &[VmValue], val: VmValue, op: PathOp, want: bool) -> Res<VmValue> {
    let Some((last, init)) = keys.split_last() else {
        return Err(err(kind::ERROR, "내부 오류: 빈 대입 경로"));
    };
    let mut cur = root;
    for key in init {
        cur = child_mut(cur, key)?;
    }
    if op == PathOp::Set {
        let out = if want { val.clone() } else { VmValue::Nil };
        set_index(cur, last, val)?;
        return Ok(out);
    }
    if let VmValue::Map(m) = &*cur {
        if map_lookup(m, last)?.is_none() {
            return Err(match op {
                PathOp::Push => missing_key(last),
                _ => err(kind::KEY, format!("복합 대입: 맵에 키 '{last}' 없음 (get(m, k, 기본값) 사용)")),
            });
        }
    }
    let slot = child_mut(cur, last)?;
    match op {
        PathOp::Update(Arith::Add) => add_assign(slot, &val)?,
        PathOp::Update(op) => *slot = arith(op, slot, &val)?,
        PathOp::Push => push(slot, val)?,
        PathOp::Set => {}
    }
    Ok(if want { slot.clone() } else { VmValue::Nil })
}

/// `xs = push(xs, v)` 를 제자리에서.
pub(crate) fn push(l: &mut VmValue, v: VmValue) -> Res<()> {
    match l {
        VmValue::List(items) => {
            Arc::make_mut(items).push(v);
            Ok(())
        }
        other => Err(err(kind::ARGUMENT, format!("push(): List 필요, {} 발견", other.type_name()))),
    }
}

/// `obj[key] = val`
pub(crate) fn set_index(obj: &mut VmValue, key: &VmValue, val: VmValue) -> Res<()> {
    match (obj, key) {
        (VmValue::List(items), VmValue::Int(i)) => {
            let i = position("인덱스", items.len(), *i)?;
            Arc::make_mut(items)[i] = val;
            Ok(())
        }
        (VmValue::Map(m), key) => {
            let k = to_key(key)?;
            Arc::make_mut(m).insert_key(k, val);
            Ok(())
        }
        (VmValue::Bytes(_), _) => Err(err(kind::TYPE, "인덱스 대입: Bytes는 불변 — slice와 +로 새 Bytes를 만드세요")),
        (VmValue::List(_), key) => {
            Err(err(kind::TYPE, format!("인덱스 대입: List 인덱스는 Int여야 함, {} 발견", key.type_name())))
        }
        (other, _) => Err(err(kind::TYPE, format!("인덱스 대입: {} 지원 안 됨", other.type_name()))),
    }
}

/// 경로 중간 단계: 컨테이너의 자식에 대한 가변 참조 (없는 맵 키는 에러).
fn child_mut<'a>(cur: &'a mut VmValue, key: &VmValue) -> Res<&'a mut VmValue> {
    let child = match cur {
        VmValue::List(items) => match key {
            VmValue::Int(i) => {
                let i = position("인덱스", items.len(), *i)?;
                &mut Arc::make_mut(items)[i]
            }
            other => {
                return Err(err(
                    kind::TYPE,
                    format!("인덱스 대입: List 인덱스는 Int여야 함, {} 발견", other.type_name()),
                ))
            }
        },
        VmValue::Map(m) => {
            let k = to_key(key)?;
            if !m.contains(&k) {
                return Err(err(kind::KEY, format!("인덱스 대입: 맵에 키 '{k}' 없음")));
            }
            Arc::make_mut(m).get_mut_key(&k).ok_or_else(|| err(kind::KEY, "인덱스 대입: 키 없음"))?
        }
        other => return Err(err(kind::TYPE, format!("인덱스 대입: {} 안쪽은 대입할 수 없음", other.type_name()))),
    };
    if let VmValue::Future(f) = child {
        *child = f.resolve()?;
    }
    Ok(child)
}

// ============================================================================
// Future 해소
// ============================================================================

/// Future 자동 조인 (얕게): 최상위 Future 하나만 해소한다.
#[inline]
pub(crate) fn auto_resolve(v: VmValue, span: Span) -> Res<VmValue> {
    match v {
        // 작업 안에서 난 에러는 원래 위치(작업 쪽 줄·파일)를 유지한다. 위치가 없는 에러만 값을 쓴 지점으로 채운다.
        VmValue::Future(f) => f.resolve().map_err(|mut e| {
            if e.span.line == 0 {
                e.span = span;
            }
            e
        }),
        other => Ok(other),
    }
}

fn contains_future(v: &VmValue) -> bool {
    match v {
        VmValue::Future(_) => true,
        VmValue::List(l) => crate::stack::deep(|| l.iter().any(contains_future)),
        VmValue::Map(m) => crate::stack::deep(|| m.values().any(contains_future)),
        _ => false,
    }
}

/// Future 깊이 해소 (print·str용): 컨테이너 안의 Future도 재귀 처리.
pub(crate) fn deep_resolve(v: VmValue, span: Span) -> Res<VmValue> {
    if !contains_future(&v) {
        return Ok(v);
    }
    if crate::stack::is_low() {
        return Err(err(kind::LIMIT, "값이 너무 깊게 중첩되어 있습니다"));
    }
    match auto_resolve(v, span)? {
        VmValue::List(items) => {
            let out: Res<Vec<VmValue>> = items.iter().map(|x| deep_resolve(x.clone(), span)).collect();
            Ok(VmValue::list(out?))
        }
        VmValue::Map(m) => {
            let mut out = OrderedMap::with_capacity(m.len());
            for (k, x) in m.iter() {
                out.insert_key(k.clone(), deep_resolve(x.clone(), span)?);
            }
            Ok(VmValue::map(out))
        }
        other => Ok(other),
    }
}

// ============================================================================
// 에러 ↔ 값
// ============================================================================

/// 내장 런타임 에러 → `catch e`에 바인딩되는 맵 `{kind, message, line, col}`.
pub(crate) fn error_to_value(e: &RuntimeError) -> VmValue {
    let mut m = OrderedMap::with_capacity(4);
    m.insert("kind", VmValue::str(e.kind));
    m.insert("message", VmValue::str(e.message.clone()));
    m.insert("line", VmValue::Int(e.span.line as i64));
    m.insert("col", VmValue::Int(e.span.col as i64));
    VmValue::map(m)
}

/// `throw e`로 다시 던진 에러 맵이 끝내 잡히지 않으면, 원래 에러(종류·메시지·위치)로 복원한다.
pub(crate) fn rethrown_error(v: &VmValue) -> Option<RuntimeError> {
    let VmValue::Map(m) = v else { return None };
    let (Some(VmValue::Str(k)), Some(VmValue::Str(msg)), Some(VmValue::Int(line)), Some(VmValue::Int(col))) =
        (m.get("kind"), m.get("message"), m.get("line"), m.get("col"))
    else {
        return None;
    };
    if m.len() != 4 {
        return None;
    }
    let k = kind::ALL.iter().copied().find(|x| *x == k.as_str())?;
    Some(RuntimeError::new(msg.as_str(), Span::new(*line as usize, *col as usize)).with_kind(k))
}

// ============================================================================
// 타입 검사
// ============================================================================

// ============================================================================
// 빌트인 인자 검사
// ============================================================================

#[cold]
fn arg_err(name: &str, want: &str, got: &VmValue, span: Span) -> RuntimeError {
    RuntimeError::new(format!("{name}(): {want} 필요, {} 발견", got.type_name()), span).with_kind(kind::ARGUMENT)
}

pub(crate) fn num_of(name: &str, v: &VmValue, span: Span) -> Res<f64> {
    num(v).ok_or_else(|| arg_err(name, "숫자", v, span))
}

pub(crate) fn int_of(name: &str, v: &VmValue, span: Span) -> Res<i64> {
    match v {
        VmValue::Int(n) => Ok(*n),
        other => Err(arg_err(name, "정수", other, span)),
    }
}

pub(crate) fn str_arg<'a>(name: &str, v: &'a VmValue, span: Span) -> Res<&'a str> {
    match v {
        VmValue::Str(s) => Ok(s.as_str()),
        other => Err(arg_err(name, "문자열", other, span)),
    }
}

pub(crate) fn bytes_arg<'a>(name: &str, v: &'a VmValue, span: Span) -> Res<&'a [u8]> {
    match v {
        VmValue::Bytes(b) => Ok(b.as_slice()),
        other => Err(arg_err(name, "Bytes", other, span)),
    }
}

/// 쓰기 계열 빌트인용: Str(UTF-8 그대로) 또는 Bytes(무손실)를 받는다.
pub(crate) fn data_arg<'a>(name: &str, v: &'a VmValue, span: Span) -> Res<&'a [u8]> {
    match v {
        VmValue::Str(s) => Ok(s.as_bytes()),
        VmValue::Bytes(b) => Ok(b.as_slice()),
        other => Err(arg_err(name, "문자열 또는 Bytes", other, span)),
    }
}

/// 읽기만 하는 리스트 인자.
pub(crate) fn list_ref<'a>(name: &str, v: &'a VmValue, span: Span) -> Res<&'a [VmValue]> {
    match v {
        VmValue::List(items) => Ok(items),
        other => Err(arg_err(name, "리스트", other, span)),
    }
}

/// 리스트 인자를 소유권째 꺼낸다 (혼자 쓰는 리스트면 복사 없음).
pub(crate) fn list_arg(name: &str, v: VmValue, span: Span) -> Res<Vec<VmValue>> {
    match v {
        VmValue::List(items) => Ok(List::take(items)),
        other => Err(arg_err(name, "리스트", &other, span)),
    }
}

pub(crate) fn as_float(v: &VmValue, span: Span) -> Res<f64> {
    num(v).ok_or_else(|| {
        RuntimeError::new(format!("부동소수점 필요, {} 발견", v.type_name()), span).with_kind(kind::ARGUMENT)
    })
}

/// range의 인자.
pub(crate) fn as_int(v: &VmValue, span: Span) -> Res<i64> {
    match v {
        VmValue::Int(n) => Ok(*n),
        VmValue::Float(x) => {
            let m = format!("range(): 정수 필요, 실수 {} 발견 (정수 몫은 idiv(a, b))", crate::value::fmt_float(*x));
            Err(RuntimeError::new(m, span).with_kind(kind::ARGUMENT))
        }
        other => {
            let m = format!("range(): 정수 필요, {} 발견", other.type_name());
            Err(RuntimeError::new(m, span).with_kind(kind::ARGUMENT))
        }
    }
}
