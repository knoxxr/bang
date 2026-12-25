//! 실행 루프 — 명령 하나하나의 의미. 안전성 근거는 상위 모듈 문서 참고.
//!
//! 빠른 경로(정수·리스트 인덱스 등)만 여기에 두고, 나머지는 `ops`의 함수나 #[inline(never)] 보조 함수로
//! 넘긴다. 루프 본문이 작아야 CPU 명령 캐시와 컴파일러의 레지스터 할당이 잘 듣는다.

use super::*;
use crate::op::{Op, PathOp, VarKind};

/// 산술 빠른 경로: 정수끼리(넘침 검사)·실수끼리. 그 밖은 느린 경로.
macro_rules! fast_arith {
    ($a:expr, $b:expr, $checked:ident, $f:tt) => {
        match ($a, $b) {
            (VmValue::Int(x), VmValue::Int(y)) => x.$checked(*y).map(VmValue::Int),
            (VmValue::Float(x), VmValue::Float(y)) => Some(VmValue::Float(x $f y)),
            _ => None,
        }
    };
}

macro_rules! fast_cmp {
    ($a:expr, $b:expr, $o:tt, $slow:expr) => {
        match ($a, $b) {
            (VmValue::Int(x), VmValue::Int(y)) => Ok(x $o y),
            (VmValue::Float(x), VmValue::Float(y)) => Ok(x $o y),
            (a, b) => compare_slow($slow, a, b),
        }
    };
}

impl Vm {
    pub(super) fn run_loop(&mut self, stop: usize) -> Result<(), RuntimeError> {
        let ctl = self.ctl.clone();
        let fast = self.fast;
        let mut pc: usize;
        let mut fbase: usize;
        let mut regs: *mut VmValue;
        let mut code: *const Op;
        let mut consts: *const VmValue;
        let mut clo: *const VmClosure;

        // 현재 프레임의 상태를 지역 변수로 (프레임이 없으면 끝)
        macro_rules! load {
            () => {{
                let Some(f) = self.frames.last() else { return Ok(()) };
                pc = f.pc;
                fbase = f.base;
                clo = &*f.closure;
                code = f.closure.func.code.as_ptr();
                consts = f.closure.func.consts.as_ptr();
                debug_assert!(f.base + f.closure.func.nregs <= self.stack.len());
                // Safety: push_frame이 창 전체가 stack 안에 있음을 보장한다.
                regs = unsafe { self.stack.as_mut_ptr().add(fbase) };
            }};
        }
        // 스택이 옮겨졌을 수 있을 때 레지스터 포인터만 다시
        macro_rules! rebase {
            () => {
                regs = unsafe { self.stack.as_mut_ptr().add(fbase) }
            };
        }
        macro_rules! save {
            () => {
                if let Some(f) = self.frames.last_mut() {
                    f.pc = pc;
                }
            };
        }
        macro_rules! tri {
            ($r:expr) => {
                match $r {
                    Ok(v) => v,
                    Err(e) => {
                        save!();
                        return Err(e);
                    }
                }
            };
        }
        // Safety (아래 매크로들): 번호는 컴파일러가 nregs·consts 범위 안으로 만든다.
        macro_rules! reg {
            ($i:expr) => {
                unsafe { regs.add($i as usize) }
            };
        }
        macro_rules! r {
            ($i:expr) => {
                unsafe { &*regs.add($i as usize) }
            };
        }
        macro_rules! rm {
            ($i:expr) => {
                unsafe { &mut *regs.add($i as usize) }
            };
        }
        macro_rules! k {
            ($i:expr) => {
                unsafe { &*consts.add($i as usize) }
            };
        }
        macro_rules! set {
            ($i:expr, $v:expr) => {{
                let v = $v;
                unsafe { put(regs.add($i as usize), v) }
            }};
        }
        macro_rules! take {
            ($i:expr) => {
                std::mem::take(rm!($i))
            };
        }
        macro_rules! jump {
            ($off:expr) => {
                pc = (pc as isize + $off as isize) as usize
            };
        }
        macro_rules! arith {
            ($dst:expr, $a:expr, $b:expr, $checked:ident, $f:tt, $op:expr) => {{
                let v = match fast_arith!($a, $b, $checked, $f) {
                    Some(v) => v,
                    None => tri!(arith_slow($op, $a, $b)),
                };
                set!($dst, v);
            }};
        }
        macro_rules! cmp_jump {
            ($a:expr, $b:expr, $o:tt, $slow:expr, $off:expr, $want:expr) => {{
                if tri!(fast_cmp!($a, $b, $o, $slow)) == $want {
                    jump!($off);
                }
            }};
        }
        macro_rules! check_cancel {
            () => {
                if ctl.is_cancelled() {
                    tri!(Err(ctl.error()));
                }
            };
        }

        load!();
        loop {
            // Safety: 코드는 Return 계열로 끝나고 모든 이동은 코드 안에 떨어진다.
            let op = unsafe { &*code.add(pc) };
            pc += 1;
            match *op {
                // ── 값 싣기·옮기기 ──
                Op::LoadK { dst, k } => set!(dst, k!(k).clone()),
                Op::LoadInt { dst, v } => set!(dst, VmValue::Int(v as i64)),
                Op::LoadBool { dst, v } => set!(dst, VmValue::Bool(v)),
                Op::LoadNil { dst } => set!(dst, VmValue::Nil),
                Op::LoadUndef { dst } => set!(dst, VmValue::Undef),
                Op::Move { dst, src } => set!(dst, r!(src).clone()),
                Op::Take { dst, src } => set!(dst, take!(src)),
                Op::Release { r } => {
                    let v = take!(r);
                    if v.is_heap() {
                        self.discard(v);
                    }
                }

                // ── 변수 ──
                Op::GetGlobal { dst, slot } => {
                    let g = unsafe { &(*clo).globals };
                    match g.get(slot as usize) {
                        Some(v) => set!(dst, v),
                        None => tri!(Err(undefined_global(g, slot as usize))),
                    }
                }
                Op::SetGlobal { src, slot } => {
                    unsafe { &(*clo).globals }.set(slot as usize, take!(src));
                }
                Op::GetUp { dst, i } => {
                    let v = unsafe { &(&(*clo).upvals)[i as usize] }.get();
                    if matches!(v, VmValue::Undef) {
                        tri!(Err(undefined_cell()));
                    }
                    set!(dst, v);
                }
                Op::SetUp { src, i } => drop(unsafe { &(&(*clo).upvals)[i as usize] }.replace(take!(src))),
                Op::NewCell { r, src } => {
                    let cell = VmValue::Cell(Arc::new(VarCell::new(take!(src))));
                    let old = std::mem::replace(rm!(r), cell);
                    if old.is_heap() {
                        self.discard(old);
                    }
                }
                Op::GetCell { dst, r } => {
                    let v = if let VmValue::Cell(c) = r!(r) { c.get() } else { VmValue::Undef };
                    if matches!(v, VmValue::Undef) {
                        tri!(Err(undefined_cell()));
                    }
                    set!(dst, v);
                }
                Op::SetCell { src, r } => {
                    let v = take!(src);
                    if let VmValue::Cell(c) = r!(r) {
                        drop(c.replace(v));
                    }
                }

                // ── 산술 ──
                Op::Add { dst, a, b } => {
                    if let Some(v) = fast_arith!(r!(a), r!(b), checked_add, +) {
                        set!(dst, v);
                    } else {
                        if dst == a && is_shared(r!(a)) {
                            self.sweep(pc - 1);
                        }
                        let (d, x, y) = (reg!(dst), reg!(a), reg!(b));
                        tri!(unsafe { add_slow(d, x, y) });
                    }
                }
                Op::AddK { dst, a, k } => {
                    if let Some(v) = fast_arith!(r!(a), k!(k), checked_add, +) {
                        set!(dst, v);
                    } else {
                        if dst == a && is_shared(r!(a)) {
                            self.sweep(pc - 1);
                        }
                        let (d, x, y) = (reg!(dst), reg!(a), k!(k));
                        tri!(unsafe { add_slow(d, x, y) });
                    }
                }
                Op::Sub { dst, a, b } => arith!(dst, r!(a), r!(b), checked_sub, -, Arith::Sub),
                Op::Mul { dst, a, b } => arith!(dst, r!(a), r!(b), checked_mul, *, Arith::Mul),
                Op::Div { dst, a, b } => set!(dst, tri!(arith_slow(Arith::Div, r!(a), r!(b)))),
                Op::Mod { dst, a, b } => arith!(dst, r!(a), r!(b), checked_rem, %, Arith::Mod),
                Op::SubK { dst, a, k } => arith!(dst, r!(a), k!(k), checked_sub, -, Arith::Sub),
                Op::MulK { dst, a, k } => arith!(dst, r!(a), k!(k), checked_mul, *, Arith::Mul),
                Op::DivK { dst, a, k } => set!(dst, tri!(arith_slow(Arith::Div, r!(a), k!(k)))),
                Op::ModK { dst, a, k } => arith!(dst, r!(a), k!(k), checked_rem, %, Arith::Mod),
                Op::Neg { dst, a } => {
                    tri!(settle(rm!(a)));
                    set!(dst, tri!(ops::neg(r!(a))));
                }
                Op::Not { dst, a } => set!(dst, VmValue::Bool(!tri!(truthy(r!(a))))),

                // ── 비교 ──
                Op::Compare { dst, a, b, cmp } => set!(dst, VmValue::Bool(tri!(compare_slow(cmp, r!(a), r!(b))))),
                Op::CompareK { dst, a, k, cmp } => set!(dst, VmValue::Bool(tri!(compare_slow(cmp, r!(a), k!(k))))),
                Op::In { dst, a, b, neg } => {
                    tri!(settle(rm!(a)));
                    tri!(settle(rm!(b)));
                    set!(dst, VmValue::Bool(tri!(ops::contains(r!(b), r!(a))) != neg));
                }

                // ── 이동 ──
                Op::Jump { off } => jump!(off),
                Op::Loop { off } => {
                    check_cancel!();
                    jump!(off);
                }
                Op::JumpF { a, off } => {
                    if !tri!(truthy(r!(a))) {
                        jump!(off);
                    }
                }
                Op::JumpT { a, off } => {
                    if tri!(truthy(r!(a))) {
                        jump!(off);
                    }
                }
                Op::AndJump { a, off } => {
                    tri!(settle(rm!(a)));
                    if !r!(a).is_truthy() {
                        jump!(off);
                    }
                }
                Op::OrJump { a, off } => {
                    tri!(settle(rm!(a)));
                    if r!(a).is_truthy() {
                        jump!(off);
                    }
                }
                Op::JumpNil { a, off } => {
                    tri!(settle(rm!(a)));
                    if matches!(r!(a), VmValue::Nil) {
                        jump!(off);
                    }
                }
                Op::JumpSome { a, off } => {
                    tri!(settle(rm!(a)));
                    if !matches!(r!(a), VmValue::Nil) {
                        jump!(off);
                    }
                }
                Op::JumpLt { a, b, off, want } => cmp_jump!(r!(a), r!(b), <, Cmp::Lt, off, want),
                Op::JumpLe { a, b, off, want } => cmp_jump!(r!(a), r!(b), <=, Cmp::Le, off, want),
                Op::JumpGt { a, b, off, want } => cmp_jump!(r!(a), r!(b), >, Cmp::Gt, off, want),
                Op::JumpGe { a, b, off, want } => cmp_jump!(r!(a), r!(b), >=, Cmp::Ge, off, want),
                Op::JumpEq { a, b, off, want } => cmp_jump!(r!(a), r!(b), ==, Cmp::Eq, off, want),
                Op::JumpLtK { a, k, off, want } => cmp_jump!(r!(a), k!(k), <, Cmp::Lt, off, want),
                Op::JumpLeK { a, k, off, want } => cmp_jump!(r!(a), k!(k), <=, Cmp::Le, off, want),
                Op::JumpGtK { a, k, off, want } => cmp_jump!(r!(a), k!(k), >, Cmp::Gt, off, want),
                Op::JumpGeK { a, k, off, want } => cmp_jump!(r!(a), k!(k), >=, Cmp::Ge, off, want),
                Op::JumpEqK { a, k, off, want } => cmp_jump!(r!(a), k!(k), ==, Cmp::Eq, off, want),
                Op::JumpIfArg { r, off } => {
                    if !matches!(r!(r), VmValue::Undef) {
                        jump!(off);
                    }
                }

                // ── 호출 ──
                Op::Call { dst, base, argc } => {
                    save!();
                    if let VmValue::Closure(_) = r!(base) {
                        let VmValue::Closure(c) = take!(base) else { continue };
                        self.push_frame(c.into(), fbase + base as usize + 1, argc as usize, fbase + dst as usize)?;
                        load!();
                    } else {
                        self.call_other(fbase, dst, base, argc as usize)?;
                        load!();
                    }
                }
                Op::CallGlobal { dst, base, argc, slot } => {
                    save!();
                    let g = unsafe { &(*clo).globals };
                    if let Some(VmValue::Closure(c)) = g.constant(slot as usize) {
                        // Safety: 이 함수는 부르는 프레임의 클로저 → 전역 → 상수 슬롯이 붙잡고 있고,
                        // 새 프레임은 부르는 프레임보다 먼저 없어진다.
                        let c = unsafe { Callee::borrowed(c) };
                        self.push_frame(c, fbase + base as usize + 1, argc as usize, fbase + dst as usize)?;
                    } else {
                        let Some(v) = g.get(slot as usize) else { return Err(undefined_global(g, slot as usize)) };
                        set!(base, v);
                        self.call_other(fbase, dst, base, argc as usize)?;
                    }
                    load!();
                }
                Op::CallBuiltin { dst, base, argc, own, idx } => {
                    if let Some(f) = unsafe { fast.get_unchecked(idx as usize) } {
                        // Safety: 인자 레지스터는 창 안에 있고, 빠른 함수는 값을 읽기만 한다.
                        let args = unsafe { std::slice::from_raw_parts(regs.add(base as usize), argc as usize) };
                        if let Some(v) = f(args) {
                            if own {
                                (0..argc as usize).for_each(|i| set!(base as usize + i, VmValue::Nil));
                            }
                            set!(dst, v);
                            continue;
                        }
                    }
                    save!();
                    let mut args = Vec::with_capacity(argc as usize);
                    for i in 0..argc as usize {
                        let v = if own { take!(base as usize + i) } else { r!(base as usize + i).clone() };
                        args.push(builtin_arg(idx as usize, v, Span::new(0, 0))?);
                    }
                    let span = self.current_span();
                    let v = self.call_builtin(idx as usize, args, span)?;
                    rebase!();
                    set!(dst, v);
                }
                Op::CallMethod { dst, base, argc, site } => {
                    save!();
                    self.call_method(fbase, dst, base, argc as usize, site)?;
                    load!();
                }
                Op::CallSpread { dst, base } => {
                    save!();
                    self.call_spread(fbase, dst, base)?;
                    load!();
                }
                Op::LoadMethod { base, site } => {
                    tri!(settle(rm!(base)));
                    let f = unsafe { &(*clo).func };
                    let (callee, args) = tri!(load_method(take!(base), &f.methods[site as usize]));
                    set!(base, callee);
                    set!(base + 1, VmValue::list(args));
                }
                Op::ArgExtend { args, src } => {
                    tri!(settle(rm!(src)));
                    let v = take!(src);
                    if let VmValue::Map(_) = v {
                        if let VmValue::Nil = r!(args + 1) {
                            set!(args + 1, VmValue::map(crate::omap::OrderedMap::new()));
                        }
                        tri!(merge_named(rm!(args + 1), v));
                    } else {
                        tri!(extend_list(rm!(args), v));
                    }
                }
                Op::Closure { dst, k } => {
                    if let VmValue::Function(f) = k!(k) {
                        let mut upvals = Vec::with_capacity(f.upvals.len());
                        for u in &f.upvals {
                            upvals.push(if u.is_local {
                                match r!(u.index) {
                                    VmValue::Cell(c) => c.clone(),
                                    other => Arc::new(VarCell::new(other.clone())),
                                }
                            } else {
                                unsafe { (&(*clo).upvals)[u.index as usize].clone() }
                            });
                        }
                        let globals = unsafe { (*clo).globals.clone() };
                        set!(dst, VmValue::Closure(Arc::new(VmClosure { func: f.clone(), upvals, globals })));
                    }
                }
                Op::Return { src } => {
                    let mut v = take!(src);
                    if let VmValue::Future(_) = v {
                        tri!(settle(&mut v));
                    }
                    if self.leave(&mut pc, v)? <= stop {
                        return Ok(());
                    }
                    load!();
                }
                Op::ReturnNil => {
                    if self.leave(&mut pc, VmValue::Nil)? <= stop {
                        return Ok(());
                    }
                    load!();
                }

                // ── 컬렉션 ──
                Op::MakeList { dst, base, n } => {
                    let items = (0..n).map(|i| take!(base + i)).collect();
                    set!(dst, VmValue::list(items));
                }
                Op::ListPush { list, base, n } => {
                    if let VmValue::List(l) = rm!(list) {
                        Arc::make_mut(l).extend((0..n).map(|i| take!(base + i)));
                    }
                }
                Op::AddList { r, base, n } => {
                    if is_shared(r!(r)) {
                        self.sweep(pc - 1);
                    }
                    if let VmValue::List(l) = rm!(r) {
                        Arc::make_mut(l).extend((0..n).map(|i| take!(base + i)));
                    } else {
                        // 리스트가 아니면 원래의 덧셈이 판단한다 (Future 해소·타입 에러)
                        let rhs = VmValue::list((0..n).map(|i| take!(base + i)).collect());
                        let (d, x) = (reg!(r), reg!(r));
                        tri!(unsafe { add_slow(d, x, &rhs) });
                    }
                }
                Op::ListExtend { list, src } => {
                    tri!(settle(rm!(src)));
                    tri!(extend_list(rm!(list), take!(src)));
                }
                Op::MakeMap { dst, base, n } => {
                    let mut m = crate::omap::OrderedMap::with_capacity(n as usize);
                    for i in 0..n {
                        let key = tri!(to_key(r!(base + 2 * i)));
                        m.insert_key(key, take!(base + 2 * i + 1));
                    }
                    set!(dst, VmValue::map(m));
                }
                Op::MapInsert { map, base, n } => {
                    if let VmValue::Map(m) = rm!(map) {
                        let m = Arc::make_mut(m);
                        for i in 0..n {
                            tri!(settle(rm!(base + 2 * i)));
                            let key = tri!(to_key(r!(base + 2 * i)));
                            m.insert_key(key, take!(base + 2 * i + 1));
                        }
                    }
                }
                Op::MapExtend { map, src } => {
                    tri!(settle(rm!(src)));
                    tri!(extend_map(rm!(map), take!(src)));
                }
                Op::Index { dst, obj, key } => {
                    if let (VmValue::List(l), VmValue::Int(i)) = (r!(obj), r!(key)) {
                        if let Some(v) = usize::try_from(*i).ok().and_then(|i| l.get(i)) {
                            let v = v.clone();
                            set!(dst, v);
                            continue;
                        }
                    }
                    tri!(settle(rm!(obj)));
                    tri!(settle(rm!(key)));
                    set!(dst, tri!(ops::index(r!(obj), r!(key))));
                }
                Op::IndexK { dst, obj, k } => {
                    tri!(settle(rm!(obj)));
                    set!(dst, tri!(ops::index(r!(obj), k!(k))));
                }
                Op::Field { dst, obj, k } => {
                    let name = if let VmValue::Str(s) = k!(k) { s } else { continue };
                    if let VmValue::Map(m) = r!(obj) {
                        if let Some(v) = m.get_str(name) {
                            let v = v.clone();
                            set!(dst, v);
                            continue;
                        }
                    }
                    tri!(settle(rm!(obj)));
                    set!(dst, tri!(ops::field(r!(obj), name)));
                }
                Op::IndexOpt { dst, obj, key, nil_ok } => {
                    tri!(settle(rm!(obj)));
                    tri!(settle(rm!(key)));
                    set!(dst, tri!(ops::index_opt(r!(obj), r!(key), nil_ok)));
                }
                Op::MapRest { dst, src, base, n } => {
                    tri!(settle(rm!(src)));
                    let keys = unsafe { std::slice::from_raw_parts(regs.add(base as usize), n as usize) };
                    set!(dst, tri!(map_rest(r!(src), keys)));
                }
                Op::Slice { dst, obj, base } => {
                    tri!(settle(rm!(obj)));
                    tri!(settle(rm!(base)));
                    tri!(settle(rm!(base + 1)));
                    set!(dst, tri!(ops::slice(r!(obj), r!(base), r!(base + 1))));
                }
                Op::SetIndex { obj, key, val, take } => {
                    let v = if take { take!(val) } else { r!(val).clone() };
                    if let (VmValue::List(l), VmValue::Int(i)) = (rm!(obj), r!(key)) {
                        if let Some(slot) = usize::try_from(*i).ok().and_then(|i| unique(l).and_then(|l| l.get_mut(i)))
                        {
                            unsafe { put(slot, v) };
                            continue;
                        }
                    }
                    tri!(settle(rm!(obj)));
                    tri!(settle(rm!(key)));
                    if is_shared(r!(obj)) {
                        self.sweep(pc - 1);
                    }
                    tri!(ops::set_index(rm!(obj), r!(key), v));
                }
                Op::SetPath { slot, base, depth, kind, op, want } => {
                    save!();
                    let v = self.set_var_path(fbase, slot, base, depth, kind, op, want)?;
                    set!(base + depth as u16, v);
                }
                Op::AddVar { slot, base, kind } => {
                    tri!(settle(rm!(base)));
                    tri!(settle(rm!(base + 1)));
                    let (old, rhs) = (take!(base), take!(base + 1));
                    save!();
                    self.sweep(pc - 1);
                    self.update_var(slot, kind, Some(old), |v| ops::add_assign(v, &rhs))?;
                }
                Op::PushVar { slot, base, kind } => {
                    let (old, val) = if kind == VarKind::Reg {
                        (None, base)
                    } else {
                        tri!(settle(rm!(base)));
                        (Some(take!(base)), base + 1)
                    };
                    let val = tri!(auto_resolve(take!(val), Span::new(0, 0)));
                    if kind == VarKind::Reg {
                        let x = rm!(slot);
                        if let VmValue::List(l) = x {
                            if let Some(l) = unique(l) {
                                l.push(val);
                                continue;
                            }
                        }
                        tri!(settle(x));
                        self.sweep(pc - 1);
                        tri!(ops::push(rm!(slot), val));
                    } else {
                        save!();
                        self.sweep(pc - 1);
                        self.update_var(slot, kind, old, move |v| ops::push(v, val))?;
                    }
                }
                Op::Unpack { src, base, n } => {
                    tri!(settle(rm!(src)));
                    let items = tri!(unpack(r!(src), n as usize));
                    for (i, v) in items.iter().enumerate() {
                        set!(base as usize + i, v.clone());
                    }
                }

                Op::UnpackRest { src, base, n } => {
                    tri!(settle(rm!(src)));
                    let (head, tail) = tri!(unpack_rest(r!(src), n as usize));
                    for (i, v) in head.iter().enumerate() {
                        set!(base as usize + i, v.clone());
                    }
                    set!(base + n, tail);
                }

                Op::UnpackSome { src, base, n, min, rest } => {
                    tri!(settle(rm!(src)));
                    let items = tri!(unpack_some(r!(src), min as usize, n as usize, rest));
                    for i in 0..n as usize {
                        set!(base as usize + i, items.get(i).cloned().unwrap_or(VmValue::Undef));
                    }
                    if rest {
                        set!(base + n, VmValue::list(items.get(n as usize..).unwrap_or_default().to_vec()));
                    }
                }

                // ── 반복 ──
                Op::ForPrep { base } => {
                    tri!(for_prepare(rm!(base)));
                    set!(base + 1, VmValue::Int(0));
                }
                Op::ForNext { base, var, off, n } => {
                    check_cancel!();
                    let mut pos = if let VmValue::Int(p) = r!(base + 1) { *p as usize } else { 0 };
                    if n < 2 {
                        let next = match r!(base) {
                            VmValue::List(l) => l.get(pos).map(|v| {
                                pos += 1;
                                v.clone()
                            }),
                            other => tri!(for_next(other, &mut pos)),
                        };
                        if let Some(v) = next {
                            set!(var, v);
                            set!(base + 1, VmValue::Int(pos as i64));
                            jump!(off);
                            continue;
                        }
                    } else if tri!(for_next_unpacked(r!(base), &mut pos, unsafe {
                        // Safety: var..var+n은 창 안의 서로 다른 레지스터이고 base와 겹치지 않는다.
                        std::slice::from_raw_parts_mut(regs.add(var as usize), n as usize)
                    })) {
                        set!(base + 1, VmValue::Int(pos as i64));
                        jump!(off);
                        continue;
                    }
                    set!(base, VmValue::Nil);
                }
                Op::RangePrep { base, var, off } => {
                    for i in 0..3 {
                        tri!(settle(rm!(base + i)));
                    }
                    let (start, count, step) = tri!(range_prepare(r!(base), r!(base + 1), r!(base + 2)));
                    if count == 0 {
                        jump!(off);
                    } else {
                        set!(base, VmValue::Int(start));
                        set!(base + 1, VmValue::Int(count - 1));
                        set!(base + 2, VmValue::Int(step));
                        set!(var, VmValue::Int(start));
                    }
                }
                Op::RangeNext { base, var, off } => {
                    check_cancel!();
                    if let (VmValue::Int(cur), VmValue::Int(left), VmValue::Int(step)) =
                        (rm!(base), rm!(base + 1), r!(base + 2))
                    {
                        if *left > 0 {
                            *left -= 1;
                            *cur += *step;
                            let v = *cur;
                            set!(var, VmValue::Int(v));
                            jump!(off);
                        }
                    }
                }

                // ── 문자열 ──
                Op::Fmt { dst, src, k } => {
                    let v = tri!(deep_resolve(take!(src), Span::new(0, 0)));
                    set!(dst, tri!(format_value(&v, k!(k))));
                }
                Op::BuildStr { dst, base, n } => {
                    let mut out = String::new();
                    for i in 0..n {
                        tri!(append_str(&mut out, take!(base + i)));
                    }
                    set!(dst, VmValue::str(out));
                }

                // ── 타입 ──
                Op::CheckType { r, t, what } => {
                    tri!(settle(rm!(r)));
                    let f = unsafe { &(*clo).func };
                    tri!(check_type(f, r!(r), t, what));
                }
                Op::IsType { dst, a, t } => {
                    tri!(settle(rm!(a)));
                    let f = unsafe { &(*clo).func };
                    let ok = f.types.get(t as usize).is_some_and(|t| t.matches(r!(a)));
                    set!(dst, VmValue::Bool(ok));
                }
                Op::BindType { src, k } => {
                    tri!(settle(rm!(src)));
                    match (r!(src), k!(k)) {
                        (VmValue::Type(t), VmValue::Type(slot)) => slot.define(crate::types::Type::Named(t.clone())),
                        (other, VmValue::Type(slot)) => {
                            let m = format!("'{}'은(는) 타입이 아님 — {} 값입니다", slot.name, other.type_name());
                            tri!(Err(err(kind::TYPE, m)));
                        }
                        _ => {}
                    }
                }

                // ── 동시성·예외 ──
                Op::Spawn { dst, base, argc, used } => {
                    save!();
                    let args = (0..argc).map(|i| take!(base + 1 + i)).collect();
                    let span = self.current_span();
                    let f = self.spawn(take!(base), args, used, span)?;
                    set!(dst, f);
                }
                Op::ParEnter => {
                    self.par.push((self.frames.len(), self.tasks.len()));
                    self.mark_dirty();
                }
                Op::ParExit => {
                    if let Some((_, start)) = self.par.pop() {
                        tri!(self.join_tasks(start));
                    }
                }
                Op::TryEnter { r, off, fin } => {
                    let handler = Handler {
                        depth: self.frames.len(),
                        pc: (pc as isize + off as isize) as usize,
                        reg: r as usize,
                        par: self.par.len(),
                        fin,
                    };
                    self.handlers.push(handler);
                    self.mark_dirty();
                }
                Op::TryExit => {
                    self.handlers.pop();
                }
                Op::Throw { a } => {
                    let v = tri!(auto_resolve(take!(a), Span::new(0, 0)));
                    let (e, at) = self.rethrow(v);
                    pc = at.unwrap_or(pc);
                    save!();
                    return Err(e);
                }
                Op::Rethrow => {
                    if let Some(s) = self.suspended.pop() {
                        if s.cancelled {
                            ctl.cancel();
                        }
                        pc = s.pc;
                        tri!(Err(s.error));
                    }
                }
                Op::DropErr => {
                    if let Some(s) = self.suspended.pop() {
                        // 취소는 삼킬 수 없다
                        if s.cancelled {
                            ctl.cancel();
                        }
                    }
                }
                Op::NoMatch { a } => tri!(Err(no_match(r!(a)))),
                Op::IsList { dst, a, n, exact } => {
                    tri!(settle(rm!(a)));
                    let n = n as usize;
                    let ok = matches!(r!(a), VmValue::List(l) if if exact { l.len() == n } else { l.len() >= n });
                    set!(dst, VmValue::Bool(ok));
                }
                Op::MapGetOr { dst, a, k, off } => {
                    tri!(settle(rm!(a)));
                    let found = match r!(a) {
                        VmValue::Map(m) => tri!(map_lookup(m, k!(k))).cloned(),
                        _ => None,
                    };
                    match found {
                        Some(v) => set!(dst, v),
                        None => jump!(off),
                    }
                }
            }
        }
    }

    fn mark_dirty(&mut self) {
        if let Some(f) = self.frames.last_mut() {
            f.dirty = true;
        }
    }

    /// 지금 함수에서 v를 돌려주며 나간다. 남은 프레임 수를 돌려준다.
    #[inline(always)]
    fn leave(&mut self, pc: &mut usize, v: VmValue) -> Result<usize, RuntimeError> {
        if self.frames.last().is_some_and(|f| f.dirty) {
            // 작업 조인이 실패할 수 있다 — 프레임은 아직 있으므로 위치가 정확하다
            if let Some(f) = self.frames.last_mut() {
                f.pc = *pc;
            }
            self.frame_exit()?;
        }
        if let Some(f) = self.frames.pop() {
            let n = f.closure.func.nregs;
            // Safety: 창 [base, base+nregs)와 ret은 stack 안이다 (push_frame이 확인).
            unsafe {
                let regs = self.stack.as_mut_ptr().add(f.base);
                for i in 0..n {
                    let p = regs.add(i);
                    if (*p).is_heap() {
                        let old = std::ptr::replace(p, VmValue::Nil);
                        if let VmValue::Cell(_) = old {
                            self.discard(old);
                        }
                    }
                }
                put(self.stack.as_mut_ptr().add(f.ret), v);
            }
        }
        Ok(self.frames.len())
    }

    /// 클로저가 아닌 값을 부르기: 내장 함수 값, Future(해소 후 다시), 그 밖은 에러.
    #[inline(never)]
    fn call_other(&mut self, fbase: usize, dst: u16, base: u16, argc: usize) -> Result<(), RuntimeError> {
        let at = fbase + base as usize;
        let span = self.current_span();
        let callee = auto_resolve(std::mem::take(&mut self.stack[at]), span)?;
        match callee {
            VmValue::Closure(c) => self.push_frame(c.into(), at + 1, argc, fbase + dst as usize),
            VmValue::Builtin(idx) => {
                let args = self.take_args(idx, at + 1, argc, span)?;
                let v = self.call_builtin(idx, args, span)?;
                self.stack[fbase + dst as usize] = v;
                Ok(())
            }
            other => Err(not_callable(&other, span)),
        }
    }

    fn take_args(&mut self, idx: usize, at: usize, n: usize, span: Span) -> Result<Vec<VmValue>, RuntimeError> {
        self.stack[at..at + n].iter_mut().map(|v| builtin_arg(idx, std::mem::take(v), span)).collect()
    }

    /// `x.f(args)`: 맵에 키 f가 있으면 그 값을 부르고(객체 관용구), 아니면 내장 함수 f(x, args).
    #[inline(never)]
    fn call_method(&mut self, fbase: usize, dst: u16, base: u16, argc: usize, site: u32) -> Result<(), RuntimeError> {
        let at = fbase + base as usize;
        let Some(func) = self.frames.last().map(|f| f.closure.func.clone()) else { return Ok(()) };
        let site = &func.methods[site as usize];
        if !site.builtin.is_some_and(crate::stdlib::takes_future) {
            settle(&mut self.stack[at])?;
        }
        let member = match &self.stack[at] {
            VmValue::Map(m) => m.get_str(&site.name).cloned(),
            _ => None,
        };
        if let Some(member) = member {
            if let VmValue::Closure(c) = member {
                self.stack[at] = VmValue::Nil;
                return self.push_frame(c.into(), at + 1, argc, fbase + dst as usize);
            }
            self.stack[at] = member;
            return self.call_other(fbase, dst, base, argc);
        }
        let Some(idx) = site.builtin else {
            // 메서드도 내장 함수도 아님 → 없는 필드 에러
            return ops::field(&self.stack[at], &site.name).map(|_| ());
        };
        if site.useless {
            return Err(useless_call(&site.name));
        }
        if let Some(f) = self.fast[idx] {
            if let Some(v) = f(&self.stack[at..=at + argc]) {
                self.stack[at..=at + argc].fill(VmValue::Nil);
                self.stack[fbase + dst as usize] = v;
                return Ok(());
            }
        }
        let span = self.current_span();
        let args = self.take_args(idx, at, argc + 1, span)?;
        let v = self.call_builtin(idx, args, span)?;
        self.stack[fbase + dst as usize] = v;
        Ok(())
    }

    /// 펼친 인자·이름 있는 인자가 있는 호출.
    #[inline(never)]
    fn call_spread(&mut self, fbase: usize, dst: u16, base: u16) -> Result<(), RuntimeError> {
        let at = fbase + base as usize;
        let span = self.current_span();
        let callee = auto_resolve(std::mem::take(&mut self.stack[at]), span)?;
        let mut args = match std::mem::take(&mut self.stack[at + 1]) {
            VmValue::List(l) => List::take(l),
            _ => Vec::new(),
        };
        if let VmValue::Map(named) = std::mem::take(&mut self.stack[at + 2]) {
            let VmValue::Closure(c) = &callee else {
                return Err(err(kind::ARGUMENT, "이름 있는 인자는 bang 함수에만 쓸 수 있습니다"));
            };
            bind_named(&c.func, &mut args, &named)?;
        }
        let n = args.len();
        self.reserve(at + 1 + n)?;
        match callee {
            VmValue::Closure(c) => {
                // 이 창 위쪽은 모두 비어 있다 (R[base+1..]는 마지막 임시 값들)
                for (i, a) in args.into_iter().enumerate() {
                    self.stack[at + 1 + i] = a;
                }
                let r = self.push_frame(c.into(), at + 1, n, fbase + dst as usize);
                if r.is_err() {
                    self.stack[at + 1..at + 1 + n].fill(VmValue::Nil);
                }
                r
            }
            VmValue::Builtin(idx) => {
                let args: Result<_, _> = args.into_iter().map(|a| builtin_arg(idx, a, span)).collect();
                let v = self.call_builtin(idx, args?, span)?;
                self.stack[fbase + dst as usize] = v;
                Ok(())
            }
            other => Err(not_callable(&other, span)),
        }
    }

    /// 변수 하나를 제자리에서 고친다. old는 식을 계산하기 전에 읽어 둔 값이다: 그 사이 변수가 다른 값이
    /// 되었다면(식이 부른 함수가 바꿈) 왼쪽을 먼저 읽는 원래 의미대로 old에 적용한 결과를 저장한다.
    fn update_var(
        &mut self,
        slot: u32,
        kind: VarKind,
        old: Option<VmValue>,
        f: impl FnOnce(&mut VmValue) -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        self.with_var(slot, kind, |v| {
            let Some(mut old) = old else { return f(v) };
            if same_container(&old, v) {
                drop(old);
                return f(v);
            }
            f(&mut old)?;
            *v = old;
            Ok(())
        })
    }

    /// 변수의 값에 접근한다 (셀은 잠근 채로).
    fn with_var<R>(
        &mut self,
        slot: u32,
        kind: VarKind,
        f: impl FnOnce(&mut VmValue) -> Result<R, RuntimeError>,
    ) -> Result<R, RuntimeError> {
        let Some(frame) = self.frames.last() else { return Err(undefined_cell()) };
        match kind {
            VarKind::Reg => {
                let at = frame.base + slot as usize;
                f(&mut self.stack[at])
            }
            VarKind::Cell => match &self.stack[frame.base + slot as usize] {
                VmValue::Cell(c) => c.with(f),
                _ => Err(undefined_cell()),
            },
            VarKind::Up => frame.closure.upvals[slot as usize].with(f),
            VarKind::Global => match &frame.closure.globals.slots[slot as usize] {
                GlobalSlot::Var(c) => c.with(|v| {
                    if matches!(v, VmValue::Undef) {
                        return Err(undefined_global(&frame.closure.globals, slot as usize));
                    }
                    f(v)
                }),
                GlobalSlot::Const(_) => Err(err(kind::ERROR, "내부 오류: 상수 전역에 대입")),
            },
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn set_var_path(
        &mut self,
        fbase: usize,
        slot: u32,
        base: u16,
        depth: u8,
        kind: VarKind,
        op: PathOp,
        want: bool,
    ) -> Result<VmValue, RuntimeError> {
        let at = fbase + base as usize;
        let depth = depth as usize;
        for i in 0..depth {
            settle(&mut self.stack[at + i])?;
        }
        if op != PathOp::Set {
            settle(&mut self.stack[at + depth])?;
        }
        // 변수가 Future면 기다려 결과로 바꿔 둔다 (셀을 잠근 채 기다리지 않는다)
        let pending =
            self.with_var(slot, kind, |v| Ok(if let VmValue::Future(f) = v { Some(f.clone()) } else { None }))?;
        if let Some(f) = pending {
            let v = f.resolve()?;
            self.with_var(slot, kind, |x| {
                *x = v;
                Ok(())
            })?;
        }
        let val = std::mem::take(&mut self.stack[at + depth]);
        let pc = self.frames.last().map_or(0, |f| f.pc.saturating_sub(1));
        self.sweep(pc);
        let mut keys = [const { VmValue::Nil }; 4];
        if depth <= keys.len() {
            for (i, k) in keys.iter_mut().take(depth).enumerate() {
                *k = std::mem::take(&mut self.stack[at + i]);
            }
            return self.with_var(slot, kind, |v| set_path(v, &keys[..depth], val, op, want));
        }
        let keys: Vec<VmValue> = self.stack[at..at + depth].iter_mut().map(std::mem::take).collect();
        self.with_var(slot, kind, |v| set_path(v, &keys, val, op, want))
    }
}

// ── 느린 경로 보조 함수 ─────────────────────────────────────────────────────

#[cold]
fn undefined_cell() -> RuntimeError {
    err(kind::ERROR, "아직 정의되지 않은 변수 — 선언이 실행되기 전에 사용했습니다")
}

/// 변수가 읽어 둔 그 컨테이너를 그대로 갖고 있는가.
fn same_container(a: &VmValue, b: &VmValue) -> bool {
    match (a, b) {
        (VmValue::List(x), VmValue::List(y)) => Arc::ptr_eq(x, y),
        (VmValue::Map(x), VmValue::Map(y)) => Arc::ptr_eq(x, y),
        (VmValue::Str(x), VmValue::Str(y)) => Arc::ptr_eq(x, y),
        (VmValue::Bytes(x), VmValue::Bytes(y)) => Arc::ptr_eq(x, y),
        _ => false,
    }
}

fn extend_list(l: &mut VmValue, src: VmValue) -> Result<(), RuntimeError> {
    let VmValue::List(l) = l else { return Ok(()) };
    // 빈 리스트에 통째로 붙이면 나눠 쓴다 (`[...xs]`, `f(...xs)`)
    if let (true, VmValue::List(s)) = (l.is_empty(), &src) {
        *l = s.clone();
        return Ok(());
    }
    let l = Arc::make_mut(l);
    match src {
        VmValue::List(s) => match Arc::try_unwrap(s) {
            Ok(mut s) => l.append(&mut s),
            Err(s) => l.extend(s.iter().cloned()),
        },
        other => {
            return Err(err(kind::TYPE, format!("펼치기(...): List 필요, {} 발견", other.type_name())));
        }
    }
    Ok(())
}

fn extend_map(m: &mut VmValue, src: VmValue) -> Result<(), RuntimeError> {
    let VmValue::Map(m) = m else { return Ok(()) };
    match src {
        VmValue::Map(s) if m.is_empty() => {
            *m = s;
            Ok(())
        }
        VmValue::Map(s) => {
            let m = Arc::make_mut(m);
            for (k, v) in s.iter() {
                m.insert_key(k.clone(), v.clone());
            }
            Ok(())
        }
        other => Err(err(kind::TYPE, format!("펼치기(...): Map 필요, {} 발견", other.type_name()))),
    }
}

/// 다음 원소를 분해해 out에 채운다. 끝이면 false.
fn for_next_unpacked(v: &VmValue, pos: &mut usize, out: &mut [VmValue]) -> Result<bool, RuntimeError> {
    if let (VmValue::Map(m), 2) = (v, out.len()) {
        let Some((k, x, next)) = m.next_from(*pos) else { return Ok(false) };
        *pos = next;
        out[0] = key_value(k);
        out[1] = x.clone();
        return Ok(true);
    }
    // 맵을 변수 2개가 아닌 개수로 받으면 [키, 값] 쌍의 분해 실패가 된다
    let item = match v {
        VmValue::Map(m) => m.next_from(*pos).map(|(k, x, _)| VmValue::list(vec![key_value(k), x.clone()])),
        other => for_next(other, pos)?,
    };
    let Some(item) = item else { return Ok(false) };
    let item = auto_resolve(item, Span::new(0, 0))?;
    let items = unpack(&item, out.len())?;
    for (slot, x) in out.iter_mut().zip(items.iter()) {
        *slot = x.clone();
    }
    Ok(true)
}

/// range(시작, 끝, 간격) → (시작, 횟수, 간격)
fn range_prepare(s: &VmValue, e: &VmValue, step: &VmValue) -> Result<(i64, i64, i64), RuntimeError> {
    let at = Span::new(0, 0);
    let (s, e, step) = (as_int(s, at)?, as_int(e, at)?, as_int(step, at)?);
    if step == 0 {
        return Err(err(kind::VALUE, "range: step는 0이 될 수 없음"));
    }
    Ok((s, range_count(s, e, step), step))
}

fn format_value(v: &VmValue, spec: &VmValue) -> Result<VmValue, RuntimeError> {
    let VmValue::Str(src) = spec else { return Ok(VmValue::Nil) };
    crate::stdlib::parse_format_spec(src)
        .and_then(|spec| crate::stdlib::apply_format(v, &spec))
        .map(VmValue::str)
        .map_err(|m| err(kind::VALUE, format!("형식 '{src}': {m}")))
}

fn append_str(out: &mut String, v: VmValue) -> Result<(), RuntimeError> {
    use std::fmt::Write;
    match v {
        VmValue::Str(s) => out.push_str(&s),
        // 값이 필요한 지점 → Future는 (print처럼) 깊게 해소
        v => {
            let v = deep_resolve(v, Span::new(0, 0))?;
            let _ = write!(out, "{v}");
        }
    }
    Ok(())
}

#[inline]
fn check_type(f: &CompiledFn, v: &VmValue, t: u16, what: u32) -> Result<(), RuntimeError> {
    match f.types.get(t as usize) {
        Some(t) if !t.matches(v) => Err(type_mismatch(f, v, t, what)),
        _ => Ok(()),
    }
}

#[cold]
fn type_mismatch(f: &CompiledFn, v: &VmValue, t: &crate::types::Type, what: u32) -> RuntimeError {
    let what = match what.checked_sub(1).and_then(|i| f.consts.get(i as usize)) {
        Some(VmValue::Str(w)) => w.as_str(),
        _ => "",
    };
    let text = match t.explain(v) {
        Some(m) => crate::types::mismatch_text(&m, what),
        None => format!("타입 불일치: {t} 기대 ({what})"),
    };
    err(kind::TYPE, text)
}

/// `x.f(...인자)`의 호출 대상과 첫 인자들: 맵의 필드 f면 그 값, 아니면 내장 함수 f와 x.
fn load_method(x: VmValue, site: &crate::value::MethodSite) -> Result<(VmValue, Vec<VmValue>), RuntimeError> {
    if let VmValue::Map(m) = &x {
        if let Some(f) = m.get_str(&site.name) {
            return Ok((f.clone(), Vec::new()));
        }
    }
    match site.builtin {
        Some(_) if site.useless => Err(useless_call(&site.name)),
        Some(i) => Ok((VmValue::Builtin(i), vec![x])),
        None => ops::field(&x, &site.name).map(|f| (f, Vec::new())),
    }
}

#[cold]
fn useless_call(name: &str) -> RuntimeError {
    err(
        kind::VALUE,
        format!(
            "x.{name}(...)의 결과가 버려짐 — {name}은(는) 새 값을 돌려줄 뿐 x를 바꾸지 않습니다. \
             x = x.{name}(...)처럼 대입하세요 (리스트 추가는 xs += [v])"
        ),
    )
}

/// 이름 있는 인자를 모은다. 같은 이름이 두 번 오면 에러.
fn merge_named(named: &mut VmValue, src: VmValue) -> Result<(), RuntimeError> {
    if let (VmValue::Map(m), VmValue::Map(s)) = (&*named, &src) {
        if let Some(k) = s.keys().find(|k| m.get_key(k).is_some()) {
            return Err(err(kind::ARGUMENT, format!("이름 있는 인자 '{k}'이(가) 두 번 전달됨")));
        }
    }
    extend_map(named, src)
}

fn map_rest(v: &VmValue, keys: &[VmValue]) -> Result<VmValue, RuntimeError> {
    let VmValue::Map(m) = v else {
        return Err(err(kind::TYPE, format!("맵 분해: Map 필요, {} 발견", v.type_name())));
    };
    let taken = keys.iter().map(to_key).collect::<Result<Vec<_>, _>>()?;
    let mut out = crate::omap::OrderedMap::new();
    for (k, x) in m.iter().filter(|(k, _)| !taken.contains(k)) {
        out.insert_key(k.clone(), x.clone());
    }
    Ok(VmValue::map(out))
}

fn unpack_some(v: &VmValue, min: usize, n: usize, rest: bool) -> Result<&[VmValue], RuntimeError> {
    match v {
        VmValue::List(l) if l.len() >= min && (rest || l.len() <= n) => Ok(l),
        VmValue::List(l) if rest => Err(err(kind::VALUE, format!("분해: 원소 {min}개 이상 필요, {}개 있음", l.len()))),
        VmValue::List(l) => Err(err(kind::VALUE, format!("분해: 원소 {min}~{n}개 필요, {}개 있음", l.len()))),
        other => Err(err(kind::TYPE, format!("분해: List 필요, {} 발견", other.type_name()))),
    }
}

fn unpack_rest(v: &VmValue, n: usize) -> Result<(&[VmValue], VmValue), RuntimeError> {
    match v {
        VmValue::List(l) if l.len() >= n => Ok((&l[..n], VmValue::list(l[n..].to_vec()))),
        VmValue::List(l) => Err(err(kind::VALUE, format!("분해: 원소 {n}개 이상 필요, {}개 있음", l.len()))),
        other => Err(err(kind::TYPE, format!("분해: List 필요, {} 발견", other.type_name()))),
    }
}

#[cold]
fn no_match(v: &VmValue) -> RuntimeError {
    let mut shown = v.to_string();
    if shown.chars().count() > 80 {
        shown = shown.chars().take(80).chain("…".chars()).collect();
    }
    err(kind::VALUE, format!("match: 맞는 갈래가 없음 — 값 {shown} ({})", v.type_name()))
}

/// 이름 있는 인자를 매개변수 자리에 넣는다. 사이의 빈 자리는 기본값으로 채워지도록 표시한다.
fn bind_named(
    f: &CompiledFn,
    args: &mut Vec<VmValue>,
    named: &crate::omap::OrderedMap<VmValue>,
) -> Result<(), RuntimeError> {
    let who = f.name.as_deref().unwrap_or("fn");
    let mut rest = None;
    for (k, v) in named.iter() {
        // 나머지 매개변수를 이름으로 줄 때는 리스트다
        if f.info.rest.as_ref().is_some_and(|(n, _)| *k == **n) {
            match v {
                VmValue::List(l) if args.len() <= f.arity => rest = Some(l.clone()),
                VmValue::List(_) => {
                    return Err(err(kind::ARGUMENT, format!("{who}(): 매개변수 '{k}'에 값이 두 번 전달됨")))
                }
                other => {
                    let what = other.type_name();
                    return Err(err(kind::TYPE, format!("{who}(): '{k}'은 리스트로 넘겨야 함, {what} 발견")));
                }
            }
            continue;
        }
        let Some(i) = f.params.iter().take(f.arity).position(|p| *k == **p) else {
            return Err(err(
                kind::ARGUMENT,
                crate::types::no_param(who, &k.to_string(), f.params.iter().map(|p| &**p)),
            ));
        };
        if i < args.len() && !matches!(args[i], VmValue::Undef) {
            return Err(err(kind::ARGUMENT, format!("{who}(): 매개변수 '{k}'에 값이 두 번 전달됨")));
        }
        while args.len() <= i {
            args.push(VmValue::Undef);
        }
        args[i] = v.clone();
    }
    if let Some(i) = args.iter().take(f.min_arity).position(|v| matches!(v, VmValue::Undef)) {
        return Err(err(kind::ARGUMENT, format!("{who}(): 매개변수 '{}'에 값이 전달되지 않음", f.params[i])));
    }
    if let Some(l) = rest {
        args.resize(f.arity, VmValue::Undef);
        args.extend(l.iter().cloned());
    }
    Ok(())
}
