//! 빌트인: 네트워킹 (TCP·이벤트 서버·HTTP)

use super::prelude::*;
use crate::conn::Conn;
use crate::isolate::isolate_closure;
use std::time::Duration;

/// 소켓 작업의 에러. 작업이 취소돼서 멈춘 것이면 취소를, 시한이 지난 것이면 timeout을 알린다.
fn io_err(what: &str, e: std::io::Error, span: Span) -> RuntimeError {
    if let Err(c) = crate::task::check_cancel() {
        return c;
    }
    if e.kind() == std::io::ErrorKind::TimedOut {
        return RuntimeError::new(format!("{what}: 대기 시간 초과"), span).with_kind(kind::TIMEOUT);
    }
    RuntimeError::new(format!("{what}: {e}"), span)
}

fn conn_arg<'a>(name: &str, v: &'a VmValue, span: Span) -> Result<&'a Arc<Conn>, RuntimeError> {
    match v {
        VmValue::TcpConn(c) => Ok(c),
        other => Err(RuntimeError::new(format!("{name}: TcpConn 필요, {} 발견", other.type_name()), span)),
    }
}

/// 96: tcp_listen(addr) → TcpListener  (예: "127.0.0.1:8080")
pub(crate) fn b_tcp_listen(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let addr = str_arg("tcp_listen", &args[0], span)?;
    let l = crate::conn::listen(addr).map_err(|e| io_err(&format!("tcp_listen('{addr}')"), e, span))?;
    Ok(VmValue::TcpListener(Arc::new(l)))
}

/// 97: tcp_accept(server) → TcpConn (다음 연결을 기다린다)
pub(crate) fn b_tcp_accept(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    match &args[0] {
        VmValue::TcpListener(l) => {
            let c = crate::conn::accept(l).map_err(|e| io_err("tcp_accept()", e, span))?;
            Ok(VmValue::TcpConn(Arc::new(c)))
        }
        other => Err(RuntimeError::new(format!("tcp_accept: TcpListener 필요, {} 발견", other.type_name()), span)),
    }
}

/// 98: tcp_read(conn) → str  (최대 4096바이트 1회 읽기, EOF면 "")
pub(crate) fn b_tcp_read(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let mut buf = [0u8; 4096];
    let n = conn_arg("tcp_read", &args[0], span)?.read(&mut buf).map_err(|e| io_err("tcp_read()", e, span))?;
    Ok(VmValue::str(String::from_utf8_lossy(&buf[..n]).into_owned()))
}

/// 99: tcp_write(conn, data: Str|Bytes) → nil
pub(crate) fn b_tcp_write(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let data = data_arg("tcp_write", &args[1], span)?;
    conn_arg("tcp_write", &args[0], span)?.write_all(data).map_err(|e| io_err("tcp_write()", e, span))?;
    Ok(VmValue::Nil)
}

/// 100: tcp_close(conn) → nil
pub(crate) fn b_tcp_close(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    conn_arg("tcp_close", &args[0], span)?.close();
    Ok(VmValue::Nil)
}

/// 101: tcp_read_until(conn, marker) → marker 나올 때까지 누적 읽기
pub(crate) fn b_tcp_read_until(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let marker = str_arg("tcp_read_until", &args[1], span)?;
    let c = conn_arg("tcp_read_until", &args[0], span)?;
    let mut acc = Vec::new();
    let mut buf = [0u8; 4096];
    let mut seen = 0;
    // 새로 온 부분(과 경계에 걸칠 수 있는 꼬리)만 다시 찾는다
    while marker.is_empty() || find_subseq(&acc[seen..], marker.as_bytes()).is_none() {
        seen = acc.len().saturating_sub(marker.len().saturating_sub(1));
        let n = c.read(&mut buf).map_err(|e| io_err("tcp_read_until()", e, span))?;
        if n == 0 {
            break; // EOF
        }
        acc.extend_from_slice(&buf[..n]);
    }
    Ok(VmValue::str(String::from_utf8_lossy(&acc).into_owned()))
}

/// 102: tcp_set_timeout(conn, ms) → 읽기 타임아웃 설정 (0 = 무제한)
pub(crate) fn b_tcp_set_timeout(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let ms = int_of("tcp_set_timeout", &args[1], span)?;
    let d = (ms > 0).then(|| Duration::from_millis(ms as u64));
    conn_arg("tcp_set_timeout", &args[0], span)?.set_read_timeout(d);
    Ok(VmValue::Nil)
}

/// 105: tcp_send_file(conn, path) → Int (보낸 바이트 수). UTF-8 변환 없이 무손실 전송.
pub(crate) fn b_tcp_send_file(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    use std::io::Read;
    let path = str_arg("tcp_send_file", &args[1], span)?;
    let c = conn_arg("tcp_send_file", &args[0], span)?;
    let file_err = |e: std::io::Error| RuntimeError::new(format!("tcp_send_file('{path}'): {e}"), span);
    let mut f = std::fs::File::open(path).map_err(file_err)?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut sent = 0i64;
    loop {
        let n = f.read(&mut buf).map_err(file_err)?;
        if n == 0 {
            return Ok(VmValue::Int(sent));
        }
        c.write_all(&buf[..n]).map_err(|e| io_err("tcp_send_file()", e, span))?;
        sent += n as i64;
    }
}

/// 106: serve_event(addr, handler) — 논블로킹 이벤트 루프 서버
pub(crate) fn b_serve_event(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    // handler: fn(req_str) -> resp_str. 단일 스레드가 리액터로 많은 연결을
    // 멀티플렉싱 → 유휴 keep-alive 연결이 스레드를 점유하지 않음(C10K 1차).
    let addr = str_arg("serve_event", &args[0], span)?;
    let handler = match &args[1] {
        VmValue::Closure(c) => c.clone(),
        other => {
            return Err(RuntimeError::new(format!("serve_event: 핸들러(함수) 필요, {} 발견", other.type_name()), span))
        }
    };
    event_server(vm, addr, &handler, span)
}

/// 107: tcp_connect(addr) → TcpConn  (예: "example.com:80")
pub(crate) fn b_tcp_connect(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let addr = str_arg("tcp_connect", &args[0], span)?;
    let c = crate::http::client::connect(addr.to_string(), None)
        .and_then(|r| r.map_err(|e| io_err(&format!("tcp_connect('{addr}')"), e, span)))?;
    Ok(VmValue::TcpConn(Arc::new(c)))
}

/// 108: http_get(url[, headers[, options]]) → {status, headers, body}
pub(crate) fn b_http_get(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let url = str_arg("http_get", &args[0], span)?;
    let (_, hs) = http_body_and_headers("http_get", None, args.get(1), span)?;
    let opts = http_opts("http_get", args.get(2), span)?;
    run_http(vm, "http_get", "GET", url, None, &hs, opts, span)
}

/// 요청 헤더 목록 (이름, 값) — 순서 유지.
type HeaderList = Vec<(String, String)>;

/// http_post/http_request의 body·headers 인자 해석.
/// body: str/bytes는 그대로, map/list는 JSON으로 직렬화하고 Content-Type: application/json을 기본으로 붙인다.
fn http_body_and_headers(
    fname: &str,
    body: Option<&VmValue>,
    headers: Option<&VmValue>,
    span: Span,
) -> Result<(Option<Vec<u8>>, HeaderList), RuntimeError> {
    let mut hs: Vec<(String, String)> = Vec::new();
    match headers {
        None | Some(VmValue::Nil) => {}
        Some(VmValue::Map(m)) => {
            for (k, v) in m.iter() {
                let k = &k.to_string();
                let v = match v {
                    VmValue::Str(s) => s.as_str().to_string(),
                    other => other.to_string(),
                };
                hs.push((k.clone(), v));
            }
        }
        Some(other) => {
            return Err(RuntimeError::new(
                format!("{fname}(): headers는 Map이어야 함, {} 발견", other.type_name()),
                span,
            )
            .with_kind(kind::ARGUMENT))
        }
    }
    let has_ct = hs.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
    let bytes = match body {
        None | Some(VmValue::Nil) => None,
        Some(VmValue::Str(s)) => {
            if !has_ct {
                hs.push(("Content-Type".into(), "text/plain; charset=utf-8".into()));
            }
            Some(s.as_bytes().to_vec())
        }
        Some(VmValue::Bytes(b)) => {
            if !has_ct {
                hs.push(("Content-Type".into(), "application/octet-stream".into()));
            }
            Some(b.to_vec())
        }
        Some(v @ (VmValue::Map(_) | VmValue::List(_))) => {
            let mut out = String::new();
            super::json::json_stringify(v, &mut out, span)?;
            if !has_ct {
                hs.push(("Content-Type".into(), "application/json".into()));
            }
            Some(out.into_bytes())
        }
        Some(other) => {
            return Err(RuntimeError::new(
                format!("{fname}(): body는 str/bytes/map/list/nil, {} 발견", other.type_name()),
                span,
            )
            .with_kind(kind::ARGUMENT))
        }
    };
    Ok((bytes, hs))
}

/// 132: http_post(url, body[, headers[, options]]) → {status, headers, body}
pub(crate) fn b_http_post(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let url = str_arg("http_post", &args[0], span)?;
    let (body, hs) = http_body_and_headers("http_post", args.get(1), args.get(2), span)?;
    let opts = http_opts("http_post", args.get(3), span)?;
    run_http(vm, "http_post", "POST", url, Some(body.as_deref().unwrap_or(&[])), &hs, opts, span)
}

/// 133: http_request(method, url[, body[, headers[, options]]]) → {status, headers, body}
pub(crate) fn b_http_request(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let method = str_arg("http_request", &args[0], span)?;
    let url = str_arg("http_request", &args[1], span)?;
    let (body, hs) = http_body_and_headers("http_request", args.get(2), args.get(3), span)?;
    let opts = http_opts("http_request", args.get(4), span)?;
    run_http(vm, "http_request", method, url, body.as_deref(), &hs, opts, span)
}

/// 122: tcp_read_bytes(conn) → Bytes (최대 4096바이트 1회 읽기, EOF면 빈 Bytes)
pub(crate) fn b_tcp_read_bytes(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let mut buf = [0u8; 4096];
    let c = conn_arg("tcp_read_bytes", &args[0], span)?;
    let n = c.read(&mut buf).map_err(|e| io_err("tcp_read_bytes()", e, span))?;
    Ok(VmValue::Bytes(Arc::new(buf[..n].to_vec())))
}

// ── serve_event ─────────────────────────────────────────────────────────────

/// 요청 하나의 끝 위치: 헤더 끝 + Content-Length. 아직 덜 왔으면 None.
fn request_end(buf: &[u8]) -> Option<usize> {
    let head = find_subseq(buf, b"\r\n\r\n")? + 4;
    let body = String::from_utf8_lossy(&buf[..head])
        .lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let end = head.saturating_add(body);
    (buf.len() >= end).then_some(end)
}

struct EventConn {
    stream: std::net::TcpStream,
    buf: Vec<u8>,
}

impl EventConn {
    /// 읽을 것이 있을 때 부른다: 완성된 요청마다 핸들러를 불러 응답을 쓴다. 닫아야 하면 false.
    fn serve(&mut self, handle: &mut dyn FnMut(String) -> Option<Vec<u8>>) -> bool {
        use std::io::{Read, Write};
        let mut tmp = [0u8; 16384];
        match self.stream.read(&mut tmp) {
            Ok(0) => return false,
            Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
            Err(e) => return e.kind() == std::io::ErrorKind::WouldBlock,
        }
        while let Some(end) = request_end(&self.buf) {
            let req: Vec<u8> = self.buf.drain(..end).collect();
            let Some(resp) = handle(String::from_utf8_lossy(&req).into_owned()) else { return false };
            // 큰 응답도 끝까지 보내도록 쓰는 동안만 블로킹으로 바꾼다
            let _ = self.stream.set_nonblocking(false);
            let _ = self.stream.set_write_timeout(Some(Duration::from_secs(10)));
            let sent = self.stream.write_all(&resp).is_ok();
            let _ = self.stream.set_nonblocking(true);
            if !sent {
                return false;
            }
        }
        true
    }
}

/// 단일 스레드가 리액터로 많은 연결을 돌본다. 유휴 연결은 스레드를 차지하지 않는다.
fn event_server(vm: &mut Vm, addr: &str, handler: &Arc<VmClosure>, span: Span) -> Result<VmValue, RuntimeError> {
    let err = |m: String| RuntimeError::new(format!("serve_event: {m}"), span);
    let listener = std::net::TcpListener::bind(addr).map_err(|e| err(format!("bind '{addr}': {e}")))?;
    listener.set_nonblocking(true).map_err(|e| err(format!("set_nonblocking: {e}")))?;
    let mut reactor = crate::reactor::Reactor::new().map_err(|e| err(format!("reactor: {e}")))?;
    const LISTENER: usize = 0;
    reactor.add_readable(&listener, LISTENER).map_err(|e| err(format!("register listener: {e}")))?;

    let output = vm.output.clone();
    let mut handle = |req: String| {
        // 요청마다 독립된 작업처럼 실행한다 (요청 사이에 상태가 새지 않는다)
        let (h, states) = isolate_closure(handler);
        let ctl = crate::task::TaskCtl::new();
        let r = {
            let _fwd = crate::task::forward_cancel(&ctl);
            Vm::run_spawned(output.clone(), h, vec![VmValue::str(req)], span, ctl)
        };
        crate::cycles::collect(states);
        match r.and_then(|v| auto_resolve(v, span)) {
            Ok(VmValue::Bytes(b)) => Some(b.to_vec()),
            Ok(v) => Some(v.to_string().into_bytes()),
            Err(e) => {
                eprintln!("경고: serve_event 핸들러 에러: {e}");
                None
            }
        }
    };
    let mut conns: std::collections::HashMap<usize, EventConn> = std::collections::HashMap::new();
    let mut next_key = LISTENER + 1;
    // 취소되면 기다리던 리액터가 깨어난다
    let _cancel = crate::task::on_cancel(reactor.waker());
    loop {
        crate::task::check_cancel()?;
        let ready = reactor.wait(None).map_err(|e| err(format!("wait: {e}")))?;
        for key in ready {
            if key == LISTENER {
                while let Ok((stream, _)) = listener.accept() {
                    let _ = stream.set_nonblocking(true);
                    let _ = stream.set_nodelay(true);
                    if reactor.add_readable(&stream, next_key).is_ok() {
                        conns.insert(next_key, EventConn { stream, buf: Vec::new() });
                        next_key += 1;
                    }
                }
                let _ = reactor.modify_readable(&listener, LISTENER);
                continue;
            }
            let Some(c) = conns.get_mut(&key) else { continue };
            if c.serve(&mut handle) {
                let _ = reactor.modify_readable(&c.stream, key);
            } else if let Some(c) = conns.remove(&key) {
                let _ = reactor.deregister(&c.stream);
            }
        }
    }
}

// ── HTTP 클라이언트 (프로토콜은 crate::http::client) ─────────────────────────

/// 기본 응답 대기 시간 (옵션 `timeout_ms`로 바꿀 수 있다 — Phase 63).
const DEFAULT_TIMEOUT_MS: u64 = 10_000;
/// 따라갈 리다이렉트 수의 기본값
const DEFAULT_REDIRECTS: usize = 10;

/// 받은 본문을 어떻게 할지.
enum Into {
    Text,
    Bytes,
    /// 2xx 본문을 줄마다 넘긴다
    Lines(VmValue),
    /// 2xx 본문을 파일에 쓴다
    File(String),
}

struct HttpOpts {
    timeout: Option<Duration>,
    redirects: usize,
    into: Into,
}

/// 옵션 맵 해석. 모르는 키나 잘못된 타입은 조용히 무시하지 않고 argument 에러 (헌법 7조).
fn http_opts(fname: &str, v: Option<&VmValue>, span: Span) -> Result<HttpOpts, RuntimeError> {
    let bad = |m: String| RuntimeError::new(format!("{fname}(): {m}"), span).with_kind(kind::ARGUMENT);
    let mut o = HttpOpts {
        timeout: Some(Duration::from_millis(DEFAULT_TIMEOUT_MS)),
        redirects: DEFAULT_REDIRECTS,
        into: Into::Text,
    };
    let m = match v {
        None | Some(VmValue::Nil) => return Ok(o),
        Some(VmValue::Map(m)) => m,
        Some(other) => return Err(bad(format!("options는 Map이어야 함, {} 발견", other.type_name()))),
    };
    for (k, val) in m.iter() {
        let into = match (k.to_string().as_str(), val) {
            (_, VmValue::Nil) => continue,
            ("timeout_ms", VmValue::Int(ms)) if *ms >= 0 => {
                o.timeout = (*ms > 0).then(|| Duration::from_millis(*ms as u64));
                continue;
            }
            ("timeout_ms", other) => {
                return Err(bad(format!("timeout_ms는 0 이상의 int여야 함 (0 = 무제한), {other} 발견")))
            }
            ("redirects", VmValue::Int(n)) if (0..=100).contains(n) => {
                o.redirects = *n as usize;
                continue;
            }
            ("redirects", other) => {
                return Err(bad(format!("redirects는 0~100의 int여야 함 (0 = 따라가지 않음), {other} 발견")))
            }
            ("on_line", f @ (VmValue::Closure(_) | VmValue::Builtin(_))) => Into::Lines(f.clone()),
            ("on_line", other) => return Err(bad(format!("on_line은 함수여야 함, {} 발견", other.type_name()))),
            ("bytes", VmValue::Bool(true)) => Into::Bytes,
            ("bytes", VmValue::Bool(false)) => continue,
            ("bytes", other) => return Err(bad(format!("bytes는 true나 false여야 함, {other} 발견"))),
            ("save_to", VmValue::Str(p)) => Into::File(p.to_string()),
            ("save_to", other) => return Err(bad(format!("save_to는 파일 경로여야 함, {} 발견", other.type_name()))),
            (key, _) => {
                let known = "timeout_ms, redirects, on_line, bytes, save_to";
                return Err(bad(format!("알 수 없는 옵션 '{key}' (가능: {known})")));
            }
        };
        if !matches!(o.into, Into::Text) {
            return Err(bad("on_line, bytes, save_to는 함께 쓸 수 없음".into()));
        }
        o.into = into;
    }
    Ok(o)
}

/// 본문 바이트를 줄로 나눠 콜백에 넘긴다 (줄 끝 \r 제거). 콜백이 false를 돌려주면 그만 받는다.
#[derive(Default)]
pub(crate) struct LineSplitter {
    pending: Vec<u8>,
}

impl LineSplitter {
    pub(crate) fn feed(
        &mut self,
        bytes: &[u8],
        sink: &mut dyn FnMut(String) -> Result<bool, RuntimeError>,
    ) -> Result<bool, RuntimeError> {
        let mut from = 0;
        while let Some(i) = bytes[from..].iter().position(|&b| b == b'\n') {
            self.pending.extend_from_slice(&bytes[from..from + i]);
            from += i + 1;
            if self.pending.last() == Some(&b'\r') {
                self.pending.pop();
            }
            let line = String::from_utf8_lossy(&self.pending).into_owned();
            self.pending.clear();
            if !sink(line)? {
                return Ok(false);
            }
        }
        self.pending.extend_from_slice(&bytes[from..]);
        Ok(true)
    }

    pub(crate) fn flush(
        &mut self,
        sink: &mut dyn FnMut(String) -> Result<bool, RuntimeError>,
    ) -> Result<(), RuntimeError> {
        if !self.pending.is_empty() {
            let line = std::mem::take(&mut self.pending);
            sink(String::from_utf8_lossy(&line).into_owned())?;
        }
        Ok(())
    }
}

/// 응답 헤더 맵: 이름은 소문자. 여러 번 온 헤더는 ", "로 (set-cookie는 줄바꿈으로) 잇는다.
pub(crate) fn header_map(headers: &[(String, String)]) -> VmValue {
    let mut m: OrderedMap<VmValue> = OrderedMap::new();
    for (k, v) in headers {
        let sep = match k.as_str() {
            "set-cookie" => "\n",
            "cookie" => "; ",
            _ => ", ",
        };
        let v = match m.get(k) {
            Some(old) => format!("{old}{sep}{v}"),
            None => v.clone(),
        };
        m.insert(k.as_str(), VmValue::str(v));
    }
    VmValue::map(m)
}

#[allow(clippy::too_many_arguments)]
fn run_http(
    vm: &mut Vm,
    fname: &str,
    method: &str,
    url: &str,
    body: Option<&[u8]>,
    headers: &[(String, String)],
    opts: HttpOpts,
    span: Span,
) -> Result<VmValue, RuntimeError> {
    use crate::http::client;
    let at = |e: RuntimeError| match e.fatal || e.thrown.is_some() {
        true => e,
        false => RuntimeError { span, message: format!("{fname}('{url}'): {}", e.message), ..e },
    };
    let parsed =
        client::Url::parse(url).map_err(|m| RuntimeError::new(format!("{fname}: {m}"), span).with_kind(kind::VALUE))?;
    let req = client::Request {
        method,
        url: parsed,
        headers: headers.to_vec(),
        body,
        timeout: opts.timeout,
        redirects: opts.redirects,
    };
    // 리다이렉트로 허가하지 않은 곳에 가지 않게 한다
    let allow = |u: &client::Url| {
        crate::permissions::may_connect(fname, &u.host, u.port)
            .map_err(|m| RuntimeError::new(m, span).with_kind(kind::PERMISSION))
    };
    let mut r = client::send(req, &allow).map_err(at)?;
    let good = (200..300).contains(&r.status);
    let mut buf = Vec::new();
    let body = match &opts.into {
        Into::Lines(f) if good => {
            let mut lines = LineSplitter::default();
            // 콜백의 에러는 그대로 던진다 (요청의 에러가 아니다)
            let mut thrown = None;
            let mut on_line = |line: String| match vm.call_value(f, [VmValue::str(line)], span) {
                Ok(v) => Ok(!matches!(auto_resolve(v, span)?, VmValue::Bool(false))),
                Err(e) => {
                    thrown = Some(e);
                    Ok(false)
                }
            };
            let mut stopped = false;
            r.read_body(&mut |b| {
                let more = lines.feed(b, &mut on_line)?;
                stopped = !more;
                Ok(more)
            })
            .map_err(at)?;
            if !stopped {
                lines.flush(&mut on_line)?;
            }
            if let Some(e) = thrown {
                return Err(e);
            }
            VmValue::Nil
        }
        Into::File(path) if good => {
            use std::io::Write;
            crate::permissions::may_write(fname, std::path::Path::new(path))
                .map_err(|m| RuntimeError::new(m, span).with_kind(kind::PERMISSION))?;
            let fail = |e: std::io::Error| RuntimeError::no_span(format!("'{path}'에 쓸 수 없음: {e}"));
            let mut f = std::fs::File::create(path).map_err(fail).map_err(at)?;
            r.read_body(&mut |b| f.write_all(b).map_err(fail).map(|()| true)).map_err(at)?;
            VmValue::Nil
        }
        into => {
            r.read_body(&mut |b| {
                buf.extend_from_slice(b);
                Ok(true)
            })
            .map_err(at)?;
            match into {
                Into::Bytes => VmValue::Bytes(Arc::new(buf)),
                _ => VmValue::str(match String::from_utf8(buf) {
                    Ok(s) => s,
                    Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
                }),
            }
        }
    };
    let mut map = OrderedMap::new();
    map.insert("status", VmValue::Int(r.status as i64));
    map.insert("headers", header_map(&r.headers));
    map.insert("body", body);
    map.insert("url", VmValue::str(r.url.to_string()));
    Ok(VmValue::map(map))
}
