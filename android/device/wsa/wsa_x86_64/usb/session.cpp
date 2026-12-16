// SPDX-License-Identifier: Apache-2.0
#include "session.h"

#include <arpa/inet.h>
#include <fcntl.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

namespace wsa::usb {
namespace {

constexpr unsigned kDevice = 0x00010001;  // One logical device, not the Windows bus address.

int64_t Millis() {
  timespec now{};
  clock_gettime(CLOCK_MONOTONIC, &now);
  return int64_t{now.tv_sec} * 1000 + now.tv_nsec / 1000000;
}

// WSU1, device ID, Linux USB speed and a reserved zero, all network byte order.
// Bound the whole preface, not each read. Leave the socket blocking for VHCI.
unsigned ReadRequest(int stream) {
  uint32_t words[4]{};
  const int64_t deadline = Millis() + 3000;
  size_t received = 0;
  while (received < sizeof words) {
    pollfd pfd{stream, POLLIN, 0};
    const int64_t left = deadline - Millis();
    if (left <= 0 || poll(&pfd, 1, static_cast<int>(left)) != 1) return 0;
    const ssize_t n = recv(stream, reinterpret_cast<char*>(words) + received, sizeof words - received, MSG_DONTWAIT);
    if (n <= 0) return 0;
    received += n;
  }
  if (memcmp(words, "WSU1", 4) || ntohl(words[1]) != kDevice || words[3] != 0) return 0;
  const unsigned speed = ntohl(words[2]);
  return speed == 2 || speed == 3 || speed == 5 ? speed : 0;
}

// The paired kernel has one controller with eight ports on each root hub.
// Refuse a second device even while the first one is still enumerating or disconnecting.
int FreePort(const char* path, unsigned speed) {
  FILE* f = fopen(path, "re");
  if (!f) return -1;
  char row[128];
  bool idle = fgets(row, sizeof row, f) && !strncmp(row, "hub port sta ", 13);
  for (unsigned i = 0; idle && i < 16; ++i) {
    char hub[3];
    unsigned port, state;
    idle = fgets(row, sizeof row, f) && strchr(row, '\n') &&
           sscanf(row, "%2s %4u %3u", hub, &port, &state) == 3 &&
           !strcmp(hub, i < 8 ? "hs" : "ss") && port == i && state == 4;  // VDEV_ST_NULL
  }
  idle = idle && fgetc(f) == EOF && !ferror(f);
  fclose(f);
  if (!idle) return -1;
  return speed == 5 ? 8 : 0;
}

}  // namespace

bool Import(int stream, const char* statusPath, const char* attachPath) {
  const unsigned speed = ReadRequest(stream);
  const int port = speed ? FreePort(statusPath, speed) : -1;
  const int ctl = port >= 0 ? open(attachPath, O_WRONLY | O_CLOEXEC | O_NOFOLLOW) : -1;
  // Queue readiness BEFORE attach: the first kernel URB may be sent inside write().
  // Once ready, the stream is USB/IP only. A failed attach is signalled by EOF.
  const uint8_t reply = ctl < 0 ? 1 : 0;
  const bool sent = send(stream, &reply, 1, MSG_NOSIGNAL | MSG_DONTWAIT) == 1;
  if (ctl < 0) return false;
  char line[64];
  const int len = snprintf(line, sizeof line, "%d %d %u %u\n", port, stream, kDevice, speed);
  const bool attached = sent && len > 0 && len < static_cast<int>(sizeof line) && write(ctl, line, len) == len;
  close(ctl);
  return attached;
}

}  // namespace wsa::usb
