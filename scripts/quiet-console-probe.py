#!/usr/bin/env python3
"""Prove the console log level is a persistent setting, honored the way Linux honors it (J978_r46_001).

Two places set it, as on Linux:
  * the boot command line, from Nijigumo's `options` key (`quiet`, `loglevel=N`, `debug`);
  * `/etc/sysctl.conf`'s `kernel.printk`, which Sora applies at boot and which overrides the
    command line, as systemd-sysctl does.

One image is built with `KUMO_BOOT_OPTIONS=quiet` (the image-time path). Each case then boots
a copy of it with a different manifest or sysctl.conf. For each one the probe logs in to brush,
exits to Sora's recovery shell, and reads the level back with `dmesg -n`.

On the Orange Pi 5 Plus, the `session` case boots with no options and sits in brush for a while.
It checks that no log line lands in the session, and then that `dmesg` still kept drv-fb's D1b
verdict, which used to print over the shell at error level.

    python3 scripts/quiet-console-probe.py --brush build/brush/brush.elf --out <new dir>
    python3 scripts/quiet-console-probe.py --brush ... --out <new dir> --target opi5
"""
import argparse
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def load(name, rel):
    spec = importlib.util.spec_from_file_location(name, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


ns3 = load("ns3", "scripts/native-shell-ns3-smoke.py")
ns4 = load("ns4", "scripts/native-shell-ns4-smoke.py")
TIO_STAMP = re.compile(r"(?m)^\[\d\d:\d\d:\d\d\.\d+\] ?")
RECOVERY_PROMPT = "└──// "

# (name, options manifest line or None, sysctl.conf text or None (image default), expected level)
QEMU_CASES = [
    ("image-quiet", "keep", None, "err"),
    ("loglevel-6", "options = loglevel=6", None, "notice"),
    ("sysctl-overrides", "keep", b"# test\nkernel.printk = 8 4 1 7\n", "debug"),
    ("sysctl-alone", "", b"kernel.printk = 2\n", "alert"),
    ("default", "", None, "warn"),
]
OPI5_CASES = [
    ("image-quiet", "keep", None, "err"),
    ("session", "", None, "warn"),
]


def plain(text):
    return TIO_STAMP.sub("", re.sub(r"\x1b[78]", "", text))


def make_esp(base, dest, options, sysctl, metal):
    shutil.copytree(base, dest)
    initrd = dest / "EFI/KUMO/initrd.img"
    files = ns3.unpack_initrd(initrd.read_bytes())
    default_sysctl = files.get("etc/sysctl.conf", b"")
    if sysctl is not None:
        files["etc/sysctl.conf"] = sysctl
    ns3.repack_initrd(initrd, files)
    conf = dest / "EFI/KUMO/nijigumo.conf"
    if options != "keep":
        kept = [l for l in conf.read_text().splitlines() if not l.startswith("options")]
        conf.write_text("\n".join(kept) + "\n")
    ns4.patch_ns4_esp(dest, manifest_extra="" if options == "keep" else options, use_zstd=metal)
    if metal:
        shutil.copyfile(dest / "EFI/BOOT/BOOTAA64.EFI", dest / "bootaa64.efi")
    return default_sysctl, conf.read_text()


def login(console, metal):
    """Log in to brush; returns how many tries the console needed.

    On trunk J978 a password sent right after `Password:` is lost in about 3 of 8 QEMU boots:
    Enter then answers `Login incorrect` (build/verification/r46/trunk-baseline-qemu-001).
    The kernel drops console bytes that arrive while Sora is not parked to take them, which
    r44's `kbd_ready` gating fixes. This probe tests the console level, not login, so one
    lost password is retried and counted rather than failed."""
    if metal:
        console.wake_and_wait_login(timeout=240.0)
    else:
        console.wait_for("INDRA login:", timeout=120.0)
    for attempt in (1, 2):
        m = console.mark()
        console.send(f"{ns4.FIXTURE_USER}\n".encode())
        console.wait_for("Password:", since=m, timeout=20.0)
        m = console.mark()
        console.send(f"{ns4.FIXTURE_PASS}\n".encode())
        try:
            console.wait_for("brush-", since=m, timeout=30.0 if attempt == 1 else 60.0)
            time.sleep(1.0 if metal else 0.5)
            return attempt
        except RuntimeError:
            if attempt == 2:
                raise
            m = console.mark()
            console.send(b"\r")
            console.wait_for("INDRA login:", since=m, timeout=20.0)
    return 2


def to_recovery(console):
    m = console.mark()
    console.send(b"exit 0\r")
    console.wait_for(RECOVERY_PROMPT, since=m, timeout=30.0)


def console_level(console):
    m = console.mark()
    console.send(b"dmesg -n\r")
    text = console.wait_for("console level ", since=m, timeout=20.0)
    found = re.search(r"console level (\w+)", text[m:])
    return found.group(1) if found else None


def session_lines(text):
    """Lines in a brush session that brush did not draw: prompts, echoes and our commands."""
    out = []
    for line in plain(text).split("\n"):
        line = line.strip()
        if not line or "brush-" in line or line.startswith(("QUIET_", "echo ")):
            continue
        if any(noise in line for noise in ns3.Opi5Console.TIO_NOISE):
            continue
        out.append(line)
    return out


def run_case(name, esp, out, metal, pxehost, expect, idle):
    case_dir = out / name
    case_dir.mkdir()
    if metal:
        console = ns3.Opi5Console(esp, case_dir, pxehost)
    else:
        console = ns3.QemuConsole(esp, case_dir / "serial.log")
    result = {"case": name, "expect": expect}
    try:
        result["login_tries"] = login(console, metal)
        if idle:
            # Sit in the shell while late services finish (drv-fb's D1b verdict comes about
            # half a minute after boot), then mark the session and keep typing.
            m = console.mark()
            deadline = time.monotonic() + idle
            n = 0
            while time.monotonic() < deadline:
                console.send(f"echo QUIET_{n}\r".encode())
                console.wait_for(f"QUIET_{n}", since=m, timeout=20.0)
                n += 1
                time.sleep(5.0)
            stray = session_lines(console.text()[m:])
            result["session_stray_lines"] = stray
        to_recovery(console)
        result["level"] = console_level(console)
        if idle:
            m = console.mark()
            console.send(b"dmesg\r")
            time.sleep(6.0)
            console.wait_for(RECOVERY_PROMPT, since=m, timeout=30.0)
            kept = plain(console.text()[m:])
            result["dmesg_d1b"] = [l.strip() for l in kept.split("\n") if "display: D1b" in l][-2:]
        ok = result["level"] == expect
        if idle:
            ok = ok and not result["session_stray_lines"] and bool(result["dmesg_d1b"])
        result["ok"] = ok
    except Exception as error:  # noqa: BLE001 - recorded, the case fails
        result["ok"] = False
        result["error"] = repr(error)
        # Diagnostic: does the console still answer? Enter, then whatever comes back.
        try:
            m = console.mark()
            console.send(b"\r")
            time.sleep(5.0)
            result["after_enter"] = plain(console.text()[m:])[-400:]
        except Exception as again:  # noqa: BLE001
            result["after_enter"] = repr(again)
    finally:
        console.close()
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--brush", type=Path, required=True)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--target", choices=["qemu", "opi5"], default="qemu")
    p.add_argument("--pxehost", type=Path, default=Path("/Volumes/V93/kumo/build/tools/pxehost-kumo"))
    p.add_argument("--cases", default="", help="comma-separated case names to run (default: all)")
    p.add_argument("--repeat", type=int, default=1, help="boot each selected case this many times")
    p.add_argument("--idle", type=float, default=45.0, help="seconds the OPI5 session case sits in brush")
    a = p.parse_args()
    out = a.out.resolve()
    if out.exists():
        sys.exit(f"{out} exists; evidence directories are never reused")
    out.mkdir(parents=True)
    metal = a.target == "opi5"
    hw = "orange-pi-5-plus" if metal else "qemu-virt-aarch64"
    env = dict(os.environ, KUMO_BRUSH_ELF=str(a.brush.resolve()), KUMO_BOOT_OPTIONS="quiet")
    env.pop("KUMO_CONSOLE_LOGLEVEL", None)
    env.pop("KUMO_SYSCTL_CONF", None)
    with (out / "image-build.log").open("w") as log:
        subprocess.run(["cargo", "xtask", "image", "--arch", "aarch64", "--hardware", hw],
                       cwd=ROOT, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
    base = out / "image"
    shutil.copytree(ROOT / "build/images" / hw, base)
    manifest = (base / "EFI/KUMO/nijigumo.conf").read_text()
    image_ok = "options = quiet\n" in manifest
    print(("PASS " if image_ok else "FAIL ") + "image manifest carries `options = quiet`", flush=True)
    results = [{"case": "image-manifest", "ok": image_ok}]
    wanted = {c for c in a.cases.split(",") if c}
    selected = [c for c in (OPI5_CASES if metal else QEMU_CASES) if not wanted or c[0] in wanted]
    runs = [(f"{c[0]}-{i}" if a.repeat > 1 else c[0], *c[1:]) for c in selected for i in range(a.repeat)]
    for name, options, sysctl, expect in runs:
        esp = out / f"{name}-{'tftp' if metal else 'esp'}"
        default_sysctl, conf = make_esp(base, esp, options, sysctl, metal)
        if name.startswith("image-quiet"):
            shipped = b"#kernel.printk" in default_sysctl and b"\nkernel.printk" not in default_sysctl
            results.append({"case": "default-sysctl-conf", "ok": shipped})
            print(("PASS " if shipped else "FAIL ") + "image ships a commented /etc/sysctl.conf", flush=True)
        idle = a.idle if name.startswith("session") else 0
        r = run_case(name, esp, out, metal, a.pxehost, expect, idle)
        r["manifest_options"] = [l for l in conf.splitlines() if l.startswith("options")]
        results.append(r)
        print(("PASS " if r["ok"] else "FAIL ") + json.dumps(r, ensure_ascii=False), flush=True)
    (out / "result.json").write_text(
        json.dumps({"target": a.target, "cases": results}, indent=2, ensure_ascii=False) + "\n")
    bad = [r["case"] for r in results if not r["ok"]]
    print("QUIET CONSOLE PROBE " + ("OK" if not bad else "FAIL: " + ", ".join(bad)) + f" ({a.target})")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
