//! Configuration, secret handling, and URL safety for `mad-together`.
//!
//! Strictly follows `TogetherLink`'s credential precedence rules:
//! 1. `--api-key <KEY>` passed **before** the tool name
//! 2. Saved `~/.togetherlink/config.json` (`togetherApiKey` or `apiKey`)
//! 3. Exported `TOGETHER_API_KEY` environment variable
//!
//! Project `.env` files are **never** loaded.

use std::fmt;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Default hosted `TogetherLink` gateway origin (matches `https://link.together.ai/install`).
pub const DEFAULT_GATEWAY_URL: &str = "https://gateway.togetherlink.dev";

/// Default `TogetherLink` release manifest URL.
pub const DEFAULT_MANIFEST_URL: &str = "https://gateway.togetherlink.dev/latest.json";

/// Default Together AI direct API base URL (SDK 3.x omits trailing `/v1`).
pub const DEFAULT_TOGETHER_API_BASE: &str = "https://api.together.ai";

/// Redacted secret wrapper: never reveals its inner value in `Debug` or `Display`.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }

    /// Masked hint for human diagnostics (never shows more than first 4 chars).
    pub fn masked(&self) -> String {
        let trimmed = self.0.trim();
        if trimmed.len() <= 8 {
            return "[REDACTED]".to_owned();
        }
        let prefix: String = trimmed.chars().take(4).collect();
        format!("{prefix}…[REDACTED]")
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Where the active Together API key came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeySource {
    CliFlag,
    ConfigFile,
    EnvVar,
}

impl KeySource {
    pub const fn label(self) -> &'static str {
        match self {
            Self::CliFlag => "--api-key flag",
            Self::ConfigFile => "~/.togetherlink/config.json",
            Self::EnvVar => "TOGETHER_API_KEY env",
        }
    }
}

/// Resolved API key paired with its source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedKey {
    pub key: Secret,
    pub source: KeySource,
}

/// Stored configuration schema for `~/.togetherlink/config.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub together_api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anthropic_api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub openai_api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl StoredConfig {
    /// Returns the stored Together API key (`togetherApiKey` takes precedence over legacy `apiKey`).
    pub fn together_key(&self) -> Option<Secret> {
        self.together_api_key
            .as_deref()
            .or(self.api_key.as_deref())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(Secret::new)
    }

    pub fn anthropic_key(&self) -> Option<Secret> {
        self.anthropic_api_key
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(Secret::new)
    }

    pub fn openai_key(&self) -> Option<Secret> {
        self.openai_api_key
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(Secret::new)
    }
}

/// Validates a gateway or manifest URL per `TogetherLink`'s `assert_safe_url`:
/// * `https://` with no embedded credentials (`@`) or whitespace
/// * or `http://127.0.0.1`, `http://localhost`, `http://[::1]` (for loopback mocks/tests)
pub fn validate_safe_url(label: &str, raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) || trimmed.contains('@') {
        return Err(format!("refusing unsafe {label}: {raw:?}"));
    }
    if let Some(rest) = trimmed.strip_prefix("https://") {
        let host = rest.split('/').next().unwrap_or("");
        if host.is_empty() {
            return Err(format!("refusing {label} with empty host: {raw:?}"));
        }
        return Ok(trimmed.to_owned());
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        let authority = rest.split('/').next().unwrap_or("");
        let is_loopback = authority == "127.0.0.1"
            || authority.starts_with("127.0.0.1:")
            || authority == "localhost"
            || authority.starts_with("localhost:")
            || authority == "[::1]"
            || authority.starts_with("[::1]:");
        if is_loopback {
            return Ok(trimmed.to_owned());
        }
    }
    Err(format!(
        "refusing insecure {label} (only https:// or loopback http:// allowed): {raw:?}"
    ))
}

/// Resolves the `TogetherLink` state home (`TOGETHERLINK_HOME`, else `$HOME/.togetherlink`).
pub fn togetherlink_home(env_lookup: &impl Fn(&str) -> Option<String>) -> PathBuf {
    if let Some(custom) = env_lookup("TOGETHERLINK_HOME").filter(|v| !v.trim().is_empty()) {
        return PathBuf::from(custom);
    }
    if let Some(home) = env_lookup("HOME").filter(|v| !v.trim().is_empty()) {
        return PathBuf::from(home).join(".togetherlink");
    }
    PathBuf::from("/tmp/.togetherlink")
}

/// Path to `~/.togetherlink/config.json`.
pub fn config_path(tl_home: &Path) -> PathBuf {
    tl_home.join("config.json")
}

/// Reads `~/.togetherlink/config.json` when present.
pub fn load_config(tl_home: &Path) -> Result<StoredConfig, String> {
    let path = config_path(tl_home);
    match fs::read_to_string(&path) {
        Ok(text) => {
            if text.trim().is_empty() {
                return Ok(StoredConfig::default());
            }
            serde_json::from_str::<StoredConfig>(&text)
                .map_err(|error| format!("invalid JSON in {}: {error}", path.display()))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(StoredConfig::default()),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

/// Writes `~/.togetherlink/config.json` atomically with mode `0600` (directory `0700`),
/// removing retired keys such as `exaApiKey`.
pub fn save_config(tl_home: &Path, config: &StoredConfig) -> Result<PathBuf, String> {
    fs::create_dir_all(tl_home).map_err(|e| format!("{}: {e}", tl_home.display()))?;
    fs::set_permissions(tl_home, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("{}: {e}", tl_home.display()))?;

    let mut clean = config.clone();
    clean.extra.remove("exaApiKey");

    let serialized = serde_json::to_string_pretty(&clean)
        .map_err(|e| format!("failed to serialize config: {e}"))?;
    let dest = config_path(tl_home);
    let tmp = tl_home.join(format!(".config.json.{}.tmp", std::process::id()));
    fs::write(&tmp, format!("{serialized}\n")).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, &dest).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename {} -> {}: {e}", tmp.display(), dest.display())
    })?;
    Ok(dest)
}

/// Resolves the Together API key in exact `TogetherLink` precedence order:
/// `--api-key` -> `~/.togetherlink/config.json` -> `TOGETHER_API_KEY`.
/// Project `.env` files are deliberately never consulted.
pub fn resolve_together_key(
    cli_api_key: Option<&str>,
    stored: &StoredConfig,
    env_lookup: &impl Fn(&str) -> Option<String>,
) -> Option<ResolvedKey> {
    if let Some(cli) = cli_api_key.map(str::trim).filter(|v| !v.is_empty()) {
        return Some(ResolvedKey {
            key: Secret::new(cli),
            source: KeySource::CliFlag,
        });
    }
    if let Some(key) = stored.together_key() {
        return Some(ResolvedKey {
            key,
            source: KeySource::ConfigFile,
        });
    }
    if let Some(env_key) = env_lookup("TOGETHER_API_KEY")
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return Some(ResolvedKey {
            key: Secret::new(env_key),
            source: KeySource::EnvVar,
        });
    }
    None
}

/// Resolves the gateway URL: CLI flag -> `TOGETHERLINK_GATEWAY_URL` -> `~/.togetherlink/.gateway-url` -> default.
pub fn resolve_gateway_url(
    cli_override: Option<&str>,
    tl_home: &Path,
    env_lookup: &impl Fn(&str) -> Option<String>,
) -> Result<String, String> {
    if let Some(raw) = cli_override.map(str::trim).filter(|v| !v.is_empty()) {
        return validate_safe_url("gateway URL", raw);
    }
    if let Some(raw) = env_lookup("TOGETHERLINK_GATEWAY_URL")
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return validate_safe_url("TOGETHERLINK_GATEWAY_URL", raw);
    }
    let file = tl_home.join(".gateway-url");
    if let Ok(raw) = fs::read_to_string(&file) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return validate_safe_url(".gateway-url", trimmed);
        }
    }
    validate_safe_url("default gateway URL", DEFAULT_GATEWAY_URL)
}

/// Resolves the update manifest URL: `TOGETHERLINK_MANIFEST_URL` -> `~/.togetherlink/.update-manifest-url` -> default.
pub fn resolve_manifest_url(
    tl_home: &Path,
    env_lookup: &impl Fn(&str) -> Option<String>,
) -> Result<String, String> {
    if let Some(raw) = env_lookup("TOGETHERLINK_MANIFEST_URL")
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return validate_safe_url("TOGETHERLINK_MANIFEST_URL", raw);
    }
    let file = tl_home.join(".update-manifest-url");
    if let Ok(raw) = fs::read_to_string(&file) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return validate_safe_url(".update-manifest-url", trimmed);
        }
    }
    validate_safe_url("default manifest URL", DEFAULT_MANIFEST_URL)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn key_precedence_matches_togetherlink_rules_and_ignores_project_dotenv() {
        let root = std::env::temp_dir().join(format!("mad-together-cfg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join(".env"),
            "TOGETHER_API_KEY=from-dotenv-must-not-load\n",
        )
        .unwrap();

        let env_present = |name: &str| {
            if name == "TOGETHER_API_KEY" {
                Some("env-key-12345".to_owned())
            } else {
                None
            }
        };
        let env_empty = |_: &str| None;

        let empty_cfg = StoredConfig::default();
        assert!(resolve_together_key(None, &empty_cfg, &env_empty).is_none());

        let from_env = resolve_together_key(None, &empty_cfg, &env_present).unwrap();
        assert_eq!(from_env.source, KeySource::EnvVar);
        assert_eq!(from_env.key.expose(), "env-key-12345");

        let saved_cfg = StoredConfig {
            together_api_key: Some("saved-key-67890".to_owned()),
            ..StoredConfig::default()
        };
        let from_cfg = resolve_together_key(None, &saved_cfg, &env_present).unwrap();
        assert_eq!(from_cfg.source, KeySource::ConfigFile);
        assert_eq!(from_cfg.key.expose(), "saved-key-67890");

        let from_cli =
            resolve_together_key(Some("cli-key-abcde"), &saved_cfg, &env_present).unwrap();
        assert_eq!(from_cli.source, KeySource::CliFlag);
        assert_eq!(from_cli.key.expose(), "cli-key-abcde");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn secret_never_prints_raw_value() {
        let secret = Secret::new("tgp_v1_super_secret_token_9999");
        assert_eq!(format!("{secret:?}"), "[REDACTED]");
        assert_eq!(format!("{secret}"), "[REDACTED]");
        assert!(!secret.masked().contains("super_secret"));
    }

    #[test]
    fn save_config_enforces_0600_and_removes_retired_exa_key() {
        let root = std::env::temp_dir().join(format!("mad-together-save-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mut extra = Map::new();
        extra.insert("exaApiKey".to_owned(), Value::String("old".to_owned()));
        let cfg = StoredConfig {
            together_api_key: Some("tgp_v1_example".to_owned()),
            anthropic_api_key: Some("sk-ant-example".to_owned()),
            extra,
            ..StoredConfig::default()
        };
        let path = save_config(&root, &cfg).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let reloaded = load_config(&root).unwrap();
        assert_eq!(reloaded.together_key().unwrap().expose(), "tgp_v1_example");
        assert_eq!(reloaded.anthropic_key().unwrap().expose(), "sk-ant-example");
        assert!(!reloaded.extra.contains_key("exaApiKey"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn url_validation_matches_upstream_guard() {
        assert_eq!(
            validate_safe_url("gateway", "https://gateway.togetherlink.dev/").unwrap(),
            "https://gateway.togetherlink.dev"
        );
        assert_eq!(
            validate_safe_url("gateway", "http://127.0.0.1:18080/").unwrap(),
            "http://127.0.0.1:18080"
        );
        assert!(validate_safe_url("gateway", "http://evil.example").is_err());
        assert!(
            validate_safe_url("gateway", "https://user:pass@gateway.togetherlink.dev").is_err()
        );
        assert!(validate_safe_url("gateway", "javascript:alert(1)").is_err());
    }
}
