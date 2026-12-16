# Changelog

WSA-Rust is the Rust version of WSA-Next. The entries of the Windows app below are those of WSA-Next, the C++ original ([wesmar/wsa-next](https://github.com/wesmar/wsa-next)), under its own name; WSA-Rust's own state is in `docs/plan-migracion-rust.md`.

WSA-Next has two parts that ship together in one signed manifest, so this file keeps them apart:

- **[WSA-Next](#wsa-next-the-windows-app)**, the Windows app: installer, window, command line, background host and its bridges (Bluetooth, Windows Hello, NFC, USB, keymapper and the rest). Versions like `0.4.2`, on the [`latest`](https://github.com/wesmar/wsa-next/releases/tag/latest) release.
- **[Android 15 image](#android-15-image)**: system, system_ext and product disks, kernel and boot image. Versions like `15.0.20261212.2` (date of the build, then a counter), on the [`components`](https://github.com/wesmar/wsa-next/releases/tag/components) release. The ARM64 preview gets the same changes on [`arm64-preview`](https://github.com/wesmar/wsa-next/releases/tag/arm64-preview), sometimes under its own number.

When reporting a problem, `WSA-Next.exe status` shows both versions. Until 1.0 each part has one current release that is replaced in place, plus one previous Android release kept as `components-<version>` for **Roll back**. History starts with 0.2.9; older changes are in the git log.

## WSA-Next, the Windows app

### Unreleased

- **Root and fingerprint requests are safer** - the helper that shows Windows Hello to a normal user's desktop answered "verified" with exit code 0, which any clean early exit also gives; every answer now has a code of its own. A verification in the same instant as a cancel no longer counts. The root question always says when a command was cut, and look-alike quotes and invisible characters can no longer disguise it (`WindowsHello.cpp`, `HelloBridge.cpp`, `ElevationBridge.cpp`).
- **Keymapper** - fingers and mouse buttons no longer stay pressed after the camera key, Alt+Tab, a button let go beside the game or a stuck connection; pressing Delete while dragging a control no longer reads out of bounds; a full disk no longer replaces a key map with a cut one; Pause is labelled as Pause.
- **Background host and icon** - a setting changed, or a stop asked for, while the host was starting or ending is no longer lost; the icon appears even when Explorer is busy at logon; a logon task you disabled no longer counts as on; the host no longer keeps the folder it was started from in use.
- **USB** - a serial adapter behind a hub shows its own name and ID, slow serial writes are no longer cut after 5 seconds, and the driver restore is offered only when it can work.
- **Bluetooth** - a pairing Windows could not start is answered instead of hanging, and data an app writes just before closing a connection reaches the device.
- **Error messages** - network (WinHTTP) and WMI errors show their text instead of "unknown error", and `bluetooth --list-vms` says when Windows does not answer.
- **Setup** - what Setup runs with system rights is always the program in `%ProgramFiles%\WSA-Next`; its path came from a property the person starting Setup could set. The folder can no longer be moved from the command line, and a silent install no longer replaces a newer version (`build_msi.ps1`).
- **Removing everything** no longer changes the Vulkan and OpenGL ES choices of a Windows Subsystem for Android that another product installed.
- **Window** - stopping the Windows Subsystem for Android while the release is being read no longer freezes the window; two jobs can no longer run at once; Enter presses the focused button, and in a question it no longer answers OK while Cancel has the focus; dialogs open on the screen when the window is minimized or at its edge; the progress shows in the taskbar; settings removed by "Remove everything" are not written again.
- **Apps panel** - the desktop shortcut of an Android app no longer replaces another file of the same name, such as Windows' own `Spotify.lnk`; holding a key no longer repeats Launch or Uninstall.
- **Opening an .apk** - an app's name can no longer fake extra lines in the question, canceling ends with exit code 4, and a failed elevation says so.
- **USB window** - an error stays until the next action instead of disappearing when a device is plugged in.
- **DLLs only from System32** - a DLL placed next to a portable `WSA-Next.exe` (in Downloads, for example) is no longer loaded.
- **Text messages and MMS through the PC's modem** - two messages arriving together no longer risk Android confirming the wrong one, a second unconfirmed class 0 message is no longer lost, MMS servers reachable only over IPv6 work, and an MMS failure shows its real reason even with a long APN name. The background host no longer waits up to two minutes for a message being sent when it stops, and a modem event arriving while a session ends can no longer crash it (`MmsRelay.cpp`, `Modem.cpp`, `ModemBridge.cpp`).
- **Installing an app while another one installs waits its turn** - between two installations the background host closes its pipe and opens the next one, and a waiting installation that looked in that moment was told "busy" at once instead of waiting up to 30 seconds (`Transfer.cpp`).
- **Android's proxy connections end with their session** - a connection that finished connecting just after the proxy session ended was still relayed, and the session waited until it closed by itself (`ProxyBridge.cpp`).
- **`memory` refuses absurd sizes instead of resetting to WSA's default** - `memory 17179869184` wrapped around to 0 bytes (WSA's default) and a huge number to about 16 EiB; a sign or leading spaces were accepted. Now only up to 6 digits are taken, the 4 GB margin is compared in GB so nothing wraps, and `default` works in any case (`Cli.cpp`).
- **Help and `--version` behave the same wherever you type them** - `--help`, `-h`, `/?` and the other help switches work after other words (`install --help`, `--yes help` said "unknown command help"); `--version` after a command is an unknown option instead of silently replacing it (`uninstall --yes --version` only printed the version); `refresh-google-play` with an argument now says why it failed instead of exiting without a word (`Cli.cpp`).
- **Uninstall lists a folder it could not remove once** - the Magisk and KernelSU-Next APK folders were listed twice among the leftovers, as the folder and again as the error (`Uninstall.cpp`).
- **A failed restore no longer deletes your current Android data** - when `restore` could not move a current data disk aside (for example a locked file), its clean-up deleted every file named like the backup's disks in LocalCache, including the disk that could not be moved and every disk after it. Now only the disks already moved go back; partial copies are removed only after a failed copy, when the current disks are safely aside (`Backup.cpp`). Found while porting to Rust.
- **Root requests with a long command and many packages are asked again** - the Android daemon cuts the package list and the command to 1024 bytes each, so a request can be 2060 bytes, but Windows accepted at most 2048 and dropped the connection instead of asking with Windows Hello. The limit now matches what the daemon sends (`ElevationProtocol.h`), so older Android images work too. Found while porting the bridge protocols to Rust.

### 0.4.3 (2026-12-12)

With Android `15.0.20261212.3`.

- **ARM-only React Native apps start** - issue #184, reported by @sousclef. Memrise and other ARM-only React Native apps with `extractNativeLibs=false` crashed at start because Android 15 left `lib/arm64` empty and SoLoader only looked inside the APK under `lib/x86_64`. Android now extracts native libraries at install and update whenever they run through the ARM translator.
- **x64 build warns on ARM64 Windows** - issue #183, reported by @glaglaive-commits. Running the x64 build under Prism emulation on an ARM64 PC used to report virtualization off in BIOS; WSA-Next now detects native ARM64 and points to `WSA-Next-arm64.msi` in the GUI, in `status` and on the welcome page of the x64 MSI installer, in all 20 languages.
- **NFC contact readers get full access** - discussion #115, asked for by @xrh0905. Contact smart card readers picked by name are no longer blocked from PIN commands; picking one is the user's decision, with a warning in the CLI and updated consent text in all 20 languages. Also fixed ATQA `0x84` reporting for 10-byte UIDs.
- **Draw the unlock pattern with the mouse** - Android's unlock window now lets you draw a pattern directly with the mouse while keeping the per-second lockout countdown.

### 0.4.2 (2026-12-12)

With Android `15.0.20261212.2` (no new Android).

- **Ctrl+Shift+K works every time** - issues #177 and #179, reported by @rbmagalhaes2 and @OS4NTzada. When a game opened, WsaClient sometimes brought its window to the front a moment before showing it, and the key mapper decided there was no Android app in front until you switched windows, so the shortcut did nothing. While WsaClient was busy, say with a heavy game starting, the key mapper could drop the game the same way. And holding the shortcut a little longer toggled the editor on every key repeat, so it flashed and ended open or closed by chance. Now it notices the window when it shows up, doesn't wait for WsaClient, and only the first press counts.
- **Launch opens any app** - discussion #150, asked for by @robster2001. Right-click an app in the apps panel › **Use for the Launch button**, or `WSA-Next.exe launch-app <package>`. A launcher such as Lawnchair works too: its home screen opens in a window and the apps started from it open in windows of their own. Leave Microsoft's home app as Android's default home app: a launcher set as the default runs without any window in WSA. WSA has no wallpaper, so the launcher's background is black. In all 20 languages.

### 0.4.1 (2026-12-12)

With Android `15.0.20261212.2`.

- **Screen lock at Android's start** - discussion #172. WSA-Next asks for the PIN, password or pattern in a Windows window when Android starts locked (a pattern goes as the numbers of its dots, 1 to 9 row by row), and Android checks it the same way its own lock screen does. Once it's right, Android's lock screen goes away by itself, no second question. Take your time: WSA waits while the window is open instead of restarting Android after two minutes. In all 20 languages.
- **Unlock window** - after too many wrong tries the countdown now ticks every second, and the input comes back when it ends. A fixed "21 seconds" looked stuck.
- **One unlock window, not a pile** - when Android brings back the apps from before a restart, the unlock window opens once instead of once for every app.

### 0.4.0 (2026-12-12)

With Android `15.0.20261211.3`.

- **Screen lock for Android** - discussion #172, asked for by @robster2001. The image declares a secure lock screen, the Windows Hello bridge tells Android when Windows locks and unlocks, and Android's lock screen follows it. After a start Android always asks for the PIN first, like a phone after a restart. Keep the PIN safe: Android can't be unlocked without it. The help is in all 20 languages.
- **Faster updates** - #171, asked for by @mian196. Each component is unpacked while the next one downloads, the biggest unpack first, so the disk work hides behind the network. With the numbers from #171 (about 1.85 MB/s down) that works out to about 619 s instead of 763 s for a full install.
- **Readable command-line help** - `WSA-Next.exe --help` is grouped by topic, the commands are green, and the descriptions sit in their own column at any console width instead of wrapping from the left edge. **Help › Command line** in the app shows the same, in both themes.
- **Smaller fixes** - unplugging an NFC reader at the wrong moment no longer stops NFC until the next restart, MIFARE Ultralight C tags are recognized, and if saving a USB device's original driver record fails half way, the device can still be switched to WinUSB later.

### 0.3.9 (2026-12-11)

With Android `15.0.20261211.2`.

- **NFC reader for Android** - discussion #115, asked for by @xrh0905. The background host plays the NFC controller (NCI 2.0) on top of the PC's PC/SC reader, and a new NFC HAL in Android talks to it. Android's own NFC service runs on it unchanged. Type 2 tags with NDEF and ISO-DEP cards (Type 4 NDEF too) work; MIFARE Classic, ISO 15693 and FeliCa don't. A modem's SIM and Windows Hello's virtual smart cards are never shared. Turning it on shows what apps can then read, in all 20 languages. `WSA-Next.exe nfc --list-readers` lists the readers, `nfc reader "name"` picks one by hand.
- **USB devices in Android** - PRs #157 and #158 by @sdy623. The device goes across as USB/IP straight over a Hyper-V socket into the Android kernel's VHCI driver. A USB serial adapter keeps its Windows driver, and Android sees a standard CDC-ACM device with the same VID:PID. Android's Settings don't list USB devices, only apps see them: in Serial USB Terminal, for one, open **USB Devices**, pick the **CDC** driver in the device's menu, then **Connect** and allow USB access. A FIDO key goes across with only its FIDO part. A device on Windows' WinUSB driver goes across with its real descriptors. For a vendor-specific device the window can switch Windows to its own WinUSB driver, if Windows offers it, and put the original driver back later; WSA-Next never installs a driver. Keyboards, mice, hubs, storage and network adapters are never shared, and nothing connects again by itself. `WSA-Next.exe usb --list` and `usb --attach <id>` do the same from the command line. Tested with a CH341A serial adapter: Android sees it, and after **Disconnect** its COM port works in Windows again right away.
- **A hardened kernel** - PR #84 by @maartix1, plus three more defaults: kernel stack offset randomization, hardened and randomized slab freelists, and unprivileged BPF off. The kernel also brings the two USB/IP modules, built in one go with it and with KernelSU-Next's module, and checked as one set before they go into the image.
- **The ARM64 preview catches up** - it gets all of the above, and also 0.3.8's Unity 6 fix (MONOPOLY GO and other Unity 6 games draw again) and the KernelSU-Next fix for restarts while Android starts.

### 0.3.8 (2026-12-11)

With Android `15.0.20261211`.

- **Unity 6 games draw again** - Unity 6 games such as MONOPOLY GO showed only a black screen, because they render through `EXT_multisampled_render_to_texture`, which WSA's graphics did not offer. Android provides it now. Checked on MONOPOLY GO, Soul Knight Prequel and Trickcal, which use the new path, and on Pokemon Champions, which draws with Vulkan and is not affected.
- **ARM apps get working ICU** - issue #164, reported by @TaPo4eK228: TikTok's direct messages stayed empty, because its chat database could not load ICU, the Unicode library Android apps use for text search and sorting. The ARM64 translator brings ICU 76 and the 32-bit one brings ICU 72, but Android 15's ICU data is version 75, so ICU in ARM apps had no data. Both translators now get ICU 75 libraries built from the same Android tree as the release.
- **MOBA skills aim on the ground** - issue #166, reported by @rbmagalhaes2: the game's camera looks at the ground at a slant, so a skill aimed up or down the screen drifted off the cursor and flew too far. The key mapper now aims skills and walking through that slant. Around the hero, a skill's green oval is its range: drag its green dot to the side of the circle the game draws while you hold the skill, and its white dot to the circle's top. The white dot sets the slant for every skill of the game. With hints on, holding a skill's key in play shows the oval next to the game's own circle.
- **A safety net for KernelSU-Next on x64 too** - if the module or a KernelSU module stops two starts of Android in a row before they complete, the next start goes on without KernelSU-Next by itself. Turn the mode off and on in WSA-Next to try again. A restart WSA-Next does on purpose, when you change a setting while Android is still starting, no longer counts as such a start: two of them in a row used to hold KernelSU-Next off for nothing. ARM64 has the safety net since `15.0.20261210.4` and gets this fix with its next Android build.

### 0.3.7 (2026-12-10)

With Android `15.0.20261210.3`.

- **KernelSU-Next mode** (x64; ARM64 as a preview from `15.0.20261210.4`) - optional root through KernelSU-Next, with modules, switched on from WSA-Next. Under the hood: KernelSU-Next v3.4.2's kernel module is built in the same run as the release's kernel, with three small patches for WSA (IBT-safe calls, Windows folders and drives are never unmounted for an app, and Android's init is found by its SELinux domain because in WSA it is not process 1). It sits unloaded in the signed images until you turn the mode on.
- **Key combinations in the key mapper** - issue #155, asked for by @rbmagalhaes2: a button, a swipe or a skill can be Ctrl+key or Shift+key (hold the modifier while you press the key in the editor). Ctrl+Q and Q now do different things, and holding Shift to run no longer stops anything else.
- **A MOBA walk joystick with no keys** - issue #155: **+ MOBA** can add a joystick driven only by the right mouse button, so D, F and the other letters stay free for items, recall and spells. Choose it and press four keys if you want WASD as well. New controls no longer land under the hero figure in the editor.
- **A root mode whose app went away gets it back** - after an uninstall that kept Android's data, the background host downloads the Magisk or KernelSU-Next app again instead of logging a missing APK at every start.
- **Installing over ssh or from a service no longer starts a second background host** - such a session is not the user's desktop, so WSA-Next starts the host through its logon task in the user's session, the way Setup does.

### 0.3.6 (2026-12-10)

With Android `15.0.20261210.2`.

- **MOBA controls in the key mapper** - issue #148, asked for by @rbmagalhaes2: **+ MOBA** makes the right mouse button walk your hero to the cursor. Hold it and the hero follows the cursor, click and the hero walks to where you clicked. A hero figure shows up in the editor: drag it onto your hero, and scroll over it if a click walks too short or too far. **+ Skill** goes on a skill button: its key aims from the hero towards the cursor and casts when you let go, the green dot sets how far the skill reaches. Want the right button to attack too? Put a normal button on the right mouse button over the attack button. WASD still works and takes over while you hold it. Made with Honor of Kings, Wild Rift and Mobile Legends in mind.
- **The key mapper no longer eats a CPU core** - on some PCs Windows' compositor clock failed at once (for example with the screen off), and holding a key sent frames back to back. Frames now follow the desktop's refresh then. A finger that goes down also gets a whole frame before it moves, so quick skill presses land where they should.
- **WePlay starts** - issue #147, reported by @dragonnnn8: its anti-fraud library calls a function of Android's x86_64 native bridge from ARM code and crashed about 2 s after start. The translator now answers that call on the x86_64 side.
- **The network no longer drops after a while** - Microsoft's device host (`wsldevicehost.dll`), which runs both Android's network card and its shared folders, ended itself on a shared-folder request it could not read, and Android's network went with it until WSA restarted. It now goes on, as the code it comes from does.
- **Bluetooth scanning no longer times out** - when Android stopped a Bluetooth scan while lots of devices were advertising, the stop could wait behind a report, and Android's Bluetooth restarted after a 10 s timeout. Packets for Android now go out through one writer, nothing waits for Android to read, and old advertising reports are dropped when Android falls behind.
- **Bluetooth comes back on after an update** - every restart of WSA-Next (an update, say) left Bluetooth off in Android until it was turned on by hand. Bluetooth you had on comes back on by itself; Bluetooth you turned off stays off.

### 0.3.5 (2026-12-10)

With Android `15.0.20261210`.

- **Refresh Google Play check tells you what Google answered** - issues #148 and #136, reported by @rbmagalhaes2 and @muhammadazra-ind: Play services check in with Google on their own only every 6.5 days, and a registration reaches the device only at a check-in, so a registered ID could stay refused for days. **Android > Google Play > Refresh Google Play check** now has them check in at once and then reads Google's answer for the device ID. The Google Play row in the window shows until when Google allows the ID: about a day for an ID nobody registered, about 75 days after a registration. When the end is less than a week away the row asks you to register, and when Google does not allow the ID at all WSA-Next says so and offers the registration again. `WSA-Next.exe refresh-google-play` exits with 1 then.
- **Hago starts on PCs with 16 or more threads** - issue #146, reported by @dragonnnn8: Android told apps about every thread of the PC, and Hago's thread pool does not take more than 15. Apps now see at most 8 processors, what a phone has. They still run on all of them, only their own sizing sees 8.
- **Smoother camera in the key mapper** - issues #143 and #145, reported by @rbmagalhaes2 and @Lucifer4466: after a fast turn the camera kept turning for a moment after the mouse stopped. At most one drag's worth of motion now waits for the look finger, the finger is put back at its start in the same frame and goes further before it has to, and the first move after a pause goes to Android at once.

### 0.3.4 (2026-12-09)

With Android `15.0.20261209`.

- **Keep Android running in the background now really does** - discussion #117, reported by @wadeglu853-sys and @Pianism1108, who also sent an ETW trace of the shutdown: WSA still ended Android 10 minutes after the last window closed. WsaClient checks its own mode before it stops an idle VM, and only WSA Settings wrote that mode. WSA-Next now sets it too, together with the startup task, and turning the option off puts back the mode you had before. It takes effect at once, no restart needed, on x64 and ARM64. If you turned it on in 0.3.3, turn it on once more after the update.
- **ARM64 apps with Go libraries start** - discussion #117, thanks @wadeglu853-sys for the log: Go libraries read `/proc/self/auxv`, which under Google's ARM64 translator held the PC's x86 values. Read as ARM64 bits they say the CPU's ID registers may be read, the library tried, and the app closed right after it started (Netfly). Translated apps now get the ARM64 values there that `getauxval` already gave them.
- **Fast camera turns in the key mapper** - issue #137, reported by @rbmagalhaes2: a quick mouse turn in a shooter was lost when the look finger reached the edge of its area, so only slow turns worked. The rest of the motion now waits for the next touch and the camera follows at any speed.
- **Hiding Android apps from Windows hides Android Settings and Android Files too** - issue #138, reported by @mian196: they leave the Start menu with the other apps. WSA-Next's Android menu and the Apps panel still open them.

### 0.3.3 (2026-12-08)

With Android `15.0.20261208.2`.

- **Firefox no longer flashes white after it starts** - issue #123, reported by @farluiz-br: Firefox asks the GPU driver whether the device was reset, using the OpenGL ES 3.2 name of that call. WSA's driver only has the older extension name, and Android's loader then plugged in a stand-in that returned nothing, so Firefox read leftover garbage as a GPU reset and rebuilt its renderer two or three times. The bug is in Android itself (AOSP). The loader now also finds the extension versions of 12 such calls, and the stand-in returns zero for the rest.
- **Register with Google Play after WSA-Next restarts**: WSA-Next got the device ID only when Android started. If WSA-Next was restarted or updated while Android was running, Register waited for Android until the next start. Android now hands the ID over whenever WSA-Next connects.
- **Windows on ARM: Google Play registration and Google's apps** - discussion #24, thanks @teconmoon: the ARM64 images were missing the small app that hands the device ID to Windows, so Register waited forever. It is there now, together with Chrome, Gmail, YouTube, the Google app and Google's WebView, as on x64.
- **Soul Knight Prequel starts again** - issue #99, thanks @muhammadazra-ind for the log: one of the game's threads ends with its stack pointer 16 bytes off. On an ARM phone that thread just ends, but Google's ARM64 translator treated it as a fatal error and closed the game while it loaded. The translator now lets such a call end with the stack pointer it was made with.
- **Android's Files app in the Start menu and the menus** - discussion #103, suggested by @Ismail23-tr: WSA lists Android's own file manager nowhere. It is now **Android Files** in the Start menu and in the apps panel, next to Android Settings, under **Android › Android files…** and in the tray menu, and `WSA-Next.exe files` opens it. It shows Downloads, the shared storage and the PC's drives and folders in `/sdcard/PC`.
- **A click on an Android notification opens the app again** - issue #126, reported by @qaz1qazlol2: clicking an Android notification in Windows' notification center did nothing. Microsoft's notification handler sends the click without the opt-in Android 14 and later require before an app can be brought to the front from the background, so Android blocked it. The click now carries that opt-in, as Android's own notification shade does.
- **App windows close at once**: closing a busy app, Microsoft Edge among them, left a fading window for 5 to 15 seconds. Android waited for the app to pause and then to be destroyed, and when the app did not answer it waited for the full timeouts, holding the next window changes too. The Windows window now goes as soon as you close it, and Android checks the closing again as soon as the pause times out (half a second) instead of after five seconds.
- **Keep Android apps running in the background** - discussion #117, suggested by @wadeglu853-sys: **Android › Keep Android running in the background** (also in the tray menu, or `WSA-Next.exe keep-running on`) keeps apps without a window working until you stop WSA, and WSA starts with Windows. It is WSA's own "Continuous" mode, works at once, and turning it off puts back the mode you had before. It turns off the stop with the last window, and the other way round.
- **Android uses the Windows proxy** - discussion #112, suggested by @Sumire-Heanna: **Android › Android uses the Windows proxy** (also in the tray menu, or `WSA-Next.exe proxy on`, off by default). While Windows uses an HTTP proxy, set by hand, by a setup script or found automatically, Android's apps go through it too, also when the proxy only listens on the PC itself (Clash, v2rayN and the like). WSA-Next follows changes of Windows' proxy settings and of the network, and Android goes direct again when Windows uses no proxy. `WSA-Next.exe proxy` shows the proxy Windows uses now.
- **Keymapper help** - issue #102: the help in the editor now explains swipes and what the mouse wheel changes for each control.
- **Grouped Android menu**: the long Android menu is now grouped into submenus (Google Play, Files and drives, Windows integration, Performance and graphics, Keymapper, Running in the background, Root and Windows Hello, Developer tools) with Android Settings and Android Files at the top.
- **Deleted desktop shortcut stays deleted on updates** - issue #128, reported by @ChuZhenMok: a fresh install still puts WSA-Next on the desktop by default, but upgrading an installation where you removed the desktop shortcut no longer puts it back.

### 0.3.2 (2026-12-08)

With Android `15.0.20261208`.

- **Mouse clicks in apps that ignored them** - issue #113, reported by @loganhub142: WSA turns the Windows mouse into injected touches, and Android gives every injected event the device id of no device. Apps that only take input from a real device ignored every click, WhatsApp Business on its registration screens for one. The mouse now comes from Microsoft's own virtual touch screen in the VM, so these apps take clicks, hover and the wheel like any other. Other injected input, keys and the keymapper are unchanged. I registered a new number in WhatsApp Business with mouse clicks only.
- **Swipe controls and timed taps in the keymapper** - issue #102, requested by @ShihabUddinX: the editor, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>K</kbd>, has a new Swipe control. Drag its arrow to set the direction and distance, and use the scroll wheel to set how long the swipe takes. Tap buttons can now do a short timed press set the same way, instead of holding for as long as the key is down.
- **No media scan of the shared Windows drives**: Android's media scanner walked whole Windows drives shared under `/sdcard/PC` and could stay busy for a long time on big disks. It now skips them. Android's own folders and the shared user folders are scanned as before.

### 0.3.1 (2026-12-07)

With Android `15.0.20261207.4 / 15.0.20261207.3`.

- **Refresh cached Google Play certification verdict** - issue #105, reported by @gregko: after registering the GSF ID with Google, Google Play Services could keep showing "This device isn't Play Protect certified" from its cached verdict. <kbd>Android</kbd> › <kbd>Refresh Google Play check</kbd> - or `WSA-Next.exe refresh-google-play` - clears the cached Google Play Services, Google Services Framework and Play Store app data without touching installed apps or accounts so Google Play re-checks certification right away.
- **Translated ARM64 video players calling `ANativeWindow` hooks directly on x64** - issue #107 and PR #108 by @gua835: `Surface.cpp` in `libgui` now registers the 12 `ANativeWindow` C function pointers with `berberis::MakeTrampolineCallable` in translated ARM64 processes on x64, preventing `SIGSEGV / SEGV_ACCERR` crashes and frozen video playback in apps that call `<system/window.h>` inline helpers directly, such as ByteDance TTPlayer / Douyin.
- **Windows 11 26H1 build 28000 support on ARM64** - reported by @teconmoon in discussion #24: the ARM64 `WsaClient.exe` in `arm64-preview` now carries the ARM64 equivalent of the 26H1 `WSAPatch` alongside the AMSI fix, and `WsaClientPatched` now checks PE headers for both x64 and ARM64 clients.
- **AV1 decoder leak fix also lands on ARM64** - issue #101: ARM64 release `15.0.20261207.3` now includes the `OmxInfoBuilder` patch skipping `OMX.android.latte.av1.decoder` alongside the `#105` and 26H1 fixes.
- **Keep tall popup menus open over the menu bar**: moving the pointer up inside a tall popup menu that overlaps the menu bar no longer closes or switches menus prematurely.

### 0.3.0 (2026-12-07)

With Android `15.0.20261207.2`.

- **Windows drives and folders inside Android** - discussion #90: open Android > Windows drives and folders in Android, or run `WSA-Next.exe windows-folders`, to pick any local Windows drive or folder. Everything you choose appears read-write inside Android under `/sdcard/PC/<name>`, served over Hyper-V vsock by a separate process running with your standard user token - never elevated, so Windows still enforces your normal file permissions. Off by default, and works on Windows 10 as well as Windows 11.
- **Files copied to `Z:` appear in Android apps right away**: when Android's storage is mounted as a drive in Windows, `wsa-smbd` watches `/sdcard` for files added, changed or removed over SMB and asks Android's MediaStore to scan them immediately, so Photos, Gallery, music players and file pickers see new files without a reboot. Both `PC` and `Windows` are hidden from `Z:` so mounting both directions never creates a loop.
- **More reliable `Z:` reconnect after cold boot**: mapping the Android drive now retries briefly when Android's SMB daemon is still coming up.
- **One linker entry in `/proc/self/maps` for translated ARM64 apps** - issue #94: `ndk_translation` now collapses duplicate `/system/bin/linker64` mappings on x64 so apps that inspect `/proc/self/maps` for a single linker region, such as HoYoLAB CN, start cleanly.

### 0.2.9 (2026-12-07)

With Android `15.0.20261207`.

- **Android's storage as a drive in Windows** - discussion #90: mount Android's `/sdcard` as `Z:` in Explorer on Windows 11 24H2 or newer.
- **Send files to Android apps** - discussion #93: Explorer Send to > Android app, or `WSA-Next.exe share --package <package> <file>`.
- **Per-installation Android serial number**: `ro.serialno` is generated per user via DPAPI and kept across updates.
- **`uninstall` waits for WSA-Next Setup** when removing the MSI.

## Android 15 image

### Unreleased

- **The image says WSA-Rust** - the manufacturer Android shows, the version of `su`, the fingerprint prompt, the Play registration notice and the Android drive name the product WSA-Rust instead of WSA-Next. Package names, the drive's account and the other identifiers that installed copies use stay as they were.
- **Only Windows can answer for Windows** - the root, fingerprint, Google Play registration, Bluetooth, MMS and modem services took any vsock connection as the WSA-Next host. A process inside Android able to open one could have approved its own root or fingerprint request. They now refuse every peer but the Windows host, as the other services did.
- **Root commands** - a command started with `0` no longer inherits an ignored SIGPIPE: `0 -c 'yes | head -1'` ends without "Broken pipe".
- **Bluetooth** - when WSA-Next ends or loses the adapter while Android is sending, Android's Bluetooth service stays up and notices; before, it could crash, or go on as if connected.
- **MMS** - the service no longer ends when Android's MMS app closes a transfer half way.
- **KernelSU-Next mode** - when the data disk is full, the protection against two failed starts in a row is no longer lost: KernelSU-Next stays off for that start.

### 15.0.20261212.3 (2026-12-12)

With WSA-Next `0.4.3`. Needs WSA-Next `0.4.1` or newer.

- **`frameworks/base` patch `0017`** - issue #184. `NativeLibraryHelper.copyNativeBinariesForSupportedAbi` now extracts native libraries whenever `ro.dalvik.vm.isa.<isa>` is set for the app's ABI, even if the APK sets `extractNativeLibs=false`. Fixes ARM-only React Native apps such as Memrise whose SoLoader expects libraries in `lib/arm64` on disk, across fresh installs and Play updates.
- **Unlock window pattern pad** - `WsaUnlockActivity` now supports drawing a lock pattern directly with the mouse while keeping the per-second lockout countdown.
- **NFC HAL fixes** - `WsaNfc.cpp` re-opens its vsock listener on `Op::Open` if it dropped, and `NciController.cpp` reports ATQA `0x84` for 10-byte UIDs.

### 15.0.20261212.2 (2026-12-12)

With WSA-Next `0.4.1`. Needs WSA-Next `0.4.1` or newer.

- **Screen lock at Android's start** - discussion #172. After a start Android keeps the user locked until the PIN is entered and starts no app that isn't direct-boot aware, Microsoft's SystemApp included, and without it WSA shows no Android window. So in 0.4.0 WSA hung at "Starting Windows Subsystem for Android…". `wsa-elevated` now listens on vsock `WSLK`: at the end of the boot it tells WSA-Next whether Android is locked and with which kind of credential (no attempt spent), and checks what the user types in WSA-Next's Windows window with `cmd lock_settings verify`, so the usual attempt counting and lockouts apply. A wrong PIN never leaves Android.
- **WsaClient's heartbeat** - WsaClient ends a session after two minutes without a heartbeat from SystemApp, which can't come while the user is locked. `wsa-elevate-exec` tells WSA-Next when SystemApp is initialized after the unlock (`IWsaSystemApp.waitForInitialized`), and until then WSA-Next sets WsaClient's own `KGDBEnabled` switch, which makes it wait (only when it isn't set already).
- **SystemUI** - the user's unlock after a start ends Android's lock screen too (no second question), no unlock window is asked for while the user is still locked, and a burst of restored apps asks for the window once.
- **Unlock window** - the lockout countdown ticks every second and the input comes back when it ends.

### 15.0.20261211.3 (2026-12-11)

With WSA-Next `0.4.0`.

- **Secure lock screen** - `wsa_common.mk` declares `android.software.secure_lock_screen` (WSA 2407 didn't, so Android refused a PIN, password or pattern). Discussion #172.
- **Lock with Windows** - the fingerprint HAL publishes Windows' session state from the Hello bridge's new Session op as `sys.wsa.fingerprint.session` (readable by `system_server` and `platform_app`). SystemUI locks when Windows locks and when Android starts, and unlocks with Windows when Windows Hello is linked; otherwise its unlock window asks for the PIN.
- **frameworks/base 0016** - `KeyguardViewMediator` leaves like an occluded lock screen when there is no view root (WSA's apps are Windows windows). Before, the going-away animation waited 10 s for the window manager and then crashed SystemUI in `ScrimController`.

### 15.0.20261211.2 (2026-12-11)

With WSA-Next `0.3.9`.

- **NFC HAL** - `device/wsa/wsa_x86_64/nfc`: `android.hardware.nfc-service.wsa`, an AIDL `INfc` HAL in `system_ext` (SELinux domain `hal_nfc_wsa`), listens on vsock port `0x57534E46` (`WSNF`) and passes NCI 2.0 packets to the bridge in `WSA-Next.exe`, which plays the controller on top of a PC/SC reader. Android 15's NFC service from the `com.android.nfcservices` APEX runs on it unchanged; `android.hardware.nfc.xml` and `libnfc-nci.conf` come with the HAL. Discussion #115.
- **USB/IP import** - `device/wsa/wsa_x86_64/usb` and `usbip-modules`, from PR #157 by @sdy623: `wsa-usb` (domain `wsa_usb`, no capabilities) listens on vsock port `0x57535542` (`WSUB`), takes one 16-byte request from the host (CID 2 only) and hands the same stream to `vhci_hcd` through its `attach` file; from then on it is plain USB/IP between the kernel and the host. init loads `usbip-core.ko` and `vhci-hcd.ko` from `/system_ext/etc/usbip` in Android's `modprobe` domain at post-fs. The image declares `android.hardware.usb.host`.
- **Kernel 6.18.64.1, build 11** - `RANDOMIZE_KSTACK_OFFSET_DEFAULT` (PR #84 by @maartix1), `SLAB_FREELIST_HARDENED`, `SLAB_FREELIST_RANDOM` and `BPF_UNPRIV_DEFAULT_OFF` on; `USBIP_CORE` and `USBIP_VHCI_HCD` as modules (one controller, 8 ports, no exporter or gadget). The kernel, `kernelsu.ko` and both USB modules come from one build; `tools/build.sh` checks all four against the build's `SHA256SUMS`, and `package-release.sh` refuses a kernel and a `system_ext` from different builds. Hashes in `android/tools/kernel/README.md`.

### 15.0.20261211 (2026-12-11)

With WSA-Next `0.3.8`.

- **`GL_EXT_multisampled_render_to_texture` for Unity** - `frameworks/native` patch `0008`. Unity 6 URP antialiases only through this extension, and WSA's OpenGL ES driver lacks it, so every frame failed and the screen stayed black. libEGL now emulates it on OpenGL ES 3 drivers without it, in contexts first made current on a thread named `Unity*`, the same way ANGLE does on desktop GPUs: a multisample renderbuffer of the texture's size and format stands in for the texture, and a blit resolves it into the texture when the app binds another framebuffer, reads from it, attaches something else there, deletes the framebuffer, calls `glFinish` or switches context. `glInvalidateFramebuffer` and `glDiscardFramebufferEXT` skip the resolve, as on a tiled GPU. Other apps do not see the extension. `debug.wsa.msrtt=1` turns it on in every OpenGL ES 3 context, `0` nowhere.
- **ANGLE on Dozen** - `external/angle` patch `0001` turns on ANGLE's own emulation of the same extension when the Vulkan driver is Dozen, WSA's Vulkan for apps, for apps that run on Android's ANGLE.
- **ICU 75 for both ARM translators** - #164. The ARM64 translator's guest libraries come from Android 16 with ICU 76, Houdini carries Android 13's ICU 72, and Android 15's ICU data is 75, so ICU in ARM apps found no data and libraries that look for `_75` functions, like WCDB in TikTok, failed. Both translators now get ICU 75 libraries built from this tree; `external/icu` patch `0001` keeps the 32-bit ARM build free of `std::__libcpp_verbose_abort`, which Houdini's Android 13 libc++ does not have.
- **KernelSU-Next safety net on x64** - `wsa-kernelsu` holds the module off after two starts in a row that did not complete with it, as on ARM64 since `15.0.20261210.4`. Switching the mode again in WSA-Next lifts the hold. New here: a start Android shuts down on purpose does not count. WSA's stop, which WSA-Next uses for every restart of Android, ends in init through `sys.powerctl` even early in a start (`shutdown,_host_requested.`), and `wsa-kernelsu.rc` removes the count `on shutdown`; a crash of the VM never gets there. Before, two settings switched in a row restarted Android twice during one start and held KernelSU-Next off.

### 15.0.20261210.3 (2026-12-10)

With WSA-Next `0.3.7`.

- **KernelSU-Next mode** - the kernel carries patch `0005`, which exports what KernelSU-Next's module needs, to a module named `kernelsu` only. `kernelsu.ko` (KernelSU-Next v3.4.2 with three small patches: no indirect calls to functions without ENDBR64 under IBT, WSA's virtiofs, 9p and SMB host mounts are never unmounted for an app, and Android's init is found by its SELinux domain because in WSA it is not pid 1) is built in the same run as the kernel and sits unloaded in `system_ext` at `/system_ext/etc/kernelsu/kernelsu.ko`. `wsa-kernelsu` (debug builds) loads it at `post-fs-data`, before zygote, only when WSA-Next on Windows turned the mode on and handed over the official KernelSU-Next app; `ksud` comes from that app. `wsa-elevated` speaks op `KernelSuApk` and `Config` bits 2 and 6. The manifest names the KernelSU-Next release (`"kernelsu": { "tag": "v3.4.2", "version": 33355 }`), which is what makes WSA-Next offer the mode.
- Checked with modules on x64: meta-overlayfs 1.3.1, NeoZygisk 2.4 and Vector 2.2 load, ARM apps through the translator start under Zygisk, and Windows folders stay mounted in apps. None of them ship with WSA-Next.

### 15.0.20261210.2 (2026-12-10)

With WSA-Next `0.3.6`.

- **WePlay starts** - issue #147: translator patch 8. Shumei's `libsmsdk.so` resolves `NativeBridgeError` in the host's x86_64 `libnativebridge.so` and called it from ARM64 code (SIGSEGV about 2 s after start). A guest call into one of libnativebridge's zero-argument state queries (`NativeBridgeError`, `NativeBridgeAvailable`, `NativeBridgeInitialized`, `NativeBridgeGetVersion`) now runs on the host, with the result in x0 and a return to lr.
- **The network no longer drops after a while** - the Windows component carries a patched `wsldevicehost.dll` (`android/tools/patch-wsldevicehost.py`, SHA-256 checked before and after): the virtiofs `notify_corruption` callback, a `DebugBreak` in WSA's build, returns instead, so a FUSE request whose header cannot be read no longer ends the DllHost that also runs both virtio_net devices.
- **Bluetooth comes back on after the bridge reconnects** - the `no_bluetooth` restriction that follows the bridge turned Bluetooth off without changing the saved state, and nothing turned it back on when the bridge returned (every host restart). It now comes back on when `bluetooth_on` is 1.

### 15.0.20261210 (2026-12-10)

With WSA-Next `0.3.5`.

- **Google's answer after a refresh** - issues #148 and #136: `wsa-elevate-exec` has Play services check in with Google (`CHECKIN_NOW`), waits until `Checkin.xml` records both the check-in and its broadcast, and then reads `uncertified_status` and its expiry from Play services' `gservices.db` (read only, SQLite) and hands them to WSA-Next with the device ID.
- **Apps see at most 8 processors** - issue #146: new `libcore` patch 0001. `Runtime.availableProcessors()` gives apps (uid 10000 and up) at most 8, the system keeps the full count. Hago's thread pool threw at start on 16 threads.

### 15.0.20261209 (2026-12-09)

With WSA-Next `0.3.4`.

- **ARM64 apps with Go libraries start** - discussion #117: seventh Berberis patch in `libndk_translation.so`. When translated code opens `/proc/self/auxv`, it gets `/system/etc/auxv.arm64`, the ARM64 values `getauxval` already gives it, instead of the kernel's x86 `AT_HWCAP`. Go's CPU detection no longer reads `MIDR_EL1`, which the translator does not emulate.

### 15.0.20261208.2 (2026-12-08)

With WSA-Next `0.3.3`.

- **Firefox no longer flashes white after it starts** - issue #123: `frameworks/native` patch 0007 resolves core OpenGL ES names via `EXT`/`KHR` postfixes and returns zero from `gl_unimplemented`.
- **A click on an Android notification opens the app again** - issue #126: `WsaNotificationRedirectionHandler` sends activity `PendingIntent` clicks with `MODE_BACKGROUND_ACTIVITY_START_ALLOWED`.
- **App windows close at once**: `frameworks/base` patch 0015 re-checks the transition as soon as a pause timeout fires, and `WsaSystemUI` finishes closing windows immediately instead of waiting for busy apps.
- **Android uses the Windows proxy** - discussion #112: new `wsa-proxy` daemon over Hyper-V vsock (`WSPX`/`WSPD`) pairs with `WSA-Next.exe` to route Android traffic through Windows' HTTP proxy when enabled.
- **Soul Knight Prequel starts again** - issue #99: sixth Berberis patch in `libndk_translation.so` handles guest calls that return with a shifted stack pointer.
- **Register with Google Play after WSA-Next restarts**: `wsa-elevated` now re-sends the GSF device ID whenever the Windows host connects.

### 15.0.20261208 (2026-12-08)

With WSA-Next `0.3.2`. Its release notes were not kept separately: the Android side of that release (mouse clicks as Microsoft's virtual touch screen, #113; no media scan of shared Windows drives) is described under [0.3.2](#032-2026-12-08) above.

### 15.0.20261207.3 (2026-12-07)

With WSA-Next `0.3.0`.

- **Skipped leaking host AV1 decoder** - issue #101: `frameworks/av` `OmxInfoBuilder` now omits `OMX.android.latte.av1.decoder` for `video/av01`, preventing `WSACodecs.dll` and `av1decodermft_store.dll` from leaking sample queues and worker threads in `WsaClient.exe` until `E_OUTOFMEMORY`. Apps now decode AV1 via their own `dav1d` or Android 15's built-in `c2.android.av1-dav1d.decoder`, while H.264, HEVC, VP8 and VP9 remain hardware-accelerated through `OMX.android.latte.*`.

### 15.0.20261207.2 (2026-12-07)

With WSA-Next `0.3.0`.

- **`wsa-folders` 9P2000.L bridge over vsock** - discussion #90: mounts selected Windows drives and folders under `/sdcard/PC/<name>` with SELinux enforcing, backed by an unelevated Windows host process.
- **Automatic MediaStore scanning for `Z:`** - discussion #90: `wsa-smbd` watches `/data/media/0` during SMB traffic and notifies `StorageManagerService` over `/dev/socket/wsa_smbd` so files written or removed via `Z:` appear in Android apps immediately. `PC` and `Windows` are vetoed on the SMB share to prevent recursive mounts.
- **Single linker entry in `/proc/self/maps` under `ndk_translation`** - issue #94: fixes startup for ARM64 apps that expect a single `/system/bin/linker64` mapping, such as HoYoLAB CN.

### 15.0.20261207 (2026-12-07)

With WSA-Next `0.2.9`.

- ksmbd, the kernel's SMB server, and `wsa-smbd`, a small daemon that hands `/sdcard` to it when WSA-Next asks over vsock: Android's storage as a drive in Windows - discussion #90. A small kernel patch lets ksmbd find share paths inside the container WSA runs Android in.
- The kernel has the SMB client too, CIFS without SMB1.
- `ro.serialno` comes from WSA-Next and is different on every installation.
