#!/usr/bin/env python3
#J961_r27_001
"""Build and prove the native LLVM debug-info libraries (SH9-d9) on a native KUMO image."""
import argparse
import hashlib
import json
from pathlib import Path
import runpy
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
LABEL = "SH9-d9 LLVM debug info"
GREEN = (LABEL + " green").encode()
COMMANDS = b"dmesg -n 6\nrelibc sh9-d9\necho sh9-d9-after-launch\n"
RECORDS = tuple(line.encode() for line in (
    "SH9-d9: DWARF 5 unit, three subprograms, one inlined site and the line table -> OK",
    "SH9-d9: Symbolize code, two inlined frames and data from the volume; missing module refused -> OK",
    "SH9-d9: DWARF -> GSYM -> encode -> reload, function and inlined lookups match -> OK",
    "SH9-d9: CodeView types in a natively written PDB (MSF, info, DBI, TPI), read back -> OK",
    "SH9-d9: BTF line info and struct types, and Symbolize on the BPF object -> OK",
    "SH9-d9: thread_local destructors run at thread exit (__cxa_thread_atexit) -> OK",
    "SH9-d9: files removed -> OK",
    LABEL + " green",
))


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def check_records(transcript):
    """Every record exactly once, in order, after the begin marker and before the end marker."""
    begin, end = (LABEL + " begin").encode(), b"sh9-d9-after-launch"
    if transcript.count(begin) != 1:
        raise RuntimeError("SH9-d9 begin marker missing or duplicated")
    proof = transcript.split(begin, 1)[1].split(end, 1)[0]
    positions = [proof.find(marker) for marker in RECORDS]
    if any(proof.count(marker) != 1 for marker in RECORDS) or positions != sorted(positions):
        raise RuntimeError("SH9-d9 records are missing, duplicated, or out of order")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--run", action="store_true", help="boot the proof once under UEFI QEMU")
    action.add_argument("--stage", type=Path, metavar="DIR", help="stage a separate ESP for a later metal run")
    parser.add_argument("--image", type=Path, default=ROOT / "build/images/qemu-virt-aarch64")
    parser.add_argument("--sysroot", type=Path, default=ROOT / "target/kumo-sysroot")
    parser.add_argument("--out", type=Path, default=ROOT / "target/llvm-debuginfo")
    parser.add_argument("--libcxx-out", type=Path, default=ROOT / "target/cxx-libcxx")
    parser.add_argument("--eh-out", type=Path, default=ROOT / "target/cxx-eh")
    parser.add_argument("--evidence", type=Path, default=ROOT / "build/verification/r27/sh9-d9")
    parser.add_argument("--tblgen", type=Path, help="matching LLVM 22.1.8 llvm-tblgen")
    parser.add_argument("--timeout", type=float, default=180)
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    build = [sys.executable, ROOT / "toolchain/llvm/build-debuginfo.py", "--sysroot", args.sysroot, "--out", args.out,
             "--libcxx-out", args.libcxx_out, "--eh-out", args.eh_out]
    if args.tblgen:
        build += ["--tblgen", args.tblgen]
    subprocess.run(list(map(str, build)), check=True)
    out = args.out.resolve()
    elf = evidence / "llvm-debuginfo-smoke"
    manifest = json.loads((out / "manifest.json").read_text())
    for name in ("llvm-debuginfo-smoke", "manifest.json", "undefined.txt", "link.map"):
        shutil.copyfile(out / name, evidence / name)
    for name in manifest["archives_sha256"]:
        shutil.copyfile(out / "install/lib" / name, evidence / name)
    shutil.copyfile(out / "install/lib/libkumo-builtins.a", evidence / "libkumo-builtins.a")
    for name in ("fixtures", "generated"):
        shutil.copytree(out / name, evidence / name, dirs_exist_ok=True)
    runtime = evidence / "runtime"
    runtime.mkdir(exist_ok=True)
    for name in ("libc++.a", "libc++abi.a", "libunwind.a"):
        shutil.copyfile(args.libcxx_out.resolve() / "install/lib" / name, runtime / name)
    shutil.copyfile(args.sysroot.resolve() / "lib/libc.a", runtime / "libc.a")
    result = {"elf_sha256": sha(elf), "boots": {}}
    helpers = runpy.run_path(str(ROOT / "scripts/cxx-smoke.py"))
    try:
        if args.run:
            transcript = helpers["boot"](args.image.resolve(), args.timeout, elf=elf,
                                         label=LABEL, green=GREEN, tag="sh9-d9", commands=COMMANDS)
            check_records(transcript)
            (evidence / "qemu-serial.log").write_bytes(transcript)
            result["boots"]["qemu"] = "PASS"
            result["serial_sha256"] = sha(evidence / "qemu-serial.log")
            print("SH9-d9 LLVM debug info QEMU green", flush=True)
        else:
            stage = args.stage.resolve()
            helpers["stage_image"](args.image.resolve(), stage, elf, COMMANDS)
            result["staged_tree"] = str(stage)
            print(f"SH9-d9 LLVM debug info staged: {stage}", flush=True)
    except BaseException as error:
        result["passed"] = False
        result["error"] = str(error)
        raise
    else:
        result["passed"] = True
    finally:
        (evidence / "proof.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
