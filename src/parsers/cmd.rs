//! CommandCode, tool name `cmd` (src/parsers/commandcode.ts).

use crate::config::Config;
use crate::js;
use crate::markdown;
use crate::summarizer::{self, truncate};
use crate::types::*;
use crate::util::{self, Flow};
use rayon::prelude::*;
use serde_json::{json, Value};

const ORDER: &[&str] = &[
    "id", "source", "cwd", "repo", "branch", "summary", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "model",
];
const SMALL_FILE: u64 = 8 * 1024;

pub fn projects_dir() -> String {
    let home = util::env_nonempty("COMMANDCODE_HOME").unwrap_or_else(|| util::join(&util::home_str(), &[".commandcode"]));
    util::join(&home, &["projects"])
}

fn truthy_str(v: Option<&Value>) -> Option<String> {
    v.filter(|x| js::truthy(Some(x))).map(js_string)
}

fn record_message(r: &Value) -> Option<Value> {
    if r.get("type").and_then(|t| t.as_str()) == Some("message") {
        return r.get("message").filter(|m| !m.is_null()).cloned();
    }
    if js::truthy(r.get("role")) {
        return Some(json!({"role": r["role"], "content": r.get("content").cloned().unwrap_or(Value::Null)}));
    }
    None
}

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

fn sidecar_model(path: &str) -> Option<String> {
    let p = format!("{}.meta.json", path.strip_suffix(".jsonl").unwrap_or(path));
    util::read_json(&p)?.get("model")?.as_str().map(String::from)
}

#[derive(Default)]
struct Meta {
    id: Option<String>,
    cwd: Option<String>,
    first_user: String,
    session_name: Option<String>,
    model: Option<String>,
    branch: Option<String>,
    first_ts: Option<Value>,
    last_ts: Option<Value>,
}

fn visit(m: &mut Meta, r: &Value) {
    if !r.is_object() {
        return;
    }
    let ty = r.get("type").and_then(|t| t.as_str());
    if ty == Some("session") {
        if m.id.is_none() {
            m.id = truthy_str(r.get("id"));
        }
        if m.cwd.is_none() {
            m.cwd = truthy_str(r.get("cwd"));
        }
    }
    if m.id.is_none() {
        m.id = truthy_str(r.get("sessionId"));
    }
    if js::truthy(r.get("timestamp")) {
        if m.first_ts.is_none() {
            m.first_ts = r.get("timestamp").cloned();
        }
        m.last_ts = r.get("timestamp").cloned();
    }
    if ty == Some("session_info") && js::truthy(r.get("name")) {
        m.session_name = truthy_str(r.get("name"));
    }
    if ty == Some("model_change") {
        m.model = truthy_str(r.get("modelId")).or_else(|| truthy_str(r.get("model"))).or(m.model.take());
    }
    if let Some(b) = truthy_str(r.get("gitBranch")).filter(|b| b != "-") {
        m.branch = Some(b);
    }
    let msg = record_message(r);
    if let Some(mm) = msg.as_ref().and_then(|x| truthy_str(x.get("model"))) {
        m.model = Some(mm);
    }
    if m.first_user.is_empty() && msg.as_ref().and_then(|x| x.get("role")).and_then(|x| x.as_str()) == Some("user") {
        m.first_user = text_from_content(msg.as_ref().and_then(|x| x.get("content")));
    }
}

pub fn parse(opts: &ParseOptions) -> Vec<Session> {
    let files = util::find_files(&projects_dir(), true, 1, &|n, _| n.ends_with(".jsonl") && !n.ends_with(".checkpoints.jsonl"));
    let parsed: Vec<Option<Session>> = files
        .par_iter()
        .map(|path| {
            let mut m = Meta { model: sidecar_model(path), ..Default::default() };
            if opts.lightweight {
                util::scan_jsonl_head(path, 100, None, |v, _| {
                    visit(&mut m, v);
                    if !m.first_user.is_empty() && m.id.is_some() { Flow::Stop } else { Flow::Continue }
                });
            } else {
                util::scan_jsonl(path, None, |v, _| {
                    visit(&mut m, v);
                    Flow::Continue
                });
            }
            let id = m.id.clone().unwrap_or_else(|| util::basename_ext(path, ".jsonl"));
            let cwd = m.cwd.clone().unwrap_or_else(|| util::cwd_from_slug(&util::basename(&util::dirname(path))));
            if let Some(c) = &opts.cwd {
                if util::resolve(&cwd) != util::resolve(c) {
                    return None;
                }
            }
            let md = std::fs::metadata(path).ok()?;
            let (lines, _) = if opts.lightweight && md.len() > SMALL_FILE { (0.0, 0.0) } else { util::file_stats(path) };
            let mut s = Session::new("cmd");
            s.order = ORDER;
            s.id = id;
            s.repo = Some(util::repo_from_cwd(&cwd));
            s.cwd = cwd;
            s.branch = m.branch;
            s.summary = m.session_name.or_else(|| Some(util::clean_summary(&m.first_user, 50)).filter(|x| !x.is_empty()));
            s.lines = lines;
            s.bytes = md.len() as f64;
            s.created_at = match &m.first_ts {
                Some(v) => js::date_from_value(Some(v)),
                None => util::birthtime(&md),
            };
            s.updated_at = if opts.lightweight {
                util::mtime(&md)
            } else {
                match &m.last_ts {
                    Some(v) => js::date_from_value(Some(v)),
                    None => util::mtime(&md),
                }
            };
            s.original_path = path.clone();
            s.model = m.model;
            Some(s)
        })
        .collect();
    let mut out: Vec<Session> = parsed.into_iter().flatten().filter(|s| s.lines == 0.0 || s.lines > 1.0).collect();
    util::sort_by_updated_desc(&mut out);
    out
}

fn active_branch(records: &[Value]) -> Vec<Value> {
    let tree: Vec<&Value> =
        records.iter().filter(|r| r.get("type").and_then(|t| t.as_str()) != Some("session") && js::truthy(r.get("id"))).collect();
    if !tree.iter().any(|r| r.get("parentId").is_some()) {
        return records.iter().filter(|r| js::truthy(r.get("role"))).cloned().collect();
    }
    let mut by_id: std::collections::HashMap<String, &Value> = Default::default();
    for r in &tree {
        by_id.insert(js_string(&r["id"]), r);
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

fn stringify_tool_output(o: Option<&Value>) -> String {
    match o {
        Some(Value::String(s)) => s.clone(),
        None => String::new(),
        Some(v) => {
            if let Some(Value::String(s)) = v.as_object().and_then(|m| m.get("value")) {
                return s.clone();
            }
            js::stringify(v)
        }
    }
}

fn to_anthropic(records: &[Value]) -> Vec<Value> {
    let mut out = vec![];
    for r in records {
        let Some(message) = record_message(r) else { continue };
        if r.get("role").and_then(|x| x.as_str()) == Some("tool") {
            let blocks = r.get("content").and_then(|c| c.as_array()).cloned().unwrap_or_default();
            let content: Vec<Value> = blocks
                .iter()
                .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("tool-result"))
                .map(|b| {
                    json!({
                        "type": "tool_result",
                        "tool_use_id": truthy_str(b.get("toolCallId")).unwrap_or_default(),
                        "content": stringify_tool_output(b.get("output")),
                    })
                })
                .collect();
            out.push(json!({"role": "user", "content": content}));
            continue;
        }
        if message.get("role").and_then(|x| x.as_str()) == Some("toolResult") {
            let mut tr = serde_json::Map::new();
            tr.insert("type".into(), json!("tool_result"));
            tr.insert("tool_use_id".into(), json!(truthy_str(message.get("toolCallId")).unwrap_or_default()));
            tr.insert("content".into(), json!(text_from_content(message.get("content"))));
            if let Some(e) = message.get("isError") {
                tr.insert("is_error".into(), e.clone());
            }
            out.push(json!({"role": "user", "content": [Value::Object(tr)]}));
            continue;
        }
        let content = match message.get("content") {
            Some(Value::Array(a)) => Value::Array(
                a.iter()
                    .map(|b| match b.get("type").and_then(|t| t.as_str()) {
                        Some("tool-call") => json!({
                            "type": "tool_use",
                            "id": truthy_str(b.get("toolCallId")).unwrap_or_default(),
                            "name": truthy_str(b.get("toolName")).unwrap_or_default(),
                            "input": b.get("input").filter(|v| js::truthy(Some(v))).cloned().unwrap_or(json!({})),
                        }),
                        Some("toolCall") => json!({
                            "type": "tool_use",
                            "id": truthy_str(b.get("id")).unwrap_or_default(),
                            "name": truthy_str(b.get("name")).unwrap_or_default(),
                            "input": b.get("arguments").filter(|v| js::truthy(Some(v))).cloned().unwrap_or(json!({})),
                        }),
                        Some("reasoning") => json!({"type": "thinking", "thinking": truthy_str(b.get("text")).unwrap_or_default()}),
                        _ => b.clone(),
                    })
                    .collect(),
            ),
            other => other.cloned().unwrap_or(Value::Null),
        };
        let role = truthy_str(message.get("role")).unwrap_or_else(|| "user".into());
        out.push(json!({"role": role, "content": content}));
    }
    out
}

fn notes_for(records: &[Value], path: &str, fallback_model: Option<String>) -> Notes {
    let mut n = Notes { model: fallback_model, raw_access: Some(RawAccess { kind: "file", path: path.to_string(), redacted: false }), ..Default::default() };
    let (mut i, mut o, mut cr, mut cw) = (0.0, 0.0, 0.0, 0.0);
    for r in records {
        let ty = r.get("type").and_then(|t| t.as_str());
        if ty == Some("model_change") {
            n.model = truthy_str(r.get("modelId")).or_else(|| truthy_str(r.get("model"))).or(n.model.take());
        }
        if ty == Some("compaction") && js::truthy(r.get("summary")) {
            n.compact_summary = Some(truncate(&js_string(&r["summary"]), 500));
        }
        let Some(m) = record_message(r) else { continue };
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
    n.reasoning = summarizer::thinking_highlights(&to_anthropic(records), 5);
    n
}

pub fn extract(session: &Session, cfg: &Config) -> Result<Context, String> {
    let all = util::read_jsonl(&session.original_path);
    if all.iter().any(|r| r.is_null()) {
        return Err("Cannot read properties of null (reading 'type')".into());
    }
    let records = active_branch(&all);
    let anthropic = to_anthropic(&records);
    let (tools, files) = summarizer::extract_anthropic_tool_data(&anthropic, cfg);
    let notes = notes_for(&records, &session.original_path, session.model.clone());
    let mut recent = vec![];
    let mut timeline = vec![];
    for r in &records {
        let Some(m) = record_message(r) else { continue };
        let role = match m.get("role").and_then(|x| x.as_str()) {
            Some("user") => Role::User,
            Some("assistant") => Role::Assistant,
            _ => continue,
        };
        let text = text_from_content(m.get("content"));
        if text.is_empty() || util::is_system_content(&text) {
            continue;
        }
        let mut msg = Message::new(role, text);
        msg.timestamp = r.get("timestamp").filter(|v| js::truthy(Some(v))).map(|v| js::date_from_value(Some(v)));
        msg.source_id = r.get("id").map(js_string);
        msg.source_parent_id = r.get("parentId").filter(|v| !v.is_null()).map(js_string);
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
