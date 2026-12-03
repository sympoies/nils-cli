/* Count only successful opens and reads of the synthetic transcript files in
 * the spawned agent-session process. Never record paths or file contents. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static _Atomic unsigned char transcript_fd[65536];
static _Atomic unsigned long opens, reads, bytes;

static int track_open(const char *path, int fd) {
    if (fd < 0 || fd >= (int)sizeof(transcript_fd)) return fd;
    const char *root = getenv("AGENT_SESSION_FIXTURE_HISTORY_ROOT");
    size_t len = strlen(path);
    int matches = root && !strncmp(path, root, strlen(root))
        && len >= 6 && !strcmp(path + len - 6, ".jsonl");
    atomic_store(&transcript_fd[fd], matches);
    if (matches) atomic_fetch_add(&opens, 1);
    return fd;
}

static ssize_t track_read(int fd, ssize_t result) {
    if (fd >= 0 && fd < (int)sizeof(transcript_fd) && atomic_load(&transcript_fd[fd])) {
        atomic_fetch_add(&reads, 1);
        if (result > 0) atomic_fetch_add(&bytes, result);
    }
    return result;
}

static void untrack(int fd) {
    if (fd >= 0 && fd < (int)sizeof(transcript_fd)) atomic_store(&transcript_fd[fd], 0);
}

#ifdef __APPLE__
#define WRAPPER(name) count_##name
#define REAL(name) name
#else
#define WRAPPER(name) name
#define REAL(name) real_##name
#endif

#define WRAP_OPEN(name) \
int WRAPPER(name)(const char *path, int flags, ...) { \
    mode_t mode = 0; \
    if (flags & O_CREAT) { \
        va_list args; va_start(args, flags); mode = va_arg(args, int); va_end(args); \
    } \
    RESOLVE_OPEN(name); \
    return track_open(path, REAL(name)(path, flags, mode)); \
}

#ifdef __APPLE__
#define RESOLVE_OPEN(name)
#else
#define RESOLVE_OPEN(name) int (*REAL(name))(const char *, int, ...) = dlsym(RTLD_NEXT, #name)
#endif
WRAP_OPEN(open)

#ifdef __APPLE__
static ssize_t count_read(int fd, void *ptr, size_t len) {
    return track_read(fd, read(fd, ptr, len));
}

static ssize_t count_pread(int fd, void *ptr, size_t len, off_t offset) {
    return track_read(fd, pread(fd, ptr, len, offset));
}

static int count_close(int fd) {
    untrack(fd);
    return close(fd);
}

#define INTERPOSE(name) \
    __attribute__((used)) static const struct { const void *replacement, *original; } \
    entry_##name __attribute__((section("__DATA,__interpose"))) = { count_##name, name }

INTERPOSE(open);
INTERPOSE(read);
INTERPOSE(pread);
INTERPOSE(close);
#else
WRAP_OPEN(open64)

ssize_t read(int fd, void *ptr, size_t len) {
    ssize_t (*real_read)(int, void *, size_t) = dlsym(RTLD_NEXT, "read");
    return track_read(fd, real_read(fd, ptr, len));
}

#define WRAP_PREAD(name, offset_type) \
ssize_t name(int fd, void *ptr, size_t len, offset_type offset) { \
    ssize_t (*real_pread)(int, void *, size_t, offset_type) = dlsym(RTLD_NEXT, #name); \
    return track_read(fd, real_pread(fd, ptr, len, offset)); \
}
WRAP_PREAD(pread, off_t)
WRAP_PREAD(pread64, off64_t)

int close(int fd) {
    int (*real_close)(int) = dlsym(RTLD_NEXT, "close");
    untrack(fd);
    return real_close(fd);
}
#endif

__attribute__((destructor)) static void report(void) {
    fprintf(stderr, "fixture-transcript-io %lu %lu %lu\n", opens, reads, bytes);
}
