//! Compiles the whole Slint UI (shell screens + every app's screens).
//!
//! The generated Rust types (`MainWindow`, `NavidromeState`, ...) end up in
//! this crate, so app crates can depend on `wavelet_ui` and use them directly
//! without the shell having to know anything about the app.

use std::{collections::HashMap, path::PathBuf};

fn main() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let apps_dir = manifest_dir.join("../../apps");

    // `@wavelet/...` is this crate's `ui/` folder.
    let mut libraries = HashMap::from([("wavelet".to_string(), manifest_dir.join("ui"))]);

    // Every `apps/<name>/ui` folder is importable as `@<name>/...`.
    // Rebuild when an app gains or loses a `ui` folder.
    println!("cargo:rerun-if-changed={}", apps_dir.display());
    for entry in std::fs::read_dir(&apps_dir).expect("cannot read the apps directory").flatten() {
        let ui = entry.path().join("ui");
        if ui.is_dir() {
            libraries.insert(entry.file_name().to_string_lossy().into_owned(), ui);
        }
    }

    let config = slint_build::CompilerConfiguration::new().with_library_paths(libraries);
    slint_build::compile_with_config("ui/main.slint", config).expect("failed to compile the Slint UI");
}
