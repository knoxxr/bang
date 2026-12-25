//! 단독 실행 파일 (Phase 73): `bang build app.bang -o app`.
//!
//! bang 실행 파일의 사본 끝에 프로그램을 붙인다: [실행 파일][묶음][묶음 길이 u64][표식]. 시작할 때 자기 끝에서 표식을
//! 찾으면 그 프로그램을 실행한다. 묶음에는 소스(메인·모듈), `asset()`이 읽을 파일, 권한·한도 플래그가 들어 있다.
//! 경로는 프로젝트 폴더 기준의 가상 경로로 바꿔 넣는다 — 만든 컴퓨터의 폴더 이름이 새어 나가지 않는다.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use crate::ast::{BinaryOp, ExprKind, FStringPart, Program};
use crate::ast_walk::{children, Node};
use crate::lexer::token::Span;

const MAGIC: &[u8; 16] = b"\0bang-bundle-1\0\n";

/// 묶음을 붙일 실행 파일이 같은 버전의 bang인지 알아보는 표시.
#[used]
static MARK: [u8; MARK_LEN] = mark();
const VERSION: &str = env!("CARGO_PKG_VERSION");
const MARK_HEAD: &str = "\0bang-runtime ";
const MARK_LEN: usize = MARK_HEAD.len() + VERSION.len() + 1;

const fn mark() -> [u8; MARK_LEN] {
    let mut out = [0u8; MARK_LEN];
    let (h, v) = (MARK_HEAD.as_bytes(), VERSION.as_bytes());
    let mut i = 0;
    while i < h.len() + v.len() {
        out[i] = if i < h.len() { h[i] } else { v[i - h.len()] };
        i += 1;
    }
    out
}

#[derive(Debug, Default)]
pub struct Bundle {
    /// 메인 파일의 가상 경로
    pub main: String,
    /// 실행할 때 적용할 권한·한도 플래그
    pub flags: Vec<String>,
    /// (부른 파일의 폴더, 적은 이름) → 가상 경로
    links: HashMap<(String, String), String>,
    pub files: BTreeMap<String, Vec<u8>>,
}

static ACTIVE: OnceLock<Bundle> = OnceLock::new();

/// 지금 실행 중인 프로그램이 묶음이면 그 내용.
pub fn active() -> Option<&'static Bundle> {
    ACTIVE.get()
}

/// 묶음에 든 모듈의 소스.
pub(crate) fn text(path: &str) -> Option<&'static str> {
    std::str::from_utf8(active()?.files.get(path)?).ok()
}

impl Bundle {
    /// dir에 있는 파일이 name이라고 적은 것.
    pub(crate) fn find(&self, dir: &str, name: &str) -> Option<&str> {
        if let Some(v) = self.links.get(&(dir.to_string(), name.to_string())) {
            return Some(v);
        }
        let path = virtual_join(dir, name)?;
        self.files.get_key_value(&path).map(|(k, _)| k.as_str())
    }

    fn encode(&self) -> Vec<u8> {
        fn put(out: &mut Vec<u8>, b: &[u8]) {
            out.extend_from_slice(&(b.len() as u64).to_le_bytes());
            out.extend_from_slice(b);
        }
        let mut out = Vec::new();
        put(&mut out, self.main.as_bytes());
        out.extend_from_slice(&(self.flags.len() as u64).to_le_bytes());
        self.flags.iter().for_each(|f| put(&mut out, f.as_bytes()));
        let mut links: Vec<_> = self.links.iter().collect();
        links.sort();
        out.extend_from_slice(&(links.len() as u64).to_le_bytes());
        for ((dir, name), to) in links {
            [dir, name, to].iter().for_each(|s| put(&mut out, s.as_bytes()));
        }
        out.extend_from_slice(&(self.files.len() as u64).to_le_bytes());
        for (path, data) in &self.files {
            put(&mut out, path.as_bytes());
            put(&mut out, data);
        }
        out
    }

    fn decode(b: &[u8]) -> Option<Self> {
        struct R<'a>(&'a [u8]);
        impl<'a> R<'a> {
            fn num(&mut self) -> Option<usize> {
                let (n, rest) = self.0.split_first_chunk::<8>()?;
                self.0 = rest;
                usize::try_from(u64::from_le_bytes(*n)).ok()
            }
            fn bytes(&mut self) -> Option<&'a [u8]> {
                let n = self.num()?;
                let (b, rest) = self.0.split_at_checked(n)?;
                self.0 = rest;
                Some(b)
            }
            fn str(&mut self) -> Option<String> {
                String::from_utf8(self.bytes()?.to_vec()).ok()
            }
        }
        let mut r = R(b);
        let mut out = Self { main: r.str()?, ..Self::default() };
        for _ in 0..r.num()? {
            out.flags.push(r.str()?);
        }
        for _ in 0..r.num()? {
            out.links.insert((r.str()?, r.str()?), r.str()?);
        }
        for _ in 0..r.num()? {
            out.files.insert(r.str()?, r.bytes()?.to_vec());
        }
        r.0.is_empty().then_some(out)
    }
}

/// 폴더 + 상대 이름 → 정리된 가상 경로. 위로 벗어나거나 절대 경로면 None.
fn virtual_join(dir: &str, name: &str) -> Option<String> {
    let mut out: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    if name.starts_with('/') {
        return None;
    }
    for p in name.split(['/', '\\']) {
        match p {
            "" | "." => {}
            ".." => {
                out.pop()?;
            }
            p => out.push(p),
        }
    }
    Some(out.join("/"))
}

// ── 실행 ──

/// 자기 자신이 묶음이면 읽어서 활성화한다. 보통의 bang이면 None (끝의 16바이트만 읽는다).
pub fn load() -> Result<Option<&'static Bundle>, String> {
    std::hint::black_box(&MARK);
    let Ok(mut f) = std::env::current_exe().and_then(std::fs::File::open) else { return Ok(None) };
    let mut tail = [0u8; 24];
    if f.seek(SeekFrom::End(-24)).is_err() || f.read_exact(&mut tail).is_err() || tail[8..] != MAGIC[..] {
        return Ok(None);
    }
    let len = u64::from_le_bytes(tail[..8].try_into().unwrap_or_default());
    let broken = || "실행 파일이 망가짐 — 다시 내려받거나 bang build로 다시 만드세요".to_string();
    let back = i64::try_from(len).ok().and_then(|n| n.checked_add(24)).ok_or_else(broken)?;
    f.seek(SeekFrom::End(-back)).map_err(|_| broken())?;
    let mut data = Vec::new();
    f.take(len).read_to_end(&mut data).map_err(|_| broken())?;
    let b = Bundle::decode(&data).ok_or_else(broken)?;
    Ok(Some(ACTIVE.get_or_init(|| b)))
}

// ── 만들기 ──

/// 만들다가 알게 된, 실행할 때 문제가 될 수 있는 것.
pub struct Note {
    pub file: PathBuf,
    pub span: Span,
    pub message: String,
}

pub struct Built {
    pub bundle: Bundle,
    pub modules: usize,
    pub warnings: Vec<Note>,
}

/// 실제 경로 → 가상 경로. 프로젝트 밖의 파일은 `@번호/` 아래에 둔다.
struct Places {
    root: PathBuf,
    outside: Vec<PathBuf>,
}

impl Places {
    fn name(&mut self, file: &Path) -> String {
        let rel = |p: &Path| {
            let parts: Vec<_> = p.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
            parts.join("/")
        };
        if let Ok(p) = file.strip_prefix(&self.root) {
            return rel(p);
        }
        for (i, dir) in self.outside.iter().enumerate() {
            if let Ok(p) = file.strip_prefix(dir) {
                return format!("@{}/{}", i + 1, rel(p));
            }
        }
        self.outside.push(file.parent().unwrap_or(file).to_path_buf());
        self.name(file)
    }
}

fn canonical(p: &Path) -> Result<PathBuf, String> {
    p.canonicalize().map_err(|e| format!("{}: {e}", p.display()))
}

/// 메인 파일에서 시작해 import와 asset을 따라가며 묶는다. `load(경로, 소스)`는 모듈을 검사하고 AST를 돌려준다
/// (문제가 있으면 알리고 None).
pub fn collect(
    main: &Path,
    include: &[String],
    load: &mut dyn FnMut(&Path, &str) -> Option<Program>,
) -> Result<Built, Vec<Note>> {
    let fail = |file: &Path, span: Span, message: String| vec![Note { file: file.to_path_buf(), span, message }];
    let start = Span::new(0, 0);
    let main = canonical(main).map_err(|e| fail(main, start, e))?;
    let home = main.parent().unwrap_or(Path::new(""));
    let root = home.ancestors().find(|d| d.join(crate::pkg::MANIFEST).is_file()).unwrap_or(home);
    let mut places = Places { root: root.to_path_buf(), outside: Vec::new() };
    let mut bundle = Bundle { main: places.name(&main), ..Bundle::default() };
    let mut warnings = Vec::new();
    let mut modules = 0;
    let mut queue = VecDeque::from([main]);
    while let Some(file) = queue.pop_front() {
        let here = places.name(&file);
        if bundle.files.contains_key(&here) {
            continue;
        }
        let source = std::fs::read_to_string(&file).map_err(|e| fail(&file, start, e.to_string()))?;
        let Some(prog) = load(&file, &source) else { return Err(Vec::new()) };
        bundle.files.insert(here.clone(), source.into_bytes());
        modules += 1;
        let dir = file.parent().unwrap_or(Path::new("")).to_path_buf();
        let virtual_dir = here.rsplit_once('/').map_or("", |(d, _)| d).to_string();
        let mut uses = Vec::new();
        prog.stmts.iter().for_each(|s| find_uses(Node::Stmt(s), &mut uses));
        for u in uses {
            let link = |bundle: &mut Bundle, to: String, spec: &str| {
                bundle.links.insert((virtual_dir.clone(), spec.to_string()), to);
            };
            match u.what {
                What::Import(Some(spec)) if spec.starts_with("std/") && !spec.ends_with(".bang") => {}
                What::Import(Some(spec)) => {
                    let found = crate::module::resolve_module(&spec, dir.to_str())
                        .and_then(|p| p.canonicalize().ok())
                        .ok_or_else(|| fail(&file, u.span, format!("모듈을 찾을 수 없음: '{spec}'")))?;
                    link(&mut bundle, places.name(&found), &spec);
                    queue.push_back(found);
                }
                What::Asset(Some((name, whole))) => {
                    let path = canonical(&dir.join(&name)).map_err(|e| fail(&file, u.span, format!("asset(): {e}")))?;
                    let to = places.name(&path);
                    if whole {
                        link(&mut bundle, to, &name);
                    }
                    add_files(&path, &mut places, &mut bundle).map_err(|e| fail(&file, u.span, e))?;
                }
                What::Import(None) | What::Asset(None) if include.is_empty() => {
                    let name = if matches!(u.what, What::Import(_)) { "import" } else { "asset" };
                    warnings.push(Note {
                        file: file.clone(),
                        span: u.span,
                        message: format!(
                            "{name}()에 넘기는 이름을 미리 알 수 없음 — 쓰일 파일을 --include로 넣어 주세요"
                        ),
                    });
                }
                What::Import(None) | What::Asset(None) => {}
            }
        }
    }
    for p in include {
        let add = canonical(Path::new(p)).and_then(|p| add_files(&p, &mut places, &mut bundle));
        add.map_err(|e| fail(Path::new(p), start, format!("--include: {e}")))?;
    }
    Ok(Built { bundle, modules, warnings })
}

/// 파일 또는 폴더 전체(.git 제외)를 넣는다.
fn add_files(path: &Path, places: &mut Places, b: &mut Bundle) -> Result<(), String> {
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    if !path.is_dir() {
        let data = std::fs::read(path).map_err(err)?;
        b.files.entry(places.name(path)).or_insert(data);
        return Ok(());
    }
    for entry in std::fs::read_dir(path).map_err(err)? {
        let entry = entry.map_err(err)?;
        if entry.file_name() != ".git" {
            add_files(&entry.path(), places, b)?;
        }
    }
    Ok(())
}

enum What {
    /// import한 이름 (글자로 적혀 있지 않으면 None)
    Import(Option<String>),
    /// 읽을 파일(true) 또는 폴더(false — `asset("public/" + 이름)`)
    Asset(Option<(String, bool)>),
}

struct Use {
    what: What,
    span: Span,
}

fn find_uses(n: Node, out: &mut Vec<Use>) {
    if let Node::Expr(e) = n {
        if let ExprKind::Call { callee, args } = &e.kind {
            let name = match &callee.kind {
                ExprKind::Ident(n) => n.as_str(),
                _ => "",
            };
            match (name, args.first().map(|a| &a.kind)) {
                ("import", Some(ExprKind::Str(s))) => {
                    out.push(Use { what: What::Import(Some(s.clone())), span: e.span })
                }
                ("import", Some(_)) => out.push(Use { what: What::Import(None), span: e.span }),
                ("asset", Some(arg)) => out.push(Use { what: What::Asset(asset_name(arg)), span: e.span }),
                _ => {}
            }
        }
    }
    children(n, &mut |c| find_uses(c, out));
}

/// asset 인자에서 미리 알 수 있는 것: 글자면 그 파일, `"폴더/" + …`·`f"폴더/{…}"`면 그 폴더.
fn asset_name(arg: &ExprKind) -> Option<(String, bool)> {
    let head = match arg {
        ExprKind::Str(s) => return Some((s.clone(), true)),
        ExprKind::Binary { op: BinaryOp::Add, left, .. } => match asset_name(&left.kind)? {
            (s, true) => s,
            dir => return Some(dir),
        },
        ExprKind::FString(parts) => match parts.first() {
            Some(FStringPart::Lit(s)) => s.clone(),
            _ => return None,
        },
        _ => return None,
    };
    head.rfind('/').map(|i| (head[..i].to_string(), false)).filter(|(d, _)| !d.is_empty())
}

/// 실행 파일을 쓴다. runtime은 붙일 bang 실행 파일(다른 운영체제의 것일 수 있다).
pub fn write(runtime: &Path, out: &Path, b: &Bundle) -> Result<u64, String> {
    let exe = std::fs::read(runtime).map_err(|e| format!("{}: {e}", runtime.display()))?;
    if !contains(&exe, &MARK) {
        return Err(format!("{}은(는) bang v{VERSION} 실행 파일이 아님", runtime.display()));
    }
    let payload = b.encode();
    // 옆에 다 쓴 뒤 이름을 바꾼다 — 실행 중인 옛 파일이 있어도, 중간에 실패해도 괜찮게
    let tmp = out.with_file_name(format!(
        ".{}.{}",
        out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        std::process::id()
    ));
    let save = || -> std::io::Result<u64> {
        let mut f = std::fs::File::create(&tmp)?;
        for part in [&exe[..], &payload, &(payload.len() as u64).to_le_bytes(), MAGIC] {
            f.write_all(part)?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(0o755))?;
        }
        let size = f.metadata()?.len();
        drop(f);
        std::fs::rename(&tmp, out)?;
        Ok(size)
    };
    save().map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", out.display())
    })
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    let first = needle.first().copied().unwrap_or(0);
    let mut rest = hay;
    while let Some(i) = rest.iter().position(|b| *b == first) {
        if rest[i..].starts_with(needle) {
            return true;
        }
        rest = &rest[i + 1..];
    }
    false
}

/// 실행 파일이 가상 경로 밖을 가리키는 이름을 쓰지 않는지 (asset의 인자).
pub(crate) fn is_relative(name: &str) -> bool {
    !name.is_empty() && Path::new(name).components().all(|c| !matches!(c, Component::RootDir | Component::Prefix(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_roundtrip() {
        let mut b = Bundle { main: "app.bang".into(), flags: vec!["--sandbox".into()], ..Bundle::default() };
        b.files.insert("lib/a.bang".into(), b"let x = 1".to_vec());
        b.files.insert("p/i.png".into(), vec![0, 255]);
        b.links.insert(("".into(), "a".into()), "lib/a.bang".into());
        let bytes = b.encode();
        let d = Bundle::decode(&bytes).unwrap();
        assert_eq!((&d.main, &d.flags, &d.files, &d.links), (&b.main, &b.flags, &b.files, &b.links));
        for cut in 0..bytes.len() {
            assert!(Bundle::decode(&bytes[..cut]).is_none());
        }
        assert_eq!(d.find("", "a"), Some("lib/a.bang"));
        assert_eq!(d.find("lib", "../p/./i.png"), Some("p/i.png"));
        assert_eq!(d.find("lib", "../../p/i.png"), None);
        assert_eq!(d.find("", "/p/i.png"), None);
    }
}
