//! 빌트인: 프로세스·환경

use super::prelude::*;

/// 109: proc_run(argv[, {stdin, cwd, env}]) → {code, stdout, stderr}  (셸 미경유)
pub(crate) fn b_proc_run(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    proc_run(&args[0], args.get(1), span)
}

/// 110: env_get(name) → Str 또는 nil
pub(crate) fn b_env_get(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let name = str_arg("env_get", &args[0], span)?;
    match std::env::var(name) {
        Ok(v) => Ok(VmValue::str(v)),
        Err(std::env::VarError::NotPresent) => Ok(VmValue::Nil),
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

// ── 구현 헬퍼 (vm.rs에서 이동) ──────────────────────────────────────────────

/// 프로세스를 어떻게 띄울지 (둘째 인자).
#[derive(Default)]
struct ProcOpts {
    stdin: Option<Vec<u8>>,
    cwd: Option<String>,
    env: Vec<(String, String)>,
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
            ("stdin", v) => o.stdin = Some(data_arg("proc_run", v, span)?.to_vec()),
            ("cwd", v) => o.cwd = Some(str_arg("proc_run", v, span)?.to_string()),
            ("env", VmValue::Map(vars)) => {
                o.env = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            }
            ("env", other) => return Err(bad(format!("env는 Map이어야 함, {} 발견", other.type_name()))),
            (key, _) => return Err(bad(format!("알 수 없는 옵션 '{key}' (가능: stdin, cwd, env)"))),
        }
    }
    Ok(o)
}

/// proc_run(argv) — 셸을 거치지 않고 argv[0]을 직접 실행. 옵션으로 주지 않으면 stdin은 비어 있다.
/// 0이 아닌 종료 코드는 에러가 아니라 code로 반환. 시그널 종료 시 code = nil.
/// stdout/stderr의 비-UTF-8 바이트는 U+FFFD로 대체.
fn proc_run(argv: &VmValue, opts: Option<&VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    use std::process::{Command, Stdio};
    let items = list_ref("proc_run", argv, span)?;
    let mut parts = Vec::with_capacity(items.len());
    for (i, it) in items.iter().enumerate() {
        match it {
            VmValue::Str(s) => parts.push(s.as_str()),
            other => {
                return Err(RuntimeError::new(
                    format!("proc_run(): argv[{i}]는 문자열이어야 함, {} 발견", other.type_name()),
                    span,
                ))
            }
        }
    }
    let Some((prog, rest)) = parts.split_first() else {
        return Err(RuntimeError::new("proc_run(): argv가 비어 있음 (실행할 명령 필요)", span));
    };
    let opts = proc_opts(opts, span)?;
    crate::task::check_cancel()?;
    let fail = |e: std::io::Error| RuntimeError::new(format!("proc_run('{prog}'): {e}"), span);
    let mut cmd = Command::new(prog);
    cmd.args(rest).envs(opts.env).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.stdin(if opts.stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    if let Some(d) = opts.cwd {
        cmd.current_dir(d);
    }
    let mut child = cmd.spawn().map_err(fail)?;
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    // 파이프는 따로 비운다 — 하나가 가득 차 자식이 멈추는 일이 없고, 취소되면 (손자 프로세스가 파이프를
    // 붙잡고 있어도) 바로 돌아올 수 있다
    if let (Some(mut pipe), Some(data)) = (stdin, opts.stdin) {
        crate::scheduler::global().spawn_task(move || {
            use std::io::Write;
            let _b = crate::scheduler::blocking();
            // 자식이 입력을 다 읽지 않고 끝날 수 있다 — 잘못이 아니다
            let _ = pipe.write_all(&data);
        });
    }
    let done = drain(stdout, stderr).and_then(|out| {
        // 보통은 출력을 닫자마자 끝난다. 출력만 닫고 계속 도는 프로그램이면 천천히 확인한다.
        let mut pause = std::time::Duration::from_micros(100);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Ok(out.map(|o| (status, o))),
                Ok(None) => crate::task::sleep(pause)?,
                Err(e) => return Ok(Err(e)),
            }
            pause = (pause * 2).min(std::time::Duration::from_millis(20));
        }
    });
    if done.is_err() {
        // 이 작업이 취소됐다: 자식도 끝낸다
        let _ = child.kill();
        let _ = child.wait();
    }
    let (status, (out, err)) = done?.map_err(fail)?;
    let mut m = OrderedMap::new();
    m.insert("code", status.code().map_or(VmValue::Nil, |c| VmValue::Int(c as i64)));
    m.insert("stdout", VmValue::str(String::from_utf8_lossy(&out).into_owned()));
    m.insert("stderr", VmValue::str(String::from_utf8_lossy(&err).into_owned()));
    Ok(VmValue::map(m))
}

type Drained = std::io::Result<(Vec<u8>, Vec<u8>)>;

/// 두 파이프를 끝까지 읽는다. 바깥 Err = 기다리는 동안 취소됨.
fn drain(
    out: Option<std::process::ChildStdout>,
    err: Option<std::process::ChildStderr>,
) -> Result<Drained, RuntimeError> {
    use std::io::Read;
    fn all(p: Option<impl Read>) -> std::io::Result<Vec<u8>> {
        let mut buf = Vec::new();
        if let Some(mut p) = p {
            p.read_to_end(&mut buf)?;
        }
        Ok(buf)
    }
    crate::task::run_blocking(move || {
        std::thread::scope(|s| {
            let e = s.spawn(|| all(err));
            let o = all(out);
            Ok((o?, e.join().unwrap_or_else(|_| Ok(Vec::new()))?))
        })
    })
}
