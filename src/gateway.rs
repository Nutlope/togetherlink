//! Pure-Rust HTTPS client for the `TogetherLink` hosted gateway (`https://gateway.togetherlink.dev`).
//!
//! Retry rules follow `togethercomputer/skills` `SKILL.md`:
//! * Never retry `400`, `401`, `402` (`insufficient balance`), `403` (`third_party_data_sharing_blocked`),
//!   or `404` — report the actionable reason immediately.
//! * Retry with bounded backoff only on `429`, `5xx`, and `409` (`endpoint_not_ready`).

use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::{Secret, validate_safe_url};

/// Maximum retry attempts on transient statuses (`429`, `5xx`, `409 endpoint_not_ready`).
const MAX_TRANSIENT_RETRIES: u32 = 3;

/// Valid aspect ratios documented in `references/togetherlink/cli-reference.md`.
pub const VALID_ASPECT_RATIOS: [&str; 8] =
    ["1:1", "16:9", "9:16", "4:3", "3:4", "3:2", "2:3", "1.91:1"];

/// Valid image quality tiers documented in `references/togetherlink/cli-reference.md`.
pub const VALID_IMAGE_QUALITIES: [&str; 4] = ["auto", "draft", "standard", "best"];

/// Release manifest served at `/latest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseManifest {
    pub version: String,
    pub url: String,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub channel: Option<String>,
}

/// Model entry returned by `TogetherLink` `/v1/models` (or fallback catalog snapshot).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GatewayModel {
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub claude_tier: Option<String>,
    #[serde(default)]
    pub context_length: Option<u64>,
    #[serde(default)]
    pub input_per_million: Option<f64>,
    #[serde(default)]
    pub cache_per_million: Option<f64>,
    #[serde(default)]
    pub output_per_million: Option<f64>,
}

/// Usage summary returned by `TogetherLink` `/api/cli/usage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageSummary {
    pub window: String,
    pub stale: bool,
    pub total_cost_usd: Option<f64>,
    pub total_tokens: Option<u64>,
    pub session_count: Option<u64>,
    pub image_cost_usd: Option<f64>,
    pub raw: Value,
}

/// Image generation/edit request parameters.
#[derive(Debug, Clone)]
pub struct ImageRequest {
    pub prompt: String,
    pub input_images: Vec<String>,
    pub aspect: Option<String>,
    pub quality: String,
    pub seed: Option<i64>,
    pub session_id: Option<String>,
}

/// Image generation/edit response payload.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageResponse {
    pub b64_json: Option<String>,
    pub url: Option<String>,
    pub model: Option<String>,
    pub raw: Value,
}

/// Typed gateway error that never exposes secret values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayError {
    Http {
        status: u16,
        code: Option<String>,
        message: String,
    },
    Transport(String),
    InvalidResponse(String),
    IntegrityMismatch {
        expected: String,
        actual: String,
    },
    Validation(String),
}

impl std::fmt::Display for GatewayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http {
                status,
                code,
                message,
            } => {
                if let Some(code) = code {
                    write!(f, "gateway HTTP {status} ({code}): {message}")
                } else {
                    write!(f, "gateway HTTP {status}: {message}")
                }
            }
            Self::Transport(msg) => write!(f, "gateway transport error: {msg}"),
            Self::InvalidResponse(msg) => write!(f, "invalid gateway response: {msg}"),
            Self::IntegrityMismatch { expected, actual } => {
                write!(
                    f,
                    "SHA-256 integrity mismatch: expected {expected}, got {actual}"
                )
            }
            Self::Validation(msg) => write!(f, "validation error: {msg}"),
        }
    }
}

/// Whether an HTTP status + error code may be retried per `together-ai` `SKILL.md`.
pub fn is_retryable_status(status: u16, code: Option<&str>) -> bool {
    if matches!(status, 400..=404) {
        return false;
    }
    if status == 429 || (500..600).contains(&status) {
        return true;
    }
    status == 409 && code == Some("endpoint_not_ready")
}

/// Pure-Rust HTTP client for the `TogetherLink` gateway.
#[derive(Debug, Clone)]
pub struct GatewayClient {
    base_url: String,
    timeout: Duration,
}

impl GatewayClient {
    pub fn new(base_url: &str) -> Result<Self, GatewayError> {
        let safe = validate_safe_url("gateway URL", base_url).map_err(GatewayError::Validation)?;
        Ok(Self {
            base_url: safe,
            timeout: Duration::from_secs(15),
        })
    }

    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn agent(&self) -> ureq::Agent {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(self.timeout))
            .http_status_as_error(false)
            .build();
        ureq::Agent::new_with_config(config)
    }

    /// Probes `GET /healthz`.
    pub fn healthz(&self) -> Result<u16, GatewayError> {
        let url = format!("{}/healthz", self.base_url);
        let resp = self
            .agent()
            .get(&url)
            .header("User-Agent", user_agent())
            .call()
            .map_err(|e| GatewayError::Transport(e.to_string()))?;
        Ok(resp.status().as_u16())
    }

    /// Fetches and validates a release manifest JSON (e.g., `/latest.json`).
    pub fn fetch_manifest(&self, manifest_url: &str) -> Result<ReleaseManifest, GatewayError> {
        let safe_url =
            validate_safe_url("manifest URL", manifest_url).map_err(GatewayError::Validation)?;
        let (status, _stale, body) = self.request_with_retry("GET", &safe_url, None, &[], None)?;
        if status != 200 {
            return Err(parse_http_error(status, &body));
        }
        let manifest: ReleaseManifest = serde_json::from_str(&body)
            .map_err(|e| GatewayError::InvalidResponse(format!("manifest JSON: {e}")))?;
        if let Some(sha) = &manifest.sha256
            && !is_valid_sha256_hex(sha)
        {
            return Err(GatewayError::InvalidResponse(format!(
                "manifest sha256 is not 64 hex chars: {sha:?}"
            )));
        }
        validate_safe_url("manifest bundle URL", &manifest.url)
            .map_err(GatewayError::Validation)?;
        Ok(manifest)
    }

    /// Downloads a bundle URL and verifies its SHA-256 digest matches `expected_sha256`.
    pub fn fetch_verified_bytes(
        &self,
        url: &str,
        expected_sha256: &str,
    ) -> Result<Vec<u8>, GatewayError> {
        let safe_url = validate_safe_url("bundle URL", url).map_err(GatewayError::Validation)?;
        let expected = expected_sha256.trim().to_ascii_lowercase();
        if !is_valid_sha256_hex(&expected) {
            return Err(GatewayError::Validation(format!(
                "expected sha256 must be 64 hex chars, got {expected_sha256:?}"
            )));
        }
        let resp = self
            .agent()
            .get(&safe_url)
            .header("User-Agent", user_agent())
            .call()
            .map_err(|e| GatewayError::Transport(e.to_string()))?;
        let status = resp.status().as_u16();
        if status != 200 {
            let body = resp.into_body().read_to_string().unwrap_or_default();
            return Err(parse_http_error(status, &body));
        }
        let bytes = resp
            .into_body()
            .with_config()
            .limit(16 * 1024 * 1024)
            .read_to_vec()
            .map_err(|e| GatewayError::Transport(e.to_string()))?;
        let actual = sha256_hex(&bytes);
        if actual != expected {
            return Err(GatewayError::IntegrityMismatch { expected, actual });
        }
        Ok(bytes)
    }

    /// Fetches `/v1/models` with the caller's Together API key.
    pub fn list_models(&self, api_key: &Secret) -> Result<Vec<GatewayModel>, GatewayError> {
        let url = format!("{}/v1/models", self.base_url);
        let (status, _stale, body) =
            self.request_with_retry("GET", &url, Some(api_key), &[], None)?;
        if status != 200 {
            return Err(parse_http_error(status, &body));
        }
        let value: Value = serde_json::from_str(&body)
            .map_err(|e| GatewayError::InvalidResponse(format!("models JSON: {e}")))?;
        let arr = value
            .get("data")
            .and_then(Value::as_array)
            .or_else(|| value.get("models").and_then(Value::as_array))
            .or_else(|| value.as_array())
            .ok_or_else(|| {
                GatewayError::InvalidResponse("expected model array in response".to_owned())
            })?;

        let mut models = Vec::with_capacity(arr.len());
        for item in arr {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            let pricing = item.get("pricing");
            models.push(GatewayModel {
                id: id.to_owned(),
                display_name: item
                    .get("display_name")
                    .or_else(|| item.get("name"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                claude_tier: item
                    .get("claude_tier")
                    .or_else(|| item.get("tier"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                context_length: item
                    .get("context_length")
                    .or_else(|| item.get("context"))
                    .and_then(Value::as_u64),
                input_per_million: pricing
                    .and_then(|p| p.get("input"))
                    .or_else(|| item.get("input_per_million"))
                    .and_then(Value::as_f64),
                cache_per_million: pricing
                    .and_then(|p| p.get("cache"))
                    .or_else(|| pricing.and_then(|p| p.get("cached_input")))
                    .or_else(|| item.get("cache_per_million"))
                    .and_then(Value::as_f64),
                output_per_million: pricing
                    .and_then(|p| p.get("output"))
                    .or_else(|| item.get("output_per_million"))
                    .and_then(Value::as_f64),
            });
        }
        Ok(models)
    }

    /// Validates an API key against `/api/cli/me` (falls back to `/v1/models` if `/api/cli/me` returns 404).
    pub fn whoami(&self, api_key: &Secret) -> Result<Value, GatewayError> {
        let me_url = format!("{}/api/cli/me", self.base_url);
        let (status, _stale, body) =
            self.request_with_retry("GET", &me_url, Some(api_key), &[], None)?;
        if status == 200 {
            return serde_json::from_str(&body)
                .map_err(|e| GatewayError::InvalidResponse(format!("/api/cli/me JSON: {e}")));
        }
        if status == 404 {
            let models = self.list_models(api_key)?;
            return Ok(
                json!({ "ok": true, "verified_via": "/v1/models", "model_count": models.len() }),
            );
        }
        Err(parse_http_error(status, &body))
    }

    /// Queries `/api/cli/usage?last=<window>` (e.g., `7d`, `30d`, or a session id).
    pub fn usage(
        &self,
        api_key: &Secret,
        window: &str,
        session_id: Option<&str>,
    ) -> Result<UsageSummary, GatewayError> {
        let clean_window = window.trim();
        if clean_window.is_empty()
            || !clean_window
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(GatewayError::Validation(format!(
                "invalid usage window: {window:?}"
            )));
        }
        let mut url = format!("{}/api/cli/usage?last={clean_window}", self.base_url);
        let mut extra_headers: Vec<(&str, String)> = Vec::new();
        if let Some(sid) = session_id {
            let _ = write!(&mut url, "&session_id={sid}");
            extra_headers.push(("x-togetherlink-session-id", sid.to_owned()));
        }
        let (status, stale, body) =
            self.request_with_retry("GET", &url, Some(api_key), &extra_headers, None)?;
        if status != 200 {
            return Err(parse_http_error(status, &body));
        }
        let raw: Value = serde_json::from_str(&body)
            .map_err(|e| GatewayError::InvalidResponse(format!("usage JSON: {e}")))?;
        Ok(UsageSummary {
            window: clean_window.to_owned(),
            stale,
            total_cost_usd: raw
                .get("total_cost_usd")
                .or_else(|| raw.get("totalCostUsd"))
                .or_else(|| raw.get("cost_usd"))
                .and_then(Value::as_f64),
            total_tokens: raw
                .get("total_tokens")
                .or_else(|| raw.get("totalTokens"))
                .and_then(Value::as_u64),
            session_count: raw
                .get("session_count")
                .or_else(|| raw.get("sessions"))
                .and_then(Value::as_u64),
            image_cost_usd: raw
                .get("image_cost_usd")
                .or_else(|| raw.get("imageCostUsd"))
                .and_then(Value::as_f64),
            raw,
        })
    }

    /// Calls `POST /v1/images/generations` for `image generate` / `image edit`.
    pub fn generate_or_edit_image(
        &self,
        api_key: &Secret,
        req: &ImageRequest,
    ) -> Result<ImageResponse, GatewayError> {
        if req.prompt.trim().is_empty() {
            return Err(GatewayError::Validation(
                "--prompt must not be empty".to_owned(),
            ));
        }
        if !VALID_IMAGE_QUALITIES.contains(&req.quality.as_str()) {
            return Err(GatewayError::Validation(format!(
                "invalid --quality {:?}; expected one of: {}",
                req.quality,
                VALID_IMAGE_QUALITIES.join(", ")
            )));
        }
        if let Some(aspect) = &req.aspect
            && !VALID_ASPECT_RATIOS.contains(&aspect.as_str())
        {
            return Err(GatewayError::Validation(format!(
                "invalid --aspect {:?}; expected one of: {}",
                aspect,
                VALID_ASPECT_RATIOS.join(", ")
            )));
        }

        let mut payload = serde_json::Map::new();
        payload.insert("prompt".to_owned(), Value::String(req.prompt.clone()));
        payload.insert("quality".to_owned(), Value::String(req.quality.clone()));
        payload.insert(
            "response_format".to_owned(),
            Value::String("b64_json".to_owned()),
        );
        if let Some(aspect) = &req.aspect {
            payload.insert("aspect_ratio".to_owned(), Value::String(aspect.clone()));
        }
        if let Some(seed) = req.seed {
            payload.insert("seed".to_owned(), Value::from(seed));
        }
        if !req.input_images.is_empty() {
            let mut encoded_refs = Vec::with_capacity(req.input_images.len());
            for path_str in &req.input_images {
                let path = Path::new(path_str);
                let bytes = fs::read(path).map_err(|e| {
                    GatewayError::Validation(format!("cannot read --image {}: {e}", path.display()))
                })?;
                encoded_refs.push(Value::String(base64_encode(&bytes)));
            }
            payload.insert("image_b64".to_owned(), Value::Array(encoded_refs));
        }

        let mut extra_headers = vec![("x-togetherlink-image-quality", req.quality.clone())];
        if let Some(seed) = req.seed {
            extra_headers.push(("x-togetherlink-image-seed", seed.to_string()));
        }
        if let Some(sid) = &req.session_id {
            extra_headers.push(("x-togetherlink-session-id", sid.clone()));
        }

        let url = format!("{}/v1/images/generations", self.base_url);
        let body_str = serde_json::to_string(&Value::Object(payload))
            .map_err(|e| GatewayError::Validation(e.to_string()))?;
        let (status, _stale, resp_body) =
            self.request_with_retry("POST", &url, Some(api_key), &extra_headers, Some(&body_str))?;
        if status != 200 {
            return Err(parse_http_error(status, &resp_body));
        }
        let raw: Value = serde_json::from_str(&resp_body)
            .map_err(|e| GatewayError::InvalidResponse(format!("image JSON: {e}")))?;
        let first = raw
            .get("data")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first());
        Ok(ImageResponse {
            b64_json: first
                .and_then(|d| d.get("b64_json"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            url: first
                .and_then(|d| d.get("url"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            model: raw
                .get("model")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            raw,
        })
    }

    fn request_with_retry(
        &self,
        method: &str,
        url: &str,
        api_key: Option<&Secret>,
        extra_headers: &[(&str, String)],
        json_body: Option<&str>,
    ) -> Result<(u16, bool, String), GatewayError> {
        let agent = self.agent();
        let mut attempt: u32 = 0;
        loop {
            let result = match method {
                "GET" => {
                    let mut req = agent
                        .get(url)
                        .header("User-Agent", user_agent())
                        .header("Accept", "application/json")
                        .header(
                            "x-togetherlink",
                            concat!("mad-together/", env!("CARGO_PKG_VERSION")),
                        );
                    if let Some(key) = api_key {
                        req = req.header("Authorization", &format!("Bearer {}", key.expose()));
                    }
                    for (name, val) in extra_headers {
                        req = req.header(*name, val);
                    }
                    req.call()
                }
                "POST" => {
                    let mut req = agent
                        .post(url)
                        .header("User-Agent", user_agent())
                        .header("Accept", "application/json")
                        .header("Content-Type", "application/json")
                        .header(
                            "x-togetherlink",
                            concat!("mad-together/", env!("CARGO_PKG_VERSION")),
                        );
                    if let Some(key) = api_key {
                        req = req.header("Authorization", &format!("Bearer {}", key.expose()));
                    }
                    for (name, val) in extra_headers {
                        req = req.header(*name, val);
                    }
                    req.send(json_body.unwrap_or("{}"))
                }
                other => {
                    return Err(GatewayError::Validation(format!(
                        "unsupported HTTP method {other}"
                    )));
                }
            };

            match result {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    let stale = resp
                        .headers()
                        .get("x-tlink-usage-stale")
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
                    let body = resp
                        .into_body()
                        .with_config()
                        .limit(8 * 1024 * 1024)
                        .read_to_string()
                        .unwrap_or_default();
                    let err_code = extract_error_code(&body);
                    if is_retryable_status(status, err_code.as_deref())
                        && attempt < MAX_TRANSIENT_RETRIES
                    {
                        attempt += 1;
                        thread::sleep(Duration::from_millis(200 * u64::from(attempt)));
                        continue;
                    }
                    return Ok((status, stale, body));
                }
                Err(error) => {
                    if attempt < MAX_TRANSIENT_RETRIES {
                        attempt += 1;
                        thread::sleep(Duration::from_millis(200 * u64::from(attempt)));
                        continue;
                    }
                    return Err(GatewayError::Transport(error.to_string()));
                }
            }
        }
    }
}

fn user_agent() -> &'static str {
    concat!("mad-together/", env!("CARGO_PKG_VERSION"))
}

fn extract_error_code(body: &str) -> Option<String> {
    let val: Value = serde_json::from_str(body).ok()?;
    val.get("error")
        .and_then(|e| e.get("code").or_else(|| e.get("type")))
        .or_else(|| val.get("code"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

fn parse_http_error(status: u16, body: &str) -> GatewayError {
    if let Ok(val) = serde_json::from_str::<Value>(body) {
        let code = val
            .get("error")
            .and_then(|e| e.get("code").or_else(|| e.get("type")))
            .or_else(|| val.get("code"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let message = val
            .get("error")
            .and_then(|e| e.get("message").or(Some(e)))
            .and_then(Value::as_str)
            .or_else(|| val.get("message").and_then(Value::as_str))
            .map_or_else(|| body.trim().to_owned(), ToOwned::to_owned);
        return GatewayError::Http {
            status,
            code,
            message,
        };
    }
    GatewayError::Http {
        status,
        code: None,
        message: body.trim().to_owned(),
    }
}

pub fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Pure-Rust standard Base64 encoder (avoids adding an extra crate dependency).
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(*chunk.first().unwrap_or(&0));
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        let idx0 = usize::try_from((n >> 18) & 0x3f).unwrap_or(0);
        let idx1 = usize::try_from((n >> 12) & 0x3f).unwrap_or(0);
        let idx2 = usize::try_from((n >> 6) & 0x3f).unwrap_or(0);
        let idx3 = usize::try_from(n & 0x3f).unwrap_or(0);
        out.push(char::from(*TABLE.get(idx0).unwrap_or(&b'A')));
        out.push(char::from(*TABLE.get(idx1).unwrap_or(&b'A')));
        if chunk.len() > 1 {
            out.push(char::from(*TABLE.get(idx2).unwrap_or(&b'A')));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(*TABLE.get(idx3).unwrap_or(&b'A')));
        } else {
            out.push('=');
        }
    }
    out
}

/// Pure-Rust standard Base64 decoder for saving generated `b64_json` PNG outputs.
pub fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return Err("invalid base64 length".to_owned());
    }
    let decode_byte = |b: u8| -> Result<u8, String> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(format!("invalid base64 byte: {b}")),
        }
    };
    let mut out = Vec::with_capacity((clean.len().div_ceil(4)) * 3);
    let (chunks, _) = clean.as_chunks::<4>();
    for &[c0, c1, c2, c3] in chunks {
        let v0 = u32::from(decode_byte(c0)?);
        let v1 = u32::from(decode_byte(c1)?);
        let v2 = if c2 == b'=' {
            0
        } else {
            u32::from(decode_byte(c2)?)
        };
        let v3 = if c3 == b'=' {
            0
        } else {
            u32::from(decode_byte(c3)?)
        };
        let n = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
        out.push(u8::try_from((n >> 16) & 0xff).unwrap_or(0));
        if c2 != b'=' {
            out.push(u8::try_from((n >> 8) & 0xff).unwrap_or(0));
        }
        if c3 != b'=' {
            out.push(u8::try_from(n & 0xff).unwrap_or(0));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::io::{Read, Write};
    use std::net::TcpListener;

    use super::*;

    #[test]
    fn retry_rules_follow_together_skill_md() {
        for status in [400, 401, 402, 403, 404] {
            assert!(
                !is_retryable_status(status, None),
                "status {status} must never retry"
            );
        }
        assert!(is_retryable_status(429, None));
        assert!(is_retryable_status(503, None));
        assert!(is_retryable_status(409, Some("endpoint_not_ready")));
        assert!(!is_retryable_status(409, Some("conflict")));
    }

    #[test]
    fn base64_roundtrips_binary_payloads() {
        for payload in [
            b"".as_slice(),
            b"a",
            b"ab",
            b"abc",
            b"\x89PNG\r\n\x1a\n\x00\xff",
        ] {
            let encoded = base64_encode(payload);
            let decoded = base64_decode(&encoded).unwrap();
            assert_eq!(decoded, payload);
        }
    }

    fn spawn_single_response(
        status_line: &'static str,
        extra_headers: &'static str,
        body: &'static str,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{extra_headers}\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn loopback_mock_gateway_models_usage_and_401_non_retry() {
        let models_url = spawn_single_response(
            "200 OK",
            "",
            r#"{"data":[{"id":"zai-org/GLM-5.3","display_name":"GLM 5.3","claude_tier":"Fable","context_length":1000000,"pricing":{"input":1.4,"cache":0.26,"output":4.4}}]}"#,
        );
        let client = GatewayClient::new(&models_url).unwrap();
        let models = client.list_models(&Secret::new("test-key")).unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models.first().unwrap().id, "zai-org/GLM-5.3");
        assert_eq!(
            models.first().unwrap().claude_tier.as_deref(),
            Some("Fable")
        );

        let usage_url = spawn_single_response(
            "200 OK",
            "x-tlink-usage-stale: true\r\n",
            r#"{"total_cost_usd":1.23,"total_tokens":42000,"session_count":3}"#,
        );
        let usage = GatewayClient::new(&usage_url)
            .unwrap()
            .usage(&Secret::new("test-key"), "7d", None)
            .unwrap();
        assert!(usage.stale);
        assert_eq!(usage.total_tokens, Some(42_000));

        let unauth_url = spawn_single_response(
            "401 Unauthorized",
            "",
            r#"{"error":{"code":"invalid_api_key","message":"bad key"}}"#,
        );
        let err = GatewayClient::new(&unauth_url)
            .unwrap()
            .list_models(&Secret::new("bad"))
            .unwrap_err();
        assert!(matches!(err, GatewayError::Http { status: 401, .. }));
    }
}
