//! OS integration: tray icon, autostart, single instance.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

use slint::ComponentHandle;

use crate::AppWindow;

/// Local port used as a single-instance lock (a second launch asks the first one to show itself).
const INSTANCE_PORT: u16 = 47853;

/// Returns false if another instance is already running (it has been asked to show its window).
pub fn acquire_single_instance(weak: slint::Weak<AppWindow>) -> bool {
    match TcpListener::bind(("127.0.0.1", INSTANCE_PORT)) {
        Ok(listener) => {
            std::thread::spawn(move || {
                for mut conn in listener.incoming().flatten() {
                    let mut buf = [0u8; 4];
                    if conn.read_exact(&mut buf).is_ok() && &buf == b"SHOW" {
                        let w = weak.clone();
                        let _ = slint::invoke_from_event_loop(move || show_window(&w));
                    }
                }
            });
            true
        }
        Err(_) => {
            if let Ok(mut s) = TcpStream::connect(("127.0.0.1", INSTANCE_PORT)) {
                let _ = s.write_all(b"SHOW");
                false
            } else {
                // port taken by something else: don't block startup
                true
            }
        }
    }
}

pub fn show_window(weak: &slint::Weak<AppWindow>) {
    if let Some(app) = weak.upgrade() {
        let _ = app.show();
        app.window().set_minimized(false);
    }
}

/// Starts moving the frameless window with the mouse.
pub fn drag_window(app: &AppWindow) {
    use slint::winit_030::WinitWindowAccessor;
    app.window().with_winit_window(|w| {
        let _ = w.drag_window();
    });
    release_pointer(app);
}

/// The OS/compositor owns the pointer during a native move/resize and swallows the button
/// release, so Slint would keep the TouchArea as the grabbing item and the whole UI would
/// ignore input until another click. Deferred, so it doesn't run inside the press callback.
fn release_pointer(app: &AppWindow) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let weak = app.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(30), move || {
        if let Some(app) = weak.upgrade() {
            let w = app.window();
            w.dispatch_event(WindowEvent::PointerReleased {
                position: slint::LogicalPosition::new(1.0, 1.0),
                button: PointerEventButton::Left,
            });
            w.dispatch_event(WindowEvent::PointerExited);
        }
    });
}

/// Starts resizing the frameless window: 0 N, 1 S, 2 E, 3 W, 4 NE, 5 NW, 6 SE, 7 SW.
pub fn drag_resize(app: &AppWindow, dir: i32) {
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::window::ResizeDirection as D;
    let d = match dir {
        0 => D::North,
        1 => D::South,
        2 => D::East,
        3 => D::West,
        4 => D::NorthEast,
        5 => D::NorthWest,
        6 => D::SouthEast,
        _ => D::SouthWest,
    };
    app.window().with_winit_window(|w| {
        let _ = w.drag_resize_window(d);
    });
    release_pointer(app);
}

#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn icon_rgba(size: u32) -> Option<(Vec<u8>, u32)> {
    let svg = include_str!("../ui/icons/app.svg");
    let tree = resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default()).ok()?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)?;
    let scale = size as f32 / tree.size().width();
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    // tiny-skia stores premultiplied RGBA; the tray wants straight alpha
    let mut data = pixmap.take();
    for px in data.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a > 0 && a < 255 {
            for c in &mut px[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    Some((data, size))
}

#[cfg(windows)]
mod imp {
    use super::icon_rgba;
    use std::cell::RefCell;

    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    use super::show_window;
    use crate::AppWindow;

    thread_local! {
        static TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
    }

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const RUN_NAME: &str = "DropsMiner";

    #[cfg(test)]
    pub fn icon_rgba_for_test(size: u32) -> Option<(Vec<u8>, u32)> {
        icon_rgba(size)
    }

    pub fn create_tray(weak: slint::Weak<AppWindow>) -> bool {
        let Some((rgba, size)) = icon_rgba(32) else { return false };
        let Ok(icon) = Icon::from_rgba(rgba, size, size) else { return false };
        let menu = Menu::new();
        let show = MenuItem::new("Открыть", true, None);
        let quit = MenuItem::new("Выход", true, None);
        if menu.append_items(&[&show, &PredefinedMenuItem::separator(), &quit]).is_err() {
            return false;
        }
        let (show_id, quit_id) = (show.id().clone(), quit.id().clone());
        let tray = match TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip("Drops Miner")
            .with_icon(icon)
            .build()
        {
            Ok(t) => t,
            Err(_) => return false,
        };
        {
            let weak = weak.clone();
            MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
                let w = weak.clone();
                let (show_id, quit_id) = (show_id.clone(), quit_id.clone());
                let _ = slint::invoke_from_event_loop(move || {
                    if e.id == show_id {
                        show_window(&w);
                    } else if e.id == quit_id {
                        let _ = slint::quit_event_loop();
                    }
                });
            }));
        }
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            let open = matches!(
                e,
                TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }
                    | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. }
            );
            if open {
                let w = weak.clone();
                let _ = slint::invoke_from_event_loop(move || show_window(&w));
            }
        }));
        TRAY.with(|t| *t.borrow_mut() = Some(tray));
        true
    }

    pub fn set_tooltip(text: &str) {
        let text: String = text.chars().take(120).collect();
        TRAY.with(|t| {
            if let Some(tray) = t.borrow().as_ref() {
                let _ = tray.set_tooltip(Some(text));
            }
        });
    }

    fn run_key() -> std::io::Result<RegKey> {
        RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY).map(|(k, _)| k)
    }

    fn command() -> String {
        let exe = std::env::current_exe().unwrap_or_default();
        format!("\"{}\" --tray", exe.display())
    }

    pub fn autostart_enabled() -> bool {
        run_key().and_then(|k| k.get_value::<String, _>(RUN_NAME)).is_ok()
    }

    pub fn set_autostart(enabled: bool) -> std::io::Result<()> {
        let key = run_key()?;
        if enabled {
            key.set_value(RUN_NAME, &command())
        } else {
            match key.delete_value(RUN_NAME) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        }
    }

    /// Keeps the registered path valid if the exe was moved.
    pub fn refresh_autostart() {
        if autostart_enabled() {
            let _ = set_autostart(true);
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::cell::RefCell;
    use std::path::PathBuf;

    use ksni::blocking::{Handle, TrayMethods};

    use super::{icon_rgba, show_window};
    use crate::AppWindow;

    thread_local! {
        static TRAY: RefCell<Option<Handle<MinerTray>>> = const { RefCell::new(None) };
    }

    struct MinerTray {
        weak: slint::Weak<AppWindow>,
        icon: ksni::Icon,
        tooltip: String,
    }

    impl MinerTray {
        fn show(&self) {
            let w = self.weak.clone();
            let _ = slint::invoke_from_event_loop(move || show_window(&w));
        }
    }

    impl ksni::Tray for MinerTray {
        fn id(&self) -> String {
            "drops-miner".into()
        }
        fn title(&self) -> String {
            "Drops Miner".into()
        }
        fn icon_name(&self) -> String {
            String::new()
        }
        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            vec![ksni::Icon { width: self.icon.width, height: self.icon.height, data: self.icon.data.clone() }]
        }
        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip { title: self.tooltip.clone(), ..Default::default() }
        }
        fn activate(&mut self, _x: i32, _y: i32) {
            self.show();
        }
        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            use ksni::menu::StandardItem;
            vec![
                StandardItem { label: "Открыть".into(), activate: Box::new(|t: &mut Self| t.show()), ..Default::default() }
                    .into(),
                ksni::MenuItem::Separator,
                StandardItem {
                    label: "Выход".into(),
                    activate: Box::new(|_: &mut Self| {
                        let _ = slint::invoke_from_event_loop(|| {
                            let _ = slint::quit_event_loop();
                        });
                    }),
                    ..Default::default()
                }
                .into(),
            ]
        }
    }

    /// Creates a StatusNotifierItem. Returns false when the desktop has no tray host
    /// (e.g. stock GNOME), so the caller falls back to minimizing.
    pub fn create_tray(weak: slint::Weak<AppWindow>) -> bool {
        let Some((rgba, size)) = icon_rgba(48) else { return false };
        // SNI wants ARGB32 in network byte order
        let mut data = Vec::with_capacity(rgba.len());
        for px in rgba.chunks_exact(4) {
            data.extend_from_slice(&[px[3], px[0], px[1], px[2]]);
        }
        let icon = ksni::Icon { width: size as i32, height: size as i32, data };
        let tray = MinerTray { weak, icon, tooltip: "Drops Miner".into() };
        match tray.spawn() {
            Ok(handle) => {
                TRAY.with(|t| *t.borrow_mut() = Some(handle));
                true
            }
            Err(_) => false,
        }
    }

    pub fn set_tooltip(text: &str) {
        let text: String = text.chars().take(120).collect();
        TRAY.with(|t| {
            if let Some(h) = t.borrow().as_ref() {
                let _ = h.update(|tray| tray.tooltip = text);
            }
        });
    }

    fn desktop_file() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("autostart").join("drops-miner.desktop"))
    }

    fn exec_path() -> String {
        // inside an AppImage current_exe points into a temporary mount
        std::env::var("APPIMAGE")
            .ok()
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| std::env::current_exe().unwrap_or_default().display().to_string())
    }

    fn desktop_entry() -> String {
        let exec = exec_path().replace('\\', "\\\\").replace('"', "\\\"");
        format!(
            "[Desktop Entry]\nType=Application\nName=Drops Miner\nComment=Twitch + Kick Drops Miner\nExec=\"{exec}\" --tray\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
        )
    }

    pub fn autostart_enabled() -> bool {
        desktop_file().is_some_and(|p| p.exists())
    }

    pub fn set_autostart(enabled: bool) -> std::io::Result<()> {
        let Some(path) = desktop_file() else { return Ok(()) };
        if enabled {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(path, desktop_entry())
        } else {
            match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        }
    }

    /// Keeps the entry valid if the AppImage was moved.
    pub fn refresh_autostart() {
        if autostart_enabled() {
            let _ = set_autostart(true);
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use crate::AppWindow;
    pub fn create_tray(_: slint::Weak<AppWindow>) -> bool {
        false
    }
    pub fn set_tooltip(_: &str) {}
    pub fn autostart_enabled() -> bool {
        false
    }
    pub fn set_autostart(_: bool) -> std::io::Result<()> {
        Ok(())
    }
    pub fn refresh_autostart() {}
}

pub use imp::*;

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn tray_icon_renders() {
        let (rgba, size) = super::imp::icon_rgba_for_test(32).expect("render failed");
        assert_eq!(rgba.len(), (size * size * 4) as usize);
        let opaque = rgba.chunks_exact(4).filter(|p| p[3] == 255).count();
        let white = rgba.chunks_exact(4).filter(|p| p[0] > 240 && p[1] > 240 && p[2] > 240 && p[3] > 200).count();
        assert!(opaque > 600 && white > 20, "opaque={opaque} white={white}");
    }
}
