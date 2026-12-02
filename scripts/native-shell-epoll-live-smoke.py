#!/usr/bin/env python3
#J971_r37_014
"""Prove a blocked epoll waiter observes a watch registered by another thread."""
import argparse
import json
import os
import shutil
import tempfile
from pathlib import Path
import subprocess

SOURCE = r'''#include <assert.h>
#include <pthread.h>
#include <stdio.h>
#include <sys/epoll.h>
#include <time.h>
#include <unistd.h>
static int ep, initial[2], added[2], scenario;
static void delay(long ns){struct timespec t={0,ns};assert(nanosleep(&t,0)==0);}
static void add(int fd,unsigned tag){struct epoll_event e={.events=EPOLLIN,.data.u64=tag};assert(epoll_ctl(ep,EPOLL_CTL_ADD,fd,&e)==0);}
static void *register_later(void *unused){
 delay(100000000);
 if(scenario<2){assert(pipe(added)==0);add(added[0],42);}
 else {added[0]=initial[0];added[1]=initial[1];
  if(scenario==2){assert(epoll_ctl(ep,EPOLL_CTL_DEL,initial[0],0)==0);add(initial[0],42);}
  else {struct epoll_event e={.events=EPOLLIN,.data.u64=42};assert(epoll_ctl(ep,EPOLL_CTL_MOD,initial[0],&e)==0);}
 }
 delay(20000000);assert(write(added[1],"x",1)==1);return 0;
}
int main(void){
 for(scenario=0;scenario<4;scenario++){
 ep=epoll_create1(EPOLL_CLOEXEC);assert(ep>=0);assert(pipe(initial)==0);if(scenario!=1)add(initial[0],1);
 pthread_t t;assert(pthread_create(&t,0,register_later,0)==0);
 struct epoll_event e;int n=epoll_wait(ep,&e,1,1000);
 printf("live watch scenario=%d result=%d tag=%llu\n",scenario,n,n==1?(unsigned long long)e.data.u64:0);fflush(stdout);
 assert(n==1&&e.data.u64==42);char byte;assert(read(added[0],&byte,1)==1&&byte=='x');
 assert(pthread_join(t,0)==0);if(scenario<2){close(added[0]);close(added[1]);}close(initial[0]);close(initial[1]);close(ep);
 }
 puts("NS2 EPOLL LIVE REGISTRATION OK");return 0;
}
'''


RUST_SOURCE = r'''use std::{io::Write,os::fd::OwnedFd,time::{Duration,Instant}};
use tokio::io::AsyncReadExt;
fn main(){
 let rt=tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
 let began=Instant::now();rt.block_on(async{
  let int=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()).unwrap();
  let stop=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::from_raw(20)).unwrap();
  let child=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::child()).unwrap();drop((int,stop,child));
  eprintln!("cond Tokio signals OK");
  for i in 0..8{
   let (reader,mut writer)=std::io::pipe().unwrap();
   let mut reader=tokio::net::unix::pipe::Receiver::from_file(std::fs::File::from(OwnedFd::from(reader))).unwrap();
   let task=tokio::task::spawn_blocking(move||tokio::runtime::Handle::current().block_on(async move{std::thread::sleep(Duration::from_millis(10));writer.write_all(b"test\n").unwrap();}));
   let mut text=String::new();reader.read_to_string(&mut text).await.unwrap();assert_eq!(text,"test\n");task.await.unwrap();println!("cond async cycle {i} OK");
  }
 });drop(rt);assert!(began.elapsed()<Duration::from_secs(8));
 println!("NS2 TOKIO PIPE CYCLES OK");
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
    passed = run.returncode == 0 and "NS2 EPOLL LIVE REGISTRATION OK" in (out / "serial.log").read_text()
    (out / "result.json").write_text(json.dumps({"status": run.returncode, "passed": passed}, indent=2) + "\n")
    assert passed
    work = Path(tempfile.mkdtemp(prefix="nimbus-epoll-live-"))
    (out / "work.txt").write_text(str(work) + "\n")
    (work / "src").mkdir()
    (work / "src/main.rs").write_text(RUST_SOURCE)
    (work / "Cargo.toml").write_text('[package]\nname="epoll-live-probe"\nversion="0.1.0"\nedition="2024"\n[workspace]\n[dependencies]\ntokio={version="=1.54.1",features=["full"]}\n')
    env = os.environ.copy()
    env["CARGO_HOME"] = str(out / "empty-cargo-home")
    env["CARGO_TARGET_DIR"] = str(out / "rust-target")
    for key in ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "CARGO_PROFILE_RELEASE_LTO"]:
        env.pop(key, None)
    with (out / "rust-build.log").open("w") as log:
        subprocess.run([str(sdk / "bin/nimbus-cargo"), "build", "--release", "--offline"],
                       cwd=work, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
    rust_elf = out / "rust-probe.elf"
    shutil.copy2(out / "rust-target/aarch64-unknown-kumo/release/epoll-live-probe", rust_elf)
    shutil.copytree(work, out / "rust-source", ignore=shutil.ignore_patterns("target"))
    with (out / "rust-serial.log").open("w") as log:
        run = subprocess.run([str(sdk / "bin/nimbus-run"), "--timeout", "120", str(rust_elf)],
                             stdout=log, stderr=subprocess.STDOUT)
    passed = run.returncode == 0 and "NS2 TOKIO PIPE CYCLES OK" in (out / "rust-serial.log").read_text()
    (out / "rust-result.json").write_text(json.dumps({"status": run.returncode, "passed": passed}, indent=2) + "\n")
    assert passed
    print("NS2 EPOLL LIVE REGISTRATION AND TOKIO PIPE CYCLES OK")


if __name__ == "__main__":
    main()
