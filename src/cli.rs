//! Command-line surface (src/cli.ts and src/commands/*.ts): a Commander-compatible argument parser,
//! Commander-style help, and every command.

use crate::index;
use crate::js;
use crate::registry::{self, ADAPTERS};
use crate::resume::{self, ContextOptions, Forwarding};
use crate::term::{self, *};
use crate::types::{Session, TOOL_NAMES};
use crate::util;
use std::collections::HashMap;
use std::io::Write;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

// ── Commander-compatible parsing ─────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Flag,
    Required,
    Optional,
}

#[derive(Clone)]
struct Opt {
    flags: &'static str,
    short: Option<&'static str>,
    long: &'static str,
    kind: Kind,
    desc: String,
    default: Option<&'static str>,
}

impl Opt {
    /// Attribute name: `--no-chain` -> `chain`, `--debug-prompt` -> `debug-prompt`.
    fn name(&self) -> &'static str {
        let l = self.long.trim_start_matches("--");
        l.strip_prefix("no-").unwrap_or(l)
    }
    fn negate(&self) -> bool {
        self.long.starts_with("--no-")
    }
}

fn opt(flags: &'static str, desc: impl Into<String>) -> Opt {
    let mut short = None;
    let mut long = "";
    let mut kind = Kind::Flag;
    for part in flags.split([' ', ',']).filter(|p| !p.is_empty()) {
        if part.starts_with("--") {
            long = part;
        } else if part.starts_with('-') {
            short = Some(part);
        } else if part.starts_with('<') {
            kind = Kind::Required;
        } else if part.starts_with('[') {
            kind = Kind::Optional;
        }
    }
    Opt { flags, short, long, kind, desc: desc.into(), default: None }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Bool(bool),
    Str(String),
}

struct Arg {
    name: &'static str,
    required: bool,
}

struct Cmd {
    name: String,
    alias: Option<&'static str>,
    desc: String,
    args: Vec<Arg>,
    opts: Vec<Opt>,
    allow_unknown: bool,
    allow_excess: bool,
    mandatory: Vec<&'static str>,
}

impl Cmd {
    fn new(name: &str, desc: impl Into<String>) -> Cmd {
        Cmd {
            name: name.to_string(),
            alias: None,
            desc: desc.into(),
            args: vec![],
            opts: vec![],
            allow_unknown: false,
            allow_excess: false,
            mandatory: vec![],
        }
    }
    fn find(&self, a: &str) -> Option<&Opt> {
        self.opts.iter().find(|o| o.long == a || o.short == Some(a))
    }
}

struct Parsed {
    values: HashMap<&'static str, Val>,
    operands: Vec<String>,
    unknown: Vec<String>,
    version: bool,
}

fn maybe_option(a: &str) -> bool {
    a.len() > 1 && a.starts_with('-')
}

/// Commander `parseOptions`.
fn parse_options(cmd: &Cmd, argv: &[String], values: &mut HashMap<&'static str, Val>) -> Result<Parsed, String> {
    let mut operands = vec![];
    let mut unknown = vec![];
    let mut to_unknown = false;
    let mut version = false;
    let mut args: std::collections::VecDeque<String> = argv.iter().cloned().collect();
    let mut emit = |o: &Opt, v: Option<String>, values: &mut HashMap<&'static str, Val>| {
        if o.long == "--version" {
            version = true;
            return;
        }
        let val = match (o.kind, v) {
            (Kind::Flag, _) => Val::Bool(!o.negate()),
            (_, Some(s)) => Val::Str(s),
            (Kind::Optional, None) => Val::Bool(true),
            (Kind::Required, None) => Val::Str(String::new()),
        };
        values.insert(o.name(), val);
    };
    while let Some(arg) = args.pop_front() {
        if arg == "--" {
            if to_unknown {
                unknown.push(arg.clone());
            }
            let rest: Vec<String> = args.drain(..).collect();
            if to_unknown { unknown.extend(rest) } else { operands.extend(rest) }
            break;
        }
        if maybe_option(&arg) {
            if let Some(o) = cmd.find(&arg) {
                match o.kind {
                    Kind::Required => match args.pop_front() {
                        Some(v) => emit(o, Some(v), values),
                        None => return Err(format!("option '{}' argument missing", o.flags)),
                    },
                    Kind::Optional => {
                        let v = if args.front().is_some_and(|n| !maybe_option(n)) { args.pop_front() } else { None };
                        emit(o, v, values);
                    }
                    Kind::Flag => emit(o, None, values),
                }
                continue;
            }
        }
        if arg.len() > 2 && arg.starts_with('-') && !arg.starts_with("--") {
            let short: String = arg.chars().take(2).collect();
            if let Some(o) = cmd.find(&short) {
                let rest = &arg[short.len()..];
                if o.kind == Kind::Required {
                    emit(o, Some(rest.to_string()), values);
                } else {
                    emit(o, None, values);
                    args.push_front(format!("-{rest}"));
                }
                continue;
            }
        }
        if arg.starts_with("--") {
            if let Some(eq) = arg.find('=').filter(|i| *i > 2) {
                if let Some(o) = cmd.find(&arg[..eq]).filter(|o| o.kind != Kind::Flag) {
                    emit(o, Some(arg[eq + 1..].to_string()), values);
                    continue;
                }
            }
        }
        if maybe_option(&arg) {
            to_unknown = true;
        }
        if to_unknown { unknown.push(arg) } else { operands.push(arg) }
    }
    Ok(Parsed { values: std::mem::take(values), operands, unknown, version })
}

// ── Help (Commander formatHelp) ──────────────────────────────────────────────

fn help_width() -> usize {
    if stdout_tty() {
        crossterm::terminal::size().map(|(w, _)| w as usize).unwrap_or(80)
    } else {
        80
    }
}

fn box_wrap(s: &str, width: usize) -> String {
    if width < 40 {
        return s.to_string();
    }
    let mut out = vec![];
    for line in s.split('\n') {
        let chunks: Vec<&str> = crate::re!(r"\s*\S+").find_iter(line).map(|m| m.as_str()).collect();
        if chunks.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut cur = chunks[0].to_string();
        let mut w = js::len(&strip_ansi(chunks[0]));
        for c in &chunks[1..] {
            let cw = js::len(&strip_ansi(c));
            if w + cw <= width {
                cur.push_str(c);
                w += cw;
            } else {
                out.push(cur);
                cur = c.trim_start().to_string();
                w = js::len(&strip_ansi(&cur));
            }
        }
        out.push(cur);
    }
    out.join("\n")
}

fn format_item(term: &str, term_width: usize, desc: &str) -> String {
    if desc.is_empty() {
        return format!("  {term}");
    }
    let padded = js::pad_end(term, term_width);
    let remaining = help_width().saturating_sub(term_width + 4);
    let d = if remaining < 40 {
        desc.to_string()
    } else {
        box_wrap(desc, remaining).replace('\n', &format!("\n{}", " ".repeat(term_width + 2)))
    };
    format!("  {padded}  {}", d.replace('\n', "\n  "))
}

fn arg_term(a: &Arg) -> String {
    if a.required { format!("<{}>", a.name) } else { format!("[{}]", a.name) }
}

fn sub_term(c: &Cmd) -> String {
    let mut t = c.name.clone();
    if let Some(a) = c.alias {
        t.push('|');
        t.push_str(a);
    }
    if !c.opts.is_empty() {
        t.push_str(" [options]");
    }
    let args: Vec<String> = c.args.iter().map(arg_term).collect();
    if !args.is_empty() {
        t.push(' ');
        t.push_str(&args.join(" "));
    }
    t
}

fn opt_desc(o: &Opt) -> String {
    match o.default {
        Some(d) => format!("{} (default: {})", o.desc, js::quote(d)),
        None => o.desc.clone(),
    }
}

fn format_help(c: &Cmd, root: Option<&[Cmd]>) -> String {
    let help = opt("-h, --help", "Display help for command");
    let mut opts: Vec<&Opt> = c.opts.iter().collect();
    opts.push(&help);
    let mut width = opts.iter().map(|o| o.flags.len()).max().unwrap_or(0);
    if let Some(subs) = root {
        width = width.max(subs.iter().map(|s| sub_term(s).len()).max().unwrap_or(0));
    }
    let mut name = c.name.clone();
    if let Some(a) = c.alias {
        name = format!("{name}|{a}");
    }
    let usage = match root {
        Some(_) => "continues [options] [command]".to_string(),
        None => {
            let mut u = format!("continues {name} [options]");
            for a in &c.args {
                u.push(' ');
                u.push_str(&arg_term(a));
            }
            u
        }
    };
    let mut out = vec![format!("Usage: {usage}"), String::new()];
    if !c.desc.is_empty() {
        out.push(box_wrap(&c.desc, help_width()));
        out.push(String::new());
    }
    out.push("Options:".into());
    for o in opts {
        out.push(format_item(o.flags, width, &opt_desc(o)));
    }
    out.push(String::new());
    if let Some(subs) = root {
        out.push("Commands:".into());
        for s in subs {
            out.push(format_item(&sub_term(s), width, &s.desc));
        }
        out.push(String::new());
    }
    out.join("\n")
}

const ROOT_HELP_AFTER: &str = "
Quick start:
  $ continues
  $ npx continues --preset full
  $ continues claude 1

Core workflows:
  $ continues list
  $ continues list --source claude --limit 25
  $ continues list --jsonl | jq '.source'
  $ continues resume abc123
  $ continues resume abc123 --in gemini
  $ continues scan --rebuild

Inspect & export:
  $ continues inspect abc123 --preset full
  $ continues inspect abc123 --preset verbose --write-md handoff.md
  $ continues dump all ./out --preset verbose
  $ continues dump claude ./out --json --limit 50

Preset guide:
  minimal  -> shortest output (token-saving / quick skim)
  standard -> balanced default for daily usage
  verbose  -> extra context + richer tool activity detail
  full     -> maximum detail for handoff, debugging, and audits

Power tips:
  - Use --all to bypass current-directory filtering in pick mode
  - Forward raw args to target tools after -- (example: continues claude 1 -- --help)
  - Combine --config .continues.yml with --preset for project defaults + per-run overrides

Aliases:
  cont -> continues
  ls   -> list
  r    -> resume
";

fn source_help() -> String {
    format!("Filter by source ({})", TOOL_NAMES.join(", "))
}

fn root_cmd() -> Cmd {
    let mut c = Cmd::new(
        "continues",
        "Never lose context. Resume any AI coding session across Claude Code, Codex, Copilot, Gemini CLI, Cursor, Amp, Cline, Roo Code, Kilo Code, Kiro, Crush, OpenCode, Droid, Antigravity, Pi, OMP, Devin, CommandCode & Grok.",
    );
    c.opts = vec![
        opt("-V, --version", "output the version number"),
        opt("--verbose", "Show info-level logs"),
        opt("--debug", "Show debug-level logs"),
        opt("--config <path>", "Path to .continues.yml config file"),
        opt("--preset <name>", "Verbosity preset for inspect/dump output: minimal, standard, verbose, full"),
        opt("--no-chain", "Disable compacted-session chaining in handoff extraction"),
        opt("-a, --all", "Show all sessions globally (skip directory filtering)"),
    ];
    c
}

fn subcommands() -> Vec<Cmd> {
    let mut v = vec![];
    let mut pick = Cmd::new("pick", "Interactive session picker (TUI mode)");
    pick.opts = vec![
        opt("-s, --source <source>", source_help()),
        opt("-a, --all", "Show all sessions globally (skip directory filtering)"),
        opt("--no-tui", "Disable TUI, use plain text"),
        opt("--rebuild", "Force rebuild session index"),
    ];
    pick.allow_unknown = true;
    pick.allow_excess = true;
    v.push(pick);

    let mut list = Cmd::new("list", "List all sessions in table format");
    list.alias = Some("ls");
    let mut limit = opt("-n, --limit <number>", "Limit number of sessions");
    limit.default = Some("50");
    list.opts = vec![
        opt("-s, --source <source>", source_help()),
        limit,
        opt("--json", "Output as JSON array"),
        opt("--jsonl", "Output as JSONL"),
        opt("--rebuild", "Force rebuild session index"),
    ];
    v.push(list);

    let mut r = Cmd::new("resume", "Resume a session by ID or short ID");
    r.alias = Some("r");
    r.args = vec![Arg { name: "session-id", required: true }];
    r.opts = vec![
        opt("-i, --in <cli-tool>", format!("Target CLI tool ({})", TOOL_NAMES.join(", "))),
        opt("--reference", "Use file reference instead of inline context (for very large sessions)"),
        opt("--debug-prompt", "Print the exact handoff prompt instead of launching the target tool"),
        opt("--no-tui", "Disable interactive prompts"),
    ];
    r.allow_unknown = true;
    r.allow_excess = true;
    v.push(r);

    let mut scan = Cmd::new("scan", "Show session discovery statistics");
    scan.opts = vec![opt("--rebuild", "Force rebuild session index")];
    v.push(scan);

    v.push(Cmd::new("rebuild", "Force rebuild the session index cache"));

    let mut dump = Cmd::new("dump", "Bulk export sessions to markdown or JSON files");
    dump.args = vec![Arg { name: "source|all", required: true }, Arg { name: "directory", required: true }];
    dump.opts = vec![
        opt("--json", "Output as JSON instead of markdown"),
        opt("--limit <number>", "Limit number of sessions"),
        opt("--rebuild", "Force rebuild session index"),
    ];
    v.push(dump);

    let mut inspect = Cmd::new("inspect", "Inspect a session and show parsing diagnostics");
    inspect.args = vec![Arg { name: "session-id", required: true }];
    inspect.opts = vec![
        opt("--truncate <n>", "Compact output truncated to N chars per line"),
        opt("--write-md [path]", "Write markdown output to file"),
    ];
    v.push(inspect);

    v.push(Cmd::new("doctor", "Check tool binaries, session index, dead cwds, live locks, and build freshness"));

    let mut grep = Cmd::new("grep", "Search all session transcripts for a keyword");
    grep.args = vec![Arg { name: "term", required: true }];
    grep.opts = vec![opt("--source <tool>", "Limit search to one tool"), opt("--limit <n>", "Maximum matches to print")];
    v.push(grep);

    let mut hybrid = Cmd::new("hybrid", "Run a packet-driven Codex lead turn, then a bounded Devin SWE-2 sidekick turn");
    hybrid.opts = vec![opt("--packet <path>", "Path to the hybrid task packet (JSON)")];
    hybrid.mandatory = vec!["packet"];
    v.push(hybrid);

    for a in ADAPTERS {
        let mut q = Cmd::new(a.name, format!("Resume Nth newest {} session (default: 1)", a.label));
        q.args = vec![Arg { name: "n", required: false }];
        v.push(q);
    }
    v
}

fn fail(msg: &str) -> i32 {
    eprintln!("error: {msg}");
    1
}

pub struct Global {
    pub preset: Option<String>,
    pub config: Option<String>,
    pub chain: Option<bool>,
    pub all: bool,
}

impl Global {
    fn ctx(&self) -> ContextOptions {
        ContextOptions { preset: self.preset.clone(), config_path: self.config.clone(), chain: self.chain, debug_prompt: false }
    }
}

fn s(v: &HashMap<&'static str, Val>, k: &str) -> Option<String> {
    match v.get(k) {
        Some(Val::Str(s)) => Some(s.clone()),
        _ => None,
    }
}
fn b(v: &HashMap<&'static str, Val>, k: &str) -> bool {
    matches!(v.get(k), Some(Val::Bool(true)))
}

/// Entry point; returns the process exit code.
pub fn run(raw: Vec<String>) -> i32 {
    let (cmd_args, tail) = match raw.iter().position(|a| a == "--") {
        Some(i) => (raw[..i].to_vec(), raw[i + 1..].to_vec()),
        None => (raw.clone(), vec![]),
    };
    let root = root_cmd();
    let subs = subcommands();
    let mut rv = HashMap::new();
    let p = match parse_options(&root, &cmd_args, &mut rv) {
        Ok(p) => p,
        Err(e) => return fail(&e),
    };
    if p.version {
        println!("{VERSION}");
        return 0;
    }
    let gv = p.values;
    let global = Global {
        preset: s(&gv, "preset"),
        config: s(&gv, "config"),
        chain: gv.get("chain").map(|v| *v == Val::Bool(true)),
        all: b(&gv, "all"),
    };
    let is_help = |a: &String| a == "-h" || a == "--help";
    let set_log = || {
        if b(&gv, "debug") {
            crate::log::set_level(4);
        } else if b(&gv, "verbose") {
            crate::log::set_level(3);
        }
    };

    let sub = p.operands.first().and_then(|n| subs.iter().find(|c| c.name == *n || c.alias == Some(n.as_str())));
    let Some(sub) = sub else {
        // root action (interactive picker)
        if p.unknown.iter().any(is_help) {
            print!("{}{ROOT_HELP_AFTER}\n", format_help(&root, Some(&subs)));
            return 0;
        }
        if let Some(u) = p.unknown.first() {
            return fail(&format!("unknown option '{u}'"));
        }
        if !p.operands.is_empty() {
            return fail(&format!("too many arguments. Expected 0 arguments but got {}.", p.operands.len()));
        }
        set_log();
        return pick(&global, None, global.all, false, false, tail);
    };

    let mut sv = HashMap::new();
    let mut sub_operands: Vec<String> = p.operands[1..].to_vec();
    let sp = match parse_options(sub, &p.unknown, &mut sv) {
        Ok(x) => x,
        Err(e) => return fail(&e),
    };
    sub_operands.extend(sp.operands);
    let unknown = sp.unknown;
    let mut vals = sp.values;
    if unknown.iter().any(is_help) {
        print!("{}", format_help(sub, None));
        return 0;
    }
    for m in &sub.mandatory {
        if !vals.contains_key(m) {
            let o = sub.opts.iter().find(|o| o.name() == *m).unwrap();
            return fail(&format!("required option '{}' not specified", o.flags));
        }
    }
    if !sub.allow_unknown {
        if let Some(u) = unknown.first() {
            return fail(&format!("unknown option '{u}'"));
        }
    }
    let required = sub.args.iter().filter(|a| a.required).count();
    if sub_operands.len() < required {
        return fail(&format!("missing required argument '{}'", sub.args[sub_operands.len()].name));
    }
    if !sub.allow_excess && sub_operands.len() > sub.args.len() {
        let target = format!(" for '{}'", sub.name);
        return fail(&format!(
            "too many arguments{target}. Expected {} argument{} but got {}.",
            sub.args.len(),
            if sub.args.len() == 1 { "" } else { "s" },
            sub_operands.len()
        ));
    }
    for o in &sub.opts {
        if let (Some(d), false) = (o.default, vals.contains_key(o.name())) {
            vals.insert(o.name(), Val::Str(d.to_string()));
        }
    }
    set_log();
    // Commander's command.args = operands.concat(unknown)
    let mut cmd_args_all = sub_operands.clone();
    cmd_args_all.extend(unknown.iter().cloned());
    match sub.name.as_str() {
        "pick" => {
            let mut fwd = cmd_args_all.clone();
            fwd.extend(tail);
            let no_tui = vals.get("tui") == Some(&Val::Bool(false));
            pick(&global, s(&vals, "source"), b(&vals, "all"), b(&vals, "rebuild"), no_tui, fwd)
        }
        "list" => list(s(&vals, "source"), &s(&vals, "limit").unwrap_or_default(), b(&vals, "json"), b(&vals, "jsonl"), b(&vals, "rebuild")),
        "resume" => {
            let opts = ResumeOpts {
                target: s(&vals, "in"),
                reference: b(&vals, "reference"),
                debug_prompt: b(&vals, "debug-prompt"),
                no_tui: vals.get("tui") == Some(&Val::Bool(false)),
            };
            let fwd = Forwarding { raw: cmd_args_all[1..].to_vec(), tail };
            resume_cmd(&sub_operands[0], &opts, &global, fwd)
        }
        "scan" => scan(b(&vals, "rebuild")),
        "rebuild" => rebuild(),
        "dump" => dump(&sub_operands[0], &sub_operands[1], &global, b(&vals, "json"), s(&vals, "limit"), b(&vals, "rebuild")),
        "inspect" => {
            let truncate = s(&vals, "truncate").map(|t| js::parse_int(&t));
            let write_md = match vals.get("write-md") {
                Some(Val::Str(p)) => Some(Some(p.clone())),
                Some(Val::Bool(true)) => Some(None),
                _ => None,
            };
            crate::inspect::inspect(&sub_operands[0], &global, truncate, write_md)
        }
        "doctor" => doctor(),
        "grep" => grep(&sub_operands[0], s(&vals, "source"), s(&vals, "limit")),
        "hybrid" => crate::hybrid::command(&s(&vals, "packet").unwrap_or_default()),
        tool => {
            let n = sub_operands.first().cloned().unwrap_or_else(|| "1".into());
            quick_resume(tool, js::parse_int(&n), &tail)
        }
    }
}

// ── Formatting (display/format.ts, utils/index.ts formatSession) ─────────────

pub fn iso_minute(d: &js::Date) -> Result<String, String> {
    let iso = d.iso().ok_or("Invalid time value")?;
    Ok(js::slice(&iso, 0, Some(16)).replacen('T', " ", 1))
}

fn repo_display(s: &Session, segs: usize) -> String {
    if let Some(r) = s.repo.as_deref().filter(|r| !r.is_empty()) {
        return r.to_string();
    }
    let parts: Vec<&str> = s.cwd.split('/').collect();
    parts[parts.len().saturating_sub(segs)..].join("/")
}

pub fn format_colored(s: &Session) -> Result<String, String> {
    let source = source_color(&s.source, &js::pad_end(&format!("[{}]", s.source), 10));
    let date = gray(&iso_minute(&s.updated_at)?);
    let repo = cyan(&js::pad_end(&js::slice(&repo_display(s, 2), 0, Some(20)), 20));
    let summary = match s.summary.as_deref().filter(|x| !x.is_empty()) {
        Some(t) => white(&js::slice(t, 0, Some(44))),
        None => gray("(no summary)"),
    };
    let summary = js::pad_end(&summary, 44);
    let id = gray(&util::short_id(&s.id, 8));
    Ok(js::to_output(&format!("{source} {date}  {repo}  {summary}  {id}")).into_owned())
}

pub fn format_for_select(s: &Session) -> Result<String, String> {
    let source = source_color(&s.source, &js::pad_end(&format!("[{}]", s.source), 10));
    let date = iso_minute(&s.updated_at)?;
    let repo = cyan(&js::pad_end(&repo_display(s, 1), 20));
    let summary = js::slice(s.summary.as_deref().filter(|x| !x.is_empty()).unwrap_or("(no summary)"), 0, Some(48));
    Ok(js::to_output(&format!("{source}  {date}  {repo}  {summary}")).into_owned())
}

pub fn format_plain(s: &Session) -> Result<String, String> {
    let source = js::pad_end(&format!("[{}]", s.source), 10);
    let date = iso_minute(&s.updated_at)?;
    let repo_raw = match s.repo.as_deref().filter(|r| !r.is_empty()) {
        Some(r) => r.to_string(),
        None => s.cwd.rsplit('/').next().unwrap_or("").to_string(),
    };
    let repo = js::pad_end(&js::slice(&repo_raw, 0, Some(20)), 20);
    let branch = js::pad_end(&js::slice(s.branch.as_deref().unwrap_or(""), 0, Some(15)), 15);
    let summary = js::slice(s.summary.as_deref().unwrap_or(""), 0, Some(40));
    let id = util::short_id(&s.id, 12);
    Ok(js::to_output(&format!("{source} {date}  {repo} {branch} {} {id}", js::pad_end(&summary, 40))).into_owned())
}

fn capitalize(t: &str) -> String {
    js::capitalize(t)
}

fn show_no_sessions_help() {
    log_error("No sessions found.");
    println!();
    println!("{}", gray("Sessions are stored in:"));
    for a in ADAPTERS {
        let hint = a.env_var.map(|e| gray(&format!(" (override: ${e})"))).unwrap_or_default();
        println!("{}{hint}", gray(&format!("  {}", a.storage_path)));
    }
}

/// `filterSessionsForDir`
pub fn filter_for_dir(sessions: &[Session], dir: &str) -> Vec<Session> {
    let root = util::find_repo_root(dir);
    sessions
        .iter()
        .filter(|s| {
            util::matches_cwd(&s.cwd, dir)
                || root.as_deref().is_some_and(|r| {
                    registry::get(&s.source).is_some_and(|a| a.records_repo_root) && s.cwd.trim_end_matches('/') == r
                })
        })
        .cloned()
        .collect()
}

fn err_line(msg: &str) -> i32 {
    eprintln!("{} {msg}", red("Error:"));
    1
}

fn cwd_string() -> String {
    std::env::current_dir().map(|p| util::path_str(&p)).unwrap_or_default()
}

/// `if (session.cwd) process.chdir(session.cwd)`, with Node's error text.
fn chdir(s: &Session) -> Result<(), String> {
    if s.cwd.is_empty() {
        return Ok(());
    }
    std::env::set_current_dir(&s.cwd).map_err(|e| {
        let what = match e.raw_os_error() {
            Some(libc::ENOENT) => "ENOENT: no such file or directory".to_string(),
            Some(libc::ENOTDIR) => "ENOTDIR: not a directory".to_string(),
            Some(libc::EACCES) => "EACCES: permission denied".to_string(),
            _ => e.to_string(),
        };
        format!("{what}, chdir '{}' -> '{}'", cwd_string(), s.cwd)
    })
}

// ── list / scan / rebuild ────────────────────────────────────────────────────

fn load(source: Option<&str>, rebuild: bool) -> Vec<Session> {
    match source {
        Some(src) => index::by_source(src, rebuild),
        None => index::all(rebuild),
    }
}

fn list(source: Option<String>, limit: &str, json: bool, jsonl: bool, rebuild: bool) -> i32 {
    let tty = stdout_tty();
    let spin = (tty && !json && !jsonl).then(|| Spinner::start("Loading sessions...", false));
    let sessions = load(source.as_deref().filter(|s| !s.is_empty()), rebuild);
    drop(spin);
    let n = js::parse_int(limit);
    let shown: Vec<Session> = if n.is_nan() {
        vec![]
    } else {
        let end = if n < 0.0 { sessions.len().saturating_sub((-n) as usize) } else { (n as usize).min(sessions.len()) };
        sessions[..end].to_vec()
    };
    if json {
        let arr = serde_json::Value::Array(shown.iter().map(|s| s.to_json()).collect());
        println!("{}", js::to_output(&js::stringify_pretty(&arr)));
        return 0;
    }
    if jsonl {
        println!("{}", index::to_jsonl(&shown));
        return 0;
    }
    if sessions.is_empty() {
        if tty {
            show_no_sessions_help();
        } else {
            println!("No sessions found.");
        }
        return 0;
    }
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    let _ = writeln!(out, "{}", gray(&format!("Found {} sessions (showing {}):", sessions.len(), shown.len())));
    let _ = writeln!(out);
    for s in &shown {
        match format_colored(s) {
            Ok(l) => {
                let _ = writeln!(out, "{l}");
            }
            Err(e) => {
                drop(out);
                return err_line(&e);
            }
        }
    }
    0
}

fn count_by_source(sessions: &[Session]) -> Vec<(String, usize)> {
    let mut v: Vec<(String, usize)> = vec![];
    for s in sessions {
        match v.iter_mut().find(|(k, _)| *k == s.source) {
            Some(e) => e.1 += 1,
            None => v.push((s.source.clone(), 1)),
        }
    }
    v
}

fn scan(rebuild: bool) -> i32 {
    let tty = stdout_tty();
    let spin = tty.then(|| Spinner::start("Scanning session directories...", false));
    let sessions = index::all(rebuild);
    drop(spin);
    if tty {
        intro(&bold("Session Discovery Statistics"));
    }
    println!();
    println!("{}", bold(&format!("Total sessions: {}", sessions.len())));
    println!();
    let mut by = count_by_source(&sessions);
    by.sort_by(|a, b| b.1.cmp(&a.1));
    for (src, n) in by {
        let bar = "\u{2588}".repeat((n / 10).min(50));
        println!("{}: {} {}", source_color(&src, &js::pad_end(&src, 8)), js::pad_start(&n.to_string(), 4), gray(&bar));
    }
    if tty {
        println!();
        outro(&gray("Run \"continues\" to pick a session"));
    }
    0
}

fn rebuild() -> i32 {
    let tty = stdout_tty();
    let spin = tty.then(|| Spinner::start("Rebuilding session index...", true));
    let sessions = index::all(true);
    match spin {
        Some(sp) => {
            sp.stop();
            println!("{}  Index rebuilt with {} sessions", green("\u{25c7}"), sessions.len());
        }
        None => println!("Index rebuilt with {} sessions", sessions.len()),
    }
    for (src, n) in count_by_source(&sessions) {
        println!("{}", gray(&format!("  {src}: {n} sessions")));
    }
    0
}

// ── resume / quick-resume ────────────────────────────────────────────────────

struct ResumeOpts {
    target: Option<String>,
    reference: bool,
    debug_prompt: bool,
    no_tui: bool,
}

fn show_forwarding_warnings(warnings: &[String]) {
    if warnings.is_empty() {
        return;
    }
    for w in warnings {
        log_warn(w);
    }
    if !stdout_tty() {
        return;
    }
    for rem in (1..=5).rev() {
        print!("{}", yellow(&format!("\rContinuing in {rem}s... ")));
        let _ = std::io::stdout().flush();
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    print!("\r{}\r", " ".repeat(24));
    let _ = std::io::stdout().flush();
}

fn resume_cmd(id: &str, o: &ResumeOpts, g: &Global, fwd: Forwarding) -> i32 {
    let tty = stdout_tty();
    let spin = (tty && !o.no_tui).then(|| Spinner::start("Finding session...", false));
    let found = index::find(id);
    drop(spin);
    let Some(session) = found else {
        let q = js::to_lower(id);
        let similar: Vec<Session> = index::all(false)
            .into_iter()
            .filter(|s| js::to_lower(&s.id).contains(&q) || s.summary.as_deref().is_some_and(|x| js::to_lower(x).contains(&q)))
            .take(3)
            .collect();
        eprintln!("{}", red(&format!("Session not found: {id}")));
        if !similar.is_empty() {
            println!("{}", yellow("\nDid you mean one of these?"));
            for s in &similar {
                if let Ok(l) = format_colored(s) {
                    println!("  {l}");
                }
            }
        }
        return 1;
    };
    let target = match o.target.as_deref().filter(|t| !t.is_empty()) {
        Some(t) if !crate::types::is_source(t) => {
            eprintln!("{} Unknown target tool: {t}. Expected one of: {}.", red("Error:"), TOOL_NAMES.join(", "));
            return 1;
        }
        t => t.map(String::from),
    };
    let ctx = ContextOptions { debug_prompt: o.debug_prompt, ..g.ctx() };
    if o.debug_prompt && target.is_none() {
        eprintln!("{} --debug-prompt requires --in <cli-tool>.", red("Error:"));
        return 1;
    }
    let forwarding_for = |t: Option<&str>| -> Option<Forwarding> {
        match t {
            Some(t) if t != session.source => Some(fwd.clone()),
            _ => None,
        }
    };
    let result = (|| -> Result<(), String> {
        if !tty || o.no_tui || target.is_some() {
            let eff = forwarding_for(target.as_deref());
            if let (Some(t), Some(f)) = (&target, &eff) {
                show_forwarding_warnings(&crate::forward::resolve(t, &f.raw, &f.tail).warnings);
            }
            if !o.debug_prompt {
                println!("{}{}", gray("Session: "), format_plain(&session)?);
                println!("{}{}", gray("Command: "), cyan(&resume::resume_command(&session, target.as_deref(), eff.as_ref())?));
                println!();
            }
            chdir(&session)?;
            return resume::resume(&session, target.as_deref(), o.reference, eff.as_ref(), &ctx);
        }
        intro(&bold("Resume session"));
        println!("{}", format_colored(&session)?);
        println!();
        let Some(selected) = select_target_tool(&session) else { return Ok(()) };
        let eff = forwarding_for(Some(&selected));
        if let Some(f) = &eff {
            show_forwarding_warnings(&crate::forward::resolve(&selected, &f.raw, &f.tail).warnings);
        }
        if !o.debug_prompt {
            log_step(&format!("Handing off to {selected}..."));
            outro(&format!("Launching {selected}"));
        }
        chdir(&session)?;
        resume::resume(&session, Some(&selected), o.reference, eff.as_ref(), &ctx)
    })();
    match result {
        Ok(()) => 0,
        Err(e) => err_line(&e),
    }
}

fn quick_resume(source: &str, n: f64, tail: &[String]) -> i32 {
    let sessions = index::by_source(source, false);
    if sessions.is_empty() {
        println!("{}", yellow(&format!("No {source} sessions found.")));
        return 0;
    }
    if n.is_nan() {
        println!("{}", gray(&format!("Resuming {source} session #NaN:")));
        return err_line("Cannot read properties of undefined (reading 'source')");
    }
    let idx = (n - 1.0).min(sessions.len() as f64 - 1.0).max(0.0) as usize;
    let s = &sessions[idx];
    let result = (|| -> Result<(), String> {
        println!("{}", gray(&format!("Resuming {source} session #{}:", idx + 1)));
        println!("{}", format_colored(s)?);
        println!();
        chdir(s)?;
        resume::native_resume(s, tail)
    })();
    match result {
        Ok(()) => 0,
        Err(e) => err_line(&e),
    }
}

/// `selectTargetTool(session, { excludeSource: false })`
fn select_target_tool(s: &Session) -> Option<String> {
    let available = resume::available_tools();
    if available.is_empty() {
        let missing: Vec<String> = TOOL_NAMES.iter().map(|t| capitalize(t)).collect();
        log_warn(&format!(
            "Only {} is installed. Install at least one more ({}) to enable cross-tool handoff.",
            source_color(&s.source, &s.source),
            missing.join(", ")
        ));
        return None;
    }
    let choices: Vec<Choice<String>> = available
        .iter()
        .map(|t| Choice {
            value: t.to_string(),
            label: if *t == s.source {
                format!("{} (native resume)", source_color(t, &capitalize(t)))
            } else {
                source_color(t, &capitalize(t))
            },
            hint: None,
        })
        .collect();
    let initial = available.iter().position(|t| *t == s.source);
    let picked = autocomplete(&format!("Continue {} session in:", source_color(&s.source, &s.source)), &choices, initial, 15);
    if picked.is_none() {
        cancel("Cancelled");
    }
    picked
}

// ── pick ─────────────────────────────────────────────────────────────────────

fn pick(g: &Global, source: Option<String>, all: bool, rebuild_flag: bool, no_tui: bool, forward_args: Vec<String>) -> i32 {
    if !stdout_tty() || no_tui {
        println!("{}", yellow("Interactive mode requires a TTY. Use \"continues list\" instead."));
        return 1;
    }
    if crate::banner::show(VERSION) {
        return 130;
    }
    crate::banner::maybe_prompt_star();
    intro(&format!("{}{}{}", bold("continue"), cyan(&bold("s")), gray(" \u{2014} session picker")));
    let current = cwd_string();
    let dir_name = current.rsplit('/').next().filter(|d| !d.is_empty()).unwrap_or(&current).to_string();
    let source = source.filter(|s| !s.is_empty());
    let spin = Spinner::start("Loading sessions...", true);
    let mut all_loaded = false;
    let (mut sessions, mut cwd_sessions);
    if let Some(src) = &source {
        sessions = index::by_source(src, rebuild_flag);
        cwd_sessions = if all { vec![] } else { filter_for_dir(&sessions, &current) };
    } else {
        let everything = index::all(rebuild_flag);
        cwd_sessions = if all { vec![] } else { filter_for_dir(&everything, &current) };
        if !cwd_sessions.is_empty() {
            sessions = cwd_sessions.clone();
        } else {
            sessions = everything;
            all_loaded = true;
        }
    }
    spin.stop();
    if sessions.is_empty() {
        show_no_sessions_help();
        outro(&gray("No sessions to resume"));
        return 0;
    }
    let has_cwd = !cwd_sessions.is_empty();
    if !all && !has_cwd {
        log_info(&gray(&format!("No sessions in {dir_name}, showing all")));
    }
    let ctx = g.ctx();
    let launch = |session: &Session, target: String| -> i32 {
        let fwd = (target != session.source).then(|| Forwarding { raw: vec![], tail: forward_args.clone() });
        if let Some(f) = &fwd {
            show_forwarding_warnings(&crate::forward::resolve(&target, &f.raw, &f.tail).warnings);
        }
        println!();
        log_info(&format!("Working directory: {}", cyan(&session.cwd)));
        match resume::resume_command(session, Some(&target), fwd.as_ref()) {
            Ok(c) => log_info(&format!("Command: {}", cyan(&c))),
            Err(e) => {
                log_error(&e);
                return 1;
            }
        }
        println!();
        log_step(&format!("Handing off to {target}..."));
        outro(&format!("Launching {target}"));
        if let Err(e) = chdir(session) {
            log_error(&e);
            return 1;
        }
        match resume::resume(session, Some(&target), false, fwd.as_ref(), &ctx) {
            Ok(()) => 0,
            Err(e) => {
                log_error(&e);
                1
            }
        }
    };
    if cwd_sessions.len() == 1 && source.is_none() {
        let session = cwd_sessions[0].clone();
        println!("{}", gray("  Auto-selected the only matching session:"));
        println!("  {}", format_for_select(&session).unwrap_or_default());
        println!();
        let available = resume::available_tools();
        if available.len() == 1 && available[0] == session.source {
            log_step(&format!("Resuming natively in {}...", source_color(&session.source, &session.source)));
            outro(&format!("Launching {}", session.source));
            if let Err(e) = chdir(&session) {
                log_error(&e);
                return 1;
            }
            return match resume::native_resume(&session, &[]) {
                Ok(()) => 0,
                Err(e) => {
                    log_error(&e);
                    1
                }
            };
        }
        let Some(target) = select_target_tool(&session) else { return 0 };
        return launch(&session, target);
    }
    let mut filtered = if has_cwd { cwd_sessions.clone() } else { sessions.clone() };
    if source.is_none() {
        let mut scope_cwd = has_cwd;
        loop {
            let pool = if scope_cwd { &cwd_sessions } else { &sessions };
            let mut by = count_by_source(pool);
            let tool_count = by.len();
            by.sort_by(|a, b| b.1.cmp(&a.1));
            let message = if scope_cwd {
                format!("{dir_name} \u{2014} {} session{}", pool.len(), if pool.len() != 1 { "s" } else { "" })
            } else if has_cwd {
                format!("All sessions \u{2014} {} total", pool.len())
            } else {
                format!("{} sessions across {tool_count} tool{}", pool.len(), if tool_count != 1 { "s" } else { "" })
            };
            let mut choices: Vec<Choice<String>> = by
                .iter()
                .map(|(src, n)| Choice { value: src.clone(), label: format!("{} ({n})", source_color(src, &capitalize(src))), hint: None })
                .collect();
            choices.push(Choice { value: "all-in-scope".into(), label: format!("All tools ({})", pool.len()), hint: None });
            if has_cwd && !all {
                let label = if scope_cwd {
                    if all_loaded { format!("Show all sessions ({})", sessions.len()) } else { "Show all sessions".into() }
                } else {
                    format!("This directory ({})", cwd_sessions.len())
                };
                choices.push(Choice { value: "scope-toggle".into(), label: dim(&label), hint: None });
            }
            let initial = choices.iter().position(|c| c.value == "all-in-scope");
            let Some(sel) = autocomplete(&message, &choices, initial, 15) else {
                cancel("Cancelled");
                return 0;
            };
            if sel == "scope-toggle" {
                if scope_cwd {
                    if !all_loaded {
                        let sp = Spinner::start("Loading all sessions...", true);
                        sessions = index::all(rebuild_flag);
                        cwd_sessions = if all { vec![] } else { filter_for_dir(&sessions, &current) };
                        all_loaded = true;
                        sp.stop();
                    }
                    scope_cwd = false;
                } else {
                    scope_cwd = true;
                }
                continue;
            }
            let pool = if scope_cwd { &cwd_sessions } else { &sessions };
            filtered = if sel == "all-in-scope" { pool.clone() } else { pool.iter().filter(|s| s.source == sel).cloned().collect() };
            break;
        }
    }
    const PAGE: usize = 500;
    if filtered.len() > PAGE {
        log_info(&gray(&format!("Showing first {PAGE} of {} sessions. Use --source to narrow results.", filtered.len())));
    }
    let choices: Vec<Choice<usize>> = filtered
        .iter()
        .take(PAGE)
        .enumerate()
        .map(|(i, s)| Choice { value: i, label: format_for_select(s).unwrap_or_default(), hint: Some(util::short_id(&s.id, 8)) })
        .collect();
    let Some(i) = autocomplete(&format!("Select a session ({} available)", filtered.len()), &choices, None, 15) else {
        cancel("Cancelled");
        return 0;
    };
    let session = filtered[i].clone();
    let Some(target) = select_target_tool(&session) else { return 0 };
    launch(&session, target)
}

// ── dump ─────────────────────────────────────────────────────────────────────

fn dump(source: &str, directory: &str, g: &Global, json: bool, limit: Option<String>, rebuild_flag: bool) -> i32 {
    let tty = stdout_tty();
    let is_all = source == "all";
    if !is_all && !crate::types::is_source(source) {
        eprintln!("{}", red(&format!("Invalid source: {source}")));
        eprintln!("{}", gray(&format!("Valid sources: all, {}", TOOL_NAMES.join(", "))));
        return 1;
    }
    let spin = tty.then(|| Spinner::start("Loading sessions...", false));
    let mut sessions = if is_all { index::all(rebuild_flag) } else { index::by_source(source, rebuild_flag) };
    drop(spin);
    if sessions.is_empty() {
        println!("{}", yellow("No sessions found."));
        return 0;
    }
    if let Some(l) = limit.filter(|l| !l.is_empty()) {
        let n = js::parse_int(&l);
        if !n.is_finite() || n <= 0.0 {
            eprintln!("{}", red("--limit must be a positive integer"));
            return 1;
        }
        sessions.truncate(n as usize);
    }
    let target_dir = util::resolve(directory);
    if let Err(e) = std::fs::create_dir_all(&target_dir) {
        eprintln!("{}", red(&format!("Failed to create directory: {target_dir}")));
        eprintln!("{e}");
        return 1;
    }
    let cfg = resume::handoff_config(&g.ctx());
    let start = std::time::Instant::now();
    let (mut ok, mut errors) = (0usize, 0usize);
    let mut by: Vec<(String, usize)> = vec![];
    let total = sessions.len();
    for (i, s) in sessions.iter().enumerate() {
        if tty {
            print!("\r{} Exporting: {}/{}...", gray(&format!("{}/{total}", i + 1)), s.source, util::short_id(&s.id, 8));
            let _ = std::io::stdout().flush();
        }
        let path = util::join(&target_dir, &[&format!("{}_{}.{}", s.source, s.id, if json { "json" } else { "md" })]);
        let res: Result<(), String> = if json {
            std::fs::write(&path, js::to_output(&js::stringify_pretty(&s.to_json())).as_bytes()).map_err(|e| e.to_string())
        } else {
            match registry::get(&s.source) {
                None => Err(format!("No adapter found for source: {}", s.source)),
                Some(a) => (a.extract)(s, &cfg)
                    .and_then(|c| std::fs::write(&path, js::to_output(&c.markdown).as_bytes()).map_err(|e| e.to_string())),
            }
        };
        match res {
            Ok(()) => {
                ok += 1;
                match by.iter_mut().find(|(k, _)| *k == s.source) {
                    Some(e) => e.1 += 1,
                    None => by.push((s.source.clone(), 1)),
                }
            }
            Err(e) => {
                if !tty {
                    eprintln!("{} {e}", red(&format!("Failed: {}", s.id)));
                }
                errors += 1;
            }
        }
    }
    if tty {
        print!("\r{}\r", " ".repeat(80));
    }
    println!("{}", green(&bold("Dump complete:")));
    println!("  Files:     {ok} exported");
    if errors > 0 {
        println!("  {}", red(&format!("Errors:     {errors} failed")));
    }
    println!("  Directory: {target_dir}");
    println!("  Time:      {}s", js::to_fixed(start.elapsed().as_secs_f64(), 1));
    println!("\n  By source:");
    by.sort_by(|a, b| b.1.cmp(&a.1));
    for (src, n) in by {
        println!("    {} {n}", js::pad_end(&src, 12));
    }
    if errors > 0 { 1 } else { 0 }
}

// ── doctor ───────────────────────────────────────────────────────────────────

fn doctor() -> i32 {
    let mut lines = vec![];
    let mut issues = 0;
    let available = resume::available_tools();
    let missing: Vec<&str> = TOOL_NAMES.iter().copied().filter(|t| !available.contains(t)).collect();
    lines.push(cyan(&bold("Tool binaries")));
    for a in ADAPTERS {
        if available.contains(&a.name) {
            lines.push(format!("  {} {} ({})", green("\u{2713}"), js::pad_end(a.label, 22), a.binary));
        } else {
            lines.push(format!("  {} {} ({} not on PATH)", yellow("\u{25cb}"), js::pad_end(a.label, 22), a.binary));
        }
    }
    lines.push(String::new());
    lines.push(cyan(&bold("Sessions")));
    let sessions = index::all(false);
    let stale = index::needs_revalidation();
    lines.push(format!(
        "  {} sessions indexed{}",
        sessions.len(),
        if stale { yellow(" \u{2014} index stale, run `cont rebuild`") } else { String::new() }
    ));
    if stale {
        issues += 1;
    }
    lines.push(format!(
        "  {}",
        count_by_source(&sessions).iter().map(|(k, v)| format!("{k}:{v}")).collect::<Vec<_>>().join("  ")
    ));
    lines.push(String::new());
    lines.push(cyan(&bold("Working directories")));
    let mut dead = 0;
    let mut examples = vec![];
    for s in &sessions {
        if s.cwd.is_empty() || std::path::Path::new(&s.cwd).exists() {
            continue;
        }
        dead += 1;
        if examples.len() < 5 {
            examples.push(format!("{} {} \u{2192} {}", s.source, util::short_id(&s.id, 8), s.cwd));
        }
    }
    if dead > 0 {
        issues += 1;
        lines.push(format!("  {} {dead} sessions point at deleted directories", yellow("!")));
        for e in examples {
            lines.push(format!("    {}", gray(&e)));
        }
    } else {
        lines.push(format!("  {} all session cwds exist", green("\u{2713}")));
    }
    let locked: Vec<&Session> = sessions
        .iter()
        .filter(|s| s.source == "dst" && util::exists(&util::join(&util::dirname(&s.original_path), &["session.lock"])))
        .collect();
    if !locked.is_empty() {
        lines.push(String::new());
        lines.push(cyan(&bold("Locked sessions")));
        for s in locked.iter().take(5) {
            lines.push(format!(
                "  {} dst {} \u{2014} {}",
                yellow("\u{25cf}"),
                util::short_id(&s.id, 8),
                s.summary.as_deref().unwrap_or("untitled")
            ));
        }
        if locked.len() > 5 {
            lines.push(format!("  \u{2026} and {} more", locked.len() - 5));
        }
        lines.push(format!("  {}", gray("session.lock may be stale if a TUI was killed; dsh refuses resume on live locks")));
    }
    lines.push(String::new());
    lines.push(cyan(&bold("Build")));
    // Divergence register #17: the Rust binary reports itself instead of dist/cli.js freshness.
    match std::env::current_exe() {
        Ok(p) => lines.push(format!("  {} continues {VERSION} (native) at {}", green("\u{2713}"), util::path_str(&p))),
        Err(e) => {
            issues += 1;
            lines.push(format!("  {} cannot locate the running binary: {e}", red("\u{2717}")));
        }
    }
    println!("{}", js::to_output(&lines.join("\n")));
    if !missing.is_empty() {
        println!("{}", gray(&format!("\n{} tool(s) not installed: {}", missing.len(), missing.join(", "))));
    }
    println!(
        "{}",
        if issues > 0 { yellow(&format!("\n{issues} issue(s) found")) } else { green("\nEverything looks sane") }
    );
    0
}

// ── grep ─────────────────────────────────────────────────────────────────────

/// Search one session's text (`sessionText` in grep.ts) for `needle`; returns the snippet of the first
/// hit. Files are streamed line by line: a lowercased needle without `\n` can only match inside a line,
/// and lowercasing a line equals lowercasing the whole text there, so the first hit is the same.
fn session_hit(s: &Session, needle: &str) -> Option<String> {
    let p = &s.original_path;
    let md = std::fs::metadata(p).ok()?;
    if p.ends_with(".db") && !md.is_dir() {
        let a = registry::get(&s.source)?;
        let c = (a.extract)(s, &crate::config::standard()).ok()?;
        let msgs: Vec<&str> = c.recent_messages.iter().map(|m| m.content.as_str()).collect();
        return grep_snippet(&format!("{}\n{}", c.markdown, msgs.join("\n")), needle);
    }
    if needle.contains('\n') {
        // rare: fall back to whole-text search
        let text = if md.is_dir() {
            let files = util::find_files(p, true, 3, &|name, _| crate::re!(r"(?i)\.(jsonl|json|txt|md)$").is_match(name));
            files.iter().take(8).map(|f| util::read_text(f).unwrap_or_default()).collect::<Vec<_>>().join("\n")
        } else if p.ends_with(".zstd") {
            String::from_utf8_lossy(&crate::parsers::dst::read_session_bytes(p)?).into_owned()
        } else {
            util::read_text(p)?
        };
        return grep_snippet(&text, needle);
    }
    let readers: Vec<Box<dyn std::io::Read>> = if md.is_dir() {
        let files = util::find_files(p, true, 3, &|name, _| crate::re!(r"(?i)\.(jsonl|json|txt|md)$").is_match(name));
        files.iter().take(8).filter_map(|f| std::fs::File::open(f).ok()).map(|f| Box::new(f) as Box<dyn std::io::Read>).collect()
    } else if p.ends_with(".zstd") {
        let f = std::fs::File::open(p).ok()?;
        vec![Box::new(zstd::stream::read::Decoder::new(f).ok()?)]
    } else {
        vec![Box::new(std::fs::File::open(p).ok()?)]
    };
    use std::io::BufRead;
    let mut buf = Vec::with_capacity(64 * 1024);
    for r in readers {
        let mut br = std::io::BufReader::with_capacity(256 * 1024, r);
        loop {
            buf.clear();
            match br.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let line = if buf.last() == Some(&b'\n') { &buf[..buf.len() - 1] } else { &buf[..] };
            if line.is_ascii() && needle.is_ascii() {
                if !line.to_ascii_lowercase().windows(needle.len()).any(|w| w == needle.as_bytes()) {
                    continue;
                }
            }
            let text = String::from_utf8_lossy(line);
            if let Some(snip) = grep_snippet(&text, needle) {
                return Some(snip);
            }
        }
    }
    None
}

/// `lower.indexOf(needle)` on the lowercased text, then the original text's line around that UTF-16
/// index, trimmed and cut to 100 units. ASCII text is searched as bytes (no UTF-16 copies of large files).
fn grep_snippet(text: &str, needle: &str) -> Option<String> {
    let (start, end) = if text.is_ascii() && needle.is_ascii() {
        let lower = text.to_ascii_lowercase();
        let idx = lower.find(needle)?;
        let b = text.as_bytes();
        let start = b[..idx].iter().rposition(|c| *c == b'\n').map(|i| i + 1).unwrap_or(0);
        let end = b[idx..].iter().position(|c| *c == b'\n').map(|i| i + idx).unwrap_or(b.len());
        (start, end)
    } else {
        let lower = js::to_lower(text);
        let byte_idx = lower.find(needle)?;
        let unit_idx: usize = lower[..byte_idx].chars().map(|c| js::len(&c.to_string())).sum();
        if js::len(&lower) != js::len(text) {
            // lowercasing changed the UTF-16 length: map through code units like JS does
            let u = js::units(text);
            let nl = '\n' as u16;
            let i = unit_idx.min(u.len());
            let st = u[..i].iter().rposition(|c| *c == nl).map(|x| x + 1).unwrap_or(0);
            let en = u[i..].iter().position(|c| *c == nl).map(|x| x + i).unwrap_or(u.len());
            let line = js::from_units(&u[st.min(en)..en]);
            let line = js::trim(&line).to_string();
            return Some(if js::len(&line) > 100 { format!("{}\u{2026}", js::slice(&line, 0, Some(100))) } else { line });
        }
        // same unit length: find the byte offset of UTF-16 index `unit_idx` in the original text
        let mut acc = 0usize;
        let mut idx = text.len();
        for (bi, c) in text.char_indices() {
            if acc >= unit_idx {
                idx = bi;
                break;
            }
            acc += js::len(&c.to_string());
        }
        let b = text.as_bytes();
        let start = b[..idx].iter().rposition(|c| *c == b'\n').map(|i| i + 1).unwrap_or(0);
        let end = b[idx..].iter().position(|c| *c == b'\n').map(|i| i + idx).unwrap_or(b.len());
        (start, end)
    };
    let line = js::trim(&text[start..end.max(start)]).to_string();
    Some(if js::len(&line) > 100 { format!("{}\u{2026}", js::slice(&line, 0, Some(100))) } else { line })
}

fn grep(term: &str, source: Option<String>, limit: Option<String>) -> i32 {
    if js::trim(term).is_empty() {
        eprintln!("{}", red("Usage: cont grep <term> [--source <tool>] [--limit <n>]"));
        return 1;
    }
    let source = source.filter(|s| !s.is_empty());
    if let Some(src) = &source {
        if !crate::types::is_source(src) {
            eprintln!("{}", red(&format!("Unknown source: {src}")));
            return 1;
        }
    }
    let limit = match limit.filter(|l| !l.is_empty()) {
        Some(l) => js::parse_int(&l),
        None => 20.0,
    };
    let needle_str = js::to_lower(term);
    let mut sessions = index::all(false);
    if let Some(src) = &source {
        sessions.retain(|s| s.source == *src);
    }
    use rayon::prelude::*;
    let pool = rayon::ThreadPoolBuilder::new().num_threads(16).build().ok();
    let work = || -> Vec<Option<(Session, String)>> {
        sessions
            .par_iter()
            .map(|s| {
                let snippet = session_hit(s, &needle_str)?;
                Some((s.clone(), snippet))
            })
            .collect()
    };
    let hits = match &pool {
        Some(p) => p.install(work),
        None => work(),
    };
    let mut found: Vec<(Session, String)> = hits.into_iter().flatten().collect();
    util::stable_sort_by(&mut found, |a, b| b.0.updated_at.0 - a.0.updated_at.0);
    if found.is_empty() {
        println!("{}", yellow(&format!("No sessions contain \"{term}\".")));
        return 0;
    }
    println!("{}", bold(&format!("\n{} session(s) contain \"{term}\":\n", found.len())));
    let shown = if limit.is_nan() { 0 } else if limit < 0.0 { found.len().saturating_sub((-limit) as usize) } else { (limit as usize).min(found.len()) };
    for (s, snippet) in &found[..shown] {
        let date = match iso_minute(&s.updated_at) {
            Ok(d) => d,
            Err(e) => return err_line(&e),
        };
        let summary = js::slice(s.summary.as_deref().unwrap_or("(untitled)"), 0, Some(48));
        println!(
            "{}",
            js::to_output(&format!(
                "{} {}  {}  {summary}",
                magenta(&js::pad_end(&format!("[{}]", s.source), 12)),
                gray(&date),
                cyan(&util::short_id(&s.id, 8))
            ))
        );
        println!("    {}", js::to_output(&gray(snippet)));
    }
    if !limit.is_nan() && (found.len() as f64) > limit {
        println!("{}", gray(&format!("\n\u{2026} and {} more (--limit to widen)", js::num(found.len() as f64 - limit))));
    }
    0
}

pub fn install_sigint() {
    extern "C" fn on_sigint(_: libc::c_int) {
        let msg: &[u8] = b"\nCancelled.\n";
        unsafe {
            libc::write(1, msg.as_ptr() as *const libc::c_void, msg.len());
            libc::_exit(130);
        }
    }
    unsafe {
        libc::signal(libc::SIGINT, on_sigint as *const () as usize);
    }
}

#[allow(dead_code)]
fn _unused(_: &term::Spinner) {}
