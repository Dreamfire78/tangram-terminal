//! Compiles `syntaxes/*.sublime-syntax` (languages missing from syntect's default set) into a
//! binary syntax-set dump in `OUT_DIR`. The crate loads it with `dumps::from_uncompressed_data`
//! and needs no YAML parser at run time.

use std::error::Error;
use std::path::PathBuf;

use syntect::parsing::{SyntaxDefinition, SyntaxSetBuilder};

const SYNTAXES: &[&str] = &["toml", "powershell"];

fn main() -> Result<(), Box<dyn Error>> {
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?).join("syntaxes");
    println!("cargo::rerun-if-changed=syntaxes");

    let mut builder = SyntaxSetBuilder::new();
    for name in SYNTAXES {
        let path = dir.join(format!("{name}.sublime-syntax"));
        let source = std::fs::read_to_string(&path)?;
        // `true`: lines are fed to the parser including their trailing '\n'.
        let def = SyntaxDefinition::load_from_str(&source, true, Some(name))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        builder.add(def);
    }
    let set = builder.build();

    let out = PathBuf::from(std::env::var("OUT_DIR")?).join("custom-syntaxes.bin");
    syntect::dumps::dump_to_uncompressed_file(&set, out)?;
    Ok(())
}
