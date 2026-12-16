# Windows USB import on WSA

Build the [kernel and system_ext together](../../../../tools/kernel/README.md#usbip-and-system_ext).
The service starts with Android, but no device is attached until the Windows background host
opens a stream. The paired build advertises `android.hardware.usb.host`.

## One stream per device

The guest listens on AF_VSOCK port `0x57535542` (WSUB) and accepts only host CID 2.
CID verifies the host VM boundary, not a Windows process identity. The Windows host must
check the signed release and authorize the local user before opening the stream.

The host sends exactly 16 bytes within three seconds: ASCII `WSU1`, then three big-endian
32-bit integers: logical device ID `0x00010001`, Linux USB speed (2 full, 3 high, 5 super),
and zero. The importer rejects an occupied controller. A one-byte response of 1 rejects
the request; 0 means **ready for handoff**, not connected. VHCI can send its first USB/IP
command before the attach write returns. The importer therefore queues 0 first, passes
the same descriptor to VHCI, and closes its copy. Failure after 0 is EOF, not another reply.
Only USB/IP URBs follow. Closing the host stream makes VHCI remove the device; no detach
command, second service or writable detach node is needed.

## Checks

From this directory on Linux, run the session tests without a VM or USB device:

```sh
c++ -std=c++17 -Wall -Wextra -Werror session.cpp session_test.cpp -o /tmp/wsa-usb-session-test
/tmp/wsa-usb-session-test
```

The test uses local sockets and temporary files, not a kernel or Android framework.
On a signed test pair, check the service domain (`u:r:wsa_usb:s0`), Enforcing mode,
the labels of `vhci_hcd.0/{status,attach}`, and absence of relevant AVC denials.
Confirm the importer lacks module-loading capability. With a FIDO key and a serial adapter
in turn, verify Android enumeration, app permission and actual I/O. Close and reopen the
manager before manual disconnect. Separately unplug the device and stop the VM during
pending I/O; verify Windows regains access and the next session can attach.
