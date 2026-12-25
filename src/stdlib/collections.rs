//! 빌트인: 리스트·맵

use super::prelude::*;

type Res = Result<VmValue, RuntimeError>;

fn wrong(name: &str, want: &str, got: &VmValue, span: Span) -> RuntimeError {
    RuntimeError::new(format!("{name}: {want} 필요, {} 발견", got.type_name()), span)
}

/// 비교 에러를 기억하며 정렬한다 (안정 정렬).
fn sort_with<T>(items: &mut [T], key: impl Fn(&T) -> &VmValue, span: Span) -> Result<(), RuntimeError> {
    let mut failed = None;
    items.sort_by(|a, b| {
        if failed.is_some() {
            return Ordering::Equal;
        }
        vm_cmp(key(a), key(b), span).unwrap_or_else(|e| {
            failed = Some(e);
            Ordering::Equal
        })
    });
    failed.map_or(Ok(()), Err)
}

/// 이미 본 값들의 모음 (unique·union 등). 정수·문자열은 해시로, 나머지는 `==`로 찾는다.
#[derive(Default)]
struct Seen {
    keys: OrderedMap<()>,
    others: Vec<VmValue>,
}

impl Seen {
    fn key(v: &VmValue) -> Option<Key> {
        match v {
            VmValue::Int(_) | VmValue::Str(_) => to_key(v).ok(),
            // 2 == 2.0 이므로 정수로 떨어지는 실수는 정수 키로 본다
            VmValue::Float(x) if x.fract() == 0.0 && x.abs() < 9e15 => Some(Key::Int(*x as i64)),
            _ => None,
        }
    }

    fn has(&self, v: &VmValue) -> bool {
        match Self::key(v) {
            Some(k) => self.keys.contains(&k),
            None => self.others.iter().any(|x| vm_eq(x, v)),
        }
    }

    /// 처음 보는 값이면 true.
    fn add(&mut self, v: &VmValue) -> bool {
        match Self::key(v) {
            Some(k) => self.keys.insert_key(k, ()).is_none(),
            None => {
                let new = !self.others.iter().any(|x| vm_eq(x, v));
                if new {
                    self.others.push(v.clone());
                }
                new
            }
        }
    }

    fn of(items: &[VmValue]) -> Self {
        let mut s = Self::default();
        items.iter().for_each(|v| {
            s.add(v);
        });
        s
    }
}

/// 13: push(list, val)
pub(crate) fn b_push(_vm: &mut Vm, args: Vec<VmValue>, _span: Span) -> Res {
    let mut it = args.into_iter();
    let (mut list, v) = (it.next().unwrap_or_default(), it.next().unwrap_or_default());
    push(&mut list, v)?;
    Ok(list)
}

/// 14: pop(list)
pub(crate) fn b_pop(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    match &args[0] {
        VmValue::List(v) => Ok(v.last().cloned().unwrap_or(VmValue::Nil)),
        other => Err(wrong("pop()", "List", other, span)),
    }
}

/// 15: keys(map) — 삽입 순서
pub(crate) fn b_keys(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    match &args[0] {
        VmValue::Map(m) => Ok(VmValue::list(m.keys().map(key_value).collect())),
        other => Err(wrong("keys()", "Map", other, span)),
    }
}

/// 16: values(map) — keys()와 같은 순서
pub(crate) fn b_values(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    match &args[0] {
        VmValue::Map(m) => Ok(VmValue::list(m.values().cloned().collect())),
        other => Err(wrong("values()", "Map", other, span)),
    }
}

/// 17: range([start,] end[, step])
pub(crate) fn b_range(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    let int = |i: usize| as_int(&args[i], span);
    let (start, end, step) = match args.len() {
        1 => (0, int(0)?, 1),
        2 => (int(0)?, int(1)?, 1),
        _ => (int(0)?, int(1)?, int(2)?),
    };
    if step == 0 {
        return Err(RuntimeError::new("range: step는 0이 될 수 없음", span));
    }
    let n = range_count(start, end, step);
    let mut out: Vec<VmValue> = Vec::new();
    out.try_reserve_exact(usize::try_from(n).unwrap_or(usize::MAX)).map_err(|_| {
        RuntimeError::new(
            format!("range: 원소 {n}개를 담을 메모리가 없음 (for 문에서는 리스트를 만들지 않습니다)"),
            span,
        )
        .with_kind(kind::LIMIT)
    })?;
    out.extend((0..n).map(|i| VmValue::Int(start.wrapping_add(i.wrapping_mul(step)))));
    Ok(VmValue::list(out))
}

/// 33: sort(list) → 정렬한 새 리스트 (숫자끼리 또는 문자열끼리)
pub(crate) fn b_sort(_vm: &mut Vm, mut args: Vec<VmValue>, span: Span) -> Res {
    let mut list = list_arg("sort", args.swap_remove(0), span)?;
    sort_with(&mut list, |v| v, span)?;
    Ok(VmValue::list(list))
}

/// 34: reverse(list) → 뒤집은 새 리스트
pub(crate) fn b_reverse(_vm: &mut Vm, mut args: Vec<VmValue>, span: Span) -> Res {
    let mut list = list_arg("reverse", args.swap_remove(0), span)?;
    list.reverse();
    Ok(VmValue::list(list))
}

/// (리스트, 함수) 인자 두 개를 꺼낸다.
fn list_and_fn(name: &str, args: Vec<VmValue>, span: Span) -> Result<(Vec<VmValue>, VmValue), RuntimeError> {
    let mut it = args.into_iter();
    let list = list_arg(name, it.next().unwrap_or_default(), span)?;
    Ok((list, it.next().unwrap_or_default()))
}

/// 35: map(list, fn) → List
pub(crate) fn b_map(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    let (mut list, f) = list_and_fn("map", args, span)?;
    for x in &mut list {
        *x = vm.call_value(&f, [std::mem::take(x)], span)?;
    }
    Ok(VmValue::list(list))
}

/// 콜백의 참거짓 (Future는 기다린다).
fn test(vm: &mut Vm, f: &VmValue, x: VmValue, span: Span) -> Result<bool, RuntimeError> {
    let r = vm.call_value(f, [x], span)?;
    Ok(auto_resolve(r, span)?.is_truthy())
}

/// 36: filter(list, fn) → List
pub(crate) fn b_filter(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    let (list, f) = list_and_fn("filter", args, span)?;
    let mut out = Vec::new();
    for x in list {
        if test(vm, &f, x.clone(), span)? {
            out.push(x);
        }
    }
    Ok(VmValue::list(out))
}

/// 37: reduce(list, fn, init) → value
pub(crate) fn b_reduce(vm: &mut Vm, mut args: Vec<VmValue>, span: Span) -> Res {
    let mut acc = args.pop().unwrap_or_default();
    let (list, f) = list_and_fn("reduce", args, span)?;
    for x in list {
        acc = vm.call_value(&f, [acc, x], span)?;
    }
    Ok(acc)
}

/// 38: any(list, fn) → Bool
pub(crate) fn b_any(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    let (list, f) = list_and_fn("any", args, span)?;
    for x in list {
        if test(vm, &f, x, span)? {
            return Ok(VmValue::Bool(true));
        }
    }
    Ok(VmValue::Bool(false))
}

/// 39: all(list, fn) → Bool
pub(crate) fn b_all(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    let (list, f) = list_and_fn("all", args, span)?;
    for x in list {
        if !test(vm, &f, x, span)? {
            return Ok(VmValue::Bool(false));
        }
    }
    Ok(VmValue::Bool(true))
}

/// 40: flat(list) → 한 단계 펼친 리스트
pub(crate) fn b_flat(_vm: &mut Vm, mut args: Vec<VmValue>, span: Span) -> Res {
    let mut out = Vec::new();
    for x in list_arg("flat", args.swap_remove(0), span)? {
        match x {
            VmValue::List(inner) => out.extend(inner.iter().cloned()),
            other => out.push(other),
        }
    }
    Ok(VmValue::list(out))
}

/// 41: enumerate(list) → [[i, 값], ...]
pub(crate) fn b_enumerate(_vm: &mut Vm, mut args: Vec<VmValue>, span: Span) -> Res {
    let start = args.get(1).map_or(Ok(0), |v| int_of("enumerate", v, span))?;
    let list = list_arg("enumerate", args.swap_remove(0), span)?;
    let pair = |(i, v)| VmValue::list(vec![VmValue::Int(i), v]);
    Ok(VmValue::list((start..).zip(list).map(pair).collect()))
}

/// 42: zip(a, b) → [[a0, b0], ...] (짧은 쪽 길이까지)
pub(crate) fn b_zip(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    let (a, b) = (list_ref("zip", &args[0], span)?, list_ref("zip", &args[1], span)?);
    let pair = |(x, y): (&VmValue, &VmValue)| VmValue::list(vec![x.clone(), y.clone()]);
    Ok(VmValue::list(a.iter().zip(b).map(pair).collect()))
}

/// 43: sum(list) → 숫자
pub(crate) fn b_sum(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    let (mut ints, mut floats, mut has_float) = (0i64, 0.0f64, false);
    for v in list_ref("sum", &args[0], span)? {
        match v {
            VmValue::Int(n) => ints = ints.checked_add(*n).ok_or_else(|| overflow_err("sum", span))?,
            VmValue::Float(n) => {
                floats += n;
                has_float = true;
            }
            other => return Err(wrong("sum()", "숫자 리스트", other, span)),
        }
    }
    Ok(if has_float { VmValue::Float(ints as f64 + floats) } else { VmValue::Int(ints) })
}

/// 58: slice(seq, start, end) — 범위 밖은 잘라내고 음수는 0으로 본다 (음수 인덱스는 문법 xs[a:b]에서)
pub(crate) fn b_slice(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    let from = VmValue::Int(int_of("slice", &args[1], span)?.max(0));
    let to = match args.get(2) {
        None | Some(VmValue::Nil) => VmValue::Nil,
        Some(v) => VmValue::Int(int_of("slice", v, span)?.max(0)),
    };
    match &args[0] {
        VmValue::List(_) | VmValue::Str(_) | VmValue::Bytes(_) => slice(&args[0], &from, &to),
        other => Err(wrong("slice", "List/Str/Bytes", other, span)),
    }
}

/// 59: has(map, key) → Bool
pub(crate) fn b_has(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    match &args[0] {
        VmValue::Map(m) => Ok(VmValue::Bool(map_lookup(m, &args[1])?.is_some())),
        other => Err(wrong("has", "Map", other, span)),
    }
}

/// 60: get(map, key[, default]) / get(list, i[, default]) — default를 생략하면 nil
pub(crate) fn b_get(_vm: &mut Vm, mut args: Vec<VmValue>, span: Span) -> Res {
    let default = if args.len() > 2 { args.pop().unwrap_or_default() } else { VmValue::Nil };
    match &args[0] {
        VmValue::Map(m) => Ok(map_lookup(m, &args[1])?.cloned().unwrap_or(default)),
        VmValue::List(l) => {
            let i = int_of("get", &args[1], span)?;
            let at = if i < 0 { i.checked_add(l.len() as i64) } else { Some(i) };
            Ok(at.and_then(|i| l.get(usize::try_from(i).ok()?)).cloned().unwrap_or(default))
        }
        other => Err(wrong("get", "Map 또는 List", other, span)),
    }
}

/// 61: merge(a, b) → 새 맵 (겹치면 b)
pub(crate) fn b_merge(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    let mut it = args.into_iter();
    let (Some(VmValue::Map(mut a)), Some(VmValue::Map(b))) = (it.next(), it.next()) else {
        return Err(RuntimeError::new("merge: 두 인자 모두 Map이어야 함", span));
    };
    let m = Arc::make_mut(&mut a);
    for (k, v) in b.iter() {
        m.insert_key(k.clone(), v.clone());
    }
    Ok(VmValue::Map(a))
}

/// 155: omit(맵, 키...) → 그 키들을 뺀 새 맵 (없는 키는 무시)
pub(crate) fn b_omit(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    let mut it = args.into_iter();
    let mut map = match it.next() {
        Some(VmValue::Map(m)) => m,
        other => return Err(wrong("omit", "Map", &other.unwrap_or_default(), span)),
    };
    for k in it {
        let k = to_key(&k).map_err(|e| RuntimeError { span, ..e })?;
        if map.contains(&k) {
            Arc::make_mut(&mut map).remove_key(&k);
        }
    }
    Ok(VmValue::Map(map))
}

/// 63: index_of(list, x) → 첫 인덱스 또는 -1
pub(crate) fn b_index_of(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    let i = list_ref("index_of", &args[0], span)?.iter().position(|e| vm_eq(e, &args[1]));
    Ok(VmValue::Int(i.map_or(-1, |i| i as i64)))
}

/// 72: sort_by(list, keyfn) → 키 기준으로 정렬한 새 리스트
pub(crate) fn b_sort_by(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    let (list, f) = list_and_fn("sort_by", args, span)?;
    let mut keyed = Vec::with_capacity(list.len());
    for x in list {
        let k = vm.call_value(&f, [x.clone()], span)?;
        keyed.push((auto_resolve(k, span)?, x));
    }
    sort_with(&mut keyed, |p| &p.0, span)?;
    Ok(VmValue::list(keyed.into_iter().map(|(_, v)| v).collect()))
}

/// 73: unique(list) → 순서를 지키며 중복 제거
pub(crate) fn b_unique(_vm: &mut Vm, mut args: Vec<VmValue>, span: Span) -> Res {
    let mut list = list_arg("unique", args.swap_remove(0), span)?;
    let mut seen = Seen::default();
    list.retain(|v| seen.add(v));
    Ok(VmValue::list(list))
}

/// 리스트 두 개를 받는 집합 연산: a 뒤에 (필요하면) b를 이어, 처음 보는 값 중 keep인 것만 남긴다.
fn set_op(name: &str, args: &[VmValue], with_b: bool, keep: impl Fn(&VmValue, &Seen) -> bool, span: Span) -> Res {
    let (a, b) = (list_ref(name, &args[0], span)?, list_ref(name, &args[1], span)?);
    let in_b = Seen::of(b);
    let mut seen = Seen::default();
    let all = a.iter().chain(if with_b { b } else { &[] });
    Ok(VmValue::list(all.filter(|v| keep(v, &in_b) && seen.add(v)).cloned().collect()))
}

/// 93: union(a, b) → 합집합 (a 순서 뒤에 b의 새 원소)
pub(crate) fn b_union(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    set_op("union", &args, true, |_, _| true, span)
}

/// 94: intersect(a, b) → a 중 b에도 있는 원소
pub(crate) fn b_intersect(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    set_op("intersect", &args, false, |v, b| b.has(v), span)
}

/// 95: difference(a, b) → a 중 b에 없는 원소
pub(crate) fn b_difference(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    set_op("difference", &args, false, |v, b| !b.has(v), span)
}
