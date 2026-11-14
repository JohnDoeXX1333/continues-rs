//! Antigravity (src/parsers/antigravity.ts): conversation `.pb` files (encrypted, only listed), brain
//! markdown artifacts, a protobuf trajectory summary in `state.vscdb`, the running language server's
//! JSON RPC, and legacy `code_tracker` JSON/JSONL logs.

use crate::config::Config;
use crate::js::{self, Date};
use crate::markdown;
use crate::sqlite;
use crate::summarizer::{file_summary, mcp_summary, shell_summary, truncate, AddOpts, Collector};
use crate::types::*;
use crate::util;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, Instant};

type Rec = Map<String, Value>;

const SOURCE: &str = "antigravity";
const CLI_SOURCE: &str = "agy";
/// Per-store summary index files (same message shape as the `state.vscdb` trajectory summaries).
const IDE_SUMMARY_FILE: &str = "agyhub_summaries_proto.pb";
const CLI_SUMMARY_FILE: &str = "jetbox_summaries_proto.pb";
const SUMMARY_STATE_KEYS: &[&str] =
    &["antigravityUnifiedStateSync.trajectorySummaries", "unifiedStateSync.trajectorySummaries"];
const BRAIN_ARTIFACT_BASE_FILES: &[&str] = &["task.md", "implementation_plan.md", "walkthrough.md"];
const RPC_TIMEOUT: Duration = Duration::from_millis(1500);
const MAX_RPC_RESPONSE_BYTES: u64 = 32 * 1024 * 1024;

const RECORD_ORDER: &[&str] =
    &["id", "source", "cwd", "repo", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "summary", "model"];

// ── Small JS-shaped helpers ──────────────────────────────────────────────────

fn is_non_empty_str(v: Option<&Value>) -> bool {
    v.and_then(|v| v.as_str()).is_some_and(|s| !js::trim(s).is_empty())
}

/// `firstString`: trimmed non-blank string, or `String(n)` / `String(b)`.
fn first_string(r: &Rec, keys: &[&str]) -> Option<String> {
    for k in keys {
        match r.get(*k) {
            Some(Value::String(s)) if !js::trim(s).is_empty() => return Some(js::trim(s).to_string()),
            Some(Value::Number(n)) => return Some(js::num(n.as_f64().unwrap_or(f64::NAN))),
            Some(Value::Bool(b)) => return Some(b.to_string()),
            _ => {}
        }
    }
    None
}

/// `Number(string)` for decimal, hex/octal/binary and Infinity literals.
fn js_number(s: &str) -> f64 {
    let t = js::trim(s);
    if t.is_empty() {
        return 0.0;
    }
    let radix = |p: &str, r: u32| u64::from_str_radix(p, r).map(|v| v as f64).unwrap_or(f64::NAN);
    if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return radix(h, 16);
    }
    if let Some(o) = t.strip_prefix("0o").or_else(|| t.strip_prefix("0O")) {
        return radix(o, 8);
    }
    if let Some(b) = t.strip_prefix("0b").or_else(|| t.strip_prefix("0B")) {
        return radix(b, 2);
    }
    match t {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    if crate::re!(r"^[+-]?([0-9]+\.?[0-9]*|\.[0-9]+)([eE][+-]?[0-9]+)?$").is_match(t) {
        t.parse::<f64>().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

fn first_number(r: &Rec, keys: &[&str]) -> Option<f64> {
    for k in keys {
        match r.get(*k) {
            Some(Value::Number(n)) => return n.as_f64(),
            Some(Value::String(s)) if !js::trim(s).is_empty() => {
                let p = js_number(s);
                if p.is_finite() {
                    return Some(p);
                }
            }
            _ => {}
        }
    }
    None
}

fn record_at(r: &Rec, k: &str) -> Rec {
    r.get(k).and_then(|v| v.as_object()).cloned().unwrap_or_default()
}

fn stringify_preview(v: Option<&Value>, max: usize) -> Option<String> {
    match v {
        Some(Value::String(s)) if !js::trim(s).is_empty() => Some(truncate(js::trim(&js::collapse_ws(s)), max)),
        Some(Value::Number(n)) => Some(js::num(n.as_f64().unwrap_or(f64::NAN))),
        Some(Value::Bool(b)) => Some(b.to_string()),
        None | Some(Value::Null) => None,
        Some(other) => Some(truncate(js::trim(&js::collapse_ws(&js::stringify(other))), max)),
    }
}

fn valid(d: Date) -> Option<Date> {
    d.is_valid().then_some(d)
}

fn parse_timestamp(v: Option<&str>, fallback: Option<Date>) -> Option<Date> {
    match v.filter(|s| !s.is_empty()) {
        None => fallback,
        Some(s) => valid(js::parse_date(s)).or(fallback),
    }
}

fn date_from_epoch(v: Option<f64>) -> Option<Date> {
    let n = v.filter(|n| *n != 0.0 && n.is_finite())?;
    valid(Date::from_ms(if n < 10_000_000_000.0 { n * 1000.0 } else { n }))
}

/// `decodeURIComponent`: strict, Err on malformed escapes or invalid UTF-8.
fn decode_uri_component(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn decode_file_uri(uri: &str) -> Option<String> {
    let u = url::Url::parse(uri).ok()?;
    if u.scheme() != "file" {
        return None;
    }
    decode_uri_component(u.path())
}

fn normalize_cwd(v: Option<String>) -> Option<String> {
    let v = v.filter(|v| !v.is_empty())?;
    if v.starts_with("file://") { decode_file_uri(&v) } else { Some(v) }
}

fn trim_at_control(v: &str) -> &str {
    match v.char_indices().find(|(_, c)| (*c as u32) < 32) {
        Some((i, _)) => &v[..i],
        None => v,
    }
}

// ── Paths ────────────────────────────────────────────────────────────────────

fn expand_home(v: &str) -> String {
    if v == "~" {
        return util::home_str();
    }
    match v.strip_prefix("~/") {
        Some(rest) => util::join(&util::home_str(), &[rest]),
        None => v.to_string(),
    }
}

fn root() -> String {
    if let Some(e) = std::env::var("ANTIGRAVITY_HOME").ok().map(|v| js::trim(&v).to_string()).filter(|v| !v.is_empty()) {
        return expand_home(&e);
    }
    let configured = util::env_nonempty("GEMINI_CLI_HOME").unwrap_or_else(util::home_str);
    if util::basename(&configured) == "antigravity" {
        return configured;
    }
    util::join(&configured, &[".gemini", "antigravity"])
}

fn brain_root() -> String {
    util::join(&root(), &["brain"])
}

/// Antigravity CLI (`agy`) store: same layout as the IDE store, separate files.
fn cli_root() -> String {
    if let Some(e) = std::env::var("ANTIGRAVITY_CLI_HOME").ok().map(|v| js::trim(&v).to_string()).filter(|v| !v.is_empty()) {
        return expand_home(&e);
    }
    let configured = util::env_nonempty("GEMINI_CLI_HOME").unwrap_or_else(util::home_str);
    util::join(&configured, &[".gemini", "antigravity-cli"])
}

fn state_db_paths() -> Vec<String> {
    if let Some(e) = std::env::var("ANTIGRAVITY_STATE_DB").ok().map(|v| js::trim(&v).to_string()).filter(|v| !v.is_empty())
    {
        return vec![expand_home(&e)];
    }
    let xdg = util::env_nonempty("XDG_CONFIG_HOME").unwrap_or_else(|| util::join(&util::home_str(), &[".config"]));
    vec![util::join(&xdg, &["Antigravity", "User", "globalStorage", "state.vscdb"])]
}

/// (name, isFile, isDir) in readdir order; empty on error.
fn read_dir_entries(dir: &str) -> Vec<(String, bool, bool)> {
    let Some(entries) = util::read_dir_sorted(dir) else { return vec![] };
    entries
        .into_iter()
        .map(|e| {
            let ft = e.file_type().ok();
            (
                e.file_name().to_string_lossy().to_string(),
                ft.is_some_and(|t| t.is_file()),
                ft.is_some_and(|t| t.is_dir()),
            )
        })
        .collect()
}

fn mtime_ms(md: &std::fs::Metadata) -> f64 {
    md.modified().map(Date::ms_f64).unwrap_or(0.0)
}

// ── Records ──────────────────────────────────────────────────────────────────

#[derive(Clone, Default)]
struct Summary {
    title: Option<String>,
    cwd: Option<String>,
    created: Option<Date>,
    updated: Option<Date>,
    step_count: Option<f64>,
    model: Option<String>,
}

#[derive(Clone, Default)]
struct Record {
    id: String,
    conversation_path: Option<String>,
    brain_dir: Option<String>,
    legacy_path: Option<String>,
    state: Option<Summary>,
    /// Entry from the store's own summary proto file (agyhub/jetbox).
    store: Option<Summary>,
    live: Option<Summary>,
}

#[derive(Default)]
struct Records {
    list: Vec<Record>,
    idx: HashMap<String, usize>,
}

impl Records {
    fn add(&mut self, id: &str, patch: impl FnOnce(&mut Record)) {
        if id.is_empty() {
            return;
        }
        let i = *self.idx.entry(id.to_string()).or_insert_with(|| {
            self.list.push(Record { id: id.to_string(), ..Default::default() });
            self.list.len() - 1
        });
        patch(&mut self.list[i]);
    }
}

fn find_brain_artifact(brain_dir: &str, base: &str) -> Option<String> {
    let entries = read_dir_entries(brain_dir);
    if entries.iter().any(|(n, f, _)| *f && n == base) {
        return Some(util::join(brain_dir, &[base]));
    }
    let prefix = format!("{base}.resolved");
    let mut cands: Vec<(String, f64)> = entries
        .iter()
        .filter(|(n, f, _)| *f && n.starts_with(&prefix))
        .filter_map(|(n, _, _)| {
            let p = util::join(brain_dir, &[n]);
            std::fs::metadata(&p).ok().map(|md| (p, mtime_ms(&md)))
        })
        .collect();
    util::stable_sort_by(&mut cands, |a, b| b.1 - a.1);
    cands.into_iter().next().map(|c| c.0)
}

fn has_brain_artifacts(dir: &str) -> bool {
    BRAIN_ARTIFACT_BASE_FILES.iter().any(|b| find_brain_artifact(dir, b).is_some())
}

/// Conversation stores: legacy encrypted `<id>.pb` and per-conversation SQLite `<id>.db`.
fn discover_conversations(r: &mut Records, store_root: &str) {
    let dir = util::join(store_root, &["conversations"]);
    for (name, is_file, _) in read_dir_entries(&dir) {
        let ext = if name.ends_with(".pb") {
            ".pb"
        } else if name.ends_with(".db") {
            ".db"
        } else {
            continue;
        };
        if !is_file {
            continue;
        }
        let id = util::basename_ext(&name, ext);
        if ext == ".db"
            && r.idx.get(&id).is_some_and(|i| r.list[*i].conversation_path.as_deref().is_some_and(|p| p.ends_with(".pb")))
        {
            continue;
        }
        let p = util::join(&dir, &[&name]);
        r.add(&id, |rec| rec.conversation_path = Some(p));
    }
}

/// Store summary file (`1 { 1: id, 2: summary }` repeated); only ids whose files live in this store.
fn discover_store_summaries(r: &mut Records, file: &str) {
    let Ok(bytes) = std::fs::read(file) else { return };
    let mut off = 0;
    while off < bytes.len() {
        let Some((tag, o)) = read_varint(&bytes, off) else { break };
        off = o;
        let (field, wire) = (to_u32(tag) >> 3, to_u32(tag) & 7);
        if field != 1 || wire != 2 {
            let Some(o) = skip_field(&bytes, off, wire) else { break };
            off = o;
            continue;
        }
        let Some((entry, o)) = read_ld(&bytes, off) else { break };
        off = o;
        let (mut id, mut summary): (Option<String>, Option<&[u8]>) = (None, None);
        let mut eo = 0;
        while eo < entry.len() {
            let Some((t, o)) = read_varint(entry, eo) else { break };
            eo = o;
            let (ef, ew) = (to_u32(t) >> 3, to_u32(t) & 7);
            if ew == 2 && (ef == 1 || ef == 2) {
                let Some((v, o)) = read_ld(entry, eo) else { break };
                eo = o;
                if ef == 1 {
                    id = utf8(v);
                } else {
                    summary = Some(v);
                }
                continue;
            }
            let Some(o) = skip_field(entry, eo, ew) else { break };
            eo = o;
        }
        let (Some(id), Some(summary)) = (id, summary) else { continue };
        if !r.idx.contains_key(&id) {
            continue;
        }
        let parsed = state_summary_from_proto(summary);
        r.add(&id, |rec| rec.store = Some(parsed));
    }
}

fn discover_brain(r: &mut Records, store_root: &str) {
    let dir = util::join(store_root, &["brain"]);
    let uuidish = crate::re!(r"^(?i)[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$");
    for (name, _, is_dir) in read_dir_entries(&dir) {
        if !is_dir {
            continue;
        }
        let p = util::join(&dir, &[&name]);
        if !uuidish.is_match(&name) && !has_brain_artifacts(&p) {
            continue;
        }
        r.add(&name, |rec| rec.brain_dir = Some(p));
    }
}

// ── Legacy code_tracker logs ─────────────────────────────────────────────────

struct LegacyEntry {
    ty: String,
    timestamp: String,
    content: String,
}

/// `readline` line splitting (`\r\n`, `\n` or `\r`; a trailing empty line is not emitted).
fn readline_lines(text: &str) -> Vec<&str> {
    let mut out = vec![];
    let b = text.as_bytes();
    let (mut start, mut i) = (0, 0);
    while i < b.len() {
        match b[i] {
            b'\n' => {
                out.push(&text[start..i]);
                i += 1;
                start = i;
            }
            b'\r' => {
                out.push(&text[start..i]);
                i += if b.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
                start = i;
            }
            _ => i += 1,
        }
    }
    if start < b.len() {
        out.push(&text[start..]);
    }
    out
}

fn parse_legacy_line(line: &str) -> Option<LegacyEntry> {
    if line.is_empty() {
        return None;
    }
    let idx = line.find('{')?;
    let Value::Object(o) = js::parse(&line[idx..])? else { return None };
    if !is_non_empty_str(o.get("type")) {
        return None;
    }
    let content = o.get("content")?.as_str()?.to_string();
    Some(LegacyEntry {
        ty: o["type"].as_str().unwrap().to_string(),
        timestamp: o.get("timestamp").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        content,
    })
}

fn parse_legacy_file(path: &str) -> Vec<LegacyEntry> {
    let Some(text) = util::read_text(path) else { return vec![] };
    readline_lines(&text).into_iter().filter_map(parse_legacy_line).collect()
}

fn is_conv(e: &LegacyEntry) -> bool {
    e.ty == "user" || e.ty == "assistant"
}

fn find_legacy_files() -> Vec<String> {
    let mut pending = vec![util::join(&root(), &["code_tracker"])];
    let mut files = vec![];
    while let Some(dir) = pending.pop() {
        for (name, is_file, is_dir) in read_dir_entries(&dir) {
            let p = util::join(&dir, &[&name]);
            if is_dir {
                pending.push(p);
            } else if is_file && (name.ends_with(".json") || name.ends_with(".jsonl")) {
                files.push(p);
            }
        }
    }
    files
}

fn discover_legacy(r: &mut Records) {
    let ct = util::join(&root(), &["code_tracker"]);
    for f in find_legacy_files() {
        if !parse_legacy_file(&f).iter().any(is_conv) {
            continue;
        }
        let ext = util::extname(&f);
        let rel = f.strip_prefix(&format!("{ct}/")).map(String::from);
        let id_base = match rel.filter(|r| !r.is_empty() && !r.starts_with("..")) {
            Some(rel) => {
                let cut = if ext.is_empty() { "" } else { &rel[..rel.len() - ext.len()] };
                cut.replace(['/', '\\'], ":")
            }
            None => util::basename_ext(&f, &ext),
        };
        r.add(&format!("legacy:{id_base}"), |rec| rec.legacy_path = Some(f));
    }
}

// ── state.vscdb protobuf summaries ───────────────────────────────────────────

fn read_state_value(db_path: &str, key: &str) -> Option<String> {
    let db = sqlite::open_ro(db_path)?;
    let row = sqlite::get(&db, "SELECT value FROM ItemTable WHERE key = ?", &[&key]).ok()??;
    match row.get("value")? {
        Value::String(s) => Some(s.clone()),
        Value::Array(bytes) => {
            let b: Vec<u8> = bytes.iter().map(|x| x.as_u64().unwrap_or(0) as u8).collect();
            Some(String::from_utf8_lossy(&b).into_owned())
        }
        Value::Null => None,
        Value::Number(n) => Some(js::num(n.as_f64().unwrap_or(f64::NAN))),
        other => Some(other.to_string()),
    }
}

/// Node `Buffer.from(s, 'base64')`: standard and URL-safe alphabets, skips other characters, stops at `=`.
fn base64_bytes(s: &str) -> Option<Vec<u8>> {
    if s.is_empty() {
        return None;
    }
    let mut vals = vec![];
    for c in js::trim(s).bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        vals.push(v as u32);
    }
    let mut out = Vec::with_capacity(vals.len() * 3 / 4);
    for chunk in vals.chunks(4) {
        match chunk.len() {
            4 => {
                let n = (chunk[0] << 18) | (chunk[1] << 12) | (chunk[2] << 6) | chunk[3];
                out.extend_from_slice(&[(n >> 16) as u8, (n >> 8) as u8, n as u8]);
            }
            3 => {
                let n = (chunk[0] << 18) | (chunk[1] << 12) | (chunk[2] << 6);
                out.extend_from_slice(&[(n >> 16) as u8, (n >> 8) as u8]);
            }
            2 => {
                let n = (chunk[0] << 18) | (chunk[1] << 12);
                out.push((n >> 16) as u8);
            }
            _ => {}
        }
    }
    Some(out)
}

/// `new TextDecoder('utf-8', { fatal: true }).decode(bytes)` (strips a leading BOM); None when empty/invalid.
fn utf8(bytes: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(bytes).ok()?;
    let s = s.strip_prefix('\u{FEFF}').unwrap_or(s);
    if s.is_empty() { None } else { Some(s.to_string()) }
}

/// Varint as a JS number (float accumulation, bails past 53 bits of shift).
fn read_varint(buf: &[u8], offset: usize) -> Option<(f64, usize)> {
    let (mut value, mut shift, mut cur) = (0.0f64, 0i32, offset);
    while cur < buf.len() {
        let b = buf[cur];
        cur += 1;
        value += (b & 0x7f) as f64 * 2f64.powi(shift);
        if b & 0x80 == 0 {
            return Some((value, cur));
        }
        shift += 7;
        if shift > 53 {
            return None;
        }
    }
    None
}

fn to_u32(v: f64) -> u32 {
    v.rem_euclid(4294967296.0) as u32
}

fn read_ld(buf: &[u8], offset: usize) -> Option<(&[u8], usize)> {
    let (len, start) = read_varint(buf, offset)?;
    let end = start as f64 + len;
    if end > buf.len() as f64 {
        return None;
    }
    let end = end as usize;
    Some((&buf[start..end], end))
}

fn skip_field(buf: &[u8], offset: usize, wire: u32) -> Option<usize> {
    match wire {
        0 => read_varint(buf, offset).map(|v| v.1),
        1 => (offset + 8 <= buf.len()).then_some(offset + 8),
        2 => read_ld(buf, offset).map(|v| v.1),
        5 => (offset + 4 <= buf.len()).then_some(offset + 4),
        _ => None,
    }
}

fn parse_timestamp_message(bytes: &[u8]) -> Option<f64> {
    let (mut seconds, mut nanos, mut off) = (None, 0.0f64, 0usize);
    while off < bytes.len() {
        let (tag, o) = read_varint(bytes, off)?;
        off = o;
        let (field, wire) = (to_u32(tag) >> 3, to_u32(tag) & 7);
        if wire == 0 {
            let (v, o) = read_varint(bytes, off)?;
            off = o;
            if field == 1 {
                seconds = Some(v);
            }
            if field == 2 {
                nanos = v;
            }
            continue;
        }
        off = skip_field(bytes, off, wire)?;
    }
    let s = seconds.filter(|s| *s != 0.0)?;
    if !(946_684_800.0..=4_102_444_800.0).contains(&s) {
        return None;
    }
    Some(js::round(s * 1000.0 + nanos.min(999_999_999.0) / 1_000_000.0))
}

fn find_timestamp(bytes: &[u8], max_depth: usize, depth: usize) -> Option<f64> {
    if let Some(d) = parse_timestamp_message(bytes).filter(|d| *d != 0.0) {
        return Some(d);
    }
    if depth >= max_depth {
        return None;
    }
    let mut off = 0;
    while off < bytes.len() {
        let (tag, o) = read_varint(bytes, off)?;
        off = o;
        let wire = to_u32(tag) & 7;
        if wire != 2 {
            off = skip_field(bytes, off, wire)?;
            continue;
        }
        let (nested, o) = read_ld(bytes, off)?;
        off = o;
        if let Some(t) = find_timestamp(nested, max_depth, depth + 1).filter(|t| *t != 0.0) {
            return Some(t);
        }
    }
    None
}

/// Depth-first UTF-8 strings of length-delimited fields; `visit` returns true to stop.
fn walk_strings(bytes: &[u8], max_depth: usize, depth: usize, visit: &mut dyn FnMut(&str) -> bool) -> bool {
    if depth > max_depth {
        return false;
    }
    let mut off = 0;
    while off < bytes.len() {
        let Some((tag, o)) = read_varint(bytes, off) else { return false };
        off = o;
        let wire = to_u32(tag) & 7;
        if wire != 2 {
            let Some(o) = skip_field(bytes, off, wire) else { return false };
            off = o;
            continue;
        }
        let Some((value, o)) = read_ld(bytes, off) else { return false };
        off = o;
        if let Some(t) = utf8(value) {
            if visit(&t) {
                return true;
            }
        }
        if walk_strings(value, max_depth, depth + 1, visit) {
            return true;
        }
    }
    false
}

fn folder_from_summary(bytes: &[u8]) -> Option<String> {
    let mut found = None;
    walk_strings(bytes, 6, 0, &mut |text| {
        let Some(m) = crate::re!(r#"#?file://[^\s\x{FEFF}"]+"#).find(text) else { return false };
        let raw = m.as_str().strip_prefix('#').unwrap_or(m.as_str());
        if let Some(f) = decode_file_uri(trim_at_control(raw)) {
            found = Some(f);
            return true;
        }
        false
    });
    found
}

fn state_summary_from_proto(bytes: &[u8]) -> Summary {
    let (mut title, mut primary, mut secondary) = (None::<String>, 0.0f64, 0.0f64);
    let mut stamps: Vec<f64> = vec![];
    let mut off = 0;
    while off < bytes.len() {
        let Some((tag, o)) = read_varint(bytes, off) else { break };
        off = o;
        let (field, wire) = (to_u32(tag) >> 3, to_u32(tag) & 7);
        if wire == 0 {
            let Some((v, o)) = read_varint(bytes, off) else { break };
            off = o;
            if field == 2 {
                primary = v;
            }
            if field == 16 {
                secondary = v;
            }
            continue;
        }
        if wire == 2 {
            let Some((value, o)) = read_ld(bytes, off) else { break };
            off = o;
            if field == 1 && title.is_none() {
                if let Some(t) = utf8(value).filter(|t| !js::trim(t).is_empty()) {
                    title = Some(js::trim(&t).to_string());
                }
                continue;
            }
            if matches!(field, 3 | 7 | 10 | 15) {
                let ts = if field == 15 {
                    find_timestamp(value, 2, 0)
                } else {
                    parse_timestamp_message(value).or_else(|| find_timestamp(value, 1, 0))
                };
                if let Some(t) = ts.filter(|t| *t != 0.0) {
                    stamps.push(t);
                }
            }
            continue;
        }
        let Some(o) = skip_field(bytes, off, wire) else { break };
        off = o;
    }
    let mut uniq: Vec<f64> = vec![];
    for t in stamps {
        if !uniq.contains(&t) {
            uniq.push(t);
        }
    }
    util::stable_sort_by(&mut uniq, |a, b| a - b);
    let steps = primary.max(secondary);
    Summary {
        title,
        cwd: folder_from_summary(bytes),
        created: uniq.first().filter(|t| **t != 0.0).map(|t| Date::from_ms(*t)),
        updated: uniq.last().filter(|t| **t != 0.0).map(|t| Date::from_ms(*t)),
        step_count: (steps > 0.0).then_some(steps),
        model: None,
    }
}

fn parse_state_summary_map(value: &str) -> Vec<(String, Summary)> {
    let mut out: Vec<(String, Summary)> = vec![];
    let Some(outer) = base64_bytes(value) else { return out };
    let mut off = 0;
    while off < outer.len() {
        let Some((tag, o)) = read_varint(&outer, off) else { break };
        off = o;
        let (field, wire) = (to_u32(tag) >> 3, to_u32(tag) & 7);
        if field != 1 || wire != 2 {
            let Some(o) = skip_field(&outer, off, wire) else { break };
            off = o;
            continue;
        }
        let Some((entry, o)) = read_ld(&outer, off) else { break };
        off = o;
        let (mut session_id, mut summary_b64) = (None::<String>, None::<String>);
        let mut eo = 0;
        while eo < entry.len() {
            let Some((etag, o)) = read_varint(entry, eo) else { break };
            eo = o;
            let (ef, ew) = (to_u32(etag) >> 3, to_u32(etag) & 7);
            if ef == 1 && ew == 2 {
                let Some((key, o)) = read_ld(entry, eo) else { break };
                eo = o;
                session_id = utf8(key);
                continue;
            }
            if ef == 2 && ew == 2 {
                let Some((sv, o)) = read_ld(entry, eo) else { break };
                eo = o;
                let mut vo = 0;
                while vo < sv.len() {
                    let Some((vtag, o)) = read_varint(sv, vo) else { break };
                    vo = o;
                    let (vf, vw) = (to_u32(vtag) >> 3, to_u32(vtag) & 7);
                    if vf == 1 && vw == 2 {
                        let Some((s, _)) = read_ld(sv, vo) else { break };
                        summary_b64 = utf8(s);
                        break;
                    }
                    let Some(o) = skip_field(sv, vo, vw) else { break };
                    vo = o;
                }
                continue;
            }
            let Some(o) = skip_field(entry, eo, ew) else { break };
            eo = o;
        }
        let (Some(id), Some(b64)) = (session_id, summary_b64) else { continue };
        let Some(bytes) = base64_bytes(&b64) else { continue };
        let s = state_summary_from_proto(&bytes);
        match out.iter_mut().find(|(k, _)| *k == id) {
            Some(e) => e.1 = s,
            None => out.push((id, s)),
        }
    }
    out
}

fn discover_state(r: &mut Records) {
    let mut combined: Vec<(String, Summary)> = vec![];
    for db in state_db_paths() {
        if !util::exists(&db) {
            continue;
        }
        for key in SUMMARY_STATE_KEYS {
            let Some(v) = read_state_value(&db, key).filter(|v| !v.is_empty()) else { continue };
            for (id, s) in parse_state_summary_map(&v) {
                match combined.iter_mut().find(|(k, _)| *k == id) {
                    Some(e) => e.1 = s,
                    None => combined.push((id, s)),
                }
            }
            if !combined.is_empty() {
                break;
            }
        }
    }
    for (id, s) in combined {
        r.add(&id, |rec| rec.state = Some(s));
    }
}

// ── Live language server RPC ─────────────────────────────────────────────────

struct RpcConnection {
    port: u16,
    csrf: String,
}

/// `execFile(file, args, { timeout: 2000, maxBuffer })`: stdout on exit 0, None on error/timeout/overflow.
fn exec_file(file: &str, args: &[&str], max_buffer: usize) -> Option<String> {
    let mut child = std::process::Command::new(file)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = vec![];
        let _ = (&mut stdout).take(max_buffer as u64 + 1).read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + Duration::from_millis(2000);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let buf = reader.join().ok()?;
    if !status?.success() || buf.len() > max_buffer {
        return None;
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn process_records() -> Vec<(String, String)> {
    let Some(out) = exec_file("ps", &["-axo", "pid=,command="], 10 * 1024 * 1024) else { return vec![] };
    out.split('\n')
        .filter_map(|l| {
            let c = crate::re!(r"^[\s\x{FEFF}]*([0-9]+)[\s\x{FEFF}]+([^\n\r\x{2028}\x{2029}]+)$").captures(l)?;
            Some((c[1].to_string(), js::trim(&c[2]).to_string()))
        })
        .collect()
}

fn listening_ports(pid: &str) -> Vec<u16> {
    if pid.is_empty() {
        return vec![];
    }
    let Some(out) = exec_file("lsof", &["-i", "TCP", "-P", "-n", "-a", "-p", pid], 2 * 1024 * 1024) else {
        return vec![];
    };
    let mut ports: Vec<u16> = out
        .split('\n')
        .filter_map(|l| {
            let c = crate::re!(r"TCP[\s\x{FEFF}]+(?:127\.0\.0\.1|localhost|\*):([0-9]+)[\s\x{FEFF}]+\(LISTEN\)").captures(l)?;
            c[1].parse::<u16>().ok().filter(|p| *p > 0)
        })
        .collect();
    ports.sort();
    ports
}

fn is_language_server(cmd: &str) -> bool {
    cmd.contains("language_server_") && cmd.contains("--app_data_dir antigravity")
}

fn port_flag(cmd: &str, flag: &str) -> Option<u16> {
    let re = match flag {
        "server_port" => crate::re!(r"--server_port[\s\x{FEFF}]+([0-9]+)"),
        "api_server_port" => crate::re!(r"--api_server_port[\s\x{FEFF}]+([0-9]+)"),
        "extension_server_port" => crate::re!(r"--extension_server_port[\s\x{FEFF}]+([0-9]+)"),
        _ => return None,
    };
    re.captures(cmd)?[1].parse::<u16>().ok().filter(|p| *p > 0)
}

fn connection_from_command(cmd: &str, ports: &[u16]) -> Option<RpcConnection> {
    if !is_language_server(cmd) {
        return None;
    }
    let csrf = crate::re!(r"--csrf_token[\s\x{FEFF}]+([^\s\x{FEFF}]+)").captures(cmd).map(|c| c[1].to_string());
    let preferred = port_flag(cmd, "server_port");
    let port = match preferred {
        Some(p) if ports.contains(&p) => Some(p),
        _ => ports.first().copied().or_else(|| {
            port_flag(cmd, "server_port")
                .or_else(|| port_flag(cmd, "api_server_port"))
                .or_else(|| port_flag(cmd, "extension_server_port"))
        }),
    };
    Some(RpcConnection { port: port?, csrf: csrf.filter(|c| !c.is_empty())? })
}

fn find_rpc_connection() -> Option<RpcConnection> {
    if std::env::var("ANTIGRAVITY_DISABLE_RPC").as_deref() == Ok("1") {
        return None;
    }
    for (pid, cmd) in process_records().into_iter().filter(|(_, c)| is_language_server(c)) {
        if let Some(c) = connection_from_command(&cmd, &listening_ports(&pid)) {
            return Some(c);
        }
    }
    None
}

/// The language server uses a self-signed certificate (`rejectUnauthorized: false` in the TS client).
#[derive(Debug)]
struct AcceptAnyCert(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AcceptAnyCert {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn rpc_agent() -> Option<ureq::Agent> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .ok()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAnyCert(provider)))
        .with_no_client_auth();
    Some(
        ureq::AgentBuilder::new()
            .tls_config(Arc::new(cfg))
            .timeout_connect(RPC_TIMEOUT)
            .timeout_read(RPC_TIMEOUT)
            .timeout_write(RPC_TIMEOUT)
            .build(),
    )
}

fn call_rpc(conn: &RpcConnection, method: &str, payload: &Value) -> Option<Value> {
    let agent = rpc_agent()?;
    let url = format!("https://127.0.0.1:{}/exa.language_server_pb.LanguageServerService/{method}", conn.port);
    let resp = match agent
        .post(&url)
        .set("content-type", "application/json")
        .set("x-codeium-csrf-token", &conn.csrf)
        .send_string(&js::stringify(payload))
    {
        Ok(r) => r,
        Err(ureq::Error::Status(_, r)) => r,
        Err(_) => return None,
    };
    let mut buf = vec![];
    resp.into_reader().take(MAX_RPC_RESPONSE_BYTES + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > MAX_RPC_RESPONSE_BYTES || buf.is_empty() {
        return None;
    }
    js::parse(&String::from_utf8_lossy(&buf))
}

fn normalize_model_name(m: &str) -> String {
    js::to_lower(&m.strip_prefix("MODEL_").unwrap_or(m).replace('_', "-"))
}

fn parse_live_summary(raw: &Value) -> Option<Summary> {
    let r = raw.as_object()?;
    let ws = r
        .get("workspaces")
        .and_then(|w| w.as_array())
        .and_then(|a| a.first())
        .and_then(|w| w.as_object())
        .cloned()
        .unwrap_or_default();
    let cwd = normalize_cwd(first_string(&ws, &["workspaceFolderAbsoluteUri", "workspaceFolderUri", "uri", "path"]))
        .or_else(|| normalize_cwd(first_string(r, &["cwd", "folder", "workspaceFolderAbsoluteUri", "workspaceFolderUri"])));
    let created = parse_timestamp(first_string(r, &["createdTime", "createdAt", "creationTime"]).as_deref(), None);
    let updated = parse_timestamp(first_string(r, &["lastModifiedTime", "updatedAt", "lastUpdatedAt"]).as_deref(), None);
    let model = first_string(r, &["lastGeneratorModelUid", "model", "modelUid"]).map(|m| normalize_model_name(&m));
    Some(Summary {
        title: first_string(r, &["summary", "title", "name"]),
        cwd,
        created,
        updated,
        step_count: first_number(r, &["stepCount", "bubbleCount", "messageCount"]).filter(|n| *n != 0.0 && !n.is_nan()),
        model,
    })
}

fn parse_live_response(resp: Option<&Value>) -> Vec<(String, Summary)> {
    let mut out: Vec<(String, Summary)> = vec![];
    let Some(r) = resp.and_then(|v| v.as_object()) else { return out };
    let raw = ["trajectorySummaries", "cascadeTrajectories", "trajectories"]
        .iter()
        .find_map(|k| r.get(*k).filter(|v| !v.is_null()));
    let mut set = |id: String, s: Summary| match out.iter_mut().find(|(k, _)| *k == id) {
        Some(e) => e.1 = s,
        None => out.push((id, s)),
    };
    match raw {
        Some(Value::Array(items)) => {
            for item in items {
                let Some(o) = item.as_object() else { continue };
                let Some(id) = first_string(o, &["cascadeId", "composerId", "id", "trajectoryId"]) else { continue };
                if let Some(s) = parse_live_summary(item) {
                    set(id, s);
                }
            }
        }
        Some(Value::Object(m)) => {
            for (id, v) in m {
                if let Some(s) = parse_live_summary(v) {
                    set(id.clone(), s);
                }
            }
        }
        _ => {}
    }
    out
}

fn discover_live(r: &mut Records) {
    let Some(conn) = find_rpc_connection() else { return };
    let resp = call_rpc(&conn, "GetAllCascadeTrajectories", &Value::Object(Map::new()));
    for (id, s) in parse_live_response(resp.as_ref()) {
        r.add(&id, |rec| rec.live = Some(s));
    }
}

// ── Sessions ─────────────────────────────────────────────────────────────────

fn read_artifact(p: &str) -> Option<String> {
    util::read_text(p).map(|t| js::trim(&t).to_string())
}

fn first_heading(md: &str) -> Option<String> {
    for line in md.split('\n') {
        if let Some(c) = crate::re!(r"^#{1,6}[\s\x{FEFF}]+([^\n\r\x{2028}\x{2029}]+)$").captures(line) {
            let h = js::trim(&c[1]);
            if !h.is_empty() {
                return Some(h.to_string());
            }
        }
    }
    None
}

fn title_from_brain(dir: Option<&str>) -> Option<String> {
    let dir = dir?;
    for a in BRAIN_ARTIFACT_BASE_FILES {
        let Some(p) = find_brain_artifact(dir, a) else { continue };
        let Some(text) = read_artifact(&p).filter(|t| !t.is_empty()) else { continue };
        return Some(first_heading(&text).unwrap_or_else(|| util::clean_summary(&text, 80)));
    }
    None
}

fn cwd_from_brain(dir: Option<&str>) -> Option<String> {
    let dir = dir?;
    for a in BRAIN_ARTIFACT_BASE_FILES {
        let Some(p) = find_brain_artifact(dir, a) else { continue };
        let Some(text) = read_artifact(&p).filter(|t| !t.is_empty()) else { continue };
        let uri = crate::re!(r#"file://[^\s\x{FEFF})\]'"`]+"#).find(&text).map(|m| m.as_str().to_string());
        if let Some(c) = uri.and_then(|u| decode_file_uri(&u)).filter(|c| !c.is_empty()) {
            return Some(c);
        }
    }
    None
}

/// `pathStats`: summed size, min(birthtimeMs || ctimeMs || mtimeMs), max(mtimeMs).
fn path_stats(paths: &[String]) -> (f64, Option<Date>, Option<Date>) {
    use std::os::unix::fs::MetadataExt;
    let (mut bytes, mut created, mut updated) = (0.0, vec![], vec![]);
    for p in paths {
        let Ok(md) = std::fs::metadata(p) else { continue };
        bytes += md.len() as f64;
        let birth = md.created().map(Date::ms_f64).unwrap_or(0.0);
        let ctime = md.ctime() as f64 * 1e3 + md.ctime_nsec() as f64 / 1e6;
        let mtime = mtime_ms(&md);
        created.push(if birth != 0.0 { birth } else if ctime != 0.0 { ctime } else { mtime });
        updated.push(mtime);
    }
    let min = created.iter().copied().fold(None, |a: Option<f64>, b| Some(a.map_or(b, |a| a.min(b))));
    let max = updated.iter().copied().fold(None, |a: Option<f64>, b| Some(a.map_or(b, |a| a.max(b))));
    (bytes, min.map(Date::from_ms), max.map(Date::from_ms))
}

fn brain_artifact_paths(dir: Option<&str>) -> Vec<String> {
    let Some(dir) = dir else { return vec![] };
    BRAIN_ARTIFACT_BASE_FILES.iter().filter_map(|b| find_brain_artifact(dir, b)).collect()
}

fn session_from_record(rec: &Record, source: &str, store_root: &str) -> Option<Session> {
    if let Some(lp) = &rec.legacy_path {
        return legacy_session(lp, Some(&rec.id));
    }
    if rec.conversation_path.is_none() && rec.brain_dir.is_none() {
        return None;
    }
    let artifacts = brain_artifact_paths(rec.brain_dir.as_deref());
    let mut stat_paths: Vec<String> = rec.conversation_path.iter().cloned().collect();
    stat_paths.extend(artifacts.iter().cloned());
    stat_paths.retain(|p| !js::trim(p).is_empty());
    let (bytes, st_created, st_updated) = path_stats(&stat_paths);
    let live = rec.live.as_ref();
    let state = rec.state.as_ref();
    let store = rec.store.as_ref();
    let title = live
        .and_then(|l| l.title.clone())
        .or_else(|| state.and_then(|s| s.title.clone()))
        .or_else(|| store.and_then(|s| s.title.clone()))
        .or_else(|| title_from_brain(rec.brain_dir.as_deref()));
    let cwd = live
        .and_then(|l| l.cwd.clone())
        .or_else(|| state.and_then(|s| s.cwd.clone()))
        .or_else(|| store.and_then(|s| s.cwd.clone()))
        .or_else(|| cwd_from_brain(rec.brain_dir.as_deref()))
        .unwrap_or_default();
    let created = live
        .and_then(|l| l.created)
        .or_else(|| state.and_then(|s| s.created))
        .or_else(|| store.and_then(|s| s.created))
        .or(st_created)
        .or(st_updated)
        .unwrap_or(Date::from_ms(0.0));
    let updated = live
        .and_then(|l| l.updated)
        .or_else(|| state.and_then(|s| s.updated))
        .or_else(|| store.and_then(|s| s.updated))
        .or(st_updated)
        .unwrap_or(created);
    let summary = util::clean_summary(
        &title.unwrap_or_else(|| format!("Antigravity conversation {}", js::slice(&rec.id, 0, Some(8)))),
        80,
    );
    let mut s = Session::new(source);
    s.order = RECORD_ORDER;
    s.id = rec.id.clone();
    s.repo = Some(util::repo_from_cwd(&cwd));
    s.cwd = cwd;
    s.lines = live
        .and_then(|l| l.step_count)
        .or_else(|| state.and_then(|st| st.step_count))
        .or_else(|| store.and_then(|st| st.step_count))
        .unwrap_or(artifacts.len() as f64);
    s.bytes = bytes;
    s.created_at = created;
    s.updated_at = updated;
    s.original_path = rec.conversation_path.clone().or_else(|| rec.brain_dir.clone()).unwrap_or_else(|| store_root.to_string());
    s.summary = Some(summary);
    s.model = live.and_then(|l| l.model.clone()).filter(|m| !m.is_empty());
    Some(s)
}

fn legacy_session(path: &str, prefixed: Option<&str>) -> Option<Session> {
    let entries = parse_legacy_file(path);
    let relevant: Vec<&LegacyEntry> = entries.iter().filter(|e| is_conv(e)).collect();
    if relevant.is_empty() {
        return None;
    }
    let md = std::fs::metadata(path).ok();
    let mtime = md.as_ref().map(util::mtime).unwrap_or_else(Date::now);
    let ext = util::extname(path);
    let id = prefixed.map(String::from).unwrap_or_else(|| format!("legacy:{}", util::basename_ext(path, &ext)));
    let first_user = relevant.iter().find(|e| e.ty == "user");
    let mut s = Session::new(SOURCE);
    s.order = RECORD_ORDER;
    s.repo = Some("antigravity".into());
    s.lines = relevant.len() as f64;
    s.bytes = md.as_ref().map(|m| m.len() as f64).unwrap_or(0.0);
    s.created_at = parse_timestamp(Some(&relevant[0].timestamp), Some(mtime)).unwrap_or(mtime);
    s.updated_at = parse_timestamp(Some(&relevant[relevant.len() - 1].timestamp), Some(mtime)).unwrap_or(mtime);
    s.original_path = path.to_string();
    s.summary = Some(match first_user {
        Some(u) => util::clean_summary(&u.content, 80),
        None => format!("Antigravity legacy session {id}"),
    });
    s.id = id;
    Some(s)
}

pub fn parse(_o: &ParseOptions) -> Vec<Session> {
    let ide = root();
    let mut r = Records::default();
    discover_conversations(&mut r, &ide);
    discover_brain(&mut r, &ide);
    discover_store_summaries(&mut r, &util::join(&ide, &[IDE_SUMMARY_FILE]));
    discover_state(&mut r);
    discover_live(&mut r);
    discover_legacy(&mut r);
    let mut out: Vec<Session> = r.list.iter().filter_map(|rec| session_from_record(rec, SOURCE, &ide)).collect();
    util::sort_by_updated_desc(&mut out);
    out
}

/// Antigravity CLI (`agy`) sessions, found offline in its own store (its language server runs inside
/// the CLI process, so there is no RPC to discover them).
pub fn parse_agy(_o: &ParseOptions) -> Vec<Session> {
    let cli = cli_root();
    let mut r = Records::default();
    discover_conversations(&mut r, &cli);
    discover_brain(&mut r, &cli);
    discover_store_summaries(&mut r, &util::join(&cli, &[CLI_SUMMARY_FILE]));
    let mut out: Vec<Session> = r.list.iter().filter_map(|rec| session_from_record(rec, CLI_SOURCE, &cli)).collect();
    util::sort_by_updated_desc(&mut out);
    out
}

// ── Context ──────────────────────────────────────────────────────────────────

fn session_key(s: &Session) -> String {
    s.id.strip_prefix("legacy:").unwrap_or(&s.id).to_string()
}

fn brain_dir_for(s: &Session) -> Option<String> {
    let id = session_key(s);
    let direct = util::join(&brain_root(), &[&id]);
    if util::exists(&direct) {
        return Some(direct);
    }
    let parent = util::dirname(&s.original_path);
    if util::basename(&parent) == id && has_brain_artifacts(&parent) {
        return Some(parent);
    }
    None
}

fn pending_from_markdown(md: &str) -> Vec<String> {
    let re = crate::re!(
        r"^[\s\x{FEFF}]*[-*][\s\x{FEFF}]+\[(?i:(?: |todo|pending|in_progress))\][\s\x{FEFF}]+([^\n\r\x{2028}\x{2029}]+)$"
    );
    md.split('\n')
        .filter_map(|l| re.captures(l).map(|c| c[1].to_string()))
        .filter(|m| !m.is_empty())
        .map(|m| js::trim(&m).to_string())
        .collect()
}

fn unique(v: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for s in v {
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

fn offline_artifacts(brain: Option<&str>) -> (Vec<Message>, Vec<String>, String) {
    let Some(dir) = brain else {
        return (vec![], vec![], "Antigravity stores the persisted transcript in conversation .pb files. Start Antigravity to extract full live steps; offline handoff artifacts were not available for this session.".into());
    };
    let (mut msgs, mut pending, mut compact) = (vec![], vec![], vec![]);
    let read = |b: &str| find_brain_artifact(dir, b).and_then(|p| read_artifact(&p)).filter(|t| !t.is_empty());
    if let Some(task) = read("task.md") {
        let content = first_heading(&task).unwrap_or_else(|| util::clean_summary(&task, 100));
        msgs.push(Message::new(Role::User, content));
        pending.extend(pending_from_markdown(&task));
        compact.push(format!("Task artifact: {}", util::clean_summary(&task, 180)));
    }
    if let Some(plan) = read("implementation_plan.md") {
        msgs.push(Message::new(Role::Assistant, format!("Implementation plan:\n\n{plan}")));
        pending.extend(pending_from_markdown(&plan));
        compact.push("implementation_plan.md is available in the Antigravity brain folder.".into());
    }
    if let Some(walk) = read("walkthrough.md") {
        msgs.push(Message::new(Role::Assistant, format!("Walkthrough:\n\n{walk}")));
        pending.extend(pending_from_markdown(&walk));
        compact.push("walkthrough.md is available in the Antigravity brain folder.".into());
    }
    let summary = if compact.is_empty() {
        "Full raw transcript extraction requires the running Antigravity language server.".to_string()
    } else {
        format!("{} Full raw transcript extraction requires the running Antigravity language server.", compact.join(" "))
    };
    (msgs, unique(pending), summary)
}

fn parse_prompt_messages(raw: &[Value]) -> Vec<Message> {
    let mut out = vec![];
    for item in raw {
        let Some(o) = item.as_object() else { continue };
        let Some(prompt) = first_string(o, &["prompt", "content", "text"]) else { continue };
        let source = first_string(o, &["source", "role"]).unwrap_or_default();
        let role = match source.as_str() {
            "CHAT_MESSAGE_SOURCE_USER" | "user" => Role::User,
            "CHAT_MESSAGE_SOURCE_SYSTEM" | "system" => Role::System,
            _ => Role::Assistant,
        };
        out.push(Message::new(role, prompt));
    }
    out
}

fn tail_from_trajectory(traj: &Rec, steps: &[Message]) -> Vec<Message> {
    let meta = traj.get("generatorMetadata").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let prompts = meta.iter().rev().find_map(|item| {
        let o = item.as_object()?;
        let mp = record_at(o, "chatModel").get("messagePrompts")?.as_array()?.clone();
        (!mp.is_empty()).then_some(mp)
    });
    let Some(prompts) = prompts else { return vec![] };
    let pm = parse_prompt_messages(&prompts);
    let Some(last_user) = steps.iter().rev().find(|m| m.role == Role::User && js::len(&m.content) > 20) else {
        return vec![];
    };
    let needle = js::slice(&last_user.content, 0, Some(50));
    let idx = pm.iter().rposition(|m| m.role == Role::User && js::index_of(&m.content, &needle).is_some());
    match idx {
        Some(i) if i < pm.len() - 1 => pm[i + 1..].to_vec(),
        _ => vec![],
    }
}

fn parse_tool_arguments(raw: Option<&Value>) -> Option<Value> {
    match raw {
        Some(Value::Object(_)) => raw.cloned(),
        Some(Value::String(s)) if !js::trim(s).is_empty() => match js::parse(s) {
            Some(v @ Value::Object(_)) => Some(v),
            Some(_) => None,
            None => Some(serde_json::json!({ "value": s })),
        },
        _ => None,
    }
}

fn text_items(items: Option<&Value>) -> String {
    let Some(Value::Array(a)) = items else { return String::new() };
    let parts: Vec<String> = a
        .iter()
        .map(|i| i.as_object().and_then(|o| first_string(o, &["text", "content", "prompt"])).unwrap_or_default())
        .filter(|s| !s.is_empty())
        .collect();
    js::trim(&parts.join("\n")).to_string()
}

fn extract_file_path(r: &Rec) -> Option<String> {
    if let Some(d) = first_string(r, &["filePath", "file_path", "path", "absolutePath", "workspacePath"]) {
        return Some(normalize_cwd(Some(d.clone())).unwrap_or(d));
    }
    r.values().find_map(|v| v.as_object().and_then(extract_file_path))
}

fn nullish<'a>(r: &'a Rec, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|k| r.get(*k).filter(|v| !v.is_null()))
}

fn summarize_generic(col: &mut Collector, name: &str, input: Option<&Value>, result: Option<&Value>, is_error: bool) {
    let params = stringify_preview(input, 100);
    let res = stringify_preview(result, 100);
    let s = mcp_summary(name, params.as_deref().unwrap_or(""), res.as_deref());
    let data = SampleData::Mcp {
        tool_name: name.to_string(),
        params: params.filter(|p| !p.is_empty()),
        result: res.filter(|r| !r.is_empty()),
    };
    col.add(name, s, AddOpts { data: Some(data), is_error, ..Default::default() });
}

fn summarize_tool_step(ty: &str, d: &Rec, col: &mut Collector) {
    if ty == "CORTEX_STEP_TYPE_RUN_COMMAND" {
        let Some(cmd) = first_string(d, &["command", "commandLine", "cmd"]) else { return };
        let output = first_string(d, &["output", "stdout", "stderr", "result"]);
        let data = SampleData::Shell {
            command: cmd.clone(),
            exit_code: None,
            stdout_tail: output.as_ref().map(|o| js::slice(o, -500, None)),
            errored: false,
            error_message: None,
        };
        col.add("run_command", shell_summary(&cmd, output.as_deref()), AddOpts { data: Some(data), ..Default::default() });
        return;
    }
    if ty == "CORTEX_STEP_TYPE_VIEW_FILE" {
        let Some(fp) = extract_file_path(d) else { return };
        let data = SampleData::Read { file_path: fp.clone(), line_start: None, line_end: None };
        col.add("view_file", file_summary("read", &fp, None, false), AddOpts { data: Some(data), ..Default::default() });
        return;
    }
    let name = first_string(d, &["toolName", "name", "displayName"])
        .unwrap_or_else(|| js::to_lower(ty.strip_prefix("CORTEX_STEP_TYPE_").unwrap_or(ty)));
    let input = nullish(d, &["input", "args", "arguments"]);
    let result = nullish(d, &["output", "result", "error"]);
    let fp = extract_file_path(d);
    let patch = first_string(d, &["patch", "diff", "textDiff"]);
    let is_error = is_non_empty_str(d.get("error"));
    if let Some(fp) = fp.filter(|f| !f.is_empty()) {
        if crate::re!(r"(?i)write|edit|patch|replace|create").is_match(&name) {
            let stats = patch.as_deref().map(util::count_diff_stats);
            let op = if patch.is_some() { "edit" } else { "write" };
            let data = match &patch {
                Some(p) => SampleData::Edit {
                    file_path: fp.clone(),
                    diff: Some(js::slice(p, 0, Some(2000))),
                    diff_stats: stats,
                    error_message: None,
                },
                None => SampleData::Write { file_path: fp.clone(), is_new_file: None, diff: None, diff_stats: None, error_message: None },
            };
            col.add(
                &name,
                file_summary(op, &fp, stats, false),
                AddOpts { data: Some(data), file_path: Some(fp), is_write: true, is_error },
            );
            return;
        }
    }
    summarize_generic(col, &name, input, result, is_error);
}

fn step_timestamp(step: &Rec, fallback: Date) -> Date {
    let meta = record_at(step, "metadata");
    parse_timestamp(first_string(step, &["createdTime", "timestamp", "startTime"]).as_deref(), None)
        .or_else(|| parse_timestamp(first_string(&meta, &["createdTime", "timestamp", "startTime"]).as_deref(), None))
        .or_else(|| date_from_epoch(first_number(step, &["createdAt", "timeCreated"])))
        .unwrap_or(fallback)
}

fn planner_message(step: &Rec, ts: Date, notes: &mut Notes, has_notes: &mut bool) -> Option<Message> {
    let pr = record_at(step, "plannerResponse");
    if pr.is_empty() {
        return None;
    }
    if let Some(t) = first_string(&pr, &["thinking", "thought", "reasoning"]) {
        *has_notes = true;
        if notes.reasoning.len() < 10 {
            notes.reasoning.push(truncate(&t, 500));
        }
    }
    let content = first_string(&pr, &["modifiedResponse", "response", "textContent", "content", "text"]);
    let mut calls = vec![];
    if let Some(Value::Array(raw)) = pr.get("toolCalls") {
        for tc in raw {
            let Some(o) = tc.as_object() else { continue };
            let Some(name) = first_string(o, &["name", "toolName"]) else { continue };
            calls.push(ToolCall {
                name,
                id: first_string(o, &["id", "callId"]),
                arguments: parse_tool_arguments(nullish(o, &["argumentsJson", "arguments", "args"])),
                result: None,
                success: None,
            });
        }
    }
    if content.is_none() && calls.is_empty() {
        return None;
    }
    let text = content.unwrap_or_else(|| {
        format!("[tool calls: {}]", calls.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", "))
    });
    let mut m = Message::new(Role::Assistant, text);
    m.timestamp = Some(ts);
    m.tool_calls = calls;
    Some(m)
}

fn user_message(step: &Rec, ts: Date) -> Option<Message> {
    let ui = record_at(step, "userInput");
    let src = if !ui.is_empty() { ui } else { record_at(step, "askUserQuestion") };
    let text = first_string(&src, &["userResponse", "question", "text", "content", "prompt"])
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| text_items(src.get("items")));
    if text.is_empty() {
        return None;
    }
    let mut m = Message::new(Role::User, text);
    m.timestamp = Some(ts);
    Some(m)
}

fn step_data(ty: &str, step: &Rec) -> Rec {
    match ty {
        "CORTEX_STEP_TYPE_RUN_COMMAND" => record_at(step, "runCommand"),
        "CORTEX_STEP_TYPE_COMMAND_STATUS" => record_at(step, "commandStatus"),
        "CORTEX_STEP_TYPE_VIEW_FILE" => record_at(step, "viewFile"),
        "CORTEX_STEP_TYPE_TOOL_EXECUTION" => record_at(step, "toolExecution"),
        _ => step.clone(),
    }
}

struct LiveExtraction {
    messages: Vec<Message>,
    tools: Vec<ToolSummary>,
    files: Vec<String>,
    pending: Vec<String>,
    notes: Option<Notes>,
}

fn extract_from_steps(steps: &[Value], cfg: &Config, fallback: Date) -> LiveExtraction {
    let mut messages = vec![];
    let mut col = Collector::new(cfg);
    let mut pending = vec![];
    let mut notes = Notes::default();
    let mut has_notes = false;
    let max = cfg.pending_tasks.max_tasks;
    for raw in steps {
        let Some(step) = raw.as_object() else { continue };
        let ty = first_string(step, &["type"]).unwrap_or_default();
        let ts = step_timestamp(step, fallback);
        match ty.as_str() {
            "CORTEX_STEP_TYPE_USER_INPUT" | "CORTEX_STEP_TYPE_ASK_USER_QUESTION" => {
                if let Some(m) = user_message(step, ts) {
                    messages.push(m);
                }
            }
            "CORTEX_STEP_TYPE_PLANNER_RESPONSE" => {
                if let Some(m) = planner_message(step, ts, &mut notes, &mut has_notes) {
                    pending.extend(pending_from_markdown(&m.content).into_iter().take(max));
                    messages.push(m);
                }
            }
            "CORTEX_STEP_TYPE_RUN_COMMAND"
            | "CORTEX_STEP_TYPE_COMMAND_STATUS"
            | "CORTEX_STEP_TYPE_VIEW_FILE"
            | "CORTEX_STEP_TYPE_TOOL_EXECUTION" => summarize_tool_step(&ty, &step_data(&ty, step), &mut col),
            _ => {}
        }
    }
    LiveExtraction {
        messages,
        files: col.files_modified(),
        tools: col.summaries(),
        pending: unique(pending).into_iter().take(max).collect(),
        notes: has_notes.then_some(notes),
    }
}

fn steps_of(resp: Option<&Value>) -> Vec<Value> {
    let Some(r) = resp.and_then(|v| v.as_object()) else { return vec![] };
    if let Some(Value::Array(a)) = r.get("steps") {
        return a.clone();
    }
    match record_at(r, "trajectory").get("steps") {
        Some(Value::Array(a)) => a.clone(),
        _ => vec![],
    }
}

fn extract_live(s: &Session, cfg: &Config, pre: Option<RpcConnection>) -> Option<LiveExtraction> {
    let conn = match pre {
        Some(c) => c,
        None => find_rpc_connection()?,
    };
    let payload = serde_json::json!({ "cascadeId": session_key(s) });
    let first = call_rpc(&conn, "GetCascadeTrajectorySteps", &payload);
    let mut steps = steps_of(first.as_ref());
    let mut traj: Option<Rec> = None;
    if steps.is_empty() {
        if let Some(Value::Object(fb)) = call_rpc(&conn, "GetCascadeTrajectory", &payload) {
            traj = Some(record_at(&fb, "trajectory"));
            steps = steps_of(Some(&Value::Object(fb)));
        }
    } else if let Some(Value::Object(tr)) = call_rpc(&conn, "GetCascadeTrajectory", &payload) {
        traj = Some(record_at(&tr, "trajectory"));
    }
    if steps.is_empty() {
        return None;
    }
    let mut ex = extract_from_steps(&steps, cfg, s.updated_at);
    if let Some(t) = traj {
        let tail = tail_from_trajectory(&t, &ex.messages);
        ex.messages.extend(tail);
    }
    Some(ex)
}

fn live_has_content(l: &LiveExtraction) -> bool {
    !l.messages.is_empty() || !l.tools.is_empty() || !l.files.is_empty() || !l.pending.is_empty() || l.notes.is_some()
}

fn live_context(s: &Session, l: LiveExtraction, cfg: &Config) -> Result<Context, String> {
    let recent = util::trim_messages(&l.messages, cfg.recent_messages);
    let md = markdown::generate(s, &recent, &l.files, &l.pending, &l.tools, l.notes.as_ref(), cfg, &[])?;
    Ok(Context {
        session: s.clone(),
        recent_messages: recent,
        files_modified: l.files,
        pending_tasks: l.pending,
        tool_summaries: l.tools,
        notes: l.notes,
        timeline: vec![],
        markdown: md,
    })
}

fn should_auto_launch() -> bool {
    use std::io::IsTerminal;
    if std::env::var("ANTIGRAVITY_DISABLE_RPC").as_deref() == Ok("1") {
        return false;
    }
    let explicit = std::env::var("CONTINUES_LAUNCH_ANTIGRAVITY").ok().map(|v| js::trim(&v).to_string());
    match explicit.as_deref() {
        Some("0" | "false" | "no") => false,
        Some("1" | "true" | "yes") => true,
        _ => std::io::stdout().is_terminal(),
    }
}

fn env_ms(name: &str, fallback: f64) -> f64 {
    let Some(raw) = std::env::var(name).ok().map(|v| js::trim(&v).to_string()).filter(|v| !v.is_empty()) else {
        return fallback;
    };
    let p = js_number(&raw);
    if p.is_finite() && p >= 0.0 { p } else { fallback }
}

fn try_auto_launch() -> Option<RpcConnection> {
    if !should_auto_launch() || find_rpc_connection().is_some() {
        return None;
    }
    use std::os::unix::process::CommandExt;
    let spawned = std::process::Command::new("antigravity")
        .process_group(0)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if spawned.is_err() {
        // Node reports ENOENT asynchronously, after spawn() already returned true; the TS flow still polls.
        crate::log::debug("antigravity: spawned IDE process error");
    }
    crate::log::warn(
        "antigravity: language server is offline \u{2014} launching the IDE to read the encrypted transcript\u{2026} (set CONTINUES_LAUNCH_ANTIGRAVITY=0 to skip)",
    );
    let timeout = env_ms("CONTINUES_LAUNCH_TIMEOUT_MS", 25_000.0);
    let interval = env_ms("CONTINUES_LAUNCH_POLL_INTERVAL_MS", 500.0);
    let start = Instant::now();
    let deadline = start + Duration::from_secs_f64(timeout / 1000.0);
    let mut conn = find_rpc_connection();
    while conn.is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_secs_f64(interval / 1000.0));
        conn = find_rpc_connection();
    }
    match &conn {
        Some(_) => crate::log::warn(&format!(
            "antigravity: language server connected in {}s.",
            js::to_fixed(start.elapsed().as_secs_f64(), 1)
        )),
        None => crate::log::warn(&format!(
            "antigravity: language server did not come online within {}s \u{2014} falling back to offline brain artifacts.",
            js::num(timeout / 1000.0)
        )),
    }
    conn
}

fn offline_context(s: &Session, cfg: &Config) -> Result<Context, String> {
    let brain = brain_dir_for(s);
    let (msgs, pending, compact) = offline_artifacts(brain.as_deref());
    let recent = util::trim_messages(&msgs, cfg.recent_messages);
    let notes = Notes { compact_summary: Some(compact), ..Default::default() };
    let pending: Vec<String> = pending.into_iter().take(cfg.pending_tasks.max_tasks).collect();
    let md = markdown::generate(s, &recent, &[], &pending, &[], Some(&notes), cfg, &[])?;
    Ok(Context {
        session: s.clone(),
        recent_messages: recent,
        files_modified: vec![],
        pending_tasks: pending,
        tool_summaries: vec![],
        notes: Some(notes),
        timeline: vec![],
        markdown: md,
    })
}

pub fn extract(s: &Session, cfg: &Config) -> Result<Context, String> {
    if s.id.starts_with("legacy:") {
        let msgs: Vec<Message> = parse_legacy_file(&s.original_path)
            .into_iter()
            .filter(is_conv)
            .map(|e| {
                let role = if e.ty == "user" { Role::User } else { Role::Assistant };
                let mut m = Message::new(role, e.content);
                m.timestamp = parse_timestamp(Some(&e.timestamp), Some(s.updated_at));
                m
            })
            .collect();
        let recent = util::trim_messages(&msgs, cfg.recent_messages);
        let md = markdown::generate(s, &recent, &[], &[], &[], None, cfg, &[])?;
        return Ok(Context {
            session: s.clone(),
            recent_messages: recent,
            files_modified: vec![],
            pending_tasks: vec![],
            tool_summaries: vec![],
            notes: None,
            timeline: vec![],
            markdown: md,
        });
    }
    if let Some(l) = extract_live(s, cfg, None).filter(live_has_content) {
        return live_context(s, l, cfg);
    }
    if let Some(conn) = try_auto_launch() {
        if let Some(l) = extract_live(s, cfg, Some(conn)).filter(live_has_content) {
            return live_context(s, l, cfg);
        }
    }
    offline_context(s, cfg)
}

// ── Antigravity CLI (`agy`) context ──────────────────────────────────────────

/// `blobText`: TEXT as is, BLOB (byte array) decoded as UTF-8.
fn blob_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => {
            let b: Vec<u8> = a.iter().map(|x| x.as_u64().unwrap_or(0) as u8).collect();
            String::from_utf8_lossy(&b).into_owned()
        }
        _ => String::new(),
    }
}

/// `[[stepIndex, byteOffset], ...]` from the FTS offset columns.
fn step_offsets(v: Option<&Value>) -> Vec<(f64, f64)> {
    let t = blob_text(v);
    if t.is_empty() {
        return vec![];
    }
    let Some(Value::Array(a)) = js::parse(&t) else { return vec![] };
    a.iter()
        .filter_map(|p| {
            let p = p.as_array()?;
            Some((p.first()?.as_f64()?, p.get(1)?.as_f64()?))
        })
        .collect()
}

/// Split an FTS body into per-step texts at UTF-8 byte offsets (`Buffer.subarray` clamps).
fn split_step_body(body: Option<&Value>, offs: &[(f64, f64)]) -> Vec<(f64, String)> {
    let text = blob_text(body);
    let bytes = text.as_bytes();
    let len = bytes.len() as f64;
    let clamp = |x: f64| x.max(0.0).min(len) as usize;
    offs.iter()
        .enumerate()
        .map(|(i, (step, start))| {
            let end = offs.get(i + 1).map(|o| o.1).unwrap_or(len);
            let (a, b) = (clamp(*start), clamp(start.max(end)));
            (*step, js::trim(&String::from_utf8_lossy(&bytes[a..b.max(a)])).to_string())
        })
        .collect()
}

/// Transcript from the CLI store's full-text index (`conversations_fts_content`).
fn agy_indexed_messages(store_root: &str, id: &str) -> Vec<Message> {
    let Some(db) = sqlite::open_ro(&util::join(store_root, &["conversation_summaries.db"])) else { return vec![] };
    let Ok(rows) = sqlite::all(
        &db,
        "SELECT c1, c8, c9, c13, c14 FROM conversations_fts_content WHERE c0 = ? AND c1 >= 0 ORDER BY c1",
        &[&id],
    ) else {
        return vec![];
    };
    let mut pieces: Vec<(f64, f64, Role, String)> = vec![];
    for row in &rows {
        for (step, t) in split_step_body(row.get("c13"), &step_offsets(row.get("c8"))) {
            pieces.push((step, 0.0, Role::User, t));
        }
        for (step, t) in split_step_body(row.get("c14"), &step_offsets(row.get("c9"))) {
            pieces.push((step, 1.0, Role::Assistant, t));
        }
    }
    pieces.retain(|p| !p.3.is_empty());
    util::stable_sort_by(&mut pieces, |a, b| {
        let d = a.0 - b.0;
        if d != 0.0 { d } else { a.1 - b.1 }
    });
    pieces.into_iter().map(|p| Message::new(p.2, p.3)).collect()
}

pub fn extract_agy(s: &Session, cfg: &Config) -> Result<Context, String> {
    let cli = cli_root();
    let brain = util::join(&cli, &["brain", &s.id]);
    let artifacts = util::exists(&brain).then(|| offline_artifacts(Some(&brain)));
    let indexed = agy_indexed_messages(&cli, &s.id);
    let messages = if !indexed.is_empty() { indexed } else { artifacts.as_ref().map(|a| a.0.clone()).unwrap_or_default() };
    let recent = util::trim_messages(&messages, cfg.recent_messages);
    let pending: Vec<String> =
        artifacts.map(|a| a.1).unwrap_or_default().into_iter().take(cfg.pending_tasks.max_tasks).collect();
    let notes = messages.is_empty().then(|| Notes {
        compact_summary: Some(format!(
            "No transcript text was indexed for this Antigravity CLI conversation. Resume it natively with `agy --conversation {}`.",
            s.id
        )),
        ..Default::default()
    });
    let md = markdown::generate(s, &recent, &[], &pending, &[], notes.as_ref(), cfg, &[])?;
    Ok(Context {
        session: s.clone(),
        recent_messages: recent,
        files_modified: vec![],
        pending_tasks: pending,
        tool_summaries: vec![],
        notes,
        timeline: vec![],
        markdown: md,
    })
}
