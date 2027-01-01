use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // Tauri validates `bundle.resources` when this build script runs, possibly before
        // fr-mod-orders' build script has compiled the Blood DLL. Stage a copy when the profile
        // DLL already exists, otherwise create a placeholder that fr-mod-orders' build script
        // overwrites with the real DLL before Cargo finishes (and before bundling).
        let manifest_dir =
            PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
        let runtime_dir = manifest_dir.join("../../../crates/modules/fr-mod-orders/runtime");
        let runtime_dll = runtime_dir.join("bestell_core.dll");
        if !runtime_dll.exists() {
            let _ = fs::create_dir_all(&runtime_dir);
            let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
            let profile_dll = out_dir
                .ancestors()
                .find(|path| path.file_name().is_some_and(|name| name == "build"))
                .and_then(|path| path.parent())
                .map(|profile_dir| profile_dir.join("bestell_core.dll"))
                .filter(|path| path.exists());
            match profile_dll {
                Some(source) => {
                    if fs::copy(&source, &runtime_dll).is_err() {
                        let _ = fs::write(&runtime_dll, []);
                    }
                }
                None => {
                    let _ = fs::write(&runtime_dll, []);
                }
            }
        }
    }
    tauri_build::build()
}
