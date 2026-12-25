//! 빌트인: 시간·난수·대기

use super::prelude::*;

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// 66: now_ms() → epoch millis
pub(crate) fn b_now_ms(_vm: &mut Vm, _args: Vec<VmValue>, _span: Span) -> Result<VmValue, RuntimeError> {
    Ok(VmValue::Int(now_ms()))
}

/// 67: random() → [0,1) float
pub(crate) fn b_random(_vm: &mut Vm, _args: Vec<VmValue>, _span: Span) -> Result<VmValue, RuntimeError> {
    Ok(VmValue::Float((next_u64() >> 11) as f64 / (1u64 << 53) as f64))
}

/// 68: random_int(lo, hi) → [lo, hi] 정수 (포함)
pub(crate) fn b_random_int(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let lo = int_of("random_int", &args[0], span)?;
    let hi = int_of("random_int", &args[1], span)?;
    if hi < lo {
        return Err(RuntimeError::new("random_int: hi >= lo 이어야 함", span));
    }
    // 범위가 2^64여도 넘치지 않고, 나머지 연산이 만드는 치우침도 없다
    let n = (hi as i128 - lo as i128 + 1) as u128;
    let limit = (1u128 << 64) / n * n;
    let r = loop {
        let r = next_u64() as u128;
        if r < limit {
            break r % n;
        }
    };
    Ok(VmValue::Int((lo as i128 + r as i128) as i64))
}

/// 112: sleep(ms) → nil  (현재 작업만 대기 — 탄력 풀이 다른 작업 처리)
pub(crate) fn b_sleep(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let ms = int_of("sleep", &args[0], span)?;
    if ms < 0 {
        return Err(RuntimeError::new(format!("sleep(): 음수 시간은 허용되지 않음: {ms}"), span));
    }
    crate::task::sleep(std::time::Duration::from_millis(ms as u64))?;
    Ok(VmValue::Nil)
}

// ── PRNG (xorshift64*, 운영체제 난수로 시드) ────────────────────────────────

fn next_u64() -> u64 {
    static STATE: OnceLock<Mutex<u64>> = OnceLock::new();
    let state = STATE.get_or_init(|| {
        let mut seed = [0u8; 8];
        if crate::digest::os_random(&mut seed).is_err() {
            seed = now_ms().to_le_bytes();
        }
        Mutex::new(u64::from_le_bytes(seed) | 1)
    });
    let mut s = state.lock().unwrap_or_else(|p| p.into_inner());
    *s ^= *s >> 12;
    *s ^= *s << 25;
    *s ^= *s >> 27;
    s.wrapping_mul(0x2545_f491_4f6c_dd1d)
}

// ── 날짜와 시각 ─────────────────────────────────────────────────────────────

const DAY: i64 = 86_400_000;
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/// 1970-01-01부터의 날 수 → (년, 월, 일). Howard Hinnant의 civil_from_days.
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m, doy - (153 * mp + 2) / 5 + 1)
}

/// (년, 월, 일) → 1970-01-01부터의 날 수. 없는 날짜면 None.
fn days_from_civil(y: i64, m: i64, d: i64) -> Option<i64> {
    if !(1..=12).contains(&m) || d < 1 || !(-9999..=9999).contains(&y) {
        return None;
    }
    let y2 = y - (m <= 2) as i64;
    let era = y2.div_euclid(400);
    let yoe = y2.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    (civil(days) == (y, m, d)).then_some(days)
}

/// "+09:00" "-0530" "Z" "UTC" → 분
fn parse_offset(s: &str) -> Option<i64> {
    if matches!(s, "Z" | "z" | "UTC" | "GMT") {
        return Some(0);
    }
    let (sign, rest) = match s.split_at_checked(1)? {
        ("+", r) => (1, r),
        ("-", r) => (-1, r),
        _ => return None,
    };
    let digits: String = rest.chars().filter(|&c| c != ':').collect();
    if !matches!(rest.len(), 2 | 4 | 5) || !digits.bytes().all(|b| b.is_ascii_digit()) || digits.len() == 3 {
        return None;
    }
    let h: i64 = digits[..2].parse().ok()?;
    let m: i64 = if digits.len() == 4 { digits[2..].parse().ok()? } else { 0 };
    (h < 24 && m < 60).then_some(sign * (h * 60 + m))
}

/// 시간대 인자 (생략하면 UTC).
fn offset_arg(name: &str, v: Option<&VmValue>, span: Span) -> Result<i64, RuntimeError> {
    match v {
        None | Some(VmValue::Nil) => Ok(0),
        Some(v) => {
            let s = str_arg(name, v, span)?;
            parse_offset(s).ok_or_else(|| {
                let msg = format!("{name}(): 시간대는 \"+09:00\" 꼴이어야 함, '{s}' 발견");
                RuntimeError::new(msg, span).with_kind(kind::ARGUMENT)
            })
        }
    }
}

fn unknown_code(name: &str, c: Option<char>, span: Span) -> RuntimeError {
    let c = c.map_or("%".to_string(), |c| format!("%{c}"));
    let msg = format!("{name}(): 알 수 없는 형식 '{c}' (가능: %Y %m %d %H %M %S %L %z %a %A %b %B %j %u %s %%)");
    RuntimeError::new(msg, span).with_kind(kind::ARGUMENT)
}

/// 74: format_time(ms[, 형식[, 시간대]]) → Str. 기본은 "%Y-%m-%d %H:%M:%S", UTC.
pub(crate) fn b_format_time(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let ms = int_of("format_time", &args[0], span)?;
    let fmt = match args.get(1) {
        None | Some(VmValue::Nil) => "%Y-%m-%d %H:%M:%S",
        Some(v) => str_arg("format_time", v, span)?,
    };
    let offset = offset_arg("format_time", args.get(2), span)?;
    format(ms, fmt, offset).map(VmValue::str).map_err(|c| unknown_code("format_time", c, span))
}

/// 시차는 분. 모르는 형식 글자면 그 글자를 돌려준다.
pub(crate) fn format(ms: i64, fmt: &str, offset: i64) -> Result<String, Option<char>> {
    let local = ms.saturating_add(offset * 60_000);
    let (days, t) = (local.div_euclid(DAY), local.rem_euclid(DAY));
    let (y, mo, d) = civil(days);
    let weekday = (days + 3).rem_euclid(7);
    let mut out = String::new();
    let mut it = fmt.chars();
    while let Some(c) = it.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let code = it.next();
        let piece = match code {
            Some('Y') => format!("{y:04}"),
            Some('m') => format!("{mo:02}"),
            Some('d') => format!("{d:02}"),
            Some('H') => format!("{:02}", t / 3_600_000),
            Some('M') => format!("{:02}", t / 60_000 % 60),
            Some('S') => format!("{:02}", t / 1000 % 60),
            Some('L') => format!("{:03}", t % 1000),
            Some('z') => {
                format!("{}{:02}:{:02}", if offset < 0 { '-' } else { '+' }, offset.abs() / 60, offset.abs() % 60)
            }
            Some('A') => DAYS[weekday as usize].to_string(),
            Some('a') => DAYS[weekday as usize][..3].to_string(),
            Some('B') => MONTHS[mo as usize - 1].to_string(),
            Some('b') => MONTHS[mo as usize - 1][..3].to_string(),
            Some('j') => format!("{:03}", days - days_from_civil(y, 1, 1).unwrap_or(days) + 1),
            Some('u') => (weekday + 1).to_string(),
            Some('s') => ms.div_euclid(1000).to_string(),
            Some('%') => "%".to_string(),
            c => return Err(c),
        };
        out.push_str(&piece);
    }
    Ok(out)
}

/// 읽는 중인 날짜·시각.
#[derive(Default)]
struct Moment {
    date: Option<(i64, i64, i64)>,
    ms: i64,
    offset: Option<i64>,
}

impl Moment {
    fn epoch(self, offset: i64) -> Option<i64> {
        let (y, m, d) = self.date.unwrap_or((1970, 1, 1));
        Some(days_from_civil(y, m, d)? * DAY + self.ms - self.offset.unwrap_or(offset) * 60_000)
    }
}

/// 앞에서부터 숫자를 읽는 커서.
struct Cursor<'a>(&'a str);

impl Cursor<'_> {
    /// 최대 n자리 수 (최소 한 자리).
    fn num(&mut self, max: usize) -> Option<i64> {
        let n = self.0.bytes().take(max).take_while(u8::is_ascii_digit).count();
        let v = self.0[..n].parse().ok()?;
        self.0 = &self.0[n..];
        Some(v)
    }

    /// 정확히 n자리 수.
    fn fixed(&mut self, n: usize) -> Option<i64> {
        let before = self.0.len();
        self.num(n).filter(|_| before - self.0.len() == n)
    }

    fn eat(&mut self, c: char) -> Option<()> {
        self.0 = self.0.strip_prefix(c)?;
        Some(())
    }

    fn within(v: i64, lo: i64, hi: i64) -> Option<i64> {
        (lo..=hi).contains(&v).then_some(v)
    }

    /// 이름표에서 이름(또는 앞 세 글자)을 읽어 순번을 돌려준다.
    fn name(&mut self, table: &[&str], full: bool) -> Option<i64> {
        let i = table.iter().position(|n| {
            let n = if full { n } else { &n[..3] };
            self.0.get(..n.len()).is_some_and(|p| p.eq_ignore_ascii_case(n))
        })?;
        self.0 = &self.0[if full { table[i].len() } else { 3 }..];
        Some(i as i64)
    }

    /// 소수점 아래 → 밀리초 (넘는 자리는 버린다).
    fn fraction(&mut self) -> Option<i64> {
        let n = self.0.bytes().take_while(u8::is_ascii_digit).count();
        let digits: String = self.0[..n].chars().chain("000".chars()).take(3).collect();
        self.0 = &self.0[n..];
        (n > 0).then(|| digits.parse().ok()).flatten()
    }

    fn offset(&mut self) -> Option<i64> {
        let n = match self.0.chars().next()? {
            'Z' | 'z' => 1,
            'U' | 'G' => 3,
            _ => 1 + self.0[1..].bytes().take(5).take_while(|b| b.is_ascii_digit() || *b == b':').count(),
        };
        let v = parse_offset(self.0.get(..n)?)?;
        self.0 = &self.0[n..];
        Some(v)
    }
}

/// ISO 8601: 2026-12-25 / 2026-12-25T10:11[:12[.345]][Z|+09:00] (T 대신 공백도 됨)
fn parse_iso(s: &str) -> Option<Moment> {
    let mut c = Cursor(s);
    let y = c.fixed(4)?;
    c.eat('-')?;
    let m = c.fixed(2)?;
    c.eat('-')?;
    let mut out = Moment { date: Some((y, m, c.fixed(2)?)), ..Moment::default() };
    if c.0.is_empty() {
        return Some(out);
    }
    c.eat('T').or_else(|| c.eat(' '))?;
    out.ms = Cursor::within(c.fixed(2)?, 0, 23)? * 3_600_000;
    c.eat(':')?;
    out.ms += Cursor::within(c.fixed(2)?, 0, 59)? * 60_000;
    if c.eat(':').is_some() {
        out.ms += Cursor::within(c.fixed(2)?, 0, 59)? * 1000;
        if c.eat('.').is_some() {
            out.ms += c.fraction()?;
        }
    }
    c.0 = c.0.trim_start();
    if !c.0.is_empty() {
        out.offset = Some(c.offset()?);
    }
    c.0.is_empty().then_some(out)
}

/// 형식대로 읽는다. Err = 형식 자체가 잘못됨, Ok(None) = 글이 형식과 맞지 않음.
fn parse_with(s: &str, fmt: &str, span: Span) -> Result<Option<Moment>, RuntimeError> {
    let mut c = Cursor(s);
    let mut out = Moment::default();
    let (mut y, mut m, mut d) = (1970, 1, 1);
    let mut it = fmt.chars();
    while let Some(f) = it.next() {
        if f.is_whitespace() {
            c.0 = c.0.trim_start();
            continue;
        }
        let ok = if f != '%' {
            c.eat(f)
        } else {
            let mut time = |v: Option<i64>, hi: i64, unit: i64| {
                out.ms += Cursor::within(v?, 0, hi)? * unit;
                Some(())
            };
            match it.next() {
                Some('Y') => c.fixed(4).map(|v| y = v),
                Some('m') => c.num(2).map(|v| m = v),
                Some('d') => c.num(2).map(|v| d = v),
                Some('H') => time(c.num(2), 23, 3_600_000),
                Some('M') => time(c.num(2), 59, 60_000),
                Some('S') => time(c.num(2), 59, 1000),
                Some('L') => time(c.fraction(), 999, 1),
                Some('b') => c.name(&MONTHS, false).map(|v| m = v + 1),
                Some('B') => c.name(&MONTHS, true).map(|v| m = v + 1),
                Some('a') => c.name(&DAYS, false).map(|_| ()),
                Some('A') => c.name(&DAYS, true).map(|_| ()),
                Some('z') => c.offset().map(|v| out.offset = Some(v)),
                Some('%') => c.eat('%'),
                other => return Err(unknown_code("parse_time", other, span)),
            }
        };
        if ok.is_none() {
            return Ok(None);
        }
    }
    out.date = Some((y, m, d));
    Ok(c.0.is_empty().then_some(out))
}

/// 154: parse_time(글[, 형식[, 시간대]]) → ms. 형식을 생략하면 ISO 8601. 글에 시간대가 없으면 셋째 인자(기본 UTC)로 본다.
pub(crate) fn b_parse_time(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    let s = str_arg("parse_time", &args[0], span)?;
    let offset = offset_arg("parse_time", args.get(2), span)?;
    let (moment, want) = match args.get(1) {
        None | Some(VmValue::Nil) => (parse_iso(s.trim()), "ISO 8601 (예: 2026-12-25T09:30:00+09:00)"),
        Some(f) => {
            let f = str_arg("parse_time", f, span)?;
            (parse_with(s.trim(), f, span)?, f)
        }
    };
    let ms = moment.and_then(|m| m.epoch(offset));
    ms.map(VmValue::Int).ok_or_else(|| {
        RuntimeError::new(format!("parse_time(): '{s}'이(가) 형식과 맞지 않음 — {want}"), span).with_kind(kind::VALUE)
    })
}
