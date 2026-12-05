#!/usr/bin/env python3
#J981_r48_001
"""r48: the login shell sees `/media/<label>` beside `/`, on QEMU and the Orange Pi 5 Plus.

Sora grants the login `brush` a session on the removable volume it has mounted at `/media/<label>`
(J981_r48_001), and libc routes `/media/<label>/...` to it and hands each granted child a session
of its own. This proof boots a real image and drives brush over the serial console:

Boot 1
  1. `/media` lists the label, `/media/<label>` lists the volume (QEMU: a host-written file reads
     back byte-for-byte).
  2. Writes land on the volume: `echo > file`, `mkdir`/`rmdir`, `cp` from `/` and `/initrd/bin`,
     `cd` into it with relative paths, `mv` across views (EXDEV, then copy-and-delete).
  3. A program copied onto the volume runs from it by path (`/media/<label>/r48-args`).
  4. A grandchild (`brush -c ...`) still sees the volume; `/`, `/initrd/bin` behave as before and
     `/media/<other>` refuses writes (EROFS).
  5. Optional (`--sage DIR`): CRUX's SAGE test programs (`DIR/sage_*_test`) run in place from
     the volume, `/media/<label>/<name>`, as CRUX means to use them: on QEMU the host puts them
     onto the FAT image (mcopy); on metal they must already be on the stick (CRUX copies them
     there; the proof never writes or removes them). What they print and their exit status are
     RECORDED, not gated (a SAGE failure past exec is a finding, not part of this proof), and so
     is the wall time of one bulk copy of the smallest of them across the volume.
  6. A nonce is written to `/media/<label>/r48-persist.txt`.
Boot 2 (cold)
  7. The nonce reads back from the volume; the proof's files are removed again (metal), so the
     stick is left as it was found.

QEMU's volume is a host-made FAT32 image (mtools) on a virtio-mmio disk, which drv-virtio-blk
always offers as `DISK`, so it mounts at `/media/DISK`; QEMU's host check also reads the persisted
nonce back out of the image file with `mtype`. On OPI5 the stick sits in the
rear USB-A port (DESIGN/012: the front USB-C does not enumerate mass storage yet); the proof only
ever touches names beginning with `r48-` and refuses to overwrite one that already exists. — TEAL
"""
import argparse
import importlib.util
import json
import os
import re
from pathlib import Path
import secrets
import shutil
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parent.parent
HOST_FILE = "r48-host.txt"
HOST_TEXT = "r48 host-written line\n"


def load_module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


ns3 = load_module("ns3_smoke", ROOT / "scripts/native-shell-ns3-smoke.py")
ns4 = load_module("ns4_smoke", ROOT / "scripts/native-shell-ns4-smoke.py")


def make_fat_image(path, label, programs=(), size_mib=2100):
    """A sparse superfloppy FAT32 volume (Sora's `Filesystem::detect` reads its BPB from sector
    0) with 32 KiB clusters, as a real stick has: kumo-fatfs walks a file's cluster chain on
    every write, so a multi-megabyte copy onto 512-byte clusters takes minutes. 2100 MiB is the
    smallest FAT32 (>= 65525 clusters) at that cluster size; the file stays sparse."""
    with path.open("wb") as f:
        f.truncate(size_mib * 1024 * 1024)
    subprocess.run(["mformat", "-i", str(path), "-F", "-c", "64", "-v", label, "::"], check=True)
    host = path.parent / HOST_FILE
    host.write_text(HOST_TEXT)
    subprocess.run(["mcopy", "-i", str(path), str(host), f"::/{HOST_FILE}"], check=True)
    for program in programs:
        subprocess.run(["mcopy", "-i", str(path), str(program), f"::/{program.name}"], check=True)


def sage_programs(sage_dir):
    return sorted(Path(sage_dir).glob("sage_*_test")) if sage_dir else []


def run(console, cmd, marker, is_metal, timeout=40.0):
    return ns3.run_cmd(console, cmd, marker, timeout=timeout, is_metal=is_metal)


def printed(out, marker):
    """What a command printed: the transcript after its echoed command line, before the marker
    it printed last (the echo itself also names the marker)."""
    body = out.split("\n", 1)[1] if "\n" in out else ""
    return body.rsplit(marker, 1)[0]


def boot1_suite(console, label, is_metal, nonce, sage, host_written):
    m = f"/media/{label}"
    results = {}

    # 1. The namespace: /media lists the label; the volume lists its files.
    out = run(console, f"ls /media && echo R48_LS_MEDIA_OK", "R48_LS_MEDIA_OK", is_metal)
    assert label in printed(out, "R48_LS_MEDIA_OK"), f"/media does not list {label}: {out!r}"
    # Never overwrite: every name this proof creates must be new.
    run(console, f"ls {m} && echo R48_LS_VOL_OK", "R48_LS_VOL_OK", is_metal)
    run(console, f"[[ ! -e {m}/r48-args && ! -e {m}/r48-persist.txt && ! -e {m}/r48-dir ]] && echo R48_FRESH_OK",
        "R48_FRESH_OK", is_metal)
    if host_written:
        out = run(console, f"cat {m}/{HOST_FILE} && echo R48_HOST_READ_OK", "R48_HOST_READ_OK", is_metal)
        assert HOST_TEXT.strip() in printed(out, "R48_HOST_READ_OK"), f"host-written file did not read back: {out!r}"
    results["namespace_ok"] = True
    print("  [PASS] /media lists the volume; the volume lists and reads", flush=True)

    # 2. Writes land on the volume.
    run(console, f"echo r48-write-ok > {m}/r48-write.txt && cat {m}/r48-write.txt && echo R48_WRITE_DONE",
        "R48_WRITE_DONE", is_metal)
    out = run(console, f"cat {m}/r48-write.txt; echo R48_WRITE_READ", "R48_WRITE_READ", is_metal)
    assert "r48-write-ok" in printed(out, "R48_WRITE_READ"), out
    run(console, f"mkdir {m}/r48-dir && [[ -d {m}/r48-dir ]] && rmdir {m}/r48-dir && [[ ! -e {m}/r48-dir ]] && echo R48_DIR_OK",
        "R48_DIR_OK", is_metal)
    run(console, f"cd {m} && cat r48-write.txt && cd / && echo R48_CD_OK", "R48_CD_OK", is_metal)
    # Across views: root -> volume copy, and a rename across sessions (EXDEV -> copy + delete).
    run(console, f"echo r48-from-root > /r48-root.txt && cp /r48-root.txt {m}/r48-copied.txt && cat {m}/r48-copied.txt && echo R48_CP_OK",
        "R48_CP_OK", is_metal)
    out = run(console, f"mv {m}/r48-copied.txt /r48-moved.txt; cat /r48-moved.txt; [[ ! -e {m}/r48-copied.txt ]] && echo R48_MV_OK",
              "R48_MV_OK", is_metal)
    assert "r48-from-root" in printed(out, "R48_MV_OK"), f"cross-view mv lost the data: {out!r}"
    run(console, f"rm -f /r48-root.txt /r48-moved.txt {m}/r48-write.txt && echo R48_RM_OK", "R48_RM_OK", is_metal)
    results["writes_ok"] = True
    print("  [PASS] write, mkdir/rmdir, cd + relative paths, cp and mv across views, rm", flush=True)

    # 3. A program on the volume runs by path.
    run(console, f"cp /initrd/bin/args {m}/r48-args && echo R48_CP_PROG_OK", "R48_CP_PROG_OK", is_metal)
    out = run(console, f"{m}/r48-args from-media && echo R48_EXEC_OK", "R48_EXEC_OK", is_metal)
    assert "argv[1] = from-media" in printed(out, "R48_EXEC_OK"), f"program on the volume did not run: {out!r}"
    results["exec_ok"] = True
    print("  [PASS] a program copied onto the volume runs from it by path", flush=True)

    # 4. Children of children see it; / and /initrd/bin as before; /media/<other> refuses writes.
    out = run(console, f"brush -c 'ls /media' && echo R48_GRANDCHILD_OK", "R48_GRANDCHILD_OK", is_metal)
    assert label in printed(out, "R48_GRANDCHILD_OK"), f"grandchild does not see /media/{label}: {out!r}"
    run(console, "[[ -f /initrd/bin/kilo ]] && ls / >/dev/null && echo R48_VIEWS_OK", "R48_VIEWS_OK", is_metal)
    run(console, "(echo nope > /media/r48-not-a-volume) 2>/dev/null || echo R48_MEDIA_RO_OK", "R48_MEDIA_RO_OK", is_metal)
    run(console, "(echo nope > /initrd/bin/nope) 2>/dev/null || echo R48_INITRD_RO_OK", "R48_INITRD_RO_OK", is_metal)
    results["views_ok"] = True
    print("  [PASS] a grandchild sees /media; /, /initrd/bin unchanged; /media/<other> is read-only", flush=True)

    # 5. SAGE, recorded rather than gated, run in place from the volume.
    if sage:
        results["sage"] = {}
        out = run(console, f"ls {m}; echo R48_SAGE_LS", "R48_SAGE_LS", is_metal)
        listed = printed(out, "R48_SAGE_LS").split()
        present = [program for program in sage if program.name in listed]
        for program in sage:
            name = program.name
            if program not in present:
                results["sage"][name] = {"error": f"not on the volume ({m}/{name})"}
                print(f"  [INFO] SAGE {name}: not on the volume", flush=True)
                continue
            mark = console.mark()
            marker = f"R48_SAGE_DONE_{name}"
            try:
                # The status line and the marker are separate lines: `wait_for_line` matches a
                # whole line, never the typed echo.
                text = ns3.run_cmd(console, f"{m}/{name}; echo R48_SAGE_STATUS=$?; echo {marker}", marker,
                                   timeout=180.0, is_metal=is_metal)
                status = re.findall(r"(?m)^R48_SAGE_STATUS=(\d+)\s*$", printed(text, marker))
                results["sage"][name] = {"exit": status[-1] if status else "?", "output": text[-4000:]}
            except Exception as exc:  # recorded, not gated
                results["sage"][name] = {"error": str(exc), "output": console.text()[mark:][-4000:]}
                # Try to get the shell back for the rest of the proof.
                console.send(b"\x03")
                time.sleep(2.0)
                ns3.run_cmd(console, "echo R48_AFTER_SAGE", "R48_AFTER_SAGE", timeout=60.0, is_metal=is_metal)
            print(f"  [INFO] SAGE {name}: {results['sage'][name].get('exit', results['sage'][name].get('error'))}",
                  flush=True)
        if present:
            # One bulk write, timed on the host: kumo-fatfs walks the cluster chain per write.
            small = min(present, key=lambda program: program.stat().st_size)
            mark = console.mark()
            started = time.monotonic()
            bulk = {"source": small.name, "bytes": small.stat().st_size}
            try:
                text = run(console, f"cp {m}/{small.name} {m}/r48-bulk.bin; echo R48_BULK_STATUS=$?; "
                                    f"sha256sum {m}/{small.name} {m}/r48-bulk.bin; rm -f {m}/r48-bulk.bin; "
                                    "echo R48_BULK_DONE", "R48_BULK_DONE", is_metal, timeout=1200.0)
                body = printed(text, "R48_BULK_DONE")
                sums = re.findall(r"(?m)^([0-9a-f]{64})\s", body)
                bulk.update(seconds=round(time.monotonic() - started, 1),
                            status=(re.findall(r"R48_BULK_STATUS=(\d+)", body) or ["?"])[-1],
                            identical=len(sums) == 2 and sums[0] == sums[1])
            except Exception as exc:  # recorded, not gated
                bulk.update(error=str(exc), output=console.text()[mark:][-2000:])
                console.send(b"\x03")
                time.sleep(2.0)
                run(console, f"rm -f {m}/r48-bulk.bin; echo R48_AFTER_BULK", "R48_AFTER_BULK", is_metal, timeout=120.0)
            results["bulk_copy"] = bulk
            print(f"  [INFO] bulk copy of {small.name} ({bulk['bytes']} bytes) on the volume: "
                  f"{bulk.get('seconds', bulk.get('error'))} s, identical={bulk.get('identical')}", flush=True)

    # 6. The persistence nonce.
    run(console, f"echo {nonce} > {m}/r48-persist.txt && cat {m}/r48-persist.txt && echo R48_NONCE_OK",
        "R48_NONCE_OK", is_metal)
    run(console, "sync; echo R48_SYNC_OK", "R48_SYNC_OK", is_metal)
    results["nonce_written"] = True
    ns4.exit_to_recovery_and_logout(console, is_metal=is_metal)
    return results


def boot2_suite(console, label, is_metal, nonce, sage, cleanup):
    m = f"/media/{label}"
    out = run(console, f"cat {m}/r48-persist.txt && echo R48_PERSIST_READ", "R48_PERSIST_READ", is_metal)
    assert nonce in printed(out, "R48_PERSIST_READ"), f"nonce did not survive the reboot: {out!r}"
    print("  [PASS] the nonce written in boot 1 survived a cold reboot on the volume", flush=True)
    if cleanup:
        names = " ".join([f"{m}/r48-persist.txt", f"{m}/r48-args", f"{m}/r48-bulk.bin"])
        run(console, f"rm -f {names} && echo R48_CLEAN_OK", "R48_CLEAN_OK", is_metal)
        out = run(console, f"ls {m}; echo R48_CLEAN_LS", "R48_CLEAN_LS", is_metal)
        assert "r48-" not in printed(out, "R48_CLEAN_LS"), f"proof files left behind: {out!r}"
        print("  [PASS] the proof's r48-* files were removed again", flush=True)
    ns4.exit_to_recovery_and_logout(console, is_metal=is_metal)
    return {"persist_ok": True, "cleaned": cleanup}


def wait_mounted(console, label, timeout):
    """Wait for Sora's first `/media` mount and return its name. With `label == "auto"` that
    name is the label (a stick whose label nobody knows); otherwise it must be `label`."""
    deadline = time.monotonic() + timeout
    pattern = re.compile(r"media: (\S+) mounted on /media/([A-Za-z0-9._-]+)")
    while time.monotonic() < deadline:
        found = pattern.search(console.text())
        if found:
            device, name = found.groups()
            if label not in ("auto", name):
                raise RuntimeError(f"{device} mounted on /media/{name}, not /media/{label}")
            return name, device
        time.sleep(0.5)
    raise RuntimeError(f"timeout ({timeout}s) waiting for a volume mounted on /media")


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--brush", type=Path, required=True, help="brush ELF built against r48's libc")
    p.add_argument("--target", choices=["qemu", "opi5"], default="qemu")
    p.add_argument("--out", type=Path, required=True, help="new evidence directory")
    p.add_argument("--label", help="the volume's /media name, or `auto` to take the first one Sora mounts "
                                   "(default: DISK on QEMU, auto on OPI5)")
    p.add_argument("--sage", type=Path, help="directory holding sage_*_test programs (recorded, not gated)")
    p.add_argument("--pxehost", type=Path, default=Path("/Volumes/V93/kumo/build/tools/pxehost-kumo"))
    args = p.parse_args()

    if args.label is None:
        args.label = "auto" if args.target == "opi5" else "DISK"
    out = args.out.resolve()
    if out.exists():
        sys.exit(f"brush-media-smoke: {out} exists; evidence directories are never reused")
    out.mkdir(parents=True)
    brush = args.brush.resolve()
    is_metal = args.target == "opi5"
    hw = "orange-pi-5-plus" if is_metal else "qemu-virt-aarch64"
    print(f"brush-media-smoke: target={args.target}, label={args.label}, out={out}", flush=True)

    build_env = dict(os.environ, KUMO_CONSOLE_LOGLEVEL="6", KUMO_BRUSH_ELF=str(brush))
    with (out / "image-build.log").open("w") as log:
        subprocess.run(["cargo", "xtask", "image", "--arch", "aarch64", "--hardware", hw],
                       cwd=ROOT, env=build_env, stdout=log, stderr=subprocess.STDOUT, check=True)
    image_dir = ROOT / "build/images" / hw
    nonce = f"r48-nonce-{secrets.token_hex(6)}"
    report = {
        "schema": 1,
        "limb": "r48",
        "target": args.target,
        "label_requested": args.label,
        "brush_sha256": ns3.sha256(brush),
        "head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
        "dirty": bool(subprocess.check_output(["git", "status", "--porcelain", "--untracked-files=no"],
                                              cwd=ROOT, text=True).strip()),
        "nonce": nonce,
    }
    try:
        esp = out / ("tftp" if is_metal else "esp")
        shutil.copytree(image_dir, esp)
        ns4.patch_ns4_esp(esp, use_zstd=is_metal)
        sage = sage_programs(args.sage)
        report["sage_programs"] = {program.name: ns3.sha256(program) for program in sage}
        if is_metal:
            shutil.copyfile(esp / "EFI/BOOT/BOOTAA64.EFI", esp / "bootaa64.efi")

        disk = None
        if not is_metal:
            disk = out / "media.img"
            make_fat_image(disk, "DISK" if args.label == "auto" else args.label, sage)

        for boot in (1, 2):
            print(f"==> {args.target} boot {boot}", flush=True)
            boot_dir = out / f"boot{boot}"
            boot_dir.mkdir()
            if is_metal:
                console = ns3.Opi5Console(esp, boot_dir, args.pxehost)
            else:
                console = ns3.QemuConsole(esp, boot_dir / "serial.log", disk=disk)
            try:
                if is_metal:
                    text = console.wake_and_wait_login(timeout=240.0)
                    # PXE can fail (no link) and the firmware fall through to a disk that
                    # carries its own KUMO image (the stick may). Stop unless Nijigumo loaded
                    # this proof's initrd.
                    sizes = re.findall(r"initrd zstd\s*:\s*(\d+) ->", text)
                    ours = (esp / "EFI/KUMO/initrd.img.zst").stat().st_size
                    if not sizes or int(sizes[-1]) != ours:
                        raise RuntimeError(f"the board did not netboot this proof's image (initrd zstd "
                                           f"{sizes[-1] if sizes else 'not seen'}, ours {ours}); stopping")
                else:
                    console.wait_for("INDRA login:", timeout=150.0)
                label, device = wait_mounted(console, args.label, timeout=90.0)
                if boot == 1:
                    # The name the proof found is the one boot 2 must mount again.
                    args.label = label
                    report["label"], report["device"] = label, device
                    print(f"  [INFO] {device} mounted on /media/{label}", flush=True)
                ns4.login_direct_to_brush(console, is_metal=is_metal)
                if boot == 1:
                    report["boot1"] = boot1_suite(console, args.label, is_metal, nonce, sage,
                                                  host_written=not is_metal)
                else:
                    report["boot2"] = boot2_suite(console, args.label, is_metal, nonce, sage,
                                                  cleanup=is_metal)
            finally:
                console.close()
        if disk is not None:
            # The bytes are on the image file, not only in a cache: read them on the host.
            text = subprocess.run(["mtype", "-i", str(disk), "::/r48-persist.txt"],
                                  capture_output=True, text=True, check=True).stdout
            assert nonce in text, f"host does not see the nonce in the image: {text!r}"
            report["host_image_nonce_ok"] = True
            print("  [PASS] the host reads the nonce out of the FAT image (mtype)", flush=True)
        report["passed"] = True
    except BaseException as exc:
        report["passed"] = False
        report["error"] = str(exc)
        (out / "result.json").write_text(json.dumps(report, indent=2) + "\n")
        raise
    finally:
        default_env = dict(os.environ, KUMO_CONSOLE_LOGLEVEL="6", KUMO_BRUSH_ELF="none")
        with (out / "image-restore.log").open("w") as log:
            subprocess.run(["cargo", "xtask", "image", "--arch", "aarch64", "--hardware", hw],
                           cwd=ROOT, env=default_env, stdout=log, stderr=subprocess.STDOUT, check=False)
    (out / "result.json").write_text(json.dumps(report, indent=2) + "\n")
    print(f"BRUSH MEDIA PROOF OK ({args.target})", flush=True)


if __name__ == "__main__":
    main()
