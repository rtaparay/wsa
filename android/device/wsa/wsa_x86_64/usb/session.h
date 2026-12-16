// SPDX-License-Identifier: Apache-2.0
#pragma once

namespace wsa::usb {

inline constexpr unsigned kPort = 0x57535542;  // "WSUB"

// Returns true only after VHCI has acquired its own reference to the stream.
// The caller closes its descriptor in either case.
bool Import(int stream, const char* statusPath, const char* attachPath);

}  // namespace wsa::usb
