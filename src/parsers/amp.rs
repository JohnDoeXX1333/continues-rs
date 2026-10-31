//! Amp CLI (src/parsers/amp.ts): one JSON document per thread.

use crate::config::Config;
use crate::js;
use crate::markdown;
use crate::summarizer::truncate;
use crate::types::*;
use crate::util;
use serde_json::Value;

const ORDER: &[&str] = &[
    "id", "source", "cwd", "repo", "branch", "gitSha", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "summary",
    "model",
];

fn base_dir() -> String {
    match util::env_nonempty("XDG_DATA_HOME") {
        Some(x) => util::join(&x, &["amp", "threads"]),
        None => util::join(&util::home_str(), &[".local", "share", "amp", "threads"]),
    }
}

/// Node `fileURLToPath` for `file://` URIs; empty string when it would throw.
pub fn file_url_to_path(uri: &str) -> String {
    let Ok(u) = url::Url::parse(uri) else { return String::new() };
    if u.scheme() != "file" {
        return String::new();
    }
    if let Some(h) = u.host_str() {
        if !h.is_empty() && h != "localhost" {
            return String::new();
        }
    }
    if u.path().to_ascii_lowercase().contains("%2f") {
        return String::new();
    }
    match percent_encoding::percent_decode_str(u.path()).decode_utf8() {
        Ok(p) => p.into_owned(),
        Err(_) => String::from_utf8_lossy(&percent_encoding::percent_decode_str(u.path()).collect::<Vec<u8>>()).into_owned(),
    }
}

fn read_thread(path: &str) -> Option<(Value, String)> {
    let raw = util::read_text(path)?;
    let data: Value = serde_json::from_str(&raw).ok()?;
    if !data.get("id").is_some_and(|v| v.is_string()) || !data.get("created").is_some_and(|v| v.is_number()) || !data.get("messages").is_some_and(|v| v.is_array()) {
        return None;
    }
    Some((data, raw))
}

fn message_text(m: &Value) -> String {
    js::trim(&util::text_from_blocks(m.get("content"))).to_string()
}

fn extract_model(t: &Value) -> Option<String> {
    let tags = t.get("env")?.get("initial")?.get("tags")?.as_array()?;
    tags.iter().filter_map(|x| x.as_str()).find(|x| x.starts_with("model:")).map(|x| x["model:".len()..].to_string())
}

struct Meta {
    cwd: String,
    repo: Option<String>,
    branch: Option<String>,
    git_sha: Option<String>,
}

fn metadata(t: &Value) -> Meta {
    let tree = t.get("env").and_then(|e| e.get("initial")).and_then(|i| i.get("trees")).and_then(|tr| tr.get(0));
    let uri = tree.and_then(|x| x.get("uri")).and_then(|u| u.as_str());
    let cwd = match uri {
        Some(u) if u.starts_with("file://") => file_url_to_path(u),
        _ => String::new(),
    };
    let repo_obj = tree.and_then(|x| x.get("repository"));
    let git_url = repo_obj.and_then(|r| r.get("url")).and_then(|u| u.as_str());
    let repo = util::extract_repo(git_url, &cwd);
    let rf = repo_obj.and_then(|r| r.get("ref")).and_then(|v| v.as_str());
    let branch = rf.map(|r| r.strip_prefix("refs/heads/").unwrap_or(r).to_string()).filter(|b| !b.is_empty());
    let sha = repo_obj.and_then(|r| r.get("sha")).filter(|v| js::truthy(Some(v))).map(js_string);
    Meta { cwd, repo: Some(repo).filter(|r| !r.is_empty()), branch, git_sha: sha }
}

pub fn parse(_o: &ParseOptions) -> Vec<Session> {
    let mut out = vec![];
    for f in util::find_files(&base_dir(), false, usize::MAX, &|n, _| n.ends_with(".json")) {
        let Some((t, raw)) = read_thread(&f) else { continue };
        let id = t["id"].as_str().unwrap().to_string();
        if id.is_empty() {
            continue;
        }
        let first_user = t["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"))
            .map(message_text)
            .find(|x| !x.is_empty())
            .unwrap_or_default();
        let title = t.get("title").filter(|v| js::truthy(Some(v))).map(js_string).unwrap_or(first_user);
        let summary = util::clean_summary(&title, 50);
        let meta = metadata(&t);
        let Ok(md) = std::fs::metadata(&f) else { continue };
        let mut s = Session::new("amp");
        s.order = ORDER;
        s.id = id;
        s.cwd = meta.cwd;
        s.repo = meta.repo;
        s.branch = meta.branch;
        s.git_sha = meta.git_sha;
        s.lines = raw.split('\n').count() as f64;
        s.bytes = md.len() as f64;
        s.created_at = js::date_from_value(t.get("created"));
        s.updated_at = js::Date::from_ms(md.modified().map(js::Date::ms_f64).unwrap_or(f64::NAN));
        s.original_path = f.clone();
        s.summary = Some(summary).filter(|x| !x.is_empty());
        s.model = extract_model(&t);
        out.push(s);
    }
    let mut out: Vec<Session> = out.into_iter().filter(|s| s.summary.is_some()).collect();
    util::sort_by_updated_desc(&mut out);
    out
}

pub fn extract(session: &Session, cfg: &Config) -> Result<Context, String> {
    let Some((t, _)) = read_thread(&session.original_path) else {
        let md = markdown::generate(session, &[], &[], &[], &[], None, cfg, &[])?;
        return Ok(Context { session: session.clone(), recent_messages: vec![], files_modified: vec![], pending_tasks: vec![], tool_summaries: vec![], notes: None, timeline: vec![], markdown: md });
    };
    let meta = metadata(&t);
    let mut notes = Notes { model: extract_model(&t), ..Default::default() };
    if let Some(Value::Array(events)) = t.get("usageLedger").and_then(|u| u.get("events")) {
        let (mut i, mut o) = (0.0, 0.0);
        for e in events {
            if e.get("operationType").and_then(|v| v.as_str()) == Some("title-generation") {
                continue;
            }
            if let Some(tk) = e.get("tokens").filter(|v| js::truthy(Some(v))) {
                i += tk.get("input").and_then(|v| v.as_f64()).unwrap_or(0.0);
                o += tk.get("output").and_then(|v| v.as_f64()).unwrap_or(0.0);
            }
            if notes.model.is_none() && js::truthy(e.get("model")) {
                notes.model = Some(js_string(&e["model"]));
            }
        }
        if i > 0.0 || o > 0.0 {
            notes.token_usage = Some((i, o));
        }
    }
    let mut s = session.clone();
    if s.cwd.is_empty() {
        s.cwd = meta.cwd.clone();
    }
    if s.repo.as_deref().unwrap_or("").is_empty() {
        s.repo = meta.repo.clone();
    }
    if s.branch.as_deref().unwrap_or("").is_empty() {
        s.branch = meta.branch.clone();
    }
    if s.git_sha.as_deref().unwrap_or("").is_empty() {
        s.git_sha = meta.git_sha.clone();
    }
    if s.model.as_deref().unwrap_or("").is_empty() {
        s.model = notes.model.clone();
    }
    let msgs = t["messages"].as_array().unwrap();
    let created = t.get("created").cloned();
    let mut recent = vec![];
    let mut timeline = vec![];
    for m in util::tail_slice(msgs, cfg.recent_messages * 2) {
        let text = message_text(m);
        if text.is_empty() {
            continue;
        }
        let role = match m.get("role").and_then(|r| r.as_str()) {
            Some("user") => Role::User,
            Some("assistant") => Role::Assistant,
            _ => continue,
        };
        let sent = m.get("meta").and_then(|x| x.get("sentAt")).filter(|v| !v.is_null()).cloned().or(created.clone());
        let mut msg = Message::new(role, text);
        msg.timestamp = Some(js::date_from_value(sent.as_ref()));
        msg.source_id = Some(m.get("messageId").map(js_string).unwrap_or_else(|| "undefined".into()));
        timeline.push(Event::message(&msg, timeline.len()));
        recent.push(msg);
    }
    let mut pending: Vec<String> = vec![];
    let assistants: Vec<&Value> = msgs.iter().filter(|m| m.get("role").and_then(|r| r.as_str()) == Some("assistant")).collect();
    let kw = |s: &str| s.contains("todo") || s.contains("next step") || s.contains("remaining") || s.contains("need to");
    for m in util::tail_slice(&assistants, 3) {
        if pending.len() >= 5 {
            break;
        }
        let text = message_text(m);
        if kw(&js::to_lower(&text)) {
            for sentence in text.split(['.', '!', '\n']).filter(|x| !x.is_empty()) {
                if pending.len() >= 5 {
                    break;
                }
                if kw(&js::to_lower(sentence)) {
                    pending.push(truncate(js::trim(sentence), 120));
                }
            }
        }
    }
    let trimmed = util::tail_slice(&recent, cfg.recent_messages).to_vec();
    let md = markdown::generate(&s, &trimmed, &[], &pending, &[], Some(&notes), cfg, &timeline)?;
    Ok(Context { session: s, recent_messages: trimmed, files_modified: vec![], pending_tasks: pending, tool_summaries: vec![], notes: Some(notes), timeline, markdown: md })
}
