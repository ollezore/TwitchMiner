mod client;
pub mod miner;
mod model;

pub use miner::run;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use miner_common::util::Log;
    use miner_common::{Settings, Snapshot, UiSink};

    use crate::client::KickApi;
    use crate::model::{Campaign, Channel};

    struct Null;
    impl UiSink for Null {
        fn snapshot(&self, _: Snapshot) {}
        fn log(&self, l: String) {
            println!("{l}");
        }
        fn image(&self, _: String, _: Vec<u8>, _: u32, _: u32) {}
    }

    /// Hits the public Kick API: cargo test -p kick-drops-miner -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn public_api() {
        let api = KickApi::new(&Settings::default(), Log::new(Arc::new(Null)));
        let raw = api.campaigns().await.unwrap();
        let campaigns: Vec<Campaign> = raw.iter().filter_map(|c| Campaign::from_json(c, None)).collect();
        println!("campaigns: {} raw, {} parsed", raw.len(), campaigns.len());
        let active: Vec<&Campaign> = campaigns.iter().filter(|c| c.active()).collect();
        for c in &active {
            println!(
                "  {} / {} cat={:?} drops={} acl={} ends={}",
                c.game.name, c.name, c.category_id, c.drops.len(), c.allowed_channels.len(), c.ends_at
            );
        }
        assert!(!campaigns.is_empty());
        let cat = active.iter().find_map(|c| c.category_id).expect("no category campaign");
        let streams = api.live_streams(cat, 5).await.unwrap();
        let mut chans: Vec<Channel> = streams.iter().filter_map(Channel::from_directory).collect();
        println!("live in category {cat}: {}", chans.len());
        if let Some(ch) = chans.first_mut() {
            let data = api.channel(&ch.slug).await.unwrap();
            ch.apply_channel_data(data.as_ref());
            println!(
                "  {} online={} livestream_id={:?} game={:?} viewers={:?}",
                ch.name(), ch.online(), ch.livestream_id(), ch.game().map(|g| &g.name), ch.viewers()
            );
            assert!(ch.livestream_id().is_some());
            let cref = ch.as_ref();
            println!("  can earn something: {}", campaigns.iter().any(|c| c.can_earn(Some(&cref))));
        }
    }
}
