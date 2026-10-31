//! `continues hybrid --packet <path>` (src/commands/hybrid.ts): one `codex exec` lead turn, a sanitized
//! sidekick packet, then one Devin SWE-2 turn.

use crate::js;
use serde_json::Value;
use std::io::{Read, Write};

pub struct LaunchError {
    pub stage: &'static str,
    pub message: String,
    pub exit_code: Option<i32>,
}

fn packet_err(msg: impl Into<String>) -> LaunchError {
    LaunchError { stage: "packet", message: msg.into(), exit_code: None }
}

fn credential_key(k: &str) -> bool {
    matches!(k, "OPENAI_API_KEY" | "ANTHROPIC_API_KEY" | "WINDSURF_API_KEY" | "DEVIN_API_KEY" | "CODEX_ACCESS_TOKEN")
        || crate::re!(r"(?i)(API_?KEY|API_?SECRET|API_?TOKEN|ACCESS_?KEY|ACCESS_?TOKEN|AUTH_?TOKEN|BEARER_?TOKEN|REFRESH_?TOKEN|SESSION_?TOKEN|SECRET_?KEY|CLIENT_?SECRET|CREDENTIALS?)$").is_match(k)
}

/// `sanitizedChildEnv`
pub fn sanitized_env() -> Vec<(String, String)> {
    std::env::vars().filter(|(k, _)| !credential_key(k)).collect()
}

/// `sanitizeLeadOutput`
pub fn sanitize_lead_output(text: &str) -> String {
    let out = crate::re!(r"Bearer[\s\x{FEFF}]+[A-Za-z0-9._~+/=-]{6,}").replace_all(text, "Bearer [REDACTED]");
    let out = crate::re!(
        r#"(?i)(access_token|refresh_token|id_token|api_key|apiKey|client_secret|secret)(["']?[\s\x{FEFF}]*[:=][\s\x{FEFF}]*["'])([^"'\s\x{FEFF}]{8,})(["'])"#
    )
    .replace_all(&out, "$1$2[REDACTED]$4")
    .into_owned();
    let mut out = out;
    for (k, v) in std::env::vars() {
        if js::len(&v) < 8 || !credential_key(&k) {
            continue;
        }
        out = out.split(v.as_str()).collect::<Vec<_>>().join("[REDACTED]");
    }
    out
}

fn non_empty(v: Option<&Value>) -> bool {
    v.and_then(|x| x.as_str()).is_some_and(|s| !js::trim(s).is_empty())
}

fn non_empty_array(v: Option<&Value>) -> bool {
    v.and_then(|x| x.as_array()).is_some_and(|a| !a.is_empty() && a.iter().all(|e| non_empty(Some(e))))
}

struct Packet {
    repository: String,
    objective: String,
    lead_prompt: String,
    task: String,
    allowed: Vec<String>,
    verification: Vec<String>,
}

fn read_packet(path: &str) -> Result<Packet, LaunchError> {
    let raw = std::fs::read(path).map_err(|e| packet_err(format!("Cannot read packet at {path}: {}", node_fs_error(&e, "open", path))))?;
    let text = String::from_utf8_lossy(&raw);
    let v: Value = serde_json::from_str(&text).map_err(|e| packet_err(format!("Packet at {path} is not valid JSON: {e}")))?;
    let Some(p) = v.as_object() else { return Err(packet_err("Packet must be a JSON object")) };
    if p.get("version").and_then(|x| x.as_f64()) != Some(1.0) {
        return Err(packet_err("Packet \"version\" must be 1"));
    }
    if !non_empty(p.get("repository")) {
        return Err(packet_err("Packet \"repository\" must be a non-empty string"));
    }
    let repo = p["repository"].as_str().unwrap().to_string();
    if !repo.starts_with('/') {
        return Err(packet_err("Packet \"repository\" must be an absolute path"));
    }
    if !non_empty(p.get("objective")) {
        return Err(packet_err("Packet \"objective\" must be a non-empty string"));
    }
    if !non_empty(p.get("leadPrompt")) {
        return Err(packet_err("Packet \"leadPrompt\" must be a non-empty string"));
    }
    let Some(sk) = p.get("sidekick").and_then(|x| x.as_object()) else {
        return Err(packet_err("Packet \"sidekick\" must be an object"));
    };
    if !non_empty(sk.get("task")) {
        return Err(packet_err("Packet \"sidekick.task\" must be a non-empty string"));
    }
    if !non_empty_array(sk.get("allowedPaths")) {
        return Err(packet_err("Packet \"sidekick.allowedPaths\" must be a non-empty string array"));
    }
    if !non_empty_array(sk.get("verification")) {
        return Err(packet_err("Packet \"sidekick.verification\" must be a non-empty string array"));
    }
    let strs = |k: &str| sk[k].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect::<Vec<_>>();
    Ok(Packet {
        repository: repo,
        objective: p["objective"].as_str().unwrap().to_string(),
        lead_prompt: p["leadPrompt"].as_str().unwrap().to_string(),
        task: sk["task"].as_str().unwrap().to_string(),
        allowed: strs("allowedPaths"),
        verification: strs("verification"),
    })
}

/// Node's fs error text, e.g. `ENOENT: no such file or directory, open 'x'`.
fn node_fs_error(e: &std::io::Error, syscall: &str, path: &str) -> String {
    let (code, desc) = match e.raw_os_error() {
        Some(libc::ENOENT) => ("ENOENT", "no such file or directory"),
        Some(libc::EACCES) => ("EACCES", "permission denied"),
        Some(libc::EISDIR) => ("EISDIR", "illegal operation on a directory"),
        _ => return e.to_string(),
    };
    format!("{code}: {desc}, {syscall} '{path}'")
}

fn render_sidekick_packet(p: &Packet, sanitized: &str) -> String {
    let mut lines = vec![
        "# Sidekick Task Packet".to_string(),
        "source: codex-chatgpt-subscription".into(),
        String::new(),
        "## Objective".into(),
        p.objective.clone(),
        String::new(),
        "## Task".into(),
        p.task.clone(),
        String::new(),
        "## Allowed paths".into(),
    ];
    lines.extend(p.allowed.iter().map(|a| format!("- {a}")));
    lines.push(String::new());
    lines.push("## Verification".into());
    lines.extend(p.verification.iter().map(|c| format!("- `{c}`")));
    lines.push(String::new());
    lines.push("## Lead output (sanitized)".into());
    lines.push(if js::trim(sanitized).is_empty() { "_Lead produced no output._".into() } else { sanitized.to_string() });
    lines.push(String::new());
    lines.join("\n")
}

fn invoke(
    cmd: &str,
    args: &[&str],
    cwd: &str,
    env: &[(String, String)],
    stdin: Option<&str>,
    stage: &'static str,
) -> Result<String, LaunchError> {
    let unavailable = || LaunchError { stage, message: format!("{cmd} is not installed or not on PATH"), exit_code: None };
    let mut child = match std::process::Command::new(cmd)
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(env.iter().cloned())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(unavailable()),
        Err(e) => return Err(LaunchError { stage, message: e.to_string(), exit_code: None }),
    };
    if let Some(mut si) = child.stdin.take() {
        if let Some(s) = stdin {
            let _ = si.write_all(s.as_bytes());
        }
    }
    let mut so = child.stdout.take().unwrap();
    let mut se = child.stderr.take().unwrap();
    let t_err = std::thread::spawn(move || {
        let mut b = vec![];
        let _ = se.read_to_end(&mut b);
        b
    });
    let mut out_b = vec![];
    let _ = so.read_to_end(&mut out_b);
    let err_b = t_err.join().unwrap_or_default();
    let status = child.wait().map_err(|e| LaunchError { stage, message: e.to_string(), exit_code: None })?;
    let code = status.code().unwrap_or(1);
    let stdout = String::from_utf8_lossy(&out_b).into_owned();
    let stderr = String::from_utf8_lossy(&err_b).into_owned();
    if code == 127 {
        return Err(unavailable());
    }
    if code != 0 {
        let detail = if !js::trim(&stderr).is_empty() { js::trim(&stderr).to_string() } else { js::trim(&stdout).to_string() };
        let suffix = if detail.is_empty() { String::new() } else { format!(": {}", js::slice(&detail, 0, Some(400))) };
        return Err(LaunchError { stage, message: format!("{cmd} exited {code}{suffix}"), exit_code: Some(code) });
    }
    Ok(stdout)
}

fn run(packet_path: &str) -> Result<String, LaunchError> {
    let p = read_packet(packet_path)?;
    let env = sanitized_env();
    let lead = invoke("codex", &["exec"], &p.repository, &env, Some(&p.lead_prompt), "lead")?;
    let side_path = format!("{packet_path}.sidekick.md");
    std::fs::write(&side_path, render_sidekick_packet(&p, &sanitize_lead_output(&lead)))
        .map_err(|e| LaunchError { stage: "sidekick", message: e.to_string(), exit_code: None })?;
    invoke(
        "devin",
        &["--model", "swe-2-max", "--permission-mode", "accept-edits", "--prompt-file", &side_path, "-p"],
        &p.repository,
        &env,
        None,
        "sidekick",
    )?;
    Ok(side_path)
}

pub fn command(packet_path: &str) -> i32 {
    match run(packet_path) {
        Ok(p) => {
            println!("Hybrid launcher complete: {p}");
            0
        }
        Err(e) => {
            eprintln!("Hybrid launcher failed at {}: {}", e.stage, e.message);
            e.exit_code.unwrap_or(1)
        }
    }
}
