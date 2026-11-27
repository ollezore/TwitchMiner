//! Kick drop campaigns and channels (port of KickDropsMiner inventory.py / channel.py).

use std::hash::{DefaultHasher, Hash, Hasher};

use chrono::{DateTime, Utc};
use miner_common::util::{now, parse_time};
use serde_json::Value;

fn id_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn s(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

pub fn image_url(value: &str) -> String {
    if value.is_empty() {
        "https://ext.kick.com/drops/organization/kickdrops.png".into()
    } else if value.starts_with("http://") || value.starts_with("https://") {
        value.into()
    } else {
        format!("https://ext.kick.com/{}", value.trim_start_matches('/'))
    }
}

#[derive(Clone, Debug)]
pub struct Game {
    pub id: i64,
    pub name: String,
}

impl PartialEq for Game {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

#[derive(Clone, Debug)]
pub struct Drop {
    pub id: String,
    pub name: String,
    pub image_url: String,
    pub required_minutes: i64,
    pub real_minutes: i64,
    pub claimed: bool,
}

impl Drop {
    pub fn current_minutes(&self) -> i64 {
        self.real_minutes.min(self.required_minutes)
    }
    pub fn remaining_minutes(&self) -> i64 {
        (self.required_minutes - self.current_minutes()).max(0)
    }
    pub fn progress(&self) -> f32 {
        if self.required_minutes <= 0 {
            return if self.claimed { 1.0 } else { 0.0 };
        }
        (self.current_minutes() as f32 / self.required_minutes as f32).min(1.0)
    }
    pub fn can_claim(&self) -> bool {
        !self.claimed && self.progress() >= 1.0
    }

    /// Applies a progress entry from /drops/progress. Returns true if something changed.
    pub fn apply_progress(&mut self, data: &Value) -> bool {
        let old = (self.real_minutes, self.claimed);
        if let Some(c) = data["claimed"].as_bool() {
            self.claimed = c;
        }
        if let Some(p) = data["progress"].as_f64() {
            if p <= 1.0 {
                self.real_minutes = (self.required_minutes as f64 * p.max(0.0)).round() as i64;
            } else {
                self.real_minutes = (p.round() as i64).min(self.required_minutes);
            }
        }
        if self.claimed {
            self.real_minutes = self.required_minutes;
        }
        old != (self.real_minutes, self.claimed)
    }
}

#[derive(Clone, Debug)]
pub struct AclChannel {
    pub id: i64,
    pub slug: String,
    pub username: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Campaign {
    pub id: String,
    pub name: String,
    pub game: Game,
    pub category_id: Option<i64>,
    pub link_url: String,
    pub image_url: String,
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    pub valid: bool,
    /// Kick refuses to hand out rewards (account not linked): do not mine this campaign.
    pub blocked: bool,
    pub allowed_channels: Vec<AclChannel>,
    pub drops: Vec<Drop>,
}

pub struct ChannelRef<'a> {
    pub id: i64,
    pub game: Option<&'a Game>,
}

impl Campaign {
    pub fn from_json(v: &Value, progress: Option<&Value>) -> Option<Self> {
        let id = s(&v["id"]);
        if id.is_empty() {
            return None;
        }
        let name = {
            let n = s(&v["name"]);
            if n.is_empty() { "Kick Campaign".to_string() } else { n }
        };
        let category = v.get("category").filter(|c| c.is_object());
        let (game, category_id) = match category.and_then(|c| id_i64(&c["id"]).map(|i| (i, c))) {
            Some((cid, c)) => (Game { id: cid, name: s(&c["name"]) }, Some(cid)),
            None => {
                // channel-specific campaigns have no category: give them a stable synthetic game
                let mut h = DefaultHasher::new();
                id.hash(&mut h);
                let synthetic = -((h.finish() & 0x7fff_ffff) as i64) - 1;
                (Game { id: synthetic, name: name.clone() }, None)
            }
        };
        let allowed_channels = v["channels"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|c| {
                        let user = &c["user"];
                        let slug = {
                            let sl = s(&c["slug"]);
                            if sl.is_empty() { s(&user["username"]) } else { sl }
                        };
                        Some(AclChannel {
                            id: id_i64(&c["id"])?,
                            slug,
                            username: user["username"].as_str().map(String::from),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut drops: Vec<Drop> = v["rewards"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|r| {
                        let rid = s(&r["id"]);
                        if rid.is_empty() {
                            return None;
                        }
                        Some(Drop {
                            id: rid,
                            name: {
                                let n = s(&r["name"]);
                                if n.is_empty() { "Kick Drop".into() } else { n }
                            },
                            image_url: image_url(r["image_url"].as_str().unwrap_or_default()),
                            required_minutes: r["required_units"].as_i64().unwrap_or(0).max(0),
                            real_minutes: 0,
                            claimed: false,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        if drops.is_empty() {
            return None;
        }
        if let Some(p) = progress {
            apply_rewards(&mut drops, p);
        }
        let img = drops
            .first()
            .map(|d| d.image_url.clone())
            .unwrap_or_else(|| image_url(category.and_then(|c| c["image_url"].as_str()).unwrap_or_default()));
        let link = {
            let c = s(&v["connect_url"]);
            if !c.is_empty() {
                c
            } else {
                let u = s(&v["url"]);
                if u.is_empty() { "https://kick.com/drops".into() } else { u }
            }
        };
        Some(Self {
            id,
            name,
            game,
            category_id,
            link_url: link,
            image_url: img,
            starts_at: parse_time(v["starts_at"].as_str()?)?,
            ends_at: parse_time(v["ends_at"].as_str()?)?,
            valid: v["status"].as_str().map(|s| s.to_lowercase()) != Some("expired".into()),
            blocked: false,
            allowed_channels,
            drops,
        })
    }

    pub fn update_progress(&mut self, data: &Value) -> bool {
        apply_rewards(&mut self.drops, data)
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
    pub fn finished(&self) -> bool {
        !self.drops.is_empty() && self.drops.iter().all(|d| d.claimed)
    }
    pub fn claimed_drops(&self) -> usize {
        self.drops.iter().filter(|d| d.claimed).count()
    }
    pub fn progress(&self) -> f32 {
        if self.drops.is_empty() {
            return 0.0;
        }
        self.drops.iter().map(|d| d.progress()).sum::<f32>() / self.drops.len() as f32
    }
    pub fn remaining_minutes(&self) -> i64 {
        self.drops.iter().map(|d| d.remaining_minutes()).max().unwrap_or(0)
    }
    pub fn availability(&self) -> f64 {
        let n = now();
        self.drops
            .iter()
            .map(|d| {
                if d.remaining_minutes() > 0 && n < self.ends_at {
                    ((self.ends_at - n).num_seconds() as f64 / 60.0) / d.remaining_minutes() as f64
                } else {
                    f64::INFINITY
                }
            })
            .fold(f64::INFINITY, f64::min)
    }
    pub fn time_triggers(&self) -> [DateTime<Utc>; 2] {
        [self.starts_at, self.ends_at]
    }

    fn has_unfinished(&self) -> bool {
        self.drops.iter().any(|d| d.progress() < 1.0 && !d.claimed)
    }

    pub fn can_earn(&self, channel: Option<&ChannelRef>) -> bool {
        if self.blocked || !self.active() || self.finished() || !self.has_unfinished() {
            return false;
        }
        let Some(ch) = channel else { return true };
        if !self.allowed_channels.is_empty() && !self.allowed_channels.iter().any(|a| a.id == ch.id) {
            return false;
        }
        match self.category_id {
            Some(cid) => ch.game.map(|g| g.id == cid).unwrap_or(false),
            None => true,
        }
    }

    pub fn can_earn_within(&self, stamp: DateTime<Utc>) -> bool {
        !self.blocked && self.valid && self.ends_at > now() && self.starts_at < stamp && self.has_unfinished()
    }

    pub fn drop_can_earn(&self, d: &Drop, channel: Option<&ChannelRef>) -> bool {
        !d.claimed && d.required_minutes > 0 && d.progress() < 1.0 && self.can_earn(channel)
    }

    pub fn first_drop(&self) -> Option<usize> {
        self.drops
            .iter()
            .enumerate()
            .filter(|(_, d)| self.drop_can_earn(d, None))
            .min_by_key(|(_, d)| d.required_minutes)
            .map(|(i, _)| i)
    }
}

fn apply_rewards(drops: &mut [Drop], data: &Value) -> bool {
    let mut changed = false;
    for r in data["rewards"].as_array().into_iter().flatten() {
        let rid = s(&r["id"]);
        if let Some(d) = drops.iter_mut().find(|d| d.id == rid) {
            changed |= d.apply_progress(r);
        }
    }
    changed
}

// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Stream {
    /// Numeric livestream id from /api/v2/channels (needed for watch events).
    pub livestream_id: Option<i64>,
    pub game: Option<Game>,
    pub viewers: i64,
}

#[derive(Clone, Debug)]
pub struct Channel {
    pub id: i64,
    pub slug: String,
    pub username: Option<String>,
    pub acl_based: bool,
    pub stream: Option<Stream>,
}

impl Channel {
    pub fn from_acl(a: &AclChannel) -> Self {
        Self {
            id: a.id,
            slug: a.slug.clone(),
            username: a.username.clone(),
            acl_based: true,
            stream: None,
        }
    }

    /// From a /api/v1/livestreams entry.
    pub fn from_directory(v: &Value) -> Option<Self> {
        let ch = &v["channel"];
        let slug = {
            let sl = s(&ch["slug"]);
            if sl.is_empty() { s(&ch["username"]) } else { sl }
        };
        Some(Self {
            id: id_i64(&ch["id"])?,
            slug,
            username: ch["username"].as_str().map(String::from),
            acl_based: false,
            stream: Some(Stream {
                livestream_id: None,
                game: v
                    .get("category")
                    .filter(|c| c.is_object())
                    .and_then(|c| Some(Game { id: id_i64(&c["id"])?, name: s(&c["name"]) })),
                viewers: v["viewer_count"].as_i64().unwrap_or(0),
            }),
        })
    }

    /// Updates from a /api/v2/channels/{slug} response.
    pub fn apply_channel_data(&mut self, data: Option<&Value>) {
        let Some(data) = data else {
            self.stream = None;
            return;
        };
        if let Some(u) = data["user"]["username"].as_str() {
            self.username = Some(u.to_string());
        }
        let ls = &data["livestream"];
        if !ls.is_object() || !ls["is_live"].as_bool().unwrap_or(false) {
            self.stream = None;
            return;
        }
        let game = ls["categories"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|c| Some(Game { id: id_i64(&c["id"])?, name: s(&c["name"]) }));
        self.stream = Some(Stream {
            livestream_id: id_i64(&ls["id"]),
            game,
            viewers: ls["viewer_count"].as_i64().unwrap_or(0),
        });
    }

    pub fn name(&self) -> &str {
        self.username.as_deref().filter(|s| !s.is_empty()).unwrap_or(&self.slug)
    }
    pub fn online(&self) -> bool {
        self.stream.is_some()
    }
    pub fn game(&self) -> Option<&Game> {
        self.stream.as_ref().and_then(|s| s.game.as_ref())
    }
    pub fn viewers(&self) -> Option<i64> {
        self.stream.as_ref().map(|s| s.viewers)
    }
    pub fn livestream_id(&self) -> Option<i64> {
        self.stream.as_ref().and_then(|s| s.livestream_id)
    }
    pub fn as_ref(&self) -> ChannelRef<'_> {
        ChannelRef { id: self.id, game: self.game() }
    }
    pub fn url(&self) -> String {
        format!("https://kick.com/{}", self.slug)
    }
}
