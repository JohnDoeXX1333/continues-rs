//! Verbosity presets and YAML config (`src/config/verbosity.ts`).

use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Shell {
    pub max_samples: usize,
    pub stdout_lines: usize,
    pub stderr_lines: usize,
    pub max_chars: usize,
    pub show_command: bool,
    pub show_exit_code: bool,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Read {
    pub max_samples: usize,
    pub max_chars: usize,
    pub show_line_range: bool,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteCfg {
    pub max_samples: usize,
    pub diff_lines: usize,
    pub max_chars: usize,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Grep {
    pub max_samples: usize,
    pub max_chars: usize,
    pub show_pattern: bool,
    pub match_lines: usize,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingTools {
    pub extract_reasoning: bool,
    pub max_reasoning_chars: usize,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mcp {
    pub max_samples_per_namespace: usize,
    pub param_chars: usize,
    pub result_chars: usize,
    pub thinking_tools: ThinkingTools,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub max_samples: usize,
    pub include_subagent_results: bool,
    pub subagent_result_chars: usize,
    pub recurse_subagents: bool,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thinking {
    pub include: bool,
    pub max_chars: usize,
    pub max_highlights: usize,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactSummary {
    pub max_chars: usize,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingTasks {
    pub extract_from_thinking: bool,
    pub extract_from_subagents: bool,
    pub max_tasks: usize,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Handoff {
    pub final_answer_chars: usize,
    pub timeline_window: usize,
    pub include_tool_appendix: bool,
    pub path_policy: String,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeAgent {
    pub filter_progress_events: bool,
    pub parse_subagents: bool,
    pub parse_tool_results_dir: bool,
    pub separate_human_from_tool_results: bool,
    pub chain_compacted_history: bool,
    pub chain_max_depth: usize,
    pub chain_summary_chars: usize,
}
#[derive(Clone, Debug, Deserialize)]
pub struct Agents {
    pub claude: ClaudeAgent,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub preset: String,
    pub recent_messages: usize,
    pub max_message_chars: usize,
    pub shell: Shell,
    pub read: Read,
    pub write: WriteCfg,
    pub edit: WriteCfg,
    pub grep: Grep,
    pub mcp: Mcp,
    pub task: Task,
    pub thinking: Thinking,
    pub compact_summary: CompactSummary,
    pub pending_tasks: PendingTasks,
    pub handoff: Handoff,
    pub agents: Agents,
}

pub const PRESET_NAMES: [&str; 4] = ["minimal", "standard", "verbose", "full"];

/// Preset values as JSON (minimal / standard / verbose / full).
fn preset_value(name: &str) -> Option<Value> {
    let i = PRESET_NAMES.iter().position(|n| *n == name)?;
    let p = |v: [u64; 4]| v[i];
    let b = |v: [bool; 4]| v[i];
    Some(json!({
        "preset": name,
        "recentMessages": p([3, 10, 20, 50]),
        "maxMessageChars": p([200, 500, 2000, 10000]),
        "shell": {"maxSamples": p([3, 8, 15, 999]), "stdoutLines": p([3, 5, 20, 100]), "stderrLines": p([3, 5, 20, 100]),
                  "maxChars": p([500, 2000, 8000, 50000]), "showCommand": true, "showExitCode": true},
        "read": {"maxSamples": p([5, 20, 50, 999]), "maxChars": p([0, 0, 500, 10000]), "showLineRange": b([false, true, true, true])},
        "write": {"maxSamples": p([3, 5, 15, 999]), "diffLines": p([20, 200, 500, 999]), "maxChars": p([1000, 5000, 10000, 50000])},
        "edit": {"maxSamples": p([3, 5, 15, 999]), "diffLines": p([20, 200, 500, 999]), "maxChars": p([1000, 5000, 10000, 50000])},
        "grep": {"maxSamples": p([3, 10, 20, 999]), "maxChars": p([200, 500, 1000, 10000]), "showPattern": true, "matchLines": p([2, 5, 10, 50])},
        "mcp": {"maxSamplesPerNamespace": p([1, 5, 10, 999]), "paramChars": p([50, 100, 500, 10000]), "resultChars": p([50, 100, 1000, 10000]),
                "thinkingTools": {"extractReasoning": b([false, true, true, true]), "maxReasoningChars": p([0, 500, 2000, 10000])}},
        "task": {"maxSamples": p([2, 5, 10, 999]), "includeSubagentResults": b([false, true, true, true]),
                 "subagentResultChars": p([0, 500, 2000, 10000]), "recurseSubagents": b([false, false, true, true])},
        "thinking": {"include": b([false, true, true, true]), "maxChars": p([0, 1000, 5000, 50000]), "maxHighlights": p([0, 5, 10, 50])},
        "compactSummary": {"maxChars": p([200, 500, 1000, 5000])},
        "pendingTasks": {"extractFromThinking": b([false, true, true, true]), "extractFromSubagents": b([false, true, true, true]),
                         "maxTasks": p([5, 10, 20, 100])},
        "handoff": {"finalAnswerChars": p([2000, 4000, 8000, 20000]), "timelineWindow": p([8, 20, 40, 200]),
                    "includeToolAppendix": true, "pathPolicy": "home-relative"},
        "agents": {"claude": {"filterProgressEvents": b([true, true, true, false]), "parseSubagents": b([false, true, true, true]),
                   "parseToolResultsDir": b([false, true, true, true]), "separateHumanFromToolResults": b([false, true, true, true]),
                   "chainCompactedHistory": true, "chainMaxDepth": p([1, 2, 4, 8]), "chainSummaryChars": p([300, 800, 2000, 5000])}}
    }))
}

pub fn preset(name: &str) -> Option<Config> {
    serde_json::from_value(preset_value(name)?).ok()
}

pub fn standard() -> Config {
    preset("standard").unwrap()
}

fn deep_merge(base: &mut Value, over: &Value) {
    match (base, over) {
        (Value::Object(b), Value::Object(o)) => {
            for (k, v) in o {
                match b.get_mut(k) {
                    Some(existing @ Value::Object(_)) if v.is_object() => deep_merge(existing, v),
                    _ => {
                        b.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (b, o) => *b = o.clone(),
    }
}

fn parse_user_config(raw: Value) -> Config {
    if !raw.is_object() {
        crate::log::warn("Config file is not a plain object, using standard preset");
        return standard();
    }
    let preset_name = raw
        .get("preset")
        .and_then(|v| v.as_str())
        .filter(|n| PRESET_NAMES.contains(n))
        .unwrap_or("standard")
        .to_string();
    let mut merged = preset_value(&preset_name).unwrap();
    deep_merge(&mut merged, &raw);
    match serde_json::from_value::<Config>(merged.clone()) {
        Ok(c) if c.handoff.path_policy == "home-relative" || c.handoff.path_policy == "raw" => {
            if PRESET_NAMES.contains(&c.preset.as_str()) { c } else { preset(&preset_name).unwrap() }
        }
        _ => {
            crate::log::warn("Config validation errors, falling back to preset defaults");
            preset(&preset_name).unwrap()
        }
    }
}

fn yaml_to_json(v: serde_norway::Value) -> Value {
    match v {
        serde_norway::Value::Null => Value::Null,
        serde_norway::Value::Bool(b) => Value::Bool(b),
        serde_norway::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::from(i)
            } else if let Some(u) = n.as_u64() {
                Value::from(u)
            } else if n.as_f64().is_some_and(|f| f.fract() == 0.0 && f.abs() <= ((1u64 << 53) - 1) as f64) {
                // zod's z.number().int() accepts whole-valued floats such as 10.0
                Value::from(n.as_f64().unwrap() as i64)
            } else {
                serde_json::Number::from_f64(n.as_f64().unwrap_or(f64::NAN)).map(Value::Number).unwrap_or(Value::Null)
            }
        }
        serde_norway::Value::String(s) => Value::String(s),
        serde_norway::Value::Sequence(s) => Value::Array(s.into_iter().map(yaml_to_json).collect()),
        serde_norway::Value::Mapping(m) => {
            let mut o = serde_json::Map::new();
            for (k, v) in m {
                let key = match k {
                    serde_norway::Value::String(s) => s,
                    other => serde_norway::to_string(&other).unwrap_or_default().trim().to_string(),
                };
                o.insert(key, yaml_to_json(v));
            }
            Value::Object(o)
        }
        serde_norway::Value::Tagged(t) => yaml_to_json(t.value),
    }
}

/// Parse a YAML document into JSON (shared with the copilot parser).
pub fn parse_yaml(text: &str) -> Option<Value> {
    serde_norway::from_str::<serde_norway::Value>(text).ok().map(yaml_to_json)
}

pub fn load(config_path: Option<&str>) -> Config {
    let mut candidates: Vec<PathBuf> = vec![];
    let cwd = std::env::current_dir().unwrap_or_default();
    if let Some(p) = config_path {
        candidates.push(cwd.join(p));
    }
    candidates.push(cwd.join(".continues.yml"));
    candidates.push(crate::util::home().join(".continues").join("config.yml"));
    for c in candidates {
        if !Path::new(&c).exists() {
            continue;
        }
        match std::fs::read_to_string(&c) {
            Ok(text) => match serde_norway::from_str::<serde_norway::Value>(&text) {
                Ok(v) => {
                    crate::log::info(&format!("Loaded config from {}", c.display()));
                    return parse_user_config(yaml_to_json(v));
                }
                Err(e) => crate::log::warn(&format!("Failed to read config at {}: {e}", c.display())),
            },
            Err(e) => crate::log::warn(&format!("Failed to read config at {}: {e}", c.display())),
        }
    }
    standard()
}

/// `resolveHandoffConfig`: config file, then `--preset` override, then `--no-chain`.
pub fn resolve(preset_name: Option<&str>, config_path: Option<&str>, chain: Option<bool>) -> Config {
    let mut c = load(config_path);
    if let Some(name) = preset_name {
        if let Some(p) = preset(name) {
            c = p;
        }
    }
    if chain == Some(false) {
        c.agents.claude.chain_compacted_history = false;
    }
    c
}
