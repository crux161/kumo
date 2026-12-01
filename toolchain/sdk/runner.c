/* J968_r34_007: reap the actual program and report its wait status, not boot status. */
#include <errno.h>
#include <spawn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>

extern char **environ;
struct Config { char magic[8]; char token[32]; uint32_t fs; uint32_t argc; };

int main(void) {
    unsigned char bytes[4096];
    FILE *file = fopen("/RUN.CFG", "rb");
    if (!file) return 125;
    size_t size = fread(bytes, 1, sizeof(bytes), file);
    fclose(file);
    struct Config config;
    if (size < sizeof(config)) return 125;
    memcpy(&config, bytes, sizeof(config));
    if (memcmp(config.magic, "NMBRUN01", 8) || config.argc == 0 || config.argc > 16) return 125;
    char *argv[17] = {0};
    unsigned char *cursor = bytes + sizeof(config), *end = bytes + size;
    for (uint32_t i = 0; i < config.argc; ++i) {
        unsigned char *nul = memchr(cursor, 0, end - cursor);
        if (!nul) return 125;
        argv[i] = (char *)cursor;
        cursor = nul + 1;
    }
    if (config.fs) setenv("KUMO_GRANT", "fs", 1);
    else unsetenv("KUMO_GRANT");
    pid_t child;
    int result = posix_spawn(&child, "/SMOKE.ELF", NULL, NULL, argv, environ);
    int code = 125;
    if (result == 0) {
        int status;
        pid_t reaped;
        do { reaped = waitpid(child, &status, 0); } while (reaped < 0 && errno == EINTR);
        if (reaped == child) {
            if (WIFEXITED(status)) code = WEXITSTATUS(status);
            else if (WIFSIGNALED(status)) code = 128 + WTERMSIG(status);
        }
    } else {
        fprintf(stderr, "nimbus-run: spawn failed: %d\n", result);
    }
    printf("\nNIMBUS-STATUS %.32s %d\n", config.token, code);
    fflush(stdout);
    /* Nonzero child exits are ordinary results; keep Sora's launcher itself successful. */
    return 0;
}
