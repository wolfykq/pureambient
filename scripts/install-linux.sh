#!/usr/bin/env bash
# Install Ambylight on Linux: daemon + CLI binaries, systemd user unit, udev
# rules.
#
# Usage:
#   scripts/install-linux.sh [--skip-build] [--no-udev]
#
# What it does:
#   1. builds the release daemon and CLI (unless --skip-build) and installs
#      them to ~/.local/bin/ambylight-daemon and ~/.local/bin/ambylight;
#   2. installs the user unit and enables it for the graphical session;
#   3. installs the udev rule for the ESP32-C6 bridge (requires sudo; skipped
#      with --no-udev — without it the port usually still works when the user
#      is in the `dialout` group).
#
# After a reboot everything starts with the desktop session: log in and the
# daemon connects to the bridge on its own.

set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
skip_build=0
install_udev=1

for arg in "$@"; do
    case "$arg" in
        --skip-build) skip_build=1 ;;
        --no-udev) install_udev=0 ;;
        *) echo "unknown argument: $arg" >&2; exit 2 ;;
    esac
done

bin_dir="$HOME/.local/bin"
unit_dir="$HOME/.config/systemd/user"

if [[ $skip_build -eq 0 ]]; then
    echo "==> building release binaries"
    cargo build --release -p ambylight-daemon -p ambylight-cli \
        --manifest-path "$repo_root/Cargo.toml"
fi

for bin in ambylight-daemon ambylight; do
    if [[ ! -x "$repo_root/target/release/$bin" ]]; then
        echo "error: target/release/$bin not found; build first or drop --skip-build" >&2
        exit 1
    fi
done

echo "==> installing $bin_dir/ambylight-daemon and $bin_dir/ambylight"
mkdir -p "$bin_dir"
install -m 0755 "$repo_root/target/release/ambylight-daemon" "$bin_dir/ambylight-daemon"
install -m 0755 "$repo_root/target/release/ambylight" "$bin_dir/ambylight"

echo "==> installing systemd user unit"
mkdir -p "$unit_dir"
install -m 0644 "$repo_root/scripts/systemd/ambylight.service" "$unit_dir/"
systemctl --user daemon-reload
systemctl --user enable ambylight.service
echo "    unit enabled; start it now with: systemctl --user start ambylight.service"

if [[ $install_udev -eq 1 ]]; then
    echo "==> installing udev rule (sudo required)"
    rule="$repo_root/scripts/udev/99-ambylight.rules"
    sudo cp "$rule" /etc/udev/rules.d/99-ambylight.rules
    sudo udevadm control --reload-rules
    sudo udevadm trigger --subsystem-match=tty
    echo "    udev rule installed"
else
    echo "==> skipping udev rule (--no-udev)"
fi

echo
echo "Done. The daemon starts automatically with the next graphical session."
echo "Check it with: ambylight status   (or: systemctl --user status ambylight)"
