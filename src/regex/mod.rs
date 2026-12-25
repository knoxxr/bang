//! 정규식 엔진 (Phase 21~22, Phase 70에서 다시 씀. 외부 의존성 없음).
//!
//! 패턴 → AST(parse.rs) → 명령열 → 실행. 실행 시간은 언제나 (패턴 길이 × 글 길이)에 비례한다: 같은 (명령, 위치)를
//! 두 번 보지 않으므로 `(a+)+$` 같은 패턴도 폭주하지 않는다. 그 대가로 역참조와 앞뒤 살피기는 지원하지 않는다
//! (RE2·Go·Rust와 같은 선택).
//!
//! 실행기는 둘이다. 보통은 되짚기(backtrack)를 쓰고 — 방문 표가 필요해 글이 아주 길면 메모리가 커진다 —
//! 표가 너무 커지면 모든 갈래를 나란히 미는 방식(pike)으로 바꾼다. 두 실행기의 결과는 같다(단위 테스트가 비교).

mod parse;

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use parse::{Item, Look, Re};

#[derive(Debug, Clone)]
enum Inst {
    Char(char),
    /// 대소문자를 가리지 않는 글자 (소문자로 저장)
    CharI(char),
    /// true면 줄바꿈도 포함
    Any(bool),
    Class(usize),
    Look(Look),
    Jmp(usize),
    /// 앞의 갈래를 먼저 시도한다
    Split(usize, usize),
    /// 캡처 슬롯에 현재 위치 기록
    Save(usize),
    Match,
}

#[derive(Debug)]
struct Class {
    neg: bool,
    icase: bool,
    items: Vec<Item>,
    /// ASCII 문자는 미리 계산한 비트로 바로 판단한다
    ascii: u128,
}

impl Class {
    fn new(neg: bool, items: Vec<Item>, icase: bool) -> Class {
        let mut c = Class { neg, icase, items, ascii: 0 };
        for b in 0..128u8 {
            if c.slow(b as char) {
                c.ascii |= 1 << b;
            }
        }
        c
    }

    #[inline]
    fn has(&self, c: char) -> bool {
        if (c as u32) < 128 {
            self.ascii >> (c as u32) & 1 == 1
        } else {
            self.slow(c)
        }
    }

    fn slow(&self, c: char) -> bool {
        let hit = |c: char| {
            self.items.iter().any(|i| match *i {
                Item::Range(a, b) => a <= c && c <= b,
                Item::Short(k) => short_match(k, c),
            })
        };
        (hit(c) || self.icase && (hit(lower(c)) || hit(upper(c)))) != self.neg
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn short_match(kind: char, c: char) -> bool {
    match kind {
        'd' => c.is_ascii_digit(),
        'D' => !c.is_ascii_digit(),
        'w' => is_word(c),
        'W' => !is_word(c),
        's' => c.is_whitespace(),
        _ => !c.is_whitespace(),
    }
}

/// 한 글자로 바뀌는 경우만 바꾼다 (ß → SS 같은 것은 그대로).
fn lower(c: char) -> char {
    let mut it = c.to_lowercase();
    match (it.next(), it.next()) {
        (Some(l), None) => l,
        _ => c,
    }
}

fn upper(c: char) -> char {
    let mut it = c.to_uppercase();
    match (it.next(), it.next()) {
        (Some(u), None) => u,
        _ => c,
    }
}

/// 명령 수 상한 — 중첩 반복((a{1000}){1000})이 메모리를 다 쓰지 않게 한다.
const MAX_PROGRAM: usize = 50_000;

struct Compiler {
    prog: Vec<Inst>,
    classes: Vec<Class>,
}

impl Compiler {
    fn push(&mut self, i: Inst) -> Result<usize, String> {
        if self.prog.len() >= MAX_PROGRAM {
            return Err("패턴이 너무 큼 (반복 횟수를 줄여야 함)".into());
        }
        self.prog.push(i);
        Ok(self.prog.len() - 1)
    }

    /// 갈림길 자리를 만들고 나중에 채운다. greedy면 안쪽 먼저.
    fn split(&mut self, at: usize, inner: usize, skip: usize, greedy: bool) {
        self.prog[at] = if greedy { Inst::Split(inner, skip) } else { Inst::Split(skip, inner) };
    }

    fn node(&mut self, re: &Re) -> Result<(), String> {
        match re {
            Re::Empty => {}
            Re::Char(c, icase) => {
                let i = if *icase && (lower(*c) != *c || upper(*c) != *c) {
                    Inst::CharI(lower(*c))
                } else {
                    Inst::Char(*c)
                };
                self.push(i)?;
            }
            Re::Any(nl) => {
                self.push(Inst::Any(*nl))?;
            }
            Re::Look(l) => {
                self.push(Inst::Look(*l))?;
            }
            Re::Class { neg, items, icase } => {
                self.classes.push(Class::new(*neg, items.clone(), *icase));
                self.push(Inst::Class(self.classes.len() - 1))?;
            }
            Re::Concat(nodes) => {
                for n in nodes {
                    self.node(n)?;
                }
            }
            Re::Group(i, inner) => {
                self.push(Inst::Save(2 * i))?;
                self.node(inner)?;
                self.push(Inst::Save(2 * i + 1))?;
            }
            Re::Alt(branches) => {
                let mut ends = Vec::new();
                for (i, b) in branches.iter().enumerate() {
                    if i + 1 == branches.len() {
                        self.node(b)?;
                        break;
                    }
                    let at = self.push(Inst::Jmp(0))?;
                    self.node(b)?;
                    ends.push(self.push(Inst::Jmp(0))?);
                    self.split(at, at + 1, self.prog.len(), true);
                }
                for e in ends {
                    self.prog[e] = Inst::Jmp(self.prog.len());
                }
            }
            Re::Repeat { inner, min, max, greedy } => {
                // 마지막 필수 반복은 뒤로 되돌아가는 갈림길을 겸한다 (a+ = a (a로 돌아가기 | 끝))
                let looping = max.is_none() && *min > 0;
                for _ in 0..min - looping as u32 {
                    self.node(inner)?;
                }
                match max {
                    None if looping => {
                        let start = self.prog.len();
                        self.node(inner)?;
                        let at = self.push(Inst::Jmp(0))?;
                        self.split(at, start, at + 1, *greedy);
                    }
                    None => {
                        let at = self.push(Inst::Jmp(0))?;
                        self.node(inner)?;
                        self.push(Inst::Jmp(at))?;
                        self.split(at, at + 1, self.prog.len(), *greedy);
                    }
                    Some(max) => {
                        let mut splits = Vec::new();
                        for _ in *min..*max {
                            splits.push(self.push(Inst::Jmp(0))?);
                            self.node(inner)?;
                        }
                        for at in splits {
                            self.split(at, at + 1, self.prog.len(), *greedy);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct Regex {
    prog: Vec<Inst>,
    classes: Vec<Class>,
    /// 캡처 슬롯 수 = 2 × (그룹 수 + 1)
    nslots: usize,
    /// 맨 앞이 `^`라 위치 0에서만 맞을 수 있다
    anchored: bool,
    /// 맞을 수 있는 첫 ASCII 문자들. None이면 빈 매치가 가능해 거를 수 없다.
    first: Option<u128>,
}

/// 한 매치의 그룹별 (시작, 끝) 바이트 위치. 0번이 전체, 참여하지 않은 그룹은 None.
pub type Groups = Vec<Option<(usize, usize)>>;

pub fn compile(pattern: &str) -> Result<Regex, String> {
    let (ast, groups) = parse::parse(pattern)?;
    let mut c = Compiler { prog: Vec::new(), classes: Vec::new() };
    c.node(&ast)?;
    c.push(Inst::Match)?;
    let mut re = Regex { prog: c.prog, classes: c.classes, nslots: 2 * (groups + 1), anchored: false, first: None };
    re.analyze();
    Ok(re)
}

/// 같은 패턴을 반복해서 쓰는 일이 흔하므로 스레드마다 최근 것을 기억한다.
pub fn cached(pattern: &str) -> Result<Arc<Regex>, String> {
    thread_local!(static CACHE: RefCell<HashMap<String, Arc<Regex>>> = RefCell::new(HashMap::new()));
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some(re) = c.get(pattern) {
            return Ok(re.clone());
        }
        let re = Arc::new(compile(pattern)?);
        if c.len() >= 128 {
            c.clear();
        }
        c.insert(pattern.to_string(), re.clone());
        Ok(re)
    })
}

/// 특별한 뜻이 있는 글자 앞에 `\`를 붙여 글자 그대로 찾는 패턴을 만든다.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if r"\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// 방문 표가 이 비트 수를 넘으면 pike로 바꾼다 (32MB).
const MAX_VISITED: usize = 256 << 20;

/// 찾기에 쓰는 작업 공간. 여러 번 찾을 때 다시 쓴다.
struct Space {
    /// (명령, 위치)를 이미 봤는지
    seen: Vec<u64>,
    /// seen에서 0이 아닌 칸 — 지울 때 전체를 훑지 않는다
    dirty: Vec<usize>,
    jobs: Vec<Job>,
    slots: Vec<Option<usize>>,
    pike: bool,
}

enum Job {
    Go(usize, usize),
    /// 되돌아올 때 캡처 슬롯을 원래 값으로
    Restore(usize, Option<usize>),
}

#[inline]
fn char_at(text: &str, pos: usize) -> Option<char> {
    let b = *text.as_bytes().get(pos)?;
    if b < 128 {
        Some(b as char)
    } else {
        text.get(pos..)?.chars().next()
    }
}

impl Regex {
    /// 시작점을 거를 수 있는지 미리 본다.
    fn analyze(&mut self) {
        // `^`를 거치지 않고는 아무것도 할 수 없는 패턴인가
        self.anchored = !self.entry(true).iter().any(|i| !matches!(i, Inst::Look(Look::Start)));
        let mut set = 0u128;
        for i in self.entry(false) {
            set |= match i {
                Inst::Match => return, // 빈 매치가 가능하면 어디서든 맞을 수 있다
                Inst::Char(c) | Inst::CharI(c) if *c as u32 >= 128 => 0,
                Inst::Char(c) => 1 << (*c as u32),
                Inst::CharI(c) => 1 << (*c as u32) | 1 << (upper(*c) as u32 & 127),
                Inst::Any(nl) => !((!nl as u128) << 10),
                Inst::Class(k) => self.classes[*k].ascii,
                _ => 0,
            };
        }
        self.first = Some(set);
    }

    /// 글자를 하나도 먹지 않고 닿을 수 있는 명령들 (stop이면 `^`에서 멈춘다).
    fn entry(&self, stop: bool) -> Vec<&Inst> {
        let mut seen = vec![false; self.prog.len()];
        let mut work = vec![0];
        let mut out = Vec::new();
        while let Some(pc) = work.pop() {
            if std::mem::replace(&mut seen[pc], true) {
                continue;
            }
            match &self.prog[pc] {
                Inst::Jmp(a) => work.push(*a),
                Inst::Split(a, b) => work.extend([*a, *b]),
                i @ Inst::Look(Look::Start) if stop => out.push(i),
                Inst::Save(_) | Inst::Look(_) => work.push(pc + 1),
                i => out.push(i),
            }
        }
        out
    }

    fn space(&self, text: &str) -> Space {
        let bits = self.prog.len().saturating_mul(text.len() + 1);
        let pike = bits > MAX_VISITED;
        let seen = if pike { Vec::new() } else { vec![0; bits / 64 + 1] };
        Space { seen, dirty: Vec::new(), jobs: Vec::new(), slots: vec![None; self.nslots], pike }
    }

    /// `from`부터 가장 왼쪽 매치를 찾아 슬롯을 채운다.
    fn find_at(&self, text: &str, from: usize, sp: &mut Space) -> bool {
        if self.anchored && from > 0 {
            return false;
        }
        if sp.pike {
            return self.pike(text, from, &mut sp.slots);
        }
        for i in sp.dirty.drain(..) {
            sp.seen[i] = 0;
        }
        let bytes = text.as_bytes();
        let mut pos = from;
        loop {
            if let Some(set) = self.first {
                while bytes.get(pos).is_some_and(|&b| b < 128 && set >> b & 1 == 0) {
                    pos += 1;
                }
                if pos >= bytes.len() {
                    return false;
                }
            }
            if self.try_at(text, pos, sp) {
                return true;
            }
            match char_at(text, pos) {
                Some(c) if !self.anchored => pos += c.len_utf8(),
                _ => return false,
            }
        }
    }

    /// `start`에서 시작하는 매치. 이전 시작점에서 실패한 상태는 다시 보지 않는다.
    fn try_at(&self, text: &str, start: usize, sp: &mut Space) -> bool {
        let n = self.prog.len();
        sp.slots.fill(None);
        sp.jobs.clear();
        sp.jobs.push(Job::Go(0, start));
        while let Some(job) = sp.jobs.pop() {
            let (mut pc, mut pos) = match job {
                Job::Go(pc, pos) => (pc, pos),
                Job::Restore(i, old) => {
                    sp.slots[i] = old;
                    continue;
                }
            };
            loop {
                let bit = pos * n + pc;
                let word = &mut sp.seen[bit / 64];
                if *word >> (bit % 64) & 1 == 1 {
                    break;
                }
                if *word == 0 {
                    sp.dirty.push(bit / 64);
                }
                *word |= 1 << (bit % 64);
                match &self.prog[pc] {
                    Inst::Match => {
                        sp.slots[0] = Some(start);
                        sp.slots[1] = Some(pos);
                        return true;
                    }
                    Inst::Jmp(a) => pc = *a,
                    Inst::Split(a, b) => {
                        sp.jobs.push(Job::Go(*b, pos));
                        pc = *a;
                    }
                    Inst::Save(i) => {
                        sp.jobs.push(Job::Restore(*i, sp.slots[*i]));
                        sp.slots[*i] = Some(pos);
                        pc += 1;
                    }
                    Inst::Look(l) if look(*l, text, pos) => pc += 1,
                    Inst::Look(_) => break,
                    one => match char_at(text, pos) {
                        Some(c) if self.step(one, c) => {
                            pos += c.len_utf8();
                            pc += 1;
                        }
                        _ => break,
                    },
                }
            }
        }
        false
    }

    #[inline]
    fn step(&self, i: &Inst, c: char) -> bool {
        match i {
            Inst::Char(x) => *x == c,
            Inst::CharI(x) => *x == c || *x == lower(c),
            Inst::Any(nl) => *nl || c != '\n',
            Inst::Class(k) => self.classes[*k].has(c),
            _ => false,
        }
    }

    /// 갈래들을 우선순위대로 나란히 미는 실행기 — 메모리가 글 길이와 무관하다.
    fn pike(&self, text: &str, from: usize, slots: &mut Vec<Option<usize>>) -> bool {
        type Threads = Vec<(usize, Vec<Option<usize>>)>;
        let mut now: Threads = Vec::new();
        let mut next: Threads = Vec::new();
        let mut mark = vec![usize::MAX; self.prog.len()];
        let mut found = false;
        let mut pos = from;
        loop {
            if !found && (pos == 0 || !self.anchored) {
                let mut start = vec![None; self.nslots];
                start[0] = Some(pos);
                self.follow(text, pos, 0, start, &mut mark, &mut now);
            }
            if now.is_empty() && (found || self.anchored) {
                break;
            }
            let c = char_at(text, pos);
            let after = pos + c.map_or(1, char::len_utf8);
            next.clear();
            for (pc, caps) in now.drain(..) {
                match &self.prog[pc] {
                    Inst::Match => {
                        *slots = caps;
                        slots[1] = Some(pos);
                        found = true;
                        // 우선순위가 낮은 갈래는 버린다
                        break;
                    }
                    one => {
                        if c.is_some_and(|c| self.step(one, c)) {
                            self.follow(text, after, pc + 1, caps, &mut mark, &mut next);
                        }
                    }
                }
            }
            std::mem::swap(&mut now, &mut next);
            if c.is_none() {
                break;
            }
            pos = after;
        }
        found
    }

    /// 문자를 먹지 않는 명령을 모두 따라가 기다리는 갈래를 더한다. mark는 이 위치에서 이미 더한 명령.
    fn follow(
        &self,
        text: &str,
        pos: usize,
        pc: usize,
        caps: Vec<Option<usize>>,
        mark: &mut [usize],
        out: &mut Vec<(usize, Vec<Option<usize>>)>,
    ) {
        let mut work = vec![(pc, caps)];
        while let Some((pc, mut caps)) = work.pop() {
            if std::mem::replace(&mut mark[pc], pos) == pos {
                continue;
            }
            match &self.prog[pc] {
                Inst::Jmp(a) => work.push((*a, caps)),
                Inst::Split(a, b) => {
                    work.push((*b, caps.clone()));
                    work.push((*a, caps));
                }
                Inst::Save(i) => {
                    caps[*i] = Some(pos);
                    work.push((pc + 1, caps));
                }
                Inst::Look(l) => {
                    if look(*l, text, pos) {
                        work.push((pc + 1, caps));
                    }
                }
                _ => out.push((pc, caps)),
            }
        }
    }

    pub fn is_match(&self, text: &str) -> bool {
        self.find_at(text, 0, &mut self.space(text))
    }

    /// 가장 왼쪽 매치의 (시작, 끝).
    pub fn search(&self, text: &str) -> Option<(usize, usize)> {
        self.captures(text).and_then(|g| g[0])
    }

    /// 가장 왼쪽 매치의 그룹들.
    pub fn captures(&self, text: &str) -> Option<Groups> {
        let mut sp = self.space(text);
        self.find_at(text, 0, &mut sp).then(|| groups(&sp.slots))
    }

    /// 겹치지 않는 매치를 앞에서부터 하나씩 넘긴다. f가 Err를 내면 그만둔다.
    pub fn each<E>(&self, text: &str, mut f: impl FnMut(Groups) -> Result<(), E>) -> Result<(), E> {
        let mut sp = self.space(text);
        let mut from = 0;
        while from <= text.len() && self.find_at(text, from, &mut sp) {
            let g = groups(&sp.slots);
            let (_, end) = g[0].unwrap_or((from, from));
            // 빈 매치면 한 글자 나아간다 (앞 매치 바로 뒤의 빈 매치도 매치다)
            from = if end > from { end } else { end + char_at(text, end).map_or(1, char::len_utf8) };
            f(g)?;
        }
        Ok(())
    }

    pub fn find_all(&self, text: &str) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let _ = self.each::<()>(text, |g| {
            out.extend(g[0]);
            Ok(())
        });
        out
    }

    /// 매치마다 f가 만든 문자열로 바꾼다.
    pub fn replace<E>(&self, text: &str, mut f: impl FnMut(&Groups) -> Result<String, E>) -> Result<String, E> {
        let mut out = String::new();
        let mut last = 0;
        self.each(text, |g| {
            let (s, e) = g[0].unwrap_or((last, last));
            out.push_str(&text[last..s]);
            out.push_str(&f(&g)?);
            last = e;
            Ok(())
        })?;
        out.push_str(&text[last..]);
        Ok(out)
    }
}

fn groups(slots: &[Option<usize>]) -> Groups {
    slots.chunks(2).map(|p| Some((p[0]?, p[1]?))).collect()
}

fn look(l: Look, text: &str, pos: usize) -> bool {
    let b = text.as_bytes();
    let word = || {
        let before = text.get(..pos).and_then(|s| s.chars().next_back()).is_some_and(is_word);
        before != char_at(text, pos).is_some_and(is_word)
    };
    match l {
        Look::Start => pos == 0,
        Look::End => pos == b.len(),
        Look::LineStart => pos == 0 || b[pos - 1] == b'\n',
        Look::LineEnd => pos == b.len() || b[pos] == b'\n',
        Look::Word => word(),
        Look::NotWord => !word(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 두 실행기로 찾아 결과가 같은지 확인한다.
    fn all(pat: &str, text: &str) -> Vec<Groups> {
        let re = compile(pat).unwrap_or_else(|e| panic!("{pat}: {e}"));
        let mut a = Vec::new();
        let _ = re.each::<()>(text, |g| {
            a.push(g);
            Ok(())
        });
        let mut b = Vec::new();
        let mut from = 0;
        let mut slots = vec![None; re.nslots];
        while from <= text.len() && !(re.anchored && from > 0) && re.pike(text, from, &mut slots) {
            let g = groups(&slots);
            let end = g[0].unwrap().1;
            from = if end > from { end } else { end + char_at(text, end).map_or(1, char::len_utf8) };
            b.push(g);
        }
        assert_eq!(a, b, "두 실행기의 결과가 다름: /{pat}/ {text:?}");
        a
    }

    fn found(pat: &str, text: &str) -> Vec<String> {
        all(pat, text).iter().map(|g| g[0].map(|(a, b)| text[a..b].to_string()).unwrap()).collect()
    }

    fn first(pat: &str, text: &str) -> Vec<Option<String>> {
        let g = all(pat, text).into_iter().next().unwrap_or_default();
        g.iter().map(|x| x.map(|(a, b)| text[a..b].to_string())).collect()
    }

    fn some(items: &[&str]) -> Vec<Option<String>> {
        items.iter().map(|s| Some(s.to_string())).collect()
    }

    #[test]
    fn literals_classes_and_anchors() {
        assert_eq!(found("abc", "xxabcyyabc"), ["abc", "abc"]);
        assert_eq!(found("a.c", "a\nc abc 가나 a가c"), ["abc", "a가c"]);
        assert_eq!(found(r"\d+", "a1b22c333"), ["1", "22", "333"]);
        assert_eq!(found(r"[^\d\s]+", "12 ab 3c"), ["ab", "c"]);
        assert_eq!(found("[]a-]+", "x]a-]y"), ["]a-]"]);
        assert_eq!(found(r"[가-힣]+", "abc 한글 def 만세"), ["한글", "만세"]);
        assert_eq!(found("^a", "aba"), ["a"]);
        assert_eq!(found("a$", "aba"), ["a"]);
        assert_eq!(found("^$", ""), [""]);
        assert!(found("^b", "ab").is_empty());
        assert_eq!(found("^a|b", "abab"), ["a", "b", "b"]);
        assert_eq!(found("^ab|^b", "bab"), ["b"]);
        assert_eq!(found(r"\x41\u0042\u{43}", "ABC"), ["ABC"]);
    }

    #[test]
    fn quantifiers_greedy_and_lazy() {
        assert_eq!(found("<.+>", "<a><b>"), ["<a><b>"]);
        assert_eq!(found("<.+?>", "<a><b>"), ["<a>", "<b>"]);
        assert_eq!(found("a{2}", "aaaaa"), ["aa", "aa"]);
        assert_eq!(found("a{2,3}", "aaaaa"), ["aaa", "aa"]);
        assert_eq!(found("a{2,3}?", "aaaaa"), ["aa", "aa"]);
        assert_eq!(found("ab{0}c", "ac abc"), ["ac"]);
        assert_eq!(found("a{,3}", "a{,3}"), ["a{,3}"]);
        assert_eq!(found("x*", "abxd"), ["", "", "x", "", ""]);
        assert_eq!(found("(a*)*", "aab"), ["aa", "", ""]);
        assert_eq!(found("(|a)+", "aab").len(), 4);
    }

    #[test]
    fn groups_flags_and_words() {
        assert_eq!(first(r"(\d+)-(\d+)", "tel 02-123"), some(&["02-123", "02", "123"]));
        assert_eq!(first("(a)|(b)", "b"), [Some("b".to_string()), None, Some("b".to_string())]);
        assert_eq!(first(r"(?:ab)+(?P<n>c)(?<m>d)", "ababcd"), some(&["ababcd", "c", "d"]));
        assert_eq!(first("(a|b)+", "abab"), some(&["abab", "b"]));
        assert_eq!(found(r"\bcat\b", "cat concat cat."), ["cat", "cat"]);
        assert_eq!(found(r"\Bcat", "cat concat"), ["cat"]);
        assert_eq!(found("(?i)hello", "Hello HELLO"), ["Hello", "HELLO"]);
        assert_eq!(found("(?i:a)b", "Ab AB ab"), ["Ab", "ab"]);
        assert_eq!(found("(?i)[a-c]+", "xABCx"), ["ABC"]);
        assert_eq!(found("(?m)^b$", "a\nb\nb"), ["b", "b"]);
        assert_eq!(found("(?s)a.b", "a\nb"), ["a\nb"]);
        assert_eq!(found("cat|category", "category"), ["cat"]);
    }

    #[test]
    fn never_explodes() {
        let text = "a".repeat(5000) + "!";
        assert!(!compile("^(a+)+$").unwrap().is_match(&text));
        assert!(!compile("(a|a)*b").unwrap().is_match(&text));
        assert!(!compile("(a*)*(a*)*b").unwrap().is_match(&text));
        assert!(compile("(?:^)*a").unwrap().is_match("a"));
        assert!(compile("((a{1000}){1000}){10}").is_err());
        assert!(compile(&"(".repeat(100_000)).is_err());
    }

    #[test]
    fn unsupported_syntax_is_an_error() {
        for p in [
            "(",
            ")",
            "a)",
            "[a",
            "*a",
            "a**",
            "a*+",
            r"\1",
            "(?=a)",
            "(?!a)",
            "(?<=a)",
            "(?<!a)",
            r"\q",
            "a{3,2}",
            "a{2000}",
            "[z-a]",
            r"[a-\d]",
            "(?x)a",
            r"a\",
            "(?<1a",
            "^*",
            r"\x4",
            "a{99999999999}",
        ] {
            assert!(compile(p).is_err(), "{p}");
        }
    }

    #[test]
    fn replace_and_escape() {
        let re = compile(r"(\w)(\d)").unwrap();
        let swapped = re.replace::<()>("a1 b2 c", |g| {
            let t = |i: usize| g[i].map(|(a, b)| &"a1 b2 c"[a..b]).unwrap_or("");
            Ok(format!("{}{}", t(2), t(1)))
        });
        assert_eq!(swapped, Ok("1a 2b c".to_string()));
        let odd = r"1+1=2? [a]\ {x}^$|(y).*";
        assert_eq!(found(&escape(odd), odd), [odd]);
    }
}
