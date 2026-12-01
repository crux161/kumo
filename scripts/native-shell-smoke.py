#!/usr/bin/env python3
#J971_r37_002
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
    passed = result.returncode == 0 and "NATIVE-SHELL NS1-A OK" in text
    (out / "result.json").write_text(json.dumps({"sdk": str(sdk), "build": build, "run": run,
        "returncode": result.returncode, "passed": passed}, indent=2) + "\n")
    if not passed:
        raise SystemExit(f"NATIVE-SHELL NS1-A FAIL: status {result.returncode}; see {out / 'serial.log'}")
    print("NATIVE-SHELL NS1-A OK: cwd, relative I/O, parent/child koids and 255-byte cwd")


if __name__ == "__main__":
    main()
