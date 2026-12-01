#!/usr/bin/env python3
#J969_r35_001
#J970_r36_001
#J971_r37_010
"""PLAN/027 SDK2: install the NIMBUS SDK tarball into an empty HOME and prove it as a stranger.

The proof runs every step under `env -i` with a fresh HOME, PATH=/usr/bin:/bin:/usr/sbin:/sbin
plus only the host tools the SDK documents (N2 LLVM kegs by absolute path, the N5 rustup
nightly, QEMU for the runner, CMake + Ninja for the CMake build). No repository checkout is
on any path. It installs from the tarball, builds C (cc driver and CMake toolchain file),
C++ (cout, thread, exception, filesystem on /), Rust (plain cargo after env.sh, and the
nimbus-cargo wrapper), and a serde/serde_json derive crate resolved from crates.io that also
does file I/O, a Command spawn and a thread sleep (the T14 sequence). Each program runs under
the SDK's QEMU runner; the gate is each program's own exit status plus its stdout marker.
Afterwards every produced file and every log is searched for builder paths, and the shipped
LICENSES/ index is checked against the SDK manifest.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tempfile
import time

# Strings that must never appear in anything the stranger produces: the builder's home and
# every spelling of the checkout. Extended at runtime with this script's own checkout root.
FORBIDDEN = [b"/Users/crux", b"/Volumes/V93", b"/.claude/worktrees/"]
CLEAN_PATH = "/usr/bin:/bin:/usr/sbin:/sbin"
TOOLCHAIN = "nightly-2026-06-22"
HOST_TOOLS = ("qemu-system-aarch64", "cmake", "ninja")
EXPECTED_SDK = "nimbus-sdk-0.1.0+abi5-macos-arm64"

C_HELLO = r'''#include <stdio.h>
#include <string.h>
int main(int argc, char **argv) {
    printf("sdk2: c via cc, argv0 %s -> OK\n", argc > 0 && strlen(argv[0]) ? "set" : "empty");
    return 11;
}
'''
CMAKE_LISTS = r'''cmake_minimum_required(VERSION 3.20)
project(sdk2_cmake C)
add_library(greet STATIC greet.c)
add_executable(hello-cmake main.c)
target_link_libraries(hello-cmake PRIVATE greet)
'''
CMAKE_GREET = r'''#include <stdio.h>
int greet(const char *who) { return printf("sdk2: c via CMake, %s -> OK\n", who) > 0 ? 12 : 1; }
'''
CMAKE_MAIN = r'''int greet(const char *who);
int main(void) { return greet("static library linked"); }
'''
CXX_HELLO = r'''#include <filesystem>
#include <iostream>
#include <stdexcept>
#include <string>
#include <thread>
extern "C" int main() {
    std::cout << "sdk2: c++ iostream -> OK" << std::endl;
    int from_thread = 0;
    std::thread worker([&] { from_thread = 7; });
    worker.join();
    if (from_thread != 7) return 1;
    std::cout << "sdk2: c++ std::thread -> OK" << std::endl;
    try {
        throw std::runtime_error("thrown");
    } catch (const std::runtime_error &error) {
        if (std::string(error.what()) != "thrown") return 2;
        std::cout << "sdk2: c++ caught exception -> OK" << std::endl;
    }
    int entries = 0;
    bool found = false;
    for (const auto &entry : std::filesystem::directory_iterator("/")) {
        ++entries;
        if (entry.path().filename() == "SMOKE.ELF") found = true;
    }
    if (!found) return 3;
    std::cout << "sdk2: c++ std::filesystem on / (" << entries << " entries) -> OK" << std::endl;
    return 13;
}
'''
RUST_TOML = '''[package]
name = "hello-sdk2"
version = "0.1.0"
edition = "2024"

[dependencies]
'''
RUST_MAIN = '''fn main() {
    let words: Vec<String> = ["plain", "fn", "main"].iter().map(|s| s.to_string()).collect();
    println!("sdk2: rust {} -> OK", words.join(" "));
    std::process::exit(14);
}
'''
DEPS_TOML = '''[package]
name = "deps-sdk2"
version = "0.1.0"
edition = "2024"

[dependencies]
serde = { version = "1", features = ["derive"] }
serde_json = "1"
'''
DEPS_MAIN = '''use serde::{Deserialize, Serialize};
use std::{fs, process::Command, thread, time::{Duration, Instant}};

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Probe {
    who: String,
    values: Vec<u64>,
    nested: Option<Box<Probe>>,
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("child") {
        std::process::exit(42);
    }
    let want = Probe {
        who: "stranger".into(),
        values: vec![1, 2, 3],
        nested: Some(Box::new(Probe { who: "inner".into(), values: vec![], nested: None })),
    };
    let text = serde_json::to_string_pretty(&want).unwrap();
    assert_eq!(serde_json::from_str::<Probe>(&text).unwrap(), want);
    println!("sdk2: serde derive + serde_json -> OK");
    fs::create_dir_all("/sdk2").unwrap();
    fs::write("/sdk2/probe.json", text.as_bytes()).unwrap();
    let back: Probe = serde_json::from_slice(&fs::read("/sdk2/probe.json").unwrap()).unwrap();
    assert_eq!(back, want);
    fs::remove_file("/sdk2/probe.json").unwrap();
    println!("sdk2: file write/read/remove -> OK");
    let status = Command::new("/SMOKE.ELF").arg("child").status().unwrap();
    assert_eq!(status.code(), Some(42));
    println!("sdk2: Command child exit 42 -> OK");
    let slept = thread::spawn(|| {
        let start = Instant::now();
        thread::sleep(Duration::from_millis(30));
        start.elapsed()
    })
    .join()
    .unwrap();
    assert!(slept >= Duration::from_millis(30));
    println!("sdk2: thread::sleep -> OK");
    std::process::exit(15);
}
'''
LIBC_TOML = '''[package]
name = "libc-sdk2"
version = "0.1.0"
edition = "2024"

[dependencies]
libc = "0.2"
'''
LIBC_MAIN = '''fn main() {
    // relibc's KUMO platform returns 0 from getpid (finding T16); the value is recorded.
    let pid = unsafe { libc::getpid() };
    let line = format!("sdk2: libc crate write -> OK (getpid {pid})\\n");
    let wrote = unsafe { libc::write(1, line.as_ptr().cast(), line.len()) };
    assert_eq!(wrote, line.len() as isize);
    std::process::exit(16);
}
'''


def time_sources():
    """J971_r37_010 (PLAN/028 NS1-d): the wall-clock probes, one copy shared with
    scripts/native-shell-time-smoke.py (C realtime/gettimeofday; std SystemTime/Instant/pid/cwd)."""
    import importlib.util
    spec = importlib.util.spec_from_file_location(
        "native_shell_time_smoke", Path(__file__).resolve().parent / "native-shell-time-smoke.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.C_SOURCE, module.RUST_SOURCE


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


class Proof:
    def __init__(self, args):
        self.args = args
        self.out = args.out.resolve()
        if self.out.exists():
            sys.exit(f"nimbus-sdk2-proof: {self.out} exists; evidence directories are never reused")
        self.out.mkdir(parents=True)
        self.logs = self.out / "logs"
        self.logs.mkdir()
        checkout = Path(__file__).resolve().parent.parent
        self.forbidden = FORBIDDEN + [str(checkout).encode()]
        # mktemp's default /tmp, as `env -i HOME=$(mktemp -d)` would use.
        self.root = Path(tempfile.mkdtemp(prefix="nimbus-sdk2-", dir="/private/tmp"))
        for needle in self.forbidden:
            if needle in str(self.root).encode():
                sys.exit(f"nimbus-sdk2-proof: scratch root {self.root} contains {needle!r}")
        self.home = self.root / "home"
        self.work = self.home / "work"
        self.hostbin = self.root / "host-tools/bin"
        for d in (self.home, self.work, self.hostbin, self.root / "tmp"):
            d.mkdir(parents=True)
        self.steps = []
        self.programs = []
        self.failures = []
        self.env = {
            "HOME": str(self.home),
            "PATH": f"{self.home}/.cargo/bin:{self.hostbin}:{CLEAN_PATH}",
            "TMPDIR": str(self.root / "tmp") + "/",
            "SHELL": "/bin/zsh",
            "LANG": "en_US.UTF-8",
        }
        self.sdk = self.home / "NIMBUS" / EXPECTED_SDK

    # -- host tools: only what HOST-REQUIREMENTS.json / README name -------------------------
    def stage_host_tools(self):
        record = {}
        for tool in (*HOST_TOOLS, *self.args.diagnose_with):
            found = shutil.which(tool, path="/opt/homebrew/bin")
            if not found:
                sys.exit(f"nimbus-sdk2-proof: host tool {tool} missing (brew install it)")
            os.symlink(os.path.realpath(found), self.hostbin / tool)
            record[tool] = os.path.realpath(found)
        # N5: a rustup install holding exactly the pinned nightly. The builder's rustup binary
        # and toolchain are copied (APFS clones), never referenced, so nothing under the
        # builder's home is on any path. rustup's own settings start empty.
        rustup = shutil.which("rustup") or str(Path.home() / ".cargo/bin/rustup")
        rustup = os.path.realpath(rustup)
        source = Path.home() / ".rustup/toolchains" / f"{TOOLCHAIN}-aarch64-apple-darwin"
        if not source.is_dir():
            sys.exit(f"nimbus-sdk2-proof: rustup toolchain {TOOLCHAIN} is not installed")
        cargo_bin = self.home / ".cargo/bin"
        cargo_bin.mkdir(parents=True)
        shutil.copy2(rustup, cargo_bin / "rustup")
        for proxy in ("cargo", "rustc", "rustdoc", "rust-gdb", "rust-lldb"):
            os.symlink("rustup", cargo_bin / proxy)
        toolchains = self.home / ".rustup/toolchains"
        toolchains.mkdir(parents=True)
        copy = toolchains / source.name
        subprocess.run(["cp", "-cR", str(source), str(copy)], check=True)
        # Exactly `rustup toolchain install <nightly> --profile minimal`: rustc, cargo, rust-std.
        # The builder's extra components (rust-src, rustfmt) are removed from the copy.
        rustlib = copy / "lib/rustlib"
        minimal = ("cargo-", "rustc-", "rust-std-")
        kept = [c for c in (rustlib / "components").read_text().split() if c.startswith(minimal)]
        for component in (rustlib / "components").read_text().split():
            if component in kept:
                continue
            listing = rustlib / f"manifest-{component}"
            for line in listing.read_text().splitlines() if listing.is_file() else []:
                kind, _, rel = line.partition(":")
                target = copy / rel
                if kind == "dir" and target.is_dir():
                    shutil.rmtree(target)
                elif target.exists() or target.is_symlink():
                    target.unlink()
            listing.unlink(missing_ok=True)
        (rustlib / "components").write_text("\n".join(kept) + "\n")
        if not any(c.startswith("rust-src") for c in kept):
            shutil.rmtree(rustlib / "src", ignore_errors=True)  # the directories rust-src left
        (self.home / ".rustup/settings.toml").write_text('version = "12"\nprofile = "minimal"\n')
        record["rustup"] = f"copied rustup binary + {source.name}, minimal profile: {' '.join(kept)}"
        if (rustlib / "src").exists():
            sys.exit("nimbus-sdk2-proof: rust-src survived the minimal-profile copy")
        llvm = {}
        for keg in ("llvm@22", "lld@22"):
            llvm[keg] = os.path.realpath(f"/opt/homebrew/opt/{keg}")
        record["kegs"] = llvm
        return record

    # -- running steps in the clean environment ---------------------------------------------
    def run(self, name, script, cwd=None, timeout=1800):
        log = self.logs / f"{name}.log"
        start = time.monotonic()
        with log.open("w") as handle:
            handle.write(f"$ {script}\n")
            handle.flush()
            try:
                result = subprocess.run(["/usr/bin/env", "-i", *[f"{k}={v}" for k, v in self.env.items()],
                                         "/bin/zsh", "-f", "-c", script],
                                        cwd=cwd or self.home, stdout=handle, stderr=subprocess.STDOUT,
                                        timeout=timeout)
                rc = result.returncode
            except subprocess.TimeoutExpired:
                handle.write(f"\nnimbus-sdk2-proof: TIMEOUT after {timeout} s\n")
                rc = 124
        seconds = round(time.monotonic() - start, 1)
        self.steps.append({"step": name, "rc": rc, "seconds": seconds, "log": f"logs/{name}.log"})
        print(f"  {name}: rc={rc} ({seconds} s)", flush=True)
        return rc, log.read_text(errors="replace")

    def build(self, name, script, cwd, product):
        rc, _ = self.run(name, script, cwd)
        if rc or not Path(product).is_file():
            self.failures.append(f"{name}: build rc={rc}, product {'present' if Path(product).exists() else 'missing'}")
            return False
        return True

    def program(self, name, elf, expect_rc, markers, fs=False, gated=True):
        flags = "--fs " if fs else ""
        rc, text = self.run(f"run-{name}", f'. "$HOME/NIMBUS/{EXPECTED_SDK}/env.sh" && '
                            f'nimbus-run {flags}--timeout 240 "{elf}"', cwd=self.work)
        missing = [m for m in markers if m not in text]
        tower = "TOWER" in text
        ok = rc == expect_rc and not missing and not tower
        self.programs.append({"program": name, "elf": str(Path(elf).relative_to(self.home)),
                              "elf_sha256": sha256(elf) if Path(elf).is_file() else None,
                              "expected_status": expect_rc, "status": rc, "markers": markers, "fs": fs,
                              "missing_markers": missing, "tower": tower, "gated": gated,
                              "verdict": "PASS" if ok else "FAIL"})
        if not ok and gated:
            self.failures.append(f"{name}: status {rc} (want {expect_rc}), missing {missing}, tower {tower}")
        return ok

    # -- the proof --------------------------------------------------------------------------
    def install(self):
        tarball = self.args.artifact.resolve()
        checksum = tarball.with_name(tarball.name + ".sha256")
        downloads = self.home / "Downloads"
        downloads.mkdir()
        shutil.copy2(tarball, downloads / tarball.name)
        if checksum.is_file():
            shutil.copy2(checksum, downloads / checksum.name)
            check = f'shasum -a 256 -c "{checksum.name}"'
        else:
            check = "true"
        rc, _ = self.run("install", f'cd "$HOME/Downloads" && {check} && mkdir -p "$HOME/NIMBUS" && '
                         f'tar -xf "{tarball.name}" -C "$HOME/NIMBUS" && ls "$HOME/NIMBUS"')
        if rc or not (self.sdk / "NIMBUS-SDK.json").is_file():
            self.failures.append(f"install: rc={rc}")
            return None
        return {"artifact": tarball.name, "artifact_sha256": sha256(tarball),
                "manifest_sha256": sha256(self.sdk / "NIMBUS-SDK.json"),
                "checksum_file": checksum.is_file()}

    def write_sources(self):
        def put(path, text):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        put(self.work / "c/hello.c", C_HELLO)
        put(self.work / "cmake/CMakeLists.txt", CMAKE_LISTS)
        put(self.work / "cmake/greet.c", CMAKE_GREET)
        put(self.work / "cmake/main.c", CMAKE_MAIN)
        put(self.work / "cxx/hello.cpp", CXX_HELLO)
        put(self.work / "hello-sdk2/Cargo.toml", RUST_TOML)
        put(self.work / "hello-sdk2/src/main.rs", RUST_MAIN)
        put(self.work / "deps-sdk2/Cargo.toml", DEPS_TOML)
        put(self.work / "deps-sdk2/src/main.rs", DEPS_MAIN)
        put(self.work / "libc-sdk2/Cargo.toml", LIBC_TOML)
        put(self.work / "libc-sdk2/src/main.rs", LIBC_MAIN)
        c_time, rust_time = time_sources()
        put(self.work / "time-c/probe.c", c_time)
        put(self.work / "time-sdk2/Cargo.toml",
            '[package]\nname = "time-sdk2"\nversion = "0.1.0"\nedition = "2024"\n\n[workspace]\n')
        put(self.work / "time-sdk2/src/main.rs", rust_time)

    def builds_and_runs(self):
        env = f'. "$HOME/NIMBUS/{EXPECTED_SDK}/env.sh"'
        w = self.work
        # 1. C through the cc driver (separate compile and link) and through CMake.
        if self.build("build-c-cc", f'{env} && nimbus-cc -O2 -Wall -Werror -c hello.c -o hello.o && '
                      f'nimbus-cc hello.o -o hello-c', w / "c", w / "c/hello-c"):
            self.program("c-cc", w / "c/hello-c", 11, ["sdk2: c via cc, argv0 set -> OK"])
        if self.build("build-c-cmake", f'{env} && cmake -S . -B build -G Ninja '
                      f'-DCMAKE_TOOLCHAIN_FILE="$NIMBUS_SDK_ROOT/share/cmake/nimbus.toolchain.cmake" && '
                      f'cmake --build build', w / "cmake", w / "cmake/build/hello-cmake"):
            self.program("c-cmake", w / "cmake/build/hello-cmake", 12,
                         ["sdk2: c via CMake, static library linked -> OK"])
        # 2. C++ through the c++ driver.
        if self.build("build-cxx", f'{env} && nimbus-c++ -std=c++20 -O2 -Wall hello.cpp -o hello-cxx',
                      w / "cxx", w / "cxx/hello-cxx"):
            self.program("cxx", w / "cxx/hello-cxx", 13,
                         ["sdk2: c++ iostream -> OK", "sdk2: c++ std::thread -> OK",
                          "sdk2: c++ caught exception -> OK", "sdk2: c++ std::filesystem on / ("],
                         fs=True)
        # 3. Rust: plain cargo after env.sh, then the wrapper.
        plain = w / "hello-sdk2/target/aarch64-unknown-kumo/debug/hello-sdk2"
        if self.build("build-rust-plain", f'{env} && cargo build --target aarch64-unknown-kumo',
                      w / "hello-sdk2", plain):
            self.program("rust-plain", plain, 14, ["sdk2: rust plain fn main -> OK"])
        wrapped = w / "hello-sdk2/target/aarch64-unknown-kumo/release/hello-sdk2"
        if self.build("build-rust-wrapper", f'{env} && nimbus-cargo build --release',
                      w / "hello-sdk2", wrapped):
            self.program("rust-wrapper", wrapped, 14, ["sdk2: rust plain fn main -> OK"])
        # 4. serde + serde_json derive from crates.io, with file I/O, Command and sleep.
        deps = w / "deps-sdk2/target/aarch64-unknown-kumo/debug/deps-sdk2"
        if self.build("build-rust-deps", f'{env} && cargo build --target aarch64-unknown-kumo',
                      w / "deps-sdk2", deps):
            self.program("rust-deps", deps, 15,
                         ["sdk2: serde derive + serde_json -> OK", "sdk2: file write/read/remove -> OK",
                          "sdk2: Command child exit 42 -> OK", "sdk2: thread::sleep -> OK"], fs=True)
        # Stretch (T7): a crate that depends on libc with an ordinary requirement.
        libc = w / "libc-sdk2/target/aarch64-unknown-kumo/debug/libc-sdk2"
        rc, _ = self.run("build-rust-libc", f'{env} && cargo build --target aarch64-unknown-kumo',
                         w / "libc-sdk2")
        if rc == 0 and libc.is_file():
            self.program("rust-libc", libc, 16, ["sdk2: libc crate write -> OK (getpid "],
                         gated=False)
        else:
            self.programs.append({"program": "rust-libc", "gated": False, "verdict": "BUILD-FAIL",
                                  "status": rc})
        # 5. NS1-d (J971_r37_010): the wall clock from the RTC, through C and through std.
        if self.build("build-c-time", f'{env} && nimbus-cc -O2 probe.c -o c-time', w / "time-c",
                      w / "time-c/c-time"):
            self.program("c-time", w / "time-c/c-time", 0, ["NS1 C REALTIME OK unix="])
        time_rust = w / "time-sdk2/target/aarch64-unknown-kumo/debug/time-sdk2"
        if self.build("build-rust-time", f'{env} && cargo build --target aarch64-unknown-kumo',
                      w / "time-sdk2", time_rust):
            self.program("rust-time", time_rust, 0, ["NS1 STD TIME OK unix=", "pid=", "cwd=/"])
        lock = w / "libc-sdk2/Cargo.lock"
        self.libc_resolved = None
        if lock.is_file():
            text = lock.read_text()
            at = text.find('name = "libc"')
            if at >= 0:
                self.libc_resolved = text[at:text.find("\n\n", at)].strip()

    # -- audits -----------------------------------------------------------------------------
    def path_audit(self):
        """Every produced file and every log; the copied host tools are the stranger's own."""
        skip = {self.home / ".rustup", self.home / ".cargo/bin", self.hostbin}
        hits, scanned = [], 0
        roots = [self.root, self.logs]
        for top in roots:
            for dirpath, dirnames, filenames in os.walk(top):
                here = Path(dirpath)
                dirnames[:] = [d for d in dirnames if here / d not in skip]
                for name in filenames:
                    path = here / name
                    if path.is_symlink():
                        target = os.readlink(path).encode()
                        blobs = [target]
                    else:
                        try:
                            blobs = [path.read_bytes()]
                        except OSError:
                            continue
                    scanned += 1
                    for needle in self.forbidden:
                        if any(needle in blob for blob in blobs):
                            shown = path.relative_to(self.root) if top == self.root else Path("evidence") / path.relative_to(self.out)
                            hits.append({"file": str(shown), "needle": needle.decode()})
        if hits:
            self.failures.append(f"path audit: {len(hits)} hits")
        return {"files_scanned": scanned, "forbidden": [n.decode() for n in self.forbidden],
                "excluded": [str(p.relative_to(self.root)) for p in skip], "hits": hits[:200],
                "hit_count": len(hits)}

    def license_audit(self):
        manifest = json.loads((self.sdk / "NIMBUS-SDK.json").read_text())
        files = manifest["files"]
        index_rel = manifest["licenses"]["index"]
        problems = []
        if sha256(self.sdk / index_rel) != manifest["licenses"]["sha256"]:
            problems.append("LICENSES/index.json sha256 differs from the manifest")
        index = json.loads((self.sdk / index_rel).read_text())
        components = index["components"]
        notices = 0
        for key, component in components.items():
            if not component.get("notices"):
                problems.append(f"{key}: no notice files")
            for rel in component.get("notices", []):
                notices += 1
                want = component.get("notice_sha256", {}).get(rel)
                path = self.sdk / rel
                if not path.is_file():
                    problems.append(f"{key}: missing {rel}")
                elif rel not in files:
                    problems.append(f"{key}: {rel} absent from the manifest")
                elif sha256(path) != files[rel]["sha256"] or (want and want != files[rel]["sha256"]):
                    problems.append(f"{key}: {rel} hash mismatch")
        for crate in sorted(p.name for p in (self.sdk / "vendor").iterdir() if p.is_dir()):
            if f"sdk/{crate}" not in components and not any(k.endswith("/" + crate) for k in components):
                problems.append(f"vendor/{crate}: no license component")
        for required in ("relibc", "openlibm", "dlmalloc-rs", "llvm-libcxx", "llvm-libcxxabi",
                         "llvm-libunwind", "kumo-rt", "kumo-abi", "kumo-ipc"):
            if required not in components:
                problems.append(f"required component {required} missing")
        # J971_r37_010: J971_r37_009 renamed the one `admitted-libc` component to one
        # `admitted/<dir>` per fixed admission; require exactly that, for every admitted crate.
        admitted = json.loads((self.sdk / "ADMISSIONS.json").read_text())["crates"]
        if not admitted:
            problems.append("ADMISSIONS.json lists no admitted crates")
        for pin in admitted:
            key = "admitted/" + Path(pin["path"]).name
            if key not in components:
                problems.append(f"required component {key} missing")
        std_notice = index.get("rust_std_notices")
        if not std_notice or not (self.sdk / std_notice).is_file():
            problems.append("Rust std notice missing")
        # J970_r36_001: every initrd entry of every shipped boot image carries a classification
        # whose components exist (the boot images are whole systems with third-party assets).
        payloads = index.get("payloads", {})
        unresolved = index.get("unresolved", {})
        generic = {"kumo", "relibc", "rust-std-deps", "boot-deps"}
        initrds = sorted(self.sdk.glob("boot/EFI/KUMO/initrd.img")) + sorted(self.sdk.glob("boards/*/EFI/KUMO/initrd.img"))
        classified = 0
        for initrd in initrds:
            rel = initrd.relative_to(self.sdk).as_posix()
            data = initrd.read_bytes()
            names = [data[16 + i * 80:16 + i * 80 + 64].split(b"\0", 1)[0].decode()
                     for i in range(int.from_bytes(data[12:16], "little"))]
            table = payloads.get(rel, {}).get("initrd", {}) if isinstance(payloads.get(rel), dict) else {}
            for name in names:
                keys = table.get(name)
                if keys is None:
                    problems.append(f"{rel}: initrd entry {name} unclassified")
                    continue
                classified += 1
                for key in keys:
                    if key not in components and key not in generic and key not in unresolved:
                        problems.append(f"{rel}: {name} names unknown component {key}")
        if not initrds:
            problems.append("no boot initrd found")
        unlisted = [rel for rel in files if rel.startswith("LICENSES/") and not (self.sdk / rel).is_file()]
        problems += [f"manifest lists absent {rel}" for rel in unlisted]
        if problems:
            self.failures.append(f"license audit: {len(problems)} problems")
        return {"components": len(components), "notice_files": notices,
                "initrds": [p.relative_to(self.sdk).as_posix() for p in initrds],
                "initrd_entries_classified": classified, "unresolved": unresolved,
                "vendor_crates": len([p for p in (self.sdk / "vendor").iterdir() if p.is_dir()]),
                "problems": problems}

    def install_audit(self):
        """The unpacked tree equals the manifest: every file, size, mode and hash."""
        manifest = json.loads((self.sdk / "NIMBUS-SDK.json").read_text())
        problems = []
        for rel, meta in manifest["files"].items():
            path = self.sdk / rel
            if "symlink" in meta:
                if not path.is_symlink() or os.readlink(path) != meta["symlink"]:
                    problems.append(f"{rel}: symlink differs")
                continue
            if not path.is_file():
                problems.append(f"{rel}: missing")
                continue
            if "size" in meta and path.stat().st_size != meta["size"]:
                problems.append(f"{rel}: size")
            if "mode" in meta and format(path.stat().st_mode & 0o777, "o") != meta["mode"]:
                problems.append(f"{rel}: mode")
            if "sha256" in meta and sha256(path) != meta["sha256"]:
                problems.append(f"{rel}: sha256")
        if problems:
            self.failures.append(f"install audit: {len(problems)} problems")
        return {"entries": len(manifest["files"]), "problems": problems[:100]}

    def host(self):
        def out(*cmd):
            try:
                return subprocess.run(list(cmd), capture_output=True, text=True,
                                      env={"PATH": self.env["PATH"], "HOME": self.env["HOME"]}).stdout.strip()
            except OSError as error:
                return str(error)
        return {"macos": platform.mac_ver()[0], "machine": platform.machine(),
                "python3": out("/usr/bin/python3", "--version"),
                "shell": "/bin/zsh -f", "path": self.env["PATH"].replace(str(self.root), "$ROOT"),
                "rustc": out("rustc", f"+{TOOLCHAIN}", "--version"),
                "qemu": out(str(self.hostbin / "qemu-system-aarch64"), "--version").splitlines()[0],
                "cmake": out(str(self.hostbin / "cmake"), "--version").splitlines()[0],
                "ninja": out(str(self.hostbin / "ninja"), "--version")}

    def main(self):
        print(f"nimbus-sdk2-proof: scratch {self.root}", flush=True)
        report = {"schema": 1, "plan": "PLAN/027 SDK2", "scratch_root": str(self.root),
                  "started": time.strftime("%Y-%m-%dT%H:%M:%S%z")}
        report["host_tools"] = self.stage_host_tools()
        report["host"] = self.host()
        report["sdk"] = self.install()
        if report["sdk"]:
            report["install_audit"] = self.install_audit()
            report["license_audit"] = self.license_audit()
            self.write_sources()
            self.builds_and_runs()
            report["libc_resolved"] = self.libc_resolved
        report["steps"] = self.steps
        report["programs"] = self.programs
        report["path_audit"] = self.path_audit()
        if self.args.diagnose_with:
            self.failures.append("diagnostic run: extra host tools " + ",".join(self.args.diagnose_with))
        report["diagnose_with"] = self.args.diagnose_with
        report["failures"] = self.failures
        report["passed"] = not self.failures
        (self.out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        for name in ("c", "cmake", "cxx", "hello-sdk2", "deps-sdk2", "libc-sdk2"):
            for pattern in ("*.c", "*.cpp", "CMakeLists.txt", "Cargo.toml", "Cargo.lock", "src/main.rs"):
                for path in (self.work / name).glob(pattern):
                    dest = self.out / "sources" / name / path.relative_to(self.work / name)
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copy2(path, dest)
        if self.args.keep:
            print(f"nimbus-sdk2-proof: kept {self.root}", flush=True)
        else:
            shutil.rmtree(self.root, ignore_errors=True)
        for failure in self.failures:
            print(f"FAIL {failure}", flush=True)
        if self.failures:
            print("NIMBUS-SDK2 PROOF FAILED", flush=True)
            return 1
        sdk = report["sdk"]
        print(f"NIMBUS-SDK2 PROOF OK: {len(self.programs)} programs from {sdk['artifact']} "
              f"(manifest {sdk['manifest_sha256'][:16]}), 0 builder-path hits in "
              f"{report['path_audit']['files_scanned']} files", flush=True)
        return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--artifact", type=Path, required=True, help="the SDK .tar.zst (its .sha256 beside it)")
    parser.add_argument("--out", type=Path, required=True, help="new evidence directory")
    parser.add_argument("--keep", action="store_true", help="keep the scratch HOME for inspection")
    parser.add_argument("--diagnose-with", action="append", default=[], metavar="TOOL",
                        help="diagnosis only: also expose this Homebrew tool; the run can never pass")
    sys.exit(Proof(parser.parse_args()).main())


if __name__ == "__main__":
    main()
