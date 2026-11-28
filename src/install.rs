//! Idempotent SHA-256-tracked installer for Antigravity (`agy`), Cursor, Claude Code,
//! Codex CLI, and `~/.agents/skills`.
//!
//! Preserves operator edits cleanly: any file whose SHA-256 differs from the recorded stamp
//! is backed up beside it as `<name>.user-<unix_secs>` before writing the new copy.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::gateway::sha256_hex;
use crate::skills::{SkillCorpus, upstream_cursor_plugin_json};

const STAMP_NAME: &str = ".mad-together-skill.sha256";

/// Supported installation targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InstallTarget {
    Agy,
    Cursor,
    Claude,
    Codex,
    Agents,
    All,
}

impl InstallTarget {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "agy" | "antigravity" => Ok(Self::Agy),
            "cursor" => Ok(Self::Cursor),
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            "agents" => Ok(Self::Agents),
            "all" => Ok(Self::All),
            other => Err(format!(
                "unknown install target {other:?}; expected one of: agy, cursor, claude, codex, agents, all"
            )),
        }
    }
}

/// Summary of one target installation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetInstallReport {
    pub target: String,
    pub skill_dir: String,
    pub files_written: usize,
    pub files_unchanged: usize,
    pub backups_created: usize,
    pub mcp_wired: Option<String>,
    pub plugin_dir: Option<String>,
}

/// Installs the complete progressive-disclosure `together-ai` skill tree (plus MCP & Cursor plugin)
/// for the requested target(s) under `home_dir`.
#[allow(clippy::too_many_lines)]
pub fn install_for_target(
    corpus: &SkillCorpus,
    target: InstallTarget,
    home_dir: &Path,
    mcp_binary: Option<&Path>,
) -> Result<Vec<TargetInstallReport>, String> {
    let targets: &[InstallTarget] = match target {
        InstallTarget::All => &[
            InstallTarget::Agy,
            InstallTarget::Cursor,
            InstallTarget::Claude,
            InstallTarget::Codex,
            InstallTarget::Agents,
        ],
        InstallTarget::Agy => &[InstallTarget::Agy],
        InstallTarget::Cursor => &[InstallTarget::Cursor],
        InstallTarget::Claude => &[InstallTarget::Claude],
        InstallTarget::Codex => &[InstallTarget::Codex],
        InstallTarget::Agents => &[InstallTarget::Agents],
    };

    let mut reports = Vec::with_capacity(targets.len());
    for t in targets {
        match t {
            InstallTarget::Agy => {
                let skill_dir = home_dir.join(".gemini/config/skills/together-ai");
                let stats = sync_skill_tree(corpus, &skill_dir)?;
                let mcp_wired = if let Some(bin) = mcp_binary {
                    let mcp_cfg = home_dir.join(".gemini/antigravity-cli/mcp_config.json");
                    wire_mcp_server(&mcp_cfg, "mad-together", bin)?;
                    Some(mcp_cfg.display().to_string())
                } else {
                    None
                };
                reports.push(TargetInstallReport {
                    target: "agy".to_owned(),
                    skill_dir: skill_dir.display().to_string(),
                    files_written: stats.written,
                    files_unchanged: stats.unchanged,
                    backups_created: stats.backups,
                    mcp_wired,
                    plugin_dir: None,
                });
            }
            InstallTarget::Cursor => {
                let plugin_dir = home_dir.join(".cursor/plugins/together-ai");
                let plugin_stats = stage_cursor_plugin(corpus, &plugin_dir)?;
                let local_link = home_dir.join(".cursor/plugins/local/together-ai");
                ensure_symlink(&plugin_dir, &local_link)?;

                let skill_dir = home_dir.join(".cursor/skills/together-ai");
                let stats = sync_skill_tree(corpus, &skill_dir)?;

                let mcp_wired = if let Some(bin) = mcp_binary {
                    let mcp_cfg = home_dir.join(".cursor/mcp.json");
                    wire_mcp_server(&mcp_cfg, "mad-together", bin)?;
                    Some(mcp_cfg.display().to_string())
                } else {
                    None
                };
                reports.push(TargetInstallReport {
                    target: "cursor".to_owned(),
                    skill_dir: skill_dir.display().to_string(),
                    files_written: stats.written + plugin_stats.written,
                    files_unchanged: stats.unchanged + plugin_stats.unchanged,
                    backups_created: stats.backups + plugin_stats.backups,
                    mcp_wired,
                    plugin_dir: Some(plugin_dir.display().to_string()),
                });
            }
            InstallTarget::Claude => {
                let skill_dir = home_dir.join(".claude/skills/together-ai");
                let stats = sync_skill_tree(corpus, &skill_dir)?;
                reports.push(TargetInstallReport {
                    target: "claude".to_owned(),
                    skill_dir: skill_dir.display().to_string(),
                    files_written: stats.written,
                    files_unchanged: stats.unchanged,
                    backups_created: stats.backups,
                    mcp_wired: None,
                    plugin_dir: None,
                });
            }
            InstallTarget::Codex => {
                let skill_dir = home_dir.join(".codex/skills/together-ai");
                let stats = sync_skill_tree(corpus, &skill_dir)?;
                reports.push(TargetInstallReport {
                    target: "codex".to_owned(),
                    skill_dir: skill_dir.display().to_string(),
                    files_written: stats.written,
                    files_unchanged: stats.unchanged,
                    backups_created: stats.backups,
                    mcp_wired: None,
                    plugin_dir: None,
                });
            }
            InstallTarget::Agents => {
                let skill_dir = home_dir.join(".agents/skills/together-ai");
                let stats = sync_skill_tree(corpus, &skill_dir)?;
                reports.push(TargetInstallReport {
                    target: "agents".to_owned(),
                    skill_dir: skill_dir.display().to_string(),
                    files_written: stats.written,
                    files_unchanged: stats.unchanged,
                    backups_created: stats.backups,
                    mcp_wired: None,
                    plugin_dir: None,
                });
            }
            InstallTarget::All => {}
        }
    }
    Ok(reports)
}

/// Stages a complete Cursor plugin tree (`<plugin_dir>/.cursor-plugin/plugin.json`,
/// `<plugin_dir>/plugin.json`, and `<plugin_dir>/skills/together-ai/**`) suitable for
/// `~/.cursor/plugins/together-ai` or any Cursor plugin staging directory.
pub fn stage_cursor_plugin(corpus: &SkillCorpus, plugin_dir: &Path) -> Result<SyncStats, String> {
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    let plugin_json = upstream_cursor_plugin_json().to_owned();
    files.insert(".cursor-plugin/plugin.json".to_owned(), plugin_json.clone());
    files.insert("plugin.json".to_owned(), plugin_json);
    for (rel, entry) in corpus.files() {
        files.insert(format!("skills/together-ai/{rel}"), entry.content.clone());
    }
    sync_file_map(&files, plugin_dir)
}

/// Statistics from a SHA-256-tracked tree sync.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncStats {
    pub written: usize,
    pub unchanged: usize,
    pub backups: usize,
}

/// Synchronizes the complete `together-ai` skill corpus into `dest_dir` with SHA-256 tracking.
pub fn sync_skill_tree(corpus: &SkillCorpus, dest_dir: &Path) -> Result<SyncStats, String> {
    let mut files = BTreeMap::new();
    for (rel, entry) in corpus.files() {
        files.insert(rel.clone(), entry.content.clone());
    }
    sync_file_map(&files, dest_dir)
}

fn sync_file_map(files: &BTreeMap<String, String>, dest_dir: &Path) -> Result<SyncStats, String> {
    fs::create_dir_all(dest_dir).map_err(|e| format!("{}: {e}", dest_dir.display()))?;
    let stamp_path = dest_dir.join(STAMP_NAME);
    let recorded = read_stamp(&stamp_path);
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());

    let mut stats = SyncStats::default();
    let mut next_stamp = BTreeMap::new();

    for (rel, content) in files {
        let bytes = content.as_bytes();
        let wanted_hash = sha256_hex(bytes);
        next_stamp.insert(rel.clone(), wanted_hash.clone());
        let target = dest_dir.join(rel);

        if let Ok(existing) = fs::read(&target) {
            let current_hash = sha256_hex(&existing);
            if current_hash == wanted_hash {
                stats.unchanged += 1;
                continue;
            }
            if recorded.get(rel).map(String::as_str) != Some(current_hash.as_str()) {
                let file_name = target
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                let backup = target.with_file_name(format!("{file_name}.user-{secs}"));
                write_atomic(&backup, &existing, 0o644)?;
                stats.backups += 1;
            }
        }

        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        write_atomic(&target, bytes, 0o644)?;
        stats.written += 1;
    }

    for (old_rel, old_hash) in &recorded {
        if files.contains_key(old_rel) {
            continue;
        }
        let target = dest_dir.join(old_rel);
        if let Ok(existing) = fs::read(&target)
            && sha256_hex(&existing) == *old_hash
        {
            let _ = fs::remove_file(&target);
        }
    }

    let mut stamp_out = String::new();
    for (rel, hash) in &next_stamp {
        stamp_out.push_str(hash);
        stamp_out.push_str("  ./");
        stamp_out.push_str(rel);
        stamp_out.push('\n');
    }
    write_atomic(&stamp_path, stamp_out.as_bytes(), 0o644)?;
    Ok(stats)
}

/// Wires a stdio MCP server entry into an `agy` (`mcp_config.json`) or `cursor` (`mcp.json`) file.
/// Preserves every existing server entry and leaves a hand-edited entry untouched.
pub fn wire_mcp_server(
    config_path: &Path,
    server_name: &str,
    binary: &Path,
) -> Result<bool, String> {
    let mut doc = match fs::read_to_string(config_path) {
        Ok(text) if !text.trim().is_empty() => {
            let parsed: Value = serde_json::from_str(&text)
                .map_err(|e| format!("{} is not valid JSON: {e}", config_path.display()))?;
            match parsed {
                Value::Object(map) => map,
                _ => return Err(format!("{} must be a JSON object", config_path.display())),
            }
        }
        Ok(_) => Map::new(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Map::new(),
        Err(e) => return Err(format!("{}: {e}", config_path.display())),
    };

    let servers = doc
        .entry("mcpServers".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(servers_obj) = servers.as_object_mut() else {
        return Err(format!(
            "{}: mcpServers is not an object",
            config_path.display()
        ));
    };
    if servers_obj.contains_key(server_name) {
        return Ok(false);
    }
    servers_obj.insert(
        server_name.to_owned(),
        json!({
            "command": binary.to_string_lossy(),
            "args": ["mcp"]
        }),
    );
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(&Value::Object(doc)).map_err(|e| e.to_string())?;
    write_atomic(config_path, format!("{text}\n").as_bytes(), 0o600)?;
    Ok(true)
}

fn ensure_symlink(target: &Path, link: &Path) -> Result<(), String> {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    if fs::symlink_metadata(link).is_ok() {
        return Ok(());
    }
    std::os::unix::fs::symlink(target, link)
        .map_err(|e| format!("symlink {} -> {}: {e}", link.display(), target.display()))
}

fn read_stamp(path: &Path) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let Ok(text) = fs::read_to_string(path) else {
        return map;
    };
    for line in text.lines() {
        if let Some(hash) = line.get(..64)
            && let Some(rel) = line.get(66..)
        {
            let clean = rel.trim_start_matches("./");
            if !clean.is_empty() {
                map.insert(clean.to_owned(), hash.to_owned());
            }
        }
    }
    map
}

fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    let file_name = path
        .file_name()
        .map_or_else(|| "tmp".to_owned(), |n| n.to_string_lossy().into_owned());
    let tmp = path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(mode))
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename {} -> {}: {e}", tmp.display(), path.display())
    })
}

/// Helper for inspecting whether a target's `together-ai` skill is already installed.
pub fn skill_installed_at(path: &Path) -> bool {
    path.join("SKILL.md").is_file()
}

/// Resolves the `mad-together` binary path for MCP registration.
pub fn resolve_self_binary() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("mad-together"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::*;

    #[test]
    fn installs_for_agy_and_cursor_idempotently_and_backs_up_user_edits() {
        let root = std::env::temp_dir().join(format!("mad-together-inst-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let corpus = SkillCorpus::embedded();
        let fake_bin = Path::new("/usr/local/bin/mad-together");

        let reports =
            install_for_target(&corpus, InstallTarget::All, &root, Some(fake_bin)).unwrap();
        assert_eq!(reports.len(), 5);

        let agy_skill = root.join(".gemini/config/skills/together-ai/SKILL.md");
        assert!(agy_skill.is_file());
        assert!(
            root.join(".gemini/config/skills/together-ai/domains/togetherlink.md")
                .is_file()
        );
        let agy_mcp: Value = serde_json::from_str(
            &fs::read_to_string(root.join(".gemini/antigravity-cli/mcp_config.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            agy_mcp["mcpServers"]["mad-together"]["command"],
            "/usr/local/bin/mad-together"
        );

        assert!(
            root.join(".cursor/plugins/together-ai/.cursor-plugin/plugin.json")
                .is_file()
        );
        assert!(
            root.join(".cursor/plugins/local/together-ai/skills/together-ai/SKILL.md")
                .is_file()
        );
        assert!(
            root.join(".cursor/skills/together-ai/domains/togetherlink.md")
                .is_file()
        );
        let cursor_mcp: Value =
            serde_json::from_str(&fs::read_to_string(root.join(".cursor/mcp.json")).unwrap())
                .unwrap();
        assert_eq!(
            cursor_mcp["mcpServers"]["mad-together"]["args"],
            json!(["mcp"])
        );

        let second =
            install_for_target(&corpus, InstallTarget::Agy, &root, Some(fake_bin)).unwrap();
        assert_eq!(second.first().unwrap().files_written, 0);
        assert_eq!(second.first().unwrap().backups_created, 0);

        fs::write(&agy_skill, "operator custom edit\n").unwrap();
        let third = install_for_target(&corpus, InstallTarget::Agy, &root, Some(fake_bin)).unwrap();
        assert_eq!(third.first().unwrap().files_written, 1);
        assert_eq!(third.first().unwrap().backups_created, 1);

        let _ = fs::remove_dir_all(&root);
    }
}
