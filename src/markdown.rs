//! `generateHandoffMarkdown` (src/utils/markdown.ts). Byte parity is checked by the oracle differential.

use crate::config::Config;
use crate::js::{self, Date};
use crate::types::*;

pub type MdResult = Result<String, String>;

const INVALID_TIME: &str = "Invalid time value";

pub fn safe_path(p: &str) -> String {
    let home = crate::util::home_str();
    let t = if p == home || p.starts_with(&format!("{home}/")) { format!("~{}", &p[home.len()..]) } else { p.to_string() };
    t.replace('`', "\\`")
}

fn path_is_inside(candidate: &str, root: &str) -> bool {
    if candidate.is_empty() || root.is_empty() || !candidate.starts_with('/') {
        return false;
    }
    let c = candidate.trim_end_matches('/');
    let r = root.trim_end_matches('/');
    c == r || c.starts_with(&format!("{r}/"))
}

fn display_path(p: &str, cwd: Option<&str>, c: &Config) -> String {
    if c.handoff.path_policy == "raw" {
        return p.replace('`', "\\`");
    }
    if let Some(cwd) = cwd.filter(|c| !c.is_empty()) {
        if path_is_inside(p, cwd) {
            let rel = if p == cwd {
                ".".to_string()
            } else {
                format!("./{}", js::slice(p, js::len(cwd) as i64, None).trim_start_matches('/'))
            };
            return rel.replace('`', "\\`");
        }
    }
    safe_path(p)
}

pub fn format_timestamp(d: &Date) -> Result<String, String> {
    let iso = d.iso().ok_or_else(|| INVALID_TIME.to_string())?;
    let s = iso.replacen('T', " ", 1);
    Ok(match crate::re!(r"\.[0-9]{3}Z\z").find(&s) {
        Some(m) => format!("{} UTC", &s[..m.start()]),
        None => s,
    })
}

fn format_duration(ms: f64) -> String {
    if ms < 60_000.0 {
        format!("{} sec", js::num(1f64.max(js::round(ms / 1000.0))))
    } else {
        format!("{} min", js::num(js::round(ms / 60_000.0)))
    }
}

pub fn truncate_with_marker(text: &str, max: usize) -> String {
    let l = js::len(text);
    if l <= max {
        return text.to_string();
    }
    format!("{}\n\n[...{} chars omitted]", js::head(text, max), js::locale((l - max) as f64))
}

fn slice_n<T>(v: &[T], n: usize) -> &[T] {
    &v[..n.min(v.len())]
}

fn render_source_fidelity(notes: Option<&Notes>, cwd: &str, c: &Config) -> Vec<String> {
    let warnings: Vec<String> = notes
        .map(|n| {
            n.fidelity_warnings
                .iter()
                .map(|w| js::trim(&js::collapse_ws(w)).to_string())
                .filter(|w| !w.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let raw = notes.and_then(|n| n.raw_access.as_ref());
    if raw.is_none() && warnings.is_empty() {
        return vec![];
    }
    let mut lines = vec!["## Source Fidelity".to_string(), String::new()];
    if let Some(r) = raw {
        let kind = if r.kind == "sqlite" { "SQLite database" } else { r.kind };
        let loc = if r.redacted { "path redacted by parser".to_string() } else { format!("`{}`", display_path(&r.path, Some(cwd), c)) };
        lines.push(format!("- **Raw source**: {kind} at {loc}"));
    }
    for w in warnings {
        lines.push(format!("- **Fidelity warning**: {w}"));
    }
    lines.push(String::new());
    lines.push(String::new());
    lines
}

#[allow(clippy::too_many_arguments)]
pub fn generate(
    session: &Session,
    messages: &[Message],
    files_modified: &[String],
    pending_tasks: &[String],
    tool_summaries: &[ToolSummary],
    notes: Option<&Notes>,
    c: &Config,
    timeline: &[Event],
) -> MdResult {
    let label = crate::registry::label(&session.source);
    let mut l: Vec<String> = vec![
        "# Session Handoff Context".into(),
        String::new(),
        String::new(),
        "## Session Overview".into(),
        String::new(),
        "| Field | Value |".into(),
        "|-------|-------|".into(),
        format!("| **Source** | {label} |"),
        format!("| **Session ID** | `{}` |", session.id),
        format!("| **Working Directory** | `{}` |", display_path(&session.cwd, None, c)),
    ];
    if !session.original_path.is_empty() {
        l.push(format!("| **Session File** | `{}` |", display_path(&session.original_path, Some(&session.cwd), c)));
    }
    if let Some(repo) = session.repo.as_ref().filter(|r| !r.is_empty()) {
        let br = match session.branch.as_ref().filter(|b| !b.is_empty()) {
            Some(b) => format!(" @ `{b}`"),
            None => String::new(),
        };
        l.push(format!("| **Repository** | {repo}{br} |"));
    }
    if let Some(m) = session.model.as_ref().filter(|m| !m.is_empty()) {
        l.push(format!("| **Model** | {m} |"));
    }
    if let Some(sha) = session.git_sha.as_ref().filter(|s| !s.is_empty()) {
        l.push(format!("| **Git SHA** | `{}` |", js::head(sha, 12)));
    }
    if let Some(nm) = notes.and_then(|n| n.model.as_ref()).filter(|m| !m.is_empty()) {
        if Some(nm) != session.model.as_ref() {
            l.push(format!("| **Model** | {nm} |"));
        }
    }
    l.push(format!("| **Last Active** | {} |", format_timestamp(&session.updated_at)?));
    if let Some(n) = notes {
        if let Some((i, o)) = n.token_usage {
            if i > 0.0 || o > 0.0 {
                l.push(format!("| **Tokens Used** | {} in / {} out |", js::locale(i), js::locale(o)));
            }
        }
        if let Some((cr, rd)) = n.cache_tokens {
            if rd > 0.0 || cr > 0.0 {
                l.push(format!("| **Cache Tokens** | {} read / {} created |", js::locale(rd), js::locale(cr)));
            }
        }
        if let Some(t) = n.thinking_tokens {
            if t > 0.0 {
                l.push(format!("| **Thinking Tokens** | {} |", js::locale(t)));
            }
        }
        if let Some(a) = n.active_time_ms {
            if a != 0.0 && !a.is_nan() {
                l.push(format!("| **Active Time** | {} |", format_duration(a)));
            }
        }
    }
    l.push(format!("| **Files Modified** | {} |", files_modified.len()));
    l.push(format!("| **Messages** | {} |", messages.len()));
    l.push(String::new());
    l.push(String::new());
    l.extend(render_source_fidelity(notes, &session.cwd, c));
    if let Some(s) = session.summary.as_ref().filter(|s| !s.is_empty()) {
        l.extend(["## Summary".into(), String::new(), format!("> {s}"), String::new(), String::new()]);
    }
    if let Some(cs) = notes.and_then(|n| n.compact_summary.as_ref()).filter(|s| !s.is_empty()) {
        l.extend(["## Session Context (Compacted)".into(), String::new(), format!("> {cs}"), String::new(), String::new()]);
    }
    if let Some(fa) = messages.iter().rev().find(|m| m.role == Role::Assistant && !m.content.is_empty()) {
        l.extend([
            "## Current State".into(),
            String::new(),
            truncate_with_marker(&fa.content, c.handoff.final_answer_chars),
            String::new(),
            String::new(),
        ]);
    }
    if let Some(n) = notes {
        if !n.subagent_results.is_empty() {
            l.extend(render_subagent_results(&n.subagent_results, c));
        }
        if !n.reasoning.is_empty() {
            l.push("## Key Decisions".into());
            l.push(String::new());
            for t in slice_n(&n.reasoning, c.thinking.max_highlights) {
                l.push(format!("- {t}"));
            }
            l.push(String::new());
            l.push(String::new());
        }
        if !n.reasoning_steps.is_empty() {
            l.extend(render_reasoning_chain(&n.reasoning_steps));
        }
    }
    l.extend(render_recent_activity(timeline, messages, c)?);
    if c.handoff.include_tool_appendix && !tool_summaries.is_empty() {
        l.push("## Tool Activity".into());
        l.push(String::new());
        l.extend(render_tool_activity(tool_summaries, c));
        l.push(String::new());
    }
    if !files_modified.is_empty() {
        l.push("## Files Modified".into());
        l.push(String::new());
        for f in files_modified {
            l.push(format!("- `{}`", display_path(f, Some(&session.cwd), c)));
        }
        l.push(String::new());
        l.push(String::new());
    }
    if !pending_tasks.is_empty() {
        l.push("## Pending Tasks".into());
        l.push(String::new());
        for t in pending_tasks {
            l.push(format!("- [ ] {t}"));
        }
        l.push(String::new());
        l.push(String::new());
    }
    if !session.original_path.is_empty() {
        l.push("## Session Origin".into());
        l.push(String::new());
        l.push(format!("This session was extracted from **{label}** session data."));
        l.push(format!("- **Session file**: `{}`", display_path(&session.original_path, Some(&session.cwd), c)));
        l.push(format!("- **Session ID**: `{}`", session.id));
        if !session.cwd.is_empty() {
            l.push(format!("- **Project directory**: `{}`", display_path(&session.cwd, None, c)));
        }
        l.push(String::new());
        l.push("> To access the raw session data, inspect the file path above.".into());
        l.push(String::new());
    }
    l.push("---".into());
    l.push(String::new());
    l.push("**You are continuing this session. Pick up exactly where it left off \u{2014} review the conversation above, check pending tasks, and keep going.**".into());
    Ok(l.join("\n"))
}

fn ts_suffix(t: &Option<Date>) -> Result<String, String> {
    match t {
        Some(d) => Ok(format!(" ({})", format_timestamp(d)?)),
        None => Ok(String::new()),
    }
}

fn render_recent_activity(timeline: &[Event], messages: &[Message], c: &Config) -> Result<Vec<String>, String> {
    let window = c.handoff.timeline_window;
    let msg_window = window.min(c.recent_messages);
    let events: Vec<Event> = if window == 0 {
        vec![]
    } else if !timeline.is_empty() {
        let mut t = timeline.to_vec();
        crate::util::stable_sort_by(&mut t, |a, b| a.sequence - b.sequence);
        crate::util::tail_slice(&t, window).to_vec()
    } else {
        crate::util::tail_slice(messages, msg_window).iter().enumerate().map(|(i, m)| Event::message(m, i)).collect()
    };
    if events.is_empty() {
        return Ok(vec![]);
    }
    let mut l = vec!["## Recent Conversation".to_string(), String::new()];
    for e in &events {
        let ts = ts_suffix(&e.timestamp)?;
        match e.kind {
            EventKind::Message => {
                let role = match e.role {
                    Some(Role::User) => "User",
                    Some(Role::System) => "System",
                    _ => "Assistant",
                };
                l.push(format!("### {role}{ts}"));
                l.push(String::new());
                if let Some(content) = e.content.as_ref().filter(|c| !c.is_empty()) {
                    let ell = if js::len(content) > c.max_message_chars { "…" } else { "" };
                    l.push(format!("{}{ell}", js::head(content, c.max_message_chars)));
                }
                l.push(String::new());
            }
            EventKind::ToolCall | EventKind::ToolResult => {
                let label = if e.kind == EventKind::ToolCall { "Tool Call" } else { "Tool Result" };
                let status = e.status.as_ref().filter(|s| !s.is_empty()).map(|s| format!(" {s}")).unwrap_or_default();
                let name = e.tool_name.as_ref().filter(|s| !s.is_empty()).map(|s| format!(": {s}")).unwrap_or_default();
                l.push(format!("### {label}{name}{status}{ts}"));
                l.push(String::new());
                if let Some(args) = e.arguments.as_ref() {
                    if args.as_object().is_some_and(|o| !o.is_empty()) || args.as_array().is_some_and(|a| !a.is_empty()) || args.is_string() && !args.as_str().unwrap().is_empty() {
                        l.push("Arguments:".into());
                        l.push("```json".into());
                        l.push(truncate_with_marker(&js::stringify(args), 500));
                        l.push("```".into());
                        l.push(String::new());
                    }
                }
                if let Some(r) = e.result.as_ref().filter(|r| !r.is_empty()) {
                    l.push(truncate_with_marker(r, c.max_message_chars));
                    l.push(String::new());
                } else if let Some(cn) = e.content.as_ref().filter(|r| !r.is_empty()) {
                    l.push(truncate_with_marker(cn, c.max_message_chars));
                    l.push(String::new());
                }
            }
            _ => {
                let title = match e.kind {
                    EventKind::Lifecycle => "Lifecycle",
                    EventKind::Metadata => "Metadata",
                    _ => "Note",
                };
                let status = e.status.as_ref().filter(|s| !s.is_empty()).map(|s| format!(" {s}")).unwrap_or_default();
                l.push(format!("### {title}{status}{ts}"));
                l.push(String::new());
                let content = e.content.as_ref().filter(|c| !c.is_empty());
                if let Some(cn) = content {
                    l.push(truncate_with_marker(cn, c.max_message_chars));
                }
                if content.is_none() {
                    if let Some(md) = e.metadata.as_ref() {
                        l.push("```json".into());
                        l.push(truncate_with_marker(&js::stringify(md), 500));
                        l.push("```".into());
                    }
                }
                l.push(String::new());
            }
        }
    }
    l.push(String::new());
    Ok(l)
}

fn detect_category(t: &ToolSummary) -> &'static str {
    if let Some(d) = t.samples.first().and_then(|s| s.data.as_ref()) {
        return d.category();
    }
    classify_tool_name(&t.name).unwrap_or("mcp")
}

fn category_order(name: &str) -> f64 {
    let sets: [(&[&str], f64); 11] = [
        (SHELL_TOOLS, 0.0),
        (WRITE_TOOLS, 1.0),
        (EDIT_TOOLS, 2.0),
        (READ_TOOLS, 3.0),
        (GREP_TOOLS, 4.0),
        (GLOB_TOOLS, 5.0),
        (SEARCH_TOOLS, 6.0),
        (FETCH_TOOLS, 7.0),
        (TASK_TOOLS, 8.0),
        (TASK_OUTPUT_TOOLS, 8.0),
        (ASK_TOOLS, 9.0),
    ];
    // Later sets overwrite earlier ones in the TS map; names are unique across sets except none.
    let mut order = 10.0;
    for (set, p) in sets {
        if set.contains(&name) {
            order = p;
        }
    }
    order
}

fn group_mcp(summaries: &[ToolSummary], cap: usize) -> Vec<ToolSummary> {
    let mut result = vec![];
    let mut ns_order: Vec<String> = vec![];
    let mut groups: std::collections::HashMap<String, Vec<ToolSummary>> = Default::default();
    for t in summaries {
        if detect_category(t) != "mcp" || !t.name.starts_with("mcp__") {
            result.push(t.clone());
            continue;
        }
        let parts: Vec<&str> = t.name.split("__").collect();
        if parts.len() < 3 {
            result.push(t.clone());
            continue;
        }
        let ns = parts[1].to_string();
        if !groups.contains_key(&ns) {
            ns_order.push(ns.clone());
        }
        groups.entry(ns).or_default().push(t.clone());
    }
    for ns in ns_order {
        let tools = &groups[&ns];
        if tools.len() == 1 {
            result.push(tools[0].clone());
            continue;
        }
        let mut samples = vec![];
        for t in tools {
            for s in &t.samples {
                if samples.len() < cap {
                    samples.push(s.clone());
                }
            }
        }
        result.push(ToolSummary {
            name: format!("MCP: {ns}"),
            count: tools.iter().map(|t| t.count).sum(),
            error_count: tools.iter().map(|t| t.error_count).sum(),
            samples,
        });
    }
    result
}

fn render_tool_activity(summaries: &[ToolSummary], c: &Config) -> Vec<String> {
    let mut grouped = group_mcp(summaries, c.mcp.max_samples_per_namespace);
    crate::util::stable_sort_by(&mut grouped, |a, b| category_order(&a.name) - category_order(&b.name));
    let mut l = vec![];
    for t in &grouped {
        let cat = detect_category(t);
        match cat {
            "shell" => l.extend(render_shell(t, c)),
            "write" => l.extend(render_write_edit(t, c, true)),
            "edit" => l.extend(render_write_edit(t, c, false)),
            "read" => l.extend(render_read(t, c)),
            "grep" => l.extend(render_grep(t, c)),
            "glob" => l.extend(render_glob(t, c)),
            "search" | "fetch" | "task" | "ask" | "mcp" => l.extend(render_compact(t, cat, c)),
            _ => l.extend(render_fallback(t)),
        }
        l.push(String::new());
    }
    l
}

fn err_str(t: &ToolSummary) -> String {
    if t.error_count > 0 { format!(", {} errors", t.error_count) } else { String::new() }
}

fn render_shell(t: &ToolSummary, c: &Config) -> Vec<String> {
    let mut l = vec![format!("### Shell ({} calls{})", t.count, err_str(t)), String::new()];
    let detailed = slice_n(&t.samples, c.shell.max_samples);
    for s in detailed {
        match &s.data {
            Some(SampleData::Shell { command, exit_code, stdout_tail, errored, error_message }) => {
                l.push(format!("> `$ {command}`"));
                if let Some(code) = exit_code {
                    let tag = if *errored { "  **[ERROR]**" } else { "" };
                    l.push(format!("> Exit: {}{tag}", js::num(*code)));
                }
                if let Some(tail) = stdout_tail.as_ref().filter(|t| !t.is_empty()) {
                    l.push("> ```".into());
                    for tl in tail.split('\n').take(c.shell.stdout_lines) {
                        l.push(format!("> {tl}"));
                    }
                    l.push("> ```".into());
                } else if *errored {
                    if let Some(em) = error_message.as_ref().filter(|e| !e.is_empty()) {
                        l.push("> ```".into());
                        for el in em.split('\n').take(c.shell.stdout_lines) {
                            l.push(format!("> {el}"));
                        }
                        l.push("> ```".into());
                    }
                }
                l.push(String::new());
            }
            _ => {
                l.push(format!("> `{}`", s.summary));
                l.push(String::new());
            }
        }
    }
    let remaining = t.count as i64 - detailed.len() as i64;
    if remaining > 0 {
        let ok = if t.error_count == 0 { " (all exit 0)" } else { "" };
        l.push(format!("*...and {remaining} more shell calls{ok}*"));
        l.push(String::new());
    }
    l
}

fn render_write_edit(t: &ToolSummary, c: &Config, write: bool) -> Vec<String> {
    let title = if write { "Write" } else { "Edit" };
    let mut l = vec![format!("### {title} ({} calls{})", t.count, err_str(t)), String::new()];
    // Intentional: TS DisplayCaps uses config.write for both Write and Edit sections
    // (writeEditDetailed / writeEditDiffLines in markdown.ts); keep for byte parity.
    let cap = c.write.max_samples;
    let diff_lines = c.write.diff_lines;
    let detailed = slice_n(&t.samples, cap);
    for s in detailed {
        let (fp, diff, stats, err, header_extra) = match (&s.data, write) {
            (Some(SampleData::Write { file_path, is_new_file, diff, diff_stats, error_message }), true) => {
                let new_tag = if *is_new_file == Some(true) { " (new file)" } else { "" };
                let st = diff_stats.map(|(a, _)| format!(" (+{} lines)", js::num(a))).unwrap_or_default();
                (file_path, diff, diff_stats, error_message, format!("{new_tag}{st}"))
            }
            (Some(SampleData::Edit { file_path, diff, diff_stats, error_message }), false) => {
                let st = diff_stats.map(|(a, r)| format!(" (+{} -{} lines)", js::num(a), js::num(r))).unwrap_or_default();
                (file_path, diff, diff_stats, error_message, st)
            }
            _ => {
                l.push(format!("> `{}`", s.summary));
                l.push(String::new());
                continue;
            }
        };
        let _ = stats;
        l.push(format!("> **`{fp}`**{header_extra}"));
        if let Some(d) = diff.as_ref().filter(|d| !d.is_empty()) {
            let body: Vec<&str> = d.split('\n').filter(|x| !x.starts_with("---") && !x.starts_with("+++")).collect();
            let capped = slice_n(&body, diff_lines);
            l.push("> ```diff".into());
            for dl in capped {
                l.push(format!("> {dl}"));
            }
            l.push("> ```".into());
            let truncated = body.len() - capped.len();
            if truncated > 0 {
                l.push(format!("> *+{truncated} lines truncated*"));
            }
        }
        if let Some(e) = err.as_ref().filter(|e| !e.is_empty()) {
            l.push("> **Error:**".into());
            l.push("> ```".into());
            for el in e.split('\n').take(3) {
                l.push(format!("> {el}"));
            }
            l.push("> ```".into());
        }
        l.push(String::new());
    }
    let mut overflow = vec![];
    for s in t.samples.iter().skip(cap) {
        match (&s.data, write) {
            (Some(SampleData::Write { file_path, diff_stats, .. }), true) | (Some(SampleData::Edit { file_path, diff_stats, .. }), false) => {
                let st = diff_stats.map(|(a, r)| format!(" (+{} -{})", js::num(a), js::num(r))).unwrap_or_default();
                overflow.push(format!("`{file_path}`{st}"));
            }
            _ => {}
        }
    }
    let remaining = t.count as i64 - detailed.len() as i64;
    if remaining > 0 {
        let list = if overflow.is_empty() { String::new() } else { format!(": {}", overflow.join(", ")) };
        let noun = if write { "writes" } else { "edits" };
        l.push(format!("*...and {remaining} more {noun}{list}*"));
        l.push(String::new());
    }
    l
}

fn num_truthy(n: Option<f64>) -> Option<f64> {
    n.filter(|v| *v != 0.0 && !v.is_nan())
}

fn render_read(t: &ToolSummary, c: &Config) -> Vec<String> {
    let mut l = vec![format!("### Read ({} calls{})", t.count, err_str(t)), String::new()];
    let shown = slice_n(&t.samples, c.read.max_samples);
    for s in shown {
        match &s.data {
            Some(SampleData::Read { file_path, line_start, line_end }) => {
                let range = match (num_truthy(*line_start), num_truthy(*line_end)) {
                    (Some(a), Some(b)) => format!(" (lines {}-{})", js::num(a), js::num(b)),
                    (Some(a), None) => format!(" (from line {})", js::num(a)),
                    _ => String::new(),
                };
                l.push(format!("- `{file_path}`{range}"));
            }
            _ => l.push(format!("- `{}`", s.summary)),
        }
    }
    let remaining = t.count as i64 - shown.len() as i64;
    if remaining > 0 {
        l.push(format!("- *...and {remaining} more files read*"));
    }
    l.push(String::new());
    l
}

fn render_grep(t: &ToolSummary, c: &Config) -> Vec<String> {
    let mut l = vec![format!("### Grep ({} calls{})", t.count, err_str(t)), String::new()];
    let shown = slice_n(&t.samples, c.grep.max_samples);
    for s in shown {
        match &s.data {
            Some(SampleData::Grep { pattern, target_path, match_count }) => {
                let p = target_path.as_ref().filter(|t| !t.is_empty()).map(|t| format!(" in `{t}`")).unwrap_or_default();
                let cnt = match_count.map(|m| format!(" \u{2014} {} matches", js::num(m))).unwrap_or_default();
                l.push(format!("- `\"{pattern}\"`{p}{cnt}"));
            }
            _ => l.push(format!("- `{}`", s.summary)),
        }
    }
    let remaining = t.count as i64 - shown.len() as i64;
    if remaining > 0 {
        l.push(format!("- *...and {remaining} more grep searches*"));
    }
    l.push(String::new());
    l
}

fn render_glob(t: &ToolSummary, c: &Config) -> Vec<String> {
    let mut l = vec![format!("### Glob ({} calls{})", t.count, err_str(t)), String::new()];
    let shown = slice_n(&t.samples, c.grep.max_samples);
    for s in shown {
        match &s.data {
            Some(SampleData::Glob { pattern, result_count }) => {
                let cnt = result_count.map(|m| format!(" \u{2014} {} files", js::num(m))).unwrap_or_default();
                l.push(format!("- `{pattern}`{cnt}"));
            }
            _ => l.push(format!("- `{}`", s.summary)),
        }
    }
    let remaining = t.count as i64 - shown.len() as i64;
    if remaining > 0 {
        l.push(format!("- *...and {remaining} more glob calls*"));
    }
    l.push(String::new());
    l
}

fn render_compact(t: &ToolSummary, cat: &str, c: &Config) -> Vec<String> {
    let label = match cat {
        "search" => "Search",
        "fetch" => "Fetch",
        "task" => "Task",
        "ask" => "Ask",
        "mcp" => "MCP",
        _ => t.name.as_str(),
    };
    let mut l = vec![format!("### {label} ({} calls{})", t.count, err_str(t)), String::new()];
    let cap = if cat == "search" || cat == "fetch" { c.grep.max_samples } else { c.mcp.max_samples_per_namespace };
    let shown = slice_n(&t.samples, cap);
    for s in shown {
        l.push(format!("- {}", format_compact(s)));
    }
    let remaining = t.count as i64 - shown.len() as i64;
    if remaining > 0 {
        l.push(format!("- *...and {remaining} more*"));
    }
    l.push(String::new());
    l
}

fn nonempty(s: &Option<String>) -> Option<&str> {
    s.as_deref().filter(|s| !s.is_empty())
}

fn format_compact(s: &ToolSample) -> String {
    match &s.data {
        None => format!("`{}`", s.summary),
        Some(SampleData::Search { query, result_count, result_preview }) => {
            let cnt = result_count.map(|r| format!(" \u{2014} {} results", js::num(r))).unwrap_or_default();
            let prev = nonempty(result_preview).map(|p| format!(" \"{}...\"", js::head(p, 60))).unwrap_or_default();
            format!("\"{query}\"{cnt}{prev}")
        }
        Some(SampleData::Fetch { url, result_preview }) => {
            let prev = nonempty(result_preview).map(|p| format!(" \u{2014} \"{p}...\"")).unwrap_or_default();
            format!("`{url}`{prev}")
        }
        Some(SampleData::Task { description, agent_type, result_summary }) => {
            let a = nonempty(agent_type).map(|a| format!(" (type: `{a}`)")).unwrap_or_default();
            let r = nonempty(result_summary).map(|r| format!(" \u{2014} \"{r}\"")).unwrap_or_default();
            format!("\"{description}\"{a}{r}")
        }
        Some(SampleData::Ask { question }) => format!("\"{question}\""),
        Some(SampleData::Mcp { tool_name, params, result }) => {
            let p = nonempty(params).map(|p| format!("({p})")).unwrap_or_default();
            let r = nonempty(result).map(|r| format!(" \u{2014} \"{r}\"")).unwrap_or_default();
            format!("`{tool_name}{p}`{r}")
        }
        _ => format!("`{}`", s.summary),
    }
}

fn render_subagent_results(results: &[SubagentResult], c: &Config) -> Vec<String> {
    let mut l = vec!["## Subagent Results".to_string(), String::new()];
    for r in results {
        l.push(format!("### {} ({})", r.description, r.task_id));
        match (r.status.as_str(), nonempty(&r.result)) {
            ("completed", Some(res)) => {
                let max = c.task.subagent_result_chars;
                let text = if js::len(res) > max { format!("{}\u{2026}", js::head(res, max)) } else { res.to_string() };
                for line in text.split('\n') {
                    l.push(format!("> {line}"));
                }
            }
            ("completed", None) => l.push("> ✅ Completed".into()),
            _ => l.push(format!("> \u{26a0}\u{fe0f} {}", js::capitalize(&r.status))),
        }
        if r.tool_call_count > 0 {
            l.push(format!("> Tools used: {}", r.tool_call_count));
        }
        l.push(String::new());
    }
    l.push(String::new());
    l
}

fn render_reasoning_chain(steps: &[ReasoningStep]) -> Vec<String> {
    let mut l = vec!["## Reasoning Chain".to_string(), String::new()];
    for s in steps {
        let label = format!("**{}** (step {}/{})", js::capitalize(&s.purpose), s.step_number, s.total_steps);
        let thought = if js::len(&s.thought) > 200 { format!("{}\u{2026}", js::head(&s.thought, 200)) } else { s.thought.clone() };
        let mut line = format!("{}. {label}: {thought}", s.step_number);
        if !s.next_action.is_empty() {
            line.push_str(&format!("\n   \u{2192} Next: {}", s.next_action));
        }
        l.push(line);
    }
    l.push(String::new());
    l.push(String::new());
    l
}

fn render_fallback(t: &ToolSummary) -> Vec<String> {
    let mut l = vec![format!("### {} ({} calls)", t.name, t.count), String::new()];
    for s in slice_n(&t.samples, 5) {
        l.push(format!("- `{}`", s.summary));
    }
    let remaining = t.count as i64 - t.samples.len().min(5) as i64;
    if remaining > 0 {
        l.push(format!("- *...and {remaining} more*"));
    }
    l.push(String::new());
    l
}
