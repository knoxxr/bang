//! Bang 표준 라이브러리 — 빌트인 함수의 단일 등록 테이블과 구현.
//!
//! # 빌트인 번호 계약
//! `BUILTINS`에서의 위치가 곧 빌트인 번호이며 컴파일된 바이트코드에 박힌다.
//! **끝에만 추가하고, 기존 행의 순서·이름을 바꾸지 않는다. 인자 수는 넓힐 수만 있다**(쓰던 호출이 그대로 된다).
//! (tests/builtin_table_test.rs가 이름·번호·인자 수·동작 스냅샷을 고정한다.)
//!
//! resolver(이름·인자 수 검사)와 VM(디스패치)이 모두 이 테이블 하나를 읽는다. 인자 수는 실행할 때도
//! `Vm::call_builtin`이 한 곳에서 검사하므로 구현 함수는 개수를 다시 보지 않는다.
//! 빌트인 추가 절차와 명명 규칙은 CLAUDE.md "빌트인 추가 절차" 참고.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::lexer::token::Span;
use crate::runtime::RuntimeError;
use crate::vm::{map_lookup, Vm, VmValue};

mod bytes;
mod collections;
mod concurrency;
mod core;
pub use core::set_script_args;
mod csv;
pub(crate) mod db;
pub(crate) mod encoding;
mod fs;
pub(crate) mod json;
mod math;
mod net;
mod regex;
mod serve;
mod string;
mod sys;
pub(crate) mod time;
mod types;

/// 각 분야 파일이 공통으로 쓰는 이름들.
pub use string::{apply_format, parse_format_spec, FormatSpec};

mod prelude {
    pub(crate) use crate::lexer::token::Span;
    pub(crate) use crate::omap::{Key, OrderedMap};
    pub(crate) use crate::runtime::{kind, BangChannel, RuntimeError};
    pub(crate) use crate::vm::*;
    pub(crate) use std::cmp::Ordering;
    pub(crate) use std::sync::{Arc, Mutex, OnceLock};
}

/// 빌트인 구현 시그니처. 사용자 콜백은 `vm.call_value(&f, [인자], span)`으로 부른다.
pub type BuiltinFn = fn(&mut Vm, Vec<VmValue>, Span) -> Result<VmValue, RuntimeError>;

/// 빌트인 한 개의 정의 — 이름·인자 수·구현이 한 곳에 있다.
pub struct Builtin {
    pub name: &'static str,
    /// 인자 수의 최소·최대. 최대가 MANY면 제한 없음.
    pub min: u8,
    pub max: u8,
    pub func: BuiltinFn,
}

/// 인자 수 상한 없음.
pub const MANY: u8 = u8::MAX;

const fn b(name: &'static str, min: u8, max: u8, func: BuiltinFn) -> Builtin {
    Builtin { name, min, max, func }
}

/// 빌트인 등록 테이블. 위치 = 번호 (끝에만 추가).
#[rustfmt::skip]
pub static BUILTINS: &[Builtin] = &[
    b("print", 0, MANY, core::b_print), // 0
    b("str", 1, 1, core::b_str), // 1
    b("int", 1, 2, core::b_int), // 2
    b("float", 1, 1, core::b_float), // 3
    b("bool", 1, 1, core::b_bool), // 4
    b("len", 1, 1, core::b_len), // 5
    b("type", 1, 1, core::b_type), // 6
    b("channel", 0, 1, concurrency::b_channel), // 7
    b("send", 2, 2, concurrency::b_send), // 8
    b("recv", 1, 1, concurrency::b_recv), // 9
    b("close", 1, 1, concurrency::b_close), // 10
    b("parallel_map", 2, 3, concurrency::b_parallel_map), // 11
    b("wait", 1, 1, concurrency::b_wait), // 12
    b("push", 2, 2, collections::b_push), // 13
    b("pop", 1, 1, collections::b_pop), // 14
    b("keys", 1, 1, collections::b_keys), // 15
    b("values", 1, 1, collections::b_values), // 16
    b("range", 1, 3, collections::b_range), // 17
    b("assert", 1, 2, core::b_assert), // 18
    b("exit", 0, 1, core::b_exit), // 19
    b("split", 1, 3, string::b_split), // 20
    b("join", 2, 2, string::b_join), // 21
    b("trim", 1, 1, string::b_trim), // 22
    b("trim_start", 1, 1, string::b_trim_start), // 23
    b("trim_end", 1, 1, string::b_trim_end), // 24
    b("replace", 3, 3, string::b_replace), // 25
    b("contains", 2, 2, string::b_contains), // 26
    b("starts_with", 2, 2, string::b_starts_with), // 27
    b("ends_with", 2, 2, string::b_ends_with), // 28
    b("upper", 1, 1, string::b_upper), // 29
    b("lower", 1, 1, string::b_lower), // 30
    b("find", 2, 2, string::b_find), // 31
    b("chars", 1, 1, string::b_chars), // 32
    b("sort", 1, 1, collections::b_sort), // 33
    b("reverse", 1, 1, collections::b_reverse), // 34
    b("map", 2, 2, collections::b_map), // 35
    b("filter", 2, 2, collections::b_filter), // 36
    b("reduce", 3, 3, collections::b_reduce), // 37
    b("any", 2, 2, collections::b_any), // 38
    b("all", 2, 2, collections::b_all), // 39
    b("flat", 1, 1, collections::b_flat), // 40
    b("enumerate", 1, 2, collections::b_enumerate), // 41
    b("zip", 2, 2, collections::b_zip), // 42
    b("sum", 1, 1, collections::b_sum), // 43
    b("abs", 1, 1, math::b_abs), // 44
    b("sqrt", 1, 1, math::b_sqrt), // 45
    b("floor", 1, 1, math::b_floor), // 46
    b("ceil", 1, 1, math::b_ceil), // 47
    b("round", 1, 2, math::b_round), // 48
    b("pow", 2, 2, math::b_pow), // 49
    b("min", 1, MANY, math::b_min), // 50
    b("max", 1, MANY, math::b_max), // 51
    b("read_file", 1, 1, fs::b_read_file), // 52
    b("write_file", 2, 2, fs::b_write_file), // 53
    b("input", 0, 1, core::b_input), // 54
    b("print_err", 0, MANY, core::b_print_err), // 55
    b("args", 0, 0, core::b_args), // 56
    b("import", 1, 1, core::b_import), // 57
    b("slice", 2, 3, collections::b_slice), // 58
    b("has", 2, 2, collections::b_has), // 59
    b("get", 2, 3, collections::b_get), // 60
    b("merge", 2, 2, collections::b_merge), // 61
    b("repeat", 2, 2, string::b_repeat), // 62
    b("index_of", 2, 2, collections::b_index_of), // 63
    b("json_parse", 1, 1, json::b_json_parse), // 64
    b("json_stringify", 1, 2, json::b_json_stringify), // 65
    b("now_ms", 0, 0, time::b_now_ms), // 66
    b("random", 0, 0, time::b_random), // 67
    b("random_int", 2, 2, time::b_random_int), // 68
    b("list_dir", 1, 1, fs::b_list_dir), // 69
    b("file_exists", 1, 1, fs::b_file_exists), // 70
    b("is_dir", 1, 1, fs::b_is_dir), // 71
    b("sort_by", 2, 2, collections::b_sort_by), // 72
    b("unique", 1, 1, collections::b_unique), // 73
    b("format_time", 1, 3, time::b_format_time), // 74
    b("ord", 1, 1, string::b_ord), // 75
    b("chr", 1, 1, string::b_chr), // 76
    b("regex_match", 2, 2, regex::b_regex_match), // 77
    b("regex_find", 2, 2, regex::b_regex_find), // 78
    b("regex_find_all", 2, 2, regex::b_regex_find_all), // 79
    b("regex_replace", 3, 3, regex::b_regex_replace), // 80
    b("regex_groups", 2, 2, regex::b_regex_groups), // 81
    b("gcd", 2, 2, math::b_gcd), // 82
    b("clamp", 3, 3, math::b_clamp), // 83
    b("sign", 1, 1, math::b_sign), // 84
    b("sin", 1, 1, math::b_sin), // 85
    b("cos", 1, 1, math::b_cos), // 86
    b("tan", 1, 1, math::b_tan), // 87
    b("log", 1, 1, math::b_log), // 88
    b("log10", 1, 1, math::b_log10), // 89
    b("exp", 1, 1, math::b_exp), // 90
    b("pi", 0, 0, math::b_pi), // 91
    b("e", 0, 0, math::b_e), // 92
    b("union", 2, 2, collections::b_union), // 93
    b("intersect", 2, 2, collections::b_intersect), // 94
    b("difference", 2, 2, collections::b_difference), // 95
    b("tcp_listen", 1, 1, net::b_tcp_listen), // 96
    b("tcp_accept", 1, 1, net::b_tcp_accept), // 97
    b("tcp_read", 1, 1, net::b_tcp_read), // 98
    b("tcp_write", 2, 2, net::b_tcp_write), // 99
    b("tcp_close", 1, 1, net::b_tcp_close), // 100
    b("tcp_read_until", 2, 2, net::b_tcp_read_until), // 101
    b("tcp_set_timeout", 2, 2, net::b_tcp_set_timeout), // 102
    b("select", 1, 1, concurrency::b_select), // 103
    b("file_size", 1, 1, fs::b_file_size), // 104
    b("tcp_send_file", 2, 2, net::b_tcp_send_file), // 105
    b("serve_event", 2, 2, net::b_serve_event), // 106
    b("tcp_connect", 1, 1, net::b_tcp_connect), // 107
    b("http_get", 1, 3, net::b_http_get), // 108
    b("proc_run", 1, 2, sys::b_proc_run), // 109
    b("env_get", 1, 2, sys::b_env_get), // 110
    b("env_cwd", 0, 0, sys::b_env_cwd), // 111
    b("sleep", 1, 1, time::b_sleep), // 112
    b("file_remove", 1, 1, fs::b_file_remove), // 113
    b("file_move", 2, 2, fs::b_file_move), // 114
    b("dir_create", 1, 1, fs::b_dir_create), // 115
    b("file_append", 2, 2, fs::b_file_append), // 116
    b("bytes_from_str", 1, 1, bytes::b_bytes_from_str), // 117
    b("bytes_to_str", 1, 1, bytes::b_bytes_to_str), // 118
    b("bytes_from_hex", 1, 1, bytes::b_bytes_from_hex), // 119
    b("bytes_to_hex", 1, 1, bytes::b_bytes_to_hex), // 120
    b("file_read_bytes", 1, 1, fs::b_file_read_bytes), // 121
    b("tcp_read_bytes", 1, 1, net::b_tcp_read_bytes), // 122
    b("assert_eq", 2, 2, core::b_assert_eq), // 123
    b("format", 1, MANY, string::b_format), // 124
    b("path_join", 1, MANY, fs::b_path_join), // 125
    b("path_basename", 1, 1, fs::b_path_basename), // 126
    b("path_dirname", 1, 1, fs::b_path_dirname), // 127
    b("path_ext", 1, 1, fs::b_path_ext), // 128
    b("path_abs", 1, 1, fs::b_path_abs), // 129
    b("csv_parse", 1, 1, csv::b_csv_parse), // 130
    b("csv_stringify", 1, 1, csv::b_csv_stringify), // 131
    b("http_post", 2, 4, net::b_http_post), // 132
    b("http_request", 2, 5, net::b_http_request), // 133
    b("idiv", 2, 2, math::b_idiv), // 134
    b("schema", 1, 1, types::b_schema), // 135
    b("validate", 2, 2, types::b_validate), // 136
    b("fn_info", 1, 1, types::b_fn_info), // 137
    b("timeout", 2, 2, concurrency::b_timeout), // 138
    b("cancel", 1, 1, concurrency::b_cancel), // 139
    b("is_done", 1, 1, concurrency::b_is_done), // 140
    b("race", 1, 1, concurrency::b_race), // 141
    b("regex_groups_all", 2, 2, regex::b_regex_groups_all), // 142
    b("regex_split", 2, 2, regex::b_regex_split), // 143
    b("regex_escape", 1, 1, regex::b_regex_escape), // 144
    b("hash", 2, 2, encoding::b_hash), // 145
    b("hmac", 3, 3, encoding::b_hmac), // 146
    b("base64_encode", 1, 2, encoding::b_base64_encode), // 147
    b("base64_decode", 1, 1, encoding::b_base64_decode), // 148
    b("url_encode", 1, 1, encoding::b_url_encode), // 149
    b("url_decode", 1, 1, encoding::b_url_decode), // 150
    b("url_parse", 1, 1, encoding::b_url_parse), // 151
    b("random_bytes", 1, 1, encoding::b_random_bytes), // 152
    b("uuid", 0, 1, encoding::b_uuid), // 153
    b("parse_time", 1, 3, time::b_parse_time), // 154
    b("omit", 2, MANY, collections::b_omit), // 155
    b("file_each_line", 2, 2, fs::b_file_each_line), // 156
    b("file_info", 1, 1, fs::b_file_info), // 157
    b("file_copy", 2, 2, fs::b_file_copy), // 158
    b("dir_remove", 1, 2, fs::b_dir_remove), // 159
    b("glob", 1, 1, fs::b_glob), // 160
    b("db_open", 1, 2, db::b_db_open), // 161
    b("db_query", 2, 3, db::b_db_query), // 162
    b("db_exec", 2, 3, db::b_db_exec), // 163
    b("db_transaction", 2, 2, db::b_db_transaction), // 164
    b("db_close", 1, 1, db::b_db_close), // 165
    b("temp_dir", 0, 0, fs::b_temp_dir), // 166
    b("http_serve", 2, 3, serve::b_http_serve), // 167
    b("capture", 1, 1, core::b_capture), // 168
    b("is_main", 0, 0, core::b_is_main), // 169
    b("asset", 1, 1, core::b_asset), // 170
    b("password_hash", 1, 2, encoding::b_password_hash), // 171
    b("password_verify", 2, 2, encoding::b_password_verify), // 172
];

/// 이름 → 번호.
pub fn builtin_index(name: &str) -> Option<usize> {
    static INDEX: OnceLock<HashMap<&'static str, usize>> = OnceLock::new();
    INDEX.get_or_init(|| BUILTINS.iter().enumerate().map(|(i, b)| (b.name, i)).collect()).get(name).copied()
}

/// 네트워크·프로세스·입력을 기다리며 스레드를 멈출 수 있는 내장 함수인가 (스케줄러가 다른 워커를 준비한다).
pub(crate) fn may_block(idx: usize) -> bool {
    static TABLE: OnceLock<Vec<bool>> = OnceLock::new();
    let blocks = |n: &str| {
        n.starts_with("http_")
            || (n.starts_with("tcp_") && !matches!(n, "tcp_listen" | "tcp_close" | "tcp_set_timeout"))
            || matches!(n, "proc_run" | "input" | "serve_event")
            || n.starts_with("db_")
    };
    TABLE.get_or_init(|| BUILTINS.iter().map(|b| blocks(b.name)).collect()).get(idx).copied().unwrap_or(false)
}

/// Future 자체를 다루는 내장 함수인가 — 인자를 넘길 때 기다리지 않는다.
#[inline]
pub(crate) fn takes_future(idx: usize) -> bool {
    BUILTINS.get(idx).is_some_and(|b| matches!(b.name, "cancel" | "is_done"))
}

/// 사용자 함수를 인자로 받아 부르는 내장 함수인가.
pub fn takes_callback(name: &str) -> bool {
    matches!(
        name,
        "map"
            | "filter"
            | "reduce"
            | "any"
            | "all"
            | "sort_by"
            | "parallel_map"
            | "timeout"
            | "capture"
            | "race"
            | "regex_replace"
            | "proc_run"
            | "file_each_line"
            | "db_transaction"
            | "http_post"
            | "http_request"
            | "serve_event"
            | "import"
    )
}

// ── 빠른 길 ─────────────────────────────────────────────────────────────────
//
// 아주 자주 불리는 순수 내장 함수는 인자를 벡터로 옮기지 않고 레지스터에서 바로 읽는다.
// 흔한 경우가 아니면(타입이 다름, Future 등) None을 돌려주고 원래 구현이 처리한다 — 의미는 언제나 원래 구현이 정한다.

pub type FastFn = fn(&[VmValue]) -> Option<VmValue>;

/// 번호 → 빠른 구현.
pub(crate) fn fast_table() -> &'static [Option<FastFn>] {
    static TABLE: OnceLock<Vec<Option<FastFn>>> = OnceLock::new();
    TABLE.get_or_init(|| BUILTINS.iter().map(|b| fast(b.name)).collect())
}

fn fast(name: &str) -> Option<FastFn> {
    use VmValue::*;
    Some(match name {
        "len" => |a| match a {
            [List(v)] => Some(Int(v.len() as i64)),
            [Str(s)] => Some(Int(s.char_len() as i64)),
            [Map(m)] => Some(Int(m.len() as i64)),
            [Bytes(b)] => Some(Int(b.len() as i64)),
            _ => None,
        },
        "get" => |a| match a {
            [Map(m), k @ (Str(_) | Int(_)), d] if !matches!(d, Future(_)) => {
                Some(map_lookup(m, k).ok()?.unwrap_or(d).clone())
            }
            _ => None,
        },
        "has" => |a| match a {
            [Map(m), k @ (Str(_) | Int(_))] => Some(Bool(map_lookup(m, k).ok()?.is_some())),
            _ => None,
        },
        "str" => |a| match a {
            [Str(s)] => Some(Str(s.clone())),
            [Int(n)] => Some(VmValue::str(n.to_string())),
            _ => None,
        },
        "int" => |a| match a {
            [Int(n)] => Some(Int(*n)),
            [Float(x)] => Some(Int(*x as i64)),
            _ => None,
        },
        "float" => |a| match a {
            [Float(x)] => Some(Float(*x)),
            [Int(n)] => Some(Float(*n as f64)),
            _ => None,
        },
        "abs" => |a| match a {
            [Int(n)] => n.checked_abs().map(Int),
            [Float(x)] => Some(Float(x.abs())),
            _ => None,
        },
        "min" => |a| match a {
            [Int(x), Int(y)] => Some(Int(*x.min(y))),
            _ => None,
        },
        "max" => |a| match a {
            [Int(x), Int(y)] => Some(Int(*x.max(y))),
            _ => None,
        },
        "ord" => |a| match a {
            [Str(s)] => s.chars().next().map(|c| Int(c as i64)),
            _ => None,
        },
        "idiv" => |a| match a {
            [Int(x), Int(y)] if *y > 0 => Some(Int(x.div_euclid(*y))),
            _ => None,
        },
        "sqrt" => |a| match a {
            [Float(x)] if *x >= 0.0 => Some(Float(x.sqrt())),
            _ => None,
        },
        _ => return None,
    })
}

/// 등록된 빌트인 개수.
pub fn builtin_count() -> usize {
    BUILTINS.len()
}

/// 번호 → 이름.
pub fn builtin_name(idx: usize) -> Option<&'static str> {
    BUILTINS.get(idx).map(|b| b.name)
}

/// 빌트인이 낸 에러의 종류가 아직 정해지지 않았으면(`error`) 빌트인 분야로 정한다 (Phase 48).
/// 인자 검사 헬퍼(req_args·str_arg 등)는 이미 `argument`를 붙이므로 그대로 둔다.
pub fn categorize_error(name: &str, e: RuntimeError) -> RuntimeError {
    use crate::runtime::kind;
    if e.kind != kind::ERROR {
        return e;
    }
    let k = if name.starts_with("file_")
        || name.starts_with("dir_")
        || name.starts_with("tcp_")
        || name.starts_with("proc_")
        || name.starts_with("env_")
        || name.starts_with("db_")
        || matches!(
            name,
            "read_file"
                | "write_file"
                | "list_dir"
                | "is_dir"
                | "file_exists"
                | "http_get"
                | "http_post"
                | "http_request"
                | "serve_event"
                | "input"
                | "path_abs"
                | "glob"
                | "temp_dir"
                | "uuid"
                | "random_bytes"
        ) {
        kind::IO
    } else if name.starts_with("json_")
        || name.starts_with("regex_")
        || name.starts_with("bytes_")
        || name.starts_with("csv_")
        || matches!(name, "int" | "float" | "chr" | "ord")
    {
        kind::VALUE
    } else if matches!(name, "assert" | "assert_eq") {
        kind::ASSERTION
    } else if name == "import" {
        kind::IMPORT
    } else if e.message.contains(" 필요, ") || e.message.contains("인자") {
        kind::ARGUMENT
    } else {
        kind::ERROR
    };
    e.with_kind(k)
}

/// 번호 → 인자 수 (최소, 최대).
pub fn builtin_arity(idx: usize) -> Option<(u8, u8)> {
    BUILTINS.get(idx).map(|b| (b.min, b.max))
}

/// 번호 → resolver가 등록하는 이름. 단일 테이블이므로 항상 `builtin_name`과 같다
/// (리팩터링 전 resolver/VM 목록이 따로 있던 시절의 계약 테스트 호환용).
pub fn builtin_resolver_name(idx: usize) -> Option<&'static str> {
    builtin_name(idx)
}
