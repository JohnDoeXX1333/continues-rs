//! Claude Code (src/parsers/claude.ts).

use crate::config::Config;
use crate::js::{self, Date};
use crate::markdown;
use crate::summarizer::{self, truncate};
use crate::types::*;
use crate::util::{self, Flow};
use rayon::prelude::*;
use serde_json::Value;
use std::collections::HashSet;

const ORDER: &[&str] =
    &["id", "source", "cwd", "repo", "branch", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "summary"];

fn projects_dir() -> String {
    match util::env_nonempty("CLAUDE_CONFIG_DIR") {
        Some(d) => util::join(&d, &["projects"]),
        None => util::join(&util::home_str(), &[".claude", "projects"]),
    }
}

fn slug_from_cwd(cwd: &str) -> String {
    cwd.replace('\\', "/").replace(':', "").replace(['/', '.'], "-")
}

/// Discovery input set (also the index stamp with default options).
pub fn find_session_files(opts: &ParseOptions) -> Vec<String> {
    let root = match &opts.cwd {
        Some(c) => util::join(&projects_dir(), &[&slug_from_cwd(c)]),
        None => projects_dir(),
    };
    util::find_files(&root, true, usize::MAX, &|name, _| {
        name.ends_with(".jsonl")
            && !name.contains("debug")
            && crate::re!(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\.jsonl\z").is_match(name)
    })
}

fn strip_markup(text: &str) -> String {
    let t = crate::re!(r"(?is)<local-command-caveat>.*?</local-command-caveat>").replace_all(text, "");
    let t = crate::re!(r"(?is)<command-name>.*?</command-name>").replace_all(&t, "");
    let t = crate::re!(r"(?is)<command-message>.*?</command-message>").replace_all(&t, "");
    let t = crate::re!(r"(?is)<command-args>.*?</command-args>").replace_all(&t, "");
    let t = crate::re!(r"(?is)<local-command-stdout>.*?</local-command-stdout>").replace_all(&t, "");
    js::trim(&t).to_string()
}

fn msg_timestamp(m: &Value) -> Option<String> {
    if let Some(t) = m.get("timestamp").filter(|v| js::truthy(Some(v))) {
        return Some(js_string(t));
    }
    m.get("snapshot").and_then(|s| s.get("timestamp")).and_then(|t| t.as_str()).map(String::from)
}

fn content_of(m: &Value) -> Option<&Value> {
    m.get("message").and_then(|x| x.get("content"))
}

fn ty(m: &Value) -> &str {
    m.get("type").and_then(|t| t.as_str()).unwrap_or("")
}

struct Info {
    session_id: String,
    cwd: String,
    git_branch: String,
    first_user: String,
    first_ts: String,
    last_ts: String,
}

fn parse_info(path: &str, opts: &ParseOptions) -> Info {
    let mut i = Info {
        session_id: String::new(),
        cwd: String::new(),
        git_branch: String::new(),
        first_user: String::new(),
        first_ts: String::new(),
        last_ts: String::new(),
    };
    let (mut first_ms, mut last_ms) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut visit = |m: &Value, _: usize| -> Flow {
        if !m.is_object() {
            return Flow::Continue;
        }
        if i.session_id.is_empty() && js::truthy(m.get("sessionId")) {
            i.session_id = js_string(&m["sessionId"]);
        }
        if i.cwd.is_empty() && js::truthy(m.get("cwd")) {
            i.cwd = js_string(&m["cwd"]);
        }
        if i.git_branch.is_empty() && js::truthy(m.get("gitBranch")) {
            i.git_branch = js_string(&m["gitBranch"]);
        }
        if let Some(ts) = msg_timestamp(m) {
            let t = js::parse_date(&ts).0;
            if !t.is_nan() {
                if t < first_ms {
                    first_ms = t;
                    i.first_ts = ts.clone();
                }
                if t > last_ms {
                    last_ms = t;
                    i.last_ts = ts;
                }
            }
        }
        if i.first_user.is_empty() && ty(m) == "user" && js::truthy(content_of(m)) {
            let c = strip_markup(&util::text_from_blocks(content_of(m)));
            if util::is_real_user_message(&c) {
                i.first_user = c;
            }
        }
        if opts.lightweight && !i.session_id.is_empty() && !i.cwd.is_empty() && !i.first_user.is_empty() {
            return Flow::Stop;
        }
        Flow::Continue
    };
    if opts.lightweight {
        util::scan_jsonl_head(path, 50, None, &mut visit);
    } else {
        util::scan_jsonl(path, None, &mut visit);
    }
    if i.session_id.is_empty() {
        i.session_id = util::basename_ext(path, ".jsonl");
    }
    i
}

pub fn parse(opts: &ParseOptions) -> Vec<Session> {
    let files = find_session_files(opts);
    let parsed: Vec<Option<Session>> = files
        .par_iter()
        .map(|path| {
            let info = parse_info(path, opts);
            if let Some(c) = &opts.cwd {
                if !info.cwd.is_empty() && !util::matches_cwd(&info.cwd, c) {
                    return None;
                }
            }
            let md = std::fs::metadata(path).ok()?;
            let (lines, bytes) = if opts.lightweight { (0.0, md.len() as f64) } else { util::file_stats(path) };
            let summary = util::clean_summary(&info.first_user, 50);
            let mut s = Session::new("claude");
            s.order = ORDER;
            s.id = info.session_id;
            s.repo = Some(util::repo_from_cwd(&info.cwd));
            s.cwd = info.cwd;
            s.branch = Some(info.git_branch);
            s.lines = lines;
            s.bytes = bytes;
            s.created_at = if !opts.lightweight && !info.first_ts.is_empty() { js::parse_date(&info.first_ts) } else { util::birthtime(&md) };
            s.updated_at = if !opts.lightweight && !info.last_ts.is_empty() { js::parse_date(&info.last_ts) } else { util::mtime(&md) };
            s.original_path = path.clone();
            s.summary = Some(summary).filter(|x| !x.is_empty());
            Some(s)
        })
        .collect();
    let mut sessions: Vec<Session> = parsed.into_iter().flatten().filter(|s| s.bytes > 200.0).collect();
    util::sort_by_updated_desc(&mut sessions);
    if let Some(l) = opts.limit.filter(|l| *l > 0) {
        sessions.truncate(l);
    }
    sessions
}

fn has_human_text_blocks(m: &Value) -> bool {
    match content_of(m) {
        None => false,
        Some(c) if !js::truthy(Some(c)) => false,
        Some(Value::String(s)) => util::is_real_user_message(&strip_markup(s)),
        Some(Value::Array(a)) => a.iter().any(|b| {
            b.get("type").and_then(|t| t.as_str()) == Some("text")
                && js::truthy(b.get("text"))
                && util::is_real_user_message(&strip_markup(&js_string(&b["text"])))
        }),
        _ => false,
    }
}

fn is_meta(m: &Value) -> bool {
    m.get("isMeta") == Some(&Value::Bool(true)) || ty(m) == "permission-mode" || ty(m) == "file-history-snapshot"
}

fn tag_regex(tag: &str) -> &'static regex::Regex {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, &'static regex::Regex>>> =
        std::sync::OnceLock::new();
    let mut m = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    m.entry(tag.to_string())
        .or_insert_with(|| Box::leak(Box::new(regex::Regex::new(&format!(r"(?is)<{tag}>(.*?)</{tag}>")).unwrap())))
}

fn tag_value(text: &str, tags: &[&str]) -> Option<String> {
    for t in tags {
        let re = tag_regex(t);
        if let Some(c) = re.captures(text) {
            if !c[1].is_empty() {
                return Some(js::trim(&c[1]).to_string());
            }
        }
    }
    None
}

struct TaskStatus {
    task_id: String,
    status: Option<String>,
    task_type: Option<String>,
    description: Option<String>,
}

fn task_statuses_from_text(text: &str) -> Vec<TaskStatus> {
    let parse_block = |b: &str| -> Option<TaskStatus> {
        let task_id = tag_value(b, &["task-id", "task_id"])?;
        Some(TaskStatus {
            task_id,
            status: tag_value(b, &["status"]),
            task_type: tag_value(b, &["task-type", "task_type"]),
            description: tag_value(b, &["summary", "description"]),
        })
    };
    let blocks: Vec<&str> = crate::re!(r"(?is)<task-notification>.*?</task-notification>").find_iter(text).map(|m| m.as_str()).collect();
    if !blocks.is_empty() {
        return blocks.into_iter().filter_map(parse_block).collect();
    }
    parse_block(text).into_iter().collect()
}

fn tool_result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|i| i.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn norm(s: &str) -> String {
    js::trim(&js::to_lower(s)).to_string()
}

fn is_terminal(status: Option<&str>) -> bool {
    match status.filter(|s| !s.is_empty()) {
        None => false,
        Some(s) => [
            "completed", "complete", "success", "succeeded", "done", "failed", "error", "killed", "cancelled", "canceled",
            "timeout", "timed_out",
        ]
        .contains(&norm(s).as_str()),
    }
}

fn is_completed(status: Option<&str>) -> bool {
    match status.filter(|s| !s.is_empty()) {
        None => false,
        Some(s) => ["completed", "complete", "success", "succeeded", "done"].contains(&norm(s).as_str()),
    }
}

fn user_task_notifications(msgs: &[Value]) -> Vec<TaskStatus> {
    let mut out = vec![];
    for m in msgs {
        if ty(m) != "user" {
            continue;
        }
        match content_of(m) {
            Some(Value::String(s)) => out.extend(task_statuses_from_text(s)),
            Some(Value::Array(a)) => {
                for b in a {
                    if b.get("type").and_then(|t| t.as_str()) != Some("text") || !js::truthy(b.get("text")) {
                        continue;
                    }
                    out.extend(task_statuses_from_text(&js_string(&b["text"])));
                }
            }
            _ => {}
        }
    }
    out
}

fn task_output_statuses(msgs: &[Value]) -> Vec<TaskStatus> {
    let mut out = vec![];
    let mut by_id: std::collections::HashMap<String, String> = Default::default();
    for m in msgs {
        let Some(Value::Array(a)) = content_of(m) else { continue };
        for b in a {
            let bt = b.get("type").and_then(|t| t.as_str());
            if bt == Some("tool_use") {
                if let (Some(id), Some(name)) = (str_truthy(b.get("id")), str_truthy(b.get("name"))) {
                    by_id.insert(id, name);
                }
                continue;
            }
            if bt != Some("tool_result") {
                continue;
            }
            let Some(tid) = str_truthy(b.get("tool_use_id")) else { continue };
            if by_id.get(&tid).map(String::as_str) != Some("TaskOutput") {
                continue;
            }
            let text = tool_result_text(b.get("content"));
            if text.is_empty() {
                continue;
            }
            out.extend(task_statuses_from_text(&text));
        }
    }
    out
}

fn str_truthy(v: Option<&Value>) -> Option<String> {
    v.filter(|x| js::truthy(Some(x))).map(js_string)
}

struct QueueOp {
    task_id: String,
    description: String,
    task_type: Option<String>,
    operation: String,
    status: Option<String>,
}

fn queue_operations(msgs: &[Value]) -> Vec<QueueOp> {
    let mut out = vec![];
    for m in msgs {
        if ty(m) != "queue-operation" {
            continue;
        }
        let operation = str_truthy(m.get("operation")).unwrap_or_default();
        let content = str_truthy(m.get("content")).unwrap_or_default();
        if content.is_empty() {
            continue;
        }
        let tagged = task_statuses_from_text(&content);
        if !tagged.is_empty() {
            for t in tagged {
                out.push(QueueOp {
                    task_id: t.task_id,
                    description: t.description.unwrap_or_default(),
                    task_type: t.task_type,
                    operation: operation.clone(),
                    status: t.status,
                });
            }
            continue;
        }
        match serde_json::from_str::<Value>(&content) {
            Ok(p) => {
                let task_id = str_truthy(p.get("task_id")).unwrap_or_default();
                if !task_id.is_empty() {
                    out.push(QueueOp {
                        task_id,
                        description: str_truthy(p.get("description")).unwrap_or_default(),
                        task_type: str_truthy(p.get("task_type")),
                        operation: operation.clone(),
                        status: str_truthy(p.get("status")),
                    });
                }
            }
            Err(_) => {
                let cap = |re: &regex::Regex| re.captures(&content).map(|c| c[1].to_string());
                if let Some(task_id) = cap(crate::re!(r#""task_id"[\s\x{FEFF}]*:[\s\x{FEFF}]*"([^"]+)""#)) {
                    out.push(QueueOp {
                        task_id,
                        description: cap(crate::re!(r#""description"[\s\x{FEFF}]*:[\s\x{FEFF}]*"([^"]+)""#)).unwrap_or_default(),
                        task_type: cap(crate::re!(r#""task_type"[\s\x{FEFF}]*:[\s\x{FEFF}]*"([^"]+)""#)),
                        operation: operation.clone(),
                        status: None,
                    });
                }
            }
        }
    }
    out
}

struct AgentResult {
    agent_id: String,
    description: String,
    status: Option<String>,
    output_file: Option<String>,
    result: String,
}

fn agent_tool_results(msgs: &[Value]) -> Vec<AgentResult> {
    let mut out = vec![];
    let mut calls: std::collections::HashMap<String, String> = Default::default();
    for m in msgs {
        let content = content_of(m);
        if let Some(Value::Array(a)) = content {
            for b in a {
                if b.get("type").and_then(|t| t.as_str()) != Some("tool_use") || b.get("name").and_then(|t| t.as_str()) != Some("Agent") {
                    continue;
                }
                let id = b.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let desc = b.get("input").and_then(|i| i.get("description")).and_then(|v| v.as_str()).unwrap_or("").to_string();
                if !id.is_empty() {
                    calls.insert(id, desc);
                }
            }
        }
        let Some(r) = m.get("toolUseResult").filter(|v| v.is_object()) else { continue };
        let agent_id = r.get("agentId").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if agent_id.is_empty() {
            continue;
        }
        let mut desc = r.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if desc.is_empty() {
            if let Some(p) = r.get("prompt").and_then(|v| v.as_str()) {
                desc = p.split('\n').next().unwrap_or("").to_string();
            }
        }
        if desc.is_empty() {
            if let Some(Value::Array(a)) = content {
                let tid = a
                    .iter()
                    .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("tool_result"))
                    .find_map(|b| b.get("tool_use_id").and_then(|v| v.as_str()));
                desc = tid.and_then(|t| calls.get(t).cloned()).unwrap_or_default();
            }
        }
        out.push(AgentResult {
            agent_id,
            description: desc,
            status: r.get("status").and_then(|v| v.as_str()).map(String::from),
            output_file: r.get("outputFile").and_then(|v| v.as_str()).map(String::from),
            result: tool_result_text(r.get("content")),
        });
    }
    out
}

fn normalize_status(status: Option<&str>, fallback: &str) -> String {
    let Some(s) = status.filter(|s| !s.is_empty()) else { return fallback.into() };
    let n = js::to_lower(s);
    if is_completed(Some(&n)) {
        "completed".into()
    } else if ["error", "failed", "failure"].contains(&n.as_str()) {
        "error".into()
    } else if ["killed", "cancelled", "canceled", "timeout", "timed_out"].contains(&n.as_str()) {
        "killed".into()
    } else {
        fallback.into()
    }
}

fn resolve_subagent_path(dir: &str, task_id: &str, output_file: Option<&str>) -> String {
    let mut cands = vec![];
    if let Some(o) = output_file.filter(|o| !o.is_empty()) {
        cands.push(if o.starts_with('/') { o.to_string() } else { util::join(dir, &[o]) });
    }
    cands.push(util::join(dir, &["subagents", &format!("agent-{task_id}.jsonl")]));
    cands.push(util::join(dir, &["subagents", &format!("{task_id}.jsonl")]));
    for c in &cands {
        if util::exists(c) {
            return c.clone();
        }
    }
    let sub = util::join(dir, &["subagents"]);
    if let Some(rd) = util::read_dir_sorted(&sub) {
        for e in rd {
            let n = e.file_name().to_string_lossy().to_string();
            if n.ends_with(".jsonl") && n.contains(task_id) {
                return util::join(&sub, &[&n]);
            }
        }
    }
    cands[0].clone()
}

fn is_termination(text: &str) -> bool {
    let l = js::to_lower(text);
    l.contains("out of extra usage")
        || l.contains("rate limit")
        || l.contains("resets ")
        || (js::len(text) < 50 && (l.contains("usage") || l.contains("limit")))
}

fn subagent_result(path: &str) -> (Option<String>, &'static str, usize) {
    if !util::exists(path) {
        return (None, "killed", 0);
    }
    let msgs = util::read_jsonl(path);
    let (mut count, mut last, mut killed) = (0, None, false);
    for m in &msgs {
        if ty(m) == "assistant" {
            if let Some(Value::Array(a)) = content_of(m) {
                count += a.iter().filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("tool_use")).count();
                let text = util::text_from_blocks(content_of(m));
                if !text.is_empty() && js::len(&text) > 50 && !is_termination(&text) {
                    last = Some(text.clone());
                }
                if !text.is_empty() && is_termination(&text) {
                    killed = true;
                }
            }
        }
    }
    (last, if killed { "killed" } else { "completed" }, count)
}

fn pending_from_thinking(msgs: &[Value], max: usize) -> Vec<String> {
    let names = ["crash-think-tool", "must-use-think-tool-crash-crash", "sequential-thinking", "think"];
    let mut tasks: Vec<String> = vec![];
    for m in msgs.iter().rev() {
        if tasks.len() >= max {
            break;
        }
        if ty(m) != "assistant" {
            continue;
        }
        let Some(Value::Array(a)) = content_of(m) else { continue };
        for b in a {
            if tasks.len() >= max {
                break;
            }
            if b.get("type").and_then(|t| t.as_str()) != Some("tool_use") {
                continue;
            }
            let name = b.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if !names.contains(&name) {
                continue;
            }
            let Some(input) = b.get("input").filter(|v| js::truthy(Some(v))) else { continue };
            if let Some(na) = input.get("next_action").and_then(|v| v.as_str()) {
                if js::len(na) > 5 {
                    let t = truncate(js::trim(na), 200);
                    if !tasks.contains(&t) {
                        tasks.push(t);
                    }
                }
            }
        }
    }
    tasks
}

fn has_compaction_cue(msgs: &[Value]) -> bool {
    if msgs.iter().any(|m| js::truthy(m.get("isCompactSummary"))) {
        return true;
    }
    for m in msgs {
        let t = ty(m);
        if t != "user" && t != "assistant" {
            continue;
        }
        let text = util::text_from_blocks(content_of(m));
        if !text.is_empty()
            && crate::re!(r"(?i)(continued from a previous conversation|ran out of context|summary below covers|conversation compacted)").is_match(&text)
        {
            return true;
        }
    }
    false
}

fn latest_compact_summary(path: &str, max: usize) -> Option<String> {
    let mut compact = None;
    for m in util::read_jsonl(path) {
        if !js::truthy(m.get("isCompactSummary")) || !js::truthy(content_of(&m)) {
            continue;
        }
        let t = util::text_from_blocks(content_of(&m));
        if !t.is_empty() {
            compact = Some(truncate(&t, max));
        }
    }
    compact
}

fn previous_sessions(session: &Session, max_depth: usize) -> Vec<Session> {
    if max_depth == 0 {
        return vec![];
    }
    // The TS code re-parses every Claude session (full mode) per call; the result is the same within one
    // process, so parse once and reuse it.
    // Keyed by projects dir so a changed CLAUDE_CONFIG_DIR/HOME in the same process is not served stale data.
    static FULL: std::sync::Mutex<Option<(String, std::sync::Arc<Vec<Session>>)>> = std::sync::Mutex::new(None);
    let root = projects_dir();
    let all = {
        let mut g = FULL.lock().unwrap_or_else(|e| e.into_inner());
        match g.as_ref() {
            Some((r, v)) if *r == root => v.clone(),
            _ => {
                let v = std::sync::Arc::new(parse(&ParseOptions::default()));
                *g = Some((root, v.clone()));
                v
            }
        }
    };
    let mut cands: Vec<Session> = all.iter().filter(|s| s.id != session.id && s.cwd == session.cwd).cloned().collect();
    util::sort_by_updated_desc(&mut cands);
    let mut out = vec![];
    let mut visited: HashSet<String> = HashSet::from([session.id.clone()]);
    let time_or = |d: &Date, u: &Date| if d.0 != 0.0 && !d.0.is_nan() { d.0 } else { u.0 };
    let mut cursor = time_or(&session.created_at, &session.updated_at);
    for c in cands {
        if out.len() >= max_depth {
            break;
        }
        if visited.contains(&c.id) {
            continue;
        }
        if c.updated_at.0 > cursor {
            continue;
        }
        cursor = time_or(&c.created_at, &c.updated_at);
        visited.insert(c.id.clone());
        out.push(c);
    }
    out
}

fn chain_prefix(session: &Session, msgs: &[Value], cfg: &Config) -> Result<Option<String>, String> {
    if !cfg.agents.claude.chain_compacted_history || !has_compaction_cue(msgs) {
        return Ok(None);
    }
    let prev = previous_sessions(session, cfg.agents.claude.chain_max_depth);
    if prev.is_empty() {
        return Ok(None);
    }
    let mut l: Vec<String> = vec![
        "# Previous Session Chain Context".into(),
        String::new(),
        "The current Claude session appears compacted; best-effort predecessor sessions are included below.".into(),
        String::new(),
        "## Chained Previous Sessions".into(),
        String::new(),
    ];
    for (i, p) in prev.iter().rev().enumerate() {
        let iso = p.updated_at.iso().ok_or("Invalid time value")?;
        l.push(format!("### {}. {} ({})", i + 1, p.id, js::head(&iso, 16).replacen('T', " ", 1)));
        l.push(format!("- **Session file**: `{}`", markdown::safe_path(&p.original_path)));
        if let Some(s) = p.summary.as_ref().filter(|s| !s.is_empty()) {
            l.push(format!("- **Summary**: {}", truncate(s, cfg.agents.claude.chain_summary_chars)));
        }
        if let Some(c) = latest_compact_summary(&p.original_path, cfg.agents.claude.chain_summary_chars) {
            l.push(format!("- **Compact summary**: {c}"));
        }
        l.push(String::new());
    }
    Ok(Some(js::trim(&l.join("\n")).to_string()))
}

fn session_notes(msgs: &[Value], anthropic: &[Value], cfg: &Config) -> Notes {
    let mut n = Notes::default();
    for m in msgs {
        if js::truthy(m.get("model")) && n.model.is_none() {
            n.model = Some(js_string(&m["model"]));
            break;
        }
    }
    let mut usage_seen = false;
    let (mut ti, mut to) = (0.0, 0.0);
    let mut cache: Option<(f64, f64)> = None;
    for m in msgs {
        if ty(m) != "assistant" {
            continue;
        }
        let Some(mo) = m.get("message").filter(|v| js::truthy(Some(v))) else { continue };
        if js::truthy(mo.get("model")) && n.model.is_none() {
            n.model = Some(js_string(&mo["model"]));
        }
        let Some(u) = mo.get("usage").filter(|v| js::truthy(Some(v))) else { continue };
        usage_seen = true;
        let g = |k: &str| u.get(k).and_then(|v| v.as_f64()).filter(|x| !x.is_nan()).unwrap_or(0.0);
        ti += g("input_tokens");
        to += g("output_tokens");
        let (cc, cr) = (g("cache_creation_input_tokens"), g("cache_read_input_tokens"));
        if cc != 0.0 || cr != 0.0 {
            let e = cache.get_or_insert((0.0, 0.0));
            e.0 += cc;
            e.1 += cr;
        }
    }
    if usage_seen {
        n.token_usage = Some((ti, to));
    }
    n.cache_tokens = cache;
    n.reasoning = summarizer::thinking_highlights(anthropic, cfg.thinking.max_highlights);
    for m in msgs {
        if js::truthy(m.get("isCompactSummary")) && js::truthy(content_of(m)) {
            let t = util::text_from_blocks(content_of(m));
            if !t.is_empty() {
                n.compact_summary = Some(truncate(&t, cfg.compact_summary.max_chars));
            }
        }
    }
    n
}

pub fn extract(session: &Session, cfg: &Config) -> Result<Context, String> {
    let msgs = util::read_jsonl(&session.original_path);
    if msgs.iter().any(|m| m.is_null()) {
        return Err("Cannot read properties of null (reading 'message')".into());
    }
    let anthropic: Vec<Value> = msgs
        .iter()
        .filter(|m| matches!(content_of(m), Some(Value::Array(_))))
        .map(|m| serde_json::json!({"role": m["message"].get("role").cloned().unwrap_or(Value::Null), "content": m["message"]["content"].clone()}))
        .collect();
    let (tool_summaries, files_modified) = summarizer::extract_anthropic_tool_data(&anthropic, cfg);
    let mut notes = session_notes(&msgs, &anthropic, cfg);
    let mut pending: Vec<String> = vec![];
    if cfg.mcp.thinking_tools.extract_reasoning {
        let max = cfg.mcp.thinking_tools.max_reasoning_chars;
        let mut steps = vec![];
        for m in &anthropic {
            for b in m["content"].as_array().unwrap() {
                if b.get("type").and_then(|t| t.as_str()) != Some("tool_use") {
                    continue;
                }
                let name = b.get("name").filter(|v| js::truthy(Some(v))).map(js_string);
                let input = b.get("input").filter(|v| js::truthy(Some(v)));
                if let (Some(name), Some(input)) = (name, input) {
                    if summarizer::is_thinking_tool(&name) {
                        let s = |k: &str| input.get(k).filter(|v| js::truthy(Some(v))).map(js_string).unwrap_or_default();
                        let num0 = |k: &str| input.get(k).filter(|v| js::truthy(Some(v))).map(js_string).unwrap_or_else(|| "0".into());
                        steps.push(ReasoningStep {
                            step_number: num0("step_number"),
                            total_steps: num0("estimated_total"),
                            purpose: s("purpose"),
                            thought: truncate(&s("thought"), max),
                            next_action: truncate(&s("next_action"), max),
                        });
                    }
                }
            }
        }
        notes.reasoning_steps = steps;
    }
    if cfg.pending_tasks.extract_from_thinking {
        pending.extend(pending_from_thinking(&msgs, cfg.pending_tasks.max_tasks));
    }
    let recent: Vec<Message> = msgs
        .iter()
        .filter(|m| {
            let t = ty(m);
            if t != "user" && t != "assistant" {
                return false;
            }
            if is_meta(m) || js::truthy(m.get("isCompactSummary")) {
                return false;
            }
            if cfg.agents.claude.separate_human_from_tool_results && t == "user" && !has_human_text_blocks(m) {
                return false;
            }
            true
        })
        .filter_map(|m| {
            let content = strip_markup(&util::text_from_blocks(content_of(m)));
            if content.is_empty() {
                return None;
            }
            let role = if ty(m) == "user" { Role::User } else { Role::Assistant };
            let ts = msg_timestamp(m).map(|t| js::parse_date(&t)).filter(|d| d.is_valid());
            let mut msg = Message::new(role, content);
            msg.timestamp = ts;
            msg.source_id = m.get("uuid").map(js_string);
            msg.source_parent_id = m.get("parentUuid").map(js_string);
            Some(msg)
        })
        .collect();
    if cfg.agents.claude.parse_subagents {
        let dir = session.original_path.strip_suffix(".jsonl").unwrap_or(&session.original_path).to_string();
        let ops = queue_operations(&msgs);
        let mut statuses = user_task_notifications(&msgs);
        statuses.extend(task_output_statuses(&msgs));
        let agents = agent_tool_results(&msgs);
        let mut terminal: HashSet<String> = HashSet::new();
        let mut completed: HashSet<String> = HashSet::new();
        for op in &ops {
            if op.operation != "enqueue" {
                terminal.insert(op.task_id.clone());
            }
            if is_terminal(op.status.as_deref()) {
                terminal.insert(op.task_id.clone());
            }
            if is_completed(op.status.as_deref()) {
                completed.insert(op.task_id.clone());
            }
        }
        for st in &statuses {
            if is_terminal(st.status.as_deref()) {
                terminal.insert(st.task_id.clone());
            }
            if is_completed(st.status.as_deref()) {
                completed.insert(st.task_id.clone());
            }
        }
        let mut seen = HashSet::new();
        let unique: Vec<&QueueOp> = ops.iter().filter(|o| o.operation == "enqueue" && seen.insert(o.task_id.clone())).collect();
        let mut count = 0;
        let mut processed: HashSet<String> = HashSet::new();
        let max_chars = cfg.task.subagent_result_chars;
        for task in unique {
            if count >= cfg.task.max_samples {
                break;
            }
            if task.task_type.as_deref().is_some_and(|t| t != "local_agent") {
                continue;
            }
            processed.insert(task.task_id.clone());
            let (text, ext, tools) = subagent_result(&resolve_subagent_path(&dir, &task.task_id, None));
            let status = if text.is_none() && completed.contains(&task.task_id) { "completed" } else { ext };
            notes.subagent_results.push(SubagentResult {
                task_id: task.task_id.clone(),
                description: task.description.clone(),
                status: status.into(),
                result: text.as_ref().map(|t| truncate(t, max_chars)),
                tool_call_count: tools,
            });
            if let Some(t) = &text {
                notes.reasoning.push(format!("Subagent \"{}\": {}", task.description, truncate(t, max_chars)));
                count += 1;
            } else if !terminal.contains(&task.task_id)
                && cfg.pending_tasks.extract_from_subagents
                && pending.len() < cfg.pending_tasks.max_tasks
            {
                pending.push(format!("Incomplete subagent: {}", task.description));
            }
        }
        for a in &agents {
            if count >= cfg.task.max_samples {
                break;
            }
            if processed.contains(&a.agent_id) {
                continue;
            }
            processed.insert(a.agent_id.clone());
            let (text, ext, tools) = subagent_result(&resolve_subagent_path(&dir, &a.agent_id, a.output_file.as_deref()));
            let result_text = text.or_else(|| Some(a.result.clone()).filter(|r| !r.is_empty()));
            let status = normalize_status(a.status.as_deref(), if result_text.is_some() { "completed" } else { ext });
            let desc = if a.description.is_empty() { format!("Agent {}", a.agent_id) } else { a.description.clone() };
            notes.subagent_results.push(SubagentResult {
                task_id: a.agent_id.clone(),
                description: desc.clone(),
                status: status.clone(),
                result: result_text.as_ref().map(|t| truncate(t, max_chars)),
                tool_call_count: tools,
            });
            if let Some(t) = &result_text {
                notes.reasoning.push(format!("Subagent \"{desc}\": {}", truncate(t, max_chars)));
                count += 1;
            } else if !is_terminal(Some(&status))
                && cfg.pending_tasks.extract_from_subagents
                && pending.len() < cfg.pending_tasks.max_tasks
            {
                pending.push(format!("Incomplete subagent: {desc}"));
            }
        }
    }
    if cfg.agents.claude.parse_tool_results_dir {
        let dir = session.original_path.strip_suffix(".jsonl").unwrap_or(&session.original_path).to_string();
        let tr = util::join(&dir, &["tool-results"]);
        if let Some(rd) = util::read_dir_sorted(&tr) {
            for e in rd {
                if !e.file_type().map(|f| f.is_file()).unwrap_or(false) {
                    continue;
                }
                let name = e.file_name().to_string_lossy().to_string();
                let fp = util::join(&tr, &[&name]);
                let (Ok(md), Some(_)) = (std::fs::metadata(&fp), util::read_text(&fp)) else { continue };
                notes.external_tool_results += 1;
                notes.reasoning.push(format!("tool-result: {name} ({} KB)", js::to_fixed(md.len() as f64 / 1024.0, 1)));
            }
        }
    }
    let final_messages = util::trim_messages(&recent, cfg.recent_messages);
    let timeline: Vec<Event> = final_messages.iter().enumerate().map(|(i, m)| Event::message(m, i)).collect();
    let mut dedup: Vec<String> = vec![];
    for p in pending {
        if !dedup.contains(&p) {
            dedup.push(p);
        }
    }
    dedup.truncate(cfg.pending_tasks.max_tasks);
    let base = markdown::generate(session, &final_messages, &files_modified, &dedup, &tool_summaries, Some(&notes), cfg, &timeline)?;
    let md = match chain_prefix(session, &msgs, cfg)? {
        Some(p) => format!("{p}\n\n---\n\n{base}"),
        None => base,
    };
    Ok(Context {
        session: session.clone(),
        recent_messages: final_messages,
        files_modified,
        pending_tasks: dedup,
        tool_summaries,
        notes: Some(notes),
        timeline,
        markdown: md,
    })
}
