#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! `drops-miner-login --twitch-login <url>` (Linux): login window as a separate binary.
fn main() -> anyhow::Result<()> {
    let url = std::env::args()
        .skip_while(|a| a != "--twitch-login")
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("usage: drops-miner-login --twitch-login <url>"))?;
    drops_miner_login::run(&url)
}
