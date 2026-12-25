//! 빌트인: HTTP 서버 (Phase 71) — 프로토콜은 crate::http::server, 여기서는 bang 값과 이어 준다.

use super::prelude::*;
use crate::http::server::{serve, Config, Request, Responder};
use crate::http::{check_header, content_type, header, Headers};
use crate::isolate::isolate_closure;
use crate::runtime::BangChannel;
use crate::task::{after, TaskCtl};
use std::time::Duration;

struct Options {
    cfg: Config,
    /// 처리기 하나의 시한
    timeout: Option<Duration>,
    on_listen: Option<VmValue>,
}

fn options(v: Option<&VmValue>, span: Span) -> Result<Options, RuntimeError> {
    let bad = |m: String| RuntimeError::new(format!("http_serve(): {m}"), span).with_kind(kind::ARGUMENT);
    let mut o = Options {
        cfg: Config {
            max_body: 10 << 20,
            concurrency: 256,
            read_timeout: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(60),
            grace: Duration::from_secs(10),
        },
        timeout: None,
        on_listen: None,
    };
    let m = match v {
        None | Some(VmValue::Nil) => return Ok(o),
        Some(VmValue::Map(m)) => m,
        Some(other) => return Err(bad(format!("options는 Map이어야 함, {} 발견", other.type_name()))),
    };
    for (k, v) in m.iter() {
        let key = k.to_string();
        if let ("on_listen", VmValue::Closure(_) | VmValue::Builtin(_)) = (key.as_str(), v) {
            o.on_listen = Some(v.clone());
            continue;
        }
        let n = match v {
            VmValue::Int(n) if *n >= 0 => *n as u64,
            other => return Err(bad(format!("{key}의 값이 잘못됨: {other}"))),
        };
        let ms = Duration::from_millis(n);
        match key.as_str() {
            "max_body" => o.cfg.max_body = n as usize,
            "concurrency" if n > 0 => o.cfg.concurrency = n as usize,
            "timeout_ms" => o.timeout = (n > 0).then_some(ms),
            "read_timeout_ms" if n > 0 => o.cfg.read_timeout = ms,
            "idle_timeout_ms" if n > 0 => o.cfg.idle_timeout = ms,
            "grace_ms" => o.cfg.grace = ms,
            "concurrency" | "read_timeout_ms" | "idle_timeout_ms" => {
                return Err(bad(format!("{key}는 1 이상이어야 함")))
            }
            _ => {
                let known = "max_body, concurrency, timeout_ms, read_timeout_ms, idle_timeout_ms, grace_ms, on_listen";
                return Err(bad(format!("알 수 없는 옵션 '{key}' (가능: {known})")));
            }
        }
    }
    Ok(o)
}

/// 167: http_serve(addr, handler[, options]) — 취소되거나 종료 신호를 받을 때까지 요청을 처리한다.
pub(crate) fn b_http_serve(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let addr = str_arg("http_serve", &args[0], span)?;
    let VmValue::Closure(handler) = &args[1] else {
        let msg = format!("http_serve(): 처리기는 함수여야 함, {} 발견", args[1].type_name());
        return Err(RuntimeError::new(msg, span).with_kind(kind::ARGUMENT));
    };
    let o = options(args.get(2), span)?;
    let fail = |e: std::io::Error| RuntimeError::new(format!("http_serve('{addr}'): {e}"), span).with_kind(kind::IO);
    let listener = crate::conn::listen(addr).map_err(fail)?;
    if let Some(f) = &o.on_listen {
        let at = listener.local_addr().map_err(fail)?;
        vm.call_value(f, [VmValue::str(at.to_string())], span)?;
    }
    // 응답이 잘못됐을 때 가리킬 곳은 http_serve를 부른 줄이다
    let here = vm.current_file();
    let (handler, output, timeout) = (handler.clone(), vm.output.clone(), o.timeout);
    let run = move |ctl: Arc<TaskCtl>, req: &Request, out: &mut Responder| {
        let _timer = timeout.map(|d| {
            let c = ctl.clone();
            let msg = format!("처리 시간({}ms)을 넘음", d.as_millis());
            after(d, move || c.stop(kind::TIMEOUT, msg))
        });
        // 요청마다 독립된 작업이다: 요청 사이에 변수가 공유되지 않는다
        let (f, states) = isolate_closure(&handler);
        let r = Vm::task(output.clone(), f.globals.clone(), ctl, |vm| {
            let v = vm.call_value(&VmValue::Closure(f), [request_value(req)?], span)?;
            let v = auto_resolve(v, span)?;
            respond(vm, req, out, v, span).map_err(|mut e| {
                e.file = e.file.or_else(|| here.clone().filter(|_| e.span == span));
                e
            })
        });
        crate::cycles::collect(states);
        if let Err(e) = r {
            crate::diagnostics::report(&e, &format!("{} {} 처리 중", req.method, req.target));
            if out.started {
                return out.abort();
            }
            let status = if e.kind == kind::TIMEOUT && e.fatal { 503 } else { 500 };
            let body = format!("{status} {}\n", crate::http::reason(status));
            let _ = out.send(status, &[text_type()], body.as_bytes());
        }
    };
    // 정상으로 돌아오는 일은 없다 — 멈추게 한 까닭을 그대로 알린다
    Err(serve(&listener, &o.cfg, Arc::new(run)).map_err(fail)?)
}

fn text_type() -> (String, String) {
    ("Content-Type".into(), "text/plain; charset=utf-8".into())
}

fn request_value(req: &Request) -> Result<VmValue, RuntimeError> {
    let (path, query) = req.target.split_once('?').unwrap_or((&req.target, ""));
    // % 표기가 잘못된 주소는 푼 것 대신 온 그대로 둔다
    let path = super::encoding::unpercent(path, false).unwrap_or_else(|_| path.to_string());
    let query = super::encoding::parse_query(query).unwrap_or_default();
    let mut m = OrderedMap::new();
    m.insert("method", VmValue::str(req.method.as_str()));
    m.insert("path", VmValue::str(path));
    m.insert("query", VmValue::map(query));
    m.insert("headers", super::net::header_map(&req.headers));
    m.insert("body", VmValue::str(String::from_utf8_lossy(&req.body).into_owned()));
    m.insert("body_bytes", VmValue::Bytes(Arc::new(req.body.clone())));
    m.insert("url", VmValue::str(req.target.as_str()));
    m.insert("peer", VmValue::str(req.peer.as_str()));
    Ok(VmValue::map(m))
}

/// 처리기가 돌려준 값 → 응답.
///
/// - 문자열 → text/plain, bytes → octet-stream, 리스트 → JSON, nil → 204
/// - 맵은 언제나 `{status, headers, body}` 또는 `{status, headers, file}`이다. JSON으로 보낼 맵은 body에 넣는다.
fn respond(vm: &mut Vm, req: &Request, out: &mut Responder, v: VmValue, span: Span) -> Result<(), RuntimeError> {
    let bad = |m: String| RuntimeError::new(format!("http_serve(): {m}"), span).with_kind(kind::ARGUMENT);
    let (mut status, mut headers, mut body, mut file) = (None, Headers::new(), VmValue::Nil, None);
    match v {
        VmValue::Map(m) => {
            for (k, v) in m.iter() {
                match (k.to_string().as_str(), v) {
                    ("status", VmValue::Int(n)) if (200..=599).contains(n) => status = Some(*n as u16),
                    ("status", other) => return Err(bad(format!("status는 200~599의 int여야 함, {other} 발견"))),
                    ("headers", VmValue::Nil) => {}
                    ("headers", VmValue::Map(hs)) => {
                        for (k, v) in hs.iter() {
                            let one = match v {
                                VmValue::List(l) => &l[..],
                                VmValue::Nil => &[],
                                v => std::slice::from_ref(v),
                            };
                            for v in one {
                                let (k, v) = (k.to_string(), v.to_string());
                                check_header(&k, &v).map_err(bad)?;
                                headers.push((k, v));
                            }
                        }
                    }
                    ("headers", other) => {
                        return Err(bad(format!("headers는 Map이어야 함, {} 발견", other.type_name())))
                    }
                    ("body", v) => body = v.clone(),
                    ("file", VmValue::Str(p)) => file = Some(p.to_string()),
                    ("file", other) => return Err(bad(format!("file은 경로여야 함, {} 발견", other.type_name()))),
                    (key, _) => {
                        return Err(bad(format!(
                            "처리기가 돌려준 맵에 모르는 키 '{key}' (가능: status, headers, body, file) — \
                             맵을 JSON으로 보내려면 http.json(맵) 또는 {{body: 맵}}"
                        )))
                    }
                }
            }
        }
        other => body = other,
    }
    // 연결이 끊긴 것은 처리기의 잘못이 아니다
    let sent = |r: std::io::Result<()>| match r {
        Err(_) => crate::task::check_cancel(),
        Ok(()) => Ok(()),
    };
    if let Some(path) = file {
        if !matches!(body, VmValue::Nil) {
            return Err(bad("body와 file을 함께 쓸 수 없음".into()));
        }
        return send_file(req, out, status, headers, &path, span);
    }
    let default_type = match &body {
        VmValue::Nil => "",
        VmValue::Bytes(_) | VmValue::Closure(_) => "application/octet-stream",
        VmValue::Map(_) | VmValue::List(_) => "application/json",
        VmValue::Str(_) => "text/plain; charset=utf-8",
        other => {
            let what = other.type_name();
            return Err(bad(format!("응답 본문은 str·bytes·list·map·함수여야 함, {what} 발견 (수는 str로)")));
        }
    };
    if !default_type.is_empty() && header(&headers, "content-type").is_none() {
        headers.push(("Content-Type".into(), default_type.into()));
    }
    match &body {
        VmValue::Nil => sent(out.send(status.unwrap_or(204), &headers, b"")),
        VmValue::Str(s) => sent(out.send(status.unwrap_or(200), &headers, s.as_bytes())),
        VmValue::Bytes(b) => sent(out.send(status.unwrap_or(200), &headers, b)),
        VmValue::Closure(_) => {
            let Ok(Some(stream)) = out.stream(status.unwrap_or(200), &headers) else { return Ok(()) };
            let stream = Arc::new(stream);
            let to = stream.clone();
            let sink = BangChannel::to_sink(Box::new(move |v| {
                let data = match &v {
                    VmValue::Str(s) => s.as_bytes(),
                    VmValue::Bytes(b) => &b[..],
                    other => {
                        let m = format!("응답 본문의 조각은 str이나 bytes여야 함, {} 발견", other.type_name());
                        return Err(RuntimeError::no_span(m).with_kind(kind::ARGUMENT));
                    }
                };
                to.put(data).map_err(|e| {
                    crate::task::check_cancel().err().unwrap_or_else(|| {
                        RuntimeError::no_span(format!("상대가 연결을 끊음: {e}")).with_kind(kind::IO)
                    })
                })
            }));
            let r = vm.call_value(&body, [VmValue::Channel(Arc::new(sink))], span);
            if stream.is_broken() {
                return crate::task::check_cancel();
            }
            r?;
            out.end_stream(&stream);
            Ok(())
        }
        v => {
            let mut text = String::new();
            super::json::json_stringify(v, &mut text, span)?;
            sent(out.send(status.unwrap_or(200), &headers, text.as_bytes()))
        }
    }
}

/// 파일을 보낸다. 바뀌지 않은 파일이면 304, 일부만 달라면(Range) 206.
fn send_file(
    req: &Request,
    out: &mut Responder,
    status: Option<u16>,
    mut headers: Headers,
    path: &str,
    span: Span,
) -> Result<(), RuntimeError> {
    use std::io::{Seek, SeekFrom};
    crate::permissions::may_read("http_serve", std::path::Path::new(path))
        .map_err(|m| RuntimeError::new(m, span).with_kind(kind::PERMISSION))?;
    let fail = |e: std::io::Error| RuntimeError::new(format!("http_serve(): 파일 '{path}': {e}"), span);
    let mut f = std::fs::File::open(path).map_err(fail)?;
    let meta = f.metadata().map_err(fail)?;
    if !meta.is_file() {
        return Err(fail(std::io::Error::other("파일이 아님")));
    }
    let size = meta.len();
    let changed = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    let tag = format!("\"{:x}-{size:x}\"", changed.map_or(0, |d| d.as_millis()));
    if header(&headers, "content-type").is_none() {
        headers.push(("Content-Type".into(), content_type(path).into()));
    }
    let plain = status.is_none() && matches!(req.method.as_str(), "GET" | "HEAD");
    if plain {
        headers.push(("ETag".into(), tag.clone()));
        headers.push(("Accept-Ranges".into(), "bytes".into()));
        let same =
            |v: &str| v.split(',').any(|t| matches!(t.trim().trim_start_matches("W/"), t if t == tag || t == "*"));
        if header(&req.headers, "if-none-match").is_some_and(same) {
            let _ = out.send(304, &headers, b"");
            return Ok(());
        }
    }
    let range = header(&req.headers, "range").filter(|_| plain).and_then(|r| byte_range(r, size));
    let fresh = header(&req.headers, "if-range").is_none_or(|t| t == tag);
    let r = match range.filter(|_| fresh) {
        Some(Ok((from, len))) => {
            headers.push(("Content-Range".into(), format!("bytes {from}-{}/{size}", from + len - 1)));
            f.seek(SeekFrom::Start(from)).map_err(fail)?;
            out.send_file(206, &headers, &mut f, len)
        }
        Some(Err(())) => {
            headers.push(("Content-Range".into(), format!("bytes */{size}")));
            out.send(416, &headers, b"")
        }
        None => out.send_file(status.unwrap_or(200), &headers, &mut f, size),
    };
    r.or_else(|_| crate::task::check_cancel())
}

/// `bytes=a-b` 하나를 (시작, 길이)로. 여러 조각이나 모르는 꼴이면 None(전체를 보낸다), 범위 밖이면 Err.
fn byte_range(v: &str, size: u64) -> Option<Result<(u64, u64), ()>> {
    let (a, b) = v.strip_prefix("bytes=")?.split_once('-')?;
    let num = |s: &str| s.bytes().all(|b| b.is_ascii_digit()).then(|| s.parse::<u64>().ok()).flatten();
    let (from, to) = match (num(a), num(b)) {
        (Some(from), Some(to)) if from <= to => (from, to.min(size.saturating_sub(1))),
        (Some(from), None) if b.is_empty() => (from, size.saturating_sub(1)),
        (None, Some(n)) if a.is_empty() => (size.saturating_sub(n), size.saturating_sub(1)),
        _ => return None,
    };
    Some(if from < size && !(a.is_empty() && b == "0") { Ok((from, to - from + 1)) } else { Err(()) })
}

#[cfg(test)]
mod tests {
    use super::byte_range;

    #[test]
    fn ranges() {
        for (v, want) in [
            ("bytes=0-3", Some(Ok((0, 4)))),
            ("bytes=4-", Some(Ok((4, 6)))),
            ("bytes=-3", Some(Ok((7, 3)))),
            ("bytes=-30", Some(Ok((0, 10)))),
            ("bytes=5-100", Some(Ok((5, 5)))),
            ("bytes=10-", Some(Err(()))),
            ("bytes=-0", Some(Err(()))),
            ("bytes=3-1", None),
            ("bytes=0-1,3-4", None),
            ("lines=0-1", None),
            ("bytes=+1-2", None),
        ] {
            assert_eq!(byte_range(v, 10), want, "{v}");
        }
    }
}
