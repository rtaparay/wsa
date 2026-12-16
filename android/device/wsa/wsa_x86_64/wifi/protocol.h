// WSA-Next © 2026 Marek Wesołowski - wesmar
// The Wi-Fi bridge between WSA-Rust.exe (src/wifi) and wsa-wifi, over vsock port "WSWF". Frames: a
// Header, then `length` bytes. The host sends the Wi-Fi connection Windows reports (kConnection: a
// Connection) whenever it changes, and the access points Windows knows after each scan (kScan: Bss
// records, each followed by its information elements) or kScanFailed. Android asks for a scan with
// kScanRequest (no payload). The Wi-Fi service talks to wsa-wifi over /dev/socket/wsa_wifi with the
// same headers (see wifi.cpp). Kept in step with src/wifi/Protocol.h.
#pragma once
#include <stdint.h>

namespace wsa::wifi {

inline constexpr uint32_t kPort = 0x57535746;   // "WSWF"
inline constexpr uint32_t kMagic = 0x46575357;  // "WSWF" as bytes on the wire
inline constexpr uint16_t kVersion = 2;
inline constexpr uint32_t kMaxBss = 256;
inline constexpr uint32_t kMaxIeLength = 4096;
inline constexpr uint32_t kMaxPayload = 1u << 20;

enum Type : uint16_t { kConnection = 1, kScan = 2, kScanRequest = 3, kScanFailed = 4 };

struct Header {
  uint32_t magic;
  uint16_t type;
  uint16_t version;
  uint32_t length;  // bytes after the header
};
static_assert(sizeof(Header) == 12, "Header is 12 bytes on the wire");

struct Connection {
  int32_t rssi;         // dBm
  uint32_t frequency;   // MHz
  uint32_t linkMbps;
  uint32_t standard;    // ScanResult.WIFI_STANDARD_*: 1 legacy, 4 11n, 5 11ac, 6 11ax, 7 11ad, 8 11be
  uint8_t ssidLength;   // 1..32
  uint8_t ssid[32];
  uint8_t bssid[6];
  uint8_t reserved;
};
static_assert(sizeof(Connection) == 56, "Connection is 56 bytes on the wire");

struct Bss {
  int32_t rssi;         // dBm
  uint32_t frequency;   // MHz
  uint32_t ageMs;       // since Windows last heard the access point
  uint16_t capability;  // the 802.11 capability information field
  uint16_t ieLength;    // information element bytes after this record, up to kMaxIeLength
  uint8_t bssid[6];
  uint8_t ssidLength;   // 0 (hidden) .. 32
  uint8_t reserved;
  uint8_t ssid[32];
};
static_assert(sizeof(Bss) == 56, "Bss is 56 bytes on the wire");

}  // namespace wsa::wifi
