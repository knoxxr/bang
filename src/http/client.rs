//! HTTP/1.1 클라이언트 (Phase 52·63, 71에서 다시 씀).
//!
//! - 연결을 다시 쓴다(keep-alive): 응답을 끝까지 읽은 연결은 프로세스 공용 보관함에 두었다가 같은 서버에 다시 쓴다.
//! - 리다이렉트를 따라간다. 다른 서버로 넘어가면 인증 헤더는 보내지 않는다.
//! - 프록시 환경 변수(HTTPS_PROXY·HTTP_PROXY·NO_PROXY)와 SSL_CERT_FILE(더 믿을 인증서)을 따른다.

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{check_header, find, has_token, header, parse_head, BodyDecoder, Framing, Headers};
use crate::conn::{Conn, ConnIo};
use crate::runtime::{kind, RuntimeError};

// ── URL ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub struct Url {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    /// 경로와 쿼리 (늘 /로 시작)
    pub target: String,
    /// user:password — Basic 인증으로 보낸다
    pub user: Option<String>,
}

impl Url {
    pub fn parse(url: &str) -> Result<Url, String> {
        let bad = || format!("URL은 http:// 또는 https:// 로 시작해야 함: '{url}'");
        let (scheme, rest) = url.split_once("://").ok_or_else(bad)?;
        let tls = match scheme.to_ascii_lowercase().as_str() {
            "http" => false,
            "https" => true,
            _ => return Err(bad()),
        };
        let rest = rest.split('#').next().unwrap_or("");
        let (authority, target) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
        let (user, host) = authority.rsplit_once('@').map_or((None, authority), |(u, h)| (Some(u.to_string()), h));
        // [::1]:80 — 대괄호 안의 :는 포트가 아니다
        let colon = host.rfind(':').filter(|&i| !host[i..].contains(']'));
        let (host, port) = match colon {
            Some(i) => (&host[..i], host[i + 1..].parse().map_err(|_| format!("잘못된 포트: '{}'", &host[i + 1..]))?),
            None => (host, if tls { 443 } else { 80 }),
        };
        let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
        if host.is_empty() || host.contains(|c: char| c.is_whitespace() || c.is_control()) {
            return Err(format!("호스트 이름이 잘못됨: '{url}'"));
        }
        let slash = if target.starts_with('/') { "" } else { "/" };
        Ok(Url { tls, host, port, target: format!("{slash}{}", escape(target)), user })
    }

    /// Location 헤더의 주소 (상대 경로일 수도 있음).
    fn join(&self, to: &str) -> Result<Url, String> {
        if to.contains("://") {
            return Url::parse(to);
        }
        if let Some(rest) = to.strip_prefix("//") {
            return Url::parse(&format!("{}://{rest}", self.scheme()));
        }
        let to = escape(to.split('#').next().unwrap_or(""));
        let path = self.target.split('?').next().unwrap_or("/");
        let target = match to.chars().next() {
            Some('/') => to,
            Some('?') => format!("{path}{to}"),
            None => self.target.clone(),
            _ => {
                let mut parts: Vec<&str> = path.split('/').collect();
                parts.pop();
                let (rel, query) = to.split_at(to.find('?').unwrap_or(to.len()));
                for p in rel.split('/') {
                    match p {
                        "." => {}
                        ".." if parts.len() > 1 => drop(parts.pop()),
                        p => parts.push(p),
                    }
                }
                format!("{}{query}", parts.join("/"))
            }
        };
        Ok(Url { target, ..self.clone() })
    }

    pub fn scheme(&self) -> &'static str {
        if self.tls {
            "https"
        } else {
            "http"
        }
    }

    /// host:port (연결할 곳)
    pub fn address(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// Host 헤더 — 기본 포트는 적지 않는다.
    fn authority(&self) -> String {
        let a = self.address();
        let default = if self.tls { ":443" } else { ":80" };
        a.strip_suffix(default).map(String::from).unwrap_or(a)
    }
}

impl std::fmt::Display for Url {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}://{}{}", self.scheme(), self.authority(), self.target)
    }
}

/// 요청 줄에 그대로 쓸 수 없는 글자(공백·한글·제어 문자)를 %XX로. 이미 있는 %는 그대로 둔다.
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_graphic() && !b"\"<>\\^`{|}".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

// ── 프록시 ──────────────────────────────────────────────────────────────────

fn env(names: [&str; 2]) -> Option<String> {
    names.iter().find_map(|n| std::env::var(n).ok()).filter(|v| !v.trim().is_empty())
}

/// 이 주소로 갈 때 거칠 프록시. 이 컴퓨터 안의 주소는 거치지 않는다.
fn proxy_for(url: &Url) -> Result<Option<Url>, String> {
    let named = if url.tls { ["HTTPS_PROXY", "https_proxy"] } else { ["HTTP_PROXY", "http_proxy"] };
    let Some(p) = env(named).or_else(|| env(["ALL_PROXY", "all_proxy"])) else { return Ok(None) };
    let local = url.host == "localhost" || url.host == "::1" || url.host.starts_with("127.");
    if local || env(["NO_PROXY", "no_proxy"]).is_some_and(|list| no_proxy(&list, url)) {
        return Ok(None);
    }
    let p = if p.contains("://") { p } else { format!("http://{p}") };
    match Url::parse(&p) {
        Ok(u) if !u.tls => Ok(Some(u)),
        _ => Err(format!("지원하지 않는 프록시 주소: '{}' (http://호스트:포트)", p.rsplit('@').next().unwrap_or(""))),
    }
}

fn no_proxy(list: &str, url: &Url) -> bool {
    list.split(',').map(str::trim).filter(|e| !e.is_empty()).any(|e| {
        let (h, port) = match e.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') && p.parse::<u16>().is_ok() => (h, p.parse().ok()),
            _ => (e, None),
        };
        let h = h.trim_start_matches("*.").trim_start_matches('.').to_ascii_lowercase();
        let host = &url.host;
        e == "*"
            || (port.is_none_or(|p: u16| p == url.port)
                && (*host == h || host.strip_suffix(h.as_str()).is_some_and(|r| r.ends_with('.'))))
    })
}

// ── 연결 ────────────────────────────────────────────────────────────────────

trait Io: Read + Write + Send {}
impl<T: Read + Write + Send> Io for T {}

/// 쓸 수 있는 연결 하나.
struct Link {
    io: Box<dyn Io>,
    conn: Arc<Conn>,
    /// 보관함에서 꺼낸 것인가
    reused: bool,
    /// 서버가 연결을 계속 쓰겠다고 밝혔거나 실제로 이어서 답한 적이 있는가. 응답한 뒤 말없이 끊는 서버도
    /// 있어서, 되풀이하면 안 되는 요청(POST 등)은 이것이 확인된 연결에만 보낸다.
    proven: bool,
    /// 이만큼 놀았으면 다시 쓰지 않는다
    keep: Duration,
}

/// 보관함의 열쇠: 같은 서버로 같은 길을 거쳐 가는 연결만 나눠 쓴다.
type Key = (bool, String, String);
/// 연결마다 버릴 때를 적어 둔다
type Shelf = HashMap<Key, Vec<(Link, Instant)>>;

static IDLE: Mutex<Option<Shelf>> = Mutex::new(None);
/// 놀고 있는 연결을 붙잡아 두는 시간(서버가 더 짧게 정하지 않으면)과 수
const KEEP: Duration = Duration::from_secs(50);
const PER_HOST: usize = 32;

fn take_idle(key: &Key, safe: bool) -> Option<Link> {
    loop {
        let (link, until) = {
            let mut g = IDLE.lock().unwrap_or_else(|p| p.into_inner());
            let v = g.as_mut()?.get_mut(key)?;
            let i = v.iter().rposition(|(l, _)| safe || l.proven)?;
            v.remove(i)
        };
        // 그 사이 서버가 끊은 연결은 버린다
        if Instant::now() < until && link.conn.is_quiet() {
            return Some(Link { reused: true, ..link });
        }
    }
}

fn put_idle(key: Key, link: Link) {
    let mut g = IDLE.lock().unwrap_or_else(|p| p.into_inner());
    let shelf = g.get_or_insert_with(HashMap::new);
    let now = Instant::now();
    shelf.retain(|_, v| {
        v.retain(|(_, until)| now < *until);
        !v.is_empty()
    });
    let v = shelf.entry(key).or_default();
    if v.len() < PER_HOST {
        let until = now + link.keep;
        v.push((link, until));
    }
}

/// 이름을 풀고 주소마다 연결을 시도한다. 끊을 수 없는 일이라 따로 맡겨 두고, 취소되면 기다리지 않는다.
pub fn connect(addr: String, limit: Option<Duration>) -> Result<std::io::Result<Conn>, RuntimeError> {
    use std::net::{TcpStream, ToSocketAddrs};
    crate::task::run_blocking(move || {
        let Some(t) = limit else { return TcpStream::connect(&addr).and_then(Conn::new) };
        let mut last = std::io::Error::new(ErrorKind::NotFound, "주소를 찾을 수 없음");
        for a in addr.to_socket_addrs()? {
            match TcpStream::connect_timeout(&a, t) {
                Ok(s) => return Conn::new(s),
                Err(e) => last = e,
            }
        }
        Err(last)
    })
}

/// TCP 연결에 TLS를 입힌다. 설정(믿는 인증서 포함)은 프로세스에서 한 번만 만든다.
#[cfg(feature = "https")]
fn tls_wrap(mut tcp: ConnIo, host: &str) -> Result<Box<dyn Io>, String> {
    use rustls::pki_types::{pem::PemObject, CertificateDer, ServerName};
    static CONFIG: std::sync::OnceLock<Result<Arc<rustls::ClientConfig>, String>> = std::sync::OnceLock::new();
    let config = CONFIG
        .get_or_init(|| {
            let mut roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
            if let Some(path) = env(["SSL_CERT_FILE", "SSL_CERT_FILE"]) {
                let fail = |e: &dyn std::fmt::Display| format!("SSL_CERT_FILE '{path}'을 읽을 수 없음: {e}");
                let certs = CertificateDer::pem_file_iter(&path).map_err(|e| fail(&e))?;
                let certs = certs.collect::<Result<Vec<_>, _>>().map_err(|e| fail(&e))?;
                roots.add_parsable_certificates(certs);
            }
            rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .map(|b| Arc::new(b.with_root_certificates(roots).with_no_client_auth()))
                .map_err(|e| format!("TLS 설정 실패: {e}"))
        })
        .clone()?;
    let name = ServerName::try_from(host.to_string()).map_err(|e| format!("TLS 서버 이름이 잘못됨 '{host}': {e}"))?;
    let mut conn = rustls::ClientConnection::new(config, name).map_err(|e| format!("TLS 연결 생성 실패: {e}"))?;
    // 핸드셰이크를 여기서 끝내 인증서 오류가 "TLS 핸드셰이크 실패"로 보고되게 한다
    while conn.is_handshaking() {
        conn.complete_io(&mut tcp).map_err(|e| format!("TLS 핸드셰이크 실패: {e}"))?;
    }
    Ok(Box::new(rustls::StreamOwned::new(conn, tcp)))
}

#[cfg(not(feature = "https"))]
fn tls_wrap(_tcp: ConnIo, _host: &str) -> Result<Box<dyn Io>, String> {
    Err("이 bang 빌드는 https를 지원하지 않음 (`https` feature 없이 빌드됨) — http:// 를 쓰세요".into())
}

/// TLS 상대가 close_notify 없이 끊는 일(흔함)은 UnexpectedEof로 온다. 본문 길이를 따로 확인하므로 EOF와 같게 본다.
fn read(io: &mut dyn Io, buf: &mut [u8]) -> std::io::Result<usize> {
    match io.read(buf) {
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => Ok(0),
        r => r,
    }
}

// ── 요청 ────────────────────────────────────────────────────────────────────

pub struct Request<'a> {
    pub method: &'a str,
    pub url: Url,
    pub headers: Headers,
    pub body: Option<&'a [u8]>,
    /// 연결·쓰기·읽기 각각의 대기 상한. None = 무제한
    pub timeout: Option<Duration>,
    /// 따라갈 리다이렉트 수
    pub redirects: usize,
}

/// 머리까지 받은 응답. 본문은 `read_body`로 꺼낸다.
pub struct Response {
    pub status: u16,
    pub headers: Headers,
    /// 리다이렉트를 따라간 뒤의 주소
    pub url: Url,
    link: Option<Link>,
    key: Key,
    body: BodyDecoder,
    keep: bool,
    timeout: Option<Duration>,
}

fn err(m: impl Into<String>) -> RuntimeError {
    RuntimeError::no_span(m).with_kind(kind::IO)
}

/// 소켓 에러: 취소 → 시한 → 그 밖
fn net_err(what: &str, e: std::io::Error, timeout: Option<Duration>) -> RuntimeError {
    if let Err(c) = crate::task::check_cancel() {
        return c;
    }
    match timeout {
        Some(d) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            err(format!("{what} — 대기 시간 초과 ({}ms, 옵션 timeout_ms로 늘릴 수 있음)", d.as_millis()))
                .with_kind(kind::TIMEOUT)
        }
        _ => err(format!("{what}: {e}")),
    }
}

/// 요청을 보내고 응답의 머리까지 받는다. `allow`는 리다이렉트로 갈 곳을 허락받는 데 쓴다.
pub fn send(mut req: Request, allow: &dyn Fn(&Url) -> Result<(), RuntimeError>) -> Result<Response, RuntimeError> {
    if !super::is_token(req.method) || req.method.contains(|c: char| c.is_ascii_lowercase()) {
        let m = format!("메서드는 대문자 영문이어야 함 (GET, POST, PUT, DELETE ...), '{}' 발견", req.method);
        return Err(err(m).with_kind(kind::VALUE));
    }
    for (k, v) in &req.headers {
        check_header(k, v).map_err(|m| err(m).with_kind(kind::VALUE))?;
    }
    let mut left = req.redirects;
    loop {
        let mut r = exchange(&req)?;
        let to = header(&r.headers, "location").filter(|_| matches!(r.status, 301 | 302 | 303 | 307 | 308));
        let Some(to) = to.filter(|_| req.redirects > 0) else { return Ok(r) };
        if left == 0 {
            return Err(err(format!("리다이렉트가 너무 많음 ({}번)", req.redirects)));
        }
        left -= 1;
        let next = req.url.join(to).map_err(|m| err(format!("리다이렉트 주소가 잘못됨: {m}")))?;
        allow(&next)?;
        // 303과, 관례상 POST의 301·302는 본문 없는 GET으로 바뀐다
        if (r.status == 303 && req.method != "HEAD") || (matches!(r.status, 301 | 302) && req.method == "POST") {
            req.method = "GET";
            req.body = None;
            req.headers.retain(|(k, _)| !k.to_ascii_lowercase().starts_with("content-"));
        }
        if (next.tls, &next.host, next.port) != (req.url.tls, &req.url.host, req.url.port) {
            req.headers.retain(|(k, _)| {
                !["authorization", "cookie", "proxy-authorization", "x-api-key"].contains(&&*k.to_ascii_lowercase())
            });
        }
        r.drain();
        req.url = next;
    }
}

fn exchange(req: &Request) -> Result<Response, RuntimeError> {
    let proxy = proxy_for(&req.url).map_err(err)?;
    let key = (req.url.tls, req.url.address(), proxy.as_ref().map_or(String::new(), |p| p.address()));
    let wire = request_bytes(req, proxy.as_ref().filter(|_| !req.url.tls));
    // 보관함의 연결이 하필 지금 끊겼을 수 있다: 응답을 한 글자도 못 받았고 되풀이해도 되는 요청이면 새 연결로 다시 한다
    let safe = matches!(req.method, "GET" | "HEAD" | "PUT" | "DELETE" | "OPTIONS");
    loop {
        let mut link = match take_idle(&key, safe) {
            Some(l) => l,
            None => open(&req.url, proxy.as_ref(), req.timeout)?,
        };
        link.conn.set_read_timeout(req.timeout);
        link.conn.set_write_timeout(req.timeout);
        let sent = link.io.write_all(&wire).and_then(|()| link.io.flush());
        let head = sent.map_err(|e| ("요청 전송 실패", e)).and_then(|()| {
            let r = read_head(&mut link);
            r.map_err(|e| ("응답 수신 실패", e))
        });
        let (head, rest) = match head {
            Ok(Some(h)) => h,
            Ok(None) if link.reused && safe => continue,
            Ok(None) => return Err(err("응답이 오기 전에 연결이 끊김")),
            Err((_, e)) if link.reused && safe && e.kind() != ErrorKind::TimedOut => {
                crate::task::check_cancel()?;
                continue;
            }
            Err((what, e)) => return Err(net_err(what, e, req.timeout)),
        };
        let (first, headers) = parse_head(&head).map_err(err)?;
        let mut words = first.split_whitespace();
        let version = words.next().unwrap_or("");
        let status = words.next().and_then(|s| s.parse::<u16>().ok()).filter(|_| version.starts_with("HTTP/"));
        let status = status.ok_or_else(|| err(format!("상태줄 파싱 실패: '{first}'")))?;
        let framing = if req.method == "HEAD" || (100..200).contains(&status) || matches!(status, 204 | 304) {
            Framing::Empty
        } else if has_token(header(&headers, "transfer-encoding"), "chunked") {
            Framing::Chunked
        } else {
            header(&headers, "content-length").and_then(|v| v.parse().ok()).map_or(Framing::Eof, Framing::Length)
        };
        let keep = version == "HTTP/1.1" && !has_token(header(&headers, "connection"), "close");
        // `Keep-Alive: timeout=5`면 서버는 5초 뒤에 끊는다 — 그보다 먼저 버린다
        let terms = header(&headers, "keep-alive").unwrap_or("");
        let secs = terms.split(',').find_map(|p| p.trim().strip_prefix("timeout=")?.parse::<u64>().ok());
        link.keep = secs.map_or(KEEP, |s| KEEP.min(Duration::from_secs(s.saturating_sub(1))));
        link.proven = link.reused || secs.is_some() || has_token(header(&headers, "connection"), "keep-alive");
        return Ok(Response {
            status,
            headers,
            url: req.url.clone(),
            link: Some(link),
            key,
            keep: keep && framing != Framing::Eof,
            body: BodyDecoder::new(framing, rest),
            timeout: req.timeout,
        });
    }
}

fn open(url: &Url, proxy: Option<&Url>, timeout: Option<Duration>) -> Result<Link, RuntimeError> {
    let to = proxy.unwrap_or(url);
    let conn = connect(to.address(), timeout)?;
    let what = if proxy.is_some() { "프록시 연결 실패" } else { "연결 실패" };
    let conn = Arc::new(conn.map_err(|e| net_err(what, e, timeout))?);
    conn.set_read_timeout(timeout);
    conn.set_write_timeout(timeout);
    let mut link =
        Link { io: Box::new(ConnIo(conn.clone())), conn: conn.clone(), reused: false, proven: false, keep: KEEP };
    if !url.tls {
        return Ok(link);
    }
    if let Some(p) = proxy {
        let addr = url.address();
        let wire = format!("CONNECT {addr} HTTP/1.1\r\nHost: {addr}\r\n{}\r\n", auth_line("Proxy-Authorization", p));
        let head = link.io.write_all(wire.as_bytes()).and_then(|()| read_head(&mut link));
        let head = head.map_err(|e| net_err("프록시 연결 실패", e, timeout))?;
        let first = head.map(|(h, _)| parse_head(&h).map(|(f, _)| f).unwrap_or_default()).unwrap_or_default();
        if first.split_whitespace().nth(1) != Some("200") {
            return Err(err(format!("프록시가 {addr} 연결을 거절함: '{first}'")));
        }
    }
    link.io =
        tls_wrap(ConnIo(conn), &url.host).map_err(|m| crate::task::check_cancel().err().unwrap_or_else(|| err(m)))?;
    Ok(link)
}

fn auth_line(name: &str, url: &Url) -> String {
    let user = url.user.as_ref().map(|u| crate::stdlib::encoding::unpercent(u, false).unwrap_or_else(|_| u.clone()));
    user.map_or(String::new(), |u| {
        format!("{name}: Basic {}\r\n", crate::stdlib::encoding::base64(u.as_bytes(), false))
    })
}

fn request_bytes(req: &Request, plain_proxy: Option<&Url>) -> Vec<u8> {
    let has = |name: &str| header(&req.headers, name).is_some();
    let url = &req.url;
    let mut s = match plain_proxy {
        Some(p) => {
            let whole = format!("{}://{}{}", url.scheme(), url.authority(), url.target);
            format!("{} {whole} HTTP/1.1\r\n{}", req.method, auth_line("Proxy-Authorization", p))
        }
        None => format!("{} {} HTTP/1.1\r\n", req.method, url.target),
    };
    s.push_str(&format!("Host: {}\r\n", url.authority()));
    if !has("user-agent") {
        s.push_str(&format!("User-Agent: bang/{}\r\n", env!("CARGO_PKG_VERSION")));
    }
    if !has("accept") {
        s.push_str("Accept: */*\r\n");
    }
    if !has("authorization") {
        s.push_str(&auth_line("Authorization", url));
    }
    for (k, v) in &req.headers {
        // 연결과 본문 경계는 여기서 정한다
        if !["host", "connection", "content-length", "transfer-encoding"].contains(&&*k.to_ascii_lowercase()) {
            s.push_str(&format!("{k}: {v}\r\n"));
        }
    }
    if let Some(b) = req.body {
        s.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    s.push_str("\r\n");
    let mut wire = s.into_bytes();
    wire.extend_from_slice(req.body.unwrap_or(&[]));
    wire
}

/// 응답 머리가 이보다 길면 거절한다
const MAX_HEAD: usize = 256 << 10;

/// (머리, 머리 뒤에 딸려 온 바이트). 한 글자도 받지 못하고 끊겼으면 None. 100 Continue 같은 중간 응답은 건너뛴다.
fn read_head(link: &mut Link) -> std::io::Result<Option<(Vec<u8>, Vec<u8>)>> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        if let Some(end) = find(&raw, b"\r\n\r\n") {
            let rest = raw.split_off(end + 4);
            let interim = raw.get(9..12).is_some_and(|s| s[0] == b'1' && s != b"101");
            if !interim {
                return Ok(Some((raw, rest)));
            }
            raw = rest;
            continue;
        }
        if raw.len() > MAX_HEAD {
            return Err(std::io::Error::other("응답 헤더가 너무 김"));
        }
        match read(&mut *link.io, &mut buf)? {
            0 if raw.is_empty() => return Ok(None),
            0 => return Err(std::io::Error::other("헤더 완성 전 연결 종료")),
            n => raw.extend_from_slice(&buf[..n]),
        }
    }
}

impl Response {
    /// 본문을 받는 대로 넘긴다. sink가 false를 돌려주면 그만 받는다.
    pub fn read_body(&mut self, sink: &mut dyn FnMut(&[u8]) -> Result<bool, RuntimeError>) -> Result<(), RuntimeError> {
        let Some(mut link) = self.link.take() else { return Ok(()) };
        let mut buf = vec![0u8; 32 << 10];
        let mut piece = Vec::new();
        loop {
            piece.clear();
            self.body.decode(&mut piece).map_err(err)?;
            if !piece.is_empty() && !sink(&piece)? {
                return Ok(());
            }
            if self.body.done() {
                break;
            }
            match read(&mut *link.io, &mut buf) {
                Ok(0) => self.body.finish_on_eof().map_err(err)?,
                Ok(n) => self.body.raw.extend_from_slice(&buf[..n]),
                Err(e) => return Err(net_err("본문 수신 실패", e, self.timeout)),
            }
        }
        if self.keep && self.body.raw.is_empty() {
            put_idle(self.key.clone(), link);
        }
        Ok(())
    }

    /// 쓰지 않을 본문을 버린다 (짧으면 읽어서 연결을 살리고, 길면 끊는다).
    fn drain(&mut self) {
        let mut seen = 0;
        let _ = self.read_body(&mut |b| {
            seen += b.len();
            Ok(seen < 64 << 10)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let u = Url::parse("HTTPS://me:p%40@Example.com/a b/가?x={1}#frag").unwrap();
        assert_eq!((u.tls, &*u.host, u.port, u.user.as_deref()), (true, "example.com", 443, Some("me:p%40")));
        assert_eq!(u.target, "/a%20b/%EA%B0%80?x=%7B1%7D");
        assert_eq!(Url::parse("http://h?x=1").unwrap().to_string(), "http://h/?x=1");
        assert_eq!(Url::parse("http://[::1]:8080/a").unwrap().address(), "[::1]:8080");
        for bad in ["ftp://a/", "/a", "http://", "http://a:x/", "http://a b/", "http://a\r\nX: 1/"] {
            assert!(Url::parse(bad).is_err(), "{bad:?}");
        }
        // 줄바꿈으로 다른 요청을 끼워 넣을 수 없다
        assert_eq!(Url::parse("http://h/a\r\nX: 1").unwrap().target, "/a%0D%0AX:%201");
    }

    #[test]
    fn relative_redirects() {
        let u = Url::parse("http://h:81/a/b?q=1").unwrap();
        for (to, want) in [
            ("/c?x#f", "http://h:81/c?x"),
            ("c", "http://h:81/a/c"),
            ("../c/./d?y", "http://h:81/c/d?y"),
            ("../../../c", "http://h:81/c"),
            ("?z", "http://h:81/a/b?z"),
            ("//o/p", "http://o/p"),
            ("https://o", "https://o/"),
        ] {
            assert_eq!(u.join(to).unwrap().to_string(), want, "{to}");
        }
        assert!(u.join("ftp://x/").is_err());
    }

    #[test]
    fn no_proxy_rules() {
        let u = Url::parse("https://api.example.com/").unwrap();
        for yes in ["example.com", ".example.com", "*.example.com", "a.b, API.example.com", "*", "example.com:443"] {
            assert!(no_proxy(yes, &u), "{yes}");
        }
        for no in ["", "ample.com", "other.com", "example.com:80", "x.api.example.com"] {
            assert!(!no_proxy(no, &u), "{no}");
        }
    }
}
