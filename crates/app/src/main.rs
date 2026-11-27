#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! One window, two tabs: Twitch and Kick miners run side by side.

fn main() -> anyhow::Result<()> {
    // Child mode (Windows): embedded Twitch login window. On Linux it is the
    // separate drops-miner-login binary.
    #[cfg(windows)]
    if let Some(url) = std::env::args().skip_while(|a| a != "--twitch-login").nth(1) {
        return drops_miner_login::run(&url);
    }
    miner_ui::run(twitch_miner::run, kick_miner::run)
}
