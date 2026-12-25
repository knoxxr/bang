# bang

**순차적으로 생각하고, 병렬로 실행한다.** async/await도, GIL도, 락도 없는 스크립트 언어입니다.
`spawn` 한 단어면 평범한 함수가 여러 코어에서 돌고, 작업끼리는 값을 복사해 주고받으므로 데이터 레이스가 생길 자리가 없습니다.

```bang
// 주소 백 개를 한꺼번에(최대 16개씩) 가져온다
let pages = urls.parallel_map(url => http_get(url).body, 16)
print(f"가져온 페이지: {len(pages)}개")
```

같은 일을 Python으로 하려면 `aiohttp`에 `async def`·`await`·`gather`·`asyncio.run`이 필요하고, 그 함수를 부르는 모든 함수가
`async`로 물듭니다. bang에는 함수의 색이 하나뿐입니다.

실행 파일 하나에 HTTP 서버·클라이언트, SQLite, JSON, 정규식, 테스트, 포매터, 편집기용 언어 서버가 다 들어 있습니다.

> **정직한 한계**: 한 코어에서 bang은 CPython과 비슷합니다 — 함수 호출·산술은 1.3~1.6배 빠르고 문자열·맵·콜백은
> 1.5~1.7배 느립니다([벤치마크](bench/README.md)). bang이 이기는 곳은 **머신 전체**, 그리고 그 코드가 순차 코드와 똑같이
> 생겼다는 점입니다. 새 언어라 패키지 생태계는 거의 없습니다.

## 이런 언어입니다

```bang
// 설명 주석과 타입은 선택이다. 적으면 실행 전(bang check)과 실행 중에 모두 검사한다
type User = {name: str, email?: str, role: "admin" | "member"}

fn find(users: list[User], name: str) -> User? {
    for u in users {
        if u.name == name { return u }
    }
    return nil
}

let users = [{name: "지우", role: "admin"}, {name: "하나", role: "member", email: "hana@example.com"}]

for {name, email = "메일 없음"} in users { print(f"{name:<6} {email}") }

let user = find(users, "지우") ?? throw "없는 사용자"
print(match user.role {
    "admin" => "모두 할 수 있음"
    "member" => "읽기만"
})
```

**동시성** — 기다리는 문법이 없습니다. 값이 필요한 순간 저절로 기다립니다.

```bang
let a = spawn count_words("a.txt")        // 새 작업에서 시작하고 바로 돌아온다
let b = spawn count_words("b.txt")
print(a + b)                              // 여기서 둘 다 기다린다

let first = race([() => http_get(mirror1), () => http_get(mirror2)])   // 먼저 온 답만 쓰고 나머지는 취소
let page = timeout(3000, () => http_get(url))                          // 3초를 넘기면 에러
```

- 작업은 그것을 시작한 함수보다 오래 살지 않습니다. 하나가 실패하면 나머지를 취소하고 그 에러를 던집니다.
- 리스트·맵·문자열은 값입니다. 다른 작업에 넘기면 복사되므로(필요할 때만 실제로 복사) 락이 필요 없습니다.

**웹 서비스** — 요청마다 새 작업에서 처리합니다. 처리기 안에서 기다려도 다른 요청이 막히지 않습니다.

```bang
let http = import("std/http")
let db = db_open("todo.db")
db_exec(db, "CREATE TABLE IF NOT EXISTS todos (id INTEGER PRIMARY KEY, title TEXT NOT NULL)")

type NewTodo = {title: str}

http_serve("127.0.0.1:8080", http.logged(http.router({
    "GET /todos": _ => db_query(db, "SELECT * FROM todos"),
    "GET /todos/{id}": req => db_query(db, "SELECT * FROM todos WHERE id = ?", [req.params.id])[0] ?? throw http.error(404),
    "POST /todos": fn(req) {
        let {title} = http.body(req, NewTodo)          // 타입에 맞지 않으면 400
        return http.json({id: db_exec(db, "INSERT INTO todos (title) VALUES (?)", [title]).last_id}, 201)
    },
})))
```

**명령줄 도구** — 함수의 매개변수와 주석이 그대로 인자와 도움말이 됩니다.

```bang
// 큰 파일을 찾는다
fn big_files(
    pattern: str, // 찾을 파일 (예: "**/*.log")
    min_mb = 10, // 이보다 큰 것만
) {
    for path in glob(pattern) {
        let mb = file_size(path) / 1e6
        if mb >= min_mb { print(f"{mb:>8.1f}MB  {path}") }
    }
}

import("std/cli").run(big_files)                       // bang big.bang "**/*.log" --min-mb 50
```

여러 파일로 된 프로그램의 예는 [`examples/links`](examples/links)(명령줄 + 웹 + SQLite + 테스트)이고, 만드는 과정을
[실전 안내서](docs/GUIDE.md)에서 설명합니다.

## AI와 함께

- **함수가 곧 도구입니다.** 설명 주석이 있는 함수는 Claude에게 바로 줄 수 있고, `bang mcp 파일.bang`으로 다른 AI 앱(MCP)에
  내놓을 수도 있습니다. 스키마는 매개변수와 타입에서 만들고, 모델이 준 입력은 부르기 전에 검사합니다.
- **AI가 쓴 코드를 가둬서 실행합니다.** `--sandbox`는 파일·네트워크·프로세스·환경 변수를 모두 막고, `--allow-*`로 필요한 것만 엽니다.
  `--max-time`·`--max-memory`로 한도를 둡니다.
- **AI가 bang을 쓰기 쉽습니다.** 언어 전체가 [`llms.txt`](llms.txt) 하나에 들어가고(`bang doc llms`), `bang check --json`은 오류를
  위치·종류·고치는 법과 함께 JSON으로 냅니다.

```bang
// notes.bang
// 메모에서 글자를 찾는다
fn search(
    text: str, // 찾을 글자
    limit = 10,
) -> list[str] {
    return read_file("notes.txt").split("\n").filter(line => text in line)[:limit]
}
```

```bash
bang mcp --allow-read=notes.txt notes.bang             # Claude Desktop·Claude Code 등이 쓰는 MCP 서버
```

```bang
let claude = import("std/claude")
let notes = import("notes")
type Todos = list[{title: str, due?: str}]

let todos = claude.ask("메모에서 할 일을 뽑아 줘", {tools: [notes.search], output: Todos})
for {title} in todos { print(title) }                  // 타입으로 검사된 값
```

전체 예제는 [`examples/agent.bang`](examples/agent.bang)입니다. 열쇠: `ant auth login` 뒤
`export ANTHROPIC_AUTH_TOKEN=$(ant auth print-credentials --access-token)`
([ant CLI](https://platform.claude.com/docs/en/cli-sdks-libraries/cli/quickstart)), 또는 `ANTHROPIC_API_KEY`.

경로는 심볼릭 링크와 `..`를 풀어 비교하고, `spawn`이나 콜백 안에서 불러도 같은 검사를 받습니다. 다만 운영체제 수준의 격리는
아니므로 `--allow-run=sh`처럼 무엇이든 실행하는 프로그램은 허가하지 마세요([명세 17장](docs/SPEC.md)).

## 설치

macOS(Apple Silicon·Intel), Linux(x86_64·ARM64), Windows(x64)에서 돕니다.

```bash
brew install knoxxr/tap/bang                                  # macOS

curl --proto '=https' --tlsv1.2 -LsSf \
  https://github.com/knoxxr/bang/releases/latest/download/bang-installer.sh | sh      # Linux·macOS

cargo install --git https://github.com/knoxxr/bang            # 소스에서 (Rust 1.89 이상)
```

```powershell
# Windows
powershell -ExecutionPolicy Bypass -c "irm https://github.com/knoxxr/bang/releases/latest/download/bang-installer.ps1 | iex"
```

## 쓰는 법

```bash
bang script.bang                  # 실행 (첫 줄에 #!/usr/bin/env bang을 적으면 ./script.bang도)
bang                              # 대화형 셸
bang new myapp                    # 새 프로젝트 (main.bang, main_test.bang, bang.toml)
bang check                        # 실행하지 않고 오류와 타입 검사 (--json: 기계가 읽는 형식)
bang test --filter=login          # *_test.bang의 test_* 함수 실행
bang fmt                          # 들여쓰기 정리 (--check: CI용)
bang doc split                    # 내장 함수·모듈의 문서
bang build -o myapp main.bang     # bang이 없는 컴퓨터에서도 도는 실행 파일 하나
bang --sandbox generated.bang     # 아무 권한 없이 실행 (--allow-read=./data --allow-net=api.example.com …)
```

`bang help`가 전체 명령을 보여 줍니다. VS Code 확장은 [`editors/vscode-bang`](editors/vscode-bang)에 있고, 다른 편집기는
언어 서버(`bang lsp`)를 쓰면 됩니다 — 오류 표시, 자동 완성, 정의로 이동, 이름 바꾸기, 포맷.

오류는 어디서 왜 났는지, 비슷한 이름이 있으면 무엇을 쓰려던 것인지까지 알려 줍니다.

```
[8:10] 타입 오류: 모듈 'db'에 'find_usr'이(가) 없습니다 — 'find_user'을(를) 쓰려던 것 아닌가요?
    |
  8 | let me = db.find_usr(1)
    |          ^
```

### 모듈과 패키지

`import("lib/store.bang")`은 그 파일의 최상위 이름들을 맵으로 돌려줍니다. 경로는 import를 쓴 파일 기준이고, 모듈은 한 번만 실행됩니다.
이름이 `_`로 시작하면 모듈 안에서만 쓴다는 뜻입니다.

패키지는 중앙 저장소 없이 git에서 받습니다. `bang.toml`(원하는 판)과 `bang.lock`(실제 커밋)을 함께 커밋하면 어디서나 같은 코드를
받고, 받을 때 패키지의 코드를 실행하지 않습니다.

```bash
bang add https://github.com/user/mathutils@v1.0.0     # import("mathutils")
bang install --locked                                 # CI: 잠금 파일 그대로
```

## 내장 함수와 표준 모듈

내장 함수는 import 없이 바로 쓰고, 첫 인자를 앞에 놓아 메서드처럼 부를 수 있습니다: `split(s, ",")` = `s.split(",")`.
`xs.sort()`·`xs.push(v)`는 `xs`를 바꾸지 않고 **새 값을 돌려줍니다**. 자세한 설명은 `bang doc 이름`으로 봅니다.

| 분류 | 함수 |
|---|---|
| 타입·변환 | `str` `int` `float` `bool` `type` `len` `format` `schema(T)` `validate(T, v)` `fn_info(f)` |
| 리스트 | `push` `pop` `sort` `sort_by` `reverse` `map` `filter` `reduce` `any` `all` `sum` `flat` `enumerate` `zip` `range` `slice` `index_of` `unique` `union` `intersect` `difference` |
| 맵 | `keys` `values` `has` `get(m, k, 기본값)` `merge` `omit` |
| 문자열 | `split` `join` `trim` `trim_start` `trim_end` `replace` `contains` `starts_with` `ends_with` `upper` `lower` `find` `chars` `repeat` `ord` `chr` |
| 수학 | `idiv`(정수 몫 — `/`는 항상 float) `abs` `sqrt` `floor` `ceil` `round` `pow` `min` `max` `gcd` `clamp` `sign` `sin` `cos` `tan` `log` `log10` `exp` `pi()` `e()` |
| 동시성 | `parallel_map(xs, f, 동시 수)` `timeout(ms, f)` `race(fns)` `cancel(f)` `is_done(f)` `wait(f)` `channel(n)` `send` `recv` `select` `close` `sleep(ms)` |
| 파일 | `read_file` `write_file` `file_append` `file_read_bytes` `file_each_line` `file_exists` `file_size` `file_info` `file_copy` `file_move` `file_remove` `glob` `list_dir` `is_dir` `dir_create` `dir_remove` `temp_dir` `path_join` `path_basename` `path_dirname` `path_ext` `path_abs` `asset` |
| 데이터 | `json_parse` `json_stringify` `csv_parse` `csv_stringify` `db_open` `db_query` `db_exec` `db_transaction` `db_close`(SQLite) |
| 정규식 | `regex_match` `regex_find` `regex_find_all` `regex_groups` `regex_groups_all` `regex_replace` `regex_split` `regex_escape` — 어떤 패턴도 입력 길이에 비례한 시간 |
| HTTP | `http_get` `http_post` `http_request`(연결 재사용·리다이렉트·프록시·줄 단위 스트리밍) `http_serve`(스트리밍·파일·정상 종료) |
| 소켓 | `tcp_listen` `tcp_accept` `tcp_connect` `tcp_read` `tcp_read_until` `tcp_read_bytes` `tcp_write` `tcp_send_file` `tcp_set_timeout` `tcp_close` `serve_event` |
| 바이트·부호화 | `bytes_from_str` `bytes_to_str` `bytes_from_hex` `bytes_to_hex` `base64_encode` `base64_decode` `url_encode` `url_decode` `url_parse` |
| 암호 | `hash` `hmac` `password_hash` `password_verify` `random_bytes` `uuid` |
| 시간·난수 | `now_ms` `format_time` `parse_time` `random` `random_int` |
| 프로그램 | `print` `print_err` `input` `args` `exit` `env_get` `env_cwd` `proc_run` `import` `is_main` `capture` `assert` `assert_eq` |

| 표준 모듈 | 하는 일 |
|---|---|
| `import("std/http")` | 라우터, JSON·폼·쿼리를 타입으로 읽기, 쿠키와 서명, 파일 보내기, SSE, 미들웨어, 시험용 서버 |
| `import("std/cli")` | 함수를 명령줄 도구로 |
| `import("std/log")` | 시각·수준·항목이 붙은 로그 |
| `import("std/claude")` | Claude API: 질문, 대화, 타입에 맞는 답, 도구 쓰기 |
| `import("std/mcp")` · `import("std/tool")` | MCP 서버와 클라이언트 · 함수를 도구로 |

## 문서

| | |
|---|---|
| [튜토리얼](docs/TUTORIAL.md) | 따라 하며 배우는 입문. 먼저 읽으세요 |
| [실전 안내서](docs/GUIDE.md) | 여러 파일·데이터베이스·로그인·테스트·배포까지, 프로그램 하나를 끝까지 |
| [위키](https://github.com/knoxxr/bang/wiki) ([원본](wiki/Home.md)) | 주제별 매뉴얼 |
| [언어 명세](docs/SPEC.md) | 문법과 의미의 정본 |
| [왜 bang인가](docs/WHY.md) | Python의 `threading`·`multiprocessing`·`asyncio`와 비교 |
| [헌법](docs/PHILOSOPHY.md) · [비전](docs/VISION.md) | 무엇을 넣고 무엇을 넣지 않는가 |

## 개발

```bash
cargo build --release                        # target/release/bang
cargo test                                   # 전체 테스트
cargo clippy --all-targets -- -D warnings    # 린트
cargo build --no-default-features            # HTTPS·SQLite 없이
```

렉서와 파서부터 바이트코드 VM, 작업 스케줄러, 정규식 엔진, HTTP까지 Rust로 처음부터 만들었습니다. 외부 의존성은 운영체제의
소켓 알림을 감싼 `polling`, TLS(`rustls`·`webpki-roots`), SQLite(`rusqlite`)뿐이고 뒤의 둘은 뺄 수 있습니다.
`bang compile`(C로 옮겨 네이티브 실행 파일 만들기)은 정수·문자열·함수만 되는 실험 기능입니다 — 배포에는 `bang build`를 쓰세요.

## 라이선스

[MIT](LICENSE)

---

## English summary

**bang** is a small, dynamically typed scripting language where you think sequentially and run in parallel. There is no
async/await (no function coloring), no GIL, and no locks: `spawn` makes an ordinary function call run on another core, and
values (lists, maps, strings) are copied across task boundaries, so tasks cannot race on shared language values.

```bang
// Fetch URLs concurrently, at most 16 at a time.
let pages = urls.parallel_map(url => http_get(url).body, 16)
print(f"fetched {len(pages)} pages")
```

- **Install**: `brew install knoxxr/tap/bang`, or the shell / PowerShell installers above.
- **Structured concurrency**: a task never outlives the function that spawned it; when one fails, its siblings are cancelled and the
  error propagates. `timeout`, `race` and `cancel` work on any code, including blocking I/O.
- **Batteries included**: HTTP client and server, SQLite, JSON, linear-time regex, CLI argument parsing, tests, a formatter and a
  language server (`bang lsp`) are in the single executable. `bang build` turns a program into a standalone executable.
- **Optional types**: records, unions, literal types and `match`, checked before running (`bang check`) and at run time; the same
  types give you JSON Schema.
- **Functions are AI tools.** Any documented function can be handed to Claude (`import("std/claude")`) or served over MCP with
  `bang mcp file.bang`; schemas come from the signature and inputs are validated before the call.
- **Permission mode** for AI-generated or untrusted scripts: `bang --sandbox x.bang` denies file, network, process and environment
  access; grant only what is needed with `--allow-read=./data --allow-net=api.example.com`. This is not OS-level isolation (SPEC §17).
- **Honest limits**: on one core bang is roughly on par with CPython — calls and arithmetic 1.3–1.6× faster, strings, maps and
  callbacks 1.5–1.7× slower ([benchmarks](bench/README.md)). The package ecosystem is close to empty, and the documentation is
  written in Korean first ([tutorial](docs/TUTORIAL.md), [spec](docs/SPEC.md)). [`llms.txt`](llms.txt) gives an LLM enough
  context to write bang.
