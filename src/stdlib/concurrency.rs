//! 빌트인: 동시성 (채널·wait·parallel_map·select)

use super::prelude::*;
use crate::deadlock::{Busy, On};
use crate::isolate::Isolator;
use crate::runtime::TryRecv;
use crate::task::{Signal, TaskCtl};
use std::time::Duration;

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
        [other, ..] => return Err(bad(&format!("용량은 Int여야 함, {} 발견", other.type_name()))),
    };
    Ok(VmValue::Channel(Arc::new(BangChannel::new(cap))))
}

/// 8: send(ch, val)
pub(crate) fn b_send(_vm: &mut Vm, mut args: Vec<VmValue>, span: Span) -> Res {
    let v = args.pop().unwrap_or_default();
    let ch = channel_arg("send()", &args[0], span)?;
    check_sendable(&v, span)?;
    ch.send(v)?;
    Ok(VmValue::Nil)
}

/// 9: recv(ch) — 닫히고 비었으면 nil
pub(crate) fn b_recv(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    Ok(channel_arg("recv()", &args[0], span)?.recv()?.unwrap_or(VmValue::Nil))
}

/// 10: close(ch)
pub(crate) fn b_close(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    channel_arg("close()", &args[0], span)?.close();
    Ok(VmValue::Nil)
}

/// 콜백 인자.
fn fn_arg(name: &str, v: &VmValue, span: Span) -> Result<(), RuntimeError> {
    match v {
        VmValue::Closure(_) | VmValue::Builtin(_) => Ok(()),
        other => Err(RuntimeError::new(format!("{name}(): 함수 필요, {} 발견", other.type_name()), span)
            .with_kind(kind::ARGUMENT)),
    }
}

/// parallel_map이 한 번에 만드는 작업 수의 기본 상한. 원소가 더 많으면 먼저 끝난 작업이 다음 원소를 가져간다.
const PAR_MAP_MAX_TASKS: usize = 256;

/// 11: parallel_map(list, fn[, 동시 실행 수]) — 원소마다 fn을 병렬 실행하고 결과를 원래 순서로 모은다.
///
/// 각 호출은 spawn과 같은 격리로 실행되며, 반환 전에 모든 작업을 조인한다(구조적 동시성).
/// 한 원소가 실패하면 뒤 원소는 시작하지 않고, 이미 도는 뒤 원소는 취소한다. 앞 원소는 끝까지 기다리므로
/// 언제 돌려도 같은 에러(원래 순서상 첫 에러)가 던져진다.
pub(crate) fn b_parallel_map(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    let limit = match args.get(2) {
        None | Some(VmValue::Nil) => PAR_MAP_MAX_TASKS,
        Some(VmValue::Int(n)) if *n >= 1 => (*n as usize).min(4096),
        Some(other) => {
            let m = format!("parallel_map(): 동시 실행 수는 1 이상의 int여야 함, {other} 발견");
            return Err(RuntimeError::new(m, span).with_kind(kind::ARGUMENT));
        }
    };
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
    let n = list.len();
    let shared = Arc::new(ParMap {
        closure: closure.clone(),
        list,
        output: vm.output.clone(),
        span,
        state: Mutex::new(ParState {
            results: (0..n).map(|_| None).collect(),
            next: 0,
            end: n,
            running: Vec::with_capacity(n.min(limit)),
        }),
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
        shared.lock().end = 0;
        futures.iter().for_each(|f| f.ctl().cancel());
        futures.iter().for_each(|f| {
            let _ = f.wait_uninterruptible();
        });
        return Err(e);
    }
    let results = std::mem::take(&mut shared.lock().results);
    // 빈칸은 앞선 에러 때문에 시작하지 않은 원소다 — 그 앞에서 반드시 에러를 만난다
    results.into_iter().flatten().collect::<Result<Vec<_>, _>>().map(VmValue::list)
}

struct ParMap {
    closure: Arc<VmClosure>,
    list: Arc<List>,
    output: Output,
    span: Span,
    state: Mutex<ParState>,
}

struct ParState {
    results: Vec<Option<Res>>,
    /// 다음에 맡을 원소
    next: usize,
    /// 여기서부터는 할 필요가 없다 (처음에는 원소 수, 실패가 나면 그 자리)
    end: usize,
    running: Vec<(usize, Arc<TaskCtl>)>,
}

impl ParMap {
    fn lock(&self) -> std::sync::MutexGuard<'_, ParState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// 남은 원소를 하나씩 가져가 처리한다. ctl은 이 일꾼의 것이고, 원소마다 따로 취소할 수 있게 새로 만든다.
    fn work(&self, ctl: &Arc<TaskCtl>) {
        let _entered = crate::task::enter(ctl.clone());
        while !ctl.is_cancelled() {
            let each = TaskCtl::new();
            let i = {
                let mut g = self.lock();
                if g.next >= g.end {
                    return;
                }
                g.next += 1;
                let i = g.next - 1;
                g.running.push((i, each.clone()));
                i
            };
            let Some(item) = self.list.get(i) else { return };
            // 원소마다 독립 격리 (원소 안의 객체도 복사). 부른 쪽은 기다리는 중이라 원본 상태가 바뀌지 않는다.
            let mut iso = Isolator::new();
            let c = iso.closure(&self.closure);
            let item = iso.isolate(item.clone());
            let states = iso.finish();
            let r = {
                let _fwd = crate::task::forward_cancel(&each);
                Vm::run_spawned(self.output.clone(), c, vec![item], self.span, each)
            };
            crate::cycles::collect(states);
            let r = r.map_err(|mut e| {
                e.fatal = false;
                e
            });
            let mut g = self.lock();
            g.running.retain(|(k, _)| *k != i);
            if r.is_err() && i < g.end {
                g.end = i;
                g.running.iter().filter(|(k, _)| *k > i).for_each(|(_, c)| c.cancel());
            }
            g.results[i] = Some(r);
        }
    }
}

/// 138: timeout(ms, f) — f()를 부르되 ms 안에 끝나지 않으면 멈추고 timeout 에러.
/// 평범한 호출이므로 f는 바깥 변수를 그대로 읽고 고친다.
pub(crate) fn b_timeout(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    let ms = match &args[0] {
        VmValue::Int(n) if *n >= 0 => *n as u64,
        other => {
            let m = format!("timeout(): 첫 인자는 밀리초(0 이상의 int)여야 함, {other} 발견");
            return Err(RuntimeError::new(m, span).with_kind(kind::ARGUMENT));
        }
    };
    fn_arg("timeout", &args[1], span)?;
    let ctl = TaskCtl::part();
    // 시한이 깨울 것이므로 그동안은 교착이 아니다
    let _busy = Busy::new();
    let _timer = {
        let c = ctl.clone();
        crate::task::after(Duration::from_millis(ms), move || {
            c.stop(kind::TIMEOUT, format!("{ms}ms 안에 끝나지 않음"));
        })
    };
    vm.call_with_ctl(&args[1], ctl, span).map_err(|mut e| {
        if !e.fatal {
            return e;
        }
        // 바깥 작업이 멈춘 것이면 그 까닭을 그대로 올려 보낸다
        if let Err(outer) = crate::task::check_cancel() {
            return outer;
        }
        e.fatal = false;
        e
    })
}

/// 139: cancel(future) — 작업을 취소한다. 기다리지 않는다 (작업은 여전히 제 스코프 끝에서 조인된다).
pub(crate) fn b_cancel(_vm: &mut Vm, args: Vec<VmValue>, _span: Span) -> Res {
    // Future가 아니면 이미 값이다 — 취소할 것이 없다
    if let VmValue::Future(f) = &args[0] {
        f.cancel();
    }
    Ok(VmValue::Nil)
}

/// 140: is_done(future) — 끝났는가 (기다리지 않음)
pub(crate) fn b_is_done(_vm: &mut Vm, args: Vec<VmValue>, _span: Span) -> Res {
    Ok(VmValue::Bool(match &args[0] {
        VmValue::Future(f) => f.is_done(),
        _ => true,
    }))
}

struct Race {
    /// (이긴 작업, 실패한 수)
    state: Mutex<(Option<usize>, usize)>,
    decided: Arc<Signal>,
}

/// 141: race(fns) — 모두 동시에 시작해 가장 먼저 성공한 결과를 돌려주고 나머지는 취소한다.
/// 모두 실패하면 첫 함수의 에러를 던진다.
pub(crate) fn b_race(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
    let fns = list_ref("race", &args[0], span)?;
    if fns.is_empty() {
        return Err(RuntimeError::new("race(): 함수가 하나 이상 필요", span).with_kind(kind::ARGUMENT));
    }
    fns.iter().try_for_each(|f| fn_arg("race", f, span))?;
    let race = Arc::new(Race { state: Mutex::new((None, 0)), decided: Signal::new() });
    let total = fns.len();
    let futures: Vec<Arc<VmFuture>> = fns
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let future = VmFuture::new();
            let (race, ctl, output) = (race.clone(), future.ctl().clone(), vm.output.clone());
            let mut iso = Isolator::new();
            let f = iso.isolate(f.clone());
            let states = iso.finish();
            future.start(move || {
                let r = match f {
                    VmValue::Closure(c) => Vm::run_spawned(output, c, Vec::new(), span, ctl),
                    f => {
                        let _entered = crate::task::enter(ctl);
                        Vm::new(0, output).call_value(&f, [], span)
                    }
                };
                crate::cycles::collect(states);
                let mut g = race.state.lock().unwrap_or_else(|p| p.into_inner());
                match &r {
                    Ok(_) if g.0.is_none() => g.0 = Some(i),
                    Ok(_) => {}
                    Err(_) => g.1 += 1,
                }
                if g.0.is_some() || g.1 == total {
                    race.decided.set();
                }
                drop(g);
                r
            });
            future
        })
        .collect();
    let waited = race.decided.wait_for_tasks(On::Task);
    futures.iter().for_each(|f| f.cancel());
    let results: Vec<Res> = futures.iter().map(|f| f.wait_uninterruptible()).collect();
    waited?;
    let winner = race.state.lock().unwrap_or_else(|p| p.into_inner()).0.unwrap_or(0);
    results.into_iter().nth(winner).unwrap_or(Ok(VmValue::Nil))
}

/// 12: wait(f) — 인자는 내장 함수 호출 때 이미 해소되어 있다
pub(crate) fn b_wait(_vm: &mut Vm, mut args: Vec<VmValue>, _span: Span) -> Res {
    Ok(args.swap_remove(0))
}

/// 103: select(channels) → [index, value] (먼저 준비된 채널), 모두 닫히면 nil
pub(crate) fn b_select(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Res {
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
        let waited = if ready.is_some() { Ok(()) } else { s.wait_for_tasks(On::Recv) };
        chans.iter().for_each(|c| c.unwatch(&s));
        waited?;
        if let Some(v) = ready {
            return Ok(v);
        }
    }
}
