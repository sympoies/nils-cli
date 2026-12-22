/* Fixture-only LD_PRELOAD shim: storage on which every sync takes 200 ms,
 * longer than the time a hook gives the archive. */
#include <unistd.h>

static int slow_sync(void) {
    usleep(200000);
    return 0;
}

int fsync(int fd) { (void)fd; return slow_sync(); }
int fdatasync(int fd) { (void)fd; return slow_sync(); }
