#!/usr/bin/env python3
#J966_r33_001
#J966_r33_003
#J966_r33_004
#J966_r33_005
#J966_r33_006
#J995_r62_001
"""PLAN/014 MP0-a: run the counted one-core baseline workload on QEMU or the Orange Pi 5 Plus.

One boot of a frozen, hashed payload. The staged `etc/autoexec` runs N segments of
`ruststd mp0 <seconds> <seed> <k>` (toolchain/rust/smoke: spawn/exit, a contained kill,
a four-thread futex ring with TLS, disposable FAT write/read/verify, timed sleeps and
idle/wake, a thread/mapping census). Between segments it runs the kernel `mem` census and
ordinary shell work. While the workload runs, the host sends the kernel escape hatch's
two harmless probes over the serial line (Ctrl-\\ ? answered from the IRQ, Ctrl-\\ t
deferred to the boot floor) and times the answers. Neither byte reaches userland.

The run passes only when every segment reports exact counts with zero errors, every
probe is answered within its bound, records keep arriving, the kernel census shows no
continued growth, no fault appears after the workload starts, and the console returns
to INDRA login. Everything is kept: the manifest, the staged autoexec, serial.log and
report.json. A failure keeps the staged tree too. — TEAL
"""
import argparse
import datetime
import hashlib
import importlib.util
import json
import os
import re
import secrets
import shutil
import socket
import struct
import subprocess
import sys
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
AUTOEXEC_MAX = 1024  # Sora's manifest buffer (userland/sora/src/main.rs)
BEGIN = "MP0-WORKLOAD-BEGIN"
END = "MP0-WORKLOAD-END"
# How long drive() waits after the login prompt for the POST banner (J966_r33_006).
POST_GRACE_S = 30.0
# Host-side bounds. The workload enforces its own per-operation bounds.
PROBE_BOUND_S = {"help": 5.0, "tasks": 10.0}
PROBE_REPLY = {"help": "sysrq: prefix is ctrl-", "tasks": "sysrq: tasks"}
PROBE_BYTES = {"help": b"\x1c?", "tasks": b"\x1ct"}
RECORD_GAP_S = 30.0       # no new `std: mp0` record for this long fails
GROWTH_FRAMES = 256       # in-use frames may not climb more than 1 MiB after warm-up...
GROWTH_HEAP_KIB = 256     # ...nor the kernel heap more than 256 KiB
EPILOGUE = ("run hello", "wc initrd/etc/autoexec", "relibc i-a3", "ls")
# tio's board capture stamps every line "[hh:mm:ss.mmm] " (J966_r33_005).
POST_CHECK = re.compile(r"^(?:\[[\d:.]+\]\s*)?([A-Z][A-Z0-9 ]+?)\s+Check\s+(.*?)\s+(OK|FAIL)\s*$", re.M)
LEAK = re.compile(r"std: mp0 leak kind=(\w+) cycles=(\d+) failures=(\d+) threads=(\d+) mappings (\d+)->(\d+)")

CENSUS = re.compile(
    r"census heap-used (\d+) KiB; frames issued (\d+) free-list (\d+) in-use (\d+) freed (\d+) "
    r"reused (\d+); residents (\d+) live (\d+) stored / (\d+)")
SEG_END = re.compile(
    r"std: mp0 end seg=(\d+) rounds=(\d+) ms=(\d+) spawns=(\d+) kills=(\d+) hops=(\d+) fs=(\d+) "
    r"sleeps=(\d+) idles=(\d+) errors=(\d+) threads=(\d+) mappings=(\d+)->(\d+) hw=(\d+)/(\d+) -> (\w+)")
SEG_LAT = re.compile(
    r"std: mp0 latency seg=(\d+) spawn=(\d+) kill=(\d+) ring=(\d+) fs=(\d+) sleep_over=(\d+) "
    r"wake_over=(\d+)")


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def build_autoexec(segments, seconds, seed, mask=31, trace=False):
    # `mp0leak` is the thread-lifecycle regression (J966_r33_001): 6000 create/joins with a
    # flat mapping census. The kernel's userland POST now waits for Sora's serve loop, so it
    # runs after this whole script (J966_r33_001) and the workload needs no settle phase.
    lines = ["# PLAN/014 MP0-a soak (scripts/mp0-soak.py)", "dmesg -n 6", f"echo {BEGIN}",
             "ruststd mp0leak", "echo MP0-CENSUS 0", "mem"]
    for k in range(1, segments + 1):
        extra = "" if mask == 31 and not trace else f" {mask}" + (" trace" if trace else "")
        lines += [f"ruststd mp0 {seconds} {seed} {k}{extra}", f"echo MP0-CENSUS {k}", "mem", "uptime",
                  EPILOGUE[(k - 1) % len(EPILOGUE)]]
    lines += ["ps", f"echo {END}"]
    script = ("\n".join(lines) + "\n").encode()
    require(len(script) <= AUTOEXEC_MAX, f"autoexec is {len(script)} bytes; Sora reads {AUTOEXEC_MAX}")
    return script


def initrd_entries(data):
    require(data[:8] == b"KUMORD01" and struct.unpack_from("<I", data, 8)[0] == 1, "not a KUMORD01 v1 initrd")
    count = struct.unpack_from("<I", data, 12)[0]
    for index in range(count):
        entry = 16 + index * 80
        name = data[entry:entry + 64].split(b"\0", 1)[0]
        offset, size = struct.unpack_from("<QQ", data, entry + 64)
        yield index, name, offset, size


def stage(source, destination, script):
    """Copy the image and replace only `etc/autoexec`; the workload ELF is the image's own."""
    require(not destination.exists(), f"refusing to replace {destination}")
    shutil.copytree(source, destination)
    path = destination / "EFI/KUMO/initrd.img"
    original = path.read_bytes()
    entries = list(initrd_entries(original))
    out = bytearray(original[:16 + 80 * len(entries)])
    replaced = False
    for index, name, offset, size in entries:
        data = original[offset:offset + size]
        if name == b"etc/autoexec":
            data, replaced = script, True
        struct.pack_into("<QQ", out, 16 + index * 80 + 64, len(out), len(data))
        out.extend(data)
    require(replaced, "image has no etc/autoexec")
    path.write_bytes(out)
    # Nijigumo otherwise boots the unchanged compressed copy (see cxx-smoke.stage_image).
    conf = path.parent / "nijigumo.conf"
    if conf.exists():
        keys = {"initrd_zstd", "initrd_zstd_sha256", "initrd_size"}
        conf.write_text("".join(line for line in conf.read_text().splitlines(keepends=True)
                                if line.partition("=")[0].strip() not in keys))
    path.with_name("initrd.img.zst").unlink(missing_ok=True)


def freeze(tree, args, script):
    """The frozen-payload record: every staged boot file's hash plus the source state."""
    files = {}
    for path in sorted(p for p in tree.rglob("*") if p.is_file()):
        files[str(path.relative_to(tree))] = {"sha256": sha(path), "bytes": path.stat().st_size}
    initrd = (tree / "EFI/KUMO/initrd.img").read_bytes()
    programs = {}
    for _, name, offset, size in initrd_entries(initrd):
        if name in (b"bin/std-smoke", b"bin/sora", b"etc/autoexec"):
            programs[name.decode()] = hashlib.sha256(initrd[offset:offset + size]).hexdigest()
    git = lambda *a: subprocess.check_output(["git", *a], cwd=ROOT).decode().strip()
    dirty = git("status", "--porcelain", "--untracked-files=no")
    return {
        "gate": "PLAN/014 MP0-a one-core baseline workload",
        "target": args.target,
        "head": git("rev-parse", "HEAD"),
        "tracked_changes": dirty.splitlines(),
        "tracked_diff_sha256": hashlib.sha256(git("diff", "HEAD").encode()).hexdigest() if dirty else None,
        "runner_sha256": sha(__file__),
        "segments": args.segments,
        "segment_seconds": args.seconds,
        "seed": args.seed,
        "mask": args.mask,
        "trace": args.trace,
        "autoexec_bytes": len(script),
        "files": files,
        "initrd_programs_sha256": programs,
        "cpus": 1,
        "loglevel": "dmesg -n 6 (autoexec)",
        "temperature": "not measured: trunk has no thermal driver (PLAN/023 T0 is unlanded)",
        "frequency": "not measured: firmware default clocks, no DVFS on trunk",
        "started_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
        "host": {"qemu": qemu_version() if args.target == "qemu" else None},
    }


def qemu_version():
    try:
        return subprocess.check_output(["qemu-system-aarch64", "--version"]).decode().splitlines()[0]
    except (OSError, subprocess.CalledProcessError):
        return None


class Watch:
    """Poll the serial transcript; time probes and the arrival of workload records."""

    def __init__(self, read_text, send):
        self.read_text, self.send = read_text, send
        self.probes = []          # {kind, sent_s, answered_s, latency_s}
        self.seen = {kind: 0 for kind in PROBE_REPLY}
        self.records = 0
        self.last_record = None
        self.max_gap = 0.0
        self.armed_seen = 0
        self.started = time.monotonic()

    def poll(self, text, in_load):
        now = time.monotonic()
        # Only this run's records count (J966_r33_004): a board reset out of an earlier soak
        # shows that soak's lines first, and the reboot then looked like a stalled workload.
        records = text.split(BEGIN, 1)[1].count("std: mp0 ") if BEGIN in text else 0
        if in_load and self.last_record is None:
            self.last_record = now
        if records != self.records:
            if self.last_record is not None and in_load:
                self.max_gap = max(self.max_gap, now - self.last_record)
            self.records, self.last_record = records, now
        elif in_load and self.last_record is not None:
            require(now - self.last_record <= RECORD_GAP_S,
                    f"no workload record for {now - self.last_record:.0f} s")
        armed = text.count("sysrq: armed")
        if armed > self.armed_seen:
            self.armed_seen = armed
            pending = [p for p in self.probes if p["answered_s"] is None]
            if pending:
                pending[0]["lone_prefix_seen"] = True
        for kind, reply in PROBE_REPLY.items():
            count = text.count(reply)
            while count > self.seen[kind]:
                self.seen[kind] += 1
                pending = [p for p in self.probes if p["kind"] == kind and p["answered_s"] is None]
                if pending:
                    pending[0]["answered_s"] = now - self.started
                    pending[0]["latency_s"] = round(now - self.started - pending[0]["sent_s"], 3)
        for p in self.probes:
            if p["answered_s"] is None:
                require(now - self.started - p["sent_s"] <= PROBE_BOUND_S[p["kind"]],
                        f"{p['kind']} probe unanswered after {PROBE_BOUND_S[p['kind']]} s")

    def probe(self, kind):
        # One probe in flight per kind, so answers pair with sends unambiguously.
        if any(p["kind"] == kind and p["answered_s"] is None for p in self.probes):
            return
        self.probes.append({"kind": kind, "sent_s": round(time.monotonic() - self.started, 3),
                            "answered_s": None, "latency_s": None})
        self.send(PROBE_BYTES[kind])


def drive(watch, read_text, deadline, probe_every):
    """Run until END and INDRA login follow BEGIN; probe while the workload is in flight."""
    next_probe = time.monotonic() + probe_every
    flip = 0
    post_grace = None
    while True:
        require(time.monotonic() < deadline, "soak timed out")
        text = read_text()
        begun = BEGIN in text
        load = begun and END not in text.split(BEGIN, 1)[1]
        watch.poll(text, load)
        if begun and not load:
            tail = text.rsplit(END, 1)[1]
            # J966_r33_006: stop at the Stage-A banner (POST done), not at the first login
            # prompt; a prompt can precede the POST, and stopping there lost its lines. A board
            # that prints no banner gets POST_GRACE_S, then validate() names what is missing.
            if "INDRA login:" in tail:
                if "Stage-A serial shell" in tail:
                    return text
                if post_grace is None:
                    post_grace = time.monotonic() + POST_GRACE_S
                elif time.monotonic() >= post_grace:
                    return text
        if load and time.monotonic() >= next_probe:
            watch.probe(("help", "tasks")[flip % 2])
            flip += 1
            next_probe = time.monotonic() + probe_every
        time.sleep(0.2)


def validate(text, plan, watch):
    failures = []
    head, window = text.split(BEGIN, 1)[0], text.split(BEGIN, 1)[1].split(END, 1)[0]
    for bad in ("TOWER", "FAILED", "std: panic", "std: mp0 FAIL"):
        if bad in window:
            failures.append(f"{bad!r} inside the workload window")
    segments = {}
    for match in SEG_END.finditer(window):
        values = list(map(int, match.groups()[:-1]))
        seg = values[0]
        if seg in segments:
            failures.append(f"segment {seg} reported twice")
        segments[seg] = dict(zip(
            ("seg", "rounds", "ms", "spawns", "kills", "hops", "fs_bytes", "sleeps", "idles", "errors",
             "threads", "mappings_begin", "mappings_end", "threads_hw", "mappings_hw"), values),
            verdict=match.group(16))
    for match in SEG_LAT.finditer(window):
        seg = int(match.group(1))
        if seg in segments:
            segments[seg]["latency_max_us"] = dict(zip(
                ("spawn", "kill", "ring", "fs", "sleep_over", "wake_over"), map(int, match.groups()[1:])))
    for k in range(1, plan["segments"] + 1):
        s = segments.get(k)
        if s is None:
            failures.append(f"segment {k} has no end record")
            continue
        if window.count(f"std: mp0 begin seg={k} ") != 1:
            failures.append(f"segment {k} begin record count != 1")
        if s["verdict"] != "OK" or s["errors"] != 0 or s["rounds"] == 0:
            failures.append(f"segment {k}: verdict {s['verdict']} errors {s['errors']} rounds {s['rounds']}")
        mask = plan.get("mask", 31)
        want = (s["rounds"] if mask & 1 else 0, s["rounds"] // 8 if mask & 2 else 0,
                200 * s["rounds"] if mask & 4 else 0)
        if (s["spawns"], s["kills"], s["hops"]) != want:
            failures.append(f"segment {k}: counts do not match its rounds {s}")
        if s["threads"] != 1 or s["mappings_begin"] != s["mappings_end"]:
            failures.append(f"segment {k}: census not flat {s}")
        if "latency_max_us" not in s:
            failures.append(f"segment {k} has no latency record")
    census = []
    for label in range(plan["segments"] + 1):
        marker = f"MP0-CENSUS {label}"
        at = window.find(marker)
        match = CENSUS.search(window, at) if at >= 0 else None
        if match is None:
            failures.append(f"no kernel census after {marker}")
            continue
        census.append(dict(zip(("heap_used_kib", "frames_issued", "frames_free", "frames_in_use",
                                "frames_freed", "frames_reused", "residents_live", "residents_stored",
                                "resident_capacity"), map(int, match.groups())), after_segment=label))
    # Retention vs growth: segment 1 is warm-up; from then on in-use frames and heap must not
    # keep climbing. Monotonic climb over every later segment beyond the allowance fails.
    if len(census) >= 3:
        warm, last = census[1], census[-1]
        frames = [c["frames_in_use"] for c in census[1:]]
        heap = [c["heap_used_kib"] for c in census[1:]]
        if last["frames_in_use"] - warm["frames_in_use"] > GROWTH_FRAMES:
            failures.append(f"frames in use grew {warm['frames_in_use']} -> {last['frames_in_use']}")
        if last["heap_used_kib"] - warm["heap_used_kib"] > GROWTH_HEAP_KIB:
            failures.append(f"kernel heap grew {warm['heap_used_kib']} -> {last['heap_used_kib']} KiB")
        if len(frames) >= 3 and all(b > a for a, b in zip(frames, frames[1:])):
            failures.append(f"frames in use rose after every segment: {frames}")
        if len(heap) >= 3 and all(b > a for a, b in zip(heap, heap[1:])):
            failures.append(f"kernel heap rose after every segment: {heap}")
    answered = [p for p in watch.probes if p["latency_s"] is not None]
    if len(answered) != len(watch.probes):
        failures.append("a serial probe went unanswered")
    if not watch.probes:
        failures.append("no serial probe was sent during the workload")
    if "INDRA login:" not in text.rsplit(END, 1)[1]:
        failures.append("console did not return to INDRA login")
    post = [{"check": m.group(1).strip(), "detail": m.group(2), "verdict": m.group(3)}
            for m in POST_CHECK.finditer(text)]
    if not post or any(p["verdict"] != "OK" for p in post):
        failures.append(f"userland POST: {[p['check'] for p in post if p['verdict'] != 'OK'] or 'no checks seen'}")
    if "Stage-A serial shell" not in text.rsplit(END, 1)[1]:
        failures.append("no Stage-A shell banner after the workload: POST did not finish")
    leak = [dict(zip(("kind", "cycles", "failures", "threads", "mappings_before", "mappings_after"),
                     (m.group(1), *map(int, m.groups()[1:])))) for m in LEAK.finditer(window)]
    if len(leak) != 3 or any(l["failures"] or l["threads"] != 1 or l["mappings_before"] != l["mappings_after"]
                             for l in leak):
        failures.append(f"thread lifecycle regression not flat: {leak}")
    pre_faults = head.count("TOWER")
    totals = {key: sum(s.get(key, 0) for s in segments.values())
              for key in ("rounds", "spawns", "kills", "hops", "fs_bytes", "sleeps", "idles", "errors")}
    latency = {}
    for s in segments.values():
        for key, value in s.get("latency_max_us", {}).items():
            latency[key] = max(latency.get(key, 0), value)
    probe_max = {kind: max((p["latency_s"] for p in answered if p["kind"] == kind), default=None)
                 for kind in PROBE_REPLY}
    return failures, {
        "segments": [segments[k] for k in sorted(segments)],
        "totals": totals,
        "latency_max_us": latency,
        "census": census,
        "probes": watch.probes,
        "probe_max_s": probe_max,
        "max_record_gap_s": round(watch.max_gap, 3),
        "faults_before_workload": pre_faults,
        "userland_post": post,
        "thread_lifecycle": leak,
    }


def drain(client):
    try:
        while client.recv(4096):
            pass
    except OSError:
        pass


def run_qemu(args, tree, work):
    qemu = shutil.which("qemu-system-aarch64")
    require(qemu is not None, "qemu-system-aarch64 missing")
    firmware = Path(qemu).resolve().parent.parent / "share/qemu"
    shutil.copyfile(firmware / "edk2-arm-vars.fd", work / "vars.fd")
    serial = work / "serial.log"
    sock_path = Path("/tmp") / f"kumo-mp0-{os.getpid()}.sock"
    sock_path.unlink(missing_ok=True)
    command = [qemu, "-machine", "virt,gic-version=3", "-cpu", "cortex-a72", "-smp", "1",
               "-m", str(args.memory), "-display", "none", "-monitor", "none",
               "-chardev", f"socket,id=ser0,path={sock_path},server=on,wait=off,logfile={serial}",
               "-serial", "chardev:ser0",
               "-drive", f"if=pflash,format=raw,file={firmware / 'edk2-aarch64-code.fd'},readonly=on",
               "-drive", f"if=pflash,format=raw,file={work / 'vars.fd'}",
               "-drive", f"file=fat:rw:{tree},format=raw,if=virtio", "-net", "none"]
    (work / "command.json").write_text(json.dumps(command, indent=2) + "\n")
    log = (work / "qemu.log").open("wb")
    process = subprocess.Popen(command, stdout=log, stderr=log)
    client = drainer = None
    try:
        for _ in range(100):
            try:
                client = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                client.connect(str(sock_path))
                break
            except OSError:
                client.close()
                client = None
                time.sleep(0.1)
        require(client is not None, "could not connect to QEMU's serial socket")
        # A connected client must be drained, or the guest UART stalls behind it. The logfile
        # keeps the transcript. The drain ends quietly when the socket closes and is joined
        # before exit: a daemon thread still printing at interpreter shutdown aborts Python.
        drainer = threading.Thread(target=drain, args=(client,), daemon=True)
        drainer.start()

        def read_text():
            require(process.poll() is None, "QEMU exited")
            return serial.read_text(errors="replace") if serial.exists() else ""

        watch = Watch(read_text, client.sendall)
        deadline = time.monotonic() + args.segments * args.seconds * 1.5 + args.boot_timeout
        text = drive(watch, read_text, deadline, args.probe_every)
        return text, watch
    finally:
        if client is not None:
            try:
                client.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            client.close()
        if drainer is not None:
            drainer.join(timeout=5)
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)
        log.close()
        sock_path.unlink(missing_ok=True)


def load_board():
    spec = importlib.util.spec_from_file_location("sh3e", ROOT / "scripts/metal-sh3e.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def held_send(board):
    """Send a probe on a tio-socket connection held open after the write. One `Ctrl-\\ t` on
    the 1 h run reached the board as the prefix alone: tio relayed the 2-byte write in two
    pieces and the second never arrived once the client had closed (J966_r33_003). 30
    split and paired probes under the same load all answered, so the kernel path holds."""
    def send(payload):
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(10)
        sock.connect(board.TIO_SOCKET)
        with sock:
            sock.sendall(payload)
            time.sleep(1.0)
    return send


def run_opi5(args, tree, work):
    board = load_board()
    pxehost_bin = args.pxehost.resolve()
    require(shutil.which("tio") is not None and pxehost_bin.is_file(), "needs tio and pxehost")
    # PXE requests the top-level NBP; always this image's own loader (ABI v4).
    shutil.copyfile(tree / "EFI/BOOT/BOOTAA64.EFI", tree / "bootaa64.efi")
    board.SOURCE_IMAGE = args.image.resolve()
    board.PXEHOST = pxehost_bin
    log = work / "serial.log"
    pxehost = tio_pid = master = None
    try:
        pxehost = board.start_pxehost(tree, work / "pxehost.log")
        tio_pid, master = board.start_tio(log)
        # A board still running an earlier soak's autoexec is ours to reset: the kernel escape
        # hatch reboots it from any state (J966_r33_003). wake_board knows only prompts and
        # firmware screens.
        time.sleep(3.0)
        board.send_raw(b"\n")
        time.sleep(3.0)
        if "std: mp0 " in board.capture_text(log):
            board.send_raw(b"\x1cr")
            time.sleep(5.0)
        try:
            board.wake_board(log)
        except RuntimeError:
            capture = board.capture_text(log)
            if not (board.classify(capture) == "firmware-net" or "NIJIGUMO Boot Loader" in capture
                    or "NBP file downloaded successfully" in capture or "PCIe:" in capture
                    or "BdsWait" in capture):
                raise

        def read_text():
            return board.capture_text(log)

        watch = Watch(read_text, held_send(board))
        deadline = time.monotonic() + args.segments * args.seconds * 1.5 + args.boot_timeout
        text = drive(watch, read_text, deadline, args.probe_every)
        # The raw capture, not tio's line log: prompts such as "INDRA login:" carry no newline
        # and never reach the line log (J966_r33_005).
        return board.capture_text(log), watch
    finally:
        for stop in (lambda: pxehost and pxehost.terminate(),
                     lambda: tio_pid and os.kill(tio_pid, 15),
                     lambda: master and os.close(master)):
            try:
                stop()
            except (OSError, ProcessLookupError):
                pass
        if pxehost is not None:
            try:
                pxehost.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pxehost.kill()


def revalidate(work):
    """Re-run `validate` over a kept run: its transcript and its recorded probes. Writes
    report.revalidated.json beside the untouched report.json (J966_r33_005: the first board
    hour's runner read tio's line log, which drops prompts and stamps POST lines)."""
    report = json.loads((work / "report.json").read_text())
    manifest = json.loads((work / "manifest.json").read_text())
    log = work / "serial.log"
    text = load_board().capture_text(log) if manifest["target"] == "opi5" else log.read_text(errors="replace")
    watch = Watch(lambda: text, lambda payload: None)
    watch.probes = report.get("probes", [])
    watch.max_gap = report.get("max_record_gap_s", 0.0)
    failures, result = validate(text, {"segments": manifest["segments"], "mask": manifest.get("mask", 31)}, watch)
    result.update(failures=failures, passed=not failures, revalidated_from="report.json",
                  original_failures=report.get("failures"), original_wall_s=report.get("wall_s"),
                  serial_log_sha256=sha(log), manifest_sha256=sha(work / "manifest.json"),
                  runner_sha256=sha(__file__))
    (work / "report.revalidated.json").write_text(json.dumps(result, indent=2) + "\n")
    for failure in failures:
        print(f"  FAIL {failure}", flush=True)
    t = result["totals"]
    print(f"MP0 revalidated {work.name}: rounds {t['rounds']} errors {t['errors']}; "
          f"{'green' if not failures else 'FAILED'}", flush=True)
    return not failures


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--target", choices=("qemu", "opi5"), default="qemu")
    parser.add_argument("--image", type=Path, help="built image (default: the target's build/images tree)")
    parser.add_argument("--segments", type=int, default=3)
    parser.add_argument("--seconds", type=int, default=60, help="workload seconds per segment")
    parser.add_argument("--seed", type=int, help="workload seed (default: random, recorded)")
    parser.add_argument("--probe-every", type=float, default=7.0, help="seconds between serial probes")
    parser.add_argument("--boot-timeout", type=float, default=240.0)
    parser.add_argument("--memory", type=int, default=1024, help="QEMU MiB")
    parser.add_argument("--pxehost", type=Path, default=ROOT / "build/tools/pxehost-kumo")
    parser.add_argument("--output", type=Path, help="new evidence directory")
    parser.add_argument("--revalidate", type=Path, help="re-check a kept run's evidence directory")
    parser.add_argument("--mask", type=int, default=31, help="diagnosis only: 1 spawn 2 kill 4 ring 8 file 16 sleep (+32 no read-back, 64 read-only, 128 no remove)")
    parser.add_argument("--trace", action="store_true", help="diagnosis only: a record per operation")
    args = parser.parse_args()
    if args.revalidate:
        sys.exit(0 if revalidate(args.revalidate.resolve()) else 1)
    require(args.output is not None, "--output is required")
    require(1 <= args.segments <= 24 and 1 <= args.seconds <= 3600 and 0 <= args.mask <= 255, "segments 1..=24, seconds 1..=3600")
    if args.seed is None:
        args.seed = secrets.randbelow(1 << 32)
    if args.image is None:
        args.image = ROOT / "build/images" / ("qemu-virt-aarch64" if args.target == "qemu" else "orange-pi-5-plus")
    work = args.output.resolve()
    work.mkdir(parents=True)
    script = build_autoexec(args.segments, args.seconds, args.seed, args.mask, args.trace)
    (work / "autoexec.txt").write_bytes(script)
    tree = work / ("esp" if args.target == "qemu" else "tftp")
    stage(args.image.resolve(), tree, script)
    manifest = freeze(tree, args, script)
    (work / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(f"MP0 soak: {args.target}, {args.segments} x {args.seconds} s, seed {args.seed}; evidence {work}",
          flush=True)
    started = time.monotonic()
    report = {"passed": False}
    try:
        text, watch = (run_qemu if args.target == "qemu" else run_opi5)(args, tree, work)
        failures, report = validate(text, {"segments": args.segments, "mask": args.mask}, watch)
        if args.mask != 31 or args.trace:
            failures.append(f"diagnostic run (mask {args.mask}, trace {args.trace}) is not an MP0 pass")
        report["wall_s"] = round(time.monotonic() - started, 1)
        report["failures"] = failures
        report["passed"] = not failures
    except BaseException as error:
        report.update(error=str(error), wall_s=round(time.monotonic() - started, 1))
        raise
    finally:
        serial = work / "serial.log"
        if serial.exists():
            report["serial_log_sha256"] = sha(serial)
        report["manifest_sha256"] = sha(work / "manifest.json")
        (work / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        if report.get("passed") and args.target == "qemu":
            # The ESP and NVRAM are re-staged copies of a hashed image; the manifest keeps
            # their hashes. A failure keeps them to inspect.
            shutil.rmtree(tree, ignore_errors=True)
            (work / "vars.fd").unlink(missing_ok=True)
    for failure in report.get("failures", []):
        print(f"  FAIL {failure}", flush=True)
    t = report.get("totals", {})
    print(f"MP0 totals: rounds {t.get('rounds')} spawns {t.get('spawns')} kills {t.get('kills')} "
          f"hops {t.get('hops')} fs {t.get('fs_bytes')} B idles {t.get('idles')}; "
          f"probes {len(report.get('probes', []))} max {report.get('probe_max_s')}", flush=True)
    if not report["passed"]:
        sys.exit(f"MP0 {args.target} soak FAILED; inspect {work}")
    print(f"MP0 {args.target} soak green: {args.segments} x {args.seconds} s", flush=True)


if __name__ == "__main__":
    main()
