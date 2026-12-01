#!/usr/bin/env python3
#J971_r37_012
"""Prove epoll cleanup on final close, alias lifetime, replacement and fd reuse."""
import argparse
import json
from pathlib import Path
import subprocess

SOURCE = r'''#include <assert.h>
#include <fcntl.h>
#include <stdio.h>
#include <sys/epoll.h>
#include <unistd.h>
static void add(int ep,int fd,unsigned tag) {
 struct epoll_event event={.events=EPOLLIN,.data.u64=tag};
 assert(epoll_ctl(ep,EPOLL_CTL_ADD,fd,&event)==0);
}
static void ready(int ep,unsigned tag) {
 struct epoll_event event;assert(epoll_wait(ep,&event,1,1000)==1 && event.data.u64==tag);
}
int main(void) {
 int ep=epoll_create1(EPOLL_CLOEXEC),p[2],q[2]; assert(ep>=0);
 assert(pipe(p)==0);add(ep,p[0],7);
 close(p[0]);close(p[1]);assert(epoll_wait(ep,(struct epoll_event[1]){{0}},1,0)==0);
 assert(pipe(q)==0 && q[0]==p[0]);add(ep,q[0],8);close(q[0]);close(q[1]);
 puts("epoll: final close removes watch before descriptor reuse");
 assert(pipe(p)==0);add(ep,p[0],11);int alias=fcntl(p[0],F_DUPFD_CLOEXEC,20);assert(alias>=20);
 close(p[0]);assert(pipe(q)==0 && q[0]==p[0]);add(ep,q[0],12);
 assert(write(p[1],"a",1)==1);ready(ep,11);char byte;assert(read(alias,&byte,1)==1 && byte=='a');
 close(alias);close(p[1]);assert(write(q[1],"b",1)==1);ready(ep,12);assert(read(q[0],&byte,1)==1 && byte=='b');
 close(q[0]);close(q[1]);puts("epoll: watch follows surviving alias while reused fd has its own watch");
 for(int i=0;i<100;i++) {
  assert(pipe(p)==0);add(ep,p[0],30);assert(write(p[1],"x",1)==1);ready(ep,30);assert(read(p[0],&byte,1)==1);
  close(p[0]);close(p[1]);
 }
 assert(pipe(p)==0);add(ep,p[0],40);int null=open("/dev/null",O_RDWR);assert(null>=0);
 assert(dup2(null,p[0])==p[0]);close(null);close(p[1]);close(p[0]);
 assert(pipe(p)==0);add(ep,p[0],41);assert(write(p[1],"z",1)==1);ready(ep,41);assert(read(p[0],&byte,1)==1);
 close(p[0]);close(p[1]);close(ep);
 puts("NS2 EPOLL LIFETIME OK: final close, surviving alias, fd reuse, dup2 replacement, 100 cycles");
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
        run = subprocess.run([str(sdk / "bin/nimbus-run"), "--timeout", "180", str(elf)],
                             stdout=log, stderr=subprocess.STDOUT)
    passed = run.returncode == 0 and "NS2 EPOLL LIFETIME OK:" in (out / "serial.log").read_text()
    (out / "result.json").write_text(json.dumps({"status": run.returncode, "passed": passed}, indent=2) + "\n")
    assert passed
    print("NS2 EPOLL LIFETIME OK")


if __name__ == "__main__":
    main()
