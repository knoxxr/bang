//! 빌트인: JSON

use super::prelude::*;

/// 64: json_parse(str) → value
pub(crate) fn b_json_parse(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    json_parse(str_arg("json_parse", &args[0], span)?, span)
}

/// 65: json_stringify(value) → str
pub(crate) fn b_json_stringify(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let indent = match args.get(1) {
        None | Some(VmValue::Nil) => None,
        Some(VmValue::Int(n)) if (0..=16).contains(n) => Some(*n as usize),
        Some(other) => {
            let m = format!("json_stringify(): 들여쓰기는 0~16의 int여야 함, {other} 발견");
            return Err(RuntimeError::new(m, span).with_kind(kind::ARGUMENT));
        }
    };
    let mut out = String::new();
    write_json(&args[0], &mut out, indent, 0, span)?;
    Ok(VmValue::str(out))
}

// ── 읽기 ────────────────────────────────────────────────────────────────────

/// JSON 텍스트 → 값. object→Map, array→List, number→Int/Float, null→Nil.
pub(crate) fn json_parse(s: &str, span: Span) -> Result<VmValue, RuntimeError> {
    let mut p = Parser { src: s, b: s.as_bytes(), pos: 0, depth: 0, keys: OrderedMap::new() };
    let r = p.value().and_then(|v| {
        p.skip_ws();
        if p.pos == p.b.len() {
            Ok(v)
        } else {
            Err("끝에 잉여 문자")
        }
    });
    r.map_err(|m| {
        let before = &s[..(0..=p.pos.min(s.len())).rev().find(|i| s.is_char_boundary(*i)).unwrap_or(0)];
        let line = before.matches('\n').count() + 1;
        let col = before.chars().rev().take_while(|c| *c != '\n').count() + 1;
        RuntimeError::new(format!("json_parse: {m} ({line}번째 줄 {col}번째 글자)"), span)
    })
}

/// JSON 중첩 깊이 상한 (재귀 파서의 스택 오버플로 방지).
const MAX_DEPTH: usize = 512;

struct Parser<'a> {
    src: &'a str,
    b: &'a [u8],
    pos: usize,
    depth: usize,
    /// 같은 모양의 객체가 반복될 때 키 문자열을 나눠 쓴다
    keys: OrderedMap<Key>,
}

type Parsed<T> = Result<T, &'static str>;

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        let hit = self.peek() == Some(c);
        self.pos += usize::from(hit);
        hit
    }

    fn value(&mut self) -> Parsed<VmValue> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.nested(Self::object),
            Some(b'[') => self.nested(Self::array),
            Some(b'"') => Ok(VmValue::str(self.string()?)),
            Some(b't') => self.literal("true", VmValue::Bool(true)),
            Some(b'f') => self.literal("false", VmValue::Bool(false)),
            Some(b'n') => self.literal("null", VmValue::Nil),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err("예상하지 못한 토큰"),
        }
    }

    fn nested(&mut self, f: fn(&mut Self) -> Parsed<VmValue>) -> Parsed<VmValue> {
        if self.depth >= MAX_DEPTH {
            return Err("중첩이 너무 깊음");
        }
        self.depth += 1;
        self.pos += 1;
        self.skip_ws();
        let r = f(self);
        self.depth -= 1;
        r
    }

    fn literal(&mut self, lit: &str, v: VmValue) -> Parsed<VmValue> {
        if !self.b[self.pos..].starts_with(lit.as_bytes()) {
            return Err("리터럴 불일치");
        }
        self.pos += lit.len();
        Ok(v)
    }

    fn array(&mut self) -> Parsed<VmValue> {
        let mut items = Vec::new();
        if self.eat(b']') {
            return Ok(VmValue::list(items));
        }
        loop {
            items.push(self.value()?);
            self.skip_ws();
            if self.eat(b']') {
                return Ok(VmValue::list(items));
            }
            if !self.eat(b',') {
                return Err("배열에 ',' 또는 ']' 기대");
            }
        }
    }

    fn object(&mut self) -> Parsed<VmValue> {
        let mut map = OrderedMap::new();
        if self.eat(b'}') {
            return Ok(VmValue::map(map));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err("객체 키는 문자열");
            }
            let key = self.string()?;
            let key = match self.keys.get(&key) {
                Some(k) => k.clone(),
                None => {
                    let k = Key::from(key);
                    if self.keys.len() < 1024 {
                        self.keys.insert_key(k.clone(), k.clone());
                    }
                    k
                }
            };
            self.skip_ws();
            if !self.eat(b':') {
                return Err("키 뒤에 ':' 기대");
            }
            let v = self.value()?;
            map.insert_key(key, v);
            self.skip_ws();
            if self.eat(b'}') {
                return Ok(VmValue::map(map));
            }
            if !self.eat(b',') {
                return Err("객체에 ',' 또는 '}' 기대");
            }
        }
    }

    fn string(&mut self) -> Parsed<String> {
        self.pos += 1; // 여는 따옴표
        let mut out = String::new();
        loop {
            // 특수 문자가 없는 구간은 한 번에 복사
            let start = self.pos;
            while self.peek().is_some_and(|c| c != b'"' && c != b'\\' && c >= 0x20) {
                self.pos += 1;
            }
            out.push_str(&self.src[start..self.pos]);
            match self.peek() {
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.pos += 1;
                    out.push(self.escape()?);
                }
                Some(_) => return Err("문자열 안의 제어 문자는 이스케이프해야 함"),
                None => return Err("종료되지 않은 문자열"),
            }
        }
    }

    fn escape(&mut self) -> Parsed<char> {
        let c = self.peek().ok_or("종료되지 않은 문자열")?;
        self.pos += 1;
        Ok(match c {
            b'"' => '"',
            b'\\' => '\\',
            b'/' => '/',
            b'n' => '\n',
            b't' => '\t',
            b'r' => '\r',
            b'b' => '\u{8}',
            b'f' => '\u{C}',
            b'u' => {
                let hi = self.hex4()?;
                // 기본 평면 밖의 글자(이모지 등)는 \uD83D\uDE00처럼 두 개로 나뉘어 온다
                if (0xD800..0xDC00).contains(&hi) && self.b[self.pos..].starts_with(b"\\u") {
                    let back = self.pos;
                    self.pos += 2;
                    let lo = self.hex4()?;
                    if (0xDC00..0xE000).contains(&lo) {
                        let code = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                        return Ok(char::from_u32(code).unwrap_or('\u{FFFD}'));
                    }
                    self.pos = back;
                }
                char::from_u32(hi).unwrap_or('\u{FFFD}')
            }
            _ => return Err("잘못된 이스케이프"),
        })
    }

    fn hex4(&mut self) -> Parsed<u32> {
        let mut code = 0;
        for _ in 0..4 {
            let d = self.peek().and_then(|c| (c as char).to_digit(16)).ok_or("잘못된 \\u 이스케이프")?;
            code = code * 16 + d;
            self.pos += 1;
        }
        Ok(code)
    }

    fn digits(&mut self) -> usize {
        let start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        self.pos - start
    }

    fn number(&mut self) -> Parsed<VmValue> {
        const BAD: &str = "잘못된 숫자";
        let start = self.pos;
        self.eat(b'-');
        let leading_zero = self.peek() == Some(b'0');
        let n = self.digits();
        if n == 0 || (leading_zero && n > 1) {
            return Err(BAD);
        }
        let mut float = false;
        if self.eat(b'.') {
            float = true;
            if self.digits() == 0 {
                return Err(BAD);
            }
        }
        if self.eat(b'e') || self.eat(b'E') {
            float = true;
            let _ = self.eat(b'+') || self.eat(b'-');
            if self.digits() == 0 {
                return Err(BAD);
            }
        }
        let text = &self.src[start..self.pos];
        if !float {
            if let Ok(n) = text.parse::<i64>() {
                return Ok(VmValue::Int(n));
            }
        }
        text.parse::<f64>().map(VmValue::Float).map_err(|_| BAD)
    }
}

// ── 쓰기 ────────────────────────────────────────────────────────────────────

/// 값 → 한 줄 JSON 텍스트.
pub(crate) fn json_stringify(v: &VmValue, out: &mut String, span: Span) -> Result<(), RuntimeError> {
    write_json(v, out, None, 0, span)
}

/// 줄을 바꾸고 depth단계 들여쓴다 (들여쓰기 출력일 때만).
fn line_break(out: &mut String, indent: Option<usize>, depth: usize) {
    if let Some(n) = indent {
        out.push('\n');
        out.extend(std::iter::repeat_n(' ', n * depth));
    }
}

/// 값 → JSON 텍스트. 함수·채널·Future·무한대/NaN은 표현할 수 없어 에러.
fn write_json(
    v: &VmValue,
    out: &mut String,
    indent: Option<usize>,
    depth: usize,
    span: Span,
) -> Result<(), RuntimeError> {
    use std::fmt::Write;
    if crate::stack::is_low() {
        return Err(RuntimeError::new("json_stringify: 값이 너무 깊게 중첩되어 있습니다", span).with_kind(kind::LIMIT));
    }
    match v {
        VmValue::Int(n) => {
            let _ = write!(out, "{n}");
        }
        VmValue::Float(n) if !n.is_finite() => {
            return Err(RuntimeError::new(format!("json_stringify: {n}은(는) JSON으로 표현할 수 없음"), span))
        }
        VmValue::Float(n) => out.push_str(&fmt_float(*n)),
        VmValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        VmValue::Nil => out.push_str("null"),
        VmValue::Str(s) => json_escape(s, out),
        VmValue::List(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                line_break(out, indent, depth + 1);
                write_json(item, out, indent, depth + 1, span)?;
            }
            if !items.is_empty() {
                line_break(out, indent, depth);
            }
            out.push(']');
        }
        VmValue::Map(m) => {
            out.push('{');
            // 삽입 순서 그대로 — json_parse → stringify가 순서를 보존한다
            for (i, (k, val)) in m.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                line_break(out, indent, depth + 1);
                match k {
                    Key::Str(s) => json_escape(s, out),
                    Key::Int(n) => {
                        let _ = write!(out, "\"{n}\"");
                    }
                }
                out.push_str(if indent.is_some() { ": " } else { ":" });
                write_json(val, out, indent, depth + 1, span)?;
            }
            if !m.is_empty() {
                line_break(out, indent, depth);
            }
            out.push('}');
        }
        VmValue::Future(_) => return write_json(&auto_resolve(v.clone(), span)?, out, indent, depth, span),
        other => {
            return Err(RuntimeError::new(
                format!("json_stringify: {} 타입은 직렬화할 수 없음", other.type_name()),
                span,
            ))
        }
    }
    Ok(())
}

fn json_escape(s: &str, out: &mut String) {
    use std::fmt::Write;
    out.push('"');
    let mut from = 0;
    for (i, c) in s.bytes().enumerate() {
        if c >= 0x20 && c != b'"' && c != b'\\' {
            continue;
        }
        out.push_str(&s[from..i]);
        from = i + 1;
        match c {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\t' => out.push_str("\\t"),
            b'\r' => out.push_str("\\r"),
            0x08 => out.push_str("\\b"),
            0x0C => out.push_str("\\f"),
            c => {
                let _ = write!(out, "\\u{c:04x}");
            }
        }
    }
    out.push_str(&s[from..]);
    out.push('"');
}
