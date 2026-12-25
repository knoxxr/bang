//! 실행 전 검사 — 소스 하나에서 찾은 문제를 모두 진단으로 (Phase 74에서 main.rs에서 분리).
//!
//! `bang check`·`run`·`build`와 편집기(lsp.rs)가 같은 함수를 쓰므로 어디서나 같은 문제를 본다.

use std::path::{Path, PathBuf};

use crate::ast::Program;
use crate::compiler::CompileOutput;
use crate::diagnostics::{Diagnostic, Severity};
use crate::lexer::token::Span;
use crate::typeck::Modules;

/// 소스와 그 이름 (진단에 적는다).
#[derive(Clone, Copy)]
pub struct Source<'a> {
    pub text: &'a str,
    pub file: Option<&'a str>,
}

impl Source<'_> {
    fn diag(&self, sev: Severity, stage: &'static str, message: &str, display: String, span: Span) -> Diagnostic {
        Diagnostic::new(sev, stage, None, message.into(), display, self.file.map(String::from), span, self.text)
    }

    fn error(&self, stage: &'static str, message: &str, display: String, span: Span) -> Diagnostic {
        self.diag(Severity::Error, stage, message, display, span)
    }

    pub fn parse(&self) -> Result<Program, Vec<Diagnostic>> {
        let lexed = crate::lexer::Lexer::new(self.text).tokenize();
        let tokens = lexed.map_err(|errors| {
            let one =
                |e: &crate::lexer::LexError| self.error("lex", &e.message(), e.to_string(), Span::new(e.line, e.col));
            first_of_line(errors.iter().map(one).collect())
        })?;
        crate::parser::Parser::new(tokens).parse().map_err(|errors| {
            first_of_line(errors.iter().map(|e| self.error("parse", &e.message, e.to_string(), e.span)).collect())
        })
    }

    /// 이름·인자 수 (경고도 들어 있다).
    pub fn resolve(&self, prog: &Program) -> Vec<Diagnostic> {
        let mut r = crate::resolver::resolve(prog);
        r.warnings.iter_mut().for_each(|w| w.span = self.unused_name(&w.message, w.span));
        // 소스에 적힌 순서로 (함수 본문은 나중에 보므로 찾은 순서와 다르다)
        r.warnings.sort_by_key(|w| (w.span.line, w.span.col));
        r.errors.sort_by_key(|e| (e.span.line, e.span.col));
        let warnings =
            r.warnings.iter().map(|w| self.diag(Severity::Warning, "resolve", &w.message, w.to_string(), w.span));
        warnings.chain(r.errors.iter().map(|e| self.error("resolve", &e.message, e.to_string(), e.span))).collect()
    }

    /// 안 쓴 변수의 경고는 선언문이 아니라 그 줄의 이름을 가리킨다. 다른 메시지면 그대로.
    fn unused_name(&self, message: &str, at: Span) -> Span {
        let Some(name) = message.strip_prefix("사용되지 않은 변수: '").and_then(|m| m.split('\'').next())
        else {
            return at;
        };
        let line = self.text.split('\n').nth(at.line.max(1) - 1).unwrap_or("");
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let mut before = ' ';
        for (n, (i, c)) in line.char_indices().enumerate() {
            let here = &line[i..];
            if n + 1 >= at.col && !word(before) && here.starts_with(name) && !here[name.len()..].starts_with(word) {
                return Span::new(at.line, n + 1);
            }
            before = c;
        }
        at
    }

    /// 실행하지 않고 찾을 수 있는 문제 모두. 오류가 없으면 AST와 컴파일 결과도.
    pub fn check(&self, modules: &Modules) -> (Vec<Diagnostic>, Option<(Program, CompileOutput)>) {
        let prog = match self.parse() {
            Ok(p) => p,
            Err(d) => return (d, None),
        };
        let mut out = self.resolve(&prog);
        if has_error(&out) {
            return (out, None);
        }
        // 정적 타입 검사 (gradual): 확실한 타입 충돌만 보고
        let types = crate::typeck::check(&prog, self.file.filter(|f| *f != "-"), modules);
        out.extend(
            types
                .iter()
                .map(|e| self.error("type", &e.message, format!("[{}] 타입 오류: {}", e.span, e.message), e.span)),
        );
        if !types.is_empty() {
            return (out, None);
        }
        match crate::compiler::compile(&prog) {
            Ok(code) => (out, Some((prog, code))),
            Err(errors) => {
                out.extend(errors.iter().map(|e| self.error("compile", &e.message, e.to_string(), e.span)));
                (out, None)
            }
        }
    }
}

/// 한 줄에서는 첫 오류만 — 그 뒤의 것은 대개 첫 오류 때문에 생긴 것이다.
fn first_of_line(mut errors: Vec<Diagnostic>) -> Vec<Diagnostic> {
    let mut lines = std::collections::HashSet::new();
    errors.retain(|e| lines.insert(e.span.line));
    errors
}

pub fn has_error(d: &[Diagnostic]) -> bool {
    d.iter().any(|d| d.severity == Severity::Error)
}

/// 경로 목록 → .bang 파일 목록 (디렉터리는 재귀, bang_modules/.git/target 제외, 정렬). 비어 있으면 현재 디렉터리.
/// `only_tests`면 디렉터리 안에서는 *_test.bang / test_*.bang만 고른다 (직접 준 파일은 그대로).
pub fn bang_files(paths: &[String], only_tests: bool) -> Result<Vec<PathBuf>, String> {
    fn walk(dir: &Path, only_tests: bool, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let p = entry.path();
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let is_test = name.ends_with("_test.bang") || name.starts_with("test_");
            if p.is_dir() {
                if !matches!(name, "bang_modules" | ".git" | "target" | "node_modules") {
                    walk(&p, only_tests, out);
                }
            } else if name.ends_with(".bang") && (!only_tests || is_test) {
                out.push(p);
            }
        }
    }
    let here = [".".to_string()];
    let mut out = Vec::new();
    for r in if paths.is_empty() { &here } else { paths } {
        let p = Path::new(r);
        if p.is_dir() {
            walk(p, only_tests, &mut out);
        } else if p.is_file() {
            out.push(p.to_path_buf());
        } else {
            return Err(format!("'{r}' 파일 또는 디렉터리가 없습니다"));
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}
