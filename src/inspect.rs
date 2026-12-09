//! `continues inspect <session-id>` (src/commands/inspect.ts).

use crate::cli::Global;
use crate::js;
use crate::registry;
use crate::resume;
use crate::term::*;
use crate::types::{classify_tool_name, Context, Session};
use crate::util;
use serde_json::Value;

fn session_format(s: &Session) -> &'static str {
    match s.source.as_str() {
        "claude" | "codex" | "droid" | "cursor" => "jsonl",
        "antigravity" => {
            if s.id.starts_with("legacy:") {
                if s.original_path.ends_with(".jsonl") {
                    return "jsonl";
                }
                if s.original_path.ends_with(".json") {
                    return "json";
                }
            }
            "binary"
        }
        "vibe" => "binary",
        "gemini" | "amp" | "kiro" | "cline" | "roo-code" | "kilo-code" => "json",
        "crush" | "opencode" | "devin" | "agy" => "sqlite",
        "copilot" => "yaml",
        _ => "jsonl",
    }
}

fn format_bytes(b: f64) -> String {
    if b < 1024.0 {
        format!("{} B", js::num(b))
    } else if b < 1024.0 * 1024.0 {
        format!("{} KB", js::to_fixed(b / 1024.0, 1))
    } else if b < 1024.0 * 1024.0 * 1024.0 {
        format!("{} MB", js::to_fixed(b / (1024.0 * 1024.0), 1))
    } else {
        format!("{} GB", js::to_fixed(b / (1024.0 * 1024.0 * 1024.0), 1))
    }
}

fn bar(frac: f64, width: usize) -> String {
    let filled = (js::round(frac * width as f64).max(0.0) as usize).min(width);
    format!("{}{}", "\u{2588}".repeat(filled), "\u{2591}".repeat(width - filled))
}

fn pad(s: &str, w: usize) -> String {
    js::pad_end(s, w)
}
fn rpad(s: impl ToString, w: usize) -> String {
    js::pad_start(&s.to_string(), w)
}

fn count_lines(p: &str) -> f64 {
    let Ok(buf) = std::fs::read(p) else { return 0.0 };
    let mut n = buf.iter().filter(|b| **b == b'\n').count();
    if !buf.is_empty() && *buf.last().unwrap() != b'\n' {
        n += 1;
    }
    n as f64
}

struct FileInfo {
    name: String,
    size: f64,
    lines: f64,
}

fn list_dir(dir: &str) -> Vec<FileInfo> {
    let Some(entries) = util::read_dir_sorted(dir) else { return vec![] };
    entries
        .into_iter()
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let fp = util::join(dir, &[&name]);
            let size = std::fs::metadata(&fp).map(|m| m.len() as f64).unwrap_or(0.0);
            FileInfo { lines: count_lines(&fp), name, size }
        })
        .collect()
}

/// Insertion-ordered counter (JS `Map`).
#[derive(Default)]
struct Counts(Vec<(String, usize)>);
impl Counts {
    fn add(&mut self, k: &str) {
        match self.0.iter_mut().find(|(x, _)| x == k) {
            Some(e) => e.1 += 1,
            None => self.0.push((k.to_string(), 1)),
        }
    }
    fn get(&self, k: &str) -> usize {
        self.0.iter().find(|(x, _)| x == k).map(|e| e.1).unwrap_or(0)
    }
    fn total(&self) -> usize {
        self.0.iter().map(|e| e.1).sum()
    }
    fn sorted(&self) -> Vec<(String, usize)> {
        let mut v = self.0.clone();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v
    }
}

fn category_label(c: &str) -> &str {
    match c {
        "shell" => "Shell/Bash",
        "read" => "Read",
        "write" => "Write",
        "edit" => "Edit",
        "grep" | "glob" => "Grep/Glob",
        "search" => "Search",
        "fetch" => "Fetch",
        "task" => "Task (subagent)",
        "ask" => "Ask",
        "mcp" => "MCP",
        "reasoning" => "Reasoning",
        other => other,
    }
}

/// `analyzeRawMessages` -> (events, event total, blocks, tools, model)
fn analyze(messages: &[Value]) -> (Counts, usize, Counts, Counts, Option<String>) {
    let (mut ev, mut bl, mut tl) = (Counts::default(), Counts::default(), Counts::default());
    let mut model: Option<String> = None;
    let mut counted = 0;
    for m in messages {
        if !m.is_object() {
            continue;
        }
        let ty = match m.get("type") {
            Some(v) if js::truthy(Some(v)) => crate::types::js_string(v),
            _ => "unknown".into(),
        };
        ev.add(&ty);
        counted += 1;
        if model.is_none() && js::truthy(m.get("model")) {
            model = Some(crate::types::js_string(&m["model"]));
        }
        let Some(Value::Array(content)) = m.get("message").and_then(|x| x.get("content")) else { continue };
        for blk in content {
            let bt = match blk.get("type") {
                Some(v) if js::truthy(Some(v)) => crate::types::js_string(v),
                _ => "unknown".into(),
            };
            bl.add(&bt);
            if bt == "tool_use" {
                if let Some(name) = blk.get("name").filter(|n| js::truthy(Some(n))) {
                    if let Some(cat) = classify_tool_name(&crate::types::js_string(name)) {
                        tl.add(category_label(cat));
                    }
                }
            }
        }
    }
    (ev, counted, bl, tl, model)
}

struct Subagent {
    name: String,
    lines: f64,
    killed: bool,
    tools: usize,
}

fn analyze_subagents(session_dir: &str) -> Vec<Subagent> {
    let dir = util::join(session_dir, &["subagents"]);
    let mut out = vec![];
    for f in list_dir(&dir) {
        if !f.name.ends_with(".jsonl") {
            continue;
        }
        let msgs = util::read_jsonl(&util::join(&dir, &[&f.name]));
        let (mut tools, mut killed) = (0, false);
        for m in &msgs {
            if m.get("type").and_then(|t| t.as_str()) != Some("assistant") {
                continue;
            }
            let Some(Value::Array(content)) = m.get("message").and_then(|x| x.get("content")) else { continue };
            for b in content {
                if b.get("type").and_then(|t| t.as_str()) == Some("tool_use") {
                    tools += 1;
                }
            }
            for b in content {
                if b.get("type").and_then(|t| t.as_str()) == Some("text") {
                    if let Some(t) = b.get("text").and_then(|t| t.as_str()).filter(|t| !t.is_empty()) {
                        let l = js::to_lower(t);
                        if l.contains("out of extra usage") || l.contains("rate limit") {
                            killed = true;
                        }
                    }
                }
            }
        }
        out.push(Subagent { name: f.name, lines: f.lines, killed, tools });
    }
    out
}

struct Stats {
    chars: usize,
    sections: usize,
    recent: usize,
    tools: usize,
    subagents: usize,
    reasoning_steps: usize,
    pending: usize,
    files: usize,
}

fn md_stats(c: &Context) -> Stats {
    let md = js::to_output(&c.markdown);
    let n = c.notes.as_ref();
    Stats {
        chars: js::len(&c.markdown),
        sections: md.split('\n').filter(|l| l.starts_with("## ")).count(),
        recent: c.recent_messages.len(),
        tools: c.tool_summaries.len(),
        subagents: n.map(|n| n.subagent_results.len()).unwrap_or(0),
        reasoning_steps: n.map(|n| n.reasoning_steps.len()).unwrap_or(0),
        pending: c.pending_tasks.len(),
        files: c.files_modified.len(),
    }
}

fn truncate_line(s: &str, max: f64) -> String {
    if (js::len(s) as f64) <= max {
        s.to_string()
    } else {
        format!("{}...", js::slice(s, 0, Some(max as i64 - 3)))
    }
}

/// `inspectSession`; `write_md`: None = flag absent, Some(None) = bare flag, Some(Some(p)) = path.
pub fn inspect(id: &str, g: &Global, truncate: Option<f64>, write_md: Option<Option<String>>) -> i32 {
    let Some(session) = crate::index::find(id) else {
        eprintln!("{}", red(&format!("Session not found: {id}")));
        return 1;
    };
    match run(&session, g, truncate, write_md) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn run(session: &Session, g: &Global, truncate: Option<f64>, write_md: Option<Option<String>>) -> Result<(), String> {
    let cfg = resume::handoff_config(&crate::resume::ContextOptions {
        preset: g.preset.clone(),
        config_path: g.config.clone(),
        chain: g.chain,
        debug_prompt: false,
    });
    let format = session_format(session);
    let mut raw: Vec<Value> = vec![];
    let mut note = "";
    if session.original_path.ends_with(".zstd") {
        let bytes = crate::parsers::dst::read_session_bytes(&session.original_path).unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        for line in text.split('\n') {
            let t = js::trim(line);
            if t.is_empty() {
                continue;
            }
            if let Some(v) = js::parse(t).filter(|v| v.is_object() || v.is_array()) {
                raw.push(v);
            }
        }
    } else if format == "jsonl" {
        raw = util::read_jsonl(&session.original_path);
    } else if format == "json" {
        match util::read_text(&session.original_path).and_then(|t| js::parse(&t)) {
            Some(Value::Array(a)) => raw = a,
            Some(v) => raw = vec![v],
            None => note = "(JSON parse failed)",
        }
    } else if format == "sqlite" {
        note = "(raw event analysis not available for SQLite sessions)";
    } else if format == "yaml" {
        note = "(raw event analysis not available for YAML sessions)";
    } else {
        note = "(raw event analysis not available for binary/artifact-backed sessions)";
    }
    let (events, ev_total, blocks, tools, model) = analyze(&raw);
    let main_size = std::fs::metadata(&session.original_path)
        .map(|m| m.len() as f64)
        .map_err(|e| format!("ENOENT: no such file or directory, stat '{}' ({e})", session.original_path))?;
    let main_lines = match format {
        "jsonl" => raw.len() as f64,
        "binary" | "sqlite" => session.lines,
        _ => count_lines(&session.original_path),
    };
    let session_dir = session.original_path.strip_suffix(".jsonl").unwrap_or(&session.original_path).to_string();
    let (mut subs, mut tool_files) = (vec![], vec![]);
    if session.source == "claude" {
        subs = analyze_subagents(&session_dir);
        tool_files = list_dir(&util::join(&session_dir, &["tool-results"]));
    }
    let a = registry::get(&session.source).ok_or_else(|| resume::unknown_source(&session.source))?;
    let ctx = (a.extract)(session, &cfg)?;
    let st = md_stats(&ctx);
    if let Some(w) = write_md {
        let p = w.unwrap_or_else(|| format!("inspect-{}.md", util::short_id(&session.id, 8)));
        std::fs::write(&p, js::to_output(&ctx.markdown).as_bytes()).map_err(|e| e.to_string())?;
        println!("{}", green(&format!("Markdown written to {p}")));
    }
    let md_bytes = js::to_output(&ctx.markdown).len() as f64;
    let tr_size: f64 = tool_files.iter().map(|f| f.size).sum();
    let raw_input = main_size + tr_size;
    let ratio = if raw_input > 0.0 { js::to_fixed(md_bytes / raw_input * 100.0, 1) } else { "0.0".into() };
    let content_events = events.get("assistant") + events.get("user");
    let notes = ctx.notes.as_ref();
    let subs_captured = notes.map(|n| n.subagent_results.len()).unwrap_or(0);
    let tr_captured = notes.map(|n| n.external_tool_results).unwrap_or(0);
    let reason_captured = notes.map(|n| n.reasoning_steps.len()).unwrap_or(0);

    if let Some(max) = truncate.filter(|t| *t != 0.0 && !t.is_nan()) {
        let mut lines = vec![];
        lines.push(truncate_line(
            &format!(
                "SESSION: {} | {} | {} lines | {} | {} subagents | {} tool-results",
                util::short_id(&session.id, 8),
                model.clone().filter(|m| !m.is_empty()).unwrap_or(session.source.clone()),
                js::num(main_lines),
                format_bytes(main_size),
                subs.len(),
                tool_files.len()
            ),
            max,
        ));
        let kv = |c: &Counts| c.sorted().iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>();
        lines.push(truncate_line(&format!("EVENTS:  {}", kv(&events).join(" ")), max));
        lines.push(truncate_line(&format!("BLOCKS:  {}", kv(&blocks).join(" ")), max));
        let mut tp = kv(&tools);
        tp.push(format!("total={}", tools.total()));
        lines.push(truncate_line(&format!("TOOLS:   {}", tp.join(" ")), max));
        if !subs.is_empty() {
            let parts: Vec<String> = subs
                .iter()
                .map(|s| {
                    let short = s.name.strip_prefix("agent-").unwrap_or(&s.name);
                    let short = short.strip_suffix(".jsonl").unwrap_or(short);
                    format!(
                        "{short}={}({}t,{}L)",
                        if s.killed { "killed" } else { "completed" },
                        s.tools,
                        js::num(s.lines)
                    )
                })
                .collect();
            lines.push(truncate_line(&format!("SUBS:    {}", parts.join(" ")), max));
        }
        if let Some(steps) = notes.map(|n| &n.reasoning_steps).filter(|s| !s.is_empty()) {
            let parts: Vec<String> = steps
                .iter()
                .map(|s| format!("step{}/{}({}\u{2192}{})", s.step_number, s.total_steps, s.purpose, js::slice(&s.next_action, 0, Some(15))))
                .collect();
            lines.push(truncate_line(&format!("REASON:  {}", parts.join(" ")), max));
        }
        lines.push(truncate_line(
            &format!(
                "OUTPUT:  {} chars | {} sections | {} msgs | {} tools | {} subs | {} reason | {} pending | {} files",
                st.chars, st.sections, st.recent, st.tools, st.subagents, st.reasoning_steps, st.pending, st.files
            ),
            max,
        ));
        lines.push(truncate_line(
            &format!(
                "RATIO:   {} \u{2192} {} ({ratio}%) | events={content_events}/{ev_total} | subs={subs_captured}/{} | toolres={tr_captured}/{} | reason={reason_captured}",
                format_bytes(raw_input),
                format_bytes(md_bytes),
                subs.len(),
                tool_files.len()
            ),
            max,
        ));
        println!("{}", js::to_output(&lines.join("\n")));
        if raw.is_empty() && !note.is_empty() {
            println!("{}", gray(&format!("  {note}")));
        }
        return Ok(());
    }

    let mut out: Vec<String> = vec![];
    let line = "\u{2550}".repeat(66);
    out.push(["".to_string(), bold(&line), bold(&format!("  SESSION INSPECTION: {}", session.id)), bold(&line), String::new()].join("\n"));

    let mut sf = vec![cyan(&bold("\u{1f4c2} Source Files"))];
    sf.push(format!(
        "  Main JSONL:   {} ({} lines, {})",
        gray(&session.original_path),
        js::num(main_lines),
        format_bytes(main_size)
    ));
    if !subs.is_empty() {
        let total: f64 = subs.iter().map(|s| s.lines).sum();
        sf.push(format!("  Subagents:    {} files ({} total lines)", subs.len(), js::num(total)));
        for s in &subs {
            let (icon, text) = if s.killed { (red("\u{2717}"), "killed") } else { (green("\u{2713}"), "completed") };
            sf.push(format!("    {} {} lines    {icon} {text} ({} tools)", pad(&s.name, 30), rpad(js::num(s.lines), 5), s.tools));
        }
    }
    if !tool_files.is_empty() {
        sf.push(format!("  Tool Results: {} files ({} total)", tool_files.len(), format_bytes(tr_size)));
        for f in &tool_files {
            sf.push(format!("    {} {} lines  ({})", pad(&f.name, 45), rpad(js::num(f.lines), 5), format_bytes(f.size)));
        }
    }
    sf.push(String::new());
    out.push(sf.join("\n"));

    let mut ed = vec![cyan(&bold(&format!("\u{1f4ca} Raw Event Distribution ({} session)", session.source)))];
    let sorted = events.sorted();
    if sorted.is_empty() {
        ed.push("  (no events)".into());
        ed.push(String::new());
    } else {
        let max_label = sorted.iter().map(|(k, _)| js::len(k)).max().unwrap_or(0);
        for (k, c) in &sorted {
            let frac = *c as f64 / ev_total as f64;
            ed.push(format!(
                "  {}  {} {}  ({}%)",
                bar(frac, 30),
                pad(&format!("{k}:"), max_label + 1),
                rpad(c, 6),
                rpad(js::to_fixed(frac * 100.0, 1), 5)
            ));
        }
        ed.push(format!("  {}  {} {}", " ".repeat(30), pad("TOTAL:", max_label + 1), rpad(ev_total, 6)));
        ed.push(String::new());
    }
    out.push(ed.join("\n"));
    if raw.is_empty() && !note.is_empty() {
        out.push(gray(&format!("  {note}\n")));
    }
    if blocks.total() > 0 {
        let sorted = blocks.sorted();
        let max_label = sorted.iter().map(|(k, _)| js::len(k)).max().unwrap_or(0);
        let mut l = vec![cyan(&bold("\u{1f4ca} Content Blocks (from messages)"))];
        for (k, c) in &sorted {
            l.push(format!("  {} {}", pad(&format!("{k}:"), max_label + 1), rpad(c, 6)));
        }
        l.push(format!("  {} {}", pad("TOTAL:", max_label + 1), rpad(blocks.total(), 6)));
        l.push(String::new());
        out.push(l.join("\n"));
    }
    if tools.total() > 0 {
        let sorted = tools.sorted();
        let max_label = sorted.iter().map(|(k, _)| js::len(k)).max().unwrap_or(0).max(5);
        let max_count = sorted.iter().map(|(_, v)| *v).max().unwrap_or(1).max(1);
        let mut l = vec![cyan(&bold("\u{1f527} Tool Calls by Category"))];
        for (k, c) in &sorted {
            let w = (js::round(*c as f64 / max_count as f64 * 20.0) as usize).max(1);
            l.push(format!("  {} {}  {}", pad(&format!("{k}:"), max_label + 1), rpad(c, 5), "\u{2588}".repeat(w)));
        }
        l.push(format!("  {} {}", pad("TOTAL:", max_label + 1), rpad(tools.total(), 5)));
        l.push(String::new());
        out.push(l.join("\n"));
    }
    if !subs.is_empty() {
        let mut l = vec![cyan(&bold(&format!("\u{1f50d} Subagent Analysis ({} found)", subs.len())))];
        l.push(format!("  {} {} {}  {}", pad("Name", 30), pad("Status", 12), rpad("Tools", 5), rpad("Lines", 5)));
        for s in &subs {
            let status = if s.killed { red(&pad("killed", 12)) } else { green(&pad("completed", 12)) };
            let short = s.name.strip_suffix(".jsonl").unwrap_or(&s.name);
            l.push(format!("  {} {status} {}  {}", pad(short, 30), rpad(s.tools, 5), rpad(js::num(s.lines), 5)));
        }
        l.push(String::new());
        out.push(l.join("\n"));
    }
    if let Some(steps) = notes.map(|n| &n.reasoning_steps) {
        if !steps.is_empty() {
            let mut l = vec![cyan(&bold(&format!("\u{1f9e0} Reasoning Chain ({} steps extracted)", steps.len())))];
            for s in steps {
                let thought = if js::len(&s.thought) > 60 { format!("{}...", js::slice(&s.thought, 0, Some(57))) } else { s.thought.clone() };
                let next = if s.next_action.is_empty() {
                    String::new()
                } else if js::len(&s.next_action) > 30 {
                    format!("{}...", js::slice(&s.next_action, 0, Some(27)))
                } else {
                    s.next_action.clone()
                };
                let next_part = if next.is_empty() { String::new() } else { format!(" \u{2192} Next: \"{next}\"") };
                l.push(format!("  Step {}/{} ({}):  \"{thought}\"{next_part}", s.step_number, s.total_steps, s.purpose));
            }
            l.push(String::new());
            out.push(l.join("\n"));
        }
    }
    let preset = g.preset.clone().unwrap_or_else(|| cfg.preset.clone());
    out.push(
        [
            cyan(&bold(&format!("\u{1f4dd} Markdown Output (preset: {preset})"))),
            "  \u{250c}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{252c}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2510}".to_string(),
            format!("  \u{2502} Total chars          \u{2502} {} \u{2502}", rpad(js::locale(st.chars as f64), 7)),
            format!("  \u{2502} Sections             \u{2502} {} \u{2502}", rpad(st.sections, 7)),
            format!("  \u{2502} Recent messages      \u{2502} {} \u{2502}", rpad(st.recent, 7)),
            format!("  \u{2502} Tool summaries       \u{2502} {} \u{2502}", rpad(st.tools, 7)),
            format!("  \u{2502} Subagent results     \u{2502} {} \u{2502}", rpad(st.subagents, 7)),
            format!("  \u{2502} Reasoning steps      \u{2502} {} \u{2502}", rpad(st.reasoning_steps, 7)),
            format!("  \u{2502} Pending tasks        \u{2502} {} \u{2502}", rpad(st.pending, 7)),
            format!("  \u{2502} Files modified       \u{2502} {} \u{2502}", rpad(st.files, 7)),
            "  \u{2514}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2534}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2518}".to_string(),
            String::new(),
        ]
        .join("\n"),
    );
    let mut cs = vec![
        cyan(&bold("\u{1f4c8} Conversion Summary")),
        format!(
            "  Raw input:    {} (main{}{})",
            format_bytes(raw_input),
            if subs.is_empty() { String::new() } else { format!(" + {} subagents", subs.len()) },
            if tool_files.is_empty() { String::new() } else { format!(" + {} tool-results", tool_files.len()) }
        ),
        format!("  Markdown:     {}", format_bytes(md_bytes)),
        format!("  Ratio:        {ratio}%"),
        "  Coverage:".to_string(),
        format!("    {} {content_events}/{ev_total} events \u{2192} content (noise filtered)", green("\u{2713}")),
    ];
    if !subs.is_empty() {
        cs.push(format!("    {} {subs_captured}/{} subagent results captured", green("\u{2713}"), subs.len()));
    }
    if !tool_files.is_empty() {
        cs.push(format!("    {} {tr_captured}/{} tool-result files noted", green("\u{2713}"), tool_files.len()));
    }
    if reason_captured > 0 {
        cs.push(format!("    {} {reason_captured} reasoning steps extracted", green("\u{2713}")));
    }
    cs.push(format!("    {} {} recent messages included", green("\u{2713}"), st.recent));
    cs.push(String::new());
    out.push(cs.join("\n"));
    println!("{}", js::to_output(&out.join("\n")));
    Ok(())
}
