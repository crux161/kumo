#!/usr/bin/env python3
#J962_r28_001
"""Build and prove native LLVM BitWriter/Analysis and upstream llvm-as + llvm-dis (SH9-d10) on native KUMO."""
import argparse
import hashlib
import json
from pathlib import Path
import runpy
import shutil
import subprocess
import struct
import time
import sys

ROOT = Path(__file__).resolve().parent.parent
LABEL = "SH9-d10 LLVM BitWriter"
GREEN = (LABEL + " green").encode()
COMMANDS = b"dmesg -n 6\nrelibc sh9-d10\necho sh9-d10-after-launch\n"
RECORDS = tuple(line.encode() for line in (
    "SH9-d10: in-process bitcode is deterministic and byte-identical to host LLVM 22.1.8 llvm-as -> OK",
    "SH9-d10: native bitcode reads back exactly as host bitcode does, and rewrites stably -> OK",
    "SH9-d10: a two-module bitcode file with symbol and string tables lists both modules -> OK",
    "SH9-d10: LoopInfo, ScalarEvolution trip count 16 and TargetLibraryInfo for aarch64-unknown-kumo -> OK",
    "SH9-d10: native llvm-as writes host-identical bitcode, native llvm-dis turns it back into the same IR -> OK",
    "SH9-d10: native llvm-as reports LLVM 22.1.8 and rejects malformed IR with a diagnostic -> OK",
    "SH9-d10: files removed -> OK",
    LABEL + " green",
))
TOOLS = (("llvm-as", "AS.ELF"), ("llvm-dis", "DIS.ELF"))


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def check_records(transcript):
    """Every proof record exactly once, in order, within the launch window."""
    begin, end = (LABEL + " begin").encode(), b"sh9-d10-after-launch"
    if transcript.count(begin) != 1 or transcript.count(end) != 1:
        raise RuntimeError("expected one BitWriter proof window")
    start, stop = transcript.index(begin) + len(begin), transcript.index(end)
    if stop <= start:
        raise RuntimeError("BitWriter launch returned before its begin record")
    proof = transcript[start:stop]
    positions = [proof.find(marker) for marker in RECORDS]
    if (any(proof.count(marker) != 1 for marker in RECORDS) or positions != sorted(positions)
            or b"TOWER" in proof or b"FAILED" in proof):
        raise RuntimeError("LLVM BitWriter records are missing, duplicated, or out of order")



def make_volume(tools, destination):
    """The proof's own RAM volume with room for both native tools (`tools`: path -> volume name). — TEAL"""
    programs = {name: Path(shutil.which(name)).absolute() if shutil.which(name) else None
                for name in ("mformat", "mcopy", "mmd")}
    if not all(programs.values()):
        raise RuntimeError("mtools (mformat, mcopy, mmd) is required for the disposable proof volume")
    with destination.open("wb") as file:
        file.truncate(48 * 1024 * 1024)
    def run(name, *arguments):
        subprocess.run([str(programs[name]), "-i", str(destination), *map(str, arguments)], check=True)
    run("mformat", "-F", "-c", "1", "-N", "0x53483130", "-v", "SH9D10", "::")
    # KUMO's RAM fixture has no BIOS boot code. Match its marker in both BPBs. — TEAL
    with destination.open("r+b") as file:
        header = file.read(512)
        backup = struct.unpack_from("<H", header, 0x32)[0]
        for offset in (0, backup * 512):
            file.seek(offset)
            file.write(b"\xeb\xfe\x90")
    run("mmd", "::/EFI", "::/EFI/BOOT")
    hello = destination.with_name("hello.txt")
    hello.write_bytes(b"hello!")
    esp = destination.with_name("esp.txt")
    esp.write_bytes(b"esp-ok")
    run("mcopy", hello, "::/HELLO.TXT")
    run("mcopy", esp, "::/EFI/BOOT/BOOTAA64.EFI")
    for tool, name in tools.items():
        run("mcopy", tool, "::/" + name)
        extracted = destination.with_name(name.lower() + "-readback.elf")
        run("mcopy", "::/" + name, extracted)
        if sha(extracted) != sha(tool):
            raise RuntimeError(f"native {tool.name} bytes changed in the proof FAT volume")
        extracted.unlink()
    return {"sha256": sha(destination), "bytes": destination.stat().st_size,
            "tools_sha256": {name: sha(tool) for tool, name in tools.items()}, "mtools": {name: {"path": str(path), "sha256": sha(path)}
                                                  for name, path in programs.items()}}


def stage_image(source, destination, elf, volume, commands=COMMANDS):
    helpers = runpy.run_path(str(ROOT / "scripts/cxx-smoke.py"))
    helpers["stage_image"](source, destination, elf, commands)
    path = destination / "EFI/KUMO/initrd.img"
    original = path.read_bytes()
    count = struct.unpack_from("<I", original, 12)[0]
    out = bytearray(original[:16 + 80 * count])
    found = False
    for index in range(count):
        entry = 16 + index * 80
        name = original[entry:entry + 64].split(b"\0", 1)[0]
        offset, size = struct.unpack_from("<QQ", original, entry + 64)
        data = original[offset:offset + size]
        if name == b"bin/fat32.img":
            data = volume.read_bytes()
            found = True
        struct.pack_into("<QQ", out, entry + 64, len(out), len(data))
        out.extend(data)
    if not found:
        raise RuntimeError("proof image has no RAM FAT volume to replace")
    path.write_bytes(out)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--run", action="store_true", help="boot the proof once under UEFI QEMU")
    action.add_argument("--stage", type=Path, metavar="DIR", help="stage a separate ESP for a later metal run")
    parser.add_argument("--image", type=Path, default=ROOT / "build/images/qemu-virt-aarch64")
    parser.add_argument("--sysroot", type=Path, default=ROOT / "target/kumo-sysroot")
    parser.add_argument("--out", type=Path, default=ROOT / "target/llvm-bitwriter")
    parser.add_argument("--libcxx-out", type=Path, default=ROOT / "target/cxx-libcxx")
    parser.add_argument("--eh-out", type=Path, default=ROOT / "target/cxx-eh")
    parser.add_argument("--evidence", type=Path, default=ROOT / "build/verification/r28/sh9-d10")
    parser.add_argument("--tblgen", type=Path, help="matching LLVM 22.1.8 llvm-tblgen")
    parser.add_argument("--timeout", type=float, default=240)
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    build = [sys.executable, ROOT / "toolchain/llvm/build-bitwriter.py", "--sysroot", args.sysroot, "--out", args.out,
             "--libcxx-out", args.libcxx_out, "--eh-out", args.eh_out]
    if args.tblgen:
        build += ["--tblgen", args.tblgen]
    subprocess.run(list(map(str, build)), check=True)
    out = args.out.resolve()
    elf = evidence / "llvm-bitwriter-smoke"
    manifest = json.loads((out / "manifest.json").read_text())
    for name in ("llvm-bitwriter-smoke", "llvm-as", "llvm-as.map", "llvm-dis", "llvm-dis.map", "manifest.json", "undefined.txt", "link.map"):
        shutil.copyfile(out / name, evidence / name)
    for name in manifest["archives_sha256"]:
        shutil.copyfile(out / "install/lib" / name, evidence / name)
    shutil.copytree(out / "fixtures", evidence / "fixtures", dirs_exist_ok=True)
    runtime = evidence / "runtime"
    runtime.mkdir(exist_ok=True)
    for name in ("libc++.a", "libc++abi.a", "libunwind.a"):
        shutil.copyfile(args.libcxx_out.resolve() / "install/lib" / name, runtime / name)
    shutil.copyfile(args.sysroot.resolve() / "lib/libc.a", runtime / "libc.a")
    volume = evidence / "proof-fat32.img"
    volume_manifest = make_volume({evidence / tool: name for tool, name in TOOLS}, volume)
    (evidence / "volume.json").write_text(json.dumps(volume_manifest, indent=2) + "\n")
    shutil.copytree(out / "generated", evidence / "generated", dirs_exist_ok=True)
    result = {"elf_sha256": sha(elf), "fat_sha256": sha(volume), "native_tools_sha256": {tool: sha(evidence / tool) for tool, _ in TOOLS}, "boots": {}}
    helpers = runpy.run_path(str(ROOT / "scripts/cxx-smoke.py"))
    try:
        if args.run:
            prepared = evidence / f"prepared-image-{time.time_ns()}"
            stage_image(args.image.resolve(), prepared, elf, volume)
            transcript = helpers["boot"](prepared, args.timeout, elf=elf,
                                         label=LABEL, green=GREEN, tag="sh9-d10", commands=COMMANDS)
            check_records(transcript)
            if b"sector 0 BPB  via sora   OK" not in transcript:
                raise RuntimeError("RAM FAT boot probe did not pass")
            (evidence / "qemu-serial.log").write_bytes(transcript)
            result["boots"]["qemu"] = "PASS"
            result["serial_sha256"] = sha(evidence / "qemu-serial.log")
            print("SH9-d10 LLVM BitWriter QEMU green", flush=True)
        else:
            stage = args.stage.resolve()
            stage_image(args.image.resolve(), stage, elf, volume)
            result["staged_tree"] = str(stage)
            print(f"SH9-d10 LLVM BitWriter staged: {stage}", flush=True)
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
