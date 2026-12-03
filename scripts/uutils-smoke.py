#!/usr/bin/env python3
#J973_r39_001
#J973_r39_002
"""PLAN/029 C1: uutils coreutils run natively from the login brush (QEMU or Orange Pi 5 Plus).

Builds an image with `build/brush/brush.elf` and `build/uutils/` (scripts/build-brush.sh,
scripts/build-uutils.sh, both linked against the same relibc), logs in through INDRA with the
disposable NS4 fixture account, and proves from the brush prompt:
  1. Layout: /initrd/bin/coreutils is the multicall ELF and every utility is a 24-byte
     `#!/initrd/bin/coreutils` stub dispatched by relibc's spawn (FAT has no symlinks).
  2. Bare-name utilities in pipelines and command substitutions (wc, sort, head, tr, seq,
     expr, cut, basename, date on the ABI5 wall clock, uname, env).
  3. File lifecycle on the RAM FAT root: mkdir -p, cp -r, mv, sha256sum, chmod + stat,
     install, du, rm -r (fdopendir traversal), rmdir.
  4. Path canonicalization with no symlinks: readlink -f, realpath (relibc fpath/O_PATH).
  5. User `#!` scripts: a brush script and a `#!` line with an argument.
  6. Pipe backpressure (J973_r39_002): `yes | head` ends, and 100k lines cross a bounded pipe
     intact (the checksum is the host's `seq 100000 | shasum -a 256`). Before the bound, a fast
     writer behind a stopped reader grew the kernel heap to a TOWER.
"""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


ns4 = load("ns4_smoke", ROOT / "scripts/native-shell-ns4-smoke.py")
ns3 = ns4.ns3

STUB = "#!/initrd/bin/coreutils"

# (name, command, marker): each command prints its marker only when every check in it held.
CASES = [
    ("layout",
     f'[ "$(head -n 1 /initrd/bin/ls)" = "{STUB}" ] && [ "$(stat -c %s /initrd/bin/wc)" = 24 ] '
     '&& [ "$(coreutils --version)" = "coreutils 0.13.0 (multi-call binary)" ] && echo C1_LAYOUT_OK',
     "C1_LAYOUT_OK"),
    ("count",
     '[ "$(ls -1 /initrd/bin | wc -l)" -ge "$UTILS_MIN" ] && echo C1_COUNT_OK',
     "C1_COUNT_OK"),
    ("pipes",
     '[ "$(echo hello | wc -c)" = 6 ] && [ "$(printf "b\\na\\nc\\n" | sort | head -n 1 | tr a-z A-Z)" = A ] '
     '&& [ "$(echo "x y z" | cut -d" " -f2)" = y ] && [ "$(basename /a/b/c.txt .txt)" = c ] '
     '&& echo C1_PIPES_OK',
     "C1_PIPES_OK"),
    ("arith",
     '[ "$(seq 5 | tail -n 1)" = 5 ] && [ "$(expr 6 \\* 7)" = 42 ] && [ "$(seq -s+ 4)" = 1+2+3+4 ] '
     '&& echo C1_ARITH_OK',
     "C1_ARITH_OK"),
    ("system",
     '[ "$(date +%Y)" -ge 2026 ] && [ "$(uname -s)" = KUMO ] && [[ "$(env)" == *PATH=/usr/bin:* ]] '
     '&& [ "$(nproc)" -ge 1 ] && echo C1_SYSTEM_OK',
     "C1_SYSTEM_OK"),
    ("files",
     'mkdir -p /tmp/c1/a/b && echo data > /tmp/c1/a/b/f && cp -r /tmp/c1/a /tmp/c1/z '
     '&& mv /tmp/c1/z/b/f /tmp/c1/z/b/g && [ "$(cat /tmp/c1/z/b/g)" = data ] '
     '&& [ "$(sha256sum < /tmp/c1/a/b/f)" = "$(sha256sum < /tmp/c1/z/b/g)" ] '
     '&& touch /tmp/c1/m && chmod 600 /tmp/c1/m && [ "$(stat -c %a /tmp/c1/m)" = 600 ] '
     '&& install -m 644 /etc/fileprobe.txt /tmp/c1/inst && [ "$(wc -c < /tmp/c1/inst)" = 1000 ] '
     '&& [ "$(du -a /tmp/c1 | wc -l)" -ge 8 ] && rm -r /tmp/c1/a /tmp/c1/z && mkdir /tmp/c1/d '
     '&& rmdir /tmp/c1/d && [ "$(ls /tmp/c1 | tr "\\n" " ")" = "inst m " ] && rm -r /tmp/c1 '
     '&& [ ! -e /tmp/c1 ] && echo C1_FILES_OK',
     "C1_FILES_OK"),
    ("paths",
     '[ "$(cd /tmp && readlink -f ..)" = / ] && [ "$(realpath /tmp/../etc)" = /etc ] '
     '&& [ "$(readlink -f /etc/fileprobe.txt)" = /etc/fileprobe.txt ] '
     '&& ! realpath -e /nonexistent 2>/dev/null && echo C1_PATHS_OK',
     "C1_PATHS_OK"),
    ("backpressure",
     '[ "$(yes | head -n 2 | tr "\\n" " ")" = "y y " ] && [ "$(yes | head -c 300000 | wc -c)" = 300000 ] '
     '&& [ "$(seq 100000 | sha256sum)" = '
     '"b2bc7d3f8b652d2ec96865b68ad8f80e22cca174abe1aed7889e242a747d590f  -" ] && echo C1_BACKPRESSURE_OK',
     "C1_BACKPRESSURE_OK"),
    ("scripts",
     'printf "#!/initrd/bin/brush\\necho \\"S:\\$1\\"\\n" > /tmp/c1s && chmod +x /tmp/c1s '
     '&& [ "$(/tmp/c1s arg)" = S:arg ] && printf "#!/initrd/bin/coreutils echo\\n" > /tmp/c1e '
     '&& [ "$(/tmp/c1e hi)" = "/tmp/c1e hi" ] && rm /tmp/c1s /tmp/c1e && echo C1_SCRIPTS_OK',
     "C1_SCRIPTS_OK"),
]


def run_suite(console, utils_min, is_metal=False):
    ns3.run_cmd(console, f"mkdir -p /tmp; UTILS_MIN={utils_min}; echo C1_READY", "C1_READY",
                is_metal=is_metal)
    results = {}
    for name, command, marker in CASES:
        ns3.run_cmd(console, command, marker, timeout=90.0, is_metal=is_metal)
        results[name] = True
        print(f"  [PASS] {name}", flush=True)
    return results


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--out", type=Path, required=True, help="new evidence directory")
    p.add_argument("--target", choices=["qemu", "opi5"], default="qemu")
    p.add_argument("--brush", type=Path, default=ROOT / "build/brush/brush.elf")
    p.add_argument("--uutils", type=Path, default=ROOT / "build/uutils")
    p.add_argument("--pxehost", type=Path, default=Path("/Volumes/V93/kumo/build/tools/pxehost-kumo"))
    a = p.parse_args()
    out, brush, uutils = a.out.resolve(), a.brush.resolve(), a.uutils.resolve()
    if out.exists():
        sys.exit(f"uutils-smoke: {out} exists; evidence directories are never reused")
    for need in [brush, uutils / "coreutils.elf", uutils / "utils.txt"]:
        if not need.is_file():
            sys.exit(f"uutils-smoke: missing {need}")
    out.mkdir(parents=True)
    utils = uutils.joinpath("utils.txt").read_text().split()
    hw = "qemu-virt-aarch64" if a.target == "qemu" else "orange-pi-5-plus"
    env = dict(os.environ, KUMO_CONSOLE_LOGLEVEL="6", KUMO_BRUSH_ELF=str(brush), KUMO_UUTILS_DIR=str(uutils))
    with (out / "image-build.log").open("w") as log:
        subprocess.run(["cargo", "xtask", "image", "--arch", "aarch64", "--hardware", hw], cwd=ROOT,
                       env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
    image = ROOT / "build/images" / hw
    report = {
        "schema": 1,
        "plan": "PLAN/029 C1",
        "target": a.target,
        "head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
        "brush_sha256": ns3.sha256(brush),
        "coreutils_sha256": ns3.sha256(uutils / "coreutils.elf"),
        "utilities": len(utils),
    }
    try:
        esp = out / "esp"
        shutil.copytree(image, esp)
        if a.target == "qemu":
            ns4.patch_ns4_esp(esp)
            console = ns3.QemuConsole(esp, out / "serial.log")
            ready = lambda: console.wait_for("INDRA login:", timeout=120.0)
        else:
            ns4.patch_ns4_esp(esp, use_zstd=True)
            shutil.copyfile(esp / "EFI/BOOT/BOOTAA64.EFI", esp / "bootaa64.efi")
            (out / "opi5").mkdir()
            console = ns3.Opi5Console(esp, out / "opi5", a.pxehost)
            ready = lambda: console.wake_and_wait_login(timeout=240.0)
        try:
            ready()
            ns4.login_direct_to_brush(console, is_metal=a.target == "opi5")
            # Every utility in the map is staged, plus the multicall and the non-uutils tools.
            report["cases"] = run_suite(console, len(utils) + 1, is_metal=a.target == "opi5")
            text = ns3.strip_ansi(console.text())
            assert "TOWER" not in text, "TOWER during the uutils suite"
        finally:
            console.close()
        report["passed"] = True
    except BaseException as exc:
        report["passed"] = False
        report["error"] = str(exc)
        (out / "result.json").write_text(json.dumps(report, indent=2) + "\n")
        raise
    (out / "result.json").write_text(json.dumps(report, indent=2) + "\n")
    print(f"UUTILS C1 PROOF OK ({a.target}, {len(utils)} utilities)", flush=True)


if __name__ == "__main__":
    main()
