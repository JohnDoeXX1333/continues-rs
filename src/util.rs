//! Shared helpers: parser-helpers.ts, content.ts, diff.ts, slug.ts, jsonl.ts, fs-helpers.ts,
//! session-id.ts, session-cwd.ts.

use crate::js;
use crate::types::{Message, Role};
use serde_json::Value;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

#[macro_export]
macro_rules! re {
    ($pat:expr) => {{
        static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        RE.get_or_init(|| regex::Regex::new($pat).unwrap())
    }};
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

pub fn home_str() -> String {
    home().to_string_lossy().to_string()
}

pub fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

pub fn path_str(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

/// `path.join`
pub fn join(base: &str, parts: &[&str]) -> String {
    let mut s = base.to_string();
    for p in parts {
        if s.is_empty() {
            s = p.to_string();
        } else if !p.is_empty() {
            s = format!("{s}/{p}");
        }
    }
    normalize(&s)
}

/// `path.normalize` (POSIX).
pub fn normalize(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let abs = p.starts_with('/');
    let trailing = p.ends_with('/');
    let mut out: Vec<&str> = vec![];
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if !out.is_empty() && *out.last().unwrap() != ".." {
                    out.pop();
                } else if !abs {
                    out.push("..");
                }
            }
            s => out.push(s),
        }
    }
    let mut r = out.join("/");
    if abs {
        r = format!("/{r}");
    }
    if r.is_empty() {
        r = ".".into();
    }
    if trailing && r != "/" {
        r.push('/');
    }
    r
}

/// `path.resolve(p)` against the process cwd.
pub fn resolve(p: &str) -> String {
    if p.starts_with('/') {
        let n = normalize(p);
        if n.len() > 1 { n.trim_end_matches('/').to_string() } else { n }
    } else {
        let cwd = std::env::current_dir().map(|c| path_str(&c)).unwrap_or_else(|_| "/".into());
        let n = normalize(&format!("{cwd}/{p}"));
        if n.len() > 1 { n.trim_end_matches('/').to_string() } else { n }
    }
}

pub fn basename(p: &str) -> String {
    let t = p.trim_end_matches('/');
    t.rsplit('/').next().unwrap_or("").to_string()
}

pub fn basename_ext(p: &str, ext: &str) -> String {
    let b = basename(p);
    if !ext.is_empty() && b.ends_with(ext) && b != ext { b[..b.len() - ext.len()].to_string() } else { b }
}

pub fn dirname(p: &str) -> String {
    let t = if p.len() > 1 { p.trim_end_matches('/') } else { p };
    match t.rfind('/') {
        Some(0) => "/".into(),
        Some(i) => t[..i].to_string(),
        None => ".".into(),
    }
}

pub fn extname(p: &str) -> String {
    let b = basename(p);
    match b.rfind('.') {
        Some(0) | None => String::new(),
        Some(i) => b[i..].to_string(),
    }
}

pub fn exists(p: &str) -> bool {
    !p.is_empty() && Path::new(p).exists()
}

pub fn mtime(md: &fs::Metadata) -> js::Date {
    md.modified().map(js::Date::from_system).unwrap_or(js::Date::invalid())
}

/// Node `stat.birthtime`: statx btime; libuv reports 0 when unavailable.
pub fn birthtime(md: &fs::Metadata) -> js::Date {
    md.created().map(js::Date::from_system).unwrap_or(js::Date::from_ms(0.0))
}

// ── parser-helpers.ts / content.ts ──────────────────────────────────────────

/// `cleanSummary(text, maxLen)`
pub fn clean_summary(text: &str, max: usize) -> String {
    let t = text.replace('\n', " ");
    let t = js::collapse_ws(&t);
    js::head(js::trim(&t), max)
}

pub fn repo_from_cwd(cwd: &str) -> String {
    if cwd.is_empty() {
        return String::new();
    }
    let parts: Vec<&str> = cwd.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() >= 2 {
        parts[parts.len() - 2..].join("/")
    } else {
        parts.last().map(|s| s.to_string()).unwrap_or_default()
    }
}

pub fn repo_from_git_url(url: &str) -> String {
    if url.is_empty() {
        return String::new();
    }
    match crate::re!(r"[/:]([A-Za-z0-9_-]+)/([A-Za-z0-9_.-]+?)(?:\.git)?\z").captures(url) {
        Some(c) => format!("{}/{}", &c[1], &c[2]),
        None => String::new(),
    }
}

pub fn extract_repo(git_url: Option<&str>, cwd: &str) -> String {
    if let Some(u) = git_url.filter(|u| !u.is_empty()) {
        let r = repo_from_git_url(u);
        if !r.is_empty() {
            return r;
        }
    }
    repo_from_cwd(cwd)
}

/// `trimMessages(messages, maxCount)`
pub fn trim_messages(messages: &[Message], max: usize) -> Vec<Message> {
    let tail = tail_slice(messages, max);
    let has_user = tail.iter().any(|m| m.role == Role::User);
    if has_user || messages.len() <= max {
        return tail.to_vec();
    }
    for i in (0..messages.len()).rev() {
        if messages[i].role == Role::User {
            let end = (i + max).min(messages.len());
            return messages[i..end].to_vec();
        }
    }
    tail.to_vec()
}

/// Index range `[start, end)` that `trimMessages` selects.
pub fn trim_range(roles: &[Role], max: usize) -> (usize, usize) {
    let n = roles.len();
    let tail_start = if max == 0 || max >= n { 0 } else { n - max };
    let has_user = roles[tail_start..].iter().any(|r| *r == Role::User);
    if has_user || n <= max {
        return (tail_start, n);
    }
    for i in (0..n).rev() {
        if roles[i] == Role::User {
            return (i, (i + max).min(n));
        }
    }
    (tail_start, n)
}

/// `arr.slice(-n)` (with JS `-0` meaning the whole array).
pub fn tail_slice<T>(v: &[T], n: usize) -> &[T] {
    if n == 0 || n >= v.len() { v } else { &v[v.len() - n..] }
}

pub fn text_from_blocks(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .filter(|c| c.get("type").and_then(|t| t.as_str()) == Some("text") && js::truthy(c.get("text")))
            .map(|c| crate::types::js_string(c.get("text").unwrap()))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

pub fn is_system_content(t: &str) -> bool {
    t.starts_with("<system-reminder>")
        || t.starts_with("<permissions")
        || t.starts_with("<environment_context>")
        || t.starts_with("<external_links>")
        || t.starts_with("<image_files>")
        || t.starts_with("# AGENTS.md")
}

pub fn is_real_user_message(t: &str) -> bool {
    !t.is_empty() && !t.starts_with('<') && !t.starts_with('/') && !t.contains("Session Handoff")
}

pub fn clean_user_query_text(t: &str) -> String {
    match crate::re!(r"<user_query>[\s\x{FEFF}]*((?s:.)*?)[\s\x{FEFF}]*</user_query>").captures(t) {
        Some(c) => js::trim(&c[1]).to_string(),
        None => t.to_string(),
    }
}

// ── diff.ts ─────────────────────────────────────────────────────────────────

pub fn format_new_file_diff(content: &str, path: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = content.split('\n').collect();
    let capped: Vec<String> = lines.iter().take(max_lines).map(|l| format!("+{l}")).collect();
    let truncated = lines.len().saturating_sub(max_lines);
    let mut d = format!("--- /dev/null\n+++ b/{path}\n{}", capped.join("\n"));
    if truncated > 0 {
        d.push_str(&format!("\n+{truncated} lines truncated"));
    }
    d
}

pub fn format_edit_diff(old: &str, new: &str, path: &str, max_lines: usize) -> String {
    let mut lines: Vec<String> = old.split('\n').map(|l| format!("-{l}")).collect();
    lines.extend(new.split('\n').map(|l| format!("+{l}")));
    let truncated = lines.len().saturating_sub(max_lines);
    lines.truncate(max_lines);
    let mut d = format!("--- a/{path}\n+++ b/{path}\n{}", lines.join("\n"));
    if truncated > 0 {
        d.push_str(&format!("\n+{truncated} lines truncated"));
    }
    d
}

pub fn stdout_tail(output: &str, n: usize) -> String {
    let lines: Vec<&str> = output.split('\n').filter(|l| !js::trim(l).is_empty()).collect();
    tail_slice(&lines, n).join("\n")
}

pub fn count_diff_stats(diff: &str) -> (f64, f64) {
    let (mut a, mut r) = (0.0, 0.0);
    for l in diff.split('\n') {
        if l.starts_with('+') && !l.starts_with("+++") {
            a += 1.0;
        } else if l.starts_with('-') && !l.starts_with("---") {
            r += 1.0;
        }
    }
    (a, r)
}

// ── slug.ts ─────────────────────────────────────────────────────────────────

pub fn cwd_from_slug(slug: &str) -> String {
    let parts: Vec<&str> = slug.split('-').collect();
    let mut best: Option<String> = None;
    fn candidates(segments: &[String]) -> Vec<String> {
        let unix = format!("/{}", segments.join("/"));
        if let Some(first) = segments.first() {
            if first.len() == 1 && first.chars().all(|c| c.is_ascii_alphabetic()) {
                let drive = first.to_ascii_uppercase();
                let rest = segments[1..].join("/");
                let win = if rest.is_empty() { format!("{drive}:/") } else { format!("{drive}:/{rest}") };
                return vec![unix, win];
            }
        }
        vec![unix]
    }
    fn resolve(idx: usize, segments: Vec<String>, merges: u32, parts: &[&str], best: &mut Option<String>) {
        if best.is_some() {
            return;
        }
        if segments.len() > 1 {
            let closed = candidates(&segments[..segments.len() - 1]);
            if !closed.iter().any(|p| Path::new(p).exists()) {
                return;
            }
        }
        if idx >= parts.len() {
            for p in candidates(&segments) {
                if Path::new(&p).exists() {
                    *best = Some(p);
                    break;
                }
            }
            return;
        }
        let part = parts[idx];
        let mut next = segments.clone();
        next.push(part.to_string());
        resolve(idx + 1, next, merges, parts, best);
        if best.is_some() {
            return;
        }
        if !segments.is_empty() && merges > 0 {
            let last = segments.last().unwrap().clone();
            let rest = &segments[..segments.len() - 1];
            let mut a = rest.to_vec();
            a.push(format!("{last}.{part}"));
            resolve(idx + 1, a, merges - 1, parts, best);
            if best.is_some() {
                return;
            }
            let mut b = rest.to_vec();
            b.push(format!("{last}-{part}"));
            resolve(idx + 1, b, merges - 1, parts, best);
        }
    }
    resolve(0, vec![], 2, &parts, &mut best);
    if let Some(b) = best {
        return b;
    }
    format!("/{}", slug.replace('-', "/"))
}

pub fn matches_cwd(session_cwd: &str, target: &str) -> bool {
    if session_cwd.is_empty() || target.is_empty() {
        return false;
    }
    let t = target.trim_end_matches('/');
    if t.is_empty() {
        return false;
    }
    let s = session_cwd.trim_end_matches('/');
    s == t || s.starts_with(&format!("{t}/"))
}

// ── session-id.ts / session-cwd.ts ──────────────────────────────────────────

pub fn short_id(id: &str, n: usize) -> String {
    js::head(id.strip_prefix("session-").unwrap_or(id), n)
}

pub fn matches_session_id(id: &str, q: &str) -> bool {
    id.starts_with(q) || id.strip_prefix("session-").unwrap_or(id).starts_with(q)
}

pub fn find_repo_root(dir: &str) -> Option<String> {
    let mut cur = resolve(dir);
    let home = home_str();
    loop {
        if Path::new(&format!("{}/.git", cur.trim_end_matches('/'))).exists() {
            return if cur == home { None } else { Some(cur) };
        }
        let parent = dirname(&cur);
        if parent == cur {
            return None;
        }
        cur = parent;
    }
}

// ── fs-helpers.ts ───────────────────────────────────────────────────────────

/// `fs.readdirSync`: libuv's scandir sorts entries bytewise by name.
pub fn read_dir_sorted(dir: &str) -> Option<Vec<fs::DirEntry>> {
    let mut v: Vec<fs::DirEntry> = fs::read_dir(dir).ok()?.flatten().collect();
    {
        use std::os::unix::ffi::OsStrExt;
        v.sort_by(|a, b| a.file_name().as_bytes().cmp(b.file_name().as_bytes()));
    }
    Some(v)
}

/// `findFiles(root, { match, recursive, maxDepth })`. Visits in readdir order.
pub fn find_files(root: &str, recursive: bool, max_depth: usize, matcher: &dyn Fn(&str, &str) -> bool) -> Vec<String> {
    let mut out = vec![];
    if !exists(root) {
        return out;
    }
    let mut seen = std::collections::HashSet::new();
    fn walk(
        dir: &str,
        depth: usize,
        recursive: bool,
        max_depth: usize,
        matcher: &dyn Fn(&str, &str) -> bool,
        out: &mut Vec<String>,
        seen: &mut std::collections::HashSet<(u64, u64)>,
    ) {
        if depth > max_depth {
            return;
        }
        let Some(rd) = read_dir_sorted(dir) else { return };
        if let Ok(md) = fs::metadata(dir) {
            use std::os::unix::fs::MetadataExt;
            if !seen.insert((md.dev(), md.ino())) {
                return; // symlink loop guard (divergence register #8)
            }
        }
        for e in rd {
            let name = e.file_name().to_string_lossy().to_string();
            let full = format!("{}/{}", dir.trim_end_matches('/'), name);
            let Ok(ft) = e.file_type() else { continue };
            let (mut is_dir, mut is_file) = (ft.is_dir(), ft.is_file());
            if ft.is_symlink() {
                match fs::metadata(&full) {
                    Ok(m) => {
                        is_dir = m.is_dir();
                        is_file = m.is_file();
                    }
                    Err(_) => continue,
                }
            }
            if is_dir && recursive {
                walk(&full, depth + 1, recursive, max_depth, matcher, out, seen);
            } else if is_file && matcher(&name, &full) {
                out.push(full);
            }
        }
    }
    walk(root, 0, recursive, max_depth, matcher, &mut out, &mut seen);
    out
}

pub fn list_subdirectories(dir: &str) -> Vec<String> {
    let Some(rd) = read_dir_sorted(dir) else { return vec![] };
    let mut out = vec![];
    for e in rd {
        let full = format!("{}/{}", dir.trim_end_matches('/'), e.file_name().to_string_lossy());
        let Ok(ft) = e.file_type() else { continue };
        let is_dir = if ft.is_symlink() { fs::metadata(&full).map(|m| m.is_dir()).unwrap_or(false) } else { ft.is_dir() };
        if is_dir {
            out.push(full);
        }
    }
    out
}

// ── jsonl.ts ────────────────────────────────────────────────────────────────

const MAX_LINE_CHARS: usize = 16 * 1024 * 1024;
const HEAD_MAX_BYTES: usize = 512 * 1024;

pub enum Flow {
    Continue,
    Stop,
}

fn decode_line(bytes: &[u8]) -> String {
    let b = if bytes.last() == Some(&b'\r') { &bytes[..bytes.len() - 1] } else { bytes };
    String::from_utf8_lossy(b).into_owned()
}

/// `scanJsonlLines`: visit every line (raw text) with its index.
pub fn scan_lines(path: &str, max_bytes: Option<usize>, mut visit: impl FnMut(&str, usize) -> Flow) {
    let Ok(mut f) = fs::File::open(path) else { return };
    let mut data = vec![];
    match max_bytes {
        Some(n) => {
            let _ = f.by_ref().take(n as u64).read_to_end(&mut data);
        }
        None => {
            let _ = f.read_to_end(&mut data);
        }
    }
    let capped = max_bytes.is_some_and(|n| data.len() >= n);
    let mut idx = 0;
    let mut start = 0;
    while start <= data.len() {
        match memchr(b'\n', &data[start..]) {
            Some(off) => {
                let raw = &data[start..start + off];
                start += off + 1;
                if raw.len() > MAX_LINE_CHARS && js::len(&String::from_utf8_lossy(raw)) > MAX_LINE_CHARS {
                    idx += 1;
                    continue;
                }
                if let Flow::Stop = visit(&decode_line(raw), idx) {
                    return;
                }
                idx += 1;
            }
            None => {
                // Last line without newline: still visited unless the byte cap cut the stream.
                if start < data.len() && !capped {
                    let raw = &data[start..];
                    if !(raw.len() > MAX_LINE_CHARS && js::len(&String::from_utf8_lossy(raw)) > MAX_LINE_CHARS) {
                        visit(&decode_line(raw), idx);
                    }
                }
                break;
            }
        }
    }
}

pub fn memchr(b: u8, hay: &[u8]) -> Option<usize> {
    hay.iter().position(|x| *x == b)
}

/// `readJsonlFile`: all lines that parse as JSON.
pub fn read_jsonl(path: &str) -> Vec<Value> {
    let mut out = vec![];
    scan_lines(path, None, |line, _| {
        if let Ok(v) = serde_json::from_str::<Value>(line) {
            out.push(v);
        }
        Flow::Continue
    });
    out
}

/// `scanJsonlFile`
pub fn scan_jsonl(path: &str, max_bytes: Option<usize>, mut visit: impl FnMut(&Value, usize) -> Flow) {
    scan_lines(path, max_bytes, |line, i| match serde_json::from_str::<Value>(line) {
        Ok(v) => visit(&v, i),
        Err(_) => Flow::Continue,
    });
}

/// `scanJsonlHead(path, maxLines, visitor, { maxBytes })`
pub fn scan_jsonl_head(path: &str, max_lines: usize, max_bytes: Option<usize>, mut visit: impl FnMut(&Value, usize) -> Flow) {
    if max_lines == 0 {
        return;
    }
    let cap = max_bytes.unwrap_or(HEAD_MAX_BYTES);
    let Ok(f) = fs::File::open(path) else { return };
    let mut data = vec![];
    let _ = f.take(cap as u64).read_to_end(&mut data);
    let at_eof = data.len() < cap || {
        // Exactly cap bytes read: EOF only if the file is not longer.
        fs::metadata(path).map(|m| m.len() as usize <= cap).unwrap_or(true)
    };
    let mut idx = 0;
    let mut start = 0;
    while idx < max_lines {
        match memchr(b'\n', &data[start..]) {
            Some(off) => {
                let raw = &data[start..start + off];
                start += off + 1;
                let line = decode_line(raw);
                if js::len(&line) > MAX_LINE_CHARS {
                    idx += 1;
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    if let Flow::Stop = visit(&v, idx) {
                        return;
                    }
                }
                idx += 1;
            }
            None => {
                if at_eof && start < data.len() {
                    let line = decode_line(&data[start..]);
                    if js::len(&line) <= MAX_LINE_CHARS {
                        if let Ok(v) = serde_json::from_str::<Value>(&line) {
                            visit(&v, idx);
                        }
                    }
                }
                return;
            }
        }
    }
}

/// `getFileStats`: newline count (+1 if the last byte is not a newline) and size.
pub fn file_stats(path: &str) -> (f64, f64) {
    let Ok(md) = fs::metadata(path) else { return (0.0, 0.0) };
    let size = md.len() as f64;
    if md.len() == 0 {
        return (0.0, size);
    }
    let Ok(mut f) = fs::File::open(path) else { return (0.0, size) };
    let mut buf = vec![0u8; 256 * 1024];
    let (mut lines, mut last) = (0usize, 0u8);
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                lines += buf[..n].iter().filter(|b| **b == b'\n').count();
                last = buf[n - 1];
            }
            Err(_) => return (0.0, size),
        }
    }
    if last != b'\n' {
        lines += 1;
    }
    (lines as f64, size)
}

/// Read a file as UTF-8 (lossy), like `fs.readFileSync(p, 'utf8')`.
pub fn read_text(path: &str) -> Option<String> {
    fs::read(path).ok().map(|b| String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

pub fn read_json(path: &str) -> Option<Value> {
    serde_json::from_str(&read_text(path)?).ok()
}

/// Stable merge sort that tolerates inconsistent comparators (JS `Array.prototype.sort` never throws).
pub fn stable_sort_by<T: Clone>(v: &mut Vec<T>, cmp: impl Fn(&T, &T) -> f64) {
    if v.len() < 2 {
        return;
    }
    let mut buf: Vec<T> = v.clone();
    fn merge_sort<T: Clone>(a: &mut [T], b: &mut [T], cmp: &dyn Fn(&T, &T) -> f64) {
        let n = a.len();
        if n < 2 {
            return;
        }
        let mid = n / 2;
        merge_sort(&mut a[..mid], &mut b[..mid], cmp);
        merge_sort(&mut a[mid..], &mut b[mid..], cmp);
        b[..n].clone_from_slice(a);
        let (mut i, mut j, mut k) = (0, mid, 0);
        while i < mid && j < n {
            // take from the right only when strictly less (keeps stability)
            if cmp(&b[j], &b[i]) < 0.0 {
                a[k] = b[j].clone();
                j += 1;
            } else {
                a[k] = b[i].clone();
                i += 1;
            }
            k += 1;
        }
        while i < mid {
            a[k] = b[i].clone();
            i += 1;
            k += 1;
        }
        while j < n {
            a[k] = b[j].clone();
            j += 1;
            k += 1;
        }
    }
    merge_sort(v.as_mut_slice(), buf.as_mut_slice(), &cmp);
}

/// `sessions.sort((a, b) => b.updatedAt.getTime() - a.updatedAt.getTime())`
pub fn sort_by_updated_desc(v: &mut Vec<crate::types::Session>) {
    stable_sort_by(v, |a, b| b.updated_at.0 - a.updated_at.0);
}
