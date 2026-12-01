#!/usr/bin/env python3
#J971_r37_010
"""NS1-d: ordinary std SystemTime, C realtime/gettimeofday and monotonic progression."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import time

C_SOURCE = r'''#include <assert.h>
#include <errno.h>
#include <stdio.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>
int main(void) {
 struct timespec real, mono, later, res;
 assert(clock_gettime(CLOCK_REALTIME,&real)==0);
 assert(clock_gettime(CLOCK_MONOTONIC,&mono)==0);
 assert(real.tv_sec>1577836800 && real.tv_nsec>=0 && real.tv_nsec<1000000000);
 assert(clock_getres(CLOCK_REALTIME,&res)==0 && res.tv_sec==0 && res.tv_nsec>0);
 assert(clock_getres(CLOCK_REALTIME,NULL)==0);
 struct timeval tv;assert(gettimeofday(&tv,NULL)==0 && tv.tv_sec>=real.tv_sec && tv.tv_sec<=real.tv_sec+1);
 assert(tv.tv_usec>=0 && tv.tv_usec<1000000);
 usleep(60000);assert(clock_gettime(CLOCK_REALTIME,&later)==0);
 long long elapsed=(later.tv_sec-real.tv_sec)*1000000000LL+later.tv_nsec-real.tv_nsec;
 assert(elapsed>=60000000 && elapsed<2000000000LL);
 real.tv_sec=123;real.tv_nsec=456;assert(clock_gettime(-123,&real)==-1 && errno==EINVAL);
 assert(real.tv_sec==123 && real.tv_nsec==456);
 printf("NS1 C REALTIME OK unix=%lld\n",(long long)later.tv_sec);return 0;
}
'''
RUST_SOURCE = r'''use std::{env,thread,time::{Duration,Instant,SystemTime,UNIX_EPOCH}};
fn main(){
 let now=SystemTime::now();let mono=Instant::now();thread::sleep(Duration::from_millis(60));
 let wall=now.elapsed().unwrap();let elapsed=mono.elapsed();assert!(wall>=Duration::from_millis(60));
 assert!(wall.abs_diff(elapsed)<Duration::from_millis(500));
 let unix=SystemTime::now().duration_since(UNIX_EPOCH).unwrap();assert!(unix.as_secs()>1577836800);
 assert!(std::process::id()>0);assert_eq!(env::current_dir().unwrap().to_str(),Some("/"));
 println!("NS1 STD TIME OK unix={} pid={} cwd=/",unix.as_secs(),std::process::id());
}
'''


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--sdk", type=Path, required=True)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--build-only", action="store_true")
    p.add_argument("--max-skew", type=int, default=120)
    args = p.parse_args()
    sdk, out = args.sdk.resolve(), args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    (out / "probe.c").write_text(C_SOURCE)
    rust = out / "rust"
    (rust / "src").mkdir(parents=True)
    (rust / "Cargo.toml").write_text('[package]\nname="ns1-time"\nversion="0.1.0"\nedition="2024"\n[workspace]\n')
    (rust / "src/main.rs").write_text(RUST_SOURCE)
    for name, command, cwd in [
        ("c", [sdk / "bin/nimbus-cc", out / "probe.c", "-o", out / "c-probe"], out),
        ("rust", [sdk / "bin/nimbus-cargo", "build", "--offline", "--release"], rust),
    ]:
        with (out / (name + "-build.log")).open("w") as log:
            subprocess.run(list(map(str, command)), cwd=cwd, stdout=log, stderr=subprocess.STDOUT, check=True)
    if args.build_only:
        print("NS1 TIME BUILD OK")
        return
    results = {}
    for name, elf, marker in [("c", out / "c-probe", "NS1 C REALTIME OK"),
                              ("rust", rust / "target/aarch64-unknown-kumo/release/ns1-time", "NS1 STD TIME OK")]:
        before = time.time()
        with (out / (name + "-serial.log")).open("w") as log:
            run = subprocess.run([str(sdk / "bin/nimbus-run"), "--timeout", "180", str(elf)],
                                 stdout=log, stderr=subprocess.STDOUT)
        after = time.time()
        serial = (out / (name + "-serial.log")).read_text()
        match = re.search(re.escape(marker) + r" unix=(\d+)", serial)
        unix = int(match[1]) if match else None
        results[name] = {"status": run.returncode, "unix": unix, "host_before": before, "host_after": after,
                         "passed": run.returncode == 0 and unix is not None and
                         before - args.max_skew <= unix <= after + args.max_skew}
        (out / "result.json").write_text(json.dumps(results, indent=2) + "\n")
        assert results[name]["passed"], results
    print("NS1 REALTIME, SYSTEMTIME, CWD AND PID OK")


if __name__ == "__main__":
    main()
