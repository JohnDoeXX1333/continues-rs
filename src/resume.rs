//! Native resume and cross-tool handoff (src/utils/resume.ts).

use crate::config::{self, Config};
use crate::forward;
use crate::js;
use crate::registry::{self, ADAPTERS};
use crate::types::Session;
use crate::util;

#[derive(Clone, Default)]
pub struct ContextOptions {
    pub preset: Option<String>,
    pub config_path: Option<String>,
    pub chain: Option<bool>,
    pub debug_prompt: bool,
}

/// `{ rawArgs, tailArgs }`; None = no forwarding (native target).
#[derive(Clone, Default)]
pub struct Forwarding {
    pub raw: Vec<String>,
    pub tail: Vec<String>,
}

pub fn handoff_config(o: &ContextOptions) -> Config {
    config::resolve(o.preset.as_deref(), o.config_path.as_deref(), o.chain)
}

fn binary_available(bin: &str) -> bool {
    which::which(bin).is_ok()
}

/// `resolveToolBinaryName`: first of `[binaryName, ...binaryFallbacks]` on PATH.
pub fn resolve_binary(tool: &str) -> Option<String> {
    let a = registry::get(tool)?;
    std::iter::once(a.binary).chain(a.fallbacks.iter().copied()).find(|b| binary_available(b)).map(String::from)
}

fn require_binary(tool: &str) -> Result<String, String> {
    resolve_binary(tool).ok_or_else(|| {
        let label = registry::get(tool).map(|a| a.label).unwrap_or(tool);
        format!("Tool not available: {label}. Is it installed and on your PATH?")
    })
}

/// `getAvailableTools()` in TOOL_NAMES order.
pub fn available_tools() -> Vec<&'static str> {
    use rayon::prelude::*;
    ADAPTERS.par_iter().filter(|a| resolve_binary(a.name).is_some()).map(|a| a.name).collect()
}

/// `runCommand`: inherited stdio; the parent ignores SIGINT while the child runs so the child owns Ctrl+C.
pub fn run_command(cmd: &str, args: &[String], cwd: &str) -> Result<(), String> {
    let mut c = std::process::Command::new(cmd);
    c.args(args);
    if !cwd.is_empty() {
        c.current_dir(cwd);
    }
    let prev = unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
    let status = c.status();
    unsafe {
        libc::signal(libc::SIGINT, prev);
    }
    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!(
            "Command exited with code {}",
            s.code().map(|c| c.to_string()).unwrap_or_else(|| "null".into())
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(format!("spawn {cmd} ENOENT")),
        Err(e) if !cwd.is_empty() && !std::path::Path::new(cwd).is_dir() => Err(format!("spawn {cmd} ENOENT ({e})")),
        Err(e) => Err(e.to_string()),
    }
}

fn session_cwd(s: &Session) -> String {
    if s.cwd.is_empty() {
        std::env::current_dir().map(|p| util::path_str(&p)).unwrap_or_default()
    } else {
        s.cwd.clone()
    }
}

pub fn native_resume(s: &Session, extra: &[String]) -> Result<(), String> {
    let a = registry::get(&s.source).ok_or_else(|| unknown_source(&s.source))?;
    let bin = require_binary(&s.source)?;
    let mut args = (a.native_args)(s);
    args.extend(extra.iter().cloned());
    run_command(&bin, &args, &session_cwd(s))
}

pub fn unknown_source(s: &str) -> String {
    format!("Unknown source: \"{s}\". Valid sources: {}", crate::types::TOOL_NAMES.join(", "))
}

fn inline_prompt(markdown: &str, s: &Session) -> String {
    let label = registry::label(&s.source);
    let r = if s.original_path.is_empty() {
        String::new()
    } else {
        format!(" (original session: `{}`)", crate::markdown::safe_path(&s.original_path))
    };
    format!("I'm continuing a coding session from **{label}**{r}. Here's the full context:\n\n---\n\n{markdown}")
}

fn reference_prompt(s: &Session) -> String {
    let label = registry::label(&s.source);
    let lines = [
        "# \u{1f504} Session Handoff".to_string(),
        String::new(),
        format!("Picking up a coding session from **{label}**. The full context is in `.continues-handoff.md`."),
        String::new(),
        "| Detail | Value |".into(),
        "|--------|-------|".into(),
        format!("| Previous tool | {label} |"),
        format!("| Working directory | `{}` |", s.cwd),
        if s.original_path.is_empty() {
            String::new()
        } else {
            format!("| Original session file | `{}` |", crate::markdown::safe_path(&s.original_path))
        },
        "| Context file | `.continues-handoff.md` |".into(),
        match s.summary.as_deref().filter(|x| !x.is_empty()) {
            Some(sum) => format!("| Last task | {} |", js::slice(sum, 0, Some(80))),
            None => String::new(),
        },
        String::new(),
        "Read `.continues-handoff.md` first, then continue the work.".into(),
    ];
    lines.into_iter().filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

pub fn contexts_dir() -> String {
    util::join(&crate::index::continues_dir(), &["contexts"])
}

/// `crossToolResume`
pub fn cross_tool_resume(
    s: &Session,
    target: &str,
    reference: bool,
    fwd: Option<&Forwarding>,
    o: &ContextOptions,
) -> Result<(), String> {
    let a = registry::get(target).ok_or_else(|| unknown_source(target))?;
    let src = registry::get(&s.source).ok_or_else(|| unknown_source(&s.source))?;
    let ctx = (src.extract)(s, &handoff_config(o))?;
    let cwd = session_cwd(s);
    let local = util::join(&cwd, &[".continues-handoff.md"]);
    if let Err(e) = std::fs::write(&local, js::to_output(&ctx.markdown).as_bytes()) {
        crate::log::debug(&format!("resume: failed to write handoff file {local} {e}"));
    }
    let _ = std::fs::create_dir_all(contexts_dir());
    std::fs::write(util::join(&contexts_dir(), &[&format!("{}.md", ctx.session.id)]), js::to_output(&ctx.markdown).as_bytes())
        .map_err(|e| e.to_string())?;
    let prompt = if reference { reference_prompt(s) } else { inline_prompt(&ctx.markdown, s) };
    if o.debug_prompt {
        println!("{}", js::to_output(&prompt));
        return Ok(());
    }
    let bin = require_binary(target)?;
    let empty = Forwarding::default();
    let f = fwd.unwrap_or(&empty);
    let resolved = forward::resolve(target, &f.raw, &f.tail);
    let mut args = forward::default_init_args(target, &resolved.extra);
    args.extend(resolved.extra.iter().cloned());
    args.extend((a.cross_args)(&js::to_output(&prompt)));
    run_command(&bin, &args, &cwd)
}

/// `resume()`: native when the target is the source tool.
pub fn resume(s: &Session, target: Option<&str>, reference: bool, fwd: Option<&Forwarding>, o: &ContextOptions) -> Result<(), String> {
    let t = target.unwrap_or(&s.source);
    if o.debug_prompt && t == s.source {
        return Err("--debug-prompt requires a cross-tool handoff target. Use --in <tool> different from the source session.".into());
    }
    if t == s.source { native_resume(s, &[]) } else { cross_tool_resume(s, t, reference, fwd, o) }
}

/// `getResumeCommand`
pub fn resume_command(s: &Session, target: Option<&str>, fwd: Option<&Forwarding>) -> Result<String, String> {
    let t = target.unwrap_or(&s.source);
    let a = registry::get(t).ok_or_else(|| unknown_source(t))?;
    if t == s.source {
        return Ok((a.display)(s));
    }
    let empty = Forwarding::default();
    let f = fwd.unwrap_or(&empty);
    let resolved = forward::resolve(t, &f.raw, &f.tail);
    let mut suffix_args = forward::default_init_args(t, &resolved.extra);
    suffix_args.extend(resolved.extra.iter().cloned());
    let suffix = if suffix_args.is_empty() { String::new() } else { format!(" {}", forward::format_args(&suffix_args)) };
    Ok(format!("continues resume {} --in {t}{suffix}", s.id))
}
