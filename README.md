# WSA-Rust

**English** · [Español](README.es.md)

<div align="center">

![WSA-Rust](images/wsa.webp)

</div>

> **WSA-Rust** is the Rust version of [WSA-Next](https://github.com/wesmar/wsa-next) by Marek Wesołowski
> (wesmar), a separate product. The C++ original is in that repository; `legacy/` in the comments of
> this one means its Windows app.

> [!WARNING]
> **State of the project (December 2026): for testing.** WSA-Rust has no published release yet, so
> there is nothing to download: [build it](#the-windows-app-wsa-rustexe) and install Android from
> the mirror of the original project (**Source › kvc.pl mirror**, or `install --source mirror`).
> It has been installed on one Windows 11 PC, where Android starts and the Wi-Fi, Google Play
> registration, fingerprint and screen lock bridges connect. USB, Bluetooth, NFC, the modem, the
> keymapper, root, backup, update and uninstall have tests, but nobody has tried the Rust version
> of them with a running Android. The sections below describe what the program does by design; what
> they say was tested was tested with WSA-Next.

Android 15 for the **Windows Subsystem for Android 2407** host, built from AOSP source
(`android-15.0.0_r36`, build `BP1A.250505.005.D1`).

Microsoft ended WSA with Android 13 (`2407.40000.4.0`). The Windows side of WSA
(`WsaClient`, `WsaService`, the Hyper-V VM and the vendor partition with the
Windows HALs) still works on current Windows 11, so the Android side can move on by
itself. WSA-Rust replaces the Android **system**, **system_ext**, **product** images
and the **Linux 6.18.64.1 LTS kernel** (built from Microsoft's `linux-msft-wsl-6.18.y`
baseline with Android 15 ACK ports), while keeping Microsoft's Windows host and vendor partition.

> [!IMPORTANT]
> **New in 0.3.7: KernelSU-Next.** Root from the kernel, next to `0` and Magisk: `su` for the
> apps you grant it in the official KernelSU-Next app, App Profiles, and modules (metamodules,
> Zygisk, LSPosed-style frameworks). Its kernel module is built with our kernel and sits unloaded
> in the signed images until you turn the mode on. See [KernelSU-Next mode](#kernelsu-next-mode).

**Download:** once there is a release, `WSA-Rust.msi` (installer) or `WSA-Rust.zip` (portable) from [Releases](https://github.com/rtaparay/wsa/releases). What changed, for the app and for the Android image separately: [CHANGELOG.md](CHANGELOG.md).

## Quick start

New to WSA? These are the steps and the commands, as they are typed. Run `WSA-Rust.msi` (or
unpack `WSA-Rust.zip`); it installs `WSA-Rust.exe` and its 20 language files into
`C:\Program Files\WSA`, and `WSA-Rust.exe` fetches the Android 15 images on its own. Until WSA-Rust
publishes a release, build both files yourself and choose **Source › kvc.pl mirror** first.

Uninstall WSA-Next and Microsoft's WSA before: all of them are the same Windows package, so only
one can be installed. Back up the Android data you want to keep.

It needs 64-bit Windows 11, version 21H2 or newer: 26H2 is the current release it is tested on,
and current Windows Insider builds work as well. Still on Windows 10 (version 2004 or newer)? A
separate, legacy build installs the same Android release:
[WSA-Next for Windows 10](https://github.com/wesmar/wsa-next/releases/tag/windows10).
Windows on ARM (Snapdragon X)? WSA-Rust builds for ARM64 but has not been tried there; WSA-Next
has `WSA-Next-arm64.msi` in its experimental
[ARM64 preview](https://github.com/wesmar/wsa-next/releases/tag/arm64-preview). Android starts
and runs 64-bit apps on Snapdragon X. Apps with native code need an `arm64-v8a` build.
Share test results in [Discussion #24](https://github.com/wesmar/wsa-next/discussions/24).

**1. Install.** Run `WSA-Rust.msi`, then press **Install** in WSA-Rust. Windows asks for administrator rights;
WSA-Rust may ask to turn on developer mode and the Virtual Machine Platform (then Windows
restarts once). When it is done, Android apps open as normal Windows windows.

**The first start takes a few minutes - that is normal.** Android sets itself up the way a new
phone does: it prepares every preinstalled app and its user data, so the fans may spin for a
while. In the WSA settings, **Apps** shows "0 apps found" until Android has started, and the
apps then appear one by one (YouTube, the largest, comes last) - in the list and in the Start
menu. Later starts take seconds.

**Register the PC with Google once.** For Google, a new WSA-Rust installation is a new device
that is not certified, and Google Play works fully only after the device is registered. WSA-Rust
makes that a 30-second job: as soon as Play services have the device's ID, WSA-Rust shows the
Windows notification **"Register this PC with Google Play"**. Click it: the ID goes to the
Windows clipboard and <https://www.google.com/android/uncertified> opens in your Windows
browser. Sign in with your Google account, paste the ID, press **Register**. The notification
comes back after every start until you have clicked it. The same is always at hand: the
**Register…** button in the window's **This PC** card (row **Google Play**), **Android › Google Play › Register
with Google Play…**, the menu of WSA-Rust's notification-area icon, or
`WSA-Rust.exe register`. When Android has not handed the ID over yet, WSA-Rust starts it and
opens the page as soon as the ID arrives.

If Google accepts the ID but the certification screen persists, choose **Android › Google Play › Refresh
Google Play check** or run `WSA-Rust.exe refresh-google-play`. Then open Play Store so it checks
with Google again. This refresh clears the two cached verdict files and has Play services check
in with Google at once. On their own they check in only every 6.5 days, and a registration
reaches the device only at a check-in, so without it Play Store could keep refusing a registered
ID for days (#136). The device ID and your sign-in stay as they are. If Games, Books or Kids in
Play Store still say "Authentication is required", remove the Google account in Android's
settings and sign in again, so it gets fresh sign-in tokens after the check-in.

The refresh also shows Google's own answer from that check-in, so you don't have to guess
(#148). Play services keep it as `uncertified_status` with an expiry time. Google lets a new ID
nobody registered in for about a day, and a registered one for about 75 days. The **Google
Play** row then says **allowed by Google until** that time. It stays a to-do while less than a
week is left, which is the normal state of a new installation before registration. When Google
does not let the ID in at all, the row says **not allowed by Google** and WSA-Rust offers to
register it right away. A registration made a few minutes earlier may still be in progress at
Google, so refresh again a bit later before registering a second time. `WSA-Rust.exe status`
shows the same answer, and `refresh-google-play` ends with exit code 1 when Google does not
allow the ID.

```mermaid
%%{init: {"flowchart": {"curve": "basis"}} }%%
flowchart LR
    classDef droid fill:#052e1a,stroke:#3ddc84,stroke-width:2px,color:#ecfdf5
    classDef win fill:#0f172a,stroke:#38bdf8,stroke-width:1.5px,color:#f0f9ff
    classDef you fill:#2e1065,stroke:#a78bfa,stroke-width:2px,color:#ffffff

    PS(["Play services<br/>check in with Google"]):::droid --> ID(["WSA-Rust reads<br/>the device ID"]):::droid
    ID -->|"vsock"| N(["Windows notification<br/>Register this PC with Google Play"]):::win
    N -->|"click"| C(["ID in the clipboard<br/>Google's page in your browser"]):::win
    C --> R(["Sign in · paste · Register"]):::you
```

A few minutes later, open the Play Store and sign in (or create an account). Chrome, WebView
and the Play Store then update themselves to the current versions. Google may e-mail a
security alert about a sign-in on a new Android device, and a sign-in before the registration
may be refused as a possible risk: both are Google's usual reaction to a new device - register
first, then sign in again.

A new installation is a new device for Google; an update of WSA-Rust keeps the registration.
The same registration fixes the Play Store screen "Updating Google Play for you - Google Play
will switch to the new language you chose - Couldn't finish the update": until Google knows the
device, the Play Store cannot download its language pack (any language other than English).
Without WSA-Rust's window the ID can also be read with `adb` (turn on **Advanced settings ›
Developer mode** in the WSA settings; `adb` is in Google's SDK Platform-Tools):
`adb root`, then
`adb shell "grep -o 'android_id\">[0-9]*' /data/data/com.google.android.gms/shared_prefs/Checkin.xml"`.

**2. Check Windows Hello** (fingerprint, face or PIN - used for Android's fingerprint sensor and
for root). In a terminal:

```
"C:\Program Files\WSA\WSA-Rust.exe" hello --check     # is Windows Hello set up for me?
"C:\Program Files\WSA\WSA-Rust.exe" hello --test      # show the Windows Hello dialog now
```

If `--check` says it is not set up: Windows **Settings › Accounts › Sign-in options**, add a PIN
(and a fingerprint or face, if your PC has a reader).

Apps that ask for your fingerprint often (a bank, a broker) can be let in without asking again
for a while after one confirmation: menu **Android › Root and Windows Hello › Remember Windows Hello** (5 or 30 minutes,
or until Windows is locked), or `WSA-Rust.exe hello remember 5|30|lock --yes`. It is off by
default and at your own responsibility: whoever uses the unlocked PC meanwhile gets in too.
Locking Windows (Win+L), sleep with a sign-in and signing out always end it, and root for
Android apps (`0`) still asks every time.

Need a **screen lock** in Android? Some apps and work accounts want one (Google Workspace, for
example). From 0.4.0 Android can have its own PIN, password or pattern: set it in Android's
settings (**Android › Root and Windows Hello › Screen lock for Android** explains it and opens
them). Android then locks with Windows and when it starts. Unlocking Windows unlocks Android too
when Windows Hello is linked as its fingerprint, otherwise a small WSA window asks for the PIN.
After a start it always asks for the PIN first, like a phone after a restart: from 0.4.1
WSA-Rust asks for it in a Windows window, as Android shows no window of its own until then.
Keep the PIN safe: Android can't be unlocked without it.

**3. Bluetooth for Android** (optional): menu **Bluetooth › Turn on for Android**. Android then sees your PC's
Bluetooth adapter: scan for a BLE device (a smart band, a sensor, a scale) from an Android app.
Classic devices work too: pair them in Android's Bluetooth settings (Windows pairs with them at
the same time and Android asks for the same code), and apps that talk over RFCOMM, such as
serial port terminals, OBD-II adapters and the companion apps of headphones, reach them. Audio
and hands-free stay with Windows.

**NFC for Android** (optional, off by default, from 0.3.9, Discussion #115): menu **Android ›
Hardware › NFC reader for Android**, then turn on NFC in Android's settings if it is off there.
Android then uses the PC's contactless card reader (a PC/SC reader, such as a USB one) as its own
NFC reader: apps read and write NFC tags (NTAG, Ultralight and other Type 2 tags with NDEF) and
talk to contactless cards over ISO-DEP (Type 4 NDEF too). Android can't act as a card, so there
is no tap-to-pay and no card emulation (HCE).

Every Android app with NFC access can read what you put on the reader, so only leave the cards
you want to use in Android there. WSA-Rust picks a reader whose name says it is contactless and
never shares a modem's SIM or Windows Hello's virtual smart cards. `WSA-Rust.exe nfc
--list-readers` shows the readers Windows has, `nfc reader "full reader name"` picks one by hand
(a contact reader too) and `nfc reader auto` goes back. A card stays in a contact reader's slot,
and from 0.4.3 apps reach it fully, PIN checks included (#115: your call, WSA-Rust warns when you
pick such a reader), so wrong tries from an app can block the card: leave only a card you want to
use in Android there. Type 2 tags need a reader with PC/SC's storage card commands; MIFARE
Classic, ISO 15693 and FeliCa are not supported. Under the hood it is NCI 2.0 between Android's
AIDL NFC HAL and the background host, over Hyper-V socket `0x57534E46` (`WSNF`).

**USB devices in Android** (optional, from 0.3.9, #157 and #158): menu **Android › USB devices**
(Ctrl+U), pick a device and press **Connect**. Android sees a USB device, and its apps ask for
USB permission as on a phone. What can go across:

* USB serial adapters that have a COM port in Windows (CH340/CH341, FTDI, CP210x, PL2303, CDC-ACM):
  Windows keeps its own driver, and Android sees a standard CDC-ACM serial device with the same
  VID:PID. Android's Settings don't list USB devices, only apps see them: in Serial USB
  Terminal, for one, open **USB Devices**, pick the **CDC** driver in the device's menu, then
  **Connect** and allow USB access.
* FIDO security keys, only their FIDO part (no keyboard/OTP or smart card part).
* Devices on Windows' WinUSB driver, with their real descriptors: control, bulk and interrupt
  transfers (no isochronous ones, so no webcams or USB audio).

Keyboards, mice, hubs, storage and network adapters are never shared. One device at a time;
**Disconnect** gives it back to Windows, and nothing connects again by itself after unplugging or
a restart. For a vendor-specific device the window can switch Windows to its own WinUSB driver,
if Windows offers it for that device, and put the original driver back later (**Switch to
WinUSB**, **Restore original driver**). WSA-Rust never installs a driver package itself. The
design is explained in
[WSA-Next's src/usb/README.md](https://github.com/wesmar/wsa-next/blob/main/src/usb/README.md); the
Rust code is in `crates/wsa-usb` and `crates/wsa-usbip`. Under the hood it is USB/IP straight over
Hyper-V socket `0x57535542` (`WSUB`) into the kernel's VHCI driver, with no network port at all.

**4. Root for Android apps** (optional, off by default): menu **Android › Root and Windows Hello › Root for apps**, or

```
"C:\Program Files\WSA\WSA-Rust.exe" elevation on
```

Then, in Termux (or `adb shell`):

```
0                          # a root shell; exit with "exit"
0 -c "id"                  # one command as root: prints uid=0(root)
0 pm list packages -3      # the apps you installed, listed by root
0 cat /proc/meminfo        # any program with its arguments
```

Every time, Windows shows a Windows Hello dialog with the app and the command. Touch the
fingerprint reader (or type the PIN) and the command runs; cancel and it does not. Apps that
ask for root by themselves (file managers, AdAway) look for `su`: also turn on
**Android › Root and Windows Hello › 'SU' for root apps** (`elevation su on`). Prefer Magisk? **Android › Root and Windows Hello › Magisk: su,
Zygisk and modules** (`elevation magisk on`) fetches the official Magisk and Android starts it at
every boot (see [Magisk mode](#magisk-mode)). Prefer KernelSU-Next? **Android › Root and Windows
Hello › KernelSU-Next: su and modules** (`elevation kernelsu on`; x64, and ARM64 as a preview) loads its kernel
module from the signed images and fetches its official manager (see
[KernelSU-Next mode](#kernelsu-next-mode)).

Why `0` and not the usual `su`? Apps that refuse to run on rooted devices search for a file
named `su`; WSA-Rust has none, so there is nothing to hide (see
[Why the command is `0`](#why-the-command-is-0-and-not-su)).

**5. Everyday things.** The WSA-Rust icon in the notification area (next to the clock) shows
what runs and has the switches. **Android › Android settings…** (also in the icon's menu, as
**Android Settings** in the Start menu next to the Android apps, and `WSA-Rust.exe settings`)
opens Android's own settings: networks and the SIM, apps, storage, display. **Android › Android
files…** (the same places, **Android Files** in the Start menu, `WSA-Rust.exe files`) opens
Android's own file manager: Downloads, the shared storage, and the PC's drives and folders in
`/sdcard/PC` when they are turned on. WsaClient lists neither of the two anywhere. **Android › Files and drives › Share
Windows folders** (`WSA-Rust.exe share-folders on`) turns on WSA's own "Share user folders", off
by default and hidden among WSA's experimental features: Android then shows your Windows user
folder as **Windows** in its storage, readable and writable by every app you let into storage;
Android restarts to take it. **File › Stop WSA**
frees the memory Android uses; it starts again with the next Android app. **File › Uninstall**
removes WSA-Rust and asks whether to keep your Android apps and data. When a newer Android
release or a newer WSA-Rust is out, the icon gets a small orange dot; the window then offers
**Update** (Android) or **Update app** (WSA-Rust itself, in a few seconds).

| Message | What it means |
|---|---|
| `0: root for Android apps is off` | turn it on in WSA-Rust (step 4) |
| `0: Windows Hello is not set up on Windows` | set up a PIN or fingerprint (step 2) |
| `0: denied on Windows` | the Windows Hello dialog was canceled |
| `0: another request is waiting for Windows Hello` | answer the dialog that is open first |

## What works

Tested on a clean install (fresh userdata) with the WSA-Rust Linux 6.18.64.1 LTS kernel,
the stock vendor partition, SELinux **enforcing** and no manual tweaks:

| Area | State |
|---|---|
| Boot, SELinux enforcing, Linux 6.18.64.1 LTS kernel (`linux-msft-wsl-6.18.y` + ACK ports) | works; from Android 15.0.20261211.2 with kernel stack offset randomization, hardened slab freelists and unprivileged BPF off by default (PR #84) |
| Android apps as Windows windows (open, move, resize, close) | works: Windows animates opening, closing and minimizing as for its own windows, and an app that starts through a launcher trampoline (the Play Store) opens as one window, where it was last |
| Launching apps from Windows (`wsa://package`), Start menu shortcuts after install | works |
| APK install with Windows package verification | works |
| Installing apps from Windows: a double click on an `.apk`, `.apks`, `.apkm` (split APKs) or `.xapk` file (with its OBB game data), without developer mode or adb | works from Android 15.0.20261130.10 and WSA-Next 0.1.5 (see [Android apps from Windows](#android-apps-from-windows)) |
| ARM apps: 32-bit through Intel Houdini (WSA's vendor partition); 64-bit through Houdini, or Google's `ndk_translation` in the Google Play variant | works |
| Current ARM64-only apps built on Chromium (Microsoft Edge 157, with its sandboxed renderers) | works in the Google Play variant |
| Notifications as Windows toasts | works |
| Clipboard Windows to Android | works |
| Windows user folder in Android (`/sdcard/Windows`, virtiofs) | works with WSA's "Share user folders" on (**Android › Files and drives › Share Windows folders**; off by default) |
| Android's storage as a drive in Windows (`Z:`) | works on Windows 11 24H2 and later: **Android › Files and drives › Android's storage as a drive in Windows** (`android-drive on`, off by default), see [Files and drives](#files-and-drives-in-both-directions) |
| Windows drives and folders in Android (`/sdcard/PC`) | works on Windows 10 and 11: **Windows drives in Android** and **Windows folders in Android** in the same submenu (`windows-folders`), with the user's rights, not an administrator's |
| Network (Ethernet with the host's Wi-Fi, metered and roaming state) | works |
| Wi-Fi as Windows sees it | works, read-only: apps see the Wi-Fi network Windows is connected to (`VirtWifi` on a cable) and the access points of Windows' scans (see [Network](#network-the-windows-wi-fi-state-and-the-windows-proxy)) |
| The Windows proxy for Android's apps | works: **Android › Windows integration › Android uses the Windows proxy** (`proxy on`, off by default), also a proxy that listens only on the PC |
| GPU: OpenGL ES 3.0 through gfxstream and ANGLE M154 (built from source) to Direct3D 11 | works |
| GPU: OpenGL ES 3.1 through ANGLE's Vulkan backend on the same GPU, and Vulkan 1.2 for Android apps through Mesa Dozen (built from source) to Direct3D 12 | experimental, off by default: **Android › Performance and graphics › OpenGL ES 3.1 (experimental)** (`gles31 on`) and **Android › Performance and graphics › Vulkan for Android apps (experimental)** (`vulkan-apps on`), see [Host graphics libraries](#host-graphics-libraries); 3DMark Sling Shot Extreme (ES 3.1) and Wild Life (Vulkan) run |
| Hardware video decoding (H.264, HEVC, VP9, AV1 through the Windows host) | works, in Chrome too from Android 15.0.20261202 (Chrome stopped at the first frame before) |
| Audio output and input | works |
| Screen reader: WSA's own TalkBack, turned on and off with Windows Logo Key + Ctrl + T in any Android window, speaking with the voices of Windows | works (missing from the Android releases before 15.0.20261130.2) |
| Crash reports and ANR traces in WSA's Windows diagnostics folder | works |
| Google Play variant: Play services, Play Store, Chrome and Google WebView (x86 and x86_64), all kept current by Google Play; sign-in and new accounts; Google Password Manager for autofill and passkeys; font and emoji updates from Google | works |
| App data backup to the Google account | works (WSA 2407 had no backup service) |
| Bluetooth | the PC's adapter through `WSA-Rust.exe` (**Bluetooth** menu): LE scanning, GATT (reads, writes, notifications, indications), pairing through Windows; classic Bluetooth: discovery and pairing through Windows with Android asking for the same code, SDP, and RFCOMM for serial port and companion app channels (in testing with more devices); headphones that Windows has connected count as connected for Android's audio (A2DP) and headset (HFP) profiles, and Android announces when Windows connects or drops them, so companion apps such as Sennheiser Smart Control and Smart Control Plus find them (from Android 15.0.20261203.2); audio, hands-free calls and HID stay with Windows (WSA 2407 has no Bluetooth) |
| Fingerprint | Windows Hello (fingerprint, face or PIN) as Android's fingerprint sensor, class WEAK (WSA 2407 has none); Android's prompt waits while the Windows Hello dialog asks (from Android 15.0.20261202); the elevated background host asks Windows Hello through a helper with the user's own token, because Windows Hello Face can refuse an elevated caller (WSA-Next 0.2.0) |
| Screen lock | optional PIN, password or pattern (from 0.4.0 and the Android release that comes with it, #172): Android locks with Windows and when it starts, unlocks with Windows when Windows Hello is linked, otherwise a WSA window asks for it; apps and work accounts that need a secure device accept it (WSA 2407 had no screen lock) |
| NFC | the PC's contactless card reader as Android's NFC reader (from 0.3.9, **Android › Hardware › NFC reader for Android**, off by default): NFC tags and contactless cards, no tap-to-pay (WSA 2407 has no NFC) |
| USB devices | one device at a time through **Android › USB devices** (Ctrl+U, from 0.3.9): USB serial adapters, FIDO security keys and WinUSB devices; tested with a CH341A serial adapter (WSA 2407 has no USB) |
| SIM, SMS and MMS | in testing: a PC with a mobile broadband modem gives Android its SIM, network, SMS and MMS (messages in Android's SMS app, such as Google Messages; codes read by apps that sign in with a phone number; pictures in and out through the operator's MMS access point, opened by Windows next to the PC's own connection). No calls and no mobile data in Android: the PC has its own network. Without a modem Android shows no SIM (WSA 2407 has no telephony) |
| Root for apps | `0` - root is uid 0 - confirmed on Windows with Windows Hello for every request, off by default; no Magisk needed, the images stay signed and unchanged. Optional instead: the official Magisk, or **KernelSU-Next** (from 0.3.7, x64; ARM64 as a preview: `su`, App Profiles and modules, see [KernelSU-Next mode](#kernelsu-next-mode)) |
| Keyboard and mouse in games | built-in kernel-level keymapper through `/dev/uinput` over Hyper-V socket (`wsa-touch`, 10 fingers, multi-monitor display association) and a Direct2D overlay on Windows; press `Ctrl+Shift+K` over any Android game to open the live editor and place tap buttons (hold or timed short press via scroll wheel), swipe gestures (draggable direction/distance and scroll-wheel duration), WASD joystick, camera look and MOBA controls (the right mouse button walks the hero to the cursor, skills aim from the hero on the ground, corrected for the camera's slant, and cast on release) onto the screen, with `Ctrl+key` and `Shift+key` combinations, saved as per-package JSON profiles; camera toggles on `` ` ``, `LAlt` frees the cursor temporarily, `F12` toggles the key map; managed under **Android › Keys and mouse in games** or `WSA-Rust.exe keymapper on|off` |
| Hide Android apps from Windows | **Android › Windows integration › Android apps in the Start menu and Settings** (`WSA-Rust.exe apps-in-windows on\|off`): moves Android shortcuts out of the Start menu (Android Settings and Android Files included) and hides Android entries from **Settings › Apps › Installed apps** and Default apps while keeping apps installed and launchable from WSA-Rust's Apps panel; turning it back on restores everything cleanly |
| Android apps in one Start menu folder | **Android › Windows integration › Start menu folder for Android apps** (`WSA-Rust.exe apps-folder <name>\|off`, #53): keeps the Start menu entries of all Android apps, including ones installed later, in one Start menu folder (default name `WSA-Rust`, editable); `off` puts them back in the Start menu itself and removes the empty folder |
| Launch button opens any app | right-click an app in the apps panel › **Use for the Launch button** (`WSA-Rust.exe launch-app <package>\|default`, from 0.4.2, #150): the Launch button and `WSA-Rust.exe launch` open that app instead of the Play Store. A launcher such as Lawnchair works too: its home screen opens in a window and the apps started from it in windows of their own. Leave Microsoft's invisible home app as Android's default home app, and expect a black background (WSA has no wallpaper). An app that is uninstalled later makes Launch start Android as before |

WSA's Houdini (2023) cannot load many current ARM64-only apps (BTI/PAC code, 16 KB
pages, packed libraries such as Edge's `libmsaoaidsec.so`). The Google Play variant
therefore runs 64-bit ARM code through Google's `ndk_translation` (see
[ARM translation](#arm-translation)).

`scripts/android/appcompat-test.ps1` starts every installed app in turn and reports whether it
runs, gets a Windows window, crashes, and which translator runs its native code.
Apps checked with it from Google Play, all without crashes: Chrome, YouTube (VP9 through
WSA's hardware decoder), Spotify, Discord, Gmail, Google Photos, ChatGPT, Allegro and
mBank (native x86_64), Google Authenticator (Java only) and Microsoft Edge (ARM64,
`ndk_translation`). Most current Play apps ship x86_64 code, so the translators matter
mainly for ARM-only apps and games.

## The installer (`WSA-Rust.exe`)

`WSA-Rust.exe` installs and updates WSA-Rust: one native Rust executable (no runtime, about
3 MB) with a Direct2D interface (Windows 11 light and dark themes, Mica, per-monitor DPI) and
the same functions on the command line ([what it is written in](#languages-and-technologies)). It reads a release **manifest**, downloads only the components
that changed, checks them, unpacks them and registers WSA with Windows.

```mermaid
%%{init: {"flowchart": {"curve": "basis"}} }%%
flowchart LR
    classDef step fill:#0f172a,stroke:#38bdf8,stroke-width:1.5px,color:#f0f9ff
    classDef check fill:#2e1065,stroke:#a78bfa,stroke-width:2px,color:#ffffff
    classDef stop fill:#3f1d1d,stroke:#f87171,stroke-width:1.5px,color:#fef2f2
    classDef done fill:#052e1a,stroke:#3ddc84,stroke-width:2px,color:#ecfdf5

    M(["manifest.json<br/>+ signed manifest.cat"]):::step --> V{"Signed by<br/>the publisher?"}:::check
    V -->|"yes"| P(["Plan<br/>only what changed"]):::step
    V -->|"no · built from sources"| W(["Warning"]):::step --> P
    V -->|"no · official exe"| X(["Refused"]):::stop
    P --> D(["Download<br/>WinHTTP · resume · SHA-256"]):::step
    D -->|"while the next one downloads"| U(["Unpack<br/>zstd to name.new · SHA-256"]):::step
    U --> S(["Switch<br/>stop WSA · rename all at once"]):::step
    S --> R(["Register WSA<br/>background host at logon"]):::done
```

| Step | What happens |
|---|---|
| Release | `manifest.json` from GitHub Releases, the kvc.pl mirror, a local test server or any URL (HTTPS; plain HTTP only for `localhost`) |
| Plan | each component (`system`, `system_ext`, `product`, `vendor`, kernel, initrd, the Windows part, the metadata and user data templates) is compared with `wsa-rust.json` in the install folder; unchanged ones are not downloaded |
| Download | WinHTTP, resumed with HTTP range requests after an interruption or on the next start, up to five attempts, SHA-256 of every file; IPv6 falls back to IPv4 at once when the IPv6 route leads nowhere, and after a network error the next attempt switches between HTTP/2 and HTTP/1.1, as some proxies and security programs break HTTP/2 and the request only times out (WinHTTP 12002, #66) |
| Unpack | each component while the next one downloads (from 0.4.0, #171), the biggest first: the order follows Johnson's rule for two stages in a row, so the disk work hides behind the network; one zstd stream per component (`--long=31`), every file to `<name>.new` next to the installed one, bounded by the size in the manifest and checked against its SHA-256 while it is written; the Windows part is a tar unpacked with checked paths (no `..`, drive letters or device names) |
| Switch | only when every component has unpacked: WSA is stopped and all `.new` files are renamed over the installed ones, so a failure or a cancellation leaves the previous release untouched and WSA keeps running while the new one unpacks |
| Windows | developer mode and Virtual Machine Platform when missing (after a question), the dependency packages (VCLibs, UI.Xaml), then the package is registered from the install folder in development mode; a new WSA gets developer mode off (as in the Microsoft Store version) and optional diagnostic data off - otherwise WSA waits at its first start for an answer to that question - and a choice made in WSA's settings is kept |

The package keeps Microsoft's identity (`MicrosoftCorporationII.WindowsSubsystemForAndroid_8wekyb3d8bbwe`):
`WsaClient` and `WsaService` depend on it for `wsa://` links, notifications, Start menu entries
of Android apps and the user data disk in the package's `LocalCache`. An existing WSA (from the
Microsoft Store or another unpacked build) is replaced and the Android apps and their data stay.
The install folder is `%ProgramFiles%\WSA` unless another one is chosen.

Windows lets one user at a time register an unpacked package. When WSA is registered for
another Windows user of the PC, an installation from that user's install folder updates the
files for them (their registration and their background host's logon task stay as they are)
and says so; from another folder it stops before downloading anything, and while their WSA
runs it does not cut it off: they close it first.

`WSA-Rust.exe help` (or `--help`, `/?`) lists every command grouped by topic, in colour and in
columns that fit the console window, plain text when redirected to a file. **Help › Command
line** in the window shows the same list.

```
WSA-Rust.exe                         graphical interface (asks for administrator rights)
WSA-Rust.exe status                  Windows, Virtual Machine Platform, developer mode, installed WSA
WSA-Rust.exe check  [--source s]     what the release offers and what would be downloaded, and
                                     whether a newer WSA-Rust is out
WSA-Rust.exe install [--source s] [--dir folder] [--yes] [--files-only] [--keep-downloads] [--older]
                                     --older: go back to a release older than the installed one
                                     (without it an older source is reported, not installed)
WSA-Rust.exe uninstall [--all] --yes remove WSA-Rust (keeping the Android data, or everything)
WSA-Rust.exe stop                    stop WSA and free its memory; nothing is removed
WSA-Rust.exe verify [folder]         check that the installed Android is an official release, unchanged
WSA-Rust.exe bluetooth               give Android the PC's Bluetooth adapter until Ctrl+C
WSA-Rust.exe nfc [on|off|--list-readers]  give Android the PC's NFC reader (off by default)
WSA-Rust.exe nfc reader <auto|name>      select a PC/SC reader by its full name
WSA-Rust.exe usb --list [--all] | --status | --attach <id> | --detach
WSA-Rust.exe usb --switch-driver <id> | --restore-driver <id>
WSA-Rust.exe hello [--check|--test]  Windows Hello for Android (the bridge, or a check of this PC)
WSA-Rust.exe hello remember [off|5|30|lock] [--yes]
                                     remember a Windows Hello confirmation for Android apps
WSA-Rust.exe elevation [on|off]      root for Android apps, every request confirmed with Windows Hello
WSA-Rust.exe elevation su on|off     also offer root apps su (a link to 0)
WSA-Rust.exe elevation magisk on|off root through the official Magisk instead (su, Zygisk, modules)
WSA-Rust.exe elevation kernelsu on|off
                                     root through KernelSU-Next instead (su, modules; x64, ARM64 preview)
WSA-Rust.exe share-folders [on|off]  WSA's Share user folders: your Windows user folder in Android
WSA-Rust.exe android-drive [on|off]  Android's storage as a drive in Windows (Windows 11 24H2 or later)
WSA-Rust.exe windows-folders [drives on|off | add <folder> | remove <folder>]
                                     Windows drives and folders in Android, at /sdcard/PC
WSA-Rust.exe share [--package <package>] <file>...
                                     hand files to an Android app (Explorer: Send to > Android app)
WSA-Rust.exe auto-stop [on|off]      stop WSA as soon as the last Android window closes
WSA-Rust.exe keep-running [on|off]   keep Android running in the background until WSA is stopped
WSA-Rust.exe proxy [on|off]          Android follows the proxy Windows uses (status: the proxy found now)
WSA-Rust.exe install-apk <file>      install or update an Android app from an .apk, .apks, .apkm or .xapk file
WSA-Rust.exe apk-info <file>         what install-apk would install: the app, its APKs and OBB files
WSA-Rust.exe apps                    the apps you installed: name, package, version code
WSA-Rust.exe uninstall-apk <package> --yes
                                     remove such an app; clear-data <package> --yes clears its data
WSA-Rust.exe memory [default|<GB>]   the memory of WSA's VM, from Android's next start
WSA-Rust.exe developer-mode [on|off|settings]
                                     WSA's developer mode (adb 127.0.0.1:58526); settings opens WSA's page
WSA-Rust.exe keymapper [on|off]      native /dev/uinput keymapper and live editor Ctrl+Shift+K
WSA-Rust.exe apps-in-windows [on|off]
                                     show or hide Android apps in the Start menu and Windows Settings
WSA-Rust.exe apps-folder [<name>|off]
                                     keep the Start menu entries of Android apps in one Start menu folder
WSA-Rust.exe gles31 [on|off]           OpenGL ES 3.1 for Android apps (experimental), from Android's next start
WSA-Rust.exe vulkan-apps [on|off]      Vulkan for Android apps (experimental), from Android's next start
WSA-Rust.exe backup <folder>         copy Android's data (apps, accounts, files) into a new folder there
WSA-Rust.exe restore <folder> --yes  put such a backup back in place of Android's data
WSA-Rust.exe launch                  start Android (opens the app chosen with launch-app, else the Play Store
                                     or Android's Settings)
WSA-Rust.exe launch-app [<package>|default]
                                     the app launch and the Launch button open, a launcher such as Lawnchair too
WSA-Rust.exe settings                open Android's own settings (networks, the SIM, apps, storage)
WSA-Rust.exe files                   open Android's own file manager (Downloads, shared storage, /sdcard/PC)
WSA-Rust.exe register                register this PC with Google Play: the device ID to the clipboard
                                     and Google's page in the browser (starts Android when needed)
WSA-Rust.exe refresh-google-play     check in with Google at once, show until when Google allows the
                                     device ID, clear Google Play's cached verdict (exit code 1: not allowed)
WSA-Rust.exe modem                   the PC's modem as Android sees it (SIM, network, stored messages)
WSA-Rust.exe lng-export|lng-check    language files (see Languages)
```

**File › Back up Android data** (or `backup`) copies Android's data disks - `userdata` (apps,
accounts, files) and `metadata`, from the WSA package's `LocalCache` - into a new folder
`WSA-Rust data <date>` with a `backup.json`, while WSA is stopped. **File › Restore Android data**
(or `restore`) puts such a copy back after a confirmation; the data it replaces moves aside to
`LocalCache\WSA-Rust data before restore` (until the next restore), and comes back by itself when
copying fails. Once Android works with the restored data, **File › Delete the data replaced by the
last restore** (or `discard-previous --yes`) frees that space; the item shows only while there is
something to delete. WSA 2407's disk layout does not encrypt `/data`, so a copy also starts on another
PC; apps that keep keys in Android's keystore (banking apps) may ask to sign in again there.

**Android › Developer tools › Developer mode (adb)** turns adb on or off while Android runs, without a restart:
WSA-Rust sets WSA's own developer mode, Android takes it at once (Developer options and adb, as
from WSA Settings), and the background host relays adb from this PC only, at `127.0.0.1:58526`
(**Copy the adb address**); `adb connect` also starts Android when it is not running. WSA Settings'
switch works side by side on the same setting, and the menu's check mark shows it.
`developer-mode on|off` does the same from a terminal, `developer-mode settings` opens WSA
Settings' developer page. **Android › Files and drives › Open the shared folder**
opens the Windows folder Android sees as `/sdcard/Windows` while folders are shared.
**Android › Performance and graphics › Memory for Android** (or `memory 8`) sets the memory of WSA's VM: WSA's default or
4 to 16 GB, always leaving Windows 4 GB (WSA's own `VMMemoryAllocation`, in bytes, the value WSA
Settings writes for a custom size). WSA reads it when Android starts, so a running Android
restarts.

**File › Install Android app** (Ctrl+O), or dropping `.apk`, `.apks`, `.apkm` and `.xapk` files on
the window, installs them as a double click does (see [Android apps from Windows](#android-apps-from-windows)).
The window runs elevated and Explorer does not; it lets the drop's messages through
(`ChangeWindowMessageFilterEx`), which Windows otherwise blocks between the two.

**Apps** on the menu bar's line (or **View › Android apps**, Ctrl+P) opens a panel with the
Android apps beside the cards: the window grows to the right for it (a maximized one keeps its
size and the panel takes its share) and goes back to its size when the panel closes. The ones
you installed are listed apart from the ones that came with Android, with their icons. Type to search; open, uninstall or clear an app's data, show it in Google Play, put a
shortcut on the desktop or copy its package name; drop app files on it to install them. The
list comes from WSA's Start menu entries and from Android (`cmd package list packages
--show-label`, a frameworks patch); the panel never starts Android, and while Android is off it
remembers which apps were yours.

**View › Theme** follows the Windows app mode (light or dark, switching along with it) or pins
Light or Dark.

Text that does not fit (a long status line, a package name, a component's name in a small
window) shows whole in a small tooltip when the pointer rests on it. The window opens where it
was closed; when the screens changed since (a monitor unplugged, another resolution or scale) it
opens centred on the screen it is on, and it moves back onto the screen when one goes away.

The window, its dialogs and the apps panel work with screen readers through UI Automation:
buttons, the cards' rows, the components, the app list and the log have names, roles and states
(on or off, expanded, selected, position in a list), the keyboard focus is announced, and so are
the status line and what a running installation is doing. After a dialog or Alt+Tab the keyboard
is back where it was.

**File › Stop WSA** (Ctrl+Shift+R, or `stop`) frees what WSA's virtual machine holds (memory,
CPU) without uninstalling anything: Android shuts down the way WSA's own settings do it, the end
of the VM arrives as a Host Compute Service notification, and a VM that has not ended after
30 seconds is terminated. WSA starts again with the next Android app.

On a PC with more memory WSA's default is "Partially running": when Android has been idle for 10 minutes
its VM ends, and WSA starts another at once and keeps it ready (about 470 MB in the process `vmmemWSA`),
so that the next app opens sooner. Windows does not let anyone end that process by hand; **Stop WSA**
does, until something starts Android again. To never keep one ready, choose "As needed" in WSA
Settings › Advanced settings › Memory and performance › Subsystem resources. WsaClient also registers a
Windows background task, `WNSRefreshTimer`, that renews its push channel: it can start Android about once
an hour with no app open, and the VM then ends after the usual 10 minutes. To deny WSA its background
tasks (Windows' "Never" for background apps), run this once in PowerShell, without administrator rights:

```powershell
$k = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\BackgroundAccessApplications\MicrosoftCorporationII.WindowsSubsystemForAndroid_8wekyb3d8bbwe'
Set-ItemProperty $k Disabled 1 -Type DWord
Set-ItemProperty $k DisabledByUser 1 -Type DWord
```

Android still starts when you open one of its apps or start it from WSA-Rust. To allow the tasks again:
`Remove-ItemProperty $k Disabled, DisabledByUser`, with the same `$k`.

WSA's own "As needed" mode ends the VM 10 minutes after the last window closes. **Android › Running in the background › Stop WSA when the
last Android window closes** (or `auto-stop on`, off by default) makes the background host do it
at once: it follows the windows WsaClient shows for Android apps through Windows' window events
and stops WSA when the last one closes. Android started without a window (an app installed from
Windows, the Google Play registration) keeps running. Closing the last window also ends music or
Bluetooth audio an app plays in the background, which is why the option is off by default.

The other way round, **Android › Running in the background › Keep Android running in the background** (or `keep-running on`,
off by default) keeps apps without a window working: messengers, alarms, downloads and music go
on after their window closes, until WSA is stopped, and WSA starts with Windows. It is WSA's own
"Continuous" subsystem resources: the mode WSA Settings stores for WSA, which WsaClient checks
before it ends an idle VM, and the startup task that goes with it, so WSA Settings shows the same
choice. It takes effect at once, also while Android runs; earlier versions set only the startup
task, and WSA still ended the VM after 10 minutes (D#117). Turning it off puts back
the mode that was set before ("As needed" or "Partially running"). The two options exclude each
other: turning one on turns the other off.

**Android › Windows integration › Android uses the Windows proxy** (or `proxy on`, off by default)
gives Android the proxy Windows uses (see [Network](#network-the-windows-wi-fi-state-and-the-windows-proxy)).

The window is only for installing and settings; Bluetooth, Windows Hello and root for Android
live in the background host (`host --background`, started at logon), so closing the window
changes nothing. The host has an icon in the notification area (**Android › Running in the background › Icon in the
notification area**, on by default): its tooltip says whether Android runs, whether Bluetooth is
connected and whether root is on; its menu opens WSA-Rust, Android's settings or its files,
switches Bluetooth, root, su, running in the background, the stop with the last window, the
drives and the Windows proxy, stops WSA or the background services, and opens the log. Every root grant also shows as a
Windows notification, so none goes unseen, and so does the Google Play registration of a new
installation (with **Register with Google Play…** in the menu). The host keeps the device ID
Android hands it at every start, so the window's **Register…** button, the menu item and
`WSA-Rust.exe register` (they signal the named event `Local\WSA-Rust.Host.Register`) work at any
time. The icon follows the host's change notices (WSA's VM up or down, a bridge connected) and
never polls.

**Updates.** A newer Android release or a newer WSA-Rust shows as a small orange dot on the icon,
with a line in its tooltip and its menu (which opens the window); there is no pop-up. The host
reads only the release manifest (about 14 KB with its catalog), at logon and when Windows reports
a change of the network (`NotifyNetworkConnectivityHintChange`), at most once in 20 hours and
only with Internet access; a failed read is silent and the next change of the network tries
again. There is no timer. The window reads the manifest whenever it refreshes and records what
it found for the icon. Nothing is downloaded without a click: a newer Android release through
**Update** as before, a newer WSA-Rust through **Update app** (left of **Donate**, shown only
then) or **Help › Update WSA-Rust…**. That downloads WSA-Rust Setup into
`%ProgramFiles%\WSA\.download` (only administrators write there), checks its size, SHA-256
and publisher signature while holding the file open, stops this session's background host and
runs Windows Installer (`/passive`); Setup replaces `WSA-Rust.exe`, starts the host again, the
Setup file is deleted and WSA-Rust opens again, in a few seconds. Each Setup is a full package
that replaces the previous one (no patches): Windows Installer keeps exactly one copy of it in
`C:\Windows\Installer`. Without Setup (`WSA-Rust.zip`) the button opens the release page.
**Help › Check for updates automatically** turns the host's look off; `check` shows the same.

Pages the window or the host open (the releases, Google's registration page, **Donate**) open
through Explorer: the browser runs with the user's rights, not elevated like WSA-Rust.

### Android apps from Windows

WSA-Rust Setup makes WSA-Rust the program for `.apk`, `.apks`, `.apkm` and `.xapk` files (also listed in
**Settings › Apps › Default apps › WSA-Rust**). A double click shows the app's name, package,
version and size; **Install** sends it to Android with a progress bar, and **Open** starts it
afterwards. No developer mode, no adb, no network port: the file goes the way Windows Hello and
Bluetooth go, over a Hyper-V socket.

While Android runs, the dialog first asks it which version of the app is installed (the same
connection, a question that takes a fraction of a second; WSA is never started just for it):
a newer file offers **Update** with both versions shown, the same version **Reinstall**, and an
older one only a warning, since Android does not replace an app with an older version and the
file would travel for nothing. With Android off, the dialog asks nothing and simply installs.

```mermaid
%%{init: {"flowchart": {"curve": "basis"}} }%%
flowchart LR
    classDef win fill:#0f172a,stroke:#38bdf8,stroke-width:1.5px,color:#f0f9ff
    classDef droid fill:#052e1a,stroke:#3ddc84,stroke-width:2px,color:#ecfdf5
    classDef you fill:#2e1065,stroke:#a78bfa,stroke-width:2px,color:#ffffff

    F(["Double click<br/>.apk · .apks · .apkm · .xapk"]):::you --> O(["WSA-Rust.exe open-apk<br/>not elevated · reads the file"]):::win
    O -->|"named pipe · this session"| H(["background host<br/>elevated · same user only"]):::win
    H -->|"vsock WSAP · starts Android when off"| E(["wsa-elevated<br/>Windows host connections only"]):::droid
    E --> X(["wsa-elevate-exec --install<br/>/data/local/tmp"]):::droid
    X --> PM(["package manager<br/>OBB files to Android/obb"]):::droid
    PM -.->|"answer and progress"| O
```

In detail:

```
WSA-Rust.exe open-apk <file> (not elevated)
    reads the file itself and streams its bytes through the named pipe WSA-Rust.Apk.<session>
background host (elevated, the same user only; medium integrity, no remote clients)
    finds WSA's VM, starts Android when it is not running ("wsa://system"), connects
    to vsock port "WSAP" and relays the bytes both ways; it never opens the user's files
wsa-elevated in Android (connections from the Windows host only)
    hands the connection to wsa-elevate-exec --install: the files go to /data/local/tmp,
    the package manager installs them as `adb install-multiple` would, OBB files move to
    Android/obb/<package> for the app, the package manager's answer goes back
```

What is installed from which file:

| File | What WSA-Rust takes from it |
|---|---|
| `.apk` | the APK |
| `.apks` (bundletool, SAI) and `.apkm` (APKMirror, the current unencrypted ones) | the base APK and the split APKs (`splits/` of bundletool's output; its `standalones/` and `universal.apk` are skipped) |
| `.xapk` (APKPure) | the APKs its `manifest.json` lists, and its expansion files (`Android/obb/<package>/*.obb`) |

Of the native-code splits (`config.x86_64`, `config.arm64_v8a` ...) only those of the best ABI
there is go in, x86-64 first, then x86, then ARM through the translator; every other split
(screen densities, languages, feature modules) goes in as it is. The app's name comes from its
manifest, or from `resources.arsc` when the manifest names a string resource. ZIP64 and
deflated entries are read without any library beyond Mark Adler's `puff` (zlib license,
`third_party/puff`). Updating an installed app works the same way; an app signed with another
key is refused by Android, which says so in the dialog. `install-apk` does the same on the
command line (elevated it reaches Android without the host), and `apk-info` shows what a file
holds without installing it.

### Files and drives in both directions

Three ways, all in **Android › Files and drives**. They go over vsock or virtiofs whatever WSA's
network mode, and nothing outside the PC reaches them.

```mermaid
%%{init: {"flowchart": {"curve": "basis"}} }%%
flowchart LR
    classDef win fill:#0f172a,stroke:#38bdf8,stroke-width:1.5px,color:#f0f9ff
    classDef droid fill:#052e1a,stroke:#3ddc84,stroke-width:2px,color:#ecfdf5

    subgraph WINSIDE["Windows"]
        Z(["drive Z:<br/>share Android on 127.0.0.1"]):::win
        P9(["Windows' Plan9 file server<br/>user's rights, not admin"]):::win
        UF(["your user folder"]):::win
    end
    subgraph DROIDSIDE["Android"]
        SD(["/sdcard<br/>kernel ksmbd · wsa-smbd"]):::droid
        PC(["/sdcard/PC/C · /sdcard/PC/name<br/>wsa-folders · 9P2000.L"]):::droid
        WF(["/sdcard/Windows"]):::droid
    end
    Z <-->|"SMB relayed by the host · vsock WSSM"| SD
    P9 <-->|"vsock WSP9 · mounts told over WSFD"| PC
    UF <-->|"virtiofs · WSA's Share user folders"| WF
```

| Direction | How it works |
|---|---|
| Android's storage as `Z:` in Windows (**Android's storage as a drive in Windows**, `android-drive on`, off by default) | `wsa-smbd` hands `/sdcard` to the kernel's SMB server (`ksmbd`), which listens on Android's loopback only. The background host turns it on over vsock `WSSM` with the NT hash of a password derived from the seed DPAPI keeps for this Windows user (nobody types it, it is stored nowhere), listens on `127.0.0.1` on a port Windows picks, relays each connection to Android over vsock, and maps `\\127.0.0.1\Android` to a free drive letter in the user's own logon session. Files copied from Windows reach `MediaStore` at once (`frameworks/base` 0013). SMB on a port other than 445 needs Windows 11 24H2 (build 26100). |
| Windows drives and folders in Android (**Windows drives in Android**, **Windows folders in Android › Add a folder…**, `windows-folders`) | The host starts Windows' own file server for virtual machines, the Plan9 server WSL's drvfs uses (`vp9fs.dll`), for WSA's VM on vsock `WSP9`, in a process of its own with the user's rights but not an administrator's: Android reaches files as the user would in Explorer, whatever runs as root in Android. `wsa-folders` learns over vsock `WSFD` what to mount with 9P2000.L: drives at `/sdcard/PC/C`, `/sdcard/PC/D`..., folders at `/sdcard/PC/<name>`. The media scan stays out of `/sdcard/PC` (`MediaProvider` 0001). Works on Windows 10 and 11. |
| Your Windows user folder as `/sdcard/Windows` (**Share Windows folders**, `share-folders on`) | WSA's own "Share user folders" over virtiofs, off by default and hidden among WSA's experimental features. Android restarts to take it; **Open the shared folder** opens it in Explorer. |

Explorer's **Send to › Android app** (or `share`) hands files to an Android app the way Android
shares files.

### Network: the Windows Wi-Fi state and the Windows proxy

WSA gives Android an Ethernet interface that apps see as Wi-Fi, with Windows' metered and
roaming state (`packages/modules/Connectivity` 0001). The Wi-Fi bridge goes further and stays
read-only: `WSA-Rust.exe` reads Windows' Wi-Fi through WlanApi and sends `wsa-wifi` (vsock
`WSWF`) the connection whenever it changes and the access points of Windows' scans with their raw
802.11 information elements. `WifiManager` then reports that network (`VirtWifi` on a PC on a
cable), and apps that scan get Windows' access points (`packages/modules/Wifi` 0001-0003).
Nothing in Android changes Windows' Wi-Fi.

WSA's network goes around a proxy set in Windows, so behind a company proxy, or where only a
proxy reaches Google, Android's apps stayed offline. **Android › Windows integration › Android
uses the Windows proxy** (or `proxy on`, off by default) changes that:

```mermaid
%%{init: {"flowchart": {"curve": "basis"}} }%%
flowchart LR
    classDef win fill:#0f172a,stroke:#38bdf8,stroke-width:1.5px,color:#f0f9ff
    classDef droid fill:#052e1a,stroke:#3ddc84,stroke-width:2px,color:#ecfdf5
    classDef net fill:#2e1065,stroke:#a78bfa,stroke-width:1.5px,color:#ede9fe

    APP(["Android app<br/>browser · WebView · Google Play"]):::droid -->|"HTTP and CONNECT"| WP(["wsa-proxy<br/>global proxy 127.0.0.1:41080"]):::droid
    WP -->|"vsock WSPD · one connection each"| H(["background host<br/>follows Windows' proxy settings"]):::win
    H -->|"as Windows reaches it"| P(["the proxy Windows uses<br/>manual · script · detected · 127.0.0.1"]):::net
    P --> NET(["Internet"]):::net
    H -.->|"vsock WSPX · proxy on or gone"| WP
```

While Windows uses an HTTP proxy (set by hand in Settings › Network › Proxy, by a setup script,
or found by automatic detection), Android has `127.0.0.1:41080` as its global proxy: `wsa-proxy`
in Android hands every connection apps make there to the background host over vsock, and the
host takes it to the proxy the way Windows reaches it (WinHTTP's own proxy resolution), whatever
WSA's network mode, also when the proxy listens only on Windows' own `127.0.0.1` (Clash, v2rayN
and the like). The host follows Windows' proxy settings and network changes through registry and
address-change notifications, and Android's global proxy goes away when Windows uses none, when
the option is turned off and when the host stops. Apps that use Android's proxy settings follow
it (browsers, WebView, Google Play and most apps); a SOCKS-only proxy is not an HTTP proxy and is
not used. `proxy` alone shows the setting and the proxy Windows uses now.

#### The network no longer drops after a while

Android's network could vanish after minutes or hours and stay gone until WSA was restarted. WSA
runs its virtio devices in Microsoft's `wsldevicehost.dll`, in one DllHost next to the VM: both
network cards and the five virtiofs shares (`/data/media/0/Windows`, `/data/tombstones`,
`/data/anr` and two of WSA's own). When the virtiofs device cannot read the FUSE header of a
request, Microsoft's code completes the request without a reply and goes on, but first it calls a
"corruption" callback, and WSA's callback is `DebugBreak`. Nothing debugs the DllHost, so the
breakpoint ended it, and Android's network went with it. Every crash dump showed the same stack.
The Windows part of WSA-Rust's releases now carries that DLL with the callback returning at once
(`scripts/android/patch-wsldevicehost.py`, one instruction for x64 and two for ARM64, checked by
SHA-256 before and after). A request the device cannot read is then dropped as Microsoft's code
intends, and the network and the shares keep running.

### Keys and mouse in games (keymapper)

**Android › Keys and mouse in games › On** (`keymapper on|off`) maps keys and the mouse to
touches in Android games that have a key map; `F12` in the game turns its key map on and off.

```mermaid
%%{init: {"flowchart": {"curve": "basis"}} }%%
flowchart LR
    classDef win fill:#0f172a,stroke:#38bdf8,stroke-width:1.5px,color:#f0f9ff
    classDef droid fill:#052e1a,stroke:#3ddc84,stroke-width:2px,color:#ecfdf5
    classDef you fill:#2e1065,stroke:#a78bfa,stroke-width:2px,color:#ffffff

    K(["keyboard and mouse"]):::you -->|"low-level hooks<br/>only while a mapped game is in front"| M(["mapper<br/>key map of the package"]):::win
    M -->|"vsock WSKM · one frame per display refresh"| T(["wsa-touch<br/>/dev/uinput · 10 fingers"]):::droid
    T --> G(["the game<br/>sees a touch screen"]):::droid
    M --- O(["Direct2D overlay<br/>click-through · editor Ctrl+Shift+K"]):::win
```

* **Editor.** `Ctrl+Shift+K` over the game opens the editor in an overlay that never takes the
  focus (WSA would cover an Android window that is not in front): tap buttons (hold, or a timed
  short press set with the wheel), swipes with a draggable direction and distance, a WASD
  joystick and a mouse-look area, each given its key by pressing it.
* **Combinations.** A button, a swipe or a skill can take `Ctrl+key` or `Shift+key`: hold the
  modifier while pressing the key in the editor. `Ctrl+Q` and `Q` then do different things; while
  `Ctrl` is held, `Q` is only the combination's. A key with no combination for what is held stays
  the plain one's, so `Shift` held for running stops nothing.
* **MOBA games** (Honor of Kings, Wild Rift, Mobile Legends and the like). **+ MOBA** lets a
  mouse button (the right one by default) walk the hero on the joystick: hold it and the hero
  follows the cursor, click and the hero walks to where you clicked. A figure in the editor goes
  onto your hero, and the wheel over it sets how far a click walks. **+ Skill** goes on a skill's
  button: its key aims from the hero towards the cursor, and the skill casts when you let go.
  Around the hero the skill's range is an oval, because the game's camera looks at the ground at a
  slant and squashes its depth: the green dot sets the skill's reach, the white one the slant for
  every skill. Fit the oval once to the circle the game draws around the hero while you hold a
  skill (with hints on the oval shows in play too), and skills and walking aim on the ground,
  landing under the cursor (#166). The same button can walk and hit: put a tap on it too, over
  the attack button. The joystick **+ MOBA** adds has no keys, so letters stay free for items and
  spells; choose it and press four keys if the game walks with WASD too, and they take over while
  held.
* **In play.** `` ` `` toggles the camera look, `LAlt` frees the cursor for a moment. A joystick
  finger touches at its centre first and moves in the next frame, as a thumb does, which floating
  joysticks need. Everything that is not a mapped game reaches Windows untouched.
* **Displays.** WSA gives every monitor an Android display of its own, one to one with its
  physical pixels, and the mapper follows the display the game's window is on.
* **Key maps.** One JSON file per Android package in `%LOCALAPPDATA%\WSA-Rust\keymaps`, removed
  with "Remove everything". **Import a key map…**, **Open the key maps folder** and **How it
  works** are in the same submenu.

### Official builds and releases

An official `WSA-Rust.exe` carries the publisher's Authenticode signature, and an official
release carries `manifest.cat` next to `manifest.json`: a catalog signed with the same
certificate that lists the manifest's SHA-256. The manifest in turn lists the SHA-256 of every
Android disk and boot file as installed.

| | Official `WSA-Rust.exe` | Built from the sources |
|---|---|---|
| Installs | official releases only | any release, with a warning |
| Bluetooth, Windows Hello, root (`0`), SIM, SMS and MMS | served while the installed Android is an official release, unchanged | not available |

The background host checks the installed release when it starts: the signed manifest (kept in
the install folder as `release.json` and `release.cat`) and the digest of every disk. A digest
is remembered with the file's identity (volume, file ID, size, change time) in a machine-wide
registry key only administrators can write, so the disks are read only after they changed and
no ordinary process can vouch for a changed disk. The installer takes the digests while it
writes the disks, so the host's first check reads nothing again. A repackaged image (other branding, other files) is a different
image, and the bridges do not serve it. `status` shows the host's latest verdict.

The official catalog check pins Certum's root keys (the SHA-256 of their public keys), not only
their names, and holds the catalog open without write sharing while it is checked, so the bytes
whose signature was verified are the bytes whose members are read. The publisher signature is a
mark of origin and trust, not copy protection: anyone may build WSA-Rust from these sources.

**Going back to the previous release.** A release can be tested on a few PCs only, but it runs
on far more combinations of graphics cards, drivers, Windows builds and displays than one person
can check. So the previous Android release stays on GitHub in full, signed like the current one,
as the pre-release `components-<version>` (one at a time: it is replaced when the next release
comes out). If a new release works worse on your PC than the one before, choose **Source › Custom**,
enter the previous release's `manifest.json`
(`https://github.com/rtaparay/wsa/releases/download/components-<version>/manifest.json`) and
click **Roll back**, or run `WSA-Rust.exe install --source <that address> --older`. The Android
apps and their data stay. Please open an issue saying what went wrong and on which hardware, so
the fix lands in the next release. Updates themselves never go back: when a source offers an
older release than the installed one, WSA-Rust reports that yours is newer and does nothing.

### Root for apps (`0`)

Root without Magisk and without changing a byte of the signed images. **Android › Root and Windows Hello › Root for apps**
(or `elevation on`) turns it on; it is off by default.

```
0                  an interactive root shell (Termux, adb shell)
0 -c "command"     the command through sh
0 program [args]   the program
```

```mermaid
sequenceDiagram
    autonumber
    participant A as App (Termux)
    participant D as wsa-elevated
    participant H as WSA-Rust host
    participant W as Windows Hello
    A->>D: 0 -c "id" · /dev/socket/wsa_elevate
    D->>D: who asks: SO_PEERCRED · packages.list
    D->>H: request · vsock WSEV
    H->>W: dialog with the app, its uid and the command
    W-->>H: verified (or canceled)
    H-->>D: granted
    D->>A: wsa-elevate-exec runs the command as uid 0 on the app's own terminal
```

| Step | Where | What happens |
|---|---|---|
| ask | the app | `/system_ext/bin/0` connects to `/dev/socket/wsa_elevate` |
| who | `wsa-elevated` | the kernel names the caller (`SO_PEERCRED`: uid, pid); `packages.list` names the app |
| decide | Windows | the elevation bridge of the background host (vsock port `WSEV`) shows Windows Hello with its own text: the app, its uid and the command, control and direction-changing characters removed |
| run | `wsa-elevate-exec` | started by the daemon only after a verified answer; its executable enters AOSP's root domain (`su`, debug builds), takes the caller's terminal or stdio from the caller itself (`pidfd_getfd`) and runs the command |
| relay | `0` | on a terminal the command gets a pty of its own (line editing, job control, Ctrl+C); the exit status comes back |
| again | `wsa-elevated` | a caller that is root in the elevated domain already (its context from `SO_PEERSEC`) is not asked again: it gains nothing |

#### Why the command is `0` and not `su`

For fifteen years, root on Android has meant one file: a binary called `su`. Root detection is
built around that name. Banking, payment, streaming and game apps (and libraries such as
RootBeer, or the checks inside anti-cheat and DRM SDKs) look for:

* a file named `su` in the usual places - `/system/bin/su`, `/system/xbin/su`, `/sbin/su`,
  `/su/bin/su`, `/data/local/xbin/su` - and in every folder on the `PATH`;
* whether `which su` or `Runtime.exec("su")` succeeds;
* the packages of root managers (Magisk, SuperSU, KingRoot) and a modified `/system`.

Because of that, rooting on phones turned into hide and seek: Magisk's DenyList, Zygisk modules
and per-app mount namespaces exist mostly to make the word `su` disappear again for the apps
that look for it - a cat-and-mouse game that breaks with every update of the detectors.

WSA-Rust does not play that game; it does not need to:

* **There is no `su` file.** Root is user ID 0, so the command is `0`. A file named `0` is in no
  detector's list, and it is not hidden either: it is a normal, documented system binary.
* **Even AOSP's own `su` is gone.** Debug builds of Android ship `/system/xbin/su` (usable from
  `adb shell` only). Our `0` module declares `overrides: ["su"]`, so the build leaves that file
  out of the image: nothing named `su` is anywhere on the system.
* **The decision is not inside Android.** The switch that allows root and the confirmation of
  every request are on Windows, behind Windows Hello. There is no root manager app to detect.
* **Nothing is modified.** The images are the signed, official ones; SELinux stays enforcing.

So the clean state needs no hiding at all, and scripts written for `su -c "..."` work with
`0 -c "..."`. Only if you want apps that insist on the name `su` (below) does the name appear -
and then because you chose it, visibly, with one switch you can turn off again.

Apps that ask for root themselves (file managers, AdAway, anything built on libsu) look for `su`
and cannot be taught a new name. For them there is **Android › Root and Windows Hello › 'SU' for root apps** (`elevation su
on`), off by default: the init script puts an empty `/dev/wsa/bin` last on every process's
`PATH`, and while the switch is on and the bridge is connected, the daemon places the link
`su -> /system_ext/bin/0` there. `0` called as `su` speaks su's syntax (`-c`, `-`, `--login`,
`--mount-master`, `-v`, `su 0 command`), so those apps work unchanged, and Windows Hello still
confirms every request. `/dev` is one tmpfs for every process: the link appears and disappears
for all apps at once, without touching `/system`. While it is on, other apps' root checks see
`su` too - that is the honest price of the name.

**Security notes.** The daemon itself runs in a narrow SELinux domain and never receives an app's
file descriptors. Every request and answer is written to the bridge log
(`%LOCALAPPDATA%\WSA-Rust\bluetooth.log`) and to logcat (`wsa-elevated`), and every grant shows
as a Windows notification. A request is a decision about the app: confirm only apps you trust.
The dynamic linker drops `LD_PRELOAD` and similar variables on the way into the root domain.

### Magisk mode

The other choice next to `0`: **Android › Root and Windows Hello › Magisk: su, Zygisk and modules** (`elevation magisk
on`, with root for apps on). It is for people who want the usual root ecosystem - Magisk's `su`,
Zygisk, and modules such as LSPosed (its maintained fork, Vector) - and it keeps the rest of the
design: the signed images stay unchanged and SELinux stays enforcing. WSA-Rust does not ship
Magisk; it fetches the official release.

Since Magisk 31 there is no pop-up when an app runs `su`: an app without a grant is refused at
once. Grant root ahead of time in the Magisk app, **Superuser › Grant Superuser** (the Shell entry
there is `adb shell`). Zygisk is off in a new Magisk: turn it on in Magisk's settings and restart
Android (**File › Stop WSA**, then any Android app); ARM apps keep working, because Zygisk loads
Google's ARM translator after itself.

| step | where | what happens |
|---|---|---|
| download | Windows | WSA-Rust asks GitHub's API for the latest release of `topjohnwu/Magisk`, downloads `Magisk-v*.apk` from it and checks the file against the SHA-256 GitHub lists for it. The APK is kept in `%ProgramFiles%\WSA\Magisk`, where only administrators write |
| hand over | Windows → Android | the elevated background host checks the SHA-256 again and sends the APK over the elevation bridge (vsock `WSEV`, op `MagiskApk`), then the switch (`Config` bit 1). The daemon stores both in `/data/adb/wsa-magisk`, which only it may write, and reports the state back |
| boot | Android | `wsa-magisk` (system_ext, debug builds only) runs from init at `post-fs-data`, before zygote, in AOSP's root domain: it unpacks Magisk's binaries from the APK, mounts Magisk's tmpfs at `/debug_ramdisk`, patches the running policy with `magiskpolicy --live --magisk` and starts `magisk --post-fs-data`; later `--service` and `--boot-complete`, the way Magisk's own emulator setup does it, and installs the Magisk app when it is missing |
| restart | Windows | Android takes the switch at its next start, so once Android has confirmed it, the WSA-Rust window restarts Android |

Turning Magisk mode off (or root for apps as a whole) clears the switch in Android: the host
keeps the bridge until Android confirms it, even with root off, and answers every `0` request
with "denied" meanwhile. Magisk's modules, its database and the Magisk app stay in Android's
data, so turning it on again brings them back. A newer Magisk installed through the Magisk app
is used from then on; `0` keeps working and still asks Windows Hello. **'SU' for root apps** is
unavailable while Magisk is on, because Magisk brings its own `su`.

The price is the one Magisk always has: Magisk, not Windows Hello, decides which apps get root,
and root checks of other apps find Magisk.

### KernelSU-Next mode

The third choice: **Android › Root and Windows Hello › KernelSU-Next: su and modules**
(`elevation kernelsu on`, with root for apps on). KernelSU-Next gives root from the kernel: `su`
for the apps you grant it in the KernelSU-Next app, App Profiles that limit what a granted app may
do, and modules. One of Magisk and KernelSU-Next at a time: turning one on turns the other off.
`0` keeps working and still asks Windows Hello.

The kernel part, `kernelsu.ko`, is built together with the release's kernel from
[KernelSU-Next](https://github.com/KernelSU-Next/KernelSU-Next) `v3.4.2` with three small
patches for WSA: no indirect calls to functions without ENDBR64 under IBT, WSA's host mounts are
never unmounted for an app, and Android's init is found by its SELinux domain, because in WSA it
is not process 1 (see [`android/tools/kernel/kernelsu`](android/tools/kernel/kernelsu/README.md)).
It sits unloaded in the signed `system_ext` image. The manager is not shipped: WSA-Rust fetches
the official one of the same KernelSU-Next release. Only releases whose manifest names their
KernelSU-Next release (`"kernelsu": { "tag": "v3.4.2", "version": 33355 }`) offer the mode: x64
from 15.0.20261210.3, ARM64 as a preview from 15.0.20261210.4, not yet tried on ARM hardware.

```mermaid
%%{init: {"flowchart": {"curve": "basis"}} }%%
flowchart LR
    classDef win fill:#0f172a,stroke:#38bdf8,stroke-width:1.5px,color:#f0f9ff
    classDef droid fill:#052e1a,stroke:#3ddc84,stroke-width:2px,color:#ecfdf5
    classDef ksu fill:#2e1065,stroke:#a78bfa,stroke-width:2px,color:#ffffff

    GH(["GitHub · KernelSU-Next v3.4.2<br/>the official manager APK"]):::win -->|"SHA-256 checked"| HOST(["WSA-Rust background host<br/>checks it again"]):::win
    HOST -->|"vsock WSEV · KernelSuApk · switch"| EL(["wsa-elevated<br/>/data/adb/wsa-kernelsu"]):::droid
    EL -->|"next start · post-fs-data"| KS(["wsa-kernelsu<br/>ksud from the manager APK"]):::droid
    IMG(["signed system_ext<br/>kernelsu.ko, unloaded"]):::droid --> KS
    KS -->|"loads it before zygote"| KO(["kernelsu.ko in the 6.18 kernel<br/>marks init and zygote"]):::ksu
    KO --> MGR(["KernelSU-Next app<br/>Working · Superuser · Modules"]):::ksu
    KO -->|"su for the apps you grant"| APP(["your apps<br/>Termux, root apps, modules"]):::ksu
```

| step | where | what happens |
|---|---|---|
| download | Windows | WSA-Rust asks GitHub's API for the release the installed images name, downloads `KernelSU_Next_<tag>_<version>-release.apk` from it (that file only) and checks it against the SHA-256 GitHub lists. The APK is kept in `%ProgramFiles%\WSA\KernelSU-Next`, where only administrators write |
| hand over | Windows → Android | the elevated background host checks the SHA-256 again and sends the APK over the elevation bridge (op `KernelSuApk`), then the switch (`Config` bit 2, with bit 6). The daemon stores both in `/data/adb/wsa-kernelsu` and reports the state back; an image without the module says so |
| boot | Android | `wsa-kernelsu` (system_ext, debug builds only) runs from init at `post-fs-data`, before zygote: it unpacks `ksud` from the manager APK, loads `/system_ext/etc/kernelsu/kernelsu.ko` and runs `ksud post-fs-data`; later `services` and `boot-completed`, and installs the manager when it is missing |
| restart | Windows | once Android has confirmed the switch, the WSA-Rust window restarts Android |

Turning it off works like Magisk mode: Android drops the module at its next start, and the
manager, its modules and settings stay in Android's data. If an uninstall that kept Android's data
took the APK away, the background host fetches it again. **'SU' for root apps** is unavailable
while KernelSU-Next is on, because KernelSU-Next brings its own `su`.

The kernel module admits only a manager signed with KernelSU-Next's own key, and it keeps WSA's
host mounts (Windows folders and drives in Android) in every app. As with Magisk, KernelSU-Next,
not Windows Hello, decides which apps get root.

#### Modules

Modules are installed in the KernelSU-Next app (**Module** tab, or a ZIP). WSA-Rust ships none and
installs none: which modules you run is up to you. KernelSU-Next itself mounts nothing; a module
that replaces system files needs a *metamodule* first, and Zygisk is not built in but comes from a
module too. This set was checked on an x64 release (December 2026):

| module | what it is | on WSA-Rust |
|---|---|---|
| meta-overlayfs 1.3.1 | KernelSU's reference metamodule: mounts modules' `system/` files with OverlayFS from a loop image | mounted at every start |
| NeoZygisk 2.4 | Zygisk: loads modules' code into zygote and the apps it starts | works; its installer warns that KernelSU-Next's version is newer than it knows |
| Vector 2.2 | Xposed-compatible framework on Zygisk, the continuation of LSPosed | "Active", hooks system_server; its manager opens from its notification |

* Install the metamodule, restart Android, then the other modules; KernelSU-Next refuses further
  installs until that restart.
* Apps start normally with Zygisk, the ARM ones that run through the translator included (Edge, a
  Unity game), and Windows folders and drives stay mounted in them.
* Magisk and KernelSU-Next keep modules in the same place (`/data/adb/modules`). Switching modes
  keeps them, and the other root runs those it can (NeoZygisk and Vector run under Magisk too).
  Remove modules in the manager first if that is not what you want.
* If a module keeps Android from starting, turn KernelSU-Next mode off and restart Android: it
  starts without KernelSU-Next and its modules. Delete that module's folder in `/data/adb/modules`
  as root (`0`, or `adb root`) before you turn KernelSU-Next on again.
* When even that cannot reach Android, because the module or a KernelSU module stops the start
  before WSA-Rust can talk to Android, `wsa-kernelsu` holds KernelSU-Next off by itself: after two
  starts in a row that loaded the module and did not reach boot-completed, the next one goes on
  without it (`wsa-kernelsu: ... held` in the kernel log). Turn the mode off and on in WSA-Rust to
  try again. A start that Android shuts down on purpose does not count: WSA-Rust restarts Android
  when you change a setting, even in the middle of a start.

### Uninstalling

**File › Uninstall…** (or `uninstall`) offers two ways:

| | Keep Android data | Remove everything (`--all`) |
|---|---|---|
| WSA package registration | removed | removed |
| Install folder | only what the installer wrote there (`wsa-rust.json` lists it), then the folder if empty | same |
| Android data disk (apps, accounts, files) in `%LOCALAPPDATA%\Packages\…` | **kept**, used again by the next installation | deleted |
| Start menu entries, "Installed apps" entries, file and link associations of Android apps | removed by WSA with its package, created again by the next installation | removed, including what an earlier removal left behind |
| WSA-Rust's Start menu entries **Android Settings** and **Android Files** (WsaClient lists Android's Settings and Files nowhere) | removed | removed |
| Notification settings, tiles, privacy consent, Windows caches of the package and the install folder | kept | removed |
| WSA-Rust settings (`HKCU\Software\KVC\WSA`) and the host's digest cache (`HKLM\Software\KVC\WSA\Digests`) | kept | removed |
| Background host with the Bluetooth and Windows Hello bridges | stopped, no longer starts with Windows, its copy in `%ProgramFiles%\WSA` removed | same, and also the Hyper-V socket service registrations of test builds and the log |
| Developer mode, Virtual Machine Platform | unchanged | turned off again **only if WSA-Rust turned them on**, and not while other unpacked apps or WSL distributions need them |

A WSA registered from somewhere else (the Microsoft Store, another unpacked build) is never
removed, and neither are its data and entries. "Remove everything" also cleans up after a WSA
that was removed through Windows Settings. Windows' own usage history (jump lists, the app list
backup, CloudStore) is not edited.

### Languages

The interface is available in 21 languages. English is built into the executable and always
works; every other language is a `language\<code>.lng` file next to it (`bin\language`, sources in
`resources\language`). A missing or broken string falls back to English one by one, so a
partial file still works. The command line stays English so that scripts can parse its output.

| Code | Language | Code | Language | Code | Language |
|---|---|---|---|---|---|
| `en` | English (built in) | `hi` | हिन्दी (Hindi) | `ru` | Русский (Russian) |
| `ar` | العربية (Arabic) | `id` | Bahasa Indonesia | `tr` | Türkçe (Turkish) |
| `cs` | Čeština (Czech) | `it` | Italiano (Italian) | `uk` | Українська (Ukrainian) |
| `de` | Deutsch (German) | `ja` | 日本語 (Japanese) | `vi` | Tiếng Việt (Vietnamese) |
| `es` | Español (Spanish) | `ko` | 한국어 (Korean) | `zh-cn` | 简体中文 (Simplified Chinese) |
| `fa` | فارسی (Persian) | `nl` | Nederlands (Dutch) | `zh-tw` | 繁體中文 (Traditional Chinese) |
| `fr` | Français (French) | `pl` | Polski (Polish) | | |
| | | `pt` | Português (Portuguese, Brazilian wording; also used for `pt-PT`) | | |

The language is chosen automatically from the Windows display languages in their order of
preference: first a file that lists the language in its `#locale=` header, then one named after it
(`pt-br.lng`, `pt.lng`, `por.lng`). Nothing matches: English. **View > Language** switches it by
hand and shows each language in its own name with its coverage, so an unfinished translation is
visible. `zh-cn` also serves `zh-Hans`/`zh-SG` and `zh-tw` serves `zh-Hant`/`zh-HK`/`zh-MO`.

Except for Polish, the translations were produced without a native-speaker review; corrections
are welcome, in particular for Arabic, Persian, Hindi and the two Chinese variants.

Adding or improving a language:

1. `WSA-Rust.exe lng-export xx.lng` writes the English template (`ID=text`, UTF-8, escapes `\n`,
   `\r`, `\t`, `\\`). Translate the text after `=`, set `#name=` (the language's own name) and
   `#locale=` (the Windows languages it covers).
2. Keep every `{}` / `{0}` placeholder. Automatic `{}` fields keep their order (they may be left
   out, never added or reordered; rephrase the sentence instead); numbered `{0}`, `{1}` may move.
3. Save it as `resources\language\xx.lng`; `scripts\build.ps1` copies it to `bin\language`.
4. `WSA-Rust.exe lng-check language\xx.lng` reports missing strings and broken placeholders
   (without a file name it checks every file in `language\`).

Installing and uninstalling WSA-Rust copy and remove the `.lng` files together with the
background host.

### Building and releasing

Build: `scripts\build.ps1` (PowerShell 7) builds `WSA-Rust.exe` with cargo and the toolchain of
`rust-toolchain.toml`, with the static CRT, Control Flow Guard, CET and `/Brepro`, checks the result
and writes `bin\build-receipt.json` with the toolchain and the hashes of every input and output.

Release: `scripts/android/package-release.sh` compresses the components and writes the manifest
with the digests of the packed and the unpacked files (an unchanged component keeps its file, so
an update only adds what changed). The vendor image as the WSA tools unpack it carries
`init.windows_x86_64.rc.backup` next to the patched `init.windows_x86_64.rc`, and init parsed it
as a second script (Microsoft's early-init and fs actions ran twice); the script removes it with
`debugfs` and keeps the cleaned image per input digest, so the vendor disk of a release changes
only when Microsoft's does. The publisher then adds WSA-Rust Setup to the release: the signed
`WSA-Rust.msi` next to the manifest and an `app` entry in it (`version`, `url`, `size`,
`sha256`, and optionally `minimum`, the oldest `WSA-Rust.exe` that may install the release),
which versions that do not know it read past. Then the manifest is signed (a catalog made with
`New-FileCatalog` and signed with the code signing certificate). A web server must serve `.zst`
and `.cat` files (IIS: a `mimeMap` for each in `web.config`) and answer range requests. Served on
the same computer as `/wsa-rust`, the release is the source **local**
(`http://localhost/wsa-rust/manifest.json`); an official WSA-Rust.exe installs it only when it
carries the publisher's signature.

## How it fits together

```mermaid
%%{init: {"flowchart": {"curve": "basis"}} }%%
flowchart LR
    classDef win fill:#0f172a,stroke:#38bdf8,stroke-width:1.5px,color:#f0f9ff
    classDef ms fill:#1f2937,stroke:#9ca3af,stroke-width:1.5px,color:#f3f4f6
    classDef droid fill:#052e1a,stroke:#3ddc84,stroke-width:2px,color:#ecfdf5
    classDef hw fill:#2e1065,stroke:#a78bfa,stroke-width:1.5px,color:#ede9fe

    subgraph WIN["Windows 11"]
        HW(["PC hardware<br/>Bluetooth adapter · Windows Hello · mobile broadband modem"]):::hw
        EXE(["WSA-Rust.exe<br/>installer · background host"]):::win
        CLIENT(["WsaClient · WsaService<br/>Microsoft, unchanged"]):::ms
    end
    subgraph VM["Hyper-V VM · Linux 6.18.64.1 LTS (WSA-Rust)"]
        SYS(["system · system_ext · product<br/>Android 15 · WSA-Rust"]):::droid
        HALS(["WSA-Rust HALs and daemons<br/>Bluetooth · fingerprint · RIL · wsa-mms · wsa-elevated<br/>wsa-smbd · wsa-folders · wsa-touch · wsa-wifi · wsa-proxy"]):::droid
        VEN(["vendor · Android 13 HALs<br/>Microsoft WSA 2407"]):::ms
        KSU(["kernelsu.ko · optional<br/>KernelSU-Next, loaded only in its mode"]):::hw
    end
    HW -->|"WinRT · mbnapi · Windows Hello"| EXE
    EXE -->|"vsock bridges"| HALS
    CLIENT -->|"app windows · notifications · clipboard"| VEN
    HALS --- SYS
    VEN --- SYS
    HALS -.->|"wsa-kernelsu, before zygote"| KSU
```

The background host connects to Android over Hyper-V sockets (vsock in the guest); each HAL or
daemon listens on its own port, and the host connects as soon as WSA's VM is up. Fourteen bridges,
plus the adb relay for developer mode:

```mermaid
%%{init: {"flowchart": {"curve": "basis"}} }%%
flowchart LR
    classDef win fill:#0f172a,stroke:#38bdf8,stroke-width:1.5px,color:#f0f9ff
    classDef droid fill:#052e1a,stroke:#3ddc84,stroke-width:2px,color:#ecfdf5
    classDef hw fill:#2e1065,stroke:#a78bfa,stroke-width:1.5px,color:#ede9fe

    API(["Windows APIs<br/>WinRT Bluetooth LE and RFCOMM · UserConsentVerifier<br/>mbnapi · ConnectivityManager · SMS router<br/>WlanApi · Plan9 file server · WinHTTP proxy<br/>PC/SC smart cards · WinUSB · COM ports · HID"]):::hw
    HOST(["WSA-Rust background host<br/>started at logon · checks the release first"]):::win
    API --- HOST
    HOST -->|"WSBT · HCI in H4 framing"| BT(["Bluetooth HAL<br/>IBluetoothHci"]):::droid
    HOST -->|"WSFP · verify"| FP(["Fingerprint HAL<br/>sensor = Windows Hello"]):::droid
    HOST -->|"WSEV · confirm every request"| EL(["wsa-elevated<br/>root for apps: 0 · Magisk and KernelSU-Next hand-over"]):::droid
    HOST -->|"WSRL · AT commands"| RIL(["Cuttlefish RIL<br/>SIM · network · SMS"]):::droid
    HOST -->|"WSMM · one exchange per connection"| MMS(["wsa-mms<br/>MMS tunnel"]):::droid
    HOST -->|"WSRG · device ID"| REG(["wsa-elevated<br/>Google Play registration"]):::droid
    HOST -->|"WSAP · app files, relayed for open-apk · developer mode"| APK(["wsa-elevated<br/>app installer · package manager · developer mode"]):::droid
    HOST -->|"WSSM · SMB relayed from 127.0.0.1"| SMB(["wsa-smbd · kernel ksmbd<br/>Android's storage as Z: in Windows"]):::droid
    HOST -->|"WSFD · WSP9 · 9P2000.L"| FLD(["wsa-folders<br/>Windows drives and folders in /sdcard/PC"]):::droid
    HOST -->|"WSKM · touch frames"| TCH(["wsa-touch · /dev/uinput<br/>keymapper's touch screen"]):::droid
    HOST -->|"WSWF · connection and scans"| WIFI(["wsa-wifi<br/>Windows Wi-Fi, read-only"]):::droid
    HOST -->|"WSPX · WSPD"| PRX(["wsa-proxy<br/>Android follows the Windows proxy"]):::droid
    HOST -->|"WSNF · NCI 2.0"| NFC(["NFC HAL<br/>reader = the PC's contactless reader"]):::droid
    HOST -->|"WSUB · USB/IP"| USB(["wsa-usb · kernel VHCI<br/>one USB device from Windows"]):::droid
    HOST -->|"vsock 5555 · adb from 127.0.0.1:58526"| ADB(["adbd<br/>while developer mode is on"]):::droid
```

The disks, as WSA's VM sees them:

```
Windows 11
  WsaClient / WsaService (Microsoft, unchanged)
  Hyper-V VM
    kernel 6.18.64.1+ (WSA-Rust, from linux-msft-wsl-6.18.y + ACK ports)
    initrd: wsainit (Microsoft, WSL-derived init)
    SCSI 0:0:0:0  system.vhdx      <- WSA-Rust (root filesystem, system-as-root)
    SCSI 0:0:0:1  vendor.vhdx      <- Microsoft WSA 2407 (Android 13 vendor, VNDK 33)
    SCSI 0:0:0:2  system_ext.vhdx  <- WSA-Rust
    SCSI 0:0:0:3  product.vhdx     <- WSA-Rust
    SCSI 0:0:0:4  userdata         (created by WsaService)
    SCSI 0:0:0:5  metadata         (created by WsaService)
    virtiofs: shared_mem, shared_tmp, /data/anr, /data/tombstones, Windows user folder
```

Boot sequence: `wsainit` mounts only the system disk and starts `/init` from it.
Android's first-stage init then reads `/system/etc/fstab.${androidboot.fstab_suffix}`
(`2.windows` on WSA 2407) and mounts vendor, system_ext, product and metadata by SCSI
address. Second-stage init compiles the split SELinux policy (Android 15 platform policy
plus the Android 13 vendor policy, sepolicy version 33.0).

Microsoft's integration with Android is modular, which is what makes the port practical:

| Piece | Mechanism |
|---|---|
| system_server services | `config_deviceSpecificSystemServices`, `config_deviceSpecificDisplayAreaPolicyProvider`, a `LaunchParamsModifier` |
| SystemUI | a SystemUI variant on `SystemUI-core` (same pattern as TvSystemUI) with its own WM Shell module; it mirrors every freeform task into a Windows window |
| Host channels | privileged apps (SystemApp, UserApp, HomeApp) talking to Windows over the vendor's remote connection manager (`rcmsvc`, vsock, protobuf) |
| Composition | SurfaceFlinger tags layers with the task id, the vendor's HWC composes each task into its own Windows window |

A static scan of the Android 13 framework found no Microsoft hooks inside `framework.jar`
or `services.jar`.

## Languages and technologies

| Part | Written in |
|---|---|
| Window (the front end) | Rust over Win32, drawn with Direct2D and DirectWrite. No HTML, CSS or JavaScript, no embedded browser and no GUI framework |
| Command line, installer and background host | Rust; Windows APIs through Microsoft's `windows` and `windows-sys` crates |
| Interface texts | `resources/lang/en.rc` (English) and 20 `.lng` files |
| Android daemons, HALs and root helpers | C++, the default in an image, and a Rust version of each that no image has run yet (`WSA_RUST_DAEMONS=true`) |
| Android itself and the kernel | AOSP 15 and Linux 6.18, changed with patches (`android/patches/`, `android/tools/kernel/`) |
| Build and release tools | PowerShell, shell and Python scripts, and the same in Rust as `cargo xtask` |

The Windows app is a Cargo workspace. `apps/wsa-platform` builds `WSA-Rust.exe` from these crates:

| Crates | What they do |
|---|---|
| `wsa-gui`, `wsa-window`, `wsa-dialogs` | the interface: toolkit (controls, themes, menus, accessibility), main window, apps panel and dialogs |
| `wsa-cli`, `wsa-app` | the command line, and what it shares with the window |
| `wsa-core`, `wsa-manifest`, `wsa-unpack`, `wsa-net`, `wsa-apk` | install, update, backup and removal; release manifest, unpacking, downloads, Android app files |
| `wsa-host` | the background host and its notification-area icon |
| `wsa-bridges`, `wsa-usb`, `wsa-bluetooth`, `wsa-telephony`, `wsa-biometrics`, `wsa-keymap` | the bridges between Windows and Android |
| `wsa-proto`, `wsa-nci`, `wsa-at`, `wsa-9p`, `wsa-usbip`, `wsa-bt-stack` | the protocols, without Windows code or `unsafe` |
| `wsa-win`, `wsa-hyperv` | Windows and Hyper-V APIs |
| `wsa-lang` | translations |
| `xtask` | build and release tools, not part of the app |

## What is in this repository

```
apps/wsa-platform/            WSA-Rust.exe: the Windows app, in Rust
crates/                       the libraries it is made of (see above), and xtask
docs/                         guides in Spanish: setup, building, installing, signing, state of the migration
resources/language/           translations (*.lng); the build copies them to bin\language
scripts/build.ps1             builds WSA-Rust.exe (static CRT, Control Flow Guard, CET, /Brepro)
scripts/build_msi.ps1         builds WSA-Rust.msi (20-language Setup Wizard) and WSA-Rust.zip
installer/msi-strings.json    localized strings for the 20-language Windows Installer wizard
android/                      everything that builds the Android images
  device/wsa/wsa_x86_64/      device configuration
    wsa_common.mk             what both architectures share: generic system + WSA app set,
                              separate system_ext/product, the HALs below
    wsa_gapps_common.mk       what both Google Play variants share
    wsa_x86_64.mk             product: wsa_common.mk + Houdini paths
    wsa_x86_64_gapps.mk       same with Google Mobile Services, the Google apps of a stock
                              phone and Google's ARM64 translator (vendor/gapps,
                              vendor/google_apps, vendor/ndk_translation, not included)
    BoardConfig.mk            x86_64 + x86, ext4 images, no kernel/boot/vendor build
    fstab.1.windows/.2.windows  first-stage mount tables (WSA's disk layout)
    houdini/                  /system paths expected by the vendor's Houdini setup
    ndk_translation/          binfmt_misc registration for Google's ARM64 translator; the
                              translator's proxy for libwebviewchromium_plat_support (#62)
    bluetooth/                Bluetooth HAL on vsock (the PC's adapter through WSA-Rust.exe)
    fingerprint/              fingerprint HAL whose sensor is Windows Hello
    nfc/                      NFC HAL on vsock (NCI 2.0; the PC's PC/SC reader through WSA-Rust.exe)
    usb/                      wsa-usb: hands the host's USB/IP stream to the kernel's VHCI driver
    usbip-modules/            usbip-core.ko and vhci-hcd.ko of the release's kernel build
    elevate/                  root for apps: 0, wsa-elevated, wsa-elevate-exec
    magisk/                   Magisk mode: wsa-magisk starts the official Magisk before zygote
    kernelsu/                 KernelSU-Next mode: wsa-kernelsu loads kernelsu.ko and starts ksud
    telephony/                the RIL's init script and features, the wsa-mms daemon (MMS)
    registration/             Google Play variant: offers "Register this PC with Google Play"
                              (shown by WSA-Rust on Windows)
    gms/                      default permissions of the Google Play variant
    init/                     device-wide init actions (init.wsa-rust.rc)
    rro/                      resource overlays (framework, DocumentsUI, NetworkStack,
                              settings, Google WebView)
    sepolicy/                 SELinux policy of the HALs and daemons above and of the patched
                              vold property
  device/wsa/wsa_arm64/       ARM64 products (experimental, Windows on ARM): arm64 + arm board,
                              the same sepolicy and HALs, wsa_arm64.mk and wsa_arm64_gapps.mk
  patches/<aosp project>/     source patches, applied by scripts/android/build.sh
  tools/
    kernel/                   the 6.18 kernel: base commit, patches and configurations
                              (kernelsu/: the KernelSU-Next release and our patches to it)
    locales/SetLocales.java   list every language on the device (Play then adds all language splits)
  reports/                    scanner output (generated locally, not committed)
scripts/android16/            experimental build of Android 16, unfinished (docs/android-16.md, in Spanish)
scripts/android/              the build and test scripts of the images. `cargo xtask` has each of them as a
                              command in Rust (cargo xtask help)
  build.sh                    sync into AOSP, apply patches, lunch, build, convert to VHDX
  fetch_gms.sh                prepare vendor/gapps, vendor/google_apps and vendor/ndk_translation
                              (Google Play variant); with arm64, vendor/google_apps_arm64
  patch-ndk-translation.py    translator patches: the ARM64 linker for translated code (#67),
                              zero-argument JNI calls and CheckMachineIR failures (#29),
                              JNI_ERR for a null JNIEnv**, full signal context (#88), one
                              linker in /proc/self/maps (#94), calls that change sp (#99),
                              an ARM64 /proc/self/auxv for Go libraries (D#117),
                              libnativebridge state queries from ARM64 code (#147)
  patch-wsldevicehost.py      WSA's device host no longer ends itself on a virtiofs request it
                              cannot read, which took Android's network down with it
  app_process64_shim.c        the translator's guest app_process64 with FindNamespaceByClassLoader
  collect-play-apps.ps1       take this month's Google apps from a Play-updated installation
  integrate-play-apps.sh      check them and generate vendor/google_apps/play for the image
  deploy-test.ps1             install images into a registered WSA 2407 and test the boot
  appcompat-test.ps1          start every installed app and report how it runs
  extract_images.sh           unpack WSA and AOSP GSI images into file trees
  make_stock_initrd.sh        build an initrd that only contains Microsoft's wsainit
  kernel/                     build-kernel.sh, which builds the kernel with KernelSU-Next's module
                              and the two USB/IP import modules, and its tests
  package-release.sh          compress release components with zstd and generate manifest.json
  dexmodel.py / dexcompat.py  DEX reader and Android 13 -> 15 API compatibility scanner
  split_ms_classes.py         split host-integration classes into reusable / to-port sets
```

The device configuration also pulls in an optional `vendor/wsa` integration layer when
it is present. That layer contains Microsoft's apps and libraries and code derived from
them (see below), so it is **not** part of this repository. Without it the tree builds
plain Android 15 images. Google's apps are not included either.

## Host graphics libraries

Android draws through gfxstream in `WsaClient.exe`: guest OpenGL ES goes to ANGLE on Direct3D 11,
guest Vulkan to the Vulkan loader and Dozen on Direct3D 12. WSA 2407 shipped these as binaries
from 2022 and 2023, some of them private Microsoft builds. Since Android 15.0.20261130.5 WSA-Rust
replaces the ones it can build from source (ANGLE M154, the Khronos Vulkan loader 1.4.363, the
current `dxil.dll`): the same speed as Microsoft's builds in steady drawing, about a quarter more
frames while a window is being resized, and three years of upstream fixes. Since Android
15.0.20261202 Mesa's Dozen is built from source too, and ANGLE has a Vulkan path that gives
Android OpenGL ES 3.1.

### OpenGL ES 3.1 and Vulkan for Android apps (experimental)

WSA 2407 stops at OpenGL ES 3.0: ANGLE's Direct3D 11 backend offers no more, so apps and games
that need 3.1 (3DMark's Sling Shot Extreme, many current games) refuse to start, and Vulkan for
Android apps is off in WSA. Two switches in WSA-Rust's **Android** menu turn them on and restart
Android: **OpenGL ES 3.1 (experimental)** (`WSA-Rust.exe gles31 on|off`) and **Vulkan for Android
apps (experimental)** (`WSA-Rust.exe vulkan-apps on|off`). Both are off by default while more GPUs
are tested:

* **OpenGL ES 3.1.** WSA-Rust sets `GraphicsBackend` to `vulkan` in its own key and in
  `HKCU\Software\KVC\WSA-Next`, the one compiled into `libGLESv2.dll`, and
  ANGLE then runs gfxstream's display on its Vulkan backend on the same GPU instead of Direct3D 11.
  gfxstream renders Android's windows into Direct3D 11 textures it shares with WsaClient's
  compositor; [graphics/patches/angle-chromium-8037-vulkan-d3d11-interop.patch](graphics/patches/angle-chromium-8037-vulkan-d3d11-interop.patch)
  imports them into Vulkan (`VK_KHR_external_memory_win32`, KMT handles), hands each one back to
  Direct3D 11 with a queue family release at every submission, and waits for the submitted work
  before gfxstream releases a texture's keyed mutex to the compositor. Microsoft's gfxstream caps
  the version it reports at 3.0; that one function is answered in memory (after an exact byte
  check) when the Vulkan display offers 3.1. Android reports the version SurfaceFlinger gets
  (`frameworks/native` 0003, `frameworks/base` 0007), so apps and Google Play see 3.1 only when
  it is really there. Without a driver that imports such textures (some older Intel drivers), ANGLE
  stays on Direct3D 11 and Android on 3.0.
* **Vulkan 1.2 for Android apps.** WSA's Vulkan driver setting (`HKCU\Software\Microsoft\WSA`
  `VulkanDriver`) is set to Direct3D 12, which runs Android's Vulkan on Dozen. WSA 2407's own
  Dozen crashed in current apps; Mesa 26.3.1's Dozen with
  [graphics/patches/mesa-26.3.1-dzn-wsa.patch](graphics/patches/mesa-26.3.1-dzn-wsa.patch) imports
  the cross-adapter heaps gfxstream allocates, runs on the GPU WsaClient chose (WSA's
  `GraphicsPreference`), and lifts gfxstream's 2 GB cap on every Vulkan memory heap (in memory,
  after an exact byte check), which made big games fail with "could not get memory for an image".
  ANGLE keeps OpenGL ES on the GPU's own Vulkan driver at the same time.
* **Why two switches: Chrome.** With Vulkan present, Chrome on Android draws through it on every
  GPU but Intel's, and then requires `samplerYcbcrConversion`, which Dozen lacks: its GPU process
  failed in a loop and most of Chrome stayed black on NVIDIA. gfxstream has the Android Emulator's
  Ycbcr emulation, off in WSA 2407; Dozen turns it on in memory, after an exact byte check, while
  gfxstream enumerates it, and Chrome starts. Its videos still stay black there and busy pages can
  flicker (Chrome's Vulkan frames through Dozen and ANGLE's compositing are not yet in step), so
  Vulkan is a switch of its own for the games that need it. OpenGL ES 3.1 alone keeps Chrome on
  OpenGL ES and runs cleanly on Intel and NVIDIA.

<details>
<summary><b>What was replaced, and why ANGLE needed a branch choice and a patch</b> (15.0.20261130.5)</summary>

The libraries are laid over WSA's Windows package by `scripts/android/package-release.sh --overlay`:

| File | Source | Notes |
|---|---|---|
| `libEGL.dll`, `libGLESv2.dll` | ANGLE `chromium/8037` (M154), Clang | `angle_force_context_check_every_call=true`, [graphics/patches/angle-chromium-8037-context-switch-rebind.patch](graphics/patches/angle-chromium-8037-context-switch-rebind.patch) and, from 15.0.20261202, [angle-chromium-8037-vulkan-d3d11-interop.patch](graphics/patches/angle-chromium-8037-vulkan-d3d11-interop.patch) ([angle-chromium-8037-egl-trace.patch](graphics/patches/angle-chromium-8037-egl-trace.patch) is for diagnosis: compiled out unless `angle_enable_trace=true`); signed by WSA-Rust's publisher |
| `vulkan-1.dll` | Khronos Vulkan-Loader `vulkan-sdk-1.4.363.0`, MSVC, static CRT | signed by WSA-Rust's publisher |
| `vulkan_dzn.dll` | Mesa 26.3.1 Dozen, MSVC, from 15.0.20261202 | [graphics/patches/mesa-26.3.1-dzn-wsa.patch](graphics/patches/mesa-26.3.1-dzn-wsa.patch); used only with Vulkan for Android apps on; signed by WSA-Rust's publisher |
| `dxil.dll` | Windows SDK 10.0.28000.0 (1.9.2602.17) | keeps Microsoft's signature, which Direct3D 12 requires to validate shaders |
| `gfxstream_backend.dll` | WSA 2407 | Microsoft's; two answers patched in memory only, as described above |

gfxstream drives one GL context per guest context (each Android app, SurfaceFlinger) from many
threads on one Direct3D 11 device, while ANGLE's Direct3D 11 backend keeps one state manager per
device. ANGLE's own mode for such clients, `angle_force_context_check_every_call`, serializes the
contexts and resyncs a context when another one made the last call. Two things had to be right for
that:

* **The branch.** ANGLE's main line is moving EGL from one global lock to per-display locks
  (September to November 2026); there `eglMakeCurrent` on one thread no longer waits for another
  thread's draw, and gfxstream crashed on its first guest frame. `chromium/8037` (M154) is the
  newest milestone branch that still has the global lock.
* **The patch.** The mode resynced every bound object on each context switch, and gfxstream
  switches many times per frame: the WebGL Aquarium with 30000 fish ran at 23.4 fps against 31.2
  with WSA 2407's ANGLE (Intel Arc 140V). The patch rebinds a context the way `eglMakeCurrent`
  does (state bits, the backend's per-context caches and queries) and leaves the objects' own state
  alone, which shared objects already report to every context that binds them: 30.4 fps.

Resizing an Android Settings window for 4 s on the Intel Arc 140V drew 59 frames (median 105 ms
per frame) against 46 (129 ms) with WSA 2407's libraries. Most of that time is the app laying
itself out again at every new size, which no host library can remove.

Checked on an Intel Arc 140V (a stress test with several apps, window resizing, video and WebGL:
no `WsaClient` crash, the same memory use as before) and on a GeForce GTX 1650 with a UHD 630
(Android starts on the GeForce; Chrome, YouTube, Minesweeper and the Play Store open and draw).

</details>

## AOSP patches

Every change to AOSP is a small patch in `android/patches/`, written for WSA and kept generic
where possible.

| Patch | Why |
|---|---|
| `system/core` 0001 fs_mgr: resolve SCSI addresses | WSA's fstab names disks as `SCSI=h:c:t:l`; Microsoft's Android 13 fs_mgr resolved them through `/sys/bus/scsi/devices`. Needed for /vendor, /data and /metadata. |
| `system/core` 0002 tombstoned: named temporary files | `/data/tombstones` is a virtiofs share without `O_TMPFILE`; Android 15 tombstoned aborted on every crash, so no crash report reached Windows. |
| `system/core` 0003 tombstoned: named temporary file on any `O_TMPFILE` failure | WSA's virtiofs shares answer `O_TMPFILE` with `EIO`, not `EOPNOTSUPP`, so 0002 did not take effect and tombstoned still aborted on every native crash. |
| `bionic` 0001 regex: bytes as unsigned characters | bionic builds the NetBSD regex without `NLS`, so the pattern and the subject are read straight from `char`, which is signed on x86_64: every byte from 0x80 up (UTF-8 text such as "ą", "ł", "™") became a negative character and indexed a 32-byte bitmap 512 MB out of bounds. `grep "[ąę]"`, `grep -i -E "marek\|plain"` on Polish text or `getprop \| grep -i -E "a\|b"` (the device name has "™") crashed, and `grep ą` found nothing. On arm64 `char` is unsigned, so x86_64 now behaves exactly as phones do. |
| `external/icu` 0001 32-bit ARM: abort without `std::__libcpp_verbose_abort` | Used only for the 32-bit ARM ICU that replaces Houdini's (#164): a failed libc++ check in `libicuuc` called `std::__libcpp_verbose_abort`, which Houdini's Android 13 libc++ does not export, so the guest linker could not load `libicuuc`. On 32-bit ARM those checks now abort without a message; no other architecture changes. |
| `frameworks/native` 0001 SurfaceFlinger: WSA layer metadata | Sends `com.microsoft.wsa.{taskid,windowtype,secure}` generic layer metadata to the WSA composer (HIDL composer 2.4); the task id is inherited down the layer tree, as Microsoft's Android 13 SurfaceFlinger did. |
| `frameworks/native` 0002 SurfaceFlinger: no present fences without a sync framework | WSA declares `ro.surface_flinger.running_without_sync_framework=true`: its composer returns no present fences. Android 15 decides whether present fences are reliable from a composer capability only, so every frame logged `trackPendingFrame: Invalid present fence` (about 60 lines a second) and apps were told display present times exist. Without a sync framework they are now treated as unreliable, as older SurfaceFlinger versions (`DispSync`) did. |
| `frameworks/base` 0001 StorageManager: no project quota on virtiofs | Quota ioctls fail on the Windows folder share. |
| `frameworks/base` 0002 WM Shell: PiP menu on any display | WSA's shell attaches the PiP menu as a shell-root window tagged with the task id and moves it between displays. |
| `frameworks/base` 0003 PackageManager: always send the APK list to verifiers | Android 14 sends `EXTRA_VERIFICATION_ROOT_HASH` only for incremental installs; WSA's verifier (Windows-side package scanning) needs it for every install, otherwise all installs fail. |
| `system/vold` 0001 signal emulated storage | Sets `external_storage.emulated_0.mounted`, which the Windows folder sharing waits for. |
| `system/linkerconfig` 0001 vendor native bridge | Houdini lives in /vendor and is reached through a /system symlink; Android 15's isolated system namespace rejected it silently, so ARM apps failed with `EM_AARCH64 instead of EM_X86_64`. /vendor is permitted only when a native bridge is configured. |
| `packages/modules/Connectivity` 0001 Ethernet capabilities on PC devices | WSA mirrors the host network into eth0 (Wi-Fi transport for app compatibility, metered, roaming). Android 14 limited this to automotive devices and a single transport. Restored for `FEATURE_PC` devices. |
| `packages/modules/Connectivity` 0002 Ethernet: no IP configuration from the host means DHCP | WSA's SystemApp gives eth0 a static address while the host routes Android through NAT, and none while the host mirrors its own network into eth0 (WSA Settings › Local network access), where eth0 gets the host's address by DHCP. Android 15 kept the stored NAT address, and Android had no network with local network access on (#26). |
| `packages/modules/Wifi` 0001-0003 Wi-Fi through the Windows host | WSA has no Wi-Fi adapter, and apps that check Wi-Fi found none. `wsa-wifi` gets the Wi-Fi connection Windows reports and the access points of Windows' scans from `WSA-Rust.exe` over vsock `WSWF`; `WifiManager` reports that connection (or `VirtWifi` on a wired PC), `startScan` asks Windows for a scan, and `getScanResults` returns its access points with their raw 802.11 information elements and positive timestamps. Read-only: nothing in Android changes Windows' Wi-Fi. |
| `art` 0001 settle the JNI id type in translated child zygotes | A child zygote (an app's app zygote) returned from post-fork setup before choosing its final JNI id type, so it preloaded guest libraries with one JNI function table and its children switched to another one that the native bridge had never made callable from guest code. Chromium's sandboxed renderers crashed on their first JNI call. |
| `art` 0002 nativeloader: an app on a system partition loads its own libraries | A class loader an app makes itself gets an isolated linker namespace that may load anything under `/data` and `/mnt/expand` (AOSP's workaround for apps that call `System.load()` with absolute paths). An app on a system partition keeps its libraries in its folder there: Chrome, which makes the class loaders of its isolated splits itself, crashed at start when integrated into `/product` (`libelements.so ... is not accessible for the namespace`) although its base loaded `libchrome.so` from the same APK. Such a namespace now also permits the folder of the calling APK when that is an app folder on a system partition - the app's own files and nothing else. |
| `art` 0003 RegisterNatives: trampolines for guest code outside bridged namespaces | ART wrapped the function pointers of `RegisterNatives` for the native bridge only when the class's loader had a bridged library namespace. Android's frame pacing library Swappy (Unity and many other games) loads its own Java class from dex bytes and registers its native methods there, so ART kept raw ARM pointers and the Java thread that called them crashed (Candy Crush Saga, Subway Surfers). A pointer into memory the host may not execute is guest code and now gets the trampoline too. |
| `frameworks/base` 0004 zygote: no seccomp for native bridge code | Guest code cannot install working seccomp filters: they check the guest architecture and system call numbers while the kernel sees the host's calls, so the first call after installation killed the process (Chromium's renderer sandbox, `SIGSYS`). In processes that run through a native bridge, `seccomp(2)` and `prctl(PR_SET_SECCOMP)` now fail as on a kernel without seccomp, after Android's own filters are in place. |
| `system/sepolicy` 0001 hal_bluetooth: hardware rules for non-coredomain HALs only | WSA-Rust's Bluetooth HAL is a platform (coredomain) process that bridges HCI over vsock and touches no sysfs, rfkill, uhid, UART or vendor property. Those rules are scoped to `{ hal_bluetooth -coredomain }`, so the HAL passes the coredomain neverallows without loosening them. |
| `system/sepolicy` 0002 hal_telephony: hardware rules for non-coredomain HALs only | The same for the RIL, whose modem is reached over vsock: no radio or tty devices, EFS, sysfs or vendor shell. |
| `hardware/ril` 0001 librilutils: platform build | Built for system_ext: the RIL is a platform HAL. |
| `hardware/interfaces` 0001 radio compat: platform build | Built for system_ext and installed in `/system_ext/lib64`: the platform linker namespace does not search a `hw` folder. |
| `device/google/cuttlefish` 0001 RIL: platform build listening for the host modem | Cuttlefish's AT-command RIL runs as a system_ext HAL and listens on vsock (`-L`) for the modem bridge on Windows; base64 from BoringSSL; 64-bit only. |
| `device/google/cuttlefish` 0002 RIL: refuse data calls without retries | There is no mobile data in WSA. A failed data call reached Android as "retry at once", and with an APN list it retried every few milliseconds until the network stack ran out of receivers and system_server restarted. The RIL now answers with a permanent "service option not supported". |
| `device/google/cuttlefish` 0003 rild: explicit library without modem simulator ports | rild skipped loading the RIL when Cuttlefish's `ro.boot.modem_simulator_ports` was unset, which WSA does not set; it now loads the library given with `-l`, and copies the library's arguments without writing past the end of `argv`. |
| `packages/services/Mms` 0001 MmsService: MMS through the WSA-Rust host | Android has no cellular network in WSA, so MMS could not be downloaded or sent. With the `wsa-mms` daemon present, each HTTP exchange goes through a loopback tunnel to it, and WSA-Rust on Windows opens the operator's MMS access point on the modem and connects. The "MMS data enabled" check is skipped (Android has no mobile data setting there). |
| `packages/providers/TelephonyProvider` 0001 reload APNs when the build fingerprint changes | TelephonyProvider reloads `apns-conf.xml` only when `ro.build.id` changes, which WSA-Rust releases of one Android version keep; an update never brought the APN list (and so MMS) to existing user data. |
| `packages/providers/MediaProvider` 0001 keep the media scan out of PC | `/sdcard/PC` holds the Windows drives and folders shared with Android. Its `.nomedia` keeps a scan out only while the file holds the folder's path, and any app writing below it clears that, so the next scan walked every shared drive. The scanner now skips PC like `Android/data`. |
| `frameworks/base` 0005 input: no layout notification for built-in keyboards | WSA's keyboard is built in, and Windows applies the user's layout before Android sees a key, so Polish, German or other letters arrive right with Android's default layout. Android 15 still posted "Keyboard layout set to English (US). Tap to change" as a Windows notification after every start, and changing the layout there would translate the keys twice. External keyboards (USB, Bluetooth) still get the notification. |
| `frameworks/base` 0006 WM: an app's window place is remembered for its launcher trampoline | Many apps start from a trampoline that starts the real activity in a new task and finishes (the Play Store's AssetBrowserActivity). Its splash screen makes it a Windows window for a moment; WSA's launch params modifier opens the real activity exactly there. When the app's window is saved (moved, closed), its place is now remembered for the trampoline too, so the next start opens both where the user left the app instead of a window that appears in one place and the app in another. |
| `frameworks/native` 0003 RenderEngine: publish the OpenGL ES version | Android reported the vendor's fixed `ro.opengles.version` (3.0). SurfaceFlinger's RenderEngine now publishes the version its GL context really has (`sys.wsa.opengles.version`, `wsa_gles.te`): 3.1 with OpenGL ES 3.1 on, 3.0 otherwise. |
| `frameworks/native` 0004 libvulkan: the core command for the KHR descriptor template update | WSA's gfxstream guest driver sends `vkUpdateDescriptorSetWithTemplateKHR` straight to the host, past the bookkeeping its batched descriptor updates depend on. The host never created the descriptor set, and every draw that bound it read no textures and no uniforms: Unity games showed a black screen with sound. `VK_KHR_descriptor_update_template` became core in Vulkan 1.1 unchanged, so the KHR name now gets the core command whenever the driver has it. |
| `frameworks/base` 0007 OpenGL ES version from SurfaceFlinger | PackageManager's feature list and the configuration apps read (`reqGlEsVersion`) take that version, so Google Play and apps see 3.1 exactly when the host offers it. |
| `frameworks/base` 0008 SystemUI: keep the biometric prompt for Windows Hello | When Windows Hello asks for a fingerprint, face or PIN, its dialog takes the focus, WSA puts its placeholder activity in front, and Android's prompt took that for "cancel" and closed: the PIN then went nowhere (#13). A cancel, back or credential abort while the WSA placeholder is on top is now ignored, so the prompt waits for Windows Hello's answer. |
| `frameworks/base` 0009 PackageManager: list packages with their labels | `cmd package list packages --show-label` adds each app's label, so WSA-Rust's **Apps** panel on Windows shows the apps' names from Android in one call. |
| `frameworks/av` 0001 ACodec: room for held frames with single-buffer decoders | WSA's hardware decoders (Microsoft's Latte, decoding on the Windows host) ask for one output buffer, and ACodec gave a decoder exactly its minimum to share with the app. An app that keeps a few decoded frames before showing them (Chrome) got one frame and waited forever: YouTube in Chrome stopped at its first frame. Such decoders now get at least 8 (as many as they ask for if they refuse more). |
| `frameworks/av` 0002 OmxInfoBuilder: no Microsoft AV1 decoder | Microsoft's `OMX.android.latte.av1.decoder` leaked `av1decodermft_store.dll` threads and memory in `WsaClient.exe`. It is skipped for `video/av01`, so apps decode AV1 through `dav1d` inside Android. |
| `packages/modules/Bluetooth` 0001 A2DP: devices connected in Windows count as connected | Companion apps (Sennheiser Smart Control and others) look for their headphones among A2DP's connected devices before they open their own RFCOMM channel. WSA-Rust's Bluetooth bridge sends the headphones Windows has connected (a vendor event the HAL turns into `sys.wsa.bluetooth.connected`), and A2DP counts the ones bonded with Android as connected (#12). No state machine connects and the active device never changes, so the sound stays with Windows. |
| `packages/modules/Bluetooth` 0002 A2DP: announce the devices Windows connects or drops | Apps that read the connected list only at start learn about later changes from the `CONNECTION_STATE_CHANGED` broadcast. A2DP now sends it when the bridge's list changes (`__system_property_wait` on `sys.wsa.bluetooth.connected` in `libbluetooth_jni`). |
| `packages/modules/Bluetooth` 0003 Headset profile: devices Windows has connected | Smart Control Plus (Flutter) refuses headphones without both A2DP and HFP (`ERRA2DPNA`). With `bluetooth.profile.hfp.ag.enabled` on, HeadsetService answers apps' binder calls (connected devices, connection state) from the same list. No HFP broadcast and no state machine change, so Telecom keeps calls on Windows (#12). |
| `art` 0004 seal the JNI function tables in translated processes | Under the ARM translator a guest gets a copy of `JNIEnv` that still points to ART's own function table. Apps that hook JNI (Xiaohongshu / rednote through `libtiny`) `mprotect` that table writable and put ARM code into it, and the next JNI call from x86_64 code crashed. After the native bridge is loaded, ART seals the tables with `mseal`, so the hook fails cleanly and the app runs (#20). |
| `art` 0005 seal the JNI function tables only in 64-bit processes | `mseal` is a 64-bit system call, and the seccomp policy of 32-bit apps traps it: every 32-bit ARM app (Houdini) was killed with `SIGSYS` at start (#64). The 64-bit translator has no 32-bit counterpart, so 32-bit processes skip the sealing. |
| `art` 0006 the function pointer for a native bridge older than version 7 | Intel Houdini runs armeabi-v7a code in 32-bit processes. The one in Microsoft's Android 13 vendor image implements native bridge version 6, which has no `getTrampolineForFunctionPointer`: it wraps the functions guest code registers with `RegisterNatives` itself, as Android 13 expected. Android 15 asked the bridge for that trampoline and got a null pointer, so every 32-bit ARM app that registers natives aborted ("Check failed: native_method != nullptr", VLC as soon as its media library starts). Older bridges keep the pointer as it is. |
| `frameworks/base` 0010 WM: fixed-size apps scale up to their window | An app that cannot be resized (most Unity games) runs in size compatibility mode, and Android 14 and later scale it only down to its window, or up in desktop mode. Every WSA app window is a freeform Windows window, so a maximized 1280x720 game stayed 1280x720 in the middle of the window (#65). Freeform windows scale such apps up again, as Microsoft's Android 13 did. |
| `frameworks/base` 0011 WM: fixed-size apps scale up in full screen too | F11 in WsaClient makes the window full screen, and Android moves the app's task to the fullscreen windowing mode with it, so the app went back to its own size in the middle of the screen, with the size compatibility restart button in the corner (#76). Up-scaling is allowed in the fullscreen windowing mode as well, as on Microsoft's Android 13. |
| `frameworks/base` 0012 AM: no app zygote for apps run through a native bridge | Isolated services with `useAppZygote` start from the app's own child zygote, which preloads the app's code. When that code runs through a native bridge, the translator in the app zygote has already mapped its code cache from a memfd shared between its writable and executable mappings, and every forked process inherits the same pages: the isolated processes wrote their translations over each other's. Renderers of ARM-only Chromium browsers (Microsoft Edge from Google Play) crashed in translated code, and a tab showed an empty or "offline" page until it was reloaded. Such services start from the regular zygote, where the bridge sets up a code cache of its own after the fork. |
| `frameworks/native` 0005 libgui: ANativeWindow hooks callable from translated code | A window an arm64 app gets from Android is a `Surface` whose function pointers are x86_64 code. Libraries that call them directly, as the inline helpers of `<system/window.h>` do, crashed under ndk_translation with `SEGV_ACCERR`: video players froze on their first frame or cover image with sound, showed a black video area, or the app closed (#107, #108). In processes where the native bridge is initialized, the hooks are registered with the translator when the first `Surface` is created. |
| `frameworks/base` 0013 StorageManager: scan files written over WSA-Rust's SMB drive | The kernel's SMB server (`ksmbd`) writes straight to `/data/media/0`, past MediaProvider's FUSE, so photos and files copied from Windows through drive `Z:` did not appear in Gallery until a rescan. `wsa-smbd` watches `/data/media/0` with inotify while the drive is on and sends the paths touched by SMB traffic over `/dev/socket/wsa_smbd`; after boot StorageManagerService calls `MediaStore.scanFile()` for each, so new, renamed and deleted files show at once. |
| `frameworks/base` 0014 input: WSA's mouse events come from Microsoft's touch screen, with `frameworks/native` 0006 | WSA turns the Windows mouse into injected touches, hover and wheel events, and since Android 13 every injected event carries the device id of no device. Apps that take input only from a real device ignored every click: WhatsApp Business at registration. All pointer events of WSA's input bridge (`com.microsoft.windows.userapp`) now carry the id of Microsoft's unused `virtual_touchscreen`, so they stay one device as before, and the dispatcher keeps it for them only. Other injectors, keys and other sources are unchanged. |
| `frameworks/base` 0015 WM: check a transition again after a pause timeout | Closing an app's window in Windows removes its task, and the CLOSE transition does not count the closing activity as ready while it pauses. A busy app (Microsoft Edge, translated from ARM, among others) did not answer the pause, and after the 500 ms pause timeout nothing asked for a layout, so the transition waited for its 5 s sync timeout and held the transitions queued behind it. A layout is now requested when a pause completes for an activity in a sync. WsaSystemUI also removes the Windows window as soon as the task is being removed, instead of after Android destroyed its activities (up to 10 s more for an app that does not answer). |
| `frameworks/base` 0016 SystemUI: lock screen without a view | WSA has no lock screen view: apps are Windows windows, and WSA-Rust's lock screen asks in a window of its own. SystemUI skipped its lock screen animations without a view but never told WM they were over, so every later window change waited for WM to give up: the unlock window got no input focus, and Android stayed locked 10 s after unlocking. Unlocking with the window not in front (Windows Hello) went through the going-away animation, which needs the views: it waited 10 s for WM and then crashed SystemUI. Skipped animations now finish at once, and without a view Android leaves the lock screen as it does when an app covers it. |
| `frameworks/base` 0017 PM: extract native libraries that run through a native bridge | Apps may keep their native libraries uncompressed in the APK (`extractNativeLibs=false`), and the package manager then leaves the app's library folder empty. ARM-only apps run through the translator, and loaders such as React Native's SoLoader look for their libraries in that folder, and inside the APK only under `lib/x86_64`: Memrise from Google Play died at start with "couldn't find DSO to load: libreactnative.so" (#184). Libraries of an ABI that runs through the native bridge are now extracted at install and on every update, whatever the APK asks for; x86_64 libraries keep the APK's choice, and the ARM64 build has no bridge, so nothing changes there. |
| `frameworks/native` 0007 EGL: core OpenGL ES names from their extension, no garbage from unimplemented calls | Firefox flashed its page white a few times after every start (#123): WebRender loads the OpenGL ES 3.2 name `glGetGraphicsResetStatus`, WSA's driver has only `glGetGraphicsResetStatusEXT`, and the loader's stand-in `gl_unimplemented` returned nothing, so Firefox read a garbage status as a GPU reset. The loader now tries the `EXT` and `KHR` postfixes as it does `OES`, and the stand-in returns zero. |
| `frameworks/native` 0008 EGL: `GL_EXT_multisampled_render_to_texture` for Unity, emulated as ANGLE does | MONOPOLY GO stayed black: Unity 6 URP antialiases only through `GL_EXT_multisampled_render_to_texture`, and WSA's OpenGL ES driver multisamples renderbuffers but does not have the extension, so every frame failed ("Attachment 0 was created with 1 samples but 2 samples were requested"). libEGL now emulates it in Unity's contexts (threads `UnityMain`, `UnityGfxDeviceW`), the way ANGLE does on GPUs without tiles: a multisample renderbuffer stands in for the texture, and a blit resolves it into the texture when the app binds another framebuffer, reads from it, deletes it or calls `glFinish`; `glInvalidateFramebuffer` skips the resolve. Other apps keep the driver as it is. `debug.wsa.msrtt=1` turns it on for every OpenGL ES 3 context, `0` off. |
| `external/angle` 0001 Vulkan: `GL_EXT_multisampled_render_to_texture` on Dozen | Android's ANGLE emulates the extension only on tilers. An app put on ANGLE over Vulkan for apps (Dozen) now gets it too, resolved at the end of each render pass as on desktop GPUs, so Unity 6 URP games draw there as well. |
| `libcore` 0001 Runtime: apps see at most 8 processors | Windows gives WSA's VM every thread of the PC, often 16 or more, while apps are written for phones, which have 8 cores, 10 at the most. Hago sizes a thread pool's core by `availableProcessors()` under a fixed maximum of 15, and the pool threw at start on a PC with 16 threads (#146). Apps (uid 10000 and up) now get at most 8, read each time, so a process sees its own uid; the system keeps the full count, and apps still run on every processor. |

## Device configuration notes

* `fstab.{1,2}.windows` are installed to `/system/etc`: WSA has no boot ramdisk, so
  first-stage init can only find the mount table in the system image.
* `WsaFrameworkOverlay` sets `config_disableLockscreenByDefault`. WSA 2407 disabled the
  lock screen through SettingsProvider; Android 14+ reads LockSettings, and a showing
  keyguard holds a sleep token that keeps every activity invisible.
* App data backup, which WSA 2407 did not have: the device declares
  `android.software.backup` and `WsaSettingsProviderOverlay` turns backup on by default
  (to the Google account on the Google Play variant).
* Consent defaults (set once at first boot, later user choices are kept): Play Protect
  scanning on and consented, backup on; sending unknown apps to Google and background
  Wi-Fi / Bluetooth scanning off. Location follows the Windows setting.
* adb lets in any computer that reaches it, with root (`adb root`): `ro.adb.secure=1` sends
  each new key to the framework's confirmation component, and Microsoft's `AdbPromptRedirector`
  there allows every key on a debuggable build. Android stops adbd while developer mode is off.
  WSA-Rust's switch serves adb on `127.0.0.1:58526` through its background host, and WsaClient
  then opens no listener of its own, so only this PC reaches adb. Turned on in WSA Settings
  instead, developer mode lets WsaClient forward port 58526 on all addresses, and Microsoft's
  package opens that port to the private network.
* Debuggable builds start a shell on the serial console, and Android then posts "Serial
  console enabled - performance is impacted", which WSA shows as a Windows notification after
  every start. `init/init.wsa-rust.rc` stops that shell; adb and `0` are the ways in.
* Google Play variant: `registration/` (`WsaNextRegistration`) waits for Play services to
  check in with Google (`CHECKIN_COMPLETE`) and offers the registration. A click on an Android
  notification does not come back to Android on WSA for an app without a launcher activity
  (WSA forwards the notification to Windows, but no click event reaches Android, for any of its
  buttons), so the notice is Windows' own: the app asks `wsa-elevated` ("RGWN"), which reads the
  ID and hands it to WSA-Rust's host over vsock port `0x57535247` ("WSRG", connected whenever
  the host runs, root for apps on or off). `wsa-elevated` also hands the ID over each time the
  host connects, so a host started or updated while Android runs has it too. The host's notification-area icon shows the
  notification; a click (or the icon's menu item) copies the ID to the clipboard and opens
  Google's page through Explorer, so the browser does not run elevated like the host. The host
  then remembers a digest of the ID (not the ID) and answers later offers of it with "done".
  Without the host or its icon, the app posts its own notification with the ID (**Copy ID**,
  **Open page**, **Done**), which at least shows it. A new installation gets a new ID. Play
  services up to 25.x give the device ID to any app holding `READ_GSERVICES`; from 26.x on
  their provider gives it only to Google-signed apps (`GoogleSignatureVerifier`, logged as "is
  not approved to access the device ID"). The app then asks `wsa-elevated`, which answers this
  one package only (the uid comes from the kernel) with the number read from Play services'
  `Checkin.xml` by `wsa-elevate-exec --gsf-id` - no shell, no Windows Hello, nothing else read.
  Play services announce the check-in before their preferences reach the disk, so the reader
  waits for `Checkin.xml` to be written (inotify, at most 20 seconds) when the ID is not there
  yet.
* The vendor partition links against VNDK 33, so the build ships the v33 VNDK snapshot
  (`PRODUCT_EXTRA_VNDK_VERSIONS := 33`), like Android's GSI.
* Runtime properties match WSA 2407: no RescueParty, no predictive back, FUSE
  passthrough for emulated storage.
* The released build is debuggable (root for apps needs it), but its developer-only StrictMode
  logging is off (`persist.sys.strictmode.disable=true`): it wrote dozens of dropbox entries
  about AOSP's own disk access at every start. Set it to `false` to see them again.
* Microsoft's UserApp and SystemApp killed all background app processes before every launch from
  Windows; Android 15 refuses that without `KILL_ALL_BACKGROUND_PROCESSES`, so each try only
  logged a denial. Their own switch, `persist.sys.disable_cache_cleanup=true`, turns it off:
  apps in the background stay warm and reopen at once, and memory is left to lmkd and the
  Hyper-V balloon, as on any Android device.

SIM, SMS and MMS in short (the details follow):

```mermaid
%%{init: {"flowchart": {"curve": "basis"}} }%%
flowchart LR
    classDef win fill:#0f172a,stroke:#38bdf8,stroke-width:1.5px,color:#f0f9ff
    classDef droid fill:#052e1a,stroke:#3ddc84,stroke-width:2px,color:#ecfdf5
    classDef hw fill:#2e1065,stroke:#a78bfa,stroke-width:1.5px,color:#ede9fe

    subgraph WIN["Windows"]
        MODEM(["Mobile broadband modem<br/>SIM · message store"]):::hw
        BR(["Modem bridge<br/>answers AT commands with mbnapi"]):::win
        RELAY(["MMS relay<br/>opens the APN while an MMS moves"]):::win
        MMSC(["Operator's MMS server"]):::hw
    end
    subgraph ANDROID["Android"]
        RIL(["RIL"]):::droid
        TEL(["Telephony · SMS app"]):::droid
        MS(["MmsService<br/>loopback tunnel"]):::droid
        D(["wsa-mms"]):::droid
    end
    MODEM <-->|"SMS PDUs · deleted once Android has them"| BR
    BR <-->|"WSRL · +CMT · AT+CNMA"| RIL
    RIL <--> TEL
    TEL -->|"download · send"| MS --> D
    D -->|"WSMM · APN and server"| RELAY
    RELAY -->|"second packet context"| MMSC
```

* Telephony: `telephony/` runs Cuttlefish's AT-command RIL (`libcuttlefish-rild` with
  `libcuttlefish-ril-2`) as a platform HAL in system_ext. The patches in
  `patches/device/google/cuttlefish`, `hardware/ril` and `hardware/interfaces` build it, libril and
  the radio compat library for system_ext, give the RIL `-L <vsock port>` (listen; Cuttlefish
  connects to its host instead) and replace libcuttlefish_utils' base64 with BoringSSL's;
  `patches/system/sepolicy/0002` scopes hal_telephony's hardware rules to non-coredomain HALs,
  as for Bluetooth. The RIL listens on vsock port `0x5753524C` ("WSRL"); the modem bridge in
  `WSA-Rust.exe` (`crates/wsa-telephony`) connects when the PC has a mobile broadband modem and plays
  the modem: it answers the AT commands with the Windows mobile broadband API (`mbnapi.h`: SIM,
  registration, signal, service centre, SMS in PDU form). The SIM files Android reads through
  `AT+CRSM` come from a small USIM table (the layouts of Cuttlefish's test card with the real
  ICCID and MNC length); Windows gives no raw access to the card. Features:
  `android.hardware.telephony` with `.gsm`, `.messaging`, `.subscription` and `.radio.access` -
  not `.calling` or `.data` (`config_voice_capable` is false): a laptop's modem has no voice path
  and the PC has its own network. A message Android has acknowledged is deleted from the modem's
  store (20 messages on the test modem), as a phone does with its SIM. So whatever is still in
  the store is not in Android yet: messages that came while Android was off go to it when its
  telephony starts, read or not (Windows marks a message read as it arrives when nothing takes
  it). The sign that Android listens is its first `AT+CIMI` (asked only by Android's telephony,
  after its handlers are registered) or `AT+CNMI`; the RIL sends the latter only from
  `onSIMReady`, which a reconnect can skip. `WSA-Rust.exe modem` shows what Android will see,
  including the stored messages (index, status, time stamp, kind such as text, MMS notice or
  part i/n; no sender, no text).
* MMS: Android has no mobile data, so MmsService
  (`patches/packages/services/Mms`) asks for no cellular network when `/dev/socket/wsa_mms`
  exists. Each HTTP exchange goes through a loopback tunnel to the `wsa-mms` daemon
  (`telephony/wsa-mms.cpp`), which joins it with the connection the host keeps on vsock port
  `0x57534D4D` ("WSMM"). The tunnel's first line names the APN (from AOSP's
  `apns-full-conf.xml`, installed as `/product/etc/apns-conf.xml`) and the server: the APN's MMS
  proxy, or the MMS server itself. The host opens that APN on the modem as a connection of its
  own (`ConnectivityManager.AcquireConnectionAsync`: a second packet context with its own
  interface; the PC's internet stays as it is), looks the name up through that interface's name
  servers, connects from its address, answers `OK` and passes the bytes through. The APN is open
  only while an exchange runs. MMS notices (WAP push to port 2948) arrive as SMS, but Windows'
  SMS router takes them out of the modem's store as they come. While Android runs, the bridge
  reads each new message as the modem reports it, before the router takes it. The host also
  registers with the router (`SmsMessageRegistration`, Peek: the router goes on as before) to give
  Android the notices it would miss, as SMS-DELIVER PDUs kept in memory until Android
  acknowledges them; Android drops a notice it already has (same transaction). In the tests so
  far the router has passed no notice to that registration, so a notice that comes while Android
  is off is still lost (open).
* Mobile data: none in Android. The RIL answers every data call at once with "service option not
  supported" (`patches/device/google/cuttlefish/0002`), a permanent failure Android does not
  retry, and `ro.com.android.mobiledata` is false. Before that, a generic error reached Android as
  "retry at once": with an APN list it retried every few milliseconds, and its network stack ran
  out of receivers and took system_server down.
* Telephony, the limits and edge cases known so far:
  * One modem: the PC's first mobile broadband interface, with the SIM Windows has active. No
    calls (a laptop's modem has no voice path).
  * SMS that arrive while Android is off stay in the modem's store and go to Android when its
    telephony starts. A full store (20 messages on the test modem) takes no more messages until
    Android has emptied it.
  * MMS notices are SMS too, but Windows' SMS router takes them out of the store at once. While
    Android runs, the bridge reads them first. A notice that comes while Android is off is lost
    for now (the router registration above has passed none yet), although the MMS waits on the
    operator's server until it expires. If the router refuses the registration, the host log
    says so.
  * MMS take the operator's MMS access point from AOSP's APN list, matched by MCC/MNC (and MVNO
    data). An operator missing from it has no MMS in Android (MmsService logs "Can not find valid
    APN"). TelephonyProvider reloads the list when the build fingerprint changes
    (`patches/packages/providers/TelephonyProvider`); AOSP compares only the build id, which
    stays the same between WSA-Rust releases, so an update never added the list.
  * The host opens the MMS access point as a second packet context. A modem or operator that
    allows only one context at a time fails there (`mms: Windows did not open APN ...` in the
    host log), and so do MMS. Tested with a Quectel RM520N-GL on Play (Poland): the APN opens
    within seconds, and the PC's internet connection stays up.
  * The MMS server is reached the way the APN says: through its MMS proxy (HTTP proxy form), or
    directly (`Host` header kept). An https server without a proxy works through `CONNECT`,
    which the tunnel in MmsService answers itself. An IPv6-only MMS APN uses the interface's IPv6
    address and AAAA lookups (not tested).
  * Privacy: no phone number, message text or MMS content is logged. The host log names the APN,
    the MMS server and the number of bytes; `WSA-Rust.exe modem` shows the store's messages
    without sender or text.
* Fingerprint: `fingerprint/` builds `android.hardware.biometrics.fingerprint-service.wsa`,
  an AIDL `IFingerprint` HAL whose sensor is Windows Hello (fingerprint, face or PIN in
  Windows' own dialog). It listens on a Hyper-V socket (vsock port `0x57534650`); the Windows
  Hello bridge in `WSA-Rust.exe` connects to it, pushes whether Windows Hello is available
  (Windows service and device notifications, published in `sys.wsa.fingerprint.hello`) and
  answers verification requests (cancelable: canceling in Android closes the Windows dialog).
  It is honest about what it is: WEAK strength (no TEE signs its auth tokens, so no
  KeyMint-bound keys), one template per user, "Windows Hello", kept in
  `persist.wsa.fingerprint.u<user>`. The integration layer's system_server service links
  Windows Hello automatically when it becomes available, without needing an Android screen
  lock - every authentication is verified by Windows Hello itself. `Settings.Global wsa_windows_hello = 0` turns the automatic link off.
  The lock screen listens for a finger also while it is not shown (screen off or dozing), so
  that a touch wakes a phone; a real sensor waits silently then. The HAL does the same: an
  authentication whose context says "keyguard" and a display state other than `LOCKSCREEN`
  waits, and Windows Hello opens only when the lock screen is shown (`onContextChanged`).
  Otherwise Windows asked every time Android went to sleep, after 15 seconds without input.
  Apps (BiometricPrompt) are asked at once. The optional "Remember Windows Hello" (setting
  `HelloRemember`, off by default) is decided on Windows: the bridge answers "verified" without a
  dialog within the chosen time after a real verification, and forgets it on every session lock,
  sign-out or disconnect (`WTSRegisterSessionNotification`). The elevation bridge never uses it.
* Screen lock (optional, discussion #172): WSA declared no `android.software.secure_lock_screen`,
  so Android refused every PIN ("The device does not support lock screen"), Settings hid Screen
  lock, and apps and work accounts that need a secure device refused WSA. The feature is declared
  again (`wsa_common.mk`). WSA's SystemUI has no lock screen view at all, so the integration
  layer's keyguard controller does the job. The Windows Hello bridge also pushes the Windows
  session state (locked or unlocked, op 6) to the fingerprint HAL, which publishes it in
  `sys.wsa.fingerprint.session`; WSA-Rust's system_server service turns every change into a
  broadcast only SystemUI gets. Android locks when Windows locks and when it starts, not when
  WSA's display sleeps after 15 seconds without input (the lock delay and the power key lock are
  off by default). When Windows unlocks and Android allows a biometric unlock at that moment
  (Windows Hello linked, not right after a start, not after the strong auth timeout), Android
  unlocks with it as a WEAK biometric. Otherwise a WSA window asks for the PIN, password or
  pattern (drawn with the mouse, or typed as the numbers of its dots), checked by
  LockSettingsService with its usual
  attempt counting and lockouts. While Android is locked its apps' windows are hidden; starting
  an app opens the unlock window.
  After a start the credential is needed before the user is unlocked, and until then Android
  starts no app that is not direct-boot aware. Microsoft's SystemApp is one of them: it waits for
  `BOOT_COMPLETED`, and WSA shows no Android window until SystemApp reports in, so WSA hung at
  "Starting Windows Subsystem for Android" in 0.4.0. From 0.4.1 `wsa-elevated` listens on vsock
  "WSLK": at the end of the boot it tells WSA-Rust whether the user is locked and with which kind
  of credential (`dumpsys lock_settings`, no attempt spent), the host asks for it in a Windows
  window, and `cmd lock_settings verify` checks it with the usual attempt counting. The user's
  unlock ends Android's lock screen too, so nothing asks a second time. WsaClient ends a session
  whose SystemApp sends no heartbeat for two minutes, so while the user is locked the host sets
  WsaClient's own `KGDBEnabled` switch, which makes it wait (WSA-Rust sets it only when it isn't
  there, and takes it away once SystemApp has started).
* Google Play services holds the system activity recognizer role (`config_systemActivityRecognizer`,
  `rro/GoogleServices`), as on phones with Google's apps; it grants Play services
  `ACTIVITY_RECOGNITION`. Without it Play services refuses every step counting registration, and
  Samsung Health crashed and restarted in a loop, each time posting its notifications to Windows
  again.
* The same overlay sets what Google's own configuration overlay sets on phones for passwords
  and fonts: Google Password Manager is the default autofill service and the Credential Manager
  provider (`config_defaultAutofillService`, `config_enabledCredentialProviderService`,
  `config_primaryCredentialProviderService` and the hybrid and dialog components), so "Sign in
  with Google", saved passwords and passkeys work in apps; and `config_fontManagerServiceCerts`
  trusts Google's fs-verity certificate, without which every font update from Google (new
  emoji) failed with "Font validation failed". Play services is deliberately not the device
  configurator (`config_deviceConfiguratorPackageName`): with that role Google treats the build
  under its compliance rules and the Play Store showed "This device isn't Play Protect certified"
  instead of its sign-in screen, even with the device ID registered.
* Both HALs and the services that follow them are event driven: the HALs wait in `poll`/
  `accept`, system_server waits for their properties with `__system_property_wait`
  (`libwsanext_jni`), the Windows side connects when WSA's VM is up and learns of its end from
  the Host Compute Service.
* Bluetooth: `bluetooth/` builds `android.hardware.bluetooth-service.wsa`, an AIDL
  `IBluetoothHci` HAL in `system_ext` (framework manifest fragment, SELinux domain
  `hal_bluetooth_wsa`). It is the default AOSP HAL with a different transport: HCI in H4
  framing over a Hyper-V socket (the HAL listens on vsock port `0x57534254`; the Bluetooth
  bridge in `WSA-Rust.exe` connects to it and answers as the controller). The Android stack
  prefers it to the vendor's RootCanal simulator (`android.hardware.bluetooth@1.1-service.sim`,
  unused). The HAL publishes whether a bridge is connected (`sys.wsa.bluetooth.bridge`);
  WSA 2407 disabled Bluetooth with user restrictions set by its
  SystemApp at every boot, and in WSA-Rust the integration layer's system_server service
  sets `no_bluetooth` / `no_config_bluetooth` from that property instead: without the bridge
  Android offers no Bluetooth (rather than a stack that cannot start), and Bluetooth turns
  off cleanly when the bridge stops.
* NFC: `nfc/` builds `android.hardware.nfc-service.wsa`, an AIDL `INfc` HAL in `system_ext`
  (SELinux domain `hal_nfc_wsa`) that listens on vsock port `0x57534E46` and passes NCI 2.0
  packets to the bridge in `WSA-Rust.exe`. The bridge plays the NFC controller on top of a PC/SC
  reader (`NciController`, shared by both sides). Android 15's own NFC service in the
  `com.android.nfcservices` APEX runs on it unchanged; `android.hardware.nfc.xml` and
  `libnfc-nci.conf` come with the HAL. Without the bridge the HAL reports no tag.
* USB: `usb/` builds `wsa-usb`, which listens on vsock port `0x57535542`, takes one 16-byte
  request from the host (CID 2 only) and hands the same stream to the kernel's `vhci_hcd`
  through its `attach` file. From then on it is plain USB/IP between the kernel and the host.
  init loads `usbip-core.ko` and `vhci-hcd.ko` from `/system_ext/etc/usbip` in Android's
  `modprobe` domain at post-fs; `wsa-usb` itself (domain `wsa_usb`) can't load modules and
  touches no USB device. The modules come from the release's own kernel build, checked against
  its `SHA256SUMS` by `scripts/android/build.sh` (see `tools/kernel/README.md`), and the image then
  declares `android.hardware.usb.host`.
* VPN apps (`VpnService`, e.g. v2rayNG): WSA 2407's SystemApp also set `no_config_vpn` at every
  boot. On Android 13 that only locked Settings' VPN page; Android 15's consent dialog closes
  without asking while it is set, so no VPN app could start. The integration layer clears it at
  every boot (#45).

## The private integration layer (`vendor/wsa`)

Not distributed; listed so that the design is understandable.

* **wsa-services** (system_server classpath): WsaSystemService, WsaDisplayAreaPolicyProvider
  and WsaLaunchParamsModifier, ported to Android 15 APIs. WsaLaunchParamsModifier places every
  freeform task (Windows window) before AOSP's modifier; an activity started by a launcher
  trampoline of its own app gets the trampoline's bounds, and windows of the same app are no
  "conflict" to be stepped around.
* **WsaSystemUI**: SystemUI-core plus Microsoft's shell classes. Classes that extend
  SystemUI / WM Shell internals were ported to source against Android 15; the rest is
  kept as compiled bytecode. A WM Shell transition handler ends window-level transitions
  (a task that opens, closes, comes to the front or goes to the back) at once: Windows animates
  its windows itself, and Android 15's own task animation inside the window arrived frame by
  frame over the remote display and left a grey, half-transparent ghost when a window closed.
  A click on an Android notification in Windows' notification center comes back to Microsoft's
  notification handler, which sent the notification's `PendingIntent` without options; since
  Android 14 a sender that targets Android 14 or later lends the `PendingIntent` its right to
  start an activity from the background only when it opts in, so the app did not open (#126). A
  small subclass sends activities with `MODE_BACKGROUND_ACTIVITY_START_ALLOWED`, as AOSP's
  SystemUI does for a click in its shade. Microsoft's keyguard controller only kept flags (WSA
  had no screen lock); WSA-Rust's locks and unlocks Android with Windows and shows a small unlock
  window (see the screen lock note in *Device configuration notes*). Microsoft's protobuf-lite
  runtime is relocated with jarjar
  (Android 15 SystemUI links a newer, incompatible runtime). The SystemUI ProGuard rules
  are included (classes created from config strings, such as `VendorServices`).
* **Ahead-of-time compilation**: WSA 2407 shipped oat files for all Microsoft apps; the
  shell (WsaSystemUI) and SystemApp, UserApp and HomeApp are compiled with the `speed`
  filter again (they had been running from the APK).
* **Microsoft apps** (SystemApp, UserApp, HomeApp) as re-signed prebuilts with a few
  smali patches applied at build time (`patch_apk.sh`: append, replace or edit methods):
  * `onOpNoted` bridge for the Android 14 `OnOpNotedListener` signature;
  * `KeyboardSetup.setKeyboardLayout()` no longer waits for a layout list that Android 14+
    no longer returns (it blocked all channels to Windows);
  * the developer options component is `Settings$DevelopmentSettingsActivity` on
    Android 15;
  * `killAllBackgroundProcesses()` needs a permission UserApp's Android 13 manifest does
    not request; a denial is handled like the RemoteException it already handled;
  * jump list changes wait until Windows has the app list, then go out once per package and
    one at a time (`JumpListQueue`, a class added by `patch_apk.sh`). A burst of them on the
    first start took every WsaClient worker; see *How it was made*.
* **WSA's screen reader**: the TalkBack build of WSA 2407 (`com.google.android.accessibility.talkback`,
  from Google's open source) in `/product` again, signed with the build's key. Windows Logo Key +
  Ctrl + T makes SystemApp turn its service on or off, and it speaks through UserApp's
  text-to-speech engine, which hands the text to the voices of Windows. Releases before
  15.0.20261130.2 left it out, so the shortcut had nothing to turn on.
* **system_ext extras**: init scripts, permission allowlists (plus
  `KILL_ALL_BACKGROUND_PROCESSES` for SystemUI; the vendor enforces privapp allowlists),
  Windows folder sharing helpers, and `logcat_forwarder` with Microsoft's protobuf-lite
  3.9.1 library set. WSA 2407 ran it from /product with product VNDK, which Android 15 no
  longer has.
* **SELinux**: Microsoft declared the vendor service domains (`rcmsvc`, `gskserver`,
  `sysprep_service`, ...) in its system_ext policy, together with a 33.0 mapping. Both
  are reproduced; without them the vendor's connection and graphics services cannot
  start and the VM powers itself off.

## Building

### The Windows app (`WSA-Rust.exe`)

Needs Windows 11, PowerShell 7, Rust (`rust-toolchain.toml` pins the version) and the Visual Studio
C++ build tools with the Windows SDK. Setup, step by step and in Spanish:
[docs/instalar-rust.md](docs/instalar-rust.md).

```
cargo test --workspace                      # the tests
cargo run -p wsa-platform -- status         # try the command line without installing

# a test build that runs whole, signed with the test certificate, and its installer
pwsh .\scripts\build.ps1 -TestPublisher
pwsh .\scripts\sign-test.ps1 -File bin\WSA-Rust.exe
pwsh .\scripts\build_msi.ps1 -AllowUnsigned -SignScript .\scripts\sign-test.ps1
```

The result is `bin\WSA-Rust.msi` and `bin\WSA-Rust.zip`. A `-TestPublisher` build is for your own PC:
never give it to anyone else. More, in Spanish: [building](docs/compilacion.md),
[installing and running](docs/instalar-y-ejecutar.md), [signing](docs/firma-codigo.md).

### The Android images

Two products: `wsa_x86_64_gapps` (Google Play out of the box, the main release) and
`wsa_x86_64` (no Google apps).

Requirements: Linux (WSL2 works), about 150 GB for the AOSP checkout and 100 GB or more
for the output, 16 GB RAM for WSL plus swap (Soong analysis peaks around 16 GB).

```
repo init -u https://android.googlesource.com/platform/manifest -b android-15.0.0_r36 --depth=1
repo sync -c -j8
scripts/android/build.sh /path/to/aosp [vendor_wsa_dir] [userdebug|user]
```

Google Play variant:

```
scripts/android/fetch_gms.sh /path/to/aosp
WSA_PRODUCT=wsa_x86_64_gapps scripts/android/build.sh /path/to/aosp [vendor_wsa_dir] userdebug
```

For Windows on ARM (`wsa_arm64_gapps`), `fetch_gms.sh /path/to/aosp ~/gapps arm64` prepares
`vendor/google_apps_arm64`; MindTheGapps' arm64 tree has to be checked out (sparse checkout
with `/arm64/`, then `git lfs pull` for its APKs).

`fetch_gms.sh` uses MindTheGapps (branch `vic`) for the makefiles and common packages.
Its x86_64 Play services (22.21) predate Android 15, so Play services, the Play Store and
the Google Services Framework are replaced with the matching x86_64 builds from Google's
official Android 15 emulator image (`google_apis_playstore`), with their permission
allowlists. Uncertified devices can be registered at
<https://www.google.com/android/uncertified>.

`vendor/google_apps` holds the Google apps a stock Android 15 phone ships and that make
sense on a PC: Chrome (Trichrome), Gmail, YouTube and the Google app. Each one comes from
the newest Google Play emulator image whose build still runs on Android 15 (`minSdkVersion`
35 or lower; currently the Android 17 image `x86_64-37.0_r08`), otherwise from the Android 15
image, and Google Play updates them.

* Google ships Chrome and Trichrome as stub APKs plus compressed APKs that the package
  manager unpacks to `/data` on first boot; on a PC disk the plain APK is smaller in total
  (one copy instead of two) and needs no unpacking, so `fetch_gms.sh` unpacks them.
* A privileged app from a newer image can hold privileged permissions that the Android 15
  allowlist does not name (the Android 17 Google app asks for `CAPTURE_AUDIO_OUTPUT`), and
  Android 15 then stops the system server at every boot. `fetch_gms.sh` therefore takes the
  `privapp-permissions` entries of each privileged app from the image the app comes from
  (`product/etc/permissions/privapp-permissions-google-apps.xml`).
* WebView: Google's, as on a phone, so that Google Play keeps it current - AOSP's WebView is
  a fixed Chromium (128 in Android 15) that nothing ever updates, while every app that shows a
  web page (the Google sign-in, banking and news apps) renders it with WebView. WSA also runs
  32-bit apps (x86, and 32-bit ARM through Houdini), which load WebView into their own process,
  so it needs x86 libraries next to x86_64. From API 37 on, the emulator images carry a
  stand-alone 64-bit-only WebView; the newest image whose WebView is still built on the
  Trichrome library with both ABIs is `x86_64-36.1_r04` (Chromium 134). `fetch_gms.sh` takes
  Chrome, WebView and their Trichrome library together from that one image (`BROWSER_ZIP`):
  both load the Trichrome library of exactly their own version, so one set means one library on
  disk. It checks the versions and the ABIs before it takes anything. `WebViewGoogle` declares
  `overrides: ["webview"]`, so AOSP's WebView is not in the Google Play variant at all, and
  `WsaGoogleWebViewOverlay` names Google's as the only provider (Android 15's
  `WebViewUpdateServiceImpl2` uses the first provider available by default and does not fall
  back to another). Google Play then updates Chrome, WebView and their library together.
* The Google app is part of MindTheGapps, which adds it only together with its setup wizard
  (left out: WSA starts provisioned), so `wsa_gapps_common.mk` names it directly.
* ARM64 (`vendor/google_apps_arm64`): the same apps from the same images in their `arm64-v8a`
  builds (`arm64-v8a-37.0_r08`, browser set `arm64-v8a-36.1_r04`). WSA on ARM runs 64-bit apps
  only (Snapdragon X has no 32-bit ARM), so `fetch_gms.sh` checks for `arm64-v8a` libraries
  instead of x86 ones. MindTheGapps' arm64 Play services (24.28) are newer than those of the
  Android 15 image (24.23) and run on Android 15, so they stay. Every image is checked against
  the SHA-1 that Google's repository catalog lists before it is unpacked.

### This month's Google apps in the image

The emulator images are a starting point that Google refreshes a few times a year; Google Play
is where the current versions are. Every WSA-Rust installation is the same device for Google
Play (x86_64 with x86, the same density and Android version), so what Play delivers to one
installation is exactly what every user would download in their first minutes. A release
therefore carries those updates, integrated the way uupdump builds Windows images from
Microsoft's own servers:

1. On a clean installation, signed in to Google Play, list every language on the device
   (`android/tools/locales/SetLocales.java`; the first language stays the UI's). Google Play
   delivers an app's language splits only for listed languages, and it adds the missing ones
   to every installed app on its own.
2. Let Google Play update everything (Play services and WebView through their Play pages).
3. `scripts/android/collect-play-apps.ps1` takes every system app that has an update, bit for
   bit: base APK, splits (languages, ABIs, feature modules) and extracted native libraries,
   with versions, the place in the image, the SHA-256 of every file and the privileged
   permissions the new versions hold that the image's allowlist does not name. It refuses a
   device that lists fewer than 70 languages.
4. `scripts/android/integrate-play-apps.sh` checks the files again, checks every APK's signing
   certificate against the image's version (Google's), checks that Chrome and WebView find the
   Trichrome library they load, and generates `vendor/google_apps/play`: per app an
   `android_app_import` of the unchanged base APK (presigned, preprocessed, no dexpreopt) that
   `overrides` the image's version - Make honours `overrides` only for app modules - and a
   `prebuilt_root` that puts the splits and libraries into the same folder (`<App>Play`), plus
   the allowlist entries. A library no app loads any more is left out (Chrome and WebView from
   Google Play are stand-alone builds, so Trichrome goes). The build's staging folders keep
   whatever an earlier build installed, so the script also removes the old versions' folders
   there and anything else in the new ones; otherwise the image would carry both.

Google Play keeps updating the integrated apps afterwards, since they carry Google's own
signature. A new installation starts with no updates waiting and no "switching to your
language" screen, in any language.

Links opened in Android apps open in Chrome, in Android: browsing and downloads (an APK, an
F-Droid client) stay in Android, and sign-ins that leave an app for a web page come back to it.
`config_defaultBrowser` in the Google Play variant's overlay (`rro/GoogleServices`) names Chrome
for a new installation. WSA's own way stays a choice: WSA's UserApp handles http(s) and custom
tabs and forwards them to the Windows default browser - pick it in Android's **Settings › Apps ›
Default apps › Browser app**, where the choice is kept. Upgraded installations keep the browser
they had (in WSA 2407 UserApp was the only browser, so that is the Windows one until changed).

### ARM translation

The Google Play variant also gets `vendor/ndk_translation` from `fetch_gms.sh`: Google's
ARM64 translator (berberis) as shipped in the official **Android 16** emulator image
(`x86_64-36_r07`). The Android 15 images carry `ndk_translation` 0.2.3, which hands
translated code the runtime's own `JNIEnv`; apps that replace JNI functions in it
(Edge replaces `FindClass`) then crash the Java runtime. The Android 16 build gives
translated code its own copy, and every host library it needs is present in Android 15. The API
of each library the translator proxies to the host matches ours except for functions new in
Android 16 (API 36), which apps call only after checking the Android version.

* 64-bit ARM: `ro.dalvik.vm.native.bridge=libndk_translation.so` (product property,
  overriding the vendor's Houdini setting), guest libraries in `/system/lib64/arm64`,
  `binfmt_misc` entries for ARM64 executables registered at `boot`
  (`android/device/wsa/wsa_x86_64/ndk_translation/ndk_translation.rc`). Platform policy lets only
  `vendor_init` write `binfmt_misc`; `init` gets that right in `sepolicy/` (the
  platform's neverallow leaves `init` out).
* 32-bit ARM: Google ships no 32-bit translator for x86, so `/system/lib/libndk_translation.so`
  points to the vendor's 32-bit Houdini and the ARM entries of `binfmt_misc` stay Houdini's.
* ICU: the guest libraries of both translators carry the ICU of their own Android, 76 in the
  Android 16 translator and 72 in WSA's Houdini, while the ICU data of this Android is 75
  (`icudt75l.dat`). ICU had no data in ARM apps, and apps that load ICU themselves look for the
  `_75` functions and fail: WCDB's full-text search, and with it TikTok's direct messages (#164).
  The ICU libraries (`libicuuc`, `libicui18n`, `libicu`, `libandroidicu`) of our own arm64 and
  32-bit ARM builds of this tree replace them: `vendor/ndk_translation_icu` in
  `/system/lib64/arm64`, and `vendor/houdini_icu`, which `houdini/houdini_icu.rc` bind-mounts over
  Houdini's in `/vendor/lib/arm` before zygote starts (`sepolicy/` lets `init` mount over those
  `same_process_hal_file` files). Both are private build inputs, made with
  `lunch aosp_arm64-bp1a-userdebug` and `m libicuuc libicui18n libicu libandroidicu`; the 32-bit
  ones need the `external/icu` patch, and every symbol they import is checked against Houdini's
  own guest libraries. The other guest libraries use ICU through `libicu` and `libandroidicu`,
  whose functions carry no version.
* `libberberis_exec_region.so` is built from AOSP; the guest files are copied as they are
  (`BUILD_BROKEN_ELF_PREBUILT_PRODUCT_COPY_FILES`).
* `scripts/android/build.sh` patches the translator itself with `scripts/android/patch-ndk-translation.py` (#67).
  A translated process's `AT_BASE` points at the ARM64 linker, which calls itself
  `/system/bin/linker64` as on a phone, but that file is the x86_64 linker. Hooking libraries take
  the ELF header from memory and the section headers and `.symtab` from that file, so ByteHook's
  init failed (`INITERR_SYM`) and games built on it, like Blue Archive, quit at start. Translated
  code that opens the host linker now gets `/system/bin/arm64/linker64`, the same way the
  translator already gives it its own `/proc/cpuinfo`. The script knows the translator build it
  was written for: it leaves a patched file as it is and stops the build on any other.
* The same script carries two fixes by zoutao212 (#29, pull request #61). Zero-argument JNI calls
  (`CallBooleanMethodV` on a `()Z` method) passed an uninitialised `va_list` that the translator
  checked before it knew there was nothing to read, and aborted; it now reads the `va_list` only
  for methods with arguments. When the optimizing translator's `CheckMachineIR` rejects a region,
  the region falls back to the lite translator or the interpreter instead of aborting the app.
* A third patch makes the translator answer `AttachCurrentThread`, `AttachCurrentThreadAsDaemon`
  and `GetEnv` with `JNI_ERR` when the `JNIEnv**` is null, as ART does. The translator stored the
  guest's `JNIEnv` through that pointer after the host call, and Alipay, which makes such a call
  from a native thread right after its privacy dialog, crashed at address 0.
* A fourth patch gives an ARM64 signal handler the context a phone gives it (#88). The translator
  built the guest's `ucontext_t` with the general registers only, so `__reserved` held no
  `fpsimd_context` record. Mono's thread suspend handler checks for that record and aborted the
  app (Last War: Survival Game). The context now has the full size, the floating point and SIMD
  registers, and the end record, and the handler's changes to them are read back.
* A fifth patch makes the guest's `/proc/self/maps` show one linker, the ARM64 one, under the
  name it has on a phone (#94). After the first patch the file `/system/bin/linker64` was the
  ARM64 linker, but `maps` still listed the x86_64 one under that `/apex` name. The MSA OAID SDK
  (miHoYo's HoYoLAB) took the linker's base from that line, read offsets from the ARM64 file and
  crashed. The host linker now appears as `[anon:host linker]`.
* A sixth patch lets a guest call end with a different stack pointer (#99). The translator
  compares the guest's `sp` after every call it makes into guest code, handles a `longjmp` out to
  an outer call, and aborted on anything else ("Guest call didn't restore sp"). Soul Knight
  Prequel starts a thread whose function returns with `sp` 16 bytes lower and every register
  cleared while it loads. On an ARM64 CPU that thread simply ends; under the
  translator the game closed. The call now goes on with the `sp` it was made with.
* A seventh patch gives translated code an ARM64 `/proc/self/auxv` (D#117). `getauxval` already
  returned the ARM64 values, but the file was the kernel's, with the x86 `AT_HWCAP`, and read as
  ARM64 bits it claims `HWCAP_CPUID`. Libraries written in Go read that file, then read the
  `MIDR_EL1` register, which the translator does not emulate, and the app closed at start
  (Netfly). The file is now `/system/etc/auxv.arm64`, with the values `getauxval` gives.
* An eighth patch lets ARM64 code call libnativebridge's state queries (#147). Shumei's
  anti-fraud SDK in WePlay finds `libnativebridge.so` in `/proc/self/maps`, looks up
  `NativeBridgeError` in the file and calls it. On a phone that library is ARM64; here it is the
  host's x86_64 library, the translator raised `SIGSEGV` and WePlay closed two seconds after it
  started. When translated code jumps exactly to `NativeBridgeError`, `NativeBridgeAvailable`,
  `NativeBridgeInitialized` or `NativeBridgeGetVersion`, the function now runs on the host and
  the result goes back as from a normal call. These four take no arguments and only report the
  bridge's state, so the app gets the true answer. Every other jump into host code fails as
  before.
* Apps that bundle their own arm64 Chromium WebView (Alipay and other Ant apps) load the
  platform's `libwebviewchromium_plat_support.so`. Google's proxy for it stubs every function,
  because only webview.apk is expected to load it, so `JNI_OnLoad` aborted the app. Our proxy
  (`ndk_translation/proxy_plat_support.cpp`, pull request #62 by zoutao212) forwards `JNI_OnLoad`
  and the draw functor registration to the x86_64 library and gives guest code a function table
  it can call. The translator's guest `app_process64` (`scripts/android/app_process64_shim.c`, built by
  `scripts/android/build.sh` with AOSP's clang) also exports `FindNamespaceByClassLoader`, which those
  WebViews look up to load the library.

Output: `system.vhdx`, `system_ext.vhdx`, `product.vhdx` in `out/target/product/wsa_x86_64/`,
as dynamic VHDX: the file holds only the written blocks, so it is the size of the image.
`qemu-img`'s fixed VHDX came out twice the size of its contents (with the default
`block_state_zero=on` every payload block of a new fixed disk starts in the zero state and
each write appends another one), and Windows refuses to attach a fixed disk written with
`block_state_zero=off`. Hyper-V reads both subformats alike; WSA's own user data disk is
dynamic too.

## Testing a build

```
scripts/android/deploy-test.ps1 -ImagesDir <dir with the three .vhdx> [-FreshData]
```

The script stops WSA, moves the current disks into `C:\backup\wsa-deploy\<time>`
(nothing is deleted), copies the new images in, optionally starts with empty userdata,
waits for `sys.boot_completed` over adb (`127.0.0.1:58526`, developer mode on) and prints
a health summary of every WSA integration point.

Debugging notes:

* `logcat_forwarder` writes the complete log, from first-stage init on, to
  `%LOCALAPPDATA%\Packages\MicrosoftCorporationII.WindowsSubsystemForAndroid_8wekyb3d8bbwe\LocalState\diagnostics\logcat`.
* If the VM dies before that, the Hyper-V-Worker event log says how (18508: the guest
  shut down) and init leaves the reason in `/metadata/bootstat/persist.sys.boot.reason`
  (readable from the metadata VHDX with `qemu-img convert` and `debugfs`).
* `shutdown, host requested` means WsaService stopped an idle subsystem (no app window), or
  WsaClient's heartbeat timed out about two minutes after the start because a channel to
  Windows never connected (usually Intents).
* `kill -3 <pid>` thread dumps land in logcat.
* WsaClient logs through the TraceLogging provider `Microsoft.Latte.Client`
  (`{30cb12f5-b71b-5a66-0484-11b8118099da}`). `RedirectorStateChange` (one per channel),
  `RequestAndPopulateApps`, `IntentRedirectorConnected` and `HeartbeatTimeout` show where a
  start stops:
  ```
  logman create trace latte -p {30cb12f5-b71b-5a66-0484-11b8118099da} 0xffffffffffffffff 0xff -o latte.etl -ets
  logman update latte -fd -ets      # flush; then: tracerpt latte.etl -of XML
  ```
* adb on a first boot, before anyone could accept the authorization dialog: `/data` is not
  encrypted, so a key can be put into the package's template `userdata.vhdx` (no casefold
  flag, so WSL can mount it) as `misc/adb/adb_keys` (owner 1000:2000, mode 0640, SELinux
  `u:object_r:adb_keys_file:s0`). Copy it to `LocalCache\userdata.2.vhdx` next to a fresh
  `metadata.2.vhdx`, and remove `HasSuccessfullyBootedBefore`, `WsaVersionForPopulatedApps`
  and `AppUsageSyncTime` from the package's local settings so that WsaClient treats the start
  as a first one. Developer mode still has to be on.
* The first start asks Windows for camera and microphone access, and Windows shows two
  prompts. When they cannot be shown (screen locked, nobody at the PC; event 1015 in
  `Microsoft-Windows-Privacy-Auditing/Operational`), audio input waits for the answer,
  Android's AudioService blocks with it, the watchdog restarts the system server and the start
  ends in a heartbeat timeout. Windows then records Deny. Unattended tests of first starts
  therefore fail; Allow and Deny both let the start go on.

## How it was made

* **Starting point.** An earlier attempt ran an Android 14 GSI on top of WSA's Android 13
  system_ext and product, with SELinux forced permissive in a rebuilt kernel and patched
  vendor files. Apps did not get windows. That approach was dropped in favour of building
  Android 15 from source with WSA's own partition layout and the stock kernel.
* **Analysis.** A DEX scanner compared all Microsoft code against the Android 13 and
  Android 15 frameworks (missing classes, methods, fields, unimplemented abstract
  methods, dead overrides, moved resource ids). Native changes in Microsoft's Android 13
  binaries (fs_mgr, SurfaceFlinger, vold, StorageManager) were found by disassembly and
  reimplemented as the patches above.
* **First boots.** The VM powered off after 1.7 s: no fstab in the system image. Then
  after 9 s: the vendor's `rcmsvc` and `gskserver` have `reboot_on_failure`, and their
  SELinux domains only existed in Microsoft's system_ext policy.
* **First boot_completed** with SELinux enforcing. SystemUI then crashed on protobuf
  (runtime clash), on R8-stripped `VendorServices`, and on a new Android 14 permission.
* **Windows integration.** SystemApp hung in its keyboard setup, so the Apps, Intents and
  Lifetime channels never opened and Windows shut the idle VM down after two minutes.
  Then came the Settings component rename, the Ethernet capability restriction, the
  keyguard sleep token (windows were created but never got frames), package
  verification, the native bridge linker namespace and the tombstone share.
* **The first boot of a new installation.** Android 15 has no `/cache` directory without a
  cache partition, only a symlink to `/data/cache`. WSA 2407's first-stage fstab mounted tmpfs on
  `/cache`; on the very first boot `/data/cache` does not exist yet, so `mount_all` failed, the
  `nonencrypted` trigger never came, `installd` (class main) never started and the system server
  stopped at its first query for app data. Every later boot worked, so only a clean installation
  showed it; the entry is gone from `fstab.{1,2}.windows`.
* **The first start that waited two minutes.** After a clean installation the WSA splash spun
  for two minutes and closed; the second start worked. Android had booted, every channel to
  Windows was up except Intents (the one that launches apps), and no log showed an error. It
  was a deadlock across the two sides, in Microsoft's code on both:
  1. On the very first boot Android switches from en-US to the Windows language.
     ShortcutService reports every app again and SystemApp sends a `JumpListChanged` message
     for each: 18 on the test PC, 3 on later boots.
  2. WsaClient handles every incoming Apps message on a worker of its Concurrency Runtime pool,
     one worker per hardware thread (8 on the test PC, a Core Ultra 7 258V). A
     `JumpListChanged` handler waits for the lock that WsaClient holds while it asks Android for
     the app list (`GetList`).
  3. The reply to `GetList` needs a free worker too. All eight waited for the lock, and the
     lock holder waited for the reply. Windows never got the app list, the Intents channel never
     connected, and WsaClient's heartbeat timeout shut Android down.

  The fix is on the Android side, in SystemApp (`JumpListQueue`, smali): jump list changes
  wait until the reply to the first `GetList` has been written (that reply carries every jump
  list already), a package waits only once however often it changes, and the next message goes
  out only after Windows has answered the previous one. Events only, no timers. Intents now
  connects 24 s after the first start of a clean installation.

  Finding it took longer than fixing it:
  * The original Microsoft `WsaClient.exe` hung the same way, so no binary patch was the cause.
  * Android was idle: `debuggerd -j` stacks of the system server and SystemApp showed nothing
    blocked.
  * A non-invasive `cdb -pv` stack dump of WsaClient showed all eight pool workers inside the
    `JumpListChanged` handler, waiting on one lock.
  * WsaClient's ETW events (see *Testing a build*) showed `RequestAndPopulateApps` never
    finishing and no `IntentRedirectorConnected`.
  * Logs of first boots came from an adb key placed into the userdata template before the start
    (see *Testing a build*).
  * Only the first boot sends that many messages. That is why the second start always worked,
    and why it looked like a slow first boot rather than a hang.
* **Google Play.** MindTheGapps' x86_64 Play services turned out to be from 2022; the
  matching set from Google's Android 15 emulator image works.
* **Ahead-of-time compilation and defaults.** Microsoft's apps and the shell run with the
  `speed` compiler filter, as in WSA 2407. First-boot defaults (package verification on,
  scan-always off, backup on through `IBackupManager`) are applied once and versioned.
* **Microsoft Edge, four layers deep.** Edge 157 (ARM64 only) was the test case for
  current apps:
  1. Houdini crashed while loading its libraries, so 64-bit ARM moved to Google's
     `ndk_translation`.
  2. `ndk_translation` 0.2.3 gave guest code the runtime's own `JNIEnv`; Edge's
     `FindClass` hook (a copied function table stored into the `JNIEnv`) sent the Java
     runtime into ARM code. Fixed by the Android 16 build of the translator.
  3. Edge's renderers start from its app zygote. The app zygote kept an intermediate JNI
     id type and its children switched tables after fork, so the renderer's first JNI
     call went to unwrapped host code (`berberis_HandleNoExec`). Fixed in ART.
  4. The renderer installed its ARM64 seccomp filter on the x86_64 kernel and died with
     `SIGSYS` at the next system call. Fixed in the zygote.

  Each of these would also break other apps: Chromium-based browsers, apps embedding
  ARM64 Chromium or WebView builds, and apps that hook JNI.
* **A personal bridge between Windows and Android — vector Minesweeper.** Alongside the system
  stack, I ported and integrated my own vector
  [Minesweeper](https://github.com/wesmar/minesweeper) ([kvc.pl/repositories/minesweeper](https://kvc.pl/repositories/minesweeper))
  from Windows to Android as a quiet engineering signature linking both platforms. It is also a
  nod to my first trade: from 1993 to 1998 I trained as an officer cadet at the Military
  University of Technology in Warsaw in combat engineering, specialty 14 — sapper — and from
  1998 to 2000 served as a Polish Navy officer in the **8th Kołobrzeg Naval Combat Engineer
  Battalion** (*8 KBSAP*, 8th Coastal Defence Flotilla) in Dziwnów. Nearly three decades later,
  the job has not really changed: still defusing bombs, only now they are digital.

## Roadmap

* Release build: the `user` variant. Official images are already signed with the project's own
  release keys (`vendor/wsa-keys`, not in this repository; builds without them keep the AOSP test
  keys); APEX keys are still the AOSP ones.
* Root for apps on `user` builds: AOSP has a root domain only on debug builds, so `0` needs a
  domain of its own there.
* Kernel 6.18 LTS tracking: migration off Microsoft's 2022 `5.15.104` WSA kernel to
  `linux-msft-wsl-6.18.y` (`6.18.64.1` LTS, with `ashmem`, `xt_quota2`, `uid_sys_stats` and
  ACK's `xt_IDLETIMER` (netd's network activity timers with their uevents; upstream refuses
  netd's rules) ported from ACK `android15-6.6`, and ACK's cgroup v1 rule that lets
  system_server move apps between the top-app, foreground and background groups) is complete;
  future releases track upstream 6.18 LTS updates.
* Android 18: parallel porting begins as soon as Android 18 lands in AOSP (potentially as early
  as February 2027), aiming for a working release by late summer 2027 with GPU/NPU acceleration,
  built-in laptop sensors, cameras, WWAN and native ARM64 builds.
* Bluetooth, which WSA never had, with the PC's own adapter (no USB passthrough or extra
  hardware): LE scanning, GATT and pairing work through the bridge in `WSA-Rust.exe`, which
  implements the controller on top of the Windows Bluetooth APIs; classic discovery and pairing
  work as well, RFCOMM channels are being tested with more devices. The Android Bluetooth stack
  runs in user space and needs no `CONFIG_BT`.
* OpenGL ES 3.1 on by default, once it has been tested on more GPUs (AMD above all); Chrome's
  Vulkan path through Dozen in step with ANGLE's compositing, so that Vulkan for apps can stay on.
* MMS notices that arrive while Android is off (see *Telephony, the limits and edge cases*).
* Optional stable IP address for the Android side.

## Questions and bug reports

* **Something doesn't work in WSA-Rust:** [open an issue here](https://github.com/rtaparay/wsa/issues/new/choose),
  not in WSA-Next: its author does not maintain this version.
  The form shows where to find the version and the logs and asks whether it is the Windows app or
  the Android image; fill in what you can, and if nothing fits, pick "Something else, or not sure".
* **WSA-Next, the original:** its [issues](https://github.com/wesmar/wsa-next/issues) and
  [discussions](https://github.com/wesmar/wsa-next/discussions). Numbers like #157 in this document
  are from there.

## Thanks

Code from these people is in WSA-Rust:

* **sdy623**: USB devices in Android, the USB/IP import over a Hyper-V socket in Android and the
  device picker and USB exporter in `WSA-Rust.exe` (#157, #158).
* **zoutao**: fixes for Google's ARM64 translator, zero-argument JNI calls, CheckMachineIR
  failures and Chromium's WebView support library (#29, #62).
* **maartix1**: kernel stack offset randomization on by default (#84).

And thanks to everyone who reports bugs with logs, tests previews on their own hardware and asks
for the things WSA never had, like NFC (#115).

## Support the original author

WSA-Rust exists because of WSA-Next, which is free and stays free. To help its author:

| Method | Details |
|---|---|
| PayPal | [paypal.me/ext1](https://paypal.me/ext1) |
| Revolut | [revolut.me/marekb92](https://revolut.me/marekb92) |
| BLIK (Poland) | to phone number `607 440 283` |
| Bank transfer, PLN (mBank) | `PL56 1140 2004 0000 3102 2774 6285`, BIC `BREXPLPWMBK` |
| Bank transfer, PLN (Revolut) | `PL14 2910 0006 0000 0000 0283 2042`, BIC `REVOPL22` |
| Bank transfer, EUR or USD (Revolut) | `LT39 3250 0407 9321 0075`, BIC `REVOLT21` |
| Bitcoin | `bc1qgl598mngyvjpy7wzl0umvnkknnfqdwfuz0k5ds` |

The recipient is Marek Wesołowski. The Bitcoin QR code and the build workstation that would speed
up the Android 18 port are at <https://kvc.pl/wsa-next#support>; the **Donate** button in
`WSA-Next.exe` opens the same page.

## License

WSA-Rust's own code - the installer and background host (`apps/`, `crates/`), the device configuration,
HALs, daemons and scripts (`android/`) - is released under the [MIT License](LICENSE.md).
Files whose header names another license keep it: the AOSP patches (`android/patches/`) change
AOSP code and stay under the Apache License 2.0 of the code they change, as do the files that
carry AOSP's Apache 2.0 header. The application icon uses the Android robot, reproduced or modified
from work created and shared by Google and used according to the terms of the Creative Commons
3.0 Attribution License.

WSA-Rust is not affiliated with Microsoft or Google. Windows Subsystem for Android (its Windows
package and vendor image) is Microsoft's, the Linux 6.18 kernel is GPL-2.0 (built from
Microsoft's `WSL2-Linux-Kernel` with AOSP ACK ports; the base commit, the patches and the
configurations are in [`android/tools/kernel`](android/tools/kernel)), and Google Mobile Services and Google's
apps are Google's: the MIT License does not cover them, this repository does not contain them,
and the WSA package keeps Microsoft's identity only so that Windows integration works.
