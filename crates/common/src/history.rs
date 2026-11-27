//! Remembers campaigns seen earlier so that ended ones can still be listed ("Прошедшие").

use std::collections::HashMap;

use chrono::Utc;

use crate::model::{CampaignStatus, CampaignView};
use crate::util::data_path;

/// How long an ended campaign stays in the list.
const KEEP_SECS: i64 = 30 * 86400;

#[derive(Default)]
pub struct History {
    file: Option<String>,
    items: HashMap<String, CampaignView>,
}

impl History {
    /// `settings_file` is e.g. `settings-twitch.json`; empty means "do not persist".
    pub fn load(settings_file: &str) -> Self {
        if settings_file.is_empty() {
            return Self::default();
        }
        let file = settings_file.replacen("settings", "history", 1);
        let items = std::fs::read_to_string(data_path(&file))
            .ok()
            .and_then(|t| serde_json::from_str::<Vec<CampaignView>>(&t).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|c| (c.id.clone(), c))
            .collect();
        Self { file: Some(file), items }
    }

    /// Stores the campaigns of a fresh snapshot and drops entries that are too old.
    pub fn record(&mut self, campaigns: &[CampaignView]) {
        if campaigns.is_empty() {
            return;
        }
        let now = Utc::now().timestamp();
        let before = self.items.len();
        let mut changed = false;
        for c in campaigns {
            let mut keep = c.clone();
            // progress of a stored campaign is a frozen picture; nothing is being mined any more
            for d in &mut keep.drops {
                d.active = false;
            }
            let differs = self.items.get(&c.id).is_none_or(|old| {
                old.ends_at != keep.ends_at
                    || old.claimed_drops != keep.claimed_drops
                    || (old.progress - keep.progress).abs() > 0.01
            });
            if differs {
                self.items.insert(c.id.clone(), keep);
                changed = true;
            }
        }
        self.items.retain(|_, c| c.ends_at > now - KEEP_SECS);
        if changed || self.items.len() != before {
            self.save();
        }
    }

    /// Ended campaigns: the ones the API still returns as expired plus remembered ones it forgot.
    pub fn past(&self, current: &[CampaignView]) -> Vec<CampaignView> {
        let now = Utc::now().timestamp();
        let mut out: Vec<CampaignView> = current
            .iter()
            .filter(|c| c.status == CampaignStatus::Expired || c.ends_at <= now)
            .cloned()
            .collect();
        for c in self.items.values() {
            if c.ends_at <= now && c.ends_at > now - KEEP_SECS && !current.iter().any(|x| x.id == c.id) {
                let mut c = c.clone();
                c.status = CampaignStatus::Expired;
                out.push(c);
            }
        }
        out.sort_by_key(|c| std::cmp::Reverse(c.ends_at));
        out
    }

    fn save(&self) {
        if let Some(f) = &self.file {
            let list: Vec<&CampaignView> = self.items.values().collect();
            if let Ok(json) = serde_json::to_string(&list) {
                let _ = std::fs::write(data_path(f), json);
            }
        }
    }
}

/// One drop the user actually received.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Received {
    pub at: i64,
    pub game: String,
    pub campaign: String,
    pub rewards: String,
    pub image_url: String,
}

const MAX_RECEIVED: usize = 1000;

fn received_file(settings_file: &str) -> Option<String> {
    (!settings_file.is_empty()).then(|| settings_file.replacen("settings", "received", 1))
}

/// Loads received drops, newest first.
pub fn load_received(settings_file: &str) -> Vec<Received> {
    let Some(file) = received_file(settings_file) else { return Vec::new() };
    let mut list: Vec<Received> = std::fs::read_to_string(data_path(&file))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    list.sort_by_key(|r| std::cmp::Reverse(r.at));
    list
}

/// Appends a freshly claimed drop to the persistent list.
pub fn log_received(settings_file: &str, game: &str, campaign: &str, rewards: &str, image_url: &str) {
    let Some(file) = received_file(settings_file) else { return };
    let mut list = load_received(settings_file);
    list.insert(
        0,
        Received {
            at: Utc::now().timestamp(),
            game: game.into(),
            campaign: campaign.into(),
            rewards: rewards.into(),
            image_url: image_url.into(),
        },
    );
    list.truncate(MAX_RECEIVED);
    if let Ok(json) = serde_json::to_string(&list) {
        let _ = std::fs::write(data_path(&file), json);
    }
}
