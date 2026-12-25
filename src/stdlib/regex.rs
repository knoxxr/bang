//! 빌트인: 정규식 (엔진은 crate::regex)

use super::prelude::*;
use crate::regex::{Groups, Regex};

/// (글, 패턴) 인자. 컴파일한 패턴은 스레드마다 기억해 둔다.
fn subject<'a>(name: &str, args: &'a [VmValue], span: Span) -> Result<(&'a str, Arc<Regex>), RuntimeError> {
    let s = str_arg(name, &args[0], span)?;
    let pat = str_arg(name, &args[1], span)?;
    let re = crate::regex::cached(pat)
        .map_err(|e| RuntimeError::new(format!("{name}(): 정규식 오류: {e}"), span).with_kind(kind::VALUE))?;
    Ok((s, re))
}

/// [전체 매치, 그룹 1, ...] — 참여하지 않은 그룹은 nil
fn group_list(s: &str, g: &Groups) -> VmValue {
    VmValue::list(g.iter().map(|x| x.map_or(VmValue::Nil, |(a, b)| VmValue::str(&s[a..b]))).collect())
}

/// 77: regex_match(s, pat) → Bool
pub(crate) fn b_regex_match(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let (s, re) = subject("regex_match", &args, span)?;
    Ok(VmValue::Bool(re.is_match(s)))
}

/// 78: regex_find(s, pat) → 첫 매치 문자열 또는 nil
pub(crate) fn b_regex_find(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let (s, re) = subject("regex_find", &args, span)?;
    Ok(re.search(s).map_or(VmValue::Nil, |(a, b)| VmValue::str(&s[a..b])))
}

/// 79: regex_find_all(s, pat) → List of 매치 문자열
pub(crate) fn b_regex_find_all(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let (s, re) = subject("regex_find_all", &args, span)?;
    Ok(VmValue::list(re.find_all(s).into_iter().map(|(a, b)| VmValue::str(&s[a..b])).collect()))
}

/// 80: regex_replace(s, pat, 바꿀 것) → 모든 매치를 바꾼 문자열.
/// 바꿀 것은 글자 그대로의 문자열이거나, [전체, 그룹 1, ...]을 받아 문자열을 돌려주는 함수다.
pub(crate) fn b_regex_replace(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let (s, re) = subject("regex_replace", &args, span)?;
    let out = match &args[2] {
        VmValue::Str(r) => re.replace(s, |_| Ok::<_, RuntimeError>(r.to_string()))?,
        f @ (VmValue::Closure(_) | VmValue::Builtin(_)) => re.replace(s, |g| {
            let r = vm.call_value(f, [group_list(s, g)], span)?;
            Ok::<_, RuntimeError>(str_arg("regex_replace", &r, span)?.to_string())
        })?,
        other => {
            let msg = format!("regex_replace(): 셋째 인자는 문자열이나 함수여야 함, {} 발견", other.type_name());
            return Err(RuntimeError::new(msg, span).with_kind(kind::ARGUMENT));
        }
    };
    Ok(VmValue::str(out))
}

/// 81: regex_groups(s, pat) → [전체매치, g1, g2, ...] 또는 nil
pub(crate) fn b_regex_groups(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let (s, re) = subject("regex_groups", &args, span)?;
    Ok(re.captures(s).map_or(VmValue::Nil, |g| group_list(s, &g)))
}

/// 142: regex_groups_all(s, pat) → 매치마다 [전체, g1, ...]
pub(crate) fn b_regex_groups_all(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let (s, re) = subject("regex_groups_all", &args, span)?;
    let mut out = Vec::new();
    re.each(s, |g| {
        out.push(group_list(s, &g));
        Ok::<_, RuntimeError>(())
    })?;
    Ok(VmValue::list(out))
}

/// 143: regex_split(s, pat) → 매치 사이의 조각들
pub(crate) fn b_regex_split(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let (s, re) = subject("regex_split", &args, span)?;
    let mut out = Vec::new();
    let mut last = 0;
    for (a, b) in re.find_all(s) {
        if a == b {
            continue; // 빈 매치에서는 나누지 않는다
        }
        out.push(VmValue::str(&s[last..a]));
        last = b;
    }
    out.push(VmValue::str(&s[last..]));
    Ok(VmValue::list(out))
}

/// 144: regex_escape(s) → 글자 그대로 찾는 패턴
pub(crate) fn b_regex_escape(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    Ok(VmValue::str(crate::regex::escape(str_arg("regex_escape", &args[0], span)?)))
}
