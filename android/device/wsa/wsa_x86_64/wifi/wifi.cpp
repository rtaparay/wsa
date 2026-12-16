// WSA-Next © 2026 Marek Wesołowski - wesmar
// wsa-wifi: the Windows host's Wi-Fi for Android. WSA's VM has no Wi-Fi adapter, so Android's Wi-Fi
// stays disabled. WSA-Rust.exe reads Windows' Wi-Fi (WlanApi) and sends it here over vsock
// (protocol.h):
//  * the connection, published in sys.wsa.wifi.* for the Wi-Fi service (packages/modules/Wifi
//    patch 0001, WsaWifiBridge); sys.wsa.wifi.bridge is 1 while the host is connected;
//  * the access points of Windows' scans, kept here for the Wi-Fi service, which asks over
//    /dev/socket/wsa_wifi, one request per connection: kScan gets the last list (kScan + records),
//    kScanRequest has the host scan and is answered when the scan ends (kScan or kScanFailed, no
//    payload). Requests that arrive while a scan runs wait for the same one.
// Everything waits in one poll: nothing polls on a timer.

#define LOG_TAG "wsa-wifi"

#include <errno.h>
#include <poll.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>  // before linux/vm_sockets.h, which needs struct sockaddr
#include <sys/system_properties.h>
#include <unistd.h>

#include <linux/vm_sockets.h>

#include <string>
#include <vector>

#include "cutils/sockets.h"
#include "log/log.h"
#include "protocol.h"

namespace wsa::wifi {
namespace {

constexpr char kBridgeProperty[] = "sys.wsa.wifi.bridge";
constexpr char kSsidProperty[] = "sys.wsa.wifi.ssid";
constexpr char kInfoProperty[] = "sys.wsa.wifi.info";
constexpr char kSocketName[] = "wsa_wifi";

bool RecvAll(int fd, void* data, size_t size) {
  auto* p = static_cast<uint8_t*>(data);
  while (size) {
    const ssize_t n = TEMP_FAILURE_RETRY(recv(fd, p, size, 0));
    if (n <= 0) return false;
    p += n;
    size -= static_cast<size_t>(n);
  }
  return true;
}

bool SendAll(int fd, const void* data, size_t size) {
  auto* p = static_cast<const uint8_t*>(data);
  while (size) {
    const ssize_t n = TEMP_FAILURE_RETRY(send(fd, p, size, MSG_NOSIGNAL));
    if (n <= 0) return false;
    p += n;
    size -= static_cast<size_t>(n);
  }
  return true;
}

bool SendFrame(int fd, Type type, const void* data = nullptr, size_t size = 0) {
  const Header header{kMagic, type, kVersion, static_cast<uint32_t>(size)};
  return SendAll(fd, &header, sizeof header) && (size == 0 || SendAll(fd, data, size));
}

void SetProperty(const char* name, const std::string& value) {
  if (__system_property_set(name, value.c_str()) != 0) ALOGE("Cannot set %s", name);
}

// The connection, then the bridge flag, so that a reader that sees the flag finds the values.
bool Publish(const Connection& connection) {
  if (connection.ssidLength == 0 || connection.ssidLength > sizeof connection.ssid || connection.rssi < -127 ||
      connection.rssi > 0 || connection.frequency > 100000 || connection.linkMbps > 100000 || connection.standard > 16)
    return false;
  static constexpr char kHex[] = "0123456789abcdef";
  std::string ssid;
  for (size_t i = 0; i < connection.ssidLength; ++i) {
    ssid += kHex[connection.ssid[i] >> 4];
    ssid += kHex[connection.ssid[i] & 15];
  }
  char info[96];
  snprintf(info, sizeof info, "%02x:%02x:%02x:%02x:%02x:%02x,%d,%u,%u,%u", connection.bssid[0], connection.bssid[1],
           connection.bssid[2], connection.bssid[3], connection.bssid[4], connection.bssid[5], connection.rssi,
           connection.frequency, connection.linkMbps, connection.standard);
  SetProperty(kInfoProperty, info);
  SetProperty(kSsidProperty, ssid);
  SetProperty(kBridgeProperty, "1");
  return true;
}

// Bss records, each followed by its information elements, within the protocol's limits.
bool ValidScan(const std::vector<uint8_t>& payload) {
  size_t offset = 0;
  uint32_t count = 0;
  while (offset < payload.size()) {
    Bss bss;
    if (payload.size() - offset < sizeof bss || ++count > kMaxBss) return false;
    memcpy(&bss, payload.data() + offset, sizeof bss);
    offset += sizeof bss;
    if (bss.ssidLength > sizeof bss.ssid || bss.ieLength > kMaxIeLength || bss.rssi < -127 || bss.rssi > 0 ||
        bss.frequency > 100000 || payload.size() - offset < bss.ieLength)
      return false;
    offset += bss.ieLength;
  }
  return true;
}

struct Client {
  int fd;
  Header request;
  size_t received;  // bytes of `request`
  bool waiting;     // for the scan in progress
};

class Bridge {
 public:
  Bridge(int vsock, int local) : vsock_(vsock), local_(local) {}

  [[noreturn]] void Run() {
    for (;;) {
      std::vector<pollfd> fds = {{vsock_, POLLIN, 0}, {local_, POLLIN, 0}, {host_, POLLIN, 0}};
      for (const Client& client : clients_) fds.push_back({client.fd, POLLIN, 0});
      if (TEMP_FAILURE_RETRY(poll(fds.data(), fds.size(), -1)) < 0) continue;
      // Clients first: the host's frames below can answer and remove them.
      for (size_t i = fds.size(); i-- > 3;)
        if (fds[i].revents) OnClient(i - 3);
      if (host_ >= 0 && fds[2].revents && !OnHostFrame()) DropHost();
      if (fds[0].revents & POLLIN) AcceptHost();
      if (fds[1].revents & POLLIN) {
        const int fd = accept4(local_, nullptr, nullptr, SOCK_CLOEXEC);
        if (fd >= 0) clients_.push_back({fd, {}, 0, false});
      }
    }
  }

 private:
  void AcceptHost() {
    sockaddr_vm peer{};
    socklen_t size = sizeof peer;
    const int fd = accept4(vsock_, reinterpret_cast<sockaddr*>(&peer), &size, SOCK_CLOEXEC);
    if (fd < 0) return;
    if (peer.svm_cid != VMADDR_CID_HOST) {
      ALOGW("Connection from CID %u refused", peer.svm_cid);
      close(fd);
      return;
    }
    if (host_ >= 0) DropHost();  // a restarted host: the new connection wins
    host_ = fd;
    ALOGI("host connected");
  }

  void DropHost() {
    close(host_);
    host_ = -1;
    scan_.clear();
    AnswerWaiting(kScanFailed);
    SetProperty(kBridgeProperty, "0");
    ALOGI("host disconnected");
  }

  // False when the stream is out of step or closed.
  bool OnHostFrame() {
    Header header;
    if (!RecvAll(host_, &header, sizeof header)) return false;
    if (header.magic != kMagic || header.version != kVersion || header.length > kMaxPayload) {
      ALOGW("The host speaks another protocol (version %u)", static_cast<unsigned>(header.version));
      return false;
    }
    std::vector<uint8_t> payload(header.length);
    if (header.length && !RecvAll(host_, payload.data(), payload.size())) return false;
    switch (header.type) {
      case kConnection: {
        Connection connection;
        if (payload.size() != sizeof connection) return false;
        memcpy(&connection, payload.data(), sizeof connection);
        if (!Publish(connection)) ALOGW("Bad connection from the host, ignored");
        return true;
      }
      case kScan:
        if (!ValidScan(payload)) {
          ALOGW("Bad scan from the host, ignored");
          AnswerWaiting(kScanFailed);
          return true;
        }
        scan_ = std::move(payload);
        AnswerWaiting(kScan);
        return true;
      case kScanFailed:
        AnswerWaiting(kScanFailed);
        return true;
      default:
        return true;  // a newer host's frame
    }
  }

  void AnswerWaiting(Type answer) {
    scanning_ = false;
    for (size_t i = clients_.size(); i-- > 0;)
      if (clients_[i].waiting) {
        (void)SendFrame(clients_[i].fd, answer);
        Remove(i);
      }
  }

  void OnClient(size_t index) {
    Client& client = clients_[index];
    auto* bytes = reinterpret_cast<uint8_t*>(&client.request);
    const ssize_t n =
        TEMP_FAILURE_RETRY(recv(client.fd, bytes + client.received, sizeof client.request - client.received, MSG_DONTWAIT));
    if (n < 0 && errno == EAGAIN) return;
    if (n <= 0 || client.waiting) {  // gone, or more than one request
      Remove(index);
      return;
    }
    client.received += static_cast<size_t>(n);
    if (client.received < sizeof client.request) return;
    const Header& request = client.request;
    if (request.magic != kMagic || request.version != kVersion || request.length != 0) {
      Remove(index);
      return;
    }
    if (request.type == kScan) {
      (void)SendFrame(client.fd, kScan, scan_.data(), scan_.size());
      Remove(index);
    } else if (request.type == kScanRequest && host_ >= 0) {
      if (!scanning_) scanning_ = SendFrame(host_, kScanRequest);
      if (!scanning_) {  // the host went: DropHost follows when poll sees it
        (void)SendFrame(client.fd, kScanFailed);
        Remove(index);
        return;
      }
      client.waiting = true;
    } else {
      (void)SendFrame(client.fd, kScanFailed);
      Remove(index);
    }
  }

  void Remove(size_t index) {
    close(clients_[index].fd);
    clients_.erase(clients_.begin() + static_cast<std::ptrdiff_t>(index));
  }

  const int vsock_;
  const int local_;
  int host_ = -1;
  bool scanning_ = false;
  std::vector<uint8_t> scan_;
  std::vector<Client> clients_;
};

int Run() {
  const int local = android_get_control_socket(kSocketName);
  if (local < 0 || listen(local, 8) != 0) {
    ALOGE("No socket %s from init", kSocketName);
    return 1;
  }
  const int vsock = socket(AF_VSOCK, SOCK_STREAM | SOCK_CLOEXEC, 0);
  sockaddr_vm addr{};
  addr.svm_family = AF_VSOCK;
  addr.svm_cid = VMADDR_CID_ANY;
  addr.svm_port = kPort;
  if (vsock < 0 || bind(vsock, reinterpret_cast<sockaddr*>(&addr), sizeof addr) != 0 || listen(vsock, 1) != 0) {
    ALOGE("Cannot listen on vsock port 0x%x: %s", kPort, strerror(errno));
    return 1;
  }
  ALOGI("ready");
  Bridge(vsock, local).Run();
}

}  // namespace
}  // namespace wsa::wifi

int main() { return wsa::wifi::Run(); }
