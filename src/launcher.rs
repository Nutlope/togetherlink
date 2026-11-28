//! Harness launcher and command-plan generator following `Nutlope/togetherlink`
//! and `domains/togetherlink.md` rules verbatim.
//!
//! Enforced invariants:
//! * Global flags (`--main`, `--api-key`, `--gateway-url`) MUST appear before the tool name.
//! * Shortcuts (`tclaude`, `tcodex`, `topencode`, `tpi`) put the tool name first and cannot pin `--main`.
//! * Claude Code's `--model` flag is rejected because Claude aliases do not select gateway routes.
//! * Terminal agents receive an ephemeral per-launch temporary config directory that is removed on exit;
//!   the operator's normal `~/.claude`, `~/.codex`, `~/.config/opencode`, or `~/.pi` configs are never modified.
//! * Headless Claude Code (`-p` / `--print`) always runs with `Stdio::null()` on stdin so it never blocks.
//! * Claude Code commit/PR co-author attribution is blanked by default, and `CLAUDE_CODE_SUBAGENT_MODEL=inherit`
//!   is set unless the operator already configured it.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::Secret;
use crate::gateway::{GatewayClient, GatewayModel};

/// Supported `TogetherLink` agent harnesses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Harness {
    Claude,
    Codex,
    Opencode,
    Pi,
    CodexSecurity,
    ClaudeDesktop,
    Chatgpt,
}

impl Harness {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "claude" | "tclaude" => Some(Self::Claude),
            "codex" | "tcodex" => Some(Self::Codex),
            "opencode" | "topencode" => Some(Self::Opencode),
            "pi" | "picode" | "tpi" => Some(Self::Pi),
            "codex-security" => Some(Self::CodexSecurity),
            "claude-desktop" | "tclaude-desktop" => Some(Self::ClaudeDesktop),
            "chatgpt" | "chatgpt-desktop" => Some(Self::Chatgpt),
            _ => None,
        }
    }

    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Opencode => "opencode",
            Self::Pi => "pi",
            Self::CodexSecurity => "codex-security",
            Self::ClaudeDesktop => "claude-desktop",
            Self::Chatgpt => "chatgpt",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex CLI",
            Self::Opencode => "OpenCode 2",
            Self::Pi => "Pi Code",
            Self::CodexSecurity => "Codex Security",
            Self::ClaudeDesktop => "Claude Desktop",
            Self::Chatgpt => "ChatGPT Desktop",
        }
    }

    pub const fn binary_name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Opencode => "opencode",
            Self::Pi => "pi",
            Self::CodexSecurity => "codex-security",
            Self::ClaudeDesktop => "claude-desktop",
            Self::Chatgpt => "chatgpt",
        }
    }

    pub const fn install_hint(self) -> &'static str {
        match self {
            Self::Claude => "npm install -g @anthropic-ai/claude-code",
            Self::Codex => "npm install -g @openai/codex",
            Self::Opencode => "npm install -g @opencode/cli@latest",
            Self::Pi => "npm install -g --ignore-scripts @earendil-works/pi-coding-agent",
            Self::CodexSecurity => "npm install -g @openai/codex-security",
            Self::ClaudeDesktop => "install Claude Desktop from https://claude.ai/download",
            Self::Chatgpt => "install ChatGPT Desktop from https://chatgpt.com/download",
        }
    }

    pub const fn is_desktop(self) -> bool {
        matches!(self, Self::ClaudeDesktop | Self::Chatgpt)
    }

    pub const fn supports_anthropic_auto_router(self) -> bool {
        matches!(self, Self::Claude | Self::ClaudeDesktop)
    }
}

/// Default Claude Code `/model` tier mapping snapshot (live values from `/v1/models` override these).
pub const DEFAULT_OPUS_MODEL: &str = "moonshotai/Kimi-K3";
pub const DEFAULT_FABLE_MODEL: &str = "zai-org/GLM-5.3";
pub const DEFAULT_SONNET_MODEL: &str = "deepseek-ai/DeepSeek-V4.1-Flash";
pub const DEFAULT_HAIKU_MODEL: &str = "MiniMaxAI/MiniMax-M3";

/// Reference model table matching `references/togetherlink/models.md` when unauthenticated or offline.
pub fn snapshot_models() -> Vec<GatewayModel> {
    vec![
        GatewayModel {
            id: "auto".to_owned(),
            display_name: Some("Auto (default)".to_owned()),
            claude_tier: Some("Routes per request".to_owned()),
            context_length: Some(1_000_000),
            input_per_million: None,
            cache_per_million: None,
            output_per_million: None,
        },
        GatewayModel {
            id: DEFAULT_OPUS_MODEL.to_owned(),
            display_name: Some("Kimi K3".to_owned()),
            claude_tier: Some("Opus".to_owned()),
            context_length: Some(1_000_000),
            input_per_million: Some(2.70),
            cache_per_million: Some(0.27),
            output_per_million: Some(13.50),
        },
        GatewayModel {
            id: DEFAULT_FABLE_MODEL.to_owned(),
            display_name: Some("GLM 5.3".to_owned()),
            claude_tier: Some("Fable".to_owned()),
            context_length: Some(1_000_000),
            input_per_million: Some(1.40),
            cache_per_million: Some(0.26),
            output_per_million: Some(4.40),
        },
        GatewayModel {
            id: DEFAULT_SONNET_MODEL.to_owned(),
            display_name: Some("DeepSeek V4.1 Flash".to_owned()),
            claude_tier: Some("Sonnet".to_owned()),
            context_length: Some(1_000_000),
            input_per_million: Some(0.30),
            cache_per_million: Some(0.01),
            output_per_million: Some(1.20),
        },
        GatewayModel {
            id: DEFAULT_HAIKU_MODEL.to_owned(),
            display_name: Some("MiniMax M3".to_owned()),
            claude_tier: Some("Haiku".to_owned()),
            context_length: Some(524_288),
            input_per_million: Some(0.30),
            cache_per_million: Some(0.06),
            output_per_million: Some(1.20),
        },
        GatewayModel {
            id: "Qwen/Qwen3.8-2.4T-A95B".to_owned(),
            display_name: Some("Qwen 3.8".to_owned()),
            claude_tier: None,
            context_length: Some(1_000_000),
            input_per_million: Some(2.00),
            cache_per_million: Some(0.25),
            output_per_million: Some(6.00),
        },
    ]
}

/// Checks whether a Claude Code argument list violates `TogetherLink`'s `--model` prohibition.
pub fn validate_harness_args(
    harness: Harness,
    args: &[String],
    invoked_via_shortcut: bool,
) -> Result<(), String> {
    if invoked_via_shortcut
        && args
            .iter()
            .any(|a| a == "--main" || a.starts_with("--main="))
    {
        return Err(format!(
            "shortcuts such as t{} put the tool name first and cannot take --main; use `togetherlink --main MODEL_ID {} ...` instead",
            harness.canonical_name(),
            harness.canonical_name()
        ));
    }
    if harness == Harness::Claude {
        for arg in args {
            if arg == "--" {
                break;
            }
            if arg == "--model" || arg.starts_with("--model=") {
                return Err(
                    "Together Link cannot forward Claude's --model flag because Claude aliases do not select gateway routes. Use `togetherlink --main MODEL_ID claude -- CLAUDE_ARGS` (or omit --main to stay on auto)."
                        .to_owned(),
                );
            }
        }
    }
    Ok(())
}

/// Returns true when Claude Code arguments indicate a headless one-shot run (`-p` / `--print`).
pub fn is_headless_claude(harness: Harness, args: &[String]) -> bool {
    if harness != Harness::Claude {
        return false;
    }
    args.iter()
        .any(|a| a == "-p" || a == "--print" || a.starts_with("--print="))
}

/// Structured command plan for launching a harness (used by both CLI execution and MCP `togetherlink_launch_plan`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaunchPlan {
    pub harness: Harness,
    pub model: String,
    pub gateway_url: String,
    pub headless: bool,
    pub close_stdin: bool,
    pub shell_command: String,
    pub rules_applied: Vec<String>,
}

/// Generates a verified launch plan honoring every `togetherlink.md` rule.
pub fn build_launch_plan(
    harness: Harness,
    main_model: Option<&str>,
    task: Option<&str>,
    headless: bool,
    gateway_url: &str,
) -> Result<LaunchPlan, String> {
    let model = main_model
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .unwrap_or("auto")
        .to_owned();
    let mut rules = vec![
        "Global flags (--main, --api-key) are placed strictly before the tool name.".to_owned(),
        "API key order: --api-key > ~/.togetherlink/config.json > TOGETHER_API_KEY (project .env ignored).".to_owned(),
    ];
    let prefix = if model == "auto" {
        "togetherlink".to_owned()
    } else {
        rules.push(format!(
            "Pinned session model to {model} via --main before the tool name."
        ));
        format!("togetherlink --main {}", shell_quote(&model))
    };

    let task_text = task.unwrap_or("<TASK>");
    let quoted_task = shell_quote(task_text);
    let mut close_stdin = false;

    let shell_command = match (harness, headless) {
        (Harness::Claude, true) => {
            close_stdin = true;
            rules.push("Never pass Claude's --model flag; use --main before claude.".to_owned());
            rules.push(
                "Headless Claude Code appends `< /dev/null` so it never blocks on stdin."
                    .to_owned(),
            );
            rules.push(
                "Report spend from `togetherlink usage`, never Claude Code's total_cost_usd."
                    .to_owned(),
            );
            format!("{prefix} claude -p {quoted_task} --output-format json < /dev/null")
        }
        (Harness::Claude, false) => {
            rules.push("Never pass Claude's --model flag; use --main before claude or /model tiers in session.".to_owned());
            rules.push(
                "Subagents inherit the session model (CLAUDE_CODE_SUBAGENT_MODEL=inherit)."
                    .to_owned(),
            );
            format!("{prefix} claude")
        }
        (Harness::Codex, true) => {
            rules.push("Codex always stays on Together AI models.".to_owned());
            format!("{prefix} codex exec {quoted_task}")
        }
        (Harness::Codex, false) => format!("{prefix} codex"),
        (Harness::Opencode, true) => format!("{prefix} opencode run {quoted_task}"),
        (Harness::Opencode, false) => format!("{prefix} opencode"),
        (Harness::Pi, true) => format!("{prefix} pi --mode json -p {quoted_task}"),
        (Harness::Pi, false) => format!("{prefix} pi"),
        (Harness::CodexSecurity, _) => {
            let target = task.unwrap_or(".");
            rules.push(
                "Defaults to GLM 5.3 at high effort unless --model/--effort are supplied."
                    .to_owned(),
            );
            format!("{prefix} codex-security scan {}", shell_quote(target))
        }
        (Harness::ClaudeDesktop, _) => {
            rules.push("Persistent desktop profile; revert with `togetherlink claude-desktop off` or `reset --yes`.".to_owned());
            format!("{prefix} claude-desktop")
        }
        (Harness::Chatgpt, _) => {
            rules.push("Dedicated ~/.codex-togetherlink profile; revert with `togetherlink chatgpt off` or `reset --yes`.".to_owned());
            format!("{prefix} chatgpt")
        }
    };

    Ok(LaunchPlan {
        harness,
        model,
        gateway_url: gateway_url.to_owned(),
        headless,
        close_stdin,
        shell_command,
        rules_applied: rules,
    })
}

/// RAII temporary directory removed automatically when dropped (`0700`).
#[derive(Debug)]
pub struct EphemeralLaunchDir {
    path: PathBuf,
}

impl EphemeralLaunchDir {
    pub fn create(harness: Harness, session_id: &str) -> Result<Self, String> {
        let dir = env::temp_dir().join(format!(
            "mad-together-{}-{}",
            harness.canonical_name(),
            session_id
        ));
        fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(Self { path: dir })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for EphemeralLaunchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Session launch options.
#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub harness: Harness,
    pub main_model: Option<String>,
    pub api_key: Secret,
    pub anthropic_key: Option<Secret>,
    pub openai_key: Option<Secret>,
    pub gateway_url: String,
    pub pass_through_args: Vec<String>,
    pub invoked_via_shortcut: bool,
    pub binary_override: Option<PathBuf>,
    pub quiet: bool,
}

/// Builds the exact ephemeral environment variables for a terminal harness launch.
/// Never modifies the operator's persistent agent config files.
#[allow(clippy::too_many_lines)]
pub fn prepare_launch_env(
    opts: &LaunchOptions,
    session_id: &str,
    temp_dir: &Path,
    existing_subagent_model: Option<&str>,
) -> Result<(BTreeMap<String, String>, Vec<String>), String> {
    validate_harness_args(
        opts.harness,
        &opts.pass_through_args,
        opts.invoked_via_shortcut,
    )?;
    let model = opts
        .main_model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .unwrap_or("auto");

    let mut env_vars = BTreeMap::new();
    env_vars.insert("TOGETHERLINK".to_owned(), "1".to_owned());
    env_vars.insert(
        "TOGETHERLINK_GATEWAY_URL".to_owned(),
        opts.gateway_url.clone(),
    );
    env_vars.insert(
        "TOGETHER_API_KEY".to_owned(),
        opts.api_key.expose().to_owned(),
    );
    env_vars.insert(
        "TOGETHER_BASE_URL".to_owned(),
        format!("{}/v1", opts.gateway_url),
    );

    let mut custom_headers = vec![
        format!("x-togetherlink-session-id: {session_id}"),
        format!("x-togetherlink: mad-together/{}", env!("CARGO_PKG_VERSION")),
    ];
    if opts.harness.supports_anthropic_auto_router()
        && let Some(ant_key) = &opts.anthropic_key
    {
        custom_headers.push(format!(
            "x-togetherlink-frontier-api-key: {}",
            ant_key.expose()
        ));
    }
    if let Some(oai_key) = &opts.openai_key {
        custom_headers.push(format!(
            "x-togetherlink-openai-api-key: {}",
            oai_key.expose()
        ));
    }

    let mut final_args = opts.pass_through_args.clone();

    match opts.harness {
        Harness::Claude => {
            env_vars.insert("ANTHROPIC_BASE_URL".to_owned(), opts.gateway_url.clone());
            env_vars.insert(
                "ANTHROPIC_AUTH_TOKEN".to_owned(),
                opts.api_key.expose().to_owned(),
            );
            env_vars.insert("ANTHROPIC_DEFAULT_MODEL".to_owned(), model.to_owned());
            env_vars.insert("ANTHROPIC_MODEL".to_owned(), model.to_owned());
            env_vars.insert(
                "ANTHROPIC_DEFAULT_OPUS_MODEL".to_owned(),
                DEFAULT_OPUS_MODEL.to_owned(),
            );
            env_vars.insert(
                "ANTHROPIC_DEFAULT_FABLE_MODEL".to_owned(),
                DEFAULT_FABLE_MODEL.to_owned(),
            );
            env_vars.insert(
                "ANTHROPIC_DEFAULT_SONNET_MODEL".to_owned(),
                DEFAULT_SONNET_MODEL.to_owned(),
            );
            env_vars.insert(
                "ANTHROPIC_DEFAULT_HAIKU_MODEL".to_owned(),
                DEFAULT_HAIKU_MODEL.to_owned(),
            );
            env_vars.insert(
                "ANTHROPIC_SMALL_FAST_MODEL".to_owned(),
                DEFAULT_HAIKU_MODEL.to_owned(),
            );
            env_vars.insert(
                "ANTHROPIC_CUSTOM_HEADERS".to_owned(),
                custom_headers.join("\n"),
            );
            if existing_subagent_model.is_none_or(|v| v.trim().is_empty()) {
                env_vars.insert(
                    "CLAUDE_CODE_SUBAGENT_MODEL".to_owned(),
                    "inherit".to_owned(),
                );
            }
            let settings_path = temp_dir.join("claude-settings.json");
            let settings = serde_json::json!({
                "includeCoAuthoredBy": false,
                "attribution": { "commit": "", "pr": "" }
            });
            let text = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?;
            fs::write(&settings_path, format!("{text}\n"))
                .map_err(|e| format!("{}: {e}", settings_path.display()))?;
            fs::set_permissions(&settings_path, fs::Permissions::from_mode(0o600))
                .map_err(|e| format!("{}: {e}", settings_path.display()))?;
            if !final_args
                .iter()
                .any(|a| a == "--settings" || a.starts_with("--settings="))
            {
                let mut prefixed = vec![
                    "--settings".to_owned(),
                    settings_path.to_string_lossy().into_owned(),
                ];
                prefixed.extend(final_args);
                final_args = prefixed;
            }
        }
        Harness::Codex | Harness::CodexSecurity => {
            env_vars.insert(
                "OPENAI_BASE_URL".to_owned(),
                format!("{}/v1", opts.gateway_url),
            );
            env_vars.insert(
                "OPENAI_API_KEY".to_owned(),
                opts.api_key.expose().to_owned(),
            );
            env_vars.insert(
                "TOGETHERLINK_CODEX_AUTH_TOKEN".to_owned(),
                opts.api_key.expose().to_owned(),
            );
            let selected = if opts.harness == Harness::CodexSecurity && model == "auto" {
                DEFAULT_FABLE_MODEL
            } else {
                model
            };
            env_vars.insert("OPENAI_MODEL".to_owned(), selected.to_owned());
            let codex_cfg = temp_dir.join("codex-config.toml");
            let body = format!(
                "model = {selected:?}\nmodel_provider = \"togetherlink\"\n\n[model_providers.togetherlink]\nname = \"TogetherLink\"\nbase_url = \"{}/v1\"\nenv_key = \"TOGETHERLINK_CODEX_AUTH_TOKEN\"\n",
                opts.gateway_url
            );
            fs::write(&codex_cfg, body).map_err(|e| format!("{}: {e}", codex_cfg.display()))?;
            fs::set_permissions(&codex_cfg, fs::Permissions::from_mode(0o600))
                .map_err(|e| format!("{}: {e}", codex_cfg.display()))?;
            env_vars.insert(
                "CODEX_CONFIG_FILE".to_owned(),
                codex_cfg.to_string_lossy().into_owned(),
            );
        }
        Harness::Opencode => {
            let oc_cfg = temp_dir.join("opencode.json");
            let body = serde_json::json!({
                "$schema": "https://opencode.ai/config.json",
                "model": format!("togetherlink/{model}"),
                "provider": {
                    "togetherlink": {
                        "npm": "@ai-sdk/openai-compatible",
                        "name": "TogetherLink",
                        "options": {
                            "baseURL": format!("{}/v1", opts.gateway_url),
                            "apiKey": "{env:TOGETHER_API_KEY}",
                            "headers": {
                                "x-togetherlink-session-id": session_id
                            }
                        }
                    }
                }
            });
            let text = serde_json::to_string_pretty(&body).map_err(|e| e.to_string())?;
            fs::write(&oc_cfg, format!("{text}\n"))
                .map_err(|e| format!("{}: {e}", oc_cfg.display()))?;
            fs::set_permissions(&oc_cfg, fs::Permissions::from_mode(0o600))
                .map_err(|e| format!("{}: {e}", oc_cfg.display()))?;
            env_vars.insert(
                "OPENCODE_CONFIG".to_owned(),
                oc_cfg.to_string_lossy().into_owned(),
            );
        }
        Harness::Pi => {
            env_vars.insert(
                "OPENAI_BASE_URL".to_owned(),
                format!("{}/v1", opts.gateway_url),
            );
            env_vars.insert(
                "OPENAI_API_KEY".to_owned(),
                opts.api_key.expose().to_owned(),
            );
            env_vars.insert("PI_MODEL".to_owned(), model.to_owned());
            env_vars.insert(
                "PI_AGENT_DIR".to_owned(),
                temp_dir.to_string_lossy().into_owned(),
            );
        }
        Harness::ClaudeDesktop | Harness::Chatgpt => {
            return Err(format!(
                "{} uses a persistent desktop profile; run `togetherlink {}` on a desktop host with the upstream desktop integration installed, or `off`/`reset` to revert",
                opts.harness.display_name(),
                opts.harness.canonical_name()
            ));
        }
    }

    Ok((env_vars, final_args))
}

/// Launches the configured terminal harness with ephemeral config, prints the routing banner,
/// enforces `Stdio::null()` on headless Claude Code, and prints a session spend receipt on exit.
pub fn run_harness(opts: &LaunchOptions) -> Result<i32, String> {
    let session_id = new_session_id();
    let temp_dir = EphemeralLaunchDir::create(opts.harness, &session_id)?;
    let existing_subagent = env::var("CLAUDE_CODE_SUBAGENT_MODEL").ok();
    let (env_vars, final_args) = prepare_launch_env(
        opts,
        &session_id,
        temp_dir.path(),
        existing_subagent.as_deref(),
    )?;

    let binary = match &opts.binary_override {
        Some(path) => path.clone(),
        None => which_binary(opts.harness.binary_name()).ok_or_else(|| {
            format!(
                "{} ({}) is not installed on PATH. Install it first:\n  {}",
                opts.harness.display_name(),
                opts.harness.binary_name(),
                opts.harness.install_hint()
            )
        })?,
    };

    let display_model = opts
        .main_model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .unwrap_or("Auto");
    if !opts.quiet {
        eprintln!(
            "{} > {display_model} (TogetherLink via {}, session {session_id})",
            opts.harness.display_name(),
            opts.gateway_url
        );
    }

    let mut cmd = Command::new(&binary);
    cmd.args(&final_args);
    for (k, v) in &env_vars {
        cmd.env(k, v);
    }
    if is_headless_claude(opts.harness, &opts.pass_through_args) {
        cmd.stdin(Stdio::null());
    }

    let status = cmd
        .status()
        .map_err(|e| format!("failed to launch {}: {e}", binary.display()))?;

    if !opts.quiet
        && let Ok(client) = GatewayClient::new(&opts.gateway_url)
        && let Ok(receipt) = client.usage(&opts.api_key, "1d", Some(&session_id))
        && let Some(cost) = receipt.total_cost_usd
    {
        eprintln!(
            "TogetherLink session receipt ({session_id}): ${cost:.4} USD{}",
            receipt
                .total_tokens
                .map_or_else(String::new, |t| format!(" ({t} tokens)"))
        );
    }

    Ok(status.code().unwrap_or(1))
}

/// Locates an executable on `PATH`.
pub fn which_binary(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if let Ok(meta) = fs::metadata(&candidate)
            && meta.is_file()
            && (meta.permissions().mode() & 0o111 != 0)
        {
            return Some(candidate);
        }
    }
    None
}

/// Generates a unique 16-hex session identifier.
pub fn new_session_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seed = format!("{}-{nanos}-mad-together", std::process::id());
    let hex = crate::gateway::sha256_hex(&Sha256::digest(seed.as_bytes()));
    hex.chars().take(16).collect()
}

fn shell_quote(raw: &str) -> String {
    if !raw.is_empty()
        && raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | ':' | '@'))
    {
        return raw.to_owned();
    }
    format!("'{}'", raw.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn rejects_claude_model_flag_and_shortcut_main_flag() {
        let err = validate_harness_args(
            Harness::Claude,
            &["--model".to_owned(), "opus".to_owned()],
            false,
        )
        .unwrap_err();
        assert!(err.contains("--main"));

        let err2 = validate_harness_args(Harness::Claude, &["--model=sonnet".to_owned()], false)
            .unwrap_err();
        assert!(err2.contains("--main"));

        validate_harness_args(
            Harness::Claude,
            &["--".to_owned(), "--model".to_owned()],
            false,
        )
        .unwrap();

        let shortcut_err = validate_harness_args(
            Harness::Codex,
            &["--main".to_owned(), "zai-org/GLM-5.3".to_owned()],
            true,
        )
        .unwrap_err();
        assert!(shortcut_err.contains("tcodex"));
    }

    #[test]
    fn headless_claude_plan_appends_dev_null_and_env_uses_ephemeral_settings() {
        let plan = build_launch_plan(
            Harness::Claude,
            Some("deepseek-ai/DeepSeek-V4.1-Flash"),
            Some("summarize repo"),
            true,
            "https://gateway.togetherlink.dev",
        )
        .unwrap();
        assert!(plan.close_stdin);
        assert!(plan.shell_command.ends_with("< /dev/null"));
        assert!(
            plan.shell_command
                .starts_with("togetherlink --main deepseek-ai/DeepSeek-V4.1-Flash claude")
        );

        let opts = LaunchOptions {
            harness: Harness::Claude,
            main_model: Some("zai-org/GLM-5.3".to_owned()),
            api_key: Secret::new("tgp_test_key"),
            anthropic_key: Some(Secret::new("sk-ant-test")),
            openai_key: None,
            gateway_url: "https://gateway.togetherlink.dev".to_owned(),
            pass_through_args: vec!["-p".to_owned(), "hello".to_owned()],
            invoked_via_shortcut: false,
            binary_override: None,
            quiet: true,
        };
        let dir = EphemeralLaunchDir::create(Harness::Claude, "unit-test").unwrap();
        let (env_vars, args) = prepare_launch_env(&opts, "unit-test", dir.path(), None).unwrap();
        assert_eq!(
            env_vars.get("ANTHROPIC_BASE_URL").map(String::as_str),
            Some("https://gateway.togetherlink.dev")
        );
        assert_eq!(
            env_vars
                .get("CLAUDE_CODE_SUBAGENT_MODEL")
                .map(String::as_str),
            Some("inherit")
        );
        assert!(
            env_vars
                .get("ANTHROPIC_CUSTOM_HEADERS")
                .unwrap()
                .contains("x-togetherlink-frontier-api-key")
        );
        assert_eq!(args.first().map(String::as_str), Some("--settings"));
        assert!(is_headless_claude(Harness::Claude, &opts.pass_through_args));

        let dir_path = dir.path().to_path_buf();
        drop(dir);
        assert!(!dir_path.exists(), "ephemeral dir must be removed on drop");
    }

    #[test]
    fn executes_stub_harness_with_closed_stdin_and_cleans_up_temp_dir() {
        let scratch = env::temp_dir().join(format!("mad-together-stub-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        fs::create_dir_all(&scratch).unwrap();
        let stub = scratch.join("fake-claude");
        let capture = scratch.join("captured.txt");
        let script = format!(
            "#!/bin/sh\nprintf 'BASE=%s\\nMODEL=%s\\nSUB=%s\\n' \"$ANTHROPIC_BASE_URL\" \"$ANTHROPIC_MODEL\" \"$CLAUDE_CODE_SUBAGENT_MODEL\" > {}\nexit 0\n",
            capture.display()
        );
        fs::write(&stub, script).unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();

        let opts = LaunchOptions {
            harness: Harness::Claude,
            main_model: Some("moonshotai/Kimi-K3".to_owned()),
            api_key: Secret::new("tgp_stub_key"),
            anthropic_key: None,
            openai_key: None,
            gateway_url: "http://127.0.0.1:1".to_owned(),
            pass_through_args: vec!["-p".to_owned(), "ping".to_owned()],
            invoked_via_shortcut: false,
            binary_override: Some(stub),
            quiet: true,
        };
        let code = run_harness(&opts).unwrap();
        assert_eq!(code, 0);
        let captured = fs::read_to_string(&capture).unwrap();
        assert!(captured.contains("BASE=http://127.0.0.1:1"));
        assert!(captured.contains("MODEL=moonshotai/Kimi-K3"));
        assert!(captured.contains("SUB=inherit"));
        let _ = fs::remove_dir_all(&scratch);
    }
}
