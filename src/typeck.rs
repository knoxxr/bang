// Bang — 정적 타입 검사 (gradual)
//
// 타입 힌트를 실행 전에 검사한다 (`bang check`). 동적 언어이므로 **확실한 충돌만** 보고하고,
// 알 수 없는 타입(any)은 통과시켜 거짓 양성을 피한다.
//
// 검사 항목 (Phase 25, 구조 타입은 Phase 68, 모듈은 Phase 74):
//   1) 타입된 let·대입·인자·기본값·반환값에 맞을 수 없는 값
//   2) 선언한 레코드 타입에 없는 필드 읽기 (`user.nmae`)
//   3) 반환 타입이 있는데 끝까지 흘러가 nil을 돌려줄 수 있는 함수
//   4) 합집합 타입을 가르는 match에서 빠진 갈래
//   5) import한 모듈에 없는 이름, 모듈 함수에 맞지 않는 인자, 없는 모듈
//
// 같은 일을 하면서 이름마다 정의·타입을 적어 두면(`Index`) 편집기의 이동·자동 완성·이름 바꾸기가 된다 (lsp.rs).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use crate::ast::*;
use crate::ast_walk::{walk, Node};
use crate::lexer::token::{Span, Token, TokenKind};
use crate::resolver::Arity;
use crate::types::{self, nearest, Field, Record, Type, TypeDef, ANY, NIL};
use crate::value::StrObj;

#[derive(Debug, Clone)]
pub struct TypeError {
    pub message: String,
    pub span: Span,
}

pub struct Param {
    pub name: String,
    pub ty: Type,
    /// 표기가 있는가
    pub declared: bool,
    pub optional: bool,
    pub doc: Option<String>,
    pub at: Span,
}

/// 이름이 알려진 함수의 시그니처.
pub struct Sig {
    pub params: Vec<Param>,
    pub rest: Option<Param>,
    pub ret: Type,
    pub doc: Option<String>,
    /// 내장 함수 — 생략할 수 있는 인자에 nil을 주면 생략한 것과 같다
    pub builtin: bool,
}

impl Sig {
    /// `이름(a: int, b?, ...rest) -> str`
    pub fn show(&self, name: &str) -> String {
        let one = |p: &Param| {
            let ty = if p.declared { format!(": {}", p.ty) } else { String::new() };
            format!("{}{}{ty}", p.name, if p.optional { "?" } else { "" })
        };
        let rest = self.rest.iter().map(|p| format!("...{}", one(p)));
        let params: Vec<String> = self.params.iter().map(one).chain(rest).collect();
        let ret = if self.ret.is_any() { String::new() } else { format!(" -> {}", self.ret) };
        format!("{name}({}){ret}", params.join(", "))
    }

    fn arity(&self) -> Arity {
        let names = self.params.iter().chain(&self.rest).map(|p| p.name.clone()).collect::<Vec<_>>();
        let min = self.params.iter().take_while(|p| !p.optional).count();
        Arity { min, max: self.rest.is_none().then_some(self.params.len()), names: Some(names.into()) }
    }
}

/// 값이 정확히 무엇인지 아는 이름.
#[derive(Clone)]
pub enum Known {
    Fn(Rc<Sig>),
    Module(Rc<Module>),
}

#[derive(Clone)]
pub struct Var {
    pub ty: Type,
    /// 표기된 타입인가 (대입도 검사한다)
    pub declared: bool,
    pub known: Option<Known>,
    pub role: Role,
    /// 이름이 적힌 자리
    pub at: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Var,
    Param,
    Type,
    Field,
}

/// import로 가져온 모듈에서 실행하지 않고 알 수 있는 것.
pub struct Module {
    /// 표준 모듈이면 `std/이름`, 아니면 파일 경로
    pub path: String,
    /// 선언 순서
    pub exports: Vec<(String, Var)>,
    /// 파일 첫머리의 설명
    pub doc: Option<String>,
    pub types: HashMap<String, Arc<TypeDef>>,
    /// 읽지 못한 부분이 있다 — 없는 이름을 보고하지 않는다
    partial: bool,
}

impl Module {
    pub fn get(&self, name: &str) -> Option<&Var> {
        self.exports.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }
}

/// 검사하며 읽은 모듈들. 한 번 읽은 모듈은 다시 읽지 않는다.
#[derive(Default)]
pub struct Modules {
    /// 아직 저장하지 않은 내용 (편집기)
    pub unsaved: HashMap<PathBuf, String>,
    /// None = 읽는 중 (서로 import)
    loaded: RefCell<HashMap<String, Option<Rc<Module>>>>,
}

impl Modules {
    /// 파일이 바뀌었을 수 있다 — 표준 모듈만 남기고 잊는다.
    pub fn forget(&self) {
        self.loaded.borrow_mut().retain(|k, v| k.starts_with("std/") && v.is_some());
    }

    /// 현재 디렉터리에서 import하듯이 읽는다.
    pub fn open(&self, spec: &str) -> Result<Rc<Module>, String> {
        self.load(spec, None)?.ok_or_else(|| format!("'{spec}'을(를) 읽을 수 없음"))
    }

    /// Err = 그런 모듈이 없음.
    fn load(&self, spec: &str, base: Option<&str>) -> Result<Option<Rc<Module>>, String> {
        let (path, source) = crate::module::find(spec, base, &self.unsaved)?;
        if let Some(m) = self.loaded.borrow().get(&path) {
            return Ok(m.clone());
        }
        self.loaded.borrow_mut().insert(path.clone(), None);
        let m = Rc::new(self.read(&path, &source));
        self.loaded.borrow_mut().insert(path, Some(m.clone()));
        Ok(Some(m))
    }

    /// 소스를 읽어 바깥에 보이는 이름들을 모은다.
    pub fn read(&self, path: &str, source: &str) -> Module {
        let (tokens, lexed) = match crate::lexer::Lexer::new(source).tokenize() {
            Ok(t) => (t, true),
            Err(_) => (Vec::new(), false),
        };
        let empty = |doc| Module { path: path.into(), exports: Vec::new(), doc, types: HashMap::new(), partial: true };
        if !lexed {
            return empty(None);
        }
        let doc = file_doc(source);
        let (prog, errors) = crate::parser::Parser::new(tokens.clone()).parse_lossy();
        let mut c = Checker::new(&prog, Some(path), self);
        c.tokens = Some(Rc::new(tokens));
        c.program(&prog);
        let mut exports: Vec<(String, Var)> = c.scopes.swap_remove(0).into_iter().collect();
        exports.sort_by_key(|(_, v)| (v.at.line, v.at.col));
        Module { path: path.into(), exports, doc, types: c.types, partial: !errors.is_empty() }
    }
}

/// 파일 맨 위에 이어진 `//` 주석 (바로 아래에 코드가 붙어 있으면 그 코드의 설명이라 뺀다).
fn file_doc(source: &str) -> Option<String> {
    let mut lines = Vec::new();
    for l in source.lines().skip_while(|l| l.starts_with("#!")) {
        match l.trim().strip_prefix("//") {
            Some(t) => lines.push(t.strip_prefix(' ').unwrap_or(t).to_string()),
            None if l.trim().is_empty() => break,
            None => return None,
        }
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// 소스의 이름 하나가 가리키는 것.
#[derive(Clone)]
pub struct Use {
    pub name: String,
    pub at: Span,
    /// 정의된 파일(이 파일이면 None)과 자리. 내장 함수·맵의 필드는 None
    pub def: Option<(Option<String>, Span)>,
    pub ty: Type,
    pub known: Option<Known>,
    pub role: Role,
}

/// 편집기가 쓰는 기록 (Phase 74).
#[derive(Default)]
pub struct Index {
    pub uses: Vec<Use>,
    /// `{name}`처럼 키와 이름을 한 번에 쓴 자리 — 이름을 바꾸면 `{name: 새이름}`이 된다
    pub short: HashSet<Span>,
    /// 커서 자리([`PROBE`])에서 쓸 수 있는 것
    pub probe: Option<Probe>,
}

/// 내장 함수의 선언을 읽을 때의 파일 이름.
pub const BUILTIN_FILE: &str = "내장 함수";

/// 자동 완성을 물을 때 커서 자리에 끼워 넣는 이름.
pub const PROBE: &str = "__커서__";

pub enum Probe {
    /// 식을 쓰는 자리 — 보이는 이름들
    Names(Vec<(String, Var)>),
    /// `대상.` 뒤
    Member(Type, Option<Known>),
    /// 타입을 쓰는 자리
    Types(Vec<String>),
    /// 이름 있는 인자를 쓸 수 있는 자리면 그 함수
    Args(Rc<Sig>, Vec<(String, Var)>),
}

pub struct Checker<'m> {
    errors: Vec<TypeError>,
    types: HashMap<String, Arc<TypeDef>>,
    scopes: Vec<HashMap<String, Var>>,
    /// 어디선가 다시 대입되는 이름 — 추론한 타입을 믿을 수 없다
    assigned: HashSet<String>,
    /// 현재 함수의 선언된 반환 타입
    rets: Vec<Type>,
    modules: &'m Modules,
    /// 이 파일이 있는 폴더 (import의 기준)
    dir: Option<String>,
    /// try 안의 import는 없을 수도 있다고 쓴 것이다
    in_try: usize,
    /// 내장 함수의 선언을 읽는 중
    declaring: bool,
    index: Option<Index>,
    /// 이름의 자리를 찾을 때 쓴다 (편집기·모듈을 읽을 때만)
    tokens: Option<Rc<Vec<Token>>>,
}

/// 프로그램을 정적 타입 검사한다. file은 import의 기준 (없으면 현재 디렉터리).
pub fn check(prog: &Program, file: Option<&str>, modules: &Modules) -> Vec<TypeError> {
    let mut c = Checker::new(prog, file, modules);
    c.program(prog);
    c.errors
}

/// 검사하면서 이름마다 가리키는 것을 기록한다.
pub fn index(prog: &Program, tokens: Vec<Token>, file: Option<&str>, modules: &Modules) -> Index {
    let mut c = Checker::new(prog, file, modules);
    c.index = Some(Index::default());
    c.tokens = Some(Rc::new(tokens));
    c.program(prog);
    c.index.unwrap_or_default()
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

/// 내장 함수의 옵션 맵에 없는 이름 (실행하면 argument 에러가 된다).
fn unknown_option(got: &Type, want: &Type) -> Option<String> {
    let (Some(Type::Record(got)), Some(Type::Record(want))) = (got.resolved(), want.resolved()) else { return None };
    let extra = got.fields.iter().find(|f| got.exact && want.field(&f.name).is_none())?;
    let names: Vec<&str> = want.fields.iter().map(|f| f.name.as_str()).collect();
    Some(format!("'{}'(이)라는 옵션이 없음 (가능: {})", extra.name, names.join(", ")))
}

/// 이 타입의 값을 want 자리에 줄 수 있는가.
pub fn fits(v: &Type, want: &Type) -> bool {
    clash(v, want, 0).is_none()
}

/// 맵일 수도 있는가.
fn maybe_map(t: &Type) -> bool {
    match t.resolved() {
        Some(Type::Union(ts)) => ts.iter().any(maybe_map),
        Some(t) => t.is_any() || matches!(kind_of(t), Some(Prim::Map)),
        None => true,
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

/// 이 반복 본문에 (안쪽 반복이나 함수가 아닌) break가 있는가. 식 안의 `?? break`도 본다.
fn breaks(stmts: &[Stmt]) -> bool {
    let mut found = false;
    for s in stmts {
        walk(Node::Stmt(s), &mut |n| match n {
            Node::Stmt(Stmt { kind: StmtKind::While { .. } | StmtKind::For { .. }, .. })
            | Node::Expr(Expr { kind: ExprKind::Function(_), .. }) => false,
            Node::Stmt(Stmt { kind: StmtKind::Break, .. }) => {
                found = true;
                false
            }
            _ => !found,
        });
    }
    found
}

/// 내장 함수가 리스트의 원소를 콜백에 넘기는 모양: 콜백 매개변수의 타입들.
fn callback_params(name: &str, first: &Type) -> Option<Vec<Type>> {
    let elem = || match first.resolved() {
        Some(Type::ListOf(t)) => widen((**t).clone()),
        _ => ANY,
    };
    Some(match name {
        "map" | "filter" | "any" | "all" | "sort_by" | "parallel_map" => vec![elem()],
        "reduce" => vec![ANY, elem()],
        "file_each_line" => vec![prim(Prim::Str)],
        _ => return None,
    })
}

/// 받은 리스트에서 나온 것을 돌려주는 내장 함수의 결과.
fn from_first(name: &str, first: &Type, ret: &Type) -> Type {
    match (name, first.resolved()) {
        ("sort" | "sort_by" | "reverse" | "filter" | "unique" | "intersect" | "difference", Some(Type::ListOf(_)))
        | ("slice", Some(Type::ListOf(_) | Type::Prim(Prim::Str | Prim::Bytes))) => first.clone(),
        // 글을 나누면 글, 바이트를 나누면 바이트
        ("split", _) => match kind_of(first) {
            Some(p @ (Prim::Str | Prim::Bytes)) => Type::ListOf(Arc::new(prim(p))),
            _ => ret.clone(),
        },
        _ => ret.clone(),
    }
}

impl<'m> Checker<'m> {
    fn new(prog: &Program, file: Option<&str>, modules: &'m Modules) -> Self {
        Checker {
            errors: Vec::new(),
            types: HashMap::new(),
            scopes: vec![HashMap::new()],
            assigned: crate::ast_walk::assigned_names(&prog.stmts),
            rets: Vec::new(),
            modules,
            dir: file.map(crate::compiler::dir_of),
            in_try: 0,
            declaring: file == Some(BUILTIN_FILE),
            index: None,
            tokens: None,
        }
    }

    fn program(&mut self, prog: &Program) {
        self.collect_imports(&prog.stmts);
        self.collect_types(&prog.stmts);
        self.collect_functions(&prog.stmts);
        self.stmts(&prog.stmts);
    }

    fn err(&mut self, msg: impl Into<String>, span: Span) {
        self.errors.push(TypeError { message: msg.into(), span });
    }

    /// 타입 표기(`모듈.이름`)와 함수 시그니처를 풀기 전에 최상위의 import를 알아 둔다.
    fn collect_imports(&mut self, stmts: &[Stmt]) {
        for s in stmts {
            if let StmtKind::Let { name, value, .. } = &s.kind {
                if let Some(k @ Known::Module(_)) = self.known(value) {
                    self.define(name, prim(Prim::Map), Some(k), s.span);
                }
            }
        }
    }

    fn collect_types(&mut self, stmts: &[Stmt]) {
        for s in stmts {
            if let StmtKind::TypeDecl { name, doc, .. } = &s.kind {
                let def = TypeDef::new(name, doc.clone());
                self.types.insert(name.clone(), def.clone());
                let at = self.name_at(name, s.span);
                self.set(name, Var { ty: Type::Named(def), declared: false, known: None, role: Role::Type, at });
                self.record_def(name);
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

    fn lower(&mut self, t: &TypeExpr) -> Type {
        types::lower(t, &mut |n| match &n.kind {
            TypeKind::Name(name) => {
                self.probe_types(name, None);
                self.record_use(name, n.span);
                self.types.get(name).cloned()
            }
            TypeKind::Member(m, name) => {
                self.record_use(m, n.span);
                let Some(Known::Module(module)) = self.lookup(m).and_then(|v| v.known.clone()) else { return None };
                self.probe_types(name, Some(&module));
                let at = Span::new(n.span.line, n.span.col + m.chars().count() + 1);
                self.record_member(&module, name, at);
                let found = module.types.get(name).cloned();
                if found.is_none() && !module.partial {
                    let hint = match nearest(name, module.types.keys().map(String::as_str)) {
                        Some(n) => format!(" — '{n}'을(를) 쓰려던 것 아닌가요?"),
                        None => String::new(),
                    };
                    self.err(format!("모듈 '{m}'에 타입 '{name}'이(가) 없습니다{hint}"), at);
                }
                found
            }
            _ => None,
        })
    }

    /// 기록도 보고도 하지 않고 풀기만 한다.
    fn lower_quiet(&self, t: &TypeExpr) -> Type {
        types::lower(t, &mut |n| match &n.kind {
            TypeKind::Name(name) => self.types.get(name).cloned(),
            TypeKind::Member(m, name) => match self.lookup(m)?.known.as_ref()? {
                Known::Module(m) => m.types.get(name).cloned(),
                Known::Fn(_) => None,
            },
            _ => None,
        })
    }

    fn ann(&mut self, t: Option<&TypeExpr>) -> Type {
        t.map_or(ANY, |t| self.lower(t))
    }

    fn sig(&self, f: &Function) -> Rc<Sig> {
        let ann = |t: Option<&TypeExpr>| t.map_or(ANY, |t| self.lower_quiet(t));
        let param = |i: usize, name: &String, ty: Option<&TypeExpr>, optional: bool| Param {
            name: name.clone(),
            ty: ann(ty),
            declared: ty.is_some(),
            optional,
            doc: f.param_docs.get(i).cloned().flatten(),
            at: f.param_spans.get(i).copied().unwrap_or(f.body.span),
        };
        let one = |(i, n)| param(i, n, f.param_types[i].as_ref(), f.param_defaults[i].is_some());
        Rc::new(Sig {
            params: f.params.iter().enumerate().map(one).collect(),
            rest: f.rest.as_ref().map(|(n, t)| param(f.params.len(), n, t.as_ref(), false)),
            ret: ann(f.ret_type.as_ref()),
            doc: f.doc.clone(),
            builtin: self.declaring,
        })
    }

    /// 최상위 함수 시그니처를 먼저 수집 (전방 참조 허용).
    fn collect_functions(&mut self, stmts: &[Stmt]) {
        for s in stmts {
            if let StmtKind::Let { name, value, .. } = &s.kind {
                if let ExprKind::Function(f) = &value.kind {
                    self.define_fn(name, f, s.span);
                }
            }
        }
    }

    fn define_fn(&mut self, name: &str, f: &Function, from: Span) {
        let sig = self.sig(f);
        self.define(name, prim(Prim::Fn), Some(Known::Fn(sig)), from);
    }

    fn set(&mut self, name: &str, v: Var) {
        if let Some(s) = self.scopes.last_mut() {
            s.insert(name.to_string(), v);
        }
    }

    /// 추론한 타입으로 변수를 정의한다. 다시 대입되는 변수는 알 수 없는 것으로 둔다. from부터 이름의 자리를 찾는다.
    fn define(&mut self, name: &str, ty: Type, known: Option<Known>, from: Span) -> Span {
        let at = self.name_at(name, from);
        let fixed = !self.assigned.contains(name);
        let ty = if fixed { widen(ty) } else { ANY };
        self.set(name, Var { ty, declared: false, known: known.filter(|_| fixed), role: Role::Var, at });
        at
    }

    fn lookup(&self, name: &str) -> Option<&Var> {
        self.scopes.iter().rev().find_map(|s| s.get(name))
    }

    // ── 편집기용 기록 ──

    /// from 뒤에 처음 나오는 이름 name의 자리.
    fn name_at(&self, name: &str, from: Span) -> Span {
        let Some(tokens) = &self.tokens else { return from };
        let key = |s: Span| (s.line, s.col);
        let start = tokens.partition_point(|t| key(t.span) < key(from));
        let is = |t: &Token| matches!(&t.kind, TokenKind::Ident(n) if n == name);
        let mut found = tokens[start..].iter().enumerate().filter(|(_, t)| is(t));
        let Some((i, t)) = found.next() else { return from };
        // `{a: a}`의 앞의 것은 키다
        match (tokens.get(start + i + 1).map(|t| &t.kind), found.next()) {
            (Some(TokenKind::Colon), Some((j, n))) if j == i + 2 => n.span,
            _ => t.span,
        }
    }

    /// 맵에서 꺼내는 키의 자리.
    fn key_at(&self, key: &str, from: Span) -> Span {
        let Some(tokens) = &self.tokens else { return from };
        let start = tokens.partition_point(|t| (t.span.line, t.span.col) < (from.line, from.col));
        let is = |t: &&Token| matches!(&t.kind, TokenKind::Ident(n) if n == key);
        tokens[start..].iter().find(is).map_or(from, |t| t.span)
    }

    fn after(&self, name: &str, at: Span) -> Span {
        Span::new(at.line, at.col + if self.tokens.is_some() { name.chars().count() } else { 0 })
    }

    fn push_use(&mut self, name: &str, at: Span, file: Option<String>, v: &Var, def: bool) {
        if let Some(ix) = &mut self.index {
            let def = def.then_some((file, v.at));
            let (ty, known) = (v.ty.clone(), v.known.clone());
            ix.uses.push(Use { name: name.into(), at, def, ty, known, role: v.role });
        }
    }

    /// 지금 보이는 변수 name을 at에서 썼다.
    fn record_use(&mut self, name: &str, at: Span) {
        if self.index.is_none() || name.starts_with(['[', '{']) {
            return;
        }
        match self.lookup(name).cloned() {
            Some(v) => self.push_use(name, at, None, &v, true),
            None => {
                let v = Var { ty: prim(Prim::Fn), declared: false, known: None, role: Role::Var, at };
                self.push_use(name, at, None, &v, false);
            }
        }
    }

    /// 방금 정의한 이름의 자리도 기록한다.
    fn record_def(&mut self, name: &str) {
        if self.index.is_some() && !name.starts_with(['[', '{']) {
            if let Some(v) = self.lookup(name).cloned() {
                self.push_use(name, v.at, None, &v, true);
            }
        }
    }

    fn record_member(&mut self, m: &Module, name: &str, at: Span) {
        if let (true, Some(v)) = (self.index.is_some(), m.get(name)) {
            self.push_use(name, at, Some(m.path.clone()), v, true);
        }
    }

    fn record_field(&mut self, name: &str, at: Span, ty: &Type) {
        if self.index.is_some() {
            let v = Var { ty: ty.clone(), declared: false, known: None, role: Role::Field, at };
            self.push_use(name, at, None, &v, false);
        }
    }

    /// 이름 하나가 키이기도 한 자리면 적어 둔다 (`이름: 이름`이면 앞이 `:`다).
    fn record_short(&mut self, at: Span) {
        let Some(tokens) = &self.tokens else { return };
        let i = tokens.partition_point(|t| (t.span.line, t.span.col) < (at.line, at.col));
        let after_colon = i > 0 && matches!(tokens[i - 1].kind, TokenKind::Colon);
        if let (Some(ix), false) = (&mut self.index, after_colon) {
            ix.short.insert(at);
        }
    }

    fn visible(&self) -> Vec<(String, Var)> {
        let mut out: Vec<(String, Var)> = Vec::new();
        for (n, v) in self.scopes.iter().rev().flatten() {
            // `[a, b]` 같은 분해의 자리에는 부를 이름이 없다
            if !n.starts_with(['[', '{']) && n != PROBE && !out.iter().any(|(m, _)| m == n) {
                out.push((n.clone(), v.clone()));
            }
        }
        out
    }

    fn probe(&mut self, name: &str, found: impl FnOnce(&Self) -> Probe) {
        if name == PROBE && self.index.as_ref().is_some_and(|i| i.probe.is_none()) {
            let p = found(self);
            if let Some(i) = &mut self.index {
                i.probe = Some(p);
            }
        }
    }

    fn probe_types(&mut self, name: &str, module: Option<&Module>) {
        self.probe(name, |c| {
            let of = |m: &HashMap<String, Arc<TypeDef>>| m.keys().filter(|n| *n != PROBE).cloned().collect::<Vec<_>>();
            Probe::Types(match module {
                Some(m) => of(&m.types),
                None => {
                    let modules = c.scopes[0]
                        .iter()
                        .filter(|(_, v)| matches!(&v.known, Some(Known::Module(m)) if !m.types.is_empty()));
                    let mut names = of(&c.types);
                    names.extend(modules.map(|(n, _)| n.clone()));
                    names.extend(Prim::NAMES.iter().map(|n| n.to_string()));
                    names
                }
            })
        });
    }

    // ── 모듈 ──

    /// `import("이름")`이면 그 이름.
    fn import_of<'e>(&self, e: &'e Expr) -> Option<&'e str> {
        let ExprKind::Call { callee, args } = &e.kind else { return None };
        match (&callee.kind, args.first().map(|a| &a.kind)) {
            (ExprKind::Ident(n), Some(ExprKind::Str(s))) if n == "import" && self.lookup(n).is_none() => Some(s),
            _ => None,
        }
    }

    /// 식이 가리키는 함수나 모듈을 정확히 알면 그것.
    fn known(&self, e: &Expr) -> Option<Known> {
        match &e.kind {
            ExprKind::Ident(n) => self.lookup(n)?.known.clone(),
            ExprKind::Field { target, name, .. } => match self.known(target)? {
                Known::Module(m) => m.get(name)?.known.clone(),
                Known::Fn(_) => None,
            },
            ExprKind::Call { .. } => {
                let spec = self.import_of(e)?;
                self.modules.load(spec, self.dir.as_deref()).ok().flatten().map(Known::Module)
            }
            _ => None,
        }
    }

    /// 모듈의 이름을 읽은 결과.
    fn member(&mut self, m: &Module, target: &Expr, name: &str, at: Span) -> Type {
        self.record_member(m, name, at);
        if let Some(v) = m.get(name) {
            return v.ty.clone();
        }
        if !m.partial {
            let what = match &target.kind {
                ExprKind::Ident(n) => format!("모듈 '{n}'"),
                _ => format!("모듈 '{}'", m.path),
            };
            // `_`로 시작하는 이름은 그 모듈의 속사정이라 권하지 않는다
            let open =
                m.exports.iter().map(|(n, _)| n.as_str()).filter(|n| name.starts_with('_') || !n.starts_with('_'));
            let hint = match nearest(name, open) {
                Some(n) => format!(" — '{n}'을(를) 쓰려던 것 아닌가요?"),
                None => String::new(),
            };
            self.err(format!("{what}에 '{name}'이(가) 없습니다{hint}"), at);
        }
        ANY
    }

    /// 한 선언이 만드는 이름들 (적힌 순서로).
    fn define_each(&mut self, names: Vec<(&String, Type)>, mut from: Span) {
        for (n, t) in names {
            let at = self.define(n, t, None, from);
            self.record_def(n);
            from = self.after(n, at);
        }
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
                if let (ExprKind::Function(f), None) = (&value.kind, ty) {
                    self.define_fn(name, f, stmt.span);
                    self.record_def(name);
                    self.infer(value);
                    return;
                }
                let got = self.infer(value);
                let known = self.known(value);
                match ty {
                    Some(t) => {
                        let want = self.lower(t);
                        if let Some(m) = clash(&got, &want, 0) {
                            self.err(format!("타입 불일치: '{name}' — {m}"), stmt.span);
                        }
                        let at = self.define(name, ANY, known, stmt.span);
                        if let Some(v) = self.scopes.last_mut().and_then(|s| s.get_mut(name)) {
                            *v = Var { ty: want, declared: true, known: v.known.take(), role: Role::Var, at };
                        }
                    }
                    None => {
                        self.define(name, got, known, stmt.span);
                    }
                }
                self.record_def(name);
            }
            StmtKind::LetUnpack { names, rest, value } => {
                let elem = match self.infer(value).resolved() {
                    Some(Type::ListOf(t)) => (**t).clone(),
                    _ => ANY,
                };
                let mut types = Vec::new();
                for n in names {
                    let ty = match n.default.as_ref().map(|d| self.infer(d)) {
                        Some(d) => types::union(vec![elem.clone(), widen(d)]),
                        None => elem.clone(),
                    };
                    types.push((&n.name, ty));
                }
                types.extend(rest.iter().map(|n| (n, prim(Prim::List))));
                self.define_each(types, stmt.span);
            }
            StmtKind::LetFields { fields, rest, value } => {
                let t = self.infer(value);
                let module = self.known(value);
                let mut types = Vec::new();
                let mut at = stmt.span;
                for Pick { key, name, default } in fields {
                    let k = key.as_str();
                    at = self.key_at(&k, at);
                    let default = default.as_ref().map(|d| self.infer(d));
                    // 리터럴 맵에 없는 필드에 기본값을 적었으면 "없을 수 있다"고 쓴 것이다
                    let absent = matches!(t.resolved(), Some(Type::Record(r)) if r.exact && r.field(&k).is_none());
                    let ft = match (&module, default) {
                        (Some(Known::Module(m)), None) => self.member(m, value, &k, at),
                        (Some(Known::Module(_)), Some(_)) => ANY,
                        (_, None) => self.field(&t, &k, at),
                        (_, Some(d)) if absent => d,
                        (_, Some(d)) => types::union(vec![self.field(&t, &k, at), widen(d)]),
                    };
                    at = self.after(&k, at);
                    types.push((name, ft));
                }
                types.extend(rest.iter().map(|n| (n, prim(Prim::Map))));
                self.define_each(types, stmt.span);
                for Pick { key: k, name: n, .. } in fields {
                    if let (true, Some(v)) = (k.as_str() == *n, self.lookup(n).map(|v| v.at)) {
                        self.record_short(v);
                    }
                }
                // `let {json} = import("std/http")`: 꺼낸 이름도 그 함수다
                if let Some(Known::Module(m)) = module {
                    for Pick { key: k, name: n, .. } in fields {
                        let known = m.get(&k.as_str()).and_then(|v| v.known.clone());
                        let fixed = !self.assigned.contains(n);
                        if let Some(v) = self.scopes.last_mut().and_then(|s| s.get_mut(n)).filter(|_| fixed) {
                            v.known = known;
                        }
                    }
                }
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
                let t = self.infer(iter);
                let types = self.loop_types(iter, &t, vars.len());
                self.scoped(|c| {
                    c.define_each(vars.iter().zip(types).collect(), stmt.span);
                    c.stmts(&body.stmts);
                });
            }
            // parallel 블록의 변수는 블록 뒤에서도 보인다
            StmtKind::Parallel(b) => self.stmts(&b.stmts),
            StmtKind::Block(b) => self.block(b),
            StmtKind::Try { body, catch, finally } => {
                self.in_try += 1;
                self.block(body);
                self.in_try -= 1;
                if let Some((var, handler)) = catch {
                    self.scoped(|c| {
                        if let Some(v) = var {
                            // 이름은 처리하는 블록의 `{` 바로 앞에 있다
                            let at = handler.span;
                            let from = Span::new(at.line, at.col.saturating_sub(v.chars().count() + 2).max(1));
                            c.define(v, ANY, None, from);
                            c.record_def(v);
                        }
                        c.stmts(&handler.stmts);
                    });
                }
                finally.iter().for_each(|b| self.block(b));
            }
        }
    }

    /// `for`가 변수 n개에 담는 값의 타입.
    fn loop_types(&self, iter: &Expr, t: &Type, n: usize) -> Vec<Type> {
        let elem = |t: &Type| match t.resolved() {
            Some(Type::ListOf(t)) => (**t).clone(),
            _ => ANY,
        };
        let out = match (t.resolved(), n) {
            (Some(Type::ListOf(t)), 1) => vec![(**t).clone()],
            (Some(Type::MapOf(k, _)), 1) => vec![(**k).clone()],
            (Some(Type::MapOf(k, v)), 2) => vec![(**k).clone(), (**v).clone()],
            // `for i, x in enumerate(xs)`: 짝의 타입은 따로 적을 수 없으므로 여기서 안다
            (_, 2) => match &self.enumerated(iter) {
                Some(items) => vec![prim(Prim::Int), elem(items)],
                None => vec![elem(&elem(t)); 2],
            },
            (_, n) => vec![elem(&elem(t)); n],
        };
        out.into_iter().map(widen).collect()
    }

    /// `enumerate(xs)`·`xs.enumerate()`면 xs의 타입.
    fn enumerated(&self, e: &Expr) -> Option<Type> {
        let ExprKind::Call { callee, args } = &e.kind else { return None };
        let items = match &callee.kind {
            ExprKind::Ident(n) if n == "enumerate" && self.lookup(n).is_none() => args.first()?,
            ExprKind::Field { target, name, .. } if name == "enumerate" => target,
            _ => return None,
        };
        // 이미 검사한 식이므로 오류를 다시 적지 않게 변수일 때만 본다
        match &items.kind {
            ExprKind::Ident(n) => self.lookup(n).map(|v| v.ty.clone()),
            _ => Some(ANY),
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
        self.probe(name, |_| Probe::Member(t.clone(), None));
        let found = self.field_type(t, name, span);
        self.record_field(name, span, &found);
        found
    }

    fn field_type(&mut self, t: &Type, name: &str, span: Span) -> Type {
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
            PatternKind::Bind(n) => self.define_each(vec![(n, t.clone())], p.span),
            PatternKind::Typed(Some(n), ty) => {
                let ty = self.lower(ty);
                self.define_each(vec![(n, ty)], p.span);
            }
            PatternKind::List { items, rest } => {
                let elem = match t.resolved() {
                    Some(Type::ListOf(e)) => (**e).clone(),
                    _ => ANY,
                };
                items.iter().for_each(|x| self.bind(x, &elem));
                rest.iter().flatten().for_each(|n| self.define_each(vec![(n, prim(Prim::List))], p.span));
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
                    if matches!(&sub.kind, PatternKind::Bind(n) if *n == k) {
                        self.record_short(sub.span);
                    }
                    self.bind(sub, &ft);
                }
                rest.iter().for_each(|n| self.define_each(vec![(n, prim(Prim::Map))], p.span));
            }
        }
    }

    /// 타입 t의 값이 패턴에 맞을 가능성이 있는가.
    fn may_match(&self, p: &Pattern, t: &Type) -> bool {
        match &p.kind {
            PatternKind::Wild | PatternKind::Bind(_) => true,
            PatternKind::Lit(l) => clash(&Type::Lit(l.clone()), t, 0).is_none(),
            PatternKind::Typed(_, w) => clash(t, &self.lower_quiet(w), 0).is_none(),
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
        variants
            .retain(|v| !arms.iter().any(|a| a.guard.is_none() && covers(&a.pattern, v, &mut |t| self.lower_quiet(t))));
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

    /// given은 부르는 쪽이 넘길 것으로 아는 타입 (표기하지 않은 매개변수에 쓴다).
    fn function(&mut self, f: &Function, span: Span, given: &[Type]) {
        let Function { params, param_types, param_defaults, ret_type, rest, body, param_spans, .. } = f;
        let at = |i: usize| param_spans.get(i).copied().unwrap_or(span);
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
                let declared = param_types.get(i).is_some_and(Option::is_some);
                let ty = if declared { types.get(i) } else { given.get(i).filter(|_| !c.assigned.contains(p)) };
                let ty = ty.cloned().unwrap_or(ANY);
                c.set(p, Var { ty, declared, known: None, role: Role::Param, at: at(i) });
                c.record_def(p);
            }
            if let Some((n, t)) = rest {
                let ty = t.as_ref().map_or(prim(Prim::List), |t| c.lower(t));
                c.set(n, Var { ty, declared: false, known: None, role: Role::Param, at: at(params.len()) });
                c.record_def(n);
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

    /// 인자를 검사하고 첫 인자의 타입을 돌려준다. file은 함수가 정의된 파일 (이 파일이면 None).
    /// receiver는 `x.f(…)`로 부른 내장 함수의 x.
    fn args(
        &mut self,
        sig: Option<&Rc<Sig>>,
        file: Option<&str>,
        who: &str,
        receiver: Option<Type>,
        args: &[Expr],
    ) -> Type {
        let mut positional = true;
        let shift = usize::from(receiver.is_some());
        let mut first = receiver.unwrap_or(ANY);
        for (i, a) in args.iter().enumerate() {
            let (param, value) = match &a.kind {
                ExprKind::Spread(e) => {
                    positional = false;
                    (None, &**e)
                }
                ExprKind::NamedArg { name, value } => {
                    let p = sig.and_then(|s| s.params.iter().find(|p| p.name == *name));
                    if let (Some(p), true) = (p, self.index.is_some()) {
                        let v =
                            Var { ty: p.ty.clone(), declared: p.declared, known: None, role: Role::Param, at: p.at };
                        self.push_use(name, a.span, file.map(String::from), &v, true);
                    }
                    (p, &**value)
                }
                ExprKind::Ident(n) if n == PROBE => {
                    if let Some(s) = sig.filter(|s| !s.builtin) {
                        self.probe(n, |c| Probe::Args(s.clone(), c.visible()));
                    }
                    (None, a)
                }
                _ => (sig.and_then(|s| s.params.get(i + shift)).filter(|_| positional), a),
            };
            let got = match (&value.kind, sig.filter(|s| s.builtin).and_then(|_| callback_params(who, &first))) {
                (ExprKind::Function(f), Some(given)) => {
                    self.function(f, value.span, &given);
                    prim(Prim::Fn)
                }
                _ => self.infer(value),
            };
            if let Some(p) = param {
                let builtin = sig.is_some_and(|s| s.builtin);
                let omitted = p.optional && builtin && got.is_nil();
                let wrong = || clash(&got, &p.ty, 0).or_else(|| unknown_option(&got, &p.ty).filter(|_| builtin));
                if let Some(m) = wrong().filter(|_| !omitted) {
                    self.err(format!("'{who}' 인자 {} ({}): {m}", i + 1, p.name), value.span);
                }
            }
            if i + shift == 0 && positional {
                first = got;
            }
        }
        first
    }

    /// 내장 함수를 부른 결과. `x.f(…)`이면 receiver가 x의 타입.
    fn builtin_call(&mut self, name: &str, receiver: Option<(Type, Span)>, args: &[Expr]) -> Type {
        let sig = crate::docs::builtin(name).map(|(_, sig, _)| sig);
        // 맵이면 같은 이름의 키에 든 함수일 수 있다
        let checked = receiver.as_ref().is_none_or(|(t, _)| !maybe_map(t));
        if let (Some(p), Some((t, at)), true) = (sig.as_ref().and_then(|s| s.params.first()), &receiver, checked) {
            if let Some(m) = clash(t, &p.ty, 0) {
                self.err(format!("'{name}'의 대상 ({}): {m}", p.name), *at);
            }
        }
        let first = self.args(sig.as_ref().filter(|_| checked), None, name, receiver.map(|(t, _)| t), args);
        sig.map_or(ANY, |s| from_first(name, &first, &s.ret))
    }

    /// `모듈.이름(…)`: 모듈의 함수면 인자 수·이름·타입을 보고, 결과 타입을 낸다.
    fn module_call(&mut self, m: &Module, callee: &Expr, args: &[Expr], span: Span) -> Type {
        let ExprKind::Field { target, name, at } = &callee.kind else { return ANY };
        if m.get(name).is_none() && crate::stdlib::builtin_index(name).is_some() {
            self.args(None, None, name, None, args);
            return ANY;
        }
        self.member(m, target, name, *at);
        let Some(Known::Fn(sig)) = m.get(name).and_then(|v| v.known.clone()) else {
            self.args(None, None, name, None, args);
            return ANY;
        };
        if let Some((msg, at)) = sig.arity().problem(name, args, span) {
            if !args.iter().any(|a| matches!(&a.kind, ExprKind::Ident(n) if n == PROBE)) {
                self.err(msg, at);
            }
        }
        self.args(Some(&sig), Some(&m.path), name, None, args);
        sig.ret.clone()
    }

    fn assign(&mut self, target: &Expr, got: &Type, span: Span) {
        match &target.kind {
            ExprKind::Ident(n) => {
                self.record_use(n, target.span);
                let want = self.lookup(n).filter(|v| v.declared).map(|v| v.ty.clone());
                if let Some(m) = want.and_then(|w| clash(got, &w, 0)) {
                    self.err(format!("타입 불일치: '{n}' — {m}"), span);
                }
            }
            ExprKind::Field { target: obj, name, at } => {
                let t = self.infer(obj);
                let want = self.field(&t, name, *at);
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
                    match (k, &v.kind) {
                        (MapKey::Computed(k), _) => {
                            self.infer(k);
                        }
                        (MapKey::Ident(k), ExprKind::Ident(n)) if k == n => self.record_short(v.span),
                        _ => {}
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
            ExprKind::Ident(name) => {
                self.probe(name, |c| Probe::Names(c.visible()));
                self.record_use(name, expr.span);
                self.lookup(name).map_or(ANY, |v| v.ty.clone())
            }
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
                // `x ?? return`: 오른쪽은 값을 내지 않으므로 여기를 지나면 x는 nil이 아니다
                let r = if matches!(right.kind, ExprKind::Leave(_)) { l.clone() } else { r };
                binary_type(*op, widen(l), widen(r))
            }
            ExprKind::Leave(s) => {
                self.stmt(s);
                ANY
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
                    self.probe(name, |c| Probe::Names(c.visible()));
                    self.record_use(name, callee.span);
                    if let (Some(spec), 0) = (self.import_of(expr).map(String::from), self.in_try) {
                        if let Err(e) = self.modules.load(&spec, self.dir.as_deref()) {
                            self.err(e, args[0].span);
                        }
                    }
                    let var = self.lookup(name).cloned();
                    let sig = match var.as_ref().and_then(|v| v.known.clone()) {
                        Some(Known::Fn(s)) => Some(s),
                        _ => None,
                    };
                    if var.is_none() {
                        return self.builtin_call(name, None, args);
                    }
                    self.args(sig.as_ref(), None, name, None, args);
                    sig.map_or(ANY, |s| s.ret.clone())
                }
                // x.f(..): 맵의 필드 f 또는 내장 함수 — 내장 함수 이름이면 필드 검사를 하지 않는다
                ExprKind::Field { target, name, at } | ExprKind::OptField { target, name, at } => {
                    let t = self.infer(target);
                    let opt = matches!(callee.kind, ExprKind::OptField { .. });
                    if let Some(Known::Module(m)) = self.known(target) {
                        self.probe(name, |_| Probe::Member(t.clone(), Some(Known::Module(m.clone()))));
                        if !opt {
                            return self.module_call(&m, callee, args, expr.span);
                        }
                    }
                    let has_field = matches!(t.resolved(), Some(Type::Record(r)) if r.field(name).is_some());
                    if crate::stdlib::builtin_index(name).is_some() {
                        self.record_field(name, *at, &prim(Prim::Fn));
                        if has_field || opt {
                            self.args(None, None, name, None, args);
                            return ANY;
                        }
                        self.builtin_call(name, Some((t, target.span)), args)
                    } else {
                        self.args(None, None, name, None, args);
                        self.field(&t, name, *at);
                        ANY
                    }
                }
                _ => {
                    self.infer(callee);
                    self.args(None, None, "", None, args);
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
            ExprKind::Field { target, name, at } => {
                let t = self.infer(target);
                if let Some(Known::Module(m)) = self.known(target) {
                    self.probe(name, |_| Probe::Member(t, Some(Known::Module(m.clone()))));
                    return self.member(&m, target, name, *at);
                }
                self.field(&t, name, *at)
            }
            ExprKind::OptField { .. } => self.infer_soft(expr),
            ExprKind::Spread(e) => self.infer(e),
            ExprKind::NamedArg { value, .. } => self.infer(value),
            ExprKind::Function(f) => {
                self.function(f, expr.span, &[]);
                prim(Prim::Fn)
            }
            // 값이 필요한 곳에서 저절로 기다리므로 결과 타입으로 본다
            ExprKind::Spawn(inner) => self.infer(inner),
        }
    }

    /// `??`의 왼쪽과 `?.`: 없는 키가 에러가 아니라 nil이 되는 읽기. 선언에 아예 없는 필드는 여전히 보고한다.
    fn infer_soft(&mut self, e: &Expr) -> Type {
        let (target, name, at) = match &e.kind {
            ExprKind::Field { target, name, at } | ExprKind::OptField { target, name, at } => (target, name, *at),
            ExprKind::Index { target, index } | ExprKind::OptIndex { target, index } => {
                self.infer(target);
                self.infer(index);
                return ANY;
            }
            _ => return self.infer(e),
        };
        let t = self.infer(target);
        // 모듈에 있는지 묻는 것 — 없어도 된다
        if let Some(Known::Module(m)) = self.known(target) {
            self.record_member(&m, name, at);
            return ANY;
        }
        // 리터럴 맵에서 추론한 타입이면 "없을 수 있다"고 쓴 것이므로 넘어간다
        if matches!(t.resolved(), Some(Type::Record(r)) if r.exact) {
            return ANY;
        }
        types::union(vec![self.field(&t, name, at), NIL])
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
            let r = if r.same(&l) { left.clone() } else { r };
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
        let modules = Modules::default();
        let toks = Lexer::new(src).tokenize().expect("lex");
        let prog = Parser::new(toks).parse().expect("parse");
        check(&prog, None, &modules)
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
