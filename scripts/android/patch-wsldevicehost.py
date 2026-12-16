#!/usr/bin/env python3
# WSA-Next © 2026 Marek Wesołowski - wesmar
# Keeps WSA's device host alive when a virtiofs request cannot be read. Patches Microsoft's
# wsldevicehost.dll of the WSA 2407 package (x64 or ARM64) in place.
#
# wsldevicehost.dll runs in a DllHost COM surrogate next to the VM and serves its virtio devices:
# both network cards and the five virtiofs shares (/data/media/0/Windows, /data/tombstones,
# /data/anr, /mnt/shared_tmp, /mnt/shared_mem). When its virtiofs worker cannot read the 40-byte
# FUSE header of a request (the event "[virtiofs] Invalid FUSE message, error" at
# virtiofs\src\virtio.rs), it calls the device's notify_corruption callback, completes the request
# without a reply and goes on with the next one. WSA's callback is a closure that calls
# DebugBreak. No debugger is attached, so the breakpoint ends the DllHost, and with it Android's
# network and every share until WSA starts again: the guest's virtio-net transmit queue times out
# and the network stays gone. Nine crash dumps on one machine (2026-12-07 to 2026-12-10) all stop
# there, with the same stack, after 4 to 337 minutes of uptime.
#
# The patch makes that closure return at once. Microsoft's own code then completes the request
# and the device keeps serving, which is what OpenVMM's virtiofs does with a callback that does
# nothing. Only this closure is changed: it is the notify_corruption of the virtiofs devices
# (both of its vtables follow the name "hdv::virtiofs"); the network devices do not use it.
#
#   x64:   RVA 0x2bb40 (file 0x2af40)   push rbp / mov rbp,rsp / pop rbp / jmp DebugBreak
#                                       55 -> C3 (ret)
#   ARM64: RVA 0x2d2e0 (file 0x2c6e0)   stp x29,x30,[sp,#-16]! / mov x29,sp / ldp / b DebugBreak
#          RVA 0x30620 (file 0x2fa20)   the same for call_mut and call
#                                       FD 7B BF A9 -> C0 03 5F D6 (ret)
#
# Usage: patch-wsldevicehost.py <wsldevicehost.dll>
# A file this script already patched is left as it is; any other file (another WSA version) stops
# with an error, so that a new package is looked at before it ships.
import hashlib
import struct
import sys

RET_X64 = bytes.fromhex("c3")
RET_ARM64 = bytes.fromhex("c0035fd6")

# SHA-256 of Microsoft's file -> (SHA-256 after the patch, [(RVA, original bytes, new bytes)])
KNOWN = {
    # x64, MicrosoftCorporationII.WindowsSubsystemForAndroid 2407.40000.4.0
    "baff0e2654817db224e00268e1b2e637871901678fcedadfb79b164ce0462544": (
        "eeba714630c48cf14939f19efdab405be90da6f82b3a5f0442f142038f0676bb",
        [(0x2BB40, bytes.fromhex("55"), RET_X64)],
    ),
    # ARM64, the same version
    "72447f6cdbde34e9f9767ed45aa78c2d3d6f5d0b4089e4389c73c5cf68d86cc4": (
        "8141435f590b85130c0a461bc8040e4e69b115764f045808ea09c7630c15c895",
        [(0x2D2E0, bytes.fromhex("fd7bbfa9"), RET_ARM64), (0x30620, bytes.fromhex("fd7bbfa9"), RET_ARM64)],
    ),
}


def file_offset(data: bytes, rva: int) -> int:
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    sections = struct.unpack_from("<H", data, pe + 6)[0]
    table = pe + 24 + struct.unpack_from("<H", data, pe + 20)[0]
    for i in range(sections):
        _, vsize, va, rsize, raw = struct.unpack_from("<8sIIII", data, table + 40 * i)
        if va <= rva < va + min(vsize, rsize):
            return raw + rva - va
    raise ValueError(f"RVA {rva:#x} is in no section")


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__ or "usage: patch-wsldevicehost.py <wsldevicehost.dll>", file=sys.stderr)
        return 2
    path = sys.argv[1]
    data = bytearray(open(path, "rb").read())
    digest = hashlib.sha256(data).hexdigest()
    if digest in {after for after, _ in KNOWN.values()}:
        print(f"wsldevicehost: {path} is already patched")
        return 0
    if digest not in KNOWN:
        print(f"wsldevicehost: {path} ({digest}) is not a known WSA 2407 file; look at it before it ships", file=sys.stderr)
        return 1
    expected, patches = KNOWN[digest]
    for rva, before, after in patches:
        offset = file_offset(data, rva)
        if data[offset:offset + len(before)] != before:
            print(f"wsldevicehost: unexpected bytes at RVA {rva:#x}", file=sys.stderr)
            return 1
        data[offset:offset + len(after)] = after
    result = hashlib.sha256(data).hexdigest()
    if result != expected:
        print(f"wsldevicehost: the patched file is {result}, not the expected one", file=sys.stderr)
        return 1
    with open(path, "wb") as out:
        out.write(data)
    print(f"wsldevicehost: {path} patched (virtiofs corruption no longer ends the device host)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
