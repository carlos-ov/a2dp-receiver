//! Embeds the application manifest into the Windows binary.
//!
//! The manifest declares Windows 10/11 compatibility (the runtime gate in
//! `a2dp-windows` enforces Windows 11), long-path awareness, per-monitor V2
//! DPI, and `asInvoker`. REL-01 adds the version resource and the icon.

fn main() {
    println!("cargo:rerun-if-changed=assets/app.manifest");

    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }

    let manifest =
        std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default())
            .join("assets")
            .join("app.manifest");

    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}",
        manifest.display()
    );
}
