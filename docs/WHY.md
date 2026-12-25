# 왜 bang인가 — Python 동시성에 지친 사람에게

Python으로 CPU 바운드 작업이나 동시 I/O를 해 본 적 있다면, 셋 중 하나는 겪었을 것이다:
`threading`은 GIL 때문에 안 빨라지고, `multiprocessing`은 pickle 지옥이며,
`asyncio`는 함수를 async로 물들인다. bang은 이 셋을 **하나의 방법**으로 없앤다 — `spawn`.

> 정직하게: **한 코어**에서 bang은 CPython과 비슷하다([벤치마크](../bench/README.md)) — 속도 때문에 갈아탈 이유는 없다.
> bang이 이기는 건 한 코어가 아니라 **머신 전체**, 그리고 **코드의 단순함**이다.

---

## 고통 1 — threading: 8스레드를 띄워도 1코어

```python
# Python — GIL이 CPU 바운드 병렬을 막는다
import threading
results = [0] * 8
def work(i): results[i] = sum(x % 7 for x in range(5_000_000))
ts = [threading.Thread(target=work, args=(i,)) for i in range(8)]
for t in ts: t.start()
for t in ts: t.join()          # 8스레드가 GIL 때문에 사실상 순차
```

<!-- check -->
```bang
// bang — 정말로 병렬 (GIL 없음)
let results = parallel_map(range(8), _ => range(5_000_000).map(x => x % 7).sum())
```

Python 스레드는 공유 메모리(`results`)에 직접 쓴다 — 여기선 인덱스가 겹치지 않아
운 좋게 안전하지만, 조금만 복잡해지면 락이 필요하다. bang은 `results`가 값으로
반환되므로 공유 자체가 없다 — **데이터 레이스가 불가능**하다.

## 고통 2 — multiprocessing: pickle 지옥과 보일러플레이트

```python
# Python — 진짜 병렬을 하려면 별도 프로세스 + 직렬화
from multiprocessing import Pool
def work(n): return sum(x % 7 for x in range(n))
if __name__ == "__main__":           # 이 가드가 없으면 Windows에서 폭발
    with Pool(8) as p:
        results = p.map(work, [5_000_000] * 8)
    # 주고받는 모든 값이 pickle 가능해야 함(람다·소켓·열린 파일 불가)
```

<!-- check -->
```bang
// bang — 별도 프로세스도, 직렬화도, __main__ 가드도 없음
fn work(n) { return range(n).map(x => x % 7).sum() }
let results = parallel_map(range(8).map(_ => 5_000_000), work)
```

`multiprocessing`은 함수와 인자를 pickle로 직렬화해 다른 프로세스로 보낸다 —
람다를 못 쓰고, 클로저를 못 넘기고, `if __name__ == "__main__"` 가드를 잊으면
Windows에서 무한 프로세스 폭탄이 된다. bang의 `spawn`은 그냥 작업일 뿐이다.

## 고통 3 — asyncio: 함수 색칠(function coloring)

```python
# Python — 동시 I/O 는 함수를 async 로 물들인다
import asyncio, aiohttp                        # pip install aiohttp

async def fetch(session, url):                 # async 색칠 1
    async with session.get(url) as r:
        return r.status

async def main():                              # async 색칠 2 (fetch 를 부르니 전염)
    async with aiohttp.ClientSession() as s:
        return await asyncio.gather(*[fetch(s, u) for u in urls])

codes = asyncio.run(main())                    # 동기/비동기 경계 의식
```

<!-- check -->
```bang
// bang — 색칠 없음. 그냥 함수다.
let urls = ["https://example.com/a", "https://example.com/b"]
let codes = parallel_map(urls, u => http_get(u).status)
```

이것이 bang의 핵심이다. Python에서 `await`를 한 번 쓰면 그 함수는 `async`가 되고,
그걸 부르는 함수도 `async`가 되어야 하고... 결국 프로그램이 두 세계(sync/async)로
쪼개진다. 라이브러리도 `requests`(sync)와 `aiohttp`(async)로 나뉜다. bang에는
색이 하나뿐이다 — 모든 함수가 그냥 함수고, `spawn`/`parallel_map`으로 병렬이 된다.

## 고통 4 — 실패했을 때

동시 코드의 버그는 대개 잘 될 때가 아니라 **하나가 실패했을 때** 드러난다.

- `threading`: 스레드 안의 예외는 화면에 찍히고 만다. 만들던 쪽이 죽으면 큐를 기다리던 쪽은 영원히 기다린다.
- `asyncio`: `gather`는 하나가 실패해도 나머지를 계속 돌린다. `TaskGroup`(3.11)에서야 고쳐졌고, 결과를 안 받은 `create_task`의
  예외는 로그 한 줄로만 남는다.
- `multiprocessing`: 자식이 강제로 죽으면 `Pool.map`은 돌아오지 않을 수 있다.

```bang
fn produce(ch) {
    send(ch, 1)
    throw "디스크가 가득 참"             // 채널을 닫지 못하고 죽는다
}

fn total() {
    let ch = channel()
    spawn produce(ch)
    let sum = 0
    for v in ch { sum += v }             // 기다리던 여기로 에러가 온다
    return sum
}

try { total() } catch e { print("실패:", e) }
```

출력:

```text
실패: 디스크가 가득 참
```

작업은 시작한 함수보다 오래 살지 않고, 하나가 실패하면 형제는 취소되고, 모두가 서로를 기다리면 멈추는 대신 에러가 난다.
`timeout(5000, f)`는 `f` 안의 계산·소켓·자식 작업까지 끊는다.

## 요약

| | Python threading | Python multiprocessing | Python asyncio | **bang** |
|---|---|---|---|---|
| CPU 병렬 | ❌ GIL | ✅ (무거움) | ❌ | ✅ `spawn` |
| I/O 동시성 | 스레드 | 프로세스 | ✅ (색칠) | ✅ `spawn` |
| 함수 색칠 | 없음 | 없음 | **있음** | **없음** |
| 데이터 레이스 | 가능(락 필요) | 프로세스 격리 | N/A | **불가능**(값 의미론) |
| 직렬화 제약 | 없음 | **pickle** | 없음 | 없음 |
| 자식의 실패 | 잊힘 | 전달됨 | `TaskGroup`을 쓰면 전달됨 | 언제나 전달됨 |
| 추가 설치 | — | — | aiohttp 등 | — |

**bang이 당신의 언어인 경우**: 8코어를 다 쓰고 싶은데 GIL·색칠·pickle이 지겨울 때,
스크립트~중간 규모 서비스에서 동시성 코드를 순차 코드만큼 쉽게 쓰고 싶을 때.

**bang이 당신의 언어가 아닌 경우**: 순차 실행 속도가 전부일 때(CPython과 비슷할 뿐이고, 네이티브 확장도 JIT도 없다),
거대한 기존 생태계(numpy/pandas 등)가 필요할 때, 대규모 프로덕션 팀의 안정성이 우선일 때.

→ 더 배우기: [튜토리얼](TUTORIAL.md) · [철학](PHILOSOPHY.md) · [벤치마크](../bench/README.md)
