//! 웹 (Phase 71): http_serve, HTTP 클라이언트의 연결 재사용·리다이렉트·프록시, 내장 모듈 std/*, 종료 신호.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::time::{Duration, Instant};

fn dir() -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let d = std::env::temp_dir().join(format!("bang_web_{}_{}", std::process::id(), N.fetch_add(1, SeqCst)));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn slashed(p: &std::path::Path) -> String {
    p.to_str().unwrap().replace('\\', "/")
}

fn bang(src: &str) -> Command {
    let f = dir().join("main.bang");
    std::fs::write(&f, src).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_bang"));
    // 바깥 환경의 프록시 설정이 시험에 끼어들지 않게 한다
    for k in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY", "LOG_LEVEL", "LOG_FORMAT"] {
        c.env_remove(k).env_remove(k.to_lowercase());
    }
    c.arg(f);
    c
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).replace("\r\n", "\n")
}

fn ok(src: &str) -> String {
    let o = bang(src).output().unwrap();
    assert!(o.status.success(), "{}\n{}", text(&o.stdout), text(&o.stderr));
    text(&o.stdout)
}

/// 서버 프로그램을 띄우고 주소를 돌려준다. on_listen은 주소를 출력해야 한다.
struct Running(Child, String);

impl Running {
    fn start(cmd: &mut Command) -> Self {
        let mut c = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let (mut line, mut b) = (Vec::new(), [0u8]);
        let out = c.stdout.as_mut().unwrap();
        while out.read(&mut b).unwrap() == 1 && b[0] != b'\n' {
            line.push(b[0]);
        }
        Self(c, text(&line).trim().to_string())
    }

    fn connect(&self) -> TcpStream {
        let s = TcpStream::connect(&self.1).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s
    }

    /// 보낸 뒤 서버가 끊을 때까지 받은 것
    fn raw(&self, wire: &str) -> String {
        let mut s = self.connect();
        s.write_all(wire.as_bytes()).unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        text(&out)
    }

    fn stop(mut self) -> Output {
        let _ = self.0.kill();
        let c =
            std::mem::replace(&mut self.0, Command::new(env!("CARGO_BIN_EXE_bang")).arg("--version").spawn().unwrap());
        c.wait_with_output().unwrap()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn serve(handler: &str, options: &str) -> Running {
    Running::start(&mut bang(&format!(
        "fn handler(req) {{\n{handler}\n}}\nhttp_serve(\"127.0.0.1:0\", handler, {{on_listen: a => print(a), {options}}})"
    )))
}

#[test]
fn handler_results_become_responses() {
    let s = serve(
        r#"
    let p = req.path
    if p == "/str" { return "안녕" }
    if p == "/bytes" { return bytes_from_hex("00ff") }
    if p == "/list" { return [1, "둘"] }
    if p == "/nil" { return nil }
    if p == "/map" { return {status: 201, headers: {"X-A": ["1", "2"]}, body: {a: 1}} }
    if p == "/wrong" { return {a: 1} }
    if p == "/inject" { return {headers: {"X-A": "a\r\nX-B: b"}} }
    if p == "/number" { return 3 }
    return [req.method, p, req.url, req.query, req.headers["x-many"], req.body, len(req.body_bytes)]
"#,
        "",
    );
    let get = |p: &str| s.raw(&format!("GET {p} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"));
    let body = |r: &str| r.split_once("\n\n").unwrap().1.to_string();
    let r = get("/str");
    assert!(r.starts_with("HTTP/1.1 200 OK\nContent-Type: text/plain; charset=utf-8\nDate: "), "{r}");
    assert!(r.contains(" GMT\nContent-Length: 6\nConnection: close\n\n안녕"), "{r}");
    assert!(get("/bytes").contains("Content-Type: application/octet-stream\n"));
    assert_eq!(body(&get("/list")), "[1,\"둘\"]");
    let r = get("/nil");
    assert!(r.starts_with("HTTP/1.1 204 No Content\n") && !r.contains("Content-Length"), "{r}");
    let r = get("/map");
    assert!(r.starts_with("HTTP/1.1 201 Created\nX-A: 1\nX-A: 2\nContent-Type: application/json\n"), "{r}");
    for p in ["/wrong", "/inject", "/number"] {
        let r = get(p);
        assert!(r.starts_with("HTTP/1.1 500 ") && r.ends_with("500 Internal Server Error\n"), "{p}: {r}");
    }
    let r = s.raw(
        "POST /%EA%B0%80+b?q=%20+&q2 HTTP/1.1\r\nX-Many: 1\r\nx-many: 2\r\nConnection: close\r\nContent-Length: 3\r\n\r\n가",
    );
    assert_eq!(body(&r), r#"["POST","/가+b","/%EA%B0%80+b?q=%20+&q2",{"q":"  ","q2":""},"1, 2","가",3]"#);
    // HEAD는 본문 없이 길이만
    let r = s.raw("HEAD /str HTTP/1.1\r\nConnection: close\r\n\r\n");
    assert!(r.contains("Content-Length: 6\n") && r.ends_with("\n\n"), "{r}");
    // 에러의 자세한 내용은 상대가 아니라 stderr에
    let err = text(&s.stop().stderr);
    assert!(err.contains("GET /wrong 처리 중: ") && err.contains("모르는 키 'a'"), "{err}");
}

#[test]
fn malformed_and_oversized_requests_are_answered_and_closed() {
    let s = serve("return len(req.body) + \"\"", "max_body: 1000, read_timeout_ms: 600");
    for (wire, want) in [
        ("nonsense\r\n\r\n".to_string(), "400"),
        ("GET / HTTP/1.1\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n".into(), "400"),
        ("GET / HTTP/2\r\n\r\n".into(), "505"),
        ("POST / HTTP/1.1\r\nContent-Length: 2000\r\n\r\n".into(), "413"),
        (format!("GET / HTTP/1.1\r\nA: {}\r\n\r\n", "a".repeat(70_000)), "431"),
        // 머리를 다 보내지 않고 멈춤
        ("GET / HTTP/1.1\r\nHost:".into(), "408"),
    ] {
        let r = s.raw(&wire);
        assert!(r.starts_with(&format!("HTTP/1.1 {want} ")), "{:?} → {r}", &wire[..wire.len().min(60)]);
    }
}

#[test]
fn slow_and_idle_connections_do_not_block_others() {
    let s = serve("if req.path == \"/slow\" { sleep(400) }\n return req.path", "");
    // 놀고 있거나 요청을 다 보내지 않은 연결 300개
    let _idle: Vec<TcpStream> = (0..300)
        .map(|i| {
            let mut c = s.connect();
            if i % 2 == 0 {
                c.write_all(b"GET / HT").unwrap();
            }
            c
        })
        .collect();
    let t = Instant::now();
    let slow: Vec<_> = (0..40)
        .map(|_| {
            let mut c = s.connect();
            c.write_all(b"GET /slow HTTP/1.1\r\nConnection: close\r\n\r\n").unwrap();
            c
        })
        .collect();
    assert!(s.raw("GET /fast HTTP/1.1\r\nConnection: close\r\n\r\n").ends_with("/fast"));
    for mut c in slow {
        let mut out = String::new();
        c.read_to_string(&mut out).unwrap();
        assert!(out.ends_with("/slow"));
    }
    // 하나씩 처리하면 16초
    assert!(t.elapsed() < Duration::from_secs(6), "{:?}", t.elapsed());
}

#[test]
fn pipelined_requests_and_expect_continue() {
    let s = serve("return req.path + req.body", "");
    let r = s.raw("GET /1 HTTP/1.1\r\n\r\nPOST /2 HTTP/1.1\r\nContent-Length: 1\r\n\r\nxGET /3 HTTP/1.1\r\nConnection: close\r\n\r\n");
    let order: Vec<_> = ["/1", "/2x", "/3"].iter().map(|p| r.find(p).unwrap()).collect();
    assert!(order.is_sorted() && r.matches("HTTP/1.1 200").count() == 3, "{r}");

    let mut c = s.connect();
    c.write_all(b"PUT /up HTTP/1.1\r\nExpect: 100-continue\r\nConnection: close\r\nContent-Length: 2\r\n\r\n").unwrap();
    let mut first = [0u8; 25];
    c.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"HTTP/1.1 100 Continue\r\n\r\n");
    c.write_all(b"ok").unwrap();
    let mut rest = String::new();
    c.read_to_string(&mut rest).unwrap();
    assert!(rest.ends_with("/upok"), "{rest}");
}

#[test]
fn requests_are_isolated_and_limits_apply() {
    let src = r#"
let n = 0
fn handler(req) {
    if req.path == "/hang" { sleep(10000) }
    n += 1
    return str(n)
}
http_serve("127.0.0.1:0", handler, {on_listen: a => print(a), timeout_ms: 200, concurrency: 2})
"#;
    let s = Running::start(&mut bang(src));
    // 요청마다 모듈 상태가 새로 복사된다 (작업 사이에 공유되는 변수는 없다)
    for _ in 0..3 {
        assert!(s.raw("GET / HTTP/1.1\r\nConnection: close\r\n\r\n").ends_with("\n1"));
    }
    let t = Instant::now();
    assert!(s.raw("GET /hang HTTP/1.1\r\nConnection: close\r\n\r\n").starts_with("HTTP/1.1 503 "));
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[test]
fn streaming_bodies_arrive_as_they_are_sent() {
    let s = serve(
        r#"
    if req.path == "/fail" { return {body: fn(out) { send(out, "a")
        throw "중간에 실패" }} }
    return {headers: {"Content-Type": "text/plain"}, body: fn(out) {
        send(out, "하나")
        spawn send(out, bytes_from_str("둘"))
        sleep(500)
        send(out, "")
        send(out, "셋")
    }}
"#,
        "",
    );
    let mut c = s.connect();
    let t = Instant::now();
    c.write_all(b"GET / HTTP/1.1\r\nConnection: close\r\n\r\n").unwrap();
    let mut buf = [0u8; 4096];
    let mut got = Vec::new();
    while !text(&got).contains("하나") {
        let n = c.read(&mut buf).unwrap();
        assert!(n > 0);
        got.extend_from_slice(&buf[..n]);
    }
    assert!(t.elapsed() < Duration::from_millis(450), "{:?}", t.elapsed());
    c.read_to_end(&mut got).unwrap();
    let r = text(&got);
    assert!(r.contains("Transfer-Encoding: chunked\n") && r.ends_with("\n6\n하나\n3\n둘\n3\n셋\n0\n\n"), "{r}");
    // 중간에 실패하면 끝 표시 없이 끊어 상대가 알 수 있다. HTTP/1.0에는 chunked를 쓰지 않는다
    assert!(s.raw("GET /fail HTTP/1.1\r\n\r\n").ends_with("\n1\na\n"));
    let old = s.raw("GET / HTTP/1.0\r\n\r\n");
    assert!(!old.contains("chunked") && old.ends_with("\n\n하나둘셋"), "{old}");
}

const APP: &str = r#"
let http = import("std/http")
type New = {name: str, age?: int}
let app = http.router({
    "GET /": req => "첫 화면",
    "GET /users/{id}": fn(req) {
        if req.params.id == "0" { throw http.error(404, "없는 사용자") }
        return http.json({id: req.params.id})
    },
    "GET /users/me": req => {body: {me: true}},
    "POST /users": req => http.json(http.body(req, New), 201),
    "GET /files/{path...}": http.files(ROOT),
    "GET /sse": req => http.sse(fn(emit) {
        emit({n: 1}, "tick")
        emit("두\n줄")
    }),
    "GET /go": req => http.redirect("/users/7"),
    "GET /loop": req => http.redirect("/loop"),
    "POST /go": req => http.redirect("/echo"),
    "POST /keep": req => http.redirect("/echo", 307),
    "* /echo": req => [req.method, req.body, get(req.headers, "authorization")],
    "GET /cookies": req => {headers: {"Set-Cookie": [http.cookie("a", "1", 60), "b=2"]}, body: http.cookies(req)},
    ...http.prefix("/api", {"GET /": req => "api", "GET /x": req => "api x"})
})
"#;

fn app(rest: &str) -> String {
    let root = dir();
    std::fs::write(root.join("index.html"), "<h1>hi</h1>").unwrap();
    std::fs::write(root.join("a.css"), "body{}").unwrap();
    std::fs::write(root.join(".env"), "secret").unwrap();
    let src = APP.replace("ROOT", &format!("\"{}\"", slashed(&root)));
    ok(&format!("{src}\nhttp.with_server(http.cors(app), fn(base) {{\n{rest}\n}})"))
}

#[test]
fn router_and_helpers() {
    let out = app(r#"
    fn show(method, path, body = nil) {
        let r = http_request(method, base + path, body)
        print(r.status, r.body, get(r.headers, "allow", "-"))
    }
    show("GET", "/")
    show("GET", "/users/7")
    show("GET", "/users/a%2Fb")
    show("GET", "/users/me")
    show("GET", "/users/0")
    show("GET", "/users/")
    show("GET", "/users/%zz")
    show("POST", "/users", {name: "김"})
    show("POST", "/users", {age: 1})
    show("POST", "/users", "{")
    show("DELETE", "/users/1")
    show("HEAD", "/users/1")
    show("OPTIONS", "/users/1")
    show("GET", "/files/")
    show("GET", "/files/.env")
    show("GET", "/files/..%2Fx")
    show("GET", "/api")
    show("GET", "/api/x")
    show("GET", "/sse")
    print(http_get(base + "/cookies", {Cookie: "x=1; y=a=b"}).headers["set-cookie"])
    print(http_get(base + "/cookies", {Cookie: "x=1; y=a=b"}).body)
    print(http_get(base + "/").headers["access-control-allow-origin"])
"#);
    assert_eq!(
        out,
        r#"200 첫 화면 -
200 {"id":"7"} -
200 {"id":"a/b"} -
200 {"me":true} -
404 {"error":"없는 사용자"} -
404 {"error":"없는 경로"} -
400 {"error":"주소의 % 표기가 잘못됨"} -
201 {"name":"김"} -
400 {"error":"타입 불일치: 필드 'name'(str) 없음 (New)"} -
400 {"error":"json_parse: 객체 키는 문자열 (1번째 줄 2번째 글자)"} -
405 {"error":"허용하지 않는 메서드"} GET
200  -
204  GET
200 <h1>hi</h1> -
404 {"error":"없는 파일"} -
404 {"error":"없는 파일"} -
200 api -
200 api x -
200 event: tick
data: {"n":1}

data: 두
data: 줄

 -
a=1; Path=/; SameSite=Lax; Max-Age=60; HttpOnly; Secure
b=2
{"x":"1","y":"a=b"}
*
"#
    );
}

#[test]
fn files_support_caching_and_ranges() {
    let out = app(r#"
    let url = base + "/files/a.css"
    let r = http_get(url)
    print(r.headers["content-type"], r.headers["accept-ranges"])
    let same = http_get(url, {"If-None-Match": r.headers.etag})
    print(same.status, len(same.body))
    for range in ["bytes=1-3", "bytes=-2", "bytes=100-", "bytes=0-1,3-4"] {
        let p = http_get(url, {Range: range})
        print(p.status, p.body, get(p.headers, "content-range"))
    }
    let to = path_join(temp_dir(), "saved.css")
    print(http_get(url, nil, {save_to: to}).body, read_file(to))
    print(http_get(url, nil, {bytes: true}).body)
"#);
    assert_eq!(
        out,
        "text/css; charset=utf-8 bytes\n304 0\n206 ody bytes 1-3/6\n206 {} bytes 4-5/6\n416  bytes */6\n200 body{} nil\n\
         nil body{}\n<bytes 6: 626f64797b7d>\n"
    );
}

#[test]
fn client_follows_redirects_safely() {
    let out = app(r#"
    let r = http_get(base + "/go")
    print(r.status, r.body, r.url == base + "/users/7")
    print(http_get(base + "/go", nil, {redirects: 0}).status)
    // POST는 302에서 GET이 되고, 307에서는 그대로다
    print(http_post(base + "/go", "x").body)
    print(http_post(base + "/keep", "x").body)
    try { http_get(base + "/loop") } catch e { print(e.kind, contains(e.message, "리다이렉트가 너무 많음 (10번)")) }
    // 다른 서버로 넘어갈 때 인증 정보는 보내지 않는다
    let away = fn(_req) { return http.redirect(base + "/echo", 307) }
    let auth = {Authorization: "secret"}
    print(http_get(base + "/echo", auth).body)
    print(http.with_server(away, other => http_get(other, auth).body))
"#);
    assert_eq!(
        out,
        "200 {\"id\":\"7\"} true\n302\n[\"GET\",\"\",null]\n[\"POST\",\"x\",null]\nio true\n\
         [\"GET\",\"\",\"secret\"]\n[\"GET\",\"\",null]\n"
    );
}

/// 받은 연결마다 요청을 읽고 f가 만든 답을 보낸다. 연결 수를 센다.
fn raw_server(reply: &'static str, per_conn: usize) -> (u16, std::sync::Arc<AtomicU32>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let count = std::sync::Arc::new(AtomicU32::new(0));
    let seen = count.clone();
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            seen.fetch_add(1, SeqCst);
            std::thread::spawn(move || {
                let mut c = c;
                let mut buf = [0u8; 4096];
                for _ in 0..per_conn {
                    match c.read(&mut buf) {
                        Ok(n) if n > 0 => drop(c.write_all(reply.as_bytes())),
                        _ => return,
                    }
                }
            });
        }
    });
    (port, count)
}

#[test]
fn connections_are_reused_only_when_safe() {
    let run = |reply, per_conn, call: &str| {
        let (port, count) = raw_server(reply, per_conn);
        let src = format!("for i in range(6) {{ print({}.body) }}", call.replace("PORT", &port.to_string()));
        assert_eq!(ok(&src), "ok\n".repeat(6));
        count.load(SeqCst)
    };
    let quiet = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
    let explicit = "HTTP/1.1 200 OK\r\nConnection: keep-alive\r\nContent-Length: 2\r\n\r\nok";
    let get = "http_get(\"http://127.0.0.1:PORT/\")";
    let post = "http_post(\"http://127.0.0.1:PORT/\", \"\")";
    assert_eq!(run(quiet, 100, get), 1);
    assert_eq!(run(explicit, 100, post), 1);
    // 이어 쓰겠다고 밝히지 않은 서버에는 POST마다 새 연결을 쓴다 (끊긴 연결에 보내 두 번 처리되는 일을 막는다)
    assert_eq!(run(quiet, 1, post), 6);
    // 응답한 뒤 말없이 끊어도 GET은 새 연결로 다시 한다
    assert_eq!(run(quiet, 1, get), 6);
}

#[test]
fn proxies_from_the_environment() {
    // 프록시는 전체 주소를 받는다
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let t = std::thread::spawn(move || {
        let mut heads = Vec::new();
        for reply in ["HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 2\r\n\r\nok", "HTTP/1.1 403 No\r\n\r\n"]
        {
            let (mut c, _) = l.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = c.read(&mut buf).unwrap();
            heads.push(text(&buf[..n]));
            c.write_all(reply.as_bytes()).unwrap();
        }
        heads
    });
    let src = r#"
print(http_get("http://bang.test/a?b").body)
try { http_get("https://bang.test/") } catch e { print(e.kind, e.message) }
try { http_get("http://127.0.0.1:1/") } catch e { print(e.kind) }
"#;
    let proxy = format!("http://me:pw@127.0.0.1:{port}");
    let o = bang(src).env("http_proxy", &proxy).env("HTTPS_PROXY", &proxy).output().unwrap();
    let heads = t.join().unwrap();
    assert!(heads[0]
        .starts_with("GET http://bang.test/a?b HTTP/1.1\nProxy-Authorization: Basic bWU6cHc=\nHost: bang.test\n"));
    assert!(heads[1].starts_with("CONNECT bang.test:443 HTTP/1.1\nHost: bang.test:443\nProxy-Authorization: Basic "));
    let out = text(&o.stdout);
    assert!(out.starts_with("ok\nio http_get('https://bang.test/'): 프록시가 bang.test:443 연결을 거절함"), "{out}");
    // 이 컴퓨터로 가는 요청은 프록시를 거치지 않는다
    assert!(out.ends_with("\nio\n"), "{out}");
}

#[test]
fn permissions_cover_servers_redirects_and_files() {
    let secret = dir().join("secret.txt");
    std::fs::write(&secret, "비밀").unwrap();
    let (far, _) = raw_server("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 2\r\n\r\nok", 1);
    let src = format!(
        r#"
let http = import("std/http")
fn handler(req) {{
    if req.path == "/file" {{ return {{file: "{secret}"}} }}
    return http.redirect("http://localhost:{far}/")
}}
http.with_server(handler, fn(base) {{
    print(http_get(base + "/file").status)
    try {{ http_get(base) }} catch e {{ print(e.kind) }}
    try {{ http_get(base + "/file", nil, {{redirects: 0, save_to: "{secret}"}}) }} catch e {{ print(e.kind) }}
}})
try {{ http_serve("0.0.0.0:0", handler) }} catch e {{ print(e.kind) }}
"#,
        secret = slashed(&secret)
    );
    let file = bang(&src).get_args().next().unwrap().to_owned();
    let mut c = Command::new(env!("CARGO_BIN_EXE_bang"));
    let o = c.args(["run", "--sandbox", "--allow-net=127.0.0.1"]).arg(file).output().unwrap();
    assert_eq!(text(&o.stdout), "500\npermission\npermission\n", "{}", text(&o.stderr));
    assert!(text(&o.stderr).contains("GET /file 처리 중: ") && text(&o.stderr).contains("--allow-read"));
}

#[test]
fn cancelling_a_server_lets_running_requests_finish() {
    let out = ok(r#"
let ready = channel()
let server = spawn http_serve("127.0.0.1:0", fn(_req) {
    sleep(300)
    return "끝까지"
}, {on_listen: a => send(ready, a)})
let addr = recv(ready)
let r = spawn http_get("http://" + addr)
sleep(100)
let start = now_ms()
cancel(server)
print(r.body)
try { wait(server) } catch e { print(e.kind) }
print(now_ms() - start < 3000)
try { http_get("http://" + addr) } catch e { print(e.kind) }
"#);
    assert_eq!(out, "끝까지\ncancelled\ntrue\nio\n");
}

#[test]
fn http_client_retry_helper() {
    let out = ok(r#"
let http = import("std/http")
let tries = 0
print(http.retry(fn() {
    tries += 1
    if tries == 1 { throw {kind: "io", message: "끊김"} }
    return {status: if tries == 2 { 503 } else { 200 }, headers: {"retry-after": "0"}}
}, 4, 1).status, tries)
try { http.retry(fn() { throw "그대로" }) } catch e { print(e) }
print(http.retry(() => ({status: 500, headers: {}}), 2, 1).status)
"#);
    assert_eq!(out, "200 3\n그대로\n500\n");
}

#[cfg(feature = "sqlite")]
#[test]
fn todo_example_works() {
    // 명령줄 실행 부분만 시험용 호출로 바꾼다
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/web_api.bang")).unwrap();
    let src = src.replace("cli.run(main)", "");
    let out = ok(&format!(
        "{src}{}",
        r#"
http.with_server(make_app(db_open(":memory:")), fn(base) {
    let url = base + "/todos"
    print(range(20).parallel_map(i => http_post(url, {title: f"일 {i}"}).status).unique())
    print(http_post(url, {title: 3}).body)
    print(http_get(url + "?q=" + url_encode("일 7")).body.len() > 10, len(json_parse(http_get(url).body)))
    print(http_request("DELETE", url + "/1").status, http_get(url + "/1").body, http_get(url + "/2").status)
})
"#
    ));
    assert_eq!(
        out,
        "[201]\n{\"error\":\"타입 불일치: str 기대, Int 받음 (NewTodo.title)\"}\ntrue 20\n204 {\"error\":\"1번 할 일이 없음\"} 200\n"
    );
}

const TOOL: &str = r#"
let cli = import("std/cli")
// 파일을 합친다.
fn merge_files(
    left: str, // 왼쪽 파일
    count: int,
    mode: "fast" | "slow" = "fast", // 방식
    dry_run = false,
    tags: list[str] = [],
) {
    return [left, count, mode, dry_run, tags]
}
// 더한다
fn total(first: int, ...more: list[int]) { return first + sum(more) }
"#;

#[test]
fn functions_become_command_line_tools() {
    let run = |main: &str, args: &[&str]| {
        let o = bang(&format!("{TOOL}\n{main}")).args(args).output().unwrap();
        (o.status.code().unwrap(), text(&o.stdout), text(&o.stderr))
    };
    let one = |args: &[&str]| run("cli.run(merge_files)", args);
    let flat = |s: String| s.split_whitespace().collect::<String>();
    assert_eq!(flat(one(&["a", "-3"]).1), r#"["a",-3,"fast",false,[]]"#);
    let r = one(&["--mode=slow", "a", "--dry-run", "--tags", "x", "3", "--tags=y"]);
    assert_eq!(flat(r.1), r#"["a",3,"slow",true,["x","y"]]"#);
    assert_eq!(flat(one(&["--no-dry-run", "--", "--a", "3"]).1), r#"["--a",3,"fast",false,[]]"#);
    let (code, out, _) = one(&["--help"]);
    let want = "파일을 합친다.\n\n사용법: main.bang [옵션] <left> <count>\n\n인자:\n  left   왼쪽 파일\n  count\n\n\
                옵션:\n  --mode <fast|slow>  방식 (기본값: fast)\n  --dry-run\n  --tags <값>\n  --help              이 도움말\n";
    assert_eq!((code, &*out), (0, want));
    for (args, why) in [
        (&["a"][..], "'count'이 필요함"),
        (&["a", "b"], "count: 정수여야 함, 'b' 발견"),
        (&["a", "1", "--mode", "x"], "--mode: fast, slow 중 하나여야 함, 'x' 발견"),
        (&["a", "1", "2"], "남는 인자: 2"),
        (&["a", "1", "--x"], "모르는 옵션: --x"),
        (&["a", "1", "--mode"], "--mode에 값이 필요함"),
    ] {
        let (code, out, err) = one(args);
        assert_eq!((code, &*out, err.lines().next().unwrap()), (2, "", why));
    }
    let many = |args: &[&str]| run("cli.run({\"merge-files\": merge_files, total: total})", args);
    assert_eq!(many(&["total", "1", "2", "3"]).1, "6\n");
    assert!(many(&["--help"]).1.contains("\n  merge-files  파일을 합친다.\n  total        더한다\n"));
    assert!(many(&["totl"]).2.starts_with("모르는 명령: totl\n"));
    // 함수 안의 에러는 사용법 에러가 아니다
    let (code, _, err) = run("cli.run(fn() { return 1 / 0 })", &[]);
    assert!(code == 1 && err.contains("0으로 나눌 수 없음"), "{code} {err}");
}

#[test]
fn log_lines() {
    let src = r#"
let log = import("std/log")
log.debug("안 보임")
log.info("시작", {port: 80, name: "a b"})
log.with({id: 1}).error("실패", {why: fn() {}})
"#;
    let err = |k: &str, v: &str| text(&bang(src).env(k, v).output().unwrap().stderr);
    let plain = err("LOG_FORMAT", "text");
    let lines: Vec<&str> = plain.lines().map(|l| &l[24..]).collect();
    assert_eq!(lines, ["INFO  시작 port=80 name=\"a b\"", "ERROR 실패 id=1 why=\"<fn>\""]);
    let json = err("LOG_FORMAT", "json");
    assert!(
        json.starts_with("{\"time\":\"20") && json.contains("Z\",\"level\":\"info\",\"message\":\"시작\",\"port\":80,")
    );
    assert_eq!(err("LOG_LEVEL", "error").lines().count(), 1);
}

#[test]
fn embedded_modules_in_errors_and_sandbox() {
    let o = bang("import(\"std/http\").router({\"GET x\": fn(r) { return r }})").output().unwrap();
    let err = text(&o.stderr);
    // 내장 모듈의 소스 줄도 보여 준다
    assert!(err.contains("[std/http ") && err.contains("throw {kind: \"argument\""), "{err}");
    let o = bang("import(\"std/nope\")").output().unwrap();
    assert!(text(&o.stderr)
        .contains("표준 모듈이 없음: 'std/nope' (가능: std/claude, std/cli, std/http, std/log, std/mcp, std/tool)"));
}

/// 화살표 뒤의 `{`는 블록일 수 없는 모양이면 맵이다.
#[test]
fn arrows_can_return_map_literals() {
    let out = ok(r#"
let f = x => {id: x, "k": 1}
let g = x => {...x, b: 2}
let h = x => {
    a: x
}
let block = x => { return x }
let empty = () => {}
print(f(1), g({a: 1}), h(3), block(4), empty())
print(match 1 { 1 => {v: 1}, _ => nil })
"#);
    assert_eq!(out, "{id: 1, k: 1} {a: 1, b: 2} {a: 3} 4 nil\n{v: 1}\n");
}

#[test]
fn rest_parameters_by_name() {
    let out = ok(r#"
fn f(a, b = 2, ...more) { return [a, b, more] }
print(f(1, more = [3, 4]), f(...{a: 1, b: 5, more: []}), fn_info(f).rest)
let g = [f][0]
try { g(1, 2, 3, more = [4]) } catch e { print(e.message) }
try { g(1, more = 4) } catch e { print(e.kind) }
print(get([1, 2], -1), get([1, 2], 5), get([1, 2], 5, 0))
"#);
    assert_eq!(out, "[1, 2, [3, 4]] [1, 5, []] more\nf(): 매개변수 'more'에 값이 두 번 전달됨\ntype\n2 nil 0\n");
}

#[cfg(unix)]
mod signals {
    use super::*;

    fn signal(c: &Child, name: &str) {
        assert!(Command::new("kill").args([name, &c.id().to_string()]).status().unwrap().success());
    }

    #[test]
    fn terminate_stops_a_server_gracefully() {
        let mut s = Running::start(&mut bang(
            r#"
try {
    http_serve("127.0.0.1:0", fn(_req) {
        sleep(400)
        return "끝까지"
    }, {on_listen: a => print(a)})
} finally { print("정리") }
"#,
        ));
        let mut c = s.connect();
        c.write_all(b"GET / HTTP/1.1\r\nConnection: close\r\n\r\n").unwrap();
        std::thread::sleep(Duration::from_millis(150));
        signal(&s.0, "-TERM");
        let mut out = String::new();
        c.read_to_string(&mut out).unwrap();
        assert!(out.ends_with("끝까지"), "{out}");
        assert_eq!(s.0.wait().unwrap().code(), Some(143));
        let mut rest = String::new();
        s.0.stdout.take().unwrap().read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "정리\n");
    }

    #[test]
    fn interrupt_runs_finally_and_wakes_input() {
        for wait in ["input()", "sleep(20000)", "spawn sleep(20000); recv(channel())", "while true { }"] {
            let src = format!("print(\"ready\")\ntry {{ {wait} }} finally {{ print(\"정리\") }}");
            let mut cmd = bang(&src);
            let mut s = Running::start(cmd.stdin(Stdio::piped()));
            std::thread::sleep(Duration::from_millis(100));
            let t = Instant::now();
            signal(&s.0, "-INT");
            // wait()는 stdin을 닫는다 — 입력이 끝난 것과 신호를 구별하려고 따로 쥐고 있는다
            let _stdin = s.0.stdin.take();
            assert_eq!(s.0.wait().unwrap().code(), Some(130), "{wait}");
            assert!(t.elapsed() < Duration::from_secs(5), "{wait}");
            let mut rest = String::new();
            s.0.stdout.take().unwrap().read_to_string(&mut rest).unwrap();
            assert_eq!(rest, "정리\n", "{wait}");
        }
    }
}

#[test]
fn queries_and_forms_become_typed_values() {
    let out = ok(r#"let http = import("std/http")
type Search = {q?: str, page?: int, tag?: list[str], exact: bool, min: float?}
type Upload = {title: str, n: int?, tags: list[int], photo: {name: str, type: str, data: bytes}}
let app = http.router({
    "GET /s": req => http.json(http.query(req, Search)),
    "POST /f": req => http.json(http.form(req)),
    "POST /up": fn(req) {
        let {title, n, tags, photo} = http.form(req, Upload)
        return http.json([title, n, tags, photo.name, photo.type, photo.data.bytes_to_hex()])
    },
})
let B = "--XX\r\nContent-Disposition: form-data; name="
let CLOSE = "\r\n--XX--\r\n"
let MULTI = {"Content-Type": "multipart/form-data; boundary=\"XX\""}
fn item(name, value) { return f"{B}\"{name}\"\r\n\r\n{value}\r\n" }
http.with_server(app, fn(url) {
    fn show(r) { print(r.status, r.body) }
    show(http_get(url + "/s?q=a%20b+c&page=2&tag=x&tag=y&exact=on&min=1.5"))
    show(http_get(url + "/s"))
    show(http_get(url + "/s?page=two"))
    show(http_get(url + "/s?pages=2"))
    show(http_post(url + "/f", "a=1&b=%ED%95%9C+%2B&a=3&c", {"Content-Type": "application/x-www-form-urlencoded"}))
    show(http_post(url + "/f", ""))
    let photo = f"{B}\"photo\"; filename=\"가.png\"\r\nContent-Type: image/png\r\n\r\n"
    let head = item("title", "제목") + item("n", "") + item("tags", "1") + item("tags", "2") + photo
    show(http_post(url + "/up", bytes_from_str(head) + bytes_from_hex("00ff0d0a10") + bytes_from_str(CLOSE), MULTI))
    show(http_post(url + "/up", item("title", "제목") + "--XX--", MULTI))
    show(http_post(url + "/f", B + "\"a\"" + CLOSE, MULTI))
    show(http_post(url + "/f", "zz", MULTI))
})"#);
    let want = r#"200 {"q":"a b c","page":2,"tag":["x","y"],"exact":true,"min":1.5}
200 {"exact":false,"min":null}
400 {"error":"page: 수가 아님 (two)"}
200 {"exact":false,"min":null}
200 {"a":"3","b":"한 +","c":""}
200 {}
200 ["제목",null,[1,2],"가.png","image/png","00ff0d0a10"]
400 {"error":"타입 불일치: 필드 'photo'({name: str, type: str, data: bytes}) 없음 (Upload)"}
400 {"error":"multipart 본문을 읽을 수 없음"}
200 {}
"#;
    assert_eq!(out, want);
}

#[test]
fn signed_values() {
    let out = ok(r#"let http = import("std/http")
let KEY = "비밀".repeat(8)
let t = http.sign({user: 7}, KEY, max_age = 60)
print(http.unsign(t, KEY), http.unsign(t, KEY + "x"), http.unsign(nil, KEY), http.unsign("", KEY), http.unsign("a.b.c", KEY))
print(http.unsign(t[1:], KEY), http.unsign(t + "A", KEY), http.unsign(http.sign(1, KEY, max_age = 0), KEY))
print(http.unsign(http.sign("가;\"", KEY), KEY), http.cookie("s", t).starts_with("s="))
try { http.sign(1, "짧다") } catch e { print(e.kind) }"#);
    assert_eq!(out, "{user: 7} nil nil nil nil\nnil nil nil\n가;\" true\nargument\n");
}

#[test]
fn tools_can_stop_with_a_message() {
    let src = "let cli = import(\"std/cli\")\nfn go(code = 1) { cli.fail(\"안 됩니다\", code) }\ncli.run(go)";
    for (args, code) in [(&[][..], 1), (&["--code", "3"], 3)] {
        let o = bang(src).args(args).output().unwrap();
        assert_eq!((o.status.code(), &*text(&o.stdout), &*text(&o.stderr)), (Some(code), "", "오류: 안 됩니다\n"));
    }
}

/// 여러 파일로 된 예제 프로젝트: 검사, 자체 테스트, 명령줄에서 쓰기
#[test]
#[cfg(feature = "sqlite")]
fn links_project_works() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/links");
    let run = |args: &[&str]| {
        let work = dir();
        let o = Command::new(env!("CARGO_BIN_EXE_bang")).args(args).current_dir(work).output().unwrap();
        (o.status.code().unwrap(), text(&o.stdout), text(&o.stderr))
    };
    let (code, out, err) = run(&["check", root]);
    assert_eq!((code, &*err), (0, ""), "{out}");
    let (code, out, _) = run(&["test", root]);
    assert!(code == 0 && out.contains("9개 통과, 0개 실패"), "{out}");
    let main = &format!("{root}/main.bang");
    let db = dir().join("links.db");
    let run = |args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_bang")).arg(main).args(args).env("LINKS_DB", &db).output().unwrap();
        (o.status.code().unwrap(), text(&o.stdout), text(&o.stderr))
    };
    assert_eq!(run(&["add", "https://a.example/", "--tag", "읽기"]).1, "1번으로 저장: a.example\n");
    assert_eq!(run(&["list", "--tag", "읽기"]).1, "   1  a.example  https://a.example/  #읽기\n");
    let (code, _, err) = run(&["add", "ftp://x"]);
    assert_eq!((code, &*err), (1, "오류: http 주소가 아닙니다: ftp://x\n"));
}
