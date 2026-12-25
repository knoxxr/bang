//! 단독 실행 파일(bang build)과 의존성(bang add·install·update·remove) — Phase 73. 네트워크 없이 로컬 git 저장소로 시험한다.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BANG: &str = env!("CARGO_BIN_EXE_bang");

/// 끝나면 지워지는 시험용 폴더.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let d = std::env::temp_dir().join(format!("bang_deploy_{}_{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        Self(d.canonicalize().unwrap())
    }

    fn write(&self, path: &str, text: impl AsRef<[u8]>) {
        let p = self.0.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.0.join(path)).unwrap_or_default().replace("\r\n", "\n")
    }

    fn bang(&self, cwd: &str, args: &[&str]) -> Output {
        Command::new(BANG).args(args).current_dir(self.0.join(cwd)).output().unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).replace("\r\n", "\n")
}

/// (성공했는가, stdout, stderr)
fn show(o: &Output) -> (bool, String, String) {
    (o.status.success(), text(&o.stdout), text(&o.stderr))
}

fn exe(path: PathBuf) -> PathBuf {
    if cfg!(windows) {
        path.with_extension("exe")
    } else {
        path
    }
}

#[test]
fn build_makes_a_standalone_program() {
    let d = Dir::new("build");
    d.write("proj/bang.toml", "[package]\nname = \"hello\"\n");
    d.write("proj/main.bang", "let u = import(\"lib/util.bang\")\nlet greet = import(\"greet\")\nlet far = import(\"../shared/far.bang\")\nprint(greet.hi(\"bang\"), u.twice(4), far.name(), args()[1:], is_main())\nprint(asset(\"a.txt\").bytes_to_str(), u.data(\"x\"), u.data(\"y\"))\ntry { asset(\"none.txt\") } catch e { print(e.kind) }\nif len(args()) > 1 { u.boom() }\n");
    d.write("proj/a.txt", "글");
    d.write("proj/lib/util.bang", "fn twice(x) { return x * 2 }\nfn data(n) { return len(asset(\"data/\" + n + \".bin\")) }\nfn boom() { return 1 + nil }\n");
    d.write("proj/lib/data/x.bin", [0u8, 255, 1]);
    d.write("proj/lib/data/y.bin", [0u8]);
    d.write("proj/bang_modules/greet/main.bang", "fn hi(n) { return f\"안녕 {n}\" }\n");
    d.write("shared/far.bang", "fn name() { return \"멀리\" }\n");

    let (ok, plain, err) = show(&d.bang("proj", &["run", "main.bang"]));
    // 없는 파일을 이름으로 적으면 만들 때 알린다
    assert!(ok, "{err}");
    let (ok, _, err) = show(&d.bang("proj", &["build"]));
    assert!(!ok && err.contains("main.bang:6:7: 빌드 오류: asset()"), "{err}");
    let src = d.read("proj/main.bang").replace("asset(\"none.txt\")", "asset(str(\"none.txt\"))");
    d.write("proj/main.bang", src);
    let (ok, out, err) = show(&d.bang("proj", &["build"]));
    assert!(ok && out.contains("소스 4개, 파일 3개") && err.contains("--include"), "{out}{err}");

    // 소스를 모두 치워도 돈다
    let app = exe(d.0.join("hello"));
    fs::rename(exe(d.0.join("proj/hello")), &app).unwrap();
    fs::remove_dir_all(d.0.join("proj")).unwrap();
    fs::remove_dir_all(d.0.join("shared")).unwrap();
    let run = |args: &[&str]| show(&Command::new(&app).args(args).current_dir(&d.0).output().unwrap());
    let (ok, out, err) = run(&[]);
    assert!(ok && err.is_empty(), "{err}");
    assert_eq!(out, plain);
    assert_eq!(out, "안녕 bang 8 멀리 [] true\n글 3 1\nio\n");
    // 인자는 모두 프로그램의 것, 에러는 소스 줄과 함께, 만든 컴퓨터의 경로 없이
    let (ok, out, err) = run(&["--help", "run"]);
    assert!(!ok && out.contains("[--help, run]"), "{out}");
    assert!(err.contains("[lib/util.bang 3:20]") && err.contains("fn boom()"), "{err}");
    let bytes = fs::read(&app).unwrap();
    let home = d.0.to_string_lossy().into_owned();
    assert!(!bytes.windows(home.len()).any(|w| w == home.as_bytes()));
    // 잘린 실행 파일
    let cut: Vec<u8> = [&bytes[..bytes.len() - 60], &bytes[bytes.len() - 24..]].concat();
    fs::write(&app, cut).unwrap();
    let (ok, _, err) = run(&[]);
    assert!(!ok && err.contains("망가짐"), "{err}");
}

#[test]
fn build_fixes_permissions_and_reports_problems() {
    let d = Dir::new("build_perms");
    d.write(
        "app.bang",
        "try { read_file(\"secret.txt\") } catch e { print(e.kind) }\nprint(read_file(\"ok/a.txt\"))\nwhile true {}\n",
    );
    d.write("secret.txt", "비밀");
    d.write("ok/a.txt", "좋아");
    let (ok, out, err) = show(&d.bang("", &["build", "--allow-read=ok", "--max-time=300ms", "-o", "out", "app.bang"]));
    assert!(ok && out.contains("권한: --allow-read=ok --max-time=300ms"), "{out}{err}");
    let app = d.0.join("out");
    let (ok, out, err) = show(&Command::new(&app).arg("--allow-all").current_dir(&d.0).output().unwrap());
    assert!(!ok && out == "permission\n좋아\n" && err.contains("시간"), "{out}{err}");

    d.write("bad.bang", "import(\"lib.bang\")\n");
    d.write("lib.bang", "let x: int = \"a\"\n");
    let (ok, _, err) = show(&d.bang("", &["build", "bad.bang"]));
    assert!(!ok && err.contains("lib.bang:1:1: 타입 오류"), "{err}");
    d.write("lib.bang", "import(\"none\")\n");
    let (ok, _, err) = show(&d.bang("", &["build", "bad.bang"]));
    assert!(!ok && err.contains("모듈을 찾을 수 없음: 'none'") && err.contains("lib.bang"), "{err}");
    let (ok, _, err) = show(&d.bang("", &["build", "--runtime", "secret.txt", "app.bang"]));
    assert!(!ok && err.contains("실행 파일이 아님"), "{err}");
    let (ok, _, err) = show(&d.bang("", &["build", "-o", "app.bang", "app.bang"]));
    assert!(!ok && err.contains("덮어"), "{err}");
}

#[test]
fn asset_reads_next_to_the_source() {
    let d = Dir::new("asset");
    d.write("p/app.bang", "print(asset(\"a.txt\").bytes_to_str(), import(\"m/m.bang\").get_it())\nfor n in [\"/etc/passwd\", \"\"] { try { asset(n) } catch e { print(e.kind) } }\n");
    d.write("p/a.txt", "하나");
    d.write("p/m/m.bang", "fn get_it() { return [1].map(_x => asset(\"b.txt\").bytes_to_str()) }\n");
    d.write("p/m/b.txt", "둘");
    let (ok, out, err) = show(&d.bang("", &["p/app.bang"]));
    assert!(ok, "{err}");
    assert_eq!(out, "하나 [둘]\nargument\nargument\n");
    let (ok, _, err) = show(&d.bang("", &["--sandbox", "p/app.bang"]));
    assert!(!ok && err.contains("asset()의 read"), "{err}");
}

#[test]
fn check_takes_folders() {
    let d = Dir::new("check");
    d.write("a.bang", "print(1)\n");
    d.write("sub/b.bang", "print(x)\n");
    let (ok, out, err) = show(&d.bang("", &["check"]));
    assert!(!ok && out.contains("2개 파일 검사, 1개에 오류") && err.contains("b.bang:1:7: "), "{out}{err}");
    d.write("sub/b.bang", "print(2)\n");
    let (ok, out, _) = show(&d.bang("", &["check", "a.bang", "sub"]));
    assert!(ok && out == "2개 파일 검사, 문제 없음\n", "{out}");
}

// ── 의존성 ──

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
        .args(["-c", "tag.gpgsign=false", "-c", "core.autocrlf=false", "-c", "init.defaultBranch=main"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {}", text(&o.stderr));
    text(&o.stdout).trim().to_string()
}

impl Dir {
    /// 저장소에 파일을 커밋하고 커밋 해시를 돌려준다.
    fn commit(&self, repo: &str, files: &[(&str, &str)]) -> String {
        for (p, t) in files {
            self.write(&format!("{repo}/{p}"), t);
        }
        let dir = self.0.join(repo);
        if !dir.join(".git").exists() {
            git(&dir, &["init", "-q"]);
        }
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "x"]);
        git(&dir, &["rev-parse", "HEAD"])
    }

    fn url(&self, repo: &str) -> String {
        let p = self.0.join(repo).to_string_lossy().replace('\\', "/").replace("//?/", "");
        format!("file://{}{p}", if p.starts_with('/') { "" } else { "/" })
    }

    fn ok(&self, cwd: &str, args: &[&str]) -> String {
        let (ok, out, err) = show(&self.bang(cwd, args));
        assert!(ok, "bang {args:?}\n{out}{err}");
        out
    }

    fn fails(&self, cwd: &str, args: &[&str]) -> String {
        let (ok, out, err) = show(&self.bang(cwd, args));
        assert!(!ok, "bang {args:?}이 실패해야 함\n{out}{err}");
        err
    }
}

#[test]
fn lock_file_pins_exact_commits() {
    let d = Dir::new("lock");
    let first = d.commit("util", &[("main.bang", "fn v() { return 1 }\n")]);
    d.write("app/main.bang", "print(import(\"util\").v())\n");
    d.ok("app", &["add", &d.url("util")]);
    assert_eq!(d.read("app/bang.toml"), format!("[dependencies]\nutil = \"{}\"\n", d.url("util")));
    let lock = d.read("app/bang.lock");
    assert!(lock.contains(&format!("[util]\nsource = \"{}\"\ncommit = \"{first}\"", d.url("util"))), "{lock}");
    assert_eq!(d.ok("app", &["main.bang"]), "1\n");

    // 저장소가 앞서가도 기록대로 받는다
    let second = d.commit("util", &[("main.bang", "fn v() { return 2 }\n")]);
    fs::remove_dir_all(d.0.join("app/bang_modules")).unwrap();
    d.ok("app", &["install", "--locked"]);
    assert_eq!(d.ok("app", &["main.bang"]), "1\n");
    assert_eq!(d.read("app/bang.lock"), lock);

    // update만 앞으로 옮긴다
    assert!(d.fails("app", &["update", "none"]).contains("의존성이 없음"));
    let out = d.ok("app", &["update"]);
    assert!(out.contains(&format!("util {} → {}", &first[..10], &second[..10])), "{out}");
    assert_eq!(d.ok("app", &["main.bang"]), "2\n");
    assert!(d.read("app/bang.lock").contains(&second));

    // 옛 기록으로 되돌리면 옛 것을 받는다
    d.write("app/bang.lock", &lock);
    d.ok("app", &["install"]);
    assert_eq!(d.ok("app", &["main.bang"]), "1\n");

    // 고친 내용(커밋한 것도)은 덮어쓰지 않는다
    d.commit("app/bang_modules/util", &[("mine.bang", "let x = 1\n")]);
    assert!(d.fails("app", &["update"]).contains("고친 내용"));
    d.write("app/bang_modules/util/main.bang", "fn v() { return 9 }\n");
    assert!(d.fails("app", &["update"]).contains("고친 내용"));
    assert!(d.fails("app", &["install", "--locked"]).contains("고친 내용"));
    assert_eq!(d.ok("app", &["main.bang"]), "9\n");
    let out = d.ok("app", &["remove", "util"]);
    assert!(out.contains("남겨 둠"), "{out}");
    assert_eq!(d.read("app/bang.toml"), "[dependencies]\n");
}

#[test]
fn revisions_and_transitive_dependencies() {
    let d = Dir::new("deps");
    let old = d.commit("base", &[("main.bang", "fn v() { return \"base1\" }\n")]);
    git(&d.0.join("base"), &["tag", "v1"]);
    d.commit("base", &[("main.bang", "fn v() { return \"base2\" }\n")]);
    let base = d.url("base");
    d.commit(
        "mid",
        &[
            ("main.bang", "let base = import(\"base\")\nfn v() { return \"mid+\" + base.v() }\n"),
            ("bang.toml", &format!("[dependencies]\nbase = \"{base}@v1\"\n")),
        ],
    );
    d.write("app/main.bang", "print(import(\"mid\").v())\n");
    d.write("app/bang.toml", format!("[package]\nname = \"a\"\n\n[dependencies]\nmid = \"{}\"\n", d.url("mid")));
    d.ok("app", &["install"]);
    assert_eq!(d.ok("app", &["main.bang"]), "mid+base1\n");
    assert!(d.read("app/bang.lock").contains(&format!("[base]\nsource = \"{base}@v1\"\ncommit = \"{old}\"")));

    // 프로젝트에 직접 적은 판이 이긴다. 줄인 커밋 해시도 된다
    d.ok("app", &["add", "base", &format!("{base}@main")]);
    assert_eq!(d.ok("app", &["main.bang"]), "mid+base2\n");
    d.ok("app", &["add", "base", &format!("{base}@{}", &old[..9])]);
    assert_eq!(d.ok("app", &["main.bang"]), "mid+base1\n");
    // 빼면 mid가 원하는 것으로 돌아가고, 마지막으로 쓰는 것이 없어지면 폴더도 지운다
    d.ok("app", &["remove", "base"]);
    assert!(d.read("app/bang.lock").contains("@v1"));
    d.ok("app", &["remove", "mid"]);
    assert!(!d.0.join("app/bang_modules/base").exists() && !d.0.join("app/bang_modules/mid").exists());

    // 서로 다른 판을 원하면 고르게 한다
    d.commit("other", &[("main.bang", "let x = 1\n"), ("bang.toml", &format!("[dependencies]\nbase = \"{base}\"\n"))]);
    d.ok("app", &["add", &d.url("mid")]);
    let err = d.fails("app", &["add", &d.url("other")]);
    assert!(err.contains("서로 다르게 원함") && err.contains("직접 적어"), "{err}");
    assert!(!d.read("app/bang.toml").contains("other"), "실패한 add는 적어 두지 않는다");

    let err = d.fails("app", &["add", "x", &format!("{base}@none")]);
    assert!(err.contains("'none'을(를) 찾을 수 없음"), "{err}");
    d.write("app/bang.lock", "");
    assert!(d.fails("app", &["install", "--locked"]).contains("기록이 없음"));
}

#[test]
fn hand_made_and_older_folders_are_kept() {
    let d = Dir::new("keep");
    d.commit("util", &[("main.bang", "fn v() { return 1 }\n")]);
    // 기록 파일이 없던 때에 받아 둔 폴더: 다시 받지 않고 기록만 만든다
    fs::create_dir_all(d.0.join("app/bang_modules")).unwrap();
    git(&d.0, &["clone", "-q", "--depth", "1", &d.url("util"), "app/bang_modules/util"]);
    d.commit("util", &[("main.bang", "fn v() { return 2 }\n")]);
    d.write("app/bang_modules/mine/main.bang", "fn v() { return 7 }\n");
    d.write(
        "app/bang.toml",
        format!("[dependencies]\nutil = \"{}\"\nmine = \"https://example.invalid/mine\"\n", d.url("util")),
    );
    d.write("app/main.bang", "print(import(\"util\").v(), import(\"mine\").v())\n");
    let out = d.ok("app", &["install"]);
    assert!(out.contains("그대로 둠"), "{out}");
    assert_eq!(d.ok("app", &["main.bang"]), "1 7\n");
    assert!(d.read("app/bang.lock").contains("[util]") && !d.read("app/bang.lock").contains("[mine]"));
}
