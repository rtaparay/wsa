# WSA-Next © 2026 Marek Wesołowski - wesmar
# The Google Play variant's part that does not depend on the processor, inherited by
# wsa_x86_64_gapps.mk and device/wsa/wsa_arm64/wsa_arm64_gapps.mk after MindTheGapps.
# GOOGLE_APPS_DIR is set by the product that inherits this: Google's apps are prebuilt for one
# processor family, so each has its own folder.

# Play services as the system activity recognizer (rro/GoogleServices), with the runtime
# permissions a phone's setup wizard gives it (gms/).
PRODUCT_PACKAGES += WsaGoogleServicesOverlay wsa-rust-gms-permissions

# Google Play registration (registration/): hands the device ID to WSA-Rust on Windows. It needs
# only Play services, so it is here and not with Google's prebuilt apps below, which ARM64 does
# not have yet (#24: Register waited for an ID that nothing on ARM64 sent).
PRODUCT_PACKAGES += WsaNextRegistration

# Google apps preinstalled on a stock Android 15 phone that make sense on a PC: Chrome and
# Google WebView with their shared Trichrome library (one version, with the 32-bit libraries
# 32-bit apps need), Gmail and YouTube (GOOGLE_APPS_DIR, prepared by scripts/android/fetch_gms.sh from
# Google Play emulator images, not part of this repository), and the Google app, which
# MindTheGapps adds only together with its setup wizard. Google Play updates them all, WebView
# included - which is why Google's WebView replaces AOSP's (that one is never updated). Links
# from apps open in Chrome; the Windows browser stays a choice (config_defaultBrowser in
# rro/GoogleServices).
ifneq ($(wildcard $(GOOGLE_APPS_DIR)/Android.bp),)
PRODUCT_SOONG_NAMESPACES += $(GOOGLE_APPS_DIR)
PRODUCT_PACKAGES += \
    Chrome \
    TrichromeLibrary \
    WebViewGoogle \
    PrebuiltGmail \
    YouTube \
    Velvet \
    WsaGoogleWebViewOverlay
# Privileged permissions of the apps above that the Android 15 allowlist does not name.
PRODUCT_COPY_FILES += \
    $(GOOGLE_APPS_DIR)/etc/permissions/privapp-permissions-google-apps.xml:$(TARGET_COPY_OUT_PRODUCT)/etc/permissions/privapp-permissions-google-apps.xml
# This month's versions from Google Play (scripts/android/collect-play-apps.ps1, then
# scripts/android/integrate-play-apps.sh): they take the place of the versions above and of Play services,
# the Play Store and the Google app, so a new installation does not download them first.
-include $(GOOGLE_APPS_DIR)/play/play.mk
endif

PRODUCT_MODEL := Android 15 for WSA (Google)
