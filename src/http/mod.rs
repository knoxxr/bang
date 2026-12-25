//! HTTP/1.1 (Phase 71에서 stdlib/net.rs에서 분리): 클라이언트와 서버가 함께 쓰는 부분.

pub mod client;
pub mod server;

/// 헤더 목록 — 순서와 되풀이를 그대로 둔다.
pub type Headers = Vec<(String, String)>;

pub fn header<'a>(hs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    hs.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

/// 쉼표로 나눈 값 가운데 하나인가 (Connection: keep-alive, Upgrade)
pub fn has_token(value: Option<&str>, token: &str) -> bool {
    value.is_some_and(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case(token)))
}

pub fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// RFC 9110의 token — 메서드·헤더 이름에 쓸 수 있는 글자.
pub fn is_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// 보내도 되는 헤더인가 (줄바꿈으로 다른 헤더를 끼워 넣지 못하게)
pub fn check_header(name: &str, value: &str) -> Result<(), String> {
    if !is_token(name) {
        return Err(format!("잘못된 헤더 이름 '{name}'"));
    }
    if value.contains(['\r', '\n', '\0']) {
        return Err(format!("헤더 '{name}'의 값에 줄바꿈을 넣을 수 없음"));
    }
    Ok(())
}

/// 머리 부분을 줄로 나눠 (첫 줄, 헤더들). 이어지는 줄(obs-fold)과 이상한 이름은 거절한다.
pub fn parse_head(raw: &[u8]) -> Result<(String, Headers), String> {
    let text = String::from_utf8_lossy(raw);
    let mut lines = text.split("\r\n");
    let first = lines.next().unwrap_or("").to_string();
    let mut hs = Headers::new();
    for l in lines.filter(|l| !l.is_empty()) {
        match l.split_once(':') {
            Some((k, v)) if is_token(k) => hs.push((k.to_ascii_lowercase(), v.trim().to_string())),
            _ => return Err(format!("헤더 줄 해석 실패: '{l}'")),
        }
    }
    Ok((first, hs))
}

/// 본문의 경계 (RFC 9112 6.3).
#[derive(Debug, PartialEq)]
pub enum Framing {
    Chunked,
    Length(usize),
    /// 연결이 닫힐 때까지
    Eof,
    /// 본문 없음
    Empty,
}

#[derive(Debug)]
enum ChunkState {
    Size,
    Data(usize),
    DataEnd,
    Trailer,
}

/// 받은 바이트를 조금씩 넣으면 본문 바이트를 조금씩 꺼내 주는 해석기.
#[derive(Debug)]
pub struct BodyDecoder {
    /// 아직 해석하지 않은 바이트. 본문이 끝난 뒤에 남은 것은 다음 메시지의 앞부분이다.
    pub raw: Vec<u8>,
    framing: Framing,
    chunk: ChunkState,
    done: bool,
}

/// chunk 크기 줄이 이보다 길면 거절한다
const MAX_CHUNK_LINE: usize = 1024;

impl BodyDecoder {
    pub fn new(framing: Framing, raw: Vec<u8>) -> Self {
        let done = matches!(framing, Framing::Empty | Framing::Length(0));
        Self { raw, framing, chunk: ChunkState::Size, done }
    }

    pub fn done(&self) -> bool {
        self.done
    }

    /// 지금 가진 바이트로 꺼낼 수 있는 본문을 `out`에 붙인다.
    pub fn decode(&mut self, out: &mut Vec<u8>) -> Result<(), String> {
        while !self.done {
            match &mut self.framing {
                Framing::Empty => self.done = true,
                Framing::Eof => {
                    out.append(&mut self.raw);
                    return Ok(());
                }
                Framing::Length(left) => {
                    let n = (*left).min(self.raw.len());
                    out.extend(self.raw.drain(..n));
                    *left -= n;
                    self.done = *left == 0;
                    return Ok(());
                }
                Framing::Chunked => {
                    if !self.chunk(out)? {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }

    /// chunked를 한 걸음 해석한다. 더 받아야 하면 false.
    fn chunk(&mut self, out: &mut Vec<u8>) -> Result<bool, String> {
        match self.chunk {
            ChunkState::Size => {
                let Some(line) = self.line()? else { return Ok(false) };
                let hex = line.split(';').next().unwrap_or("").trim();
                let ok = !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit());
                let size = usize::from_str_radix(hex, 16).ok().filter(|_| ok);
                let size = size.ok_or_else(|| format!("chunked 크기 줄 해석 실패: '{line}'"))?;
                self.chunk = if size == 0 { ChunkState::Trailer } else { ChunkState::Data(size) };
            }
            ChunkState::Data(left) => {
                if self.raw.is_empty() {
                    return Ok(false);
                }
                let n = left.min(self.raw.len());
                out.extend(self.raw.drain(..n));
                self.chunk = if left == n { ChunkState::DataEnd } else { ChunkState::Data(left - n) };
            }
            ChunkState::DataEnd => {
                if self.raw.len() < 2 {
                    return Ok(false);
                }
                if &self.raw[..2] != b"\r\n" {
                    return Err("chunked 데이터 뒤에 CRLF가 없음".into());
                }
                self.raw.drain(..2);
                self.chunk = ChunkState::Size;
            }
            ChunkState::Trailer => match self.line()? {
                None => return Ok(false),
                Some(l) => self.done = l.is_empty(), // 빈 줄 = 끝
            },
        }
        Ok(true)
    }

    fn line(&mut self) -> Result<Option<String>, String> {
        match find(&self.raw, b"\r\n") {
            Some(end) if end <= MAX_CHUNK_LINE => {
                let line = String::from_utf8_lossy(&self.raw[..end]).into_owned();
                self.raw.drain(..end + 2);
                Ok(Some(line))
            }
            None if self.raw.len() <= MAX_CHUNK_LINE => Ok(None),
            _ => Err("chunked 크기 줄이 너무 김".into()),
        }
    }

    /// 연결이 닫혔을 때: 경계가 "닫힐 때까지"면 정상 끝, 아니면 잘린 본문.
    pub fn finish_on_eof(&mut self) -> Result<(), String> {
        if matches!(self.framing, Framing::Eof) {
            self.done = true;
        }
        match self.done {
            true => Ok(()),
            false => Err("응답 본문이 끝나기 전에 연결이 끊김".into()),
        }
    }
}

/// 상태 코드의 이름.
pub fn reason(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Content Too Large",
        414 => "URI Too Long",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        417 => "Expectation Failed",
        418 => "I'm a teapot",
        422 => "Unprocessable Content",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        _ => "",
    }
}

/// 파일 이름의 확장자로 정하는 Content-Type.
pub fn content_type(path: &str) -> &'static str {
    let ext = path.rsplit(['/', '\\']).next().and_then(|n| n.rsplit_once('.')).map_or("", |(_, e)| e);
    match ext.to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "txt" | "log" | "bang" => "text/plain; charset=utf-8",
        "md" => "text/markdown; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        "json" | "map" => "application/json",
        "jsonl" => "application/jsonl",
        "webmanifest" => "application/manifest+json",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "wasm" => "application/wasm",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(framing: Framing, pieces: &[&str]) -> Result<(String, bool, String), String> {
        let mut d = BodyDecoder::new(framing, Vec::new());
        let mut out = Vec::new();
        for p in pieces {
            d.raw.extend_from_slice(p.as_bytes());
            d.decode(&mut out)?;
        }
        Ok((String::from_utf8(out).unwrap(), d.done(), String::from_utf8(d.raw).unwrap()))
    }

    #[test]
    fn decodes_bodies_in_any_split() {
        let wire = "5\r\nhello\r\n6;x=1\r\n world\r\n0\r\nT: 1\r\n\r\nNEXT";
        for cut in 0..wire.len() {
            let (a, b) = wire.split_at(cut);
            let want = ("hello world".to_string(), true, "NEXT".to_string());
            assert_eq!(run(Framing::Chunked, &[a, b]).unwrap(), want);
        }
        assert_eq!(run(Framing::Length(3), &["a", "bcd"]).unwrap(), ("abc".into(), true, "d".into()));
        for bad in ["+5\r\nhello\r\n", "\r\n", "5\r\nhelloX\r\n", "zz\r\n"] {
            assert!(run(Framing::Chunked, &[bad]).is_err(), "{bad:?}");
        }
        assert!(run(Framing::Chunked, &[&"1".repeat(2000)]).is_err());
    }

    #[test]
    fn heads_reject_smuggling_shapes() {
        let (first, hs) = parse_head(b"GET / HTTP/1.1\r\nHost: a\r\nX-A:  b c \r\n").unwrap();
        assert_eq!((first.as_str(), header(&hs, "X-a")), ("GET / HTTP/1.1", Some("b c")));
        for bad in ["A\r\n b: folded", "A\r\nname : v", "A\r\nnocolon", "A\r\n: v"] {
            assert!(parse_head(bad.as_bytes()).is_err(), "{bad:?}");
        }
        assert!(has_token(Some("Keep-Alive, Upgrade"), "upgrade"));
        assert!(check_header("X-A", "a\r\nB: c").is_err() && check_header("a b", "c").is_err());
    }
}
