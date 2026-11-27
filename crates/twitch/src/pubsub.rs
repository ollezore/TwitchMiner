//! Twitch PubSub connection for the user topics (drop progress / claims / notifications).

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use miner_common::util::{Backoff, nonce_alnum};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::{Instant, sleep_until};
use tokio_tungstenite::tungstenite::Message;

use crate::miner::Event;

const URL: &str = "wss://pubsub-edge.twitch.tv/v1";
const PING_INTERVAL: Duration = Duration::from_secs(180);
const PONG_TIMEOUT: Duration = Duration::from_secs(10);

pub async fn run(token: String, user_id: i64, events: UnboundedSender<Event>) {
    let topics = vec![
        format!("user-drop-events.{user_id}"),
        format!("onsite-notifications.{user_id}"),
    ];
    let mut backoff = Backoff::new(180.0);
    loop {
        let _ = events.send(Event::PubSubStatus("PubSub: подключение…".into()));
        match tokio_tungstenite::connect_async(URL).await {
            Ok((ws, _)) => {
                let (mut write, mut read) = ws.split();
                let listen = json!({
                    "type": "LISTEN",
                    "nonce": nonce_alnum(30),
                    "data": { "topics": topics, "auth_token": token },
                });
                if write.send(Message::Text(listen.to_string().into())).await.is_err() {
                    continue;
                }
                let _ = events.send(Event::PubSubStatus("PubSub: подключено".into()));
                let mut next_ping = Instant::now() + Duration::from_secs(5);
                let mut pong_deadline: Option<Instant> = None;
                loop {
                    let far = Instant::now() + Duration::from_secs(3600);
                    tokio::select! {
                        msg = read.next() => {
                            let Some(Ok(msg)) = msg else { break };
                            let text = match msg {
                                Message::Text(t) => t.to_string(),
                                Message::Ping(p) => { let _ = write.send(Message::Pong(p)).await; continue; }
                                Message::Close(_) => break,
                                _ => continue,
                            };
                            let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                            match v["type"].as_str().unwrap_or_default() {
                                "PONG" => pong_deadline = None,
                                "RECONNECT" => break,
                                "RESPONSE" => {
                                    let err = v["error"].as_str().unwrap_or_default();
                                    if !err.is_empty() {
                                        let _ = events.send(Event::PubSubStatus(format!("PubSub: ошибка {err}")));
                                        if err == "ERR_BADAUTH" {
                                            let _ = events.send(Event::AuthFailed);
                                            return;
                                        }
                                    } else {
                                        backoff.reset();
                                    }
                                }
                                "MESSAGE" => {
                                    let topic = v["data"]["topic"].as_str().unwrap_or_default().to_string();
                                    if let Some(raw) = v["data"]["message"].as_str() {
                                        if let Ok(message) = serde_json::from_str::<Value>(raw) {
                                            let _ = events.send(Event::PubSub { topic, message });
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        _ = sleep_until(next_ping) => {
                            if write.send(Message::Text(json!({"type": "PING"}).to_string().into())).await.is_err() {
                                break;
                            }
                            // jitter the interval a little, like a real client
                            next_ping = Instant::now() + PING_INTERVAL + Duration::from_secs(fastrand::u64(0..30));
                            pong_deadline = Some(Instant::now() + PONG_TIMEOUT);
                        }
                        _ = sleep_until(pong_deadline.unwrap_or(far)) => {
                            // no PONG in time -> reconnect
                            break;
                        }
                    }
                }
            }
            Err(e) => {
                let _ = events.send(Event::PubSubStatus(format!("PubSub: {e}")));
            }
        }
        let _ = events.send(Event::PubSubStatus("PubSub: переподключение…".into()));
        tokio::time::sleep(backoff.next_delay()).await;
    }
}
