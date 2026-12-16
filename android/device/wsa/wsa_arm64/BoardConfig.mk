# WSA-Next © 2026 Marek Wesołowski - wesmar
# Board configuration for Android 15 on the WSA 2407 host, Windows on ARM.
# Generic ARMv8-A like AOSP's generic_arm64, 64-bit only: Snapdragon X (Qualcomm Oryon) runs no
# 32-bit ARM code, and with a 32-bit second architecture "prefer32" modules (mediaserver,
# drmserver) were built 32-bit and never started, so every MediaPlayer call hung (#24). The
# vendor sets the processor variant ART and bionic tune for at run time
# (dalvik.vm.isa.arm64.variant, ro.bionic.cpu_variant).

TARGET_ARCH := arm64
TARGET_ARCH_VARIANT := armv8-a
TARGET_CPU_VARIANT := generic
TARGET_CPU_ABI := arm64-v8a

include build/make/target/board/BoardConfigMainlineCommon.mk

# WSA boots its own kernel and initrd; there is no bootloader or recovery.
TARGET_NO_KERNEL := true
TARGET_NO_BOOTLOADER := true
TARGET_NO_RECOVERY := true

# One plain ext4 image per WSA disk: no A/B, no super partition, no AVB
# (WSA's vendor fstab mounts the disks directly and verifies nothing).
AB_OTA_UPDATER := false
BOARD_AVB_ENABLE := false
BOARD_USES_SYSTEM_OTHER_ODEX :=

BOARD_SYSTEMIMAGE_FILE_SYSTEM_TYPE := ext4
BOARD_SYSTEM_EXTIMAGE_FILE_SYSTEM_TYPE := ext4
BOARD_PRODUCTIMAGE_FILE_SYSTEM_TYPE := ext4
BOARD_VENDORIMAGE_FILE_SYSTEM_TYPE := ext4

# Optional private WSA integration layer (SELinux additions for its services).
-include vendor/wsa/BoardConfigWsa.mk

# Images are sized to their content (see device/wsa/wsa_x86_64/BoardConfig.mk).

# Platform-side SELinux additions for the WSA host, shared with the x86_64 board.
SYSTEM_EXT_PRIVATE_SEPOLICY_DIRS += device/wsa/wsa_x86_64/sepolicy/system_ext/private
