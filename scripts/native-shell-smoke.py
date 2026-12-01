#!/usr/bin/env python3
#J971_r37_002
#J971_r37_003
"""PLAN/028 NS1-a: prove cwd and process identity with an assembled NIMBUS SDK."""
import argparse
import json
from pathlib import Path
import subprocess


SOURCE = r'''use std::{
    collections::HashSet,
    env, fs,
    io::Read,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::OpenOptionsExt,
    },
    path::Path,
    process::Command,
    thread,
};

unsafe extern "C" {
    fn getppid() -> i32;
    fn getcwd(buffer: *mut u8, size: usize) -> *mut u8;
    fn fchdir(fd: i32) -> i32;
    fn openat(fd: i32, path: *const std::ffi::c_char, flags: i32, mode: u32) -> i32;
    fn __errno_location() -> *mut i32;
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.get(1).map(String::as_str) == Some("child") {
        let parent: i32 = args[2].parse().unwrap();
        assert_eq!(unsafe { getppid() }, parent);
        let expected = fs::read_to_string("/ns1/expected-cwd").unwrap();
        assert_eq!(env::current_dir().unwrap(), Path::new(&expected));
        assert_eq!(fs::read("./probe.txt").unwrap(), b"cwd data");
        let pid = std::process::id();
        assert!(pid > 1);
        assert_eq!(thread::spawn(std::process::id).join().unwrap(), pid);
        fs::write("/ns1/child-pid", pid.to_string()).unwrap();
        println!(
            "ns1-a: child pid {pid}, parent {parent}, cwd {} bytes -> OK",
            expected.len()
        );
        std::process::exit(37);
    }

    if args.get(1).map(String::as_str) == Some("long-child") {
        assert_eq!(unsafe { getppid() }, args[2].parse::<i32>().unwrap());
        assert_eq!(
            env::current_dir().unwrap(),
            Path::new(&fs::read_to_string("/ns1/expected-cwd").unwrap())
        );
        fs::write("/ns1/child-pid", std::process::id().to_string()).unwrap();
        std::process::exit(38);
    }
    assert_eq!(std::thread::available_parallelism().unwrap().get(), 1);
    println!("ns1-a: std available_parallelism -> OK");
    let pid = std::process::id();
    assert!(pid > 1);
    assert_eq!(thread::spawn(std::process::id).join().unwrap(), pid);
    assert_eq!(env::current_dir().unwrap(), Path::new("/"));
    println!("ns1-a: process identity stable across threads -> OK");
    fs::create_dir_all("/ns1/sub").unwrap();
    env::set_current_dir("/ns1").unwrap();
    env::set_current_dir("sub").unwrap();
    assert_eq!(env::current_dir().unwrap(), Path::new("/ns1/sub"));
    fs::write("probe.txt", b"cwd data").unwrap();
    assert_eq!(fs::read("./probe.txt").unwrap(), b"cwd data");
    assert!(
        fs::read_dir(".")
            .unwrap()
            .any(|e| e.unwrap().file_name() == "probe.txt")
    );
    assert_eq!(
        env::set_current_dir("probe.txt")
            .unwrap_err()
            .raw_os_error(),
        Some(20)
    );
    assert_eq!(
        env::set_current_dir("missing").unwrap_err().raw_os_error(),
        Some(2)
    );
    assert_eq!(env::current_dir().unwrap(), Path::new("/ns1/sub"));
    let mut short = [0u8; 2];
    assert!(unsafe { getcwd(short.as_mut_ptr(), short.len()) }.is_null());
    assert_eq!(unsafe { *__errno_location() }, 34);
    assert_eq!(
        env::set_current_dir("").unwrap_err().raw_os_error(),
        Some(2)
    );
    env::set_current_dir("/ns1/./sub/../sub").unwrap();
    assert_eq!(env::current_dir().unwrap(), Path::new("/ns1/sub"));
    let dir = fs::OpenOptions::new()
        .read(true)
        .custom_flags(0x4000)
        .open(".")
        .unwrap();
    let fd = unsafe { openat(dir.as_raw_fd(), c"../sub/probe.txt".as_ptr(), 0, 0) };
    assert!(fd >= 0);
    let mut back = String::new();
    unsafe { fs::File::from_raw_fd(fd) }
        .read_to_string(&mut back)
        .unwrap();
    assert_eq!(back, "cwd data");
    let fd = unsafe { openat(-500, c"/ns1/sub/probe.txt".as_ptr(), 0, 0) };
    assert!(fd >= 0);
    drop(unsafe { fs::File::from_raw_fd(fd) });
    env::set_current_dir("../../../../..").unwrap();
    assert_eq!(env::current_dir().unwrap(), Path::new("/"));
    assert_eq!(unsafe { fchdir(dir.as_raw_fd()) }, 0);
    assert_eq!(env::current_dir().unwrap(), Path::new("/ns1/sub"));
    env::set_current_dir("././..").unwrap();
    assert_eq!(env::current_dir().unwrap(), Path::new("/ns1"));
    env::set_current_dir("sub").unwrap();
    println!(
        "ns1-a: relative open, dot listing, directory errors, ERANGE, fchdir, root clamp -> OK"
    );

    let mut seen = HashSet::from([pid]);
    for _ in 0..3 {
        fs::write(
            "/ns1/expected-cwd",
            env::current_dir().unwrap().as_os_str().as_encoded_bytes(),
        )
        .unwrap();
        let mut child = Command::new("/SMOKE.ELF")
            .arg("child")
            .arg(pid.to_string())
            .spawn()
            .unwrap();
        let id = child.id();
        assert!(id > 1 && seen.insert(id));
        assert_eq!(child.wait().unwrap().code(), Some(37));
        assert_eq!(
            fs::read_to_string("/ns1/child-pid")
                .unwrap()
                .parse::<u32>()
                .unwrap(),
            id
        );
    }
    println!("ns1-a: Command::id matches child, getppid and inherited cwd -> OK");

    env::set_current_dir("/ns1").unwrap();
    for length in [60, 60, 60, 67] {
        let name = "x".repeat(length);
        fs::create_dir(&name).unwrap();
        env::set_current_dir(&name).unwrap();
    }
    let cwd = env::current_dir().unwrap();
    assert_eq!(cwd.as_os_str().as_encoded_bytes().len(), 255);
    assert_eq!(
        env::set_current_dir("x").unwrap_err().raw_os_error(),
        Some(36)
    );
    assert_eq!(env::current_dir().unwrap(), cwd);
    fs::write("/ns1/expected-cwd", cwd.as_os_str().as_encoded_bytes()).unwrap();
    env::set_current_dir(&cwd).unwrap();
    let mut child = Command::new("/SMOKE.ELF")
        .arg("long-child")
        .arg(pid.to_string())
        .spawn()
        .unwrap();
    let id = child.id();
    assert!(seen.insert(id));
    assert_eq!(child.wait().unwrap().code(), Some(38));
    assert_eq!(
        fs::read_to_string("/ns1/child-pid")
            .unwrap()
            .parse::<u32>()
            .unwrap(),
        id
    );
    println!("ns1-a: maximum cwd survives multi-read startup record -> OK");
    println!("NATIVE-SHELL NS1-A OK");
}
'''


C_SOURCE = r'''#include <assert.h>
#include <errno.h>
#include <sched.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/utsname.h>
#include <unistd.h>

int sched_getaffinity(int, size_t, void *);
int __libc_current_sigrtmin(void);
int __libc_current_sigrtmax(void);
int __isoc99_sscanf(const char *, const char *, ...);
int statfs(const char *, void *);
int fstatfs(int, void *);
int inotify_init(void);
int inotify_init1(int);
int inotify_add_watch(int, const char *, unsigned);
int inotify_rm_watch(int, int);

int main(void) {
    unsigned char mask[128];
    memset(mask, 0xff, sizeof mask);
    assert(sched_getaffinity(0, sizeof mask, mask) == 0 && mask[0] == 1);
    for (unsigned i = 1; i < sizeof mask; ++i) assert(mask[i] == 0);
    assert(sched_getaffinity(getpid(), sizeof mask, mask) == 0);
    assert(sched_getaffinity(0, sizeof mask, NULL) == -1 && errno == EFAULT);
    assert(sched_getaffinity(0, 0, mask) == -1 && errno == EINVAL);
    assert(sched_getaffinity(-1, sizeof mask, mask) == -1 && errno == EINVAL);
    assert(sched_getaffinity(0x7fffffff, sizeof mask, mask) == -1 && errno == ESRCH);
    printf("ns1-a: single-CPU affinity and error paths -> OK\n");
    assert(__libc_current_sigrtmin() == SIGRTMIN);
    assert(__libc_current_sigrtmax() == SIGRTMAX);
    printf("ns1-a: runtime signal bounds agree with signal.h -> OK\n");
    int a = 0, b = 0, c = 0;
    assert(__isoc99_sscanf("17.2.9", "%d.%d.%d", &a, &b, &c) == 3);
    assert(a == 17 && b == 2 && c == 9);
    printf("ns1-a: admitted libc sscanf symbol forwards to relibc -> OK\n");
    unsigned char buffer[256];
    memset(buffer, 0xa5, sizeof buffer);
    assert(statfs("/", buffer) == -1 && errno == ENOSYS);
    assert(fstatfs(0, buffer) == -1 && errno == ENOSYS);
    for (unsigned i = 0; i < sizeof buffer; ++i) assert(buffer[i] == 0xa5);
    assert(inotify_init() == -1 && errno == ENOSYS);
    assert(inotify_init1(0) == -1 && errno == ENOSYS);
    assert(inotify_add_watch(-1, "/", 0) == -1 && errno == ENOSYS);
    assert(inotify_rm_watch(-1, -1) == -1 && errno == ENOSYS);
    printf("ns1-a: mount stats and inotify explicitly unavailable -> OK\n");
    struct utsname info;
    assert(uname(&info) == 0 && strcmp(info.sysname, "KUMO") == 0);
    char name[128];
    assert(gethostname(name, sizeof name) == 0 && strcmp(name, "nimbus") == 0);
    assert(ioctl(1, 0x12345678, 0) == -1 && errno == ENOTTY);
    assert(ioctl(-1, 0x12345678, 0) == -1 && errno == EBADF);
    assert(ioctl(1, TCGETS, 0) == -1 && errno == EFAULT);
    printf("ns1-a: uname, hostname and non-tty ioctl -> OK\n");
    printf("NATIVE-SHELL C HELPERS OK\n");
    return 0;
}
'''

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sdk", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--timeout", type=int, default=180)
    options = parser.parse_args()
    sdk, out = options.sdk.resolve(), options.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    crate = out / "probe"
    (crate / "src").mkdir(parents=True)
    (crate / "Cargo.toml").write_text('[package]\nname = "native-shell-smoke"\nversion = "0.1.0"\nedition = "2024"\n\n[workspace]\n')
    (crate / "src/main.rs").write_text(SOURCE)
    build = [str(sdk / "bin/nimbus-cargo"), "build", "--release", "--offline"]
    with (out / "build.log").open("w") as log:
        subprocess.run(build, cwd=crate, stdout=log, stderr=subprocess.STDOUT, check=True)
    program = crate / "target/aarch64-unknown-kumo/release/native-shell-smoke"
    run = [str(sdk / "bin/nimbus-run"), "--fs", "--timeout", str(options.timeout), str(program)]
    with (out / "serial.log").open("w") as log:
        result = subprocess.run(run, cwd=crate, stdout=log, stderr=subprocess.STDOUT)
    text = (out / "serial.log").read_text()
    c_source = out / "helpers.c"
    c_source.write_text(C_SOURCE)
    c_program = out / "helpers"
    with (out / "c-build.log").open("w") as log:
        subprocess.run([str(sdk / "bin/nimbus-cc"), str(c_source), "-o", str(c_program)],
                       stdout=log, stderr=subprocess.STDOUT, check=True)
    with (out / "c-serial.log").open("w") as log:
        c_result = subprocess.run([str(sdk / "bin/nimbus-run"), "--timeout", str(options.timeout), str(c_program)],
                                  stdout=log, stderr=subprocess.STDOUT)
    c_text = (out / "c-serial.log").read_text()
    passed = (result.returncode == 0 and "NATIVE-SHELL NS1-A OK" in text
              and c_result.returncode == 0 and "NATIVE-SHELL C HELPERS OK" in c_text)
    (out / "result.json").write_text(json.dumps({"sdk": str(sdk), "build": build, "run": run,
        "returncode": result.returncode, "c_returncode": c_result.returncode, "passed": passed}, indent=2) + "\n")
    if not passed:
        raise SystemExit(f"NATIVE-SHELL NS1-A FAIL: Rust status {result.returncode}, C status {c_result.returncode}; see {out}")
    print("NATIVE-SHELL NS1-A OK: cwd, koid pids, 255-byte cwd, affinity, signal bounds and C helpers")


if __name__ == "__main__":
    main()
