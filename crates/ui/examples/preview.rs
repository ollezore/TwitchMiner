//! Headless render of the UI into PNG files (no OS window is created).
//! cargo run -p miner-ui --example preview -- <out_dir>

use std::rc::Rc;

use miner_common::*;
use miner_ui::AppWindow;
use slint::ComponentHandle;
use slint::PhysicalSize;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel};
use slint::platform::{Platform as SlintPlatform, WindowAdapter};

struct Headless(Rc<MinimalSoftwareWindow>);

impl SlintPlatform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

fn drop_view(name: &str, cur: i64, req: i64, claimed: bool, active: bool) -> DropView {
    DropView {
        name: name.into(),
        rewards: name.into(),
        image_url: String::new(),
        current_minutes: cur,
        required_minutes: req,
        claimed,
        can_earn: !claimed,
        active,
    }
}

fn mock(platform: Platform) -> Snapshot {
    let now = chrono::Utc::now().timestamp();
    let game = if platform == Platform::Kick { "Rust" } else { "Marvel Rivals" };
    let names = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine"];
    Snapshot {
        status: "Смотрим streamer_one".into(),
        login: LoginView { state: LoginState::LoggedIn, user: "viewer".into(), ..Default::default() },
        connection: "Вебсокет: подключено · просмотр streamer_one".into(),
        active: Some(ActiveDropView {
            campaign: "Season 5 Drops".into(),
            game: game.into(),
            name: "Скин «Неон»".into(),
            rewards: "Скин «Неон»".into(),
            image_url: String::new(),
            current_minutes: 42,
            required_minutes: 120,
            campaign_remaining_minutes: 318,
            channel: "streamer_one".into(),
            progress_at_ms: chrono::Utc::now().timestamp_millis(),
        }),
        channels: (0..9)
            .map(|i| ChannelView {
                id: i.to_string(),
                name: format!("streamer_{}", names[i]),
                game: game.into(),
                viewers: if i < 6 { Some(25_000 / (i as i64 + 1)) } else { None },
                status: if i < 6 { ChannelStatus::Online } else { ChannelStatus::Offline },
                drops_enabled: i < 6,
                acl: i % 3 == 0,
                watching: i == 0,
                url: String::new(),
            })
            .collect(),
        campaigns: vec![
            CampaignView {
                id: "1".into(),
                name: "Season 5 Drops".into(),
                game: game.into(),
                image_url: String::new(),
                status: CampaignStatus::Active,
                linked: true,
                eligible: true,
                link_url: String::new(),
                starts_at: now - 86400 * 3,
                ends_at: now + 86400 * 4,
                claimed_drops: 1,
                total_drops: 3,
                progress: 0.5,
                acl_channels: 12,
                finished: false,
                drops: vec![
                    drop_view("Граффити «Старт»", 60, 60, true, false),
                    drop_view("Скин «Неон»", 42, 120, false, true),
                    drop_view("Эмблема сезона", 42, 240, false, false),
                ],
            },
            CampaignView {
                id: "2".into(),
                name: "Partner Week".into(),
                game: "Apex Legends".into(),
                image_url: String::new(),
                status: CampaignStatus::Active,
                linked: false,
                eligible: false,
                link_url: "https://example.com".into(),
                starts_at: now - 86400,
                ends_at: now + 86400 * 6,
                claimed_drops: 0,
                total_drops: 1,
                progress: 0.0,
                acl_channels: 0,
                finished: false,
                drops: vec![drop_view("Набор оружия", 0, 180, false, false)],
            },
        ],
        games: vec![game.into(), "Apex Legends".into(), "Counter-Strike 2".into(), "Dota 2".into(), "Grand Theft Auto VI (GTA)".into()],
        warnings: if platform == Platform::Kick {
            vec![miner_common::Warning { text: "Кампания «ROTK»: вы не привязали учётную запись Kick — награды не выдаются, кампания пропущена".into(), url: "https://rotk.app/connections/kick".into() }]
        } else {
            Vec::new()
        },
    }
}

fn main() {
    let out = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let (w, h) = (1200u32, 800u32);
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    window.set_size(PhysicalSize::new(w, h));
    slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();

    for (platform, tag) in [(Platform::Twitch, "twitch"), (Platform::Kick, "kick")] {
        let app = AppWindow::new().unwrap();
        let settings = Settings {
            priority: vec!["Marvel Rivals".into(), "Rust".into()],
            exclude: vec!["Apex Legends".into()],
            ..Default::default()
        };
        miner_ui::preview_apply(&app, platform, mock(platform), settings);
        app.show().unwrap();
        for (theme, tname) in [(1, "light"), (2, "dark")] {
            app.set_theme_mode(theme);
            for page in 0..3 {
                app.set_page(page);
                for _ in 0..3 {
                    slint::platform::update_timers_and_animations();
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                slint::platform::update_timers_and_animations();
                window.request_redraw();
                let mut buf = vec![Rgb565Pixel::default(); (w * h) as usize];
                window.draw_if_needed(|r| {
                    r.render(&mut buf, w as usize);
                });
                let mut img = image::RgbImage::new(w, h);
                for (i, p) in buf.iter().enumerate() {
                    img.put_pixel(i as u32 % w, i as u32 / w, image::Rgb([p.red(), p.green(), p.blue()]));
                }
                img.save(format!("{out}/{tag}-{tname}-p{page}.png")).unwrap();
            }
        }
        // settings page with the game dropdown opened (synthetic click)
        for (theme, tname) in [(1, "light"), (2, "dark")] {
            app.set_theme_mode(theme);
            app.set_page(2);
            for _ in 0..3 {
                slint::platform::update_timers_and_animations();
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            window.request_redraw();
            let mut buf = vec![Rgb565Pixel::default(); (w * h) as usize];
            window.draw_if_needed(|r| { r.render(&mut buf, w as usize); });
            let pos = slint::LogicalPosition::new(400.0, 270.0);
            window.dispatch_event(slint::platform::WindowEvent::PointerPressed { position: pos, button: slint::platform::PointerEventButton::Left });
            window.dispatch_event(slint::platform::WindowEvent::PointerReleased { position: pos, button: slint::platform::PointerEventButton::Left });
            for _ in 0..3 {
                slint::platform::update_timers_and_animations();
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            window.request_redraw();
            let mut buf = vec![Rgb565Pixel::default(); (w * h) as usize];
            window.draw_if_needed(|r| { r.render(&mut buf, w as usize); });
            let mut img = image::RgbImage::new(w, h);
            for (i, p) in buf.iter().enumerate() {
                img.put_pixel(i as u32 % w, i as u32 / w, image::Rgb([p.red(), p.green(), p.blue()]));
            }
            img.save(format!("{out}/{tag}-{tname}-combo.png")).unwrap();
            // close it again
            let off = slint::LogicalPosition::new(1150.0, 780.0);
            window.dispatch_event(slint::platform::WindowEvent::PointerPressed { position: off, button: slint::platform::PointerEventButton::Left });
            window.dispatch_event(slint::platform::WindowEvent::PointerReleased { position: off, button: slint::platform::PointerEventButton::Left });
        }

        // login screens
        let mut snap = mock(platform);
        snap.active = None;
        snap.channels.clear();
        snap.login = if platform == Platform::Twitch {
            LoginView {
                state: LoginState::WaitingCode,
                ..Default::default()
            }
        } else {
            LoginView { message: "Kick отклонил сессию. Импортируйте свежий cookies.txt.".into(), ..Default::default() }
        };
        miner_ui::preview_apply(&app, platform, snap, Settings::default());
        app.set_theme_mode(2);
        app.set_page(0);
        for _ in 0..3 {
            slint::platform::update_timers_and_animations();
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        window.request_redraw();
        let mut buf = vec![Rgb565Pixel::default(); (w * h) as usize];
        window.draw_if_needed(|r| {
            r.render(&mut buf, w as usize);
        });
        let mut img = image::RgbImage::new(w, h);
        for (i, p) in buf.iter().enumerate() {
            img.put_pixel(i as u32 % w, i as u32 / w, image::Rgb([p.red(), p.green(), p.blue()]));
        }
        img.save(format!("{out}/{tag}-login.png")).unwrap();
        app.hide().unwrap();
    }
    println!("done");
}
