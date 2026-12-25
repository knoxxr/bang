# 실전 안내서 — 프로그램 하나를 끝까지

이 문서는 [`examples/links`](../examples/links)를 만드는 과정입니다. 링크를 모아 두는 작은 프로그램이고, 명령줄 도구이면서 웹
서비스입니다. 데이터베이스, 입력 검사, 동시 작업, 로그인, 테스트, 배포가 모두 나옵니다. 문법은 [튜토리얼](TUTORIAL.md)에서
먼저 익히세요.

```
examples/links/
  bang.toml            이름과 의존성
  main.bang            명령줄: 무엇을 할 수 있는가
  lib/store.bang       저장소: SQLite
  lib/checker.bang     링크 확인: 동시 작업
  lib/web.bang         웹 화면과 JSON API
  lib/*_test.bang      테스트
  public/              그림·스타일 등 딸린 파일
```

직접 돌려 보면서 읽으세요.

```bash
cd examples/links
bang main.bang add https://example.com --tag 읽을거리
bang main.bang list
LINKS_PASSWORD=비밀 bang main.bang serve        # http://127.0.0.1:8080
```

## 1. 새 프로젝트

```bash
bang new links && cd links
```

`main.bang`, `main_test.bang`, `bang.toml`이 생깁니다. 고칠 때마다 이 세 가지를 돌리고, CI에도 그대로 넣으세요.

```bash
bang check          # 모든 파일의 오류와 타입 (실행하지 않는다)
bang test           # *_test.bang의 test_* 함수
bang fmt --check    # 들여쓰기
```

VS Code에서는 [확장](../editors/vscode-bang)이 저장하기 전에 오류를 보여 줍니다.

**파일을 나누는 기준**은 "무엇을 아는가"입니다. `store`만 SQL을 알고, `web`만 HTTP를 알고, `main`만 명령줄을 압니다. 모듈은 맵이라서
순환 import를 할 수 없으니, 아래쪽 모듈이 위쪽을 모르게 두면 저절로 정리됩니다. 모듈 안에서만 쓰는 이름은 `_`로 시작합니다.

## 2. 데이터의 모양부터

주고받는 값에 이름을 붙입니다. 타입은 문서이면서 검사이고, 나중에 JSON 본문을 검사할 때도 그대로 씁니다.

```bang
// 저장된 링크
type Link = {
    id: int,
    url: str,
    title: str,
    tags: list[str],
    status: int?, // 마지막으로 확인한 HTTP 상태 (확인 전이면 nil, 연결되지 않으면 0)
    created: int,
}

// 새로 넣을 링크
type NewLink = {
    url: str,
    title?: str?, // 없으면 호스트 이름
    tags?: list[str],
}
```

`status: int?`는 "있지만 nil일 수 있는 필드", `title?: str`는 "없을 수 있는 필드"입니다. 바깥에서 온 값의 모양과 저장한 값의 모양을
나누면, 안쪽 코드는 `tags`가 늘 있다고 믿어도 됩니다.

모든 곳에 타입을 적을 필요는 없습니다. **모듈의 바깥으로 나가는 함수**의 매개변수와 반환값에 적는 것이 가장 이득입니다 — `bang check`가
부르는 쪽의 실수(오타, 빠진 인자, 없는 필드)를 거기서 잡습니다.

## 3. 데이터베이스

SQLite가 들어 있어서 설치할 것이 없습니다.

```bang
let rows = db_query(db, "SELECT * FROM links WHERE id = ?", [id])      // [{id: 1, url: …}, …]
let done = db_exec(db, "DELETE FROM links WHERE id = ?", [id])         // {changes: 1, last_id: …}
```

- 값은 **반드시** `?`나 `:이름`으로 넣습니다. SQL 글에 `f"{…}"`로 끼우면 SQL 주입에 뚫립니다.
- 여러 문장이 함께 되거나 함께 안 돼야 하면 `db_transaction(db, fn() { … })`로 묶습니다. 안에서 에러가 나면 되돌립니다.
- 연결은 여러 작업이 함께 쓸 수 있습니다. 한 번에 하나씩 차례를 지킵니다.

**표의 모양이 바뀔 때** — 이미 나눠 준 프로그램의 데이터베이스에는 예전 표가 들어 있습니다. 바꾸는 문장을 차례로 쌓아 두고, 어디까지
했는지를 SQLite의 `user_version`에 적으면 됩니다.

```bang
let MIGRATIONS = [
    """
    CREATE TABLE links (
        id INTEGER PRIMARY KEY,
        url TEXT NOT NULL UNIQUE
    );
    """,
    "ALTER TABLE links ADD COLUMN status INTEGER",       // 다음 판에서 더한 것 — 앞의 것은 고치지 않는다
]

fn open(path: str) {
    let db = db_open(path)
    let version = db_query(db, "PRAGMA user_version")[0].user_version
    for i, sql in enumerate(MIGRATIONS) {
        if i < version { continue }
        db_transaction(db, fn() {
            db_exec(db, sql)
            db_exec(db, f"PRAGMA user_version = {i + 1}")
        })
    }
    return db
}
```

## 4. 잘못된 입력과 진짜 오류를 나누기

사용자가 잘못 넣은 것과 프로그램이 잘못된 것은 다르게 다뤄야 합니다. 앞의 것은 까닭을 알려 주면 되고, 뒤의 것은 호출 경로가 필요합니다.
`throw`로 맵을 던지고 `kind`로 구별합니다.

```bang
if parts.scheme not in ["http", "https"] {
    throw {kind: "invalid", message: f"http 주소가 아닙니다: {link.url}"}
}
```

받는 쪽은 자기가 아는 것만 처리하고 **나머지는 다시 던집니다**. 다시 던져도 처음 난 자리와 호출 경로가 남습니다.

```bang
fn try_add(db, link) {
    try {
        return store.add(db, link)
    } catch e {
        if e.kind == "invalid" { cli.fail(e.message) }       // 명령줄: 메시지만 보이고 끝낸다
        throw e
    }
}
```

같은 `invalid`를 웹 쪽에서는 `throw http.error(400, e.message)`로 바꿉니다. 저장소는 명령줄도 HTTP도 모릅니다.

없을 수 있는 값은 에러가 아니라 `nil`로 돌려주고, 부르는 쪽이 정합니다: `store.find(db, id) ?? throw http.error(404)`.

## 5. 명령줄

`cli.run`에 함수를 주면 매개변수가 인자가 되고, 기본값이 있으면 `--이름` 옵션이 되고, 주석이 `--help`가 됩니다.

```bang
// 저장한 링크를 보여 준다.
fn list_links(
    text = "", // 주소나 제목에 든 글
    tag: str? = nil, // 이 태그가 붙은 것만
) {
    for l in store.search(store.open(DB), text, tag) {
        print(f"{l.id:>4}  {l.title}  {l.url}")
    }
}

if is_main() {
    cli.run({add, list: list_links, check, import: import_csv, serve})
}
```

`is_main()`은 이 파일을 직접 실행했을 때만 참입니다. 테스트가 `main.bang`을 import해도 명령이 실행되지 않습니다.

설정은 환경 변수로 받고(`env_get("LINKS_DB", "links.db")`), 암호 같은 비밀은 기본값을 두지 말고 없으면 멈추세요.

```bang
let password = env_get("LINKS_PASSWORD") ?? cli.fail("LINKS_PASSWORD 환경 변수가 필요합니다")
```

## 6. 동시에 하기

링크 천 개가 살아 있는지 확인하는 일은 대부분 기다리는 시간입니다. 동시에 열여섯 개씩 하려면 `parallel_map`의 마지막 인자만 주면 됩니다.

```bang
let statuses = parallel_map(links, link => check(link.url), 16)
```

천 개가 다 끝나야 결과를 볼 수 있다는 점이 아쉬우면, 끝나는 대로 채널에 넣고 받는 쪽에서 하나씩 처리합니다. 데이터베이스에 쓰는 일과
화면에 찍는 일은 받는 쪽 한 곳에서만 합니다.

```bang
fn check_all(links: list, done: fn, workers = 16) {
    let results = channel()
    spawn fn() {
        parallel_map(links, link => send(results, {link, status: check(link.url)}), workers)
        close(results)
    }()
    for {link, status} in results { done(link, status) }
}
```

알아 둘 것:

- 작업은 바깥 변수의 **사본**을 받습니다. 작업 안에서 `count += 1`을 해도 바깥의 `count`는 그대로입니다. 결과는 돌려주거나 채널로 보냅니다.
- `check_all`이 끝나면 안에서 시작한 작업도 끝나 있습니다. 어딘가에 남아서 도는 작업은 없습니다.
- 채널을 채우던 작업이 중간에 실패하면 그 에러가 `for {link, status} in results`에서 던져집니다. 오지 않을 값을 기다리며 멈추지 않습니다.
- 바깥 세상은 느립니다. 모든 요청에 시한을 두세요. `http_get`은 기본 10초이고 `{timeout_ms: 5000}`으로 바꿉니다. 여러 단계를 묶어 시한을
  두려면 `timeout(5000, fn() { … })`입니다.

## 7. 웹

처리기는 요청 맵을 받아 응답을 돌려주는 함수입니다. 라우터는 `"메서드 경로"`에서 처리기로 가는 맵이고, 미들웨어는 처리기를 받아
처리기를 돌려주는 함수입니다. 특별한 문법은 없습니다.

```bang
// 로그인한 사용자만 처리기를 부른다.
fn _private(secret: str, handler: fn) -> fn {
    return fn(req) {
        if http.unsign(http.cookies(req)?.session, secret) == nil { return http.redirect("/login") }
        return handler(req)
    }
}
```

**입력은 문 앞에서 검사합니다.** 타입을 주면 맞지 않는 요청은 처리기에 오기 전에 400이 됩니다.

```bang
let link = http.body(req, store.NewLink)                   // JSON 본문
let {url, tags = ""} = http.form(req, AddForm)             // HTML 폼
let {q = "", page = 1} = http.query(req, Search)           // ?q=…&page=2 — page는 int가 된다
```

**화면에 넣는 글은 `http.escape`를 거칩니다.** 사용자가 넣은 `<script>`가 코드로 돌지 않게 합니다.

**로그인**은 세 가지면 됩니다. 암호는 `password_hash`로 바꾼 것만 저장하고, `password_verify`로 확인하고, 로그인했다는 사실은 서명한
쿠키로 들고 다니게 합니다.

```bang
if not password_verify(given, password) or name != user { return http.redirect("/login", 303) }
let session = http.sign({user}, secret, max_age = WEEK)
return http.with_headers(http.redirect("/", 303), {"Set-Cookie": http.cookie("session", session, max_age = WEEK)})
```

`http.cookie`의 기본값은 `HttpOnly; Secure; SameSite=Lax`입니다. 서명은 내용을 감추지 않으니 비밀을 넣지는 마세요.

**요청 사이에는 변수를 공유하지 않습니다.** 요청마다 새 작업이고, 작업은 사본을 받습니다. 남겨야 할 것은 데이터베이스에 둡니다.

서버를 인터넷에 열 때는 앞에 TLS를 맡는 프록시(nginx, Caddy, 클라우드의 로드 밸런서)를 둡니다 — `http_serve`는 HTTPS를 직접 받지
않습니다. 종료 신호(Ctrl+C, `SIGTERM`)를 받으면 새 요청을 받지 않고 하던 요청을 마친 뒤 끝납니다.

## 8. 테스트

테스트는 평범한 함수입니다. 준비가 필요하면 함수로 만들어 부릅니다. 데이터베이스는 `":memory:"`로 열면 파일이 남지 않고 빠릅니다.

```bang
let store = import("store.bang")

fn _filled() {
    let db = store.open(":memory:")
    store.add(db, {url: "https://a.example/", title: "가", tags: ["언어"]})
    return db
}

fn test_same_url_only_adds_tags() {
    let db = _filled()
    let again = store.add(db, {url: "https://a.example/", title: "다른 제목", tags: ["새것"]})
    assert_eq([again.id, again.title, again.tags], [1, "가", ["새것", "언어"]])
}
```

웹은 **진짜 서버를 띄워** 시험합니다. `http.with_server`가 빈 포트에 띄우고, 함수가 끝나면 멈춥니다. 가짜 요청을 만들 필요가 없습니다.

```bang
fn test_login_is_required() {
    http.with_server(web.app(store.open(":memory:"), "admin", PASSWORD, SECRET), fn(url) {
        assert_eq(http_get(url + "/api/links").status, 401)
    })
}
```

바깥 서비스를 부르는 코드도 같은 방법으로 시험합니다. 그 서비스인 척하는 라우터를 띄우고 주소를 넘기면 됩니다. `web_test`의
`test_checker_reports_every_link`가 그렇게 합니다. 테스트 하나하나는 서로 격리되어 있어서 모듈의 변수를 바꿔도 다음 테스트에 남지 않습니다.

`password_hash`는 일부러 느립니다. 테스트에서는 반복 횟수를 줄이세요: `password_hash("비밀", 1000)`.

## 9. 나눠 주기

```bash
bang build --include public -o links main.bang
./links add https://example.com
```

실행 파일 하나에 모든 모듈과 `asset()`으로 읽는 파일이 들어갑니다. 받는 컴퓨터에 bang이 없어도 됩니다. 서버에 올릴 때는 이 파일과
데이터베이스 파일이 전부입니다.

권한을 새겨 두면 그 밖의 일은 할 수 없는 실행 파일이 됩니다.

```bash
bang build --include public --allow-net --allow-env=LINKS_DB,LINKS_PASSWORD,LINKS_SECRET \
           --allow-read=. --allow-write=. -o links main.bang
```

## 10. 느릴 때

1. **어디가 느린지부터 잽니다.** `let t = now_ms()` … `print_err(f"{now_ms() - t}ms")`면 대개 충분합니다.
2. **기다리는 시간이면 동시에 합니다.** 네트워크·파일·외부 프로그램은 `parallel_map`이나 `spawn`이면 됩니다.
3. **계산이면 덩어리로 나눠 동시에 합니다.** 작은 일을 십만 번 `spawn`하는 것보다 큰 덩어리 여덟 개가 낫습니다. `parallel_map`은 원소가
   많으면 알아서 묶습니다.
4. **데이터베이스면 색인과 트랜잭션입니다.** 많이 넣을 때는 `db_transaction` 하나로 묶으면 수십 배 빨라집니다.
5. 리스트에 하나씩 더하는 `xs += [v]`와 `m[k] = v`는 빠릅니다(제자리에서 바꿉니다). `xs = [v] + xs`는 매번 전부 복사합니다.
6. 큰 파일은 `read_file` 대신 `file_each_line(path, fn(line) { … })`으로 한 줄씩 읽습니다.

한 코어의 계산 속도는 CPython과 비슷합니다([벤치마크](../bench/README.md)). 숫자 계산이 전부인 프로그램이라면 다른 언어가 맞습니다.

## 더 보기

- [`examples/`](../examples/) — 짧은 예제들. `web_api.bang`(REST API), `agent.bang`(AI 도구), `llm_fanout.bang`(스트리밍)
- [언어 명세](SPEC.md) — 정확한 규칙
- `bang doc` — 내장 함수와 표준 모듈의 문서
