# WSA-Next © 2026 Marek Wesołowski - wesmar
# Android 15 system images for the Windows Subsystem for Android 2407 host: everything that does
# not depend on the processor. wsa_x86_64.mk (PCs with Intel and AMD processors) and
# device/wsa/wsa_arm64/wsa_arm64.mk (Windows on ARM) inherit it and add their own.
#
# Only system, system_ext and product are built. The vendor partition, kernel and
# initrd come from the WSA package, so the layout must match WSA's vendor fstab:
#   system      root filesystem
#   system_ext  separate disk (SCSI 0:0:0:2), mounted by first-stage init
#   product     separate disk (SCSI 0:0:0:3), mounted by first-stage init

PRODUCT_USE_DYNAMIC_PARTITIONS := false

# Generic system image (64/32-bit on x86_64, 64-bit only on ARM64: each product inherits its
# core_64_bit*.mk first). WSA for Android 13 shipped the same kind of generic ("mainline")
# system, with all host integration living elsewhere.
$(call inherit-product, $(SRC_TARGET_DIR)/product/generic_system.mk)
PRODUCT_ENFORCE_ARTIFACT_PATH_REQUIREMENTS := true

# system_ext and product carry the same app set as WSA 2407, not the phone set:
# no launcher (WSA HomeApp), no on-screen keyboard (WSA's MicrosoftInputMethod),
# no dialer, messaging, clock, calendar, browser or system sounds.
$(call inherit-product, $(SRC_TARGET_DIR)/product/media_system_ext.mk)
PRODUCT_PACKAGES += \
    Provision \
    Settings \
    SystemUI

$(call inherit-product, $(SRC_TARGET_DIR)/product/media_product.mk)
PRODUCT_PACKAGES += \
    Camera2 \
    Contacts \
    Gallery2 \
    Music \
    SettingsIntelligence \
    frameworks-base-overlays \
    preinstalled-packages-platform-handheld-product.xml

# WSA integration layer (system_server services, SystemUI variant, Microsoft apps).
# Lives outside this repository; without it the build is plain Android 15.
$(call inherit-product-if-exists, vendor/wsa/wsa-vendor.mk)

# WSA-Rust's daemons and HALs in Rust instead of C++ (device/wsa/common/rust/README.md): the same names, paths,
# init scripts and SELinux labels in the image. Off: the C++ ones ship until an image with the Rust
# ones has been tested. One switch for all of them; Soong enables one set or the other (both would
# install the same files). `WSA_RUST_DAEMONS=true scripts/android/build.sh ...` sets this line to true.
WSA_RUST_DAEMONS ?= false
ifeq ($(WSA_RUST_DAEMONS),true)
WSA_DAEMON_SUFFIX := _rust
# No su binary in the image, as the C++ wsa-zero says with "overrides", which Soong's rust_binary does
# not have: this is the variable that property ends up in (build/make/core/base_rules.mk, main.mk).
EXECUTABLES.wsa-zero_rust.OVERRIDES := su
else
WSA_DAEMON_SUFFIX :=
endif
$(call soong_config_set_bool,wsa,rust_daemons,$(WSA_RUST_DAEMONS))

# The packages of the products that inherit this file that also exist in Rust. They cannot use the
# suffix themselves: a product's makefile is read before the ones it inherits.
PRODUCT_PACKAGES += $(addsuffix $(WSA_DAEMON_SUFFIX),$(WSA_SWITCHED_PACKAGES))

# First-stage mount tables. WSA has no boot ramdisk: its initrd only mounts the system
# disk and starts /init, which reads /system/etc/fstab.${androidboot.fstab_suffix}.
PRODUCT_COPY_FILES += \
    device/wsa/wsa_x86_64/fstab.1.windows:$(TARGET_COPY_OUT_SYSTEM)/etc/fstab.1.windows \
    device/wsa/wsa_x86_64/fstab.2.windows:$(TARGET_COPY_OUT_SYSTEM)/etc/fstab.2.windows
PRODUCT_ARTIFACT_PATH_REQUIREMENT_ALLOWED_LIST += \
    system/etc/fstab.1.windows \
    system/etc/fstab.2.windows

# Configuration overlays matching WSA 2407 defaults
PRODUCT_PACKAGES += \
    WsaDocumentsUIOverlay \
    WsaFrameworkOverlay \
    WsaNetworkStackOverlay \
    WsaSettingsProviderOverlay

# Bluetooth (WSA 2407 had none): an HCI HAL that uses the PC's adapter through the Windows
# Bluetooth bridge (device/wsa/wsa_x86_64/bluetooth).
PRODUCT_PACKAGES += \
    android.hardware.bluetooth-service.wsa$(WSA_DAEMON_SUFFIX)

# PC/SC reader/writer NFC over "WSNF". The Android 15 release already ships NfcNciApex inside
# com.android.nfcservices; don't add its platform twin to that image. No HCE or secure elements.
PRODUCT_PACKAGES += \
    android.hardware.nfc-service.wsa$(WSA_DAEMON_SUFFIX) \
    $(if $(filter com.android.nfcservices,$(RELEASE_PACKAGE_NFC_STACK)),,NfcNci)
PRODUCT_COPY_FILES += \
    frameworks/native/data/etc/android.hardware.nfc.xml:$(TARGET_COPY_OUT_SYSTEM_EXT)/etc/permissions/android.hardware.nfc.xml \
    device/wsa/wsa_x86_64/nfc/libnfc-nci.conf:$(TARGET_COPY_OUT_PRODUCT)/etc/libnfc-nci.conf

# Fingerprint (WSA 2407 had none): an AIDL IFingerprint HAL backed by Windows Hello on the host
# over vsock port "WSFP" (device/wsa/wsa_x86_64/fingerprint).
PRODUCT_PACKAGES += \
    android.hardware.biometrics.fingerprint-service.wsa$(WSA_DAEMON_SUFFIX)
PRODUCT_COPY_FILES += \
    frameworks/native/data/etc/android.hardware.fingerprint.xml:$(TARGET_COPY_OUT_SYSTEM_EXT)/etc/permissions/android.hardware.fingerprint.xml

# SIM, network and SMS (WSA 2407 had none) from the PC's modem: Cuttlefish's AT-command RIL as a
# platform HAL on vsock port "WSRL", answered by the modem bridge on Windows
# (device/wsa/wsa_x86_64/telephony, android/patches/device/google/cuttlefish). Telephony, its
# provider, MMS and SIM toolkit come with generic_system; carrier settings are added here. The
# radio HAL's libraries go to /system like the radio@1.0-1.4 ones generic_system already ships.
PRODUCT_PACKAGES += \
    libcuttlefish-rild \
    libcuttlefish-ril-2 \
    wsa-ril.rc \
    wsa-ril-manifest.xml \
    wsa-telephony-features.xml \
    CarrierConfig
PRODUCT_ARTIFACT_PATH_REQUIREMENT_ALLOWED_LIST += \
    system/lib64/android.hardware.radio%

# MMS through the PC's modem: Android has no mobile data, so MmsService (patched,
# android/patches/packages/services/Mms) hands each exchange to the wsa-mms daemon, and WSA-Rust
# on Windows opens the operator's MMS APN on the modem. The operators' access points (AOSP's
# list, as Cuttlefish ships it) give the MMS server.
PRODUCT_PACKAGES += \
    wsa-mms$(WSA_DAEMON_SUFFIX)
PRODUCT_COPY_FILES += \
    device/sample/etc/apns-full-conf.xml:$(TARGET_COPY_OUT_PRODUCT)/etc/apns-conf.xml
# No mobile data in Android: the PC has its own network. Off by default; the RIL refuses data
# calls for good if it is turned on (android/patches/device/google/cuttlefish/0002).
PRODUCT_SYSTEM_PROPERTIES += ro.com.android.mobiledata=false
# No tethering either: the VM has no Wi-Fi access point to share through, and Settings showed
# "Wi-Fi hotspot: Error". Denied, the error is gone; the page itself stays in Settings.
PRODUCT_SYSTEM_PROPERTIES += ro.tether.denied=true

# adbd sends every new computer's key to the framework (AOSP sets this on user builds only).
# The framework's confirmation component is Microsoft's AdbPromptRedirector, which allows every
# key on a debuggable build, so adb is open to whoever reaches it: WSA-Rust's developer mode
# switch keeps it on 127.0.0.1, WSA Settings' switch lets WsaClient forward port 58526 on all
# addresses.
PRODUCT_SYSTEM_PROPERTIES += ro.adb.secure=1

# Device-wide init actions of WSA-Rust (the serial console shell of debuggable builds is stopped).
PRODUCT_COPY_FILES += \
    device/wsa/wsa_x86_64/init/init.wsa-rust.rc:$(TARGET_COPY_OUT_SYSTEM_EXT)/etc/init/init.wsa-rust.rc

# Root for apps instead of Magisk: "0" asks, Windows Hello on the PC confirms every request,
# the images stay unchanged (device/wsa/wsa_x86_64/elevate). Off until the user turns it on in
# WSA-Rust on Windows. Debug builds only: the elevated domain exists only there.
PRODUCT_PACKAGES_DEBUG += \
    wsa-elevated$(WSA_DAEMON_SUFFIX) \
    wsa-zero$(WSA_DAEMON_SUFFIX) \
    wsa-elevate-exec$(WSA_DAEMON_SUFFIX)

# Magisk mode, the other choice for root for apps in WSA-Rust: the official Magisk (su with its
# grant dialog, Zygisk, modules such as LSPosed) from /data/adb, started before zygote while
# WSA-Rust on Windows has it on (device/wsa/wsa_x86_64/magisk). The images stay as signed.
PRODUCT_PACKAGES_DEBUG += \
    wsa-magisk$(WSA_DAEMON_SUFFIX)

# KernelSU-Next mode, the third choice: KernelSU-Next's kernelsu.ko, built with the release's kernel,
# and the official manager's ksud, started before zygote while WSA-Rust on Windows has it on
# (device/wsa/wsa_x86_64/kernelsu). One of Magisk and KernelSU-Next at a time.
PRODUCT_PACKAGES_DEBUG += \
    wsa-kernelsu$(WSA_DAEMON_SUFFIX) \
    wsa-kernelsu-module

# The importer and its init actions are installed only with the release's paired modules.
ifneq ($(wildcard device/wsa/wsa_x86_64/usbip-modules/usbip-core.ko),)
PRODUCT_PACKAGES += \
    wsa-usbip-core \
    wsa-vhci-hcd \
    wsa-usb$(WSA_DAEMON_SUFFIX)
PRODUCT_COPY_FILES += \
    frameworks/native/data/etc/android.hardware.usb.host.xml:$(TARGET_COPY_OUT_SYSTEM_EXT)/etc/permissions/android.hardware.usb.host.xml
endif

# The keymapper's touchscreen: WSA-Rust on Windows turns keys and the mouse into fingers for
# games and sends them over vsock (only from the Windows host); wsa-touch plays them through a
# uinput multi-touch device, so games see a real touchscreen (device/wsa/wsa_x86_64/touch).
PRODUCT_PACKAGES += \
    wsa-touch$(WSA_DAEMON_SUFFIX) \
    wsa-next-touch.idc

# The Windows host's Wi-Fi: WSA's VM has no Wi-Fi adapter, so WifiManager reported Wi-Fi off. WSA-Rust
# on Windows sends the connection Windows reports over vsock; wsa-wifi publishes it and the Wi-Fi
# service answers with it (device/wsa/wsa_x86_64/wifi, patches/packages/modules/Wifi). Read only.
PRODUCT_PACKAGES += \
    wsa-wifi$(WSA_DAEMON_SUFFIX)

# Android's storage as a drive in Windows (github.com/wesmar/wsa-next/discussions/90): wsa-smbd
# configures the kernel's SMB server for /sdcard and relays WSA-Rust's connections from Windows
# over vsock (device/wsa/wsa_x86_64/smb). The server starts only when the drive is turned on.
PRODUCT_PACKAGES += \
    wsa-smbd$(WSA_DAEMON_SUFFIX)

# Windows drives and folders in Android (the other direction of #90): WSA-Rust on Windows serves them
# with Windows' own Plan9 file server, as the user without administrator rights; wsa-folders mounts
# each one at /sdcard/PC (device/wsa/wsa_x86_64/folders). Nothing is mounted until Windows shares.
PRODUCT_PACKAGES += \
    wsa-folders$(WSA_DAEMON_SUFFIX)

# The proxy Windows uses, for Android (D#112): wsa-proxy hands the connections apps make to Android's
# global proxy (its port on 127.0.0.1) to WSA-Rust.exe over vsock, which takes them to that proxy
# (device/wsa/wsa_x86_64/proxy). No global proxy until WSA-Rust connects and Windows uses one.
PRODUCT_PACKAGES += \
    wsa-proxy$(WSA_DAEMON_SUFFIX)

# App data backup (WSA 2407 had none): the backup service only starts when the device
# declares the feature.
PRODUCT_COPY_FILES += \
    frameworks/native/data/etc/android.software.backup.xml:$(TARGET_COPY_OUT_SYSTEM_EXT)/etc/permissions/android.software.backup.xml

# Companion devices (CompanionDeviceManagerService) start only with this feature: Android Auto
# registers every car with it and crashed when a head unit connected (#33); watch and headphone
# companion apps use it as well.
PRODUCT_COPY_FILES += \
    frameworks/native/data/etc/android.software.companion_device_setup.xml:$(TARGET_COPY_OUT_SYSTEM_EXT)/etc/permissions/android.software.companion_device_setup.xml

# Screen lock (WSA 2407 had none, #172): without the feature Android refuses a PIN, password or
# pattern, so a Google Workspace account that requires a screen lock cannot be added. The lock is
# optional; set, it follows Windows (it locks with Windows and unlocks with it or with the PIN in
# a WSA window, see vendor/wsa WsaSystemUI).
PRODUCT_COPY_FILES += \
    frameworks/native/data/etc/android.software.secure_lock_screen.xml:$(TARGET_COPY_OUT_SYSTEM_EXT)/etc/permissions/android.software.secure_lock_screen.xml

PRODUCT_BUILD_SYSTEM_IMAGE := true
PRODUCT_BUILD_SYSTEM_EXT_IMAGE := true
PRODUCT_BUILD_PRODUCT_IMAGE := true
PRODUCT_BUILD_VENDOR_IMAGE := false
PRODUCT_BUILD_ODM_IMAGE := false
PRODUCT_BUILD_VENDOR_DLKM_IMAGE := false
PRODUCT_BUILD_ODM_DLKM_IMAGE := false
PRODUCT_BUILD_SYSTEM_DLKM_IMAGE := false
PRODUCT_BUILD_RAMDISK_IMAGE := false
PRODUCT_BUILD_BOOT_IMAGE := false
PRODUCT_BUILD_INIT_BOOT_IMAGE := false
PRODUCT_BUILD_VENDOR_BOOT_IMAGE := false
PRODUCT_BUILD_RECOVERY_IMAGE := false
PRODUCT_BUILD_USERDATA_IMAGE := false
PRODUCT_BUILD_CACHE_IMAGE := false
PRODUCT_BUILD_SYSTEM_OTHER_IMAGE := false

# The reused WSA vendor partition is Android 13 with first API level 30.
PRODUCT_SHIPPING_API_LEVEL := 30

# Runtime behaviour of WSA 2407 (system_ext/product build.prop there):
#  - no RescueParty factory-reset loops on a desktop host,
#  - privileged permission allowlist violations are logged instead of fatal,
#  - no predictive back gesture (windows are closed by Windows),
#  - FUSE passthrough for emulated storage performance.
# WSA 2407 also disabled shell transitions; Android 15 ignores that switch outside
# automotive, so the WSA shell runs with transitions enabled.
# This debuggable build is what users run (root for apps needs it), so the developer-only
# StrictMode logging of debuggable builds stays off: at every start system_server and the system
# apps wrote dozens of dropbox entries about AOSP's own disk access (lock settings, reboot
# escrow, keyboard layouts). Set persist.sys.strictmode.disable=false to see them again.
# Microsoft's UserApp and SystemApp killed every background app process before each launch from
# Windows and now and then (CommonHelper.killAllBackgroundProcesses). Android 15 refuses that
# without KILL_ALL_BACKGROUND_PROCESSES, so each try only logged a denial. Their own switch turns
# it off: apps in the background stay warm and reopen at once, and lmkd and the Hyper-V balloon
# look after memory as on any Android device.
PRODUCT_SYSTEM_EXT_PROPERTIES += \
    persist.sys.disable_rescue=true \
    ro.control_privapp_permissions=log \
    persist.wm.debug.predictive_back=0 \
    persist.sys.strictmode.disable=true \
    persist.sys.disable_cache_cleanup=true
PRODUCT_PRODUCT_PROPERTIES += \
    persist.sys.fuse.passthrough.enable=true

# Games run at the Windows monitor's refresh rate, as other apps (#76). Android 15 gives every app
# in the game category a default frame rate of 60, and with WSA's single display mode at the
# monitor's rate SurfaceFlinger rounds that down to a divisor of it: 48 frames on 144 Hz, 24 for a
# game limited to 30. 0 turns the default off; a game can still ask for a rate of its own.
PRODUCT_PRODUCT_PROPERTIES += \
    ro.surface_flinger.game_default_frame_rate_override=0

# The WSA vendor partition links against VNDK 33 (ro.vndk.version=33). Android 15
# no longer builds a VNDK of its own, so ship the v33 snapshot like the GSI does.
PRODUCT_EXTRA_VNDK_VERSIONS := 33

# Builds are signed with the project's keys from vendor/wsa-keys when that folder exists
# (it is not part of this repository; userdebug included, as releases are userdebug for
# now). Without it they keep the AOSP test keys. Changing the platform key requires a
# clean install.
ifneq ($(wildcard vendor/wsa-keys/releasekey.x509.pem),)
PRODUCT_DEFAULT_DEV_CERTIFICATE := vendor/wsa-keys/releasekey
# The Bluetooth APEX's app names its own certificate (an AOSP test key), which the line above
# does not reach; mac_permissions expects vendor/wsa-keys/bluetooth for seinfo "bluetooth".
# Without this its process cannot get its SELinux context and Android's Bluetooth never starts.
PRODUCT_CERTIFICATE_OVERRIDES += Bluetooth:wsa-next-bluetooth.certificate
endif

PRODUCT_BRAND := Android
PRODUCT_MODEL := Android 15 for WSA
PRODUCT_MANUFACTURER := WSA-Rust
