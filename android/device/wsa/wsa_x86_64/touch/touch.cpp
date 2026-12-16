/*
 * Copyright 2026 Marek Wesołowski - wesmar
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *      http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

// wsa-touch: the keymapper's touchscreen. The keymapper in WSA-Rust.exe turns keys and the mouse into
// fingers on the game's window and sends them over vsock (port "WSKM", protocol.h); this daemon
// plays them through a uinput multi-touch device (protocol B, ten slots). Android sees an ordinary
// touchscreen with its own input device: InputReader tracks the fingers, computes velocity and
// resamples like for real hardware, and games that ignore events without a device (injected ones
// carry none) take these.
//
// The device lives as long as the daemon, so Android's configuration does not change while a game
// runs. Only the Windows host may connect (peer CID 2); when it goes away every finger is lifted.
// All waits are on file descriptors, without timeouts.
//
// WSA gives every Windows monitor an Android display of its own. The host names the app in front
// (kOpTarget) and the daemon publishes it in sys.wsa.touch.package; WSA-Rust's service in
// system_server ties the touchscreen's input port to the display of that app's task.
#define LOG_TAG "wsa-touch"

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/socket.h>  // before linux/vm_sockets.h, which needs struct sockaddr
#include <sys/system_properties.h>
#include <unistd.h>

#include <linux/input.h>
#include <linux/uinput.h>
#include <linux/vm_sockets.h>

#include <array>
#include <string>
#include <vector>

#include "log/log.h"
#include "protocol.h"

namespace wsa::touch {
namespace {

// Its input device configuration: /system_ext/usr/idc/wsa-next-touch.idc.
constexpr char kDeviceName[] = "wsa-next-touch";
constexpr char kDevicePhys[] = "wsa-next/touch0";  // the input port a display can be tied to
constexpr uint16_t kVendor = 0x5753;               // 'W','S'
constexpr uint16_t kProduct = 0x4B4D;              // 'K','M'

// The app in front on Windows, for system_server (org.wsanext.server.TouchDisplay).
constexpr char kTargetProperty[] = "sys.wsa.touch.package";

class Touchscreen {
 public:
  ~Touchscreen() {
    if (fd_ < 0) return;
    ioctl(fd_, UI_DEV_DESTROY);
    close(fd_);
  }

  bool Create() {
    fd_ = open("/dev/uinput", O_WRONLY | O_CLOEXEC);
    if (fd_ < 0) {
      ALOGE("Cannot open /dev/uinput: %s", strerror(errno));
      return false;
    }
    uinput_setup setup{};
    setup.id.bustype = BUS_VIRTUAL;
    setup.id.vendor = kVendor;
    setup.id.product = kProduct;
    setup.id.version = kVersion;
    strlcpy(setup.name, kDeviceName, sizeof setup.name);
    const bool ok = Set(UI_SET_EVBIT, EV_SYN) && Set(UI_SET_EVBIT, EV_KEY) && Set(UI_SET_EVBIT, EV_ABS) &&
                    Set(UI_SET_KEYBIT, BTN_TOUCH) && Set(UI_SET_PROPBIT, INPUT_PROP_DIRECT) &&
                    Axis(ABS_MT_SLOT, kSlots - 1) && Axis(ABS_MT_TRACKING_ID, 0xFFFF) &&
                    Axis(ABS_MT_POSITION_X, kMaxCoordinate) && Axis(ABS_MT_POSITION_Y, kMaxCoordinate) &&
                    Axis(ABS_X, kMaxCoordinate) && Axis(ABS_Y, kMaxCoordinate) &&
                    ioctl(fd_, UI_DEV_SETUP, &setup) == 0 && ioctl(fd_, UI_SET_PHYS, kDevicePhys) == 0 &&
                    ioctl(fd_, UI_DEV_CREATE) == 0;
    if (!ok) {
      ALOGE("Cannot create the touchscreen: %s", strerror(errno));
      close(fd_);
      fd_ = -1;
      return false;
    }
    trackingIds_.fill(-1);
    ALOGI("touchscreen %s (%s) created, %u fingers", kDeviceName, kDevicePhys, kSlots);
    return true;
  }

  // One input frame: every contact, then a single SYN_REPORT, written at once so that the kernel
  // stamps them with one time.
  bool Apply(const Contact* contacts, size_t count) {
    std::vector<input_event> events;
    events.reserve(count * 5 + 4);
    const bool wasTouching = Touching();
    for (size_t i = 0; i < count; ++i) {
      const Contact& c = contacts[i];
      if (c.slot >= kSlots) continue;
      int32_t& id = trackingIds_[c.slot];
      if (c.flags & kDown) {
        Add(events, EV_ABS, ABS_MT_SLOT, c.slot);
        if (id < 0) {
          id = nextTrackingId_;
          nextTrackingId_ = (nextTrackingId_ + 1) & 0xFFFF;
          Add(events, EV_ABS, ABS_MT_TRACKING_ID, id);
        }
        Add(events, EV_ABS, ABS_MT_POSITION_X, c.x);
        Add(events, EV_ABS, ABS_MT_POSITION_Y, c.y);
        x_[c.slot] = c.x;
        y_[c.slot] = c.y;
      } else if (id >= 0) {
        Add(events, EV_ABS, ABS_MT_SLOT, c.slot);
        Add(events, EV_ABS, ABS_MT_TRACKING_ID, -1);
        id = -1;
      }
    }
    if (events.empty()) return true;
    const bool touching = Touching();
    if (touching != wasTouching) Add(events, EV_KEY, BTN_TOUCH, touching ? 1 : 0);
    // Single-touch axes for readers that look only at them: the first finger that is down.
    for (uint8_t slot = 0; touching && slot < kSlots; ++slot) {
      if (trackingIds_[slot] < 0) continue;
      Add(events, EV_ABS, ABS_X, x_[slot]);
      Add(events, EV_ABS, ABS_Y, y_[slot]);
      break;
    }
    Add(events, EV_SYN, SYN_REPORT, 0);
    return Write(events);
  }

  // Lifts every finger that is down (a host that went away, or kOpRelease).
  void ReleaseAll() {
    std::array<Contact, kSlots> up{};
    size_t count = 0;
    for (uint8_t slot = 0; slot < kSlots; ++slot) {
      if (trackingIds_[slot] >= 0) up[count++].slot = slot;
    }
    if (count) Apply(up.data(), count);
  }

 private:
  bool Set(unsigned long request, int value) { return ioctl(fd_, request, value) == 0; }

  bool Axis(uint16_t code, int32_t maximum) {
    uinput_abs_setup axis{};
    axis.code = code;
    axis.absinfo.minimum = 0;
    axis.absinfo.maximum = maximum;
    return ioctl(fd_, UI_ABS_SETUP, &axis) == 0;
  }

  static void Add(std::vector<input_event>& events, uint16_t type, uint16_t code, int32_t value) {
    input_event e{};
    e.type = type;
    e.code = code;
    e.value = value;
    events.push_back(e);
  }

  bool Write(const std::vector<input_event>& events) {
    const size_t size = events.size() * sizeof(input_event);
    const ssize_t n = TEMP_FAILURE_RETRY(write(fd_, events.data(), size));
    if (n == static_cast<ssize_t>(size)) return true;
    ALOGE("Cannot write %zu input events: %s", events.size(), n < 0 ? strerror(errno) : "short write");
    return false;
  }

  bool Touching() const {
    for (const int32_t id : trackingIds_) {
      if (id >= 0) return true;
    }
    return false;
  }

  int fd_ = -1;
  std::array<int32_t, kSlots> trackingIds_{};
  std::array<uint16_t, kSlots> x_{};
  std::array<uint16_t, kSlots> y_{};
  int32_t nextTrackingId_ = 0;
};

bool SendAll(int fd, const void* data, size_t size) {
  const auto* p = static_cast<const uint8_t*>(data);
  while (size) {
    const ssize_t n = TEMP_FAILURE_RETRY(send(fd, p, size, MSG_NOSIGNAL));
    if (n <= 0) return false;
    p += n;
    size -= static_cast<size_t>(n);
  }
  return true;
}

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

// A package name as Android allows it: letters, digits, '_' and '.'.
bool IsPackageName(const uint8_t* name, size_t size) {
  if (size == 0 || size > kMaxPackage) return false;
  for (size_t i = 0; i < size; ++i) {
    const uint8_t c = name[i];
    const bool ok = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '_' || c == '.';
    if (!ok) return false;
  }
  return true;
}

// Publishes the app in front; system_server waits for the property to change.
void SetTarget(const uint8_t* name, size_t size) {
  if (!IsPackageName(name, size)) {
    ALOGW("Bad package name from the host (%zu bytes), ignored", size);
    return;
  }
  const std::string package(reinterpret_cast<const char*>(name), size);
  if (__system_property_set(kTargetProperty, package.c_str()) != 0) {
    ALOGE("Cannot set %s to %s", kTargetProperty, package.c_str());
    return;
  }
  ALOGI("%s in front", package.c_str());
}

// One message from the host. False ends the connection.
bool Serve(int host, Touchscreen& screen) {
  Frame frame;
  if (!RecvAll(host, &frame, sizeof frame)) return false;
  if (frame.magic != kMagic || frame.length > kMaxPayload) {
    ALOGW("Bad frame from the host (op %u, %u bytes)", frame.op, frame.length);
    return false;
  }
  std::array<uint8_t, kMaxPayload> payload{};
  if (frame.length && !RecvAll(host, payload.data(), frame.length)) return false;
  switch (frame.op) {
    case kOpHello: {
      uint32_t version = 0;
      if (frame.length >= sizeof version) memcpy(&version, payload.data(), sizeof version);
      ALOGI("host speaks protocol %u", version);
      Frame answer;
      answer.op = kOpHello;
      answer.length = sizeof(HelloAnswer);
      const HelloAnswer hello;
      return SendAll(host, &answer, sizeof answer) && SendAll(host, &hello, sizeof hello);
    }
    case kOpContacts: {
      if (frame.count > kSlots || frame.length != frame.count * sizeof(Contact)) {
        ALOGW("Bad contacts from the host (%u, %u bytes)", frame.count, frame.length);
        return false;
      }
      std::array<Contact, kSlots> contacts{};
      memcpy(contacts.data(), payload.data(), frame.length);
      screen.Apply(contacts.data(), frame.count);
      return true;
    }
    case kOpRelease:
      screen.ReleaseAll();
      return true;
    case kOpTarget:
      SetTarget(payload.data(), frame.length);
      return true;
    default:
      ALOGW("Unknown op %u from the host, ignored", frame.op);
      return true;
  }
}

int Run() {
  Touchscreen screen;
  if (!screen.Create()) return 1;

  const int listener = socket(AF_VSOCK, SOCK_STREAM | SOCK_CLOEXEC, 0);
  sockaddr_vm addr{};
  addr.svm_family = AF_VSOCK;
  addr.svm_cid = VMADDR_CID_ANY;
  addr.svm_port = kPort;
  if (listener < 0 || bind(listener, reinterpret_cast<sockaddr*>(&addr), sizeof addr) != 0 || listen(listener, 1) != 0) {
    ALOGE("Cannot listen on vsock port 0x%x: %s", kPort, strerror(errno));
    return 1;
  }
  ALOGI("ready");

  int host = -1;
  for (;;) {
    pollfd fds[2] = {{listener, POLLIN, 0}, {host, POLLIN, 0}};
    if (TEMP_FAILURE_RETRY(poll(fds, host >= 0 ? 2 : 1, -1)) < 0) continue;
    if (fds[0].revents & POLLIN) {
      sockaddr_vm peer{};
      socklen_t size = sizeof peer;
      const int fd = accept4(listener, reinterpret_cast<sockaddr*>(&peer), &size, SOCK_CLOEXEC);
      if (fd >= 0 && peer.svm_cid != VMADDR_CID_HOST) {
        ALOGW("Connection from CID %u refused", peer.svm_cid);
        close(fd);
      } else if (fd >= 0) {
        if (host >= 0) {  // a restarted host: the new connection wins
          close(host);
          screen.ReleaseAll();
        }
        host = fd;
        ALOGI("host connected");
        continue;  // fds[1] belonged to the previous host
      }
    }
    if (host >= 0 && fds[1].revents && !Serve(host, screen)) {
      close(host);
      host = -1;
      screen.ReleaseAll();
      ALOGI("host disconnected");
    }
  }
}

}  // namespace
}  // namespace wsa::touch

int main() { return wsa::touch::Run(); }
