fn main() {
    println!("cargo:rerun-if-changed=assets/fastload.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    // Gives fastload.exe its icon in Explorer, the taskbar and shortcuts.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("assets/fastload.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("failed to embed Windows resources");
    }
}
