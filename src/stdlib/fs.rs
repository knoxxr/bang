//! 빌트인: 파일시스템

use super::prelude::*;

/// 52: read_file(path) → Str
pub(crate) fn b_read_file(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let path = str_arg("read_file", &args[0], span)?;
    let content =
        std::fs::read_to_string(path).map_err(|e| RuntimeError::new(format!("read_file(): '{path}': {e}"), span))?;
    Ok(VmValue::str(content))
}

/// 53: write_file(path, content: Str|Bytes)
pub(crate) fn b_write_file(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let path = str_arg("write_file", &args[0], span)?;
    let content = data_arg("write_file", &args[1], span)?;
    std::fs::write(path, content).map_err(|e| RuntimeError::new(format!("write_file(): '{path}': {e}"), span))?;
    Ok(VmValue::Nil)
}

/// 69: list_dir(path) → List of entry names
pub(crate) fn b_list_dir(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let path = str_arg("list_dir", &args[0], span)?;
    let mut names = Vec::new();
    let rd = std::fs::read_dir(path).map_err(|e| RuntimeError::new(format!("list_dir('{path}'): {e}"), span))?;
    for entry in rd.flatten() {
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    // 운영체제가 주는 순서는 실행할 때마다 다를 수 있다
    names.sort();
    Ok(VmValue::list(names.into_iter().map(VmValue::str).collect()))
}

/// 70: file_exists(path) → Bool
pub(crate) fn b_file_exists(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let path = str_arg("file_exists", &args[0], span)?;
    Ok(VmValue::Bool(std::path::Path::new(path).exists()))
}

/// 71: is_dir(path) → Bool
pub(crate) fn b_is_dir(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let path = str_arg("is_dir", &args[0], span)?;
    Ok(VmValue::Bool(std::path::Path::new(path).is_dir()))
}

/// 104: file_size(path) → Int (바이트 수, Content-Length 용)
pub(crate) fn b_file_size(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let path = str_arg("file_size", &args[0], span)?;
    let meta = std::fs::metadata(path).map_err(|e| RuntimeError::new(format!("file_size('{path}'): {e}"), span))?;
    Ok(VmValue::Int(meta.len() as i64))
}

/// 113: file_remove(path) → nil  (파일만; 디렉터리는 에러)
pub(crate) fn b_file_remove(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let path = str_arg("file_remove", &args[0], span)?;
    if std::path::Path::new(path).is_dir() {
        return Err(RuntimeError::new(format!("file_remove('{path}'): 디렉터리는 삭제할 수 없음 (파일만 지원)"), span));
    }
    std::fs::remove_file(path).map_err(|e| RuntimeError::new(format!("file_remove('{path}'): {e}"), span))?;
    Ok(VmValue::Nil)
}

/// 114: file_move(src, dst) → nil  (같은 볼륨 내 이동/이름 변경)
pub(crate) fn b_file_move(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let src = str_arg("file_move", &args[0], span)?;
    let dst = str_arg("file_move", &args[1], span)?;
    std::fs::rename(src, dst).map_err(|e| RuntimeError::new(format!("file_move('{src}', '{dst}'): {e}"), span))?;
    Ok(VmValue::Nil)
}

/// 115: dir_create(path) → nil  (중간 경로 포함, 이미 있으면 통과)
pub(crate) fn b_dir_create(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let path = str_arg("dir_create", &args[0], span)?;
    std::fs::create_dir_all(path).map_err(|e| RuntimeError::new(format!("dir_create('{path}'): {e}"), span))?;
    Ok(VmValue::Nil)
}

/// 116: file_append(path, content: Str|Bytes) → nil  (없으면 생성)
pub(crate) fn b_file_append(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let path = str_arg("file_append", &args[0], span)?;
    let content = data_arg("file_append", &args[1], span)?;
    use std::io::Write as _;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| f.write_all(content))
        .map_err(|e| RuntimeError::new(format!("file_append('{path}'): {e}"), span))?;
    Ok(VmValue::Nil)
}

/// 121: file_read_bytes(path) → Bytes (무손실, UTF-8 무관)
pub(crate) fn b_file_read_bytes(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let path = str_arg("file_read_bytes", &args[0], span)?;
    let data = std::fs::read(path).map_err(|e| RuntimeError::new(format!("file_read_bytes('{path}'): {e}"), span))?;
    Ok(VmValue::Bytes(Arc::new(data)))
}

/// 156: file_each_line(path, f) → nil. 줄마다 f(줄)을 부른다 — 파일 전체를 메모리에 올리지 않는다.
/// f가 false를 돌려주면 그만 읽는다.
pub(crate) fn b_file_each_line(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    use std::io::BufRead;
    let path = str_arg("file_each_line", &args[0], span)?;
    let fail = |e: &dyn std::fmt::Display| RuntimeError::new(format!("file_each_line('{path}'): {e}"), span);
    let mut file = std::io::BufReader::with_capacity(1 << 16, std::fs::File::open(path).map_err(|e| fail(&e))?);
    let mut buf = Vec::new();
    let mut n = 0;
    loop {
        buf.clear();
        n += 1;
        if file.read_until(b'\n', &mut buf).map_err(|e| fail(&e))? == 0 {
            return Ok(VmValue::Nil);
        }
        if buf.last() == Some(&b'\n') {
            buf.pop();
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
        }
        let line = std::str::from_utf8(&buf).map_err(|_| fail(&format!("{n}번째 줄이 UTF-8이 아님")))?;
        if let VmValue::Bool(false) = vm.call_value(&args[1], [VmValue::str(line)], span)? {
            return Ok(VmValue::Nil);
        }
    }
}

/// 157: file_info(path) → {type: "file"|"dir"|"other", size, modified(ms)}. 없으면 nil.
pub(crate) fn b_file_info(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let path = str_arg("file_info", &args[0], span)?;
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(VmValue::Nil),
        Err(e) => return Err(RuntimeError::new(format!("file_info('{path}'): {e}"), span)),
    };
    let kind = match () {
        _ if meta.is_file() => "file",
        _ if meta.is_dir() => "dir",
        _ => "other",
    };
    let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    let mut m = OrderedMap::new();
    m.insert("type", VmValue::str(kind));
    m.insert("size", VmValue::Int(meta.len() as i64));
    m.insert("modified", modified.map_or(VmValue::Nil, |d| VmValue::Int(d.as_millis() as i64)));
    Ok(VmValue::map(m))
}

/// 158: file_copy(src, dst) → nil (dst가 있으면 덮어쓴다)
pub(crate) fn b_file_copy(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let src = str_arg("file_copy", &args[0], span)?;
    let dst = str_arg("file_copy", &args[1], span)?;
    std::fs::copy(src, dst).map_err(|e| RuntimeError::new(format!("file_copy('{src}', '{dst}'): {e}"), span))?;
    Ok(VmValue::Nil)
}

/// 159: dir_remove(path[, true]) → nil. 둘째 인자가 true면 안에 든 것까지 지운다 (심볼릭 링크는 따라가지 않음).
pub(crate) fn b_dir_remove(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let path = str_arg("dir_remove", &args[0], span)?;
    let all = match args.get(1) {
        None => false,
        Some(VmValue::Bool(b)) => *b,
        Some(other) => {
            let msg = format!("dir_remove(): 둘째 인자는 true나 false여야 함, {} 발견", other.type_name());
            return Err(RuntimeError::new(msg, span).with_kind(kind::ARGUMENT));
        }
    };
    let r = if all { std::fs::remove_dir_all(path) } else { std::fs::remove_dir(path) };
    r.map_err(|e| RuntimeError::new(format!("dir_remove('{path}'): {e}"), span))?;
    Ok(VmValue::Nil)
}

/// 160: glob(패턴) → 맞는 파일 경로들 (정렬됨). 패턴이 /로 끝나면 디렉터리를 찾는다.
pub(crate) fn b_glob(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let pat = str_arg("glob", &args[0], span)?;
    let found = crate::glob::glob(pat, &|dir| crate::permissions::may_read("glob", dir)).map_err(|e| {
        let (k, m) = match e {
            crate::glob::Error::Pattern(m) => (kind::VALUE, format!("glob('{pat}'): {m}")),
            crate::glob::Error::Io(m) => (kind::IO, format!("glob('{pat}'): {m}")),
            crate::glob::Error::Denied(m) => (kind::PERMISSION, m),
        };
        RuntimeError::new(m, span).with_kind(k)
    })?;
    Ok(VmValue::list(found.into_iter().map(VmValue::str).collect()))
}

/// 166: temp_dir() → 새로 만든 빈 임시 디렉터리의 경로 (지우는 것은 부른 쪽의 일)
pub(crate) fn b_temp_dir(_vm: &mut Vm, _args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let fail = |e: std::io::Error| RuntimeError::new(format!("temp_dir(): {e}"), span);
    let mut id = [0u8; 8];
    crate::digest::os_random(&mut id).map_err(fail)?;
    let dir = std::env::temp_dir().join(format!("bang-{:016x}", u64::from_le_bytes(id)));
    // 다른 사용자가 읽지 못하게 (Windows의 임시 폴더는 처음부터 사용자마다 따로다)
    #[cfg(unix)]
    let made = std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&dir);
    #[cfg(not(unix))]
    let made = std::fs::create_dir(&dir);
    made.map_err(fail)?;
    Ok(VmValue::str(path_str(&dir)))
}

// ── 경로 (Phase 52) — 문자열만 다루며 파일시스템에 접근하지 않는다 (path_abs 제외) ──

fn path_str(p: &std::path::Path) -> String {
    p.to_string_lossy().into_owned()
}

/// 125: path_join(a, b, ...) → OS 구분자로 이은 경로 (뒤 조각이 절대 경로면 거기서 다시 시작 — Python과 같음)
pub(crate) fn b_path_join(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    if args.is_empty() {
        return Err(RuntimeError::new("path_join(): 경로 조각이 하나 이상 필요", span).with_kind(kind::ARGUMENT));
    }
    let mut p = std::path::PathBuf::new();
    for a in &args {
        p.push(str_arg("path_join", a, span)?);
    }
    Ok(VmValue::str(path_str(&p)))
}

/// 126: path_basename(p) → 마지막 이름 ("a/b.txt" → "b.txt", 없으면 "")
pub(crate) fn b_path_basename(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let s = str_arg("path_basename", &args[0], span)?;
    let name = std::path::Path::new(s).file_name().map(|n| n.to_string_lossy().into_owned());
    Ok(VmValue::str(name.unwrap_or_default()))
}

/// 127: path_dirname(p) → 상위 경로 ("a/b.txt" → "a", "b.txt" → "", "/" → "")
pub(crate) fn b_path_dirname(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let s = str_arg("path_dirname", &args[0], span)?;
    let parent = std::path::Path::new(s).parent().map(path_str);
    Ok(VmValue::str(parent.unwrap_or_default()))
}

/// 128: path_ext(p) → 확장자, 점 없이 ("a.tar.gz" → "gz", 없으면 "")
pub(crate) fn b_path_ext(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let s = str_arg("path_ext", &args[0], span)?;
    let ext = std::path::Path::new(s).extension().map(|e| e.to_string_lossy().into_owned());
    Ok(VmValue::str(ext.unwrap_or_default()))
}

/// 129: path_abs(p) → 현재 디렉터리 기준 절대 경로 (파일이 없어도 됨, 심볼릭 링크는 풀지 않음)
pub(crate) fn b_path_abs(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let s = str_arg("path_abs", &args[0], span)?;
    std::path::absolute(s)
        .map(|p| VmValue::str(path_str(&p)))
        .map_err(|e| RuntimeError::new(format!("path_abs('{s}'): {e}"), span))
}
