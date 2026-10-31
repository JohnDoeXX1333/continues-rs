//! Session index v2 (SPEC section 7). Observable output equals TS `getAllSessions()`; storage differs.
//!
//! `~/.continues/index-v2/index.jsonl`: line 1 is a manifest (format, env fingerprint, per-source stamps),
//! then one line per session grouped by source in parser order. Within the TTL the file is served as is;
//! after it each source with a stat-only stamp (dst, claude) is re-parsed only when its stamp changed, and
//! every other source (all under 100 ms) is re-parsed. The final list is always rebuilt the TS way:
//! concatenation in TOOL_NAMES order, stable sort by `updatedAt` descending.

use crate::js::{self, Date};
use crate::registry::{Adapter, ADAPTERS};
use crate::types::{ParseOptions, Session};
use crate::util;
use rayon::prelude::*;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};


const FORMAT: u64 = 1;
const DEFAULT_TTL_MS: f64 = 30_000.0;

pub fn continues_dir() -> String {
    util::join(&util::home_str(), &[".continues"])
}

fn index_file() -> String {
    util::join(&continues_dir(), &["index-v2", "index.jsonl"])
}

fn ttl_ms() -> f64 {
    std::env::var("CONTINUES_INDEX_TTL_MS").ok().and_then(|v| v.trim().parse::<f64>().ok()).unwrap_or(DEFAULT_TTL_MS)
}

/// TS `computeEnvFingerprint()` inputs (every adapter envVar and extraEnvVars), plus HOME.
fn env_fingerprint() -> String {
    let mut seen = std::collections::HashSet::new();
    let mut parts = vec![];
    let mut add = |n: &str| {
        if seen.insert(n.to_string()) {
            parts.push(format!("{n}={}", std::env::var(n).unwrap_or_default()));
        }
    };
    add("HOME");
    for a in ADAPTERS {
        if let Some(e) = a.env_var {
            add(e);
        }
        for e in a.extra_env_vars {
            add(e);
        }
    }
    parts.sort();
    hex::encode(Sha256::digest(parts.join("|").as_bytes()))
}

/// Stat-only fingerprint of a source's discovery inputs; None = no cheap stamp, always re-parse.
/// File stamps hash the parser's own discovery list; tree stamps hash every entry under the source's
/// storage roots (a superset of its inputs). Known staleness: cwds decoded from slugs check directory
/// existence, which no stamp sees (SPEC 7.3).
fn stamp(source: &str) -> Option<String> {
    use crate::parsers::*;
    let mut h = Sha256::new();
    match source {
        "dst" => hash_files(&mut h, &dst::session_files()),
        "claude" => hash_files(&mut h, &claude::find_session_files(&ParseOptions::default())),
        "pi" | "omp" => hash_tree(&mut h, &pi::session_dir(source)),
        "droid" => {
            let (a, b) = droid::dirs();
            hash_tree(&mut h, &a);
            hash_tree(&mut h, &b);
        }
        "grok" => hash_tree(&mut h, &util::join(&grok::grok_home(), &["sessions"])),
        "cursor" => hash_tree(&mut h, &cursor::projects_dir()),
        "cmd" => hash_tree(&mut h, &cmd::projects_dir()),
        "qwen-code" => hash_tree(&mut h, &qwen::base_dir()),
        "kiro" => {
            for d in kiro::workspace_dirs() {
                hash_tree(&mut h, &d);
            }
            hash_tree(&mut h, &kiro::acp_dir());
        }
        "devin" => {
            let files: Vec<String> = devin::db_paths()
                .into_iter()
                .flat_map(|p| [p.clone(), format!("{p}-wal"), format!("{p}-shm")])
                .collect();
            hash_files(&mut h, &files);
        }
        _ => return None,
    }
    Some(hex::encode(h.finalize()))
}

fn hash_meta(h: &mut Sha256, path: &str, m: Option<&std::fs::Metadata>) {
    use std::os::unix::fs::MetadataExt;
    h.update(path.as_bytes());
    match m {
        Some(m) => h.update(format!("|{}|{}|{}|{}\n", m.len(), m.mtime(), m.mtime_nsec(), m.ino()).as_bytes()),
        None => h.update(b"|missing\n"),
    }
}

fn hash_files(h: &mut Sha256, files: &[String]) {
    for f in files {
        hash_meta(h, f, std::fs::metadata(f).ok().as_ref());
    }
}

/// Every entry under `root` (symlinks not followed), in sorted order.
fn hash_tree(h: &mut Sha256, root: &str) {
    let Ok(m) = std::fs::symlink_metadata(root) else {
        hash_meta(h, root, None);
        return;
    };
    hash_meta(h, root, Some(&m));
    if !m.is_dir() {
        return;
    }
    let mut stack = vec![root.to_string()];
    while let Some(dir) = stack.pop() {
        let Some(entries) = util::read_dir_sorted(&dir) else { continue };
        for e in entries {
            let p = format!("{}/{}", dir.trim_end_matches('/'), e.file_name().to_string_lossy());
            let Ok(m) = e.metadata() else { continue };
            hash_meta(h, &p, Some(&m));
            if m.is_dir() {
                stack.push(p);
            }
        }
    }
}

fn parse_source(a: &Adapter) -> Vec<Session> {
    let opts = ParseOptions { lightweight: true, ..Default::default() };
    std::panic::catch_unwind(|| (a.parse)(&opts)).unwrap_or_default()
}

// ── Session (de)serialization ────────────────────────────────────────────────

/// Interned key orders: each distinct parser key order is leaked once (a handful per process).
fn intern_order(keys: Vec<String>) -> &'static [&'static str] {
    static ORDERS: OnceLock<Mutex<HashMap<Vec<String>, &'static [&'static str]>>> = OnceLock::new();
    let mut m = ORDERS.get_or_init(Default::default).lock().unwrap();
    if let Some(o) = m.get(&keys) {
        return o;
    }
    let leaked: Vec<&'static str> = keys.iter().map(|k| &*Box::leak(k.clone().into_boxed_str())).collect();
    let slice: &'static [&'static str] = Box::leak(leaked.into_boxed_slice());
    m.insert(keys, slice);
    slice
}

/// Cache record: serde_json keeps lone-surrogate sentinels as raw UTF-8, so they round-trip.
#[derive(serde::Serialize, serde::Deserialize)]
struct Record {
    o: String,
    id: String,
    source: String,
    cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    #[serde(default, rename = "gitSha", skip_serializing_if = "Option::is_none")]
    git_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    summary: Option<String>,
    lines: Option<f64>,
    bytes: Option<f64>,
    c: Option<f64>,
    u: Option<f64>,
    #[serde(rename = "originalPath")]
    original_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
}

fn to_record(s: &Session) -> Record {
    let ms = |d: Date| d.is_valid().then_some(d.0);
    let num = |n: f64| n.is_finite().then_some(n);
    Record {
        o: s.order.join(","),
        id: s.id.clone(),
        source: s.source.clone(),
        cwd: s.cwd.clone(),
        repo: s.repo.clone(),
        branch: s.branch.clone(),
        git_sha: s.git_sha.clone(),
        summary: s.summary.clone(),
        lines: num(s.lines),
        bytes: num(s.bytes),
        c: ms(s.created_at),
        u: ms(s.updated_at),
        original_path: s.original_path.clone(),
        model: s.model.clone(),
    }
}

fn from_record(r: Record) -> Session {
    let mut s = Session::new(&r.source);
    s.order = intern_order(r.o.split(',').map(String::from).collect());
    s.id = r.id;
    s.cwd = r.cwd;
    s.repo = r.repo;
    s.branch = r.branch;
    s.git_sha = r.git_sha;
    s.summary = r.summary;
    s.lines = r.lines.unwrap_or(f64::NAN);
    s.bytes = r.bytes.unwrap_or(f64::NAN);
    s.created_at = r.c.map(Date).unwrap_or(Date::invalid());
    s.updated_at = r.u.map(Date).unwrap_or(Date::invalid());
    s.original_path = r.original_path;
    s.model = r.model;
    s
}

struct Cached {
    env: String,
    stamps: HashMap<String, Option<String>>,
    /// Final order (TOOL_NAMES concatenation, stable-sorted by updatedAt desc).
    all: Vec<Session>,
}

impl Cached {
    /// One source's sessions in its sorted order (a stable filter of the final order).
    fn source(&self, name: &str) -> Vec<Session> {
        self.all.iter().filter(|s| s.source == name).cloned().collect()
    }
}

fn load() -> Option<Cached> {
    let text = std::fs::read_to_string(index_file()).ok()?;
    let mut lines = text.split('\n');
    let head: Value = serde_json::from_str(lines.next()?).ok()?;
    if head.get("format").and_then(|v| v.as_u64()) != Some(FORMAT) {
        return None;
    }
    let env = head.get("env")?.as_str()?.to_string();
    let mut stamps = HashMap::new();
    for (k, v) in head.get("stamps")?.as_object()? {
        stamps.insert(k.clone(), v.as_str().map(String::from));
    }
    let all = lines.filter(|l| !l.is_empty()).filter_map(|l| serde_json::from_str::<Record>(l).ok()).map(from_record).collect();
    Some(Cached { env, stamps, all })
}

fn save(env: &str, stamps: &HashMap<String, Option<String>>, all: &[Session]) {
    let dir = util::join(&continues_dir(), &["index-v2"]);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let mut st = Map::new();
    for (k, v) in stamps {
        st.insert(k.clone(), v.clone().map(Value::String).unwrap_or(Value::Null));
    }
    let mut out = serde_json::to_string(&json!({"format": FORMAT, "env": env, "stamps": st})).unwrap_or_default();
    out.push('\n');
    for s in all {
        out.push_str(&serde_json::to_string(&to_record(s)).unwrap_or_default());
        out.push('\n');
    }
    let tmp = format!("{}.tmp{}", index_file(), std::process::id());
    if std::fs::write(&tmp, out).is_ok() {
        let _ = std::fs::rename(&tmp, index_file());
    }
}

fn index_age_ms() -> Option<f64> {
    let m = std::fs::metadata(index_file()).ok()?.modified().ok()?;
    Some(Date::now().0 - Date::ms_f64(m))
}

/// True when the next `all()` would have to revalidate (doctor's "index stale").
pub fn needs_revalidation() -> bool {
    match (index_age_ms(), load()) {
        (Some(age), Some(c)) => age > ttl_ms() || c.env != env_fingerprint(),
        _ => true,
    }
}

/// Sessions already loaded by this process (a CLI run asks several times, e.g. pick or resume).
static MEMO: Mutex<Option<Vec<Session>>> = Mutex::new(None);

/// `getAllSessions(forceRebuild)`.
pub fn all(force: bool) -> Vec<Session> {
    if !force {
        if let Some(v) = MEMO.lock().unwrap().as_ref() {
            return v.clone();
        }
    }
    let v = compute(force);
    *MEMO.lock().unwrap() = Some(v.clone());
    v
}

fn compute(force: bool) -> Vec<Session> {
    let env = env_fingerprint();
    let cached = if force { None } else { load().filter(|c| c.env == env) };
    if let Some(c) = cached.as_ref().filter(|_| index_age_ms().is_some_and(|age| age >= 0.0 && age <= ttl_ms())) {
        return c.all.clone();
    }
    let results: Vec<(String, Option<String>, Vec<Session>)> = ADAPTERS
        .par_iter()
        .map(|a| {
            let t0 = std::time::Instant::now();
            let r = revalidate_source(a, cached.as_ref());
            crate::log::debug(&format!("index: {} {:.1} ms", a.name, t0.elapsed().as_secs_f64() * 1e3));
            r
        })
        .collect();
    finish(env, results)
}

fn revalidate_source(a: &Adapter, cached: Option<&Cached>) -> (String, Option<String>, Vec<Session>) {
    {
        {
            let st = stamp(a.name);
            if let (Some(c), Some(new)) = (cached, &st) {
                if c.stamps.get(a.name).and_then(|x| x.as_ref()) == Some(new) {
                    return (a.name.to_string(), st, c.source(a.name));
                }
            }
            let mut list = parse_source(a);
            util::sort_by_updated_desc(&mut list);
            (a.name.to_string(), st, list)
        }
    }
}

fn finish(env: String, results: Vec<(String, Option<String>, Vec<Session>)>) -> Vec<Session> {
    let mut stamps = HashMap::new();
    let mut all: Vec<Session> = vec![];
    for (name, st, list) in results {
        stamps.insert(name, st);
        all.extend(list);
    }
    util::sort_by_updated_desc(&mut all);
    save(&env, &stamps, &all);
    all
}

/// `getSessionsBySource(source, forceRebuild)`.
pub fn by_source(source: &str, force: bool) -> Vec<Session> {
    all(force).into_iter().filter(|s| s.source == source).collect()
}

/// `findSession(id)`: first session (index order) whose id matches by prefix.
pub fn find(id: &str) -> Option<Session> {
    all(false).into_iter().find(|s| util::matches_session_id(&s.id, id))
}

/// `sessionsToJsonl`.
pub fn to_jsonl(sessions: &[Session]) -> String {
    sessions.iter().map(|s| js::to_output(&js::stringify(&s.to_json())).into_owned()).collect::<Vec<_>>().join("\n")
}
