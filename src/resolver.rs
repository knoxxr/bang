// Bang — Phase 4: Resolver (정적 분석 패스)
//
// 실행 전에 수행하는 이름 해석 및 구조적 검사.
// - 변수를 (depth, slot) 쌍으로 해석 → Phase 5 VM 슬롯 준비
// - 미정의 변수, 중복 let, 초기화 전 자기 참조, return 위치 오류 검출
// - 도달 불가 코드 / 미사용 변수 경고 (lint)

use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

use crate::ast::*;
use crate::ast_walk::{walk, Node};
use crate::lexer::token::Span;

// ============================================================================
// Public 타입
// ============================================================================

#[derive(Debug, Clone)]
pub struct ResolveError {
    pub message: String,
    pub span: Span,
}

impl ResolveError {
    fn new(message: impl Into<String>, span: Span) -> Self {
        Self { message: message.into(), span }
    }
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}:{}] 리졸브 오류: {}", self.span.line, self.span.col, self.message)
    }
}

#[derive(Debug, Clone)]
pub struct ResolveWarning {
    pub message: String,
    pub span: Span,
}

impl ResolveWarning {
    fn new(message: impl Into<String>, span: Span) -> Self {
        Self { message: message.into(), span }
    }
}

impl fmt::Display for ResolveWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}:{}] 경고: {}", self.span.line, self.span.col, self.message)
    }
}

/// 변수 참조의 렉시컬 위치.
/// depth = 0: 현재 스코프, 1: 부모, ...
/// slot: 해당 스코프 내 선언 순서 번호
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VarRef {
    pub depth: usize,
    pub slot: usize,
}

/// 이름 해석 결과 테이블
#[derive(Debug, Default)]
pub struct ResolveTable {
    /// Ident 사용 위치(Span) → VarRef
    pub ident_refs: HashMap<Span, VarRef>,
    /// Let 선언 위치(Stmt.span) → slot 번호
    pub let_slots: HashMap<Span, usize>,
}

#[derive(Debug)]
pub struct ResolveResult {
    pub table: ResolveTable,
    pub errors: Vec<ResolveError>,
    pub warnings: Vec<ResolveWarning>,
}

// ============================================================================
// 내부 타입
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VarState {
    /// `let name = <init>` — 선언됐으나 초기화식 평가 전 (two-phase let)
    Declared,
    /// 초기화 완료, 참조 가능
    Defined,
}

#[derive(Debug, Clone)]
struct VarInfo {
    slot: usize,
    state: VarState,
    used: bool,
    span: Span,
    /// fn 리터럴 직접 바인딩(다시 대입되지 않는 것)·내장 함수면 받는 인자의 모양
    arity: Option<Arity>,
}

/// 결과를 버리면 아무 효과가 없는 빌트인 (값 의미론: 인자를 바꾸지 않고 새 값을 돌려준다).
/// 문장으로 단독 호출되면 경고, 메서드 문법(`xs.push(v)`)이면 VM이 에러를 낸다.
pub const PURE_BUILTINS: &[&str] = &[
    "push",
    "pop",
    "sort",
    "sort_by",
    "reverse",
    "unique",
    "merge",
    "replace",
    "upper",
    "lower",
    "trim",
    "trim_start",
    "trim_end",
    "slice",
    "map",
    "filter",
    "flat",
    "repeat",
    "union",
    "intersect",
    "difference",
];

/// 받는 인자의 모양.
#[derive(Debug, Clone)]
pub(crate) struct Arity {
    pub(crate) min: usize,
    /// None = 제한 없음 (`...나머지`)
    pub(crate) max: Option<usize>,
    /// 매개변수 이름 (내장 함수는 None — 이름 있는 인자를 받지 않는다)
    pub(crate) names: Option<Rc<[String]>>,
}

impl Arity {
    /// 이 인자들로 부를 수 없으면 까닭과 자리.
    pub(crate) fn problem(&self, who: &str, args: &[Expr], span: Span) -> Option<(String, Span)> {
        if args.iter().any(|x| matches!(x.kind, ExprKind::Spread(_))) {
            return None;
        }
        let named: Vec<(&str, Span)> = args
            .iter()
            .filter_map(|x| {
                if let ExprKind::NamedArg { name, .. } = &x.kind {
                    Some((name.as_str(), x.span))
                } else {
                    None
                }
            })
            .collect();
        if !named.is_empty() {
            let Some(params) = &self.names else {
                let msg = format!("{who}(): 내장 함수는 이름 있는 인자를 받지 않습니다 — 순서대로 넘기세요");
                return Some((msg, named[0].1));
            };
            let positional = args.len() - named.len();
            for (i, (n, at)) in named.iter().enumerate() {
                let msg = match params.iter().position(|p| p == n) {
                    None => crate::types::no_param(who, n, params.iter().map(|p| &**p)),
                    Some(p) if p < positional || named[..i].iter().any(|(m, _)| m == n) => {
                        format!("{who}(): 매개변수 '{n}'에 값이 두 번 전달됨")
                    }
                    Some(_) => continue,
                };
                return Some((msg, *at));
            }
            let missing = params.iter().take(self.min).skip(positional).find(|p| !named.iter().any(|(n, _)| n == p));
            if let Some(p) = missing {
                let msg = format!("{who}(): 매개변수 '{p}'에 값이 전달되지 않음");
                return Some((msg, span));
            }
        }
        if args.len() < self.min || self.max.is_some_and(|m| args.len() > m) {
            let need = match self.max {
                Some(m) if m == self.min => format!("{m}개"),
                Some(m) => format!("{}~{m}개", self.min),
                None => format!("{}개 이상", self.min),
            };
            let msg = format!("인자 수 불일치: {who}()는 인자 {need}가 필요한데 {}개를 받음", args.len());
            return Some((msg, span));
        }
        None
    }
}

fn fn_arity(params: &[String], defaults: &[Option<Expr>], rest: Option<&str>) -> Arity {
    let names: Vec<String> = params.iter().cloned().chain(rest.map(String::from)).collect();
    let min = defaults.iter().take_while(|d| d.is_none()).count().min(params.len());
    Arity { min, max: rest.is_none().then_some(params.len()), names: Some(names.into()) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameKind {
    /// 내장 함수 전용 프레임 — 사용자 전역 스코프 아래에 위치
    Builtin,
    Global,
    Block,
    Function,
    Parallel,
}

#[derive(Debug)]
struct ScopeFrame {
    kind: FrameKind,
    vars: Vec<(String, VarInfo)>,
}

impl ScopeFrame {
    fn new(kind: FrameKind) -> Self {
        Self { kind, vars: Vec::new() }
    }

    fn find(&self, name: &str) -> Option<&VarInfo> {
        self.vars.iter().rev().find(|(n, _)| n == name).map(|(_, i)| i)
    }

    fn find_mut(&mut self, name: &str) -> Option<&mut VarInfo> {
        self.vars.iter_mut().rev().find(|(n, _)| n == name).map(|(_, i)| i)
    }
}

// ============================================================================
// Resolver
// ============================================================================

struct Resolver {
    scopes: Vec<ScopeFrame>,
    /// 현재 함수 중첩 깊이. 0 = 전역.
    fn_depth: usize,
    /// spawn 식 직계 하위에 있으면 true
    in_spawn_direct: bool,
    /// spawn 진입 시점의 scopes.len() — 이 인덱스 미만 프레임에 Assign = 오류
    spawn_scope_depth: usize,
    errors: Vec<ResolveError>,
    warnings: Vec<ResolveWarning>,
    table: ResolveTable,
    /// 전역에서 본문 해석 전에 미리 선언된 함수 이름들(전방 참조·상호 재귀 허용).
    /// 이 이름의 Let은 본문 해석 시 재선언을 건너뛴다.
    global_prescan: std::collections::HashSet<String>,
    /// 최상위 `type` 선언의 이름들
    types: std::collections::HashSet<String>,
    /// 어디선가 다시 대입되는 이름 — 이런 변수의 인자 수는 알 수 없다
    assigned: std::collections::HashSet<String>,
    /// 값으로 쓰이는 마지막 문장들 (식으로 쓴 if·match의 갈래 끝)
    tails: std::collections::HashSet<Span>,
    /// try 본문 안인가 — 여기서는 에러가 나는지 보려고 식만 적기도 한다
    trying: bool,
}

impl Resolver {
    fn new() -> Self {
        Self {
            scopes: Vec::new(),
            fn_depth: 0,
            in_spawn_direct: false,
            spawn_scope_depth: 0,
            errors: Vec::new(),
            warnings: Vec::new(),
            table: ResolveTable::default(),
            global_prescan: std::collections::HashSet::new(),
            types: std::collections::HashSet::new(),
            assigned: std::collections::HashSet::new(),
            tails: std::collections::HashSet::new(),
            trying: false,
        }
    }

    // --- 스코프 관리 ---

    fn push_scope(&mut self, kind: FrameKind) {
        self.scopes.push(ScopeFrame::new(kind));
    }

    /// 스코프 종료. warn_unused=true 이면 `_` 로 시작하지 않는 미사용 변수 경고.
    fn pop_scope(&mut self, warn_unused: bool) {
        if let Some(frame) = self.scopes.pop() {
            if warn_unused && frame.kind != FrameKind::Global && frame.kind != FrameKind::Builtin {
                for (name, info) in &frame.vars {
                    if !info.used && !name.starts_with('_') {
                        self.warnings.push(ResolveWarning::new(format!("사용되지 않은 변수: '{name}'"), info.span));
                    }
                }
            }
        }
    }

    /// 현재 스코프에 변수 선언(Declared 상태). 중복이면 오류 후 None.
    fn declare(&mut self, name: &str, span: Span) -> Option<usize> {
        let frame = self.scopes.last_mut().expect("스코프 스택이 비어있음");
        if frame.find(name).is_some() {
            self.errors.push(ResolveError::new(format!("'{name}' 이(가) 같은 스코프에서 이미 선언됨"), span));
            return None;
        }
        let slot = frame.vars.len();
        frame
            .vars
            .push((name.to_string(), VarInfo { slot, state: VarState::Declared, used: false, span, arity: None }));
        Some(slot)
    }

    /// 현재 스코프의 변수를 Defined 상태로 전환.
    fn define(&mut self, name: &str) {
        if let Some(frame) = self.scopes.last_mut() {
            if let Some(info) = frame.find_mut(name) {
                info.state = VarState::Defined;
            }
        }
    }

    /// 현재 스코프의 변수에 arity 저장.
    fn set_arity(&mut self, name: &str, arity: Arity) {
        if self.assigned.contains(name) {
            return;
        }
        if let Some(frame) = self.scopes.last_mut() {
            if let Some(info) = frame.find_mut(name) {
                info.arity = Some(arity);
            }
        }
    }

    /// 이름을 스코프 스택에서 검색.
    /// 반환: (depth, slot, frame_abs_index)
    ///   depth: 현재 스코프로부터의 거리 (0=현재)
    ///   frame_abs_index: self.scopes 내 절대 인덱스
    fn lookup_raw(&self, name: &str) -> Option<(usize, usize, usize)> {
        let top = self.scopes.len();
        for (rev_idx, frame) in self.scopes.iter().rev().enumerate() {
            if let Some(info) = frame.find(name) {
                let frame_abs = top - 1 - rev_idx;
                return Some((rev_idx, info.slot, frame_abs));
            }
        }
        None
    }

    /// 스코프 체인에서 해당 이름의 used 플래그를 true로 설정.
    fn mark_used(&mut self, name: &str) {
        for frame in self.scopes.iter_mut().rev() {
            if let Some(info) = frame.find_mut(name) {
                info.used = true;
                return;
            }
        }
    }

    // --- 해석 진입점 ---

    fn resolve_program(&mut self, prog: &Program) {
        // 내장 함수 스코프(아래) + 사용자 전역 스코프(위)를 분리
        // 사용자가 let keys = [...] 처럼 내장 이름을 재선언해도 충돌 없음
        self.push_scope(FrameKind::Builtin);
        self.register_builtins();
        self.push_scope(FrameKind::Global);
        self.assigned = crate::ast_walk::assigned_names(&prog.stmts);
        self.declare_types(&prog.stmts);
        // 전방 참조·상호 재귀 허용: 최상위 "함수" 바인딩을 본문 해석 전에 미리 선언한다.
        // (값 바인딩은 제외 — 초기화 순서상 런타임에 Nil을 읽는 함정을 피하려고 함수만.)
        for stmt in &prog.stmts {
            if let StmtKind::Let { name, value, .. } = &stmt.kind {
                // arity는 파라미터 수로 직접 계산한다 — 본문을 여기서 해석하면
                // 아직 prescan 안 된 이름을 못 찾으므로, 본문 해석은 아래 resolve_stmts로 미룬다.
                if let ExprKind::Function(f) = &value.kind {
                    let Function { params, param_defaults, rest, .. } = &**f;
                    if let Some(slot) = self.declare(name, stmt.span) {
                        self.define(name);
                        self.table.let_slots.insert(stmt.span, slot);
                        self.set_arity(name, fn_arity(params, param_defaults, rest.as_ref().map(|r| &*r.0)));
                        self.global_prescan.insert(name.clone());
                    }
                }
            }
        }
        self.resolve_stmts(&prog.stmts);
        self.pop_scope(false); // Global: 미사용 경고 없음
        self.pop_scope(false); // Builtin: 미사용 경고 없음
    }

    /// 내장 함수들을 전역 스코프에 등록 (단일 테이블 crate::stdlib::BUILTINS에서 이름·인자 수).
    fn register_builtins(&mut self) {
        let frame = self.scopes.last_mut().unwrap();
        for b in crate::stdlib::BUILTINS {
            let slot = frame.vars.len();
            frame.vars.push((
                b.name.to_string(),
                VarInfo {
                    slot,
                    state: VarState::Defined,
                    used: true,
                    span: Span::new(0, 0),
                    arity: Some(Arity {
                        min: b.min as usize,
                        max: (b.max != crate::stdlib::MANY).then_some(b.max as usize),
                        names: None,
                    }),
                },
            ));
        }
    }

    /// 최상위 `type` 선언을 미리 등록한다 (순서와 상관없이 쓸 수 있고, 서로를 가리킬 수 있다).
    fn declare_types(&mut self, stmts: &[Stmt]) {
        let mut decls: Vec<(&str, &TypeExpr, Span)> = Vec::new();
        for s in stmts {
            if let StmtKind::TypeDecl { name, ty, .. } = &s.kind {
                if self.declare(name, s.span).is_some() {
                    self.define(name);
                    self.types.insert(name.clone());
                    decls.push((name, ty, s.span));
                }
            }
        }
        if let Some((name, span)) = crate::types::endless(&decls) {
            self.errors.push(ResolveError::new(format!("타입 '{name}'이(가) 자기 자신으로만 정의됨"), span));
        }
    }

    /// 타입 표기 안의 이름을 확인한다.
    fn resolve_type(&mut self, t: &TypeExpr) {
        crate::ast_walk::walk(crate::ast_walk::Node::Type(t), &mut |n| {
            let crate::ast_walk::Node::Type(t) = n else { return true };
            match &t.kind {
                TypeKind::Name(n) if self.lookup_raw(n).is_none_or(|(_, _, frame)| frame == 0) => {
                    let near = || crate::types::nearest(n, self.types.iter().map(String::as_str));
                    let hint = match (crate::types::suggest(n), near()) {
                        (Some(s), _) => format!(" — bang에서는 '{s}'"),
                        (_, Some(s)) => format!(" — '{s}'을(를) 쓰려던 것 아닌가요?"),
                        _ => String::new(),
                    };
                    self.errors.push(ResolveError::new(format!("알 수 없는 타입: '{n}'{hint}"), t.span));
                }
                TypeKind::Name(n) if self.types.contains(n) => self.mark_used(n),
                TypeKind::Name(n) | TypeKind::Member(n, _) => {
                    self.resolve_ident(n, t.span);
                    if self.lookup_raw(n).is_some_and(|(_, _, frame)| frame > 1) {
                        let msg = format!("타입 '{t}': 타입은 파일 최상위에서 선언하거나 import한 것만 쓸 수 있습니다");
                        self.errors.push(ResolveError::new(msg, t.span));
                    }
                }
                _ => {}
            }
            true
        });
    }

    /// 새 스코프에 이미 정의된 이름을 넣는다 (매개변수·순회 변수·패턴 변수).
    fn bind(&mut self, name: &str, span: Span, used: bool) {
        if let Some(frame) = self.scopes.last_mut() {
            let slot = frame.vars.len();
            let info = VarInfo { slot, state: VarState::Defined, used, span, arity: None };
            frame.vars.push((name.to_string(), info));
        }
    }

    fn resolve_pattern(&mut self, p: &Pattern) {
        match &p.kind {
            PatternKind::Typed(_, t) => self.resolve_type(t),
            PatternKind::List { items, .. } => items.iter().for_each(|x| self.resolve_pattern(x)),
            PatternKind::Map { entries, .. } => entries.iter().for_each(|(_, x)| self.resolve_pattern(x)),
            PatternKind::Or(ps) => ps.iter().for_each(|x| self.resolve_pattern(x)),
            PatternKind::Wild | PatternKind::Bind(_) | PatternKind::Lit(_) => {}
        }
    }

    /// true = 모든 갈래가 항상 return.
    fn resolve_match(&mut self, subject: &Expr, arms: &[MatchArm]) -> bool {
        self.resolve_expr(subject);
        let mut returns = true;
        let mut closed = false;
        for arm in arms {
            if closed {
                self.warnings
                    .push(ResolveWarning::new("앞 갈래가 모든 값에 맞아서 이 갈래에는 도달할 수 없음", arm.span));
            }
            self.push_scope(FrameKind::Block);
            self.resolve_pattern(&arm.pattern);
            let binds = arm.pattern.binds();
            for (i, (name, span)) in binds.iter().enumerate() {
                if binds[..i].iter().any(|(n, _)| n == name) {
                    self.errors.push(ResolveError::new(format!("패턴 안에 이름 '{name}'이(가) 두 번 나옴"), *span));
                }
                self.bind(name, *span, false);
            }
            if let Some(g) = &arm.guard {
                self.resolve_expr(g);
            }
            returns &= self.resolve_block(&arm.body);
            self.pop_scope(true);
            closed |= arm.guard.is_none() && arm.pattern.is_catch_all();
        }
        returns
    }

    /// 문장 목록 해석. true = 이 경로가 항상 return.
    fn resolve_stmts(&mut self, stmts: &[Stmt]) -> bool {
        let mut always_returns = false;
        for stmt in stmts {
            if always_returns {
                self.warnings.push(ResolveWarning::new("return 이후 도달 불가 코드", stmt.span));
            }
            let returns = self.resolve_stmt(stmt);
            if returns {
                always_returns = true;
            }
        }
        always_returns
    }

    /// 블록을 새 Block 스코프로 래핑해 해석. true = 항상 return.
    fn resolve_block(&mut self, block: &Block) -> bool {
        self.push_scope(FrameKind::Block);
        let r = self.resolve_stmts(&block.stmts);
        self.pop_scope(true);
        r
    }

    /// 문장 해석. true = 이 문장이 반드시 return.
    fn resolve_stmt(&mut self, stmt: &Stmt) -> bool {
        match &stmt.kind {
            StmtKind::TypeDecl { ty, .. } => {
                let frame = self.scopes.last().map(|f| f.kind);
                if frame != Some(FrameKind::Global) {
                    self.errors.push(ResolveError::new("type 선언은 파일 최상위에서만 할 수 있습니다", stmt.span));
                }
                self.resolve_type(ty);
                false
            }

            StmtKind::Let { name, value, ty } => {
                if let Some(t) = ty {
                    self.resolve_type(t);
                }
                // 전역에서 이미 prescan으로 선언·정의된 함수 이름은 재선언을 건너뛰고
                // 본문만 해석한다(전방 참조·상호 재귀 허용).
                if self.fn_depth == 0 && self.global_prescan.contains(name) {
                    self.resolve_expr(value);
                    return false;
                }
                // two-phase: declare → 초기화식 해석 → define
                let slot = self.declare(name, stmt.span);
                let arity = self.resolve_expr_arity(value);
                if let Some(s) = slot {
                    self.define(name);
                    self.table.let_slots.insert(stmt.span, s);
                    if let Some(a) = arity {
                        self.set_arity(name, a);
                    }
                }
                false
            }

            StmtKind::LetUnpack { .. } | StmtKind::LetFields { .. } => {
                let (names, value): (Vec<&String>, &Expr) = match &stmt.kind {
                    StmtKind::LetUnpack { names, rest, value } => {
                        names.iter().filter_map(|n| n.default.as_ref()).for_each(|d| self.resolve_expr(d));
                        (names.iter().map(|n| &n.name).chain(rest).collect(), value)
                    }
                    StmtKind::LetFields { fields, rest, value } => {
                        fields.iter().filter_map(|p| p.default.as_ref()).for_each(|d| self.resolve_expr(d));
                        (fields.iter().map(|p| &p.name).chain(rest).collect(), value)
                    }
                    _ => return false,
                };
                self.resolve_expr(value);
                for name in names {
                    if let Some(s) = self.declare(name, stmt.span) {
                        self.define(name);
                        // 같은 span에 여러 이름 — 슬롯 기록은 첫 이름만 (VM 컴파일러는 자체 할당)
                        self.table.let_slots.entry(stmt.span).or_insert(s);
                    }
                }
                false
            }

            StmtKind::Expr(Expr { kind: ExprKind::Match { subject, arms }, .. }) => self.resolve_match(subject, arms),

            StmtKind::Expr(expr) => {
                self.resolve_expr(expr);
                if !self.tails.contains(&stmt.span) {
                    self.warn_discarded(expr);
                }
                false
            }

            StmtKind::Return(val) => {
                if self.fn_depth == 0 {
                    self.errors.push(ResolveError::new("함수 외부에서 return 사용", stmt.span));
                }
                if let Some(v) = val {
                    if matches!(v.kind, ExprKind::Spawn(_)) {
                        // `xs.map(x => spawn f(x))` — 함수는 제 자식을 기다린 뒤에 끝나므로 하나씩 차례로 돈다
                        let m = "함수는 자식 작업을 기다린 뒤에 끝나므로 이 spawn은 동시에 돌지 않음 — 여럿을 함께 돌리려면 `parallel_map(xs, f)`";
                        self.warnings.push(ResolveWarning::new(m, v.span));
                    }
                    self.resolve_expr(v);
                }
                true
            }

            StmtKind::If { cond, then, else_ } => {
                self.resolve_expr(cond);
                let then_ret = self.resolve_block(then);
                let else_ret = match else_ {
                    Some(el) => self.resolve_block(el),
                    None => false,
                };
                then_ret && else_ret
            }

            StmtKind::While { cond, body } => {
                self.resolve_expr(cond);
                self.resolve_block(body);
                false
            }

            StmtKind::For { vars, iter, body } => {
                self.resolve_expr(iter);
                // 루프 변수(들)를 body와 같은 새 스코프에 선언
                self.push_scope(FrameKind::Block);
                for var in vars {
                    self.bind(var, stmt.span, false);
                }
                self.resolve_stmts(&body.stmts);
                self.pop_scope(true);
                false
            }

            StmtKind::Block(block) => self.resolve_block(block),

            StmtKind::Parallel(block) => {
                self.push_scope(FrameKind::Parallel);
                let r = self.resolve_stmts(&block.stmts);
                self.pop_scope(true);
                r
            }

            StmtKind::Break | StmtKind::Continue => false,

            StmtKind::Try { body, catch, finally } => {
                let outer = std::mem::replace(&mut self.trying, true);
                let mut returns = self.resolve_block(body);
                self.trying = outer;
                if let Some((var, handler)) = catch {
                    // catch 변수는 handler와 같은 새 스코프에 선언 (쓰지 않아도 경고하지 않는다)
                    self.push_scope(FrameKind::Block);
                    if let Some(v) = var {
                        self.bind(v, stmt.span, true);
                    }
                    returns &= self.resolve_stmts(&handler.stmts);
                    self.pop_scope(true);
                }
                if let Some(b) = finally {
                    returns |= self.resolve_block(b);
                }
                returns
            }

            StmtKind::Throw(expr) => {
                self.resolve_expr(expr);
                false
            }
        }
    }

    /// 식 해석 (arity 반환 없음).
    fn resolve_expr(&mut self, expr: &Expr) {
        self.resolve_expr_arity(expr);
    }

    /// 식 해석. fn 리터럴이면 Some(arity), 그 외 None.
    fn resolve_expr_arity(&mut self, expr: &Expr) -> Option<Arity> {
        match &expr.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Nil => None,

            ExprKind::Ident(name) => self.resolve_ident(name, expr.span),

            ExprKind::List(items) => {
                for item in items {
                    self.resolve_expr(item);
                }
                None
            }

            ExprKind::Map(entries) => {
                for (key, val) in entries {
                    if let MapKey::Computed(k) = key {
                        self.resolve_expr(k);
                    }
                    self.resolve_expr(val);
                }
                None
            }

            ExprKind::Spread(inner) | ExprKind::NamedArg { value: inner, .. } => {
                self.resolve_expr(inner);
                None
            }

            ExprKind::Match { subject, arms } => {
                arms.iter().for_each(|a| self.mark_tail(&a.body));
                self.resolve_match(subject, arms);
                None
            }

            ExprKind::Unary { expr: inner, .. } => {
                self.resolve_expr(inner);
                None
            }

            ExprKind::Binary { left, right, .. } => {
                self.resolve_expr(left);
                self.resolve_expr(right);
                None
            }

            ExprKind::Call { callee, args } => {
                for arg in args {
                    self.resolve_expr(arg);
                }
                let callee_arity = self.resolve_expr_arity(callee);

                // 리터럴 비함수 호출 검사
                match &callee.kind {
                    ExprKind::Int(_)
                    | ExprKind::Float(_)
                    | ExprKind::Bool(_)
                    | ExprKind::Str(_)
                    | ExprKind::Nil
                    | ExprKind::List(_)
                    | ExprKind::Map(_) => {
                        self.errors.push(ResolveError::new("함수가 아닌 값을 호출했습니다", expr.span));
                    }
                    _ => {}
                }

                if let Some(a) = callee_arity {
                    self.check_args(&a, callee, args, expr.span);
                }
                None
            }

            ExprKind::Index { target, index } | ExprKind::OptIndex { target, index } => {
                self.resolve_expr(target);
                self.resolve_expr(index);
                None
            }

            ExprKind::Field { target, .. } | ExprKind::OptField { target, .. } => {
                self.resolve_expr(target);
                None
            }

            ExprKind::FString(parts) => {
                for p in parts {
                    if let crate::ast::FStringPart::Expr(e, _) = p {
                        self.resolve_expr(e);
                    }
                }
                None
            }

            ExprKind::IfExpr { cond, then, else_ } => {
                self.resolve_expr(cond);
                for b in [then, else_] {
                    self.mark_tail(b);
                    self.resolve_block(b);
                }
                None
            }

            ExprKind::Slice { target, start, end } => {
                self.resolve_expr(target);
                for e in [start, end].into_iter().flatten() {
                    self.resolve_expr(e);
                }
                None
            }

            ExprKind::Function(f) => {
                let Function { name, params, param_types, param_defaults, ret_type, rest, body, param_spans, .. } =
                    &**f;
                let arity = fn_arity(params, param_defaults, rest.as_ref().map(|r| &*r.0));
                let rest_type = rest.iter().filter_map(|(_, t)| t.as_ref());
                for t in param_types.iter().flatten().chain(rest_type).chain(ret_type) {
                    self.resolve_type(t);
                }
                self.push_scope(FrameKind::Function);
                self.fn_depth += 1;
                let trying = std::mem::take(&mut self.trying);

                // 함수 경계 진입 시 spawn 컨텍스트 초기화
                let saved_spawn = self.in_spawn_direct;
                let saved_spawn_depth = self.spawn_scope_depth;
                self.in_spawn_direct = false;

                // 파라미터 등록 (Defined 상태)
                // 이름 없는 함수의 매개변수는 부르는 쪽이 정한 것이라 쓰지 않아도 알리지 않는다 (`req => "안녕"`)
                for (i, param) in params.iter().chain(rest.iter().map(|(n, _)| n)).enumerate() {
                    self.bind(param, param_spans.get(i).copied().unwrap_or(body.span), name.is_none());
                }

                // 기본값 식: 매개변수가 보이는 함수 스코프에서 해석 (호출 시 평가)
                for d in param_defaults.iter().flatten() {
                    self.resolve_expr(d);
                }

                // named fn: 외부 스코프에서 해당 이름을 used로 표시
                // 재귀 참조는 depth≥1 에서 발생하므로 자기 참조 오류 없음
                if let Some(fname) = name {
                    let frames = self.scopes.len();
                    if frames >= 2 {
                        let parent_idx = frames - 2;
                        if let Some(info) = self.scopes[parent_idx].find_mut(fname) {
                            info.used = true;
                        }
                    }
                }

                self.resolve_stmts(&body.stmts);

                self.in_spawn_direct = saved_spawn;
                self.spawn_scope_depth = saved_spawn_depth;
                self.trying = trying;
                self.fn_depth -= 1;
                self.pop_scope(true);
                Some(arity)
            }

            ExprKind::Leave(s) => {
                self.resolve_stmt(s);
                None
            }

            ExprKind::Spawn(inner) => {
                let mut leave = None;
                walk(Node::Expr(inner), &mut |n| match n {
                    Node::Expr(Expr { kind: ExprKind::Leave(s), .. }) if !matches!(s.kind, StmtKind::Throw(_)) => {
                        leave = Some(s.span);
                        false
                    }
                    Node::Expr(Expr { kind: ExprKind::Function(_), .. }) => false,
                    _ => true,
                });
                if let Some(at) = leave {
                    let msg = "spawn하는 식 안에서는 return·break·continue를 쓸 수 없습니다 — 다른 작업에서 실행됩니다";
                    self.errors.push(ResolveError::new(msg, at));
                }
                let saved_spawn = self.in_spawn_direct;
                let saved_spawn_depth = self.spawn_scope_depth;
                self.in_spawn_direct = true;
                self.spawn_scope_depth = self.scopes.len();
                self.resolve_expr(inner);
                self.in_spawn_direct = saved_spawn;
                self.spawn_scope_depth = saved_spawn_depth;
                None
            }

            ExprKind::Assign { target, value } => {
                self.resolve_expr(value);
                self.resolve_assign_target(target);
                None
            }

            ExprKind::CompoundAssign { target, value, .. } => {
                self.resolve_expr(value);
                self.resolve_assign_target(target);
                None
            }
        }
    }

    /// 받는 모양을 아는 함수에 넘긴 인자를 검사한다.
    fn check_args(&mut self, a: &Arity, callee: &Expr, args: &[Expr], span: Span) {
        let who = if let ExprKind::Ident(n) = &callee.kind { n.as_str() } else { "이름 없는 함수" };
        self.errors.extend(a.problem(who, args, span).map(|(m, at)| ResolveError::new(m, at)));
    }

    /// 이 블록의 마지막 문장은 값으로 쓰인다.
    fn mark_tail(&mut self, block: &Block) {
        let Some(last) = block.stmts.last() else { return };
        self.tails.insert(last.span);
        match &last.kind {
            StmtKind::Expr(Expr { kind: ExprKind::Match { arms, .. }, .. }) => {
                arms.iter().for_each(|a| self.mark_tail(&a.body));
            }
            StmtKind::If { then, else_, .. } => {
                self.mark_tail(then);
                else_.iter().for_each(|b| self.mark_tail(b));
            }
            _ => {}
        }
    }

    /// 아무 일도 하지 않는 문장이면 경고: 값만 만드는 식(`x => { x + 1 }`, `a == 1`)과,
    /// 새 값을 돌려줄 뿐인 빌트인(`push(xs, 1)` — Python의 xs.append 습관, Phase 47).
    fn warn_discarded(&mut self, expr: &Expr) {
        use ExprKind::*;
        let msg = match &expr.kind {
            Call { .. } => return self.warn_discarded_pure(expr),
            _ if self.trying => return,
            Binary { op: BinaryOp::Eq, .. } => "비교한 결과가 버려짐 — 대입하려면 `=`를 쓰세요",
            Str(_) => "이 글은 아무 일도 하지 않음 — 설명은 `//` 주석으로 쓰세요",
            Binary { op: BinaryOp::And | BinaryOp::Or | BinaryOp::Coalesce, .. } => return,
            Int(_)
            | Float(_)
            | Bool(_)
            | Ident(_)
            | List(_)
            | Map(_)
            | Unary { .. }
            | Binary { .. }
            | Index { .. }
            | Field { .. }
            | OptField { .. }
            | OptIndex { .. }
            | Slice { .. }
            | FString(_)
            | Function(_) => "이 식의 값이 버려짐 — 함수의 결과로 돌려주려면 `return`을 붙이세요",
            _ => return,
        };
        self.warnings.push(ResolveWarning::new(msg, expr.span));
    }

    fn warn_discarded_pure(&mut self, expr: &Expr) {
        let ExprKind::Call { callee, .. } = &expr.kind else { return };
        let ExprKind::Ident(name) = &callee.kind else { return };
        if !PURE_BUILTINS.contains(&name.as_str()) {
            return;
        }
        // 사용자가 같은 이름을 재정의했다면(빌트인 스코프가 아니면) 경고하지 않는다
        if !matches!(self.lookup_raw(name), Some((_, _, 0))) {
            return;
        }
        self.warnings.push(ResolveWarning::new(
            format!(
                "'{name}'의 결과가 버려짐 — {name}은(는) 새 값을 돌려줄 뿐 인자를 바꾸지 않습니다 \
                     (예: xs = {name}(xs, ...) 또는 xs += [v])"
            ),
            expr.span,
        ));
    }

    fn undefined(&mut self, name: &str, span: Span) {
        let known = self.scopes.iter().rev().flat_map(|f| f.vars.iter().map(|(n, _)| n.as_str()));
        let hint = match crate::types::nearest(name, known) {
            Some(n) => format!(" — '{n}'을(를) 쓰려던 것 아닌가요?"),
            None => String::new(),
        };
        self.errors.push(ResolveError::new(format!("정의되지 않은 변수: '{name}'{hint}"), span));
    }

    /// Ident 조회 + VarRef 기록.
    fn resolve_ident(&mut self, name: &str, span: Span) -> Option<Arity> {
        match self.lookup_raw(name) {
            None => {
                self.undefined(name, span);
                None
            }
            Some((depth, slot, frame_abs)) => {
                let state = self.scopes[frame_abs].find(name).map(|i| i.state);
                let arity = self.scopes[frame_abs].find(name).and_then(|i| i.arity.clone());

                // 자기 참조: 같은 스코프, Declared 상태 → 초기화 전 참조
                if state == Some(VarState::Declared) && depth == 0 {
                    self.errors.push(ResolveError::new(format!("'{name}' 은(는) 초기화 전에 참조됩니다"), span));
                    return None;
                }

                self.mark_used(name);
                self.table.ident_refs.insert(span, VarRef { depth, slot });
                arity
            }
        }
    }

    /// 대입 대상(Ident / Index / Field) 해석. spawn 직계 시 외부 변수 대입 검사.
    fn resolve_assign_target(&mut self, target: &Expr) {
        match &target.kind {
            ExprKind::Ident(name) => match self.lookup_raw(name) {
                None => {
                    self.undefined(name, target.span);
                }
                Some((depth, slot, frame_abs)) => {
                    if self.in_spawn_direct && frame_abs < self.spawn_scope_depth {
                        self.errors.push(ResolveError::new(
                            format!("spawn 식 안에서 바깥 변수 '{name}'에 직접 대입할 수 없습니다"),
                            target.span,
                        ));
                    }
                    self.mark_used(name);
                    self.table.ident_refs.insert(target.span, VarRef { depth, slot });
                }
            },
            ExprKind::Index { target: inner, index } => {
                self.resolve_assign_target(inner);
                self.resolve_expr(index);
            }
            ExprKind::Field { target: inner, .. } => {
                self.resolve_assign_target(inner);
            }
            _ => {
                self.errors.push(ResolveError::new("대입 대상이 유효하지 않습니다", target.span));
            }
        }
    }
}

// ============================================================================
// 공개 진입점
// ============================================================================

/// AST 전체를 정적 분석한다.
/// 오류가 있으면 result.errors 에 모아 반환한다 (첫 오류에서 중단하지 않음).
pub fn resolve(prog: &Program) -> ResolveResult {
    let mut resolver = Resolver::new();
    resolver.resolve_program(prog);
    ResolveResult { table: resolver.table, errors: resolver.errors, warnings: resolver.warnings }
}
