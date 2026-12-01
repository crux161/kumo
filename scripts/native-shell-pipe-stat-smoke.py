#!/usr/bin/env python3
#J971_r37_011
"""Prove pipe type/access metadata across dup, spawn, grandchild and fd reuse."""
import argparse
import json
from pathlib import Path
import subprocess

SOURCE = r'''#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <spawn.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>
static void pipe_fd(int fd, int access) {
 struct stat st; int rc=fstat(fd,&st);
 if(rc || !S_ISFIFO(st.st_mode)) fprintf(stderr,"pipe fd=%d stat=%d mode=%o errno=%d\n",fd,rc,st.st_mode,errno);
 assert(rc==0 && S_ISFIFO(st.st_mode));
 assert((fcntl(fd,F_GETFL)&O_ACCMODE)==access);
 assert(ioctl(fd,TCGETS,&st)==-1 && errno==ENOTTY);
}
static void child(char *mode, posix_spawn_file_actions_t *actions) {
 char *argv[]={"/SMOKE.ELF",mode,NULL}; char *env[]={"KUMO_GRANT=fs",NULL};
 pid_t pid; int status; assert(posix_spawn(&pid,argv[0],actions,NULL,argv,env)==0);
 assert(waitpid(pid,&status,0)==pid && WIFEXITED(status) && WEXITSTATUS(status)==31);
}
int main(int argc,char **argv) {
 if(argc>1) {
  fprintf(stderr,"pipe metadata mode=%s\n",argv[1]);
  pipe_fd(9,O_RDONLY); pipe_fd(10,O_WRONLY);
  assert(dup2(9,15)==15); pipe_fd(15,O_RDONLY); close(15);
  int copy=fcntl(10,F_DUPFD_CLOEXEC,16); assert(copy>=16); pipe_fd(copy,O_WRONLY); close(copy);
  if(!strcmp(argv[1],"child")) child("grandchild",NULL);
  return 31;
 }
 int fds[2]; assert(pipe2(fds,O_CLOEXEC|O_NONBLOCK)==0);
 pipe_fd(fds[0],O_RDONLY); pipe_fd(fds[1],O_WRONLY);
 posix_spawn_file_actions_t a; assert(posix_spawn_file_actions_init(&a)==0);
 assert(posix_spawn_file_actions_adddup2(&a,fds[0],9)==0);
 assert(posix_spawn_file_actions_adddup2(&a,fds[1],10)==0);
 child("child",&a); posix_spawn_file_actions_destroy(&a);
 close(fds[0]); close(fds[1]);
 int fd=open("/dev/null",O_RDWR); assert(fd==fds[0]);
 struct stat st; assert(fstat(fd,&st)==0 && S_ISCHR(st.st_mode));
 assert(dup2(fd,9)==9); assert(fstat(9,&st)==0 && S_ISCHR(st.st_mode));
 close(9); close(fd);
 fd=open("/access.txt",O_CREAT|O_RDWR|O_APPEND,0600); assert(fd>=0);
 assert((fcntl(fd,F_GETFL)&O_ACCMODE)==O_RDWR); assert(fcntl(fd,F_GETFL)&O_APPEND); close(fd);
 puts("NS2 PIPE METADATA OK: direction, FIFO, ENOTTY, dup, child, grandchild, reuse");
 return 0;
}
'''


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--sdk", type=Path, required=True)
    p.add_argument("--out", type=Path, required=True)
    a = p.parse_args()
    sdk, out = a.sdk.resolve(), a.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    source, elf = out / "probe.c", out / "probe.elf"
    source.write_text(SOURCE)
    with (out / "build.log").open("w") as log:
        subprocess.run([str(sdk / "bin/nimbus-cc"), str(source), "-o", str(elf)],
                       stdout=log, stderr=subprocess.STDOUT, check=True)
    with (out / "serial.log").open("w") as log:
        run = subprocess.run([str(sdk / "bin/nimbus-run"), "--fs", "--timeout", "180", str(elf)],
                             stdout=log, stderr=subprocess.STDOUT)
    passed = run.returncode == 0 and "NS2 PIPE METADATA OK:" in (out / "serial.log").read_text()
    (out / "result.json").write_text(json.dumps({"status": run.returncode, "passed": passed}, indent=2) + "\n")
    assert passed
    print("NS2 PIPE METADATA OK")


if __name__ == "__main__":
    main()
