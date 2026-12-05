#!/usr/bin/env python3
#J981_r48_001
#J982_r49_001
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
  5. SAGE (J982_r49_001): CRUX's SAGE test programs for KUMO (`sage_*_test` in `--sage DIR`, by
     default SAGE's NIMBUS build `/Volumes/V93/sage/build-kumo-sdk`; `--sage none` skips them)
     run one by one and their output, exit status and wall time are RECORDED, never gated, in
     `sage-results.md` and result.json, so CRUX observes them without running them by hand.
     The proof stages debug-stripped copies (llvm-strip --strip-debug; the originals' sha256
     are recorded) and the `*.sagepack` data beside them, and runs each from that directory with
     no arguments, as SAGE's CTest does in its build directory. By default (`--sage-in`) QEMU's
     host puts them onto the FAT image and they run from `/media/DISK`; on the OPI5 they go into
     `/initrd/bin` (the stick is never bulk-written) and run from there. The wall time of one bulk copy of the smallest across the volume is
     recorded too (kumo-fatfs walks the cluster chain on every write).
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


SAGE_DEFAULT = Path("/Volumes/V93/sage/build-kumo-sdk")
SAGE_TIMEOUT = 180.0


def stage_sage(sage_dir, work):
    """Debug-stripped copies of `sage_dir/sage_*_test` in `work`, the `*.sagepack` data they read
    from their working directory (CTest runs them in the build directory: render3d opens
    `./demo.sagepack`), and the originals' digests. Returns (programs, data, record)."""
    if sage_dir is None or str(sage_dir) == "none":
        return [], [], {}
    originals = sorted(Path(sage_dir).glob("sage_*_test"))
    if not originals:
        sys.exit(f"brush-media-smoke: no sage_*_test programs in {sage_dir}")
    strip = shutil.which("llvm-strip") or "/opt/homebrew/opt/llvm@22/bin/llvm-strip"
    work.mkdir()
    staged, record = [], {}
    for original in originals:
        copy = work / original.name
        subprocess.run([strip, "--strip-debug", "-o", str(copy), str(original)], check=True)
        staged.append(copy)
        record[original.name] = {"source": str(original), "source_sha256": ns3.sha256(original),
                                 "source_bytes": original.stat().st_size,
                                 "source_mtime": time.strftime("%Y-%m-%d %H:%M:%S",
                                                               time.localtime(original.stat().st_mtime)),
                                 "staged_sha256": ns3.sha256(copy), "staged_bytes": copy.stat().st_size}
    data = []
    for original in sorted(Path(sage_dir).glob("*.sagepack")):
        copy = work / original.name
        shutil.copyfile(original, copy)
        data.append(copy)
        record[original.name] = {"source": str(original), "source_sha256": ns3.sha256(original),
                                 "source_bytes": original.stat().st_size, "data": True,
                                 "source_mtime": time.strftime("%Y-%m-%d %H:%M:%S",
                                                               time.localtime(original.stat().st_mtime))}
    return staged, data, record


def stage_into_initrd_bin(esp_dir, programs, work):
    """Add `programs` to `/initrd/bin`. That view is `/bin` on the initrd's `bin/fat32.img`, which
    xtask sizes to its contents with ~1 MiB spare, so the proof copies the volume into a larger
    mtools-made one with the same label, serial and boot marker (as the llvm-*-smoke proofs
    replace it) and adds the programs to its `/bin`."""
    initrd = esp_dir / "EFI/KUMO/initrd.img"
    files = ns3.unpack_initrd(initrd.read_bytes())
    original = files["bin/fat32.img"]
    work.mkdir()
    old, tree, new = work / "fat32-old.img", work / "fat32-tree", work / "fat32.img"
    old.write_bytes(original)
    tree.mkdir()
    subprocess.run(["mcopy", "-s", "-n", "-i", str(old), "::/*", str(tree)], check=True)
    need = len(original) + sum(p.stat().st_size for p in programs)
    with new.open("wb") as f:
        f.truncate(need + need // 4 + 16 * 1024 * 1024)
    label = original[0x47:0x52].decode("ascii").strip() or "KUMO"
    serial = int.from_bytes(original[0x43:0x47], "little")
    subprocess.run(["mformat", "-i", str(new), "-F", "-c", "1", "-N", f"{serial:08x}", "-v", label, "::"],
                   check=True)
    # KUMO's RAM fixture has no BIOS boot code: keep its `eb fe 90` marker in both BPBs.
    with new.open("r+b") as f:
        backup = int.from_bytes(f.read(512)[0x32:0x34], "little")
        for offset in (0, backup * 512):
            f.seek(offset)
            f.write(original[:3])
    subprocess.run(["mcopy", "-s", "-n", "-i", str(new), *map(str, sorted(tree.iterdir())), "::/"], check=True)
    for program in programs:
        subprocess.run(["mcopy", "-n", "-i", str(new), str(program), f"::/bin/{program.name}"], check=True)
    files["bin/fat32.img"] = new.read_bytes()
    ns3.repack_initrd(initrd, files)
    for path in (old, new):
        path.unlink()
    shutil.rmtree(tree)


def run(console, cmd, marker, is_metal, timeout=40.0):
    return ns3.run_cmd(console, cmd, marker, timeout=timeout, is_metal=is_metal)


def printed(out, marker):
    """What a command printed: the transcript after its echoed command line, before the marker
    it printed last (the echo itself also names the marker)."""
    body = out.split("\n", 1)[1] if "\n" in out else ""
    return body.rsplit(marker, 1)[0]


def sage_lines(text):
    """A SAGE program's own lines: the console minus kernel/server chatter, prompts and markers."""
    noise = ("cpu: ", "sched: ", "fatfs: ", "std: ", "R48_SAGE_", "brush-")
    return [line.rstrip() for line in text.splitlines()
            if line.strip() and not line.lstrip().startswith(noise)][:200]


def sage_git(sage_dir):
    """The SAGE checkout the programs were built from (the build dir's parent), if it is one."""
    if sage_dir is None or str(sage_dir) == "none":
        return None
    repo = Path(sage_dir).resolve().parent
    try:
        head = subprocess.check_output(["git", "-C", str(repo), "log", "-1", "--format=%H %ci %s"],
                                       text=True, stderr=subprocess.DEVNULL).strip()
        dirty = bool(subprocess.check_output(["git", "-C", str(repo), "status", "--porcelain",
                                              "--untracked-files=no"], text=True).strip())
    except (subprocess.CalledProcessError, FileNotFoundError):
        return None
    return {"repo": str(repo), "head": head, "dirty": dirty}


def write_sage_results(out, report):
    """`sage-results.md`: what each SAGE program printed and how it ended, for CRUX to read."""
    boot1 = report.get("boot1", {})
    sage = boot1.get("sage")
    if not sage:
        return None
    lines = [f"# SAGE on KUMO — {report['target']} — {time.strftime('%Y-%m-%d %H:%M')}", "",
             f"Image: kumo `{report['head'][:8]}`{' (dirty)' if report['dirty'] else ''}; "
             f"volume `/media/{report.get('label')}`; programs from `{report.get('sage_dir')}` "
             f"(debug-stripped copies, run from `{report.get('sage_home')}`). Recorded, not gated.", "",
             *([f"SAGE checkout: `{report['sage_git']['head']}`"
                f"{' with uncommitted changes' if report['sage_git']['dirty'] else ''}.", ""]
               if report.get("sage_git") else []),
             "| program | exit | seconds | built |", "|---|---|---|---|"]
    for name, entry in sage.items():
        built = report["sage_programs"].get(name, {}).get("source_mtime", "?")
        lines.append(f"| `{name}` | {entry.get('exit', 'ERROR')} | {entry.get('seconds', '-')} | {built} |")
    bulk = boot1.get("bulk_copy")
    if bulk:
        lines += ["", f"Bulk copy of `{bulk['source']}` ({bulk['bytes']} bytes) onto the volume: "
                      f"{bulk.get('seconds', bulk.get('error'))} s, identical: {bulk.get('identical')}."]
    for name, entry in sage.items():
        lines += ["", f"## {name}", ""]
        if "error" in entry:
            lines.append(f"**{entry['error']}**")
            lines.append("")
        lines += ["```"] + (entry.get("printed") or ["(nothing)"]) + ["```"]
    path = out / "sage-results.md"
    path.write_text("\n".join(lines) + "\n")
    return path


def boot1_suite(console, label, is_metal, nonce, sage, host_written, sage_home):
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

    # 5. SAGE, recorded rather than gated: each program runs from `sage_home` (the volume on QEMU,
    # /initrd/bin on the OPI5) and what it printed, its status and its wall time are kept.
    if sage:
        results["sage"] = {}
        out = run(console, f"ls {sage_home}; echo R48_SAGE_LS", "R48_SAGE_LS", is_metal)
        listed = printed(out, "R48_SAGE_LS").split()
        # CTest's working directory is SAGE's build directory, where the .sagepack data sits.
        run(console, f"cd {sage_home} && echo R48_SAGE_CD", "R48_SAGE_CD", is_metal)
        for program in sage:
            name = program.name
            if name not in listed:
                results["sage"][name] = {"error": f"not found in {sage_home}"}
                print(f"  [INFO] SAGE {name}: not found in {sage_home}", flush=True)
                continue
            mark = console.mark()
            marker = f"R48_SAGE_DONE_{name}"
            started = time.monotonic()
            try:
                # The status line and the marker are separate lines: `wait_for_line` matches a
                # whole line, never the typed echo.
                text = ns3.run_cmd(console, f"./{name}; echo R48_SAGE_STATUS=$?; echo {marker}",
                                   marker, timeout=SAGE_TIMEOUT, is_metal=is_metal)
                body = printed(text, marker)
                status = re.findall(r"(?m)^R48_SAGE_STATUS=(\d+)\s*$", body)
                results["sage"][name] = {"exit": status[-1] if status else "?",
                                         "seconds": round(time.monotonic() - started, 1),
                                         "printed": sage_lines(body)}
            except Exception as exc:  # recorded, not gated
                results["sage"][name] = {"error": str(exc), "seconds": round(time.monotonic() - started, 1),
                                         "printed": sage_lines(console.text()[mark:])}
                # Try to get the shell back for the rest of the proof.
                console.send(b"\x03")
                time.sleep(2.0)
                ns3.run_cmd(console, "echo R48_AFTER_SAGE", "R48_AFTER_SAGE", timeout=60.0, is_metal=is_metal)
            entry = results["sage"][name]
            print(f"  [INFO] SAGE {name}: exit {entry.get('exit', '-')} in {entry['seconds']} s"
                  + (f" ({entry['error']})" if "error" in entry else ""), flush=True)
        run(console, "cd / && echo R48_SAGE_CD_BACK", "R48_SAGE_CD_BACK", is_metal)
        present = [program for program in sage if "exit" in results["sage"].get(program.name, {})]
        if present:
            # One bulk write, timed on the host: kumo-fatfs walks the cluster chain per write.
            small = min(present, key=lambda program: program.stat().st_size)
            mark = console.mark()
            started = time.monotonic()
            bulk = {"source": f"{sage_home}/{small.name}", "bytes": small.stat().st_size}
            try:
                text = run(console, f"cp {sage_home}/{small.name} {m}/r48-bulk.bin; echo R48_BULK_STATUS=$?; "
                                    f"sha256sum {sage_home}/{small.name} {m}/r48-bulk.bin; rm -f {m}/r48-bulk.bin; "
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
            print(f"  [INFO] bulk copy of {small.name} ({bulk['bytes']} bytes) onto the volume: "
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
    p.add_argument("--sage", default=str(SAGE_DEFAULT),
                   help="directory holding SAGE's sage_*_test programs, or `none` (recorded, not gated)")
    p.add_argument("--sage-in", choices=["volume", "initrd"],
                   help="where SAGE runs from: `volume` (copied onto the test volume by the host) or "
                        "`initrd` (/initrd/bin, so a real stick is never bulk-written); "
                        "default volume on QEMU, initrd on OPI5")
    p.add_argument("--pxehost", type=Path, default=Path("/Volumes/V93/kumo/build/tools/pxehost-kumo"))
    args = p.parse_args()

    if args.label is None:
        args.label = "auto" if args.target == "opi5" else "DISK"
    if args.sage_in is None:
        args.sage_in = "initrd" if args.target == "opi5" else "volume"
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
        sage, sage_data, report["sage_programs"] = stage_sage(args.sage, out / "sage-staged")
        report["sage_dir"] = None if args.sage == "none" else str(Path(args.sage).resolve())
        report["sage_git"] = sage_git(args.sage)
        if sage and args.sage_in == "initrd":
            # Before patch_ns4_esp, which compresses the finished initrd on metal.
            stage_into_initrd_bin(esp, sage + sage_data, out / "initrd-bin")
        sage_home = "/initrd/bin" if args.sage_in == "initrd" else None
        ns4.patch_ns4_esp(esp, use_zstd=is_metal)
        if is_metal:
            shutil.copyfile(esp / "EFI/BOOT/BOOTAA64.EFI", esp / "bootaa64.efi")

        disk = None
        if not is_metal:
            disk = out / "media.img"
            make_fat_image(disk, "DISK" if args.label == "auto" else args.label,
                           sage + sage_data if args.sage_in == "volume" else ())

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
                    report["sage_home"] = sage_home or f"/media/{label}"
                    report["boot1"] = boot1_suite(console, args.label, is_metal, nonce, sage,
                                                  host_written=not is_metal, sage_home=report["sage_home"])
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
        results = write_sage_results(out, report)
        if results:
            print(f"SAGE results ({results}):", flush=True)
            for name, entry in report["boot1"]["sage"].items():
                last = (entry.get("printed") or ["(nothing printed)"])[-1]
                print(f"  {name}: exit {entry.get('exit', 'ERROR')}, {entry.get('seconds', '-')} s"
                      f" -- {entry.get('error') or last}", flush=True)
        default_env = dict(os.environ, KUMO_CONSOLE_LOGLEVEL="6", KUMO_BRUSH_ELF="none")
        with (out / "image-restore.log").open("w") as log:
            subprocess.run(["cargo", "xtask", "image", "--arch", "aarch64", "--hardware", hw],
                           cwd=ROOT, env=default_env, stdout=log, stderr=subprocess.STDOUT, check=False)
    (out / "result.json").write_text(json.dumps(report, indent=2) + "\n")
    print(f"BRUSH MEDIA PROOF OK ({args.target})", flush=True)


if __name__ == "__main__":
    main()
