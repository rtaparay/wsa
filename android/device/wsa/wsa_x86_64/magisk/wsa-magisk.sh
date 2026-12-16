#!/system/bin/sh
# WSA-Next © 2026 Marek Wesołowski - wesmar
#
# Magisk mode: root for apps through Magisk (su for the apps granted in the Magisk app, Zygisk,
# modules such as LSPosed), chosen in WSA-Rust on Windows next to "0" confirmed with Windows Hello.
#
# WSA-Rust downloads the official Magisk APK from topjohnwu's GitHub releases, checks it on
# Windows and hands it to wsa-elevated, which keeps it with the flag "enabled" in
# /data/adb/wsa-magisk. Without that flag this script does nothing. With it, init runs it at the
# points where a patched boot image would run Magisk (wsa-magisk.rc), before zygote starts, so
# Zygisk and its modules are there for every app - and the signed WSA-Rust images stay untouched.
#
#   wsa-magisk post-fs-data     unpack Magisk, patch the running SELinux policy, start magiskd
#   wsa-magisk service          late start of modules (service.d, service.sh)
#   wsa-magisk boot-complete    Magisk's boot-complete step; installs the Magisk app if missing
#   wsa-magisk zygote-restart   Zygisk again after zygote restarts
#
# Runs in su, AOSP's root domain of debuggable builds (sepolicy/system_ext/private/wsa_magisk.te).

STORE=/data/adb/wsa-magisk  # magisk.apk from WSA-Rust, and the flag "enabled"
BIN=/data/adb/magisk        # Magisk's folder for its binaries and scripts
TMP=/debug_ramdisk          # Magisk's runtime folder on Android 10+ without /sbin
APP=com.topjohnwu.magisk

[ -f $STORE/enabled ] && [ -f $STORE/magisk.apk ] || exit 0
cd /
umask 022  # init's 077 would leave su and Magisk's folders closed to apps

# The APK carries Magisk for every processor family: this one's, and its 32-bit magisk32.
case $(getprop ro.product.cpu.abi) in
    arm64*) ABI=arm64-v8a ABI32=armeabi-v7a ;;
    *) ABI=x86_64 ABI32=x86 ;;
esac

fail() {
    echo "wsa-magisk: $*" > /dev/kmsg
    exit 1
}

# Magisk's version code (e.g. 31100) inside an APK: its own binary answers "magisk -V".
apk_version() {
    rm -rf $STORE/probe && mkdir -p $STORE/probe || return
    unzip -o -q -j "$1" lib/$ABI/libmagisk.so -d $STORE/probe 2>/dev/null || return
    mv $STORE/probe/libmagisk.so $STORE/probe/magisk && chmod 700 $STORE/probe/magisk
    $STORE/probe/magisk -V 2>/dev/null
    rm -rf $STORE/probe
}

# The APK to run Magisk from: the one WSA-Rust delivered, or the Magisk app when Magisk updated
# itself later - Android lets only an update signed like the installed app replace it.
newest_apk() {
    best=$STORE/magisk.apk
    best_version=$(apk_version $best)
    for apk in /data/app/*/$APP-*/base.apk; do
        [ -f "$apk" ] || continue
        version=$(apk_version "$apk")
        if [ "${version:-0}" -gt "${best_version:-0}" ]; then
            best=$apk
            best_version=$version
        fi
    done
    echo $best
}

# Magisk's files under the names Magisk itself gives them.
unpack() {
    new=$BIN.new
    rm -rf $new && mkdir -p $new/32 || fail "cannot create $new"
    unzip -o -q -j "$1" "lib/$ABI/*" -d $new || fail "cannot unpack $1"
    unzip -o -q -j "$1" lib/$ABI32/libmagisk.so -d $new/32 || fail "cannot unpack $1"
    unzip -o -q -j "$1" 'assets/*.sh' -d $new 2>/dev/null
    mv $new/libmagisk.so $new/magisk && mv $new/32/libmagisk.so $new/magisk32 &&
        mv $new/libmagiskpolicy.so $new/magiskpolicy && mv $new/libmagiskinit.so $new/magiskinit &&
        mv $new/libmagiskboot.so $new/magiskboot && mv $new/libbusybox.so $new/busybox ||
        fail "$1 is not a Magisk APK"
    rm -rf $new/32 $new/lib*.so
    chmod 755 $new/*
    mkdir -p $BIN /data/adb/modules /data/adb/post-fs-data.d /data/adb/service.d
    cp -f $new/* $BIN/ || fail "cannot update $BIN"
    chmod 755 $BIN/*  # cp keeps the mode of files it overwrites
    rm -rf $new
}

post_fs_data() {
    unpack "$(newest_apk)"
    mount -t tmpfs -o mode=0755 magisk $TMP || fail "cannot mount $TMP"
    for file in magisk magisk32 magiskpolicy; do
        cp -f $BIN/$file $TMP/$file && chmod 755 $TMP/$file  # su runs as every app's uid
    done
    ln -s ./magisk $TMP/su
    ln -s ./magisk $TMP/resetprop
    ln -s ./magiskpolicy $TMP/supolicy
    mkdir -p $TMP/.magisk/device $TMP/.magisk/worker
    mount -t tmpfs -o mode=0755 magisk $TMP/.magisk/worker
    $BIN/busybox mount --make-private $TMP/.magisk/worker  # toybox's mount has no --make-private
    touch $TMP/.magisk/config
    export MAGISKTMP=$TMP
    MAKEDEV=1 $TMP/magisk --preinit-device > /dev/null 2>&1
    # The running policy: WSA's vendor precompiled_sepolicy is Microsoft's Android 13 one, while
    # Android 15 compiled the policy that runs at boot from system, system_ext and vendor.
    rule=$TMP/.magisk/preinit/sepolicy.rule
    if [ -f $rule ]; then
        $TMP/magiskpolicy --live --magisk --apply $rule > /dev/null 2>&1
    else
        $TMP/magiskpolicy --live --magisk > /dev/null 2>&1
    fi
    $TMP/magisk --post-fs-data
}

boot_complete() {
    $TMP/magisk --boot-complete
    pm path $APP > /dev/null 2>&1 && return
    # The package manager reads the APK itself, and from adb's folder it may: a copy goes there.
    copy=/data/local/tmp/wsa-magisk.apk
    cp $STORE/magisk.apk $copy && chmod 644 $copy && pm install -r -g $copy > /dev/null 2>&1
    result=$?
    rm -f $copy
    [ $result -eq 0 ] || fail "cannot install the Magisk app"
}

case $1 in
    post-fs-data) post_fs_data ;;
    service) [ -x $TMP/magisk ] && $TMP/magisk --service ;;
    boot-complete) [ -x $TMP/magisk ] && boot_complete ;;
    zygote-restart) [ -x $TMP/magisk ] && $TMP/magisk --zygote-restart ;;
esac
exit 0
