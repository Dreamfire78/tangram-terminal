#!/usr/bin/env bash
# Prepares a Debian/Ubuntu system (tested: Ubuntu 22.04, also in WSL) for building, checking and running
# Tangram Terminal on Linux.
#
# Usage: bash scripts/linux-setup.sh
#
# - Installs the apt packages for building (C compiler for ring and friends, pkg-config) and the runtime
#   libraries the app loads at start (X11, Wayland, xkbcommon, EGL/GL, Vulkan loader, fontconfig) plus the
#   shells the tests start (bash, zsh), and what the secret store and SSH agent tests need (D-Bus, gnome-keyring,
#   OpenSSH client).
# - Installs rustup (if missing) and the pinned Rust toolchain with clippy and rustfmt, plus the musl targets of
#   the remote helper.
#
# Idempotent and without questions: a second run installs nothing and changes nothing. Needs sudo for apt
# (asks for the password if sudo does not run without one). Downloads only from the distribution's package
# mirrors and from the official rustup/Rust servers (https://sh.rustup.rs, https://static.rust-lang.org).
set -euo pipefail

# Keep in sync with the channel in rust-toolchain.toml (that file names the Windows host).
RUST_VERSION="1.100.0"
RUST_TOOLCHAIN="${RUST_VERSION}-x86_64-unknown-linux-gnu"

APT_PACKAGES=(
    # Build
    build-essential
    pkg-config
    curl
    ca-certificates
    git
    file
    # Runtime libraries winit/wgpu/arboard load (dlopen) when the app starts
    libxkbcommon0
    libxkbcommon-x11-0
    libwayland-client0
    libwayland-cursor0
    libwayland-egl1
    libx11-6
    libx11-xcb1
    libxcursor1
    libxrandr2
    libxi6
    libegl1
    libgl1
    libgles2
    libgl1-mesa-dri
    libvulkan1
    mesa-vulkan-drivers
    fontconfig
    fonts-dejavu-core
    # Shells the tests and the shell integration use
    bash
    zsh
    # Tests of the secret store and the SSH agent (scripts/test-secrets-linux.sh): a private D-Bus session,
    # a keyring with Secret Service, ssh-agent/ssh-add/ssh-keygen
    dbus
    gnome-keyring
    openssh-client
    # The file dialog (XDG desktop portal) for trying the program by hand; the tests bring their own stand-in
    # (scripts/test-portal-linux.sh needs only dbus)
    xdg-desktop-portal
    xdg-desktop-portal-gtk
)

log() { printf '==> %s\n' "$*"; }

if [ "$(uname -s)" != "Linux" ]; then
    echo "linux-setup.sh: this script is for Linux" >&2
    exit 1
fi
if ! command -v apt-get >/dev/null 2>&1 || ! command -v dpkg-query >/dev/null 2>&1; then
    echo "linux-setup.sh: needs apt-get/dpkg (Debian or Ubuntu)" >&2
    exit 1
fi

cd "$HOME"
SUDO=""
if [ "$(id -u)" -ne 0 ]; then
    SUDO="sudo"
fi

# --- apt packages: only call apt when something is missing (keeps a second run free of changes) ---
missing=()
for pkg in "${APT_PACKAGES[@]}"; do
    status="$(dpkg-query -W -f='${db:Status-Status}' "$pkg" 2>/dev/null || true)"
    if [ "$status" != "installed" ]; then
        missing+=("$pkg")
    fi
done
if [ "${#missing[@]}" -gt 0 ]; then
    log "installing apt packages: ${missing[*]}"
    $SUDO env DEBIAN_FRONTEND=noninteractive apt-get update -q
    $SUDO env DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends "${missing[@]}"
else
    log "apt packages: all present"
fi

# --- rustup ---
export PATH="$HOME/.cargo/bin:$PATH"
if ! command -v rustup >/dev/null 2>&1; then
    log "installing rustup (without a default toolchain)"
    tmp="$(mktemp -d)"
    trap 'rm -rf "$tmp"' EXIT
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs -o "$tmp/rustup-init.sh"
    sh "$tmp/rustup-init.sh" -y --default-toolchain none --profile minimal
else
    log "rustup: present ($(rustup --version 2>/dev/null | head -n 1))"
fi

# --- pinned toolchain ---
if rustup toolchain list | grep -q "^${RUST_TOOLCHAIN}"; then
    log "toolchain ${RUST_TOOLCHAIN}: present"
else
    log "installing toolchain ${RUST_TOOLCHAIN}"
    rustup toolchain install "$RUST_TOOLCHAIN" --profile minimal --no-self-update
fi
for comp in clippy rustfmt; do
    if rustup component list --toolchain "$RUST_TOOLCHAIN" --installed | grep -q "^${comp}"; then
        :
    else
        log "adding component ${comp}"
        rustup component add --toolchain "$RUST_TOOLCHAIN" "$comp"
    fi
done

# Static musl targets for the remote helper (scripts/build-helper.sh); linked with rust-lld, no C toolchain.
for tgt in x86_64-unknown-linux-musl aarch64-unknown-linux-musl; do
    if rustup target list --toolchain "$RUST_TOOLCHAIN" --installed | grep -qx "$tgt"; then
        :
    else
        log "adding target ${tgt}"
        rustup target add --toolchain "$RUST_TOOLCHAIN" "$tgt"
    fi
done

# A default toolchain only when there is none yet (an existing choice of the user stays).
if ! rustup default >/dev/null 2>&1; then
    log "setting ${RUST_TOOLCHAIN} as the default toolchain"
    rustup default "$RUST_TOOLCHAIN"
fi

log "done. Build and check with: bash scripts/check-linux.sh"
log "(rust-toolchain.toml names the Windows toolchain; Linux builds set RUSTUP_TOOLCHAIN=${RUST_TOOLCHAIN},"
log " check-linux.sh does that itself)"
