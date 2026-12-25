/* Fixture-only LD_PRELOAD shim: storage on which every sync takes 200 ms,
 * longer than the time a hook gives the archive. A new file whose path
 * contains SLOW_NEW_FILES_IN takes that long too. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static int slow_sync(void) {
    usleep(200000);
    return 0;
}

int fsync(int fd) { (void)fd; return slow_sync(); }
int fdatasync(int fd) { (void)fd; return slow_sync(); }

int open64(const char *path, int flags, ...) {
    va_list args;
    va_start(args, flags);
    mode_t mode = flags & O_CREAT ? va_arg(args, mode_t) : 0;
    va_end(args);
    const char *slow = getenv("SLOW_NEW_FILES_IN");
    if (flags & O_CREAT && slow && strstr(path, slow))
        usleep(200000);
    int (*next)(const char *, int, ...) = dlsym(RTLD_NEXT, "open64");
    return next(path, flags, mode);
}
