#!/usr/bin/env bash
# Builds the remote helper (tangram-helper) on Linux for the static musl targets, size-optimised (Cargo
# profile "helper"), and puts each binary with its SHA-256 into <helper dir>/<triple>/. The Linux counterpart of
# scripts/build-helper.ps1; the output has the same layout, and the Linux build of the app (tangram-remote/build.rs)
# embeds the binaries from there.
#
# Linking uses Rust's bundled rust-lld (.cargo/config.toml); no C toolchain is needed, also not for aarch64.
# Build paths are remapped, so the binary contains neither the local user/registry path nor depends on it.
#
# Usage:  bash scripts/build-helper.sh [<triple> ...]
#         from Windows (WSL):  wsl -d Ubuntu-22.04 -- bash scripts/build-helper.sh
#   default targets: x86_64-unknown-linux-musl aarch64-unknown-linux-musl
#
# Environment:
#   TANGRAM_HELPER_DIR  output folder; default: <checkout>/target/helper (where build.rs looks without the variable).
#   CARGO_TARGET_DIR    build folder; default as in scripts/check-linux.sh ($HOME/target/<name>-<path hash>).
#
# The musl targets are added with rustup (the only download, from the official Rust servers) if missing.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

RUST_VERSION="$(sed -n 's/^channel *= *"\([0-9][0-9.]*\).*/\1/p' rust-toolchain.toml | head -n 1)"
if [ -z "$RUST_VERSION" ]; then
    echo "build-helper.sh: no channel version in rust-toolchain.toml" >&2
    exit 1
fi
export RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-${RUST_VERSION}-x86_64-unknown-linux-gnu}"
if [ -f "$HOME/.cargo/env" ]; then
    # shellcheck disable=SC1091
    . "$HOME/.cargo/env"
fi
if ! command -v cargo >/dev/null 2>&1 || ! command -v rustup >/dev/null 2>&1; then
    echo "build-helper.sh: cargo/rustup not found; run scripts/linux-setup.sh first" >&2
    exit 1
fi

if [ -z "${CARGO_TARGET_DIR:-}" ]; then
    hash="$(printf '%s' "$root" | sha256sum | cut -c1-8)"
    export CARGO_TARGET_DIR="$HOME/target/$(basename "$root")-$hash"
fi
helper_dir="${TANGRAM_HELPER_DIR:-$root/target/helper}"

if [ "$#" -gt 0 ]; then
    targets=("$@")
else
    targets=(x86_64-unknown-linux-musl aarch64-unknown-linux-musl)
fi

# Remap absolute source paths (panic locations) to neutral prefixes. Separator 0x1f: paths may contain spaces.
registry="${CARGO_HOME:-$HOME/.cargo}/registry/src"
sep="$(printf '\037')"
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=${registry}=registry${sep}--remap-path-prefix=${root}=tangram"

failed=0
for t in "${targets[@]}"; do
    if ! rustup target list --toolchain "$RUSTUP_TOOLCHAIN" --installed | grep -qx "$t"; then
        echo "==> adding the rustup target $t"
        rustup target add --toolchain "$RUSTUP_TOOLCHAIN" "$t"
    fi
    echo "==> tangram-helper for $t"
    if ! cargo build --locked --profile helper -p tangram-helper --target "$t"; then
        echo "FAILED: build for $t" >&2
        failed=1
        continue
    fi
    bin="$CARGO_TARGET_DIR/$t/helper/tangram-helper"
    out="$helper_dir/$t"
    mkdir -p "$out"
    cp -f "$bin" "$out/tangram-helper"
    # The format of `sha256sum -c` (the Windows script writes the same).
    (cd "$out" && sha256sum tangram-helper > tangram-helper.sha256)
    size="$(stat -c %s "$out/tangram-helper")"
    echo "$t: $size bytes, sha256 $(cut -d' ' -f1 "$out/tangram-helper.sha256")"
done

if [ "$failed" -ne 0 ]; then
    exit 1
fi
echo "Helper binaries in $helper_dir."
