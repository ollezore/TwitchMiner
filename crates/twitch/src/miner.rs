//! The Twitch miner state machine (port of twitch.py `Twitch._run`).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use miner_common::images::ImageLoader;
use miner_common::util::{Log, notify, now, now_ms, parse_time};
use miner_common::{
    ActiveDropView, BackendContext, CampaignStatus, CampaignView, ChannelStatus, ChannelView,
    DropView, LoginState, LoginView, PriorityMode, Settings, Sink, Snapshot, UiCommand,
};
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::client::{ANDROID_CLIENT_ID, TV_CLIENT_ID, Api, AuthError, is_auth_error};
use crate::gql::{self, JsonExt};
use crate::inventory::{Campaign, Channel, Game, stream_from_user};

const WATCH_INTERVAL: Duration = Duration::from_secs(20);
const POLL_INTERVAL: Duration = Duration::from_secs(120);
const MAX_CHANNELS: usize = 100;

#[derive(Debug)]
pub enum Event {
    Watched { channel_id: i64, outcome: WatchOutcome },
    PubSub { topic: String, message: Value },
    PubSubStatus(String),
    AuthFailed,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WatchOutcome {
    Ok,
    Failed,
    Offline,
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
    login: String,
}

enum Wake {
    Cmd(Option<UiCommand>),
    Ev(Event),
    Poll,
    Maintenance,
}

pub struct Miner {
    api: Arc<Api>,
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

    login: LoginView,
    status: String,
    pubsub_status: String,
    progress_at_ms: i64,
    watch_failures: u32,
    maintenance_at: Instant,
    pubsub: Option<JoinHandle<()>>,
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
                m.api.clear_session();
                m.login.message = "Сессия истекла — войдите снова.".into();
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

async fn watch_task(
    api: Arc<Api>,
    mut rx: watch::Receiver<Option<WatchTarget>>,
    events: UnboundedSender<Event>,
) {
    let mut cache: Option<(i64, String, std::time::Instant)> = None;
    loop {
        let target = rx.borrow_and_update().clone();
        let Some(t) = target else {
            if rx.changed().await.is_err() {
                return;
            }
            continue;
        };
        let started = Instant::now();
        let outcome = watch_once(&api, &t, &mut cache).await;
        let _ = events.send(Event::Watched { channel_id: t.channel_id, outcome });
        let wait = WATCH_INTERVAL.saturating_sub(started.elapsed());
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            r = rx.changed() => if r.is_err() { return; },
        }
    }
}

async fn watch_once(
    api: &Api,
    t: &WatchTarget,
    cache: &mut Option<(i64, String, std::time::Instant)>,
) -> WatchOutcome {
    let url = match cache {
        Some((id, url, at)) if *id == t.channel_id && at.elapsed() < Duration::from_secs(900) => url.clone(),
        _ => match api.stream_playlist_url(&t.login).await {
            Ok(Some(u)) => {
                *cache = Some((t.channel_id, u.clone(), std::time::Instant::now()));
                u
            }
            Ok(None) => return WatchOutcome::Offline,
            Err(_) => return WatchOutcome::Failed,
        },
    };
    match api.watch_playlist(&url).await {
        Ok(true) => WatchOutcome::Ok,
        _ => {
            *cache = None;
            WatchOutcome::Failed
        }
    }
}

impl Miner {
    fn new(ctx: BackendContext) -> Self {
        let log = Log::new(ctx.sink.clone());
        let api = Arc::new(Api::new(&ctx.settings, log.clone()));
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
            login: LoginView::default(),
            status: "Запуск…".into(),
            pubsub_status: "PubSub: не подключено".into(),
            progress_at_ms: 0,
            watch_failures: 0,
            maintenance_at: far_future(),
            pubsub: None,
        }
    }

    fn reset(&mut self) {
        if let Some(h) = self.pubsub.take() {
            h.abort();
        }
        self.stop_watching();
        self.inventory.clear();
        self.wanted.clear();
        self.channels.clear();
        self.next_state = None;
        self.maintenance_at = far_future();
        self.pubsub_status = "PubSub: не подключено".into();
        // drain stale events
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
        self.api.ensure_device_id().await;
        loop {
            let token = self.api.token();
            if !token.is_empty() {
                self.login.state = LoginState::LoggingIn;
                self.set_status("Проверка входа…");
                match self.api.validate(&token).await {
                    Ok(Some(v)) if v.client_id == TV_CLIENT_ID => {
                        self.api.clear_session();
                        self.login.message = "Токен Android TV не получает дропы (Twitch скрывает кампании для этого клиента). Войдите через браузер.".into();
                        self.log.warn("Сохранённый токен Android TV не видит кампании — нужен повторный вход");
                    }
                    Ok(Some(v)) => {
                        self.api.set_session(token, &v);
                        self.log.info(format!("Вход выполнен: {} (id {})", v.login, v.user_id));
                        self.login = LoginView {
                            state: LoginState::LoggedIn,
                            user: v.login,
                            ..Default::default()
                        };
                        self.publish();
                        return;
                    }
                    Ok(None) => {
                        self.api.clear_session();
                        self.login.message = "Токен недействителен, войдите заново.".into();
                    }
                    Err(e) => {
                        self.login.message = format!("Не удалось проверить вход: {e}");
                        self.login.state = LoginState::LoggedOut;
                        self.set_status("Нет соединения с Twitch, повтор через 15 с");
                        tokio::time::sleep(Duration::from_secs(15)).await;
                        continue;
                    }
                }
            }
            if self.login.state != LoginState::WaitingCode {
                self.login.state = LoginState::LoggedOut;
            }
            self.set_status("Требуется вход");
            match self.commands.recv().await {
                None => std::future::pending::<()>().await,
                Some(UiCommand::StartLogin) => {
                    let url = browser_login_url();
                    self.login.message.clear();
                    match embedded_login(&url).await {
                        Some(token) => {
                            self.login.state = LoginState::LoggingIn;
                            self.api.auth.write().unwrap().access_token = token;
                        }
                        None => {
                            // window closed or unavailable: fall back to the manual flow
                            let _ = open::that_detached(&url);
                            self.login = LoginView {
                                state: LoginState::WaitingCode,
                                url,
                                ..Default::default()
                            };
                        }
                    }
                }
                Some(UiCommand::SubmitToken(t)) => match extract_token(&t) {
                    Some(token) => {
                        self.login.state = LoginState::LoggingIn;
                        self.api.auth.write().unwrap().access_token = token;
                    }
                    None => self.login.message = "Не найден access_token — скопируйте адрес целиком после входа.".into(),
                },
                Some(UiCommand::Logout) => self.login = LoginView::default(),
                Some(UiCommand::SettingsChanged(s)) => self.apply_settings(s),
                Some(_) => {}
            }
        }
    }

    // ------------------------------------------------------------------
    // main loop
    // ------------------------------------------------------------------

    fn start_pubsub(&mut self) {
        if let Some(h) = self.pubsub.take() {
            h.abort();
        }
        self.pubsub = Some(tokio::spawn(crate::pubsub::run(
            self.api.token(),
            self.api.user_id(),
            self.ev_tx.clone(),
        )));
    }

    async fn main_loop(&mut self) -> Result<()> {
        self.start_pubsub();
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
                    self.api.clear_session();
                    self.login = LoginView::default();
                    self.publish();
                    return Ok(());
                }
                Wake::Cmd(Some(cmd)) => self.handle_command(cmd),
                Wake::Ev(ev) => self.handle_event(ev).await?,
                Wake::Poll => self.poll_channels().await?,
                Wake::Maintenance => {
                    self.log.debug("Плановое обновление инвентаря");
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
            UiCommand::Reload => self.next_state = Some(State::InventoryFetch),
            UiCommand::SettingsChanged(s) => {
                let relevant = s.priority != self.settings.priority
                    || s.exclude != self.settings.exclude
                    || s.priority_mode != self.settings.priority_mode
                    || s.enable_badges_emotes != self.settings.enable_badges_emotes;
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
        for c in &mut self.inventory {
            c.badges_enabled = self.settings.enable_badges_emotes;
        }
    }

    async fn handle_event(&mut self, ev: Event) -> Result<()> {
        match ev {
            Event::PubSubStatus(s) => self.pubsub_status = s,
            Event::AuthFailed => return Err(AuthError("PubSub ERR_BADAUTH".into()).into()),
            Event::PubSub { topic, message } => {
                if topic.starts_with("user-drop-events") {
                    self.process_drops(message).await?;
                } else if topic.starts_with("onsite-notifications") {
                    self.process_notifications(message).await?;
                }
            }
            Event::Watched { channel_id, outcome } => {
                if self.watching != Some(channel_id) {
                    return Ok(());
                }
                match outcome {
                    WatchOutcome::Offline => {
                        if let Some(i) = self.channel_index(channel_id) {
                            let before = self.channels[i].stream.take();
                            self.on_channel_update(i, before.is_some());
                        }
                    }
                    WatchOutcome::Failed => {
                        self.watch_failures += 1;
                        self.log.debug(format!("Не удалось отправить просмотр (попытка {})", self.watch_failures));
                        if self.watch_failures >= 3 {
                            self.watch_failures = 0;
                            self.update_stream(channel_id).await?;
                        }
                    }
                    WatchOutcome::Ok => {
                        self.watch_failures = 0;
                        self.check_progress_stale(channel_id).await?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Twitch sometimes stops sending progress; query it via GQL or pretend-mine.
    async fn check_progress_stale(&mut self, channel_id: i64) -> Result<()> {
        if now_ms() - self.progress_at_ms < 60_000 {
            return Ok(());
        }
        let Some(ch_idx) = self.channel_index(channel_id) else { return Ok(()) };
        let mut handled = false;
        if let Ok(resp) = self.api.gql(&gql::current_drop(channel_id)).await {
            let session = resp.path(&["data", "currentUser", "dropCurrentSession"]);
            if let Some(drop_id) = session["dropID"].as_str() {
                let minutes = session["currentMinutesWatched"].as_i64().unwrap_or(0);
                let cref = self.channels[ch_idx].as_ref();
                if let Some((ci, di)) = find_drop(&self.inventory, drop_id) {
                    if self.inventory[ci].drop_can_earn(&self.inventory[ci].drops[di], Some(&cref), false) {
                        self.inventory[ci].update_minutes(di, minutes);
                        handled = true;
                    }
                }
            }
        }
        if !handled {
            if let Some(ci) = self.active_campaign() {
                let cref = self.channels[ch_idx].as_ref();
                if self.inventory[ci].bump_minutes(&cref) {
                    self.log.warn(format!(
                        "Кампания «{}» достигла лимита минут без подтверждения, переключаемся",
                        self.inventory[ci].name
                    ));
                    self.next_state = Some(State::ChannelSwitch);
                }
            }
        }
        self.progress_at_ms = now_ms();
        Ok(())
    }

    async fn process_drops(&mut self, msg: Value) -> Result<()> {
        let kind = msg["type"].as_str().unwrap_or_default();
        if kind != "drop-progress" && kind != "drop-claim" {
            return Ok(());
        }
        let drop_id = msg["data"]["drop_id"].as_str().unwrap_or_default().to_string();
        let found = find_drop(&self.inventory, &drop_id);
        if kind == "drop-claim" {
            let Some((ci, di)) = found else {
                self.log.warn(format!("Получен claim для неизвестного дропа {drop_id}"));
                return Ok(());
            };
            self.inventory[ci].drops[di].claim_id = msg["data"]["drop_instance_id"].as_str().map(String::from);
            self.claim(ci, di).await?;
            self.publish();
            // the next drop can be started a few seconds after claiming
            tokio::time::sleep(Duration::from_secs(4)).await;
            if let Some(wid) = self.watching {
                for _ in 0..8 {
                    let resp = self.api.gql(&gql::current_drop(wid)).await?;
                    let session = resp.path(&["data", "currentUser", "dropCurrentSession"]);
                    if session["dropID"].as_str() != Some(drop_id.as_str()) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
            let can_continue = match self.watching.and_then(|w| self.channel_index(w)) {
                Some(i) => self.inventory[ci].can_earn(Some(&self.channels[i].as_ref()), false),
                None => false,
            };
            if can_continue {
                self.restart_watching();
            } else {
                self.next_state = Some(State::InventoryFetch);
            }
            return Ok(());
        }
        // drop-progress
        let minutes = msg["data"]["current_progress_min"].as_i64().unwrap_or(0);
        if let Some((ci, di)) = found {
            let cref = self.watching.and_then(|w| self.channel_index(w)).map(|i| self.channels[i].as_ref());
            if self.inventory[ci].drop_can_earn(&self.inventory[ci].drops[di], cref.as_ref(), false) {
                self.inventory[ci].update_minutes(di, minutes);
                self.progress_at_ms = now_ms();
                self.log.debug(format!(
                    "Прогресс: {} ({minutes}/{})",
                    self.inventory[ci].drops[di].rewards_text(),
                    self.inventory[ci].drops[di].required_minutes
                ));
            }
        }
        Ok(())
    }

    async fn process_notifications(&mut self, msg: Value) -> Result<()> {
        if msg["type"].as_str() != Some("create-notification") {
            return Ok(());
        }
        let n = &msg["data"]["notification"];
        let kind = n["type"].as_str().unwrap_or_default();
        if kind == "user_drop_reward_reminder_notification"
            || kind == "quests_viewer_reward_campaign_earned_emote"
        {
            self.next_state = Some(State::InventoryFetch);
            if let Some(id) = n["id"].as_str() {
                let _ = self.api.gql(&gql::notification_delete(id)).await;
            }
        }
        Ok(())
    }

    async fn claim(&mut self, ci: usize, di: usize) -> Result<bool> {
        let c = &self.inventory[ci];
        let d = &c.drops[di];
        if d.is_claimed {
            return Ok(true);
        }
        if !c.drop_can_claim(d) {
            return Ok(false);
        }
        let claim_id = d.claim_id.clone().unwrap_or_default();
        let resp = self.api.gql(&gql::claim_drop(&claim_id)).await?;
        let status = resp["data"]["claimDropRewards"]["status"].as_str().unwrap_or_default();
        let ok = status == "ELIGIBLE_FOR_ALL" || status == "DROP_INSTANCE_ALREADY_CLAIMED";
        let c = &mut self.inventory[ci];
        if ok {
            let d = &mut c.drops[di];
            d.is_claimed = true;
            d.real_minutes = d.required_minutes;
            d.extra_minutes = 0;
            let text = format!(
                "{}: {} ({}/{})",
                c.game.name,
                c.drops[di].rewards_text(),
                c.claimed_drops(),
                c.drops.len()
            );
            self.log.info(format!("Получен дроп — {text}"));
            let (d, c) = (&c.drops[di], &*c);
            miner_common::history::log_received(&self.settings.file, &c.game.name, &c.name, &d.rewards_text(), &d.image_url());
            if self.settings.notifications {
                notify("Дроп получен", &text);
            }
        } else {
            self.log.error(format!("Не удалось получить дроп {} (статус: {status})", c.drops[di].id));
        }
        Ok(ok)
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
                self.set_status("Загрузка инвентаря…");
                self.fetch_inventory().await?;
                self.next_state = Some(State::GamesUpdate);
            }
            State::GamesUpdate => {
                for ci in 0..self.inventory.len() {
                    if self.inventory[ci].upcoming() {
                        continue;
                    }
                    for di in 0..self.inventory[ci].drops.len() {
                        if self.inventory[ci].drop_can_claim(&self.inventory[ci].drops[di]) {
                            self.claim(ci, di).await?;
                        }
                    }
                }
                self.compute_wanted();
                self.full_cleanup = true;
                self.restart_watching();
                self.next_state = Some(State::ChannelsCleanup);
            }
            State::ChannelsCleanup => {
                self.set_status("Очистка каналов…");
                if self.wanted.is_empty() || self.full_cleanup {
                    self.channels.clear();
                } else {
                    let wanted = &self.wanted;
                    self.channels.retain(|c| {
                        c.acl_based || (c.online() && c.game().map(|g| wanted.contains(g)).unwrap_or(false))
                    });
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
                let mut new_watching = None;
                if let Some(sel) = self.selected.and_then(|s| self.channel_index(s)) {
                    if self.can_watch(&self.channels[sel]) {
                        new_watching = Some(self.channels[sel].id);
                    }
                }
                if new_watching.is_none() {
                    let mut order: Vec<usize> = (0..self.channels.len()).collect();
                    order.sort_by_key(|&i| self.priority_of(&self.channels[i]));
                    new_watching = order
                        .into_iter()
                        .find(|&i| self.should_switch(&self.channels[i]))
                        .map(|i| self.channels[i].id);
                }
                let current_ok = self
                    .watching
                    .and_then(|w| self.channel_index(w))
                    .map(|i| self.can_watch(&self.channels[i]))
                    .unwrap_or(false);
                match new_watching {
                    Some(id) if Some(id) != self.watching => self.watch(id),
                    Some(_) => self.refresh_watch_status(),
                    None if current_ok => self.refresh_watch_status(),
                    None => {
                        self.log.info("Нет подходящих каналов в эфире");
                        self.next_state = Some(State::Idle);
                    }
                }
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
        let resp = self.api.gql(&gql::inventory()).await?;
        let inv = resp.path(&["data", "currentUser", "inventory"]);
        if !inv.is_object() {
            if resp.path(&["data", "currentUser"]).is_null() {
                return Err(AuthError("currentUser = null".into()).into());
            }
            bail!("не удалось получить инвентарь");
        }
        let claimed_benefits: HashMap<String, DateTime<Utc>> = inv["gameEventDrops"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|b| Some((b.str_or("id"), parse_time(b["lastAwardedAt"].as_str()?)?)))
                    .collect()
            })
            .unwrap_or_default();
        let mut order: Vec<String> = Vec::new();
        let mut data: HashMap<String, Value> = HashMap::new();
        for c in inv["dropCampaignsInProgress"].as_array().into_iter().flatten() {
            let id = c.str_or("id");
            order.push(id.clone());
            data.insert(id, c.clone());
        }

        let resp = self.api.gql(&gql::campaigns()).await?;
        let available: Vec<Value> = resp
            .path(&["data", "currentUser", "dropCampaigns"])
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|c| matches!(c["status"].as_str(), Some("ACTIVE") | Some("UPCOMING")))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        self.set_status(format!("Загрузка кампаний ({})…", available.len()));
        let user_id = self.api.user_id();
        let ops: Vec<Value> = available
            .iter()
            .map(|c| gql::campaign_details(user_id, &c.str_or("id")))
            .collect();
        let details = self.api.gql_batch(ops).await?;
        let mut detail_map: HashMap<String, Value> = HashMap::new();
        for d in details {
            let camp = d.path(&["data", "user", "dropCampaign"]);
            if camp.is_object() {
                detail_map.insert(camp.str_or("id"), camp.clone());
            }
        }
        for a in &available {
            let id = a.str_or("id");
            let merged = match detail_map.get(&id) {
                Some(d) => gql::merge(a, d),
                None => a.clone(),
            };
            match data.get_mut(&id) {
                Some(existing) => *existing = gql::merge(existing, &merged),
                None => {
                    order.push(id.clone());
                    data.insert(id, merged);
                }
            }
        }

        let badges = self.settings.enable_badges_emotes;
        let mut campaigns: Vec<Campaign> = order
            .iter()
            .filter_map(|id| data.get(id))
            .filter(|v| v["game"].is_object())
            .filter_map(|v| Campaign::from_json(v, &claimed_benefits, badges))
            .collect();
        campaigns.sort_by_key(|c| {
            let t = if c.upcoming() { c.starts_at } else { c.ends_at };
            (!c.eligible(), t, !c.active())
        });

        // maintenance: reload at the next campaign/drop boundary, or in an hour at the latest
        let n = now();
        let next_hour = n + chrono::Duration::hours(1);
        let next_trigger = campaigns
            .iter()
            .filter(|c| c.can_earn_within(next_hour))
            .flat_map(|c| c.time_triggers())
            .filter(|t| *t > n)
            .min()
            .unwrap_or(next_hour)
            .min(next_hour);
        let secs = (next_trigger - n).num_seconds().max(1) as u64 + 1;
        self.maintenance_at = Instant::now() + Duration::from_secs(secs);

        for c in &campaigns {
            self.images.request(&c.image_url);
            for d in &c.drops {
                self.images.request(&d.image_url());
            }
        }
        self.log.info(format!("Инвентарь загружен: {} кампаний", campaigns.len()));
        self.inventory = campaigns;
        Ok(())
    }

    async fn fetch_channels(&mut self) -> Result<()> {
        let mut channels = std::mem::take(&mut self.channels);
        let next_hour = now() + chrono::Duration::hours(1);
        let mut acl: Vec<Channel> = Vec::new();
        let mut no_acl: Vec<Game> = Vec::new();
        for c in &self.inventory {
            if !self.wanted.contains(&c.game) || !c.can_earn_within(next_hour) {
                continue;
            }
            if c.allowed_channels.is_empty() {
                if !no_acl.contains(&c.game) {
                    no_acl.push(c.game.clone());
                }
            } else {
                for a in &c.allowed_channels {
                    if !acl.iter().any(|x| x.id == a.id) && !channels.iter().any(|x| x.id == a.id) {
                        acl.push(Channel::from_acl(a));
                    }
                }
            }
        }
        // ACL lists can be huge; only the first few hundred are worth checking
        acl.truncate(400);
        bulk_check_online(&self.api, &self.settings, &self.inventory, &mut acl).await?;
        channels.extend(acl);
        for game in &no_acl {
            let resp = self.api.gql(&gql::game_directory(&game.slug, 30, true)).await?;
            for edge in resp.path(&["data", "game", "streams", "edges"]).as_array().into_iter().flatten() {
                let node = &edge["node"];
                if node["broadcaster"].is_null() {
                    continue;
                }
                if let Some(ch) = Channel::from_directory(node, true) {
                    if !channels.iter().any(|x| x.id == ch.id) {
                        channels.push(ch);
                    }
                }
            }
        }
        channels.sort_by_key(|c| {
            (
                self.priority_of(c),
                !c.acl_based,
                std::cmp::Reverse(c.viewers().unwrap_or(-1)),
            )
        });
        channels.truncate(MAX_CHANNELS);
        self.channels = channels;

        if let Some(w) = self.watching {
            match self.channel_index(w) {
                Some(i) if self.can_watch(&self.channels[i]) => {}
                _ => self.stop_watching(),
            }
        }
        Ok(())
    }

    async fn poll_channels(&mut self) -> Result<()> {
        if self.channels.is_empty() {
            return Ok(());
        }
        let before: Vec<bool> = self.channels.iter().map(|c| c.online()).collect();
        let mut channels = std::mem::take(&mut self.channels);
        let res = bulk_check_online(&self.api, &self.settings, &self.inventory, &mut channels).await;
        self.channels = channels;
        res?;
        for (i, was_online) in before.into_iter().enumerate() {
            if was_online != self.channels[i].online() || self.watching == Some(self.channels[i].id) {
                self.on_channel_update(i, was_online);
            }
        }
        if self.next_state.is_none() && self.channels.iter().any(|c| self.should_switch(c)) {
            self.next_state = Some(State::ChannelSwitch);
        }
        Ok(())
    }

    async fn update_stream(&mut self, channel_id: i64) -> Result<()> {
        let Some(i) = self.channel_index(channel_id) else { return Ok(()) };
        let was_online = self.channels[i].online();
        let mut one = vec![self.channels[i].clone()];
        bulk_check_online(&self.api, &self.settings, &self.inventory, &mut one).await?;
        if let Some(i) = self.channel_index(channel_id) {
            self.channels[i] = one.pop().unwrap();
            self.on_channel_update(i, was_online);
        }
        Ok(())
    }

    fn on_channel_update(&mut self, i: usize, was_online: bool) {
        let ch = &self.channels[i];
        let id = ch.id;
        let name = ch.name().to_string();
        let online = ch.online();
        let manual_lock = self
            .selected
            .and_then(|s| self.channel_index(s))
            .map(|s| self.can_watch(&self.channels[s]))
            .unwrap_or(false);
        if !was_online {
            if online && !manual_lock && self.should_switch(&self.channels[i]) {
                self.log.info(format!("{name} в эфире, переключаемся"));
                self.watch(id);
            }
        } else if self.watching == Some(id) {
            if !self.can_watch(&self.channels[i]) {
                if !online {
                    self.log.info(format!("{name} завершил трансляцию"));
                }
                self.next_state = Some(State::ChannelSwitch);
            }
        } else if online && !manual_lock && self.should_switch(&self.channels[i]) {
            self.watch(id);
        }
    }

    // ------------------------------------------------------------------
    // watching helpers
    // ------------------------------------------------------------------

    fn channel_index(&self, id: i64) -> Option<usize> {
        self.channels.iter().position(|c| c.id == id)
    }

    fn priority_of(&self, ch: &Channel) -> usize {
        ch.game()
            .and_then(|g| self.wanted.iter().position(|w| w == g))
            .unwrap_or(usize::MAX)
    }

    fn can_watch(&self, ch: &Channel) -> bool {
        if !ch.online() {
            return false;
        }
        let cref = ch.as_ref();
        self.inventory.iter().any(|c| {
            c.can_earn(Some(&cref), false)
                && ((ch.drops_enabled() && ch.game().map(|g| self.wanted.contains(g)).unwrap_or(false))
                    || c.game.is_special())
        })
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
        if self.wanted.is_empty() {
            return None;
        }
        let ch = self.watching.and_then(|w| self.channel_index(w)).map(|i| &self.channels[i])?;
        let cref = ch.as_ref();
        (0..self.inventory.len())
            .filter(|&i| self.inventory[i].can_earn(Some(&cref), false))
            .min_by_key(|&i| self.inventory[i].remaining_minutes())
    }

    fn watch(&mut self, id: i64) {
        let Some(i) = self.channel_index(id) else { return };
        let login = self.channels[i].login.clone();
        let name = self.channels[i].name().to_string();
        let changed = self.watching != Some(id);
        self.watching = Some(id);
        self.watch_failures = 0;
        self.progress_at_ms = now_ms();
        self.watch_tx.send_replace(Some(WatchTarget { channel_id: id, login }));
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

    fn restart_watching(&mut self) {
        let cur = self.watch_tx.borrow().clone();
        if cur.is_some() {
            self.progress_at_ms = now_ms();
            self.watch_tx.send_replace(cur);
        }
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
                rewards: d.rewards_text(),
                image_url: d.image_url(),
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
                drops_enabled: c.drops_enabled(),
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
                linked: c.linked,
                eligible: c.eligible(),
                link_url: c.link_url.clone(),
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
                        rewards: d.rewards_text(),
                        image_url: d.image_url(),
                        current_minutes: d.current_minutes().min(d.required_minutes),
                        required_minutes: d.required_minutes,
                        claimed: d.is_claimed,
                        can_earn: c.drop_can_earn(d, None, false),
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

        let connection = match watching_ch {
            Some(c) => format!("{} · просмотр {}", self.pubsub_status, c.name()),
            None => self.pubsub_status.clone(),
        };

        self.sink.snapshot(Snapshot {
            status: self.status.clone(),
            login: self.login.clone(),
            connection,
            active,
            channels,
            campaigns,
            games,
            warnings: Vec::new(),
        });
    }
}

fn find_drop(inventory: &[Campaign], drop_id: &str) -> Option<(usize, usize)> {
    inventory
        .iter()
        .enumerate()
        .find_map(|(ci, c)| c.drop_index(drop_id).map(|di| (ci, di)))
}

/// Refreshes stream info for `channels` with batched GQL requests.
async fn bulk_check_online(
    api: &Api,
    settings: &Settings,
    inventory: &[Campaign],
    channels: &mut [Channel],
) -> Result<()> {
    if channels.is_empty() {
        return Ok(());
    }
    let ops: Vec<Value> = channels.iter().map(|c| gql::stream_info(&c.login)).collect();
    let results = api.gql_batch(ops).await?;
    let default_drops = !settings.available_drops_check;
    for (ch, r) in channels.iter_mut().zip(results.iter()) {
        let user = r.path(&["data", "user"]);
        if !user.is_object() {
            ch.stream = None;
            continue;
        }
        if let Some(name) = user["displayName"].as_str() {
            ch.display_name = Some(name.to_string());
        }
        let mut stream = stream_from_user(user, default_drops);
        // keep the "drops enabled" flag from the directory listing when it is still the same stream
        if let (Some(new), Some(old)) = (stream.as_mut(), ch.stream.as_ref()) {
            if new.broadcast_id == old.broadcast_id && old.drops_enabled {
                new.drops_enabled = true;
            }
        }
        ch.stream = stream;
    }
    if settings.available_drops_check {
        let idx: Vec<usize> = (0..channels.len())
            .filter(|&i| channels[i].stream.as_ref().map(|s| !s.drops_enabled).unwrap_or(false))
            .collect();
        if !idx.is_empty() {
            let ops: Vec<Value> = idx.iter().map(|&i| gql::available_drops(channels[i].id)).collect();
            let results = api.gql_batch(ops).await?;
            for (&i, r) in idx.iter().zip(results.iter()) {
                let ids: Vec<String> = r
                    .path(&["data", "channel", "viewerDropCampaigns"])
                    .as_array()
                    .map(|a| a.iter().map(|c| c.str_or("id")).collect())
                    .unwrap_or_default();
                let enabled = {
                    let cref = channels[i].as_ref();
                    ids.iter().any(|id| {
                        inventory
                            .iter()
                            .any(|c| c.id == *id && c.can_earn(Some(&cref), true))
                    })
                };
                if let Some(s) = channels[i].stream.as_mut() {
                    s.drops_enabled = enabled;
                }
            }
        }
    }
    Ok(())
}

fn far_future() -> Instant {
    Instant::now() + Duration::from_secs(86400 * 365)
}

/// Twitch login page for the Android app client; after login the browser lands on
/// `https://www.twitch.tv/#access_token=...` (same flow the original uses via zendriver).
fn browser_login_url() -> String {
    format!(
        "https://www.twitch.tv/login?client_id={id}&redirect_params=client_id%3D{id}%26redirect_uri%3Dhttps%253A%252F%252Fwww.twitch.tv%252F%26response_type%3Dtoken",
        id = ANDROID_CLIENT_ID
    )
}

/// Accepts a full redirect URL (`...#access_token=XXX&...`), `OAuth XXX` or a bare token.
fn extract_token(input: &str) -> Option<String> {
    let s = input.trim();
    let tok = if let Some(pos) = s.find("access_token=") {
        s[pos + "access_token=".len()..].split(['&', '#', ' ']).next().unwrap_or_default()
    } else {
        s.trim_start_matches("OAuth ").trim()
    };
    (tok.len() >= 20 && tok.chars().all(|c| c.is_ascii_alphanumeric())).then(|| tok.to_string())
}

/// Opens the app's own login window (child process) and waits for the token.
async fn embedded_login(url: &str) -> Option<String> {
    let url = url.to_string();
    tokio::task::spawn_blocking(move || {
        let exe = std::env::current_exe().ok()?;
        // Linux: separate binary (needs WebKitGTK); missing or failing → manual flow
        #[cfg(not(windows))]
        let exe = exe.with_file_name("drops-miner-login");
        let out = std::env::temp_dir().join(format!("drops-login-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&out);
        let status = std::process::Command::new(exe)
            .args(["--twitch-login", &url])
            .env("DROPS_LOGIN_OUT", &out)
            .status()
            .ok()?;
        let tok = std::fs::read_to_string(&out).ok();
        let _ = std::fs::remove_file(&out);
        if !status.success() {
            return None;
        }
        tok.map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
    })
    .await
    .ok()
    .flatten()
}
