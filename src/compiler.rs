//! AST → 레지스터 명령 (Phase 67).
//!
//! # 변수가 사는 곳
//! - **레지스터**: 어떤 중첩 함수도 붙잡지 않는 지역 변수. 명령이 바로 피연산자로 쓴다.
//! - **셀**: 중첩 함수가 이름을 언급하는 지역 변수. `let`이 실행될 때마다 새 셀이 생기므로 반복문 안에서
//!   만든 클로저들은 저마다 자기 변수를 갖는다.
//! - **전역**: 최상위 `let` 중 함수가 언급하는 것. 한 번만 대입되면 잠금 없이 읽는 상수 슬롯이 된다.
//!   함수가 언급하지 않는 최상위 변수는 최상위 코드의 레지스터에 살다가 끝날 때 전역으로 내보낸다(import용).
//!
//! # 레지스터 배정
//! 임시 값은 스택처럼 `next`에서 자란다. 식 컴파일 함수는 끝날 때 `next`를 시작할 때로 되돌린다
//! (결과 레지스터를 돌려주는 `any`만 예외 — 호출한 쪽이 되돌린다).
//! `expr(e, dst, fresh)`의 fresh는 "dst를 계산 중에 마음대로 써도 되는가"다. 이미 있는 변수에 대입할 때는
//! false이며, 그때는 마지막 명령 하나만 dst를 쓴다 — 계산 도중 에러가 나도 변수는 옛 값을 유지한다.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::ast::*;
use crate::ast_walk::{assign_root, assigns, children, mentions, walk, Node};
use crate::lexer::token::Span;
use crate::omap::{Key, OrderedMap};
use crate::op::{Arith, Cmp, Op, PathOp, VarKind};
use crate::ops;
use crate::stdlib::builtin_index;
use crate::value::{CompiledFn, MethodSite, ModuleShape, Str, StrObj, UpvalDesc, VmValue};

// ============================================================================
// 에러
// ============================================================================

#[derive(Debug, Clone)]
pub struct CompileError {
    pub message: String,
    pub span: Span,
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}:{}] 컴파일 오류: {}", self.span.line, self.span.col, self.message)
    }
}

// ============================================================================
// 함수별 상태
// ============================================================================

struct Local {
    name: String,
    reg: u16,
    cell: bool,
}

/// 지금 컴파일 중인 지점을 둘러싼 블록들 — return/break/continue가 빠져나갈 때 할 일을 안다.
enum Block_ {
    /// 지역 변수 스코프 (locals의 시작 위치)
    Scope(usize),
    /// 활성화된 try 핸들러
    Try,
    Parallel,
    Loop {
        breaks: Vec<usize>,
        continues: Vec<usize>,
    },
}

struct FnCtx {
    name: Option<String>,
    params: Vec<String>,
    arity: usize,
    min_arity: usize,
    code: Vec<Op>,
    spans: Vec<Span>,
    tops: Vec<u16>,
    consts: Vec<VmValue>,
    const_index: HashMap<ConstKey, u32>,
    methods: Vec<MethodSite>,
    types: Vec<TypeAnn>,
    upvals: Vec<UpvalDesc>,
    locals: Vec<Local>,
    blocks: Vec<Block_>,
    /// 중첩 함수가 언급하는 이름들 — 이 이름의 지역 변수는 셀에 산다
    captured: HashSet<String>,
    ret_type: Option<TypeAnn>,
    next: usize,
    max: usize,
}

#[derive(PartialEq, Eq, Hash)]
enum ConstKey {
    Int(i64),
    Float(u64),
    Str(String),
    Builtin(usize),
}

/// 한 함수가 쓸 수 있는 레지스터 수 (u16 번호에서 여유를 뺀 값)
const MAX_REGS: usize = 60_000;
/// 큰 리터럴은 이만큼씩 모아 붙인다
const LITERAL_CHUNK: usize = 64;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Place {
    Reg(u16),
    Cell(u16),
    Up(u16),
    Global(u32),
    Builtin(usize),
    Unknown,
}

/// 경로 대입의 한 단계: `[식]` 또는 `.이름`.
enum PathKey<'a> {
    Expr(&'a Expr),
    Name(&'a str),
}

struct Compiler {
    file: Option<Arc<str>>,
    /// 상대 경로 import의 기준 디렉터리. REPL·표준 입력은 None(현재 디렉터리).
    src_dir: Option<Arc<str>>,
    fns: Vec<FnCtx>,
    globals: HashMap<String, u32>,
    /// 슬롯마다: 다시 대입될 수 있는가
    global_vars: Vec<bool>,
    /// 최상위 코드의 레지스터에 사는 최상위 변수: 이름 → (레지스터, 슬롯)
    main_regs: HashMap<String, (u16, u32)>,
    /// 프로그램 어디선가 대입되는 이름 (경로 대입의 뿌리 포함)
    assigned: HashSet<String>,
    /// 함수들 사이에서 같은 문자열 상수를 나눠 쓴다
    strings: HashMap<String, Str>,
    /// 최상위 return이 향할 자리들 (끝의 내보내기 블록)
    main_returns: Vec<usize>,
    repl: bool,
    errors: Vec<CompileError>,
}

impl FnCtx {
    fn new(name: Option<String>, params: Vec<String>) -> Self {
        let arity = params.len();
        Self {
            name,
            params,
            arity,
            min_arity: arity,
            code: Vec::new(),
            spans: Vec::new(),
            tops: Vec::new(),
            consts: Vec::new(),
            const_index: HashMap::new(),
            methods: Vec::new(),
            types: Vec::new(),
            upvals: Vec::new(),
            locals: Vec::new(),
            blocks: Vec::new(),
            captured: HashSet::new(),
            ret_type: None,
            next: 0,
            max: 0,
        }
    }

    fn local(&self, name: &str) -> Option<&Local> {
        self.locals.iter().rev().find(|l| l.name == name)
    }
}

/// 중첩 함수 안에서 언급되는 이름을 모두 모은다.
fn collect_captured(nodes: &mut dyn Iterator<Item = Node<'_>>, out: &mut HashSet<String>) {
    for n in nodes {
        walk(n, &mut |n| {
            let Node::Expr(e @ Expr { kind: ExprKind::Function { .. }, .. }) = n else { return true };
            children(Node::Expr(e), &mut |c| {
                walk(c, &mut |x| {
                    if let Node::Expr(Expr { kind: ExprKind::Ident(id), .. }) = x {
                        if !out.contains(id) {
                            out.insert(id.clone());
                        }
                    }
                    true
                })
            });
            false
        });
    }
}

impl Compiler {
    fn new() -> Self {
        Self {
            file: None,
            src_dir: None,
            fns: Vec::new(),
            globals: HashMap::new(),
            global_vars: Vec::new(),
            main_regs: HashMap::new(),
            assigned: HashSet::new(),
            strings: HashMap::new(),
            main_returns: Vec::new(),
            repl: false,
            errors: Vec::new(),
        }
    }

    fn error(&mut self, msg: impl Into<String>, span: Span) {
        self.errors.push(CompileError { message: msg.into(), span });
    }

    fn cur(&self) -> &FnCtx {
        self.fns.last().expect("컴파일 중인 함수가 없음")
    }

    fn cur_mut(&mut self) -> &mut FnCtx {
        self.fns.last_mut().expect("컴파일 중인 함수가 없음")
    }

    fn in_main(&self) -> bool {
        self.fns.len() == 1
    }

    // ---- 명령 내보내기 ----

    fn emit(&mut self, op: Op, span: Span) -> usize {
        let f = self.cur_mut();
        f.code.push(op);
        f.spans.push(span);
        f.tops.push(f.next as u16);
        f.code.len() - 1
    }

    fn here(&self) -> usize {
        self.cur().code.len()
    }

    /// at의 이동 명령이 target으로 가게 한다.
    fn patch_to(&mut self, at: usize, target: usize) {
        let rel = (target as i64 - (at as i64 + 1)) as i32;
        match &mut self.cur_mut().code[at] {
            Op::Jump { off }
            | Op::Loop { off }
            | Op::JumpF { off, .. }
            | Op::JumpT { off, .. }
            | Op::AndJump { off, .. }
            | Op::OrJump { off, .. }
            | Op::JumpNil { off, .. }
            | Op::JumpSome { off, .. }
            | Op::JumpLt { off, .. }
            | Op::JumpLe { off, .. }
            | Op::JumpGt { off, .. }
            | Op::JumpGe { off, .. }
            | Op::JumpEq { off, .. }
            | Op::JumpLtK { off, .. }
            | Op::JumpLeK { off, .. }
            | Op::JumpGtK { off, .. }
            | Op::JumpGeK { off, .. }
            | Op::JumpEqK { off, .. }
            | Op::JumpIfArg { off, .. }
            | Op::ForNext { off, .. }
            | Op::RangePrep { off, .. }
            | Op::RangeNext { off, .. }
            | Op::TryEnter { off, .. }
            | Op::MapGetOr { off, .. } => *off = rel,
            other => debug_assert!(false, "이동 명령이 아님: {other:?}"),
        }
    }

    fn patch(&mut self, at: usize) {
        let here = self.here();
        self.patch_to(at, here);
    }

    fn patch_all(&mut self, at: Vec<usize>) {
        at.into_iter().for_each(|a| self.patch(a));
    }

    // ---- 레지스터 ----

    fn alloc(&mut self) -> u16 {
        self.alloc_n(1)
    }

    fn alloc_n(&mut self, n: usize) -> u16 {
        let f = self.cur_mut();
        let r = f.next;
        f.next += n;
        f.max = f.max.max(f.next);
        if f.next > MAX_REGS {
            f.next = MAX_REGS - n.min(MAX_REGS);
            let span = f.spans.last().copied().unwrap_or(Span::new(1, 1));
            if !self.errors.iter().any(|e| e.message.starts_with("함수가 너무 큼")) {
                self.error("함수가 너무 큼 — 지역 변수나 식이 너무 많습니다", span);
            }
            return 0;
        }
        r as u16
    }

    // ---- 상수 ----

    fn intern(&mut self, s: &str) -> Str {
        if let Some(x) = self.strings.get(s) {
            return x.clone();
        }
        let x: Str = Arc::new(StrObj::new(s.to_string()));
        self.strings.insert(s.to_string(), x.clone());
        x
    }

    fn const_id(&mut self, v: VmValue) -> u32 {
        let key = match &v {
            VmValue::Int(n) => Some(ConstKey::Int(*n)),
            VmValue::Float(x) => Some(ConstKey::Float(x.to_bits())),
            VmValue::Str(s) => Some(ConstKey::Str(s.as_str().to_string())),
            VmValue::Builtin(i) => Some(ConstKey::Builtin(*i)),
            _ => None,
        };
        if let Some(i) = key.as_ref().and_then(|k| self.cur().const_index.get(k)) {
            return *i;
        }
        let v = if let VmValue::Str(s) = &v { VmValue::Str(self.intern(s)) } else { v };
        let f = self.cur_mut();
        let i = f.consts.len() as u32;
        f.consts.push(v);
        if let Some(k) = key {
            f.const_index.insert(k, i);
        }
        i
    }

    fn str_id(&mut self, s: &str) -> u32 {
        let s = self.intern(s);
        self.const_id(VmValue::Str(s))
    }

    /// 명령에 바로 넣을 수 있는(u16) 상수 번호. 상수가 아니거나 번호가 크면 None.
    fn small_const(&mut self, e: &Expr) -> Option<u16> {
        match const_eval(e)? {
            v @ (VmValue::Int(_) | VmValue::Float(_) | VmValue::Str(_)) => u16::try_from(self.const_id(v)).ok(),
            _ => None,
        }
    }

    fn load_const(&mut self, v: VmValue, dst: u16, span: Span) {
        let op = match v {
            VmValue::Nil => Op::LoadNil { dst },
            VmValue::Bool(v) => Op::LoadBool { dst, v },
            VmValue::Int(n) if i32::try_from(n).is_ok() => Op::LoadInt { dst, v: n as i32 },
            v => Op::LoadK { dst, k: self.const_id(v) },
        };
        self.emit(op, span);
    }

    // ---- 이름 ----

    fn resolve(&mut self, name: &str) -> Place {
        let top = self.fns.len() - 1;
        if let Some(l) = self.fns[top].local(name) {
            return if l.cell { Place::Cell(l.reg) } else { Place::Reg(l.reg) };
        }
        if let Some(i) = self.upvalue(top, name) {
            return Place::Up(i);
        }
        if let Some(&slot) = self.globals.get(name) {
            return match self.main_regs.get(name) {
                // 아직 선언 전이거나 최상위 코드 밖 — 정상 경로는 리졸버가 먼저 거른다
                Some(_) => Place::Unknown,
                None => Place::Global(slot),
            };
        }
        match builtin_index(name) {
            Some(i) => Place::Builtin(i),
            None => Place::Unknown,
        }
    }

    fn upvalue(&mut self, f: usize, name: &str) -> Option<u16> {
        if f == 0 {
            return None;
        }
        let desc = match self.fns[f - 1].local(name) {
            Some(l) => {
                debug_assert!(l.cell, "붙잡힌 변수 '{name}'가 셀이 아님");
                UpvalDesc { is_local: true, index: l.reg }
            }
            None => UpvalDesc { is_local: false, index: self.upvalue(f - 1, name)? },
        };
        let ups = &mut self.fns[f].upvals;
        let i = ups.iter().position(|u| *u == desc).unwrap_or_else(|| {
            ups.push(desc);
            ups.len() - 1
        });
        Some(i as u16)
    }

    fn undefined(&mut self, name: &str, span: Span) {
        self.error(format!("정의되지 않은 변수: '{name}'"), span);
    }

    fn load_place(&mut self, p: Place, dst: u16, span: Span) {
        let op = match p {
            Place::Reg(src) if src == dst => return,
            Place::Reg(src) => Op::Move { dst, src },
            Place::Cell(r) => Op::GetCell { dst, r },
            Place::Up(i) => Op::GetUp { dst, i },
            Place::Global(slot) => Op::GetGlobal { dst, slot },
            Place::Builtin(i) => Op::LoadK { dst, k: self.const_id(VmValue::Builtin(i)) },
            Place::Unknown => Op::LoadNil { dst },
        };
        self.emit(op, span);
    }

    /// 임시 레지스터 src의 값을 변수에 옮겨 담는다.
    fn store_place(&mut self, p: Place, src: u16, span: Span) {
        let op = match p {
            Place::Reg(dst) if src == dst => return,
            Place::Reg(dst) => Op::Take { dst, src },
            Place::Cell(r) => Op::SetCell { src, r },
            Place::Up(i) => Op::SetUp { src, i },
            Place::Global(slot) => Op::SetGlobal { src, slot },
            Place::Builtin(_) | Place::Unknown => {
                self.error("대입 불가 대상", span);
                return;
            }
        };
        self.emit(op, span);
    }

    // ---- 스코프 ----

    fn begin_scope(&mut self) {
        let f = self.cur_mut();
        f.blocks.push(Block_::Scope(f.locals.len()));
    }

    fn end_scope(&mut self, span: Span) {
        self.release_cells(self.cur().blocks.len() - 1, span);
        let f = self.cur_mut();
        if let Some(Block_::Scope(start)) = f.blocks.pop() {
            f.locals.truncate(start);
        }
    }

    /// blocks[at] 스코프의 셀들을 놓는다 (클로저가 붙잡고 있으면 순환 후보가 된다).
    fn release_cells(&mut self, at: usize, span: Span) {
        let f = self.cur();
        let Block_::Scope(start) = f.blocks[at] else { return };
        let end = f.blocks[at + 1..]
            .iter()
            .find_map(|b| if let Block_::Scope(s) = b { Some(*s) } else { None })
            .unwrap_or(f.locals.len());
        let cells: Vec<u16> = f.locals[start..end].iter().filter(|l| l.cell).map(|l| l.reg).collect();
        for r in cells {
            self.emit(Op::Release { r }, span);
        }
    }

    /// blocks를 바깥쪽 depth개만 남기고 빠져나갈 때 필요한 정리 명령을 낸다 (상태는 그대로 둔다).
    fn emit_exits(&mut self, depth: usize, span: Span) {
        for at in (depth..self.cur().blocks.len()).rev() {
            match self.cur().blocks[at] {
                Block_::Scope(_) => self.release_cells(at, span),
                Block_::Try => {
                    self.emit(Op::TryExit, span);
                }
                Block_::Parallel => {
                    self.emit(Op::ParExit, span);
                }
                Block_::Loop { .. } => {}
            }
        }
    }

    /// 지역 변수로 쓸 레지스터를 정한다. 값이 준비된 뒤 `declare`를 부른다.
    fn declare(&mut self, name: &str, reg: u16, span: Span) {
        let cell = self.cur().captured.contains(name);
        if cell {
            self.emit(Op::NewCell { r: reg, src: reg }, span);
        }
        self.cur_mut().locals.push(Local { name: name.to_string(), reg, cell });
    }

    // ============================================================
    // 문장
    // ============================================================

    fn stmts(&mut self, stmts: &[Stmt]) {
        for s in stmts {
            let mark = self.cur().next;
            self.stmt(s);
            // 선언된 지역 변수의 레지스터는 남기고 임시 레지스터만 돌려준다
            let f = self.cur_mut();
            debug_assert!(f.next >= mark);
        }
    }

    fn block(&mut self, b: &Block, span: Span) {
        let mark = self.cur().next;
        self.begin_scope();
        self.stmts(&b.stmts);
        self.end_scope(span);
        self.cur_mut().next = mark;
    }

    fn stmt(&mut self, stmt: &Stmt) {
        let sp = stmt.span;
        match &stmt.kind {
            StmtKind::Let { name, ty, value } => self.let_stmt(name, *ty, value, sp),
            StmtKind::LetUnpack { names, value } => {
                let mark = self.cur().next;
                let regs: Vec<u16> = names.iter().map(|_| self.alloc()).collect();
                let src = self.any(value);
                let base = regs.first().copied().unwrap_or(0);
                self.emit(Op::Unpack { src, base, n: names.len() as u16 }, sp);
                self.cur_mut().next = mark + names.len();
                let mut keep = false;
                for (name, reg) in names.iter().zip(regs) {
                    match self.global_target(name) {
                        Some(p) => self.store_place(p, reg, sp),
                        None => {
                            self.declare(name, reg, sp);
                            keep = true;
                        }
                    }
                }
                if !keep {
                    self.cur_mut().next = mark;
                }
            }
            StmtKind::Expr(e) => self.effect(e),
            StmtKind::Return(value) => self.return_stmt(value.as_ref(), sp),
            StmtKind::If { cond, then, else_ } => {
                let to_else = self.cond_jump(cond, false);
                self.block(then, sp);
                match else_ {
                    Some(b) => {
                        let end = self.emit(Op::Jump { off: 0 }, sp);
                        self.patch_all(to_else);
                        self.block(b, sp);
                        self.patch(end);
                    }
                    None => self.patch_all(to_else),
                }
            }
            StmtKind::While { cond, body } => {
                let top = self.here();
                let exit = self.cond_jump(cond, false);
                self.cur_mut().blocks.push(Block_::Loop { breaks: Vec::new(), continues: Vec::new() });
                self.block(body, sp);
                let (breaks, continues) = self.end_loop();
                self.patch_all(continues);
                let back = self.emit(Op::Loop { off: 0 }, sp);
                self.patch_to(back, top);
                self.patch_all(exit);
                self.patch_all(breaks);
            }
            StmtKind::For { vars, iter, body } => self.for_stmt(vars, iter, body, sp),
            StmtKind::Block(b) => self.block(b, sp),
            StmtKind::Parallel(b) => {
                // 블록 안에서 선언한 변수는 블록 뒤에서도 보인다 (SPEC 6.3)
                self.emit(Op::ParEnter, sp);
                self.cur_mut().blocks.push(Block_::Parallel);
                self.stmts(&b.stmts);
                self.cur_mut().blocks.pop();
                self.emit(Op::ParExit, sp);
            }
            StmtKind::Break | StmtKind::Continue => {
                let is_break = matches!(stmt.kind, StmtKind::Break);
                let Some(at) = self.cur().blocks.iter().rposition(|b| matches!(b, Block_::Loop { .. })) else {
                    self.error(if is_break { "break: 루프 밖" } else { "continue: 루프 밖" }, sp);
                    return;
                };
                self.emit_exits(at + 1, sp);
                let j = self.emit(Op::Jump { off: 0 }, sp);
                if let Block_::Loop { breaks, continues } = &mut self.cur_mut().blocks[at] {
                    if is_break { breaks } else { continues }.push(j);
                }
            }
            StmtKind::Try { body, catch_var, handler } => {
                let mark = self.cur().next;
                let r = self.alloc();
                let enter = self.emit(Op::TryEnter { r, off: 0, fin: false }, sp);
                self.cur_mut().blocks.push(Block_::Try);
                self.block(body, sp);
                self.cur_mut().blocks.pop();
                self.emit(Op::TryExit, sp);
                let end = self.emit(Op::Jump { off: 0 }, sp);
                self.patch(enter);
                self.begin_scope();
                self.declare(catch_var, r, sp);
                self.stmts(&handler.stmts);
                self.end_scope(sp);
                self.patch(end);
                self.cur_mut().next = mark;
            }
            StmtKind::Throw(e) => {
                let mark = self.cur().next;
                let a = self.alloc();
                self.expr(e, a, true);
                self.emit(Op::Throw { a }, sp);
                self.cur_mut().next = mark;
            }
        }
    }

    fn end_loop(&mut self) -> (Vec<usize>, Vec<usize>) {
        match self.cur_mut().blocks.pop() {
            Some(Block_::Loop { breaks, continues }) => (breaks, continues),
            _ => (Vec::new(), Vec::new()),
        }
    }

    /// 최상위(깊이 1) 선언이면 그 저장 위치. 지역 선언이면 None.
    fn global_target(&mut self, name: &str) -> Option<Place> {
        if !self.in_main() || self.cur().blocks.iter().any(|b| !matches!(b, Block_::Parallel)) {
            return None;
        }
        if let Some((reg, _)) = self.main_regs.get(name).copied() {
            if self.cur().local(name).is_none() {
                self.cur_mut().locals.push(Local { name: name.to_string(), reg, cell: false });
            }
            return Some(Place::Reg(reg));
        }
        self.globals.get(name).map(|s| Place::Global(*s))
    }

    fn let_stmt(&mut self, name: &str, ty: Option<TypeAnn>, value: &Expr, sp: Span) {
        let is_global = self.in_main() && !self.cur().blocks.iter().any(|b| !matches!(b, Block_::Parallel));
        let mark = self.cur().next;
        if is_global {
            if let Some((reg, _)) = self.main_regs.get(name).copied() {
                // 다시 선언하는 경우 값 계산이 옛 값을 볼 수 있다 (let x = x + 1)
                let fresh = self.cur().local(name).is_none();
                if ty.is_none() || fresh {
                    self.expr(value, reg, fresh);
                    self.check_type(reg, ty, Some(name), sp);
                } else {
                    let t = self.alloc();
                    self.expr(value, t, true);
                    self.check_type(t, ty, Some(name), sp);
                    self.emit(Op::Take { dst: reg, src: t }, sp);
                }
                self.global_target(name);
            } else if let Some(slot) = self.globals.get(name).copied() {
                let t = self.alloc();
                self.expr(value, t, true);
                self.check_type(t, ty, Some(name), sp);
                self.emit(Op::SetGlobal { src: t, slot }, sp);
            }
            self.cur_mut().next = mark;
            return;
        }
        let reg = self.alloc();
        // 이름 있는 지역 함수는 본문이 자기 이름을 볼 수 있어야 한다 → 셀을 먼저 만든다
        let recursive = matches!(&value.kind, ExprKind::Function { name: Some(f), .. } if f == name)
            && self.cur().captured.contains(name);
        if recursive {
            self.emit(Op::LoadUndef { dst: reg }, sp);
            self.declare(name, reg, sp);
            let t = self.alloc();
            self.expr(value, t, true);
            self.emit(Op::SetCell { src: t, r: reg }, sp);
        } else {
            self.expr(value, reg, true);
            self.check_type(reg, ty, Some(name), sp);
            self.declare(name, reg, sp);
        }
        self.cur_mut().next = reg as usize + 1;
    }

    fn check_type(&mut self, r: u16, ty: Option<TypeAnn>, what: Option<&str>, sp: Span) {
        let Some(t) = ty.filter(|t| *t != TypeAnn::Any) else { return };
        let what = what.map_or(0, |w| self.str_id(w) + 1);
        let types = &mut self.cur_mut().types;
        let t = types.iter().position(|x| *x == t).unwrap_or_else(|| {
            types.push(t);
            types.len() - 1
        }) as u16;
        self.emit(Op::CheckType { r, t, what }, sp);
    }

    fn return_stmt(&mut self, value: Option<&Expr>, sp: Span) {
        let mark = self.cur().next;
        let ret_type = self.cur().ret_type;
        let src = match value {
            None if ret_type.is_none() => None,
            None => {
                let t = self.alloc();
                self.emit(Op::LoadNil { dst: t }, sp);
                Some(t)
            }
            Some(e) => {
                let can_move = !self.in_main() && !self.cur().blocks.iter().any(|b| matches!(b, Block_::Try));
                Some(self.any_moving(e, can_move))
            }
        };
        if let Some(src) = src {
            self.check_type(src, ret_type, None, sp);
        }
        if self.in_main() {
            // 최상위 return: 값은 버리고 끝의 내보내기 블록으로
            self.emit_exits(0, sp);
            let j = self.emit(Op::Jump { off: 0 }, sp);
            self.main_returns.push(j);
        } else {
            self.emit(src.map_or(Op::ReturnNil, |src| Op::Return { src }), sp);
        }
        self.cur_mut().next = mark;
    }

    fn for_stmt(&mut self, vars: &[String], iter: &Expr, body: &Block, sp: Span) {
        let mark = self.cur().next;
        // for i in range(..): 리스트를 만들지 않고 센다
        let range = match &iter.kind {
            ExprKind::Call { callee, args } if vars.len() == 1 && (1..=3).contains(&args.len()) => {
                matches!(&callee.kind, ExprKind::Ident(n) if n == "range"
                    && matches!(self.resolve(n), Place::Builtin(_)))
                .then_some(args)
            }
            _ => None,
        };
        let (base, item, enter) = match range {
            Some(args) => {
                let base = self.alloc_n(3);
                if args.len() == 1 {
                    self.emit(Op::LoadInt { dst: base, v: 0 }, iter.span);
                    self.expr(&args[0], base + 1, true);
                } else {
                    self.expr(&args[0], base, true);
                    self.expr(&args[1], base + 1, true);
                }
                match args.get(2) {
                    Some(step) => self.expr(step, base + 2, true),
                    None => {
                        self.emit(Op::LoadInt { dst: base + 2, v: 1 }, iter.span);
                    }
                }
                let item = self.alloc();
                (base, item, Some(self.emit(Op::RangePrep { base, var: item, off: 0 }, iter.span)))
            }
            None => {
                let base = self.alloc_n(2);
                self.expr_or_const(iter, base);
                self.emit(Op::ForPrep { base }, sp);
                (base, self.alloc_n(vars.len()), None)
            }
        };
        let first = if range.is_none() { Some(self.emit(Op::Jump { off: 0 }, sp)) } else { None };
        let top = self.here();
        self.cur_mut().blocks.push(Block_::Loop { breaks: Vec::new(), continues: Vec::new() });
        self.begin_scope();
        for (i, v) in vars.iter().enumerate() {
            let src = item + i as u16;
            if self.cur().captured.contains(v) {
                // 반복마다 새 변수: 클로저가 붙잡아도 다음 반복에 바뀌지 않는다
                let r = self.alloc();
                self.emit(Op::NewCell { r, src }, sp);
                self.cur_mut().locals.push(Local { name: v.clone(), reg: r, cell: true });
            } else {
                self.cur_mut().locals.push(Local { name: v.clone(), reg: src, cell: false });
            }
        }
        self.block(body, sp);
        self.end_scope(sp);
        let (breaks, continues) = self.end_loop();
        self.patch_all(continues);
        if let Some(j) = first {
            self.patch(j);
        }
        let next = match range {
            Some(_) => self.emit(Op::RangeNext { base, var: item, off: 0 }, sp),
            None => self.emit(Op::ForNext { base, var: item, off: 0, n: vars.len().min(255) as u8 }, sp),
        };
        self.patch_to(next, top);
        if let Some(j) = enter {
            self.patch(j);
        }
        self.patch_all(breaks);
        self.cur_mut().next = mark;
    }

    // ============================================================
    // 조건
    // ============================================================

    /// e의 참거짓이 want와 같으면 이동하는 코드. 이동 명령들의 위치를 돌려준다 (목적지는 나중에 채운다).
    fn cond_jump(&mut self, e: &Expr, want: bool) -> Vec<usize> {
        let sp = e.span;
        if let Some(v) = const_eval(e) {
            return if v.is_truthy() == want { vec![self.emit(Op::Jump { off: 0 }, sp)] } else { Vec::new() };
        }
        let mark = self.cur().next;
        let jumps = match &e.kind {
            ExprKind::Unary { op: UnaryOp::Not, expr } => self.cond_jump(expr, !want),
            ExprKind::Binary { op: op @ (BinaryOp::And | BinaryOp::Or), left, right } => {
                // and는 하나라도 거짓이면 거짓, or는 하나라도 참이면 참
                let decisive = *op == BinaryOp::Or;
                if want == decisive {
                    let mut out = self.cond_jump(left, want);
                    out.extend(self.cond_jump(right, want));
                    out
                } else {
                    let skip = self.cond_jump(left, decisive);
                    let out = self.cond_jump(right, want);
                    self.patch_all(skip);
                    out
                }
            }
            ExprKind::Binary { op, left, right } if cmp_of(*op).is_some() => {
                let cmp = cmp_of(*op).unwrap_or(Cmp::Eq);
                let a = self.operand(left, right);
                let (want, cmp) = if cmp == Cmp::Ne { (!want, Cmp::Eq) } else { (want, cmp) };
                let off = 0;
                let op = if let Some(k) = self.small_const(right) {
                    match cmp {
                        Cmp::Lt => Op::JumpLtK { a, k, off, want },
                        Cmp::Le => Op::JumpLeK { a, k, off, want },
                        Cmp::Gt => Op::JumpGtK { a, k, off, want },
                        Cmp::Ge => Op::JumpGeK { a, k, off, want },
                        Cmp::Eq | Cmp::Ne => Op::JumpEqK { a, k, off, want },
                    }
                } else {
                    let b = self.any(right);
                    match cmp {
                        Cmp::Lt => Op::JumpLt { a, b, off, want },
                        Cmp::Le => Op::JumpLe { a, b, off, want },
                        Cmp::Gt => Op::JumpGt { a, b, off, want },
                        Cmp::Ge => Op::JumpGe { a, b, off, want },
                        Cmp::Eq | Cmp::Ne => Op::JumpEq { a, b, off, want },
                    }
                };
                vec![self.emit(op, sp)]
            }
            _ => {
                let a = self.any(e);
                vec![self.emit(if want { Op::JumpT { a, off: 0 } } else { Op::JumpF { a, off: 0 } }, sp)]
            }
        };
        self.cur_mut().next = mark;
        jumps
    }

    // ============================================================
    // 식
    // ============================================================

    /// 값이 든 레지스터를 돌려준다 (지역 변수면 그 레지스터 그대로). next는 되돌리지 않는다.
    fn any(&mut self, e: &Expr) -> u16 {
        self.any_moving(e, false)
    }

    /// `any`와 같지만, can_move면 호출 인자로 한 번만 쓰이는 지역 변수를 복사 대신 옮긴다 (return f(x)).
    fn any_moving(&mut self, e: &Expr, can_move: bool) -> u16 {
        if let ExprKind::Ident(name) = &e.kind {
            if let Place::Reg(r) = self.resolve(name) {
                return r;
            }
        }
        let t = self.alloc();
        if can_move {
            self.expr_consuming(e, t, true, None);
        } else {
            self.expr(e, t, true);
        }
        t
    }

    /// 왼쪽 피연산자. 지역 변수를 그대로 쓰되, 오른쪽 식이 그 변수에 대입하면 미리 복사해 둔다.
    fn operand(&mut self, e: &Expr, later: &Expr) -> u16 {
        if let ExprKind::Ident(name) = &e.kind {
            if let Place::Reg(r) = self.resolve(name) {
                if !assigns(later, name) {
                    return r;
                }
            }
        }
        let t = self.alloc();
        self.expr(e, t, true);
        t
    }

    /// 순회 대상·`in`의 오른쪽처럼 읽기만 하는 자리: 상수 리스트·맵은 미리 만들어 둔 것을 쓴다.
    fn expr_or_const(&mut self, e: &Expr, dst: u16) {
        match const_data(e) {
            Some(v) => self.load_const(v, dst, e.span),
            None => self.expr(e, dst, true),
        }
    }

    /// e의 값을 버리는 자리 (문장).
    fn effect(&mut self, e: &Expr) {
        let mark = self.cur().next;
        match &e.kind {
            ExprKind::Assign { target, value } => self.assign(target, value, None, e.span),
            ExprKind::CompoundAssign { op, target, value } => self.compound(*op, target, value, None, e.span),
            ExprKind::Call { callee, args } => {
                let t = self.alloc();
                self.call(callee, args, t, true, None, e.span);
                self.emit(Op::Release { r: t }, e.span);
            }
            _ => {
                let t = self.alloc();
                self.expr(e, t, true);
            }
        }
        self.cur_mut().next = mark;
    }

    /// e의 값을 dst에 넣는다. fresh의 뜻은 모듈 문서 참고.
    fn expr(&mut self, e: &Expr, dst: u16, fresh: bool) {
        let mark = self.cur().next;
        self.expr_inner(e, dst, fresh);
        self.cur_mut().next = mark;
    }

    /// 여러 명령에 걸쳐 결과를 만드는 식을 위한 자리: fresh면 dst 그대로, 아니면 임시 레지스터.
    fn scratch(&mut self, dst: u16, fresh: bool) -> u16 {
        if fresh {
            dst
        } else {
            self.alloc()
        }
    }

    fn deliver(&mut self, t: u16, dst: u16, sp: Span) {
        if t != dst {
            self.emit(Op::Take { dst, src: t }, sp);
        }
    }

    fn expr_inner(&mut self, e: &Expr, dst: u16, fresh: bool) {
        let sp = e.span;
        if let Some(v) = const_eval(e) {
            return self.load_const(v, dst, sp);
        }
        match &e.kind {
            // 위의 const_eval이 처리했다
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Nil => {}

            ExprKind::Ident(name) => {
                let p = self.resolve(name);
                if p == Place::Unknown {
                    self.undefined(name, sp);
                }
                self.load_place(p, dst, sp);
            }

            ExprKind::List(items) => self.list_literal(e, items, dst, fresh),
            ExprKind::Map(entries) => self.map_literal(e, entries, dst, fresh),

            ExprKind::Unary { op, expr } => {
                let a = self.any(expr);
                self.emit(
                    match op {
                        UnaryOp::Neg => Op::Neg { dst, a },
                        UnaryOp::Not => Op::Not { dst, a },
                    },
                    sp,
                );
            }

            ExprKind::Binary { op, left, right } => self.binary(*op, left, right, dst, fresh, sp),

            ExprKind::Call { callee, args } => self.call(callee, args, dst, false, None, sp),

            ExprKind::Index { target, index } => {
                let obj = self.operand(target, index);
                let op = match self.small_const(index) {
                    Some(k) => Op::IndexK { dst, obj, k },
                    None => Op::Index { dst, obj, key: self.any(index) },
                };
                self.emit(op, sp);
                self.release_result(target, obj, dst, sp);
            }

            ExprKind::Field { target, name } => {
                let obj = self.any(target);
                self.field(dst, obj, name, sp);
                self.release_result(target, obj, dst, sp);
            }

            ExprKind::Slice { target, start, end } => {
                let hazard = [start, end].into_iter().flatten().find(|x| match &target.kind {
                    ExprKind::Ident(n) => assigns(x, n),
                    _ => false,
                });
                let obj = match hazard {
                    Some(x) => self.operand(target, x),
                    None => self.any(target),
                };
                let base = self.alloc_n(2);
                for (i, b) in [start, end].into_iter().enumerate() {
                    match b {
                        Some(x) => self.expr(x, base + i as u16, true),
                        None => {
                            self.emit(Op::LoadNil { dst: base + i as u16 }, sp);
                        }
                    }
                }
                self.emit(Op::Slice { dst, obj, base }, sp);
                self.release_result(target, obj, dst, sp);
            }

            ExprKind::FString(parts) => self.fstring(parts, dst, sp),

            ExprKind::IfExpr { cond, then, else_ } => {
                let t = self.scratch(dst, fresh);
                let to_else = self.cond_jump(cond, false);
                self.block_value(then, t, sp);
                let end = self.emit(Op::Jump { off: 0 }, sp);
                self.patch_all(to_else);
                self.block_value(else_, t, sp);
                self.patch(end);
                self.deliver(t, dst, sp);
            }

            ExprKind::Function { name, params, param_types, param_defaults, ret_type, body } => {
                self.function(name.clone(), params, param_types, param_defaults, *ret_type, body, dst, sp);
            }

            ExprKind::Spawn(inner) => self.spawn(inner, dst, sp),

            ExprKind::Assign { target, value } => self.assign(target, value, Some(dst), sp),
            ExprKind::CompoundAssign { op, target, value } => self.compound(*op, target, value, Some(dst), sp),
        }
    }

    /// 호출 결과처럼 이름 없는 컨테이너에서 하나만 꺼냈으면 나머지를 바로 놓아 준다.
    fn release_result(&mut self, target: &Expr, obj: u16, dst: u16, sp: Span) {
        if matches!(target.kind, ExprKind::Call { .. }) && obj != dst {
            self.emit(Op::Release { r: obj }, sp);
        }
    }

    fn field(&mut self, dst: u16, obj: u16, name: &str, sp: Span) {
        let k = self.str_id(name);
        match u16::try_from(k) {
            Ok(k) => {
                self.emit(Op::Field { dst, obj, k }, sp);
            }
            Err(_) => {
                let key = self.alloc();
                self.emit(Op::LoadK { dst: key, k }, sp);
                self.emit(Op::Index { dst, obj, key }, sp);
            }
        }
    }

    fn binary(&mut self, op: BinaryOp, left: &Expr, right: &Expr, dst: u16, fresh: bool, sp: Span) {
        if let BinaryOp::And | BinaryOp::Or = op {
            let t = self.scratch(dst, fresh);
            self.expr(left, t, true);
            let j = self
                .emit(if op == BinaryOp::And { Op::AndJump { a: t, off: 0 } } else { Op::OrJump { a: t, off: 0 } }, sp);
            self.expr(right, t, true);
            self.patch(j);
            return self.deliver(t, dst, sp);
        }
        if let BinaryOp::In | BinaryOp::NotIn = op {
            let a = self.operand(left, right);
            let b = match const_data(right) {
                Some(v) => {
                    let t = self.alloc();
                    self.load_const(v, t, right.span);
                    t
                }
                None => self.any(right),
            };
            self.emit(Op::In { dst, a, b, neg: op == BinaryOp::NotIn }, sp);
            return;
        }
        // 왼쪽이 계산 결과면 dst를 중간 저장소로 써서 문자열·리스트 덧셈 사슬이 제자리에서 이어지게 한다
        let a = match &left.kind {
            ExprKind::Ident(_) => self.operand(left, right),
            _ if fresh => {
                self.expr(left, dst, true);
                dst
            }
            _ => self.operand(left, right),
        };
        if let Some(cmp) = cmp_of(op) {
            let op = match self.small_const(right) {
                Some(k) => Op::CompareK { dst, a, k, cmp },
                None => Op::Compare { dst, a, b: self.any(right), cmp },
            };
            self.emit(op, sp);
            return;
        }
        let Some(op) = arith_of(op) else { return };
        self.arith(op, dst, a, right, sp);
    }

    fn arith(&mut self, op: Arith, dst: u16, a: u16, right: &Expr, sp: Span) {
        let op = match self.small_const(right) {
            Some(k) => match op {
                Arith::Add => Op::AddK { dst, a, k },
                Arith::Sub => Op::SubK { dst, a, k },
                Arith::Mul => Op::MulK { dst, a, k },
                Arith::Div => Op::DivK { dst, a, k },
                Arith::Mod => Op::ModK { dst, a, k },
            },
            None => {
                let b = self.any(right);
                match op {
                    Arith::Add => Op::Add { dst, a, b },
                    Arith::Sub => Op::Sub { dst, a, b },
                    Arith::Mul => Op::Mul { dst, a, b },
                    Arith::Div => Op::Div { dst, a, b },
                    Arith::Mod => Op::Mod { dst, a, b },
                }
            }
        };
        self.emit(op, sp);
    }

    /// 상수로만 된 큰 표는 상수 풀에 한 번만 만들어 둔다 (값은 COW라 나눠 써도 된다).
    fn const_table(&mut self, e: &Expr, n: usize, dst: u16) -> bool {
        if n < 8 {
            return false;
        }
        match const_data(e) {
            Some(v) => {
                self.load_const(v, dst, e.span);
                true
            }
            None => false,
        }
    }

    fn list_literal(&mut self, e: &Expr, items: &[Expr], dst: u16, fresh: bool) {
        if self.const_table(e, items.len(), dst) {
            return;
        }
        let sp = e.span;
        if items.len() <= LITERAL_CHUNK {
            let base = self.alloc_n(items.len());
            for (i, x) in items.iter().enumerate() {
                self.expr(x, base + i as u16, true);
            }
            self.emit(Op::MakeList { dst, base, n: items.len() as u16 }, sp);
            return;
        }
        let list = self.scratch(dst, fresh);
        self.emit(Op::MakeList { dst: list, base: 0, n: 0 }, sp);
        let base = self.alloc_n(LITERAL_CHUNK);
        for chunk in items.chunks(LITERAL_CHUNK) {
            for (i, x) in chunk.iter().enumerate() {
                self.expr(x, base + i as u16, true);
            }
            self.emit(Op::ListPush { list, base, n: chunk.len() as u16 }, sp);
        }
        self.deliver(list, dst, sp);
    }

    fn map_literal(&mut self, e: &Expr, entries: &[(MapKey, Expr)], dst: u16, fresh: bool) {
        if self.const_table(e, entries.len(), dst) {
            return;
        }
        let sp = e.span;
        let fill = |c: &mut Self, base: u16, chunk: &[(MapKey, Expr)]| {
            for (i, (k, v)) in chunk.iter().enumerate() {
                let r = base + 2 * i as u16;
                match k {
                    MapKey::Int(n) => c.load_const(VmValue::Int(*n), r, sp),
                    MapKey::Str(s) | MapKey::Ident(s) => c.load_const(VmValue::str(s.as_str()), r, sp),
                }
                c.expr(v, r + 1, true);
            }
        };
        if entries.len() <= LITERAL_CHUNK {
            let base = self.alloc_n(2 * entries.len());
            fill(self, base, entries);
            self.emit(Op::MakeMap { dst, base, n: entries.len() as u16 }, sp);
            return;
        }
        let map = self.scratch(dst, fresh);
        self.emit(Op::MakeMap { dst: map, base: 0, n: 0 }, sp);
        let base = self.alloc_n(2 * LITERAL_CHUNK);
        for chunk in entries.chunks(LITERAL_CHUNK) {
            fill(self, base, chunk);
            self.emit(Op::MapInsert { map, base, n: chunk.len() as u16 }, sp);
        }
        self.deliver(map, dst, sp);
    }

    fn fstring(&mut self, parts: &[FStringPart], dst: u16, sp: Span) {
        let base = self.alloc_n((parts.len() + 1).min(LITERAL_CHUNK));
        let mut n = 0u16;
        for p in parts {
            if n as usize == LITERAL_CHUNK {
                self.emit(Op::BuildStr { dst: base, base, n }, sp);
                n = 1;
            }
            let r = base + n;
            match p {
                FStringPart::Lit(s) => self.load_const(VmValue::str(s.as_str()), r, sp),
                FStringPart::Expr(e, spec) => {
                    self.expr(e, r, true);
                    if let Some(spec) = spec {
                        let k = self.str_id(spec);
                        match u16::try_from(k) {
                            Ok(k) => {
                                self.emit(Op::Fmt { dst: r, src: r, k }, sp);
                            }
                            Err(_) => self.error("상수가 너무 많습니다", sp),
                        }
                    }
                }
            }
            n += 1;
        }
        self.emit(Op::BuildStr { dst, base, n }, sp);
    }

    /// 블록을 값으로: 마지막 문장은 식이어야 하며 그 값이 dst에 남는다 (if 식). dst는 자유롭게 써도 된다.
    fn block_value(&mut self, block: &Block, dst: u16, sp: Span) {
        let mark = self.cur().next;
        self.begin_scope();
        match block.stmts.split_last() {
            Some((last, init)) => {
                self.stmts(init);
                match &last.kind {
                    StmtKind::Expr(e) => self.expr(e, dst, true),
                    _ => self.error("if 식의 각 갈래는 값(식)으로 끝나야 합니다", last.span),
                }
            }
            None => self.error("if 식의 갈래가 비어 있습니다 — 값이 필요합니다", sp),
        }
        self.end_scope(sp);
        self.cur_mut().next = mark;
    }

    // ============================================================
    // 호출
    // ============================================================

    /// 인자들을 base부터 차례로 놓는다. moved 변수는 복사 대신 옮긴다 (호출 뒤 덮어쓰거나 쓰지 않는 변수).
    fn args(&mut self, args: &[Expr], base: u16, moved: Option<u16>) {
        for (i, a) in args.iter().enumerate() {
            let dst = base + i as u16;
            if let (Some(m), ExprKind::Ident(n)) = (moved, &a.kind) {
                if self.resolve(n) == Place::Reg(m) {
                    self.emit(Op::Take { dst, src: m }, a.span);
                    continue;
                }
            }
            self.expr(a, dst, true);
        }
    }

    fn call(&mut self, callee: &Expr, args: &[Expr], dst: u16, discard: bool, moved: Option<u16>, sp: Span) {
        // x.f(args) — 맵의 키 f가 우선, 아니면 내장 함수 f(x, args)
        if let ExprKind::Field { target, name } = &callee.kind {
            if args.len() < u8::MAX as usize {
                let base = self.alloc_n(args.len() + 1);
                self.args(std::slice::from_ref(target), base, moved);
                self.args(args, base + 1, moved);
                let builtin = builtin_index(name);
                let useless = discard && crate::resolver::PURE_BUILTINS.contains(&name.as_str());
                let name = self.intern(name);
                let methods = &mut self.cur_mut().methods;
                methods.push(MethodSite { name, builtin, useless });
                let site = methods.len() as u32 - 1;
                self.emit(Op::CallMethod { dst, base, argc: args.len() as u8, site }, sp);
                return;
            }
        }
        if let ExprKind::Ident(name) = &callee.kind {
            if let (Place::Builtin(idx), Ok(argc)) = (self.resolve(name), u8::try_from(args.len())) {
                let idx = idx as u16;
                // 지역 변수 하나만 넘기면 그 자리에서 읽는다
                if let [Expr { kind: ExprKind::Ident(n), .. }] = args {
                    if let Place::Reg(base) = self.resolve(n) {
                        let own = moved == Some(base);
                        self.emit(Op::CallBuiltin { dst, base, argc, own, idx }, sp);
                        return;
                    }
                }
                let base = self.alloc_n(args.len());
                self.args(args, base, moved);
                self.emit(Op::CallBuiltin { dst, base, argc, own: true, idx }, sp);
                return;
            }
        }
        let base = self.alloc_n(args.len() + 1);
        let argc = args.len() as u16;
        if let ExprKind::Ident(name) = &callee.kind {
            if let Place::Global(slot) = self.resolve(name) {
                // 한 번만 대입되는 전역 함수는 인자를 계산하는 동안 바뀔 수 없다
                if !self.global_vars[slot as usize] {
                    self.args(args, base + 1, moved);
                    self.emit(Op::CallGlobal { dst, base, argc, slot }, sp);
                    return;
                }
            }
        }
        self.expr(callee, base, true);
        self.args(args, base + 1, moved);
        self.emit(Op::Call { dst, base, argc }, sp);
    }

    /// 호출 식이면, 한 번만 언급되는 지역 변수 인자를 복사 대신 옮긴다. target이 Some(x)면 `x = f(x)` 꼴 —
    /// x 하나만, None이면 `return f(..)` 꼴 — 하나라도. 컨테이너를 돌려 가며 고치는 함수가 O(1)이 된다.
    fn expr_consuming(&mut self, e: &Expr, dst: u16, fresh: bool, target: Option<&str>) {
        if let ExprKind::Call { callee, args } = &e.kind {
            let direct = args.iter().chain(match &callee.kind {
                ExprKind::Field { target, .. } => Some(&**target),
                _ => None,
            });
            let candidate = direct
                .filter_map(|a| if let ExprKind::Ident(n) = &a.kind { Some(n.as_str()) } else { None })
                .find(|n| target.is_none_or(|t| t == *n) && mentions(e, n) == 1)
                .map(|n| self.resolve(n));
            if let Some(Place::Reg(r)) = candidate {
                let mark = self.cur().next;
                self.call(callee, args, dst, false, Some(r), e.span);
                self.cur_mut().next = mark;
                return;
            }
        }
        self.expr(e, dst, fresh);
    }

    fn spawn(&mut self, inner: &Expr, dst: u16, sp: Span) {
        // spawn f(a, b): 호출 대상과 인자는 지금 계산하고, 호출만 새 작업에서
        if let ExprKind::Call { callee, args } = &inner.kind {
            let direct = match &callee.kind {
                ExprKind::Field { .. } => false,
                ExprKind::Ident(n) => !matches!(self.resolve(n), Place::Builtin(_)),
                _ => true,
            };
            if direct {
                let base = self.alloc_n(args.len() + 1);
                self.expr(callee, base, true);
                self.args(args, base + 1, None);
                self.emit(Op::Spawn { dst, base, argc: args.len() as u16 }, sp);
                return;
            }
        }
        // 그 밖의 식: 식이 쓰는 지역 변수를 인자로 받는 이름 없는 함수로 감싼다 (작업은 어차피 사본을 받는다)
        let mut names: Vec<String> = Vec::new();
        walk(Node::Expr(inner), &mut |n| {
            if let Node::Expr(Expr { kind: ExprKind::Ident(id), .. }) = n {
                if !names.contains(id) {
                    names.push(id.clone());
                }
            }
            true
        });
        names.retain(|n| matches!(self.resolve(n), Place::Reg(_) | Place::Cell(_) | Place::Up(_)));
        let body = Block { stmts: vec![Stmt { kind: StmtKind::Return(Some(inner.clone())), span: sp }], span: sp };
        let base = self.alloc_n(names.len() + 1);
        let none = vec![None; names.len()];
        let no_defaults = vec![None; names.len()];
        self.function(None, &names, &none, &no_defaults, None, &body, base, sp);
        for (i, n) in names.iter().enumerate() {
            let p = self.resolve(n);
            self.load_place(p, base + 1 + i as u16, sp);
        }
        self.emit(Op::Spawn { dst, base, argc: names.len() as u16 }, sp);
    }

    // ============================================================
    // 대입
    // ============================================================

    /// want = 식의 값(대입한 값)을 넣을 레지스터.
    fn assign(&mut self, target: &Expr, value: &Expr, want: Option<u16>, sp: Span) {
        match &target.kind {
            ExprKind::Ident(name) => {
                let p = self.resolve(name);
                match p {
                    Place::Unknown => {
                        self.undefined(name, sp);
                    }
                    Place::Builtin(_) => {
                        self.error("대입 불가 대상", sp);
                    }
                    Place::Reg(x) => {
                        self.assign_reg(name, x, value, sp);
                        if let Some(dst) = want.filter(|d| *d != x) {
                            self.emit(Op::Move { dst, src: x }, sp);
                        }
                    }
                    _ => {
                        self.assign_shared(name, p, value, sp);
                        if let Some(dst) = want {
                            self.load_place(p, dst, sp);
                        }
                    }
                }
            }
            ExprKind::Index { .. } | ExprKind::Field { .. } => {
                let same_path = |e: &Expr| matches!(e.kind, ExprKind::Index { .. } | ExprKind::Field { .. });
                // p = push(p, v): 경로의 리스트에 제자리로 붙인다
                if let Some(v) = self.push_value(value, |a| same_path(a) && same_pure_path(a, target)) {
                    if self.cannot_touch(v, assign_root(target).unwrap_or("")) {
                        return self.path_assign(target, v, PathOp::Push, want, sp);
                    }
                }
                self.path_assign(target, value, PathOp::Set, want, sp);
            }
            _ => self.error("유효하지 않은 대입 대상", sp),
        }
    }

    /// `push(<is_target>, v)` 꼴이면 v (push가 내장 함수일 때).
    fn push_value<'a>(&mut self, e: &'a Expr, is_target: impl Fn(&Expr) -> bool) -> Option<&'a Expr> {
        let (list, v) = match &e.kind {
            ExprKind::Call { callee, args } => match (&callee.kind, args.as_slice()) {
                (ExprKind::Ident(f), [list, v]) if f == "push" => {
                    if !matches!(self.resolve("push"), Place::Builtin(_)) {
                        return None;
                    }
                    (list, v)
                }
                _ => return None,
            },
            _ => return None,
        };
        is_target(list).then_some(v)
    }

    /// 식 v를 계산하는 동안 변수 name이 바뀔 수 없는가.
    fn cannot_touch(&mut self, v: &Expr, name: &str) -> bool {
        if assigns(v, name) {
            return false;
        }
        if let Place::Reg(_) = self.resolve(name) {
            return true;
        }
        // 다른 함수도 볼 수 있는 변수: 사용자 함수를 부를 수 있는 식이면 바뀔 수 있다
        let mut safe = true;
        walk(Node::Expr(v), &mut |n| {
            if let Node::Expr(Expr { kind: ExprKind::Call { callee, .. }, .. }) = n {
                safe &= matches!(&callee.kind, ExprKind::Ident(f)
                    if matches!(self.resolve(f), Place::Builtin(_)) && !crate::stdlib::takes_callback(f));
            }
            safe
        });
        safe
    }

    /// 레지스터에 사는 변수 x에 대입.
    fn assign_reg(&mut self, name: &str, x: u16, value: &Expr, sp: Span) {
        let is_self = |e: &Expr| matches!(&e.kind, ExprKind::Ident(n) if n == name);
        if let Some(v) = self.push_value(value, is_self) {
            if !assigns(v, name) {
                let base = self.alloc();
                self.expr(v, base, true);
                self.emit(Op::PushVar { slot: x as u32, base, kind: VarKind::Reg }, sp);
                return;
            }
        }
        if let ExprKind::Binary { op: BinaryOp::Add, left, right } = &value.kind {
            if is_self(left) && !assigns(right, name) && const_eval(value).is_none() {
                if let ExprKind::List(items) = &right.kind {
                    if (1..=16).contains(&items.len()) {
                        let base = self.alloc_n(items.len());
                        self.args(items, base, None);
                        self.emit(Op::AddList { r: x, base, n: items.len() as u16 }, sp);
                        return;
                    }
                }
                return self.arith(Arith::Add, x, x, right, sp);
            }
        }
        // try 안이면 인자를 옮기지 않는다: 호출이 실패했을 때 catch에서 x의 옛 값이 보여야 한다
        if self.cur().blocks.iter().any(|b| matches!(b, Block_::Try)) {
            self.expr(value, x, false);
        } else {
            self.expr_consuming(value, x, false, Some(name));
        }
    }

    /// 셀·바깥 변수·전역에 대입.
    fn assign_shared(&mut self, name: &str, p: Place, value: &Expr, sp: Span) {
        let is_self = |e: &Expr| matches!(&e.kind, ExprKind::Ident(n) if n == name);
        let update = match &value.kind {
            ExprKind::Binary { op: BinaryOp::Add, left, right } if is_self(left) => Some((false, &**right)),
            _ => self.push_value(value, is_self).map(|v| (true, v)),
        };
        if let (Some((push, v)), Some((kind, slot))) = (update, var_operand(p)) {
            let base = self.alloc_n(2);
            self.load_place(p, base, sp);
            self.expr(v, base + 1, true);
            self.emit(if push { Op::PushVar { slot, base, kind } } else { Op::AddVar { slot, base, kind } }, sp);
            return;
        }
        let t = self.alloc();
        self.expr(value, t, true);
        self.store_place(p, t, sp);
    }

    /// `x op= e` → `x = x op e`. 경로는 키를 한 번만 계산한다.
    fn compound(&mut self, op: BinaryOp, target: &Expr, value: &Expr, want: Option<u16>, sp: Span) {
        let Some(arith) = arith_of(op) else { return self.error("지원하지 않는 복합 대입 연산자", sp) };
        match &target.kind {
            ExprKind::Ident(_) => {
                let desugared = Expr {
                    kind: ExprKind::Binary { op, left: Box::new(target.clone()), right: Box::new(value.clone()) },
                    span: value.span,
                };
                self.assign(target, &desugared, want, sp);
            }
            ExprKind::Index { .. } | ExprKind::Field { .. } => {
                self.path_assign(target, value, PathOp::Update(arith), want, sp);
            }
            _ => self.error("유효하지 않은 대입 대상", sp),
        }
    }

    /// 경로 대입 `v[a][b].c = val`: 키와 값을 모두 계산한 뒤 지금의 변수에 적용한다.
    fn path_assign(&mut self, target: &Expr, value: &Expr, op: PathOp, want: Option<u16>, sp: Span) {
        let mut keys: Vec<PathKey> = Vec::new();
        let Some(root) = assign_path(target, &mut keys) else {
            return self.error("대입 대상은 변수에서 시작해야 합니다 (예: v[i], v.f, v[i][j])", sp);
        };
        let p = self.resolve(root);
        let Some((kind, slot)) = var_operand(p) else { return self.undefined(root, sp) };
        let Ok(depth) = u8::try_from(keys.len()) else {
            return self.error("대입 경로가 너무 깊습니다", sp);
        };
        // 지역 변수 한 단계 대입: 전용 명령
        if let (Place::Reg(obj), PathOp::Set, [key]) = (p, op, keys.as_slice()) {
            let key = match key {
                PathKey::Expr(e) => self.operand(e, value),
                PathKey::Name(n) => {
                    let t = self.alloc();
                    self.load_const(VmValue::str(*n), t, sp);
                    t
                }
            };
            let val = self.any(value);
            let local = matches!(&value.kind, ExprKind::Ident(n) if matches!(self.resolve(n), Place::Reg(_)));
            self.emit(Op::SetIndex { obj, key, val, take: !local && want.is_none() }, sp);
            if let Some(dst) = want.filter(|d| *d != val) {
                self.emit(if local { Op::Move { dst, src: val } } else { Op::Take { dst, src: val } }, sp);
            }
            return;
        }
        let base = self.alloc_n(keys.len() + 1);
        for (i, k) in keys.iter().enumerate() {
            let r = base + i as u16;
            match k {
                PathKey::Expr(e) => self.expr(e, r, true),
                PathKey::Name(n) => self.load_const(VmValue::str(*n), r, sp),
            }
        }
        let val = base + depth as u16;
        self.expr(value, val, true);
        self.emit(Op::SetPath { slot, base, depth, kind, op, want: want.is_some() }, sp);
        if let Some(dst) = want.filter(|d| *d != val) {
            self.emit(Op::Take { dst, src: val }, sp);
        }
    }

    // ============================================================
    // 함수
    // ============================================================

    #[allow(clippy::too_many_arguments)]
    fn function(
        &mut self,
        name: Option<String>,
        params: &[String],
        param_types: &[Option<TypeAnn>],
        param_defaults: &[Option<Expr>],
        ret_type: Option<TypeAnn>,
        body: &Block,
        dst: u16,
        sp: Span,
    ) {
        let mut f = FnCtx::new(name, params.to_vec());
        f.min_arity = param_defaults.iter().take_while(|d| d.is_none()).count().min(params.len());
        f.ret_type = ret_type;
        let mut nodes = param_defaults.iter().flatten().map(Node::Expr).chain(body.stmts.iter().map(Node::Stmt));
        collect_captured(&mut nodes, &mut f.captured);
        self.fns.push(f);
        self.alloc_n(params.len());

        // 매개변수마다: 빠진 인자는 기본값 계산 → 타입 검사 → 이름 선언
        for (i, p) in params.iter().enumerate() {
            let r = i as u16;
            if let Some(Some(d)) = param_defaults.get(i) {
                let j = self.emit(Op::JumpIfArg { r, off: 0 }, sp);
                self.expr(d, r, true);
                self.patch(j);
            }
            self.check_type(r, param_types.get(i).copied().flatten(), Some(p), sp);
            self.declare(p, r, sp);
        }
        self.stmts(&body.stmts);
        self.emit(Op::ReturnNil, body.span);

        let Some(f) = self.fns.pop() else { return };
        let f = self.finish(f);
        let k = self.const_id(VmValue::Function(Arc::new(f)));
        self.emit(Op::Closure { dst, k }, sp);
    }

    fn finish(&self, f: FnCtx) -> CompiledFn {
        CompiledFn {
            name: f.name,
            params: f.params,
            arity: f.arity,
            min_arity: f.min_arity,
            rest: false,
            file: self.file.clone(),
            src_dir: self.src_dir.clone(),
            code: f.code,
            spans: f.spans,
            tops: f.tops,
            consts: f.consts,
            methods: f.methods,
            types: f.types,
            module: None,
            nregs: f.max.max(1),
            upvals: f.upvals,
        }
    }

    // ============================================================
    // 프로그램
    // ============================================================

    fn program(&mut self, prog: &Program) -> CompiledFn {
        let mut main = FnCtx::new(Some("main".to_string()), Vec::new());
        collect_captured(&mut prog.stmts.iter().map(Node::Stmt), &mut main.captured);
        self.fns.push(main);

        for s in &prog.stmts {
            walk(Node::Stmt(s), &mut |n| {
                if let Node::Expr(Expr {
                    kind: ExprKind::Assign { target, .. } | ExprKind::CompoundAssign { target, .. },
                    ..
                }) = n
                {
                    if let Some(root) = assign_root(target) {
                        if !self.assigned.contains(root) {
                            self.assigned.insert(root.to_string());
                        }
                    }
                }
                true
            });
        }
        self.declare_globals(&prog.stmts);

        // 최상위 이름 있는 함수는 먼저 만든다: 선언보다 앞선 코드가 부를 수 있고, 서로를 부를 수 있다
        let hoisted: Vec<bool> = prog.stmts.iter().map(|s| self.hoistable(s, &prog.stmts)).collect();
        for (s, _) in prog.stmts.iter().zip(&hoisted).filter(|(_, h)| **h) {
            self.stmt(s);
        }
        for (s, _) in prog.stmts.iter().zip(&hoisted).filter(|(_, h)| !**h) {
            self.stmt(s);
        }

        // 내보내기: 레지스터에 살던 최상위 변수를 전역 슬롯으로 (import·bang test가 읽는다)
        let returns = std::mem::take(&mut self.main_returns);
        self.patch_all(returns);
        let end = Span::new(0, 0);
        let mut regs: Vec<(u16, u32)> = self.main_regs.values().copied().collect();
        regs.sort_unstable_by_key(|(_, slot)| *slot);
        for (src, slot) in regs {
            self.emit(Op::SetGlobal { src, slot }, end);
        }
        self.emit(Op::ReturnNil, end);

        let f = self.fns.pop().unwrap_or_else(|| FnCtx::new(None, Vec::new()));
        let mut main = self.finish(f);
        if !self.repl {
            let mut names = vec![String::new(); self.globals.len()];
            for (n, s) in &self.globals {
                names[*s as usize] = n.clone();
            }
            main.module =
                Some(Arc::new(ModuleShape { names: names.into(), vars: std::mem::take(&mut self.global_vars) }));
        }
        main
    }

    fn hoistable(&self, s: &Stmt, all: &[Stmt]) -> bool {
        let StmtKind::Let { name, value, .. } = &s.kind else { return false };
        matches!(&value.kind, ExprKind::Function { name: Some(f), .. } if f == name)
            && !self.repl
            && !self.assigned.contains(name)
            && all.iter().map(|s| top_names(s).filter(|n| *n == name).count()).sum::<usize>() == 1
    }

    /// 최상위 선언마다 전역 슬롯을 정하고, 어떤 함수도 언급하지 않는 변수는 최상위 코드의 레지스터에 둔다.
    fn declare_globals(&mut self, stmts: &[Stmt]) {
        let mut names: Vec<&str> = Vec::new();
        for s in stmts {
            collect_top_names(s, &mut names);
        }
        for name in names {
            if let Some(slot) = self.globals.get(name) {
                // 두 번 선언된 이름은 값이 바뀐다
                if let Some(v) = self.global_vars.get_mut(*slot as usize) {
                    *v = true;
                }
                continue;
            }
            let slot = self.globals.len() as u32;
            self.globals.insert(name.to_string(), slot);
            self.global_vars.push(self.repl || self.assigned.contains(name));
            if !self.repl && !self.cur().captured.contains(name) {
                let reg = self.alloc();
                self.main_regs.insert(name.to_string(), (reg, slot));
            }
        }
    }
}

/// 문장이 선언하는 이름들.
fn top_names(s: &Stmt) -> impl Iterator<Item = &str> {
    let (one, many): (Option<&str>, &[String]) = match &s.kind {
        StmtKind::Let { name, .. } => (Some(name), &[]),
        StmtKind::LetUnpack { names, .. } => (None, names),
        _ => (None, &[]),
    };
    one.into_iter().chain(many.iter().map(|s| s.as_str()))
}

/// 최상위 선언 이름 (parallel 블록 안의 선언도 바깥에 보이므로 포함).
fn collect_top_names<'a>(s: &'a Stmt, out: &mut Vec<&'a str>) {
    out.extend(top_names(s));
    if let StmtKind::Parallel(b) = &s.kind {
        b.stmts.iter().for_each(|s| collect_top_names(s, out));
    }
}

fn var_operand(p: Place) -> Option<(VarKind, u32)> {
    match p {
        Place::Reg(r) => Some((VarKind::Reg, r as u32)),
        Place::Cell(r) => Some((VarKind::Cell, r as u32)),
        Place::Up(i) => Some((VarKind::Up, i as u32)),
        Place::Global(s) => Some((VarKind::Global, s)),
        Place::Builtin(_) | Place::Unknown => None,
    }
}

/// `v[a].b[c]` → 뿌리 변수 이름을 돌려주고 keys에 [a, "b", c]를 채운다.
fn assign_path<'a>(e: &'a Expr, keys: &mut Vec<PathKey<'a>>) -> Option<&'a str> {
    match &e.kind {
        ExprKind::Ident(n) => Some(n.as_str()),
        ExprKind::Index { target, index } => {
            let root = assign_path(target, keys)?;
            keys.push(PathKey::Expr(index));
            Some(root)
        }
        ExprKind::Field { target, name } => {
            let root = assign_path(target, keys)?;
            keys.push(PathKey::Name(name));
            Some(root)
        }
        _ => None,
    }
}

/// 두 식이 같은 경로인가 (키가 변수·리터럴뿐이라 다시 계산해도 같은 경우만).
fn same_pure_path(a: &Expr, b: &Expr) -> bool {
    match (&a.kind, &b.kind) {
        (ExprKind::Ident(x), ExprKind::Ident(y)) => x == y,
        (ExprKind::Int(x), ExprKind::Int(y)) => x == y,
        (ExprKind::Str(x), ExprKind::Str(y)) => x == y,
        (ExprKind::Field { target: a, name: x }, ExprKind::Field { target: b, name: y }) => {
            x == y && same_pure_path(a, b)
        }
        (ExprKind::Index { target: a, index: i }, ExprKind::Index { target: b, index: j }) => {
            same_pure_path(a, b) && same_pure_path(i, j)
        }
        _ => false,
    }
}

fn cmp_of(op: BinaryOp) -> Option<Cmp> {
    Some(match op {
        BinaryOp::Eq => Cmp::Eq,
        BinaryOp::Ne => Cmp::Ne,
        BinaryOp::Lt => Cmp::Lt,
        BinaryOp::Le => Cmp::Le,
        BinaryOp::Gt => Cmp::Gt,
        BinaryOp::Ge => Cmp::Ge,
        _ => return None,
    })
}

fn arith_of(op: BinaryOp) -> Option<Arith> {
    Some(match op {
        BinaryOp::Add => Arith::Add,
        BinaryOp::Sub => Arith::Sub,
        BinaryOp::Mul => Arith::Mul,
        BinaryOp::Div => Arith::Div,
        BinaryOp::Mod => Arith::Mod,
        _ => return None,
    })
}

// ============================================================================
// 상수 폴딩
// ============================================================================

/// 컴파일할 때 계산할 수 있는 스칼라 식. 실행하면 에러가 날 식은 접지 않는다 (위치가 있는 런타임 에러로).
fn const_eval(e: &Expr) -> Option<VmValue> {
    match &e.kind {
        ExprKind::Int(n) => Some(VmValue::Int(*n)),
        ExprKind::Float(n) => Some(VmValue::Float(*n)),
        ExprKind::Str(s) => Some(VmValue::str(s.as_str())),
        ExprKind::Bool(b) => Some(VmValue::Bool(*b)),
        ExprKind::Nil => Some(VmValue::Nil),
        ExprKind::Unary { op, expr } => {
            let v = const_eval(expr)?;
            match op {
                UnaryOp::Neg => ops::neg(&v).ok(),
                UnaryOp::Not => Some(VmValue::Bool(!v.is_truthy())),
            }
        }
        ExprKind::Binary { op, left, right } => {
            // 오른쪽부터: 왼쪽으로 길게 이어진 식에서 상수가 아님을 빨리 안다
            let r = const_eval(right)?;
            let l = const_eval(left)?;
            if let Some(c) = cmp_of(*op) {
                return ops::compare(c, &l, &r).ok().map(VmValue::Bool);
            }
            ops::arith(arith_of(*op)?, &l, &r).ok()
        }
        _ => None,
    }
}

/// 상수로만 된 리스트·맵 (안쪽까지).
fn const_data(e: &Expr) -> Option<VmValue> {
    match &e.kind {
        ExprKind::List(items) => items.iter().map(const_data).collect::<Option<Vec<_>>>().map(VmValue::list),
        ExprKind::Map(entries) => {
            let mut m = OrderedMap::with_capacity(entries.len());
            for (k, v) in entries {
                let k = match k {
                    MapKey::Int(n) => Key::Int(*n),
                    MapKey::Str(s) | MapKey::Ident(s) => Key::from(s.as_str()),
                };
                m.insert_key(k, const_data(v)?);
            }
            Some(VmValue::map(m))
        }
        _ => const_eval(e),
    }
}

// ============================================================================
// 진입점
// ============================================================================

pub struct CompileOutput {
    pub main_fn: Arc<CompiledFn>,
    pub global_count: u16,
    pub global_names: HashMap<String, u16>,
}

pub fn compile(prog: &Program) -> Result<CompileOutput, Vec<CompileError>> {
    compile_with_file(prog, None)
}

/// 소스 파일 경로를 기록하며 컴파일 (import 모듈용 — 런타임 에러가 모듈 파일 위치를 가리키게).
pub fn compile_with_file(prog: &Program, file: Option<&str>) -> Result<CompileOutput, Vec<CompileError>> {
    let mut c = Compiler::new();
    c.file = file.map(Arc::from);
    c.src_dir = file.map(|f| Arc::from(dir_of(f)));
    c.run(prog)
}

/// 메인 스크립트 컴파일: 에러 표시는 메인 파일 형식(파일 이름 없음) 그대로 두고, 상대 경로 import의
/// 기준 디렉터리만 스크립트 위치로 기록한다.
pub fn compile_main(prog: &Program, script_path: &str) -> Result<CompileOutput, Vec<CompileError>> {
    let mut c = Compiler::new();
    c.src_dir = Some(Arc::from(dir_of(script_path)));
    c.run(prog)
}

/// REPL용 증분 컴파일: 이전 입력들이 만든 전역(이름→슬롯)을 이어받아 같은 배치를 유지한다.
/// 돌려주는 global_names에는 이어받은 것과 새로 선언된 전역이 모두 담긴다.
pub fn compile_repl(prog: &Program, seed_globals: &HashMap<String, u16>) -> Result<CompileOutput, Vec<CompileError>> {
    let mut c = Compiler::new();
    c.repl = true;
    c.globals = seed_globals.iter().map(|(n, s)| (n.clone(), *s as u32)).collect();
    c.global_vars = vec![true; seed_globals.len()];
    c.run(prog)
}

/// 파일 경로의 디렉터리 ("main.bang" → "", "lib/a.bang" → "lib").
fn dir_of(path: &str) -> String {
    std::path::Path::new(path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

impl Compiler {
    fn run(mut self, prog: &Program) -> Result<CompileOutput, Vec<CompileError>> {
        let main_fn = Arc::new(self.program(prog));
        if self.globals.len() > u16::MAX as usize {
            self.error("최상위 선언이 너무 많습니다 (최대 65535개)", Span::new(1, 1));
        }
        if !self.errors.is_empty() {
            return Err(self.errors);
        }
        Ok(CompileOutput {
            main_fn,
            global_count: self.globals.len() as u16,
            global_names: self.globals.into_iter().map(|(n, s)| (n, s as u16)).collect(),
        })
    }
}
