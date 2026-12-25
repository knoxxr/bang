//! 종료 신호 (Phase 71): Ctrl-C와 SIGTERM은 프로그램의 최상위 작업을 취소한다.
//!
//! 취소된 프로그램은 자식 작업을 취소·조인하고 `finally`를 실행한 뒤 끝난다 (`http_serve`는 처리 중인 요청을
//! 마저 끝낸다). 신호가 한 번 더 오면 정리를 기다리지 않고 바로 끝낸다. 종료 코드는 128 + 신호 번호.

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;

use crate::runtime::kind;
use crate::task::TaskCtl;

/// 받은 신호 번호 (0 = 없음)
static GOT: AtomicI32 = AtomicI32::new(0);

/// 신호를 받아 끝나는 중이면 그 종료 코드.
pub fn exit_code() -> Option<i32> {
    match GOT.load(Ordering::SeqCst) {
        0 => None,
        n => Some(128 + n),
    }
}

fn stop(root: &TaskCtl) {
    let n = GOT.load(Ordering::SeqCst);
    root.stop(kind::CANCELLED, if n == 2 { "Ctrl-C로 중단됨" } else { "종료 신호를 받음" });
    std::thread::sleep(std::time::Duration::from_secs(1));
    if n == 2 {
        eprintln!("끝내는 중입니다… 바로 끝내려면 Ctrl-C를 한 번 더 누르세요");
    }
}

/// 신호를 받으면 root를 취소하게 한다.
#[cfg(unix)]
pub fn install(root: &Arc<TaskCtl>) {
    use std::io::Read;
    use std::os::fd::IntoRawFd;
    use std::os::unix::net::UnixStream;

    extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
        fn write(fd: i32, buf: *const std::ffi::c_void, n: usize) -> isize;
        fn _exit(code: i32) -> !;
    }
    static PIPE: AtomicI32 = AtomicI32::new(-1);
    const SIGNALS: [i32; 2] = [2, 15]; // SIGINT, SIGTERM
    const IGNORED: usize = 1;

    // 신호 처리기 안에서는 할 수 있는 일이 거의 없다 — 파이프에 한 글자를 써서 스레드를 깨운다.
    extern "C" fn on_signal(sig: i32) {
        // Safety: write와 _exit는 신호 처리기에서 불러도 되는 함수다.
        unsafe {
            if GOT.swap(sig, Ordering::SeqCst) != 0 {
                _exit(128 + sig);
            }
            write(PIPE.load(Ordering::SeqCst), (&1u8 as *const u8).cast(), 1);
        }
    }

    let Ok((mut rx, tx)) = UnixStream::pair() else { return };
    let root = root.clone();
    let watcher = std::thread::Builder::new().name("bang-signal".into()).spawn(move || {
        if rx.read_exact(&mut [0]).is_ok() {
            stop(&root);
        }
    });
    if watcher.is_err() {
        return;
    }
    PIPE.store(tx.into_raw_fd(), Ordering::SeqCst);
    for sig in SIGNALS {
        // Safety: on_signal은 신호 처리기에서 허용되는 일만 한다. 이미 무시하기로 된 신호(nohup·셸의 &)는 그대로 둔다.
        unsafe {
            if signal(sig, on_signal as *const () as usize) == IGNORED {
                signal(sig, IGNORED);
            }
        }
    }
}

#[cfg(windows)]
pub fn install(root: &Arc<TaskCtl>) {
    use std::sync::OnceLock;
    static ROOT: OnceLock<Arc<TaskCtl>> = OnceLock::new();

    extern "system" {
        fn SetConsoleCtrlHandler(handler: Option<unsafe extern "system" fn(u32) -> i32>, add: i32) -> i32;
    }
    // 운영체제가 따로 만든 스레드에서 불린다.
    unsafe extern "system" fn on_event(event: u32) -> i32 {
        let sig = if event == 0 { 2 } else { 15 };
        if GOT.swap(sig, Ordering::SeqCst) != 0 {
            std::process::exit(128 + sig);
        }
        if let Some(r) = ROOT.get() {
            stop(r);
        }
        1
    }
    let _ = ROOT.set(root.clone());
    // Safety: on_event는 어느 스레드에서 불려도 되고 프로그램이 끝날 때까지 살아 있다.
    unsafe {
        SetConsoleCtrlHandler(Some(on_event), 1);
    }
}

#[cfg(not(any(unix, windows)))]
pub fn install(_root: &Arc<TaskCtl>) {}
