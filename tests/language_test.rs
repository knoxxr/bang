// Phase 68 언어 기능: 구조 타입·type 선언·match·화살표 함수·이름 있는 인자·펼치기·`?.`/`??`·finally·분해.

use std::process::Command;
use std::sync::{Arc, Mutex};

use bang::compiler::compile;
use bang::lexer::Lexer;
use bang::parser::Parser;
use bang::resolver::resolve;
use bang::vm::Vm;

fn try_run(src: &str) -> Result<Vec<String>, bang::runtime::RuntimeError> {
    let tokens = Lexer::new(src).tokenize().unwrap_or_else(|e| panic!("렉서: {e:?}"));
    let prog = Parser::new(tokens).parse().unwrap_or_else(|e| panic!("파서: {e:?}"));
    let out = compile(&prog).unwrap_or_else(|e| panic!("컴파일: {e:?}"));
    let lines = Arc::new(Mutex::new(Vec::new()));
    Vm::new(out.global_count as usize, lines.clone()).run(out.main_fn)?;
    let lines = lines.lock().unwrap().clone();
    Ok(lines)
}

#[track_caller]
fn check(src: &str, want: &[&str]) {
    let got = try_run(src).unwrap_or_else(|e| panic!("런타임: {e}"));
    assert_eq!(got, want, "\n{src}");
}

/// 잡히지 않은 에러의 (종류, 메시지)
#[track_caller]
fn fails(src: &str) -> (String, String) {
    match try_run(src) {
        Ok(out) => panic!("에러여야 함: {out:?}\n{src}"),
        Err(e) => (e.kind.to_string(), e.message),
    }
}

/// 파일 여러 개를 임시 폴더에 두고 bang을 실행: (표준 출력, 표준 에러, 종료 코드)
fn cli(name: &str, args: &[&str], files: &[(&str, &str)]) -> (String, String, i32) {
    let dir = std::env::temp_dir().join(format!("bang_lang_{}_{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (f, src) in files {
        std::fs::write(dir.join(f), src).unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_bang")).args(args).current_dir(&dir).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n"),
        out.status.code().unwrap_or(-1),
    )
}

// ── 타입 ──

const USER: &str = "type User = {name: str, age?: int, role: \"admin\" | \"user\"}\n";

#[test]
fn record_types_are_checked_with_paths() {
    let src = format!(
        "{USER}type Team = {{members: list[User], tags: map[str, int]}}
fn f(t: Team) {{ return len(t.members) }}
print(f({{members: [{{name: \"a\", role: \"user\"}}], tags: {{x: 1}}}}))
fn bad(t) {{ try {{ f(t) }} catch e {{ print(e.kind, e.message) }} }}
bad({{members: [{{name: \"a\", role: \"user\"}}, {{name: \"b\", role: \"root\"}}], tags: {{}}}})
bad({{members: [{{name: \"a\"}}], tags: {{}}}})
bad({{members: [], tags: {{x: \"1\"}}}})
bad([])"
    );
    let got = try_run(&src).unwrap();
    assert_eq!(got[0], "1");
    assert!(got[1].starts_with("type ") && got[1].contains("t.members[1].role"), "{}", got[1]);
    assert!(got[2].contains("role") && got[2].contains("없"), "{}", got[2]);
    assert!(got[3].contains("t.tags.x") && got[3].contains("int"), "{}", got[3]);
    assert!(got[4].contains("List"), "{}", got[4]);
}

#[test]
fn recursive_types_and_unions() {
    check(
        "type Tree = {v: int, kids: list[Tree]}
fn sum(t: Tree) -> int { return t.v + t.kids.map(sum).sum() }
print(sum({v: 1, kids: [{v: 2, kids: []}, {v: 3, kids: [{v: 4, kids: []}]}]}))
try { sum({v: 1, kids: [{v: 2, kids: [{v: \"x\", kids: []}]}]}) } catch e { print(e.message) }
type Json = nil | bool | int | float | str | list[Json] | map[str, Json]
print(validate(Json, {a: [1, nil, {b: 2.5}]}))
let n: int? = nil
n = 3
print(n)
try { n = \"x\" } catch e { print(e.message, n) }",
        &[
            "10",
            "타입 불일치: int 기대, Str 받음 (t.kids[0].kids[0].v)",
            "{a: [1, nil, {b: 2.5}]}",
            "3",
            "타입 불일치: int? 기대, Str 받음 (n) 3",
        ],
    );
}

#[test]
fn float_accepts_int_and_missing_return_is_an_error() {
    check("fn f(x: float) -> float { return x * 2 }\nprint(f(2), f(2.5))", &["4 5.0"]);
    let (k, m) = fails("fn f(x) -> int { if x { return 1 } }\nf(false)");
    assert_eq!(k, "type");
    assert!(m.contains("반환값"), "{m}");
}

#[test]
fn typed_variables_stay_typed() {
    // 제자리 갱신 경로(push, +=, 경로 대입)에서도 검사한다
    let bad = |src: &str| {
        let (k, m) = fails(src);
        assert_eq!(k, "type", "{src}: {m}");
    };
    for scope in ["{}", "fn w() {\n{}\n}\nw()", "fn o() {\nlet g = fn() { return 0 }\n{}\n}\no()"] {
        let at = |body: &str| scope.replace("{}", body);
        bad(&at("let xs: list[int] = [1]\nxs += [\"a\"]"));
        bad(&at("let xs: list[int] = [1]\nxs = push(xs, \"a\")"));
        bad(&at("let xs: list[int] = [1]\nxs[0] = \"a\""));
        bad(&at("let n: int = 1\nn += 1.5"));
        bad(&at("let n: int = 1\nn = n / 1"));
        bad(&at("let m: map[str, list[int]] = {a: []}\nm.a += [\"x\"]"));
        bad(&at("let m: map[str, int] = {}\nm[\"k\"] = \"v\""));
        bad(&at("let m: map[str, int] = {a: 4}\nm.a /= 2"));
        bad(&at("let m: map[str, int | str] = {a: 4}\nm.a /= 2"));
        bad(&at("let u: {name: str} = {name: \"a\"}\nu.name = 1"));
        check(
            &at("let xs: list[int] = [1]\nxs += [2]\nxs = push(xs, 3)\nxs[0] = 9\nlet n: int = 1\nn += 1\nn *= 5\nlet m: map[str, list[int]] = {a: []}\nm.a += [1]\nm.b = [2]\nlet s: map[str, int | float] = {a: 4}\ns.a /= 2\nprint(xs, n, m, s)"),
            &["[9, 2, 3] 10 {a: [1], b: [2]} {a: 2.0}"],
        );
    }
    // 클로저가 붙잡은 변수
    bad("fn f() {\nlet n: int = 1\nlet g = fn() { n = \"x\" }\ng()\n}\nf()");
    bad("let n: int = 1\nfn g() { n = \"x\" }\ng()");
}

#[test]
fn schema_and_fn_info() {
    let src = format!(
        "// 사용자\n{USER}print(json_stringify(schema(User)))
// 더한다
fn add(
    // 첫째
    a: int,
    b: int = 2,
) -> int {{ return a + b }}
let i = fn_info(add)
print(i.name, i.doc, json_stringify(i.returns))
print(json_stringify(i.params))
print(type(User), User)"
    );
    check(
        &src,
        &[
            r#"{"type":"object","properties":{"name":{"type":"string"},"age":{"type":"integer"},"role":{"type":"string","enum":["admin","user"]}},"required":["name","role"],"additionalProperties":false,"description":"사용자"}"#,
            r#"add 더한다 {"type":"integer"}"#,
            r#"{"type":"object","properties":{"a":{"type":"integer","description":"첫째"},"b":{"type":"integer","default":2}},"required":["a"],"additionalProperties":false}"#,
            "Type <type User>",
        ],
    );
}

#[test]
fn types_cross_modules_and_tasks() {
    let model = "// 점\ntype P = {x: int, y: int}\ntype Line = list[P]\nfn mk(x: int) -> P { return {x: x, y: 0} }\n";
    let main = "let m = import(\"model.bang\")
type Box = {at: m.P, line?: m.Line}
fn f(b: Box) -> m.P { return b.at }
print(f({at: m.mk(3)}))
try { f({at: {x: 1}}) } catch e { print(e.message) }
print(validate(m.P, {x: 1, y: 2}), m.P)
fn job(p: m.P) -> int { return p.x }
print([1, 2, 3].map(m.mk).parallel_map(job), wait(spawn job(m.mk(7))))
print(parallel_map([m.P], t => validate(t, {x: 5, y: 6})))
";
    let (out, err, code) = cli("modules", &["run", "main.bang"], &[("model.bang", model), ("main.bang", main)]);
    assert_eq!(code, 0, "{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "{x: 3, y: 0}");
    assert!(lines[1].contains("'y'") && lines[1].contains("b.at"), "{}", lines[1]);
    assert_eq!(&lines[2..], ["{x: 1, y: 2} <type P>", "[1, 2, 3] 7", "[{x: 5, y: 6}]"]);

    let (_, err, code) = cli(
        "notype",
        &["run", "main.bang"],
        &[("model.bang", "let P = 1\n"), ("main.bang", "let m = import(\"model.bang\")\nlet x: m.P = 1\n")],
    );
    assert_eq!(code, 1);
    assert!(err.contains("타입이 아님"), "{err}");
}

#[test]
fn static_checks_find_mistakes_before_running() {
    let src = format!(
        "{USER}type Shape = {{kind: \"circle\", r: float}} | {{kind: \"rect\", w: float}}
fn f(u: User) {{ return u.nmae }}
f({{name: \"a\", role: \"root\"}})
fn g(s: Shape) {{ return match s {{ {{kind: \"circle\", r}} => r }} }}
fn h(x: int) -> int {{ if x > 0 {{ return 1 }} }}
let ok: list[User] = [{{name: \"a\", role: \"user\"}}]
"
    );
    let (out, err, code) = cli("check", &["check", "--json", "a.bang"], &[("a.bang", &src)]);
    assert_eq!(code, 1, "{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 4, "{out}");
    assert!(lines[0].contains("nmae") && lines[0].contains("name"));
    assert!(lines[1].contains("root"));
    assert!(lines[2].contains("rect"));
    assert!(lines[3].contains("return"));
}

// ── match ──

#[test]
fn match_patterns() {
    check(
        r#"fn c(x) {
    return match x {
        0 => "zero"
        n: int if n < 0 => f"neg {n}"
        _: int | float => "num"
        "a" | "b" => "ab"
        [] => "empty"
        [one] => f"one {one}"
        [first, [a, ..._], ...rest] => f"{first} {a} {rest}"
        [_, ...tail] => f"tail {tail}"
        {type: "ev", data: {id}, ...more} => f"ev {id} {more}"
        nil => "nil"
        {} => "map"
        other => type(other)
    }
}
for v in [0, -3, 2.5, "b", [], [9], [1, [2, 3], 4, 5], [1, 2], {type: "ev", data: {id: 7}, z: 1}, nil, {q: 1}, true, "z"] {
    print(c(v))
}"#,
        &[
            "zero",
            "neg -3",
            "num",
            "ab",
            "empty",
            "one 9",
            "1 2 [4, 5]",
            "tail [2]",
            "ev 7 {z: 1}",
            "nil",
            "map",
            "Bool",
            "Str",
        ],
    );
}

#[test]
fn match_control_flow() {
    // 문장으로 쓸 때: return·break·continue가 바깥 함수·반복문에 작용한다
    check(
        "fn f(xs) {
    let out = []
    for x in xs {
        match x {
            0 => continue
            99 => break
            -1 => { return \"early\" }
            n => { out += [n] }
        }
    }
    return out
}
print(f([1, 0, 2, 99, 3]), f([1, -1]))
fn g(x) {
    let y = match x { 1 => \"one\", 2 => return \"two\", _ => throw \"bad\" }
    return y + \"!\"
}
print(g(1), g(2))
try { g(3) } catch e { print(e) }",
        &["[1, 2] early", "one! two", "bad"],
    );
    let (k, m) = fails("let x = 5\nlet y = match x { 1 => 2 }");
    assert_eq!(k, "value");
    assert!(m.contains('5'), "{m}");
    // 조건식이 대상 변수를 바꿔도 갈래 선택은 처음 값으로
    check(
        "fn f() {
    let x = 1
    fn bump() { x += 1; return false }
    return match x { n if bump() => 0, 1 => \"one\", _ => \"other\" }
}
print(f())"
            .replace("; ", "\n")
            .as_str(),
        &["one"],
    );
}

#[test]
fn match_bindings_are_fresh_per_iteration() {
    check(
        "let fs = []
for p in [[1, 2], [3, 4]] {
    match p { [a, b] => { fs += [() => a * 10 + b] } }
}
print(fs.map(f => f()))",
        &["[12, 34]"],
    );
}

// ── 함수 ──

#[test]
fn arrows_named_args_rest_and_spread() {
    check(
        "let add = (a, b = 10) => a + b
print(add(1), add(b = 2, a = 1), [1, 2, 3].map(x => x * 2), (() => 7)(), (x => ({v: x}))(1))
fn f(a, b = 2, ...rest) { return [a, b, rest] }
print(f(1), f(1, 3, 4, 5), f(...[1, 2, 3]), f(0, ...[1, 2], ...[3]), f(...{b: 5, a: 4}), f(1, ...{b: 9}))
print([0, ...[1, 2], 3, ...[]], {a: 1, ...{a: 2, b: 3}, b: 4})
let o = {go: (x, y = 1) => [x, y]}
print(o.go(y = 5, x = 4), o.go(...[1, 2]), [3, 1, 2].slice(...[0, 2]), wait(spawn f(...[1, 2, 3])), wait(spawn add(b = 1, a = 1)))
let a = 1
let b = 2
print({a, b, [\"k\" + str(a)]: 3})
print([1, 2, 3, 4]
    .filter(x => x % 2 == 0)
    .map(x => {
        let y = x * x
        return y + 1
    }))",
        &[
            "11 3 [2, 4, 6] 7 {v: 1}",
            "[1, 2, []] [1, 3, [4, 5]] [1, 2, [3]] [0, 1, [2, 3]] [4, 5, []] [1, 9, []]",
            "[0, 1, 2, 3] {a: 2, b: 4}",
            "[4, 5] [1, 2] [3, 1] [1, 2, [3]] 2",
            "{a: 1, b: 2, k1: 3}",
            "[5, 17]",
        ],
    );
    let (k, m) = fails("fn f(a) { return a }\nlet g = f\ng(b = 1)");
    assert_eq!(k, "argument");
    assert!(m.contains("'b'"), "{m}");
    let (k, _) = fails("fn f(a) { return a }\nlet g = f\ng(1, a = 1)");
    assert_eq!(k, "argument");
}

#[test]
fn resolver_checks_named_arguments_and_types() {
    let errors = |src: &str| -> String {
        let prog = Parser::new(Lexer::new(src).tokenize().unwrap()).parse().unwrap();
        resolve(&prog).errors.iter().map(|e| format!("{e:?}\n")).collect()
    };
    assert!(errors("fn f(a, b = 1) { return a }\nf(1, c = 2)").contains('c'));
    assert!(errors("fn f(a, b = 1) { return a }\nf(b = 2)").contains('a'));
    assert!(errors("fn f(a) { return a }\nf(1, a = 2)").contains('a'));
    assert!(errors("let x: Usr = 1\ntype User = int").contains("User"));
    assert_eq!(errors("fn f(a, b = 1, ...r) { return a }\nf(1, 2, 3, 4)\nf(...[1])\nf(b = 1, a = 2)"), "");
}

// ── nil 다루기 ──

#[test]
fn optional_access_and_default() {
    check(
        "let c = {db: {port: 1, host: nil}}
print(c?.db?.port, c?.x?.y, c.db.host ?? \"local\", c.db.zz ?? 0, c[\"q\"] ?? [], [1][3] ?? \"none\")
let n = nil
print(n?.a, n?.[0], n?.f(1 / 0), (n ?? 1) + 2, false ?? 1, 0 ?? 1, \"ab\"?.upper())
fn boom() { throw \"no\" }
print(1 ?? boom())",
        &["1 nil local 0 [] none", "nil nil nil 3 false 0 AB", "1"],
    );
    let (k, _) = fails("let n = nil\nprint(n.x ?? 1)");
    assert_eq!(k, "type");
}

// ── finally ──

#[test]
fn finally_runs_on_every_exit() {
    check(
        "fn f(k) {
    let log = []
    fn note(x) { log += [x] }
    let r = (() => {
        for i in range(3) {
            try {
                try {
                    if k == \"return\" { return i }
                    if k == \"throw\" { throw \"t\" }
                    if k == \"break\" { break }
                    if k == \"continue\" { continue }
                    note(\"body\")
                } finally { note(\"in\") }
            } catch e { note(e) } finally { note(\"out\") }
        }
        return \"end\"
    })()
    return [r, log]
}
for k in [\"return\", \"throw\", \"break\", \"continue\", \"none\"] { print(f(k)) }",
        &[
            "[0, [in, out]]",
            "[end, [in, t, out, in, t, out, in, t, out]]",
            "[end, [in, out]]",
            "[end, [in, out, in, out, in, out]]",
            "[end, [body, in, out, body, in, out, body, in, out]]",
        ],
    );
    // 돌려줄 값은 finally보다 먼저 정해진다. finally의 throw·return은 앞의 결과를 대신한다
    check(
        "fn a() { let x = 1
    try { return x } finally { x = 2 } }
fn b() { try { throw \"one\" } finally { throw \"two\" } }
fn c() { try { throw \"one\" } finally { return \"kept\" } }
fn d() { try { throw {code: 7} } finally { try { throw \"x\" } catch { } } }
print(a(), c())
try { b() } catch e { print(e) }
try { d() } catch e { print(e.code) }
try { try { [1][5] } finally { print(\"clean\") } } catch e { print(e.kind, e.line) }",
        &["1 kept", "two", "7", "clean", "index 9"],
    );
}

#[test]
fn finally_sees_only_outer_variables() {
    check(
        "fn f() {
    let x = \"outer\"
    let out = []
    for i in range(2) {
        try {
            let x = \"inner\"
            let y = () => x
            if i == 0 { continue }
            out += [y()]
        } finally { out += [x] }
    }
    return out
}
print(f())",
        &["[outer, inner, outer]"],
    );
}

// ── 분해 ──

#[test]
fn destructuring() {
    check(
        "let {name, age: years, ...rest} = {name: \"k\", age: 3, x: 1}
let [a, ...tail] = [1, 2, 3]
print(name, years, rest, a, tail)
fn f() {
    let {p: {q}} = {p: 1}
}"
        .split("\nfn f")
        .next()
        .unwrap(),
        &["k 3 {x: 1} 1 [2, 3]"],
    );
    check(
        "fn f(m) {
    let {a, ...r} = m
    let [h, ...t] = r.xs
    let g = () => [a, h, t]
    a += 1
    return g()
}
print(f({a: 1, xs: [5, 6]}))",
        &["[2, 5, [6]]"],
    );
    assert_eq!(fails("let {a} = {b: 1}").0, "key");
    assert_eq!(fails("let [a, b, ...c] = [1]").0, "value");
}
