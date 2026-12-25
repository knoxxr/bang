//! 진단 (Phase 65) — 사람이 읽는 출력 + 기계가 읽는 JSON 출력 + 다른 언어 습관 힌트.
//!
//! AI 에이전트가 bang 코드를 고치려면 에러를 "읽을" 수 있어야 한다. `bang check --json`·`bang run --json`은
//! 진단 하나를 JSON 한 줄로 내보낸다(JSON Lines). 사람용 출력과 JSON 모두 같은 [`Diagnostic`]에서 만든다.
//!
//! 힌트: LLM과 사람이 가장 자주 틀리는 곳은 Python·JavaScript와 헷갈리는 지점이다(`elif`, `None`,
//! `xs.append(v)`, `&&` ...). 에러 위치는 습관 단어 자체가 아니라 그 다음 토큰을 가리키는 일이 많으므로,
//! 에러가 난 **줄**(문자열·주석은 지움)을 보고 판단한다. 런타임 에러는 오판을 피하려고 메시지에 그 이름이
//! 있을 때만 힌트를 붙인다.

use crate::lexer::token::Span;
use crate::runtime::{RuntimeError, TraceFrame};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// 진단 하나.
#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub severity: Severity,
    /// "lex" | "parse" | "resolve" | "type" | "compile" | "runtime"
    pub stage: &'static str,
    /// 런타임 에러의 종류 (SPEC 8.2 — `e.kind`와 같은 값). 그 밖의 단계는 None.
    pub kind: Option<&'static str>,
    /// 위치 접두어 없는 메시지
    pub message: String,
    /// 사람용 출력의 첫 줄 (기존 형식 그대로 — "[3:7] 파스 오류: ...")
    pub display: String,
    pub file: Option<String>,
    pub span: Span,
    pub hint: Option<&'static str>,
    /// 런타임 에러의 호출 경로 (안쪽부터). 최상위에서 난 에러면 비어 있다.
    pub trace: Vec<TraceFrame>,
}

impl Diagnostic {
    /// 진단을 만들고, 오류면 해당 소스 줄을 보고 힌트를 붙인다.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        severity: Severity,
        stage: &'static str,
        kind: Option<&'static str>,
        message: String,
        display: String,
        file: Option<String>,
        span: Span,
        source: &str,
    ) -> Self {
        let hint = if severity == Severity::Error {
            let line = source.lines().nth(span.line.saturating_sub(1)).unwrap_or("");
            hint_for(stage, &message, if span.line == 0 { "" } else { line })
        } else {
            None
        };
        Self { severity, stage, kind, message, display, file, span, hint, trace: Vec::new() }
    }

    /// 사람용: 메시지 + 소스 줄 + ^ 표시 (+ 힌트).
    pub fn human(&self, source: &str) -> String {
        let mut out = with_context(&self.display, self.span, source);
        if let Some(h) = self.hint {
            out.push_str(&format!("\n{:1$} = 힌트: ", "", gutter(self.span.line)));
            out.push_str(h);
        }
        if !self.trace.is_empty() {
            out.push_str("\n호출 경로 (안쪽부터):");
            for t in &self.trace {
                out.push_str("\n  ");
                out.push_str(&frame_text(t));
            }
        }
        out
    }

    /// 기계용: JSON 한 줄 (필드 순서 고정).
    pub fn json(&self) -> String {
        let mut o = String::from("{");
        o.push_str(&format!(
            "\"severity\":{},\"stage\":{},\"kind\":{},\"message\":{},\"file\":{},\"line\":{},\"col\":{},\"hint\":{}",
            json_str(match self.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
            }),
            json_str(self.stage),
            self.kind.map(json_str).unwrap_or_else(|| "null".into()),
            json_str(&self.message),
            self.file.as_deref().map(json_str).unwrap_or_else(|| "null".into()),
            self.span.line,
            self.span.col,
            self.hint.map(json_str).unwrap_or_else(|| "null".into()),
        ));
        if !self.trace.is_empty() {
            let frames: Vec<String> = self.trace.iter().map(frame_json).collect();
            o.push_str(&format!(",\"trace\":[{}]", frames.join(",")));
        }
        o.push('}');
        o
    }
}

fn frame_text(t: &TraceFrame) -> String {
    let name = t.func.as_deref().unwrap_or("fn(익명)");
    match (&t.file, t.span.line) {
        (_, 0) => name.to_string(),
        (Some(f), l) => format!("{name} ({f} {l}:{})", t.span.col),
        (None, l) => format!("{name} ({l}:{})", t.span.col),
    }
}

fn frame_json(t: &TraceFrame) -> String {
    let opt = |s: Option<&str>| s.map_or_else(|| "null".to_string(), json_str);
    let (func, file) = (opt(t.func.as_deref()), opt(t.file.as_deref()));
    format!("{{\"func\":{func},\"file\":{file},\"line\":{},\"col\":{}}}", t.span.line, t.span.col)
}

/// 런타임 에러의 진단과 그 소스: import한 모듈 안에서 난 에러면 그 모듈 파일을 쓴다.
pub fn runtime(e: &RuntimeError, main_file: Option<&str>, main_source: &str) -> (Diagnostic, String) {
    let (file, src) = match &e.file {
        Some(path) => (Some(path.to_string()), crate::module::source_of(path)),
        None => (main_file.map(String::from), main_source.to_string()),
    };
    let mut d =
        Diagnostic::new(Severity::Error, "runtime", Some(e.kind), e.message.clone(), e.to_string(), file, e.span, &src);
    // 최상위 코드에서 바로 난 에러는 위치 하나로 충분하다
    if e.trace.len() > 1 {
        d.trace = e.trace.clone();
    }
    (d, src)
}

/// 실행 중인 메인 프로그램: (파일, 소스, JSON으로 알릴지). CLI가 실행 전에 한 번 정한다.
static MAIN: std::sync::OnceLock<(Option<String>, String, bool)> = std::sync::OnceLock::new();

pub fn set_main(file: &str, source: &str, json: bool) {
    let _ = MAIN.set((Some(file.to_string()), source.to_string(), json));
}

/// 프로그램을 끝내지 않는 런타임 에러를 stderr에 알린다 (서버가 요청을 처리하다 난 에러 등).
pub fn report(e: &RuntimeError, context: &str) {
    let (file, source, json) = MAIN.get().map_or((None, "", false), |(f, s, j)| (f.as_deref(), s.as_str(), *j));
    let (mut d, src) = runtime(e, file, source);
    d.display = format!("{context}: {}", d.display);
    if json {
        eprintln!("{}", d.json());
    } else {
        eprintln!("{}", d.human(&src));
    }
}

/// 런타임 에러의 사람용 출력.
pub fn runtime_text(e: &RuntimeError, main_file: Option<&str>, main_source: &str) -> String {
    let (d, src) = runtime(e, main_file, main_source);
    d.human(&src)
}

/// 기존 사람용 형식: 메시지 / 줄 번호 | 소스 / ^ 표시.
pub fn with_context(message: &str, span: Span, source: &str) -> String {
    if span.line == 0 {
        return message.to_string();
    }
    let line = source.lines().nth(span.line.saturating_sub(1)).unwrap_or("");
    let (line_text, at) = around(line, span.col.saturating_sub(1));
    // 화면에서 차지하는 칸만큼 띄워야 한글이 섞인 줄에서도 `^`가 그 글자를 가리킨다
    let mut pad: String =
        line_text.chars().take(at).map(|c| if c == '\t' { "\t" } else { &"  "[..columns(c)] }).collect();
    pad.extend(std::iter::repeat_n(' ', at.saturating_sub(line_text.chars().count())));
    let gutter = gutter(span.line);
    format!("{message}\n{0:gutter$} |\n{1:>gutter$} | {line_text}\n{0:gutter$} | {pad}^", "", span.line)
}

/// 줄 번호 칸의 너비.
fn gutter(line: usize) -> usize {
    line.to_string().len().max(3)
}

/// 두 칸을 차지하는 글자들 (한글·한자·가나·전각·그림 글자).
pub(crate) const WIDE: [(u32, u32); 9] = [
    (0x1100, 0x115F),
    (0x2E80, 0x303E),
    (0x3041, 0xA4CF),
    (0xAC00, 0xD7A3),
    (0xF900, 0xFAFF),
    (0xFE30, 0xFE6F),
    (0xFF00, 0xFF60),
    (0x1F300, 0x1FAFF),
    (0x20000, 0x3FFFD),
];

/// 글자가 터미널에서 차지하는 칸 수.
fn columns(c: char) -> usize {
    match c as u32 {
        0x300..=0x36F | 0x200B..=0x200D | 0xFE00..=0xFE0F => 0,
        n if WIDE.iter().any(|(a, b)| (*a..=*b).contains(&n)) => 2,
        _ => 1,
    }
}

/// 아주 긴 줄은 `at` 글자의 앞뒤만 보인다: (보일 글, 그 안에서의 자리).
fn around(line: &str, at: usize) -> (std::borrow::Cow<'_, str>, usize) {
    const LONG: usize = 240;
    const SIDE: usize = 80;
    let len = line.chars().count();
    if len <= LONG {
        return (line.into(), at.min(len + 1));
    }
    let from = at.min(len).saturating_sub(SIDE);
    let shown: String = line.chars().skip(from).take(SIDE * 2).collect();
    let (head, tail) = (if from > 0 { "…" } else { "" }, if from + SIDE * 2 < len { "…" } else { "" });
    (format!("{head}{shown}{tail}").into(), at.min(len) - from + head.chars().count())
}

fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// 문자열 리터럴 안쪽을 공백으로 지우고 `//` 주석을 잘라 낸 줄 (힌트 판단용).
fn code_only(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    let mut in_str = false;
    while let Some(c) = chars.next() {
        if in_str {
            match c {
                '\\' => {
                    chars.next();
                    out.push(' ');
                    out.push(' ');
                }
                '"' => {
                    in_str = false;
                    out.push('"');
                }
                _ => out.push(' '),
            }
        } else if c == '"' {
            in_str = true;
            out.push('"');
        } else if c == '/' && chars.peek() == Some(&'/') {
            break;
        } else {
            out.push(c);
        }
    }
    out
}

fn words(code: &str) -> Vec<&str> {
    code.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).collect()
}

/// 다른 언어 습관에 대한 힌트. 첫 번째로 맞는 규칙 하나만.
pub fn hint_for(stage: &str, message: &str, line: &str) -> Option<&'static str> {
    if stage == "runtime" {
        // 런타임은 메시지에 그 이름이 나올 때만 (같은 줄의 다른 원인 에러에 엉뚱한 힌트를 달지 않게)
        if message.contains("'append'") {
            return Some(
                "리스트에 추가는 `xs += [v]` (또는 `xs = xs.push(v)`) — 리스트는 값이라 제자리에서 바뀌지 않습니다",
            );
        }
        if message.contains("'length'") || message.contains("'size'") || message.contains("'count'") {
            return Some("길이는 `len(x)`");
        }
        if message.contains("'remove'") {
            return Some("리스트에서 빼려면 슬라이스로 새 리스트를 만드세요: `xs = xs[:-1]`");
        }
        if message.contains("*: Str * Int") || message.contains("*: Int * Str") {
            return Some("글을 되풀이하려면 `repeat(글, 횟수)`");
        }
        if message.contains("*: List * Int") {
            return Some("같은 값의 리스트는 `range(n).map(_ => 값)`");
        }
        if message.starts_with("필드 접근: Nil") {
            return Some("nil일 수 있는 값은 `x?.이름`으로 읽고 `?? 기본값`을 붙이세요");
        }
        return None;
    }
    if message.starts_with("사용되지 않은 변수") {
        return Some("일부러 쓰지 않는 것이면 이름을 `_`로 시작하세요");
    }
    let code = code_only(line);
    let trimmed = code.trim();
    let ws = words(&code);
    let has = |w: &str| ws.contains(&w);
    let starts = |w: &str| ws.first() == Some(&w);

    if has("elif") {
        return Some("`elif` 대신 `else if`를 씁니다: `} else if 조건 {`");
    }
    if starts("def") {
        return Some("함수 정의는 `fn 이름(인자) { ... }` — 본문은 `{ }`로 감싸고 `return`으로 값을 돌려줍니다");
    }
    if starts("function") {
        return Some("함수 정의는 `fn 이름(인자) { ... }`");
    }
    if starts("var") || starts("const") {
        return Some("변수 선언은 `let 이름 = 값`");
    }
    if starts("class") {
        return Some("클래스는 없습니다 — 상태를 붙잡은 클로저들을 맵에 담아 객체를 만듭니다 (`return {\"get\": fn() { return n }}`)");
    }
    if starts("struct") || starts("interface") || starts("enum") || starts("dataclass") {
        return Some("자료의 모양은 `type User = {name: str, age?: int}`, 여러 경우는 `type T = A | B`로 적습니다");
    }
    if starts("switch") || starts("case") {
        return Some("여러 갈래는 `match 값 { 패턴 => 결과 }`로 나눕니다 (fallthrough·break 없음, 나머지는 `_ =>`)");
    }
    if has("async") || has("await") {
        return Some("async/await는 없습니다 — 동시에 실행하려면 `spawn f(x)`, 결과는 쓸 때 저절로 기다립니다");
    }
    if ws.len() > 1 && ws[1] == "match" && (starts("let") || starts("fn") || starts("for")) {
        return Some("`match`는 키워드라 이름으로 쓸 수 없습니다 (필드 이름 `x.match`는 됩니다)");
    }
    if has("lambda") {
        return Some("익명 함수는 `x => x * 2` 또는 `fn(x) { return x * 2 }`");
    }
    if has("except") {
        return Some("`except` 대신 `catch e { ... }` — `try { ... } catch e { ... }`");
    }
    if starts("raise") {
        return Some("`raise` 대신 `throw 값` (아무 값이나 던질 수 있음)");
    }
    if starts("from") || (starts("import") && !code.contains("import(")) {
        return Some("모듈은 함수로 불러옵니다: `let m = import(\"이름\")` — json_parse·regex_find 같은 내장 함수는 import 없이 씁니다");
    }
    if starts("pass") {
        return Some("`pass`는 없습니다 — 빈 블록은 `{ }`");
    }
    if has("None") || has("null") || has("undefined") {
        return Some("값이 없음은 `nil`");
    }
    if has("True") || has("False") {
        return Some("불리언은 소문자 `true` / `false`");
    }
    if ws.iter().skip(1).any(|w| *w == "is") {
        return Some("`is` 대신 `==` / `!=` (예: `x == nil`)");
    }
    if code.contains("&&") || code.contains("||") {
        return Some("`&&` `||` 대신 `and` `or`");
    }
    if starts("for") && code.contains(';') {
        return Some("반복은 `for i in range(n) { ... }`");
    }
    if code.contains("++") || code.contains("--") {
        return Some("`x++` 대신 `x += 1`");
    }
    if code.contains("**") {
        return Some("거듭제곱은 `pow(a, b)`");
    }
    if code.char_indices().any(|(i, c)| c == '!' && !code[i + 1..].starts_with('=')) {
        return Some("`!x` 대신 `not x`");
    }
    let block_kw = ["if", "else", "for", "while", "try", "fn"];
    if trimmed.ends_with(':') && ws.first().is_some_and(|w| block_kw.contains(w)) {
        return Some("블록은 콜론·들여쓰기가 아니라 `{ }`로 감쌉니다: `if 조건 { ... }`");
    }
    if ws.iter().skip(1).any(|w| *w == "if") && has("else") && !code.contains("else if") && !code.contains('{') {
        return Some("조건식은 `if 조건 { 값1 } else { 값2 }` (Python의 `a if c else b` 순서가 아님)");
    }
    if code.contains(" ? ") && code.contains(" : ") {
        return Some("조건식은 `if 조건 { 값1 } else { 값2 }`");
    }
    if code.split("=> {").nth(1).is_some_and(|rest| rest.contains(':') && !rest.contains("=>")) {
        return Some("맵을 돌려주는 화살표 함수·갈래는 괄호로 감쌉니다: `x => ({a: x})` — `=> {`는 블록입니다");
    }
    if code.contains(".append(") {
        return Some("리스트에 추가는 `xs += [v]`");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(line: &str) -> Option<&'static str> {
        hint_for("parse", "", line)
    }

    #[test]
    fn python_and_js_habits() {
        assert!(h("} elif x == 2 {").unwrap().contains("else if"));
        assert!(h("def f(a):").unwrap().contains("fn 이름"));
        assert!(h("let y = None").unwrap().contains("nil"));
        assert!(h("let t = True").unwrap().contains("true"));
        assert!(h("if x is nil {").unwrap().contains("=="));
        assert!(h("if a && b {").unwrap().contains("and"));
        assert!(h("if !x {").unwrap().contains("not x"));
        assert!(h("x++").unwrap().contains("+= 1"));
        assert!(h("for (let i = 0; i < n; i++) {").unwrap().contains("range"));
        assert!(h("import json").unwrap().contains("import(\""));
        assert!(h("print(2 ** 3)").unwrap().contains("pow"));
        assert!(h("switch (x) {").unwrap().contains("match"));
        assert!(h("struct User {").unwrap().contains("type User"));
        assert!(h("let r = await f()").unwrap().contains("spawn"));
        assert!(h("let v = ok ? 1 : 2").unwrap().contains("if 조건"));
        assert!(h("let f = x => {a: x}").unwrap().contains("({a: x})"));
        assert!(h("let match = 1").unwrap().contains("키워드"));
        assert!(h("for i in range(3):").unwrap().contains("{ }"));
        assert!(h("print(a if c else b)").unwrap().contains("조건식"));
        assert!(h("try {} except e {}").unwrap().contains("catch"));
        assert!(h("var q = 1").unwrap().contains("let"));
        assert!(hint_for("runtime", "필드 접근: List 에 필드 'append' 없음", "xs.append(2)")
            .unwrap()
            .contains("+= [v]"));
    }

    #[test]
    fn no_false_positives_from_strings_comments_or_normal_code() {
        assert_eq!(h("print(\"None; && ** elif\")"), None);
        assert_eq!(h("let x = 1   // elif None; x++"), None);
        assert_eq!(h("if x != 1 { print(x) }"), None);
        assert_eq!(h("let v = if c { 1 } else { 2 }"), None);
        assert_eq!(h("let m = import(\"lib/a.bang\")"), None);
        // 런타임 에러는 메시지가 맞을 때만
        let long = format!("let xs = [{}x{}]", "1, ".repeat(40_000), ", 1".repeat(40_000));
        let text = with_context("오류", Span::new(1, 120_011), &long);
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[2].chars().count() < 200 && lines[2].contains("…"), "{text}");
        let at = |s: &str, c: char| s.chars().position(|x| x == c);
        assert_eq!(at(lines[2], 'x'), at(lines[3], '^'), "{text}");
        assert_eq!(with_context("오류", Span::new(1, 5), "가 나 = 1"), "오류\n    |\n  1 | 가 나 = 1\n    |       ^");
        let text = with_context("오류", Span::new(12345, 3), &format!("{}\t\tx", "\n".repeat(12344)));
        assert!(text.ends_with("\n      |\n12345 | \t\tx\n      | \t\t^"), "{text}");
        assert!(hint_for("runtime", "*: Str * Int 연산 불가", "\"=\" * 40").is_some_and(|h| h.contains("repeat")));
        assert_eq!(hint_for("runtime", "0으로 나눌 수 없음", "print(xs.length / 0)"), None);
    }

    #[test]
    fn json_line_escapes() {
        let d = Diagnostic::new(
            Severity::Error,
            "parse",
            None,
            "따옴표 \" 와\n줄바꿈".into(),
            "[1:1] 파스 오류: x".into(),
            Some("a\\b.bang".into()),
            Span::new(1, 5),
            "let y = None",
        );
        assert_eq!(
            d.json(),
            "{\"severity\":\"error\",\"stage\":\"parse\",\"kind\":null,\"message\":\"따옴표 \\\" 와\\n줄바꿈\",\"file\":\"a\\\\b.bang\",\"line\":1,\"col\":5,\"hint\":\"값이 없음은 `nil`\"}"
        );
    }
}
