//! DeepSeek Harness (src/parsers/dst.ts). Session logs are zstd-compressed JSONL (multi-frame).
//!
//! Discovery must count every line that parses as a JSON object and track the last numeric `time`, so every
//! line is validated; only the few record types that carry metadata are fully parsed.

use crate::config::Config;
use crate::js;
use crate::markdown;
use crate::summarizer::{self, truncate, AddOpts, Collector};
use crate::types::*;
use crate::util;
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::Value;

const ORDER: &[&str] =
    &["id", "source", "cwd", "repo", "summary", "model", "createdAt", "updatedAt", "lines", "bytes", "originalPath"];

fn sessions_dir() -> String {
    let home = std::env::var("DSH_HOME").unwrap_or_else(|_| util::join(&util::home_str(), &[".dsh"]));
    util::join(&home, &["sessions"])
}

/// Discovery input set (also the index stamp).
pub fn session_files() -> Vec<String> {
    let dir = sessions_dir();
    if !util::exists(&dir) {
        return vec![];
    }
    util::find_files(&dir, true, 2, &|name, _| crate::re!(r"(?i)^session.*\.jsonl(?:\.zstd)?\z").is_match(name))
}

/// `readDstSessionText`: decompressed (or plain) text, decoded as UTF-8 (lossy).
pub fn read_session_bytes(path: &str) -> Option<Vec<u8>> {
    let raw = std::fs::read(path).ok()?;
    if !path.ends_with(".zstd") {
        return Some(raw);
    }
    zstd::stream::decode_all(&raw[..]).ok()
}

pub fn read_session_text(path: &str) -> Option<String> {
    read_session_bytes(path).map(|b| String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

fn as_str(v: Option<&Value>) -> Option<String> {
    v.and_then(|x| x.as_str()).filter(|s| !s.is_empty()).map(String::from)
}

fn as_num(v: Option<&Value>) -> Option<f64> {
    v.and_then(|x| x.as_f64()).filter(|f| f.is_finite())
}

fn record_data(r: &Value) -> Option<&Value> {
    r.get("data").filter(|d| d.is_object() || d.is_array())
}

fn messages_from_record(r: &Value) -> Vec<&Value> {
    let Some(data) = record_data(r) else { return vec![] };
    match r.get("type").and_then(|t| t.as_str()) {
        Some("assistant/message") | Some("system/message") => {
            data.get("message").filter(|m| m.is_object() || m.is_array()).into_iter().collect()
        }
        Some("agent/inbox/spliced") => match data.get("inserted") {
            Some(Value::Array(a)) => a.iter().filter(|m| m.is_object() || m.is_array()).collect(),
            _ => vec![],
        },
        _ => vec![],
    }
}

fn text_from_content(c: Option<&Value>) -> String {
    match c {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => {
            let mut parts = vec![];
            for b in a {
                if !(b.is_object() || b.is_array()) {
                    continue;
                }
                let ty = b.get("type");
                if ty.is_none() || ty.and_then(|t| t.as_str()) == Some("text") {
                    if let Some(t) = as_str(b.get("text")) {
                        parts.push(t);
                    }
                }
            }
            parts.join("\n\n")
        }
        _ => String::new(),
    }
}

#[derive(Deserialize)]
struct Light {
    #[serde(rename = "type", default)]
    ty: Option<Value>,
    #[serde(default)]
    time: Option<Value>,
}

const META_TYPES: [&str; 6] =
    ["session", "session/title", "request/header", "assistant/message", "system/message", "agent/inbox/spliced"];

#[derive(Default)]
struct Scan {
    id: Option<String>,
    cwd: Option<String>,
    created_ms: Option<f64>,
    last_ms: Option<f64>,
    title: Option<String>,
    model: Option<String>,
    first_user: Option<String>,
    count: f64,
}

/// JS `JSON.parse(line)` is an object (arrays count too: `typeof [] === 'object'`).
fn parse_record(line: &str) -> Option<Value> {
    match serde_json::from_str::<Value>(line) {
        Ok(v @ (Value::Object(_) | Value::Array(_))) => Some(v),
        _ => None,
    }
}

/// Discovery scan over the decompressed text, streamed line by line (lines are split on `\n`, as TS
/// splits the whole decoded text; UTF-8 decoding per line equals decoding the whole text).
fn scan_file(path: &str) -> Option<Scan> {
    use std::io::{BufRead, BufReader, Read};
    let file = std::fs::File::open(path).ok()?;
    let reader: Box<dyn Read> =
        if path.ends_with(".zstd") { Box::new(zstd::stream::read::Decoder::new(file).ok()?) } else { Box::new(file) };
    let mut r = BufReader::with_capacity(256 * 1024, reader);
    let mut s = Scan::default();
    let mut buf = Vec::with_capacity(64 * 1024);
    let mut total = 0usize;
    loop {
        buf.clear();
        let n = r.read_until(b'\n', &mut buf).ok()?;
        if n == 0 {
            break;
        }
        total += n;
        let line = if buf.last() == Some(&b'\n') { &buf[..buf.len() - 1] } else { &buf[..] };
        scan_line(&mut s, line);
    }
    (total > 0).then_some(s)
}

#[cfg(test)]
fn scan_records(text: &[u8]) -> Scan {
    let mut s = Scan::default();
    for raw in text.split(|b| *b == b'\n') {
        scan_line(&mut s, raw);
    }
    s
}

fn scan_line(s: &mut Scan, raw: &[u8]) {
    // single pass; `continue` ends processing of this line
    for raw in std::iter::once(raw) {
        let line_cow = String::from_utf8_lossy(raw);
        let line = js::trim(&line_cow);
        if line.is_empty() {
            continue;
        }
        let first = line.as_bytes()[0];
        if first != b'{' && first != b'[' {
            continue; // primitives and garbage never count
        }
        let light: Option<Light> = if first == b'{' { serde_json::from_str(line).ok() } else { None };
        let (ty, time, full) = match light {
            Some(l) => {
                let ty = l.ty.as_ref().and_then(|t| t.as_str()).map(String::from);
                let interesting = ty.as_deref().is_some_and(|t| META_TYPES.contains(&t));
                if interesting {
                    match parse_record(line) {
                        Some(v) => (ty, l.time, Some(v)),
                        None => continue,
                    }
                } else {
                    (ty, l.time, None)
                }
            }
            None => match parse_record(line) {
                Some(v) => {
                    let ty = v.get("type").and_then(|t| t.as_str()).map(String::from);
                    let time = v.get("time").cloned();
                    (ty, time, Some(v))
                }
                None => continue,
            },
        };
        s.count += 1.0;
        if let Some(t) = as_num(time.as_ref()) {
            s.last_ms = Some(t);
        }
        let Some(rec) = full else { continue };
        match ty.as_deref() {
            Some("session") => {
                if s.id.is_none() {
                    s.id = as_str(rec.get("id"));
                }
                if s.cwd.is_none() {
                    s.cwd = as_str(rec.get("cwd"));
                }
                if s.created_ms.is_none_or(|c| c == 0.0) {
                    s.created_ms = as_num(rec.get("createdAt")).or(s.created_ms.filter(|c| *c != 0.0));
                }
                continue;
            }
            Some("session/title") => {
                if let Some(t) = as_str(record_data(&rec).and_then(|d| d.get("title"))) {
                    s.title = Some(t);
                }
                continue;
            }
            Some("request/header") => {
                let cfg = record_data(&rec).and_then(|d| d.get("header")).and_then(|h| h.get("config"));
                if let Some(m) = as_str(cfg.and_then(|c| c.get("model"))) {
                    s.model = Some(m);
                }
                continue;
            }
            _ => {}
        }
        if s.first_user.is_some() {
            continue;
        }
        for m in messages_from_record(&rec) {
            if m.get("role").and_then(|r| r.as_str()) != Some("user") {
                continue;
            }
            let text = text_from_content(m.get("content"));
            if !text.is_empty() && !util::is_system_content(&text) {
                s.first_user = Some(text);
            }
        }
    }
}

pub fn parse(opts: &ParseOptions) -> Vec<Session> {
    let parsed: Vec<Option<Session>> = session_files()
        .par_iter()
        .map(|path| {
            let scan = scan_file(path)?;
            let id = scan.id.clone().unwrap_or_else(|| util::basename(&util::dirname(path)));
            let cwd = scan.cwd.clone().or_else(|| {
                let dir = util::basename(&util::dirname(&util::dirname(path)));
                let slug = dir.trim_matches('-');
                if slug.is_empty() { None } else { Some(util::cwd_from_slug(slug)) }
            });
            let cwd = cwd.unwrap_or_default();
            if let Some(c) = &opts.cwd {
                if util::resolve(&cwd) != util::resolve(c) {
                    return None;
                }
            }
            let md = std::fs::metadata(path).ok()?;
            let mtime_ms = md.modified().map(js::Date::ms_f64).unwrap_or(f64::NAN);
            let mut s = Session::new("dst");
            s.order = ORDER;
            s.id = id;
            s.repo = Some(util::repo_from_cwd(&cwd));
            s.cwd = cwd;
            s.summary = Some(util::clean_summary(scan.title.as_deref().or(scan.first_user.as_deref()).unwrap_or(""), 50));
            s.model = scan.model;
            s.created_at = js::Date::from_ms(scan.created_ms.unwrap_or(mtime_ms));
            s.updated_at = js::Date::from_ms(scan.last_ms.unwrap_or(mtime_ms));
            s.lines = scan.count;
            s.bytes = md.len() as f64;
            s.original_path = path.clone();
            Some(s)
        })
        .collect();
    let mut out: Vec<Session> = parsed.into_iter().flatten().collect();
    util::sort_by_updated_desc(&mut out);
    out
}

fn first_string(args: Option<&Value>, keys: &[&str]) -> Option<String> {
    let a = args?;
    keys.iter().find_map(|k| as_str(a.get(*k)))
}

fn parse_arguments(raw: Option<&Value>) -> Option<Value> {
    match raw? {
        v @ (Value::Object(_) | Value::Array(_)) => Some(v.clone()),
        Value::String(s) => match serde_json::from_str::<Value>(s) {
            Ok(v @ (Value::Object(_) | Value::Array(_))) => Some(v),
            _ => None,
        },
        _ => None,
    }
}

fn record_tool_call(c: &mut Collector, data: &Value) {
    let Some(name) = as_str(data.get("name")) else { return };
    let args = parse_arguments(data.get("arguments"));
    let a = args.as_ref();
    let file = first_string(a, &["file_path", "path", "target_file", "filePath", "filename", "relative_path"]);
    let f_or_name = file.clone().unwrap_or_else(|| name.clone());
    match classify_tool_name(&name) {
        Some("shell") => c.add_simple(&name, summarizer::shell_summary(&first_string(a, &["command", "cmd"]).unwrap_or(name.clone()), None)),
        Some("read") => c.add_simple(&name, summarizer::file_summary("read", &f_or_name, None, false)),
        Some("write") => c.add(
            &name,
            summarizer::file_summary("write", &f_or_name, None, true),
            AddOpts { file_path: file, is_write: true, ..Default::default() },
        ),
        Some("edit") => c.add(
            &name,
            summarizer::file_summary("edit", &f_or_name, None, false),
            AddOpts { file_path: file, is_write: true, ..Default::default() },
        ),
        Some("grep") => c.add_simple(&name, summarizer::grep_summary(&first_string(a, &["pattern", "query", "regex"]).unwrap_or(name.clone()), None)),
        Some("glob") => c.add_simple(&name, summarizer::glob_summary(&first_string(a, &["pattern", "glob", "path"]).unwrap_or(name.clone()))),
        Some("search") => c.add_simple(&name, summarizer::search_summary(&first_string(a, &["query", "q"]).unwrap_or(name.clone()))),
        Some("fetch") => c.add_simple(&name, summarizer::fetch_summary(&first_string(a, &["url", "uri"]).unwrap_or(name.clone()))),
        Some("task") | Some("ask") => {
            c.add_simple(&name, truncate(&first_string(a, &["question", "description", "prompt"]).unwrap_or(name.clone()), 120))
        }
        Some("mcp") => c.add_simple(&name, name.clone()),
        _ => {}
    }
}

pub fn extract(session: &Session, cfg: &Config) -> Result<Context, String> {
    let mut collector = Collector::new(cfg);
    let text = read_session_text(&session.original_path).unwrap_or_default();
    let mut messages = vec![];
    let mut title: Option<String> = None;
    let mut model: Option<String> = None;
    for raw in text.split('\n') {
        let line = js::trim(raw);
        if line.is_empty() {
            continue;
        }
        let Some(rec) = parse_record(line) else { continue };
        let ty = rec.get("type").and_then(|t| t.as_str());
        match ty {
            Some("session/title") => {
                if let Some(t) = as_str(record_data(&rec).and_then(|d| d.get("title"))) {
                    title = Some(t);
                }
                continue;
            }
            Some("request/header") => {
                let c = record_data(&rec).and_then(|d| d.get("header")).and_then(|h| h.get("config"));
                if let Some(m) = as_str(c.and_then(|c| c.get("model"))) {
                    model = Some(m);
                }
                continue;
            }
            Some("tool/call") | Some("tool/result") => {
                if ty == Some("tool/call") {
                    if let Some(d) = record_data(&rec) {
                        record_tool_call(&mut collector, d);
                    }
                }
                continue;
            }
            Some("session") => continue,
            _ => {}
        }
        let time = as_num(rec.get("time"));
        for m in messages_from_record(&rec) {
            let role = match m.get("role").and_then(|r| r.as_str()) {
                Some("assistant") => Role::Assistant,
                Some("user") => Role::User,
                _ => continue,
            };
            let content = text_from_content(m.get("content"));
            if content.is_empty() || util::is_system_content(&content) {
                continue;
            }
            let mut msg = Message::new(role, content);
            msg.timestamp = time.map(js::Date::from_ms);
            msg.source_id = as_str(m.get("id"));
            messages.push(msg);
        }
    }
    let mut ctx_session = session.clone();
    if let Some(t) = &title {
        ctx_session.summary = Some(util::clean_summary(t, 50));
    }
    if model.is_some() {
        ctx_session.model = model;
    }
    let recent = util::trim_messages(&messages, cfg.recent_messages);
    let files = collector.files_modified();
    let tools = collector.summaries();
    let md = markdown::generate(&ctx_session, &recent, &files, &[], &tools, None, cfg, &[])?;
    Ok(Context {
        session: ctx_session,
        recent_messages: recent,
        files_modified: files,
        pending_tasks: vec![],
        tool_summaries: tools,
        notes: None,
        timeline: vec![],
        markdown: md,
    })
}
