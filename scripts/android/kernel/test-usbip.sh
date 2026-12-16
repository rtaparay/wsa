#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Diskless x86_64 guest. No Windows host, network device or USB hardware.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
guest=$here/../../../android/device/wsa/wsa_x86_64/usb
pair=$(realpath "${1:?pass the x64 wsa-rust kernel output directory}"); shift
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/sys"
g++ -std=c++17 -static -O2 -Wall -Wextra -Werror -I"$guest" \
    "$here/usbip-test.cpp" "$guest/session.cpp" -o "$tmp/init"
cp "$pair"/{usbip-core,vhci-hcd}.ko "$tmp/"
(cd "$tmp" && printf '%s\n' init sys usbip-core.ko vhci-hcd.ko | cpio -o -H newc --owner=0:0) > "$tmp/ramfs"
timeout 60 qemu-system-x86_64 -accel tcg -cpu max -m 1024 -smp 2 -nodefaults \
    -display none -serial stdio -no-reboot -nic none -kernel "$pair/kernel" -initrd "$tmp/ramfs" \
    -append 'console=ttyS0 rdinit=/init panic=1 loglevel=6' "$@" </dev/null | tee "$tmp/log"
grep -q '^WSA_VSOCK_VHCI_OK' "$tmp/log"
