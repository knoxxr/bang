//! 동시성 제어 (Phase 69): timeout·cancel·race·형제 취소·실행 한도.

use std::process::Command;
use std::time::{Duration, Instant};

fn cli(name: &str, flags: &[&str], src: &str) -> (Option<i32>, String, String, Duration) {
    let path = std::env::temp_dir().join(format!("bang_conc_{}_{name}.bang", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let t = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_bang")).args(flags).arg(&path).output().unwrap();
    let took = t.elapsed();
    let _ = std::fs::remove_file(&path);
    let text = |b: &[u8]| String::from_utf8_lossy(b).replace("\r\n", "\n");
    (out.status.code(), text(&out.stdout), text(&out.stderr), took)
}

/// 성공해야 하고, 취소가 제대로 되면 몇 초 안에 끝난다 (안 되면 안의 긴 sleep 때문에 훨씬 오래 걸린다).
fn quick(name: &str, src: &str, want: &str) {
    let (code, out, err, took) = cli(name, &[], src);
    assert_eq!((code, out.as_str()), (Some(0), want), "{err}");
    assert!(took < Duration::from_secs(15), "{took:?}");
}

#[test]
fn timeout_stops_computation_waits_and_children() {
    let src = r#"
fn nap(ms) {
    sleep(ms)
    return ms
}
fn kind(f) {
    try { return timeout(60, f) } catch e { return e.kind }
}
print(timeout(5000, () => 42))
try { timeout(30, () => sleep(60000)) } catch e { print(e.message, e.line) }
let n = 0
print(kind(() => { while true { n += 1 } }), n > 0)
print(kind(() => { return spawn nap(60000) + spawn nap(60000) }))
print(kind(() => recv(channel())))
print(kind(() => select([channel(), channel()])))
print(kind(() => parallel_map([1, 2], x => nap(60000))))
print(kind(() => { throw "그대로" }) ?? "")
"#;
    let (code, out, err, took) = cli("timeout", &[], src);
    assert_eq!(code, Some(1), "{err}");
    assert_eq!(out, "42\n30ms 안에 끝나지 않음 10\ntimeout true\ntimeout\ntimeout\ntimeout\ntimeout\n");
    // 문자열 "그대로"에는 kind 필드가 없다 — f가 던진 값이 그대로 나왔다는 뜻
    assert!(err.contains("Str"), "{err}");
    assert!(took < Duration::from_secs(15), "{took:?}");
}

#[test]
fn timeout_runs_finally_and_nests() {
    let src = r#"
let log = []
try {
    timeout(40, () => {
        try { sleep(60000) } catch e { log += ["잡히면 안 됨"] } finally { log += ["정리"] }
    })
} catch e { print(e.kind, log) }
try {
    timeout(40, () => {
        try { timeout(60000, () => sleep(60000)) } catch e { print("안쪽에서 잡으면 안 됨") }
    })
} catch e { print(e.message) }
print(timeout(60000, () => {
    try { return timeout(20, () => sleep(60000)) } catch e { return "안쪽 " + e.kind }
}))
"#;
    quick("nested", src, "timeout [정리]\n40ms 안에 끝나지 않음\n안쪽 timeout\n");
}

#[test]
fn timeout_reaches_sockets_and_processes_and_leaves_the_connection_usable() {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut src = format!("let addr = \"127.0.0.1:{port}\"\n");
    src += r#"
fn kind(f) {
    try { return timeout(60, f) } catch e { return e.kind }
}
let l = tcp_listen(addr)
print(kind(() => tcp_accept(l)))
let c = tcp_connect(addr)
let s = tcp_accept(l)
print(kind(() => tcp_read(c)))
tcp_write(s, "아직 살아 있음")
print(tcp_read(c))
tcp_set_timeout(c, 20)
try { tcp_read(c) } catch e { print(e.kind) }
print(kind(() => http_get("http://" + addr + "/")))
"#;
    let mut want = "timeout\ntimeout\n아직 살아 있음\ntimeout\ntimeout\n".to_string();
    if cfg!(unix) {
        // 손자 프로세스(sleep)가 출력 파이프를 쥐고 있어도 기다리지 않는다
        src += "print(kind(() => proc_run([\"sh\", \"-c\", \"sleep 60; echo x\"])))\n";
        want += "timeout\n";
    }
    quick("io", &src, &want);
}

#[test]
fn cancel_and_is_done() {
    let src = r#"
fn nap(ms) {
    sleep(ms)
    return ms
}
let f = spawn nap(60000)
print(is_done(f), is_done(1))
f.cancel()
try { print(f + 1) } catch e { print(e.kind, e.message) }
print(is_done(f))
// 취소한 작업의 에러는 스코프 끝에서 다시 던져지지 않는다
fn scope() {
    cancel(spawn nap(60000))
    return "끝"
}
print(scope())
let ok = spawn nap(1)
wait(ok)
cancel(ok)
print(ok)
"#;
    quick("cancel", src, "false true\ncancelled 작업이 취소됨\ntrue\n끝\n1\n");
}

#[test]
fn race_returns_the_first_success() {
    let src = r#"
fn nap(ms, v) {
    sleep(ms)
    return v
}
print(race([() => nap(60000, "a"), () => nap(20, "b"), () => nap(60000, "c")]))
print(race([() => 1 / 0, () => nap(20, "성공")]))
try { race([() => 1 / 0, () => [1][5]]) } catch e { print(e.kind) }
try { race([]) } catch e { print(e.kind) }
try { timeout(30, () => race([() => nap(60000, 1)])) } catch e { print(e.kind) }
"#;
    quick("race", src, "b\n성공\nzero_division\nargument\ntimeout\n");
}

#[test]
fn a_failure_cancels_its_siblings() {
    let src = r#"
fn nap(ms) { sleep(ms) }
fn bad() {
    sleep(20)
    throw "실패"
}
try {
    parallel {
        spawn nap(60000)
        spawn bad()
        spawn nap(60000)
    }
} catch e { print("블록", e) }
fn body() {
    spawn nap(60000)
    spawn bad()
}
try { body() } catch e { print("함수", e) }
fn thrown() {
    spawn nap(60000)
    throw "본문"
}
try { thrown() } catch e { print(e) }
"#;
    let (code, out, err, took) = cli("siblings", &[], src);
    assert_eq!((code, out.as_str(), err.as_str()), (Some(0), "블록 실패\n함수 실패\n본문\n", ""));
    assert!(took < Duration::from_secs(15), "{took:?}");
}

#[test]
fn parallel_map_limit_and_fail_fast() {
    let src = r#"
fn peak(limit) {
    // 동시에 도는 작업 수를 채널로 센다
    let events = channel()
    parallel_map(range(12), fn(i) {
        send(events, 1)
        sleep(20)
        send(events, -1)
    }, limit)
    close(events)
    let now = 0
    let top = 0
    for e in events {
        now += e
        top = max(top, now)
    }
    return top
}
print(peak(1), peak(3))
print(parallel_map([3, 1, 2], x => x * 2, 1))
// 뒤 원소는 취소하지만 앞 원소는 끝까지 기다린다 — 언제나 순서상 첫 에러
try {
    parallel_map([0, 1, 2, 3], fn(i) {
        if i == 0 { sleep(60) }
        if i <= 1 { throw f"원소 {i}" }
        sleep(60000)
    })
} catch e { print(e) }
try { parallel_map([1], x => x, 0) } catch e { print(e.kind) }
"#;
    quick("limit", src, "1 3\n[6, 2, 4]\n원소 0\nargument\n");
}

#[test]
fn time_limit_stops_the_program() {
    let (code, out, err, _) = cli(
        "time",
        &["--max-time=200ms"],
        "try { while true {} } catch e { print(\"x\") } finally { print(\"정리\") }",
    );
    assert_eq!((code, out.as_str()), (Some(1), "정리\n"));
    assert!(err.starts_with("[1:7] 런타임 오류: 실행 시간 한도(200ms)를 넘음"), "{err}");
    // 정리 코드가 끝나지 않아도 결국 끝낸다
    let (code, _, err, took) = cli("stuck", &["--max-time=200ms"], "try { sleep(60000) } finally { while true {} }");
    assert_eq!(code, Some(1));
    assert!(err.contains("강제 종료"), "{err}");
    assert!(took < Duration::from_secs(15), "{took:?}");
    let (code, _, err, _) = cli("flag", &["--max-time=빨리"], "print(1)");
    assert_eq!(code, Some(1));
    assert!(err.contains("--max-time"), "{err}");
}

#[test]
fn memory_limit_stops_the_program() {
    let grow = "let xs = []\nwhile true { xs += [str(len(xs)) + \"xxxxxxxxxxxxxxxx\"] }";
    let (code, _, err, _) = cli("mem", &["--max-memory=64m"], grow);
    assert_eq!(code, Some(1));
    assert!(err.contains("메모리 한도(64MB)를 넘음"), "{err}");
    let (code, _, err, _) = cli("big", &["--max-memory=64m"], "print(len(repeat(\"x\", 4000000000)))");
    assert_eq!(code, Some(1));
    assert!(err.contains("메모리 한도(64MB)를 넘음"), "{err}");
    // 한도 안에서는 평소와 같다 (버린 메모리는 다시 센다)
    let reuse = "let n = 0\nfor i in range(300) { n += len(repeat(\"x\", 1000000)) }\nprint(n)";
    let (code, out, err, _) = cli("reuse", &["--max-memory=64m"], reuse);
    assert_eq!((code, out.as_str()), (Some(0), "300000000\n"), "{err}");
}

#[test]
fn widened_builtins() {
    let src = r#"
print(int("ff", 16), int("0b101", 2), int("-7", 8), round(3.14159, 2), round(2.5))
print(get({a: 1}, "b"), "  a  b\tc ".split(), slice([1, 2, 3], 1), enumerate(["a", "b"], 1))
print(json_stringify({a: [1, {b: nil}], c: [], d: {}}, 2))
try { int("9", 8) } catch e { print(e.kind, e.message) }
let fs = [split]
try { fs[0]() } catch e { print(e.kind, e.message) }
"#;
    let want = "255 5 -7 3.14 3\nnil [a, b, c] [2, 3] [[1, a], [2, b]]\n{\n  \"a\": [\n    1,\n    {\n      \"b\": null\n    }\n  ],\n  \"c\": [],\n  \"d\": {}\n}\nvalue int 변환 실패: '9' (8진법)\nargument split(): 1~3개 인자 필요, 0개 전달\n";
    quick("widened", src, want);
}

#[test]
fn proc_run_options() {
    if cfg!(windows) {
        return;
    }
    let src = r#"
print(proc_run(["cat"], {stdin: "입력"}).stdout)
print(proc_run(["sh", "-c", "pwd; echo $X"], {cwd: "/", env: {X: 3}}).stdout.split())
// 입력을 읽지 않는 프로그램에 큰 입력을 줘도 멈추지 않는다
print(proc_run(["true"], {stdin: repeat("x", 1000000)}).code)
// 두 출력이 모두 커도 막히지 않는다
let r = proc_run(["sh", "-c", "yes a | head -c 3000000 >&2; yes b | head -c 3000000"])
print(len(r.stdout), len(r.stderr))
try { proc_run(["true"], {shell: true}) } catch e { print(e.kind) }
"#;
    quick("proc", src, "입력\n[/, 3]\n0\n3000000 3000000\nargument\n");
}

/// 결과를 받지 않는 자식의 실패는 부모가 다른 작업을 기다리는 곳에서 바로 던져진다 (Phase 75).
#[test]
fn an_unheld_failure_reaches_a_waiting_parent() {
    let src = r#"
fn bad(ch, n) { for i in range(n) { send(ch, i) }; sleep(1); throw f"실패 {n}" }
fn collect(n) {
    let ch = channel()
    spawn bad(ch, n)
    let got = []
    try { for v in ch { got += [v] } } catch e { got += [e] }
    return got
}
for _ in range(30) { assert_eq(collect(3), [0, 1, 2, "실패 3"]) }    // 이미 온 값은 먼저, 에러는 한 번만

fn feed() {
    let ch = channel(1)
    spawn fn() { recv(ch); throw "소비자" }()
    while true { send(ch, 1) }
}
for _ in range(30) { try { feed() } catch e { assert_eq(e, "소비자") } }

// Future를 기다리던 중이면 그 Future는 그대로 남는다
fn waiter() {
    let ch = channel()
    spawn fn() { sleep(1); throw "생산자" }()
    let r = spawn recv(ch)
    let seen = nil
    try { wait(r) } catch e { seen = e }
    send(ch, 42)
    return [seen, wait(r)]
}
for _ in range(50) { assert_eq(waiter(), ["생산자", 42]) }

fn thrown(f) { try { return f() } catch e { return e } }
let shut = channel()
fn dying(why) { spawn fn() { sleep(1); throw why }() }
for _ in range(20) {
    assert_eq(thrown(() => { spawn fn() { throw "s" }(); select([shut, channel()]) }), "s")
    assert_eq(thrown(() => { spawn fn() { throw "t" }(); timeout(60000, () => recv(shut)) }), "t")
    assert_eq(thrown(() => { spawn fn() { throw "p" }(); parallel_map([1, 2], _ => recv(shut)) }), "p")
    assert_eq(thrown(() => { spawn fn() { throw "r" }(); race([() => recv(shut)]) }), "r")
    assert_eq(thrown(() => { parallel { spawn fn() { throw "b" }(); recv(shut) } }), "b")
}

// 결과를 받아 둔 작업의 실패는 끼어들지 않는다
fn held() {
    let ch = channel()
    let f = spawn fn() { throw "보관" }()
    spawn fn() { sleep(5); send(ch, 1) }()
    return [recv(ch), thrown(() => wait(f))]
}
for _ in range(20) { assert_eq(held(), [1, "보관"]) }
print("다 봄")
dying("끝")
"#;
    let (code, out, err, took) = cli("unheld", &[], src);
    assert_eq!((code, out.as_str()), (Some(1), "다 봄\n"), "{err}");
    assert!(err.contains("잡히지 않은 예외: 끝"), "{err}");
    assert!(took < Duration::from_secs(20), "{took:?}");
}

/// 모든 작업이 서로를 기다리면 멈추는 대신 에러 (Phase 75).
#[test]
fn deadlocks_are_errors() {
    let src = r#"
fn kind(f) { try { return f() } catch e { return get(e, "kind", e) } }
print(kind(() => recv(channel())))
print(kind(() => { let c = channel(1); send(c, 1); send(c, 2) }))
print(kind(() => select([channel(), channel()])))
print(kind(() => { let c = channel(); return parallel_map([1, 2], _ => recv(c)) }))
print(kind(() => { let c = channel(); return race([() => recv(c), () => recv(c)]) }))
// 닫는 것을 잊은 일꾼들
print(kind(() => {
    let jobs = channel()
    let workers = []
    for _ in range(3) { workers += [spawn fn() { for j in jobs { print("일", j) } }()] }
    send(jobs, 1)
    for w in workers { wait(w) }
}))
// 받아 둔 작업이 실패한 탓이면 그 에러
print(kind(() => {
    let c = channel(1)
    let reader = spawn fn() { recv(c); return {}.없음 }()
    for i in range(5) { send(c, i) }
    return wait(reader)
}))
// 시한·sleep·취소는 스스로 풀리므로 교착이 아니다
print(kind(() => timeout(30, () => recv(channel()))))
print(kind(() => {
    let c = channel()
    let f = spawn fn() { sleep(30); send(c, "늦은 값") }()
    let v = recv(c)
    wait(f)
    return [v]
}))
// 바쁘게 주고받아도 거짓 경보가 없다
let [a, b] = [channel(), channel(2)]
let echo = spawn fn() { for x in a { send(b, x) } }()
let total = 0
for i in range(5000) { send(a, i); total += recv(b) }
close(a)
wait(echo)
print(total, sum(parallel_map(range(200), x => { let c = channel(); spawn send(c, x); return recv(c) })))
let c = channel()
spawn fn() { for v in c { print(v) } }()
send(c, "끝")
"#;
    let (code, out, err, took) = cli("deadlock", &[], src);
    let want = "deadlock\ndeadlock\ndeadlock\ndeadlock\ndeadlock\n일 1\ndeadlock\nkey\ntimeout\n[늦은 값]\n12497500 19900\n끝\n";
    assert_eq!((code, out.as_str()), (Some(1), want), "{err}");
    assert!(err.contains("교착") && err.contains("close(ch)"), "{err}");
    assert!(took < Duration::from_secs(15), "{took:?}");
}
