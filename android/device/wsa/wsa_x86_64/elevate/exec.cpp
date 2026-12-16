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

// wsa-elevate-exec: started by wsa-elevated only, after Windows Hello said yes. Its executable's
// label makes the exec enter the elevated domain (sepolicy wsa_elevate.te).
//
//   wsa-elevate-exec <pidfd> <fd0> <fd1> <fd2> <terminal 0|1> <cwd> <program> [arguments...]
//
// <pidfd> (inherited) refers to the client process; its descriptors <fd0..2> become 0, 1 and 2.
//
//   wsa-elevate-exec --gsf-id
//
// prints the Google Services Framework ID from Play services' Checkin.xml and nothing else
// (for WSA-Rust's registration app, protocol.h); exits 1 while there is none.
//
//   wsa-elevate-exec --install
//
// installs the apps WSA-Rust on Windows sends on descriptor 0, a vsock connection of port "WSAP"
// (protocol.h), and answers on it.
//
//   wsa-elevate-exec --lock
//
// tells WSA-Rust on Windows, on descriptor 0 (vsock port "WSLK"), whether Android started locked,
// and checks the PIN, password or pattern the user types there (protocol.h, kLockPort).

#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <grp.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/inotify.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>

#include <algorithm>
#include <chrono>
#include <initializer_list>
#include <mutex>
#include <optional>
#include <string>
#include <string_view>
#include <thread>
#include <vector>

#include <android-base/properties.h>
#include <binder/IServiceManager.h>
#include <binder/Parcel.h>
#include <binder/ProcessState.h>
#include <sqlite3.h>
#include <utils/String16.h>

#include "protocol.h"

namespace {

int ParseInt(const char* text) {
  char* end = nullptr;
  errno = 0;
  const long value = strtol(text, &end, 10);
  if (errno != 0 || end == text || *end != '\0' || value < -1 || value > 1 << 20) return -2;
  return static_cast<int>(value);
}

constexpr char kGmsPrefs[] = "/data/data/com.google.android.gms/shared_prefs";
constexpr char kCheckin[] = "/data/data/com.google.android.gms/shared_prefs/Checkin.xml";
constexpr char kGservices[] = "/data/data/com.google.android.gms/databases/gservices.db";

// The digits of one entry in Play services' check-in preferences, either form:
// <string name="android_id">1234567890123456789</string> or <long name="..." value="123" />.
// Empty without the file or the entry.
std::string ReadCheckinNumber(std::string_view name) {
  const int fd = open(kCheckin, O_RDONLY | O_CLOEXEC);
  if (fd < 0) return {};
  std::string text;
  char buffer[4096];
  ssize_t n = 0;
  while (text.size() < 256 * 1024 && (n = TEMP_FAILURE_RETRY(read(fd, buffer, sizeof buffer))) > 0) text.append(buffer, static_cast<size_t>(n));
  close(fd);
  const std::string key = "name=\"" + std::string(name) + "\"";
  size_t p = text.find(key);
  if (p == std::string::npos) return {};
  p = text.find_first_of("0123456789<", p + key.size());  // past '>' or value="
  if (p == std::string::npos || text[p] == '<') return {};
  const size_t end = text.find_first_not_of("0123456789", p);
  return text.substr(p, end == std::string::npos ? std::string::npos : end - p);
}

// The Google Services Framework ID; empty while Play services have not checked in (0 included).
std::string ReadGsfId() {
  std::string id = ReadCheckinNumber("android_id");
  if (id.empty() || id.size() > 20 || id == "0") return {};
  return id;
}

// Play services announce CHECKIN_COMPLETE before their preferences reach the disk
// (SharedPreferences.apply), so the registration app may ask first: then this waits for
// Checkin.xml to be written (inotify), at most kWaitMs - the time a broadcast receiver has.
int PrintGsfId() {
  constexpr int kWaitMs = 20000;
  const int watch = inotify_init1(IN_CLOEXEC | IN_NONBLOCK);
  if (watch >= 0) inotify_add_watch(watch, kGmsPrefs, IN_CLOSE_WRITE | IN_MOVED_TO);  // before the first read
  timespec start{};
  clock_gettime(CLOCK_MONOTONIC, &start);
  for (;;) {
    const std::string id = ReadGsfId();
    if (!id.empty()) {
      if (watch >= 0) close(watch);
      return fwrite(id.data(), 1, id.size(), stdout) == id.size() && fflush(stdout) == 0 ? 0 : 1;
    }
    timespec now{};
    clock_gettime(CLOCK_MONOTONIC, &now);
    const long elapsed = (now.tv_sec - start.tv_sec) * 1000 + (now.tv_nsec - start.tv_nsec) / 1000000;
    pollfd changed{watch, POLLIN, 0};
    if (watch < 0 || elapsed >= kWaitMs || TEMP_FAILURE_RETRY(poll(&changed, 1, static_cast<int>(kWaitMs - elapsed))) <= 0) {
      if (watch >= 0) close(watch);
      return 1;
    }
    char events[4096];
    while (read(watch, events, sizeof events) > 0) {
    }  // any change in the folder: read the file again
  }
}

// --- --install --------------------------------------------------------------------------------

using namespace wsa::elevate;

constexpr char kStagingRoot[] = "/data/local/tmp";  // where `adb install` puts its files too
constexpr char kObbRoot[] = "/data/media/0/Android/obb";
constexpr gid_t kExtObbGroup = 1079;  // AID_EXT_OBB_RW, the group of Android/obb/<package>

bool ReadAll(int fd, void* data, size_t size) {
  auto* p = static_cast<uint8_t*>(data);
  while (size) {
    const ssize_t n = TEMP_FAILURE_RETRY(read(fd, p, size));
    if (n <= 0) return false;
    p += n;
    size -= static_cast<size_t>(n);
  }
  return true;
}

bool WriteAll(int fd, const void* data, size_t size) {
  const auto* p = static_cast<const uint8_t*>(data);
  while (size) {
    const ssize_t n = TEMP_FAILURE_RETRY(write(fd, p, size));
    if (n <= 0) return false;
    p += n;
    size -= static_cast<size_t>(n);
  }
  return true;
}

void Answer(uint8_t status, std::string message) {
  if (message.size() > 0xFFFF) message.resize(0xFFFF);  // the length is a uint16
  std::string out(1, static_cast<char>(status));
  out += static_cast<char>(message.size() & 0xFF);
  out += static_cast<char>(message.size() >> 8);
  out += message;
  (void)WriteAll(1, out.data(), out.size());
}

bool ValidName(const std::string& name) {
  if (name.empty() || name.size() > kInstallMaxName || name[0] == '.') return false;
  for (const char c : name)
    if (!((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '.' || c == '_' || c == '-')) return false;
  return true;
}

// The name becomes a folder of Android/obb, whose owner and mode change: never "..".
bool ValidPackage(const std::string& name) {
  if (name.empty() || name.size() > kInstallMaxName || name[0] == '.' || name.find('.') == std::string::npos) return false;
  for (const char c : name)
    if (!((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '.' || c == '_')) return false;
  return true;
}

void RemoveTree(const std::string& dir) {
  if (DIR* d = opendir(dir.c_str())) {
    while (const dirent* e = readdir(d)) {
      const std::string name = e->d_name;
      if (name != "." && name != "..") unlink((dir + "/" + name).c_str());
    }
    closedir(d);
  }
  rmdir(dir.c_str());
}

// Runs a program, its output (stdout and stderr) collected up to `limit` bytes (the rest is read
// and dropped); the exit status, -1 when it did not run.
int Run(const std::vector<std::string>& args, std::string& output, size_t limit = 64 * 1024) {
  int out[2];
  if (pipe2(out, O_CLOEXEC) != 0) return -1;
  const pid_t child = fork();
  if (child == 0) {
    const int null = open("/dev/null", O_RDONLY | O_CLOEXEC);
    if (null < 0 || dup2(null, 0) < 0 || dup2(out[1], 1) < 0 || dup2(out[1], 2) < 0) _exit(126);
    std::vector<char*> argv;
    for (const std::string& a : args) argv.push_back(const_cast<char*>(a.c_str()));
    argv.push_back(nullptr);
    char path[] = "PATH=/system/bin:/system/xbin";
    char* envp[] = {path, nullptr};
    execve(argv[0], argv.data(), envp);
    _exit(127);
  }
  close(out[1]);
  if (child < 0) {
    close(out[0]);
    return -1;
  }
  char buffer[1024];
  ssize_t n = 0;
  while ((n = TEMP_FAILURE_RETRY(read(out[0], buffer, sizeof buffer))) > 0)
    if (output.size() < limit) output.append(buffer, static_cast<size_t>(n));
  close(out[0]);
  int status = 0;
  if (TEMP_FAILURE_RETRY(waitpid(child, &status, 0)) != child) return -1;
  return WIFEXITED(status) ? WEXITSTATUS(status) : -1;
}

std::string Trimmed(std::string text) {
  while (!text.empty() && (text.back() == '\n' || text.back() == '\r' || text.back() == ' ')) text.pop_back();
  return text;
}

// A copy of `from` at `to`, on the disk before it returns (errno set when it fails).
bool CopyFile(const std::string& from, const std::string& to) {
  const int in = open(from.c_str(), O_RDONLY | O_CLOEXEC);
  if (in < 0) return false;
  const int out = open(to.c_str(), O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC | O_NOFOLLOW, 0600);
  if (out < 0) {
    const int saved = errno;
    close(in);
    errno = saved;
    return false;
  }
  std::vector<uint8_t> buffer(1 << 20);
  ssize_t n = 0;
  bool ok = true;
  while (ok && (n = TEMP_FAILURE_RETRY(read(in, buffer.data(), buffer.size()))) > 0) ok = WriteAll(out, buffer.data(), static_cast<size_t>(n));
  ok = ok && n == 0 && fsync(out) == 0;
  const int saved = errno;
  close(in);
  if (close(out) != 0) ok = false;
  errno = ok ? 0 : saved;
  return ok;
}

// An expansion file goes where the app looks for it: Android/obb/<package>, owned by the app and
// the ext_obb group as Android's own storage gives it to an app, labelled for external storage.
bool PlaceObb(const std::string& package, const std::string& from, const std::string& name, std::string& error) {
  struct stat app {};
  if (stat(("/data/data/" + package).c_str(), &app) != 0) {
    error = "The app's data folder is missing after its installation";
    return false;
  }
  const std::string dir = std::string(kObbRoot) + "/" + package;
  if ((mkdir(dir.c_str(), 0700) != 0 && errno != EEXIST) || chmod(dir.c_str(), 02770) != 0) {
    error = std::string("Cannot create ") + dir + ": " + strerror(errno);
    return false;
  }
  const std::string to = dir + "/" + name;
  // Moved when it can be; WSA mounts the shared storage on its own (rename: EXDEV), so mostly copied.
  if (rename(from.c_str(), to.c_str()) != 0) {
    if (errno != EXDEV || !CopyFile(from, to)) {
      error = std::string("Cannot place the expansion file ") + name + ": " + strerror(errno);
      unlink(to.c_str());
      return false;
    }
    unlink(from.c_str());
  }
  if (chown(dir.c_str(), app.st_uid, kExtObbGroup) != 0 || chown(to.c_str(), app.st_uid, kExtObbGroup) != 0 || chmod(to.c_str(), 0660) != 0) {
    error = std::string("Cannot give the expansion file to the app: ") + strerror(errno);
    return false;
  }
  std::string output;
  (void)Run({"/system/bin/restorecon", "-R", dir}, output);
  return true;
}

// The installed version of `package` from the package manager's dump: in the block
// "Package [<package>]", "versionCode=<n> minSdk=..." and "versionName=<text>".
int AnswerQuery(const std::string& package) {
  if (!android::base::WaitForProperty("sys.boot_completed", "1", std::chrono::seconds(2))) {
    Answer(kNotReady, "");
    return 0;
  }
  std::string output;
  const int code = Run({"/system/bin/dumpsys", "package", package}, output, 8 << 20);
  const size_t block = output.find("Package [" + package + "]");
  if (code != 0 || block == std::string::npos) {
    Answer(kNotInstalled, "");
    return 0;
  }
  auto field = [&](const std::string& key) -> std::string {
    size_t at = output.find(key, block);
    if (at == std::string::npos) return {};
    at += key.size();
    return output.substr(at, output.find_first_of(" \r\n", at) - at);
  };
  const std::string versionCode = field("versionCode="), versionName = field("versionName=");
  if (versionCode.empty() || versionCode.find_first_not_of("0123456789") != std::string::npos) {
    Answer(kNotInstalled, "");
    return 0;
  }
  Answer(kInstallDone, versionCode + "\n" + versionName);
  return 0;
}

// The user's apps (installed by them, not with the image) with their version codes and names.
int AnswerList() {
  std::string output;
  const int code = Run({"/system/bin/cmd", "package", "list", "packages", "-3", "--show-versioncode", "--show-label"},
                       output, 1 << 20);
  if (code != 0) {
    Answer(kInstallFailed, Trimmed(output));
    return 1;
  }
  // "package:<name> versionCode:<n> label:<label>" lines (--show-label: patch frameworks/base
  // 0009) -> "<name> <n> <label>". Without the names when they would not fit in one answer.
  std::string list, bare;
  size_t at = 0;
  while (at < output.size()) {
    const size_t end = output.find('\n', at);
    std::string line = output.substr(at, end == std::string::npos ? std::string::npos : end - at);
    at = end == std::string::npos ? output.size() : end + 1;
    if (line.rfind("package:", 0) != 0) continue;
    std::string label;
    if (const size_t named = line.find(" label:"); named != std::string::npos) {
      label = Trimmed(line.substr(named + 7));
      line.erase(named);
    }
    line.erase(0, 8);
    const size_t version = line.find(" versionCode:");
    if (version != std::string::npos) line.replace(version, 13, " ");
    line = Trimmed(line);
    bare += line + "\n";
    list += label.empty() ? line + "\n" : line + " " + label + "\n";
  }
  Answer(kInstallDone, list.size() <= 0xFFFF ? list : bare);
  return 0;
}

// An app removed, or its data cleared, by the package manager.
int AnswerManage(const char* what, const std::string& package) {
  std::string output;
  const int code = Run({"/system/bin/cmd", "package", what, package}, output);
  output = Trimmed(output);
  const bool ok = code == 0 && output.find("Success") != std::string::npos;
  Answer(ok ? kInstallDone : kInstallFailed, output.empty() ? "The package manager did not run" : output);
  return ok ? 0 : 1;
}

// Walk only fixed directories. A link in app-owned storage must not redirect an elevated unlink.
int RemoveVerdictCache(const char* root, std::initializer_list<const char*> directories, const char* filename) {
  constexpr int flags = O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC;
  int directory = open(root, flags);
  if (directory < 0) return errno;
  for (const char* name : directories) {
    const int next = openat(directory, name, flags);
    const int error = errno;
    close(directory);
    if (next < 0) return error == ENOENT ? 0 : error;
    directory = next;
  }
  const int error = unlinkat(directory, filename, 0) == 0 ? 0 : errno;
  close(directory);
  return error == ENOENT ? 0 : error;
}

// Play services learn whether Google accepts this device's ID only when they check in, on their
// own every 6.5 days (gservices "checkin_interval"), and keep the answer until the next one
// (gservices "uncertified_status"). A registration made in between does not reach the device
// before that (#136). This starts a check-in at once (Play services' receiver takes the request
// from root, it ignores an ordinary adb shell; --include-stopped-packages in case the user
// stopped them) and waits (inotify) until Checkin.xml records a newer successful check-in and,
// after it, a newer CHECKIN_COMPLETE broadcast, at most kWaitMs. They announce the check-in once
// they have taken in Google's answer, so ReadGoogleAnswer reads the new one after this.
// Empty on success, else what went wrong.
std::string CheckInWithGoogle() {
  constexpr int kWaitMs = 60000;
  constexpr std::string_view kSucceeded = "CheckinService_lastCheckinSuccessTime";
  constexpr std::string_view kAnnounced = "CheckinService_checkinCompleteBroadcastTime";
  const int watch = inotify_init1(IN_CLOEXEC | IN_NONBLOCK);
  if (watch < 0 || inotify_add_watch(watch, kGmsPrefs, IN_CLOSE_WRITE | IN_MOVED_TO) < 0) {  // before the first read
    const int error = errno;
    if (watch >= 0) close(watch);
    return std::string("Could not watch Google Play services' check-in: ") + strerror(error);
  }
  const std::string before = ReadCheckinNumber(kSucceeded), announcedBefore = ReadCheckinNumber(kAnnounced);
  std::string output;
  if (Run({"/system/bin/cmd", "activity", "broadcast", "--user", "0", "--include-stopped-packages", "-a",
           "android.server.checkin.CHECKIN_NOW", "-n", "com.google.android.gms/.checkin.CheckinServiceImposeReceiver"},
          output) != 0) {
    close(watch);
    return "Could not ask Google Play services to check in: " + Trimmed(output);
  }
  // Milliseconds since 1970 in decimal: a longer number, or a larger one of the same length, is later.
  auto later = [](const std::string& a, const std::string& b) { return a.size() != b.size() ? a.size() > b.size() : a > b; };
  auto newer = [&](std::string_view name, const std::string& old) {
    const std::string now = ReadCheckinNumber(name);
    return !now.empty() && (old.empty() || later(now, old));
  };
  timespec start{};
  clock_gettime(CLOCK_MONOTONIC, &start);
  for (;;) {
    if (newer(kSucceeded, before) && newer(kAnnounced, announcedBefore)) {
      close(watch);
      return {};
    }
    timespec now{};
    clock_gettime(CLOCK_MONOTONIC, &now);
    const long elapsed = (now.tv_sec - start.tv_sec) * 1000 + (now.tv_nsec - start.tv_nsec) / 1000000;
    pollfd changed{watch, POLLIN, 0};
    if (elapsed >= kWaitMs || TEMP_FAILURE_RETRY(poll(&changed, 1, static_cast<int>(kWaitMs - elapsed))) <= 0) {
      close(watch);
      return "Google Play services did not finish their check-in with Google. Is Android online?";
    }
    char events[4096];
    while (read(watch, events, sizeof events) > 0) {
    }  // any change in the folder: read the file again
  }
}

// Google's answer for this device's ID as the last check-in left it in Play services' settings
// (gservices): "uncertified_status" ("1" while Google lets the ID in) and
// "uncertified_status_expiration_time_ms" (until when, ms since 1970) - about a day for a new ID
// nobody registered, about 75 days after a registration (measured 2026-12-09). Both from one
// read of the database, read only, after Play services were stopped; an entry it lacks is empty.
// Nothing when the database could not be read.
struct GoogleAnswer {
  std::string status, until;
};

std::optional<GoogleAnswer> ReadGoogleAnswer() {
  sqlite3* db = nullptr;
  std::optional<GoogleAnswer> answer;
  if (sqlite3_open_v2(kGservices, &db, SQLITE_OPEN_READONLY, nullptr) == SQLITE_OK) {
    sqlite3_stmt* row = nullptr;
    if (sqlite3_prepare_v2(db,
                           "SELECT name, value FROM main WHERE name IN "
                           "('uncertified_status', 'uncertified_status_expiration_time_ms')",
                           -1, &row, nullptr) == SQLITE_OK) {
      GoogleAnswer read;
      int step = SQLITE_ROW;
      while ((step = sqlite3_step(row)) == SQLITE_ROW) {
        const unsigned char* name = sqlite3_column_text(row, 0);
        const unsigned char* value = sqlite3_column_text(row, 1);
        if (!name || !value) continue;
        const std::string_view key(reinterpret_cast<const char*>(name));
        std::string text(reinterpret_cast<const char*>(value));
        if (text.size() > 20) text.clear();  // not one of Google's numbers
        (key == "uncertified_status" ? read.status : read.until) = std::move(text);
      }
      if (step == SQLITE_DONE) answer = std::move(read);
    }
    sqlite3_finalize(row);  // no-op on nullptr
  }
  sqlite3_close(db);  // after a failed open too; no-op on nullptr
  return answer;
}

int AnswerRefreshGooglePlay(const char* root) {
  if (!android::base::WaitForProperty("sys.boot_completed", "1", std::chrono::minutes(5))) {
    Answer(kInstallFailed, "Android did not finish starting");
    return 1;
  }
  std::string output;
  if (Run({"/system/bin/cmd", "package", "path", "--user", "0", "com.android.vending"}, output) != 0 ||
      output.find("package:") == std::string::npos) {
    Answer(kInstallFailed, "Google Play Store is not installed for the primary Android user");
    return 1;
  }
  if (ReadGsfId().empty()) {
    Answer(kInstallFailed, "Google Play services have not checked in yet");
    return 1;
  }
  // The check-in first: the verdict is Google's signed answer, fetched again once its cache is
  // gone. Removed before the check-in, Play services starting up could fetch it from a server
  // that has not seen the check-in yet, and keep the old answer for days.
  if (const std::string error = CheckInWithGoogle(); !error.empty()) {
    Answer(kInstallFailed, error);
    return 1;
  }
  // Either running package can put the old verdict back. Stop both before changing either file.
  for (const char* package : {"com.android.vending", "com.google.android.gms"}) {
    output.clear();
    if (Run({"/system/bin/cmd", "activity", "force-stop", "--user", "0", package}, output) != 0) {
      Answer(kInstallFailed, std::string("Could not stop ") + package + ": " + Trimmed(output));
      return 1;
    }
  }
  const int store = RemoveVerdictCache(root, {"com.android.vending", "cache"}, "gmscompliance.pb");
  const int services = RemoveVerdictCache(root, {"com.google.android.gms", "files", "gmscompliance", "shared"}, "cache.pb");
  if (store || services) {
    Answer(kInstallFailed, std::string("Could not clear the verdict cache in ") +
                             (store ? "Google Play Store: " : "Google Play services: ") +
                             strerror(store ? store : services));
    return 1;
  }
  // Google's answer, or none at all when it could not be read.
  const std::optional<GoogleAnswer> google = ReadGoogleAnswer();
  Answer(kInstallDone, google ? "android_id=" + ReadGsfId() + "\nuncertified_status=" + google->status +
                                    "\nuncertified_status_expiration_time_ms=" + google->until + "\n"
                              : std::string());
  return 0;
}

// WSA's developer mode as its own switch applies it (protocol.h, kDeveloperMagic).
int AnswerDeveloper(bool enabled) {
  if (!android::base::WaitForProperty("sys.boot_completed", "1", std::chrono::seconds(2))) {
    Answer(kNotReady, "");
    return 0;
  }
  const std::string value = enabled ? "1" : "0";
  std::string output;
  for (const char* setting : {"development_settings_enabled", "adb_enabled"}) {
    if (Run({"/system/bin/cmd", "settings", "put", "global", setting, value}, output) != 0) {
      Answer(kInstallFailed, Trimmed(output).empty() ? std::string("Cannot set ") + setting : Trimmed(output));
      return 1;
    }
  }
  (void)Run({"/system/bin/cmd", "settings", "put", "global", "adb_wifi_enabled", "0"}, output);
  (void)Run({"/system/bin/cmd", "package", enabled ? "enable" : "disable",
             "com.android.settings/com.android.settings.Settings$DevelopmentSettingsActivity"},
            output);
  Answer(kInstallDone, "");
  return 0;
}

// --- Android's start with a screen lock (protocol.h, kLockPort) -----------------------------------

constexpr char kCeAvailable[] = "sys.user.0.ce_available";  // vold: user 0 is unlocked
std::mutex g_lockWrite;  // the watcher's states and the answers share the connection

void SendLock(const uint8_t* bytes, size_t size) {
  std::lock_guard guard(g_lockWrite);
  (void)WriteAll(1, bytes, size);
}

bool UserUnlocked() { return android::base::GetProperty(kCeAvailable, "") == "true"; }

// The kind of user 0's credential from LockSettingsService's dump ("CredentialType: PIN"), read
// without checking any credential, so it spends no attempt; 0 without one.
uint8_t CredentialKind() {
  std::string output;
  (void)Run({"/system/bin/dumpsys", "lock_settings"}, output, 1 << 20);
  const size_t user = output.find("User 0");
  const size_t at = output.find("CredentialType:", user == std::string::npos ? 0 : user);
  if (at == std::string::npos) return kLockPassword;  // locked all the same: ask for any text
  std::string kind = output.substr(at + 15, output.find_first_of("\r\n", at) - at - 15);
  kind.erase(0, kind.find_first_not_of(' '));
  std::transform(kind.begin(), kind.end(), kind.begin(), [](unsigned char c) { return static_cast<char>(tolower(c)); });
  if (kind.rfind("none", 0) == 0) return 0;
  if (kind.rfind("pin", 0) == 0) return kLockPin;
  if (kind.rfind("pattern", 0) == 0) return kLockPattern;
  return kLockPassword;
}

// At the end of the boot: locked (and how) or not; later the unlock, however it came.
// Microsoft's SystemApp: IWsaSystemApp's second transaction, waitForInitialized, returns once the
// app is initialized, which is when it starts sending WsaClient its heartbeat.
constexpr char kSystemApp[] = "com.microsoft.windows.systemapp.IWsaSystemApp";
constexpr uint32_t kWaitForInitialized = 2;

void WaitForSystemApp() {
  // waitForService hears of the service through a callback, so it needs binder threads.
  android::ProcessState::self()->startThreadPool();
  const android::String16 name(kSystemApp);
  const android::sp<android::IBinder> service = android::defaultServiceManager()->waitForService(name);
  if (service == nullptr) return;
  android::Parcel data, reply;
  data.writeInterfaceToken(name);
  (void)service->transact(kWaitForInitialized, data, &reply);
}

void WatchLock() {
  (void)android::base::WaitForProperty("sys.boot_completed", "1");
  bool locked = false;
  if (!UserUnlocked()) {
    // A user without a credential is unlocked by Android itself, just now or in a moment.
    if (const uint8_t kind = CredentialKind(); kind != 0 && !UserUnlocked()) {
      const uint8_t state[2] = {kLockLocked, kind};
      SendLock(state, sizeof state);
      locked = true;
    }
    (void)android::base::WaitForProperty(kCeAvailable, "true");
  }
  const uint8_t state = kLockUnlocked;
  SendLock(&state, 1);
  if (!locked) return;
  // SystemApp is not direct-boot aware: it starts only now, and WsaClient, which ends a session
  // without its heartbeat, is told when the heartbeat comes again.
  WaitForSystemApp();
  const uint8_t booted = kLockBooted;
  SendLock(&booted, 1);
}

// Clears a secret where the compiler cannot drop the stores (bionic has no explicit_bzero).
void Wipe(std::string& text) {
  volatile char* p = text.data();
  for (size_t i = 0; i < text.size(); ++i) p[i] = 0;
}

// Checks the credential as Android's lock screen does; a right one unlocks the user (WatchLock
// then reports it). The command's message repeats a wrong credential: it never leaves here.
uint8_t VerifyCredential(std::string& credential) {
  if (UserUnlocked()) return kLockVerified;
  std::vector<std::string> args = {"/system/bin/cmd", "lock_settings", "verify", "--old", credential, "--user", "0"};
  std::string output;
  const int code = Run(args, output);
  uint8_t answer = kLockError;
  if (code == 0 && output.find("verified successfully") != std::string::npos) answer = kLockVerified;
  else if (output.find("hrottled") != std::string::npos) answer = kLockThrottled;
  else if (output.find("didn't match") != std::string::npos) answer = kLockWrong;
  Wipe(args[4]);
  Wipe(output);
  Wipe(credential);
  return answer;
}

int LockFromHost() {
  std::thread(WatchLock).detach();
  for (;;) {
    uint8_t request = 0;
    uint8_t length[2] = {};
    if (!ReadAll(0, &request, 1)) _exit(0);  // the host or WSA ended the connection
    if (request != kLockVerify || !ReadAll(0, length, 2)) _exit(1);
    const size_t size = length[0] | length[1] << 8;
    if (size == 0 || size > kLockMaxCredential) _exit(1);
    std::string credential(size, '\0');
    if (!ReadAll(0, credential.data(), size)) _exit(0);
    const uint8_t answer = VerifyCredential(credential);
    SendLock(&answer, 1);
  }
}

int InstallFromHost() {
  InstallHeader header;
  if (!ReadAll(0, &header, sizeof header)) return 1;  // the host went away
  const bool query = header.magic == kQueryMagic, list = header.magic == kListMagic;
  const bool manage = header.magic == kUninstallMagic || header.magic == kClearMagic;
  const bool developer = header.magic == kDeveloperMagic;
  if (header.magic == kRefreshGooglePlayMagic) {
    if (header.version != kInstallVersion || header.packageLength != 0 || header.count != 0) {
      Answer(kInstallInvalid, "Unsupported request");
      return 1;
    }
    return AnswerRefreshGooglePlay("/data/data");
  }
  if (header.magic == kInstalledPackagesMagic) {
    if (header.version != kInstallVersion || header.packageLength != 0 || header.count != 0) {
      Answer(kInstallInvalid, "Unsupported request");
      return 1;
    }
    if (!android::base::WaitForProperty("sys.boot_completed", "1", std::chrono::seconds(2))) {
      Answer(kNotReady, "");
      return 0;
    }
    std::string packages;
    const int code = Run({"/system/bin/cmd", "package", "list", "packages", "--user", "0"}, packages, 1 << 20);
    if (code != 0 || packages.empty() || packages.size() > UINT16_MAX) {
      Answer(kInstallFailed, "Could not read the complete Android package list");
      return 1;
    }
    Answer(kInstallDone, packages);
    return 0;
  }
  if (developer) {
    if (header.version != kInstallVersion || header.packageLength != 0 || header.count > 1) {
      Answer(kInstallInvalid, "Unsupported request");
      return 1;
    }
    return AnswerDeveloper(header.count == 1);
  }
  if (!query && !list && !manage && (header.magic != kInstallMagic || header.count == 0 || header.count > kInstallMaxFiles)) {
    Answer(kInstallInvalid, "Unsupported request");
    return 1;
  }
  if (header.version != kInstallVersion || (!list && header.packageLength == 0) || header.packageLength > kInstallMaxName) {
    Answer(kInstallInvalid, "Unsupported request");
    return 1;
  }
  std::string package(header.packageLength, '\0');
  if (!package.empty() && (!ReadAll(0, package.data(), package.size()) || !ValidPackage(package))) {
    Answer(kInstallInvalid, "Invalid package name");
    return 1;
  }
  if (query) return AnswerQuery(package);
  if (list || manage) {
    if (!android::base::WaitForProperty("sys.boot_completed", "1", std::chrono::minutes(5))) {
      Answer(kInstallFailed, "Android did not finish starting");
      return 1;
    }
    if (list) return AnswerList();
    return AnswerManage(header.magic == kUninstallMagic ? "uninstall" : "clear", package);
  }

  // A folder of its own, only for root, removed whatever happens.
  const std::string staging = std::string(kStagingRoot) + "/wsa-rust-install-" + std::to_string(getpid());
  RemoveTree(staging);
  if (mkdir(staging.c_str(), 0700) != 0) {
    Answer(kInstallFailed, std::string("Cannot create ") + staging + ": " + strerror(errno));
    return 1;
  }
  struct Staged {
    InstallKind kind;
    std::string name, path;
  };
  std::vector<Staged> files;
  uint64_t total = 0;
  std::vector<uint8_t> buffer(1 << 20);
  for (uint32_t i = 0; i < header.count; ++i) {
    InstallFile file;
    if (!ReadAll(0, &file, sizeof file) || (file.kind != kInstallApk && file.kind != kInstallObb) || file.nameLength == 0 ||
        file.nameLength > kInstallMaxName || file.size > kInstallMaxBytes - total) {
      RemoveTree(staging);
      Answer(kInstallInvalid, "Invalid file entry");
      return 1;
    }
    std::string name(file.nameLength, '\0');
    if (!ReadAll(0, name.data(), name.size()) || !ValidName(name)) {
      RemoveTree(staging);
      Answer(kInstallInvalid, "Invalid file name");
      return 1;
    }
    for (const Staged& s : files)
      if (s.name == name) {
        RemoveTree(staging);
        Answer(kInstallInvalid, "A file name repeats: " + name);
        return 1;
      }
    const std::string path = staging + "/" + name;
    const int fd = open(path.c_str(), O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC | O_NOFOLLOW, 0600);
    bool ok = fd >= 0;
    for (uint64_t left = file.size; ok && left;) {
      const size_t chunk = static_cast<size_t>(std::min<uint64_t>(left, buffer.size()));
      ok = ReadAll(0, buffer.data(), chunk) && WriteAll(fd, buffer.data(), chunk);
      left -= chunk;
    }
    if (fd >= 0 && close(fd) != 0) ok = false;
    if (!ok) {
      RemoveTree(staging);
      Answer(kInstallFailed, std::string("Receiving ") + name + " failed: " + strerror(errno));
      return 1;
    }
    total += file.size;
    files.push_back({static_cast<InstallKind>(file.kind), name, path});
  }
  const uint8_t received = kInstallReceived;
  (void)WriteAll(1, &received, 1);

  // wsa-elevated listens from early in the boot, the package manager comes with system_server:
  // WSA-Rust may have started Android for this very installation. A property wait, no polling.
  if (!android::base::WaitForProperty("sys.boot_completed", "1", std::chrono::minutes(5))) {
    RemoveTree(staging);
    Answer(kInstallFailed, "Android did not finish starting");
    return 1;
  }

  // The package manager reads the files from this root process (as from `adb install-multiple`).
  std::vector<std::string> args = {"/system/bin/cmd", "package", "install", "-r"};
  for (const Staged& s : files)
    if (s.kind == kInstallApk) args.push_back(s.path);
  if (args.size() == 4) {
    RemoveTree(staging);
    Answer(kInstallInvalid, "No APK to install");
    return 1;
  }
  std::string output;
  const int code = Run(args, output);
  output = Trimmed(output);
  if (code != 0 || output.find("Success") == std::string::npos) {
    RemoveTree(staging);
    Answer(kInstallFailed, output.empty() ? "The package manager did not run" : output);
    return 1;
  }
  for (const Staged& s : files) {
    if (s.kind != kInstallObb) continue;
    std::string error;
    if (!PlaceObb(package, s.path, s.name, error)) {
      RemoveTree(staging);
      Answer(kInstallFailed, error);
      return 1;
    }
  }
  RemoveTree(staging);
  Answer(kInstallDone, output);
  return 0;
}

}  // namespace

int main(int argc, char** argv) {
  if (getuid() != 0) return 126;
  if (argc == 2 && strcmp(argv[1], "--gsf-id") == 0) return PrintGsfId();
  if (argc == 2 && strcmp(argv[1], kInstallOption) == 0) {
    signal(SIGPIPE, SIG_IGN);
    const gid_t rootGroup = 0;
    setgroups(1, &rootGroup);
    umask(077);
    if (chdir("/") != 0) return 126;
    return InstallFromHost();
  }
  if (argc == 2 && strcmp(argv[1], kLockOption) == 0) {
    signal(SIGPIPE, SIG_IGN);
    const gid_t rootGroup = 0;
    setgroups(1, &rootGroup);
    if (chdir("/") != 0) return 126;
    return LockFromHost();
  }
  if (argc < 8) return 126;
  const int pidfd = ParseInt(argv[1]);
  const int fds[3] = {ParseInt(argv[2]), ParseInt(argv[3]), ParseInt(argv[4])};
  const bool terminal = strcmp(argv[5], "1") == 0;
  if (pidfd < 0 || fds[0] < 0 || fds[1] < 0 || fds[2] < 0) return 126;

  int taken[3];
  for (int i = 0; i < 3; ++i) {
    taken[i] = static_cast<int>(syscall(__NR_pidfd_getfd, pidfd, fds[i], 0));
    if (taken[i] < 0) return 125;  // the client went away
  }
  for (int i = 0; i < 3; ++i) {
    if (dup2(taken[i], i) < 0) return 125;
  }
  for (int i = 0; i < 3; ++i) {
    if (taken[i] > 2) close(taken[i]);
  }
  close(pidfd);

  // Root as root logs in: none of the daemon's supplementary groups.
  const gid_t rootGroup = 0;
  setgroups(1, &rootGroup);
  setsid();
  if (terminal) ioctl(0, TIOCSCTTY, 0);
  if (chdir(argv[6]) != 0 && chdir("/") != 0) return 126;
  signal(SIGPIPE, SIG_DFL);  // the daemon ignores it, and an ignored signal stays ignored across exec
  execv(argv[7], argv + 7);
  fprintf(stderr, "0: %s: %s\n", argv[7], strerror(errno));
  return 127;
}
