//! 대화형 셸 — 입력 한 조각을 컴파일해 공유 전역 위에서 실행한다 (상태 유지, 식의 값은 자동 표시).

use std::collections::HashMap;
use std::io::{self, BufRead, Write};

use crate::ast::{Expr, ExprKind, Program, StmtKind};
use crate::diagnostics::{runtime_text, with_context};
use crate::lexer::token::TokenKind;
use crate::lexer::Lexer;
use crate::parser::Parser;
use crate::types::Type;
use crate::value::{Globals, VmValue};
use crate::vm::{Output, Vm};

/// 한 세션에서 선언할 수 있는 이름 수.
const MAX_NAMES: usize = 4096;
/// 마지막 식의 값을 담는 이름 (Python REPL의 `_`와 같음)
const LAST: &str = "_";

/// 괄호가 덜 닫혀 다음 줄이 필요한 입력인가 (문자열·주석 안의 괄호는 렉서가 걸러 준다).
fn incomplete(src: &str) -> bool {
    let Ok(tokens) = Lexer::new(src).tokenize() else {
        // 여러 줄 문자열이 아직 닫히지 않은 경우만 이어 받는다
        return src.matches("\"\"\"").count() % 2 == 1;
    };
    let mut depth = 0i32;
    for t in &tokens {
        match t.kind {
            TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => depth += 1,
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => depth -= 1,
            _ => {}
        }
    }
    depth > 0
}

/// 마지막 문장이 값을 내는 식이면 `_`에 담도록 바꾼다.
fn keep_last_value(prog: &mut Program) -> bool {
    let Some(last) = prog.stmts.last_mut() else { return false };
    let StmtKind::Expr(e) = &last.kind else { return false };
    if matches!(e.kind, ExprKind::Assign { .. } | ExprKind::CompoundAssign { .. }) {
        return false;
    }
    let value: Expr = e.clone();
    last.kind = StmtKind::Let { name: LAST.to_string(), ty: None, value };
    true
}

/// 값 표시: 문자열은 따옴표를 붙여 1과 "1"을 구별한다.
fn show(v: &VmValue) -> String {
    match v {
        VmValue::Str(s) => format!("{:?}", s.as_str()),
        v => v.to_string(),
    }
}

/// 세션 하나: 이름 → 전역 슬롯과 그 값들.
pub struct Session {
    names: HashMap<String, u16>,
    types: HashMap<String, Type>,
    globals: std::sync::Arc<Globals>,
    output: Output,
}

impl Session {
    pub fn new(output: Output) -> Self {
        Self { names: HashMap::new(), types: HashMap::new(), globals: Globals::with_capacity(MAX_NAMES), output }
    }

    /// 입력 하나를 실행한다. Ok(Some(글자)) = 화면에 보일 식의 값, Err = 보일 오류들.
    pub fn eval(&mut self, src: &str) -> Result<Option<String>, Vec<String>> {
        let tokens = Lexer::new(src)
            .tokenize()
            .map_err(|es| es.iter().map(|e| format!("렉서 오류: {e}")).collect::<Vec<_>>())?;
        let mut prog = Parser::new(tokens)
            .parse()
            .map_err(|es| es.iter().map(|e| with_context(&e.to_string(), e.span, src)).collect::<Vec<_>>())?;
        let has_value = keep_last_value(&mut prog);
        // 증분 컴파일: 앞선 입력의 전역 배치를 이어 간다
        let out = crate::compiler::compile_repl(&prog, &self.names, &self.types)
            .map_err(|es| es.iter().map(|e| with_context(&e.to_string(), e.span, src)).collect::<Vec<_>>())?;
        if out.global_count as usize > MAX_NAMES {
            return Err(vec![format!("한 세션에서 선언할 수 있는 이름은 {MAX_NAMES}개까지입니다")]);
        }
        self.names = out.global_names;
        self.types = out.global_types;
        // 입력마다 새 VM(공유 전역) — 이전 에러의 잔여 상태가 남지 않는다
        Vm::with_globals(self.globals.clone(), self.output.clone())
            .run(out.main_fn)
            .map_err(|e| vec![runtime_text(&e, None, src)])?;
        let last = self.names.get(LAST).filter(|_| has_value).and_then(|s| self.globals.get(*s as usize));
        Ok(last.filter(|v| !matches!(v, VmValue::Nil)).map(|v| {
            // 끝나지 않은 작업이면 결과를 기다려 보여 준다
            crate::ops::deep_resolve(v, crate::lexer::token::Span::new(0, 0))
                .map_or_else(|e| e.to_string(), |v| show(&v))
        }))
    }
}

pub fn run() {
    eprintln!("Bang REPL v{}  (종료: exit(0) 또는 Ctrl+D)", env!("CARGO_PKG_VERSION"));
    eprintln!();
    let mut session = Session::new(Output::Stdout);
    let stdin = io::stdin();
    let mut buf = String::new();
    loop {
        print!("{}", if buf.is_empty() { ">>> " } else { "... " });
        let _ = io::stdout().flush();
        let mut line = String::new();
        match stdin.lock().read_line(&mut line) {
            Ok(0) => {
                println!();
                break;
            }
            Ok(_) => {}
            Err(e) => {
                eprintln!("읽기 오류: {e}");
                break;
            }
        }
        // 이어 쓰는 중에 빈 줄을 넣으면 지금까지 쓴 것으로 끝낸다
        let force = line.trim().is_empty() && !buf.is_empty();
        buf.push_str(&line);
        if !force && incomplete(&buf) {
            continue;
        }
        let src = std::mem::take(&mut buf);
        if src.trim().is_empty() {
            continue;
        }
        match session.eval(src.trim_end()) {
            Ok(Some(v)) => println!("{v}"),
            Ok(None) => {}
            Err(errors) => errors.iter().for_each(|e| eprintln!("{e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_last_until_the_name_is_declared_again() {
        let mut s = Session::new(Output::Capture(Default::default()));
        s.eval("type U = {a: int}").unwrap();
        s.eval("let u: U = {a: 1}\nlet n: int = 1").unwrap();
        assert!(s.eval("u.a = \"x\"").unwrap_err()[0].contains("int 기대"));
        assert!(s.eval("n = nil").unwrap_err()[0].contains("int 기대"));
        assert!(s.eval("fn f() { n = \"x\" }\nf()").unwrap_err()[0].contains("int 기대"));
        assert_eq!(s.eval("[u, n]").unwrap().unwrap(), "[{a: 1}, 1]");
        s.eval("let n = \"글\"").unwrap();
        assert_eq!(s.eval("n = nil\nn ?? 0").unwrap().unwrap(), "0");
    }

    #[test]
    fn session_keeps_state_and_echoes_values() {
        let mut s = Session::new(Output::Capture(Default::default()));
        assert_eq!(s.eval("let x = 20").unwrap(), None);
        assert_eq!(s.eval("fn dbl(n) {\n    return n * 2\n}").unwrap(), None);
        assert_eq!(s.eval("dbl(x) + 2").unwrap().as_deref(), Some("42"));
        assert_eq!(s.eval("_ + 1").unwrap().as_deref(), Some("43"));
        assert_eq!(s.eval("\"a\"").unwrap().as_deref(), Some("\"a\""));
        assert_eq!(s.eval("print(1)").unwrap(), None);
        // 에러 뒤에도 세션은 이어진다
        assert!(s.eval("1 / 0").is_err());
        assert!(s.eval("없는이름").is_err());
        assert_eq!(s.eval("x += 1\nx").unwrap().as_deref(), Some("21"));
        // 앞서 만든 함수가 다시 선언된 이름을 본다
        s.eval("fn f() { return g() }\nfn g() { return 1 }").unwrap();
        s.eval("fn g() { return 2 }").unwrap();
        assert_eq!(s.eval("f()").unwrap().as_deref(), Some("2"));
    }

    #[test]
    fn knows_when_input_continues() {
        assert!(incomplete("fn f() {"));
        assert!(incomplete("[1,"));
        assert!(incomplete("let s = \"\"\"abc"));
        assert!(!incomplete("print(\"{\")  // ("));
        assert!(!incomplete("let x = }"));
    }
}
