//! JavaScript semantics needed for byte parity with the TypeScript original.
//!
//! Strings: JS counts UTF-16 code units. Slicing can split a surrogate pair; Rust strings cannot hold
//! a lone surrogate, so a lone half is stored as a private-use sentinel (U+F0000 + offset). Text output
//! turns sentinels into U+FFFD (what Node writes), JSON output turns them into `\udXXX` escapes.

use serde_json::Value;

// Plane 16 private use (U+10F000..U+10F7FF); Plane 15 is avoided because Nerd Font icons live there.
const SENTINEL_BASE: u32 = 0x10F000;

fn sentinel(unit: u16) -> char {
    char::from_u32(SENTINEL_BASE + (unit as u32 - 0xD800)).unwrap()
}

fn sentinel_unit(c: char) -> Option<u16> {
    let v = c as u32;
    if (SENTINEL_BASE..SENTINEL_BASE + 0x800).contains(&v) {
        Some((v - SENTINEL_BASE + 0xD800) as u16)
    } else {
        None
    }
}

/// UTF-16 code units of a (sentinel-aware) string.
pub fn units(s: &str) -> Vec<u16> {
    let mut out = Vec::with_capacity(s.len());
    for c in s.chars() {
        if let Some(u) = sentinel_unit(c) {
            out.push(u);
        } else {
            let mut buf = [0u16; 2];
            out.extend_from_slice(c.encode_utf16(&mut buf));
        }
    }
    out
}

/// Build a string from UTF-16 units, keeping lone surrogates as sentinels.
pub fn from_units(u: &[u16]) -> String {
    let mut out = String::with_capacity(u.len());
    for r in char::decode_utf16(u.iter().copied()) {
        match r {
            Ok(c) => out.push(c),
            Err(e) => out.push(sentinel(e.unpaired_surrogate())),
        }
    }
    out
}

/// `s.length`
pub fn len(s: &str) -> usize {
    if s.is_ascii() {
        return s.len();
    }
    s.chars()
        .map(|c| if sentinel_unit(c).is_some() { 1 } else { c.len_utf16() })
        .sum()
}

fn rel(i: i64, len: usize) -> usize {
    if i < 0 {
        (len as i64 + i).max(0) as usize
    } else {
        (i as usize).min(len)
    }
}

/// `s.slice(start, end)`
pub fn slice(s: &str, start: i64, end: Option<i64>) -> String {
    if s.is_ascii() {
        let l = s.len();
        let a = rel(start, l);
        let b = end.map(|e| rel(e, l)).unwrap_or(l);
        return if a < b { s[a..b].to_string() } else { String::new() };
    }
    let u = units(s);
    let l = u.len();
    let a = rel(start, l);
    let b = end.map(|e| rel(e, l)).unwrap_or(l);
    if a < b { from_units(&u[a..b]) } else { String::new() }
}

/// `s.slice(0, n)` with a non-negative n.
pub fn head(s: &str, n: usize) -> String {
    if s.is_ascii() {
        return s[..n.min(s.len())].to_string();
    }
    slice(s, 0, Some(n as i64))
}

/// `s.padEnd(n)` with spaces.
pub fn pad_end(s: &str, n: usize) -> String {
    let l = len(s);
    if l >= n { s.to_string() } else { format!("{s}{}", " ".repeat(n - l)) }
}

/// `s.padStart(n)` with spaces.
pub fn pad_start(s: &str, n: usize) -> String {
    let l = len(s);
    if l >= n { s.to_string() } else { format!("{}{s}", " ".repeat(n - l)) }
}

/// JS whitespace for `trim` and `\s`: Unicode White_Space plus U+FEFF.
pub fn is_js_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{FEFF}'
}

pub fn trim(s: &str) -> &str {
    s.trim_matches(is_js_space)
}
pub fn trim_start(s: &str) -> &str {
    s.trim_start_matches(is_js_space)
}
pub fn trim_end(s: &str) -> &str {
    s.trim_end_matches(is_js_space)
}

/// Collapse runs of JS whitespace to one space (`replace(/\s+/g, ' ')`).
pub fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_ws = false;
    for c in s.chars() {
        if is_js_space(c) {
            if !in_ws {
                out.push(' ');
                in_ws = true;
            }
        } else {
            out.push(c);
            in_ws = false;
        }
    }
    out
}

pub fn to_lower(s: &str) -> String {
    if s.is_ascii() { s.to_ascii_lowercase() } else { s.to_lowercase() }
}
pub fn to_upper(s: &str) -> String {
    if s.is_ascii() { s.to_ascii_uppercase() } else { s.to_uppercase() }
}

/// `s.charAt(0).toUpperCase() + s.slice(1)`
pub fn capitalize(s: &str) -> String {
    let u = units(s);
    if u.is_empty() {
        return String::new();
    }
    format!("{}{}", to_upper(&from_units(&u[..1])), from_units(&u[1..]))
}

/// `a.indexOf(b)` in UTF-16 units, or None.
pub fn index_of(a: &str, b: &str) -> Option<usize> {
    if a.is_ascii() && b.is_ascii() {
        return a.find(b);
    }
    let (ua, ub) = (units(a), units(b));
    if ub.is_empty() {
        return Some(0);
    }
    ua.windows(ub.len()).position(|w| w == ub.as_slice())
}

/// Text written by Node to a file or stdout: lone surrogates become U+FFFD.
pub fn to_output(s: &str) -> std::borrow::Cow<'_, str> {
    if s.chars().any(|c| sentinel_unit(c).is_some()) {
        std::borrow::Cow::Owned(
            s.chars().map(|c| if sentinel_unit(c).is_some() { '\u{FFFD}' } else { c }).collect(),
        )
    } else {
        std::borrow::Cow::Borrowed(s)
    }
}

/// `String.prototype.split` with a single-char separator never returns fewer than one element; same as Rust.
/// `text.split('\n')`
pub fn lines(s: &str) -> std::str::Split<'_, char> {
    s.split('\n')
}

// ── Numbers ───────────────────────────────────────────────────────────────────

/// `String(n)`
pub fn num(n: f64) -> String {
    let mut b = ryu_js::Buffer::new();
    b.format(n).to_string()
}

/// Integer-ish display for counts held as usize.
pub fn int(n: usize) -> String {
    n.to_string()
}

/// `n.toLocaleString()` in en-US.
pub fn locale(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n.is_infinite() {
        return if n > 0.0 { "∞".into() } else { "-∞".into() };
    }
    let neg = n < 0.0;
    let a = n.abs();
    // Max 3 fraction digits, rounded half away from zero (ICU default for en-US is half-even, but
    // the inputs here are integers; keep it simple and exact for integers).
    let rounded = (a * 1000.0).round() / 1000.0;
    let int_part = rounded.trunc();
    let frac = rounded - int_part;
    let int_str = format!("{:.0}", int_part);
    let mut grouped = String::new();
    let bytes = int_str.as_bytes();
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(*b as char);
    }
    if frac > 0.0 {
        let f = format!("{:.3}", frac);
        let f = f.trim_start_matches('0').trim_end_matches('0');
        grouped.push_str(f);
    }
    if neg && rounded != 0.0 { format!("-{grouped}") } else { grouped }
}

pub fn locale_int(n: u64) -> String {
    locale(n as f64)
}

/// `n.toFixed(d)` for small d.
pub fn to_fixed(n: f64, d: usize) -> String {
    if !n.is_finite() {
        return num(n);
    }
    // JS toFixed uses the exact binary value; Rust's formatting does the same (round-half-even on exact ties of the decimal expansion).
    format!("{:.*}", d, n)
}

/// `parseInt(s, 10)`
pub fn parse_int(s: &str) -> f64 {
    let t = trim_start(s);
    let mut chars = t.chars().peekable();
    let mut sign = 1.0;
    if let Some(&c) = chars.peek() {
        if c == '-' || c == '+' {
            if c == '-' {
                sign = -1.0;
            }
            chars.next();
        }
    }
    let digits: String = chars.take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return f64::NAN;
    }
    sign * digits.parse::<f64>().unwrap_or(f64::NAN)
}

/// `Math.round`
pub fn round(n: f64) -> f64 {
    (n + 0.5).floor()
}

// ── JSON ──────────────────────────────────────────────────────────────────────

fn escape_into(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        if let Some(u) = sentinel_unit(c) {
            out.push_str(&format!("\\u{:04x}", u));
            continue;
        }
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

pub fn quote(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    escape_into(&mut o, s);
    o
}

fn number_json(n: &serde_json::Number) -> String {
    if let Some(i) = n.as_i64() {
        if (i as f64) as i64 == i && i.unsigned_abs() < (1u64 << 53) {
            return i.to_string();
        }
    }
    let f = n.as_f64().unwrap_or(f64::NAN);
    if f.is_finite() { num(f) } else { "null".into() }
}

fn write_value(out: &mut String, v: &Value, indent: Option<usize>, depth: usize) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&number_json(n)),
        Value::String(s) => escape_into(out, s),
        Value::Array(a) => {
            if a.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if let Some(w) = indent {
                    out.push('\n');
                    out.push_str(&" ".repeat(w * (depth + 1)));
                }
                write_value(out, item, indent, depth + 1);
            }
            if let Some(w) = indent {
                out.push('\n');
                out.push_str(&" ".repeat(w * depth));
            }
            out.push(']');
        }
        Value::Object(m) => {
            if m.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (k, item)) in m.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if let Some(w) = indent {
                    out.push('\n');
                    out.push_str(&" ".repeat(w * (depth + 1)));
                }
                escape_into(out, k);
                out.push(':');
                if indent.is_some() {
                    out.push(' ');
                }
                write_value(out, item, indent, depth + 1);
            }
            if let Some(w) = indent {
                out.push('\n');
                out.push_str(&" ".repeat(w * depth));
            }
            out.push('}');
        }
    }
}

/// `JSON.stringify(v)`
pub fn stringify(v: &Value) -> String {
    let mut o = String::new();
    write_value(&mut o, v, None, 0);
    o
}

/// `JSON.stringify(v, null, 2)`
pub fn stringify_pretty(v: &Value) -> String {
    let mut o = String::new();
    write_value(&mut o, v, Some(2), 0);
    o
}

/// `JSON.parse(text)` (numbers kept as serde_json numbers; f64 view via `as_f64`).
pub fn parse(text: &str) -> Option<Value> {
    serde_json::from_str(text).ok()
}

/// Truthiness of a JSON value.
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0 && !f.is_nan()).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// Value as a non-empty-or-empty str if it is a JSON string.
pub fn as_str(v: Option<&Value>) -> Option<&str> {
    v.and_then(|x| x.as_str())
}

/// `typeof v === 'string' && v` -> non-empty string.
pub fn str_nonempty(v: Option<&Value>) -> Option<&str> {
    as_str(v).filter(|s| !s.is_empty())
}

pub fn as_num(v: Option<&Value>) -> Option<f64> {
    v.and_then(|x| x.as_f64())
}

pub fn is_obj(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Object(_)))
}

// ── Dates ─────────────────────────────────────────────────────────────────────

/// A JS `Date`: milliseconds since the epoch, NaN when invalid.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct Date(pub f64);

const MAX_MS: f64 = 8.64e15;

impl Date {
    pub fn from_ms(ms: f64) -> Date {
        if !ms.is_finite() || ms.abs() > MAX_MS {
            Date(f64::NAN)
        } else {
            Date(ms.trunc() + 0.0)
        }
    }
    pub fn invalid() -> Date {
        Date(f64::NAN)
    }
    pub fn now() -> Date {
        let d = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as f64)
            .unwrap_or(0.0);
        Date(d)
    }
    /// Node builds stat dates as `new Date(Math.round(sec * 1e3 + nsec / 1e6))`.
    pub fn from_system(t: std::time::SystemTime) -> Date {
        let ms = match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_secs() as f64 * 1e3 + d.subsec_nanos() as f64 / 1e6,
            Err(e) => -(e.duration().as_secs() as f64 * 1e3 + e.duration().subsec_nanos() as f64 / 1e6),
        };
        Date(round(ms))
    }
    pub fn ms_f64(t: std::time::SystemTime) -> f64 {
        match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_secs() as f64 * 1e3 + d.subsec_nanos() as f64 / 1e6,
            Err(e) => -(e.duration().as_secs() as f64 * 1e3 + e.duration().subsec_nanos() as f64 / 1e6),
        }
    }
    pub fn is_valid(&self) -> bool {
        !self.0.is_nan()
    }
    pub fn ms(&self) -> f64 {
        self.0
    }
    /// `toISOString()`; None where JS would throw.
    pub fn iso(&self) -> Option<String> {
        if !self.is_valid() {
            return None;
        }
        let ms = self.0 as i64;
        let days = ms.div_euclid(86_400_000);
        let rem = ms.rem_euclid(86_400_000);
        let (y, m, d) = civil_from_days(days);
        let h = rem / 3_600_000;
        let mi = (rem % 3_600_000) / 60_000;
        let s = (rem % 60_000) / 1000;
        let f = rem % 1000;
        let year = if (0..=9999).contains(&y) {
            format!("{:04}", y)
        } else if y < 0 {
            format!("-{:06}", -y)
        } else {
            format!("+{:06}", y)
        };
        Some(format!("{year}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{f:03}Z"))
    }
    /// `JSON.stringify(date)`: ISO string or null.
    pub fn to_json(&self) -> Value {
        match self.iso() {
            Some(s) => Value::String(s),
            None => Value::Null,
        }
    }
}

pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn utc_ms(y: i64, mo: u32, d: u32, h: u32, mi: u32, s: u32, ms: f64) -> f64 {
    let days = days_from_civil(y, mo, d) as f64;
    days * 86_400_000.0 + (h as f64) * 3_600_000.0 + (mi as f64) * 60_000.0 + (s as f64) * 1000.0 + ms
}

/// Local wall time to epoch ms using the system time zone (as V8 does).
fn local_ms(y: i64, mo: u32, d: u32, h: u32, mi: u32, s: u32, ms: f64) -> f64 {
    use jiff::civil::DateTime;
    let Ok(dt) = DateTime::new(y as i16, mo as i8, d as i8, h as i8, mi as i8, s as i8, 0) else {
        return f64::NAN;
    };
    let tz = jiff::tz::TimeZone::system();
    match tz.to_ambiguous_zoned(dt).compatible() {
        Ok(z) => z.timestamp().as_millisecond() as f64 + ms,
        Err(_) => f64::NAN,
    }
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 { 29 } else { 28 }
        }
    }
}

struct Cur<'a> {
    b: &'a [u8],
    i: usize,
}
impl Cur<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }
    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn digits(&mut self, n: usize) -> Option<u32> {
        if self.i + n > self.b.len() {
            return None;
        }
        let mut v = 0u32;
        for k in 0..n {
            let c = self.b[self.i + k];
            if !c.is_ascii_digit() {
                return None;
            }
            v = v * 10 + (c - b'0') as u32;
        }
        self.i += n;
        Some(v)
    }
    fn done(&self) -> bool {
        self.i >= self.b.len()
    }
}

/// V8 ES5 ISO format; None if the string is not in that format.
fn parse_iso(s: &str) -> Option<f64> {
    let mut c = Cur { b: s.as_bytes(), i: 0 };
    let year: i64 = if c.peek() == Some(b'+') || c.peek() == Some(b'-') {
        let neg = c.peek() == Some(b'-');
        c.i += 1;
        let v = c.digits(6)? as i64;
        if neg && v == 0 {
            return Some(f64::NAN);
        }
        if neg { -v } else { v }
    } else {
        c.digits(4)? as i64
    };
    let mut mo = 1;
    let mut d = 1;
    if c.eat(b'-') {
        mo = c.digits(2)?;
        if c.eat(b'-') {
            d = c.digits(2)?;
        }
    }
    if !(1..=12).contains(&mo) || d < 1 || d > days_in_month(year, mo) {
        return Some(f64::NAN);
    }
    if c.done() {
        return Some(utc_ms(year, mo, d, 0, 0, 0, 0.0));
    }
    if !c.eat(b'T') {
        return None;
    }
    let h = c.digits(2)?;
    if !c.eat(b':') {
        return None;
    }
    let mi = c.digits(2)?;
    let mut sec = 0;
    let mut ms = 0.0;
    if c.eat(b':') {
        sec = c.digits(2)?;
        if c.eat(b'.') {
            let start = c.i;
            while c.peek().is_some_and(|b| b.is_ascii_digit()) {
                c.i += 1;
            }
            if c.i == start {
                return None;
            }
            let frac = &s[start..c.i];
            let f3: String = frac.chars().chain("000".chars()).take(3).collect();
            ms = f3.parse::<f64>().ok()?;
        }
    }
    if h > 24 || mi > 59 || sec > 59 || (h == 24 && (mi > 0 || sec > 0 || ms > 0.0)) {
        return Some(f64::NAN);
    }
    if c.done() {
        return Some(if h == 24 {
            local_ms(year, mo, d, 0, mi, sec, ms) + 86_400_000.0
        } else {
            local_ms(year, mo, d, h, mi, sec, ms)
        });
    }
    let off_min: i64 = if c.eat(b'Z') {
        0
    } else if c.peek() == Some(b'+') || c.peek() == Some(b'-') {
        let neg = c.peek() == Some(b'-');
        c.i += 1;
        let oh = c.digits(2)? as i64;
        if !c.eat(b':') {
            return None;
        }
        let om = c.digits(2)? as i64;
        let v = oh * 60 + om;
        if neg { -v } else { v }
    } else {
        return None;
    };
    if !c.done() {
        return None;
    }
    Some(utc_ms(year, mo, d, h, mi, sec, ms) - (off_min as f64) * 60_000.0)
}

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/// Subset of V8's legacy date parser: `YYYY-MM-DD HH:MM[:SS[.fff]]` and `YYYY/MM/DD ...` (local time unless a
/// zone follows), RFC 2822 style `[Day,] DD Mon YYYY HH:MM:SS GMT|+HHMM`, `Mon DD, YYYY HH:MM:SS`.
fn parse_legacy(s: &str) -> f64 {
    let t = trim(s);
    let re = regex_lite_legacy();
    if let Some(c) = re.0.captures(t) {
        let y: i64 = c[1].parse().unwrap_or(0);
        let mo: u32 = c[2].parse().unwrap_or(0);
        let d: u32 = c[3].parse().unwrap_or(0);
        let h: u32 = c.get(4).map(|m| m.as_str().parse().unwrap_or(0)).unwrap_or(0);
        let mi: u32 = c.get(5).map(|m| m.as_str().parse().unwrap_or(0)).unwrap_or(0);
        let sec: u32 = c.get(6).map(|m| m.as_str().parse().unwrap_or(0)).unwrap_or(0);
        let ms: f64 = c
            .get(7)
            .map(|m| m.as_str().chars().chain("000".chars()).take(3).collect::<String>().parse().unwrap_or(0.0))
            .unwrap_or(0.0);
        if !(1..=12).contains(&mo) || d < 1 || d > days_in_month(y, mo) || h > 24 || mi > 59 || sec > 59 {
            return f64::NAN;
        }
        if h == 24 && (mi > 0 || sec > 0 || ms > 0.0) {
            return f64::NAN;
        }
        let (h, extra) = if h == 24 { (0, 86_400_000.0) } else { (h, 0.0) };
        return extra
            + match c.get(8).map(|m| m.as_str()) {
                Some(z) => match zone_minutes(z) {
                    Some(off) => utc_ms(y, mo, d, h, mi, sec, ms) - off as f64 * 60_000.0,
                    None => f64::NAN,
                },
                None => local_ms(y, mo, d, h, mi, sec, ms),
            };
    }
    if let Some(c) = re.1.captures(t) {
        // DD Mon YYYY [HH:MM[:SS]] [zone]
        let d: u32 = c[1].parse().unwrap_or(0);
        let Some(mo) = month_index(&c[2]) else { return f64::NAN };
        let y: i64 = c[3].parse().unwrap_or(0);
        return finish_legacy(y, mo, d, c.get(4), c.get(5), c.get(6), c.get(7));
    }
    if let Some(c) = re.2.captures(t) {
        // Mon DD[,] YYYY [HH:MM[:SS]] [zone]
        let Some(mo) = month_index(&c[1]) else { return f64::NAN };
        let d: u32 = c[2].parse().unwrap_or(0);
        let y: i64 = c[3].parse().unwrap_or(0);
        return finish_legacy(y, mo, d, c.get(4), c.get(5), c.get(6), c.get(7));
    }
    f64::NAN
}

fn finish_legacy(
    y: i64,
    mo: u32,
    d: u32,
    h: Option<regex::Match>,
    mi: Option<regex::Match>,
    s: Option<regex::Match>,
    z: Option<regex::Match>,
) -> f64 {
    let p = |m: Option<regex::Match>| m.map(|m| m.as_str().parse::<u32>().unwrap_or(0)).unwrap_or(0);
    let (h, mi, s) = (p(h), p(mi), p(s));
    if d < 1 || d > days_in_month(y, mo) || h > 24 || mi > 59 || s > 59 || (h == 24 && (mi > 0 || s > 0)) {
        return f64::NAN;
    }
    let (h, extra) = if h == 24 { (0, 86_400_000.0) } else { (h, 0.0) };
    extra
        + match z.map(|m| m.as_str()) {
            Some(z) => match zone_minutes(z) {
                Some(off) => utc_ms(y, mo, d, h, mi, s, 0.0) - off as f64 * 60_000.0,
                None => f64::NAN,
            },
            None => local_ms(y, mo, d, h, mi, s, 0.0),
        }
}

fn month_index(name: &str) -> Option<u32> {
    let l = name.to_ascii_lowercase();
    MONTHS.iter().position(|m| l.starts_with(m)).map(|i| i as u32 + 1)
}

fn zone_minutes(z: &str) -> Option<i64> {
    let z = z.trim();
    let u = z.to_ascii_uppercase();
    if u == "Z" || u == "UTC" || u == "GMT" || u == "UT" {
        return Some(0);
    }
    let rest = u.trim_start_matches("UTC").trim_start_matches("GMT");
    let (neg, digits) = match rest.as_bytes().first() {
        Some(b'+') => (false, &rest[1..]),
        Some(b'-') => (true, &rest[1..]),
        _ => return None,
    };
    let digits: String = digits.chars().filter(|c| *c != ':').collect();
    let v = match digits.len() {
        1 | 2 => digits.parse::<i64>().ok()? * 60,
        3 | 4 => {
            let n = digits.parse::<i64>().ok()?;
            (n / 100) * 60 + n % 100
        }
        _ => return None,
    };
    Some(if neg { -v } else { v })
}

fn regex_lite_legacy() -> &'static (regex::Regex, regex::Regex, regex::Regex) {
    use std::sync::OnceLock;
    static R: OnceLock<(regex::Regex, regex::Regex, regex::Regex)> = OnceLock::new();
    R.get_or_init(|| {
        let zone = r"(?:\s*(Z|UTC|GMT|UT|(?:UTC|GMT)?[+-]\d{1,2}(?::?\d{2})?))?";
        (
            regex::Regex::new(&format!(
                r"(?i)^(\d{{4}})[-/](\d{{1,2}})[-/](\d{{1,2}})(?:[ T](\d{{1,2}}):(\d{{2}})(?::(\d{{2}})(?:\.(\d+))?)?)?{zone}$"
            ))
            .unwrap(),
            regex::Regex::new(&format!(
                r"(?i)^(?:[a-z]+,?\s+)?(\d{{1,2}})\s+([a-z]{{3,}})\s+(\d{{4}})(?:\s+(\d{{1,2}}):(\d{{2}})(?::(\d{{2}}))?)?{zone}$"
            ))
            .unwrap(),
            regex::Regex::new(&format!(
                r"(?i)^(?:[a-z]+,?\s+)?([a-z]{{3,}})\s+(\d{{1,2}}),?\s+(\d{{4}})(?:\s+(\d{{1,2}}):(\d{{2}})(?::(\d{{2}}))?)?{zone}$"
            ))
            .unwrap(),
        )
    })
}

/// `new Date(string)`
pub fn parse_date(s: &str) -> Date {
    let v = match parse_iso(s) {
        Some(v) => v,
        None => parse_legacy(s),
    };
    Date::from_ms(v)
}

/// `new Date(value)` for a JSON value (number -> ms, string -> parse, else invalid).
pub fn date_from_value(v: Option<&Value>) -> Date {
    match v {
        Some(Value::Number(n)) => Date::from_ms(n.as_f64().unwrap_or(f64::NAN)),
        Some(Value::String(s)) => parse_date(s),
        Some(Value::Null) => Date::from_ms(0.0),
        _ => Date::invalid(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slicing_splits_surrogates_like_js() {
        let s = slice("ab😀cd", 0, Some(3));
        assert_eq!(len(&s), 3);
        assert_eq!(to_output(&s), "ab\u{FFFD}");
        assert_eq!(quote(&s), "\"ab\\ud83d\"");
        assert_eq!(slice("abcdef", -2, None), "ef");
        assert_eq!(pad_end("é", 3), "é  ");
    }

    #[test]
    fn trim_strips_bom() {
        assert_eq!(trim(" \u{FEFF}x "), "x");
    }

    #[test]
    fn json_matches_v8() {
        let v: Value = serde_json::from_str(r#"{"a":"\u001f /é","b":1e21,"c":0.30000000000000004,"d":-0,"e":[],"f":{}}"#).unwrap();
        assert_eq!(stringify(&v), r#"{"a":"\u001f /é","b":1e+21,"c":0.30000000000000004,"d":0,"e":[],"f":{}}"#);
        let p = stringify_pretty(&serde_json::json!({"a":[1,{"b":null}]}));
        assert_eq!(p, "{\n  \"a\": [\n    1,\n    {\n      \"b\": null\n    }\n  ]\n}");
    }

    #[test]
    fn numbers() {
        assert_eq!(locale(1234567.0), "1,234,567");
        assert_eq!(locale(0.0), "0");
        assert!(parse_int("abc").is_nan());
        assert_eq!(parse_int(" 42px"), 42.0);
        assert_eq!(num(1.5), "1.5");
        assert_eq!(round(2.5), 3.0);
        assert_eq!(round(-2.5), -2.0);
    }

    #[test]
    fn dates() {
        assert_eq!(parse_date("2026-01-15T10:00:00.000Z").iso().unwrap(), "2026-01-15T10:00:00.000Z");
        assert_eq!(parse_date("2026-01-15").iso().unwrap(), "2026-01-15T00:00:00.000Z");
        assert_eq!(parse_date("2026-01-15T10:00:00+02:00").iso().unwrap(), "2026-01-15T08:00:00.000Z");
        assert_eq!(parse_date("2026-01-15T10:00:00.123456Z").iso().unwrap(), "2026-01-15T10:00:00.123Z");
        assert!(!parse_date("garbage").is_valid());
        assert_eq!(Date::from_ms(0.0).iso().unwrap(), "1970-01-01T00:00:00.000Z");
    }
}
