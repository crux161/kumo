#!/usr/bin/env python3
#J962_r28_001
"""Prove native LLVM BitWriter/Analysis and native llvm-as + llvm-dis (SH9-d10) on Orange Pi 5 Plus over PXE."""
import argparse
import hashlib
import importlib.util
import json
import os
import runpy
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LABEL = "SH9-d10 LLVM BitWriter"
BEGIN = LABEL + " begin"
END = "sh9-d10-after-launch"
RECORDS = (
    "SH9-d10: in-process bitcode is deterministic and byte-identical to host LLVM 22.1.8 llvm-as -> OK",
    "SH9-d10: native bitcode reads back exactly as host bitcode does, and rewrites stably -> OK",
    "SH9-d10: a two-module bitcode file with symbol and string tables lists both modules -> OK",
    "SH9-d10: LoopInfo, ScalarEvolution trip count 16 and TargetLibraryInfo for aarch64-unknown-kumo -> OK",
    "SH9-d10: native llvm-as writes host-identical bitcode, native llvm-dis turns it back into the same IR -> OK",
    "SH9-d10: native llvm-as reports LLVM 22.1.8 and rejects malformed IR with a diagnostic -> OK",
    "SH9-d10: files removed -> OK",
    LABEL + " green",
)
COMMANDS = b"dmesg -n 6\nrelibc sh9-d10\necho sh9-d10-after-launch\n"


def load_board():
    spec = importlib.util.spec_from_file_location("sh3e", ROOT / "scripts/metal-sh3e.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def stop_services(pxehost, tio_pid, master):
    errors = []
    if pxehost is not None:
        try:
            pxehost.terminate()
        except ProcessLookupError:
            pass
        try:
            pxehost.wait(timeout=5)
        except subprocess.TimeoutExpired:
            try:
                pxehost.kill()
            except ProcessLookupError:
                pass
            pxehost.wait(timeout=5)
        except Exception as error:
            errors.append(str(error))
    if tio_pid is not None:
        try:
            os.kill(tio_pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            os.waitpid(tio_pid, 0)
        except ChildProcessError:
            pass
        except Exception as error:
            errors.append(str(error))
    if master is not None:
        try:
            os.close(master)
        except OSError:
            pass
    if errors:
        raise RuntimeError("; ".join(errors))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, default=ROOT / "build/verification/r28/sh9-d10-metal")
    parser.add_argument("--image", type=Path, default=ROOT / "build/images/orange-pi-5-plus")
    parser.add_argument("--pxehost", type=Path, default=ROOT / "build/tools/pxehost-kumo")
    parser.add_argument("--proof", type=Path, default=ROOT / "build/verification/r28/sh9-d10/llvm-bitwriter-smoke")
    parser.add_argument("--timeout", type=float, default=900)
    args = parser.parse_args()
    board = load_board()
    image, pxehost_bin, proof = args.image.resolve(), args.pxehost.resolve(), args.proof.resolve()
    proof_json = proof.with_name("proof.json")
    if shutil.which("tio") is None or not pxehost_bin.is_file() or not image.is_dir():
        sys.exit("needs tio, pxehost and Orange Pi image")
    if not proof.is_file() or not proof_json.is_file():
        sys.exit(f"missing QEMU-proven SH9-d10 artifact or proof.json beside {proof}")
    proof_record = json.loads(proof_json.read_text())
    if (proof_record.get("passed") is not True or proof_record.get("boots", {}).get("qemu") != "PASS"
            or proof_record.get("elf_sha256") != sha(proof)):
        sys.exit("SH9-d10 ELF lacks matching QEMU proof")

    volume = proof.with_name("proof-fat32.img")
    tools = {name: proof.with_name(name) for name in ("llvm-as", "llvm-dis")}
    if (not volume.is_file() or not all(path.is_file() for path in tools.values())
            or proof_record.get("fat_sha256") != sha(volume)
            or proof_record.get("native_tools_sha256") != {name: sha(path) for name, path in tools.items()}):
        sys.exit("SH9-d10 native tools or RAM FAT volume differ from their QEMU proof")

    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=True)
    tftp = work / "tftp"
    if tftp.exists():
        sys.exit(f"refusing to replace existing staged tree: {tftp}")
    stage = runpy.run_path(str(ROOT / "scripts/llvm-bitwriter-smoke.py"))
    stage["stage_image"](image, tftp, proof, volume, COMMANDS)
    # PXE requests the top-level NBP; always use this image's own loader. — KESTREL
    shutil.copyfile(tftp / "EFI/BOOT/BOOTAA64.EFI", tftp / "bootaa64.efi")
    board.SOURCE_IMAGE = image
    board.PXEHOST = pxehost_bin
    log = work / "serial.log"
    manifest = {
        "proof": "SH9-d10 LLVM BitWriter/Analysis/ProfileData/FrontendHLSL over the SH9-d9 closure, native llvm-as + llvm-dis round trip (RAM FAT; nothing persistent)",
        "board": "Orange Pi 5 Plus",
        "proof_elf_sha256": sha(proof),
        "fat_sha256": sha(volume),
        "native_tools_sha256": {name: sha(path) for name, path in tools.items()},
        "qemu_proof_json_sha256": sha(proof_json),
        "staged_initrd_sha256": sha(tftp / "EFI/KUMO/initrd.img"),
        "pxe_loader_sha256": sha(tftp / "bootaa64.efi"),
        "pxehost": str(pxehost_bin),
        "serial": board.SERIAL,
    }
    pxehost = None
    tio_pid = None
    master = None
    try:
        pxehost = board.start_pxehost(tftp, work / "pxehost.log")
        tio_pid, master = board.start_tio(log)
        try:
            board.wake_board(log)
        except RuntimeError:
            # The firmware's timed UEFI menu can auto-start PXE while the shared
            # front-page steering helper is still reading redraws. If the serial
            # transcript proves that PXE is already active, keep hosting its tree.
            capture = board.capture_text(log)
            if board.classify(capture) == "firmware-net":
                manifest["wake_fallback"] = "UEFI had already started PXE"
            elif "NBP file downloaded successfully" in capture or "NIJIGUMO Boot Loader" in capture:
                # The firmware's own boot order can PXE-load Nijigumo from this pxehost before
                # the steering helper reads a known state; then the boot is already ours, so keep
                # hosting it rather than tear the server down under a loading kernel. — TEAL
                manifest["wake_fallback"] = "Nijigumo was already loading from this pxehost"
            elif "PCIe:" in capture or "BdsWait" in capture:
                # A board just power-cycled is still in firmware bring-up: its boot order
                # reaches PXE by itself, so host and wait out the proof timeout. — TEAL
                manifest["wake_fallback"] = "firmware still booting; its boot order reaches PXE"
            else:
                raise
        board.wait_for(END, log, args.timeout)
        deadline = time.monotonic() + 90
        captured = ""
        while time.monotonic() < deadline:
            captured = board.capture_text(log)
            end_at = captured.rfind(END)
            if end_at >= 0 and "INDRA login:" in captured[end_at:]:
                break
            time.sleep(0.2)
        else:
            raise RuntimeError("no INDRA login after the SH9-d10 suite returned")
        transcript = board.log_whole(log)
        board.validate(transcript, RECORDS, BEGIN, END, login_text=captured)
        start_at = transcript.index(BEGIN)
        end_at = transcript.index(END, start_at)
        window = transcript[start_at:end_at]
        if "TOWER" in window or "FAILED" in window:
            raise RuntimeError("fault or failure record inside the SH9-d10 proof window")
        positions = [window.index(BEGIN)] + [window.index(record) for record in RECORDS]
        if any(window.count(record) != 1 for record in RECORDS) or positions != sorted(positions):
            raise RuntimeError("SH9-d10 records are duplicated or out of order")
        manifest.update(passed=True, proof_window="clean", login_returned=True)
        print("SH9-d10 Orange Pi 5 Plus metal green", flush=True)
    except BaseException as error:
        manifest.update(passed=False, error=str(error))
        raise
    finally:
        try:
            stop_services(pxehost, tio_pid, master)
        except Exception as error:
            manifest["cleanup_error"] = str(error)
            manifest["passed"] = False
        if log.is_file():
            manifest["serial_log_sha256"] = sha(log)
        (work / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")


if __name__ == "__main__":
    main()
