//! Factory Droid (src/parsers/droid.ts).

use crate::config::Config;
use crate::js;
use crate::markdown;
use crate::summarizer::{self, truncate};
use crate::types::*;
use crate::util::{self, Flow};
use rayon::prelude::*;
use serde_json::{json, Value};

const ORDER: &[&str] =
    &["id", "source", "cwd", "repo", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "summary", "model"];
const SMALL_FILE: u64 = 8 * 1024;

pub fn dirs() -> (String, String) {
    let h = util::home_str();
    (util::join(&h, &[".factory", "projects"]), util::join(&h, &[".factory", "sessions"]))
}

fn find_session_files() -> Vec<String> {
    let (p, s) = dirs();
    let mut out: Vec<String> = vec![];
    let mut seen = std::collections::HashSet::new();
    for root in [p, s] {
        for f in util::find_files(&root, true, 3, &|name, _| {
            name.ends_with(".jsonl")
                && crate::re!(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\.jsonl\z").is_match(name)
        }) {
            if seen.insert(f.clone()) {
                out.push(f);
            }
        }
    }
    out
}

/// `DroidSettingsSchema.safeParse`: known keys must have the right type when present.
fn read_settings(jsonl: &str) -> Option<Value> {
    let p = jsonl.strip_suffix(".jsonl").map(|b| format!("{b}.settings.json")).unwrap_or_else(|| jsonl.to_string());
    if !util::exists(&p) {
        return None;
    }
    let v = util::read_json(&p)?;
    let o = v.as_object()?;
    let num_keys = ["assistantActiveTimeMs"];
    let str_keys = [
        "model", "reasoningEffort", "interactionMode", "autonomyMode", "providerLock", "providerLockTimestamp", "apiProviderLock",
        "specModeReasoningEffort",
    ];
    for k in num_keys {
        if o.get(k).is_some_and(|x| !x.is_number()) {
            return None;
        }
    }
    for k in str_keys {
        if o.get(k).is_some_and(|x| !x.is_string()) {
            return None;
        }
    }
    if let Some(tu) = o.get("tokenUsage") {
        let t = tu.as_object()?;
        for k in ["inputTokens", "outputTokens", "cacheCreationTokens", "cacheReadTokens", "thinkingTokens"] {
            if t.get(k).is_some_and(|x| !x.is_number()) {
                return None;
            }
        }
    }
    Some(v)
}

pub fn strip_injected(text: &str) -> String {
    let had = text.contains("<system-reminder>");
    let t = crate::re!(r"(?is)<system-reminder>.*?</system-reminder>").replace_all(text, "");
    let t = crate::re!(r"(?is)<local-command-stdout>.*?</local-command-stdout>").replace_all(&t, "");
    let mut t = crate::re!(r"(?is)<command-name>.*?</command-name>").replace_all(&t, "").to_string();
    if had {
        t = crate::re!(r"(?m)^[ \t]*TodoWrite(?-u:\b)(?:\r?\n[ \t]*[A-Z][A-Za-z0-9]+(?-u:\b))*[ \t]*\r?$")
            .replacen(&t, 1, "")
            .to_string();
    }
    js::trim(&t).to_string()
}

/// Iterate `event.message.content` the way `for...of` does; None = TypeError (not iterable).
fn content_blocks(e: &Value) -> Option<Vec<Value>> {
    match e.get("message")?.get("content")? {
        Value::Array(a) => Some(a.clone()),
        Value::String(s) => Some(s.chars().map(|_| Value::Null).collect()),
        _ => None,
    }
}

struct Info {
    start: Option<Value>,
    first_user: String,
    first_ts: String,
    last_ts: String,
    not_git: bool,
}

fn visit_event(e: &Value, i: &mut Info) -> bool {
    // Returns false when the TS visitor would throw (line skipped mid-way).
    if !e.is_object() {
        return false;
    }
    let ty = e.get("type").and_then(|t| t.as_str());
    if ty == Some("session_start") && i.start.is_none() {
        i.start = Some(e.clone());
    }
    if let Some(ts) = e.get("timestamp").and_then(|t| t.as_str()) {
        if i.first_ts.is_empty() {
            i.first_ts = ts.to_string();
        }
        i.last_ts = ts.to_string();
    }
    if ty == Some("message") {
        let Some(msg) = e.get("message").filter(|m| !m.is_null()) else { return false };
        if i.first_user.is_empty() && msg.get("role").and_then(|r| r.as_str()) == Some("user") {
            let Some(blocks) = content_blocks(e) else { return false };
            for b in blocks {
                if b.get("type").and_then(|t| t.as_str()) == Some("text") && js::truthy(b.get("text")) {
                    let text = js_string(&b["text"]);
                    let cleaned = strip_injected(&text);
                    if text.contains("<system-reminder>") && text.contains("fatal: not a git repository") {
                        i.not_git = true;
                    }
                    if !cleaned.is_empty() && !cleaned.starts_with('<') && !cleaned.starts_with('/') && !cleaned.contains("Session Handoff") {
                        i.first_user = cleaned;
                        break;
                    }
                }
            }
        }
    }
    true
}

fn parse_info(path: &str, lightweight: bool) -> Info {
    let mut i = Info { start: None, first_user: String::new(), first_ts: String::new(), last_ts: String::new(), not_git: false };
    if lightweight {
        util::scan_jsonl_head(path, 100, None, |e, _| {
            if !visit_event(e, &mut i) {
                return Flow::Continue;
            }
            if i.start.is_some() && !i.first_user.is_empty() { Flow::Stop } else { Flow::Continue }
        });
    } else {
        util::scan_jsonl(path, None, |e, _| {
            visit_event(e, &mut i);
            Flow::Continue
        });
    }
    i
}

pub fn parse(opts: &ParseOptions) -> Vec<Session> {
    let files = find_session_files();
    let (projects_dir, _) = dirs();
    let parsed: Vec<Option<Session>> = files
        .par_iter()
        .map(|path| {
            let info = parse_info(path, opts.lightweight);
            let start = info.start?;
            let md = std::fs::metadata(path).ok()?;
            let (lines, _) = if opts.lightweight && md.len() > SMALL_FILE { (0.0, 0.0) } else { util::file_stats(path) };
            let settings = read_settings(path);
            let slug = util::basename(&util::dirname(path));
            let cwd = start.get("cwd").filter(|v| js::truthy(Some(v))).map(js_string).unwrap_or_else(|| util::cwd_from_slug(&slug));
            let summary = util::clean_summary(&info.first_user, 50);
            let mut s = Session::new("droid");
            s.order = ORDER;
            s.id = start.get("id").map(js_string).unwrap_or_default();
            s.repo = if info.not_git { None } else { Some(util::repo_from_cwd(&cwd)) };
            s.cwd = cwd;
            s.lines = lines;
            s.bytes = md.len() as f64;
            s.created_at = if !info.first_ts.is_empty() { js::parse_date(&info.first_ts) } else { util::birthtime(&md) };
            s.updated_at = if opts.lightweight {
                util::mtime(&md)
            } else if !info.last_ts.is_empty() {
                js::parse_date(&info.last_ts)
            } else {
                util::mtime(&md)
            };
            s.original_path = path.clone();
            s.summary = if !summary.is_empty() {
                Some(summary)
            } else {
                start.get("sessionTitle").filter(|v| js::truthy(Some(v))).map(js_string)
            };
            s.model = settings.as_ref().and_then(|v| v.get("model")).and_then(|m| m.as_str()).map(String::from);
            Some(s)
        })
        .collect();
    let mut order: Vec<String> = vec![];
    let mut by_id: std::collections::HashMap<String, Session> = Default::default();
    for s in parsed.into_iter().flatten() {
        let next_time = s.updated_at.0;
        let next_proj = s.original_path.starts_with(&projects_dir);
        match by_id.get(&s.id) {
            None => {
                order.push(s.id.clone());
                by_id.insert(s.id.clone(), s);
            }
            Some(existing) => {
                let et = if existing.updated_at.0.is_nan() { f64::NAN } else { existing.updated_at.0 };
                if et < next_time || (et == next_time && next_proj) {
                    by_id.insert(s.id.clone(), s);
                }
            }
        }
    }
    let mut out: Vec<Session> =
        order.into_iter().filter_map(|id| by_id.remove(&id)).filter(|s| s.lines == 0.0 || s.lines > 1.0).collect();
    util::sort_by_updated_desc(&mut out);
    out
}

fn notes_for(events: &[Value], settings: Option<&Value>) -> Notes {
    let mut n = Notes::default();
    if let Some(st) = settings {
        if let Some(m) = st.get("model").filter(|v| js::truthy(Some(v))) {
            n.model = Some(js_string(m));
        }
        if let Some(tu) = st.get("tokenUsage").filter(|v| js::truthy(Some(v))) {
            let g = |k: &str| tu.get(k).and_then(|v| v.as_f64()).filter(|x| !x.is_nan()).unwrap_or(0.0);
            n.token_usage = Some((g("inputTokens"), g("outputTokens")));
            let (cc, cr) = (g("cacheCreationTokens"), g("cacheReadTokens"));
            if cc != 0.0 || cr != 0.0 {
                n.cache_tokens = Some((cc, cr));
            }
            let t = g("thinkingTokens");
            if t != 0.0 {
                n.thinking_tokens = Some(t);
            }
        }
        if let Some(a) = st.get("assistantActiveTimeMs").and_then(|v| v.as_f64()).filter(|v| *v != 0.0 && !v.is_nan()) {
            n.active_time_ms = Some(a);
        }
    }
    for e in events {
        if e.get("type").and_then(|t| t.as_str()) == Some("compaction_state") && js::truthy(e.get("summaryText")) {
            n.compact_summary = Some(truncate(&js_string(&e["summaryText"]), 500));
        }
    }
    let anthropic: Vec<Value> = events
        .iter()
        .filter(|e| {
            e.get("type").and_then(|t| t.as_str()) == Some("message")
                && e.get("message").and_then(|m| m.get("role")).and_then(|r| r.as_str()) == Some("assistant")
        })
        .map(|e| json!({"role": e["message"]["role"], "content": e["message"].get("content").cloned().unwrap_or(Value::Null)}))
        .collect();
    n.reasoning = summarizer::thinking_highlights(&anthropic, 5);
    n
}

fn pending_tasks(events: &[Value]) -> Vec<String> {
    let mut tasks = vec![];
    let Some(last) = events.iter().filter(|e| e.get("type").and_then(|t| t.as_str()) == Some("todo_state")).last() else {
        return tasks;
    };
    let value = match last.get("todos") {
        Some(Value::String(s)) => Value::String(s.clone()),
        Some(o) if js::truthy(Some(o)) => o.get("todos").filter(|v| js::truthy(Some(v))).cloned().unwrap_or(Value::String(String::new())),
        _ => Value::String(String::new()),
    };
    // Newer Droid builds store structured todos: [{ id, status, content, priority }].
    if let Value::Array(items) = &value {
        for item in items {
            if tasks.len() >= 5 {
                break;
            }
            let status = item.get("status").and_then(|v| v.as_str());
            let content = item.get("content").and_then(|v| v.as_str()).map(js::trim).unwrap_or("");
            if matches!(status, Some("in_progress") | Some("pending")) && !content.is_empty() {
                tasks.push(content.to_string());
            }
        }
        return tasks;
    }
    let text = value.as_str().unwrap_or("").to_string();
    for line in text.split('\n') {
        if let Some(c) = crate::re!(r"^[0-9]+\.[\s\x{FEFF}]*\[(in_progress|pending)\][\s\x{FEFF}]+([^\n\r\x{2028}\x{2029}]+)").captures(line) {
            if tasks.len() < 5 {
                tasks.push(js::trim(&c[2]).to_string());
            }
        }
    }
    tasks
}

pub fn extract(session: &Session, cfg: &Config) -> Result<Context, String> {
    let events = util::read_jsonl(&session.original_path);
    if events.iter().any(|e| e.is_null()) {
        return Err("Cannot read properties of null (reading 'type')".into());
    }
    let settings = read_settings(&session.original_path);
    let msg_events: Vec<&Value> = events.iter().filter(|e| e.get("type").and_then(|t| t.as_str()) == Some("message")).collect();
    if msg_events.iter().any(|e| e.get("message").is_none_or(|m| m.is_null())) {
        return Err("Cannot read properties of undefined (reading 'role')".into());
    }
    let anthropic: Vec<Value> = msg_events
        .iter()
        .map(|e| json!({"role": e["message"].get("role").cloned().unwrap_or(Value::Null), "content": e["message"].get("content").cloned().unwrap_or(Value::Null)}))
        .collect();
    let (tools, files) = summarizer::extract_anthropic_tool_data(&anthropic, cfg);
    let notes = notes_for(&events, settings.as_ref());
    let pending = pending_tasks(&events);
    let mut recent = vec![];
    let mut timeline = vec![];
    for e in &msg_events {
        let Some(blocks) = content_blocks(e) else {
            return Err("event.message.content is not iterable".into());
        };
        let mut parts = vec![];
        for b in &blocks {
            if b.get("type").and_then(|t| t.as_str()) == Some("text") && js::truthy(b.get("text")) {
                let cleaned = strip_injected(&js_string(&b["text"]));
                if !cleaned.is_empty() && !util::is_system_content(&cleaned) {
                    parts.push(cleaned);
                }
            }
        }
        let text = js::trim(&parts.join("\n")).to_string();
        if text.is_empty() {
            continue;
        }
        let role = if e["message"].get("role").and_then(|r| r.as_str()) == Some("user") { Role::User } else { Role::Assistant };
        let mut m = Message::new(role, text);
        m.timestamp = e.get("timestamp").filter(|v| js::truthy(Some(v))).map(|v| js::date_from_value(Some(v)));
        m.source_id = e.get("id").map(js_string);
        m.source_parent_id = e.get("parentId").map(js_string);
        timeline.push(Event::message(&m, timeline.len()));
        recent.push(m);
    }
    let trimmed = util::tail_slice(&recent, cfg.recent_messages).to_vec();
    let md = markdown::generate(session, &trimmed, &files, &pending, &tools, Some(&notes), cfg, &timeline)?;
    let mut s = session.clone();
    if let Some(m) = &notes.model {
        s.model = Some(m.clone());
    }
    Ok(Context { session: s, recent_messages: trimmed, files_modified: files, pending_tasks: pending, tool_summaries: tools, notes: Some(notes), timeline, markdown: md })
}
