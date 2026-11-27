//! Native Material 3 UI (Slint): one window with Twitch and Kick tabs.

slint::include_modules!();

mod system;

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::rc::Rc;

use chrono::{DateTime, Local, Utc};
use miner_common::history::History;
use miner_common::{
    BackendContext, CampaignStatus, CampaignView, ChannelStatus, LoginState, Platform,
    PriorityMode, Settings, Snapshot, ThemeMode, UiCommand, UiSink,
};
use slint::{Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};
use tokio::sync::mpsc::UnboundedSender;

const MAX_LOG_LINES: usize = 1000;

/// Per-tab (per-platform) UI state.
struct UiState {
    last: Snapshot,
    images: HashMap<String, slint::Image>,
    settings: Settings,
    history: History,
    selected: SharedString,
    channels: Rc<VecModel<ChannelItem>>,
    campaigns: Rc<VecModel<CampaignItem>>,
    received: Rc<VecModel<ReceivedItem>>,
    warnings: Rc<VecModel<WarningItem>>,
    games: Rc<VecModel<SharedString>>,
    log: Rc<VecModel<SharedString>>,
    priority: Rc<VecModel<SharedString>>,
    exclude: Rc<VecModel<SharedString>>,
    commands: Option<UnboundedSender<UiCommand>>,
}

impl UiState {
    fn new(settings: Settings, commands: Option<UnboundedSender<UiCommand>>) -> Self {
        Self {
            last: Snapshot::default(),
            images: HashMap::new(),
            history: History::load(&settings.file),
            settings,
            selected: SharedString::new(),
            channels: Rc::new(VecModel::default()),
            campaigns: Rc::new(VecModel::default()),
            received: Rc::new(VecModel::default()),
            warnings: Rc::new(VecModel::default()),
            games: Rc::new(VecModel::default()),
            log: Rc::new(VecModel::default()),
            priority: Rc::new(VecModel::default()),
            exclude: Rc::new(VecModel::default()),
            commands,
        }
    }
}

struct Multi {
    active: usize,
    tabs: Vec<UiState>,
}

thread_local! {
    static STATE: RefCell<Option<Multi>> = const { RefCell::new(None) };
}

/// Runs `f` on the state of the visible tab.
fn with_state<R>(f: impl FnOnce(&mut UiState) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(|m| f(&mut m.tabs[m.active])))
}

/// Runs `f` on a given tab; the bool says whether that tab is visible.
fn with_tab<R>(idx: usize, f: impl FnOnce(&mut UiState, bool) -> R) -> Option<R> {
    STATE.with(|s| {
        s.borrow_mut().as_mut().and_then(|m| {
            let active = m.active == idx;
            m.tabs.get_mut(idx).map(|t| f(t, active))
        })
    })
}

fn tab_index(p: Platform) -> usize {
    match p {
        Platform::Twitch => 0,
        Platform::Kick => 1,
    }
}

struct SlintSink {
    weak: slint::Weak<AppWindow>,
    idx: usize,
    tag: &'static str,
}

impl UiSink for SlintSink {
    fn snapshot(&self, snapshot: Snapshot) {
        let (weak, idx) = (self.weak.clone(), self.idx);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(app) = weak.upgrade() {
                set_badge(&app, idx, tab_badge(&snapshot));
                with_tab(idx, |st, active| {
                    st.last = snapshot;
                    if active {
                        apply_snapshot(&app, st);
                    }
                });
            }
        });
    }

    fn log(&self, line: String) {
        let (weak, idx) = (self.weak.clone(), self.idx);
        let _ = slint::invoke_from_event_loop(move || {
            if weak.upgrade().is_some() {
                with_tab(idx, |st, _| {
                    st.log.insert(0, line.into());
                    while st.log.row_count() > MAX_LOG_LINES {
                        st.log.remove(st.log.row_count() - 1);
                    }
                });
            }
        });
    }

    fn image(&self, url: String, rgba: Vec<u8>, width: u32, height: u32) {
        if rgba.len() != (width * height * 4) as usize {
            return;
        }
        let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, width, height);
        let (weak, idx) = (self.weak.clone(), self.idx);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(app) = weak.upgrade() {
                with_tab(idx, |st, active| {
                    st.images.insert(url, slint::Image::from_rgba8(buffer));
                    if active {
                        apply_snapshot(&app, st);
                    }
                });
            }
        });
    }

    fn tag(&self) -> &'static str {
        self.tag
    }
}

fn tab_badge(s: &Snapshot) -> String {
    match s.login.state {
        LoginState::LoggedIn if !s.status.is_empty() => s.status.clone(),
        LoginState::LoggedIn => s.login.user.clone(),
        LoginState::LoggingIn => "Проверка входа…".into(),
        _ => "Вход не выполнен".into(),
    }
}

fn set_badge(app: &AppWindow, idx: usize, badge: String) {
    if idx == 0 {
        app.set_twitch_badge(badge.into());
    } else {
        app.set_kick_badge(badge.into());
    }
    system::set_tooltip(&format!(
        "Drops Miner\nTwitch: {}\nKick: {}",
        app.get_twitch_badge(),
        app.get_kick_badge()
    ));
}

/// Makes `idx` the visible tab: binds its models and settings to the window.
fn switch_tab(app: &AppWindow, idx: usize) {
    STATE.with(|s| {
        if let Some(m) = s.borrow_mut().as_mut() {
            m.active = idx.min(m.tabs.len() - 1);
        }
    });
    app.set_platform_tab(idx as i32);
    app.global::<Theme>().set_platform(idx as i32);
    app.set_token_input(SharedString::new());
    with_state(|st| {
        app.set_channels(ModelRc::from(st.channels.clone()));
        app.set_campaigns(ModelRc::from(st.campaigns.clone()));
        app.set_received(ModelRc::from(st.received.clone()));
        app.set_warnings(ModelRc::from(st.warnings.clone()));
        app.set_games(ModelRc::from(st.games.clone()));
        app.set_log_lines(ModelRc::from(st.log.clone()));
        app.set_priority(ModelRc::from(st.priority.clone()));
        app.set_exclude(ModelRc::from(st.exclude.clone()));
        app.set_selected_channel(st.selected.clone());
        load_settings_into_ui(app, &st.settings);
        refresh_lists(st);
        apply_snapshot(app, st);
    });
}

fn spawn_backend<F, Fut>(name: &str, backend: F, ctx: BackendContext) -> std::io::Result<()>
where
    F: FnOnce(BackendContext) -> Fut + Send + 'static,
    Fut: Future<Output = ()>,
{
    std::thread::Builder::new().name(format!("miner-{name}")).spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio runtime");
        rt.block_on(backend(ctx));
    })?;
    Ok(())
}

/// Starts the window with Twitch and Kick tabs. Both backends run all the time,
/// each on its own Tokio runtime thread.
pub fn run<F1, Fut1, F2, Fut2>(twitch: F1, kick: F2) -> anyhow::Result<()>
where
    F1: FnOnce(BackendContext) -> Fut1 + Send + 'static,
    Fut1: Future<Output = ()>,
    F2: FnOnce(BackendContext) -> Fut2 + Send + 'static,
    Fut2: Future<Output = ()>,
{
    let app = AppWindow::new()?;
    app.set_app_title(format!("Drops Miner v{}", env!("CARGO_PKG_VERSION")).into());

    // a second launch just brings the running window to the front
    if !system::acquire_single_instance(app.as_weak()) {
        return Ok(());
    }
    let start_hidden = std::env::args().any(|a| a == "--tray");
    let tray_ok = system::create_tray(app.as_weak());
    app.set_tray_available(tray_ok);
    system::refresh_autostart();
    app.set_autostart(system::autostart_enabled());
    // closing the window quits the app (use the tray button to keep it running in the background)
    app.window().on_close_requested(|| {
        let _ = slint::quit_event_loop();
        slint::CloseRequestResponse::HideWindow
    });

    let mut tabs = Vec::new();
    let mut contexts = Vec::new();
    for (idx, (name, tag)) in [("twitch", "Twitch"), ("kick", "Kick")].into_iter().enumerate() {
        let settings = Settings::load_for(name);
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tabs.push(UiState::new(settings.clone(), Some(tx)));
        let sink: miner_common::Sink = std::sync::Arc::new(SlintSink { weak: app.as_weak(), idx, tag });
        contexts.push(BackendContext { sink, commands: rx, settings });
    }
    STATE.with(|s| *s.borrow_mut() = Some(Multi { active: 0, tabs }));

    app.set_twitch_badge("Запуск…".into());
    app.set_kick_badge("Запуск…".into());
    app.set_status("Запуск…".into());
    app.set_connection("Нет соединения".into());
    wire_callbacks(&app);
    switch_tab(&app, 0);

    // minute countdown of the visible tab
    let timer = slint::Timer::default();
    {
        let weak = app.as_weak();
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(500),
            move || {
                let Some(app) = weak.upgrade() else { return };
                let maximized = app.window().is_maximized();
                if app.get_is_maximized() != maximized {
                    app.set_is_maximized(maximized);
                }
                let at = with_state(|st| st.last.active.as_ref().map(|a| a.progress_at_ms)).flatten();
                match at {
                    Some(at) if at > 0 => {
                        let elapsed = (Utc::now().timestamp_millis() - at).max(0) as f32 / 1000.0;
                        if elapsed < 60.0 {
                            let left = (60.0 - elapsed).ceil() as i64;
                            app.set_countdown(format!("0:{left:02}").into());
                            app.set_minute_progress(elapsed / 60.0);
                        } else {
                            app.set_countdown("ожидание данных…".into());
                            app.set_minute_progress(1.0);
                        }
                    }
                    _ => {
                        app.set_countdown("—".into());
                        app.set_minute_progress(0.0);
                    }
                }
            },
        );
    }

    let mut contexts = contexts.into_iter();
    spawn_backend("twitch", twitch, contexts.next().unwrap())?;
    spawn_backend("kick", kick, contexts.next().unwrap())?;

    if !(start_hidden && tray_ok) {
        app.show()?;
    }
    slint::run_event_loop_until_quit()?;

    STATE.with(|s| {
        if let Some(m) = s.borrow().as_ref() {
            for t in &m.tabs {
                t.settings.save();
            }
        }
    });
    // Backend tasks hold no state that needs a graceful shutdown.
    std::process::exit(0);
}

fn send(cmd: UiCommand) {
    with_state(|st| {
        if let Some(tx) = &st.commands {
            let _ = tx.send(cmd);
        }
    });
}

fn load_settings_into_ui(app: &AppWindow, s: &Settings) {
    app.set_priority_mode(s.priority_mode.index());
    app.set_theme_mode(s.theme.index());
    app.set_proxy(s.proxy.clone().into());
    app.set_connection_quality(s.connection_quality as i32);
    app.set_notifications(s.notifications);
    app.set_badges_emotes(s.enable_badges_emotes);
    app.set_available_drops_check(s.available_drops_check);
}

fn refresh_lists(st: &mut UiState) {
    st.priority
        .set_vec(st.settings.priority.iter().map(SharedString::from).collect::<Vec<_>>());
    st.exclude
        .set_vec(st.settings.exclude.iter().map(SharedString::from).collect::<Vec<_>>());
}

fn settings_updated(st: &mut UiState) {
    refresh_lists(st);
    st.settings.save();
    if let Some(tx) = &st.commands {
        let _ = tx.send(UiCommand::SettingsChanged(st.settings.clone()));
    }
}

fn wire_callbacks(app: &AppWindow) {
    app.on_start_login(|| send(UiCommand::StartLogin));
    app.on_submit_token(|t| {
        let t = t.trim().to_string();
        if !t.is_empty() {
            send(UiCommand::SubmitToken(t));
        }
    });
    {
        let weak = app.as_weak();
        app.on_paste_token(move || {
            let Some(app) = weak.upgrade() else { return };
            let text = arboard::Clipboard::new().and_then(|mut c| c.get_text()).unwrap_or_default();
            let text = text.trim().to_string();
            if text.is_empty() {
                return;
            }
            app.set_token_input(text.clone().into());
            send(UiCommand::SubmitToken(text));
        });
    }
    app.on_import_cookies(|| {
        let file = rfd::FileDialog::new()
            .set_title("Выберите cookies.txt")
            .add_filter("Netscape cookies", &["txt"])
            .add_filter("Все файлы", &["*"])
            .pick_file();
        if let Some(path) = file {
            send(UiCommand::ImportCookies(path));
        }
    });
    app.on_logout(|| send(UiCommand::Logout));
    app.on_open_url(|u| {
        if !u.is_empty() {
            let _ = open::that_detached(u.as_str());
        }
    });
    app.on_copy_text(|t| {
        if let Ok(mut cb) = arboard::Clipboard::new() {
            let _ = cb.set_text(t.to_string());
        }
    });
    {
        let weak = app.as_weak();
        app.on_select_channel(move |id| {
            if let Some(app) = weak.upgrade() {
                app.set_selected_channel(id.clone());
            }
            with_state(|st| st.selected = id.clone());
            send(UiCommand::SelectChannel(id.to_string()));
        });
    }
    app.on_reload(|| send(UiCommand::Reload));
    {
        let weak = app.as_weak();
        app.on_to_tray(move || {
            if let Some(app) = weak.upgrade() {
                if app.get_tray_available() {
                    let _ = app.hide();
                } else {
                    app.window().set_minimized(true);
                }
            }
        });
    }
    {
        let weak = app.as_weak();
        app.on_start_drag(move || {
            if let Some(app) = weak.upgrade() {
                system::drag_window(&app);
            }
        });
    }
    {
        let weak = app.as_weak();
        app.on_resize_drag(move |dir| {
            if let Some(app) = weak.upgrade() {
                system::drag_resize(&app, dir);
            }
        });
    }
    {
        let weak = app.as_weak();
        app.on_minimize_window(move || {
            if let Some(app) = weak.upgrade() {
                app.window().set_minimized(true);
            }
        });
    }
    {
        let weak = app.as_weak();
        app.on_toggle_maximize(move || {
            if let Some(app) = weak.upgrade() {
                let m = !app.window().is_maximized();
                app.window().set_maximized(m);
                app.set_is_maximized(m);
            }
        });
    }
    app.on_close_window(|| {
        let _ = slint::quit_event_loop();
    });
    {
        let weak = app.as_weak();
        app.on_autostart_changed(move |enabled| {
            let _ = system::set_autostart(enabled);
            if let Some(app) = weak.upgrade() {
                app.set_autostart(system::autostart_enabled());
            }
        });
    }
    {
        let weak = app.as_weak();
        app.on_tab_changed(move |idx| {
            if let Some(app) = weak.upgrade() {
                switch_tab(&app, idx.max(0) as usize);
            }
        });
    }

    app.on_priority_add(|game| {
        let game = game.trim().to_string();
        if game.is_empty() {
            return;
        }
        with_state(|st| {
            st.settings.exclude.retain(|g| *g != game);
            if !st.settings.priority.contains(&game) {
                st.settings.priority.push(game);
            }
            settings_updated(st);
        });
    });
    app.on_priority_remove(|i| {
        with_state(|st| {
            if (i as usize) < st.settings.priority.len() {
                st.settings.priority.remove(i as usize);
                settings_updated(st);
            }
        });
    });
    app.on_priority_move(|a, b| {
        with_state(|st| {
            let len = st.settings.priority.len() as i32;
            if a >= 0 && b >= 0 && a < len && b < len {
                st.settings.priority.swap(a as usize, b as usize);
                settings_updated(st);
            }
        });
    });
    app.on_exclude_add(|game| {
        let game = game.to_string();
        with_state(|st| {
            st.settings.priority.retain(|g| *g != game);
            if !st.settings.exclude.contains(&game) {
                st.settings.exclude.push(game);
            }
            settings_updated(st);
        });
    });
    app.on_exclude_remove(|i| {
        with_state(|st| {
            if (i as usize) < st.settings.exclude.len() {
                st.settings.exclude.remove(i as usize);
                settings_updated(st);
            }
        });
    });
    {
        let weak = app.as_weak();
        app.on_settings_changed(move || {
            let Some(app) = weak.upgrade() else { return };
            with_state(|st| {
                let s = &mut st.settings;
                s.priority_mode = PriorityMode::from_index(app.get_priority_mode());
                s.theme = ThemeMode::from_index(app.get_theme_mode());
                s.proxy = app.get_proxy().trim().to_string();
                s.connection_quality = app.get_connection_quality().clamp(1, 6) as u8;
                s.notifications = app.get_notifications();
                s.enable_badges_emotes = app.get_badges_emotes();
                s.available_drops_check = app.get_available_drops_check();
                settings_updated(st);
            });
            // the theme applies to the whole window, keep both tabs in sync
            let theme = ThemeMode::from_index(app.get_theme_mode());
            STATE.with(|s| {
                if let Some(m) = s.borrow_mut().as_mut() {
                    for t in m.tabs.iter_mut().filter(|t| t.settings.theme != theme) {
                        t.settings.theme = theme;
                        t.settings.save();
                    }
                }
            });
        });
    }
    {
        let weak = app.as_weak();
        app.on_inventory_filter_changed(move || {
            if let Some(app) = weak.upgrade() {
                with_state(|st| apply_snapshot(&app, st));
            }
        });
    }
}

// ---------------------------------------------------------------------------
// snapshot -> view models
// ---------------------------------------------------------------------------

fn img(st: &UiState, url: &str) -> slint::Image {
    st.images.get(url).cloned().unwrap_or_default()
}

fn apply_snapshot(app: &AppWindow, st: &mut UiState) {
    let s = &st.last;
    app.set_status(s.status.clone().into());
    app.set_connection(s.connection.clone().into());

    app.set_login(LoginInfo {
        state: match s.login.state {
            LoginState::LoggedOut => 0,
            LoginState::WaitingCode => 1,
            LoginState::LoggingIn => 2,
            LoginState::LoggedIn => 3,
        },
        user: s.login.user.clone().into(),
        code: s.login.code.clone().into(),
        url: s.login.url.clone().into(),
        message: s.login.message.clone().into(),
    });

    let active = match &s.active {
        Some(a) => {
            let progress = ratio(a.current_minutes, a.required_minutes);
            ActiveDrop {
                visible: true,
                campaign: a.campaign.clone().into(),
                game: a.game.clone().into(),
                rewards: if a.rewards.is_empty() { a.name.clone() } else { a.rewards.clone() }.into(),
                image: img(st, &a.image_url),
                progress,
                progress_text: format!(
                    "{} из {} мин · осталось {}",
                    a.current_minutes,
                    a.required_minutes,
                    fmt_minutes((a.required_minutes - a.current_minutes).max(0))
                )
                .into(),
                percent_text: format!("{:.0}%", progress * 100.0).into(),
                channel: a.channel.clone().into(),
                remaining: fmt_minutes(a.campaign_remaining_minutes).into(),
            }
        }
        None => ActiveDrop::default(),
    };
    app.set_active(active);

    let channels: Vec<ChannelItem> = s
        .channels
        .iter()
        .map(|c| ChannelItem {
            id: c.id.clone().into(),
            name: c.name.clone().into(),
            game: c.game.clone().into(),
            viewers: c.viewers.map(fmt_thousands).unwrap_or_else(|| "—".into()).into(),
            status: match c.status {
                ChannelStatus::Offline => 0,
                ChannelStatus::Pending => 1,
                ChannelStatus::Online => 2,
            },
            drops: c.drops_enabled,
            acl: c.acl,
            watching: c.watching,
            url: c.url.clone().into(),
        })
        .collect();
    st.channels.set_vec(channels);

    st.warnings.set_vec(
        s.warnings
            .iter()
            .map(|w| WarningItem { text: w.text.clone().into(), url: w.url.clone().into() })
            .collect::<Vec<_>>(),
    );
    let s = &st.last;
    let games: Vec<SharedString> = s.games.iter().map(SharedString::from).collect();
    if games.len() != st.games.row_count()
        || games.iter().enumerate().any(|(i, g)| st.games.row_data(i).as_ref() != Some(g))
    {
        st.games.set_vec(games);
    }

    let filter = app.get_inv_filter();
    let hide_finished = app.get_inv_hide_finished();
    st.history.record(&st.last.campaigns);
    let s = &st.last;
    let source: Vec<CampaignView> = if filter == 3 { st.history.past(&s.campaigns) } else { s.campaigns.clone() };
    if filter == 4 {
        let items: Vec<ReceivedItem> = miner_common::history::load_received(&st.settings.file)
            .iter()
            .map(|r| ReceivedItem {
                game: r.game.clone().into(),
                campaign: r.campaign.clone().into(),
                rewards: r.rewards.clone().into(),
                when: local(r.at).into(),
                image: img(st, &r.image_url),
            })
            .collect();
        st.received.set_vec(items);
    }
    let campaigns: Vec<CampaignItem> = source
        .iter()
        .filter(|c| match filter {
            0 => c.status == CampaignStatus::Active,
            1 => c.status == CampaignStatus::Upcoming,
            _ => true,
        })
        .filter(|c| !(hide_finished && c.finished))
        .map(|c| campaign_item(st, c))
        .collect();
    st.campaigns.set_vec(campaigns);

    let active_n = s.campaigns.iter().filter(|c| c.status == CampaignStatus::Active).count();
    let upcoming_n = s.campaigns.iter().filter(|c| c.status == CampaignStatus::Upcoming).count();
    let online = s.channels.iter().filter(|c| c.status == ChannelStatus::Online).count();
    app.set_inventory_summary(
        format!(
            "Кампаний: {active_n} активных, {upcoming_n} предстоящих · Каналов онлайн: {online} из {}",
            s.channels.len()
        )
        .into(),
    );
}

fn campaign_item(st: &UiState, c: &CampaignView) -> CampaignItem {
    let drops: Vec<DropItem> = c
        .drops
        .iter()
        .map(|d| DropItem {
            rewards: if d.rewards.is_empty() { d.name.clone() } else { d.rewards.clone() }.into(),
            image: img(st, &d.image_url),
            progress: if d.claimed { 1.0 } else { ratio(d.current_minutes, d.required_minutes) },
            status_text: if d.claimed {
                "Получено ✓".to_string()
            } else if d.required_minutes <= 0 {
                "—".to_string()
            } else {
                format!("{} / {} мин", d.current_minutes, d.required_minutes)
            }
            .into(),
            claimed: d.claimed,
            active: d.active,
            can_earn: d.can_earn,
        })
        .collect();
    CampaignItem {
        id: c.id.clone().into(),
        name: c.name.clone().into(),
        game: c.game.clone().into(),
        image: img(st, &c.image_url),
        status: match c.status {
            CampaignStatus::Active => 0,
            CampaignStatus::Upcoming => 1,
            CampaignStatus::Expired => 2,
        },
        linked: c.linked,
        eligible: c.eligible,
        link_url: c.link_url.clone().into(),
        period: fmt_period(c).into(),
        claimed_text: format!("Получено {} из {}", c.claimed_drops, c.total_drops).into(),
        progress: c.progress,
        acl_count: c.acl_channels as i32,
        finished: c.finished,
        drops: ModelRc::new(VecModel::from(drops)),
    }
}

/// Applies a snapshot without a backend (used by the headless preview example).
#[doc(hidden)]
pub fn preview_apply(app: &AppWindow, platform: Platform, snapshot: Snapshot, settings: Settings) {
    let idx = tab_index(platform);
    let mut tabs = vec![UiState::new(settings.clone(), None), UiState::new(settings, None)];
    set_badge(app, idx, tab_badge(&snapshot));
    set_badge(app, 1 - idx, if idx == 0 { "Вход не выполнен".into() } else { "Смотрим streamer_two".into() });
    tabs[idx].last = snapshot;
    STATE.with(|s| *s.borrow_mut() = Some(Multi { active: idx, tabs }));
    switch_tab(app, idx);
    app.set_tray_available(true);
    app.set_autostart(true);
    app.set_countdown("0:37".into());
    app.set_minute_progress(0.38);
}

fn ratio(cur: i64, req: i64) -> f32 {
    if req <= 0 {
        0.0
    } else {
        (cur as f32 / req as f32).clamp(0.0, 1.0)
    }
}

fn fmt_minutes(m: i64) -> String {
    let m = m.max(0);
    let (d, h, mm) = (m / 1440, (m % 1440) / 60, m % 60);
    if d > 0 {
        format!("{d} д {h} ч")
    } else if h > 0 {
        format!("{h} ч {mm} мин")
    } else {
        format!("{mm} мин")
    }
}

fn fmt_thousands(v: i64) -> String {
    let s = v.abs().to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('\u{202F}');
        }
        out.push(ch);
    }
    if v < 0 { format!("-{out}") } else { out }
}

fn local(ts: i64) -> String {
    DateTime::<Utc>::from_timestamp(ts, 0)
        .map(|d| d.with_timezone(&Local).format("%d.%m %H:%M").to_string())
        .unwrap_or_default()
}

fn fmt_period(c: &CampaignView) -> String {
    let now = Utc::now().timestamp();
    let base = format!("{} — {}", local(c.starts_at), local(c.ends_at));
    match c.status {
        CampaignStatus::Active => format!("{base} · осталось {}", fmt_minutes((c.ends_at - now) / 60)),
        CampaignStatus::Upcoming => format!("{base} · начнётся через {}", fmt_minutes((c.starts_at - now) / 60)),
        CampaignStatus::Expired => base,
    }
}
