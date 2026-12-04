#!/usr/bin/env python3
"""Drive the brush login shell the way a real terminal emulator would, and report every byte
the terminal's own replies leak into the command line.

A real terminal answers brush's cursor-position query (ESC[6n) with ESC[row;colR on the input
stream. The automated NS3/NS4 harnesses never answer, so they cannot see a leak. This probe
answers each query in several timings (at once, late, one byte at a time). It also sends
arrow keys whole and split, then checks that the typed commands ran exactly as typed.

On QEMU there is no display, so the serial terminal (this probe) is the one that answers. On the
Orange Pi 5 Plus drv-fb's terminal answers (J978_r44_001) and the kernel keeps the queries off
the serial copy, so the probe must never see one there; `cpr-roundtrip` then proves the display's
answer reaches a program as input.

    python3 scripts/console-terminal-probe.py --brush build/brush/brush.elf --out <new dir>
    python3 scripts/console-terminal-probe.py --brush ... --out <new dir> --target opi5
"""
import argparse
import importlib.util
import json
import os
import re
import subprocess
import shutil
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
CPR_QUERY = b"\x1b[6n"
# tio stamps each serial line `[hh:mm:ss.mmm] `; reedline saves and restores the cursor with
# ESC 7 / ESC 8, which ns3.strip_ansi leaves behind as a bare 7 and 8.
TIO_STAMP = re.compile(r"(?m)^\[\d\d:\d\d:\d\d\.\d+\] ?")


def plain(raw):
    text = re.sub(r"\x1b[78]", "", bytes(raw).decode("utf-8", errors="replace"))
    return TIO_STAMP.sub("", ns3.strip_ansi(text))


class Terminal:
    """Wraps a console and answers ESC[6n like a terminal, in a chosen timing."""

    def __init__(self, console, log):
        self.c = console
        self.seen = 0
        self.mode = "none"
        self.pending = []  # (due, bytes, gap)
        self.answers = 0
        self.log = log

    def pump(self, seconds):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            self.c.poll(0.02)
            raw = bytes(self.c.raw)
            while True:
                i = raw.find(CPR_QUERY, self.seen)
                if i < 0:
                    break
                self.seen = i + len(CPR_QUERY)
                self.queue_answer()
            now = time.monotonic()
            for item in list(self.pending):
                due, payload, gap = item
                if now >= due:
                    self.pending.remove(item)
                    if gap:
                        for b in payload:
                            self.c.send(bytes([b]))
                            time.sleep(gap)
                    else:
                        self.c.send(payload)
                    self.answers += 1

    def queue_answer(self):
        reply = b"\x1b[24;1R"
        now = time.monotonic()
        if self.mode == "none":
            return
        if self.mode == "now":
            self.pending.append((now, reply, 0))
        elif self.mode == "late":
            self.pending.append((now + 2.5, reply, 0))
        elif self.mode == "split":
            self.pending.append((now, reply, 0.02))
        self.log.write(f"answer mode={self.mode} at {now:.2f}\n")

    def type(self, text, gap=0.03):
        for ch in text.encode():
            self.c.send(bytes([ch]))
            self.pump(gap)


class MetalConsole:
    """The OPI5 serial console (pxehost + tio) with the QemuConsole surface this probe drives:
    `raw` bytes as received, `poll`, `send`. One tio socket connection stays open, so single-byte
    sends are not paced by a reconnect each."""

    def __init__(self, tftp_dir, out_dir, pxehost_bin):
        import socket
        self.inner = ns3.Opi5Console(tftp_dir, out_dir, pxehost_bin)
        self.sock = None
        self._socket = socket

    @property
    def raw(self):
        path = self.inner.raw_path
        return path.read_bytes() if path.exists() else b""

    def poll(self, seconds):
        time.sleep(seconds)

    def mark(self):
        return self.inner.mark()

    def wait_for(self, needle, since=0, timeout=60.0):
        return self.inner.wait_for(needle, since=since, timeout=timeout)

    def send(self, payload):
        if self.sock is None:
            self.sock = self._socket.socket(self._socket.AF_UNIX, self._socket.SOCK_STREAM)
            self.sock.connect(self.inner.board.TIO_SOCKET)
            time.sleep(0.15)
        # The DW-APB UART's RX FIFO is 64 bytes; 16-byte writes 20 ms apart keep a burst well
        # inside it while the kernel drains it.
        for i in range(0, len(payload), 16):
            if i:
                time.sleep(0.02)
            self.sock.sendall(payload[i : i + 16])

    def close(self):
        if self.sock is not None:
            self.sock.close()
        self.inner.close()


def run_case(term, name, mode, keys, expect, settle=3.0):
    """Type `keys` (a list of str|bytes) then Enter, and check `expect` printed alone on a line."""
    term.mode = mode
    term.pump(settle)
    start = len(term.c.raw)
    for k in keys:
        if isinstance(k, bytes):
            if k.startswith(b"PASTE:"):
                # The whole command in one burst, as a paste (or the NS4 harness) sends it.
                term.c.send(k[6:])
                term.pump(0.1)
            elif k.startswith(b"SPLIT:"):
                # One byte per write, a millisecond apart: a key's bytes as a UART or a
                # USB-serial bridge may deliver them. Gaps of tens of milliseconds read as a
                # bare Esc on Linux too (crossterm sees ESC alone), so they are not asked of KUMO.
                for b in k[6:]:
                    term.c.send(bytes([b]))
                    time.sleep(0.001)
                term.pump(0.05)
            else:
                term.c.send(k)
                term.pump(0.05)
        else:
            term.type(k)
    sent = time.monotonic()
    enter_at = len(term.c.raw)
    term.c.send(b"\r")
    # Prompt latency: Enter until the next prompt is drawn after the command's output.
    latency = None
    deadline = sent + settle + (3.0 if mode == "late" else 0)
    while time.monotonic() < deadline:
        term.pump(0.02)
        tail = plain(term.c.raw[enter_at:])
        if latency is None and expect in tail and "brush-" in tail.split(expect, 1)[1]:
            latency = round(time.monotonic() - sent, 2)
    out = bytes(term.c.raw[start:])
    text = plain(out)
    lines = [l.strip() for l in text.replace("\r", "\n").split("\n")]
    leaked = sorted(set(re.findall(r"\[?\d{1,3};\d{1,3}R|\^\[|\x1b", text)))
    ok = expect in lines and not leaked
    return {"case": name, "mode": mode, "expect": expect, "ok": ok, "leaked": leaked,
            "prompt_latency_s": latency, "lines": [l for l in lines if l][-6:]}


def typing_rate(term, chars=40, gap=0.05):
    """Type `echo` and `chars` letters one key per `gap` seconds, as a fast typist does, and time
    how long the shell takes to echo the whole line and run it. Informational: it measures the
    line editor's per-keystroke cost on this target; correctness is the output alone."""
    term.mode = "now"
    term.pump(2.0)
    word = "k" * chars
    line = f"echo {word}"
    start_at = len(term.c.raw)
    began = time.monotonic()
    for ch in line.encode():
        term.c.send(bytes([ch]))
        term.pump(gap)
    typed = round(time.monotonic() - began, 2)
    term.c.send(b"\r")
    echoed = ran = None

    def progress():
        # The longest prefix of `echo kkk...` the shell has drawn so far.
        text = plain(term.c.raw[start_at:])
        best = 0
        for m in re.finditer(r"echo k*", text):
            best = max(best, len(m.group(0)))
        return best

    def watch(seconds):
        nonlocal echoed, ran
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline and ran is None:
            term.pump(0.05)
            text = plain(term.c.raw[start_at:])
            if echoed is None and line in text:
                echoed = round(time.monotonic() - began, 2)
            if word in [l.strip() for l in text.split("\n")]:
                ran = round(time.monotonic() - began, 2)

    watch(20.0)
    stalled_at = nudged_to = None
    if ran is None:
        # Diagnostic only: a stalled line that moves again after one more key means the input
        # was queued with nothing to wake its reader (a lost wakeup), not lost.
        stalled_at = progress()
        term.c.send(b"\x05")  # Ctrl-E: end of line, changes nothing
        watch(10.0)
        nudged_to = progress()
    return {"case": "typing-rate", "ok": ran is not None, "keys": len(line), "gap_s": gap,
            "typed_s": typed, "line_echoed_s": echoed, "ran_s": ran,
            "keys_per_s": round(len(line) / echoed, 1) if echoed else None,
            "stalled_at_chars": stalled_at, "after_nudge_chars": nudged_to}


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--brush", type=Path, required=True)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--target", choices=["qemu", "opi5"], default="qemu")
    p.add_argument("--pxehost", type=Path, default=Path("/Volumes/V93/kumo/build/tools/pxehost-kumo"))
    p.add_argument("--loglevel", default=None, help="KUMO_CONSOLE_LOGLEVEL for the image (default: the build default)")
    a = p.parse_args()
    out = a.out.resolve()
    if out.exists():
        sys.exit(f"{out} exists; evidence directories are never reused")
    out.mkdir(parents=True)
    env = dict(os.environ, KUMO_BRUSH_ELF=str(a.brush.resolve()))
    env.pop("KUMO_CONSOLE_LOGLEVEL", None)
    if a.loglevel:
        env["KUMO_CONSOLE_LOGLEVEL"] = a.loglevel
    metal = a.target == "opi5"
    hw = "orange-pi-5-plus" if metal else "qemu-virt-aarch64"
    with (out / "image-build.log").open("w") as log:
        subprocess.run(["cargo", "xtask", "image", "--arch", "aarch64", "--hardware", hw],
                       cwd=ROOT, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
    esp = out / ("tftp" if metal else "esp")
    shutil.copytree(ROOT / "build/images" / hw, esp)
    if metal:
        ns4.patch_ns4_esp(esp, use_zstd=True)
        shutil.copyfile(esp / "EFI/BOOT/BOOTAA64.EFI", esp / "bootaa64.efi")
        console = MetalConsole(esp, out, a.pxehost)
    else:
        ns4.patch_ns4_esp(esp)
        console = ns3.QemuConsole(esp, out / "serial.log")
    results = []
    with (out / "terminal.log").open("w") as log:
        try:
            if metal:
                console.inner.wake_and_wait_login(timeout=240.0)
            else:
                console.wait_for("INDRA login:", timeout=120.0)
            # The default console level hides login's NOTICE line, so wait for the prompt.
            m = console.mark()
            console.send(f"{ns4.FIXTURE_USER}\n".encode())
            console.wait_for("Password:", since=m, timeout=20.0)
            m = console.mark()
            console.send(f"{ns4.FIXTURE_PASS}\n".encode())
            console.wait_for("brush-", since=m, timeout=60.0)
            time.sleep(1.0 if metal else 0.5)
            term = Terminal(console, log)
            term.seen = len(console.raw)
            # The capture can open with the previous boot's tail (the board is woken from
            # whatever it last ran), so serial checks count from this boot's login.
            login_at = len(console.raw)
            left = b"\x1b[D"
            cases = [
                ("no-answer", "none", ["echo A1"], "A1"),
                ("answer-now", "now", ["echo A2"], "A2"),
                ("answer-late", "late", ["echo A3"], "A3"),
                ("answer-split", "split", ["echo A4"], "A4"),
                ("arrow-whole", "now", ["echo abc", left, "Z"], "abZc"),
                ("arrow-split", "now", ["echo abc", b"SPLIT:" + left, "Z"], "abZc"),
            ]
            for name, mode, keys, expect in cases:
                r = run_case(term, name, mode, keys, expect)
                results.append(r)
                print(("PASS " if r["ok"] else "FAIL ") + json.dumps(r), flush=True)
            # A program reads the terminal's answer itself. On QEMU this probe answers; on the
            # OPI5 the display does. `read -s` silences the echo; Enter ends the cooked line.
            r = run_case(term, "cpr-roundtrip", "now",
                         [b"PASTE:printf '\\033[6n'; read -s -d R p; echo \"CPR=${p:2}\"", b"\r"],
                         "CPR=", settle=6.0)
            cpr = [l for l in r["lines"] if re.fullmatch(r"CPR=\d{1,3};\d{1,3}", l)]
            r["cpr"] = cpr[-1] if cpr else None
            r["ok"] = r["cpr"] is not None
            r["leaked"] = []  # this case reads the answer on purpose
            results.append(r)
            print(("PASS " if r["ok"] else "FAIL ") + json.dumps(r), flush=True)
            r = typing_rate(term)
            # Measured, not gated: fast typing on the OPI5 wedges the shell on trunk J978 too
            # (build/verification/r44/baseline-trunk-opi5-001), a separate defect.
            r["gating"] = False
            results.append(r)
            print(("PASS " if r["ok"] else "INFO ") + json.dumps(r), flush=True)
            # Who answered: on the OPI5 the kernel must keep every query off the serial copy.
            queries_on_serial = bytes(console.raw[login_at:]).count(CPR_QUERY)
            qr = {"case": "queries-on-serial", "count": queries_on_serial,
                  "probe_answers": term.answers,
                  "ok": (queries_on_serial == 0) if metal else (queries_on_serial > 0)}
            results.append(qr)
            print(("PASS " if qr["ok"] else "FAIL ") + json.dumps(qr), flush=True)
        finally:
            console.close()
    (out / "result.json").write_text(json.dumps({"target": a.target, "cases": results}, indent=2) + "\n")
    bad = [r["case"] for r in results if not r["ok"] and r.get("gating", True)]
    print("CONSOLE TERMINAL PROBE " + ("OK" if not bad else "FAIL: " + ", ".join(bad)))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
