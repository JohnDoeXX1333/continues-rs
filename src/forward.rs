//! Forwarded-flag parsing and the per-tool handoff mappers (src/utils/forward-flags.ts and the
//! `map*Flags` functions in src/parsers/registry.ts).

use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Model,
    Yolo,
    Force,
    AllowAll,
    FullAuto,
    DangerouslyBypass,
    DangerouslySkipPermissions,
    Sandbox,
    AskForApproval,
    PermissionMode,
    ApprovalMode,
    Plan,
    Mode,
    AddDir,
    IncludeDirectories,
    AllowedTools,
    DisallowedTools,
    AllowTool,
    DenyTool,
    Agent,
    Debug,
    LogLevel,
    McpConfig,
    AllowedMcpServerNames,
    AdditionalMcpConfig,
    ApproveMcps,
    Cd,
    Workspace,
    Config,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ValueMode {
    None,
    Required,
    Optional,
}

use Key::*;

const SPECS: &[(Key, &[&str], ValueMode)] = &[
    (DangerouslyBypass, &["--dangerously-bypass-approvals-and-sandbox"], ValueMode::None),
    (DangerouslySkipPermissions, &["--dangerously-skip-permissions"], ValueMode::None),
    (FullAuto, &["--full-auto"], ValueMode::None),
    (AskForApproval, &["--ask-for-approval", "-a"], ValueMode::Required),
    (ApprovalMode, &["--approval-mode"], ValueMode::Required),
    (PermissionMode, &["--permission-mode"], ValueMode::Required),
    (AllowedMcpServerNames, &["--allowed-mcp-server-names"], ValueMode::Required),
    (AdditionalMcpConfig, &["--additional-mcp-config"], ValueMode::Required),
    (IncludeDirectories, &["--include-directories"], ValueMode::Required),
    (DisallowedTools, &["--disallowed-tools", "--disallowedTools"], ValueMode::Required),
    (AllowedTools, &["--allowed-tools", "--allowedTools"], ValueMode::Required),
    (AllowTool, &["--allow-tool"], ValueMode::Required),
    (DenyTool, &["--deny-tool"], ValueMode::Required),
    (ApproveMcps, &["--approve-mcps"], ValueMode::None),
    (AddDir, &["--add-dir"], ValueMode::Required),
    (Agent, &["--agent"], ValueMode::Required),
    (LogLevel, &["--log-level"], ValueMode::Required),
    (McpConfig, &["--mcp-config"], ValueMode::Required),
    (Workspace, &["--workspace"], ValueMode::Required),
    (Sandbox, &["--sandbox", "-s"], ValueMode::Optional),
    (Model, &["--model", "-m"], ValueMode::Required),
    (Yolo, &["--yolo", "-y"], ValueMode::None),
    (AllowAll, &["--allow-all"], ValueMode::None),
    (Force, &["--force", "-f"], ValueMode::None),
    (Debug, &["--debug", "-d"], ValueMode::Optional),
    (Plan, &["--plan"], ValueMode::None),
    (Mode, &["--mode"], ValueMode::Required),
    (Cd, &["--cd", "-C"], ValueMode::Required),
    (Config, &["--config", "-c"], ValueMode::Required),
];

/// `true` or a string value.
#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    True,
    Str(String),
}

impl Val {
    fn as_str(&self) -> Option<&str> {
        match self {
            Val::Str(s) => Some(s),
            Val::True => None,
        }
    }
    /// `String(value)`
    fn js_string(&self) -> String {
        match self {
            Val::Str(s) => s.clone(),
            Val::True => "true".into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Occurrence {
    pub key: Key,
    pub indices: Vec<usize>,
    pub value: Val,
}

pub fn parse(tokens: &[String]) -> Vec<Occurrence> {
    let mut occ = vec![];
    let mut i = 0;
    while i < tokens.len() {
        let tok = &tokens[i];
        'specs: for (key, names, mode) in SPECS {
            for name in *names {
                let exact = tok == name;
                let inline = tok.strip_prefix(&format!("{name}=")).map(String::from);
                if !exact && inline.is_none() {
                    continue;
                }
                if *mode == ValueMode::None {
                    occ.push(Occurrence { key: *key, indices: vec![i], value: Val::True });
                } else if let Some(v) = inline {
                    occ.push(Occurrence { key: *key, indices: vec![i], value: Val::Str(v) });
                } else if let Some(next) = tokens.get(i + 1).filter(|n| !n.starts_with('-')) {
                    occ.push(Occurrence { key: *key, indices: vec![i, i + 1], value: Val::Str(next.clone()) });
                    i += 1;
                } else if *mode == ValueMode::Optional {
                    occ.push(Occurrence { key: *key, indices: vec![i], value: Val::True });
                }
                break 'specs;
            }
        }
        i += 1;
    }
    occ
}

fn split_csv(values: Vec<String>) -> Vec<String> {
    values
        .iter()
        .flat_map(|v| v.split(',').map(|x| crate::js::trim(x).to_string()).collect::<Vec<_>>())
        .filter(|v| !v.is_empty())
        .collect()
}

fn bool_like(v: &Val) -> Option<bool> {
    match v {
        Val::True => Some(true),
        Val::Str(s) => {
            let n = crate::js::to_lower(crate::js::trim(s));
            if ["1", "true", "yes", "on", "enabled"].contains(&n.as_str()) {
                Some(true)
            } else if ["0", "false", "no", "off", "disabled"].contains(&n.as_str()) {
                Some(false)
            } else {
                None
            }
        }
    }
}

pub struct Ctx {
    tokens: Vec<String>,
    occ: Vec<Occurrence>,
    consumed: HashSet<usize>,
    pub warnings: Vec<String>,
}

impl Ctx {
    pub fn all(&self, keys: &[Key]) -> Vec<Occurrence> {
        let mut v: Vec<Occurrence> = self
            .occ
            .iter()
            .filter(|o| keys.contains(&o.key) && o.indices.iter().all(|i| !self.consumed.contains(i)))
            .cloned()
            .collect();
        v.sort_by_key(|o| o.indices[0]);
        v
    }
    pub fn has(&self, keys: &[Key]) -> bool {
        !self.all(keys).is_empty()
    }
    pub fn latest(&self, keys: &[Key]) -> Option<Occurrence> {
        self.all(keys).pop()
    }
    pub fn latest_string(&self, keys: &[Key]) -> Option<String> {
        self.all(keys).into_iter().rev().find_map(|o| o.value.as_str().map(String::from))
    }
    pub fn consume(&mut self, occ: &[Occurrence]) {
        for o in occ {
            self.consumed.extend(o.indices.iter().copied());
        }
    }
    pub fn consume_keys(&mut self, keys: &[Key]) {
        let a = self.all(keys);
        self.consume(&a);
    }
    pub fn consume_all_strings(&mut self, keys: &[Key]) -> Vec<String> {
        let a: Vec<Occurrence> = self.all(keys).into_iter().filter(|o| o.value.as_str().is_some()).collect();
        self.consume(&a);
        a.into_iter().filter_map(|o| o.value.as_str().map(String::from)).collect()
    }
    pub fn consume_all_csv(&mut self, keys: &[Key]) -> Vec<String> {
        split_csv(self.consume_all_strings(keys))
    }
    pub fn consume_any_boolean(&mut self, keys: &[Key]) -> bool {
        let a: Vec<Occurrence> = self.all(keys).into_iter().filter(|o| bool_like(&o.value) == Some(true)).collect();
        self.consume(&a);
        !a.is_empty()
    }
    fn passthrough(&self) -> Vec<String> {
        self.tokens.iter().enumerate().filter(|(i, _)| !self.consumed.contains(i)).map(|(_, t)| t.clone()).collect()
    }
}

pub struct Resolution {
    pub mapped: Vec<String>,
    pub passthrough: Vec<String>,
    pub extra: Vec<String>,
    pub warnings: Vec<String>,
}

type Mapper = fn(&mut Ctx) -> (Vec<String>, Vec<String>);

pub fn mapper_for(tool: &str) -> Option<Mapper> {
    Some(match tool {
        "claude" => map_claude,
        "codex" => map_codex,
        "copilot" => map_copilot,
        "gemini" | "qwen-code" => map_gemini,
        "opencode" => map_opencode,
        "droid" => map_droid,
        "cursor" => map_cursor,
        "amp" => map_amp,
        "kiro" => map_kiro,
        "crush" => map_crush,
        "kimi" => map_kimi,
        "grok" => map_grok,
        "agy" => map_agy,
        "vibe" => map_vibe,
        _ => return None,
    })
}

/// `resolveTargetForwarding(target, adapter.mapHandoffFlags, { rawArgs, tailArgs })`
pub fn resolve(target: &str, raw: &[String], tail: &[String]) -> Resolution {
    let tokens: Vec<String> = raw.iter().chain(tail.iter()).cloned().collect();
    let occ = parse(&tokens);
    let Some(mapper) = mapper_for(target).filter(|_| !tokens.is_empty()) else {
        return Resolution { mapped: vec![], passthrough: tokens.clone(), extra: tokens, warnings: vec![] };
    };
    let mut ctx = Ctx { tokens, occ, consumed: HashSet::new(), warnings: vec![] };
    let (mapped, warnings) = mapper(&mut ctx);
    let passthrough = ctx.passthrough();
    let mut extra = mapped.clone();
    extra.extend(passthrough.iter().cloned());
    let mut all_w = ctx.warnings.clone();
    all_w.extend(warnings);
    Resolution { mapped, passthrough, extra, warnings: all_w }
}

/// `formatForwardArgs`
pub fn format_args(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if crate::re!(r"^[A-Za-z0-9_./:=-]+$").is_match(a) { a.clone() } else { crate::js::quote(a) }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn auto(c: &Ctx) -> Vec<Occurrence> {
    c.all(&[Yolo, Force, AllowAll, DangerouslyBypass, DangerouslySkipPermissions])
}

fn plan_occ(c: &Ctx) -> Vec<Occurrence> {
    let is_plan = |o: &Occurrence| crate::js::to_lower(&o.value.js_string()) == "plan";
    let mut v = c.all(&[Plan]);
    v.extend(c.all(&[Mode]).into_iter().filter(is_plan));
    v.extend(c.all(&[ApprovalMode]).into_iter().filter(is_plan));
    v.extend(c.all(&[PermissionMode]).into_iter().filter(is_plan));
    v
}

fn cat(parts: &[&[Occurrence]]) -> Vec<Occurrence> {
    parts.iter().flat_map(|p| p.iter().cloned()).collect()
}

fn lower(s: Option<String>) -> Option<String> {
    s.map(|v| crate::js::to_lower(&v))
}

fn push_model(c: &mut Ctx, args: &mut Vec<String>) {
    if let Some(m) = c.latest_string(&[Model]).filter(|m| !m.is_empty()) {
        c.consume_keys(&[Model]);
        args.extend(["--model".into(), m]);
    }
}

fn push_latest(c: &mut Ctx, args: &mut Vec<String>, keys: &[Key], flag: &str) {
    if let Some(v) = c.latest_string(keys).filter(|v| !v.is_empty()) {
        c.consume_keys(keys);
        args.extend([flag.to_string(), v]);
    }
}

fn push_each(args: &mut Vec<String>, flag: &str, values: Vec<String>) {
    for v in values {
        args.extend([flag.to_string(), v]);
    }
}

fn map_codex(c: &mut Ctx) -> (Vec<String>, Vec<String>) {
    let (mut args, mut w) = (vec![], vec![]);
    let (au, fa, sb, ask) = (auto(c), c.all(&[FullAuto]), c.all(&[Sandbox]), c.all(&[AskForApproval]));
    if !au.is_empty() {
        c.consume(&cat(&[&au, &fa, &sb, &ask]));
        args.push("--dangerously-bypass-approvals-and-sandbox".into());
        if !fa.is_empty() || !sb.is_empty() || !ask.is_empty() {
            w.push("Codex precedence: auto-approve flags override --full-auto, --sandbox, and --ask-for-approval.".into());
        }
    } else if !fa.is_empty() {
        c.consume(&cat(&[&fa, &sb, &ask]));
        args.push("--full-auto".into());
        if !sb.is_empty() || !ask.is_empty() {
            w.push("Codex precedence: --full-auto overrides --sandbox and --ask-for-approval.".into());
        }
    } else {
        push_latest(c, &mut args, &[Sandbox], "--sandbox");
        push_latest(c, &mut args, &[AskForApproval], "--ask-for-approval");
    }
    push_model(c, &mut args);
    let dirs = c.consume_all_csv(&[AddDir, IncludeDirectories]);
    push_each(&mut args, "--add-dir", dirs);
    push_latest(c, &mut args, &[Cd, Workspace], "--cd");
    let cfgs = c.consume_all_strings(&[Config]);
    push_each(&mut args, "--config", cfgs);
    (args, w)
}

fn map_gemini(c: &mut Ctx) -> (Vec<String>, Vec<String>) {
    let mut args = vec![];
    let au = auto(c);
    let explicit = c.latest_string(&[ApprovalMode]).filter(|v| !v.is_empty());
    let plans = plan_occ(c);
    if !au.is_empty() {
        let am = c.all(&[ApprovalMode]);
        c.consume(&cat(&[&au, &am, &plans]));
        args.extend(["--approval-mode".into(), "yolo".into()]);
    } else if let Some(m) = explicit {
        c.consume_keys(&[ApprovalMode]);
        args.extend(["--approval-mode".into(), m]);
    } else if !plans.is_empty() {
        c.consume(&plans);
        args.extend(["--approval-mode".into(), "plan".into()]);
    }
    if let Some(sb) = c.latest(&[Sandbox]) {
        let n = crate::js::to_lower(&sb.value.js_string());
        if sb.value == Val::True || ["true", "1", "yes", "on", "enabled"].contains(&n.as_str()) {
            c.consume_keys(&[Sandbox]);
            args.push("--sandbox".into());
        }
    }
    push_model(c, &mut args);
    if c.has(&[Debug]) {
        c.consume_keys(&[Debug]);
        args.push("--debug".into());
    }
    let dirs = c.consume_all_csv(&[IncludeDirectories, AddDir]);
    push_each(&mut args, "--include-directories", dirs);
    let tools = c.consume_all_csv(&[AllowedTools, AllowTool]);
    push_each(&mut args, "--allowed-tools", tools);
    let servers = c.consume_all_csv(&[AllowedMcpServerNames]);
    push_each(&mut args, "--allowed-mcp-server-names", servers);
    (args, vec![])
}

fn map_claude(c: &mut Ctx) -> (Vec<String>, Vec<String>) {
    let (mut args, mut w) = (vec![], vec![]);
    let au = auto(c);
    let plans = plan_occ(c);
    if !au.is_empty() {
        c.consume(&au);
        args.push("--dangerously-skip-permissions".into());
        let pm = c.all(&[PermissionMode]);
        if !pm.is_empty() || !plans.is_empty() {
            c.consume(&cat(&[&pm, &plans]));
            w.push("Claude precedence: auto-approve flags override permission-mode planning options.".into());
        }
    } else if let Some(pm) = c.latest_string(&[PermissionMode]).filter(|v| !v.is_empty()) {
        c.consume_keys(&[PermissionMode]);
        args.extend(["--permission-mode".into(), pm]);
    } else if !plans.is_empty() {
        c.consume(&plans);
        args.extend(["--permission-mode".into(), "plan".into()]);
    }
    push_model(c, &mut args);
    let dirs = c.consume_all_csv(&[AddDir, IncludeDirectories]);
    push_each(&mut args, "--add-dir", dirs);
    let allowed = c.consume_all_csv(&[AllowedTools, AllowTool]);
    push_each(&mut args, "--allowed-tools", allowed);
    let denied = c.consume_all_csv(&[DisallowedTools, DenyTool]);
    push_each(&mut args, "--disallowed-tools", denied);
    push_latest(c, &mut args, &[Agent], "--agent");
    if let Some(d) = c.latest(&[Debug]) {
        c.consume_keys(&[Debug]);
        match &d.value {
            Val::Str(s) if !crate::js::trim(s).is_empty() => args.extend(["--debug".into(), s.clone()]),
            _ => args.push("--debug".into()),
        }
    }
    let cfgs = c.consume_all_strings(&[McpConfig, AdditionalMcpConfig]);
    push_each(&mut args, "--mcp-config", cfgs);
    (args, w)
}

/// Shared shape of the droid/amp mappers (auto-approve flag plus "not supported" warnings).
fn map_auto_or_ignore(
    c: &mut Ctx,
    flag: &str,
    precedence_warning: &str,
    approval_warning: &str,
    ignore_warning: &str,
    approval_requires_value: bool,
) -> (Vec<String>, Vec<String>) {
    let (mut args, mut w) = (vec![], vec![]);
    let (au, fa, ask, sb, am) =
        (auto(c), c.all(&[FullAuto]), c.all(&[AskForApproval]), c.all(&[Sandbox]), c.all(&[ApprovalMode]));
    let approval = lower(c.latest_string(&[ApprovalMode]));
    let ask_v = lower(c.latest_string(&[AskForApproval]));
    if !au.is_empty() || !fa.is_empty() || ask_v.as_deref() == Some("never") || approval.as_deref() == Some("yolo") {
        c.consume(&cat(&[&au, &fa, &ask, &sb, &am]));
        args.push(flag.to_string());
        if !ask.is_empty() && ask_v.as_ref().is_some_and(|a| !a.is_empty() && a != "never") {
            w.push(precedence_warning.to_string());
        }
        if !am.is_empty() && approval.as_ref().is_some_and(|a| !a.is_empty() && a != "yolo") {
            w.push(approval_warning.to_string());
        }
    } else if !ask.is_empty() || !sb.is_empty() || !am.is_empty() {
        c.consume(&cat(&[&ask, &sb, &am]));
        if !ask.is_empty() || !sb.is_empty() {
            w.push(ignore_warning.to_string());
        }
        let warn_approval = if approval_requires_value {
            approval.as_ref().is_some_and(|a| !a.is_empty())
        } else {
            approval.as_deref() != Some("yolo")
        };
        if !am.is_empty() && warn_approval {
            w.push(approval_warning.to_string());
        }
    }
    (args, w)
}

fn map_droid(c: &mut Ctx) -> (Vec<String>, Vec<String>) {
    let (mut args, w) = map_auto_or_ignore(
        c,
        "--skip-permissions-unsafe",
        "Droid precedence: auto-approve mapping overrides unsupported ask-for-approval values.",
        "Droid: --approval-mode is not supported by droid exec and was ignored.",
        "Droid: --ask-for-approval and --sandbox are not supported by droid exec and were ignored.",
        false,
    );
    push_model(c, &mut args);
    push_latest(c, &mut args, &[Workspace, Cd], "--cwd");
    (args, w)
}

fn map_amp(c: &mut Ctx) -> (Vec<String>, Vec<String>) {
    map_auto_or_ignore(
        c,
        "--dangerously-allow-all",
        "Amp precedence: auto-approve mapping overrides unsupported ask-for-approval values.",
        "Amp: --approval-mode is not supported and was ignored.",
        "Amp: --ask-for-approval and --sandbox are not supported and were ignored.",
        true,
    )
}

fn map_opencode(c: &mut Ctx) -> (Vec<String>, Vec<String>) {
    let (mut args, mut w) = (vec![], vec![]);
    let all = cat(&[
        &auto(c),
        &c.all(&[FullAuto]),
        &c.all(&[AskForApproval]),
        &c.all(&[Sandbox]),
        &c.all(&[ApprovalMode]),
        &c.all(&[PermissionMode]),
    ]);
    if !all.is_empty() {
        c.consume(&all);
        w.push("OpenCode: auto-approval, permission, and sandbox forwarding flags are not supported and were ignored.".into());
    }
    push_model(c, &mut args);
    push_latest(c, &mut args, &[Agent], "--agent");
    push_latest(c, &mut args, &[LogLevel], "--log-level");
    (args, w)
}

fn map_copilot(c: &mut Ctx) -> (Vec<String>, Vec<String>) {
    let mut args = vec![];
    let au = auto(c);
    let aa = c.all(&[AllowAll]);
    if !aa.is_empty() && au.len() == aa.len() {
        c.consume(&aa);
        args.push("--allow-all".into());
    } else if !au.is_empty() {
        c.consume(&au);
        args.push("--yolo".into());
    }
    push_model(c, &mut args);
    let dirs = c.consume_all_csv(&[AddDir, IncludeDirectories]);
    push_each(&mut args, "--add-dir", dirs);
    let allow = c.consume_all_csv(&[AllowedTools, AllowTool]);
    push_each(&mut args, "--allow-tool", allow);
    let deny = c.consume_all_csv(&[DisallowedTools, DenyTool]);
    push_each(&mut args, "--deny-tool", deny);
    push_latest(c, &mut args, &[Agent], "--agent");
    push_latest(c, &mut args, &[LogLevel], "--log-level");
    let cfgs = c.consume_all_strings(&[AdditionalMcpConfig, McpConfig]);
    push_each(&mut args, "--additional-mcp-config", cfgs);
    (args, vec![])
}

fn normalize_agent_sandbox(v: &Val) -> Option<&'static str> {
    let n = match v {
        Val::True => return Some("enabled"),
        Val::Str(s) => crate::js::to_lower(crate::js::trim(s)),
    };
    if ["enabled", "on", "true", "1", "read-only", "workspace-write"].contains(&n.as_str()) {
        Some("enabled")
    } else if ["disabled", "off", "false", "0", "danger-full-access"].contains(&n.as_str()) {
        Some("disabled")
    } else {
        None
    }
}

fn map_cursor(c: &mut Ctx) -> (Vec<String>, Vec<String>) {
    let mut args = vec![];
    let (au, fa) = (auto(c), c.all(&[FullAuto]));
    if !au.is_empty() || !fa.is_empty() {
        c.consume(&cat(&[&au, &fa]));
        args.push("--yolo".into());
    }
    push_model(c, &mut args);
    if let Some(sb) = c.latest(&[Sandbox]) {
        if let Some(n) = normalize_agent_sandbox(&sb.value) {
            c.consume_keys(&[Sandbox]);
            args.extend(["--sandbox".into(), n.into()]);
        }
    }
    let plans = plan_occ(c);
    if !plans.is_empty() {
        c.consume(&plans);
        args.push("--plan".into());
    }
    push_latest(c, &mut args, &[Workspace, Cd], "--workspace");
    if c.consume_any_boolean(&[ApproveMcps]) {
        args.push("--approve-mcps".into());
    }
    (args, vec![])
}

/// Kimi / Kiro / Crush: one auto-approve flag, then "not supported" for the rest.
fn map_simple_auto(c: &mut Ctx, flag: &str, precedence: Option<&str>, ignored: &str) -> (Vec<String>, Vec<String>) {
    let (mut args, mut w) = (vec![], vec![]);
    let (au, fa, ask, sb) = (auto(c), c.all(&[FullAuto]), c.all(&[AskForApproval]), c.all(&[Sandbox]));
    let approval = lower(c.latest_string(&[ApprovalMode]));
    let ask_v = lower(c.latest_string(&[AskForApproval]));
    if !au.is_empty() || !fa.is_empty() || approval.as_deref() == Some("yolo") || ask_v.as_deref() == Some("never") {
        let am = c.all(&[ApprovalMode]);
        c.consume(&cat(&[&au, &fa, &ask, &sb, &am]));
        args.push(flag.to_string());
        if let Some(p) = precedence {
            if !ask.is_empty() && ask_v.as_ref().is_some_and(|a| !a.is_empty() && a != "never") {
                w.push(p.to_string());
            }
        }
    } else if !ask.is_empty() || !sb.is_empty() || !c.all(&[ApprovalMode]).is_empty() {
        let am = c.all(&[ApprovalMode]);
        c.consume(&cat(&[&ask, &sb, &am]));
        w.push(ignored.to_string());
    }
    (args, w)
}

fn map_kimi(c: &mut Ctx) -> (Vec<String>, Vec<String>) {
    let (mut args, w) = map_simple_auto(
        c,
        "--yolo",
        Some("Kimi precedence: mapped auto-approve behavior overrides unsupported ask-for-approval values."),
        "Kimi: --ask-for-approval, --approval-mode, and --sandbox are not supported and were ignored.",
    );
    push_model(c, &mut args);
    let dirs = c.consume_all_csv(&[AddDir, IncludeDirectories]);
    push_each(&mut args, "--add-dir", dirs);
    push_latest(c, &mut args, &[Workspace, Cd], "--work-dir");
    push_latest(c, &mut args, &[Agent], "--agent");
    (args, w)
}

fn map_kiro(c: &mut Ctx) -> (Vec<String>, Vec<String>) {
    let (mut args, w) = map_simple_auto(
        c,
        "--trust-all-tools",
        None,
        "Kiro: --ask-for-approval, --approval-mode, and --sandbox are not supported and were ignored.",
    );
    push_latest(c, &mut args, &[Agent], "--agent");
    (args, w)
}

fn map_crush(c: &mut Ctx) -> (Vec<String>, Vec<String>) {
    map_simple_auto(
        c,
        "--yolo",
        None,
        "Crush: --ask-for-approval, --approval-mode, and --sandbox are not supported and were ignored.",
    )
}

fn map_grok(c: &mut Ctx) -> (Vec<String>, Vec<String>) {
    let mut args = vec![];
    let au = auto(c);
    let plans = plan_occ(c);
    if !au.is_empty() {
        c.consume(&au);
        args.push("--always-approve".into());
    } else if let Some(pm) = c.latest_string(&[PermissionMode]).filter(|v| !v.is_empty()) {
        c.consume_keys(&[PermissionMode]);
        args.extend(["--permission-mode".into(), pm]);
    } else if !plans.is_empty() {
        c.consume(&plans);
        args.extend(["--permission-mode".into(), "plan".into()]);
    }
    push_model(c, &mut args);
    push_latest(c, &mut args, &[Cd, Workspace], "--cwd");
    if c.has(&[Debug]) {
        c.consume_keys(&[Debug]);
        args.push("--debug".into());
    }
    (args, vec![])
}

/// `hasConfigOverride` + `getDefaultHandoffInitArgs` (codex only).
pub fn default_init_args(target: &str, forwarded: &[String]) -> Vec<String> {
    if target != "codex" {
        return vec![];
    }
    let has = |key: &str| {
        let prefix = format!("{key}=");
        let mut i = 0;
        while i < forwarded.len() {
            let t = &forwarded[i];
            if (t == "-c" || t == "--config") && i + 1 < forwarded.len() {
                if crate::js::trim(&forwarded[i + 1]).starts_with(&prefix) {
                    return true;
                }
                i += 2;
                continue;
            }
            if let Some(r) = t.strip_prefix("-c=") {
                if crate::js::trim(r).starts_with(&prefix) {
                    return true;
                }
            }
            if let Some(r) = t.strip_prefix("--config=") {
                if crate::js::trim(r).starts_with(&prefix) {
                    return true;
                }
            }
            i += 1;
        }
        false
    };
    let mut d = vec![];
    if !has("model_reasoning_effort") {
        d.extend(["-c".into(), "model_reasoning_effort=\"high\"".into()]);
    }
    if !has("model_reasoning_summary") {
        d.extend(["-c".into(), "model_reasoning_summary=\"detailed\"".into()]);
    }
    if !has("model_supports_reasoning_summaries") {
        d.extend(["-c".into(), "model_supports_reasoning_summaries=true".into()]);
    }
    d
}

/// Antigravity CLI flags (`agy --help`, 1.5.6): --dangerously-skip-permissions, --model,
/// --mode (accept-edits|auto|plan), repeatable --add-dir, --agent, --sandbox.
fn map_agy(c: &mut Ctx) -> (Vec<String>, Vec<String>) {
    let mut args = vec![];
    let au = auto(c);
    if !au.is_empty() {
        c.consume(&au);
        args.push("--dangerously-skip-permissions".into());
    }
    push_model(c, &mut args);
    let explicit = lower(c.latest_string(&[PermissionMode, Mode]));
    let plans = plan_occ(c);
    match explicit.filter(|m| ["accept-edits", "auto", "plan"].contains(&m.as_str())) {
        Some(m) => {
            c.consume_keys(&[PermissionMode, Mode]);
            args.extend(["--mode".into(), m]);
        }
        None if !plans.is_empty() => {
            c.consume(&plans);
            args.extend(["--mode".into(), "plan".into()]);
        }
        None => {}
    }
    let dirs = c.consume_all_csv(&[AddDir, IncludeDirectories]);
    push_each(&mut args, "--add-dir", dirs);
    push_latest(c, &mut args, &[Agent], "--agent");
    if let Some(sb) = c.latest(&[Sandbox]) {
        let n = crate::js::to_lower(&sb.value.js_string());
        if sb.value == Val::True || ["true", "1", "yes", "on", "enabled"].contains(&n.as_str()) {
            c.consume_keys(&[Sandbox]);
            args.push("--sandbox".into());
        }
    }
    (args, vec![])
}

/// Mistral Vibe flags (`vibe --help`, 3.2.1): --auto-approve, --approval-policy
/// (ask|accept-edits|smart-approve|auto-approve), --model, repeatable --add-dir, --agent, --workdir.
fn map_vibe(c: &mut Ctx) -> (Vec<String>, Vec<String>) {
    let mut args = vec![];
    let au = auto(c);
    let policy = lower(c.latest_string(&[ApprovalMode, PermissionMode]));
    if !au.is_empty() {
        c.consume(&au);
        args.push("--auto-approve".into());
    } else if let Some(p) = policy.filter(|p| ["ask", "accept-edits", "smart-approve", "auto-approve"].contains(&p.as_str())) {
        c.consume_keys(&[ApprovalMode, PermissionMode]);
        args.extend(["--approval-policy".into(), p]);
    }
    push_model(c, &mut args);
    let dirs = c.consume_all_csv(&[AddDir, IncludeDirectories]);
    push_each(&mut args, "--add-dir", dirs);
    push_latest(c, &mut args, &[Agent], "--agent");
    push_latest(c, &mut args, &[Cd, Workspace], "--workdir");
    (args, vec![])
}
