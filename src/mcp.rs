//! Pure-Rust stdio JSON-RPC 2.0 MCP server (`mad-together mcp`) for Antigravity (`agy`) and Cursor.
//!
//! Exposes 7 progressive-disclosure & `TogetherLink` operational tools:
//! * `together_skills_route`
//! * `together_skills_read`
//! * `together_skills_reference`
//! * `togetherlink_models`
//! * `togetherlink_usage`
//! * `togetherlink_doctor`
//! * `togetherlink_launch_plan`

use std::env;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::config::{load_config, resolve_gateway_url, resolve_together_key, togetherlink_home};
use crate::doctor::{DoctorOptions, run_doctor};
use crate::gateway::GatewayClient;
use crate::launcher::{Harness, build_launch_plan, snapshot_models};
use crate::skills::SkillCorpus;

/// Default MCP protocol version echoed during `initialize`.
const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";

/// Runtime context for handling MCP requests.
#[derive(Debug, Clone)]
pub struct McpContext {
    pub corpus: SkillCorpus,
    pub home_dir: PathBuf,
    pub tl_home: PathBuf,
    pub cli_api_key: Option<String>,
    pub cli_gateway_url: Option<String>,
}

impl McpContext {
    pub fn from_env(
        corpus: SkillCorpus,
        cli_api_key: Option<String>,
        cli_gateway_url: Option<String>,
    ) -> Self {
        let env_lookup = |k: &str| env::var(k).ok();
        let home_dir = env::var("HOME").map_or_else(|_| PathBuf::from("/tmp"), PathBuf::from);
        let tl_home = togetherlink_home(&env_lookup);
        Self {
            corpus,
            home_dir,
            tl_home,
            cli_api_key,
            cli_gateway_url,
        }
    }
}

/// Runs the newline-delimited stdio JSON-RPC 2.0 loop until EOF.
pub fn serve_stdio(ctx: &McpContext) -> Result<(), String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    for line_res in stdin.lock().lines() {
        let line = line_res.map_err(|e| format!("mcp stdin read error: {e}"))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(response) = handle_jsonrpc_line(trimmed, ctx) {
            let serialized = serde_json::to_string(&response)
                .map_err(|e| format!("mcp serialize error: {e}"))?;
            writeln!(out, "{serialized}").map_err(|e| format!("mcp stdout write error: {e}"))?;
            out.flush()
                .map_err(|e| format!("mcp stdout flush error: {e}"))?;
        }
    }
    Ok(())
}

/// Processes a single JSON-RPC 2.0 request line. Returns `None` for notifications.
pub fn handle_jsonrpc_line(line: &str, ctx: &McpContext) -> Option<Value> {
    let req: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(err) => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": {
                    "code": -32700,
                    "message": format!("Parse error: {err}")
                }
            }));
        }
    };

    let id = req.get("id").cloned();
    let Some(method) = req.get("method").and_then(Value::as_str) else {
        return id.map(|req_id| {
            json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": { "code": -32600, "message": "Invalid Request: missing method" }
            })
        });
    };

    let req_id = id?;

    let params = req.get("params").cloned().unwrap_or(Value::Null);
    match method {
        "initialize" => {
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);
            Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "protocolVersion": requested,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "mad-together",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }
            }))
        }
        "ping" => Some(json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {}
        })),
        "tools/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "tools": tool_definitions()
            }
        })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let (text, is_error) = dispatch_tool(name, &args, ctx);
            Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{ "type": "text", "text": text }],
                    "isError": is_error
                }
            }))
        }
        other => Some(json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {
                "code": -32601,
                "message": format!("Method not found: {other}")
            }
        })),
    }
}

/// JSON Schema catalog of the 7 exposed MCP tools.
pub fn tool_definitions() -> Value {
    json!([
        {
            "name": "together_skills_route",
            "description": "Route a Together AI / TogetherLink query to the best progressive-disclosure domain guide(s) and follow-up references/scripts.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "User task or technical question." },
                    "top_k": { "type": "integer", "minimum": 1, "maximum": 15, "default": 3 }
                },
                "required": ["query"]
            }
        },
        {
            "name": "together_skills_read",
            "description": "Read Level 2 SKILL.md router or a Level 3 domain guide (e.g. 'togetherlink', 'images', 'chat-completions', 'audio', 'video', 'fine-tuning', 'sandboxes', 'gpu-clusters', 'kueue', 'volcano').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "domain": { "type": "string", "description": "Domain slug (e.g. 'togetherlink') or 'SKILL.md'." }
                },
                "required": ["domain"]
            }
        },
        {
            "name": "together_skills_reference",
            "description": "Read a Level 4 reference or runnable script inside together-ai (e.g. 'togetherlink/cli-reference.md', 'togetherlink/models.md', 'scripts/images/generate_image.py').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative path under references/ or scripts/." }
                },
                "required": ["path"]
            }
        },
        {
            "name": "togetherlink_models",
            "description": "List TogetherLink gateway models and Claude Code tier mappings (live from /v1/models when an API key is configured, otherwise verified catalog snapshot).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "live": { "type": "boolean", "default": true, "description": "Query live gateway /v1/models when credentials are present." }
                }
            }
        },
        {
            "name": "togetherlink_usage",
            "description": "Fetch verified TogetherLink spend and token usage from /api/cli/usage (canonical spend source; never use Claude Code total_cost_usd).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "window": { "type": "string", "default": "7d", "description": "Window such as '7d' or '30d'." },
                    "session_id": { "type": "string", "description": "Optional TogetherLink session ID." }
                }
            }
        },
        {
            "name": "togetherlink_doctor",
            "description": "Inspect TogetherLink gateway readiness, credential source (masked), installed harnesses, submodules, and agy/cursor integration status.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "probe_gateway": { "type": "boolean", "default": false, "description": "Probe live /healthz and /latest.json." }
                }
            }
        },
        {
            "name": "togetherlink_launch_plan",
            "description": "Build a rule-compliant TogetherLink launch command for claude, codex, opencode, pi, codex-security, claude-desktop, or chatgpt (enforcing --main before tool, no Claude --model, and < /dev/null for headless Claude).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "harness": { "type": "string", "description": "Target harness: claude, codex, opencode, pi, codex-security, claude-desktop, or chatgpt." },
                    "main_model": { "type": "string", "description": "Optional Together model ID to pin via --main (omit for auto)." },
                    "task": { "type": "string", "description": "Prompt/task for headless execution." },
                    "headless": { "type": "boolean", "default": true }
                },
                "required": ["harness"]
            }
        }
    ])
}

#[allow(clippy::too_many_lines)]
fn dispatch_tool(name: &str, args: &Value, ctx: &McpContext) -> (String, bool) {
    match name {
        "together_skills_route" => {
            let Some(query) = args.get("query").and_then(Value::as_str) else {
                return ("missing required argument: query".to_owned(), true);
            };
            let top_k = args
                .get("top_k")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(3)
                .clamp(1, 15);
            let matches = ctx.corpus.route(query, top_k);
            let payload = json!({
                "query": query,
                "source": ctx.corpus.source_label(),
                "matches": matches
            });
            (pretty_json(&payload), false)
        }
        "together_skills_read" => {
            let Some(domain) = args.get("domain").and_then(Value::as_str) else {
                return ("missing required argument: domain".to_owned(), true);
            };
            let entry = if domain.eq_ignore_ascii_case("SKILL.md")
                || domain.eq_ignore_ascii_case("skill")
            {
                ctx.corpus.read_file("SKILL.md")
            } else {
                ctx.corpus.read_domain(domain)
            };
            match entry {
                Ok(e) => (e.content.clone(), false),
                Err(err) => (err, true),
            }
        }
        "together_skills_reference" => {
            let Some(path) = args.get("path").and_then(Value::as_str) else {
                return ("missing required argument: path".to_owned(), true);
            };
            let trimmed = path.trim().trim_start_matches("./");
            let entry = if trimmed.starts_with("scripts/") {
                ctx.corpus.read_script(trimmed)
            } else if trimmed.starts_with("domains/") || trimmed == "SKILL.md" {
                ctx.corpus.read_file(trimmed)
            } else {
                ctx.corpus
                    .read_reference(trimmed)
                    .or_else(|_| ctx.corpus.read_script(trimmed))
                    .or_else(|_| ctx.corpus.read_file(trimmed))
            };
            match entry {
                Ok(e) => (e.content.clone(), false),
                Err(err) => (err, true),
            }
        }
        "togetherlink_models" => {
            let want_live = args.get("live").and_then(Value::as_bool).unwrap_or(true);
            let env_lookup = |k: &str| env::var(k).ok();
            let stored = load_config(&ctx.tl_home).unwrap_or_default();
            let resolved = resolve_together_key(ctx.cli_api_key.as_deref(), &stored, &env_lookup);
            let gateway_url =
                resolve_gateway_url(ctx.cli_gateway_url.as_deref(), &ctx.tl_home, &env_lookup)
                    .unwrap_or_else(|_| crate::config::DEFAULT_GATEWAY_URL.to_owned());

            if want_live && let Some(key) = resolved {
                match GatewayClient::new(&gateway_url).and_then(|c| c.list_models(&key.key)) {
                    Ok(models) => {
                        let payload = json!({
                            "source": "live",
                            "gateway_url": gateway_url,
                            "models": models
                        });
                        return (pretty_json(&payload), false);
                    }
                    Err(err) => {
                        let payload = json!({
                            "source": "snapshot-fallback",
                            "gateway_url": gateway_url,
                            "live_error": err.to_string(),
                            "models": snapshot_models()
                        });
                        return (pretty_json(&payload), false);
                    }
                }
            }
            let payload = json!({
                "source": "snapshot",
                "gateway_url": gateway_url,
                "note": "No Together API key configured; showing reference catalog snapshot from togetherlink/models.md.",
                "models": snapshot_models()
            });
            (pretty_json(&payload), false)
        }
        "togetherlink_usage" => {
            let window = args.get("window").and_then(Value::as_str).unwrap_or("7d");
            let session_id = args.get("session_id").and_then(Value::as_str);
            let env_lookup = |k: &str| env::var(k).ok();
            let stored = load_config(&ctx.tl_home).unwrap_or_default();
            let Some(key) = resolve_together_key(ctx.cli_api_key.as_deref(), &stored, &env_lookup)
            else {
                return (
                    "No Together API key configured. Run `togetherlink configure` or export TOGETHER_API_KEY."
                        .to_owned(),
                    true,
                );
            };
            let gateway_url = match resolve_gateway_url(
                ctx.cli_gateway_url.as_deref(),
                &ctx.tl_home,
                &env_lookup,
            ) {
                Ok(u) => u,
                Err(e) => return (e, true),
            };
            match GatewayClient::new(&gateway_url)
                .and_then(|c| c.usage(&key.key, window, session_id))
            {
                Ok(summary) => (pretty_json(&json!(summary)), false),
                Err(e) => (e.to_string(), true),
            }
        }
        "togetherlink_doctor" => {
            let probe = args
                .get("probe_gateway")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let opts = DoctorOptions {
                home_dir: ctx.home_dir.clone(),
                tl_home: ctx.tl_home.clone(),
                cli_api_key: ctx.cli_api_key.clone(),
                cli_gateway_url: ctx.cli_gateway_url.clone(),
                probe_live: probe,
                repo_root: None,
            };
            let report = run_doctor(&opts, &ctx.corpus);
            (pretty_json(&json!(report)), false)
        }
        "togetherlink_launch_plan" => {
            let Some(harness_raw) = args.get("harness").and_then(Value::as_str) else {
                return ("missing required argument: harness".to_owned(), true);
            };
            let Some(harness) = Harness::parse(harness_raw) else {
                return (
                    format!(
                        "unknown harness {harness_raw:?}; expected claude, codex, opencode, pi, codex-security, claude-desktop, or chatgpt"
                    ),
                    true,
                );
            };
            let main_model = args.get("main_model").and_then(Value::as_str);
            let task = args.get("task").and_then(Value::as_str);
            let headless = args
                .get("headless")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let env_lookup = |k: &str| env::var(k).ok();
            let gateway_url =
                resolve_gateway_url(ctx.cli_gateway_url.as_deref(), &ctx.tl_home, &env_lookup)
                    .unwrap_or_else(|_| crate::config::DEFAULT_GATEWAY_URL.to_owned());
            match build_launch_plan(harness, main_model, task, headless, &gateway_url) {
                Ok(plan) => (pretty_json(&json!(plan)), false),
                Err(e) => (e, true),
            }
        }
        other => (format!("unknown tool: {other}"), true),
    }
}

fn pretty_json(val: &Value) -> String {
    serde_json::to_string_pretty(val).unwrap_or_else(|_| "{}".to_owned())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::*;

    fn test_ctx() -> McpContext {
        let root = env::temp_dir().join(format!("mad-together-mcp-{}", std::process::id()));
        McpContext {
            corpus: SkillCorpus::embedded(),
            home_dir: root.clone(),
            tl_home: root.join(".togetherlink"),
            cli_api_key: None,
            cli_gateway_url: None,
        }
    }

    #[test]
    fn mcp_handshake_tools_list_and_tool_calls_work() {
        let ctx = test_ctx();

        let init = handle_jsonrpc_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
            &ctx,
        )
        .unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "mad-together");

        assert!(
            handle_jsonrpc_line(
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                &ctx
            )
            .is_none()
        );

        let list =
            handle_jsonrpc_line(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#, &ctx).unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 7);

        let routed = handle_jsonrpc_line(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"together_skills_route","arguments":{"query":"Launch Claude Code with TogetherLink pinned to GLM 5.3"}}}"#,
            &ctx,
        )
        .unwrap();
        assert_eq!(routed["result"]["isError"], false);
        let text = routed["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("domains/togetherlink.md"));

        let ref_doc = handle_jsonrpc_line(
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"together_skills_reference","arguments":{"path":"togetherlink/cli-reference.md"}}}"#,
            &ctx,
        )
        .unwrap();
        assert_eq!(ref_doc["result"]["isError"], false);
        assert!(
            ref_doc["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("togetherlink image generate")
        );

        let traversal = handle_jsonrpc_line(
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"together_skills_reference","arguments":{"path":"../../etc/passwd"}}}"#,
            &ctx,
        )
        .unwrap();
        assert_eq!(traversal["result"]["isError"], true);

        let plan = handle_jsonrpc_line(
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"togetherlink_launch_plan","arguments":{"harness":"claude","main_model":"zai-org/GLM-5.3","task":"audit repo","headless":true}}}"#,
            &ctx,
        )
        .unwrap();
        assert_eq!(plan["result"]["isError"], false);
        let plan_text = plan["result"]["content"][0]["text"].as_str().unwrap();
        assert!(plan_text.contains("togetherlink --main zai-org/GLM-5.3 claude -p"));
        assert!(plan_text.contains("< /dev/null"));

        let unknown =
            handle_jsonrpc_line(r#"{"jsonrpc":"2.0","id":7,"method":"nope"}"#, &ctx).unwrap();
        assert_eq!(unknown["error"]["code"], -32601);
    }
}
