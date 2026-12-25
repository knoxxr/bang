//! 파일 찾기 패턴 (Phase 70): `src/**/*.{bang,md}`.
//!
//! - `*` 한 이름 안의 아무 글자들, `?` 한 글자, `[a-z]` 글자 모음, `{a,b}` 둘 중 하나
//! - `**` 아무 깊이의 디렉터리 (0단계 포함). 심볼릭 링크로 된 디렉터리는 따라가지 않는다.
//! - 점으로 시작하는 이름은 패턴에도 점을 적어야 맞는다 (`.git` 같은 것이 섞이지 않게)

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::regex::{self, Regex};

#[derive(Debug)]
pub enum Error {
    Pattern(String),
    Io(String),
    Denied(String),
}

enum Part {
    /// 글자 그대로의 이름
    Name(String),
    Wild(Regex, bool),
    /// `**`
    Deep,
}

struct Walk<'a> {
    parts: Vec<Part>,
    /// 디렉터리를 찾는가 (패턴이 /로 끝남)
    dirs: bool,
    may_read: &'a dyn Fn(&Path) -> Result<(), String>,
    out: BTreeSet<String>,
}

/// 패턴에 맞는 경로를 정렬해 돌려준다. `may_read`는 디렉터리를 열기 전에 부른다.
pub fn glob(pattern: &str, may_read: &dyn Fn(&Path) -> Result<(), String>) -> Result<Vec<String>, Error> {
    let pattern = if cfg!(windows) { pattern.replace('\\', "/") } else { pattern.to_string() };
    let dirs = pattern.ends_with('/');
    let (root, rest) = split_root(&pattern, cfg!(windows));
    let mut parts = Vec::new();
    for p in rest.split('/').filter(|p| !p.is_empty() && *p != ".") {
        let wild = parts.iter().any(|p| !matches!(p, Part::Name(_)));
        parts.push(match p {
            "**" => Part::Deep,
            ".." if wild => return Err(Error::Pattern("와일드카드 뒤에는 ..를 쓸 수 없음".into())),
            p if p.contains(['*', '?', '[', '{']) => {
                let re = regex::compile(&translate(p)?).map_err(Error::Pattern)?;
                Part::Wild(re, p.starts_with('.'))
            }
            p => Part::Name(p.to_string()),
        });
    }
    let mut w = Walk { parts, dirs, may_read, out: BTreeSet::new() };
    w.go(PathBuf::from(root), 0)?;
    Ok(w.out.into_iter().collect())
}

/// 시작하는 곳과 나머지. Windows의 `C:/a`는 `C:/`와 `a`, `//서버/공유/a`는 `//서버/공유/`와 `a`로 —
/// `C:`에 `a`를 이으면 `C:a`(그 드라이브의 현재 폴더 기준)라는 다른 곳이 된다.
fn split_root(pattern: &str, windows: bool) -> (&str, &str) {
    let b = pattern.as_bytes();
    let end = if windows && pattern.starts_with("//") {
        pattern.match_indices('/').nth(3).map_or(pattern.len(), |(i, _)| i + 1)
    } else if windows && b.len() > 1 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        if b.get(2) == Some(&b'/') {
            3
        } else {
            2
        }
    } else {
        usize::from(pattern.starts_with('/'))
    };
    pattern.split_at(end)
}

/// 이름 하나의 패턴 → 정규식
fn translate(p: &str) -> Result<String, Error> {
    let mut out = String::from("(?s)^");
    let mut it = p.chars().peekable();
    let mut braces = 0;
    while let Some(c) = it.next() {
        match c {
            '*' => out.push_str(".*"),
            '?' => out.push('.'),
            '[' => {
                out.push('[');
                if it.next_if(|c| matches!(c, '!' | '^')).is_some() {
                    out.push('^');
                }
                let mut first = true;
                loop {
                    match it.next() {
                        None => return Err(Error::Pattern("닫는 ']' 없음".into())),
                        Some(']') if !first => break,
                        Some(c) => {
                            if matches!(c, '\\' | '[' | ']') {
                                out.push('\\');
                            }
                            out.push(c);
                        }
                    }
                    first = false;
                }
                out.push(']');
            }
            '{' => {
                braces += 1;
                out.push_str("(?:");
            }
            ',' if braces > 0 => out.push('|'),
            '}' if braces > 0 => {
                braces -= 1;
                out.push(')');
            }
            c => out.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
        }
    }
    if braces > 0 {
        return Err(Error::Pattern("닫는 '}' 없음".into()));
    }
    out.push('$');
    Ok(out)
}

impl Walk<'_> {
    fn go(&mut self, at: PathBuf, i: usize) -> Result<(), Error> {
        let Some(part) = self.parts.get(i) else {
            // 권한 모드에서는 있는지 없는지도 읽을 수 있는 곳만 알려 준다
            (self.may_read)(&at).map_err(Error::Denied)?;
            let ok = std::fs::metadata(&at).is_ok_and(|m| m.is_dir() == self.dirs);
            if ok && !at.as_os_str().is_empty() {
                self.out.insert(shown(&at));
            }
            return Ok(());
        };
        let last = i + 1 == self.parts.len();
        if let Part::Name(n) = part {
            return self.go(at.join(n), i + 1);
        }
        if matches!(part, Part::Deep) && !last {
            self.go(at.clone(), i + 1)?;
        }
        let dir = if at.as_os_str().is_empty() { Path::new(".") } else { at.as_path() };
        (self.may_read)(dir).map_err(Error::Denied)?;
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            // 없는 곳에는 맞는 것도 없다
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
                return Ok(())
            }
            Err(e) => return Err(Error::Io(format!("{}: {e}", dir.display()))),
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(part) = self.parts.get(i) else { break };
            match part {
                Part::Wild(re, dot) => {
                    if (*dot || !name.starts_with('.')) && re.is_match(&name) {
                        self.go(at.join(&name), i + 1)?;
                    }
                }
                _ if name.starts_with('.') => {}
                _ => {
                    let path = at.join(&name);
                    let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
                    if last && is_dir == self.dirs {
                        self.out.insert(shown(&path));
                    }
                    if is_dir {
                        self.go(path, i)?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// 어느 OS에서나 /로 적는다.
fn shown(p: &Path) -> String {
    let s = p.to_string_lossy().into_owned();
    if cfg!(windows) {
        s.replace('\\', "/")
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots() {
        for (p, want) in [
            ("a/*.bang", ("", "a/*.bang")),
            ("/a/*", ("/", "a/*")),
            ("C:/a/*", ("C:/", "a/*")),
            ("c:a/*", ("c:", "a/*")),
            ("//server/share/a/*", ("//server/share/", "a/*")),
            ("//server/share", ("//server/share", "")),
            ("가:/*", ("", "가:/*")),
        ] {
            assert_eq!(split_root(p, true), want, "{p}");
        }
        assert_eq!(split_root("C:/a", false), ("", "C:/a"));
        assert_eq!(split_root("//a", false), ("/", "/a"));
    }
}
