// WSA-Next © 2026 Marek Wesołowski - wesmar
// Android's storage as a drive in Windows: what WSA-Rust on Windows (src/host/Share.cpp) and
// wsa-smbd say over vsock port "WSSM". Only the Windows host may connect (peer CID 2).
//
// Every connection starts with a magic (uint32, little-endian):
// - kControlMagic, then the 16-byte NT hash of the share's password and the server SID's 12 bytes
//   (kServerSidSize; the three sub-authorities after S-1-5-21, derived on Windows apart from the password:
//   clients see the SID, and it must say nothing of the hash): the drive is on. The daemon starts
//   the kernel's SMB server the first time and answers kStarted or kNotStarted (a kernel without
//   ksmbd). The host keeps the connection open while the drive is on; its end turns the account off
//   (a newer control connection replaces an older one).
// - kDataMagic: one SMB connection of Windows, relayed both ways to the server on [::1]:445
//   until either side ends. Refused (closed) while no control connection is open.
#pragma once

#include <stdint.h>

namespace wsa::smb {

constexpr uint32_t kPort = 0x5753534D;          // "WSSM"
constexpr uint32_t kControlMagic = 0x43424D53;  // 'S','M','B','C'
constexpr uint32_t kDataMagic = 0x44424D53;     // 'S','M','B','D'
constexpr uint8_t kStarted = 'K';
constexpr uint8_t kNotStarted = 'E';
constexpr uint32_t kPasswordHashSize = 16;  // MD4 of the UTF-16LE password
constexpr uint32_t kServerSidSize = 12;

// The account Windows signs in with, and the share it maps.
constexpr char kAccount[] = "wsa-next";
constexpr char kShare[] = "Android";

}  // namespace wsa::smb
