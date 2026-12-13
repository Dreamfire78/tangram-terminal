# tangram patch of winscard 0.4.0

This directory is the crates.io package `winscard` 0.4.0 (Devolutions/sspi-rs, git `b21f458`, path
`crates/winscard`), used by tangram instead of the registry version via `[patch.crates-io]` in the workspace
`Cargo.toml`. Why: see `vendor/picky/TANGRAM-PATCH.md` (exact pin
`rsa =0.10.0-rc.18` conflicts with the final `rsa` 0.10 of russh 0.66). 0.4.0, not 0.4.1: 0.4.1 pins `picky =7.0.0-rc.27`.

Removed: `.cargo-ok` (registry marker). Added: this file, `LICENSE-MIT` and `LICENSE-APACHE` (the package ships
none; copied from the `sspi` 0.23.0 package, which is the root of the same repository at the same git commit,
license `MIT/Apache-2.0` in both manifests). Everything else is unchanged except:

1. `Cargo.toml` (normalized manifest; `Cargo.toml.orig` is left as published):
   - `[dependencies.rsa]` `=0.10.0-rc.18` → `0.10`, features `["hazmat"]` → `["hazmat", "pkcs1v15"]` (rsa 0.10.0
     put the PKCS#1 v1.5 types behind this opt-in feature; used in `src/scard.rs`).
   - `[lints.rust]` gains `deprecated = "allow"`: rsa 0.10.0 deprecates the `RsaPrivateKey`/`RsaPublicKey` names
     (still working); path dependencies are not cap-linted.

No source changes. Updating: as described in `vendor/picky/TANGRAM-PATCH.md`.
