use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::model::Sink;
use crate::settings::Settings;

/// Папка `data` рядом с программой (для AppImage — рядом с самим .AppImage); там лежат все
/// настройки, токены и кэш. Если рядом писать нельзя (установка в Program Files, /usr/bin,
/// Flatpak) — запасной вариант: %APPDATA%\drops-miner или ~/.local/share/drops-miner.
/// Старые данные (рядом с exe или в ~/.local/share/drops-miner) переносятся при первом запуске.
pub fn data_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let exe_dir = std::env::var_os("APPIMAGE")
            .map(PathBuf::from)
            .or_else(|| std::env::current_exe().ok())
            .and_then(|p| p.parent().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        let mut legacy = vec![exe_dir.clone()];
        let mut candidates = vec![exe_dir.join("data")];
        // установленная версия (Program Files): рядом с exe писать нельзя → %APPDATA%\drops-miner
        #[cfg(windows)]
        if let Some(base) = std::env::var_os("APPDATA").map(PathBuf::from) {
            candidates.push(base.join("drops-miner"));
        }
        #[cfg(unix)]
        {
            let base = std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
            if let Some(base) = base {
                legacy.push(base.join("drops-miner"));
                candidates.push(base.join("drops-miner"));
            }
        }
        for dir in candidates {
            let fresh = !dir.exists();
            if std::fs::create_dir_all(&dir).is_err() {
                continue;
            }
            // проверка, что писать можно
            let probe = dir.join(".write-test");
            if std::fs::write(&probe, b"").is_err() {
                continue;
            }
            let _ = std::fs::remove_file(&probe);
            if fresh {
                for old in &legacy {
                    if *old == dir {
                        continue;
                    }
                    for name in ["settings-twitch.json", "settings-kick.json", "auth.json", "session.json", "cache", "log.txt"] {
                        let from = old.join(name);
                        if from.exists() {
                            let _ = std::fs::rename(&from, dir.join(name));
                        }
                    }
                }
            }
            return dir;
        }
        exe_dir
    })
    .clone()
}

pub fn data_path(name: &str) -> PathBuf {
    data_dir().join(name)
}

pub fn now() -> DateTime<Utc> {
    Utc::now()
}

pub fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

pub fn parse_time(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&Utc))
}

/// Random lowercase-hex string.
pub fn nonce_hex(len: usize) -> String {
    (0..len)
        .map(|_| char::from_digit(fastrand::u32(0..16), 16).unwrap())
        .collect()
}

/// Random alphanumeric string.
pub fn nonce_alnum(len: usize) -> String {
    (0..len).map(|_| fastrand::alphanumeric()).collect()
}

/// Exponential backoff with jitter: 1, 2, 4 ... up to `max` seconds.
pub struct Backoff {
    step: u32,
    max: f64,
}

impl Backoff {
    pub fn new(max_secs: f64) -> Self {
        Self { step: 0, max: max_secs }
    }
    pub fn steps(&self) -> u32 {
        self.step
    }
    pub fn next_delay(&mut self) -> Duration {
        let base = 2f64.powi(self.step.min(16) as i32);
        self.step += 1;
        let jitter = 1.0 + fastrand::f64() * 0.2 - 0.1;
        Duration::from_secs_f64((base * jitter).min(self.max))
    }
    pub fn reset(&mut self) {
        self.step = 0;
    }
}

/// Builds a reqwest client honoring proxy + timeout settings.
pub fn http_client(settings: &Settings, user_agent: &str) -> reqwest::Client {
    let mut builder = reqwest::Client::builder()
        .user_agent(user_agent)
        .gzip(true)
        .connect_timeout(Duration::from_secs(5 * settings.connection_quality.clamp(1, 6) as u64))
        .timeout(Duration::from_secs(settings.timeout_secs()))
        .pool_max_idle_per_host(10);
    let proxy = settings.proxy.trim();
    if !proxy.is_empty() {
        match reqwest::Proxy::all(proxy) {
            Ok(p) => builder = builder.proxy(p),
            Err(e) => eprintln!("invalid proxy {proxy}: {e}"),
        }
    }
    builder.build().expect("failed to build HTTP client")
}

/// Logger: forwards lines to the UI and appends them to `log.txt`.
#[derive(Clone)]
pub struct Log {
    sink: Sink,
}

impl Log {
    pub fn new(sink: Sink) -> Self {
        Self { sink }
    }

    fn write(&self, level: &str, msg: &str) {
        let ts = chrono::Local::now().format("%H:%M:%S");
        let line = format!("{ts}  {msg}");
        if level != "DEBUG" {
            self.sink.log(line.clone());
        }
        static FILE: OnceLock<std::sync::Mutex<Option<std::fs::File>>> = OnceLock::new();
        let file = FILE.get_or_init(|| {
            std::sync::Mutex::new(
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(data_path("log.txt"))
                    .ok(),
            )
        });
        if let Ok(mut guard) = file.lock() {
            if let Some(f) = guard.as_mut() {
                let date = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
                let tag = self.sink.tag();
                let _ = writeln!(f, "{date} {level:>5}: [{tag}] {msg}");
            }
        }
    }

    pub fn info(&self, msg: impl AsRef<str>) {
        self.write("INFO", msg.as_ref());
    }
    pub fn warn(&self, msg: impl AsRef<str>) {
        self.write("WARN", msg.as_ref());
    }
    pub fn error(&self, msg: impl AsRef<str>) {
        self.write("ERROR", msg.as_ref());
    }
    pub fn debug(&self, msg: impl AsRef<str>) {
        self.write("DEBUG", msg.as_ref());
    }
}

/// Desktop notification (fire and forget).
pub fn notify(title: &str, body: &str) {
    let title = title.to_string();
    let body = body.to_string();
    std::thread::spawn(move || {
        let _ = notify_rust::Notification::new()
            .summary(&title)
            .body(&body)
            .timeout(notify_rust::Timeout::Milliseconds(8000))
            .show();
    });
}

/// Parses a Netscape `cookies.txt` file, returning (name, value) pairs whose domain ends
/// with `domain_suffix` and that are not expired.
pub fn parse_netscape_cookies(text: &str, domain_suffix: &str) -> Vec<(String, String)> {
    let now = Utc::now().timestamp();
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.strip_prefix("#HttpOnly_").unwrap_or(raw);
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 7 {
            continue;
        }
        let domain = parts[0].trim_start_matches('.').to_ascii_lowercase();
        if !domain.ends_with(domain_suffix) {
            continue;
        }
        let expires: i64 = parts[4].parse().unwrap_or(0);
        if expires != 0 && expires < now {
            continue;
        }
        out.push((parts[5].to_string(), parts[6].trim_end_matches('\r').to_string()));
    }
    out
}

/// Percent-decodes a string (cookie values are often URL-encoded).
pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Splits `items` into chunks of `size`, cloning.
pub fn chunks<T: Clone>(items: &[T], size: usize) -> Vec<Vec<T>> {
    items.chunks(size).map(|c| c.to_vec()).collect()
}
