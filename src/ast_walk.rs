//! AST 순회 — "이 안에 …가 있는가" 류의 분석이 공유하는 한 겹 순회.

use crate::ast::*;

#[derive(Clone, Copy)]
pub enum Node<'a> {
    Expr(&'a Expr),
    Stmt(&'a Stmt),
    /// 타입 표기 (안의 이름은 실행 중에 읽는 변수일 수 있다)
    Type(&'a TypeExpr),
}

/// 바로 아래 자식 노드들을 소스 순서대로 방문한다.
pub fn children<'a>(n: Node<'a>, f: &mut dyn FnMut(Node<'a>)) {
    fn block<'a>(b: &'a Block, f: &mut dyn FnMut(Node<'a>)) {
        b.stmts.iter().for_each(|s| f(Node::Stmt(s)));
    }
    fn key<'a>(k: &'a MapKey, f: &mut dyn FnMut(Node<'a>)) {
        if let MapKey::Computed(e) = k {
            f(Node::Expr(e));
        }
    }
    fn pattern<'a>(p: &'a Pattern, f: &mut dyn FnMut(Node<'a>)) {
        match &p.kind {
            PatternKind::Wild | PatternKind::Bind(_) | PatternKind::Lit(_) => {}
            PatternKind::Typed(_, t) => f(Node::Type(t)),
            PatternKind::List { items, .. } => items.iter().for_each(|x| pattern(x, f)),
            PatternKind::Map { entries, .. } => entries.iter().for_each(|(_, x)| pattern(x, f)),
            PatternKind::Or(ps) => ps.iter().for_each(|x| pattern(x, f)),
        }
    }
    match n {
        Node::Type(t) => match &t.kind {
            TypeKind::List(t) => f(Node::Type(t)),
            TypeKind::Map(k, v) => {
                f(Node::Type(k));
                f(Node::Type(v));
            }
            TypeKind::Union(ts) => ts.iter().for_each(|t| f(Node::Type(t))),
            TypeKind::Record(fs) => fs.iter().for_each(|x| f(Node::Type(&x.ty))),
            TypeKind::Prim(_) | TypeKind::Lit(_) | TypeKind::Name(_) | TypeKind::Member(..) => {}
        },
        Node::Stmt(s) => match &s.kind {
            StmtKind::Let { value, ty, .. } => {
                ty.iter().for_each(|t| f(Node::Type(t)));
                f(Node::Expr(value));
            }
            StmtKind::LetUnpack { names, value, .. } => {
                f(Node::Expr(value));
                names.iter().filter_map(|n| n.default.as_ref()).for_each(|e| f(Node::Expr(e)));
            }
            StmtKind::LetFields { fields, value, .. } => {
                fields.iter().filter_map(|p| p.default.as_ref()).for_each(|e| f(Node::Expr(e)));
                f(Node::Expr(value));
            }
            StmtKind::TypeDecl { ty, .. } => f(Node::Type(ty)),
            StmtKind::Expr(e) | StmtKind::Throw(e) | StmtKind::Return(Some(e)) => f(Node::Expr(e)),
            StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue => {}
            StmtKind::If { cond, then, else_ } => {
                f(Node::Expr(cond));
                block(then, f);
                if let Some(b) = else_ {
                    block(b, f);
                }
            }
            StmtKind::While { cond, body } => {
                f(Node::Expr(cond));
                block(body, f);
            }
            StmtKind::For { iter, body, .. } => {
                f(Node::Expr(iter));
                block(body, f);
            }
            StmtKind::Block(b) | StmtKind::Parallel(b) => block(b, f),
            StmtKind::Try { body, catch, finally } => {
                block(body, f);
                if let Some((_, b)) = catch {
                    block(b, f);
                }
                if let Some(b) = finally {
                    block(b, f);
                }
            }
        },
        Node::Expr(e) => match &e.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Bool(_)
            | ExprKind::Nil
            | ExprKind::Ident(_) => {}
            ExprKind::List(items) => items.iter().for_each(|x| f(Node::Expr(x))),
            ExprKind::Map(entries) => entries.iter().for_each(|(k, x)| {
                key(k, f);
                f(Node::Expr(x));
            }),
            ExprKind::Unary { expr, .. } | ExprKind::Spawn(expr) | ExprKind::Spread(expr) => f(Node::Expr(expr)),
            ExprKind::NamedArg { value, .. } => f(Node::Expr(value)),
            ExprKind::Leave(s) => f(Node::Stmt(s)),
            ExprKind::Match { subject, arms } => {
                f(Node::Expr(subject));
                for a in arms {
                    pattern(&a.pattern, f);
                    a.guard.iter().for_each(|g| f(Node::Expr(g)));
                    block(&a.body, f);
                }
            }
            ExprKind::Binary { left, right, .. } => {
                f(Node::Expr(left));
                f(Node::Expr(right));
            }
            ExprKind::Call { callee, args } => {
                f(Node::Expr(callee));
                args.iter().for_each(|x| f(Node::Expr(x)));
            }
            ExprKind::Index { target, index } | ExprKind::OptIndex { target, index } => {
                f(Node::Expr(target));
                f(Node::Expr(index));
            }
            ExprKind::Field { target, .. } | ExprKind::OptField { target, .. } => f(Node::Expr(target)),
            ExprKind::FString(parts) => {
                for p in parts {
                    if let FStringPart::Expr(x, _) = p {
                        f(Node::Expr(x));
                    }
                }
            }
            ExprKind::IfExpr { cond, then, else_ } => {
                f(Node::Expr(cond));
                block(then, f);
                block(else_, f);
            }
            ExprKind::Slice { target, start, end } => {
                f(Node::Expr(target));
                [start, end].into_iter().flatten().for_each(|x| f(Node::Expr(x)));
            }
            ExprKind::Function(func) => {
                let Function { param_defaults, param_types, ret_type, rest, body, .. } = &**func;
                let rest = rest.iter().filter_map(|(_, t)| t.as_ref());
                param_types.iter().flatten().chain(rest).chain(ret_type).for_each(|t| f(Node::Type(t)));
                param_defaults.iter().flatten().for_each(|x| f(Node::Expr(x)));
                block(body, f);
            }
            ExprKind::Assign { target, value } | ExprKind::CompoundAssign { target, value, .. } => {
                f(Node::Expr(target));
                f(Node::Expr(value));
            }
        },
    }
}

/// 이 노드 자체가 언급하는 이름 (변수 참조 또는 타입 표기의 이름).
pub fn mentioned(n: Node<'_>) -> Option<&str> {
    match n {
        Node::Expr(Expr { kind: ExprKind::Ident(n), .. }) => Some(n),
        Node::Type(TypeExpr { kind: TypeKind::Name(n) | TypeKind::Member(n, _), .. }) => Some(n),
        _ => None,
    }
}

/// 노드와 그 아래 전부를 방문한다. 방문 함수가 false를 돌려주면 그 노드의 아래는 건너뛴다.
pub fn walk<'a>(n: Node<'a>, visit: &mut dyn FnMut(Node<'a>) -> bool) {
    if visit(n) {
        children(n, &mut |c| walk(c, visit));
    }
}

/// 대입 대상 경로의 뿌리 변수 (`a[i].f` → `a`).
pub fn assign_root(e: &Expr) -> Option<&str> {
    match &e.kind {
        ExprKind::Ident(n) => Some(n),
        ExprKind::Index { target, .. } | ExprKind::Field { target, .. } => assign_root(target),
        _ => None,
    }
}

/// 식 안에서 (중첩 함수 포함) 변수 name에 대입하는가.
pub fn assigns(e: &Expr, name: &str) -> bool {
    let mut found = false;
    walk(Node::Expr(e), &mut |n| {
        if let Node::Expr(Expr {
            kind: ExprKind::Assign { target, .. } | ExprKind::CompoundAssign { target, .. },
            ..
        }) = n
        {
            found |= assign_root(target) == Some(name);
        }
        !found
    });
    found
}

/// 식 안에서 변수 name이 몇 번 언급되는가.
pub fn mentions(e: &Expr, name: &str) -> usize {
    let mut n = 0;
    walk(Node::Expr(e), &mut |x| {
        n += usize::from(mentioned(x) == Some(name));
        true
    });
    n
}

/// 프로그램 어디선가 대입되는 이름들 (경로 대입 `x.f = v`의 뿌리 포함).
pub fn assigned_names(stmts: &[Stmt]) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    for s in stmts {
        walk(Node::Stmt(s), &mut |n| {
            let target = match n {
                Node::Expr(Expr {
                    kind: ExprKind::Assign { target, .. } | ExprKind::CompoundAssign { target, .. },
                    ..
                }) => target,
                _ => return true,
            };
            if let Some(root) = assign_root(target) {
                if !out.contains(root) {
                    out.insert(root.to_string());
                }
            }
            true
        });
    }
    out
}
