//! 끊을 수 있는 소켓 I/O (Phase 69).
//!
//! bang의 소켓은 모두 논블로킹이다. 읽을 것이 없으면(WouldBlock) 이 스레드의 폴러로 준비될 때까지 기다리는데,
//! 그 대기는 취소(`cancel`·`timeout`)가 폴러를 두드려 깨울 수 있다. 연결 자체는 건드리지 않으므로
//! `timeout`으로 읽기를 그만둔 뒤에도 같은 연결을 계속 쓸 수 있다.
//!
//! 읽기와 쓰기가 잠금을 나눠 갖지 않아 한 작업이 읽는 동안 다른 작업이 쓸 수 있다.

use std::cell::RefCell;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use polling::{AsRawSource, AsSource, Event, Events, Poller};

use crate::task::{self, Poke};

struct Waker(Poller);

impl Poke for Waker {
    fn poke(&self) {
        let _ = self.0.notify();
    }
}

thread_local! {
    static WAKER: RefCell<Option<Arc<Waker>>> = const { RefCell::new(None) };
}

fn waker() -> io::Result<Arc<Waker>> {
    WAKER.with(|w| {
        let mut w = w.borrow_mut();
        if let Some(w) = &*w {
            return Ok(w.clone());
        }
        let new = Arc::new(Waker(Poller::new()?));
        *w = Some(new.clone());
        Ok(new)
    })
}

/// 소켓이 준비될 때까지 기다린다. 시한이 지나면 TimedOut, 작업이 취소되면 Interrupted.
/// (취소는 부른 쪽이 `task::check_cancel`로 제 까닭을 붙여 알린다.)
pub(crate) fn wait_ready<S: AsSource>(s: &S, write: bool, limit: Option<Duration>) -> io::Result<()>
where
    for<'a> &'a S: AsRawSource,
{
    let deadline = limit.map(|d| Instant::now() + d);
    let w = waker()?;
    let _waiting = task::waiting_on(w.clone());
    let event = if write { Event::writable(1) } else { Event::readable(1) };
    // Safety: 함수를 떠나기 전에 반드시 등록을 지운다 (아래 delete).
    unsafe { w.0.add(s, event)? };
    let mut events = Events::new();
    let r = loop {
        if task::check_cancel().is_err() {
            break Err(ErrorKind::Interrupted.into());
        }
        let left = deadline.map(|t| t.saturating_duration_since(Instant::now()));
        events.clear();
        if let Err(e) = w.0.wait(&mut events, left) {
            break Err(e);
        }
        if !events.is_empty() {
            break Ok(());
        }
        if left.is_some_and(|d| d.is_zero()) {
            break Err(ErrorKind::TimedOut.into());
        }
    };
    let _ = w.0.delete(s);
    r
}

/// TCP 연결.
#[derive(Debug)]
pub struct Conn {
    stream: TcpStream,
    /// 한 번의 읽기·쓰기가 기다리는 상한 (밀리초, 0 = 무제한)
    read_ms: AtomicU64,
    write_ms: AtomicU64,
}

fn limit(ms: &AtomicU64) -> Option<Duration> {
    Some(ms.load(Ordering::Relaxed)).filter(|n| *n > 0).map(Duration::from_millis)
}

impl Conn {
    pub fn new(stream: TcpStream) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        let _ = stream.set_nodelay(true);
        Ok(Self { stream, read_ms: AtomicU64::new(0), write_ms: AtomicU64::new(0) })
    }

    pub fn set_read_timeout(&self, d: Option<Duration>) {
        self.read_ms.store(d.map_or(0, |d| d.as_millis().max(1) as u64), Ordering::Relaxed);
    }

    pub fn set_write_timeout(&self, d: Option<Duration>) {
        self.write_ms.store(d.map_or(0, |d| d.as_millis().max(1) as u64), Ordering::Relaxed);
    }

    /// 한 번 읽는다. 0이면 상대가 닫았다.
    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match (&self.stream).read(buf) {
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    wait_ready(&self.stream, false, limit(&self.read_ms))?;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                r => return r,
            }
        }
    }

    pub fn write_all(&self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            let n = self.write_some(data)?;
            data = &data[n..];
        }
        Ok(())
    }

    fn write_some(&self, data: &[u8]) -> io::Result<usize> {
        loop {
            match (&self.stream).write(data) {
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    wait_ready(&self.stream, true, limit(&self.write_ms))?;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                r => return r,
            }
        }
    }

    /// 기다리지 않고 읽는다 (서버의 이벤트 루프용).
    pub(crate) fn socket(&self) -> &TcpStream {
        &self.stream
    }

    /// 놀고 있는 연결이 멀쩡한가: 상대가 끊지 않았고, 뜻밖에 와 있는 것도 없다.
    pub(crate) fn is_quiet(&self) -> bool {
        matches!(self.stream.peek(&mut [0]), Err(e) if e.kind() == ErrorKind::WouldBlock)
    }

    pub fn close(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    pub fn peer(&self) -> Option<String> {
        self.stream.peer_addr().ok().map(|a| a.to_string())
    }
}

/// `Read`/`Write`를 요구하는 쪽(TLS)에 빌려 주는 손잡이.
#[derive(Clone)]
pub struct ConnIo(pub Arc<Conn>);

impl Read for ConnIo {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for ConnIo {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write_some(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// 듣기 시작한다. accept가 논블로킹 소켓을 전제로 하므로 여기서 만든다.
pub fn listen(addr: &str) -> io::Result<TcpListener> {
    let l = TcpListener::bind(addr)?;
    l.set_nonblocking(true)?;
    Ok(l)
}

/// 다음 연결을 기다린다.
pub fn accept(l: &TcpListener) -> io::Result<Conn> {
    loop {
        match l.accept() {
            Ok((s, _)) => return Conn::new(s),
            Err(e) if e.kind() == ErrorKind::WouldBlock => wait_ready(l, false, None)?,
            // 받기 전에 상대가 끊은 연결은 건너뛴다
            Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::ConnectionAborted) => {}
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::task::TaskCtl;

    fn pair() -> (Conn, Conn) {
        let l = listen("127.0.0.1:0").unwrap();
        let c = Conn::new(TcpStream::connect(l.local_addr().unwrap()).unwrap()).unwrap();
        (c, accept(&l).unwrap())
    }

    #[test]
    fn read_times_out_and_the_connection_stays_usable() {
        let (a, b) = pair();
        a.set_read_timeout(Some(Duration::from_millis(30)));
        let mut buf = [0u8; 16];
        assert_eq!(a.read(&mut buf).unwrap_err().kind(), ErrorKind::TimedOut);
        b.write_all(b"hi").unwrap();
        assert_eq!(a.read(&mut buf).unwrap(), 2);
    }

    #[test]
    fn cancel_interrupts_a_blocked_read() {
        let (a, b) = pair();
        let ctl = TaskCtl::new();
        let c2 = ctl.clone();
        let t0 = Instant::now();
        let h = std::thread::spawn(move || {
            let _e = task::enter(c2);
            let r = a.read(&mut [0u8; 16]).unwrap_err().kind();
            (r, a)
        });
        std::thread::sleep(Duration::from_millis(50));
        ctl.cancel();
        let (kind, a) = h.join().unwrap();
        assert_eq!(kind, ErrorKind::Interrupted);
        assert!(t0.elapsed() < Duration::from_secs(5));
        b.write_all(b"ok").unwrap();
        assert_eq!(a.read(&mut [0u8; 16]).unwrap(), 2);
    }

    #[test]
    fn reads_and_writes_do_not_block_each_other() {
        let (a, b) = pair();
        let a = Arc::new(a);
        let a2 = a.clone();
        let h = std::thread::spawn(move || a2.read(&mut [0u8; 16]).unwrap());
        std::thread::sleep(Duration::from_millis(30));
        a.write_all(b"question").unwrap();
        let mut buf = [0u8; 16];
        assert_eq!(b.read(&mut buf).unwrap(), 8);
        b.write_all(b"answer").unwrap();
        assert_eq!(h.join().unwrap(), 6);
    }

    #[test]
    fn large_writes_wait_for_the_reader() {
        let (a, b) = pair();
        let data = vec![7u8; 4 << 20];
        let h = std::thread::spawn(move || a.write_all(&data).is_ok());
        let (mut total, mut buf) = (0, vec![0u8; 65536]);
        while total < 4 << 20 {
            total += b.read(&mut buf).unwrap();
        }
        assert!(h.join().unwrap());
    }
}
