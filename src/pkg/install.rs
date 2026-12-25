//! 의존성 받기: bang add · install · update · remove.
//!
//! 받은 저장소의 bang.toml에 적힌 의존성도 함께, 모두 bang_modules/ 바로 아래에 받는다. import는 위로 올라가며
//! bang_modules/를 찾으므로 패키지 안에서도 보인다. 같은 이름을 서로 다른 판으로 원하면 에러이고, 프로젝트의
//! bang.toml에 직접 적은 것이 이긴다.

use super::{name_from_url, parse_lock, parse_manifest, serialize_lock, update_manifest, upsert, Dependency, Locked};
use super::{LOCK, MANIFEST};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const DIR: &str = "bang_modules";

/// 무엇을 새로 정할지.
enum Mode<'a> {
    /// 기록(bang.lock)대로. 새로 생긴 것만 정한다.
    Lock,
    /// 기록과 조금이라도 다르면 에러 (CI)
    Locked,
    /// 이 이름들(비면 전부)을 지금의 최신 커밋으로
    Update(&'a [String]),
}

/// bang add/install/update/remove. 에러는 사람이 읽을 글.
pub fn run(cmd: &str, args: &[String]) -> Result<(), String> {
    let root = Path::new("");
    match (cmd, args) {
        ("add", [spec]) => {
            let name = name_from_url(spec).ok_or("주소에서 이름을 정할 수 없음 — bang add <이름> <주소>로 적어 주세요")?;
            add(root, &name, spec)
        }
        ("add", [name, spec]) => add(root, name, spec),
        ("install", []) => install(root, Mode::Lock),
        ("install", [flag]) if flag == "--locked" => install(root, Mode::Locked),
        ("update", names) if !names.iter().any(|n| n.starts_with('-')) => {
            let deps = manifest(root)?;
            let lock = read_lock(root)?;
            if let Some(n) = names.iter().find(|n| !deps.iter().chain(lock.iter().map(|l| &l.dep)).any(|d| d.name == **n)) {
                return Err(format!("'{n}'라는 의존성이 없음"));
            }
            install(root, Mode::Update(names))
        }
        ("remove", [name]) => remove(root, name),
        _ => Err("사용법:\n  bang add [이름] <git 주소[@판]>\n  bang install [--locked]\n  bang update [이름...]\n  bang remove <이름>".into()),
    }
}

fn read(path: PathBuf) -> Result<String, String> {
    match std::fs::read_to_string(&path) {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn write(path: PathBuf, text: &str) -> Result<(), String> {
    std::fs::write(&path, text).map_err(|e| format!("{} 쓰기 실패: {e}", path.display()))
}

fn manifest(root: &Path) -> Result<Vec<Dependency>, String> {
    parse_manifest(&read(root.join(MANIFEST))?)
}

fn read_lock(root: &Path) -> Result<Vec<Locked>, String> {
    parse_lock(&read(root.join(LOCK))?)
}

fn add(root: &Path, name: &str, spec: &str) -> Result<(), String> {
    let dep = Dependency::new(name, spec)?;
    let before = read(root.join(MANIFEST))?;
    let mut deps = parse_manifest(&before)?;
    upsert(&mut deps, dep);
    write(root.join(MANIFEST), &update_manifest(&before, &deps))?;
    let r = install(root, Mode::Update(&[name.to_string()]));
    if r.is_err() {
        // 받지 못한 것을 적어 두지 않는다
        if before.is_empty() {
            let _ = std::fs::remove_file(root.join(MANIFEST));
        } else {
            write(root.join(MANIFEST), &before)?;
        }
    }
    r
}

fn remove(root: &Path, name: &str) -> Result<(), String> {
    let text = read(root.join(MANIFEST))?;
    let mut deps = parse_manifest(&text)?;
    let before = deps.len();
    deps.retain(|d| d.name != name);
    if deps.len() == before {
        return Err(format!("{MANIFEST}에 '{name}'이 없음"));
    }
    let old = read_lock(root)?;
    write(root.join(MANIFEST), &update_manifest(&text, &deps))?;
    install(root, Mode::Lock)?;
    // 이제 아무도 쓰지 않는 것의 폴더를 지운다 (고친 것이 있으면 남긴다)
    let now = read_lock(root)?;
    for l in old.iter().filter(|l| !now.iter().any(|n| n.dep.name == l.dep.name)) {
        let dest = root.join(DIR).join(&l.dep.name);
        if dest.join(".git").exists() && replaceable(&dest)? {
            std::fs::remove_dir_all(&dest).map_err(|e| format!("{} 삭제 실패: {e}", dest.display()))?;
            println!("지움: {}", l.dep.name);
        } else if dest.exists() {
            println!("남겨 둠: {} (고친 내용이 있음)", dest.display());
        }
    }
    Ok(())
}

fn install(root: &Path, mode: Mode) -> Result<(), String> {
    let top = manifest(root)?;
    let lock = read_lock(root)?;
    let mut queue: VecDeque<(Dependency, String)> = top.iter().map(|d| (d.clone(), MANIFEST.to_string())).collect();
    let mut done: Vec<(Locked, String)> = Vec::new();
    let mut by_hand = Vec::new();
    while let Some((dep, from)) = queue.pop_front() {
        if by_hand.contains(&dep.name) {
            continue;
        }
        if let Some((have, who)) = done.iter().find(|(l, _)| l.dep.name == dep.name) {
            if have.dep != dep && who != MANIFEST {
                return Err(format!(
                    "'{}'을(를) 서로 다르게 원함: {who}는 {}, {from}은 {} — {MANIFEST}에 쓸 것을 직접 적어 주세요",
                    dep.name,
                    have.dep.spec(),
                    dep.spec()
                ));
            }
            continue;
        }
        let dest = root.join(DIR).join(&dep.name);
        if dest.exists() && !dest.join(".git").exists() {
            // 직접 넣어 둔 폴더는 건드리지 않는다
            println!("그대로 둠: {} (git으로 받은 것이 아님)", dest.display());
            by_hand.push(dep.name.clone());
            continue;
        }
        let recorded = lock.iter().find(|l| l.dep == dep);
        let renew = matches!(mode, Mode::Update(names) if names.is_empty() || names.contains(&dep.name));
        if matches!(mode, Mode::Locked) && recorded.is_none() {
            return Err(format!(
                "{LOCK}에 '{}' ({})의 기록이 없음 — bang install을 하고 {LOCK}을 커밋하세요",
                dep.name,
                dep.spec()
            ));
        }
        let want = recorded.filter(|_| !renew).map(|l| l.commit.as_str());
        let owned = lock.iter().find(|l| l.dep.name == dep.name).map(|l| l.commit.as_str());
        // 기록이 생기기 전(v0.57까지)에 받아 둔 폴더는 그대로 받아들여 기록만 만든다
        let adopted = if want.is_none() && !renew && owned.is_none() { adopt(&dep, &dest) } else { None };
        let commit = match adopted {
            Some(c) => c,
            None => fetch(&dep, &dest, want)?,
        };
        if matches!(mode, Mode::Locked) && !git(&dest, &["status", "--porcelain"])?.is_empty() {
            return Err(format!("{}에 고친 내용이 있음", dest.display()));
        }
        if let (true, Some(old)) = (renew, owned.filter(|o| *o != commit)) {
            println!("바뀜: {} {} → {}", dep.name, &old[..10], &commit[..10]);
        }
        for child in parse_manifest(&read(dest.join(MANIFEST))?).map_err(|e| format!("{}의 {e}", dep.name))? {
            // 남의 bang.toml이 내 컴퓨터의 경로를 가리킬 수는 없다
            let scheme = child.url.split_once("://").map(|(s, _)| s);
            let local = matches!(scheme, Some("file")) || (scheme.is_none() && !child.url.contains(':'));
            if local && !dep.url.starts_with("file://") {
                return Err(format!(
                    "{}의 의존성 '{}'은 내려받을 수 있는 주소가 아님: {}",
                    dep.name, child.name, child.url
                ));
            }
            queue.push_back((child, dep.name.clone()));
        }
        done.push((Locked { dep, commit }, from));
    }
    let done: Vec<Locked> = done.into_iter().map(|(l, _)| l).collect();
    let text = serialize_lock(&done);
    if matches!(mode, Mode::Locked) {
        if let Some(l) = lock.iter().find(|l| !done.contains(l)) {
            return Err(format!(
                "{LOCK}의 '{}'을(를) 이제 아무도 쓰지 않음 — bang install을 하고 {LOCK}을 커밋하세요",
                l.dep.name
            ));
        }
    } else if done != lock && !(done.is_empty() && lock.is_empty()) && read(root.join(LOCK))? != text {
        write(root.join(LOCK), &text)?;
    }
    println!("의존성 {}개 준비됨", done.len() + by_hand.len());
    Ok(())
}

/// 이미 받아 둔 폴더가 dep과 맞으면 그 커밋.
fn adopt(dep: &Dependency, dest: &Path) -> Option<String> {
    if !dest.exists() || git(dest, &["remote", "get-url", "origin"]).ok()? != dep.url {
        return None;
    }
    let head = git(dest, &["rev-parse", "HEAD"]).ok()?;
    match &dep.rev {
        Some(r) if git(dest, &["rev-parse", "--verify", "-q", &format!("{r}^{{commit}}")]).ok()? != head => None,
        _ => Some(head),
    }
}

/// dest를 dep의 (기록된 커밋 want, 없으면 지금의 판) 상태로 만들고 커밋을 돌려준다.
fn fetch(dep: &Dependency, dest: &Path, want: Option<&str>) -> Result<String, String> {
    if dest.exists() {
        let head = git(dest, &["rev-parse", "HEAD"])?;
        if want == Some(head.as_str()) {
            return Ok(head);
        }
        if !replaceable(dest)? {
            return Err(format!(
                "{}에 고친 내용이 있어 바꾸지 않음 — 다른 곳으로 옮기거나 되돌린 뒤 다시 하세요",
                dest.display()
            ));
        }
    }
    println!("받는 중: {} ← {}{}", dep.name, dep.spec(), want.map(|c| format!(" ({})", &c[..10])).unwrap_or_default());
    let parent = dest.parent().unwrap_or(Path::new(DIR));
    std::fs::create_dir_all(parent).map_err(|e| format!("{} 만들기 실패: {e}", parent.display()))?;
    // 다 받은 뒤에 바꿔치기한다 — 중간에 실패해도 있던 것이 망가지지 않게
    let tmp = parent.join(format!(".{}.{}", dep.name, std::process::id()));
    let r = checkout(dep, &tmp, want).and_then(|commit| {
        if dest.exists() {
            std::fs::remove_dir_all(dest).map_err(|e| format!("{} 삭제 실패: {e}", dest.display()))?;
        }
        std::fs::rename(&tmp, dest).map_err(|e| format!("{} 옮기기 실패: {e}", dest.display()))?;
        Ok(commit)
    });
    let _ = std::fs::remove_dir_all(&tmp);
    r.map_err(|e| format!("{} ({}): {e}", dep.name, dep.spec()))
}

fn checkout(dep: &Dependency, dir: &Path, want: Option<&str>) -> Result<String, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    git(dir, &["init", "-q"])?;
    git(dir, &["remote", "add", "origin", &dep.url])?;
    let target = want.or(dep.rev.as_deref()).unwrap_or("HEAD");
    // 한 커밋만 받아 본다. 서버가 커밋 이름으로는 주지 않거나 줄인 해시면 전부 받아서 찾는다.
    if git(dir, &["fetch", "-q", "--depth", "1", "origin", target]).is_ok() {
        git(dir, &["checkout", "-q", "--detach", "FETCH_HEAD"])?;
    } else {
        git(dir, &["fetch", "-q", "--tags", "origin", "+refs/heads/*:refs/remotes/origin/*"])?;
        let found = git(dir, &["rev-parse", "--verify", "-q", &format!("{target}^{{commit}}")])
            .map_err(|_| format!("'{target}'을(를) 찾을 수 없음"))?;
        git(dir, &["checkout", "-q", "--detach", &found])?;
    }
    let head = git(dir, &["rev-parse", "HEAD"])?;
    // 우리가 받은 커밋이라는 표시 — replaceable이 이 위에 더한 커밋이 있는지 본다
    git(dir, &["update-ref", "refs/remotes/origin/bang-installed", "HEAD"])?;
    match want {
        Some(w) if w != head => Err(format!("기록된 커밋 {w} 대신 {head}가 왔음")),
        _ => Ok(head),
    }
}

/// 이 폴더를 지우고 새로 받아도 잃는 것이 없는가: 고친 파일이 없고, 모든 커밋이 받아 온 것이다.
fn replaceable(dir: &Path) -> Result<bool, String> {
    Ok(git(dir, &["status", "--porcelain"])?.is_empty()
        && git(dir, &["log", "--oneline", "HEAD", "--not", "--remotes", "--tags"])?.is_empty())
}

/// git을 부르고 stdout을 돌려준다. 실패하면 git이 한 말을 에러로.
fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        // 다른 프로그램을 실행하는 주소(ext:: 등)는 받지 않는다
        .env("GIT_ALLOW_PROTOCOL", "https:http:ssh:git:file")
        // 바깥 저장소(이 프로젝트)로 올라가지 않게
        .env("GIT_CEILING_DIRECTORIES", std::path::absolute(dir).ok().as_deref().and_then(Path::parent).unwrap_or(dir))
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::inherit())
        .output()
        .map_err(|e| format!("git을 실행할 수 없음: {e} (git이 설치돼 있는지 확인하세요)"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}
