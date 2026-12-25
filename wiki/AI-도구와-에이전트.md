# AI 도구와 에이전트

bang에서는 **설명 주석과 타입이 있는 함수가 곧 AI의 도구**입니다. 같은 함수를 명령줄에서 부르고, Claude에게 쥐여 주고, MCP 서버로 내놓을 수 있습니다. 스키마를 따로 쓸 필요가 없습니다.

## Claude에게 묻기 — `std/claude`

<!-- norun -->
```bang
let claude = import("std/claude")

print(claude.ask("바다에 대한 짧은 시를 써 줘"))
```

열쇠는 환경 변수에서 읽습니다. 둘 중 하나를 준비하세요.

```bash
ant auth login      # 브라우저로 로그인 (ant CLI: https://platform.claude.com/docs/en/cli-sdks-libraries/cli/quickstart)
export ANTHROPIC_AUTH_TOKEN=$(ant auth print-credentials --access-token)

export ANTHROPIC_API_KEY=...      # 또는 API 열쇠
```

기본 모델은 `claude-opus-5-6`이고 `{model: "..."}`로 바꿉니다. 이 모델은 30일 데이터 보존이 필요하므로, 보존하지 않기로 계약한 조직은 `claude-opus-5-5`를 쓰세요.

### 타입에 맞는 답

`output`에 타입을 주면 글이 아니라 **값**이 돌아옵니다. 모양이 다르면 에러가 되므로 뒤의 코드는 안심하고 쓸 수 있습니다.

<!-- norun -->
```bang
type Receipt = {
    store: str, // 가게 이름
    total: int, // 합계 (원)
    items: list[{name: str, price: int}],
}

let r = claude.ask([claude.file("영수증.jpg"), "이 영수증을 읽어 줘"], {output: Receipt})
print(r.store, r.total)
```

필드 옆 주석은 모델에게 전해지는 설명입니다. `map`과 자기 자신을 품은 타입은 쓸 수 없습니다.

### 여러 개를 동시에

<!-- norun -->
```bang
let summaries = parallel_map(glob("reports/*.md"), fn(path) {
    return claude.ask([claude.file(path), "세 줄로 요약해 줘"])
}, 8)    // 한 번에 8개씩
```

### 생성되는 대로 보기, 이어지는 대화

<!-- norun -->
```bang
let chat = claude.chat({system: "친절한 여행 안내원", on_text: s => print_err(s)})
chat.ask("제주도 사흘 일정을 짜 줘")
chat.ask("둘째 날은 비가 온대")
print(chat.usage().output_tokens)
```

## 함수를 쥐여 주기

<!-- norun -->
```bang
// 재고를 확인한다.
fn stock(
    item: str, // 상품 이름
) {
    return db_query(db, "SELECT count FROM items WHERE name = ?", [item])
}

print(claude.ask("사과와 배 중 어느 쪽이 더 많이 남았어?", {tools: [stock]}))
```

모델이 `stock`을 부르면 실행해서 결과를 돌려주고, 답이 나올 때까지 되풀이합니다.

- 입력은 **부르기 전에 타입으로 검사**합니다. 틀리면 함수는 실행되지 않고, 모델이 까닭을 읽고 고쳐 부릅니다.
- 함수가 던진 에러도 프로그램을 끝내지 않고 모델에게 갑니다.
- `approve: fn(name, input) { ... }`가 `false`를 돌려주면 그 호출은 실행하지 않습니다. 되돌릴 수 없는 일(삭제, 결제, 메일)에 쓰세요.
- 무엇을 시키든 [권한 모드](도구#권한-모드--ai가-쓴-코드를-안심하고-실행)가 마지막 울타리입니다: `bang --allow-read=./data --allow-net=api.anthropic.com --allow-env agent.bang`

전체 예제: [`examples/agent.bang`](https://github.com/knoxxr/bang/blob/main/examples/agent.bang) — 폴더의 코드를 찾아 읽고 물음에 답하는 조수.

### 실패 다루기

| `e.kind` | 언제 |
|---|---|
| `api` | API가 거절 (`e.status`, `e.type`, `e.request_id`). 붐빔과 연결 끊김은 두 번까지 저절로 다시 보냅니다 |
| `refusal` | 모델이 답하기를 거절 (`e.category`) |
| `truncated` | 답이 `max_tokens`에서 잘림 (`e.text`에 받은 데까지) |
| `limit` | 도구를 `max_turns`번 불러도 답이 나오지 않음 |
| `type` | 답이 `output` 타입에 맞지 않음 |

## MCP 서버 만들기

[MCP](https://modelcontextprotocol.io)는 AI 앱(Claude Desktop, Claude Code, 여러 편집기)이 바깥 도구를 쓰는 표준입니다. bang 파일은 코드 한 줄 더하지 않고 서버가 됩니다.

<!-- norun -->
```bang
// notes.bang

// 메모를 하나 더한다.
fn add_note(text: str) {
    file_append("notes.txt", text + "\n")
    return "적었습니다"
}

// 메모에서 글자를 찾는다.
fn search(
    text: str, // 찾을 글자
    limit: int = 10,
) -> list[str] {
    return filter(split(read_file("notes.txt"), "\n"), line => text in line)[:limit]
}

fn helper(x) { return x }    // 설명 주석이 없으면 도구가 되지 않는다
```

앱의 설정에는 이렇게 적습니다.

```json
{
  "mcpServers": {
    "notes": {
      "command": "bang",
      "args": ["mcp", "--allow-read=/home/me/notes.txt", "--allow-write=/home/me/notes.txt", "/home/me/notes.bang"]
    }
  }
}
```

- 도구가 `print`한 것은 stderr로 가므로 프로토콜을 망치지 않습니다.
- 호출마다 새 작업에서 돕니다. 느린 도구가 다른 호출을 막지 않지만, 함수 밖 변수에 담은 값은 다음 호출에서 보이지 않습니다 — 상태는 파일이나 [데이터베이스](표준-라이브러리#데이터베이스)에 두세요.
- `bang mcp --http 127.0.0.1:8000 notes.bang`은 HTTP로 엽니다. 이미 있는 웹 서버에 붙이려면 `mcp.handler`를 씁니다.

<!-- norun -->
```bang
let http = import("std/http")
let mcp = import("std/mcp")

http_serve("127.0.0.1:8000", http.router({
    "GET /": req => "안녕하세요",
    "/mcp": mcp.handler([add_note, search]),
}))
```

HTTP로 바깥에 열 때는 인증을 직접 해야 합니다: 처리기를 감싸 `req.headers`의 토큰을 확인하세요.

### 명령줄 도구와 함께

`is_main()`은 파일이 직접 실행됐을 때만 `true`입니다. 그래서 한 파일이 명령줄 도구이면서 MCP 서버이고, 다른 프로그램이 import하는 모듈도 됩니다.

```bang
let cli = import("std/cli")

// 두 수를 더한다.
fn add(a: int, b: int = 1) { return a + b }

if is_main() and len(args()) > 1 { cli.run({add: add}) }
print(add(1, 2))
```

```text
3
```

## 다른 MCP 서버의 도구 쓰기

<!-- norun -->
```bang
let mcp = import("std/mcp")
let claude = import("std/claude")

mcp.with_client(["npx", "-y", "@modelcontextprotocol/server-everything"], fn(server) {
    print(server.tools().map(t => t.name))
    print(server.call("echo", {message: "안녕"}))
    print(claude.ask("도구를 써서 2와 3을 더해 줘", {tools: server.tools()}))    // 그대로 넘기면 된다
})
```

URL을 주면 HTTP 서버에 붙습니다: `mcp.with_client("https://example.com/mcp", use, headers = {Authorization: "Bearer ..."})`. 함수가 끝나면 실행한 서버도 정리됩니다.
