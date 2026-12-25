// Bang — 정적 타입 검사 (gradual)
//
// 타입 힌트를 실행 전에 검사한다 (`bang check`). 동적 언어이므로 **확실한 충돌만** 보고하고,
// 알 수 없는 타입(any)은 통과시켜 거짓 양성을 피한다.
//
// 검사 항목 (Phase 25, 구조 타입은 Phase 68):
//   1) 타입된 let·대입·인자·기본값·반환값에 맞을 수 없는 값
//   2) 선언한 레코드 타입에 없는 필드 읽기 (`user.nmae`)
//   3) 반환 타입이 있는데 끝까지 흘러가 nil을 돌려줄 수 있는 함수
//   4) 합집합 타입을 가르는 match에서 빠진 갈래

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use crate::ast::*;
use crate::lexer::token::Span;
use crate::types::{self, nearest, Field, Record, Type, TypeDef, ANY, NIL};
use crate::value::StrObj;

#[derive(Debug, Clone)]
pub struct TypeError {
    pub message: String,
    pub span: Span,
}

/// 이름이 알려진 함수의 시그니처.
struct Sig {
    params: Vec<(String, Type)>,
    ret: Type,
}

#[derive(Clone)]
struct Var {
    ty: Type,
    /// 표기된 타입인가 (대입도 검사한다)
    declared: bool,
    sig: Option<Rc<Sig>>,
}

pub struct Checker {
    errors: Vec<TypeError>,
    types: HashMap<String, Arc<TypeDef>>,
    scopes: Vec<HashMap<String, Var>>,
    /// 어디선가 다시 대입되는 이름 — 추론한 타입을 믿을 수 없다
    assigned: HashSet<String>,
    /// 현재 함수의 선언된 반환 타입
    rets: Vec<Type>,
}

/// 프로그램을 정적 타입 검사한다.
pub fn check(prog: &Program) -> Vec<TypeError> {
    let mut c = Checker {
        errors: Vec::new(),
        types: HashMap::new(),
        scopes: vec![HashMap::new()],
        assigned: crate::ast_walk::assigned_names(&prog.stmts),
        rets: Vec::new(),
    };
    c.collect_types(&prog.stmts);
    c.collect_functions(&prog.stmts);
    c.stmts(&prog.stmts);
    c.errors
}

fn prim(p: Prim) -> Type {
    Type::Prim(p)
}

/// 리터럴을 넓힌 기본 타입 (`let x = 1`의 x는 1이 아니라 int).
fn widen(t: Type) -> Type {
    match t {
        Type::Lit(l) => prim(match l {
            Literal::Str(_) => Prim::Str,
            Literal::Int(_) => Prim::Int,
            Literal::Float(_) => Prim::Float,
            Literal::Bool(_) => Prim::Bool,
            Literal::Nil => Prim::Nil,
        }),
        t => t,
    }
}

/// 컨테이너의 겉 종류.
fn kind_of(t: &Type) -> Option<Prim> {
    Some(match t {
        Type::Prim(p) => *p,
        Type::Lit(_) => match widen(t.clone()) {
            Type::Prim(p) => p,
            _ => return None,
        },
        Type::ListOf(_) => Prim::List,
        Type::MapOf(..) | Type::Record(_) => Prim::Map,
        Type::Union(_) | Type::Named(_) => return None,
    })
}

/// 값의 타입이 v일 때 want에 **절대** 맞을 수 없으면 그 이유. 맞을 수도 있으면 None.
fn clash(v: &Type, want: &Type, depth: usize) -> Option<String> {
    if depth > 16 || v.is_any() || want.is_any() {
        return None;
    }
    if let (Type::Named(a), Type::Named(b)) = (v, want) {
        if Arc::ptr_eq(a, b) {
            return None;
        }
    }
    let (Some(rv), Some(rw)) = (v.resolved(), want.resolved()) else { return None };
    let plain = || Some(format!("{want} 기대, {v} 받음"));
    match (rv, rw) {
        (Type::Union(vs), _) => vs.iter().all(|x| clash(x, want, depth + 1).is_some()).then(plain).flatten(),
        (_, Type::Union(ws)) => {
            let mut why = Vec::new();
            for w in ws.iter() {
                why.push((w, clash(v, w, depth + 1)?));
            }
            // 같은 종류의 갈래가 하나뿐이면 그 안쪽 이유가 더 도움이 된다
            let kind = kind_of(rv);
            let mut near = why.iter().filter(|(w, _)| match (rv, w.resolved()) {
                (_, Some(Type::Lit(_))) => false,
                // 레코드는 리터럴 필드(kind 등)로 갈래를 고른다
                (Type::Record(a), Some(Type::Record(b))) => b.fields.iter().all(|f| {
                    !matches!(f.ty, Type::Lit(_))
                        || a.field(&f.name).is_some_and(|x| clash(&x.ty, &f.ty, depth + 1).is_none())
                }),
                (_, w) => w.and_then(kind_of) == kind,
            });
            match (near.next(), near.next()) {
                (Some((_, m)), None) => Some(m.clone()),
                _ => plain(),
            }
        }
        (Type::Lit(a), Type::Lit(b)) => (a != b).then(plain).flatten(),
        (Type::ListOf(a), Type::ListOf(b)) => clash(a, b, depth + 1).map(|m| format!("리스트 원소: {m}")),
        (Type::Record(a), Type::Record(b)) => b.fields.iter().find_map(|f| match a.field(f.name.as_str()) {
            Some(x) => clash(&x.ty, &f.ty, depth + 1).map(|m| format!("필드 '{}': {m}", f.name)),
            None if a.exact => {
                // 리터럴에 있는 낯선 필드가 빠진 필드와 닮았으면 오타다 (선택 필드라도)
                let extra = a.fields.iter().map(|x| x.name.as_str()).filter(|n| b.field(n).is_none());
                match nearest(&f.name, extra) {
                    Some(n) => Some(format!("필드 '{n}' — '{}'을(를) 쓰려던 것 아닌가요?", f.name)),
                    None if !f.optional => Some(format!("필드 '{}'({}) 없음", f.name, f.ty)),
                    None => None,
                }
            }
            None => None,
        }),
        (Type::Record(a), Type::MapOf(k, x)) => {
            if clash(&prim(Prim::Str), k, depth + 1).is_some() && !a.fields.is_empty() {
                return plain();
            }
            a.fields.iter().find_map(|f| clash(&f.ty, x, depth + 1).map(|m| format!("키 {:?}: {m}", f.name.as_str())))
        }
        (Type::MapOf(k, x), Type::MapOf(k2, x2)) => {
            (clash(k, k2, depth + 1).is_some() || clash(x, x2, depth + 1).is_some()).then(plain).flatten()
        }
        (a, b) => match (kind_of(a), kind_of(b)) {
            // 정수는 실수 자리에 올 수 있다
            (Some(Prim::Int), Some(Prim::Float)) => None,
            (Some(a), Some(b)) if a != b => plain(),
            _ => None,
        },
    }
}

/// 패턴이 t의 모든 값을 받는가 (guard는 호출자가 거른다).
fn covers(p: &Pattern, t: &Type, lower: &mut dyn FnMut(&TypeExpr) -> Type) -> bool {
    if p.is_catch_all() {
        return true;
    }
    let Some(t) = t.resolved() else { return false };
    if let Type::Union(ts) = t {
        return ts.iter().all(|t| covers(p, t, lower));
    }
    match &p.kind {
        PatternKind::Wild | PatternKind::Bind(_) => true,
        PatternKind::Lit(l) => match t {
            Type::Lit(m) => l == m,
            Type::Prim(Prim::Nil) => *l == Literal::Nil,
            _ => false,
        },
        PatternKind::Typed(_, want) => within(t, &lower(want)),
        PatternKind::List { items, rest } => items.is_empty() && rest.is_some() && kind_of(t) == Some(Prim::List),
        PatternKind::Map { entries, .. } => {
            kind_of(t) == Some(Prim::Map)
                && entries.iter().all(|(k, p)| match t {
                    Type::Record(r) => r.field(&k.as_str()).is_some_and(|f| !f.optional && covers(p, &f.ty, lower)),
                    _ => false,
                })
        }
        PatternKind::Or(ps) => ps.iter().any(|p| covers(p, t, lower)),
    }
}

/// t의 모든 값이 want에 들어가는가 (확실할 때만 true).
fn within(t: &Type, want: &Type) -> bool {
    if want.is_any() || t.same(want) {
        return true;
    }
    let (Some(a), Some(b)) = (t.resolved(), want.resolved()) else { return false };
    match (a, b) {
        (Type::Union(ts), _) => ts.iter().all(|t| within(t, want)),
        (_, Type::Union(ws)) => ws.iter().any(|w| within(t, w)),
        (_, Type::Prim(p)) => kind_of(a).is_some_and(|k| k == *p || (k == Prim::Int && *p == Prim::Float)),
        _ => a.same(b),
    }
}

/// 이 블록을 지나면 반드시 함수를 떠나는가 (return·throw·exit·끝없는 반복).
fn leaves(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|s| match &s.kind {
        StmtKind::Return(_) | StmtKind::Throw(_) => true,
        StmtKind::If { then, else_: Some(e), .. } => leaves(&then.stmts) && leaves(&e.stmts),
        StmtKind::Block(b) | StmtKind::Parallel(b) => leaves(&b.stmts),
        StmtKind::Try { body, catch, finally } => {
            finally.as_ref().is_some_and(|b| leaves(&b.stmts))
                || (leaves(&body.stmts) && catch.as_ref().is_none_or(|(_, b)| leaves(&b.stmts)))
        }
        StmtKind::While { cond, body } => matches!(cond.kind, ExprKind::Bool(true)) && !breaks(&body.stmts),
        StmtKind::Expr(e) => match &e.kind {
            ExprKind::Match { arms, .. } => arms.iter().all(|a| leaves(&a.body.stmts)),
            ExprKind::Call { callee, .. } => matches!(&callee.kind, ExprKind::Ident(n) if n == "exit"),
            _ => false,
        },
        _ => false,
    })
}

/// 이 반복 본문에 (안쪽 반복이 아닌) break가 있는가.
fn breaks(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|s| match &s.kind {
        StmtKind::Break => true,
        StmtKind::If { then, else_, .. } => breaks(&then.stmts) || else_.as_ref().is_some_and(|b| breaks(&b.stmts)),
        StmtKind::Block(b) | StmtKind::Parallel(b) => breaks(&b.stmts),
        StmtKind::Try { body, catch, finally } => {
            breaks(&body.stmts)
                || catch.as_ref().is_some_and(|(_, b)| breaks(&b.stmts))
                || finally.as_ref().is_some_and(|b| breaks(&b.stmts))
        }
        StmtKind::Expr(Expr { kind: ExprKind::Match { arms, .. }, .. }) => arms.iter().any(|a| breaks(&a.body.stmts)),
        _ => false,
    })
}

/// 결과 타입이 정해진 내장 함수.
fn builtin_ret(name: &str) -> Type {
    let list = |p| Type::ListOf(Arc::new(prim(p)));
    match name {
        "len" | "int" | "ord" | "idiv" | "floor" | "ceil" | "round" | "now_ms" | "random_int" | "file_size" => {
            prim(Prim::Int)
        }
        "float" | "sqrt" | "sin" | "cos" | "tan" | "log" | "log10" | "exp" | "pi" | "e" | "random" => prim(Prim::Float),
        "str" | "type" | "upper" | "lower" | "trim" | "trim_start" | "trim_end" | "replace" | "join" | "chr"
        | "repeat" | "format" | "read_file" | "json_stringify" | "format_time" | "regex_replace" | "env_cwd"
        | "path_join" | "path_basename" | "path_dirname" | "path_ext" | "path_abs" | "csv_stringify"
        | "bytes_to_str" | "bytes_to_hex" => prim(Prim::Str),
        "bool" | "has" | "contains" | "starts_with" | "ends_with" | "file_exists" | "is_dir" | "regex_match" => {
            prim(Prim::Bool)
        }
        "split" | "list_dir" | "args" | "regex_find_all" => list(Prim::Str),
        "range" => list(Prim::Int),
        "keys" | "values" | "sort" | "sort_by" | "map" | "filter" | "push" | "enumerate" | "zip" | "flat"
        | "unique" | "union" | "intersect" | "difference" | "parallel_map" | "csv_parse" => prim(Prim::List),
        "merge" | "proc_run" | "http_get" | "http_post" | "http_request" => prim(Prim::Map),
        "bytes_from_str" | "bytes_from_hex" | "file_read_bytes" | "tcp_read_bytes" => prim(Prim::Bytes),
        "print" => NIL,
        _ => ANY,
    }
}

impl Checker {
    fn err(&mut self, msg: impl Into<String>, span: Span) {
        self.errors.push(TypeError { message: msg.into(), span });
    }

    fn collect_types(&mut self, stmts: &[Stmt]) {
        for s in stmts {
            if let StmtKind::TypeDecl { name, doc, .. } = &s.kind {
                self.types.insert(name.clone(), TypeDef::new(name, doc.clone()));
            }
        }
        for s in stmts {
            if let StmtKind::TypeDecl { name, ty, .. } = &s.kind {
                let t = self.lower(ty);
                if let Some(d) = self.types.get(name) {
                    d.define(t);
                }
            }
        }
    }

    fn lower(&self, t: &TypeExpr) -> Type {
        types::lower(t, &mut |n| match &n.kind {
            TypeKind::Name(n) => self.types.get(n).cloned(),
            _ => None,
        })
    }

    fn ann(&self, t: Option<&TypeExpr>) -> Type {
        t.map_or(ANY, |t| self.lower(t))
    }

    fn sig(&self, f: &ExprKind) -> Option<Rc<Sig>> {
        let ExprKind::Function(f) = f else { return None };
        let Function { params, param_types, ret_type, .. } = &**f;
        let params = params.iter().zip(param_types).map(|(n, t)| (n.clone(), self.ann(t.as_ref()))).collect();
        Some(Rc::new(Sig { params, ret: self.ann(ret_type.as_ref()) }))
    }

    /// 최상위 함수 시그니처를 먼저 수집 (전방 참조 허용).
    fn collect_functions(&mut self, stmts: &[Stmt]) {
        for s in stmts {
            if let StmtKind::Let { name, value, .. } = &s.kind {
                if matches!(value.kind, ExprKind::Function(_)) {
                    self.define_fn(name, &value.kind);
                }
            }
        }
    }

    fn define_fn(&mut self, name: &str, f: &ExprKind) {
        let sig = if self.assigned.contains(name) { None } else { self.sig(f) };
        self.set(name, Var { ty: prim(Prim::Fn), declared: false, sig });
    }

    fn set(&mut self, name: &str, v: Var) {
        if let Some(s) = self.scopes.last_mut() {
            s.insert(name.to_string(), v);
        }
    }

    /// 추론한 타입으로 변수를 정의한다. 다시 대입되는 변수는 알 수 없는 것으로 둔다.
    fn define(&mut self, name: &str, ty: Type) {
        let ty = if self.assigned.contains(name) { ANY } else { widen(ty) };
        self.set(name, Var { ty, declared: false, sig: None });
    }

    fn lookup(&self, name: &str) -> Option<&Var> {
        self.scopes.iter().rev().find_map(|s| s.get(name))
    }

    fn scoped<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.scopes.push(HashMap::new());
        let r = f(self);
        self.scopes.pop();
        r
    }

    fn block(&mut self, b: &Block) {
        self.scoped(|c| c.stmts(&b.stmts));
    }

    fn stmts(&mut self, stmts: &[Stmt]) {
        stmts.iter().for_each(|s| self.stmt(s));
    }

    fn stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Let { name, ty, value } => {
                if matches!(value.kind, ExprKind::Function(_)) && ty.is_none() {
                    self.define_fn(name, &value.kind);
                    self.infer(value);
                    return;
                }
                let got = self.infer(value);
                match ty {
                    Some(t) => {
                        let want = self.lower(t);
                        if let Some(m) = clash(&got, &want, 0) {
                            self.err(format!("타입 불일치: '{name}' — {m}"), stmt.span);
                        }
                        self.set(name, Var { ty: want, declared: true, sig: None });
                    }
                    None => self.define(name, got),
                }
            }
            StmtKind::LetUnpack { names, rest, value } => {
                let elem = match self.infer(value).resolved() {
                    Some(Type::ListOf(t)) => (**t).clone(),
                    _ => ANY,
                };
                names.iter().for_each(|n| self.define(n, elem.clone()));
                rest.iter().for_each(|n| self.define(n, prim(Prim::List)));
            }
            StmtKind::LetFields { fields, rest, value } => {
                let t = self.infer(value);
                for (k, n) in fields {
                    let ft = self.field(&t, &k.as_str(), stmt.span);
                    self.define(n, ft);
                }
                rest.iter().for_each(|n| self.define(n, prim(Prim::Map)));
            }
            StmtKind::TypeDecl { .. } | StmtKind::Break | StmtKind::Continue => {}
            StmtKind::Expr(e) | StmtKind::Throw(e) => {
                self.infer(e);
            }
            StmtKind::Return(opt) => {
                let got = opt.as_ref().map_or(NIL, |e| self.infer(e));
                let want = self.rets.last().cloned().unwrap_or(ANY);
                if let Some(m) = clash(&got, &want, 0) {
                    self.err(format!("반환 타입 불일치: {m}"), stmt.span);
                }
            }
            StmtKind::If { cond, then, else_ } => {
                self.infer(cond);
                self.block(then);
                else_.iter().for_each(|b| self.block(b));
            }
            StmtKind::While { cond, body } => {
                self.infer(cond);
                self.block(body);
            }
            StmtKind::For { vars, iter, body } => {
                let elem = match (self.infer(iter).resolved(), vars.len()) {
                    (Some(Type::ListOf(t)), 1) => (**t).clone(),
                    (Some(Type::MapOf(k, _)), 1) => (**k).clone(),
                    _ => ANY,
                };
                self.scoped(|c| {
                    vars.iter().for_each(|v| c.define(v, elem.clone()));
                    c.stmts(&body.stmts);
                });
            }
            // parallel 블록의 변수는 블록 뒤에서도 보인다
            StmtKind::Parallel(b) => self.stmts(&b.stmts),
            StmtKind::Block(b) => self.block(b),
            StmtKind::Try { body, catch, finally } => {
                self.block(body);
                if let Some((var, handler)) = catch {
                    self.scoped(|c| {
                        var.iter().for_each(|v| c.define(v, ANY));
                        c.stmts(&handler.stmts);
                    });
                }
                finally.iter().for_each(|b| self.block(b));
            }
        }
    }

    /// 값을 내는 블록(if 식·match 갈래)의 타입: 마지막 식의 타입. 떠나는 블록은 None.
    fn block_type(&mut self, b: &Block) -> Option<Type> {
        self.scoped(|c| {
            let Some((last, init)) = b.stmts.split_last() else { return Some(NIL) };
            c.stmts(init);
            match &last.kind {
                StmtKind::Expr(e) => Some(c.infer(e)),
                _ => {
                    c.stmt(last);
                    (!leaves(std::slice::from_ref(last)) && !matches!(last.kind, StmtKind::Break | StmtKind::Continue))
                        .then_some(ANY)
                }
            }
        })
    }

    /// 타입 t의 값에서 필드 name을 읽은 결과. 선언에 없는 필드면 보고한다.
    fn field(&mut self, t: &Type, name: &str, span: Span) -> Type {
        let missing = |recs: &[&Arc<Record>]| {
            let mut have: Vec<&str> = Vec::new();
            for f in recs.iter().flat_map(|r| &r.fields) {
                if !have.contains(&f.name.as_str()) {
                    have.push(&f.name);
                }
            }
            match nearest(name, have.iter().copied()) {
                Some(n) => format!("'{n}'을(를) 쓰려던 것 아닌가요?"),
                None => format!("있는 필드: {}", have.join(", ")),
            }
        };
        match t.resolved() {
            Some(Type::Record(r)) => match r.field(name) {
                Some(f) => f.ty.clone(),
                None => {
                    let what = if r.exact { "맵".to_string() } else { t.to_string() };
                    self.err(format!("{what}에 '{name}' 필드가 없습니다 — {}", missing(&[r])), span);
                    ANY
                }
            },
            Some(Type::MapOf(_, v)) => (**v).clone(),
            // 합집합: 어느 갈래에도 없을 때만 보고한다
            Some(Type::Union(ts)) => {
                let recs: Vec<&Arc<Record>> = ts
                    .iter()
                    .filter_map(|t| if let Some(Type::Record(r)) = t.resolved() { Some(r) } else { None })
                    .collect();
                let others = ts.iter().any(|t| !matches!(t.resolved(), Some(Type::Record(_) | Type::Prim(Prim::Nil))));
                let found: Vec<Type> = recs.iter().filter_map(|r| r.field(name)).map(|f| f.ty.clone()).collect();
                if others || recs.is_empty() {
                    return ANY;
                }
                if found.is_empty() {
                    self.err(format!("{t}에 '{name}' 필드가 없습니다 — {}", missing(&recs)), span);
                    return ANY;
                }
                types::union(found)
            }
            _ => ANY,
        }
    }

    /// 패턴에 맞은 값의 타입으로 변수들을 정의한다.
    fn bind(&mut self, p: &Pattern, t: &Type) {
        match &p.kind {
            PatternKind::Wild | PatternKind::Lit(_) | PatternKind::Typed(None, _) | PatternKind::Or(_) => {}
            PatternKind::Bind(n) => self.define(n, t.clone()),
            PatternKind::Typed(Some(n), ty) => {
                let ty = self.lower(ty);
                self.define(n, ty);
            }
            PatternKind::List { items, rest } => {
                let elem = match t.resolved() {
                    Some(Type::ListOf(e)) => (**e).clone(),
                    _ => ANY,
                };
                items.iter().for_each(|x| self.bind(x, &elem));
                rest.iter().flatten().for_each(|n| self.define(n, prim(Prim::List)));
            }
            PatternKind::Map { entries, rest } => {
                // 이 패턴에 맞을 수 있는 갈래만 남긴다 (kind 같은 리터럴 필드로 가른다)
                let all: Vec<Type> = match t.resolved() {
                    Some(Type::Union(ts)) => ts.to_vec(),
                    _ => vec![t.clone()],
                };
                let possible: Vec<Type> = all.into_iter().filter(|t| self.may_match(p, t)).collect();
                for (k, sub) in entries {
                    let k = k.as_str();
                    let found: Vec<Type> = possible
                        .iter()
                        .map(|t| match t.resolved() {
                            Some(Type::Record(r)) => r.field(&k).map_or(ANY, |f| f.ty.clone()),
                            Some(Type::MapOf(_, v)) => (**v).clone(),
                            _ => ANY,
                        })
                        .collect();
                    let ft = if found.is_empty() { ANY } else { types::union(found) };
                    self.bind(sub, &ft);
                }
                rest.iter().for_each(|n| self.define(n, prim(Prim::Map)));
            }
        }
    }

    /// 타입 t의 값이 패턴에 맞을 가능성이 있는가.
    fn may_match(&self, p: &Pattern, t: &Type) -> bool {
        match &p.kind {
            PatternKind::Wild | PatternKind::Bind(_) => true,
            PatternKind::Lit(l) => clash(&Type::Lit(l.clone()), t, 0).is_none(),
            PatternKind::Typed(_, w) => clash(t, &self.lower(w), 0).is_none(),
            PatternKind::Or(ps) => ps.iter().any(|p| self.may_match(p, t)),
            PatternKind::List { .. } => clash(t, &prim(Prim::List), 0).is_none(),
            PatternKind::Map { entries, .. } => match t.resolved() {
                Some(Type::Record(r)) => entries.iter().all(|(k, p)| match r.field(&k.as_str()) {
                    Some(f) => self.may_match(p, &f.ty),
                    // 선언한 레코드는 다른 키가 더 있을 수 있지만, 패턴이 그것을 노렸다고 보지 않는다
                    None => false,
                }),
                Some(Type::Union(ts)) => ts.iter().any(|t| self.may_match(p, t)),
                _ => clash(t, &prim(Prim::Map), 0).is_none(),
            },
        }
    }

    fn match_type(&mut self, subject: &Expr, arms: &[MatchArm], span: Span) -> Type {
        let t = self.infer(subject);
        let mut out = Vec::new();
        for a in arms {
            if !self.may_match(&a.pattern, &t) {
                self.err(format!("이 패턴은 {t}에 맞을 수 없습니다"), a.pattern.span);
            }
            let r = self.scoped(|c| {
                c.bind(&a.pattern, &t);
                if let Some(g) = &a.guard {
                    c.infer(g);
                }
                c.block_type(&a.body)
            });
            out.extend(r);
        }
        // 유한한 타입을 가르는 match는 모든 경우를 다뤄야 한다
        let variants: Vec<Type> = match t.resolved() {
            Some(Type::Union(ts)) => ts.to_vec(),
            Some(Type::Prim(Prim::Bool)) => {
                vec![Type::Lit(Literal::Bool(true)), Type::Lit(Literal::Bool(false))]
            }
            _ => Vec::new(),
        };
        let mut variants: Vec<Type> = variants
            .into_iter()
            .flat_map(|v| match v.resolved() {
                Some(Type::Prim(Prim::Bool)) => {
                    vec![Type::Lit(Literal::Bool(true)), Type::Lit(Literal::Bool(false))]
                }
                Some(Type::Union(ts)) => ts.to_vec(),
                _ => vec![v],
            })
            .collect();
        variants.retain(|v| !arms.iter().any(|a| a.guard.is_none() && covers(&a.pattern, v, &mut |t| self.lower(t))));
        // 리터럴·레코드·이름으로 갈라지는 타입만 (int·str 같은 열린 타입은 `_`가 관례라 보고하지 않는다)
        if !variants.is_empty() && !variants.iter().any(Type::is_any) {
            let names: Vec<String> = variants.iter().map(|v| v.to_string()).collect();
            self.err(format!("match가 모든 경우를 다루지 않습니다 — 빠진 갈래: {}", names.join(", ")), span);
        }
        if out.is_empty() {
            ANY
        } else {
            types::union(out.into_iter().map(widen).collect())
        }
    }

    fn function(&mut self, f: &Function, span: Span) {
        let Function { params, param_types, param_defaults, ret_type, rest, body, .. } = f;
        let types: Vec<Type> = param_types.iter().map(|t| self.ann(t.as_ref())).collect();
        self.scoped(|c| {
            for (i, d) in param_defaults.iter().enumerate() {
                let Some(d) = d else { continue };
                let got = c.infer(d);
                if let Some(m) = types.get(i).and_then(|t| clash(&got, t, 0)) {
                    c.err(format!("기본값 타입 불일치: '{}' — {m}", params[i]), d.span);
                }
            }
            for (i, p) in params.iter().enumerate() {
                let ty = types.get(i).cloned().unwrap_or(ANY);
                let declared = param_types.get(i).is_some_and(Option::is_some);
                c.set(p, Var { ty, declared, sig: None });
            }
            if let Some((n, t)) = rest {
                let ty = t.as_ref().map_or(prim(Prim::List), |t| c.lower(t));
                c.set(n, Var { ty, declared: false, sig: None });
            }
            let ret = c.ann(ret_type.as_ref());
            c.rets.push(ret.clone());
            c.stmts(&body.stmts);
            c.rets.pop();
            if clash(&NIL, &ret, 0).is_some() && !leaves(&body.stmts) {
                c.err(format!("반환 타입 불일치: {ret} 기대, 끝까지 return이 없으면 nil이 반환됨"), span);
            }
        });
    }

    fn args(&mut self, sig: Option<&Sig>, who: &str, args: &[Expr]) {
        let mut positional = true;
        for (i, a) in args.iter().enumerate() {
            let (param, value) = match &a.kind {
                ExprKind::Spread(e) => {
                    positional = false;
                    (None, &**e)
                }
                ExprKind::NamedArg { name, value } => {
                    (sig.and_then(|s| s.params.iter().find(|(n, _)| n == name)), &**value)
                }
                _ => (sig.and_then(|s| s.params.get(i)).filter(|_| positional), a),
            };
            let got = self.infer(value);
            if let Some((name, want)) = param {
                if let Some(m) = clash(&got, want, 0) {
                    self.err(format!("'{who}' 인자 {} ({name}): {m}", i + 1), value.span);
                }
            }
        }
    }

    fn assign(&mut self, target: &Expr, got: &Type, span: Span) {
        match &target.kind {
            ExprKind::Ident(n) => {
                let want = self.lookup(n).filter(|v| v.declared).map(|v| v.ty.clone());
                if let Some(m) = want.and_then(|w| clash(got, &w, 0)) {
                    self.err(format!("타입 불일치: '{n}' — {m}"), span);
                }
            }
            ExprKind::Field { target: obj, name } => {
                let t = self.infer(obj);
                let want = self.field(&t, name, span);
                if let Some(m) = clash(got, &want, 0) {
                    self.err(format!("타입 불일치: '{name}' 필드 — {m}"), span);
                }
            }
            _ => {
                self.infer(target);
            }
        }
    }

    /// 식의 정적 타입 (알 수 없으면 any). 안쪽 식도 함께 검사한다.
    fn infer(&mut self, expr: &Expr) -> Type {
        match &expr.kind {
            ExprKind::Int(n) => Type::Lit(Literal::Int(*n)),
            ExprKind::Float(x) => Type::Lit(Literal::Float(*x)),
            ExprKind::Bool(b) => Type::Lit(Literal::Bool(*b)),
            ExprKind::Str(s) => Type::Lit(Literal::Str(s.clone())),
            ExprKind::Nil => NIL,
            ExprKind::List(items) => {
                let mut ts = Vec::new();
                for it in items {
                    let t = self.infer(it);
                    ts.push(if matches!(it.kind, ExprKind::Spread(_)) { ANY } else { t });
                }
                // 원소 하나라도 타입이 갈리면 "모두 맞지 않을 때만 충돌"이 되도록 합집합으로 둔다
                match ts.is_empty() {
                    true => prim(Prim::List),
                    false => Type::ListOf(Arc::new(types::union(ts))),
                }
            }
            ExprKind::Map(entries) => {
                let mut fields = Vec::new();
                let mut known = true;
                for (k, v) in entries {
                    if let MapKey::Computed(k) = k {
                        self.infer(k);
                    }
                    let ty = self.infer(v);
                    match k {
                        MapKey::Str(s) | MapKey::Ident(s) => {
                            fields.retain(|f: &Field| f.name.as_str() != s);
                            let name = Arc::new(StrObj::new(s.clone()));
                            fields.push(Field { name, optional: false, ty, doc: None });
                        }
                        _ => known = false,
                    }
                }
                if known {
                    Type::Record(Arc::new(Record { fields, exact: true }))
                } else {
                    prim(Prim::Map)
                }
            }
            ExprKind::Ident(name) => self.lookup(name).map_or(ANY, |v| v.ty.clone()),
            ExprKind::Unary { op, expr: inner } => {
                let t = widen(self.infer(inner));
                match (op, &t) {
                    (UnaryOp::Not, _) => prim(Prim::Bool),
                    (UnaryOp::Neg, Type::Prim(Prim::Int | Prim::Float)) => t,
                    _ => ANY,
                }
            }
            ExprKind::Binary { op, left, right } => {
                let (l, r) = if *op == BinaryOp::Coalesce {
                    (self.infer_soft(left), self.infer(right))
                } else {
                    (self.infer(left), self.infer(right))
                };
                binary_type(*op, widen(l), widen(r))
            }
            ExprKind::Assign { target, value } => {
                let got = self.infer(value);
                self.assign(target, &got, expr.span);
                got
            }
            ExprKind::CompoundAssign { op, target, value } => {
                let r = widen(self.infer(value));
                let l = match &target.kind {
                    ExprKind::Ident(n) => self.lookup(n).map_or(ANY, |v| v.ty.clone()),
                    _ => ANY,
                };
                let got = binary_type(*op, l, r);
                self.assign(target, &got, expr.span);
                ANY
            }
            ExprKind::FString(parts) => {
                for p in parts {
                    if let FStringPart::Expr(e, _) = p {
                        self.infer(e);
                    }
                }
                prim(Prim::Str)
            }
            ExprKind::IfExpr { cond, then, else_ } => {
                self.infer(cond);
                let ts: Vec<Type> = [then, else_].into_iter().filter_map(|b| self.block_type(b)).map(widen).collect();
                if ts.is_empty() {
                    ANY
                } else {
                    types::union(ts)
                }
            }
            ExprKind::Match { subject, arms } => self.match_type(subject, arms, expr.span),
            ExprKind::Slice { target, start, end } => {
                let t = widen(self.infer(target));
                [start, end].into_iter().flatten().for_each(|e| {
                    self.infer(e);
                });
                match t.resolved() {
                    Some(Type::ListOf(_) | Type::Prim(Prim::List | Prim::Str | Prim::Bytes)) => t,
                    _ => ANY,
                }
            }
            ExprKind::Call { callee, args } => match &callee.kind {
                ExprKind::Ident(name) => {
                    let var = self.lookup(name).cloned();
                    let sig = var.as_ref().and_then(|v| v.sig.clone());
                    self.args(sig.as_deref(), name, args);
                    match (sig, var) {
                        (Some(s), _) => s.ret.clone(),
                        (None, Some(_)) => ANY,
                        (None, None) => builtin_ret(name),
                    }
                }
                // x.f(..): 맵의 필드 f 또는 내장 함수 — 내장 함수 이름이면 필드 검사를 하지 않는다
                ExprKind::Field { target, name } | ExprKind::OptField { target, name } => {
                    let t = self.infer(target);
                    self.args(None, name, args);
                    let has_field = matches!(t.resolved(), Some(Type::Record(r)) if r.field(name).is_some());
                    if crate::stdlib::builtin_index(name).is_some() {
                        if has_field || matches!(callee.kind, ExprKind::OptField { .. }) || t.is_any() {
                            ANY
                        } else {
                            builtin_ret(name)
                        }
                    } else {
                        self.field(&t, name, callee.span);
                        ANY
                    }
                }
                _ => {
                    self.infer(callee);
                    self.args(None, "", args);
                    ANY
                }
            },
            ExprKind::Index { target, index } => {
                let t = self.infer(target);
                let i = self.infer(index);
                match (t.resolved(), i) {
                    (Some(Type::ListOf(e)), _) => (**e).clone(),
                    (Some(Type::MapOf(_, v)), _) => (**v).clone(),
                    (Some(Type::Record(_)), Type::Lit(Literal::Str(k))) => self.field(&t, &k, expr.span),
                    (Some(Type::Prim(Prim::Str)), _) => prim(Prim::Str),
                    _ => ANY,
                }
            }
            ExprKind::OptIndex { target, index } => {
                self.infer(target);
                self.infer(index);
                ANY
            }
            ExprKind::Field { target, name } => {
                let t = self.infer(target);
                self.field(&t, name, expr.span)
            }
            ExprKind::OptField { .. } => self.infer_soft(expr),
            ExprKind::Spread(e) => self.infer(e),
            ExprKind::NamedArg { value, .. } => self.infer(value),
            ExprKind::Function(f) => {
                self.function(f, expr.span);
                prim(Prim::Fn)
            }
            // 값이 필요한 곳에서 저절로 기다리므로 결과 타입으로 본다
            ExprKind::Spawn(inner) => self.infer(inner),
        }
    }

    /// `??`의 왼쪽과 `?.`: 없는 키가 에러가 아니라 nil이 되는 읽기. 선언에 아예 없는 필드는 여전히 보고한다.
    fn infer_soft(&mut self, e: &Expr) -> Type {
        let (target, name) = match &e.kind {
            ExprKind::Field { target, name } | ExprKind::OptField { target, name } => (target, name),
            ExprKind::Index { target, index } | ExprKind::OptIndex { target, index } => {
                self.infer(target);
                self.infer(index);
                return ANY;
            }
            _ => return self.infer(e),
        };
        let t = self.infer(target);
        // 리터럴 맵에서 추론한 타입이면 "없을 수 있다"고 쓴 것이므로 넘어간다
        if matches!(t.resolved(), Some(Type::Record(r)) if r.exact) {
            return ANY;
        }
        types::union(vec![self.field(&t, name, e.span), NIL])
    }
}

fn binary_type(op: BinaryOp, l: Type, r: Type) -> Type {
    use BinaryOp::*;
    let p = |t: &Type| if let Type::Prim(p) = t { Some(*p) } else { None };
    match op {
        Eq | Ne | Lt | Le | Gt | Ge | In | NotIn => prim(Prim::Bool),
        // and/or는 피연산자 중 하나를 돌려준다
        And | Or => types::union(vec![l, r]),
        Coalesce => {
            let left = match &l {
                Type::Union(ts) => {
                    let ts: Vec<Type> = ts.iter().filter(|t| !matches!(t, Type::Prim(Prim::Nil))).cloned().collect();
                    if ts.is_empty() {
                        NIL
                    } else {
                        types::union(ts)
                    }
                }
                _ => l.clone(),
            };
            types::union(vec![left, r])
        }
        Add | Sub | Mul | Div | Mod => match (p(&l), p(&r)) {
            (Some(Prim::Int), Some(Prim::Int)) if op != Div => prim(Prim::Int),
            (Some(Prim::Int | Prim::Float), Some(Prim::Int | Prim::Float)) => prim(Prim::Float),
            (Some(Prim::Str), Some(Prim::Str)) if op == Add => prim(Prim::Str),
            _ if op == Add && kind_of(&l) == Some(Prim::List) && kind_of(&r) == Some(Prim::List) => prim(Prim::List),
            _ => ANY,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    fn errs(src: &str) -> Vec<TypeError> {
        let toks = Lexer::new(src).tokenize().expect("lex");
        let prog = Parser::new(toks).parse().expect("parse");
        check(&prog)
    }

    #[test]
    fn typed_let_mismatch() {
        assert_eq!(errs("let x: int = \"s\"").len(), 1);
        assert!(errs("let x: int = 42").is_empty());
        assert!(errs("let x: str = \"ok\"").is_empty());
    }

    #[test]
    fn any_and_untyped_pass() {
        assert!(errs("let x: any = \"s\"").is_empty());
        assert!(errs("let x = \"s\"").is_empty());
        assert!(errs("let x = 1\nlet y: int = x").is_empty());
    }

    #[test]
    fn call_arg_mismatch() {
        assert_eq!(errs("fn f(a: int) { return a }\nf(\"s\")").len(), 1);
        assert!(errs("fn f(a: int) { return a }\nf(3)").is_empty());
        // 미지 타입 인자는 통과 (gradual)
        assert!(errs("fn f(a: int) { return a }\nlet xs = [1]\nf(xs[0])").is_empty());
    }

    #[test]
    fn return_mismatch() {
        assert_eq!(errs("fn g() -> int { return \"s\" }").len(), 1);
        assert!(errs("fn g() -> int { return 5 }").is_empty());
        assert!(errs("fn g() -> str { return \"ok\" }").is_empty());
    }

    #[test]
    fn no_false_positive_dynamic() {
        // 동적 흐름은 충돌 보고 안 함
        let src = "let xs = [1, \"two\"]\nfn f(n: int) { return n }\nlet y: int = xs[0]";
        assert!(errs(src).is_empty());
    }
}
