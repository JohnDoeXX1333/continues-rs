//! Pi Coding Agent and Oh My Pi (src/parsers/pi-family.ts).

use crate::config::Config;
use crate::js;
use crate::markdown;
use crate::summarizer::{self, truncate};
use crate::types::*;
use crate::util::{self, Flow};
use rayon::prelude::*;
use serde_json::{json, Value};

const ORDER: &[&str] =
    &["id", "source", "cwd", "repo", "summary", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "model"];
const SMALL_FILE: u64 = 8 * 1024;

pub fn session_dir(source: &str) -> String {
    let home = util::home_str();
    if source == "pi" {
        if let Some(d) = util::env_nonempty("PI_CODING_AGENT_SESSION_DIR") {
            return d;
        }
        let agent = util::env_nonempty("PI_CODING_AGENT_DIR").unwrap_or_else(|| util::join(&home, &[".pi", "agent"]));
        return util::join(&agent, &["sessions"]);
    }
    util::join(&home, &[".omp", "agent", "sessions"])
}

fn truthy_str(v: Option<&Value>) -> Option<String> {
    v.filter(|x| js::truthy(Some(x))).map(js_string)
}

/// `textFromContent`: strings as-is, arrays -> text blocks joined and trimmed.
fn text_from_content(c: Option<&Value>) -> String {
    match c {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => js::trim(
            &a.iter()
                .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text") && b.get("text").is_some_and(|t| t.is_string()))
                .map(|b| b["text"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .to_string(),
        _ => String::new(),
    }
}

struct Meta {
    header_id: Option<String>,
    header_cwd: Option<String>,
    first_user: String,
    session_name: Option<String>,
    model: Option<String>,
    first_ts: Option<Value>,
    last_ts: Option<Value>,
}

fn scan_metadata(path: &str) -> Meta {
    let mut m = Meta { header_id: None, header_cwd: None, first_user: String::new(), session_name: None, model: None, first_ts: None, last_ts: None };
    let mut header_set = false;
    let mut visit = |e: &Value| {
        if !e.is_object() {
            return;
        }
        let ty = e.get("type").and_then(|t| t.as_str());
        if ty == Some("session") && !header_set && js::truthy(e.get("id")) && js::truthy(e.get("cwd")) {
            header_set = true;
            m.header_id = Some(js_string(&e["id"]));
            m.header_cwd = Some(js_string(&e["cwd"]));
        }
        if js::truthy(e.get("timestamp")) {
            if m.first_ts.is_none() {
                m.first_ts = e.get("timestamp").cloned();
            }
            m.last_ts = e.get("timestamp").cloned();
        }
        if ty == Some("session_info") && js::truthy(e.get("name")) {
            m.session_name = truthy_str(e.get("name"));
        }
        if ty == Some("model_change") {
            m.model = truthy_str(e.get("modelId")).or_else(|| truthy_str(e.get("model"))).or(m.model.take());
        }
        if ty == Some("message") {
            let msg = e.get("message");
            if let Some(mm) = truthy_str(msg.and_then(|x| x.get("model"))) {
                m.model = Some(mm);
            }
            if m.first_user.is_empty() && msg.and_then(|x| x.get("role")).and_then(|r| r.as_str()) == Some("user") {
                m.first_user = text_from_content(msg.and_then(|x| x.get("content")));
            }
        }
    };
    util::scan_jsonl(path, None, |v, _| {
        visit(v);
        Flow::Continue
    });
    m
}

/// Lightweight scan that stops as soon as `firstUserMessage && header` (TS head scan semantics).
fn scan_metadata_stop(path: &str) -> Meta {
    let mut m = Meta { header_id: None, header_cwd: None, first_user: String::new(), session_name: None, model: None, first_ts: None, last_ts: None };
    let mut header_set = false;
    util::scan_jsonl_head(path, 100, None, |e, _| {
        if e.is_object() {
            let ty = e.get("type").and_then(|t| t.as_str());
            if ty == Some("session") && !header_set && js::truthy(e.get("id")) && js::truthy(e.get("cwd")) {
                header_set = true;
                m.header_id = Some(js_string(&e["id"]));
                m.header_cwd = Some(js_string(&e["cwd"]));
            }
            if js::truthy(e.get("timestamp")) {
                if m.first_ts.is_none() {
                    m.first_ts = e.get("timestamp").cloned();
                }
                m.last_ts = e.get("timestamp").cloned();
            }
            if ty == Some("session_info") && js::truthy(e.get("name")) {
                m.session_name = truthy_str(e.get("name"));
            }
            if ty == Some("model_change") {
                m.model = truthy_str(e.get("modelId")).or_else(|| truthy_str(e.get("model"))).or(m.model.take());
            }
            if ty == Some("message") {
                let msg = e.get("message");
                if let Some(mm) = truthy_str(msg.and_then(|x| x.get("model"))) {
                    m.model = Some(mm);
                }
                if m.first_user.is_empty() && msg.and_then(|x| x.get("role")).and_then(|r| r.as_str()) == Some("user") {
                    m.first_user = text_from_content(msg.and_then(|x| x.get("content")));
                }
            }
        }
        if !m.first_user.is_empty() && header_set { Flow::Stop } else { Flow::Continue }
    });
    m
}

fn parse_source(source: &'static str, opts: &ParseOptions) -> Vec<Session> {
    let files = util::find_files(&session_dir(source), true, 1, &|name, _| name.ends_with(".jsonl"));
    let parsed: Vec<Option<Session>> = files
        .par_iter()
        .map(|path| {
            let meta = if opts.lightweight { scan_metadata_stop(path) } else { scan_metadata(path) };
            let id = meta.header_id?;
            let cwd = meta.header_cwd?;
            if let Some(c) = &opts.cwd {
                if util::resolve(&cwd) != util::resolve(c) {
                    return None;
                }
            }
            let md = std::fs::metadata(path).ok()?;
            let (lines, _) = if opts.lightweight && md.len() > SMALL_FILE { (0.0, 0.0) } else { util::file_stats(path) };
            let mut s = Session::new(source);
            s.order = ORDER;
            s.id = id;
            s.repo = Some(util::repo_from_cwd(&cwd));
            s.summary = meta.session_name.or_else(|| Some(util::clean_summary(&meta.first_user, 50)).filter(|x| !x.is_empty()));
            s.cwd = cwd;
            s.lines = lines;
            s.bytes = md.len() as f64;
            s.created_at = match &meta.first_ts {
                Some(v) => js::date_from_value(Some(v)),
                None => util::birthtime(&md),
            };
            s.updated_at = if opts.lightweight {
                util::mtime(&md)
            } else {
                match &meta.last_ts {
                    Some(v) => js::date_from_value(Some(v)),
                    None => util::mtime(&md),
                }
            };
            s.original_path = path.clone();
            s.model = meta.model;
            Some(s)
        })
        .collect();
    let mut out: Vec<Session> = parsed.into_iter().flatten().filter(|s| s.lines == 0.0 || s.lines > 1.0).collect();
    util::sort_by_updated_desc(&mut out);
    out
}

pub fn parse_pi(o: &ParseOptions) -> Vec<Session> {
    parse_source("pi", o)
}
pub fn parse_omp(o: &ParseOptions) -> Vec<Session> {
    parse_source("omp", o)
}
pub fn extract_pi(s: &Session, c: &Config) -> Result<Context, String> {
    extract(s, c)
}
pub fn extract_omp(s: &Session, c: &Config) -> Result<Context, String> {
    extract(s, c)
}

fn active_branch(entries: &[Value]) -> Vec<Value> {
    let tree: Vec<&Value> =
        entries.iter().filter(|e| e.get("type").and_then(|t| t.as_str()) != Some("session") && js::truthy(e.get("id"))).collect();
    if !tree.iter().any(|e| e.get("parentId").is_some()) {
        return tree.into_iter().cloned().collect();
    }
    let mut by_id: std::collections::HashMap<String, &Value> = Default::default();
    for e in &tree {
        by_id.insert(js_string(&e["id"]), e);
    }
    let mut branch = vec![];
    let mut visited = std::collections::HashSet::new();
    let mut cur = tree.last().copied();
    while let Some(c) = cur {
        let Some(id) = truthy_str(c.get("id")) else { break };
        if !visited.insert(id) {
            break;
        }
        branch.push(c.clone());
        cur = truthy_str(c.get("parentId")).and_then(|p| by_id.get(&p).copied());
    }
    branch.reverse();
    branch
}

fn to_anthropic(entries: &[Value]) -> Vec<Value> {
    entries
        .iter()
        .filter(|e| e.get("type").and_then(|t| t.as_str()) == Some("message") && js::truthy(e.get("message")))
        .map(|e| {
            let m = &e["message"];
            if m.get("role").and_then(|r| r.as_str()) == Some("toolResult") {
                let mut tr = serde_json::Map::new();
                tr.insert("type".into(), json!("tool_result"));
                tr.insert("tool_use_id".into(), json!(truthy_str(m.get("toolCallId")).unwrap_or_default()));
                tr.insert("content".into(), json!(text_from_content(m.get("content"))));
                if let Some(ie) = m.get("isError") {
                    tr.insert("is_error".into(), ie.clone());
                }
                return json!({"role": "user", "content": [Value::Object(tr)]});
            }
            let content = match m.get("content") {
                Some(Value::Array(a)) => Value::Array(
                    a.iter()
                        .map(|b| {
                            if b.get("type").and_then(|t| t.as_str()) == Some("toolCall") {
                                json!({
                                    "type": "tool_use",
                                    "id": truthy_str(b.get("id")).unwrap_or_default(),
                                    "name": truthy_str(b.get("name")).unwrap_or_default(),
                                    "input": b.get("arguments").filter(|v| js::truthy(Some(v))).cloned().unwrap_or(json!({})),
                                })
                            } else {
                                b.clone()
                            }
                        })
                        .collect(),
                ),
                other => other.cloned().unwrap_or(Value::Null),
            };
            let role = truthy_str(m.get("role")).unwrap_or_else(|| "user".into());
            json!({"role": role, "content": content})
        })
        .collect()
}

fn notes_for(entries: &[Value], path: &str) -> Notes {
    let mut n = Notes { raw_access: Some(RawAccess { kind: "file", path: path.to_string(), redacted: false }), ..Default::default() };
    let (mut i, mut o, mut cr, mut cw) = (0.0, 0.0, 0.0, 0.0);
    for e in entries {
        let ty = e.get("type").and_then(|t| t.as_str());
        if ty == Some("model_change") {
            n.model = truthy_str(e.get("modelId")).or_else(|| truthy_str(e.get("model"))).or(n.model.take());
        }
        if ty == Some("compaction") && js::truthy(e.get("summary")) {
            n.compact_summary = Some(truncate(&js_string(&e["summary"]), 500));
        }
        if ty != Some("message") || !js::truthy(e.get("message")) {
            continue;
        }
        let m = &e["message"];
        if let Some(mm) = truthy_str(m.get("model")) {
            n.model = Some(mm);
        }
        let u = |k: &str| m.get("usage").and_then(|x| x.get(k)).and_then(|v| v.as_f64()).filter(|v| !v.is_nan()).unwrap_or(0.0);
        i += u("input");
        o += u("output");
        cr += u("cacheRead");
        cw += u("cacheWrite");
    }
    if i != 0.0 || o != 0.0 {
        n.token_usage = Some((i, o));
    }
    if cr != 0.0 || cw != 0.0 {
        n.cache_tokens = Some((cw, cr));
    }
    n.reasoning = summarizer::thinking_highlights(&to_anthropic(entries), 5);
    n
}

fn extract(session: &Session, cfg: &Config) -> Result<Context, String> {
    let all = util::read_jsonl(&session.original_path);
    if all.iter().any(|e| e.is_null()) {
        return Err("Cannot read properties of null (reading 'type')".into());
    }
    let entries = active_branch(&all);
    let anthropic = to_anthropic(&entries);
    let (tools, files) = summarizer::extract_anthropic_tool_data(&anthropic, cfg);
    let notes = notes_for(&entries, &session.original_path);
    let mut recent = vec![];
    let mut timeline = vec![];
    for e in &entries {
        if e.get("type").and_then(|t| t.as_str()) != Some("message") || !js::truthy(e.get("message")) {
            continue;
        }
        let m = &e["message"];
        let role = match m.get("role").and_then(|r| r.as_str()) {
            Some("user") => Role::User,
            Some("assistant") => Role::Assistant,
            _ => continue,
        };
        let text = text_from_content(m.get("content"));
        if text.is_empty() || util::is_system_content(&text) {
            continue;
        }
        let mut msg = Message::new(role, text);
        msg.timestamp = e.get("timestamp").filter(|v| js::truthy(Some(v))).map(|v| js::date_from_value(Some(v)));
        msg.source_id = e.get("id").map(js_string);
        msg.source_parent_id = e.get("parentId").filter(|v| !v.is_null()).map(js_string);
        timeline.push(Event::message(&msg, timeline.len()));
        recent.push(msg);
    }
    let trimmed = util::tail_slice(&recent, cfg.recent_messages).to_vec();
    let md = markdown::generate(session, &trimmed, &files, &[], &tools, Some(&notes), cfg, &timeline)?;
    let mut s = session.clone();
    if let Some(m) = &notes.model {
        s.model = Some(m.clone());
    }
    Ok(Context { session: s, recent_messages: trimmed, files_modified: files, pending_tasks: vec![], tool_summaries: tools, notes: Some(notes), timeline, markdown: md })
}
