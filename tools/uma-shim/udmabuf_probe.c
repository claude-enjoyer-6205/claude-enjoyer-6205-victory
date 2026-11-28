// SPDX-License-Identifier: GPL-3.0-or-later
//
// udmabuf over shmem files, imported into amdgpu through PRIME.
#define _GNU_SOURCE
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <fcntl.h>
#include <unistd.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/syscall.h>

struct udmabuf_create { uint32_t memfd, flags; uint64_t offset, size; };
#define UDMABUF_CREATE _IOW('u', 0x42, struct udmabuf_create)
struct prime_handle { uint32_t handle, flags; int32_t fd; };
#define PRIME_FD_TO_HANDLE _IOWR('d', 0x2e, struct prime_handle)
struct gem_close { uint32_t handle, pad; };
#define IOC_CLOSE _IOW('d', 0x09, struct gem_close)
#ifndef F_ADD_SEALS
#define F_ADD_SEALS 1033
#define F_GET_SEALS 1034
#endif

static int drm, ud;
static void try(const char *what, int memfd, size_t n) {
    int seals = fcntl(memfd, F_GET_SEALS);
    int added = fcntl(memfd, F_ADD_SEALS, 2 /* F_SEAL_SHRINK */);
    int e1 = added ? errno : 0;
    struct udmabuf_create c = { memfd, 1 /* cloexec */, 0, n };
    int buf = ioctl(ud, UDMABUF_CREATE, &c);
    int e2 = buf < 0 ? errno : 0;
    printf("%-34s seals %#x, add shrink seal: %s, udmabuf: %s", what, seals, added ? strerror(e1) : "ok", buf < 0 ? strerror(e2) : "ok");
    if (buf >= 0) {
        struct prime_handle p = { 0, 0, buf };
        int r = ioctl(drm, PRIME_FD_TO_HANDLE, &p);
        printf(", amdgpu import: %s", r ? strerror(errno) : "ok");
        if (!r) { struct gem_close g = { p.handle, 0 }; ioctl(drm, IOC_CLOSE, &g); }
        close(buf);
    }
    printf("\n");
}

int main(int argc, char **argv) {
    drm = open("/dev/dri/renderD128", O_RDWR);
    ud = open("/dev/udmabuf", O_RDWR);
    if (drm < 0 || ud < 0) { perror("render node or /dev/udmabuf"); return 1; }
    size_t n = argc > 2 ? strtoull(argv[2], 0, 0) << 20 : 32 << 16;
    int a = syscall(SYS_memfd_create, "sealable", 2 /* MFD_ALLOW_SEALING */); ftruncate(a, n);
    try("memfd, sealing allowed", a, n);
    int b = syscall(SYS_memfd_create, "plain", 0); ftruncate(b, n);
    try("memfd, no sealing", b, n);
    char path[512];
    snprintf(path, sizeof path, "/dev/shm/udma-probe-XXXXXX"); int c = mkstemp(path);
    if (c >= 0) { unlink(path); ftruncate(c, n); try("file in /dev/shm", c, n); }
    snprintf(path, sizeof path, "%s/udma-probe-XXXXXX", argc > 1 ? argv[1] : "/tmp"); int d = mkstemp(path);
    if (d >= 0) { unlink(path); ftruncate(d, n); try(path, d, n); }
    return 0;
}
