//! Twitch GQL persisted operations (hashes taken from DevilXD/TwitchDropsMiner).

use serde_json::{Value, json};

fn persisted(name: &str, hash: &str, variables: Value) -> Value {
    json!({
        "operationName": name,
        "extensions": { "persistedQuery": { "version": 1, "sha256Hash": hash } },
        "variables": variables,
    })
}

pub fn stream_info(login: &str) -> Value {
    persisted(
        "VideoPlayerStreamInfoOverlayChannel",
        "198492e0857f6aedead9665c81c5a06d67b25b58034649687124083ff288597d",
        json!({ "channel": login }),
    )
}

pub fn claim_drop(drop_instance_id: &str) -> Value {
    persisted(
        "DropsPage_ClaimDropRewards",
        "a455deea71bdc9015b78eb49f4acfbce8baa7ccbedd28e549bb025bd0f751930",
        json!({ "input": { "dropInstanceID": drop_instance_id } }),
    )
}

pub fn inventory() -> Value {
    persisted(
        "Inventory",
        "8337eb8541b314040b0edde0c09c5c7a2783ba1960aa9edfbf3bac16d0fec404",
        json!({ "fetchRewardCampaigns": false }),
    )
}

pub fn current_drop(channel_id: i64) -> Value {
    persisted(
        "DropCurrentSessionContext",
        "4d06b702d25d652afb9ef835d2a550031f1cf762b193523a92166f40ea3d142b",
        json!({ "channelID": channel_id.to_string(), "channelLogin": "" }),
    )
}

pub fn campaigns() -> Value {
    persisted(
        "ViewerDropsDashboard",
        "c16bb890cc8ce7647a96ee69cd313d423a378a3dedadf630a1017cde18975feb",
        json!({ "fetchRewardCampaigns": false }),
    )
}

pub fn campaign_details(user_id: i64, campaign_id: &str) -> Value {
    persisted(
        "DropCampaignDetails",
        "039277bf98f3130929262cc7c6efd9c141ca3749cb6dca442fc8ead9a53f77c1",
        json!({ "channelLogin": user_id.to_string(), "dropID": campaign_id }),
    )
}

pub fn available_drops(channel_id: i64) -> Value {
    persisted(
        "DropsHighlightService_AvailableDrops",
        "782dad0f032942260171d2d80a654f88bdd0c5a9dddc392e9bc92218a0f42d20",
        json!({ "channelID": channel_id.to_string() }),
    )
}

pub fn playback_access_token(login: &str) -> Value {
    persisted(
        "PlaybackAccessToken",
        "ed230aa1e33e07eebb8928504583da78a5173989fadfb1ac94be06a04f3cdbe9",
        json!({
            "isLive": true,
            "isVod": false,
            "login": login,
            "platform": "web",
            "playerType": "site",
            "vodID": "",
        }),
    )
}

pub fn game_directory(slug: &str, limit: u32, drops_enabled: bool) -> Value {
    let filters: Vec<&str> = if drops_enabled { vec!["DROPS_ENABLED"] } else { vec![] };
    persisted(
        "DirectoryPage_Game",
        "86bcceb4e8b1a51256ff8eed8bd8aae4acacf80d737efe904f84f3aeadf8cafd",
        json!({
            "limit": limit,
            "slug": slug,
            "imageWidth": 50,
            "includeCostreaming": false,
            "options": {
                "broadcasterLanguages": [],
                "freeformTags": null,
                "includeRestricted": ["SUB_ONLY_LIVE"],
                "recommendationsContext": { "platform": "web" },
                "sort": "RELEVANCE",
                "systemFilters": filters,
                "tags": [],
                "requestID": "JIRA-VXP-2397",
            },
            "sortTypeIsRecency": false,
        }),
    )
}

pub fn notification_delete(id: &str) -> Value {
    persisted(
        "OnsiteNotifications_DeleteNotification",
        "13d463c831f28ffe17dccf55b3148ed8b3edbbd0ebadd56352f1ff0160616816",
        json!({ "input": { "id": id } }),
    )
}

/// Recursive merge of two JSON objects; `primary` wins on conflicts.
pub fn merge(primary: &Value, secondary: &Value) -> Value {
    match (primary, secondary) {
        (Value::Object(p), Value::Object(s)) => {
            let mut out = s.clone();
            for (k, pv) in p {
                let merged = match s.get(k) {
                    Some(sv) if pv.is_object() && sv.is_object() => merge(pv, sv),
                    _ => pv.clone(),
                };
                out.insert(k.clone(), merged);
            }
            Value::Object(out)
        }
        (p, _) => p.clone(),
    }
}

/// Helpers to dig into JSON without panicking.
pub trait JsonExt {
    fn path(&self, keys: &[&str]) -> &Value;
    fn str_or(&self, key: &str) -> String;
    fn id_i64(&self, key: &str) -> Option<i64>;
}

impl JsonExt for Value {
    fn path(&self, keys: &[&str]) -> &Value {
        let mut cur = self;
        for k in keys {
            cur = &cur[*k];
        }
        cur
    }
    fn str_or(&self, key: &str) -> String {
        match &self[key] {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        }
    }
    fn id_i64(&self, key: &str) -> Option<i64> {
        match &self[key] {
            Value::String(s) => s.parse().ok(),
            Value::Number(n) => n.as_i64(),
            _ => None,
        }
    }
}
