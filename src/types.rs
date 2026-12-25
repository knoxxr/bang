//! 타입 (Phase 68) — 타입 힌트와 `type` 선언의 실행 시점 표현.
//!
//! 소스의 타입 식([`TypeExpr`])을 이름이 풀린 [`Type`]으로 바꾸고(`lower`), 값이 타입에 맞는지 검사하고(`matches`),
//! 어디가 왜 맞지 않는지 설명하고(`explain`), JSON Schema로 내보낸다(`schema`).
//! `bang check`의 정적 검사(typeck.rs)도 같은 [`Type`]을 쓴다.

use std::fmt;
use std::sync::{Arc, OnceLock};

use crate::ast::{Literal, Prim, TypeExpr, TypeKind};
use crate::lexer::token::Span;
use crate::omap::{Key, OrderedMap};
use crate::ops::key_value;
use crate::value::{Str, StrObj, VmValue};

#[derive(Debug, Clone)]
pub enum Type {
    Prim(Prim),
    ListOf(Arc<Type>),
    MapOf(Arc<Type>, Arc<Type>),
    Lit(Literal),
    Union(Arc<[Type]>),
    Record(Arc<Record>),
    /// `type` 선언을 가리킴 (재귀 타입도 이 한 단계로 끊긴다). 다른 모듈의 타입(`모듈.이름`)도 이것이며,
    /// 그 본문은 import가 실행될 때 채워진다 (`Op::BindType`)
    Named(Arc<TypeDef>),
}

#[derive(Debug)]
pub struct Record {
    pub fields: Vec<Field>,
    /// 적힌 필드가 전부인가 — 정적 검사가 맵 리터럴에서 추론한 타입만 true. 선언한 타입은 다른 키를 허용한다
    pub exact: bool,
}

#[derive(Debug, Clone)]
pub struct Field {
    pub name: Str,
    pub optional: bool,
    pub ty: Type,
    pub doc: Option<String>,
}

/// `type 이름 = ...` 하나. 이름으로 쓰면 값이 된다 (`schema(User)`, `validate(User, v)`).
#[derive(Debug)]
pub struct TypeDef {
    pub name: String,
    pub doc: Option<String>,
    body: OnceLock<Type>,
}

impl TypeDef {
    pub fn new(name: &str, doc: Option<String>) -> Arc<TypeDef> {
        Arc::new(TypeDef { name: name.to_string(), doc, body: OnceLock::new() })
    }

    /// 한 번만 정해진다 (다시 부르면 무시).
    pub fn define(&self, t: Type) {
        let _ = self.body.set(t);
    }

    pub fn body(&self) -> Option<&Type> {
        self.body.get()
    }
}

impl Record {
    pub fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name.as_str() == name)
    }
}

/// 타입 식을 푼다. resolve는 `이름` 또는 `모듈.이름`의 정의를 알려 준다 (모르면 any로 둔다).
pub fn lower(t: &TypeExpr, resolve: &mut dyn FnMut(&TypeExpr) -> Option<Arc<TypeDef>>) -> Type {
    match &t.kind {
        TypeKind::Prim(p) => Type::Prim(*p),
        TypeKind::List(e) => Type::ListOf(Arc::new(lower(e, resolve))),
        TypeKind::Map(k, v) => Type::MapOf(Arc::new(lower(k, resolve)), Arc::new(lower(v, resolve))),
        TypeKind::Lit(l) => Type::Lit(l.clone()),
        TypeKind::Union(ts) => union(ts.iter().map(|t| lower(t, resolve)).collect()),
        TypeKind::Record(fs) => {
            let fields = fs
                .iter()
                .map(|f| Field {
                    name: Arc::new(StrObj::new(f.name.clone())),
                    optional: f.optional,
                    ty: lower(&f.ty, resolve),
                    doc: f.doc.clone(),
                })
                .collect();
            Type::Record(Arc::new(Record { fields, exact: false }))
        }
        TypeKind::Name(_) | TypeKind::Member(..) => resolve(t).map_or(ANY, Type::Named),
    }
}

pub const ANY: Type = Type::Prim(Prim::Any);
pub const NIL: Type = Type::Prim(Prim::Nil);

/// 합집합 (겹친 합집합은 펴고, any가 섞이면 any).
pub fn union(ts: Vec<Type>) -> Type {
    let mut out: Vec<Type> = Vec::new();
    for t in ts {
        match t {
            Type::Union(inner) => out.extend(inner.iter().cloned()),
            t if t.is_any() => return ANY,
            t => out.push(t),
        }
    }
    let mut kept: Vec<Type> = Vec::new();
    for t in out {
        if !kept.iter().any(|k| k.same(&t)) {
            kept.push(t);
        }
    }
    match kept.len() {
        1 => kept.remove(0),
        _ => Type::Union(kept.into()),
    }
}

/// 맞지 않는 자리의 설명.
pub struct Mismatch {
    /// 값 안의 위치 (`.age`, `[3].name`). 맨 위면 빈 문자열
    pub path: String,
    pub message: String,
}

impl Type {
    pub fn is_nil(&self) -> bool {
        matches!(self.resolved(), Some(Type::Prim(Prim::Nil) | Type::Lit(Literal::Nil)))
    }

    pub fn is_any(&self) -> bool {
        matches!(self, Type::Prim(Prim::Any))
    }

    /// 이름을 끝까지 푼다. 아직 정의되지 않았으면 None.
    pub fn resolved(&self) -> Option<&Type> {
        let mut t = self;
        // `type A = B`, `type B = A` 같은 고리는 리졸버가 막지만, 여기서도 끝나게 한다
        for _ in 0..64 {
            match t {
                Type::Named(d) => t = d.body()?,
                _ => return Some(t),
            }
        }
        None
    }

    /// 표기가 같은 타입인가 (구조 비교, 이름은 같은 선언일 때만).
    pub fn same(&self, other: &Type) -> bool {
        match (self, other) {
            (Type::Prim(a), Type::Prim(b)) => a == b,
            (Type::Lit(a), Type::Lit(b)) => a == b,
            (Type::ListOf(a), Type::ListOf(b)) => a.same(b),
            (Type::MapOf(a, b), Type::MapOf(c, d)) => a.same(c) && b.same(d),
            (Type::Named(a), Type::Named(b)) => Arc::ptr_eq(a, b),
            (Type::Union(a), Type::Union(b)) => a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.same(y)),
            (Type::Record(a), Type::Record(b)) => {
                a.fields.len() == b.fields.len()
                    && a.fields
                        .iter()
                        .zip(&b.fields)
                        .all(|(x, y)| x.name == y.name && x.optional == y.optional && x.ty.same(&y.ty))
            }
            _ => false,
        }
    }

    /// 값이 이 타입에 맞는가. 컨테이너는 안쪽까지 본다.
    pub fn matches(&self, v: &VmValue) -> bool {
        match self {
            Type::Prim(p) => prim_matches(*p, v),
            Type::Lit(l) => lit_matches(l, v),
            Type::Union(ts) => ts.iter().any(|t| t.matches(v)),
            Type::ListOf(t) => match v {
                VmValue::List(l) => t.is_any() || crate::stack::deep(|| l.iter().all(|x| t.matches(x))),
                _ => false,
            },
            Type::MapOf(kt, vt) => match v {
                VmValue::Map(m) => crate::stack::deep(|| {
                    m.keys().all(|k| kt.matches(&key_value(k))) && (vt.is_any() || m.values().all(|x| vt.matches(x)))
                }),
                _ => false,
            },
            Type::Record(r) => match v {
                VmValue::Map(m) => crate::stack::deep(|| {
                    r.fields.iter().all(|f| match m.get_str(&f.name) {
                        Some(x) => f.ty.matches(x),
                        None => f.optional,
                    })
                }),
                _ => false,
            },
            Type::Named(d) => d.body().is_some_and(|t| t.matches(v)),
        }
    }

    /// 왜 맞지 않는지. 맞으면 None.
    pub fn explain(&self, v: &VmValue) -> Option<Mismatch> {
        if self.matches(v) {
            return None;
        }
        Some(self.why(v))
    }

    fn plain(&self, v: &VmValue) -> Mismatch {
        // 리터럴 타입이 섞이면 받은 값 자체를 보여 준다 ("admin" | "user" 기대, "root" 받음)
        let literal = |t: &Type| matches!(t, Type::Lit(_));
        let shows_value = match self.resolved() {
            Some(Type::Union(ts)) => ts.iter().any(literal),
            Some(t) => literal(t),
            None => false,
        };
        let got = match v {
            VmValue::Str(s) if shows_value && s.char_len() <= 40 => format!("{:?}", s.as_str()),
            VmValue::Int(_) | VmValue::Bool(_) | VmValue::Float(_) if shows_value => v.to_string(),
            _ => v.type_name().to_string(),
        };
        Mismatch { path: String::new(), message: format!("{self} 기대, {got} 받음") }
    }

    fn why(&self, v: &VmValue) -> Mismatch {
        let inside = |step: String, m: Mismatch| Mismatch { path: step + &m.path, message: m.message };
        match (self, v) {
            (Type::Named(d), _) => match d.body() {
                Some(t) => {
                    let m = t.why(v);
                    // 겉모양부터 다르면 구조를 늘어놓는 대신 타입 이름으로 말한다
                    if m.path.is_empty() && !matches!(v, VmValue::Map(_)) {
                        return self.plain(v);
                    }
                    m
                }
                None => Mismatch {
                    path: String::new(),
                    message: format!("타입 '{}'이(가) 아직 정의되지 않음 — type 선언보다 먼저 쓰였습니다", d.name),
                },
            },
            (Type::ListOf(t), VmValue::List(l)) => {
                crate::stack::deep(|| match l.iter().enumerate().find_map(|(i, x)| Some((i, t.explain(x)?))) {
                    Some((i, m)) => inside(format!("[{i}]"), m),
                    None => self.plain(v),
                })
            }
            (Type::MapOf(kt, vt), VmValue::Map(m)) => crate::stack::deep(|| {
                for (k, x) in m.iter() {
                    let key = key_value(k);
                    if let Some(e) = kt.explain(&key) {
                        return Mismatch { path: String::new(), message: format!("키 {}: {}", k.quoted(), e.message) };
                    }
                    if let Some(e) = vt.explain(x) {
                        return inside(step(k), e);
                    }
                }
                self.plain(v)
            }),
            (Type::Record(r), VmValue::Map(m)) => crate::stack::deep(|| {
                for f in &r.fields {
                    match m.get_str(&f.name) {
                        Some(x) => {
                            if let Some(e) = f.ty.explain(x) {
                                return inside(format!(".{}", f.name), e);
                            }
                        }
                        None if !f.optional => {
                            return Mismatch {
                                path: String::new(),
                                message: format!("필드 '{}'({}) 없음", f.name, f.ty),
                            }
                        }
                        None => {}
                    }
                }
                self.plain(v)
            }),
            (Type::Union(ts), _) => {
                // 겉모양이 맞는 갈래가 하나뿐이면 그 안쪽을 설명한다. 레코드는 리터럴 필드(kind 등)로 갈래를 고른다
                let mut near = ts.iter().filter(|t| t.same_shape(v));
                match (near.next(), near.next()) {
                    (Some(t), None) => t.why(v),
                    _ => tag_mismatch(ts, v).unwrap_or_else(|| self.plain(v)),
                }
            }
            _ => self.plain(v),
        }
    }

    /// 겉모양이 같은가: 같은 종류의 컨테이너이고, 레코드면 리터럴 필드가 모두 맞는다.
    fn same_shape(&self, v: &VmValue) -> bool {
        match (self.resolved(), v) {
            (Some(Type::ListOf(_)), VmValue::List(_)) | (Some(Type::MapOf(..)), VmValue::Map(_)) => true,
            (Some(Type::Record(r)), VmValue::Map(m)) => r.fields.iter().all(|f| match f.ty.resolved() {
                Some(t @ Type::Lit(_)) => m.get_str(&f.name).is_some_and(|x| t.matches(x)),
                _ => true,
            }),
            _ => false,
        }
    }

    // ------------------------------------------------------------------
    // JSON Schema
    // ------------------------------------------------------------------

    /// JSON Schema (2020-12). 자기 자신을 담는 타입만 $defs로 빼고 나머지는 그 자리에 펼친다.
    pub fn schema(&self) -> VmValue {
        let mut cx = SchemaCx { open: Vec::new(), names: Vec::new(), defs: OrderedMap::new() };
        let root = cx.of(self);
        // 맨 위 타입이 재귀 타입이면 정의를 $defs에 두고 가리킨다
        let mut m = match root {
            VmValue::Map(m) => crate::value::Map::take(m),
            _ => OrderedMap::new(),
        };
        if !cx.defs.is_empty() {
            m.insert("$defs", VmValue::map(cx.defs));
        }
        VmValue::map(m)
    }
}

/// 모든 갈래가 같은 이름의 리터럴 필드(`kind` 등)로 나뉘는 합집합이면, 그 필드가 틀렸다고 말한다.
fn tag_mismatch(ts: &[Type], v: &VmValue) -> Option<Mismatch> {
    let VmValue::Map(m) = v else { return None };
    let recs: Vec<&Arc<Record>> = ts
        .iter()
        .map(|t| if let Some(Type::Record(r)) = t.resolved() { Some(r) } else { None })
        .collect::<Option<_>>()?;
    let tag = recs.first()?.fields.iter().find(|f| {
        recs.iter().all(|r| r.field(&f.name).is_some_and(|f| matches!(f.ty.resolved(), Some(Type::Lit(_)))))
    })?;
    let want = union(recs.iter().filter_map(|r| r.field(&tag.name)).map(|f| f.ty.clone()).collect());
    Some(match m.get_str(&tag.name) {
        Some(x) => Mismatch { path: format!(".{}", tag.name), message: want.explain(x)?.message },
        None => Mismatch { path: String::new(), message: format!("필드 '{}'({want}) 없음", tag.name) },
    })
}

struct SchemaCx {
    /// 펼치는 중인 이름들과 "그 안에서 다시 가리켰는가"
    open: Vec<(Arc<TypeDef>, bool)>,
    /// $defs에 쓴 이름 (다른 모듈의 같은 이름과 겹치지 않게)
    names: Vec<(Arc<TypeDef>, String)>,
    defs: OrderedMap<VmValue>,
}

fn obj(items: Vec<(&str, VmValue)>) -> OrderedMap<VmValue> {
    let mut m = OrderedMap::with_capacity(items.len());
    for (k, v) in items {
        m.insert(k, v);
    }
    m
}

impl SchemaCx {
    fn of(&mut self, t: &Type) -> VmValue {
        VmValue::map(self.map_of(t))
    }

    fn reference(&mut self, d: &Arc<TypeDef>) -> OrderedMap<VmValue> {
        let name = match self.names.iter().find(|(o, _)| Arc::ptr_eq(o, d)) {
            Some((_, n)) => n.clone(),
            None => {
                let taken = |n: &str| self.names.iter().any(|(_, x)| x == n);
                let mut name = d.name.clone();
                for i in 2.. {
                    if !taken(&name) {
                        break;
                    }
                    name = format!("{}_{i}", d.name);
                }
                self.names.push((d.clone(), name.clone()));
                name
            }
        };
        obj(vec![("$ref", VmValue::str(format!("#/$defs/{name}")))])
    }

    fn map_of(&mut self, t: &Type) -> OrderedMap<VmValue> {
        let ty = |name: &str| obj(vec![("type", VmValue::str(name))]);
        match t {
            Type::Prim(p) => match p {
                Prim::Int => ty("integer"),
                Prim::Float => ty("number"),
                Prim::Bool => ty("boolean"),
                Prim::Str => ty("string"),
                Prim::Nil => ty("null"),
                Prim::List => ty("array"),
                Prim::Map => ty("object"),
                // JSON에 없는 값 — 제약 없음으로 내보낸다
                Prim::Any | Prim::Fn | Prim::Bytes => OrderedMap::new(),
            },
            Type::Lit(l) => obj(vec![("const", lit_value(l))]),
            Type::ListOf(e) => {
                let mut m = ty("array");
                m.insert("items", self.of(e));
                m
            }
            Type::MapOf(_, v) => {
                let mut m = ty("object");
                m.insert("additionalProperties", self.of(v));
                m
            }
            Type::Union(ts) => {
                // 문자열 리터럴끼리는 enum이 도구 호출 모델에게 가장 분명하다
                if ts.iter().all(|t| matches!(t, Type::Lit(_))) {
                    let vals: Vec<VmValue> = ts
                        .iter()
                        .filter_map(|t| if let Type::Lit(l) = t { Some(lit_value(l)) } else { None })
                        .collect();
                    let mut m = OrderedMap::new();
                    if vals.iter().all(|v| matches!(v, VmValue::Str(_))) {
                        m.insert("type", VmValue::str("string"));
                    }
                    m.insert("enum", VmValue::list(vals));
                    return m;
                }
                let any = ts.iter().map(|t| self.of(t)).collect();
                obj(vec![("anyOf", VmValue::list(any))])
            }
            Type::Record(r) => {
                let mut props = OrderedMap::new();
                let mut required = Vec::new();
                for f in &r.fields {
                    let mut p = self.map_of(&f.ty);
                    if let Some(d) = &f.doc {
                        p.insert("description", VmValue::str(d.as_str()));
                    }
                    props.insert(f.name.as_str(), VmValue::map(p));
                    if !f.optional {
                        required.push(VmValue::str(f.name.as_str()));
                    }
                }
                let mut m = ty("object");
                m.insert("properties", VmValue::map(props));
                m.insert("required", VmValue::list(required));
                m.insert("additionalProperties", VmValue::Bool(false));
                m
            }
            Type::Named(d) => {
                if let Some(e) = self.open.iter_mut().find(|(o, _)| Arc::ptr_eq(o, d)) {
                    e.1 = true;
                    return self.reference(d);
                }
                if self.names.iter().any(|(o, _)| Arc::ptr_eq(o, d)) {
                    return self.reference(d);
                }
                let Some(body) = d.body() else { return OrderedMap::new() };
                self.open.push((d.clone(), false));
                let mut m = self.map_of(body);
                let recursive = self.open.pop().is_some_and(|(_, r)| r);
                if let (Some(doc), false) = (&d.doc, m.contains_key("description")) {
                    m.insert("description", VmValue::str(doc.as_str()));
                }
                if recursive {
                    let r = self.reference(d);
                    let name = self.names.iter().find(|(o, _)| Arc::ptr_eq(o, d)).map(|(_, n)| n.clone());
                    self.defs.insert(name.unwrap_or_default(), VmValue::map(m));
                    return r;
                }
                m
            }
        }
    }
}

fn step(k: &Key) -> String {
    match k {
        Key::Str(s) if crate::ast::is_name(s) => format!(".{}", s.as_str()),
        k => format!("[{}]", k.quoted()),
    }
}

pub fn lit_value(l: &Literal) -> VmValue {
    match l {
        Literal::Str(s) => VmValue::str(s.as_str()),
        Literal::Int(n) => VmValue::Int(*n),
        Literal::Float(x) => VmValue::Float(*x),
        Literal::Bool(b) => VmValue::Bool(*b),
        Literal::Nil => VmValue::Nil,
    }
}

fn lit_matches(l: &Literal, v: &VmValue) -> bool {
    match (l, v) {
        (Literal::Str(a), VmValue::Str(b)) => a == b.as_str(),
        (Literal::Int(a), VmValue::Int(b)) => a == b,
        (Literal::Float(a), VmValue::Float(b)) => a == b,
        (Literal::Bool(a), VmValue::Bool(b)) => a == b,
        (Literal::Nil, VmValue::Nil) => true,
        _ => false,
    }
}

#[inline]
fn prim_matches(p: Prim, v: &VmValue) -> bool {
    match p {
        Prim::Any => true,
        Prim::Int => matches!(v, VmValue::Int(_)),
        // 정수는 실수 자리에 올 수 있다 (값은 바꾸지 않는다)
        Prim::Float => matches!(v, VmValue::Float(_) | VmValue::Int(_)),
        Prim::Bool => matches!(v, VmValue::Bool(_)),
        Prim::Str => matches!(v, VmValue::Str(_)),
        Prim::Nil => matches!(v, VmValue::Nil),
        Prim::List => matches!(v, VmValue::List(_)),
        Prim::Map => matches!(v, VmValue::Map(_)),
        Prim::Fn => matches!(v, VmValue::Closure(_) | VmValue::Function(_) | VmValue::Builtin(_)),
        Prim::Bytes => matches!(v, VmValue::Bytes(_)),
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Prim(p) => f.write_str(p.name()),
            Type::ListOf(t) => write!(f, "list[{t}]"),
            Type::MapOf(k, v) => write!(f, "map[{k}, {v}]"),
            Type::Lit(l) => write!(f, "{l}"),
            Type::Union(ts) => {
                // T | nil 은 T?
                if let [a, Type::Prim(Prim::Nil)] = &ts[..] {
                    return match a {
                        Type::Lit(_) => write!(f, "{a} | nil"),
                        _ => write!(f, "{a}?"),
                    };
                }
                for (i, t) in ts.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" | ")?;
                    }
                    write!(f, "{t}")?;
                }
                Ok(())
            }
            Type::Record(r) => {
                f.write_str("{")?;
                for (i, x) in r.fields.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{}{}: {}", x.name, if x.optional { "?" } else { "" }, x.ty)?;
                }
                f.write_str("}")
            }
            Type::Named(d) => f.write_str(&d.name),
        }
    }
}

/// 실행 중 타입 불일치 메시지. what은 검사한 것의 이름 (`user`), 안쪽 위치가 있으면 이어 붙인다 (`user.age`).
pub fn mismatch_text(m: &Mismatch, what: &str) -> String {
    let place = format!("{what}{}", m.path);
    match place.trim_start_matches('.') {
        "" => format!("타입 불일치: {}", m.message),
        p => format!("타입 불일치: {} ({p})", m.message),
    }
}

/// 다른 언어의 타입 이름을 썼을 때 bang 이름.
pub fn suggest(name: &str) -> Option<&'static str> {
    Some(match name {
        "string" | "String" | "Str" | "text" | "char" => "str",
        "integer" | "Int" | "i32" | "i64" | "long" | "number" => "int",
        "double" | "Float" | "f64" | "decimal" => "float",
        "boolean" | "Bool" => "bool",
        "array" | "Array" | "List" | "vec" | "Vec" | "tuple" => "list",
        "dict" | "Dict" | "object" | "Object" | "Map" | "record" => "map",
        "null" | "None" | "void" | "undefined" | "unit" => "nil",
        "function" | "Function" | "Callable" | "func" => "fn",
        "unknown" | "Any" | "dynamic" => "any",
        _ => return None,
    })
}

/// names 가운데 name의 오타로 볼 만한 가장 비슷한 이름.
pub fn nearest<'a>(name: &str, names: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let n = name.chars().count();
    let limit = match n {
        0..=2 => 0,
        3..=5 => 1,
        _ => 2,
    };
    names.map(|c| (typos(name, c), c)).filter(|(d, _)| (1..=limit).contains(d)).min_by_key(|(d, _)| *d).map(|(_, c)| c)
}

/// "그런 매개변수가 없음" — 오타 같으면 비슷한 이름을, 아니면 있는 이름을 모두 알려 준다.
pub fn no_param<'a>(who: &str, name: &str, params: impl Iterator<Item = &'a str> + Clone) -> String {
    let hint = match nearest(name, params.clone()) {
        Some(near) => format!("— '{near}'을(를) 쓰려던 것 아닌가요?"),
        None => format!("(있는 것: {})", params.collect::<Vec<_>>().join(", ")),
    };
    format!("{who}(): '{name}'라는 매개변수가 없음 {hint}")
}

/// 편집 거리 (넣기·빼기·바꾸기·이웃한 두 글자 뒤바꿈). 대소문자만 다르면 1.
fn typos(a: &str, b: &str) -> usize {
    let (x, y): (Vec<char>, Vec<char>) = (a.to_lowercase().chars().collect(), b.to_lowercase().chars().collect());
    let mut rows: Vec<Vec<usize>> = vec![(0..=y.len()).collect()];
    for i in 1..=x.len() {
        let mut row = vec![i];
        for j in 1..=y.len() {
            let mut d =
                (rows[i - 1][j - 1] + usize::from(x[i - 1] != y[j - 1])).min(rows[i - 1][j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && x[i - 1] == y[j - 2] && x[i - 2] == y[j - 1] {
                d = d.min(rows[i - 2][j - 2] + 1);
            }
            row.push(d);
        }
        rows.push(row);
    }
    rows[x.len()][y.len()].max(usize::from(a != b))
}

/// 자기 자신만 가리키는 선언(`type A = A`, `type A = B | A` …)이 있으면 그 이름.
pub fn endless(decls: &[(&str, &TypeExpr, Span)]) -> Option<(String, Span)> {
    fn reaches(t: &TypeExpr, goal: &str, decls: &[(&str, &TypeExpr, Span)], seen: &mut Vec<String>) -> bool {
        match &t.kind {
            TypeKind::Name(n) if n == goal => true,
            TypeKind::Name(n) if !seen.contains(n) => {
                seen.push(n.clone());
                decls.iter().any(|(d, body, _)| d == n && reaches(body, goal, decls, seen))
            }
            TypeKind::Union(ts) => ts.iter().any(|t| reaches(t, goal, decls, seen)),
            _ => false,
        }
    }
    decls.iter().find(|(n, body, _)| reaches(body, n, decls, &mut Vec::new())).map(|(n, _, sp)| (n.to_string(), *sp))
}
