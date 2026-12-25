//! 빌트인: 기본·변환·I/O·모듈

use super::prelude::*;

/// 0: print — Future 깊이 해소
pub(crate) fn b_print(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let mut parts = Vec::with_capacity(args.len());
    for v in args {
        let resolved = deep_resolve(v, span)?;
        parts.push(format!("{resolved}"));
    }
    let line = parts.join(" ");
    vm.output.write_line(line).map_err(|m| RuntimeError::new(format!("print(): {m}"), span).with_kind(kind::IO))?;
    Ok(VmValue::Nil)
}

/// 1: str(x)
pub(crate) fn b_str(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    Ok(VmValue::str(deep_resolve(args[0].clone(), span)?.to_string()))
}

/// 2: int(x) · int(글자, 진법)
pub(crate) fn b_int(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    if let Some(base) = args.get(1) {
        let s = str_arg("int", &args[0], span)?;
        let base = match int_of("int", base, span)? {
            b @ 2..=36 => b as u32,
            b => {
                let m = format!("int(): 진법은 2~36이어야 함, {b} 발견");
                return Err(RuntimeError::new(m, span).with_kind(kind::ARGUMENT));
            }
        };
        let digits = s.trim();
        let prefix = match base {
            2 => "0b",
            8 => "0o",
            16 => "0x",
            _ => "",
        };
        let digits = digits.strip_prefix(prefix).unwrap_or(digits);
        return i64::from_str_radix(digits, base)
            .map(VmValue::Int)
            .map_err(|_| RuntimeError::new(format!("int 변환 실패: '{s}' ({base}진법)"), span));
    }
    match &args[0] {
        VmValue::Int(n) => Ok(VmValue::Int(*n)),
        VmValue::Float(n) => Ok(VmValue::Int(*n as i64)),
        VmValue::Bool(b) => Ok(VmValue::Int(if *b { 1 } else { 0 })),
        VmValue::Str(s) => s
            .trim()
            .parse::<i64>()
            .map(VmValue::Int)
            .map_err(|_| RuntimeError::new(format!("int 변환 실패: '{s}'"), span)),
        other => Err(RuntimeError::new(format!("int(): {} 변환 불가", other.type_name()), span)),
    }
}

/// 3: float(x)
pub(crate) fn b_float(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    match &args[0] {
        VmValue::Float(n) => Ok(VmValue::Float(*n)),
        VmValue::Int(n) => Ok(VmValue::Float(*n as f64)),
        VmValue::Str(s) => s
            .trim()
            .parse::<f64>()
            .map(VmValue::Float)
            .map_err(|_| RuntimeError::new(format!("float 변환 실패: '{s}'"), span)),
        other => Err(RuntimeError::new(format!("float(): {} 변환 불가", other.type_name()), span)),
    }
}

/// 4: bool(x)
pub(crate) fn b_bool(_vm: &mut Vm, args: Vec<VmValue>, _span: Span) -> Result<VmValue, RuntimeError> {
    Ok(VmValue::Bool(args[0].is_truthy()))
}

/// 5: len(x)
pub(crate) fn b_len(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    match &args[0] {
        VmValue::List(v) => Ok(VmValue::Int(v.len() as i64)),
        VmValue::Str(s) => Ok(VmValue::Int(s.char_len() as i64)),
        VmValue::Map(m) => Ok(VmValue::Int(m.len() as i64)),
        VmValue::Bytes(b) => Ok(VmValue::Int(b.len() as i64)),
        other => Err(RuntimeError::new(format!("len(): {} 지원 안 됨", other.type_name()), span)),
    }
}

/// 6: type(x)
pub(crate) fn b_type(_vm: &mut Vm, args: Vec<VmValue>, _span: Span) -> Result<VmValue, RuntimeError> {
    Ok(VmValue::str(args[0].type_name().to_string()))
}

/// 123: assert_eq(actual, expected) — 같지 않으면 두 값을 보여 주는 에러 (Phase 49, `bang test`용).
pub(crate) fn b_assert_eq(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let actual = deep_resolve(args[0].clone(), span)?;
    let expected = deep_resolve(args[1].clone(), span)?;
    if vm_eq(&actual, &expected) {
        return Ok(VmValue::Nil);
    }
    // 문자열은 따옴표로 감싸 1과 "1"을 구별해 보여 준다
    let show = |v: &VmValue| match v {
        VmValue::Str(s) => format!("{s:?}"),
        other => format!("{other}"),
    };
    Err(RuntimeError::new(format!("assert_eq 실패: 기대 {}, 실제 {}", show(&expected), show(&actual)), span))
}

/// 18: assert(cond[, message])
pub(crate) fn b_assert(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    if !args[0].is_truthy() {
        let msg = args.get(1).map(|v| format!("{v}")).unwrap_or_default();
        return Err(RuntimeError::new(
            format!("assertion 실패{}", if msg.is_empty() { String::new() } else { format!(": {msg}") }),
            span,
        ));
    }
    Ok(VmValue::Nil)
}

/// 19: exit
pub(crate) fn b_exit(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    // 정수가 아닌 종료 코드는 에러 (Phase 61: 이전에는 조용히 0으로 종료 — 실패가 성공으로 보였다)
    let code = match args.first() {
        None => 0,
        Some(v) => int_of("exit", v, span)? as i32,
    };
    std::process::exit(code);
}

/// 54: input(prompt?) → Str
pub(crate) fn b_input(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    if let Some(prompt) = args.first() {
        print!("{prompt}");
        use std::io::Write;
        let _ = std::io::stdout().flush();
    }
    let mut line = String::new();
    let n = read_line(&mut line).map_err(|e| {
        let cancelled = crate::task::check_cancel().err();
        cancelled.unwrap_or_else(|| RuntimeError::new(format!("input(): {e}"), span))
    })?;
    // 입력 끝(EOF)은 nil — 빈 줄("")과 구별된다 (Phase 62, Ruby gets와 같음)
    if n == 0 {
        return Ok(VmValue::Nil);
    }
    Ok(VmValue::str(line.trim_end_matches('\n').trim_end_matches('\r').to_string()))
}

/// 표준 입력에서 한 줄. 터미널·파이프를 기다리는 동안에도 취소할 수 있다.
#[cfg(unix)]
fn read_line(line: &mut String) -> std::io::Result<usize> {
    use std::io::{BufRead, BufReader, ErrorKind};
    use std::os::fd::FromRawFd;
    static STDIN: std::sync::Mutex<Option<BufReader<std::fs::File>>> = std::sync::Mutex::new(None);
    let mut g = STDIN.lock().unwrap_or_else(|p| p.into_inner());
    let r = g.get_or_insert_with(|| {
        // Safety: 0번은 프로그램이 끝날 때까지 열려 있다. static은 버려지지 않으므로 닫지 않는다.
        BufReader::with_capacity(1 << 16, unsafe { std::fs::File::from_raw_fd(0) })
    });
    let mut raw = Vec::new();
    loop {
        if r.buffer().is_empty() {
            match crate::conn::wait_ready(&std::io::stdin(), false, None) {
                // 보통 파일은 지켜볼 수 없지만(EPERM) 기다릴 일도 없다
                Err(e) if e.kind() == ErrorKind::Interrupted => return Err(e),
                _ => {}
            }
        }
        let got = match r.fill_buf() {
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            r => r?,
        };
        let end = got.iter().position(|b| *b == b'\n').map(|i| i + 1);
        let n = end.unwrap_or(got.len());
        raw.extend_from_slice(&got[..n]);
        r.consume(n);
        if end.is_some() || n == 0 {
            *line = String::from_utf8(raw).map_err(|_| std::io::Error::other("입력이 UTF-8이 아님"))?;
            return Ok(line.len());
        }
    }
}

#[cfg(not(unix))]
fn read_line(line: &mut String) -> std::io::Result<usize> {
    std::io::stdin().read_line(line)
}

/// 55: print_err(...) → nil
pub(crate) fn b_print_err(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let mut parts = Vec::with_capacity(args.len());
    for v in args {
        let resolved = deep_resolve(v, span)?;
        parts.push(format!("{resolved}"));
    }
    eprintln!("{}", parts.join(" "));
    Ok(VmValue::Nil)
}

/// 168: capture(f) → {value, output} — f를 부르는 동안(시작한 작업까지) print한 것을 화면 대신 글로 모은다.
/// f가 실패하면 모은 것을 원래 가던 곳으로 내보내고 에러를 그대로 던진다 — 출력이 사라지지 않게.
pub(crate) fn b_capture(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    use crate::vm::Output;
    let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let outer = std::mem::replace(&mut vm.output, Output::Capture(lines.clone()));
    let r = vm.call_value(&args[0], [], span).and_then(|v| auto_resolve(v, span));
    vm.output = outer;
    let lines = std::mem::take(&mut *lines.lock().unwrap_or_else(|p| p.into_inner()));
    match r {
        Ok(value) => {
            let mut text = lines.join("\n");
            if !lines.is_empty() {
                text.push('\n');
            }
            let mut m = crate::omap::OrderedMap::new();
            m.insert("value", value);
            m.insert("output", VmValue::str(text));
            Ok(VmValue::map(m))
        }
        Err(e) => {
            for line in lines {
                vm.output.write_line(line).map_err(|m| RuntimeError::new(m, span).with_kind(kind::IO))?;
            }
            Err(e)
        }
    }
}

/// 170: asset(path) → bytes. 프로그램에 딸린 파일을 읽는다 — 부른 파일이 있는 폴더 기준. bang build는 이 파일을 실행 파일에 넣는다.
pub(crate) fn b_asset(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let name = str_arg("asset", &args[0], span)?;
    if !crate::bundle::is_relative(name) {
        let msg = format!("asset(): 프로그램 폴더 기준의 상대 경로여야 함: '{name}'");
        return Err(RuntimeError::new(msg, span).with_kind(kind::ARGUMENT));
    }
    let dir = vm.frames.last().and_then(|f| f.closure.func.src_dir.clone());
    let dir = dir.as_deref().unwrap_or("");
    let io = |m: String| RuntimeError::new(m, span).with_kind(kind::IO);
    let data = match crate::bundle::active() {
        Some(b) => {
            let found = b.find(dir, name).and_then(|p| b.files.get(p));
            found
                .ok_or_else(|| {
                    io(format!("asset('{name}'): 실행 파일에 들어 있지 않음 (bang build --include로 넣을 수 있음)"))
                })?
                .clone()
        }
        None => {
            let path = std::path::Path::new(dir).join(name);
            crate::permissions::may_read("asset", &path)
                .map_err(|m| RuntimeError::new(m, span).with_kind(kind::PERMISSION))?;
            std::fs::read(&path).map_err(|e| io(format!("asset('{name}'): {e}")))?
        }
    };
    Ok(VmValue::Bytes(std::sync::Arc::new(data)))
}

/// 169: is_main() → 이 파일이 직접 실행된 프로그램인가 (import된 모듈이면 false)
pub(crate) fn b_is_main(vm: &mut Vm, _args: Vec<VmValue>, _span: Span) -> Result<VmValue, RuntimeError> {
    Ok(VmValue::Bool(vm.in_main_file()))
}

/// 스크립트 인자 (Phase 62): `bang app.bang a b` → ["app.bang", "a", "b"] (Python sys.argv와 같은 모양).
/// CLI가 실행 전에 한 번 설정한다. 설정되지 않았으면(REPL·bang test·라이브러리로 쓸 때) 빈 리스트.
static SCRIPT_ARGS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// CLI 전용: 스크립트 경로와 그 뒤의 인자를 기록한다 (두 번째 호출은 무시).
pub fn set_script_args(argv: Vec<String>) {
    let _ = SCRIPT_ARGS.set(argv);
}

/// 56: args() → [스크립트, 인자...]
pub(crate) fn b_args(_vm: &mut Vm, _args: Vec<VmValue>, _span: Span) -> Result<VmValue, RuntimeError> {
    let cli_args: Vec<VmValue> =
        SCRIPT_ARGS.get().map(|v| v.iter().map(|s| VmValue::str(s.as_str())).collect()).unwrap_or_default();
    Ok(VmValue::list(cli_args))
}

/// 57: import(spec) → 모듈의 최상위 이름들을 담은 맵 (한 작업 안에서 같은 모듈은 하나)
pub(crate) fn b_import(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let spec = str_arg("import", &args[0], span)?;
    // 상대 경로·바레 이름은 import를 쓴 파일의 디렉터리 기준
    let base = vm.frames.last().and_then(|f| f.closure.func.src_dir.clone());
    vm.import(spec, base.as_deref(), span)
}
