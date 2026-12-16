// SPDX-License-Identifier: Apache-2.0
#define LOG_TAG "wsa-usb"
#include "session.h"

#include <errno.h>
#include <sys/socket.h>
#include <linux/vm_sockets.h>
#include <android/log.h>
#include <string.h>
#include <unistd.h>

int main() {
  const int listener = socket(AF_VSOCK, SOCK_STREAM | SOCK_CLOEXEC, 0);
  sockaddr_vm addr{};
  addr.svm_family = AF_VSOCK;
  addr.svm_cid = VMADDR_CID_ANY;
  addr.svm_port = wsa::usb::kPort;
  if (listener < 0 || bind(listener, reinterpret_cast<sockaddr*>(&addr), sizeof addr) != 0 ||
      listen(listener, 1) != 0) {
    __android_log_print(ANDROID_LOG_ERROR, LOG_TAG, "Cannot listen on WSUB: %s", strerror(errno));
    return 1;
  }
  for (;;) {
    sockaddr_vm peer{};
    socklen_t size = sizeof peer;
    const int fd = TEMP_FAILURE_RETRY(accept4(listener, reinterpret_cast<sockaddr*>(&peer), &size, SOCK_CLOEXEC));
    if (fd < 0) {
      if (errno == ECONNABORTED) continue;
      __android_log_print(ANDROID_LOG_ERROR, LOG_TAG, "Cannot accept on WSUB: %s", strerror(errno));
      return 1;
    }
    if (size == sizeof peer && peer.svm_family == AF_VSOCK && peer.svm_cid == VMADDR_CID_HOST) {
      if (!wsa::usb::Import(fd, "/sys/devices/platform/vhci_hcd.0/status",
                           "/sys/devices/platform/vhci_hcd.0/attach")) {
        __android_log_print(ANDROID_LOG_WARN, LOG_TAG, "USB import refused or interrupted");
      }
    }
    // Do not shutdown(): the kernel owns the connected socket until the host disconnects.
    close(fd);
  }
}
