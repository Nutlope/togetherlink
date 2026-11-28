//! Health, readiness, and integration diagnostics for `mad-together doctor`.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{
    KeySource, load_config, resolve_gateway_url, resolve_manifest_url, resolve_together_key,
    togetherlink_home,
};
use crate::gateway::{GatewayClient, ReleaseManifest};
use crate::install::skill_installed_at;
use crate::launcher::{Harness, which_binary};
use crate::skills::{SkillCorpus, upstream_migration_json};
use crate::validate::validate_corpus;

/// Options controlling [`run_doctor`].
#[derive(Debug, Clone)]
pub struct DoctorOptions {
    pub home_dir: PathBuf,
    pub tl_home: PathBuf,
    pub cli_api_key: Option<String>,
    pub cli_gateway_url: Option<String>,
    pub probe_live: bool,
    pub repo_root: Option<PathBuf>,
}

impl DoctorOptions {
    pub fn from_env(
        cli_api_key: Option<String>,
        cli_gateway_url: Option<String>,
        probe_live: bool,
    ) -> Self {
        let env_lookup = |k: &str| env::var(k).ok();
        let home_dir = env::var("HOME").map_or_else(|_| PathBuf::from("/tmp"), PathBuf::from);
        let tl_home = togetherlink_home(&env_lookup);
        let repo_root = detect_repo_root();
        Self {
            home_dir,
            tl_home,
            cli_api_key,
            cli_gateway_url,
            probe_live,
            repo_root,
        }
    }
}

/// Installed harness binary status.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessStatus {
    pub name: String,
    pub display_name: String,
    pub binary: String,
    pub installed_path: Option<String>,
}

/// Integration readiness across `agy`, `cursor`, `claude`, `codex`, and `~/.agents`.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrationStatus {
    pub agy_skill_installed: bool,
    pub agy_mcp_wired: bool,
    pub cursor_skill_installed: bool,
    pub cursor_plugin_installed: bool,
    pub cursor_mcp_wired: bool,
    pub claude_skill_installed: bool,
    pub codex_skill_installed: bool,
    pub agents_skill_installed: bool,
}

/// Git submodule pin status inside a `mad-together` checkout.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubmoduleStatus {
    pub path: String,
    pub present: bool,
    pub head_sha: Option<String>,
}

/// Full diagnostic report returned by `mad-together doctor`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorReport {
    pub version: String,
    pub gateway_url: String,
    pub manifest_url: String,
    pub gateway_healthz: Option<u16>,
    pub gateway_healthz_error: Option<String>,
    pub latest_release: Option<ReleaseManifest>,
    pub latest_release_error: Option<String>,
    pub embedded_migration: Option<ReleaseManifest>,
    pub api_key_configured: bool,
    pub api_key_source: Option<KeySource>,
    pub api_key_masked: Option<String>,
    pub anthropic_key_configured: bool,
    pub openai_key_configured: bool,
    pub corpus_source: String,
    pub corpus_file_count: usize,
    pub corpus_domain_count: usize,
    pub validation_errors: usize,
    pub validation_warnings: usize,
    pub harnesses: Vec<HarnessStatus>,
    pub integrations: IntegrationStatus,
    pub submodules: Vec<SubmoduleStatus>,
}

/// Collects live/offline readiness diagnostics without ever printing raw secrets.
#[allow(clippy::too_many_lines)]
pub fn run_doctor(opts: &DoctorOptions, corpus: &SkillCorpus) -> DoctorReport {
    let env_lookup = |k: &str| env::var(k).ok();
    let stored = load_config(&opts.tl_home).unwrap_or_default();
    let resolved_key = resolve_together_key(opts.cli_api_key.as_deref(), &stored, &env_lookup);

    let gateway_url =
        resolve_gateway_url(opts.cli_gateway_url.as_deref(), &opts.tl_home, &env_lookup)
            .unwrap_or_else(|_| crate::config::DEFAULT_GATEWAY_URL.to_owned());
    let manifest_url = resolve_manifest_url(&opts.tl_home, &env_lookup)
        .unwrap_or_else(|_| crate::config::DEFAULT_MANIFEST_URL.to_owned());

    let mut gateway_healthz = None;
    let mut gateway_healthz_error = None;
    let mut latest_release = None;
    let mut latest_release_error = None;

    if opts.probe_live {
        match GatewayClient::new(&gateway_url) {
            Ok(client) => {
                match client.healthz() {
                    Ok(code) => gateway_healthz = Some(code),
                    Err(e) => gateway_healthz_error = Some(e.to_string()),
                }
                match client.fetch_manifest(&manifest_url) {
                    Ok(m) => latest_release = Some(m),
                    Err(e) => latest_release_error = Some(e.to_string()),
                }
            }
            Err(e) => {
                gateway_healthz_error = Some(e.to_string());
            }
        }
    }

    let embedded_migration =
        serde_json::from_str::<ReleaseManifest>(upstream_migration_json()).ok();
    let val_report = validate_corpus(corpus);

    let harnesses = [
        Harness::Claude,
        Harness::Codex,
        Harness::Opencode,
        Harness::Pi,
        Harness::CodexSecurity,
    ]
    .into_iter()
    .map(|h| HarnessStatus {
        name: h.canonical_name().to_owned(),
        display_name: h.display_name().to_owned(),
        binary: h.binary_name().to_owned(),
        installed_path: which_binary(h.binary_name()).map(|p| p.display().to_string()),
    })
    .collect();

    let integrations = IntegrationStatus {
        agy_skill_installed: skill_installed_at(
            &opts.home_dir.join(".gemini/config/skills/together-ai"),
        ),
        agy_mcp_wired: mcp_has_server(
            &opts
                .home_dir
                .join(".gemini/antigravity-cli/mcp_config.json"),
            "mad-together",
        ),
        cursor_skill_installed: skill_installed_at(
            &opts.home_dir.join(".cursor/skills/together-ai"),
        ),
        cursor_plugin_installed: opts
            .home_dir
            .join(".cursor/plugins/together-ai/.cursor-plugin/plugin.json")
            .is_file(),
        cursor_mcp_wired: mcp_has_server(&opts.home_dir.join(".cursor/mcp.json"), "mad-together"),
        claude_skill_installed: skill_installed_at(
            &opts.home_dir.join(".claude/skills/together-ai"),
        ),
        codex_skill_installed: skill_installed_at(&opts.home_dir.join(".codex/skills/together-ai")),
        agents_skill_installed: skill_installed_at(
            &opts.home_dir.join(".agents/skills/together-ai"),
        ),
    };

    let mut submodules = Vec::new();
    if let Some(root) = &opts.repo_root {
        let dir = root.join("vendor/together-skills");
        let present = dir.is_dir();
        let head_sha = if present { git_head_sha(&dir) } else { None };
        submodules.push(SubmoduleStatus {
            path: "vendor/together-skills".to_owned(),
            present,
            head_sha,
        });
    }

    DoctorReport {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        gateway_url,
        manifest_url,
        gateway_healthz,
        gateway_healthz_error,
        latest_release,
        latest_release_error,
        embedded_migration,
        api_key_configured: resolved_key.is_some(),
        api_key_source: resolved_key.as_ref().map(|k| k.source),
        api_key_masked: resolved_key.as_ref().map(|k| k.key.masked()),
        anthropic_key_configured: stored.anthropic_key().is_some(),
        openai_key_configured: stored.openai_key().is_some(),
        corpus_source: corpus.source_label().to_owned(),
        corpus_file_count: val_report.file_count,
        corpus_domain_count: val_report.domain_count,
        validation_errors: val_report.errors.len(),
        validation_warnings: val_report.warnings.len(),
        harnesses,
        integrations,
        submodules,
    }
}

/// Renders a concise, readable human summary of [`DoctorReport`].
pub fn format_doctor_report(report: &DoctorReport) -> String {
    let mut out = String::new();
    let _ = writeln!(&mut out, "mad-together {}", report.version);
    let _ = writeln!(&mut out, "  gateway_url:     {}", report.gateway_url);
    if let Some(code) = report.gateway_healthz {
        let _ = writeln!(&mut out, "  gateway_healthz: HTTP {code}");
    } else if let Some(err) = &report.gateway_healthz_error {
        let _ = writeln!(&mut out, "  gateway_healthz: ERROR ({err})");
    } else {
        let _ = writeln!(&mut out, "  gateway_healthz: skipped (--offline)");
    }

    if let Some(rel) = &report.latest_release {
        let sha_short = rel
            .sha256
            .as_deref()
            .and_then(|s| s.get(..12))
            .unwrap_or("none");
        let _ = writeln!(
            &mut out,
            "  upstream_latest: v{} (sha256:{sha_short}…)",
            rel.version
        );
    } else if let Some(err) = &report.latest_release_error {
        let _ = writeln!(&mut out, "  upstream_latest: ERROR ({err})");
    }

    if report.api_key_configured {
        let src = report.api_key_source.map_or("unknown", KeySource::label);
        let masked = report.api_key_masked.as_deref().unwrap_or("[REDACTED]");
        let _ = writeln!(&mut out, "  together_key:    configured ({src}, {masked})");
    } else {
        let _ = writeln!(
            &mut out,
            "  together_key:    missing (run `togetherlink configure` or export TOGETHER_API_KEY)"
        );
    }
    let _ = writeln!(
        &mut out,
        "  frontier_keys:   anthropic={} openai={}",
        yes_no(report.anthropic_key_configured),
        yes_no(report.openai_key_configured)
    );
    let _ = writeln!(
        &mut out,
        "  skills_corpus:   {} ({} files, {} domains, {} errors, {} warnings)",
        report.corpus_source,
        report.corpus_file_count,
        report.corpus_domain_count,
        report.validation_errors,
        report.validation_warnings
    );

    let i = &report.integrations;
    let _ = writeln!(
        &mut out,
        "  agy:             skill={} mcp={}",
        yes_no(i.agy_skill_installed),
        yes_no(i.agy_mcp_wired)
    );
    let _ = writeln!(
        &mut out,
        "  cursor:          skill={} plugin={} mcp={}",
        yes_no(i.cursor_skill_installed),
        yes_no(i.cursor_plugin_installed),
        yes_no(i.cursor_mcp_wired)
    );
    let _ = writeln!(
        &mut out,
        "  other_skills:    claude={} codex={} agents={}",
        yes_no(i.claude_skill_installed),
        yes_no(i.codex_skill_installed),
        yes_no(i.agents_skill_installed)
    );

    let installed_list: Vec<String> = report
        .harnesses
        .iter()
        .map(|h| {
            format!(
                "{}={}",
                h.name,
                if h.installed_path.is_some() {
                    "yes"
                } else {
                    "no"
                }
            )
        })
        .collect();
    let _ = writeln!(&mut out, "  harnesses:       {}", installed_list.join(" "));

    if !report.submodules.is_empty() {
        for sub in &report.submodules {
            let sha = sub
                .head_sha
                .as_deref()
                .and_then(|s| s.get(..12))
                .unwrap_or("uninitialized");
            let _ = writeln!(&mut out, "  submodule:       {} @ {sha}", sub.path);
        }
    }
    out
}

fn yes_no(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

fn mcp_has_server(path: &Path, server_name: &str) -> bool {
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<Value>(&text) else {
        return false;
    };
    val.get("mcpServers")
        .and_then(Value::as_object)
        .is_some_and(|m| m.contains_key(server_name))
}

fn git_head_sha(dir: &Path) -> Option<String> {
    let out = Command::new("git")
        .args(["-C", &dir.to_string_lossy(), "rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let sha = String::from_utf8(out.stdout).ok()?;
    let trimmed = sha.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn detect_repo_root() -> Option<PathBuf> {
    let mut cur = env::current_dir().ok()?;
    for _ in 0..8 {
        if cur.join("vendor/together-skills").is_dir()
            && cur.join("migration-public/latest.json").is_file()
        {
            return Some(cur);
        }
        if !cur.pop() {
            break;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn offline_doctor_reports_corpus_and_never_leaks_secret() {
        let root = env::temp_dir().join(format!("mad-together-doc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let corpus = SkillCorpus::embedded();
        let opts = DoctorOptions {
            home_dir: root.clone(),
            tl_home: root.join(".togetherlink"),
            cli_api_key: Some("tgp_v1_very_secret_should_not_appear".to_owned()),
            cli_gateway_url: None,
            probe_live: false,
            repo_root: None,
        };
        let report = run_doctor(&opts, &corpus);
        assert!(report.api_key_configured);
        assert_eq!(report.api_key_source, Some(KeySource::CliFlag));
        assert_eq!(report.corpus_domain_count, 15);
        assert_eq!(report.validation_errors, 0);
        let rendered = format_doctor_report(&report);
        assert!(!rendered.contains("very_secret_should_not_appear"));
        assert!(rendered.contains("tgp_…[REDACTED]"));
        let _ = fs::remove_dir_all(&root);
    }
}
