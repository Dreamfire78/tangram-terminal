#!/usr/bin/env bash
# Builds the Linux program of Tangram Terminal (x64) for a download, like the Windows build: one file.
#
# Output (below --out, default dist/linux; dist/ is not in Git):
#   <version>/tangram                                 the program, stripped; the remote helpers (x64/arm64, musl)
#                                                     are embedded, and so are the licence notices and the icons
#   <version>/tangram-<version>-x86_64-linux.tar.gz   `tangram` (mode 755, the archive keeps the execute bit) and LICENSE
#   <version>/tangram-<version>-x86_64-linux.tar.gz.sha256   checksum of the archive (`sha256sum -c`)
#
# Nothing else is shipped: no libraries (X11, Wayland, GPU and D-Bus are loaded at run time from the system), no
# desktop file (the program writes its menu entry itself, on request in the settings).
#
# Usage:  bash scripts/build-linux.sh [--no-build] [--out <folder>]
#         from Windows (WSL):  wsl -d Ubuntu-22.04 -- bash scripts/build-linux.sh
#   --no-build   use the release binary already in the target folder (default: cargo build --release --locked)
#   --out        output base folder (default: dist/linux below the checkout)
#
# Build on Ubuntu 22.04 only (glibc 2.35 is the baseline of all supported systems): the script stops if the program
# needs a newer glibc symbol version than 2.35.
#
# The remote helpers must exist (scripts/build-helper.sh); TANGRAM_HELPER_DIR names another folder than
# <checkout>/target/helper. The build fails without them (TANGRAM_REQUIRE_HELPER=1).
# CARGO_TARGET_DIR: as in scripts/check-linux.sh ($HOME/target/<name>-<path hash>).
set -euo pipefail

do_build=1
out_base=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        --no-build) do_build=0 ;;
        --out)
            shift
            out_base="${1:?--out needs a folder}"
            ;;
        *) echo "build-linux.sh: unknown argument: $1" >&2; exit 2 ;;
    esac
    shift
done

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

# The highest glibc symbol version the program may need (Ubuntu 22.04, Fedora 36, Debian 12 and newer).
GLIBC_MAX="2.35"
# Libraries the program may link (everything else it loads at run time).
NEEDED_ALLOWED="libc.so.6 libm.so.6 libgcc_s.so.1 libdl.so.2 libpthread.so.0 librt.so.1 ld-linux-x86-64.so.2"

fail() {
    echo "build-linux.sh: $*" >&2
    exit 1
}

RUST_VERSION="$(sed -n 's/^channel *= *"\([0-9][0-9.]*\).*/\1/p' rust-toolchain.toml | head -n 1)"
[ -n "$RUST_VERSION" ] || fail "no channel version in rust-toolchain.toml"
export RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-${RUST_VERSION}-x86_64-unknown-linux-gnu}"
if [ -f "$HOME/.cargo/env" ]; then
    # shellcheck disable=SC1091
    . "$HOME/.cargo/env"
fi
command -v cargo >/dev/null 2>&1 || fail "cargo not found; run scripts/linux-setup.sh first"
for tool in objdump readelf strip tar; do
    command -v "$tool" >/dev/null 2>&1 || fail "$tool not found (package binutils / tar)"
done

if [ -z "${CARGO_TARGET_DIR:-}" ]; then
    hash="$(printf '%s' "$root" | sha256sum | cut -c1-8)"
    export CARGO_TARGET_DIR="$HOME/target/$(basename "$root")-$hash"
fi
helper_dir="${TANGRAM_HELPER_DIR:-$root/target/helper}"
for triple in x86_64-unknown-linux-musl aarch64-unknown-linux-musl; do
    [ -f "$helper_dir/$triple/tangram-helper" ] || fail "helper for $triple missing in $helper_dir (run scripts/build-helper.sh)"
done
export TANGRAM_HELPER_DIR="$helper_dir" TANGRAM_REQUIRE_HELPER=1

version="$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -n 1)"
[ -n "$version" ] || fail "no version in Cargo.toml"

if [ "$do_build" -eq 1 ]; then
    echo "==> cargo build --release -p tangram"
    cargo build --release --locked -p tangram
fi
bin="$CARGO_TARGET_DIR/release/tangram"
[ -f "$bin" ] || fail "release binary not found: $bin"

# --- glibc baseline ---
highest="$(objdump -T "$bin" | grep -o 'GLIBC_[0-9][0-9.]*' | sed 's/^GLIBC_//' | sort -uV | tail -n 1)"
[ -n "$highest" ] || fail "no GLIBC symbol versions found in $bin"
top="$(printf '%s\n%s\n' "$highest" "$GLIBC_MAX" | sort -V | tail -n 1)"
if [ "$top" != "$GLIBC_MAX" ]; then
    fail "the program needs GLIBC_$highest, newer than the baseline GLIBC_$GLIBC_MAX; build on Ubuntu 22.04"
fi
echo "glibc baseline ok: highest symbol version GLIBC_$highest (limit $GLIBC_MAX)"
for lib in $(readelf -d "$bin" | sed -n 's/.*Shared library: \[\(.*\)\]/\1/p'); do
    case " $NEEDED_ALLOWED " in
        *" $lib "*) ;;
        *) echo "warning: unexpected NEEDED library $lib (nothing is shipped with the program)" >&2 ;;
    esac
done

# --- program and archive ---
out_base="${out_base:-$root/dist/linux}"
out="$out_base/$version"
mkdir -p "$out"
program="$out/tangram"
rm -f "$program"
cp "$bin" "$program"
strip --strip-unneeded "$program"
# The checkout on a Windows drive hands out 755 to everything; the archive sets the mode itself.
chmod 755 "$program"
echo "Program: $program ($(stat -c %s "$program") bytes)"

# The licence text travels with the program (GPL-3.0; the program shows only the licence name and the
# third-party notices): `tangram` (755) and `LICENSE` (644), modes set by tar (see above).
cp "$root/LICENSE" "$out/LICENSE"
tarball="$out/tangram-$version-x86_64-linux.tar.gz"
plain="${tarball%.gz}"
rm -f "$tarball" "$plain"
tar --owner=0 --group=0 --numeric-owner --mode=0755 -C "$out" -cf "$plain" tangram
tar --owner=0 --group=0 --numeric-owner --mode=0644 -C "$out" -rf "$plain" LICENSE
gzip -9 -n "$plain"
entries="$(tar -tzf "$tarball" | paste -sd ' ')"
[ "$entries" = "tangram LICENSE" ] || fail "unexpected archive content: $entries"
echo "Archive: $tarball ($(stat -c %s "$tarball") bytes)"
# Checksum next to the archive, in the format of `sha256sum -c` (published with every release, SC-08).
(cd "$(dirname "$tarball")" && sha256sum "$(basename "$tarball")" > "$(basename "$tarball").sha256")
echo "Checksum: $tarball.sha256 ($(cut -d' ' -f1 "$tarball.sha256"))"
