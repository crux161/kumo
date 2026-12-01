#!/usr/bin/env python3
#J971_r37_009
"""Prove fixed SDK admissions, target cfgs, forced LTO, native unwind and RNG."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

SOURCE = r'''use std::ffi::c_void;
unsafe extern "C" { fn _Unwind_Backtrace(callback: extern "C" fn(*mut c_void,*mut c_void)->i32, arg:*mut c_void)->i32; }
extern "C" fn frame(_ctx:*mut c_void,arg:*mut c_void)->i32 { unsafe { *arg.cast::<usize>()+=1; } 0 }
fn main() {
 assert!(cfg!(sdk_admissions_user_flags));
 let mut frames=0usize;unsafe { _Unwind_Backtrace(frame,(&raw mut frames).cast()); } assert!(frames>0);
 let mut bytes=[0u8;32];getrandom::fill(&mut bytes).unwrap();assert!(bytes.iter().any(|b|*b!=0));
 assert!(nix::unistd::getpid().as_raw()>0);assert!(rustix::process::getpid().as_raw_nonzero().get()>0);
 assert_eq!(std::mem::size_of_val(&socket2::Domain::UNIX),4);
 let poll=mio::Poll::new().unwrap();let waker=mio::Waker::new(poll.registry(),mio::Token(9)).unwrap();waker.wake().unwrap();
 let _=errno::errno();let _=uzers::get_current_uid();let _=rlimit::Resource::NOFILE;
 let rt=tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
 rt.block_on(async { let _signal=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined1()).unwrap();tokio::time::sleep(std::time::Duration::from_millis(10)).await; });
 println!("NS1 SDK ADMISSIONS OK frames={frames}");
}
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sdk", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--case", choices=["all", "registry032", "registry031", "git031"], default="all")
    args = parser.parse_args()
    sdk, out = args.sdk.resolve(), args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    # An online consumer must not inherit this repository's offline Cargo config.
    work = Path(tempfile.mkdtemp(prefix="nimbus-ns1-sdk-"))
    (out / "work.txt").write_text(str(work) + "\n")
    env = os.environ.copy()
    env["CARGO_HOME"] = str(out / "empty-cargo-home")
    env["RUSTFLAGS"] = ("--cfg=sdk_admissions_user_flags --check-cfg=cfg(sdk_admissions_user_flags) "
                        "-Cforce-unwind-tables=yes -Clto=fat")
    for name in ("CARGO_ENCODED_RUSTFLAGS", "RUSTC_WORKSPACE_WRAPPER"):
        env.pop(name, None)
    results = {}
    for name, random, nix in [
        ("registry032", "0.4.3", 'version="=0.32.0"'),
        ("registry031", "0.4.2", 'version="=0.31.4"'),
        ("git031", "0.4.2", 'git="https://github.com/nix-rust/nix",rev="90c3b73392e221425b29a0aa6bf41364b9e164c4"'),
    ]:
        if args.case not in ("all", name):
            continue
        project = work / name
        (project / "src").mkdir(parents=True)
        (project / "src/main.rs").write_text(SOURCE)
        (project / "Cargo.toml").write_text('''[package]
name="ns1-sdk-admissions"
version="0.1.0"
edition="2024"
[workspace]
[profile.release]
lto="fat"
[dependencies]
libc="=0.2.191"
nix={''' + nix + ''',features=["fs","signal","process","term"]}
rustix={version="=1.1.6",features=["fs","process","time","net"]}
mio={version="=1.2.5",features=["os-poll","os-ext","net"]}
tokio={version="=1.54.1",features=["full"]}
socket2="=0.6.5"
getrandom="=''' + random + '''"
errno="=0.3.15"
uzers="=0.12.2"
rlimit="=0.11.0"
''')
        # Cargo resolves an original Git source before applying its path patch;
        # cold Git resolution is online, while both registry graphs are fully offline.
        flags = [] if name == "git031" else ["--offline"]
        with (out / (name + "-build.log")).open("w") as log:
            subprocess.run([str(sdk / "bin/nimbus-cargo"), "build", *flags, "--release"],
                           cwd=project, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
        metadata = subprocess.check_output([str(sdk / "bin/nimbus-cargo"), "metadata", *flags,
                                            "--format-version=1"], cwd=project, env=env, text=True)
        (out / (name + "-metadata.json")).write_text(metadata)
        admitted = json.loads((sdk / "ADMISSIONS.json").read_text())["crates"]
        packages = json.loads(metadata)["packages"]
        for package in packages:
            pin = next((p for p in admitted if (p["name"], p["version"]) ==
                        (package["name"], package["version"])), None)
            if pin:
                assert Path(package["manifest_path"]).parent == sdk / pin["path"]
        elf = project / "target/aarch64-unknown-kumo/release/ns1-sdk-admissions"
        shutil.copytree(project, out / name, ignore=shutil.ignore_patterns("target"))
        shutil.copyfile(elf, out / (name + ".elf"))
        with (out / (name + "-serial.log")).open("w") as log:
            run = subprocess.run([str(sdk / "bin/nimbus-run"), "--timeout", "180", str(elf)],
                                 stdout=log, stderr=subprocess.STDOUT)
        serial = (out / (name + "-serial.log")).read_text()
        results[name] = {"status": run.returncode,
                         "passed": run.returncode == 0 and "NS1 SDK ADMISSIONS OK frames=" in serial}
        (out / "result.json").write_text(json.dumps(results, indent=2) + "\n")
        assert results[name]["passed"], name
    print("NS1 SDK ADMISSIONS, FLAGS, LTO, UNWIND AND RNG OK")


if __name__ == "__main__":
    main()
