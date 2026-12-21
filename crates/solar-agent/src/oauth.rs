use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use base64::Engine;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::types::{ProviderKind, enriched_shell_path, resolve_cli_binary};

const QWEN_OAUTH_CLIENT_ID: &str = "f0304373b74a44d2b584a3fb70ca9e56";
const QWEN_OAUTH_SCOPE: &str = "openid profile email model.completion";
const QWEN_OAUTH_UA: &str = "QwenCode/0.5.0 (Macintosh; arm64)";

const KIMI_OAUTH_CLIENT_ID: &str = "17e5f671-d194-4dfb-9706-5516cb48c098";
const KIMI_OAUTH_PLATFORM: &str = "kimi_cli";
const KIMI_OAUTH_VERSION: &str = "1.3.0";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderAuthRecord {
    pub provider: ProviderKind,
    pub access_token: String,
    pub auth_method: String,
    pub account_label: Option<String>,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub api_base_url: Option<String>,
    #[serde(default)]
    pub model_override: Option<String>,
    pub updated_at: DateTime<Utc>,
}

/// Resolved authentication metadata for invoking a provider.
#[derive(Debug, Clone)]
pub struct ResolvedProviderAuth {
    pub token: String,
    pub auth_method: String,
    pub api_base_url: Option<String>,
    pub model_override: Option<String>,
    pub account_label: Option<String>,
}

/// Persistent credential store (`~/Library/Application Support/Solar/provider_auth.json`, mode 0600)
/// holding OAuth-exchanged tokens and user-saved provider keys.
#[derive(Debug, Clone)]
pub struct ProviderAuthStore {
    path: PathBuf,
    records: HashMap<String, ProviderAuthRecord>,
}

impl ProviderAuthStore {
    pub fn default_path() -> PathBuf {
        dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Solar")
            .join("provider_auth.json")
    }

    pub fn load_default() -> Self {
        Self::load_from(Self::default_path())
    }

    pub fn load_from(path: PathBuf) -> Self {
        let records = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<HashMap<String, ProviderAuthRecord>>(&raw).ok())
            .unwrap_or_default();
        Self { path, records }
    }

    pub fn get(&self, provider: ProviderKind) -> Option<&ProviderAuthRecord> {
        self.records.get(provider.slug())
    }

    pub fn save_token(
        &mut self,
        provider: ProviderKind,
        token: impl Into<String>,
        auth_method: impl Into<String>,
        account_label: Option<String>,
    ) -> ProviderAuthRecord {
        self.save_record(ProviderAuthRecord {
            provider,
            access_token: token.into().trim().to_owned(),
            auth_method: auth_method.into(),
            account_label,
            refresh_token: None,
            api_base_url: None,
            model_override: None,
            updated_at: Utc::now(),
        })
    }

    pub fn save_record(&mut self, record: ProviderAuthRecord) -> ProviderAuthRecord {
        self.records
            .insert(record.provider.slug().to_owned(), record.clone());
        self.persist();
        record
    }

    pub fn remove(&mut self, provider: ProviderKind) -> bool {
        let removed = self.records.remove(provider.slug()).is_some();
        if removed {
            self.persist();
        }
        removed
    }

    pub fn is_connected(&self, provider: ProviderKind) -> bool {
        self.get(provider)
            .map(|r| !r.access_token.trim().is_empty())
            .unwrap_or(false)
    }

    fn persist(&self) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.records) {
            let _ = std::fs::write(&self.path, json);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(
                    &self.path,
                    std::fs::Permissions::from_mode(0o600),
                );
            }
        }
    }
}

/// Resolve full auth credentials (token + optional OAuth endpoint/model overrides) from
/// `ProviderAuthStore` first, then standard CLI OAuth files (`~/.qwen/oauth_creds.json`),
/// then environment variables.
pub fn resolve_provider_auth(provider: ProviderKind) -> Option<ResolvedProviderAuth> {
    let store = ProviderAuthStore::load_default();
    if let Some(rec) = store.get(provider)
        && !rec.access_token.trim().is_empty()
    {
        return Some(ResolvedProviderAuth {
            token: rec.access_token.clone(),
            auth_method: rec.auth_method.clone(),
            api_base_url: rec.api_base_url.clone(),
            model_override: rec.model_override.clone(),
            account_label: rec.account_label.clone(),
        });
    }

    // Auto-detect existing Codex / ChatGPT OAuth credentials (`~/.codex/auth.json`)
    if provider == ProviderKind::OpenAi
        && let Some(home) = dirs::home_dir()
        && let Ok(raw) = std::fs::read_to_string(home.join(".codex").join("auth.json"))
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        && let Some(tok) = val
            .get("OPENAI_API_KEY")
            .or_else(|| val.get("access_token"))
            .or_else(|| val.get("tokens").and_then(|t| t.get("access_token")))
            .and_then(|v| v.as_str())
        && !tok.trim().is_empty()
    {
        return Some(ResolvedProviderAuth {
            token: tok.trim().to_owned(),
            auth_method: "codex_auth".into(),
            api_base_url: None,
            model_override: None,
            account_label: Some("ChatGPT (~/.codex)".into()),
        });
    }

    // Auto-detect existing Qwen OAuth credentials written by qwen-code (`~/.qwen/oauth_creds.json`)
    if provider == ProviderKind::Qwen
        && let Some(home) = dirs::home_dir()
        && let Ok(raw) = std::fs::read_to_string(home.join(".qwen").join("oauth_creds.json"))
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        && let Some(tok) = val.get("access_token").and_then(|v| v.as_str())
        && !tok.trim().is_empty()
    {
        let base_url = val
            .get("resource_url")
            .and_then(|v| v.as_str())
            .map(normalize_qwen_resource_url)
            .unwrap_or_else(|| "https://portal.qwen.ai/v1".to_owned());
        return Some(ResolvedProviderAuth {
            token: tok.to_owned(),
            auth_method: "oauth_device".into(),
            api_base_url: Some(base_url),
            model_override: Some("qwen3-coder-plus".into()),
            account_label: Some("Qwen OAuth (~/.qwen)".into()),
        });
    }

    for env_name in provider.env_key_names() {
        if let Some(val) = lookup_env_var(env_name) {
            return Some(ResolvedProviderAuth {
                token: val,
                auth_method: "env".into(),
                api_base_url: None,
                model_override: None,
                account_label: Some(format!("env ({env_name})")),
            });
        }
    }
    None
}

/// Reads an environment variable from the current process environment first, then
/// falls back to exported `KEY=VALUE` assignments in the user's shell rc files
/// (`~/.zshrc`, `~/.zprofile`, `~/.zshenv`, `~/.bash_profile`, `~/.bashrc`, `~/.env`)
/// so macOS `.app` bundles launched from Finder/Dock still pick up `OPENROUTER_API_KEY` etc.
pub(crate) fn lookup_env_var(name: &str) -> Option<String> {
    if let Ok(val) = std::env::var(name)
        && !val.trim().is_empty()
    {
        return Some(val.trim().to_owned());
    }
    let home = dirs::home_dir()?;
    for file in [
        ".zshenv",
        ".zprofile",
        ".zshrc",
        ".bash_profile",
        ".bashrc",
        ".env",
    ] {
        let Ok(content) = std::fs::read_to_string(home.join(file)) else {
            continue;
        };
        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let stripped = line.strip_prefix("export ").map(str::trim).unwrap_or(line);
            let Some((k, v)) = stripped.split_once('=') else {
                continue;
            };
            if k.trim() != name {
                continue;
            }
            let cleaned = v
                .split(" #")
                .next()
                .unwrap_or(v)
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .trim();
            if !cleaned.is_empty() && !cleaned.starts_with('$') {
                return Some(cleaned.to_owned());
            }
        }
    }
    None
}

/// Resolve an API key / OAuth token for `provider` from `ProviderAuthStore` first,
/// then from environment variables.
pub fn resolve_provider_token(provider: ProviderKind) -> Option<String> {
    resolve_provider_auth(provider).map(|a| a.token)
}

fn normalize_qwen_resource_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    if with_scheme.ends_with("/v1") {
        with_scheme
    } else {
        format!("{with_scheme}/v1")
    }
}

/// Query any OpenAI-compatible `GET <base_url>/models` endpoint and return discovered model IDs.
pub async fn fetch_openai_compatible_models(
    base_url: &str,
    api_key: Option<&str>,
) -> Result<Vec<String>, String> {
    let url = format!("{}/models", base_url.trim().trim_end_matches('/'));
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = http.get(&url).header("Accept", "application/json");
    if let Some(key) = api_key
        && !key.trim().is_empty()
    {
        req = req.bearer_auth(key.trim());
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Failed to reach {url}: {e}"))?;
    let status = resp.status();
    let data: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid /models response ({status}): {e}"))?;
    if !status.is_success() {
        return Err(format!("GET {url} returned {status}: {data}"));
    }
    let mut models: Vec<String> = data
        .get("data")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("id").and_then(|v| v.as_str()).map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default();
    models.sort();
    models.dedup();
    Ok(models)
}

/// Generate a RFC 7636 PKCE `(code_verifier, code_challenge_s256)` pair.
pub fn generate_pkce_pair() -> (String, String) {
    let raw = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw.as_bytes());
    let digest = sha256(verifier.as_bytes());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
    (verifier, challenge)
}

/// Outcome returned when starting a provider sign-in / OAuth flow inside Solar.
pub enum OAuthLaunch {
    /// Real localhost PKCE OAuth flow: open `authorize_url` in a Solar tab; `rx` resolves
    /// automatically once the user approves and the callback completes.
    PkceCallback {
        authorize_url: String,
        rx: oneshot::Receiver<Result<ProviderAuthRecord, String>>,
    },
    /// Real RFC 8628 OAuth 2.0 Device Authorization flow (Kimi, Qwen): open `verification_url`
    /// in a Solar tab and display `user_code`; `rx` resolves automatically as soon as the user
    /// approves in the browser tab.
    DeviceCode {
        verification_url: String,
        user_code: String,
        rx: oneshot::Receiver<Result<ProviderAuthRecord, String>>,
    },
    /// Authenticated via official local CLI OAuth bridge (Claude.ai OAuth via `claude`,
    /// Gemini / Antigravity OAuth via `agy`).
    CliOAuthBridge {
        record: ProviderAuthRecord,
        message: String,
    },
    /// Provider uses web console sign-in / API key portal: open `signin_url` in a Solar tab
    /// so the user can sign in and paste their key/token into Solar's token field.
    WebSignIn { signin_url: String },
}

/// Start an in-browser OAuth flow for `provider`:
/// - **Kimi**: Real RFC 8628 Device Authorization (`auth.kimi.com`)
/// - **Qwen**: Real RFC 8628 Device Authorization + PKCE (`chat.qwen.ai`)
/// - **Claude**: Official Claude.ai OAuth bridge (`claude auth status` / `claude auth login`)
/// - **Gemini (Antigravity)**: Official Antigravity OAuth bridge (`agy` / `agy login`)
/// - **OpenRouter**: Native localhost PKCE OAuth (`openrouter.ai/auth`)
/// - **Other providers**: Standard PKCE when `SOLAR_<SLUG>_OAUTH_CLIENT_ID` is set, else web sign-in portal.
pub async fn start_provider_auth(provider: ProviderKind) -> Result<OAuthLaunch, String> {
    match provider {
        ProviderKind::Kimi => return start_kimi_device_oauth().await,
        ProviderKind::Qwen => return start_qwen_device_oauth().await,
        ProviderKind::Anthropic => {
            if let Ok(bridge) = start_claude_oauth_bridge().await {
                return Ok(bridge);
            }
        }
        ProviderKind::Gemini => {
            if let Ok(bridge) = start_gemini_antigravity_oauth_bridge().await {
                return Ok(bridge);
            }
        }
        ProviderKind::OpenRouter => return start_openrouter_pkce().await,
        _ => {}
    }

    // Optional standard OAuth 2.0 PKCE when a custom OAuth client ID is configured via env
    let slug_upper = provider.slug().to_ascii_uppercase();
    if let (Ok(client_id), Some((auth_ep, token_ep, scope))) = (
        std::env::var(format!("SOLAR_{slug_upper}_OAUTH_CLIENT_ID")),
        provider.oauth_endpoints(),
    ) && !client_id.trim().is_empty()
    {
        return start_generic_pkce(provider, client_id, auth_ep, token_ep, scope).await;
    }

    Ok(OAuthLaunch::WebSignIn {
        signin_url: provider.signin_url().to_owned(),
    })
}

async fn start_claude_oauth_bridge() -> Result<OAuthLaunch, String> {
    let claude_bin = resolve_cli_binary("claude")
        .ok_or_else(|| "Claude CLI not installed".to_owned())?;

    // Check existing claude.ai OAuth status first
    let status_out = tokio::process::Command::new(&claude_bin)
        .args(["auth", "status"])
        .env("PATH", enriched_shell_path())
        .env_remove("CLAUDECODE")
        .output()
        .await
        .map_err(|e| format!("Failed to check Claude OAuth status: {e}"))?;

    let stdout = String::from_utf8_lossy(&status_out.stdout);
    let parsed = serde_json::from_str::<serde_json::Value>(stdout.trim()).ok();
    let logged_in = parsed
        .as_ref()
        .and_then(|v| v.get("loggedIn"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    if logged_in {
        let email = parsed
            .as_ref()
            .and_then(|v| v.get("email"))
            .and_then(|v| v.as_str())
            .map(ToOwned::to_owned);
        let auth_method = parsed
            .as_ref()
            .and_then(|v| v.get("authMethod"))
            .and_then(|v| v.as_str())
            .unwrap_or("claude.ai");
        let label = match &email {
            Some(e) => format!("{auth_method} ({e})"),
            None => format!("{auth_method} OAuth"),
        };
        let mut store = ProviderAuthStore::load_default();
        let record = store.save_record(ProviderAuthRecord {
            provider: ProviderKind::Anthropic,
            access_token: "oauth:claude_cli".into(),
            auth_method: "oauth_cli".into(),
            account_label: Some(label.clone()),
            refresh_token: None,
            api_base_url: None,
            model_override: None,
            updated_at: Utc::now(),
        });
        return Ok(OAuthLaunch::CliOAuthBridge {
            record,
            message: format!("Claude connected via {label}! Ready to chat."),
        });
    }

    // Not signed in yet: launch `claude auth login` in background to open official browser OAuth
    let _ = tokio::process::Command::new(&claude_bin)
        .args(["auth", "login"])
        .env("PATH", enriched_shell_path())
        .env_remove("CLAUDECODE")
        .spawn();
    Err("Launched `claude auth login` — complete sign-in in your browser, then click OAuth again.".into())
}

async fn start_gemini_antigravity_oauth_bridge() -> Result<OAuthLaunch, String> {
    let agy_bin = resolve_cli_binary("agy")
        .ok_or_else(|| "Antigravity CLI (`agy`) not installed".to_owned())?;

    let models_out = tokio::time::timeout(
        Duration::from_secs(12),
        tokio::process::Command::new(&agy_bin)
            .arg("models")
            .env("PATH", enriched_shell_path())
            .output(),
    )
    .await
    .map_err(|_| "Timed out checking Antigravity OAuth session".to_owned())?
    .map_err(|e| format!("Failed to check Antigravity OAuth: {e}"))?;

    let stdout = String::from_utf8_lossy(&models_out.stdout);
    if models_out.status.success() && stdout.to_lowercase().contains("gemini") {
        let mut store = ProviderAuthStore::load_default();
        let record = store.save_record(ProviderAuthRecord {
            provider: ProviderKind::Gemini,
            access_token: "oauth:antigravity".into(),
            auth_method: "oauth_antigravity".into(),
            account_label: Some("Gemini (Antigravity OAuth)".into()),
            refresh_token: None,
            api_base_url: None,
            model_override: None,
            updated_at: Utc::now(),
        });
        return Ok(OAuthLaunch::CliOAuthBridge {
            record,
            message: "Gemini connected via Antigravity OAuth! Ready to chat.".into(),
        });
    }

    // Not logged in yet: launch `agy login`
    let _ = tokio::process::Command::new(&agy_bin)
        .arg("login")
        .env("PATH", enriched_shell_path())
        .spawn();
    Err("Launched `agy login` — complete Antigravity OAuth sign-in, then click OAuth again.".into())
}

async fn start_kimi_device_oauth() -> Result<OAuthLaunch, String> {
    let http = reqwest::Client::new();
    let device_id = format!("solar-{}", Uuid::new_v4().simple());
    let resp = http
        .post("https://auth.kimi.com/api/oauth/device_authorization")
        .header("Accept", "application/json")
        .header("User-Agent", "KimiCLI/1.3.0")
        .header("X-Msh-Platform", KIMI_OAUTH_PLATFORM)
        .header("X-Msh-Version", KIMI_OAUTH_VERSION)
        .header("X-Msh-Device-Name", "Solar-macOS")
        .header("X-Msh-Device-Model", "macOS-arm64")
        .header("X-Msh-Device-Id", &device_id)
        .form(&[("client_id", KIMI_OAUTH_CLIENT_ID)])
        .send()
        .await
        .map_err(|e| format!("Kimi OAuth request failed: {e}"))?;

    let status = resp.status();
    let data: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("Kimi OAuth invalid JSON ({status}): {e}"))?;
    if !status.is_success() {
        return Err(format!("Kimi OAuth device start failed ({status}): {data}"));
    }

    let device_code = data
        .get("device_code")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Kimi OAuth response missing device_code".to_owned())?
        .to_owned();
    let user_code = data
        .get("user_code")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_owned();
    let verification_url = data
        .get("verification_uri_complete")
        .or_else(|| data.get("verification_uri"))
        .and_then(|v| v.as_str())
        .unwrap_or("https://www.kimi.com/code/authorize_device")
        .to_owned();
    let interval = data.get("interval").and_then(|v| v.as_u64()).unwrap_or(5).max(2);
    let expires_in = data.get("expires_in").and_then(|v| v.as_u64()).unwrap_or(600).min(600);

    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(expires_in);
        let mut poll_secs = interval;
        while tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_secs(poll_secs)).await;
            let poll = http
                .post("https://auth.kimi.com/api/oauth/token")
                .header("Accept", "application/json")
                .header("User-Agent", "KimiCLI/1.3.0")
                .header("X-Msh-Platform", KIMI_OAUTH_PLATFORM)
                .header("X-Msh-Version", KIMI_OAUTH_VERSION)
                .header("X-Msh-Device-Name", "Solar-macOS")
                .header("X-Msh-Device-Model", "macOS-arm64")
                .header("X-Msh-Device-Id", &device_id)
                .form(&[
                    ("client_id", KIMI_OAUTH_CLIENT_ID),
                    ("device_code", device_code.as_str()),
                    ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ])
                .send()
                .await;

            let Ok(r) = poll else {
                continue;
            };
            let json: serde_json::Value = r.json().await.unwrap_or_default();
            if let Some(access_token) = json.get("access_token").and_then(|v| v.as_str())
                && !access_token.is_empty()
            {
                let refresh_token = json
                    .get("refresh_token")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned);
                let mut store = ProviderAuthStore::load_default();
                let rec = store.save_record(ProviderAuthRecord {
                    provider: ProviderKind::Kimi,
                    access_token: access_token.to_owned(),
                    auth_method: "oauth_device".into(),
                    account_label: Some("Kimi OAuth".into()),
                    refresh_token,
                    api_base_url: Some("https://api.kimi.com/coding/v1".into()),
                    model_override: Some("kimi-for-coding".into()),
                    updated_at: Utc::now(),
                });
                let _ = tx.send(Ok(rec));
                return;
            }
            match json.get("error").and_then(|v| v.as_str()) {
                Some("authorization_pending") | None => {}
                Some("slow_down") => poll_secs = (poll_secs + 3).min(15),
                Some("expired_token") => {
                    let _ = tx.send(Err("Kimi OAuth device code expired".into()));
                    return;
                }
                Some(err) => {
                    let desc = json
                        .get("error_description")
                        .and_then(|v| v.as_str())
                        .unwrap_or(err);
                    let _ = tx.send(Err(format!("Kimi OAuth error: {desc}")));
                    return;
                }
            }
        }
        let _ = tx.send(Err("Kimi OAuth timed out waiting for browser approval".into()));
    });

    Ok(OAuthLaunch::DeviceCode {
        verification_url,
        user_code,
        rx,
    })
}

async fn start_qwen_device_oauth() -> Result<OAuthLaunch, String> {
    let http = reqwest::Client::new();
    let (verifier, challenge) = generate_pkce_pair();
    let req_id = Uuid::new_v4().to_string();

    let resp = http
        .post("https://chat.qwen.ai/api/v1/oauth2/device/code")
        .header("Accept", "application/json")
        .header("User-Agent", QWEN_OAUTH_UA)
        .header("x-request-id", &req_id)
        .form(&[
            ("client_id", QWEN_OAUTH_CLIENT_ID),
            ("scope", QWEN_OAUTH_SCOPE),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
        ])
        .send()
        .await
        .map_err(|e| format!("Qwen OAuth request failed: {e}"))?;

    let status = resp.status();
    let data: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("Qwen OAuth invalid JSON ({status}): {e}"))?;
    if !status.is_success() {
        return Err(format!("Qwen OAuth device start failed ({status}): {data}"));
    }

    let device_code = data
        .get("device_code")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Qwen OAuth response missing device_code".to_owned())?
        .to_owned();
    let user_code = data
        .get("user_code")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_owned();
    let verification_url = data
        .get("verification_uri_complete")
        .or_else(|| data.get("verification_uri"))
        .and_then(|v| v.as_str())
        .unwrap_or("https://chat.qwen.ai/authorize")
        .to_owned();
    let interval = data.get("interval").and_then(|v| v.as_u64()).unwrap_or(4).max(2);
    let expires_in = data.get("expires_in").and_then(|v| v.as_u64()).unwrap_or(600).min(600);

    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(expires_in);
        let mut poll_secs = interval;
        while tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_secs(poll_secs)).await;
            let poll_req_id = Uuid::new_v4().to_string();
            let poll = http
                .post("https://chat.qwen.ai/api/v1/oauth2/token")
                .header("Accept", "application/json")
                .header("User-Agent", QWEN_OAUTH_UA)
                .header("x-request-id", &poll_req_id)
                .form(&[
                    ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                    ("client_id", QWEN_OAUTH_CLIENT_ID),
                    ("device_code", device_code.as_str()),
                    ("code_verifier", verifier.as_str()),
                ])
                .send()
                .await;

            let Ok(r) = poll else {
                continue;
            };
            let json: serde_json::Value = r.json().await.unwrap_or_default();
            if let Some(access_token) = json.get("access_token").and_then(|v| v.as_str())
                && !access_token.is_empty()
            {
                let refresh_token = json
                    .get("refresh_token")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned);
                let base_url = json
                    .get("resource_url")
                    .and_then(|v| v.as_str())
                    .map(normalize_qwen_resource_url)
                    .unwrap_or_else(|| "https://portal.qwen.ai/v1".to_owned());
                let mut store = ProviderAuthStore::load_default();
                let rec = store.save_record(ProviderAuthRecord {
                    provider: ProviderKind::Qwen,
                    access_token: access_token.to_owned(),
                    auth_method: "oauth_device".into(),
                    account_label: Some("Qwen OAuth".into()),
                    refresh_token,
                    api_base_url: Some(base_url),
                    model_override: Some("qwen3-coder-plus".into()),
                    updated_at: Utc::now(),
                });
                let _ = tx.send(Ok(rec));
                return;
            }
            match json.get("error").and_then(|v| v.as_str()) {
                Some("authorization_pending") | None => {}
                Some("slow_down") => poll_secs = (poll_secs + 3).min(15),
                Some("expired_token") => {
                    let _ = tx.send(Err("Qwen OAuth device code expired".into()));
                    return;
                }
                Some(err) => {
                    let desc = json
                        .get("error_description")
                        .and_then(|v| v.as_str())
                        .unwrap_or(err);
                    let _ = tx.send(Err(format!("Qwen OAuth error: {desc}")));
                    return;
                }
            }
        }
        let _ = tx.send(Err("Qwen OAuth timed out waiting for browser approval".into()));
    });

    Ok(OAuthLaunch::DeviceCode {
        verification_url,
        user_code,
        rx,
    })
}

async fn start_openrouter_pkce() -> Result<OAuthLaunch, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Failed to bind OAuth callback port: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| e.to_string())?
        .port();
    let callback_url = format!("http://127.0.0.1:{port}/callback");
    let (verifier, challenge) = generate_pkce_pair();

    let mut authorize = url::Url::parse("https://openrouter.ai/auth").unwrap();
    authorize
        .query_pairs_mut()
        .append_pair("callback_url", &callback_url)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");

    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let result = wait_for_callback_code(listener, Duration::from_secs(180)).await;
        match result {
            Ok(code) => {
                let http = reqwest::Client::new();
                let resp = http
                    .post("https://openrouter.ai/api/v1/auth/keys")
                    .json(&serde_json::json!({
                        "code": code,
                        "code_verifier": verifier,
                        "code_challenge_method": "S256"
                    }))
                    .send()
                    .await;
                match resp {
                    Ok(r) if r.status().is_success() => {
                        let json: serde_json::Value = r.json().await.unwrap_or_default();
                        if let Some(key) = json.get("key").and_then(|v| v.as_str()) {
                            let mut store = ProviderAuthStore::load_default();
                            let rec = store.save_token(
                                ProviderKind::OpenRouter,
                                key,
                                "oauth_pkce",
                                Some("OpenRouter OAuth".into()),
                            );
                            let _ = tx.send(Ok(rec));
                        } else {
                            let _ = tx.send(Err("OpenRouter response missing key".into()));
                        }
                    }
                    Ok(r) => {
                        let status = r.status();
                        let body = r.text().await.unwrap_or_default();
                        let _ = tx.send(Err(format!("OpenRouter token exchange failed ({status}): {body}")));
                    }
                    Err(e) => {
                        let _ = tx.send(Err(format!("OpenRouter token exchange error: {e}")));
                    }
                }
            }
            Err(err) => {
                let _ = tx.send(Err(err));
            }
        }
    });

    Ok(OAuthLaunch::PkceCallback {
        authorize_url: authorize.to_string(),
        rx,
    })
}

async fn start_generic_pkce(
    provider: ProviderKind,
    client_id: String,
    auth_endpoint: &'static str,
    token_endpoint: &'static str,
    scope: &'static str,
) -> Result<OAuthLaunch, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Failed to bind OAuth callback port: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let (verifier, challenge) = generate_pkce_pair();
    let state = Uuid::new_v4().simple().to_string();

    let mut authorize = url::Url::parse(auth_endpoint).map_err(|e| e.to_string())?;
    authorize
        .query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &client_id)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("scope", scope)
        .append_pair("state", &state)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");

    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        match wait_for_callback_code(listener, Duration::from_secs(180)).await {
            Ok(code) => {
                let http = reqwest::Client::new();
                let resp = http
                    .post(token_endpoint)
                    .form(&[
                        ("grant_type", "authorization_code"),
                        ("client_id", client_id.as_str()),
                        ("code", code.as_str()),
                        ("redirect_uri", redirect_uri.as_str()),
                        ("code_verifier", verifier.as_str()),
                    ])
                    .send()
                    .await;
                match resp {
                    Ok(r) if r.status().is_success() => {
                        let json: serde_json::Value = r.json().await.unwrap_or_default();
                        if let Some(tok) = json.get("access_token").and_then(|v| v.as_str()) {
                            let mut store = ProviderAuthStore::load_default();
                            let rec = store.save_token(
                                provider,
                                tok,
                                "oauth_pkce",
                                Some(format!("{} OAuth", provider.label())),
                            );
                            let _ = tx.send(Ok(rec));
                        } else {
                            let _ = tx.send(Err("OAuth token response missing access_token".into()));
                        }
                    }
                    Ok(r) => {
                        let _ = tx.send(Err(format!("OAuth exchange failed ({})", r.status())));
                    }
                    Err(e) => {
                        let _ = tx.send(Err(format!("OAuth exchange error: {e}")));
                    }
                }
            }
            Err(err) => {
                let _ = tx.send(Err(err));
            }
        }
    });

    Ok(OAuthLaunch::PkceCallback {
        authorize_url: authorize.to_string(),
        rx,
    })
}

async fn wait_for_callback_code(
    listener: TcpListener,
    timeout: Duration,
) -> Result<String, String> {
    let (mut stream, _) = tokio::time::timeout(timeout, listener.accept())
        .await
        .map_err(|_| "OAuth sign-in timed out after 3 minutes".to_owned())?
        .map_err(|e| format!("Callback accept failed: {e}"))?;

    let mut buf = [0u8; 4096];
    let n = stream
        .read(&mut buf)
        .await
        .map_err(|e| format!("Callback read failed: {e}"))?;
    let req = String::from_utf8_lossy(&buf[..n]);
    let path = req
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/");

    let parsed = url::Url::parse(&format!("http://127.0.0.1{path}"))
        .map_err(|e| format!("Invalid callback URL: {e}"))?;
    let code = parsed
        .query_pairs()
        .find_map(|(k, v)| (k == "code").then(|| v.into_owned()));

    let html = if code.is_some() {
        "<!doctype html><html><body style='font-family:-apple-system,sans-serif;display:flex;height:100vh;align-items:center;justify-content:center;background:#141417;color:#f8f8fa'><div style='text-align:center'><h2 style='color:#F5A939'>Connected to Solar</h2><p style='color:#a6a6b0'>Authentication complete. You can close this tab and return to Solar Agents.</p></div></body></html>"
    } else {
        "<!doctype html><html><body style='font-family:-apple-system,sans-serif;display:flex;height:100vh;align-items:center;justify-content:center;background:#141417;color:#f8f8fa'><div style='text-align:center'><h2>Sign-in incomplete</h2><p style='color:#a6a6b0'>No authorization code was received.</p></div></body></html>"
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        html.len(),
        html
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;

    code.ok_or_else(|| "OAuth callback did not contain a `code` parameter".to_owned())
}

/// Pure-Rust SHA-256 (FIPS 180-4) for RFC 7636 PKCE S256 without external dependencies.
fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, val) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(val);
        }
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}
