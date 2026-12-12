//! Windows executable resources (icon + version info).
//!
//! On non-Windows targets this is a no-op (the build script still runs
//! so `cargo check` there stays trivial). On Windows it substitutes the
//! package version into `packaging/windows/fluent-editor.rc` and hands
//! the result to `embed-resource`, which locates `rc.exe` itself.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=packaging/windows/fluent-editor.rc");
    println!("cargo:rerun-if-changed=assets/icons/fluent-editor.ico");

    let is_windows = std::env::var_os("CARGO_CFG_TARGET_OS").is_some_and(|os| os == "windows");
    if !is_windows {
        return;
    }

    let manifest_dir = PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by cargo"),
    );
    let template = std::fs::read_to_string(manifest_dir.join("packaging/windows/fluent-editor.rc"))
        .expect("packaging/windows/fluent-editor.rc must exist");
    let version = std::env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION is set by cargo");
    let icon = manifest_dir
        .join("assets/icons/fluent-editor.ico")
        .to_string_lossy()
        .replace('\\', "/");

    let rendered = template
        .replace("__ICON_PATH__", &icon)
        .replace("__VERSION_NUM__", &version_number(&version))
        .replace("__VERSION_STR__", &version);

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR is set by cargo"));
    let rc_path = out_dir.join("fluent-editor.rc");
    std::fs::write(&rc_path, rendered).expect("generated .rc file must be writable");

    embed_resource::compile(&rc_path, embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}

/// `1.2.3` -> `1,2,3,0` (each component clamped to a `u16`, as `rc` requires).
fn version_number(version: &str) -> String {
    let mut parts: Vec<u16> = version
        .split('.')
        .take(4)
        .map(|part| {
            let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse::<u16>().unwrap_or(0)
        })
        .collect();
    while parts.len() < 4 {
        parts.push(0);
    }
    parts
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(",")
}
