//! 빌트인: 동시성 (채널·wait·parallel_map·select)

use super::prelude::*;
use crate::isolate::Isolator;
use crate::runtime::TryRecv;
use crate::task::{Signal, TaskCtl};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

type Res = Result<VmValue, RuntimeError>;

fn channel_arg<'a>(name: &str, v: &'a VmValue, span: Span) -> Result<&'a Arc<BangChannel>, RuntimeError> {
    match v {
        VmValue::Channel(c) => Ok(c),
        other => Err(RuntimeError::new(format!("{name}: Channel 필요, {} 발견", other.type_name()), span)),
    }
}

/// 7: channel([용량]) — 용량을 주면 가득 찼을 때 send가 기다린다 (생략하면 무제한)
pub(crate) fn b_channel(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    let bad = |m: &str| RuntimeError::new(format!("channel(): {m}"), span).with_kind(kind::ARGUMENT);
    let cap = match args.as_slice() {
        [] => None,
        [VmValue::Int(n)] if *n >= 1 => Some(*n as usize),
        [VmValue::Int(_)] => return Err(bad("용량은 1 이상이어야 함 (생략하면 무제한)")),
        [other] => return Err(bad(&format!("용량은 Int여야 함, {} 발견", other.type_name()))),
        _ => return Err(bad("인자 0 또는 1개 필요")),
    };
    Ok(VmValue::Channel(Arc::new(BangChannel::new(cap))))
}

/// 8: send(ch, val)
pub(crate) fn b_send(_vm: &mut Vm, mut args: Vec<VmValue>, span: Span) -> Res {
    req_args("send", &args, 2, span)?;
    let v = args.pop().unwrap_or_default();
    let ch = channel_arg("send()", &args[0], span)?;
    check_sendable(&v, span)?;
    ch.send(v)?;
    Ok(VmValue::Nil)
}

/// 9: recv(ch) — 닫히고 비었으면 nil
pub(crate) fn b_recv(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    req_args("recv", &args, 1, span)?;
    Ok(channel_arg("recv()", &args[0], span)?.recv()?.unwrap_or(VmValue::Nil))
}

/// 10: close(ch)
pub(crate) fn b_close(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    req_args("close", &args, 1, span)?;
    channel_arg("close()", &args[0], span)?.close();
    Ok(VmValue::Nil)
}

/// parallel_map이 한 번에 만드는 작업 수 상한. 원소가 더 많으면 먼저 끝난 작업이 다음 원소를 가져간다.
const PAR_MAP_MAX_TASKS: usize = 256;

/// 11: parallel_map(list, fn) — 원소마다 fn을 병렬 실행하고 결과를 원래 순서로 모은다.
///
/// 각 호출은 spawn과 같은 격리로 실행되며, 반환 전에 모든 작업을 조인한다(구조적 동시성).
/// 에러가 나면 아직 시작하지 않은 원소는 건너뛰고, 시작한 것이 모두 끝난 뒤 원래 순서상 첫 에러를 던진다.
pub(crate) fn b_parallel_map(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    req_args("parallel_map", &args, 2, span)?;
    let mut it = args.into_iter();
    let list = match it.next().unwrap_or_default() {
        VmValue::List(l) => l,
        other => return Err(RuntimeError::new(format!("parallel_map(): List 필요, {} 발견", other.type_name()), span)),
    };
    let f = it.next().unwrap_or_default();
    let VmValue::Closure(closure) = &f else {
        // 내장 함수는 순차 실행 (작업을 만들 값어치가 없다)
        let out: Result<Vec<_>, _> = list.iter().map(|x| vm.call_value(&f, [x.clone()], span)).collect();
        return out.map(VmValue::list);
    };
    par_map(vm, closure, list, PAR_MAP_MAX_TASKS, span)
}

/// parallel_map의 본체. 동시에 도는 작업은 최대 limit개.
pub(crate) fn par_map(vm: &mut Vm, closure: &Arc<VmClosure>, list: Arc<List>, limit: usize, span: Span) -> Res {
    let n = list.len();
    let shared = Arc::new(ParMap {
        closure: closure.clone(),
        list,
        output: vm.output.clone(),
        span,
        results: Mutex::new((0..n).map(|_| None).collect()),
        next: AtomicUsize::new(0),
        stop: AtomicBool::new(false),
    });
    let futures: Vec<Arc<VmFuture>> = (0..n.min(limit))
        .map(|_| {
            let (shared, future) = (shared.clone(), VmFuture::new());
            let ctl = future.ctl().clone();
            future.start(move || {
                shared.work(&ctl);
                Ok(VmValue::Nil)
            });
            future
        })
        .collect();
    // 작업들은 언제나 성공으로 끝난다 — 여기서 나는 에러는 이 작업 자신의 취소다
    if let Err(e) = futures.iter().try_for_each(|f| f.resolve().map(|_| ())) {
        shared.stop.store(true, SeqCst);
        futures.iter().for_each(|f| f.ctl().cancel());
        futures.iter().for_each(|f| {
            let _ = f.wait_uninterruptible();
        });
        return Err(e);
    }
    let results = std::mem::take(&mut *shared.results.lock().unwrap_or_else(|p| p.into_inner()));
    // 빈칸은 앞선 에러 때문에 시작하지 않은 원소다 — 그 앞에서 반드시 에러를 만난다
    results.into_iter().flatten().collect::<Result<Vec<_>, _>>().map(VmValue::list)
}

struct ParMap {
    closure: Arc<VmClosure>,
    list: Arc<List>,
    output: Output,
    span: Span,
    results: Mutex<Vec<Option<Res>>>,
    next: AtomicUsize,
    stop: AtomicBool,
}

impl ParMap {
    /// 남은 원소를 하나씩 가져가 처리한다.
    fn work(&self, ctl: &Arc<TaskCtl>) {
        // 앞 원소가 실패했으면 뒤 원소는 시작하지 않는다. 번호는 순서대로 나가고 나간 번호는 모두 처리되므로
        // "원래 순서상 첫 에러"가 보장된다.
        while !self.stop.load(SeqCst) && !ctl.is_cancelled() {
            let i = self.next.fetch_add(1, SeqCst);
            let Some(item) = self.list.get(i) else { return };
            // 원소마다 독립 격리 (원소 안의 객체도 복사). 부른 쪽은 기다리는 중이라 원본 상태가 바뀌지 않는다.
            let mut iso = Isolator::new();
            let c = iso.closure(&self.closure);
            let item = iso.isolate(item.clone());
            let states = iso.finish();
            let r = Vm::run_spawned(self.output.clone(), c, vec![item], self.span, ctl.clone());
            crate::cycles::collect(states);
            if r.is_err() {
                self.stop.store(true, SeqCst);
            }
            self.results.lock().unwrap_or_else(|p| p.into_inner())[i] = Some(r);
        }
    }
}

/// 12: wait(f) — 인자는 내장 함수 호출 때 이미 해소되어 있다
pub(crate) fn b_wait(_vm: &mut Vm, mut args: Vec<VmValue>, span: Span) -> Res {
    req_args("wait", &args, 1, span)?;
    Ok(args.swap_remove(0))
}

/// 103: select(channels) → [index, value] (먼저 준비된 채널), 모두 닫히면 nil
pub(crate) fn b_select(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    req_args("select", &args, 1, span)?;
    let mut chans = Vec::new();
    for v in list_ref("select", &args[0], span)? {
        match v {
            VmValue::Channel(c) => chans.push(c),
            other => {
                return Err(RuntimeError::new(format!("select: 채널 리스트 필요, {} 발견", other.type_name()), span))
            }
        }
    }
    if chans.is_empty() {
        return Err(RuntimeError::new("select: 빈 채널 리스트", span));
    }
    let poll = || {
        let mut open = false;
        for (i, ch) in chans.iter().enumerate() {
            match ch.try_recv() {
                TryRecv::Value(v) => return Some(VmValue::list(vec![VmValue::Int(i as i64), v])),
                TryRecv::Empty => open = true,
                TryRecv::Closed => {}
            }
        }
        (!open).then_some(VmValue::Nil)
    };
    loop {
        if let Some(v) = poll() {
            return Ok(v);
        }
        // 신호를 걸어 둔 뒤 한 번 더 확인한다 — 그 사이에 들어온 값을 놓치지 않는다
        let s = Signal::new();
        chans.iter().for_each(|c| c.watch(s.clone()));
        let ready = poll();
        let waited = if ready.is_some() { Ok(true) } else { s.wait(None) };
        chans.iter().for_each(|c| c.unwatch(&s));
        waited?;
        if let Some(v) = ready {
            return Ok(v);
        }
    }
}
