# WSA-Next © 2026 Marek Wesołowski - wesmar
# Android 15 system images for the Windows Subsystem for Android 2407 host, on PCs with Intel and
# AMD processors. The common part is wsa_common.mk; this adds the x86 side.

$(call inherit-product, $(SRC_TARGET_DIR)/product/core_64_bit.mk)
$(call inherit-product, device/wsa/wsa_x86_64/wsa_common.mk)

# ARM translation: /system paths expected by the Houdini setup in WSA's vendor partition
PRODUCT_PACKAGES += \
    wsa_libhoudini_symlink \
    wsa_libhoudini64_symlink \
    wsa_cpuinfo_arm
# In C++ or Rust: wsa_common.mk adds them to PRODUCT_PACKAGES (WSA_RUST_DAEMONS).
WSA_SWITCHED_PACKAGES += \
    wsa_houdini_mountpoint \
    wsa_houdini64_mountpoint
PRODUCT_ARTIFACT_PATH_REQUIREMENT_ALLOWED_LIST += \
    system/bin/houdini \
    system/bin/houdini64 \
    system/etc/cpuinfo.arm.txt \
    system/lib/libhoudini.so \
    system/lib64/libhoudini.so

# 32-bit ARM apps run through Houdini, whose guest libraries in WSA's vendor partition carry
# Android 13's ICU 72. This Android has only ICU 75 data (icudt75l.dat), so ICU fails for them,
# and apps that load ICU themselves look for the _75 functions (#164). vendor/houdini_icu holds the
# ICU 75 libraries of a 32-bit ARM build of this tree (libicuuc, libicui18n, libicu,
# libandroidicu); houdini/houdini_icu.rc bind-mounts them over Houdini's before zygote starts. The
# other guest libraries use ICU through libicu and libandroidicu, without version suffixes. All
# four or none: a partial set would mix two ICU versions in one process.
HOUDINI_ICU_DIR := vendor/houdini_icu
HOUDINI_ICU := libicuuc.so libicui18n.so libicu.so libandroidicu.so
ifeq ($(words $(wildcard $(addprefix $(HOUDINI_ICU_DIR)/lib/arm/,$(HOUDINI_ICU)))),4)
PRODUCT_COPY_FILES += \
    $(foreach f,$(HOUDINI_ICU),$(HOUDINI_ICU_DIR)/lib/arm/$(f):$(TARGET_COPY_OUT_SYSTEM)/lib/houdini_icu/$(f)) \
    device/wsa/wsa_x86_64/houdini/houdini_icu.rc:$(TARGET_COPY_OUT_SYSTEM)/etc/init/houdini_icu.rc
PRODUCT_ARTIFACT_PATH_REQUIREMENT_ALLOWED_LIST += \
    $(foreach f,$(HOUDINI_ICU),system/lib/houdini_icu/$(f)) \
    system/etc/init/houdini_icu.rc
else
$(warning $(HOUDINI_ICU_DIR) is missing: ICU does not work for 32-bit ARM apps)
endif

PRODUCT_NAME := wsa_x86_64
PRODUCT_DEVICE := wsa_x86_64
