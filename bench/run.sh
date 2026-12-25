#!/usr/bin/env bash
# 정직한 벤치마크 재현 — bang vs CPython (한 코어), bang 순차 vs 병렬 (코어 전체).
# 사용: bash bench/run.sh [비교할 다른 bang 바이너리]
set -e
cd "$(dirname "$0")/.."

BANG=./target/release/bang
[ -x "$BANG" ] || cargo build --release
OLD=${1:-}
TIMEFORMAT=%R

# 세 번 재서 가장 빠른 값 (초)
best() {
    local min=999 t
    for _ in 1 2 3; do
        t=$( { time "$@" >/dev/null 2>&1; } 2>&1 )
        min=$(printf '%s\n%s\n' "$min" "$t" | sort -n | head -1)
    done
    echo "$min"
}

echo "== 측정 환경: $(uname -sm), $(getconf _NPROCESSORS_ONLN 2>/dev/null || echo '?')코어, $(python3 --version 2>/dev/null || echo 'python3 없음'), $($BANG --version) =="
echo
echo "== 1) 한 코어: bang vs CPython =="
printf '%-10s %8s %8s %s\n' "" bang CPython "${OLD:+비교}"
for b in fib loop sieve words records callbacks; do
    py=-
    command -v python3 >/dev/null 2>&1 && py=$(best python3 "bench/micro/$b.py")
    printf '%-10s %8s %8s %s\n' "$b" "$(best $BANG "bench/micro/$b.bang")" "$py" "${OLD:+$(best "$OLD" "bench/micro/$b.bang")}"
done
echo
echo "== 2) 코어 전체: 같은 일을 spawn으로 =="
for b in fib loop; do
    printf '%-10s 순차 %6s  병렬 %6s\n' "$b x8" "$(best $BANG "bench/${b}_seq.bang")" "$(best $BANG "bench/${b}_par.bang")"
done
