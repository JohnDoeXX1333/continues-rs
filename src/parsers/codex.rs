//! Codex CLI (src/parsers/codex.ts): rollout-*.jsonl under $CODEX_HOME/sessions and archived_sessions.

use crate::config::Config;
use crate::js;
use crate::markdown;
use crate::summarizer::{self, truncate, AddOpts, Collector};
use crate::types::*;
use crate::util::{self, Flow};
use rayon::prelude::*;
use serde_json::Value;

const ORDER: &[&str] =
    &["id", "source", "cwd", "repo", "branch", "gitSha", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "summary"];
const MAX_EXACT: u64 = 1024 * 1024;
const MAX_META_SCAN: usize = 1024 * 1024;

fn home() -> String {
    util::env_nonempty("CODEX_HOME").unwrap_or_else(|| util::join(&util::home_str(), &[".codex"]))
}

fn truthy_str(v: Option<&Value>) -> Option<String> {
    v.filter(|x| js::truthy(Some(x))).map(js_string)
}

fn parse_valid_date(v: Option<&Value>) -> Option<js::Date> {
    let v = v.filter(|x| js::truthy(Some(x)))?;
    let d = js::date_from_value(Some(v));
    d.is_valid().then_some(d)
}

fn find_files() -> Vec<String> {
    let h = home();
    let mut out = vec![];
    for d in ["sessions", "archived_sessions"] {
        out.extend(util::find_files(&util::join(&h, &[d]), true, usize::MAX, &|n, _| n.starts_with("rollout-") && n.ends_with(".jsonl")));
    }
    out
}

fn input_text_join(payload: &Value, types: &[&str]) -> String {
    payload
        .get("content")
        .and_then(|c| c.as_array())
        .map(|a| {
            a.iter()
                .filter(|c| c.get("type").and_then(|t| t.as_str()).is_some_and(|t| types.contains(&t)) && js::truthy(c.get("text")))
                .map(|c| js_string(&c["text"]))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn is_injected(t: &str) -> bool {
    t.starts_with("<environment_context>") || t.starts_with("<permissions") || t.starts_with("# AGENTS.md")
}

fn parse_info(path: &str) -> (Option<Value>, String) {
    let mut meta: Option<Value> = None;
    let mut first = String::new();
    util::scan_jsonl_head(path, 150, Some(MAX_META_SCAN), |m, _| {
        let ty = m.get("type").and_then(|t| t.as_str());
        if ty == Some("session_meta") && meta.is_none() {
            meta = Some(m.clone());
        }
        if first.is_empty() && ty == Some("event_msg") {
            let p = m.get("payload");
            if p.and_then(|p| p.get("type")).and_then(|t| t.as_str()) == Some("user_message") {
                first = truthy_str(p.and_then(|p| p.get("message"))).unwrap_or_default();
            }
        }
        if first.is_empty() && ty == Some("message") && m.get("role").and_then(|r| r.as_str()) == Some("user") {
            first = m.get("content").and_then(|c| c.as_str()).unwrap_or("").to_string();
        }
        if first.is_empty() && ty == Some("response_item") {
            if let Some(p) = m.get("payload") {
                if p.get("type").and_then(|t| t.as_str()) == Some("message") && p.get("role").and_then(|r| r.as_str()) == Some("user") {
                    let text = p
                        .get("content")
                        .and_then(|c| c.as_array())
                        .map(|a| {
                            a.iter()
                                .filter(|c| c.get("type").and_then(|t| t.as_str()) == Some("input_text") && c.get("text").is_some_and(|t| t.is_string()))
                                .map(|c| c["text"].as_str().unwrap().to_string())
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                        .unwrap_or_default();
                    if !text.is_empty() && !is_injected(&text) {
                        first = text;
                    }
                }
            }
        }
        if meta.is_some() && !first.is_empty() { Flow::Stop } else { Flow::Continue }
    });
    (meta, first)
}

fn parse_filename(name: &str) -> Option<(js::Date, String)> {
    let c = crate::re!(r"rollout-([0-9]{4})-([0-9]{2})-([0-9]{2})T([0-9]{2})-([0-9]{2})-([0-9]{2})-([^\n\r\x{2028}\x{2029}]+)\.jsonl\z").captures(name)?;
    let ts = js::parse_date(&format!("{}-{}-{}T{}:{}:{}Z", &c[1], &c[2], &c[3], &c[4], &c[5], &c[6]));
    Some((ts, c[7].to_string()))
}

fn last_timestamp(path: &str) -> Option<js::Date> {
    let mut last = None;
    util::scan_jsonl(path, Some(MAX_META_SCAN), |m, _| {
        if let Some(d) = parse_valid_date(m.get("timestamp")) {
            last = Some(d);
        }
        Flow::Continue
    });
    last
}

pub fn parse(opts: &ParseOptions) -> Vec<Session> {
    let files = find_files();
    let parsed: Vec<Option<Session>> = files
        .par_iter()
        .map(|path| {
            let (ts, id) = parse_filename(&util::basename(path))?;
            let (meta, first) = parse_info(path);
            let md = std::fs::metadata(path).ok()?;
            let (lines, bytes) = if opts.lightweight || md.len() > MAX_EXACT { (0.0, md.len() as f64) } else { util::file_stats(path) };
            let payload = meta.as_ref().and_then(|m| m.get("payload"));
            let cwd = truthy_str(payload.and_then(|p| p.get("cwd"))).unwrap_or_default();
            if let Some(c) = &opts.cwd {
                if !cwd.is_empty() && !util::matches_cwd(&cwd, c) {
                    return None;
                }
            }
            let git = payload.and_then(|p| p.get("git"));
            let git_url = git.and_then(|g| g.get("repository_url")).and_then(|v| v.as_str());
            let branch = git.and_then(|g| g.get("branch")).filter(|v| !v.is_null()).map(js_string);
            let sha = truthy_str(git.and_then(|g| g.get("commit_hash"))).or_else(|| git.and_then(|g| g.get("sha")).filter(|v| !v.is_null()).map(js_string));
            let last = if !opts.lightweight && md.len() <= MAX_META_SCAN as u64 { last_timestamp(path) } else { None };
            let mut s = Session::new("codex");
            s.order = ORDER;
            s.id = id;
            s.repo = Some(util::extract_repo(git_url, &cwd));
            s.cwd = cwd;
            s.branch = branch;
            s.git_sha = sha;
            s.lines = lines;
            s.bytes = bytes;
            let pts = payload.and_then(|p| p.get("timestamp")).filter(|v| v.is_string());
            s.created_at = parse_valid_date(pts).or_else(|| parse_valid_date(meta.as_ref().and_then(|m| m.get("timestamp")))).unwrap_or(ts);
            s.updated_at = last.unwrap_or_else(|| util::mtime(&md));
            s.original_path = path.clone();
            s.summary = Some(util::clean_summary(&first, 50)).filter(|x| !x.is_empty());
            Some(s)
        })
        .collect();
    let mut order: Vec<String> = vec![];
    let mut by_id: std::collections::HashMap<String, Session> = Default::default();
    for s in parsed.into_iter().flatten() {
        match by_id.get(&s.id) {
            None => {
                order.push(s.id.clone());
                by_id.insert(s.id.clone(), s);
            }
            Some(e) if e.updated_at.0 < s.updated_at.0 => {
                by_id.insert(s.id.clone(), s);
            }
            _ => {}
        }
    }
    let mut out: Vec<Session> = order.into_iter().filter_map(|id| by_id.remove(&id)).collect();
    util::sort_by_updated_desc(&mut out);
    if let Some(l) = opts.limit.filter(|l| *l > 0) {
        out = out.into_iter().take(l).collect();
    }
    out
}

const COMMON_SHELL: [&str; 24] = [
    "npm", "git", "node", "python", "find", "grep", "cat", "ls", "tree", "mkdir", "rm", "sed", "awk", "curl", "wget", "docker",
    "make", "cargo", "go", "pip", "pnpm", "yarn", "bun", "deno",
];

fn track_shell_writes(cmd: &str, c: &mut Collector) {
    if let Some(m) = crate::re!(r#"sed[\s\x{FEFF}]+-i[^'"]*[\s\x{FEFF}]+[^'"]*[\s\x{FEFF}]+['"]?([^\s\x{FEFF}'"]+)"#).captures(cmd) {
        c.track_file(&m[1]);
        return;
    }
    if let Some(m) = crate::re!(r#">[\s\x{FEFF}]*['"]?([^\s\x{FEFF};|&'"]+)"#).captures(cmd) {
        if !m[1].starts_with('>') {
            c.track_file(&m[1]);
            return;
        }
    }
    if let Some(m) = crate::re!(r#"tee[\s\x{FEFF}]+['"]?([^\s\x{FEFF};|&'"]+)"#).captures(cmd) {
        c.track_file(&m[1]);
        return;
    }
    if let Some(m) = crate::re!(r#"\A(mv|cp)[\s\x{FEFF}]+[^\n\r\x{2028}\x{2029}]*[\s\x{FEFF}]+['"]?([^\s\x{FEFF};|&'"]+)\z"#).captures(cmd) {
        c.track_file(&m[2]);
    }
}

fn get<'a>(args: &'a Value, k: &str) -> Option<&'a Value> {
    args.as_object().and_then(|o| o.get(k))
}

fn tool_data(msgs: &[Value], cfg: &Config) -> Result<(Vec<ToolSummary>, Vec<String>), String> {
    let mut c = Collector::new(cfg);
    let mut outputs: std::collections::HashMap<String, String> = Default::default();
    for m in msgs {
        if m.get("type").and_then(|t| t.as_str()) != Some("response_item") {
            continue;
        }
        let Some(p) = m.get("payload") else { continue };
        let pt = p.get("type").and_then(|t| t.as_str());
        if (pt == Some("function_call_output") || pt == Some("custom_tool_call_output")) && js::truthy(p.get("call_id")) && js::truthy(p.get("output")) {
            let out = match &p["output"] {
                Value::String(s) => s.clone(),
                other => js::stringify(other),
            };
            outputs.insert(js_string(&p["call_id"]), out);
        }
    }
    for m in msgs {
        if m.get("type").and_then(|t| t.as_str()) != Some("response_item") {
            continue;
        }
        let Some(p) = m.get("payload").filter(|p| js::truthy(Some(p))) else { continue };
        let pt = p.get("type").and_then(|t| t.as_str());
        if pt == Some("function_call") && js::truthy(p.get("arguments")) {
            let raw = js_string(&p["arguments"]);
            let Ok(args) = serde_json::from_str::<Value>(&raw) else { continue };
            if args.is_null() {
                continue;
            }
            let raw_name = truthy_str(p.get("name")).unwrap_or_default();
            let ns = p.get("namespace").and_then(|v| v.as_str()).unwrap_or("");
            let name = if !ns.is_empty() && !raw_name.starts_with(ns) { format!("{ns}{raw_name}") } else { raw_name };
            let output = truthy_str(p.get("call_id")).and_then(|id| outputs.get(&id).cloned());
            let out = output.as_deref();
            let s = |k: &str| get(&args, k).filter(|v| js::truthy(Some(v))).map(js_string);
            if name == "exec_command" || name == "shell_command" {
                let cmd = s("cmd").or_else(|| s("command")).unwrap_or_default();
                if cmd.is_empty() {
                    continue;
                }
                let base = js::trim(&cmd).split(|ch: char| js::is_js_space(ch)).find(|_| true).unwrap_or("").to_string();
                let category = if COMMON_SHELL.contains(&base.as_str()) { base } else { "shell".into() };
                let exit = summarizer::extract_exit_code(out);
                let errored = exit.is_some_and(|e| e != 0.0);
                let tail = out.filter(|o| !o.is_empty()).map(|o| util::stdout_tail(o, 5)).filter(|t| !t.is_empty());
                c.add(
                    &category,
                    summarizer::shell_summary(&cmd, out),
                    AddOpts { data: Some(SampleData::Shell { command: cmd.clone(), exit_code: exit, stdout_tail: tail, errored, error_message: None }), is_error: errored, ..Default::default() },
                );
                track_shell_writes(&cmd, &mut c);
            } else if name == "write_stdin" {
                let v = ["chars", "input", "data"].iter().find_map(|k| get(&args, k).filter(|v| !v.is_null())).map(js_string).unwrap_or_default();
                c.add_simple("write_stdin", format!("stdin: \"{}\"", truncate(&v, 60)));
            } else if name == "edit_file" || name.ends_with("__edit_file") {
                let fp = ["path", "file_path"].iter().find_map(|k| get(&args, k).filter(|v| !v.is_null())).map(js_string).unwrap_or_default();
                let display = if fp.is_empty() { "(unknown)".to_string() } else { fp.clone() };
                let code_edit = get(&args, "code_edit").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from);
                c.add(
                    &name,
                    summarizer::with_result(&summarizer::file_summary("edit", &display, None, false), out),
                    AddOpts {
                        data: Some(SampleData::Edit { file_path: display.clone(), diff: code_edit, diff_stats: None, error_message: None }),
                        file_path: (!fp.is_empty()).then(|| fp.clone()),
                        is_write: !fp.is_empty(),
                        ..Default::default()
                    },
                );
            } else if ["read_mcp_resource", "list_mcp_resources", "list_mcp_resource_templates"].contains(&name.as_str()) {
                let target = s("uri").or_else(|| s("server_label"));
                c.add(
                    "mcp-resource",
                    format!("{name}: {}", truncate(target.as_deref().unwrap_or("(all)"), 60)),
                    AddOpts { data: Some(SampleData::Mcp { tool_name: name.clone(), params: target.clone().filter(|x| !x.is_empty()), result: None }), ..Default::default() },
                );
            } else if name == "request_user_input" {
                let q = truncate(&s("prompt").or_else(|| s("message")).unwrap_or_default(), 80);
                c.add("user-input", format!("ask: \"{q}\""), AddOpts { data: Some(SampleData::Ask { question: q }), ..Default::default() });
            } else if name == "update_plan" {
                c.add_simple("plan", format!("plan: \"{}\"", truncate(&s("explanation").unwrap_or_default(), 60)));
            } else if name == "view_image" {
                c.add_simple("view_image", format!("image: {}", truncate(&s("path").or_else(|| s("url")).unwrap_or_default(), 60)));
            } else if name.starts_with("mcp__") || name.contains('-') {
                let params = js::head(&js::stringify(&args), 100);
                c.add(
                    &name,
                    summarizer::mcp_summary(&name, &params, out),
                    AddOpts {
                        data: Some(SampleData::Mcp { tool_name: name.clone(), params: Some(params.clone()).filter(|p| !p.is_empty()), result: out.filter(|o| !o.is_empty()).map(|o| js::head(o, 100)) }),
                        ..Default::default()
                    },
                );
            } else {
                let params = js::head(&js::stringify(&args), 100);
                c.add(
                    &name,
                    summarizer::with_result(&format!("{name}({})", js::head(&js::stringify(&args), 80)), out),
                    AddOpts {
                        data: Some(SampleData::Mcp { tool_name: name.clone(), params: Some(params).filter(|p| !p.is_empty()), result: out.filter(|o| !o.is_empty()).map(|o| js::head(o, 100)) }),
                        ..Default::default()
                    },
                );
            }
        }
        if pt == Some("custom_tool_call") && js::truthy(p.get("name")) {
            let name = js_string(&p["name"]);
            let input = match p.get("input") {
                Some(v) if js::truthy(Some(v)) => match v {
                    Value::String(s) => s.clone(),
                    _ => return Err("input.match is not a function".into()),
                },
                _ => String::new(),
            };
            if name == "apply_patch" {
                let files: Vec<String> = crate::re!(r"\*\*\* (?:Add|Update|Delete) File: ([^\n\r\x{2028}\x{2029}]+)")
                    .captures_iter(&input)
                    .map(|m| m[1].to_string())
                    .collect();
                let list = if files.is_empty() { "(patch)".to_string() } else { files.iter().take(3).cloned().collect::<Vec<_>>().join(", ") };
                let diff = (!input.is_empty()).then(|| input.clone());
                let stats = diff.as_ref().map(|d| util::count_diff_stats(d));
                c.add(
                    "apply_patch",
                    format!("patch: {}", truncate(&list, 70)),
                    AddOpts {
                        data: Some(SampleData::Edit { file_path: files.first().cloned().unwrap_or_else(|| "(multiple)".into()), diff, diff_stats: stats, error_message: None }),
                        file_path: files.first().cloned(),
                        is_write: true,
                        ..Default::default()
                    },
                );
                for f in &files {
                    c.track_file(f);
                }
            } else {
                c.add_simple(&name, format!("{name}: {}", truncate(&input, 80)));
            }
        }
        if pt == Some("web_search_call") {
            let a = p.get("action");
            let q = truthy_str(a.and_then(|a| a.get("query")))
                .or_else(|| truthy_str(a.and_then(|a| a.get("queries")).and_then(|q| q.get(0))))
                .unwrap_or_default();
            c.add("web_search", summarizer::search_summary(&q), AddOpts { data: Some(SampleData::Search { query: q, result_count: None, result_preview: None }), ..Default::default() });
        }
    }
    Ok((c.summaries(), c.files_modified()))
}

fn lifecycle_metadata(p: &Value) -> Value {
    let mut m = serde_json::Map::new();
    for k in ["turn_id", "model_context_window", "reason", "collaboration_mode_kind", "started_at", "completed_at", "duration_ms"] {
        if let Some(v) = p.get(k) {
            m.insert(k.to_string(), v.clone());
        }
    }
    Value::Object(m)
}

const LIFECYCLE: [&str; 4] = ["task_started", "task_complete", "turn_aborted", "turn_completed"];

fn notes_for(msgs: &[Value]) -> Notes {
    let mut n = Notes::default();
    let mut reasoning = vec![];
    let read_usage = |raw: Option<&Value>| -> Option<(f64, f64, f64, Option<f64>)> {
        let u = raw.filter(|v| v.is_object() || v.is_array())?;
        let g = |k: &str| u.get(k).and_then(|v| v.as_f64());
        Some((g("input_tokens").unwrap_or(0.0), g("output_tokens").unwrap_or(0.0), g("cached_input_tokens").unwrap_or(0.0), g("reasoning_output_tokens")))
    };
    for m in msgs {
        let ty = m.get("type").and_then(|t| t.as_str());
        if ty == Some("session_meta") {
            continue;
        }
        if ty == Some("turn_context") {
            if let Some(model) = truthy_str(m.get("payload").and_then(|p| p.get("model"))) {
                if n.model.is_none() {
                    n.model = Some(model);
                }
            }
        }
        if ty == Some("compacted") {
            if let Some(s) = m.get("payload").and_then(|p| p.get("message")).and_then(|v| v.as_str()) {
                if !js::trim(s).is_empty() {
                    n.compact_summary = Some(truncate(s, 500));
                }
            }
            continue;
        }
        if ty != Some("event_msg") {
            continue;
        }
        let Some(p) = m.get("payload").filter(|p| js::truthy(Some(p))) else { continue };
        let pt = p.get("type").and_then(|t| t.as_str());
        if pt.is_some_and(|t| LIFECYCLE.contains(&t)) {
            continue;
        }
        if pt == Some("agent_reasoning") && reasoning.len() < 5 {
            let text = truthy_str(p.get("message")).unwrap_or_default();
            if js::len(&text) > 20 {
                let first = text.split(['.', '\n']).next().map(js::trim).unwrap_or("");
                if !first.is_empty() {
                    reasoning.push(truncate(first, 200));
                }
            }
        }
        if pt == Some("token_count") {
            let info = p.get("info");
            let usage = read_usage(info.and_then(|i| i.get("total_token_usage")))
                .or_else(|| read_usage(info.and_then(|i| i.get("last_token_usage"))))
                .or_else(|| read_usage(Some(p)));
            if let Some((i, o, cached, r)) = usage {
                n.token_usage = Some((i, o));
                if cached > 0.0 {
                    n.cache_tokens = Some((0.0, cached));
                }
                if let Some(r) = r.filter(|r| *r > 0.0) {
                    n.thinking_tokens = Some(r);
                }
            }
        }
    }
    n.reasoning = reasoning;
    n
}

pub fn extract(session: &Session, cfg: &Config) -> Result<Context, String> {
    let msgs = util::read_jsonl(&session.original_path);
    if msgs.iter().any(|m| m.is_null()) {
        return Err("Cannot read properties of null (reading 'type')".into());
    }
    let (tools, files) = tool_data(&msgs, cfg)?;
    let notes = notes_for(&msgs);
    let mut event_entries = vec![];
    let mut resp_entries = vec![];
    let mut lifecycle = vec![];
    for m in &msgs {
        let ty = m.get("type").and_then(|t| t.as_str());
        let p = m.get("payload").filter(|p| js::truthy(Some(p)));
        let ts = || js::date_from_value(m.get("timestamp"));
        if ty == Some("event_msg") {
            if let Some(p) = p {
                let pt = p.get("type").and_then(|t| t.as_str());
                if pt.is_some_and(|t| LIFECYCLE.contains(&t)) {
                    let mut e = Event::new(EventKind::Lifecycle, lifecycle.len());
                    e.timestamp = parse_valid_date(m.get("timestamp"));
                    e.status = pt.map(String::from);
                    e.content = p.get("message").filter(|v| !v.is_null()).map(js_string);
                    e.metadata = Some(lifecycle_metadata(p));
                    lifecycle.push(e);
                }
            }
            let pt = p.and_then(|p| p.get("type")).and_then(|t| t.as_str());
            if pt == Some("user_message") {
                let c = truthy_str(p.and_then(|p| p.get("message"))).or_else(|| truthy_str(m.get("message"))).unwrap_or_default();
                if !c.is_empty() {
                    let mut msg = Message::new(Role::User, c);
                    msg.timestamp = Some(ts());
                    event_entries.push(msg);
                }
            } else if pt == Some("agent_message") || pt == Some("assistant_message") {
                let c = truthy_str(p.and_then(|p| p.get("message"))).unwrap_or_default();
                if !c.is_empty() {
                    let mut msg = Message::new(Role::Assistant, c);
                    msg.timestamp = Some(ts());
                    event_entries.push(msg);
                }
            }
        } else if ty == Some("response_item") {
            let Some(p) = m.get("payload") else { continue };
            let role = p.get("role").and_then(|r| r.as_str());
            if p.get("type").and_then(|t| t.as_str()) != Some("message") {
                continue;
            }
            if role == Some("user") {
                let text = input_text_join(p, &["input_text"]);
                if !text.is_empty() && !is_injected(&text) {
                    let mut msg = Message::new(Role::User, text);
                    msg.timestamp = Some(ts());
                    resp_entries.push(msg);
                }
            } else if role == Some("assistant") {
                let text = input_text_join(p, &["output_text", "text"]);
                if !text.is_empty() {
                    let mut msg = Message::new(Role::Assistant, text);
                    msg.timestamp = Some(ts());
                    resp_entries.push(msg);
                }
            }
        }
    }
    let all = if !resp_entries.is_empty() { resp_entries } else { event_entries };
    let trimmed = util::trim_messages(&all, cfg.recent_messages);
    // buildCodexTimeline: messages + lifecycle, sorted by (timestamp, kind, index), sequences reassigned.
    let mut events: Vec<(f64, u8, usize, Event)> = vec![];
    for (i, m) in trimmed.iter().enumerate() {
        let mut e = Event::message(m, 0);
        if !e.timestamp.is_some_and(|d| d.is_valid()) {
            e.timestamp = None;
        }
        events.push((e.timestamp.map(|d| d.0).unwrap_or(0.0), 0, i, e));
    }
    let base = trimmed.len();
    for (j, mut e) in lifecycle.into_iter().enumerate() {
        if !e.timestamp.is_some_and(|d| d.is_valid()) {
            e.timestamp = None;
        }
        events.push((e.timestamp.map(|d| d.0).unwrap_or(0.0), 1, base + j, e));
    }
    util::stable_sort_by(&mut events, |a, b| {
        if a.0 != b.0 {
            a.0 - b.0
        } else if a.1 != b.1 {
            a.1 as f64 - b.1 as f64
        } else {
            a.2 as f64 - b.2 as f64
        }
    });
    let timeline: Vec<Event> = events
        .into_iter()
        .enumerate()
        .map(|(i, (_, _, _, mut e))| {
            e.sequence = i as f64;
            e
        })
        .collect();
    let md = markdown::generate(session, &trimmed, &files, &[], &tools, Some(&notes), cfg, &timeline)?;
    Ok(Context { session: session.clone(), recent_messages: trimmed, files_modified: files, pending_tasks: vec![], tool_summaries: tools, notes: Some(notes), timeline, markdown: md })
}
