//! 빌트인: 프로세스·환경

use super::prelude::*;

/// 109: proc_run(argv[, {stdin, cwd, env, on_line}]) → {code, stdout, stderr}  (셸 미경유)
pub(crate) fn b_proc_run(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let opts = proc_opts(args.get(1), span)?;
    proc_run(vm, &args[0], opts, span)
}

/// 110: env_get(name[, 기본값]) → Str. 없으면 기본값(생략하면 nil)
pub(crate) fn b_env_get(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let name = str_arg("env_get", &args[0], span)?;
    match std::env::var(name) {
        Ok(v) => Ok(VmValue::str(v)),
        Err(std::env::VarError::NotPresent) => Ok(args.get(1).cloned().unwrap_or_default()),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err(RuntimeError::new(format!("env_get('{name}'): 값이 유효한 유니코드가 아님"), span))
        }
    }
}

/// 111: env_cwd() → Str
pub(crate) fn b_env_cwd(_vm: &mut Vm, _args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let dir = std::env::current_dir().map_err(|e| RuntimeError::new(format!("env_cwd(): {e}"), span))?;
    Ok(VmValue::str(dir.to_string_lossy().into_owned()))
}

// ── 프로세스 실행 ───────────────────────────────────────────────────────────

use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};

/// 프로세스에 넣을 입력.
enum Input {
    Data(Vec<u8>),
    /// 채널에 들어오는 대로 쓴다. 채널이 닫히면 입력도 끝난다.
    Channel(Arc<BangChannel>),
}

/// 프로세스를 어떻게 띄울지 (둘째 인자).
#[derive(Default)]
struct ProcOpts {
    stdin: Option<Input>,
    cwd: Option<String>,
    env: Vec<(String, String)>,
    /// 표준 출력을 받는 대로 줄마다 부른다
    on_line: Option<VmValue>,
}

fn proc_opts(v: Option<&VmValue>, span: Span) -> Result<ProcOpts, RuntimeError> {
    let bad = |m: String| RuntimeError::new(format!("proc_run(): {m}"), span).with_kind(kind::ARGUMENT);
    let mut o = ProcOpts::default();
    let m = match v {
        None | Some(VmValue::Nil) => return Ok(o),
        Some(VmValue::Map(m)) => m,
        Some(other) => return Err(bad(format!("옵션은 Map이어야 함, {} 발견", other.type_name()))),
    };
    for (k, v) in m.iter() {
        match (k.to_string().as_str(), v) {
            (_, VmValue::Nil) => {}
            ("stdin", VmValue::Channel(c)) => o.stdin = Some(Input::Channel(c.clone())),
            ("stdin", v) => o.stdin = Some(Input::Data(data_arg("proc_run", v, span)?.to_vec())),
            ("cwd", v) => o.cwd = Some(str_arg("proc_run", v, span)?.to_string()),
            ("env", VmValue::Map(vars)) => {
                o.env = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            }
            ("env", other) => return Err(bad(format!("env는 Map이어야 함, {} 발견", other.type_name()))),
            ("on_line", f @ (VmValue::Closure(_) | VmValue::Builtin(_))) => o.on_line = Some(f.clone()),
            ("on_line", other) => return Err(bad(format!("on_line은 함수여야 함, {} 발견", other.type_name()))),
            (key, _) => return Err(bad(format!("알 수 없는 옵션 '{key}' (가능: stdin, cwd, env, on_line)"))),
        }
    }
    Ok(o)
}

/// 막힐 수 있는 일을 풀에 맡긴다.
fn background(f: impl FnOnce() + Send + 'static) {
    crate::scheduler::global().spawn_task(move || {
        let _b = crate::scheduler::blocking();
        f();
    });
}

/// 셸을 거치지 않고 argv[0]을 직접 실행한다. 옵션으로 주지 않으면 stdin은 비어 있다.
/// 0이 아닌 종료 코드는 에러가 아니라 code로 반환. 시그널 종료 시 code = nil.
/// stdout/stderr의 비-UTF-8 바이트는 U+FFFD로 대체.
fn proc_run(vm: &mut Vm, argv: &VmValue, opts: ProcOpts, span: Span) -> Result<VmValue, RuntimeError> {
    let items = list_ref("proc_run", argv, span)?;
    let mut parts = Vec::with_capacity(items.len());
    for (i, it) in items.iter().enumerate() {
        match it {
            VmValue::Str(s) => parts.push(s.as_str()),
            other => {
                let msg = format!("proc_run(): argv[{i}]는 문자열이어야 함, {} 발견", other.type_name());
                return Err(RuntimeError::new(msg, span));
            }
        }
    }
    let Some((prog, rest)) = parts.split_first() else {
        return Err(RuntimeError::new("proc_run(): argv가 비어 있음 (실행할 명령 필요)", span));
    };
    crate::task::check_cancel()?;
    let fail = |e: std::io::Error| RuntimeError::new(format!("proc_run('{prog}'): {e}"), span);
    let mut cmd = Command::new(prog);
    cmd.args(rest).envs(opts.env).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.stdin(if opts.stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    if let Some(d) = opts.cwd {
        cmd.current_dir(d);
    }
    let mut child = cmd.spawn().map_err(fail)?;
    // 닫히면 이 실행이 끝났다는 뜻
    let over = Arc::new(BangChannel::new(None));
    let r = attend(vm, &mut child, opts.stdin, opts.on_line.as_ref(), &over, span);
    over.close();
    if !matches!(r, Ok(Some(_))) {
        // 취소됐거나, 콜백이 그만두었거나, 콜백에서 에러가 났다: 자식도 끝낸다
        let _ = child.kill();
        let _ = child.wait();
    }
    let done = r?;
    let mut m = OrderedMap::new();
    let (code, out, err) = match done {
        Some(d) => {
            let (status, out, err) = d.map_err(fail)?;
            (status.code().map_or(VmValue::Nil, |c| VmValue::Int(c as i64)), out, err)
        }
        None => (VmValue::Nil, Vec::new(), Vec::new()),
    };
    let text = |b: &[u8]| VmValue::str(String::from_utf8_lossy(b).into_owned());
    m.insert("code", code);
    m.insert("stdout", if opts.on_line.is_some() { VmValue::Nil } else { text(&out) });
    m.insert("stderr", text(&err));
    Ok(VmValue::map(m))
}

type Finished = std::io::Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>)>;

/// 자식이 끝날 때까지 입출력을 나른다. None = 콜백이 그만두라고 함.
///
/// 파이프마다 스레드를 따로 쓴다 — 하나가 가득 차 자식이 멈추는 일이 없고, 취소되면 (손자 프로세스가
/// 파이프를 붙잡고 있어도) 바로 돌아올 수 있다.
fn attend(
    vm: &mut Vm,
    child: &mut Child,
    stdin: Option<Input>,
    on_line: Option<&VmValue>,
    over: &Arc<BangChannel>,
    span: Span,
) -> Result<Option<Finished>, RuntimeError> {
    if let (Some(pipe), Some(input)) = (child.stdin.take(), stdin) {
        let over = over.clone();
        background(move || feed(pipe, input, &over));
    }
    // 줄마다 처리할 때만 처리하는 속도에 맞춰 읽는다. 모으기만 하는 쪽은 한도 없이 읽어 둔다 —
    // stdout을 기다리는 동안 stderr가 차서 자식이 멈추면 서로 기다리게 된다.
    let out = pump(child.stdout.take(), on_line.map(|_| 16));
    let err = pump(child.stderr.take(), None);
    let mut text = Vec::new();
    match on_line {
        None => gather(&out, &mut text)?,
        Some(f) => {
            let mut lines = super::net::LineSplitter::default();
            let mut sink = |line: String| {
                let r = vm.call_value(f, [VmValue::str(line)], span)?;
                Ok(!matches!(r, VmValue::Bool(false)))
            };
            while let Some(VmValue::Bytes(b)) = out.recv_inner()? {
                if !lines.feed(&b, &mut sink)? {
                    out.close();
                    err.close();
                    return Ok(None);
                }
            }
            lines.flush(&mut sink)?;
        }
    }
    let mut errors = Vec::new();
    gather(&err, &mut errors)?;
    // 보통은 출력을 닫자마자 끝난다. 출력만 닫고 계속 도는 프로그램이면 천천히 확인한다.
    let mut pause = std::time::Duration::from_micros(100);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(Some(Ok((status, text, errors)))),
            Ok(None) => crate::task::sleep(pause)?,
            Err(e) => return Ok(Some(Err(e))),
        }
        pause = (pause * 2).min(std::time::Duration::from_millis(20));
    }
}

/// 파이프를 읽어 채널로 보낸다. 받는 쪽이 느리면 자식이 기다린다.
fn pump(pipe: Option<impl Read + Send + 'static>, limit: Option<usize>) -> Arc<BangChannel> {
    let ch = Arc::new(BangChannel::new(limit));
    let to = ch.clone();
    background(move || {
        let mut buf = vec![0; 1 << 16];
        if let Some(mut p) = pipe {
            loop {
                match p.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if to.send(VmValue::Bytes(Arc::new(buf[..n].to_vec()))).is_err() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        }
        to.close();
    });
    ch
}

fn gather(from: &Arc<BangChannel>, into: &mut Vec<u8>) -> Result<(), RuntimeError> {
    while let Some(v) = from.recv_inner()? {
        if let VmValue::Bytes(b) = v {
            into.extend_from_slice(&b);
        }
    }
    Ok(())
}

/// 자식의 입력을 쓴다. 자식이 입력을 다 읽지 않고 끝나는 것은 잘못이 아니다.
fn feed(mut pipe: std::process::ChildStdin, input: Input, over: &Arc<BangChannel>) {
    use crate::runtime::TryRecv;
    let ch = match input {
        Input::Data(d) => {
            let _ = pipe.write_all(&d);
            return;
        }
        Input::Channel(c) => c,
    };
    while !matches!(over.try_recv(), TryRecv::Closed) {
        let s = crate::task::Signal::new();
        ch.watch(s.clone());
        over.watch(s.clone());
        let next = ch.try_recv();
        let wait = matches!(next, TryRecv::Empty) && !matches!(over.try_recv(), TryRecv::Closed);
        if wait {
            let _ = s.wait(None);
        }
        ch.unwatch(&s);
        over.unwatch(&s);
        let sent = match next {
            TryRecv::Empty => continue,
            TryRecv::Closed => return,
            TryRecv::Value(VmValue::Bytes(b)) => pipe.write_all(&b),
            TryRecv::Value(v) => pipe.write_all(v.to_string().as_bytes()),
        };
        if sent.and_then(|_| pipe.flush()).is_err() {
            return;
        }
    }
}
