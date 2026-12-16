// SPDX-License-Identifier: GPL-2.0-only
// PID 1 of a diskless test VM. Only a synthetic EP0 device and AF_VSOCK CID_LOCAL.
#include "session.h"

#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <glob.h>
#include <linux/vm_sockets.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/reboot.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <unistd.h>

#define CHECK(x) do { if (!(x)) { perror(#x); reboot(RB_POWER_OFF); _exit(1); } } while (0)

static void Load(const char* path) {
    const int fd = open(path, O_RDONLY);
    CHECK(fd >= 0);
    CHECK(syscall(SYS_finit_module, fd, "", 0) == 0);
    close(fd);
}

static bool Present(bool requireConfiguration) {
    glob_t paths{};
    const int result = glob("/sys/bus/usb/devices/*-*/bConfigurationValue", 0, nullptr, &paths);
    CHECK(result == 0 || result == GLOB_NOMATCH);
    bool found = false;
    if (result == 0) {
        for (size_t i = 0; i < paths.gl_pathc; ++i) {
            const int fd = open(paths.gl_pathv[i], O_RDONLY);
            char c;
            if (!requireConfiguration || (fd >= 0 && read(fd, &c, 1) == 1 && c == '1')) found = true;
            if (fd >= 0) close(fd);
        }
    }
    globfree(&paths);
    return found;
}

static void Send(int fd, const void* data, size_t size) {
    CHECK(send(fd, data, size, MSG_NOSIGNAL) == static_cast<ssize_t>(size));
}

int main() {
    if (getpid() != 1) return 2;
    CHECK(mount("sysfs", "/sys", "sysfs", 0, nullptr) == 0);
    Load("/usbip-core.ko");
    Load("/vhci-hcd.ko");
    CHECK(!Present(false));
    const int server = socket(AF_VSOCK, SOCK_STREAM, 0);
    sockaddr_vm addr{};
    addr.svm_family = AF_VSOCK;
    addr.svm_cid = VMADDR_CID_LOCAL;
    addr.svm_port = wsa::usb::kPort;
    CHECK(bind(server, reinterpret_cast<sockaddr*>(&addr), sizeof addr) == 0);
    CHECK(listen(server, 1) == 0);
    const int host = socket(AF_VSOCK, SOCK_STREAM, 0);
    CHECK(connect(host, reinterpret_cast<sockaddr*>(&addr), sizeof addr) == 0);
    const int guest = accept(server, nullptr, nullptr);
    CHECK(guest >= 0);
    close(server);
    const uint32_t request[]{htonl(0x57535531), htonl(65537), htonl(2), 0};
    Send(host, request, sizeof request);
    CHECK(wsa::usb::Import(guest, "/sys/devices/platform/vhci_hcd.0/status",
                          "/sys/devices/platform/vhci_hcd.0/attach"));
    close(guest);  // VHCI owns the only remaining reference on this side.
    unsigned char ack = 1;
    CHECK(recv(host, &ack, 1, 0) == 1 && !ack);

    static constexpr uint8_t device[]{18,1,0,2,0,0,0,64,0x34,0x12,0x78,0x56,0,1,0,0,0,1};
    static constexpr uint8_t config[]{9,2,18,0,1,1,0,128,25,9,4,0,0,0,255,0,0,0};
    bool configured = false;
    for (int i = 0; i < 32 && !configured; ++i) {
        pollfd wait{host, POLLIN, 0};
        CHECK(poll(&wait, 1, 3000) == 1);
        uint8_t urb[48];
        CHECK(recv(host, urb, sizeof urb, MSG_WAITALL) == sizeof urb);
        CHECK(urb[3] == 1 && urb[19] == 0);  // CMD_SUBMIT, endpoint zero.
        const uint8_t* bytes = nullptr;
        uint32_t status = htonl(-EPIPE);
        unsigned length = 0;
        if (urb[40] == 128 && urb[41] == 6 && (urb[43] == 1 || urb[43] == 2)) {
            bytes = urb[43] == 1 ? device : config;
            length = urb[46] + 256 * urb[47];
            if (length > 18) length = 18;
            status = 0;
        } else if (!urb[40] && (urb[41] == 5 || urb[41] == 9)) {
            status = 0;
            configured = urb[41] == 9 && urb[42] == 1;
        }
        memset(urb + 8, 0, sizeof urb - 8);
        urb[3] = 3;  // RET_SUBMIT; preserve sequence number.
        memcpy(urb + 20, &status, 4);
        urb[27] = length;
        Send(host, urb, sizeof urb);
        if (length) Send(host, bytes, length);
    }
    CHECK(configured);
    for (int i = 0; i < 100 && !Present(true); ++i) usleep(20000);
    CHECK(Present(true));
    close(host);
    for (int i = 0; i < 100 && Present(false); ++i) usleep(20000);
    CHECK(!Present(false));
    dprintf(1, "WSA_VSOCK_VHCI_OK\n");
    reboot(RB_POWER_OFF);
    return 0;
}
