//! 실행 한도 (Phase 69): `--max-time=10s`, `--max-memory=256m`.
//!
//! 한도를 넘으면 먼저 프로그램 전체를 취소한다 — 최상위 작업이 `limit` 에러로 멈추고, 되감기면서 자식 작업을
//! 취소·조인하고 `finally`를 실행한다. catch로는 잡을 수 없다. 그래도 끝나지 않으면(끊을 수 없는 일을 하는 중,
//! 정리 코드가 멈춤) 잠시 뒤 프로세스를 끝낸다.
//!
//! 메모리는 할당기가 센다. 한도를 정하지 않으면 할당마다 원자 변수 하나를 읽는 비용뿐이다.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use std::thread::Thread;
use std::time::Duration;

use crate::runtime::kind;
use crate::task::{self, TaskCtl};

/// 취소된 프로그램이 정리할 시간.
const GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Limits {
    pub time: Option<Duration>,
    pub memory: Option<usize>,
}

/// CLI 플래그 하나를 해석한다. 한도 플래그가 아니면 false.
pub fn parse_flag(l: &mut Limits, arg: &str) -> Result<bool, String> {
    if let Some(v) = arg.strip_prefix("--max-time=") {
        let units = [("ms", 1e-3), ("s", 1.0), ("m", 60.0), ("h", 3600.0)];
        let secs = amount(v, &units).ok_or_else(|| format!("'{arg}': 시간은 500ms, 10s, 2m, 1h처럼 적습니다"))?;
        l.time = Some(Duration::try_from_secs_f64(secs).map_err(|_| format!("'{arg}': 시간이 너무 큽니다"))?);
        return Ok(true);
    }
    if let Some(v) = arg.strip_prefix("--max-memory=") {
        const K: f64 = 1024.0;
        let units = [("kb", K), ("k", K), ("mb", K * K), ("m", K * K), ("gb", K * K * K), ("g", K * K * K)];
        let bytes = amount(v, &units).ok_or_else(|| format!("'{arg}': 메모리는 256m, 1g처럼 적습니다"))?;
        l.memory = Some(bytes as usize);
        return Ok(true);
    }
    if arg == "--max-time" || arg == "--max-memory" {
        return Err(format!("'{arg}' 뒤에 값이 필요합니다 (예: --max-time=10s, --max-memory=256m)"));
    }
    Ok(false)
}

/// "10s" → 10.0. 단위가 없으면 초 / 바이트.
fn amount(v: &str, units: &[(&str, f64)]) -> Option<f64> {
    let v = v.trim().to_ascii_lowercase();
    let (n, unit) = units.iter().find_map(|(u, k)| v.strip_suffix(u).map(|n| (n, *k))).unwrap_or((&v, 1.0));
    n.trim().parse::<f64>().ok().filter(|n| *n > 0.0 && n.is_finite()).map(|n| n * unit)
}

/// 한도를 켜고 프로그램의 최상위 작업을 돌려준다. 이 작업 안에서 프로그램을 실행해야 한다.
pub fn install(l: Limits) -> Arc<TaskCtl> {
    let root = TaskCtl::new();
    if let Some(d) = l.time {
        let r = root.clone();
        let msg = format!("실행 시간 한도({})를 넘음", show_time(d));
        let hard = msg.clone();
        // 프로그램이 끝날 때까지 살아 있어야 하는 타이머들이다
        std::mem::forget(task::after(d, move || r.stop(kind::LIMIT, msg)));
        std::mem::forget(task::after(d + GRACE, move || die(&hard)));
    }
    if let Some(max) = l.memory {
        let r = root.clone();
        let watcher = std::thread::Builder::new().name("bang-memory".into()).spawn(move || {
            while !OVER.load(Relaxed) {
                std::thread::park();
            }
            let msg = format!("메모리 한도({})를 넘음", show_size(max));
            r.stop(kind::LIMIT, msg.clone());
            std::thread::sleep(GRACE);
            die(&msg);
        });
        match watcher {
            Ok(h) => {
                let _ = WATCHER.set(h.thread().clone());
                LIMIT.store(max.max(1) as isize, Relaxed);
            }
            Err(e) => die(&format!("메모리 한도를 켤 수 없음: {e}")),
        }
    }
    root
}

fn die(msg: &str) -> ! {
    eprintln!("런타임 오류: {msg} (강제 종료)");
    std::process::exit(1)
}

fn show_time(d: Duration) -> String {
    match d.as_millis() {
        ms if ms % 1000 == 0 => format!("{}초", ms / 1000),
        ms => format!("{ms}ms"),
    }
}

fn show_size(n: usize) -> String {
    match n {
        n if n >= 1 << 30 && n % (1 << 30) == 0 => format!("{}GB", n >> 30),
        n if n >= 1 << 20 => format!("{}MB", n >> 20),
        n => format!("{}KB", n >> 10),
    }
}

// ── 메모리 세기 ─────────────────────────────────────────────────────────────

/// 0 = 한도 없음
static LIMIT: AtomicIsize = AtomicIsize::new(0);
static USED: AtomicIsize = AtomicIsize::new(0);
static OVER: AtomicBool = AtomicBool::new(false);
static WATCHER: OnceLock<Thread> = OnceLock::new();

/// 스레드가 모아 두었다가 한 번에 알리는 단위 (공용 변수를 두고 다투지 않게).
const BATCH: isize = 64 << 10;

thread_local! {
    static PENDING: Cell<isize> = const { Cell::new(0) };
}

/// 할당량을 세는 할당기. 실행 파일이 `#[global_allocator]`로 쓴다.
pub struct Counting;

#[inline(always)]
fn count(delta: isize) {
    if LIMIT.load(Relaxed) != 0 {
        record(delta);
    }
}

#[cold]
fn record(delta: isize) {
    // 스레드가 끝나는 중이면 세지 않는다
    let _ = PENDING.try_with(|p| {
        let v = p.get() + delta;
        if v.abs() < BATCH {
            return p.set(v);
        }
        p.set(0);
        let total = USED.fetch_add(v, Relaxed) + v;
        let max = LIMIT.load(Relaxed);
        if v <= 0 || total <= max {
            return;
        }
        // 할당기 안이라 아무 잠금도 잡을 수 없다 — 감시 스레드를 깨우기만 한다
        if !OVER.swap(true, Relaxed) {
            if let Some(w) = WATCHER.get() {
                w.unpark();
            }
        }
        // 취소를 기다릴 수 없을 만큼 빠르게 넘어서면 바로 끝낸다
        if total > max.saturating_add((max / 2).max(64 << 20)) {
            LIMIT.store(0, Relaxed);
            die(&format!("메모리 한도({})를 넘음", show_size(max as usize)));
        }
    });
}

// Safety: 모든 일을 System에 그대로 맡기고 크기만 센다.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        count(l.size() as isize);
        System.alloc(l)
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        count(l.size() as isize);
        System.alloc_zeroed(l)
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        count(-(l.size() as isize));
        System.dealloc(p, l)
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        count(new as isize - l.size() as isize);
        System.realloc(p, l, new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flags() {
        let parse = |a: &str| {
            let mut l = Limits::default();
            parse_flag(&mut l, a).map(|used| (used, l))
        };
        let time = |ms| Limits { time: Some(Duration::from_millis(ms)), memory: None };
        assert_eq!(parse("--max-time=500ms"), Ok((true, time(500))));
        assert_eq!(parse("--max-time=1.5s"), Ok((true, time(1500))));
        assert_eq!(parse("--max-time=2m"), Ok((true, time(120_000))));
        assert_eq!(parse("--max-time=3"), Ok((true, time(3000))));
        assert_eq!(parse("--max-memory=256m"), Ok((true, Limits { time: None, memory: Some(256 << 20) })));
        assert_eq!(parse("--max-memory=1GB"), Ok((true, Limits { time: None, memory: Some(1 << 30) })));
        assert_eq!(parse("app.bang"), Ok((false, Limits::default())));
        for bad in
            ["--max-time", "--max-time=", "--max-time=abc", "--max-time=-1s", "--max-memory=0", "--max-time=1e300h"]
        {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
