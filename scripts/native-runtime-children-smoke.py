#!/usr/bin/env python3
#J976_r43_001
"""NR1c: one native child registry and signal state across C, Rust std and bare kumo-rt.

C (relibc's adapters) proves exact wait statuses, reap-once under concurrent waiters,
signal deaths, spawn inheritance of SIG_IGN and the initial mask, SA_RESETHAND, and a
signal kept pending (sigpending) while blocked and delivered when unblocked. Rust std
proves its runtime init, libc signal() and std::process children land in the same owner.
The bare program proves startup commits the record's signal state and exercises the
registry and signal state it owns directly. Builds use only the supplied SDK. QEMU is the
default; --target opi5 uses the established serial/PXE harness. Every run writes a new
evidence directory and keeps failures.
"""
import argparse
import importlib.util
import json
from pathlib import Path
import os
import subprocess

ROOT = Path(__file__).resolve().parent.parent
SPEC = importlib.util.spec_from_file_location("nr1_context", ROOT / "scripts/native-runtime-context-smoke.py")
context = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(context)

NR1C = ["__kumo_rt_" + name + "_v1" for name in (
    "signal_action", "signal_deliverable", "signal_dispositions", "signal_startup", "signal_mask",
    "signal_pending", "child_register", "child_exited", "child_reap", "child_view",
    "child_set_dispositions", "child_live")]
SYMBOLS = context.SYMBOLS + NR1C

C_SOURCE = r'''#include <assert.h>
#include <errno.h>
#include <pthread.h>
#include <signal.h>
#include <spawn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>
typedef struct {uint64_t handler,flags,mask;} rt_action;
typedef struct {uint64_t pid,process,signal,caught,ignored,code,exited;} rt_child;
extern intptr_t __kumo_rt_signal_action_v1(uint32_t,const rt_action*,rt_action*);
extern intptr_t __kumo_rt_signal_dispositions_v1(uint64_t*);
extern uint64_t __kumo_rt_signal_mask_v1(uint32_t,uint64_t);
extern uint64_t __kumo_rt_signal_pending_v1(uint32_t,uint64_t);
extern intptr_t __kumo_rt_child_view_v1(int64_t,rt_child*);
extern intptr_t __kumo_rt_child_live_v1(size_t,rt_child*);
#define BIT(s) (1ull<<((s)-1))
static char *env[]={"KUMO_GRANT=fs",NULL};
static volatile sig_atomic_t got;
static void on_signal(int s){(void)s;got++;}
static int live_count(void){size_t c=0;int n=0;rt_child v;intptr_t r;while((r=__kumo_rt_child_live_v1(c,&v))>0){n++;c=(size_t)r;}return n;}
static uint64_t ignored_set(void){uint64_t d[2]={0,0};assert(__kumo_rt_signal_dispositions_v1(d)==0);return d[1];}
static pid_t spawn_mode(const char*mode,const char*arg,posix_spawn_file_actions_t*fa,posix_spawnattr_t*at){
 char*args[]={"/SMOKE.ELF",(char*)mode,(char*)arg,NULL};pid_t p;int r=posix_spawn(&p,"/SMOKE.ELF",fa,at,args,env);
 if(r){fprintf(stderr,"NR1C posix_spawn %s %s failed: %d\n",mode,arg,r);abort();}return p;}
static int wait_exit(pid_t p){int st;assert(waitpid(p,&st,0)==p);assert(WIFEXITED(st));return WEXITSTATUS(st);}
static void *own_children(void*arg){
 intptr_t base=(intptr_t)arg;
 for(int i=0;i<3;i++){char code[8];snprintf(code,sizeof code,"%d",(int)(base+i));pid_t p=spawn_mode("exit",code,NULL,NULL);
  assert(wait_exit(p)==(int)(base+i));rt_child v;assert(__kumo_rt_child_view_v1(p,&v)==-8);}
 return NULL;}
static pid_t any_reaped[6];static int any_codes[6];static volatile int any_n;static pthread_mutex_t any_lock=PTHREAD_MUTEX_INITIALIZER;
static void *wait_any(void*arg){(void)arg;
 for(int i=0;i<2;i++){int st;pid_t p=waitpid(-1,&st,0);assert(p>0 && WIFEXITED(st));
  pthread_mutex_lock(&any_lock);any_reaped[any_n]=p;any_codes[any_n]=WEXITSTATUS(st);any_n++;pthread_mutex_unlock(&any_lock);}
 return NULL;}
int main(int argc,char**argv){
 if(argc>1 && strcmp(argv[1],"exit")==0) return atoi(argv[2]);
 if(argc>1 && strcmp(argv[1],"block")==0){char c;(void)read(0,&c,1);return 3;}
 if(argc>1 && strcmp(argv[1],"inherit")==0){
  assert(ignored_set()&BIT(SIGUSR2));assert(!(ignored_set()&BIT(SIGUSR1)));
  assert(__kumo_rt_signal_mask_v1(0,0)==BIT(SIGUSR1));assert(__kumo_rt_signal_mask_v1(1,0)==BIT(SIGUSR1));
  sigset_t now;assert(sigprocmask(SIG_BLOCK,NULL,&now)==0);assert(sigismember(&now,SIGUSR1) && !sigismember(&now,SIGTERM));
  return 44;}
 if(argc>1 && strcmp(argv[1],"sigdef")==0){assert(!(ignored_set()&BIT(SIGUSR2)));return 47;}
 if(argc>1 && strcmp(argv[1],"pending")==0){
  struct sigaction sa;memset(&sa,0,sizeof sa);sa.sa_handler=on_signal;assert(sigaction(SIGUSR1,&sa,NULL)==0);
  sigset_t m;sigemptyset(&m);sigaddset(&m,SIGUSR1);assert(sigprocmask(SIG_BLOCK,&m,NULL)==0);
  assert(write(1,"r",1)==1);
  sigset_t p;sigemptyset(&p);for(int i=0;i<5000;i++){assert(sigpending(&p)==0);if(sigismember(&p,SIGUSR1))break;usleep(1000);}
  assert(sigismember(&p,SIGUSR1));assert(got==0);assert(__kumo_rt_signal_pending_v1(0,0)&BIT(SIGUSR1));
  assert(sigprocmask(SIG_UNBLOCK,&m,NULL)==0);assert(got==1);
  assert(sigpending(&p)==0);assert(!sigismember(&p,SIGUSR1));assert(__kumo_rt_signal_pending_v1(0,0)==0);
  return 42;}
 /* Dispositions: libc and the owner see one table. */
 assert(signal(SIGUSR2,SIG_IGN)!=SIG_ERR);assert(ignored_set()&BIT(SIGUSR2));
 rt_action q;assert(__kumo_rt_signal_action_v1(SIGUSR2,NULL,&q)==0 && q.handler==1);
 rt_action set={(uint64_t)(uintptr_t)on_signal,0,BIT(SIGTERM)};assert(__kumo_rt_signal_action_v1(SIGUSR1,&set,NULL)==0);
 struct sigaction old;assert(sigaction(SIGUSR1,NULL,&old)==0);assert(old.sa_handler==on_signal);assert(sigismember(&old.sa_mask,SIGTERM));
 assert(__kumo_rt_signal_action_v1(SIGKILL,&set,NULL)==-5);assert(__kumo_rt_signal_action_v1(65,NULL,&q)==-5);
 struct sigaction sa;memset(&sa,0,sizeof sa);sa.sa_handler=on_signal;errno=0;assert(sigaction(SIGKILL,&sa,NULL)==-1 && errno==EINVAL);
 got=0;assert(raise(SIGUSR1)==0);assert(got==1);
 sa.sa_flags=SA_RESETHAND;assert(sigaction(SIGWINCH,&sa,NULL)==0);
 assert(raise(SIGWINCH)==0);assert(raise(SIGWINCH)==0);assert(got==2);
 assert(__kumo_rt_signal_action_v1(SIGWINCH,NULL,&q)==0 && q.handler==0);
 assert(signal(SIGUSR1,SIG_DFL)==on_signal);
 puts("NR1C C DISPOSITIONS SHARED");
 /* Registry: exact status, reap once, no stale entries. */
 int st;errno=0;assert(waitpid(-1,&st,WNOHANG)==-1 && errno==ECHILD);assert(live_count()==0);
 pid_t p=spawn_mode("exit","7",NULL,NULL);rt_child v;assert(__kumo_rt_child_view_v1(p,&v)==0 && v.pid==(uint64_t)p && v.process!=0);
 assert(wait_exit(p)==7);assert(__kumo_rt_child_view_v1(p,&v)==-8);errno=0;assert(waitpid(p,&st,0)==-1 && errno==ECHILD);
 errno=0;assert(waitpid(0,&st,0)==-1 && errno==ECHILD);
 int in[2];assert(pipe(in)==0);posix_spawn_file_actions_t fa;assert(posix_spawn_file_actions_init(&fa)==0);
 assert(posix_spawn_file_actions_adddup2(&fa,in[0],0)==0);p=spawn_mode("block","",&fa,NULL);posix_spawn_file_actions_destroy(&fa);close(in[0]);
 assert(live_count()==1);assert(waitpid(p,&st,WNOHANG)==0);assert(kill(p,0)==0);assert(kill(p,SIGTERM)==0);
 assert(waitpid(p,&st,0)==p && WIFSIGNALED(st) && WTERMSIG(st)==SIGTERM);close(in[1]);errno=0;assert(kill(p,0)==-1 && errno==ESRCH);
 puts("NR1C C REGISTRY EXACT STATUS AND REAP ONCE");
 /* Spawn inheritance: SIG_IGN set and initial mask reach the child's owner. */
 sigset_t mask;sigemptyset(&mask);sigaddset(&mask,SIGUSR1);sigaddset(&mask,SIGKILL);posix_spawnattr_t at;assert(posix_spawnattr_init(&at)==0);
 assert(posix_spawnattr_setsigmask(&at,&mask)==0);assert(posix_spawnattr_setflags(&at,POSIX_SPAWN_SETSIGMASK)==0);
 assert(wait_exit(spawn_mode("inherit","",NULL,&at))==44);
 char parent[16];snprintf(parent,sizeof parent,"%d",getpid());char*bareargs[]={"/BARE.ELF","from-c",parent,NULL};
 assert(posix_spawn(&p,"/BARE.ELF",NULL,&at,bareargs,env)==0);posix_spawnattr_destroy(&at);assert(wait_exit(p)==45);
 sigset_t def;sigemptyset(&def);sigaddset(&def,SIGUSR2);assert(posix_spawnattr_init(&at)==0);assert(posix_spawnattr_setsigdefault(&at,&def)==0);
 assert(posix_spawnattr_setflags(&at,POSIX_SPAWN_SETSIGDEF)==0);assert(wait_exit(spawn_mode("sigdef","",NULL,&at))==47);posix_spawnattr_destroy(&at);
 /* Pending while blocked, delivered on unblock, in the child. */
 int out[2];assert(pipe(out)==0);assert(posix_spawn_file_actions_init(&fa)==0);assert(posix_spawn_file_actions_adddup2(&fa,out[1],1)==0);
 p=spawn_mode("pending","",&fa,NULL);posix_spawn_file_actions_destroy(&fa);close(out[1]);char c=0;assert(read(out[0],&c,1)==1 && c=='r');
 assert(kill(p,SIGUSR1)==0);assert(wait_exit(p)==42);close(out[0]);
 puts("NR1C C SPAWN INHERITANCE AND PENDING SIGNALS");
 /* Concurrency: threads own their children; wait-any waiters reap each child once. */
 for(int round=0;round<4;round++){
  pthread_t t[4];for(intptr_t i=0;i<4;i++) assert(pthread_create(&t[i],NULL,own_children,(void*)(20+i*3))==0);
  for(int i=0;i<4;i++) assert(pthread_join(t[i],NULL)==0);assert(live_count()==0);
  pid_t kids[6];for(int i=0;i<6;i++){char code[8];snprintf(code,sizeof code,"%d",60+i);kids[i]=spawn_mode("exit",code,NULL,NULL);}
  any_n=0;pthread_t w[3];for(int i=0;i<3;i++) assert(pthread_create(&w[i],NULL,wait_any,NULL)==0);
  for(int i=0;i<3;i++) assert(pthread_join(w[i],NULL)==0);assert(any_n==6);
  for(int i=0;i<6;i++){int found=0;for(int j=0;j<6;j++) if(any_reaped[j]==kids[i]){found++;assert(any_codes[j]==60+i);}assert(found==1);}
  errno=0;assert(waitpid(-1,&st,0)==-1 && errno==ECHILD);assert(live_count()==0);
 }
 puts("NR1C C CONCURRENT WAIT REAP ONCE");
 puts("NR1C C CHILD AND SIGNAL STATE OK");return 0;
}
'''

RUST_SOURCE = r'''use kumo_rt::process::{self as rt,signal_bit as bit};
use std::{env,process::Command};
const SIGPIPE:u32=13;const SIGUSR1:u32=10;const SIGUSR2:u32=12;
unsafe extern "C" {fn signal(sig:i32,handler:usize)->usize;}
extern "C" fn on_usr1(_:i32){}
fn main(){
 if env::args().nth(1).as_deref()==Some("child"){
  let(_,ignored)=rt::signal_dispositions();
  assert!(ignored&bit(SIGUSR2)!=0,"SIG_IGN is inherited across spawn");
  // std's parent asks SETSIGDEF for SIGPIPE, but this child's own std init ignores it
  // again before main, so SIGPIPE is not checked here. The C proof checks SETSIGDEF.
  std::process::exit(46);
 }
 // std's runtime init ignores SIGPIPE through libc: that lands in the one owner.
 assert!(rt::signal_dispositions().1&bit(SIGPIPE)!=0);
 assert_eq!(rt::signal_action(SIGPIPE).unwrap().handler,rt::SIG_IGN);
 unsafe{assert_ne!(signal(SIGUSR2 as i32,1),usize::MAX);}
 assert!(rt::signal_dispositions().1&bit(SIGUSR2)!=0);
 let action=rt::SignalAction{handler:on_usr1 as extern "C" fn(i32) as usize as u64,flags:0,mask:0};
 assert_eq!(rt::set_signal_action(SIGUSR1,action),Some(rt::SignalAction::default()));
 unsafe{assert_eq!(signal(SIGUSR1 as i32,0),on_usr1 as extern "C" fn(i32) as usize);}
 assert_eq!(rt::signal_action(SIGUSR1).unwrap().handler,rt::SIG_DFL);
 assert_eq!(rt::set_signal_action(9,action),None);
 assert_eq!(rt::live_children().count(),0);
 let mut child=Command::new("/SMOKE.ELF").arg("child").spawn().unwrap();
 let pid=child.id();let view=rt::child_view(pid as i64).expect("std child is in the shared registry");
 assert_eq!(view.pid,pid as u64);assert!(view.process!=0);
 let status=child.wait().unwrap();assert_eq!(status.code(),Some(46));
 assert_eq!(rt::child_view(pid as i64),None);assert_eq!(rt::live_children().count(),0);
 assert_eq!(rt::reap_child(-1),Err(rt::ChildError::NoChild));
 println!("NR1C RUST SHARED CHILD AND SIGNAL STATE OK");
}
'''

BARE_SOURCE = r'''#![no_std]
#![no_main]
use kumo_abi::Handle;
use kumo_rt::{self as k,process as rt,process_exit,startup,channel_write,debug_write};
use rt::{signal_bit as bit,ChildError,Reap};
kumo_rt::entry!(main);
fn say(launch:&k::Startup,msg:&[u8]){if let Some(out)=launch.stdout{let _=channel_write(out,msg.as_ptr(),msg.len());}else{debug_write(msg.as_ptr(),msg.len());}}
fn registry(){
 assert_eq!(rt::reap_child(-1),Err(ChildError::NoChild));assert_eq!(rt::register_child(0,1,0,0,0),Err(ChildError::Invalid));
 assert_eq!(rt::register_child(500,77,0,1,2),Ok(500));assert_eq!(rt::register_child(500,78,0,0,0),Err(ChildError::Invalid));
 match rt::reap_child(500){Ok(Reap::Live(v))=>assert_eq!((v.process,v.caught,v.ignored),(77,1,2)),other=>panic!("{:?}",other)}
 assert!(rt::set_child_dispositions(500,4,8));assert!(!rt::child_exited(501,0));assert!(rt::child_exited(500,3));assert!(!rt::child_exited(500,9));
 match rt::reap_child(-1){Ok(Reap::Reaped(v))=>{assert_eq!((v.pid,v.code,v.caught),(500,3,4));assert_eq!(rt::wait_status(v.code),3<<8);}other=>panic!("{:?}",other)}
 assert_eq!(rt::child_view(500),None);assert_eq!(rt::reap_child(0),Err(ChildError::Invalid));
 for i in 0..rt::MAX_CHILDREN as u64{assert_eq!(rt::register_child(600+i,1,0,0,0),Ok((600+i) as u32));}
 assert_eq!(rt::register_child(700,1,0,0,0),Err(ChildError::Full));assert_eq!(rt::live_children().count(),rt::MAX_CHILDREN);
 for i in 0..rt::MAX_CHILDREN as u64{assert!(rt::child_exited(600+i,rt::SIGNALED_EXIT|15));}
 assert_eq!(rt::live_children().count(),0);
 for _ in 0..rt::MAX_CHILDREN{match rt::reap_child(-1){Ok(Reap::Reaped(v))=>assert_eq!(rt::wait_status(v.code),15),other=>panic!("{:?}",other)}}
 assert_eq!(rt::reap_child(-1),Err(ChildError::NoChild));
}
fn signals(){
 let usr1=bit(10);let usr2=bit(12);
 let old=rt::set_active_signal_mask(usr1|bit(9));assert_eq!(rt::active_signal_mask(),usr1);
 assert_eq!(rt::raise_pending_signals(usr1|usr2),usr1|usr2);assert_eq!(rt::take_ready_signals(),usr2);assert_eq!(rt::pending_signals(),usr1);
 rt::set_active_signal_mask(0);assert_eq!(rt::take_ready_signals(),usr1);assert_eq!(rt::pending_signals(),0);rt::set_active_signal_mask(old);
 let oneshot=rt::SignalAction{handler:0x1000,flags:rt::SA_RESETHAND,mask:0};assert!(rt::set_signal_action(28,oneshot).is_some());
 assert_eq!(rt::take_signal_for_delivery(28).unwrap().handler,0x1000);assert_eq!(rt::signal_action(28).unwrap().handler,rt::SIG_DFL);
 assert_eq!(rt::set_signal_action(9,oneshot),None);assert_eq!(rt::set_signal_action(19,oneshot),None);assert_eq!(rt::signal_action(65),None);
}
#[unsafe(no_mangle)]
extern "C" fn main(h:u64,_a:u64,_b:u64,_c:u64,_d:u64,_e:u64,_f:u64,_g:u64)->!{
 let launch=startup(Handle(h as u32));assert!(!launch.read_failed);
 let mut args=[0;256];if let Some(argv)=launch.argv{assert_eq!(k::vmo_read(argv,0,args.as_mut_ptr(),args.len()),0);assert_eq!(k::handle_close(argv),0);}
 if kumo_abi::unpack_argv(&args).nth(1)==Some(&b"from-c"[..]){
  // The C parent ignored SIGUSR2 and spawned us with SIGUSR1 (and SIGKILL) masked.
  assert_eq!(rt::initial_signal_mask(),bit(10));assert_eq!(rt::active_signal_mask(),bit(10));
  let(caught,ignored)=rt::signal_dispositions();assert_eq!(caught,0);assert!(ignored&bit(12)!=0);
  assert_eq!(rt::signal_action(12).unwrap().handler,rt::SIG_IGN);
  say(&launch,b"NR1C BARE STARTUP SIGNAL STATE OK\n");process_exit(45)
 }
 for _ in 0..4{registry();signals();}
 say(&launch,b"NR1C BARE CHILD AND SIGNAL STATE OK\n");process_exit(0)
}
'''


def check_owners(sdk, programs, out):
    """Every v1 export has exactly one definition in libc and in the bare runtime archive,
    none in a Rust std client's kumo-rt archive, and at most one in any executable."""
    reports = []
    paths = [("libc", sdk / "sysroot/share/kumo/libc.a", 1)]
    for name, elf, _ in programs:
        paths.append((name, elf, None))
        if name != "c":
            target = "aarch64-unknown-none" if name == "bare" else "aarch64-unknown-kumo"
            archives = list((out / ("nr1-bare" if name == "bare" else "nr1-rust") / "target" / target /
                             "release/deps").glob("libkumo_rt-*.rlib"))
            assert len(archives) == 1, archives
            paths.append((name + "-runtime", archives[0], 1 if name == "bare" else 0))
    for name, path, count in paths:
        found = context.defined_symbols(path)
        counts = {symbol: found[symbol] for symbol in SYMBOLS}
        ok = all(n <= 1 for n in counts.values()) if count is None else all(n == count for n in counts.values())
        reports.append({"name": name, "path": str(path), "definitions": counts, "passed": ok})
    (out / "owners.json").write_text(json.dumps(reports, indent=2) + "\n")
    assert all(report["passed"] for report in reports), "NR1c owner symbol check failed"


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
    programs = [("c", out / "c-probe", "NR1C C CHILD AND SIGNAL STATE OK"),
                ("rust", rust / "target/aarch64-unknown-kumo/release/nr1-rust", "NR1C RUST SHARED CHILD AND SIGNAL STATE OK"),
                ("bare", bare / "target/aarch64-unknown-none/release/nr1-bare", "NR1C BARE CHILD AND SIGNAL STATE OK")]
    check_owners(sdk, programs, out)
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
        raise SystemExit("NR1C CHILD/SIGNAL FAIL: " + str(out))
    print("NR1C NATIVE CHILD AND SIGNAL STATE OK (" + args.target + ")")


if __name__ == "__main__":
    main()
