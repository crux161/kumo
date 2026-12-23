#!/usr/bin/env python3
#J984_r51_001
#J984_r51_002
# Interrupted continuation and proof repair — KESTREL 2026-12-05
#J985_r52_001
#J986_r53_001
#J995_r62_001
"""PLAN/032 Q0/Q1/Q2/Q3/N1: what an ordinary login session puts on the console besides its own output.

CRUX, 2026-12-05: `ls`, `cat` and friends must print only their output; the low-level chatter
belongs in `dmesg`. This proof boots one image, logs in as the shelltest fixture, and runs a fixed
brush session. Every command's own output goes to /dev/null, and each command ends by echoing a
marker, so every other line that arrives before the marker is noise: a kernel-log echo, or Sora
writing to the terminal. The session ends with an idle stretch, like r46's, for late lines.

Around the session the proof leaves brush for Sora's recovery shell (kumoza), where `dmesg`
reports the console levels and, from Q1 on, how many kernel-log pieces each sink echoed
(`dmesg --echoes`): the glass (HDMI, the user's terminal) and serial. The session's glass delta
is the count the user saw.

Modes:
  --serial-level N   build with KUMO_CONSOLE_LOGLEVEL=N, as a proof image is. Before Q1 that
                     level is the glass's too; from Q1 it pins serial alone (a floor: serial
                     still shows whatever the glass shows).
  --options WORDS    boot options for the image's manifest, e.g. `kumo.serial_loglevel=7`.
  --gate q1          fail unless the session's glass delta is 0, and (with a serial level of 6
                     or more from either knob) serial still carried the session's INFO lines.
  --gate q2          Q1's gate, plus level discipline: at the default level the session shows no
                     line at all; at serial level 6 none of the per-operation records Q2 made DEBUG
                     (fatfs sessions, std start-up, the CPU census, scheduler samples, launches);
                     at serial level 7 each of the session's DEBUG records still reaches serial.
                     Always: the built image's etc/autoexec (before this proof empties it) runs nothing.
  --gate q3          `dmesg` for admin logins (D4 a), instead of the Q0 session. The image keeps
                     its shipped passwd and group (crux is in `wheel`), adds the shelltest fixture,
                     and gives crux the fixture's blank test password in this proof's copy only.
                     shelltest's `dmesg` is refused (EPERM, exit 1); then crux's `dmesg | tail -n 5`
                     prints five kernel-log lines; then shelltest is refused again, so nothing of
                     crux's session outlives its logout.
  --gate n1          one namespace, no root (N1), instead of the Q0 session: `ls /` shows the mount
                     points `initrd` and `media` once each, beside the RAM image's own directories,
                     in brush, in a child of it and in kumoza; paths cross them; a file brush
                     writes at `/` is the file kumoza reads there; nothing is created beside the
                     mounts; and the initrd's shadow file stays refused. `--no-media` (QEMU) boots
                     without a volume: `/media` is there and empty.
  --gate none        record only: the Q0 baseline.

    python3 scripts/shell-normalcy-smoke.py --out <new dir> [--target opi5] [--serial-level 6]

QEMU gets a host-made FAT volume at /media/DISK; the OPI5 uses the stick Sora mounts, and the
proof only creates (then removes) `r48-q0.txt` there, refusing if it already exists. — TEAL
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
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def load(name, rel):
    spec = importlib.util.spec_from_file_location(name, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


ns3 = load("ns3", "scripts/native-shell-ns3-smoke.py")
ns4 = load("ns4", "scripts/native-shell-ns4-smoke.py")
qcp = load("qcp", "scripts/quiet-console-probe.py")
media = load("media", "scripts/brush-media-smoke.py")

RECOVERY = qcp.RECOVERY_PROMPT
ECHOES = re.compile(r"echoes glass (\d+) serial (\d+)")
SERIAL_LEVEL = re.compile(r"serial level (\w+)( \(follows the console\))?")
# Q2 (J985_r52_001): the per-operation records a brush session produces, now DEBUG. A raised
# serial level of 7 must still carry each; 6 must carry none, nor any other DEBUG source below.
Q2_SESSION_DEBUG = ("fatfs: session granted", "fatfs: session closed", "std: entry",
                    "std: tls done", "std: startup intake done")
Q2_DEBUG_SOURCE = re.compile(r"^(?:fatfs: session |redoxfsd: session |std: |cpu: |sched: )|: proc koid=")
# A log line's source: the tag before its first ": " (`fatfs: session granted`, `std: entry`).
SOURCE = re.compile(r"^([A-Za-z][A-Za-z0-9 ._/-]{0,30}?):\s")


def session_steps(label):
    """(name, command) pairs. Output goes to /dev/null: a line in a step's window is noise."""
    m = f"/media/{label}"
    q0 = f"{m}/r48-q0.txt"
    return [
        ("ls-root", "ls /"),
        ("cd-root", "cd / && pwd"),
        ("ls-initrd-bin", "ls /initrd/bin"),
        ("ls-media", "ls /media"),
        ("ls-volume", f"ls {m}"),
        ("write-volume", f"echo q0 > {q0}"),
        ("cat-volume", f"cat {q0}"),
        ("rm-volume", f"rm {q0}"),
        ("pipeline", "head -c 64 /initrd/bin/brush | wc -c"),
        ("rust-std", "/initrd/bin/true"),
        ("env", "env"),
    ]


def plain(text):
    return qcp.plain(text)


def noise(window, marker):
    """Lines in `window` that the session did not ask for: not a prompt or its repaint, not the
    marker or its echo, not tio's own chatter."""
    out = []
    for line in plain(window).split("\n"):
        line = line.strip()
        if not line or "brush-" in line or marker in line or line.startswith("echo "):
            continue
        if any(t in line for t in ns3.Opi5Console.TIO_NOISE):
            continue
        out.append(line)
    return out


def source(line):
    found = SOURCE.match(line)
    return found.group(1) if found else "(untagged)"


def type_line(console, line, metal):
    """Type `line` without Enter, paced on metal as ns3.run_cmd paces it."""
    if not metal:
        console.send(line.encode())
        return
    for i in range(0, len(line), 16):
        chunk = line[i:i + 16]
        cm = console.mark()
        console.send(chunk.encode())
        console.wait_for(chunk[-4:], since=cm, timeout=20.0)


def measured(console, command, marker, metal, discard=False, timeout=60.0):
    """Frame output after Enter: reedline can repaint the entire typed line. Only standalone
    delimiters count, never a substring in that repaint. — KESTREL"""
    begin, status = "BEGIN_" + marker, "RC_" + marker + "="
    suffix = " >/dev/null 2>&1" if discard else ""
    type_line(console, f"echo {begin}; {command}{suffix}; echo {status}$?; echo {marker}", metal)
    m = console.mark()
    console.send(b"\r")
    text = ns3.wait_for_line(console, marker, since=m, timeout=timeout)
    ns3.wait_prompt_after(console, text, marker, m, timeout=timeout)
    window = plain(text[m:])
    frame = re.search(r"(?:^|\n)" + re.escape(begin) + r"\n(.*?)(?:^|\n)"
                      + re.escape(marker) + r"(?:\n|$)", window, re.S | re.M)
    if not frame:
        raise RuntimeError(f"missing output frame for {marker}: {window!r}")
    body = frame.group(1)
    rc = re.search(r"^" + re.escape(status) + r"(\d+)$", body, re.M)
    if not rc:
        raise RuntimeError(f"missing command status for {marker}: {body!r}")
    return body[:rc.start()] + body[rc.end():], int(rc.group(1))


def step(console, command, marker, metal, timeout=60.0):
    body, rc = measured(console, command, marker, metal, discard=True, timeout=timeout)
    if rc != 0:
        raise RuntimeError(f"{command!r} exited {rc}: {body!r}")
    return noise(body, marker)


def visible(console, command, marker, metal):
    body, rc = measured(console, command, marker, metal)
    if rc != 0:
        raise RuntimeError(f"{command!r} exited {rc}: {body!r}")
    return body


def kumoza(console, command, timeout=30.0):
    """Run one kumoza command and return what it printed, up to the next recovery prompt."""
    m = console.mark()
    console.send(command.encode() + b"\r")
    console.wait_for(RECOVERY, since=m, timeout=timeout)
    return plain(console.text()[m:])


def levels(console):
    """The console level, the serial level and the echo counts, from kumoza's `dmesg`. Before
    Q1 only the console level exists; the others are None."""
    out = {}
    found = re.search(r"console level (\w+)", kumoza(console, "dmesg -n"))
    out["console"] = found.group(1) if found else None
    found = SERIAL_LEVEL.search(kumoza(console, "dmesg --serial-level"))
    out["serial"] = found.group(1) if found else None
    out["serial_follows"] = bool(found and found.group(2))
    found = ECHOES.search(kumoza(console, "dmesg --echoes"))
    out["echoes"] = [int(found.group(1)), int(found.group(2))] if found else None
    return out


def enter_brush(console, metal):
    m = console.mark()
    console.send(b"brush\r")
    console.wait_for("brush-", since=m, timeout=60.0)
    time.sleep(1.0 if metal else 0.5)


def run_session(console, metal, label_hint, idle):
    """The session proper, from a brush prompt. Returns its record."""
    record = {}
    # At a raised serial level kernel-log lines interleave with the typed command, and brush
    # redraws it. measured() extracts only output between standalone delimiters, and
    # globbing avoids collecting an external ls program's console diagnostics. — KESTREL
    shown = visible(console, 'for d in /media/*; do echo Q0VOL=$d; done', "Q0_LABEL", metal)
    names = re.findall(r"^Q0VOL=/media/([A-Za-z0-9._-]+)$", shown, re.M)
    label = label_hint if label_hint in names else (names[0] if names else None)
    record["media"] = names
    if label is None:
        raise RuntimeError(f"no volume under /media: {shown!r}")
    record["label"] = label
    q0 = f"/media/{label}/r48-q0.txt"
    fresh = visible(console, f'if [[ -e {q0} ]]; then echo Q0_EXISTS; fi', "Q0_FRESH", metal)
    if "Q0_EXISTS" in fresh.splitlines():
        raise RuntimeError(f"{q0} already exists; the proof never overwrites a file it did not make")
    record["ls_root"] = visible(console, "ls /", "Q0_LS_ROOT", metal).split()
    steps = {}
    for n, (name, command) in enumerate(session_steps(label)):
        lines = step(console, command, f"Q0_STEP_{n}", metal)
        steps[name] = lines
        print(f"  [{'ok ' if not lines else 'NOISE'}] {name}: {len(lines)} line(s)", flush=True)
    record["steps"] = steps
    left = visible(console, f'if [[ -e {q0} ]]; then echo Q0_LEFT; fi', "Q0_GONE", metal)
    record["q0_file_removed"] = "Q0_LEFT" not in left.splitlines()
    idle_lines, m = [], console.mark()
    deadline, n = time.monotonic() + idle, 0
    while time.monotonic() < deadline:
        console.send(f"echo Q0_IDLE_{n}\r".encode())
        console.wait_for(f"Q0_IDLE_{n}", since=m, timeout=20.0)
        n += 1
        time.sleep(5.0)
    idle_lines = [l for l in noise(console.text()[m:], "Q0_IDLE_") if not l.startswith("Q0_IDLE_")]
    record["idle"] = idle_lines
    print(f"  [{'ok ' if not idle_lines else 'NOISE'}] idle {idle:.0f} s: {len(idle_lines)} line(s)", flush=True)
    return record


def build_only(dest, metal, serial_level, options, brush, log_path):
    """Build the image this proof boots and copy it to `dest` (also `--build-only`)."""
    hw = "orange-pi-5-plus" if metal else "qemu-virt-aarch64"
    env = dict(os.environ, KUMO_BRUSH_ELF=str(brush))
    for key in ("KUMO_CONSOLE_LOGLEVEL", "KUMO_GLASS_LOGLEVEL", "KUMO_BOOT_OPTIONS", "KUMO_SYSCTL_CONF",
                "KUMO_AUTOEXEC"):
        env.pop(key, None)
    if serial_level is not None:
        env["KUMO_CONSOLE_LOGLEVEL"] = str(serial_level)
    if options:
        env["KUMO_BOOT_OPTIONS"] = options
    with log_path.open("w") as log:
        subprocess.run(["cargo", "xtask", "image", "--arch", "aarch64", "--hardware", hw],
                       cwd=ROOT, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
    shutil.copytree(ROOT / "build/images" / hw, dest)


def build_image(out, metal, serial_level, options, brush, prebuilt=None, identity=None):
    """The ESP this proof boots: a fresh build, or a copy of `prebuilt` (an earlier
    `--build-only`, so a baseline can boot trunk's image while the tree changes)."""
    esp = out / ("tftp" if metal else "esp")
    if prebuilt is None:
        build_only(esp, metal, serial_level, options, brush, out / "image-build.log")
    else:
        shutil.copytree(prebuilt, esp)
        (out / "image-prebuilt.txt").write_text(f"{prebuilt}\n")
    (out / "built-autoexec.txt").write_text("\n".join(built_autoexec(esp)) + "\n")
    ns4.patch_ns4_esp(esp, use_zstd=metal, identity=identity)
    if metal:
        shutil.copyfile(esp / "EFI/BOOT/BOOTAA64.EFI", esp / "bootaa64.efi")
    return esp


def proof_serial_level(serial_level, options):
    """The serial level this image asks for: KUMO_CONSOLE_LOGLEVEL's, or `kumo.serial_loglevel=N`
    on the boot command line (Linux's meaning, N - 1), which overrides the build; None for neither."""
    level = serial_level
    for word in options.split():
        if word.startswith("kumo.serial_loglevel="):
            value = word.split("=", 1)[1]
            if value.isascii() and value.isdigit() and 1 <= len(value) <= 3:
                level = max(0, min(7, int(value) - 1))
    return level



def gate_q1(report, serial_level):
    """Q1's gate: no kernel-log echo reached the glass during the session; with a raised serial
    level (`proof_serial_level`), serial still carried the session's lines."""
    before, after = report["levels_before"]["echoes"], report["levels_after"]["echoes"]
    if before is None or after is None:
        return ["dmesg --echoes is missing"]
    glass, serial = after[0] - before[0], after[1] - before[1]
    report["session_echoes"] = {"glass": glass, "serial": serial}
    bad = []
    if glass != 0:
        bad.append(f"the glass echoed {glass} kernel-log piece(s) during the session")
    if serial_level is not None and serial_level >= 6:
        if serial <= 0:
            bad.append("serial echoed nothing during the session at a raised level")
        if not report["levels_after"]["serial"] or report["levels_after"]["serial_follows"]:
            bad.append("the serial level is not pinned by KUMO_CONSOLE_LOGLEVEL or kumo.serial_loglevel=")
    return bad


def gate_q2(report, serial_level):
    """Q2's gate (PLAN/032): Q1's, then the levels the session's lines came out at, then the
    default autoexec. `serial_level` is `proof_serial_level`'s."""
    bad = gate_q1(report, serial_level)
    lines = [l for ls in report["session"]["steps"].values() for l in ls] + report["session"]["idle"]
    if serial_level is None:
        if lines:
            bad.append(f"the default level showed {len(lines)} line(s) during the session")
    elif serial_level <= 6:
        debug = [l for l in lines if Q2_DEBUG_SOURCE.search(l)]
        if debug:
            bad.append(f"{len(debug)} per-operation line(s) above DEBUG, e.g. {debug[0]!r}")
    else:
        missing = [d for d in Q2_SESSION_DEBUG if not any(d in l for l in lines)]
        if missing:
            bad.append(f"serial level 7 lost DEBUG record(s): {missing}")
    commands = [l for l in report["autoexec"] if l.strip() and not l.lstrip().startswith("#")]
    if not any(l.startswith("# /etc/autoexec") for l in report["autoexec"]) or commands:
        bad.append(f"etc/autoexec is not a comment-only file: {commands or report['autoexec']}")
    return bad


# J986_r53_001 (Q3): a kernel-log line as `dmesg` prints it, Linux's `[sssss.uuuuuu] ` stamp first,
# and the refusal in util-linux's words.
KMSG_LINE = re.compile(r"^\[ *\d+\.\d{6}\] ")
Q3_REFUSED = "dmesg: read kernel buffer failed: Operation not permitted"


def q3_identity(shipped):
    """The Q3 image's identity files: the shipped passwd and group (so crux's `wheel` membership
    is the image's own) plus the shelltest fixture; in shadow, crux and shelltest both get the
    fixture's blank test password. Only this proof's disposable copy carries it. — TEAL"""
    blank = ns4.FIXTURE_SHADOW.split(b":")[1]
    passwd, group = shipped["etc/passwd"], shipped["etc/group"]
    if b"\ncrux:" not in b"\n" + passwd or not re.search(rb"(?m)^wheel:x:\d+:(?:[a-z_,-]*,)?crux(?:,|$)", group):
        raise RuntimeError(f"the shipped image has no admin crux: {passwd!r} {group!r}")
    return {
        "etc/passwd": passwd + ns4.FIXTURE_PASSWD,
        "etc/group": group + ns4.FIXTURE_GROUP,
        "etc/shadow": (b"root:!:20500:0:99999:7:::\n"
                       + b"crux:" + blank + b":20500:0:99999:7:::\n"
                       + b"nobody:*:20500:0:99999:7:::\n"
                       + ns4.FIXTURE_SHADOW),
    }


def login_as(console, user, metal, first=False):
    """Log in as `user` (blank fixture password) and land at brush; retried once, as qcp.login
    is, for a password the console dropped."""
    if first:
        console.wait_for("INDRA login:", timeout=120.0)
    for attempt in (1, 2):
        m = console.mark()
        console.send(f"{user}\n".encode())
        console.wait_for("Password:", since=m, timeout=20.0)
        m = console.mark()
        console.send(f"{ns4.FIXTURE_PASS}\n".encode())
        try:
            # After a logout only a successful login draws a brush prompt.
            console.wait_for("brush-", since=m, timeout=60.0)
            time.sleep(1.0 if metal else 0.5)
            return attempt
        except RuntimeError:
            if attempt == 2:
                raise
            m = console.mark()
            console.send(b"\r")
            console.wait_for("INDRA login:", since=m, timeout=20.0)
    return 2


def logout(console):
    """From the login brush: back to kumoza, then `logout` to the login prompt."""
    qcp.to_recovery(console)
    m = console.mark()
    console.send(b"logout\r")
    console.wait_for("INDRA login:", since=m, timeout=30.0)


def q3_refused(console, metal, marker):
    body, rc = measured(console, "dmesg", marker, metal)
    lines = [l for l in body.splitlines() if l.strip()]
    return {"rc": rc, "refused": Q3_REFUSED in lines,
            "log_lines": [l for l in lines if KMSG_LINE.match(l)]}


def run_q3(console, metal):
    """Q3's sessions in one boot: shelltest, crux, shelltest. Returns their record."""
    record = {"shelltest": q3_refused(console, metal, "Q3_SHELLTEST")}
    print(f"  shelltest dmesg: {record['shelltest']}", flush=True)
    logout(console)
    login_as(console, "crux", metal)
    body, rc = measured(console, "dmesg | tail -n 5", "Q3_CRUX", metal)
    lines = [l for l in body.splitlines() if l.strip()]
    record["crux"] = {"rc": rc, "lines": lines, "log_lines": sum(bool(KMSG_LINE.match(l)) for l in lines)}
    print(f"  crux dmesg | tail -n 5: rc {rc}, {record['crux']['log_lines']} log line(s)", flush=True)
    logout(console)
    login_as(console, ns4.FIXTURE_USER, metal)
    record["shelltest_after"] = q3_refused(console, metal, "Q3_SHELLTEST_AFTER")
    print(f"  shelltest dmesg after crux: {record['shelltest_after']}", flush=True)
    return record


def gate_q3(report):
    """Q3's gate (PLAN/032): `dmesg | tail` works for crux (wheel) and is refused for shelltest,
    before and after crux's session."""
    q3, bad = report["q3"], []
    for who in ("shelltest", "shelltest_after"):
        if q3[who]["rc"] != 1 or not q3[who]["refused"] or q3[who]["log_lines"]:
            bad.append(f"{who}'s dmesg was not refused: {q3[who]}")
    crux = q3["crux"]
    if crux["rc"] != 0 or len(crux["lines"]) != 5 or crux["log_lines"] != 5:
        bad.append(f"crux's dmesg | tail -n 5 did not print five log lines: {crux}")
    return bad


# J995_r62_001 (N1): (name, command). Each command succeeds only when every check in it holds.
# `$M` is the volume's directory.
N1_BRUSH = [
    ("root lists its mounts once",
     'ls / > /n1.ls; l=" $(tr "\\n" " " < /n1.ls)"; for n in bin tmp initrd media; do '
     'r=${l#* $n }; [ "$r" != "$l" ] && [ "${r#* $n }" = "$r" ] && [ "${r#$n }" = "$r" ] || exit 1; done'),
    ("a glob sees them", '[[ " $(echo /*) " == *" /initrd "* && " $(echo /*) " == *" /media "* ]]'),
    ("cd / and pwd", '[ "$(cd / && pwd)" = / ] && [ "$(cd /media/.. && pwd)" = / ]'),
    ("/bin/ls runs", '[ "$(/bin/ls /initrd)" = bin ] && [ "$(/bin/ls /initrd/bin/ls)" = /initrd/bin/ls ]'),
    ("mount points are directories",
     '[ -d / ] && [ -d /initrd ] && [ -d /initrd/bin ] && [ -d /media ] && [ ! -e /initrd/nope ] '
     '&& [ ! -e /media/nope ] && cd /initrd && [ "$(ls)" = bin ] && cd bin && [ -f ls ] && cd /'),
    ("nothing is made beside a mount",
     '! mkdir /initrd/n1 2>/dev/null && ! mkdir /media/n1 2>/dev/null && ! touch /media/n1 2>/dev/null '
     '&& ! rmdir /media 2>/dev/null && ! touch /initrd/bin/n1 2>/dev/null && [ -d /media ]'),
    ("similar names are the root's own",
     'mkdir /mediafoo && echo x > /mediafoo/a && [ "$(cat /mediafoo/a)" = x ] && rm -r /mediafoo'),
    ("files on two mounts are two files",
     '[ "$(stat -c %d /n1.ls)" != "$(stat -c %d /initrd/bin/ls)" ]'),
    ("a child sees the same", '[ "$(brush -c "ls /")" = "$(cat /n1.ls)" ]'),
]
N1_MEDIA = [
    ("the volume is in /media", '[ "$(ls /media)" = "${M#/media/}" ] && [ -d $M ] && cd $M && [ "$(pwd)" = $M ] && cd /'),
    ("and is another device", '[ "$(stat -c %d /n1.ls)" != "$(stat -c %d $M)" ]'),
]
N1_NO_MEDIA = [("/media is there and empty", '[ -d /media ] && [ -z "$(ls /media)" ] && cd /media && cd /')]


def run_n1(console, metal, label, has_media):
    """N1's checks in the login brush, then in kumoza. Returns their record."""
    record, m = {"brush": {}, "kumoza": {}}, ""
    if has_media:
        shown = visible(console, 'for d in /media/*; do echo N1VOL=$d; done', "N1_LABEL", metal)
        names = re.findall(r"^N1VOL=/media/([A-Za-z0-9._-]+)$", shown, re.M)
        m = f"/media/{names[0] if names else 'DISK'}"  # a missing volume fails its checks below
        visible(console, f"M={m}", "N1_M", metal)
    checks = N1_BRUSH[:1] + (N1_MEDIA if has_media else N1_NO_MEDIA) + N1_BRUSH[1:]
    for n, (name, command) in enumerate(checks):
        body, rc = measured(console, f"( {command} )", f"N1_{n}", metal)
        record["brush"][name] = rc == 0
        print(f"  [{'ok ' if rc == 0 else 'BAD'}] {name}", flush=True)
        if rc != 0:
            record.setdefault("output", {})[name] = body
    record["ls_root"] = sorted(visible(console, "cat /n1.ls", "N1_LS", metal).split())
    visible(console, "echo n1 from brush > /n1.txt", "N1_FILE", metal)
    qcp.to_recovery(console)
    def told(command):
        """What `command` printed: not its own echo, nor kumoza's two-line prompt."""
        lines = [l.strip() for l in kumoza(console, command).split("\n")[1:]]
        return "\n".join(l for l in lines if l and l[0] not in "┌└")

    # kumoza draws a directory as `name/`, and shows the file made after /n1.ls.
    listed = sorted(name.rstrip("/") for name in told("ls /").split("\n"))
    record["kumoza_ls_root"] = listed
    shadow = told("cat /initrd/etc/shadow")
    k = {
        "ls / is brush's": listed == sorted(record["ls_root"] + ["n1.txt"]),
        "ls /media": told("ls /media") == (m.rpartition("/")[2] + "/" if has_media else ""),
        "brush's file is at /": told("cat /n1.txt") == "n1 from brush",
        "wc reads it": told("wc /n1.txt") == "1 3 14 /n1.txt",
        "cd /bin": told("cd /bin") + told("pwd") == "/bin",
        "a relative path crosses into the initrd": "shelltest:" in told("cat ../initrd/etc/passwd"),
        "the initrd is at /initrd": "etc/" in told("ls /initrd").split("\n"),
        "a program runs by its initrd path": "hello from" in told("run /initrd/bin/hello"),
        "the shadow file is refused": (shadow == "cat: /initrd/etc/shadow: permission denied"
                                       and "denied" in told("wc /initrd/../initrd/etc/shadow")),
    }
    for name, good in k.items():
        print(f"  [{'ok ' if good else 'BAD'}] kumoza: {name}", flush=True)
    record["kumoza"] = k
    return record


def gate_n1(report):
    n1 = report["n1"]
    return [f"{shell}: {name}" for shell in ("brush", "kumoza") for name, good in n1[shell].items() if not good]


def built_autoexec(esp):
    """The built image's etc/autoexec, read from its initrd before `patch_ns4_esp` empties it for
    the session (the proof logs in as its fixture and must run nothing at boot itself)."""
    files = ns3.unpack_initrd((esp / "EFI/KUMO/initrd.img").read_bytes())
    return files.get("etc/autoexec", b"").decode(errors="replace").splitlines()


def metal_login(console, timeout=240.0):
    """Let an observed PXE boot finish. A board powered on while this proof starts is already
    fetching our image; steering it as a static firmware menu interrupts that boot. — KESTREL"""
    def booting(text):
        return bool(re.search(r"Nijigumo|tftp\s*:|initrd zstd|U-Boot SPL|DDR |BL31:", text))

    classify = console.board.classify
    # The board can power on inside wake_board's observation window, after its caller's first
    # state read. Classify its live boot as running at the decision itself. — KESTREL
    def state(text):
        return "running" if booting(text) else classify(text)

    console.board.classify = state
    try:
        console.send(b"\n")
        time.sleep(2.0)
        if booting(console.text()):
            return console.wait_for("INDRA login:", timeout=timeout)
        return console.wake_and_wait_login(timeout=timeout)
    finally:
        console.board.classify = classify


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--out", type=Path, required=True, help="new evidence directory")
    p.add_argument("--target", choices=["qemu", "opi5"], default="qemu")
    p.add_argument("--brush", type=Path, default=ROOT / "build/brush/brush.elf")
    p.add_argument("--serial-level", type=int, choices=range(8), help="KUMO_CONSOLE_LOGLEVEL for the image")
    p.add_argument("--options", default="", help="KUMO_BOOT_OPTIONS for the image's manifest")
    p.add_argument("--label", default="auto", help="the /media name to use (default: the first listed)")
    p.add_argument("--idle", type=float, default=30.0, help="seconds the session sits idle at the end")
    p.add_argument("--gate", choices=["none", "q1", "q2", "q3", "n1"], default="none")
    p.add_argument("--no-media", action="store_true", help="QEMU: boot without a volume (--gate n1)")
    p.add_argument("--image", type=Path, help="boot this image directory (from --build-only) instead of building")
    p.add_argument("--build-only", action="store_true",
                   help="build the image into --out (a new directory) and stop; boot it later with --image")
    p.add_argument("--pxehost", type=Path, default=Path("/Volumes/V93/kumo/build/tools/pxehost-kumo"))
    a = p.parse_args()
    out = a.out.resolve()
    if out.exists():
        sys.exit(f"{out} exists; evidence directories are never reused")
    out.mkdir(parents=True)
    metal = a.target == "opi5"
    report = {
        "schema": 1, "limb": "r53", "target": a.target, "gate": a.gate,
        "serial_level_build": a.serial_level, "options": a.options,
        "head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
        "dirty": bool(subprocess.check_output(["git", "status", "--porcelain", "--untracked-files=no"],
                                              cwd=ROOT, text=True).strip()),
        "brush_sha256": ns3.sha256(a.brush.resolve()),
    }
    if a.build_only:
        build_only(out / "image", metal, a.serial_level, a.options, a.brush.resolve(), out / "image-build.log")
        (out / "image.json").write_text(json.dumps(report, indent=2) + "\n")
        print(f"built {out / 'image'}", flush=True)
        return 0
    prebuilt = None
    if a.image is not None:
        prebuilt = a.image.resolve()
        metadata = prebuilt.parent / "image.json"
        if not metadata.exists():
            metadata = prebuilt.parent / "result.json"
        built = json.loads(metadata.read_text())
        if built["target"] != a.target:
            sys.exit(f"{prebuilt} was built for {built['target']}, not {a.target}")
        # The image's own build settings and source are what this run measures.
        for key in ("serial_level_build", "options", "head", "dirty", "brush_sha256"):
            report[key] = built[key]
        report["image"] = str(prebuilt)
        a.serial_level = built["serial_level_build"]
    console = None
    try:
        esp = build_image(out, metal, a.serial_level, a.options, a.brush.resolve(), prebuilt,
                          q3_identity if a.gate == "q3" else None)
        if metal:
            console = ns3.Opi5Console(esp, out, a.pxehost)
        else:
            disk = None if a.no_media else out / "media.img"
            if disk:
                media.make_fat_image(disk, "DISK")
            console = ns3.QemuConsole(esp, out / "serial.log", disk=disk)
        if metal:
            text = metal_login(console, timeout=240.0)
            sizes = re.findall(r"initrd zstd\s*:\s*(\d+) ->", text)
            ours = (esp / "EFI/KUMO/initrd.img.zst").stat().st_size
            if not sizes or int(sizes[-1]) != ours:
                raise RuntimeError(f"the board did not netboot this proof's image (initrd zstd "
                                   f"{sizes[-1] if sizes else 'not seen'}, ours {ours})")
        # qcp.login's metal mode wakes the board itself, and a second wake reboots a board that
        # already shows its login prompt; it is awake here, so log in as on QEMU.
        report["login_tries"] = qcp.login(console, False)
        if a.gate == "q3":
            report["q3"] = run_q3(console, metal)
            report["levels_before"] = report["levels_after"] = None
            report["noise_total"], report["noise_by_source"] = 0, {}
            report["failures"] = gate_q3(report)
            report["passed"] = not report["failures"]
        elif a.gate == "n1":
            report["n1"] = run_n1(console, metal, a.label, not a.no_media)
            report["levels_before"] = report["levels_after"] = None
            report["noise_total"], report["noise_by_source"] = 0, {}
            report["failures"] = gate_n1(report)
            report["passed"] = not report["failures"]
        else:
            # Leave the login brush for kumoza, read the levels, then start the measured session.
            qcp.to_recovery(console)
            report["levels_before"] = levels(console)
            enter_brush(console, metal)
            report["session"] = run_session(console, metal, a.label, a.idle)
            qcp.to_recovery(console)
            report["levels_after"] = levels(console)
            report["autoexec"] = (out / "built-autoexec.txt").read_text().splitlines()
            lines = [l for ls in report["session"]["steps"].values() for l in ls] + report["session"]["idle"]
            report["noise_total"] = len(lines)
            report["noise_by_source"] = dict(Counter(source(l) for l in lines).most_common())
            level = proof_serial_level(report["serial_level_build"], report["options"])
            bad = {"q1": gate_q1, "q2": gate_q2}.get(a.gate, lambda *_: [])(report, level)
            if not report["session"]["q0_file_removed"]:
                bad.append("r48-q0.txt was left on the volume")
            report["failures"] = bad
            report["passed"] = not bad
    except BaseException as exc:
        report["passed"] = False
        report["error"] = repr(exc)
        raise
    finally:
        if console is not None:
            console.close()
        (out / "result.json").write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n")
    print(f"noise: {report['noise_total']} line(s) by source {report['noise_by_source']}", flush=True)
    print(f"levels before {report['levels_before']}, after {report['levels_after']}", flush=True)
    verdict = "OK" if report["passed"] else "FAIL: " + "; ".join(report["failures"])
    print(f"SHELL NORMALCY {a.gate.upper()} {verdict} ({a.target})", flush=True)
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
