//! 빌트인: 해시·부호화·암호용 난수 (Phase 70)

use super::prelude::*;
use crate::digest::{os_random, pbkdf2, Algo};

fn bytes(v: Vec<u8>) -> VmValue {
    VmValue::Bytes(Arc::new(v))
}

fn value_err(msg: String, span: Span) -> RuntimeError {
    RuntimeError::new(msg, span).with_kind(kind::VALUE)
}

fn algo(name: &str, v: &VmValue, span: Span) -> Result<Algo, RuntimeError> {
    let s = str_arg(name, v, span)?;
    Algo::parse(s).ok_or_else(|| {
        let msg = format!("{name}(): 알 수 없는 해시 '{s}' (가능: sha256, sha512, sha1, md5)");
        RuntimeError::new(msg, span).with_kind(kind::ARGUMENT)
    })
}

/// 145: hash(알고리즘, 데이터) → Bytes
pub(crate) fn b_hash(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    Ok(bytes(algo("hash", &args[0], span)?.hash(data_arg("hash", &args[1], span)?)))
}

/// 146: hmac(알고리즘, 키, 데이터) → Bytes
pub(crate) fn b_hmac(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let key = data_arg("hmac", &args[1], span)?;
    Ok(bytes(algo("hmac", &args[0], span)?.hmac(key, data_arg("hmac", &args[2], span)?)))
}

const STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// 147: base64_encode(데이터[, "url"]) → Str. "url"이면 URL에 안전한 글자를 쓰고 끝의 =를 뺀다.
pub(crate) fn b_base64_encode(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let data = data_arg("base64_encode", &args[0], span)?;
    let url = match args.get(1) {
        None | Some(VmValue::Nil) => false,
        Some(VmValue::Str(s)) if s.as_str() == "url" => true,
        Some(other) => {
            let msg = format!("base64_encode(): 둘째 인자는 \"url\"이어야 함, {other} 발견");
            return Err(RuntimeError::new(msg, span).with_kind(kind::ARGUMENT));
        }
    };
    Ok(VmValue::str(base64(data, url)))
}

pub(crate) fn base64(data: &[u8], url: bool) -> String {
    let table = if url { URL } else { STD };
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as usize) << 16 | (*c.get(1).unwrap_or(&0) as usize) << 8 | *c.get(2).unwrap_or(&0) as usize;
        for i in 0..4 {
            if i <= c.len() {
                out.push(table[n >> (18 - 6 * i) & 63] as char);
            } else if !url {
                out.push('=');
            }
        }
    }
    out
}

/// 148: base64_decode(s) → Bytes. 두 글자표를 모두 받고, 공백과 끝의 =는 없어도 있어도 된다.
pub(crate) fn b_base64_decode(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let s = str_arg("base64_decode", &args[0], span)?;
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits, mut count, mut ended) = (0u32, 0, 0usize, false);
    for c in s.bytes().filter(|c| !c.is_ascii_whitespace()) {
        let v = match c {
            b'=' => {
                ended = true;
                continue;
            }
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => 255,
        };
        if v == 255 || ended {
            return Err(value_err("base64_decode(): base64 형식이 아님".into(), span));
        }
        count += 1;
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    if count % 4 == 1 {
        return Err(value_err("base64_decode(): 길이가 맞지 않음 (글자가 빠졌을 수 있음)".into(), span));
    }
    Ok(bytes(out))
}

/// URL에 그대로 쓸 수 있는 글자(RFC 3986 unreserved)만 남기고 %XX로 바꾼다.
pub(crate) fn percent(s: &str, out: &mut String) {
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
}

/// 149: url_encode(문자열 | 맵) → Str. 맵이면 쿼리 문자열 "a=1&b=2"를 만든다 (nil인 값은 뺀다).
pub(crate) fn b_url_encode(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let mut out = String::new();
    match &args[0] {
        VmValue::Str(s) => percent(s, &mut out),
        VmValue::Map(m) => {
            for (k, v) in m.iter() {
                let one = match v {
                    VmValue::Nil => continue,
                    VmValue::List(items) => &items[..],
                    v => std::slice::from_ref(v),
                };
                for v in one {
                    if !matches!(v, VmValue::Str(_) | VmValue::Int(_) | VmValue::Float(_) | VmValue::Bool(_)) {
                        let msg =
                            format!("url_encode(): '{k}'의 값은 문자열·수·참거짓이어야 함, {} 발견", v.type_name());
                        return Err(RuntimeError::new(msg, span).with_kind(kind::ARGUMENT));
                    }
                    if !out.is_empty() {
                        out.push('&');
                    }
                    percent(&k.to_string(), &mut out);
                    out.push('=');
                    percent(&v.to_string(), &mut out);
                }
            }
        }
        other => {
            let msg = format!("url_encode(): 문자열이나 Map이 필요함, {} 발견", other.type_name());
            return Err(RuntimeError::new(msg, span).with_kind(kind::ARGUMENT));
        }
    }
    Ok(VmValue::str(out))
}

/// %XX를 푼다. plus면 `+`를 공백으로 본다 (쿼리 문자열).
pub(crate) fn unpercent(s: &str, plus: bool) -> Result<String, String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let hex = b.get(i + 1..i + 3).filter(|h| h.iter().all(u8::is_ascii_hexdigit));
                let n = hex.and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
                out.push(n.ok_or_else(|| format!("잘못된 % 표기: '{s}'"))?);
                i += 3;
                continue;
            }
            b'+' if plus => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8(out).map_err(|_| format!("푼 결과가 UTF-8이 아님: '{s}'"))
}

/// 쿼리 문자열 → 맵. 같은 이름이 여러 번 나오면 마지막 것을 쓴다.
pub(crate) fn parse_query(q: &str) -> Result<OrderedMap<VmValue>, String> {
    let mut m = OrderedMap::new();
    for part in q.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = part.split_once('=').unwrap_or((part, ""));
        m.insert(unpercent(k, true)?, VmValue::str(unpercent(v, true)?));
    }
    Ok(m)
}

/// 150: url_decode(s) → Str
pub(crate) fn b_url_decode(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let s = str_arg("url_decode", &args[0], span)?;
    unpercent(s, false).map(VmValue::str).map_err(|e| value_err(format!("url_decode(): {e}"), span))
}

/// 151: url_parse(url) → {scheme, host, port, path, query, fragment}. 없는 부분은 nil (path는 "", query는 {}).
pub(crate) fn b_url_parse(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let url = str_arg("url_parse", &args[0], span)?;
    let bad = |m: String| value_err(format!("url_parse('{url}'): {m}"), span);
    let text = |s: Option<&str>| s.map_or(VmValue::Nil, VmValue::str);
    let (rest, fragment) = url.split_once('#').map_or((url, None), |(a, b)| (a, Some(b)));
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut m = OrderedMap::new();
    let (path, port) = match rest.split_once("://") {
        Some((scheme, rest)) => {
            let slash = rest.find('/').unwrap_or(rest.len());
            let (authority, path) = rest.split_at(slash);
            let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
            // [::1]:80 — 대괄호 안의 :는 포트가 아니다
            let colon = host.rfind(':').filter(|&i| !host[i..].contains(']'));
            let (host, port) = colon.map_or((host, None), |i| (&host[..i], Some(&host[i + 1..])));
            let scheme = scheme.to_ascii_lowercase();
            let port = match port {
                Some(p) => Some(p.parse::<u16>().map_err(|_| bad(format!("잘못된 포트 '{p}'")))?),
                None => match scheme.as_str() {
                    "http" | "ws" => Some(80),
                    "https" | "wss" => Some(443),
                    _ => None,
                },
            };
            m.insert("scheme", VmValue::str(scheme));
            m.insert("host", VmValue::str(host.trim_matches(['[', ']']).to_ascii_lowercase()));
            (path, port)
        }
        None => {
            m.insert("scheme", VmValue::Nil);
            m.insert("host", VmValue::Nil);
            (rest, None)
        }
    };
    m.insert("port", port.map_or(VmValue::Nil, |p| VmValue::Int(p as i64)));
    m.insert("path", VmValue::str(unpercent(path, false).map_err(bad)?));
    m.insert("query", VmValue::map(parse_query(query).map_err(bad)?));
    m.insert("fragment", text(fragment));
    Ok(VmValue::map(m))
}

/// 암호용 난수 n바이트.
fn secure(name: &str, n: usize, span: Span) -> Result<Vec<u8>, RuntimeError> {
    let mut buf = vec![0; n];
    os_random(&mut buf).map_err(|e| RuntimeError::new(format!("{name}(): 난수를 얻지 못함: {e}"), span))?;
    Ok(buf)
}

/// 152: random_bytes(n) → Bytes (운영체제의 암호용 난수 — 토큰·키에 쓴다)
pub(crate) fn b_random_bytes(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    match int_of("random_bytes", &args[0], span)? {
        n @ 0..=0x1000_0000 => secure("random_bytes", n as usize, span).map(bytes),
        n => {
            let msg = format!("random_bytes(): 0~268435456바이트여야 함, {n} 발견");
            Err(RuntimeError::new(msg, span).with_kind(kind::ARGUMENT))
        }
    }
}

/// 153: uuid([버전]) → Str. 4(기본) = 무작위, 7 = 만든 시각 순으로 정렬된다 (DB 키에 알맞음).
pub(crate) fn b_uuid(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let mut b = secure("uuid", 16, span)?;
    let version = match args.first() {
        None => 4,
        Some(v) => int_of("uuid", v, span)?,
    };
    match version {
        4 => {}
        7 => b[..6].copy_from_slice(&super::time::now_ms().to_be_bytes()[2..]),
        v => {
            let msg = format!("uuid(): 버전은 4나 7이어야 함, {v} 발견");
            return Err(RuntimeError::new(msg, span).with_kind(kind::ARGUMENT));
        }
    }
    b[6] = b[6] & 0x0f | (version as u8) << 4;
    b[8] = b[8] & 0x3f | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(VmValue::str(format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])))
}

/// 저장하는 모양: `pbkdf2_sha256$반복$소금$해시` (Django와 같은 형식이라 옮겨 올 수 있다)
const SCHEME: &str = "pbkdf2_sha256";
const MAX_ROUNDS: i64 = 100_000_000;

fn derive(password: &VmValue, name: &str, salt: &str, rounds: u32, span: Span) -> Result<String, RuntimeError> {
    let password = data_arg(name, password, span)?;
    Ok(base64(&pbkdf2(password, salt.as_bytes(), rounds, crate::task::check_cancel)?, false))
}

/// 171: password_hash(암호[, 반복]) → Str. 소금과 반복 수가 함께 들어 있어 그대로 저장한다.
pub(crate) fn b_password_hash(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let rounds = match args.get(1) {
        None | Some(VmValue::Nil) => 600_000,
        Some(v) => match int_of("password_hash", v, span)? {
            n @ 1000..=MAX_ROUNDS => n as u32,
            n => {
                let msg = format!("password_hash(): 반복은 1000~{MAX_ROUNDS}이어야 함, {n} 발견");
                return Err(RuntimeError::new(msg, span).with_kind(kind::ARGUMENT));
            }
        },
    };
    let salt = base64(&secure("password_hash", 16, span)?, true);
    let hash = derive(&args[0], "password_hash", &salt, rounds, span)?;
    Ok(VmValue::str(format!("{SCHEME}${rounds}${salt}${hash}")))
}

/// 172: password_verify(암호, 저장한 글) → Bool. 비교에 걸리는 시간은 어디가 다른지와 무관하다.
pub(crate) fn b_password_verify(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let stored = str_arg("password_verify", &args[1], span)?;
    let mut parts = stored.split('$');
    let (Some(SCHEME), Some(rounds), Some(salt), Some(want), None) =
        (parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(value_err("password_verify(): password_hash로 만든 글이 아님".into(), span));
    };
    let Some(rounds) = rounds.parse().ok().filter(|n| (1..=MAX_ROUNDS as u32).contains(n)) else {
        return Err(value_err("password_verify(): 반복 수를 읽을 수 없음".into(), span));
    };
    let got = derive(&args[0], "password_verify", salt, rounds, span)?;
    let same = got.len() == want.len() && got.bytes().zip(want.bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0;
    Ok(VmValue::Bool(same))
}
