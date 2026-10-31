//! Picker banner with the Tab-cycled tip line (src/display/banner.ts) and the one-time GitHub star
//! prompt (src/display/star-prompt.ts).

use crate::term::*;
use std::io::Write;

const TAB_CYCLE_TIMEOUT_MS: u64 = 1400;

fn preset_lines() -> Vec<String> {
    vec![
        format!("{} {} {}", gray("\u{1f39b}\u{fe0f} Preset:"), cyan("full"), gray("is ideal for rich handoff context (npx continues --preset full).")),
        format!("{} {} {}", gray("\u{1f39b}\u{fe0f} Preset:"), cyan("minimal"), gray("keeps output compact when you only need the essentials.")),
        format!("{} {} {}", gray("\u{1f39b}\u{fe0f} Preset:"), cyan("verbose"), gray("adds deeper tool activity while staying shorter than full.")),
        format!("{} {} {}", gray("\u{1f39b}\u{fe0f} Preset:"), cyan("standard"), gray("is balanced for daily resume + inspect flows.")),
    ]
}

fn star_lines() -> Vec<String> {
    vec![format!(
        "{} {} {}",
        bg_hex(0xFF, 0xD9, 0x3D, &fg(30, &bold(" \u{2b50} LOVE CONTINUES? "))),
        hex(0xFF, 0xD9, 0x3D, &bold("Star:")),
        hex(0x00, 0xFF, 0xC8, &bold("github.com/yigitkonur/cli-continues"))
    )]
}

fn general_lines() -> Vec<String> {
    let tip = |a: &str, b: &str, c: &str| format!("{} {} {} {}", gray("\u{1f4a1} Tip:"), gray(a), cyan(b), gray(c));
    let fact = |s: &str| format!("{} {}", gray("\u{1f9e0} Fact:"), s);
    vec![
        tip("Use", "continues inspect <id> --preset full", "for maximum handoff detail."),
        tip("Run", "continues dump all ./handoffs --preset verbose", "to export readable archives."),
        fact(&gray("Presets cascade into inspect/dump output, so one flag can tune your whole workflow.")),
        fact(&format!("{} {} {} {} {}", gray("The"), cyan("cont"), gray("alias is built in \u{2014} use"), cyan("cont claude"), gray("for fast quick-resume."))),
        format!(
            "{} {} {} {} {} {}",
            gray("\u{1f4a1} Tip:"),
            gray("Pair"),
            cyan("--config .continues.yml"),
            gray("with"),
            cyan("--preset"),
            gray("for per-project defaults + one-off overrides.")
        ),
        tip("Run", "continues resume <id> --in gemini", "to hand off a Codex/Claude session cross-tool."),
        tip("Use", "continues list --jsonl | jq", "when scripting filters around session metadata."),
        tip("Try", "continues scan --rebuild", "if a freshly-created session is missing from the index."),
        tip("Use", "continues inspect <id> --write-md handoff.md", "to save a portable handoff file."),
        fact(&format!("{} {} {}", gray("Use"), cyan("--all"), gray("to skip CWD filtering and browse every discovered session."))),
        fact(&format!(
            "{} {} {}",
            gray("You can forward args to target CLIs after"),
            cyan("--"),
            gray("(e.g. continues claude 1 -- --dangerously-skip-permissions).")
        )),
        fact(&format!("{} {} {}", gray("Inspect + dump both honor"), cyan("--preset"), gray("so detail level stays consistent across tools."))),
        fact(&format!(
            "{} {} {} {} {}",
            gray("Need quick routing?"),
            cyan("cont claude"),
            gray("and"),
            cyan("cont codex"),
            gray("jump straight into recent sessions.")
        )),
    ]
}

/// xorshift seeded from the clock (`Math.random` stand-in; only picks tips).
fn rng() -> impl FnMut() -> f64 {
    let mut x = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1) | 1;
    move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn deck() -> Vec<String> {
    let mut r = rng();
    let (presets, stars, general) = (preset_lines(), star_lines(), general_lines());
    let roll = r();
    let pool = if roll < 0.5 { &presets } else if roll < 0.6 { &stars } else { &general };
    let initial = pool[(r() * pool.len() as f64) as usize % pool.len()].clone();
    let mut rest: Vec<String> = presets.iter().chain(&stars).chain(&general).filter(|l| **l != initial).cloned().collect();
    for i in (1..rest.len()).rev() {
        let j = (r() * (i + 1) as f64) as usize % (i + 1);
        rest.swap(i, j);
    }
    let mut d = vec![initial];
    d.extend(rest);
    d
}

/// Returns true when Ctrl+C cancelled the picker.
fn rotating_line() -> bool {
    use crossterm::event::{poll, read, Event, KeyCode, KeyEventKind, KeyModifiers};
    let d = deck();
    let can_cycle = stdin_tty() && stdout_tty() && std::env::var_os("CI").is_none_or(|v| v.is_empty());
    if !can_cycle || crossterm::terminal::enable_raw_mode().is_err() {
        println!("  {}", d[0]);
        println!();
        return false;
    }
    let hint = gray("[Tab to cycle]");
    let mut out = std::io::stdout();
    let mut idx = 0;
    let render = |out: &mut std::io::Stdout, i: usize| {
        let _ = write!(out, "\r\x1b[2K  {} {hint}", d[i]);
        let _ = out.flush();
    };
    render(&mut out, idx);
    let mut deadline = std::time::Instant::now() + std::time::Duration::from_millis(TAB_CYCLE_TIMEOUT_MS);
    let mut cancelled = false;
    loop {
        let now = std::time::Instant::now();
        if now >= deadline {
            break;
        }
        if !poll(deadline - now).unwrap_or(false) {
            break;
        }
        let Ok(Event::Key(k)) = read() else { continue };
        if k.kind == KeyEventKind::Release {
            continue;
        }
        match k.code {
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                cancelled = true;
                break;
            }
            KeyCode::Tab => {
                idx = (idx + 1) % d.len();
                render(&mut out, idx);
                deadline = std::time::Instant::now() + std::time::Duration::from_millis(TAB_CYCLE_TIMEOUT_MS);
            }
            KeyCode::Enter | KeyCode::Esc | KeyCode::Char(' ') => break,
            _ => {}
        }
    }
    let _ = crossterm::terminal::disable_raw_mode();
    let _ = write!(out, "\n\n");
    let _ = out.flush();
    cancelled
}

/// `showBanner(version, supportsColor)`; true = cancelled with Ctrl+C.
pub fn show(version: &str) -> bool {
    let supports_color = std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty()) && stdout_tty();
    if !supports_color {
        return false;
    }
    let glyphs: [[&str; 3]; 9] = [
        ["\u{2588}\u{2580}\u{2580}\u{2580}", "\u{2588}   ", "\u{2580}\u{2580}\u{2580}\u{2580}"],
        ["\u{2588}\u{2580}\u{2580}\u{2588}", "\u{2588}  \u{2588}", "\u{2580}\u{2580}\u{2580}\u{2580}"],
        ["\u{2588}\u{2580}\u{2580}\u{2584}", "\u{2588}  \u{2588}", "\u{2580}  \u{2580}"],
        ["\u{2580}\u{2588}\u{2588}\u{2580}", " \u{2588}\u{2588} ", " \u{2580}\u{2580} "],
        [" \u{2588}\u{2588} ", " \u{2588}\u{2588} ", " \u{2580}\u{2580} "],
        ["\u{2588}\u{2580}\u{2580}\u{2584}", "\u{2588}  \u{2588}", "\u{2580}  \u{2580}"],
        ["\u{2588}  \u{2588}", "\u{2588}  \u{2588}", "\u{2580}\u{2580}\u{2580}\u{2580}"],
        ["\u{2588}\u{2580}\u{2580}\u{2588}", "\u{2588}\u{2580}\u{2580} ", "\u{2580}\u{2580}\u{2580}\u{2580}"],
        ["\u{2588}\u{2580}\u{2580}\u{2580}", "\u{2580}\u{2580}\u{2580}\u{2588}", "\u{2580}\u{2580}\u{2580}\u{2580}"],
    ];
    let colors: [(u8, u8, u8); 9] = [
        (0xFF, 0x6B, 0x6B),
        (0xFF, 0x8E, 0x53),
        (0xFF, 0xA9, 0x40),
        (0xFF, 0xD9, 0x3D),
        (0x6B, 0xCB, 0x77),
        (0x4D, 0x96, 0xFF),
        (0x38, 0xB6, 0xFF),
        (0x6C, 0x5C, 0xE7),
        (0x00, 0xFF, 0xC8),
    ];
    println!();
    for row in 0..3 {
        let mut line = String::from("  ");
        for (i, g) in glyphs.iter().enumerate() {
            let (r, gg, b) = colors[i];
            let cell = hex(r, gg, b, g[row]);
            line.push_str(&if i == 8 { bold(&cell) } else { cell });
            if i < 8 {
                line.push(' ');
            }
        }
        println!("{line}");
    }
    println!();
    println!(
        "  {}{}{}",
        bold(&white(&format!("v{version}"))),
        gray(" \u{2014} never lose context across "),
        cyan(&format!("{} AI coding agents", crate::types::TOOL_NAMES.len()))
    );
    println!();
    println!(
        "  {}{}{}{}{}{}{}",
        gray("\u{1f504} Cross-tool handoff"),
        gray(" \u{b7} "),
        gray("\u{1f50e} Inspect mode"),
        gray(" \u{b7} "),
        gray("\u{2699}\u{fe0f}  YAML config"),
        gray(" \u{b7} "),
        gray("\u{1f30d} Env var overrides")
    );
    println!(
        "  {}{}{}{}{}{}{}{}{}{}",
        gray("\u{1f39b}\u{fe0f} Try Presets:"),
        gray(" \u{b7} "),
        cyan("minimal"),
        gray(" \u{b7} "),
        cyan("standard"),
        gray(" \u{b7} "),
        cyan("verbose"),
        gray(" \u{b7} "),
        cyan("full"),
        gray(" (eg: npx continues --preset full for better context handoff!)")
    );
    println!("  {}", gray("\u{1f4a1} continues <tool> [n] to quick-resume"));
    rotating_line()
}

fn star_state_path() -> String {
    crate::util::join(&crate::index::continues_dir(), &["star-prompt.json"])
}

fn run_gh(args: &[&str], timeout_ms: u64) -> bool {
    let Ok(mut child) = std::process::Command::new("gh")
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return s.success(),
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// `maybePromptGithubStar`
pub fn maybe_prompt_star() {
    if !stdin_tty() || !stdout_tty() {
        return;
    }
    let path = star_state_path();
    if let Some(v) = crate::util::read_json(&path) {
        if v.get("prompted_at").is_some_and(|p| p.is_string()) {
            return;
        }
    }
    if !run_gh(&["--version"], 3000) {
        return;
    }
    let _ = std::fs::create_dir_all(crate::index::continues_dir());
    let state = serde_json::json!({ "prompted_at": crate::js::Date::now().iso().unwrap_or_default() });
    let _ = std::fs::write(&path, crate::js::stringify_pretty(&state));
    let msg = format!("{} {}", hex(0xFF, 0xD9, 0x3D, "\u{2b50}"), gray("Enjoying continues? Star it on GitHub?"));
    if confirm(&msg, true) != Some(true) {
        return;
    }
    if run_gh(&["api", "-X", "PUT", "/user/starred/yigitkonur/cli-continues"], 10000) {
        log_success(&hex(0x00, 0xFF, 0xC8, "Thanks for the star! \u{1f389}"));
    }
}
