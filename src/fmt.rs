//! `bang fmt` — 줄 단위 들여쓰기 정규화 포매터 (Phase 49)
//!
//! 의도적으로 보수적이다: 줄을 합치거나 나누지 않고, 줄 안의 공백도 건드리지 않는다.
//! 하는 일은 다섯 가지뿐이다.
//!   1. 들여쓰기를 괄호 깊이 × 4칸으로 맞춘다 (줄 맨 앞의 닫는 괄호만큼 한 단계 내어 씀).
//!   2. 줄 끝 공백을 지운다.
//!   3. 연속 빈 줄을 하나로 줄이고, 파일 앞뒤 빈 줄을 지운다.
//!   4. 줄바꿈을 LF로 통일하고 파일 끝에 줄바꿈 하나를 둔다.
//!   5. 줄 끝의 `;`를 지운다 (줄 가운데에서 문장을 나누는 것은 둔다).
//!
//! 블록 주석(`/* ... */`)과 여러 줄 문자열(`"""..."""`)의 안쪽 줄은 한 글자도 바꾸지 않는다. 다만 여는 `"""` 뒤에서
//! 줄을 바꾼 글 묶음은 공통 들여쓰기가 값에 들어가지 않으므로 코드와 함께 옮긴다 (Phase 75).
//! 포맷 전후의 토큰열이 다르면(포매터 버그) 결과를 쓰지 않도록 [`format_source`]가 검증한다.

use crate::lexer::token::TokenKind;
use crate::lexer::Lexer;

const INDENT: &str = "    ";

/// 줄을 훑는 동안 유지하는 상태.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Code,
    /// `"""` 문자열 안
    Triple,
    /// `/* */` 주석 안
    Block,
}

/// 한 줄을 훑은 결과.
struct LineScan {
    /// 줄 맨 앞의 닫는 괄호 수
    leading_closers: usize,
    /// 괄호 사건열 (true=열림) — 문자열·주석 안의 괄호는 제외
    events: Vec<bool>,
    /// 줄 끝 상태
    end: Mode,
    /// 마지막 코드 토큰이 이항 연산자/대입(다음 줄로 식이 이어짐)인가
    continues: bool,
    /// 줄 끝의 `"""`로 글 묶음이 시작되는가
    opens_block: bool,
    /// 줄이 시작할 때 열려 있던 `"""` 문자열이 이 줄에서 닫히는가
    closes_triple: bool,
    /// 줄 끝의 `;`들의 자리 (바이트, 뒤에 주석이 있어도 줄 끝으로 친다)
    semis: Option<(usize, usize)>,
}

/// 줄을 잇는 마지막 토큰인가: 이항 연산자·대입·`and`/`or` (콤마는 제외 — 괄호 안 나열)
fn is_continuation(last: &str) -> bool {
    matches!(last, "and" | "or" | "??")
        || last.chars().last().is_some_and(|c| matches!(c, '+' | '-' | '*' | '/' | '%' | '=' | '<' | '>' | '|'))
}

/// 앞줄의 식·타입을 잇는 줄인가: 메서드 사슬(`.f()`, `?.f()`)과 합집합 갈래(`| T`).
fn continues_previous(line: &str) -> bool {
    (line.starts_with('.') && !line.starts_with("...")) || line.starts_with("?.") || line.starts_with('|')
}

/// 한 줄을 훑는다. `start`는 줄 시작 시점의 상태.
fn scan_line(line: &str, start: Mode) -> LineScan {
    let chars: Vec<char> = line.chars().collect();
    let mut mode = start;
    let mut events = Vec::new();
    let mut leading_closers = 0usize;
    let mut at_line_start = start == Mode::Code;
    // 마지막 코드 토큰(연산자 문자 또는 단어). 문자열·괄호는 연속 아님으로 기록.
    let mut last = String::new();
    let mut in_word = false;
    let (mut opens_block, mut closes_triple) = (false, false);
    let mut semis: Option<(usize, usize)> = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied().unwrap_or('\0');
        match mode {
            Mode::Triple => {
                if c == '\\' {
                    i += 2;
                    continue;
                }
                if c == '"' && next == '"' && chars.get(i + 2) == Some(&'"') {
                    mode = Mode::Code;
                    closes_triple = start == Mode::Triple;
                    i += 3;
                    continue;
                }
                i += 1;
            }
            Mode::Block => {
                if c == '*' && next == '/' {
                    mode = Mode::Code;
                    i += 2;
                    continue;
                }
                i += 1;
            }
            Mode::Code => {
                if c == ' ' || c == '\t' {
                    in_word = false;
                    i += 1;
                    continue;
                }
                if c != '/' || !matches!(next, '/' | '*') {
                    semis = (c == ';').then(|| (semis.map_or(i, |s| s.0), i + 1));
                }
                let is_closer = matches!(c, '}' | ')' | ']');
                if at_line_start && is_closer {
                    leading_closers += 1;
                } else {
                    at_line_start = false;
                }
                match c {
                    '/' if next == '/' => break, // 줄 주석: 나머지 무시
                    '/' if next == '*' => {
                        mode = Mode::Block;
                        i += 2;
                        continue;
                    }
                    '"' => {
                        if next == '"' && chars.get(i + 2) == Some(&'"') {
                            mode = Mode::Triple;
                            i += 3;
                            opens_block = chars[i..].iter().all(|c| matches!(c, ' ' | '\t'));
                            continue;
                        }
                        // 한 줄 문자열: 닫는 따옴표까지 건너뜀
                        let is_f = i > 0
                            && chars[i - 1] == 'f'
                            && (i < 2 || !(chars[i - 2].is_alphanumeric() || chars[i - 2] == '_'));
                        last = "\"".into();
                        in_word = false;
                        i += 1;
                        if is_f {
                            // f-문자열: {식} 안의 문자열("...")은 바깥 문자열을 닫지 않는다
                            let mut depth = 0usize;
                            while i < chars.len() {
                                match chars[i] {
                                    '\\' => i += 2,
                                    '{' if depth == 0 && chars.get(i + 1) == Some(&'{') => i += 2,
                                    '}' if depth == 0 && chars.get(i + 1) == Some(&'}') => i += 2,
                                    '{' => {
                                        depth += 1;
                                        i += 1;
                                    }
                                    '}' => {
                                        depth = depth.saturating_sub(1);
                                        i += 1;
                                    }
                                    '"' if depth > 0 => {
                                        i += 1;
                                        while i < chars.len() && chars[i] != '"' {
                                            i += if chars[i] == '\\' { 2 } else { 1 };
                                        }
                                        i += 1;
                                    }
                                    '"' => {
                                        i += 1;
                                        break;
                                    }
                                    _ => i += 1,
                                }
                            }
                            continue;
                        }
                        while i < chars.len() {
                            match chars[i] {
                                '\\' => i += 2,
                                '"' => {
                                    i += 1;
                                    break;
                                }
                                _ => i += 1,
                            }
                        }
                        continue;
                    }
                    '{' | '(' | '[' => events.push(true),
                    '}' | ')' | ']' => events.push(false),
                    _ => {}
                }
                if c.is_alphanumeric() || c == '_' {
                    // 단어 이어 붙이기 (and / or 판정용)
                    if !in_word {
                        last.clear();
                    }
                    in_word = true;
                    last.push(c);
                } else {
                    in_word = false;
                    last = if c == '?' && last == "?" && chars[i - 1] == '?' { "??".into() } else { c.to_string() };
                }
                i += 1;
            }
        }
    }
    let continues = mode == Mode::Code && is_continuation(&last);
    let byte = |n: usize| chars[..n].iter().map(|c| c.len_utf8()).sum::<usize>();
    let semis = semis.filter(|_| mode == Mode::Code).map(|(a, b)| (byte(a), byte(b)));
    LineScan { leading_closers, events, end: mode, continues, opens_block, closes_triple, semis }
}

/// 글 묶음의 줄들을 `level` 단계의 코드에 맞춘다: 공통 들여쓰기를 한 단계 안쪽으로, 닫는 `"""`는 연 줄과 나란히.
/// `lines`는 여는 `"""` 다음 줄부터다. 묶음이 끝나지 않으면 그대로 둔다.
fn align_block(lines: &[&str], level: usize) -> Vec<String> {
    let Some(last) = lines.iter().position(|l| scan_line(l, Mode::Triple).closes_triple) else { return Vec::new() };
    let indent = |l: &str| l.len() - l.trim_start_matches([' ', '\t']).len();
    let mut common: Option<&str> = None;
    for l in &lines[..=last] {
        let (own, text) = l.split_at(indent(l));
        if text.is_empty() || text.starts_with("\"\"\"") {
            continue;
        }
        common = Some(common.map_or(own, |c| {
            let same = c.bytes().zip(own.bytes()).take_while(|(a, b)| a == b).count();
            &own[..same]
        }));
    }
    let common = common.map_or(0, str::len);
    let align = |l: &&str| match &l[indent(l)..] {
        text if text.starts_with("\"\"\"") => {
            let text = if scan_line(l, Mode::Triple).end == Mode::Code { text.trim_end() } else { text };
            format!("{}{text}", INDENT.repeat(level))
        }
        "" if indent(l) <= common => String::new(),
        _ => format!("{}{}", INDENT.repeat(level + 1), &l[common..]),
    };
    lines[..=last].iter().map(align).collect()
}

/// 들여쓰기만 정규화한 결과 (토큰 검증 없음).
///
/// 각 여는 괄호는 "그 괄호가 있는 줄의 들여쓰기 수준"을 스택에 기록한다. 다음 줄은
/// 가장 안쪽 미닫힘 괄호를 연 줄보다 한 단계 깊다 — 그래서 `f(fn(x) {`처럼 한 줄에서
/// 괄호를 여럿 열어도 본문은 한 단계만 들어간다. 줄 맨 앞의 닫는 괄호는 그 괄호를 연
/// 줄의 수준으로 내어 쓴다.
pub fn reindent(source: &str) -> String {
    let src = source.replace("\r\n", "\n");
    let mut out: Vec<String> = Vec::new();
    let mut openers: Vec<usize> = Vec::new();
    let mut mode = Mode::Code;
    let mut blank_run = 0;
    // 앞 줄이 연산자로 끝나 식이 이어지는 중인가, 그 식(문장)이 시작된 줄의 수준
    let mut cont = false;
    let mut stmt_level = 0usize;

    let content_level = |openers: &Vec<usize>| openers.last().map(|l| l + 1).unwrap_or(0);
    let lines: Vec<&str> = src.split('\n').collect();
    // 지금 지나는 글 묶음의 새 줄들 (뒤집어 담아 하나씩 꺼낸다)
    let mut block: Vec<String> = Vec::new();

    for (i, raw) in lines.iter().copied().enumerate() {
        let start_mode = mode;
        let LineScan { leading_closers: closers, events, end: end_mode, continues, opens_block, semis, .. } =
            scan_line(raw, start_mode);
        mode = end_mode;

        let mut level;
        if start_mode != Mode::Code {
            // 여러 줄 문자열/블록 주석의 안쪽 줄: 그대로 (문자열 내용 보존)
            out.push(block.pop().unwrap_or_else(|| raw.to_string()));
            blank_run = 0;
            level = content_level(&openers);
            if start_mode == Mode::Triple {
                cont = continues;
            }
        } else {
            // 줄바꿈이 문장을 끝내므로 줄 끝의 `;`는 지운다
            let without = semis.map(|(a, b)| format!("{}{}", raw[..a].trim_end(), &raw[b..]));
            let raw = without.as_deref().unwrap_or(raw);
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                blank_run += 1;
                if blank_run == 1 && !out.is_empty() {
                    out.push(String::new());
                }
                continue;
            }
            blank_run = 0;
            // 맨 앞 닫는 괄호가 닫는 괄호들 중 가장 바깥 것을 연 줄의 수준
            level = if closers > 0 && closers <= openers.len() {
                openers[openers.len() - closers]
            } else if cont || (continues_previous(trimmed) && !out.is_empty()) {
                stmt_level + 1 // 이어지는 줄: 문장 첫 줄보다 한 단계
            } else {
                content_level(&openers)
            };
            if !cont && !continues_previous(trimmed) {
                stmt_level = level;
            }
            cont = continues;
            // 줄 끝 공백 제거 — 단, 이 줄에서 여러 줄 문자열이 시작되면 꼬리 공백도 내용이므로 보존
            let body = if end_mode == Mode::Triple && !opens_block { raw.trim_start() } else { trimmed };
            out.push(format!("{}{}", INDENT.repeat(level), body));
        }
        for open in events {
            if open {
                openers.push(level);
            } else if let Some(l) = openers.pop() {
                // 앞줄에서 연 괄호를 닫았으면 그 줄로 돌아온 것이다: `f(a,\n    b) {`의 본문은 한 단계만
                level = level.min(l);
            }
        }
        if opens_block {
            block = align_block(&lines[i + 1..], level);
            block.reverse();
        }
    }

    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    let mut result = out.join("\n");
    result.push('\n');
    result
}

/// 소스 → 토큰 종류열 (비교용). 렉싱 실패면 None.
/// f-문자열 조각의 위치(줄·열)는 들여쓰기에 따라 바뀌는 게 정상이므로 비교에서 지운다.
fn token_kinds(source: &str) -> Option<Vec<TokenKind>> {
    use crate::lexer::token::FStrPart;
    Lexer::new(source).tokenize().ok().map(|ts| {
        ts.into_iter()
            .map(|t| match t.kind {
                TokenKind::FStr(parts) => TokenKind::FStr(
                    parts
                        .into_iter()
                        .map(|p| match p {
                            FStrPart::Expr { src, spec, .. } => FStrPart::Expr { src, spec, line: 0, col: 0 },
                            lit => lit,
                        })
                        .collect(),
                ),
                k => k,
            })
            .collect()
    })
}

/// 포맷 결과. 소스가 렉싱되지 않거나 포맷이 토큰열을 바꾸면 에러(쓰지 말 것).
pub fn format_source(source: &str) -> Result<String, String> {
    let before = token_kinds(source).ok_or("렉싱 오류가 있는 파일은 포맷하지 않습니다 (bang check로 확인)")?;
    let formatted = reindent(source);
    let after = token_kinds(&formatted).ok_or("내부 오류: 포맷 결과를 렉싱할 수 없음 — 파일을 바꾸지 않았습니다")?;
    if before != after {
        return Err("내부 오류: 포맷이 토큰열을 바꿈 — 파일을 바꾸지 않았습니다 (버그 제보 부탁)".into());
    }
    Ok(formatted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reindents_blocks_and_closers() {
        let src = "fn f(x) {\nif x {\n  return 1\n      } else {\nreturn 2\n}\n}\n";
        let want = "fn f(x) {\n    if x {\n        return 1\n    } else {\n        return 2\n    }\n}\n";
        assert_eq!(format_source(src).unwrap(), want);
    }

    #[test]
    fn brackets_inside_strings_and_comments_ignored() {
        let src = "let s = \"{[(\" // {{{\nlet t = 1 /* { */\nprint(s)\n";
        assert_eq!(format_source(src).unwrap(), src);
    }

    #[test]
    fn multiline_constructs_preserved() {
        let src = "fn f() {\nlet s = \"\"\"첫 줄\n   keep {\n  me   \n\"\"\"\n/*\n   comment {\n*/\nreturn s\n}\n";
        let want =
            "fn f() {\n    let s = \"\"\"첫 줄\n   keep {\n  me   \n\"\"\"\n    /*\n   comment {\n*/\n    return s\n}\n";
        assert_eq!(format_source(src).unwrap(), want);
    }

    #[test]
    fn text_blocks_move_with_the_code() {
        let src = "fn f() {\nfor r in g(\"\"\"\n  a {\n      b\n\n  c \\\n  d\n\"\"\", [1]) {\nh(r, f\"\"\"\n\t\t{r}\n        \"\"\")\n}\n}\n";
        let want = "fn f() {\n    for r in g(\"\"\"\n        a {\n            b\n\n        c \\\n        d\n    \"\"\", [1]) {\n        h(r, f\"\"\"\n            {r}\n        \"\"\")\n    }\n}\n";
        assert_eq!(reindent(src), want);
        assert_eq!(format_source(src).unwrap(), want); // 값은 그대로다
        assert_eq!(reindent(want), want);
    }

    #[test]
    fn blocks_after_wrapped_calls_indent_once() {
        let src = "if f(a,\nb) {\nc\n}\n";
        assert_eq!(reindent(src), "if f(a,\n    b) {\n    c\n}\n");
    }

    #[test]
    fn blank_lines_trailing_space_crlf() {
        let src = "\n\nlet a = 1   \r\n\r\n\r\n\r\nlet b = 2\n\n\n";
        assert_eq!(format_source(src).unwrap(), "let a = 1\n\nlet b = 2\n");
    }

    #[test]
    fn multiline_call_args_and_maps() {
        let src = "let m = {\n\"a\": [\n1,\n2\n],\n}\nf(fn(x) {\nreturn x\n})\n";
        let want = "let m = {\n    \"a\": [\n        1,\n        2\n    ],\n}\nf(fn(x) {\n    return x\n})\n";
        assert_eq!(format_source(src).unwrap(), want);
    }

    #[test]
    fn method_chains_and_union_arms_hang() {
        let src = "type A =\n| {k: 1}\n| {k: 2}\nlet y = xs\n.map(x => x + 1)\n.filter(x => {\nreturn x > 1\n})\nlet z = a ??\nb\nlet q = [\n...xs,\n1\n]\nlet w = 1\n";
        let want = "type A =\n    | {k: 1}\n    | {k: 2}\nlet y = xs\n    .map(x => x + 1)\n    .filter(x => {\n        return x > 1\n    })\nlet z = a ??\n    b\nlet q = [\n    ...xs,\n    1\n]\nlet w = 1\n";
        assert_eq!(format_source(src).unwrap(), want);
        assert_eq!(format_source(want).unwrap(), want);
    }

    #[test]
    fn continuation_lines_get_hanging_indent() {
        let src = "fn f() {\nlet s = \"a\" +\n\"b\" +\n\"c\"\nlet ok = x and\ny\nreturn s\n}\n";
        let want = "fn f() {\n    let s = \"a\" +\n        \"b\" +\n        \"c\"\n    let ok = x and\n        y\n    return s\n}\n";
        assert_eq!(format_source(src).unwrap(), want);
        // 맵 항목 끝의 콤마는 연속으로 보지 않는다
        let m = "let m = {\n    \"a\": 1,\n    \"b\": 2\n}\n";
        assert_eq!(format_source(m).unwrap(), m);
    }

    #[test]
    fn fstrings_with_nested_quotes() {
        let src = "fn f() {\nprint(f\"{m[\"k\"]} {{ ( \")\nreturn 1\n}\n";
        let want = "fn f() {\n    print(f\"{m[\"k\"]} {{ ( \")\n    return 1\n}\n";
        assert_eq!(format_source(src).unwrap(), want);
    }

    #[test]
    fn semicolons_at_line_ends_are_dropped() {
        let src = "let a = 1; let b = 2;;\nf(a) ;  // 끝;\nprint(\"가;\"); /* ; */\ntype T = {x: int; y: int;}\n;\nlet s = \"\"\"\n    a;\n    \"\"\"\n";
        let want = "let a = 1; let b = 2\nf(a)  // 끝;\nprint(\"가;\") /* ; */\ntype T = {x: int; y: int;}\n\nlet s = \"\"\"\n    a;\n\"\"\"\n";
        assert_eq!(format_source(src).unwrap(), want);
        assert_eq!(format_source(want).unwrap(), want);
    }

    #[test]
    fn idempotent_and_rejects_lex_errors() {
        let src = "fn f() {\n        let x = [1,\n  2]\n    return x\n}\n";
        let once = format_source(src).unwrap();
        assert_eq!(format_source(&once).unwrap(), once);
        assert!(format_source("let s = \"unterminated\n").is_err());
    }
}
