//! Gemini CLI (src/parsers/gemini.ts): ~/.gemini/tmp/<project>/chats/*.jsonl|session-*.json and legacy sessions.

use crate::config::Config;
use crate::js;
use crate::markdown;
use crate::summarizer::{self, truncate, AddOpts, Collector};
use crate::types::*;
use crate::util;
use serde_json::{Map, Value};

const ORDER: &[&str] = &["id", "source", "cwd", "repo", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "summary"];

fn gemini_home() -> String {
    util::env_nonempty("GEMINI_CLI_HOME").unwrap_or_else(util::home_str)
}

fn find_session_files() -> Vec<String> {
    let base = util::join(&gemini_home(), &[".gemini", "tmp"]);
    let legacy = util::join(&gemini_home(), &[".gemini", "sessions"]);
    let mut out = vec![];
    if util::exists(&base) {
        for pd in util::list_subdirectories(&base) {
            if util::basename(&pd) == "bin" {
                continue;
            }
            out.extend(util::find_files(&util::join(&pd, &["chats"]), false, usize::MAX, &|n, _| {
                n.ends_with(".jsonl") || (n.starts_with("session-") && n.ends_with(".json"))
            }));
        }
    }
    if util::exists(&legacy) {
        out.extend(util::find_files(&legacy, false, usize::MAX, &|n, _| n.ends_with(".json")));
    }
    out
}

fn project_map() -> std::collections::HashMap<String, String> {
    let p = util::join(&gemini_home(), &[".gemini", "projects.json"]);
    let mut m = std::collections::HashMap::new();
    if let Some(Value::Object(projects)) = util::read_json(&p).and_then(|v| v.get("projects").cloned()) {
        for (cwd, id) in projects {
            m.insert(js_string(&id), cwd);
        }
    }
    m
}

fn opt(v: &Value, k: &str, pred: fn(&Value) -> bool) -> bool {
    match v.get(k) {
        None => true,
        Some(x) => pred(x),
    }
}

fn is_str(v: &Value) -> bool {
    v.is_string()
}
fn is_num(v: &Value) -> bool {
    v.is_number()
}

fn tool_call_valid(tc: &Value) -> bool {
    if !tc.is_object() || !tc.get("name").is_some_and(is_str) {
        return false;
    }
    if !["id", "displayName", "description", "timestamp", "status"].iter().all(|k| opt(tc, k, is_str)) {
        return false;
    }
    if !opt(tc, "args", |a| a.is_object()) {
        return false;
    }
    let result_ok = opt(tc, "result", |r| {
        r.as_array().is_some_and(|a| {
            a.iter().all(|item| {
                item.is_object()
                    && opt(item, "functionResponse", |fr| {
                        fr.is_object()
                            && opt(fr, "id", is_str)
                            && opt(fr, "name", is_str)
                            && opt(fr, "response", |resp| resp.is_object() && opt(resp, "output", is_str) && opt(resp, "error", is_str))
                    })
            })
        })
    });
    if !result_ok {
        return false;
    }
    opt(tc, "resultDisplay", |rd| {
        rd.is_string()
            || (rd.is_object()
                && ["fileName", "filePath", "fileDiff", "originalContent", "newContent"].iter().all(|k| opt(rd, k, is_str))
                && opt(rd, "renderOutputAsMarkdown", |b| b.is_boolean())
                && opt(rd, "isNewFile", |b| b.is_boolean())
                && opt(rd, "diffStat", |d| d.is_object() && opt(d, "model_added_lines", is_num) && opt(d, "model_removed_lines", is_num)))
    })
}

fn message_valid(m: &Value) -> bool {
    if !m.is_object() || !["id", "timestamp", "type"].iter().all(|k| m.get(*k).is_some_and(is_str)) {
        return false;
    }
    let content_ok = match m.get("content") {
        Some(Value::String(_)) => true,
        Some(Value::Array(a)) => a.iter().all(|b| b.is_object() && opt(b, "text", is_str) && opt(b, "type", is_str)),
        _ => false,
    };
    content_ok
        && opt(m, "toolCalls", |t| t.as_array().is_some_and(|a| a.iter().all(tool_call_valid)))
        && opt(m, "thoughts", |t| t.as_array().is_some_and(|a| a.iter().all(|th| th.is_object() && ["subject", "description", "timestamp"].iter().all(|k| opt(th, k, is_str)))))
        && opt(m, "model", is_str)
        && opt(m, "tokens", |t| t.is_object() && ["input", "output", "cached", "thoughts", "tool", "total"].iter().all(|k| opt(t, k, is_num)))
}

fn session_valid(s: &Value) -> bool {
    s.is_object()
        && ["sessionId", "projectHash", "startTime", "lastUpdated"].iter().all(|k| s.get(*k).is_some_and(is_str))
        && s.get("messages").and_then(|m| m.as_array()).is_some_and(|a| a.iter().all(message_valid))
}

/// readline-style line split (\n and \r\n), no trailing empty line.
fn rl_lines(text: &str) -> Vec<&str> {
    let mut v: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    if text.ends_with('\n') || text.is_empty() {
        v.pop();
    }
    v
}

fn parse_jsonl_session(path: &str) -> Option<Value> {
    let text = util::read_text(path)?;
    let mut state = Map::new();
    let mut messages: Vec<Value> = vec![];
    let mut index_by_id: std::collections::HashMap<String, usize> = Default::default();
    for raw in rl_lines(&text) {
        let line = js::trim(raw);
        if line.is_empty() {
            continue;
        }
        let Ok(rec) = serde_json::from_str::<Value>(line) else { continue };
        if let Some(set) = rec.get("$set").filter(|s| s.is_object() || s.is_array()) {
            if let Some(o) = set.as_object() {
                for (k, v) in o {
                    state.insert(k.clone(), v.clone());
                }
            }
            continue;
        }
        if let Some(rw) = rec.get("$rewindTo").and_then(|v| v.as_str()) {
            if let Some(idx) = messages.iter().rposition(|m| m.get("id").and_then(|i| i.as_str()) == Some(rw)) {
                messages.truncate(idx);
                index_by_id.retain(|_, i| *i < idx);
            }
            continue;
        }
        if message_valid(&rec) {
            let id = rec["id"].as_str().unwrap().to_string();
            if !id.is_empty() {
                if let Some(&i) = index_by_id.get(&id) {
                    messages[i] = rec;
                } else {
                    index_by_id.insert(id, messages.len());
                    messages.push(rec);
                }
            } else {
                messages.push(rec);
            }
            continue;
        }
        if let Some(o) = rec.as_object() {
            for (k, v) in o {
                state.insert(k.clone(), v.clone());
            }
        }
    }
    let mut out = Map::new();
    for k in ["sessionId", "projectHash", "startTime", "lastUpdated"] {
        out.insert(k.into(), state.get(k).cloned()?);
    }
    out.insert("messages".into(), Value::Array(messages));
    let v = Value::Object(out);
    if !session_valid(&v) {
        return None;
    }
    let mut o = v.as_object().unwrap().clone();
    if let Some(s) = state.get("summary").filter(|s| s.is_string()) {
        o.insert("summary".into(), s.clone());
    }
    if let Some(Value::Array(d)) = state.get("directories") {
        o.insert("directories".into(), Value::Array(d.iter().filter(|x| x.as_str().is_some_and(|s| !s.is_empty())).cloned().collect()));
    }
    Some(Value::Object(o))
}

fn parse_session_file(path: &str) -> Option<Value> {
    if path.ends_with(".jsonl") {
        return parse_jsonl_session(path);
    }
    util::read_json(path).filter(session_valid)
}

fn content_text(m: &Value) -> String {
    util::text_from_blocks(m.get("content"))
}

fn display_obj(tc: &Value) -> Option<&Value> {
    tc.get("resultDisplay").filter(|v| v.is_object())
}

fn display_text(tc: &Value) -> String {
    match tc.get("resultDisplay") {
        Some(Value::String(s)) => s.clone(),
        Some(o @ Value::Object(_)) => first_truthy(Some(o), &["fileDiff", "newContent", "originalContent"]),
        _ => String::new(),
    }
}

fn tool_result_text(tc: &Value) -> String {
    let resp = tc.get("result").and_then(|r| r.get(0)).and_then(|r| r.get("functionResponse")).and_then(|f| f.get("response"));
    let r = first_truthy(resp, &["output", "error"]);
    if !r.is_empty() { r } else { display_text(tc) }
}

fn tool_file_path(tc: &Value) -> String {
    if let Some(fp) = display_obj(tc).and_then(|d| d.get("filePath")).and_then(|v| v.as_str()) {
        return fp.to_string();
    }
    for k in ["file_path", "path"] {
        if let Some(fp) = tc.get("args").and_then(|a| a.get(k)).and_then(|v| v.as_str()) {
            return fp.to_string();
        }
    }
    String::new()
}

fn tool_calls(m: &Value) -> Vec<Value> {
    m.get("toolCalls").and_then(|t| t.as_array()).cloned().unwrap_or_default()
}

fn session_directory(s: &Value, projects: &std::collections::HashMap<String, String>) -> String {
    if let Some(Value::Array(d)) = s.get("directories") {
        if let Some(x) = d.iter().filter_map(|x| x.as_str()).find(|x| !x.is_empty()) {
            return x.to_string();
        }
    }
    if let Some(p) = s.get("projectHash").and_then(|p| p.as_str()).and_then(|p| projects.get(p)).filter(|p| !p.is_empty()) {
        return p.clone();
    }
    for m in s["messages"].as_array().unwrap() {
        if m.get("type").and_then(|t| t.as_str()) != Some("gemini") {
            continue;
        }
        for tc in tool_calls(m) {
            let fp = tool_file_path(&tc);
            if fp.starts_with('/') {
                return util::dirname(&fp);
            }
        }
    }
    String::new()
}

fn count_lines(path: &str) -> f64 {
    util::read_text(path).map(|t| rl_lines(&t).len() as f64).unwrap_or(0.0)
}

pub fn parse(_o: &ParseOptions) -> Vec<Session> {
    let projects = project_map();
    let mut out = vec![];
    for f in find_session_files() {
        let Some(s) = parse_session_file(&f) else { continue };
        let id = s["sessionId"].as_str().unwrap_or("").to_string();
        if id.is_empty() {
            continue;
        }
        let first_user = s["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m.get("type").and_then(|t| t.as_str()) == Some("user") && js::truthy(m.get("content")))
            .map(content_text)
            .unwrap_or_default();
        let base = s.get("summary").filter(|v| js::truthy(Some(v))).map(js_string).unwrap_or(first_user);
        let summary = util::clean_summary(&base, 50);
        let Ok(md) = std::fs::metadata(&f) else { continue };
        let mut sess = Session::new("gemini");
        sess.order = ORDER;
        sess.id = id;
        sess.cwd = session_directory(&s, &projects);
        sess.repo = Some(String::new());
        sess.lines = count_lines(&f);
        sess.bytes = md.len() as f64;
        sess.created_at = js::date_from_value(s.get("startTime"));
        sess.updated_at = js::date_from_value(s.get("lastUpdated"));
        sess.original_path = f.clone();
        sess.summary = Some(summary).filter(|x| !x.is_empty());
        out.push(sess);
    }
    let mut out: Vec<Session> = out.into_iter().filter(|s| s.summary.is_some()).collect();
    util::sort_by_updated_desc(&mut out);
    out
}

fn diff_stat(display: Option<&Value>) -> Option<(f64, f64)> {
    let d = display?;
    if let Some(ds) = d.get("diffStat").filter(|v| js::truthy(Some(v))) {
        let g = |k: &str| ds.get(k).and_then(|v| v.as_f64()).filter(|v| *v != 0.0 && !v.is_nan()).unwrap_or(0.0);
        return Some((g("model_added_lines"), g("model_removed_lines")));
    }
    let fd = d.get("fileDiff").and_then(|v| v.as_str()).filter(|s| !s.is_empty())?;
    let lines: Vec<&str> = fd.split('\n').collect();
    Some((lines.iter().filter(|l| l.starts_with('+')).count() as f64, lines.iter().filter(|l| l.starts_with('-')).count() as f64))
}

fn tool_data(s: &Value, cfg: &Config) -> (Vec<ToolSummary>, Vec<String>) {
    let mut c = Collector::new(cfg);
    for m in s["messages"].as_array().unwrap() {
        if m.get("type").and_then(|t| t.as_str()) != Some("gemini") {
            continue;
        }
        for tc in tool_calls(m) {
            let name = tc["name"].as_str().unwrap_or("").to_string();
            let Some(cat) = classify_tool_name(&name) else { continue };
            let display = display_obj(&tc);
            let fp = tool_file_path(&tc);
            let res = tool_result_text(&tc);
            let is_error = tc.get("status").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).is_some_and(|s| !["ok", "success", "completed"].contains(&js::to_lower(s).as_str()));
            let args = tc.get("args");
            let a = |keys: &[&str]| first_truthy(args, keys);
            match cat {
                "write" => {
                    let ds = diff_stat(display);
                    let is_new = display.and_then(|d| d.get("isNewFile")).and_then(|v| v.as_bool()).unwrap_or(false);
                    let diff = display.and_then(|d| d.get("fileDiff")).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from);
                    c.add(&name, summarizer::file_summary("write", &fp, ds, is_new), AddOpts { data: Some(SampleData::Write { file_path: fp.clone(), is_new_file: Some(is_new), diff, diff_stats: ds, error_message: None }), file_path: Some(fp.clone()), is_write: true, is_error });
                }
                "read" => {
                    c.add(&name, summarizer::file_summary("read", &fp, None, false), AddOpts { data: Some(SampleData::Read { file_path: fp.clone(), line_start: None, line_end: None }), file_path: Some(fp.clone()), is_error, ..Default::default() });
                    if !fp.is_empty() {
                        c.track_file(&fp);
                    }
                }
                "shell" => {
                    let cmd = a(&["command", "cmd"]);
                    let output = res.clone();
                    c.add(&name, summarizer::shell_summary(&cmd, Some(&output).filter(|o| !o.is_empty()).map(|x| x.as_str())), AddOpts { data: Some(SampleData::Shell { command: cmd, exit_code: None, stdout_tail: (!output.is_empty()).then(|| js::slice(&output, -500, None)), errored: false, error_message: None }), is_error, ..Default::default() });
                }
                "edit" => {
                    let ds = diff_stat(display);
                    let diff = display.and_then(|d| d.get("fileDiff")).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from);
                    c.add(&name, summarizer::file_summary("edit", &fp, ds, false), AddOpts { data: Some(SampleData::Edit { file_path: fp.clone(), diff, diff_stats: ds, error_message: None }), file_path: Some(fp.clone()), is_write: true, is_error });
                }
                "grep" => {
                    let p = a(&["pattern", "query"]);
                    c.add(&name, format!("grep \"{}\"", truncate(&p, 40)), AddOpts { data: Some(SampleData::Grep { pattern: p, target_path: Some(fp.clone()).filter(|f| !f.is_empty()), match_count: None }), is_error, ..Default::default() });
                }
                "glob" => {
                    let p = { let x = a(&["pattern"]); if x.is_empty() { fp.clone() } else { x } };
                    c.add(&name, format!("glob {}", truncate(&p, 50)), AddOpts { data: Some(SampleData::Glob { pattern: p, result_count: None }), is_error, ..Default::default() });
                }
                "search" => {
                    let q = a(&["query"]);
                    c.add(&name, format!("search \"{}\"", truncate(&q, 50)), AddOpts { data: Some(SampleData::Search { query: q, result_count: None, result_preview: None }), is_error, ..Default::default() });
                }
                "fetch" => {
                    let u = a(&["url"]);
                    c.add(&name, format!("fetch {}", truncate(&u, 60)), AddOpts { data: Some(SampleData::Fetch { url: u, result_preview: (!res.is_empty()).then(|| js::head(&res, 100)) }), is_error, ..Default::default() });
                }
                "task" => {
                    let d = a(&["description", "prompt"]);
                    let at = Some(a(&["subagent_type"])).filter(|x| !x.is_empty());
                    let suffix = at.as_ref().map(|t| format!(" ({t})")).unwrap_or_default();
                    c.add(&name, format!("task \"{}\"{suffix}", truncate(&d, 60)), AddOpts { data: Some(SampleData::Task { description: d, agent_type: at, result_summary: None }), is_error, ..Default::default() });
                }
                "ask" => {
                    let q = truncate(&a(&["question", "prompt"]), 80);
                    c.add(&name, format!("ask: \"{q}\""), AddOpts { data: Some(SampleData::Ask { question: q }), is_error, ..Default::default() });
                }
                _ => {
                    let args_str = args.map(|v| js::head(&js::stringify(v), 100)).unwrap_or_default();
                    c.add(
                        &name,
                        summarizer::mcp_summary(&name, &args_str, Some(&res).filter(|r| !r.is_empty()).map(|x| x.as_str())),
                        AddOpts { data: Some(SampleData::Mcp { tool_name: name.clone(), params: Some(args_str.clone()).filter(|x| !x.is_empty()), result: (!res.is_empty()).then(|| js::head(&res, 100)) }), is_error, ..Default::default() },
                    );
                }
            }
        }
    }
    (c.summaries(), c.files_modified())
}

fn notes_for(s: &Value) -> Notes {
    let mut n = Notes::default();
    let mut steps: Vec<ReasoningStep> = vec![];
    let mut usage: Option<(f64, f64)> = None;
    for m in s["messages"].as_array().unwrap() {
        if m.get("type").and_then(|t| t.as_str()) != Some("gemini") {
            continue;
        }
        if n.model.is_none() {
            if let Some(md) = m.get("model").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                n.model = Some(md.to_string());
            }
        }
        if let Some(t) = m.get("tokens").filter(|v| js::truthy(Some(v))) {
            let g = |k: &str| t.get(k).and_then(|v| v.as_f64()).filter(|v| !v.is_nan()).unwrap_or(0.0);
            let u = usage.get_or_insert((0.0, 0.0));
            u.0 += g("input");
            u.1 += g("output");
            if g("cached") != 0.0 {
                let ct = n.cache_tokens.get_or_insert((0.0, 0.0));
                ct.1 += g("cached");
            }
            if g("thoughts") != 0.0 {
                n.thinking_tokens = Some(n.thinking_tokens.unwrap_or(0.0) + g("thoughts"));
            }
        }
        if let Some(Value::Array(th)) = m.get("thoughts") {
            if steps.len() < 10 {
                for t in th {
                    if steps.len() >= 10 {
                        break;
                    }
                    let text = first_truthy(Some(t), &["description", "subject"]);
                    if js::len(&text) > 10 {
                        steps.push(ReasoningStep {
                            step_number: js::num((steps.len() + 1) as f64),
                            total_steps: js::num(th.len() as f64),
                            purpose: "analysis".into(),
                            thought: truncate(&text, 200),
                            next_action: String::new(),
                        });
                    }
                }
            }
        }
    }
    n.token_usage = usage;
    let total = steps.len();
    for s in &mut steps {
        s.total_steps = js::num(total as f64);
    }
    n.reasoning_steps = steps;
    n
}

pub fn extract(session: &Session, cfg: &Config) -> Result<Context, String> {
    let data = parse_session_file(&session.original_path);
    let mut recent: Vec<Message> = vec![];
    let mut timeline: Vec<Event> = vec![];
    let mut pending: Vec<String> = vec![];
    let (mut tools, mut files) = (vec![], vec![]);
    let mut notes = None;
    if let Some(s) = &data {
        (tools, files) = tool_data(s, cfg);
        notes = Some(notes_for(s));
        for m in s["messages"].as_array().unwrap() {
            let ty = m["type"].as_str().unwrap_or("");
            if ty == "gemini" && pending.len() < 5 {
                if let Some(Value::Array(th)) = m.get("thoughts") {
                    for t in th {
                        if pending.len() >= 5 {
                            break;
                        }
                        let subject = js::to_lower(t.get("subject").and_then(|v| v.as_str()).unwrap_or(""));
                        let desc = js::to_lower(t.get("description").and_then(|v| v.as_str()).unwrap_or(""));
                        if subject.contains("todo") || subject.contains("next") || subject.contains("remaining") || subject.contains("need to") || desc.contains("need to") || desc.contains("next step") {
                            let task = first_truthy(Some(t), &["subject", "description"]);
                            if !task.is_empty() {
                                pending.push(task);
                            }
                        }
                    }
                }
            }
            let ts = Some(js::date_from_value(m.get("timestamp")));
            let push_ev = |tl: &mut Vec<Event>, mut e: Event| {
                e.sequence = tl.len() as f64;
                tl.push(e);
            };
            if ty == "user" {
                let content = content_text(m);
                let mut msg = Message::new(Role::User, content);
                msg.timestamp = ts;
                timeline.push(Event::message(&msg, timeline.len()));
                recent.push(msg);
            } else if ty == "gemini" {
                let text = content_text(m);
                let calls = tool_calls(m);
                if !text.is_empty() {
                    let mut msg = Message::new(Role::Assistant, text);
                    msg.timestamp = ts;
                    timeline.push(Event::message(&msg, timeline.len()));
                    recent.push(msg);
                } else if !calls.is_empty() {
                    let names: Vec<String> = calls.iter().map(|c| c["name"].as_str().unwrap_or("").to_string()).collect();
                    let mut msg = Message::new(Role::Assistant, format!("[Used tools: {}]", names.join(", ")));
                    msg.timestamp = ts;
                    recent.push(msg);
                }
                for tc in &calls {
                    let mut e = Event::new(EventKind::ToolCall, 0);
                    e.timestamp = match tc.get("timestamp").filter(|v| js::truthy(Some(v))) {
                        Some(t) => Some(js::date_from_value(Some(t))),
                        None => ts,
                    };
                    e.tool_name = tc.get("name").map(js_string);
                    e.status = tc.get("status").and_then(|v| v.as_str()).map(String::from);
                    e.arguments = tc.get("args").cloned();
                    let r = tool_result_text(tc);
                    e.result = (!r.is_empty()).then_some(r);
                    push_ev(&mut timeline, e);
                }
            } else if ["info", "warning", "error"].contains(&ty) {
                let content = content_text(m);
                if !content.is_empty() {
                    let mut msg = Message::new(Role::System, content.clone());
                    msg.timestamp = ts;
                    recent.push(msg);
                    let mut e = Event::new(if ty == "info" { EventKind::Metadata } else { EventKind::Warning }, 0);
                    e.timestamp = ts;
                    e.status = Some(ty.to_string());
                    e.content = Some(content);
                    push_ev(&mut timeline, e);
                }
            }
        }
    }
    let trimmed = util::tail_slice(&recent, cfg.recent_messages).to_vec();
    let md = markdown::generate(session, &trimmed, &files, &pending, &tools, notes.as_ref(), cfg, &timeline)?;
    let mut s = session.clone();
    if let Some(m) = notes.as_ref().and_then(|n| n.model.clone()) {
        s.model = Some(m);
    }
    Ok(Context { session: s, recent_messages: trimmed, files_modified: files, pending_tasks: pending, tool_summaries: tools, notes, timeline, markdown: md })
}
