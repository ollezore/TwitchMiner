//! Kick REST client + session handling.

use std::sync::RwLock;

use anyhow::{Context, Result, bail};
use miner_common::Settings;
use miner_common::util::{Backoff, Log, data_path, http_client, percent_decode};
use reqwest::{RequestBuilder, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const KICK_URL: &str = "https://kick.com";
pub const KICK_WEB_URL: &str = "https://web.kick.com";
pub const KICK_WS_URL: &str = "https://websockets.kick.com/viewer/v1";
const CLIENT_TOKEN: &str = "e1393935a959b4020a4491574f6490129f678acdaa92760471263db43487f823";
pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36";

#[derive(Debug)]
pub struct AuthError(pub String);

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for AuthError {}

pub fn is_auth_error(e: &anyhow::Error) -> bool {
    e.downcast_ref::<AuthError>().is_some()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    /// Value used for the `Authorization: Bearer` header.
    pub token: String,
    /// All kick.com cookies (name, value) — sent along with requests.
    pub cookies: Vec<(String, String)>,
    pub username: String,
}

impl Session {
    const FILE: &'static str = "session.json";

    pub fn load() -> Self {
        std::fs::read_to_string(data_path(Self::FILE))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }
    pub fn save(&self) {
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(data_path(Self::FILE), s);
        }
    }
    pub fn delete() {
        let _ = std::fs::remove_file(data_path(Self::FILE));
    }

    /// Candidate bearer tokens for a raw `session_token` cookie value
    /// (URL-decoded first, then as-is).
    pub fn token_candidates(raw: &str) -> Vec<String> {
        let raw = raw.trim().to_string();
        let decoded = percent_decode(&raw);
        if decoded != raw { vec![decoded, raw] } else { vec![raw] }
    }
}

pub struct KickApi {
    http: RwLock<reqwest::Client>,
    pub session: RwLock<Session>,
    log: Log,
}

impl KickApi {
    pub fn new(settings: &Settings, log: Log) -> Self {
        Self {
            http: RwLock::new(http_client(settings, USER_AGENT)),
            session: RwLock::new(Session::load()),
            log,
        }
    }

    pub fn rebuild_http(&self, settings: &Settings) {
        *self.http.write().unwrap() = http_client(settings, USER_AGENT);
    }

    pub fn http(&self) -> reqwest::Client {
        self.http.read().unwrap().clone()
    }

    pub fn has_session(&self) -> bool {
        !self.session.read().unwrap().token.is_empty()
    }

    pub fn token(&self) -> String {
        self.session.read().unwrap().token.clone()
    }

    pub fn cookie_header(&self) -> String {
        self.session
            .read()
            .unwrap()
            .cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    fn headers(&self, rb: RequestBuilder, auth: bool) -> RequestBuilder {
        let rb = rb
            .header("Accept", "application/json, text/plain, */*")
            .header("Accept-Language", "en-US,en;q=0.9")
            .header("Origin", KICK_URL)
            .header("Referer", format!("{KICK_URL}/"));
        let cookies = self.cookie_header();
        let rb = if cookies.is_empty() { rb } else { rb.header("Cookie", cookies) };
        if auth {
            rb.header("Authorization", format!("Bearer {}", self.token()))
                .header("X-Client-Token", CLIENT_TOKEN)
        } else {
            rb
        }
    }

    /// Performs a request returning JSON. 401/403 on authenticated calls -> AuthError.
    /// Ok(None) for 404.
    async fn request(
        &self,
        make: impl Fn(&reqwest::Client) -> RequestBuilder,
        auth: bool,
        what: &str,
    ) -> Result<Option<Value>> {
        let mut backoff = Backoff::new(60.0);
        loop {
            let client = self.http();
            let resp = match self.headers(make(&client), auth).send().await {
                Ok(r) => r,
                Err(e) => {
                    if backoff.steps() >= 8 {
                        return Err(e).context(format!("Kick: {what}"));
                    }
                    let d = backoff.next_delay();
                    if backoff.steps() > 1 {
                        self.log.warn(format!("Kick недоступен ({what}), повтор через {} с", d.as_secs()));
                    }
                    tokio::time::sleep(d).await;
                    continue;
                }
            };
            let status = resp.status();
            if auth && (status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN) {
                return Err(AuthError(
                    "Kick отклонил сессию. Импортируйте свежий cookies.txt или session_token.".into(),
                )
                .into());
            }
            if status == StatusCode::NOT_FOUND {
                return Ok(None);
            }
            if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
                if backoff.steps() >= 8 {
                    bail!("Kick: {what}: {status}");
                }
                tokio::time::sleep(backoff.next_delay()).await;
                continue;
            }
            if status.is_client_error() {
                let body = resp.text().await.unwrap_or_default();
                let body: String = body.chars().take(300).collect();
                if body.is_empty() {
                    bail!("Kick: {what}: {status}");
                }
                bail!("Kick: {what}: {status} — {body}");
            }
            let text = resp.text().await?;
            return serde_json::from_str(&text)
                .map(Some)
                .with_context(|| format!("Kick: {what}: неверный JSON"));
        }
    }

    pub async fn campaigns(&self) -> Result<Vec<Value>> {
        let v = self
            .request(|c| c.get(format!("{KICK_WEB_URL}/api/v1/drops/campaigns")), false, "кампании")
            .await?
            .unwrap_or_default();
        Ok(v["data"].as_array().cloned().unwrap_or_default())
    }

    pub async fn progress(&self) -> Result<Vec<Value>> {
        let v = self
            .request(|c| c.get(format!("{KICK_WEB_URL}/api/v1/drops/progress")), true, "прогресс")
            .await?
            .unwrap_or_default();
        match v["data"].as_array() {
            Some(a) => Ok(a.clone()),
            None => Err(AuthError("Kick вернул неожиданный ответ на запрос прогресса".into()).into()),
        }
    }

    pub async fn claim(&self, reward_id: &str, campaign_id: &str) -> Result<bool> {
        let body = serde_json::json!({ "reward_id": reward_id, "campaign_id": campaign_id });
        let v = self
            .request(
                |c| c.post(format!("{KICK_WEB_URL}/api/v1/drops/claim")).json(&body),
                true,
                "получение награды",
            )
            .await?
            .unwrap_or_default();
        Ok(v["message"].as_str() == Some("Success"))
    }

    pub async fn viewer_token(&self) -> Result<String> {
        let v = self
            .request(|c| c.get(format!("{KICK_WS_URL}/token")), true, "токен зрителя")
            .await?
            .unwrap_or_default();
        match v["data"]["token"].as_str() {
            Some(t) if !t.is_empty() => Ok(t.to_string()),
            _ => bail!("Kick не выдал токен вебсокета"),
        }
    }

    pub async fn channel(&self, slug: &str) -> Result<Option<Value>> {
        self.request(|c| c.get(format!("{KICK_URL}/api/v2/channels/{slug}")), false, "канал")
            .await
    }

    pub async fn live_streams(&self, category_id: i64, limit: u32) -> Result<Vec<Value>> {
        let v = self
            .request(
                |c| {
                    c.get(format!("{KICK_WEB_URL}/api/v1/livestreams")).query(&[
                        ("limit", limit.to_string()),
                        ("sort", "viewer_count_desc".to_string()),
                        ("category_id", category_id.to_string()),
                    ])
                },
                false,
                "список стримов",
            )
            .await?
            .unwrap_or_default();
        Ok(v["data"]["livestreams"].as_array().cloned().unwrap_or_default())
    }

    /// Best effort: the account's username.
    pub async fn username(&self) -> Option<String> {
        let v = self
            .request(|c| c.get(format!("{KICK_URL}/api/v1/user")), true, "пользователь")
            .await
            .ok()??;
        v["username"].as_str().map(String::from)
    }
}
