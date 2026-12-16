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

// Root for apps, confirmed on Windows with Windows Hello.
//
//   0 (in the app's process)  --unix socket /dev/socket/wsa_elevate-->  wsa-elevated (daemon)
//   wsa-elevated  --vsock "WSEV"-->  WSA-Rust.exe host (Windows Hello with the app and the command)
//   granted: wsa-elevated starts wsa-elevate-exec, whose executable enters the elevated domain;
//   it takes the client's terminal or stdio from the client process itself (pidfd_getfd) and
//   runs the command. The client relays the terminal, the exit status and, without a terminal,
//   signals - no descriptor of the app ever passes through the daemon.
//
// The daemon learns who asks from the kernel (SO_PEERCRED), never from the request.
#pragma once

#include <stdint.h>

namespace wsa::elevate {

constexpr char kSocketName[] = "wsa_elevate";  // /dev/socket/wsa_elevate, created by init
constexpr char kSocketPath[] = "/dev/socket/wsa_elevate";
constexpr char kLauncher[] = "/system_ext/bin/wsa-elevate-exec";

constexpr uint32_t kRequestMagic = 0x4c455357;  // 'W','S','E','L'
constexpr uint32_t kVersion = 1;
constexpr uint32_t kMaxStrings = 256 * 1024;
constexpr uint32_t kMaxCount = 4096;

// client -> daemon, followed by `length` bytes: cwd\0, argc arguments\0, envc variables\0.
struct Request {
  uint32_t magic = kRequestMagic;
  uint32_t version = kVersion;
  int32_t fds[3] = {0, 1, 2};  // the client's descriptors that become 0, 1 and 2 of the command
  int32_t terminal = 0;        // 1: fds[0] is a terminal of its own (a pty) to make controlling
  uint32_t argc = 0;           // 0: an interactive shell
  uint32_t envc = 0;
  uint32_t length = 0;
};

// daemon -> client: one byte; kExited is followed by the int32 wait status.
enum Reply : uint8_t {
  kGranted = 'G',
  kDenied = 'D',
  kUnavailable = 'U',  // root for Android apps is off in WSA-Rust, or its host is not running
  kBusy = 'B',
  kNoHello = 'H',      // Windows Hello is not set up on Windows
  kInvalid = 'I',
  kFailed = 'F',
  kExited = 'X',
};

// client -> daemon after kGranted (no terminal of its own): kSignal, then the int32 signal.
constexpr uint8_t kSignal = 'S';

// The Google Services Framework ID for WSA-Rust's "Register this PC with Google Play"
// notification (device/wsa/wsa_x86_64/registration). Current Play services give it only to
// Google-signed apps, so that app asks here: client -> daemon the four bytes "GFID"; daemon ->
// client kGranted, one length byte and the decimal ID, or kDenied / kFailed. No Windows Hello:
// it is the ID the user copies to Google's registration page, given to that one app only.
constexpr uint32_t kGsfIdMagic = 0x44494647;  // 'G','F','I','D'
constexpr char kRegistrationPackage[] = "org.wsanext.registration";

// The same app asks for the notice on Windows: a click on Android's own notification does not
// come back to Android there. Client -> daemon "RGWN"; the daemon reads the ID itself and hands it
// to WSA-Rust on Windows over vsock port "WSRG" (daemon -> host "RGID", one length byte, the
// decimal ID; host -> daemon one byte), whose notification copies the ID and opens Google's page
// in the Windows browser. Daemon -> client: that byte - kRegistrationShown, kRegistrationDone
// (registered from Windows before), kRegistrationNotShown (no icon to show it) - or kUnavailable
// (no WSA-Rust host), kDenied, kFailed (no ID yet). The daemon also offers the ID on its own each
// time the host connects, so a host started while Android runs has it too.
constexpr uint32_t kRegisterOnWindowsMagic = 0x4E574752;  // 'R','G','W','N'
constexpr uint32_t kRegistrationPort = 0x57535247;        // "WSRG"
constexpr uint8_t kRegistrationShown = 'S';
constexpr uint8_t kRegistrationDone = 'O';  // not 'D': kDenied
constexpr uint8_t kRegistrationNotShown = 'N';
constexpr char kGsfIdOption[] = "--gsf-id";  // wsa-elevate-exec --gsf-id prints it

// Installing Android apps from Windows (WSA-Rust.exe install-apk, a double click on an .apk, .apks
// or .xapk file): WSA-Rust on Windows connects to vsock port "WSAP" and sends an InstallHeader,
// the package name (for its OBB folder), then for each file an InstallFile, its name and its bytes.
// The daemon takes connections from the Windows host only (peer CID 2) and hands the connection to
// wsa-elevate-exec --install, which stores the files, installs the APKs with the package manager
// (as `adb install-multiple` does) and moves the OBB files to Android/obb/<package>. It answers
// kInstallReceived alone once every byte arrived, then the result: one status byte, a uint16
// length and the package manager's message.
// All numbers little-endian.
constexpr uint32_t kInstallPort = 0x57534150;   // "WSAP"
constexpr uint32_t kInstallMagic = 0x49415357;  // 'W','S','A','I'
constexpr uint32_t kInstallVersion = 1;
constexpr uint32_t kInstallMaxFiles = 64;
constexpr uint32_t kInstallMaxName = 255;
constexpr uint64_t kInstallMaxBytes = 16ULL << 30;  // in all
constexpr char kInstallOption[] = "--install";

struct InstallHeader {
  uint32_t magic = kInstallMagic;
  uint32_t version = kInstallVersion;
  uint32_t count = 0;          // files that follow
  uint32_t packageLength = 0;  // bytes of the package name right after this header
};

enum InstallKind : uint32_t {
  kInstallApk = 0,  // the base APK or a split
  kInstallObb = 1,  // an expansion file: Android/obb/<package>/<name>
};

struct InstallFile {
  uint32_t kind = kInstallApk;
  uint32_t nameLength = 0;  // then the name: [A-Za-z0-9._-], not starting with '.'
  uint64_t size = 0;        // then that many bytes
};

enum InstallStatus : uint8_t {
  kInstallReceived = 'R',  // every file arrived; the package manager installs them now
  kInstallDone = 'O',
  kInstallFailed = 'F',    // the package manager refused (its message follows)
  kInstallInvalid = 'I',   // the request was malformed
  kNotInstalled = 'N',     // a query: the package is not installed
  kNotReady = 'U',         // a query: Android has not finished starting
};

// Which version of an app is installed, asked before the dialog on Windows shows: the same
// connection with a QueryHeader (an InstallHeader with this magic and no files) and the package
// name. The answer: kInstallDone with "<versionCode>\n<versionName>", or kNotInstalled, or
// kNotReady - a query never waits for the end of the boot.
constexpr uint32_t kQueryMagic = 0x51415357;  // 'W','S','A','Q'

// The user's apps, managed from Windows (WSA-Rust.exe apps, uninstall-apk, clear-data): the same
// header with these magics; the package name is empty for the list. They wait for the end of the
// boot as an installation does. Answers: kInstallDone with the list ("<package> <versionCode>
// <label>" lines; the label, last as it may have spaces, is left out when the list would not fit
// in one answer) or the package manager's message, kInstallFailed with its message.
constexpr uint32_t kListMagic = 0x4C415357;       // 'W','S','A','L'
constexpr uint32_t kUninstallMagic = 0x55415357;  // 'W','S','A','U'
constexpr uint32_t kClearMagic = 0x43415357;      // 'W','S','A','C'
// All installed packages for user 0, including system apps. The answer keeps pm's package: lines.
constexpr uint32_t kInstalledPackagesMagic = 0x50415357;  // 'W','S','A','P'
// Refreshes the compliance verdict caches for Google Play on the primary user after registration
// and has Play services check in with Google at once (the answer waits for the check-in).
// The header has no package name or files. The guest chooses both packages and both cache paths.
// kInstallDone carries Google's answer at that check-in, one "name=value\n" line each:
// android_id, uncertified_status ("1" while Google lets the ID in) and
// uncertified_status_expiration_time_ms (until when); a value is empty when Play services keep
// none. An empty text: the answer could not be read, or an image from before it.
constexpr uint32_t kRefreshGooglePlayMagic = 0x47415357;  // 'W','S','A','G'

// WSA's developer mode switched from WSA-Rust while Android runs (no restart): the same header
// with this magic, `count` 1 (on) or 0 (off) and no package name. Android gets what WSA's own
// switch gives it (Microsoft's SettingsRedirectionHandler.setDeveloperMode): Developer options
// and adb on or off, adb over Wi-Fi off; adbd listens on vsock 5555 (WSA's vendor init), which
// WSA-Rust's host relays to 127.0.0.1:58526. Answers: kInstallDone, kNotReady (Android is still
// starting: WSA applies its setting itself when it has), kInstallFailed with the message.
constexpr uint32_t kDeveloperMagic = 0x44415357;  // 'W','S','A','D'

// Android's start with a screen lock (#172). Until the user's PIN, password or pattern is entered
// after a start, Android keeps the user locked and starts no app that is not direct-boot aware -
// Microsoft's SystemApp among them, without which WSA shows no Android window at all. So the
// credential is asked for on Windows: WSA-Rust's host connects to vsock port "WSLK" at every start
// of WSA (the daemon takes the Windows host only, peer CID 2, and hands the connection to
// wsa-elevate-exec --lock as its descriptors 0 and 1). At the end of the boot the exec tells
// kLockUnlocked, or kLockLocked and the kind of credential (one more byte). While locked, the host
// sends kLockVerify, a uint16 length and the credential as typed (UTF-8; a pattern as the numbers
// of its dots, 1 to 9 row by row); the exec checks it with LockSettingsService, as Android's own
// lock screen does (cmd lock_settings verify), and answers kLockVerified, kLockWrong,
// kLockThrottled (too many wrong ones: Android makes the user wait) or kLockError. Once the user
// is unlocked, however that happened, it sends kLockUnlocked, and after a locked start
// kLockBooted once SystemApp is initialized. Until then the host keeps WsaClient from ending the
// session for SystemApp's missing heartbeat. The connection stays open until the host or WSA ends
// it: a closed one would be connected again at once.
constexpr uint32_t kLockPort = 0x57534C4B;  // "WSLK"
constexpr char kLockOption[] = "--lock";
constexpr uint8_t kLockUnlocked = 'U';
constexpr uint8_t kLockLocked = 'L';
constexpr uint8_t kLockPin = 'P';
constexpr uint8_t kLockPassword = 'W';
constexpr uint8_t kLockPattern = 'T';
constexpr uint8_t kLockVerify = 'V';
constexpr uint8_t kLockVerified = 'O';
constexpr uint8_t kLockWrong = 'X';
constexpr uint8_t kLockThrottled = 'R';
constexpr uint8_t kLockBooted = 'B';
constexpr uint8_t kLockError = 'F';
constexpr uint32_t kLockMaxCredential = 256;

// The device's serial number (ro.serialno), its own for every installation: WSA-Rust on Windows
// keeps a random seed for the Windows user under DPAPI and derives the number from it
// (src/host/Identity.h). At every start of WSA it connects to vsock port "WSID" and sends
// kIdentityMagic, one length byte and the number: 6 to 20 of 0-9 and A-Z. The daemon takes it from
// the Windows host only (peer CID 2), keeps it in persist.wsa.serialno, from which init sets
// ro.serialno (init.wsa-rust.rc), and answers kIdentityStored or kIdentityRefused. The host then
// keeps the connection open until it or WSA ends: a closed one would be connected again.
constexpr uint32_t kIdentityPort = 0x57534944;   // "WSID"
constexpr uint32_t kIdentityMagic = 0x4F4E5253;  // 'S','R','N','O'
constexpr uint8_t kIdentityStored = 'K';
constexpr uint8_t kIdentityRefused = 'E';

}  // namespace wsa::elevate
