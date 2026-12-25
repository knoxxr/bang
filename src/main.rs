// Bang 프로그래밍 언어 — CLI 진입점

use bang::ast::dump_program;
use bang::compiler::compile;
use bang::diagnostics::{self, Diagnostic, Severity};
use bang::lexer::token::Span;
use bang::lexer::Lexer;
use bang::parser::Parser;
use std::env;
use std::fs;
use std::io;
use std::process;

/// 메모리 한도(--max-memory)를 위해 할당량을 센다.
#[global_allocator]
static ALLOC: bang::limits::Counting = bang::limits::Counting;

fn main() {
    // 넉넉한 스택의 스레드에서 실행한다 (깊이 중첩된 식·콜백)
    if let Err(e) = bang::stack::run_big(real_main) {
        eprintln!("오류: 스레드를 만들 수 없습니다: {e}");
        process::exit(1);
    }
}

fn real_main() {
    let args: Vec<String> = env::args().collect();

    // 인자 없이 실행 → REPL 진입 (Python 동작)
    if args.len() < 2 {
        bang::repl::run();
        return;
    }

    match args[1].as_str() {
        "run" => cmd_run(&args[2..]),
        "check" => cmd_check(&args[2..]),
        "build" => cmd_build(&args[2..]),
        "compile" => cmd_compile(&args[2..]),
        "repl" => bang::repl::run(),
        "tokenize" => cmd_tokenize(&args[2..]),
        "parse" => cmd_parse(&args[2..]),
        "add" => cmd_add(&args[2..]),
        "install" => cmd_install(&args[2..]),
        "new" => cmd_new(&args[2..]),
        "test" => cmd_test(&args[2..]),
        "fmt" => cmd_fmt(&args[2..]),
        "mcp" => cmd_mcp(&args[2..]),
        "help" | "--help" | "-h" => print_usage(),
        "version" | "--version" | "-V" => print_version(),
        other => {
            // 알려진 명령이 아니면 파일 경로로 간주해 실행한다.
            // (bang script.bang  /  ./script.bang  /  bang - )
            // 권한 플래그로 시작해도 run으로 본다 (bang --sandbox app.bang — Phase 64)
            let perm_flag = other == "--sandbox" || other.starts_with("--allow-") || other.starts_with("--max-");
            if other == "-" || perm_flag || std::path::Path::new(other).is_file() {
                cmd_run(&args[1..]);
            } else {
                eprintln!("알 수 없는 명령 또는 존재하지 않는 파일: {other}");
                print_usage();
                process::exit(1);
            }
        }
    }
}

fn print_version() {
    println!("bang {}", env!("CARGO_PKG_VERSION"));
}

fn print_usage() {
    eprintln!("Bang 프로그래밍 언어 v{}", env!("CARGO_PKG_VERSION"));
    eprintln!();
    eprintln!("사용법:");
    eprintln!("  bang <파일.bang>          .bang 파일 실행 (run 생략 가능)");
    eprintln!("  bang                      인자 없이 실행하면 REPL 진입");
    eprintln!("  bang <명령> [옵션] [인자...]");
    eprintln!();
    eprintln!("명령:");
    eprintln!(
        "  run     [--dump-ast] [--json] [권한·한도] <파일|-> [인자...]  .bang 파일/표준입력 실행 (바이트코드 VM)"
    );
    eprintln!("  compile -o <출력> <파일>  [실험적] AOT 컴파일 (C 트랜스파일 + cc -O2,");
    eprintln!("                    정수·문자열·함수만 지원 — 리스트/맵/동시성 미지원)");
    eprintln!("  check   [--json] <파일>  오류 검사 (실행 없음, --json: 진단을 JSON Lines로)");
    eprintln!("  build   <파일>   컴파일 검증 + 통계 출력");
    eprintln!("  parse   <파일>   AST 출력");
    eprintln!("  tokenize <파일>  토큰화 출력 (디버그)");
    eprintln!("  repl             대화형 셸(REPL) 시작");
    eprintln!("  test [권한·한도] [경로...]  테스트 실행: *_test.bang / test_*.bang 파일의 test_* 함수");
    eprintln!("  fmt [--check] [경로...]  들여쓰기 정규화 (--check: 바뀔 파일만 보고, exit 1)");
    eprintln!("  mcp [권한·한도] [--http <주소>] <파일>  파일의 함수를 AI 도구로 내놓는 MCP 서버 (기본: stdio)");
    eprintln!("  new <디렉토리>   새 프로젝트 스캐폴딩 (main.bang + bang.toml)");
    eprintln!("  add <이름> <git-url[@rev]>  의존성 추가 (bang.toml + bang_modules/ 설치)");
    eprintln!("  install          bang.toml의 모든 의존성 설치");
    eprintln!("  version          버전 출력");
    eprintln!("  help             도움말 출력");
    eprintln!();
    eprintln!("권한 (run/test/mcp, 파일 앞에 — 하나라도 주면 허가한 것만 가능):");
    eprintln!("  --sandbox                 아무것도 허가하지 않음");
    eprintln!("  --allow-read[=경로,..]    파일 읽기       --allow-write[=경로,..]  파일 쓰기");
    eprintln!("  --allow-net[=호스트[:포트],..]  네트워크  --allow-run[=프로그램,..]  proc_run");
    eprintln!("  --allow-env[=이름,..]     환경 변수       --allow-all              전부");
    eprintln!();
    eprintln!("한도 (run/test/mcp, 파일 앞에 — 넘으면 limit 에러로 끝남):");
    eprintln!("  --max-time=10s            실행 시간 (ms, s, m, h)");
    eprintln!("  --max-memory=256m         메모리 (k, m, g)");
}

// ============================================================================
// 소스 파일 읽기 / 렉싱+파싱
// ============================================================================

fn read_source(path: &str) -> String {
    // `-` 는 표준 입력에서 소스를 읽는다 (echo '...' | bang -).
    if path == "-" {
        use std::io::Read;
        let mut s = String::new();
        if let Err(e) = io::stdin().read_to_string(&mut s) {
            eprintln!("오류: 표준 입력을 읽을 수 없습니다: {e}");
            process::exit(1);
        }
        return s;
    }
    fs::read_to_string(path).unwrap_or_else(|e| {
        eprintln!("오류: '{path}' 파일을 읽을 수 없습니다: {e}");
        process::exit(1);
    })
}

fn lex_and_parse(source: &str, _path: &str) -> bang::ast::Program {
    let mut lexer = Lexer::new(source);
    let tokens = match lexer.tokenize() {
        Ok(t) => t,
        Err(errors) => {
            for e in &errors {
                let span = Span::new(e.line, e.col);
                emit(&diag(Severity::Error, "lex", e.message(), e.to_string(), span, source), source);
            }
            process::exit(1);
        }
    };
    match Parser::new(tokens).parse() {
        Ok(prog) => prog,
        Err(errors) => {
            for e in &errors {
                emit(&diag(Severity::Error, "parse", e.message.clone(), e.to_string(), e.span, source), source);
            }
            process::exit(1);
        }
    }
}

// ============================================================================
// Phase 7: 소스 컨텍스트가 있는 에러 포맷
// ============================================================================

/// 진단 출력 방식 (Phase 65): 0 = 사람용(stderr), 1 = JSON Lines(stderr — run), 2 = JSON Lines(stdout — check)
static DIAG_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// 진단에 적을 메인 스크립트 경로
static DIAG_FILE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn set_diag(mode: u8, file: &str) {
    DIAG_MODE.store(mode, std::sync::atomic::Ordering::Relaxed);
    let _ = DIAG_FILE.set(file.to_string());
}

fn json_mode() -> bool {
    DIAG_MODE.load(std::sync::atomic::Ordering::Relaxed) != 0
}

/// 진단 하나를 현재 방식으로 출력한다.
fn emit(d: &Diagnostic, source: &str) {
    match DIAG_MODE.load(std::sync::atomic::Ordering::Relaxed) {
        0 => {
            // 같은 줄의 연쇄 에러에 같은 힌트를 되풀이하지 않는다 (사람용만 — JSON은 진단마다 온전히)
            static SHOWN: std::sync::Mutex<Vec<(usize, &'static str)>> = std::sync::Mutex::new(Vec::new());
            let mut d = d.clone();
            if let (Some(h), Ok(mut shown)) = (d.hint, SHOWN.lock()) {
                if shown.contains(&(d.span.line, h)) {
                    d.hint = None;
                } else {
                    shown.push((d.span.line, h));
                }
            }
            eprintln!("{}", d.human(source))
        }
        1 => eprintln!("{}", d.json()),
        _ => println!("{}", d.json()),
    }
}

/// 메인 파일 기준 진단 (lex·parse·resolve·type·compile 단계).
fn diag(sev: Severity, stage: &'static str, message: String, display: String, span: Span, source: &str) -> Diagnostic {
    Diagnostic::new(sev, stage, None, message, display, DIAG_FILE.get().cloned(), span, source)
}

// ============================================================================
// bang run
// ============================================================================

fn cmd_run(args: &[String]) {
    let mut dump_ast = false;
    let mut path: Option<&str> = None;
    let mut script_args: Vec<String> = Vec::new();
    let mut perms = bang::permissions::Permissions::default();
    let mut sandboxed = false;
    let mut limits = bang::limits::Limits::default();

    // 옵션은 파일 경로 앞에만 온다. 경로 뒤의 모든 인자는 스크립트의 것이다 (args() — Phase 62).
    for (i, arg) in args.iter().enumerate() {
        if guard_flag(arg, &mut perms, &mut sandboxed, &mut limits) {
            continue;
        }
        match arg.as_str() {
            "--dump-ast" => dump_ast = true,
            // 진단을 JSON Lines로 stderr에 (Phase 65 — AI 에이전트용). 프로그램 출력(stdout)은 그대로.
            "--json" => DIAG_MODE.store(1, std::sync::atomic::Ordering::Relaxed),
            // v0.30.0에서 제거된 백엔드 — 파일 경로로 오인하지 않게 명확히 알린다.
            "--interp" | "--jit" => {
                eprintln!("오류: '{arg}'는 v0.30.0에서 제거되었습니다 — 바이트코드 VM이 유일한 실행 엔진입니다");
                eprintln!("      ('{arg}' 없이 'bang run <파일>'로 실행하세요)");
                process::exit(1);
            }
            _ => {
                path = Some(arg);
                script_args = args[i..].to_vec();
                break;
            }
        }
    }

    let path = match path {
        Some(p) => p,
        None => {
            eprintln!("오류: 파일 경로가 필요합니다");
            eprintln!("사용법: bang run [--dump-ast] <파일.bang>");
            process::exit(1);
        }
    };

    bang::stdlib::set_script_args(script_args);
    set_diag(DIAG_MODE.load(std::sync::atomic::Ordering::Relaxed), path);
    if sandboxed {
        bang::permissions::install(perms);
    }
    let source = read_source(path);
    let prog = lex_and_parse(&source, path);

    if dump_ast {
        print!("{}", dump_program(&prog));
        return;
    }

    resolve_or_exit(&prog, &source);

    let root = bang::limits::install(limits);
    bang::signals::install(&root);
    let _root = bang::task::enter(root);
    run_vm_program(&prog, &source, path);
}

/// 파일에서 설명 주석이 있는 함수를 MCP 도구로 내놓는다. 실제 일은 std/mcp의 serve_file이 한다.
fn cmd_mcp(args: &[String]) {
    let mut perms = bang::permissions::Permissions::default();
    let mut sandboxed = false;
    let mut limits = bang::limits::Limits::default();
    let mut http = None;
    let mut path = None;
    let usage = |m: &str| -> ! {
        eprintln!("오류: {m}");
        eprintln!("사용법: bang mcp [권한·한도] [--http <주소>] <파일.bang>");
        process::exit(1);
    };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if guard_flag(arg, &mut perms, &mut sandboxed, &mut limits) {
            continue;
        }
        if arg == "--http" {
            http = Some(it.next().unwrap_or_else(|| usage("--http 뒤에 주소가 필요합니다 (예: 127.0.0.1:8000)")));
        } else if arg.starts_with('-') || path.is_some() {
            usage(&format!("알 수 없는 인자: {arg}"));
        } else {
            path = Some(arg.as_str());
        }
    }
    let Some(path) = path else { usage("파일 경로가 필요합니다") };
    // 문법·이름 오류는 서버를 띄우기 전에 소스 줄과 함께 보여 준다
    let source = read_source(path);
    set_diag(0, path);
    resolve_or_exit(&lex_and_parse(&source, path), &source);

    bang::stdlib::set_script_args(vec![path.to_string()]);
    if sandboxed {
        bang::permissions::install(perms);
    }
    let full = std::path::absolute(path).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| path.into());
    let quote = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let http = http.map_or("nil".into(), |a| quote(a));
    let driver = format!("import(\"std/mcp\").serve_file({}, {http})\n", quote(&full));
    let root = bang::limits::install(limits);
    bang::signals::install(&root);
    let _root = bang::task::enter(root);
    run_vm_program(&lex_and_parse(&driver, "-"), &driver, "-");
}

/// 이름·인자 수 검사. 경고는 보여 주고, 오류가 있으면 끝낸다.
fn resolve_or_exit(prog: &bang::ast::Program, source: &str) {
    let resolved = bang::resolver::resolve(prog);
    for w in &resolved.warnings {
        emit(&diag(Severity::Warning, "resolve", w.message.clone(), w.to_string(), w.span, source), source);
    }
    for e in &resolved.errors {
        emit(&diag(Severity::Error, "resolve", e.message.clone(), e.to_string(), e.span, source), source);
    }
    if !resolved.errors.is_empty() {
        process::exit(1);
    }
}

/// 권한(--sandbox, --allow-*)과 한도(--max-*) 플래그면 반영하고 true. 잘못된 값이면 끝낸다.
fn guard_flag(
    arg: &str,
    perms: &mut bang::permissions::Permissions,
    sandboxed: &mut bool,
    limits: &mut bang::limits::Limits,
) -> bool {
    let r = bang::permissions::parse_flag(perms, arg).and_then(|p| {
        *sandboxed |= p;
        Ok(p || bang::limits::parse_flag(limits, arg)?)
    });
    r.unwrap_or_else(|m| {
        eprintln!("오류: {m}");
        process::exit(1);
    })
}

fn run_vm_program(prog: &bang::ast::Program, source: &str, path: &str) {
    // 상대 경로 import는 스크립트 위치 기준 (Phase 62). 표준 입력(-)은 현재 디렉터리 기준.
    let compiled = if path == "-" { compile(prog) } else { bang::compiler::compile_main(prog, path) };
    let out = match compiled {
        Ok(o) => o,
        Err(errors) => {
            for e in &errors {
                emit(&diag(Severity::Error, "compile", e.message.clone(), e.to_string(), e.span, source), source);
            }
            process::exit(1);
        }
    };
    diagnostics::set_main(path, source, json_mode());
    let mut vm = bang::vm::Vm::new(out.global_count as usize, bang::vm::Output::Stdout);
    if let Err(e) = vm.run(out.main_fn) {
        if let Some(code) = bang::signals::exit_code().filter(|_| e.fatal) {
            process::exit(code);
        }
        let (d, src) = diagnostics::runtime(&e, DIAG_FILE.get().map(|s| s.as_str()), source);
        emit(&d, &src);
        process::exit(1);
    }
}

// ============================================================================
// bang check
// ============================================================================

fn cmd_check(args: &[String]) {
    // --json: 진단을 JSON Lines로 stdout에 (Phase 65). 문제가 없으면 아무것도 출력하지 않고 exit 0.
    let json = args.iter().any(|a| a == "--json");
    let Some(path) = args.iter().find(|a| *a != "--json") else {
        eprintln!("오류: 파일 경로가 필요합니다");
        process::exit(1);
    };
    set_diag(if json { 2 } else { 0 }, path);
    let source = read_source(path);
    let prog = lex_and_parse(&source, path);

    let resolve_result = bang::resolver::resolve(&prog);
    for w in &resolve_result.warnings {
        emit(&diag(Severity::Warning, "resolve", w.message.clone(), w.to_string(), w.span, &source), &source);
    }
    if !resolve_result.errors.is_empty() {
        for e in &resolve_result.errors {
            emit(&diag(Severity::Error, "resolve", e.message.clone(), e.to_string(), e.span, &source), &source);
        }
        process::exit(1);
    }

    // 정적 타입 검사 (gradual): 확실한 타입 충돌만 보고
    let type_errors = bang::typeck::check(&prog);
    if !type_errors.is_empty() {
        for e in &type_errors {
            emit(
                &diag(Severity::Error, "type", e.message.clone(), format!("타입 오류: {}", e.message), e.span, &source),
                &source,
            );
        }
        process::exit(1);
    }

    match compile(&prog) {
        Ok(_) if json_mode() => {}
        Ok(out) => {
            println!("OK: {path}");
            println!("  전역 바인딩: {}개  최상위 명령: {}개", out.global_count, out.main_fn.code.len());
        }
        Err(errors) => {
            for e in &errors {
                emit(&diag(Severity::Error, "compile", e.message.clone(), e.to_string(), e.span, &source), &source);
            }
            process::exit(1);
        }
    }
}

// ============================================================================
// bang build
// ============================================================================

fn cmd_build(args: &[String]) {
    if args.is_empty() {
        eprintln!("오류: 파일 경로가 필요합니다");
        process::exit(1);
    }
    let path = &args[0];
    set_diag(0, path);
    let source = read_source(path);
    let prog = lex_and_parse(&source, path);

    let resolve_result = bang::resolver::resolve(&prog);
    for w in &resolve_result.warnings {
        emit(&diag(Severity::Warning, "resolve", w.message.clone(), w.to_string(), w.span, &source), &source);
    }
    if !resolve_result.errors.is_empty() {
        for e in &resolve_result.errors {
            emit(&diag(Severity::Error, "resolve", e.message.clone(), e.to_string(), e.span, &source), &source);
        }
        process::exit(1);
    }

    match compile(&prog) {
        Ok(out) => {
            let code_size = out.main_fn.code.len();
            let const_count = out.main_fn.consts.len();
            println!("빌드 완료: {path}");
            println!("  전역: {}개  상수 풀: {}개  최상위 명령: {}개", out.global_count, const_count, code_size);
        }
        Err(errors) => {
            for e in &errors {
                emit(&diag(Severity::Error, "compile", e.message.clone(), e.to_string(), e.span, &source), &source);
            }
            process::exit(1);
        }
    }
}

// ============================================================================
// bang parse / tokenize
// ============================================================================

fn cmd_parse(args: &[String]) {
    if args.is_empty() {
        eprintln!("오류: 파일 경로가 필요합니다");
        process::exit(1);
    }
    let source = read_source(&args[0]);
    let prog = lex_and_parse(&source, &args[0]);
    print!("{}", dump_program(&prog));
}

fn cmd_tokenize(args: &[String]) {
    if args.is_empty() {
        eprintln!("오류: 파일 경로가 필요합니다");
        process::exit(1);
    }
    let source = read_source(&args[0]);
    let mut lexer = Lexer::new(&source);
    match lexer.tokenize() {
        Ok(tokens) => {
            for t in &tokens {
                println!("{t}");
            }
            eprintln!("--- 토큰 {}개 ---", tokens.len());
        }
        Err(errors) => {
            for e in &errors {
                eprintln!("{e}");
            }
            process::exit(1);
        }
    }
}

// ============================================================================
// Phase 10: bang compile  (AOT — C 트랜스파일 + cc -O2)
// ============================================================================

fn cmd_compile(args: &[String]) {
    // 인자 파싱: -o <output> <source>
    let mut output_path: Option<&str> = None;
    let mut source_path: Option<&str> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("오류: -o 뒤에 출력 파일 경로가 필요합니다");
                    process::exit(1);
                }
                output_path = Some(&args[i]);
            }
            _ => {
                source_path = Some(&args[i]);
            }
        }
        i += 1;
    }

    let source_path = match source_path {
        Some(p) => p,
        None => {
            eprintln!("오류: 소스 파일 경로가 필요합니다");
            eprintln!("사용법: bang compile -o <출력> <파일.bang>");
            process::exit(1);
        }
    };
    let output_path = output_path.unwrap_or("a.out");

    // 렉싱 + 파싱
    let source = read_source(source_path);
    let prog = lex_and_parse(&source, source_path);

    // C 트랜스파일
    let c_code = match bang::codegen::transpile_with_source(&prog, Some(&source)) {
        Ok(c) => c,
        Err(errors) => {
            for e in &errors {
                eprintln!("{}", diagnostics::with_context(&e.to_string(), e.span, &source));
            }
            process::exit(1);
        }
    };

    // 임시 .c 파일에 기록
    let c_path = format!("{output_path}.tmp.c");
    if let Err(e) = fs::write(&c_path, &c_code) {
        eprintln!("오류: C 소스 파일 쓰기 실패: {e}");
        process::exit(1);
    }

    // C 컴파일러 후보를 순서대로 시도한다 (cc → clang → gcc).
    // macOS/Linux엔 보통 cc가 있고, Windows(MSVC)엔 없을 수 있으나
    // MinGW(gcc)나 LLVM(clang)을 설치하면 동일한 unix 플래그로 동작한다.
    let candidates = ["cc", "clang", "gcc"];
    let mut last_spawn_err: Option<std::io::Error> = None;
    let mut compiled = false;
    for compiler in candidates {
        match std::process::Command::new(compiler).args(["-O2", "-lm", "-o", output_path, &c_path]).status() {
            Ok(s) if s.success() => {
                compiled = true;
                break;
            }
            Ok(s) => {
                // 컴파일러는 있으나 컴파일 자체가 실패 → 같은 C이므로 다른 후보도 무의미.
                let _ = fs::remove_file(&c_path);
                eprintln!("{compiler} 컴파일 실패 (종료 코드: {:?})", s.code());
                process::exit(1);
            }
            // 이 컴파일러가 PATH에 없음 → 다음 후보 시도.
            Err(e) => last_spawn_err = Some(e),
        }
    }

    // 임시 파일 삭제 (실패해도 계속)
    let _ = fs::remove_file(&c_path);

    if compiled {
        println!("컴파일 완료: {source_path} → {output_path}");
    } else {
        eprintln!("오류: C 컴파일러를 찾을 수 없습니다 (시도: cc, clang, gcc)");
        if let Some(e) = last_spawn_err {
            eprintln!("  마지막 실행 오류: {e}");
        }
        eprintln!("힌트: macOS는 'xcode-select --install', Linux는 gcc/clang,");
        eprintln!("      Windows는 MSYS2(MinGW) 또는 LLVM(clang)을 PATH에 설치하세요.");
        process::exit(1);
    }
}

// ============================================================================
// 패키지 관리: bang add / bang install
// ============================================================================

const MANIFEST: &str = "bang.toml";

fn read_deps() -> Vec<bang::pkg::Dependency> {
    match fs::read_to_string(MANIFEST) {
        Ok(content) => bang::pkg::parse_manifest(&content),
        Err(_) => Vec::new(),
    }
}

fn write_deps(deps: &[bang::pkg::Dependency]) {
    // [package] 등 다른 섹션은 보존하고 [dependencies]만 바꾼다 (Phase 62)
    let existing = fs::read_to_string(MANIFEST).unwrap_or_default();
    let text = bang::pkg::update_manifest(&existing, deps);
    if let Err(e) = fs::write(MANIFEST, text) {
        eprintln!("오류: {MANIFEST} 쓰기 실패: {e}");
        process::exit(1);
    }
}

/// git clone 으로 의존성을 bang_modules/<name> 에 설치한다.
fn install_dep(dep: &bang::pkg::Dependency) -> bool {
    let dest = format!("bang_modules/{}", dep.name);
    if std::path::Path::new(&dest).exists() {
        println!("이미 설치됨: {} ({dest})", dep.name);
        return true;
    }
    let _ = fs::create_dir_all("bang_modules");
    let mut cmd = std::process::Command::new("git");
    cmd.arg("clone").arg("--depth").arg("1");
    if let Some(rev) = &dep.rev {
        cmd.arg("--branch").arg(rev);
    }
    cmd.arg(&dep.url).arg(&dest);
    println!("설치 중: {} ← {}{}", dep.name, dep.url, dep.rev.as_ref().map(|r| format!("@{r}")).unwrap_or_default());
    match cmd.status() {
        Ok(s) if s.success() => {
            println!("완료: {}", dep.name);
            true
        }
        Ok(s) => {
            eprintln!("git clone 실패 ({}): 종료 코드 {:?}", dep.name, s.code());
            false
        }
        Err(e) => {
            eprintln!("git 실행 오류: {e} (git이 설치돼 있는지 확인)");
            false
        }
    }
}

/// bang new <dir> — 새 프로젝트 스캐폴딩 (main.bang + bang.toml + .gitignore).
fn cmd_new(args: &[String]) {
    if args.is_empty() {
        eprintln!("사용법: bang new <디렉토리>");
        process::exit(1);
    }
    let dir = std::path::Path::new(&args[0]);
    let name = dir.file_name().and_then(|s| s.to_str()).unwrap_or("app");

    if dir.exists() {
        eprintln!("이미 존재합니다: {}", dir.display());
        process::exit(1);
    }
    if let Err(e) = std::fs::create_dir_all(dir) {
        eprintln!("디렉토리 생성 실패: {e}");
        process::exit(1);
    }

    let main_bang = "\
// 순차적으로 생각하고, 병렬로 실행한다.\n\
fn greet(who) {\n    return \"안녕, \" + who + \"!\"\n}\n\n\
print(greet(\"bang\"))\n\n\
// spawn 으로 병렬 — async/await 색칠도, 락도 없이.\n\
let doubled = parallel_map([1, 2, 3, 4], fn(n) { return n * 2 })\n\
print(doubled)\n";

    let manifest = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n[dependencies]\n");
    let gitignore = "bang_modules/\n";

    let files = [("main.bang", main_bang.to_string()), ("bang.toml", manifest), (".gitignore", gitignore.to_string())];
    for (fname, content) in &files {
        if let Err(e) = std::fs::write(dir.join(fname), content) {
            eprintln!("{fname} 쓰기 실패: {e}");
            process::exit(1);
        }
    }

    println!("새 프로젝트 생성: {}", dir.display());
    println!("  {name}/main.bang, bang.toml, .gitignore");
    println!();
    println!("시작하기:");
    println!("  cd {}", dir.display());
    println!("  bang main.bang");
}

fn cmd_add(args: &[String]) {
    if args.len() < 2 {
        eprintln!("사용법: bang add <이름> <git-url[@rev]>");
        process::exit(1);
    }
    let name = args[0].clone();
    let spec = &args[1];
    let (url, rev) = match spec.rsplit_once('@') {
        Some((u, r)) if u.contains("://") => (u.to_string(), Some(r.to_string())),
        _ => (spec.clone(), None),
    };
    let dep = bang::pkg::Dependency { name: name.clone(), url, rev };

    if !install_dep(&dep) {
        process::exit(1);
    }
    let mut deps = read_deps();
    bang::pkg::upsert(&mut deps, dep);
    write_deps(&deps);
    println!("{MANIFEST} 에 '{name}' 추가됨");
}

fn cmd_install(_args: &[String]) {
    let deps = read_deps();
    if deps.is_empty() {
        println!("{MANIFEST} 에 의존성이 없습니다.");
        return;
    }
    let mut failed = 0;
    for dep in &deps {
        if !install_dep(dep) {
            failed += 1;
        }
    }
    if failed > 0 {
        eprintln!("{failed}개 의존성 설치 실패");
        process::exit(1);
    }
    println!("모든 의존성 설치 완료 ({}개)", deps.len());
}

// ============================================================================
// bang test / bang fmt (Phase 49)
// ============================================================================

/// 경로 목록 → .bang 파일 목록 (디렉터리는 재귀, bang_modules/.git/target 제외, 정렬).
/// `only_tests`면 디렉터리 안에서는 *_test.bang / test_*.bang만 고른다 (직접 준 파일은 그대로).
fn collect_bang_files(paths: &[String], only_tests: bool) -> Vec<std::path::PathBuf> {
    fn is_test_file(p: &std::path::Path) -> bool {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        name.ends_with("_test.bang") || (name.starts_with("test_") && name.ends_with(".bang"))
    }
    fn walk(dir: &std::path::Path, only_tests: bool, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let p = entry.path();
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if p.is_dir() {
                if !matches!(name, "bang_modules" | ".git" | "target" | "node_modules") {
                    walk(&p, only_tests, out);
                }
            } else if name.ends_with(".bang") && (!only_tests || is_test_file(&p)) {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    let roots: Vec<String> = if paths.is_empty() { vec![".".to_string()] } else { paths.to_vec() };
    for r in &roots {
        let p = std::path::Path::new(r);
        if p.is_dir() {
            walk(p, only_tests, &mut out);
        } else if p.is_file() {
            out.push(p.to_path_buf());
        } else {
            eprintln!("오류: '{r}' 파일 또는 디렉터리가 없습니다");
            process::exit(1);
        }
    }
    out.sort();
    out.dedup();
    out
}

/// bang test [경로...] — 테스트 파일의 최상위를 실행한 뒤 이름이 test_로 시작하는 최상위 함수를
/// 하나씩 격리 실행한다. 함수가 에러 없이 끝나면 통과 (assert / assert_eq / throw로 실패).
fn cmd_test(args: &[String]) {
    // 권한 플래그 (Phase 64): bang test --sandbox --allow-read=fixtures — 나머지 인자는 경로
    let mut perms = bang::permissions::Permissions::default();
    let mut sandboxed = false;
    let mut limits = bang::limits::Limits::default();
    let mut paths: Vec<String> = Vec::new();
    for a in args {
        if !guard_flag(a, &mut perms, &mut sandboxed, &mut limits) {
            paths.push(a.clone());
        }
    }
    let files = collect_bang_files(&paths, true);
    if sandboxed {
        // 테스트 파일 탐색은 권한과 무관하게 먼저 끝내고, 테스트 코드 실행부터 권한을 적용한다
        bang::permissions::install(perms);
    }
    if files.is_empty() {
        eprintln!("테스트 파일이 없습니다 (*_test.bang 또는 test_*.bang)");
        process::exit(1);
    }
    let _root = bang::task::enter(bang::limits::install(limits));
    let started = std::time::Instant::now();
    let (mut passed, mut failed, mut broken_files) = (0usize, 0usize, 0usize);
    for file in &files {
        let path = file.display().to_string();
        println!("{path}");
        let source = read_source(&path);
        // 파일 단위 실패(파스·리졸브·컴파일·최상위 실행 에러)는 그 파일의 테스트를 건너뛴다
        let tokens = match Lexer::new(&source).tokenize() {
            Ok(t) => t,
            Err(errs) => {
                for e in errs {
                    println!("  오류  {e}");
                }
                broken_files += 1;
                continue;
            }
        };
        let prog = match Parser::new(tokens).parse() {
            Ok(p) => p,
            Err(errs) => {
                for e in errs {
                    println!("  오류  {e}");
                }
                broken_files += 1;
                continue;
            }
        };
        let resolved = bang::resolver::resolve(&prog);
        if !resolved.errors.is_empty() {
            for e in &resolved.errors {
                println!("  오류  {e}");
            }
            broken_files += 1;
            continue;
        }
        let out = match bang::compiler::compile_main(&prog, &path) {
            Ok(o) => o,
            Err(errs) => {
                for e in &errs {
                    println!("  오류  {e}");
                }
                broken_files += 1;
                continue;
            }
        };
        let mut vm = bang::vm::Vm::new(out.global_count as usize, bang::vm::Output::Stdout);
        if let Err(e) = vm.run(out.main_fn) {
            println!("  오류  최상위 실행 실패: {e}");
            broken_files += 1;
            continue;
        }
        // 선언 순서(전역 슬롯 순)대로 test_ 함수 실행
        let mut tests: Vec<(&String, u16)> =
            out.global_names.iter().filter(|(n, _)| n.starts_with("test_")).map(|(n, s)| (n, *s)).collect();
        tests.sort_by_key(|(_, s)| *s);
        if tests.is_empty() {
            println!("  (test_로 시작하는 함수 없음)");
        }
        for (name, slot) in tests {
            match vm.run_global_fn_isolated(slot as usize) {
                None => continue, // 함수가 아닌 test_ 이름
                Some(Ok(_)) => {
                    passed += 1;
                    println!("  ok    {name}");
                }
                Some(Err(e)) => {
                    failed += 1;
                    println!("  FAIL  {name}");
                    println!(
                        "{}",
                        diagnostics::runtime_text(&e, Some(&path), &source)
                            .lines()
                            .map(|l| format!("        {l}"))
                            .collect::<Vec<_>>()
                            .join("\n")
                    );
                }
            }
        }
    }
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    let file_note = if broken_files > 0 { format!(", 파일 오류 {broken_files}개") } else { String::new() };
    println!("\n결과: {passed}개 통과, {failed}개 실패{file_note} ({}개 파일, {ms:.0}ms)", files.len());
    if failed > 0 || broken_files > 0 {
        process::exit(1);
    }
}

/// bang fmt [--check] [경로...] — 들여쓰기 정규화 (src/fmt.rs). 줄 안의 내용은 바꾸지 않는다.
fn cmd_fmt(args: &[String]) {
    let check = args.iter().any(|a| a == "--check");
    let paths: Vec<String> = args.iter().filter(|a| a.as_str() != "--check").cloned().collect();
    let files = collect_bang_files(&paths, false);
    let (mut changed, mut errors) = (0usize, 0usize);
    for file in &files {
        let path = file.display().to_string();
        let source = read_source(&path);
        match bang::fmt::format_source(&source) {
            Ok(formatted) if formatted == source => {}
            Ok(formatted) => {
                changed += 1;
                if check {
                    println!("포맷 필요: {path}");
                } else if let Err(e) = fs::write(file, formatted) {
                    eprintln!("오류: '{path}' 쓰기 실패: {e}");
                    errors += 1;
                } else {
                    println!("포맷함: {path}");
                }
            }
            Err(e) => {
                eprintln!("건너뜀: {path} — {e}");
                errors += 1;
            }
        }
    }
    if check && changed > 0 {
        eprintln!("{changed}개 파일이 포맷되지 않았습니다 (bang fmt로 고치세요)");
        process::exit(1);
    }
    if errors > 0 {
        process::exit(1);
    }
}
