//! 모듈 너머까지 보는 정적 검사 (Phase 74): `bang check`가 찾는 것과 찾지 않아야 하는 것.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct Project(PathBuf);

impl Project {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let dir = std::env::temp_dir().join(format!("bang_check_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (path, text) in files {
            let p = dir.join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }
        Project(dir)
    }

    fn check(&self, file: &str) -> (bool, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_bang")).args(["check", file]).current_dir(&self.0).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap();
        (out.status.success(), text)
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const USERS: &str = "\
// 사용자 한 명
type User = {id: int, name: str, email?: str}

// 사용자를 찾는다
fn find_user(id: int, strict = false) -> User? {
    return if id == 1 { {id: 1, name: \"kim\"} } else { nil }
}

fn all_users() -> list[User] {
    return [{id: 1, name: \"kim\"}]
}

let limit = 10
";

/// 소스를 검사해 나온 오류의 첫 줄들.
fn errors(name: &str, main: &str) -> Vec<String> {
    let p = Project::new(name, &[("main.bang", main), ("lib/users.bang", USERS)]);
    let (ok, out) = p.check("main.bang");
    let found: Vec<String> = out.lines().filter(|l| l.contains("오류")).map(String::from).collect();
    assert_eq!(ok, found.is_empty(), "{out}");
    found
}

#[track_caller]
fn one(name: &str, main: &str, want: &str) {
    let found = errors(name, main);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains(want), "{}", found[0]);
}

#[test]
fn missing_module_and_member() {
    one("no_module", "let u = import(\"lib/user.bang\")\nprint(u)\n", "모듈을 찾을 수 없음: 'lib/user.bang'");
    one("no_std", "let u = import(\"std/htp\")\nprint(u)\n", "표준 모듈이 없음: 'std/htp'");
    one(
        "no_member",
        "let u = import(\"lib/users.bang\")\nprint(u.find_usr(1))\n",
        "[2:9] 타입 오류: 모듈 'u'에 'find_usr'이(가) 없습니다 — 'find_user'을(를) 쓰려던 것 아닌가요?",
    );
    one("no_unpack", "let {limt} = import(\"lib/users.bang\")\nprint(limt)\n", "'limit'을(를) 쓰려던 것 아닌가요?");
    one(
        "no_type",
        "let u = import(\"lib/users.bang\")\nlet x: u.Usr? = nil\nprint(x)\n",
        "모듈 'u'에 타입 'Usr'이(가) 없습니다",
    );
}

#[test]
fn module_functions_are_checked_like_local_ones() {
    let main = |call: &str| format!("let u = import(\"lib/users.bang\")\nprint({call})\n");
    one("arity", &main("u.find_user()"), "find_user()는 인자 1~2개가 필요한데 0개를 받음");
    one("too_many", &main("u.find_user(1, true, 3)"), "3개를 받음");
    one("type", &main("u.find_user(\"1\")"), "'find_user' 인자 1 (id): int 기대");
    one("named", &main("u.find_user(1, strct = true)"), "strict");
    one("field", &main("u.all_users()[0].nmae"), "'name'");
    one("std", "let http = import(\"std/http\")\nprint(http.json())\n", "json()는");
    // 꺼내 쓴 이름도
    one("unpacked", "let {find_user} = import(\"lib/users.bang\")\nprint(find_user(\"1\"))\n", "int 기대");
}

#[test]
fn builtin_arguments_and_results() {
    one("builtin_arg", "print(split(5, \",\"))\n", "'split' 인자 1 (text): str | bytes 기대");
    one(
        "builtin_option",
        "print(http_get(\"http://a\", {}, {timeout: 5}))\n",
        "'timeout'(이)라는 옵션이 없음 (가능: timeout_ms",
    );
    one("builtin_target", "let n = 3\nprint(n.upper())\n", "'upper'의 대상 (text): str 기대");
    one("response", "let r = http_get(\"http://a\")\nprint(r.stauts)\n", "'status'");
    // 콜백이 받는 원소의 타입을 안다
    let main = "let u = import(\"lib/users.bang\")\nprint(u.all_users().filter(x => x.id > 0).map(x => x.nmae))\n";
    one("callback", main, "'name'");
}

#[test]
fn what_is_not_certain_is_not_reported() {
    let fine = [
        // 없을 수도 있는 모듈
        "let m = try_import()\nfn try_import() {\n    try {\n        return import(\"lib/none.bang\")\n    } catch _e {\n        return nil\n    }\n}\nprint(m)\n",
        // 있는지 묻기, 맵으로 다루기
        "let u = import(\"lib/users.bang\")\nprint(u?.nothing, u.has(\"x\"), u.keys(), u.get(\"y\", 1))\n",
        // 이름을 실행 중에 정함
        "let name = \"lib/users.bang\"\nlet u = import(name)\nprint(u.anything)\n",
        // 다시 대입되는 변수
        "let u = import(\"lib/users.bang\")\nu = {other: 1}\nprint(u.other)\n",
        // 내장 함수의 생략할 수 있는 인자에 nil
        "print(split(\"a b\", nil), \"x\".split(nil), json_stringify(1, nil))\n",
        // 맵에 든 함수가 내장 함수와 이름이 같음
        "fn door() -> map {\n    return {close: x => x, len: () => 3}\n}\nprint(door().close(1), door().len())\n",
        // 레코드의 선택 필드, 필드를 더한 맵
        "let u = import(\"lib/users.bang\")\nlet all = u.all_users()\nprint(all.map(x => x?.email), all[0].name.upper())\n",
        // 내장 함수를 가리는 이름
        "fn split(n: int) -> int {\n    return n\n}\nprint(split(3))\n",
        // 다시 대입되는 콜백 매개변수
        "print([1, 2].map(fn(x) {\n    x = str(x)\n    return x.upper()\n}))\n",
        "let xs: list[int] = [1, 2]\nprint(xs.sort_by(x => -x), xs.reduce((a, b) => a + b, 0), xs.join(\",\"))\n",
    ];
    for (i, main) in fine.iter().enumerate() {
        assert_eq!(errors(&format!("fine{i}"), main), Vec::<String>::new(), "{main}");
    }
}

#[test]
fn modules_that_import_each_other_or_do_not_parse() {
    let p = Project::new(
        "cycle",
        &[
            ("a.bang", "let b = import(\"b.bang\")\nfn one() {\n    return b.two()\n}\nprint(one())\n"),
            ("b.bang", "let a = import(\"a.bang\")\nfn two() {\n    return a.nothing\n}\n"),
            ("main.bang", "let m = import(\"broken.bang\")\nprint(m.fine(1), m.other())\n"),
            ("broken.bang", "fn fine(x) {\n    return x\n}\nlet = 3\nfn other() {\n    return 1\n}\n"),
        ],
    );
    assert!(p.check("a.bang").0, "{}", p.check("a.bang").1);
    // 모듈 자체의 오류는 그 파일을 검사할 때 보고한다
    assert!(p.check("main.bang").0, "{}", p.check("main.bang").1);
    let (ok, out) = p.check(".");
    assert!(!ok);
    assert!(out.contains("broken.bang:4:5: "), "{out}");
}

#[test]
fn packages_and_bang_path_are_found() {
    let p = Project::new(
        "packages",
        &[
            ("src/main.bang", "let g = import(\"greet\")\nprint(g.hello(1), g.bye())\n"),
            ("bang_modules/greet/main.bang", "fn hello(name: str) -> str {\n    return name\n}\n"),
        ],
    );
    let (_, out) = p.check("src/main.bang");
    assert!(out.contains("'hello' 인자 1 (name): str 기대"), "{out}");
    assert!(out.contains("모듈 'g'에 'bye'이(가) 없습니다"), "{out}");
    fs::remove_dir_all(p.0.join("bang_modules")).unwrap();
    fs::write(p.0.join("bang.toml"), "[dependencies]\ngreet = \"https://example.com/greet.git\"\n").unwrap();
    let (_, out) = p.check("src/main.bang");
    assert!(out.contains("bang install로 받으세요"), "{out}");
}

/// 한 실수는 한 번만, 고칠 곳을 가리켜 알린다 (Phase 75).
#[test]
fn syntax_errors_point_at_the_place_to_fix() {
    let report = |src: &str| {
        let p = Project::new("syntax", &[("main.bang", src)]);
        let (_, text) = p.check("main.bang");
        let heads: Vec<String> = text.lines().filter(|l| l.starts_with('[')).map(String::from).collect();
        (heads, text)
    };
    let one = |src: &str, want: &str| {
        let (heads, text) = report(src);
        assert_eq!(heads.len(), 1, "{src}\n{text}");
        assert!(text.contains(want), "{src}\n{text}");
    };
    // 닫지 않은 괄호는 파일 끝이 아니라 연 곳에
    one("fn a() {\n  if x {\n  let y = 1\n}\nfn b() { print(1) }\n", "[1:8] 파스 오류: '{'를 닫지 않은 채 파일이 끝남");
    one("print(1)\nlet xs = [1,\n  2\n", "[2:10] 파스 오류: '['를 닫지 않은 채 파일이 끝남");
    // 소스에 적힌 철자로, 한 줄에 하나씩
    one("print(1)  print(2)\n", "[1:11] 파스 오류: 문장 끝에 줄바꿈이나 `;` 기대, 'print' 발견");
    one("print(1 \"둘\")\n", "[1:9] 파스 오류: ',' 또는 ')' 기대, '\"둘\"' 발견");
    one("let m = {a: 1 b: 2}\n", "[1:15] 파스 오류: ',' 또는 '}' 기대, 'b' 발견");
    one("for (let i = 0; i < 3; i++) { }\n", "힌트: 반복은 `for i in range(n) { ... }`");
    // 안 쓴 변수는 그 이름에
    one("for index in range(2) { print(1) }\n", "[1:5] 경고: 사용되지 않은 변수: 'index'");
    one("fn f() {\n    let [a, b] = [1, 2]\n    return a\n}\nf()\n", "[2:13] 경고: 사용되지 않은 변수: 'b'");
    // 화살표 함수가 돌려주는 spawn은 동시에 돌지 않는다
    one("print([1].map(x => spawn str(x)))\n", "parallel_map(xs, f)");
    assert_eq!(report("match 1 { 1 => print(1); _ => nil }\n").0.len(), 0);
}
