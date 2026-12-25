# bang 튜토리얼 — 따라 하며 배우기

bang은 평범한 함수를 `spawn` 한 단어로 동시에 실행하는 동적 타입 언어입니다. `async`/`await`도, GIL도, 락도 없습니다.

위에서 아래로 따라 하면 됩니다. 예제는 모두 그대로 실행되고, 적힌 출력은 CI가 실제 출력과 비교합니다.

> 다 읽었다면 [실전 안내서](GUIDE.md)에서 프로그램 하나를 끝까지 만들어 보세요. 정확한 규칙은 [SPEC.md](SPEC.md)에 있습니다.

1. [설치와 첫 실행](#1-설치와-첫-실행) · 2. [값과 변수](#2-값과-변수) · 3. [문자열](#3-문자열) · 4. [리스트와 맵](#4-리스트와-맵) ·
5. [조건과 반복](#5-조건과-반복) · 6. [함수](#6-함수) · 7. [match](#7-match) · 8. [에러 처리](#8-에러-처리) ·
9. [타입](#9-타입) · 10. [동시성](#10-동시성) · 11. [파일 나누기](#11-파일-나누기) · 12. [표준 라이브러리](#12-표준-라이브러리) ·
13. [테스트와 도구](#13-테스트와-도구)

---

## 1. 설치와 첫 실행

```bash
# macOS
brew install knoxxr/tap/bang

# Linux / macOS (스크립트)
curl --proto '=https' --tlsv1.2 -LsSf \
  https://github.com/knoxxr/bang/releases/latest/download/bang-installer.sh | sh

# 소스에서
cargo install --git https://github.com/knoxxr/bang
```

`hello.bang`에 한 줄을 쓰고 실행합니다.

```bang
print("hello, bang")
```

```bash
bang hello.bang              # 파일 실행
bang                         # 한 줄씩 해 보기 (REPL)
echo 'print(1 + 2)' | bang -  # 표준 입력
bang doc split               # 내장 함수의 설명과 예제
```

첫 줄에 `#!/usr/bin/env bang`을 쓰고 실행 권한을 주면 `./hello.bang`으로도 실행됩니다.

---

## 2. 값과 변수

`let`으로 선언하고, 다시 넣을 때는 `let` 없이 씁니다. 선언하지 않은 이름에 넣으면 오류입니다.

```bang
let name = "민수"
let age = 30
age += 1                       // age = age + 1
print(name, age, type(age))

print(7 + 2 * 3, 10 % 3, 1 < 2 and not false)
print(10 / 4, 10 / 5)          // 나눗셈은 언제나 소수
print(idiv(10, 4))             // 정수 몫
print(1_000_000, 0xff, 1e3)
```

출력:

```text
민수 31 Int
13 1 true
2.5 2.0
2
1000000 255 1000.0
```

문장은 줄바꿈으로 끝납니다. 줄 끝이 연산자나 콤마이면 다음 줄로 이어집니다. 한 줄에 문장을 여럿 쓰려면 `;`로 나눕니다.

"값이 없음"은 `nil`입니다. `??`는 왼쪽이 `nil`일 때 오른쪽을 씁니다. 조건에서는 `false`·`nil`·`0`·빈 글·빈 리스트·빈 맵이 거짓입니다.

**숫자와 글은 섞이지 않습니다.** `1 + "2"`는 조용히 바뀌지 않고 에러가 납니다. 정수가 64비트를 넘어도 에러입니다.

---

## 3. 문자열

값을 끼워 넣을 때는 `f"…{식}…"`을 씁니다. 콜론 뒤에 모양을 적을 수 있습니다.

```bang
let user = {name: "영희", score: 87.456}
print(f"{user.name}: {user.score:.1f}점")
print(f"[{42:>6}] [{42:<6}] [{42:06}] [{1234567:,}]")

let line = "  id=7, tag=새 글  "
let [id, tag] = line.trim().split(", ")
print(id.split("=")[1], tag.starts_with("tag"), len(tag))
print("한글"[0], "hello"[1:3], "hello"[-1])
print("ell" in "hello", "-".repeat(10))
```

출력:

```text
영희: 87.5점
[    42] [42    ] [000042] [1,234,567]
7 true 7
한 el o
true ----------
```

`x.f(a)`는 `f(x, a)`와 같습니다. 내장 함수를 이렇게 이어 쓰면 왼쪽에서 오른쪽으로 읽힙니다. 쓸 수 있는 함수는 `bang doc 문자열`로 찾습니다.

여러 줄 글은 `"""`로 씁니다. 여는 따옴표 뒤에서 줄을 바꾸면 코드의 들여쓰기는 값에 들어가지 않습니다.

```bang
fn page(title) {
    return f"""
        <html>
          <h1>{title}</h1>
        </html>
        """
}
print(page("안녕"))
```

출력:

```text
<html>
  <h1>안녕</h1>
</html>
```

---

## 4. 리스트와 맵

클래스는 없습니다. **객체는 맵**입니다.

```bang
let person = {name: "민수", langs: ["bang"]}
person.city = "서울"
person.langs += ["Python"]
print(person)
print(person.name, person["city"], len(person.langs))
print(person?.email, person?.email ?? "메일 없음")

let xs = [5, 3, 8, 1]
print(xs.sort(), xs[-1], xs[1:3], 8 in xs)
print(xs.filter(x => x > 2).map(x => x * 10), sum(xs))
```

출력:

```text
{name: 민수, langs: [bang, Python], city: 서울}
민수 서울 2
nil 메일 없음
[1, 3, 5, 8] 1 [3, 8] true
[50, 30, 80] 17
```

- 없는 키를 읽으면(`person.email`) **에러**입니다. 없을 수 있으면 `?.`나 `??`, `get(m, k, 기본값)`으로 그렇다고 적습니다.
- 맵은 넣은 순서를 지킵니다.

**값은 복사됩니다.** 다른 변수에 넣거나 함수에 넘긴 리스트·맵은 서로 영향을 주지 않습니다.

```bang
let a = [1, 2, 3]
let b = a
b[0] = 99
print(a, b)

let sorted = a.reverse()         // a는 그대로, 새 리스트를 돌려준다
print(a, sorted)
```

출력:

```text
[1, 2, 3] [99, 2, 3]
[1, 2, 3] [3, 2, 1]
```

그래서 `a.push(4)`만 써 놓으면 아무 일도 일어나지 않은 것과 같고, bang은 이것을 에러로 알려 줍니다. `a += [4]`로 씁니다. 실제 복사는 필요할
때만 하므로 큰 리스트를 넘겨도 느리지 않습니다.

**풀어서 받기**와 **펼쳐서 만들기**:

```bang
let [first, ...rest] = [1, 2, 3]
let {host, port = 80} = {host: "example.com"}     // 키가 없으면 기본값
print(first, rest, host, port)

let base = {color: "red", size: 1}
let {size, ...others} = base
print({...base, size: 2}, [0, ...rest], others)
print({host, port})                               // {host: host, port: port}
```

출력:

```text
1 [2, 3] example.com 80
{color: red, size: 2} [0, 2, 3] {color: red}
{host: example.com, port: 80}
```

---

## 5. 조건과 반복

```bang
let n = 7
if n % 2 == 0 {
    print("짝수")
} else if n > 5 {
    print("5보다 큰 홀수")
} else {
    print("작은 홀수")
}
let size = if n > 5 { "큼" } else { "작음" }       // 값으로도 쓴다

for i in range(3) { print(i) }
for i, word in enumerate(["가", "나"]) { print(i, word) }
for name, score in {민수: 90, 영희: 85} { print(name, score) }
for {id, tags = []} in [{id: 1, tags: ["새것"]}, {id: 2}] { print(id, tags) }

let total = 0
while true {
    total += n
    if total > 20 { break }
}
print(size, total)
```

출력:

```text
5보다 큰 홀수
0
1
2
0 가
1 나
민수 90
영희 85
1 [새것]
2 []
큼 21
```

---

## 6. 함수

```bang
fn greet(name, greeting = "안녕") {
    return f"{greeting}, {name}!"
}
print(greet("민수"))
print(greet(greeting = "반가워요", name = "영희"))       // 이름으로 넘기기

fn total(label, ...nums) { return f"{label}: {sum(nums)}" }
print(total("합", 1, 2, 3), total("합", ...[4, 5]))

let square = x => x * x                                  // 짧은 함수
let points = [[1, 2], [3, 4]]
print([1, 2, 3].map(square), points.map(([x, y]) => x * y))
```

출력:

```text
안녕, 민수!
반가워요, 영희!
합: 6 합: 9
[1, 4, 9] [2, 12]
```

함수는 자기를 둘러싼 변수를 붙잡습니다. 맵에 함수를 담으면 상태를 가진 객체가 됩니다.

```bang
fn counter(start = 0) {
    let count = start
    return {
        add: n => { count += n },
        value: () => count,
    }
}
let c = counter(10)
c.add(5)
c.add(1)
print(c.value())
```

출력:

```text
16
```

`=>` 뒤의 `{ … }`는 블록이고, 값을 돌려주려면 `return`을 씁니다. `x => {id: x}`처럼 맵으로만 읽을 수 있는 모양은 맵입니다.

---

## 7. match

값의 **모양**으로 갈라지는 일은 `match`로 씁니다. 필요한 부분을 이름으로 꺼낼 수 있습니다.

```bang
fn describe(event) {
    return match event {
        {type: "click", pos: [x, y]} => f"({x}, {y})을 누름"
        {type: "key", key} if len(key) == 1 => f"글쇠 {key}"
        {type: "quit" | "exit"} => "끝"
        n: int | float => f"숫자 {n}"
        [first, ...rest] => f"{first} 외 {len(rest)}개"
        nil => "없음"
        _ => "모름"
    }
}
for e in [{type: "click", pos: [3, 4]}, {type: "key", key: "a"}, {type: "exit"}, 1.5, [1, 2, 3], nil, "?"] {
    print(describe(e))
}
```

출력:

```text
(3, 4)을 누름
글쇠 a
끝
숫자 1.5
1 외 2개
없음
모름
```

맵은 적은 키만 봅니다. 맞는 갈래가 하나도 없으면 에러입니다.

---

## 8. 에러 처리

```bang
fn read_age(text) {
    let age = int(text)
    if age < 0 { throw {kind: "invalid", message: f"나이가 음수: {age}"} }
    return age
}

for text in ["42", "-3", "abc"] {
    try {
        print(read_age(text))
    } catch e {
        print(e.kind, "-", e.message)
    } finally {
        print("---")                  // 언제나 실행된다
    }
}
```

출력:

```text
42
---
invalid - 나이가 음수: -3
---
value - int 변환 실패: 'abc'
---
```

- `throw`는 아무 값이나 던지고, `catch`는 그 값을 그대로 받습니다. 내장 에러는 `{kind, message, line, col}` 맵입니다.
- 아는 에러만 처리하고 나머지는 `throw e`로 다시 던지세요. 처음 난 자리가 남습니다.
- `throw`와 `return`은 식 가운데에도 쓸 수 있습니다: `let user = find(id) ?? throw "없는 사용자"`.

잡지 않은 에러는 난 자리와 거기까지 온 길을 보여 주고 프로그램을 끝냅니다.

```bang
fn half(x) { return x / 2 }
fn main() { print(half("8")) }
main()
```

에러 출력:

```text
[1:21] 런타임 오류: /: Str / Int 연산 불가
    |
  1 | fn half(x) { return x / 2 }
    |                     ^
호출 경로 (안쪽부터):
  half (1:21)
  main (2:19)
  main (3:1)
```

---

## 9. 타입

타입은 적지 않아도 됩니다. 적으면 두 번 검사합니다 — `bang check`가 **실행 전에**, 그리고 값이 지나갈 때 **실행 중에**.

```bang
type User = {
    name: str
    age?: int                        // 없어도 된다
    role: "admin" | "user"           // 둘 중 하나
}

fn label(u: User) -> str {
    return f"{u.name} ({u.role})"
}

print(label({name: "민수", role: "admin"}))

// 바깥에서 온 데이터는 타입으로 확인하고 쓴다
try {
    validate(User, json_parse("""{"name": "영희", "role": "손님"}"""))
} catch e {
    print(e.message)
}
```

출력:

```text
민수 (admin)
타입 불일치: "admin" | "user" 기대, "손님" 받음 (User.role)
```

필드 이름을 잘못 적은 `label({nmae: "민수", role: "admin"})`은 `bang check`가 실행하기 전에 알려 줍니다.

쓸 수 있는 타입: `int float bool str bytes nil list map fn any`, `list[int]`, `map[str, int]`, `T?`(nil일 수 있음), `A | B`, 그리고 `type`으로
이름 붙인 것. 모듈 밖으로 나가는 함수에 적는 것이 가장 이득입니다.

---

## 10. 동시성

`spawn`은 함수 호출을 새 작업으로 실행하고 바로 다음 줄로 넘어갑니다. 그 값이 **필요해지는 순간 알아서 기다립니다**. `await`은 없습니다.

```bang
fn slow_square(x) {
    sleep(50)                       // 네트워크를 기다린다고 치자
    return x * x
}

let started = now_ms()
let a = spawn slow_square(3)
let b = spawn slow_square(4)
print(a + b)                        // 여기서 둘 다 기다린다
print(now_ms() - started < 95)      // 100ms가 아니라 50ms 남짓
```

출력:

```text
25
true
```

`slow_square`는 평범한 함수입니다. 동시에 부르려고 고칠 것이 없습니다. 계산도 여러 코어에서 정말로 함께 돕니다.

**리스트의 모든 원소를 동시에** — 가장 자주 쓰는 모양입니다.

```bang
fn fetch(id) {
    sleep(10)
    return {id, ok: id != 3}
}
let results = parallel_map(range(1, 6), fetch, 3)      // 한꺼번에 3개까지
print(results.filter(r => not r.ok).map(r => r.id))
```

출력:

```text
[3]
```

**작업끼리 주고받기**는 채널로 합니다. 작업은 바깥 변수의 사본을 받으므로 서로의 값을 망가뜨릴 수 없습니다.

```bang
fn produce(ch, n) {
    for i in range(n) { send(ch, i * i) }
    close(ch)                       // 다 보냈다
}

let ch = channel()
spawn produce(ch, 4)
for v in ch { print(v) }            // 닫힐 때까지 받는다
```

출력:

```text
0
1
4
9
```

**새는 작업이 없습니다.** 함수가 끝나면 그 안에서 시작한 작업도 끝나 있습니다. 작업에서 난 에러는 사라지지 않고 시작한 함수로 올라옵니다.

```bang
fn load(name) {
    if name == "없는 파일" { throw f"{name}: 읽지 못함" }
    sleep(10_000)                   // 형제가 실패하면 여기서 취소된다
    return name
}

try {
    parallel {
        spawn load("큰 파일")
        spawn load("없는 파일")
    }
} catch e {
    print(e)
}

try {
    timeout(20, () => sleep(10_000))
} catch e {
    print(e.kind)
}
```

출력:

```text
없는 파일: 읽지 못함
timeout
```

채널을 닫는 것을 잊어 모두가 서로를 기다리게 되면, 멈춘 채로 있지 않고 `deadlock` 에러가 납니다.

---

## 11. 파일 나누기

`import`는 다른 파일의 최상위 이름들을 맵으로 줍니다. 파일은 한 번만 실행됩니다.

<!-- file: shapes.bang -->
```bang
// 넓이를 잰다.
fn area(w: int, h: int) -> int { return w * h }

type Size = {w: int, h: int}
```

```bang
let shapes = import("shapes.bang")
print(shapes.area(3, 4))

fn grow(s: shapes.Size) { return {w: s.w + 1, h: s.h + 1} }
print(grow({w: 1, h: 2}))
```

출력:

```text
12
{w: 2, h: 3}
```

남의 코드는 git 주소로 받습니다. 받은 커밋이 `bang.lock`에 남아 어디서나 같은 것을 씁니다.

```bash
bang add https://github.com/user/mathutils@v1.0.0     # let m = import("mathutils")
bang install                                          # 다른 컴퓨터에서 그대로 받기
```

`std/http`, `std/cli`, `std/log`, `std/claude`, `std/tool`, `std/mcp`는 bang에 들어 있습니다.

---

## 12. 표준 라이브러리

파일, JSON, CSV, 정규식, HTTP, 데이터베이스, 해시, 시간, 외부 명령이 설치 없이 들어 있습니다.

```bang
write_file("scores.csv", "이름,점수\n민수,90\n영희,85\n")
let [_, ...rows] = csv_parse(read_file("scores.csv"))
let scores = rows.map(([name, score]) => {name, score: int(score)})
print(json_stringify(scores))

print(regex_find_all("a1 b22 c333", "\\d+"))
print(format_time(0, "%Y년 %m월 %d일"), bytes_to_hex(hash("sha256", "bang"))[:8])

let db = db_open(":memory:")
db_exec(db, "CREATE TABLE s (name TEXT, score INT)")
for s in scores { db_exec(db, "INSERT INTO s VALUES (:name, :score)", s) }
print(db_query(db, "SELECT name FROM s WHERE score > ?", [86]))
```

출력:

```text
[{"name":"민수","score":90},{"name":"영희","score":85}]
[1, 22, 333]
1970년 01월 01일 1ae3d354
[{name: 민수}]
```

웹 서버도 함수 하나입니다. 요청마다 작업이 따로 돕니다.

```bang
let http = import("std/http")

let app = http.router({
    "GET /": _ => "안녕하세요",
    "GET /users/{id}": req => http.json({id: int(req.params.id)}),
})

// 실제로 띄울 때는: http_serve("127.0.0.1:8080", app)
// 여기서는 빈 포트에 띄워 요청을 보내 보고 멈춘다
http.with_server(app, fn(base) {
    print(http_get(base).body)
    print(json_parse(http_get(base + "/users/7").body).id)
    print(http_get(base + "/없는-곳").status)
})
```

출력:

```text
안녕하세요
7
404
```

명령줄 도구는 함수를 넘기면 됩니다. 매개변수가 인자와 옵션이 되고, 주석이 `--help`가 됩니다.

<!-- norun -->
```bang
let cli = import("std/cli")

// 이름을 불러 인사한다.
fn greet(name: str, times = 1) {
    for _ in range(times) { print(f"안녕, {name}") }
}
cli.run(greet)              // bang greet.bang 민수 --times 2
```

더 있는 것은 `bang doc`이 보여 줍니다. `bang doc http_get`, `bang doc std/http router`.

---

## 13. 테스트와 도구

`_test.bang`으로 끝나는 파일에 `test_`로 시작하는 함수를 씁니다. 테스트끼리는 상태를 나누지 않습니다.

<!-- check -->
```bang
fn add(a, b) { return a + b }

fn test_add() {
    assert_eq(add(2, 3), 5)
}

fn test_add_strings() {
    assert_eq(add("a", "b"), "ab")
}
```

```bash
bang test                    # 테스트 (--filter=글 로 골라서)
bang check                   # 실행하지 않고 오류와 타입 검사
bang fmt                     # 들여쓰기 맞추기 (CI에서는 --check)
bang build -o app main.bang  # bang이 없는 컴퓨터에서도 도는 파일 하나로
bang --sandbox x.bang        # 파일·네트워크·프로세스를 막고 실행 (--allow-read=경로 등으로 허가)
```

편집기에서는 [VS Code 확장](../editors/vscode-bang)이나 `bang lsp`가 오류와 완성을 보여 줍니다.

---

## 다음

- [실전 안내서](GUIDE.md) — 명령줄 도구이면서 웹 서비스인 프로그램을 데이터베이스부터 배포까지 만듭니다.
- [예제](../examples/) — 파일 머리의 주석이 기대 출력입니다.
- [왜 bang인가](WHY.md) — Python의 threading·multiprocessing·asyncio와 견준 글.
- [언어 명세](SPEC.md)
