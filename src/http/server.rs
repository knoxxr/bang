//! HTTP/1.1 서버 (Phase 71): `http_serve`의 몸통.
//!
//! 이벤트 루프 하나가 모든 연결을 지켜보며 요청을 **끝까지 받은 뒤에** 처리기를 작업 풀에 맡긴다. 그래서 느린
//! 클라이언트나 놀고 있는 keep-alive 연결은 스레드를 차지하지 않는다. 응답은 처리한 작업이 직접 쓰고,
//! 연결은 다시 루프로 돌아온다.
//!
//! 멈출 때(취소)는 새 연결을 받지 않고, 처리 중인 요청이 끝나기를 `grace`까지 기다린다.

use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use polling::{Event, Events, Poller};

use super::{find, has_token, header, is_token, parse_head, reason, BodyDecoder, Framing, Headers};
use crate::conn::Conn;
use crate::runtime::RuntimeError;
use crate::task::{self, Poke, TaskCtl};

#[derive(Debug, Clone)]
pub struct Config {
    /// 본문 상한 (바이트)
    pub max_body: usize,
    /// 동시에 처리할 요청 수 — 넘으면 줄을 선다
    pub concurrency: usize,
    /// 요청 하나를 다 받을 때까지의 시한
    pub read_timeout: Duration,
    /// 다음 요청을 기다리는 시한 (keep-alive)
    pub idle_timeout: Duration,
    /// 멈출 때 처리 중인 요청을 기다리는 시간
    pub grace: Duration,
}

/// 요청 머리 상한
const MAX_HEAD: usize = 64 << 10;
/// 응답을 쓰는 동안 상대가 읽지 않으면 이만큼만 기다린다
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// 거절한 뒤 상대가 보내던 것을 마저 받아 주는 시간 (바로 끊으면 응답이 전달되지 않을 수 있다)
const LINGER: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub struct Request {
    pub method: String,
    /// 요청 줄의 주소 그대로
    pub target: String,
    pub headers: Headers,
    pub body: Vec<u8>,
    pub peer: String,
    keep_alive: bool,
    /// HTTP/1.0 — chunked를 모른다
    old: bool,
}

/// 요청을 처리하는 함수: 이 작업의 제어 상태, 요청, 응답을 쓸 곳.
pub type Handler = dyn Fn(Arc<TaskCtl>, &Request, &mut Responder) + Send + Sync;

// ── 요청 받기 ───────────────────────────────────────────────────────────────

/// 받는 중인 요청.
#[derive(Default)]
struct Incoming {
    buf: Vec<u8>,
    /// 머리를 받았으면 본문을 받는 중
    body: Option<(Request, BodyDecoder)>,
}

enum Step {
    /// 더 받아야 한다
    More,
    /// 본문을 보내도 된다고 알려 줘야 한다 (Expect: 100-continue)
    Continue,
    Ready(Request),
    Reject(u16, &'static str),
}

impl Incoming {
    fn is_idle(&self) -> bool {
        self.buf.is_empty() && self.body.is_none()
    }

    fn step(&mut self, cfg: &Config, peer: &str) -> Step {
        if self.body.is_none() {
            // 요청 사이의 빈 줄은 건너뛴다 (RFC 9112 2.2)
            while self.buf.starts_with(b"\r\n") {
                self.buf.drain(..2);
            }
            let Some(end) = find(&self.buf, b"\r\n\r\n") else {
                return if self.buf.len() > MAX_HEAD {
                    Step::Reject(431, "요청 헤더가 너무 김")
                } else {
                    Step::More
                };
            };
            if end > MAX_HEAD {
                return Step::Reject(431, "요청 헤더가 너무 김");
            }
            let rest = self.buf.split_off(end + 4);
            let head = std::mem::replace(&mut self.buf, rest);
            let (req, framing) = match read_head(&head[..end], cfg, peer) {
                Ok(r) => r,
                Err((status, why)) => return Step::Reject(status, why),
            };
            let wants_go = framing != Framing::Empty
                && self.buf.is_empty()
                && has_token(header(&req.headers, "expect"), "100-continue");
            self.body = Some((req, BodyDecoder::new(framing, std::mem::take(&mut self.buf))));
            if wants_go {
                return Step::Continue;
            }
        }
        let Some((req, dec)) = &mut self.body else { return Step::More };
        dec.raw.append(&mut self.buf);
        if dec.decode(&mut req.body).is_err() {
            return Step::Reject(400, "본문의 chunked 표기가 잘못됨");
        }
        if req.body.len() > cfg.max_body {
            return Step::Reject(413, "본문이 너무 큼");
        }
        match self.body.take() {
            Some((req, dec)) if dec.done() => {
                self.buf = dec.raw; // 이어서 온 다음 요청
                Step::Ready(req)
            }
            unfinished => {
                self.body = unfinished;
                Step::More
            }
        }
    }
}

fn read_head(raw: &[u8], cfg: &Config, peer: &str) -> Result<(Request, Framing), (u16, &'static str)> {
    let bad = |_| (400, "요청 헤더가 잘못됨");
    let (first, headers) = parse_head(raw).map_err(bad)?;
    let mut words = first.split(' ');
    let (method, target, version) = match (words.next(), words.next(), words.next(), words.next()) {
        (Some(m), Some(t), Some(v), None) if is_token(m) => (m, t, v),
        _ => return Err((400, "요청 줄이 잘못됨")),
    };
    // 프록시처럼 전체 주소로 부르는 것도 받는다
    let target = match target.split_once("://") {
        Some((_, rest)) if !target.starts_with('/') => rest.find('/').map_or("/", |i| &rest[i..]),
        _ => target,
    };
    if !target.starts_with('/') && target != "*" {
        return Err((400, "요청 주소가 잘못됨"));
    }
    let old = match version {
        "HTTP/1.1" => false,
        "HTTP/1.0" => true,
        _ => return Err((505, "HTTP/1.1만 받음")),
    };
    // 본문의 끝을 서로 다르게 볼 수 있는 요청은 거절한다 (request smuggling)
    let lengths: Vec<&str> =
        headers.iter().filter(|(k, _)| k == "content-length").flat_map(|(_, v)| v.split(',')).map(str::trim).collect();
    let framing = match (header(&headers, "transfer-encoding"), lengths.first()) {
        (Some(_), Some(_)) => return Err((400, "Content-Length와 Transfer-Encoding이 함께 옴")),
        (Some(te), None) if te.eq_ignore_ascii_case("chunked") && !old => Framing::Chunked,
        (Some(_), None) => return Err((501, "모르는 Transfer-Encoding")),
        (None, Some(n)) => {
            let ok = n.bytes().all(|b| b.is_ascii_digit()) && lengths.iter().all(|x| x == n);
            match n.parse::<usize>().ok().filter(|_| ok) {
                Some(0) => Framing::Empty,
                Some(n) if n > cfg.max_body => return Err((413, "본문이 너무 큼")),
                Some(n) => Framing::Length(n),
                None => return Err((400, "Content-Length가 잘못됨")),
            }
        }
        (None, None) => Framing::Empty,
    };
    let conn = header(&headers, "connection");
    let keep_alive = if old { has_token(conn, "keep-alive") } else { !has_token(conn, "close") };
    let (method, target) = (method.to_string(), target.to_string());
    Ok((Request { method, target, headers, body: Vec::new(), peer: peer.to_string(), keep_alive, old }, framing))
}

// ── 응답 쓰기 ───────────────────────────────────────────────────────────────

/// 요청 하나에 대한 응답을 쓴다.
pub struct Responder {
    conn: Arc<Conn>,
    /// HEAD 요청이면 본문은 보내지 않는다
    head_only: bool,
    old: bool,
    keep_alive: bool,
    /// 응답을 시작했는가
    pub started: bool,
}

impl Responder {
    fn head(&self, status: u16, headers: &[(String, String)], length: Option<usize>) -> Vec<u8> {
        let mut s = format!("HTTP/1.1 {status} {}\r\n", reason(status));
        for (k, v) in headers {
            // 본문의 경계와 연결은 서버가 정한다
            if !["content-length", "transfer-encoding", "connection"].contains(&&*k.to_ascii_lowercase()) {
                s.push_str(&format!("{k}: {v}\r\n"));
            }
        }
        if header(headers, "date").is_none() {
            let now = crate::stdlib::time::now_ms();
            let date = crate::stdlib::time::format(now, "%a, %d %b %Y %H:%M:%S GMT", 0).unwrap_or_default();
            s.push_str(&format!("Date: {date}\r\n"));
        }
        match length {
            _ if matches!(status, 100..=199 | 204 | 304) => {}
            Some(n) => s.push_str(&format!("Content-Length: {n}\r\n")),
            None if self.old => {}
            None => s.push_str("Transfer-Encoding: chunked\r\n"),
        }
        s.push_str(if self.keep_alive { "Connection: keep-alive\r\n" } else { "Connection: close\r\n" });
        s.push_str("\r\n");
        s.into_bytes()
    }

    fn begin(&mut self, headers: &[(String, String)]) {
        self.started = true;
        if has_token(header(headers, "connection"), "close") {
            self.keep_alive = false;
        }
        self.conn.set_write_timeout(Some(WRITE_TIMEOUT));
    }

    fn write(&mut self, data: &[u8]) -> std::io::Result<()> {
        let r = self.conn.write_all(data);
        if r.is_err() {
            self.keep_alive = false;
        }
        r
    }

    pub fn send(&mut self, status: u16, headers: &[(String, String)], body: &[u8]) -> std::io::Result<()> {
        self.begin(headers);
        let empty = self.head_only || matches!(status, 204 | 304);
        let mut wire = self.head(status, headers, Some(body.len()));
        // 짧은 응답은 한 번에 보낸다
        match empty {
            true => self.write(&wire),
            false if body.len() <= 64 << 10 => {
                wire.extend_from_slice(body);
                self.write(&wire)
            }
            false => {
                self.write(&wire)?;
                self.write(body)
            }
        }
    }

    /// 파일의 [from, from+len)을 보낸다.
    pub fn send_file(
        &mut self,
        status: u16,
        headers: &[(String, String)],
        file: &mut std::fs::File,
        len: u64,
    ) -> std::io::Result<()> {
        self.begin(headers);
        let head = self.head(status, headers, Some(len as usize));
        self.write(&head)?;
        let mut left = if self.head_only { 0 } else { len };
        let mut buf = vec![0u8; 256 << 10];
        while left > 0 {
            let want = buf.len().min(left as usize);
            let n = file.read(&mut buf[..want])?;
            if n == 0 {
                self.keep_alive = false; // 보내는 사이에 파일이 짧아졌다
                return Err(ErrorKind::UnexpectedEof.into());
            }
            self.write(&buf[..n])?;
            left -= n as u64;
        }
        Ok(())
    }

    /// 길이를 모르는 본문을 시작한다. 조각은 `Stream`으로 보낸다. HEAD면 None.
    pub fn stream(&mut self, status: u16, headers: &[(String, String)]) -> std::io::Result<Option<Stream>> {
        self.begin(headers);
        if self.old {
            self.keep_alive = false; // 끊는 것으로 끝을 알린다
        }
        let head = self.head(status, headers, None);
        self.write(&head)?;
        let stream = Stream { conn: self.conn.clone(), chunked: !self.old, state: Mutex::new(StreamState::Open) };
        Ok((!self.head_only).then_some(stream))
    }

    pub fn end_stream(&mut self, s: &Stream) {
        if !s.finish() {
            self.keep_alive = false;
        }
    }

    /// 응답을 다 보내지 못했다 — 연결을 끊어 상대가 알게 한다.
    pub fn abort(&mut self) {
        self.keep_alive = false;
    }
}

#[derive(PartialEq, Clone, Copy)]
enum StreamState {
    Open,
    Broken,
    Closed,
}

/// 흘려 보내는 본문. 여러 작업이 함께 써도 조각이 섞이지 않는다.
pub struct Stream {
    conn: Arc<Conn>,
    chunked: bool,
    state: Mutex<StreamState>,
}

impl Stream {
    pub fn put(&self, data: &[u8]) -> std::io::Result<()> {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if *st != StreamState::Open {
            return Err(ErrorKind::BrokenPipe.into());
        }
        if data.is_empty() {
            return Ok(()); // 빈 조각은 chunked에서 끝을 뜻한다
        }
        let r = if self.chunked {
            let mut wire = format!("{:x}\r\n", data.len()).into_bytes();
            wire.extend_from_slice(data);
            wire.extend_from_slice(b"\r\n");
            self.conn.write_all(&wire)
        } else {
            self.conn.write_all(data)
        };
        if r.is_err() {
            *st = StreamState::Broken;
        }
        r
    }

    /// 상대가 연결을 끊었는가
    pub fn is_broken(&self) -> bool {
        *self.state.lock().unwrap_or_else(|p| p.into_inner()) == StreamState::Broken
    }

    /// 본문을 정상으로 끝낸다. 그 뒤의 put은 에러다.
    fn finish(&self) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let open = std::mem::replace(&mut *st, StreamState::Closed) == StreamState::Open;
        open && (!self.chunked || self.conn.write_all(b"0\r\n\r\n").is_ok())
    }
}

// ── 이벤트 루프 ─────────────────────────────────────────────────────────────

struct Waker(Poller);

impl Poke for Waker {
    fn poke(&self) {
        let _ = self.0.notify();
    }
}

/// 루프가 지켜보는 연결.
struct Seat {
    conn: Arc<Conn>,
    peer: String,
    incoming: Incoming,
    deadline: Instant,
    /// 거절하고 닫는 중 — 오는 것은 버린다
    closing: bool,
}

struct Job {
    conn: Arc<Conn>,
    peer: String,
    rest: Incoming,
    req: Request,
}

/// 더 쓸 연결: 연결, 상대 주소, 이어서 온 바이트.
type Returned = (Arc<Conn>, String, Incoming);

/// 처리를 마친 작업의 번호와, 그 작업이 돌려준 연결.
type Finished = Mutex<Vec<(usize, Option<Returned>)>>;

const LISTENER: usize = 0;

struct Server<'a> {
    cfg: &'a Config,
    waker: Arc<Waker>,
    handler: Arc<Handler>,
    finished: Arc<Finished>,
    seats: HashMap<usize, Seat>,
    queue: VecDeque<Job>,
    active: HashMap<usize, Arc<TaskCtl>>,
    next: usize,
}

/// 취소될 때까지 요청을 받는다. 돌아올 때는 맡긴 처리기가 모두 끝나 있다.
pub fn serve(listener: &TcpListener, cfg: &Config, handler: Arc<Handler>) -> std::io::Result<RuntimeError> {
    let waker = Arc::new(Waker(Poller::new()?));
    // Safety: 등록한 소켓은 버리기 전에 반드시 delete한다 (아래 unwatch).
    unsafe { waker.0.add(listener, Event::readable(LISTENER))? };
    let _wake_on_cancel = task::on_cancel(waker.clone());
    let _blocked = crate::scheduler::blocking();
    let mut s = Server {
        cfg,
        waker: waker.clone(),
        handler,
        finished: Arc::default(),
        seats: HashMap::new(),
        queue: VecDeque::new(),
        active: HashMap::new(),
        next: LISTENER + 1,
    };
    let r = s.run(listener);
    let _ = waker.0.delete(listener);
    let keys: Vec<usize> = s.seats.keys().copied().collect();
    for k in keys {
        s.unwatch(k);
    }
    r
}

impl Server<'_> {
    fn run(&mut self, listener: &TcpListener) -> std::io::Result<RuntimeError> {
        const TICK: Duration = Duration::from_millis(500);
        let mut events = Events::new();
        let mut next_sweep = Instant::now() + TICK;
        // 멈추라는 말을 들은 뒤: (까닭, 처리 중인 요청을 기다리는 시한)
        let mut stopping: Option<(RuntimeError, Instant)> = None;
        let mut listening = true;
        loop {
            if stopping.is_none() {
                if let Err(why) = task::check_cancel() {
                    stopping = Some((why, Instant::now() + self.cfg.grace));
                    let _ = self.waker.0.delete(listener);
                    // 받는 중이던 요청은 처리하지 않는다
                    self.queue.clear();
                    let keys: Vec<usize> = self.seats.keys().copied().collect();
                    keys.into_iter().for_each(|k| drop(self.unwatch(k)));
                }
            }
            let done = std::mem::take(&mut *self.finished.lock().unwrap_or_else(|p| p.into_inner()));
            for (id, back) in done {
                self.active.remove(&id);
                if let Some((conn, peer, incoming)) = back.filter(|_| stopping.is_none()) {
                    self.watch(conn, peer, incoming);
                }
            }
            if let Some((why, until)) = stopping.take() {
                if self.active.is_empty() {
                    return Ok(why);
                }
                if Instant::now() >= until {
                    self.active.values().for_each(|c| c.cancel());
                }
                stopping = Some((why, until));
            }
            while self.active.len() < self.cfg.concurrency {
                let Some(job) = self.queue.pop_front() else { break };
                self.start(job);
            }
            let now = Instant::now();
            let busy = !self.seats.is_empty() || !listening || stopping.is_some();
            events.clear();
            match self.waker.0.wait(&mut events, busy.then(|| next_sweep.saturating_duration_since(now))) {
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                r => drop(r?),
            }
            for ev in events.iter() {
                if ev.key == LISTENER {
                    // 파일 수 한도 같은 까닭으로 받지 못하면 잠시 쉰다
                    listening = self.accept(listener);
                    if listening {
                        self.waker.0.modify(listener, Event::readable(LISTENER))?;
                    }
                } else {
                    self.readable(ev.key);
                }
            }
            let now = Instant::now();
            if now >= next_sweep {
                next_sweep = now + TICK;
                self.sweep(now);
                if !listening && stopping.is_none() {
                    listening = true;
                    self.waker.0.modify(listener, Event::readable(LISTENER))?;
                }
            }
        }
    }

    fn accept(&mut self, listener: &TcpListener) -> bool {
        loop {
            match listener.accept() {
                Ok((s, peer)) => {
                    if let Ok(c) = Conn::new(s) {
                        self.watch(Arc::new(c), peer.to_string(), Incoming::default());
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return true,
                Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::ConnectionAborted) => {}
                Err(_) => return false,
            }
        }
    }

    /// 연결을 지켜본다. 이미 와 있는 요청이 있으면 바로 처리한다.
    fn watch(&mut self, conn: Arc<Conn>, peer: String, incoming: Incoming) {
        let key = self.next;
        self.next += 1;
        let limit = if incoming.is_idle() { self.cfg.idle_timeout } else { self.cfg.read_timeout };
        // Safety: 자리를 비울 때(unwatch) 반드시 delete한다.
        if unsafe { self.waker.0.add(conn.socket(), Event::none(key)) }.is_err() {
            return;
        }
        self.seats.insert(key, Seat { conn, peer, incoming, deadline: Instant::now() + limit, closing: false });
        self.advance(key);
    }

    fn unwatch(&mut self, key: usize) -> Option<Seat> {
        let seat = self.seats.remove(&key)?;
        let _ = self.waker.0.delete(seat.conn.socket());
        Some(seat)
    }

    /// 읽을 것이 있다.
    fn readable(&mut self, key: usize) {
        let Some(seat) = self.seats.get_mut(&key) else { return };
        let mut buf = [0u8; 64 << 10];
        match seat.conn.socket().read(&mut buf) {
            Ok(0) => drop(self.unwatch(key)),
            Ok(n) => {
                if !seat.closing {
                    if seat.incoming.is_idle() {
                        seat.deadline = Instant::now() + self.cfg.read_timeout;
                    }
                    seat.incoming.buf.extend_from_slice(&buf[..n]);
                }
                self.advance(key);
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => self.arm(key),
            Err(_) => drop(self.unwatch(key)),
        }
    }

    fn arm(&mut self, key: usize) {
        let ok =
            self.seats.get(&key).is_some_and(|s| self.waker.0.modify(s.conn.socket(), Event::readable(key)).is_ok());
        if !ok {
            self.unwatch(key);
        }
    }

    /// 받은 만큼 해석한다.
    fn advance(&mut self, key: usize) {
        loop {
            let Some(seat) = self.seats.get_mut(&key) else { return };
            if seat.closing {
                return self.arm(key);
            }
            match seat.incoming.step(self.cfg, &seat.peer) {
                Step::More => return self.arm(key),
                Step::Continue => {
                    let _ = seat.conn.socket().write(b"HTTP/1.1 100 Continue\r\n\r\n");
                }
                Step::Ready(req) => {
                    if let Some(Seat { conn, peer, incoming, .. }) = self.unwatch(key) {
                        self.queue.push_back(Job { conn, peer, rest: incoming, req });
                    }
                    return;
                }
                Step::Reject(status, why) => {
                    seat.reject(status, why);
                    return self.arm(key);
                }
            }
        }
    }

    /// 시한이 지난 연결을 닫는다.
    fn sweep(&mut self, now: Instant) {
        let late: Vec<usize> = self.seats.iter().filter(|(_, s)| s.deadline <= now).map(|(k, _)| *k).collect();
        for k in late {
            match self.seats.get_mut(&k) {
                Some(s) if !s.closing && !s.incoming.is_idle() => s.reject(408, "요청을 다 받지 못함"),
                _ => drop(self.unwatch(k)),
            }
        }
    }

    fn start(&mut self, job: Job) {
        let id = self.next;
        self.next += 1;
        let ctl = TaskCtl::new();
        self.active.insert(id, ctl.clone());
        let (handler, finished, waker) = (self.handler.clone(), self.finished.clone(), self.waker.clone());
        crate::scheduler::global().spawn_task(move || {
            let Job { conn, peer, rest, req } = job;
            let mut out = Responder {
                conn: conn.clone(),
                head_only: req.method == "HEAD",
                old: req.old,
                keep_alive: req.keep_alive,
                started: false,
            };
            // 처리기가 무너져도 서버는 계속 돌고, 루프가 이 작업을 영원히 기다리지 않는다
            let run = std::panic::AssertUnwindSafe(|| handler(ctl, &req, &mut out));
            let ok = std::panic::catch_unwind(run).is_ok() && out.started;
            let back = (ok && out.keep_alive).then_some((conn, peer, rest));
            finished.lock().unwrap_or_else(|p| p.into_inner()).push((id, back));
            waker.poke();
        });
    }
}

impl Seat {
    /// 거절하는 응답을 보내고 닫기 시작한다.
    fn reject(&mut self, status: u16, why: &str) {
        let body = format!("{status} {}: {why}\n", reason(status));
        let head = format!(
            "HTTP/1.1 {status} {}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            reason(status),
            body.len()
        );
        let _ = self.conn.socket().write(&[head.as_bytes(), body.as_bytes()].concat());
        let _ = self.conn.socket().shutdown(std::net::Shutdown::Write);
        self.closing = true;
        self.deadline = Instant::now() + LINGER;
        self.incoming = Incoming::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        let s = Duration::from_secs(5);
        Config { max_body: 100, concurrency: 4, read_timeout: s, idle_timeout: s, grace: s }
    }

    /// 나눠 넣어도 결과가 같은지 보면서 끝까지 해석한다.
    fn parse(wire: &str) -> Vec<String> {
        let one = |cut: usize| {
            let (mut inc, mut out) = (Incoming::default(), Vec::new());
            let (a, b) = wire.as_bytes().split_at(cut);
            for piece in [a, b] {
                inc.buf.extend_from_slice(piece);
                loop {
                    match inc.step(&cfg(), "p") {
                        Step::More => break,
                        Step::Continue => {}
                        Step::Reject(s, _) => {
                            out.push(s.to_string());
                            return out;
                        }
                        Step::Ready(r) => {
                            let body = String::from_utf8(r.body).unwrap();
                            out.push(format!("{} {} {body} {}", r.method, r.target, r.keep_alive));
                        }
                    }
                }
            }
            out
        };
        let whole = one(wire.len());
        // 짧은 요청은 모든 자리에서, 긴 요청은 앞뒤 100자리와 고르게 뽑은 자리에서 나눈다
        let (n, every) = (wire.len(), wire.len() / 100 + 1);
        for cut in (0..n).filter(|c| *c < 100 || n - c < 100 || c % every == 0) {
            assert_eq!(one(cut), whole, "{cut}에서 나눔: {wire:?}");
        }
        whole
    }

    #[test]
    fn requests_parse_in_any_split_and_pipeline() {
        assert_eq!(
            parse("\r\nGET /a?b HTTP/1.1\r\nHost: x\r\n\r\nPOST / HTTP/1.1\r\nContent-Length: 3\r\n\r\nabcPUT http://h/p HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n0\r\n\r\nGET / HTTP/1.0\r\n\r\n"),
            ["GET /a?b  true", "POST / abc true", "PUT /p hi true", "GET /  false"]
        );
    }

    #[test]
    fn ambiguous_or_oversized_requests_are_rejected() {
        for (wire, want) in [
            ("GET / HTTP/1.1\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n", "400"),
            ("GET / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n", "400"),
            ("GET / HTTP/1.1\r\nContent-Length: +1\r\n\r\n", "400"),
            ("GET / HTTP/1.1\r\nTransfer-Encoding: gzip, chunked\r\n\r\n", "501"),
            ("GET  / HTTP/1.1\r\n\r\n", "400"),
            ("GET a HTTP/1.1\r\n\r\n", "400"),
            ("GET / HTTP/2.0\r\n\r\n", "505"),
            ("GET / HTTP/1.1\r\n x: y\r\n\r\n", "400"),
            ("GET / HTTP/1.1\r\nHost : y\r\n\r\n", "400"),
            ("POST / HTTP/1.1\r\nContent-Length: 101\r\n\r\n", "413"),
        ] {
            assert_eq!(parse(wire), [want], "{wire:?}");
        }
        let big = format!("POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n65\r\n{}\r\n", "a".repeat(101));
        assert_eq!(parse(&big), ["413"]);
        assert_eq!(parse(&format!("GET / HTTP/1.1\r\nA: {}", "a".repeat(70 << 10)))[..1], ["431"]);
    }
}
