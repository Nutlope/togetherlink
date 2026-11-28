//! Pure-Rust validator implementing every check of upstream
//! `vendor/together-skills/scripts/quick_validate.py` and `quality_check.py`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::skills::SkillCorpus;

const ALLOWED_FRONTMATTER_KEYS: [&str; 6] = [
    "name",
    "description",
    "license",
    "allowed-tools",
    "metadata",
    "compatibility",
];

const FORBIDDEN_SKILL_DOCS: [&str; 3] = ["README.md", "CHANGELOG.md", "INSTALLATION_GUIDE.md"];

/// Outcome of running [`validate_corpus`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationReport {
    pub source: String,
    pub file_count: usize,
    pub domain_count: usize,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

impl ValidationReport {
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Validates a `together-ai` skill corpus against Agent Skills spec and Together AI quality rules.
#[allow(clippy::too_many_lines)]
pub fn validate_corpus(corpus: &SkillCorpus) -> ValidationReport {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let domains = corpus.domains();

    let Ok(skill_md) = corpus.read_file("SKILL.md") else {
        errors.push("SKILL.md not found".to_owned());
        return ValidationReport {
            source: corpus.source_label().to_owned(),
            file_count: corpus.file_count(),
            domain_count: domains.len(),
            errors,
            warnings,
        };
    };

    if skill_md.line_count > 500 {
        warnings.push(format!(
            "SKILL.md has {} lines (target <= 500 for lean progressive disclosure)",
            skill_md.line_count
        ));
    }

    let (fm, body) = parse_frontmatter(&skill_md.content);
    if fm.is_empty() {
        errors.push("SKILL.md: missing or invalid YAML frontmatter".to_owned());
    } else {
        match fm.get("name").map(String::as_str) {
            None | Some("") => errors.push("SKILL.md: missing 'name' in frontmatter".to_owned()),
            Some(name) => {
                if name.len() > 64 {
                    errors.push(format!("SKILL.md: name exceeds 64 chars ({})", name.len()));
                }
                if !is_kebab_case(name) {
                    errors.push(format!("SKILL.md: name '{name}' is not kebab-case"));
                }
                if name != "together-ai" {
                    errors.push(format!(
                        "SKILL.md: expected name 'together-ai', got '{name}'"
                    ));
                }
            }
        }

        match fm.get("description").map(String::as_str) {
            None | Some("") => {
                errors.push("SKILL.md: missing 'description' in frontmatter".to_owned());
            }
            Some(desc) => {
                if desc.len() > 1024 {
                    errors.push(format!(
                        "SKILL.md: description exceeds 1024 chars ({})",
                        desc.len()
                    ));
                }
                if desc.contains('<') || desc.contains('>') {
                    errors.push(
                        "SKILL.md: description must not contain angle brackets (< or >)".to_owned(),
                    );
                }
            }
        }

        for key in fm.keys() {
            if !ALLOWED_FRONTMATTER_KEYS.contains(&key.as_str()) {
                errors.push(format!("SKILL.md: disallowed frontmatter key '{key}'"));
            }
        }
    }

    for doc in FORBIDDEN_SKILL_DOCS {
        if corpus.files().contains_key(doc) {
            errors.push(format!("forbidden extraneous doc inside skill dir: {doc}"));
        }
    }

    match corpus.read_file("agents/openai.yaml") {
        Ok(entry) => {
            if !entry.content.contains("$together-ai") {
                warnings.push(
                    "agents/openai.yaml: default_prompt should mention $together-ai".to_owned(),
                );
            }
        }
        Err(_) => warnings.push("missing agents/openai.yaml".to_owned()),
    }

    let mut check_sources: Vec<(&str, &str)> = vec![("SKILL.md", body)];
    for (rel, entry) in corpus.files() {
        if rel.starts_with("domains/") && has_md_extension(rel) {
            check_sources.push((rel.as_str(), entry.content.as_str()));
        }
    }

    for (source_path, text) in check_sources {
        if text.contains("](../references/")
            || text.contains("](../scripts/")
            || text.contains("](../domains/")
        {
            errors.push(format!(
                "{source_path}: uses relative '../' link instead of skill-root-relative path"
            ));
        }
        for target in extract_skill_links(text) {
            if !corpus.files().contains_key(&target) {
                errors.push(format!(
                    "{source_path}: referenced file not found: {target}"
                ));
            }
        }
        if source_path.starts_with("domains/") {
            check_open_next_line_counts(source_path, text, corpus, &mut warnings);
        }
    }

    for (rel, entry) in corpus.files() {
        if rel.starts_with("references/")
            && has_md_extension(rel)
            && entry.line_count > 100
            && !entry.content.contains("## Contents")
        {
            warnings.push(format!(
                "{rel}: {} lines without a '## Contents' section",
                entry.line_count
            ));
        }
    }

    ValidationReport {
        source: corpus.source_label().to_owned(),
        file_count: corpus.file_count(),
        domain_count: domains.len(),
        errors,
        warnings,
    }
}

/// Parses minimal YAML frontmatter delimited by `---`.
pub fn parse_frontmatter(text: &str) -> (BTreeMap<String, String>, &str) {
    let mut map = BTreeMap::new();
    let Some(after_open) = text.strip_prefix("---") else {
        return (map, text);
    };
    let Some(end_idx) = after_open.find("\n---") else {
        return (map, text);
    };
    let fm_block = after_open.get(..end_idx).unwrap_or("");
    let body = after_open.get(end_idx + 4..).unwrap_or("");
    for line in fm_block.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((key, val)) = trimmed.split_once(':') {
            let k = key.trim().to_owned();
            let v = val.trim().trim_matches('"').trim_matches('\'').to_owned();
            map.insert(k, v);
        }
    }
    (map, body)
}

fn has_md_extension(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}

fn is_kebab_case(value: &str) -> bool {
    let mut prev_hyphen = false;
    for (idx, ch) in value.chars().enumerate() {
        if idx == 0 {
            if !ch.is_ascii_lowercase() {
                return false;
            }
            continue;
        }
        if ch == '-' {
            if prev_hyphen || idx + 1 == value.len() {
                return false;
            }
            prev_hyphen = true;
        } else if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            prev_hyphen = false;
        } else {
            return false;
        }
    }
    !value.is_empty()
}

fn extract_skill_links(text: &str) -> Vec<String> {
    let mut targets = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find("](") {
        let after = rest.get(pos + 2..).unwrap_or("");
        if let Some(close) = after.find(')') {
            let raw = after.get(..close).unwrap_or("").trim();
            let clean = raw.split('#').next().unwrap_or("").trim();
            if (clean.starts_with("references/")
                || clean.starts_with("scripts/")
                || clean.starts_with("domains/"))
                && !clean.ends_with('/')
            {
                targets.push(clean.to_owned());
            }
            rest = after.get(close + 1..).unwrap_or("");
        } else {
            break;
        }
    }
    targets
}

fn check_open_next_line_counts(
    source_path: &str,
    text: &str,
    corpus: &SkillCorpus,
    warnings: &mut Vec<String>,
) {
    let mut in_open_next = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("## Open next") {
            in_open_next = true;
            continue;
        }
        if in_open_next && trimmed.starts_with("## ") {
            break;
        }
        if !in_open_next || !trimmed.starts_with('|') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('|').map(str::trim).collect();
        let Some(file_col) = cols.get(1) else {
            continue;
        };
        let Some(lines_col) = cols.get(2) else {
            continue;
        };
        let Ok(stated) = lines_col.parse::<usize>() else {
            continue;
        };
        if stated == 0 {
            continue;
        }
        if let Some(target) = extract_skill_links(file_col).into_iter().next()
            && let Ok(entry) = corpus.read_file(&target)
        {
            let diff = entry.line_count.abs_diff(stated);
            if diff * 4 > stated {
                warnings.push(format!(
                    "{source_path}: Open next line count for {target} drifted (stated {stated}, actual {})",
                    entry.line_count
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn embedded_upstream_skills_validate_with_zero_errors() {
        let corpus = SkillCorpus::embedded();
        let report = validate_corpus(&corpus);
        assert!(
            report.is_ok(),
            "upstream together-ai skill failed validation: {:?}",
            report.errors
        );
        assert_eq!(report.domain_count, 15);
    }

    #[test]
    fn kebab_case_and_frontmatter_validation_work() {
        assert!(is_kebab_case("together-ai"));
        assert!(is_kebab_case("a1-b2"));
        assert!(!is_kebab_case("Together-AI"));
        assert!(!is_kebab_case("bad--name"));
        assert!(!is_kebab_case("-leading"));
        assert!(!is_kebab_case("trailing-"));
    }
}
