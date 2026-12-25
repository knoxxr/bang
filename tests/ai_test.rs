//! std/claude·std/mcp·std/tool — 가짜 Messages API와 bang 자신을 MCP 서버로 써서 시험한다 (Phase 72).

use std::io::Write;
use std::process::{Command, Stdio};

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).replace("\r\n", "\n")
}

/// 소스를 실행하고 stdout을 돌려준다. 실패하면 stderr와 함께 패닉.
fn ok(src: &str) -> String {
    let mut c = Command::new(env!("CARGO_BIN_EXE_bang"))
        .arg("-")
        .env("ANTHROPIC_API_KEY", "test-key")
        .env_remove("ANTHROPIC_AUTH_TOKEN")
        .env_remove("ANTHROPIC_BASE_URL")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(src.as_bytes()).unwrap();
    let o = c.wait_with_output().unwrap();
    assert!(o.status.success(), "stdout: {}\nstderr: {}", text(&o.stdout), text(&o.stderr));
    text(&o.stdout)
}

/// 가짜 API: `replies`를 차례로 돌려주고, 받은 요청(본문 + 몇몇 헤더)을 `seen`에 넣는다.
/// 답은 메시지 맵(SSE로 쪼개 보냄), {status, body, headers}, 또는 {cut: 메시지}(끝나기 전에 끊음).
const MOCK: &str = r#"
let claude = import("std/claude")
let http = import("std/http")

fn msg(content, stop = "end_turn", more = {}) {
    let blocks = if type(content) == "Str" { [{type: "text", text: content}] } else { content }
    return {id: "m", type: "message", role: "assistant", model: "claude-opus-5-6", content: blocks, stop_reason: stop,
        usage: {input_tokens: 10, output_tokens: 5}, ...more}
}
fn call(id, name, input) { return {type: "tool_use", id: id, name: name, input: input} }

fn stream(m, cut) {
    return {headers: {"Content-Type": "text/event-stream"}, body: fn(out) {
        fn emit(ev) { send(out, f"event: {ev.type}\ndata: {json_stringify(ev)}\n\n") }
        emit({type: "message_start", message: {...m, content: [], stop_reason: nil, usage: {input_tokens: 10, output_tokens: 1}}})
        emit({type: "ping"})
        for i, b in enumerate(m.content) {
            if b.type == "text" {
                emit({type: "content_block_start", index: i, content_block: {type: "text", text: ""}})
                for part in [b.text[:3], b.text[3:]] {
                    emit({type: "content_block_delta", index: i, delta: {type: "text_delta", text: part}})
                }
            } else if b.type == "tool_use" {
                emit({type: "content_block_start", index: i, content_block: {...b, input: {}}})
                let s = json_stringify(b.input)
                for part in [s[:4], s[4:]] {
                    emit({type: "content_block_delta", index: i, delta: {type: "input_json_delta", partial_json: part}})
                }
            } else if b.type == "thinking" {
                emit({type: "content_block_start", index: i, content_block: {type: "thinking", thinking: "", signature: ""}})
                emit({type: "content_block_delta", index: i, delta: {type: "thinking_delta", thinking: b.thinking}})
                emit({type: "content_block_delta", index: i, delta: {type: "signature_delta", signature: b.signature}})
            } else {
                emit({type: "content_block_start", index: i, content_block: b})
            }
            emit({type: "content_block_stop", index: i})
        }
        if cut == "error" { emit({type: "error", error: {type: "overloaded_error", message: "붐빔"}}) }
        if cut != nil { return nil }
        let d = {stop_reason: m.stop_reason}
        for k in ["stop_details", "container"] { if has(m, k) { d[k] = m[k] } }
        emit({type: "message_delta", delta: d, usage: {output_tokens: 5}})
        emit({type: "message_stop"})
    }}
}

// 답을 차례로 주는 서버에서 use(옵션, 받은 요청들을 꺼내는 함수)를 부른다
fn with_api(replies, use) {
    let queue = channel()
    let seen = channel()
    for r in replies { send(queue, r) }
    let app = http.router({"POST /v1/messages": fn(req) {
        send(seen, {body: json_parse(req.body), headers: req.headers})
        let r = recv(queue)
        if has(r, "status") { return {status: r.status, headers: get(r, "headers", {}), body: json_stringify(r.body)} }
        if has(r, "cut") { return stream(r.cut, r.how) }
        return stream(r, nil)
    }})
    http.with_server(app, fn(base) {
        use({base_url: base}, fn() {
            return recv(seen)
        })
    })
}
"#;

fn api(src: &str) -> String {
    ok(&format!("{MOCK}\n{src}"))
}

#[test]
fn ask_returns_text_and_sends_a_well_formed_request() {
    let out = api(r#"
with_api([msg([{type: "thinking", thinking: "", signature: "s"}, {type: "text", text: "안녕하세요"}])], fn(o, seen) {
    print(claude.ask("인사해 줘", {...o, system: "짧게"}))
    let r = seen()
    print(omit(r.body, "messages"))
    print(r.body.messages)
    print(r.headers["x-api-key"], r.headers["anthropic-version"], r.headers["anthropic-beta"])
})
"#);
    assert_eq!(
        out,
        "안녕하세요\n\
         {model: claude-opus-5-6, max_tokens: 64000, system: 짧게, output_config: {effort: medium}, fallbacks: default, stream: true}\n\
         [{role: user, content: 인사해 줘}]\n\
         test-key 2026-10-21 server-side-fallback-2026-07-01\n"
    );
}

#[test]
fn other_models_get_only_what_was_asked() {
    let out = api(r#"
with_api([msg("네")], fn(o, seen) {
    print(claude.ask("?", {...o, model: "claude-haiku-5-5", on_text: s => push_part(s), body: {top_k: 5}}))
    let r = seen()
    print(omit(r.body, "messages"), has(r.headers, "anthropic-beta"))
})
fn push_part(s) { if s != "" { print("조각", s) } }
try { claude.ask("?", {modle: "x"}) } catch e { print(e.kind, e.message) }
"#);
    assert_eq!(
        out,
        "조각 네\n네\n{model: claude-haiku-5-5, max_tokens: 64000, top_k: 5, stream: true} false\n\
         argument run(): 'modle'라는 매개변수가 없음 — 'model'을(를) 쓰려던 것 아닌가요?\n"
    );
}

#[test]
fn structured_output_is_validated() {
    let out = api(r#"
type Person = {
    name: str, // 이름
    age?: int,
    tags: list[{key: str, value: str}],
}
type Names = list[str]
type Tree = {kids: list[Tree]}
type Loose = {m: map[str, int]}
let one = "{\"name\": \"홍길동\", \"age\": 30, \"tags\": []}"
with_api([msg(one), msg("{\"value\": [\"a\", \"b\"]}"), msg("{\"name\": 3}")], fn(o, seen) {
    let p = claude.ask("?", {...o, output: Person})
    print(p.name, p.age + 1)
    print(json_stringify(seen().body.output_config))
    print(claude.ask("?", {...o, output: Names}))
    print(json_stringify(seen().body.output_config.format.schema))
    try { claude.ask("?", {...o, output: Person}) } catch e { print(e.kind, e.message) }
    for t in [Tree, Loose] { try { claude.ask("?", {...o, output: t}) } catch e { print(e.kind) } }
})
"#);
    assert_eq!(
        out,
        "홍길동 31\n\
         {\"effort\":\"medium\",\"format\":{\"type\":\"json_schema\",\"schema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"이름\"},\"age\":{\"type\":\"integer\"},\"tags\":{\"type\":\"array\",\"items\":{\"type\":\"object\",\"properties\":{\"key\":{\"type\":\"string\"},\"value\":{\"type\":\"string\"}},\"required\":[\"key\",\"value\"],\"additionalProperties\":false}}},\"required\":[\"name\",\"tags\"],\"additionalProperties\":false}}}\n\
         [a, b]\n\
         {\"type\":\"object\",\"properties\":{\"value\":{\"type\":\"array\",\"items\":{\"type\":\"string\"}}},\"required\":[\"value\"],\"additionalProperties\":false}\n\
         type 타입 불일치: str 기대, Int 받음 (Person.name)\n\
         argument\nargument\n"
    );
}

#[test]
fn tools_run_until_the_answer() {
    let out = api(r#"
let tool = import("std/tool")
let log = []
// 도시의 기온
fn temperature(city: str) {
    log = push(log, city)
    if city == "없음" { throw {kind: "x", message: "그런 도시 없음"} }
    return {temp: len(city)}
}
// 그림
fn chart() { return ["그래프", tool.image(bytes_from_hex("00ff"), "image/png")] }
let first = [{type: "thinking", thinking: "생각", signature: "sig"}, call("1", "temperature", {city: "서울"}),
    call("2", "temperature", {city: 3}), call("3", "temperature", {city: "없음"}), call("4", "nope", {}), call("5", "chart", {})]
with_api([msg(first, "tool_use"), msg("서울은 2도")], fn(o, seen) {
    let r = claude.run([{role: "user", content: "?"}], ...o, tools = [temperature, chart, {type: "web_search_20260318", name: "web_search"}])
    print(r.text, r.usage.output_tokens, log)
    let a = seen()
    print(json_stringify(a.body.tools))
    print(a.body.cache_control)
    let b = seen()
    print(b.body.messages[1].content == first, len(b.body.messages))
    for c in b.body.messages[2].content { print(json_stringify(c)) }
})
"#);
    assert_eq!(
        out,
        "서울은 2도 10 [서울, 없음]\n\
         [{\"name\":\"temperature\",\"input_schema\":{\"type\":\"object\",\"properties\":{\"city\":{\"type\":\"string\"}},\"required\":[\"city\"],\"additionalProperties\":false},\"description\":\"도시의 기온\"},{\"name\":\"chart\",\"input_schema\":{\"type\":\"object\",\"properties\":{},\"required\":[],\"additionalProperties\":false},\"description\":\"그림\"},{\"type\":\"web_search_20260318\",\"name\":\"web_search\"}]\n\
         {type: ephemeral}\ntrue 3\n\
         {\"type\":\"tool_result\",\"tool_use_id\":\"1\",\"content\":\"{\\\"temp\\\":2}\"}\n\
         {\"type\":\"tool_result\",\"tool_use_id\":\"2\",\"is_error\":true,\"content\":\"타입 불일치: str 기대, Int 받음 (city)\"}\n\
         {\"type\":\"tool_result\",\"tool_use_id\":\"3\",\"is_error\":true,\"content\":\"그런 도시 없음\"}\n\
         {\"type\":\"tool_result\",\"tool_use_id\":\"4\",\"is_error\":true,\"content\":\"그런 도구가 없음: nope\"}\n\
         {\"type\":\"tool_result\",\"tool_use_id\":\"5\",\"content\":[{\"type\":\"text\",\"text\":\"그래프\"},{\"type\":\"image\",\"source\":{\"type\":\"base64\",\"media_type\":\"image/png\",\"data\":\"AP8=\"}}]}\n"
    );
}

#[test]
fn approval_parallel_tools_and_turn_limit() {
    let out = api(r#"
fn wait_ms(ms: int) {
    sleep(ms)
    return ms
}
let two = msg([call("1", "wait_ms", {ms: 300}), call("2", "wait_ms", {ms: 301})], "tool_use")
with_api([two, msg("끝"), two, two], fn(o, seen) {
    let start = now_ms()
    print(claude.ask("?", {...o, tools: [wait_ms], parallel_tools: true, approve: (name, input) => input.ms == 300}), now_ms() - start < 590)
    seen()
    print(seen().body.messages[2].content.map(c => c.content))
    try { claude.ask("?", {...o, tools: [wait_ms], max_turns: 2, approve: (_n, _i) => false}) } catch e { print(e.kind, len(e.messages)) }
})
"#);
    assert_eq!(out, "끝 true\n[300, 사용자가 이 호출을 허락하지 않음]\nlimit 5\n");
}

#[test]
fn chat_keeps_history_and_resumes_paused_turns() {
    let out = api(r#"
let pause = msg([{type: "server_tool_use", id: "s", name: "web_search", input: {}}], "pause_turn", {container: {id: "box"}})
with_api([msg("하나"), pause, msg("둘")], fn(o, seen) {
    let c = claude.chat({...o, system: "s"})
    print(c.ask("1"), c.ask("2"), c.usage().input_tokens)
    seen()
    seen()
    let r = seen()
    print(r.body.messages.map(m => m.role), r.body.container)
    print(len(c.messages()))
})
"#);
    assert_eq!(out, "하나 둘 30\n[user, assistant, user, assistant] box\n5\n");
}

#[test]
fn failures_are_retried_only_when_it_can_help() {
    let out = api(r#"
fn err(status, type_, more = {}) { return {status: status, headers: get(more, "headers", {}), body: {type: "error", error: {type: type_, message: "이유", ...omit(more, "headers")}}} }
let quick = {"retry-after": "0"}
fn attempt(replies, options = {}) {
    with_api(replies, fn(o, _seen) {
        try { print(claude.ask("?", {...o, ...options})) } catch e { print(omit(e, "line", "col", "request_id", "code")) }
    })
}
attempt([err(529, "overloaded_error", {headers: quick}), {cut: msg("반쪽"), how: "cut"}, msg("됨")])
attempt([err(400, "invalid_request_error")])
attempt([err(429, "rate_limit_error", {details: {error_code: "enforced_spend_limit_reached"}})])
attempt([{cut: msg([]), how: "error"}, msg("다시 됨")])
attempt([{cut: msg("반쪽"), how: "error"}], {on_text: s => print("조각", s)})
attempt([msg([], "refusal", {stop_details: {type: "refusal", category: "bio", explanation: "안 됨"}})])
attempt([msg("잘린", "max_tokens")])
attempt([msg([], "schema_enforcement_failed"), msg("두 번째")])
"#);
    assert_eq!(
        out,
        "됨\n\
         {kind: api, status: 400, type: invalid_request_error, message: Claude API 에러 400: 이유}\n\
         {kind: api, status: 429, type: rate_limit_error, message: Claude API 에러 429: 이유}\n\
         다시 됨\n\
         조각 반쪽\n\
         {kind: api, status: nil, type: overloaded_error, message: Claude API 에러: 붐빔}\n\
         {kind: refusal, category: bio, message: 모델이 답을 거절함: 안 됨}\n\
         {kind: truncated, message: 답이 중간에 잘림 (max_tokens, max_tokens 64000), text: 잘린}\n\
         두 번째\n"
    );
}

#[test]
fn declined_partial_turns_are_not_replayed() {
    let out = api(r#"
fn t() { return 1 }
let content = [{type: "thinking", thinking: "x", signature: "y"}, {type: "text", text: "앞부분"}, call("0", "t", {}),
    {type: "fallback", from: {model: "a"}, to: {model: "b"}}, {type: "thinking", thinking: "z", signature: "w"}, call("1", "t", {})]
with_api([msg(content, "tool_use"), msg("끝")], fn(o, seen) {
    print(claude.ask("?", {...o, tools: [t]}))
    seen()
    let m = seen().body.messages
    print(m[1].content.map(b => b.type), m[2].content.map(b => b.tool_use_id))
})
"#);
    assert_eq!(out, "끝\n[text, fallback, thinking, tool_use] [1]\n");
}

#[test]
fn unreadable_tool_input_goes_back_to_the_model() {
    let out = api(r#"
fn t(a: int) { return a }
let bodies = channel()
let app = http.router({"POST /v1/messages": fn(req) {
    let b = json_parse(req.body)
    send(bodies, b)
    if len(b.messages) > 1 { return stream(msg("끝"), nil) }
    return {headers: {"Content-Type": "text/event-stream"}, body: fn(out) {
        for ev in [
            {type: "message_start", message: {...msg([]), stop_reason: nil}},
            {type: "content_block_start", index: 0, content_block: call("1", "t", {})},
            {type: "content_block_delta", index: 0, delta: {type: "input_json_delta", partial_json: "{\"a\": oops"}},
            {type: "content_block_stop", index: 0},
            {type: "message_delta", delta: {stop_reason: "tool_use"}, usage: {output_tokens: 5}},
            {type: "message_stop"},
        ] { send(out, f"data: {json_stringify(ev)}\n\n") }
    }}
}})
http.with_server(app, fn(base) {
    print(claude.ask("?", {base_url: base, tools: [t], body: {fallbacks: nil}}))
    let first = recv(bodies)
    print(has(first, "fallbacks"), has(first.tools[0], "eager_input_streaming"))
    let m = recv(bodies).messages
    print(m[1].content[0].input, json_stringify(m[2].content[0]))
})
"#);
    assert_eq!(
        out,
        "끝\nfalse false\n{} {\"type\":\"tool_result\",\"tool_use_id\":\"1\",\"is_error\":true,\"content\":\"{\\\"INVALID_JSON\\\":\\\"{\\\\\\\"a\\\\\\\": oops\\\"}\"}\n"
    );
}

#[test]
fn missing_key_is_explained() {
    let o = Command::new(env!("CARGO_BIN_EXE_bang"))
        .args(["--sandbox", "-"])
        .env("ANTHROPIC_API_KEY", "test-key")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            c.stdin.take().unwrap().write_all(b"import(\"std/claude\").ask(\"hi\")\n")?;
            c.wait_with_output()
        })
        .unwrap();
    assert!(text(&o.stderr).contains("--allow-env=ANTHROPIC_API_KEY"), "{}", text(&o.stderr));
}

/// examples/agent.bang: 모델이 도구로 파일을 찾아 읽고, 타입에 맞는 답을 돌려준다. 같은 파일이 MCP 서버도 된다.
#[test]
fn agent_example_works() {
    let root = env!("CARGO_MANIFEST_DIR").replace('\\', "/");
    let out = api(&format!(
        r#"
let answer = "{{\"summary\": \"피보나치 예제\", \"files\": [\"fibonacci.bang\"], \"confident\": true}}"
with_api([msg([call("1", "search", {{text: "fib("}}), call("2", "read", {{path: "../Cargo.toml"}})], "tool_use"), msg(answer)], fn(o, seen) {{
    let r = proc_run(["{bang}", "--allow-read={root}/examples", "--allow-net", "--allow-env", "{root}/examples/agent.bang", "{root}/examples", "피보나치는 어디 있어?"],
        {{env: {{ANTHROPIC_BASE_URL: o.base_url}}}})
    print(r.code, r.stderr)
    print(r.stdout)
    seen()
    let results = seen().body.messages[2].content
    print(results[0].content.contains("fibonacci.bang:"), get(results[0], "is_error"))
    print(results[1].is_error, results[1].content.contains("밖"))
}})
let mcp = import("std/mcp")
print(mcp.with_client(["{bang}", "mcp", "--allow-read={root}/examples", "{root}/examples/agent.bang"], c => c.tools().map(t => t.name)))
"#,
        bang = slashed(env!("CARGO_BIN_EXE_bang")),
    ));
    assert_eq!(
        out,
        "0 도구: search {\"text\":\"fib(\"}\n도구: read {\"path\":\"../Cargo.toml\"}\n\n피보나치 예제\n  - fibonacci.bang\n\ntrue nil\ntrue true\n[search, read]\n"
    );
}

// ── MCP ──

const TOOLS: &str = r#"
let cli = import("std/cli")
type City = {name: str, temp: float}
let calls = 0
// 두 수를 더한다.
fn add(
    a: int, // 첫 수
    b: int = 1,
) {
    print("호출됨")
    calls += 1
    return a + b + calls * 100
}
// 도시의 기온
fn weather(city: str) -> City {
    if city == "없음" { throw "그런 도시 없음" }
    return {name: city, temp: 3.5, extra: true}
}
// 기다린다
fn slow(ms: int) {
    sleep(ms)
    return f"{ms}ms"
}
fn helper(x) { return x }
print("모듈의 출력")
if is_main() { cli.run({add: add, weather: weather}) }
"#;

fn tools_file(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("bang_mcp_{}_{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("tools.bang");
    std::fs::write(&f, TOOLS).unwrap();
    f
}

fn slashed(p: impl AsRef<std::path::Path>) -> String {
    p.as_ref().to_string_lossy().replace('\\', "/")
}

/// bang mcp에 줄들을 넣고 (stdout, stderr)를 받는다.
fn mcp(name: &str, args: &[&str], lines: &[&str]) -> (String, String) {
    let file = tools_file(name);
    let mut c = Command::new(env!("CARGO_BIN_EXE_bang"))
        .arg("mcp")
        .args(args)
        .arg(&file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all((lines.join("\n") + "\n").as_bytes()).unwrap();
    let o = c.wait_with_output().unwrap();
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
    (text(&o.stdout), text(&o.stderr))
}

#[test]
fn mcp_stdio_server_speaks_the_handshake_protocol() {
    let (out, err) = mcp(
        "legacy",
        &[],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{}}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            "이건 JSON이 아님",
            r#"{"jsonrpc":"2.0","id":3,"method":"resources/list"}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"ping"}"#,
        ],
    );
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines[0],
        r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"tools","version":"1.0.0"}}}"#
    );
    assert!(lines[1].contains(r#"{"name":"add","description":"두 수를 더한다.","inputSchema":{"type":"object","properties":{"a":{"type":"integer","description":"첫 수"},"b":{"type":"integer","default":1}},"required":["a"],"additionalProperties":false}}"#), "{}", lines[1]);
    assert!(lines[1].contains(r#""outputSchema":{"type":"object","properties":{"name":{"type":"string"},"temp":{"type":"number"}},"required":["name","temp"]}"#), "{}", lines[1]);
    assert!(!lines[1].contains("helper"));
    assert!(lines[2].contains("-32700") && lines[3].contains("-32601"));
    assert_eq!(lines[4], r#"{"jsonrpc":"2.0","id":4,"result":{}}"#);
    assert_eq!(err, "모듈의 출력\n");
}

#[test]
fn mcp_calls_run_side_by_side_and_can_be_cancelled() {
    let call = |id: u32, name: &str, args: &str| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{name}","arguments":{args}}}}}"#
        )
    };
    let lines = [
        call(1, "slow", r#"{"ms": 300}"#),
        call(2, "slow", r#"{"ms": 60000}"#),
        call(3, "add", r#"{"a": 1}"#),
        call(4, "weather", r#"{"city": "부산"}"#),
        call(5, "weather", r#"{"city": "없음"}"#),
        call(6, "add", r#"{"a": "1"}"#),
        r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":2}}"#.to_string(),
    ];
    let start = std::time::Instant::now();
    let (out, err) = mcp("calls", &[], &lines.iter().map(|s| s.as_str()).collect::<Vec<_>>());
    assert!(start.elapsed().as_secs() < 20);
    let line = |id: u32| {
        let key = format!("\"id\":{id},");
        out.lines().find(|l| l.contains(&key)).unwrap_or_default().to_string()
    };
    assert_eq!(out.lines().count(), 5, "{out}");
    assert!(line(1).contains("300ms") && line(2).is_empty());
    assert!(out.lines().last().unwrap().contains("300ms"), "느린 호출이 다른 호출을 막지 않아야 함: {out}");
    assert!(line(3).contains(r#""text":"102""#), "{out}");
    assert!(line(4).contains(r#""structuredContent":{"name":"부산","temp":3.5,"extra":true}"#), "{out}");
    assert!(line(5).contains("그런 도시 없음") && line(5).contains(r#""isError":true"#));
    assert!(line(6).contains("int 기대") && line(6).contains(r#""isError":true"#));
    assert!(err.contains("호출됨"));
}

#[test]
fn mcp_stateless_protocol_and_sandbox() {
    let meta = |v: &str| {
        format!(
            r#""_meta":{{"io.modelcontextprotocol/protocolVersion":"{v}","io.modelcontextprotocol/clientCapabilities":{{}}}}"#
        )
    };
    let lines = [
        format!(r#"{{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{{{}}}}}"#, meta("2026-07-28")),
        format!(r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{{{}}}}}"#, meta("2099-01-01")),
        format!(r#"{{"jsonrpc":"2.0","id":3,"method":"initialize","params":{{{}}}}}"#, meta("2026-07-28")),
    ];
    let (out, _) = mcp("modern", &["--sandbox"], &lines.iter().map(|s| s.as_str()).collect::<Vec<_>>());
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines[0],
        r#"{"jsonrpc":"2.0","id":1,"result":{"supportedVersions":["2026-07-28"],"capabilities":{"tools":{}},"ttlMs":0,"cacheScope":"private","resultType":"complete","_meta":{"io.modelcontextprotocol/serverInfo":{"name":"tools","version":"1.0.0"}}}}"#
    );
    assert!(lines[1].contains(r#"-32022"#) && lines[1].contains(r#""supported":["2026-07-28"]"#));
    assert!(lines[2].contains("-32601"));
}

#[test]
fn mcp_client_uses_stdio_and_http_servers() {
    let file = tools_file("client");
    let bang = env!("CARGO_BIN_EXE_bang");
    let out = ok(&format!(
        r#"
let mcp = import("std/mcp")
let http = import("std/http")
let tools = import("{file}")
fn check(c) {{
    print(c.info.name, c.tools().map(t => t.name))
    print(c.call("weather", {{city: "서울"}}))
    try {{ c.call("weather", {{city: "없음"}}) }} catch e {{ print(e.kind, e.message) }}
    try {{ c.call("nope") }} catch e {{ print(e.kind, e.code) }}
    try {{ timeout(100, () => c.call("slow", {{ms: 400}})) }} catch e {{ print(e.kind) }}
    print(parallel_map([3, 1, 2], n => c.call("slow", {{ms: n}})))
    return c.tools()[0].call({{a: 5, b: 6}})
}}
print(mcp.with_client(["{bang}", "mcp", "{file}"], check))
http.with_server(http.router({{"/mcp": mcp.handler([tools.add, tools.weather, tools.slow])}}), fn(base) {{
    print(mcp.with_client(base + "/mcp", check))
    let ping = {{jsonrpc: "2.0", id: 1, method: "ping"}}
    print(http_post(base + "/mcp", ping, {{Origin: "http://evil.example"}}).status, http_post(base + "/mcp", ping, {{Origin: "http://localhost:3000"}}).status)
    print(http_get(base + "/mcp").status, http_post(base + "/mcp", "x", {{"Content-Type": "text/plain"}}).status)
    print(http_post(base + "/mcp", {{jsonrpc: "2.0", method: "notifications/initialized"}}).status)
    let meta = {{_meta: {{"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {{}}}}}}
    let modern = {{jsonrpc: "2.0", id: 1, method: "tools/list", params: meta}}
    print(http_post(base + "/mcp", modern).status, http_post(base + "/mcp", modern, {{"MCP-Protocol-Version": "2026-07-28", "Mcp-Method": "tools/list"}}).status)
}})
try {{ mcp.with_client(["no-such-program-x"], c => c) }} catch e {{ print(e.kind, "no-such-program-x" in e.message) }}
"#,
        file = slashed(&file),
        bang = slashed(bang),
    ));
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
    let seen = |name: &str, add: &str| {
        format!(
            "{name} [add, weather, slow]\n{{name: 서울, temp: 3.5, extra: true}}\ntool 그런 도시 없음\nmcp -32602\ntimeout\n[3ms, 1ms, 2ms]\n{add}\n"
        )
    };
    let expect = format!(
        "모듈의 출력\n{}{}403 200\n405 415\n202\n400 200\nio true\n",
        seen("tools", "111"),
        seen("bang", "111")
    );
    assert_eq!(out, expect);
}

#[test]
fn capture_and_is_main() {
    let out = ok(r#"
let r = capture(fn() {
    print("하나", 2)
    parallel_map([1, 2], _n => print("작업"))
    return 7
})
print(r)
print(capture(() => nil).output == "")
try { capture(fn() {
    print("잃지 않는다")
    throw "실패"
}) } catch e { print(e) }
print(is_main())
let f = if true { {} } else { {a: 1} }
print(type(f), if false { nil } else { {a: 1, b: 2} })
"#);
    assert_eq!(out, "{value: 7, output: 하나 2\n작업\n작업\n}\ntrue\n잃지 않는다\n실패\ntrue\nMap {a: 1, b: 2}\n");
}

/// 모델은 이름으로 인자를 준다 — 이름 없는 매개변수(분해)를 가진 함수는 도구가 될 수 없다 (Phase 75).
#[test]
fn tools_need_named_parameters() {
    let out = ok(r#"
let tool = import("std/tool")
fn move({x, y}, fast = false) { return [x, y, fast] }
try { tool.of(move) } catch e { print(e.kind, e.message) }
"#);
    assert_eq!(out, "argument 도구의 매개변수에는 이름이 있어야 함: move의 {x, y}\n");
}
