//! Data model mirroring `src/types/index.ts` and `src/types/tool-names.ts`.

use crate::js::{self, Date};
use serde_json::{Map, Value};

pub const TOOL_NAMES: [&str; 24] = [
    "claude", "codex", "copilot", "gemini", "opencode", "droid", "cursor", "amp", "kiro", "crush", "cline",
    "roo-code", "kilo-code", "antigravity", "kimi", "qwen-code", "pi", "omp", "devin", "cmd", "grok", "dst", "agy",
    "vibe",
];

pub fn is_source(s: &str) -> bool {
    TOOL_NAMES.contains(&s)
}

/// Unified session metadata. `extra_order` keeps the parser's key order for JSON output.
#[derive(Clone, Debug)]
pub struct Session {
    pub id: String,
    pub source: String,
    pub cwd: String,
    pub repo: Option<String>,
    pub branch: Option<String>,
    pub git_sha: Option<String>,
    pub summary: Option<String>,
    pub lines: f64,
    pub bytes: f64,
    pub created_at: Date,
    pub updated_at: Date,
    pub original_path: String,
    pub model: Option<String>,
    /// Field names in the order the TS parser's object literal produces them.
    pub order: &'static [&'static str],
}

/// Default key order (the `UnifiedSession` interface order).
pub const DEFAULT_ORDER: &[&str] = &[
    "id", "source", "cwd", "repo", "branch", "gitSha", "summary", "lines", "bytes", "createdAt", "updatedAt",
    "originalPath", "model",
];

impl Session {
    pub fn new(source: &str) -> Session {
        Session {
            id: String::new(),
            source: source.to_string(),
            cwd: String::new(),
            repo: None,
            branch: None,
            git_sha: None,
            summary: None,
            lines: 0.0,
            bytes: 0.0,
            created_at: Date::invalid(),
            updated_at: Date::invalid(),
            original_path: String::new(),
            model: None,
            order: DEFAULT_ORDER,
        }
    }

    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        for key in self.order {
            let v = match *key {
                "id" => Some(Value::String(self.id.clone())),
                "source" => Some(Value::String(self.source.clone())),
                "cwd" => Some(Value::String(self.cwd.clone())),
                "repo" => self.repo.clone().map(Value::String),
                "branch" => self.branch.clone().map(Value::String),
                "gitSha" => self.git_sha.clone().map(Value::String),
                "summary" => self.summary.clone().map(Value::String),
                "lines" => Some(num(self.lines)),
                "bytes" => Some(num(self.bytes)),
                "createdAt" => Some(self.created_at.to_json()),
                "updatedAt" => Some(self.updated_at.to_json()),
                "originalPath" => Some(Value::String(self.original_path.clone())),
                "model" => self.model.clone().map(Value::String),
                _ => None,
            };
            if let Some(v) = v {
                m.insert((*key).to_string(), v);
            }
        }
        Value::Object(m)
    }
}

pub fn num(f: f64) -> Value {
    if f.is_finite() && f.fract() == 0.0 && f.abs() <= ((1u64 << 53) - 1) as f64 {
        Value::from(f as i64)
    } else {
        serde_json::Number::from_f64(f).map(Value::Number).unwrap_or(Value::Null)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    System,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::System => "system",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ToolCall {
    pub name: String,
    pub id: Option<String>,
    pub arguments: Option<Value>,
    pub result: Option<String>,
    pub success: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct Message {
    pub role: Role,
    pub content: String,
    /// `None` = undefined; `Some(invalid)` = an Invalid Date object (truthy in JS).
    pub timestamp: Option<Date>,
    pub tool_calls: Vec<ToolCall>,
    pub source_id: Option<String>,
    pub source_parent_id: Option<String>,
}

impl Message {
    pub fn new(role: Role, content: impl Into<String>) -> Message {
        Message { role, content: content.into(), timestamp: None, tool_calls: vec![], source_id: None, source_parent_id: None }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    Message,
    ToolCall,
    ToolResult,
    Lifecycle,
    Reasoning,
    Metadata,
    Warning,
}

#[derive(Clone, Debug)]
pub struct Event {
    pub kind: EventKind,
    pub sequence: f64,
    pub timestamp: Option<Date>,
    pub role: Option<Role>,
    pub content: Option<String>,
    pub tool_name: Option<String>,
    pub status: Option<String>,
    pub arguments: Option<Value>,
    pub result: Option<String>,
    pub metadata: Option<Value>,
}

impl Event {
    pub fn new(kind: EventKind, sequence: usize) -> Event {
        Event {
            kind,
            sequence: sequence as f64,
            timestamp: None,
            role: None,
            content: None,
            tool_name: None,
            status: None,
            arguments: None,
            result: None,
            metadata: None,
        }
    }
    pub fn message(m: &Message, sequence: usize) -> Event {
        let mut e = Event::new(EventKind::Message, sequence);
        e.role = Some(m.role);
        e.content = Some(m.content.clone());
        e.timestamp = m.timestamp;
        e
    }
}

/// Structured tool sample data (`StructuredToolSample`). Numbers are JS numbers.
#[derive(Clone, Debug)]
pub enum SampleData {
    Shell { command: String, exit_code: Option<f64>, stdout_tail: Option<String>, errored: bool, error_message: Option<String> },
    Read { file_path: String, line_start: Option<f64>, line_end: Option<f64> },
    Write { file_path: String, is_new_file: Option<bool>, diff: Option<String>, diff_stats: Option<(f64, f64)>, error_message: Option<String> },
    Edit { file_path: String, diff: Option<String>, diff_stats: Option<(f64, f64)>, error_message: Option<String> },
    Grep { pattern: String, target_path: Option<String>, match_count: Option<f64> },
    Glob { pattern: String, result_count: Option<f64> },
    Search { query: String, result_count: Option<f64>, result_preview: Option<String> },
    Fetch { url: String, result_preview: Option<String> },
    Task { description: String, agent_type: Option<String>, result_summary: Option<String> },
    Ask { question: String },
    Mcp { tool_name: String, params: Option<String>, result: Option<String> },
    Reasoning { tool_name: String },
}

impl SampleData {
    pub fn category(&self) -> &'static str {
        match self {
            SampleData::Shell { .. } => "shell",
            SampleData::Read { .. } => "read",
            SampleData::Write { .. } => "write",
            SampleData::Edit { .. } => "edit",
            SampleData::Grep { .. } => "grep",
            SampleData::Glob { .. } => "glob",
            SampleData::Search { .. } => "search",
            SampleData::Fetch { .. } => "fetch",
            SampleData::Task { .. } => "task",
            SampleData::Ask { .. } => "ask",
            SampleData::Mcp { .. } => "mcp",
            SampleData::Reasoning { .. } => "reasoning",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ToolSample {
    pub summary: String,
    pub data: Option<SampleData>,
}

#[derive(Clone, Debug)]
pub struct ToolSummary {
    pub name: String,
    pub count: usize,
    pub error_count: usize,
    pub samples: Vec<ToolSample>,
}

#[derive(Clone, Debug)]
pub struct SubagentResult {
    pub task_id: String,
    pub description: String,
    pub status: String,
    pub result: Option<String>,
    pub tool_call_count: usize,
}

#[derive(Clone, Debug)]
pub struct ReasoningStep {
    /// Interpolated JS values (`${step.stepNumber}`), already stringified.
    pub step_number: String,
    pub total_steps: String,
    pub purpose: String,
    pub thought: String,
    pub next_action: String,
}

#[derive(Clone, Debug)]
pub struct RawAccess {
    pub kind: &'static str,
    pub path: String,
    pub redacted: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Notes {
    pub model: Option<String>,
    pub reasoning: Vec<String>,
    pub token_usage: Option<(f64, f64)>,
    /// (creation, read)
    pub cache_tokens: Option<(f64, f64)>,
    pub thinking_tokens: Option<f64>,
    pub active_time_ms: Option<f64>,
    pub compact_summary: Option<String>,
    pub subagent_results: Vec<SubagentResult>,
    pub reasoning_steps: Vec<ReasoningStep>,
    pub raw_access: Option<RawAccess>,
    pub fidelity_warnings: Vec<String>,
    /// `externalToolResults.length` (claude tool-results dir; only `inspect` reads it).
    pub external_tool_results: usize,
}

#[derive(Clone, Debug)]
pub struct Context {
    pub session: Session,
    pub recent_messages: Vec<Message>,
    pub files_modified: Vec<String>,
    pub pending_tasks: Vec<String>,
    pub tool_summaries: Vec<ToolSummary>,
    pub notes: Option<Notes>,
    pub timeline: Vec<Event>,
    pub markdown: String,
}

/// Parse options (`SessionParseOptions`).
#[derive(Clone, Debug, Default)]
pub struct ParseOptions {
    pub cwd: Option<String>,
    pub limit: Option<usize>,
    pub lightweight: bool,
}

// ── Canonical tool name sets (tool-names.ts) ────────────────────────────────

pub const SHELL_TOOLS: &[&str] =
    &["Bash", "bash", "terminal", "run_terminal_command", "run_shell_command", "Shell", "exec_command", "shell_command", "Execute"];
pub const READ_TOOLS: &[&str] = &["Read", "ReadFile", "read_file"];
pub const WRITE_TOOLS: &[&str] = &["Write", "write", "WriteFile", "write_file", "Create", "create", "create_file"];
pub const EDIT_TOOLS: &[&str] = &[
    "Edit", "EditFile", "edit_file", "edit", "apply_diff", "apply_patch", "ApplyPatch", "replace", "search_replace",
    "mcp__morph__edit_file", "morph___edit_file",
];
pub const GREP_TOOLS: &[&str] = &["Grep", "grep", "grep_search", "codebase_search", "search_file_content", "SearchFiles"];
pub const GLOB_TOOLS: &[&str] =
    &["Glob", "glob", "list_directory", "list_dir", "ListFiles", "file_search", "LS", "FindFiles", "ReadFolder"];
pub const SEARCH_TOOLS: &[&str] = &["WebSearch", "web_search", "web_search_call"];
pub const FETCH_TOOLS: &[&str] = &["WebFetch", "web_fetch"];
pub const TASK_TOOLS: &[&str] = &["Task", "task", "Agent", "spawn_subagent"];
pub const TASK_OUTPUT_TOOLS: &[&str] = &["TaskOutput"];
pub const ASK_TOOLS: &[&str] = &["AskUserQuestion", "request_user_input"];
pub const SKIP_TOOLS: &[&str] = &[
    "TaskStop", "TodoWrite", "todo_write", "SaveMemory", "save_memory", "Skill", "skill", "Lsp", "lsp", "update_plan",
    "view_image",
];

pub fn classify_tool_name(name: &str) -> Option<&'static str> {
    if SKIP_TOOLS.contains(&name) {
        return None;
    }
    Some(if SHELL_TOOLS.contains(&name) {
        "shell"
    } else if READ_TOOLS.contains(&name) {
        "read"
    } else if WRITE_TOOLS.contains(&name) {
        "write"
    } else if EDIT_TOOLS.contains(&name) {
        "edit"
    } else if GREP_TOOLS.contains(&name) {
        "grep"
    } else if GLOB_TOOLS.contains(&name) {
        "glob"
    } else if SEARCH_TOOLS.contains(&name) {
        "search"
    } else if FETCH_TOOLS.contains(&name) {
        "fetch"
    } else if TASK_TOOLS.contains(&name) || TASK_OUTPUT_TOOLS.contains(&name) {
        "task"
    } else if ASK_TOOLS.contains(&name) {
        "ask"
    } else {
        "mcp"
    })
}

/// JS `String(v)` for JSON values used in template strings.
pub fn js_string(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => js::num(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .map(|x| match x {
                Value::Null => String::new(),
                other => js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// `(obj.a as string) || (obj.b as string) || ''`: first truthy value, as JS would interpolate it.
pub fn first_truthy(obj: Option<&Value>, keys: &[&str]) -> String {
    for k in keys {
        let v = obj.and_then(|o| o.get(*k));
        if js::truthy(v) {
            return js_string(v.unwrap());
        }
    }
    String::new()
}

/// First key whose value is a non-empty string.
pub fn first_str(obj: Option<&Value>, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = obj.and_then(|o| o.get(*k)).and_then(|v| v.as_str()) {
            if !s.is_empty() {
                return Some(s.to_string());
            }
        }
    }
    None
}
