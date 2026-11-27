//! Embedded browser window for the Twitch login. Runs in a child process of the
//! app (`drops-miner.exe --twitch-login <url>`): the token appears in the URL
//! fragment after the OAuth redirect; it is written to a file given in
//! `DROPS_LOGIN_OUT` and the window closes.

use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use wry::WebViewBuilder;

pub fn run(url: &str) -> anyhow::Result<()> {
    let out = std::env::var("DROPS_LOGIN_OUT").unwrap_or_default();
    let event_loop = EventLoopBuilder::<String>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let window = WindowBuilder::new()
        .with_title("Вход в Twitch")
        .with_inner_size(tao::dpi::LogicalSize::new(520.0, 760.0))
        .build(&event_loop)?;

    // Fresh profile each time so a different account can be chosen.
    let mut ctx = wry::WebContext::new(Some(std::env::temp_dir().join("drops-miner-login")));
    let nav_proxy = proxy.clone();
    let builder = WebViewBuilder::new_with_web_context(&mut ctx)
        .with_url(url)
        .with_navigation_handler(move |u| {
            if let Some(pos) = u.find("access_token=") {
                let tok: String = u[pos + "access_token=".len()..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect();
                if !tok.is_empty() {
                    let _ = nav_proxy.send_event(tok);
                    return false;
                }
            }
            true
        });
    // Linux: build(&window) works only on X11; GTK container works on Wayland too.
    #[cfg(target_os = "linux")]
    let _webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window.default_vbox().ok_or_else(|| anyhow::anyhow!("no GTK vbox"))?;
        builder.build_gtk(vbox)?
    };
    #[cfg(not(target_os = "linux"))]
    let _webview = builder.build(&window)?;

    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(tok) => {
                if !out.is_empty() {
                    let _ = std::fs::write(&out, tok);
                }
                *flow = ControlFlow::Exit;
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *flow = ControlFlow::Exit,
            _ => {}
        }
    });
}
