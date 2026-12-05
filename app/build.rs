//! Build script: embeds the Git commit (`TANGRAM_GIT_COMMIT`) and, for the MSVC target, the VERSIONINFO
//! resource (file properties) and the icon of the exe.

#[path = "build/git.rs"]
mod git;
#[path = "build/versioninfo.rs"]
mod versioninfo;

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build");
    // Edits of the app's sources change the "-dirty" mark, so the commit is asked again.
    println!("cargo:rerun-if-changed=src");
    let dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    for f in git::watched_files(&dir) {
        println!("cargo:rerun-if-changed={}", f.display());
    }
    println!("cargo:rustc-env=TANGRAM_GIT_COMMIT={}", git::commit(&dir));

    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.ends_with("windows-msvc") {
        let info = versioninfo::Info {
            version: &version,
            product_name: "Tangram Terminal",
            description: "Tangram Terminal",
            copyright: "Copyright (C) 2026 Tangram Terminal contributors",
            original_filename: "tangram.exe",
        };
        // The icon is checked in (see scripts/gen-logo.py), so no image tool is needed to build.
        let ico_path = dir
            .join("..")
            .join("assets")
            .join("logo")
            .join("tangram.ico");
        println!("cargo:rerun-if-changed={}", ico_path.display());
        let ico = std::fs::read(&ico_path).ok();
        if ico.is_none() {
            println!(
                "cargo:warning=could not read the icon {}",
                ico_path.display()
            );
        }
        let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default()).join("app.res");
        if std::fs::write(&out, versioninfo::res_file(&info, ico.as_deref())).is_ok() {
            // The linker takes a compiled .res like an object file.
            println!("cargo:rustc-link-arg-bins={}", out.display());
        } else {
            println!("cargo:warning=could not write the resource file");
        }
    }
}
