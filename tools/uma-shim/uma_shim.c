// SPDX-License-Identifier: GPL-3.0-or-later
//
// A Linux-side shim for `VICTORY_UMA` under Wine on an AMD APU: loaded with
// LD_PRELOAD into the game's process and into wineserver, it lets the
// card's driver take the pages of a Wine section (the title's page pool)
// as its own memory, so that the card reads and writes them in place.
//
// Why it is needed. Wine backs a section with a memfd made by wineserver
// (`memfd_create("wine-mapping", MFD_EXEC)`) and maps its views shared.
// vkd3d-proton's OpenExistingHeapFromAddress imports host memory through
// VK_EXT_external_memory_host, which RADV turns into the kernel's
// DRM_AMDGPU_GEM_USERPTR. Mesa always asks for that with
// AMDGPU_GEM_USERPTR_ANONONLY, and the kernel then answers EPERM for any
// range that holds a file-backed mapping; vkd3d-proton falls back to a
// heap of its own with a copy of the bytes, and the card never sees the
// title's pages (userptr_probe.c shows the kernel's answers).
//
// What it does, when that request is turned down with EPERM:
//
// 1. `udmabuf` (the default): the range is shared mappings of memfds. The
//    shim wraps those pages of the memfds, in the order the range shows
//    them, in one dma-buf (/dev/udmabuf), imports it into the driver
//    (PRIME) and hands Mesa the handle in place of the userptr one. So the
//    range may be views of a section mapped out of order, as the title
//    maps its page pool, and reserved space with nothing mapped between
//    them (the card sees zeroes of the shim's there). The pages are pinned
//    once; the kernel does not walk them again at every submission, as it
//    does for userptr memory (about 1.8 ms a GiB a submission). The
//    dma-buf holds pages, not mappings: views may be unmapped, protected
//    or mapped anew afterwards, and it still shows the pages it was made
//    of. For this the memfd must allow seals (udmabuf wants
//    F_SEAL_SHRINK): in wineserver the shim adds MFD_ALLOW_SEALING to
//    "wine-mapping" memfds. To have the memfds' descriptors at hand, it
//    keeps a duplicate of the last few sealable memfds the process mapped
//    shared (Wine closes its own), the big ones for good.
// 2. `userptr` (and the fallback of 1): the same request again without the
//    anonymous-only flag, which the kernel takes.
//
// Everything else passes through untouched. `VICTORY_UMA_SHIM` picks:
// `udmabuf` (default), `userptr`, `off`.
//
// What it did is counted in a small file of its own,
// /dev/shm/victory-uma-shim-<pid> (see `stats` below): the runtime reads
// it to tell which way each heap opened from an address went
// (`victory-gpu`'s `inplace/shim.rs`). Kept memfds that nothing in
// the process maps any more are let go when a new one is kept, so that a
// section the title (or the in-place probe) freed gives its pages back.
//
// Only old glibc symbols are used (the game runs in a container with a
// libc of its own), and plain system calls otherwise.
//
// Build: cc -O2 -shared -fPIC -o libvictory_uma_shim.so uma_shim.c
// Use:   LD_PRELOAD=/path/to/libvictory_uma_shim.so  (64-bit processes)

#define _GNU_SOURCE
#include <errno.h>
#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <unistd.h>

// From the kernel's headers (uapi), spelled out so that none is needed.
#define USERPTR_REQUEST 0xC0186451ul  // DRM_IOCTL_AMDGPU_GEM_USERPTR
#define USERPTR_ANONONLY (1u << 1)
#define VERSION_REQUEST 0xC0406400ul  // DRM_IOCTL_VERSION
#define PRIME_FD_TO_HANDLE 0xC00C642Eul
#define UDMABUF_CREATE_LIST 0x40087543ul
#define UDMABUF_CLOEXEC 1u
#define K_O_RDWR 02
#define K_O_CLOEXEC 02000000
#define K_MAP_SHARED 0x01
#define K_F_DUPFD_CLOEXEC 1030
#define K_F_ADD_SEALS 1033
#define K_F_GET_SEALS 1034
#define K_F_SEAL_SEAL 1
#define K_F_SEAL_SHRINK 2
#define K_MFD_ALLOW_SEALING 2u
#define K_MFD_HUGETLB 4u

struct userptr {
    uint64_t addr, size;
    uint32_t flags, handle;
};
struct drm_version {
    int major, minor, patch;
    size_t name_len;
    char *name;
    size_t date_len;
    char *date;
    size_t desc_len;
    char *desc;
};
struct prime_handle {
    uint32_t handle, flags;
    int32_t fd;
};
struct udmabuf_create {
    uint32_t memfd, flags;
    uint64_t offset, size;
};
// The kernel's `struct stat` on x86-64, as far as needed.
struct kstat {
    uint64_t dev, ino, nlink;
    uint32_t mode, uid, gid, pad;
    uint64_t rdev;
    int64_t size, blksize, blocks;
    uint64_t times[6];
    int64_t unused[3];
};

enum { OFF, USERPTR, UDMABUF };

static int mode(void) {
    static int known = -1;
    if (known < 0) {
        const char *v = getenv("VICTORY_UMA_SHIM");
        known = !v || !*v || !strcmp(v, "udmabuf") ? UDMABUF : !strcmp(v, "userptr") ? USERPTR : OFF;
    }
    return known;
}

static void say(const char *text) {
    static const char name[] = "victory-uma-shim: ";
    syscall(SYS_write, 2, name, sizeof name - 1);
    syscall(SYS_write, 2, text, strlen(text));
    syscall(SYS_write, 2, "\n", 1);
}

// The last sealable memfds mapped shared: inode and a descriptor of ours.
#define KEPT 16
static struct {
    uint64_t ino, gen;
    int fd, big;
} kept[KEPT];
static int kept_next;
static volatile int kept_lock;
// Bumped whenever a kept memfd is mapped again (a sweep leaves those alone).
static uint64_t kept_gen;

// The counters, on a page of a small file of their own,
// /dev/shm/victory-uma-shim-<pid> (the process's Linux pid): 0 the magic,
// 1 the version, then counts and bytes of the requests taken as asked
// (anonymous memory: 2, 3), as a dma-buf (4, 5, and 6 its pieces), as
// userptr without the anonymous-only flag (7, 8); 9 requests no way took;
// 10 kept memfds let go because nothing maps them any more; 11 the pid.
//
// The runtime reads the file with plain file reads, never this memory in
// place: under Wine a file is opened by wineserver, so `/proc/self/...`
// from the Windows side is wineserver's, not the game's (that is why the
// counters page of version 1, found in /proc/self/maps, named an address
// with nothing mapped in the game), and the runtime asks Wine for its
// Linux pid (ProcessWineUnixPid) to name the file. The constructor only
// makes the file (so that the runtime sees the shim is loaded); the page
// is mapped at the first count, once Wine has laid out the address space.
// Version 2. Files of processes that are gone are removed by the next
// constructor; a process removes its own at exit.
#define STATS_MAGIC 0x54415453414d5556ull  // "VUMASTAT"
#define STATS_VERSION 2
#define STATS_WORDS 12
#define K_O_CREAT 0100
#define K_O_TRUNC 01000
#define K_O_NOFOLLOW 0400000
static const char stats_dir[] = "/dev/shm/";
static const char stats_prefix[] = "victory-uma-shim-";
static volatile uint64_t *stats;
static int stats_fd = -1, stats_pid;
static volatile int stats_state;  // 0 not mapped, 1 being mapped, 2 settled
static char stats_path[64];

// "/dev/shm/victory-uma-shim-<pid>" into `out` (64 bytes).
static void stats_name(char *out, int pid) {
    char digits[16];
    int n = 0;
    do digits[n++] = (char)('0' + pid % 10); while ((pid /= 10) > 0 && n < 15);
    size_t at = 0;
    memcpy(out, stats_dir, sizeof stats_dir - 1), at += sizeof stats_dir - 1;
    memcpy(out + at, stats_prefix, sizeof stats_prefix - 1), at += sizeof stats_prefix - 1;
    while (n > 0) out[at++] = digits[--n];
    out[at] = 0;
}

// Removes the counters files of processes that are gone.
static void sweep_stats(void) {
    char path[64];
    int dir = (int)syscall(SYS_open, stats_dir, 0 /* O_RDONLY */ | 0200000 /* O_DIRECTORY */ | K_O_CLOEXEC);
    if (dir < 0) return;
    char buf[4096];
    long got;
    while ((got = syscall(SYS_getdents64, dir, buf, sizeof buf)) > 0) {
        for (long off = 0; off < got;) {
            // struct linux_dirent64: ino (8), off (8), reclen (2), type (1), name
            unsigned short reclen;
            memcpy(&reclen, buf + off + 16, sizeof reclen);
            const char *name = buf + off + 19;
            off += reclen;
            if (strncmp(name, stats_prefix, sizeof stats_prefix - 1)) continue;
            const char *d = name + sizeof stats_prefix - 1;
            long pid = 0;
            while (*d >= '0' && *d <= '9' && pid < 1L << 30) pid = pid * 10 + (*d++ - '0');
            if (*d || pid <= 0) continue;
            if (syscall(SYS_kill, (int)pid, 0) == 0 || errno != ESRCH) continue;
            stats_name(path, (int)pid);
            syscall(SYS_unlink, path);
        }
    }
    syscall(SYS_close, dir);
}

__attribute__((constructor)) static void make_stats(void) {
    if (mode() == OFF) return;
    int saved = errno;
    sweep_stats();
    stats_pid = (int)syscall(SYS_getpid);
    stats_name(stats_path, stats_pid);
    // O_TRUNC: an earlier image of this process (Wine's preloader, before
    // an exec) or an earlier process with this pid left one
    int fd = (int)syscall(SYS_open, stats_path, K_O_RDWR | K_O_CREAT | K_O_TRUNC | K_O_CLOEXEC | K_O_NOFOLLOW, 0600);
    if (fd >= 0) {
        uint64_t head[STATS_WORDS] = {0};
        head[0] = STATS_MAGIC;
        head[1] = STATS_VERSION;
        head[11] = (uint64_t)stats_pid;
        if (syscall(SYS_ftruncate, fd, 4096) == 0 && syscall(SYS_pwrite64, fd, head, sizeof head, 0) == (long)sizeof head) {
            stats_fd = fd;
        } else {
            syscall(SYS_close, fd);
            syscall(SYS_unlink, stats_path);
        }
    }
    errno = saved;
}

__attribute__((destructor)) static void drop_stats(void) {
    // not in a child forked without an exec: the file is its parent's
    if (stats_fd >= 0 && syscall(SYS_getpid) == stats_pid) syscall(SYS_unlink, stats_path);
}

// The counters page, mapped at the first count; NULL without one.
static volatile uint64_t *stats_page(void) {
    if (stats_state == 2) return stats;
    if (stats_fd < 0) return NULL;
    if (__sync_bool_compare_and_swap(&stats_state, 0, 1)) {
        // the system call itself: the mapping is ours, not one to keep
        void *at = (void *)syscall(SYS_mmap, NULL, 4096, 3 /* PROT_READ | PROT_WRITE */, K_MAP_SHARED, stats_fd, 0);
        if (at != (void *)-1) stats = at;
        else say("the counters file could not be mapped: nothing counted");
        __sync_synchronize();
        stats_state = 2;
    } else {
        while (stats_state != 2) syscall(SYS_sched_yield);
    }
    return stats;
}

static void tally(int at, uint64_t n) {
    int saved = errno;
    volatile uint64_t *page = stats_page();
    if (page) __sync_fetch_and_add(&page[at], n);
    errno = saved;
}

static void lock(void) {
    while (__sync_lock_test_and_set(&kept_lock, 1)) syscall(SYS_sched_yield);
}
static void unlock(void) { __sync_lock_release(&kept_lock); }

static void sweep(void);

static void keep(int fd) {
    struct kstat st;
    if (syscall(SYS_fstat, fd, &st) != 0 || (st.mode & 0170000) != 0100000 || st.nlink != 0) return;
    lock();
    for (int i = 0; i < KEPT; i++) {
        if (kept[i].fd > 0 && kept[i].ino == st.ino) {
            kept[i].gen = ++kept_gen;
            unlock();
            return;
        }
    }
    unlock();
    long seals = syscall(SYS_fcntl, fd, K_F_GET_SEALS);
    if (seals < 0 || (seals & K_F_SEAL_SEAL)) return;  // not a memfd, or one that takes no seal
    // a new one: first let go of those nothing maps any more
    sweep();
    long mine = syscall(SYS_fcntl, fd, K_F_DUPFD_CLOEXEC, 64);
    if (mine < 0) return;
    // a big one (the title's page pool) is not given up for a small one
    int big = st.size >= (64ll << 20), at = -1;
    lock();
    for (int tries = 0; tries < KEPT && at < 0; tries++) {
        int i = kept_next;
        kept_next = (kept_next + 1) % KEPT;
        if (kept[i].fd <= 0 || !kept[i].big || big) at = i;
    }
    int old = at < 0 ? (int)mine : kept[at].fd;
    if (at >= 0) {
        kept[at].ino = st.ino;
        kept[at].fd = (int)mine;
        kept[at].big = big;
        kept[at].gen = ++kept_gen;
    }
    unlock();
    if (old > 0) syscall(SYS_close, old);
}

// A descriptor of ours for the kept memfd with this inode (the caller closes it), or -1.
static int kept_for(uint64_t ino) {
    int fd = -1;
    lock();
    for (int i = 0; i < KEPT; i++) {
        if (kept[i].fd > 0 && kept[i].ino == ino) fd = (int)syscall(SYS_fcntl, kept[i].fd, K_F_DUPFD_CLOEXEC, 64);
    }
    unlock();
    return fd;
}

static uint64_t hex(const char **p) {
    uint64_t v = 0;
    for (;; (*p)++) {
        char c = **p;
        if (c >= '0' && c <= '9') v = v << 4 | (uint64_t)(c - '0');
        else if (c >= 'a' && c <= 'f') v = v << 4 | (uint64_t)(c - 'a' + 10);
        else return v;
    }
}

// Lets go of the kept memfds that no shared mapping of the process shows any
// more (the section was freed, or none of its views is mapped now: a view
// mapped later keeps it again). Their pages go back once nothing else holds
// them (a dma-buf made of them does, until the driver lets it go).
static void sweep(void) {
    static const char path[] = "/proc/self/maps";
    static char buf[65536 + 1];
    static volatile int sweeping;
    if (__sync_lock_test_and_set(&sweeping, 1)) return;
    uint64_t inos[KEPT], since;
    int alive[KEPT], any = 0;
    lock();
    since = kept_gen;
    for (int i = 0; i < KEPT; i++) {
        inos[i] = kept[i].fd > 0 ? kept[i].ino : 0;
        alive[i] = 0;
        any |= inos[i] != 0;
    }
    unlock();
    int fd = any ? (int)syscall(SYS_open, path, K_O_CLOEXEC) : -1;
    int whole = 0;
    if (fd >= 0) {
        size_t have = 0;
        for (;;) {
            long n = syscall(SYS_read, fd, buf + have, sizeof buf - 1 - have);
            if (n < 0) break;
            if (n == 0) {
                whole = 1;
                break;
            }
            have += (size_t)n;
            buf[have] = 0;
            char *line = buf;
            for (char *nl; (nl = memchr(line, '\n', have - (size_t)(line - buf))); line = nl + 1) {
                *nl = 0;
                const char *p = line;
                hex(&p);
                if (*p++ != '-') continue;
                hex(&p);
                if (*p != ' ') continue;
                const char *perms = p + 1;
                if (strlen(perms) < 5 || perms[3] != 's') continue;
                p += 6;
                hex(&p);  // offset
                while (*p == ' ') p++;
                hex(&p);  // device
                if (*p == ':') p++;
                hex(&p);
                while (*p == ' ') p++;
                uint64_t inode = 0;
                for (; *p >= '0' && *p <= '9'; p++) inode = inode * 10 + (uint64_t)(*p - '0');
                for (int i = 0; i < KEPT; i++) {
                    if (inos[i] && inos[i] == inode) alive[i] = 1;
                }
            }
            have -= (size_t)(line - buf);
            memmove(buf, line, have);
            if (have == sizeof buf - 1) break;  // a line longer than the buffer
        }
        syscall(SYS_close, fd);
    }
    int gone[KEPT], n = 0;
    if (whole) {
        lock();
        for (int i = 0; i < KEPT; i++) {
            if (inos[i] && !alive[i] && kept[i].fd > 0 && kept[i].ino == inos[i] && kept[i].gen <= since) {
                gone[n++] = kept[i].fd;
                kept[i].fd = 0;
                kept[i].ino = 0;
            }
        }
        unlock();
    }
    for (int i = 0; i < n; i++) syscall(SYS_close, gone[i]);
    if (n) tally(10, (uint64_t)n);
    __sync_lock_release(&sweeping);
}

// What lies behind `[addr, addr + size)`, from /proc/self/maps, as the pieces a dma-buf is
// made of: shared mappings of files (inode and offset; neighbours that continue each other
// are one piece) and holes (inode 0: reserved address space with no access, as Wine keeps
// where the title mapped nothing). Anything else there, or more than ITEMS pieces: 0.
#define ITEMS 1024
static struct piece {
    uint64_t ino, offset, size;
} pieces[ITEMS];
static volatile int pieces_lock;

static int layout(uint64_t addr, uint64_t size) {
    static const char path[] = "/proc/self/maps";
    static char buf[65536 + 1];
    int fd = (int)syscall(SYS_open, path, K_O_CLOEXEC);
    if (fd < 0) return 0;
    size_t have = 0;
    uint64_t reached = addr, end = addr + size;
    int count = 0, ok = 0, done = 0;
    while (!done) {
        long n = syscall(SYS_read, fd, buf + have, sizeof buf - 1 - have);
        if (n <= 0) break;
        have += (size_t)n;
        buf[have] = 0;
        char *line = buf;
        for (char *nl; (nl = memchr(line, '\n', have - (size_t)(line - buf))); line = nl + 1) {
            *nl = 0;
            const char *p = line;
            uint64_t from = hex(&p);
            if (*p++ != '-') continue;
            uint64_t to = hex(&p);
            if (to <= reached) continue;
            if (from > reached || *p != ' ') { done = 1; break; }  // nothing mapped there
            const char *perms = p + 1;
            p += 6;
            uint64_t off = hex(&p);
            while (*p == ' ') p++;
            hex(&p);
            if (*p == ':') p++;
            hex(&p);
            while (*p == ' ') p++;
            uint64_t inode = 0;
            for (; *p >= '0' && *p <= '9'; p++) inode = inode * 10 + (uint64_t)(*p - '0');
            struct piece piece = {0, 0, (to < end ? to : end) - reached};
            if (perms[3] == 's' && inode != 0) {
                piece.ino = inode;
                piece.offset = off + (reached - from);
            } else if (perms[0] != '-' || perms[1] != '-' || perms[2] != '-' || inode != 0) {
                done = 1;  // private memory, or a file mapped privately: not ours to wrap
                break;
            }
            struct piece *last = count ? &pieces[count - 1] : NULL;
            if (last && last->ino == piece.ino && (piece.ino == 0 || last->offset + last->size == piece.offset)) {
                last->size += piece.size;
            } else if (count < ITEMS) {
                pieces[count++] = piece;
            } else {
                done = 1;
                break;
            }
            reached += piece.size;
            if (reached >= end) { ok = 1; done = 1; break; }
        }
        have -= (size_t)(line - buf);
        memmove(buf, line, have);
        if (have == sizeof buf - 1) break;  // a line longer than the buffer
    }
    syscall(SYS_close, fd);
    return ok ? count : 0;
}

// A memfd of zeroes for the holes, `size` bytes or more (every hole shows its start).
#define HOLE_MOST (256ull << 20)
static int hole_fd(uint64_t size) {
    static const char name[] = "victory-uma-hole";
    static int fd = -1;
    static uint64_t has;
    if (size > HOLE_MOST) return -1;
    if (fd < 0) fd = (int)syscall(SYS_memfd_create, name, 1u /* MFD_CLOEXEC */ | K_MFD_ALLOW_SEALING);
    if (fd >= 0 && has < size) {
        if (syscall(SYS_ftruncate, fd, size) != 0) return -1;
        has = size;
    }
    return fd;
}

static int is_amdgpu(int fd) {
    char name[16] = {0};
    struct drm_version v = {0};
    v.name = name;
    v.name_len = sizeof name - 1;
    return syscall(SYS_ioctl, fd, VERSION_REQUEST, &v) == 0 && !strcmp(name, "amdgpu");
}

// The range's pages as a dma-buf, imported into the driver: 0 and the handle, or -1.
static int through_udmabuf(int drm, struct userptr *u) {
    static const char device[] = "/dev/udmabuf";
    static int told;
    static struct {
        uint32_t flags, count;
        struct {
            uint32_t memfd, pad;
            uint64_t offset, size;
        } list[ITEMS];
    } req;
    int fds[KEPT], r = -1, ud = -1, buf = -1;
    uint64_t inos[KEPT];
    int held = 0, files = 0;
    while (__sync_lock_test_and_set(&pieces_lock, 1)) syscall(SYS_sched_yield);
    int count = layout(u->addr, u->size);
    for (int i = 0; i < count; i++) {
        int memfd = -1;
        if (pieces[i].ino == 0) {
            memfd = hole_fd(pieces[i].size);
        } else {
            files++;
            for (int k = 0; k < held; k++) {
                if (inos[k] == pieces[i].ino) memfd = fds[k];
            }
            if (memfd < 0 && held < KEPT && (memfd = kept_for(pieces[i].ino)) >= 0) {
                inos[held] = pieces[i].ino;
                fds[held++] = memfd;
                syscall(SYS_fcntl, memfd, K_F_ADD_SEALS, K_F_SEAL_SHRINK);
            }
            if (memfd < 0 && !(told & 1)) {
                say("no sealable memfd kept for the memory asked for (is the shim loaded in wineserver?): userptr instead");
                told |= 1;
            }
        }
        if (memfd < 0) {
            count = 0;
            break;
        }
        if (pieces[i].ino == 0) syscall(SYS_fcntl, memfd, K_F_ADD_SEALS, K_F_SEAL_SHRINK);
        req.list[i].memfd = (uint32_t)memfd;
        req.list[i].pad = 0;
        req.list[i].offset = pieces[i].offset;
        req.list[i].size = pieces[i].size;
    }
    if (count > 0 && files > 0) {
        req.flags = UDMABUF_CLOEXEC;
        req.count = (uint32_t)count;
        ud = (int)syscall(SYS_open, device, K_O_RDWR | K_O_CLOEXEC);
        if (ud >= 0) {
            buf = (int)syscall(SYS_ioctl, ud, UDMABUF_CREATE_LIST, &req);
            if (buf >= 0) {
                struct prime_handle p = {0, 0, buf};
                if (syscall(SYS_ioctl, drm, PRIME_FD_TO_HANDLE, &p) == 0) {
                    u->handle = p.handle;
                    r = 0;
                    tally(6, (uint64_t)count);
                    if (!(told & 8)) say("a section's pages go to the card as a dma-buf (udmabuf), in place");
                    told |= 8;
                    if (count > 1 && !(told & 16)) {
                        say("views out of order go to the card as one dma-buf of their pages, in the title's order");
                        told |= 16;
                    }
                } else if (!(told & 2)) {
                    say("the driver did not import the dma-buf: userptr instead");
                    told |= 2;
                }
                syscall(SYS_close, buf);
            } else if (!(told & 4)) {
                say("udmabuf did not take the memfd: userptr instead");
                told |= 4;
            }
            syscall(SYS_close, ud);
        } else if (!(told & 4)) {
            say("/dev/udmabuf cannot be opened: userptr instead");
            told |= 4;
        }
    }
    __sync_lock_release(&pieces_lock);
    for (int k = 0; k < held; k++) syscall(SYS_close, fds[k]);
    return r;
}

int ioctl(int fd, unsigned long request, ...) {
    va_list args;
    va_start(args, request);
    void *arg = va_arg(args, void *);
    va_end(args);
    if ((request & 0xfffffffful) == USERPTR_REQUEST && arg && mode() != OFF) {
        struct userptr *u = arg;
        if (u->flags & USERPTR_ANONONLY) {
            // as asked first: anonymous memory goes the way it always did
            long r = syscall(SYS_ioctl, fd, request, arg);
            if (r == 0) {
                tally(2, 1);
                tally(3, u->size);
                return 0;
            }
            if (errno != EPERM || !is_amdgpu(fd)) return (int)r;
            if (mode() == UDMABUF && through_udmabuf(fd, u) == 0) {
                tally(4, 1);
                tally(5, u->size);
                return 0;
            }
            u->flags &= ~USERPTR_ANONONLY;
            r = syscall(SYS_ioctl, fd, request, arg);
            int saved = errno;
            u->flags |= USERPTR_ANONONLY;
            if (r == 0) {
                tally(7, 1);
                tally(8, u->size);
            } else {
                tally(9, 1);
            }
            errno = saved;
            return (int)r;
        }
    }
    return (int)syscall(SYS_ioctl, fd, request, arg);
}

static void *map(void *addr, size_t len, int prot, int flags, int fd, long offset) {
    void *at = (void *)syscall(SYS_mmap, addr, len, prot, flags, fd, offset);
    if (at != (void *)-1 && fd >= 0 && (flags & K_MAP_SHARED) && mode() == UDMABUF) {
        int saved = errno;
        keep(fd);
        errno = saved;
    }
    return at;
}

void *mmap(void *addr, size_t len, int prot, int flags, int fd, long offset) { return map(addr, len, prot, flags, fd, offset); }
void *mmap64(void *addr, size_t len, int prot, int flags, int fd, long offset) { return map(addr, len, prot, flags, fd, offset); }

// In wineserver: a section's memfd is made to take seals (udmabuf asks for F_SEAL_SHRINK).
int memfd_create(const char *name, unsigned int flags) {
    if (mode() == UDMABUF && name && !strcmp(name, "wine-mapping") && !(flags & K_MFD_HUGETLB)) flags |= K_MFD_ALLOW_SEALING;
    return (int)syscall(SYS_memfd_create, name, flags);
}
