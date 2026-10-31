//! Cursor agent transcripts (src/parsers/cursor.ts).

use crate::config::Config;
use crate::js::{self, Date};
use crate::markdown;
use crate::summarizer;
use crate::types::*;
use crate::util::{self, Flow};
use rayon::prelude::*;
use serde_json::{json, Map, Value};

const ORDER: &[&str] =
    &["id", "source", "cwd", "repo", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "summary", "model"];
const FIDELITY_WARNING: &str = "Cursor transcript completeness warning: local agent-transcripts are partial exports and may omit tool outputs, images, reasoning, compaction markers, or other hidden SQLite/session state.";

pub fn projects_dir() -> String {
    util::join(&util::home_str(), &[".cursor", "projects"])
}

fn is_record(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Object(_)))
}

fn get_str<'a>(rec: Option<&'a Value>, k: &str) -> Option<&'a str> {
    rec.filter(|r| r.is_object()).and_then(|r| r.get(k)).and_then(|v| v.as_str()).filter(|s| !s.is_empty())
}

fn get_num(rec: Option<&Value>, k: &str) -> f64 {
    rec.and_then(|r| r.get(k)).and_then(|v| v.as_f64()).filter(|f| f.is_finite()).unwrap_or(0.0)
}

fn normalize_blocks(content: Option<&Value>) -> Vec<Value> {
    match content {
        Some(Value::String(s)) => vec![json!({"type": "text", "text": s})],
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|item| {
                let o = item.as_object()?;
                o.get("type")?.as_str()?;
                let mut b: Map<String, Value> = o.clone();
                if !b.get("text").is_some_and(|t| t.is_string()) {
                    b.remove("text");
                }
                Some(Value::Object(b))
            })
            .collect(),
        _ => vec![],
    }
}

/// Whether one content item satisfies `ContentBlockSchema.or(z.object({type, text?}).passthrough())`.
fn block_valid(item: &Value) -> bool {
    let Some(o) = item.as_object() else { return false };
    if !o.get("type").is_some_and(|t| t.is_string()) {
        return false;
    }
    matches!(o.get("text"), None | Some(Value::String(_)))
}

struct Line {
    role: Role,
    content: Vec<Value>,
    raw: Value,
}

fn normalize_line(rec: &Value) -> Option<Line> {
    let o = rec.as_object()?;
    let role = match o.get("role").and_then(|r| r.as_str()) {
        Some("user") => Role::User,
        Some("assistant") => Role::Assistant,
        _ => return None,
    };
    let msg = o.get("message").filter(|m| m.is_object());
    let content = msg.and_then(|m| m.get("content"));
    let schema_ok = matches!(content, Some(Value::Array(a)) if a.iter().all(block_valid));
    let blocks = normalize_blocks(content);
    if !schema_ok && blocks.is_empty() {
        return None;
    }
    Some(Line { role, content: blocks, raw: rec.clone() })
}

fn strip_meta_tags(text: &str) -> String {
    js::trim(&crate::re!(r"(?is)<timestamp>.*?</timestamp>").replace_all(text, "")).to_string()
}

fn clean_user_text(text: &str) -> String {
    js::trim(&strip_meta_tags(&util::clean_user_query_text(text))).to_string()
}

fn is_noise(raw: &str, cleaned: &str, role: Role) -> bool {
    let r = js::trim(raw);
    let c = js::trim(cleaned);
    if c.is_empty() {
        return true;
    }
    if util::is_system_content(r) || util::is_system_content(c) {
        return true;
    }
    if r.starts_with("<system_reminder>") || c.starts_with("<system_reminder>") {
        return true;
    }
    role == Role::User && !util::is_real_user_message(c)
}

fn parse_timestamp_tag(text: &str) -> Option<Date> {
    let tag = crate::re!(r"(?is)<timestamp>(.*?)</timestamp>").captures(text)?;
    if tag[1].is_empty() {
        return None;
    }
    let m = crate::re!(
        r"(?i)(?:[A-Za-z]+,[\s\x{FEFF}]*)?([A-Za-z]+)[\s\x{FEFF}]+([0-9]{1,2}),[\s\x{FEFF}]+([0-9]{4}),[\s\x{FEFF}]+([0-9]{1,2}):([0-9]{2})[\s\x{FEFF}]+([AP]M)[\s\x{FEFF}]*(?:\(UTC([+-])([0-9]{1,2})(?::?([0-9]{2}))?\))?"
    )
    .captures(&tag[1])?;
    let months = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let mon = js::to_lower(&js::head(&m[1], 3));
    let month = months.iter().position(|x| *x == mon)? as i64;
    let year: i64 = m[3].parse().ok()?;
    let day: i64 = m[2].parse().ok()?;
    let mut hour: i64 = m[4].parse().ok()?;
    let minute: i64 = m[5].parse().ok()?;
    let mer = m[6].to_ascii_uppercase();
    if mer == "PM" && hour < 12 {
        hour += 12;
    }
    if mer == "AM" && hour == 12 {
        hour = 0;
    }
    let oh: i64 = m.get(8).map(|x| x.as_str().parse().unwrap_or(0)).unwrap_or(0);
    let om: i64 = m.get(9).map(|x| x.as_str().parse().unwrap_or(0)).unwrap_or(0);
    let signed = if m.get(7).map(|x| x.as_str()) == Some("-") { -(oh * 60 + om) } else { oh * 60 + om };
    // Date.UTC(year, month, day, hour, minute): days/hours roll over like JS.
    let days = js::days_from_civil(year, (month + 1) as u32, 1) + (day - 1);
    let ms = days as f64 * 86_400_000.0 + hour as f64 * 3_600_000.0 + minute as f64 * 60_000.0 - signed as f64 * 60_000.0;
    let d = Date::from_ms(ms);
    d.is_valid().then_some(d)
}

fn parse_date_str(v: Option<&str>) -> Option<Date> {
    let d = js::parse_date(v?);
    d.is_valid().then_some(d)
}

fn line_timestamp(l: &Line) -> Option<Date> {
    let msg = l.raw.get("message").filter(|m| m.is_object());
    let raw = Some(&l.raw);
    let explicit = parse_date_str(get_str(raw, "timestamp"))
        .or_else(|| parse_date_str(get_str(raw, "createdAt")))
        .or_else(|| parse_date_str(get_str(msg, "timestamp")))
        .or_else(|| parse_date_str(get_str(msg, "createdAt")));
    if explicit.is_some() {
        return explicit;
    }
    for b in &l.content {
        if b.get("type").and_then(|t| t.as_str()) != Some("text") {
            continue;
        }
        let Some(t) = b.get("text").and_then(|t| t.as_str()).filter(|t| !t.is_empty()) else { continue };
        if let Some(d) = parse_timestamp_tag(t) {
            return Some(d);
        }
    }
    None
}

fn line_model(l: &Line) -> Option<String> {
    if l.role != Role::Assistant {
        return None;
    }
    let msg = l.raw.get("message").filter(|m| m.is_object());
    get_str(Some(&l.raw), "model").or_else(|| get_str(msg, "model")).map(String::from)
}

fn line_usage(l: &Line) -> Option<Value> {
    if l.role != Role::Assistant {
        return None;
    }
    if is_record(l.raw.get("usage")) {
        return l.raw.get("usage").cloned();
    }
    let msg = l.raw.get("message").filter(|m| m.is_object())?;
    msg.get("usage").filter(|u| u.is_object()).cloned()
}

fn find_transcript_files() -> Vec<String> {
    let root = projects_dir();
    let Some(entries) = util::read_dir_sorted(&root) else { return vec![] };
    let mut files = vec![];
    for e in entries {
        if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let dir = util::join(&root, &[&e.file_name().to_string_lossy(), "agent-transcripts"]);
        files.extend(util::find_files(&dir, true, 2, &|name, full| name.ends_with(".jsonl") && full.contains("agent-transcripts")));
    }
    files
}

fn project_slug_and_dir(path: &str) -> (String, String) {
    let parts: Vec<&str> = path.split('/').collect();
    match parts.iter().position(|p| *p == "projects") {
        Some(i) if i + 1 < parts.len() => (parts[i + 1].to_string(), parts[..i + 2].join("/")),
        _ => (String::new(), String::new()),
    }
}

fn session_id(path: &str) -> String {
    let stem = util::basename_ext(path, ".jsonl");
    if stem == "transcript" {
        let parent = util::basename(&util::dirname(path));
        if !parent.is_empty() && parent != "agent-transcripts" && parent != "subagents" {
            return parent;
        }
    }
    stem
}

fn project_cwd(dir: &str, slug: &str) -> String {
    let fallback = || util::cwd_from_slug(slug);
    if dir.is_empty() {
        return fallback();
    }
    let p = util::join(dir, &["repo.json"]);
    if !util::exists(&p) {
        return fallback();
    }
    let resolved = util::read_json(&p)
        .filter(|v| v.is_object())
        .and_then(|v| ["workspace", "rootPath", "path"].iter().find_map(|k| get_str(Some(&v), k).map(String::from)))
        .unwrap_or_default();
    if resolved.is_empty() { fallback() } else { resolved }
}

pub fn parse(opts: &ParseOptions) -> Vec<Session> {
    let files = find_transcript_files();
    let cwd_cache: std::sync::Mutex<std::collections::HashMap<String, String>> = Default::default();
    let parsed: Vec<Option<Session>> = files
        .par_iter()
        .map(|path| {
            let md = std::fs::metadata(path).ok()?;
            let (lines, bytes) = if opts.lightweight { (0.0, md.len() as f64) } else { util::file_stats(path) };
            let mut first_user = String::new();
            let mut first_ts: Option<Date> = None;
            let mut model: Option<String> = None;
            util::scan_jsonl_head(path, 100, None, |v, _| {
                let Some(l) = normalize_line(v) else { return Flow::Continue };
                if let Some(t) = line_timestamp(&l) {
                    first_ts.get_or_insert(t);
                }
                if model.is_none() {
                    model = line_model(&l);
                }
                if first_user.is_empty() && l.role == Role::User {
                    for b in &l.content {
                        if b.get("type").and_then(|t| t.as_str()) != Some("text") {
                            continue;
                        }
                        let Some(t) = b.get("text").and_then(|t| t.as_str()).filter(|t| !t.is_empty()) else { continue };
                        let c = clean_user_text(t);
                        if !is_noise(t, &c, l.role) {
                            first_user = c;
                            break;
                        }
                    }
                }
                Flow::Continue
            });
            let (slug, dir) = project_slug_and_dir(path);
            let cwd = {
                let cached = cwd_cache.lock().unwrap().get(&dir).cloned();
                match cached {
                    Some(c) => c,
                    None => {
                        let c = project_cwd(&dir, &slug);
                        cwd_cache.lock().unwrap().insert(dir.clone(), c.clone());
                        c
                    }
                }
            };
            let summary = util::clean_summary(&first_user, 50);
            let mut s = Session::new("cursor");
            s.order = ORDER;
            s.id = session_id(path);
            s.repo = Some(util::repo_from_cwd(&cwd));
            s.cwd = cwd;
            s.lines = lines;
            s.bytes = bytes;
            s.created_at = first_ts.unwrap_or_else(|| util::birthtime(&md));
            s.updated_at = util::mtime(&md);
            s.original_path = path.clone();
            s.summary = Some(summary).filter(|x| !x.is_empty());
            s.model = model;
            Some(s)
        })
        .collect();
    let mut order: Vec<String> = vec![];
    let mut by_id: std::collections::HashMap<String, Session> = Default::default();
    for s in parsed.into_iter().flatten() {
        match by_id.get(&s.id) {
            None => {
                order.push(s.id.clone());
                by_id.insert(s.id.clone(), s);
            }
            Some(e) if e.updated_at.0 < s.updated_at.0 => {
                by_id.insert(s.id.clone(), s);
            }
            _ => {}
        }
    }
    let mut out: Vec<Session> = order
        .into_iter()
        .filter_map(|id| by_id.remove(&id))
        .filter(|s| s.bytes > 0.0 && (opts.lightweight || s.lines > 0.0))
        .collect();
    util::sort_by_updated_desc(&mut out);
    out
}

pub fn extract(session: &Session, cfg: &Config) -> Result<Context, String> {
    let lines: Vec<Line> = util::read_jsonl(&session.original_path).iter().filter_map(normalize_line).collect();
    let anthropic: Vec<Value> = lines
        .iter()
        .map(|l| json!({"role": l.role.as_str(), "content": Value::Array(l.content.clone())}))
        .collect();
    let (tools, files) = summarizer::extract_anthropic_tool_data(&anthropic, cfg);
    let mut notes = Notes { reasoning: summarizer::thinking_highlights(&anthropic, 5), fidelity_warnings: vec![FIDELITY_WARNING.into()], ..Default::default() };
    let mut usage_seen = false;
    let (mut ti, mut to) = (0.0, 0.0);
    let mut cache: Option<(f64, f64)> = None;
    for l in &lines {
        if l.role != Role::Assistant {
            continue;
        }
        if let Some(m) = line_model(l) {
            if notes.model.is_none() {
                notes.model = Some(m);
            }
        }
        let Some(u) = line_usage(l) else { continue };
        usage_seen = true;
        ti += get_num(Some(&u), "input_tokens");
        to += get_num(Some(&u), "output_tokens");
        let (cc, cr) = (get_num(Some(&u), "cache_creation_input_tokens"), get_num(Some(&u), "cache_read_input_tokens"));
        if cc != 0.0 || cr != 0.0 {
            let e = cache.get_or_insert((0.0, 0.0));
            e.0 += cc;
            e.1 += cr;
        }
    }
    if usage_seen {
        notes.token_usage = Some((ti, to));
    }
    notes.cache_tokens = cache;
    let mut recent = vec![];
    for l in &lines {
        let mut parts = vec![];
        for b in &l.content {
            if b.get("type").and_then(|t| t.as_str()) != Some("text") {
                continue;
            }
            let Some(t) = b.get("text").and_then(|t| t.as_str()).filter(|t| !t.is_empty()) else { continue };
            let cleaned = if l.role == Role::User { clean_user_text(t) } else { strip_meta_tags(t) };
            if is_noise(t, &cleaned, l.role) {
                continue;
            }
            if !cleaned.is_empty() {
                parts.push(cleaned);
            }
        }
        let text = js::trim(&parts.join("\n")).to_string();
        if text.is_empty() {
            continue;
        }
        let mut m = Message::new(l.role, text);
        m.timestamp = line_timestamp(l);
        recent.push(m);
    }
    let trimmed = util::tail_slice(&recent, cfg.recent_messages).to_vec();
    let md = markdown::generate(session, &trimmed, &files, &[], &tools, Some(&notes), cfg, &[])?;
    Ok(Context { session: session.clone(), recent_messages: trimmed, files_modified: files, pending_tasks: vec![], tool_summaries: tools, notes: Some(notes), timeline: vec![], markdown: md })
}
