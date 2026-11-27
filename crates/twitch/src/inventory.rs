//! Twitch drop campaigns, drops and channels (port of inventory.py / channel.py).

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use miner_common::util::{now, parse_time};
use serde_json::Value;

use crate::gql::JsonExt;

pub const MAX_EXTRA_MINUTES: i64 = 15;
const SPECIAL_GAME_IDS: [i64; 2] = [509663, 509672];

#[derive(Clone, Debug)]
pub struct Game {
    pub id: i64,
    pub name: String,
    pub slug: String,
    pub box_art: String,
}

impl PartialEq for Game {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Game {
    pub fn from_json(v: &Value) -> Option<Game> {
        let id = v.id_i64("id")?;
        let name = {
            let d = v.str_or("displayName");
            if d.is_empty() { v.str_or("name") } else { d }
        };
        let slug = match v["slug"].as_str() {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => slugify(&name),
        };
        Some(Game {
            id,
            name,
            slug,
            box_art: remove_dimensions(&v.str_or("boxArtURL")),
        })
    }
    pub fn is_special(&self) -> bool {
        SPECIAL_GAME_IDS.contains(&self.id)
    }
}

fn slugify(name: &str) -> String {
    let lower = name.to_lowercase().replace('\'', "");
    let mut out = String::new();
    let mut dash = false;
    for ch in lower.chars() {
        if ch.is_alphanumeric() || ch == '_' {
            out.push(ch);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// "...-285x380.jpg" -> "....jpg"
fn remove_dimensions(url: &str) -> String {
    for ext in [".jpg", ".png", ".gif"] {
        if let Some(stem) = url.strip_suffix(ext) {
            if let Some(pos) = stem.rfind('-') {
                let dims = &stem[pos + 1..];
                let mut parts = dims.split('x');
                if let (Some(a), Some(b), None) = (parts.next(), parts.next(), parts.next()) {
                    if !a.is_empty() && !b.is_empty() && a.chars().all(|c| c.is_ascii_digit()) && b.chars().all(|c| c.is_ascii_digit()) {
                        return format!("{}{}", &stem[..pos], ext);
                    }
                }
            }
        }
    }
    url.to_string()
}

#[derive(Clone, Debug)]
pub struct Benefit {
    pub id: String,
    pub name: String,
    pub badge_or_emote: bool,
    pub image_url: String,
}

#[derive(Clone, Debug)]
pub struct TimedDrop {
    pub id: String,
    pub name: String,
    pub benefits: Vec<Benefit>,
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    pub claim_id: Option<String>,
    pub is_claimed: bool,
    pub preconditions: Vec<String>,
    pub real_minutes: i64,
    pub extra_minutes: i64,
    pub required_minutes: i64,
}

impl TimedDrop {
    fn from_json(v: &Value, claimed_benefits: &HashMap<String, DateTime<Utc>>) -> Option<Self> {
        let benefits: Vec<Benefit> = v["benefitEdges"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|e| {
                        let b = &e["benefit"];
                        let kind = b.str_or("distributionType");
                        Benefit {
                            id: b.str_or("id"),
                            name: b.str_or("name"),
                            badge_or_emote: kind == "BADGE" || kind == "EMOTE",
                            image_url: b.str_or("imageAssetURL"),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let starts_at = parse_time(v["startAt"].as_str()?)?;
        let ends_at = parse_time(v["endAt"].as_str()?)?;
        let mut claim_id = None;
        let mut is_claimed = false;
        let mut real_minutes = 0;
        if let Some(selfd) = v.get("self").filter(|s| s.is_object()) {
            claim_id = selfd["dropInstanceID"].as_str().map(String::from);
            is_claimed = selfd["isClaimed"].as_bool().unwrap_or(false);
            real_minutes = selfd["currentMinutesWatched"].as_i64().unwrap_or(0);
        } else {
            let dts: Vec<&DateTime<Utc>> = benefits
                .iter()
                .filter_map(|b| claimed_benefits.get(&b.id))
                .collect();
            if !dts.is_empty() && dts.iter().all(|dt| starts_at <= **dt && **dt < ends_at) {
                is_claimed = true;
            }
        }
        let required_minutes = v["requiredMinutesWatched"].as_i64().unwrap_or(0);
        if is_claimed {
            real_minutes = required_minutes;
        }
        Some(Self {
            id: v.str_or("id"),
            name: v.str_or("name"),
            benefits,
            starts_at,
            ends_at,
            claim_id,
            is_claimed,
            preconditions: v["preconditionDrops"]
                .as_array()
                .map(|a| a.iter().map(|d| d.str_or("id")).collect())
                .unwrap_or_default(),
            real_minutes,
            extra_minutes: 0,
            required_minutes,
        })
    }

    pub fn current_minutes(&self) -> i64 {
        self.real_minutes + self.extra_minutes
    }
    pub fn remaining_minutes(&self) -> i64 {
        self.required_minutes - self.current_minutes()
    }
    pub fn progress(&self) -> f32 {
        let cur = self.current_minutes();
        if cur <= 0 || self.required_minutes <= 0 {
            0.0
        } else if cur >= self.required_minutes {
            1.0
        } else {
            cur as f32 / self.required_minutes as f32
        }
    }
    pub fn rewards_text(&self) -> String {
        self.benefits.iter().map(|b| b.name.as_str()).collect::<Vec<_>>().join(", ")
    }
    pub fn image_url(&self) -> String {
        self.benefits.first().map(|b| b.image_url.clone()).unwrap_or_default()
    }

    fn update_real_minutes(&mut self, delta: i64) {
        if self.real_minutes + delta < 0 {
            self.real_minutes = 0;
        }
        if self.real_minutes + delta < self.required_minutes {
            self.real_minutes += delta;
        } else {
            self.real_minutes = self.required_minutes;
        }
        self.extra_minutes = 0;
    }
}

#[derive(Clone, Debug)]
pub struct AclChannel {
    pub id: i64,
    pub login: String,
    pub display_name: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Campaign {
    pub id: String,
    pub name: String,
    pub game: Game,
    pub linked: bool,
    pub link_url: String,
    pub image_url: String,
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    pub valid: bool,
    pub allowed_channels: Vec<AclChannel>,
    pub drops: Vec<TimedDrop>,
    pub has_badge_or_emote: bool,
    /// Mirror of `Settings::enable_badges_emotes`.
    pub badges_enabled: bool,
}

/// Minimal info about a channel that the campaign checks need.
pub struct ChannelRef<'a> {
    pub id: i64,
    pub game: Option<&'a Game>,
}

impl Campaign {
    pub fn from_json(
        v: &Value,
        claimed_benefits: &HashMap<String, DateTime<Utc>>,
        badges_enabled: bool,
    ) -> Option<Self> {
        let game = Game::from_json(&v["game"])?;
        let allow = &v["allow"];
        let allowed_channels: Vec<AclChannel> =
            if allow["isEnabled"].as_bool().unwrap_or(true) {
                allow["channels"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|c| {
                                Some(AclChannel {
                                    id: c.id_i64("id")?,
                                    login: c.str_or("name"),
                                    display_name: c["displayName"].as_str().map(String::from),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
        let drops: Vec<TimedDrop> = v["timeBasedDrops"]
            .as_array()
            .map(|a| a.iter().filter_map(|d| TimedDrop::from_json(d, claimed_benefits)).collect())
            .unwrap_or_default();
        let has_badge_or_emote = drops.iter().any(|d| d.benefits.iter().any(|b| b.badge_or_emote));
        Some(Self {
            id: v.str_or("id"),
            name: v.str_or("name"),
            image_url: game.box_art.clone(),
            game,
            linked: v["self"]["isAccountConnected"].as_bool().unwrap_or(false),
            link_url: v.str_or("accountLinkURL"),
            starts_at: parse_time(v["startAt"].as_str()?)?,
            ends_at: parse_time(v["endAt"].as_str()?)?,
            valid: v["status"].as_str() != Some("EXPIRED"),
            allowed_channels,
            drops,
            has_badge_or_emote,
            badges_enabled,
        })
    }

    pub fn active(&self) -> bool {
        let n = now();
        self.valid && self.starts_at <= n && n < self.ends_at
    }
    pub fn upcoming(&self) -> bool {
        self.valid && now() < self.starts_at
    }
    pub fn expired(&self) -> bool {
        !self.valid || self.ends_at <= now()
    }
    pub fn eligible(&self) -> bool {
        if self.has_badge_or_emote {
            self.badges_enabled
        } else {
            self.linked
        }
    }
    pub fn finished(&self) -> bool {
        self.drops.iter().all(|d| d.is_claimed || d.required_minutes <= 0)
    }
    pub fn claimed_drops(&self) -> usize {
        self.drops.iter().filter(|d| d.is_claimed).count()
    }
    pub fn progress(&self) -> f32 {
        if self.drops.is_empty() {
            return 0.0;
        }
        self.drops.iter().map(|d| d.progress()).sum::<f32>() / self.drops.len() as f32
    }
    pub fn drop_index(&self, id: &str) -> Option<usize> {
        self.drops.iter().position(|d| d.id == id)
    }
    fn drop_by_id(&self, id: &str) -> Option<&TimedDrop> {
        self.drops.iter().find(|d| d.id == id)
    }

    pub fn time_triggers(&self) -> Vec<DateTime<Utc>> {
        let mut v = vec![self.starts_at, self.ends_at];
        for d in &self.drops {
            v.push(d.starts_at);
            v.push(d.ends_at);
        }
        v
    }

    fn preconditions_chain(&self) -> HashSet<&str> {
        self.drops
            .iter()
            .filter(|d| !d.is_claimed)
            .flat_map(|d| d.preconditions.iter().map(|s| s.as_str()))
            .collect()
    }

    fn preconditions_met(&self, d: &TimedDrop) -> bool {
        d.preconditions
            .iter()
            .all(|pid| self.drop_by_id(pid).map(|p| p.is_claimed).unwrap_or(true))
    }

    fn total_remaining(&self, d: &TimedDrop, depth: u8) -> i64 {
        if depth > 16 {
            return d.remaining_minutes();
        }
        d.remaining_minutes()
            + d.preconditions
                .iter()
                .filter_map(|p| self.drop_by_id(p))
                .map(|p| self.total_remaining(p, depth + 1))
                .max()
                .unwrap_or(0)
    }

    fn drop_base_earn_conditions(&self, d: &TimedDrop) -> bool {
        self.preconditions_met(d)
            && !d.is_claimed
            && (!d.benefits.is_empty() || self.preconditions_chain().contains(d.id.as_str()))
            && d.required_minutes > 0
            && d.extra_minutes < MAX_EXTRA_MINUTES
    }

    fn drop_base_can_earn(&self, d: &TimedDrop) -> bool {
        let n = now();
        self.drop_base_earn_conditions(d) && d.starts_at <= n && n < d.ends_at
    }

    fn drop_can_earn_within(&self, d: &TimedDrop, stamp: DateTime<Utc>) -> bool {
        self.drop_base_earn_conditions(d) && d.ends_at > now() && d.starts_at < stamp
    }

    pub fn drop_can_earn(&self, d: &TimedDrop, channel: Option<&ChannelRef>, ignore_status: bool) -> bool {
        self.drop_base_can_earn(d) && self.base_can_earn(channel, ignore_status)
    }

    pub fn drop_can_claim(&self, d: &TimedDrop) -> bool {
        d.claim_id.is_some() && !d.is_claimed && now() < self.ends_at + Duration::hours(24)
    }

    fn base_can_earn(&self, channel: Option<&ChannelRef>, ignore_status: bool) -> bool {
        self.eligible()
            && self.active()
            && match channel {
                None => true,
                Some(ch) => {
                    (self.allowed_channels.is_empty()
                        || self.allowed_channels.iter().any(|a| a.id == ch.id))
                        && (ignore_status
                            || ch.game.map(|g| *g == self.game).unwrap_or(false)
                            || self.game.is_special())
                }
            }
    }

    pub fn can_earn(&self, channel: Option<&ChannelRef>, ignore_status: bool) -> bool {
        self.base_can_earn(channel, ignore_status)
            && self.drops.iter().any(|d| self.drop_base_can_earn(d))
    }

    pub fn can_earn_within(&self, stamp: DateTime<Utc>) -> bool {
        self.eligible()
            && self.valid
            && self.ends_at > now()
            && self.starts_at < stamp
            && self.drops.iter().any(|d| self.drop_can_earn_within(d, stamp))
    }

    pub fn remaining_minutes(&self) -> i64 {
        self.drops.iter().map(|d| self.total_remaining(d, 0)).max().unwrap_or(0)
    }

    pub fn availability(&self) -> f64 {
        let n = now();
        self.drops
            .iter()
            .map(|d| {
                let rem = self.total_remaining(d, 0);
                if d.required_minutes > 0 && rem > 0 && n < d.ends_at {
                    ((d.ends_at - n).num_seconds() as f64 / 60.0) / rem as f64
                } else {
                    f64::INFINITY
                }
            })
            .fold(f64::INFINITY, f64::min)
    }

    /// The drop that will be finished first among the ones currently earnable.
    pub fn first_drop(&self) -> Option<usize> {
        self.drops
            .iter()
            .enumerate()
            .filter(|(_, d)| self.drop_can_earn(d, None, false))
            .min_by_key(|(_, d)| d.remaining_minutes())
            .map(|(i, _)| i)
    }

    pub fn update_real_minutes(&mut self, delta: i64) {
        for d in &mut self.drops {
            d.update_real_minutes(delta);
        }
    }

    /// Sets the minutes of one drop (as reported by Twitch), shifting the whole campaign.
    pub fn update_minutes(&mut self, drop_idx: usize, new_minutes: i64) {
        let d = &self.drops[drop_idx];
        let mut delta = new_minutes - d.real_minutes;
        if d.real_minutes + delta < 0 {
            delta = -d.real_minutes;
        } else if d.real_minutes + delta > d.required_minutes {
            delta = d.required_minutes - d.real_minutes;
        }
        self.update_real_minutes(delta);
    }

    /// Pretend-mining: +1 minute for every earnable drop. Returns true if the extra-minutes
    /// cap was hit (the channel should be switched).
    pub fn bump_minutes(&mut self, channel: &ChannelRef) -> bool {
        let earnable: Vec<usize> = (0..self.drops.len())
            .filter(|&i| self.drop_can_earn(&self.drops[i], Some(channel), false))
            .collect();
        let mut capped = false;
        for i in earnable {
            let d = &mut self.drops[i];
            d.extra_minutes += 1;
            if d.extra_minutes >= MAX_EXTRA_MINUTES {
                capped = true;
            }
        }
        capped
    }
}

// ---------------------------------------------------------------------------
// channels
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Stream {
    pub broadcast_id: String,
    pub game: Option<Game>,
    pub viewers: i64,
    pub drops_enabled: bool,
}

#[derive(Clone, Debug)]
pub struct Channel {
    pub id: i64,
    pub login: String,
    pub display_name: Option<String>,
    pub acl_based: bool,
    pub stream: Option<Stream>,
}

impl Channel {
    pub fn from_acl(a: &AclChannel) -> Self {
        Self {
            id: a.id,
            login: a.login.clone(),
            display_name: a.display_name.clone(),
            acl_based: true,
            stream: None,
        }
    }

    /// From a GameDirectory node.
    pub fn from_directory(node: &Value, drops_enabled: bool) -> Option<Self> {
        let b = &node["broadcaster"];
        Some(Self {
            id: b.id_i64("id")?,
            login: b.str_or("login"),
            display_name: b["displayName"].as_str().map(String::from),
            acl_based: false,
            stream: Some(Stream {
                broadcast_id: node.str_or("id"),
                game: Game::from_json(&node["game"]),
                viewers: node["viewersCount"].as_i64().unwrap_or(0),
                drops_enabled,
            }),
        })
    }

    pub fn name(&self) -> &str {
        self.display_name.as_deref().filter(|s| !s.is_empty()).unwrap_or(&self.login)
    }
    pub fn online(&self) -> bool {
        self.stream.is_some()
    }
    pub fn game(&self) -> Option<&Game> {
        self.stream.as_ref().and_then(|s| s.game.as_ref())
    }
    pub fn drops_enabled(&self) -> bool {
        self.stream.as_ref().map(|s| s.drops_enabled).unwrap_or(false)
    }
    pub fn viewers(&self) -> Option<i64> {
        self.stream.as_ref().map(|s| s.viewers)
    }
    pub fn as_ref(&self) -> ChannelRef<'_> {
        ChannelRef { id: self.id, game: self.game() }
    }
    pub fn url(&self) -> String {
        format!("https://www.twitch.tv/{}", self.login)
    }
}

/// Builds a Stream from the GetStreamInfo `data.user` object (None if offline).
pub fn stream_from_user(user: &Value, drops_enabled: bool) -> Option<Stream> {
    let stream = user.get("stream").filter(|s| s.is_object())?;
    let settings = &user["broadcastSettings"];
    Some(Stream {
        broadcast_id: stream.str_or("id"),
        game: Game::from_json(&settings["game"]),
        viewers: stream["viewersCount"].as_i64().unwrap_or(0),
        drops_enabled,
    })
}
