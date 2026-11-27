mod client;
mod gql;
mod inventory;
pub mod miner;
mod pubsub;

pub use miner::run;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use miner_common::util::Log;
    use miner_common::{Settings, Snapshot, UiSink};

    use crate::client::{Api, WEB_CLIENT_ID};
    use crate::gql;
    use crate::inventory::{Channel, stream_from_user};

    struct Null;
    impl UiSink for Null {
        fn snapshot(&self, _: Snapshot) {}
        fn log(&self, l: String) {
            println!("{l}");
        }
        fn image(&self, _: String, _: Vec<u8>, _: u32, _: u32) {}
    }

    /// Anonymous GQL + watch chain: cargo test -p twitch-drops-miner -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn anonymous_gql_and_watch() {
        let api = Api::new(&Settings::default(), Log::new(Arc::new(Null)));
        {
            let mut a = api.auth.write().unwrap();
            a.client_id = WEB_CLIENT_ID.into();
            a.access_token.clear();
        }
        let resp = api.gql(&gql::game_directory("just-chatting", 5, false)).await.unwrap();
        let edges = resp["data"]["game"]["streams"]["edges"].as_array().cloned().unwrap_or_default();
        let chans: Vec<Channel> = edges.iter().filter_map(|e| Channel::from_directory(&e["node"], false)).collect();
        println!("directory: {} channels", chans.len());
        let ch = chans.first().expect("no channels");
        println!("  {} game={:?} viewers={:?}", ch.name(), ch.game().map(|g| &g.slug), ch.viewers());

        let batch = api.gql_batch(chans.iter().map(|c| gql::stream_info(&c.login)).collect()).await.unwrap();
        let online = batch.iter().filter(|r| stream_from_user(&r["data"]["user"], true).is_some()).count();
        println!("stream_info batch: {online}/{} online", batch.len());
        assert!(online > 0);

        let url = api.stream_playlist_url(&ch.login).await.unwrap().expect("no playlist");
        println!("playlist: {}…", &url[..url.len().min(70)]);
        let ok = api.watch_playlist(&url).await.unwrap();
        println!("watch (HEAD segments) ok = {ok}");
        assert!(ok);
    }
}

#[cfg(test)]
mod debug_tests {
    use std::sync::Arc;

    use miner_common::util::Log;
    use miner_common::{Settings, Snapshot, UiSink};

    use crate::client::{Api, AuthData};
    use crate::gql;

    struct Null;
    impl UiSink for Null {
        fn snapshot(&self, _: Snapshot) {}
        fn log(&self, l: String) { println!("{l}"); }
        fn image(&self, _: String, _: Vec<u8>, _: u32, _: u32) {}
    }

    /// TWITCH_AUTH=<path to auth.json> cargo test -p twitch-drops-miner dump_inventory -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn dump_inventory() {
        let path = std::env::var("TWITCH_AUTH").unwrap();
        let auth: AuthData = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let api = Api::new(&Settings::default(), Log::new(Arc::new(Null)));
        *api.auth.write().unwrap() = auth;
        for (name, op) in [("Inventory", gql::inventory()), ("Campaigns", gql::campaigns())] {
            let r = api.gql(&op).await.unwrap();
            let s = r.to_string();
            println!("== {name}: {}", &s[..s.len().min(1500)]);
        }
    }
}
