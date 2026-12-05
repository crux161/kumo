#!/usr/bin/env python3
#J971_r37_020
#J972_r38_003
#J972_r38_004
#J982_r49_001
"""PLAN/028 NS3: interactive native brush proof over ttyd on QEMU and Orange Pi 5 Plus.

Proves the ratified NS3 contract end to end against a real booted KUMO image:
  1. Sora launches `bin/brush` as an unprivileged interactive terminal session (`brush` command).
  2. Reedline interactive prompt over ttyd raw/cooked termios, window size (`TIOCGWINSZ` > 0).
  3. Interactive path completion (`Tab`), Ctrl-P history recall, and `$HOME/.brush_history`.
  4. Interactive execution of the NS2 shell suite over serial: externals, pipelines (external +
     builtin), redirects (`>`, `>>`, `<`, `2>&1`), here-docs, `$(...)`, `&&`/`||`, functions,
     `$?`, `export` into children, `cd` + relative paths.
  5. Raw-mode Ctrl-C cancels a half-typed reedline buffer without killing the shell.
  6. Cooked-mode Ctrl-C routes `SIGINT` through the per-child signal channel (`STARTUP_TAG_SIGNAL`),
     terminating a runaway foreground child (`ns3fix spin`, exit status 130) while `brush` survives.
  7. Clean `exit 0` returns to Sora's `[MUREX /]> ` recovery prompt.
  8. (QEMU `--persist`, default on for QEMU) Persistent `$HOME/.brush_history` survives `brush`
     exit and relaunch on a mounted RedoxFS root volume.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import pty
import re
import select
import shutil
import struct
import subprocess
import sys
import tempfile
import termios
import time
import tty

ROOT = Path(__file__).resolve().parent.parent

# Test-only identity fixture placed ONLY into the disposable proof initrd copy (never into
# ~/.config/kumo/shadow or any default image). Matches the fast argon2id test hash used in r37.
FIXTURE_USER = "shelltest"
# J982_r49_001: the password is blank (CRUX, 2026-12-05): at `Password:` press Enter. The hash
# is argon2id of the empty string; an EMPTY shadow field would instead lock the account
# (kumo-identity `is_locked`), so the blank password is a real hash, not a missing one.
FIXTURE_PASS = ""
FIXTURE_PASSWD = b"shelltest:x:1001:1001:shell test:/:/bin/kumoza\n"
FIXTURE_GROUP = b"shelltest:x:1001:\n"
FIXTURE_SHADOW = (
    b"shelltest:$argon2id$v=19$m=64,t=1,p=1$c2hlbGwtdGVzdC1ibGFuayE$"
    b"nR6OhUXQKjOZ5NOmZb2Fq0QK+ELGepLTngTxGeKJAmM:20500:0:99999:7:::\n"
)

NS3FIX_C = r'''
#include <ctype.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <time.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "ns3fix: missing verb\n");
        return 2;
    }
    const char *verb = argv[1];
    if (strcmp(verb, "winsz") == 0) {
        struct winsize ws = {0, 0, 0, 0};
        if (ioctl(1, TIOCGWINSZ, &ws) != 0) {
            perror("ioctl TIOCGWINSZ");
            return 1;
        }
        printf("WINSZ=%ux%u\n", ws.ws_row, ws.ws_col);
        return (ws.ws_row > 0 && ws.ws_col > 0) ? 0 : 1;
    }
    if (strcmp(verb, "args") == 0) {
        printf("ARGS:");
        for (int i = 2; i < argc; i++) {
            printf(" [%s]", argv[i]);
        }
        printf("\n");
        return 0;
    }
    if (strcmp(verb, "upper") == 0) {
        int ch;
        while ((ch = getchar()) != EOF) {
            putchar(toupper((unsigned char)ch));
        }
        return 0;
    }
    if (strcmp(verb, "stderr") == 0) {
        fprintf(stdout, "NS3_STDOUT_LINE\n");
        fflush(stdout);
        fprintf(stderr, "NS3_STDERR_LINE\n");
        fflush(stderr);
        return 0;
    }
    if (strcmp(verb, "env") == 0 && argc >= 3) {
        const char *val = getenv(argv[2]);
        printf("%s=%s\n", argv[2], val ? val : "<unset>");
        return 0;
    }
    if (strcmp(verb, "pwd") == 0) {
        char buf[512];
        if (!getcwd(buf, sizeof(buf))) {
            perror("getcwd");
            return 1;
        }
        printf("PWD=%s\n", buf);
        return 0;
    }
    if (strcmp(verb, "status") == 0 && argc >= 3) {
        return atoi(argv[2]);
    }
    if (strcmp(verb, "spin") == 0) {
        printf("NS3_SPIN_READY\n");
        fflush(stdout);
        struct timespec ts = {0, 50 * 1000 * 1000};
        for (int i = 0; i < 1200; i++) {
            nanosleep(&ts, NULL);
        }
        printf("NS3_SPIN_TIMED_OUT\n");
        fflush(stdout);
        return 0;
    }
    fprintf(stderr, "ns3fix: unknown verb %s\n", verb);
    return 2;
}
'''

ANSI_RE = re.compile(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b[@-Z\\-_0-9]")


def strip_ansi(text):
    return ANSI_RE.sub("", text).replace("\r", "")


def load_module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def unpack_initrd(data):
    assert data[:8] == b"KUMORD01", "bad initrd magic"
    count = struct.unpack_from("<I", data, 12)[0]
    files = {}
    for i in range(count):
        at = 16 + i * 80
        name = data[at : at + 64].split(b"\0", 1)[0].decode()
        off, size = struct.unpack_from("<QQ", data, at + 64)
        files[name] = data[off : off + size]
    return files


def repack_initrd(path, files):
    names = list(files.keys())
    header = bytearray(16 + len(names) * 80)
    header[:8] = b"KUMORD01"
    struct.pack_into("<I", header, 8, 1)
    struct.pack_into("<I", header, 12, len(names))
    out = bytearray(header)
    for i, name in enumerate(names):
        encoded = name.encode()
        assert len(encoded) < 64
        out[16 + i * 80 : 16 + i * 80 + len(encoded)] = encoded
        data = files[name]
        struct.pack_into("<QQ", out, 16 + i * 80 + 64, len(out), len(data))
        out.extend(data)
    Path(path).write_bytes(out)


def compile_fixture(sdk, out):
    src = out / "ns3fix.c"
    elf = out / "ns3fix.elf"
    src.write_text(NS3FIX_C)
    subprocess.run(
        [str(sdk / "bin/nimbus-cc"), "-O2", "-Wall", "-Werror", str(src), "-o", str(elf)],
        check=True,
    )
    return elf


def patch_disposable_esp(esp_dir, fat_img=None, manifest_extra="", use_zstd=False):
    initrd = esp_dir / "EFI/KUMO/initrd.img"
    files = unpack_initrd(initrd.read_bytes())
    files["etc/passwd"] = FIXTURE_PASSWD
    files["etc/group"] = FIXTURE_GROUP
    files["etc/shadow"] = FIXTURE_SHADOW
    files["etc/autoexec"] = b""
    if fat_img is not None:
        files["bin/fat32.img"] = fat_img
    repack_initrd(initrd, files)
    raw_len = initrd.stat().st_size
    conf = esp_dir / "EFI/KUMO/nijigumo.conf"
    lines = [
        line
        for line in conf.read_text().splitlines()
        if not line.startswith(("initrd_zstd", "initrd_size", "root ="))
    ]
    zst = esp_dir / "EFI/KUMO/initrd.img.zst"
    if use_zstd:
        subprocess.run(["zstd", "-6", "-q", "-f", "-o", str(zst), str(initrd)], check=True)
        lines.append(r"initrd_zstd = \EFI\KUMO\initrd.img.zst")
        lines.append(f"initrd_zstd_sha256 = {sha256(zst)}")
        lines.append(f"initrd_size = {raw_len}")
    elif zst.exists():
        zst.unlink()
    if manifest_extra:
        lines.extend(manifest_extra.strip().splitlines())
    conf.write_text("\n".join(lines) + "\n")


class QemuConsole:
    """Interactive QEMU UEFI serial console backed by a host pty."""

    def __init__(self, esp, log_path, disk=None, memory_mib=2048):
        self.log_path = Path(log_path)
        self.raw_path = Path(str(log_path) + ".raw")
        self.raw = bytearray()
        qemu = shutil.which("qemu-system-aarch64")
        if not qemu:
            sys.exit("native-shell-ns3-smoke: qemu-system-aarch64 missing")
        firmware = Path(qemu).resolve().parent.parent / "share/qemu"
        code = firmware / "edk2-aarch64-code.fd"
        vars_tmpl = firmware / "edk2-arm-vars.fd"
        self.vars = self.log_path.parent / "vars.fd"
        shutil.copyfile(vars_tmpl, self.vars)
        self.master, slave = pty.openpty()
        tty.setraw(slave)
        slave_name = os.ttyname(slave)
        cmd = [
            qemu,
            "-machine",
            "virt,gic-version=3",
            "-cpu",
            "cortex-a72",
            "-m",
            str(memory_mib),
            "-display",
            "none",
            "-monitor",
            "none",
            "-serial",
            slave_name,
            "-device",
            "virtio-rng-pci",
            "-drive",
            f"if=pflash,format=raw,file={code},readonly=on",
            "-drive",
            f"if=pflash,format=raw,file={self.vars}",
            "-drive",
            f"file=fat:rw:{esp},format=raw,if=virtio",
            "-net",
            "none",
        ]
        if disk is not None:
            cmd += [
                "-global",
                "virtio-mmio.force-legacy=false",
                "-drive",
                f"file={disk},format=raw,if=none,id=rootblk",
                "-device",
                "virtio-blk-device,drive=rootblk",
            ]
        self.proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        os.close(slave)

    def poll(self, timeout=0.05):
        r, _, _ = select.select([self.master], [], [], timeout)
        if not r:
            return
        try:
            chunk = os.read(self.master, 4096)
        except OSError:
            return
        if chunk:
            self.raw.extend(chunk)
            self.raw_path.write_bytes(self.raw)
            self.log_path.write_text(strip_ansi(self.raw.decode("utf-8", errors="replace")))

    def text(self):
        self.poll(0.02)
        return strip_ansi(self.raw.decode("utf-8", errors="replace"))

    def mark(self):
        return len(self.text())

    def send(self, payload):
        os.write(self.master, payload)

    def wait_for(self, needle, since=0, timeout=60.0):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            t = self.text()
            if "TOWER" in t[since:]:
                raise RuntimeError(f"TOWER fault while waiting for {needle!r}")
            if needle in t[since:]:
                return t
            self.poll(0.1)
        raise RuntimeError(f"timeout ({timeout}s) waiting for {needle!r}")

    def close(self):
        try:
            self.proc.terminate()
            self.proc.wait(timeout=5)
        except Exception:
            try:
                self.proc.kill()
                self.proc.wait(timeout=5)
            except Exception:
                pass
        try:
            os.close(self.master)
        except OSError:
            pass


class Opi5Console:
    """Interactive OPI5 serial console via pxehost-kumo + tio (metal-sh3e / serial.sh)."""

    TIO_NOISE = (
        "tio 3",
        "Press ctrl-t q",
        "Listening on socket",
        "Connected to ",
        "Disconnected",
        "Reconnecting",
    )

    def __init__(self, tftp_dir, out_dir, pxehost_bin):
        self.board = load_module("sh3e", ROOT / "scripts/metal-sh3e.py")
        self.board.PXEHOST = Path(pxehost_bin).resolve()
        self.log_path = Path(out_dir) / "serial.log"
        self.raw_path = self.log_path.with_suffix(self.log_path.suffix + ".raw")
        self.pxehost = self.board.start_pxehost(tftp_dir, Path(out_dir) / "pxehost.log")
        self.tio_pid, self.master = self.board.start_tio(self.log_path)

    def text(self):
        # Read strictly from the append-only raw pty capture so mark() offsets stay monotonic
        # and prompt lines without trailing newlines appear immediately. — PEREGRINE
        if not self.raw_path.exists():
            return ""
        raw = self.raw_path.read_bytes().decode("utf-8", errors="replace")
        cleaned = strip_ansi(raw)
        lines = []
        for line in cleaned.split("\n"):
            if any(marker in line for marker in self.TIO_NOISE):
                continue
            line = re.sub(r"^\[\d\d:\d\d:\d\d\.\d+\]\s?", "", line)
            lines.append(line)
        return "\n".join(lines)

    def mark(self):
        return len(self.text())

    def send(self, payload):
        # Pace writes in 32-byte chunks over a single tio socket connection so long command lines
        # never overrun the RK3588 DW-APB UART's 64-byte hardware RX FIFO at 1.5 Mbps. — PEREGRINE
        import socket as _socket

        deadline = time.monotonic() + 5.0
        while True:
            try:
                sock = _socket.socket(_socket.AF_UNIX, _socket.SOCK_STREAM)
                sock.settimeout(10)
                sock.connect(self.board.TIO_SOCKET)
                break
            except (FileNotFoundError, ConnectionRefusedError):
                sock.close()
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.2)
        with sock:
            time.sleep(0.15)
            for i in range(0, len(payload), 16):
                sock.sendall(payload[i : i + 16])
                if i + 16 < len(payload):
                    time.sleep(0.35)
            time.sleep(0.30)

    def wake_and_wait_login(self, timeout=240.0):
        time.sleep(3.0)
        self.send(b"\n")
        time.sleep(2.0)
        state = self.board.classify(self.board.capture_text(self.log_path))
        if state == "unknown":
            self.send(b"~~~r")
        else:
            self.board.wake_board(self.log_path)
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            t = self.text()
            murex = t.rfind("Loading MUREX")
            login = t.rfind("INDRA login:")
            if murex >= 0 and login > murex:
                return t
            time.sleep(0.5)
        raise RuntimeError("timeout waiting for OPI5 INDRA login after PXE boot")

    def wait_for(self, needle, since=0, timeout=60.0):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            t = self.text()
            if "TOWER" in t[since:]:
                raise RuntimeError(f"TOWER fault while waiting for {needle!r}")
            if needle in t[since:]:
                return t
            time.sleep(0.2)
        raise RuntimeError(f"timeout ({timeout}s) waiting for {needle!r}")

    def close(self):
        self.board.stop_all(self.pxehost, self.tio_pid, self.master)


def send_typed(console, payload, delay=0.0):
    if delay <= 0:
        console.send(payload)
    else:
        for b in payload:
            console.send(bytes([b]))
            time.sleep(delay)


def login_and_start_brush(console, is_metal=False):
    m = console.mark()
    console.send(f"{FIXTURE_USER}\n".encode())
    console.wait_for("Password:", since=m, timeout=20.0)
    m = console.mark()
    console.send(f"{FIXTURE_PASS}\n".encode())
    console.wait_for(f"login: {FIXTURE_USER} on the console", since=m, timeout=25.0)
    time.sleep(0.5)
    m = console.mark()
    console.send(b"brush\n")
    # Reedline draws the interactive prompt (e.g. `brush-0.6$ ` or `brush-0.6# `).
    console.wait_for("brush-", since=m, timeout=45.0)
    time.sleep(0.8 if is_metal else 0.4)


def wait_for_line(console, needle, since=0, timeout=30.0):
    """Wait for `needle` to appear as its own output line (never matching reedline's typed echo)."""
    pat = re.compile(r"(?:^|\n)" + re.escape(needle) + r"(?:\n|$)")
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        t = console.text()
        if "TOWER" in t[since:]:
            raise RuntimeError(f"TOWER fault while waiting for line {needle!r}")
        if pat.search(t[since:]):
            return t
        if hasattr(console, "poll"):
            console.poll(0.1)
        else:
            time.sleep(0.2)
    raise RuntimeError(f"timeout ({timeout}s) waiting for output line {needle!r}")


def wait_prompt(console, since, timeout=30.0):
    """Wait until reedline finishes its ESC[6n probe and renders the next `brush-` prompt."""
    console.wait_for("brush-", since=since, timeout=timeout)
    time.sleep(0.15)


def wait_prompt_after(console, text, needle, since, timeout=30.0):
    """Wait for the `brush-` prompt following `needle` even if both arrived in one read chunk."""
    idx = text.rfind(needle, since)
    after = (idx + len(needle)) if idx >= 0 else len(text)
    wait_prompt(console, since=after, timeout=timeout)


def run_cmd(console, cmd, expect_marker, timeout=30.0, is_metal=False):
    m = console.mark()
    if is_metal:
        # Echo-pace interactive lines on real hardware: reedline repaints the whole line on
        # HDMI per keystroke, so waiting for each 16-byte chunk's echo before sending the
        # next burst prevents overrunning the 64-byte UART RX FIFO / channel depth.
        lines = cmd.split("\n")
        for line_idx, line in enumerate(lines):
            for i in range(0, len(line), 16):
                chunk = line[i : i + 16]
                cm = console.mark()
                console.send(chunk.encode())
                tail = chunk[-4:] if len(chunk) >= 4 else chunk
                console.wait_for(tail, since=cm, timeout=20.0)
            cm = console.mark()
            console.send(b"\r")
            if line_idx + 1 < len(lines):
                console.wait_for("> ", since=cm, timeout=20.0)
    else:
        # Use CR (\r) as Enter in raw reedline mode.
        console.send(cmd.encode() + b"\r")
    t = wait_for_line(console, expect_marker, since=m, timeout=timeout)
    out = t[m:]
    # Wait for reedline to draw the next prompt (after ESC[6n) before sending further keys.
    wait_prompt_after(console, t, expect_marker, m, timeout=timeout)
    return out


def run_interactive_suite(console, is_metal=False):
    results = {}

    # 1. Interactive shell sanity (monitor off on KUMO) + real TIOCGWINSZ window size through
    # child TTY capability inheritance (QEMU 24x80; OPI5 live framebuffer grid).
    run_cmd(
        console,
        '[[ -o monitor ]] || echo NS3_MONITOR_OFF',
        "NS3_MONITOR_OFF",
        is_metal=is_metal,
    )
    out = run_cmd(console, "/bin/ns3fix winsz && echo NS3_WINSZ_OK", "NS3_WINSZ_OK", is_metal=is_metal)
    m_ws = re.search(r"WINSZ=(\d+)x(\d+)", out)
    assert m_ws, f"missing WINSZ output in: {out!r}"
    rows, cols = int(m_ws.group(1)), int(m_ws.group(2))
    assert rows > 0 and cols > 0, f"expected positive window size, got {rows}x{cols}"
    results["monitor_off"] = True
    results["window_size"] = {"rows": rows, "cols": cols}
    print(f"  [PASS] reedline prompt live, monitor off, TIOCGWINSZ={rows}x{cols}", flush=True)

    # 2. Path completion via Tab.
    run_cmd(console, "printf 'ok\\n' > /ns3-tab-target.txt && echo NS3_TAB_READY", "NS3_TAB_READY", is_metal=is_metal)
    m = console.mark()
    console.send(b"echo /ns3-tab-")
    time.sleep(0.4 if is_metal else 0.2)
    console.send(b"\t")
    time.sleep(0.6 if is_metal else 0.3)
    console.send(b"\r")
    t = wait_for_line(console, "/ns3-tab-target.txt", since=m, timeout=20.0)
    wait_prompt_after(console, t, "/ns3-tab-target.txt", m, timeout=20.0)
    results["path_completion"] = True
    print("  [PASS] interactive path completion (Tab)", flush=True)

    # 3. History recall via Ctrl-P (0x10).
    run_cmd(console, "echo NS3_HIST_LINE_42", "NS3_HIST_LINE_42", is_metal=is_metal)
    m = console.mark()
    console.send(b"\x10")
    time.sleep(0.5 if is_metal else 0.25)
    console.send(b"\r")
    t = wait_for_line(console, "NS3_HIST_LINE_42", since=m, timeout=20.0)
    wait_prompt_after(console, t, "NS3_HIST_LINE_42", m, timeout=20.0)
    results["ctrl_p_history"] = True
    print("  [PASS] interactive Ctrl-P history recall", flush=True)

    # 4. Raw-mode Ctrl-C cancels edit buffer without executing command or killing brush.
    m = console.mark()
    console.send(b"echo NS3_RAW_SHOULD_NOT_RUN")
    console.wait_for("NS3_RAW_SHOULD_NOT_RUN", since=m, timeout=15.0)
    m_ctrlc = console.mark()
    console.send(b"\x03")
    wait_prompt(console, since=m_ctrlc, timeout=20.0)
    run_cmd(console, "echo NS3_AFTER_RAW_CTRLC", "NS3_AFTER_RAW_CTRLC", is_metal=is_metal)
    after_cancel = console.text()[m:]
    # The command text was echoed while typing; verify it did NOT run on its own output line.
    assert "\nNS3_RAW_SHOULD_NOT_RUN\n" not in after_cancel, "raw Ctrl-C failed to cancel line"
    results["raw_mode_ctrl_c"] = True
    print("  [PASS] raw-mode Ctrl-C cancels edit line cleanly", flush=True)

    # 5. NS2 interactive suite via external `/bin/ns3fix` + builtins.
    checks = [
        ("externals_args", "/bin/ns3fix args alpha beta && echo NS3_EXT_OK", "ARGS: [alpha] [beta]"),
        ("pipeline_ext_ext", "/bin/ns3fix args hello pipe | /bin/ns3fix upper", "ARGS: [HELLO] [PIPE]"),
        ("pipeline_builtin_ext", "echo builtin-to-ext | /bin/ns3fix upper", "BUILTIN-TO-EXT"),
        ("pipeline_ext_builtin", "/bin/ns3fix args one | while read line; do echo \"READ:$line\"; done", "READ:ARGS: [one]"),
        ("redirects_out_append_in", "echo first > /ns3.out && echo second >> /ns3.out && /bin/ns3fix upper < /ns3.out", "SECOND"),
        ("redirect_2to1", "/bin/ns3fix stderr > /ns3.err 2>&1 && while read l; do echo \"MERGED:$l\"; done < /ns3.err", "MERGED:NS3_STDERR_LINE"),
        ("heredoc", "/bin/ns3fix upper <<'EOF'\nhere-doc-body\nEOF", "HERE-DOC-BODY"),
        ("cmd_subst", 'out=$(/bin/ns3fix args subst); echo "GOT:$out"', "GOT:ARGS: [subst]"),
        ("and_or_status", "/bin/ns3fix status 7; s=$?; (/bin/ns3fix status 1 || echo NS3_OR_OK) && echo \"NS3_ST=$s\"", "NS3_ST=7"),
        ("functions", 'ns3fn() { echo "FN:$1"; return 3; }; ns3fn hi; echo "FN_RC=$?"', "FN_RC=3"),
        ("export_env", "export NS3_VAR=nimbus_ok; /bin/ns3fix env NS3_VAR", "NS3_VAR=nimbus_ok"),
        ("cd_relative", "cd /bin && /bin/ns3fix pwd && cd / && echo NS3_CD_OK", "PWD=/bin"),
    ]
    for name, cmd, marker in checks:
        run_cmd(console, cmd, marker, timeout=30.0, is_metal=is_metal)
        print(f"  [PASS] interactive NS2 case: {name}", flush=True)
    results["ns2_interactive_cases"] = len(checks)

    # 6. Cooked-mode Ctrl-C ends a runaway foreground external child (`ns3fix spin`) and brush survives!
    m = console.mark()
    console.send(b"/bin/ns3fix spin\r")
    wait_for_line(console, "NS3_SPIN_READY", since=m, timeout=25.0)
    t_kill = time.monotonic()
    time.sleep(0.4 if is_metal else 0.2)
    # Mark before sending: on metal send() lingers 0.3 s after the byte, and once console
    # input arrives in bursts (J978_r44_001) the prompt can return inside that linger.
    m_post = console.mark()
    console.send(b"\x03")
    # Wait for brush prompt to come back quickly (well under the 60s spin duration!).
    console.wait_for("brush-", since=m_post, timeout=15.0)
    kill_elapsed = round(time.monotonic() - t_kill, 2)
    assert "NS3_SPIN_TIMED_OUT" not in console.text()[m:], "spin child was not killed by Ctrl-C"
    run_cmd(console, 'echo "NS3_SIGINT_RC=$?"', "NS3_SIGINT_RC=130", is_metal=is_metal)
    run_cmd(console, "echo NS3_SHELL_SURVIVED_OK", "NS3_SHELL_SURVIVED_OK", is_metal=is_metal)
    results["ctrl_c_runaway_child"] = {"status": 130, "seconds": kill_elapsed, "survived": True}
    print(f"  [PASS] Ctrl-C killed runaway child (rc=130 in {kill_elapsed}s) and brush survived", flush=True)

    # 7. Clean exit returns to Sora's kumoza recovery prompt.
    m = console.mark()
    console.send(b"exit 0\r")
    console.wait_for("└──// ", since=m, timeout=20.0)
    results["returned_to_sora"] = True
    print("  [PASS] clean exit returned to Sora recovery prompt", flush=True)
    return results


def run_qemu_persist_history(out_dir, image_dir):
    print("==> QEMU Phase 2: persistent $HOME/.brush_history on RedoxFS root", flush=True)
    pdir = out_dir / "qemu-persist"
    pdir.mkdir()
    disk = pdir / "root.img"
    made = subprocess.run(
        [
            "cargo",
            "xtask",
            "redoxfs-image",
            str(disk),
            "--size",
            "64",
            "--uuid",
            "NS3 persistent history root",
            "--root",
            "--force",
        ],
        cwd=ROOT,
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    m_uuid = re.search(r"root = uuid:([0-9a-f-]{32,36})", made)
    if not m_uuid:
        raise RuntimeError(f"could not parse RedoxFS UUID from: {made!r}")
    root_uuid = m_uuid.group(1)

    esp = pdir / "esp"
    shutil.copytree(image_dir, esp)
    patch_disposable_esp(esp, fat_img=None, manifest_extra=f"root = uuid:{root_uuid}\n")
    console = QemuConsole(esp, pdir / "serial.log", disk=disk)
    try:
        console.wait_for(f"root: redoxfs uuid:{root_uuid} mounted at /", timeout=120.0)
        console.wait_for("INDRA login:", timeout=120.0)
        login_and_start_brush(console, is_metal=False)
        # First brush session: run a distinctive command and exit via Ctrl-D (EOF) so
        # `echo NS3_PERSIST_HISTORY_TOKEN_99` remains the newest entry in $HOME/.brush_history.
        run_cmd(console, "echo NS3_PERSIST_HISTORY_TOKEN_99", "NS3_PERSIST_HISTORY_TOKEN_99")
        m = console.mark()
        console.send(b"\x04")
        console.wait_for("└──// ", since=m, timeout=20.0)
        # Relaunch brush in a fresh process: history must reload from persistent RedoxFS /.brush_history.
        m = console.mark()
        console.send(b"brush\n")
        console.wait_for("brush-", since=m, timeout=45.0)
        time.sleep(0.4)
        # Recall the last command from the previous brush session via Ctrl-P FIRST.
        m = console.mark()
        console.send(b"\x10")
        time.sleep(0.3)
        console.send(b"\r")
        t = wait_for_line(console, "NS3_PERSIST_HISTORY_TOKEN_99", since=m, timeout=20.0)
        wait_prompt_after(console, t, "NS3_PERSIST_HISTORY_TOKEN_99", m, timeout=20.0)
        run_cmd(console, '[[ -s "$HOME/.brush_history" ]] && echo NS3_HISTFILE_PRESENT', "NS3_HISTFILE_PRESENT")
        m = console.mark()
        console.send(b"exit 0\r")
        console.wait_for("└──// ", since=m, timeout=20.0)
    finally:
        console.close()
    print("  [PASS] persistent $HOME/.brush_history survived brush exit + relaunch on RedoxFS", flush=True)
    return {"root_uuid": root_uuid, "persisted_across_relaunch": True}


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--sdk", type=Path, required=True, help="unpacked/staged NIMBUS SDK directory")
    p.add_argument("--brush", type=Path, required=True, help="built reedline brush ELF")
    p.add_argument("--target", choices=["qemu", "opi5"], default="qemu")
    p.add_argument("--out", type=Path, required=True, help="new evidence directory")
    p.add_argument("--pxehost", type=Path, default=Path("/Volumes/V93/kumo/build/tools/pxehost-kumo"))
    p.add_argument("--skip-persist", action="store_true", help="QEMU only: skip Phase 2 RedoxFS history check")
    args = p.parse_args()

    sdk = args.sdk.resolve()
    brush = args.brush.resolve()
    out = args.out.resolve()
    if out.exists():
        sys.exit(f"native-shell-ns3-smoke: {out} exists; evidence directories are never reused")
    out.mkdir(parents=True)

    print(f"native-shell-ns3-smoke: target={args.target}, out={out}", flush=True)
    ns3fix = compile_fixture(sdk, out)
    scratch_mod = load_module("nimbus_scratch", ROOT / "toolchain/sdk/scratch.py")
    fat_img = scratch_mod.make_image(ns3fix.read_bytes(), {"/bin/ns3fix": ns3fix.read_bytes()})

    hw = "qemu-virt-aarch64" if args.target == "qemu" else "orange-pi-5-plus"
    build_env = dict(os.environ, KUMO_CONSOLE_LOGLEVEL="6", KUMO_BRUSH_ELF=str(brush))
    with (out / "image-build.log").open("w") as log:
        subprocess.run(
            ["cargo", "xtask", "image", "--arch", "aarch64", "--hardware", hw],
            cwd=ROOT,
            env=build_env,
            stdout=log,
            stderr=subprocess.STDOUT,
            check=True,
        )
    image_dir = ROOT / "build/images" / hw
    report = {
        "schema": 1,
        "plan": "PLAN/028 NS3",
        "target": args.target,
        "hardware": hw,
        "brush_sha256": sha256(brush),
        "ns3fix_sha256": sha256(ns3fix),
        "sdk_manifest_sha256": sha256(sdk / "NIMBUS-SDK.json") if (sdk / "NIMBUS-SDK.json").is_file() else None,
        "head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
    }

    try:
        if args.target == "qemu":
            esp = out / "qemu-esp"
            shutil.copytree(image_dir, esp)
            patch_disposable_esp(esp, fat_img=fat_img)
            print("==> QEMU Phase 1: interactive NS3 + NS2 suite + Ctrl-C runaway child", flush=True)
            console = QemuConsole(esp, out / "serial.log")
            try:
                console.wait_for("INDRA login:", timeout=120.0)
                login_and_start_brush(console, is_metal=False)
                report["interactive"] = run_interactive_suite(console, is_metal=False)
            finally:
                console.close()
            if not args.skip_persist:
                report["persistent_history"] = run_qemu_persist_history(out, image_dir)
        else:
            tftp = out / "tftp"
            shutil.copytree(image_dir, tftp)
            patch_disposable_esp(tftp, fat_img=fat_img, use_zstd=True)
            shutil.copyfile(tftp / "EFI/BOOT/BOOTAA64.EFI", tftp / "bootaa64.efi")
            print("==> OPI5: interactive NS3 + NS2 suite + Ctrl-C runaway child", flush=True)
            console = Opi5Console(tftp, out, args.pxehost)
            try:
                console.wake_and_wait_login(timeout=240.0)
                login_and_start_brush(console, is_metal=True)
                report["interactive"] = run_interactive_suite(console, is_metal=True)
            finally:
                console.close()
        report["passed"] = True
    except BaseException as exc:
        report["passed"] = False
        report["error"] = str(exc)
        (out / "result.json").write_text(json.dumps(report, indent=2) + "\n")
        raise
    finally:
        # Restore default image (without KUMO_BRUSH_ELF) so the workspace stays clean for other tools.
        default_env = {k: v for k, v in os.environ.items() if k != "KUMO_BRUSH_ELF"}
        default_env["KUMO_CONSOLE_LOGLEVEL"] = "6"
        with (out / "image-restore.log").open("w") as log:
            subprocess.run(
                ["cargo", "xtask", "image", "--arch", "aarch64", "--hardware", hw],
                cwd=ROOT,
                env=default_env,
                stdout=log,
                stderr=subprocess.STDOUT,
                check=False,
            )

    (out / "result.json").write_text(json.dumps(report, indent=2) + "\n")
    print(f"NATIVE SHELL NS3 PROOF OK ({args.target})", flush=True)


if __name__ == "__main__":
    main()
