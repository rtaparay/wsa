# WSA-Next © 2026 Marek Wesołowski - wesmar
# Android 15 for WSA with Google Mobile Services, on PCs with Intel and AMD processors.
#
# The GMS packages are not part of this repository. Check out MindTheGapps
# (https://gitlab.com/MindTheGapps/vendor_gapps, branch "vic") into vendor/gapps.
# The images keep the WSA app set; Google Play, Play services, the Google services
# framework and contacts/calendar sync are added to product and system_ext.
# No setup wizard, restore or Digital Wellbeing: WSA starts provisioned and the
# Windows session owns the account setup flow.

TARGET_IS_GROUPER := true
GOOGLE_APPS_DIR := vendor/google_apps

$(call inherit-product, device/wsa/wsa_x86_64/wsa_x86_64.mk)
$(call inherit-product, vendor/gapps/x86_64/x86_64-vendor.mk)
$(call inherit-product, device/wsa/wsa_x86_64/wsa_gapps_common.mk)

# ARM64 translation with Google's ndk_translation from the Android 16 emulator image
# (vendor/ndk_translation, prepared by scripts/android/fetch_gms.sh, not part of this repository).
# WSA's Houdini (2023) cannot load many current ARM64 apps; it stays for 32-bit ARM.
NDK_TRANSLATION_DIR := vendor/ndk_translation
ifneq ($(wildcard $(NDK_TRANSLATION_DIR)/system/lib64/libndk_translation.so),)
# The translator's ARM64 ICU libraries are Android 16's, ICU 76, but the ICU data of this Android
# is 75 (icudt75l.dat). ARM apps that load ICU themselves look for the _75 functions and fail:
# WCDB's full-text search, and with it TikTok's direct messages (#164). vendor/ndk_translation_icu
# holds the ARM64 ICU libraries of an arm64 build of this tree (libicuuc, libicui18n, libicu,
# libandroidicu); they replace the translator's own. All four or none: a partial set would mix two
# ICU versions in one process.
NDK_TRANSLATION_ICU_DIR := vendor/ndk_translation_icu
NDK_TRANSLATION_ICU := $(addprefix system/lib64/arm64/,libicuuc.so libicui18n.so libicu.so libandroidicu.so)
ifneq ($(words $(wildcard $(addprefix $(NDK_TRANSLATION_ICU_DIR)/,$(NDK_TRANSLATION_ICU)))),4)
$(warning $(NDK_TRANSLATION_ICU_DIR) is missing or incomplete: ARM apps that load ICU themselves will fail)
NDK_TRANSLATION_ICU :=
endif
# libberberis_exec_region.so is built from AOSP (frameworks/libs/binary_translation);
# libndk_translation_proxy_libwebviewchromium_plat_support.so is built from source here
# to bridge JNI_OnLoad and AwDrawFnFunctionTable instead of stubbing them as DoBadTrampoline.
NDK_TRANSLATION_FILES := $(filter-out \
    system/lib64/libberberis_exec_region.so \
    system/lib64/libndk_translation_proxy_libwebviewchromium_plat_support.so \
    $(NDK_TRANSLATION_ICU), \
    $(shell cd $(NDK_TRANSLATION_DIR) && find system -type f | sort))
# auxv.arm64: what translated code reads for /proc/self/auxv (patch 7 in
# scripts/android/patch-ndk-translation.py), the values getauxval gives it: AT_HWCAP 0x19b,
# AT_HWCAP2 0, AT_PAGESZ 4096, AT_CLKTCK 100, AT_SECURE 0, AT_NULL; 64-bit pairs.
PRODUCT_COPY_FILES += \
    $(foreach f,$(NDK_TRANSLATION_FILES),$(NDK_TRANSLATION_DIR)/$(f):$(f)) \
    $(foreach f,$(NDK_TRANSLATION_ICU),$(NDK_TRANSLATION_ICU_DIR)/$(f):$(f)) \
    device/wsa/wsa_x86_64/ndk_translation/ndk_translation.rc:$(TARGET_COPY_OUT_SYSTEM)/etc/init/ndk_translation.rc \
    device/wsa/wsa_x86_64/ndk_translation/auxv.arm64:$(TARGET_COPY_OUT_SYSTEM)/etc/auxv.arm64
PRODUCT_PACKAGES += \
    wsa_ndk_translation32_houdini \
    libberberis_exec_region
# In C++ or Rust: wsa_common.mk adds it to PRODUCT_PACKAGES (WSA_RUST_DAEMONS).
WSA_SWITCHED_PACKAGES += \
    libndk_translation_proxy_libwebviewchromium_plat_support
PRODUCT_ARTIFACT_PATH_REQUIREMENT_ALLOWED_LIST += \
    $(NDK_TRANSLATION_FILES) \
    $(NDK_TRANSLATION_ICU) \
    system/lib/libberberis_exec_region.so \
    system/lib64/libberberis_exec_region.so \
    system/lib64/libndk_translation_proxy_libwebviewchromium_plat_support.so \
    system/etc/init/ndk_translation.rc \
    system/etc/auxv.arm64 \
    system/lib/libndk_translation.so
# Product properties are loaded after the vendor's (libhoudini.so) and override them.
PRODUCT_PRODUCT_PROPERTIES += \
    ro.dalvik.vm.native.bridge=libndk_translation.so \
    ro.enable.native.bridge.exec=1 \
    $(shell cat $(NDK_TRANSLATION_DIR)/version.prop)
endif

PRODUCT_NAME := wsa_x86_64_gapps
PRODUCT_MODEL := Android 15 for WSA (Google)
