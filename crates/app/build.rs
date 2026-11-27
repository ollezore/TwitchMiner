fn main() {
    // иконка и сведения о версии в drops-miner.exe
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../packaging/windows/icon.ico")
            .set("ProductName", "Drops Miner")
            .set("FileDescription", "Drops Miner (Twitch + Kick)");
        res.compile().expect("winresource");
    }
    println!("cargo:rerun-if-changed=../../packaging/windows/icon.ico");
}
