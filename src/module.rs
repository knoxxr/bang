//! import — 모듈 해석·실행·작업별 인스턴스 (Phase 67에서 vm.rs에서 분리).
//!
//! 모듈은 한 번만 실행된다. 처음 import한 작업이 그 인스턴스를 갖고, 갓 실행된 상태의 사본을 프로세스
//! 전체 표에 남긴다. 다른 작업이 같은 모듈을 처음 import하면 다시 실행하지 않고 그 사본을 복사해 간다 —
//! 그래서 모듈 안의 상태도 작업 사이에 공유되지 않는다 (헌법 1조).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::cycles::StateRef;
use crate::isolate::Isolator;
use crate::lexer::token::Span;
use crate::omap::OrderedMap;
use crate::runtime::{kind, RuntimeError};
use crate::value::VmValue;
use crate::vm::Vm;

/// 갓 실행된 상태의 모듈 사본 (정규화 경로 → export 맵). 직접 쓰지 않고 항상 복사해 간다.
fn pristine() -> &'static Mutex<HashMap<String, VmValue>> {
    static CACHE: OnceLock<Mutex<HashMap<String, VmValue>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 실행 파일에 들어 있는 표준 모듈 (Phase 71): `import("std/http")`.
const EMBEDDED: &[(&str, &str)] = &[
    ("std/claude", include_str!("std/claude.bang")),
    ("std/cli", include_str!("std/cli.bang")),
    ("std/http", include_str!("std/http.bang")),
    ("std/log", include_str!("std/log.bang")),
    ("std/mcp", include_str!("std/mcp.bang")),
    ("std/tool", include_str!("std/tool.bang")),
];

pub(crate) fn embedded_names() -> impl Iterator<Item = &'static str> {
    EMBEDDED.iter().map(|(n, _)| *n)
}

fn embedded(name: &str) -> Option<&'static str> {
    EMBEDDED.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
}

/// 실행 파일 안에 있는 모듈인가 (표준 모듈, 또는 bang build로 묶은 것).
fn inside(path: &str) -> bool {
    embedded(path).is_some() || crate::bundle::text(path).is_some()
}

/// 모듈의 소스 (에러가 난 줄을 보여 줄 때). 읽을 수 없으면 빈 문자열.
pub fn source_of(path: &str) -> String {
    let inside = embedded(path).or_else(|| crate::bundle::text(path));
    inside.map(String::from).or_else(|| std::fs::read_to_string(path).ok()).unwrap_or_default()
}

/// 한 작업이 import한 모듈들. 모듈을 실행하는 하위 VM과 함께 쓴다.
#[derive(Default)]
pub(crate) struct Modules {
    loaded: HashMap<String, VmValue>,
    /// 실행 중인 모듈 (순환 import 감지)
    loading: Vec<String>,
}

fn import_err(msg: String, span: Span) -> RuntimeError {
    RuntimeError::new(format!("import(): {msg}"), span).with_kind(kind::IMPORT)
}

impl Vm {
    pub(crate) fn import(&mut self, spec: &str, base: Option<&str>, span: Span) -> Result<VmValue, RuntimeError> {
        let path = locate(spec, base).map_err(|m| import_err(m, span))?;
        // 캐시 키: 정규화된 절대경로 (실패 시 해석된 경로)
        let real = if inside(&path) { None } else { std::fs::canonicalize(&path).ok() };
        let key = real.map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone());
        let mut m = self.modules.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(v) = m.loaded.get(&key) {
            return Ok(v.clone());
        }
        if m.loading.contains(&key) {
            return Err(import_err(format!("순환 import 감지: '{path}'"), span));
        }
        let ready = pristine().lock().unwrap_or_else(|p| p.into_inner()).get(&key).cloned();
        if let Some(v) = ready {
            let mut iso = Isolator::new();
            let v = iso.isolate(v);
            m.loaded.insert(key, v.clone());
            drop(m);
            self.adopt_states(iso.finish());
            return Ok(v);
        }
        m.loading.push(key.clone());
        drop(m);
        let r = self.run_module(&path, span);
        let mut m = self.modules.lock().unwrap_or_else(|p| p.into_inner());
        m.loading.retain(|k| *k != key);
        let v = r?;
        m.loaded.insert(key.clone(), v.clone());
        drop(m);
        let mut iso = Isolator::new();
        let copy = iso.isolate(v.clone());
        iso.finish();
        pristine().lock().unwrap_or_else(|p| p.into_inner()).entry(key).or_insert(copy);
        Ok(v)
    }

    /// 모듈 파일을 읽어 하위 VM에서 실행하고 export 맵(최상위 이름 → 값, 선언 순서)을 만든다.
    fn run_module(&mut self, path: &str, span: Span) -> Result<VmValue, RuntimeError> {
        fn first<E: std::fmt::Display>(e: &[E]) -> String {
            e.first().map(|x| x.to_string()).unwrap_or_default()
        }
        let source = match embedded(path).or_else(|| crate::bundle::text(path)) {
            Some(s) => s.to_string(),
            None => std::fs::read_to_string(path).map_err(|e| import_err(format!("'{path}': {e}"), span))?,
        };
        let tokens = crate::lexer::Lexer::new(&source)
            .tokenize()
            .map_err(|e| import_err(format!("렉서 오류 in '{path}': {}", first(&e)), span))?;
        let prog = crate::parser::Parser::new(tokens)
            .parse()
            .map_err(|e| import_err(format!("파서 오류 in '{path}': {}", first(&e)), span))?;
        let out = crate::compiler::compile_with_file(&prog, Some(path))
            .map_err(|e| import_err(format!("컴파일 오류 in '{path}': {}", first(&e)), span))?;
        // 모듈의 최상위 print는 메인 프로그램 출력으로 보낸다. 모듈 표는 함께 쓴다.
        let mut sub = Vm::new(0, self.output.clone());
        sub.modules = self.modules.clone();
        sub.run(out.main_fn).map_err(|e| {
            let mut out = import_err(format!("모듈 실행 오류 in '{path}': {e}"), span);
            out.trace = e.trace;
            out
        })?;
        let mut map = OrderedMap::with_capacity(sub.globals.names.len());
        for (i, name) in sub.globals.names.iter().enumerate() {
            map.insert(name.as_str(), sub.globals.get(i).unwrap_or(VmValue::Nil));
        }
        self.adopt_states(vec![StateRef::Globals(sub.globals.clone())]);
        Ok(VmValue::map(map))
    }
}

/// import가 가리키는 파일의 경로 (표준 모듈이면 `std/이름`).
fn locate(spec: &str, base: Option<&str>) -> Result<String, String> {
    if embedded(spec).is_some() {
        return Ok(spec.to_string());
    }
    if spec.starts_with("std/") && !spec.ends_with(".bang") {
        let names: Vec<&str> = embedded_names().collect();
        return Err(format!("표준 모듈이 없음: '{spec}' (가능: {})", names.join(", ")));
    }
    if let Some(p) = crate::bundle::active().and_then(|b| b.find(base.unwrap_or(""), spec)) {
        return Ok(p.to_string());
    }
    let found = resolve_module(spec, base);
    let missing = || match declared(spec, base) {
        true => format!("모듈을 찾을 수 없음: '{spec}' — bang.toml에 적힌 의존성입니다. bang install로 받으세요"),
        false => format!("모듈을 찾을 수 없음: '{spec}' (bang_modules/ 또는 BANG_PATH 확인)"),
    };
    found.map(|p| p.to_string_lossy().into_owned()).ok_or_else(missing)
}

/// 이 프로젝트의 bang.toml에 의존성으로 적혀 있는가.
fn declared(name: &str, base: Option<&str>) -> bool {
    let dir = std::path::absolute(base.filter(|b| !b.is_empty()).unwrap_or(".")).unwrap_or_default();
    let manifest = dir.ancestors().find_map(|d| std::fs::read_to_string(d.join("bang.toml")).ok());
    let deps = manifest.and_then(|m| crate::pkg::parse_manifest(&m).ok());
    deps.is_some_and(|deps| deps.iter().any(|d| d.name == name))
}

/// 실행하지 않고 보기: 모듈의 정규화된 경로와 소스. open은 아직 저장하지 않은 파일들의 내용.
pub(crate) fn find(
    spec: &str,
    base: Option<&str>,
    open: &HashMap<PathBuf, String>,
) -> Result<(String, String), String> {
    let path = locate(spec, base)?;
    if embedded(&path).is_some() {
        return Ok((path.clone(), source_of(&path)));
    }
    let real = std::fs::canonicalize(&path).unwrap_or_else(|_| PathBuf::from(&path));
    let source = match open.get(&real) {
        Some(s) => s.clone(),
        None => std::fs::read_to_string(&real).map_err(|e| format!("모듈을 읽을 수 없음: '{spec}' ({e})"))?,
    };
    Ok((real.to_string_lossy().into_owned(), source))
}

/// import 모듈 해석. 바레 이름은 검색 경로에서 찾고, 경로/확장자가 있으면 직접 경로.
pub(crate) fn resolve_module(spec: &str, base: Option<&str>) -> Option<PathBuf> {
    // 기준 디렉터리: import를 쓴 파일이 있는 곳. 없으면(REPL·표준 입력) 현재 디렉터리.
    let base: PathBuf = base.map(PathBuf::from).unwrap_or_default();
    // 직접 경로: .bang 확장자나 경로 구분자 포함
    if spec.ends_with(".bang") || spec.contains('/') || spec.contains('\\') {
        return Some(base.join(spec)).filter(|p| p.is_file());
    }
    // 바레 이름: 기준 디렉터리의 name.bang → 기준에서 위로 올라가며 bang_modules/ → BANG_PATH
    let pkg = |dir: &Path| {
        ["", "main", "lib"].map(|f| {
            let file = if f.is_empty() { spec } else { f };
            dir.join(format!("bang_modules/{spec}/{file}.bang"))
        })
    };
    let mut candidates: Vec<PathBuf> = vec![base.join(format!("{spec}.bang"))];
    candidates.extend(pkg(&base));
    let abs_base = std::fs::canonicalize(if base.as_os_str().is_empty() { Path::new(".") } else { base.as_path() });
    if let Ok(abs) = abs_base {
        for anc in abs.ancestors().skip(1) {
            candidates.extend(pkg(anc));
        }
    }
    if let Ok(bp) = std::env::var("BANG_PATH") {
        for dir in std::env::split_paths(&bp).filter(|d| !d.as_os_str().is_empty()) {
            candidates.push(dir.join(format!("{spec}.bang")));
            candidates.push(dir.join(format!("{spec}/{spec}.bang")));
            candidates.push(dir.join(format!("{spec}/main.bang")));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

pub(crate) fn new_modules() -> Arc<Mutex<Modules>> {
    Arc::new(Mutex::new(Modules::default()))
}
