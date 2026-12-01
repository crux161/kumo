#!/usr/bin/env python3
"""Stage a program for a real board, or read its status from a console capture (PLAN/027 SDK3).

    nimbus-deploy --board opi5 --netboot DIR [--fs] [--file HOST:GUEST]... PROGRAM [-- ARGS...]
    nimbus-deploy --board opi5 --esp DIR     [--fs] [--file HOST:GUEST]... PROGRAM [-- ARGS...]
    nimbus-deploy --status DIR CONSOLE.LOG

--netboot writes a TFTP root: the board payloads, the loader again at the top-level
`bootaa64.efi` the firmware's PXE requests, and NIMBUS-DEPLOY.json. --esp writes the root of
a FAT32 stick or ESP: the removable-media `EFI/BOOT/BOOTAA64.EFI` plus `EFI/KUMO/`. Either
way the program boots as the board's autoexec, and the SDK's runner prints
`NIMBUS-STATUS <token> <code>` on the serial console once the program exits.
--status reads a console capture and exits with that program status (124 when the record is
absent, 125 when it is malformed or repeated).
"""
#J970_r36_001
import argparse
import hashlib
import json
import pathlib
import shutil
import sys

SDK = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(SDK / "libexec"))
import nimbus_stage as stage  # noqa: E402

BOARDS = {"opi5": "orange-pi-5-plus", "orange-pi-5-plus": "orange-pi-5-plus"}
TFTP = {"bootfile": "bootaa64.efi", "dhcp_client_arch": "0x000b (ARM64 UEFI)",
        "blksize": 1468, "windowsize": 4}


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def status(directory, log):
    record = json.loads((pathlib.Path(directory) / "NIMBUS-DEPLOY.json").read_text())
    text = pathlib.Path(log).read_bytes().decode("utf-8", errors="replace")
    code = stage.find_status(text, record["token"])
    if code is None:
        print(f"nimbus-deploy: no NIMBUS-STATUS {record['token']} record in {log}", file=sys.stderr)
        return 124
    if code < 0:
        print("nimbus-deploy: malformed or repeated status record", file=sys.stderr)
        return 125
    print(f"nimbus-deploy: {record['program']['name']} exited with status {code}")
    return code


def main():
    given = sys.argv[1:]
    if given[:1] == ["--status"]:
        if len(given) != 3:
            sys.exit("usage: nimbus-deploy --status DIR CONSOLE.LOG")
        return status(given[1], given[2])
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--board", required=True, choices=sorted(BOARDS), help="target board")
    where = parser.add_mutually_exclusive_group(required=True)
    where.add_argument("--netboot", metavar="DIR", help="write a TFTP root")
    where.add_argument("--esp", metavar="DIR", help="write the root of a FAT32 stick/ESP")
    parser.add_argument("--fs", action="store_true", help="grant disposable scratch storage")
    parser.add_argument("--file", action="append", default=[], metavar="HOST:GUEST",
                        help="stage a file and grant scratch storage")
    parser.add_argument("program")
    options, arguments = stage.split_arguments(parser, given)
    board = BOARDS[options.board]
    payloads = SDK / "boards" / board
    if not (payloads / "EFI/KUMO/initrd.img").is_file():
        parser.error(f"this SDK carries no {board} payloads")
    out = pathlib.Path(options.netboot or options.esp)
    if out.exists() and (not out.is_dir() or any(out.iterdir())):
        parser.error(f"{out} exists and is not an empty directory")
    elf, program = stage.read_program(parser, options.program)
    argv = [elf.name, *arguments]
    packed = stage.pack_argv(parser, argv)
    token = stage.new_token()
    staged = stage.read_staged(parser, options.file)
    grant_fs = options.fs or bool(staged)
    staged["/RUN.CFG"] = stage.run_config(token, grant_fs, argv, packed)

    out.mkdir(parents=True, exist_ok=True)
    shutil.copytree(payloads / "EFI", out / "EFI")
    stage.drop_compressed_initrd(out / "EFI/KUMO")
    stage.stage_initrd(SDK, out / "EFI/KUMO/initrd.img", program, staged)
    if options.netboot:
        shutil.copyfile(out / "EFI/BOOT/BOOTAA64.EFI", out / TFTP["bootfile"])
    sdk = json.loads((SDK / "NIMBUS-SDK.json").read_text()) if (SDK / "NIMBUS-SDK.json").is_file() else {}
    files = {p.relative_to(out).as_posix(): sha256(p) for p in sorted(out.rglob("*")) if p.is_file()}
    record = {
        "schema": 1,
        "sdk": {"name": sdk.get("name"), "version": sdk.get("version"),
                "manifest_sha256": sha256(SDK / "NIMBUS-SDK.json") if (SDK / "NIMBUS-SDK.json").is_file() else None},
        "board": board,
        "mode": "netboot" if options.netboot else "esp",
        "program": {"name": elf.name, "sha256": hashlib.sha256(program).hexdigest(), "argv": argv,
                    "fs": grant_fs, "files": sorted(k for k in staged if k != "/RUN.CFG")},
        "token": token,
        "status_line": f"NIMBUS-STATUS {token} <code>",
        "console": {"uart": "uart2 DW-APB debug console, 3.3 V", "baud": 1500000},
        "tftp": TFTP if options.netboot else None,
        "files": files,
    }
    (out / "NIMBUS-DEPLOY.json").write_text(json.dumps(record, indent=2) + "\n")
    print(f"nimbus-deploy: {elf.name} staged for {board} in {out} ({record['mode']})")
    if options.netboot:
        print(f"  serve {out} over TFTP (bootfile {TFTP['bootfile']}, blksize {TFTP['blksize']}, "
              f"windowsize {TFTP['windowsize']}) and netboot the board")
    else:
        print(f"  copy the contents of {out} to the root of a FAT32 stick and boot the board from it")
    print(f"  watch the serial console at {record['console']['baud']} baud for: NIMBUS-STATUS {token} <code>")
    print(f"  or capture it and run: nimbus-deploy --status {out} CONSOLE.LOG")
    return 0


if __name__ == "__main__":
    sys.exit(main())
