#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! One window, two tabs: Twitch and Kick miners run side by side.

mod login_window;

fn main() -> anyhow::Result<()> {
    // Child mode: embedded Twitch login window; prints the token to stdout.
    if let Some(url) = std::env::args().skip_while(|a| a != "--twitch-login").nth(1) {
        return login_window::run(&url);
    }
    miner_ui::run(twitch_miner::run, kick_miner::run)
}
