// WSA-Next © 2026 Marek Wesołowski - wesmar
// The Windows proxy bridge between WSA-Rust.exe (src/proxy) and wsa-proxy (D#112). Kept in step with
// src/proxy/Protocol.h.
//
// Control, vsock port "WSPX" (the host connects while Windows uses a proxy): frames of a Header and
// `length` bytes. The host sends kConfig (a Config) at once and whenever the proxy comes or goes;
// wsa-proxy asks for every connection an app makes to its local port with kOpen (a 32-bit id).
// Data, vsock port "WSPD": for each kOpen the host connects to the proxy Windows uses and then here,
// sends a DataHello with the same id, and from then on the connection carries the app's bytes both
// ways. A host that cannot reach the proxy closes the data connection after the hello.
#pragma once
#include <stdint.h>

namespace wsa::proxy {

inline constexpr uint32_t kControlPort = 0x57535058;  // "WSPX"
inline constexpr uint32_t kDataPort = 0x57535044;     // "WSPD"
inline constexpr uint32_t kMagic = 0x58505357;        // "WSPX" as bytes on the wire
inline constexpr uint32_t kDataMagic = 0x44505357;    // "WSPD" as bytes on the wire
inline constexpr uint16_t kVersion = 1;
inline constexpr uint32_t kMaxPayload = 64;
// The port on 127.0.0.1 that becomes Android's global proxy (sys.wsa.proxy).
inline constexpr uint16_t kLocalPort = 41080;

enum Type : uint16_t { kConfig = 1, kOpen = 2 };

struct Header {
  uint32_t magic;
  uint16_t type;
  uint16_t version;
  uint32_t length;  // bytes after the header
};
static_assert(sizeof(Header) == 12, "Header is 12 bytes on the wire");

struct Config {
  uint8_t enabled;  // 1: Windows uses a proxy the host can hand connections to
  uint8_t reserved[3];
};
static_assert(sizeof(Config) == 4, "Config is 4 bytes on the wire");

struct DataHello {
  uint32_t magic;  // kDataMagic
  uint32_t id;     // from kOpen
};
static_assert(sizeof(DataHello) == 8, "DataHello is 8 bytes on the wire");

}  // namespace wsa::proxy
