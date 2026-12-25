//! 내장 함수의 선언(src/stdlib/builtins.bang)이 실제 동작과 맞는지 확인한다 (Phase 74).

use bang::docs::builtins;
use bang::stdlib::{BUILTINS, MANY};
use bang::typeck::{self, Modules};
use std::process::Command;

fn run(name: &str, source: &str) -> String {
    let dir = std::env::temp_dir().join(format!("bang_builtin_docs_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.bang"), source).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_bang")).arg("main.bang").current_dir(&dir).output().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
}

#[test]
fn every_builtin_is_declared_with_its_arity() {
    let declared = builtins();
    for b in BUILTINS {
        let d = declared.iter().find(|d| d.name == b.name).unwrap_or_else(|| panic!("선언 없음: {}", b.name));
        let sig = &d.sig;
        assert!(sig.doc.is_some(), "설명 없음: {}", b.name);
        assert!(!d.group.is_empty(), "분야 없음: {}", b.name);
        let min = sig.params.iter().filter(|p| !p.optional).count();
        assert_eq!(min, usize::from(b.min), "{}: 최소 인자 수", b.name);
        let max = if sig.rest.is_some() { usize::from(MANY) } else { sig.params.len() };
        assert_eq!(max, usize::from(b.max), "{}: 최대 인자 수", b.name);
    }
    assert_eq!(declared.len(), BUILTINS.len(), "없는 내장 함수를 선언함");
}

/// 설명의 `식  // → 출력` 예제를 실행한다.
#[test]
fn examples_print_what_they_say() {
    let mut source = String::new();
    let mut want = Vec::new();
    for b in builtins().iter() {
        for line in b.sig.doc.iter().flat_map(|d| d.lines()) {
            if let Some((expr, out)) = line.split_once("  // → ") {
                source.push_str(&format!("print({})\n", expr.trim()));
                want.push((expr.trim().to_string(), out.to_string()));
            }
        }
    }
    assert!(want.len() > 100, "예제가 {}개뿐", want.len());
    let got = run("examples", &source);
    // print를 부르는 예제(capture)는 없다고 보고 한 줄씩 맞춘다
    let got: Vec<&str> = got.lines().collect();
    assert_eq!(got.len(), want.len());
    for ((expr, want), got) in want.iter().zip(got) {
        assert_eq!(got, want, "{expr}");
    }
}

/// 정적 검사가 "맞지 않는 인자"라고 하는 호출은 실행해도 반드시 에러여야 한다 (거짓 양성 없음).
#[test]
fn rejected_calls_really_fail() {
    // 실행하면 기다리거나 끝나 버리는 것
    let skip = ["exit", "input", "http_serve", "serve_event", "tcp_accept", "tcp_listen"];
    let samples = [
        "nil",
        "true",
        "3",
        "2.5",
        "\"abc\"",
        "\"7\"",
        "[1]",
        "{a: 1}",
        "bytes_from_str(\"a\")",
        "x => x",
        "[\"a\"]",
        "{zzz: 1}",
    ];
    let valid = |ty: &str| match ty {
        "int" | "int | float" | "int | float | bool | str" => "1",
        "float" => "1.5",
        t if t.starts_with("list") => "[1]",
        "map" | "map | list" => "{a: 1}",
        "bytes" => "bytes_from_str(\"41\")",
        "fn" => "(x => x)",
        t if t.starts_with("{") => "{}",
        "\"sha256\" | \"sha512\" | \"sha1\" | \"md5\"" => "\"md5\"",
        "4 | 7" => "4",
        "\"url\"" => "\"url\"",
        _ => "\"41\"",
    };
    let modules = Modules::default();
    let rejected = |call: &str| {
        let tokens = bang::lexer::Lexer::new(call).tokenize().unwrap();
        let prog = bang::parser::Parser::new(tokens).parse().unwrap();
        !typeck::check(&prog, None, &modules).is_empty()
    };
    let mut source = String::new();
    let mut count = 0;
    for b in builtins().iter().filter(|b| !skip.contains(&b.name.as_str())) {
        let base: Vec<String> = b
            .sig
            .params
            .iter()
            .map(|p| match (b.name.as_str(), p.name.as_str()) {
                (_, "db") => "db_open(\":memory:\")".into(),
                ("proc_run", "command") => "[\"true\"]".into(),
                ("schema" | "validate", "type") => "T".into(),
                _ => valid(&p.ty.to_string()).to_string(),
            })
            .collect();
        for i in 0..base.len() {
            for s in samples {
                let mut args = base.clone();
                args.truncate(b.sig.params.iter().filter(|p| !p.optional).count().max(i + 1));
                args[i] = s.to_string();
                let mut calls = vec![format!("{}({})", b.name, args.join(", "))];
                if i == 0 && s != "x => x" {
                    calls.push(format!("({s}).{}({})", b.name, args[1..].join(", ")));
                }
                for call in calls {
                    let line = format!("let _r{count} = {call}\n");
                    if rejected(&format!("type T = int\n{line}")) {
                        count += 1;
                        source.push_str(&format!("try {{\n    {line}    print({call:?})\n}} catch _e {{ }}\n"));
                    }
                }
            }
        }
    }
    assert!(count > 1000, "거절한 호출이 {count}개뿐");
    let passed = run("rejected", &format!("type T = int\n{source}"));
    assert_eq!(passed, "", "정적 검사가 거절했지만 실행하면 되는 호출");
}
