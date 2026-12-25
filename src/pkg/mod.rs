//! 패키지 (Phase 23, Phase 73에서 다시 씀) — 중앙 레지스트리 없이 git 저장소를 의존성으로 쓴다.
//!
//! bang.toml은 원하는 것("이 저장소의 v1")을, bang.lock은 실제로 받은 것(커밋)을 적는다.
//! 둘을 함께 커밋하면 어디서 설치해도 같은 코드를 받는다.
//!
//!   [dependencies]
//!   mathutils = "https://github.com/user/mathutils@v1.0.0"

pub mod install;

pub const MANIFEST: &str = "bang.toml";
pub const LOCK: &str = "bang.lock";

/// 하나의 의존성: 값은 "git-url" 또는 "git-url@rev"(태그·브랜치·커밋).
#[derive(Debug, Clone, PartialEq)]
pub struct Dependency {
    pub name: String,
    pub url: String,
    pub rev: Option<String>,
}

impl Dependency {
    pub fn new(name: &str, spec: &str) -> Result<Self, String> {
        let (url, rev) = split_spec(spec);
        check_name(name)?;
        if url.is_empty() || url.starts_with('-') || url.contains("::") || url.chars().any(char::is_control) {
            return Err(format!("저장소 주소가 잘못됨: '{url}'"));
        }
        if let Some(r) = &rev {
            if r.is_empty() || r.starts_with('-') || r.contains("..") || r.contains(':') || r.contains(' ') {
                return Err(format!("판 이름이 잘못됨: '{r}'"));
            }
        }
        Ok(Self { name: name.to_string(), url, rev })
    }

    pub fn spec(&self) -> String {
        match &self.rev {
            Some(r) => format!("{}@{r}", self.url),
            None => self.url.clone(),
        }
    }
}

/// 이름은 bang_modules/ 아래의 폴더 이름이자 import에 쓰는 이름이다 — 경로가 될 수 없는 글자만 받는다.
fn check_name(name: &str) -> Result<(), String> {
    let ok = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
    if name.is_empty() || name.starts_with('-') || !name.chars().all(ok) {
        return Err(format!("패키지 이름이 잘못됨: '{name}' (글자·숫자·_·-만 가능)"));
    }
    Ok(())
}

/// "url@rev"를 나눈다. 주소 안의 @(ssh://git@host/...)는 판 표시가 아니다.
fn split_spec(spec: &str) -> (String, Option<String>) {
    if let Some((u, r)) = spec.rsplit_once('@') {
        if u.split_once("://").is_some_and(|(_, rest)| rest.contains('/')) {
            return (u.to_string(), Some(r.to_string()));
        }
    }
    (spec.to_string(), None)
}

/// 주소에서 이름을 짐작한다: https://github.com/u/mathutils.git@v1 → mathutils
pub fn name_from_url(spec: &str) -> Option<String> {
    let (url, _) = split_spec(spec);
    let last = url.trim_end_matches('/').rsplit(['/', ':', '\\']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    let name = name.strip_prefix("bang-").unwrap_or(name);
    check_name(name).ok().map(|_| name.to_string())
}

/// `키 = "값"` 줄들을 섹션별로 읽는다 (TOML의 작은 부분집합): (섹션, 키, 값, 줄 번호)
fn entries(text: &str) -> Vec<(String, String, Result<String, String>, usize)> {
    let mut section = String::new();
    let mut out = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.split(']').next()) {
            section = s.trim().to_string();
            continue;
        }
        let (key, val) = line.split_once('=').unwrap_or((line, ""));
        let val = val.trim();
        let value = match val.strip_prefix('"').and_then(|v| v.split_once('"')) {
            Some((v, rest)) if rest.trim().is_empty() || rest.trim().starts_with('#') => Ok(v.to_string()),
            _ => Err(val.to_string()),
        };
        out.push((section.clone(), key.trim().trim_matches('"').to_string(), value, i + 1));
    }
    out
}

/// bang.toml의 [dependencies]. 읽을 수 없는 줄은 에러다(조용히 빠지지 않는다).
pub fn parse_manifest(text: &str) -> Result<Vec<Dependency>, String> {
    let mut deps: Vec<Dependency> = Vec::new();
    for (section, key, value, line) in entries(text) {
        if section != "dependencies" {
            continue;
        }
        let at = |m: String| format!("{MANIFEST} {line}번째 줄: {m}");
        let spec = value.map_err(|v| at(format!("이름 = \"git 주소\" 꼴이어야 함: '{key} = {v}'")))?;
        let dep = Dependency::new(&key, &spec).map_err(at)?;
        if deps.iter().any(|d| d.name == dep.name) {
            return Err(at(format!("'{}'가 두 번 적혀 있음", dep.name)));
        }
        deps.push(dep);
    }
    Ok(deps)
}

/// [package]의 name.
pub fn package_name(text: &str) -> Option<String> {
    let found = entries(text).into_iter().find(|(s, k, _, _)| s == "package" && k == "name");
    found.and_then(|(_, _, v, _)| v.ok()).filter(|v| !v.is_empty())
}

/// 의존성 목록 → [dependencies] 섹션 글.
pub fn serialize_manifest(deps: &[Dependency]) -> String {
    let lines: String = deps.iter().map(|d| format!("{} = \"{}\"\n", d.name, d.spec())).collect();
    format!("[dependencies]\n{lines}")
}

/// 받은 것의 기록 한 줄.
#[derive(Debug, Clone, PartialEq)]
pub struct Locked {
    pub dep: Dependency,
    /// 전체 커밋 해시
    pub commit: String,
}

pub fn parse_lock(text: &str) -> Result<Vec<Locked>, String> {
    let mut out: Vec<Locked> = Vec::new();
    for (name, key, value, line) in entries(text) {
        let bad = |m: &str| format!("{LOCK} {line}번째 줄: {m} — 지우고 bang install을 다시 하면 새로 만듭니다");
        let value = value.map_err(|_| bad("읽을 수 없음"))?;
        if out.last().is_none_or(|l| l.dep.name != name) {
            check_name(&name).map_err(|e| bad(&e))?;
            out.push(Locked { dep: Dependency { name, url: String::new(), rev: None }, commit: String::new() });
        }
        let Some(cur) = out.last_mut() else { continue };
        match key.as_str() {
            "source" => cur.dep = Dependency::new(&cur.dep.name, &value).map_err(|e| bad(&e))?,
            "commit" if value.len() >= 40 && value.bytes().all(|b| b.is_ascii_hexdigit()) => cur.commit = value,
            _ => return Err(bad("읽을 수 없음")),
        }
    }
    match out.iter().find(|l| l.commit.is_empty() || l.dep.url.is_empty()) {
        Some(l) => Err(format!("{LOCK}: '{}'에 source와 commit이 모두 있어야 함", l.dep.name)),
        None => Ok(out),
    }
}

pub fn serialize_lock(locked: &[Locked]) -> String {
    let mut sorted: Vec<&Locked> = locked.iter().collect();
    sorted.sort_by(|a, b| a.dep.name.cmp(&b.dep.name));
    let mut out = String::from("# bang install이 만든 파일입니다. 고치지 말고 저장소에 함께 커밋하세요.\n");
    for l in sorted {
        out.push_str(&format!("\n[{}]\nsource = \"{}\"\ncommit = \"{}\"\n", l.dep.name, l.dep.spec(), l.commit));
    }
    out
}

/// 기존 bang.toml 텍스트의 `[dependencies]` 섹션만 새 목록으로 바꾼다 (Phase 62).
/// `[package]` 등 다른 섹션·주석·순서는 그대로 둔다. 섹션이 없으면 끝에 붙인다.
pub fn update_manifest(existing: &str, deps: &[Dependency]) -> String {
    let section = serialize_manifest(deps);
    let mut out = String::new();
    let mut in_deps = false;
    let mut replaced = false;
    for line in existing.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            if in_deps {
                // 다음 섹션 앞에 빈 줄 하나
                out.push('\n');
            }
            in_deps = t == "[dependencies]";
            if in_deps {
                out.push_str(&section);
                replaced = true;
                continue;
            }
        }
        if in_deps {
            continue; // 옛 의존성 줄은 버린다 (새 목록으로 대체)
        }
        out.push_str(line);
        out.push('\n');
    }
    if !replaced {
        if !out.is_empty() && !out.ends_with("\n\n") {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push('\n');
        }
        out.push_str(&section);
    }
    out
}

/// 의존성 추가/갱신 (같은 이름이면 교체).
pub fn upsert(deps: &mut Vec<Dependency>, dep: Dependency) {
    if let Some(existing) = deps.iter_mut().find(|d| d.name == dep.name) {
        *existing = dep;
    } else {
        deps.push(dep);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dep(name: &str, spec: &str) -> Dependency {
        Dependency::new(name, spec).unwrap()
    }

    #[test]
    fn manifest_reads_dependencies_only() {
        let m = "[package]\nname = \"app\"\nversion = \"1\"\n\n[dependencies]\n# 수학\nmathutils = \"https://github.com/u/mathutils@v1.0.0\"  # 고정\nutil = \"https://github.com/u/util\"\n";
        let deps = parse_manifest(m).unwrap();
        assert_eq!(
            deps,
            [dep("mathutils", "https://github.com/u/mathutils@v1.0.0"), dep("util", "https://github.com/u/util")]
        );
        assert_eq!((deps[0].rev.as_deref(), deps[1].rev.as_deref()), (Some("v1.0.0"), None));
        assert_eq!(package_name(m).as_deref(), Some("app"));
        assert_eq!(parse_manifest(&serialize_manifest(&deps)).unwrap(), deps);
        assert!(parse_manifest("[package]\nname = \"x\"\n").unwrap().is_empty());
    }

    #[test]
    fn bad_manifests_are_reported() {
        for (line, want) in [
            ("a", "2번째 줄"),
            ("a = https://h/a", "꼴이어야"),
            ("\"../x\" = \"https://h/a\"", "이름이 잘못됨"),
            ("a = \"--upload-pack=x\"", "주소가 잘못됨"),
            ("a = \"ext::sh -c x\"", "주소가 잘못됨"),
            ("a = \"https://h/a@--x\"", "판 이름이 잘못됨"),
            ("a = \"https://h/a\"\na = \"https://h/b\"", "두 번"),
        ] {
            let e = parse_manifest(&format!("[dependencies]\n{line}\n")).unwrap_err();
            assert!(e.contains(want), "{line}: {e}");
        }
    }

    #[test]
    fn specs_split_at_the_revision() {
        let split = |s: &str| (dep("a", s).url, dep("a", s).rev);
        assert_eq!(split("ssh://git@host/u/r"), ("ssh://git@host/u/r".into(), None));
        assert_eq!(split("ssh://git@host/u/r@v2"), ("ssh://git@host/u/r".into(), Some("v2".into())));
        assert_eq!(split("git@github.com:u/r.git"), ("git@github.com:u/r.git".into(), None));
        assert_eq!(split("https://h/r@feature/x"), ("https://h/r".into(), Some("feature/x".into())));
        assert_eq!(name_from_url("https://h/u/bang-web.git@v1").as_deref(), Some("web"));
        assert_eq!(name_from_url("git@h:u/tools").as_deref(), Some("tools"));
        assert_eq!(name_from_url("https://h/u/a.b"), None);
    }

    #[test]
    fn lock_roundtrip_and_errors() {
        let l = vec![
            Locked { dep: dep("b", "https://h/b"), commit: "a".repeat(40) },
            Locked { dep: dep("a", "https://h/a@v1"), commit: "b".repeat(40) },
        ];
        let text = serialize_lock(&l);
        assert_eq!(parse_lock(&text).unwrap(), [l[1].clone(), l[0].clone()]);
        assert!(parse_lock("[a]\nsource = \"https://h/a\"\n").is_err());
        assert!(parse_lock("[a]\nsource = \"https://h/a\"\ncommit = \"zz\"\n").is_err());
        assert!(parse_lock("").unwrap().is_empty());
    }

    #[test]
    fn upsert_replaces() {
        let mut deps = vec![dep("a", "https://h/1")];
        upsert(&mut deps, dep("a", "https://h/2@v2"));
        assert_eq!(deps, [dep("a", "https://h/2@v2")]);
    }

    #[test]
    fn update_manifest_keeps_other_sections() {
        let deps = [dep("a", "https://x/a@v1")];
        let src =
            "# 내 앱\n[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nold = \"https://x/old\"\n";
        assert_eq!(
            update_manifest(src, &deps),
            "# 내 앱\n[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\na = \"https://x/a@v1\"\n"
        );
        // 의존성 섹션 뒤에 다른 섹션이 있어도 보존
        let src2 = "[dependencies]\nold = \"u\"\n[extra]\nk = 1\n";
        assert_eq!(update_manifest(src2, &deps), "[dependencies]\na = \"https://x/a@v1\"\n\n[extra]\nk = 1\n");
        // 섹션이 없으면 끝에 추가
        assert_eq!(
            update_manifest("[package]\nname = \"p\"\n", &deps),
            "[package]\nname = \"p\"\n\n[dependencies]\na = \"https://x/a@v1\"\n"
        );
        assert_eq!(update_manifest("", &deps), "[dependencies]\na = \"https://x/a@v1\"\n");
    }
}
