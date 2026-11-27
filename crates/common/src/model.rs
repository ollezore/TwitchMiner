//! Data that flows between the miner backend and the UI.

use std::path::PathBuf;
use std::sync::Arc;

use crate::settings::Settings;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Twitch,
    Kick,
}

impl Platform {
    pub fn title(self) -> &'static str {
        match self {
            Platform::Twitch => "Twitch Drops Miner",
            Platform::Kick => "Kick Drops Miner",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LoginState {
    #[default]
    LoggedOut,
    /// Twitch device flow: waiting for the user to type the code on the site.
    WaitingCode,
    /// Credentials are being checked.
    LoggingIn,
    LoggedIn,
}

#[derive(Clone, Debug, Default)]
pub struct LoginView {
    pub state: LoginState,
    pub user: String,
    /// Device-flow code to show to the user (Twitch).
    pub code: String,
    /// Activation URL (Twitch).
    pub url: String,
    /// Last error / hint.
    pub message: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CampaignStatus {
    #[default]
    Active,
    Upcoming,
    Expired,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct DropView {
    pub name: String,
    pub rewards: String,
    pub image_url: String,
    pub current_minutes: i64,
    pub required_minutes: i64,
    pub claimed: bool,
    /// The drop can be progressed right now.
    pub can_earn: bool,
    /// This exact drop is the one currently being mined.
    pub active: bool,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct CampaignView {
    pub id: String,
    pub name: String,
    pub game: String,
    pub image_url: String,
    pub status: CampaignStatus,
    pub linked: bool,
    pub eligible: bool,
    pub link_url: String,
    pub starts_at: i64,
    pub ends_at: i64,
    pub claimed_drops: usize,
    pub total_drops: usize,
    pub progress: f32,
    pub acl_channels: usize,
    pub finished: bool,
    pub drops: Vec<DropView>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChannelStatus {
    #[default]
    Offline,
    Pending,
    Online,
}

#[derive(Clone, Debug, Default)]
pub struct ChannelView {
    pub id: String,
    pub name: String,
    pub game: String,
    pub viewers: Option<i64>,
    pub status: ChannelStatus,
    pub drops_enabled: bool,
    pub acl: bool,
    pub watching: bool,
    pub url: String,
}

#[derive(Clone, Debug, Default)]
pub struct ActiveDropView {
    pub campaign: String,
    pub game: String,
    pub name: String,
    pub rewards: String,
    pub image_url: String,
    pub current_minutes: i64,
    pub required_minutes: i64,
    pub campaign_remaining_minutes: i64,
    pub channel: String,
    /// Unix epoch milliseconds of the last progress update (drives the minute countdown).
    pub progress_at_ms: i64,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub status: String,
    pub login: LoginView,
    pub connection: String,
    pub active: Option<ActiveDropView>,
    pub channels: Vec<ChannelView>,
    pub campaigns: Vec<CampaignView>,
    pub games: Vec<String>,
    /// Problems the user has to fix by hand (e.g. unlinked account).
    pub warnings: Vec<Warning>,
}

#[derive(Clone, Debug, Default)]
pub struct Warning {
    pub text: String,
    pub url: String,
}

/// Commands sent from the UI to the backend.
#[derive(Debug)]
pub enum UiCommand {
    /// Twitch: start the device-code login flow.
    StartLogin,
    /// Twitch: manual OAuth token. Kick: session_token value.
    SubmitToken(String),
    /// Kick: import a Netscape cookies.txt file.
    ImportCookies(PathBuf),
    Logout,
    /// Manually pick a channel to watch (empty = automatic).
    SelectChannel(String),
    Reload,
    SettingsChanged(Settings),
}

/// Everything the backend can push to the UI. Implemented by the UI crate.
pub trait UiSink: Send + Sync + 'static {
    fn snapshot(&self, snapshot: Snapshot);
    fn log(&self, line: String);
    fn image(&self, url: String, rgba: Vec<u8>, width: u32, height: u32);
    /// Short tag for the shared log file ("Twitch" / "Kick").
    fn tag(&self) -> &'static str {
        ""
    }
}

pub type Sink = Arc<dyn UiSink>;

/// What the UI hands to the backend when it starts.
pub struct BackendContext {
    pub sink: Sink,
    pub commands: tokio::sync::mpsc::UnboundedReceiver<UiCommand>,
    pub settings: Settings,
}
