//! Devin CLI (src/parsers/devin.ts): SQLite `sessions.db` with message_nodes chains.

use crate::config::Config;
use crate::js;
use crate::markdown;
use crate::sqlite;
use crate::summarizer::{self, truncate, AddOpts, Collector};
use crate::types::*;
use crate::util;
use rusqlite::Connection;
use serde_json::{Map, Value};

const ORDER: &[&str] =
    &["id", "source", "cwd", "repo", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "summary", "model"];
const MAX_CHAIN_DEPTH: usize = 20_000;

pub fn db_paths() -> Vec<String> {
    if let Some(h) = util::env_nonempty("DEVIN_CLI_HOME") {
        return vec![util::join(&h, &["sessions.db"])];
    }
    let root = util::env_nonempty("XDG_DATA_HOME").unwrap_or_else(|| util::join(&util::home_str(), &[".local", "share"]));
    ["cli", "cli-next"].iter().map(|d| util::join(&root, &["devin", d, "sessions.db"])).filter(|p| util::exists(p)).collect()
}

fn normalize_ts(v: Option<&Value>) -> Option<js::Date> {
    let n = v?.as_f64()?;
    if !n.is_finite() || n <= 0.0 {
        return None;
    }
    let ms = if n < 10_000_000_000.0 { n * 1000.0 } else { n };
    let d = js::Date::from_ms(ms);
    d.is_valid().then_some(d)
}

/// `nullish` string field: absent/null ok, else must be a string.
fn ok_str(m: &Value, k: &str) -> bool {
    matches!(m.get(k), None | Some(Value::Null) | Some(Value::String(_)))
}
fn ok_num(m: &Value, k: &str) -> bool {
    matches!(m.get(k), None | Some(Value::Null) | Some(Value::Number(_)))
}

/// `DevinChatMessageSchema.safeParse(JSON.parse(raw))`
fn parse_chat(raw: Option<&Value>) -> Option<Value> {
    let s = raw?.as_str().filter(|s| !s.is_empty())?;
    let v: Value = serde_json::from_str(s).ok()?;
    if !v.is_object() || !ok_str(&v, "message_id") || !ok_str(&v, "content") {
        return None;
    }
    if !matches!(v.get("role").and_then(|r| r.as_str()), Some("user" | "assistant" | "tool" | "system")) {
        return None;
    }
    match v.get("tool_calls") {
        None => {}
        Some(Value::Array(calls)) => {
            for c in calls {
                if !c.is_object() || !c.get("name").is_some_and(|n| n.is_string()) {
                    return None;
                }
                if !matches!(c.get("id"), None | Some(Value::String(_))) || !matches!(c.get("arguments"), None | Some(Value::Object(_))) {
                    return None;
                }
                if !matches!(c.get("index"), None | Some(Value::Number(_))) || !matches!(c.get("kind"), None | Some(Value::String(_))) {
                    return None;
                }
            }
        }
        _ => return None,
    }
    if !matches!(v.get("metadata"), None | Some(Value::Object(_))) {
        return None;
    }
    Some(v)
}

fn content(chat: &Value) -> String {
    js::trim(chat.get("content").and_then(|c| c.as_str()).unwrap_or("")).to_string()
}

fn is_real_prompt(t: &str) -> bool {
    !t.starts_with('<') && !t.starts_with('/') && !t.contains("Session Handoff")
}

fn first_user_message(db: &Connection, id: &str) -> String {
    let Ok(nodes) = sqlite::all(db, "SELECT chat_message FROM message_nodes\n         WHERE session_id = ? ORDER BY node_id LIMIT 25", &[&id]) else {
        return String::new();
    };
    for n in nodes {
        let Some(chat) = parse_chat(n.get("chat_message")) else { continue };
        if chat.get("role").and_then(|r| r.as_str()) != Some("user") {
            continue;
        }
        let t = content(&chat);
        if !t.is_empty() && !util::is_system_content(&t) && is_real_prompt(&t) {
            return t;
        }
    }
    String::new()
}

fn is_generic_title(title: &str) -> bool {
    let t = js::trim(title);
    if ["", "new session", "untitled", "untitled session"].contains(&js::to_lower(t).as_str()) {
        return true;
    }
    crate::re!(r"(?i)^functions\.[A-Za-z0-9_]+:").is_match(t)
}

fn list_from_db(db: &Connection, db_path: &str, opts: &ParseOptions) -> Vec<Session> {
    let sql = "SELECT s.id AS id,\n                s.working_directory AS working_directory,\n                s.model AS model,\n                s.created_at AS created_at,\n                s.last_activity_at AS last_activity_at,\n                s.title AS title,\n                COUNT(m.row_id) AS message_count\n         FROM sessions s\n         LEFT JOIN message_nodes m ON m.session_id = s.id\n         WHERE COALESCE(s.hidden, 0) = 0\n         GROUP BY s.id\n         ORDER BY s.last_activity_at DESC";
    let Ok(rows) = sqlite::all(db, sql, &[]) else { return vec![] };
    let mut out = vec![];
    for raw in rows {
        let r = Value::Object(raw);
        if !r.get("id").is_some_and(|v| v.is_string()) {
            continue;
        }
        if !(ok_str(&r, "working_directory") && ok_str(&r, "model") && ok_num(&r, "created_at") && ok_num(&r, "last_activity_at") && ok_str(&r, "title")) {
            continue;
        }
        let count = r.get("message_count").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if count <= 0.0 {
            continue;
        }
        let id = r["id"].as_str().unwrap().to_string();
        let title = r.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let generic = is_generic_title(&title);
        let first = if generic { first_user_message(db, &id) } else { String::new() };
        let summary = util::clean_summary(if generic { &first } else if !title.is_empty() { &title } else { &first }, 50);
        if summary.is_empty() {
            continue;
        }
        let cwd = r.get("working_directory").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if let Some(c) = &opts.cwd {
            if !cwd.is_empty() && util::resolve(&cwd) != util::resolve(c) {
                continue;
            }
        }
        let created = normalize_ts(r.get("created_at")).unwrap_or(js::Date::from_ms(0.0));
        let updated = normalize_ts(r.get("last_activity_at")).unwrap_or(created);
        let mut s = Session::new("devin");
        s.order = ORDER;
        s.id = id;
        s.repo = (!cwd.is_empty()).then(|| util::repo_from_cwd(&cwd));
        s.cwd = cwd;
        s.lines = count;
        s.bytes = 0.0;
        s.created_at = created;
        s.updated_at = updated;
        s.original_path = db_path.to_string();
        s.summary = Some(summary);
        s.model = r.get("model").and_then(|v| v.as_str()).filter(|m| !m.is_empty()).map(String::from);
        out.push(s);
    }
    out
}

pub fn parse(opts: &ParseOptions) -> Vec<Session> {
    let mut out = vec![];
    for p in db_paths() {
        if let Some(db) = sqlite::open_ro(&p) {
            out.extend(list_from_db(&db, &p, opts));
        }
    }
    util::sort_by_updated_desc(&mut out);
    if let Some(l) = opts.limit.filter(|l| *l > 0) {
        out = out.into_iter().take(l).collect();
    }
    out
}

fn load_chain(db: &Connection, id: &str, main_chain: Option<f64>) -> Vec<Map<String, Value>> {
    let tip = match main_chain {
        Some(t) => Some(t),
        None => match sqlite::get(db, "SELECT MAX(node_id) AS tip FROM message_nodes WHERE session_id = ?", &[&id]) {
            Ok(r) => r.and_then(|r| r.get("tip").and_then(|v| v.as_f64())),
            Err(_) => return vec![],
        },
    };
    let Some(mut cursor) = tip else { return vec![] };
    let mut chain = vec![];
    let mut visited = std::collections::HashSet::new();
    loop {
        if !visited.insert(cursor.to_bits()) || chain.len() >= MAX_CHAIN_DEPTH {
            break;
        }
        let node_id = cursor as i64;
        let row = if cursor.fract() == 0.0 {
            sqlite::get(db, "SELECT node_id, parent_node_id, chat_message, created_at\n     FROM message_nodes WHERE session_id = ? AND node_id = ?", &[&id, &node_id])
        } else {
            sqlite::get(db, "SELECT node_id, parent_node_id, chat_message, created_at\n     FROM message_nodes WHERE session_id = ? AND node_id = ?", &[&id, &cursor])
        };
        let Ok(Some(raw)) = row else { break };
        let v = Value::Object(raw.clone());
        if !v.get("node_id").is_some_and(|n| n.is_number()) || !ok_num(&v, "parent_node_id") || !ok_str(&v, "chat_message") || !ok_num(&v, "created_at") {
            break;
        }
        let parent = v.get("parent_node_id").and_then(|p| p.as_f64());
        chain.push(raw);
        match parent {
            Some(p) => cursor = p,
            None => break,
        }
    }
    chain.reverse();
    chain
}

fn first_string(args: &Value, keys: &[&str]) -> String {
    keys.iter().find_map(|k| args.get(*k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from)).unwrap_or_default()
}

fn record_tool_summaries(c: &mut Collector, calls: &[Value]) {
    let empty = Value::Object(Map::new());
    for call in calls {
        let name = call["name"].as_str().unwrap_or("").to_string();
        let category = match name.as_str() {
            "exec" => Some("shell"),
            "find_file_by_name" => Some("glob"),
            "run_subagent" => Some("task"),
            n => classify_tool_name(n),
        };
        let Some(category) = category else { continue };
        let args = call.get("arguments").unwrap_or(&empty);
        let fs = |keys: &[&str]| first_string(args, keys);
        match category {
            "shell" => {
                let cmd = fs(&["command", "cmd"]);
                c.add(&name, summarizer::shell_summary(&cmd, None), AddOpts { data: Some(SampleData::Shell { command: cmd, exit_code: None, stdout_tail: None, errored: false, error_message: None }), ..Default::default() });
            }
            "read" => {
                let p = Some(fs(&["file_path", "path"])).filter(|s| !s.is_empty()).unwrap_or_else(|| "(unknown file)".into());
                let fp = Some(fs(&["file_path", "path"])).filter(|s| !s.is_empty());
                c.add(&name, summarizer::file_summary("read", &p, None, false), AddOpts { data: Some(SampleData::Read { file_path: p.clone(), line_start: None, line_end: None }), file_path: fp, ..Default::default() });
            }
            "write" => {
                let p = Some(fs(&["file_path", "path"])).filter(|s| !s.is_empty()).unwrap_or_else(|| "(unknown file)".into());
                c.add(&name, summarizer::file_summary("write", &p, None, true), AddOpts { data: Some(SampleData::Write { file_path: p.clone(), is_new_file: Some(true), diff: None, diff_stats: None, error_message: None }), file_path: Some(p), is_write: true, ..Default::default() });
            }
            "edit" => {
                let p = Some(fs(&["file_path", "path"])).filter(|s| !s.is_empty()).unwrap_or_else(|| "(unknown file)".into());
                c.add(&name, summarizer::file_summary("edit", &p, None, false), AddOpts { data: Some(SampleData::Edit { file_path: p.clone(), diff: None, diff_stats: None, error_message: None }), file_path: Some(p), is_write: true, ..Default::default() });
            }
            "grep" => {
                let p = fs(&["pattern", "query"]);
                c.add(&name, summarizer::grep_summary(&p, None), AddOpts { data: Some(SampleData::Grep { pattern: p, target_path: None, match_count: None }), ..Default::default() });
            }
            "glob" => {
                let p = fs(&["pattern", "glob"]);
                c.add(&name, summarizer::glob_summary(&p), AddOpts { data: Some(SampleData::Glob { pattern: p, result_count: None }), ..Default::default() });
            }
            "search" => {
                let q = fs(&["query", "search"]);
                c.add(&name, summarizer::search_summary(&q), AddOpts { data: Some(SampleData::Search { query: q, result_count: None, result_preview: None }), ..Default::default() });
            }
            "fetch" => {
                let u = fs(&["url"]);
                c.add(&name, summarizer::fetch_summary(&u), AddOpts { data: Some(SampleData::Fetch { url: u, result_preview: None }), ..Default::default() });
            }
            "task" => {
                let d = fs(&["task", "description", "prompt"]);
                c.add(&name, summarizer::subagent_summary(&d, None), AddOpts { data: Some(SampleData::Task { description: d, agent_type: None, result_summary: None }), ..Default::default() });
            }
            _ => c.add_simple(&name, summarizer::mcp_summary(&name, &truncate(&js::stringify(args), 80), None)),
        }
    }
}

fn empty_context(session: &Session, cfg: &Config, warning: &str, db: &str) -> Result<Context, String> {
    let notes = Notes {
        fidelity_warnings: if warning.is_empty() { vec![] } else { vec![warning.to_string()] },
        raw_access: (!db.is_empty()).then(|| RawAccess { kind: "sqlite", path: db.to_string(), redacted: false }),
        ..Default::default()
    };
    let md = markdown::generate(session, &[], &[], &[], &[], Some(&notes), cfg, &[])?;
    Ok(Context { session: session.clone(), recent_messages: vec![], files_modified: vec![], pending_tasks: vec![], tool_summaries: vec![], notes: Some(notes), timeline: vec![], markdown: md })
}

pub fn extract(session: &Session, cfg: &Config) -> Result<Context, String> {
    let dbp = session.original_path.clone();
    if dbp.is_empty() || !util::exists(&dbp) {
        return empty_context(session, cfg, "Devin sessions.db was not found or was unreadable.", &dbp);
    }
    let Some(db) = sqlite::open_ro(&dbp) else {
        return empty_context(session, cfg, "Devin sessions.db could not be opened.", &dbp);
    };
    let main = sqlite::get(&db, "SELECT main_chain_id FROM sessions WHERE id = ?", &[&session.id])
        .ok()
        .flatten()
        .and_then(|r| r.get("main_chain_id").and_then(|v| v.as_f64()));
    let chain = load_chain(&db, &session.id, main);
    if chain.is_empty() {
        return empty_context(session, cfg, "Devin conversation chain was empty or unreadable.", &dbp);
    }
    let mut collector = Collector::new(cfg);
    let mut messages: Vec<Message> = vec![];
    let mut timeline = vec![];
    let mut pending: Vec<usize> = vec![]; // indices into messages' tool_calls of the last assistant
    let mut pending_msg: Option<usize> = None;
    for node in &chain {
        let Some(chat) = parse_chat(node.get("chat_message")) else { continue };
        let ts = normalize_ts(node.get("created_at"));
        let role = chat["role"].as_str().unwrap();
        if role == "system" {
            continue;
        }
        if role == "user" {
            let t = content(&chat);
            if t.is_empty() || util::is_system_content(&t) {
                continue;
            }
            let mut m = Message::new(Role::User, t);
            m.timestamp = ts;
            timeline.push(Event::message(&m, timeline.len()));
            messages.push(m);
            pending.clear();
            pending_msg = None;
            continue;
        }
        if role == "tool" {
            let t = content(&chat);
            if !t.is_empty() && !pending.is_empty() {
                let idx = pending.remove(0);
                if let Some(mi) = pending_msg {
                    messages[mi].tool_calls[idx].result = Some(truncate(&t, 500));
                }
            }
            continue;
        }
        let t = content(&chat);
        let calls: Vec<Value> = chat.get("tool_calls").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        if !calls.is_empty() {
            let tcs: Vec<ToolCall> = calls
                .iter()
                .map(|c| ToolCall {
                    name: c["name"].as_str().unwrap_or("").to_string(),
                    id: c.get("id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from),
                    arguments: c.get("arguments").cloned(),
                    ..Default::default()
                })
                .collect();
            let mut m = Message::new(Role::Assistant, t);
            m.tool_calls = tcs;
            m.timestamp = ts;
            timeline.push(Event::message(&m, timeline.len()));
            messages.push(m);
            pending = (0..calls.len()).collect();
            pending_msg = Some(messages.len() - 1);
            record_tool_summaries(&mut collector, &calls);
            continue;
        }
        if t.is_empty() {
            continue;
        }
        let mut m = Message::new(Role::Assistant, t);
        m.timestamp = ts;
        timeline.push(Event::message(&m, timeline.len()));
        messages.push(m);
    }
    let n = cfg.recent_messages;
    let tail = util::tail_slice(&messages, n).to_vec();
    let recent = if tail.iter().any(|m| m.role == Role::User) || messages.len() <= n {
        tail
    } else {
        let mut r: Vec<Message> = messages.iter().filter(|m| m.role == Role::User).last().cloned().into_iter().collect();
        r.extend(tail);
        r
    };
    let notes = Notes {
        model: session.model.clone().filter(|m| !m.is_empty()),
        raw_access: Some(RawAccess { kind: "sqlite", path: dbp.clone(), redacted: false }),
        ..Default::default()
    };
    let files = collector.files_modified();
    let tools = collector.summaries();
    let md = markdown::generate(session, &recent, &files, &[], &tools, Some(&notes), cfg, &timeline)?;
    Ok(Context { session: session.clone(), recent_messages: recent, files_modified: files, pending_tasks: vec![], tool_summaries: tools, notes: Some(notes), timeline, markdown: md })
}
