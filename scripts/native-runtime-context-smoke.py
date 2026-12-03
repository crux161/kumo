#!/usr/bin/env python3
#J974_r41_001
#J975_r42_001
"""NR1a: one native process context across C, Rust std and bare kumo-rt.

Build only against the supplied SDK. QEMU is the default; --target opi5 uses
the established serial/PXE harness and the installed SDK's deploy/status tools.
Each invocation creates a new evidence directory, retaining failures.
"""
import argparse
from collections import Counter
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import time

ROOT = Path(__file__).resolve().parent.parent
SYMBOLS = ["__kumo_rt_" + name + "_v1" for name in
           ("process_id", "parent_id", "set_parent_id", "cwd_copy", "cwd_set", "process_record_apply")]

C_SOURCE = r'''#include <assert.h>
#include <errno.h>
#include <stdint.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>
extern uint64_t __kumo_rt_process_id_v1(uint64_t);
extern uint64_t __kumo_rt_parent_id_v1(void);
extern intptr_t __kumo_rt_cwd_copy_v1(unsigned char *,size_t);
extern intptr_t __kumo_rt_cwd_set_v1(const unsigned char *,size_t,uint32_t);
extern intptr_t __kumo_rt_process_record_apply_v1(const unsigned char *,size_t,uint64_t *);
static uint64_t early_pid;
static unsigned char early_cwd[255];
static intptr_t early_len;
__attribute__((constructor)) static void before_main(void){
 early_pid=__kumo_rt_process_id_v1(0);
 early_len=__kumo_rt_cwd_copy_v1(early_cwd,sizeof early_cwd);
}
static void cwd_is(const char *want){
 char c[256];unsigned char r[255];assert(getcwd(c,sizeof c));
 intptr_t n=__kumo_rt_cwd_copy_v1(r,sizeof r);
 assert(n==(intptr_t)strlen(want) && memcmp(r,want,n)==0 && strcmp(c,want)==0);
}
int main(int argc,char **argv){
 assert(early_pid>1 && early_pid==(uint64_t)getpid());assert(early_len>0 && early_cwd[0]=='/');
 assert(__kumo_rt_parent_id_v1()==(uint64_t)getppid());
 uint64_t invalid_signals[2]={77,88};assert(__kumo_rt_process_record_apply_v1(NULL,0,invalid_signals)==-4);
 assert(invalid_signals[0]==77 && invalid_signals[1]==88);
 if(argc>1){
  assert(getppid()==atoi(argv[1]));cwd_is("/nr1/left");
  assert(early_len==9 && memcmp(early_cwd,"/nr1/left",9)==0);
  assert(chdir("../right")==0);FILE*f=fopen("c-child","w");assert(f);fputs("child",f);fclose(f);return 43;
 }
 assert(mkdir("/nr1",0755)==0);assert(mkdir("/nr1/left",0755)==0);assert(mkdir("/nr1/right",0755)==0);
 assert(chdir("/nr1/left")==0);cwd_is("/nr1/left");
 const unsigned char right[]="/nr1/left/../right/.";
 assert(__kumo_rt_cwd_set_v1(right,sizeof right-1,0)==0);cwd_is("/nr1/right");
 FILE*f=fopen("c-parent","w");assert(f);fputs("parent",f);fclose(f);assert(access("/nr1/right/c-parent",F_OK)==0);
 unsigned char shortbuf[2]={'!','!'};assert(__kumo_rt_cwd_copy_v1(shortbuf,2)==-2 && shortbuf[0]=='!' && shortbuf[1]=='!');
 assert(__kumo_rt_cwd_set_v1((const unsigned char*)"relative",8,0)==-3);cwd_is("/nr1/right");
 assert(__kumo_rt_cwd_copy_v1(NULL,1)==-3);assert(__kumo_rt_cwd_set_v1(NULL,1,0)==-3);
 assert(__kumo_rt_cwd_set_v1((const unsigned char*)"/old",4,1)==0);cwd_is("/nr1/right");
 errno=0;assert(chdir("/nr1/missing")==-1 && errno==ENOENT);cwd_is("/nr1/right");
 assert(chdir("/nr1/left")==0);char parent[32];snprintf(parent,sizeof parent,"%d",getpid());
 char*args[]={"/SMOKE.ELF",parent,NULL};char*env[]={"KUMO_GRANT=fs","PWD=/wrong-fallback",NULL};pid_t child;int status;
 assert(posix_spawn(&child,"/SMOKE.ELF",NULL,NULL,args,env)==0);
 assert(waitpid(child,&status,0)==child && WIFEXITED(status) && WEXITSTATUS(status)==43);
 cwd_is("/nr1/left");assert(getpid()==(pid_t)early_pid);assert(access("/nr1/right/c-child",F_OK)==0);
 sigset_t mask;sigemptyset(&mask);sigaddset(&mask,SIGUSR1);assert(signal(SIGUSR2,SIG_IGN)!=SIG_ERR);
 posix_spawnattr_t attr;assert(posix_spawnattr_init(&attr)==0);assert(posix_spawnattr_setsigmask(&attr,&mask)==0);
 assert(posix_spawnattr_setflags(&attr,POSIX_SPAWN_SETSIGMASK)==0);
 char*bareargs[]={"/BARE.ELF","from-c",parent,NULL};
 assert(posix_spawn(&child,"/BARE.ELF",NULL,&attr,bareargs,env)==0);posix_spawnattr_destroy(&attr);
 assert(waitpid(child,&status,0)==child && WIFEXITED(status) && WEXITSTATUS(status)==45);
 cwd_is("/nr1/left");assert(getpid()==(pid_t)early_pid);
 puts("NR1B C TO BARE STARTUP OK");
 puts("NR1A C CONTEXT OK");return 0;
}
'''

RUST_SOURCE = r'''use kumo_rt::process::{self as rt,ContextError};
use std::{env,fs,path::Path,process::Command,thread};
unsafe extern "C" {fn getpid()->i32;fn getppid()->i32;fn getcwd(p:*mut u8,n:usize)->*mut u8;}
fn cwd()->Vec<u8>{let mut b=[0;255];let n=rt::copy_working_directory(&mut b).unwrap();b[..n].to_vec()}
fn c_cwd()->Vec<u8>{let mut b=[0;256];unsafe{assert!(!getcwd(b.as_mut_ptr(),b.len()).is_null());}let n=b.iter().position(|x|*x==0).unwrap();b[..n].to_vec()}
fn identities(){assert!(rt::id()>1);assert_eq!(rt::id(),std::process::id());unsafe{assert_eq!(rt::id(),getpid() as u32);assert_eq!(rt::parent_id(),getppid() as u32);}}
fn main(){
 // Read the runtime first: libc startup must already have published its context.
 let early=cwd();identities();
 if env::args().nth(1).as_deref()==Some("child"){
  assert_eq!(rt::parent_id(),env::args().nth(2).unwrap().parse::<u32>().unwrap());
  assert_eq!(early,b"/nr1/left");assert_eq!(env::current_dir().unwrap(),Path::new("/nr1/left"));
  env::set_current_dir("../right").unwrap();assert_eq!(cwd(),b"/nr1/right");
  fs::write("rust-child",b"child").unwrap();std::process::exit(44);
 }
 let pid=rt::id();let parent=rt::parent_id();
 assert_eq!(rt::apply_process_record(&[0;rt::PROCESS_RECORD_BYTES]),Err(ContextError::InvalidRecord));
 assert_eq!(rt::parent_id(),parent);assert_eq!(cwd(),early);
 fs::create_dir_all("/nr1/left").unwrap();fs::create_dir_all("/nr1/right").unwrap();
 env::set_current_dir("/nr1/left").unwrap();assert_eq!(cwd(),b"/nr1/left");
 rt::set_working_directory_state(b"/nr1/left/../right/.").unwrap();
 assert_eq!(c_cwd(),b"/nr1/right");assert_eq!(env::current_dir().unwrap(),Path::new("/nr1/right"));
 fs::write("rust-parent",b"parent").unwrap();assert_eq!(fs::read("/nr1/right/rust-parent").unwrap(),b"parent");
 let mut short=[b'!';2];assert_eq!(rt::copy_working_directory(&mut short),Err(ContextError::BufferTooSmall));assert_eq!(short,[b'!';2]);
 for bad in [&b"relative"[..],b"/bad\0name",&[b'/';0]]{assert_eq!(rt::set_working_directory_state(bad),Err(ContextError::InvalidPath));}
 let long=format!("/{}","x".repeat(256));assert_eq!(rt::set_working_directory_state(long.as_bytes()),Err(ContextError::InvalidPath));
 rt::seed_working_directory_state(b"/stale").unwrap();assert_eq!(cwd(),b"/nr1/right");
 assert!(env::set_current_dir("/nr1/missing").is_err());assert_eq!(cwd(),b"/nr1/right");
 let workers:Vec<_>=(0..6).map(|i|thread::spawn(move||{
  for _ in 0..100{
   if i%2==0{rt::set_working_directory_state(b"/nr1/left").unwrap();rt::set_working_directory_state(b"/nr1/right").unwrap();}
   else{for observed in [cwd(),c_cwd()]{assert!(observed==b"/nr1/left" || observed==b"/nr1/right");}rt::seed_working_directory_state(b"/stale").unwrap();}
   identities();
  }
 })).collect();for w in workers{w.join().unwrap();}
 env::set_current_dir("/nr1/left").unwrap();
 let status=Command::new("/SMOKE.ELF").arg("child").arg(pid.to_string()).env("PWD","/wrong-fallback").status().unwrap();
 assert_eq!(status.code(),Some(44));assert_eq!(cwd(),b"/nr1/left");assert_eq!(c_cwd(),b"/nr1/left");
 assert_eq!(rt::id(),pid);assert_eq!(rt::parent_id(),parent);assert_eq!(fs::read("/nr1/right/rust-child").unwrap(),b"child");
 println!("NR1A RUST SHARED CONTEXT OK");
}
'''

BARE_SOURCE = r'''#![no_std]
#![no_main]
use kumo_abi::Handle;
use kumo_rt::{self as k,process as rt,process_exit,startup,channel_write,debug_write};
kumo_rt::entry!(main);
fn cwd_is(want:&[u8]){let mut b=[0;255];let n=rt::copy_working_directory(&mut b).unwrap();assert_eq!(&b[..n],want);}
fn pair()->(Handle,Handle){let(a,b)=k::channel_create_pair();assert!(a!=u64::MAX&&b!=u64::MAX);(Handle(a as u32),Handle(b as u32))}
fn post(to:Handle,tag:&[u8],handle:Handle){assert_eq!(k::channel_write_with_handle(to,tag.as_ptr(),tag.len(),handle),0);}
fn record(parent:u64,path:&[u8])->[u8;rt::PROCESS_RECORD_BYTES]{let mut w=[0;rt::PROCESS_RECORD_BYTES];rt::encode_process_record(parent,path,rt::InitialSignals{mask:512,ignored:2048},&mut w).unwrap();w}
fn post_record(to:Handle,wire:&[u8]){let h=k::vmo_create(wire.len() as u64);assert_ne!(h,u64::MAX);let h=Handle(h as u32);for(i,c)in wire.chunks(256).enumerate(){assert_eq!(k::vmo_write(h,(i*256)as u64,c.as_ptr(),c.len()),0);}post(to,&[k::STARTUP_TAG_PROC],h);}
fn inject(){
 let(send,receive)=pair();let(old_peer,old_out)=pair();let(new_peer,new_out)=pair();let(unknown_peer,unknown)=pair();let(bad_peer,bad)=pair();let(zero_peer,zero)=pair();
 post(send,b"o",old_out);post(send,b"o",new_out);post(send,&[b'o',1,2,3],unknown);
 post_record(send,&record(123,b"/first"));let mut invalid=record(999,b"/invalid");invalid[8]=b'x';post_record(send,&invalid);
 post(send,b"p",bad);post(send,&b"x"[..0],zero);post_record(send,&record(456,b"/last/./place/.."));assert_eq!(k::handle_close(send),0);
 let got=startup(receive);assert!(!got.read_failed);assert_eq!(got.rejected,4);assert_eq!(rt::parent_id(),456);cwd_is(b"/last");
 assert_eq!(got.process_signals,Some(rt::InitialSignals{mask:512,ignored:2048}));assert!(got.fs.is_none()&&got.cap0.is_none());
 // Closed unknown, replaced and unreadable-record handles must release their peers.
 for h in [old_peer,unknown_peer,bad_peer,zero_peer]{assert_ne!(k::channel_write(h,b"x".as_ptr(),1),0);assert_eq!(k::handle_close(h),0);}
 assert_eq!(k::channel_write(new_peer,b"x".as_ptr(),1),0);assert_eq!(k::handle_close(got.stdout.unwrap()),0);assert_eq!(k::handle_close(new_peer),0);
 // ChannelRead consumes/truncates an oversized message to the buffer size.
 // Reject it as multibyte and close the transferred capability.
 let(send,receive)=pair();let(peer,queued)=pair();post(send,&[b'?';9],queued);assert_eq!(k::handle_close(send),0);
 let failed=startup(receive);assert!(!failed.read_failed);assert_eq!(failed.rejected,1);assert!(failed.process_signals.is_none());assert_eq!(rt::parent_id(),456);cwd_is(b"/last");
 assert_ne!(k::channel_write(peer,b"x".as_ptr(),1),0);assert_eq!(k::handle_close(peer),0);
}
#[unsafe(no_mangle)]
extern "C" fn main(h:u64,_a:u64,_b:u64,_c:u64,_d:u64,_e:u64,_f:u64,_g:u64)->!{
 let launch=startup(Handle(h as u32));assert!(!launch.read_failed);assert!(rt::id()>1);let pid=rt::id();
 let mut args=[0;256];if let Some(argv)=launch.argv{assert_eq!(k::vmo_read(argv,0,args.as_mut_ptr(),args.len()),0);assert_eq!(k::handle_close(argv),0);}
 if kumo_abi::unpack_argv(&args).nth(1)==Some(&b"from-c"[..]){
  assert_eq!(launch.process_signals,Some(rt::InitialSignals{mask:512,ignored:2048}));cwd_is(b"/nr1/left");
  let value=kumo_abi::unpack_argv(&args).nth(2).unwrap();let mut parent=0_u32;for b in value{assert!(b.is_ascii_digit());parent=parent*10+u32::from(*b-b'0');}assert_eq!(rt::parent_id(),parent);assert_ne!(parent,pid);
  rt::set_working_directory_state(b"/bare-child-local").unwrap();
  let msg=b"NR1B BARE SPAWN RECORD OK\n";if let Some(out)=launch.stdout{let _=channel_write(out,msg.as_ptr(),msg.len());}process_exit(45)
 }
 if let Some(signals)=launch.process_signals{assert_eq!(signals,rt::InitialSignals{mask:0,ignored:0});}assert_ne!(rt::parent_id(),pid);cwd_is(b"/");rt::seed_working_directory_state(b"/stale").unwrap();cwd_is(b"/");
 let parent=rt::parent_id();let(send,receive)=pair();assert_eq!(k::handle_close(send),0);let empty=startup(receive);assert!(!empty.read_failed);assert!(empty.process_signals.is_none());assert_eq!(rt::parent_id(),parent);cwd_is(b"/");
 for _ in 0..8{inject();assert_eq!(rt::id(),pid);}
 let msg=b"NR1B BARE RECORD VALIDATION AND CAPABILITY CLEANUP OK\n";if let Some(out)=launch.stdout{let _=channel_write(out,msg.as_ptr(),msg.len());}else{debug_write(msg.as_ptr(),msg.len());}
 rt::set_working_directory_state(b"/bare/initial/../final").unwrap();rt::seed_working_directory_state(b"/stale").unwrap();cwd_is(b"/bare/final");
 assert_eq!(rt::set_working_directory_state(b"relative"),Err(rt::ContextError::InvalidPath));
 let mut short=[b'!';1];assert_eq!(rt::copy_working_directory(&mut short),Err(rt::ContextError::BufferTooSmall));assert_eq!(short,[b'!';1]);
 rt::set_parent_id(27);assert_eq!(rt::parent_id(),27);assert_eq!(rt::id(),pid);
 let msg=b"NR1A BARE RUNTIME CONTEXT OK\n";if let Some(out)=launch.stdout{let _=channel_write(out,msg.as_ptr(),msg.len());}else{debug_write(msg.as_ptr(),msg.len());}
 process_exit(0)
}
'''


def run(command, log, **kwargs):
    with log.open("w") as output:
        subprocess.run([str(arg) for arg in command], stdout=output, stderr=subprocess.STDOUT,
                       check=True, **kwargs)


def crate(out, name, source, sdk, bare=False):
    directory = out / name
    (directory / "src").mkdir(parents=True)
    # Explicit feature: a bare program owns its heap; a std client uses libc's heap.
    features = ', features=["global-allocator"]' if bare else ""
    manifest = ('[package]\nname="' + name + '"\nversion="0.1.0"\nedition="2024"\n'
                '[workspace]\n[dependencies]\nkumo-rt={path=' + json.dumps(str(sdk / "crates/kumo-rt")) +
                ',default-features=false' + features + '}\nkumo-abi={path=' +
                json.dumps(str(sdk / "crates/kumo-abi")) + '}\n[profile.release]\npanic="abort"\n')
    (directory / "Cargo.toml").write_text(manifest)
    (directory / "src/main.rs").write_text(source)
    return directory


def defined_symbols(path):
    # BSD's nm cannot read these ELF/LLVM archives. The SDK requires versioned LLVM.
    nm = Path("/opt/homebrew/opt/llvm@22/bin/llvm-nm")
    text = subprocess.check_output([str(nm), "--defined-only", "--extern-only", str(path)], text=True)
    return Counter(line.split()[-1] for line in text.splitlines() if line.split())


def check_owners(sdk, programs, out):
    reports = []
    libc = sdk / "sysroot/share/kumo/libc.a"
    paths = [("libc", libc, 1)]
    for name, elf, _ in programs:
        paths.append((name, elf, 1))
        if name != "c":
            target = "aarch64-unknown-none" if name == "bare" else "aarch64-unknown-kumo"
            archives = list((out / ("nr1-bare" if name == "bare" else "nr1-rust") /
                             "target" / target / "release/deps").glob("libkumo_rt-*.rlib"))
            assert len(archives) == 1, archives
            paths.append((name + "-runtime", archives[0], 1 if name == "bare" else 0))
    for name, path, count in paths:
        found = defined_symbols(path)
        counts = {symbol: found[symbol] for symbol in SYMBOLS}
        # Link GC/inlining may discard unused bridge entries (e.g. the parent setter).
        # Archives prove ownership for all entries. C/std executable calls must bind
        # exactly one owner; bare code may inline its direct owner calls entirely.
        if name in ("c", "rust"):
            ok = all(n <= 1 if symbol == "__kumo_rt_set_parent_id_v1" else n == 1
                     for symbol, n in counts.items())
        elif name == "bare":
            ok = all(n <= 1 for n in counts.values())
        else:
            ok = all(n == count for n in counts.values())
        reports.append({"name": name, "path": str(path), "definitions": counts, "passed": ok})
    (out / "owners.json").write_text(json.dumps(reports, indent=2) + "\n")
    assert all(report["passed"] for report in reports), "context owner symbol check failed"


def metal(sdk, programs, out, pxehost, timeout):
    spec = importlib.util.spec_from_file_location("nr1_board", ROOT / "scripts/metal-sh3e.py")
    board = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(board)
    if not Path(board.SERIAL).exists():
        raise RuntimeError("OPI5 serial adapter unavailable: " + board.SERIAL)
    board.PXEHOST = pxehost
    if not pxehost.is_file() or shutil.which("tio") is None:
        raise RuntimeError("OPI5 proof requires tio and pxehost-kumo")
    for name, elf, _ in programs:
        run([sdk / "bin/nimbus-deploy", "--board", "opi5", "--netboot", out / (name + "-netboot"),
             "--fs", "--file", str(programs[2][1]) + ":/BARE.ELF", elf], out / (name + "-deploy.log"))
    log = out / "serial.log"
    pid = master = None
    results = {}
    try:
        pid, master = board.start_tio(log)
        for index, (name, _, marker) in enumerate(programs):
            tree = out / (name + "-netboot")
            record = json.loads((tree / "NIMBUS-DEPLOY.json").read_text())
            pattern = "NIMBUS-STATUS " + record["token"] + " "
            mark = len(board.log_whole(log))
            pxe = board.start_pxehost(tree, out / (name + "-pxe.log"))
            try:
                if index == 0:
                    time.sleep(3)
                    board.send_raw(b"\n")
                    time.sleep(3)
                    board.wake_board(log)
                else:
                    board.send_raw(b"\x1cr")
                deadline = time.monotonic() + timeout
                while time.monotonic() < deadline and pattern not in board.log_whole(log)[mark:]:
                    time.sleep(1)
                deadline = time.monotonic() + 60
                while time.monotonic() < deadline and "INDRA login:" not in board.capture_text(log)[-4000:]:
                    time.sleep(1)
            finally:
                pxe.terminate()
                try:
                    pxe.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    pxe.kill()
                    pxe.wait()
            console = out / (name + "-serial.log")
            console.write_text(board.log_whole(log)[mark:])
            status = subprocess.run([str(sdk / "bin/nimbus-deploy"), "--status", str(tree), str(console)],
                                    capture_output=True, text=True)
            (out / (name + "-status.log")).write_text(status.stdout + status.stderr)
            text = console.read_text(errors="replace")
            results[name] = {"status": status.returncode, "passed": status.returncode == 0 and marker in text and "TOWER" not in text}
            print(name + ": " + ("PASS" if results[name]["passed"] else "FAIL"), flush=True)
            if not results[name]["passed"]:
                break
    finally:
        if pid:
            try:
                os.kill(pid, 15)
            except ProcessLookupError:
                pass
        if master is not None:
            os.close(master)
    return results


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
    run([sdk / "bin/nimbus-cc", out / "probe.c", "-o", out / "c-probe"], out / "c-build.log")
    rust = crate(out, "nr1-rust", RUST_SOURCE, sdk)
    run([sdk / "bin/nimbus-cargo", "build", "--release", "--offline"], out / "rust-build.log", cwd=rust)
    bare = crate(out, "nr1-bare", BARE_SOURCE, sdk, bare=True)
    # The bare target uses the installed stable core/alloc, as the OS's bare programs
    # do. It consumes SDK sources/vendor/linker script, never the repository's crates.
    env = dict(os.environ, RUSTFLAGS="-Clink-arg=-T" + str(sdk / "sysroot/share/kumo/link.ld"))
    for key in ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "CARGO_ENCODED_RUSTFLAGS"):
        env.pop(key, None)
    run(["cargo", "+stable", "--config", 'source.crates-io.replace-with="nr1-sdk-vendor"',
         "--config", "source.nr1-sdk-vendor.directory=" + json.dumps(str(sdk / "vendor")),
         "build", "--release", "--offline", "--target", "aarch64-unknown-none"],
        out / "bare-build.log", cwd=bare, env=env)
    programs = [("c", out / "c-probe", "NR1A C CONTEXT OK"),
                ("rust", rust / "target/aarch64-unknown-kumo/release/nr1-rust", "NR1A RUST SHARED CONTEXT OK"),
                ("bare", bare / "target/aarch64-unknown-none/release/nr1-bare", "NR1A BARE RUNTIME CONTEXT OK")]
    check_owners(sdk, programs, out)
    if args.target == "opi5":
        results = metal(sdk, programs, out, args.pxehost.resolve(), args.timeout)
    else:
        results = {}
        for name, elf, marker in programs:
            log = out / (name + "-serial.log")
            with log.open("w") as output:
                status = subprocess.run([str(sdk / "bin/nimbus-run"), "--fs", "--file", str(programs[2][1]) + ":/BARE.ELF", "--timeout", str(int(args.timeout)), str(elf)],
                                        stdout=output, stderr=subprocess.STDOUT)
            text = log.read_text(errors="replace")
            results[name] = {"status": status.returncode, "passed": status.returncode == 0 and marker in text and "TOWER" not in text}
            print(name + ": " + ("PASS" if results[name]["passed"] else "FAIL"), flush=True)
    report = {"target": args.target, "programs": results, "passed": len(results) == 3 and all(r["passed"] for r in results.values())}
    (out / "result.json").write_text(json.dumps(report, indent=2) + "\n")
    if not report["passed"]:
        raise SystemExit("NR1A/NR1B CONTEXT FAIL: " + str(out))
    print("NR1A/NR1B NATIVE SHARED CONTEXT OK (" + args.target + ")")


if __name__ == "__main__":
    main()
