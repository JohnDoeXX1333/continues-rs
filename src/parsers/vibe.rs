//! Mistral Vibe (src/parsers/vibe.ts): `$VIBE_HOME/logs/session/unified/<id>/` with meta.json,
//! listing-summary.json, CURRENT, generations/<gen>/manifest.json, content-addressed chunks and a
//! journal segment written after the snapshot.

use crate::config::Config;
use crate::js::{self, Date};
use crate::markdown;
use crate::summarizer::{file_summary, mcp_summary, shell_summary, truncate, AddOpts, Collector};
use crate::types::*;
use crate::util;
use serde_json::{Map, Value};

type Rec = Map<String, Value>;

const ORDER: &[&str] =
    &["id", "source", "cwd", "repo", "branch", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "summary", "model"];

fn s(r: &Rec, k: &str) -> Option<String> {
    r.get(k).and_then(|v| v.as_str()).filter(|v| !v.is_empty()).map(String::from)
}

fn n(r: &Rec, k: &str) -> Option<f64> {
    r.get(k).filter(|v| v.is_number()).and_then(|v| v.as_f64())
}

fn rec(r: &Rec, k: &str) -> Rec {
    r.get(k).and_then(|v| v.as_object()).cloned().unwrap_or_default()
}

fn read_rec(path: &str) -> Option<Rec> {
    match util::read_json(path)? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

fn vibe_home() -> String {
    let home = util::home_str();
    let explicit = std::env::var("VIBE_HOME").ok().map(|v| js::trim(&v).to_string()).filter(|v| !v.is_empty());
    match explicit {
        None => util::join(&home, &[".vibe"]),
        Some(e) if e == "~" => home,
        Some(e) => match e.strip_prefix("~/") {
            Some(rest) => util::join(&home, &[rest]),
            None => util::resolve(&e),
        },
    }
}

fn sessions_root() -> String {
    util::join(&vibe_home(), &["logs", "session", "unified"])
}

fn parse_date(r: &Rec, k: &str) -> Option<Date> {
    let d = js::parse_date(&s(r, k)?);
    d.is_valid().then_some(d)
}

fn date_from_ms(r: &Rec, k: &str) -> Option<Date> {
    let d = Date::from_ms(n(r, k)?);
    d.is_valid().then_some(d)
}

fn directory_bytes(dir: &str) -> f64 {
    util::find_files(dir, true, 3, &|_, _| true)
        .iter()
        .filter_map(|f| std::fs::metadata(f).ok())
        .map(|m| m.len() as f64)
        .sum()
}

fn listed_session(dir: &str) -> Rec {
    let listing = read_rec(&util::join(dir, &["listing-summary.json"])).unwrap_or_default();
    rec(&rec(&listing, "entry"), "session")
}

pub fn parse(_o: &ParseOptions) -> Vec<Session> {
    let root = sessions_root();
    let Some(entries) = util::read_dir_sorted(&root) else { return vec![] };
    let mut out = vec![];
    for e in entries {
        if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        let dir = util::join(&root, &[&name]);
        let meta_path = util::join(&dir, &["meta.json"]);
        let Some(meta) = read_rec(&meta_path) else { continue };
        let listed = listed_session(&dir);
        let summary_source = s(&meta, "title").or_else(|| s(&listed, "title")).or_else(|| s(&listed, "preview")).unwrap_or_default();
        let summary = util::clean_summary(&summary_source, 50);
        if summary.is_empty() {
            continue;
        }
        let fallback = std::fs::metadata(&meta_path).map(|m| util::mtime(&m)).unwrap_or(Date::from_ms(0.0));
        let created = parse_date(&meta, "start_time").or_else(|| date_from_ms(&listed, "createdAt")).unwrap_or(fallback);
        let updated = parse_date(&meta, "end_time").or_else(|| date_from_ms(&listed, "updatedAt")).unwrap_or(created);
        let cwd = s(&rec(&meta, "environment"), "working_directory").or_else(|| s(&meta, "origin_directory")).unwrap_or_default();
        let current = read_rec(&util::join(&dir, &["CURRENT"])).unwrap_or_default();

        let mut session = Session::new("vibe");
        session.order = ORDER;
        session.id = s(&meta, "session_id").unwrap_or(name);
        session.repo = Some(util::repo_from_cwd(&cwd));
        session.cwd = cwd;
        session.branch = s(&meta, "git_branch");
        session.lines = n(&current, "snapshot_sequence").unwrap_or(0.0);
        session.bytes = directory_bytes(&dir);
        session.created_at = created;
        session.updated_at = updated;
        session.original_path = dir;
        session.summary = Some(summary);
        session.model = s(&rec(&meta, "config"), "active_model");
        out.push(session);
    }
    util::sort_by_updated_desc(&mut out);
    out
}

fn entry_id(e: &Rec) -> Option<&str> {
    e.get("id").and_then(|v| v.as_str())
}

/// History entries: the snapshot's projection chunks, then the journal deltas written after it.
fn load_entries(dir: &str) -> Vec<Rec> {
    let alnum = crate::re!(r"^[A-Za-z0-9]+$");
    let current = read_rec(&util::join(dir, &["CURRENT"])).unwrap_or_default();
    let Some(generation) = s(&current, "generation").filter(|g| alnum.is_match(g)) else { return vec![] };
    let manifest = read_rec(&util::join(dir, &["generations", &generation, "manifest.json"])).unwrap_or_default();

    let mut entries: Vec<Rec> = vec![];
    if let Some(Value::Array(chunks)) = rec(&manifest, "projection_state").get("chunks") {
        for chunk in chunks {
            let Some(hash) = chunk.as_str().filter(|h| alnum.is_match(h)) else { continue };
            if let Some(Value::Array(items)) = util::read_json(&util::join(dir, &["chunks", &format!("{hash}.json")])) {
                entries.extend(items.into_iter().filter_map(|i| match i {
                    Value::Object(m) => Some(m),
                    _ => None,
                }));
            }
        }
    }

    let snapshot = n(&manifest, "snapshot_sequence").unwrap_or(0.0);
    let Some(segment) = s(&rec(&manifest, "recovery_journal_segment"), "path")
        .filter(|p| crate::re!(r"^journal/[A-Za-z0-9._-]+$").is_match(p))
    else {
        return entries;
    };
    let Some(journal) = util::read_text(&format!("{}/{segment}", dir.trim_end_matches('/'))) else { return entries };
    for line in journal.split('\n') {
        if js::trim(line).is_empty() {
            continue;
        }
        let Some(Value::Object(record)) = js::parse(line) else { continue };
        if record.get("type").and_then(|t| t.as_str()) != Some("projection_delta") {
            continue;
        }
        if !n(&record, "sequence").is_some_and(|seq| seq > snapshot) {
            continue;
        }
        let Some(Value::Array(delta)) = rec(&record, "payload").get("delta").cloned() else { continue };
        for op in delta {
            let Value::Object(op) = op else { continue };
            let entry = op.get("entry").and_then(|e| e.as_object());
            match (op.get("op").and_then(|o| o.as_str()), entry) {
                (Some("append_entry"), Some(entry)) => entries.push(entry.clone()),
                (Some("replace_entry"), Some(entry)) => {
                    let id = s(&op, "id").or_else(|| s(entry, "id"));
                    let index = id.as_deref().and_then(|id| entries.iter().position(|e| entry_id(e) == Some(id)));
                    match index {
                        Some(i) => entries[i] = entry.clone(),
                        None => entries.push(entry.clone()),
                    }
                }
                (Some("remove_entry"), _) => {
                    if let Some(id) = s(&op, "id") {
                        entries.retain(|e| entry_id(e) != Some(id.as_str()));
                    }
                }
                _ => {}
            }
        }
    }
    entries
}

/// Text parts of a message; injected skill bodies are not what the user typed and are dropped.
fn message_text(entry: &Rec) -> String {
    let mut parts: Vec<&str> = vec![];
    if let Some(Value::Array(content)) = entry.get("content") {
        for part in content {
            if part.get("type").and_then(|t| t.as_str()) != Some("text") {
                continue;
            }
            let Some(text) = part.get("text").and_then(|t| t.as_str()) else { continue };
            if js::trim_start(text).starts_with("<skill_content") {
                continue;
            }
            parts.push(text);
        }
    }
    js::trim(&parts.join("\n")).to_string()
}

fn record_effect(col: &mut Collector, entry: &Rec, cfg: &Config) {
    let detail = rec(entry, "detail");
    let Some(tool) = s(&detail, "toolName") else { return };
    if tool.starts_with("self.") || tool == "vibe.todo" {
        return;
    }
    let input = rec(&detail, "input");
    let state = rec(entry, "state");
    let output = rec(&rec(&state, "output"), "structured_content");
    let failed = rec(&state, "display").get("success") == Some(&Value::Bool(false));

    match tool.as_str() {
        "file_system.bash" | "process.start" => {
            let command = s(&input, "command").unwrap_or_default();
            let returncode = n(&output, "returncode");
            let non_zero = returncode.is_some_and(|c| c != 0.0);
            let errored = failed || non_zero;
            let text = s(&output, "stdout").or_else(|| s(&output, "stderr")).unwrap_or_default();
            let tail = util::stdout_tail(&text, cfg.shell.stdout_lines);
            let data = SampleData::Shell {
                command: command.clone(),
                exit_code: returncode.filter(|_| non_zero),
                stdout_tail: Some(tail).filter(|t| !t.is_empty()),
                errored,
                error_message: None,
            };
            col.add(&tool, shell_summary(&command, None), AddOpts { data: Some(data), is_error: errored, ..Default::default() });
        }
        "file_system.read_file" => {
            let fp = s(&input, "path").unwrap_or_default();
            let data = SampleData::Read { file_path: fp.clone(), line_start: None, line_end: None };
            col.add(&tool, file_summary("read", &fp, None, false), AddOpts { data: Some(data), file_path: Some(fp), is_write: false, is_error: failed });
        }
        "file_system.write_file" => {
            let fp = s(&input, "path").unwrap_or_default();
            let is_new = output.get("file_existed") == Some(&Value::Bool(false));
            let diff = s(&input, "content").map(|c| util::format_new_file_diff(&c, &fp, 200)).filter(|d| !d.is_empty());
            let stats = diff.as_deref().map(util::count_diff_stats);
            let data = SampleData::Write {
                file_path: fp.clone(),
                is_new_file: is_new.then_some(true),
                diff: diff.clone(),
                diff_stats: stats,
                error_message: None,
            };
            col.add(&tool, file_summary("write", &fp, stats, is_new), AddOpts { data: Some(data), file_path: Some(fp), is_write: true, is_error: failed });
        }
        "file_system.edit" => {
            let fp = s(&input, "file_path").unwrap_or_default();
            let diff = util::format_edit_diff(&s(&input, "old_string").unwrap_or_default(), &s(&input, "new_string").unwrap_or_default(), &fp, 200);
            let stats = util::count_diff_stats(&diff);
            let data = SampleData::Edit { file_path: fp.clone(), diff: Some(diff), diff_stats: Some(stats), error_message: None };
            col.add(&tool, file_summary("edit", &fp, Some(stats), false), AddOpts { data: Some(data), file_path: Some(fp), is_write: true, is_error: failed });
        }
        _ => {
            let params = truncate(&js::stringify(&Value::Object(input)), cfg.mcp.param_chars);
            let data = SampleData::Mcp { tool_name: tool.clone(), params: Some(params.clone()).filter(|p| !p.is_empty()), result: None };
            col.add(&tool, mcp_summary(&tool, &params, None), AddOpts { data: Some(data), is_error: failed, ..Default::default() });
        }
    }
}

pub fn extract(session: &Session, cfg: &Config) -> Result<Context, String> {
    let dir = &session.original_path;
    let entries = load_entries(dir);

    let mut messages: Vec<Message> = vec![];
    let mut col = Collector::new(cfg);
    let mut reasoning: Vec<String> = vec![];
    let mut todos: Vec<Value> = vec![];

    for entry in &entries {
        let ty = entry.get("type").and_then(|t| t.as_str());
        let role = match entry.get("role").and_then(|r| r.as_str()) {
            Some("user") => Some(Role::User),
            Some("assistant") => Some(Role::Assistant),
            _ => None,
        };
        match (ty, role) {
            (Some("message"), Some(role)) => {
                let content = message_text(entry);
                if !content.is_empty() {
                    let mut m = Message::new(role, content);
                    m.timestamp = date_from_ms(entry, "createdAt");
                    messages.push(m);
                }
            }
            (Some("effect"), _) => {
                let detail = rec(entry, "detail");
                if detail.get("toolName").and_then(|t| t.as_str()) == Some("vibe.todo") {
                    if let Some(Value::Array(latest)) = rec(&detail, "input").get("todos") {
                        todos = latest.clone();
                    }
                }
                record_effect(&mut col, entry, cfg);
            }
            (Some("reasoning"), _) if reasoning.len() < cfg.thinking.max_highlights => {
                let text = s(entry, "text").unwrap_or_default();
                let text = js::trim(&text);
                if !text.is_empty() {
                    reasoning.push(truncate(text, 200));
                }
            }
            _ => {}
        }
    }

    let pending: Vec<String> = todos
        .iter()
        .filter_map(|t| t.as_object())
        .filter(|t| matches!(t.get("status").and_then(|x| x.as_str()), Some("pending" | "in_progress")))
        .filter_map(|t| s(t, "content"))
        .take(cfg.pending_tasks.max_tasks)
        .collect();

    let usage = rec(&listed_session(dir), "tokenUsage");
    let (input, output, cached) = (n(&usage, "inputTokens"), n(&usage, "outputTokens"), n(&usage, "cachedInputTokens"));
    let notes = Notes {
        model: session.model.clone().filter(|m| !m.is_empty()),
        reasoning,
        token_usage: (input.is_some() || output.is_some()).then(|| (input.unwrap_or(0.0), output.unwrap_or(0.0))),
        cache_tokens: cached.filter(|c| *c > 0.0).map(|c| (0.0, c)),
        ..Default::default()
    };

    let recent = util::trim_messages(&messages, cfg.recent_messages);
    let files = col.files_modified();
    let tools = col.summaries();
    let md = markdown::generate(session, &recent, &files, &pending, &tools, Some(&notes), cfg, &[])?;
    Ok(Context {
        session: session.clone(),
        recent_messages: recent,
        files_modified: files,
        pending_tasks: pending,
        tool_summaries: tools,
        notes: Some(notes),
        timeline: vec![],
        markdown: md,
    })
}
