//! `mad-together` binary — also invoked via symlinks `togetherlink`, `tlink`, `tclaude`,
//! `tcodex`, `topencode`, and `tpi`.

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use serde_json::json;

use mad_together::config::{
    StoredConfig, load_config, resolve_gateway_url, resolve_manifest_url, resolve_together_key,
    save_config, togetherlink_home,
};
use mad_together::doctor::{DoctorOptions, format_doctor_report, run_doctor};
use mad_together::gateway::{GatewayClient, ImageRequest, base64_decode};
use mad_together::install::{
    InstallTarget, install_for_target, resolve_self_binary, stage_cursor_plugin,
};
use mad_together::launcher::{
    Harness, LaunchOptions, build_launch_plan, run_harness, snapshot_models, validate_harness_args,
};
use mad_together::mcp::{McpContext, serve_stdio};
use mad_together::skills::SkillCorpus;
use mad_together::validate::validate_corpus;

/// Global pre-tool options extracted strictly before the subcommand or harness name.
#[derive(Debug, Default)]
struct GlobalOpts {
    main_model: Option<String>,
    api_key: Option<String>,
    gateway_url: Option<String>,
    quiet: bool,
}

#[derive(Debug, Parser)]
#[command(
    name = "mad-together",
    version,
    about = "Pure-Rust TogetherLink CLI, progressive-disclosure Together AI skills engine, and stdio MCP server"
)]
struct SubCli {
    #[command(subcommand)]
    cmd: CommandKind,
}

#[allow(clippy::doc_markdown)]
#[derive(Debug, Subcommand)]
enum CommandKind {
    /// List TogetherLink gateway models and Claude Code tier mappings
    #[command(alias = "list")]
    Models {
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
        /// Show the offline reference catalog without calling the gateway
        #[arg(long)]
        offline: bool,
    },
    /// Show verified TogetherLink spend and token usage from /api/cli/usage
    Usage {
        /// Positional window (e.g. 7d, 30d) or session ID
        window: Option<String>,
        /// Window flag matching `togetherlink usage --last 7d`
        #[arg(long)]
        last: Option<String>,
        /// Optional explicit session ID filter
        #[arg(long)]
        session: Option<String>,
        /// Output raw JSON
        #[arg(long)]
        json: bool,
    },
    /// Save TogetherLink credentials to ~/.togetherlink/config.json (mode 0600)
    Configure {
        /// Together AI API key to store in config.json
        #[arg(long)]
        together_api_key: Option<String>,
        /// Optional Anthropic API key for Claude Code Auto Router
        #[arg(long)]
        anthropic_api_key: Option<String>,
        /// Optional OpenAI API key
        #[arg(long)]
        openai_api_key: Option<String>,
        /// Optional default model ID
        #[arg(long)]
        default_model: Option<String>,
        /// Clear stored Anthropic API key
        #[arg(long)]
        clear_anthropic: bool,
        /// Clear stored OpenAI API key
        #[arg(long)]
        clear_openai: bool,
        /// Verify the Together API key live against the gateway before saving
        #[arg(long)]
        verify: bool,
    },
    /// Generate or edit images through TogetherLink (/v1/images/generations)
    Image {
        #[command(subcommand)]
        action: ImageAction,
    },
    /// Progressive-disclosure Together AI skills engine, validator, and agy/cursor installer
    Skills {
        #[command(subcommand)]
        action: SkillsAction,
    },
    /// Run the stdio JSON-RPC 2.0 MCP server (wired into agy and cursor)
    Mcp,
    /// Diagnose gateway reachability, credentials, harnesses, submodules, and agy/cursor setup
    Doctor {
        /// Skip live network probes to gateway.togetherlink.dev
        #[arg(long)]
        offline: bool,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Check upstream TogetherLink /latest.json release manifest and optionally verify its SHA-256
    Update {
        /// Download the upstream release bundle in memory and verify its SHA-256 digest
        #[arg(long)]
        verify_sha256: bool,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Generate a verified, rule-compliant TogetherLink launch command for a harness
    Plan {
        /// Target harness: claude, codex, opencode, pi, codex-security, claude-desktop, chatgpt
        harness: String,
        /// Prompt/task for headless execution
        #[arg(long)]
        task: Option<String>,
        /// Plan an interactive session instead of headless
        #[arg(long)]
        interactive: bool,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum ImageAction {
    /// Generate a new image from a text prompt
    Generate {
        #[arg(long)]
        prompt: String,
        #[arg(long)]
        aspect: Option<String>,
        #[arg(long, default_value = "auto")]
        quality: String,
        #[arg(long)]
        seed: Option<i64>,
        #[arg(long)]
        out: Option<PathBuf>,
        /// Overwrite existing --out file
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
    /// Edit one or more reference images with a text prompt
    Edit {
        #[arg(long)]
        prompt: String,
        #[arg(long = "image", required = true)]
        images: Vec<String>,
        #[arg(long)]
        aspect: Option<String>,
        #[arg(long, default_value = "auto")]
        quality: String,
        #[arg(long)]
        seed: Option<i64>,
        #[arg(long)]
        out: Option<PathBuf>,
        /// Overwrite existing --out file
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum SkillsAction {
    /// List all 15 Together AI skill domains
    List {
        #[arg(long)]
        json: bool,
    },
    /// Route a query to the best matching Together AI domain guide(s)
    Route {
        /// Natural-language query
        #[arg(required = true)]
        query: Vec<String>,
        #[arg(long, default_value_t = 3)]
        top_k: usize,
        #[arg(long)]
        json: bool,
    },
    /// Read SKILL.md or a domain guide (e.g. togetherlink, images, chat-completions)
    Read { domain: String },
    /// Read a Level 4 reference file under references/
    Ref { path: String },
    /// Read a Level 4 runnable script under scripts/
    Script { path: String },
    /// Validate the skill corpus against Agent Skills spec and Together AI quality checks
    Validate {
        /// Optional external skills directory to validate instead of the embedded corpus
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Treat warnings as errors
        #[arg(long)]
        strict: bool,
        #[arg(long)]
        json: bool,
    },
    /// Install skills (and MCP / Cursor plugin) for agy, cursor, claude, codex, agents, or all
    Install {
        #[arg(long, default_value = "all")]
        target: String,
        /// Override destination home directory
        #[arg(long)]
        home: Option<PathBuf>,
        /// Skip writing MCP server entries
        #[arg(long)]
        no_mcp: bool,
        /// Override binary path recorded in MCP configs
        #[arg(long)]
        mcp_bin: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Stage a standalone Cursor plugin directory (.cursor-plugin/plugin.json + skills/together-ai/**)
    SyncCursorPlugin {
        #[arg(long)]
        dest: PathBuf,
    },
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(msg) => {
            eprintln!("mad-together: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<i32, String> {
    let raw_args: Vec<String> = env::args().collect();
    let argv0 = raw_args
        .first()
        .and_then(|s| Path::new(s).file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("mad-together")
        .to_owned();
    let tail: Vec<String> = raw_args.into_iter().skip(1).collect();

    if let Some(shortcut_harness) = shortcut_from_argv0(&argv0) {
        return handle_harness_invocation(shortcut_harness, &GlobalOpts::default(), &tail, true);
    }

    let (globals, rest) = split_global_opts(&tail)?;

    let Some(first) = rest.first().map(String::as_str) else {
        print_top_help();
        return Ok(0);
    };

    if matches!(first, "-h" | "--help" | "help") {
        print_top_help();
        return Ok(0);
    }
    if matches!(first, "-V" | "--version" | "version") {
        println!(
            "mad-together {} (TogetherLink-compatible Rust CLI)",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(0);
    }

    if let Some(harness) = Harness::parse(first) {
        let pass_through = rest.get(1..).unwrap_or(&[]).to_vec();
        return handle_harness_invocation(harness, &globals, &pass_through, false);
    }

    let mut clap_argv = Vec::with_capacity(rest.len() + 1);
    clap_argv.push(argv0);
    clap_argv.extend(rest);
    let parsed = SubCli::try_parse_from(clap_argv).map_err(|e| {
        let _ = e.print();
        if e.use_stderr() {
            "invalid command arguments".to_owned()
        } else {
            String::new()
        }
    });
    let cli = match parsed {
        Ok(c) => c,
        Err(msg) if msg.is_empty() => return Ok(0),
        Err(msg) => return Err(msg),
    };

    dispatch_subcommand(cli.cmd, &globals)
}

fn shortcut_from_argv0(argv0: &str) -> Option<Harness> {
    match argv0 {
        "tclaude" => Some(Harness::Claude),
        "tcodex" => Some(Harness::Codex),
        "topencode" => Some(Harness::Opencode),
        "tpi" => Some(Harness::Pi),
        "tclaude-desktop" => Some(Harness::ClaudeDesktop),
        _ => None,
    }
}

fn split_global_opts(args: &[String]) -> Result<(GlobalOpts, Vec<String>), String> {
    let mut opts = GlobalOpts::default();
    let mut idx = 0;
    while let Some(arg) = args.get(idx) {
        if arg == "--main" {
            let val = args
                .get(idx + 1)
                .ok_or_else(|| "--main requires a model ID value".to_owned())?;
            opts.main_model = Some(val.clone());
            idx += 2;
        } else if let Some(val) = arg.strip_prefix("--main=") {
            opts.main_model = Some(val.to_owned());
            idx += 1;
        } else if arg == "--api-key" {
            let val = args
                .get(idx + 1)
                .ok_or_else(|| "--api-key requires a key value".to_owned())?;
            opts.api_key = Some(val.clone());
            idx += 2;
        } else if let Some(val) = arg.strip_prefix("--api-key=") {
            opts.api_key = Some(val.to_owned());
            idx += 1;
        } else if arg == "--gateway-url" {
            let val = args
                .get(idx + 1)
                .ok_or_else(|| "--gateway-url requires a URL value".to_owned())?;
            opts.gateway_url = Some(val.clone());
            idx += 2;
        } else if let Some(val) = arg.strip_prefix("--gateway-url=") {
            opts.gateway_url = Some(val.to_owned());
            idx += 1;
        } else if arg == "--quiet" || arg == "-q" {
            opts.quiet = true;
            idx += 1;
        } else {
            break;
        }
    }
    let rest = args.get(idx..).unwrap_or(&[]).to_vec();
    Ok((opts, rest))
}

fn handle_harness_invocation(
    harness: Harness,
    globals: &GlobalOpts,
    pass_through: &[String],
    invoked_via_shortcut: bool,
) -> Result<i32, String> {
    validate_harness_args(harness, pass_through, invoked_via_shortcut)?;
    let env_lookup = |k: &str| env::var(k).ok();
    let tl_home = togetherlink_home(&env_lookup);
    let stored = load_config(&tl_home)?;
    let resolved_key = resolve_together_key(globals.api_key.as_deref(), &stored, &env_lookup)
        .ok_or_else(|| {
            "No Together API key found. Run `togetherlink configure`, export TOGETHER_API_KEY, or pass `--api-key <KEY>` before the tool name (project .env files are ignored)."
                .to_owned()
        })?;
    let gateway_url = resolve_gateway_url(globals.gateway_url.as_deref(), &tl_home, &env_lookup)?;
    let main_model = globals.main_model.clone().or(stored.default_model.clone());

    let opts = LaunchOptions {
        harness,
        main_model,
        api_key: resolved_key.key,
        anthropic_key: stored.anthropic_key(),
        openai_key: stored.openai_key(),
        gateway_url,
        pass_through_args: pass_through.to_vec(),
        invoked_via_shortcut,
        binary_override: None,
        quiet: globals.quiet,
    };
    run_harness(&opts)
}

#[allow(clippy::too_many_lines)]
fn dispatch_subcommand(cmd: CommandKind, globals: &GlobalOpts) -> Result<i32, String> {
    let env_lookup = |k: &str| env::var(k).ok();
    let tl_home = togetherlink_home(&env_lookup);

    match cmd {
        CommandKind::Models {
            json: as_json,
            offline,
        } => {
            let stored = load_config(&tl_home)?;
            let resolved = resolve_together_key(globals.api_key.as_deref(), &stored, &env_lookup);
            let gateway_url =
                resolve_gateway_url(globals.gateway_url.as_deref(), &tl_home, &env_lookup)?;

            let (source, models) = if !offline && let Some(key) = resolved {
                let client = GatewayClient::new(&gateway_url).map_err(|e| e.to_string())?;
                let live = client.list_models(&key.key).map_err(|e| e.to_string())?;
                ("live", live)
            } else {
                ("snapshot", snapshot_models())
            };

            if as_json {
                let payload = json!({
                    "source": source,
                    "gateway_url": gateway_url,
                    "models": models
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
                );
            } else {
                println!("TogetherLink models ({source} via {gateway_url}):");
                println!(
                    "{:<38} {:<22} {:<10} {:>10}",
                    "MODEL ID", "NAME", "TIER", "IN/OUT $/M"
                );
                for m in &models {
                    let name = m.display_name.as_deref().unwrap_or("-");
                    let tier = m.claude_tier.as_deref().unwrap_or("-");
                    let price = match (m.input_per_million, m.output_per_million) {
                        (Some(i), Some(o)) => format!("${i:.2}/${o:.2}"),
                        _ => "-".to_owned(),
                    };
                    println!("{:<38} {:<22} {:<10} {:>10}", m.id, name, tier, price);
                }
            }
            Ok(0)
        }
        CommandKind::Usage {
            window,
            last,
            session,
            json: as_json,
        } => {
            let effective_window = last.or(window).unwrap_or_else(|| "7d".to_owned());
            let stored = load_config(&tl_home)?;
            let key = resolve_together_key(globals.api_key.as_deref(), &stored, &env_lookup)
                .ok_or_else(|| {
                    "No Together API key configured. Run `togetherlink configure` or export TOGETHER_API_KEY."
                        .to_owned()
                })?;
            let gateway_url =
                resolve_gateway_url(globals.gateway_url.as_deref(), &tl_home, &env_lookup)?;
            let client = GatewayClient::new(&gateway_url).map_err(|e| e.to_string())?;
            let summary = client
                .usage(&key.key, &effective_window, session.as_deref())
                .map_err(|e| e.to_string())?;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())?
                );
            } else {
                println!(
                    "TogetherLink usage (window={}{}):",
                    summary.window,
                    if summary.stale { ", stale" } else { "" }
                );
                if let Some(cost) = summary.total_cost_usd {
                    println!("  total_cost_usd: ${cost:.4}");
                }
                if let Some(tokens) = summary.total_tokens {
                    println!("  total_tokens:   {tokens}");
                }
                if let Some(sessions) = summary.session_count {
                    println!("  sessions:       {sessions}");
                }
                if let Some(img) = summary.image_cost_usd {
                    println!("  image_cost_usd: ${img:.4}");
                }
            }
            Ok(0)
        }
        CommandKind::Configure {
            together_api_key,
            anthropic_api_key,
            openai_api_key,
            default_model,
            clear_anthropic,
            clear_openai,
            verify,
        } => {
            let mut cfg: StoredConfig = load_config(&tl_home)?;
            if let Some(k) = together_api_key.or_else(|| globals.api_key.clone()) {
                cfg.together_api_key = Some(k);
                cfg.api_key = None;
            }
            if clear_anthropic {
                cfg.anthropic_api_key = None;
            } else if let Some(k) = anthropic_api_key {
                cfg.anthropic_api_key = Some(k);
            }
            if clear_openai {
                cfg.openai_api_key = None;
            } else if let Some(k) = openai_api_key {
                cfg.openai_api_key = Some(k);
            }
            if let Some(m) = default_model {
                cfg.default_model = Some(m);
            }

            if verify {
                let key = cfg.together_key().ok_or_else(|| {
                    "cannot verify: provide --together-api-key or save a key first".to_owned()
                })?;
                let gateway_url =
                    resolve_gateway_url(globals.gateway_url.as_deref(), &tl_home, &env_lookup)?;
                let client = GatewayClient::new(&gateway_url).map_err(|e| e.to_string())?;
                client.whoami(&key).map_err(|e| e.to_string())?;
            }

            let saved = save_config(&tl_home, &cfg)?;
            println!(
                "Saved {} (mode 0600, together_key={}, anthropic_key={}, openai_key={})",
                saved.display(),
                cfg.together_key().is_some(),
                cfg.anthropic_key().is_some(),
                cfg.openai_key().is_some()
            );
            Ok(0)
        }
        CommandKind::Image { action } => {
            let stored = load_config(&tl_home)?;
            let key = resolve_together_key(globals.api_key.as_deref(), &stored, &env_lookup)
                .ok_or_else(|| {
                    "No Together API key configured. Run `togetherlink configure` or export TOGETHER_API_KEY."
                        .to_owned()
                })?;
            let gateway_url =
                resolve_gateway_url(globals.gateway_url.as_deref(), &tl_home, &env_lookup)?;
            let client = GatewayClient::new(&gateway_url).map_err(|e| e.to_string())?;

            let (req, out_path, force, as_json) = match action {
                ImageAction::Generate {
                    prompt,
                    aspect,
                    quality,
                    seed,
                    out,
                    force,
                    json: as_json,
                } => (
                    ImageRequest {
                        prompt,
                        input_images: Vec::new(),
                        aspect,
                        quality,
                        seed,
                        session_id: None,
                    },
                    out,
                    force,
                    as_json,
                ),
                ImageAction::Edit {
                    prompt,
                    images,
                    aspect,
                    quality,
                    seed,
                    out,
                    force,
                    json: as_json,
                } => (
                    ImageRequest {
                        prompt,
                        input_images: images,
                        aspect,
                        quality,
                        seed,
                        session_id: None,
                    },
                    out,
                    force,
                    as_json,
                ),
            };

            if let Some(dest) = &out_path
                && dest.exists()
                && !force
            {
                return Err(format!(
                    "refusing to overwrite existing {} without --force",
                    dest.display()
                ));
            }

            let resp = client
                .generate_or_edit_image(&key.key, &req)
                .map_err(|e| e.to_string())?;
            if let Some(dest) = &out_path
                && let Some(b64) = &resp.b64_json
            {
                let bytes = base64_decode(b64)?;
                if let Some(parent) = dest.parent()
                    && !parent.as_os_str().is_empty()
                {
                    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
                }
                fs::write(dest, &bytes).map_err(|e| format!("{}: {e}", dest.display()))?;
            }
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&resp.raw).map_err(|e| e.to_string())?
                );
            } else if let Some(dest) = out_path {
                println!(
                    "Saved image to {} (model={})",
                    dest.display(),
                    resp.model.as_deref().unwrap_or("auto")
                );
            } else if let Some(url) = resp.url {
                println!("{url}");
            } else {
                println!(
                    "Generated image (base64 payload: {} bytes; pass --out FILE.png to save)",
                    resp.b64_json.as_deref().map_or(0, str::len)
                );
            }
            Ok(0)
        }
        CommandKind::Skills { action } => dispatch_skills(action),
        CommandKind::Mcp => {
            let corpus = SkillCorpus::load_default()?;
            let ctx =
                McpContext::from_env(corpus, globals.api_key.clone(), globals.gateway_url.clone());
            serve_stdio(&ctx)?;
            Ok(0)
        }
        CommandKind::Doctor {
            offline,
            json: as_json,
        } => {
            let corpus = SkillCorpus::load_default()?;
            let opts = DoctorOptions::from_env(
                globals.api_key.clone(),
                globals.gateway_url.clone(),
                !offline,
            );
            let report = run_doctor(&opts, &corpus);
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
                );
            } else {
                print!("{}", format_doctor_report(&report));
            }
            Ok(0)
        }
        CommandKind::Update {
            verify_sha256,
            json: as_json,
        } => {
            let gateway_url =
                resolve_gateway_url(globals.gateway_url.as_deref(), &tl_home, &env_lookup)?;
            let manifest_url = resolve_manifest_url(&tl_home, &env_lookup)?;
            let client = GatewayClient::new(&gateway_url).map_err(|e| e.to_string())?;
            let manifest = client
                .fetch_manifest(&manifest_url)
                .map_err(|e| e.to_string())?;
            let mut verified_bytes: Option<usize> = None;
            if verify_sha256 {
                let expected = manifest.sha256.as_deref().ok_or_else(|| {
                    "upstream manifest does not include sha256; refusing unverified download"
                        .to_owned()
                })?;
                let bytes = client
                    .fetch_verified_bytes(&manifest.url, expected)
                    .map_err(|e| e.to_string())?;
                verified_bytes = Some(bytes.len());
            }
            if as_json {
                let payload = json!({
                    "manifest_url": manifest_url,
                    "manifest": manifest,
                    "sha256_verified": verified_bytes.is_some(),
                    "verified_bundle_bytes": verified_bytes,
                    "local_version": env!("CARGO_PKG_VERSION"),
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
                );
            } else {
                println!("Upstream TogetherLink release: v{}", manifest.version);
                println!("  manifest: {manifest_url}");
                println!("  bundle:   {}", manifest.url);
                if let Some(sha) = &manifest.sha256 {
                    println!("  sha256:   {sha}");
                }
                if let Some(sz) = verified_bytes {
                    println!("  verified: OK ({sz} bytes matched SHA-256)");
                }
                println!("To update upstream skills submodule: `make skills-update`");
            }
            Ok(0)
        }
        CommandKind::Plan {
            harness,
            task,
            interactive,
            json: as_json,
        } => {
            let parsed = Harness::parse(&harness).ok_or_else(|| {
                format!(
                    "unknown harness {harness:?}; expected claude, codex, opencode, pi, codex-security, claude-desktop, or chatgpt"
                )
            })?;
            let gateway_url =
                resolve_gateway_url(globals.gateway_url.as_deref(), &tl_home, &env_lookup)?;
            let plan = build_launch_plan(
                parsed,
                globals.main_model.as_deref(),
                task.as_deref(),
                !interactive,
                &gateway_url,
            )?;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&plan).map_err(|e| e.to_string())?
                );
            } else {
                println!("{}", plan.shell_command);
            }
            Ok(0)
        }
    }
}

#[allow(clippy::too_many_lines)]
fn dispatch_skills(action: SkillsAction) -> Result<i32, String> {
    match action {
        SkillsAction::List { json: as_json } => {
            let corpus = SkillCorpus::load_default()?;
            let domains = corpus.domains();
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&domains).map_err(|e| e.to_string())?
                );
            } else {
                println!(
                    "Together AI skills ({} domains, {} files from {}):",
                    domains.len(),
                    corpus.file_count(),
                    corpus.source_label()
                );
                for d in &domains {
                    println!(
                        "  {:<26} {:>3} lines  refs={:<2} scripts={:<2}  {}",
                        d.slug,
                        d.line_count,
                        d.references.len(),
                        d.scripts.len(),
                        d.title
                    );
                }
            }
            Ok(0)
        }
        SkillsAction::Route {
            query,
            top_k,
            json: as_json,
        } => {
            let corpus = SkillCorpus::load_default()?;
            let joined = query.join(" ");
            let matches = corpus.route(&joined, top_k);
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&matches).map_err(|e| e.to_string())?
                );
            } else {
                for (i, m) in matches.iter().enumerate() {
                    println!(
                        "{}. {} (score={:.2}, reason={})",
                        i + 1,
                        m.path,
                        m.score,
                        m.reason
                    );
                    if !m.open_next.is_empty() {
                        println!("   open_next: {}", m.open_next.join(", "));
                    }
                }
            }
            Ok(0)
        }
        SkillsAction::Read { domain } => {
            let corpus = SkillCorpus::load_default()?;
            let entry = if domain.eq_ignore_ascii_case("SKILL.md")
                || domain.eq_ignore_ascii_case("skill")
            {
                corpus.read_file("SKILL.md")?
            } else {
                corpus.read_domain(&domain)?
            };
            print!("{}", entry.content);
            Ok(0)
        }
        SkillsAction::Ref { path } => {
            let corpus = SkillCorpus::load_default()?;
            let entry = corpus.read_reference(&path)?;
            print!("{}", entry.content);
            Ok(0)
        }
        SkillsAction::Script { path } => {
            let corpus = SkillCorpus::load_default()?;
            let entry = corpus.read_script(&path)?;
            print!("{}", entry.content);
            Ok(0)
        }
        SkillsAction::Validate {
            dir,
            strict,
            json: as_json,
        } => {
            let corpus = match dir {
                Some(d) => SkillCorpus::from_dir(&d)?,
                None => SkillCorpus::load_default()?,
            };
            let report = validate_corpus(&corpus);
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
                );
            } else {
                println!(
                    "Validated {} ({} files, {} domains): {} error(s), {} warning(s)",
                    report.source,
                    report.file_count,
                    report.domain_count,
                    report.errors.len(),
                    report.warnings.len()
                );
                for err in &report.errors {
                    eprintln!("  ERROR: {err}");
                }
                for warn in &report.warnings {
                    eprintln!("  WARN:  {warn}");
                }
            }
            if !report.is_ok() || (strict && !report.warnings.is_empty()) {
                return Ok(1);
            }
            Ok(0)
        }
        SkillsAction::Install {
            target,
            home,
            no_mcp,
            mcp_bin,
            json: as_json,
        } => {
            let corpus = SkillCorpus::load_default()?;
            let parsed = InstallTarget::parse(&target)?;
            let home_dir = home.unwrap_or_else(|| {
                env::var("HOME").map_or_else(|_| PathBuf::from("/tmp"), PathBuf::from)
            });
            let bin_path = if no_mcp {
                None
            } else {
                Some(mcp_bin.unwrap_or_else(resolve_self_binary))
            };
            let reports = install_for_target(&corpus, parsed, &home_dir, bin_path.as_deref())?;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&reports).map_err(|e| e.to_string())?
                );
            } else {
                for r in &reports {
                    println!(
                        "{:<8} {} (written={}, unchanged={}, backups={}{}{})",
                        r.target,
                        r.skill_dir,
                        r.files_written,
                        r.files_unchanged,
                        r.backups_created,
                        r.plugin_dir
                            .as_deref()
                            .map_or_else(String::new, |p| format!(", plugin={p}")),
                        r.mcp_wired
                            .as_deref()
                            .map_or_else(String::new, |m| format!(", mcp={m}"))
                    );
                }
            }
            Ok(0)
        }
        SkillsAction::SyncCursorPlugin { dest } => {
            let corpus = SkillCorpus::load_default()?;
            let stats = stage_cursor_plugin(&corpus, &dest)?;
            println!(
                "Staged Cursor plugin at {} (written={}, unchanged={}, backups={})",
                dest.display(),
                stats.written,
                stats.unchanged,
                stats.backups
            );
            Ok(0)
        }
    }
}

fn print_top_help() {
    println!(
        "\
mad-together {} — Pure-Rust TogetherLink CLI, Together AI skills engine, and MCP server

USAGE:
  togetherlink [--main MODEL_ID] [--api-key KEY] [--gateway-url URL] <HARNESS> [HARNESS_ARGS...]
  mad-together [--api-key KEY] [--gateway-url URL] <SUBCOMMAND> [OPTIONS]

HARNESSES (global flags --main / --api-key MUST come before the tool name):
  claude          Claude Code (never pass --model; use --main before claude)
  codex           Codex CLI
  opencode        OpenCode 2
  pi              Pi Code
  codex-security  Codex Security scanner (defaults to GLM 5.3)
  claude-desktop  Claude Desktop (persistent desktop profile)
  chatgpt         ChatGPT Desktop (persistent desktop profile)

SYMLINK SHORTCUTS (auto model; cannot take --main):
  tlink, togetherlink, tclaude, tcodex, topencode, tpi

SUBCOMMANDS:
  models | list   List TogetherLink gateway models and Claude tier mappings
  usage           Query verified spend/tokens from /api/cli/usage (--last 7d)
  configure       Save credentials to ~/.togetherlink/config.json (mode 0600)
  image           Generate or edit images via /v1/images/generations
  skills          list | route | read | ref | script | validate | install | sync-cursor-plugin
  mcp             Run stdio JSON-RPC 2.0 MCP server (for agy and cursor)
  doctor          Verify gateway /healthz, /latest.json, keys, harnesses, submodules, agy/cursor
  update          Check upstream /latest.json release manifest (+ --verify-sha256)
  plan            Build a rule-compliant launch command for any harness",
        env!("CARGO_PKG_VERSION")
    );
}
