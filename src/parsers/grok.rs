//! Grok CLI (src/parsers/grok.ts): sessions/<group>/<id>/{summary.json, chat_history.jsonl}.

use crate::config::Config;
use crate::js;
use crate::markdown;
use crate::summarizer::{self, truncate, AddOpts, Collector};
use crate::types::*;
use crate::util;
use rayon::prelude::*;
use serde_json::{Map, Value};

const ORDER: &[&str] = &[
    "id", "source", "cwd", "repo", "branch", "gitSha", "summary", "lines", "bytes", "createdAt", "updatedAt", "originalPath",
    "model",
];
const SMALL_FILE: u64 = 8 * 1024;

pub fn grok_home() -> String {
    match std::env::var("GROK_HOME").ok().map(|v| js::trim(&v).to_string()).filter(|v| !v.is_empty()) {
        Some(h) => util::resolve(&h),
        None => util::join(&util::home_str(), &[".grok"]),
    }
}

fn truthy_str(v: Option<&Value>) -> Option<String> {
    v.filter(|x| js::truthy(Some(x))).map(js_string)
}

/// JS `decodeURIComponent`; Err on malformed sequences.
pub fn decode_uri_component(s: &str) -> Result<String, ()> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = std::str::from_utf8(b.get(i + 1..i + 3).ok_or(())?).map_err(|_| ())?;
            out.push(u8::from_str_radix(h, 16).map_err(|_| ())?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ())
}

fn decode_group_cwd(group_dir: &str, name: &str) -> String {
    if let Some(raw) = util::read_text(&util::join(group_dir, &[".cwd"])) {
        let t = js::trim(&raw);
        if !t.is_empty() {
            return t.to_string();
        }
    }
    decode_uri_component(name).unwrap_or_else(|_| name.to_string())
}

fn parse_date(v: Option<&Value>) -> Option<js::Date> {
    let v = v.filter(|x| js::truthy(Some(x)))?;
    let d = js::date_from_value(Some(v));
    d.is_valid().then_some(d)
}

fn grok_text(c: Option<&Value>) -> String {
    match c {
        Some(Value::String(s)) => js::trim(s).to_string(),
        Some(Value::Array(_)) => js::trim(&util::text_from_blocks(c)).to_string(),
        _ => String::new(),
    }
}

fn user_text(rec: &Value) -> Option<String> {
    if js::truthy(rec.get("synthetic_reason")) {
        return None;
    }
    let raw = grok_text(rec.get("content"));
    if raw.is_empty() {
        return None;
    }
    let q = util::clean_user_query_text(&raw);
    if q != raw {
        return Some(q);
    }
    if util::is_system_content(&raw) || raw.starts_with("<user_info>") || raw.starts_with("<git_status>") || raw.starts_with("<system-reminder>") {
        return None;
    }
    if raw.starts_with('<') || raw.starts_with('/') {
        return None;
    }
    Some(raw)
}

fn parse_arguments(raw: Option<&Value>) -> Option<Value> {
    match raw? {
        v @ Value::Object(_) => Some(v.clone()),
        Value::String(s) if !s.is_empty() => serde_json::from_str::<Value>(s).ok().filter(|v| v.is_object()),
        _ => None,
    }
}

fn first_string(args: Option<&Value>, keys: &[&str]) -> String {
    let Some(a) = args else { return String::new() };
    keys.iter().find_map(|k| a.get(*k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from)).unwrap_or_default()
}

fn record_tool_summaries(c: &mut Collector, calls: &[ToolCall]) {
    for call in calls {
        let category = match call.name.as_str() {
            "run_terminal_command" => Some("shell"),
            "read_file" => Some("read"),
            "search_replace" => Some("edit"),
            "list_dir" => Some("glob"),
            "spawn_subagent" => Some("task"),
            n => classify_tool_name(n),
        };
        let Some(category) = category else { continue };
        let a = call.arguments.as_ref();
        let fs = |keys: &[&str]| first_string(a, keys);
        let or_unknown = |s: String| if s.is_empty() { "(unknown file)".to_string() } else { s };
        let name = &call.name;
        match category {
            "shell" => {
                let cmd = fs(&["command", "cmd"]);
                c.add(name, summarizer::shell_summary(&cmd, None), AddOpts { data: Some(SampleData::Shell { command: cmd, exit_code: None, stdout_tail: None, errored: false, error_message: None }), ..Default::default() });
            }
            "read" => {
                let p = or_unknown(fs(&["target_file", "file_path", "path"]));
                c.add(name, summarizer::file_summary("read", &p, None, false), AddOpts { data: Some(SampleData::Read { file_path: p.clone(), line_start: None, line_end: None }), file_path: Some(p), ..Default::default() });
            }
            "write" => {
                let p = or_unknown(fs(&["file_path", "target_file", "path"]));
                c.add(name, summarizer::file_summary("write", &p, None, true), AddOpts { data: Some(SampleData::Write { file_path: p.clone(), is_new_file: Some(true), diff: None, diff_stats: None, error_message: None }), file_path: Some(p), is_write: true, ..Default::default() });
            }
            "edit" => {
                let p = or_unknown(fs(&["file_path", "target_file", "path"]));
                c.add(name, summarizer::file_summary("edit", &p, None, false), AddOpts { data: Some(SampleData::Edit { file_path: p.clone(), diff: None, diff_stats: None, error_message: None }), file_path: Some(p), is_write: true, ..Default::default() });
            }
            "grep" => {
                let p = fs(&["pattern", "query"]);
                c.add(name, summarizer::grep_summary(&p, None), AddOpts { data: Some(SampleData::Grep { pattern: p, target_path: None, match_count: None }), ..Default::default() });
            }
            "glob" => {
                let p = fs(&["glob_pattern", "pattern", "target_directory"]);
                c.add(name, summarizer::glob_summary(&p), AddOpts { data: Some(SampleData::Glob { pattern: p, result_count: None }), ..Default::default() });
            }
            "search" => {
                let q = fs(&["query", "search"]);
                c.add(name, summarizer::search_summary(&q), AddOpts { data: Some(SampleData::Search { query: q, result_count: None, result_preview: None }), ..Default::default() });
            }
            "fetch" => {
                let u = fs(&["url"]);
                c.add(name, summarizer::fetch_summary(&u), AddOpts { data: Some(SampleData::Fetch { url: u, result_preview: None }), ..Default::default() });
            }
            "task" => {
                let d = fs(&["description", "prompt", "task"]);
                c.add(name, summarizer::subagent_summary(&d, None), AddOpts { data: Some(SampleData::Task { description: d, agent_type: None, result_summary: None }), ..Default::default() });
            }
            _ => {
                let args = a.cloned().unwrap_or(Value::Object(Map::new()));
                c.add_simple(name, summarizer::mcp_summary(name, &truncate(&js::stringify(&args), 80), None));
            }
        }
    }
}

pub fn parse(opts: &ParseOptions) -> Vec<Session> {
    let root = util::join(&grok_home(), &["sessions"]);
    let files = util::find_files(&root, true, 3, &|name, _| name == "summary.json");
    let parsed: Vec<Option<Session>> = files
        .par_iter()
        .map(|summary_path| {
            let session_dir = util::dirname(summary_path);
            let group_dir = util::dirname(&session_dir);
            let summary = util::read_json(&util::join(&session_dir, &["summary.json"])).filter(|v| v.is_object())?;
            let info = summary.get("info");
            let cwd = truthy_str(info.and_then(|i| i.get("cwd"))).unwrap_or_else(|| decode_group_cwd(&group_dir, &util::basename(&group_dir)));
            if let Some(c) = &opts.cwd {
                if !cwd.is_empty() && util::resolve(&cwd) != util::resolve(c) {
                    return None;
                }
            }
            let id = truthy_str(info.and_then(|i| i.get("id"))).unwrap_or_else(|| util::basename(&session_dir));
            let history = util::join(&session_dir, &["chat_history.jsonl"]);
            let has_history = util::exists(&history);
            let md = std::fs::metadata(if has_history { &history } else { summary_path }).ok()?;
            let num_chat = summary.get("num_chat_messages").and_then(|v| v.as_f64());
            let (lines, bytes) = if opts.lightweight && md.len() > SMALL_FILE {
                (num_chat.unwrap_or(0.0), md.len() as f64)
            } else if has_history {
                util::file_stats(&history)
            } else {
                (num_chat.unwrap_or(0.0), md.len() as f64)
            };
            let created = parse_date(summary.get("created_at")).unwrap_or_else(|| util::birthtime(&md));
            let updated = parse_date(summary.get("last_active_at"))
                .or_else(|| parse_date(summary.get("updated_at")))
                .unwrap_or_else(|| if opts.lightweight { util::mtime(&md) } else { created });
            let title = truthy_str(summary.get("generated_title")).or_else(|| truthy_str(summary.get("session_summary"))).unwrap_or_default();
            let mut repo = None;
            if let Some(Value::Array(remotes)) = summary.get("git_remotes") {
                for r in remotes {
                    // TS: falsy remotes give '' (skipped); non-string truthy ones throw and drop the session.
                    if !js::truthy(Some(r)) {
                        continue;
                    }
                    let r = r.as_str()?;
                    let x = util::repo_from_git_url(r);
                    if !x.is_empty() {
                        repo = Some(x);
                        break;
                    }
                }
            }
            if repo.is_none() && !cwd.is_empty() {
                repo = Some(util::repo_from_cwd(&cwd));
            }
            let mut s = Session::new("grok");
            s.order = ORDER;
            s.id = id;
            s.cwd = cwd;
            s.repo = repo.filter(|r| !r.is_empty());
            s.branch = truthy_str(summary.get("head_branch"));
            s.git_sha = truthy_str(summary.get("head_commit"));
            s.summary = Some(util::clean_summary(&title, 50)).filter(|x| !x.is_empty());
            s.lines = if lines != 0.0 && !lines.is_nan() { lines } else { num_chat.filter(|n| *n != 0.0 && !n.is_nan()).unwrap_or(0.0) };
            s.bytes = bytes;
            s.created_at = created;
            s.updated_at = updated;
            s.original_path = session_dir;
            s.model = truthy_str(summary.get("current_model_id"));
            Some(s)
        })
        .collect();
    let mut out: Vec<Session> = parsed.into_iter().flatten().collect();
    util::sort_by_updated_desc(&mut out);
    if let Some(l) = opts.limit.filter(|l| *l > 0) {
        out = out.into_iter().take(l).collect();
    }
    out
}

fn empty_context(session: &Session, cfg: &Config, warning: &str) -> Result<Context, String> {
    let notes = Notes {
        fidelity_warnings: vec![warning.to_string()],
        raw_access: Some(RawAccess { kind: "directory", path: session.original_path.clone(), redacted: false }),
        ..Default::default()
    };
    let md = markdown::generate(session, &[], &[], &[], &[], Some(&notes), cfg, &[])?;
    Ok(Context { session: session.clone(), recent_messages: vec![], files_modified: vec![], pending_tasks: vec![], tool_summaries: vec![], notes: Some(notes), timeline: vec![], markdown: md })
}

pub fn extract(session: &Session, cfg: &Config) -> Result<Context, String> {
    let dir = &session.original_path;
    let history = util::join(dir, &["chat_history.jsonl"]);
    if !util::exists(&history) {
        return empty_context(session, cfg, "Grok chat_history.jsonl was not found.");
    }
    let records = util::read_jsonl(&history);
    if records.is_empty() {
        return empty_context(session, cfg, "Grok chat_history.jsonl was empty or unreadable.");
    }
    if records.iter().any(|r| r.is_null()) {
        return Err("Cannot read properties of null (reading 'type')".into());
    }
    let mut c = Collector::new(cfg);
    let mut messages: Vec<Message> = vec![];
    let mut timeline = vec![];
    let mut reasoning = vec![];
    // pending tool calls by id -> (message index, call index)
    let mut pending: std::collections::HashMap<String, (usize, usize)> = Default::default();
    let mut model = session.model.clone();
    for r in &records {
        let ty = r.get("type").and_then(|t| t.as_str());
        match ty {
            Some("system") => continue,
            Some("reasoning") => {
                let parts: Vec<String> = r
                    .get("summary")
                    .and_then(|s| s.as_array())
                    .map(|a| a.iter().filter_map(|b| b.get("text").and_then(|t| t.as_str()).filter(|t| !t.is_empty()).map(String::from)).collect())
                    .unwrap_or_default();
                let thought = js::trim(&parts.join("\n")).to_string();
                if !thought.is_empty() && reasoning.len() < 10 {
                    reasoning.push(truncate(&thought, 240));
                }
                continue;
            }
            Some("tool_result") => {
                let t = grok_text(r.get("content"));
                if let Some(id) = truthy_str(r.get("tool_call_id")) {
                    if let Some((mi, ci)) = pending.get(&id) {
                        if !t.is_empty() {
                            messages[*mi].tool_calls[*ci].result = Some(truncate(&t, 500));
                        }
                    }
                }
                continue;
            }
            Some("user") => {
                let Some(t) = user_text(r) else { continue };
                let m = Message::new(Role::User, t);
                timeline.push(Event::message(&m, timeline.len()));
                messages.push(m);
                continue;
            }
            Some("assistant") => {}
            _ => continue,
        }
        if let Some(mid) = truthy_str(r.get("model_id")) {
            model = Some(mid);
        }
        let text = grok_text(r.get("content"));
        let calls: Vec<ToolCall> = r
            .get("tool_calls")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter(|c| c.get("name").and_then(|n| n.as_str()).is_some_and(|n| !n.is_empty()))
                    .map(|c| ToolCall {
                        name: c["name"].as_str().unwrap().to_string(),
                        id: truthy_str(c.get("id")),
                        arguments: parse_arguments(c.get("arguments")),
                        ..Default::default()
                    })
                    .collect()
            })
            .unwrap_or_default();
        if text.is_empty() && calls.is_empty() {
            continue;
        }
        let mut m = Message::new(Role::Assistant, text);
        m.tool_calls = calls.clone();
        timeline.push(Event::message(&m, timeline.len()));
        messages.push(m);
        if !calls.is_empty() {
            record_tool_summaries(&mut c, &calls);
            let mi = messages.len() - 1;
            for (ci, call) in calls.iter().enumerate() {
                if let Some(id) = &call.id {
                    pending.insert(id.clone(), (mi, ci));
                }
            }
        }
    }
    let recent = util::trim_messages(&messages, cfg.recent_messages);
    let notes = Notes {
        model: model.filter(|m| !m.is_empty()),
        reasoning,
        raw_access: Some(RawAccess { kind: "directory", path: dir.clone(), redacted: false }),
        ..Default::default()
    };
    let files = c.files_modified();
    let tools = c.summaries();
    let md = markdown::generate(session, &recent, &files, &[], &tools, Some(&notes), cfg, &timeline)?;
    Ok(Context { session: session.clone(), recent_messages: recent, files_modified: files, pending_tasks: vec![], tool_summaries: tools, notes: Some(notes), timeline, markdown: md })
}
