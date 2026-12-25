//! 언어 서버 (Phase 74): `bang lsp` — 편집기에 오류 표시·자동 완성·정의로 이동·이름 바꾸기를 준다.
//!
//! Language Server Protocol을 stdio로 말한다. 이름이 가리키는 것과 타입은 `bang check`와 같은 검사기(typeck.rs)가
//! 알려 준다. 고치는 중이라 틀린 문장이 있어도 나머지 문장은 읽는다(`Parser::parse_lossy`).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::ast::{Program, StmtKind};
use crate::check::Source;
use crate::diagnostics::{Diagnostic, Severity};
use crate::docs;
use crate::lexer::token::{Span, Token, TokenKind};
use crate::omap::OrderedMap;
use crate::stdlib::encoding::{percent, unpercent};
use crate::stdlib::json;
use crate::typeck::{self, Index, Known, Modules, Probe, Role, Sig, Use, Var, PROBE};
use crate::types::Type;
use crate::value::VmValue;

// ── JSON ──

fn obj<const N: usize>(fields: [(&str, VmValue); N]) -> VmValue {
    let mut m = OrderedMap::new();
    for (k, v) in fields {
        m.insert(k, v);
    }
    VmValue::map(m)
}

fn list(items: impl IntoIterator<Item = VmValue>) -> VmValue {
    VmValue::list(items.into_iter().collect())
}

fn text(s: impl AsRef<str>) -> VmValue {
    VmValue::str(s.as_ref())
}

fn int(n: usize) -> VmValue {
    VmValue::Int(n as i64)
}

/// v.a.b.c (없으면 nil)
fn at<'a>(v: &'a VmValue, path: &str) -> &'a VmValue {
    path.split('.').fold(v, |v, k| match v {
        VmValue::Map(m) => m.get(k).unwrap_or(&VmValue::Nil),
        _ => &VmValue::Nil,
    })
}

fn str_at<'a>(v: &'a VmValue, path: &str) -> &'a str {
    match at(v, path) {
        VmValue::Str(s) => s.as_str(),
        _ => "",
    }
}

fn num_at(v: &VmValue, path: &str) -> usize {
    match at(v, path) {
        VmValue::Int(n) => usize::try_from(*n).unwrap_or(0),
        _ => 0,
    }
}

// ── 위치: LSP는 0부터 세는 줄과 UTF-16 단위, bang은 1부터 세는 줄과 글자 ──

fn to_span(source: &str, pos: &VmValue) -> Span {
    let (line, want) = (num_at(pos, "line"), num_at(pos, "character"));
    let mut units = 0;
    let before = source.split('\n').nth(line).unwrap_or("").chars().take_while(|c| {
        units += c.len_utf16();
        units <= want
    });
    Span::new(line + 1, before.count() + 1)
}

fn to_pos(source: &str, s: Span) -> VmValue {
    let line = s.line.max(1) - 1;
    let before = source.split('\n').nth(line).unwrap_or("").chars().take(s.col.max(1) - 1);
    obj([("line", int(line)), ("character", int(before.map(char::len_utf16).sum()))])
}

fn range(source: &str, from: Span, chars: usize) -> VmValue {
    let to = Span::new(from.line, from.col + chars);
    obj([("start", to_pos(source, from)), ("end", to_pos(source, to))])
}

fn whole(source: &str) -> VmValue {
    let last = source.split('\n').count();
    obj([("start", to_pos(source, Span::new(1, 1))), ("end", to_pos(source, Span::new(last, usize::MAX / 2)))])
}

fn key(s: Span) -> (usize, usize) {
    (s.line, s.col)
}

// ── 파일 ──

fn uri_path(uri: &str) -> PathBuf {
    let p = unpercent(uri.strip_prefix("file://").unwrap_or(uri), false).unwrap_or_else(|_| uri.to_string());
    // file:///C:/a → C:/a
    let drive = p.len() > 2 && p.starts_with('/') && p.as_bytes()[2] == b':';
    let path = PathBuf::from(if drive { &p[1..] } else { &p });
    path.canonicalize().unwrap_or(path)
}

fn path_uri(path: &str) -> String {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path).replace('\\', "/");
    let mut out = String::from(if path.starts_with('/') { "file://" } else { "file:///" });
    for (i, part) in path.split('/').enumerate() {
        if i > 0 {
            out.push('/');
        }
        // 드라이브 문자(C:)의 `:`은 부호화하지 않는다 — 편집기가 같은 파일로 알아보게
        if i == 0 && part.len() == 2 && part.ends_with(':') {
            out.push_str(part);
        } else {
            percent(part, &mut out);
        }
    }
    out
}

/// 한 소스를 읽은 것.
struct View {
    tokens: Vec<Token>,
    prog: Program,
    index: Index,
}

impl View {
    fn new(source: &str, path: &Path, modules: &Modules) -> View {
        let tokens = crate::lexer::Lexer::new(source).tokenize().unwrap_or_default();
        if tokens.is_empty() {
            return View { tokens, prog: Program { stmts: Vec::new() }, index: Index::default() };
        }
        let (prog, _) = crate::parser::Parser::new(tokens.clone()).parse_lossy();
        let index = typeck::index(&prog, tokens.clone(), path.to_str(), modules);
        View { tokens, prog, index }
    }

    /// 커서에 있는 이름. 같은 자리에 둘이면(`{name}`) 이 파일의 변수를 고른다.
    fn at(&self, s: Span) -> Option<&Use> {
        let here = |u: &&Use| u.at.line == s.line && u.at.col <= s.col && s.col <= u.at.col + u.name.chars().count();
        let rank = |u: &&Use| match &u.def {
            Some((None, _)) => 0,
            Some(_) => 1,
            None => 2,
        };
        self.index.uses.iter().filter(here).min_by_key(rank)
    }
}

struct Doc {
    uri: String,
    path: PathBuf,
    source: String,
    version: VmValue,
    /// 바뀐 뒤 아직 검사하지 않았다
    stale: bool,
    view: Option<Rc<View>>,
}

struct Server {
    docs: Vec<Doc>,
    modules: Modules,
    root: Option<PathBuf>,
    out: std::io::Stdout,
    stopping: bool,
}

/// stdio로 섬긴다. 돌려주는 값은 종료 코드.
pub fn serve() -> i32 {
    let mut input = BufReader::new(std::io::stdin());
    let mut s =
        Server { docs: Vec::new(), modules: Modules::default(), root: None, out: std::io::stdout(), stopping: false };
    loop {
        // 밀린 메시지가 없을 때만 검사한다 — 빠르게 치는 동안 글자마다 검사하지 않게
        if input.buffer().is_empty() {
            s.check_stale();
        }
        let Some(msg) = read_message(&mut input) else { return i32::from(!s.stopping) };
        let method = str_at(&msg, "method").to_string();
        if method == "exit" {
            return i32::from(!s.stopping);
        }
        let id = at(&msg, "id").clone();
        // 분석기의 결함 하나 때문에 편집기 기능 전체가 죽지 않게 한다
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.handle(&method, at(&msg, "params"))));
        if matches!(id, VmValue::Nil) {
            continue;
        }
        let reply = match result {
            Ok(Ok(v)) => ("result", v),
            Ok(Err((code, m))) => ("error", obj([("code", VmValue::Int(code)), ("message", text(m))])),
            Err(_) => ("error", obj([("code", VmValue::Int(-32603)), ("message", text("bang lsp 내부 오류"))])),
        };
        s.send(obj([("jsonrpc", text("2.0")), ("id", id), reply]));
    }
}

pub fn parse_json(s: &str) -> Option<VmValue> {
    json::json_parse(s, Span::new(0, 0)).ok()
}

fn read_message(input: &mut impl BufRead) -> Option<VmValue> {
    loop {
        let mut len = 0;
        loop {
            let mut line = String::new();
            if input.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let line = line.trim();
            if line.is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                if k.eq_ignore_ascii_case("content-length") {
                    len = v.trim().parse().ok()?;
                }
            }
        }
        let mut body = vec![0; len];
        input.read_exact(&mut body).ok()?;
        if let Some(v) = parse_json(&String::from_utf8_lossy(&body)) {
            return Some(v);
        }
    }
}

/// 오류 번호와 까닭.
type Refused = (i64, String);
type Reply = Result<VmValue, Refused>;

/// 이름 하나를 고칠 자리: (파일, 자리, `{name}` 꼴인가, 그 자리에서 이 이름이 키 쪽인가)
struct Place {
    path: PathBuf,
    at: Span,
    short: bool,
    as_key: bool,
}

impl Server {
    fn send(&mut self, v: VmValue) {
        let mut body = String::new();
        if json::json_stringify(&v, &mut body, Span::new(0, 0)).is_ok() {
            let _ = write!(self.out, "Content-Length: {}\r\n\r\n{body}", body.len());
            let _ = self.out.flush();
        }
    }

    fn handle(&mut self, method: &str, p: &VmValue) -> Reply {
        let uri = str_at(p, "textDocument.uri");
        match method {
            "initialize" => Ok(self.initialize(p)),
            "shutdown" => {
                self.stopping = true;
                Ok(VmValue::Nil)
            }
            "textDocument/didOpen" => {
                let (source, version) = (str_at(p, "textDocument.text"), at(p, "textDocument.version"));
                self.docs.retain(|d| d.uri != uri);
                self.set(uri, source.to_string(), version.clone());
                Ok(VmValue::Nil)
            }
            "textDocument/didChange" => {
                if let VmValue::List(changes) = at(p, "contentChanges") {
                    if let Some(c) = changes.last() {
                        self.set(uri, str_at(c, "text").to_string(), at(p, "textDocument.version").clone());
                    }
                }
                Ok(VmValue::Nil)
            }
            // 다른 파일이 이 파일을 import했을 수 있다
            "textDocument/didSave" | "workspace/didChangeWatchedFiles" => {
                self.modules.forget();
                self.docs.iter_mut().for_each(|d| {
                    d.stale = true;
                    d.view = None;
                });
                Ok(VmValue::Nil)
            }
            "textDocument/didClose" => {
                self.docs.retain(|d| d.uri != uri);
                self.modules.unsaved.remove(&uri_path(uri));
                self.modules.forget();
                self.publish(uri, &VmValue::Nil, list([]));
                Ok(VmValue::Nil)
            }
            "textDocument/hover" => Ok(self.hover(uri, p).unwrap_or(VmValue::Nil)),
            "textDocument/completion" => Ok(self.completion(uri, p).unwrap_or(VmValue::Nil)),
            "textDocument/signatureHelp" => Ok(self.signature(uri, p).unwrap_or(VmValue::Nil)),
            "textDocument/definition" => Ok(self.definition(uri, p).unwrap_or(VmValue::Nil)),
            "textDocument/references" => Ok(self.references(uri, p).unwrap_or(VmValue::Nil)),
            "textDocument/documentHighlight" => Ok(self.highlight(uri, p).unwrap_or(VmValue::Nil)),
            "textDocument/documentSymbol" => Ok(self.symbols(uri).unwrap_or(VmValue::Nil)),
            "textDocument/prepareRename" => self.prepare_rename(uri, p),
            "textDocument/rename" => self.rename(uri, p),
            "textDocument/codeAction" => Ok(self.fixes(uri, p)),
            "textDocument/formatting" => {
                let Some(d) = self.docs.iter().find(|d| d.uri == uri) else { return Ok(VmValue::Nil) };
                Ok(match crate::fmt::format_source(&d.source) {
                    Ok(new) if new != d.source => list([obj([("range", whole(&d.source)), ("newText", text(new))])]),
                    _ => list([]),
                })
            }
            m if m.starts_with("$/") || m == "initialized" => Ok(VmValue::Nil),
            m => Err((-32601, format!("지원하지 않음: {m}"))),
        }
    }

    fn initialize(&mut self, p: &VmValue) -> VmValue {
        let folder = match at(p, "workspaceFolders") {
            VmValue::List(l) => l.first().map(|f| str_at(f, "uri")).unwrap_or(""),
            _ => str_at(p, "rootUri"),
        };
        self.root = Some(folder).filter(|f| !f.is_empty()).map(uri_path);
        let yes = VmValue::Bool(true);
        let triggers = |s: &str| list(s.chars().map(|c| text(c.to_string())));
        let caps = obj([
            ("textDocumentSync", obj([("openClose", yes.clone()), ("change", int(1)), ("save", yes.clone())])),
            ("hoverProvider", yes.clone()),
            ("completionProvider", obj([("triggerCharacters", triggers(".\"/"))])),
            ("signatureHelpProvider", obj([("triggerCharacters", triggers("(,"))])),
            ("definitionProvider", yes.clone()),
            ("referencesProvider", yes.clone()),
            ("documentHighlightProvider", yes.clone()),
            ("documentSymbolProvider", yes.clone()),
            ("documentFormattingProvider", yes.clone()),
            ("codeActionProvider", yes.clone()),
            ("renameProvider", obj([("prepareProvider", yes)])),
        ]);
        let info = obj([("name", text("bang")), ("version", text(env!("CARGO_PKG_VERSION")))]);
        obj([("capabilities", caps), ("serverInfo", info)])
    }

    // ── 문서 ──

    fn set(&mut self, uri: &str, source: String, version: VmValue) {
        let path = uri_path(uri);
        self.modules.unsaved.insert(path.clone(), source.clone());
        self.modules.forget();
        // 이 파일을 import한 파일의 이름 풀이도 낡았다 (오류 표시는 저장할 때 새로 한다)
        self.docs.iter_mut().for_each(|d| d.view = None);
        let new = Doc { uri: uri.into(), path, source, version, stale: true, view: None };
        match self.docs.iter_mut().find(|d| d.uri == uri) {
            Some(d) => *d = new,
            None => self.docs.push(new),
        }
    }

    fn check_stale(&mut self) {
        while let Some(i) = self.docs.iter().position(|d| d.stale) {
            self.docs[i].stale = false;
            let d = &self.docs[i];
            let (modules, file) = (&self.modules, d.path.to_str());
            let run = || Source { text: &d.source, file }.check(modules).0;
            let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_default();
            let shown = list(found.iter().map(|x| diagnostic(x, &d.source)));
            let (uri, version) = (d.uri.clone(), d.version.clone());
            self.publish(&uri, &version, shown);
        }
    }

    fn publish(&mut self, uri: &str, version: &VmValue, found: VmValue) {
        let mut p = OrderedMap::new();
        p.insert("uri", text(uri));
        if !matches!(version, VmValue::Nil) {
            p.insert("version", version.clone());
        }
        p.insert("diagnostics", found);
        let method = text("textDocument/publishDiagnostics");
        self.send(obj([("jsonrpc", text("2.0")), ("method", method), ("params", VmValue::map(p))]));
    }

    fn view(&mut self, uri: &str) -> Option<(Rc<View>, String, PathBuf)> {
        let modules = &self.modules;
        let d = self.docs.iter_mut().find(|d| d.uri == uri)?;
        let v = d.view.get_or_insert_with(|| Rc::new(View::new(&d.source, &d.path, modules))).clone();
        Some((v, d.source.clone(), d.path.clone()))
    }

    /// 커서에 있는 이름.
    fn target(&mut self, uri: &str, p: &VmValue) -> Option<(Rc<View>, Use, String, PathBuf)> {
        let (v, source, path) = self.view(uri)?;
        let u = v.at(to_span(&source, at(p, "position")))?.clone();
        Some((v, u, source, path))
    }

    /// 정의된 파일의 경로와 소스. 표준 모듈은 열어 볼 수 있게 임시 폴더에 꺼내 둔다.
    fn file(&self, path: &str) -> Option<(PathBuf, String)> {
        if path.starts_with("std/") {
            let source = crate::module::source_of(path);
            let out = std::env::temp_dir().join(format!("bang-{}/{path}.bang", env!("CARGO_PKG_VERSION")));
            if std::fs::read_to_string(&out).ok().as_ref() != Some(&source) {
                std::fs::create_dir_all(out.parent()?).ok()?;
                std::fs::write(&out, &source).ok()?;
            }
            return Some((out, source));
        }
        let p = PathBuf::from(path);
        let open = self.modules.unsaved.get(&p).cloned();
        let source = open.or_else(|| std::fs::read_to_string(&p).ok())?;
        Some((p, source))
    }

    /// 파일의 주소. 열려 있는 문서는 편집기가 쓰는 주소 그대로 (링크를 거친 경로로 연 파일이 둘로 보이지 않게)
    fn uri_of(&self, path: &Path) -> String {
        let open = self.docs.iter().find(|d| d.path == path);
        open.map_or_else(|| path_uri(&path.to_string_lossy()), |d| d.uri.clone())
    }

    fn location(&self, path: &Path, at: Span, chars: usize) -> Option<VmValue> {
        let (real, source) = self.file(path.to_str()?)?;
        Some(obj([("uri", text(self.uri_of(&real))), ("range", range(&source, at, chars))]))
    }

    // ── 보기 ──

    fn hover(&mut self, uri: &str, p: &VmValue) -> Option<VmValue> {
        let (_, u, source, _) = self.target(uri, p)?;
        let builtin =
            docs::builtin(&u.name).filter(|_| u.def.is_none() && matches!(u.ty, Type::Prim(crate::ast::Prim::Fn)));
        let (head, body) = match builtin {
            Some((head, sig, _)) => (format!("fn {head}"), docs::fn_text(&sig)),
            None => {
                let (head, body) = docs::var_text(&u.name, &as_var(&u));
                let at_def = |(file, at): &(Option<String>, Span)| {
                    let other = file.as_deref().map(crate::module::source_of);
                    docs::let_text(other.as_deref().unwrap_or(&source), &Var { at: *at, ..as_var(&u) })
                };
                (head, if body.is_empty() { u.def.as_ref().map(at_def).unwrap_or_default() } else { body })
            }
        };
        let value = format!("```bang\n{head}\n```\n{body}");
        let contents = obj([("kind", text("markdown")), ("value", text(value.trim_end()))]);
        Some(obj([("contents", contents), ("range", range(&source, u.at, u.name.chars().count()))]))
    }

    fn definition(&mut self, uri: &str, p: &VmValue) -> Option<VmValue> {
        let (_, u, _, path) = self.target(uri, p)?;
        // 모듈을 담은 변수의 정의에서 다시 이동하면 그 모듈로
        if let (Some(Known::Module(m)), true) = (&u.known, u.def == Some((None, u.at))) {
            return self.location(Path::new(&m.path), Span::new(1, 1), 0);
        }
        let (file, span) = u.def?;
        self.location(file.map_or(path, PathBuf::from).as_path(), span, u.name.chars().count())
    }

    fn symbols(&mut self, uri: &str) -> Option<VmValue> {
        let (v, source, _) = self.view(uri)?;
        let defs: Vec<&Use> = v.index.uses.iter().filter(|u| u.def == Some((None, u.at))).collect();
        let mut out = Vec::new();
        for (i, s) in v.prog.stmts.iter().enumerate() {
            let (names, kind) = match &s.kind {
                StmtKind::Let { name, value, .. } => {
                    let is_fn = matches!(value.kind, crate::ast::ExprKind::Function(_));
                    (vec![name], if is_fn { 12 } else { 13 })
                }
                StmtKind::LetUnpack { names, rest, .. } => (names.iter().map(|n| &n.name).chain(rest).collect(), 13),
                StmtKind::LetFields { fields, rest, .. } => (fields.iter().map(|p| &p.name).chain(rest).collect(), 13),
                StmtKind::TypeDecl { name, .. } => (vec![name], 23),
                _ => continue,
            };
            // 다음 문장 앞의 마지막 토큰까지
            let next = v.prog.stmts.get(i + 1).map_or((usize::MAX, 0), |n| key(n.span));
            let end = v.tokens.partition_point(|t| key(t.span) < next);
            let last = v.tokens[..end].iter().rev().find(|t| !matches!(t.kind, TokenKind::Newline | TokenKind::Eof));
            let to = last.map_or(s.span, |t| Span::new(t.span.line, t.span.col + 1));
            for n in names {
                let Some(d) = defs.iter().find(|u| u.name == *n && key(u.at) >= key(s.span)) else { continue };
                let selected = range(&source, d.at, n.chars().count());
                let end = if key(to) > (d.at.line, d.at.col + n.chars().count()) {
                    to_pos(&source, to)
                } else {
                    at(&selected, "end").clone()
                };
                let full = obj([("start", to_pos(&source, s.span)), ("end", end)]);
                out.push(obj([
                    ("name", text(n)),
                    ("detail", text(docs::var_text(n, &as_var(d)).0)),
                    ("kind", int(kind)),
                    ("range", full),
                    ("selectionRange", selected),
                ]));
            }
        }
        Some(list(out))
    }

    // ── 쓰인 곳 ──

    /// 이 정의를 쓴 곳 모두 (작업 폴더의 .bang 파일 전체에서).
    fn places(&mut self, def: &(PathBuf, Span)) -> Vec<Place> {
        let root = self.root.clone().or_else(|| def.0.parent().map(Path::to_path_buf));
        let mut files: Vec<PathBuf> = root
            .and_then(|r| crate::check::bang_files(&[r.to_string_lossy().into_owned()], false).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.canonicalize().unwrap_or(p))
            .collect();
        files.extend(self.docs.iter().map(|d| d.path.clone()));
        files.push(def.0.clone());
        files.sort();
        files.dedup();
        let mut out = Vec::new();
        for path in files {
            let Some((_, source)) = path.to_str().and_then(|p| self.file(p)) else { continue };
            let v = View::new(&source, &path, &self.modules);
            let is = |u: &Use| match &u.def {
                Some((None, at)) => path == def.0 && *at == def.1,
                Some((Some(f), at)) => Path::new(f) == def.0 && *at == def.1,
                None => false,
            };
            let mut seen = Vec::new();
            for u in v.index.uses.iter().filter(|u| is(u)) {
                if !seen.contains(&u.at) {
                    seen.push(u.at);
                    let short = v.index.short.contains(&u.at);
                    // `let {f} = import(..)`에서 모듈 쪽 f를 바꾸는 중이면 이 자리는 키다
                    let own = v.index.uses.iter().any(|o| o.at == u.at && o.def == Some((None, u.at)));
                    let as_key = own && u.def != Some((None, u.at));
                    out.push(Place { path: path.clone(), at: u.at, short, as_key });
                }
            }
        }
        out
    }

    fn references(&mut self, uri: &str, p: &VmValue) -> Option<VmValue> {
        let (_, u, _, path) = self.target(uri, p)?;
        let (file, span) = u.def?;
        let def = (file.map_or(path, PathBuf::from), span);
        let with_def = !matches!(at(p, "context.includeDeclaration"), VmValue::Bool(false));
        let found = self.places(&def);
        let found = found.iter().filter(|x| with_def || (&x.path, x.at) != (&def.0, def.1));
        Some(list(found.filter_map(|x| self.location(&x.path, x.at, u.name.chars().count())).collect::<Vec<_>>()))
    }

    fn highlight(&mut self, uri: &str, p: &VmValue) -> Option<VmValue> {
        let (v, u, source, _) = self.target(uri, p)?;
        let def = u.def.as_ref()?;
        let same = v.index.uses.iter().filter(|x| x.def.as_ref() == Some(def));
        Some(list(same.map(|x| obj([("range", range(&source, x.at, x.name.chars().count()))]))))
    }

    /// 이름을 바꿀 수 있는 것이면 그 정의.
    fn renamable(&mut self, uri: &str, p: &VmValue) -> Result<(Use, String, (PathBuf, Span)), Refused> {
        let no = |m: &str| (-32803, m.to_string());
        let (_, u, source, path) = self.target(uri, p).ok_or_else(|| no("바꿀 수 있는 이름이 아닙니다"))?;
        let Some((file, span)) = u.def.clone() else {
            return Err(no("내장 함수와 맵의 필드는 이름을 바꿀 수 없습니다"));
        };
        let file = file.map_or(path, PathBuf::from);
        if file.starts_with("std") || file.components().any(|c| c.as_os_str() == "bang_modules") {
            return Err(no("이 프로젝트의 코드가 아니라서 이름을 바꿀 수 없습니다"));
        }
        Ok((u, source, (file, span)))
    }

    fn prepare_rename(&mut self, uri: &str, p: &VmValue) -> Reply {
        let (u, source, _) = self.renamable(uri, p)?;
        Ok(obj([("range", range(&source, u.at, u.name.chars().count())), ("placeholder", text(&u.name))]))
    }

    fn rename(&mut self, uri: &str, p: &VmValue) -> Reply {
        let new = str_at(p, "newName").to_string();
        let tokens = crate::lexer::Lexer::new(&new).tokenize().unwrap_or_default();
        if !matches!(tokens.first().map(|t| &t.kind), Some(TokenKind::Ident(n)) if *n == new) {
            return Err((-32602, format!("'{new}'은(는) 이름으로 쓸 수 없습니다")));
        }
        let (u, _, def) = self.renamable(uri, p)?;
        let mut files: HashMap<PathBuf, Vec<VmValue>> = HashMap::new();
        for x in self.places(&def) {
            let Some((_, source)) = x.path.to_str().and_then(|p| self.file(p)) else { continue };
            let new = match (x.short, x.as_key) {
                (true, true) => format!("{new}: {}", u.name),
                (true, false) => format!("{}: {new}", u.name),
                _ => new.clone(),
            };
            let edit = obj([("range", range(&source, x.at, u.name.chars().count())), ("newText", text(new))]);
            files.entry(x.path).or_default().push(edit);
        }
        let mut changes = OrderedMap::new();
        for (path, edits) in files {
            changes.insert(self.uri_of(&path).as_str(), list(edits));
        }
        Ok(obj([("changes", VmValue::map(changes))]))
    }

    /// "'x'을(를) 쓰려던 것 아닌가요?"라고 알려 준 오류를 그 이름으로 고치는 동작.
    fn fixes(&mut self, uri: &str, p: &VmValue) -> VmValue {
        let VmValue::List(found) = at(p, "context.diagnostics") else { return list([]) };
        let fix = |d: &VmValue| {
            let (head, _) = str_at(d, "message").split_once("'을(를) 쓰려던 것 아닌가요?")?;
            let name = head.rsplit_once('\'')?.1;
            let edit = obj([("range", at(d, "range").clone()), ("newText", text(name))]);
            let mut changes = OrderedMap::new();
            changes.insert(uri, list([edit]));
            Some(obj([
                ("title", text(format!("'{name}'(으)로 고치기"))),
                ("kind", text("quickfix")),
                ("isPreferred", VmValue::Bool(true)),
                ("diagnostics", list([d.clone()])),
                ("edit", obj([("changes", VmValue::map(changes))])),
            ]))
        };
        list(found.iter().filter_map(fix))
    }

    // ── 쓰는 중 ──

    /// 커서 앞의 `a.b.c` 사슬을 커서 자리 이름으로 바꾼 소스를 읽는다.
    fn probe(&self, source: &str, path: &Path, cursor: Span) -> Option<Probe> {
        let mut lines: Vec<String> = source.split('\n').map(String::from).collect();
        let line = lines.get(cursor.line - 1)?.clone();
        let chars: Vec<char> = line.chars().collect();
        let word = |c: &char| c.is_alphanumeric() || *c == '_';
        let cut = (cursor.col - 1).min(chars.len());
        let start = cut - chars[..cut].iter().rev().take_while(|c| word(c)).count();
        let end = cut + chars[cut..].iter().take_while(|c| word(c)).count();
        let of = |r: &[char]| r.iter().collect::<String>();
        lines[cursor.line - 1] = format!("{}{PROBE}{}", of(&chars[..start]), of(&chars[end..]));
        let found = View::new(&lines.join("\n"), path, &self.modules).index.probe;
        // 이 줄이 아직 문장이 되지 못하면 사슬만 남겨 본다
        found.or_else(|| {
            let chain = chars[..start].iter().rev().take_while(|c| word(c) || **c == '.').count();
            lines[cursor.line - 1] = format!("{}{PROBE}", of(&chars[start - chain..start]));
            View::new(&lines.join("\n"), path, &self.modules).index.probe
        })
    }

    fn completion(&mut self, uri: &str, p: &VmValue) -> Option<VmValue> {
        let d = self.docs.iter().find(|d| d.uri == uri)?;
        let cursor = to_span(&d.source, at(p, "position"));
        let line = d.source.split('\n').nth(cursor.line - 1).unwrap_or("");
        let before: String = line.chars().take(cursor.col - 1).collect();
        if let Some((_, typed)) = before.rsplit_once("import(\"").filter(|(_, t)| !t.contains('"')) {
            return Some(list(importable(d.path.parent()?, &d.path, typed)));
        }
        // 문자열·주석 안에서는 권하지 않는다
        let quotes = before.replace("\\\"", "").matches('"').count();
        if (quotes % 2 == 1 && !before.contains("f\"")) || before.trim_start().starts_with("//") {
            return None;
        }
        let mut out = Vec::new();
        match self.probe(&d.source, &d.path, cursor)? {
            Probe::Names(vars) => names(&vars, &mut out),
            Probe::Args(sig, vars) => {
                for q in &sig.params {
                    let detail = if q.declared { q.ty.to_string() } else { String::new() };
                    let label = format!("{} =", q.name);
                    let mut i = item(&label, 5, &detail, q.doc.as_deref().unwrap_or(""), "0");
                    if let VmValue::Map(m) = &mut i {
                        std::sync::Arc::make_mut(m).insert("insertText", text(format!("{} = ", q.name)));
                    }
                    out.push(i);
                }
                names(&vars, &mut out);
            }
            Probe::Types(ts) => out.extend(ts.iter().map(|t| item(t, 22, "", "", "1"))),
            Probe::Member(t, known) => members(&t, known, &mut out),
        }
        Some(list(out))
    }

    fn signature(&mut self, uri: &str, p: &VmValue) -> Option<VmValue> {
        let (v, source, path) = self.view(uri)?;
        let cursor = to_span(&source, at(p, "position"));
        // 커서 앞에서 닫히지 않은 `(`를 찾고, 그 뒤의 콤마를 센다
        let before = &v.tokens[..v.tokens.partition_point(|t| key(t.span) < key(cursor))];
        let (mut depth, mut commas, mut open) = (0, 0, None);
        for (i, t) in before.iter().enumerate().rev() {
            match t.kind {
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => depth += 1,
                TokenKind::LParen if depth == 0 => {
                    open = Some(i);
                    break;
                }
                TokenKind::LBrace | TokenKind::LBracket if depth == 0 => return None,
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => depth -= 1,
                TokenKind::Comma if depth == 0 => commas += 1,
                _ => {}
            }
        }
        let open = open?;
        // 부르는 이름: `f(` 또는 `m.f(`
        let mut first = open.checked_sub(1)?;
        let TokenKind::Ident(name) = &before[first].kind else { return None };
        let callee = before[first].span;
        let method = first >= 2 && matches!(before[first - 1].kind, TokenKind::Dot | TokenKind::QDot);
        while first >= 2 && matches!(before[first - 1].kind, TokenKind::Dot) {
            first -= 2;
        }
        if first > 0 && matches!(before[first - 1].kind, TokenKind::Fn) {
            return None; // 정의하는 중
        }
        let known = match v.at(callee).filter(|u| u.name == *name) {
            Some(u) => Some(u.clone()),
            // 부르는 문장이 아직 완성되지 않았다: 이름까지만 남기고 읽어 본다
            None => {
                let mut lines: Vec<&str> = source.split('\n').collect();
                let from = before[first].span;
                let cut: String = lines.get(from.line - 1)?.chars().skip(from.col - 1).collect();
                let keep = if from.line == callee.line { callee.col - from.col + name.chars().count() } else { 0 };
                let kept: String = " ".repeat(from.col - 1) + &cut.chars().take(keep).collect::<String>();
                let last = cursor.line.min(lines.len());
                lines[from.line - 1..last].fill("");
                lines[from.line - 1] = &kept;
                View::new(&lines.join("\n"), &path, &self.modules).at(callee).cloned()
            }
        };
        let sig = match known.as_ref().map(|u| (&u.known, &u.def)) {
            Some((Some(Known::Fn(sig)), _)) => sig.clone(),
            Some((_, Some(_))) => return None,
            _ => {
                // `x.f(`에서는 첫 매개변수가 x다
                commas += usize::from(method);
                docs::builtin(name)?.1
            }
        };
        let params = sig.params.iter().chain(&sig.rest);
        let one = |q: &typeck::Param| {
            let shown = param_label(&sig, q);
            obj([("label", text(shown)), ("documentation", text(q.doc.as_deref().unwrap_or("")))])
        };
        // 이름 있는 인자를 쓰는 중이면 그 매개변수
        let named = before[open..].iter().zip(before[open..].iter().skip(1)).rev().find_map(|(a, b)| {
            match (&a.kind, &b.kind) {
                (TokenKind::Ident(n), TokenKind::Eq) => sig.params.iter().position(|q| q.name == *n),
                _ => None,
            }
        });
        let count = sig.params.len() + usize::from(sig.rest.is_some());
        let shown = obj([
            ("label", text(sig.show(name))),
            ("documentation", text(sig.doc.as_deref().unwrap_or(""))),
            ("parameters", list(params.map(one))),
        ]);
        let active = named.unwrap_or(commas).min(count.saturating_sub(1));
        Some(obj([("signatures", list([shown])), ("activeSignature", int(0)), ("activeParameter", int(active))]))
    }
}

fn as_var(u: &Use) -> Var {
    Var { ty: u.ty.clone(), declared: false, known: u.known.clone(), role: u.role, at: u.at }
}

fn param_label(sig: &Sig, q: &typeck::Param) -> String {
    let dots = if sig.rest.as_ref().is_some_and(|r| std::ptr::eq(r, q)) { "..." } else { "" };
    let ty = if q.declared { format!(": {}", q.ty) } else { String::new() };
    format!("{dots}{}{}{ty}", q.name, if q.optional { "?" } else { "" })
}

fn diagnostic(d: &Diagnostic, source: &str) -> VmValue {
    // 오류 자리의 이름이나 숫자를 끝까지 칠한다
    let at = if d.span.line == 0 { Span::new(1, 1) } else { d.span };
    let rest = source.split('\n').nth(at.line - 1).unwrap_or("").chars().skip(at.col.max(1) - 1);
    let len = rest.take_while(|c| c.is_alphanumeric() || *c == '_').count().max(1);
    let message = d.hint.map_or(d.message.clone(), |h| format!("{}\n힌트: {h}", d.message));
    let unused = d.message.starts_with("사용되지 않은") || d.message.contains("도달");
    let severity = if d.severity == Severity::Error { 1 } else { 2 };
    let tags = if unused { vec![int(1)] } else { Vec::new() };
    obj([
        ("range", range(source, at, len)),
        ("severity", int(severity)),
        ("source", text("bang")),
        ("code", text(d.stage)),
        ("message", text(message)),
        ("tags", list(tags)),
    ])
}

// ── 자동 완성 항목 ──

fn item(label: &str, kind: usize, detail: &str, doc: &str, order: &str) -> VmValue {
    obj([
        ("label", text(label)),
        ("kind", int(kind)),
        ("detail", text(detail)),
        ("documentation", obj([("kind", text("markdown")), ("value", text(doc))])),
        ("sortText", text(format!("{order}{label}"))),
    ])
}

fn var_item(name: &str, v: &Var, order: &str) -> VmValue {
    let (head, doc) = docs::var_text(name, v);
    let kind = match (&v.known, v.role) {
        (Some(Known::Module(_)), _) => 9,
        (Some(Known::Fn(_)), _) => 3,
        (_, Role::Type) => 22,
        (_, Role::Field) => 5,
        _ => 6,
    };
    item(name, kind, &head, &doc, order)
}

fn builtin_item(b: &docs::Builtin, order: &str) -> VmValue {
    item(&b.name, 3, &b.head(), &docs::fn_text(&b.sig), order)
}

const KEYWORDS: &[&str] = &[
    "let", "fn", "if", "else", "while", "for", "in", "return", "match", "type", "spawn", "parallel", "try", "catch",
    "finally", "throw", "break", "continue", "true", "false", "nil", "and", "or", "not",
];

fn names(vars: &[(String, Var)], out: &mut Vec<VmValue>) {
    out.extend(vars.iter().map(|(n, v)| var_item(n, v, "1")));
    out.extend(KEYWORDS.iter().map(|k| item(k, 14, "", "", "2")));
    let hidden = |b: &&docs::Builtin| !vars.iter().any(|(n, _)| *n == b.name);
    out.extend(docs::builtins().iter().filter(hidden).map(|b| builtin_item(b, "3")));
}

/// `대상.` 뒤에 올 수 있는 것: 모듈의 이름, 레코드의 필드, 이 타입에 쓰는 내장 함수.
fn members(t: &Type, known: Option<Known>, out: &mut Vec<VmValue>) {
    if let Some(Known::Module(m)) = known {
        let shown = m.exports.iter().filter(|(n, _)| !n.starts_with('_'));
        return out.extend(shown.map(|(n, v)| var_item(n, v, "1")));
    }
    let parts: Vec<&Type> = match t.resolved() {
        Some(Type::Union(ts)) => ts.iter().filter(|t| !t.is_nil()).collect(),
        _ => vec![t],
    };
    for t in &parts {
        if let Some(Type::Record(r)) = t.resolved() {
            for f in r.fields.iter().filter(|f| f.name.as_str() != PROBE) {
                let doc = f.doc.as_deref().unwrap_or("");
                out.push(item(f.name.as_str(), 5, &f.ty.to_string(), doc, "1"));
            }
        }
    }
    // 첫 매개변수가 이 타입을 받는 내장 함수. 무엇이든 받는 것(print 등)은 뒤에 둔다
    for b in docs::builtins().iter() {
        let Some(p) = b.sig.params.first() else { continue };
        if !p.declared || parts.iter().any(|t| typeck::fits(t, &p.ty)) {
            out.push(builtin_item(b, if p.declared { "2" } else { "3" }));
        }
    }
}

/// `import("` 뒤: 표준 모듈, 받은 패키지, 옆의 .bang 파일과 폴더.
fn importable(dir: &Path, this: &Path, typed: &str) -> Vec<VmValue> {
    let mut out = Vec::new();
    if !typed.contains('/') || typed.starts_with("std/") {
        // 편집기는 마지막 `/` 뒤만 바꿀 수 있으므로 거기까지 친 것은 뺀다
        let cut = typed.rfind('/').map_or(0, |i| i + 1);
        out.extend(crate::module::embedded_names().map(|n| item(&n[cut..], 9, n, "", "1")));
    }
    let here = dir.join(typed.rsplit_once('/').map_or("", |(d, _)| d));
    let entries = |d: &Path| {
        let found = std::fs::read_dir(d).into_iter().flatten().flatten();
        found.map(|e| (e.file_name().to_string_lossy().into_owned(), e.path())).collect::<Vec<_>>()
    };
    for (name, path) in entries(&here) {
        if path.is_dir() && !name.starts_with('.') && name != "bang_modules" {
            out.push(item(&format!("{name}/"), 19, "", "", "3"));
        } else if name.ends_with(".bang") && path.canonicalize().ok().as_deref() != Some(this) {
            out.push(item(&name, 17, "", "", "2"));
        }
    }
    if !typed.contains('/') {
        for d in dir.ancestors() {
            let found = entries(&d.join("bang_modules")).into_iter().filter(|(n, p)| p.is_dir() && !n.starts_with('.'));
            out.extend(found.map(|(n, _)| item(&n, 9, "패키지", "", "1")));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris() {
        assert_eq!(path_uri("/a b/가.bang"), "file:///a%20b/%EA%B0%80.bang");
        assert_eq!(path_uri(r"\\?\C:\Users\a b\x.bang"), "file:///C:/Users/a%20b/x.bang");
        assert_eq!(uri_path("file:///c%3A/x/y.bang"), PathBuf::from("c:/x/y.bang"));
        assert_eq!(uri_path("file:///none/a%20b.bang"), PathBuf::from("/none/a b.bang"));
    }
}
