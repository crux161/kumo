#!/usr/bin/env python3
#J971_r37_013
"""Prove condition clocks, native timer-backed deadlines and Rust futex timeout semantics."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

C_SOURCE = r'''#include <assert.h>
#include <errno.h>
#include <pthread.h>
#include <stdio.h>
#include <time.h>
_Static_assert(sizeof(pthread_cond_t)==8,"condition ABI must remain eight bytes");
static pthread_mutex_t mutex=PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t cond;
static int notified;
static long long ns(struct timespec t){return t.tv_sec*1000000000LL+t.tv_nsec;}
static struct timespec after(int clock,long delta){struct timespec t;assert(clock_gettime(clock,&t)==0);t.tv_nsec+=delta;if(t.tv_nsec>=1000000000){t.tv_sec++;t.tv_nsec-=1000000000;}return t;}
static void *notify(void *unused){struct timespec delay={0,20000000};assert(nanosleep(&delay,0)==0);assert(pthread_mutex_lock(&mutex)==0);notified=1;assert(pthread_cond_signal(&cond)==0);assert(pthread_mutex_unlock(&mutex)==0);return 0;}
int main(void){
 for(int clock=0;clock<=1;clock++){
  pthread_condattr_t a;int selected=-1;assert(pthread_condattr_init(&a)==0);
  assert(pthread_condattr_setclock(&a,clock)==0);assert(pthread_condattr_getclock(&a,&selected)==0&&selected==clock);
  assert(pthread_condattr_setclock(&a,-1)==EINVAL);assert(pthread_condattr_getclock(&a,&selected)==0&&selected==clock);
  assert(pthread_cond_init(&cond,&a)==0);assert(pthread_mutex_lock(&mutex)==0);
  struct timespec start,end,until=after(clock,50000000);assert(clock_gettime(CLOCK_MONOTONIC,&start)==0);
  int r=pthread_cond_timedwait(&cond,&mutex,&until);assert(clock_gettime(CLOCK_MONOTONIC,&end)==0);
  long long elapsed=ns(end)-ns(start);printf("cond timeout clock=%d result=%d elapsed_ns=%lld\n",clock,r,elapsed);fflush(stdout);
  assert(r==ETIMEDOUT&&elapsed>=40000000&&elapsed<2000000000LL);
  /* Exercise the nanosecond borrow when an absolute deadline crosses a second. */
  assert(clock_gettime(clock,&until)==0);until.tv_sec++;until.tv_nsec=1000000;
  assert(clock_gettime(CLOCK_MONOTONIC,&start)==0);
  r=pthread_cond_timedwait(&cond,&mutex,&until);assert(clock_gettime(CLOCK_MONOTONIC,&end)==0);
  printf("cond boundary clock=%d result=%d elapsed_ns=%lld\n",clock,r,ns(end)-ns(start));fflush(stdout);
  assert(r==ETIMEDOUT&&ns(end)-ns(start)<1500000000LL);
  notified=0;pthread_t thread;assert(pthread_create(&thread,0,notify,0)==0);until=after(clock,900000000);
  while(!notified){r=pthread_cond_timedwait(&cond,&mutex,&until);assert(r==0);}
  assert(pthread_mutex_unlock(&mutex)==0);assert(pthread_join(thread,0)==0);assert(pthread_cond_destroy(&cond)==0);assert(pthread_condattr_destroy(&a)==0);
 }
 puts("NS2 C CONDITION CLOCKS AND WAKE OK");return 0;
}
'''

RUST_SOURCE = r'''use std::{sync::{Arc,Condvar,Mutex},time::{Duration,Instant}};
#[repr(C)]#[derive(Default)]struct Timespec{sec:i64,nsec:i64}
unsafe extern "C"{fn clock_gettime(clock:i32,out:*mut Timespec)->i32;fn syscall(number:isize,...)->isize;fn __errno_location()->*mut i32;}
fn raw_wait(op:i32,timeout:&Timespec){
 let mut word=0u32;let began=Instant::now();
 let r=unsafe{syscall(98isize,&raw mut word,op,0u32,timeout,std::ptr::null::<u32>(),u32::MAX)};
 assert_eq!(r,-1);assert_eq!(unsafe{*__errno_location()},110);
 assert!(began.elapsed()>=Duration::from_millis(40)&&began.elapsed()<Duration::from_secs(2));
}
fn main(){
 let pair=Arc::new((Mutex::new(false),Condvar::new()));
 let began=Instant::now();let guard=pair.0.lock().unwrap();
 let (guard,result)=pair.1.wait_timeout(guard,Duration::from_millis(50)).unwrap();
 assert!(result.timed_out()&&began.elapsed()>=Duration::from_millis(40)&&began.elapsed()<Duration::from_secs(2));drop(guard);
 let other=Arc::clone(&pair);let sender=std::thread::spawn(move||{std::thread::sleep(Duration::from_millis(20));*other.0.lock().unwrap()=true;other.1.notify_one();});
 let (guard,result)=pair.1.wait_timeout_while(pair.0.lock().unwrap(),Duration::from_secs(1),|ready|!*ready).unwrap();
 assert!(*guard&&!result.timed_out());drop(guard);sender.join().unwrap();
 raw_wait(128,&Timespec{sec:0,nsec:50_000_000});
 for clock in 0..=1{let mut until=Timespec::default();assert_eq!(unsafe{clock_gettime(clock,&raw mut until)},0);until.nsec+=50_000_000;if until.nsec>=1_000_000_000{until.sec+=1;until.nsec-=1_000_000_000;}
  raw_wait(137|if clock==0{256}else{0},&until);
 }
 println!("NS2 STD CONDITIONS AND RAW FUTEX CLOCKS OK");
}
'''


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--sdk", type=Path, required=True)
    p.add_argument("--out", type=Path, required=True)
    a = p.parse_args()
    sdk, out = a.sdk.resolve(), a.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    source, c_elf = out / "probe.c", out / "c-probe.elf"
    source.write_text(C_SOURCE)
    with (out / "c-build.log").open("w") as log:
        subprocess.run([str(sdk / "bin/nimbus-cc"), str(source), "-o", str(c_elf)],
                       stdout=log, stderr=subprocess.STDOUT, check=True)
    work = Path(tempfile.mkdtemp(prefix="nimbus-cond-runtime-"))
    (out / "work.txt").write_text(str(work) + "\n")
    (work / "src").mkdir()
    (work / "src/main.rs").write_text(RUST_SOURCE)
    (work / "Cargo.toml").write_text('[package]\nname="cond-runtime-probe"\nversion="0.1.0"\nedition="2024"\n[workspace]\n[dependencies]\n')
    env = os.environ.copy()
    env["CARGO_HOME"] = str(out / "empty-cargo-home")
    # Cargo does not fingerprint an external libc archive replaced at the same
    # SDK path. Each proof needs a new target directory and a fresh native link.
    env["CARGO_TARGET_DIR"] = str(out / "rust-target")
    for key in ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "CARGO_PROFILE_RELEASE_LTO"]:
        env.pop(key, None)
    with (out / "rust-build.log").open("w") as log:
        subprocess.run([str(sdk / "bin/nimbus-cargo"), "build", "--release", "--offline"],
                       cwd=work, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
    r_elf = out / "rust-probe.elf"
    shutil.copy2(out / "rust-target/aarch64-unknown-kumo/release/cond-runtime-probe", r_elf)
    shutil.copytree(work, out / "rust-source", ignore=shutil.ignore_patterns("target"))
    result = {"sdk_source": json.loads((sdk / "NIMBUS-SDK.json").read_text())["source"], "programs": {}}
    if (sdk / "DIAGNOSTIC.json").exists():
        result["diagnostic"] = json.loads((sdk / "DIAGNOSTIC.json").read_text())
    for name, elf, marker in [("c", c_elf, "NS2 C CONDITION CLOCKS AND WAKE OK"),
                              ("rust", r_elf, "NS2 STD CONDITIONS AND RAW FUTEX CLOCKS OK")]:
        with (out / (name + "-serial.log")).open("w") as log:
            run = subprocess.run([str(sdk / "bin/nimbus-run"), "--timeout", "120", str(elf)],
                                 stdout=log, stderr=subprocess.STDOUT)
        serial = (out / (name + "-serial.log")).read_text()
        passed = run.returncode == 0 and marker in serial
        result["programs"][name] = {"status": run.returncode, "passed": passed}
        (out / "result.json").write_text(json.dumps(result, indent=2) + "\n")
        assert passed, name
    print("NS2 CONDITION CLOCKS, DEADLINES, WAKE AND RAW FUTEX OK")


if __name__ == "__main__":
    main()
