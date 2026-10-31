//! Kimi CLI (src/parsers/kimi.ts): sessions/<workdir-md5>/<id>/context.jsonl (+ state.json, wire.jsonl).

use crate::config::Config;
use crate::js;
use crate::markdown;
use crate::summarizer::{self, truncate, AddOpts, Collector};
use crate::types::*;
use crate::util;
use md5::{Digest, Md5};
use serde_json::{Map, Value};

const ORDER: &[&str] = &["id", "source", "cwd", "repo", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "summary"];

fn share_dir() -> String {
    match std::env::var("KIMI_SHARE_DIR").ok().map(|v| js::trim(&v).to_string()).filter(|v| !v.is_empty()) {
        Some(d) => util::resolve(&d),
        None => util::join(&util::home_str(), &[".kimi"]),
    }
}

fn is_record(v: &Value) -> bool {
    v.is_object()
}

fn string_field(r: &Value, k: &str) -> Option<String> {
    r.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from)
}

fn read_json_object(p: &str) -> Option<Value> {
    if !util::exists(p) {
        return None;
    }
    util::read_json(p).filter(is_record)
}

fn work_dir_index() -> std::collections::HashMap<String, String> {
    let mut idx = std::collections::HashMap::new();
    let Some(raw) = read_json_object(&util::join(&share_dir(), &["kimi.json"])) else { return idx };
    let Some(Value::Array(wds)) = raw.get("work_dirs") else { return idx };
    for item in wds {
        let (p, kaos) = match item {
            Value::String(s) => (s.clone(), None),
            Value::Object(o) => {
                let Some(p) = o.get("path").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) else { continue };
                (p.to_string(), o.get("kaos").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from))
            }
            _ => continue,
        };
        let md5 = hex::encode(Md5::digest(p.as_bytes()));
        let mut keys = vec![md5.clone()];
        if let Some(k) = kaos.filter(|k| js::to_lower(k) != "local") {
            keys.push(format!("{k}_{md5}"));
        }
        for k in keys {
            idx.entry(k).or_insert_with(|| p.clone());
        }
    }
    idx
}

fn find_session_paths() -> Vec<String> {
    let dir = util::join(&share_dir(), &["sessions"]);
    if !util::exists(&dir) {
        return vec![];
    }
    let mut out = vec![];
    for wd in util::list_subdirectories(&dir) {
        let Some(entries) = util::read_dir_sorted(&wd) else { continue };
        for e in entries {
            let name = e.file_name().to_string_lossy().to_string();
            let full = util::join(&wd, &[&name]);
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() || ft.is_symlink() {
                let (mut is_dir, mut is_file) = (ft.is_dir(), false);
                if ft.is_symlink() {
                    match std::fs::metadata(&full) {
                        Ok(m) => {
                            is_dir = m.is_dir();
                            is_file = m.is_file();
                        }
                        Err(_) => continue,
                    }
                }
                if is_dir {
                    if util::exists(&util::join(&full, &["context.jsonl"])) {
                        out.push(full);
                    }
                } else if is_file && full.ends_with(".jsonl") {
                    out.push(full);
                }
            } else if ft.is_file() && name.ends_with(".jsonl") {
                out.push(full);
            }
        }
    }
    out
}

struct MetaFields {
    session_id: Option<String>,
    title: Option<String>,
    archived: Option<bool>,
    wire_mtime: Option<Option<f64>>,
}

fn meta_fields(raw: &Value) -> MetaFields {
    let title = string_field(raw, "custom_title").or_else(|| string_field(raw, "title")).filter(|t| t != "Untitled");
    let wire = match raw.get("wire_mtime") {
        Some(Value::Null) => Some(None),
        Some(Value::Number(n)) if n.as_f64().is_some_and(|f| f.is_finite()) => Some(n.as_f64()),
        _ => None,
    };
    MetaFields { session_id: string_field(raw, "session_id"), title, archived: raw.get("archived").and_then(|v| v.as_bool()), wire_mtime: wire }
}

fn session_metadata(dir: &str) -> MetaFields {
    let legacy = read_json_object(&util::join(dir, &["metadata.json"])).map(|v| meta_fields(&v));
    let state = read_json_object(&util::join(dir, &["state.json"])).map(|v| meta_fields(&v));
    let l = legacy.unwrap_or(MetaFields { session_id: None, title: None, archived: None, wire_mtime: None });
    let s = state.unwrap_or(MetaFields { session_id: None, title: None, archived: None, wire_mtime: None });
    MetaFields {
        session_id: s.session_id.or(l.session_id),
        title: s.title.or(l.title),
        archived: if s.archived.is_some() { s.archived } else { l.archived },
        wire_mtime: if s.wire_mtime.is_some() { s.wire_mtime } else { l.wire_mtime },
    }
}

fn is_dir(p: &str) -> bool {
    std::fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false)
}

struct ContextData {
    context_path: String,
    messages: Vec<Value>,
    raw_lines: f64,
    bytes: f64,
    dropped: usize,
    mtime: Option<js::Date>,
    birth: Option<js::Date>,
}

fn read_context(session_path: &str) -> ContextData {
    let cp = if session_path.ends_with(".jsonl") { session_path.to_string() } else { util::join(session_path, &["context.jsonl"]) };
    let mut d = ContextData { context_path: cp.clone(), messages: vec![], raw_lines: 0.0, bytes: 0.0, dropped: 0, mtime: None, birth: None };
    let Ok(md) = std::fs::metadata(&cp) else { return d };
    d.mtime = Some(util::mtime(&md));
    d.birth = Some(util::birthtime(&md));
    if md.len() == 0 {
        return d;
    }
    let Some(text) = util::read_text(&cp) else {
        return ContextData { context_path: cp, messages: vec![], raw_lines: 0.0, bytes: 0.0, dropped: 0, mtime: None, birth: None };
    };
    d.bytes = md.len() as f64;
    let mut parts: Vec<&str> = text.split('\n').collect();
    let last = parts.pop().unwrap_or("");
    let finish = |line: &str, d: &mut ContextData| {
        d.raw_lines += 1.0;
        if line.is_empty() {
            d.dropped += 1;
            return;
        }
        let t = line.strip_suffix('\r').unwrap_or(line);
        match serde_json::from_str::<Value>(t) {
            Ok(v) if v.is_object() && v.get("role").is_some_and(|r| r.is_string()) => d.messages.push(v),
            _ => d.dropped += 1,
        }
    };
    for p in parts {
        finish(p, &mut d);
    }
    if !last.is_empty() {
        finish(last, &mut d);
    }
    d
}

fn content_blocks(c: Option<&Value>) -> Vec<&Value> {
    match c {
        Some(Value::Array(a)) => a.iter().filter(|b| b.is_object() && b.get("type").is_some_and(|t| t.is_string())).collect(),
        _ => vec![],
    }
}

fn message_text(c: Option<&Value>) -> String {
    match c {
        None | Some(Value::String(_)) => util::text_from_blocks(c),
        _ => content_blocks(c)
            .iter()
            .filter(|b| b["type"] == "text" && b.get("text").and_then(|t| t.as_str()).is_some_and(|t| !t.is_empty()))
            .map(|b| b["text"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn role(m: &Value) -> &str {
    m.get("role").and_then(|r| r.as_str()).unwrap_or("")
}

pub fn parse(_o: &ParseOptions) -> Vec<Session> {
    let idx = work_dir_index();
    let mut out = vec![];
    for sp in find_session_paths() {
        let meta_dir = is_dir(&sp).then(|| sp.clone());
        let meta = meta_dir.as_deref().map(session_metadata).unwrap_or(MetaFields { session_id: None, title: None, archived: None, wire_mtime: None });
        if meta.archived == Some(true) {
            continue;
        }
        let sid = meta.session_id.clone().unwrap_or_else(|| if sp.ends_with(".jsonl") { util::basename_ext(&sp, ".jsonl") } else { util::basename(&sp) });
        if sid.is_empty() {
            continue;
        }
        let cd = read_context(&sp);
        if cd.messages.is_empty() {
            continue;
        }
        let (Some(mtime), Some(birth)) = (cd.mtime, cd.birth) else { continue };
        let first_user = cd.messages.iter().filter(|m| role(m) == "user").map(|m| message_text(m.get("content"))).find(|t| !t.is_empty()).unwrap_or_default();
        let summary = util::clean_summary(&first_user, 50);
        let cwd = idx.get(&util::basename(&util::dirname(&sp))).cloned().unwrap_or_default();
        let mut updated = mtime;
        if let Some(Some(w)) = meta.wire_mtime {
            if w > 0.0 {
                let d = js::Date::from_ms(w * 1000.0);
                if d.is_valid() {
                    updated = d;
                }
            }
        }
        let created = match &meta_dir {
            Some(d) => ["state.json", "metadata.json"]
                .iter()
                .find_map(|f| std::fs::metadata(util::join(d, &[f])).ok().map(|m| util::birthtime(&m)))
                .unwrap_or(birth),
            None => birth,
        };
        let mut s = Session::new("kimi");
        s.order = ORDER;
        s.id = sid;
        s.repo = Some(util::repo_from_cwd(&cwd));
        s.cwd = cwd;
        s.lines = cd.raw_lines;
        s.bytes = cd.bytes;
        s.created_at = created;
        s.updated_at = updated;
        s.original_path = sp.clone();
        s.summary = Some(summary).filter(|x| !x.is_empty()).or(meta.title);
        out.push(s);
    }
    util::sort_by_updated_desc(&mut out);
    out
}

fn escape_control_chars(v: &str) -> String {
    let mut out = String::new();
    let (mut in_str, mut esc) = (false, false);
    for c in v.chars() {
        if esc {
            out.push(c);
            esc = false;
            continue;
        }
        if c == '\\' {
            out.push(c);
            if in_str {
                esc = true;
            }
            continue;
        }
        if c == '"' {
            in_str = !in_str;
            out.push(c);
            continue;
        }
        if in_str && (c as u32) <= 0x1f {
            match c {
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\u{8}' => out.push_str("\\b"),
                '\u{c}' => out.push_str("\\f"),
                _ => out.push_str(&format!("\\u{:04x}", c as u32)),
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn parse_tool_args(v: Option<&Value>) -> Map<String, Value> {
    let Some(s) = v.and_then(|x| x.as_str()).filter(|s| !js::trim(s).is_empty()) else { return Map::new() };
    if let Ok(p) = serde_json::from_str::<Value>(s) {
        return p.as_object().cloned().unwrap_or_default();
    }
    match serde_json::from_str::<Value>(&escape_control_chars(s)) {
        Ok(p) => p.as_object().cloned().unwrap_or_default(),
        Err(_) => Map::new(),
    }
}

fn tool_data(msgs: &[Value], cfg: &Config) -> (Vec<ToolSummary>, Vec<String>) {
    let mut c = Collector::new(cfg);
    for m in msgs {
        if role(m) != "assistant" {
            continue;
        }
        let Some(Value::Array(calls)) = m.get("tool_calls") else { continue };
        for call in calls {
            let Some(f) = call.get("function").filter(|f| f.is_object()) else { continue };
            if !call.is_object() {
                continue;
            }
            let Some(name) = f.get("name").and_then(|n| n.as_str()).filter(|n| !n.is_empty()) else { continue };
            let args = parse_tool_args(f.get("arguments"));
            let Some(cat) = classify_tool_name(name) else { continue };
            let sa = |k: &str| args.get(k).and_then(|v| v.as_str()).map(String::from);
            let or = |a: Option<String>, b: Option<String>| a.filter(|x| !x.is_empty()).or(b).filter(|x| !x.is_empty()).unwrap_or_default();
            let fp = or(sa("file_path"), sa("path"));
            match cat {
                "write" => c.add(name, summarizer::file_summary("write", &fp, None, false), AddOpts { data: Some(SampleData::Write { file_path: fp.clone(), is_new_file: None, diff: None, diff_stats: None, error_message: None }), file_path: Some(fp.clone()), is_write: true, ..Default::default() }),
                "read" => c.add(name, summarizer::file_summary("read", &fp, None, false), AddOpts { data: Some(SampleData::Read { file_path: fp.clone(), line_start: None, line_end: None }), file_path: Some(fp.clone()), ..Default::default() }),
                "shell" => {
                    let cmd = or(sa("command"), sa("cmd"));
                    c.add(name, summarizer::shell_summary(&cmd, None), AddOpts { data: Some(SampleData::Shell { command: cmd, exit_code: None, stdout_tail: None, errored: false, error_message: None }), ..Default::default() });
                }
                "edit" => c.add(name, summarizer::file_summary("edit", &fp, None, false), AddOpts { data: Some(SampleData::Edit { file_path: fp.clone(), diff: None, diff_stats: None, error_message: None }), file_path: Some(fp.clone()), is_write: true, ..Default::default() }),
                "grep" => {
                    let p = or(sa("pattern"), sa("query"));
                    c.add(name, format!("grep \"{}\"", truncate(&p, 40)), AddOpts { data: Some(SampleData::Grep { pattern: p, target_path: Some(fp.clone()).filter(|f| !f.is_empty()), match_count: None }), ..Default::default() });
                }
                "glob" => {
                    let p = or(sa("pattern"), Some(fp.clone()));
                    c.add(name, format!("glob {}", truncate(&p, 50)), AddOpts { data: Some(SampleData::Glob { pattern: p, result_count: None }), ..Default::default() });
                }
                "search" => {
                    let q = or(sa("query"), None);
                    c.add(name, format!("search \"{}\"", truncate(&q, 50)), AddOpts { data: Some(SampleData::Search { query: q, result_count: None, result_preview: None }), ..Default::default() });
                }
                "fetch" => {
                    let u = or(sa("url"), None);
                    c.add(name, format!("fetch {}", truncate(&u, 60)), AddOpts { data: Some(SampleData::Fetch { url: u, result_preview: None }), ..Default::default() });
                }
                "task" => {
                    let d = or(sa("description"), sa("prompt"));
                    let at = sa("subagent_type").filter(|x| !x.is_empty());
                    let suffix = at.as_ref().map(|t| format!(" ({t})")).unwrap_or_default();
                    c.add(name, format!("task \"{}\"{suffix}", truncate(&d, 60)), AddOpts { data: Some(SampleData::Task { description: d, agent_type: at, result_summary: None }), ..Default::default() });
                }
                "ask" => {
                    let q = truncate(&or(sa("question"), sa("prompt")), 80);
                    c.add(name, format!("ask: \"{q}\""), AddOpts { data: Some(SampleData::Ask { question: q }), ..Default::default() });
                }
                _ => {
                    let a = if args.is_empty() { String::new() } else { js::head(&js::stringify(&Value::Object(args.clone())), 100) };
                    c.add(name, summarizer::mcp_summary(name, &a, None), AddOpts { data: Some(SampleData::Mcp { tool_name: name.to_string(), params: Some(a).filter(|x| !x.is_empty()), result: None }), ..Default::default() });
                }
            }
        }
    }
    (c.summaries(), c.files_modified())
}

fn think_text(b: &Value) -> Option<String> {
    if b["type"] != "think" {
        return None;
    }
    let t = b.get("think").filter(|v| !v.is_null())?;
    Some(js::trim(&js_string(t)).to_string())
}

fn task_key(v: &str) -> String {
    js::trim(&js::collapse_ws(&js::to_lower(v))).to_string()
}

pub fn extract(session: &Session, cfg: &Config) -> Result<Context, String> {
    let cd = read_context(&session.original_path);
    let msgs = &cd.messages;
    let (tools, files) = tool_data(msgs, cfg);
    let mut notes = Notes::default();
    let mut seen = std::collections::HashSet::new();
    for m in msgs {
        if role(m) != "assistant" {
            continue;
        }
        for b in content_blocks(m.get("content")) {
            if let Some(t) = think_text(b).filter(|t| !t.is_empty()) {
                let k = task_key(&t);
                if js::len(&t) > 10 && notes.reasoning.len() < 5 && !seen.contains(&k) {
                    seen.insert(k);
                    notes.reasoning.push(truncate(&t, 200));
                }
            }
        }
    }
    let meta_dir = is_dir(&session.original_path).then(|| session.original_path.clone());
    let wire_exists = meta_dir.as_ref().is_some_and(|d| std::fs::metadata(util::join(d, &["wire.jsonl"])).is_ok());
    notes.raw_access = Some(RawAccess { kind: if meta_dir.is_some() { "directory" } else { "file" }, path: meta_dir.clone().unwrap_or(cd.context_path.clone()), redacted: true });
    let mut warnings = vec![];
    if session.cwd.is_empty() {
        warnings.push("Kimi cwd/repo could not be resolved because the workdir hash was not found in kimi.json.".to_string());
    }
    if meta_dir.is_none() {
        warnings.push("Kimi legacy flat JSONL session has no state.json or wire.jsonl sidecar metadata.".to_string());
    } else if !wire_exists {
        warnings.push("Kimi wire.jsonl was not present; wire protocol metadata is unavailable.".to_string());
    }
    if cd.dropped > 0 {
        warnings.push(format!("Kimi context.jsonl contained {} malformed or unsupported record(s) that were skipped.", cd.dropped));
    }
    notes.fidelity_warnings = warnings;
    let mut recent: Vec<Message> = vec![];
    let mut pending: Vec<String> = vec![];
    let mut pset = std::collections::HashSet::new();
    let mut count = 0;
    for m in msgs.iter().rev() {
        if count >= cfg.recent_messages * 2 {
            break;
        }
        match role(m) {
            "user" => {
                let c = message_text(m.get("content"));
                if !c.is_empty() {
                    recent.insert(0, Message::new(Role::User, c));
                    count += 1;
                }
            }
            "assistant" => {
                let c = message_text(m.get("content"));
                if !c.is_empty() {
                    recent.insert(0, Message::new(Role::Assistant, c));
                    count += 1;
                }
                if pending.len() < 5 {
                    for b in content_blocks(m.get("content")) {
                        if let Some(t) = think_text(b).filter(|t| !t.is_empty()) {
                            let k = task_key(&t);
                            if (k.contains("need to") || k.contains("next step") || k.contains("todo") || k.contains("remaining")) && pset.insert(k) {
                                pending.push(t);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let trimmed = util::trim_messages(&recent, cfg.recent_messages);
    pending.truncate(5);
    let md = markdown::generate(session, &trimmed, &files, &pending, &tools, Some(&notes), cfg, &[])?;
    Ok(Context { session: session.clone(), recent_messages: trimmed, files_modified: files, pending_tasks: pending, tool_summaries: tools, notes: Some(notes), timeline: vec![], markdown: md })
}

