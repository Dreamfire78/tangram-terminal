#!/usr/bin/env bash
# Quality gate on Linux: formatting, clippy (warnings are errors) and all tests of the workspace.
# The Linux counterpart of scripts/check.ps1 (which stays the Windows gate and needs no Linux).
#
# Usage:  bash scripts/check-linux.sh [--fix]
#         from Windows (WSL):  wsl -d Ubuntu-22.04 -- bash scripts/check-linux.sh
# Set up the machine first with scripts/linux-setup.sh.
#
# Environment:
#   CARGO_TARGET_DIR   build folder; default: $HOME/target/<checkout name>-<path hash>, so each checkout (and
#                      worktree) has its own and a checkout on a Windows drive (/mnt/c/...) never shares
#                      or slows down the target/ folder of the Windows builds.
#   CARGO_BUILD_JOBS   parallel build jobs; default: half of the CPUs (the machine is shared).
#
# Not here (they need PowerShell, see check.ps1): the rename and internal-references guards and the
# third-party notices check. The i18n ratchet is a cargo test and runs below.
set -euo pipefail

fix=0
for arg in "$@"; do
    case "$arg" in
        --fix) fix=1 ;;
        *) echo "check-linux.sh: unknown argument: $arg" >&2; exit 2 ;;
    esac
done

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

# rust-toolchain.toml names the Windows (MSVC) toolchain; on Linux the pinned version of the GNU host is used.
RUST_VERSION="$(sed -n 's/^channel *= *"\([0-9][0-9.]*\).*/\1/p' rust-toolchain.toml | head -n 1)"
if [ -z "$RUST_VERSION" ]; then
    echo "check-linux.sh: no channel version in rust-toolchain.toml" >&2
    exit 1
fi
export RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-${RUST_VERSION}-x86_64-unknown-linux-gnu}"
if [ -f "$HOME/.cargo/env" ]; then
    # shellcheck disable=SC1091
    . "$HOME/.cargo/env"
fi
if ! command -v cargo >/dev/null 2>&1; then
    echo "check-linux.sh: cargo not found; run scripts/linux-setup.sh first" >&2
    exit 1
fi

if [ -z "${CARGO_TARGET_DIR:-}" ]; then
    hash="$(printf '%s' "$root" | sha256sum | cut -c1-8)"
    export CARGO_TARGET_DIR="$HOME/target/$(basename "$root")-$hash"
fi
cpus="$(nproc 2>/dev/null || echo 2)"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-$(( cpus > 1 ? cpus / 2 : 1 ))}"
# Tests start shells, PTYs and threads; the same limit keeps the machine responsive.
export RUST_TEST_THREADS="${RUST_TEST_THREADS:-$CARGO_BUILD_JOBS}"

echo "toolchain: $RUSTUP_TOOLCHAIN, target dir: $CARGO_TARGET_DIR, jobs: $CARGO_BUILD_JOBS"

step() {
    local name="$1"
    shift
    printf '==> %s\n' "$name"
    local start=$SECONDS
    if ! "$@"; then
        printf 'FAILED: %s\n' "$name" >&2
        exit 1
    fi
    printf '    (%ss)\n' "$(( SECONDS - start ))"
}

total_start=$SECONDS
if [ "$fix" -eq 1 ]; then
    step 'cargo fmt' cargo fmt --all
else
    step 'cargo fmt --check' cargo fmt --all --check
fi
step 'cargo clippy' cargo clippy --workspace --all-targets -- -D warnings
step 'cargo test' cargo test --workspace
# The patched copy of egui-wgpu is no workspace member: run its patch tests explicitly.
step 'vendored egui-wgpu patch tests' cargo test --offline -p egui-wgpu --lib tangram_patch

echo "All Linux checks passed ($(( SECONDS - total_start ))s)."
