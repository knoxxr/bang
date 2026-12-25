// Bang 프로그래밍 언어 — 추상 구문 트리 (AST)

use crate::lexer::token::Span;
use std::fmt;

// =============================================================================
// 최상위
// =============================================================================

#[derive(Debug, Clone)]
pub struct Program {
    pub stmts: Vec<Stmt>,
}

// =============================================================================
// 타입 식 (Phase 15 → 68: 구조 타입)
// =============================================================================

/// 기본 타입.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prim {
    Any,
    Int,
    Float,
    Bool,
    Str,
    Nil,
    List,
    Map,
    Fn,
    Bytes,
}

impl Prim {
    pub const NAMES: [&'static str; 10] = ["int", "float", "bool", "str", "nil", "list", "map", "fn", "any", "bytes"];

    pub fn from_name(s: &str) -> Option<Prim> {
        Some(match s {
            "int" => Prim::Int,
            "float" => Prim::Float,
            "bool" => Prim::Bool,
            "str" => Prim::Str,
            "nil" => Prim::Nil,
            "list" => Prim::List,
            "map" => Prim::Map,
            "fn" => Prim::Fn,
            "any" => Prim::Any,
            "bytes" => Prim::Bytes,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Prim::Int => "int",
            Prim::Float => "float",
            Prim::Bool => "bool",
            Prim::Str => "str",
            Prim::Nil => "nil",
            Prim::List => "list",
            Prim::Map => "map",
            Prim::Fn => "fn",
            Prim::Any => "any",
            Prim::Bytes => "bytes",
        }
    }
}

/// 리터럴 타입·패턴의 값.
#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Nil,
}

impl fmt::Display for Literal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Literal::Str(s) => write!(f, "{s:?}"),
            Literal::Int(n) => write!(f, "{n}"),
            Literal::Float(x) => write!(f, "{x:?}"),
            Literal::Bool(b) => write!(f, "{b}"),
            Literal::Nil => f.write_str("nil"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TypeExpr {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum TypeKind {
    Prim(Prim),
    /// `list[T]`
    List(Box<TypeExpr>),
    /// `map[K, V]`
    Map(Box<TypeExpr>, Box<TypeExpr>),
    /// `"red"`, `1`, `true`
    Lit(Literal),
    /// `A | B`, `T?`(= `T | nil`)
    Union(Vec<TypeExpr>),
    /// `{이름: T, 선택?: T}`
    Record(Vec<RecordField>),
    /// `type`으로 선언한 이름
    Name(String),
    /// `모듈.이름` — import한 모듈의 타입
    Member(String, String),
}

#[derive(Debug, Clone)]
pub struct RecordField {
    pub name: String,
    pub optional: bool,
    pub ty: TypeExpr,
    pub doc: Option<String>,
}

impl fmt::Display for TypeExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            TypeKind::Prim(p) => f.write_str(p.name()),
            TypeKind::List(t) => write!(f, "list[{t}]"),
            TypeKind::Map(k, v) => write!(f, "map[{k}, {v}]"),
            TypeKind::Lit(l) => write!(f, "{l}"),
            TypeKind::Union(ts) => write_joined(f, ts, " | "),
            TypeKind::Record(fs) => {
                f.write_str("{")?;
                for (i, x) in fs.iter().enumerate() {
                    let sep = if i > 0 { ", " } else { "" };
                    write!(f, "{sep}{}{}: {}", x.name, if x.optional { "?" } else { "" }, x.ty)?;
                }
                f.write_str("}")
            }
            TypeKind::Name(n) => f.write_str(n),
            TypeKind::Member(m, n) => write!(f, "{m}.{n}"),
        }
    }
}

fn write_joined<T: fmt::Display>(f: &mut fmt::Formatter<'_>, items: &[T], sep: &str) -> fmt::Result {
    for (i, x) in items.iter().enumerate() {
        if i > 0 {
            f.write_str(sep)?;
        }
        write!(f, "{x}")?;
    }
    Ok(())
}

/// 점 뒤나 맵 키에 따옴표 없이 쓸 수 있는 이름인가.
pub fn is_name(s: &str) -> bool {
    let mut cs = s.chars();
    cs.next().is_some_and(|c| c.is_alphabetic() || c == '_') && cs.all(|c| c.is_alphanumeric() || c == '_')
}

// =============================================================================
// 패턴 (Phase 68)
// =============================================================================

#[derive(Debug, Clone)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum PatternKind {
    /// `_`
    Wild,
    /// `이름` — 무엇이든 맞고 그 이름에 담는다
    Bind(String),
    Lit(Literal),
    /// `이름: 타입` / `_: 타입`
    Typed(Option<String>, TypeExpr),
    /// `[a, b, ...나머지]` (나머지에 이름이 없으면 Some(None))
    List {
        items: Vec<Pattern>,
        rest: Option<Option<String>>,
    },
    /// `{kind: "circle", r, ...나머지}` — 적힌 키만 본다 (다른 키가 더 있어도 맞는다)
    Map {
        entries: Vec<(MapKey, Pattern)>,
        rest: Option<String>,
    },
    /// `p1 | p2` (이름을 담을 수 없다)
    Or(Vec<Pattern>),
}

impl fmt::Display for Pattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            PatternKind::Wild => f.write_str("_"),
            PatternKind::Bind(n) => f.write_str(n),
            PatternKind::Lit(l) => write!(f, "{l}"),
            PatternKind::Typed(n, t) => write!(f, "{}: {t}", n.as_deref().unwrap_or("_")),
            PatternKind::List { items, rest } => {
                f.write_str("[")?;
                write_joined(f, items, ", ")?;
                if let Some(r) = rest {
                    let sep = if items.is_empty() { "" } else { ", " };
                    write!(f, "{sep}...{}", r.as_deref().unwrap_or(""))?;
                }
                f.write_str("]")
            }
            PatternKind::Map { entries, rest } => {
                f.write_str("{")?;
                for (i, (k, p)) in entries.iter().enumerate() {
                    write!(f, "{}{}: {p}", if i > 0 { ", " } else { "" }, k.as_str())?;
                }
                if let Some(r) = rest {
                    write!(f, "{}...{r}", if entries.is_empty() { "" } else { ", " })?;
                }
                f.write_str("}")
            }
            PatternKind::Or(ps) => write_joined(f, ps, " | "),
        }
    }
}

impl Pattern {
    /// 패턴이 만드는 변수들 (소스 순서).
    pub fn binds(&self) -> Vec<(&str, Span)> {
        fn go<'a>(p: &'a Pattern, out: &mut Vec<(&'a str, Span)>) {
            match &p.kind {
                PatternKind::Wild | PatternKind::Lit(_) | PatternKind::Typed(None, _) => {}
                PatternKind::Bind(n) | PatternKind::Typed(Some(n), _) => out.push((n, p.span)),
                PatternKind::List { items, rest } => {
                    items.iter().for_each(|x| go(x, out));
                    out.extend(rest.iter().flatten().map(|n| (n.as_str(), p.span)));
                }
                PatternKind::Map { entries, rest } => {
                    entries.iter().for_each(|(_, x)| go(x, out));
                    out.extend(rest.iter().map(|n| (n.as_str(), p.span)));
                }
                PatternKind::Or(ps) => ps.iter().for_each(|x| go(x, out)),
            }
        }
        let mut out = Vec::new();
        go(self, &mut out);
        out
    }

    /// 어떤 값에도 맞는가.
    pub fn is_catch_all(&self) -> bool {
        match &self.kind {
            PatternKind::Wild | PatternKind::Bind(_) => true,
            PatternKind::Typed(_, t) => matches!(t.kind, TypeKind::Prim(Prim::Any)),
            PatternKind::Or(ps) => ps.iter().any(Pattern::is_catch_all),
            _ => false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MatchArm {
    pub pattern: Pattern,
    pub guard: Option<Expr>,
    /// 갈래의 본문. `=> 식`이면 식 문장 하나
    pub body: Block,
    pub span: Span,
}

// =============================================================================
// 블록
// =============================================================================

#[derive(Debug, Clone)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

// =============================================================================
// 문(Statement)
// =============================================================================

#[derive(Debug, Clone)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum StmtKind {
    /// `let name [: type] = value`
    Let {
        name: String,
        ty: Option<TypeExpr>,
        value: Expr,
    },
    /// 표현식 문장
    Expr(Expr),
    /// `return [expr]`
    Return(Option<Expr>),
    /// `if cond { then } [else { else_ }]`
    If {
        cond: Expr,
        then: Block,
        else_: Option<Block>,
    },
    /// `while cond { body }`
    While {
        cond: Expr,
        body: Block,
    },
    /// `let [a, b] = expr` — 리스트 분해 선언 (Phase 47). 길이가 다르면 런타임 에러.
    /// `let [a, ...rest] = expr`면 나머지를 rest에 담는다 (Phase 68).
    LetUnpack {
        names: Vec<Item>,
        rest: Option<String>,
        value: Expr,
    },
    /// `let {name, age: a, ...rest} = expr` — 맵 분해 선언 (Phase 68). 없는 키는 에러
    LetFields {
        fields: Vec<Pick>,
        rest: Option<String>,
        value: Expr,
    },
    /// `type 이름 = 타입` — 최상위에서만 (Phase 68)
    TypeDecl {
        name: String,
        ty: TypeExpr,
        doc: Option<String>,
    },
    /// `for var in iter { body }` / `for a, b in iter { body }` (vars ≥ 1; 2개 이상이면 원소 분해,
    /// 맵은 [키, 값] 쌍으로 순회 — Phase 46)
    For {
        vars: Vec<String>,
        iter: Expr,
        body: Block,
    },
    /// 독립 블록 `{ ... }`
    Block(Block),
    /// `parallel { ... }`
    Parallel(Block),
    Break,
    Continue,
    /// `try { body } [catch [name] { handler }] [finally { ... }]` — 둘 중 하나는 있다
    Try {
        body: Block,
        catch: Option<(Option<String>, Block)>,
        finally: Option<Block>,
    },
    /// `throw expr`
    Throw(Expr),
}

// =============================================================================
// 식(Expression)
// =============================================================================

#[derive(Debug, Clone)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

/// 리스트에서 꺼내 이름에 담는 한 자리: `name`, `name = 기본값` (원소가 모자랄 때 — Phase 75)
#[derive(Debug, Clone)]
pub struct Item {
    pub name: String,
    pub default: Option<Expr>,
}

/// 소스에 적은 모양 (기본값은 `?`로 줄인다)
impl std::fmt::Display for Item {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", self.name, if self.default.is_some() { "?" } else { "" })
    }
}

/// 맵에서 꺼내 이름에 담는 한 자리: `name`, `키: name`, `name = 기본값` (키가 없을 때 — Phase 75)
#[derive(Debug, Clone)]
pub struct Pick {
    pub key: MapKey,
    pub name: String,
    pub default: Option<Expr>,
}

/// 소스에 적은 모양 (기본값은 `?`로 줄인다)
impl std::fmt::Display for Pick {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.key {
            MapKey::Ident(k) if *k == self.name => write!(f, "{k}")?,
            k => write!(f, "{}: {}", k.as_str(), self.name)?,
        }
        f.write_str(if self.default.is_some() { "?" } else { "" })
    }
}

/// 맵 리터럴 키: 문자열 리터럴 또는 식별자(→문자열 키)
#[derive(Debug, Clone)]
pub enum MapKey {
    Str(String),
    Ident(String),
    /// 정수 키 `{1: "a"}` (Phase 57)
    Int(i64),
    /// 계산한 키 `{[식]: v}` (Phase 68)
    Computed(Box<Expr>),
    /// 펼치기 `{...m}` — 값 자리의 식이 펼칠 맵 (Phase 68)
    Spread,
}

impl MapKey {
    /// 표시용 문자열 (정수 키는 숫자 표기).
    pub fn as_str(&self) -> String {
        match self {
            MapKey::Str(s) | MapKey::Ident(s) => s.clone(),
            MapKey::Int(n) => n.to_string(),
            MapKey::Computed(_) => "[식]".into(),
            MapKey::Spread => "...".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg, // -
    Not, // not
}

impl fmt::Display for UnaryOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UnaryOp::Neg => write!(f, "-"),
            UnaryOp::Not => write!(f, "not"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    /// `x in c` / `x not in c` — 리스트 원소·맵 키·부분 문자열·바이트 포함 (Phase 46)
    In,
    NotIn,
    /// `a ?? b` — a가 nil이면(또는 a가 `m.k`·`m[k]` 꼴이고 그 자리가 없으면) b (Phase 68)
    Coalesce,
}

impl fmt::Display for BinaryOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Mod => "%",
            BinaryOp::Eq => "==",
            BinaryOp::Ne => "!=",
            BinaryOp::Lt => "<",
            BinaryOp::Le => "<=",
            BinaryOp::Gt => ">",
            BinaryOp::Ge => ">=",
            BinaryOp::And => "and",
            BinaryOp::Or => "or",
            BinaryOp::In => "in",
            BinaryOp::NotIn => "not in",
            BinaryOp::Coalesce => "??",
        };
        write!(f, "{s}")
    }
}

/// f-문자열 조각.
#[derive(Debug, Clone)]
pub enum FStringPart {
    Lit(String),
    /// 식과 형식 지정자(`{x:.2f}`의 `.2f`)
    Expr(Box<Expr>, Option<String>),
}

/// 함수 리터럴.
#[derive(Debug, Clone)]
pub struct Function {
    pub name: Option<String>,
    pub params: Vec<String>,
    pub param_types: Vec<Option<TypeExpr>>,
    /// 기본값 (Phase 47). params와 길이가 같고, 기본값은 뒤쪽 매개변수에만 있다.
    /// 호출 시 인자가 생략되면 그때 평가한다 (호출마다 새 값).
    pub param_defaults: Vec<Option<Expr>>,
    pub ret_type: Option<TypeExpr>,
    /// 마지막 `...이름` — 남은 인자를 리스트로 받는다 (Phase 68). params에는 들어 있지 않다
    pub rest: Option<(String, Option<TypeExpr>)>,
    /// 바로 위 주석 — `fn_info`와 도구 스키마의 설명 (Phase 68)
    pub doc: Option<String>,
    pub param_docs: Vec<Option<String>>,
    /// 매개변수 이름이 적힌 자리 (rest까지)
    pub param_spans: Vec<Span>,
    pub body: Block,
}

#[derive(Debug, Clone)]
pub enum ExprKind {
    // 리터럴
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Nil,
    // 변수
    Ident(String),
    // 컬렉션
    List(Vec<Expr>),
    Map(Vec<(MapKey, Expr)>),
    // 연산
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    // 후위
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
    Index {
        target: Box<Expr>,
        index: Box<Expr>,
    },
    Field {
        target: Box<Expr>,
        name: String,
        /// 이름이 적힌 자리 (식의 span은 대상의 시작이다)
        at: Span,
    },
    /// `x?.이름` — x가 nil이거나 키가 없으면 nil (Phase 68)
    OptField {
        target: Box<Expr>,
        name: String,
        at: Span,
    },
    /// `x?.[키]`
    OptIndex {
        target: Box<Expr>,
        index: Box<Expr>,
    },
    /// 호출 인자·리스트 원소 자리의 `...식` (Phase 68)
    Spread(Box<Expr>),
    /// 호출 인자 자리의 `이름 = 식` (Phase 68)
    NamedArg {
        name: String,
        value: Box<Expr>,
    },
    /// `match 값 { 패턴 [if 조건] => ... }` (Phase 68)
    Match {
        subject: Box<Expr>,
        arms: Vec<MatchArm>,
    },
    /// 식 자리의 `throw 식`·`return [식]`·`break`·`continue` — `find(id) ?? return` (Phase 75). 값을 내지 않고 떠난다
    Leave(Box<Stmt>),
    /// `f"..."` 보간 문자열 (Phase 50): 글자 조각과 `{식[:형식]}` 조각을 이어 붙인 문자열.
    FString(Vec<FStringPart>),
    /// `if c { a } else { b }` 식 (Phase 47). 각 갈래의 마지막 문장(식)이 값. else 필수.
    IfExpr {
        cond: Box<Expr>,
        then: Block,
        else_: Block,
    },
    /// `target[start:end]` — 생략된 경계는 None (Phase 46)
    Slice {
        target: Box<Expr>,
        start: Option<Box<Expr>>,
        end: Option<Box<Expr>>,
    },
    // 함수 / 클로저
    // name: Some("foo") 이면 본문 안에서 재귀 가능 (named fn 디슈가)
    // param_types/ret_type: 선택적 타입 힌트 (런타임 검증, None=미지정).
    // param_types는 params와 길이가 같다.
    /// (나머지 식보다 훨씬 커서 따로 둔다 — 파서 재귀가 스택을 덜 쓴다)
    Function(Box<Function>),
    // 동시성
    Spawn(Box<Expr>),
    // 대입 (target: Ident / Index / Field 만 허용)
    Assign {
        target: Box<Expr>,
        value: Box<Expr>,
    },
    /// 복합 대입 `target op= value` (target: Ident / Index / Field 경로). 경로 키는 한 번만 평가.
    CompoundAssign {
        op: BinaryOp,
        target: Box<Expr>,
        value: Box<Expr>,
    },
}

// =============================================================================
// Pretty Printer
// =============================================================================

pub fn dump_program(prog: &Program) -> String {
    let mut out = String::new();
    for stmt in &prog.stmts {
        dump_stmt(&mut out, stmt, 0);
    }
    out
}

fn indent(n: usize) -> String {
    "  ".repeat(n)
}

fn dump_stmt(out: &mut String, stmt: &Stmt, depth: usize) {
    let pad = indent(depth);
    match &stmt.kind {
        StmtKind::Let { name, ty, value } => {
            let tystr = ty.as_ref().map(|t| format!(": {t}")).unwrap_or_default();
            out.push_str(&format!("{pad}Let {name}{tystr} [{}:{}]\n", stmt.span.line, stmt.span.col));
            dump_expr(out, value, depth + 1);
        }
        StmtKind::LetFields { fields, rest, value } => {
            let names: Vec<String> = fields.iter().map(Pick::to_string).collect();
            let rest = rest.as_ref().map(|r| format!(", ...{r}")).unwrap_or_default();
            let at = stmt.span;
            out.push_str(&format!("{pad}LetFields {{{}{rest}}} [{}:{}]\n", names.join(", "), at.line, at.col));
            dump_expr(out, value, depth + 1);
        }
        StmtKind::LetUnpack { names, rest, value } => {
            let names: Vec<String> = names.iter().map(Item::to_string).collect();
            let rest = rest.as_ref().map(|r| format!(", ...{r}")).unwrap_or_default();
            let at = stmt.span;
            out.push_str(&format!("{pad}LetUnpack [{}{rest}] [{}:{}]\n", names.join(", "), at.line, at.col));
            dump_expr(out, value, depth + 1);
        }
        StmtKind::Expr(expr) => {
            out.push_str(&format!("{pad}ExprStmt [{}:{}]\n", stmt.span.line, stmt.span.col));
            dump_expr(out, expr, depth + 1);
        }
        StmtKind::Return(val) => {
            out.push_str(&format!("{pad}Return [{}:{}]\n", stmt.span.line, stmt.span.col));
            if let Some(v) = val {
                dump_expr(out, v, depth + 1);
            }
        }
        StmtKind::If { cond, then, else_ } => {
            out.push_str(&format!("{pad}If [{}:{}]\n", stmt.span.line, stmt.span.col));
            out.push_str(&format!("{pad}  cond:\n"));
            dump_expr(out, cond, depth + 2);
            out.push_str(&format!("{pad}  then:\n"));
            dump_block(out, then, depth + 2);
            if let Some(el) = else_ {
                out.push_str(&format!("{pad}  else:\n"));
                dump_block(out, el, depth + 2);
            }
        }
        StmtKind::While { cond, body } => {
            out.push_str(&format!("{pad}While [{}:{}]\n", stmt.span.line, stmt.span.col));
            out.push_str(&format!("{pad}  cond:\n"));
            dump_expr(out, cond, depth + 2);
            out.push_str(&format!("{pad}  body:\n"));
            dump_block(out, body, depth + 2);
        }
        StmtKind::For { vars, iter, body } => {
            out.push_str(&format!("{pad}For {} in [{}:{}]\n", vars.join(", "), stmt.span.line, stmt.span.col));
            dump_expr(out, iter, depth + 1);
            out.push_str(&format!("{pad}  body:\n"));
            dump_block(out, body, depth + 2);
        }
        StmtKind::Block(block) => {
            out.push_str(&format!("{pad}Block [{}:{}]\n", stmt.span.line, stmt.span.col));
            dump_block(out, block, depth + 1);
        }
        StmtKind::Parallel(block) => {
            out.push_str(&format!("{pad}Parallel [{}:{}]\n", stmt.span.line, stmt.span.col));
            dump_block(out, block, depth + 1);
        }
        StmtKind::Break => {
            out.push_str(&format!("{pad}Break [{}:{}]\n", stmt.span.line, stmt.span.col));
        }
        StmtKind::Continue => {
            out.push_str(&format!("{pad}Continue [{}:{}]\n", stmt.span.line, stmt.span.col));
        }
        StmtKind::Try { body, catch, finally } => {
            out.push_str(&format!("{pad}Try [{}:{}]\n", stmt.span.line, stmt.span.col));
            out.push_str(&format!("{pad}  body:\n"));
            dump_block(out, body, depth + 2);
            if let Some((var, handler)) = catch {
                out.push_str(&format!("{pad}  catch {}:\n", var.as_deref().unwrap_or("")));
                dump_block(out, handler, depth + 2);
            }
            if let Some(b) = finally {
                out.push_str(&format!("{pad}  finally:\n"));
                dump_block(out, b, depth + 2);
            }
        }
        StmtKind::TypeDecl { name, ty, .. } => {
            out.push_str(&format!("{pad}Type({name}) = {ty} [{}:{}]\n", stmt.span.line, stmt.span.col));
        }
        StmtKind::Throw(expr) => {
            out.push_str(&format!("{pad}Throw [{}:{}]\n", stmt.span.line, stmt.span.col));
            dump_expr(out, expr, depth + 1);
        }
    }
}

fn dump_block(out: &mut String, block: &Block, depth: usize) {
    for stmt in &block.stmts {
        dump_stmt(out, stmt, depth);
    }
}

fn dump_expr(out: &mut String, expr: &Expr, depth: usize) {
    let pad = indent(depth);
    match &expr.kind {
        ExprKind::Int(n) => out.push_str(&format!("{pad}Int({n})\n")),
        ExprKind::Float(n) => out.push_str(&format!("{pad}Float({n})\n")),
        ExprKind::Str(s) => out.push_str(&format!("{pad}Str({s:?})\n")),
        ExprKind::Bool(b) => out.push_str(&format!("{pad}Bool({b})\n")),
        ExprKind::Nil => out.push_str(&format!("{pad}Nil\n")),
        ExprKind::Ident(name) => out.push_str(&format!("{pad}Ident({name})\n")),
        ExprKind::List(items) => {
            out.push_str(&format!("{pad}List[{}]\n", items.len()));
            for item in items {
                dump_expr(out, item, depth + 1);
            }
        }
        ExprKind::Map(entries) => {
            out.push_str(&format!("{pad}Map{{{}}}\n", entries.len()));
            for (key, val) in entries {
                out.push_str(&format!("{pad}  key: {:?}\n", key.as_str()));
                dump_expr(out, val, depth + 2);
            }
        }
        ExprKind::Unary { op, expr } => {
            out.push_str(&format!("{pad}Unary({op})\n"));
            dump_expr(out, expr, depth + 1);
        }
        ExprKind::Binary { op, left, right } => {
            out.push_str(&format!("{pad}Binary({op})\n"));
            dump_expr(out, left, depth + 1);
            dump_expr(out, right, depth + 1);
        }
        ExprKind::Call { callee, args } => {
            out.push_str(&format!("{pad}Call({}args)\n", args.len()));
            dump_expr(out, callee, depth + 1);
            for arg in args {
                dump_expr(out, arg, depth + 1);
            }
        }
        ExprKind::Index { target, index } => {
            out.push_str(&format!("{pad}Index\n"));
            dump_expr(out, target, depth + 1);
            dump_expr(out, index, depth + 1);
        }
        ExprKind::Field { target, name, .. } => {
            out.push_str(&format!("{pad}Field(.{name})\n"));
            dump_expr(out, target, depth + 1);
        }
        ExprKind::OptField { target, name, .. } => {
            out.push_str(&format!("{pad}OptField(?.{name})\n"));
            dump_expr(out, target, depth + 1);
        }
        ExprKind::OptIndex { target, index } => {
            out.push_str(&format!("{pad}OptIndex\n"));
            dump_expr(out, target, depth + 1);
            dump_expr(out, index, depth + 1);
        }
        ExprKind::Spread(e) => {
            out.push_str(&format!("{pad}Spread\n"));
            dump_expr(out, e, depth + 1);
        }
        ExprKind::NamedArg { name, value } => {
            out.push_str(&format!("{pad}NamedArg({name})\n"));
            dump_expr(out, value, depth + 1);
        }
        ExprKind::Leave(s) => dump_stmt(out, s, depth),
        ExprKind::Match { subject, arms } => {
            out.push_str(&format!("{pad}Match\n"));
            dump_expr(out, subject, depth + 1);
            for a in arms {
                out.push_str(&format!("{pad}  arm {}:\n", a.pattern));
                if let Some(g) = &a.guard {
                    out.push_str(&format!("{pad}  if:\n"));
                    dump_expr(out, g, depth + 2);
                }
                dump_block(out, &a.body, depth + 2);
            }
        }
        ExprKind::FString(parts) => {
            out.push_str(&format!("{pad}FString\n"));
            for p in parts {
                match p {
                    FStringPart::Lit(s) => out.push_str(&format!("{pad}  lit: {s:?}\n")),
                    FStringPart::Expr(e, spec) => {
                        out.push_str(&format!(
                            "{pad}  expr{}:\n",
                            spec.as_ref().map(|s| format!(" (:{s})")).unwrap_or_default()
                        ));
                        dump_expr(out, e, depth + 2);
                    }
                }
            }
        }
        ExprKind::IfExpr { cond, then, else_ } => {
            out.push_str(&format!("{pad}IfExpr\n"));
            dump_expr(out, cond, depth + 1);
            out.push_str(&format!("{pad}  then:\n"));
            dump_block(out, then, depth + 2);
            out.push_str(&format!("{pad}  else:\n"));
            dump_block(out, else_, depth + 2);
        }
        ExprKind::Slice { target, start, end } => {
            out.push_str(&format!("{pad}Slice\n"));
            dump_expr(out, target, depth + 1);
            for b in [start, end] {
                match b {
                    Some(e) => dump_expr(out, e, depth + 1),
                    None => out.push_str(&format!("{pad}  <none>\n")),
                }
            }
        }
        ExprKind::Function(f) => {
            let Function { name, params, ret_type, body, .. } = &**f;
            let n = name.as_deref().unwrap_or("<anon>");
            let ret = ret_type.as_ref().map(|t| format!(" -> {t}")).unwrap_or_default();
            out.push_str(&format!("{pad}Function({n})[{}]{ret}\n", params.join(", ")));
            dump_block(out, body, depth + 1);
        }
        ExprKind::Spawn(expr) => {
            out.push_str(&format!("{pad}Spawn\n"));
            dump_expr(out, expr, depth + 1);
        }
        ExprKind::Assign { target, value } => {
            out.push_str(&format!("{pad}Assign\n"));
            dump_expr(out, target, depth + 1);
            dump_expr(out, value, depth + 1);
        }
        ExprKind::CompoundAssign { op, target, value } => {
            out.push_str(&format!("{pad}CompoundAssign({op}=)\n"));
            dump_expr(out, target, depth + 1);
            dump_expr(out, value, depth + 1);
        }
    }
}
