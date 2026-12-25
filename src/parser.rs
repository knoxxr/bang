// Bang 프로그래밍 언어 — 파서
//
// 토큰 스트림 → AST. 재귀 하강 + Pratt 파싱.
//
// 우선순위 (낮은 순):
//   1  =         (우결합)
//   2  or
//   3  and
//   4  == !=
//   5  < <= > >= in
//   6  ??        (우결합)
//   7  + -
//   8  * / %
//   9  - not spawn  (전위 단항, right_bp=PREFIX_BP)
//  10  () [] . ?.   (후위, left_bp=POSTFIX_BP)

use crate::ast::*;
use crate::lexer::token::{Span, Token, TokenKind};
use std::fmt;

// =============================================================================
// 파스 에러
// =============================================================================

#[derive(Debug, Clone)]
pub struct ParseError {
    pub message: String,
    pub span: Span,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}:{}] 파스 오류: {}", self.span.line, self.span.col, self.message)
    }
}

impl std::error::Error for ParseError {}

// =============================================================================
// Parser
// =============================================================================

/// 파서 재귀(식·블록 중첩) 깊이 상한. 재귀 하강 파서가 악의적/우발적 깊은
/// 중첩(예: 수만 개의 '(' 또는 '{')에서 Rust 스택 오버플로로 abort하지 않게 한다.
/// 주의: spawn 워커/테스트 스레드는 스택이 2MB라(메인 8MB) 한도를 보수적으로 잡는다.
/// (실사용 코드의 중첩은 수십 수준 — 128이면 충분히 관대함)
const MAX_NEST_DEPTH: usize = 128;
/// 연산자·호출을 이어 붙인 식의 높이 한도. 뒤의 단계들이 식을 재귀로 훑으므로 여기서 막는다.
const MAX_HEIGHT: usize = 3000;

const PREFIX_BP: u8 = 17;
const POSTFIX_BP: u8 = 19;

pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    pub errors: Vec<ParseError>,
    /// 현재 식/블록 중첩 깊이 (MAX_NEST_DEPTH 초과 시 파스 에러)
    depth: usize,
    /// 지금 읽는 식의 높이 (MAX_HEIGHT 초과 시 파스 에러)
    height: usize,
    /// 지금 이어지는 else if의 수
    else_ifs: usize,
    /// 이 깊이의 식에서는 `이름 =>`를 람다로 읽지 않는다 (match 갈래의 조건 `if ok => ...`)
    no_arrow: usize,
}

/// 매개변수 목록 파싱 결과 (AST Function의 필드들).
#[derive(Default)]
struct Params {
    names: Vec<String>,
    types: Vec<Option<TypeExpr>>,
    defaults: Vec<Option<Expr>>,
    docs: Vec<Option<String>>,
    spans: Vec<Span>,
    rest: Option<(String, Option<TypeExpr>)>,
    /// 매개변수 자리의 분해 — 본문 맨 앞에서 꺼낸다
    unpack: Vec<Stmt>,
}

/// 분해해서 꺼낼 이름들.
enum Unpack {
    List { names: Vec<Item>, rest: Option<String> },
    Fields { fields: Vec<Pick>, rest: Option<String> },
}

impl Unpack {
    fn into_stmt(self, value: Expr, span: Span) -> Stmt {
        let kind = match self {
            Unpack::List { names, rest } => StmtKind::LetUnpack { names, rest, value },
            Unpack::Fields { fields, rest } => StmtKind::LetFields { fields, rest, value },
        };
        Stmt { kind, span }
    }
}

/// 소스에 적은 모양: `[a, b]`, `{name, age: a}`
impl fmt::Display for Unpack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (names, rest, (open, close)) = match self {
            Unpack::List { names, rest } => (names.iter().map(Item::to_string).collect(), rest, ("[", "]")),
            Unpack::Fields { fields, rest } => (fields.iter().map(Pick::to_string).collect(), rest, ("{", "}")),
        };
        let names: Vec<String> = names;
        let all: Vec<String> = names.into_iter().chain(rest.iter().map(|r| format!("...{r}"))).collect();
        write!(f, "{open}{}{close}", all.join(", "))
    }
}

impl Params {
    fn function(
        self,
        name: Option<String>,
        ret_type: Option<TypeExpr>,
        mut body: Block,
        doc: Option<String>,
    ) -> ExprKind {
        body.stmts.splice(0..0, self.unpack);
        ExprKind::Function(Box::new(Function {
            name,
            params: self.names,
            param_types: self.types,
            param_defaults: self.defaults,
            ret_type,
            rest: self.rest,
            doc,
            param_docs: self.docs,
            param_spans: self.spans,
            body,
        }))
    }
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        Self { tokens, pos: 0, errors: Vec::new(), depth: 0, height: 0, else_ifs: 0, no_arrow: 0 }
    }

    /// 중첩 깊이 증가. 상한 초과면 에러 기록 후 false (호출자는 None 반환).
    fn enter_nest(&mut self) -> bool {
        self.depth += 1;
        if self.depth > MAX_NEST_DEPTH {
            let span = self.peek_span();
            self.error_at(span, "중첩이 너무 깊습니다 (식/블록 중첩 한도 초과)");
            return false;
        }
        true
    }

    /// 식을 한 단계 높인다: `a + b`는 a·b보다, `a.f()`는 a보다 높다.
    #[inline(never)]
    fn raise(&mut self) -> Option<()> {
        self.height += 1;
        if self.height <= MAX_HEIGHT {
            return Some(());
        }
        let span = self.peek_span();
        self.error_at(span, &format!("식이 너무 깁니다 (연산 {MAX_HEIGHT}개 초과) — 변수나 리스트로 나누세요"));
        // 남은 부분은 읽지 않는다 (같은 원인의 오류를 또 내지 않게)
        while !matches!(self.peek(), TokenKind::Newline | TokenKind::RBrace | TokenKind::Eof) {
            self.advance();
        }
        None
    }

    fn exit_nest(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    pub fn parse(self) -> Result<Program, Vec<ParseError>> {
        let (prog, errors) = self.parse_lossy();
        if errors.is_empty() {
            Ok(prog)
        } else {
            Err(errors)
        }
    }

    /// 틀린 문장만 빼고 읽은 AST와 오류들 — 고치는 중인 소스를 보는 편집기용 (Phase 74).
    pub fn parse_lossy(mut self) -> (Program, Vec<ParseError>) {
        let stmts = self.parse_program();
        (Program { stmts }, self.errors)
    }

    // =========================================================================
    // 토큰 스트림 헬퍼
    // =========================================================================

    fn peek(&self) -> &TokenKind {
        &self.tokens[self.pos].kind
    }

    fn peek_span(&self) -> Span {
        self.tokens[self.pos].span
    }

    /// pos+n 위치의 토큰 종류. 범위 초과 시 Eof 반환 (마지막이 항상 Eof).
    fn peek_n(&self, n: usize) -> &TokenKind {
        let idx = self.pos + n;
        if idx < self.tokens.len() {
            &self.tokens[idx].kind
        } else {
            &self.tokens[self.tokens.len() - 1].kind
        }
    }

    fn advance(&mut self) -> &Token {
        let tok = &self.tokens[self.pos];
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn is_at_end(&self) -> bool {
        matches!(self.peek(), TokenKind::Eof)
    }

    fn skip_newlines(&mut self) {
        while matches!(self.peek(), TokenKind::Newline) {
            self.advance();
        }
    }

    // =========================================================================
    // 에러 · 복구
    // =========================================================================

    fn error_at(&mut self, span: Span, msg: &str) {
        let error = match self.unclosed() {
            // 파일 끝에서 막힌 까닭은 대개 앞에서 닫지 않은 괄호다 — 고칠 곳은 끝이 아니라 거기다
            Some((open, at)) if span == self.peek_span() => {
                ParseError { message: format!("'{open}'를 닫지 않은 채 파일이 끝남"), span: at }
            }
            _ => ParseError { message: msg.to_string(), span },
        };
        self.errors.push(error);
    }

    /// 파일 끝까지 왔는데 닫히지 않은 가장 안쪽 괄호와 그 자리.
    fn unclosed(&self) -> Option<(&TokenKind, Span)> {
        use TokenKind::*;
        if !matches!(self.peek(), Eof) {
            return None;
        }
        let mut open: Vec<&Token> = Vec::new();
        for t in &self.tokens {
            match t.kind {
                LParen | LBracket | LBrace => open.push(t),
                RParen | RBracket | RBrace => {
                    open.pop();
                }
                _ => {}
            }
        }
        open.last().map(|t| (&t.kind, t.span))
    }

    /// 패닉 모드 복구: Newline 또는 `}` 까지 토큰을 버린다.
    fn synchronize(&mut self) {
        self.height = 0;
        loop {
            match self.peek() {
                TokenKind::Newline => {
                    self.advance();
                    break;
                }
                TokenKind::RBrace | TokenKind::Eof => break,
                _ => {
                    self.advance();
                }
            }
        }
    }

    /// 특정 토큰을 기대하고 소비. 실패 시 에러 기록 후 None.
    fn expect(&mut self, expected: &TokenKind) -> Option<Span> {
        let span = self.peek_span();
        if self.peek() == expected {
            self.advance();
            Some(span)
        } else {
            self.error_at(span, &format!("'{expected}' 기대, '{}' 발견", self.peek()));
            None
        }
    }

    /// 콤마로 나눈 것들을 닫는 괄호.
    fn expect_close(&mut self, close: &TokenKind) -> Option<Span> {
        if self.peek() != close {
            self.error_at(self.peek_span(), &format!("',' 또는 '{close}' 기대, '{}' 발견", self.peek()));
            return None;
        }
        self.expect(close)
    }

    fn expect_ident(&mut self) -> Option<String> {
        let span = self.peek_span();
        if let TokenKind::Ident(name) = self.peek().clone() {
            self.advance();
            Some(name)
        } else {
            self.error_at(span, &format!("이름 기대, '{}' 발견", self.peek()));
            None
        }
    }

    /// 이름 자리(점 뒤, 맵 키, 필드 이름): 키워드도 이름으로 받는다 (`req.match`, `{in: 1}`).
    fn expect_name(&mut self) -> Option<String> {
        if let Some(k) = self.peek().keyword() {
            self.advance();
            return Some(k.to_string());
        }
        self.expect_ident()
    }

    fn eat(&mut self, t: &TokenKind) -> bool {
        let hit = self.peek() == t;
        if hit {
            self.advance();
        }
        hit
    }

    /// 지금 토큰의 바로 윗줄 주석.
    fn doc(&self) -> Option<String> {
        self.tokens[self.pos].doc.as_deref().map(str::to_string)
    }

    /// 방금 읽은 항목과 같은 줄에 붙은 주석 (구분자 뒤에 있어도 된다).
    fn tail_doc(&self) -> Option<String> {
        for t in self.tokens[..self.pos].iter().rev() {
            if t.tail.is_some() || !matches!(t.kind, TokenKind::Newline | TokenKind::Comma) {
                return t.tail.as_deref().map(str::to_string);
            }
        }
        None
    }

    /// 나열의 구분자: 콤마 또는 줄바꿈 (여러 개여도 됨). 없으면 false.
    fn separator(&mut self) -> bool {
        let before = self.pos;
        self.skip_newlines();
        if self.eat(&TokenKind::Comma) {
            self.skip_newlines();
        }
        self.pos != before
    }

    /// 문장 종결자 소비: Newline → 소비, `}` / Eof → 소비 안 함, 그 외 → 에러+복구
    fn consume_stmt_end(&mut self) {
        match self.peek() {
            TokenKind::Newline => {
                self.advance();
            }
            TokenKind::RBrace | TokenKind::Eof => {}
            _ => {
                let span = self.peek_span();
                self.error_at(span, &format!("문장 끝에 줄바꿈이나 `;` 기대, '{}' 발견", self.peek()));
                self.synchronize();
            }
        }
    }

    // =========================================================================
    // 최상위 / 블록
    // =========================================================================

    fn parse_program(&mut self) -> Vec<Stmt> {
        let mut stmts = Vec::new();
        loop {
            self.skip_newlines();
            if self.is_at_end() {
                break;
            }
            let before = self.pos;
            match self.parse_stmt() {
                Some(s) => stmts.push(s),
                None => { /* 에러 복구 후 계속 */ }
            }
            // 진행 보장: parse_stmt가 토큰을 하나도 소비하지 못했으면(예: 떠도는 '}')
            // 무한루프가 되므로 에러를 남기고 한 토큰을 강제로 건너뛴다.
            if self.pos == before {
                let sp = self.peek_span();
                let msg = format!("여기에 올 수 없음: '{}'", self.peek());
                self.error_at(sp, &msg);
                self.advance();
            }
        }
        stmts
    }

    fn parse_block(&mut self) -> Option<Block> {
        // 깊이 가드: 깊은 '{' 중첩에서 스택 오버플로 방지
        if !self.enter_nest() {
            self.exit_nest();
            // 진행 보장: 여는 '{'를 소비해 무한루프 방지
            if matches!(self.peek(), TokenKind::LBrace) {
                self.advance();
            }
            return None;
        }
        let r = self.parse_block_inner();
        self.exit_nest();
        r
    }

    fn parse_block_inner(&mut self) -> Option<Block> {
        let span = self.peek_span();
        if !matches!(self.peek(), TokenKind::LBrace) {
            self.error_at(span, &format!("블록 시작 '{{' 기대, '{}' 발견", self.peek()));
            return None;
        }
        self.advance(); // {

        let mut stmts = Vec::new();
        loop {
            self.skip_newlines();
            if matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
                break;
            }
            let before = self.pos;
            if let Some(s) = self.parse_stmt() {
                stmts.push(s);
            }
            // 진행 보장: 토큰을 소비하지 못한 에러 상황에서 무한루프 방지.
            if self.pos == before {
                let sp = self.peek_span();
                let msg = format!("여기에 올 수 없음: '{}'", self.peek());
                self.error_at(sp, &msg);
                self.advance();
            }
        }

        if !matches!(self.peek(), TokenKind::RBrace) {
            self.error_at(self.peek_span(), "블록 종료 '}' 기대");
            return Some(Block { stmts, span });
        }
        self.advance(); // }
        Some(Block { stmts, span })
    }

    // =========================================================================
    // 문 파서
    // =========================================================================

    fn parse_stmt(&mut self) -> Option<Stmt> {
        self.skip_newlines();
        if matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
            return None;
        }

        let span = self.peek_span();
        match self.peek().clone() {
            TokenKind::Let => self.parse_let(span),
            // fn 다음이 Ident 면 이름있는 함수 선언, LParen 이면 람다 표현식 문장
            TokenKind::Fn if matches!(self.peek_n(1), TokenKind::Ident(_)) => self.parse_fn_decl(span),
            // `type 이름 = ...` — type은 키워드가 아니다 (내장 함수 type(x)와 공존)
            TokenKind::Ident(t)
                if t == "type"
                    && matches!(self.peek_n(1), TokenKind::Ident(_))
                    && matches!(self.peek_n(2), TokenKind::Eq) =>
            {
                self.parse_type_decl(span)
            }
            TokenKind::If => self.parse_if(span),
            TokenKind::While => self.parse_while(span),
            TokenKind::For => self.parse_for(span),
            TokenKind::Return | TokenKind::Break | TokenKind::Continue | TokenKind::Throw => {
                let kind = self.parse_leave()?;
                self.consume_stmt_end();
                Some(Stmt { kind, span })
            }
            TokenKind::Parallel => self.parse_parallel(span),
            TokenKind::Try => self.parse_try(span),
            // 문장 자리의 { 는 블록 (표현식 자리의 { 는 맵 리터럴)
            // `{name: ...}`는 블록일 수 없다 — 값을 내는 갈래(if 식·match)의 맵 리터럴이다
            TokenKind::LBrace if !self.at_map_literal() => {
                let block = self.parse_block()?;
                self.consume_stmt_end();
                Some(Stmt { kind: StmtKind::Block(block), span })
            }
            _ => self.parse_expr_stmt(span),
        }
    }

    fn parse_let(&mut self, span: Span) -> Option<Stmt> {
        let doc = self.doc();
        self.advance(); // let
        if matches!(self.peek(), TokenKind::LBracket | TokenKind::LBrace) {
            return self.parse_let_unpack(span);
        }
        let name = self.expect_ident()?;
        // 선택적 타입 힌트: `: type`
        let ty = if matches!(self.peek(), TokenKind::Colon) {
            self.advance(); // :
            Some(self.parse_type()?)
        } else {
            None
        };
        self.expect(&TokenKind::Eq)?;
        let mut value = self.parse_expr()?;
        attach_doc(&mut value, doc);
        self.consume_stmt_end();
        Some(Stmt { kind: StmtKind::Let { name, ty, value }, span })
    }

    /// 분해 선언: `let [a, b, ...rest] = expr`, `let {name, age: a, ...rest} = expr`
    fn parse_let_unpack(&mut self, span: Span) -> Option<Stmt> {
        let names = self.parse_unpack()?;
        self.expect(&TokenKind::Eq)?;
        let value = self.parse_expr()?;
        self.consume_stmt_end();
        Some(names.into_stmt(value, span))
    }

    /// 꺼낼 이름들: `[a, b = 0, ...rest]` 또는 `{name, age: a, port = 80, ...rest}` — let·for·매개변수에 쓴다.
    fn parse_unpack(&mut self) -> Option<Unpack> {
        let span = self.peek_span();
        let list = matches!(self.advance().kind, TokenKind::LBracket);
        let (close, mut rest) = (if list { TokenKind::RBracket } else { TokenKind::RBrace }, None);
        let (mut names, mut fields) = (Vec::new(), Vec::new());
        self.skip_newlines();
        while *self.peek() != close && !matches!(self.peek(), TokenKind::Eof) {
            if self.eat(&TokenKind::Ellipsis) {
                rest = Some(self.expect_ident()?);
                self.separator();
                break;
            }
            if list {
                let at = self.peek_span();
                let name = self.expect_ident()?;
                let default = if self.eat(&TokenKind::Eq) { Some(self.parse_expr()?) } else { None };
                if default.is_none() && names.last().is_some_and(|n: &Item| n.default.is_some()) {
                    self.error_at(at, &format!("'{name}'에도 기본값이 필요합니다 (기본값은 뒤쪽 이름부터 줍니다)"));
                    return None;
                }
                names.push(Item { name, default });
            } else {
                let at = self.peek_span();
                let key = self.parse_plain_key()?;
                let name = if self.eat(&TokenKind::Colon) {
                    self.expect_ident()?
                } else if let MapKey::Ident(n) = &key {
                    n.clone()
                } else {
                    self.error_at(at, "이 키를 담을 이름이 필요합니다: `{\"키\": 이름}`");
                    return None;
                };
                let default = if self.eat(&TokenKind::Eq) { Some(self.parse_expr()?) } else { None };
                fields.push(Pick { key, name, default });
            }
            if !self.separator() {
                break;
            }
        }
        self.expect(&close)?;
        if names.is_empty() && fields.is_empty() && rest.is_none() {
            self.error_at(span, "분해 선언에는 이름이 하나 이상 필요합니다");
            return None;
        }
        Some(if list { Unpack::List { names, rest } } else { Unpack::Fields { fields, rest } })
    }

    /// 이름 하나 또는 분해. 분해면 값을 받을 변수(이름은 적은 모양 그대로 — 소스에는 쓸 수 없는 이름이다)를 돌려주고,
    /// 거기서 꺼내는 문장을 out에 넣는다.
    fn parse_binding(&mut self, out: &mut Vec<Stmt>) -> Option<String> {
        if !matches!(self.peek(), TokenKind::LBracket | TokenKind::LBrace) {
            return self.expect_ident();
        }
        let span = self.peek_span();
        let names = self.parse_unpack()?;
        let whole = names.to_string();
        out.push(names.into_stmt(Expr { kind: ExprKind::Ident(whole.clone()), span }, span));
        Some(whole)
    }

    /// 리터럴 키: 이름(키워드 포함)·문자열·정수
    fn parse_plain_key(&mut self) -> Option<MapKey> {
        let span = self.peek_span();
        match self.peek().clone() {
            TokenKind::Str(s) => {
                self.advance();
                Some(MapKey::Str(s))
            }
            TokenKind::Int(n) => {
                self.advance();
                Some(MapKey::Int(n))
            }
            TokenKind::Minus => {
                self.advance();
                let TokenKind::Int(n) = *self.peek() else {
                    self.error_at(span, "맵 키는 이름·문자열·정수여야 합니다");
                    return None;
                };
                self.advance();
                Some(MapKey::Int(-n))
            }
            k if k.keyword().is_some() || matches!(k, TokenKind::Ident(_)) => self.expect_name().map(MapKey::Ident),
            k => {
                self.error_at(span, &format!("맵 키는 이름·문자열·정수 또는 `[식]`이어야 합니다 — '{k}' 발견"));
                None
            }
        }
    }

    /// `type 이름 = 타입`
    fn parse_type_decl(&mut self, span: Span) -> Option<Stmt> {
        let doc = self.doc();
        self.advance(); // type
        let name = self.expect_ident()?;
        self.expect(&TokenKind::Eq)?;
        let ty = self.parse_type()?;
        self.consume_stmt_end();
        if Prim::from_name(&name).is_some() {
            self.error_at(span, &format!("'{name}'은 기본 타입 이름이라 다시 정의할 수 없습니다"));
            return None;
        }
        Some(Stmt { kind: StmtKind::TypeDecl { name, ty, doc }, span })
    }

    /// `fn name(params) [-> ret] { body }` → `let name = Function { name: Some(name), ... }`
    fn parse_fn_decl(&mut self, span: Span) -> Option<Stmt> {
        let doc = self.doc();
        self.advance(); // fn
        let name = self.expect_ident()?;
        self.expect(&TokenKind::LParen)?;
        let params = self.parse_params()?;
        self.expect_close(&TokenKind::RParen)?;
        let ret_type = self.parse_ret_type()?;
        let body = self.parse_block()?;
        self.consume_stmt_end();
        let func = Expr { kind: params.function(Some(name.clone()), ret_type, body, doc), span };
        Some(Stmt { kind: StmtKind::Let { name, ty: None, value: func }, span })
    }

    fn parse_if(&mut self, span: Span) -> Option<Stmt> {
        let stmt = self.parse_if_no_end(span)?;
        // 종결 소비는 최외곽 if에서 한 번만. else-if 체인은 parse_if_no_end로
        // 재귀하므로, 내부 if가 종결 줄바꿈을 먹어 외부가 다시 못 찾던 버그를 피한다.
        self.consume_stmt_end();
        Some(stmt)
    }

    /// if 문 파싱(종결 소비 없음). else-if 체인 재귀에 재사용.
    fn parse_if_no_end(&mut self, span: Span) -> Option<Stmt> {
        self.advance(); // if
        let cond = self.parse_expr()?;
        let then = self.parse_block()?;

        // else / else if — 같은 줄 또는 Newline 하나 건너도 허용
        let else_ = if matches!(self.peek(), TokenKind::Else) {
            self.advance(); // else
            Some(self.parse_else_body()?)
        } else if matches!(self.peek(), TokenKind::Newline) && matches!(self.peek_n(1), TokenKind::Else) {
            self.advance(); // Newline
            self.advance(); // else
            Some(self.parse_else_body()?)
        } else {
            None
        };

        Some(Stmt { kind: StmtKind::If { cond, then, else_ }, span })
    }

    /// `else` 를 이미 소비한 후 호출. `if` 이면 else-if 체인, 그 외이면 블록.
    fn parse_else_body(&mut self) -> Option<Block> {
        if matches!(self.peek(), TokenKind::If) {
            let span = self.peek_span();
            if self.else_ifs >= MAX_HEIGHT {
                self.error_at(span, "else if가 너무 많습니다 — match나 맵을 쓰세요");
                return None;
            }
            self.else_ifs += 1;
            let inner = self.parse_if_no_end(span); // 종결 소비 없이 재귀
            self.else_ifs -= 1;
            let inner = inner?;
            Some(Block { stmts: vec![inner], span })
        } else {
            self.parse_block()
        }
    }

    fn parse_while(&mut self, span: Span) -> Option<Stmt> {
        self.advance(); // while
        let cond = self.parse_expr()?;
        let body = self.parse_block()?;
        self.consume_stmt_end();
        Some(Stmt { kind: StmtKind::While { cond, body }, span })
    }

    fn parse_for(&mut self, span: Span) -> Option<Stmt> {
        self.advance(); // for
        let mut unpack = Vec::new();
        let mut vars = vec![self.parse_binding(&mut unpack)?];
        while self.eat(&TokenKind::Comma) {
            vars.push(self.parse_binding(&mut unpack)?);
        }
        // `for [k, v] in m`은 `for k, v in m`과 같다
        if let ([_], [Stmt { kind: StmtKind::LetUnpack { names, rest: None, .. }, .. }]) = (&vars[..], &unpack[..]) {
            if names.len() > 1 && names.iter().all(|n| n.default.is_none()) {
                vars = names.iter().map(|n| n.name.clone()).collect();
                unpack.clear();
            }
        }
        self.expect(&TokenKind::In)?;
        let iter = self.parse_expr()?;
        let mut body = self.parse_block()?;
        body.stmts.splice(0..0, unpack);
        self.consume_stmt_end();
        Some(Stmt { kind: StmtKind::For { vars, iter, body }, span })
    }

    /// `return [식]` · `throw 식` · `break` · `continue` — 문장으로도, 식 자리(`x ?? return`)에도 온다.
    fn parse_leave(&mut self) -> Option<StmtKind> {
        Some(match self.advance().kind {
            TokenKind::Break => StmtKind::Break,
            TokenKind::Continue => StmtKind::Continue,
            TokenKind::Throw => StmtKind::Throw(self.parse_expr()?),
            _ => {
                use TokenKind::*;
                let none = matches!(self.peek(), Newline | Comma | RBrace | RParen | RBracket | Eof);
                StmtKind::Return(if none { None } else { Some(self.parse_expr()?) })
            }
        })
    }

    fn parse_parallel(&mut self, span: Span) -> Option<Stmt> {
        self.advance(); // parallel
        let body = self.parse_block()?;
        self.consume_stmt_end();
        Some(Stmt { kind: StmtKind::Parallel(body), span })
    }

    fn parse_try(&mut self, span: Span) -> Option<Stmt> {
        self.advance(); // try
        let body = self.parse_block()?;
        // catch / finally — 같은 줄 또는 Newline 하나 건너도 허용
        if matches!(self.peek(), TokenKind::Newline) && matches!(self.peek_n(1), TokenKind::Catch) {
            self.advance(); // newline
        }
        let catch = if self.eat(&TokenKind::Catch) {
            let name = if matches!(self.peek(), TokenKind::LBrace) { None } else { Some(self.expect_ident()?) };
            Some((name, self.parse_block()?))
        } else {
            None
        };
        // finally는 이 자리에서만 특별한 이름이다 (키워드가 아님)
        let is_finally = |t: &TokenKind| matches!(t, TokenKind::Ident(n) if n == "finally");
        if matches!(self.peek(), TokenKind::Newline)
            && is_finally(self.peek_n(1))
            && matches!(self.peek_n(2), TokenKind::LBrace)
        {
            self.advance(); // newline
        }
        let finally = if is_finally(self.peek()) {
            self.advance();
            Some(self.parse_block()?)
        } else {
            None
        };
        if catch.is_none() && finally.is_none() {
            let found = self.peek().to_string();
            self.error_at(self.peek_span(), &format!("try 뒤에는 catch 또는 finally가 필요합니다 — '{found}' 발견"));
            return None;
        }
        self.consume_stmt_end();
        Some(Stmt { kind: StmtKind::Try { body, catch, finally }, span })
    }

    fn parse_expr_stmt(&mut self, span: Span) -> Option<Stmt> {
        let expr = self.parse_expr()?;
        self.consume_stmt_end();
        Some(Stmt { kind: StmtKind::Expr(expr), span })
    }

    // =========================================================================
    // 파라미터 목록
    // =========================================================================

    /// 파라미터 목록 — 각 파라미터는 선택적 `: type` 힌트와 `= 기본값`을 가질 수 있다.
    /// 기본값이 있는 매개변수 뒤에는 기본값 없는 매개변수가 올 수 없다.
    /// 마지막에 `...이름`을 두면 남은 인자를 리스트로 받는다.
    fn parse_params(&mut self) -> Option<Params> {
        let mut out = Params::default();
        while !matches!(self.peek(), TokenKind::RParen | TokenKind::Eof) {
            let doc = self.doc();
            let name_span = self.peek_span();
            let is_rest = self.eat(&TokenKind::Ellipsis);
            out.spans.push(self.peek_span());
            let name = if is_rest { self.expect_ident()? } else { self.parse_binding(&mut out.unpack)? };
            let ty = if self.eat(&TokenKind::Colon) { Some(self.parse_type()?) } else { None };
            if is_rest {
                out.rest = Some((name, ty));
                self.eat(&TokenKind::Comma);
                out.docs.push(doc.or_else(|| self.tail_doc()));
                if !matches!(self.peek(), TokenKind::RParen) {
                    self.error_at(name_span, "나머지 매개변수 `...이름`은 맨 끝에만 둘 수 있습니다");
                    return None;
                }
                break;
            }
            let default = if self.eat(&TokenKind::Eq) { Some(self.parse_expr()?) } else { None };
            if default.is_none() && out.defaults.iter().any(Option::is_some) {
                self.error_at(name_span, "기본값이 있는 매개변수 뒤에는 기본값 없는 매개변수를 둘 수 없습니다");
            }
            out.names.push(name);
            out.types.push(ty);
            out.defaults.push(default);
            let more = self.eat(&TokenKind::Comma);
            out.docs.push(doc.or_else(|| self.tail_doc()));
            if !more {
                break;
            }
        }
        Some(out)
    }

    // =========================================================================
    // 타입 식
    // =========================================================================

    /// `A | B | C` (여러 줄로 나눠 `|`로 시작해도 된다)
    fn parse_type(&mut self) -> Option<TypeExpr> {
        if !self.enter_nest() {
            self.exit_nest();
            return None;
        }
        let t = self.parse_type_union();
        self.exit_nest();
        t
    }

    fn parse_type_union(&mut self) -> Option<TypeExpr> {
        let span = self.peek_span();
        self.eat(&TokenKind::Pipe);
        let mut ts = vec![self.parse_type_postfix()?];
        loop {
            if matches!(self.peek(), TokenKind::Newline) && matches!(self.peek_n(1), TokenKind::Pipe) {
                self.advance();
            }
            if !self.eat(&TokenKind::Pipe) {
                break;
            }
            ts.push(self.parse_type_postfix()?);
        }
        Some(if ts.len() == 1 { ts.remove(0) } else { TypeExpr { kind: TypeKind::Union(ts), span } })
    }

    /// `T?` = `T | nil`
    fn parse_type_postfix(&mut self) -> Option<TypeExpr> {
        let mut t = self.parse_type_atom()?;
        while matches!(self.peek(), TokenKind::Question) {
            let span = t.span;
            self.advance();
            t = TypeExpr { kind: TypeKind::Union(vec![t, TypeExpr { kind: TypeKind::Prim(Prim::Nil), span }]), span };
        }
        Some(t)
    }

    fn parse_type_atom(&mut self) -> Option<TypeExpr> {
        let span = self.peek_span();
        if let Some(l) = self.parse_literal() {
            // nil은 리터럴이자 타입 이름
            let kind = if l == Literal::Nil { TypeKind::Prim(Prim::Nil) } else { TypeKind::Lit(l) };
            return Some(TypeExpr { kind, span });
        }
        let kind = match self.peek().clone() {
            TokenKind::Fn => {
                self.advance();
                if matches!(self.peek(), TokenKind::LParen) {
                    self.error_at(span, "함수 타입은 `fn`이라고만 씁니다 (인자·반환 타입은 적지 않음)");
                    return None;
                }
                TypeKind::Prim(Prim::Fn)
            }
            TokenKind::LParen => {
                self.advance();
                let t = self.parse_type()?;
                self.expect(&TokenKind::RParen)?;
                return Some(t);
            }
            TokenKind::LBrace => self.parse_record_type()?,
            TokenKind::Ident(name) => {
                self.advance();
                let bracket = matches!(self.peek(), TokenKind::LBracket);
                match name.as_str() {
                    "list" if bracket => {
                        self.advance(); // [
                        let t = self.parse_type()?;
                        self.expect(&TokenKind::RBracket)?;
                        TypeKind::List(Box::new(t))
                    }
                    "map" if bracket => {
                        self.advance(); // [
                        let k = self.parse_type()?;
                        if !self.eat(&TokenKind::Comma) {
                            self.error_at(self.peek_span(), "맵 타입은 키와 값의 타입을 함께 씁니다: `map[str, int]`");
                            return None;
                        }
                        let v = self.parse_type()?;
                        self.expect(&TokenKind::RBracket)?;
                        TypeKind::Map(Box::new(k), Box::new(v))
                    }
                    _ => match Prim::from_name(&name) {
                        Some(p) => TypeKind::Prim(p),
                        None if self.eat(&TokenKind::Dot) => TypeKind::Member(name, self.expect_ident()?),
                        None => TypeKind::Name(name),
                    },
                }
            }
            k => {
                self.error_at(span, &format!("타입 기대, '{k}' 발견"));
                return None;
            }
        };
        Some(TypeExpr { kind, span })
    }

    /// `{이름: T, 선택?: T}` — 필드는 콤마나 줄바꿈으로 나눈다
    fn parse_record_type(&mut self) -> Option<TypeKind> {
        self.advance(); // {
        self.skip_newlines();
        let mut fields: Vec<RecordField> = Vec::new();
        while !matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
            let doc = self.doc();
            let at = self.peek_span();
            let name = match self.peek().clone() {
                TokenKind::Str(s) => {
                    self.advance();
                    s
                }
                _ => self.expect_name()?,
            };
            let optional = self.eat(&TokenKind::Question);
            self.expect(&TokenKind::Colon)?;
            let ty = self.parse_type()?;
            if fields.iter().any(|f| f.name == name) {
                self.error_at(at, &format!("필드 '{name}'이(가) 두 번 나왔습니다"));
            }
            let more = self.separator();
            let doc = doc.or_else(|| self.tail_doc());
            fields.push(RecordField { name, optional, ty, doc });
            if !more {
                break;
            }
        }
        self.expect_close(&TokenKind::RBrace)?;
        Some(TypeKind::Record(fields))
    }

    /// 리터럴이면 소비하고 돌려준다 (음수 포함). 아니면 아무것도 소비하지 않는다.
    fn parse_literal(&mut self) -> Option<Literal> {
        let (l, n) = match (self.peek(), self.peek_n(1)) {
            (TokenKind::Str(s), _) => (Literal::Str(s.clone()), 1),
            (TokenKind::Int(n), _) => (Literal::Int(*n), 1),
            (TokenKind::Float(x), _) => (Literal::Float(*x), 1),
            (TokenKind::Minus, TokenKind::Int(n)) => (Literal::Int(-*n), 2),
            (TokenKind::Minus, TokenKind::Float(x)) => (Literal::Float(-*x), 2),
            (TokenKind::True, _) => (Literal::Bool(true), 1),
            (TokenKind::False, _) => (Literal::Bool(false), 1),
            (TokenKind::Nil, _) => (Literal::Nil, 1),
            _ => return None,
        };
        (0..n).for_each(|_| {
            self.advance();
        });
        Some(l)
    }

    /// 선택적 반환 타입: `-> type`.
    fn parse_ret_type(&mut self) -> Option<Option<TypeExpr>> {
        if matches!(self.peek(), TokenKind::Arrow) {
            self.advance(); // ->
            Some(Some(self.parse_type()?))
        } else {
            Some(None)
        }
    }

    // =========================================================================
    // 표현식 파서 — Pratt
    // =========================================================================

    pub fn parse_expr(&mut self) -> Option<Expr> {
        // 깊이 가드: 깊은 '(' 중첩 등에서 스택 오버플로 방지
        if !self.enter_nest() {
            self.exit_nest();
            return None;
        }
        let r = self.parse_expr_bp(0);
        self.exit_nest();
        r
    }

    fn parse_expr_bp(&mut self, min_bp: u8) -> Option<Expr> {
        let outer = std::mem::take(&mut self.height);
        let mut lhs = self.parse_prefix()?;

        loop {
            self.raise()?;
            // 메서드 사슬은 줄을 바꿔 점으로 시작해도 이어진다
            if matches!(self.peek(), TokenKind::Newline) && matches!(self.peek_n(1), TokenKind::Dot | TokenKind::QDot) {
                self.advance();
            }
            // 후위 연산자
            if POSTFIX_BP >= min_bp {
                match self.peek() {
                    TokenKind::LParen => {
                        let span = lhs.span;
                        self.advance(); // (
                        let args = self.parse_args()?;
                        self.expect_close(&TokenKind::RParen)?;
                        lhs = Expr { kind: ExprKind::Call { callee: Box::new(lhs), args }, span };
                        continue;
                    }
                    TokenKind::LBracket => {
                        lhs = self.parse_index_or_slice(lhs)?;
                        continue;
                    }
                    TokenKind::Dot => {
                        let span = lhs.span;
                        self.advance(); // .
                        let at = self.peek_span();
                        let name = self.expect_name()?;
                        lhs = Expr { kind: ExprKind::Field { target: Box::new(lhs), name, at }, span };
                        continue;
                    }
                    TokenKind::QDot => {
                        lhs = self.parse_optional_access(lhs)?;
                        continue;
                    }
                    _ => {}
                }
            }

            // `not in` (비교 수준 이항 연산자 — 두 토큰)
            if matches!(self.peek(), TokenKind::Not) && matches!(self.peek_n(1), TokenKind::In) {
                if 9 < min_bp {
                    break;
                }
                lhs = self.parse_not_in(lhs)?;
                continue;
            }

            // 이항 연산자
            let Some((l_bp, r_bp)) = infix_bp(self.peek()) else { break };
            if l_bp < min_bp {
                break;
            }

            let op_span = self.peek_span();
            let op_tok = self.advance().kind.clone();

            if let Some(op) = compound_assign_op(&op_tok) {
                lhs = self.parse_compound_assign(lhs, op, op_span, r_bp)?;
            } else if op_tok == TokenKind::Eq {
                // 대입: 좌변 유효성 검사
                if !is_assign_target(&lhs) {
                    self.error_at(op_span, "대입 대상은 변수·인덱스·필드만 허용됩니다");
                }
                let value = self.parse_expr_bp(r_bp)?;
                lhs = Expr { kind: ExprKind::Assign { target: Box::new(lhs), value: Box::new(value) }, span: op_span };
            } else {
                let op = token_to_binary_op(&op_tok);
                let rhs = self.parse_expr_bp(r_bp)?;
                let span = lhs.span;
                lhs = Expr { kind: ExprKind::Binary { op, left: Box::new(lhs), right: Box::new(rhs) }, span };
            }
        }

        self.height = self.height.max(outer);
        Some(lhs)
    }

    /// `x?.이름`, `x?.[키]`
    #[inline(never)]
    fn parse_optional_access(&mut self, lhs: Expr) -> Option<Expr> {
        let span = lhs.span;
        self.advance(); // ?.
        let target = Box::new(lhs);
        if self.eat(&TokenKind::LBracket) {
            let index = Box::new(self.parse_expr()?);
            self.expect(&TokenKind::RBracket)?;
            return Some(Expr { kind: ExprKind::OptIndex { target, index }, span });
        }
        let at = self.peek_span();
        let name = self.expect_name()?;
        Some(Expr { kind: ExprKind::OptField { target, name, at }, span })
    }

    // 아래 보조 함수들은 parse_expr_bp(깊이 재귀)의 스택 프레임을 작게 유지하려고 분리한다.

    /// `[` 다음: 인덱스 `a[i]` 또는 슬라이스 `a[s:e]` / `a[:e]` / `a[s:]` / `a[:]`
    #[inline(never)]
    fn parse_index_or_slice(&mut self, lhs: Expr) -> Option<Expr> {
        let span = lhs.span;
        self.advance(); // [
        let start = if matches!(self.peek(), TokenKind::Colon) { None } else { Some(Box::new(self.parse_expr()?)) };
        if matches!(self.peek(), TokenKind::Colon) {
            self.advance(); // :
            let end =
                if matches!(self.peek(), TokenKind::RBracket) { None } else { Some(Box::new(self.parse_expr()?)) };
            self.expect(&TokenKind::RBracket)?;
            return Some(Expr { kind: ExprKind::Slice { target: Box::new(lhs), start, end }, span });
        }
        self.expect(&TokenKind::RBracket)?;
        let index = start?;
        Some(Expr { kind: ExprKind::Index { target: Box::new(lhs), index }, span })
    }

    /// `lhs not in rhs`
    #[inline(never)]
    fn parse_not_in(&mut self, lhs: Expr) -> Option<Expr> {
        self.advance(); // not
        self.advance(); // in
        let rhs = self.parse_expr_bp(10)?;
        let span = lhs.span;
        Some(Expr { kind: ExprKind::Binary { op: BinaryOp::NotIn, left: Box::new(lhs), right: Box::new(rhs) }, span })
    }

    /// 복합 대입: x += e, v[i] -= e, m.f *= e
    #[inline(never)]
    fn parse_compound_assign(&mut self, lhs: Expr, op: BinaryOp, op_span: Span, r_bp: u8) -> Option<Expr> {
        if !is_assign_target(&lhs) {
            self.error_at(op_span, "대입 대상은 변수·인덱스·필드만 허용됩니다");
        }
        let value = self.parse_expr_bp(r_bp)?;
        Some(Expr {
            kind: ExprKind::CompoundAssign { op, target: Box::new(lhs), value: Box::new(value) },
            span: op_span,
        })
    }

    fn parse_prefix(&mut self) -> Option<Expr> {
        let span = self.peek_span();
        match self.peek().clone() {
            TokenKind::Minus => {
                self.advance();
                let expr = self.parse_expr_bp(PREFIX_BP)?;
                Some(Expr { kind: ExprKind::Unary { op: UnaryOp::Neg, expr: Box::new(expr) }, span })
            }
            TokenKind::Not => {
                self.advance();
                let expr = self.parse_expr_bp(PREFIX_BP)?;
                Some(Expr { kind: ExprKind::Unary { op: UnaryOp::Not, expr: Box::new(expr) }, span })
            }
            TokenKind::If => self.parse_if_expr(span),
            TokenKind::Match => self.parse_match(span),
            TokenKind::Return | TokenKind::Break | TokenKind::Continue | TokenKind::Throw => {
                let kind = self.parse_leave()?;
                Some(Expr { kind: ExprKind::Leave(Box::new(Stmt { kind, span })), span })
            }
            TokenKind::Spawn => {
                self.advance();
                let expr = self.parse_expr_bp(PREFIX_BP)?;
                Some(Expr { kind: ExprKind::Spawn(Box::new(expr)), span })
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Option<Expr> {
        let span = self.peek_span();
        match self.peek().clone() {
            TokenKind::Int(n) => {
                self.advance();
                Some(Expr { kind: ExprKind::Int(n), span })
            }
            TokenKind::Float(n) => {
                self.advance();
                Some(Expr { kind: ExprKind::Float(n), span })
            }
            TokenKind::Str(s) => {
                self.advance();
                Some(Expr { kind: ExprKind::Str(s), span })
            }
            TokenKind::FStr(parts) => {
                self.advance();
                self.parse_fstring(parts, span)
            }
            TokenKind::True => {
                self.advance();
                Some(Expr { kind: ExprKind::Bool(true), span })
            }
            TokenKind::False => {
                self.advance();
                Some(Expr { kind: ExprKind::Bool(false), span })
            }
            TokenKind::Nil => {
                self.advance();
                Some(Expr { kind: ExprKind::Nil, span })
            }
            TokenKind::Ident(name) => {
                if matches!(self.peek_n(1), TokenKind::FatArrow) && self.depth != self.no_arrow {
                    return self.parse_arrow(span);
                }
                self.advance();
                Some(Expr { kind: ExprKind::Ident(name), span })
            }
            TokenKind::LParen if self.at_arrow_params() => self.parse_arrow(span),
            TokenKind::LParen => {
                self.advance(); // (
                let expr = self.parse_expr()?;
                self.expect(&TokenKind::RParen)?;
                Some(expr)
            }
            TokenKind::LBracket => self.parse_list(span),
            TokenKind::LBrace => self.parse_map(span),
            TokenKind::Fn => self.parse_lambda(span),
            _ => {
                self.error_at(span, &format!("식이 올 자리에 '{}' 발견", self.peek()));
                self.synchronize();
                None
            }
        }
    }

    // =========================================================================
    // 리스트 / 맵 / 람다
    // =========================================================================

    fn parse_list(&mut self, span: Span) -> Option<Expr> {
        self.advance(); // [
        let mut items = Vec::new();
        self.skip_newlines();
        while !matches!(self.peek(), TokenKind::RBracket | TokenKind::Eof) {
            items.push(self.parse_item()?);
            self.skip_newlines();
            if matches!(self.peek(), TokenKind::Comma) {
                self.advance();
                self.skip_newlines();
            } else {
                break;
            }
        }
        self.skip_newlines();
        self.expect_close(&TokenKind::RBracket)?;
        Some(Expr { kind: ExprKind::List(items), span })
    }

    fn parse_map(&mut self, span: Span) -> Option<Expr> {
        self.advance(); // {
        let mut entries = Vec::new();
        self.skip_newlines();
        while !matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
            let doc = self.doc();
            let at = self.peek_span();
            if self.eat(&TokenKind::Ellipsis) {
                entries.push((MapKey::Spread, self.parse_expr()?));
                self.skip_newlines();
                if self.eat(&TokenKind::Comma) {
                    self.skip_newlines();
                    continue;
                }
                break;
            }
            let key = if self.eat(&TokenKind::LBracket) {
                let k = self.parse_expr()?;
                self.expect(&TokenKind::RBracket)?;
                MapKey::Computed(Box::new(k))
            } else {
                match self.parse_plain_key() {
                    Some(k) => k,
                    None => {
                        self.synchronize();
                        return None;
                    }
                }
            };
            // `{name}`은 `{name: name}`의 줄임
            let short = matches!(self.peek(), TokenKind::Comma | TokenKind::RBrace | TokenKind::Newline);
            let value = match &key {
                MapKey::Ident(n) if short => {
                    if TokenKind::from_keyword(n).is_some() {
                        self.error_at(at, &format!("'{n}'은 키워드라 값으로 쓸 수 없습니다 — `{n}: 값`으로 쓰세요"));
                    }
                    Expr { kind: ExprKind::Ident(n.clone()), span: at }
                }
                _ => {
                    self.expect(&TokenKind::Colon)?;
                    self.skip_newlines();
                    let mut v = self.parse_expr()?;
                    attach_doc(&mut v, doc);
                    v
                }
            };
            entries.push((key, value));
            self.skip_newlines();
            if matches!(self.peek(), TokenKind::Comma) {
                self.advance();
                self.skip_newlines();
            } else {
                break;
            }
        }
        self.skip_newlines();
        self.expect_close(&TokenKind::RBrace)?;
        Some(Expr { kind: ExprKind::Map(entries), span })
    }

    /// f-문자열 조각들 → FString 식. 각 `{식}`의 소스를 따로 렉싱·파싱하고, 토큰 위치를
    /// 원본 파일 기준으로 옮겨 에러 위치가 정확하게 나오게 한다. 형식 지정자는 여기서 검증한다.
    #[inline(never)]
    fn parse_fstring(&mut self, parts: Vec<crate::lexer::token::FStrPart>, span: Span) -> Option<Expr> {
        use crate::lexer::token::FStrPart;
        let mut out = Vec::new();
        for p in parts {
            match p {
                FStrPart::Lit(s) => out.push(FStringPart::Lit(s)),
                FStrPart::Expr { src, line, col, spec } => {
                    let at = Span::new(line, col);
                    if let Some(sp) = &spec {
                        if let Err(m) = crate::stdlib::parse_format_spec(sp) {
                            self.error_at(at, &format!("f-문자열 형식 지정자 '{sp}': {m}"));
                            return None;
                        }
                    }
                    let mut tokens = match crate::lexer::Lexer::new(&src).tokenize() {
                        Ok(t) => t,
                        Err(errs) => {
                            let m = errs.first().map(|e| e.to_string()).unwrap_or_default();
                            self.error_at(at, &format!("f-문자열 식 오류: {m}"));
                            return None;
                        }
                    };
                    for t in tokens.iter_mut() {
                        if t.span.line == 1 {
                            t.span.col += col - 1;
                        }
                        t.span.line += line - 1;
                    }
                    let mut sub = Parser::new(tokens);
                    sub.depth = self.depth;
                    let e = sub.parse_expr();
                    while matches!(sub.peek(), TokenKind::Newline) {
                        sub.advance();
                    }
                    if !matches!(sub.peek(), TokenKind::Eof) {
                        let s = sub.peek_span();
                        sub.error_at(s, "f-문자열의 {} 안에는 식 하나만 쓸 수 있습니다");
                    }
                    let failed = !sub.errors.is_empty();
                    self.errors.extend(sub.errors);
                    match e {
                        Some(e) if !failed => out.push(FStringPart::Expr(Box::new(e), spec)),
                        _ => return None,
                    }
                }
            }
        }
        Some(Expr { kind: ExprKind::FString(out), span })
    }

    /// `if c { a } else { b }` 식 (Phase 47). else-if 체인 허용, else 필수.
    #[inline(never)]
    fn parse_if_expr(&mut self, span: Span) -> Option<Expr> {
        self.advance(); // if
        let cond = self.parse_expr()?;
        let then = self.parse_value_block()?;
        if !matches!(self.peek(), TokenKind::Else) {
            self.error_at(span, "if 식에는 else 갈래가 필요합니다 (값을 내야 하므로)");
            return None;
        }
        self.advance(); // else
        let else_ = if matches!(self.peek(), TokenKind::If) {
            let inner_span = self.peek_span();
            let inner = self.parse_if_expr(inner_span)?;
            Block { stmts: vec![Stmt { kind: StmtKind::Expr(inner), span: inner_span }], span: inner_span }
        } else {
            self.parse_value_block()?
        };
        Some(Expr { kind: ExprKind::IfExpr { cond: Box::new(cond), then, else_ }, span })
    }

    /// if 식의 갈래: 마지막 자리의 `{}`는 빈 블록이 아니라 빈 맵이다.
    fn parse_value_block(&mut self) -> Option<Block> {
        let mut b = self.parse_block()?;
        if let Some(last) = b.stmts.last_mut() {
            if matches!(&last.kind, StmtKind::Block(inner) if inner.stmts.is_empty()) {
                last.kind = StmtKind::Expr(Expr { kind: ExprKind::Map(Vec::new()), span: last.span });
            }
        }
        Some(b)
    }

    fn parse_lambda(&mut self, span: Span) -> Option<Expr> {
        let doc = self.doc();
        self.advance(); // fn
        self.expect(&TokenKind::LParen)?;
        let params = self.parse_params()?;
        self.expect_close(&TokenKind::RParen)?;
        let ret_type = self.parse_ret_type()?;
        let body = self.parse_block()?;
        Some(Expr { kind: params.function(None, ret_type, body, doc), span })
    }

    /// `(`에서 시작하는 것이 화살표 함수의 매개변수 목록인가: 짝이 맞는 `)` 바로 뒤가 `=>`.
    fn at_arrow_params(&self) -> bool {
        // `(` 다음이 매개변수 모양이 아니면 끝까지 훑지 않는다
        if self.depth == self.no_arrow
            || !matches!(
                self.peek_n(1),
                TokenKind::Ident(_) | TokenKind::RParen | TokenKind::Ellipsis | TokenKind::LBracket | TokenKind::LBrace
            )
        {
            return false;
        }
        let mut open = 0usize;
        for i in self.pos..self.tokens.len() {
            match self.tokens[i].kind {
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => open += 1,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                    open -= 1;
                    if open == 0 {
                        return matches!(self.tokens.get(i + 1).map(|t| &t.kind), Some(TokenKind::FatArrow));
                    }
                }
                _ => {}
            }
        }
        false
    }

    /// `x => 식`, `(a, b) => 식`, `() => { 문장들 }` (Phase 68)
    /// `=>` 뒤의 `{`가 블록일 수 없는 맵인가: `{이름: …`, `{"키": …`, `{1: …`, `{이름, …`, `{이름}`, `{...`.
    fn at_map_literal(&self) -> bool {
        let first = (1..).find(|n| !matches!(self.peek_n(*n), TokenKind::Newline)).unwrap_or(1);
        match self.peek_n(first) {
            TokenKind::Ellipsis => true,
            TokenKind::Ident(_) => {
                matches!(self.peek_n(first + 1), TokenKind::Colon | TokenKind::Comma | TokenKind::RBrace)
            }
            TokenKind::Str(_) | TokenKind::Int(_) => matches!(self.peek_n(first + 1), TokenKind::Colon),
            _ => false,
        }
    }

    #[inline(never)]
    fn parse_arrow(&mut self, span: Span) -> Option<Expr> {
        let params = if self.eat(&TokenKind::LParen) {
            let p = self.parse_params()?;
            self.expect_close(&TokenKind::RParen)?;
            p
        } else {
            let spans = vec![self.peek_span()];
            let name = self.expect_ident()?;
            Params {
                names: vec![name],
                types: vec![None],
                defaults: vec![None],
                docs: vec![None],
                spans,
                ..Params::default()
            }
        };
        self.expect(&TokenKind::FatArrow)?;
        let body = if matches!(self.peek(), TokenKind::LBrace) && !self.at_map_literal() {
            self.parse_block()?
        } else {
            let e = self.parse_expr()?;
            let at = e.span;
            Block { stmts: vec![Stmt { kind: StmtKind::Return(Some(e)), span: at }], span: at }
        };
        Some(Expr { kind: params.function(None, None, body, None), span })
    }

    // =========================================================================
    // match
    // =========================================================================

    /// `match 값 { 패턴 [if 조건] => 식 | { 블록 } | return·break·continue·throw }`
    #[inline(never)]
    fn parse_match(&mut self, span: Span) -> Option<Expr> {
        self.advance(); // match
        let subject = Box::new(self.parse_expr()?);
        if !self.enter_nest() {
            self.exit_nest();
            return None;
        }
        let arms = self.parse_match_arms(span);
        self.exit_nest();
        Some(Expr { kind: ExprKind::Match { subject, arms: arms? }, span })
    }

    fn parse_match_arms(&mut self, span: Span) -> Option<Vec<MatchArm>> {
        self.expect(&TokenKind::LBrace)?;
        self.skip_newlines();
        let mut arms = Vec::new();
        while !matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
            let at = self.peek_span();
            let pattern = self.parse_pattern()?;
            let guard = if self.eat(&TokenKind::If) {
                let saved = std::mem::replace(&mut self.no_arrow, self.depth + 1);
                let g = self.parse_expr();
                self.no_arrow = saved;
                Some(g?)
            } else {
                None
            };
            self.expect(&TokenKind::FatArrow)?;
            let body = self.parse_arm_body()?;
            arms.push(MatchArm { pattern, guard, body, span: at });
            if !self.separator() && !matches!(self.peek(), TokenKind::RBrace) {
                let found = self.peek().to_string();
                self.error_at(self.peek_span(), &format!("match 갈래 끝에 줄바꿈 또는 콤마 기대, '{found}' 발견"));
                self.synchronize();
                return None;
            }
        }
        self.expect(&TokenKind::RBrace)?;
        if arms.is_empty() {
            self.error_at(span, "match에는 갈래가 하나 이상 필요합니다");
            return None;
        }
        Some(arms)
    }

    fn parse_arm_body(&mut self) -> Option<Block> {
        let span = self.peek_span();
        let kind = match self.peek() {
            TokenKind::LBrace if !self.at_map_literal() => return self.parse_block(),
            TokenKind::Return | TokenKind::Break | TokenKind::Continue | TokenKind::Throw => self.parse_leave()?,
            _ => StmtKind::Expr(self.parse_expr()?),
        };
        Some(Block { stmts: vec![Stmt { kind, span }], span })
    }

    fn parse_pattern(&mut self) -> Option<Pattern> {
        if !self.enter_nest() {
            self.exit_nest();
            return None;
        }
        let p = self.parse_pattern_alt();
        self.exit_nest();
        p
    }

    fn parse_pattern_alt(&mut self) -> Option<Pattern> {
        let span = self.peek_span();
        self.eat(&TokenKind::Pipe);
        let mut ps = vec![self.parse_pattern_atom()?];
        loop {
            if matches!(self.peek(), TokenKind::Newline) && matches!(self.peek_n(1), TokenKind::Pipe) {
                self.advance();
            }
            if !self.eat(&TokenKind::Pipe) {
                break;
            }
            ps.push(self.parse_pattern_atom()?);
        }
        if ps.len() == 1 {
            return Some(ps.remove(0));
        }
        if let Some((n, at)) = ps.iter().find_map(|p| p.binds().first().map(|(n, at)| (n.to_string(), *at))) {
            self.error_at(
                at,
                &format!("`|`로 묶은 패턴에는 이름('{n}')을 담을 수 없습니다 — 갈래를 나누거나 `_`를 쓰세요"),
            );
            return None;
        }
        Some(Pattern { kind: PatternKind::Or(ps), span })
    }

    fn parse_pattern_atom(&mut self) -> Option<Pattern> {
        let span = self.peek_span();
        if let Some(l) = self.parse_literal() {
            return Some(Pattern { kind: PatternKind::Lit(l), span });
        }
        let kind = match self.peek().clone() {
            TokenKind::Ident(name) => {
                self.advance();
                let bind = (name != "_").then(|| name.clone());
                if self.eat(&TokenKind::Colon) {
                    PatternKind::Typed(bind, self.parse_type()?)
                } else if Prim::from_name(&name).is_some() {
                    self.error_at(
                        span,
                        &format!("타입으로 가르려면 이름을 붙이세요: `v: {name}` (값이 필요 없으면 `_: {name}`)"),
                    );
                    return None;
                } else {
                    bind.map_or(PatternKind::Wild, PatternKind::Bind)
                }
            }
            TokenKind::LParen => {
                self.advance();
                let p = self.parse_pattern()?;
                self.expect(&TokenKind::RParen)?;
                return Some(p);
            }
            TokenKind::LBracket => {
                self.advance();
                let (mut items, mut rest) = (Vec::new(), None);
                while !matches!(self.peek(), TokenKind::RBracket | TokenKind::Eof) {
                    if self.eat(&TokenKind::Ellipsis) {
                        rest = Some(self.parse_rest_name());
                        self.eat(&TokenKind::Comma);
                        break;
                    }
                    items.push(self.parse_pattern()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                if rest.is_some() && !matches!(self.peek(), TokenKind::RBracket) {
                    self.error_at(self.peek_span(), "`...나머지`는 리스트 패턴의 맨 끝에만 둘 수 있습니다");
                    return None;
                }
                self.expect_close(&TokenKind::RBracket)?;
                PatternKind::List { items, rest }
            }
            TokenKind::LBrace => {
                self.advance();
                self.skip_newlines();
                let (mut entries, mut rest) = (Vec::new(), None);
                while !matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
                    if self.eat(&TokenKind::Ellipsis) {
                        rest = self.parse_rest_name();
                        self.separator();
                        break;
                    }
                    let at = self.peek_span();
                    let key = self.parse_plain_key()?;
                    let p = if self.eat(&TokenKind::Colon) {
                        self.parse_pattern()?
                    } else if let MapKey::Ident(n) = &key {
                        Pattern { kind: PatternKind::Bind(n.clone()), span: at }
                    } else {
                        self.error_at(at, "이 키에 맞춰 볼 패턴이 필요합니다: `{\"키\": 패턴}`");
                        return None;
                    };
                    entries.push((key, p));
                    if !self.separator() {
                        break;
                    }
                }
                self.expect_close(&TokenKind::RBrace)?;
                PatternKind::Map { entries, rest }
            }
            k => {
                self.error_at(
                    span,
                    &format!("패턴 기대, '{k}' 발견 (리터럴, 이름, `_`, `이름: 타입`, `[..]`, `{{..}}`)"),
                );
                self.synchronize();
                return None;
            }
        };
        Some(Pattern { kind, span })
    }

    fn parse_rest_name(&mut self) -> Option<String> {
        match self.peek().clone() {
            TokenKind::Ident(n) => {
                self.advance();
                (n != "_").then_some(n)
            }
            _ => None,
        }
    }

    // =========================================================================
    // 인수 목록
    // =========================================================================

    fn parse_args(&mut self) -> Option<Vec<Expr>> {
        let mut args = Vec::new();
        self.skip_newlines();
        while !matches!(self.peek(), TokenKind::RParen | TokenKind::Eof) {
            let arg = match (self.peek().clone(), self.peek_n(1)) {
                // `이름 = 식`: 이름 있는 인자 (이 자리의 대입식은 괄호로 감싼다)
                (TokenKind::Ident(name), TokenKind::Eq) => {
                    let span = self.peek_span();
                    self.advance();
                    self.advance();
                    Expr { kind: ExprKind::NamedArg { name, value: Box::new(self.parse_expr()?) }, span }
                }
                _ => self.parse_item()?,
            };
            if !matches!(arg.kind, ExprKind::NamedArg { .. })
                && args.iter().any(|a: &Expr| matches!(a.kind, ExprKind::NamedArg { .. }))
            {
                self.error_at(arg.span, "이름 있는 인자 뒤에는 위치 인자를 둘 수 없습니다");
            }
            args.push(arg);
            self.skip_newlines();
            if matches!(self.peek(), TokenKind::Comma) {
                self.advance();
                self.skip_newlines();
            } else {
                break;
            }
        }
        Some(args)
    }

    /// 인자·리스트 원소 하나: 식 또는 `...식`
    fn parse_item(&mut self) -> Option<Expr> {
        let span = self.peek_span();
        if self.eat(&TokenKind::Ellipsis) {
            let e = self.parse_expr()?;
            return Some(Expr { kind: ExprKind::Spread(Box::new(e)), span });
        }
        self.parse_expr()
    }
}

/// 선언 바로 위 주석을 함수 리터럴의 설명으로 붙인다.
fn attach_doc(value: &mut Expr, d: Option<String>) {
    if let ExprKind::Function(f) = &mut value.kind {
        if f.doc.is_none() {
            f.doc = d;
        }
    }
}

// =============================================================================
// Pratt 헬퍼
// =============================================================================

/// 이항 연산자의 (left_bp, right_bp). None 이면 이항 연산자 아님.
fn infix_bp(tok: &TokenKind) -> Option<(u8, u8)> {
    match tok {
        TokenKind::Eq
        | TokenKind::PlusEq
        | TokenKind::MinusEq
        | TokenKind::StarEq
        | TokenKind::SlashEq
        | TokenKind::PercentEq => Some((2, 1)), // 우결합
        TokenKind::Or => Some((3, 4)),
        TokenKind::And => Some((5, 6)),
        TokenKind::EqEq | TokenKind::BangEq => Some((7, 8)),
        TokenKind::Lt | TokenKind::LtEq | TokenKind::Gt | TokenKind::GtEq | TokenKind::In => Some((9, 10)),
        TokenKind::QQ => Some((12, 11)), // 우결합
        TokenKind::Plus | TokenKind::Minus => Some((13, 14)),
        TokenKind::Star | TokenKind::Slash | TokenKind::Percent => Some((15, 16)),
        _ => None,
    }
}

fn token_to_binary_op(tok: &TokenKind) -> BinaryOp {
    match tok {
        TokenKind::Plus => BinaryOp::Add,
        TokenKind::Minus => BinaryOp::Sub,
        TokenKind::Star => BinaryOp::Mul,
        TokenKind::Slash => BinaryOp::Div,
        TokenKind::Percent => BinaryOp::Mod,
        TokenKind::EqEq => BinaryOp::Eq,
        TokenKind::BangEq => BinaryOp::Ne,
        TokenKind::Lt => BinaryOp::Lt,
        TokenKind::LtEq => BinaryOp::Le,
        TokenKind::Gt => BinaryOp::Gt,
        TokenKind::GtEq => BinaryOp::Ge,
        TokenKind::And => BinaryOp::And,
        TokenKind::Or => BinaryOp::Or,
        TokenKind::In => BinaryOp::In,
        TokenKind::QQ => BinaryOp::Coalesce,
        _ => unreachable!("token_to_binary_op: {tok:?}"),
    }
}

/// 복합 대입 토큰 → 연산자 (`+=` → Add ...). 복합 대입이 아니면 None.
fn compound_assign_op(tok: &TokenKind) -> Option<BinaryOp> {
    match tok {
        TokenKind::PlusEq => Some(BinaryOp::Add),
        TokenKind::MinusEq => Some(BinaryOp::Sub),
        TokenKind::StarEq => Some(BinaryOp::Mul),
        TokenKind::SlashEq => Some(BinaryOp::Div),
        TokenKind::PercentEq => Some(BinaryOp::Mod),
        _ => None,
    }
}

fn is_assign_target(expr: &Expr) -> bool {
    matches!(expr.kind, ExprKind::Ident(_) | ExprKind::Index { .. } | ExprKind::Field { .. })
}

// =============================================================================
// 단위 테스트
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;

    fn parse(src: &str) -> Program {
        let mut lex = Lexer::new(src);
        let tokens = lex.tokenize().expect("렉싱 실패");
        Parser::new(tokens).parse().unwrap_or_else(|errs| {
            for e in &errs {
                eprintln!("{e}");
            }
            panic!("파싱 실패: {src:?}");
        })
    }

    fn parse_expr_src(src: &str) -> Expr {
        let prog = parse(src);
        match prog.stmts.into_iter().next().unwrap().kind {
            StmtKind::Expr(e) => e,
            other => panic!("표현식 문장 기대, 발견: {other:?}"),
        }
    }

    #[test]
    fn very_long_expressions_are_an_error_not_a_crash() {
        // bang이 소스를 읽는 스레드의 스택 크기에서 확인한다 (시험 스레드의 스택은 훨씬 작다)
        let t = std::thread::Builder::new().stack_size(crate::stack::SIZE).spawn(long_expressions);
        t.unwrap().join().unwrap();
    }

    fn long_expressions() {
        // 뒤의 단계들이 식을 재귀로 훑으므로 파서가 먼저 막는다
        let error = |src: String| try_parse(&src).unwrap_err().iter().map(|e| e.message.clone()).collect::<Vec<_>>();
        let sum = |n: usize| format!("let x = {}\n", vec!["1"; n].join(" + "));
        assert!(try_parse(&sum(2500)).is_ok());
        assert!(try_parse(&sum(1500).repeat(5)).is_ok()); // 문장마다 새로 센다
        assert!(try_parse(&format!("let xs = [{}]\n", vec!["a + b"; 5000].join(", "))).is_ok());
        for src in [sum(5000), format!("let x = a{}\n", ".f()".repeat(5000)), format!("fn f() {{\n{}}}\n", sum(5000))] {
            let es = error(src);
            assert!(es.len() == 1 && es[0].contains("식이 너무 깁니다"), "{es:?}");
        }
        let es = error(format!("if a {{}}{}\n", " else if b {}".repeat(5000)));
        assert!(es[0].contains("else if가 너무 많습니다"), "{es:?}");
    }

    fn try_parse(src: &str) -> Result<Program, Vec<ParseError>> {
        let toks = Lexer::new(src).tokenize().expect("렉싱 실패");
        Parser::new(toks).parse()
    }

    // 회귀: 파서 에러 복구의 진행 보장 (무한루프 종료성 버그).
    // 떠도는 '}' 가 무한루프 없이 파스 에러로 즉시 종료해야 한다.
    // (이 테스트가 끝까지 도는 것 자체가 무한루프가 없다는 증거)
    #[test]
    fn test_stray_rbrace_terminates_with_error() {
        assert!(try_parse("}\n").is_err(), "떠도는 '}}' 는 파스 에러여야 함");
        assert!(try_parse("let x = 1\n}\nlet y = 2\n").is_err());
        assert!(try_parse("}\nlet x = 1\n").is_err());
    }

    // 회귀: else-if 체인 뒤에 다음 문장이 와도 파스된다.
    // (이전엔 내부 if가 종결 줄바꿈을 소비해 외부가 "줄바꿈 기대" 오류를 냈다.)
    #[test]
    fn test_else_if_chain_then_next_statement() {
        let src = "\
let n = 5
if n < 0 {
    print(\"neg\")
} else if n == 0 {
    print(\"zero\")
} else {
    print(\"pos\")
}
print(\"next\")
";
        let prog = parse(src);
        assert_eq!(prog.stmts.len(), 3, "let, if, print 3개 문");
        // 단일 라인 else-if 도
        assert!(try_parse("if 1<0 {print(1)} else if 1>0 {print(2)} else {print(3)}\nprint(4)\n").is_ok());
    }

    // 회귀: 아주 깊은 괄호/블록 중첩이 스택 오버플로(abort) 대신 파스 에러로 종료.
    #[test]
    fn test_deep_nesting_errors_not_crash() {
        let deep_parens = format!("let x = {}1{}", "(".repeat(5000), ")".repeat(5000));
        assert!(try_parse(&deep_parens).is_err(), "깊은 괄호 → 파스 에러");
        let deep_braces = format!("fn f() {}{}", "{".repeat(5000), "}".repeat(5000));
        assert!(try_parse(&deep_braces).is_err(), "깊은 블록 → 파스 에러");
        // 정상 깊이는 통과
        let ok = format!("let x = {}1{}", "(".repeat(100), ")".repeat(100));
        assert!(try_parse(&ok).is_ok(), "100겹은 정상");
    }

    // 회귀: 함수 인자로 넘기는 다중문 클로저(본문에 let)가 파싱돼야 한다.
    // 괄호 안 '{ }' 블록에서 줄바꿈이 유효해야 함 (렉서 브래킷 스택).
    #[test]
    fn test_multiline_closure_as_call_argument() {
        let prog = parse("register(\"/x\", fn(req) {\n    let d = req\n    return d\n})\n");
        assert_eq!(prog.stmts.len(), 1, "호출식 문 1개");
    }

    // 회귀: 다중라인 맵 리터럴(인자)도 여전히 파싱돼야 한다 (렉서 변경 부작용 없음).
    #[test]
    fn test_multiline_map_literal_as_argument() {
        let prog = parse("f({\n    \"a\": 1,\n    \"b\": 2\n})\n");
        assert_eq!(prog.stmts.len(), 1);
    }

    // -------------------------------------------------------------------------
    // 우선순위 · 결합성
    // -------------------------------------------------------------------------

    #[test]
    fn test_add_mul_precedence() {
        // 1 + 2 * 3  →  1 + (2 * 3)
        let e = parse_expr_src("1 + 2 * 3");
        match &e.kind {
            ExprKind::Binary { op: BinaryOp::Add, left, right } => {
                assert!(matches!(left.kind, ExprKind::Int(1)));
                match &right.kind {
                    ExprKind::Binary { op: BinaryOp::Mul, left: l, right: r } => {
                        assert!(matches!(l.kind, ExprKind::Int(2)));
                        assert!(matches!(r.kind, ExprKind::Int(3)));
                    }
                    _ => panic!("right 는 Mul 이어야 함"),
                }
            }
            _ => panic!("Add 기대"),
        }
    }

    #[test]
    fn test_or_and_precedence() {
        // a || b && c  →  a || (b && c)
        let e = parse_expr_src("a or b and c");
        match &e.kind {
            ExprKind::Binary { op: BinaryOp::Or, right, .. } => {
                assert!(matches!(right.kind, ExprKind::Binary { op: BinaryOp::And, .. }));
            }
            _ => panic!("Or 기대"),
        }
    }

    #[test]
    fn test_assign_right_assoc() {
        // a = b = c  →  a = (b = c)
        let e = parse_expr_src("a = b = c");
        match &e.kind {
            ExprKind::Assign { target, value } => {
                assert!(matches!(target.kind, ExprKind::Ident(ref n) if n == "a"));
                assert!(matches!(value.kind, ExprKind::Assign { .. }));
            }
            _ => panic!("Assign 기대"),
        }
    }

    #[test]
    fn test_unary_neg_field_call() {
        // -x.f()  →  -(x.f())   (후위가 더 강함)
        let e = parse_expr_src("-x.f()");
        match &e.kind {
            ExprKind::Unary { op: UnaryOp::Neg, expr } => match &expr.kind {
                ExprKind::Call { callee, args } => {
                    assert!(args.is_empty());
                    assert!(matches!(callee.kind, ExprKind::Field { .. }));
                }
                _ => panic!("Call 기대"),
            },
            _ => panic!("Neg 기대"),
        }
    }

    // -------------------------------------------------------------------------
    // 함수 · 호출 · 클로저
    // -------------------------------------------------------------------------

    #[test]
    fn test_fn_decl_desugared_to_let() {
        let prog = parse("fn add(a, b) {\n  return a + b\n}");
        match &prog.stmts[0].kind {
            StmtKind::Let { name, value, .. } => {
                assert_eq!(name, "add");
                match &value.kind {
                    ExprKind::Function(f) => {
                        let (n, params) = (f.name.as_deref().unwrap(), &f.params);
                        assert_eq!(n, "add");
                        assert_eq!(params, &["a", "b"]);
                    }
                    _ => panic!("Function 기대"),
                }
            }
            _ => panic!("Let 기대"),
        }
    }

    #[test]
    fn test_anonymous_fn() {
        let e = parse_expr_src("fn(x) { return x }");
        match &e.kind {
            ExprKind::Function(f) if f.name.is_none() => {
                let params = &f.params;
                assert_eq!(params, &["x"]);
            }
            _ => panic!("익명 함수 기대"),
        }
    }

    #[test]
    fn test_closure_assigned() {
        let prog = parse("let add10 = make_adder(10)");
        match &prog.stmts[0].kind {
            StmtKind::Let { name, value, .. } => {
                assert_eq!(name, "add10");
                assert!(matches!(value.kind, ExprKind::Call { .. }));
            }
            _ => panic!("Let 기대"),
        }
    }

    #[test]
    fn test_method_call() {
        // ch.send(v)  →  Call { callee: Field(ch, "send"), args: [v] }
        let e = parse_expr_src("ch.send(v)");
        match &e.kind {
            ExprKind::Call { callee, args } => {
                assert_eq!(args.len(), 1);
                match &callee.kind {
                    ExprKind::Field { name, .. } => assert_eq!(name, "send"),
                    _ => panic!("Field 기대"),
                }
            }
            _ => panic!("Call 기대"),
        }
    }

    // -------------------------------------------------------------------------
    // 리스트 / 맵 / 인덱싱
    // -------------------------------------------------------------------------

    #[test]
    fn test_list_literal() {
        let e = parse_expr_src("[1, 2, 3]");
        match &e.kind {
            ExprKind::List(items) => {
                assert_eq!(items.len(), 3);
                assert!(matches!(items[0].kind, ExprKind::Int(1)));
            }
            _ => panic!("List 기대"),
        }
    }

    #[test]
    fn test_empty_list() {
        let e = parse_expr_src("[]");
        assert!(matches!(e.kind, ExprKind::List(ref v) if v.is_empty()));
    }

    // 맵은 문장 자리에서는 블록으로 파싱되므로, let 우변(표현식 자리)에서 테스트한다.

    #[test]
    fn test_map_literal_string_keys() {
        let prog = parse(r#"let m = {"name": "Alice", "age": 30}"#);
        match &prog.stmts[0].kind {
            StmtKind::Let { value, .. } => match &value.kind {
                ExprKind::Map(entries) => {
                    assert_eq!(entries.len(), 2);
                    assert!(matches!(entries[0].0, MapKey::Str(ref s) if s == "name"));
                }
                _ => panic!("Map 기대"),
            },
            _ => panic!("Let 기대"),
        }
    }

    #[test]
    fn test_map_literal_ident_keys() {
        let prog = parse("let m = { user: name }");
        match &prog.stmts[0].kind {
            StmtKind::Let { value, .. } => match &value.kind {
                ExprKind::Map(entries) => {
                    assert_eq!(entries.len(), 1);
                    assert!(matches!(entries[0].0, MapKey::Ident(ref s) if s == "user"));
                }
                _ => panic!("Map 기대"),
            },
            _ => panic!("Let 기대"),
        }
    }

    #[test]
    fn test_empty_map() {
        let prog = parse("let m = {}");
        match &prog.stmts[0].kind {
            StmtKind::Let { value, .. } => {
                assert!(matches!(value.kind, ExprKind::Map(ref v) if v.is_empty()));
            }
            _ => panic!("Let 기대"),
        }
    }

    #[test]
    fn test_index_expr() {
        let e = parse_expr_src("arr[0]");
        assert!(matches!(e.kind, ExprKind::Index { .. }));
    }

    #[test]
    fn test_nested_index() {
        let e = parse_expr_src("a[b[0]]");
        assert!(matches!(e.kind, ExprKind::Index { .. }));
    }

    // -------------------------------------------------------------------------
    // 제어구문
    // -------------------------------------------------------------------------

    #[test]
    fn test_if_no_else() {
        let prog = parse("if x > 0 {\n  print(x)\n}");
        match &prog.stmts[0].kind {
            StmtKind::If { else_: None, .. } => {}
            _ => panic!("If (else 없음) 기대"),
        }
    }

    #[test]
    fn test_if_else() {
        let prog = parse("if x > 0 {\n  a\n} else {\n  b\n}");
        match &prog.stmts[0].kind {
            StmtKind::If { else_: Some(_), .. } => {}
            _ => panic!("If-else 기대"),
        }
    }

    #[test]
    fn test_else_if_chain() {
        let src = "if a {\n  x\n} else if b {\n  y\n} else {\n  z\n}";
        let prog = parse(src);
        match &prog.stmts[0].kind {
            StmtKind::If { else_: Some(else_block), .. } => match &else_block.stmts[0].kind {
                StmtKind::If { .. } => {}
                _ => panic!("else if 는 If 노드여야 함"),
            },
            _ => panic!("If-else-if 기대"),
        }
    }

    #[test]
    fn test_while_loop() {
        let prog = parse("while i < 10 {\n  i = i + 1\n}");
        assert!(matches!(prog.stmts[0].kind, StmtKind::While { .. }));
    }

    #[test]
    fn test_for_in_loop() {
        let prog = parse("for item in list {\n  print(item)\n}");
        match &prog.stmts[0].kind {
            StmtKind::For { vars, .. } => assert_eq!(vars, &vec!["item".to_string()]),
            _ => panic!("For 기대"),
        }
    }

    #[test]
    fn test_return_with_value() {
        let prog = parse("fn f() {\n  return 42\n}");
        match &prog.stmts[0].kind {
            StmtKind::Let { value, .. } => match &value.kind {
                ExprKind::Function(f) => match &f.body.stmts[0].kind {
                    StmtKind::Return(Some(e)) => {
                        assert!(matches!(e.kind, ExprKind::Int(42)));
                    }
                    _ => panic!("Return(Some) 기대"),
                },
                _ => panic!("Function 기대"),
            },
            _ => panic!("Let 기대"),
        }
    }

    #[test]
    fn test_return_nil() {
        let prog = parse("fn f() {\n  return\n}");
        match &prog.stmts[0].kind {
            StmtKind::Let { value, .. } => match &value.kind {
                ExprKind::Function(f) => {
                    let body = &f.body;
                    assert!(matches!(body.stmts[0].kind, StmtKind::Return(None)));
                }
                _ => panic!(),
            },
            _ => panic!(),
        }
    }

    #[test]
    fn test_break_continue() {
        let prog = parse("while true {\n  break\n  continue\n}");
        match &prog.stmts[0].kind {
            StmtKind::While { body, .. } => {
                assert!(matches!(body.stmts[0].kind, StmtKind::Break));
                assert!(matches!(body.stmts[1].kind, StmtKind::Continue));
            }
            _ => panic!("While 기대"),
        }
    }

    // -------------------------------------------------------------------------
    // 동시성
    // -------------------------------------------------------------------------

    #[test]
    fn test_spawn_call() {
        // spawn f(x)  →  Spawn(Call(f, [x]))
        let e = parse_expr_src("spawn f(x)");
        match &e.kind {
            ExprKind::Spawn(inner) => {
                assert!(matches!(inner.kind, ExprKind::Call { .. }));
            }
            _ => panic!("Spawn 기대"),
        }
    }

    #[test]
    fn test_spawn_paren() {
        // spawn (a + b)  →  Spawn(Binary(+, a, b))
        let e = parse_expr_src("spawn (a + b)");
        match &e.kind {
            ExprKind::Spawn(inner) => {
                assert!(matches!(inner.kind, ExprKind::Binary { op: BinaryOp::Add, .. }));
            }
            _ => panic!("Spawn 기대"),
        }
    }

    #[test]
    fn test_spawn_binds_to_call_not_add() {
        // spawn f(x) + 1  →  (spawn f(x)) + 1
        let e = parse_expr_src("spawn f(x) + 1");
        match &e.kind {
            ExprKind::Binary { op: BinaryOp::Add, left, .. } => {
                assert!(matches!(left.kind, ExprKind::Spawn(_)));
            }
            _ => panic!("Add(Spawn, 1) 기대"),
        }
    }

    #[test]
    fn test_parallel_block() {
        let prog = parse("parallel {\n  spawn work()\n}");
        assert!(matches!(prog.stmts[0].kind, StmtKind::Parallel(_)));
    }

    // -------------------------------------------------------------------------
    // 맥락별 중괄호 모호성
    // -------------------------------------------------------------------------

    #[test]
    fn test_brace_as_map_in_expr() {
        // 표현식 자리(let 우변)의 { → 맵 리터럴
        let prog = parse(r#"let m = {"key": 1}"#);
        match &prog.stmts[0].kind {
            StmtKind::Let { value, .. } => {
                assert!(matches!(value.kind, ExprKind::Map(_)));
            }
            _ => panic!("Let 기대"),
        }
    }

    #[test]
    fn test_brace_as_block_in_stmt() {
        // 문장 자리의 { → 블록
        let prog = parse("{\n  let x = 1\n}");
        assert!(matches!(prog.stmts[0].kind, StmtKind::Block(_)));
    }

    // -------------------------------------------------------------------------
    // 에러 복구
    // -------------------------------------------------------------------------

    #[test]
    fn test_invalid_assign_target_reports_error() {
        let mut lex = Lexer::new("1 + 2 = 3");
        let tokens = lex.tokenize().unwrap();
        let parser = Parser::new(tokens);
        let result = parser.parse();
        // 에러가 보고되어야 함
        assert!(result.is_err());
    }

    #[test]
    fn test_multiple_errors_recovered() {
        // 첫 번째 줄 에러 후 두 번째 줄을 복구해서 계속 파싱
        let src = "let = 1\nlet y = 2\n";
        let mut lex = Lexer::new(src);
        let tokens = lex.tokenize().unwrap();
        let result = Parser::new(tokens).parse();
        // 에러가 보고되어야 함
        assert!(result.is_err());
    }

    #[test]
    fn test_unterminated_paren_error() {
        let mut lex = Lexer::new("f(1, 2");
        let tokens = lex.tokenize().unwrap();
        let result = Parser::new(tokens).parse();
        assert!(result.is_err());
    }
}
