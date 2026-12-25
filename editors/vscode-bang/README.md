# bang for VS Code

[bang 언어](https://github.com/knoxxr/bang)의 VS Code 지원.

## 기능

실행 파일에 들어 있는 언어 서버(`bang lsp`)에 연결합니다. `bang check`와 같은 검사기를 씁니다.

- **오류 표시** — 치는 동안 구문 오류, 없는 이름, 틀린 타입과 인자, 모듈에 없는 함수. 오타는 바로 고치기(전구)
- **자동 완성** — 모듈의 함수, 레코드의 필드, 값의 타입에 맞는 내장 함수, 이름 있는 인자, `import("` 뒤의 모듈
- **설명** — 이름에 마우스를 올리면 시그니처·타입·주석, 호출을 쓰는 동안 매개변수 안내
- **이동과 고치기** — 정의로 이동(표준 모듈 포함), 쓰인 곳 찾기, 여러 파일에 걸친 이름 바꾸기, 파일의 개요, 포맷
- **문법 하이라이팅과 스니펫** — 173개 빌트인, `fn`·`type`·`match`·`pmap`·`test`·`cli`·`web` …
- **명령** — `Bang: 파일 실행`(편집기 위쪽 ▶), `Bang: 테스트 실행`, `Bang: 언어 서버 다시 시작`

## 요구사항

bang 0.59.0 이상. `bang`이 PATH에 없으면 설정 `bang.executablePath`에 경로를 적습니다.
설치: `brew install knoxxr/tap/bang` (또는 [설치 안내](https://github.com/knoxxr/bang#설치)).

## 설치 (로컬)

마켓플레이스에 올리기 전에는 직접 묶어서 설치합니다:

```bash
cd editors/vscode-bang
npm install
npx @vscode/vsce package        # bang-lang-0.2.0.vsix 생성
code --install-extension bang-lang-0.2.0.vsix
```

## 다른 편집기

언어 서버는 표준 입출력으로 LSP를 말하므로 LSP를 지원하는 편집기면 됩니다. 명령은 `bang lsp`입니다.

**Neovim (0.11 이상)**

```lua
vim.filetype.add({ extension = { bang = "bang" } })
vim.lsp.config("bang", { cmd = { "bang", "lsp" }, filetypes = { "bang" }, root_markers = { "bang.toml", ".git" } })
vim.lsp.enable("bang")
```

**Helix** — `~/.config/helix/languages.toml`

```toml
[language-server.bang]
command = "bang"
args = ["lsp"]

[[language]]
name = "bang"
scope = "source.bang"
file-types = ["bang"]
roots = ["bang.toml"]
comment-token = "//"
language-servers = ["bang"]
```

## 라이선스

MIT
