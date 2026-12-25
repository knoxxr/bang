// 실행 엔진(레지스터 VM·작업 스케줄러)의 회귀 테스트: 큰 프로그램, 변수 결속, 중첩·재귀 한도, 작업 정리.

use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bang::compiler::compile;
use bang::lexer::Lexer;
use bang::parser::Parser;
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

fn run(src: &str) -> Vec<String> {
    try_run(src).unwrap_or_else(|e| panic!("런타임: {e}"))
}

/// CLI로 실행: (표준 출력, 표준 에러, 종료 코드)
fn cli(name: &str, src: &str) -> (String, String, i32) {
    let dir = std::env::temp_dir().join(format!("bang_engine_{}_{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("main.bang");
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_bang")).arg("run").arg(&path).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n"),
        out.status.code().unwrap_or(-1),
    )
}

// ── 큰 프로그램 ─────────────────────────────────────────────────────────────

#[test]
fn big_function_bodies_jump_correctly() {
    // 이전: 이동 거리가 16비트를 넘으면 엉뚱한 곳으로 뛰었다
    let mut src = String::from("fn f(c) {\n let s = 0\n if c {\n");
    for i in 0..12_000 {
        src.push_str(&format!("  s = s + {}\n", i % 7));
    }
    src.push_str(" } else { s = -1 }\n return s\n}\nprint(f(true), f(false))");
    let want: i64 = (0..12_000).map(|i| i % 7).sum();
    assert_eq!(run(&src), vec![format!("{want} -1")]);
}

#[test]
fn big_literals_and_many_locals() {
    let list: Vec<String> = (0..70_000).map(|i| i.to_string()).collect();
    let src = format!("let xs = [{}]\nprint(len(xs), xs[0], xs[69999], sum(xs))", list.join(", "));
    assert_eq!(run(&src), vec!["70000 0 69999 2449965000"]);

    let mut src = String::from("fn f() {\n");
    for i in 0..1_000 {
        src.push_str(&format!("  let v{i} = {i}\n"));
    }
    src.push_str("  let g = fn() { return v0 + v300 + v999 }\n  return g() + v256 + v257\n}\nprint(f())");
    assert_eq!(run(&src), vec!["1812"]);
}

#[test]
fn many_captures_and_arguments() {
    let mut src = String::from("fn f() {\n");
    for i in 0..400 {
        src.push_str(&format!("  let v{i} = {i}\n"));
    }
    let sum: Vec<String> = (0..400).map(|i| format!("v{i}")).collect();
    src.push_str(&format!("  return fn() {{ return {} }}\n}}\nprint(f()())\n", sum.join(" + ")));
    let params: Vec<String> = (0..300).map(|i| format!("p{i}")).collect();
    let args: Vec<String> = (0..300).map(|i| i.to_string()).collect();
    src.push_str(&format!("fn g({}) {{ return p0 + p299 }}\nprint(g({}))", params.join(", "), args.join(", ")));
    assert_eq!(run(&src), vec!["79800", "299"]);
}

// ── 변수 결속 ───────────────────────────────────────────────────────────────

#[test]
fn closures_capture_a_fresh_variable_per_iteration_and_block() {
    let src = r#"
fn blocks() {
    let fs = []
    if true {
        let a = 1
        fs = push(fs, fn() { return a })
    }
    if true {
        let b = 2
        fs = push(fs, fn() { return b })
    }
    return map(fs, fn(f) { return f() })
}
print(blocks())
let fs = []
for i in [10, 20, 30] {
    let k = i + 1
    fs = push(fs, fn() {
        k += 1
        return [i, k]
    })
}
print(fs[0](), fs[0](), fs[2]())
fn loops() {
    let out = []
    let n = 0
    while n < 3 {
        let m = n * 10
        out += [fn() { return m + n }]
        n += 1
    }
    return map(out, fn(f) { return f() })
}
print(loops())
"#;
    // m은 반복마다 새 변수, n은 함수의 변수 하나를 함께 본다
    assert_eq!(run(src), vec!["[1, 2]", "[10, 12] [10, 13] [30, 32]", "[3, 13, 23]"]);
}

#[test]
fn inner_blocks_shadow_instead_of_overwriting() {
    let src = "let x = 1\nif true {\n    let x = 2\n    print(x)\n}\nprint(x)\nfn f() { return x }\nfor x in [7] { print(x, f()) }\nprint(x)";
    assert_eq!(run(src), vec!["2", "1", "7 1", "1"]);
}

#[test]
fn reading_a_global_before_it_exists_is_an_error() {
    let e = try_run("fn f() { return later }\nprint(f())\nlet later = 1").unwrap_err();
    assert!(e.message.contains("later"), "{}", e.message);
}

// ── 문자열·비교 ─────────────────────────────────────────────────────────────

#[test]
fn appending_to_a_string_is_not_quadratic() {
    let t = Instant::now();
    let src = "let s = \"\"\nfor i in range(300000) { s += \"ab\" }\nprint(len(s))\nfn f() {\n let t = \"\"\n for i in range(300000) { t = t + \"x\" }\n return len(t)\n}\nprint(f())";
    assert_eq!(run(src), vec!["600000", "300000"]);
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
}

#[test]
fn nan_compares_like_ieee() {
    let src = "let n = 0.0 / 0\nprint(n == n, n != n, n < 1, n > 1, n <= n, 1 < n)";
    assert_eq!(run(src), vec!["false true false false false false"]);
}

#[test]
fn json_accepts_surrogate_pairs() {
    assert_eq!(run(r#"print(json_parse("\"\\uD83D\\uDE00!\""))"#), vec!["😀!"]);
}

// ── 한도 ────────────────────────────────────────────────────────────────────

#[test]
fn runaway_recursion_is_a_catchable_error() {
    let src = r#"
fn f(n) { return f(n + 1) + 1 }
try { f(0) } catch e { print(e.kind) }
fn g(xs) { return map(xs, fn(x) { return g([x]) }) }
try { g([1]) } catch e { print(e.kind) }
fn ok(n) { if n == 0 { return 0 } else { return 1 + ok(n - 1) } }
print(ok(50000))
"#;
    assert_eq!(cli("recursion", src).0, "limit\nlimit\n50000\n");
}

#[test]
fn deeply_nested_values_do_not_crash() {
    let src = "let x = []\nfor i in range(200000) { x = [x] }\nprint(type(x))\nlet y = nil\nfor i in range(200000) { y = {\"next\": y} }\nprint(len(y))\nlet z = x\nz = z + [1]\nprint(z[0] == x[0])\nx = 0\ny = 0\nprint(\"ok\")";
    let (out, err, code) = cli("deep_values", src);
    assert_eq!((out.as_str(), code), ("List\n1\ntrue\nok\n", 0), "{err}");
}

// ── 호출 경로 ───────────────────────────────────────────────────────────────

#[test]
fn uncaught_errors_show_the_call_stack() {
    let src = "fn inner(m) {\n    return m.name\n}\nfn outer(m) {\n    let v = inner(m)\n    return v\n}\nouter({})";
    let (_, err, code) = cli("trace", src);
    assert_eq!(code, 1);
    for part in ["inner (2:", "outer (5:", "main (8:"] {
        assert!(err.contains(part), "'{part}' 없음:\n{err}");
    }
    // 최상위에서 바로 난 에러에는 붙지 않는다
    assert!(!cli("trace_top", "print(1 / 0)").1.contains("호출 경로"));
}

// ── 작업 ────────────────────────────────────────────────────────────────────

#[test]
fn nested_spawns_beyond_the_pool_do_not_deadlock() {
    let src = r#"
fn tree(d) {
    if d == 0 { return 1 }
    let a = spawn tree(d - 1)
    let b = spawn tree(d - 1)
    return a + b
}
print(tree(12))
let gate = channel()
let waiting = []
for i in range(600) { waiting += [spawn recv(gate)] }
for i in range(600) { send(gate, i) }
print(sum(map(waiting, fn(f) { return f + 0 })))
"#;
    let t = Instant::now();
    assert_eq!(cli("nested_spawn", src).0, "4096\n179700\n");
    assert!(t.elapsed() < Duration::from_secs(20), "{:?}", t.elapsed());
}

#[test]
fn leaving_a_parallel_block_early_joins_its_tasks() {
    let src = r#"
let done = channel()
fn work(i) {
    sleep(20)
    send(done, i)
    return i
}
fn early() {
    parallel {
        let a = spawn work(1)
        let b = spawn work(2)
        return "빠져나감"
    }
}
print(early(), len([recv(done), recv(done)]))
for i in range(3) {
    parallel {
        spawn work(i)
        if i == 1 { break }
        continue
    }
}
print(recv(done), recv(done))
fn after() {
    let f = spawn work(9)
    return 1
}
print(after(), recv(done))
"#;
    assert_eq!(cli("parallel_exit", src).0, "빠져나감 2\n0 1\n1 9\n");
}

#[test]
fn long_accept_loops_do_not_accumulate_finished_tasks() {
    // 서버의 accept 반복처럼 결과를 받지 않는 spawn을 오래 돌려도 끝난 작업의 결과가 쌓이지 않는다
    let src = r#"
fn big(i) { return repeat("x", 100000) }
let i = 0
while i < 20000 {
    spawn big(i)
    i += 1
}
print("ok")
if file_exists("/proc/self/status") {
    let peak = regex_groups(read_file("/proc/self/status"), "VmHWM:\\s+(\\d+)")
    print(int(peak[1]) < 600000)
}
"#;
    let (out, err, _) = cli("accept_loop", src);
    assert!(out.starts_with("ok\n") && !out.contains("false"), "{out}{err}");
}

#[test]
fn tasks_importing_the_same_module_at_once() {
    let dir = std::env::temp_dir().join(format!("bang_engine_{}_conc_import", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("m.bang"), "sleep(20)\nlet v = 7\nfn get_v() { return v }").unwrap();
    std::fs::write(
        dir.join("main.bang"),
        "fn load(i) {\n    let m = import(\"m.bang\")\n    return m.get_v() + i\n}\nprint(parallel_map(range(16), load))",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_bang")).arg(dir.join("main.bang")).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let want: Vec<String> = (7..23).map(|i| i.to_string()).collect();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), format!("[{}]", want.join(", ")));
}

#[test]
fn bounded_channels_apply_backpressure() {
    let src = r#"
let c = channel(2)
let log = channel()
fn produce() {
    for i in range(5) {
        send(c, i)
        send(log, i)
    }
    close(c)
}
let p = spawn produce()
sleep(100)
let sent = 0
while true {
    let r = select([log])
    sent += 1
    if r[1] == 1 { break }
}
print("가득 차기 전에 보낸 수:", sent)
let got = []
for v in c { got = push(got, v) }
print(got)
"#;
    assert_eq!(cli("bounded", src).0, "가득 차기 전에 보낸 수: 2\n[0, 1, 2, 3, 4]\n");
}

#[test]
fn blocking_io_does_not_starve_other_tasks() {
    // 워커 수보다 훨씬 많은 연결이 모두 응답을 기다리는 동안에도 서버 쪽 작업이 돌아야 한다
    let src = r#"
let s = tcp_listen("127.0.0.1:0")
print(type(s))
"#;
    assert!(run(src)[0].contains("Tcp"));
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let src = format!(
        r#"
let s = tcp_listen("127.0.0.1:{port}")
fn serve(c) {{
    let m = tcp_read_until(c, "\n")
    tcp_write(c, "re:" + m)
    tcp_close(c)
}}
fn accept_all(n) {{
    for i in range(n) {{ spawn serve(tcp_accept(s)) }}
}}
let server = spawn accept_all(100)
let gate = channel()
fn client(i) {{
    let c = tcp_connect("127.0.0.1:{port}")
    recv(gate)
    tcp_write(c, str(i) + "\n")
    let r = tcp_read(c)
    tcp_close(c)
    return int(trim(slice(r, 3, len(r))))
}}
let cs = []
for i in range(100) {{ cs += [spawn client(i)] }}
for i in range(100) {{ send(gate, i) }}
print(sum(map(cs, fn(f) {{ return f + 0 }})))
"#
    );
    let t = Instant::now();
    assert_eq!(cli("blocking_io", &src).0, "4950\n");
    assert!(t.elapsed() < Duration::from_secs(20), "{:?}", t.elapsed());
}
