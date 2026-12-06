/* J986_r53_001
 *
 * dmesg - print the kernel log (PLAN/032 Q3, D4 a).
 *
 * The log is readable only from an admin login: root, or a member of `wheel`. Sora gives such
 * a login's shell a kernel-log channel that every command it starts inherits, and libc's
 * klogctl(2) reads through it. Anyone else gets EPERM, and dmesg says so in util-linux's words.
 *
 * Only the plain read is offered: `dmesg` prints the whole log, oldest line first. Changing
 * the console level, clearing the log and the serial sink stay with Sora's own `dmesg`
 * (kumoza). Built with scripts/kumo-cc.sh like kilo; installed as /bin/dmesg. -- TEAL
 */
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/klog.h>
#include <unistd.h>

/* klogctl(2) actions, named as util-linux's dmesg names them. */
enum {
    SYSLOG_ACTION_READ_ALL = 3,
    SYSLOG_ACTION_SIZE_BUFFER = 10,
};

static int write_all(const char *buf, size_t len)
{
    while (len > 0) {
        ssize_t n = write(STDOUT_FILENO, buf, len);
        if (n < 0) {
            if (errno == EINTR)
                continue;
            return -1;
        }
        buf += n;
        len -= (size_t)n;
    }
    return 0;
}

int main(int argc, char **argv)
{
    if (argc > 1) {
        if (strcmp(argv[1], "-h") == 0 || strcmp(argv[1], "--help") == 0) {
            printf("Usage: dmesg\nPrint the kernel log (admin logins only).\n");
            return 0;
        }
        fprintf(stderr, "dmesg: unrecognized option '%s'\nUsage: dmesg\n", argv[1]);
        return 1;
    }
    int size = klogctl(SYSLOG_ACTION_SIZE_BUFFER, NULL, 0);
    if (size < 0) {
        fprintf(stderr, "dmesg: read kernel buffer failed: %s\n", strerror(errno));
        return 1;
    }
    char *buf = malloc(size > 0 ? (size_t)size : 1);
    if (buf == NULL) {
        fprintf(stderr, "dmesg: out of memory\n");
        return 1;
    }
    int len = klogctl(SYSLOG_ACTION_READ_ALL, buf, size);
    if (len < 0) {
        fprintf(stderr, "dmesg: read kernel buffer failed: %s\n", strerror(errno));
        free(buf);
        return 1;
    }
    /* The kernel starts a wrapped log at its first whole line, so the snapshot is all lines. */
    char *start = buf;
    size_t out = (size_t)len;
    int status = write_all(start, out) == 0 ? 0 : 1;
    if (status == 0 && out > 0 && start[out - 1] != '\n')
        status = write_all("\n", 1) == 0 ? 0 : 1;
    if (status != 0)
        fprintf(stderr, "dmesg: write error: %s\n", strerror(errno));
    free(buf);
    return status;
}
