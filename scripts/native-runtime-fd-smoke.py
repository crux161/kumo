#!/usr/bin/env python3
#J980_r45_001
#J980_r45_002
"""NR1d: descriptor numbers and flags have one owner, and threads never share a number.

C (relibc) runs storms of eight threads that open files over the VFS service, make pipes,
dup, dup2 and F_DUPFD at once. Each thread marks every number it is handed in a shared
ownership table, so any number handed to two threads at once fails the run, and every pipe
must carry back exactly what its own thread wrote. It also proves that a failed open frees
its number, that O_CLOEXEC is set when the descriptor appears, that dup2 onto an open
descriptor replaces it in place, and that a pipe's writer survives concurrent dup/close of
its aliases and closes with the last one (the reader then sees EOF). J980_r45_002: a close
racing a blocked read returns at once, but the reader still gets its data and the number is
not reused until the reader leaves; dup2 onto a descriptor in use is EBUSY; and a bare child
spawned by C receives its dup2'd and inherited descriptors (not the FD_CLOEXEC one) and writes
through them. Rust std proves its files land in the same owner with FD_CLOEXEC. The bare
program drives the owner it compiles in directly. Builds use only the supplied SDK. QEMU is the default; --target opi5 uses the
established serial/PXE harness. Every run writes a new evidence directory and keeps failures.
"""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parent.parent
SPEC = importlib.util.spec_from_file_location("nr1_context", ROOT / "scripts/native-runtime-context-smoke.py")
context = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(context)
SPEC = importlib.util.spec_from_file_location("nr1_children", ROOT / "scripts/native-runtime-children-smoke.py")
children = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(children)

NR1D = ["__kumo_rt_fd_" + name + "_v1" for name in
        ("reserve", "reserve_exact", "commit", "release", "word", "set_flags",
         "enter", "leave", "close_begin", "claim_idle")]
SYMBOLS = children.SYMBOLS + NR1D

C_SOURCE = r'''#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <spawn.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>
extern intptr_t __kumo_rt_fd_word_v1(int32_t);
#define OPEN_STATE 2
#define FLAG_CLOEXEC (1u<<8)
#define THREADS 8
#define ROUNDS 150
static int owner[64];
#define CAS(p,e,v) __atomic_compare_exchange_n((p),(e),(v),0,__ATOMIC_ACQ_REL,__ATOMIC_ACQUIRE)
static unsigned char image[THREADS*16+16];
static void take(int fd,int me){assert(fd>=0 && fd<64);int none=0;
 if(!CAS(&owner[fd],&none,me)){fprintf(stderr,"NR1D fd %d handed to thread %d while thread %d holds it\n",fd,me,none);abort();}}
static void give(int fd,int me){int mine=me;assert(CAS(&owner[fd],&mine,0));}
static void *storm(void*arg){
 /* At most 3 + 8*6 numbers are held at once (3..50), so dup2 targets 56..63 never land on
    another thread's descriptor. */
 int me=(int)(intptr_t)arg;int target=55+me;
 for(int round=0;round<ROUNDS;round++){
  /* An open waits on the VFS server between claiming its number and filling it. */
  int f=open("/SMOKE.ELF",O_RDONLY|O_CLOEXEC);assert(f>=3);take(f,me);
  assert(lseek(f,me*16,SEEK_SET)==me*16);unsigned char got[16];assert(read(f,got,16)==16);
  assert(memcmp(got,image+me*16,16)==0);
  int p[2];assert(pipe(p)==0);take(p[0],me);take(p[1],me);
  int d=dup(p[1]);assert(d>=0);take(d,me);
  int e=fcntl(f,F_DUPFD,3);assert(e>=3);take(e,me);
  assert(dup2(p[0],target)==target);
  char tag[2]={(char)('A'+me),(char)round};assert(write(d,tag,2)==2);
  char back[2];assert(read(target,back,2)==2);assert(back[0]==tag[0] && back[1]==tag[1]);
  int n=open("/dev/null",O_WRONLY);assert(n>=0);take(n,me);assert(write(n,"x",1)==1);
  give(n,me);assert(close(n)==0);give(e,me);assert(close(e)==0);give(d,me);assert(close(d)==0);
  give(p[1],me);assert(close(p[1])==0);
  assert(read(target,back,1)==0);assert(close(target)==0);
  give(p[0],me);assert(close(p[0])==0);give(f,me);assert(close(f)==0);
 }
 return NULL;}
static int writer;static int stop;
static void *alias_churn(void*arg){(void)arg;int done=0;
 while(!__atomic_load_n(&stop,__ATOMIC_ACQUIRE)){int d=dup(writer);assert(d>=0);assert(write(d,"",0)==0);assert(close(d)==0);done++;}
 return (void*)(intptr_t)done;}
static int blocked_fd;static volatile int reader_in;static char reader_got;static ssize_t reader_n;
static void *blocked_reader(void*arg){(void)arg;reader_in=1;reader_n=read(blocked_fd,&reader_got,1);return NULL;}
int main(void){
 int f=open("/SMOKE.ELF",O_RDONLY);assert(f==3);assert(read(f,image,sizeof image)==(ssize_t)sizeof image);assert(close(f)==0);
 assert(memcmp(image,"\177ELF",4)==0);
 /* A failed open frees the number it reserved. */
 for(int i=0;i<200;i++){errno=0;assert(open("/NO-SUCH-FILE",O_RDONLY)==-1 && errno==ENOENT);}
 f=open("/SMOKE.ELF",O_RDONLY|O_CLOEXEC);assert(f==3);
 /* O_CLOEXEC is part of the descriptor when it appears, in the shared owner. */
 assert(fcntl(f,F_GETFD)==FD_CLOEXEC);intptr_t w=__kumo_rt_fd_word_v1(f);
 assert(w>=0 && (w&3)==OPEN_STATE && (w&FLAG_CLOEXEC));
 /* dup2 onto an open descriptor replaces it in place; F_DUPFD takes the lowest >= arg. */
 int p[2];assert(pipe(p)==0);assert(p[0]==4 && p[1]==5);
 assert(dup2(p[1],f)==f);assert(fcntl(f,F_GETFD)==0);assert(write(f,"z",1)==1);char c;assert(read(p[0],&c,1)==1 && c=='z');
 assert(dup2(f,f)==f);assert(fcntl(p[1],F_DUPFD,10)==10);assert(fcntl(p[1],F_DUPFD_CLOEXEC,10)==11);
 assert(fcntl(11,F_GETFD)==FD_CLOEXEC);
 errno=0;assert(dup2(64,9)==-1 && errno==EBADF);errno=0;assert(dup2(p[1],64)==-1 && errno==EBADF);
 errno=0;assert(close(9)==-1 && errno==EBADF);
 for(int fd=10;fd<=11;fd++) assert(close(fd)==0);assert(close(f)==0);assert(close(p[0])==0);assert(close(p[1])==0);
 for(int fd=3;fd<64;fd++){errno=0;assert(fcntl(fd,F_GETFD)==-1 && errno==EBADF);assert(__kumo_rt_fd_word_v1(fd)==0);}
 puts("NR1D C NUMBERS FLAGS AND DUP2");
 /* Storms: eight threads, never one number in two threads. */
 for(int round=0;round<2;round++){
  pthread_t t[THREADS];for(intptr_t i=0;i<THREADS;i++) assert(pthread_create(&t[i],NULL,storm,(void*)(i+1))==0);
  for(int i=0;i<THREADS;i++) assert(pthread_join(t[i],NULL)==0);
  for(int fd=3;fd<64;fd++){assert(__atomic_load_n(&owner[fd],__ATOMIC_ACQUIRE)==0);errno=0;assert(fcntl(fd,F_GETFD)==-1 && errno==EBADF);}
 }
 puts("NR1D C THREAD STORMS NEVER SHARE A NUMBER");
 /* A writer outlives concurrent dup/close of its aliases and closes with the last one. */
 assert(pipe(p)==0);writer=p[1];pthread_t a[4];
 for(int i=0;i<4;i++) assert(pthread_create(&a[i],NULL,alias_churn,NULL)==0);
 for(int i=0;i<200;i++){assert(write(writer,"w",1)==1);assert(read(p[0],&c,1)==1 && c=='w');}
 __atomic_store_n(&stop,1,__ATOMIC_RELEASE);long churned=0;for(int i=0;i<4;i++){void*r;assert(pthread_join(a[i],&r)==0);churned+=(intptr_t)r;}
 assert(churned>0);assert(close(writer)==0);assert(read(p[0],&c,1)==0);assert(close(p[0])==0);
 printf("NR1D C LAST ALIAS CLOSES THE PIPE (%ld dup/close pairs)\n",churned);
 /* J980_r45_002: a close racing a blocked read waits for the reader to leave. */
 assert(pipe(p)==0);assert(p[0]==3 && p[1]==4);blocked_fd=p[0];pthread_t r;reader_in=0;
 assert(pthread_create(&r,NULL,blocked_reader,NULL)==0);while(!reader_in) usleep(1000);usleep(200000);
 assert(close(p[0])==0);errno=0;assert(fcntl(p[0],F_GETFD)==-1 && errno==EBADF);
 int n=open("/dev/null",O_RDONLY);assert(n==5);
 errno=0;assert(dup2(n,p[0])==-1 && errno==EBUSY);
 assert(write(p[1],"k",1)==1);assert(pthread_join(r,NULL)==0);assert(reader_n==1 && reader_got=='k');
 assert(dup2(n,3)==3);assert(close(3)==0);
 int again=open("/dev/null",O_RDONLY);assert(again==3);assert(close(again)==0);assert(close(n)==0);
 /* dup2 onto a descriptor another thread is using is EBUSY (recorded deviation). */
 int q[2];assert(pipe(q)==0);blocked_fd=q[0];reader_in=0;assert(pthread_create(&r,NULL,blocked_reader,NULL)==0);
 while(!reader_in) usleep(1000);usleep(200000);errno=0;assert(dup2(p[1],q[0])==-1 && errno==EBUSY);
 assert(write(q[1],"b",1)==1);assert(pthread_join(r,NULL)==0);assert(reader_n==1 && reader_got=='b');
 assert(close(q[0])==0);assert(close(q[1])==0);assert(close(p[1])==0);
 puts("NR1D C CLOSE WAITS FOR OPERATIONS IN FLIGHT");
 /* A bare child receives its descriptors: a dup2'd 7, an inherited one, not a CLOEXEC one. */
 assert(pipe(p)==0);int keep=dup(p[1]);int hidden=fcntl(p[1],F_DUPFD_CLOEXEC,3);assert(keep>=0 && hidden>=0);
 posix_spawn_file_actions_t fa;assert(posix_spawn_file_actions_init(&fa)==0);
 assert(posix_spawn_file_actions_adddup2(&fa,p[1],7)==0);
 char a1[8],a2[8];snprintf(a1,sizeof a1,"%d",keep);snprintf(a2,sizeof a2,"%d",hidden);
 char*bargs[]={"/BARE.ELF","fds",a1,a2,NULL};char*benv[]={NULL};pid_t child;
 assert(posix_spawn(&child,"/BARE.ELF",&fa,NULL,bargs,benv)==0);posix_spawn_file_actions_destroy(&fa);
 assert(close(p[1])==0);assert(close(keep)==0);assert(close(hidden)==0);
 char got[16]={0};size_t have=0;while(have<8){ssize_t k=read(p[0],got+have,8-have);assert(k>0);have+=(size_t)k;}
 assert(memcmp(got,"FD7FDKEP",8)==0);int st;assert(waitpid(child,&st,0)==child && WIFEXITED(st) && WEXITSTATUS(st)==0);
 assert(read(p[0],got,1)==0);assert(close(p[0])==0);
 puts("NR1D C BARE CHILD SEATS ITS DESCRIPTORS");
 puts("NR1D C DESCRIPTORS OK");return 0;
}
'''

RUST_SOURCE = r'''use kumo_rt::process as rt;
use std::fs::File;
use std::io::Read;
use std::os::fd::AsRawFd;
fn main(){
 let mut first=[0u8;4];File::open("/SMOKE.ELF").unwrap().read_exact(&mut first).unwrap();
 assert_eq!(&first,b"\x7fELF");
 let workers:Vec<_>=(0..6).map(|_|std::thread::spawn(||{
  for _ in 0..100{
   let mut file=File::open("/SMOKE.ELF").unwrap();
   // std opens with O_CLOEXEC; libc put it in the one shared owner.
   assert_eq!(rt::fd_flags(file.as_raw_fd()),Some(rt::FLAG_CLOEXEC));
   let mut head=[0u8;4];file.read_exact(&mut head).unwrap();assert_eq!(&head,b"\x7fELF");
  }
 })).collect();
 for worker in workers{worker.join().unwrap();}
 for fd in 3..rt::FD_SLOTS as i32{assert_eq!(rt::fd_flags(fd),None,"fd {fd} leaked");}
 println!("NR1D RUST STD FILES IN THE SHARED OWNER OK");
}
'''

BARE_SOURCE = r'''#![no_std]
#![no_main]
use kumo_abi::Handle;
use kumo_rt::{self as k,process as rt,process_exit,startup,channel_write,debug_write,descriptor as d};
use rt::FdError;
kumo_rt::entry!(main);
fn say(launch:&k::Startup,msg:&[u8]){if let Some(out)=launch.stdout{let _=channel_write(out,msg.as_ptr(),msg.len());}else{debug_write(msg.as_ptr(),msg.len());}}
fn owner(){
 let a=rt::reserve_fd(3).unwrap();let b=rt::reserve_fd(3).unwrap();assert!(b>a);
 assert_eq!(rt::fd_flags(a),None);assert_eq!(rt::commit_fd(a,rt::FLAG_CLOEXEC),Ok(()));
 assert_eq!(rt::fd_flags(a),Some(rt::FLAG_CLOEXEC));assert_eq!(rt::commit_fd(a,0),Err(FdError::State));
 assert_eq!(rt::set_fd_flags(a,rt::FLAG_NONBLOCK,rt::FLAG_NONBLOCK),Ok(rt::FLAG_CLOEXEC));
 assert_eq!(rt::reserve_fd_exact(a),Err(FdError::State));assert_eq!(rt::reserve_fd_exact(64),Err(FdError::Invalid));
 assert_eq!(rt::commit_fd(b,1<<20),Err(FdError::Invalid));assert_eq!(rt::release_fd(b),Ok(0));
 assert_eq!(rt::release_fd(a),Ok(rt::FLAG_CLOEXEC|rt::FLAG_NONBLOCK));assert_eq!(rt::release_fd(a),Err(FdError::State));
 let mut held=[0i32;rt::FD_SLOTS];let mut n=0;
 while let Ok(fd)=rt::reserve_fd(0){held[n]=fd;n+=1;}
 assert_eq!(rt::reserve_fd(0),Err(FdError::Full));
 for fd in &held[..n]{assert_eq!(rt::release_fd(*fd),Ok(0));}
}
#[unsafe(no_mangle)]
extern "C" fn main(h:u64,_a:u64,_b:u64,_c:u64,_d:u64,_e:u64,_f:u64,_g:u64)->!{
 let launch=startup(Handle(h as u32));assert!(!launch.read_failed);
 let mut args=[0u8;256];
 if let Some(argv)=launch.argv{assert_eq!(k::vmo_read(argv,0,args.as_mut_ptr(),args.len()),0);let _=k::handle_close(argv);}
 let mut words=kumo_abi::unpack_argv(&args);let _=words.next();
 if words.next()==Some(&b"fds"[..]){
  let num=|w:Option<&[u8]>|w.unwrap().iter().fold(0i32,|n,c|n*10+i32::from(c-b'0'));
  let (keep,hidden)=(num(words.next()),num(words.next()));
  // posix_spawn's adddup2 put the pipe's write end at 7; `keep` was inherited; `hidden`
  // was FD_CLOEXEC and must not arrive.
  let seven=d::descriptor(7).expect("fd 7 seated");assert_eq!(seven.kind,d::KIND_OUTPUT);
  assert_eq!(seven.flags&rt::FLAG_CLOEXEC,0);assert!(seven.flags&rt::FLAG_PIPE!=0);
  let kept=d::descriptor(keep).expect("inherited fd seated");assert_eq!(kept.kind,d::KIND_OUTPUT);
  assert_eq!(d::descriptor(hidden),None);assert_eq!(launch.rejected,0);
  let s=seven.handle.unwrap();assert_eq!(channel_write(s,b"FD7".as_ptr(),3),0);
  assert_eq!(channel_write(kept.handle.unwrap(),b"FDKEP".as_ptr(),5),0);
  assert_eq!(d::close(7),Ok(()));assert_eq!(d::descriptor(7),None);assert_eq!(d::close(7),Err(FdError::State));
  assert_eq!(d::dup2(keep,9),Ok(9));assert_eq!(d::close(keep),Ok(()));assert!(d::descriptor(9).is_some());
  assert_eq!(d::close(9),Ok(()));
  process_exit(0)
 }
 for _ in 0..4{owner();}
 say(&launch,b"NR1D BARE DESCRIPTOR OWNER OK\n");process_exit(0)
}
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sdk", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--target", choices=("qemu", "opi5"), default="qemu")
    parser.add_argument("--pxehost", type=Path, default=Path("/Volumes/V93/kumo/build/tools/pxehost-kumo"))
    parser.add_argument("--timeout", type=float, default=300)
    args = parser.parse_args()
    sdk, out = args.sdk.resolve(), args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    (out / "probe.c").write_text(C_SOURCE)
    context.run([sdk / "bin/nimbus-cc", out / "probe.c", "-o", out / "c-probe"], out / "c-build.log")
    rust = context.crate(out, "nr1-rust", RUST_SOURCE, sdk)
    context.run([sdk / "bin/nimbus-cargo", "build", "--release", "--offline"], out / "rust-build.log", cwd=rust)
    bare = context.crate(out, "nr1-bare", BARE_SOURCE, sdk, bare=True)
    env = dict(os.environ, RUSTFLAGS="-Clink-arg=-T" + str(sdk / "sysroot/share/kumo/link.ld"))
    for key in ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "CARGO_ENCODED_RUSTFLAGS"):
        env.pop(key, None)
    context.run(["cargo", "+stable", "--config", 'source.crates-io.replace-with="nr1-sdk-vendor"',
                 "--config", "source.nr1-sdk-vendor.directory=" + json.dumps(str(sdk / "vendor")),
                 "build", "--release", "--offline", "--target", "aarch64-unknown-none"],
                out / "bare-build.log", cwd=bare, env=env)
    programs = [("c", out / "c-probe", "NR1D C DESCRIPTORS OK"),
                ("rust", rust / "target/aarch64-unknown-kumo/release/nr1-rust", "NR1D RUST STD FILES IN THE SHARED OWNER OK"),
                ("bare", bare / "target/aarch64-unknown-none/release/nr1-bare", "NR1D BARE DESCRIPTOR OWNER OK")]
    children.SYMBOLS = SYMBOLS
    children.check_owners(sdk, programs, out)
    if args.target == "opi5":
        results = context.metal(sdk, programs, out, args.pxehost.resolve(), args.timeout)
    else:
        results = {}
        for name, elf, marker in programs:
            log = out / (name + "-serial.log")
            with log.open("w") as output:
                status = subprocess.run([str(sdk / "bin/nimbus-run"), "--fs", "--file", str(programs[2][1]) + ":/BARE.ELF",
                                         "--timeout", str(int(args.timeout)), str(elf)],
                                        stdout=output, stderr=subprocess.STDOUT)
            text = log.read_text(errors="replace")
            results[name] = {"status": status.returncode, "passed": status.returncode == 0 and marker in text and "TOWER" not in text}
            print(name + ": " + ("PASS" if results[name]["passed"] else "FAIL"), flush=True)
    report = {"target": args.target, "programs": results, "passed": len(results) == 3 and all(r["passed"] for r in results.values())}
    (out / "result.json").write_text(json.dumps(report, indent=2) + "\n")
    if not report["passed"]:
        raise SystemExit("NR1D DESCRIPTORS FAIL: " + str(out))
    print("NR1D NATIVE DESCRIPTOR OWNERSHIP OK (" + args.target + ")")


if __name__ == "__main__":
    main()
