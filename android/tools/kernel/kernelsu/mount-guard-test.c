/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * WSA-Next © 2026 Marek Wesołowski - wesmar
 * Test of the host-mount guard (0002-kernel_umount-keep-WSA-s-host-mounts.patch), on the build host:
 *   cc -std=c11 -I <kernelsu-next>/kernel/feature -o mount-guard-test mount-guard-test.c && ./mount-guard-test
 */
#include <assert.h>
#include <stdio.h>

#include "wsa_mount_guard.h"

int main(void)
{
	static const char * const kept[] = {
		"/", "/data", "/data/media/0", "/data/anr", "/data/tombstones",
		"/data/tombstones/child", "/data/media/0/Windows", "/data/media/0/Windows/child",
		"/data/media/0/Documents", "/data/media/0/PC/C", "/mnt", "/mnt/shared_mem",
		"/mnt/shared_tmp", "/mnt/pass_through", "/mnt/pass_through/0/emulated/0",
		"/mnt/pass_through/0/emulated/0/Windows", "/mnt/pass_through/0/emulated/0/PC/Temp",
		"/storage/emulated", "/storage/emulated/0/Windows", "/sdcard/Windows", "/sdcard/PC/C",
		"/storage/emulated/0/PC/C",
	};
	static const char * const detached[] = {
		"/system", "/system/bin", "/system_ext", "/vendor", "/product", "/apex",
		"/data/adb/modules", "/data/local/tmp", "/data/tombstones-backup",
		"/data/media/0/Windows-old", "/data/media/0/PCBackup", "/mnt/shared_memory",
		"/mnt/pass_through/0/emulated/0/Music", "/sdcard/PC2", "/storage/emulated/0/Music",
	};
	int checks = 0;

	for (size_t i = 0; i < sizeof(kept) / sizeof(*kept); ++i, ++checks)
		assert(wsa_host_mount_path(kept[i]));
	for (size_t i = 0; i < sizeof(detached) / sizeof(*detached); ++i, ++checks)
		assert(!wsa_host_mount_path(detached[i]));
	assert(wsa_host_filesystem("virtiofs"));
	assert(wsa_host_filesystem("9p"));
	assert(wsa_host_filesystem("cifs"));
	assert(wsa_host_filesystem("smb3"));
	assert(!wsa_host_filesystem("overlay"));
	assert(!wsa_host_filesystem("tmpfs"));
	assert(!wsa_host_filesystem("ext4"));
	checks += 7;
	printf("WSA mount guard: %d checks passed\n", checks);
	return 0;
}
