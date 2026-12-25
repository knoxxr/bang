# Bang 언어 명세 (Language Specification)

> 구현과 같은 커밋에서 갱신되는 정본 명세. 괄호 안의 Phase 번호는 그 규칙이 들어온 시점이다(변경 기록은 CLAUDE.md).

---

## 1. 개요

Bang은 동적 타입 범용 프로그래밍 언어이다.
**투명 동시성(Transparent Concurrency)** 모델을 핵심 차별점으로 갖는다.

- 소스 확장자: `.bang`
- CLI: `bang run <file>`, `bang repl`
- 구현 언어: Rust (edition 2021)

**정본 실행 엔진은 바이트코드 VM이다.** 이 명세가 기술하는 의미는 VM 기준이며,
`bang run`·`bang repl`·`import`가 모두 VM으로 실행된다. 다른 백엔드가 VM과 다르게
동작하면 그 백엔드의 결함이다(지원하지 않는 기능은 조용히 무시하지 않고 명확한 에러를 내야 한다).

**실험적 AOT (`bang compile`)** — 지원 범위: int/float/bool/nil/str, 산술·비교·논리, let/대입·복합 대입,
if/while/return, 최상위 함수(재귀), 내장 함수 `print str int float bool len abs sqrt floor ceil round pow
min max(인자 2개) exit assert`. 그 밖(리스트·맵·spawn·클로저·for·try·match·타입 표기·f-문자열 등)은 컴파일 에러다.
지원 범위 안에서는 VM과 같은 결과를 낸다(Phase 58): 정수 오버플로·0 나누기·잘못된 변환은 에러로 종료(종료 코드 1),
`/`는 float, Python 참거짓, float 표시, `len`은 문자 수. `tests/transpile_test.rs`의 VM↔AOT 동치 테스트가
같은 프로그램 모음(36개, 에러 경우 13개 포함)을 두 엔진으로 실행해 표준 출력·종료 코드·**에러 출력**(메시지·
`[줄:열]` 위치·소스 줄 표시)을 글자 단위로 비교한다 (Phase 61 — `bang compile`은 원본 소스 줄을 실행 파일에 넣는다).

---

## 2. 어휘 구조 (Lexical Structure)

### 2.1 문자 집합

소스 코드는 UTF-8 인코딩이다. 파일 맨 앞의 UTF-8 BOM(U+FEFF)은 무시한다.
식별자는 유니코드 문자(한글 포함)·`_`로 시작하고 문자·숫자·`_`로 이어진다 (Phase 46):
`let 이름 = "방"`, `let 점수_합 = 0`.

### 2.2 주석

```
// 한 줄 주석 (줄 끝까지)
/* 블록 주석
   여러 줄 가능 (중첩 없음) */
```

`fn`·`type`·레코드 필드·매개변수 **바로 위 줄**의 `//` 주석은 그 선언의 설명으로도 쓰인다(`fn_info`·`schema`, 9.4).
필드와 매개변수는 **같은 줄 끝**의 주석도 설명이 된다 (Phase 71): `port = 80, // 받을 포트`.

줄바꿈을 포함한 블록 주석은 줄바꿈 하나로 취급된다(문장 종결 규칙 유지). 닫히지 않은
블록 주석은 렉서 에러다.

### 2.3 키워드

```
let   fn    if    else   while  for   in    return
break continue
and   or    not
spawn parallel
match try   catch  throw
true  false  nil
```

`type`(최상위 `type 이름 = …`)과 `finally`(`}` 바로 뒤)는 그 자리에서만 특별하고, 다른 곳에서는 평범한 이름이다.
필드 이름으로는 키워드도 쓸 수 있다(`x.match`, `{in: 1}`).

`true`, `false`, `nil`은 키워드이자 리터럴 값이다.

### 2.4 내장 식별자 (키워드 아님)

다음은 표준 라이브러리가 제공하는 내장 함수/값이다. 키워드가 아니므로
사용자가 같은 이름으로 변수를 선언할 수 있다(권장하지 않음).

```
print  len  str  type  assert
channel  send  recv  close  wait  parallel_map
```

### 2.5 문장 종결 규칙

문장은 줄바꿈(newline)으로 종결된다. 한 줄에 문장을 여럿 쓰려면 `;`로 나눈다 — `;`는 줄바꿈과 같은 뜻이다 (Phase 75).
줄 끝의 `;`는 써도 되지만 필요 없고, `bang fmt`가 지운다. 식의 가운데(`1 + ; 2`)와 `(`·`[` 안에서는 오류다.

```bang
try { sleep(1); return f() } catch e { log(e); throw e }
```

줄바꿈이 문장 종결자로 작동하는 조건 (Go-style 자동 삽입):

| 직전 토큰 | 줄바꿈 → 문장 종결? |
|-----------|:------------------:|
| 리터럴 (int, float, string, true, false, nil) | ✅ |
| 식별자 | ✅ |
| `return`, `break`, `continue` | ✅ |
| `)`, `]`, `}`, `?`(타입 `T?`) | ✅ |
| 연산자 (`+`, `-`, `*`, `/`, `%`, `=`, `+=` 등 복합 대입, 비교, 논리, `??`, `=>`, `|`) | ❌ (다음 줄로 계속) |
| `(`, `[`, `{`, `,`, `:`, `.` | ❌ |
| `let`, `if`, `else`, `while`, `for`, `in`, `spawn`, `parallel`, `match` | ❌ |

다음 줄이 `.` 또는 `?.`로 시작하면 줄바꿈은 문장을 끝내지 않는다 (Phase 68) — 메서드 사슬을 여러 줄로 쓸 수 있다.

```bang
let top = users
    .filter(u => u.age >= 20)
    .sort_by(u => -u.score)
```

---

## 3. 타입 시스템

Bang은 동적 타입 언어이다. 변수에 타입 선언이 없고,
실행 시점에 값의 타입이 결정된다.

### 3.1 기본 타입

| 타입 | 설명 | 리터럴 예시 |
|------|------|-------------|
| `int` | 64비트 정수 (오버플로 시 런타임 에러 — 아래 참고) | `42`, `-7`, `1_000_000`, `0xff`, `0b1010`, `0o17` |
| `float` | 64비트 부동소수점 | `3.14`, `0.5`, `1e3`, `2.5e-3` |
| `bool` | 불리언 | `true`, `false` |
| `string` | 불변 문자열 | `"hello"`, `"a\nb"`, `"""여러 줄"""` |
| `nil` | 값 없음 | `nil` |

**숫자 리터럴** (Phase 46): `_`는 숫자 사이 구분자(`1_000`), 진법 접두사 `0x`/`0b`/`0o`,
지수 `e`/`E`(부호 허용, 결과는 float). 숫자 바로 뒤에 문자가 붙으면(`12abc`, `1_`) 렉서 에러.

**나눗셈** (Phase 57): `/`는 **항상 float**을 돌려준다 (`8 / 2` → `4.0`, `7 / 2` → `3.5`). 이전에는 나누어떨어지면
int, 아니면 float이라 값에 따라 타입이 바뀌었다. 정수 몫은 `idiv(a, b)`(빌트인 134): int끼리는 아래로 내린
int(`idiv(-7, 2)` → `-4`, Python의 `//`와 같음), float이 섞이면 내린 float. bang에서 `//`는 주석이라 연산자로
쓰지 않는다. `%`는 지금처럼 0 쪽으로 자른 나머지다(`-7 % 2` → `-1`, Python과 다름).

**산술의 타입**: `+ - * / %`는 숫자끼리(int·float 섞기 가능)만, `+`는 문자열·리스트·bytes끼리 연결도 한다.
그 밖의 조합은 `type` 에러다 (Phase 61: 이전에는 한쪽이 float이면 숫자가 아닌 쪽을 조용히 0.0으로 바꿔
`2.5 * "x"`가 `0.0`이었다).

**float 표시** (Phase 57): 정수 값인 float도 소수점을 붙여 표시한다 (`4.0`, `1e3` → `1000.0`). 출력·`str()`·
f-문자열·JSON이 모두 같다. int와 float을 눈으로 구별할 수 있게 하기 위함이다(이전에는 둘 다 `4`).

**참거짓** (Phase 57, Python 규칙): 조건(`if`·`while`·`not`·`and`/`or`)과 `bool()`에서 다음은 **거짓**이다 —
`false`, `nil`, `0`, `0.0`, `""`, `[]`, `{}`, 빈 bytes. 나머지는 참이다. (이전에는 `false`·`nil`만 거짓이어서
`if not items`가 빈 리스트를 참으로 봤다.) `and`/`or`는 Python처럼 피연산자 값을 그대로 돌려준다
(`0 or "기본값"` → `"기본값"`).

**정수가 필요한 자리**에 float을 주면 `argument` 에러다 (Phase 74 — 이전 `range`는 소수점 아래를 조용히 버렸다).
`/`는 언제나 float이므로 `range(n / 2)`가 아니라 `range(idiv(n, 2))`로 쓴다.

**정수 오버플로**: `int` 연산(`+ - * %`, `idiv`, 단항 `-`, `abs`, `sum`, `gcd` 등)의 결과가
64비트 범위를 벗어나면 **try/catch로 잡을 수 있는 런타임 에러**를 낸다
("정수 오버플로: ..."). 조용히 wrap하지 않으며, debug/release 빌드의 의미가 동일하다.
(bigint 자동 승격은 없다 — 큰 수가 필요하면 float 사용을 고려.)

### 3.2 컬렉션 타입

| 타입 | 설명 | 리터럴 예시 |
|------|------|-------------|
| `list` | 순서 있는 가변 배열 | `[1, 2, 3]`, `[]` |
| `map` | 키-값 매핑 (**삽입 순서 유지**) | `{"name": "Alice", "age": 30}` |
| `bytes` | 불변 바이트 열 (11장) | 리터럴 없음 — `bytes_from_str("hi")`, `bytes_from_hex("00ff")` |

**맵의 순서** (Phase 51): 맵은 키를 **처음 넣은 순서**를 지킨다 (Python dict와 같음). 출력, `keys()`·`values()`,
`for k in m`, `json_stringify`가 모두 이 순서를 따르고, `json_parse`는 문서의 키 순서를 보존한다.
이미 있는 키에 다시 넣으면 값만 바뀌고 자리는 그대로다. `merge(a, b)`는 a의 순서 뒤에 b의 새 키가 붙는다.
`==`는 순서와 무관하다(같은 키 집합 + 키별 같은 값). (v0.36.0까지는 키 정렬 순서였다.)

**펼치기와 짧은 표기** (Phase 68): `[...a, 1, ...b]`는 리스트를, `{...defaults, port: 1}`는 맵을 이어 붙인 새 값이다
(맵은 뒤에 나온 키가 이긴다). `{name, age}`는 `{name: name, age: age}`와 같고, `{[식]: 값}`은 계산한 키를 쓴다.

**맵 키** (Phase 57): 키는 **str 또는 int**다. `1`과 `"1"`은 서로 다른 키다. 리터럴에도 정수 키를 쓸 수 있다
(`{1: "일", -2: "마이너스"}`). 그 밖의 값(float·bool·nil·리스트 등)을 키로 쓰면 `type` 에러다 — 이전에는 무엇이든
조용히 문자열로 바꿨다(`m[1]`이 `m["1"]`과 같았다). `keys()`·`for k in m`은 키를 원래 타입으로 돌려준다.
`json_stringify`는 JSON 규칙대로 정수 키를 문자열로 쓴다(`{1: "a"}` → `{"1":"a"}`, 이때 `1`과 `"1"`이 함께 있으면
JSON 키가 겹친다). 출력(`print`)은 문자열을 따옴표 없이 보여 주므로 `1`과 `"1"` 키가 똑같이 보인다 — 타입은
`type(k)`로 확인한다.

### 3.3 함수 타입

함수는 일급 값(first-class value)이다. 변수에 대입, 인자로 전달,
반환값으로 사용할 수 있다. 클로저를 지원한다.

**클로저가 붙잡는 것** (Phase 53 명문화): 클로저는 바깥 변수의 **값이 아니라 변수 자체**를 붙잡는다.

```bang
let fs = []
for i in range(3) { fs += [fn() { return i }] }
print([fs[0](), fs[1](), fs[2]()])   // [0, 1, 2] — 반복마다 새 변수

fn make() {
    let n = 0
    return {"inc": fn() { n += 1 }, "get": fn() { return n }}   // 두 메서드가 n을 공유
}
let s = make()
let t = s          // 맵은 복사되지만 안의 클로저는 같은 n을 붙잡는다
t.inc()
print(s.get())     // 1 — 독립된 객체가 필요하면 make()를 다시 호출
```

- **블록에서 선언한 변수는 그 블록을 실행할 때마다 새로 생긴다** (Phase 67). 반복문의 순회 변수와 본문의
  `let`도 반복마다 새 변수라, 반복문에서 만든 클로저가 제각각 자기 값을 본다(JavaScript의 `let`, Go 1.22와 같다.
  Python은 하나를 공유해 `[2, 2, 2]`가 된다 — v0.51.0까지의 bang도 그랬다). 반복문 바깥에서 선언한 변수는 그대로 공유된다.
- 안쪽 블록의 `let x`는 바깥 `x`를 가릴 뿐 바꾸지 않는다. 아직 선언이 실행되지 않은 전역을 읽으면 에러다.
- 같은 작업 안에서는 같은 변수를 붙잡은 클로저끼리(그리고 그 변수를 만든 함수와) 상태를 공유한다.
  이것이 "맵 + 클로저 = 객체" 관용구의 근거다 (클래스는 없다 — 헌법 거부 목록).
- **작업 경계에서는 격리된다**: `spawn`·`parallel_map`·`bang test`로 넘어가는 값(호출 대상, 인자, 붙잡은
  변수, 모듈 전역)은 그 안에 든 클로저와 클로저 상태까지 복사된다. 같은 객체의 메서드끼리는 복사본에서도
  서로 공유한다. 따라서 자식 작업이 객체를 바꿔도 부모와 다른 작업에는 보이지 않는다 —
  **작업 사이에는 공유 가변 상태가 없다.** 결과를 돌려받으려면 반환값이나 채널을 쓴다.
- 클로저가 없는 큰 리스트·맵은 복사하지 않고 공유한다(불변 공유라 안전). 한 번 "클로저 없음"으로 확인한
  컨테이너는 다시 훑지 않는다. 비용 메모: 아직 끝나지 않은 Future가 많이 든 리스트(예: 전역에 Future를
  계속 모으면서 spawn)를 넘기면 spawn마다 그 리스트를 훑는다 — Future 목록은 지역 변수에 두는 편이 빠르다.
- 채널로는 함수를 보낼 수 없다(6.4) — 클로저 상태가 작업 사이를 건너는 길은 없다.
- Future를 다른 작업에 넘기면, 받는 작업은 결과를 처음 꺼낼 때 그 결과(안의 클로저 상태 포함)를
  격리된 복사본으로 받는다 — 객체를 돌려주는 작업의 Future를 여러 작업에 나눠 줘도 상태가 공유되지 않는다.

**기본값 매개변수** (Phase 47): `fn greet(name, g = "안녕", p = "!") { ... }`

- 기본값은 뒤쪽 매개변수에만 둘 수 있다 (기본값 있는 매개변수 뒤에 없는 것은 파스 에러).
- 인자를 생략하면 **호출할 때마다** 기본값 식을 새로 평가한다 — Python의 "가변 기본값 공유"
  함정이 없다(`fn acc(x, xs = [])`는 매번 빈 리스트). 앞쪽 매개변수를 참조할 수 있다(`fn f(v, k = v * 2)`).
- 명시적으로 `nil`을 넘기면 기본값으로 바뀌지 않는다(생략과 구별).
- 인자 수는 범위로 검사한다: 정적(리졸버) `인자 수 불일치: f()는 인자 1~3개가 필요한데 ...`, 런타임
  `인자 개수 불일치: 1~3개 기대, 0개 전달`. spawn·parallel_map 호출에도 같은 규칙.
- 매개변수가 여러 줄이면 줄 끝의 콤마는 있어도 없어도 된다.

**화살표 함수** (Phase 68): `x => x * 2`, `(a, b = 1) => a + b`, `() => now_ms()`. 본문이 식 하나면 그 값이 반환값이고,
`=> { … }`는 블록이다(`return`으로 돌려준다). 단, `{` 바로 뒤가 `이름:`·`"키":`·`이름,`·`...`이면 블록일 수 없으므로 맵이다
(Phase 71): `x => {id: x}`. 그 밖의 맵(`{x}`, `{}`, `{[k]: v}`)은 괄호로 감싼다: `x => ({x})`. match 갈래도 같다.
`fn(x) { … }`와 같은 함수이고, 타입은 `(x: int) => x`처럼 괄호 안에 적는다(반환 타입은 `fn`으로만).

**이름 있는 인자·나머지·펼치기** (Phase 68)

```bang
fn connect(host, port = 80, ...tags) { return [host, port, tags] }
connect("a", port = 443)          // 이름으로: 순서와 상관없고, 위치 인자 뒤에 온다
connect("a", 1, "x", "y")         // tags = ["x", "y"]
connect(...["a", 1])              // 리스트 펼치기 = 위치 인자
connect(...{port: 1, host: "a"})  // 맵 펼치기 = 이름 있는 인자
```

- 모르는 이름, 두 번 준 매개변수, 빠진 매개변수는 `argument` 에러다(호출 대상을 알면 실행 전에 알린다).
- `...이름`은 마지막 매개변수로 하나만 둘 수 있고, 남은 위치 인자를 리스트로 받는다. 타입은 `...xs: list[int]`.
  이름으로 줄 때는 리스트로 준다: `connect("a", tags = ["x"])` (Phase 71).
- 내장 함수는 이름 있는 인자를 받지 않는다(순서대로 넘긴다). 펼치기는 어느 함수에나 쓸 수 있다.

**메서드 문법** (Phase 47): `x.f(a, b)`에서 `f`가 빌트인 이름이면

1. `x`가 맵이고 키 `f`가 있으면 그 값을 호출한다 (맵 + 클로저 "객체" 관용구가 우선).
2. 그 외에는 빌트인 `f(x, a, b)`를 호출한다: `"Hi".upper()`, `xs.sort()`, `m.keys()`,
   `xs.map(fn(x) { ... }).filter(...)` 체이닝.

`f`가 빌트인 이름이 아니면 기존대로 필드 값을 꺼내 호출한다. 메서드 문법은 **새 기능이 아니라
표기법**이다 — 값 의미론이 그대로라 `xs.sort()`는 정렬된 **새 리스트**를 돌려주고 `xs`는 바뀌지
않는다. 그래서 결과를 버리는 문장은 실수로 보고 막는다:

- 문장 위치의 `xs.push(v)`, `xs.sort()` 등(값을 새로 만들 뿐인 빌트인: push, pop, sort, sort_by,
  reverse, unique, merge, replace, upper, lower, trim, trim_start, trim_end, slice, map, filter,
  flat, repeat, union, intersect, difference)은 **런타임 에러** (`x.push(...)의 결과가 버려짐 ...`).
  `xs = xs.push(v)` 또는 `xs += [v]`로 쓴다. (맵 객체의 키를 호출한 경우는 해당 없음.)
- 함수 표기 `push(xs, v)` 단독 문장은 기존 코드 호환을 위해 **경고**만 낸다.
- `pop(xs)`/`xs.pop()`은 마지막 원소를 돌려줄 뿐 제거하지 않는다 — 제거는 `xs = xs[:-1]`.

### 3.4 Future 타입

`spawn` 표현식의 결과. 값이 사용되는 시점에 자동으로 대기(await)한다.
사용자가 직접 Future를 생성하거나 조작할 수 없다.

---

## 4. 문법 (Grammar)

### 4.1 EBNF 표기

```ebnf
program        = { statement } EOF ;

(* === 문(Statement) === *)
statement      = let_stmt
               | fn_decl
               | if_stmt
               | while_stmt
               | for_stmt
               | leave NL
               | try_stmt
               | type_decl                     (* 최상위에서만 *)
               | expr_stmt ;

let_stmt       = "let" IDENT [ ":" type ] "=" expression NL
               | "let" unpack "=" expression NL ;
unpack         = "[" slot { "," slot } [ "," "..." IDENT ] "]"            (* 리스트 분해 *)
               | "{" field { "," field } [ "," "..." IDENT ] "}" ;        (* 맵 분해 *)
slot           = IDENT [ "=" expression ] ;                               (* 기본값은 뒤쪽에만 *)
field          = ( IDENT | STRING_LIT | INT_LIT ) [ ":" IDENT ] [ "=" expression ] ;
binding        = IDENT | unpack ;
type_decl      = "type" IDENT "=" [ "|" ] type NL ;
fn_decl        = "fn" IDENT "(" [ params ] ")" [ "->" type ] block ;
if_stmt        = "if" expression block
                 { "else" "if" expression block }
                 [ "else" block ] ;
while_stmt     = "while" expression block ;
for_stmt       = "for" binding { "," binding } "in" expression block ;
leave          = "return" [ expression ] | "throw" expression | "break" | "continue" ;   (* 문장으로도 식으로도 *)
try_stmt       = "try" block [ "catch" [ IDENT ] block ] [ "finally" block ] ;   (* 둘 중 하나는 필수 *)
expr_stmt      = expression NL ;

block          = "{" { statement } "}" ;
params         = param { "," param } [ "," "..." IDENT [ ":" type ] ] ;
param          = binding [ ":" type ] [ "=" expression ] ;   (* 기본값은 뒤쪽에만 *)

(* === 타입 === *)
type           = type_atom { "|" type_atom } ;
type_atom      = ( IDENT [ "." IDENT ] | "nil" | "fn" | "list" "[" type "]" | "map" "[" type "," type "]"
                 | literal | "{" [ type_field { ( "," | NL ) type_field } ] "}" | "(" type ")" ) [ "?" ] ;
type_field     = ( IDENT | STRING_LIT ) [ "?" ] ":" type ;

(* === 식(Expression) — 우선순위 낮은 순 === *)
expression     = assignment ;
assignment     = target ( "=" | "+=" | "-=" | "*=" | "/=" | "%=" ) assignment
               | arrow | logic_or ;
arrow          = ( IDENT | "(" [ params ] ")" ) "=>" ( expression | block ) ;
target         = IDENT { "[" expression "]" | "." IDENT } ;
logic_or       = logic_and { "or" logic_and } ;
logic_and      = equality { "and" equality } ;
equality       = comparison { ( "==" | "!=" ) comparison } ;
comparison     = coalesce { ( "<" | "<=" | ">" | ">=" | "in" | "not" "in" ) coalesce } ;
coalesce       = addition [ "??" coalesce ] ;
addition       = multiplication { ( "+" | "-" ) multiplication } ;
multiplication = unary { ( "*" | "/" | "%" ) unary } ;
unary          = ( "not" | "-" ) unary
               | postfix ;
postfix        = primary { call_or_index } ;
call_or_index  = "(" [ arguments ] ")"    (* 함수 호출 *)
               | "[" expression "]"        (* 인덱싱 *)
               | "[" [ expression ] ":" [ expression ] "]"  (* 슬라이스 *)
               | "." IDENT                (* 멤버 접근 *)
               | "?." IDENT | "?." "[" expression "]" ;   (* nil이면 nil *)

primary        = INT_LIT | FLOAT_LIT | STRING_LIT
               | "true" | "false" | "nil"
               | IDENT
               | "(" expression ")"
               | list_literal
               | map_literal
               | spawn_expr
               | lambda
               | if_expr
               | match_expr
               | leave
               | parallel_block ;

list_literal   = "[" [ item { "," item } ] "]" ;
item           = [ "..." ] expression ;
map_literal    = "{" [ map_entry { "," map_entry } ] "}" ;
map_entry      = ( IDENT | STRING_LIT | INT_LIT | "[" expression "]" ) ":" expression
               | IDENT | "..." expression ;
spawn_expr     = "spawn" expression ;
lambda         = "fn" "(" [ params ] ")" [ "->" type ] block ;
if_expr        = "if" expression block "else" ( block | if_expr ) ;   (* 각 블록은 식으로 끝남 *)
parallel_block = "parallel" block ;
match_expr     = "match" expression "{" arm { ( "," | NL ) arm } "}" ;
arm            = pattern [ "if" expression ] "=>" ( expression | block ) ;
pattern        = pattern_atom { "|" pattern_atom } ;
pattern_atom   = "_" | IDENT | literal | ( IDENT | "_" ) ":" type
               | "[" [ pattern { "," pattern } ] [ "," "..." ( IDENT | "_" ) ] "]"
               | "{" [ key [ ":" pattern ] { "," key [ ":" pattern ] } ] [ "," "..." IDENT ] "}" ;

arguments      = item { "," item } { "," IDENT "=" expression } ;

(* === 토큰 === *)
NL             = <자동 삽입 줄바꿈> | ";" ;
IDENT          = ( unicode_letter | "_" ) { unicode_letter | digit | "_" } ;
INT_LIT        = digits | "0" ( "x" | "b" | "o" ) radix_digits ;   (* 숫자 사이 "_" 허용 *)
FLOAT_LIT      = digits [ "." digits ] [ ( "e" | "E" ) [ "+" | "-" ] digits ] ;  (* "." 또는 지수 필수 *)
STRING_LIT     = '"' { char | escape } '"' | '"""' { char | NL | escape } '"""' ;
escape         = "\\" ( "n" | "t" | "r" | "0" | "\\" | '"' ) ;   (* """ 안에서는 줄 끝의 "\\"도 — 줄 잇기 *)
```

### 4.2 대입과 인덱스 대입

```bang
let x = 1        // 변수 선언 (let 필수)
x = 2            // 재대입 (let 불필요)
list[0] = 10     // 인덱스 대입
map["key"] = v   // 맵 키 대입
```

> **주의**: `let`은 선언, `=`은 재대입. 선언되지 않은 변수에 `=`은 에러.

**분해 선언** (Phase 47): `let [a, b] = expr`는 expr이 길이 2인 리스트일 때 a, b를 선언한다.
길이가 다르거나 리스트가 아니면 런타임 에러(`분해: 값 2개 기대, 3개 발견`, `분해: List 필요, ...`).
함수가 여러 값을 돌려줄 때 쓴다: `let [q, r] = divmod(a, b)`.

리스트의 나머지는 `let [first, ...rest] = xs`로 받는다(원소가 모자라면 에러). **맵 분해** (Phase 68):
`let {name, age: years, ...rest} = user`는 키 `name`·`age`를 읽어 `name`·`years`로 선언하고 남은 키를 `rest`에 담는다.
없는 키는 읽기와 똑같이 `key` 에러다.

**기본값** (Phase 75): `let {host, port = 80} = cfg`, `let [name, value = ""] = split(line, "=", 1)`. 키나 원소가 **없을 때만** 쓰고
그때 계산한다 — 있는 `nil`은 그대로 받는다(매개변수의 기본값과 같다). 리스트에서는 뒤쪽 이름부터 줄 수 있다.

**`for`와 매개변수에서도 분해한다** (Phase 75): 값을 받는 자리에 이름 대신 `[…]`나 `{…}`를 쓴다.

```bang
for {name, tags = []} in users { print(name, len(tags)) }
for i, [url, title] in enumerate(rows) { print(i, url, title) }
let area = points.map(([x, y]) => x * y).sum()
fn greet({name, age}: User) { return f"{name} ({age})" }
```

- 타입은 분해 전체에 적는다(`{name, age}: User`). 값이 타입에 맞는지 본 뒤에 꺼낸다.
- 이런 매개변수에는 이름이 없으므로 이름 있는 인자로 줄 수 없고, 도구(24장)의 매개변수로도 쓸 수 없다.

**식 자리의 `return`·`throw`·`break`·`continue`** (Phase 75): 값이 있어야 할 자리에서 그 흐름을 떠난다. `??`·`or`·if 식·화살표
함수와 함께 쓴다.

```bang
let user = find(id) ?? return nil
let port = cfg?.port ?? throw "port가 필요합니다"
while true { handle(recv(jobs) ?? break) }
let fail = msg => throw {kind: "bad", message: msg}
```

떠나면 계산하던 식은 버려지고 대입도 일어나지 않는다. 다른 작업에서 도는 `spawn` 식 안에서는 쓸 수 없다.
`bang check`는 `x ?? return` 뒤의 값이 `nil`이 아님을 안다.

**match** (Phase 68): 위에서부터 처음 맞는 갈래 하나를 실행한다. 식으로도 문장으로도 쓴다.

```bang
let text = match event {
    {type: "click", pos: [x, y]} => f"({x}, {y})"
    {type: "key", key} if len(key) == 1 => key
    {type: "quit" | "exit"} => { save(); "끝" }      // 블록이면 마지막 식이 값
    n: int | float => f"숫자 {n}"
    [] => "빈 목록"
    [first, ...rest] => f"{first} 외 {len(rest)}개"
    nil => return nil                                // return·throw·break·continue도 올 수 있다
    _ => "모름"
}
```

| 패턴 | 맞는 값 |
|------|---------|
| `_` / `이름` | 무엇이든 (이름은 값을 담는다 — 바깥의 같은 이름 변수와 비교하지 **않는다**) |
| `3` `"a"` `true` `nil` `-1` | 그 값 (`==`) |
| `이름: 타입`, `_: 타입` | 9장의 타입에 맞는 값 |
| `[p, q]`, `[p, ...rest]` | 길이와 원소가 맞는 리스트 |
| `{k: p, name, ...rest}` | 그 키들이 있고 안쪽이 맞는 맵. **다른 키가 더 있어도 맞는다** (`{}`는 모든 맵) |
| `p \| q` | 둘 중 하나 (양쪽이 이름을 담지 않을 때) |

패턴 뒤 `if 조건`은 그 조건까지 참이어야 맞는다. 어느 갈래에도 맞지 않으면 `value` 에러다. 이름은 갈래 안에서만 산다.
타입을 아는 값이면 `bang check`가 빠진 갈래를 알려 준다(9.3).

**if 식** (Phase 47): 표현식 자리의 `if c { a } else { b }`는 값을 낸다. 각 갈래의 **마지막 문장이
식**이어야 하며 그 값이 결과다(앞 문장은 자유). `else`는 필수이고 `else if` 체인을 쓸 수 있다.
문장 자리의 `if`는 기존 if 문이다. 갈래의 값이 맵이면 그대로 쓴다: `if c { {a: 1} } else { {} }` — 마지막 자리의 `{}`는 빈 맵이고,
`{이름: …}`·`{이름}`처럼 블록일 수 없는 모양은 맵이다(Phase 72).

**버려지는 값** (Phase 75): 아무 일도 하지 않는 식이 문장으로 서 있으면 경고한다 — `a == 1`(대입은 `=`), `x => { x + 1 }`(블록이면
`return`이 필요하다), 함수 첫머리의 설명 문자열(`//` 주석으로). 에러가 나는지 보려고 쓰는 일이 있어 `try` 본문 안은 빼고 본다.

```bang
let label = if score >= 90 { "A" } else if score >= 80 { "B" } else { "C" }
```

**복합 대입** (Phase 46): `x += e`는 `x = x + e`와 같다 (`-=`, `*=`, `/=`, `%=`도 같은 방식).
대상이 경로(`m[k] += 1`, `cfg.n *= 2`)여도 되며, 이때 **경로의 키 식은 한 번만 평가**된다.
경로의 마지막 키가 맵에 없으면 에러(`복합 대입: 맵에 키 'k' 없음`) — 카운터는
`m[k] = get(m, k, 0) + 1`로 쓴다. 값은 값 의미론 그대로다(`xs += [v]`는 xs만 바꾼다).

**중첩 경로 대입** (Phase 45): 대입 대상은 변수에서 시작하는 인덱스·필드 경로일 수 있다.

```bang
m["a"][0] = 9      // 맵 안 리스트의 원소
grid[i][j] = 1     // 2차원 리스트
cfg.db.port = 5432 // 맵 필드 경로
```

- 값 의미론은 그대로다: 경로 대입은 **그 변수의 값만** 바꾸며, 별칭·인자·캡처로 복제된 다른
  값에는 보이지 않는다.
- 중간 단계의 맵 키가 없으면 에러(`인덱스 대입: 맵에 키 'k' 없음`), 리스트 범위 초과도 에러.
  에러 시 변수 값은 바뀌지 않는다. 마지막 단계의 맵 키는 없으면 새로 만든다.
- 루트가 변수가 아니면(`f()[0] = 1`) 컴파일 에러.
- 대입식의 값은 대입한 값이다 (`print(a[0] = 7)` → `7`).

**성능 메모** (관찰 불가능한 최적화): `v[k] = x`, 경로 대입, `x = push(x, e)`, `x = x + e`는
변수의 값을 제자리에서 변경한다(공유 중일 때만 복사 — copy-on-write). 따라서 루프 안에서
원소 대입·맵 삽입·push 누적은 원소 수에 선형이다. 그 밖의 형태(`y = push(x, e)`)는 새 값을 만든다.

---

## 5. 연산자 우선순위

| 우선순위 | 연산자 | 결합 방향 | 설명 |
|:--------:|--------|:---------:|------|
| 1 (최저) | `=` | 우→좌 | 대입 |
| 2 | `or` | 좌→우 | 논리합 (단락 평가) |
| 3 | `and` | 좌→우 | 논리곱 (단락 평가) |
| 4 | `==`  `!=` | 좌→우 | 동등 비교 (아래 참고) |
| 5 | `<`  `<=`  `>`  `>=`  `in`  `not in` | 좌→우 | 순서 비교, 포함 검사 |
| 6 | `??` | 우→좌 | nil이면 오른쪽 |
| 7 | `+`  `-` | 좌→우 | 덧셈, 뺄셈, 문자열 연결 |
| 8 | `*`  `/`  `%` | 좌→우 | 곱셈, 나눗셈, 나머지 |
| 9 | `-` (단항)  `not` | 우→좌 | 산술 부정, 논리 부정 |
| 10 (최고) | `()`  `[]`  `[:]`  `.`  `?.` | 좌→우 | 호출, 인덱싱, 슬라이스, 멤버 |

**없을 수 있는 값** (Phase 68)

- `a ?? b`: a가 `nil`이면 b, 아니면 a. b는 필요할 때만 계산한다. `or`와 달리 `0`·`""`·`false`는 그대로 둔다.
- `m.k ?? d`, `m[k] ?? d`, `xs[i] ?? d`: 왼쪽이 **필드나 인덱스 읽기**면 없는 키·범위 밖 인덱스도 `nil`로 본다
  (`get(m, k, d)`와 같은 뜻의 짧은 표기). 마지막 한 단계에만 그렇다 — `m.a.b ?? d`에서 `a`가 없으면 에러다.
- `x?.k`, `x?.[i]`: x가 `nil`이거나 그 키·인덱스가 없으면 `nil`. `x?.f(…)`는 x가 `nil`이면 인자를 계산하지 않고 `nil`이다.
  여러 단계는 단계마다 붙인다: `cfg?.db?.host ?? "localhost"`.
- 대입의 왼쪽에는 `?.`를 쓸 수 없다. `??`는 `+`보다 약하고 비교보다 강하다: `n ?? 0 > 3`은 `(n ?? 0) > 3`,
  `(n ?? 1) + 2`는 괄호가 필요하다.

**동등 비교 `==`**: 값은 구조로 비교한다 — int/float는 수치(`1 == 1.0`), str·bytes는 내용,
list는 원소별, **map은 키 집합과 키별 값**(Phase 49 이전에는 맵 비교가 항상 false였던 결함 수정).
함수·채널·Future·TCP 핸들은 동일성(같은 객체인지)으로 비교한다. 타입이 다르면 false.
(`in`, `unique`, `index_of`, `union` 등도 같은 비교를 쓴다.)

**`in` / `not in`** (Phase 46): `x in c`는 c가 리스트면 원소 중 `==`인 것이 있는지, 맵이면 키,
문자열이면 부분 문자열, bytes면 바이트 값(Int) 또는 부분열(bytes)을 검사한다. 그 밖의 조합은 에러.
주의: 단항 `not`은 비교보다 우선순위가 높다 — `not x in xs`는 `(not x) in xs`이므로
**`x not in xs`**를 쓴다.

**슬라이스** (Phase 46): `t[s:e]`는 list/str/bytes의 부분을 새 값으로 만든다. 경계를 생략하면
처음/끝, 음수는 끝에서부터(`a[-2:]` = 마지막 2개), 범위 밖은 잘라 맞춘다(Python과 같음, step 없음).
경계가 Int가 아니면 에러. (`slice(t, s, e)` 빌트인은 음수를 0으로 자르는 기존 동작을 유지한다.)

**for-in 순회 대상** (Phase 46): list(원소), map(키 — 삽입 순서), str(문자), bytes(0~255 정수),
channel(닫힐 때까지 수신). 변수가 둘 이상이면(`for k, v in m`) 원소를 분해한다: 맵은 `[키, 값]`
쌍으로 순회하고, 그 외에는 각 원소가 같은 길이의 리스트여야 한다(`for i, x in enumerate(xs)`).
길이가 다르면 에러(`분해: 값 2개 기대, 3개 발견`).

---

## 6. 동시성 모델 (Transparent Concurrency)

### 6.1 설계 원칙

1. **함수 색칠 없음**: async/await 키워드가 없다. 모든 함수는 동기·비동기
   구분 없이 하나의 형태로 작성된다.
2. **값 격리**: `spawn`에 전달되는 값(인자·붙잡은 변수·안에 든 클로저 상태 포함)은 새 작업용으로
   복사된다(3.3 "클로저가 붙잡는 것"). 작업 사이의 공유 가변 상태가 없으므로 락·뮤텍스·데이터 레이스가
   사용자에게 노출되지 않는다.
3. **구조적 동시성**: 모든 `spawn`은 가장 가까운 함수 본문 또는
   `parallel` 블록에 뿌리내린다. 스코프 종료 시 자동 조인되어
   작업 누수가 불가능하다.

**자동 대기는 얕다**: 값이 필요한 지점(연산·호출 인자·조건·인덱스·필드·return 등)에서 Future 자체를 기다린다.
리스트·맵 **안에 든** Future는 꺼내 쓸 때 기다린다. 그래서 `[spawn g()] == [3]`은 리스트 안의 Future와 3을
비교해 `false`다 — 결과끼리 비교하려면 `[wait(f)] == [3]`처럼 먼저 꺼낸다. (`print`만 표시를 위해 깊게 기다린다.)

### 6.2 spawn

```bang
let future = spawn expensive_work(data)
// ... 다른 작업 ...
let result = future + 1   // future 사용 시점에 자동 대기
```

- `spawn <expr>` → 표현식을 새 가상 스레드에서 실행, `Future` 반환.
- Future 값을 연산에 사용하면 자동으로 완료를 기다린다 (암묵적 await).
- 명시적 대기가 필요하면 `wait(future)` 내장 함수 사용.

### 6.3 parallel 블록

```bang
parallel {
    let a = spawn fetch_user(id)
    let b = spawn fetch_posts(id)
}
// 여기서 a, b 모두 완료 보장
```

- `parallel` 블록은 내부의 모든 `spawn`이 완료될 때까지 블록을 벗어나지 않는다.
- 블록 안에서 선언된 변수는 블록 밖에서 접근 가능 (스코프 승격).
- **하나가 실패하면 나머지를 취소한다** (Phase 69). 취소된 작업의 정리(`finally`)까지 모두 끝난 뒤에 그 에러를 던진다 —
  블록을 벗어난 뒤에 도는 작업은 없다. 블록 안에서 예외가 나도 같다: 블록의 작업을 취소하고 기다린 뒤 전파한다.
  거의 동시에 여럿이 실패하면 그중 어느 에러가 던져질지는 정해져 있지 않다.

### 6.3-1 함수 본문에 뿌리내림 (Phase 55)

`parallel` 블록 밖의 `spawn`은 **그 spawn을 실행한 함수 본문**에 뿌리내린다. 함수는 반환하기 전에
(명시적 `return`이든 끝에 도달하든) 자기 본문에서 시작한 작업을 모두 기다린다. 최상위 코드의 spawn은
프로그램 끝에 기다린다.

```bang
fn f() {
    spawn slow()          // f의 본문에 뿌리내림
    return "f 반환"        // slow()가 끝난 뒤에야 반환된다
}
```

- 함수가 spawn 결과를 돌려주면(`return spawn g()`) 그 작업은 반환 전에 이미 끝나 있다(`return`은 자동 대기 지점).
  그래서 `xs.map(x => spawn f(x))`는 하나씩 차례로 돈다 — `parallel_map(xs, f)`를 쓴다. `bang check`가 경고한다 (Phase 75).
- 자식 하나가 실패하거나 본문에서 예외가 나면 남은 자식은 취소된다(6.3과 같은 규칙).
- 작업을 함수보다 오래 살리는 방법은 없다 — 오래 도는 작업은 최상위나 바깥 함수에서 spawn한다.
- (Phase 55 이전에는 함수 본문 조인이 구현되지 않아, 함수가 자식을 기다리지 않고 먼저 반환했다.)

### 6.4 채널 (Channel)

```bang
let ch = channel()          // 크기 제한 없는 채널
let small = channel(8)      // 8개까지만 쌓이는 채널 — 가득 차면 send가 자리를 기다린다
send(ch, value)             // 값 전송
let v = recv(ch)            // 값 수신 (블로킹)
close(ch)                   // 채널 닫기
for msg in ch { ... }       // 채널이 닫힐 때까지 반복 수신
```

- `channel`, `send`, `recv`, `close`는 내장 함수(키워드 아님).
- 값은 복제되어 전달된다(값 의미론).
- `channel(n)`의 `n`은 1 이상의 정수다. 생산자가 소비자보다 빠를 때 메모리가 끝없이 늘지 않게 막는 장치(배압)다.
  (v0.51.0까지는 `n`을 받기만 하고 무시했다 — Phase 67에서 의미를 갖게 됐다.) 닫힌 채널에 보내면 에러다.
- 채널로는 **데이터 값만** 보낼 수 있다: `int` `float` `bool` `str` `nil` `list` `map`
  (컨테이너는 안쪽까지 재귀 검사). 함수·채널·Future·TCP 핸들을 보내면 — 리스트/맵
  안에 들어 있어도 — `try`/`catch`로 잡히는 런타임 에러가 난다.
  (v0.27까지는 조용히 `nil`로 바뀌었다. 헌법 7조 "조용한 마법 금지"에 따라 에러로 변경.)

### 6.4-1 select (멀티 채널 대기)

```bang
let r = select([ch1, ch2, ch3])   // 먼저 준비된 채널에서 수신
// r == [index, value]  (index = 입력 리스트에서의 채널 위치)
// 모든 채널이 닫히고 비면 nil
```

여러 채널 중 가장 먼저 값이 도착한 채널에서 수신한다. 값이 오거나 채널이 닫히면 바로 깨어난다(폴링하지 않음 — Phase 67).

### 6.4-2 spawn 에러 전파 (Phase 55)

spawn된 작업이 에러로 끝났는데 **아무도 그 결과를 받아 보지 않았다면**, 작업이 뿌리내린 스코프(함수 본문·
`parallel` 블록)가 끝날 때 그 에러를 던진다 — 호출자가 `try`/`catch`로 잡을 수 있고, 끝까지 안 잡히면
프로그램이 에러로 끝난다(종료 코드 1).

```bang
fn f() {
    spawn bad()           // bad()가 에러로 끝나면
    return "ok"
}
try { f() } catch e { print(e.kind) }   // 여기서 잡힌다
```

- 결과를 이미 받아 본 작업(`x + 1`처럼 값으로 써서 에러를 받았고 그걸 `catch`로 처리한 경우)의 에러는
  다시 던지지 않는다.
- 예외가 이미 전파 중일 때 함께 끝난 작업의 에러는 stderr 경고로 알린다(정보를 잃지 않게).
- (Phase 55 이전에는 경고만 출력하고 정상 종료(종료 코드 0)해서 스크립트·CI가 실패를 알 수 없었다.)

**기다리는 중이면 바로** (Phase 75). 결과를 받지 않은 작업, 곧 문장으로 쓴 `spawn f()`가 실패하면 부모는 스코프 끝까지 가지
않고 **다른 작업을 기다리는 곳**에서 그 에러를 받는다: 채널(`recv`, `for v in ch`, 가득 찬 채널의 `send`, `select`), Future,
`parallel_map`, `race`. 아래에서 `produce`가 채널을 닫지 못하고 죽어도 `for`는 영원히 기다리지 않는다.

```bang
fn total(path) {
    let ch = channel()
    spawn produce(path, ch)          // 여기서 난 에러는
    let sum = 0
    for v in ch { sum += v }         // 여기서 던져진다 (이미 온 값은 먼저 받는다)
    return sum
}
```

- 받은 에러는 보통 에러다: `catch`로 잡을 수 있고, 한 번만 던져진다.
- 소켓·파일·`sleep`을 기다리는 중에는 끼어들지 않는다 — 요청마다 `spawn handle(conn)` 하는 서버가 요청 하나 때문에 멈추지 않는다.
  채널에서 일감을 꺼내 `spawn`하는 반복이 일감 하나의 실패로 멈추지 않게 하려면 작업 안에서 잡는다.
- 결과를 받아 둔 작업(`let f = spawn g()`)의 에러는 끼어들지 않는다. `f`를 쓸 때나 스코프 끝에서 본다.

### 6.4-2a 교착 (Phase 75)

모든 작업이 서로를 기다리기만 하면 — 채널이나 Future를 기다리지 않는 작업이 하나도 없으면 — 프로그램은 영영 멈춘 것이다.
그러면 기다리던 작업 하나에 `deadlock` 에러를 던진다. 채널을 닫는 것을 잊었거나, 꺼내는 쪽이 먼저 끝난 경우가 대부분이다.

```
[2:14] 런타임 오류: 교착: 모든 작업이 서로를 기다림 — 이 채널에 값을 보내거나 채널을 닫을 작업이 없음 (다 보냈으면 `close(ch)`)
```

- 결과를 받아 둔 작업이 실패한 탓이면 `deadlock` 대신 그 작업의 에러를 그 부모에게 던진다.
- 바깥 세상이 깨울 수 있으면 교착이 아니다: 소켓·파일·입력·프로세스·`sleep`을 기다리는 작업이나 `timeout()`이 하나라도 있으면
  감지하지 않는다. 거짓 경보는 없지만, 서버가 도는 동안 다른 작업들끼리 멈춘 것은 찾지 못한다 — 시한(`timeout`)을 둔다.

### 6.4-3 serve_event — 논블로킹 이벤트 루프 서버

```bang
serve_event(addr, handler)   // handler: fn(req_str) -> resp_str
```

단일 스레드가 리액터(epoll/kqueue/IOCP)로 리스너와 모든 연결의 readiness를
멀티플렉싱한다. 데이터가 도착한 연결만 읽어 요청이 완성되면(헤더 끝 `\r\n\r\n` + `Content-Length`만큼의 본문)
`handler(요청문자열)`을 호출하고, 반환된 문자열(전체 HTTP 응답)을 그대로 쓴다.
keep-alive로 같은 연결을 재사용한다. **유휴 연결은 스레드를 점유하지 않으므로**
적은 스레드로 수많은 동시 연결(C10K)을 유지할 수 있다. 핸들러가 던진 예외는
stderr 경고 후 해당 연결만 닫는다.

**한계 (반드시 인지):**
- **단일 스레드 이벤트 루프**다. 핸들러는 루프 스레드에서 동기 실행되므로,
  **CPU가 무거운 핸들러나 핸들러 내부의 블로킹 호출은 이벤트 루프 전체를 멈춘다**
  (그동안 다른 연결이 처리되지 않음). CPU 바운드 작업은 핸들러 안에서 직접 돌리지 말고,
  현재로서는 `spawn`/스레드풀 기반의 블로킹 서버(`tcp_accept` + `spawn`)를 쓰거나
  작업을 채널로 넘겨 분리하라.
- 요청 본문은 `Content-Length`가 있을 때만 모은다(chunked 요청 본문은 해석하지 않는다). 본문은 문자열이라
  UTF-8이 아닌 바이트는 U+FFFD로 바뀐다. 응답은 `str` 또는 `bytes`.
- 핸들러는 요청마다 독립 실행(`run_spawned`)되어 **요청 간 가변 상태를 공유하지 않는다**
  (공유가 필요하면 채널/외부 저장소 사용). 응답은 반드시 **완전한 HTTP 텍스트 문자열**이어야 한다.
- 활성(busy) 처리량은 단일 루프 스레드에 묶인다. "활성 처리량을 코어 수만큼 확장"하는
  것은 향후 과제(핸들러 풀 오프로드 또는 VM 중단/재개)다.

블로킹 모델(연결마다 `spawn`)과 비교: 블로킹은 CPU 병렬엔 강하나 연결당 스레드라
유휴 연결이 많으면 스레드가 고갈된다. `serve_event`는 그 반대 트레이드오프다.

### 6.5 parallel_map

```bang
let results = parallel_map(items, fn(item) {
    return process(item)
})
```

- 리스트의 각 요소를 병렬로 처리하고 결과를 순서 유지하여 반환.
- 각 호출은 `spawn`과 같은 격리로 실행된다 (클로저·모듈 전역을 원소마다 깊은 복사 —
  한 호출이 전역을 바꿔도 다른 호출에 보이지 않는다).
- 구조적 동시성: 반환 전에 모든 작업을 조인한다. 한 원소가 실패하면 **그 뒤 원소들**은 시작하지 않거나 취소하고,
  앞 원소들은 끝까지 기다린다. 그래서 언제 실행해도 같은 에러 — 원래 순서상 첫 에러 — 가 던져진다.
- `parallel_map(items, f, n)`: 동시에 도는 작업을 `n`개로 제한한다(외부 API의 동시 호출 제한 등).
  생략하면 최대 256개다. 먼저 끝난 작업이 다음 원소를 이어서 맡으므로 원소마다 걸리는 시간이 달라도
  고르게 나뉜다(Phase 67 — 이전에는 연속 구간으로 미리 나눴다).
  빌트인 함수(`parallel_map(xs, str)`)는 순차 실행한다.
- (v0.30.0까지는 VM에서 순차 실행되던 결함이 있었다 — Phase 45에서 수정.)

### 6.6 시간 제한과 취소 (Phase 69)

```bang
let r = timeout(5000, () => fetch(url))      // 5초 안에 끝나지 않으면 timeout 에러
let f = spawn long_job()
if is_done(f) == false { cancel(f) }          // 필요 없어진 작업 그만두기
let fastest = race([() => ask(a), () => ask(b)])  // 먼저 성공한 것, 나머지는 취소
```

- `timeout(ms, f)` — `f()`를 **평범하게 부른다**(새 작업이 아니므로 바깥 변수를 읽고 고칠 수 있다). 시한이 지나면
  그 안의 계산·대기·자식 작업을 모두 멈추고 `timeout` 에러를 던진다. 겹쳐 쓸 수 있고, 안쪽 `f`가 던진 에러는 그대로 나온다.
- `cancel(future)` — 작업을 취소하고 바로 돌아온다(기다리지 않는다). 그 결과를 쓰면 `cancelled` 에러다. 취소한 작업은
  여전히 제 스코프 끝에서 조인되지만 에러를 다시 던지지는 않는다. 이미 끝난 작업에는 아무 일도 없다.
- `is_done(future)` — 끝났는지 기다리지 않고 알려 준다. `cancel`·`is_done`은 Future를 인자로 받아도 기다리지 않는
  유일한 내장 함수다(메서드로 써도 같다: `f.cancel()`).
- `race(fns)` — 함수들을 동시에 시작해 가장 먼저 **성공한** 결과를 돌려주고 나머지는 취소한다. 모두 실패하면 첫 함수의
  에러를 던진다.

**취소가 일어나는 곳**: 취소된 작업은 다음 반복·함수 호출·대기(채널, Future, `sleep`, 소켓, HTTP, `proc_run`)에서 멈춘다.
기다리던 중이면 바로 깨어난다. 취소는 `catch`로 **잡을 수 없고** `finally`는 실행된다(정리 코드가 도는 동안은 취소가 다시
일어나지 않는다). 소켓 읽기를 그만둬도 연결은 그대로 쓸 수 있다. `proc_run`으로 띄운 프로세스는 종료시킨다(그 프로세스가
따로 띄운 프로세스는 건드리지 않는다).

**끊지 못하는 것**: 파일 읽기·쓰기 하나, 오래 도는 내장 함수 호출 하나(큰 리스트의 `sort` 등). 끝난 뒤에 멈춘다.

프로그램 전체에 거는 한도는 `--max-time`·`--max-memory`다(17.1).

### 6.7 작업이 실행되는 방식 (Phase 67)

작업은 OS 스레드 풀에서 돈다(코어 수만큼 병렬). 의미에 영향을 주는 약속은 다음뿐이다.

- **막히지 않는다**: 작업이 다른 작업·채널·네트워크를 기다리며 멈추면 다른 워커가 대신 일한다. 아직 시작하지 않은
  작업의 결과가 필요하면 기다리는 쪽이 그 자리에서 직접 실행한다. 그래서 작업이 작업을 낳는 재귀 분할이나 수천 개의
  대기 작업도 교착에 빠지지 않는다(동시에 도는 스레드 상한 4096).
- **쌓이지 않는다**: 서버의 accept 반복처럼 결과를 받지 않는 `spawn`을 끝없이 해도, 끝난 작업은 그때그때 정리된다.
- 작업의 실행 순서는 정해져 있지 않다.

---

## 7. 문자열 이스케이프 시퀀스

| 시퀀스 | 의미 |
|--------|------|
| `\n` | 줄바꿈 |
| `\t` | 탭 |
| `\r` | 캐리지 리턴 |
| `\0` | 널 문자 |
| `\\` | 역슬래시 |
| `\"` | 큰따옴표 |

**f-문자열 (보간)** (Phase 50): `f"..."` 안의 `{식}` 자리에 식의 값을 넣는다 (`str()`과 같은 표시 형식).
`f` 접두사가 없는 문자열은 지금처럼 중괄호를 글자 그대로 둔다(호환).

```bang
let name = "방"
print(f"안녕, {name}! {len(name) * 2}글자")   // 안녕, 방! 2글자
print(f"{m["key"]} { {"a": 1}["a"] }")        // 식 안에 따옴표·맵 리터럴 가능
print(f"{{중괄호}} 그대로")                     // {중괄호} 그대로
print(f"{3.14159:.2f} {1234567:,} {name:>5}")   // 3.14 1,234,567     방
```

- `{식:형식}`의 형식 지정자: `[[채움]정렬][0][너비][,][.정밀도][종류]` —
  정렬 `<` `>` `^`(숫자 기본 오른쪽, 그 외 왼쪽), `0` 숫자 0 채움(부호 뒤), `,` 천 단위 구분,
  종류 `f`(고정소수점, 기본 정밀도 6) `d`(정수) `x`(16진) `b`(2진) `%`(백분율). 종류 없이 정밀도만 쓰면
  숫자는 고정소수점, 문자열은 앞에서 자른다. 잘못된 지정자는 파스 에러, 값과 안 맞으면 `value` 에러.
- `{}`의 식은 값이 필요한 지점이다 — Future는 자동 대기(print처럼 깊게 해소).
- `f"""..."""` 여러 줄 f-문자열도 된다. `{}` 안에는 식 하나만 (문장·줄바꿈 불가).
- 식의 에러 위치는 원본 파일의 줄·열로 보고된다.
- 같은 형식 규칙을 함수로: `format("{} + {} = {:.1f}", 1, 2, 3)` (빌트인 124). 자리 표시는 `{}` 또는
  `{:형식}`만(순서대로), 인자 수와 자리 표시 수가 다르면 `argument` 에러.

**여러 줄 문자열** (Phase 46): `"""..."""`는 줄바꿈을 그대로 담는다. 이스케이프는 같게 처리되고,
안에 `"`를 그대로 쓸 수 있다. 소스의 줄바꿈이 CRLF여도 값은 `\n`이다.

**글 묶음** (Phase 75): 여는 `"""` 바로 뒤에서 줄을 바꾸면 코드의 들여쓰기를 값에 넣지 않는다 — 첫 줄바꿈, 닫는 `"""`만 있는 마지막
줄, 글이 있는 줄들의 공통 들여쓰기를 뺀다. 줄 끝의 `\`는 다음 줄과 잇는다. f-문자열도 같다(넣은 값은 건드리지 않는다).

```bang
fn prompt(topic) {
    return f"""
        {topic}을(를) 설명하세요.
          - 한 문단으로, \
        예를 하나 들어서
    """
}
print(prompt("클로저"))
// 클로저을(를) 설명하세요.
//   - 한 문단으로, 예를 하나 들어서
```

들여쓴 그대로 두려면 여는 `"""`와 같은 줄에서 글을 시작한다. 끝에 줄바꿈이 필요하면 빈 줄을 하나 더 둔다.

---

## 8. 에러 처리

모든 에러 메시지는 `[줄:열]` 형식의 소스 위치를 포함한다. import한 모듈 안에서 난 에러는
`[모듈경로 줄:열]`로 그 파일을 밝히고, 그 파일의 소스 줄을 보여 준다 (Phase 56).
spawn한 작업 안에서 난 에러는 결과를 꺼낸 줄이 아니라 **작업 안에서 실제로 난 줄**을 가리킨다
(`catch e`의 `e.line`도 같다). 작업을 시작하다 난 에러(인자 수 등)는 spawn/parallel_map을 호출한 줄을 가리킨다.

함수 안에서 난 에러가 끝내 잡히지 않으면 **호출 경로**를 안쪽부터 함께 보여 준다 (Phase 67). 최상위에서 바로 난
에러는 위치 하나로 충분하므로 붙이지 않고, 아주 깊은 재귀는 가운데를 줄인다.

```
[2:12] 런타임 오류: 맵에 키 'name' 없음 (없을 수 있으면 m[k] ?? 기본값)
    |
  2 |     return m.name
    |            ^
호출 경로 (안쪽부터):
  inner (2:12)
  outer (5:13)
  main (8:1)
```

에러 종류:
- **LexError**: 예상하지 못한 문자, 종료되지 않은 문자열, 잘못된 이스케이프
- **ParseError**: 문법 오류 (기대하지 않은 토큰 등)
- **RuntimeError**: 타입 불일치, 정의되지 않은 변수, 0 나눗셈 등

### 8.1 예외 (try / catch / throw)

런타임 에러는 `try`/`catch`로 잡아 복구할 수 있고, `throw`로 임의의 값을 던질 수 있다.

```
try {
    <문장들>
} catch <이름> {
    <문장들>   // <이름>에 던져진 값이 바인딩됨
}

throw <식>
```

`catch { … }`처럼 이름은 생략할 수 있고, 뒤에 `finally { … }`를 붙일 수 있다(`catch` 없이 `try … finally …`도 된다).

**finally** (Phase 68): try를 **어떻게 떠나든** — 정상으로 끝나든, 에러가 나든, `return`·`break`·`continue`로 나가든 —
마지막에 한 번 실행한다. `return 식`의 값은 finally보다 먼저 정해진다. finally 안에서 `return`·`throw`·`break`하면
그것이 앞의 결과(날아가던 에러 포함)를 대신한다. `exit()`는 finally를 실행하지 않는다.

규칙:
- `throw <식>`은 임의의 값(문자열·맵·숫자 등)을 예외로 던진다. 현재 함수에서
  즉시 빠져나와 가장 가까운 바깥 `try`의 `catch`로 전파된다. 호출 스택을 가로질러
  전파되므로, 중첩 함수에서 던진 예외도 호출자의 `try`에서 잡힌다.
- 내장 런타임 에러(0 나눗셈, 타입 불일치 등)도 `catch`로 잡힌다. 이 경우 catch
  변수에는 **맵 `{kind, message, line, col}`**이 바인딩된다 (Phase 48 — 이전에는 메시지 문자열).
  `kind`로 에러 종류를 구별하고(8.2), `message`가 사람이 읽는 메시지다.
  사용자가 `throw`한 값은 가공 없이 그대로 바인딩된다. 이 규칙은 **작업과 콜백을 건너도** 같다
  (Phase 62): `spawn`·`parallel_map`·함수 본문 조인·`parallel` 블록, 그리고 `map`·`filter` 같은 내장 함수에
  넘긴 콜백 안에서 잡히지 않은 `throw` 값은 바깥 `catch`에 원래 값 그대로 도착한다(이전에는
  `{kind: "error", message: "잡히지 않은 예외: …"}` 맵으로 바뀌었다). 다른 작업으로 넘긴 Future를 통해
  받은 값은 결과 값과 똑같이 격리된다(6.1 — 안에 든 클로저 상태를 공유하지 않음).
- catch에서 받은 맵을 `throw e`로 다시 던졌는데 끝내 잡히지 않으면, **처음 난 자리**와 거기서부터의 호출 경로로
  보고한다(내장 에러든 직접 던진 맵이든 — Phase 75). 고친 맵(`throw {...e, message: "…"}`)은 새 에러라서 던진 자리로 보고한다.
- `catch` 블록은 그 try 자신의 핸들러로 보호되지 않는다. catch 안에서 다시
  `throw`하면 더 바깥의 `try`로 전파된다(re-throw).
- 잡히지 않은 예외는 프로그램을 비정상 종료시킨다("잡히지 않은 예외: …").
- `try` 본문 안에서의 `return`/`break`/`continue`는 핸들러를 올바르게 정리한다.

```
fn parse_int(s) {
    let n = int(s)        // 변환 실패 시 런타임 에러
    return n
}

try {
    print(parse_int("42"))     // 42
    print(parse_int("abc"))    // 여기서 에러 발생 → catch로
} catch e {
    print("파싱 실패: " + e.message)   // e.kind == "value"
}
```

### 8.2 에러 종류 (`e.kind`)

`kind` 값은 대외 계약이다 (이름을 바꾸지 않는다).

| kind | 언제 |
|---|---|
| `zero_division` | 0으로 나누기·나머지 |
| `overflow` | 정수 오버플로 |
| `index` | 리스트·문자열·bytes 인덱스 범위 초과 |
| `key` | 맵에 없는 키 읽기(`m[k]`, `m.k`), 없는 키에 복합 대입, 경로 대입 중간 키 없음 |
| `type` | 연산·비교·호출·인덱스·필드 접근 대상의 타입이 맞지 않음, 타입 힌트 위반 |
| `argument` | 함수·빌트인의 인자 개수나 인자 타입이 잘못됨 |
| `value` | 형식은 맞지만 값이 잘못됨 — JSON/정규식 파싱, `int("abc")`, 분해 길이 불일치 등 |
| `io` | 파일·디렉터리·네트워크·프로세스·환경 빌트인의 실패 |
| `assertion` | `assert` / `assert_eq` 실패 |
| `import` | 모듈을 찾거나 실행하지 못함 |
| `permission` | 권한 모드에서 허가하지 않은 파일·네트워크·프로세스·환경 변수 접근 (17장, Phase 64) |
| `limit` | 실행 한도 초과: 끝나지 않는 재귀, 지나치게 깊은 콜백·값 중첩 (Phase 67), `--max-time`·`--max-memory` (17.1) |
| `timeout` | 정해진 시간 안에 끝나지 않음: `timeout()`, HTTP의 `timeout_ms`, `tcp_set_timeout` (Phase 69) |
| `cancelled` | 취소된 작업의 결과를 씀 (Phase 69) |
| `deadlock` | 모든 작업이 서로를 기다려 더 나아갈 수 없음 (6.4-2a, Phase 75) |
| `error` | 그 밖의 런타임 에러 |

```
try {
    let cfg = json_parse(read_file("config.json"))
} catch e {
    if e.kind == "io" { print("설정 파일 없음 — 기본값 사용") }
    else { throw e }               // 그 밖의 에러는 다시 던짐
}
```

### 8.3 없는 맵 키 (Phase 48)

맵에 없는 키를 읽으면(`m["k"]`, `m.k`) `key` 종류의 에러다 (이전에는 조용히 `nil`).
없을 수도 있는 키는 명시적으로 다룬다: `get(m, k, 기본값)`, `has(m, k)`, `k in m`. `get`은 리스트에도 쓴다 — `get(xs, i, 기본값)`은
범위를 벗어난 번호에서 기본값(생략하면 nil)을 준다.
리스트 인덱스 범위 초과가 에러인 것과 같은 원칙이다 (헌법 7조 — 조용한 마법 금지).

### 8.4 진단 출력: 힌트와 JSON (Phase 65)

**다른 언어 습관 힌트**: 오류가 Python·JavaScript 습관 때문으로 보이면 사람용 출력 끝에 `= 힌트:` 줄을 붙인다.
판단은 오류가 난 줄(문자열·주석 제외)을 보고 한다 — 오류 위치가 습관 단어 다음 토큰을 가리키는 경우가 많아서다.
대상: `elif` `def` `function` `var`/`const` `class` `lambda` `except` `raise` `import x`(문장형) `pass` `None`/`null`/`undefined`
`True`/`False` `is` `&&`/`||` `!x` `x++` `**` `for (…; …)` 콜론 블록(`if x:`) Python 조건식(`a if c else b`), 런타임의 `.append`·`.length`
등(런타임 오류는 메시지에 그 이름이 있을 때만), `"=" * 40`(→ `repeat`). 같은 줄의 연쇄 오류에는 한 번만 보인다.

**문법 오류는 고칠 곳에 하나씩** (Phase 75): 한 줄에서는 첫 문법 오류만 알린다(뒤의 것은 대개 앞의 것 때문에 생긴다). 닫지 않은
괄호는 파일 끝이 아니라 연 곳을 가리킨다. 안 쓴 변수의 경고는 그 이름을 가리킨다. 아주 긴 줄은 오류 자리 앞뒤 80자만 보인다
(`bang compile`로 만든 프로그램은 줄 전체를 보인다).

```
[1:9] 리졸브 오류: 정의되지 않은 변수: 'None'
    |
  1 | let y = None
    |         ^
    = 힌트: 값이 없음은 `nil`
```

**JSON 진단** (AI 에이전트·편집기용): 진단 하나를 JSON 한 줄로 낸다(JSON Lines, 필드 순서 고정).

- `bang check --json 파일` — stdout. 문제가 없으면 아무것도 출력하지 않고 종료 코드 0, 오류가 있으면 1.
- `bang run --json 파일` — stderr. 프로그램 출력(stdout)은 그대로다.

```
{"severity":"error","stage":"runtime","kind":"type","message":"필드 접근: List 에 필드 'append' 없음","file":"app.bang","line":3,"col":1,"hint":"리스트에 추가는 `xs += [v]` …"}
```

| 필드 | 값 |
|---|---|
| `severity` | `"error"` 또는 `"warning"` |
| `stage` | `"lex"` `"parse"` `"resolve"` `"type"` `"compile"` `"runtime"` |
| `kind` | 런타임 오류의 종류(8.2, `e.kind`와 같음). 그 밖의 단계는 `null` |
| `message` | 위치 접두어 없는 메시지 |
| `file` | 파일 경로 (import한 모듈 안의 런타임 오류면 그 모듈) |
| `line` `col` | 1부터. 위치가 없으면 0 |
| `hint` | 힌트 문자열 또는 `null` |
| `trace` | 런타임 오류의 호출 경로 `[{"func","file","line","col"}]` (안쪽부터). 함수 안에서 난 오류에만 있다 (Phase 67) |

## 9. 타입 (Gradual Typing)

변수·매개변수·반환값에 타입을 적을 수 있다. 적지 않아도 되고(점진적), 적은 곳은 **실행 전**(`bang check`)과
**실행 중** 두 번 검사한다. 타입은 값의 모양을 말할 뿐 값을 바꾸지 않는다 — 변환도, 태그도 붙지 않는다.

### 9.1 타입 표기 (Phase 68)

| 표기 | 뜻 |
|------|------|
| `int` `float` `bool` `str` `bytes` `nil` `list` `map` `fn` `any` | 기본 타입. `float` 자리에는 int도 올 수 있다(값은 int 그대로) |
| `list[T]`, `map[K, V]` | 원소·키·값의 타입까지. K는 `str` 또는 `int` |
| `{name: str, age?: int}` | 레코드: 이 필드들을 가진 맵. `?`가 붙은 필드는 없어도 된다 |
| `A \| B` | 둘 중 하나. 여러 줄로 쓸 때는 줄 앞에 `\|`를 둔다 |
| `T?` | `T \| nil` |
| `"admin"`, `3`, `true` | 그 값 하나 (리터럴 타입) — 합집합으로 묶으면 열거형이 된다 |
| `User`, `models.User` | `type`으로 선언한 이름, import한 모듈의 타입 |

```bang
type User = {
    // 화면에 보이는 이름
    name: str
    age?: int
    role: "admin" | "user"
}
type Shape =
    | {kind: "circle", r: float}
    | {kind: "rect", w: float, h: float}
type Tree = {value: int, kids: list[Tree]}   // 자기 자신을 가리킬 수 있다

fn greet(u: User) -> str { return f"안녕, {u.name}" }
let teams: map[str, list[User]] = {}
```

- `type`은 파일 최상위에서만 선언한다. 순서와 상관없이 서로를 가리킬 수 있다. `type`은 이 자리에서만 특별한
  단어다 — 내장 함수 `type(x)`는 그대로 쓴다.
- 레코드는 **적힌 필드만 본다**: 맵에 다른 키가 더 있어도 맞는다(구조적 타입). 단, `bang check`는 리터럴에 적은
  낯선 필드가 빠진 필드의 오타로 보이면 알려 준다.
- 바로 위에 `//` 주석을 달면 그 선언의 설명이 된다(9.4에서 쓴다).
- 다른 모듈의 타입은 `let m = import("models")` 다음에 `m.User`로 쓴다.
- 선언한 이름은 값이기도 하다(`type(User)` → `"Type"`). `schema`·`validate`에 넘기고, 다른 작업·모듈로 전달할 수 있다.

### 9.2 언제 검사하는가

- 표기한 `let`, **그 변수에 다시 대입할 때마다**(`x = v`, `x += v`), 표기한 변수 안쪽의 대입(`xs[0] = v`, `u.age = v`),
  매개변수(함수에 들어올 때, 기본값 포함), 반환값(`return` 없이 끝나 `nil`이 되는 경우 포함).
  값이 Future면 기다린 뒤 검사한다. (Phase 68 — 이전에는 다시 대입할 때 검사하지 않았다.)
- 맞지 않으면 `type` 에러다. 메시지는 **어디가** 틀렸는지 경로로 말한다:
  `타입 불일치: int 기대, Str 받음 (user.age)`, `타입 불일치: 필드 'name'(str) 없음 (team.members[2])`.
- 컨테이너를 검사하는 비용은 원소 수에 비례한다. `xs += [v]`나 `xs[i] = v`처럼 한 원소만 바꾸는 갱신은 그 원소만 검사한다.
- 실험적 AOT 컴파일(`bang compile`)은 타입 표기를 지원하지 않으며 컴파일 에러를 낸다.

### 9.3 정적 검사 (`bang check`)

실행하지 않고 **확실한 잘못만** 보고한다. 타입을 모르는 값(표기 없는 매개변수 등)은 통과시켜 거짓 경보를 내지 않는다.

- 대입·인자·기본값·반환값의 타입 충돌, `return` 없이 끝나는 길, 레코드에 없는 필드(`u.nmae` → "'name'을(를) 쓰려던 것 아닌가요?")
- `match`가 합집합·불리언의 모든 경우를 다루지 않음, 절대 맞을 수 없는 패턴
- **import한 모듈** (Phase 74): 없는 모듈, 모듈에 없는 이름(`lib.find_usr`)·타입, 모듈 함수에 맞지 않는 인자의 수·이름·타입.
  모듈은 실행하지 않고 읽기만 한다. `import("글자 그대로")`일 때만 본다 — 이름을 실행 중에 정하거나 변수를 다시 대입하면
  모르는 값이다. `try` 안의 import는 없을 수도 있다고 쓴 것이므로 없어도 보고하지 않고, `m?.x`·`m?.x ?? y`는 있는지 묻는 것이므로
  보고하지 않는다. 모듈 자체의 오류는 그 파일을 검사할 때 나온다.
- **내장 함수** (Phase 74): 맞지 않는 인자(`split(5)`, `n.upper()`), 없는 옵션(`{timeout: 5}`), 결과 맵의 없는 필드(`r.stauts`).
  `map`·`filter`·`sort_by` 등에 넘긴 함수는 리스트 원소의 타입을 매개변수의 타입으로 안다.
  시그니처는 `src/stdlib/builtins.bang` 하나에 적혀 있고, 테스트가 "검사가 거절한 호출은 실행해도 에러"임을 확인한다.

`bang run`은 타입 오류로 실행을 막지 않는다 — 실행 중 검사가 같은 규칙을 지킨다.

### 9.4 타입을 데이터로: `schema` · `validate` · `fn_info`

```bang
let user = validate(User, json_parse(body))   // 맞으면 값 그대로, 아니면 type 에러(경로 포함)
let s = schema(User)                          // JSON Schema (맵)

// 두 도시의 거리를 km로 구한다
fn distance(
    // 출발 도시 이름
    from: str,
    to: str,
    unit: "km" | "mi" = "km",
) -> float { ... }
let info = fn_info(distance)   // {name, doc, params: <JSON Schema>, rest, returns: <JSON Schema>}
```

- `schema(T)`의 레코드에는 `additionalProperties: false`가 붙는다 — 값을 **만드는** 쪽(LLM의 구조화 출력 등)에는
  적힌 필드만 요구하고, **받는** 쪽(`validate`)은 더 있는 필드를 허용한다. 자기 자신을 가리키는 타입은 `$defs`/`$ref`로 쓴다.
- `fn_info(f)`는 함수 위 주석을 설명으로, 매개변수 타입·주석·상수 기본값을 스키마로 돌려준다. LLM 도구 정의에 그대로 쓸 수 있다.
  타입을 적지 않은 매개변수는 기본값의 타입을 적는다(안내용 — 호출할 때 검사하지는 않는다). `...나머지`는 배열로 들어가고
  그 이름이 `rest`에 있다. 스키마에 맞는 맵 `m`은 `f(...m)`으로 그대로 부를 수 있다 (Phase 71).

---

## 10. 시스템 빌트인 (프로세스·환경·대기·파일)

스크립트 실무용 빌트인. 실패는 모두 `try`/`catch`로 잡히는 런타임 에러다.

**스크립트 인자와 표준 입력** (Phase 62):

- `args()` → `[스크립트 경로, 인자...]` (Python `sys.argv`와 같은 모양). `bang app.bang a "b c"` →
  `["app.bang", "a", "b c"]`. 옵션(`--dump-ast`)은 스크립트 경로 **앞에만** 오고, 경로 뒤의 모든 인자는
  스크립트의 것이다(`-`로 시작해도). 표준 입력 실행(`bang - x`)은 `["-", "x"]`. REPL·`bang test`에서는 `[]`.
  (이전에는 프로세스 argv 전체를 돌려주었고, 스크립트 뒤의 인자를 실행할 파일로 오인했다.)
- `input()` / `input(프롬프트)` → 한 줄(줄바꿈 제외). **입력 끝(EOF)이면 `nil`** — 빈 줄 `""`과 구별된다
  (Phase 62 — 이전에는 EOF도 `""`였다). 전형적인 루프: `let l = input()` 후 `if l == nil { break }`.

**`print`와 표준 출력** (Phase 54): `print`는 표준 출력에 바로 쓰고 아무것도 메모리에 남기지 않는다
(이전에는 출력한 모든 줄을 내부 목록에도 쌓아 오래 도는 서버의 메모리가 계속 늘었다). 읽는 쪽이 파이프를
닫으면(`bang app.bang | head`) 에러 메시지 없이 종료 코드 141(128+SIGPIPE)로 조용히 끝난다. 그 밖의 쓰기
실패는 `io` 종류의 런타임 에러다.

| 함수 | 반환 | 실패 조건 |
|---|---|---|
| `proc_run(argv[, 옵션])` | `{"code": int\|nil, "stdout": str, "stderr": str}` | 빈 리스트, 문자열 아닌 원소, 명령을 찾을 수 없음 |
| `env_get(name[, default])` | `str`, 없으면 `default`(생략하면 `nil`) | 값이 유니코드가 아님 |
| `env_cwd()` | `str` (현재 작업 디렉터리) | 읽을 수 없음 |
| `sleep(ms)` | `nil` | 음수 |
| `file_remove(path)` | `nil` | 없는 파일, 디렉터리 지정 |
| `file_move(src, dst)` | `nil` | 원본 없음, 다른 볼륨으로 이동 |
| `dir_create(path)` | `nil` (중간 경로 포함, 이미 있으면 통과) | 같은 이름의 파일이 있음 |
| `file_append(path, s)` | `nil` (없으면 생성) | 쓰기 실패 |
| `file_copy(src, dst)` | `nil` (있으면 덮어씀) | 원본 없음 |
| `file_info(path)` | `{type: "file"\|"dir"\|"other", size, modified}` (`modified`는 ms), 없으면 `nil` | 읽을 수 없음 |
| `file_each_line(path, f)` | `nil`. 줄마다 `f(줄)`, `false`면 중단 | 없는 파일, UTF-8이 아닌 줄 |
| `glob(pattern)` | 맞는 파일 경로 리스트 (정렬됨) | 잘못된 패턴(`value`) |
| `dir_remove(path[, all])` | `nil`. `all`이 `true`면 안에 든 것까지 | 비어 있지 않음, 없는 디렉터리 |
| `temp_dir()` | 새로 만든 빈 디렉터리 경로 | 만들 수 없음 |

```bang
let r = proc_run(["git", "status", "--short"])
if r.code != 0 {
    print_err(r.stderr)
}
```

`proc_run` 규칙:
- 셸을 거치지 않는다. `argv[0]`을 직접 실행하고 나머지를 인자로 넘긴다. 따라서
  셸 문법(파이프, `*` 글롭, 환경 변수 치환)은 해석되지 않으며, 셸 주입이 불가능하다.
  Windows의 `echo`/`dir`처럼 셸 내장 명령은 실행 파일이 아니므로 직접 부를 수 없다.
- 옵션 맵(Phase 69·70): `stdin`(str·bytes·채널 — 생략하면 빈 입력), `cwd`(실행할 디렉터리), `env`(더할 환경 변수 맵),
  `on_line`(`fn(줄)`). 모르는 키는 `argument` 에러다.
  - 채널을 `stdin`으로 주면 들어오는 값을 그대로 쓰고(줄바꿈을 붙이지 않는다) 채널이 닫히면 입력을 끝낸다. 프로세스가 먼저
    끝나면 채널이 열려 있어도 기다리지 않는다.
  - `on_line`은 표준 출력을 받는 대로 줄마다 부른다(같은 작업 안에서). 결과의 `stdout`은 `nil`이다. `false`를 돌려주거나
    콜백이 에러를 내면 프로세스를 종료시킨다(앞의 경우 `code`는 `nil`).
- 시간 제한은 `timeout(ms, () => proc_run(...))`으로 건다 — 시한이 지나면 프로세스를 종료시킨다.
- 0이 아닌 종료 코드는 에러가 아니라 `code`로 돌려준다. Unix에서 시그널로
  종료되면 `code`는 `nil`이다.

`sleep`은 현재 작업만 멈춘다. `spawn`된 작업에서 불러도 스케줄러의 탄력 풀이
다른 작업을 계속 처리한다.

**한계 (반드시 인지)**:
- `proc_run`의 stdout/stderr에 UTF-8이 아닌 바이트가 있으면 `�`(U+FFFD)로 대체된다
  (바이트 값 타입 도입 전까지의 한계).
- `serve_event` 핸들러 안의 `sleep`/`proc_run`은 단일 스레드 이벤트 루프 전체를 멈춘다.
- `file_move`는 다른 드라이브·볼륨으로 이동하지 못한다(복사 후 삭제로 대체).

**`glob` 패턴** (Phase 70): `*`(이름 안의 아무 글자들) `?`(한 글자) `[a-z]` `[!a]` `{a,b}` `**`(0단계 이상의 디렉터리).
`/`로 끝나면 디렉터리를, 아니면 파일을 찾는다. 점으로 시작하는 이름은 패턴에도 점을 적어야 맞는다. `**`는 심볼릭 링크로 된
디렉터리를 따라가지 않는다. 결과는 어느 OS에서나 `/`로 적는다. `list_dir`의 결과도 정렬되어 있다.

---

## 11. 바이트 값 타입 (bytes)

`bytes`는 **불변** 바이트 열이다. 문자열(`str`)은 항상 유효한 UTF-8이어야 하므로,
이미지·압축 파일·바이너리 프로토콜처럼 UTF-8이 아닌 데이터는 `bytes`로 다룬다.

- **값 의미론**: list/str과 같다. 바인딩·인자·채널·spawn에서 복제된 것처럼 동작한다
  (불변이므로 내부적으로는 공유해도 관찰상 차이가 없다). 채널로 보낼 수 있다.
- **리터럴 문법 없음** (헌법 6조 "작은 표면"). 변환 빌트인으로 만든다.
- 타입 힌트 이름은 `bytes`, `type(b)`는 `"Bytes"`.

| 연산 | 결과 |
|---|---|
| `len(b)` | 바이트 수 |
| `b[i]` | `0..255` 정수. 음수 인덱스는 뒤에서부터. 범위 밖이면 에러 |
| `slice(b, s, e)` | 새 `bytes` (범위는 list/str의 slice와 같이 잘라 맞춤) |
| `a + b` | 연결한 새 `bytes` |
| `a == b` | 내용 비교 |
| `b[i] = v` | **에러** — 불변. `slice`와 `+`로 새 값을 만든다 |
| `for x in b` | 각 바이트를 `0..255` 정수로 순회 (Phase 46) |
| `b[s:e]` | 슬라이스 — 새 `bytes` |
| `x in b` | 바이트 값(Int) 또는 부분열(bytes) 포함 여부 |

| 빌트인 | 설명 |
|---|---|
| `bytes_from_str(s)` | 문자열을 UTF-8로 인코딩 |
| `bytes_to_str(b)` | UTF-8로 디코딩. 유효하지 않으면 **에러** (조용히 `�`로 바꾸지 않음) |
| `bytes_from_hex(s)` | `"48656c6c6f"` → bytes. 대소문자 무관. 홀수 자릿수·비16진 문자는 에러 |
| `bytes_to_hex(b)` | 소문자 16진수 문자열 |
| `file_read_bytes(path)` | 파일 전체를 무손실로 읽기 |
| `tcp_read_bytes(conn)` | 최대 4096바이트 1회 읽기. EOF면 빈 `bytes` |

`split(b, 구분자[, 횟수])`와 `find(b, 찾을 것)`도 바이트를 받는다 — 구분자는 `str`이어도 된다. 조각은 `bytes`, 위치는 바이트 수다(Phase 75).

쓰기 빌트인은 `str`과 `bytes`를 모두 받는다: `write_file(p, data)`,
`file_append(p, data)`, `tcp_write(conn, data)`.

표시(`print`)는 `<bytes 길이: 16진수>` 형식이며 앞 32바이트까지만 보인다.
`json_stringify`는 `bytes`를 직렬화하지 않는다(에러) — 필요하면 `bytes_to_hex`로 변환한다.

```bang
let png = file_read_bytes("logo.png")
print(bytes_to_hex(slice(png, 0, 8)))   // 89504e470d0a1a0a (PNG 시그니처)
write_file("copy.png", png)             // 무손실 복사
```

**한계**: `proc_run`의 stdout/stderr와 `http_get`의 body는 아직 `str`이다(비-UTF-8은 `�`로 대체).

---

## 12. HTTP 클라이언트 (http_get / http_post / http_request)

```bang
let r = http_get("https://example.com/")
print(r.status)                 // 200
print(r.headers["content-type"]) // 헤더 키는 소문자
print(len(r.body))
```

- `http_get(url[, headers[, options]])` → `{"status": int, "headers": map, "body": str, "url": str}`. `http://`와 `https://`를
  지원한다. `url`은 리다이렉트를 따라간 뒤의 주소다. 여러 번 온 헤더는 `, `로 잇는다(`set-cookie`는 줄바꿈으로).
- **리다이렉트**는 10번까지 따라간다 (Phase 71 — 이전에는 따라가지 않았다). 넘으면 `io` 에러. 303과 POST의 301·302는 본문 없는
  GET이 되고, 307·308은 그대로 다시 보낸다. 다른 서버로 넘어갈 때 `Authorization`·`Cookie`·`X-Api-Key`는 보내지 않는다.
  옵션 `redirects: 0`이면 3xx를 그대로 돌려준다. 권한 모드에서는 옮겨 갈 곳마다 허가를 확인한다.
- **연결 재사용** (Phase 71): 응답을 끝까지 받은 연결은 50초(서버가 `Keep-Alive: timeout`으로 더 짧게 알리면 그보다 먼저)까지
  두었다가 같은 서버로 가는 다음 요청에 쓴다. 작업끼리도 나눠 쓴다. POST처럼 되풀이하면 안 되는 요청은 서버가 연결을
  이어 쓰겠다고 밝혔거나 실제로 이어서 답한 연결에만 보낸다 — 끊긴 연결에 보내 두 번 처리되는 일이 없게 한다.
- **프록시** (Phase 71): 환경 변수 `HTTPS_PROXY`·`HTTP_PROXY`·`ALL_PROXY`·`NO_PROXY`(소문자도)를 따른다. 이 컴퓨터(localhost)로
  가는 요청은 거치지 않는다.
- 4xx/5xx는 에러가 아니라 `status`로 돌려준다. 연결 실패·TLS 실패는 catch 가능한 `io` 에러, 대기 시간 초과는 `timeout` 에러다.
- `Transfer-Encoding: chunked`와 `Content-Length`를 처리한다. 본문이 `Content-Length`·chunked 경계보다 먼저
  끊기면 `io` 에러다 (Phase 63 — 이전에는 대기 시간이 지나거나 연결이 끊기면 **잘린 본문을 조용히 돌려주었다**).
  chunked 본문은 받는 대로 해석한다(이전에는 데이터 안의 `0\r\n\r\n` 바이트를 끝으로 오판할 수 있었다).

**https 구현**: TLS는 rustls(+ring)로 처리한다. 헌법 5조 "자급 코어"의 유일한 의존성 예외이며,
`https` cargo feature(기본 켜짐)로 격리되어 있다. `cargo build --no-default-features`로 빌드하면
TLS 의존성이 빠지고 `https://` 요청은 "https를 지원하지 않음" 에러가 된다. 모든 OS에서 TLS 동작이
같다(OS 네이티브 TLS를 쓰지 않음).

인증서는 항상 검증한다(만료·자체 서명·호스트 불일치는 "TLS 핸드셰이크 실패" 에러). 검증을 끄는
옵션은 없다.

**한계 (반드시 인지)**:
- 루트 인증서는 바이너리에 내장된 Mozilla 목록(webpki-roots)이다. OS 인증서 저장소는 읽지 않는다. 자체 인증 기관(CA)을 쓰는
  사내 환경에서는 환경 변수 `SSL_CERT_FILE`에 PEM 파일을 주면 내장 목록에 **더해** 믿는다 (Phase 71).
- `body`는 `str`이다 — UTF-8이 아닌 응답은 `�`로 대체된다. 바이트 그대로 받으려면 옵션 `bytes: true`나 `save_to`.
- 클라이언트 인증서(mTLS), HTTP/2, 압축(gzip)은 지원하지 않는다(압축해서 보내 달라고 요청하지 않는다).

### 12.1 POST와 일반 요청 (Phase 52)

```bang
let r = http_post("https://api.example.com/items", {"name": "방"})   // map/list → JSON
let r = http_post(url, "plain text", {"Authorization": "Bearer t"})
let r = http_request("DELETE", url)
let r = http_request("PUT", url, bytes_from_str("raw"), {"Content-Type": "text/csv"})
```

- `http_post(url, body[, headers])` (빌트인 132), `http_request(method, url[, body[, headers]])` (133).
  반환과 에러 규칙은 `http_get`과 같다 (`{status, headers, body}`, 4xx/5xx는 status로).
- body: `str`(기본 Content-Type `text/plain; charset=utf-8`), `bytes`(`application/octet-stream`),
  map/list(JSON으로 직렬화, `application/json`), `nil`(본문 없음). `Content-Length`는 자동.
- headers: str 값의 맵. 같은 이름(대소문자 무시)을 주면 기본값(User-Agent·Accept·Content-Type) 대신 쓰인다.
  `Host`·`Connection`·`Content-Length`는 bang이 정하며 무시된다. 헤더 이름은 영숫자·`-`·`_`만,
  값에 줄바꿈이 있으면 `value` 에러(헤더 주입 방지). 메서드는 대문자 영문만(`value` 에러).

### 12.2 옵션: 대기 시간과 줄 단위 스트리밍 (Phase 63)

`http_post(url, body, headers, options)`, `http_request(method, url, body, headers, options)` — 마지막 인자 맵
(`headers`·`body`는 `nil`로 비워 둘 수 있다). `http_get(url, headers, options)`도 같다(Phase 69).

| 키 | 값 | 뜻 |
|---|---|---|
| `timeout_ms` | 0 이상의 int (기본 10000, 0 = 무제한) | 연결·요청 전송·응답 읽기 **각각**의 대기 상한. 스트리밍에서는 "다음 데이터가 올 때까지"의 상한이다 |
| `redirects` | 0~100 (기본 10) | 따라갈 리다이렉트 수. 0이면 3xx를 그대로 돌려준다 (Phase 71) |
| `bytes` | `true` | `body`를 문자열이 아니라 `bytes`로 돌려준다 (Phase 71) |
| `save_to` | 파일 경로 | **2xx** 본문을 메모리에 모으지 않고 받는 대로 파일에 쓴다. `body`는 `nil` (Phase 71) |
| `on_line` | 함수 `fn(line)` | **2xx** 응답 본문을 받는 대로 줄 단위로 넘긴다(줄 끝 `\n`·`\r\n` 제거, 마지막에 줄바꿈 없는 조각도 넘김). 결과의 `body`는 `nil` |

- 모르는 키나 잘못된 타입은 조용히 무시하지 않고 `argument` 에러다. `bytes`·`save_to`·`on_line`은 함께 쓸 수 없다.
- `on_line` 콜백은 요청을 부른 작업 안에서 동기로 실행된다(새 작업·스레드 없음). 붙잡은 변수를 바꿔 결과를 모으면 된다.
  콜백이 정확히 `false`를 돌려주면 그 자리에서 수신을 멈추고 연결을 닫는다(정상 반환). 콜백이 던진 값은 요청 밖의
  `catch`에 그대로 도착한다.
- 2xx가 아닌 응답(예: 429·500의 에러 JSON)은 콜백에 넘기지 않고 평소처럼 `body`에 모아 돌려준다 — `status`를 보고 처리한다.
- 서버 전송 이벤트(SSE, `text/event-stream`)는 이 줄 콜백으로 받는다: `data: ` 줄을 골라 `json_parse`한다.
  예제: `examples/llm_fanout.bang` (LLM API 병렬 호출 + 스트리밍, 테스트는 로컬 가짜 서버로 종단 검증).


---

## 13. 도구: 테스트·포맷·문서·편집기 (Phase 49, 74)

### 13.1 `bang test [경로...]`

- 경로를 생략하면 현재 디렉터리를 재귀 탐색한다 (`bang_modules/`, `.git/`, `target/` 제외).
  디렉터리에서는 `*_test.bang`과 `test_*.bang` 파일만 고르고, 파일을 직접 주면 이름과 상관없이 실행한다.
- 파일마다 최상위를 한 번 실행한 뒤, 이름이 `test_`로 시작하는 **최상위 함수**를 선언 순서대로
  인자 없이 호출한다. 에러 없이 끝나면 통과, 에러(`assert`/`assert_eq` 실패, `throw`, 런타임 에러)면 실패.
- 각 테스트는 `spawn`과 같은 **격리**로 실행된다 — 한 테스트가 전역을 바꿔도 다른 테스트에 보이지 않는다.
- 파스·리졸브·컴파일·최상위 실행 에러는 그 파일의 "파일 오류"로 보고한다.
- 실패나 파일 오류가 하나라도 있으면 exit 1 (CI에서 그대로 쓴다).
- `--filter=글`이면 이름에 그 글이 들어 있는 테스트만 실행한다. 하나도 없으면 exit 1.

`assert_eq(actual, expected)` (빌트인 123): `==`(3장·5장 동등 비교)로 같지 않으면
`assert_eq 실패: 기대 <expected>, 실제 <actual>` 에러를 던진다(문자열은 따옴표로 표시해 `1`과 `"1"`을 구별).

### 13.2 `bang fmt [--check] [경로...]`

의도적으로 보수적인 포매터다. 줄을 합치거나 나누지 않고 줄 안의 공백도 바꾸지 않는다.

- 들여쓰기를 4칸 단위로 맞춘다: 줄은 "가장 안쪽 미닫힘 괄호를 연 줄"보다 한 단계 깊고,
  줄 맨 앞의 닫는 괄호는 그 괄호를 연 줄의 수준으로 내어 쓴다. 이항 연산자·`=`·`and`/`or`로 끝난
  줄 다음 줄은 문장 첫 줄보다 한 단계 깊다(콤마는 해당 없음).
- 줄 끝의 공백과 `;` 제거(줄 가운데의 `;`는 그대로 — Phase 75), 연속 빈 줄은 하나로, 파일 앞뒤 빈 줄 제거, CRLF→LF, 끝에 줄바꿈 하나.
- 블록 주석과 여러 줄 문자열(`"""`)의 안쪽 줄은 그대로 둔다. 다만 여는 `"""` 뒤에서 줄을 바꾼 글 묶음(7장)은 공통 들여쓰기가 값에
  들어가지 않으므로 코드와 함께 옮긴다(Phase 75).
- 포맷 전후의 토큰열이 다르면(포매터 결함) 파일을 쓰지 않는다. 렉싱 오류가 있는 파일은 건너뛴다.
- `--check`: 파일을 바꾸지 않고, 포맷이 필요한 파일이 있으면 목록을 출력하고 exit 1.

### 13.3 `bang doc [이름 | 모듈 [이름] | llms]` (Phase 74)

실행하지 않고 시그니처와 설명 주석을 보여 준다.

- `bang doc split` — 내장 함수. `bang doc` — 내장 함수와 표준 모듈의 목록. 이름이 아니면 이름과 설명에서 찾는다(`bang doc 난수`).
- `bang doc std/http`, `bang doc lib/util.bang`, `bang doc std/http router` — 모듈의 선언들. import할 때와 같은 방법으로 찾는다.
  파일 첫머리의 `//` 주석(빈 줄로 끊어진 것)이 모듈의 설명, 선언(`fn`·`type`·`let`) 바로 위의 주석이 그 선언의 설명이다. `_`로 시작하는 이름은 뺀다.
- `bang doc llms` — 언어 전체를 요약한 `llms.txt`. bang을 모르는 AI에게 그대로 준다.

### 13.4 `bang lsp` — 언어 서버 (Phase 74)

표준 입출력으로 Language Server Protocol을 말한다. `bang check`와 같은 검사기를 쓰므로 편집기와 CI가 같은 오류를 본다.

- 오류 표시(저장하지 않은 내용으로, 열려 있는 모듈의 고친 내용까지)와 오타 고치기, 자동 완성, 설명, 매개변수 안내,
  정의로 이동, 쓰인 곳, 이름 바꾸기, 파일의 개요, 같은 이름 강조, 포맷
- 틀린 문장이 있어도 나머지 문장은 읽는다. 표준 모듈의 정의로 이동하면 임시 폴더에 꺼낸 읽기용 사본을 연다.
- 이름 바꾸기는 작업 폴더의 `.bang` 파일 전체에 적용한다. `{name}`은 `{name: 새이름}`이 되고(맵의 키는 데이터이므로),
  모듈에서 꺼내 쓰는 `let {f} = import(...)`는 `let {새이름: f}`가 된다. 내장 함수·맵의 필드·표준 모듈·`bang_modules/`의 이름은 바꾸지 않는다.
- 표준 출력은 프로토콜에만 쓴다. 문서 동기화는 전체 내용 방식이다.

---

## 14. 경로와 CSV (Phase 52)

### 14.1 경로 (`path_*`)

문자열만 다룬다 — 파일이 있는지 확인하지 않는다(`path_abs` 포함).

| 빌트인 | 결과 |
|---|---|
| `path_join(a, b, ...)` (125) | OS 구분자로 이음. 뒤 조각이 절대 경로면 거기서 다시 시작 (`path_join("a", "/x")` → `/x`) |
| `path_basename(p)` (126) | 마지막 이름 (`a/b.txt` → `b.txt`, 없으면 `""`) |
| `path_dirname(p)` (127) | 상위 경로 (`a/b.txt` → `a`, `b.txt` → `""`) |
| `path_ext(p)` (128) | 확장자, 점 없이 (`a.tar.gz` → `gz`, 없으면 `""`) |
| `path_abs(p)` (129) | 현재 디렉터리 기준 절대 경로 (심볼릭 링크는 풀지 않음) |

구분자는 OS를 따른다(Windows는 `\`). 비교할 때는 문자열을 직접 만들지 말고 `path_join`으로 만든다.

### 14.2 CSV (`csv_*`)

- `csv_parse(text)` (130) → 행 리스트, 각 행은 문자열 리스트. RFC 4180: `"..."` 따옴표 필드,
  `""` = 따옴표 글자, 따옴표 안 줄바꿈·쉼표 허용, CRLF/LF 모두. 마지막 줄바꿈·빈 줄은 행을 만들지 않는다.
  닫히지 않은 따옴표는 `value` 에러. 숫자 변환은 하지 않는다(`int(row[1])`).
- `csv_stringify(rows)` (131) → 텍스트. 행마다 `\n`, 쉼표·따옴표·줄바꿈이 든 필드만 따옴표로 감싼다,
  `nil`은 빈 칸, 그 밖의 값은 `str()` 표시. 행이 리스트가 아니면 `argument` 에러.
- 헤더 행 기준으로 맵을 만들려면: `let head = rows[0]` 후 `for row in rows[1:]`에서 `for i, name in enumerate(head) { rec[name] = row[i] }`.

---

## 15. 메모리 관리

bang은 값을 **참조 카운팅**으로 관리한다. 값은 마지막 참조가 사라지는 즉시 해제되므로 멈춤(GC pause)이 없다.
리스트·맵은 값이라 서로를 가리킬 수 없으므로, 순환은 클로저가 끼어 있을 때만 생긴다:

```bang
fn make() {
    let me = {}
    me = {"get": fn() { return me }}   // 맵 → 클로저 → 변수 me → 같은 맵 : 순환
    return me
}
```

- 객체(맵)를 담은 변수를 그 객체의 메서드(클로저)가 다시 붙잡을 때 (위 예)
- 함수 안에서 정의한 이름 있는 함수가 자기 자신을 재귀 호출할 때
- 작업(spawn·parallel_map·serve_event 요청 처리)마다 복사되는 모듈 전역과 그 안의 함수들

**순환 수집** (Phase 60): 참조 카운팅만으로는 이런 순환이 해제되지 않으므로, 순환이 생길 수 있는 지점을
후보로 모아 "바깥에서 들어오는 참조가 없는 순환"만 끊는다(trial deletion — `src/cycles.rs`).

- 후보: 클로저가 붙잡은 채 반환된 함수의 지역 변수들, 작업 경계에서 복사한 상태(작업이 끝날 때 수집).
- 함수 반환 후보는 2048개마다 수집하고, 살아남은 것은 늙은 세대로 옮겨 그 수가 두 배가 될 때 다시 본다
  (Python의 세대별 수집과 같은 분할 상환 방식). 작업이 끝날 때는 그 작업의 후보를 모두 본다.
- 바깥에서 닿는 값(실행 중인 함수의 변수, 연산 중인 값, 다른 변수·리스트가 가리키는 객체, 작업의 결과)은
  절대 건드리지 않는다. 테스트는 수집을 매 반환마다 일으키는 설정으로도 전체 테스트·예제가 같은 결과임을
  확인했다.
- 실측: 순환 객체 30만 개 298MB → 14MB, spawn 20만 회 75MB → 12MB(횟수와 무관). 시간 영향은 잡음 범위.

아주 깊게 중첩된 값(수십만 겹)도 안전하게 만들고 비교하고 버릴 수 있다 (Phase 67 — 이전에는 해제할 때 프로세스가
죽었다). 화면에 출력할 때는 너무 깊은 안쪽을 `…`로 줄인다.

**남은 한계**: 오래 살아남은 객체가 나중에 버려지면, 늙은 세대를 다시 볼 때까지(살아남은 후보 수가 두 배가 될
때까지) 메모리에 남는다. 새 객체를 더 만들지 않는 프로그램에서는 그 순환이 끝까지 남을 수 있다.

## 16. 모듈 해석 (import)

`import(spec)`은 `.bang` 파일을 실행하고 그 최상위 바인딩을 선언 순서의 맵으로 돌려준다. 순환 import는 `import` 에러다.

- 모듈 파일은 프로그램 전체에서 한 번만 실행된다. 같은 작업 안에서 다시 import하면 같은 모듈(같은 상태)을 받는다.
- 다른 작업이 import하면 **갓 실행된 상태의 사본**을 받는다 (Phase 67). 모듈 안의 변수도 작업 사이에 공유되지 않는다.
  여러 작업이 같은 모듈을 동시에 처음 import해도 된다(이전에는 "순환 import"로 잘못 실패할 수 있었다).

**기준 디렉터리** (Phase 62): 상대 경로와 바레 이름은 **`import`를 쓴 파일이 있는 디렉터리** 기준이다
(Python이 스크립트 위치를 기준으로 삼는 것과 같다). 그래서 프로그램을 어느 디렉터리에서 실행해도 같은 모듈을
찾는다. 이전에는 `bang`을 실행한 현재 디렉터리 기준이라, `lib/a.bang`이 같은 폴더의 `b.bang`을 가져오려면
`import("lib/b.bang")`으로 써야 했다. REPL과 표준 입력(`bang -`) 코드는 기준 파일이 없으므로 현재 디렉터리 기준이다.

| `spec` | 찾는 곳 (처음 찾은 것) |
|---|---|
| 절대 경로 | 그 경로 |
| `.bang`으로 끝나거나 `/`·`\`가 든 상대 경로 | `<기준>/<spec>` |
| 바레 이름 `name` | `<기준>/name.bang` → `<기준>/bang_modules/name/{name,main,lib}.bang` → 기준의 상위 디렉터리들의 `bang_modules/name/…` (위로 올라가며) → `BANG_PATH`(`:`, Windows는 `;` 구분)의 `<dir>/name.bang`, `<dir>/name/{name,main}.bang` |

위쪽 `bang_modules/` 탐색 덕분에 `bang_modules/pkg/pkg.bang` 안의 `import("util")`이 프로젝트의
`bang_modules/util/`을 찾는다(Node.js와 같은 방식).

### 16.1 패키지 (Phase 23, Phase 73에서 다시 씀)

중앙 레지스트리 없이 git 저장소를 의존성으로 쓴다. `bang.toml`의 `[dependencies]`는 원하는 것, `bang.lock`은 실제로 받은 커밋이다.
둘 다 저장소에 커밋하면 어디서 설치해도 같은 코드를 받는다(`bang_modules/`는 커밋하지 않는다).

```toml
[dependencies]
mathutils = "https://github.com/user/mathutils@v1.0.0"   # 주소@태그·브랜치·커밋 (없으면 기본 브랜치)
```

| 명령 | 하는 일 |
|---|---|
| `bang add [이름] 주소[@판]` | `bang.toml`에 적고 받는다. 이름을 빼면 주소의 마지막 부분(`bang-` 접두사는 뗀다). 받지 못하면 적지 않는다 |
| `bang install` | `bang.lock`에 기록된 커밋을 받는다. 기록이 없거나 `bang.toml`이 바뀐 것만 새로 정해 기록한다 |
| `bang install --locked` | 기록이 `bang.toml`과 조금이라도 다르거나 받은 폴더가 고쳐져 있으면 에러 (CI용) |
| `bang update [이름…]` | 지금의 최신 커밋으로 바꾸고 기록한다. 판(`@v1`)은 그대로 — 바꾸려면 `bang.toml`을 고치거나 `bang add` |
| `bang remove 이름` | 빼고, 이제 아무도 쓰지 않는 폴더를 지운다 |

- 패키지의 `bang.toml`에 적힌 의존성도 함께 받아 모두 프로젝트의 `bang_modules/` 바로 아래에 둔다. 두 패키지가 같은 이름을 서로 다르게
  적었으면 에러이고, 프로젝트의 `bang.toml`에 직접 적은 것이 이긴다.
- 고친 파일이나 직접 만든 커밋이 있는 폴더는 덮어쓰거나 지우지 않는다. git으로 받은 것이 아닌 폴더는 그대로 쓴다.
- 받을 때 패키지의 코드를 실행하지 않는다(설치 스크립트가 없다). 이름·판·주소는 폴더를 벗어나거나 git의 옵션이 될 수 없는 것만 받고,
  원격 패키지가 `file://`이나 이 컴퓨터의 경로를 의존성으로 가리키면 에러다.
- 다른 섹션과 주석은 그대로 둔다. `[dependencies]`에서 읽을 수 없는 줄은 줄 번호와 함께 에러다(이전: 조용히 무시).

## 17. 권한 모드 (Phase 64)

AI가 생성한 코드나 남이 준 스크립트를 실행할 때, 그 코드가 할 수 있는 일을 실행 전에 제한한다(Deno식 허가 목록).

```
bang --sandbox app.bang                                   # 아무것도 허가하지 않음
bang run --allow-read=./data --allow-net=api.anthropic.com app.bang
bang test --sandbox --allow-read=fixtures                 # 테스트도 같은 플래그
```

- **켜는 조건**: `--sandbox` 또는 `--allow-*` 플래그가 하나라도 있으면 권한 모드다. 플래그가 없으면 이전과 같이 모두 허용한다.
  플래그는 스크립트 경로 **앞**에 쓴다(경로 뒤의 인자는 스크립트의 `args()` — 10장).
- **분야와 대상** (값 없이 쓰면 그 분야 전부, `=a,b`로 목록, 같은 플래그를 여러 번 쓰면 합쳐짐):

| 플래그 | 검사하는 빌트인 | 목록 항목 |
|---|---|---|
| `--allow-read` | `read_file` `file_read_bytes` `file_exists` `is_dir` `list_dir` `file_size` `file_info` `file_each_line` `glob` `file_copy`(원본) `db_open` `tcp_send_file` | 경로 — 그 아래 전부 |
| `--allow-write` | `write_file` `file_append` `dir_create` `dir_remove` `file_remove` `file_move`(양쪽) `file_copy`(대상) `db_open`(`readonly`가 아닐 때) `temp_dir`(시스템 임시 디렉터리) | 경로 — 그 아래 전부 |
| `--allow-net` | `http_get` `http_post` `http_request` `tcp_connect` `tcp_listen` `serve_event` | `host`(모든 포트) 또는 `host:port` |
| `--allow-run` | `proc_run` | 프로그램 이름(`argv[0]`과 정확히 같아야 함) |
| `--allow-env` | `env_get` | 변수 이름 |
| `--allow-all` | 전부 | — |

- 허가하지 않은 호출은 아무 일도 하지 않고 `permission` 종류의 에러를 낸다(catch 가능, 미처리 시 종료 코드 1).
  메시지에 허용하는 플래그가 들어 있다.
- **경로 비교**: 대상과 허가 경로를 모두 실제 경로로 풀어(심볼릭 링크 해소, 존재하지 않는 대상은 가장 가까운 존재하는
  상위 디렉터리를 풀고 나머지를 붙임) 허가 경로 아래인지 본다. `data/../secret`이나 `data` 안의 링크로 빠져나갈 수 없다.
- **네트워크 비교**: 호스트 이름 문자열 그대로 비교한다(DNS를 풀지 않음 — `localhost`와 `127.0.0.1`은 다르다). URL은 스킴
  기본 포트(http 80, https 443)를 쓴다. `tcp_accept`·`tcp_read` 등은 이미 허가된 연결·리스너에만 쓸 수 있으므로 검사하지 않는다.
- **데이터베이스**: `db_open(":memory:")`은 언제나 된다. 권한 모드에서는 SQL의 `ATTACH`·`VACUUM INTO`로 다른 파일을 열 수 없다.
- **import**: 모듈 적재는 허용하되 `.bang` 파일만 불러올 수 있다(다른 파일을 import로 읽어 에러 메시지로 내용을 흘리지 못하게).
  모듈 코드도 같은 권한으로 실행된다.
- **범위**: 권한은 프로세스 전체에 한 번 설정되고 스크립트가 바꿀 수 없다. `spawn`·`parallel_map` 작업, 콜백, 메서드 문법
  등 모든 경로가 빌트인 디스패치 한 곳에서 같은 검사를 받는다.
- **언제나 허용**: `print`·`input`·`args`·`env_cwd`·`sleep`·`now_ms` 등 외부 자원을 바꾸지 않는 빌트인.

**한계 (반드시 인지)**: 이것은 bang 코드가 *빌트인으로* 하는 일을 막는 장치이지 운영체제 수준 격리가 아니다.
`--allow-run=sh`나 `--allow-run=python`처럼 범용 실행기를 허가하면 그 프로세스는 아무 제한 없이 동작한다 — 실행을 허가할
프로그램은 좁게 고른다. 완전한 격리가 필요하면 컨테이너와 함께 쓴다.

### 17.1 실행 한도 (Phase 69)

```
bang --sandbox --max-time=10s --max-memory=256m generated.bang
```

- `--max-time=10s` (`ms`·`s`·`m`·`h`, 단위가 없으면 초), `--max-memory=256m` (`k`·`m`·`g`). `run`과 `test`에서, 권한 플래그처럼
  파일 **앞**에 쓴다. 권한 모드와 상관없이 쓸 수 있다.
- 한도를 넘으면 프로그램 전체가 취소된다: `limit` 에러로 멈추고 `finally`를 실행한 뒤 종료 코드 1로 끝난다. `catch`로 잡을 수 없다.
  2초 안에 정리가 끝나지 않으면 강제로 끝낸다.
- 메모리는 bang이 할당한 양을 센다(`proc_run`으로 띄운 프로세스는 세지 않는다). 짧은 순간에 한도를 크게(1.5배, 적어도 64MB) 넘어서면
  정리를 기다리지 않고 바로 끝낸다.

---

## 18. 정규식 (Phase 21~22, Phase 70에서 다시 씀)

| 빌트인 | 결과 |
|---|---|
| `regex_match(s, pat)` | 어딘가 맞는 곳이 있으면 `true` |
| `regex_find(s, pat)` | 가장 왼쪽 매치, 없으면 `nil` |
| `regex_find_all(s, pat)` | 겹치지 않는 매치 리스트 |
| `regex_groups(s, pat)` | 가장 왼쪽 매치의 `[전체, 그룹1, ...]`, 없으면 `nil`. 참여하지 않은 그룹은 `nil` |
| `regex_groups_all(s, pat)` | 매치마다 `[전체, 그룹1, ...]` |
| `regex_replace(s, pat, r)` | `r`이 문자열이면 **글자 그대로** 바꾼다(`$1` 같은 표기 없음). 함수면 `r([전체, 그룹1, ...])`의 결과(문자열)로 바꾼다 |
| `regex_split(s, pat)` | 매치 사이의 조각들. 빈 매치에서는 나누지 않는다 |
| `regex_escape(s)` | `s`를 글자 그대로 찾는 패턴 |

**문법**: 글자, `.`(줄바꿈 제외), `[abc]` `[^a-z]`, `\d`(ASCII 숫자) `\w`(유니코드 글자·숫자·`_`) `\s`와 부정 `\D \W \S`,
`\b \B`, `^ $`(글 전체의 처음·끝) `\A \z`, `( )` `(?: )` `(?<이름> )`(이름은 읽는 사람을 위한 것 — 번호로 꺼낸다), `|`,
`* + ? {n} {n,} {n,m}`과 뒤에 `?`를 붙인 게으른 꼴, `\n \t \r \f \v \0 \xHH \uHHHH \u{H…}`,
플래그 `(?i)`(대소문자 무시) `(?m)`(`^ $`가 줄마다) `(?s)`(`.`이 줄바꿈도) — 그 자리부터 묶음 끝까지, `(?i: )`는 그 안에만.

- **언제나 선형 시간**이다: 실행 시간이 (패턴 길이 × 글 길이)에 비례하고 폭주하는 패턴이 없다. 그래서 역참조(`\1`)와
  앞뒤 살피기(`(?=…)` 등)는 지원하지 않는다 — 조용히 다르게 해석하지 않고 `value` 에러를 낸다. 모르는 이스케이프(`\q`)도 에러다.
- 갈래(`|`)는 왼쪽을 먼저 고른다(Perl·Python과 같음). 빈 매치 다음에는 한 글자 나아가서 찾는다.
- 반복 횟수는 1000까지. 패턴이 지나치게 커지면 에러다.

---

## 19. 데이터베이스 (Phase 70)

SQLite가 실행 파일 안에 들어 있다(`sqlite` cargo 기능, 기본 켜짐 — 끄고 빌드하면 `db_*`는 catch 가능한 에러).

| 빌트인 | 결과 |
|---|---|
| `db_open(path[, {readonly: bool}])` | 연결(`Db`). 파일이 없으면 만든다. `":memory:"`는 메모리에만 있는 데이터베이스 |
| `db_query(db, sql[, params])` | 행마다 `{열 이름: 값}` 맵. 행을 돌려주지 않는 문장은 `argument` 에러 |
| `db_exec(db, sql[, params])` | `{changes, last_id}`. `changes`는 문장이 직접 바꾼 행의 수(외래 키나 트리거가 함께 바꾼 것은 세지 않는다). `params`가 없으면 `;`로 나눈 여러 문장을 실행할 수 있다 |
| `db_transaction(db, f)` | `f()`를 트랜잭션 안에서 부르고 그 결과를 돌려준다 |
| `db_close(db)` | 닫는다. 그 뒤의 사용은 `io` 에러. 참조가 모두 사라지면 저절로 닫힌다 |

- **값 넣기**: `params`가 리스트면 `?`에 차례로, 맵이면 `:이름`에 넣는다. 개수가 다르거나 이름이 빠지거나 남으면 에러다.
- **값의 대응**: null·integer·real·text·blob ↔ `nil`·`int`·`float`·`str`·`bytes`. `bool`은 1·0으로 들어간다(SQLite에 참거짓이
  없다). 리스트·맵은 `argument` 에러 — `json_stringify`를 거친다.
- 같은 이름의 열이 둘이면 에러다(맵에서 하나가 조용히 사라지지 않게) — `AS`로 이름을 붙인다.
- **트랜잭션**: `f`가 에러를 내거나 취소되면 되돌리고 그 에러를 그대로 던진다. 겹쳐 쓰면 안쪽은 저장점(savepoint)이 되어 안쪽만
  되돌릴 수 있다.
- **동시성**: 연결은 채널처럼 참조다. 여러 작업이 함께 쓸 수 있고 문장은 한 번에 하나씩 실행된다. 한 작업의 트랜잭션이 끝날
  때까지 다른 작업은 기다린다(5초를 넘으면 `timeout` 에러). 그래서 트랜잭션 **안에서 시작한** 작업이 같은 연결을 쓰면 `timeout`이
  된다. 다른 프로세스가 파일을 잠그고 있을 때도 5초까지 기다린다. `timeout`·`cancel`은 도는 질의를 끊는다.
- 외래 키 검사(`foreign_keys`)는 켜져 있다(SQLite의 기본과 다르다).
- 에러 종류: SQL 문법·제약 위반은 `value`, 인자가 틀리면 `argument`, 파일 문제는 `io`, 잠금 대기는 `timeout`.

---

## 20. 해시·부호화·시간 (Phase 70)

| 빌트인 | 결과 |
|---|---|
| `hash(alg, data)` / `hmac(alg, key, data)` | `bytes`. `alg`는 `"sha256"` `"sha512"` `"sha1"` `"md5"`. `data`·`key`는 str(UTF-8)이나 bytes |
| `base64_encode(data[, "url"])` / `base64_decode(s)` | str / bytes. `"url"`은 `-_`를 쓰고 `=`를 뺀다. 풀 때는 두 글자표를 모두 받고 공백을 무시한다 |
| `url_encode(s)` / `url_decode(s)` | RFC 3986의 unreserved 글자 말고는 `%XX`. `url_decode`는 `+`를 그대로 둔다 |
| `url_encode(map)` | 쿼리 문자열. `nil`인 값은 빼고, 리스트는 같은 이름을 되풀이한다 |
| `url_parse(url)` | `{scheme, host, port, path, query, fragment}`. `port`는 없으면 http 80·https 443, `path`는 푼 것, `query`는 맵(같은 이름이 여럿이면 마지막). `/a?b=1`처럼 경로만 줘도 된다 |
| `password_hash(암호[, 반복])` / `password_verify(암호, 저장한 글)` | 암호를 저장하고 확인한다 (Phase 75). PBKDF2-HMAC-SHA256, 기본 60만 번. 결과 `pbkdf2_sha256$반복$소금$해시`에 확인에 필요한 것이 다 들어 있다(Django와 같은 형식). 일부러 느리다 — 수백 ms |
| `random_bytes(n)` / `uuid([4\|7])` | 운영체제의 암호용 난수 / UUID. 7은 만든 시각 순으로 정렬된다 |
| `format_time(ms[, fmt[, tz]])` | 기본 형식 `"%Y-%m-%d %H:%M:%S"`, 기본 시간대 UTC |
| `parse_time(s[, fmt[, tz]])` | 유닉스 시각(ms). 형식을 생략하면 ISO 8601. 글에 시차가 없으면 `tz`(기본 UTC)로 본다 |

- 형식: `%Y %m %d %H %M %S`, `%L`(밀리초), `%z`(`+09:00`), `%a %A %b %B`(영어 이름), `%j`(연중 날짜), `%u`(월=1), `%s`(초), `%%`.
  읽을 때 형식의 공백은 0개 이상의 공백과 맞는다. 없는 날짜(2월 30일)는 `value` 에러다.
- 시간대는 `"+09:00"` 꼴의 고정 시차만 받는다. 지역 이름(`Asia/Seoul`)과 서머타임은 지원하지 않는다.
- `random`·`random_int`는 빠른 난수다. 추측되면 안 되는 값은 `random_bytes`·`uuid`로 만든다.

---

## 21. HTTP 서버 (Phase 71)

```bang
fn handle(req) {
    if req.path == "/" { return "안녕하세요" }
    return {status: 404, body: {error: "없는 경로"}}
}
http_serve("127.0.0.1:8080", handle, {on_listen: addr => print("http://" + addr)})
```

`http_serve(addr, handler[, options])`는 취소되거나 종료 신호를 받을 때까지 요청을 처리한다. 포트를 `0`으로 주면 빈 포트를
고른다 — 실제 주소는 `on_listen`이 받는다.

**실행 모델**: 이벤트 루프 하나가 모든 연결을 지켜보며 요청을 끝까지 받은 뒤, 요청마다 새 작업에서 `handler`를 부른다. 처리기는
평범한 함수라 그 안에서 기다려도(`sleep`, `http_get`, DB) 다른 요청을 막지 않는다. 요청을 다 보내지 않은 연결과 놀고 있는
연결은 스레드를 차지하지 않는다. **요청마다 독립된 작업**이므로 `spawn`과 같은 격리 규칙을 따른다: 처리기가 바꾼 변수는 그
요청에만 보인다. 요청 사이의 상태는 데이터베이스·채널·파일에 둔다.

**요청** — 맵 하나:

| 키 | 값 |
|---|---|
| `method` | `"GET"` … |
| `path` | `%` 표기를 푼 경로 (`"/users/김"`) |
| `query` | 물음표 뒤를 푼 맵 (`{q: "a b"}`) |
| `headers` | 이름은 소문자. 여러 번 온 헤더는 `, `로 잇는다 |
| `body` · `body_bytes` | 본문을 `str`로 / `bytes`로 |
| `url` | 요청 줄의 주소 그대로 (`"/users/%EA%B9%80?q=a+b"`) |
| `peer` | 상대 주소 `"127.0.0.1:53122"` |

**응답** — 처리기가 돌려준 값:

| 값 | 응답 |
|---|---|
| `str` | 200 `text/plain; charset=utf-8` |
| `bytes` | 200 `application/octet-stream` |
| `list` | 200 JSON |
| `nil` | 204 |
| `map` | `{status, headers, body}` 또는 `{status, headers, file}` (모두 생략 가능) |

- 맵은 **언제나** 응답의 명세다. JSON으로 보낼 맵은 `{body: 맵}`에 넣는다. 다른 키가 있으면 `argument` 에러 — 데이터 맵의
  `status` 같은 필드가 우연히 응답으로 읽히는 일이 없다. `body`는 `str`·`bytes`·`list`·`map`·함수·`nil`, 수나 bool은 에러다.
- `headers`의 값이 리스트면 헤더를 여러 줄로 보낸다(`"Set-Cookie": [a, b]`). 줄바꿈이 든 헤더는 에러다. `Content-Length`·
  `Transfer-Encoding`·`Connection`은 서버가 정한다(`Connection: close`만 뜻대로 된다).
- `file: 경로`는 파일을 메모리에 올리지 않고 보낸다. 종류는 확장자로 정하고, `ETag`/`If-None-Match`(304)와 한 구간 `Range`(206)를
  처리한다. 경로를 검사하는 것은 처리기의 몫이다(`std/http`의 `files`가 해 준다).
- `body`가 함수면 `fn(out)`으로 부른다. `send(out, 조각)`이 바로 상대에게 간다(chunked) — 큰 응답과 SSE. `out`은 보내기만 할 수 있는
  채널이고, 상대가 끊으면 `send`가 에러가 되어 함수가 끝난다. 중간에 실패하면 끝 표시 없이 연결을 끊어 상대가 알게 한다.
- `HEAD`는 처리기가 GET처럼 답해도 본문을 보내지 않는다.
- 처리기의 에러는 500이 되고, 자세한 내용은 **상대에게 알리지 않고** stderr에 위치와 함께 쓴다.

**옵션**

| 키 | 기본값 | 뜻 |
|---|---|---|
| `on_listen` | | 요청을 받기 시작할 때 부르는 `fn(주소)` |
| `max_body` | 10485760 | 본문 상한(바이트). 넘으면 413 |
| `concurrency` | 256 | 동시에 처리할 요청 수. 넘으면 줄을 선다 |
| `timeout_ms` | 0 (없음) | 처리기 하나의 시한. 넘으면 처리기를 취소하고 503 |
| `read_timeout_ms` | 30000 | 요청 하나를 다 받을 때까지의 시한. 넘으면 408 |
| `idle_timeout_ms` | 60000 | 다음 요청을 기다리는 시한 |
| `grace_ms` | 10000 | 멈출 때 처리 중인 요청을 기다리는 시간 |

**멈춤**: 취소(`cancel`·`timeout`·종료 신호)되면 새 연결을 받지 않고, 처리 중인 요청이 끝나기를 `grace_ms`까지 기다린 뒤 남은 것을
취소하고 돌아온다(`cancelled` 에러).

**안전**: 헤더 64KB 상한, `Content-Length`와 `Transfer-Encoding`이 함께 오거나 서로 다른 `Content-Length`가 오는 등 본문의 경계가
모호한 요청은 400으로 거절한다(request smuggling 방지).

**한계**: HTTP/1.1만 한다. TLS·HTTP/2·압축은 앞에 두는 리버스 프록시(nginx, Caddy 등)에 맡긴다. WebSocket은 없다 — 서버에서
보내는 흐름은 SSE로 한다. 요청 본문은 처리기를 부르기 전에 모두 메모리에 받는다.

`serve_event`(6.4-3)는 요청·응답을 문자열로 직접 다루는 이전 방식이고 그대로 남아 있다. 새 코드는 `http_serve`를 쓴다.

## 22. 표준 모듈 `std/*` (Phase 71)

실행 파일에 들어 있는 bang 모듈이다. 설치나 네트워크 없이, 권한 모드에서도 쓸 수 있다. 소스는 `src/std/*.bang`.
`import("std/이름")`으로 쓰고, `std/`로 시작하는 이름은 이 모듈들의 것이다(없는 이름은 `import` 에러).

### 22.1 `std/http`

| 이름 | 뜻 |
|---|---|
| `router({"GET /users/{id}": fn(req), …})` | 라우트 맵 → 처리기. `{이름}`은 한 칸, 끝의 `{이름...}`은 나머지 전부 → `req.params`. 글자가 정해진 쪽이 먼저 맞는다. 404·405(`Allow`)·`HEAD`·`OPTIONS`를 처리한다 |
| `prefix(경로, 라우트맵)` | 라우트마다 앞에 붙인 맵: `router({...prefix("/api", api), ...pages})` |
| `json(값[, status])` `html(글[, status])` `redirect(url[, status])` | 응답 만들기 |
| `sse(fn(보내기))` | Server-Sent Events: `보내기(데이터[, 이벤트 이름])` |
| `error(status[, message])` | `throw http.error(404, "없음")` → `{"error": "없음"}` 404 (`router` 안에서) |
| `body(req[, 타입])` | JSON 본문을 읽고 타입을 확인한다. 잘못되면 400 |
| `query(req, 타입)` | 쿼리를 타입에 맞게 읽는다: `"2"` → `int`, 되풀이된 이름 → `list[T]`. 타입에 없는 이름은 버리고, 맞지 않으면 400 (Phase 75) |
| `form(req[, 타입])` | HTML 폼의 본문(urlencoded·`multipart/form-data`). 올린 파일은 `{name, type, data: bytes}`. 타입을 주면 `query`와 같은 규칙 — 오지 않은 체크박스(`bool`)는 `false`, 여러 개 고르기는 `[]`, 빈칸은 `T?`면 `nil` (Phase 75) |
| `sign(값, 비밀[, max_age])` `unsign(글, 비밀)` | 값을 서명한 글로 바꾸고 되찾는다(로그인 쿠키·메일 속 링크). 고쳤거나 기한이 지났으면 `nil`. 내용은 감춰지지 않는다 (Phase 75) |
| `cookies(req)` `cookie(이름, 값[, max_age, …])` | 쿠키 읽기 / `Set-Cookie` 값 (기본 `HttpOnly; Secure; SameSite=Lax`) |
| `files(디렉터리)` | 파일을 보내는 처리기. `..`와 숨은 파일은 404 |
| `assets(이름 => asset("폴더/" + 이름))` | 프로그램에 딸린 파일을 보내는 처리기 — `bang build`로 만든 실행 파일 안에서도 돈다(25장) |
| `escape(값)` | HTML에 넣을 글을 안전하게 |
| `logged(처리기)` `cors(처리기[, origin])` `with_headers(응답, 헤더)` | 감싸는 함수(미들웨어)는 처리기를 받아 처리기를 돌려주는 함수일 뿐이다 |
| `with_server(처리기, fn(base))` | 빈 포트에 띄워 시험하고 멈춘다 |
| `retry(fn[, 횟수, 간격ms])` | 네트워크 에러·429·5xx면 간격을 늘려 다시 한다 (`retry-after`를 따른다) |

라우트 이름에서 메서드를 빼면(`"/mcp"`) 모든 메서드를 받는다(Phase 72).

### 22.2 `std/cli`

`cli.run(f)`는 함수 하나를, `cli.run({이름: f, …})`는 하위 명령들을 명령줄 도구로 만든다. 이름·타입·기본값·설명은 `fn_info`에서 읽는다.
기본값이 없는 매개변수는 자리로, 있는 것은 `--이름 값`으로 받는다(`bool`은 `--이름`/`--no-이름`, 리스트는 되풀이). 돌려준 값이 `nil`이
아니면 출력한다(맵·리스트는 JSON). `--help`를 만들어 주고, 잘못 부르면 까닭과 사용법을 stderr에 쓰고 종료 코드 2로 끝난다.
사용자에게 알릴 실패는 `cli.fail("메시지"[, 종료 코드])` — 호출 경로 없이 메시지만 보이고 끝난다(기본 1, Phase 75).

### 22.3 `std/log`

`log.debug·info·warn·error(메시지[, 항목맵])`이 stderr에 한 줄씩 쓴다. `log.with(항목맵)`은 그 항목이 늘 붙는 기록기.
환경 변수 `LOG_LEVEL`(debug·info·warn·error·off, 기본 info)과 `LOG_FORMAT`(text·json)을 따른다.

## 23. 종료 신호 (Phase 71)

`bang run`은 Ctrl-C(SIGINT)와 SIGTERM을 받으면 프로그램을 **취소**한다(6장의 취소와 같다): 기다리던 일이 깨어나고, `finally`가
실행되고, 서버는 처리 중인 요청을 마친 뒤 멈춘다. 종료 코드는 128 + 신호 번호(130, 143). 신호를 한 번 더 받으면 바로 끝난다.
`input()`도 기다리는 중에 취소할 수 있다(Unix).

## 24. AI: 모델과 도구 (Phase 72)

세 모듈이 하나의 생각을 나눠 맡는다: **함수 하나가 명령줄 도구이자 AI의 도구다.** 이름·위 주석·매개변수 타입에서 설명과 입력
스키마가 나오고(`fn_info`), 부를 때 같은 타입으로 입력을 검사한다. 모델이 틀린 값을 주면 함수는 실행되지 않고 모델이 에러를 읽는다.

### 24.1 `std/claude` — Claude API

```bang
let claude = import("std/claude")

type Answer = {city: str, reason: str}

// 도시의 현재 기온(섭씨)
fn temperature(city: str) { return http_get(f"https://weather.example/{url_encode(city)}").body }

let a = claude.ask("서울과 부산 중 어디가 더 추워?", {tools: [temperature], output: Answer})
print(a.city)
```

| 이름 | 뜻 |
|---|---|
| `ask(질문[, 옵션])` | 답의 글. `output`을 주면 그 타입으로 검사한 값. 질문은 글 또는 글과 `file(...)`의 리스트 |
| `run(messages, …)` | 대화 전체를 다룬다 → `{text, value, messages, usage, stop_reason, model}`. 옵션은 이름 있는 인자 |
| `chat([옵션])` | 이어지는 대화: `c.ask(...)`, `c.messages()`, `c.usage()` |
| `file(경로)` | 질문에 넣을 그림(png·jpg·gif·webp)·PDF·글 파일 |
| `send(요청 본문, …)` | 요청 하나를 그대로 보내고 메시지 맵을 받는다 (위의 것들이 쓰는 바닥) |

| 옵션 | 기본값 | 뜻 |
|---|---|---|
| `system` | | 시스템 프롬프트 |
| `model` | `"claude-opus-5-6"` | |
| `effort` | 기본 모델은 `"medium"` | `low`·`medium`·`high`·`xhigh`·`max` |
| `output` | | 답의 타입. API가 그 모양을 강제하고, 받은 값을 `validate`로 다시 검사한다 |
| `tools` | `[]` | 함수, `{name, description, schema, call}` 맵, MCP 클라이언트의 `tools()`, 서버 도구(`{type: "web_search_…", name: …}`) |
| `approve` | | `fn(이름, 입력) → bool`. `false`면 부르지 않고 모델에 거절을 알린다 |
| `parallel_tools` | `false` | 함께 온 도구 호출을 `parallel_map`으로. 도구가 바깥 변수를 바꾸지 않을 때만 켠다(작업 격리) |
| `on_text` | | 글을 생성되는 대로 조각조각 받는 `fn(글)` |
| `max_turns` · `max_tokens` | 50 · 64000 | 도구를 되풀이하는 횟수 · 답 하나의 길이 |
| `timeout_ms` · `retries` | 120000 · 2 | 이만큼 아무것도 오지 않으면 끊긴 것 · 붐빔(408·409·429·5xx)과 연결 끊김을 다시 보내는 횟수 |
| `cache` | 도구가 있거나 대화가 이어지면 켬 | 앞부분 캐시 |
| `body` `betas` `headers` | | 그 밖의 요청 항목(값이 `nil`이면 그 항목을 뺀다)·베타·헤더 |
| `api_key` `base_url` | 환경 변수 | `ANTHROPIC_API_KEY`(없으면 `ANTHROPIC_AUTH_TOKEN`), `ANTHROPIC_BASE_URL` |

- `output`에는 자기 자신을 품은 타입과 `map`을 쓸 수 없다(API가 받지 않는다) — 필드를 적은 타입이나 `list[{key: str, value: T}]`로 바꾼다.
- 도구가 던진 에러는 프로그램을 끝내지 않고 모델에 글로 전해진다. 도구는 `tool.image(bytes, "image/png")`로 그림도 돌려줄 수 있다.
- 에러(모두 `catch` 가능): `api`(`status`·`type`·`code`·`request_id`), `refusal`(모델이 거절 — `category`), `truncated`(답이 잘림 — `text`),
  `limit`(`max_turns`를 넘음 — `messages`), `type`(답이 `output`에 맞지 않음), `io`·`timeout`.
- 기본 모델은 거절했을 때 같은 요청 안에서 다른 모델이 이어받게 하는 `fallbacks`를 켜서 보낸다. 끄려면 `body: {fallbacks: nil}`.
  `claude-opus-5-6`은 30일 데이터 보존이 필요하다 — 보존하지 않기로 계약한 조직은 `claude-opus-5-5`를 쓴다.
- 권한 모드에서는 `--allow-net=api.anthropic.com --allow-env=ANTHROPIC_API_KEY`가 필요하다.

### 24.2 `std/mcp` — Model Context Protocol

`bang mcp 파일.bang`은 그 파일에서 **설명 주석이 있는 함수**를 모두 도구로 내놓는 서버가 된다(`_`로 시작하는 이름은 빼고). 주석이 없는
함수는 내부 함수로 본다. 기본은 stdio, `--http 주소`는 HTTP. 권한·한도 플래그를 그대로 받으므로 도구가 할 수 있는 일을 실행하는 쪽이 정한다.

| 이름 | 뜻 |
|---|---|
| `serve(도구들[, {name, version, instructions}])` | stdio 서버. 호출마다 새 작업에서 돈다 — 느린 도구가 다른 호출을 막지 않고, 호출끼리 변수를 공유하지 않는다. 취소 알림을 받으면 그 작업을 취소한다 |
| `handler(도구들[, 옵션, origins = […]])` | `http_serve`·라우터에 붙이는 처리기. 브라우저 요청은 이 컴퓨터의 페이지이거나 `origins`에 있을 때만 받는다. 인증은 감싸는 함수로 |
| `with_client(대상, fn(c)[, headers=, env=, cwd=, timeout_ms=])` | 대상은 실행할 명령(리스트) 또는 URL. `c.tools()`, `c.call(이름, 입력)`, `c.info`, `c.instructions`. 끝나면 서버를 정리한다 |

- 요청마다 판을 적어 보내는 방식(2026-07-28)과 `initialize`로 시작하는 이전 방식(2024-11-05 ~ 2025-11-25)을 서버·클라이언트 모두 안다.
- 도구의 `print`는 stderr로 간다 — stdout은 프로토콜이 쓴다. 반환 타입이 레코드면 `outputSchema`와 `structuredContent`도 보낸다.
- 도구가 실패하면 `call`은 `{kind: "tool"}`, 프로토콜 에러는 `{kind: "mcp", code}`를 던진다.
- 도구만 다룬다. 리소스·프롬프트·서버가 되묻는 요청(sampling 등)은 없다.

### 24.3 `std/tool`

`of(f)`는 함수를 `{name, description, schema, returns, call}` 맵으로, `of_module(m)`은 모듈의 설명 주석 있는 함수들을 도구 목록으로
만든다. 다른 회사의 모델에 도구를 넘길 때도 이 맵에서 만들면 된다. `run(도구, 입력)`은 실패도 값으로 준다(`{ok, value}`/`{ok, error}`).

### 24.4 `capture`와 `is_main`

- `capture(f)` → `{value, output}`: `f`를 부르는 동안(시작한 작업까지) `print`한 것을 화면 대신 글로 모은다. `f`가 실패하면 모은 것을
  원래 가던 곳으로 내보내고 에러를 던진다.
- `is_main()`: 이 파일이 직접 실행됐으면 `true`, `import`됐으면 `false`. 한 파일을 명령줄 도구이자 모듈로 쓸 때 쓴다:
  `if is_main() { cli.run(...) }`.

## 25. 단독 실행 파일 (Phase 73)

`bang build [권한·한도] [-o 출력] [--include 경로]… [--runtime bang실행파일] [파일]`은 프로그램을 **bang이 없는 컴퓨터에서도 도는 파일
하나**로 만든다. 파일을 적지 않으면 `main.bang`, 이름을 정하지 않으면 `[package]`의 `name`(없으면 파일 이름)이다.

- 만드는 방법: bang 실행 파일의 사본 끝에 소스와 딸린 파일을 붙인다. 컴파일러가 필요 없고, 실행 엔진이 같으므로 의미가 `bang run`과 같다.
  (`bang compile`은 다르다 — 언어의 일부만 C로 옮기는 실험적 기능이다.)
- `import("글자")`로 적힌 모듈을 모두 따라가 넣는다. 만들 때 전부 검사하므로 없는 모듈·타입 오류는 만들 때 드러난다. 이름을 실행 중에 정하는
  import는 경고하고, 쓰일 파일은 `--include`로 넣는다.
- 권한·한도 플래그(`--allow-net=…`, `--sandbox`, `--max-memory=…`)는 실행 파일에 새겨진다. 쓰는 사람이 준 인자는 모두 프로그램의
  것(`args()`)이라 바꿀 수 없다 — 단, 파일 자체를 고칠 수 있는 사람을 막는 장치는 아니다.
- 만든 컴퓨터의 폴더 이름은 들어가지 않는다. 에러의 파일 이름은 프로젝트 폴더 기준이다. **소스는 그대로 들어가므로 비밀을 적어 두면 안 된다.**
- `--runtime`에 다른 운영체제용 bang(같은 버전)을 주면 그 운영체제의 실행 파일이 나온다.
- 한계: 크기는 bang 자신의 크기 + 소스다. macOS에서는 실행 파일에 내용을 붙이면 서명이 맞지 않게 되므로 받는 쪽에 따라 다시 서명해야 할 수
  있다(`codesign`) — 서명·공증 과정은 확인하지 못했다.

### 25.1 `asset(경로)` — 딸린 파일

`asset(경로)`는 프로그램에 딸린 파일을 `bytes`로 읽는다. 경로는 **부른 파일이 있는 폴더** 기준의 상대 경로다(절대 경로는 `argument` 에러).
`bang run`에서는 디스크에서, 단독 실행 파일에서는 그 안에서 읽는다.

- `asset("a.txt")`는 그 파일을, `asset("public/" + 이름)`·`asset(f"public/{이름}")`은 그 폴더 전체를 `bang build`가 넣는다. 그 밖의 모양은
  경고하고 `--include`를 기다린다.
- 글자로 적은 파일이 없으면 `bang build`가 에러를 낸다. 실행 중에 없으면 `io` 에러.
- 권한 모드에서 디스크의 파일을 읽을 때는 `--allow-read`가 필요하고, 실행 파일 안의 것은 필요 없다.
- 웹 앱을 파일 하나로: `"GET /{path...}": http.assets(name => asset("public/" + name))` (종류는 확장자로, `ETag`로 다시 받기를 줄인다).
