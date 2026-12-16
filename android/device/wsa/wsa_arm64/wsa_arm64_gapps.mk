# WSA-Next © 2026 Marek Wesołowski - wesmar
# Android 15 for WSA with Google Mobile Services, on Windows on ARM.
# MindTheGapps' arm64 set in vendor/gapps (branch "vic", see wsa_x86_64_gapps.mk) and Google's
# apps for ARM64 in vendor/google_apps_arm64 (scripts/android/fetch_gms.sh), neither part of this repository.

TARGET_IS_GROUPER := true
GOOGLE_APPS_DIR := vendor/google_apps_arm64

$(call inherit-product, device/wsa/wsa_arm64/wsa_arm64.mk)
$(call inherit-product, vendor/gapps/arm64/arm64-vendor.mk)
$(call inherit-product, device/wsa/wsa_x86_64/wsa_gapps_common.mk)

PRODUCT_NAME := wsa_arm64_gapps
PRODUCT_MODEL := Android 15 for WSA (Google)
