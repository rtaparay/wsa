#!/system/bin/sh
# WSA-Next © 2026 Marek Wesołowski - wesmar
#
# KernelSU-Next mode: root for apps through KernelSU-Next (su for the apps granted in its manager,
# App Profiles, modules such as Zygisk Next and LSPosed), chosen in WSA-Rust on Windows instead of
# Magisk mode, next to "0" confirmed with Windows Hello.
#
# Its kernel part, kernelsu.ko, is in this image (/system_ext/etc/kernelsu), built together with the
# kernel it runs on (scripts/android/kernel/build-kernel.sh). WSA-Rust downloads the official
# KernelSU-Next manager APK of the same release, checks it on Windows and hands it to wsa-elevated,
# which keeps it with the flag "enabled" in /data/adb/wsa-kernelsu. Without that flag this script
# does nothing. With it, init runs it where KernelSU-Next's own init script would run ksud
# (wsa-kernelsu.rc), so the module and KernelSU's modules are there before zygote starts.
#
#   wsa-kernelsu post-fs-data     load kernelsu.ko, then ksud's post-fs-data (modules, their rules)
#   wsa-kernelsu services         ksud's late start of modules (service.sh)
#   wsa-kernelsu boot-completed   ksud's boot-completed step; installs the manager if missing
#
# Runs in su, AOSP's root domain of debuggable builds (sepolicy/system_ext/private/wsa_kernelsu.te).
# ksud runs in KernelSU's own domain, u:r:ksu:s0, as KernelSU-Next's init script starts it; the
# domain exists once kernelsu.ko is loaded.

STORE=/data/adb/wsa-kernelsu  # manager.apk from WSA-Rust, and the flag "enabled"
STARTS=$STORE/starts          # starts with kernelsu.ko that neither completed nor shut down
HELD=$STORE/held              # two such starts in a row: KernelSU-Next is held off
MODULE=/system_ext/etc/kernelsu/kernelsu.ko
KSUD=/data/adb/ksud           # where KernelSU-Next and its manager expect ksud
APP=com.rifsxd.ksunext

[ -f $STORE/enabled ] && [ -f $STORE/manager.apk ] && [ -f $MODULE ] || exit 0
cd /
umask 022  # init's 077 would leave KernelSU's folders closed to the apps that use them

case $(getprop ro.product.cpu.abi) in
    arm64*) ABI=arm64-v8a ;;
    *) ABI=x86_64 ;;
esac

fail() {
    echo "wsa-kernelsu: $*" > /dev/kmsg
    exit 1
}

loaded() {
    grep -q '^kernelsu ' /proc/modules
}

# ksud of the manager WSA-Rust delivered: the release of kernelsu.ko in this image, so the two
# speak the same interface. An update of the manager app does not replace it.
install_ksud() {
    probe=$STORE/probe
    rm -rf $probe && mkdir -p $probe || fail "cannot create $probe"
    unzip -o -q -j $STORE/manager.apk lib/$ABI/libksud.so -d $probe 2>/dev/null ||
        fail "no ksud for $ABI in $STORE/manager.apk"
    if ! cmp -s $probe/libksud.so $KSUD; then
        cp -f $probe/libksud.so $KSUD.new && chmod 755 $KSUD.new && mv -f $KSUD.new $KSUD ||
            fail "cannot install $KSUD"
    fi
    rm -rf $probe
}

# Android must not be left unable to start. If the module or a KernelSU module stops two starts in
# a row before boot-completed (a crash of the VM included), the next start goes on without
# KernelSU-Next: WSA-Rust on Windows could not turn the mode off, because Android takes that switch
# only once it runs. A start Android shut down on purpose does not count (wsa-kernelsu.rc, on
# shutdown): WSA-Rust restarts Android when a setting changes, also in the middle of a start.
# Turning the mode off and on again in WSA-Rust makes the flag anew, newer than the hold, and the
# next start tries again.
guard() {
    if [ -f $HELD ]; then
        [ $STORE/enabled -nt $HELD ] && rm -f $HELD $STARTS ||
            fail "held: two starts with KernelSU-Next did not complete; turn the mode off and on in WSA-Rust to try again"
    fi
    starts=$(cat $STARTS 2>/dev/null)
    starts=$((${starts:-0} + 1))
    if [ $starts -gt 2 ]; then
        touch $HELD && rm -f $STARTS && sync
        fail "two starts with KernelSU-Next did not complete: held off until the mode is turned off and on in WSA-Rust"
    fi
    { echo $starts > $STARTS && sync; } || fail "cannot write $STARTS"  # an uncounted start would never be held off
}

post_fs_data() {
    # WSA-Rust turns one of the two on at a time; both flags mean an interrupted switch.
    [ -f /data/adb/wsa-magisk/enabled ] && fail "Magisk mode is on as well: KernelSU-Next stays off"
    guard
    install_ksud
    if ! loaded; then
        insmod $MODULE || fail "cannot load $MODULE"
    fi
    runcon u:r:ksu:s0 $KSUD post-fs-data
}

boot_completed() {
    runcon u:r:ksu:s0 $KSUD boot-completed
    pm path $APP > /dev/null 2>&1 && return
    # The package manager reads the APK itself, and from adb's folder it may: a copy goes there.
    copy=/data/local/tmp/wsa-kernelsu-manager.apk
    cp $STORE/manager.apk $copy && chmod 644 $copy && pm install -r -g $copy > /dev/null 2>&1
    result=$?
    rm -f $copy
    [ $result -eq 0 ] || fail "cannot install the KernelSU-Next manager"
}

case $1 in
    post-fs-data) post_fs_data ;;
    services) loaded && runcon u:r:ksu:s0 $KSUD services ;;
    boot-completed) rm -f $STARTS; loaded && boot_completed ;;  # this start completed
esac
exit 0
