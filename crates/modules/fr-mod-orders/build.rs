//! Builds the Blood domain core (`blood/`) into a native library and links it into this crate.
//!
//! Requires the Blood compiler (pinned to `0.0.30` by `blood/package.blood`) on `PATH` or via
//! `BLOOD_BIN`. Native builds also need Clang/LLVM (plus MSVC Build Tools + Windows SDK on
//! Windows). See the repository README for setup.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn emit_rerun_recursive(dir: &Path) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            emit_rerun_recursive(&path);
        } else {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let target_os = env::var("CARGO_CFG_TARGET_OS").expect("CARGO_CFG_TARGET_OS");
    let blood_dir = manifest_dir.join("blood");

    emit_rerun_recursive(&blood_dir);
    println!("cargo:rerun-if-env-changed=BLOOD_BIN");
    println!("cargo:rerun-if-env-changed=BLOOD_STD_STORE");

    let blood_bin = env::var("BLOOD_BIN").unwrap_or_else(|_| "blood".to_owned());
    let target_triple = env::var("TARGET").unwrap_or_default();
    if target_os == "macos" && target_triple == "x86_64-apple-darwin" {
        panic!(
            "Blood 0.0.30 only supports staticlib on aarch64-apple-darwin; \
             building the Orders core for x86_64 macOS is not supported."
        );
    }
    let (kind, lib_name, runtime_lib): (&str, &str, Option<&str>) = match target_os.as_str() {
        "windows" => ("cdylib", "bestell_core.dll", Some("bestell_core.dll")),
        "macos" => ("staticlib", "libbestell_core.a", None),
        _ => ("staticlib", "libbestell_core.a", None),
    };
    let lib_path = out_dir.join(lib_name);
    let header_path = out_dir.join("bestell_core.h");

    let mut build = Command::new(&blood_bin);
    build
        .current_dir(&blood_dir)
        .arg("build")
        .arg("bestell_core");
    if !target_triple.is_empty() {
        build.arg("--target").arg(&target_triple);
    }
    let status = build
        .arg("--emit")
        .arg(kind)
        .arg("--emit-header")
        .arg(&header_path)
        .arg("-o")
        .arg(&lib_path)
        .status();

    let status = match status {
        Ok(status) => status,
        Err(err) => panic!(
            "failed to run Blood compiler `{blood_bin}`: {err}. Install Blood 0.0.30 from \
             https://github.com/anomalyco/blood and put `blood` on PATH (or set BLOOD_BIN)."
        ),
    };
    if !status.success() {
        panic!("Blood build failed for `bestell_core` ({kind}) with status {status}");
    }
    if !lib_path.exists() {
        panic!(
            "Blood build reported success but `{}` was not created",
            lib_path.display()
        );
    }

    if target_os == "windows" {
        let import_lib = out_dir.join("bestell_core.lib");
        if !import_lib.exists() {
            panic!(
                "Blood build reported success but the Windows import library `{}` was not created",
                import_lib.display()
            );
        }
    }

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    match target_os.as_str() {
        "windows" => {
            println!("cargo:rustc-link-lib=dylib=bestell_core");
        }
        _ => {
            println!("cargo:rustc-link-lib=static=bestell_core");
            if target_os == "linux" {
                println!("cargo:rustc-link-lib=dylib=dl");
                println!("cargo:rustc-link-lib=dylib=pthread");
                println!("cargo:rustc-link-lib=dylib=m");
            }
        }
    }

    // Windows loads the Blood DLL from the executable/test directory at runtime. Cargo places
    // binaries in target/<profile> and test executables in target/<profile>/deps.
    // OUT_DIR lives at target/<profile>/build/<package>/<hash>/out (or an older flat layout), so
    // find the nearest `build` ancestor and use its parent as the profile directory.
    if let Some(shared) = runtime_lib {
        if let Some(profile_dir) = out_dir
            .ancestors()
            .find(|path| path.file_name().is_some_and(|name| name == "build"))
            .and_then(Path::parent)
        {
            for destination in [profile_dir.to_path_buf(), profile_dir.join("deps")] {
                if destination.is_dir() {
                    let dest = destination.join(shared);
                    let _ = fs::copy(&lib_path, &dest);
                }
            }
        }
        // Tauri validates `bundle.resources` during every fr-desktop build (including debug /
        // clippy). Stage the built DLL at a stable, gitignored path that exists regardless of
        // whether Cargo is building debug or release; the release build overwrites it with the
        // optimized DLL before bundling.
        let runtime_dir = manifest_dir.join("runtime");
        let _ = fs::create_dir_all(&runtime_dir);
        let staging = runtime_dir.join(shared);
        fs::copy(&lib_path, &staging).unwrap_or_else(|err| {
            panic!(
                "failed to stage Blood runtime DLL at `{}`: {err}",
                staging.display()
            )
        });
    }
}
