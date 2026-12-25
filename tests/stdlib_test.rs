//! 표준 라이브러리 (Phase 70): 정규식·해시·부호화·시간·파일·프로세스·데이터베이스.

use std::process::Command;
use std::time::{Duration, Instant};

fn cli(name: &str, flags: &[&str], src: &str) -> (Option<i32>, String, String) {
    let path = std::env::temp_dir().join(format!("bang_std_{}_{name}.bang", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_bang")).args(flags).arg(&path).output().unwrap();
    let _ = std::fs::remove_file(&path);
    let text = |b: &[u8]| String::from_utf8_lossy(b).replace("\r\n", "\n");
    (out.status.code(), text(&out.stdout), text(&out.stderr))
}

fn ok(name: &str, src: &str, want: &str) {
    let (code, out, err) = cli(name, &[], src);
    assert_eq!((code, out.as_str()), (Some(0), want), "{err}");
}

/// 테스트마다 따로 쓰는 디렉터리 (bang 코드에 넣기 좋게 /로 적는다)
struct Dir(std::path::PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("bang_std_{}_{name}.d", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    fn path(&self) -> String {
        self.0.to_string_lossy().replace('\\', "/")
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn regex_functions() {
    let src = r#"
print("a1b22".regex_replace("\\d+", fn(g) { return "<" + g[0] + ">" }))
print("kim@a.kr lee@b.kr".regex_replace("(\\w+)@(\\S+)", g => g[2] + ":" + g[1]))
print(regex_groups_all("a=1, b=2", "(\\w)=(\\d)"))
print("a, b;c".regex_split("[,;]\\s*"), "abc".regex_split("x"))
print("(1+1)".regex_escape(), regex_match("x(1+1)y", regex_escape("(1+1)")))
print(regex_find("Hello World", "(?i)WORLD"), regex_find_all("the cat concat", "\\bcat\\b"))
print(regex_find("<b>x</b>", "<.+?>"))
print(regex_match(repeat("a", 3000) + "!", "^(a+)+$"))
fn kind(f) {
    try { return f() } catch e { return e.kind }
}
print(kind(() => regex_match("a", "(?=a)")), kind(() => regex_match("a", "(")))
print(kind(() => regex_replace("a", "a", 1)), kind(() => regex_replace("a", "a", g => 1)))
print(kind(() => regex_replace("a", "a", fn(g) { throw {kind: "내 에러"} })))
"#;
    ok(
        "regex",
        src,
        "a<1>b<22>\na.kr:kim b.kr:lee\n[[a=1, a, 1], [b=2, b, 2]]\n[a, b, c] [abc]\n\\(1\\+1\\) true\nWorld [cat]\n<b>\nfalse\nvalue value\nargument argument\n내 에러\n",
    );
}

#[test]
fn hashes_and_encodings() {
    let src = r#"
print(hash("sha256", "abc").bytes_to_hex())
print(hash("md5", "").bytes_to_hex(), len(hash("sha512", "a")), len(hash("sha1", "a")))
print(hmac("sha256", "key", "hello").bytes_to_hex()[:16])
print(base64_encode("any carnal pleas"), base64_encode(bytes_from_hex("fbff"), "url"), base64_encode(""))
print(base64_decode("YW55IGNhcm5hbCBwbGVhcw==").bytes_to_str(), base64_decode("-_8").bytes_to_hex())
print(url_encode("a b/방&?"), url_encode({q: "a b", page: 2, tag: ["x", "y"], none: nil}))
print(url_decode("a%20b%2F%EB%B0%A9+c"))
print(url_parse("https://user:pw@Example.com:8443/a%20b/c?x=1&y=a+b&x=2&z#frag"))
print(url_parse("/users/1?full=true"), url_parse("http://[::1]/").host, url_parse("http://a.b").port)
let id = uuid()
print(len(id), id[14], uuid() != id, uuid(7)[14], uuid(7)[:8] <= uuid(7)[:8])
print(len(random_bytes(20)), random_bytes(8) != random_bytes(8))
fn kind(f) {
    try { return f() } catch e { return e.kind }
}
print(kind(() => hash("sha3", "a")), kind(() => base64_decode("a*b")), kind(() => base64_decode("abcde")))
print(kind(() => url_decode("%zz")), kind(() => url_decode("%ff")), kind(() => url_encode({a: {}})))
print(kind(() => uuid(1)), kind(() => random_bytes(-1)), kind(() => url_parse("http://a:99999/")))
"#;
    let want = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
d41d8cd98f00b204e9800998ecf8427e 64 20
9307b3b915efb517
YW55IGNhcm5hbCBwbGVhcw== -_8 
any carnal pleas fbff
a%20b%2F%EB%B0%A9%26%3F q=a%20b&page=2&tag=x&tag=y
a b/방+c
{scheme: https, host: example.com, port: 8443, path: /a b/c, query: {x: 2, y: a b, z: }, fragment: frag}
{scheme: nil, host: nil, port: nil, path: /users/1, query: {full: true}, fragment: nil} ::1 80
36 4 true 7 true
20 true
argument value value
value value argument
argument argument value
";
    ok("encoding", src, want);
}

#[test]
fn time_formatting_and_parsing() {
    let src = r#"
let t = 1766629812345
print(format_time(t))
print(format_time(t, "%Y/%m/%d %H:%M:%S.%L %z", "+09:00"))
print(format_time(t, "%a %A %b %B %j %u %s %%"))
print(format_time(-1), format_time(951782400000, "%Y-%m-%d %j"))
print(parse_time("2025-12-25T02:30:12.345Z") == t, parse_time("2025-12-25 11:30:12.345+09:00") == t)
print(parse_time("2025-12-25"), parse_time("2025-12-25T09:00", nil, "+09:00"))
print(parse_time("25 Dec 2025 02:30", "%d %b %Y %H:%M"))
print(parse_time("Thu, 25 Dec 2025 02:30:12 GMT", "%a, %d %b %Y %H:%M:%S %z") == t - 345)
let back = 0
for d in range(0, 40000, 97) {
    if parse_time(format_time(d * 86400000 - 700000000000, "%Y-%m-%d")) != d * 86400000 - 700000000000 - (d * 86400000 - 700000000000) % 86400000 {
        // 음수 시각은 내림이 달라 따로 비교한다
        if d * 86400000 >= 700000000000 { back += 1 }
    }
}
print(back)
fn kind(f) {
    try { return f() } catch e { return e.kind }
}
for s in ["2025-02-29", "2025-13-01", "2025-1-1", "2025-12-25T24:00", "2025-12-25x", "", "2025-12-25T10:00+9"] {
    assert_eq(kind(() => parse_time(s)), "value")
}
print(kind(() => format_time(0, "%Q")), kind(() => format_time(0, nil, "KST")), kind(() => parse_time("1", "%Q")))
let seen = {}
for _ in range(200) { seen[random_int(1, 3)] = true }
print(seen.keys().sort(), type(random_int(-9223372036854775807 - 1, 9223372036854775807)))
"#;
    let want = "2025-12-25 02:30:12
2025/12/25 11:30:12.345 +09:00
Thu Thursday Dec December 359 4 1766629812 %
1969-12-31 23:59:59 2000-02-29 060
true true
1766620800000 1766620800000
1766629800000
true
0
argument argument argument
[1, 2, 3] Int
";
    ok("time", src, want);
}

#[test]
fn files_and_directories() {
    let d = Dir::new("files");
    let mut src = format!("let root = \"{}\"\n", d.path());
    src += r#"
for p in ["src/a/x.bang", "src/a/y.md", "src/b.bang", "src/.hidden/z.bang", "README.md"] {
    dir_create(path_dirname(root + "/" + p))
    write_file(root + "/" + p, p)
}
fn show(pat) { print(glob(root + "/" + pat).map(p => p[len(root) + 1:])) }
show("src/**/*.bang")
show("**/*.{md,bang}")
show("src/*")
show("src/*/")
show("**")
show("src/.hidden/*")
show("src/[ab].bang")
show("없음/*")
print(list_dir(root))
let info = file_info(root + "/README.md")
print(info.type, info.size, now_ms() - info.modified < 60000, file_info(root + "/src").type, file_info(root + "/x"))
file_copy(root + "/README.md", root + "/copy")
print(read_file(root + "/copy"))
write_file(root + "/lines", "하나\r\n둘\n\n끝")
let got = []
file_each_line(root + "/lines", fn(l) { got += [l] })
print(got, len(got))
got = []
file_each_line(root + "/lines", fn(l) {
    got += [l]
    return l != "둘"
})
print(got)
fn kind(f) {
    try { return f() } catch e { return e.kind }
}
print(kind(() => dir_remove(root + "/src")), kind(() => glob("*/../x")), kind(() => glob("[a")))
dir_remove(root + "/src", true)
print(file_exists(root + "/src"))
let t = temp_dir()
print(is_dir(t), list_dir(t))
dir_remove(t)
print({a: 1, b: 2, c: 3}.omit("a", "c", "x"), env_get("BANG_없는_변수", "기본"))
"#;
    let want = "[src/a/x.bang, src/b.bang]
[README.md, src/a/x.bang, src/a/y.md, src/b.bang]
[src/b.bang]
[src/a]
[README.md, src/a/x.bang, src/a/y.md, src/b.bang]
[src/.hidden/z.bang]
[src/b.bang]
[]
[README.md, src]
file 9 true dir nil
README.md
[하나, 둘, , 끝] 4
[하나, 둘]
io value value
false
true []
{b: 2} 기본
";
    ok("files", &src, want);
}

#[test]
fn sandbox_covers_the_new_functions() {
    let d = Dir::new("sandbox");
    std::fs::create_dir_all(d.0.join("in")).unwrap();
    std::fs::write(d.0.join("in/a.txt"), "a").unwrap();
    std::fs::write(d.0.join("secret.txt"), "s").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&d.0, d.0.join("in/link")).unwrap();
    let mut src = format!("let root = \"{}\"\n", d.path());
    src += r#"
fn kind(f) {
    try { return f() } catch e { return e.kind }
}
print(len(glob(root + "/in/*.txt")))
for f in [
    () => glob(root + "/*"),
    () => glob(root + "/in/*/secret.txt"),
    () => file_info(root + "/secret.txt"),
    () => file_each_line(root + "/secret.txt", print),
    () => file_copy(root + "/in/a.txt", root + "/in/b.txt"),
    () => dir_remove(root + "/in", true),
    () => temp_dir(),
    () => db_open(root + "/in/x.db"),
] { print(kind(f)) }
"#;
    let flag = format!("--allow-read={}/in", d.path());
    let (code, out, err) = cli("sandbox", &[&flag], &src);
    let mut want = "1\n".to_string() + &"permission\n".repeat(8);
    if cfg!(windows) {
        want = want.replacen("permission\npermission", "permission\n[]", 1);
    }
    assert_eq!((code, out), (Some(0), want), "{err}");
}

#[test]
#[cfg(unix)]
fn processes_stream_both_ways() {
    let src = r#"
let got = []
let r = proc_run(["sh", "-c", "echo 하나; echo 둘; echo 경고 >&2; printf 끝; exit 3"], {on_line: fn(l) { got += [l] }})
print(got, r)
// 줄을 받는 도중에 그만두면 프로세스도 끝낸다
let n = 0
print(proc_run(["sh", "-c", "while true; do echo x; done"], {on_line: fn(l) {
    n += 1
    return n < 5
}}).code, n)
// 채널로 대화하기
let ask = channel()
send(ask, "1\n")
proc_run(["sh", "-c", "while read x; do echo $((x * 2)); done"], {stdin: ask, on_line: fn(l) {
    print("답", l)
    if int(l) > 10 { close(ask) } else { send(ask, l + "\n") }
}})
// 프로세스가 먼저 끝나면 입력 채널이 열려 있어도 기다리지 않는다
print(proc_run(["true"], {stdin: channel()}).code)
try {
    proc_run(["sh", "-c", "echo a; sleep 60"], {on_line: fn(l) { throw "그만" }})
} catch e { print(e) }
print(len(proc_run(["sh", "-c", "yes | head -c 5000000"]).stdout))
"#;
    let t = Instant::now();
    ok(
        "proc",
        src,
        "[하나, 둘, 끝] {code: 3, stdout: nil, stderr: 경고\n}\nnil 5\n답 2\n답 4\n답 8\n답 16\n0\n그만\n5000000\n",
    );
    assert!(t.elapsed() < Duration::from_secs(15));
}

#[cfg(feature = "sqlite")]
mod sqlite {
    use super::*;

    #[test]
    fn queries_and_values() {
        let src = r#"
let db = db_open(":memory:")
db_exec(db, """
    create table t (id integer primary key, name text not null, score real, data blob);
    create index t_name on t (name);
""")
print(db.db_exec("insert into t (name, score) values (?, ?)", ["방", 1.5]))
print(db.db_exec("insert into t (name, data) values (:name, :data)", {name: "b", data: bytes_from_hex("00ff")}))
print(db.db_query("select * from t order by id"))
print(db.db_query("select name from t where score > ? or name = ?", [1, "x"]))
print(db.db_query("select count(*) as n, ? is null as empty, ? as yes from t", [nil, true]))
print(db.db_query("insert into t (name) values ('c') returning id, name"))
print(db.db_exec("update t set score = 0 where id > 1"))
fn err(f) {
    try { return f() } catch e { return e.kind + " " + e.message }
}
print(err(() => db_query(db, "select * form t")))
print(err(() => db_query(db, "select * from t where id = ?")))
print(err(() => db_query(db, "select * from t where id = ?", [1, 2])))
print(err(() => db_query(db, "select * from t where id = :id", {ID: 1})))
print(err(() => db_query(db, "select 1 where 1 = :a", {a: 1, b: 2})))
print(err(() => db_query(db, "select ?", [[1]])))
print(err(() => db_query(db, "delete from t")))
print(err(() => db_query(db, "select id, id from t")))
print(err(() => db_exec(db, "insert into t (id, name) values (1, 'x')")))
print(err(() => db_query(1, "select 1")))
db_close(db)
print(err(() => db_query(db, "select 1")), type(db), db)
"#;
        let want = "{changes: 1, last_id: 1}
{changes: 1, last_id: 2}
[{id: 1, name: 방, score: 1.5, data: nil}, {id: 2, name: b, score: nil, data: <bytes 2: 00ff>}]
[{name: 방}]
[{n: 2, empty: 1, yes: 1}]
[{id: 3, name: c}]
{changes: 2, last_id: 3}
value db_query(): near \"form\": syntax error (여기: form t)
value db_query(): SQL의 자리는 1개인데 값은 0개임
value db_query(): SQL의 자리는 1개인데 값은 2개임
argument db_query(): SQL의 :id에 넣을 값이 맵에 없음
argument db_query(): SQL에 :b이(가) 없음
argument db_query(): 1번째 값으로 List은(는) 넣을 수 없음 (json_stringify로 글로 바꿔 넣을 수 있음)
argument db_query(): 행을 돌려주지 않는 문장임 — db_exec를 써야 함
argument db_query(): 같은 이름의 열이 둘임: \"id\" — AS로 다른 이름을 붙여야 함
value db_exec(): UNIQUE constraint failed: t.id
argument db_query(): db_open이 돌려준 값이 필요함, Int 발견
io db_query(): 이미 닫힌 데이터베이스 Db <db>
";
        ok("db", src, want);
    }

    #[test]
    fn changes_count_only_the_rows_of_the_statement() {
        let src = r#"let db = db_open(":memory:")
db_exec(db, "create table a (id integer primary key); create table b (a_id references a(id) on delete cascade)")
print(db_exec(db, "insert into a values (1), (2); insert into b values (1), (1), (2)").changes)
print(db_exec(db, "delete from a where id = ?", [1]).changes, db_query(db, "select count(*) as n from b")[0].n)
print(db_exec(db, "delete from a where id = ?", [9]).changes, db_exec(db, "create table c (x)").changes)"#;
        ok("db_changes", src, "5\n1 1\n0 0\n");
    }

    #[test]
    fn transactions() {
        let d = Dir::new("tx");
        let mut src = format!("let path = \"{}/a.db\"\n", d.path());
        src += r#"
let db = db_open(path)
db_exec(db, "create table t (n integer)")
fn total() { return db_query(db, "select count(*) as n from t")[0].n }
fn add(n) { db_exec(db, "insert into t values (?)", [n]) }
print(db_transaction(db, fn() {
    add(1)
    add(2)
    return "결과"
}), total())
try {
    db_transaction(db, fn() {
        add(3)
        throw "되돌리기"
    })
} catch e { print(e, total()) }
db_transaction(db, fn() {
    add(4)
    try {
        db_transaction(db, fn() {
            add(5)
            throw "안쪽만"
        })
    } catch e { print(e, total()) }
    add(6)
})
print(total())
// 취소돼도 되돌린다. 끝나지 않는 질의도 끊긴다.
try {
    timeout(80, () => db_transaction(db, fn() {
        add(7)
        db_query(db, "with recursive r(n) as (select 1 union all select n + 1 from r) select max(n) as m from r")
    }))
} catch e { print(e.kind, total()) }
// 여러 작업이 한 연결을 함께 쓴다: 트랜잭션끼리 섞이지 않는다
parallel_map(range(50), fn(i) {
    db_transaction(db, fn() {
        let n = db_query(db, "select max(n) as m from t")[0].m
        add(n + 1)
    })
})
print(total(), db_query(db, "select max(n) as m from t")[0].m)
db_close(db)
let ro = db_open(path, {readonly: true})
print(db_query(ro, "select count(*) as n from t")[0].n)
fn kind(f) {
    try { return f() } catch e { return e.kind }
}
print(kind(() => db_exec(ro, "delete from t")), kind(() => db_open(path + "/x/y")), kind(() => db_open(path, {mode: 1})))
"#;
        ok("tx", &src, "결과 2\n되돌리기 2\n안쪽만 3\n4\ntimeout 4\n54 56\n54\nio io argument\n");
    }

    #[test]
    fn sandbox_blocks_attach() {
        let d = Dir::new("attach");
        let mut src = format!("let root = \"{}\"\n", d.path());
        src += r#"
fn kind(f) {
    try { return f() } catch e { return e.kind }
}
let db = db_open(root + "/ok/a.db")
db_exec(db, "create table t (n); insert into t values (1); vacuum")
print(kind(() => db_open(root + "/b.db")))
print(kind(() => db_exec(db, "attach '" + root + "/b.db' as b")))
print(kind(() => db_exec(db, "vacuum into '" + root + "/c.db'")))
print(kind(() => db_exec(db, "attach ? as b", [root + "/b.db"])))
print(len(db_query(db_open(":memory:"), "select 1")))
"#;
        std::fs::create_dir_all(d.0.join("ok")).unwrap();
        let (r, w) = (format!("--allow-read={}/ok", d.path()), format!("--allow-write={}/ok", d.path()));
        let (code, out, err) = cli("attach", &[&r, &w], &src);
        assert_eq!((code, out.as_str()), (Some(0), "permission\npermission\npermission\npermission\n1\n"), "{err}");
        assert!(!d.0.join("b.db").exists() && !d.0.join("c.db").exists());
    }
}

#[test]
fn split_and_find_on_bytes() {
    let src = r#"let b = bytes_from_str("a: 1\r\n\r\n") + bytes_from_hex("ff0d0a00")
let [head, body] = b.split("\r\n\r\n", 1)
print(head.bytes_to_str(), body, b.find(bytes_from_hex("0d0a00")), b.find("없음"), b.split("\r\n").len())
print("a=b=c".split("=", 1), " a  b c ".split(nil, 1), "a b".split(nil, 0), "a".split(",", 5))
try { b.split("") } catch e { print(e.message) }
try { "a".split(",", -1) } catch e { print(e.kind) }"#;
    let want =
        "a: 1 <bytes 4: ff0d0a00> 9 -1 4\n[a, b=c] [a, b c ] [a b] [a]\nsplit: 바이트의 구분자가 비어 있음\nargument\n";
    ok("split_bytes", src, want);
}

#[test]
fn passwords() {
    // 둘째 줄은 Django가 만든 것과 같은 형식 (Python hashlib.pbkdf2_hmac으로 계산)
    let src = r#"let h = password_hash("비밀", 1000)
print(h != password_hash("비밀", 1000), password_verify("비밀", h), password_verify("비밀 ", h))
print(password_verify("letmein", "pbkdf2_sha256$1000$salt1234$47sJZhaKyPGxwzF/dqjNCWAwna/O5DsruYDdjHfVW1w="))
for bad in ["", "평문", "pbkdf2_sha256$x$a$b", "md5$1$a$b", "pbkdf2_sha256$0$a$b"] {
    try { print(password_verify("a", bad)) } catch e { print(e.kind) }
}
try { password_hash("a", 1) } catch e { print(e.kind) }"#;
    ok("passwords", src, "true true false\ntrue\nvalue\nvalue\nvalue\nvalue\nvalue\nargument\n");
}
