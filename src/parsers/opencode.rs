//! OpenCode (src/parsers/opencode.ts): SQLite `opencode.db` (plus channel DBs) with a JSON-tree fallback.

use crate::config::Config;
use crate::js;
use crate::markdown;
use crate::sqlite;
use crate::summarizer::{self, truncate, AddOpts, Collector};
use crate::types::*;
use crate::util;
use serde_json::{Map, Value};

const ORDER: &[&str] =
    &["id", "source", "cwd", "repo", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "summary", "model"];

fn base_dir() -> String {
    match util::env_nonempty("XDG_DATA_HOME") {
        Some(x) => util::join(&x, &["opencode"]),
        None => util::join(&util::home_str(), &[".local", "share", "opencode"]),
    }
}

fn storage_dir() -> String {
    util::join(&base_dir(), &["storage"])
}

fn db_paths() -> Vec<String> {
    if let Some(p) = util::env_nonempty("OPENCODE_DB") {
        return vec![p];
    }
    let base = base_dir();
    let mut out = vec![];
    let def = util::join(&base, &["opencode.db"]);
    if util::exists(&def) {
        out.push(def);
    }
    if let Some(entries) = util::read_dir_sorted(&base) {
        let mut chans: Vec<(String, f64)> = entries
            .into_iter()
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                if !crate::re!(r"^opencode-[^.]+\.db\z").is_match(&n) {
                    return None;
                }
                let p = util::join(&base, &[&n]);
                let m = std::fs::metadata(&p).ok()?.modified().ok().map(js::Date::ms_f64).unwrap_or(0.0);
                Some((p, m))
            })
            .collect();
        chans.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.0.cmp(&b.0)));
        for (p, _) in chans {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

fn has_sqlite_db() -> bool {
    db_paths().iter().any(|p| util::exists(p))
}

fn normalize_ws(s: &str) -> String {
    js::trim(&js::collapse_ws(s)).to_string()
}

fn preview_unknown(v: Option<&Value>, max: usize) -> String {
    match v {
        Some(Value::String(s)) => truncate(&normalize_ws(s), max),
        Some(Value::Number(_)) | Some(Value::Bool(_)) => js_string(v.unwrap()),
        None | Some(Value::Null) => String::new(),
        Some(other) => truncate(&normalize_ws(&js::stringify(other)), max),
    }
}

fn generic_preview(part: &Value, keys: &[&str]) -> String {
    for k in keys {
        let p = preview_unknown(part.get(*k), 160);
        if !p.is_empty() {
            return p;
        }
    }
    if let Some(state) = part.get("state").filter(|s| s.is_object()) {
        for k in ["output", "error", "title", "input"] {
            let p = preview_unknown(state.get(k), 160);
            if !p.is_empty() {
                return p;
            }
        }
    }
    String::new()
}

fn stringify_tool_value(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(_)) | Some(Value::Bool(_)) => Some(js_string(v.unwrap())),
        None | Some(Value::Null) => None,
        Some(other) => Some(js::stringify(other)),
    }
}

fn first_string(rec: Option<&Value>, keys: &[&str]) -> String {
    let Some(r) = rec else { return String::new() };
    for k in keys {
        match r.get(*k) {
            Some(Value::String(s)) if !s.is_empty() => return s.clone(),
            Some(v @ (Value::Number(_) | Value::Bool(_))) => return js_string(v),
            _ => {}
        }
    }
    String::new()
}

/// JS `Number(string)` for the formats metadata uses.
fn js_number(s: &str) -> f64 {
    let t = js::trim(s);
    if t.is_empty() {
        return 0.0;
    }
    let lower = t.to_ascii_lowercase();
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            return i64::from_str_radix(rest, radix).map(|v| v as f64).unwrap_or(f64::NAN);
        }
    }
    match t {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    if t.chars().any(|c| !(c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))) {
        return f64::NAN;
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

fn first_number(rec: Option<&Value>, keys: &[&str]) -> Option<f64> {
    let r = rec?;
    for k in keys {
        match r.get(*k) {
            Some(Value::Number(n)) => return n.as_f64(),
            Some(Value::String(s)) if !js::trim(s).is_empty() => {
                let p = js_number(s);
                if p.is_finite() {
                    return Some(p);
                }
            }
            _ => {}
        }
    }
    None
}

struct Rendered {
    content: Option<String>,
    tool_call: Option<ToolCall>,
    tool_metadata: Option<Value>,
}

fn render_part(part: &Value) -> Rendered {
    let none = Rendered { content: None, tool_call: None, tool_metadata: None };
    match part.get("type").and_then(|t| t.as_str()) {
        Some("text") => Rendered { content: part.get("text").and_then(|t| t.as_str()).map(String::from), ..none },
        Some("reasoning") => {
            let p = generic_preview(part, &["text", "summary", "content"]);
            if p.is_empty() { none } else { Rendered { content: Some(format!("[reasoning] {p}")), ..none } }
        }
        Some("tool") => {
            let tool_name = part.get("tool").and_then(|t| t.as_str()).unwrap_or("tool").to_string();
            let empty = Value::Object(Map::new());
            let state = part.get("state").filter(|s| s.is_object()).unwrap_or(&empty);
            let metadata = state.get("metadata").filter(|m| m.is_object()).cloned().unwrap_or(Value::Object(Map::new()));
            let status = state.get("status").and_then(|s| s.as_str()).map(String::from);
            let output = stringify_tool_value(state.get("output"));
            let error = stringify_tool_value(state.get("error"));
            let full = match &output {
                Some(o) if !o.is_empty() => Some(o.clone()),
                _ => error,
            };
            let result_preview = full.as_ref().filter(|f| !f.is_empty()).map(|f| preview_unknown(Some(&Value::String(f.clone())), 160)).unwrap_or_default();
            let arg_preview = preview_unknown(state.get("input"), 120);
            let exit = first_number(Some(&metadata), &["exit", "exitCode"]);
            let meta_err = exit.is_some_and(|e| e != 0.0);
            let status_label = status.as_ref().map(|s| format!(" {s}")).unwrap_or_default();
            let mut bits = vec![format!("[tool:{tool_name}{status_label}]")];
            for b in [&arg_preview, &result_preview] {
                if !b.is_empty() {
                    bits.push(b.clone());
                }
            }
            let content = js::trim(&bits.join(" ")).to_string();
            let success = if status.as_deref() == Some("error") || meta_err {
                Some(false)
            } else if status.as_deref() == Some("completed") {
                Some(true)
            } else {
                None
            };
            let args = match state.get("input") {
                Some(v @ Value::Object(_)) => Some(v.clone()),
                None => None,
                Some(v) => Some(serde_json::json!({ "value": v })),
            };
            let tc = ToolCall {
                name: tool_name,
                id: part.get("callID").and_then(|v| v.as_str()).map(String::from),
                arguments: args,
                result: full.filter(|f| !f.is_empty()),
                success,
            };
            let md = metadata.as_object().filter(|m| !m.is_empty()).map(|_| metadata.clone());
            Rendered { content: Some(content), tool_call: Some(tc), tool_metadata: md }
        }
        Some(t @ ("patch" | "compaction" | "snapshot" | "agent" | "retry" | "subtask")) => {
            let p = generic_preview(part, &["text", "title", "summary", "message", "content", "patch", "diff"]);
            if p.is_empty() { none } else { Rendered { content: Some(format!("[{t}] {p}")), ..none } }
        }
        _ => none,
    }
}

fn extract_patch_files(patch: &str) -> Vec<String> {
    let mut files: Vec<String> = vec![];
    let mut add = |f: &str| {
        if !f.is_empty() && !files.iter().any(|x| x == f) {
            files.push(f.to_string());
        }
    };
    for c in crate::re!(r"(?mR)^\*\*\* (?:Add|Update|Delete) File: ([^\n\r\x{2028}\x{2029}]+)$").captures_iter(patch) {
        add(js::trim(&c[1]));
    }
    for c in crate::re!(r"(?mR)^(?:---|\+\+\+) [ab]/([^\n\r\x{2028}\x{2029}]+)$").captures_iter(patch) {
        let f = js::trim(&c[1]);
        if f != "/dev/null" {
            add(f);
        }
    }
    files
}

fn track_patch_files(patch: &str, c: &mut Collector) -> Vec<String> {
    let files = extract_patch_files(patch);
    for f in &files {
        c.track_file(f);
    }
    files
}

fn track_shell_file_writes(cmd: &str, c: &mut Collector) {
    if let Some(m) = crate::re!(r#"(?:^|[\s\x{FEFF}])(?:>|>>)[\s\x{FEFF}]*['"]?([^\s\x{FEFF};|&'"]+)"#).captures(cmd) {
        c.track_file(&m[1]);
        return;
    }
    if let Some(m) = crate::re!(r#"(?:^|[\s\x{FEFF}])tee[\s\x{FEFF}]+(?:-[a-zA-Z]+[\s\x{FEFF}]+)*['"]?([^\s\x{FEFF};|&'"]+)"#).captures(cmd) {
        c.track_file(&m[1]);
        return;
    }
    if let Some(m) = crate::re!(r#"\A(?:mv|cp)[\s\x{FEFF}]+[^\n\r\x{2028}\x{2029}]+[\s\x{FEFF}]+['"]?([^\s\x{FEFF};|&'"]+)\z"#).captures(cmd) {
        c.track_file(&m[1]);
    }
}

fn summarize_tool_part(part: &Value, c: &mut Collector) {
    let ty = part.get("type").and_then(|t| t.as_str());
    if ty == Some("patch") {
        if let Some(Value::Array(files)) = part.get("files") {
            for f in files.iter().filter_map(|f| f.as_str()) {
                c.track_file(f);
            }
        }
        let mut patch = first_string(Some(part), &["patch", "diff", "text"]);
        if patch.is_empty() {
            let empty = Value::Object(Map::new());
            patch = first_string(Some(part.get("state").filter(|s| s.is_object()).unwrap_or(&empty)), &["patch", "diff", "output"]);
        }
        if !patch.is_empty() {
            track_patch_files(&patch, c);
        }
        return;
    }
    if ty != Some("tool") {
        return;
    }
    let Some(tool) = part.get("tool").and_then(|t| t.as_str()) else { return };
    let empty = Value::Object(Map::new());
    let state = part.get("state").filter(|s| s.is_object()).unwrap_or(&empty);
    let input = state.get("input").filter(|s| s.is_object()).unwrap_or(&empty);
    let metadata = state.get("metadata").filter(|s| s.is_object()).unwrap_or(&empty);
    let status = state.get("status").and_then(|s| s.as_str());
    let output = stringify_tool_value(state.get("output")).or_else(|| stringify_tool_value(state.get("error")));
    let preview = output.as_ref().filter(|o| !o.is_empty()).map(|o| truncate(&normalize_ws(o), 100));
    match tool {
        "bash" => {
            let cmd = first_string(Some(input), &["command", "cmd"]);
            if cmd.is_empty() {
                return;
            }
            let exit = first_number(Some(metadata), &["exit", "exitCode"]).or_else(|| summarizer::extract_exit_code(output.as_deref()));
            let errored = status == Some("error") || exit.is_some_and(|e| e != 0.0);
            let tail = output.as_ref().filter(|o| !o.is_empty()).map(|o| util::stdout_tail(o, 5));
            let base = summarizer::shell_summary(&cmd, output.as_deref());
            let summary = if errored { format!("{base} (error)") } else { base };
            let data = SampleData::Shell {
                command: cmd.clone(),
                exit_code: exit,
                stdout_tail: if errored { None } else { tail.filter(|t| !t.is_empty()) },
                errored,
                error_message: if errored { preview.clone() } else { None },
            };
            c.add("bash", summary, AddOpts { data: Some(data), is_error: errored, ..Default::default() });
            track_shell_file_writes(&cmd, c);
        }
        "glob" => {
            let pattern = first_string(Some(input), &["pattern", "path", "query"]);
            let rc = first_number(Some(metadata), &["count", "resultCount"]);
            let summary = match rc {
                Some(n) => format!("glob \"{pattern}\" - {} matches", js::num(n)),
                None => summarizer::glob_summary(&pattern),
            };
            c.add("glob", summary, AddOpts { data: Some(SampleData::Glob { pattern, result_count: rc }), ..Default::default() });
        }
        "grep" => {
            let pattern = first_string(Some(input), &["pattern", "query", "regex"]);
            let target = first_string(Some(input), &["path", "include", "filePath"]);
            let mc = first_number(Some(metadata), &["count", "matchCount"]);
            c.add(
                "grep",
                summarizer::grep_summary(&pattern, Some(&target)),
                AddOpts { data: Some(SampleData::Grep { pattern, target_path: Some(target).filter(|t| !t.is_empty()), match_count: mc }), ..Default::default() },
            );
        }
        "read" => {
            let fp = first_string(Some(input), &["filePath", "path"]);
            if fp.is_empty() {
                return;
            }
            let base = summarizer::file_summary("read", &fp, None, false);
            let summary = match status {
                Some(s) => format!("{base} ({s})"),
                None => base,
            };
            c.add("read", summary, AddOpts { data: Some(SampleData::Read { file_path: fp, line_start: None, line_end: None }), ..Default::default() });
        }
        "write" => {
            let fp = first_string(Some(input), &["filePath", "path"]);
            if fp.is_empty() {
                return;
            }
            c.add(
                "write",
                summarizer::file_summary("write", &fp, None, false),
                AddOpts { data: Some(SampleData::Write { file_path: fp.clone(), is_new_file: None, diff: None, diff_stats: None, error_message: None }), file_path: Some(fp), is_write: true, ..Default::default() },
            );
        }
        "edit" | "apply_patch" => {
            let mut patch = first_string(Some(input), &["patchText", "patch", "diff"]);
            if patch.is_empty() {
                patch = first_string(Some(part), &["patch", "diff", "text"]);
            }
            let files = if patch.is_empty() { vec![] } else { track_patch_files(&patch, c) };
            let mut fp = first_string(Some(input), &["filePath", "path"]);
            if fp.is_empty() {
                fp = files.first().cloned().unwrap_or_else(|| "(multiple)".into());
            }
            let stats = (!patch.is_empty()).then(|| util::count_diff_stats(&patch));
            let summary = if !patch.is_empty() {
                let joined = files.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
                format!("patch: {}", truncate(if joined.is_empty() { &fp } else { &joined }, 70))
            } else {
                summarizer::file_summary("edit", &fp, None, false)
            };
            let multiple = fp == "(multiple)";
            c.add(
                tool,
                summary,
                AddOpts {
                    data: Some(SampleData::Edit {
                        file_path: fp.clone(),
                        diff: (!patch.is_empty()).then(|| js::head(&patch, 2000)),
                        diff_stats: stats,
                        error_message: None,
                    }),
                    file_path: (!multiple).then(|| fp.clone()),
                    is_write: !multiple,
                    ..Default::default()
                },
            );
        }
        "web_search" => {
            let q = first_string(Some(input), &["query", "search"]);
            c.add("web_search", summarizer::search_summary(&q), AddOpts { data: Some(SampleData::Search { query: q, result_count: None, result_preview: preview }), ..Default::default() });
        }
        "web_fetch" => {
            let u = first_string(Some(input), &["url"]);
            c.add("web_fetch", summarizer::fetch_summary(&u), AddOpts { data: Some(SampleData::Fetch { url: u, result_preview: preview }), ..Default::default() });
        }
        _ => {
            let params = stringify_tool_value(Some(input)).map(|p| truncate(&p, 100));
            c.add(
                tool,
                summarizer::mcp_summary(tool, params.as_deref().unwrap_or(""), preview.as_deref()),
                AddOpts {
                    data: Some(SampleData::Mcp { tool_name: tool.to_string(), params: params.filter(|p| !p.is_empty()), result: preview }),
                    is_error: status == Some("error"),
                    ..Default::default()
                },
            );
        }
    }
}

// ── SQLite schema validators ───────────────────────────────────────────────

fn tokens_valid(t: Option<&Value>) -> bool {
    match t {
        None => true,
        Some(Value::Object(o)) => {
            ["total", "input", "output", "reasoning"].iter().all(|k| matches!(o.get(*k), None | Some(Value::Number(_))))
                && match o.get("cache") {
                    None => true,
                    Some(Value::Object(c)) => ["read", "write"].iter().all(|k| matches!(c.get(*k), None | Some(Value::Number(_)))),
                    _ => false,
                }
        }
        _ => false,
    }
}

fn msg_data_valid(d: &Value) -> bool {
    d.is_object()
        && d.get("role").is_some_and(|r| r.is_string())
        && matches!(d.get("modelID"), None | Some(Value::String(_)))
        && matches!(d.get("providerID"), None | Some(Value::String(_)))
        && matches!(d.get("cost"), None | Some(Value::Number(_)))
        && tokens_valid(d.get("tokens"))
}

fn part_data_valid(d: &Value) -> bool {
    d.is_object() && d.get("type").is_some_and(|t| t.is_string()) && matches!(d.get("text"), None | Some(Value::String(_)))
}

fn parse_json_str(v: Option<&Value>) -> Result<Value, ()> {
    match v {
        Some(Value::String(s)) => serde_json::from_str(s).map_err(|_| ()),
        Some(Value::Null) | None => Err(()),
        Some(other) => serde_json::from_str(&js_string(other)).map_err(|_| ()),
    }
}

// ── Discovery ──────────────────────────────────────────────────────────────

fn sessions_from_sqlite() -> Vec<Session> {
    let mut order: Vec<String> = vec![];
    let mut by_id: std::collections::HashMap<String, Session> = Default::default();
    for dbp in db_paths() {
        let Some(db) = sqlite::open_ro(&dbp) else { continue };
        let _ = (|| -> Result<(), String> {
            let rows = sqlite::all(&db, "SELECT id, project_id, slug, directory, title, version, summary_additions, summary_deletions, summary_files, time_created, time_updated FROM session ORDER BY time_updated DESC", &[])?;
            let projects = sqlite::all(&db, "SELECT id, worktree FROM project", &[])?;
            let pmap: std::collections::HashMap<String, Value> = projects
                .into_iter()
                .filter_map(|p| Some((js_string(p.get("id")?), p.get("worktree").cloned().unwrap_or(Value::Null))))
                .collect();
            for row in rows {
                let id = row.get("id").map(js_string).unwrap_or_default();
                let mut cwd = row.get("directory").filter(|v| js::truthy(Some(v))).map(js_string).unwrap_or_default();
                if cwd.is_empty() {
                    cwd = row.get("project_id").and_then(|p| pmap.get(&js_string(p))).filter(|v| js::truthy(Some(v))).map(js_string).unwrap_or_default();
                }
                let cnt = sqlite::get(&db, "SELECT COUNT(*) as cnt FROM message WHERE session_id = ?", &[&id])?
                    .and_then(|r| r.get("cnt").and_then(|v| v.as_f64()))
                    .unwrap_or(0.0);
                let mut summary = row.get("title").filter(|v| js::truthy(Some(v))).map(js_string).unwrap_or_default();
                if summary.is_empty() || summary.starts_with("New session") {
                    let first = sqlite::get(&db, "SELECT m.id, p.data FROM message m JOIN part p ON p.message_id = m.id WHERE m.session_id = ? AND m.data LIKE '%\"role\":\"user\"%' AND p.data LIKE '%\"type\":\"text\"%' ORDER BY m.time_created ASC LIMIT 1", &[&id])?;
                    if let Some(f) = first {
                        if let Ok(pd) = parse_json_str(f.get("data")) {
                            if let Some(t) = pd.get("text").filter(|t| js::truthy(Some(t))) {
                                if let Some(s) = t.as_str() {
                                    summary = js::head(js::trim(&js::collapse_ws(&s.replace('\n', " "))), 50);
                                }
                            }
                        }
                    }
                }
                let summary60 = js::head(&summary, 60);
                let mut s = Session::new("opencode");
                s.order = ORDER;
                s.id = id.clone();
                s.repo = Some(util::repo_from_cwd(&cwd));
                s.cwd = cwd;
                s.lines = cnt;
                s.bytes = 0.0;
                s.created_at = js::date_from_value(row.get("time_created"));
                s.updated_at = js::date_from_value(row.get("time_updated"));
                s.original_path = dbp.clone();
                s.summary = if !summary60.is_empty() {
                    Some(summary60)
                } else {
                    row.get("slug").filter(|v| js::truthy(Some(v))).map(js_string)
                };
                match by_id.get(&id) {
                    None => {
                        order.push(id.clone());
                        by_id.insert(id, s);
                    }
                    Some(e) if e.updated_at.0 < s.updated_at.0 => {
                        by_id.insert(id, s);
                    }
                    _ => {}
                }
            }
            Ok(())
        })();
    }
    let mut out: Vec<Session> = order.into_iter().filter_map(|id| by_id.remove(&id)).collect();
    util::sort_by_updated_desc(&mut out);
    out
}

fn json_obj_valid(v: &Value, req_str: &[&str]) -> bool {
    v.is_object() && req_str.iter().all(|k| v.get(*k).is_some_and(|x| x.is_string()))
}

fn session_json_valid(v: &Value) -> bool {
    json_obj_valid(v, &["id", "projectID", "directory"])
        && ["slug", "version", "title"].iter().all(|k| matches!(v.get(*k), None | Some(Value::String(_))))
        && v.get("time").is_some_and(|t| t.get("created").is_some_and(|c| c.is_number()) && t.get("updated").is_some_and(|c| c.is_number()))
        && match v.get("summary") {
            None => true,
            Some(Value::Object(s)) => ["additions", "deletions", "files"].iter().all(|k| matches!(s.get(*k), None | Some(Value::Number(_)))),
            _ => false,
        }
}

fn message_json_valid(v: &Value) -> bool {
    json_obj_valid(v, &["id", "sessionID"])
        && matches!(v.get("role").and_then(|r| r.as_str()), Some("user" | "assistant"))
        && v.get("time").is_some_and(|t| t.get("created").is_some_and(|c| c.is_number()) && matches!(t.get("completed"), None | Some(Value::Number(_))))
}

fn part_json_valid(v: &Value) -> bool {
    json_obj_valid(v, &["id", "sessionID", "messageID", "type"]) && matches!(v.get("text"), None | Some(Value::String(_)))
}

fn sorted_files(dir: &str, prefix: &str) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut v: Vec<String> = rd
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with(prefix) && n.ends_with(".json"))
        .collect();
    v.sort_by(|a, b| js::units(a).cmp(&js::units(b)));
    v
}

fn first_user_message_json(session_id: &str) -> String {
    let st = storage_dir();
    let mdir = util::join(&st, &["message", session_id]);
    for f in sorted_files(&mdir, "msg_") {
        let Some(m) = util::read_json(&util::join(&mdir, &[&f])) else { return String::new() };
        if !message_json_valid(&m) {
            continue;
        }
        if m["role"] == "user" {
            let pdir = util::join(&st, &["part", m["id"].as_str().unwrap()]);
            for pf in sorted_files(&pdir, "prt_") {
                let Some(p) = util::read_json(&util::join(&pdir, &[&pf])) else { return String::new() };
                if !part_json_valid(&p) {
                    continue;
                }
                if p["type"] == "text" && js::truthy(p.get("text")) {
                    return p["text"].as_str().unwrap().to_string();
                }
            }
        }
    }
    String::new()
}

fn sessions_from_json() -> Vec<Session> {
    let st = storage_dir();
    let mut files = vec![];
    for pd in util::list_subdirectories(&util::join(&st, &["session"])) {
        files.extend(util::find_files(&pd, false, usize::MAX, &|n, _| n.starts_with("ses_") && n.ends_with(".json")));
    }
    let mut out = vec![];
    for f in files {
        let Some(v) = util::read_json(&f).filter(session_json_valid) else { continue };
        let id = v["id"].as_str().unwrap().to_string();
        if id.is_empty() {
            continue;
        }
        let project = util::read_json(&util::join(&st, &["project", &format!("{}.json", v["projectID"].as_str().unwrap())]))
            .filter(|p| json_obj_valid(p, &["id", "worktree"]));
        let mut cwd = v["directory"].as_str().unwrap().to_string();
        if cwd.is_empty() {
            cwd = project.as_ref().and_then(|p| p["worktree"].as_str()).unwrap_or("").to_string();
        }
        let first = first_user_message_json(&id);
        let title = v.get("title").and_then(|t| t.as_str()).unwrap_or("");
        let summary = if !title.is_empty() { title.to_string() } else { js::head(js::trim(&js::collapse_ws(&first.replace('\n', " "))), 50) };
        let Ok(md) = std::fs::metadata(&f) else { continue };
        let lines = sorted_files(&util::join(&st, &["message", &id]), "msg_").len() as f64;
        let mut s = Session::new("opencode");
        s.order = &["id", "source", "cwd", "repo", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "summary"];
        s.id = id;
        s.repo = Some(util::repo_from_cwd(&cwd));
        s.cwd = cwd;
        s.lines = lines;
        s.bytes = md.len() as f64;
        s.created_at = js::date_from_value(v["time"].get("created"));
        s.updated_at = js::date_from_value(v["time"].get("updated"));
        s.original_path = f.clone();
        s.summary = if !summary.is_empty() { Some(summary) } else { v.get("slug").and_then(|x| x.as_str()).filter(|x| !x.is_empty()).map(String::from) };
        out.push(s);
    }
    util::sort_by_updated_desc(&mut out);
    out
}

pub fn parse(_opts: &ParseOptions) -> Vec<Session> {
    if has_sqlite_db() {
        let s = sessions_from_sqlite();
        if !s.is_empty() {
            return s;
        }
    }
    sessions_from_json()
}

// ── Extraction ─────────────────────────────────────────────────────────────

struct Msg {
    m: Message,
    tool_meta: Vec<Option<Value>>,
}

fn messages_from_sqlite(session_id: &str) -> Vec<Msg> {
    for dbp in db_paths() {
        let Some(db) = sqlite::open_ro(&dbp) else { continue };
        let r = (|| -> Result<Option<Vec<Msg>>, String> {
            let rows = sqlite::all(&db, "SELECT id, session_id, time_created, data FROM message WHERE session_id = ? ORDER BY time_created ASC", &[&session_id])?;
            if rows.is_empty() {
                return Ok(None);
            }
            let mut out = vec![];
            for row in rows {
                // TS parses the message blob outside any inner try: one malformed row abandons this DB.
                let data = parse_json_str(row.get("data")).map_err(|_| "bad json".to_string())?;
                if !msg_data_valid(&data) {
                    continue;
                }
                let role = if data["role"] == "user" { Role::User } else { Role::Assistant };
                let mid = row.get("id").map(js_string).unwrap_or_default();
                let parts = sqlite::all(&db, "SELECT data FROM part WHERE message_id = ? ORDER BY time_created ASC, id ASC", &[&mid])?;
                let (mut content, mut calls, mut metas) = (vec![], vec![], vec![]);
                for p in parts {
                    let Ok(pd) = parse_json_str(p.get("data")) else { continue };
                    if !part_data_valid(&pd) {
                        continue;
                    }
                    let r = render_part(&pd);
                    if let Some(c) = r.content.filter(|c| !c.is_empty()) {
                        content.push(c);
                    }
                    if let Some(tc) = r.tool_call {
                        calls.push(tc);
                        metas.push(r.tool_metadata);
                    }
                }
                let text = js::trim(&content.join("\n")).to_string();
                if !text.is_empty() {
                    let mut m = Message::new(role, text);
                    m.timestamp = Some(js::date_from_value(row.get("time_created")));
                    m.tool_calls = calls;
                    out.push(Msg { m, tool_meta: metas });
                }
            }
            Ok(Some(out))
        })();
        if let Ok(Some(v)) = r {
            return v;
        }
    }
    vec![]
}

fn messages_from_json(session_id: &str) -> Vec<Msg> {
    let st = storage_dir();
    let mdir = util::join(&st, &["message", session_id]);
    let mut out = vec![];
    for f in sorted_files(&mdir, "msg_") {
        let Some(m) = util::read_json(&util::join(&mdir, &[&f])) else { return out };
        if !message_json_valid(&m) {
            continue;
        }
        let pdir = util::join(&st, &["part", m["id"].as_str().unwrap()]);
        let (mut content, mut calls, mut metas) = (vec![], vec![], vec![]);
        for pf in sorted_files(&pdir, "prt_") {
            let Some(p) = util::read_json(&util::join(&pdir, &[&pf])) else { return out };
            if !part_json_valid(&p) {
                continue;
            }
            let r = render_part(&p);
            if let Some(c) = r.content.filter(|c| !c.is_empty()) {
                content.push(c);
            }
            if let Some(tc) = r.tool_call {
                calls.push(tc);
                metas.push(r.tool_metadata);
            }
        }
        let text = js::trim(&content.join("\n")).to_string();
        if !text.is_empty() {
            let mut msg = Message::new(if m["role"] == "user" { Role::User } else { Role::Assistant }, text);
            msg.timestamp = Some(js::date_from_value(m["time"].get("created")));
            msg.tool_calls = calls;
            out.push(Msg { m: msg, tool_meta: metas });
        }
    }
    out
}

fn edit_summary(c: &mut Collector, added: f64, removed: f64, files: f64) {
    c.add(
        "Edit",
        format!("{} file(s) changed (+{} -{})", js::num(files), js::num(added), js::num(removed)),
        AddOpts {
            data: Some(SampleData::Edit { file_path: format!("({} files)", js::num(files)), diff: None, diff_stats: Some((added, removed)), error_message: None }),
            ..Default::default()
        },
    );
}

fn tool_data_from_sqlite(session_id: &str, cfg: &Config) -> (Vec<ToolSummary>, Vec<String>) {
    for dbp in db_paths() {
        let mut c = Collector::new(cfg);
        let Some(db) = sqlite::open_ro(&dbp) else { continue };
        let r = (|| -> Result<bool, String> {
            let row = sqlite::get(&db, "SELECT summary_additions, summary_deletions, summary_files FROM session WHERE id = ?", &[&session_id])?;
            let g = |k: &str| row.as_ref().and_then(|r| r.get(k)).and_then(|v| v.as_f64()).unwrap_or(0.0);
            let (a, r_, f) = (g("summary_additions"), g("summary_deletions"), g("summary_files"));
            if f > 0.0 || a > 0.0 || r_ > 0.0 {
                edit_summary(&mut c, a, r_, f);
            }
            let parts = sqlite::all(&db, "SELECT data FROM part WHERE session_id = ? ORDER BY time_created ASC, id ASC", &[&session_id])?;
            for p in &parts {
                let Ok(pd) = parse_json_str(p.get("data")) else { continue };
                if part_data_valid(&pd) {
                    summarize_tool_part(&pd, &mut c);
                }
            }
            Ok(row.is_some() || !parts.is_empty())
        })();
        if let Ok(true) = r {
            return (c.summaries(), c.files_modified());
        }
    }
    (vec![], vec![])
}

fn tool_data_from_json(session_id: &str, cfg: &Config) -> (Vec<ToolSummary>, Vec<String>) {
    let mut c = Collector::new(cfg);
    let st = storage_dir();
    for pd in util::list_subdirectories(&util::join(&st, &["session"])) {
        let f = util::join(&pd, &[&format!("{session_id}.json")]);
        if !util::exists(&f) {
            continue;
        }
        if let Some(v) = util::read_json(&f).filter(session_json_valid) {
            if let Some(s) = v.get("summary") {
                let g = |k: &str| s.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
                let (a, r, fl) = (g("additions"), g("deletions"), g("files"));
                if a != 0.0 || r != 0.0 || fl != 0.0 {
                    edit_summary(&mut c, a, r, fl);
                }
            }
        }
        break;
    }
    let mdir = util::join(&st, &["message", session_id]);
    for f in sorted_files(&mdir, "msg_") {
        let Some(m) = util::read_json(&util::join(&mdir, &[&f])) else { break };
        if !message_json_valid(&m) {
            continue;
        }
        let pdir = util::join(&st, &["part", m["id"].as_str().unwrap()]);
        for pf in sorted_files(&pdir, "prt_") {
            let Some(p) = util::read_json(&util::join(&pdir, &[&pf])) else { break };
            if part_json_valid(&p) {
                summarize_tool_part(&p, &mut c);
            }
        }
    }
    (c.summaries(), c.files_modified())
}

fn add_token_usage(n: &mut Notes, t: Option<&Value>) {
    let Some(t) = t.filter(|t| t.is_object()) else { return };
    let g = |k: &str| t.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0);
    let (i, o) = n.token_usage.unwrap_or((0.0, 0.0));
    n.token_usage = Some((i + g("input"), o + g("output")));
    let r = g("reasoning");
    if r > 0.0 {
        n.thinking_tokens = Some(n.thinking_tokens.unwrap_or(0.0) + r);
    }
    if let Some(c) = t.get("cache").filter(|c| c.is_object()) {
        let (cr, rd) = n.cache_tokens.unwrap_or((0.0, 0.0));
        let gc = |k: &str| c.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0);
        n.cache_tokens = Some((cr + gc("write"), rd + gc("read")));
    }
}

fn add_reasoning(part: &Value, out: &mut Vec<String>, max: usize) {
    if out.len() >= max || part.get("type").and_then(|t| t.as_str()) != Some("reasoning") {
        return;
    }
    let text = first_string(Some(part), &["text", "summary", "content"]);
    if js::len(&text) <= 20 {
        return;
    }
    let first = text.split(['.', '\n']).next().map(js::trim).unwrap_or("");
    if !first.is_empty() {
        out.push(truncate(first, 200));
    }
}

/// Returns (notes, has_any_key). `has_any_key` mirrors `Object.keys(notes).length > 0`.
fn notes_from_sqlite(session_id: &str) -> Option<Option<Notes>> {
    for dbp in db_paths() {
        let Some(db) = sqlite::open_ro(&dbp) else { continue };
        let r = (|| -> Result<Option<Option<Notes>>, String> {
            let rows = sqlite::all(&db, "SELECT id, time_created, data FROM message WHERE session_id = ? ORDER BY time_created ASC", &[&session_id])?;
            if rows.is_empty() {
                return Ok(None);
            }
            let mut n = Notes::default();
            let mut keys = false;
            for row in &rows {
                let Ok(d) = parse_json_str(row.get("data")) else { continue };
                if !msg_data_valid(&d) {
                    continue;
                }
                if d["role"] == "assistant" && js::truthy(d.get("modelID")) && n.model.is_none() {
                    n.model = Some(js_string(&d["modelID"]));
                    keys = true;
                }
                if d.get("tokens").is_some_and(|t| t.is_object()) {
                    keys = true;
                }
                add_token_usage(&mut n, d.get("tokens"));
            }
            let first = rows.first().and_then(|r| r.get("time_created")).and_then(|v| v.as_f64());
            let last = rows.last().and_then(|r| r.get("time_created")).and_then(|v| v.as_f64());
            if let (Some(f), Some(l)) = (first, last) {
                if l >= f {
                    n.active_time_ms = Some(l - f);
                    keys = true;
                }
            }
            let parts = sqlite::all(&db, "SELECT data FROM part WHERE session_id = ? AND data LIKE '%\"type\":\"reasoning\"%' ORDER BY time_created ASC, id ASC", &[&session_id])?;
            let mut reasoning = vec![];
            for p in parts {
                let Ok(pd) = parse_json_str(p.get("data")) else { continue };
                if part_data_valid(&pd) {
                    add_reasoning(&pd, &mut reasoning, 10);
                }
            }
            if !reasoning.is_empty() {
                n.reasoning = reasoning;
                keys = true;
            }
            if sqlite::get(&db, "SELECT project_id, slug, version FROM session WHERE id = ?", &[&session_id])?.is_some() {
                keys = true;
            }
            Ok(Some(if keys { Some(n) } else { None }))
        })();
        if let Ok(Some(v)) = r {
            return Some(v);
        }
    }
    None
}

fn notes_from_json(session_id: &str) -> Option<Notes> {
    let st = storage_dir();
    let mdir = util::join(&st, &["message", session_id]);
    if !util::exists(&mdir) {
        return None;
    }
    let mut n = Notes::default();
    let mut keys = false;
    let mut reasoning = vec![];
    let (mut first, mut last): (Option<f64>, Option<f64>) = (None, None);
    let mut aborted = false;
    'outer: for f in sorted_files(&mdir, "msg_") {
        let Some(m) = util::read_json(&util::join(&mdir, &[&f])) else {
            aborted = true;
            break;
        };
        if !message_json_valid(&m) {
            continue;
        }
        let created = m["time"]["created"].as_f64();
        if first.is_none() {
            first = created;
        }
        last = created;
        let model = first_string(Some(&m), &["modelID"]);
        if m["role"] == "assistant" && !model.is_empty() && n.model.is_none() {
            n.model = Some(model);
            keys = true;
        }
        if tokens_valid(m.get("tokens")) && m.get("tokens").is_some_and(|t| t.is_object()) {
            add_token_usage(&mut n, m.get("tokens"));
            keys = true;
        }
        let pdir = util::join(&st, &["part", m["id"].as_str().unwrap()]);
        for pf in sorted_files(&pdir, "prt_") {
            let Some(p) = util::read_json(&util::join(&pdir, &[&pf])) else {
                aborted = true;
                break 'outer;
            };
            if part_json_valid(&p) {
                add_reasoning(&p, &mut reasoning, 10);
            }
        }
    }
    if !aborted {
        if let (Some(f), Some(l)) = (first, last) {
            if l >= f {
                n.active_time_ms = Some(l - f);
                keys = true;
            }
        }
        for pd in util::list_subdirectories(&util::join(&st, &["session"])) {
            let sf = util::join(&pd, &[&format!("{session_id}.json")]);
            if !util::exists(&sf) {
                continue;
            }
            match util::read_json(&sf) {
                None => continue,
                Some(v) => {
                    if session_json_valid(&v) {
                        keys = true;
                    }
                    break;
                }
            }
        }
    }
    if !reasoning.is_empty() {
        n.reasoning = reasoning;
        keys = true;
    }
    keys.then_some(n)
}

fn pending_from_sqlite(session_id: &str) -> Vec<String> {
    for dbp in db_paths() {
        let Some(db) = sqlite::open_ro(&dbp) else { continue };
        match sqlite::all(&db, "SELECT content, status, priority FROM todo WHERE session_id = ? ORDER BY position ASC", &[&session_id]) {
            Ok(rows) => {
                return rows
                    .into_iter()
                    .filter(|r| r.get("status").and_then(|s| s.as_str()) != Some("completed"))
                    .map(|r| {
                        let s = |k: &str| r.get(k).map(js_string).unwrap_or_else(|| "undefined".into());
                        format!("[{}] {}", s("priority"), s("content"))
                    })
                    .collect();
            }
            Err(_) => continue,
        }
    }
    vec![]
}

fn build_timeline(msgs: &[Msg], window: usize) -> Vec<Event> {
    struct Cluster {
        message: Event,
        tools: Vec<Event>,
    }
    let mut clusters = vec![];
    let mut seq = 0;
    for m in msgs {
        let me = Event::message(&m.m, seq);
        seq += 1;
        let mut tools = vec![];
        for (i, tc) in m.m.tool_calls.iter().enumerate() {
            let mut e = Event::new(EventKind::ToolCall, seq);
            seq += 1;
            e.timestamp = m.m.timestamp;
            e.tool_name = Some(tc.name.clone());
            e.status = tc.success.map(|s| if s { "success".to_string() } else { "error".to_string() });
            e.arguments = tc.arguments.clone();
            e.result = tc.result.clone();
            e.metadata = m.tool_meta.get(i).cloned().flatten();
            tools.push(e);
        }
        clusters.push(Cluster { message: me, tools });
    }
    let total: usize = clusters.iter().map(|c| 1 + c.tools.len()).sum();
    if window > 0 && total > window {
        let n = clusters.len();
        if n > window {
            return clusters.into_iter().skip(n - window).map(|c| c.message).collect();
        }
        let mut budget = window - n;
        let mut allowed = vec![0usize; n];
        for i in (0..n).rev() {
            if budget == 0 {
                break;
            }
            let take = budget.min(clusters[i].tools.len());
            allowed[i] = take;
            budget -= take;
        }
        for (i, c) in clusters.iter_mut().enumerate() {
            let k = allowed[i];
            let len = c.tools.len();
            c.tools = if k > 0 { c.tools.split_off(len - k) } else { vec![] };
        }
    }
    let mut out = vec![];
    for c in clusters {
        out.push(c.message);
        out.extend(c.tools);
    }
    out
}

pub fn extract(session: &Session, cfg: &Config) -> Result<Context, String> {
    let id = &session.id;
    let sqlite_db = has_sqlite_db();
    let mut msgs = if sqlite_db { messages_from_sqlite(id) } else { vec![] };
    if msgs.is_empty() {
        msgs = messages_from_json(id);
    }
    let (mut tools, mut files) = if sqlite_db { tool_data_from_sqlite(id, cfg) } else { (vec![], vec![]) };
    if tools.is_empty() && files.is_empty() {
        (tools, files) = tool_data_from_json(id, cfg);
    }
    let pending = pending_from_sqlite(id);
    let notes = match notes_from_sqlite(id) {
        Some(Some(n)) => Some(n),
        _ => notes_from_json(id),
    };
    let roles: Vec<Role> = msgs.iter().map(|m| m.m.role).collect();
    let (start, end) = util::trim_range(&roles, cfg.recent_messages);
    let trimmed: Vec<Msg> = msgs.into_iter().skip(start).take(end - start).collect();
    let timeline = build_timeline(&trimmed, cfg.handoff.timeline_window);
    let recent: Vec<Message> = trimmed.into_iter().map(|m| m.m).collect();
    let md = markdown::generate(session, &recent, &files, &pending, &tools, notes.as_ref(), cfg, &timeline)?;
    Ok(Context { session: session.clone(), recent_messages: recent, files_modified: files, pending_tasks: pending, tool_summaries: tools, notes, timeline, markdown: md })
}

