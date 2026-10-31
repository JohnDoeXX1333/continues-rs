//! Qwen Code (src/parsers/qwen-code.ts): projects/*/chats/*.jsonl with uuid/parentUuid chains.

use crate::config::Config;
use crate::js;
use crate::markdown;
use crate::summarizer::{self, truncate, AddOpts, Collector};
use crate::types::*;
use crate::util::{self, Flow};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

const ORDER: &[&str] =
    &["id", "source", "cwd", "repo", "branch", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "summary", "model"];

fn configured_dir(v: Option<String>) -> Option<String> {
    let v = v.filter(|x| !x.is_empty())?;
    if v == "~" {
        return Some(util::home_str());
    }
    if let Some(rest) = v.strip_prefix("~/").or_else(|| v.strip_prefix("~\\")) {
        return Some(util::join(&util::home_str(), &[rest]));
    }
    Some(if v.starts_with('/') { v } else { util::resolve(&v) })
}

pub fn base_dir() -> String {
    if let Some(d) = configured_dir(std::env::var("QWEN_RUNTIME_DIR").ok()) {
        return d;
    }
    if let Some(h) = configured_dir(std::env::var("QWEN_HOME").ok()) {
        return if util::basename(&h) == ".qwen" { h } else { util::join(&h, &[".qwen"]) };
    }
    util::join(&util::home_str(), &[".qwen"])
}

fn get_str<'a>(v: Option<&'a Value>, k: &str) -> Option<&'a str> {
    v.filter(|x| x.is_object() || x.is_array()).and_then(|x| x.get(k)).and_then(|s| s.as_str())
}

fn stringify_value(v: Option<&Value>) -> Option<String> {
    match v {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(x @ (Value::Number(_) | Value::Bool(_))) => Some(js_string(x)),
        Some(x) => Some(js::stringify(x)),
    }
}

fn opt_ok(v: &Value, k: &str, pred: impl Fn(&Value) -> bool) -> bool {
    v.get(k).is_none_or(pred)
}

fn part_valid(p: &Value) -> bool {
    p.is_object()
        && opt_ok(p, "text", |x| x.is_string())
        && opt_ok(p, "thought", |x| x.is_boolean())
        && opt_ok(p, "functionCall", |fc| fc.is_object() && fc.get("name").is_some_and(|n| n.is_string()) && opt_ok(fc, "args", |a| a.is_object()))
        && opt_ok(p, "functionResponse", |fr| {
            fr.is_object()
                && fr.get("name").is_some_and(|n| n.is_string())
                && opt_ok(fr, "response", |r| r.is_object() && opt_ok(r, "output", |x| x.is_string()) && opt_ok(r, "status", |x| x.is_string()))
        })
}

fn file_diff_valid(d: &Value) -> bool {
    opt_ok(d, "fileName", |x| x.is_string())
        && opt_ok(d, "fileDiff", |x| x.is_string())
        && opt_ok(d, "originalContent", |x| x.is_string() || x.is_null())
        && opt_ok(d, "diffStat", |s| s.is_object() && opt_ok(s, "model_added_lines", |x| x.is_number()) && opt_ok(s, "model_removed_lines", |x| x.is_number()))
        && opt_ok(d, "type", |x| x.is_string())
}

/// `QwenChatRecordSchema.safeParse`
fn record_valid(r: &Value) -> bool {
    if !r.is_object() {
        return false;
    }
    let s = |k: &str| r.get(k).is_some_and(|x| x.is_string());
    s("uuid")
        && matches!(r.get("parentUuid"), Some(Value::String(_)) | Some(Value::Null))
        && s("sessionId")
        && s("timestamp")
        && matches!(r.get("type").and_then(|t| t.as_str()), Some("user" | "assistant" | "tool_result" | "system"))
        && s("cwd")
        && ["subtype", "version", "gitBranch", "model"].iter().all(|k| opt_ok(r, k, |x| x.is_string()))
        && opt_ok(r, "message", |m| m.is_object() && opt_ok(m, "role", |x| x.is_string()) && opt_ok(m, "parts", |p| p.as_array().is_some_and(|a| a.iter().all(part_valid))))
        && opt_ok(r, "usageMetadata", |u| {
            u.is_object()
                && ["promptTokenCount", "candidatesTokenCount", "totalTokenCount", "cachedContentTokenCount", "thoughtsTokenCount"].iter().all(|k| opt_ok(u, k, |x| x.is_number()))
        })
        && opt_ok(r, "toolCallResult", |t| {
            t.is_object()
                && opt_ok(t, "displayName", |x| x.is_string())
                && opt_ok(t, "status", |x| x.is_string())
                && opt_ok(t, "resultDisplay", |d| d.is_string() || (d.is_object() && (file_diff_valid(d) || true)))
        })
        && opt_ok(r, "systemPayload", |x| x.is_object())
}

/// `splitJsonObjects`: top-level `{...}` chunks of a line, tracking strings and escapes.
fn split_json_objects(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = vec![];
    let mut cursor = 0;
    while cursor < chars.len() {
        let mut start: Option<usize> = None;
        let mut depth = 0i64;
        let mut in_str = false;
        let mut esc = false;
        let mut closed: Option<usize> = None;
        let mut i = cursor;
        while i < chars.len() {
            let c = chars[i];
            if start.is_none() {
                if c != '{' {
                    i += 1;
                    continue;
                }
                start = Some(i);
            }
            if in_str {
                if esc {
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == '"' {
                    in_str = false;
                }
                i += 1;
                continue;
            }
            match c {
                '"' => in_str = true,
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        closed = Some(i);
                        out.push(chars[start.unwrap()..=i].iter().collect());
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        if let Some(c) = closed {
            cursor = c + 1;
            continue;
        }
        match start {
            None => break,
            Some(s) => cursor = s + 1,
        }
    }
    out
}

fn read_records(path: &str) -> Vec<Value> {
    let mut out = vec![];
    util::scan_lines(path, None, |line, _| {
        for chunk in split_json_objects(line) {
            if let Ok(v) = serde_json::from_str::<Value>(&chunk) {
                if record_valid(&v) {
                    out.push(v);
                }
            }
        }
        Flow::Continue
    });
    out
}

fn parts(r: &Value) -> Vec<Value> {
    r.get("message").and_then(|m| m.get("parts")).and_then(|p| p.as_array()).cloned().unwrap_or_default()
}

fn text_from_parts(parts: &[Value]) -> String {
    parts
        .iter()
        .filter(|p| js::truthy(p.get("text")) && !js::truthy(p.get("thought")))
        .map(|p| p["text"].as_str().unwrap().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

fn thoughts_from_parts(parts: &[Value]) -> Vec<String> {
    parts.iter().filter(|p| js::truthy(p.get("text")) && js::truthy(p.get("thought"))).map(|p| p["text"].as_str().unwrap().to_string()).collect()
}

fn ty(r: &Value) -> &str {
    r.get("type").and_then(|t| t.as_str()).unwrap_or("")
}

fn sval<'a>(r: &'a Value, k: &str) -> Option<&'a str> {
    r.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty())
}

pub fn parse(_o: &ParseOptions) -> Vec<Session> {
    let proj = util::join(&base_dir(), &["projects"]);
    if !util::exists(&proj) {
        return vec![];
    }
    let mut files = vec![];
    for pd in util::list_subdirectories(&proj) {
        let chats = util::join(&pd, &["chats"]);
        let Some(entries) = util::read_dir_sorted(&chats) else { continue };
        for e in entries {
            let n = e.file_name().to_string_lossy().to_string();
            if e.file_type().map(|t| t.is_file()).unwrap_or(false) && n.ends_with(".jsonl") {
                files.push(util::join(&chats, &[&n]));
            }
        }
    }
    let mut out = vec![];
    for f in files {
        let Ok(md) = std::fs::metadata(&f) else { continue };
        let (mut sid, mut cwd, mut branch, mut model) = (String::new(), String::new(), None::<String>, None::<String>);
        let (mut first_user, mut custom_title): (Option<String>, Option<String>) = (None, None);
        let (mut first_ts, mut last_ts): (Option<String>, Option<String>) = (None, None);
        let mut line_count = 0usize;
        util::scan_lines(&f, None, |line, idx| {
            line_count = idx + 1;
            if js::trim(line).is_empty() {
                return Flow::Continue;
            }
            for chunk in split_json_objects(line) {
                let Ok(r) = serde_json::from_str::<Value>(&chunk) else { continue };
                if !record_valid(&r) {
                    continue;
                }
                if sid.is_empty() {
                    if let Some(s) = sval(&r, "sessionId") {
                        sid = s.to_string();
                    }
                }
                if cwd.is_empty() {
                    if let Some(s) = sval(&r, "cwd") {
                        cwd = s.to_string();
                    }
                }
                if branch.is_none() {
                    branch = sval(&r, "gitBranch").map(String::from);
                }
                if model.is_none() {
                    model = sval(&r, "model").map(String::from);
                }
                if first_ts.is_none() {
                    first_ts = sval(&r, "timestamp").map(String::from);
                }
                if let Some(t) = sval(&r, "timestamp") {
                    last_ts = Some(t.to_string());
                }
                if ty(&r) == "user" && first_user.as_deref().unwrap_or("").is_empty() {
                    first_user = Some(text_from_parts(&parts(&r)));
                }
                if ty(&r) == "system" && sval(&r, "subtype") == Some("custom_title") {
                    if let Some(t) = get_str(r.get("systemPayload"), "customTitle") {
                        custom_title = Some(t.to_string());
                    }
                }
            }
            Flow::Continue
        });
        if sid.is_empty() {
            continue;
        }
        let mtime = util::mtime(&md);
        let pt = |t: &Option<String>| match t {
            Some(s) => {
                let d = js::parse_date(s);
                if d.is_valid() { d } else { mtime }
            }
            None => mtime,
        };
        let summary = util::clean_summary(custom_title.as_deref().or(first_user.as_deref()).unwrap_or(""), 50);
        let mut s = Session::new("qwen-code");
        s.order = ORDER;
        s.id = sid;
        s.repo = Some(util::repo_from_cwd(&cwd));
        s.cwd = cwd;
        s.branch = branch;
        s.lines = line_count as f64;
        s.bytes = md.len() as f64;
        s.created_at = pt(&first_ts);
        s.updated_at = pt(&last_ts);
        s.original_path = f.clone();
        s.summary = Some(summary).filter(|x| !x.is_empty());
        s.model = model;
        out.push(s);
    }
    let mut out: Vec<Session> = out.into_iter().filter(|s| s.summary.is_some()).collect();
    util::sort_by_updated_desc(&mut out);
    out
}

// ── Tool data ─────────────────────────────────────────────────────────────────

#[derive(Clone)]
struct Resp {
    name: String,
    output: Option<String>,
    status: Option<String>,
}

fn call_id(v: Option<&Value>) -> Option<String> {
    ["id", "callId", "call_id", "toolCallId"].iter().find_map(|k| get_str(v, k).map(String::from))
}

fn resp_output(p: &Value) -> Option<String> {
    let r = p.get("functionResponse").and_then(|f| f.get("response"));
    get_str(r, "output").map(String::from).or_else(|| stringify_value(r.filter(|x| x.is_object()).and_then(|x| x.get("result")))).or_else(|| stringify_value(r.filter(|x| x.is_object()).and_then(|x| x.get("content"))))
}

fn resp_status(p: &Value) -> Option<String> {
    get_str(p.get("functionResponse").and_then(|f| f.get("response")), "status").map(String::from)
}

fn resp_call_id(p: &Value) -> Option<String> {
    call_id(p.get("functionResponse")).or_else(|| call_id(p.get("functionResponse").and_then(|f| f.get("response"))))
}

fn key(parent: &str, name: &str) -> String {
    format!("{parent}\u{0}{name}")
}

fn is_err(status: Option<&str>) -> bool {
    status.filter(|s| !s.is_empty()).is_some_and(|s| !["ok", "success", "completed"].contains(&js::to_lower(s).as_str()))
}

fn is_file_diff(rd: Option<&Value>) -> bool {
    rd.is_some_and(|d| (d.is_object() || d.is_array()) && (d.get("fileName").is_some() || d.get("fileDiff").is_some()))
}

#[derive(Clone)]
struct ParentCall {
    name: String,
    category: Option<&'static str>,
    file_path: Option<String>,
    call_id: Option<String>,
}

fn tool_file_path(args: Option<&Value>) -> Option<String> {
    ["file_path", "path", "filePath"].iter().find_map(|k| get_str(args, k).map(String::from))
}

fn tool_data(records: &[Value], cfg: &Config) -> (Vec<ToolSummary>, Vec<String>) {
    let mut c = Collector::new(cfg);
    let mut by_call: HashMap<String, Resp> = Default::default();
    let mut by_parent_name: HashMap<String, Vec<Resp>> = Default::default();
    for r in records {
        if ty(r) != "tool_result" || !js::truthy(r.get("parentUuid")) {
            continue;
        }
        let Some(ps) = r.get("message").and_then(|m| m.get("parts")).and_then(|p| p.as_array()) else { continue };
        let parent = r["parentUuid"].as_str().unwrap();
        for p in ps {
            let Some(name) = p.get("functionResponse").and_then(|f| f.get("name")).and_then(|n| n.as_str()).filter(|n| !n.is_empty()) else { continue };
            let resp = Resp { name: name.to_string(), output: resp_output(p), status: resp_status(p) };
            let cid = resp_call_id(p).or_else(|| call_id(r.get("toolCallResult")));
            if let Some(id) = cid {
                by_call.insert(id, resp.clone());
            }
            by_parent_name.entry(key(parent, name)).or_default().push(resp);
        }
    }
    let mut calls_by_parent: HashMap<String, Vec<ParentCall>> = Default::default();
    for r in records {
        if ty(r) != "assistant" {
            continue;
        }
        let ps = parts(r);
        let calls: Vec<ParentCall> = ps
            .iter()
            .filter_map(|p| p.get("functionCall"))
            .map(|fc| {
                let name = fc["name"].as_str().unwrap_or("").to_string();
                ParentCall { category: classify_tool_name(&name), file_path: tool_file_path(fc.get("args")), call_id: call_id(Some(fc)), name }
            })
            .collect();
        if !calls.is_empty() {
            calls_by_parent.entry(r["uuid"].as_str().unwrap().to_string()).or_default().extend(calls);
        }
    }
    let mut confirmed_ids: HashSet<String> = Default::default();
    let mut confirmed_parent: HashSet<String> = Default::default();
    for r in records {
        if ty(r) != "tool_result" || !js::truthy(r.get("parentUuid")) || !js::truthy(r.get("toolCallResult")) {
            continue;
        }
        let tcr = &r["toolCallResult"];
        if is_err(tcr.get("status").and_then(|s| s.as_str())) || !is_file_diff(tcr.get("resultDisplay")) {
            continue;
        }
        if let Some(id) = call_id(Some(tcr)) {
            confirmed_ids.insert(id);
        }
        if let Some(dn) = tcr.get("displayName").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
            let parent = r["parentUuid"].as_str().unwrap();
            confirmed_parent.insert(key(parent, dn));
            if let Some(cat) = classify_tool_name(dn) {
                confirmed_parent.insert(key(parent, cat));
            }
        }
    }
    for r in records {
        if ty(r) == "assistant" {
            let ps = parts(r);
            if r.get("message").and_then(|m| m.get("parts")).is_some() {
                let mut counts: HashMap<String, usize> = Default::default();
                for p in &ps {
                    if let Some(n) = p.get("functionCall").and_then(|f| f.get("name")).and_then(|n| n.as_str()).filter(|n| !n.is_empty()) {
                        *counts.entry(n.to_string()).or_default() += 1;
                    }
                }
                let uuid = r["uuid"].as_str().unwrap();
                for p in &ps {
                    let Some(fc) = p.get("functionCall") else { continue };
                    let name = fc["name"].as_str().unwrap_or("").to_string();
                    let Some(cat) = classify_tool_name(&name) else { continue };
                    let args = fc.get("args");
                    let cid = call_id(Some(fc));
                    let dup = counts.get(&name).copied().unwrap_or(0) > 1;
                    if cat == "write" || cat == "edit" {
                        let confirmed = cid.as_ref().is_some_and(|i| confirmed_ids.contains(i))
                            || (!dup && (confirmed_parent.contains(&key(uuid, &name)) || confirmed_parent.contains(&key(uuid, cat))));
                        if confirmed {
                            continue;
                        }
                    }
                    let fp = tool_file_path(args).unwrap_or_default();
                    let inline: Option<Resp> = {
                        let mut found = None;
                        if let Some(id) = &cid {
                            for q in &ps {
                                if q.get("functionResponse").is_some_and(|f| !f.is_null()) && resp_call_id(q).as_ref() == Some(id) {
                                    found = Some(Resp { name: q["functionResponse"]["name"].as_str().unwrap_or("").to_string(), output: resp_output(q), status: resp_status(q) });
                                    break;
                                }
                            }
                        }
                        if found.is_none() && !dup {
                            if let Some(q) = ps.iter().find(|q| q.get("functionResponse").and_then(|f| f.get("name")).and_then(|n| n.as_str()) == Some(name.as_str())) {
                                found = Some(Resp { name: name.clone(), output: resp_output(q), status: resp_status(q) });
                            }
                        }
                        found
                    };
                    let external: Option<Resp> = {
                        let by = cid.as_ref().and_then(|id| by_call.get(id)).cloned();
                        if by.is_some() {
                            by
                        } else if dup {
                            None
                        } else {
                            let v = by_parent_name.get(&key(uuid, &name)).cloned().unwrap_or_default();
                            if v.len() == 1 { v.into_iter().next() } else { None }
                        }
                    };
                    let result = inline.as_ref().and_then(|x| x.output.clone()).or_else(|| external.as_ref().and_then(|x| x.output.clone()));
                    let status = inline.as_ref().and_then(|x| x.status.clone()).or_else(|| external.as_ref().and_then(|x| x.status.clone()));
                    let is_error = is_err(status.as_deref());
                    let res = result.as_deref();
                    let gs = |k: &str| get_str(args, k).map(String::from);
                    match cat {
                        "shell" => {
                            let cmd = gs("command").or_else(|| gs("cmd")).unwrap_or_default();
                            c.add(&name, summarizer::shell_summary(&cmd, res), AddOpts { data: Some(SampleData::Shell { command: cmd, exit_code: None, stdout_tail: res.filter(|r| !r.is_empty()).map(|r| js::slice(r, -500, None)), errored: false, error_message: None }), is_error, ..Default::default() });
                        }
                        "write" => c.add(&name, summarizer::file_summary("write", &fp, None, false), AddOpts { data: Some(SampleData::Write { file_path: fp.clone(), is_new_file: None, diff: None, diff_stats: None, error_message: None }), file_path: Some(fp.clone()), is_write: true, is_error }),
                        "read" => c.add(&name, summarizer::file_summary("read", &fp, None, false), AddOpts { data: Some(SampleData::Read { file_path: fp.clone(), line_start: None, line_end: None }), file_path: Some(fp.clone()), is_error, ..Default::default() }),
                        "edit" => c.add(&name, summarizer::file_summary("edit", &fp, None, false), AddOpts { data: Some(SampleData::Edit { file_path: fp.clone(), diff: None, diff_stats: None, error_message: None }), file_path: Some(fp.clone()), is_write: true, is_error }),
                        "grep" => {
                            let p = gs("pattern").or_else(|| gs("query")).unwrap_or_default();
                            c.add(&name, format!("grep \"{}\"", truncate(&p, 40)), AddOpts { data: Some(SampleData::Grep { pattern: p, target_path: Some(fp.clone()).filter(|f| !f.is_empty()), match_count: None }), is_error, ..Default::default() });
                        }
                        "glob" => {
                            let p = gs("pattern").unwrap_or_else(|| fp.clone());
                            c.add(&name, format!("glob {}", truncate(&p, 50)), AddOpts { data: Some(SampleData::Glob { pattern: p, result_count: None }), is_error, ..Default::default() });
                        }
                        "search" => {
                            let q = gs("query").unwrap_or_default();
                            c.add(&name, format!("search \"{}\"", truncate(&q, 50)), AddOpts { data: Some(SampleData::Search { query: q, result_count: None, result_preview: None }), is_error, ..Default::default() });
                        }
                        "fetch" => {
                            let u = gs("url").unwrap_or_default();
                            c.add(&name, format!("fetch {}", truncate(&u, 60)), AddOpts { data: Some(SampleData::Fetch { url: u, result_preview: res.filter(|r| !r.is_empty()).map(|r| js::head(r, 100)) }), is_error, ..Default::default() });
                        }
                        "task" => {
                            let d = gs("description").or_else(|| gs("prompt")).unwrap_or_default();
                            let at = gs("subagent_type").filter(|x| !x.is_empty());
                            let suffix = at.as_ref().map(|t| format!(" ({t})")).unwrap_or_default();
                            c.add(&name, format!("task \"{}\"{suffix}", truncate(&d, 60)), AddOpts { data: Some(SampleData::Task { description: d, agent_type: at, result_summary: None }), is_error, ..Default::default() });
                        }
                        "ask" => {
                            let q = truncate(&gs("question").or_else(|| gs("prompt")).unwrap_or_default(), 80);
                            c.add(&name, format!("ask: \"{q}\""), AddOpts { data: Some(SampleData::Ask { question: q }), is_error, ..Default::default() });
                        }
                        _ => {
                            let a = args.map(|v| js::head(&js::stringify(v), 100)).unwrap_or_default();
                            c.add(&name, summarizer::mcp_summary(&name, &a, res), AddOpts { data: Some(SampleData::Mcp { tool_name: name.clone(), params: Some(a.clone()).filter(|x| !x.is_empty()), result: res.filter(|r| !r.is_empty()).map(|r| js::head(r, 100)) }), is_error, ..Default::default() });
                        }
                    }
                }
            }
        }
        if ty(r) == "tool_result" && js::truthy(r.get("toolCallResult")) {
            let tcr = &r["toolCallResult"];
            let is_error = is_err(tcr.get("status").and_then(|s| s.as_str()));
            let rd = tcr.get("resultDisplay");
            if !is_file_diff(rd) {
                continue;
            }
            let rd = rd.unwrap();
            let response = call_id(Some(tcr)).and_then(|id| by_call.get(&id).cloned());
            let result_dn = tcr.get("displayName").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from);
            let lookup = result_dn.clone().or_else(|| response.as_ref().map(|r| r.name.clone()));
            let parent_call = (|| {
                let parent = r.get("parentUuid").and_then(|p| p.as_str()).filter(|s| !s.is_empty())?;
                let calls = calls_by_parent.get(parent).filter(|c| !c.is_empty())?;
                if let Some(rid) = call_id(Some(tcr)) {
                    if let Some(c) = calls.iter().find(|c| c.call_id.as_deref() == Some(rid.as_str())) {
                        return Some(c.clone());
                    }
                }
                let dn = lookup.clone().filter(|s| !s.is_empty())?;
                let by_name: Vec<&ParentCall> = calls.iter().filter(|c| c.name == dn).collect();
                if by_name.len() == 1 {
                    return Some(by_name[0].clone());
                }
                let dc = classify_tool_name(&dn);
                let by_cat: Vec<&ParentCall> = calls.iter().filter(|c| c.category == dc).collect();
                if by_cat.len() == 1 { Some(by_cat[0].clone()) } else { None }
            })();
            let display = result_dn.or_else(|| parent_call.as_ref().map(|p| p.name.clone())).or_else(|| response.as_ref().map(|r| r.name.clone()));
            let Some(display) = display.filter(|d| !d.is_empty()) else { continue };
            let fp = get_str(Some(rd), "filePath").map(String::from).or_else(|| parent_call.as_ref().and_then(|p| p.file_path.clone())).or_else(|| rd.get("fileName").filter(|v| !v.is_null()).map(js_string)).unwrap_or_default();
            let ds = if let Some(st) = rd.get("diffStat").filter(|v| js::truthy(Some(v))) {
                let g = |k: &str| st.get(k).filter(|v| !v.is_null()).and_then(|v| v.as_f64()).unwrap_or(0.0);
                Some((g("model_added_lines"), g("model_removed_lines")))
            } else if let Some(fd) = rd.get("fileDiff").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                let lines: Vec<&str> = fd.split('\n').collect();
                Some((
                    lines.iter().filter(|l| l.starts_with('+') && !l.starts_with("+++")).count() as f64,
                    lines.iter().filter(|l| l.starts_with('-') && !l.starts_with("---")).count() as f64,
                ))
            } else {
                None
            };
            let is_new = rd.get("originalContent").is_some_and(|v| v.is_null())
                || ["create", "new", "new_file"].contains(&js::to_lower(get_str(Some(rd), "type").unwrap_or("")).as_str());
            let cat = classify_tool_name(&display).or(parent_call.as_ref().and_then(|p| p.category));
            let diff = rd.get("fileDiff").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from);
            if is_new || cat == Some("write") {
                c.add(&display, summarizer::file_summary("write", &fp, ds, is_new), AddOpts { data: Some(SampleData::Write { file_path: fp.clone(), is_new_file: Some(is_new), diff, diff_stats: ds, error_message: None }), file_path: Some(fp.clone()), is_write: true, is_error });
            } else {
                c.add(&display, summarizer::file_summary("edit", &fp, ds, false), AddOpts { data: Some(SampleData::Edit { file_path: fp.clone(), diff, diff_stats: ds, error_message: None }), file_path: Some(fp.clone()), is_write: true, is_error });
            }
        }
    }
    (c.summaries(), c.files_modified())
}

fn notes_for(records: &[Value]) -> Notes {
    let mut n = Notes::default();
    let mut reasoning = vec![];
    let mut usage: Option<(f64, f64)> = None;
    for r in records {
        if ty(r) != "assistant" {
            continue;
        }
        if n.model.is_none() {
            n.model = sval(r, "model").map(String::from);
        }
        if r.get("message").and_then(|m| m.get("parts")).is_some() && reasoning.len() < 5 {
            for t in thoughts_from_parts(&parts(r)) {
                if reasoning.len() >= 5 {
                    break;
                }
                if js::len(&t) > 10 {
                    reasoning.push(truncate(&t, 200));
                }
            }
        }
        if let Some(u) = r.get("usageMetadata").filter(|v| js::truthy(Some(v))) {
            let g = |k: &str| u.get(k).and_then(|v| v.as_f64()).filter(|v| !v.is_nan()).unwrap_or(0.0);
            let e = usage.get_or_insert((0.0, 0.0));
            e.0 += g("promptTokenCount");
            e.1 += g("candidatesTokenCount");
            if g("cachedContentTokenCount") != 0.0 {
                n.cache_tokens.get_or_insert((0.0, 0.0)).1 += g("cachedContentTokenCount");
            }
            if g("thoughtsTokenCount") != 0.0 {
                n.thinking_tokens = Some(n.thinking_tokens.unwrap_or(0.0) + g("thoughtsTokenCount"));
            }
        }
    }
    n.token_usage = usage;
    n.reasoning = reasoning;
    n
}

fn aggregate(group: &[Value]) -> Value {
    let mut base = group[0].clone();
    for r in &group[1..] {
        if let Some(m) = r.get("message").filter(|m| js::truthy(Some(m))) {
            let role = base.get("message").and_then(|bm| bm.get("role")).filter(|v| !v.is_null()).cloned().or_else(|| m.get("role").cloned());
            let mut ps = base.get("message").and_then(|bm| bm.get("parts")).and_then(|p| p.as_array()).cloned().unwrap_or_default();
            ps.extend(m.get("parts").and_then(|p| p.as_array()).cloned().unwrap_or_default());
            let mut msg = Map::new();
            msg.insert("role".into(), role.unwrap_or(Value::Null));
            msg.insert("parts".into(), Value::Array(ps));
            base["message"] = Value::Object(msg);
        }
        if let Some(u) = r.get("usageMetadata").filter(|v| js::truthy(Some(v))) {
            base["usageMetadata"] = u.clone();
        }
        if js::truthy(r.get("toolCallResult")) && !js::truthy(base.get("toolCallResult")) {
            base["toolCallResult"] = r["toolCallResult"].clone();
        }
        if js::truthy(r.get("model")) && !js::truthy(base.get("model")) {
            base["model"] = r["model"].clone();
        }
        let (rt, bt) = (r["timestamp"].as_str().unwrap_or(""), base["timestamp"].as_str().unwrap_or(""));
        if js::units(rt) > js::units(bt) {
            base["timestamp"] = Value::String(rt.to_string());
        }
    }
    base
}

fn main_path(records: &[Value]) -> Vec<Value> {
    if records.is_empty() {
        return vec![];
    }
    let mut order: Vec<String> = vec![];
    let mut groups: HashMap<String, Vec<Value>> = Default::default();
    for r in records {
        let u = r["uuid"].as_str().unwrap().to_string();
        if !groups.contains_key(&u) {
            order.push(u.clone());
        }
        groups.entry(u).or_default().push(r.clone());
    }
    let aggregated: Vec<Value> = order.iter().map(|u| aggregate(&groups[u])).collect();
    let by: HashMap<String, &Value> = aggregated.iter().map(|r| (r["uuid"].as_str().unwrap().to_string(), r)).collect();
    let start = records.iter().rev().find(|r| r.get("isSidechain") != Some(&Value::Bool(true))).or(records.last()).map(|r| r["uuid"].as_str().unwrap().to_string());
    let Some(start) = start else { return aggregated };
    let mut path: Vec<Value> = vec![];
    let mut visited = HashSet::new();
    let mut cur = by.get(&start).copied();
    let mut broken = false;
    while let Some(c) = cur {
        let u = c["uuid"].as_str().unwrap().to_string();
        if !visited.insert(u) {
            broken = true;
            break;
        }
        path.insert(0, c.clone());
        let Some(p) = c.get("parentUuid").and_then(|p| p.as_str()).filter(|s| !s.is_empty()) else { break };
        match by.get(p) {
            Some(n) => cur = Some(*n),
            None => {
                broken = true;
                break;
            }
        }
    }
    if broken || path.is_empty() { aggregated } else { path }
}

pub fn extract(session: &Session, cfg: &Config) -> Result<Context, String> {
    let records = read_records(&session.original_path);
    let (tools, files) = tool_data(&records, cfg);
    let notes = notes_for(&records);
    let mp = main_path(&records);
    let msgs: Vec<&Value> = mp.iter().filter(|r| ty(r) == "user" || ty(r) == "assistant").collect();
    let mut recent = vec![];
    let mut pending: Vec<String> = vec![];
    for r in util::tail_slice(&msgs, cfg.recent_messages * 2) {
        let ps = parts(r);
        if ty(r) == "assistant" && r.get("message").and_then(|m| m.get("parts")).is_some() && pending.len() < 5 {
            for t in thoughts_from_parts(&ps) {
                if pending.len() >= 5 {
                    break;
                }
                let l = js::to_lower(&t);
                if l.contains("todo") || l.contains("next") || l.contains("remaining") || l.contains("need to") {
                    pending.push(truncate(&t, 200));
                }
            }
        }
        let text = text_from_parts(&ps);
        if text.is_empty() {
            continue;
        }
        let mut m = Message::new(if ty(r) == "user" { Role::User } else { Role::Assistant }, text);
        m.timestamp = Some(js::date_from_value(r.get("timestamp")));
        recent.push(m);
    }
    let trimmed = util::tail_slice(&recent, cfg.recent_messages).to_vec();
    let md = markdown::generate(session, &trimmed, &files, &pending, &tools, Some(&notes), cfg, &[])?;
    let mut s = session.clone();
    if let Some(m) = &notes.model {
        s.model = Some(m.clone());
    }
    Ok(Context { session: s, recent_messages: trimmed, files_modified: files, pending_tasks: pending, tool_summaries: tools, notes: Some(notes), timeline: vec![], markdown: md })
}
