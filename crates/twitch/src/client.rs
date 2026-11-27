//! HTTP / GQL client and authentication for Twitch.

use std::sync::RwLock;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use miner_common::Settings;
use miner_common::util::{Backoff, Log, data_path, http_client, nonce_hex};
use reqwest::{Method, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Android app client — its tokens can see drop campaigns.
pub const ANDROID_CLIENT_ID: &str = "kd1unb4b3q4t58fwlpcbzcbnm76a8fp";
pub const WEB_CLIENT_ID: &str = "kimne78kx3ncx6brgo4mv6wki5h1ko";
/// Android TV ("SmartBox") client — supports the OAuth device-code flow.
pub const TV_CLIENT_ID: &str = "ue6666qo983tsx6so1t0vnawi233wa";
pub const MOBILE_WEB_CLIENT_ID: &str = "r8s4dac0uhzifbpu9sjdiwzctle17ff";
pub const CLIENT_URL: &str = "https://www.twitch.tv";

const ANDROID_USER_AGENTS: &[&str] = &[
    "Dalvik/2.1.0 (Linux; U; Android 16; SM-S911B Build/TP1A.220624.014) tv.twitch.android.app/31.8.0/3108006",
    "Dalvik/2.1.0 (Linux; U; Android 16; SM-S938B Build/BP2A.250605.031) tv.twitch.android.app/31.8.0/3108006",
    "Dalvik/2.1.0 (Linux; Android 16; SM-X716N Build/UP1A.231005.007) tv.twitch.android.app/31.8.0/3108006",
    "Dalvik/2.1.0 (Linux; U; Android 15; SM-G990B Build/AP3A.240905.015.A2) tv.twitch.android.app/31.8.0/3108006",
    "Dalvik/2.1.0 (Linux; U; Android 15; SM-G970F Build/AP3A.241105.008) tv.twitch.android.app/31.8.0/3108006",
    "Dalvik/2.1.0 (Linux; U; Android 15; SM-A566E Build/AP3A.240905.015.A2) tv.twitch.android.app/31.8.0/3108006",
];
const WEB_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36";
const TV_USER_AGENT: &str = "Mozilla/5.0 (Linux; Android 7.1; Smart Box C1) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36";
const MOBILE_WEB_USER_AGENT: &str = "Mozilla/5.0 (Linux; Android 16) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Mobile Safari/537.36";

/// The saved session is not valid anymore — a new login is required.
#[derive(Debug)]
pub struct AuthError(pub String);

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ошибка авторизации: {}", self.0)
    }
}
impl std::error::Error for AuthError {}

pub fn is_auth_error(e: &anyhow::Error) -> bool {
    e.downcast_ref::<AuthError>().is_some()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthData {
    pub access_token: String,
    pub user_id: i64,
    pub login: String,
    pub device_id: String,
    pub client_id: String,
}

impl AuthData {
    const FILE: &'static str = "auth.json";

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
}

pub struct Validated {
    pub client_id: String,
    pub user_id: i64,
    pub login: String,
}

pub struct Api {
    http: RwLock<reqwest::Client>,
    android_ua: String,
    session_id: String,
    pub auth: RwLock<AuthData>,
    gql_limit: tokio::sync::Semaphore,
    log: Log,
}

impl Api {
    pub fn new(settings: &Settings, log: Log) -> Self {
        let android_ua = ANDROID_USER_AGENTS[fastrand::usize(..ANDROID_USER_AGENTS.len())].to_string();
        let mut auth = AuthData::load();
        if auth.client_id.is_empty() {
            auth.client_id = ANDROID_CLIENT_ID.into();
        }
        Self {
            http: RwLock::new(http_client(settings, &android_ua)),
            android_ua,
            session_id: nonce_hex(16),
            auth: RwLock::new(auth),
            gql_limit: tokio::sync::Semaphore::new(5),
            log,
        }
    }

    pub fn rebuild_http(&self, settings: &Settings) {
        *self.http.write().unwrap() = http_client(settings, &self.android_ua);
    }

    pub fn http(&self) -> reqwest::Client {
        self.http.read().unwrap().clone()
    }

    fn client_url(&self) -> &'static str {
        match self.client_id().as_str() {
            TV_CLIENT_ID => "https://android.tv.twitch.tv",
            MOBILE_WEB_CLIENT_ID => "https://m.twitch.tv",
            _ => CLIENT_URL,
        }
    }

    pub fn client_id(&self) -> String {
        self.auth.read().unwrap().client_id.clone()
    }

    pub fn user_agent(&self) -> String {
        match self.client_id().as_str() {
            WEB_CLIENT_ID => WEB_USER_AGENT.into(),
            TV_CLIENT_ID => TV_USER_AGENT.into(),
            MOBILE_WEB_CLIENT_ID => MOBILE_WEB_USER_AGENT.into(),
            _ => self.android_ua.clone(),
        }
    }

    pub fn user_id(&self) -> i64 {
        self.auth.read().unwrap().user_id
    }

    pub fn token(&self) -> String {
        self.auth.read().unwrap().access_token.clone()
    }

    /// Sends a request, retrying on connection problems and 5xx responses.
    pub async fn send(&self, make: impl Fn(&reqwest::Client) -> RequestBuilder) -> Result<Response> {
        let mut backoff = Backoff::new(180.0);
        loop {
            let client = self.http();
            match make(&client).send().await {
                Ok(resp) if resp.status().is_server_error() => {
                    let delay = backoff.next_delay();
                    self.log.warn(format!(
                        "Twitch вернул {}, повтор через {} с",
                        resp.status(),
                        delay.as_secs()
                    ));
                    tokio::time::sleep(delay).await;
                }
                Ok(resp) => return Ok(resp),
                Err(e) => {
                    let delay = backoff.next_delay();
                    if backoff.steps() > 1 {
                        self.log.warn(format!(
                            "Нет соединения ({}), повтор через {} с",
                            short_err(&e),
                            delay.as_secs()
                        ));
                    }
                    if backoff.steps() > 12 {
                        return Err(e.into());
                    }
                    tokio::time::sleep(delay).await;
                }
            }
        }
    }

    fn gql_headers(&self, rb: RequestBuilder) -> RequestBuilder {
        let auth = self.auth.read().unwrap();
        rb.header("Accept", "*/*")
            .header("Accept-Language", "en-US")
            .header("Cache-Control", "no-cache")
            .header("Pragma", "no-cache")
            .header("Client-Id", auth.client_id.as_str())
            .header("Client-Session-Id", self.session_id.as_str())
            .header("X-Device-Id", auth.device_id.as_str())
            .header("Origin", self.client_url())
            .header("Referer", self.client_url())
            .header("User-Agent", self.user_agent())
            .header("Authorization", format!("OAuth {}", auth.access_token))
    }

    /// Runs a GQL request (single op or batch array). Known transient errors are retried.
    pub async fn gql(&self, ops: &Value) -> Result<Value> {
        let mut backoff = Backoff::new(60.0);
        let mut single_retry = true;
        loop {
            let resp = {
                let _permit = self.gql_limit.acquire().await?;
                self.send(|c| self.gql_headers(c.post("https://gql.twitch.tv/gql")).json(ops))
                    .await?
            };
            let status = resp.status();
            if status == StatusCode::UNAUTHORIZED {
                return Err(AuthError("GQL 401".into()).into());
            }
            let mut body: Value = resp.json().await.context("GQL: неверный JSON")?;
            if let Some(err) = body.get("error").and_then(|e| e.as_str()) {
                if err.eq_ignore_ascii_case("unauthorized") {
                    return Err(AuthError(body["message"].as_str().unwrap_or(err).to_string()).into());
                }
                bail!("GQL: {}: {}", err, body["message"]);
            }
            let mut retry = false;
            {
                let list: Vec<&mut Value> = match &mut body {
                    Value::Array(a) => a.iter_mut().collect(),
                    v => vec![v],
                };
                'outer: for item in list {
                    let errors = match item.get("errors").and_then(|e| e.as_array()) {
                        Some(e) if !e.is_empty() => e.clone(),
                        _ => continue,
                    };
                    for err in &errors {
                        let msg = err["message"].as_str().unwrap_or_default();
                        match msg {
                            "service error" | "PersistedQueryNotFound" if single_retry => {
                                self.log.debug(format!("GQL: {msg}, повтор"));
                                single_retry = false;
                                retry = true;
                                break 'outer;
                            }
                            "service timeout" | "request cancelled" | "service unavailable"
                            | "context deadline exceeded" => {
                                retry = true;
                                break 'outer;
                            }
                            "server error" => {
                                // null out the failing path, keep the rest of the data
                                if let Some(path) = err["path"].as_array() {
                                    let keys: Vec<String> = path
                                        .iter()
                                        .filter_map(|k| k.as_str().map(String::from))
                                        .collect();
                                    if let Some((last, head)) = keys.split_last() {
                                        let mut cur = &mut item["data"];
                                        for k in head {
                                            cur = &mut cur[k.as_str()];
                                        }
                                        if cur.is_object() {
                                            cur[last.as_str()] = Value::Null;
                                        }
                                    }
                                }
                            }
                            _ => {
                                let op = item["extensions"]["operationName"].as_str().unwrap_or("?");
                                self.log.debug(format!("GQL ошибка в {op}: {msg}"));
                            }
                        }
                    }
                }
            }
            if !retry {
                return Ok(body);
            }
            let delay = backoff.next_delay().max(Duration::from_secs(if single_retry { 1 } else { 5 }));
            if backoff.steps() > 8 {
                bail!("GQL: превышено число повторов");
            }
            tokio::time::sleep(delay).await;
        }
    }

    /// Runs many ops in chunks of 20, concurrently. Result order matches `ops`.
    pub async fn gql_batch(&self, ops: Vec<Value>) -> Result<Vec<Value>> {
        let chunks: Vec<Value> = ops.chunks(20).map(|c| Value::Array(c.to_vec())).collect();
        let results = futures_util::future::join_all(chunks.iter().map(|c| self.gql(c))).await;
        let mut out = Vec::with_capacity(ops.len());
        for r in results {
            match r? {
                Value::Array(a) => out.extend(a),
                v => out.push(v),
            }
        }
        Ok(out)
    }

    // ------------------------------------------------------------------
    // auth
    // ------------------------------------------------------------------

    /// Makes sure we have a device id (the `unique_id` cookie from twitch.tv).
    pub async fn ensure_device_id(&self) {
        if !self.auth.read().unwrap().device_id.is_empty() {
            return;
        }
        let mut device_id = String::new();
        if let Ok(resp) = self.http().get(CLIENT_URL).send().await {
            for v in resp.headers().get_all("set-cookie") {
                if let Ok(s) = v.to_str() {
                    if let Some(rest) = s.strip_prefix("unique_id=") {
                        device_id = rest.split(';').next().unwrap_or_default().to_string();
                    }
                }
            }
        }
        if device_id.is_empty() {
            device_id = nonce_hex(32);
        }
        let mut auth = self.auth.write().unwrap();
        auth.device_id = device_id;
        auth.save();
    }

    /// Ok(None) when the token is invalid.
    pub async fn validate(&self, token: &str) -> Result<Option<Validated>> {
        let resp = self
            .send(|c| {
                c.get("https://id.twitch.tv/oauth2/validate")
                    .header("Authorization", format!("OAuth {token}"))
            })
            .await?;
        match resp.status() {
            StatusCode::UNAUTHORIZED => Ok(None),
            StatusCode::OK => {
                let v: Value = resp.json().await?;
                let user_id = v["user_id"]
                    .as_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| anyhow!("validate: нет user_id"))?;
                Ok(Some(Validated {
                    client_id: v["client_id"].as_str().unwrap_or_default().into(),
                    user_id,
                    login: v["login"].as_str().unwrap_or_default().into(),
                }))
            }
            s => bail!("validate: неожиданный ответ {s}"),
        }
    }

    pub fn set_session(&self, token: String, v: &Validated) {
        let mut auth = self.auth.write().unwrap();
        auth.access_token = token;
        auth.user_id = v.user_id;
        auth.login = v.login.clone();
        if !v.client_id.is_empty() {
            auth.client_id = v.client_id.clone();
        }
        auth.save();
    }

    pub fn clear_session(&self) {
        let mut auth = self.auth.write().unwrap();
        auth.access_token.clear();
        auth.user_id = 0;
        auth.login.clear();
        auth.client_id = ANDROID_CLIENT_ID.into();
        auth.save();
    }

    // ------------------------------------------------------------------
    // watching
    // ------------------------------------------------------------------

    /// Resolves the lowest-quality HLS playlist URL for a live channel.
    /// Ok(None) means the channel is offline.
    pub async fn stream_playlist_url(&self, login: &str) -> Result<Option<String>> {
        let resp = self.gql(&crate::gql::playback_access_token(login)).await?;
        let token = &resp["data"]["streamPlaybackAccessToken"];
        let (Some(value), Some(sig)) = (token["value"].as_str(), token["signature"].as_str()) else {
            return Ok(None);
        };
        let url = format!("https://usher.ttvnw.net/api/channel/hls/{login}.m3u8");
        let resp = self
            .send(|c| {
                c.get(&url).query(&[
                    ("sig", sig),
                    ("token", value),
                    ("allow_source", "true"),
                    ("player_backend", "mediaplayer"),
                ])
            })
            .await?;
        let text = resp.text().await?;
        if text.trim_start().starts_with('[') || text.trim_start().starts_with('{') {
            // JSON error: usually "Can not find channel" -> offline
            return Ok(None);
        }
        Ok(text
            .lines()
            .rev()
            .find(|l| l.starts_with("http"))
            .map(|l| l.trim().to_string()))
    }

    /// Fetches the media playlist and HEADs every segment — this is what counts as watching.
    pub async fn watch_playlist(&self, playlist_url: &str) -> Result<bool> {
        let resp = self
            .send(|c| c.request(Method::GET, playlist_url).header("Connection", "close"))
            .await?;
        if resp.status().as_u16() >= 400 {
            return Ok(false);
        }
        let text = resp.text().await?;
        let segments: Vec<&str> = text.lines().filter(|l| l.starts_with("http")).collect();
        if segments.is_empty() {
            return Ok(false);
        }
        for seg in &segments {
            let r = self.send(|c| c.head(*seg)).await?;
            if r.status() != StatusCode::OK {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn short_err(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "таймаут".into()
    } else if e.is_connect() {
        "ошибка подключения".into()
    } else {
        e.to_string()
    }
}
