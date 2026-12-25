//! 빌트인 번호 계약 고정 테스트 (Phase 44 리팩터링 전 작성).
//!
//! 빌트인 번호는 바이트코드에 박히는 대외 계약이다("끝에만 추가, 번호 불변").
//! 이 표는 Phase 44 리팩터링 **전에** 현재 코드에서 추출한 정답지다.
//! 새 빌트인은 표 끝에만 추가한다. 기존 행을 바꾸거나 끼워 넣으면 이 테스트가 실패해야 한다.

use bang::stdlib::{builtin_arity, builtin_count, builtin_name, builtin_resolver_name, MANY};
use bang::vm::builtin_index;

/// (번호, 이름, 최소 인자 수, 최대 인자 수). 인자 수는 넓힐 수만 있다.
#[rustfmt::skip]
const GOLDEN: &[(usize, &str, u8, u8)] = &[
    (0, "print", 0, MANY),
    (1, "str", 1, 1),
    (2, "int", 1, 2),
    (3, "float", 1, 1),
    (4, "bool", 1, 1),
    (5, "len", 1, 1),
    (6, "type", 1, 1),
    (7, "channel", 0, 1),
    (8, "send", 2, 2),
    (9, "recv", 1, 1),
    (10, "close", 1, 1),
    (11, "parallel_map", 2, 3),
    (12, "wait", 1, 1),
    (13, "push", 2, 2),
    (14, "pop", 1, 1),
    (15, "keys", 1, 1),
    (16, "values", 1, 1),
    (17, "range", 1, 3),
    (18, "assert", 1, 2),
    (19, "exit", 0, 1),
    (20, "split", 1, 3),
    (21, "join", 2, 2),
    (22, "trim", 1, 1),
    (23, "trim_start", 1, 1),
    (24, "trim_end", 1, 1),
    (25, "replace", 3, 3),
    (26, "contains", 2, 2),
    (27, "starts_with", 2, 2),
    (28, "ends_with", 2, 2),
    (29, "upper", 1, 1),
    (30, "lower", 1, 1),
    (31, "find", 2, 2),
    (32, "chars", 1, 1),
    (33, "sort", 1, 1),
    (34, "reverse", 1, 1),
    (35, "map", 2, 2),
    (36, "filter", 2, 2),
    (37, "reduce", 3, 3),
    (38, "any", 2, 2),
    (39, "all", 2, 2),
    (40, "flat", 1, 1),
    (41, "enumerate", 1, 2),
    (42, "zip", 2, 2),
    (43, "sum", 1, 1),
    (44, "abs", 1, 1),
    (45, "sqrt", 1, 1),
    (46, "floor", 1, 1),
    (47, "ceil", 1, 1),
    (48, "round", 1, 2),
    (49, "pow", 2, 2),
    (50, "min", 1, MANY),
    (51, "max", 1, MANY),
    (52, "read_file", 1, 1),
    (53, "write_file", 2, 2),
    (54, "input", 0, 1),
    (55, "print_err", 0, MANY),
    (56, "args", 0, 0),
    (57, "import", 1, 1),
    (58, "slice", 2, 3),
    (59, "has", 2, 2),
    (60, "get", 2, 3),
    (61, "merge", 2, 2),
    (62, "repeat", 2, 2),
    (63, "index_of", 2, 2),
    (64, "json_parse", 1, 1),
    (65, "json_stringify", 1, 2),
    (66, "now_ms", 0, 0),
    (67, "random", 0, 0),
    (68, "random_int", 2, 2),
    (69, "list_dir", 1, 1),
    (70, "file_exists", 1, 1),
    (71, "is_dir", 1, 1),
    (72, "sort_by", 2, 2),
    (73, "unique", 1, 1),
    (74, "format_time", 1, 3),
    (75, "ord", 1, 1),
    (76, "chr", 1, 1),
    (77, "regex_match", 2, 2),
    (78, "regex_find", 2, 2),
    (79, "regex_find_all", 2, 2),
    (80, "regex_replace", 3, 3),
    (81, "regex_groups", 2, 2),
    (82, "gcd", 2, 2),
    (83, "clamp", 3, 3),
    (84, "sign", 1, 1),
    (85, "sin", 1, 1),
    (86, "cos", 1, 1),
    (87, "tan", 1, 1),
    (88, "log", 1, 1),
    (89, "log10", 1, 1),
    (90, "exp", 1, 1),
    (91, "pi", 0, 0),
    (92, "e", 0, 0),
    (93, "union", 2, 2),
    (94, "intersect", 2, 2),
    (95, "difference", 2, 2),
    (96, "tcp_listen", 1, 1),
    (97, "tcp_accept", 1, 1),
    (98, "tcp_read", 1, 1),
    (99, "tcp_write", 2, 2),
    (100, "tcp_close", 1, 1),
    (101, "tcp_read_until", 2, 2),
    (102, "tcp_set_timeout", 2, 2),
    (103, "select", 1, 1),
    (104, "file_size", 1, 1),
    (105, "tcp_send_file", 2, 2),
    (106, "serve_event", 2, 2),
    (107, "tcp_connect", 1, 1),
    (108, "http_get", 1, 3),
    (109, "proc_run", 1, 2),
    (110, "env_get", 1, 2),
    (111, "env_cwd", 0, 0),
    (112, "sleep", 1, 1),
    (113, "file_remove", 1, 1),
    (114, "file_move", 2, 2),
    (115, "dir_create", 1, 1),
    (116, "file_append", 2, 2),
    (117, "bytes_from_str", 1, 1),
    (118, "bytes_to_str", 1, 1),
    (119, "bytes_from_hex", 1, 1),
    (120, "bytes_to_hex", 1, 1),
    (121, "file_read_bytes", 1, 1),
    (122, "tcp_read_bytes", 1, 1),
    (123, "assert_eq", 2, 2),
    (124, "format", 1, MANY),
    (125, "path_join", 1, MANY),
    (126, "path_basename", 1, 1),
    (127, "path_dirname", 1, 1),
    (128, "path_ext", 1, 1),
    (129, "path_abs", 1, 1),
    (130, "csv_parse", 1, 1),
    (131, "csv_stringify", 1, 1),
    (132, "http_post", 2, 4),
    (133, "http_request", 2, 5),
    (134, "idiv", 2, 2),
    (135, "schema", 1, 1),
    (136, "validate", 2, 2),
    (137, "fn_info", 1, 1),
    (138, "timeout", 2, 2),
    (139, "cancel", 1, 1),
    (140, "is_done", 1, 1),
    (141, "race", 1, 1),
    (142, "regex_groups_all", 2, 2),
    (143, "regex_split", 2, 2),
    (144, "regex_escape", 1, 1),
    (145, "hash", 2, 2),
    (146, "hmac", 3, 3),
    (147, "base64_encode", 1, 2),
    (148, "base64_decode", 1, 1),
    (149, "url_encode", 1, 1),
    (150, "url_decode", 1, 1),
    (151, "url_parse", 1, 1),
    (152, "random_bytes", 1, 1),
    (153, "uuid", 0, 1),
    (154, "parse_time", 1, 3),
    (155, "omit", 2, MANY),
    (156, "file_each_line", 2, 2),
    (157, "file_info", 1, 1),
    (158, "file_copy", 2, 2),
    (159, "dir_remove", 1, 2),
    (160, "glob", 1, 1),
    (161, "db_open", 1, 2),
    (162, "db_query", 2, 3),
    (163, "db_exec", 2, 3),
    (164, "db_transaction", 2, 2),
    (165, "db_close", 1, 1),
    (166, "temp_dir", 0, 0),
    (167, "http_serve", 2, 3),
    (168, "capture", 1, 1),
    (169, "is_main", 0, 0),
    (170, "asset", 1, 1),
    (171, "password_hash", 1, 2),
    (172, "password_verify", 2, 2),
];

#[test]
fn builtin_count_matches_golden() {
    assert_eq!(builtin_count(), GOLDEN.len(), "빌트인 개수 변경 — 끝에만 추가했다면 GOLDEN에도 추가");
}

#[test]
fn builtin_names_and_indices_unchanged() {
    for &(idx, name, ..) in GOLDEN {
        assert_eq!(builtin_name(idx), Some(name), "VM 번호 {idx}의 이름이 바뀜");
        assert_eq!(builtin_resolver_name(idx), Some(name), "resolver 번호 {idx}의 이름이 바뀜");
        assert_eq!(builtin_index(name), Some(idx), "이름 '{name}'의 번호가 바뀜");
    }
}

#[test]
fn builtin_arities_unchanged() {
    for &(idx, name, min, max) in GOLDEN {
        assert_eq!(builtin_arity(idx), Some((min, max)), "'{name}'({idx})의 인자 수가 바뀜");
    }
}

#[test]
fn builtin_names_are_unique() {
    let mut seen = std::collections::HashSet::new();
    for &(_, name, ..) in GOLDEN {
        assert!(seen.insert(name), "중복 빌트인 이름: {name}");
    }
}

/// 동작 스냅샷: 결정적인 빌트인 대부분을 호출한 출력이 리팩터링 전 기록과 같아야 한다.
/// (이름표만으로는 "번호 50에 다른 구현이 연결된" 실수를 못 잡으므로 실제 호출로 검증)
#[test]
fn builtin_behavior_snapshot_unchanged() {
    use std::process::Command;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures");
    let script = root.join("builtins_snapshot.bang");
    let expected = std::fs::read_to_string(root.join("builtins_snapshot.expected")).unwrap().replace("\r\n", "\n");
    let dir = std::env::temp_dir().join(format!("bang_snapshot_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_bang"))
        .arg(&script)
        .current_dir(&dir)
        .env_remove("BANG_SNAPSHOT_NO_SUCH_VAR")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let actual = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
    let (a, e): (Vec<_>, Vec<_>) = (actual.lines().collect(), expected.lines().collect());
    for (i, (al, el)) in a.iter().zip(e.iter()).enumerate() {
        assert_eq!(al, el, "스냅샷 {}번째 줄이 다름", i + 1);
    }
    assert_eq!(a.len(), e.len(), "스냅샷 줄 수가 다름");
}
