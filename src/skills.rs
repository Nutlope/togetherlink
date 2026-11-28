//! Progressive-disclosure `together-ai` skills engine backed directly by the
//! `vendor/together-skills` submodule (embedded at compile time by `build.rs`,
//! with optional runtime override via `MAD_TOGETHER_SKILLS_DIR`).
//!
//! Four progressive-disclosure levels (per `togethercomputer/skills/AGENTS.md`):
//! 1. Frontmatter `description` (always loaded)
//! 2. `SKILL.md` router body
//! 3. `domains/<area>.md` domain guides (15 areas)
//! 4. `references/<area>/*.md` and `scripts/<area>/*` (on-demand deep detail)

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

include!(concat!(env!("OUT_DIR"), "/embedded_skills.rs"));

/// Summary of one of the 15 Together AI domain guides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainInfo {
    pub slug: String,
    pub path: String,
    pub title: String,
    pub summary: String,
    pub line_count: usize,
    pub references: Vec<String>,
    pub scripts: Vec<String>,
}

/// Result returned by [`SkillCorpus::route`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteMatch {
    pub domain: String,
    pub path: String,
    pub score: f64,
    pub reason: String,
    pub open_next: Vec<String>,
}

/// One file in the skill tree (either embedded or loaded from a runtime directory).
#[derive(Debug, Clone)]
pub struct SkillEntry {
    pub rel_path: String,
    pub sha256: String,
    pub line_count: usize,
    pub content: String,
}

/// Loaded `together-ai` skill corpus.
#[derive(Debug, Clone)]
pub struct SkillCorpus {
    source_label: String,
    files: BTreeMap<String, SkillEntry>,
}

impl SkillCorpus {
    /// Loads the embedded corpus compiled from `vendor/together-skills/skills/together-ai`.
    pub fn embedded() -> Self {
        let mut files = BTreeMap::new();
        for f in EMBEDDED_SKILL_FILES {
            files.insert(
                f.rel_path.to_owned(),
                SkillEntry {
                    rel_path: f.rel_path.to_owned(),
                    sha256: f.sha256.to_owned(),
                    line_count: f.line_count,
                    content: f.content.to_owned(),
                },
            );
        }
        Self {
            source_label: "embedded (vendor/together-skills)".to_owned(),
            files,
        }
    }

    /// Loads from `MAD_TOGETHER_SKILLS_DIR` if set, otherwise returns [`Self::embedded`].
    pub fn load_default() -> Result<Self, String> {
        if let Ok(override_dir) = std::env::var("MAD_TOGETHER_SKILLS_DIR") {
            let trimmed = override_dir.trim();
            if !trimmed.is_empty() {
                return Self::from_dir(Path::new(trimmed));
            }
        }
        Ok(Self::embedded())
    }

    /// Loads a `together-ai` skill directory from disk (useful after editing or updating the submodule).
    pub fn from_dir(root: &Path) -> Result<Self, String> {
        let skill_root = if root.join("SKILL.md").is_file() {
            root.to_path_buf()
        } else if root.join("skills/together-ai/SKILL.md").is_file() {
            root.join("skills/together-ai")
        } else {
            return Err(format!("no SKILL.md found under {}", root.display()));
        };

        let mut files = BTreeMap::new();
        walk_dir(&skill_root, &skill_root, &mut files)?;
        Ok(Self {
            source_label: skill_root.display().to_string(),
            files,
        })
    }

    pub fn source_label(&self) -> &str {
        &self.source_label
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    pub fn files(&self) -> &BTreeMap<String, SkillEntry> {
        &self.files
    }

    /// Reads a relative file inside `skills/together-ai/` with strict path-traversal containment.
    pub fn read_file(&self, rel: &str) -> Result<&SkillEntry, String> {
        let normalized = sanitize_rel_path(rel)?;
        self.files
            .get(&normalized)
            .ok_or_else(|| format!("skill file not found: {normalized}"))
    }

    /// Reads Level 2 router `SKILL.md`.
    pub fn router_md(&self) -> Result<&str, String> {
        Ok(&self.read_file("SKILL.md")?.content)
    }

    /// Reads Level 3 domain guide `domains/<slug>.md` (accepts `togetherlink`, `togetherlink.md`, or `domains/togetherlink.md`).
    pub fn read_domain(&self, area: &str) -> Result<&SkillEntry, String> {
        let slug = normalize_domain_slug(area);
        self.read_file(&format!("domains/{slug}.md"))
    }

    /// Reads Level 4 reference file `references/<path>` (accepts `togetherlink/cli-reference.md` or `references/togetherlink/cli-reference.md`).
    pub fn read_reference(&self, path: &str) -> Result<&SkillEntry, String> {
        let trimmed = path.trim().trim_start_matches("./");
        let full = if trimmed.starts_with("references/") {
            trimmed.to_owned()
        } else {
            format!("references/{trimmed}")
        };
        self.read_file(&full)
    }

    /// Reads Level 4 script file `scripts/<path>` (accepts `images/generate_image.py` or `scripts/images/generate_image.py`).
    pub fn read_script(&self, path: &str) -> Result<&SkillEntry, String> {
        let trimmed = path.trim().trim_start_matches("./");
        let full = if trimmed.starts_with("scripts/") {
            trimmed.to_owned()
        } else {
            format!("scripts/{trimmed}")
        };
        self.read_file(&full)
    }

    /// Lists all domain guides with their summaries, references, and scripts.
    pub fn domains(&self) -> Vec<DomainInfo> {
        let mut domains = Vec::new();
        for (rel, entry) in &self.files {
            let Some(rest) = rel.strip_prefix("domains/") else {
                continue;
            };
            let Some(slug) = rest.strip_suffix(".md") else {
                continue;
            };
            let title = entry
                .content
                .lines()
                .find_map(|l| l.strip_prefix("# "))
                .unwrap_or(slug)
                .trim()
                .to_owned();
            let summary = first_paragraph(&entry.content);
            let ref_prefix = format!("references/{slug}/");
            let script_prefix = format!("scripts/{slug}/");
            let references = self
                .files
                .keys()
                .filter(|k| k.starts_with(&ref_prefix))
                .cloned()
                .collect();
            let scripts = self
                .files
                .keys()
                .filter(|k| k.starts_with(&script_prefix))
                .cloned()
                .collect();
            domains.push(DomainInfo {
                slug: slug.to_owned(),
                path: rel.clone(),
                title,
                summary,
                line_count: entry.line_count,
                references,
                scripts,
            });
        }
        domains
    }

    /// Progressive-disclosure router mapping a user query to the best matching Together AI domain(s).
    /// Calibrated to honor `SKILL.md`'s exact `Close calls` boundaries and literal command triggers.
    pub fn route(&self, query: &str, top_k: usize) -> Vec<RouteMatch> {
        let q_lower = query.to_ascii_lowercase();
        let tokens = tokenize(&q_lower);
        let domains = self.domains();

        let mut scored: Vec<RouteMatch> = Vec::with_capacity(domains.len());
        for domain in &domains {
            let (score, reason) = score_domain(&domain.slug, &q_lower, &tokens, &domain.summary);
            let mut open_next = domain.references.clone();
            open_next.extend(domain.scripts.iter().take(4).cloned());
            scored.push(RouteMatch {
                domain: domain.slug.clone(),
                path: domain.path.clone(),
                score,
                reason,
                open_next,
            });
        }

        scored.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.domain.cmp(&b.domain))
        });
        scored.truncate(top_k.max(1));
        scored
    }
}

/// Returns the embedded upstream `.cursor-plugin/plugin.json`.
pub const fn upstream_cursor_plugin_json() -> &'static str {
    UPSTREAM_CURSOR_PLUGIN_JSON
}

/// Returns the embedded `migration-public/latest.json`.
pub const fn upstream_migration_json() -> &'static str {
    UPSTREAM_MIGRATION_JSON
}

/// Returns the embedded upstream `quality/routing-evals/together-ai.json`.
pub const fn upstream_routing_evals_json() -> &'static str {
    UPSTREAM_ROUTING_EVALS_JSON
}

/// Sanitizes a skill-relative path, rejecting traversal (`..`), absolute paths, backslashes, or NULs.
pub fn sanitize_rel_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_start_matches("./");
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
    {
        return Err(format!("invalid relative skill path: {raw:?}"));
    }
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(format!("path traversal or empty segment rejected: {raw:?}"));
        }
    }
    Ok(trimmed.to_owned())
}

fn normalize_domain_slug(raw: &str) -> String {
    raw.trim()
        .trim_start_matches("./")
        .trim_start_matches("domains/")
        .trim_end_matches(".md")
        .to_ascii_lowercase()
}

fn walk_dir(root: &Path, dir: &Path, out: &mut BTreeMap<String, SkillEntry>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            walk_dir(root, &path, out)?;
        } else if ft.is_file()
            && let Ok(rel) = path.strip_prefix(root)
            && let Some(rel_str) = rel.to_str()
        {
            let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let content = String::from_utf8(bytes.clone())
                .map_err(|e| format!("non-UTF-8 file {}: {e}", path.display()))?;
            let sha256 = crate::gateway::sha256_hex(&bytes);
            let line_count = content.lines().count();
            let key = rel_str.replace('\\', "/");
            out.insert(
                key.clone(),
                SkillEntry {
                    rel_path: key,
                    sha256,
                    line_count,
                    content,
                },
            );
        }
    }
    Ok(())
}

fn first_paragraph(md: &str) -> String {
    let mut lines = Vec::new();
    let mut started = false;
    for line in md.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') || trimmed.is_empty() {
            if started {
                break;
            }
            continue;
        }
        started = true;
        lines.push(trimmed);
    }
    lines.join(" ")
}

fn tokenize(lower: &str) -> BTreeSet<String> {
    lower
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_' && c != '.')
        .filter(|t| t.len() >= 2)
        .map(ToOwned::to_owned)
        .collect()
}

fn has_any(text: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|p| text.contains(p))
}

fn count_hits(text: &str, phrases: &[&str]) -> usize {
    phrases.iter().filter(|p| text.contains(**p)).count()
}

fn usize_to_f64(n: usize) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

/// Domain-specific deterministic router respecting `SKILL.md`'s routing table and `Close calls`.
#[allow(clippy::too_many_lines)]
fn score_domain(slug: &str, q: &str, tokens: &BTreeSet<String>, summary: &str) -> (f64, String) {
    let mut score = 0.0_f64;
    let mut reasons: Vec<&'static str> = Vec::new();

    if q.contains(slug) {
        score += 4.0;
        reasons.push("slug-match");
    }
    let summary_lower = summary.to_ascii_lowercase();
    let summary_tokens = tokenize(&summary_lower);
    let overlap = tokens.intersection(&summary_tokens).count();
    score += usize_to_f64(overlap) * 0.25;

    match slug {
        "togetherlink" => {
            let exact = [
                "togetherlink",
                "tlink",
                "tclaude",
                "tcodex",
                "topencode",
                "tpi",
                "tclaude-desktop",
                "claude-desktop",
                "chatgpt desktop",
                "claude code",
                "codex cli",
                "opencode",
                "pi code",
                "auto router",
                "total_cost_usd",
            ];
            let hits = count_hits(q, &exact);
            if hits > 0 {
                score += 25.0 + usize_to_f64(hits) * 6.0;
                reasons.push("togetherlink-literal");
            }
            if has_any(
                q,
                &[
                    "/model",
                    "sonnet",
                    "haiku",
                    "claude opus",
                    "glm 5.3",
                    "kimi k3",
                    "anthropic api key",
                ],
            ) && has_any(
                q,
                &[
                    "togetherlink",
                    "tclaude",
                    "session",
                    "tier",
                    "router",
                    "pin",
                    "claude",
                ],
            ) {
                score += 12.0;
                reasons.push("togetherlink-tier-routing");
            }
        }
        "audio" => {
            let hits = count_hits(
                q,
                &[
                    "text-to-speech",
                    "speech-to-text",
                    "tts",
                    "stt",
                    "transcribe",
                    "transcription",
                    "diarization",
                    "word timestamps",
                    "pcm",
                    "microphone",
                    "audio",
                    "realtime captions",
                    "meeting recording",
                    "who said what",
                ],
            );
            if hits > 0 {
                score += 14.0 + usize_to_f64(hits) * 5.0;
                reasons.push("audio-speech");
            }
        }
        "batch-inference" => {
            let hits = count_hits(
                q,
                &[
                    "batch api",
                    "batch job",
                    "batches.create",
                    "jsonl",
                    "overnight",
                    "bulk",
                    "asynchronously",
                    "latency does not matter",
                    "nobody is waiting",
                    "make it cheap",
                    "cheapest way",
                ],
            );
            if hits > 0 {
                score += 14.0 + usize_to_f64(hits) * 6.0;
                reasons.push("batch-offline");
            }
            if has_any(
                q,
                &[
                    "progress bar",
                    "latency matters",
                    "user is watching",
                    "streaming",
                ],
            ) {
                score -= 18.0;
            }
        }
        "chat-completions" => {
            let hits = count_hits(
                q,
                &[
                    "chat completions",
                    "chat endpoint",
                    "chatbot",
                    "tool calling",
                    "tool-calling",
                    "structured json",
                    "strict json schema",
                    "reasoning mode",
                    "server-sent streaming",
                    "streaming",
                    "progress bar",
                    "latency matters",
                    "python sdk",
                ],
            );
            if hits > 0 {
                score += 12.0 + usize_to_f64(hits) * 5.0;
                reasons.push("chat-completions");
            }
            if has_any(
                q,
                &[
                    "audio",
                    "pcm",
                    "microphone",
                    "text-to-speech",
                    "video",
                    "batch job",
                    "jsonl",
                    "togetherlink",
                ],
            ) {
                score -= 10.0;
            }
        }
        "dedicated-containers" => {
            let hits = count_hits(
                q,
                &[
                    "sprocket",
                    "jig",
                    "container worker",
                    "dedicated container",
                    "custom docker",
                    "custom image container",
                    "own runtime",
                    "queue jobs",
                    "queue client",
                    "dockerized",
                    "pyproject.toml",
                ],
            );
            if hits > 0 {
                score += 16.0 + usize_to_f64(hits) * 6.0;
                reasons.push("dedicated-containers");
            }
            if has_any(
                q,
                &["no custom docker image", "stock llama", "sandbox snapshot"],
            ) {
                score -= 18.0;
            }
        }
        "dedicated-model-inference" => {
            let hits = count_hits(
                q,
                &[
                    "dedicated endpoint",
                    "single-tenant endpoint",
                    "reserved gpus",
                    "tg endpoints",
                    "client.endpoints",
                    "autoscale",
                    "autoscaling",
                    "upload a custom hugging face model",
                    "serve a stock llama",
                    "no custom docker image",
                    "host the resulting model",
                    "traffic split",
                ],
            );
            if hits > 0 {
                score += 16.0 + usize_to_f64(hits) * 6.0;
                reasons.push("dedicated-model-inference");
            }
        }
        "embeddings" => {
            let hits = count_hits(
                q,
                &[
                    "embedding",
                    "embeddings",
                    "rerank",
                    "reranks",
                    "reranking",
                    "cosine similarity",
                    "pinecone",
                    "vectors",
                    "semantic search",
                    "retrieval pipeline",
                    "embeds the query",
                    "retrieve the right passage",
                ],
            );
            if hits > 0 {
                score += 16.0 + usize_to_f64(hits) * 6.0;
                reasons.push("embeddings-rag");
            }
        }
        "evaluations" => {
            let hits = count_hits(
                q,
                &[
                    "evaluation job",
                    "evaluation results",
                    "judge model",
                    "evals.create",
                    "score model responses",
                    "classify evaluation",
                    "compare two answer",
                    "which of two model outputs is better",
                    "llm-as-a-judge",
                ],
            );
            if hits > 0 {
                score += 16.0 + usize_to_f64(hits) * 6.0;
                reasons.push("evaluations-judge");
            }
        }
        "fine-tuning" => {
            let hits = count_hits(
                q,
                &[
                    "fine-tune",
                    "fine-tuning",
                    "lora",
                    "dpo",
                    "sft",
                    "preference pairs",
                    "training data",
                    "labelled examples",
                    "labeled examples",
                    "adapt the model",
                ],
            );
            if hits > 0 {
                score += 14.0 + usize_to_f64(hits) * 5.0;
                reasons.push("fine-tuning");
            }
            if has_any(q, &["image generation", "portrait", "flux"]) {
                score -= 18.0;
            }
            if has_any(
                q,
                &[
                    "finished a together fine-tune",
                    "host the resulting model",
                    "single-tenant endpoint",
                ],
            ) {
                score -= 18.0;
            }
        }
        "gpu-clusters" => {
            let hits = count_hits(
                q,
                &[
                    "gpu cluster",
                    "h100",
                    "h200",
                    "b200",
                    "slurm",
                    "tcloud",
                    "shared storage",
                    "kube credentials",
                    "gpu health",
                    "cluster regions",
                    "cheapest on-demand",
                    "provision the kubernetes gpu cluster",
                    "wire up kubectl",
                ],
            );
            if hits > 0 {
                score += 15.0 + usize_to_f64(hits) * 5.5;
                reasons.push("gpu-clusters");
            }
            if has_any(
                q,
                &[
                    "kueue",
                    "clusterqueue",
                    "localqueue",
                    "volcano",
                    "vcjob",
                    "gang-scheduled",
                    "all pods scheduled together",
                ],
            ) {
                score -= 14.0;
            }
        }
        "images" => {
            let hits = count_hits(
                q,
                &[
                    "flux",
                    "kontext",
                    "product hero image",
                    "still product shot",
                    "no motion",
                    "edit an uploaded image",
                    "image generation",
                    "stylized portrait",
                    "save it locally as png",
                    "generate a flux image",
                ],
            );
            if hits > 0 {
                score += 15.0 + usize_to_f64(hits) * 6.0;
                reasons.push("images-still");
            }
            if has_any(
                q,
                &[
                    "dockerized flux",
                    "jig",
                    "sprocket",
                    "togetherlink",
                    "animate",
                    "video",
                    "five-second",
                ],
            ) {
                score -= 18.0;
            }
        }
        "kueue" => {
            let hits = count_hits(
                q,
                &[
                    "kueue",
                    "clusterqueue",
                    "resourceflavor",
                    "localqueue",
                    "queued job",
                    "gate gpu jobs on quota",
                    "queue until capacity",
                    "gpu allocation frees up",
                    "admit jobs only when quota",
                    "suspend the rest",
                ],
            );
            if hits > 0 {
                score += 18.0 + usize_to_f64(hits) * 6.0;
                reasons.push("kueue-quota");
            }
        }
        "sandboxes" => {
            let hits = count_hits(
                q,
                &[
                    "sandbox",
                    "together-sandbox",
                    "code_interpreter",
                    "run python remotely",
                    "execute it in a together sandbox",
                    "session reuse",
                    "sandbox snapshot",
                    "model-generated code",
                    "python the model wrote",
                    "matplotlib chart",
                    "resulting chart",
                ],
            );
            if hits > 0 {
                score += 16.0 + usize_to_f64(hits) * 6.0;
                reasons.push("sandboxes-exec");
            }
        }
        "video" => {
            let hits = count_hits(
                q,
                &[
                    "video",
                    "text-to-video",
                    "image-to-video",
                    "mp4",
                    "animate",
                    "first-frame",
                    "keyframe",
                    "veo",
                    "kling",
                    "pixverse",
                    "five-second",
                    "finished clip",
                ],
            );
            if hits > 0 {
                score += 16.0 + usize_to_f64(hits) * 6.0;
                reasons.push("video-motion");
            }
            if has_any(q, &["no motion", "still product shot"]) {
                score -= 18.0;
            }
        }
        "volcano" => {
            let hits = count_hits(
                q,
                &[
                    "volcano",
                    "vcjob",
                    "gang-scheduled",
                    "gang scheduling",
                    "minavailable",
                    "all pods scheduled together",
                    "every worker pod can be placed",
                    "some workers while others stay pending",
                ],
            );
            if hits > 0 {
                score += 18.0 + usize_to_f64(hits) * 6.0;
                reasons.push("volcano-gang");
            }
        }
        _ => {}
    }

    let reason = if reasons.is_empty() {
        "lexical-summary".to_owned()
    } else {
        reasons.join(", ")
    };
    (score, reason)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[derive(Deserialize)]
    struct RoutingEvalCase {
        query: String,
        expected_domain: String,
    }

    #[test]
    fn embedded_corpus_contains_all_15_domains_and_togetherlink_references() {
        let corpus = SkillCorpus::embedded();
        assert!(
            corpus.file_count() >= 90,
            "expected >= 90 embedded files, got {}",
            corpus.file_count()
        );
        let domains = corpus.domains();
        assert_eq!(domains.len(), 15, "expected exactly 15 upstream domains");
        let tl = corpus.read_domain("togetherlink").unwrap();
        assert!(tl.content.contains("TogetherLink"));
        let cli_ref = corpus
            .read_reference("togetherlink/cli-reference.md")
            .unwrap();
        assert!(cli_ref.content.contains("togetherlink image generate"));
        let models_ref = corpus.read_reference("togetherlink/models.md").unwrap();
        assert!(models_ref.content.contains("Auto Router"));
    }

    #[test]
    fn path_sanitization_blocks_traversal() {
        let corpus = SkillCorpus::embedded();
        for bad in [
            "../AGENTS.md",
            "/etc/passwd",
            "domains/../SKILL.md",
            "domains\\audio.md",
            "",
        ] {
            assert!(
                corpus.read_file(bad).is_err(),
                "path {bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn router_passes_all_62_upstream_routing_eval_cases() {
        let corpus = SkillCorpus::embedded();
        let cases: Vec<RoutingEvalCase> =
            serde_json::from_str(upstream_routing_evals_json()).unwrap();
        assert!(
            cases.len() >= 60,
            "expected >= 60 upstream routing evals, got {}",
            cases.len()
        );
        let mut failures = Vec::new();
        for case in &cases {
            let matches = corpus.route(&case.query, 3);
            let top = matches.first().unwrap();
            if top.path != case.expected_domain {
                failures.push(format!(
                    "query={:?} expected={} got={} (score={:.2}, runners_up={:?})",
                    case.query,
                    case.expected_domain,
                    top.path,
                    top.score,
                    matches
                        .iter()
                        .map(|m| (&m.path, m.score))
                        .collect::<Vec<_>>()
                ));
            }
        }
        assert!(
            failures.is_empty(),
            "routing eval failures ({}/{}):\n{}",
            failures.len(),
            cases.len(),
            failures.join("\n")
        );
    }
}
