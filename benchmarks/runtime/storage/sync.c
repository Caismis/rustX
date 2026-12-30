#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#include <unistd.h>

static int (*sync_file)(int);
static int (*sync_data)(int);

__attribute__((constructor)) static void resolve(void) {
    sync_file = dlsym(RTLD_NEXT, "fsync");
    sync_data = dlsym(RTLD_NEXT, "fdatasync");
    if (!sync_file || !sync_data)
        abort();
}

static int measure(int fd, const char *op, int (*call)(int)) {
    struct timespec start;
    if (clock_gettime(CLOCK_REALTIME, &start))
        abort();
    int result = call(fd);
    int error = errno;
    if (dprintf(9, "%ld%09ld %s %d %d\n", start.tv_sec, start.tv_nsec, op, fd, result) < 0)
        abort();
    errno = error;
    return result;
}

int fsync(int fd) {
    return measure(fd, "fsync", sync_file);
}

int fdatasync(int fd) {
    return measure(fd, "fdatasync", sync_data);
}
