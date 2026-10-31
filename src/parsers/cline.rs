//! Cline family (src/parsers/cline.ts): Cline, Roo Code and Kilo Code task directories
//! (`tasks/<id>/ui_messages.json` + companions) plus Kilo's SQLite store (`kilo.db`).

use crate::config::Config;
use crate::js::{self, Date};
use crate::markdown;
use crate::sqlite;
use crate::summarizer::{
    file_summary, glob_summary, grep_summary, mcp_summary, shell_summary, truncate, with_result, AddOpts, Collector,
};
use crate::types::*;
use crate::util;
use rusqlite::Connection;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

type Rec = Map<String, Value>;

struct Ext {
    id: &'static str,
    source: &'static str,
    setting_keys: &'static [&'static str],
    env_keys: &'static [&'static str],
}

const EXTENSIONS: &[Ext] = &[
    Ext {
        id: "saoudrizwan.claude-dev",
        source: "cline",
        setting_keys: &["cline.customStoragePath"],
        env_keys: &["CLINE_STORAGE_PATH", "CONTINUES_CLINE_STORAGE_PATH"],
    },
    Ext {
        id: "rooveterinaryinc.roo-cline",
        source: "roo-code",
        setting_keys: &["roo-cline.customStoragePath"],
        env_keys: &["ROO_CODE_STORAGE_PATH", "ROO_CLINE_STORAGE_PATH", "CONTINUES_ROO_CODE_STORAGE_PATH"],
    },
    Ext { id: "roo-code.roo-cline", source: "roo-code", setting_keys: &[], env_keys: &[] },
    Ext {
        id: "kilocode.kilo-code",
        source: "kilo-code",
        setting_keys: &["kilo-code.customStoragePath"],
        env_keys: &["KILO_CODE_STORAGE_PATH", "CONTINUES_KILO_CODE_STORAGE_PATH"],
    },
];

const UI_MESSAGES_FILE: &str = "ui_messages.json";
const API_CONVERSATION_HISTORY_FILE: &str = "api_conversation_history.json";
const TASK_METADATA_FILE: &str = "task_metadata.json";
const TASK_HISTORY_FILE: &str = "taskHistory.json";
const HISTORY_ITEM_FILE: &str = "history_item.json";
const HISTORY_INDEX_FILE: &str = "_index.json";
const TASK_SIGNAL_FILES: &[&str] = &[UI_MESSAGES_FILE, API_CONVERSATION_HISTORY_FILE, TASK_METADATA_FILE, HISTORY_ITEM_FILE];

const TASK_ORDER: &[&str] =
    &["id", "source", "cwd", "repo", "model", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "summary"];
const KILO_DB_ORDER: &[&str] =
    &["id", "source", "cwd", "repo", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "summary", "model"];

// ── Shapes ───────────────────────────────────────────────────────────────────

#[derive(Clone, Default)]
struct ModelInfo {
    model_id: Option<String>,
}

#[derive(Clone)]
struct RawMsg {
    ts: Option<f64>,
    ty: String,
    say: Option<String>,
    ask: Option<String>,
    text: Option<String>,
    reasoning: Option<String>,
    partial: Option<bool>,
    model_info: Option<ModelInfo>,
}

#[derive(Clone)]
struct Block {
    ty: String,
    text: Option<String>,
    thinking: Option<String>,
    id: Option<String>,
    name: Option<String>,
    input: Option<Rec>,
    tool_use_id: Option<String>,
    content: Option<Value>,
    is_error: Option<bool>,
}

#[derive(Clone)]
enum ApiContent {
    Str(String),
    Blocks(Vec<Block>),
}

#[derive(Clone)]
struct ApiMsg {
    id: Option<String>,
    role: Role,
    content: ApiContent,
    ts: Option<f64>,
    model_info: Option<ModelInfo>,
    metrics: Option<Rec>,
}

#[derive(Clone, Default)]
struct TaskMeta {
    model_usage: Option<Vec<Rec>>,
    files_in_context: Option<Vec<Rec>>,
}

#[derive(Clone)]
struct HistItem {
    id: String,
    ts: Option<f64>,
    task: Option<String>,
    tokens_in: Option<f64>,
    tokens_out: Option<f64>,
    cache_writes: Option<f64>,
    cache_reads: Option<f64>,
    cwd_on_init: Option<String>,
    model_id: Option<String>,
}

struct TaskFiles {
    ui: String,
    api: String,
    meta: String,
    hist_item: String,
    hist_candidates: Vec<String>,
}

struct Data {
    files: TaskFiles,
    ui: Vec<RawMsg>,
    api: Vec<ApiMsg>,
    meta: Option<TaskMeta>,
    hist: Option<HistItem>,
    warnings: Vec<String>,
}

#[derive(Clone)]
struct HistRead {
    map: HashMap<String, HistItem>,
    warnings: Vec<String>,
}

struct TaskEntry {
    task_dir: String,
    task_id: String,
    storage_root: String,
    source: &'static str,
}

// ── Record helpers ───────────────────────────────────────────────────────────

fn rs(r: &Rec, k: &str) -> Option<String> {
    r.get(k).and_then(|v| v.as_str()).map(String::from)
}
fn rn(r: &Rec, k: &str) -> Option<f64> {
    r.get(k).and_then(|v| v.as_f64())
}
fn rb(r: &Rec, k: &str) -> Option<bool> {
    r.get(k).and_then(|v| v.as_bool())
}
fn rr<'a>(r: &'a Rec, k: &str) -> Option<&'a Rec> {
    r.get(k).and_then(|v| v.as_object())
}
fn truthy(s: &Option<String>) -> bool {
    s.as_ref().is_some_and(|s| !s.is_empty())
}
/// `firstString`: first string value whose trim is non-empty (returned untrimmed).
fn first_string(r: &Rec, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| rs(r, k).filter(|v| !js::trim(v).is_empty()))
}

// ── Path discovery ───────────────────────────────────────────────────────────

fn unique_paths(paths: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = vec![];
    for p in paths {
        let r = util::resolve(&p);
        if seen.insert(r.clone()) {
            out.push(r);
        }
    }
    out
}

fn global_storage_bases() -> Vec<String> {
    let home = util::home_str();
    let mut b = vec![];
    for app in ["Code", "Code - Insiders", "Cursor", "Windsurf"] {
        b.push(util::join(&home, &[".config", app, "User", "globalStorage"]));
    }
    for d in [".vscode-server", ".vscode-server-insiders", ".cursor-server", ".cursor-server-insiders"] {
        b.push(util::join(&home, &[d, "data", "User", "globalStorage"]));
    }
    unique_paths(b)
}

fn expand_home(v: &str) -> String {
    let t = js::trim(v);
    if t == "~" {
        return util::home_str();
    }
    if t.starts_with("~/") || t.starts_with("~\\") {
        return util::join(&util::home_str(), &[&t[2..]]);
    }
    t.to_string()
}

fn strip_json_comments(content: &str) -> String {
    let chars: Vec<char> = content.chars().collect();
    let mut out = String::with_capacity(content.len());
    let (mut in_str, mut escaped, mut in_line, mut in_block) = (false, false, false, false);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if in_line {
            if c == '\n' || c == '\r' {
                in_line = false;
                out.push(c);
            }
            i += 1;
            continue;
        }
        if in_block {
            if c == '*' && next == Some('/') {
                in_block = false;
                i += 1;
            }
            i += 1;
            continue;
        }
        if !in_str && c == '/' && next == Some('/') {
            in_line = true;
            i += 2;
            continue;
        }
        if !in_str && c == '/' && next == Some('*') {
            in_block = true;
            i += 2;
            continue;
        }
        out.push(c);
        if escaped {
            escaped = false;
        } else if c == '\\' && in_str {
            escaped = true;
        } else if c == '"' {
            in_str = !in_str;
        }
        i += 1;
    }
    crate::re!(r",[\s\x{FEFF}]*([}\]])").replace_all(&out, "$1").into_owned()
}

fn read_settings(p: &str) -> Rec {
    util::read_text(p)
        .and_then(|t| js::parse(&strip_json_comments(&t)))
        .and_then(|v| match v {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default()
}

fn custom_storage_roots(ext: &Ext, bases: &[String]) -> Vec<String> {
    let mut roots = vec![];
    let mut add = |v: &str| {
        let e = expand_home(v);
        if e.starts_with('/') {
            roots.push(e);
        }
    };
    for k in ext.env_keys {
        if let Some(v) = util::env_nonempty(k) {
            add(&v);
        }
    }
    for base in bases {
        let settings = read_settings(&util::join(&util::dirname(base), &["settings.json"]));
        for k in ext.setting_keys {
            if let Some(v) = rs(&settings, k).filter(|v| !v.is_empty()) {
                add(&v);
            }
        }
    }
    unique_paths(roots)
}

fn find_dirs_named(root: &str, name: &str, max_depth: usize) -> Vec<String> {
    fn walk(cur: &str, depth: usize, name: &str, max: usize, found: &mut Vec<String>) {
        if depth > max {
            return;
        }
        let Some(entries) = util::read_dir_sorted(cur) else { return };
        for e in entries {
            if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let n = e.file_name().to_string_lossy().to_string();
            let child = util::join(cur, &[&n]);
            if n == name {
                found.push(child);
                continue;
            }
            walk(&child, depth + 1, name, max, found);
        }
    }
    let mut found = vec![];
    if util::exists(root) {
        walk(root, 0, name, max_depth, &mut found);
    }
    found
}

fn jetbrains_bases() -> Vec<String> {
    let root = util::join(&util::home_str(), &[".config", "JetBrains"]);
    unique_paths(find_dirs_named(&root, "globalStorage", 3))
}

fn cline_cli_roots() -> Vec<String> {
    let mut r = vec![];
    if let Some(d) = util::env_nonempty("CLINE_DIR") {
        r.push(util::join(&d, &["data"]));
    }
    r.push(util::join(&util::home_str(), &[".cline", "data"]));
    unique_paths(r)
}

/// (tasksRoot, storageRoot, source)
fn task_roots(filter: Option<&str>) -> Vec<(String, String, &'static str)> {
    let mut roots = vec![];
    if filter.is_none_or(|f| f == "cline") {
        for sr in cline_cli_roots() {
            roots.push((util::join(&sr, &["tasks"]), sr, "cline"));
        }
    }
    let mut all = global_storage_bases();
    all.extend(jetbrains_bases());
    let bases = unique_paths(all);
    for base in &bases {
        for ext in EXTENSIONS {
            if filter.is_some_and(|f| f != ext.source) {
                continue;
            }
            let sr = util::join(base, &[ext.id]);
            roots.push((util::join(&sr, &["tasks"]), sr, ext.source));
        }
    }
    for ext in EXTENSIONS {
        if filter.is_some_and(|f| f != ext.source) {
            continue;
        }
        for sr in custom_storage_roots(ext, &bases) {
            roots.push((util::join(&sr, &["tasks"]), sr, ext.source));
        }
    }
    let mut seen = HashSet::new();
    roots.retain(|(t, _, s)| seen.insert(format!("{s}:{}", util::resolve(t))));
    roots
}

fn discover_task_dirs(filter: Option<&str>) -> Vec<TaskEntry> {
    let mut out = vec![];
    for (tasks_root, storage_root, source) in task_roots(filter) {
        if !util::exists(&tasks_root) {
            continue;
        }
        let Some(entries) = util::read_dir_sorted(&tasks_root) else { continue };
        for e in entries {
            if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            let task_dir = util::join(&tasks_root, &[&name]);
            if TASK_SIGNAL_FILES.iter().any(|f| util::exists(&util::join(&task_dir, &[f]))) {
                out.push(TaskEntry { task_dir, task_id: name, storage_root: storage_root.clone(), source });
            }
        }
    }
    out
}

// ── Kilo SQLite discovery ────────────────────────────────────────────────────

fn clean_env(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| js::trim(&v).to_string()).filter(|v| !v.is_empty())
}

fn kilo_data_roots() -> Vec<String> {
    let mut r = vec![];
    if let Some(x) = clean_env("XDG_DATA_HOME") {
        r.push(util::join(&x, &["kilo"]));
    }
    r.push(util::join(&util::home_str(), &[".local", "share", "kilo"]));
    unique_paths(r)
}

fn kilo_db_candidates() -> Vec<String> {
    if let Some(db) = clean_env("KILO_DB") {
        if db == ":memory:" {
            return vec![];
        }
        if db.starts_with('/') {
            return vec![db];
        }
        return unique_paths(kilo_data_roots().iter().map(|r| util::join(r, &[&db])).collect());
    }
    unique_paths(kilo_data_roots().iter().map(|r| util::join(r, &["kilo.db"])).collect())
}

struct KiloSchema {
    session: HashSet<String>,
    message: HashSet<String>,
    part: HashSet<String>,
    project: HashSet<String>,
    supported: bool,
    warnings: Vec<String>,
}

fn inspect_schema(db: &Connection) -> KiloSchema {
    let cols = |t: &str| sqlite::columns(db, t).into_iter().collect::<HashSet<String>>();
    let mut s = KiloSchema {
        session: cols("session"),
        message: cols("message"),
        part: cols("part"),
        project: cols("project"),
        supported: true,
        warnings: vec![],
    };
    let required: [(&str, &[&str]); 3] =
        [("session", &["id"]), ("message", &["id", "session_id", "data"]), ("part", &["message_id", "data"])];
    for (table, req) in required {
        let c = match table {
            "session" => &s.session,
            "message" => &s.message,
            _ => &s.part,
        };
        if c.is_empty() {
            s.warnings.push(format!("Kilo SQLite schema unsupported: missing \"{table}\" table."));
            continue;
        }
        let missing: Vec<&str> = req.iter().copied().filter(|r| !c.contains(*r)).collect();
        if !missing.is_empty() {
            s.warnings.push(format!(
                "Kilo SQLite schema unsupported: \"{table}\" table is missing column(s): {}.",
                missing.join(", ")
            ));
        }
    }
    s.supported = s.warnings.is_empty();
    s
}

fn warn_kilo(db_path: &str, warnings: &[String]) {
    if warnings.is_empty() {
        return;
    }
    crate::log::warn(&format!(
        "kilo-code: skipping SQLite database with unsupported schema {db_path} {}",
        warnings.join(" ")
    ));
}

// ── Normalizers ──────────────────────────────────────────────────────────────

fn norm_model_info(v: Option<&Value>) -> Option<ModelInfo> {
    let r = v?.as_object()?;
    let model_id = rs(r, "modelId").or_else(|| rs(r, "model_id"));
    let provider = rs(r, "providerId").or_else(|| rs(r, "model_provider_id"));
    let mode = rs(r, "mode");
    if !truthy(&model_id) && !truthy(&provider) && !truthy(&mode) {
        return None;
    }
    Some(ModelInfo { model_id })
}

fn norm_raw(v: &Value) -> Option<RawMsg> {
    let r = v.as_object()?;
    let ty = rs(r, "type").filter(|t| !t.is_empty())?;
    Some(RawMsg {
        ty,
        ts: rn(r, "ts"),
        say: rs(r, "say"),
        ask: rs(r, "ask"),
        text: rs(r, "text"),
        reasoning: rs(r, "reasoning"),
        partial: rb(r, "partial"),
        model_info: norm_model_info(r.get("modelInfo")),
    })
}

fn norm_block(v: &Value) -> Option<Block> {
    let r = v.as_object()?;
    let ty = rs(r, "type").filter(|t| !t.is_empty())?;
    Some(Block {
        ty,
        text: rs(r, "text"),
        thinking: rs(r, "thinking"),
        id: rs(r, "id"),
        name: rs(r, "name"),
        input: rr(r, "input").cloned(),
        tool_use_id: rs(r, "tool_use_id"),
        content: r.get("content").cloned(),
        is_error: rb(r, "is_error"),
    })
}

fn norm_api(v: &Value) -> Option<ApiMsg> {
    let r = v.as_object()?;
    let role = match r.get("role").and_then(|v| v.as_str()) {
        Some("user") => Role::User,
        Some("assistant") => Role::Assistant,
        _ => return None,
    };
    let content = match r.get("content") {
        Some(Value::String(s)) => ApiContent::Str(s.clone()),
        Some(Value::Array(a)) => ApiContent::Blocks(a.iter().filter_map(norm_block).collect()),
        _ => return None,
    };
    Some(ApiMsg {
        id: rs(r, "id"),
        role,
        content,
        ts: rn(r, "ts"),
        model_info: norm_model_info(r.get("modelInfo")),
        metrics: rr(r, "metrics").cloned(),
    })
}

fn norm_meta(v: &Value) -> Option<TaskMeta> {
    let r = v.as_object()?;
    let arr = |k: &str| -> Option<Vec<Rec>> {
        let a = r.get(k)?.as_array()?;
        let recs: Vec<Rec> = a.iter().filter_map(|x| x.as_object().cloned()).collect();
        if recs.is_empty() { None } else { Some(recs) }
    };
    Some(TaskMeta { model_usage: arr("model_usage"), files_in_context: arr("files_in_context") })
}

fn norm_hist(v: &Value) -> Option<HistItem> {
    let r = v.as_object()?;
    let id = rs(r, "id").filter(|s| !s.is_empty())?;
    Some(HistItem {
        id,
        ts: rn(r, "ts"),
        task: rs(r, "task"),
        tokens_in: rn(r, "tokensIn"),
        tokens_out: rn(r, "tokensOut"),
        cache_writes: rn(r, "cacheWrites"),
        cache_reads: rn(r, "cacheReads"),
        cwd_on_init: rs(r, "cwdOnTaskInitialization").or_else(|| rs(r, "workspace")),
        model_id: rs(r, "modelId"),
    })
}

// ── Companion file reads ─────────────────────────────────────────────────────

enum JsonRead {
    Missing,
    Parsed(Value),
    Warn(String),
}

fn read_json(path: &str, label: &str) -> JsonRead {
    if !util::exists(path) {
        return JsonRead::Missing;
    }
    match util::read_text(path).and_then(|t| js::parse(&t)) {
        Some(v) => JsonRead::Parsed(v),
        None => JsonRead::Warn(format!("{label} could not be parsed (invalid JSON)")),
    }
}

fn read_array<T>(path: &str, label: &str, norm: fn(&Value) -> Option<T>) -> (Vec<T>, Option<String>) {
    match read_json(path, label) {
        JsonRead::Missing => (vec![], None),
        JsonRead::Warn(w) => (vec![], Some(w)),
        JsonRead::Parsed(Value::Array(a)) => (a.iter().filter_map(norm).collect(), None),
        JsonRead::Parsed(_) => (vec![], Some(format!("{label} had unexpected shape (expected JSON array)"))),
    }
}

fn task_history_array(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        Value::Object(o) => {
            let th = ["taskHistory", "history", "items", "entries"]
                .iter()
                .find_map(|k| o.get(*k).filter(|v| !v.is_null()));
            match th {
                Some(Value::Array(a)) => a.clone(),
                _ => vec![],
            }
        }
        _ => vec![],
    }
}

fn read_task_history_map(paths: &[String]) -> HistRead {
    let mut map = HashMap::new();
    let mut warnings = vec![];
    for p in paths {
        let parsed = match read_json(p, TASK_HISTORY_FILE) {
            JsonRead::Missing => continue,
            JsonRead::Warn(w) => {
                warnings.push(w);
                continue;
            }
            JsonRead::Parsed(v) => v,
        };
        for item in task_history_array(&parsed).iter().filter_map(norm_hist) {
            map.entry(item.id.clone()).or_insert(item);
        }
    }
    HistRead { map, warnings }
}

fn read_history_item_file(path: &str, task_id: &str) -> (Option<HistItem>, Option<String>) {
    match read_json(path, HISTORY_ITEM_FILE) {
        JsonRead::Missing => (None, None),
        JsonRead::Warn(w) => (None, Some(w)),
        JsonRead::Parsed(v) => match norm_hist(&v) {
            None => (None, Some(format!("{HISTORY_ITEM_FILE} had unexpected shape (expected JSON object)"))),
            Some(i) if i.id == task_id => (Some(i), None),
            Some(_) => (None, None),
        },
    }
}

fn history_candidates(storage_root: &str) -> Vec<String> {
    vec![
        util::join(storage_root, &["state", TASK_HISTORY_FILE]),
        util::join(storage_root, &[TASK_HISTORY_FILE]),
        util::join(storage_root, &["tasks", HISTORY_INDEX_FILE]),
        util::join(storage_root, &[HISTORY_INDEX_FILE]),
    ]
}

fn load_task_data(task_dir: &str, storage_root: &str, task_id: &str, cached: Option<&HistRead>) -> Data {
    let files = TaskFiles {
        ui: util::join(task_dir, &[UI_MESSAGES_FILE]),
        api: util::join(task_dir, &[API_CONVERSATION_HISTORY_FILE]),
        meta: util::join(task_dir, &[TASK_METADATA_FILE]),
        hist_item: util::join(task_dir, &[HISTORY_ITEM_FILE]),
        hist_candidates: history_candidates(storage_root),
    };
    let (ui, ui_w) = read_array(&files.ui, UI_MESSAGES_FILE, norm_raw);
    let (api, api_w) = read_array(&files.api, API_CONVERSATION_HISTORY_FILE, norm_api);
    let (meta, meta_w) = match read_json(&files.meta, TASK_METADATA_FILE) {
        JsonRead::Missing => (None, None),
        JsonRead::Warn(w) => (None, Some(w)),
        JsonRead::Parsed(v) => (norm_meta(&v), None),
    };
    let (per_item, per_w) = read_history_item_file(&files.hist_item, task_id);
    let fresh;
    let hist_read = match cached {
        Some(c) => c,
        None => {
            fresh = read_task_history_map(&files.hist_candidates);
            &fresh
        }
    };
    let mut warnings: Vec<String> = [ui_w, api_w, meta_w, per_w].into_iter().flatten().collect();
    for w in &hist_read.warnings {
        if !warnings.contains(w) {
            warnings.push(w.clone());
        }
    }
    let hist = per_item.or_else(|| hist_read.map.get(task_id).cloned());
    Data { files, ui, api, meta, hist, warnings }
}

fn load_from_original_path(original: &str, task_id: &str) -> Data {
    let task_dir = if util::extname(original) == ".json" { util::dirname(original) } else { original.to_string() };
    let parent = util::dirname(&task_dir);
    let storage_root = if util::basename(&parent) == "tasks" { util::dirname(&parent) } else { parent };
    load_task_data(&task_dir, &storage_root, task_id, None)
}

// ── Text helpers ─────────────────────────────────────────────────────────────

fn message_text(m: &RawMsg) -> Option<&str> {
    if m.say.as_deref() == Some("reasoning") {
        m.reasoning.as_deref().or(m.text.as_deref())
    } else {
        m.text.as_deref()
    }
}

fn blocks(c: &ApiContent) -> &[Block] {
    match c {
        ApiContent::Blocks(b) => b,
        ApiContent::Str(_) => &[],
    }
}

fn api_message_text(m: &ApiMsg) -> String {
    match &m.content {
        ApiContent::Str(s) => js::trim(s).to_string(),
        ApiContent::Blocks(bs) => {
            let mut parts: Vec<&str> = vec![];
            for b in bs {
                if b.ty == "text" {
                    if let Some(t) = b.text.as_deref().filter(|t| !t.is_empty()) {
                        parts.push(t);
                    }
                }
                if b.ty == "thinking" {
                    if let Some(t) = b.thinking.as_deref().filter(|t| !t.is_empty()) {
                        parts.push(t);
                    }
                }
            }
            js::trim(&parts.join("\n")).to_string()
        }
    }
}

fn tool_result_text(b: &Block) -> String {
    match &b.content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => {
            let mut parts: Vec<&str> = vec![];
            for it in items {
                let Some(r) = it.as_object() else { continue };
                let ty = r.get("type").and_then(|v| v.as_str());
                let text = r.get("text").and_then(|v| v.as_str()).filter(|t| !t.is_empty());
                if let (Some("text"), Some(t)) = (ty, text) {
                    parts.push(t);
                }
            }
            parts.join("\n")
        }
        _ => String::new(),
    }
}

/// tool_use_id -> (text, isError)
fn tool_result_map(msgs: &[ApiMsg]) -> HashMap<String, (String, bool)> {
    let mut m = HashMap::new();
    for msg in msgs {
        for b in blocks(&msg.content) {
            if b.ty != "tool_result" {
                continue;
            }
            let Some(id) = b.tool_use_id.as_ref().filter(|i| !i.is_empty()) else { continue };
            m.insert(id.clone(), (tool_result_text(b), b.is_error == Some(true)));
        }
    }
    m
}

fn strip_env_details(t: &str) -> String {
    let r = crate::re!(r"(?is)<environment_details>.*?</environment_details>").replace_all(t, "");
    js::trim(&r).to_string()
}

fn ts_date(ts: Option<f64>) -> Option<Date> {
    ts.filter(|t| *t != 0.0 && !t.is_nan()).map(Date::from_ms)
}

fn build_api_conversation(msgs: &[ApiMsg], cfg: &Config) -> Vec<Message> {
    let results = tool_result_map(msgs);
    let mut out = vec![];
    for m in msgs {
        let text = if m.role == Role::User { strip_env_details(&api_message_text(m)) } else { api_message_text(m) };
        let mut calls = vec![];
        let has_content = matches!(m.content, ApiContent::Str(_)) || !text.is_empty();
        for b in blocks(&m.content) {
            if b.ty != "tool_use" {
                continue;
            }
            let Some(name) = b.name.as_ref().filter(|n| !n.is_empty()) else { continue };
            let entry = b.id.as_ref().filter(|i| !i.is_empty()).and_then(|i| results.get(i));
            calls.push(ToolCall {
                name: name.clone(),
                id: b.id.clone(),
                arguments: Some(Value::Object(b.input.clone().unwrap_or_default())),
                result: entry.filter(|e| !e.0.is_empty()).map(|e| truncate(&e.0, cfg.mcp.result_chars)),
                success: entry.map(|e| !e.1),
            });
        }
        if !has_content && calls.is_empty() {
            continue;
        }
        if !has_content && blocks(&m.content).iter().all(|b| b.ty == "tool_result") {
            continue;
        }
        let content = if !text.is_empty() {
            text
        } else if !calls.is_empty() {
            format!("[Used tools: {}]", calls.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", "))
        } else {
            String::new()
        };
        if content.is_empty() {
            continue;
        }
        let mut msg = Message::new(m.role, content);
        msg.timestamp = ts_date(m.ts);
        msg.source_id = m.id.clone();
        msg.tool_calls = calls;
        out.push(msg);
    }
    out
}

fn is_api_req_meta(m: &RawMsg) -> bool {
    m.ty == "say" && matches!(m.say.as_deref(), Some("api_req_started") | Some("api_req_finished"))
}

fn parse_json_record(v: Option<&Value>) -> Option<Rec> {
    match v? {
        Value::Object(m) => Some(m.clone()),
        Value::String(s) => match js::parse(s)? {
            Value::Object(m) => Some(m),
            _ => None,
        },
        _ => None,
    }
}

fn preview_value(v: Option<&Value>, max: usize) -> String {
    match v {
        Some(Value::String(s)) => truncate(js::trim(&js::collapse_ws(s)), max),
        Some(Value::Number(n)) => js::num(n.as_f64().unwrap_or(f64::NAN)),
        Some(Value::Bool(b)) => b.to_string(),
        None | Some(Value::Null) => String::new(),
        Some(other) => truncate(js::trim(&js::collapse_ws(&js::stringify(other))), max),
    }
}

fn timestamp_from_value(v: Option<&Value>) -> Option<Date> {
    let n = v?.as_f64()?;
    if !n.is_finite() || n <= 0.0 {
        return None;
    }
    let ms = if n < 10_000_000_000.0 { n * 1000.0 } else { n };
    let d = Date::from_ms(ms);
    d.is_valid().then_some(d)
}

fn role_from_data(d: &Rec) -> Option<Role> {
    match d.get("role").and_then(|v| v.as_str()) {
        Some("user") => Some(Role::User),
        Some("assistant") => Some(Role::Assistant),
        Some("system") => Some(Role::System),
        _ => None,
    }
}

fn kilo_part_content(p: &Rec) -> String {
    let ty = rs(p, "type");
    match ty.as_deref() {
        Some("text") => first_string(p, &["text", "content", "message"]).unwrap_or_default(),
        Some("reasoning") => {
            first_string(p, &["text", "summary", "content"]).map(|t| format!("[reasoning] {t}")).unwrap_or_default()
        }
        Some("tool") => {
            let tool = rs(p, "tool").or_else(|| rs(p, "name")).unwrap_or_else(|| "tool".into());
            let state = rr(p, "state");
            let status = state.and_then(|s| rs(s, "status"));
            let nn = |r: &Rec, a: &str, b: &str| -> Option<Value> {
                r.get(a).filter(|v| !v.is_null()).or_else(|| r.get(b)).cloned()
            };
            let (input, output) = match state {
                Some(s) => (preview_value(s.get("input"), 90), preview_value(nn(s, "output", "error").as_ref(), 120)),
                None => (preview_value(p.get("input"), 90), preview_value(nn(p, "output", "error").as_ref(), 120)),
            };
            let label = match status.as_deref() {
                Some(st) if !st.is_empty() && st != "completed" => format!("[tool:{tool}:{st}]"),
                _ => format!("[tool:{tool}]"),
            };
            [label, input, output].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
        }
        Some("file") => {
            let filename = rs(p, "filename").or_else(|| rs(p, "name")).unwrap_or_default();
            let mime = rs(p, "mime").or_else(|| rs(p, "mediaType"));
            let url = rs(p, "url");
            let descriptor = if !filename.is_empty() {
                filename.clone()
            } else if truthy(&url) {
                url.unwrap()
            } else if truthy(&mime) {
                mime.clone().unwrap()
            } else {
                "attachment".into()
            };
            match mime.filter(|m| !m.is_empty()) {
                Some(m) if !filename.is_empty() => format!("[file] {descriptor} ({m})"),
                _ => format!("[file] {descriptor}"),
            }
        }
        Some("subtask") => {
            let agent = rs(p, "agent").unwrap_or_else(|| "subtask".into());
            let desc = first_string(p, &["description", "prompt", "command"]).unwrap_or_default();
            if desc.is_empty() { format!("[subtask:{agent}]") } else { format!("[subtask:{agent}] {desc}") }
        }
        Some("retry") => {
            let attempt = rn(p, "attempt");
            let msg = rr(p, "error")
                .and_then(|e| first_string(e, &["message", "name", "code"]))
                .or_else(|| rs(p, "error"))
                .unwrap_or_default();
            let prefix = match attempt {
                Some(a) => format!("[retry:{}]", js::num(a)),
                None => "[retry]".into(),
            };
            if msg.is_empty() { prefix } else { format!("{prefix} {msg}") }
        }
        Some(t @ ("patch" | "snapshot" | "agent" | "compaction")) => {
            let preview = first_string(p, &["text", "summary", "content", "diff", "message"])
                .unwrap_or_else(|| preview_value(Some(&Value::Object(p.clone())), 160));
            if preview.is_empty() { String::new() } else { format!("[{t}] {preview}") }
        }
        _ => String::new(),
    }
}

fn add_kilo_tokens(notes: &mut Notes, d: &Rec) {
    let tokens = rr(d, "tokens");
    let usage = rr(d, "usage");
    if tokens.is_none() && usage.is_none() {
        return;
    }
    let pick = |a: Option<&Rec>, ka: &[&str], b: Option<&Rec>, kb: &[&str]| -> f64 {
        a.and_then(|r| ka.iter().find_map(|k| rn(r, k)))
            .or_else(|| b.and_then(|r| kb.iter().find_map(|k| rn(r, k))))
            .unwrap_or(0.0)
    };
    let input = pick(tokens, &["input", "inputTokens"], usage, &["input_tokens", "inputTokens"]);
    let output = pick(tokens, &["output", "outputTokens"], usage, &["output_tokens", "outputTokens"]);
    if input > 0.0 || output > 0.0 {
        let (i, o) = notes.token_usage.unwrap_or((0.0, 0.0));
        notes.token_usage = Some((i + input, o + output));
    }
    let reasoning = pick(tokens, &["reasoning"], usage, &["reasoning_tokens"]);
    if reasoning > 0.0 {
        notes.thinking_tokens = Some(notes.thinking_tokens.unwrap_or(0.0) + reasoning);
    }
    let cache = tokens.and_then(|t| rr(t, "cache"));
    let cache_read = cache
        .and_then(|c| rn(c, "read"))
        .or_else(|| tokens.and_then(|t| rn(t, "cacheRead")))
        .or_else(|| usage.and_then(|u| rn(u, "cache_read_input_tokens")))
        .unwrap_or(0.0);
    let cache_creation = cache
        .and_then(|c| rn(c, "write").or_else(|| rn(c, "creation")))
        .or_else(|| tokens.and_then(|t| rn(t, "cacheWrite")))
        .or_else(|| usage.and_then(|u| rn(u, "cache_creation_input_tokens")))
        .unwrap_or(0.0);
    if cache_read > 0.0 || cache_creation > 0.0 {
        let (c, r) = notes.cache_tokens.unwrap_or((0.0, 0.0));
        notes.cache_tokens = Some((c + cache_creation, r + cache_read));
    }
}

fn add_kilo_reasoning(p: &Rec, reasoning: &mut Vec<String>, max: usize) {
    if reasoning.len() >= max || rs(p, "type").as_deref() != Some("reasoning") {
        return;
    }
    let Some(t) = first_string(p, &["text", "summary", "content"]) else { return };
    if js::len(&t) < 10 {
        return;
    }
    reasoning.push(truncate(js::trim(&t), 200));
}

fn select_columns(cols: &HashSet<String>, preferred: &[&str]) -> String {
    preferred.iter().filter(|c| cols.contains(**c)).copied().collect::<Vec<_>>().join(", ")
}

fn order_by(cols: &HashSet<String>, preferred: &str, fallback: &str) -> String {
    match (cols.contains(preferred), cols.contains(fallback)) {
        (true, true) => format!("{preferred} ASC, {fallback} ASC"),
        (true, false) => format!("{preferred} ASC"),
        (false, true) => format!("{fallback} ASC"),
        _ => "rowid ASC".into(),
    }
}

struct DiscoverySummary {
    row_count: usize,
    first_user: String,
    model: Option<String>,
    first_ts: Option<Date>,
    last_ts: Option<Date>,
}

fn track_range(ts: Option<Date>, first: &mut Option<Date>, last: &mut Option<Date>) {
    if let Some(t) = ts {
        if first.is_none_or(|f| t.0 < f.0) {
            *first = Some(t);
        }
        if last.is_none_or(|l| t.0 > l.0) {
            *last = Some(t);
        }
    }
}

fn kilo_discovery_summary(db: &Connection, s: &KiloSchema, session_id: &str) -> DiscoverySummary {
    let cols = select_columns(&s.message, &["id", "time_created", "data"]);
    let sql = format!(
        "SELECT {cols} FROM message WHERE session_id = ? ORDER BY {}",
        order_by(&s.message, "time_created", "id")
    );
    let Ok(rows) = sqlite::all(db, &sql, &[&session_id]) else {
        return DiscoverySummary { row_count: 0, first_user: String::new(), model: None, first_ts: None, last_ts: None };
    };
    let (mut first_ts, mut last_ts) = (None, None);
    let (mut first_user_id, mut first_asst_id, mut model): (Option<String>, Option<String>, Option<String>) =
        (None, None, None);
    for row in &rows {
        let Some(mid) = rs(row, "id").filter(|i| !i.is_empty()) else { continue };
        let Some(data) = parse_json_record(row.get("data")) else { continue };
        let Some(role) = role_from_data(&data) else { continue };
        track_range(timestamp_from_value(row.get("time_created")), &mut first_ts, &mut last_ts);
        if role == Role::User && first_user_id.is_none() {
            first_user_id = Some(mid.clone());
        }
        if role == Role::Assistant && first_asst_id.is_none() {
            first_asst_id = Some(mid.clone());
            if model.is_none() {
                model = first_string(&data, &["modelID", "modelId", "model", "providerID", "providerId"]);
            }
        }
        if first_user_id.is_some() && first_asst_id.is_some() && model.is_some() {
            break;
        }
    }
    let first_user = first_user_id.map(|id| kilo_parts_content(db, s, &id)).unwrap_or_default();
    DiscoverySummary { row_count: rows.len(), first_user, model, first_ts, last_ts }
}

fn parts_sql(s: &KiloSchema) -> String {
    let cols = select_columns(&s.part, &["id", "message_id", "time_created", "data"]);
    format!("SELECT {cols} FROM part WHERE message_id = ? ORDER BY {}", order_by(&s.part, "time_created", "id"))
}

fn kilo_parts_content(db: &Connection, s: &KiloSchema, message_id: &str) -> String {
    let Ok(rows) = sqlite::all(db, &parts_sql(s), &[&message_id]) else { return String::new() };
    let mut parts = vec![];
    for r in &rows {
        let Some(p) = parse_json_record(r.get("data")) else { continue };
        let c = js::trim(&kilo_part_content(&p)).to_string();
        if !c.is_empty() {
            parts.push(c);
        }
    }
    js::trim(&parts.join("\n")).to_string()
}

fn kilo_read_messages(
    db: &Connection,
    s: &KiloSchema,
    session_id: &str,
    max_reasoning: usize,
) -> Result<(Vec<Message>, Notes, usize), String> {
    let cols = select_columns(&s.message, &["id", "session_id", "time_created", "data"]);
    let sql = format!(
        "SELECT {cols} FROM message WHERE session_id = ? ORDER BY {}",
        order_by(&s.message, "time_created", "id")
    );
    let rows = sqlite::all(db, &sql, &[&session_id])?;
    let psql = parts_sql(s);
    let mut messages = vec![];
    let mut notes = Notes::default();
    let mut reasoning = vec![];
    let (mut first_ts, mut last_ts) = (None, None);
    for row in &rows {
        let Some(mid) = rs(row, "id").filter(|i| !i.is_empty()) else { continue };
        let Some(data) = parse_json_record(row.get("data")) else { continue };
        let Some(role) = role_from_data(&data) else { continue };
        let ts = timestamp_from_value(row.get("time_created"));
        track_range(ts, &mut first_ts, &mut last_ts);
        if role == Role::Assistant && notes.model.is_none() {
            notes.model = first_string(&data, &["modelID", "modelId", "model", "providerID", "providerId"]);
        }
        add_kilo_tokens(&mut notes, &data);
        let prows = sqlite::all(db, &psql, &[&mid])?;
        let mut parts = vec![];
        for pr in &prows {
            let Some(p) = parse_json_record(pr.get("data")) else { continue };
            let c = js::trim(&kilo_part_content(&p)).to_string();
            if !c.is_empty() {
                parts.push(c);
            }
            add_kilo_reasoning(&p, &mut reasoning, max_reasoning);
        }
        let content = js::trim(&parts.join("\n")).to_string();
        if !content.is_empty() {
            let mut m = Message::new(role, content);
            m.timestamp = ts;
            m.source_id = Some(mid);
            messages.push(m);
        }
    }
    notes.reasoning = reasoning;
    if let (Some(f), Some(l)) = (first_ts, last_ts) {
        if l.0 >= f.0 {
            notes.active_time_ms = Some(l.0 - f.0);
        }
    }
    Ok((messages, notes, rows.len()))
}

fn project_worktree(db: &Connection, s: &KiloSchema, project_id: Option<&str>) -> String {
    let Some(pid) = project_id.filter(|p| !p.is_empty()) else { return String::new() };
    if !s.project.contains("id") || !s.project.contains("worktree") {
        return String::new();
    }
    match sqlite::get(db, "SELECT worktree FROM project WHERE id = ?", &[&pid]) {
        Ok(Some(r)) => rs(&r, "worktree").unwrap_or_default(),
        _ => String::new(),
    }
}

fn is_unhelpful_title(title: &str) -> bool {
    let t = js::trim(title);
    t.is_empty() || crate::re!(r"^(?i:new session)(?:$|[^0-9A-Za-z_])").is_match(t)
}

// ── UI conversation ──────────────────────────────────────────────────────────

fn classify_role(m: &RawMsg, seen_api: bool) -> Option<Role> {
    if m.ty == "ask" {
        return match m.ask.as_deref() {
            Some(
                "followup" | "plan_mode_respond" | "act_mode_respond" | "completion_result" | "resume_task"
                | "resume_completed_task" | "mistake_limit_reached" | "api_req_failed" | "new_task" | "condense"
                | "summarize_task" | "report_bug",
            ) => Some(Role::Assistant),
            _ => None,
        };
    }
    if m.ty != "say" {
        return None;
    }
    match m.say.as_deref() {
        Some("task" | "user_feedback" | "user_feedback_diff") => Some(Role::User),
        Some("text") => Some(if seen_api || m.partial.is_some() { Role::Assistant } else { Role::User }),
        Some("completion_result" | "reasoning") => Some(Role::Assistant),
        _ => None,
    }
}

fn first_user_message(msgs: &[RawMsg]) -> String {
    let mut seen = false;
    for m in msgs {
        let role = classify_role(m, seen);
        if is_api_req_meta(m) {
            seen = true;
        }
        if role != Some(Role::User) {
            continue;
        }
        let Some(c) = message_text(m).filter(|c| !c.is_empty()) else { continue };
        let t = js::trim(c);
        if !t.is_empty() {
            return t.to_string();
        }
    }
    String::new()
}

fn build_conversation(msgs: &[RawMsg]) -> Vec<Message> {
    let mut out: Vec<Message> = vec![];
    let mut seen = false;
    // (index, role, kind)
    let mut stream: Option<(usize, Role, String)> = None;
    for m in msgs {
        let role = classify_role(m, seen);
        if is_api_req_meta(m) {
            seen = true;
        }
        let Some(role) = role else { continue };
        let Some(c) = message_text(m).filter(|c| !c.is_empty()) else { continue };
        let text = js::trim(c);
        if text.is_empty() {
            continue;
        }
        let ts = ts_date(m.ts);
        let sub = if m.ty == "ask" { m.ask.as_deref() } else { m.say.as_deref() };
        let kind = format!("{}:{}", m.ty, sub.unwrap_or("undefined"));
        let can_replace = role == Role::Assistant
            && !out.is_empty()
            && stream.as_ref().is_some_and(|(i, r, k)| *i == out.len() - 1 && *r == role && *k == kind);
        let mut msg = Message::new(role, text);
        msg.timestamp = ts;
        if can_replace && m.partial.is_some() {
            *out.last_mut().unwrap() = msg;
        } else {
            out.push(msg);
        }
        if role == Role::Assistant && m.partial == Some(true) {
            stream = Some((out.len() - 1, role, kind));
        } else if m.partial == Some(false) {
            stream = None;
        }
    }
    out
}

// ── Usage ────────────────────────────────────────────────────────────────────

fn ui_usage_json(m: &RawMsg) -> Option<Rec> {
    match js::parse(m.text.as_deref().filter(|t| !t.is_empty())?)? {
        Value::Object(o) => Some(o),
        _ => None,
    }
}

fn token_usage_cline(msgs: &[RawMsg]) -> Notes {
    let mut n = Notes::default();
    let (mut i, mut o, mut cw, mut cr, mut found) = (0.0, 0.0, 0.0, 0.0, false);
    for m in msgs {
        if m.ty != "say" || !matches!(m.say.as_deref(), Some("api_req_started" | "deleted_api_reqs" | "subagent_usage")) {
            continue;
        }
        let Some(p) = ui_usage_json(m) else { continue };
        for (k, acc) in [("tokensIn", &mut i), ("tokensOut", &mut o), ("cacheWrites", &mut cw), ("cacheReads", &mut cr)] {
            if let Some(v) = rn(&p, k) {
                *acc += v;
                found = true;
            }
        }
    }
    if found {
        n.token_usage = Some((i, o));
    }
    if cw > 0.0 || cr > 0.0 {
        n.cache_tokens = Some((cw, cr));
    }
    n
}

fn token_usage_roo(msgs: &[RawMsg]) -> Notes {
    let mut n = Notes::default();
    let (mut inc_i, mut inc_o, mut inc_cw, mut inc_cr) = (0.0, 0.0, 0.0, 0.0);
    let (mut cum_i, mut cum_o, mut cum_cw, mut cum_cr): (Option<f64>, Option<f64>, Option<f64>, Option<f64>) =
        (None, None, None, None);
    let mut found_inc = false;
    let track = |cur: Option<f64>, next: f64| Some(match cur {
        None => next,
        Some(c) => js_max(c, next),
    });
    for m in msgs {
        if m.ty != "say" || !matches!(m.say.as_deref(), Some("api_req_started" | "api_req_finished")) {
            continue;
        }
        let Some(p) = ui_usage_json(m) else { continue };
        if let Some(v) = rn(&p, "totalTokensIn") {
            cum_i = track(cum_i, v);
        }
        if let Some(v) = rn(&p, "totalTokensOut") {
            cum_o = track(cum_o, v);
        }
        if let Some(v) = rn(&p, "totalCacheWrites") {
            cum_cw = track(cum_cw, v);
        }
        if let Some(v) = rn(&p, "totalCacheReads") {
            cum_cr = track(cum_cr, v);
        }
        for (k, acc) in
            [("tokensIn", &mut inc_i), ("tokensOut", &mut inc_o), ("cacheWrites", &mut inc_cw), ("cacheReads", &mut inc_cr)]
        {
            if let Some(v) = rn(&p, k) {
                *acc += v;
                found_inc = true;
            }
        }
    }
    if cum_i.is_some() || cum_o.is_some() {
        n.token_usage = Some((cum_i.unwrap_or(0.0), cum_o.unwrap_or(0.0)));
    } else if found_inc {
        n.token_usage = Some((inc_i, inc_o));
    }
    let creation = cum_cw.unwrap_or(inc_cw);
    let read = cum_cr.unwrap_or(inc_cr);
    if creation > 0.0 || read > 0.0 {
        n.cache_tokens = Some((creation, read));
    }
    n
}

/// `Math.max(a, b)` (NaN-propagating; serde numbers are never NaN, kept for clarity).
fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.max(b) }
}

fn usage_from_history(h: Option<&HistItem>) -> Notes {
    let mut n = Notes::default();
    let Some(h) = h else { return n };
    if h.tokens_in.is_some() || h.tokens_out.is_some() {
        n.token_usage = Some((h.tokens_in.unwrap_or(0.0), h.tokens_out.unwrap_or(0.0)));
    }
    if h.cache_writes.is_some() || h.cache_reads.is_some() {
        n.cache_tokens = Some((h.cache_writes.unwrap_or(0.0), h.cache_reads.unwrap_or(0.0)));
    }
    n
}

fn usage_from_api(msgs: &[ApiMsg]) -> Notes {
    let mut n = Notes::default();
    let (mut i, mut o, mut cr, mut found) = (0.0, 0.0, 0.0, false);
    for m in msgs {
        let Some(metrics) = &m.metrics else { continue };
        let (prompt, completion, cached) = match rr(metrics, "tokens") {
            Some(t) => (rn(t, "prompt"), rn(t, "completion"), rn(t, "cached")),
            None => (rn(metrics, "tokensIn"), rn(metrics, "tokensOut"), rn(metrics, "cacheReads")),
        };
        if let Some(v) = prompt {
            i += v;
            found = true;
        }
        if let Some(v) = completion {
            o += v;
            found = true;
        }
        if let Some(v) = cached {
            cr += v;
        }
    }
    if found {
        n.token_usage = Some((i, o));
    }
    if cr > 0.0 {
        n.cache_tokens = Some((0.0, cr));
    }
    n
}

fn choose_usage(d: &Data, source: &str) -> Notes {
    let h = usage_from_history(d.hist.as_ref());
    if h.token_usage.is_some() || h.cache_tokens.is_some() {
        return h;
    }
    let a = usage_from_api(&d.api);
    if a.token_usage.is_some() || a.cache_tokens.is_some() {
        return a;
    }
    if source == "roo-code" { token_usage_roo(&d.ui) } else { token_usage_cline(&d.ui) }
}

fn ui_reasoning(msgs: &[RawMsg], max: usize) -> Vec<String> {
    let mut out = vec![];
    for m in msgs {
        if out.len() >= max {
            break;
        }
        if m.ty != "say" || m.say.as_deref() != Some("reasoning") {
            continue;
        }
        let Some(c) = message_text(m).filter(|c| !c.is_empty()) else { continue };
        if js::len(c) < 10 {
            continue;
        }
        out.push(truncate(js::trim(c), 200));
    }
    out
}

fn api_reasoning(msgs: &[ApiMsg], max: usize) -> Vec<String> {
    let mut out = vec![];
    for m in msgs {
        if out.len() >= max {
            break;
        }
        let ApiContent::Blocks(bs) = &m.content else { continue };
        if m.role != Role::Assistant {
            continue;
        }
        for b in bs {
            if out.len() >= max {
                break;
            }
            let Some(t) = (if b.ty == "thinking" { b.thinking.as_deref() } else { None }).filter(|t| !t.is_empty())
            else {
                continue;
            };
            if js::len(t) < 10 {
                continue;
            }
            out.push(truncate(js::trim(t), 200));
        }
    }
    out
}

fn is_pending_line(trimmed: &str) -> bool {
    let lower = js::to_lower(trimmed);
    (lower.starts_with("- [ ]") || lower.starts_with("todo:") || lower.contains("next step")) && js::len(trimmed) > 5
}

fn pending_from_ui(msgs: &[RawMsg], max: usize) -> Vec<String> {
    let mut tasks = vec![];
    for m in msgs.iter().rev() {
        if tasks.len() >= max {
            break;
        }
        let is_completion = (m.ty == "say" && matches!(m.say.as_deref(), Some("completion_result" | "text")))
            || (m.ty == "ask" && m.ask.as_deref() == Some("completion_result"));
        if !is_completion {
            continue;
        }
        let Some(text) = m.text.as_deref().filter(|t| !t.is_empty()) else { continue };
        for line in text.split('\n') {
            if tasks.len() >= max {
                break;
            }
            let t = js::trim(line);
            if is_pending_line(t) {
                tasks.push(truncate(t, 200));
            }
        }
        if !tasks.is_empty() {
            break;
        }
    }
    tasks
}

fn pending_lines(text: &str, max: usize) -> Vec<String> {
    let mut tasks = vec![];
    for line in text.split('\n') {
        if tasks.len() >= max {
            break;
        }
        let t = js::trim(line);
        if is_pending_line(t) {
            tasks.push(truncate(t, 200));
        }
    }
    tasks
}

fn pending_from_conversation(msgs: &[Message], max: usize) -> Vec<String> {
    for m in msgs.iter().rev() {
        if m.role != Role::Assistant {
            continue;
        }
        let t = pending_lines(&m.content, max);
        if !t.is_empty() {
            return t;
        }
    }
    vec![]
}

fn first_api_user_message(msgs: &[ApiMsg]) -> String {
    for m in msgs {
        if m.role != Role::User {
            continue;
        }
        let t = api_message_text(m);
        if !t.is_empty() {
            return strip_env_details(&t);
        }
    }
    String::new()
}

/// `resolveModel`: a `??` chain, so an empty string from an earlier source wins.
fn resolve_model(d: &Data) -> Option<String> {
    let from_meta = d
        .meta
        .as_ref()
        .and_then(|m| m.model_usage.as_ref())
        .and_then(|u| u.last())
        .and_then(|last| rs(last, "model_id").or_else(|| rs(last, "modelId")));
    let last_model = |infos: &mut dyn Iterator<Item = Option<&ModelInfo>>| -> Option<String> {
        let mut model = None;
        for mi in infos {
            if let Some(id) = mi.and_then(|m| m.model_id.as_ref()).filter(|i| !i.is_empty()) {
                model = Some(id.clone());
            }
        }
        model
    };
    from_meta
        .or_else(|| d.hist.as_ref().and_then(|h| h.model_id.clone()))
        .or_else(|| last_model(&mut d.api.iter().map(|m| m.model_info.as_ref())))
        .or_else(|| last_model(&mut d.ui.iter().map(|m| m.model_info.as_ref())))
}

// ── cwd ──────────────────────────────────────────────────────────────────────

fn looks_like_path(v: &str) -> bool {
    v.starts_with('/') || v.starts_with("~/") || crate::re!(r"^[A-Za-z]:[\\/]").is_match(v)
}

const CWD_KEYS: &[&str] =
    &["cwd", "cwdOnTaskInitialization", "currentWorkingDirectory", "workingDirectory", "workspacePath", "rootPath", "projectRoot"];

fn find_cwd_in_value(v: &Value, depth: usize) -> Option<String> {
    if depth > 4 {
        return None;
    }
    match v {
        Value::String(s) => cwd_from_text(s),
        Value::Array(a) => a.iter().find_map(|x| find_cwd_in_value(x, depth + 1)),
        Value::Object(o) => {
            for k in CWD_KEYS {
                if let Some(raw) = rs(o, k).filter(|r| !r.is_empty() && looks_like_path(r)) {
                    return Some(raw);
                }
            }
            o.values().find_map(|x| find_cwd_in_value(x, depth + 1))
        }
        _ => None,
    }
}

fn cwd_from_ui_events(msgs: &[RawMsg]) -> Option<String> {
    for m in msgs {
        if !is_api_req_meta(m) {
            continue;
        }
        let Some(t) = m.text.as_deref().filter(|t| !t.is_empty()) else { continue };
        if let Some(c) = js::parse(t).and_then(|v| find_cwd_in_value(&v, 0)) {
            return Some(c);
        }
    }
    None
}

fn cwd_from_text(text: &str) -> Option<String> {
    let patterns = [
        crate::re!(r"(?i)Current Working Directory[\s\x{FEFF}]*\(([^)]+)\)"),
        crate::re!(r"(?i)Current Working Directory[\s\x{FEFF}]*:[\s\x{FEFF}]*([^\n\r]+)"),
        crate::re!(r"(?:^|[^0-9A-Za-z_])(?i:cwd)[\s\x{FEFF}]*[:=][\s\x{FEFF}]*([^\s\x{FEFF}]+)"),
    ];
    for p in patterns {
        if let Some(c) = p.captures(text) {
            let cwd = js::trim(&c[1]);
            if !cwd.is_empty() && looks_like_path(cwd) {
                return Some(cwd.to_string());
            }
        }
    }
    None
}

fn resolve_cwd(d: &Data) -> String {
    let raw = d
        .hist
        .as_ref()
        .and_then(|h| h.cwd_on_init.clone())
        .or_else(|| cwd_from_ui_events(&d.ui))
        .or_else(|| d.api.iter().find_map(|m| cwd_from_text(&api_message_text(m))))
        .unwrap_or_default();
    raw.replace('\\', "/")
}

// ── Tool summaries ───────────────────────────────────────────────────────────

fn input_str(input: &Rec, k: &str) -> String {
    rs(input, k).unwrap_or_default()
}

fn tool_file_path(input: &Rec) -> String {
    ["path", "file_path", "filePath"].iter().map(|k| input_str(input, k)).find(|s| !s.is_empty()).unwrap_or_default()
}

fn is_write_tool_name(name: &str) -> bool {
    let n = js::to_lower(name);
    ["write", "edit", "replace", "apply", "diff", "patch"].iter().any(|k| n.contains(k))
}

fn head80(r: Option<&(String, bool)>) -> Option<String> {
    r.map(|(t, _)| js::slice(t, 0, Some(80)))
}

fn add_tool_summary(col: &mut Collector, name: &str, input: &Rec, result: Option<&(String, bool)>, cfg: &Config) {
    let text = result.map(|r| r.0.as_str());
    let is_error = result.is_some_and(|r| r.1);
    let fp = tool_file_path(input);
    match name {
        "execute_command" => {
            let cmd = [input_str(input, "command"), input_str(input, "cmd")].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
            let data = SampleData::Shell {
                command: cmd.clone(),
                exit_code: None,
                stdout_tail: text.filter(|t| !t.is_empty()).map(|t| truncate(t, cfg.shell.max_chars)),
                errored: is_error,
                error_message: is_error.then(|| truncate(text.unwrap_or(""), cfg.shell.max_chars)),
            };
            col.add(name, shell_summary(&cmd, text), AddOpts { data: Some(data), is_error, ..Default::default() });
        }
        "read_file" => {
            let s = with_result(&file_summary("read", &fp, None, false), head80(result).as_deref());
            let data = SampleData::Read { file_path: fp.clone(), line_start: None, line_end: None };
            col.add(name, s, AddOpts { data: Some(data), file_path: Some(fp), is_write: false, is_error });
        }
        "write_to_file" => {
            let s = with_result(&file_summary("write", &fp, None, true), head80(result).as_deref());
            let data = SampleData::Write {
                file_path: fp.clone(),
                is_new_file: Some(true),
                diff: None,
                diff_stats: None,
                error_message: None,
            };
            col.add(name, s, AddOpts { data: Some(data), file_path: Some(fp), is_write: true, is_error });
        }
        "replace_in_file" | "apply_diff" => {
            let s = with_result(&file_summary("edit", &fp, None, false), head80(result).as_deref());
            let data = SampleData::Edit { file_path: fp.clone(), diff: None, diff_stats: None, error_message: None };
            col.add(name, s, AddOpts { data: Some(data), file_path: Some(fp), is_write: true, is_error });
        }
        "search_files" => {
            let pattern = ["regex", "pattern", "query"].iter().map(|k| input_str(input, k)).find(|s| !s.is_empty()).unwrap_or_default();
            let s = with_result(&grep_summary(&pattern, Some(&fp)), head80(result).as_deref());
            let data = SampleData::Grep {
                pattern,
                target_path: if fp.is_empty() { None } else { Some(fp) },
                match_count: None,
            };
            col.add(name, s, AddOpts { data: Some(data), is_error, ..Default::default() });
        }
        "list_files" | "list_code_definition_names" => {
            let target = [fp, input_str(input, "recursive")].into_iter().find(|s| !s.is_empty()).unwrap_or_else(|| ".".into());
            let s = with_result(&glob_summary(&target), head80(result).as_deref());
            let data = SampleData::Glob { pattern: target, result_count: None };
            col.add(name, s, AddOpts { data: Some(data), is_error, ..Default::default() });
        }
        _ => {
            let args = truncate(&js::stringify(&Value::Object(input.clone())), cfg.mcp.param_chars);
            let s = mcp_summary(name, &args, head80(result).as_deref());
            let data = SampleData::Mcp {
                tool_name: name.to_string(),
                params: if args.is_empty() { None } else { Some(args) },
                result: text.filter(|t| !t.is_empty()).map(|t| js::slice(t, 0, Some(cfg.mcp.result_chars as i64))),
            };
            col.add(name, s, AddOpts { data: Some(data), is_error, ..Default::default() });
        }
    }
}

fn first_xml_tag(text: &str, tag: &str) -> Option<String> {
    let re = match tag {
        "tool_name" => crate::re!(r"(?is)<tool_name>(.*?)</tool_name>"),
        "path" => crate::re!(r"(?is)<path>(.*?)</path>"),
        "file_path" => crate::re!(r"(?is)<file_path>(.*?)</file_path>"),
        _ => return None,
    };
    re.captures(text).map(|c| js::trim(&c[1]).to_string())
}

/// (toolName, filePath) from a JSON UI tool record.
fn json_ui_tool_record(text: &str) -> Option<(Option<String>, String)> {
    let t = js::trim(text);
    if !t.starts_with('{') {
        return None;
    }
    let Value::Object(p) = js::parse(t)? else { return None };
    let name = ["tool", "toolName", "tool_name", "name"].iter().find_map(|k| rs(&p, k));
    let fp = tool_file_path(&p);
    if !truthy(&name) && fp.is_empty() {
        return None;
    }
    Some((name, fp))
}

fn add_ui_tool_summaries(msgs: &[RawMsg], col: &mut Collector) -> bool {
    let mut added = false;
    for m in msgs {
        let Some(text) = m.text.as_deref().filter(|t| !t.is_empty()) else { continue };
        let is_req = (m.ty == "ask" && m.ask.as_deref() == Some("tool")) || (m.ty == "say" && m.say.as_deref() == Some("tool"));
        if !is_req {
            continue;
        }
        let rec = json_ui_tool_record(text);
        let tool_name: Option<String> = rec
            .as_ref()
            .and_then(|r| r.0.clone())
            .or_else(|| first_xml_tag(text, "tool_name"))
            .or_else(|| crate::re!(r"<((?i:[a-z])(?i:[0-9a-z_-])*)>").captures(text).map(|c| c[1].to_string()));
        let file_path: Option<String> = match &rec {
            Some(r) => Some(r.1.clone()),
            None => first_xml_tag(text, "path").or_else(|| first_xml_tag(text, "file_path")),
        };
        if !truthy(&tool_name) && !truthy(&file_path) {
            continue;
        }
        let fp_truthy = truthy(&file_path);
        let summary = format!(
            "requested {}{}",
            tool_name.as_deref().unwrap_or("tool"),
            if fp_truthy { format!(" {}", file_path.as_deref().unwrap()) } else { String::new() }
        );
        let category = match &tool_name {
            Some(n) if !n.is_empty() => format!("ui:{n}"),
            _ => "ui:tool".into(),
        };
        let is_write = fp_truthy && is_write_tool_name(tool_name.as_deref().unwrap_or(text));
        col.add(&category, summary, AddOpts { data: None, file_path, is_write, is_error: false });
        added = true;
    }
    added
}

fn add_metadata_files(meta: Option<&TaskMeta>, col: &mut Collector) {
    let Some(files) = meta.and_then(|m| m.files_in_context.as_ref()) else { return };
    for item in files {
        let Some(fp) = rs(item, "path").filter(|p| !p.is_empty()) else { continue };
        let source = rs(item, "record_source");
        let edited = matches!(source.as_deref(), Some("cline_edited" | "user_edited"))
            || rn(item, "cline_edit_date").is_some()
            || rn(item, "user_edit_date").is_some();
        if edited {
            col.track_file(&fp);
        }
    }
}

fn extract_tool_data(d: &Data, cfg: &Config) -> (Vec<ToolSummary>, Vec<String>, Vec<String>) {
    let mut col = Collector::new(cfg);
    let results = tool_result_map(&d.api);
    let empty = Rec::new();
    for m in &d.api {
        for b in blocks(&m.content) {
            if b.ty != "tool_use" {
                continue;
            }
            let Some(name) = b.name.as_deref().filter(|n| !n.is_empty()) else { continue };
            let r = b.id.as_ref().filter(|i| !i.is_empty()).and_then(|i| results.get(i));
            add_tool_summary(&mut col, name, b.input.as_ref().unwrap_or(&empty), r, cfg);
        }
    }
    let ui_only = add_ui_tool_summaries(&d.ui, &mut col);
    add_metadata_files(d.meta.as_ref(), &mut col);
    let warnings = if ui_only && d.api.is_empty() {
        vec!["UI-only tool records are approval/status records; tool results may be incomplete.".to_string()]
    } else {
        vec![]
    };
    (col.summaries(), col.files_modified(), warnings)
}

// ── Discovery ────────────────────────────────────────────────────────────────

fn companion_stats(f: &TaskFiles) -> Vec<(String, f64, Date, Date)> {
    let mut out = vec![];
    for p in [&f.ui, &f.api, &f.meta, &f.hist_item] {
        if !util::exists(p) {
            continue;
        }
        if let Ok(md) = std::fs::metadata(p) {
            out.push((p.clone(), md.len() as f64, util::birthtime(&md), util::mtime(&md)));
        }
    }
    out
}

fn message_timestamps(d: &Data) -> Vec<f64> {
    let mut v: Vec<f64> = d.ui.iter().filter_map(|m| m.ts).collect();
    v.extend(d.api.iter().filter_map(|m| m.ts));
    if let Some(ts) = d.hist.as_ref().and_then(|h| h.ts) {
        v.push(ts);
    }
    v
}

fn js_min(v: impl Iterator<Item = f64>) -> f64 {
    v.fold(f64::INFINITY, |a, b| if a.is_nan() || b.is_nan() { f64::NAN } else { a.min(b) })
}
fn js_max_all(v: impl Iterator<Item = f64>) -> f64 {
    v.fold(f64::NEG_INFINITY, |a, b| if a.is_nan() || b.is_nan() { f64::NAN } else { a.max(b) })
}

fn parse_for_source(filter: &str) -> Vec<Session> {
    let entries = discover_task_dirs(Some(filter));
    let mut cache: HashMap<String, HistRead> = HashMap::new();
    let mut out = vec![];
    for e in entries {
        let key = util::resolve(&e.storage_root);
        let hist = cache.entry(key).or_insert_with(|| read_task_history_map(&history_candidates(&e.storage_root))).clone();
        let d = load_task_data(&e.task_dir, &e.storage_root, &e.task_id, Some(&hist));
        if d.ui.is_empty() && d.api.is_empty() && d.hist.is_none() {
            continue;
        }
        let mut first = first_user_message(&d.ui);
        if first.is_empty() {
            first = first_api_user_message(&d.api);
        }
        if first.is_empty() {
            first = d.hist.as_ref().and_then(|h| h.task.clone()).unwrap_or_default();
        }
        let summary = util::clean_summary(&first, 50);
        if summary.is_empty() {
            continue;
        }
        let stats = companion_stats(&d.files);
        if stats.is_empty() {
            continue;
        }
        let ts = message_timestamps(&d);
        let (created, updated) = if !ts.is_empty() {
            (Date::from_ms(js_min(ts.iter().copied())), Date::from_ms(js_max_all(ts.iter().copied())))
        } else {
            (
                Date::from_ms(js_min(stats.iter().map(|s| s.2 .0))),
                Date::from_ms(js_max_all(stats.iter().map(|s| s.3 .0))),
            )
        };
        let cwd = resolve_cwd(&d);
        let model = resolve_model(&d).filter(|m| !m.is_empty());
        let mut s = Session::new(e.source);
        s.order = TASK_ORDER;
        s.id = e.task_id.clone();
        s.repo = if cwd.is_empty() { None } else { Some(util::repo_from_cwd(&cwd)) };
        s.cwd = cwd;
        s.model = model;
        s.lines = if !d.ui.is_empty() { d.ui.len() } else { d.api.len() } as f64;
        s.bytes = stats.iter().map(|s| s.1).sum();
        s.created_at = created;
        s.updated_at = updated;
        s.original_path = stats[0].0.clone();
        s.summary = Some(summary);
        out.push(s);
    }
    util::sort_by_updated_desc(&mut out);
    out
}

/// Insertion-ordered map with JS `Map.set` semantics (replacing keeps the original position).
struct OrderedSessions {
    list: Vec<Session>,
    idx: HashMap<String, usize>,
}

impl OrderedSessions {
    fn new() -> Self {
        OrderedSessions { list: vec![], idx: HashMap::new() }
    }
    fn set_if_newer(&mut self, s: Session) {
        match self.idx.get(&s.id) {
            Some(&i) => {
                if self.list[i].updated_at.0 < s.updated_at.0 {
                    self.list[i] = s;
                }
            }
            None => {
                self.idx.insert(s.id.clone(), self.list.len());
                self.list.push(s);
            }
        }
    }
    fn into_sorted(self) -> Vec<Session> {
        let mut v = self.list;
        util::sort_by_updated_desc(&mut v);
        v
    }
}

fn parse_kilo_db_sessions() -> Vec<Session> {
    let mut map = OrderedSessions::new();
    for db_path in kilo_db_candidates().into_iter().filter(|p| util::exists(p)) {
        let Some(db) = sqlite::open_ro(&db_path) else { continue };
        let schema = inspect_schema(&db);
        if !schema.supported {
            warn_kilo(&db_path, &schema.warnings);
            continue;
        }
        let Ok(md) = std::fs::metadata(&db_path) else { continue };
        let cols = select_columns(
            &schema.session,
            &["id", "project_id", "slug", "directory", "title", "version", "time_created", "time_updated"],
        );
        let sort = if schema.session.contains("time_updated") { "time_updated" } else { "id" };
        let Ok(rows) = sqlite::all(&db, &format!("SELECT {cols} FROM session ORDER BY {sort} DESC"), &[]) else { continue };
        for row in rows {
            let Some(id) = rs(&row, "id").filter(|i| !i.is_empty()) else { continue };
            let sum = kilo_discovery_summary(&db, &schema, &id);
            if sum.row_count == 0 {
                continue;
            }
            let title = rs(&row, "title").unwrap_or_default();
            let slug = rs(&row, "slug").unwrap_or_default();
            let source_text = if is_unhelpful_title(&title) {
                if sum.first_user.is_empty() { slug.clone() } else { sum.first_user.clone() }
            } else {
                title.clone()
            };
            let pick = [&source_text, &slug, &sum.first_user].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_default();
            let summary = util::clean_summary(&pick, 50);
            if summary.is_empty() {
                continue;
            }
            let project_id = rs(&row, "project_id");
            let cwd = rs(&row, "directory")
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| project_worktree(&db, &schema, project_id.as_deref()));
            let mut s = Session::new("kilo-code");
            s.order = KILO_DB_ORDER;
            s.id = id;
            s.repo = Some(util::repo_from_cwd(&cwd));
            s.cwd = cwd;
            s.lines = sum.row_count as f64;
            s.bytes = md.len() as f64;
            s.created_at =
                timestamp_from_value(row.get("time_created")).or(sum.first_ts).unwrap_or_else(|| util::birthtime(&md));
            s.updated_at =
                timestamp_from_value(row.get("time_updated")).or(sum.last_ts).unwrap_or_else(|| util::mtime(&md));
            s.original_path = db_path.clone();
            s.summary = Some(summary);
            s.model = sum.model;
            map.set_if_newer(s);
        }
    }
    map.into_sorted()
}

// ── Context ──────────────────────────────────────────────────────────────────

fn extract_shared(session: &Session, cfg: &Config) -> Result<Context, String> {
    let d = load_from_original_path(&session.original_path, &session.id);
    let ui_conv = build_conversation(&d.ui);
    let api_conv = build_api_conversation(&d.api, cfg);
    let all_is_api = ui_conv.is_empty();
    let all = if all_is_api { &api_conv } else { &ui_conv };
    let recent = util::tail_slice(all, cfg.recent_messages).to_vec();
    let mut notes = choose_usage(&d, &session.source);
    let model = resolve_model(&d).filter(|m| !m.is_empty());
    if model.is_some() {
        notes.model = model.clone();
    }
    let maxh = cfg.thinking.max_highlights;
    let mut reasoning = ui_reasoning(&d.ui, maxh);
    if reasoning.is_empty() {
        reasoning = api_reasoning(&d.api, maxh);
    }
    notes.reasoning = reasoning;
    let max_pending = cfg.pending_tasks.max_tasks;
    let from_ui = pending_from_ui(&d.ui, max_pending);
    let from_all = if !from_ui.is_empty() { from_ui } else { pending_from_conversation(all, max_pending) };
    let pending = if !from_all.is_empty() || all_is_api { from_all } else { pending_from_conversation(&api_conv, max_pending) };
    let (tools, files, tool_warnings) = extract_tool_data(&d, cfg);
    let mut warnings: Vec<String> = vec![];
    for w in d.warnings.iter().chain(tool_warnings.iter()) {
        if !warnings.contains(w) {
            warnings.push(w.clone());
        }
    }
    notes.fidelity_warnings = warnings;
    let cwd = resolve_cwd(&d);
    let cwd = if cwd.is_empty() { session.cwd.clone() } else { cwd };
    let mut s = session.clone();
    if !cwd.is_empty() {
        s.repo = Some(session.repo.clone().filter(|r| !r.is_empty()).unwrap_or_else(|| util::repo_from_cwd(&cwd)));
        s.cwd = cwd;
    }
    if model.is_some() {
        s.model = model;
    }
    let md = markdown::generate(&s, &recent, &files, &pending, &tools, Some(&notes), cfg, &[])?;
    Ok(Context {
        session: s,
        recent_messages: recent,
        files_modified: files,
        pending_tasks: pending,
        tool_summaries: tools,
        notes: Some(notes),
        timeline: vec![],
        markdown: md,
    })
}

fn is_kilo_db_session(s: &Session) -> bool {
    s.source == "kilo-code" && util::basename(&util::dirname(&util::dirname(&s.original_path))) != "tasks"
}

fn empty_kilo_context(session: &Session, cfg: &Config, warnings: Vec<String>) -> Result<Context, String> {
    let notes = Notes {
        raw_access: Some(RawAccess { kind: "sqlite", path: session.original_path.clone(), redacted: false }),
        fidelity_warnings: warnings,
        ..Default::default()
    };
    let md = markdown::generate(session, &[], &[], &[], &[], Some(&notes), cfg, &[])?;
    Ok(Context {
        session: session.clone(),
        recent_messages: vec![],
        files_modified: vec![],
        pending_tasks: vec![],
        tool_summaries: vec![],
        notes: Some(notes),
        timeline: vec![],
        markdown: md,
    })
}

fn extract_kilo_db(session: &Session, cfg: &Config) -> Result<Context, String> {
    let Some(db) = sqlite::open_ro(&session.original_path) else {
        return empty_kilo_context(
            session,
            cfg,
            vec![format!("Kilo SQLite database could not be opened: {}", session.original_path)],
        );
    };
    let schema = inspect_schema(&db);
    if !schema.supported {
        warn_kilo(&session.original_path, &schema.warnings);
        return empty_kilo_context(session, cfg, schema.warnings);
    }
    let attempt = || -> Result<Context, String> {
        let (messages, mut notes, row_count) =
            kilo_read_messages(&db, &schema, &session.id, cfg.thinking.max_highlights)?;
        notes.raw_access = Some(RawAccess { kind: "sqlite", path: session.original_path.clone(), redacted: false });
        if row_count == 0 {
            notes.fidelity_warnings = vec![format!("Kilo SQLite session \"{}\" has no readable message rows.", session.id)];
        }
        let recent = util::tail_slice(&messages, cfg.recent_messages).to_vec();
        let mut s = session.clone();
        if notes.model.as_ref().is_some_and(|m| !m.is_empty()) {
            s.model = notes.model.clone();
        }
        let md = markdown::generate(&s, &recent, &[], &[], &[], Some(&notes), cfg, &[])?;
        Ok(Context {
            session: s,
            recent_messages: recent,
            files_modified: vec![],
            pending_tasks: vec![],
            tool_summaries: vec![],
            notes: Some(notes),
            timeline: vec![],
            markdown: md,
        })
    };
    match attempt() {
        Ok(c) => Ok(c),
        Err(_) => empty_kilo_context(
            session,
            cfg,
            vec![format!("Kilo SQLite session \"{}\" could not be extracted without losing fidelity.", session.id)],
        ),
    }
}

// ── Public API ───────────────────────────────────────────────────────────────

pub fn parse_cline(_o: &ParseOptions) -> Vec<Session> {
    parse_for_source("cline")
}

pub fn extract_cline(s: &Session, c: &Config) -> Result<Context, String> {
    extract_shared(s, c)
}

pub fn parse_roo_code(_o: &ParseOptions) -> Vec<Session> {
    parse_for_source("roo-code")
}

pub fn extract_roo_code(s: &Session, c: &Config) -> Result<Context, String> {
    extract_shared(s, c)
}

pub fn parse_kilo_code(_o: &ParseOptions) -> Vec<Session> {
    let mut map = OrderedSessions::new();
    for s in parse_kilo_db_sessions() {
        map.set_if_newer(s);
    }
    for s in parse_for_source("kilo-code") {
        map.set_if_newer(s);
    }
    map.into_sorted()
}

pub fn extract_kilo_code(s: &Session, c: &Config) -> Result<Context, String> {
    if is_kilo_db_session(s) {
        return extract_kilo_db(s, c);
    }
    extract_shared(s, c)
}
