#!/usr/bin/env python3
#J973_r39_001
"""Fetch the pinned uutils coreutils, apply the KUMO port, and build its multicall binary.

The port is a rule, not a vendored fork (README.md): every `target_os = "linux"` in the
workspace's sources and manifests also names `kumo`, except the Linux-only kernel interfaces
listed in KEEP_LINUX and REVERT, plus one multicall hunk for `#!` stubs.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
PIN = json.loads((ROOT / "toolchain/uutils/SOURCE.lock").read_text())

LINUX = 'target_os = "linux"'
KUMO = 'any(target_os = "linux", target_os = "kumo")'

# Whole files whose Linux arms read /proc or splice(2) pipes: KUMO has neither.
KEEP_LINUX = {
    "src/uucore/src/lib/features/parser/parse_size.rs",  # procfs meminfo
    "src/uu/yes/src/yes.rs",  # vmsplice/tee(2) fast path
    "src/uu/nproc/src/nproc.rs",  # cgroup quota from /proc; KUMO takes std's available_parallelism
}

# (file, KUMO-admitted text, restored text, expected count): single Linux-only sites.
REVERT = [
    ("src/uucore/Cargo.toml",
     "[target.'cfg(" + KUMO + ")'.dependencies]\nprocfs",
     "[target.'cfg(" + LINUX + ")'.dependencies]\nprocfs", 1),
    # tee(2) between pipes.
    ("src/uu/tee/src/tee.rs",
     "any(" + KUMO + ', target_os = "android")',
     "any(" + LINUX + ', target_os = "android")', 2),
    # sysinfo(2) total RAM.
    ("src/uu/sort/src/buffer_hint.rs",
     "any(" + KUMO + ', target_os = "android")',
     "any(" + LINUX + ', target_os = "android")', 2),
    # rustix's RawDir reads with raw getdents64; KUMO lists directories through
    # fdopendir/readdir, the portable nix::dir arm (rm -r, du, cp -r, chmod -R).
] + [
    ("src/uucore/src/lib/features/safe_traversal.rs", head + KUMO + tail + line,
     head + LINUX + tail + line, 1)
    for head, tail, line in [
        ("#[cfg(not(any(", ', target_os = "android")))]\n', "use nix::dir::Dir;"),
        ("#[cfg(any(", ', target_os = "android"))]\n', "const READ_DIR_BUF_SIZE"),
        ("// Helper function to read directory entries using rustix.\n#[cfg(any(",
         ', target_os = "android"))]', ""),
        ("// Helper function to read directory entries using nix.\n#[cfg(not(any(",
         ', target_os = "android")))]', ""),
    ]
]

MULTICALL_OLD = """        uucore::set_utility_is_second_arg();
        args.next()
"""
MULTICALL_NEW = """        uucore::set_utility_is_second_arg();
        // KUMO: a `#!/path/to/coreutils` stub runs us as `coreutils /path/to/<util> ...`:
        // dispatch on the stub's file name, as busybox does for its applets.
        args.next().map(|util| match std::path::Path::new(&util).file_name() {
            Some(name) if util.as_encoded_bytes().contains(&b'/') => name.to_os_string(),
            _ => util,
        })
"""


def port(source):
    """Apply the KUMO port to a pristine checkout; return the number of files changed."""
    changed = set()
    paths = [source / "Cargo.toml", source / "build.rs", *sorted((source / "src").rglob("*"))]
    for path in paths:
        if not path.is_file() or (path.suffix != ".rs" and path.name != "Cargo.toml"):
            continue
        rel = path.relative_to(source).as_posix()
        if rel in KEEP_LINUX:
            continue
        before = path.read_text()
        after = before.replace(LINUX, KUMO)
        if after != before:
            path.write_text(after)
            changed.add(rel)
    for rel, admitted, restored, count in REVERT:
        path = source / rel
        text = path.read_text()
        if text.count(admitted) != count:
            raise SystemExit(f"uutils port: {rel}: expected {count} of {admitted!r}")
        path.write_text(text.replace(admitted, restored))
    path = source / "src/bin/coreutils.rs"
    text = path.read_text()
    if text.count(MULTICALL_OLD) != 1:
        raise SystemExit("uutils port: multicall anchor moved")
    path.write_text(text.replace(MULTICALL_OLD, MULTICALL_NEW))
    changed.add("src/bin/coreutils.rs")
    return len(changed)


def utilities(target):
    """The utility names compiled into the multicall binary, from its generated map."""
    maps = list((target / "aarch64-unknown-kumo/release/build").glob("coreutils-*/out/uutils_map.rs"))
    if len(maps) != 1:
        raise SystemExit(f"uutils port: expected one uutils_map.rs, found {len(maps)}")
    names = re.findall(r'^\s*\("([^"]+)", \(', maps[0].read_text(), re.M)
    if not names:
        raise SystemExit("uutils port: empty utility map")
    return sorted(names)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--sdk", type=Path, required=True)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--cargo-home", type=Path, help="reuse a Cargo home (default: a fresh one)")
    a = p.parse_args()
    sdk, out = a.sdk.resolve(), a.out.resolve()
    cargo = sdk / "bin/nimbus-cargo"
    if not cargo.is_file():
        raise SystemExit(f"uutils port: no NIMBUS SDK at {sdk}")
    out.mkdir(parents=True, exist_ok=False)
    # Cargo reads .cargo/config from ancestors; this checkout's vendor replacement would
    # capture the consumer graph. Work outside the KUMO tree, as the brush build does.
    work = Path(tempfile.mkdtemp(prefix="nimbus-uutils-"))
    (out / "work.txt").write_text(str(work) + "\n")
    source = work / "source"
    git = ["git", "-C", str(source)]
    source.mkdir()
    subprocess.run([*git, "init", "-q"], check=True)
    subprocess.run([*git, "fetch", "-q", "--depth=1", PIN["repository"], PIN["revision"]], check=True)
    subprocess.run([*git, "checkout", "-q", "FETCH_HEAD"], check=True)
    revision = subprocess.check_output([*git, "rev-parse", "HEAD"], text=True).strip()
    if revision != PIN["revision"]:
        raise SystemExit(f"uutils port: fetched {revision}, pinned {PIN['revision']}")
    files = port(source)

    env = os.environ.copy()
    for key in ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER",
                "CARGO_PROFILE_RELEASE_LTO"]:
        env.pop(key, None)
    for key, tool in [("CC", "nimbus-cc"), ("CXX", "nimbus-c++"), ("AR", "nimbus-ar")]:
        env[key + "_aarch64_unknown_kumo"] = str(sdk / "bin" / tool)
    env["CARGO_HOME"] = str(a.cargo_home.resolve() if a.cargo_home else work / "cargo-home")
    env["CARGO_TARGET_DIR"] = str(out / "target")
    with (out / "build.log").open("w") as log:
        for spec, version in PIN["lock_pins"]:
            subprocess.run([str(cargo), "update", "-p", spec, "--precise", version], cwd=source,
                           env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
        subprocess.run([str(cargo), "build", "--release", "--no-default-features", "--features",
                        ",".join(PIN["features"]), "--bin", PIN["binary"]], cwd=source, env=env,
                       stdout=log, stderr=subprocess.STDOUT, check=True)
    diff = subprocess.check_output([*git, "diff", "HEAD"])
    (out / "kumo.diff").write_bytes(diff)
    elf = out / "target/aarch64-unknown-kumo/release" / PIN["binary"]
    shutil.copy2(elf, out / "coreutils.elf")
    names = utilities(out / "target")
    (out / "utils.txt").write_text("".join(name + "\n" for name in names))
    record = {
        "pin": PIN,
        "revision": revision,
        "ported_files": files,
        "diff_sha256": hashlib.sha256(diff).hexdigest(),
        "elf_sha256": hashlib.sha256((out / "coreutils.elf").read_bytes()).hexdigest(),
        "utilities": len(names),
    }
    (out / "source.json").write_text(json.dumps(record, indent=2) + "\n")
    print(f"uutils: {len(names)} utilities, {files} ported files -> {out / 'coreutils.elf'}")


if __name__ == "__main__":
    main()
