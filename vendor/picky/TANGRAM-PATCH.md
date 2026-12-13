# tangram patch of picky 7.0.0-rc.26

This directory is the crates.io package `picky` 7.0.0-rc.26 (Devolutions/picky-rs, git `f99da8b`, path `picky`),
used by tangram instead of the registry version via `[patch.crates-io]` in the workspace `Cargo.toml`. Same scheme for `vendor/sspi` and `vendor/winscard`.
Removed: `.cargo-ok` (registry marker). Added: this file. Everything else is unchanged except the diff below.

## Why

`ironrdp-connector` 0.12 pins `picky = "=7.0.0-rc.26"`; picky, `sspi` 0.23.0 and `winscard` 0.4.0 pin
`rsa = "=0.10.0-rc.18"` (picky also `pkcs1 = "=0.8.0-rc.4"`). russh (0.65.4 via `ssh-key =0.7.0-rc.12`, since
2026-12-11 0.66.1 via `ssh-key =0.7.0-rc.13`) needs `rsa` 0.10 final, and Cargo allows only one rsa-0.10 version per
graph: with the registry crates it resolved the conflict by downgrading russh 0.65.4 to 0.65.1 (which lacks a
key-exchange security fix, host-key algorithm check); with russh 0.66 it cannot resolve at all (checked
2026-12-11: "failed to select a version for `pkcs1`"). The patched copies accept the final `rsa` 0.10.0 /
`pkcs1` 0.8.0, so the workspace keeps the newest russh and has a single `rsa`.

Upstream status 2026-12-11: picky 7.0.0-rc.31 and sspi 0.24.0 already depend on `rsa` 0.10 final, but
the newest `ironrdp-connector` (0.12.0, also used by `ironrdp-session` 0.14) still pins `picky =7.0.0-rc.26` and
`sspi` 0.23, so the patches stay until an IronRDP release moves to them.

## What

1. `Cargo.toml` (the normalized manifest; `Cargo.toml.orig` is left as published):
   - `[dependencies.pkcs1]` `=0.8.0-rc.4` → `0.8`
   - `[dependencies.rsa]` `=0.10.0-rc.18` → `0.10`, features `["std"]` → `["std", "pkcs1v15"]`
     (rsa 0.10.0 put `rsa::pkcs1v15`, `Pkcs1v15Sign`, `Pkcs1v15Encrypt` behind the new opt-in `pkcs1v15` feature).
   - new `[lints.rust]` `deprecated = "allow"`, `unused_imports = "allow"`: rsa 0.10.0 deprecates the names
     `RsaPrivateKey`/`RsaPublicKey` and `RsaPublicKey::new_with_max_size` (they still work), and one
     `SignatureEncoding as _` import in `src/signature.rs` is unused with some feature sets. Path dependencies are
     not cap-linted, so without this every workspace build prints ~20 warnings.
2. `src/key/mod.rs`, `PrivateKey::generate_rsa`: rsa 0.10.0 returns `primes()` as `&[Odd<BoxedUint>]`; they are
   converted to `Vec<BoxedUint>` for `from_rsa_components` (marked `TANGRAM-PATCH`).

```diff
-        Self::from_rsa_components(modulus, public_exponent, private_exponent, key.primes())
+        // TANGRAM-PATCH: rsa 0.10.0 returns the primes as `Odd<BoxedUint>`.
+        let primes: Vec<BoxedUint> = key.primes().iter().map(|p| p.as_ref().clone()).collect();
+        Self::from_rsa_components(modulus, public_exponent, private_exponent, &primes)
```

Behaviour notes (rsa rc.18 → 0.10.0): stricter key checks (1024-bit minimum
for generation and default public-key decoding), PKCS#1 v1.5 decryption with implicit rejection, blinding with the
system RNG. tangram uses CredSSP with NTLM only: no RSA operation of picky/sspi/winscard runs there
(RSA is only used for smart cards, PKU2U/PKINIT, JOSE/SSH/X.509 signing).

Not changed (latent): the optional `argon2 =0.6.0-rc.8` and `blake2 =0.11.0-rc.6` pins. They are inactive (no
feature in the graph enables them); enabling picky's `putty` feature would conflict with russh's `argon2` 0.6.0
/ `blake2` 0.11.0 the same way and then needs the same treatment.

## Updating

Whenever IronRDP is updated: check which picky version `ironrdp-connector` pins (`cargo tree -i picky`). If it
changes, Cargo fails or warns "patch was not used". Then copy the new published package unchanged to
`vendor/picky/` (own commit; drop `.cargo-ok`), re-apply the changes above (the compiler shows where), and check:
`cargo tree -i russh` (must stay the newest 0.66.x), `cargo tree -i rsa` (one version), `scripts\check.ps1`, the
ignored xrdp tests of `tangram-rdp`. Once upstream picky/sspi/winscard depend on `rsa` 0.10 final, drop the
`[patch.crates-io]` entries and `vendor/{picky,sspi,winscard}`.
