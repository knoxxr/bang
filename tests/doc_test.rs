//! `bang doc` (Phase 74).

use std::process::Command;

fn doc(args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_bang")).arg("doc").args(args).output().unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    (out.status.success(), text(out.stdout), text(out.stderr))
}

#[test]
fn builtin_std_and_search() {
    let (ok, out, _) = doc(&["split"]);
    assert!(
        ok && out
            .starts_with("split(text: str | bytes, separator?: str | bytes, times?: int) -> list[str] | list[bytes]\n"),
        "{out}"
    );
    assert!(out.contains("분야: 문자열"), "{out}");
    let (_, out, _) = doc(&["std/http"]);
    assert!(out.contains("fn router(routes: map)\n    라우트 맵"), "{out}");
    assert!(!out.contains("fn _"), "밑줄로 시작하는 이름은 숨긴다: {out}");
    let (_, one, _) = doc(&["std/http", "router"]);
    assert!(one.starts_with("fn router(routes: map)\n"), "{one}");
    assert_eq!(doc(&["std/http.router"]).1, one);
    // 이름이 아니면 설명에서 찾는다
    let (_, out, _) = doc(&["난수"]);
    assert!(out.contains("random_int") && out.contains("uuid"), "{out}");
    let (_, out, _) = doc(&[]);
    assert!(out.contains("std/claude") && out.contains("json_parse"), "{out}");
    assert!(doc(&["llms"]).1.contains("## 내장 함수"));
}

#[test]
fn own_module_and_mistakes() {
    let dir = std::env::temp_dir().join(format!("bang_doc_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("shop.bang");
    std::fs::write(
        &file,
        "// 가게.\n\n// 물건\ntype Item = {name: str, price: int}\n\n// 값을 더한다\nfn total(\n    // 산 것들\n    items: list[Item],\n    tax = 0.1,\n) -> float {\n    return 1.0\n}\n\nfn _hidden() {}\nlet rate = 3\n\n// 문을 닫는 시각\nlet close_at = 21\n",
    )
    .unwrap();
    let path = file.to_str().unwrap();
    let (_, out, _) = doc(&[path]);
    assert!(out.contains("\n가게.\n"), "{out}");
    assert!(out.contains("type Item = {name: str, price: int}\n    물건"), "{out}");
    assert!(out.contains("fn total(items: list[Item], tax?) -> float\n    값을 더한다\n    - items: 산 것들"), "{out}");
    assert!(out.contains("rate: int") && !out.contains("_hidden"), "{out}");
    assert!(out.contains("let close_at: int\n    문을 닫는 시각"), "{out}");
    let (ok, _, err) = doc(&[path, "totl"]);
    assert!(!ok && err.contains("'total'을(를) 쓰려던 것 아닌가요?"), "{err}");
    let (ok, _, err) = doc(&["spilt"]);
    assert!(!ok && err.contains("'split'을(를) 찾으시나요?"), "{err}");
    assert!(!doc(&["없는/파일.bang"]).0);
    std::fs::remove_dir_all(&dir).unwrap();
}
