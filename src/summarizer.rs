//! `tool-summarizer.ts` and `tool-extraction.ts`.

use crate::config::Config;
use crate::js;
use crate::types::*;
use crate::util;
use serde_json::{Map, Value};

pub fn truncate(s: &str, max: usize) -> String {
    if js::len(s) <= max {
        s.to_string()
    } else {
        format!("{}...", js::slice(s, 0, Some(max as i64 - 3)))
    }
}

pub fn extract_exit_code(text: Option<&str>) -> Option<f64> {
    let t = text.filter(|t| !t.is_empty())?;
    let c = crate::re!(r"(?i)exit(?:ed with)? code[:\s\x{FEFF}]+([0-9]+)").captures(t)?;
    Some(js::parse_int(&c[1]))
}

pub fn with_result(summary: &str, result: Option<&str>) -> String {
    match result.filter(|r| !r.is_empty()) {
        Some(r) => format!("{summary} → \"{}\"", truncate(r, 80)),
        None => summary.to_string(),
    }
}

pub fn shell_summary(cmd: &str, result: Option<&str>) -> String {
    let mut s = format!("$ {}", truncate(cmd, 80));
    if let Some(code) = extract_exit_code(result) {
        s.push_str(&format!(" → exit {}", js::num(code)));
    } else if let Some(r) = result.filter(|r| !r.is_empty()) {
        s.push_str(&format!(" → \"{}\"", truncate(r, 80)));
    }
    s
}

pub fn file_summary(op: &str, path: &str, diff: Option<(f64, f64)>, is_new: bool) -> String {
    let mut s = format!("{op} {path}");
    if is_new {
        s.push_str(" (new file)");
    } else if let Some((a, r)) = diff {
        s.push_str(&format!(" (+{} -{} lines)", js::num(a), js::num(r)));
    }
    s
}

pub fn grep_summary(pattern: &str, target: Option<&str>) -> String {
    js::trim(&format!("grep \"{pattern}\" {}", target.unwrap_or(""))).to_string()
}
pub fn glob_summary(pattern: &str) -> String {
    format!("glob \"{pattern}\"")
}
pub fn search_summary(q: &str) -> String {
    format!("search \"{}\"", truncate(q, 60))
}
pub fn fetch_summary(url: &str) -> String {
    format!("fetch {}", truncate(url, 80))
}
pub fn mcp_summary(name: &str, args: &str, result: Option<&str>) -> String {
    let mut s = format!("{name}({args})");
    if let Some(r) = result.filter(|r| !r.is_empty()) {
        s.push_str(&format!(" → \"{}\"", truncate(r, 80)));
    }
    s
}
pub fn subagent_summary(desc: &str, ty: Option<&str>) -> String {
    match ty.filter(|t| !t.is_empty()) {
        Some(t) => format!("task \"{}\" ({t})", truncate(desc, 60)),
        None => format!("task-output: {}", truncate(desc, 80)),
    }
}

#[derive(Default)]
pub struct AddOpts {
    pub data: Option<SampleData>,
    pub file_path: Option<String>,
    pub is_write: bool,
    pub is_error: bool,
}

pub struct Collector {
    order: Vec<String>,
    data: std::collections::HashMap<String, ToolSummary>,
    files: Vec<String>,
    files_set: std::collections::HashSet<String>,
    limits: std::collections::HashMap<&'static str, usize>,
}

impl Collector {
    pub fn new(c: &Config) -> Collector {
        let mut limits = std::collections::HashMap::new();
        for (k, v) in [
            ("Bash", c.shell.max_samples),
            ("shell", c.shell.max_samples),
            ("Write", c.write.max_samples),
            ("write", c.write.max_samples),
            ("Edit", c.edit.max_samples),
            ("edit", c.edit.max_samples),
            ("Read", c.read.max_samples),
            ("read", c.read.max_samples),
            ("Grep", c.grep.max_samples),
            ("Glob", c.grep.max_samples),
            ("WebSearch", c.grep.max_samples),
            ("WebFetch", c.grep.max_samples),
            ("Task", c.mcp.max_samples_per_namespace),
            ("TaskOutput", c.mcp.max_samples_per_namespace),
            ("AskUserQuestion", c.mcp.max_samples_per_namespace),
        ] {
            limits.insert(k, v);
        }
        Collector { order: vec![], data: Default::default(), files: vec![], files_set: Default::default(), limits }
    }

    pub fn add(&mut self, category: &str, summary: String, opts: AddOpts) {
        if !self.data.contains_key(category) {
            self.order.push(category.to_string());
            self.data.insert(
                category.to_string(),
                ToolSummary { name: category.to_string(), count: 0, error_count: 0, samples: vec![] },
            );
        }
        let max = self.limits.get(category).copied().unwrap_or(5);
        let e = self.data.get_mut(category).unwrap();
        e.count += 1;
        if opts.is_error {
            e.error_count += 1;
        }
        if e.samples.len() < max {
            e.samples.push(ToolSample { summary, data: opts.data });
        }
        if opts.is_write {
            if let Some(f) = opts.file_path.filter(|f| !f.is_empty()) {
                self.track_file(&f);
            }
        }
    }

    pub fn add_simple(&mut self, category: &str, summary: String) {
        self.add(category, summary, AddOpts::default())
    }

    pub fn track_file(&mut self, f: &str) {
        if self.files_set.insert(f.to_string()) {
            self.files.push(f.to_string());
        }
    }

    pub fn summaries(&self) -> Vec<ToolSummary> {
        self.order.iter().map(|k| self.data[k].clone()).collect()
    }

    pub fn files_modified(&self) -> Vec<String> {
        self.files.clone()
    }
}

fn get_str(input: &Value, key: &str) -> String {
    input.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string()
}

/// `input.x as number || input.y as number || undefined` for numeric fields.
fn num_or(input: &Value, keys: &[&str]) -> Option<f64> {
    for k in keys {
        if let Some(n) = input.get(*k).and_then(|v| v.as_f64()) {
            if n != 0.0 && !n.is_nan() {
                return Some(n);
            }
        }
    }
    None
}

fn extract_patch_file_paths(patch: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for line in patch.split('\n') {
        let m = crate::re!(r"^\*\*\* (?:Add|Update|Delete) File: ([^\t\r\n]+)")
            .captures(line)
            .or_else(|| crate::re!(r"^[-+]{3}[\s\x{FEFF}]+(?:[ab]/)?([^\t\r\n]+)").captures(line));
        let Some(c) = m else { continue };
        let fp = js::trim(&c[1]).to_string();
        if !fp.is_empty() && fp != "/dev/null" && !out.contains(&fp) {
            out.push(fp);
        }
    }
    out
}

fn truncate_params(input: &Value, max: usize) -> String {
    let Some(obj) = input.as_object() else { return String::new() };
    obj.iter()
        .map(|(k, v)| {
            let s = match v {
                Value::String(s) => s.clone(),
                other => js::stringify(other),
            };
            format!("{k}={}", truncate(&s, max))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn parse_match_count(r: &str) -> Option<f64> {
    let c = crate::re!(r"(?i)(?:found|matched)[\s\x{FEFF}]+([0-9]+)")
        .captures(r)
        .or_else(|| crate::re!(r"(?i)([0-9]+)[\s\x{FEFF}]+(?:match|result|hit)").captures(r))?;
    Some(js::parse_int(&c[1]))
}

fn parse_file_count(r: &str) -> Option<f64> {
    let c = crate::re!(r"(?i)(?:found|returned)[\s\x{FEFF}]+([0-9]+)")
        .captures(r)
        .or_else(|| crate::re!(r"(?i)([0-9]+)[\s\x{FEFF}]+(?:file|match|result|entr)").captures(r))?;
    Some(js::parse_int(&c[1]))
}

pub fn is_thinking_tool(name: &str) -> bool {
    js::to_lower(name).contains("think")
}

/// `extractAnthropicToolData(messages, config)`; messages are `{ role, content: [...] }` JSON values.
pub fn extract_anthropic_tool_data(messages: &[Value], config: &Config) -> (Vec<ToolSummary>, Vec<String>) {
    let mut c = Collector::new(config);
    let first_pass = [
        config.shell.max_chars,
        config.write.max_chars,
        config.edit.max_chars,
        config.mcp.result_chars,
        config.task.subagent_result_chars,
        config.mcp.thinking_tools.max_reasoning_chars,
    ]
    .into_iter()
    .max()
    .unwrap();
    let mut results: std::collections::HashMap<String, (String, bool)> = Default::default();
    for msg in messages {
        let Some(items) = msg.get("content").and_then(|c| c.as_array()) else { continue };
        for item in items {
            if item.get("type").and_then(|t| t.as_str()) != Some("tool_result") {
                continue;
            }
            let Some(id) = item.get("tool_use_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) else { continue };
            let text = match item.get("content") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(a)) => a
                    .iter()
                    .find(|c| c.get("type").and_then(|t| t.as_str()) == Some("text"))
                    .and_then(|c| c.get("text"))
                    .filter(|t| js::truthy(Some(t)))
                    .map(js_string)
                    .unwrap_or_default(),
                _ => String::new(),
            };
            if !text.is_empty() {
                let is_err = item.get("is_error") == Some(&Value::Bool(true));
                results.insert(id.to_string(), (js::head(&text, first_pass), is_err));
            }
        }
    }
    let empty = Value::Object(Map::new());
    for msg in messages {
        let Some(items) = msg.get("content").and_then(|c| c.as_array()) else { continue };
        for item in items {
            if item.get("type").and_then(|t| t.as_str()) != Some("tool_use") {
                continue;
            }
            let name = match item.get("name") {
                Some(v) if js::truthy(Some(v)) => js_string(v),
                _ => continue,
            };
            if SKIP_TOOLS.contains(&name.as_str()) {
                continue;
            }
            let input = match item.get("input") {
                Some(v) if js::truthy(Some(v)) => v,
                _ => &empty,
            };
            let entry = item.get("id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).and_then(|id| results.get(id));
            let result = entry.map(|e| e.0.as_str());
            let is_error = entry.map(|e| e.1).unwrap_or(false);
            let fp = {
                let a = get_str(input, "file_path");
                if a.is_empty() { get_str(input, "path") } else { a }
            };
            let r80 = result.map(|r| js::head(r, 80));
            let n = name.as_str();
            if SHELL_TOOLS.contains(&n) {
                let cmd = first_truthy(Some(input), &["command", "cmd"]);
                let exit = extract_exit_code(result);
                let errored = is_error || exit.is_some_and(|e| e != 0.0);
                let tail = result.filter(|r| !r.is_empty()).map(|r| util::stdout_tail(r, config.shell.stdout_lines));
                let err_msg = if errored { result.filter(|r| !r.is_empty()).map(|r| js::head(r, config.shell.max_chars)) } else { None };
                let data = SampleData::Shell {
                    command: cmd.clone(),
                    exit_code: exit,
                    stdout_tail: tail.filter(|t| !t.is_empty()),
                    errored,
                    error_message: err_msg.filter(|t| !t.is_empty()),
                };
                c.add("Bash", shell_summary(&cmd, result), AddOpts { data: Some(data), is_error: errored, ..Default::default() });
            } else if READ_TOOLS.contains(&n) {
                let line_start = num_or(input, &["offset", "start_line"]);
                let limit = num_or(input, &["limit"]);
                let line_end = match limit {
                    Some(l) => Some(line_start.unwrap_or(1.0) + l - 1.0),
                    None => num_or(input, &["end_line"]),
                }
                .filter(|v| *v != 0.0 && !v.is_nan());
                let data = SampleData::Read { file_path: fp.clone(), line_start, line_end };
                c.add(
                    &name,
                    with_result(&file_summary("read", &fp, None, false), r80.as_deref()),
                    AddOpts { data: Some(data), file_path: Some(fp.clone()), ..Default::default() },
                );
            } else if WRITE_TOOLS.contains(&n) {
                let content = {
                    let a = get_str(input, "content");
                    if a.is_empty() { get_str(input, "file_text") } else { a }
                };
                let is_new: Option<bool> = if ["Create", "create", "create_file"].contains(&n) {
                    Some(true)
                } else if let Some(r) = result.filter(|r| !r.is_empty()) {
                    if crate::re!(r"(?i)(?-u:\b)(created|new file|overwr)").is_match(r) {
                        Some(crate::re!(r"(?i)(?-u:\b)(created|new file)(?-u:\b)").is_match(r))
                    } else {
                        None
                    }
                } else {
                    None
                };
                let (diff, stats) = if !content.is_empty() {
                    let d = util::format_new_file_diff(&content, &fp, 200);
                    let s = util::count_diff_stats(&d);
                    (Some(d), Some(s))
                } else {
                    (None, None)
                };
                let err = if is_error { result.filter(|r| !r.is_empty()).map(|r| js::head(r, config.write.max_chars)) } else { None };
                let data = SampleData::Write {
                    file_path: fp.clone(),
                    is_new_file: is_new,
                    diff,
                    diff_stats: stats,
                    error_message: err.filter(|e| !e.is_empty()),
                };
                c.add(
                    &name,
                    with_result(&file_summary("write", &fp, stats, is_new.unwrap_or(false)), r80.as_deref()),
                    AddOpts { data: Some(data), file_path: Some(fp.clone()), is_write: true, is_error },
                );
            } else if EDIT_TOOLS.contains(&n) {
                let old = {
                    let a = get_str(input, "old_string");
                    if a.is_empty() { get_str(input, "old_str") } else { a }
                };
                let new = {
                    let a = get_str(input, "new_string");
                    if a.is_empty() { get_str(input, "new_str") } else { a }
                };
                let patch = ["input", "patch", "content"].iter().map(|k| get_str(input, k)).find(|s| !s.is_empty()).unwrap_or_default();
                let patch_files = if patch.is_empty() { vec![] } else { extract_patch_file_paths(&patch) };
                let target = if !fp.is_empty() { fp.clone() } else { patch_files.first().cloned().unwrap_or_default() };
                let (diff, stats) = if !old.is_empty() || !new.is_empty() {
                    let d = util::format_edit_diff(&old, &new, &target, 200);
                    let s = util::count_diff_stats(&d);
                    (Some(d), Some(s))
                } else if !patch.is_empty() && !patch_files.is_empty() {
                    let d = truncate(&patch, config.edit.max_chars);
                    let s = util::count_diff_stats(&d);
                    (Some(d), Some(s))
                } else {
                    (None, None)
                };
                let err = if is_error { result.filter(|r| !r.is_empty()).map(|r| js::head(r, config.edit.max_chars)) } else { None };
                let data = SampleData::Edit { file_path: target.clone(), diff: diff.filter(|d| !d.is_empty()), diff_stats: stats, error_message: err.filter(|e| !e.is_empty()) };
                c.add(
                    &name,
                    with_result(&file_summary("edit", &target, stats, false), r80.as_deref()),
                    AddOpts { data: Some(data), file_path: Some(target.clone()), is_write: true, is_error },
                );
                for f in &patch_files {
                    c.track_file(f);
                }
            } else if GREP_TOOLS.contains(&n) {
                let pattern = first_truthy(Some(input), &["pattern", "query"]);
                let target = first_truthy(Some(input), &["path"]);
                let mc = result.filter(|r| !r.is_empty()).and_then(parse_match_count);
                let data = SampleData::Grep {
                    pattern: pattern.clone(),
                    target_path: Some(target.clone()).filter(|t| !t.is_empty()),
                    match_count: mc,
                };
                c.add("Grep", with_result(&grep_summary(&pattern, Some(&target)), r80.as_deref()), AddOpts { data: Some(data), ..Default::default() });
            } else if GLOB_TOOLS.contains(&n) {
                let pattern = first_truthy(Some(input), &["pattern", "path"]);
                let rc = result.filter(|r| !r.is_empty()).and_then(parse_file_count);
                let data = SampleData::Glob { pattern: pattern.clone(), result_count: rc };
                c.add("Glob", with_result(&glob_summary(&pattern), r80.as_deref()), AddOpts { data: Some(data), ..Default::default() });
            } else if FETCH_TOOLS.contains(&n) {
                let url = first_truthy(Some(input), &["url"]);
                let data = SampleData::Fetch { url: url.clone(), result_preview: result.filter(|r| !r.is_empty()).map(|r| js::head(r, 100)) };
                c.add("WebFetch", fetch_summary(&url), AddOpts { data: Some(data), ..Default::default() });
            } else if SEARCH_TOOLS.contains(&n) {
                let query = first_truthy(Some(input), &["query"]);
                let rc = result.filter(|r| !r.is_empty()).and_then(parse_match_count);
                let prev = result.filter(|r| !r.is_empty()).map(|r| js::head(r, 100)).filter(|p| !p.is_empty());
                let data = SampleData::Search { query: query.clone(), result_count: rc, result_preview: prev };
                c.add("WebSearch", search_summary(&query), AddOpts { data: Some(data), ..Default::default() });
            } else if TASK_TOOLS.contains(&n) {
                let desc = first_truthy(Some(input), &["description"]);
                let at = Some(first_truthy(Some(input), &["subagent_type"])).filter(|s| !s.is_empty());
                let data = SampleData::Task { description: desc.clone(), agent_type: at.clone(), result_summary: None };
                c.add("Task", subagent_summary(&desc, at.as_deref()), AddOpts { data: Some(data), ..Default::default() });
            } else if TASK_OUTPUT_TOOLS.contains(&n) {
                let desc = first_truthy(Some(input), &["content", "result"]);
                let at = Some(first_truthy(Some(input), &["subagent_type"])).filter(|s| !s.is_empty());
                let data = SampleData::Task {
                    description: desc.clone(),
                    agent_type: at.clone(),
                    result_summary: result.filter(|r| !r.is_empty()).map(|r| js::head(r, 100)),
                };
                c.add("TaskOutput", subagent_summary(&desc, at.as_deref()), AddOpts { data: Some(data), ..Default::default() });
            } else if ASK_TOOLS.contains(&n) {
                let q = truncate(&first_truthy(Some(input), &["question", "prompt"]), 80);
                c.add("AskUserQuestion", format!("ask: \"{q}\""), AddOpts { data: Some(SampleData::Ask { question: q }), ..Default::default() });
            } else if n.starts_with("mcp__") || n.contains("___") || n.contains('-') {
                if config.mcp.thinking_tools.extract_reasoning && is_thinking_tool(n) {
                    let max = config.mcp.thinking_tools.max_reasoning_chars;
                    let thought = truncate(&first_truthy(Some(input), &["thought"]), max);
                    let outcome = truncate(&first_truthy(Some(input), &["outcome"]), max);
                    let step = input.get("step_number").and_then(|v| v.as_f64());
                    let step_label = match step {
                        Some(s) if s != 0.0 && !s.is_nan() => format!(" #{}", js::num(s)),
                        _ => String::new(),
                    };
                    let pick = if !thought.is_empty() {
                        thought.clone()
                    } else if !outcome.is_empty() {
                        outcome.clone()
                    } else {
                        "thinking".into()
                    };
                    let label = format!("reasoning step{step_label}: {}", truncate(&pick, 60));
                    c.add(&name, label, AddOpts { data: Some(SampleData::Reasoning { tool_name: name.clone() }), ..Default::default() });
                } else {
                    let params = truncate_params(input, config.mcp.param_chars);
                    let data = SampleData::Mcp {
                        tool_name: name.clone(),
                        params: Some(params).filter(|p| !p.is_empty()),
                        result: result.filter(|r| !r.is_empty()).map(|r| js::head(r, config.mcp.result_chars)),
                    };
                    let args = js::head(&js::stringify(input), config.mcp.param_chars);
                    c.add(&name, mcp_summary(&name, &args, r80.as_deref()), AddOpts { data: Some(data), ..Default::default() });
                }
            } else {
                let params = truncate_params(input, config.mcp.param_chars);
                let data = SampleData::Mcp {
                    tool_name: name.clone(),
                    params: Some(params).filter(|p| !p.is_empty()),
                    result: result.filter(|r| !r.is_empty()).map(|r| js::head(r, config.mcp.result_chars)),
                };
                let args = js::head(&js::stringify(input), config.mcp.param_chars);
                c.add(&name, with_result(&format!("{name}({args})"), r80.as_deref()), AddOpts { data: Some(data), ..Default::default() });
            }
        }
    }
    (c.summaries(), c.files_modified())
}

/// `extractThinkingHighlights(messages, maxHighlights?, config)`
pub fn thinking_highlights(messages: &[Value], limit: usize) -> Vec<String> {
    let mut out = vec![];
    for msg in messages {
        if out.len() >= limit {
            break;
        }
        let Some(items) = msg.get("content").and_then(|c| c.as_array()) else { continue };
        for item in items {
            if out.len() >= limit {
                break;
            }
            if item.get("type").and_then(|t| t.as_str()) != Some("thinking") {
                continue;
            }
            let text = first_truthy(Some(item), &["thinking", "text"]);
            if js::len(&text) > 20 {
                let first = text.split(['.', '\n']).next().map(js::trim).unwrap_or("");
                if !first.is_empty() {
                    out.push(truncate(first, 200));
                }
            }
        }
    }
    out
}
