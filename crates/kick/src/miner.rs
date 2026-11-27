//! The Kick miner state machine (port of KickDropsMiner kick.py).

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use futures_util::{SinkExt, StreamExt};
use miner_common::images::ImageLoader;
use miner_common::util::{Log, notify, now, now_ms, parse_netscape_cookies};
use miner_common::{
    ActiveDropView, BackendContext, CampaignStatus, CampaignView, ChannelStatus, ChannelView,
    DropView, LoginState, LoginView, PriorityMode, Settings, Sink, Snapshot, UiCommand,
};
use serde_json::json;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::watch;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::client::{AuthError, KICK_URL, KickApi, Session, USER_AGENT, is_auth_error};
use crate::model::{Campaign, Channel, Game};

const POLL_INTERVAL: Duration = Duration::from_secs(60);
const MAX_CHANNELS: usize = 60;
const CHECK_CONCURRENCY: usize = 6;

#[derive(Debug)]
pub enum Event {
    /// A watch event was sent for this channel (once a minute).
    WatchTick { channel_id: i64 },
    WsStatus(String),
    AuthFailed(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Idle,
    InventoryFetch,
    GamesUpdate,
    ChannelsCleanup,
    ChannelsFetch,
    ChannelSwitch,
}

#[derive(Clone, Debug)]
struct WatchTarget {
    channel_id: i64,
    livestream_id: i64,
}

enum Wake {
    Cmd(Option<UiCommand>),
    Ev(Event),
    Poll,
    Maintenance,
}

pub struct Miner {
    api: Arc<KickApi>,
    sink: Sink,
    log: Log,
    settings: Settings,
    images: ImageLoader,
    commands: UnboundedReceiver<UiCommand>,
    ev_tx: UnboundedSender<Event>,
    ev_rx: UnboundedReceiver<Event>,
    watch_tx: watch::Sender<Option<WatchTarget>>,

    inventory: Vec<Campaign>,
    wanted: Vec<Game>,
    channels: Vec<Channel>,
    watching: Option<i64>,
    selected: Option<i64>,
    next_state: Option<State>,
    full_cleanup: bool,
    /// Campaigns whose rewards Kick refuses to hand out (account not linked): id -> connect url.
    unlinked: std::collections::HashMap<String, String>,

    login: LoginView,
    status: String,
    ws_status: String,
    progress_at_ms: i64,
    maintenance_at: Instant,
}

pub async fn run(ctx: BackendContext) {
    let mut m = Miner::new(ctx);
    tokio::spawn(watch_task(m.api.clone(), m.watch_tx.subscribe(), m.ev_tx.clone()));
    loop {
        m.login_flow().await;
        match m.main_loop().await {
            Ok(()) => {}
            Err(e) if is_auth_error(&e) => {
                m.log.warn(format!("{e}"));
                m.reset();
                m.login.message = format!("{e}");
                m.api.session.write().unwrap().token.clear();
            }
            Err(e) => {
                m.log.error(format!("Ошибка: {e:#}"));
                m.reset();
                m.status = "Ошибка, перезапуск через 30 с…".into();
                m.publish();
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// viewer websocket
// ---------------------------------------------------------------------------

enum SessionEnd {
    TargetChanged,
}

async fn watch_task(
    api: Arc<KickApi>,
    mut rx: watch::Receiver<Option<WatchTarget>>,
    events: UnboundedSender<Event>,
) {
    loop {
        let target = rx.borrow_and_update().clone();
        let Some(t) = target else {
            let _ = events.send(Event::WsStatus("Вебсокет: не подключён".into()));
            if rx.changed().await.is_err() {
                return;
            }
            continue;
        };
        match watch_session(&api, &t, &mut rx, &events).await {
            Ok(SessionEnd::TargetChanged) => continue,
            Err(e) => {
                if is_auth_error(&e) {
                    let _ = events.send(Event::AuthFailed(e.to_string()));
                } else {
                    let _ = events.send(Event::WsStatus(format!("Вебсокет: переподключение ({e})")));
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                    r = rx.changed() => if r.is_err() { return; },
                }
            }
        }
    }
}

async fn watch_session(
    api: &KickApi,
    t: &WatchTarget,
    rx: &mut watch::Receiver<Option<WatchTarget>>,
    events: &UnboundedSender<Event>,
) -> Result<SessionEnd> {
    let _ = events.send(Event::WsStatus("Вебсокет: подключение…".into()));
    let token = api.viewer_token().await?;
    let mut req = format!("wss://websockets.kick.com/viewer/v1/connect?token={token}").into_client_request()?;
    req.headers_mut().insert("Origin", KICK_URL.parse()?);
    req.headers_mut().insert("User-Agent", USER_AGENT.parse()?);
    let cookies = api.cookie_header();
    if !cookies.is_empty() {
        req.headers_mut().insert("Cookie", cookies.parse()?);
    }
    let (ws, _) = tokio::time::timeout(Duration::from_secs(20), tokio_tungstenite::connect_async(req)).await??;
    let (mut write, mut read) = ws.split();
    let _ = events.send(Event::WsStatus("Вебсокет: подключено".into()));

    let mut send_handshake = true;
    let mut next_send = Instant::now();
    let mut next_watch_event = Instant::now() + Duration::from_secs(60);
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(next_send) => {
                let msg = if send_handshake {
                    json!({ "type": "channel_handshake", "data": { "message": { "channelId": t.channel_id } } })
                } else {
                    json!({ "type": "ping" })
                };
                send_handshake = !send_handshake;
                write.send(Message::Text(msg.to_string().into())).await?;
                if Instant::now() >= next_watch_event {
                    let ev = json!({
                        "type": "user_event",
                        "data": { "message": {
                            "name": "tracking.user.watch.livestream",
                            "channel_id": t.channel_id,
                            "livestream_id": t.livestream_id,
                        } }
                    });
                    write.send(Message::Text(ev.to_string().into())).await?;
                    next_watch_event = Instant::now() + Duration::from_secs(60);
                    let _ = events.send(Event::WatchTick { channel_id: t.channel_id });
                }
                next_send = Instant::now() + Duration::from_millis(fastrand::u64(13_000..18_000));
            }
            msg = read.next() => {
                match msg {
                    Some(Ok(Message::Ping(p))) => { write.send(Message::Pong(p)).await?; }
                    Some(Ok(Message::Close(_))) | None => anyhow::bail!("соединение закрыто"),
                    Some(Err(e)) => return Err(e.into()),
                    Some(Ok(_)) => {}
                }
            }
            r = rx.changed() => {
                let _ = write.send(Message::Close(None)).await;
                if r.is_err() {
                    anyhow::bail!("остановлено");
                }
                return Ok(SessionEnd::TargetChanged);
            }
        }
    }
}

// ---------------------------------------------------------------------------

impl Miner {
    fn new(ctx: BackendContext) -> Self {
        let log = Log::new(ctx.sink.clone());
        let api = Arc::new(KickApi::new(&ctx.settings, log.clone()));
        let images = ImageLoader::new(api.http(), ctx.sink.clone());
        let (ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
        let (watch_tx, _) = watch::channel(None);
        Self {
            api,
            sink: ctx.sink,
            log,
            settings: ctx.settings,
            images,
            commands: ctx.commands,
            ev_tx,
            ev_rx,
            watch_tx,
            inventory: Vec::new(),
            wanted: Vec::new(),
            channels: Vec::new(),
            watching: None,
            selected: None,
            next_state: None,
            full_cleanup: false,
            unlinked: Default::default(),
            login: LoginView::default(),
            status: "Запуск…".into(),
            ws_status: "Вебсокет: не подключён".into(),
            progress_at_ms: 0,
            maintenance_at: far_future(),
        }
    }

    fn reset(&mut self) {
        self.stop_watching();
        self.inventory.clear();
        self.wanted.clear();
        self.channels.clear();
        self.next_state = None;
        self.maintenance_at = far_future();
        while self.ev_rx.try_recv().is_ok() {}
    }

    fn set_status(&mut self, s: impl Into<String>) {
        self.status = s.into();
        self.publish();
    }

    // ------------------------------------------------------------------
    // login
    // ------------------------------------------------------------------

    async fn login_flow(&mut self) {
        loop {
            if self.api.has_session() {
                self.login.state = LoginState::LoggingIn;
                self.set_status("Проверка сессии…");
                match self.validate_session().await {
                    Ok(true) => {
                        let user = {
                            let s = self.api.session.read().unwrap();
                            s.save();
                            if s.username.is_empty() { "Kick".to_string() } else { s.username.clone() }
                        };
                        self.log.info(format!("Вход выполнен: {user}"));
                        self.login = LoginView { state: LoginState::LoggedIn, user, ..Default::default() };
                        self.publish();
                        return;
                    }
                    Ok(false) => {
                        self.api.session.write().unwrap().token.clear();
                        self.login.message = "Kick отклонил сессию. Импортируйте свежий cookies.txt или session_token.".into();
                    }
                    Err(e) => {
                        self.login.message = format!("Не удалось проверить сессию: {e}");
                        self.login.state = LoginState::LoggedOut;
                        self.set_status("Kick недоступен, повтор через 15 с");
                        tokio::time::sleep(Duration::from_secs(15)).await;
                        continue;
                    }
                }
            }
            self.login.state = LoginState::LoggedOut;
            self.set_status("Требуется вход");
            match self.commands.recv().await {
                None => std::future::pending::<()>().await,
                Some(UiCommand::SubmitToken(t)) => {
                    let cookies = vec![("session_token".to_string(), t.trim().to_string())];
                    self.set_session_from_cookies(cookies);
                }
                Some(UiCommand::ImportCookies(path)) => match std::fs::read_to_string(&path) {
                    Ok(text) => {
                        let cookies = parse_netscape_cookies(&text, "kick.com");
                        if cookies.is_empty() {
                            self.login.message = "В файле нет cookies kick.com.".into();
                        } else if !cookies.iter().any(|(k, v)| k == "session_token" && !v.is_empty()) {
                            self.login.message = "В файле нет cookie session_token — войдите на kick.com и экспортируйте заново.".into();
                        } else {
                            self.set_session_from_cookies(cookies);
                        }
                    }
                    Err(e) => self.login.message = format!("Не удалось прочитать файл: {e}"),
                },
                Some(UiCommand::SettingsChanged(s)) => self.apply_settings(s),
                Some(_) => {}
            }
        }
    }

    fn set_session_from_cookies(&mut self, cookies: Vec<(String, String)>) {
        let raw = cookies
            .iter()
            .find(|(k, _)| k == "session_token")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let mut s = self.api.session.write().unwrap();
        s.token = raw;
        s.cookies = cookies;
        s.username.clear();
        self.login.message.clear();
    }

    /// Tries the decoded and raw forms of the session token.
    async fn validate_session(&mut self) -> Result<bool> {
        let raw = self.api.token();
        for candidate in Session::token_candidates(&raw) {
            self.api.session.write().unwrap().token = candidate.clone();
            match self.api.progress().await {
                Ok(_) => {
                    if let Some(name) = self.api.username().await {
                        self.api.session.write().unwrap().username = name;
                    }
                    return Ok(true);
                }
                Err(e) if is_auth_error(&e) => continue,
                Err(e) => {
                    self.api.session.write().unwrap().token = raw;
                    return Err(e);
                }
            }
        }
        Ok(false)
    }

    // ------------------------------------------------------------------
    // main loop
    // ------------------------------------------------------------------

    async fn main_loop(&mut self) -> Result<()> {
        self.next_state = Some(State::InventoryFetch);
        let mut poll = tokio::time::interval_at(Instant::now() + POLL_INTERVAL, POLL_INTERVAL);
        loop {
            while let Some(st) = self.next_state.take() {
                self.step(st).await?;
                self.publish();
            }
            let wake = tokio::select! {
                c = self.commands.recv() => Wake::Cmd(c),
                Some(e) = self.ev_rx.recv() => Wake::Ev(e),
                _ = poll.tick() => Wake::Poll,
                _ = tokio::time::sleep_until(self.maintenance_at) => Wake::Maintenance,
            };
            match wake {
                Wake::Cmd(None) => std::future::pending::<()>().await,
                Wake::Cmd(Some(UiCommand::Logout)) => {
                    self.log.info("Выход из аккаунта");
                    self.reset();
                    *self.api.session.write().unwrap() = Session::default();
                    Session::delete();
                    self.login = LoginView::default();
                    self.publish();
                    return Ok(());
                }
                Wake::Cmd(Some(cmd)) => self.handle_command(cmd),
                Wake::Ev(Event::WsStatus(s)) => self.ws_status = s,
                Wake::Ev(Event::AuthFailed(msg)) => return Err(AuthError(msg).into()),
                Wake::Ev(Event::WatchTick { channel_id }) => {
                    if self.watching == Some(channel_id) {
                        self.progress_at_ms = now_ms();
                        self.refresh_progress().await?;
                    }
                }
                Wake::Poll => self.poll_channels().await?,
                Wake::Maintenance => {
                    self.maintenance_at = far_future();
                    self.next_state = Some(State::InventoryFetch);
                }
            }
            self.publish();
        }
    }

    fn handle_command(&mut self, cmd: UiCommand) {
        match cmd {
            UiCommand::SelectChannel(id) => {
                self.selected = id.parse().ok();
                self.next_state = Some(State::ChannelSwitch);
            }
            UiCommand::Reload => {
                self.unlinked.clear();
                self.next_state = Some(State::InventoryFetch)
            }
            UiCommand::SettingsChanged(s) => {
                let relevant = s.priority != self.settings.priority
                    || s.exclude != self.settings.exclude
                    || s.priority_mode != self.settings.priority_mode;
                self.apply_settings(s);
                if relevant && self.next_state.is_none() {
                    self.next_state = Some(State::GamesUpdate);
                }
            }
            _ => {}
        }
    }

    fn apply_settings(&mut self, s: Settings) {
        let net_changed = s.proxy != self.settings.proxy || s.connection_quality != self.settings.connection_quality;
        self.settings = s;
        if net_changed {
            self.api.rebuild_http(&self.settings);
        }
    }

    // ------------------------------------------------------------------
    // state machine
    // ------------------------------------------------------------------

    async fn step(&mut self, state: State) -> Result<()> {
        match state {
            State::Idle => {
                self.stop_watching();
                self.set_status("Ожидание — нечего добывать");
            }
            State::InventoryFetch => {
                self.set_status("Загрузка кампаний…");
                self.fetch_inventory().await?;
                self.next_state = Some(State::GamesUpdate);
            }
            State::GamesUpdate => {
                self.claim_all().await?;
                self.compute_wanted();
                self.full_cleanup = true;
                self.next_state = Some(State::ChannelsCleanup);
            }
            State::ChannelsCleanup => {
                if self.full_cleanup || self.wanted.is_empty() {
                    self.channels.clear();
                }
                self.full_cleanup = false;
                if self.wanted.is_empty() {
                    self.log.info("Нет кампаний для добычи (проверьте список приоритета)");
                    self.next_state = Some(State::Idle);
                } else {
                    self.next_state = Some(State::ChannelsFetch);
                }
            }
            State::ChannelsFetch => {
                self.set_status("Поиск каналов…");
                self.fetch_channels().await?;
                self.next_state = Some(State::ChannelSwitch);
            }
            State::ChannelSwitch => {
                self.set_status("Выбор канала…");
                self.switch_channel().await?;
            }
        }
        Ok(())
    }

    fn compute_wanted(&mut self) {
        self.wanted.clear();
        let priority = &self.settings.priority;
        let mode = self.settings.priority_mode;
        let mut order: Vec<usize> = (0..self.inventory.len()).collect();
        match mode {
            PriorityMode::EndingSoonest => order.sort_by_key(|&i| self.inventory[i].ends_at),
            PriorityMode::LowAvailabilityFirst => order.sort_by(|&a, &b| {
                self.inventory[a]
                    .availability()
                    .partial_cmp(&self.inventory[b].availability())
                    .unwrap_or(std::cmp::Ordering::Equal)
            }),
            PriorityMode::PriorityOnly => {}
        }
        order.sort_by_key(|&i| {
            priority
                .iter()
                .position(|p| *p == self.inventory[i].game.name)
                .unwrap_or(usize::MAX)
        });
        let next_hour = now() + chrono::Duration::hours(1);
        for i in order {
            let c = &self.inventory[i];
            if !self.wanted.contains(&c.game)
                && !self.settings.exclude.contains(&c.game.name)
                && (mode != PriorityMode::PriorityOnly || priority.contains(&c.game.name))
                && c.can_earn_within(next_hour)
            {
                self.wanted.push(c.game.clone());
            }
        }
        if !self.wanted.is_empty() {
            let names: Vec<&str> = self.wanted.iter().map(|g| g.name.as_str()).collect();
            self.log.info(format!("Игры для добычи: {}", names.join(", ")));
        }
    }

    async fn fetch_inventory(&mut self) -> Result<()> {
        let (campaigns, progress) = tokio::try_join!(self.api.campaigns(), self.api.progress())?;
        let mut list: Vec<Campaign> = campaigns
            .iter()
            .filter_map(|c| {
                let id = c["id"].as_str().unwrap_or_default();
                let p = progress.iter().find(|p| p["id"].as_str() == Some(id));
                Campaign::from_json(c, p)
            })
            .collect();
        list.sort_by_key(|c| {
            let t = if c.upcoming() { c.starts_at } else { c.ends_at };
            (t, !c.active())
        });
        let n = now();
        let next_hour = n + chrono::Duration::hours(1);
        let next_trigger = list
            .iter()
            .flat_map(|c| c.time_triggers())
            .filter(|t| *t > n)
            .min()
            .unwrap_or(next_hour)
            .min(next_hour);
        self.maintenance_at =
            Instant::now() + Duration::from_secs((next_trigger - n).num_seconds().max(1) as u64 + 1);
        for c in &list {
            self.images.request(&c.image_url);
            for d in &c.drops {
                self.images.request(&d.image_url);
            }
        }
        let active = list.iter().filter(|c| c.active()).count();
        self.log.info(format!("Кампании загружены: {} (активных: {active})", list.len()));
        let mut list = list;
        for c in &mut list {
            c.blocked = self.unlinked.contains_key(&c.id);
        }
        self.inventory = list;
        Ok(())
    }

    async fn refresh_progress(&mut self) -> Result<()> {
        let progress = self.api.progress().await?;
        for p in &progress {
            let id = p["id"].as_str().unwrap_or_default();
            if let Some(c) = self.inventory.iter_mut().find(|c| c.id == id) {
                c.update_progress(p);
            }
        }
        if self.claim_all().await? {
            self.next_state = Some(State::InventoryFetch);
        }
        Ok(())
    }

    /// Claims everything claimable. Returns true if at least one drop was claimed.
    async fn claim_all(&mut self) -> Result<bool> {
        let mut any = false;
        for ci in 0..self.inventory.len() {
            for di in 0..self.inventory[ci].drops.len() {
                if !self.inventory[ci].drops[di].can_claim() || self.unlinked.contains_key(&self.inventory[ci].id) {
                    continue;
                }
                let (rid, cid) = (self.inventory[ci].drops[di].id.clone(), self.inventory[ci].id.clone());
                match self.api.claim(&rid, &cid).await {
                    Ok(true) => {
                        let c = &mut self.inventory[ci];
                        c.drops[di].claimed = true;
                        c.drops[di].real_minutes = c.drops[di].required_minutes;
                        let text = format!(
                            "{}: {} ({}/{})",
                            c.game.name,
                            c.drops[di].name,
                            c.claimed_drops(),
                            c.drops.len()
                        );
                        self.log.info(format!("Получен дроп — {text}"));
                        let d = &c.drops[di];
                        miner_common::history::log_received(&self.settings.file, &c.game.name, &c.name, &d.name, &d.image_url);
                        if self.settings.notifications {
                            notify("Дроп получен", &text);
                        }
                        any = true;
                    }
                    Ok(false) => self.log.warn(format!("Kick не подтвердил получение награды {rid}")),
                    Err(e) if is_auth_error(&e) => return Err(e),
                    Err(e) if format!("{e:#}").contains("INVALID_CLAIM") => {
                        let c = &self.inventory[ci];
                        let url = if c.link_url.is_empty() { "https://kick.com/drops".to_string() } else { c.link_url.clone() };
                        self.log.warn(format!(
                            "Кампания «{}»: аккаунт Kick не привязан к сайту кампании, награда «{}» не выдаётся. Кампания пропущена, привяжите аккаунт: {url} — затем нажмите «Обновить»",
                            c.name, c.drops[di].name
                        ));
                        self.unlinked.insert(c.id.clone(), url);
                        self.inventory[ci].blocked = true;
                        self.next_state = Some(State::GamesUpdate);
                    }
                    Err(e) => self.log.warn(format!("Не удалось получить награду {rid}: {e}")),
                }
            }
        }
        Ok(any)
    }

    async fn fetch_channels(&mut self) -> Result<()> {
        let next_hour = now() + chrono::Duration::hours(1);
        let mut discovered: Vec<Channel> = Vec::new();
        let mut categories: Vec<i64> = Vec::new();
        for c in &self.inventory {
            if !self.wanted.contains(&c.game) || !c.can_earn_within(next_hour) {
                continue;
            }
            if !c.allowed_channels.is_empty() {
                for a in &c.allowed_channels {
                    match discovered.iter_mut().find(|x| x.id == a.id) {
                        Some(x) => x.acl_based = true,
                        None => discovered.push(Channel::from_acl(a)),
                    }
                }
            } else if let Some(cid) = c.category_id {
                if !categories.contains(&cid) {
                    categories.push(cid);
                }
            }
        }
        discovered.truncate(150);
        for cid in categories {
            for v in self.api.live_streams(cid, 20).await? {
                if let Some(ch) = Channel::from_directory(&v) {
                    if !discovered.iter().any(|x| x.id == ch.id) {
                        discovered.push(ch);
                    }
                }
            }
        }
        // ACL channels come without stream info
        let offline: Vec<usize> = (0..discovered.len()).filter(|&i| !discovered[i].online()).collect();
        self.check_channels(&mut discovered, &offline).await;
        discovered.sort_by_key(|c| {
            (
                self.priority_of(c),
                !c.acl_based,
                std::cmp::Reverse(c.viewers().unwrap_or(-1)),
            )
        });
        discovered.truncate(MAX_CHANNELS);
        self.channels = discovered;
        if let Some(w) = self.watching {
            match self.channel_index(w) {
                Some(i) if self.can_watch(&self.channels[i]) => {}
                _ => self.stop_watching(),
            }
        }
        Ok(())
    }

    /// Refreshes the given channels via /api/v2/channels with limited concurrency.
    async fn check_channels(&self, channels: &mut [Channel], idx: &[usize]) {
        for chunk in idx.chunks(CHECK_CONCURRENCY) {
            let futs = chunk.iter().map(|&i| {
                let slug = channels[i].slug.clone();
                let api = self.api.clone();
                async move { (i, api.channel(&slug).await) }
            });
            for (i, res) in futures_util::future::join_all(futs).await {
                match res {
                    Ok(data) => channels[i].apply_channel_data(data.as_ref()),
                    Err(e) => self.log.debug(format!("Не удалось обновить {}: {e}", channels[i].slug)),
                }
            }
        }
    }

    async fn poll_channels(&mut self) -> Result<()> {
        if self.channels.is_empty() {
            return Ok(());
        }
        let mut channels = std::mem::take(&mut self.channels);
        let idx: Vec<usize> = (0..channels.len()).collect();
        let before: Vec<bool> = channels.iter().map(|c| c.online()).collect();
        self.check_channels(&mut channels, &idx).await;
        self.channels = channels;
        if let Some(w) = self.watching.and_then(|w| self.channel_index(w)) {
            if !self.can_watch(&self.channels[w]) {
                if !self.channels[w].online() {
                    self.log.info(format!("{} завершил трансляцию", self.channels[w].name()));
                }
                self.next_state = Some(State::ChannelSwitch);
                return Ok(());
            }
        }
        let went_online = before.iter().zip(&self.channels).any(|(b, c)| !b && c.online());
        if (went_online || self.watching.is_none())
            && self.channels.iter().any(|c| self.should_switch(c))
        {
            self.next_state = Some(State::ChannelSwitch);
        }
        Ok(())
    }

    async fn switch_channel(&mut self) -> Result<()> {
        // candidates: manual selection first, then by priority
        let mut candidates: Vec<i64> = Vec::new();
        if let Some(sel) = self.selected.and_then(|s| self.channel_index(s)) {
            if self.can_watch(&self.channels[sel]) {
                candidates.push(self.channels[sel].id);
            }
        }
        let mut order: Vec<usize> = (0..self.channels.len()).collect();
        order.sort_by_key(|&i| self.priority_of(&self.channels[i]));
        for i in order {
            if self.should_switch(&self.channels[i]) && !candidates.contains(&self.channels[i].id) {
                candidates.push(self.channels[i].id);
            }
        }
        for id in candidates.into_iter().take(5) {
            if Some(id) == self.watching {
                self.refresh_watch_status();
                return Ok(());
            }
            // directory listings carry a UUID; the watch event needs the numeric livestream id
            let Some(i) = self.channel_index(id) else { continue };
            let mut one = vec![self.channels[i].clone()];
            self.check_channels(&mut one, &[0]).await;
            let Some(i) = self.channel_index(id) else { continue };
            self.channels[i] = one.pop().unwrap();
            if self.can_watch(&self.channels[i]) && self.channels[i].livestream_id().is_some() {
                self.watch(id);
                return Ok(());
            }
        }
        let current_ok = self
            .watching
            .and_then(|w| self.channel_index(w))
            .map(|i| self.can_watch(&self.channels[i]))
            .unwrap_or(false);
        if current_ok {
            self.refresh_watch_status();
        } else {
            self.log.info("Нет подходящих каналов в эфире");
            self.next_state = Some(State::Idle);
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // helpers
    // ------------------------------------------------------------------

    fn channel_index(&self, id: i64) -> Option<usize> {
        self.channels.iter().position(|c| c.id == id)
    }

    fn priority_of(&self, ch: &Channel) -> usize {
        let cref = ch.as_ref();
        self.inventory
            .iter()
            .filter(|c| c.can_earn(Some(&cref)))
            .filter_map(|c| self.wanted.iter().position(|w| *w == c.game))
            .min()
            .unwrap_or(usize::MAX)
    }

    fn can_watch(&self, ch: &Channel) -> bool {
        if !ch.online() {
            return false;
        }
        let cref = ch.as_ref();
        self.inventory
            .iter()
            .any(|c| self.wanted.contains(&c.game) && c.can_earn(Some(&cref)))
    }

    fn should_switch(&self, ch: &Channel) -> bool {
        if !self.can_watch(ch) {
            return false;
        }
        let Some(cur) = self.watching.and_then(|w| self.channel_index(w)).map(|i| &self.channels[i]) else {
            return true;
        };
        if !self.can_watch(cur) {
            return true;
        }
        let (a, b) = (self.priority_of(ch), self.priority_of(cur));
        a < b || (a == b && ch.acl_based && !cur.acl_based)
    }

    fn active_campaign(&self) -> Option<usize> {
        let ch = self.watching.and_then(|w| self.channel_index(w)).map(|i| &self.channels[i])?;
        let cref = ch.as_ref();
        (0..self.inventory.len())
            .filter(|&i| {
                self.wanted.contains(&self.inventory[i].game) && self.inventory[i].can_earn(Some(&cref))
            })
            .min_by_key(|&i| self.inventory[i].remaining_minutes())
    }

    fn watch(&mut self, id: i64) {
        let Some(i) = self.channel_index(id) else { return };
        let Some(livestream_id) = self.channels[i].livestream_id() else { return };
        let name = self.channels[i].name().to_string();
        let changed = self.watching != Some(id);
        self.watching = Some(id);
        self.progress_at_ms = now_ms();
        self.watch_tx.send_replace(Some(WatchTarget { channel_id: id, livestream_id }));
        if changed {
            self.log.info(format!("Смотрим канал {name}"));
        }
        self.status = format!("Смотрим {name}");
    }

    fn refresh_watch_status(&mut self) {
        if let Some(i) = self.watching.and_then(|w| self.channel_index(w)) {
            self.status = format!("Смотрим {}", self.channels[i].name());
        }
    }

    fn stop_watching(&mut self) {
        self.watching = None;
        self.progress_at_ms = 0;
        self.watch_tx.send_replace(None);
    }

    // ------------------------------------------------------------------
    // UI snapshot
    // ------------------------------------------------------------------

    fn publish(&self) {
        let watching_ch = self.watching.and_then(|w| self.channel_index(w)).map(|i| &self.channels[i]);
        let mut active_key = None;
        let active = self.active_campaign().and_then(|ci| {
            let c = &self.inventory[ci];
            let di = c.first_drop()?;
            active_key = Some((ci, di));
            let d = &c.drops[di];
            Some(ActiveDropView {
                campaign: c.name.clone(),
                game: c.game.name.clone(),
                name: d.name.clone(),
                rewards: d.name.clone(),
                image_url: d.image_url.clone(),
                current_minutes: d.current_minutes(),
                required_minutes: d.required_minutes,
                campaign_remaining_minutes: c.remaining_minutes(),
                channel: watching_ch.map(|c| c.name().to_string()).unwrap_or_default(),
                progress_at_ms: self.progress_at_ms,
            })
        });

        let channels = self
            .channels
            .iter()
            .map(|c| ChannelView {
                id: c.id.to_string(),
                name: c.name().to_string(),
                game: c.game().map(|g| g.name.clone()).unwrap_or_default(),
                viewers: c.viewers(),
                status: if c.online() { ChannelStatus::Online } else { ChannelStatus::Offline },
                drops_enabled: c.online() && self.can_watch(c),
                acl: c.acl_based,
                watching: self.watching == Some(c.id),
                url: c.url(),
            })
            .collect();

        let campaigns = self
            .inventory
            .iter()
            .enumerate()
            .map(|(ci, c)| CampaignView {
                id: c.id.clone(),
                name: c.name.clone(),
                game: c.game.name.clone(),
                image_url: c.image_url.clone(),
                status: if c.active() {
                    CampaignStatus::Active
                } else if c.upcoming() {
                    CampaignStatus::Upcoming
                } else {
                    CampaignStatus::Expired
                },
                linked: !self.unlinked.contains_key(&c.id),
                eligible: true,
                link_url: self.unlinked.get(&c.id).cloned().unwrap_or_else(|| c.link_url.clone()),
                starts_at: c.starts_at.timestamp(),
                ends_at: c.ends_at.timestamp(),
                claimed_drops: c.claimed_drops(),
                total_drops: c.drops.len(),
                progress: c.progress(),
                acl_channels: c.allowed_channels.len(),
                finished: c.finished(),
                drops: c
                    .drops
                    .iter()
                    .enumerate()
                    .map(|(di, d)| DropView {
                        name: d.name.clone(),
                        rewards: d.name.clone(),
                        image_url: d.image_url.clone(),
                        current_minutes: d.current_minutes(),
                        required_minutes: d.required_minutes,
                        claimed: d.claimed,
                        can_earn: c.drop_can_earn(d, None),
                        active: active_key == Some((ci, di)),
                    })
                    .collect(),
            })
            .collect();

        let mut games: Vec<String> = self
            .inventory
            .iter()
            .filter(|c| !c.expired())
            .map(|c| c.game.name.clone())
            .collect();
        games.sort_by_key(|g| g.to_lowercase());
        games.dedup();

        let warnings: Vec<miner_common::Warning> = self
            .inventory
            .iter()
            .filter_map(|c| {
                self.unlinked.get(&c.id).map(|u| miner_common::Warning {
                    text: format!("Кампания «{}»: вы не привязали учётную запись Kick — награды не выдаются, кампания пропущена", c.name),
                    url: u.clone(),
                })
            })
            .collect();

        let connection = match watching_ch {
            Some(c) => format!("{} · просмотр {}", self.ws_status, c.name()),
            None => self.ws_status.clone(),
        };

        self.sink.snapshot(Snapshot {
            status: self.status.clone(),
            login: self.login.clone(),
            connection,
            active,
            channels,
            campaigns,
            games,
            warnings,
        });
    }
}

fn far_future() -> Instant {
    Instant::now() + Duration::from_secs(86400 * 365)
}

