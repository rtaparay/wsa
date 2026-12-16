// WSA-Next © 2026 Marek Wesołowski - wesmar
// Windows drives and folders in Android: what WSA-Rust on Windows (src/host/Folders.cpp) and
// wsa-folders say over vsock port "WSFD". Only the Windows host may connect (peer CID 2).
//
// The files themselves travel over 9P2000.L: WSA-Rust runs Windows' own Plan9 file server (the one
// WSL's drvfs uses) for WSA's VM on vsock port kPlan9Port, as the Windows user without administrator
// rights, and the kernel's 9p client mounts each share over a connection of its own (trans=fd).
//
// The host keeps one connection open while it shares anything; its end unmounts everything (a newer
// connection replaces an older one). Every message starts with a magic (uint32, little-endian):
// - Host -> Android, kListMagic: every share wanted now. A uint32 count, then per share its name in
//   the Plan9 server (the aname: letters, digits, '-', '_', '.') and its folder's name under
//   /sdcard/PC (UTF-8, no '/', not starting with '.'), each a uint16 length and the bytes. Shares no
//   longer listed are unmounted; new ones are mounted once Android's storage is ready.
// - Android -> Host, kResultMagic: one per share it tried to mount, the folder's name (uint16
//   length, UTF-8) and an int32: 0, or the errno of the failure.
#pragma once

#include <stdint.h>

namespace wsa::folders {

constexpr uint32_t kPort = 0x57534644;         // "WSFD"
constexpr uint32_t kPlan9Port = 0x57535039;    // "WSP9": Windows' Plan9 server for WSA's VM
constexpr uint32_t kListMagic = 0x53444C46;    // 'F','L','D','S'
constexpr uint32_t kResultMagic = 0x53455246;  // 'F','R','E','S'
constexpr uint32_t kMaxShares = 64;
constexpr uint32_t kMaxNameBytes = 1024;

}  // namespace wsa::folders
