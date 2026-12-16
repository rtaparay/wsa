// WSA-Next © 2026 Marek Wesołowski - wesmar
// Windows drives and folders in Android (github.com/wesmar/wsa-next/discussions/90): /sdcard/PC/<name>.
//
// WSA-Rust on Windows serves the folders with Windows' own Plan9 file server, started for WSA's VM as
// the Windows user without administrator rights, and tells this daemon over vsock which shares to
// mount (protocol.h). Each share is a 9p mount over a vsock connection of its own (trans=fd): the
// kernel's 9p client does the file I/O, nothing passes through this process.
//
// The mounts go where WSA mounts the Windows user folder (/sdcard/Windows, init.windows_x86_64.rc):
// below /data/media/0, with the SELinux context of MediaProvider's files there (copied from
// Documents), so apps reach them through /sdcard like any other folder. Each mount propagates to
// MediaProvider's pass-through view of the storage by itself. Files show as media_rw's, 0660 (folders
// 0770), as everywhere on /sdcard; Windows checks each access against the user's own rights. PC holds
// a .nomedia: the media scanner would otherwise index whole Windows drives.
//
// The host keeps its connection open while it shares anything; its end unmounts everything. A newer
// connection replaces an older one. All waits block on descriptors or on a property, without timeouts.
#define LOG_TAG "wsa-folders"

#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/socket.h>  // before linux/vm_sockets.h, which needs struct sockaddr
#include <sys/stat.h>
#include <unistd.h>

#include <linux/vm_sockets.h>

#include <cctype>
#include <cstdint>
#include <map>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include <android-base/properties.h>
#include <android-base/stringprintf.h>
#include <log/log.h>
#include <selinux/selinux.h>

#include "protocol.h"

namespace {

using namespace wsa::folders;
using android::base::StringPrintf;

constexpr char kRoot[] = "/data/media/0/PC";  // /sdcard/PC
constexpr char kNoMedia[] = "/data/media/0/PC/.nomedia";
constexpr char kContextSource[] = "/data/media/0/Documents";
// Set by WSA's init.windows_x86_64.rc once Android's storage is mounted and its own folders are made
// (MediaProvider waits for it too): /data/media/0 exists and is unlocked.
constexpr char kStorageReady[] = "external_storage.emulated_0.on_mounted_done";
// Options for Windows' Plan9 server, after the share's name: what the files show as in Android.
constexpr char kOwnerOptions[] = "uid=1023;gid=1023;dmask=007;fmask=117";  // media_rw, like all of /sdcard
constexpr unsigned kMessageSize = 262144;

std::mutex g_lock;
uint64_t g_generation = 0;                     // of the newest connection
int g_connection = -1;                         // the newest connection, while open
std::map<std::string, std::string> g_mounted;  // folder name under kRoot -> share name

bool SendAll(int fd, const void* data, size_t size) {
  const auto* p = static_cast<const uint8_t*>(data);
  while (size > 0) {
    const ssize_t n = TEMP_FAILURE_RETRY(send(fd, p, size, MSG_NOSIGNAL));
    if (n <= 0) return false;
    p += n;
    size -= static_cast<size_t>(n);
  }
  return true;
}

bool RecvAll(int fd, void* data, size_t size) {
  auto* p = static_cast<uint8_t*>(data);
  while (size > 0) {
    const ssize_t n = TEMP_FAILURE_RETRY(recv(fd, p, size, 0));
    if (n <= 0) return false;
    p += n;
    size -= static_cast<size_t>(n);
  }
  return true;
}

bool RecvString(int fd, std::string& out) {
  uint16_t size = 0;
  if (!RecvAll(fd, &size, sizeof size) || size == 0 || size > kMaxNameBytes) return false;
  out.resize(size);
  return RecvAll(fd, out.data(), size);
}

bool ValidShare(const std::string& name) {
  for (const char c : name)
    if (!isalnum(static_cast<unsigned char>(c)) && c != '-' && c != '_' && c != '.') return false;
  return !name.empty();
}

bool ValidFolder(const std::string& name) {
  return !name.empty() && name.size() <= 255 && name[0] != '.' && name.find('/') == std::string::npos &&
         name.find('\0') == std::string::npos;
}

std::string FolderPath(const std::string& folder) { return std::string(kRoot) + "/" + folder; }

// The context MediaProvider gives /sdcard's folders (with the user's MLS categories).
std::string StorageContext() {
  char* context = nullptr;
  if (getfilecon(kContextSource, &context) < 0 || context == nullptr) {
    ALOGE("No SELinux context on %s: %s", kContextSource, strerror(errno));
    return {};
  }
  std::string text = context;
  freecon(context);
  return text;
}

// A folder of /sdcard as MediaProvider makes them: media_rw's (this daemon's user), setgid, with the
// storage's context.
bool MakeFolder(const std::string& path, const std::string& context) {
  if (mkdir(path.c_str(), 02770) != 0 && errno != EEXIST) return false;
  chmod(path.c_str(), 02770);  // mkdir's mode went through the umask
  if (setfilecon(path.c_str(), context.c_str()) != 0) ALOGW("Cannot label %s: %s", path.c_str(), strerror(errno));
  return true;
}

bool MakeRoot(const std::string& context) {
  if (!MakeFolder(kRoot, context)) {
    ALOGE("Cannot make %s: %s", kRoot, strerror(errno));
    return false;
  }
  const int fd = TEMP_FAILURE_RETRY(open(kNoMedia, O_WRONLY | O_CREAT | O_CLOEXEC | O_NOFOLLOW, 0660));
  if (fd >= 0) {
    fsetfilecon(fd, context.c_str());
    close(fd);
  }
  return true;
}

// PC goes once nothing is mounted in it (a folder the user made there keeps it, without .nomedia).
void RemoveRoot() {
  unlink(kNoMedia);
  rmdir(kRoot);
}

// Mounts Windows' share `share` at /sdcard/PC/<folder>: 0, or errno.
int Mount(const std::string& folder, const std::string& share, const std::string& context) {
  const std::string target = FolderPath(folder);
  if (!MakeFolder(target, context)) return errno;
  const int fd = socket(AF_VSOCK, SOCK_STREAM | SOCK_CLOEXEC, 0);
  sockaddr_vm address{};
  address.svm_family = AF_VSOCK;
  address.svm_cid = VMADDR_CID_HOST;
  address.svm_port = kPlan9Port;
  if (fd < 0 || TEMP_FAILURE_RETRY(connect(fd, reinterpret_cast<sockaddr*>(&address), sizeof address)) != 0) {
    const int error = errno;
    if (fd >= 0) close(fd);
    rmdir(target.c_str());
    return error;
  }
  // The context is quoted: its MLS categories hold commas (the kernel's SELinux options take quotes).
  const std::string options =
      StringPrintf("trans=fd,rfdno=%d,wfdno=%d,version=9p2000.L,msize=%u,cache=mmap,access=client,aname=%s;%s,context=\"%s\"", fd, fd,
                   kMessageSize, share.c_str(), kOwnerOptions, context.c_str());
  const int error = mount("windows", target.c_str(), "9p", MS_NOSUID | MS_NODEV | MS_NOEXEC, options.c_str()) == 0 ? 0 : errno;
  close(fd);  // the 9p client holds the connection itself
  if (error != 0) rmdir(target.c_str());
  return error;
}

// Detached: files Android still has open there fail from now on, the mount goes when they close.
void Unmount(const std::string& folder) {
  const std::string target = FolderPath(folder);
  if (umount2(target.c_str(), MNT_DETACH) != 0 && errno != EINVAL && errno != ENOENT)
    ALOGW("Cannot unmount %s: %s", target.c_str(), strerror(errno));
  rmdir(target.c_str());
}

// Called with g_lock held.
void UnmountAll() {
  for (const auto& [folder, share] : g_mounted) {
    Unmount(folder);
    ALOGI("/sdcard/PC/%s unmounted", folder.c_str());
  }
  g_mounted.clear();
  RemoveRoot();
}

// What a daemon that did not end cleanly left in PC: every folder there is a mount point or empty.
void UnmountLeftovers() {
  DIR* dir = opendir(kRoot);
  if (dir == nullptr) return;
  std::vector<std::string> names;
  while (const dirent* entry = readdir(dir))
    if (entry->d_type == DT_DIR && entry->d_name[0] != '.') names.emplace_back(entry->d_name);
  closedir(dir);
  for (const std::string& name : names) Unmount(name);
  RemoveRoot();
}

void SendResult(int fd, const std::string& folder, int32_t error) {
  std::vector<uint8_t> message(sizeof kResultMagic + sizeof(uint16_t) + folder.size() + sizeof error);
  const uint16_t size = static_cast<uint16_t>(folder.size());
  uint8_t* p = message.data();
  memcpy(p, &kResultMagic, sizeof kResultMagic);
  memcpy(p += sizeof kResultMagic, &size, sizeof size);
  memcpy(p += sizeof size, folder.data(), folder.size());
  memcpy(p + folder.size(), &error, sizeof error);
  SendAll(fd, message.data(), message.size());
}

// Makes the mounts match `wanted` (folder name -> share name).
void Apply(int fd, const std::map<std::string, std::string>& wanted, uint64_t generation) {
  if (!wanted.empty()) android::base::WaitForProperty(kStorageReady, "true");
  std::lock_guard guard(g_lock);
  if (generation != g_generation) return;  // a newer connection took over
  for (auto it = g_mounted.begin(); it != g_mounted.end();) {
    const auto want = wanted.find(it->first);
    if (want != wanted.end() && want->second == it->second) {
      ++it;
      continue;
    }
    Unmount(it->first);
    ALOGI("/sdcard/PC/%s unmounted", it->first.c_str());
    it = g_mounted.erase(it);
  }
  std::string context;
  for (const auto& [folder, share] : wanted) {
    if (g_mounted.count(folder) != 0) continue;
    int error = 0;
    if (context.empty()) {
      context = StorageContext();
      if (context.empty() || !MakeRoot(context)) error = EIO;
    }
    if (error == 0) error = Mount(folder, share, context);
    if (error == 0) {
      g_mounted.emplace(folder, share);
      ALOGI("/sdcard/PC/%s mounted", folder.c_str());
    } else {
      ALOGE("Cannot mount /sdcard/PC/%s: %s", folder.c_str(), strerror(error));
      context.clear();  // tried again for the next one
    }
    SendResult(fd, folder, error);
  }
  if (g_mounted.empty()) RemoveRoot();
}

void Serve(int fd, uint64_t generation) {
  for (;;) {
    uint32_t magic = 0, count = 0;
    if (!RecvAll(fd, &magic, sizeof magic) || !RecvAll(fd, &count, sizeof count)) break;
    if (magic != kListMagic || count > kMaxShares) {
      ALOGW("Unknown message 0x%08x from the host", magic);
      break;
    }
    std::map<std::string, std::string> wanted;
    bool valid = true;
    for (uint32_t i = 0; i < count && valid; ++i) {
      std::string share, folder;
      valid = RecvString(fd, share) && RecvString(fd, folder) && ValidShare(share) && ValidFolder(folder);
      if (valid) wanted[folder] = share;
    }
    if (!valid) {
      ALOGW("Invalid share in the host's list");
      break;
    }
    Apply(fd, wanted, generation);
  }
  std::lock_guard guard(g_lock);
  if (generation == g_generation) {
    UnmountAll();
    g_connection = -1;
  }
  close(fd);
}

}  // namespace

int main() {
  signal(SIGPIPE, SIG_IGN);
  UnmountLeftovers();
  const int listener = socket(AF_VSOCK, SOCK_STREAM | SOCK_CLOEXEC, 0);
  sockaddr_vm addr{};
  addr.svm_family = AF_VSOCK;
  addr.svm_cid = VMADDR_CID_ANY;
  addr.svm_port = kPort;
  if (listener < 0 || bind(listener, reinterpret_cast<sockaddr*>(&addr), sizeof addr) != 0 || listen(listener, 4) != 0) {
    ALOGE("Cannot listen on vsock port 0x%08x: %s", kPort, strerror(errno));
    return 1;
  }
  for (;;) {
    sockaddr_vm peer{};
    socklen_t size = sizeof peer;
    const int fd = TEMP_FAILURE_RETRY(accept4(listener, reinterpret_cast<sockaddr*>(&peer), &size, SOCK_CLOEXEC));
    if (fd < 0) continue;
    if (peer.svm_cid != VMADDR_CID_HOST) {
      ALOGW("Connection from CID %u refused", peer.svm_cid);
      close(fd);
      continue;
    }
    uint64_t generation;
    {
      // The older connection's shares were served by the Plan9 server of an earlier session of the
      // host: they are gone with it. Its thread ends once the connection is shut down here.
      std::lock_guard guard(g_lock);
      if (g_connection >= 0) shutdown(g_connection, SHUT_RDWR);
      UnmountAll();
      g_connection = fd;
      generation = ++g_generation;
    }
    std::thread(Serve, fd, generation).detach();
  }
}
