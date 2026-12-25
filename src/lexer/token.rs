// Bang 프로그래밍 언어 — 토큰 정의
//
// Lexer가 소스 코드를 스캔하여 생성하는 토큰의 종류와
// 소스 위치 정보(Span)를 정의한다.

use std::fmt;

/// 소스 코드 내 위치 (줄/열, 1-based)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Span {
    pub line: usize,
    pub col: usize,
}

impl Span {
    pub fn new(line: usize, col: usize) -> Self {
        Self { line, col }
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.col)
    }
}

/// f-문자열의 한 조각 (Phase 50).
#[derive(Debug, Clone, PartialEq)]
pub enum FStrPart {
    /// 이스케이프가 처리된 글자 그대로의 부분 (`{{`/`}}`는 `{`/`}`로)
    Lit(String),
    /// `{식[:형식]}` — 식의 소스와 그 시작 위치(원본 파일 기준), 형식 지정자
    Expr { src: String, line: usize, col: usize, spec: Option<String> },
}

/// 토큰 종류
#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // === 리터럴 ===
    Int(i64),
    Float(f64),
    Str(String),
    /// `f"..."` 보간 문자열 (Phase 50)
    FStr(Vec<FStrPart>),
    True,
    False,
    Nil,

    // === 식별자 ===
    Ident(String),

    // === 키워드 ===
    Let,
    Fn,
    If,
    Else,
    While,
    For,
    In,
    Return,
    Spawn,
    Parallel,
    And,
    Or,
    Not,
    Break,
    Continue,
    Try,
    Catch,
    Throw,
    Match,

    // === 연산자 ===
    Plus,      // +
    Minus,     // -
    Star,      // *
    Slash,     // /
    Percent,   // %
    EqEq,      // ==
    BangEq,    // !=
    Lt,        // <
    LtEq,      // <=
    Gt,        // >
    GtEq,      // >=
    Eq,        // =
    Arrow,     // ->
    PlusEq,    // +=
    MinusEq,   // -=
    StarEq,    // *=
    SlashEq,   // /=
    PercentEq, // %=
    FatArrow,  // =>
    Question,  // ?   (타입 `T?`, 선택 필드 `이름?:`)
    QDot,      // ?.
    QQ,        // ??
    Pipe,      // |   (타입 합집합, 패턴 갈래)
    Ellipsis,  // ...

    // === 구두점 ===
    LParen,   // (
    RParen,   // )
    LBrace,   // {
    RBrace,   // }
    LBracket, // [
    RBracket, // ]
    Comma,    // ,
    Dot,      // .
    Colon,    // :

    // === 끝 ===
    Newline, // 자동 삽입 문장 종결자
    Eof,
}

impl TokenKind {
    /// 키워드 문자열 → TokenKind 변환. 키워드가 아니면 None.
    pub fn from_keyword(word: &str) -> Option<TokenKind> {
        match word {
            "let" => Some(TokenKind::Let),
            "fn" => Some(TokenKind::Fn),
            "if" => Some(TokenKind::If),
            "else" => Some(TokenKind::Else),
            "while" => Some(TokenKind::While),
            "for" => Some(TokenKind::For),
            "in" => Some(TokenKind::In),
            "return" => Some(TokenKind::Return),
            "spawn" => Some(TokenKind::Spawn),
            "parallel" => Some(TokenKind::Parallel),
            "and" => Some(TokenKind::And),
            "or" => Some(TokenKind::Or),
            "not" => Some(TokenKind::Not),
            "break" => Some(TokenKind::Break),
            "continue" => Some(TokenKind::Continue),
            "try" => Some(TokenKind::Try),
            "catch" => Some(TokenKind::Catch),
            "throw" => Some(TokenKind::Throw),
            "match" => Some(TokenKind::Match),
            "true" => Some(TokenKind::True),
            "false" => Some(TokenKind::False),
            "nil" => Some(TokenKind::Nil),
            _ => None,
        }
    }

    /// 키워드면 그 철자 — `m.match`, `{in: 1}`처럼 이름 자리에 온 키워드를 이름으로 받을 때 쓴다.
    pub fn keyword(&self) -> Option<&'static str> {
        Some(match self {
            TokenKind::Let => "let",
            TokenKind::Fn => "fn",
            TokenKind::If => "if",
            TokenKind::Else => "else",
            TokenKind::While => "while",
            TokenKind::For => "for",
            TokenKind::In => "in",
            TokenKind::Return => "return",
            TokenKind::Spawn => "spawn",
            TokenKind::Parallel => "parallel",
            TokenKind::And => "and",
            TokenKind::Or => "or",
            TokenKind::Not => "not",
            TokenKind::Break => "break",
            TokenKind::Continue => "continue",
            TokenKind::Try => "try",
            TokenKind::Catch => "catch",
            TokenKind::Throw => "throw",
            TokenKind::Match => "match",
            TokenKind::True => "true",
            TokenKind::False => "false",
            TokenKind::Nil => "nil",
            _ => return None,
        })
    }
}

/// 오류 메시지에 보이는 모습 — 소스에 적힌 철자 그대로 (문자열은 따옴표까지, 긴 것은 앞부분만).
impl fmt::Display for TokenKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(k) = self.keyword() {
            return f.write_str(k);
        }
        f.write_str(match self {
            TokenKind::Int(n) => return write!(f, "{n}"),
            TokenKind::Float(n) => return write!(f, "{n:?}"),
            TokenKind::Str(s) => {
                let more = if s.chars().nth(20).is_some() { "…" } else { "" };
                return write!(f, "{:?}", s.chars().take(20).collect::<String>() + more);
            }
            TokenKind::Ident(s) => s,
            TokenKind::FStr(_) => "f\"…\"",
            TokenKind::FatArrow => "=>",
            TokenKind::Question => "?",
            TokenKind::QDot => "?.",
            TokenKind::QQ => "??",
            TokenKind::Pipe => "|",
            TokenKind::Ellipsis => "...",
            TokenKind::Plus => "+",
            TokenKind::Minus => "-",
            TokenKind::Arrow => "->",
            TokenKind::PlusEq => "+=",
            TokenKind::MinusEq => "-=",
            TokenKind::StarEq => "*=",
            TokenKind::SlashEq => "/=",
            TokenKind::PercentEq => "%=",
            TokenKind::Star => "*",
            TokenKind::Slash => "/",
            TokenKind::Percent => "%",
            TokenKind::EqEq => "==",
            TokenKind::BangEq => "!=",
            TokenKind::Lt => "<",
            TokenKind::LtEq => "<=",
            TokenKind::Gt => ">",
            TokenKind::GtEq => ">=",
            TokenKind::Eq => "=",
            TokenKind::LParen => "(",
            TokenKind::RParen => ")",
            TokenKind::LBrace => "{",
            TokenKind::RBrace => "}",
            TokenKind::LBracket => "[",
            TokenKind::RBracket => "]",
            TokenKind::Comma => ",",
            TokenKind::Dot => ".",
            TokenKind::Colon => ":",
            TokenKind::Newline => "줄 끝",
            TokenKind::Eof => "파일 끝",
            // 나머지는 키워드다 (위에서 돌아감)
            _ => "",
        })
    }
}

/// 토큰: 종류 + 소스 위치
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    /// 바로 윗줄(들)에 홀로 있는 `//` 주석 — 함수·타입·필드·매개변수의 설명이 된다 (Phase 68)
    pub doc: Option<Box<str>>,
    /// 같은 줄에서 바로 뒤에 붙은 `//` 주석 — 필드·매개변수의 설명이 된다 (Phase 71)
    pub tail: Option<Box<str>>,
}

impl Token {
    pub fn new(kind: TokenKind, span: Span) -> Self {
        Self { kind, span, doc: None, tail: None }
    }
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} @ {}", self.kind, self.span)
    }
}
