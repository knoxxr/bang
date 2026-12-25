//! 정규식 파서: 패턴 문자열 → AST.

/// 문자 하나를 고르는 조건.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Item {
    Range(char, char),
    /// 'd' 'w' 's'와 그 부정 'D' 'W' 'S'
    Short(char),
}

#[derive(Debug, Clone)]
pub(super) enum Re {
    Empty,
    Char(char, bool),
    /// 임의의 문자. true면 줄바꿈도 포함 (`(?s)`)
    Any(bool),
    Class {
        neg: bool,
        items: Vec<Item>,
        icase: bool,
    },
    Look(Look),
    Concat(Vec<Re>),
    Alt(Vec<Re>),
    Repeat {
        inner: Box<Re>,
        min: u32,
        /// None = 제한 없음
        max: Option<u32>,
        greedy: bool,
    },
    Group(usize, Box<Re>),
}

/// 문자를 먹지 않는 조건.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Look {
    Start,
    End,
    LineStart,
    LineEnd,
    Word,
    NotWord,
}

/// 재귀 파서의 깊이 상한 (스택 보호).
const MAX_DEPTH: usize = 200;
const MAX_REPEAT: u32 = 1000;

#[derive(Clone, Copy, Default)]
struct Flags {
    icase: bool,
    multiline: bool,
    dotall: bool,
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    groups: usize,
    depth: usize,
    flags: Flags,
}

/// 패턴을 읽어 (AST, 캡처 그룹 수)를 돌려준다.
pub(super) fn parse(pattern: &str) -> Result<(Re, usize), String> {
    let mut p = Parser { chars: pattern.chars().collect(), pos: 0, groups: 0, depth: 0, flags: Flags::default() };
    let re = p.alt()?;
    if p.peek().is_some() {
        return Err("짝이 없는 ')'".into());
    }
    Ok((re, p.groups))
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek();
        self.pos += c.is_some() as usize;
        c
    }

    fn eat(&mut self, c: char) -> bool {
        let hit = self.peek() == Some(c);
        self.pos += hit as usize;
        hit
    }

    fn eat_str(&mut self, s: &str) -> bool {
        let hit = s.chars().enumerate().all(|(i, c)| self.chars.get(self.pos + i) == Some(&c));
        if hit {
            self.pos += s.chars().count();
        }
        hit
    }

    fn alt(&mut self) -> Result<Re, String> {
        let first = self.concat()?;
        if self.peek() != Some('|') {
            return Ok(first);
        }
        let mut branches = vec![first];
        while self.eat('|') {
            branches.push(self.concat()?);
        }
        Ok(Re::Alt(branches))
    }

    fn concat(&mut self) -> Result<Re, String> {
        let mut nodes = Vec::new();
        while !matches!(self.peek(), None | Some('|') | Some(')')) {
            let atom = self.atom()?;
            nodes.push(self.quantifiers(atom)?);
        }
        Ok(match nodes.len() {
            0 => Re::Empty,
            1 => nodes.remove(0),
            _ => Re::Concat(nodes),
        })
    }

    fn quantifiers(&mut self, atom: Re) -> Result<Re, String> {
        let grouped = self.chars.get(self.pos.wrapping_sub(1)) == Some(&')');
        let (min, max) = match self.peek() {
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('?') => (0, Some(1)),
            // 숫자가 바로 뒤따를 때만 수량자 — 아니면 글자 '{'
            Some('{') if self.chars.get(self.pos + 1).is_some_and(char::is_ascii_digit) => self.braces()?,
            _ => return Ok(atom),
        };
        self.pos += 1; // `*` `+` `?` `}`
        let greedy = !self.eat('?');
        if matches!(self.peek(), Some('*' | '+' | '?')) {
            return Err("수량자를 겹쳐 쓸 수 없음 (독점 수량자 `*+`는 지원하지 않음)".into());
        }
        if matches!(atom, Re::Look(_)) && !grouped {
            return Err("위치 조건(^ $ \\b 등)에는 수량자를 붙일 수 없음".into());
        }
        Ok(Re::Repeat { inner: Box::new(atom), min, max, greedy })
    }

    /// `{n}` `{n,}` `{n,m}` — 닫는 괄호는 남겨 둔다.
    fn braces(&mut self) -> Result<(u32, Option<u32>), String> {
        self.pos += 1;
        let min = self.number()?;
        let max = if !self.eat(',') {
            Some(min)
        } else if self.peek() == Some('}') {
            None
        } else {
            Some(self.number()?)
        };
        if self.peek() != Some('}') {
            return Err("반복 횟수는 {n}, {n,}, {n,m} 꼴이어야 함".into());
        }
        if max.is_some_and(|m| m < min) {
            return Err("{n,m} 에서 m < n".into());
        }
        if min.max(max.unwrap_or(0)) > MAX_REPEAT {
            return Err(format!("{{n,m}} 반복 횟수가 너무 큼 (최대 {MAX_REPEAT})"));
        }
        Ok((min, max))
    }

    fn number(&mut self) -> Result<u32, String> {
        let from = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 1;
        }
        if from == self.pos {
            return Err("{ } 안에 숫자가 필요함".into());
        }
        let s: String = self.chars[from..self.pos].iter().collect();
        s.parse().map_err(|_| format!("반복 횟수가 너무 큼: {s}"))
    }

    fn atom(&mut self) -> Result<Re, String> {
        let icase = self.flags.icase;
        match self.next() {
            None => Err("패턴이 갑자기 끝남".into()),
            Some('(') => self.group(),
            Some('[') => self.class(),
            Some('.') => Ok(Re::Any(self.flags.dotall)),
            Some('^') => Ok(Re::Look(if self.flags.multiline { Look::LineStart } else { Look::Start })),
            Some('$') => Ok(Re::Look(if self.flags.multiline { Look::LineEnd } else { Look::End })),
            Some('\\') => match self.peek() {
                Some('b') => self.look(Look::Word),
                Some('B') => self.look(Look::NotWord),
                Some('A') => self.look(Look::Start),
                Some('z' | 'Z') => self.look(Look::End),
                Some('1'..='9') => Err("역참조(\\1)는 지원하지 않음".into()),
                _ => Ok(match self.escape()? {
                    Item::Range(c, _) => Re::Char(c, icase),
                    short => Re::Class { neg: false, items: vec![short], icase: false },
                }),
            },
            Some(c @ ('*' | '+' | '?')) => Err(format!("수량자 '{c}' 앞에 반복할 것이 없음")),
            Some(c) => Ok(Re::Char(c, icase)),
        }
    }

    fn look(&mut self, l: Look) -> Result<Re, String> {
        self.pos += 1;
        Ok(Re::Look(l))
    }

    /// `(` 다음부터 짝이 되는 `)`까지.
    fn group(&mut self) -> Result<Re, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("그룹 중첩이 너무 깊음".into());
        }
        let outer = self.flags;
        let mut index = None;
        if self.eat('?') {
            if self.eat_str("P<")
                || (self.peek() == Some('<') && !matches!(self.chars.get(self.pos + 1), Some('=' | '!')))
            {
                self.eat('<');
                let from = self.pos;
                while self.peek().is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    self.pos += 1;
                }
                if from == self.pos || !self.eat('>') {
                    return Err("그룹 이름은 (?<이름>...) 꼴이어야 함".into());
                }
                self.groups += 1;
                index = Some(self.groups);
            } else if matches!(self.peek(), Some('=' | '!' | '<')) {
                return Err("앞뒤 살피기((?=…) (?!…) (?<=…) (?<!…))는 지원하지 않음".into());
            } else if !self.flags()? {
                // `(?i)` — 바깥 그룹의 끝까지 적용된다
                self.depth -= 1;
                return Ok(Re::Empty);
            }
        } else {
            self.groups += 1;
            index = Some(self.groups);
        }
        let inner = self.alt()?;
        if !self.eat(')') {
            return Err("닫는 ')' 없음".into());
        }
        self.flags = outer;
        self.depth -= 1;
        Ok(match index {
            Some(i) => Re::Group(i, Box::new(inner)),
            None => inner,
        })
    }

    /// `(?` 다음의 플래그. `:`로 끝나면(묶음) true, `)`로 끝나면(지금부터 적용) false.
    fn flags(&mut self) -> Result<bool, String> {
        let mut on = true;
        loop {
            match self.next() {
                Some('i') => self.flags.icase = on,
                Some('m') => self.flags.multiline = on,
                Some('s') => self.flags.dotall = on,
                Some('-') if on => on = false,
                Some(':') => return Ok(true),
                Some(')') => return Ok(false),
                Some(c) => return Err(format!("알 수 없는 그룹 표기 '(?{c}' (가능: (?:…) (?<이름>…) (?i) (?m) (?s))")),
                None => return Err("닫는 ')' 없음".into()),
            }
        }
    }

    /// `\` 다음 글자. 글자 하나는 Range(c, c)로 돌려준다.
    fn escape(&mut self) -> Result<Item, String> {
        let c = self.next().ok_or("패턴이 \\ 로 끝남")?;
        let one = |c| Ok(Item::Range(c, c));
        match c {
            'd' | 'w' | 's' | 'D' | 'W' | 'S' => Ok(Item::Short(c)),
            'n' => one('\n'),
            't' => one('\t'),
            'r' => one('\r'),
            'f' => one('\u{c}'),
            'v' => one('\u{b}'),
            '0' => one('\0'),
            'x' => self.hex(2).and_then(one),
            'u' if self.eat('{') => {
                let end = self.chars[self.pos..].iter().position(|&c| c == '}').ok_or("\\u{…}의 '}' 없음")?;
                let c = self.hex(end)?;
                self.pos += 1;
                one(c)
            }
            'u' => self.hex(4).and_then(one),
            c if c.is_ascii_alphanumeric() => Err(format!("알 수 없는 이스케이프 '\\{c}'")),
            c => one(c),
        }
    }

    fn hex(&mut self, n: usize) -> Result<char, String> {
        let s: String = self.chars.iter().skip(self.pos).take(n).collect();
        let c = (s.chars().count() == n).then(|| u32::from_str_radix(&s, 16).ok()).flatten().and_then(char::from_u32);
        self.pos += n;
        c.ok_or_else(|| format!("잘못된 문자 코드 '{s}'"))
    }

    fn class(&mut self) -> Result<Re, String> {
        let neg = self.eat('^');
        let mut items = Vec::new();
        let mut first = true;
        loop {
            let item = match self.next() {
                None => return Err("닫는 ']' 없음".into()),
                // 맨 앞의 ]는 글자다: []abc]
                Some(']') if !first => break,
                Some('\\') if self.peek() == Some('b') => {
                    self.pos += 1;
                    Item::Range('\u{8}', '\u{8}')
                }
                Some('\\') => self.escape()?,
                Some(c) => Item::Range(c, c),
            };
            first = false;
            let range = self.peek() == Some('-') && self.chars.get(self.pos + 1).is_some_and(|&c| c != ']');
            let Item::Range(lo, _) = item else {
                items.push(item);
                continue;
            };
            if !range {
                items.push(item);
                continue;
            }
            self.pos += 1;
            let hi = match self.next() {
                Some('\\') => self.escape()?,
                Some(c) => Item::Range(c, c),
                None => return Err("닫는 ']' 없음".into()),
            };
            match hi {
                Item::Range(hi, _) if lo <= hi => items.push(Item::Range(lo, hi)),
                Item::Range(hi, _) => return Err(format!("문자 범위가 거꾸로임: {lo}-{hi}")),
                Item::Short(_) => return Err("문자 범위의 끝에 \\d 같은 묶음을 쓸 수 없음".into()),
            }
        }
        Ok(Re::Class { neg, items, icase: self.flags.icase })
    }
}
