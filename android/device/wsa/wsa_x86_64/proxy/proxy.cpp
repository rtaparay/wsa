// WSA-Next © 2026 Marek Wesołowski - wesmar
// wsa-proxy: the proxy Windows uses, for Android (D#112). While Windows uses a proxy, WSA-Rust.exe
// keeps a control connection here over vsock (protocol.h). wsa-proxy listens on
// 127.0.0.1:kLocalPort and publishes that port in sys.wsa.proxy, which WSA-Rust's service in
// system_server (org.wsanext.server.WindowsProxy) makes Android's global proxy. Each connection an
// app makes to the port goes to the host: wsa-proxy asks for it on the control connection (kOpen),
// the host connects to the proxy Windows uses and back to wsa-proxy's data port with the same id,
// and the two connections are joined. The proxy is reached the way Windows reaches it, whatever
// WSA's network mode, also when it listens on Windows' own 127.0.0.1 only (Clash, v2rayN...).
// Listeners, the control connection and new data connections share one poll; every joined pair has
// a thread of its own. Nothing polls on a timer.

#define LOG_TAG "wsa-proxy"

#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <poll.h>
#include <stddef.h>
#include <string.h>
#include <sys/socket.h>  // before linux/vm_sockets.h, which needs struct sockaddr
#include <sys/system_properties.h>
#include <unistd.h>

#include <linux/vm_sockets.h>

#include <map>
#include <memory>
#include <string>
#include <thread>
#include <vector>

#include "log/log.h"
#include "protocol.h"

namespace wsa::proxy {
namespace {

constexpr char kProperty[] = "sys.wsa.proxy";
constexpr size_t kBufferSize = 64 * 1024;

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

void Publish(bool enabled) {
  const std::string value = enabled ? std::to_string(kLocalPort) : "0";
  if (__system_property_set(kProperty, value.c_str()) != 0) ALOGE("Cannot set %s", kProperty);
}

bool SetNonBlocking(int fd) {
  const int flags = fcntl(fd, F_GETFL);
  return flags >= 0 && fcntl(fd, F_SETFL, flags | O_NONBLOCK) == 0;
}

// One direction of a joined pair: what was read from `from` and not yet written to `to`.
struct Direction {
  int from;
  int to;
  std::unique_ptr<char[]> buffer = std::make_unique<char[]>(kBufferSize);
  size_t start = 0, end = 0;
  bool eof = false;   // `from` ended
  bool done = false;  // ended, everything written, the end passed on
};

// Copies both ways until both directions end. Non-blocking, so that neither direction waits for
// the other; the end of one direction is passed on as a half close (shutdown for writing).
void Join(int app, int host) {
  std::thread([app, host] {
    Direction up{app, host}, down{host, app};
    bool failed = !SetNonBlocking(app) || !SetNonBlocking(host);
    while (!failed && !(up.done && down.done)) {
      // Read only into an empty buffer, write only what is pending.
      short appEvents = 0, hostEvents = 0;
      if (!up.eof && up.end == 0) appEvents |= POLLIN;
      if (!down.eof && down.end == 0) hostEvents |= POLLIN;
      if (up.end > up.start) hostEvents |= POLLOUT;
      if (down.end > down.start) appEvents |= POLLOUT;
      pollfd fds[2] = {{appEvents ? app : -1, appEvents, 0}, {hostEvents ? host : -1, hostEvents, 0}};
      if (TEMP_FAILURE_RETRY(poll(fds, 2, -1)) < 0) break;
      for (Direction* d : {&up, &down}) {
        const short readable = d->from == app ? fds[0].revents : fds[1].revents;
        const short writable = d->to == app ? fds[0].revents : fds[1].revents;
        if (!d->eof && d->end == 0 && (readable & (POLLIN | POLLHUP | POLLERR))) {
          const ssize_t n = TEMP_FAILURE_RETRY(recv(d->from, d->buffer.get(), kBufferSize, MSG_DONTWAIT));
          if (n > 0) {
            d->start = 0;
            d->end = static_cast<size_t>(n);
          } else if (n == 0) {
            d->eof = true;
          } else if (errno != EAGAIN) {
            failed = true;
            break;
          }
        }
        if (d->end > d->start && (writable & (POLLOUT | POLLHUP | POLLERR))) {
          const ssize_t n = TEMP_FAILURE_RETRY(send(d->to, d->buffer.get() + d->start, d->end - d->start, MSG_DONTWAIT | MSG_NOSIGNAL));
          if (n > 0) {
            d->start += static_cast<size_t>(n);
            if (d->start == d->end) d->start = d->end = 0;
          } else if (n < 0 && errno != EAGAIN) {
            failed = true;
            break;
          }
        }
        if (d->eof && d->end == 0 && !d->done) {
          shutdown(d->to, SHUT_WR);
          d->done = true;
        }
      }
    }
    close(app);
    close(host);
  }).detach();
}

int ListenVsock(uint32_t port) {
  const int fd = socket(AF_VSOCK, SOCK_STREAM | SOCK_CLOEXEC, 0);
  sockaddr_vm addr{};
  addr.svm_family = AF_VSOCK;
  addr.svm_cid = VMADDR_CID_ANY;
  addr.svm_port = port;
  if (fd < 0 || bind(fd, reinterpret_cast<sockaddr*>(&addr), sizeof addr) != 0 || listen(fd, 64) != 0) {
    ALOGE("Cannot listen on vsock port 0x%x: %s", port, strerror(errno));
    if (fd >= 0) close(fd);
    return -1;
  }
  return fd;
}

int ListenLocal() {
  const int fd = socket(AF_INET, SOCK_STREAM | SOCK_CLOEXEC, 0);
  const int on = 1;
  sockaddr_in addr{};
  addr.sin_family = AF_INET;
  addr.sin_port = htons(kLocalPort);
  addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
  if (fd < 0 || setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &on, sizeof on) != 0 ||
      bind(fd, reinterpret_cast<sockaddr*>(&addr), sizeof addr) != 0 || listen(fd, 128) != 0) {
    ALOGE("Cannot listen on 127.0.0.1:%u: %s", kLocalPort, strerror(errno));
    if (fd >= 0) close(fd);
    return -1;
  }
  return fd;
}

// A vsock connection from the host, or -1 (anything else is refused).
int AcceptHost(int listener) {
  sockaddr_vm peer{};
  socklen_t size = sizeof peer;
  const int fd = accept4(listener, reinterpret_cast<sockaddr*>(&peer), &size, SOCK_CLOEXEC);
  if (fd < 0) return -1;
  if (peer.svm_cid != VMADDR_CID_HOST) {
    ALOGW("Connection from CID %u refused", peer.svm_cid);
    close(fd);
    return -1;
  }
  return fd;
}

// A data connection until its hello is in.
struct Incoming {
  int fd;
  DataHello hello;
  size_t received;
};

class Relay {
 public:
  Relay(int control, int data, int local) : control_(control), data_(data), local_(local) {}

  [[noreturn]] void Run() {
    for (;;) {
      std::vector<pollfd> fds = {{control_, POLLIN, 0}, {data_, POLLIN, 0}, {local_, POLLIN, 0}, {host_, POLLIN, 0}};
      for (const Incoming& in : incoming_) fds.push_back({in.fd, POLLIN, 0});
      // Apps waiting for the host's data connection: only their end is watched (their request
      // stays unread for the proxy), so that one the host never connects for goes when the app
      // gives up, not only when the host goes.
      const size_t waitingStart = fds.size();
      std::vector<uint32_t> waitingIds;
      for (const auto& [id, fd] : waiting_) {
        fds.push_back({fd, POLLRDHUP, 0});
        waitingIds.push_back(id);
      }
      if (TEMP_FAILURE_RETRY(poll(fds.data(), fds.size(), -1)) < 0) continue;
      for (size_t i = waitingStart; i-- > 4;)
        if (fds[i].revents) OnIncoming(i - 4);
      for (size_t i = 0; i < waitingIds.size(); ++i) {
        if (!(fds[waitingStart + i].revents & (POLLRDHUP | POLLHUP | POLLERR))) continue;
        const auto gaveUp = waiting_.find(waitingIds[i]);  // gone if its data connection came above
        if (gaveUp == waiting_.end()) continue;
        close(gaveUp->second);
        waiting_.erase(gaveUp);
      }
      if (host_ >= 0 && fds[3].revents && !OnHostFrame()) DropHost();
      if (fds[0].revents & POLLIN) {
        const int fd = AcceptHost(control_);
        if (fd >= 0) {
          if (host_ >= 0) DropHost();  // a restarted host: the new connection wins
          host_ = fd;
          ALOGI("host connected");
        }
      }
      if (fds[1].revents & POLLIN) {
        const int fd = AcceptHost(data_);
        if (fd >= 0) incoming_.push_back({fd, {}, 0});
      }
      if (fds[2].revents & POLLIN) OnApp();
    }
  }

 private:
  void DropHost() {
    close(host_);
    host_ = -1;
    if (enabled_) Publish(false);
    enabled_ = false;
    for (const auto& [id, fd] : waiting_) close(fd);
    waiting_.clear();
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
    uint8_t payload[kMaxPayload];
    if (header.length && !RecvAll(host_, payload, header.length)) return false;
    if (header.type == kConfig && header.length == sizeof(Config)) {
      Config config;
      memcpy(&config, payload, sizeof config);
      const bool enabled = config.enabled == 1;
      if (enabled != enabled_) {
        enabled_ = enabled;
        Publish(enabled);
        ALOGI("%s", enabled ? "Windows uses a proxy: Android's connections go through it" : "Windows uses no proxy");
      }
    }
    return true;  // anything else: a newer host's frame
  }

  // An app's connection to the local port: handed to the host, or closed when nothing can take it.
  void OnApp() {
    const int fd = accept4(local_, nullptr, nullptr, SOCK_CLOEXEC);
    if (fd < 0) return;
    const uint32_t id = next_++;
    const Header header{kMagic, kOpen, kVersion, sizeof id};
    if (host_ < 0 || !enabled_ || !SendAll(host_, &header, sizeof header) || !SendAll(host_, &id, sizeof id)) {
      close(fd);  // the host went: DropHost follows when poll sees it
      return;
    }
    waiting_[id] = fd;
  }

  void OnIncoming(size_t index) {
    Incoming& in = incoming_[index];
    auto* bytes = reinterpret_cast<uint8_t*>(&in.hello);
    const ssize_t n = TEMP_FAILURE_RETRY(recv(in.fd, bytes + in.received, sizeof in.hello - in.received, MSG_DONTWAIT));
    if (n < 0 && errno == EAGAIN) return;
    if (n <= 0) {
      close(in.fd);
      incoming_.erase(incoming_.begin() + static_cast<std::ptrdiff_t>(index));
      return;
    }
    in.received += static_cast<size_t>(n);
    if (in.received < sizeof in.hello) return;
    const auto waiting = waiting_.find(in.hello.id);
    if (in.hello.magic != kDataMagic || waiting == waiting_.end()) {
      close(in.fd);
    } else {
      Join(waiting->second, in.fd);
      waiting_.erase(waiting);
    }
    incoming_.erase(incoming_.begin() + static_cast<std::ptrdiff_t>(index));
  }

  const int control_;
  const int data_;
  const int local_;
  int host_ = -1;
  bool enabled_ = false;
  uint32_t next_ = 1;
  std::map<uint32_t, int> waiting_;  // id -> the app's connection, until the host's data connection
  std::vector<Incoming> incoming_;
};

int Run() {
  Publish(false);  // until a host says otherwise (a restarted wsa-proxy has none yet)
  const int control = ListenVsock(kControlPort);
  const int data = ListenVsock(kDataPort);
  const int local = ListenLocal();
  if (control < 0 || data < 0 || local < 0) return 1;
  ALOGI("ready");
  Relay(control, data, local).Run();
}

}  // namespace
}  // namespace wsa::proxy

int main() { return wsa::proxy::Run(); }
