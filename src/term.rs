//! Terminal output: chalk-compatible colors, clack-style log lines, a spinner and the interactive
//! prompts (select with type-to-filter, confirm). Byte parity only matters for uncolored output;
//! colored and interactive output is behavior-class (SPEC 9.2).

use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

pub fn stdout_tty() -> bool {
    std::io::stdout().is_terminal()
}

pub fn stdin_tty() -> bool {
    std::io::stdin().is_terminal()
}

/// chalk (supports-color) level for stdout: 0 none, 1 basic, 2 ansi256, 3 truecolor.
pub fn level() -> u8 {
    static L: OnceLock<u8> = OnceLock::new();
    *L.get_or_init(|| {
        if let Ok(f) = std::env::var("FORCE_COLOR") {
            return match f.as_str() {
                "0" | "false" => 0,
                "2" => 2,
                "3" => 3,
                _ => 1,
            };
        }
        if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) || !stdout_tty() {
            return 0;
        }
        let term = std::env::var("TERM").unwrap_or_default();
        if term == "dumb" {
            return 0;
        }
        let ct = std::env::var("COLORTERM").unwrap_or_default();
        if ct == "truecolor" || ct == "24bit" {
            return 3;
        }
        if term.contains("256") || term.starts_with("xterm-kitty") || term.starts_with("alacritty") {
            return 2;
        }
        1
    })
}

fn wrap(open: &str, close: &str, s: &str) -> String {
    if level() == 0 || s.is_empty() {
        return s.to_string();
    }
    // chalk re-opens the style after any nested close code
    let inner = s.replace(close, &format!("{close}{open}"));
    format!("{open}{inner}{close}")
}

pub fn fg(code: u8, s: &str) -> String {
    wrap(&format!("\x1b[{code}m"), "\x1b[39m", s)
}
pub fn gray(s: &str) -> String {
    fg(90, s)
}
pub fn red(s: &str) -> String {
    fg(31, s)
}
pub fn green(s: &str) -> String {
    fg(32, s)
}
pub fn yellow(s: &str) -> String {
    fg(33, s)
}
pub fn blue(s: &str) -> String {
    fg(34, s)
}
pub fn magenta(s: &str) -> String {
    fg(35, s)
}
pub fn cyan(s: &str) -> String {
    fg(36, s)
}
pub fn white(s: &str) -> String {
    fg(37, s)
}
pub fn bold(s: &str) -> String {
    wrap("\x1b[1m", "\x1b[22m", s)
}
pub fn dim(s: &str) -> String {
    wrap("\x1b[2m", "\x1b[22m", s)
}

fn rgb_to_ansi256(r: u8, g: u8, b: u8) -> u8 {
    if r == g && g == b {
        if r < 8 {
            return 16;
        }
        if r > 248 {
            return 231;
        }
        return (((r as f64 - 8.0) / 247.0) * 24.0).round() as u8 + 232;
    }
    let c = |v: u8| (v as f64 / 255.0 * 5.0).round() as u8;
    16 + 36 * c(r) + 6 * c(g) + c(b)
}

fn rgb_to_ansi16(r: u8, g: u8, b: u8) -> u8 {
    let value = ((r.max(g).max(b) as f64) / 255.0 * 2.0).round() as u8;
    if value == 0 {
        return 30;
    }
    let mut code = 30 + (((b as f64 / 255.0).round() as u8) << 2 | ((g as f64 / 255.0).round() as u8) << 1 | (r as f64 / 255.0).round() as u8);
    if value == 2 {
        code += 60;
    }
    code
}

pub fn hex(r: u8, g: u8, b: u8, s: &str) -> String {
    match level() {
        0 => s.to_string(),
        3 => wrap(&format!("\x1b[38;2;{r};{g};{b}m"), "\x1b[39m", s),
        2 => wrap(&format!("\x1b[38;5;{}m", rgb_to_ansi256(r, g, b)), "\x1b[39m", s),
        _ => wrap(&format!("\x1b[{}m", rgb_to_ansi16(r, g, b)), "\x1b[39m", s),
    }
}

pub fn bg_hex(r: u8, g: u8, b: u8, s: &str) -> String {
    match level() {
        0 => s.to_string(),
        3 => wrap(&format!("\x1b[48;2;{r};{g};{b}m"), "\x1b[49m", s),
        2 => wrap(&format!("\x1b[48;5;{}m", rgb_to_ansi256(r, g, b)), "\x1b[49m", s),
        _ => wrap(&format!("\x1b[{}m", rgb_to_ansi16(r, g, b) + 10), "\x1b[49m", s),
    }
}

/// The adapter's registry color.
pub fn source_color(source: &str, s: &str) -> String {
    match crate::registry::get(source).map(|a| a.color) {
        Some(crate::registry::Color::Ansi(c)) => fg(c, s),
        Some(crate::registry::Color::Rgb(r, g, b)) => hex(r, g, b, s),
        None => white(s),
    }
}

/// Strip ANSI escape sequences (for width computations).
pub fn strip_ansi(s: &str) -> String {
    crate::re!(r"\x1b\[[0-9;]*m").replace_all(s, "").into_owned()
}

// ── clack-style lines ────────────────────────────────────────────────────────

const BAR: &str = "\u{2502}";

pub fn intro(title: &str) {
    println!("{}  {title}", gray("\u{250c}"));
}
pub fn outro(msg: &str) {
    println!("{}\n{}  {msg}\n", gray(BAR), gray("\u{2514}"));
}
pub fn cancel(msg: &str) {
    println!("{}  {}\n", gray("\u{2514}"), red(msg));
}
fn log_line(symbol: String, msg: &str) {
    let mut lines = msg.split('\n');
    println!("{}", gray(BAR));
    println!("{symbol}  {}", lines.next().unwrap_or(""));
    for l in lines {
        println!("{}  {l}", gray(BAR));
    }
}
pub fn log_info(msg: &str) {
    log_line(blue("\u{25cf}"), msg)
}
pub fn log_step(msg: &str) {
    log_line(green("\u{25c7}"), msg)
}
pub fn log_warn(msg: &str) {
    log_line(yellow("\u{25b2}"), msg)
}
pub fn log_error(msg: &str) {
    log_line(red("\u{25a0}"), msg)
}
pub fn log_success(msg: &str) {
    log_line(green("\u{25c6}"), msg)
}

// ── Spinner ──────────────────────────────────────────────────────────────────

pub struct Spinner {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Spinner {
    /// Spinner on stderr (ora) or stdout (clack); a no-op when that stream is not a terminal.
    pub fn start(msg: &str, on_stdout: bool) -> Spinner {
        let stop = Arc::new(AtomicBool::new(false));
        let tty = if on_stdout { stdout_tty() } else { std::io::stderr().is_terminal() };
        if !tty {
            return Spinner { stop, handle: None };
        }
        let s2 = stop.clone();
        let msg = msg.to_string();
        let handle = std::thread::spawn(move || {
            let frames = ["\u{280b}", "\u{2819}", "\u{2839}", "\u{2838}", "\u{283c}", "\u{2834}", "\u{2826}", "\u{2827}", "\u{2807}", "\u{280f}"];
            let mut i = 0;
            // Short operations finish before the first frame; skip drawing for them.
            std::thread::sleep(std::time::Duration::from_millis(80));
            while !s2.load(Ordering::Relaxed) {
                let line = format!("\r\x1b[2K{} {msg}", cyan(frames[i % frames.len()]));
                if on_stdout {
                    let _ = std::io::stdout().write_all(line.as_bytes());
                    let _ = std::io::stdout().flush();
                } else {
                    let _ = std::io::stderr().write_all(line.as_bytes());
                }
                i += 1;
                std::thread::sleep(std::time::Duration::from_millis(80));
            }
            let clear = "\r\x1b[2K";
            if on_stdout {
                let _ = std::io::stdout().write_all(clear.as_bytes());
                let _ = std::io::stdout().flush();
            } else {
                let _ = std::io::stderr().write_all(clear.as_bytes());
            }
        });
        Spinner { stop, handle: Some(handle) }
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Spinner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

// ── Prompts ──────────────────────────────────────────────────────────────────

pub struct Choice<T> {
    pub value: T,
    pub label: String,
    pub hint: Option<String>,
}

/// Raw-mode guard: restores the terminal and shows the cursor on drop.
struct Raw;
impl Raw {
    fn enter() -> std::io::Result<Raw> {
        crossterm::terminal::enable_raw_mode()?;
        let _ = crossterm::execute!(std::io::stdout(), crossterm::cursor::Hide);
        Ok(Raw)
    }
}
impl Drop for Raw {
    fn drop(&mut self) {
        let _ = crossterm::execute!(std::io::stdout(), crossterm::cursor::Show);
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

fn term_width() -> usize {
    crossterm::terminal::size().ok().map(|(w, _)| w as usize).filter(|w| *w > 0).unwrap_or(80).max(20)
}

/// Visible-width truncation of a possibly colored line (cuts plain text; keeps it single-line).
fn fit(line: &str, width: usize) -> String {
    let plain = strip_ansi(line);
    if plain.chars().count() <= width {
        return line.to_string();
    }
    let cut: String = plain.chars().take(width.saturating_sub(1)).collect();
    format!("{cut}\u{2026}")
}

/// clack `autocomplete`: type to filter, arrows to move, Enter to pick, Esc/Ctrl+C to cancel.
/// Returns None on cancel.
pub fn autocomplete<T: Clone>(message: &str, choices: &[Choice<T>], initial: Option<usize>, max_items: usize) -> Option<T> {
    use crossterm::event::{read, Event, KeyCode, KeyEventKind, KeyModifiers};
    let _raw = Raw::enter().ok()?;
    let mut out = std::io::stdout();
    let mut filter = String::new();
    let mut cursor = initial.unwrap_or(0);
    let mut drawn = 0usize;
    let plain_labels: Vec<String> =
        choices.iter().map(|c| crate::js::to_lower(&strip_ansi(&format!("{} {}", c.label, c.hint.clone().unwrap_or_default())))).collect();
    let result = loop {
        let needle = crate::js::to_lower(&filter);
        let visible: Vec<usize> = (0..choices.len()).filter(|i| needle.is_empty() || plain_labels[*i].contains(&needle)).collect();
        if cursor >= visible.len() {
            cursor = visible.len().saturating_sub(1);
        }
        let start = if cursor >= max_items { cursor + 1 - max_items } else { 0 };
        let width = term_width().saturating_sub(4);
        let mut lines = vec![format!("{}", gray(BAR)), format!("{}  {message}", cyan("\u{25c6}"))];
        lines.push(format!("{}  {}{}", cyan(BAR), if filter.is_empty() { dim("Type to search...") } else { filter.clone() }, ""));
        if visible.is_empty() {
            lines.push(format!("{}  {}", cyan(BAR), dim("No matches")));
        }
        for (row, idx) in visible.iter().enumerate().skip(start).take(max_items) {
            let c = &choices[*idx];
            let hint = c.hint.as_ref().map(|h| format!(" {}", dim(&format!("({h})")))).unwrap_or_default();
            let line = if row == cursor {
                format!("{}  {} {}{hint}", cyan(BAR), green("\u{25cf}"), c.label)
            } else {
                format!("{}  {} {}", cyan(BAR), dim("\u{25cb}"), c.label)
            };
            lines.push(fit(&line, width));
        }
        if visible.len() > max_items {
            lines.push(format!("{}  {}", cyan(BAR), dim(&format!("... {} more", visible.len() - max_items))));
        }
        lines.push(cyan("\u{2514}"));
        let _ = write!(out, "{}", if drawn > 0 { format!("\x1b[{drawn}A\r\x1b[J") } else { String::new() });
        for l in &lines {
            let _ = write!(out, "{l}\r\n");
        }
        let _ = out.flush();
        drawn = lines.len();
        let Ok(ev) = read() else { break None };
        let Event::Key(k) = ev else { continue };
        if k.kind == KeyEventKind::Release {
            continue;
        }
        match k.code {
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break None,
            KeyCode::Esc => break None,
            KeyCode::Enter => {
                if let Some(i) = visible.get(cursor) {
                    break Some(*i);
                }
            }
            KeyCode::Up => cursor = if cursor == 0 { visible.len().saturating_sub(1) } else { cursor - 1 },
            KeyCode::Down => cursor = if visible.is_empty() || cursor + 1 >= visible.len() { 0 } else { cursor + 1 },
            KeyCode::PageUp => cursor = cursor.saturating_sub(max_items),
            KeyCode::PageDown => cursor = (cursor + max_items).min(visible.len().saturating_sub(1)),
            KeyCode::Backspace => {
                filter.pop();
                cursor = 0;
            }
            KeyCode::Char(ch) => {
                filter.push(ch);
                cursor = 0;
            }
            _ => {}
        }
    };
    // Collapse to the clack "submitted" form.
    let _ = write!(out, "\x1b[{drawn}A\r\x1b[J");
    match result {
        Some(i) => {
            let _ = write!(out, "{}\r\n{}  {message}\r\n{}  {}\r\n", gray(BAR), green("\u{25c7}"), gray(BAR), choices[i].label);
            let _ = out.flush();
            Some(choices[i].value.clone())
        }
        None => {
            let _ = write!(out, "{}\r\n{}  {message}\r\n", gray(BAR), red("\u{25a0}"));
            let _ = out.flush();
            None
        }
    }
}

/// clack `confirm`. None on cancel.
pub fn confirm(message: &str, initial: bool) -> Option<bool> {
    use crossterm::event::{read, Event, KeyCode, KeyEventKind, KeyModifiers};
    let _raw = Raw::enter().ok()?;
    let mut out = std::io::stdout();
    let mut yes = initial;
    let mut drawn = 0;
    let result = loop {
        let opts = if yes {
            format!("{} Yes {} {}", green("\u{25cf}"), dim("/"), dim("\u{25cb} No"))
        } else {
            format!("{} {} {} No", dim("\u{25cb} Yes"), dim("/"), green("\u{25cf}"))
        };
        let lines = [gray(BAR), format!("{}  {message}", cyan("\u{25c6}")), format!("{}  {opts}", cyan(BAR)), cyan("\u{2514}")];
        let _ = write!(out, "{}", if drawn > 0 { format!("\x1b[{drawn}A\r\x1b[J") } else { String::new() });
        for l in &lines {
            let _ = write!(out, "{l}\r\n");
        }
        let _ = out.flush();
        drawn = lines.len();
        let Ok(Event::Key(k)) = read() else { continue };
        if k.kind == KeyEventKind::Release {
            continue;
        }
        match k.code {
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break None,
            KeyCode::Esc => break None,
            KeyCode::Enter => break Some(yes),
            KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down | KeyCode::Tab => yes = !yes,
            KeyCode::Char('y') | KeyCode::Char('Y') => break Some(true),
            KeyCode::Char('n') | KeyCode::Char('N') => break Some(false),
            _ => {}
        }
    };
    let _ = write!(out, "\x1b[{drawn}A\r\x1b[J");
    match result {
        Some(v) => {
            let _ = write!(out, "{}\r\n{}  {message}\r\n{}  {}\r\n", gray(BAR), green("\u{25c7}"), gray(BAR), dim(if v { "Yes" } else { "No" }));
        }
        None => {
            let _ = write!(out, "{}\r\n{}  {message}\r\n", gray(BAR), red("\u{25a0}"));
        }
    }
    let _ = out.flush();
    result
}
