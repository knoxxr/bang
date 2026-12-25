//! 문서 보기 (Phase 74): `bang doc` — 내장 함수, 표준 모듈, 내 모듈.
//!
//! 설명은 함수·타입 위의 주석이다. 내장 함수도 같은 모양으로 적어 둔 선언 파일(stdlib/builtins.bang)에서 읽는다.

use std::cell::OnceCell;
use std::rc::Rc;

use crate::typeck::{Known, Module, Modules, Role, Sig, Var};
use crate::types::nearest;

/// 언어 전체를 파일 하나로 요약한 것 — 실행 파일에 들어 있어 `bang doc llms`로 볼 수 있다.
pub const LLMS: &str = include_str!("../llms.txt");

pub struct Builtin {
    pub name: String,
    pub sig: Rc<Sig>,
    /// 분야 (선언 파일의 `// ── 분야 ──`)
    pub group: &'static str,
}

impl Builtin {
    pub fn head(&self) -> String {
        self.sig.show(&self.name)
    }
}

/// 내장 함수의 선언 — 실행하지 않고 시그니처와 설명만 읽는다.
const DECLARED: &str = include_str!("stdlib/builtins.bang");

thread_local! {
    static BUILTINS: OnceCell<Rc<[Builtin]>> = const { OnceCell::new() };
}

/// 내장 함수 전부, 선언 파일의 순서로.
pub fn builtins() -> Rc<[Builtin]> {
    let read = || {
        let m = Modules::default().read(crate::typeck::BUILTIN_FILE, DECLARED);
        let groups: Vec<(usize, &str)> = DECLARED
            .lines()
            .enumerate()
            .filter_map(|(i, l)| Some((i + 1, l.strip_prefix("// ── ")?.strip_suffix(" ──")?)))
            .collect();
        let one = |(name, v): (String, Var)| {
            let Some(Known::Fn(sig)) = v.known else { return None };
            let group = groups.iter().rev().find(|(line, _)| *line < v.at.line).map_or("", |(_, g)| g);
            Some(Builtin { name, sig, group })
        };
        m.exports.into_iter().filter_map(one).collect()
    };
    BUILTINS.with(|b| b.get_or_init(read).clone())
}

/// 이름으로 찾는다.
pub fn builtin(name: &str) -> Option<(String, Rc<Sig>, &'static str)> {
    // 번호로 있는지 먼저 본다 — 대부분의 이름은 내장 함수가 아니다
    crate::stdlib::builtin_index(name)?;
    builtins().iter().find(|b| b.name == name).map(|b| (b.head(), b.sig.clone(), b.group))
}

fn indent(text: &str, by: &str) -> String {
    text.lines().map(|l| format!("{by}{l}\n")).collect()
}

/// 매개변수 설명까지 적은 함수 설명.
pub fn fn_text(sig: &Sig) -> String {
    let mut out = sig.doc.clone().unwrap_or_default();
    for p in sig.params.iter().chain(&sig.rest) {
        if let Some(d) = &p.doc {
            out.push_str(&format!("{}- {}: {}", if out.is_empty() { "" } else { "\n" }, p.name, d.replace('\n', " ")));
        }
    }
    out
}

/// 이름 하나의 모양과 설명.
pub fn var_text(name: &str, v: &Var) -> (String, String) {
    match (&v.known, v.role, &v.ty) {
        (Some(Known::Fn(sig)), ..) => (format!("fn {}", sig.show(name)), fn_text(sig)),
        (Some(Known::Module(m)), ..) => {
            (format!("let {name} = import(\"{}\")", m.path), m.doc.clone().unwrap_or_default())
        }
        (_, Role::Type, crate::types::Type::Named(d)) => {
            let body = d.body().map_or_else(String::new, |t| t.to_string());
            (format!("type {name} = {body}"), d.doc.clone().unwrap_or_default())
        }
        (_, Role::Field | Role::Param, t) => (format!("{name}: {t}"), String::new()),
        (_, _, t) => (format!("let {name}: {t}"), String::new()),
    }
}

/// `let` 바로 위의 주석 — 함수와 타입의 설명은 구문 트리에 있지만 값의 설명은 소스에서 읽는다.
pub fn let_text(source: &str, v: &Var) -> String {
    let above = v.at.line.saturating_sub(1);
    let lines: Vec<&str> = source.lines().take(above + 1).map(str::trim).collect();
    if v.role != Role::Var || !lines.get(above).is_some_and(|l| l.starts_with("let ")) {
        return String::new();
    }
    let comments = lines[..above].iter().rev().map_while(|l| l.strip_prefix("//"));
    let mut text: Vec<&str> = comments.map(|l| l.strip_prefix(' ').unwrap_or(l)).collect();
    text.reverse();
    text.join("\n").trim().to_string()
}

fn module_text(m: &Module, title: &str) -> String {
    let source = crate::module::source_of(&m.path);
    let mut out = format!("{title}\n");
    if let Some(d) = &m.doc {
        out.push_str(&format!("\n{d}\n"));
    }
    let shown = m.exports.iter().filter(|(n, v)| !n.starts_with('_') && !matches!(v.known, Some(Known::Module(_))));
    let (mut named, mut bare) = (Vec::new(), Vec::new());
    for (n, v) in shown {
        let (head, mut text) = var_text(n, v);
        if text.is_empty() {
            text = let_text(&source, v);
        }
        if text.is_empty() && v.role != Role::Type {
            bare.push(head);
        } else {
            named.push(format!("\n{head}\n{}", indent(&text, "    ")));
        }
    }
    named.iter().for_each(|t| out.push_str(t));
    if !bare.is_empty() {
        out.push_str("\n설명 없음:\n");
        bare.iter().for_each(|h| out.push_str(&format!("  {h}\n")));
    }
    out
}

/// bang doc [이름 | 모듈 [이름]] — 보여 줄 글.
pub fn command(args: &[String]) -> Result<String, String> {
    match args {
        [] => Ok(overview()),
        [n] if n == "llms" => Ok(LLMS.to_string()),
        [n] if builtin(n).is_some() => Ok(builtin(n)
            .map(|(head, sig, group)| format!("{head}\n{}\n분야: {group}\n", indent(&fn_text(&sig), "    ")))
            .unwrap_or_default()),
        [n] => match Modules::default().open(n) {
            Ok(m) => Ok(module_text(&m, n)),
            // std/http.router
            Err(e) => match n.rsplit_once('.').and_then(|(m, f)| Some((Modules::default().open(m).ok()?, f))) {
                Some((m, f)) => member_text(&m, f),
                None if n.contains('/') || n.ends_with(".bang") => Err(e),
                None => search(n),
            },
        },
        [m, f] => member_text(&*Modules::default().open(m)?, f),
        _ => Err("사용법: bang doc [내장 함수 | 모듈 [이름] | llms]".into()),
    }
}

fn member_text(m: &Module, name: &str) -> Result<String, String> {
    let Some(v) = m.get(name) else {
        let near = nearest(name, m.exports.iter().map(|(n, _)| n.as_str()));
        let hint = near.map_or(String::new(), |n| format!(" — '{n}'을(를) 쓰려던 것 아닌가요?"));
        return Err(format!("'{}'에 '{name}'이(가) 없음{hint}", m.path));
    };
    let (head, mut text) = var_text(name, v);
    if text.is_empty() {
        text = let_text(&crate::module::source_of(&m.path), v);
    }
    Ok(format!("{head}\n{}", indent(&text, "    ")))
}

/// 이름이 아니면 이름과 설명에서 찾는다.
fn search(word: &str) -> Result<String, String> {
    let all = builtins();
    let has = |b: &&Builtin| b.name.contains(word) || b.group.contains(word) || fn_text(&b.sig).contains(word);
    let hits: Vec<&Builtin> = all.iter().filter(has).collect();
    if hits.is_empty() {
        let near = nearest(word, all.iter().map(|b| b.name.as_str()));
        let hint = near.map_or(String::new(), |n| format!(" — '{n}'을(를) 찾으시나요?"));
        return Err(format!("'{word}'에 대한 문서가 없음{hint}"));
    }
    Ok(hits.iter().map(|b| format!("{:<17} {}\n", b.name, summary(b.sig.doc.as_deref()))).collect())
}

/// 설명의 첫 문장.
fn summary(doc: Option<&str>) -> &str {
    let line = doc.and_then(|d| d.lines().next()).unwrap_or("");
    line.find(". ").map_or(line, |i| &line[..=i])
}

fn overview() -> String {
    let mut out = String::from("내장 함수 (bang doc <이름>)\n");
    let mut group = "";
    for b in builtins().iter() {
        if b.group != group {
            group = b.group;
            out.push_str(&format!("\n  {group}:"));
        }
        out.push_str(&format!(" {}", b.name));
    }
    out.push_str("\n\n표준 모듈 (bang doc std/http, bang doc std/http router)\n\n");
    for name in crate::module::embedded_names() {
        let doc = Modules::default().open(name).ok().and_then(|m| m.doc.clone()).unwrap_or_default();
        out.push_str(&format!("  {name}  {}\n", doc.lines().next().unwrap_or("")));
    }
    out.push_str("\n내 모듈: bang doc lib/util.bang   언어 요약 전체(AI에게 줄 때): bang doc llms\n");
    out
}
