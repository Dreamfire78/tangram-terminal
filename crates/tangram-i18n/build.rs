//! Reads and checks the catalogs (`i18n/<lang>/<area>.txt`) and generates the accessor functions
//! (`$OUT_DIR/catalog.rs`). A broken catalog, a key or a placeholder missing in one language stops the build.

#[path = "src/catalog.rs"]
mod catalog;

use std::path::PathBuf;

fn main() {
    println!("cargo::rerun-if-changed=i18n");
    println!("cargo::rerun-if-changed=src/catalog.rs");
    let Some(manifest) = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from) else {
        println!("cargo::error=CARGO_MANIFEST_DIR is not set");
        return;
    };
    let Some(out) = std::env::var_os("OUT_DIR").map(PathBuf::from) else {
        println!("cargo::error=OUT_DIR is not set");
        return;
    };
    match catalog::load(&manifest.join("i18n")) {
        Ok(cats) => {
            if let Err(e) = std::fs::write(out.join("catalog.rs"), catalog::generate(&cats)) {
                println!("cargo::error=cannot write catalog.rs: {e}");
            }
        }
        Err(errors) => {
            for e in errors {
                println!("cargo::error=i18n catalog: {e}");
            }
        }
    }
}
