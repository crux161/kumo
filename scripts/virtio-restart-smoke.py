#!/usr/bin/env python3
#J990_r58_001
#J992_r59_001
#J992_r60_001
"""Kill KUMO's virtio drivers in QEMU guests and check what becomes of their devices.

DESIGN/027 D4: when a driver dies, Sora resets its device before the memory they shared is used for
anything else, then starts another driver. Seven guests run at once:

  media   the disk's driver dies under a RedoxFS volume in use, then the network's and the console's,
          all before Sora serves
  root    the disk's driver dies under `/`
  fat     the disk's driver dies under a FAT volume, and keeps dying until Sora gives it up
  serve   somebody logs in over the virtio console and kills all three from there
  busy    the disk's driver dies with a slow read in flight, and the next owner of its memory watches it
  limits  a device that ignores its reset keeps its memory and gets no driver; so does one whose
          driver dies a fourth time in ten seconds, but that one is reset
  hidden  the same for devices that say they are reset while their queues still run

The guests are amd64 with virtio over PCI, or with `--arch aarch64` arm64 with virtio over MMIO. There the
boot disk is one of the virtio disks too, ahead of the data disk, and the disk shares its page of
registers with the boot disk, the console with the network.

Each is judged by its log and, from outside, by what QEMU says of its devices. QEMU on macOS has no
virtio socket, so that driver's restart is not covered. The proof image has KUMO_REDOXPROBE=1 for the
probe and `virtio-kill`, and a throwaway root password. The default image is built again afterwards.
"""
import argparse
import hashlib
import importlib.util
import json
import os
import pty
import re
import secrets
import shutil
import socket
import socketserver
import struct
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SEED = "r58 virtio root"
UUID = hashlib.sha256(SEED.encode()).hexdigest()[:32]
HARDWARE = {"x86_64": "generic-uefi-x86_64", "aarch64": "qemu-virt-aarch64"}


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), ROOT / f"scripts/{name}.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


sys.dont_write_bytecode = True
profile, axh = load("profile-smoke"), load("netstack-smoke")


def set_password(shadow, password):
    """Drive `cargo xtask passwd root`, which reads only from a terminal."""
    pid, fd = pty.fork()
    if pid == 0:
        os.chdir(ROOT)
        os.execvpe("cargo", ["cargo", "xtask", "passwd", "root"], dict(os.environ, KUMO_SHADOW=str(shadow)))
    seen, prompts = b"", [b"New KUMO password for root: ", b"Retype it: "]
    while True:
        try:
            data = os.read(fd, 4096)
        except OSError:
            break
        if not data:
            break
        seen += data
        if prompts and prompts[0] in seen:
            time.sleep(0.2)  # the prompt is written just before echo goes off
            os.write(fd, password.encode() + b"\n")
            prompts.pop(0)
    if os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]):
        sys.exit("cargo xtask passwd failed")


class Virt(profile.Qemu):
    MACHINE = ["qemu-system-aarch64", "-machine", "virt,gic-version=3", "-cpu", "cortex-a72", "-m", "2048",
               "-global", "virtio-mmio.force-legacy=false"]
    CODE, VARS = "edk2-aarch64-code.fd", "edk2-arm-vars.fd"


def build(**extra):
    env = {key: value for key, value in os.environ.items() if key not in ("KUMO_REDOXPROBE", "KUMO_SHADOW")}
    result = subprocess.run(["cargo", "xtask", "image", "--arch", ARCH, "--hardware", HARDWARE[ARCH]], cwd=ROOT, env=dict(env, KUMO_CONSOLE_LOGLEVEL="7", **extra),
                            capture_output=True, text=True)
    if result.returncode:
        sys.exit("KUMO image build failed:\n" + result.stderr[-3000:])


class Echo(socketserver.BaseRequestHandler):
    def handle(self):
        while data := self.request.recv(65536):
            self.request.sendall(data)


def start_peer():
    """A name server that knows one name, `peer.smoke`, and a TCP echo server, on this machine's
    loopback: QEMU's private network reaches both at 10.0.2.2. Returns their ports."""
    dns = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    dns.bind(("127.0.0.1", 0))
    socketserver.ThreadingTCPServer.daemon_threads = True
    echo = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Echo)

    def answer():
        while True:
            query, guest = dns.recvfrom(2048)
            end = query.index(b"\0", 12) + 5
            known = query[12:end] == b"\4peer\5smoke\0\0\1\0\1"
            record = b"\xc0\x0c" + struct.pack("!HHIH", 1, 1, 60, 4) + bytes([10, 0, 2, 2]) if known else b""
            header = query[:2] + struct.pack("!HHHHH", 0x8180 if known else 0x8183, 1, int(known), 0, 0)
            dns.sendto(header + query[12:end] + record, guest)

    for work in (answer, echo.serve_forever):
        threading.Thread(target=work, daemon=True).start()
    return dns.getsockname()[1], echo.server_address[1]


def stage(work, script, manifest=""):
    """Give the guest its boot script, and words for its manifest."""
    for conf in (work / "esp").rglob("nijigumo.conf"):
        axh.raw_initrd_only(conf.parent)
        conf.write_text(conf.read_text() + manifest)
        initrd = conf.parent / "initrd.img"
        files = {**axh.unpack(initrd.read_bytes()), "etc/autoexec": script.encode()}
        at, table, data = 16 + 80 * len(files), b"", b""
        for name, body in files.items():
            table += name.encode().ljust(64, b"\0") + struct.pack("<QQ", at + len(data), len(body))
            data += body
        initrd.write_bytes(b"KUMORD01" + struct.pack("<II", 1, len(files)) + table + data)


def mmio_devices(work, disk, console):
    """Eight transports share a page of registers: 0 to 7, 8 to 15 and so on."""
    return ["-drive", f"if=none,id=esp-image,format=raw,file=fat:{work / 'esp'},readonly=on",
            "-device", "virtio-blk-device,id=esp,drive=esp-image,bootindex=1,bus=virtio-mmio-bus.0",
            "-drive", f"if=none,id=disk-image,format=raw,file={work / 'disk.img'}{disk}",
            "-device", "virtio-blk-device,id=disk,drive=disk-image,bus=virtio-mmio-bus.1",
            "-device", "virtio-serial-device,id=console,max_ports=1,bus=virtio-mmio-bus.8",
            "-chardev", console, "-device", "virtconsole,chardev=terminal,bus=console.0",
            "-netdev", "user,id=net-net,restrict=on",
            "-device", "virtio-net-device,id=net,netdev=net-net,mac=52:54:00:4b:4d:02,bus=virtio-mmio-bus.9"]


def devices(work, disk="", console="null,id=terminal"):
    if ARCH == "aarch64":
        return mmio_devices(work, disk, console)
    return [*profile.disk("esp", work / "esp", "disable-legacy=on,bootindex=1", readonly=True),
            *(word + disk if "disk.img" in word else word for word in profile.disk("disk", work / "disk.img")),
            *profile.virtio_pci("virtio-serial-pci", "console", "max_ports=1,disable-legacy=on"),
            "-chardev", console, "-device", "virtconsole,chardev=terminal,bus=console.0", *profile.nic("net", 2)]


def media(work):
    shutil.copyfile(VOLUME / "volume.img", work / "disk.img")
    stage(work, "media redoxprobe write\nbg media redoxprobe crash\nvirtio-kill disk armed\nwait\n"
                "media redoxprobe verify\nmedia redoxprobe verify-crash\nvirtio-kill net\nvirtio-kill console\n")
    return devices(work)


def root(work):
    shutil.copyfile(VOLUME / "volume.img", work / "disk.img")
    stage(work, "root redoxprobe write\nbg root redoxprobe crash\nvirtio-kill disk armed\nwait\n"
                "root redoxprobe verify\nroot redoxprobe verify-crash\nmount\n", f"root = uuid:{UUID}\n")
    return devices(work)


def fat(work):
    files = axh.unpack(next((work / "esp").rglob("initrd.img")).read_bytes())
    (work / "disk.img").write_bytes(files["bin/fat32.img"])
    # The first death comes before the disk was mounted, the second while it is.
    stage(work, "virtio-kill disk\necho after one death\nmount\nvirtio-kill disk\necho after two deaths\n"
                "mount\nls /media/DISK\n" + "virtio-kill disk\n" * 2 + "echo after four deaths\nmount\n")
    return devices(work)


def serve(work):
    shutil.copyfile(VOLUME / "volume.img", work / "disk.img")
    stage(work, "echo nothing dies before the login\n")
    args = devices(work, console=f"socket,id=terminal,path={work / 'console'},server=on,wait=off")
    return [word.replace("restrict=on", "restrict=off") for word in args]


def busy(work):
    (work / "disk.img").write_bytes(b"\xa5" * (64 << 20))
    stage(work, "virtio-kill disk busy\n")
    return devices(work, disk=",throttling.iops-total=1")


def limits(work):
    stage(work, "virtio-kill console wedged\n" + "virtio-kill net\n" * 4)
    return devices(work)


def hidden(work):
    stage(work, "virtio-kill disk hidden\nvirtio-kill console hidden\nvirtio-kill net\n")
    return devices(work)


GUESTS = {guest.__name__: guest for guest in (media, root, fat, serve, busy, limits, hidden)}


class Checks:
    def __init__(self, guest):
        self.guest, self.rows = guest, []

    def that(self, what, ok):
        self.rows.append([what, bool(ok)])

    def says(self, wanted, times=1):
        found = self.guest.log().count(wanted)
        self.that(f"log says {wanted!r} {times}x" + ("" if found == times else f", not {found}x"), found == times)

    def wait(self, wanted, seconds, times=1):
        end = time.monotonic() + seconds
        while time.monotonic() < end and self.guest.process.poll() is None:
            if self.guest.log().count(wanted) >= times:
                return True
            time.sleep(0.05)
        self.that(f"log says {wanted!r} {times}x within {seconds} s", False)
        return False


ONLINE = {"drv-virtio-blk": "drv-virtio-blk: disk offered", "drv-virtio-console": "drv-virtio-console: online",
          "drv-virtio-net": "drv-virtio-net: online"}


def replaced(checks, driver, times=1):
    # Sora says so once the new driver runs; its device works a moment later.
    checks.wait(ONLINE[driver], 30, times + 1)
    checks.says(f"virtio: {driver} died; its device is reset", times)
    checks.says(f"virtio: {driver} replaced", times)
    checks.says(f"virtio-kill: {driver} runs again", times)


def driven(checks, facts, *names):
    """The replacement drives its device just as a first driver does."""
    verdicts = profile.Verdicts("")
    for name in names:
        profile.judge_driven(verdicts, name, facts["devices"][name], EXPECTED, None)
    checks.rows += [[f"{rule}: {what}", ok] for rule, ok, what in verdicts.rows]


def judge_media(checks, _):
    if not checks.wait("autoexec: done", PATIENCE) or not checks.wait(LIVE, 30):
        return
    replaced(checks, "drv-virtio-blk")
    replaced(checks, "drv-virtio-net")
    replaced(checks, "drv-virtio-console")
    for phase in ("WRITE", "CRASH", "VERIFY", "VERIFY-CRASH"):
        checks.says(f"REDOXPROBE {phase} PASS")
    checks.says("redoxprobe: reconnected; new sessions minted: ")
    checks.says("redoxfsd: mounted an existing RedoxFS volume", 2)
    checks.guest.connect()
    driven(checks, profile.collect(checks.guest), "disk", "console", "net")


def judge_root(checks, _):
    if not checks.wait("autoexec: done", PATIENCE):
        return
    checks.says(f"root: redoxfs uuid:{UUID} mounted at /")
    replaced(checks, "drv-virtio-blk")
    for phase in ("WRITE", "CRASH", "VERIFY", "VERIFY-CRASH"):
        checks.says(f"REDOXPROBE {phase} PASS")
    checks.says("/ is the initrd until reboot", 0)
    checks.guest.connect()
    driven(checks, profile.collect(checks.guest), "disk", "console", "net")


def judge_fat(checks, _):
    if not checks.wait("autoexec: done", PATIENCE) or not checks.wait(LIVE, 30):
        return
    parts = re.split(r"after (?:one death|two deaths|four deaths)\s", checks.guest.log())
    mounted = "/dev/disk5s1 on /media/DISK type fat32 (rw)"
    checks.that("mounted after one death and after two, and not after four",
                [mounted in part for part in parts] == [False, True, True, False])
    checks.that("its files are listed by the new server", "HELLO.TXT" in parts[2] if len(parts) == 4 else False)
    checks.says("virtio: drv-virtio-blk died; its device is reset", 4)
    checks.says("virtio: drv-virtio-blk replaced", 3)
    checks.says("virtio-kill: drv-virtio-blk has no replacement")
    checks.guest.connect()
    disk = profile.collect(checks.guest)["devices"]["disk"]
    checks.that("the disk is reset", not disk["status"] and not disk["queues"])


class Terminal:
    """The host's end of the virtio console."""

    def __init__(self, path):
        self.socket, self.data = socket.socket(socket.AF_UNIX), b""
        self.socket.connect(str(path))
        self.socket.settimeout(0.1)

    def type(self, line):
        start = len(self.data)
        self.socket.sendall(line.encode() + b"\r")
        return start

    def wait(self, wanted, seconds, start=0):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            if wanted in self.data[start:]:
                return True
            try:
                self.data += self.socket.recv(65536)
            except TimeoutError:
                pass
        return False


def judge_serve(checks, out):
    if not checks.wait("drv-virtio-console: online", 60):
        return
    terminal = Terminal(checks.guest.work / "console")
    if not checks.wait("autoexec: done", 30):
        return

    def step(what, wanted, seconds, start=0):
        checks.that(what, terminal.wait(wanted, seconds, start))
        return checks.rows[-1][1]

    def answers(when):
        token = secrets.token_hex(4)
        return step(f"the shell answers {when}", f"\n{token}\r".encode(), 10, terminal.type(f"echo {token}"))

    try:
        if not (step("login prompt", b"login: ", 30)
                and step("password prompt", b"Password: ", 10, terminal.type("root"))):
            return
        terminal.type(PASSWORD)
        time.sleep(1)
        if not answers("after the login"):
            return
        names, echo = start_peer()
        terminal.type(f"netpolicy dns 10.0.2.2 {names} {names} off")

        def reach(when):
            start = terminal.type(f"net netprobe reach peer.smoke {echo} 256")
            step(f"a name looked up and 256 KiB echoed {when}", b"\nnetprobe: reach PASS", 40, start)

        # The first use starts netstack.
        reach("by the first network driver")
        terminal.type("virtio-kill net")
        checks.wait("virtio-kill: drv-virtio-net runs again", 15)
        reach("by its replacement, for the same netstack")
        checks.says("netstack: online", 1)
        checks.says("netstack: dhcp lease 10.0.2.15/24", 2)
        answers("after the network driver died")
        terminal.type("virtio-kill disk")
        checks.wait("virtio-kill: drv-virtio-blk runs again", 15)
        start = terminal.type("mount")
        step("the volume is still mounted", b"/dev/disk5s1 on /media/DISK type redoxfs (rw)", 10, start)
        terminal.type("media redoxprobe write")
        checks.wait("REDOXPROBE WRITE PASS", PATIENCE)
        terminal.type("media redoxprobe verify")
        checks.wait("REDOXPROBE VERIFY PASS", PATIENCE)
        for time_ in ("first", "second"):
            terminal.type("virtio-kill console")
            checks.wait("virtio-kill: drv-virtio-console runs again", 15, 1 if time_ == "first" else 2)
            answers(f"over the console's new driver, {time_} time")
        for driver, times in (("drv-virtio-net", 1), ("drv-virtio-blk", 1), ("drv-virtio-console", 2)):
            replaced(checks, driver, times)
        checks.guest.connect()
        driven(checks, profile.collect(checks.guest), "disk", "console", "net")
    finally:
        (out / "serve-terminal.log").write_bytes(terminal.data.replace(PASSWORD.encode(), b"***"))


def queues(guest, name):
    entry = next(entry for entry in guest.ask("x-query-virtio") if entry["path"].split("/")[3] == name)
    return guest.ask("x-query-virtio-queue-status", path=entry["path"], queue=0)["vring-desc"]


def judge_busy(checks, _):
    if not checks.wait("drv-virtio-blk: disk offered", 60):
        return
    checks.guest.connect()
    before = queues(checks.guest, "disk")
    if not checks.wait("virtio-kill: drv-virtio-blk runs again", 60):
        return
    freed = re.search(r"virtio-kill: freed memory at (0x[0-9a-f]+): (\d+) bytes written by nobody", checks.guest.log())
    checks.that("the next owner got the dead driver's memory", freed and int(freed[1], 16) == before)
    checks.that(f"nothing wrote to it ({freed and freed[2]} bytes)", freed and freed[2] == "0")
    replaced(checks, "drv-virtio-blk")
    driven(checks, profile.collect(checks.guest), "disk")


def mastering(device):
    """Whether the device may use memory by itself. Only PCI has a say in that."""
    return not device["mmio"] and device["pci"]["command"] & profile.BUS_MASTER


def judge_limits(checks, _):
    if not checks.wait("autoexec: done", PATIENCE) or not checks.wait(LIVE, 30):
        return
    checks.says("virtio: drv-virtio-console died and its device does not confirm a reset; "
                "its memory is kept and it gets no new driver")
    checks.says("virtio-kill: drv-virtio-console has no replacement")
    checks.says("virtio: drv-virtio-net died; its device is reset", 4)
    checks.says("virtio: drv-virtio-net replaced", 3)
    checks.says("virtio: drv-virtio-net: giving up (restart intensity or resources exhausted); its device stays reset")
    checks.says("virtio-kill: drv-virtio-net has no replacement")
    checks.guest.connect()
    found = profile.collect(checks.guest)["devices"]
    net = found["net"]
    checks.that("the network device is reset, with no queue and no bus mastering",
                not net["status"] and not net["queues"] and not mastering(net))
    # The "wedged" device was never really told to reset, so it still runs on its old memory.
    kept = [queue["address"] for queue in found["console"]["queues"]]
    checks.that("the other device still has its queues", len(kept) == 2)
    disk = found["disk"]["queues"][0]["address"]
    checks.that("nobody else was given that memory", all(abs(disk - at) >= 24 << 10 for at in kept))


def judge_hidden(checks, _):
    if not checks.wait("autoexec: done", PATIENCE) or not checks.wait(LIVE, 30):
        return
    for driver in ("drv-virtio-blk", "drv-virtio-console"):
        checks.says(f"virtio: {driver} died and its device does not confirm a reset; "
                    "its memory is kept and it gets no new driver")
        checks.says(f"virtio-kill: {driver} has no replacement")
        checks.says(f"virtio: {driver} died; its device is reset", 0)
    replaced(checks, "drv-virtio-net")
    checks.guest.connect()
    found = profile.collect(checks.guest)["devices"]
    # Where each one's memory starts, and how long PROFILE.md says it is.
    memory = {name: (min((queue["address"] for queue in found[name]["queues"]), default=0), size << 10)
              for name, size in (("disk", 76), ("console", 24), ("net", 112))}
    checks.that("their queues are still on", [len(found[name]["queues"]) for name in ("disk", "console")] == [1, 2])
    checks.that("they lost bus mastering",
                not any(mastering(found[name]) for name in ("disk", "console")))
    # The network's new driver got its memory after both deaths.
    start, size = memory.pop("net")
    checks.that("the next owner of memory did not get theirs",
                start and all(start + size <= at or at + length <= start for at, length in memory.values()))
    driven(checks, profile.collect(checks.guest), "net")


def run(name, out):
    guest = (Virt if ARCH == "aarch64" else profile.Qemu)(name, out)
    checks = Checks(guest)
    try:
        globals()[f"judge_{name}"](checks, out)
        text = guest.log()
        checks.that("no crash and no failed proof", not any(line in text for line in profile.CRASHES)
                    and "MICROSERVICE CONTAINED" not in text and " FAIL" not in "\n".join(
                        line for line in text.splitlines() if "REDOXPROBE" in line or "virtio-kill" in line))
        if ARCH == "aarch64":
            checks.says("virtio: mmio slot 0x0 skipped: read-only disk")
            if not hasattr(guest, "file"):
                guest.connect()
            esp = profile.collect(guest)["devices"]["esp"]
            checks.that("the boot disk is left reset", not esp["status"] and not esp["queues"])
        checks.that("QEMU still runs", guest.process.poll() is None)
    except (RuntimeError, OSError) as error:
        checks.that(str(error), False)
    finally:
        guest.close()
    return checks.rows


def main():
    global VOLUME, PASSWORD, EXPECTED, ARCH, LIVE, PATIENCE
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--arch", choices=HARDWARE, default="x86_64")
    parser.add_argument("--output", type=Path, default=ROOT / "build/verification/virtio-restart-smoke")
    parser.add_argument("--only", choices=GUESTS, action="append", help="run just this guest")
    parser.add_argument("--keep-proof-image", action="store_true", help="do not build the default image again")
    args = parser.parse_args()
    ARCH, out = args.arch, args.output.resolve()
    LIVE = "INDRA login:" if ARCH == "aarch64" else profile.LIVE
    # arm64's RedoxFS probe takes a minute by itself and longer beside other guests.
    PATIENCE = 240 if ARCH == "aarch64" else 60
    profile.ESP = ROOT / "build/images" / HARDWARE[ARCH]
    out.mkdir(parents=True, exist_ok=True)
    EXPECTED, PASSWORD = profile.device_table(profile.PROFILE.read_text()), secrets.token_hex(12)
    with tempfile.TemporaryDirectory(prefix="kumo-r58-", dir="/tmp") as scratch:
        VOLUME = Path(scratch)
        set_password(VOLUME / "shadow", PASSWORD)
        # Without brush, a login on arm64 gets Sora's own shell, which has `virtio-kill`.
        build(KUMO_REDOXPROBE="1", KUMO_SHADOW=str(VOLUME / "shadow"), KUMO_BRUSH_ELF="none")
        shutil.copytree(profile.ESP, VOLUME / "esp")
        profile.ESP = VOLUME / "esp"
        subprocess.run(["cargo", "xtask", "redoxfs-image", str(VOLUME / "volume.img"), "--size", "64", "--uuid", SEED],
                       cwd=ROOT, check=True, capture_output=True)
        names = args.only or list(GUESTS)
        profile.GUESTS = {name: (GUESTS[name], set(), {}) for name in names}
        with ThreadPoolExecutor() as pool:
            default = None if args.keep_proof_image else pool.submit(build)
            runs = {name: pool.submit(run, name, out) for name in names}
            results = {name: result.result() for name, result in runs.items()}
            if default:
                default.result()
    failed = 0
    for name, rows in results.items():
        print(f"{name}: {sum(ok for _, ok in rows)} of {len(rows)}")
        for what, ok in rows:
            if not ok:
                print(f"{name}: FAILS: {what}")
                failed += 1
    (out / "report.json").write_text(json.dumps(results, indent=1) + "\n")
    print("virtio-restart-smoke green" if not failed else "virtio-restart-smoke RED")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
