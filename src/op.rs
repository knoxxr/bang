//! 명령 집합 (Phase 67) — 레지스터 기계.
//!
//! 함수 하나는 레지스터 창 하나를 쓴다. 지역 변수가 앞쪽 레지스터를, 임시 값이 그 위를 차지한다.
//! 피연산자 `a`·`b`·`obj`·`src`는 레지스터 번호, `k`는 상수 풀 번호, `off`는 "다음 명령" 기준 상대 이동이다.
//! 호출은 `base`에 호출 대상, 그 뒤에 인자를 두며, 인자 레지스터가 그대로 피호출 함수의 창 앞부분이 된다.
//!
//! 명령은 컴파일러만 만든다 (파일에서 읽지 않는다). VM은 이 불변식을 믿고 레지스터 범위를 다시 검사하지 않는다:
//! - 모든 레지스터 번호 < CompiledFn::nregs
//! - 모든 k < consts.len(), 모든 이동은 코드 안에 떨어진다
//! - 코드의 마지막 명령은 Return 계열이다

/// 변수 위치 종류 (SetPath·AddVar·PushVar)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarKind {
    /// 레지스터에 값이 바로 있음
    Reg,
    /// 레지스터에 셀이 있음 (클로저가 붙잡은 지역 변수)
    Cell,
    /// 이 클로저가 붙잡은 바깥 변수
    Up,
    /// 모듈 전역
    Global,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arith {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// 경로 대입의 마지막 단계에서 할 일
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathOp {
    Set,
    /// `p op= v`
    Update(Arith),
    /// `p = push(p, v)` 를 제자리에서
    Push,
}

#[derive(Clone, Copy, Debug)]
pub enum Op {
    // ── 값 싣기·옮기기 ──
    LoadK {
        dst: u16,
        k: u32,
    },
    LoadInt {
        dst: u16,
        v: i32,
    },
    LoadBool {
        dst: u16,
        v: bool,
    },
    LoadNil {
        dst: u16,
    },
    /// "아직 정의되지 않음" 표시 (읽으면 에러)
    LoadUndef {
        dst: u16,
    },
    /// 복제 (컨테이너는 Arc 공유)
    Move {
        dst: u16,
        src: u16,
    },
    /// 옮기기: src는 nil이 된다 (마지막 사용)
    Take {
        dst: u16,
        src: u16,
    },
    /// 값을 버린다 (문장 식의 결과 — 소켓 같은 자원을 바로 놓는다)
    Release {
        r: u16,
    },

    // ── 변수 ──
    GetGlobal {
        dst: u16,
        slot: u32,
    },
    /// src를 옮겨 담는다
    SetGlobal {
        src: u16,
        slot: u32,
    },
    GetUp {
        dst: u16,
        i: u16,
    },
    SetUp {
        src: u16,
        i: u16,
    },
    /// R[r] = R[src]의 값을 옮겨 담은 새 셀 (선언마다 새 셀 → 반복마다 새 변수)
    NewCell {
        r: u16,
        src: u16,
    },
    GetCell {
        dst: u16,
        r: u16,
    },
    SetCell {
        src: u16,
        r: u16,
    },

    // ── 산술 ──
    Add {
        dst: u16,
        a: u16,
        b: u16,
    },
    Sub {
        dst: u16,
        a: u16,
        b: u16,
    },
    Mul {
        dst: u16,
        a: u16,
        b: u16,
    },
    Div {
        dst: u16,
        a: u16,
        b: u16,
    },
    Mod {
        dst: u16,
        a: u16,
        b: u16,
    },
    AddK {
        dst: u16,
        a: u16,
        k: u16,
    },
    SubK {
        dst: u16,
        a: u16,
        k: u16,
    },
    MulK {
        dst: u16,
        a: u16,
        k: u16,
    },
    DivK {
        dst: u16,
        a: u16,
        k: u16,
    },
    ModK {
        dst: u16,
        a: u16,
        k: u16,
    },
    Neg {
        dst: u16,
        a: u16,
    },
    Not {
        dst: u16,
        a: u16,
    },

    // ── 비교 (값으로) ──
    Compare {
        dst: u16,
        a: u16,
        b: u16,
        cmp: Cmp,
    },
    CompareK {
        dst: u16,
        a: u16,
        k: u16,
        cmp: Cmp,
    },
    /// `a in b` / `a not in b`
    In {
        dst: u16,
        a: u16,
        b: u16,
        neg: bool,
    },

    // ── 이동 ──
    Jump {
        off: i32,
    },
    /// 반복 되돌아가기: 취소 요청을 확인한다
    Loop {
        off: i32,
    },
    JumpF {
        a: u16,
        off: i32,
    },
    JumpT {
        a: u16,
        off: i32,
    },
    /// `and`: 거짓이면 R[a]를 (해소된) 결과로 두고 이동
    AndJump {
        a: u16,
        off: i32,
    },
    /// `or`: 참이면 R[a]를 결과로 두고 이동
    OrJump {
        a: u16,
        off: i32,
    },
    /// nil이면 이동 (`?.`)
    JumpNil {
        a: u16,
        off: i32,
    },
    /// nil이 아니면 이동 (`??`)
    JumpSome {
        a: u16,
        off: i32,
    },
    // 비교 + 이동 (비교 결과가 want와 같으면 이동)
    JumpLt {
        a: u16,
        b: u16,
        off: i32,
        want: bool,
    },
    JumpLe {
        a: u16,
        b: u16,
        off: i32,
        want: bool,
    },
    JumpGt {
        a: u16,
        b: u16,
        off: i32,
        want: bool,
    },
    JumpGe {
        a: u16,
        b: u16,
        off: i32,
        want: bool,
    },
    JumpEq {
        a: u16,
        b: u16,
        off: i32,
        want: bool,
    },
    JumpLtK {
        a: u16,
        k: u16,
        off: i32,
        want: bool,
    },
    JumpLeK {
        a: u16,
        k: u16,
        off: i32,
        want: bool,
    },
    JumpGtK {
        a: u16,
        k: u16,
        off: i32,
        want: bool,
    },
    JumpGeK {
        a: u16,
        k: u16,
        off: i32,
        want: bool,
    },
    JumpEqK {
        a: u16,
        k: u16,
        off: i32,
        want: bool,
    },
    /// 인자가 전달됐으면 이동 (기본값 계산 건너뜀)
    JumpIfArg {
        r: u16,
        off: i32,
    },

    // ── 호출 ──
    Call {
        dst: u16,
        base: u16,
        argc: u16,
    },
    /// 전역 함수 호출: 대상을 레지스터에 복제하지 않는다. 인자는 R[base+1..] (R[base]는 빈자리)
    CallGlobal {
        dst: u16,
        base: u16,
        argc: u16,
        slot: u32,
    },
    /// 내장 함수 직접 호출. 인자는 R[base..base+argc]. own이면 인자를 옮기고, 아니면 (지역 변수 자리) 빌려 본다
    CallBuiltin {
        dst: u16,
        base: u16,
        argc: u8,
        own: bool,
        idx: u16,
    },
    /// 메서드 호출 `x.f(args)`: R[base]=x, 인자는 그 뒤. site는 CompiledFn::methods 번호
    CallMethod {
        dst: u16,
        base: u16,
        argc: u8,
        site: u32,
    },
    /// 펼친 인자가 있는 호출: R[base]=대상, R[base+1]=인자 리스트, R[base+2]=이름 있는 인자 맵 또는 nil
    CallSpread {
        dst: u16,
        base: u16,
    },
    /// 펼친 인자가 있는 메서드 호출 준비: R[base]=x → R[base]=부를 것, R[base+1]=지금까지의 인자 리스트
    LoadMethod {
        base: u16,
        site: u32,
    },
    /// `...R[src]`를 인자에 더한다: 리스트면 R[args] 뒤에, 맵이면 이름 있는 인자로 R[args+1]에
    ArgExtend {
        args: u16,
        src: u16,
    },
    Closure {
        dst: u16,
        k: u32,
    },
    Return {
        src: u16,
    },
    ReturnNil,

    // ── 컬렉션 ──
    /// R[base..base+n]을 옮겨 담아 새 리스트
    MakeList {
        dst: u16,
        base: u16,
        n: u16,
    },
    /// R[list] 뒤에 R[base..base+n]을 옮겨 붙임
    ListPush {
        list: u16,
        base: u16,
        n: u16,
    },
    /// `x += [a, b]`: x가 리스트면 중간 리스트를 만들지 않고 R[base..base+n]을 바로 붙인다
    AddList {
        r: u16,
        base: u16,
        n: u16,
    },
    /// R[list] 뒤에 리스트 R[src]의 원소를 모두 붙임 (`[...xs]`)
    ListExtend {
        list: u16,
        src: u16,
    },
    /// R[base..]의 [키, 값] n쌍으로 새 맵
    MakeMap {
        dst: u16,
        base: u16,
        n: u16,
    },
    MapInsert {
        map: u16,
        base: u16,
        n: u16,
    },
    /// R[map]에 맵 R[src]의 항목을 모두 넣음 (`{...m}`)
    MapExtend {
        map: u16,
        src: u16,
    },
    Index {
        dst: u16,
        obj: u16,
        key: u16,
    },
    IndexK {
        dst: u16,
        obj: u16,
        k: u16,
    },
    Field {
        dst: u16,
        obj: u16,
        k: u16,
    },
    /// 없는 키·범위 밖이면 nil인 읽기 (`?.`, `??`의 왼쪽). nil_ok면 대상이 nil이어도 nil
    IndexOpt {
        dst: u16,
        obj: u16,
        key: u16,
        nil_ok: bool,
    },
    /// 맵 R[src]에서 키 R[base..base+n]을 뺀 나머지 (`{a, ...rest}`)
    MapRest {
        dst: u16,
        src: u16,
        base: u16,
        n: u16,
    },
    /// R[base], R[base+1] = 경계 (nil = 생략)
    Slice {
        dst: u16,
        obj: u16,
        base: u16,
    },
    /// 지역 변수 한 단계 대입 `v[key] = val`. take면 val을 옮긴다
    SetIndex {
        obj: u16,
        key: u16,
        val: u16,
        take: bool,
    },
    /// 경로 대입: 키는 R[base..base+depth], 값은 R[base+depth] (옮긴다).
    /// want면 식의 값(대입한 값)을 값 레지스터에 남긴다
    SetPath {
        slot: u32,
        base: u16,
        depth: u8,
        kind: VarKind,
        op: PathOp,
        want: bool,
    },
    /// 셀·바깥 변수·전역의 `x = x + e`: R[base] = 계산 전에 읽어 둔 x, R[base+1] = e.
    /// 그 사이 x가 바뀌지 않았으면 사본을 버리고 제자리에서 더한다 (둘 다 소비한다)
    AddVar {
        slot: u32,
        base: u16,
        kind: VarKind,
    },
    /// `x = push(x, e)`: Reg면 R[base] = e, 아니면 R[base] = 읽어 둔 x, R[base+1] = e
    PushVar {
        slot: u32,
        base: u16,
        kind: VarKind,
    },
    /// 리스트 분해 → R[base..base+n]
    Unpack {
        src: u16,
        base: u16,
        n: u16,
    },
    /// 앞의 min개는 꼭 있어야 하고, n개까지 모자란 자리는 비워 둔다 (기본값이 채운다). rest면 나머지 리스트 → R[base+n]
    UnpackSome {
        src: u16,
        base: u16,
        n: u16,
        min: u16,
        rest: bool,
    },
    /// 앞의 n개 → R[base..base+n], 나머지 리스트 → R[base+n]
    UnpackRest {
        src: u16,
        base: u16,
        n: u16,
    },

    // ── 반복 ──
    /// R[base]=대상 → 반복 준비 (Future 해소·종류 검사), R[base+1]=위치 0
    ForPrep {
        base: u16,
    },
    /// 다음 원소가 있으면 R[var]에 넣고 off로 이동. n ≥ 2면 원소를 n개로 분해한다 (맵은 키·값)
    ForNext {
        base: u16,
        var: u16,
        off: i32,
        n: u8,
    },
    /// 정수 범위: R[base..base+3] = 시작·끝·간격 → 현재·남은 횟수·간격으로 바꾸고 R[var]=시작. 비었으면 off로 이동
    RangePrep {
        base: u16,
        var: u16,
        off: i32,
    },
    /// 더 있으면 R[var]에 값을 넣고 off로 이동
    RangeNext {
        base: u16,
        var: u16,
        off: i32,
    },

    // ── 문자열 ──
    /// 형식 지정 `{x:.2f}` — k는 형식 문자열
    Fmt {
        dst: u16,
        src: u16,
        k: u16,
    },
    /// R[base..base+n]을 이어 붙인 문자열
    BuildStr {
        dst: u16,
        base: u16,
        n: u16,
    },

    // ── 타입 ──
    /// R[r]이 타입 t(CompiledFn::types 번호)에 맞는지. what은 메시지용 이름 상수 번호+1 (0 = 없음)
    CheckType {
        r: u16,
        t: u16,
        what: u32,
    },
    /// 값이 타입에 맞으면 true (match의 타입 패턴)
    IsType {
        dst: u16,
        a: u16,
        t: u16,
    },

    /// 상수 k의 빈 타입 정의(`모듈.이름`)를 R[src]의 타입으로 채운다
    BindType {
        src: u16,
        k: u32,
    },

    // ── 동시성·예외 ──
    /// used가 아니면 결과를 버리는 문장 — 실패를 부모에게 바로 알린다
    Spawn {
        dst: u16,
        base: u16,
        argc: u16,
        used: bool,
    },
    ParEnter,
    ParExit,
    /// 예외가 나면 R[r]에 값을 넣고 off로 이동. fin이면 finally용: 에러를 따로 보관했다가 Rethrow로 잇는다
    TryEnter {
        r: u16,
        off: i32,
        fin: bool,
    },
    TryExit,
    Throw {
        a: u16,
    },
    /// finally 끝: 보관한 에러를 이어서 던진다
    Rethrow,
    /// finally 안에서 return/break로 빠져나감: 보관한 에러를 버린다
    DropErr,
    /// match에서 맞는 갈래가 없음
    NoMatch {
        a: u16,
    },
    /// 맵·리스트 구조 패턴 검사용 (값이 리스트이고 길이가 n 이상/정확히 n)
    IsList {
        dst: u16,
        a: u16,
        n: u16,
        exact: bool,
    },
    /// R[a]가 맵이고 키 상수 k가 있으면 R[dst]=값, 없으면 off로 이동
    MapGetOr {
        dst: u16,
        a: u16,
        k: u16,
        off: i32,
    },
}

const _: () = assert!(std::mem::size_of::<Op>() <= 12);
