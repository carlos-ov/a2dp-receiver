//! Build-time version metadata, the Windows manifest, and VERSIONINFO.
//!
//! `A2DP_VERSION` and `A2DP_COMMIT` are supplied by the release script, or
//! derived from `CARGO_PKG_VERSION` and `git rev-parse` for local builds. The
//! values are compiled into the binary through `rustc-env`.
//!
//! The manifest declares Windows 10/11 compatibility (the runtime gate in
//! `a2dp-windows` enforces Windows 11), long-path awareness, per-monitor V2
//! DPI, and `asInvoker`. The resource block provides the Explorer version
//! fields. The icon intentionally remains the system default for now.

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    println!("cargo:rerun-if-env-changed=A2DP_VERSION");
    println!("cargo:rerun-if-env-changed=A2DP_COMMIT");

    let version = std::env::var("A2DP_VERSION")
        .or_else(|_| std::env::var("CARGO_PKG_VERSION"))
        .unwrap_or_else(|_| "0.0.0".to_owned());
    let commit = std::env::var("A2DP_COMMIT")
        .ok()
        .or_else(git_commit)
        .unwrap_or_else(|| "unknown".to_owned());

    println!("cargo:rustc-env=A2DP_VERSION={version}");
    println!("cargo:rustc-env=A2DP_COMMIT={commit}");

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

    compile_windows_resources(&version, &commit);
}

/// Reads the short commit SHA from the local repository.
fn git_commit() -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .current_dir(std::env::var_os("CARGO_MANIFEST_DIR")?)
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let commit = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    (!commit.is_empty()).then_some(commit)
}

#[cfg(windows)]
fn compile_windows_resources(version: &str, commit: &str) {
    let mut resource = tauri_winres::WindowsResource::new();
    resource.set("Comments", &format!("commit {commit}"));
    resource.set("CompanyName", "A2DP Receiver contributors");
    resource.set("FileDescription", "A2DP Receiver");
    resource.set("FileVersion", version);
    resource.set("InternalName", "a2dp-receiver");
    resource.set(
        "LegalCopyright",
        "Copyright (c) 2026 A2DP Receiver contributors",
    );
    resource.set("OriginalFilename", "a2dp-receiver.exe");
    resource.set("ProductName", "A2DP Receiver");
    resource.set("ProductVersion", version);

    let (major, minor, patch, build) = numeric_version(version);
    let packed = (u64::from(major) << 48)
        | (u64::from(minor) << 32)
        | (u64::from(patch) << 16)
        | u64::from(build);
    resource.set_version_info(tauri_winres::VersionInfo::FILEVERSION, packed);
    resource.set_version_info(tauri_winres::VersionInfo::PRODUCTVERSION, packed);

    resource
        .compile_for(&["a2dp-receiver"])
        .expect("failed to compile the Windows version resources");
}

#[cfg(windows)]
fn numeric_version(version: &str) -> (u16, u16, u16, u16) {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let mut parts = core.split('.').map(|part| part.parse::<u16>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}
