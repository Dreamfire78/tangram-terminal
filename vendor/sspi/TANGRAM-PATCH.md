# tangram patch of sspi 0.23.0

This directory is the crates.io package `sspi` 0.23.0 (Devolutions/sspi-rs, git `b21f458`, repository root),
used by tangram instead of the registry version via `[patch.crates-io]` in the workspace `Cargo.toml`. Why: see `vendor/picky/TANGRAM-PATCH.md` (exact pin `rsa =0.10.0-rc.18` conflicts
with the final `rsa` 0.10 of russh 0.66).

0.23.0, not the newer 0.23.1: 0.23.1 pins `picky =7.0.0-rc.27`, while `ironrdp-connector` 0.12 pins
`picky =7.0.0-rc.26`; the patch must be the version Cargo resolves for IronRDP.

Removed: `.cargo-ok` (registry marker), `.github/` (upstream CI) and `.gitignore` (upstream's, would hide files in
this directory), `tools/` (upstream's separate C# / helper programs, not part of the crate build).
Added: this file. Everything else is unchanged except:

1. `Cargo.toml` (normalized manifest; `Cargo.toml.orig` is left as published):
   - `[dependencies.rsa]` `=0.10.0-rc.18` → `0.10`, plus `features = ["pkcs1v15"]` (rsa 0.10.0 put the PKCS#1
     v1.5 types behind this opt-in feature; used in `src/pku2u`).
   - `[target.'cfg(any(target_os = "macos", target_os = "ios"))'.dependencies.pkcs1]` `=0.8.0-rc.4` → `0.8`
     (Cargo.lock resolves all targets, so this pin would also conflict with `pkcs1` 0.8.0).

No source changes. Updating: as described in `vendor/picky/TANGRAM-PATCH.md` (keep sspi at the version built on the
picky version `ironrdp-connector` pins).
