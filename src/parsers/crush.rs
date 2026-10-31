//! Crush CLI (src/parsers/crush.ts): SQLite crush.db per project (.crush/) plus the global projects index.

use crate::config::Config;
use crate::js;
use crate::markdown;
use crate::sqlite;
use crate::summarizer::{self, truncate, AddOpts, Collector};
use crate::types::*;
use crate::util;
use rusqlite::Connection;
use serde_json::{Map, Value};
use std::collections::HashSet;

const ORDER: &[&str] =
    &["id", "source", "cwd", "repo", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "summary", "model"];

#[derive(Clone)]
struct Candidate {
    db: String,
    cwd: String,
}

fn expand_home(v: &str) -> String {
    if v == "~" {
        return util::home_str();
    }
    match v.strip_prefix("~/") {
        Some(r) => util::join(&util::home_str(), &[r]),
        None => v.to_string(),
    }
}

fn infer_cwd(db: &str) -> String {
    let d = util::dirname(db);
    if util::basename(&d) == ".crush" { util::dirname(&d) } else { String::new() }
}

fn add(c: &mut Vec<Candidate>, seen: &mut HashSet<String>, db: &str, cwd: Option<&str>) {
    if db.is_empty() {
        return;
    }
    let r = util::resolve(&expand_home(db));
    if !seen.insert(r.clone()) {
        return;
    }
    let cwd = match cwd.filter(|c| !c.is_empty()) {
        Some(c) => util::resolve(&expand_home(c)),
        None => infer_cwd(&r),
    };
    c.push(Candidate { db: r, cwd });
}

fn add_cwd(c: &mut Vec<Candidate>, seen: &mut HashSet<String>, cwd: &str) {
    if cwd.is_empty() {
        return;
    }
    let mut cur = util::resolve(&expand_home(cwd));
    loop {
        let db = util::join(&cur, &[".crush", "crush.db"]);
        add(c, seen, &db, Some(&cur));
        if util::exists(&db) {
            return;
        }
        let parent = util::dirname(&cur);
        if parent == cur {
            return;
        }
        cur = parent;
    }
}

fn global_data_path() -> String {
    if let Some(g) = util::env_nonempty("CRUSH_GLOBAL_DATA") {
        return util::join(&expand_home(&g), &["crush.json"]);
    }
    if let Some(x) = util::env_nonempty("XDG_DATA_HOME") {
        return util::join(&expand_home(&x), &["crush", "crush.json"]);
    }
    util::join(&util::home_str(), &[".local", "share", "crush", "crush.json"])
}

fn string_value(r: &Value, k: &str) -> Option<String> {
    match r.get(k) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(v @ (Value::Number(_) | Value::Bool(_))) => Some(js_string(v)),
        _ => None,
    }
}

fn candidates(cwd: Option<&str>) -> Vec<Candidate> {
    let mut c = vec![];
    let mut seen = HashSet::new();
    if let Some(e) = util::env_nonempty("CRUSH_DB").or_else(|| util::env_nonempty("CRUSH_DB_PATH")) {
        add(&mut c, &mut seen, &e, None);
        return c;
    }
    if let Some(d) = util::env_nonempty("CRUSH_DATA_DIR") {
        add(&mut c, &mut seen, &util::join(&d, &["crush.db"]), None);
    }
    let projects = util::join(&util::dirname(&global_data_path()), &["projects.json"]);
    if let Some(Value::Array(ps)) = util::read_json(&projects).and_then(|v| v.get("projects").cloned()) {
        for p in ps.iter().filter(|p| p.is_object()) {
            let Some(dd) = string_value(p, "data_dir").filter(|s| !s.is_empty()) else { continue };
            add(&mut c, &mut seen, &util::join(&dd, &["crush.db"]), string_value(p, "path").as_deref());
        }
    }
    if let Some(cw) = cwd {
        add_cwd(&mut c, &mut seen, cw);
    }
    let pc = std::env::current_dir().map(|p| util::path_str(&p)).unwrap_or_default();
    if cwd != Some(pc.as_str()) {
        add_cwd(&mut c, &mut seen, &pc);
    }
    add(&mut c, &mut seen, &util::join(&util::home_str(), &[".crush", "crush.db"]), None);
    c
}

struct Schema {
    s: HashSet<String>,
    m: HashSet<String>,
}

fn schema(db: &Connection) -> Option<Schema> {
    let s: HashSet<String> = sqlite::columns(db, "sessions").into_iter().collect();
    let m: HashSet<String> = sqlite::columns(db, "messages").into_iter().collect();
    (s.contains("id") && m.contains("session_id")).then_some(Schema { s, m })
}

fn sel(cols: &HashSet<String>, col: &str, fallback: &str, alias: &str) -> String {
    if cols.contains(col) { format!("{col} AS {alias}") } else { format!("{fallback} AS {alias}") }
}
fn selq(cols: &HashSet<String>, q: &str, col: &str, fallback: &str, alias: &str) -> String {
    if cols.contains(col) { format!("{q}.{col} AS {alias}") } else { format!("{fallback} AS {alias}") }
}

fn order_by(sc: &Schema) -> String {
    let mut p = vec![];
    if sc.m.contains("created_at") {
        p.push("created_at ASC".to_string());
    }
    p.push(if sc.m.contains("id") { "id ASC".into() } else { "rowid ASC".into() });
    p.join(", ")
}

fn number_value(r: &Value, k: &str) -> Option<f64> {
    match r.get(k) {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
        Some(Value::String(s)) if !js::trim(s).is_empty() => {
            let t = js::trim(s);
            t.parse::<f64>().ok().filter(|f| f.is_finite())
        }
        _ => None,
    }
}

fn bool_value(r: &Value, k: &str) -> Option<bool> {
    match r.get(k) {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::Number(n)) => Some(n.as_f64() != Some(0.0)),
        Some(Value::String(s)) => {
            let l = js::to_lower(s);
            if s == "1" || l == "true" {
                Some(true)
            } else if s == "0" || l == "false" {
                Some(false)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn norm_ts(v: Option<f64>) -> Option<js::Date> {
    let v = v.filter(|v| v.is_finite() && *v > 0.0)?;
    let d = js::Date::from_ms(if v < 10_000_000_000.0 { v * 1000.0 } else { v });
    d.is_valid().then_some(d)
}

#[derive(Default)]
struct Parts {
    text: String,
    reasoning: Vec<String>,
    calls: Vec<Call>,
    results: Vec<ResultPart>,
    malformed: bool,
}

#[derive(Clone)]
struct Call {
    id: Option<String>,
    name: String,
    input: Option<String>,
}

#[derive(Clone)]
struct ResultPart {
    call_id: Option<String>,
    content: Option<String>,
    data: Option<String>,
    mime: Option<String>,
    metadata: Option<String>,
    is_error: Option<bool>,
}

fn json_string_value(r: &Value, k: &str) -> Option<String> {
    match r.get(k) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(v @ (Value::Number(_) | Value::Bool(_))) => Some(js_string(v)),
        Some(v) => Some(js::stringify(v)),
    }
}

fn parse_parts(json: &str) -> Parts {
    let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(json) else { return Parts { malformed: true, ..Default::default() } };
    let mut p = Parts::default();
    let mut text = vec![];
    let empty = Value::Object(Map::new());
    for part in arr.iter().filter(|x| x.is_object()) {
        let data = part.get("data").filter(|d| d.is_object()).unwrap_or(&empty);
        let sv = |o: &Value, k: &str| string_value(o, k);
        match sv(part, "type").as_deref() {
            Some("text") => {
                if let Some(v) = sv(data, "text").or_else(|| sv(part, "text")).filter(|s| !s.is_empty()) {
                    text.push(v);
                }
            }
            Some("reasoning") => {
                if let Some(v) = sv(data, "thinking").or_else(|| sv(data, "text")).or_else(|| sv(part, "text")).filter(|s| !s.is_empty()) {
                    p.reasoning.push(v);
                }
            }
            Some("tool_call") => {
                let Some(name) = sv(data, "name").or_else(|| sv(part, "name")).or_else(|| sv(part, "tool")).filter(|s| !s.is_empty()) else { continue };
                p.calls.push(Call {
                    id: sv(data, "id").or_else(|| sv(part, "id")).or_else(|| sv(data, "tool_call_id")),
                    name,
                    input: json_string_value(data, "input").or_else(|| json_string_value(part, "input")),
                });
            }
            Some("tool_result") => p.results.push(ResultPart {
                call_id: sv(data, "tool_call_id").or_else(|| sv(data, "toolCallId")).or_else(|| sv(part, "tool_call_id")).or_else(|| sv(part, "toolCallId")),
                content: sv(data, "content").or_else(|| sv(data, "output")).or_else(|| sv(data, "result")).or_else(|| sv(part, "content")),
                data: sv(data, "data"),
                mime: sv(data, "mime_type"),
                metadata: sv(data, "metadata"),
                is_error: bool_value(data, "is_error"),
            }),
            _ => {}
        }
    }
    p.text = js::trim(&text.join("\n")).to_string();
    p
}

fn first_user_message(db: &Connection, sc: &Schema, id: &str) -> String {
    if !sc.m.contains("role") || !sc.m.contains("parts") {
        return String::new();
    }
    let filter = if sc.m.contains("is_summary_message") { "AND COALESCE(is_summary_message, 0) = 0" } else { "" };
    let sql = format!("SELECT parts FROM messages WHERE session_id = ? AND role = 'user' {filter} ORDER BY {} LIMIT 1", order_by(sc));
    let Ok(Some(row)) = sqlite::get(db, &sql, &[&id]) else { return String::new() };
    let Some(pj) = string_value(&Value::Object(row), "parts").filter(|s| !s.is_empty()) else { return String::new() };
    let p = parse_parts(&pj);
    if p.malformed { String::new() } else { p.text }
}

fn latest_subquery(sc: &Schema, col: &str) -> String {
    if !sc.m.contains("role") || !sc.m.contains("model") || (col == "provider" && !sc.m.contains("provider")) {
        return "NULL".into();
    }
    let filter = if sc.m.contains("is_summary_message") { "AND COALESCE(lm.is_summary_message, 0) = 0" } else { "" };
    let mut order = vec![];
    if sc.m.contains("created_at") {
        order.push("lm.created_at DESC");
    }
    order.push(if sc.m.contains("id") { "lm.id DESC" } else { "lm.rowid DESC" });
    format!(
        "(\n    SELECT lm.{col}\n    FROM messages lm\n    WHERE lm.session_id = s.id\n      AND lm.role = 'assistant'\n      AND lm.model IS NOT NULL\n      AND lm.model != ''\n      {filter}\n    ORDER BY {}\n    LIMIT 1\n  )",
        order.join(", ")
    )
}

fn list_from_db(db: &Connection, cand: &Candidate, opts: &ParseOptions) -> Vec<Session> {
    let Some(sc) = schema(db) else { return vec![] };
    let join = if sc.m.contains("is_summary_message") { "AND COALESCE(m.is_summary_message, 0) = 0" } else { "" };
    let parent = if sc.s.contains("parent_session_id") { "WHERE s.parent_session_id IS NULL" } else { "" };
    let fma = if sc.m.contains("created_at") { "MIN(m.created_at)" } else { "NULL" };
    let lma = if sc.m.contains("created_at") { "MAX(m.created_at)" } else { "NULL" };
    let count = if sc.m.contains("id") { "COUNT(m.id)" } else { "COUNT(m.session_id)" };
    let su = if sc.s.contains("updated_at") { "s.updated_at" } else { "NULL" };
    let scr = if sc.s.contains("created_at") { "s.created_at" } else { "NULL" };
    let sql = format!(
        "SELECT\n       s.id AS id,\n       {},\n       {},\n       {},\n       {},\n       {},\n       {},\n       {fma} AS firstMessageAt,\n       {lma} AS lastMessageAt,\n       {count} AS messageCount,\n       {} AS latestModel,\n       {} AS latestProvider\n     FROM sessions s\n     LEFT JOIN messages m ON m.session_id = s.id {join}\n     {parent}\n     GROUP BY s.id\n     ORDER BY COALESCE({lma}, {su}, {scr}, 0) DESC",
        selq(&sc.s, "s", "title", "''", "title"),
        selq(&sc.s, "s", "prompt_tokens", "0", "promptTokens"),
        selq(&sc.s, "s", "completion_tokens", "0", "completionTokens"),
        selq(&sc.s, "s", "cost", "0", "cost"),
        selq(&sc.s, "s", "created_at", "NULL", "sessionCreatedAt"),
        selq(&sc.s, "s", "updated_at", "NULL", "sessionUpdatedAt"),
        latest_subquery(&sc, "model"),
        latest_subquery(&sc, "provider"),
    );
    let rows = sqlite::all(db, &sql, &[]).unwrap_or_default();
    let mut out = vec![];
    for raw in rows {
        let r = Value::Object(raw);
        let Some(id) = string_value(&r, "id").filter(|s| !s.is_empty()) else { continue };
        let mc = number_value(&r, "messageCount").unwrap_or(0.0);
        if mc <= 0.0 {
            continue;
        }
        let title = string_value(&r, "title").unwrap_or_default();
        let has_title = !js::trim(&title).is_empty();
        let generic = ["", "new session", "untitled", "untitled session"].contains(&js::to_lower(js::trim(&title)).as_str());
        let first = if !has_title || generic { first_user_message(db, &sc, &id) } else { String::new() };
        let src = if generic {
            if first.is_empty() { title.clone() } else { first.clone() }
        } else if title.is_empty() {
            first.clone()
        } else {
            title.clone()
        };
        let summary = util::clean_summary(&src, 50);
        if summary.is_empty() {
            continue;
        }
        let created = norm_ts(number_value(&r, "firstMessageAt"))
            .or_else(|| norm_ts(number_value(&r, "sessionCreatedAt")))
            .or_else(|| norm_ts(number_value(&r, "sessionUpdatedAt")))
            .unwrap_or(js::Date::from_ms(0.0));
        let updated = norm_ts(number_value(&r, "lastMessageAt"))
            .or_else(|| norm_ts(number_value(&r, "sessionUpdatedAt")))
            .or_else(|| norm_ts(number_value(&r, "sessionCreatedAt")))
            .unwrap_or(created);
        let cwd = cand.cwd.clone();
        if let Some(c) = &opts.cwd {
            if !cwd.is_empty() && !(util::matches_cwd(&cwd, c) || util::matches_cwd(c, &cwd)) {
                continue;
            }
        }
        let mut s = Session::new("crush");
        s.order = ORDER;
        s.id = id;
        s.repo = (!cwd.is_empty()).then(|| util::repo_from_cwd(&cwd));
        s.cwd = cwd;
        s.lines = mc;
        s.bytes = 0.0;
        s.created_at = created;
        s.updated_at = updated;
        s.original_path = cand.db.clone();
        s.summary = Some(summary);
        s.model = string_value(&r, "latestModel").filter(|m| !m.is_empty());
        out.push(s);
    }
    out
}

pub fn parse(opts: &ParseOptions) -> Vec<Session> {
    let mut out = vec![];
    for c in candidates(opts.cwd.as_deref()) {
        if !util::exists(&c.db) {
            continue;
        }
        let Some(db) = sqlite::open_ro(&c.db) else { continue };
        out.extend(list_from_db(&db, &c, opts));
    }
    util::sort_by_updated_desc(&mut out);
    if let Some(l) = opts.limit.filter(|l| *l > 0) {
        out = out.into_iter().take(l).collect();
    }
    out
}

fn parse_tool_input(input: Option<&str>) -> Map<String, Value> {
    let Some(i) = input.filter(|s| !s.is_empty()) else { return Map::new() };
    match serde_json::from_str::<Value>(i) {
        Ok(Value::Object(o)) => o,
        Ok(v) => {
            let mut m = Map::new();
            m.insert("input".into(), v);
            m
        }
        Err(_) => {
            let mut m = Map::new();
            m.insert("input".into(), Value::String(i.to_string()));
            m
        }
    }
}

fn result_preview(r: Option<&ResultPart>) -> Option<String> {
    let r = r?;
    if let Some(c) = r.content.as_ref().filter(|s| !s.is_empty()) {
        return Some(truncate(c, 500));
    }
    if r.data.as_ref().is_some_and(|s| !s.is_empty()) {
        return Some(match r.mime.as_ref().filter(|s| !s.is_empty()) {
            Some(m) => format!("[{m} data]"),
            None => "[binary data]".into(),
        });
    }
    r.metadata.as_ref().filter(|s| !s.is_empty()).map(|m| truncate(m, 500))
}

fn classify(name: &str) -> Option<&'static str> {
    match js::to_lower(name).as_str() {
        "bash" | "shell" => Some("shell"),
        "write" => Some("write"),
        "view" | "read" => Some("read"),
        "edit" | "multiedit" => Some("edit"),
        "ls" => Some("glob"),
        "fetch" | "agentic_fetch" | "download" => Some("fetch"),
        "sourcegraph" => Some("search"),
        _ => classify_tool_name(name),
    }
}

fn add_tool_summary(c: &mut Collector, call: &Call, result: Option<&ResultPart>) {
    let Some(cat) = classify(&call.name) else { return };
    let args = Value::Object(parse_tool_input(call.input.as_deref()));
    let res = result_preview(result);
    let fs = |keys: &[&str]| keys.iter().find_map(|k| string_value(&args, k).filter(|s| !s.is_empty())).unwrap_or_default();
    let fp = fs(&["file_path", "filePath", "path", "filename"]);
    let is_err = result.and_then(|r| r.is_error);
    let err = is_err == Some(true);
    let track = !fp.is_empty() && !err;
    let shown = if fp.is_empty() { "(unknown file)".to_string() } else { fp.clone() };
    let n = &call.name;
    match cat {
        "shell" => {
            let cmd = fs(&["command", "cmd", "input"]);
            c.add(n, summarizer::shell_summary(&cmd, res.as_deref()), AddOpts { data: Some(SampleData::Shell { command: cmd, exit_code: None, stdout_tail: None, errored: err, error_message: None }), is_error: err, ..Default::default() });
        }
        "read" => c.add(n, summarizer::file_summary("read", &shown, None, false), AddOpts { data: Some(SampleData::Read { file_path: shown.clone(), line_start: None, line_end: None }), file_path: Some(fp.clone()), ..Default::default() }),
        "write" => c.add(n, summarizer::file_summary("write", &shown, None, false), AddOpts { data: Some(SampleData::Write { file_path: shown.clone(), is_new_file: None, diff: None, diff_stats: None, error_message: None }), file_path: Some(fp.clone()), is_write: track, is_error: err }),
        "edit" => c.add(n, summarizer::file_summary("edit", &shown, None, false), AddOpts { data: Some(SampleData::Edit { file_path: shown.clone(), diff: None, diff_stats: None, error_message: None }), file_path: Some(fp.clone()), is_write: track, is_error: err }),
        "grep" => {
            let p = fs(&["pattern", "query", "input"]);
            c.add(n, summarizer::grep_summary(&p, Some(&fp).filter(|f| !f.is_empty()).map(|x| x.as_str())), AddOpts { data: Some(SampleData::Grep { pattern: p, target_path: Some(fp.clone()).filter(|f| !f.is_empty()), match_count: None }), is_error: err, ..Default::default() });
        }
        "glob" => {
            let p = fs(&["pattern", "path", "input"]);
            c.add(n, summarizer::glob_summary(&p), AddOpts { data: Some(SampleData::Glob { pattern: p, result_count: None }), is_error: err, ..Default::default() });
        }
        "search" => {
            let q = fs(&["query", "input"]);
            c.add(n, summarizer::search_summary(&q), AddOpts { data: Some(SampleData::Search { query: q, result_count: None, result_preview: None }), is_error: err, ..Default::default() });
        }
        "fetch" => {
            let u = fs(&["url", "input"]);
            c.add(n, summarizer::fetch_summary(&u), AddOpts { data: Some(SampleData::Fetch { url: u, result_preview: None }), is_error: err, ..Default::default() });
        }
        "task" => {
            let d = fs(&["description", "prompt", "input"]);
            c.add(n, format!("task \"{}\"", truncate(&d, 60)), AddOpts { data: Some(SampleData::Task { description: d, agent_type: None, result_summary: None }), is_error: err, ..Default::default() });
        }
        "ask" => {
            let q = truncate(&fs(&["question", "prompt", "input"]), 80);
            c.add(n, format!("ask: \"{q}\""), AddOpts { data: Some(SampleData::Ask { question: q }), is_error: err, ..Default::default() });
        }
        _ => {
            let preview = if args.as_object().unwrap().is_empty() { String::new() } else { truncate(&js::stringify(&args), 120) };
            c.add(n, summarizer::mcp_summary(n, &preview, res.as_deref()), AddOpts { data: Some(SampleData::Mcp { tool_name: n.clone(), params: Some(preview.clone()).filter(|p| !p.is_empty()), result: None }), is_error: err, ..Default::default() });
        }
    }
}

fn is_completed(status: Option<&str>) -> bool {
    status.filter(|s| !s.is_empty()).is_some_and(|s| ["completed", "complete", "done", "cancelled"].contains(&js::to_lower(js::trim(s)).as_str()))
}

fn add_task(tasks: &mut Vec<String>, seen: &mut HashSet<String>, content: Option<&str>, status: Option<&str>, priority: Option<&str>, limit: usize) {
    if tasks.len() >= limit || content.is_none_or(|c| c.is_empty()) || is_completed(status) {
        return;
    }
    let t = js::trim(content.unwrap());
    if t.is_empty() {
        return;
    }
    let p = priority.map(js::trim).filter(|p| !p.is_empty());
    let task = match p {
        Some(p) => format!("[{p}] {t}"),
        None => t.to_string(),
    };
    if seen.insert(task.clone()) {
        tasks.push(task);
    }
}

fn todos_from_text(raw: &str, tasks: &mut Vec<String>, seen: &mut HashSet<String>, limit: usize) {
    for line in raw.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)) {
        if tasks.len() >= limit {
            return;
        }
        let t = js::trim(line);
        if t.is_empty() {
            continue;
        }
        if let Some(c) = crate::re!(r"^(?:[-*][\s\x{FEFF}]*)?(?:[0-9]+\.[\s\x{FEFF}]*)?\[([^\]]*)\][\s\x{FEFF}]+([^\n\r\x{2028}\x{2029}]+)\z").captures(t) {
            let st = js::trim(&c[1]);
            let st = if st.is_empty() { "pending" } else { st };
            add_task(tasks, seen, Some(&c[2]), Some(st), None, limit);
            continue;
        }
        if let Some(c) = crate::re!(r"(?i)^(?:todo|pending|in_progress|open)[\s\x{FEFF}]*:[\s\x{FEFF}]*([^\n\r\x{2028}\x{2029}]+)\z").captures(t) {
            add_task(tasks, seen, Some(&c[1]), Some("pending"), None, limit);
        }
    }
}

fn todos_from_value(v: &Value, tasks: &mut Vec<String>, seen: &mut HashSet<String>, limit: usize, depth: usize) {
    if tasks.len() >= limit || v.is_null() || depth > 32 {
        return;
    }
    match v {
        Value::String(s) => {
            let t = js::trim(s);
            if t.is_empty() {
                return;
            }
            if t.starts_with('{') || t.starts_with('[') {
                if let Ok(p) = serde_json::from_str::<Value>(t) {
                    todos_from_value(&p, tasks, seen, limit, depth + 1);
                    return;
                }
            }
            todos_from_text(t, tasks, seen, limit);
        }
        Value::Array(a) => {
            for item in a {
                todos_from_value(item, tasks, seen, limit, depth + 1);
                if tasks.len() >= limit {
                    return;
                }
            }
        }
        Value::Object(o) => {
            if let Some(t) = o.get("todos") {
                todos_from_value(t, tasks, seen, limit, depth + 1);
            }
            let content = ["content", "text", "title", "task"].iter().find_map(|k| string_value(v, k));
            let status = string_value(v, "status").or_else(|| string_value(v, "state"));
            let priority = string_value(v, "priority");
            add_task(tasks, seen, content.as_deref(), status.as_deref(), priority.as_deref(), limit);
        }
        _ => {}
    }
}

fn empty_context(session: &Session, cfg: &Config, warning: &str, db: Option<&str>) -> Result<Context, String> {
    let notes = Notes {
        fidelity_warnings: vec![warning.to_string()],
        raw_access: db.map(|d| RawAccess { kind: "sqlite", path: d.to_string(), redacted: false }),
        ..Default::default()
    };
    let md = markdown::generate(session, &[], &[], &[], &[], Some(&notes), cfg, &[])?;
    Ok(Context { session: session.clone(), recent_messages: vec![], files_modified: vec![], pending_tasks: vec![], tool_summaries: vec![], notes: Some(notes), timeline: vec![], markdown: md })
}

fn find_db(session: &Session) -> Option<Candidate> {
    if !session.original_path.is_empty() && util::basename(&session.original_path) == "crush.db" && util::exists(&session.original_path) {
        let cwd = if session.cwd.is_empty() { infer_cwd(&session.original_path) } else { session.cwd.clone() };
        return Some(Candidate { db: session.original_path.clone(), cwd });
    }
    let cwd = (!session.cwd.is_empty()).then_some(session.cwd.as_str());
    for c in candidates(cwd) {
        if !util::exists(&c.db) {
            continue;
        }
        let Some(db) = sqlite::open_ro(&c.db) else { continue };
        if schema(&db).is_none() {
            continue;
        }
        if let Ok(Some(r)) = sqlite::get(&db, "SELECT id FROM sessions WHERE id = ? LIMIT 1", &[&session.id]) {
            if string_value(&Value::Object(r), "id").as_deref() == Some(session.id.as_str()) {
                return Some(c);
            }
        }
    }
    None
}

pub fn extract(session: &Session, cfg: &Config) -> Result<Context, String> {
    let Some(cand) = find_db(session) else {
        return empty_context(session, cfg, "Crush SQLite database was not found or was unreadable.", None);
    };
    let Some(db) = sqlite::open_ro(&cand.db) else {
        return empty_context(session, cfg, "Crush SQLite database was not found or was unreadable.", Some(&cand.db));
    };
    let Some(sc) = schema(&db) else {
        return empty_context(session, cfg, "Crush SQLite schema was missing required sessions/messages tables or columns.", Some(&cand.db));
    };
    let sql = format!(
        "SELECT\n       {},\n       {},\n       {},\n       {},\n       {},\n       {},\n       {}\n     FROM messages\n     WHERE session_id = ?\n     ORDER BY {}",
        sel(&sc.m, "id", "CAST(rowid AS TEXT)", "id"),
        sel(&sc.m, "role", "''", "role"),
        sel(&sc.m, "parts", "'[]'", "parts"),
        sel(&sc.m, "created_at", "NULL", "createdAt"),
        sel(&sc.m, "model", "NULL", "model"),
        sel(&sc.m, "provider", "NULL", "provider"),
        sel(&sc.m, "is_summary_message", "0", "isSummaryMessage"),
        order_by(&sc)
    );
    let rows: Vec<Value> = sqlite::all(&db, &sql, &[&session.id]).unwrap_or_default().into_iter().map(Value::Object).collect();
    let meta_sql = format!(
        "SELECT\n       {},\n       {},\n       {},\n       {}\n     FROM sessions\n     WHERE id = ?\n     LIMIT 1",
        sel(&sc.s, "prompt_tokens", "0", "promptTokens"),
        sel(&sc.s, "completion_tokens", "0", "completionTokens"),
        sel(&sc.s, "cost", "NULL", "cost"),
        sel(&sc.s, "todos", "NULL", "todos")
    );
    let meta = sqlite::get(&db, &meta_sql, &[&session.id]).ok().flatten().map(Value::Object);
    let (pt, ct, todos) = match &meta {
        Some(m) => (number_value(m, "promptTokens").unwrap_or(0.0), number_value(m, "completionTokens").unwrap_or(0.0), string_value(m, "todos")),
        None => (0.0, 0.0, None),
    };
    // buildParsedMessages
    let (mut malformed, mut unsupported) = (0usize, 0usize);
    let mut parsed: Vec<(Value, &'static str, Parts)> = vec![];
    let mut results: std::collections::HashMap<String, ResultPart> = Default::default();
    for r in rows {
        let (Some(id), Some(role)) = (string_value(&r, "id").filter(|s| !s.is_empty()), string_value(&r, "role").filter(|s| !s.is_empty())) else { continue };
        let _ = id;
        if bool_value(&r, "isSummaryMessage").unwrap_or(false) {
            continue;
        }
        let p = parse_parts(&string_value(&r, "parts").unwrap_or_else(|| "[]".into()));
        if p.malformed {
            malformed += 1;
            continue;
        }
        let role: &'static str = match role.as_str() {
            "user" => "user",
            "assistant" => "assistant",
            "system" => "system",
            "tool" => "tool",
            _ => {
                unsupported += 1;
                continue;
            }
        };
        for res in &p.results {
            if let Some(cid) = res.call_id.as_ref().filter(|s| !s.is_empty()) {
                results.insert(cid.clone(), res.clone());
            }
        }
        parsed.push((r, role, p));
    }
    let mut c = Collector::new(cfg);
    let mut messages: Vec<Message> = vec![];
    let mut reasoning = vec![];
    let (mut model, mut provider): (Option<String>, Option<String>) = (None, None);
    for (row, role, p) in &parsed {
        if model.is_none() {
            model = string_value(row, "model").filter(|s| !s.is_empty());
        }
        if provider.is_none() {
            provider = string_value(row, "provider").filter(|s| !s.is_empty());
        }
        for t in &p.reasoning {
            if reasoning.len() < 5 {
                reasoning.push(truncate(t, 240));
            }
        }
        for call in &p.calls {
            let r = call.id.as_ref().filter(|s| !s.is_empty()).and_then(|id| results.get(id));
            add_tool_summary(&mut c, call, r);
        }
        if *role == "tool" {
            continue;
        }
        let call_text: Vec<String> = p.calls.iter().map(|cl| format!("[tool_call:{}]", cl.name)).collect();
        let content = js::trim(&[p.text.clone(), call_text.join("\n")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n")).to_string();
        if content.is_empty() && p.calls.is_empty() {
            continue;
        }
        let mut m = Message::new(match *role { "user" => Role::User, "assistant" => Role::Assistant, _ => Role::System }, content);
        m.timestamp = norm_ts(number_value(row, "createdAt"));
        messages.push(m);
    }
    let mut tasks = vec![];
    let mut seen = HashSet::new();
    if let Some(t) = todos.as_ref().filter(|t| !t.is_empty()) {
        if cfg.pending_tasks.max_tasks > 0 {
            todos_from_value(&Value::String(t.clone()), &mut tasks, &mut seen, cfg.pending_tasks.max_tasks, 0);
        }
    }
    let notes_model = model.clone().or(session.model.clone());
    let mut warnings = vec![];
    if malformed > 0 {
        warnings.push(format!("Skipped {malformed} Crush message{} with malformed parts JSON.", if malformed == 1 { "" } else { "s" }));
    }
    if unsupported > 0 {
        warnings.push(format!("Skipped {unsupported} Crush message{} with unsupported role.", if unsupported == 1 { "" } else { "s" }));
    }
    let notes = Notes {
        model: notes_model.clone().filter(|m| !m.is_empty()),
        token_usage: (pt > 0.0 || ct > 0.0).then_some((pt, ct)),
        reasoning,
        raw_access: Some(RawAccess { kind: "sqlite", path: cand.db.clone(), redacted: false }),
        fidelity_warnings: warnings,
        ..Default::default()
    };
    let recent = util::tail_slice(&messages, cfg.recent_messages).to_vec();
    let mut s = session.clone();
    if s.cwd.is_empty() {
        s.cwd = cand.cwd.clone();
    }
    if model.is_some() || session.model.is_some() {
        s.model = model.or(session.model.clone());
    }
    let files = c.files_modified();
    let tools = c.summaries();
    let md = markdown::generate(&s, &recent, &files, &tasks, &tools, Some(&notes), cfg, &[])?;
    let _ = provider;
    Ok(Context { session: s, recent_messages: recent, files_modified: files, pending_tasks: tasks, tool_summaries: tools, notes: Some(notes), timeline: vec![], markdown: md })
}
