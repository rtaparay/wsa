// SPDX-License-Identifier: Apache-2.0
// Standalone host test; no device nodes, vsock, elevated rights or running Android required.
#include "session.h"

#include <arpa/inet.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

namespace {

#define CHECK(expr) do { if (!(expr)) { fprintf(stderr, "Failed at line %d: %s\n", __LINE__, #expr); exit(1); } } while (0)

void Check(unsigned speed, int expectedPort, int busy = -1, int count = 16,
           unsigned device = 65537, unsigned reserved = 0, size_t bytes = 16,
           const char* magic = "WSU1", bool failedWrite = false) {
  char status[] = "/tmp/wsa-status-XXXXXX", attach[] = "/tmp/wsa-attach-XXXXXX";
  FILE* f = fdopen(mkstemp(status), "w");
  CHECK(f);
  fprintf(f, "hub port sta spd dev      sockfd local_busid\n");
  for (int i = 0; i < count; ++i)
    fprintf(f, "%s  %04d %03d 000 00000000 000000 0-0\n", i < 8 ? "hs" : "ss", i, i == busy ? 5 : 4);
  CHECK(!fclose(f));
  int control = mkstemp(attach);
  CHECK(control >= 0);
  int pair[2];
  CHECK(!socketpair(AF_UNIX, SOCK_STREAM, 0, pair));
  uint32_t request[4] = {0, htonl(device), htonl(speed), htonl(reserved)};
  memcpy(request, magic, 4);
  CHECK(write(pair[0], request, bytes) == static_cast<ssize_t>(bytes));
  if (bytes == sizeof request) CHECK(write(pair[0], "data", 4) == 4);
  CHECK(!shutdown(pair[0], SHUT_WR));
  CHECK(wsa::usb::Import(pair[1], status, failedWrite ? "/dev/full" : attach) == (expectedPort >= 0 && !failedWrite));
  uint8_t reply;
  CHECK(read(pair[0], &reply, 1) == 1 && reply == (expectedPort >= 0 ? 0 : 1));
  if (bytes == sizeof request) {
    char untouched[4];
    CHECK(read(pair[1], untouched, 4) == 4 && !memcmp(untouched, "data", 4));
  }
  close(pair[1]);
  CHECK(read(pair[0], &reply, 1) == 0);
  close(pair[0]);
  char cmd[64]{}, expected[64]{};
  if (expectedPort >= 0 && !failedWrite)
    snprintf(expected, sizeof expected, "%d %d 65537 %u\n", expectedPort, pair[1], speed);
  CHECK(read(control, cmd, sizeof cmd) == static_cast<ssize_t>(strlen(expected)) && !strcmp(cmd, expected));
  close(control);
  unlink(attach);
  unlink(status);
}

}  // namespace

int main() {
  Check(2, 0);
  Check(3, 0);
  Check(5, 8);
  for (unsigned speed = 0; speed <= 7; ++speed)
    if (speed != 2 && speed != 3 && speed != 5) Check(speed, -1);
  Check(2, -1, 15);
  Check(5, -1, 0);
  Check(2, -1, -1, 15);
  Check(2, -1, -1, 17);
  Check(2, -1, -1, 16, 1);
  Check(2, -1, -1, 16, 65537, 1);
  Check(2, -1, -1, 16, 65537, 0, 16, "WSU2");
  for (size_t n = 0; n < 16; ++n) Check(2, -1, -1, 16, 65537, 0, n);
  Check(3, 0, -1, 16, 65537, 0, 16, "WSU1", true);
  puts("WSUB import tests passed");
}
