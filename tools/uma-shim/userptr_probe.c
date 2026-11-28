// SPDX-License-Identifier: GPL-3.0-or-later
//
// Tries amdgpu's userptr ioctl on several kinds of mappings.
#define _GNU_SOURCE
#include <stdio.h>
#include <stdint.h>
#include <string.h>
#include <errno.h>
#include <fcntl.h>
#include <unistd.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/syscall.h>

struct userptr { uint64_t addr, size; uint32_t flags, handle; };
struct gem_close { uint32_t handle, pad; };
#define IOC_USERPTR _IOWR('d', 0x40 + 0x11, struct userptr)
#define IOC_CLOSE _IOW('d', 0x09, struct gem_close)
#define RO 1
#define ANON 2
#define VALIDATE 4
#define REGISTER 8

static int fd;
static void try(const char *what, void *at, size_t len, uint32_t flags) {
    struct userptr u = { (uint64_t)at, len, flags, 0 };
    int r = ioctl(fd, IOC_USERPTR, &u);
    printf("%-58s flags %2u: %s\n", what, flags, r ? strerror(errno) : "ok");
    if (!r) { struct gem_close c = { u.handle, 0 }; ioctl(fd, IOC_CLOSE, &c); }
}

int main(int argc, char **argv) {
    fd = open(argc > 1 ? argv[1] : "/dev/dri/renderD128", O_RDWR);
    if (fd < 0) { perror("render node"); return 1; }
    size_t n = 32 << 16, k = 1 << 16;
    uint32_t libdrm = ANON | VALIDATE | REGISTER, plain = VALIDATE | REGISTER;
    void *anon = mmap(0, n, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    memset(anon, 1, n);
    try("private anonymous", anon, n, libdrm);
    int m = syscall(SYS_memfd_create, "probe", 0);
    ftruncate(m, n);
    void *sh = mmap(0, n, PROT_READ | PROT_WRITE, MAP_SHARED, m, 0);
    memset(sh, 2, n);
    try("memfd, shared", sh, n, libdrm);
    try("memfd, shared", sh, n, plain);
    void *pv = mmap(0, n, PROT_READ | PROT_WRITE, MAP_PRIVATE, m, 0);
    try("memfd, private", pv, n, libdrm);
    try("memfd, private", pv, n, plain);
    void *sa = mmap(0, n, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    try("shared anonymous", sa, n, libdrm);
    try("shared anonymous", sa, n, plain);
    // one anonymous page, then the memfd
    char *mix = mmap(0, k + n, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    mmap(mix + k, n, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_FIXED, m, 0);
    mix[0] = 1;
    try("anonymous page then memfd shared", mix, k + n, libdrm);
    try("anonymous page then memfd shared", mix, k + n, plain);
    // a file in /tmp or the given directory
    char path[512]; snprintf(path, sizeof path, "%s/uptr-probe-XXXXXX", argc > 2 ? argv[2] : "/tmp");
    int f = mkstemp(path);
    if (f >= 0) {
        unlink(path); ftruncate(f, n);
        void *fm = mmap(0, n, PROT_READ | PROT_WRITE, MAP_SHARED, f, 0);
        try("file, shared", fm, n, libdrm);
        try("file, shared", fm, n, plain);
        char *mixf = mmap(0, k + n, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        mmap(mixf + k, n, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_FIXED, f, 0);
        mixf[0] = 1;
        try("anonymous page then file shared", mixf, k + n, libdrm);
    }
    return 0;
}
