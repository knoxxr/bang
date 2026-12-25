//! 빌트인: 타입 (Phase 68) — 스키마·검증·함수 정보

use super::prelude::*;
use crate::ast::Prim;
use crate::types::{mismatch_text, Field, Record, Type, TypeDef};
use crate::value::{CompiledFn, StrObj};

fn type_arg<'a>(name: &str, v: &'a VmValue, span: Span) -> Result<&'a Arc<TypeDef>, RuntimeError> {
    match v {
        VmValue::Type(t) => Ok(t),
        other => Err(RuntimeError::new(
            format!("{name}(): 첫 인자는 `type 이름 = ...`으로 선언한 타입이어야 함, {} 발견", other.type_name()),
            span,
        )
        .with_kind(kind::ARGUMENT)),
    }
}

/// 135: schema(T) — 타입의 JSON Schema (맵)
pub(crate) fn b_schema(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    Ok(Type::Named(type_arg("schema", &args[0], span)?.clone()).schema())
}

/// 136: validate(T, v) — 맞으면 v 그대로, 아니면 어디가 왜 틀렸는지 담은 type 에러
pub(crate) fn b_validate(_vm: &mut Vm, mut args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let def = type_arg("validate", &args[0], span)?.clone();
    let t = Type::Named(def.clone());
    let v = deep_resolve(args.remove(1), span)?;
    match t.explain(&v) {
        None => Ok(v),
        Some(m) => Err(RuntimeError::new(mismatch_text(&m, &def.name), span).with_kind(kind::TYPE)),
    }
}

/// 137: fn_info(f) — 함수의 이름·설명·매개변수 스키마. LLM 도구 정의에 그대로 쓸 수 있다.
pub(crate) fn b_fn_info(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let VmValue::Closure(c) = &args[0] else {
        return Err(RuntimeError::new(format!("fn_info(): bang 함수 필요, {} 발견", args[0].type_name()), span)
            .with_kind(kind::ARGUMENT));
    };
    let f = &c.func;
    let text = |s: &Option<String>| s.as_ref().map_or(VmValue::Nil, |s| VmValue::str(s.as_str()));
    let mut m = OrderedMap::new();
    m.insert("name", text(&f.name));
    m.insert("doc", text(&f.info.doc));
    m.insert("params", params_schema(f));
    // 나머지 매개변수의 이름 (params에는 리스트로 들어 있다)
    m.insert("rest", f.info.rest.as_ref().map_or(VmValue::Nil, |(n, _)| VmValue::str(n.as_str())));
    m.insert("returns", f.info.ret.as_ref().map_or(VmValue::Nil, Type::schema));
    Ok(VmValue::map(m))
}

/// 타입을 적지 않은 매개변수의 기본값에서 짐작하는 타입 (안내용 — 검사하지는 않는다).
fn implied_type(default: &VmValue) -> Option<Type> {
    Some(Type::Prim(match default {
        VmValue::Bool(_) => Prim::Bool,
        VmValue::Int(_) => Prim::Int,
        VmValue::Float(_) => Prim::Float,
        VmValue::Str(_) => Prim::Str,
        VmValue::List(_) => Prim::List,
        _ => return None,
    }))
}

fn params_schema(f: &CompiledFn) -> VmValue {
    let fields = f.params.iter().zip(&f.info.params).enumerate().map(|(i, (name, p))| Field {
        name: Arc::new(StrObj::new(name.clone())),
        optional: i >= f.min_arity,
        ty: p.ty.clone().or_else(|| implied_type(p.default.as_ref()?)).unwrap_or(Type::Prim(Prim::Any)),
        doc: p.doc.clone(),
    });
    let rest = f.info.rest.iter().map(|(name, p)| Field {
        name: Arc::new(StrObj::new(name.clone())),
        optional: true,
        ty: p.ty.clone().unwrap_or(Type::Prim(Prim::List)),
        doc: p.doc.clone(),
    });
    let fields = fields.chain(rest);
    let schema = Type::Record(Arc::new(Record { fields: fields.collect(), exact: false })).schema();
    // 상수 기본값을 적어 준다
    let VmValue::Map(mut top) = schema else { return schema };
    let defaults = f.params.iter().zip(&f.info.params).filter_map(|(n, p)| Some((n, p.default.clone()?)));
    if let Some(VmValue::Map(props)) = Arc::make_mut(&mut top).get_mut_key(&"properties".into()) {
        for (name, d) in defaults {
            if let Some(VmValue::Map(p)) = Arc::make_mut(props).get_mut_key(&name.as_str().into()) {
                Arc::make_mut(p).insert("default", d);
            }
        }
    }
    VmValue::Map(top)
}
