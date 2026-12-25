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

#[test]
fn leaving_from_the_middle_of_an_expression() {
    check(
        r#"fn find(id) { return get({"1": 10}, str(id), nil) }
fn next_of(id) {
    let x = find(id) ?? return "없음"
    return x + 1
}
print(next_of(1), next_of(2))
fn need(m) { return m?.id ?? throw {kind: "bad", at: m} }
try { need({a: 1}) } catch e { print(e) }
let c = channel(10)
for i in range(5) { send(c, i) }
close(c)
let seen = [0]
while true { seen += [recv(c) ?? break] }
print(seen)
let odd = []
for i in range(5) { odd += [if i % 2 == 1 { i } else { continue }] }
print(odd)
fn tidy() {
    try { return [1, nil ?? return "안쪽", 3] } finally { print("정리") }
}
print(tidy())
let fail = m => throw m
try { fail("x") } catch e { print(e) }
print([3, 0].map(n => f"{if n > 0 { n } else { return "영" }}개"))
fn all_done() {
    parallel {
        let t = spawn 7
        t == 7 or return "아님"
        return t
    }
}
print(all_done())"#,
        &["11 없음", "{kind: bad, at: {a: 1}}", "[0, 0, 1, 2, 3, 4]", "[1, 3]", "정리", "안쪽", "x", "[3개, 영]", "7"],
    );
    for (src, want) in [("fn f() { spawn (nil ?? return 1) }", "spawn"), ("let x = nil ?? return 1", "return")] {
        let prog = Parser::new(Lexer::new(src).tokenize().unwrap()).parse().unwrap();
        let errors = resolve(&prog).errors;
        assert!(errors.iter().any(|e| e.to_string().contains(want)), "{src}: {errors:?}");
    }
    let prog = Parser::new(Lexer::new("let x = nil ?? break").tokenize().unwrap()).parse().unwrap();
    assert!(compile(&prog).is_err());
}

#[test]
fn destructuring_in_loops_and_parameters() {
    check(
        r#"for [a, ...rest] in [[1, 2, 3], [4]] { print(a, rest) }
for i, {name, age: n} in enumerate([{name: "k", age: 3}]) { print(i, name, n) }
for [k, v] in {x: 1} { print(k, v) }
for {name, tags = []} in [{name: "k"}, {name: "j", tags: nil}] { print(name, tags) }
for [k, v = "-"] in [["a", 1], ["b"]] { print(k, v) }
print(zip([1, 2], [3, 4]).map(([x, y]) => x * y))
type User = {name: str, age: int}
fn show({name, age}: User, [a, b] = [1, 2], last = 0) -> str { return f"{name} {age} {a}{b} {last}" }
print(show({name: "kim", age: 3}), show({name: "kim", age: 3}, [8, 9], last = 1))
try { show({name: "kim"}) } catch e { print(e.message) }
let {host, port = 80, ...more} = {host: "h", x: 1}
print(host, port, more)
let n = 0
let {p = (n += 1)} = {p: nil}
print(p, n)
let [a, b = 5, ...r] = [1]
print(a, b, r)
let [d, e = 5, ...s] = [1, nil, 3, 4]
print(d, e, s)
try { let [_x, _y = 1] = [1, 2, 3] } catch e { print(e.message) }
try { let [_x, _y = 1, ..._z] = [] } catch e { print(e.message) }
print(fn_info(show).params.properties.keys())"#,
        &[
            "1 [2, 3]",
            "4 []",
            "0 k 3",
            "x 1",
            "k []",
            "j nil",
            "a 1",
            "b -",
            "[3, 8]",
            "kim 3 12 0 kim 3 89 1",
            "타입 불일치: 필드 'age'(int) 없음 ({name, age})",
            "h 80 {x: 1}",
            "nil 0",
            "1 5 []",
            "1 nil [3, 4]",
            "분해: 원소 1~2개 필요, 3개 있음",
            "분해: 원소 1개 이상 필요, 0개 있음",
            "[{name, age}, [a, b], last]",
        ],
    );
    let e = Parser::new(Lexer::new("let [a = 1, b] = x").tokenize().unwrap()).parse().unwrap_err();
    assert!(e[0].to_string().contains("'b'에도 기본값이 필요합니다"), "{e:?}");
}

#[test]
fn text_blocks_drop_the_indentation_of_the_code() {
    check(
        r#"fn page(items) {
    return f"""
        <ul>
          {items.map(x => f"<li>{x}</li>").join("\n  ")}
        </ul>
        한 줄로 \
        잇는다
    """
}
print(page(["a", "b"]))
print("""
    {"a": 1}
""".json_parse())
print("""그대로
    둔다""")"#,
        &["<ul>\n  <li>a</li>\n  <li>b</li>\n</ul>\n한 줄로 잇는다", "{a: 1}", "그대로\n    둔다"],
    );
}

#[test]
fn rethrown_errors_keep_where_they_came_from() {
    let main = r#"let lib = import("lib.bang")
fn again(f) {
    try { f() } catch e {
        try { [1][5] } catch _other {}
        if e.kind == "없는 종류" { return }
        throw e
    }
}
fn go() { again(() => lib.deep(9)) }
if args()[1] == "own" { again(() => throw {kind: "mine"}) }
if args()[1] == "new" { try { go() } catch e { throw {...e, message: "바꿈"} } }
go()"#;
    let lib = "// 모듈\nfn deep(i) {\n    return [1][i]\n}";
    let files = [("main.bang", main), ("lib.bang", lib)];
    let (_, err, code) = cli("rethrow", &["main.bang", "x"], &files);
    assert_eq!(code, 1);
    assert!(err.contains("lib.bang 3:12] 런타임 오류: 인덱스 범위 초과: 9"), "{err}");
    assert!(err.contains("    return [1][i]\n"), "{err}");
    let path: Vec<&str> = err.lines().skip_while(|l| !l.starts_with("호출 경로")).skip(1).map(str::trim).collect();
    let names: Vec<&str> = path.iter().filter_map(|l| l.split(' ').next()).collect();
    assert_eq!(names, ["deep", "fn(익명)", "again", "go", "main"], "{err}");
    assert!(path[2].contains("(3:11)"), "{err}");
    // 직접 던진 맵도 처음 던진 자리를 가리킨다
    let (_, err, _) = cli("rethrow_own", &["main.bang", "own"], &files);
    assert!(err.starts_with("[10:"), "{err}");
    // 새로 만든 에러는 새 에러다
    let (_, err, _) = cli("rethrow_new", &["main.bang", "new"], &files);
    assert!(err.starts_with("[11:"), "{err}");
}

#[test]
fn values_that_go_nowhere_are_reported() {
    let warnings = |src: &str| {
        let prog = Parser::new(Lexer::new(src).tokenize().unwrap()).parse().unwrap();
        let r = resolve(&prog);
        r.warnings.iter().map(|w| (w.span.line, w.message.split(' ').next().unwrap().to_string())).collect::<Vec<_>>()
    };
    let src = r#"print([1].map(x => { x + 1 }))
fn f(a) {
    "설명"
    a == 2
    a[0]
    if a { a } else { print(1) }
    return a
}
f(1)"#;
    let want = [(1, "이"), (3, "이"), (4, "비교한"), (5, "이"), (6, "이")];
    assert_eq!(warnings(src), want.map(|(l, w)| (l, w.to_string())));
    // 값으로 쓰이는 갈래, 에러가 나는지 보는 try, 흐름을 바꾸는 식은 괜찮다
    let fine = r#"let xs = [1]
let a = if xs { push(xs, 2) } else { [] }
print(a, match a { [] => 0, _ => { if a { 1 } else { 2 } } })
try { xs[9] } catch _e {}
xs or print("비었음")
xs ?? throw "없음""#;
    assert_eq!(warnings(fine), []);
}

/// `;`는 줄바꿈과 같다 (Phase 75).
#[test]
fn semicolons_separate_statements() {
    check(
        r#"
let a = 1; let b = 2;;
fn f(x) { let y = x + a; return y * b };
type P = {x: int; y?: int;}
if a == 1 { print(f(2)); } else { print("아님") }
let p: P = {x: 1}; print(p); // 주석;
for i in range(2) { a += i; b += i };
print(a, b, "글;자"); match a { 2 => print("둘"); _ => nil }
"#,
        &["6", "{x: 1}", "2 3 글;자", "둘"],
    );
    for bad in ["let a = 1 + ; 2", "print([1; 2])", "let m = {a: 1; b: 2}", "f(1;)"] {
        let tokens = bang::lexer::Lexer::new(bad).tokenize();
        let fails = tokens.map_or(true, |t| bang::parser::Parser::new(t).parse().is_err());
        assert!(fails, "{bad}");
    }
}

/// 콜백에서 난 에러가 모듈의 함수(try/finally 포함)를 거쳐 와도 내 파일의 줄을 가리킨다 (Phase 75).
#[test]
fn errors_from_my_callback_point_at_my_file() {
    let lib =
        "// 1\n// 2\nfn with(f) {\n    try { return f() } finally { print(\"정리\") }\n}\nfn plain(f) { return f() }\n";
    for call in ["with", "plain"] {
        let main =
            format!("let lib = import(\"lib.bang\")\nfn go() {{\n    return lib.{call}(() => {{}}.없음)\n}}\ngo()\n");
        let main = main.replace("() => {}.없음", "() => {a: 1}.없음");
        let (_, err, code) = cli(call, &["main.bang"], &[("lib.bang", lib), ("main.bang", &main)]);
        assert_eq!(code, 1);
        assert!(err.starts_with("[3:"), "{err}");
        assert!(err.contains("3 |     return lib."), "{err}");
    }
}
