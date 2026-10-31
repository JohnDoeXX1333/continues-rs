//! GitHub Copilot CLI (src/parsers/copilot.ts): session-state/<id>/{workspace.yaml, events.jsonl}.

use crate::config::Config;
use crate::js;
use crate::markdown;
use crate::summarizer::{self, truncate, AddOpts, Collector};
use crate::types::*;
use crate::util::{self, Flow};
use serde_json::{Map, Value};

const ORDER: &[&str] =
    &["id", "source", "cwd", "repo", "branch", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "summary", "model"];
const MAX_SCAN: usize = 1024 * 1024;

fn root() -> String {
    match std::env::var("COPILOT_HOME").ok().map(|v| js::trim(&v).to_string()).filter(|v| !v.is_empty()) {
        Some(h) => h,
        None => util::join(&util::home_str(), &[".copilot"]),
    }
}

fn opt_str(v: Option<&Value>) -> Option<String> {
    v.and_then(|x| x.as_str()).filter(|s| !s.is_empty()).map(String::from)
}

fn extract_model(events: &str) -> Option<String> {
    let (mut selected, mut latest) = (None, None);
    util::scan_jsonl(events, Some(MAX_SCAN), |e, _| {
        let d = e.get("data");
        if let Some(s) = d.and_then(|d| d.get("selectedModel")).filter(|v| js::truthy(Some(v))) {
            selected = Some(js_string(s));
            return Flow::Stop;
        }
        if let Some(c) = d.and_then(|d| d.get("currentModel")).filter(|v| js::truthy(Some(v))) {
            latest = Some(js_string(c));
        }
        Flow::Continue
    });
    selected.or(latest)
}

fn last_event_timestamp(events: &str, size: f64) -> Option<js::Date> {
    if size > MAX_SCAN as f64 {
        return None;
    }
    let mut last = None;
    util::scan_jsonl(events, Some(MAX_SCAN), |e, _| {
        if let Some(t) = e.get("timestamp").filter(|v| js::truthy(Some(v))) {
            let d = js::date_from_value(Some(t));
            if d.is_valid() {
                last = Some(d);
            }
        }
        Flow::Continue
    });
    last
}

pub fn parse(_o: &ParseOptions) -> Vec<Session> {
    let dir = util::join(&root(), &["session-state"]);
    if !util::exists(&dir) {
        return vec![];
    }
    let mut out = vec![];
    for sd in util::list_subdirectories(&dir) {
        let wp = util::join(&sd, &["workspace.yaml"]);
        if !util::exists(&wp) {
            continue;
        }
        let Some(ws) = util::read_text(&wp).and_then(|t| crate::config::parse_yaml(&t)) else { continue };
        if ws.is_null() {
            continue;
        }
        let ep = util::join(&sd, &["events.jsonl"]);
        let has_events = util::exists(&ep);
        let (lines, bytes) = if has_events { util::file_stats(&ep) } else { (0.0, 0.0) };
        let model = if has_events { extract_model(&ep) } else { None };
        let last = if has_events { last_event_timestamp(&ep, bytes) } else { None };
        let mut summary = ws.get("summary").filter(|v| js::truthy(Some(v))).map(js_string).unwrap_or_default();
        if summary.starts_with('|') {
            let s = summary.strip_prefix('|').unwrap();
            let s = s.strip_prefix('\n').unwrap_or(s);
            summary = s.split('\n').next().unwrap_or("").to_string();
        }
        let mut s = Session::new("copilot");
        s.order = ORDER;
        s.id = ws.get("id").map(js_string).unwrap_or_default();
        s.cwd = ws.get("cwd").map(js_string).unwrap_or_default();
        s.repo = ws.get("repository").filter(|v| !v.is_null()).map(js_string);
        s.branch = ws.get("branch").filter(|v| !v.is_null()).map(js_string);
        s.lines = lines;
        s.bytes = bytes;
        s.created_at = js::date_from_value(ws.get("created_at"));
        s.updated_at = last.unwrap_or_else(|| js::date_from_value(ws.get("updated_at")));
        s.original_path = sd.clone();
        s.summary = Some(js::head(&summary, 60));
        s.model = model;
        out.push(s);
    }
    let mut out: Vec<Session> = out.into_iter().filter(|s| s.bytes > 0.0).collect();
    util::sort_by_updated_desc(&mut out);
    out
}

fn norm_args(v: Option<&Value>) -> Map<String, Value> {
    match v {
        Some(Value::Object(o)) => o.clone(),
        _ => Map::new(),
    }
}

fn tool_args(t: &Value) -> Map<String, Value> {
    let mut m = norm_args(t.get("args"));
    for (k, v) in norm_args(t.get("arguments")) {
        m.insert(k, v);
    }
    m
}

fn copilot_result(r: Option<&Value>) -> (Option<String>, Option<String>) {
    match r {
        Some(Value::String(s)) => (Some(s.clone()), None),
        Some(Value::Object(o)) => {
            let content = opt_str(o.get("content"));
            let detailed = opt_str(o.get("detailedContent"));
            let contents = match o.get("contents") {
                Some(Value::Array(a)) => {
                    let parts: Vec<String> = a.iter().filter_map(|i| i.as_object().and_then(|o| opt_str(o.get("text")))).collect();
                    (!parts.is_empty()).then(|| parts.join("\n"))
                }
                _ => None,
            };
            (content.or(contents.clone()), detailed.or(contents))
        }
        _ => (None, None),
    }
}

fn stable(v: &Value) -> String {
    match v {
        Value::Array(a) => format!("[{}]", a.iter().map(stable).collect::<Vec<_>>().join(",")),
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort();
            format!("{{{}}}", keys.iter().map(|k| format!("{}:{}", js::quote(k), stable(&o[*k]))).collect::<Vec<_>>().join(","))
        }
        other => js::stringify(other),
    }
}

struct Inv {
    name: String,
    args: Map<String, Value>,
    order: usize,
    text: Option<String>,
    detail: Option<String>,
    success: Option<bool>,
}

fn merge_invocations(events: &[Value]) -> Vec<Inv> {
    let mut planned: Vec<Inv> = vec![];
    let mut starts: std::collections::HashMap<String, (String, Map<String, Value>)> = Default::default();
    let mut exec_only: Vec<Inv> = vec![];
    let mut order = 0;
    for e in events {
        let ty = e.get("type").and_then(|t| t.as_str());
        let d = e.get("data");
        if ty == Some("assistant.message") {
            if let Some(Value::Array(reqs)) = d.and_then(|d| d.get("toolRequests")).filter(|v| js::truthy(Some(v))) {
                for t in reqs {
                    planned.push(Inv { name: t.get("name").filter(|v| js::truthy(Some(v))).map(js_string).unwrap_or_else(|| "unknown".into()), args: tool_args(t), order, text: None, detail: None, success: None });
                    order += 1;
                }
            }
            continue;
        }
        if ty == Some("tool.execution_start") {
            let (Some(id), Some(name)) = (opt_str(d.and_then(|d| d.get("toolCallId"))), opt_str(d.and_then(|d| d.get("toolName")))) else { continue };
            starts.insert(id, (name, norm_args(d.and_then(|d| d.get("arguments")))));
            continue;
        }
        if ty != Some("tool.execution_complete") {
            continue;
        }
        let Some(id) = opt_str(d.and_then(|d| d.get("toolCallId"))) else { continue };
        let Some((name, args)) = starts.get(&id).cloned() else { continue };
        let (text, detail) = copilot_result(d.and_then(|d| d.get("result")));
        let success = d.and_then(|d| d.get("success")).and_then(|v| v.as_bool());
        let actual = Inv { name, args, order, text, detail, success };
        order += 1;
        let key = stable(&Value::Object(actual.args.clone()));
        let idx = planned
            .iter()
            .position(|c| c.text.is_none() && c.name == actual.name && stable(&Value::Object(c.args.clone())) == key)
            .or_else(|| planned.iter().position(|c| c.text.is_none() && c.name == actual.name));
        match idx {
            Some(i) => {
                let m = &mut planned[i];
                m.success = actual.success;
                m.text = actual.text;
                m.detail = actual.detail;
                if m.args.is_empty() && !actual.args.is_empty() {
                    m.args = actual.args;
                }
            }
            None => exec_only.push(actual),
        }
    }
    let mut all: Vec<Inv> = planned.into_iter().chain(exec_only).collect();
    all.sort_by_key(|i| i.order);
    all
}

fn file_path(a: &Map<String, Value>) -> String {
    opt_str(a.get("path")).or_else(|| opt_str(a.get("file_path"))).unwrap_or_default()
}

fn s_or(a: &Map<String, Value>, keys: &[&str]) -> String {
    let v = Value::Object(a.clone());
    first_truthy(Some(&v), keys)
}

fn tool_summaries(events: &[Value], cfg: &Config) -> (Vec<ToolSummary>, Vec<String>) {
    let mut c = Collector::new(cfg);
    for inv in merge_invocations(events) {
        let Some(cat) = classify_tool_name(&inv.name) else { continue };
        let fp = file_path(&inv.args);
        let output = inv.text.clone().filter(|t| !t.is_empty()).or_else(|| inv.detail.clone()).unwrap_or_default();
        let exit = summarizer::extract_exit_code(inv.detail.as_deref().filter(|d| !d.is_empty()).or(inv.text.as_deref()));
        let errored = inv.success == Some(false) || exit.is_some_and(|e| e != 0.0);
        let text = inv.text.as_deref().filter(|t| !t.is_empty());
        let err_msg = (errored && !output.is_empty()).then(|| truncate(&output, 200));
        let a = &inv.args;
        let data = match cat {
            "shell" => SampleData::Shell { command: s_or(a, &["command", "cmd"]), exit_code: exit, stdout_tail: text.map(|t| truncate(t, 500)), errored, error_message: err_msg },
            "read" => SampleData::Read { file_path: fp.clone(), line_start: None, line_end: None },
            "write" => SampleData::Write { file_path: fp.clone(), is_new_file: None, diff: None, diff_stats: None, error_message: err_msg },
            "edit" => SampleData::Edit { file_path: fp.clone(), diff: None, diff_stats: None, error_message: err_msg },
            "grep" => SampleData::Grep { pattern: s_or(a, &["pattern", "query"]), target_path: Some(fp.clone()).filter(|f| !f.is_empty()), match_count: None },
            "glob" => SampleData::Glob { pattern: { let p = s_or(a, &["pattern"]); if p.is_empty() { fp.clone() } else { p } }, result_count: None },
            "search" => SampleData::Search { query: s_or(a, &["query"]), result_count: None, result_preview: text.map(|t| truncate(t, 100)) },
            "fetch" => SampleData::Fetch { url: s_or(a, &["url"]), result_preview: text.map(|t| truncate(t, 100)) },
            "task" => SampleData::Task { description: s_or(a, &["description"]), agent_type: None, result_summary: text.map(|t| truncate(t, 100)) },
            "ask" => SampleData::Ask { question: js::head(&s_or(a, &["question"]), 80) },
            _ => SampleData::Mcp {
                tool_name: inv.name.clone(),
                params: (!a.is_empty()).then(|| js::head(&js::stringify(&Value::Object(a.clone())), 100)),
                result: text.map(|t| truncate(t, 100)),
            },
        };
        let summary = match cat {
            "shell" => summarizer::shell_summary(&s_or(a, &["command", "cmd"]), text),
            "read" => summarizer::file_summary("read", &fp, None, false),
            "write" => summarizer::with_result(&summarizer::file_summary("write", &fp, None, false), text),
            "edit" => summarizer::with_result(&summarizer::file_summary("edit", &fp, None, false), text),
            "grep" => summarizer::with_result(&summarizer::grep_summary(&s_or(a, &["pattern", "query"]), Some(&fp).filter(|f| !f.is_empty()).map(|x| x.as_str())), text),
            "glob" => summarizer::with_result(&summarizer::glob_summary(&{ let p = s_or(a, &["pattern"]); if p.is_empty() { fp.clone() } else { p } }), text),
            "search" => summarizer::with_result(&summarizer::search_summary(&s_or(a, &["query"])), text),
            "fetch" => summarizer::with_result(&summarizer::fetch_summary(&s_or(a, &["url"])), text),
            "task" => summarizer::with_result(&format!("task \"{}\"", truncate(&s_or(a, &["description"]), 60)), text),
            "ask" => {
                let q = if let SampleData::Ask { question } = &data { question.clone() } else { String::new() };
                format!("ask \"{}\"", truncate(&q, 80))
            }
            _ => {
                let args = if a.is_empty() { String::new() } else { js::head(&js::stringify(&Value::Object(a.clone())), 100) };
                summarizer::mcp_summary(&inv.name, &args, text)
            }
        };
        let is_error = inv.success == Some(false) || matches!(&data, SampleData::Shell { errored: true, .. });
        c.add(
            &inv.name,
            summary,
            AddOpts { data: Some(data), file_path: Some(fp.clone()).filter(|f| !f.is_empty()), is_write: (cat == "write" || cat == "edit") && !fp.is_empty(), is_error },
        );
    }
    (c.summaries(), c.files_modified())
}

pub fn extract(session: &Session, cfg: &Config) -> Result<Context, String> {
    let events = util::read_jsonl(&util::join(&session.original_path, &["events.jsonl"]));
    if events.iter().any(|e| e.is_null()) {
        return Err("Cannot read properties of null (reading 'type')".into());
    }
    let mut recent: Vec<Message> = vec![];
    let ts = |e: &Value| Some(js::date_from_value(e.get("timestamp")));
    let pid = |e: &Value| e.get("parentId").filter(|v| !v.is_null()).map(js_string);
    for e in &events {
        let d = e.get("data");
        match e.get("type").and_then(|t| t.as_str()) {
            Some("user.message") => {
                let c = first_truthy(d, &["content", "transformedContent"]);
                if !c.is_empty() {
                    let mut m = Message::new(Role::User, c);
                    m.timestamp = ts(e);
                    m.source_id = e.get("id").map(js_string);
                    m.source_parent_id = pid(e);
                    recent.push(m);
                }
            }
            Some("assistant.message") => {
                let content = d.and_then(|d| d.get("content")).filter(|v| js::truthy(Some(v)));
                let reqs: Vec<Value> = d.and_then(|d| d.get("toolRequests")).filter(|v| js::truthy(Some(v))).and_then(|v| v.as_array()).cloned().unwrap_or_default();
                let text = match content {
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(other) => Some(js::stringify(other)),
                    None if !reqs.is_empty() => Some(format!("[Used tools: {}]", reqs.iter().map(|t| t.get("name").map(js_string).unwrap_or_else(|| "undefined".into())).collect::<Vec<_>>().join(", "))),
                    None => None,
                };
                if let Some(t) = text {
                    let mut m = Message::new(Role::Assistant, t);
                    m.timestamp = ts(e);
                    m.source_id = e.get("id").map(js_string);
                    m.source_parent_id = pid(e);
                    recent.push(m);
                }
            }
            _ => {}
        }
    }
    if recent.is_empty() {
        if let Some(sum) = session.summary.as_ref().filter(|s| !s.is_empty()) {
            let mut u = Message::new(Role::User, sum.clone());
            u.timestamp = Some(session.created_at);
            let mut a = Message::new(Role::Assistant, format!("[Session worked on: {sum}]"));
            a.timestamp = Some(session.updated_at);
            recent.push(u);
            recent.push(a);
        }
    }
    let (tools, files) = tool_summaries(&events, cfg);
    let trimmed = util::trim_messages(&recent, cfg.recent_messages);
    let ids: std::collections::HashSet<String> = trimmed.iter().filter_map(|m| m.source_id.clone()).collect();
    let mut started: std::collections::HashMap<String, String> = Default::default();
    let mut timeline: Vec<Event> = vec![];
    let push = |tl: &mut Vec<Event>, mut e: Event| {
        e.sequence = tl.len() as f64;
        tl.push(e);
    };
    for e in &events {
        let d = e.get("data");
        let id = opt_str(e.get("id"));
        match e.get("type").and_then(|t| t.as_str()) {
            Some("user.message") => {
                if !id.as_ref().is_some_and(|i| ids.contains(i)) {
                    continue;
                }
                let c = first_truthy(d, &["content", "transformedContent"]);
                if c.is_empty() {
                    continue;
                }
                let mut ev = Event::new(EventKind::Message, 0);
                ev.role = Some(Role::User);
                ev.content = Some(c);
                ev.timestamp = ts(e);
                push(&mut timeline, ev);
            }
            Some("assistant.message") => {
                if !id.as_ref().is_some_and(|i| ids.contains(i)) {
                    continue;
                }
                let content = d.and_then(|d| d.get("content")).filter(|v| js::truthy(Some(v)));
                let reqs: Vec<Value> = d.and_then(|d| d.get("toolRequests")).filter(|v| js::truthy(Some(v))).and_then(|v| v.as_array()).cloned().unwrap_or_default();
                let text = match content {
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(other) => Some(js::stringify(other)),
                    None if !reqs.is_empty() => Some(format!("[Used tools: {}]", reqs.iter().map(|t| t.get("name").map(js_string).unwrap_or_else(|| "undefined".into())).collect::<Vec<_>>().join(", "))),
                    None => None,
                };
                if let Some(t) = text {
                    let mut ev = Event::new(EventKind::Message, 0);
                    ev.role = Some(Role::Assistant);
                    ev.content = Some(t);
                    ev.timestamp = ts(e);
                    push(&mut timeline, ev);
                }
                for t in &reqs {
                    let mut ev = Event::new(EventKind::ToolCall, 0);
                    ev.timestamp = ts(e);
                    ev.tool_name = t.get("name").map(js_string);
                    ev.arguments = Some(Value::Object(tool_args(t)));
                    push(&mut timeline, ev);
                }
            }
            Some("tool.execution_start") => {
                let Some(p) = opt_str(e.get("parentId")).filter(|p| ids.contains(p)) else { continue };
                let _ = p;
                if let Some(name) = opt_str(d.and_then(|d| d.get("toolName"))) {
                    if let Some(i) = &id {
                        started.insert(i.clone(), name.clone());
                    }
                    let mut ev = Event::new(EventKind::ToolCall, 0);
                    ev.timestamp = ts(e);
                    ev.tool_name = Some(name);
                    ev.arguments = Some(Value::Object(norm_args(d.and_then(|d| d.get("arguments")))));
                    push(&mut timeline, ev);
                }
            }
            Some("tool.execution_complete") => {
                let Some(p) = e.get("parentId").filter(|v| js::truthy(Some(v))).map(js_string) else { continue };
                let Some(name) = started.get(&p).cloned() else { continue };
                let (text, detail) = copilot_result(d.and_then(|d| d.get("result")));
                let mut ev = Event::new(EventKind::ToolResult, 0);
                ev.timestamp = ts(e);
                ev.tool_name = Some(name);
                ev.status = d.and_then(|d| d.get("success")).and_then(|v| v.as_bool()).map(|s| if s { "success".into() } else { "error".into() });
                ev.result = text.or(detail);
                push(&mut timeline, ev);
            }
            _ => {}
        }
    }
    let md = markdown::generate(session, &trimmed, &files, &[], &tools, None, cfg, &timeline)?;
    Ok(Context { session: session.clone(), recent_messages: trimmed, files_modified: files, pending_tasks: vec![], tool_summaries: tools, notes: None, timeline, markdown: md })
}
