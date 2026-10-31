//! Kiro IDE workspace sessions and ACP JSON/JSONL sessions (src/parsers/kiro.ts).

use crate::config::Config;
use crate::js;
use crate::markdown;
use crate::summarizer::{self, AddOpts, Collector};
use crate::types::*;
use crate::util;
use rayon::prelude::*;
use serde_json::Value;

const ORDER: &[&str] =
    &["id", "source", "cwd", "repo", "lines", "bytes", "createdAt", "updatedAt", "originalPath", "summary", "model"];
const FIDELITY_WARNING: &str = "Kiro fidelity warning: this parser supports IDE workspace JSON and ACP JSON/JSONL sessions; normal Kiro CLI SQLite stores under ~/.kiro/ are skipped (and the parallel store at ~/Library/Application Support/kiro-cli/data.sqlite3) because the exact schema is not publicly documented.";
const UPDATE_KEYS: [&str; 5] = ["sessionUpdate", "type", "kind", "updateType", "eventType"];

pub fn workspace_dirs() -> Vec<String> {
    let h = util::home_str();
    let rel = ["User", "globalStorage", "kiro.kiroagent", "workspace-sessions"];
    let mut dirs: Vec<String> = vec![];
    for base in [["Library", "Application Support", "Kiro"].as_slice(), [".config", "Kiro"].as_slice(), ["AppData", "Roaming", "Kiro"].as_slice()] {
        let mut parts: Vec<&str> = base.to_vec();
        parts.extend(rel);
        dirs.push(util::join(&h, &parts));
    }
    dirs.push(util::join(&h, &["Library", "Application Support", "Kiro", "workspace-sessions"]));
    let mut seen = std::collections::HashSet::new();
    dirs.into_iter().filter(|d| seen.insert(d.clone())).filter(|d| util::exists(d)).collect()
}

pub fn acp_dir() -> String {
    util::join(&util::home_str(), &[".kiro", "sessions", "cli"])
}

fn is_acp_path(p: &str) -> bool {
    let d = util::dirname(p);
    util::basename(&d) == "cli" && util::basename(&util::dirname(&d)) == "sessions" && util::basename(&util::dirname(&util::dirname(&d))) == ".kiro"
}

fn sibling(p: &str, ext: &str) -> String {
    let e = util::extname(p);
    util::join(&util::dirname(p), &[&format!("{}{ext}", util::basename_ext(p, &e))])
}

fn rec(v: Option<&Value>) -> Option<&Value> {
    v.filter(|x| x.is_object())
}

fn get_string(r: Option<&Value>, keys: &[&str]) -> Option<String> {
    let r = rec(r)?;
    keys.iter().find_map(|k| r.get(*k).and_then(|v| v.as_str()).filter(|s| !js::trim(s).is_empty()).map(String::from))
}

fn get_record<'a>(r: Option<&'a Value>, keys: &[&str]) -> Option<&'a Value> {
    let r = rec(r)?;
    keys.iter().find_map(|k| r.get(*k).filter(|v| v.is_object()))
}

fn js_number(s: &str) -> f64 {
    let t = js::trim(s);
    if t.is_empty() {
        return 0.0;
    }
    if t.chars().any(|c| !(c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))) {
        return if t == "Infinity" { f64::INFINITY } else { f64::NAN };
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

fn get_number(r: Option<&Value>, keys: &[&str]) -> Option<f64> {
    let r = rec(r)?;
    for k in keys {
        match r.get(*k) {
            Some(Value::Number(n)) if n.as_f64().is_some_and(|f| f.is_finite()) => return n.as_f64(),
            Some(Value::String(s)) => {
                let p = js_number(s);
                if p.is_finite() {
                    return Some(p);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_date_num(n: f64) -> Option<js::Date> {
    let ms = if n > 0.0 && n < 1_000_000_000_000.0 { n * 1000.0 } else { n };
    let d = js::Date::from_ms(ms);
    d.is_valid().then_some(d)
}

fn parse_date_value(v: Option<&Value>) -> Option<js::Date> {
    match v? {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()).and_then(parse_date_num),
        Value::String(s) if !js::trim(s).is_empty() => {
            let t = js::trim(s);
            let n = js_number(t);
            if n.is_finite() {
                return parse_date_num(n);
            }
            let d = js::parse_date(t);
            d.is_valid().then_some(d)
        }
        _ => None,
    }
}

fn get_date(r: Option<&Value>, keys: &[&str]) -> Option<js::Date> {
    let r = rec(r)?;
    keys.iter().find_map(|k| parse_date_value(r.get(*k)))
}

/// Node `Buffer.from(s, 'base64')`: ignores characters outside the alphabet, stops at '='.
fn lenient_base64(s: &str) -> Vec<u8> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => (c - b'A') as u32,
            b'a'..=b'z' => (c - b'a' + 26) as u32,
            b'0'..=b'9' => (c - b'0' + 52) as u32,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        })
    };
    let mut out = vec![];
    let (mut buf, mut n) = (0u32, 0);
    for c in s.bytes() {
        if c == b'=' {
            break;
        }
        let Some(v) = val(c) else { continue };
        buf = (buf << 6) | v;
        n += 1;
        if n == 4 {
            out.extend_from_slice(&[(buf >> 16) as u8, (buf >> 8) as u8, buf as u8]);
            buf = 0;
            n = 0;
        }
    }
    match n {
        2 => out.push((buf >> 4) as u8),
        3 => out.extend_from_slice(&[(buf >> 10) as u8, (buf >> 2) as u8]),
        _ => {}
    }
    out
}

fn decode_workspace_folder(name: &str) -> Option<String> {
    let norm = name.replace('-', "+").replace('_', "/");
    let decoded = String::from_utf8_lossy(&lenient_base64(&norm)).into_owned();
    let t = js::trim(&decoded);
    if t.starts_with('/') || t.starts_with('~') || t.starts_with("file:") || crate::re!(r"^[A-Za-z]:[\\/]").is_match(t) {
        Some(t.to_string())
    } else {
        None
    }
}

fn parse_session_index(data: Option<&Value>) -> Vec<Value> {
    match data {
        Some(Value::Array(a)) => a.iter().filter(|x| x.is_object()).cloned().collect(),
        Some(Value::Object(o)) => {
            for k in ["sessions", "entries", "items"] {
                if let Some(Value::Array(a)) = o.get(k) {
                    return a.iter().filter(|x| x.is_object()).cloned().collect();
                }
            }
            vec![]
        }
        _ => vec![],
    }
}

fn read_index(path: &str) -> Vec<Value> {
    if !util::exists(path) {
        return vec![];
    }
    parse_session_index(util::read_json(path).as_ref())
}

#[derive(Clone)]
struct Ref {
    acp: bool,
    workspace_path: Option<String>,
    session_path: String,
    event_path: Option<String>,
    index_path: Option<String>,
    index_entry: Option<Value>,
}

fn discover_refs() -> Vec<Ref> {
    let mut refs = vec![];
    for base in workspace_dirs() {
        for wdir in util::list_subdirectories(&base) {
            let wpath = decode_workspace_folder(&util::basename(&wdir));
            let index_path = util::join(&wdir, &["sessions.json"]);
            let mut indexed = std::collections::HashSet::new();
            for entry in read_index(&index_path) {
                let Some(sid) = get_string(Some(&entry), &["sessionId", "id", "conversationId"]) else { continue };
                let sp = util::join(&wdir, &[&format!("{sid}.json")]);
                indexed.insert(util::resolve(&sp));
                refs.push(Ref { acp: false, workspace_path: wpath.clone(), session_path: sp, event_path: None, index_path: Some(index_path.clone()), index_entry: Some(entry) });
            }
            for sp in util::find_files(&wdir, false, usize::MAX, &|n, _| n.ends_with(".json") && n != "sessions.json") {
                if indexed.contains(&util::resolve(&sp)) {
                    continue;
                }
                refs.push(Ref { acp: false, workspace_path: wpath.clone(), session_path: sp, event_path: None, index_path: None, index_entry: None });
            }
        }
    }
    let acp = acp_dir();
    if util::exists(&acp) {
        let meta = util::find_files(&acp, false, usize::MAX, &|n, _| n.ends_with(".json"));
        let meta_set: std::collections::HashSet<String> = meta.iter().map(|m| util::resolve(m)).collect();
        for sp in &meta {
            let ep = sibling(sp, ".jsonl");
            refs.push(Ref { acp: true, workspace_path: None, session_path: sp.clone(), event_path: util::exists(&ep).then_some(ep), index_path: None, index_entry: None });
        }
        for ep in util::find_files(&acp, false, usize::MAX, &|n, _| n.ends_with(".jsonl")) {
            if meta_set.contains(&util::resolve(&sibling(&ep, ".json"))) {
                continue;
            }
            refs.push(Ref { acp: true, workspace_path: None, session_path: ep.clone(), event_path: Some(ep), index_path: None, index_entry: None });
        }
    }
    refs
}

fn block_text(b: &Value) -> String {
    let Some(o) = b.as_object() else { return String::new() };
    let ty = o.get("type").and_then(|v| v.as_str());
    let kind = o.get("kind").and_then(|v| v.as_str());
    if (ty.is_some() || kind.is_some()) && ty != Some("text") && kind != Some("text") {
        return String::new();
    }
    if let Some(Value::String(s)) = o.get("text") {
        return s.clone();
    }
    if let Some(Value::String(s)) = o.get("data") {
        return s.clone();
    }
    String::new()
}

fn extract_content(c: Option<&Value>) -> String {
    match c {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a.iter().map(block_text).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n"),
        Some(v @ Value::Object(o)) => {
            let bt = block_text(v);
            if !bt.is_empty() {
                return bt;
            }
            for k in ["content", "text", "data", "message", "delta", "chunk"] {
                let t = extract_content(o.get(k));
                if !t.is_empty() {
                    return t;
                }
            }
            String::new()
        }
        _ => String::new(),
    }
}

fn normalize_role(v: Option<&Value>) -> Option<Role> {
    match v.and_then(|x| x.as_str()) {
        Some("user" | "human") => Some(Role::User),
        Some("assistant" | "ai") => Some(Role::Assistant),
        _ => None,
    }
}

fn nn(v: Option<&Value>) -> Option<&Value> {
    v.filter(|x| !x.is_null())
}

fn normalize_history_entry(entry: &Value) -> Option<Message> {
    if !entry.is_object() {
        return None;
    }
    let message = rec(entry.get("message")).unwrap_or(entry);
    let role = normalize_role(nn(message.get("role")).or_else(|| entry.get("role")))?;
    let content_v = nn(message.get("content")).or_else(|| nn(message.get("text"))).or_else(|| entry.get("content"));
    let content = js::trim(&extract_content(content_v)).to_string();
    if content.is_empty() {
        return None;
    }
    let mut m = Message::new(role, content);
    m.timestamp = get_date(Some(message), &["timestamp", "createdAt", "dateCreated"]).or_else(|| get_date(Some(entry), &["timestamp", "createdAt"]));
    Some(m)
}

fn history_entries(s: Option<&Value>) -> Vec<Value> {
    let Some(s) = rec(s) else { return vec![] };
    if let Some(Value::Array(a)) = s.get("history") {
        return a.clone();
    }
    if let Some(Value::Array(a)) = s.get("messages") {
        return a.clone();
    }
    vec![]
}

fn extract_messages(s: Option<&Value>) -> Vec<Message> {
    history_entries(s).iter().filter_map(normalize_history_entry).collect()
}

fn read_events(p: Option<&str>) -> Vec<Value> {
    match p {
        Some(p) if util::exists(p) => util::read_jsonl(p),
        _ => vec![],
    }
}

fn record_type(r: Option<&Value>) -> Option<String> {
    get_string(r, &UPDATE_KEYS)
}

fn acp_update(r: &Value) -> Option<&Value> {
    let params = get_record(Some(r), &["params"]);
    if let Some(u) = get_record(params, &["update"]) {
        return Some(u);
    }
    if let Some(u) = get_record(Some(r), &["update", "event"]) {
        return Some(u);
    }
    record_type(Some(r)).map(|_| r)
}

fn acp_record_text(r: Option<&Value>) -> String {
    let Some(r) = rec(r) else { return String::new() };
    for k in ["content", "text", "message", "delta", "chunk", "data"] {
        let Some(v) = r.get(k) else { continue };
        let t = extract_content(Some(v));
        if !t.is_empty() || v.is_string() {
            return t;
        }
    }
    String::new()
}

fn acp_ts(r: Option<&Value>, fallback: Option<&Value>) -> Option<js::Date> {
    let keys = ["timestamp", "createdAt", "dateCreated", "time"];
    get_date(r, &keys).or_else(|| get_date(fallback, &keys))
}

enum Envelope<'a> {
    Assistant(&'a Value),
    User(&'a Value),
    ToolResults(&'a Value),
}

fn unwrap_envelope(e: &Value) -> Option<Envelope<'_>> {
    for k in ["AssistantMessage", "UserMessage", "ToolResults", "assistantMessage", "userMessage", "toolResults"] {
        let Some(v) = e.get(k).filter(|v| v.is_object()) else { continue };
        return Some(match k.to_ascii_lowercase().as_str() {
            "assistantmessage" => Envelope::Assistant(v),
            "usermessage" => Envelope::User(v),
            _ => Envelope::ToolResults(v),
        });
    }
    None
}

fn id_key(v: &Value) -> String {
    js_string(v)
}

fn extract_acp_messages(events: &[Value]) -> Vec<Message> {
    let mut msgs: Vec<Message> = vec![];
    let mut pa = String::new();
    let mut pa_ts: Option<js::Date> = None;
    let mut pu = String::new();
    let mut pu_ts: Option<js::Date> = None;
    let mut prompt_ids: std::collections::HashSet<String> = Default::default();
    fn flush(buf: &mut String, ts: &mut Option<js::Date>, role: Role, msgs: &mut Vec<Message>) {
        let content = std::mem::take(buf);
        let t = ts.take();
        if js::trim(&content).is_empty() {
            return;
        }
        let mut m = Message::new(role, js::trim(&content));
        m.timestamp = t;
        msgs.push(m);
    }
    let push = |msgs: &mut Vec<Message>, role: Role, content: String, ts: Option<js::Date>| {
        if !content.is_empty() {
            let mut m = Message::new(role, content);
            m.timestamp = ts;
            msgs.push(m);
        }
    };
    for e in events {
        if !e.is_object() {
            continue;
        }
        if let Some(env) = unwrap_envelope(e) {
            match env {
                Envelope::ToolResults(_) => {}
                Envelope::User(p) | Envelope::Assistant(p) => {
                    let role = if matches!(unwrap_envelope(e), Some(Envelope::User(_))) { Role::User } else { Role::Assistant };
                    flush(&mut pa, &mut pa_ts, Role::Assistant, &mut msgs);
                    flush(&mut pu, &mut pu_ts, Role::User, &mut msgs);
                    push(&mut msgs, role, js::trim(&acp_record_text(Some(p))).to_string(), acp_ts(Some(p), Some(e)));
                }
            }
            continue;
        }
        if get_string(Some(e), &["method"]).as_deref() == Some("session/prompt") {
            flush(&mut pa, &mut pa_ts, Role::Assistant, &mut msgs);
            flush(&mut pu, &mut pu_ts, Role::User, &mut msgs);
            if let Some(id) = nn(e.get("id")) {
                prompt_ids.insert(id_key(id));
            }
            let content = js::trim(&acp_record_text(get_record(Some(e), &["params"]))).to_string();
            push(&mut msgs, Role::User, content, acp_ts(Some(e), get_record(Some(e), &["params"])));
            continue;
        }
        let is_prompt_response = !e.get("method").is_some_and(|m| m.is_string())
            && nn(e.get("id")).is_some_and(|id| prompt_ids.remove(&id_key(id)));
        if is_prompt_response {
            flush(&mut pa, &mut pa_ts, Role::Assistant, &mut msgs);
            continue;
        }
        let Some(update) = acp_update(e) else {
            if let Some(m) = normalize_history_entry(e) {
                if m.role == Role::User {
                    flush(&mut pa, &mut pa_ts, Role::Assistant, &mut msgs);
                    flush(&mut pu, &mut pu_ts, Role::User, &mut msgs);
                }
                msgs.push(m);
            }
            continue;
        };
        let ty = record_type(Some(update)).unwrap_or_default();
        match ty.as_str() {
            "agent_message_chunk" | "AgentMessageChunk" => {
                let chunk = acp_record_text(Some(update));
                if !chunk.is_empty() {
                    flush(&mut pu, &mut pu_ts, Role::User, &mut msgs);
                    pa.push_str(&chunk);
                    if pa_ts.is_none() {
                        pa_ts = acp_ts(Some(update), Some(e));
                    }
                }
            }
            "agent_thought_chunk" | "AgentThoughtChunk" => {}
            "user_message_chunk" | "UserMessageChunk" => {
                let chunk = acp_record_text(Some(update));
                if !chunk.is_empty() {
                    flush(&mut pa, &mut pa_ts, Role::Assistant, &mut msgs);
                    pu.push_str(&chunk);
                    if pu_ts.is_none() {
                        pu_ts = acp_ts(Some(update), Some(e));
                    }
                }
            }
            "agent_message" | "AgentMessage" | "user_message" | "UserMessage" => {
                flush(&mut pa, &mut pa_ts, Role::Assistant, &mut msgs);
                flush(&mut pu, &mut pu_ts, Role::User, &mut msgs);
                let role = if ty.to_ascii_lowercase().starts_with("agent") { Role::Assistant } else { Role::User };
                push(&mut msgs, role, js::trim(&acp_record_text(Some(update))).to_string(), acp_ts(Some(update), Some(e)));
            }
            "turn_end" | "TurnEnd" => {
                flush(&mut pa, &mut pa_ts, Role::Assistant, &mut msgs);
                flush(&mut pu, &mut pu_ts, Role::User, &mut msgs);
            }
            _ => {
                if let Some(m) = normalize_history_entry(update) {
                    if m.role == Role::User {
                        flush(&mut pa, &mut pa_ts, Role::Assistant, &mut msgs);
                        flush(&mut pu, &mut pu_ts, Role::User, &mut msgs);
                    }
                    msgs.push(m);
                }
            }
        }
    }
    flush(&mut pa, &mut pa_ts, Role::Assistant, &mut msgs);
    flush(&mut pu, &mut pu_ts, Role::User, &mut msgs);
    msgs
}

fn acp_cwd(s: Option<&Value>, events: &[Value]) -> String {
    if let Some(c) = get_string(s, &["workspacePath", "workspace", "cwd", "workingDirectory", "directory"]) {
        return c;
    }
    for e in events {
        if !e.is_object() || get_string(Some(e), &["method"]).as_deref() != Some("session/new") {
            continue;
        }
        if let Some(c) = get_string(get_record(Some(e), &["params"]), &["cwd", "workspacePath", "workingDirectory", "directory"]) {
            return c;
        }
    }
    String::new()
}

fn acp_model(s: Option<&Value>, events: &[Value]) -> Option<String> {
    if let Some(m) = get_string(s, &["selectedModel", "model", "modelId"]) {
        return Some(m);
    }
    if let Some(m) = get_string(get_record(s, &["models"]), &["currentModelId", "modelId"]) {
        return Some(m);
    }
    for e in events {
        if !e.is_object() {
            continue;
        }
        if let Some(m) = get_string(get_record(Some(e), &["params"]), &["model", "modelId", "selectedModel"]) {
            return Some(m);
        }
        if let Some(m) = get_string(get_record(get_record(Some(e), &["result"]), &["models"]), &["currentModelId", "modelId"]) {
            return Some(m);
        }
    }
    None
}

fn tool_params(r: Option<&Value>) -> String {
    get_record(r, &["rawInput", "parameters", "params", "arguments", "input"]).map(js::stringify).unwrap_or_default()
}

fn tool_result(r: Option<&Value>) -> String {
    let Some(r) = rec(r) else { return String::new() };
    if let Some(Value::String(s)) = r.get("output") {
        return s.clone();
    }
    if let Some(Value::String(s)) = r.get("rawOutput") {
        return s.clone();
    }
    let src = nn(r.get("output")).or_else(|| nn(r.get("rawOutput"))).or_else(|| r.get("result"));
    let flat = js::trim(&extract_content(src)).to_string();
    if !flat.is_empty() {
        return flat;
    }
    if let Some(Value::Array(items)) = r.get("content") {
        let mut parts = vec![];
        for item in items {
            let Some(o) = item.as_object() else { continue };
            match o.get("type").and_then(|t| t.as_str()) {
                Some("content") => {
                    let inner = extract_content(o.get("content"));
                    if !inner.is_empty() {
                        parts.push(inner);
                    }
                }
                Some("diff") => {
                    let p = o.get("path").and_then(|v| v.as_str()).unwrap_or("");
                    let old = o.get("oldText").and_then(|v| v.as_str()).unwrap_or("");
                    let new = o.get("newText").and_then(|v| v.as_str()).unwrap_or("");
                    let summary = if p.is_empty() { "diff".to_string() } else { format!("diff {p}") };
                    parts.push(js::trim(&format!("{summary} ({} \u{2192} {} chars)", js::len(old), js::len(new))).to_string());
                }
                _ => {
                    let t = extract_content(Some(item));
                    if !t.is_empty() {
                        parts.push(t);
                    }
                }
            }
        }
        if !parts.is_empty() {
            return parts.join("\n");
        }
    }
    String::new()
}

struct Inv {
    name: String,
    params: String,
    result: String,
    status: Option<String>,
    is_error: bool,
}

fn failed(s: Option<&str>) -> bool {
    matches!(s.map(js::to_lower).as_deref(), Some("error" | "failed"))
}

fn call_id(r: Option<&Value>) -> Option<String> {
    get_string(r, &["toolCallId", "callId", "id", "toolUseId", "invocationId"])
}

fn merge_update(inv: &mut Inv, u: &Value) {
    let name = get_string(Some(u), &["name", "toolName", "title"]);
    if let Some(n) = &name {
        if inv.name == "__acp_pending__" {
            inv.name = n.clone();
        } else if *n != inv.name {
            return;
        }
    }
    let p = tool_params(Some(u));
    if inv.params.is_empty() && !p.is_empty() {
        inv.params = p;
    }
    let r = tool_result(Some(u));
    if !r.is_empty() {
        inv.result = r;
    }
    if let Some(s) = get_string(Some(u), &["status", "state"]) {
        inv.is_error = inv.is_error || failed(Some(&s));
        inv.status = Some(s);
    }
}

fn acp_tool_summaries(events: &[Value], cfg: &Config) -> Vec<ToolSummary> {
    let mut invs: Vec<Inv> = vec![];
    let mut by_id: std::collections::HashMap<String, usize> = Default::default();
    let upsert = |u: &Value, invs: &mut Vec<Inv>, by_id: &mut std::collections::HashMap<String, usize>| {
        let id = call_id(Some(u));
        let name = get_string(Some(u), &["name", "toolName", "title"]);
        let status = get_string(Some(u), &["status", "state"]);
        if let Some(i) = id.as_ref().and_then(|id| by_id.get(id)) {
            merge_update(&mut invs[*i], u);
            return;
        }
        if name.is_none() && id.is_none() {
            return;
        }
        invs.push(Inv { name: name.unwrap_or_else(|| "__acp_pending__".into()), params: tool_params(Some(u)), result: tool_result(Some(u)), is_error: failed(status.as_deref()), status });
        if let Some(id) = id {
            by_id.insert(id, invs.len() - 1);
        }
    };
    for e in events {
        if !e.is_object() {
            continue;
        }
        match unwrap_envelope(e) {
            Some(Envelope::ToolResults(p)) => {
                let list: Vec<Value> = if let Some(Value::Array(a)) = p.get("results") {
                    a.clone()
                } else if let Some(Value::Array(a)) = p.get("toolResults") {
                    a.clone()
                } else if let Some(Value::Array(a)) = e.get("toolResults") {
                    a.clone()
                } else {
                    vec![p.clone()]
                };
                for item in &list {
                    if !item.is_object() {
                        continue;
                    }
                    let inner = rec(item.get("toolResult")).unwrap_or(item);
                    let id = call_id(Some(inner)).or_else(|| call_id(Some(item)));
                    let status = get_string(Some(inner), &["status", "state"]).unwrap_or_else(|| "completed".into());
                    if let Some(i) = id.as_ref().and_then(|id| by_id.get(id)).copied() {
                        let r = tool_result(Some(inner));
                        if !r.is_empty() {
                            invs[i].result = r;
                        }
                        invs[i].is_error = invs[i].is_error || failed(Some(&status));
                        invs[i].status = Some(status);
                        continue;
                    }
                    let name = get_string(Some(inner), &["name", "toolName", "title"]).unwrap_or_else(|| "tool".into());
                    invs.push(Inv { name, params: tool_params(Some(inner)), result: tool_result(Some(inner)), is_error: failed(Some(&status)), status: Some(status) });
                    if let Some(id) = id {
                        by_id.insert(id, invs.len() - 1);
                    }
                }
                continue;
            }
            Some(Envelope::Assistant(p)) => {
                let list = p.get("toolUse").and_then(|v| v.as_array()).or_else(|| p.get("tool_use").and_then(|v| v.as_array())).cloned().unwrap_or_default();
                for item in list.iter().filter(|i| i.is_object()) {
                    upsert(item, &mut invs, &mut by_id);
                }
                continue;
            }
            _ => {}
        }
        let Some(u) = acp_update(e) else { continue };
        let ty = record_type(Some(u)).unwrap_or_default();
        if ["tool_call", "ToolCall", "tool_call_chunk"].contains(&ty.as_str()) {
            upsert(u, &mut invs, &mut by_id);
        } else if ["tool_call_update", "ToolCallUpdate"].contains(&ty.as_str()) {
            let id = call_id(Some(u));
            match id.as_ref().and_then(|i| by_id.get(i)).copied() {
                Some(i) => merge_update(&mut invs[i], u),
                None if id.is_some() => upsert(u, &mut invs, &mut by_id),
                None => {}
            }
        }
    }
    let mut c = Collector::new(cfg);
    for inv in invs.into_iter().filter(|i| i.name != "__acp_pending__") {
        let status = inv.status.as_ref().map(|s| format!(" [{s}]")).unwrap_or_default();
        let summary = format!("{}{status}", summarizer::mcp_summary(&inv.name, &inv.params, Some(&inv.result)));
        c.add(
            &inv.name,
            summary,
            AddOpts {
                data: Some(SampleData::Mcp { tool_name: inv.name.clone(), params: Some(inv.params.clone()).filter(|p| !p.is_empty()), result: Some(inv.result.clone()).filter(|r| !r.is_empty()) }),
                is_error: inv.is_error,
                ..Default::default()
            },
        );
    }
    c.summaries()
}

fn session_id(r: &Ref, s: Option<&Value>) -> String {
    get_string(r.index_entry.as_ref(), &["sessionId", "id", "conversationId"])
        .or_else(|| get_string(s, &["sessionId", "id", "conversationId"]))
        .unwrap_or_else(|| util::basename_ext(&r.session_path, &util::extname(&r.session_path)))
}

fn workspace_path(r: &Ref, s: Option<&Value>) -> String {
    let keys = ["workspacePath", "workspace", "cwd", "directory"];
    get_string(s, &keys).or_else(|| get_string(r.index_entry.as_ref(), &keys)).or_else(|| r.workspace_path.clone()).unwrap_or_default()
}

fn model_of(r: &Ref, s: Option<&Value>) -> Option<String> {
    get_string(s, &["selectedModel", "model"]).or_else(|| get_string(r.index_entry.as_ref(), &["selectedModel", "model"]))
}

fn message_count(r: &Ref, s: Option<&Value>, msgs: &[Message]) -> f64 {
    get_number(r.index_entry.as_ref(), &["messageCount", "bubbleCount"]).or_else(|| get_number(s, &["messageCount", "bubbleCount"])).unwrap_or(msgs.len() as f64)
}

fn build_summary(r: &Ref, s: Option<&Value>, msgs: &[Message], cwd: &str, id: &str) -> String {
    let user = msgs.iter().find(|m| m.role == Role::User).map(|m| m.content.clone()).unwrap_or_default();
    let us = util::clean_summary(&user, 50);
    if !us.is_empty() {
        return us;
    }
    let title = get_string(s, &["title", "customTitle", "name"]).or_else(|| get_string(r.index_entry.as_ref(), &["title", "customTitle", "name"]));
    let t = util::clean_summary(&title.unwrap_or_default(), 50);
    if !t.is_empty() {
        return t;
    }
    let ws = if cwd.is_empty() { String::new() } else { util::clean_summary(&util::basename(cwd), 50) };
    if ws.is_empty() { id.to_string() } else { ws }
}

struct StatInfo {
    size: f64,
    birth: js::Date,
    mtime: js::Date,
    original: String,
}

fn stat_ref(r: &Ref) -> Option<StatInfo> {
    if r.acp {
        let mut paths: Vec<String> = vec![];
        for p in [Some(r.session_path.clone()), r.event_path.clone()].into_iter().flatten() {
            if util::exists(&p) {
                let rp = util::resolve(&p);
                if !paths.contains(&rp) {
                    paths.push(rp);
                }
            }
        }
        if paths.is_empty() {
            return None;
        }
        let mds: Vec<std::fs::Metadata> = paths.iter().filter_map(|p| std::fs::metadata(p).ok()).collect();
        if mds.len() != paths.len() {
            return None;
        }
        return Some(StatInfo {
            size: mds.iter().map(|m| m.len() as f64).sum(),
            birth: js::Date::from_ms(mds.iter().map(|m| util::birthtime(m).0).fold(f64::INFINITY, f64::min)),
            mtime: js::Date::from_ms(mds.iter().map(|m| util::mtime(m).0).fold(f64::NEG_INFINITY, f64::max)),
            original: r.session_path.clone(),
        });
    }
    let pick = if util::exists(&r.session_path) {
        Some(r.session_path.clone())
    } else {
        r.index_path.clone().filter(|p| util::exists(p))
    }?;
    let md = std::fs::metadata(&pick).ok()?;
    Some(StatInfo { size: md.len() as f64, birth: util::birthtime(&md), mtime: util::mtime(&md), original: pick })
}

fn parse_ref(r: &Ref, opts: &ParseOptions) -> Option<Session> {
    let (s, msgs, cwd, model, created, updated);
    let stat;
    if r.acp {
        let data = if r.session_path.ends_with(".json") { Some(util::read_json(&r.session_path)?) } else { None };
        let sr = data.filter(|d| d.is_object());
        let events = read_events(r.event_path.as_deref());
        let id = session_id(r, sr.as_ref());
        stat = stat_ref(r)?;
        let em = extract_acp_messages(&events);
        msgs = if !em.is_empty() { em } else { extract_messages(sr.as_ref()) };
        cwd = acp_cwd(sr.as_ref(), &events);
        if let Some(c) = &opts.cwd {
            if !cwd.is_empty() && !util::matches_cwd(&cwd, c) {
                return None;
            }
        }
        let meta = get_record(sr.as_ref(), &["metadata"]);
        let ck = ["dateCreated", "createdAt", "creationDate"];
        let uk = ["dateUpdated", "updatedAt", "lastUpdatedAt", "lastMessageDate"];
        created = get_date(sr.as_ref(), &ck).or_else(|| get_date(meta, &ck)).unwrap_or(stat.birth);
        updated = get_date(sr.as_ref(), &uk).or_else(|| get_date(meta, &uk)).unwrap_or(stat.mtime);
        model = acp_model(sr.as_ref(), &events);
        s = (id, sr);
    } else {
        let exists = util::exists(&r.session_path);
        let data = if exists { util::read_json(&r.session_path) } else { None };
        if exists && data.is_none() && r.index_entry.is_none() {
            return None;
        }
        let sr = data.filter(|d| d.is_object());
        let id = session_id(r, sr.as_ref());
        stat = stat_ref(r)?;
        cwd = workspace_path(r, sr.as_ref());
        if let Some(c) = &opts.cwd {
            if !cwd.is_empty() && !util::matches_cwd(&cwd, c) {
                return None;
            }
        }
        msgs = extract_messages(sr.as_ref());
        created = get_date(r.index_entry.as_ref(), &["dateCreated", "createdAt", "creationDate"])
            .or_else(|| get_date(sr.as_ref(), &["dateCreated", "createdAt", "creationDate"]))
            .unwrap_or(stat.birth);
        let uk = ["dateUpdated", "updatedAt", "lastUpdatedAt", "lastMessageDate"];
        updated = get_date(sr.as_ref(), &uk).or_else(|| get_date(r.index_entry.as_ref(), &uk)).unwrap_or(stat.mtime);
        model = model_of(r, sr.as_ref());
        s = (id, sr);
    }
    let (id, sr) = s;
    let mut out = Session::new("kiro");
    out.order = ORDER;
    out.repo = Some(util::repo_from_cwd(&cwd)).filter(|x| !x.is_empty());
    out.lines = message_count(r, sr.as_ref(), &msgs);
    out.summary = Some(build_summary(r, sr.as_ref(), &msgs, &cwd, &id));
    out.id = id;
    out.cwd = cwd;
    out.bytes = stat.size;
    out.created_at = created;
    out.updated_at = updated;
    out.original_path = stat.original;
    out.model = model;
    Some(out)
}

pub fn parse(opts: &ParseOptions) -> Vec<Session> {
    let refs = discover_refs();
    let parsed: Vec<Option<Session>> = refs.par_iter().map(|r| parse_ref(r, opts)).collect();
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

fn timeline(msgs: &[Message]) -> Vec<Event> {
    let mut t: Vec<Event> = msgs.iter().enumerate().map(|(i, m)| Event::message(m, i)).collect();
    let mut w = Event::new(EventKind::Warning, t.len());
    w.content = Some(FIDELITY_WARNING.into());
    t.push(w);
    t
}

fn notes_for(s: &Session) -> Notes {
    Notes { model: s.model.clone().filter(|m| !m.is_empty()), fidelity_warnings: vec![FIDELITY_WARNING.into()], ..Default::default() }
}

pub fn extract(session: &Session, cfg: &Config) -> Result<Context, String> {
    let (msgs, enriched, tools) = if is_acp_path(&session.original_path) {
        let op = &session.original_path;
        let (meta_path, event_path) = if op.ends_with(".jsonl") {
            let m = sibling(op, ".json");
            (util::exists(&m).then_some(m), Some(op.clone()))
        } else if op.ends_with(".json") {
            let e = sibling(op, ".jsonl");
            (Some(op.clone()), util::exists(&e).then_some(e))
        } else {
            (None, None)
        };
        let sr = meta_path.as_deref().and_then(util::read_json).filter(|v| v.is_object());
        let events = read_events(event_path.as_deref());
        let em = extract_acp_messages(&events);
        let all = if !em.is_empty() { em } else { extract_messages(sr.as_ref()) };
        let msgs = util::trim_messages(&all, cfg.recent_messages);
        let c = acp_cwd(sr.as_ref(), &events);
        let cwd = if c.is_empty() { session.cwd.clone() } else { c };
        let mut e = session.clone();
        e.repo = session.repo.clone().filter(|r| !r.is_empty()).or_else(|| Some(util::repo_from_cwd(&cwd)).filter(|r| !r.is_empty()));
        e.model = acp_model(sr.as_ref(), &events).or(session.model.clone());
        e.cwd = cwd;
        let tools = acp_tool_summaries(&events, cfg);
        (msgs, e, tools)
    } else {
        let sp = if util::basename(&session.original_path) == "sessions.json" {
            util::join(&util::dirname(&session.original_path), &[&format!("{}.json", session.id)])
        } else {
            session.original_path.clone()
        };
        let sr = if util::exists(&sp) { util::read_json(&sp) } else { None }.filter(|v| v.is_object());
        let index_path = if util::basename(&session.original_path) == "sessions.json" {
            session.original_path.clone()
        } else {
            util::join(&util::dirname(&session.original_path), &["sessions.json"])
        };
        let entry = read_index(&index_path).into_iter().find(|e| get_string(Some(e), &["sessionId", "id", "conversationId"]).as_deref() == Some(session.id.as_str()));
        let r = Ref { acp: false, workspace_path: decode_workspace_folder(&util::basename(&util::dirname(&sp))), session_path: sp.clone(), event_path: None, index_path: None, index_entry: entry };
        let wp = workspace_path(&r, sr.as_ref());
        let model = model_of(&r, sr.as_ref());
        let msgs = util::trim_messages(&extract_messages(sr.as_ref()), cfg.recent_messages);
        let mut e = session.clone();
        let cwd = if wp.is_empty() { session.cwd.clone() } else { wp };
        e.repo = session.repo.clone().filter(|r| !r.is_empty()).or_else(|| Some(util::repo_from_cwd(&cwd)).filter(|r| !r.is_empty()));
        e.cwd = cwd;
        e.model = model.or(session.model.clone());
        (msgs, e, vec![])
    };
    let notes = notes_for(&enriched);
    let tl = timeline(&msgs);
    let md = markdown::generate(&enriched, &msgs, &[], &[], &tools, Some(&notes), cfg, &tl)?;
    Ok(Context { session: enriched, recent_messages: msgs, files_modified: vec![], pending_tasks: vec![], tool_summaries: tools, notes: Some(notes), timeline: tl, markdown: md })
}
