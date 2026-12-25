//! 네이티브 스택 여유 확인 — 내장 함수가 사용자 콜백을 부르고 그 콜백이 다시 내장 함수를 부르는 식의
//! 재귀는 VM 스택이 아니라 스레드 스택을 쓴다. 넘치면 프로세스가 죽으므로(잡을 수 없음) 미리 에러로 바꾼다.

use std::cell::Cell;

/// bang이 직접 만드는 스레드의 스택 크기 (주소 공간만 예약되고 실제 메모리는 쓴 만큼만 든다).
pub const SIZE: usize = 64 << 20;

/// 이만큼은 남겨 둔다 (디버그 빌드의 큰 프레임·깊은 값의 해제 포함).
const RESERVE: usize = 768 << 10;

thread_local! {
    /// 이 주소보다 내려가면 여유가 없는 것으로 본다 (스택은 아래로 자란다).
    static LIMIT: Cell<usize> = const { Cell::new(0) };
}

#[inline(never)]
fn here() -> usize {
    let x = 0u8;
    std::hint::black_box(&x) as *const u8 as usize
}

/// 스레드 시작 지점에서 부른다: 스택 크기를 알고 있음을 알린다.
pub fn known(size: usize) {
    LIMIT.with(|l| l.set(here().saturating_sub(size - RESERVE)));
}

/// 스택이 얼마 남지 않았는가. 크기를 모르는 스레드(라이브러리로 쓰는 경우)는 지금부터 1MB로 본다.
pub fn is_low() -> bool {
    let now = here();
    LIMIT.with(|l| {
        if l.get() == 0 {
            l.set(now.saturating_sub(1 << 20));
        }
        now < l.get()
    })
}

/// 값을 재귀로 훑는 함수가 단계마다 부른다: 여유가 없으면 새 스택(새 스레드)에서 이어 간다.
/// 아주 깊게 중첩된 값에서만 일어나는 일이라 스레드를 만드는 비용은 문제가 되지 않는다.
#[inline]
pub fn deep<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    if is_low() {
        deep_slow(f)
    } else {
        f()
    }
}

#[cold]
fn deep_slow<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    let mut job = Some(f);
    let mut out = None;
    let ok = std::thread::scope(|s| {
        let (job, out) = (&mut job, &mut out);
        let run = move || {
            known(SIZE);
            *out = job.take().map(|f| f());
        };
        match std::thread::Builder::new().stack_size(SIZE).spawn_scoped(s, run) {
            Ok(h) => h.join().map_err(std::panic::resume_unwind).is_ok(),
            Err(_) => false,
        }
    });
    match (ok, out, job) {
        (_, Some(r), _) => r,
        // 스레드를 만들지 못했으면 남은 스택으로 해 본다
        (_, None, Some(f)) => f(),
        (_, None, None) => std::process::abort(),
    }
}

/// 넉넉한 스택에서 f를 실행한다 (CLI의 본체).
pub fn run_big<R: Send>(f: impl FnOnce() -> R + Send) -> std::io::Result<R> {
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .name("bang".into())
            .stack_size(SIZE)
            .spawn_scoped(s, || {
                known(SIZE);
                f()
            })
            .map(|h| h.join().unwrap_or_else(|p| std::panic::resume_unwind(p)))
    })
}
