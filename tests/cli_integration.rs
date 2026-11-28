//! End-to-end CLI and stdio MCP integration tests for `mad-together`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;

use serde_json::Value;

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_mad-together"))
}

#[test]
fn cli_version_plan_skills_and_claude_model_guard_work() {
    let ver = Command::new(bin()).arg("--version").output().unwrap();
    assert!(ver.status.success());
    assert!(String::from_utf8_lossy(&ver.stdout).contains("mad-together"));

    // Claude --model must be rejected with an actionable --main error.
    let bad = Command::new(bin())
        .args(["claude", "--model", "opus"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("--main"));

    // Plan for headless Claude must append < /dev/null and place --main before claude.
    let plan = Command::new(bin())
        .args([
            "--main",
            "zai-org/GLM-5.3",
            "plan",
            "claude",
            "--task",
            "review src",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(plan.status.success());
    let plan_json: Value = serde_json::from_slice(&plan.stdout).unwrap();
    assert_eq!(plan_json["close_stdin"], true);
    let cmd = plan_json["shell_command"].as_str().unwrap();
    assert!(cmd.starts_with("togetherlink --main zai-org/GLM-5.3 claude -p"));
    assert!(cmd.ends_with("< /dev/null"));

    // Skills route + validate
    let route = Command::new(bin())
        .args([
            "skills",
            "route",
            "Launch",
            "Claude",
            "Code",
            "via",
            "TogetherLink",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(route.status.success());
    let route_json: Value = serde_json::from_slice(&route.stdout).unwrap();
    assert_eq!(route_json[0]["path"], "domains/togetherlink.md");

    let validate = Command::new(bin())
        .args(["skills", "validate", "--json"])
        .output()
        .unwrap();
    assert!(validate.status.success());
    let val_json: Value = serde_json::from_slice(&validate.stdout).unwrap();
    assert_eq!(val_json["domain_count"], 15);
    assert_eq!(val_json["errors"].as_array().unwrap().len(), 0);
}

#[test]
fn cli_stdio_mcp_server_roundtrips_jsonrpc_over_pipes() {
    let mut child = Command::new(bin())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let payload = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"together_skills_route","arguments":{"query":"Run Python code in a Together Sandbox"}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"togetherlink_launch_plan","arguments":{"harness":"codex","main_model":"moonshotai/Kimi-K3","task":"fix tests","headless":true}}}"#,
        "\n"
    );

    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();

    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "mcp stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lines: Vec<&str> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .collect();
    assert_eq!(lines.len(), 4, "notification must not emit a line");

    let r1: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(r1["result"]["serverInfo"]["name"], "mad-together");

    let r2: Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(r2["result"]["tools"].as_array().unwrap().len(), 7);

    let r3: Value = serde_json::from_str(lines[2]).unwrap();
    assert_eq!(r3["result"]["isError"], false);
    assert!(
        r3["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("domains/sandboxes.md")
    );

    let r4: Value = serde_json::from_str(lines[3]).unwrap();
    assert_eq!(r4["result"]["isError"], false);
    assert!(
        r4["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("togetherlink --main moonshotai/Kimi-K3 codex exec")
    );
}

#[test]
fn cli_configure_models_and_usage_against_loopback_mock_gateway() {
    let scratch = std::env::temp_dir().join(format!("mad-together-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();

    // Start a loopback HTTP server handling 2 requests: /v1/models and /api/cli/usage.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        for _ in 0..2 {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = if req.starts_with("GET /v1/models") {
                    r#"{"data":[{"id":"zai-org/GLM-5.3","display_name":"GLM 5.3","claude_tier":"Fable","pricing":{"input":1.4,"output":4.4}}]}"#
                } else {
                    r#"{"total_cost_usd":0.42,"total_tokens":12345,"session_count":2}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        }
    });

    let tl_home = scratch.join(".togetherlink");
    let gw_url = format!("http://{addr}");

    let cfg = Command::new(bin())
        .env("TOGETHERLINK_HOME", &tl_home)
        .args(["configure", "--together-api-key", "tgp_mock_key_123456"])
        .output()
        .unwrap();
    assert!(cfg.status.success());

    let models = Command::new(bin())
        .env("TOGETHERLINK_HOME", &tl_home)
        .args(["--gateway-url", &gw_url, "models", "--json"])
        .output()
        .unwrap();
    assert!(models.status.success());
    let models_json: Value = serde_json::from_slice(&models.stdout).unwrap();
    assert_eq!(models_json["source"], "live");
    assert_eq!(models_json["models"][0]["id"], "zai-org/GLM-5.3");

    let usage = Command::new(bin())
        .env("TOGETHERLINK_HOME", &tl_home)
        .args(["--gateway-url", &gw_url, "usage", "--last", "7d", "--json"])
        .output()
        .unwrap();
    assert!(usage.status.success());
    let usage_json: Value = serde_json::from_slice(&usage.stdout).unwrap();
    assert_eq!(usage_json["window"], "7d");
    assert_eq!(usage_json["total_tokens"], 12_345);

    handle.join().unwrap();
    let _ = std::fs::remove_dir_all(&scratch);
}
