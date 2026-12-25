# bench — 정직한 벤치마크

> 이 페이지는 bang이 **지는 것부터** 말한다. 신생 언어가 축적할 수 있는 유일한
> 신뢰 자산은 정직이기 때문이다. bang은 "빠른 언어"가 아니라 "색칠·락 없이
> 병렬을 쉽게 쓰는 언어"다.

측정 환경: Linux x86-64 컨테이너(Intel Xeon, 4 vCPU), CPython 3.13.18, bang v0.52.0 release 빌드, 3회 중 최솟값.
자기 머신에서 재현: `bash bench/run.sh`. JIT가 없는 인터프리터끼리의 비교다.

## 1. 한 코어 정면 대결 — 비긴다

| 프로그램 (`bench/micro/`) | bang | CPython | v0.51.0 | 무엇을 재나 |
|------|----:|----:|----:|------|
| `words` | **0.108s** | 0.069s | 0.23s | 문자열 만들기 + 맵 조회·갱신 40만 회 — **bang이 1.6배 느림** |
| `callbacks` | **0.167s** | 0.101s | 0.33s | `map`·`filter`·`reduce` 콜백 233만 회 — **1.7배 느림** |
| `records` | **0.077s** | 0.048s | 0.23s | 맵(레코드) 20만 개 만들고 훑기 — **1.6배 느림** |
| `sieve` | 0.105s | 0.102s | 0.94s | 리스트 100만 칸 채우고 고치기 — 비김 |
| `fib` | 0.063s | 0.080s | 0.50s | 함수 호출 135만 회 — bang이 1.3배 빠름 |
| `loop` | 0.163s | 0.264s | 1.04s | 정수 산술 반복 500만 회 — bang이 1.6배 빠름 |

요약: 함수 호출과 산술은 CPython보다 조금 빠르고, 문자열·맵·콜백은 조금 느리다. **순차 성능이 전부라면
bang을 고를 이유는 없다** — NumPy 같은 네이티브 확장도, JIT도 없다. bigint 자동 승격도 없다(오버플로는 정직한 에러).

v0.51.0까지는 3~4배 느렸다. Phase 67에서 실행 엔진을 스택 기계에서 레지스터 기계로 다시 쓰면서 따라잡았다.

## 2. 코어 전체 — bang이 이긴다

같은 일을 8개 작업으로 `spawn`. 코드 변경은 `fib(32)`를 `spawn fib(32)`로 바꾼 것뿐 — `await`·스레드 API·락 없이.

| 실행 | 벽시계 | 코어 |
|------|------:|----:|
| CPython `fib(32)×8` (`fib.py`) | 1.45s | 1 (`threading`을 써도 GIL 때문에 그대로) |
| bang 순차 (`fib_seq`) | 1.29s | 1 |
| **bang 병렬 (`fib_par`)** | **0.35s** | 4 |
| bang 순차 (`loop_seq`) | 3.8s | 1 |
| **bang 병렬 (`loop_par`)** | **0.98s** | 4 |

- 4코어에서 자기 순차 대비 3.7~3.9배 — 코어 수만큼 스케일한다.
- 기본 CPython의 `threading`은 **GIL** 때문에 CPU 작업을 병렬화하지 못한다. 진짜 병렬을 하려면 `multiprocessing`
  (별도 프로세스 + pickle 직렬화 + 보일러플레이트)이나 GIL 없는 별도 빌드(free-threaded)가 필요하고, 후자에서는
  공유 가변 객체의 경쟁을 직접 막아야 한다. bang은 값 의미론 덕에 작업 사이에 경쟁할 공유 값이 없다.

**요점**: bang의 성능 단위는 한 코어가 아니라 **머신 전체**다.

## 3. 코드 대 코드 — I/O 팬아웃

`bench/fanout.py`(Python aiohttp)와 `examples/fanout.bang`을 비교하라. 실행 속도가
아니라 **형태**가 요점이다:

- Python: `pip install aiohttp` + `async def` + `async with` + `await` + `gather`
  + `asyncio.run` — 그리고 이 함수를 부르는 모든 함수가 `async`로 물든다(함수 색칠).
- bang: `let pages = parallel_map(urls, fn(u) { return http_get(u) })` — 4줄, 색칠 없음.

수치는 머신·부하에 따라 다르다. 중요한 것은 절대값이 아니라 **관계**다.
