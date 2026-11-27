use serde::{Deserialize, Serialize};

use crate::util::data_path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PriorityMode {
    /// Mine only games from the priority list.
    #[default]
    PriorityOnly,
    /// Priority list first, then campaigns that end soonest.
    EndingSoonest,
    /// Priority list first, then campaigns with the lowest availability.
    LowAvailabilityFirst,
}

impl PriorityMode {
    pub fn from_index(i: i32) -> Self {
        match i {
            1 => Self::EndingSoonest,
            2 => Self::LowAvailabilityFirst,
            _ => Self::PriorityOnly,
        }
    }
    pub fn index(self) -> i32 {
        match self {
            Self::PriorityOnly => 0,
            Self::EndingSoonest => 1,
            Self::LowAvailabilityFirst => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn from_index(i: i32) -> Self {
        match i {
            1 => Self::Light,
            2 => Self::Dark,
            _ => Self::System,
        }
    }
    pub fn index(self) -> i32 {
        match self {
            Self::System => 0,
            Self::Light => 1,
            Self::Dark => 2,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub priority: Vec<String>,
    pub exclude: Vec<String>,
    pub priority_mode: PriorityMode,
    pub proxy: String,
    pub theme: ThemeMode,
    /// 1..=6, multiplies network timeouts.
    pub connection_quality: u8,
    pub notifications: bool,
    /// Twitch: also mine campaigns that only give badges/emotes.
    pub enable_badges_emotes: bool,
    /// Twitch: verify that ACL channels actually have drops enabled (extra requests).
    pub available_drops_check: bool,
    /// File the settings were loaded from (not serialized).
    #[serde(skip)]
    pub file: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            priority: Vec::new(),
            exclude: Vec::new(),
            priority_mode: PriorityMode::PriorityOnly,
            proxy: String::new(),
            theme: ThemeMode::System,
            connection_quality: 1,
            notifications: true,
            enable_badges_emotes: false,
            available_drops_check: false,
            file: String::new(),
        }
    }
}

impl Settings {
    const FILE: &'static str = "settings.json";

    pub fn load() -> Self {
        Self::load_for("")
    }

    /// Per-platform settings (`settings-<name>.json`), falling back to the shared `settings.json`.
    pub fn load_for(name: &str) -> Self {
        let file = if name.is_empty() { Self::FILE.to_string() } else { format!("settings-{name}.json") };
        let own = std::fs::read_to_string(data_path(&file)).ok();
        let from_legacy = own.is_none();
        let text = own.or_else(|| std::fs::read_to_string(data_path(Self::FILE)).ok());
        let mut s = text
            .as_deref()
            .and_then(|s| serde_json::from_str::<Settings>(s).ok())
            .unwrap_or_default();
        // The legacy settings.json was written by the old Kick build; only general options
        // carry over to Twitch, its game lists belong to Kick.
        if from_legacy && name == "twitch" {
            s.priority.clear();
            s.exclude.clear();
        }
        s.connection_quality = s.connection_quality.clamp(1, 6);
        s.file = file;
        s
    }

    pub fn save(&self) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let file = if self.file.is_empty() { Self::FILE } else { self.file.as_str() };
            let _ = std::fs::write(data_path(file), json);
        }
    }

    pub fn timeout_secs(&self) -> u64 {
        10 * self.connection_quality.clamp(1, 6) as u64
    }
}
