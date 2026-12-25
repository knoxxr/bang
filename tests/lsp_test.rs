//! 언어 서버 (Phase 74): 편집기처럼 `bang lsp`에 JSON-RPC로 말을 걸어 본다.
//!
//! 소스 안의 `^`는 커서 자리다 (보내기 전에 뺀다).

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

/// 시험에 필요한 만큼의 JSON 값.
type Json = bang::value::VmValue;

fn parse(s: &str) -> Json {
    bang::lsp::parse_json(s).unwrap_or_else(|| panic!("JSON이 아님: {s}"))
}

/// v.a.0.b — 없으면 nil
fn at(v: &Json, path: &str) -> Json {
    path.split('.').fold(v.clone(), |v, k| match &v {
        Json::Map(m) => m.get(k).cloned().unwrap_or(Json::Nil),
        Json::List(l) => k.parse::<usize>().ok().and_then(|i| l.get(i).cloned()).unwrap_or(Json::Nil),
        _ => Json::Nil,
    })
}

fn items(v: &Json) -> Vec<Json> {
    match v {
        Json::List(l) => l.to_vec(),
        other => panic!("리스트가 아님: {other}"),
    }
}

fn text(v: &Json, path: &str) -> String {
    at(v, path).to_string()
}

struct Client {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    dir: PathBuf,
    id: usize,
    /// 받은 진단 (uri, 진단들)
    shown: Vec<(String, Vec<Json>)>,
}

impl Client {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let dir = std::env::temp_dir().join(format!("bang lsp {name} {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        for (path, text) in files {
            let p = dir.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        let mut child = Command::new(env!("CARGO_BIN_EXE_bang"))
            .arg("lsp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (input, output) = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()));
        let mut c = Client { child, input, output, dir, id: 0, shown: Vec::new() };
        let root = c.uri("");
        let r =
            c.request("initialize", &format!("{{\"workspaceFolders\": [{{\"uri\": \"{root}\", \"name\": \"t\"}}]}}"));
        assert_eq!(text(&r, "serverInfo.name"), "bang");
        c.notify("initialized", "{}");
        c
    }

    fn uri(&self, file: &str) -> String {
        let p = self.dir.join(file).to_string_lossy().replace('\\', "/").replace("//?/", "").replace(' ', "%20");
        let p = p.trim_end_matches('/');
        if p.starts_with('/') {
            format!("file://{p}")
        } else {
            format!("file:///{p}")
        }
    }

    fn send(&mut self, body: &str) {
        write!(self.input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        self.input.flush().unwrap();
    }

    fn read(&mut self) -> Json {
        let mut len = 0;
        loop {
            let mut line = String::new();
            assert!(self.output.read_line(&mut line).unwrap() > 0, "서버가 끝남");
            if let Some(n) = line.strip_prefix("Content-Length: ") {
                len = n.trim().parse().unwrap();
            }
            if line.trim().is_empty() {
                break;
            }
        }
        let mut body = vec![0; len];
        self.output.read_exact(&mut body).unwrap();
        let v = parse(&String::from_utf8(body).unwrap());
        if text(&v, "method") == "textDocument/publishDiagnostics" {
            self.shown.push((text(&v, "params.uri"), items(&at(&v, "params.diagnostics"))));
        }
        v
    }

    fn notify(&mut self, method: &str, params: &str) {
        self.send(&format!("{{\"jsonrpc\":\"2.0\",\"method\":\"{method}\",\"params\":{params}}}"));
    }

    /// 답 전체 (result 또는 error).
    fn call(&mut self, method: &str, params: &str) -> Json {
        self.id += 1;
        let id = self.id;
        self.send(&format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"{method}\",\"params\":{params}}}"));
        loop {
            let v = self.read();
            if text(&v, "id") == id.to_string() {
                return v;
            }
        }
    }

    fn request(&mut self, method: &str, params: &str) -> Json {
        let v = self.call(method, params);
        assert!(matches!(at(&v, "error"), Json::Nil), "{method}: {v}");
        at(&v, "result")
    }

    /// 문서를 열고(또는 내용을 바꾸고) 커서 자리를 돌려준다.
    fn open(&mut self, file: &str, source: &str) -> String {
        let clean = source.replace('^', "");
        let uri = self.uri(file);
        let doc = format!(
            "{{\"textDocument\": {{\"uri\": \"{uri}\", \"languageId\": \"bang\", \"version\": 1, \"text\": {}}}}}",
            quote(&clean)
        );
        self.notify("textDocument/didOpen", &doc);
        let before = &source[..source.find('^').unwrap_or(0)];
        let line = before.matches('\n').count();
        let col = before.rsplit('\n').next().unwrap().encode_utf16().count();
        format!("\"textDocument\": {{\"uri\": \"{uri}\"}}, \"position\": {{\"line\": {line}, \"character\": {col}}}")
    }

    fn ask(&mut self, method: &str, source: &str) -> Json {
        let p = self.open("main.bang", source);
        self.request(&format!("textDocument/{method}"), &format!("{{{p}}}"))
    }

    fn labels(&mut self, source: &str) -> Vec<String> {
        match self.ask("completion", source) {
            Json::Nil => Vec::new(),
            v => items(&v).iter().map(|i| text(i, "label")).collect(),
        }
    }

    /// 이 문서에 마지막으로 표시한 진단.
    fn diagnostics(&mut self, file: &str) -> Vec<Json> {
        let uri = self.uri(file);
        self.shown.clear();
        loop {
            self.read();
            if let Some((_, d)) = self.shown.iter().find(|(u, _)| *u == uri) {
                return d.clone();
            }
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out + "\""
}

fn span(v: &Json) -> String {
    let p = |k: &str| text(v, k);
    format!("{}:{}-{}:{}", p("start.line"), p("start.character"), p("end.line"), p("end.character"))
}

const LIB: &str = "\
// 사용자
type User = {
    // 화면에 보일 이름
    name: str,
    age: int,
}

// 사용자를 찾는다
fn find_user(
    // 번호
    id: int,
    strict = false,
) -> User {
    return {name: \"kim\", age: id}
}

fn _secret() {
    return find_user(1)
}
";

#[test]
fn diagnostics_follow_edits() {
    let mut c = Client::new("diag", &[("lib.bang", LIB)]);
    c.open("main.bang", "let 이름 = 1\nprnt(\"😀\", 이름, nme)\n");
    let d = c.diagnostics("main.bang");
    assert_eq!(d.len(), 2, "{d:?}");
    assert!(text(&d[0], "message").contains("'print'"), "{}", d[0]);
    assert_eq!(span(&at(&d[0], "range")), "1:0-1:4");
    // 위치는 UTF-16 단위로 센다 (😀는 둘)
    assert_eq!(span(&at(&d[1], "range")), "1:15-1:18");

    // 고치는 동작을 준다
    let uri = c.uri("main.bang");
    let ctx = format!(
        "{{\"textDocument\": {{\"uri\": \"{uri}\"}}, \"range\": {{}}, \"context\": {{\"diagnostics\": [{{\"message\": {}, \
         \"range\": {{\"start\": {{\"line\": 1, \"character\": 0}}, \"end\": {{\"line\": 1, \"character\": 4}}}}}}]}}}}",
        quote(&text(&d[0], "message"))
    );
    let fixes = c.request("textDocument/codeAction", &ctx);
    assert_eq!(text(&fixes, "0.title"), "'print'(으)로 고치기");

    // 모듈 너머의 오류
    c.open("main.bang", "let lib = import(\"lib.bang\")\nlib.find_usr(1)\n");
    let d = c.diagnostics("main.bang");
    assert!(text(&d[0], "message").contains("'find_user'을(를) 쓰려던 것 아닌가요?"), "{d:?}");
    assert_eq!(span(&at(&d[0], "range")), "1:4-1:12");

    c.open("main.bang", "let lib = import(\"lib.bang\")\nprint(lib.find_user(1))\n");
    assert_eq!(c.diagnostics("main.bang").len(), 0);

    // 안 쓴 변수는 이름에 표시한다
    c.open("main.bang", "fn f() {\n    let unused = 1\n}\nf()\n");
    let d = c.diagnostics("main.bang");
    assert_eq!((text(&d[0], "severity"), span(&at(&d[0], "range"))), ("2".into(), "1:8-1:14".into()));
}

#[test]
fn hover_shows_signature_type_and_comment() {
    let mut c = Client::new("hover", &[("lib.bang", LIB)]);
    let head = "let lib = import(\"lib.bang\")\n";
    let mut hover = |src: &str| text(&c.ask("hover", &format!("{head}{src}")), "contents.value");
    let h = hover("lib.find_^user(1)\n");
    assert!(h.contains("fn find_user(id: int, strict?) -> User"), "{h}");
    assert!(h.contains("사용자를 찾는다\n- id: 번호"), "{h}");
    assert!(hover("let u = lib.find_user(1)\nprint(^u)\n").contains("let u: User"));
    assert!(hover("// 한도\nlet max = 3\nprint(^max)\n").contains("한도"));
    assert!(hover("let u = lib.find_user(1)\nprint(u.a^ge)\n").contains("age: int"));
    assert!(hover("print(spl^it(\"a b\"))\n")
        .contains("fn split(text: str | bytes, separator?: str | bytes, times?: int) -> list[str] | list[bytes]"));
    assert!(hover("print(\"a b\".sp^lit())\n").contains("구분자로 나눈다"));
    assert!(hover("type P = {x: int}\nlet p: ^P = {x: 1}\n").contains("type P = {x: int}"));
    // 콜백의 매개변수도 안다
    assert!(hover("let us = [lib.find_user(1)]\nus.map(u => ^u.age)\n").contains("u: User"));
    assert_eq!(hover("^\n"), "nil");
}

#[test]
fn completion_knows_what_comes_next() {
    let mut c = Client::new("complete", &[("lib.bang", LIB), ("sub/x.bang", ""), ("bang_modules/greet/main.bang", "")]);
    let has = |l: &[String], names: &[&str]| names.iter().all(|n| l.iter().any(|x| x == n));
    // 모듈의 이름 (밑줄로 시작하는 것은 빼고). 아직 문장이 되지 않아도
    let l = c.labels("let lib = import(\"lib.bang\")\nlib.^\nprint(1)\n");
    assert_eq!(l, ["User", "find_user"]);
    let l = c.labels("let lib = import(\"lib.bang\")\nif lib.fi^ {\n");
    assert!(has(&l, &["find_user"]), "{l:?}");
    // 레코드의 필드가 먼저, 그다음 이 타입에 쓰는 내장 함수
    let l = c.labels("let lib = import(\"lib.bang\")\nlet u = lib.find_user(1)\nprint(u.^)\n");
    assert_eq!(l[..2], ["name", "age"]);
    assert!(has(&l, &["keys", "get"]) && !has(&l, &["upper"]), "{l:?}");
    let l = c.labels("let lib = import(\"lib.bang\")\nfor u in [lib.find_user(1)].filter(u => u.^) { print(u) }\n");
    assert_eq!(l[..2], ["name", "age"]);
    let l = c.labels("let s = \"abc\"\ns.^\n");
    assert!(has(&l, &["upper", "split", "regex_find"]) && !has(&l, &["keys", "sort"]), "{l:?}");
    // 보이는 이름, 단어, 내장 함수
    let l = c.labels("let outer = 1\nfn f(param) {\n    let inner = 2\n    ^\n}\n");
    assert!(has(&l, &["outer", "f", "param", "inner", "return", "parallel_map"]), "{l:?}");
    let l = c.labels("fn f(param) {\n    return param\n}\nprint(^)\n");
    assert!(has(&l, &["f"]) && !has(&l, &["param"]), "{l:?}");
    // 이름 있는 인자
    let l = c.labels("let lib = import(\"lib.bang\")\nlib.find_user(1, ^)\n");
    assert!(has(&l, &["strict =", "lib"]), "{l:?}");
    // 타입 자리
    let l = c.labels("type User = {name: str}\nfn f(u: ^) {}\n");
    assert!(has(&l, &["User", "int", "list"]) && !has(&l, &["print"]), "{l:?}");
    // 모듈 이름
    let l = c.labels("let x = import(\"^\")\n");
    assert!(has(&l, &["std/http", "lib.bang", "sub/", "greet"]) && !has(&l, &["main.bang"]), "{l:?}");
    assert_eq!(c.labels("let x = import(\"sub/^\")\n"), ["x.bang"]);
    assert!(has(&c.labels("let x = import(\"std/^\")\n"), &["http"]));
    // 문자열과 주석 안에서는 조용하다
    assert!(c.labels("print(\"a ^\")\n").is_empty());
    assert!(c.labels("// a ^\n").is_empty());
}

#[test]
fn signature_help_points_at_the_argument() {
    let mut c = Client::new("sig", &[("lib.bang", LIB)]);
    let mut sig = |src: &str| {
        let v = c.ask("signatureHelp", &format!("let lib = import(\"lib.bang\")\n{src}"));
        let i = text(&v, "activeParameter");
        (text(&v, "signatures.0.label"), text(&v, &format!("signatures.0.parameters.{i}.label")))
    };
    let find = "find_user(id: int, strict?) -> User";
    assert_eq!(sig("lib.find_user(^)\n"), (find.into(), "id: int".into()));
    assert_eq!(sig("lib.find_user(1, ^\n"), (find.into(), "strict?".into()));
    assert_eq!(sig("lib.find_user(strict = ^\n"), (find.into(), "strict?".into()));
    assert_eq!(sig("print(lib.find_user([1, 2][0], ^))\n"), (find.into(), "strict?".into()));
    assert_eq!(sig("split(\"a\", ^\n").1, "separator?: str | bytes");
    assert_eq!(sig("\"a\".split(^)\n").1, "separator?: str | bytes");
    assert_eq!(sig("fn f(^) {}\n").0, "nil");
}

#[test]
fn definition_goes_to_other_files() {
    let mut c = Client::new("def", &[("lib.bang", LIB)]);
    let lib = c.uri("lib.bang");
    let mut def = |src: &str| {
        let v = c.ask("definition", src);
        (text(&v, "uri"), if matches!(v, Json::Nil) { String::new() } else { span(&at(&v, "range")) })
    };
    assert_eq!(def("let lib = import(\"lib.bang\")\nlib.find_^user(1)\n"), (lib.clone(), "8:3-8:12".into()));
    assert_eq!(def("let lib = import(\"lib.bang\")\nlet u: lib.Us^er = nil\n"), (lib.clone(), "1:5-1:9".into()));
    assert_eq!(
        def("let lib = import(\"lib.bang\")\nlib.find_user(1, str^ict = true)\n"),
        (lib.clone(), "11:4-11:10".into())
    );
    // 모듈 변수의 정의에서는 그 파일로
    assert_eq!(def("let l^ib = import(\"lib.bang\")\n").0, lib);
    let (uri, at) = def("fn f(a, b) {\n    return ^b\n}\n");
    assert!(uri.ends_with("main.bang") && at == "0:8-0:9", "{uri} {at}");
    // 표준 모듈은 읽을 수 있는 사본을 연다
    let (uri, _) = def("let http = import(\"std/http\")\nhttp.rou^ter({})\n");
    assert!(uri.ends_with("/std/http.bang"), "{uri}");
}

#[test]
fn rename_across_files_and_shorthand() {
    let user = "let {find_user} = import(\"lib.bang\")\nprint(find_user(2))\n";
    let mut c = Client::new("rename", &[("lib.bang", LIB), ("user.bang", user)]);
    let source = "let lib = import(\"lib.bang\")\nprint(lib.find_^user(1))\n";
    let p = c.open("main.bang", source);
    let r = c.request("textDocument/references", &format!("{{{p}, \"context\": {{\"includeDeclaration\": true}}}}"));
    assert_eq!(items(&r).len(), 4, "{r}");
    let v = c.request("textDocument/rename", &format!("{{{p}, \"newName\": \"lookup\"}}"));
    let edits = |file: &str| {
        let uri = c.uri(file);
        let Json::Map(m) = at(&v, "changes") else { panic!("{v}") };
        let l = m.get(uri.as_str()).map(items).unwrap_or_default();
        l.iter().map(|e| format!("{} {}", span(&at(e, "range")), text(e, "newText"))).collect::<Vec<_>>()
    };
    assert_eq!(edits("lib.bang"), ["8:3-8:12 lookup", "17:11-17:20 lookup"]);
    assert_eq!(edits("main.bang"), ["1:10-1:19 lookup"]);
    // 꺼내 쓰는 쪽의 변수 이름은 그대로 두고 키만 바꾼다
    assert_eq!(edits("user.bang"), ["0:5-0:14 lookup: find_user"]);

    // {name}은 {name: 새이름}이 된다
    let p = c.open("main.bang", "let na^me = 1\nprint({name}, {name: name}, f\"{name}\")\n");
    let v = c.request("textDocument/rename", &format!("{{{p}, \"newName\": \"label\"}}"));
    let Json::Map(m) = at(&v, "changes") else { panic!("{v}") };
    let l: Vec<String> =
        m.values().flat_map(items).map(|e| format!("{} {}", span(&at(&e, "range")), text(&e, "newText"))).collect();
    assert_eq!(l, ["0:4-0:8 label", "1:7-1:11 name: label", "1:21-1:25 label", "1:31-1:35 label"]);

    // 바꿀 수 없는 것
    for (src, new) in [("pri^nt(1)\n", "x"), ("let a^b = 1\n", "if"), ("let a^b = 1\n", "a b")] {
        let p = c.open("main.bang", src);
        let v = c.call("textDocument/rename", &format!("{{{p}, \"newName\": \"{new}\"}}"));
        assert!(!matches!(at(&v, "error"), Json::Nil), "{src}: {v}");
    }
}

#[test]
fn symbols_highlight_and_formatting() {
    let mut c = Client::new("symbols", &[]);
    let v = c.ask(
        "documentSymbol",
        "// 가게\ntype Item = {name: str}\n\nfn total(items) {\n    return 1\n}\nlet [a, b] = [1, 2]\n",
    );
    let l: Vec<String> = items(&v).iter().map(|s| format!("{} {}", text(s, "name"), span(&at(s, "range")))).collect();
    assert_eq!(l, ["Item 1:0-1:23", "total 3:0-5:1", "a 6:0-6:19", "b 6:0-6:19"]);
    let v = c.ask("documentHighlight", "let x = 1\nfn f(x) {\n    return x\n}\nprint(^x, f(x))\n");
    let l: Vec<String> = items(&v).iter().map(|h| span(&at(h, "range"))).collect();
    assert_eq!(l, ["0:4-0:5", "4:6-4:7", "4:11-4:12"]);
    let v = c.ask("formatting", "fn f() {\nreturn 1\n}\n");
    assert_eq!(text(&v, "0.newText"), "fn f() {\n    return 1\n}\n");
    assert_eq!(items(&c.ask("formatting", "let x = 1\n")).len(), 0);
}

#[test]
fn survives_nonsense_and_shuts_down() {
    let mut c = Client::new("robust", &[]);
    for src in
        ["", "^", "(((((^", "let = = ^", "\"unterminated ^", "f\"{a.^", "}}}}^{{{{", "a.^.b.", "import(^", "fn (^"]
    {
        for m in
            ["hover", "completion", "signatureHelp", "definition", "documentSymbol", "references", "documentHighlight"]
        {
            c.ask(m, src);
        }
    }
    let v = c.call("textDocument/typeDefinition", "{}");
    assert_eq!(text(&v, "error.code"), "-32601");
    c.request("shutdown", "{}");
    c.notify("exit", "{}");
    assert!(c.child.wait().unwrap().success());
}
