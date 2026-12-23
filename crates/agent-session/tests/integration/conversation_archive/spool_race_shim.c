/* Fixture-only LD_PRELOAD shim: two other writers of one spooled row.
 * The first stores and removes the row SPOOL_STORED just before it releases
 * the lock. The second saves the row in the file SPOOL_LATER when it finds
 * that the path is free, right after this process has seen the same. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

int flock(int fd, int operation) {
    const char *stored = getenv("SPOOL_STORED");
    static int done;
    if (stored && !done++)
        unlink(stored);
    int (*next)(int, int) = dlsym(RTLD_NEXT, "flock");
    return next(fd, operation);
}

int open64(const char *path, int flags, ...) {
    va_list args;
    va_start(args, flags);
    mode_t mode = flags & O_CREAT ? va_arg(args, mode_t) : 0;
    va_end(args);
    int (*next)(const char *, int, ...) = dlsym(RTLD_NEXT, "open64");
    int fd = next(path, flags, mode);
    const char *stored = getenv("SPOOL_STORED"), *later = getenv("SPOOL_LATER");
    if (fd < 0 && errno == ENOENT && stored && later && !strcmp(path, stored)) {
        rename(later, stored);
        errno = ENOENT;
    }
    return fd;
}
