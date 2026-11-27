//! Async image loader with a small on-disk cache. Decoded RGBA buffers are pushed to the UI.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::model::Sink;
use crate::util::data_path;

const MAX_SIDE: u32 = 160;

#[derive(Clone)]
pub struct ImageLoader {
    client: reqwest::Client,
    sink: Sink,
    requested: Arc<Mutex<HashSet<String>>>,
    sem: Arc<tokio::sync::Semaphore>,
}

impl ImageLoader {
    pub fn new(client: reqwest::Client, sink: Sink) -> Self {
        let _ = std::fs::create_dir_all(cache_dir());
        Self {
            client,
            sink,
            requested: Arc::new(Mutex::new(HashSet::new())),
            sem: Arc::new(tokio::sync::Semaphore::new(6)),
        }
    }

    /// Requests an image; it is fetched once and delivered via `UiSink::image`.
    pub fn request(&self, url: &str) {
        if url.is_empty() {
            return;
        }
        if !self.requested.lock().unwrap().insert(url.to_string()) {
            return;
        }
        let this = self.clone();
        let url = url.to_string();
        tokio::spawn(async move {
            let _permit = this.sem.acquire().await;
            match this.load(&url).await {
                Some((rgba, w, h)) => this.sink.image(url, rgba, w, h),
                None => {
                    // allow a retry on the next request
                    this.requested.lock().unwrap().remove(&url);
                }
            }
        });
    }

    async fn load(&self, url: &str) -> Option<(Vec<u8>, u32, u32)> {
        let path = cache_file(url);
        let bytes = match tokio::fs::read(&path).await {
            Ok(b) if !b.is_empty() => b,
            _ => {
                let resp = self.client.get(url).send().await.ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let b = resp.bytes().await.ok()?.to_vec();
                let _ = tokio::fs::write(&path, &b).await;
                b
            }
        };
        tokio::task::spawn_blocking(move || {
            let img = image::load_from_memory(&bytes).ok()?;
            let img = if img.width() > MAX_SIDE || img.height() > MAX_SIDE {
                img.thumbnail(MAX_SIDE, MAX_SIDE)
            } else {
                img
            };
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            Some((rgba.into_raw(), w, h))
        })
        .await
        .ok()?
    }
}

fn cache_dir() -> PathBuf {
    data_path("cache")
}

fn cache_file(url: &str) -> PathBuf {
    let mut h = DefaultHasher::new();
    url.hash(&mut h);
    cache_dir().join(format!("{:016x}.img", h.finish()))
}
