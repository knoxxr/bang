//! AST 순회 — "이 안에 …가 있는가" 류의 분석이 공유하는 한 겹 순회.

use crate::ast::*;

#[derive(Clone, Copy)]
pub enum Node<'a> {
    Expr(&'a Expr),
    Stmt(&'a Stmt),
}

/// 바로 아래 자식 노드들을 소스 순서대로 방문한다.
pub fn children<'a>(n: Node<'a>, f: &mut dyn FnMut(Node<'a>)) {
    fn block<'a>(b: &'a Block, f: &mut dyn FnMut(Node<'a>)) {
        b.stmts.iter().for_each(|s| f(Node::Stmt(s)));
    }
    match n {
        Node::Stmt(s) => match &s.kind {
            StmtKind::Let { value, .. } | StmtKind::LetUnpack { value, .. } => f(Node::Expr(value)),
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
            StmtKind::Try { body, handler, .. } => {
                block(body, f);
                block(handler, f);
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
            ExprKind::Map(entries) => entries.iter().for_each(|(_, x)| f(Node::Expr(x))),
            ExprKind::Unary { expr, .. } | ExprKind::Spawn(expr) => f(Node::Expr(expr)),
            ExprKind::Binary { left, right, .. } => {
                f(Node::Expr(left));
                f(Node::Expr(right));
            }
            ExprKind::Call { callee, args } => {
                f(Node::Expr(callee));
                args.iter().for_each(|x| f(Node::Expr(x)));
            }
            ExprKind::Index { target, index } => {
                f(Node::Expr(target));
                f(Node::Expr(index));
            }
            ExprKind::Field { target, .. } => f(Node::Expr(target)),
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
            ExprKind::Function { param_defaults, body, .. } => {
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
        if let Node::Expr(Expr { kind: ExprKind::Ident(id), .. }) = x {
            n += usize::from(id == name);
        }
        true
    });
    n
}
