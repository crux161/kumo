#!/usr/bin/env python3
#J990_r57_001
#J992_r60_001
"""Check a running amd64 KUMO against lib/kumo-virtio/PROFILE.md, from outside the guest, on QEMU.

Two guests boot at once. `plain` has the devices KUMO's lanes use, all modern. `mixed` makes KUMO
choose: a legacy-only disk ahead of the good one, transitional IDs, packed queues on offer, a disk
queue of 4, a second usable disk, a network card behind a bridge and a virtio-rng.

What each device was given is read from QEMU (which features, which queues, what status) and from
guest-physical memory (ACPI tables, PCI configuration space, MSI-X tables). Only the rules about
the kernel's own choices are read from its log. The accepted features and the queue sizes come from
PROFILE.md's device table, so that table and the drivers cannot drift apart.

Not checked here: the socket device (QEMU needs Linux's vhost for it), T2 and the rest of the
timekeeping, D-3 to D-5, C-2, N-2, N-3 and S-*, and Power. Kimbap's lanes run most of those.

Exit status 0 means every rule passed. Evidence: report.json and one serial log per guest, under
--output (default build/verification/profile-smoke).
"""
import argparse
import json
import os
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ESP = ROOT / "build/images/generic-uefi-x86_64"
PROFILE = ROOT / "lib/kumo-virtio/PROFILE.md"
OVMF = [Path("/opt/homebrew/share/qemu"), Path("/usr/local/share/qemu"), Path("/usr/share/qemu")]
RAM_MIB = 1088
BOOT_SECONDS = 60  # it takes about 7
LIVE = "x86_64 MUREX userland online: Sora serving; console live."
READY = [LIVE, "drv-virtio-blk: disk offered (read-write, flush barrier)",
         "drv-virtio-console: online", "drv-virtio-net: online"]
CRASHES = ["TOWER: KERNEL PANIC", "x86: fatal exception", "MUREX userland ended"]

# QEMU's name for a device, the profile's column, and its interrupt vector (rule V8).
KINDS = {"virtio-blk": ("Disk", 0x32), "virtio-serial": ("Console", 0x33), "virtio-net": ("Network", 0x34)}
VIRTIO_IDS = {0x1000: "virtio-net", 0x1001: "virtio-blk", 0x1003: "virtio-serial", 0x1005: "virtio-rng",
              0x1041: "virtio-net", 0x1042: "virtio-blk", 0x1043: "virtio-serial", 0x1044: "virtio-rng"}
MSI_ADDRESS = 0xFEE00000
MEMORY, BUS_MASTER, INTX_DISABLE = 1 << 1, 1 << 2, 1 << 10
WORKING = {"ACKNOWLEDGE", "DRIVER", "FEATURES_OK", "DRIVER_OK"}


def virtio_pci(kind, name, options="disable-legacy=on"):
    return ["-device", f"{kind},id={name},{options}"]


def disk(name, path, options="disable-legacy=on", readonly=False):
    source = f"fat:{path}" if readonly else path
    drive = f"if=none,id={name}-image,format=raw,file={source},readonly={'on' if readonly else 'off'}"
    return ["-drive", drive, *virtio_pci("virtio-blk-pci", name, f"drive={name}-image,{options}")]


def console(options="disable-legacy=on"):
    return [*virtio_pci("virtio-serial-pci", "console", f"max_ports=1,{options}"),
            "-chardev", "null,id=terminal", "-device", "virtconsole,chardev=terminal,bus=console.0"]


def nic(name, last, options="disable-legacy=on"):
    return ["-netdev", f"user,id={name}-net,restrict=on",
            *virtio_pci("virtio-net-pci", name, f"netdev={name}-net,mac=52:54:00:4b:4d:{last:02x},{options}")]


def plain(work):
    return [*disk("esp", work / "esp", "disable-legacy=on,bootindex=1", readonly=True),
            *disk("disk", work / "disk.img"), *console(), *nic("net", 2)]


def mixed(work):
    offers = "disable-legacy=off,packed=on"
    return [*disk("esp", work / "esp", "disable-legacy=on,bootindex=1", readonly=True),
            *disk("legacy", work / "legacy.img", "disable-modern=on,disable-legacy=off"),
            *disk("disk", work / "disk.img", f"{offers},queue-size=4"),
            *disk("spare", work / "spare.img"), *console(offers), *nic("net", 2, offers),
            "-device", "pcie-root-port,id=bridge,chassis=1", *nic("far", 3, "bus=bridge"),
            *virtio_pci("virtio-rng-pci", "rng")]


# Each guest's devices, which of them KUMO must drive, and the queue sizes that differ from the
# profile's own because the device allows no more (rule V3).
GUESTS = {
    "plain": (plain, {"disk", "console", "net"}, {}),
    "mixed": (mixed, {"disk", "console", "net"}, {"disk": [4]}),
}


def device_table(text):
    """The profile's device table: column -> accepted features and queue sizes."""
    rows = {}
    for line in text.splitlines():
        cells = [cell.strip() for cell in line.strip().strip("|").split("|")]
        if len(cells) == 5:
            rows.setdefault(cells[0], cells[1:])
    features, queues = rows["Accepted features (with `VERSION_1`)"], rows["Queues: buffers × size"]
    table = {}
    for i, column in enumerate(rows[""]):
        sizes = re.findall(r"(?:\w+ (\d+) ×|(\d+) descriptors)", queues[i])
        table[column] = {"features": set(re.findall(r"`(\w+)`", features[i])),
                         "queues": [int(a or b) for a, b in sizes]}
        assert table[column]["queues"], f"PROFILE.md: no queue sizes for {column}"
    return table


class Qemu:
    MACHINE = ["qemu-system-x86_64", "-machine", "q35", "-cpu", "max", "-m", str(RAM_MIB)]
    CODE, VARS = "edk2-x86_64-code.fd", "edk2-i386-vars.fd"

    def __init__(self, name, out):
        self.name, self.serial = name, out / f"{name}.log"
        self.work = Path(tempfile.mkdtemp(prefix=f"kumo-{name}-", dir="/tmp"))  # short, for the sockets
        shutil.copytree(ESP, self.work / "esp")
        for conf in (self.work / "esp").rglob("nijigumo.conf"):
            lines = [line for line in conf.read_text().splitlines() if line.split("=")[0].strip() != "options"]
            conf.write_text("\n".join([*lines, "options = kumo.serve", ""]))
        for image in ("disk", "spare", "legacy"):
            with open(self.work / f"{image}.img", "wb") as file:
                file.truncate(64 << 20)
        self.serial.unlink(missing_ok=True)
        monitor = self.work / "qmp"
        self.stderr = open(self.work / "stderr", "w+")
        self.process = subprocess.Popen(
            [*self.MACHINE, "-smp", "1",
             "-display", "none", "-no-reboot", "-monitor", "none", "-nic", "none", *self.firmware(),
             *GUESTS[name][0](self.work),
             "-serial", f"file:{self.serial}", "-qmp", f"unix:{monitor},server=on,wait=off"],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=self.stderr)
        self.monitor = monitor

    def firmware(self):
        share = next(path for path in OVMF if (path / self.CODE).is_file())
        shutil.copyfile(share / self.VARS, self.work / "vars.fd")
        return ["-drive", f"if=pflash,format=raw,unit=0,readonly=on,file={share / self.CODE}",
                "-drive", f"if=pflash,format=raw,unit=1,file={self.work / 'vars.fd'}"]

    def log(self):
        return self.serial.read_text(errors="replace").replace("\r", "") if self.serial.exists() else ""

    def wait_ready(self):
        """None once every driver is up, else what is wrong. A guest that is only stuck can still be judged."""
        deadline = time.monotonic() + BOOT_SECONDS
        while time.monotonic() < deadline:
            text = self.log()
            crash = next((line for line in CRASHES if line in text), None)
            if crash or self.process.poll() is not None:
                self.stderr.seek(0)
                raise RuntimeError(f"guest died: {crash or self.stderr.read().strip()}")
            if all(line in text for line in READY):
                return None
            time.sleep(0.2)
        return (f"not up after {BOOT_SECONDS} s; missing {[line for line in READY if line not in text]}")

    def connect(self):
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.settimeout(20)
        self.socket.connect(str(self.monitor))
        self.file = self.socket.makefile("rw")
        self.file.readline()
        self.ask("qmp_capabilities")

    def ask(self, command, **arguments):
        self.file.write(json.dumps({"execute": command, "arguments": arguments}) + "\n")
        self.file.flush()
        while True:
            reply = json.loads(self.file.readline())
            if "error" in reply:
                raise RuntimeError(f"{command}: {reply['error']['desc']}")
            if "return" in reply:
                return reply["return"]

    def memory(self, address, length):
        """Guest-physical memory, as the CPU sees it: RAM, configuration space or a BAR."""
        dump = self.work / "memory"
        self.ask("pmemsave", val=address, size=length, filename=str(dump))
        return dump.read_bytes()

    def close(self):
        self.process.kill()
        self.process.wait()
        self.stderr.close()
        shutil.rmtree(self.work)


def acpi_tables(guest, rsdp):
    """Walk from the RSDP the firmware gave, as KUMO does. Signature -> bytes."""
    root = guest.memory(rsdp, 36)
    if root[:8] != b"RSD PTR " or root[15] < 2:
        return {}
    xsdt = struct.unpack_from("<Q", root, 24)[0]

    def table(address):
        return guest.memory(address, struct.unpack_from("<I", guest.memory(address, 8), 4)[0])
    entries = table(xsdt)[36:]
    found = {"XSDT": entries}
    for at in range(0, len(entries), 8):
        data = table(struct.unpack_from("<Q", entries, at)[0])
        found[data[:4].decode("ascii", "replace")] = data
    return found


def capabilities(config):
    at, found = config[0x34] & 0xFC if config[6] & 0x10 else 0, []
    while at and len(found) < 48:
        found.append((config[at], at))
        at = config[at + 1] & 0xFC
    return found


def bars(config):
    found, index = {}, 0
    while index < 6:
        low = struct.unpack_from("<I", config, 0x10 + 4 * index)[0]
        wide = low & 0b111 == 0b100
        if low and not low & 1:
            high = struct.unpack_from("<I", config, 0x14 + 4 * index)[0] if wide else 0
            found[index] = high << 32 | low & ~0xF
        index += 2 if wide else 1
    return found


def pci_function(guest, ecam, slot):
    """What bus 0's `slot` says about itself: identity, command, virtio structures and MSI-X."""
    config = guest.memory(ecam + (slot << 15), 4096)
    vendor, device, command = struct.unpack_from("<HHH", config)
    function = {"slot": slot, "id": device, "command": command, "bars": bars(config), "structures": []}
    if vendor != 0x1AF4 or device not in VIRTIO_IDS:
        return None
    for kind, at in capabilities(config):
        if kind == 9 and config[at + 3] in (1, 2, 3, 4):
            offset, length = struct.unpack_from("<II", config, at + 8)
            function["structures"].append([config[at + 3], config[at + 4], offset, length])
        elif kind == 0x11:
            control, table = struct.unpack_from("<HI", config, at + 2)
            entries = (control & 0x7FF) + 1
            function["msix"] = {"enabled": bool(control & 1 << 15), "masked": bool(control & 1 << 14),
                                "bar": table & 7, "offset": table & ~7, "entries": entries}
            base = function["bars"].get(table & 7)
            if base is not None:
                raw = guest.memory(base + (table & ~7), 16 * entries)
                function["msix"]["table"] = [list(struct.unpack_from("<QII", raw, 16 * i)) for i in range(entries)]
    return function


def short(names):
    return {re.sub(r"^VIRTIO_(?:(?:BLK|NET|CONSOLE|RING)_F|CONFIG_S|F)_", "", name.split(":")[0]) for name in names}


def collect(guest):
    text = guest.log()
    rsdp = re.search(r"ACPI TABLES\s+Check\s+RSDP (0x[0-9a-f]+)", text)
    tables = acpi_tables(guest, int(rsdp[1], 16)) if rsdp else {}
    mcfg = tables.get("MCFG", b"")
    ecam, segment, first_bus = struct.unpack_from("<QHB", mcfg, 44) if len(mcfg) >= 60 else (None, None, None)
    functions = {}
    if ecam is not None:
        for bus in guest.ask("query-pci"):
            for device in bus["devices"] if bus["bus"] == 0 else []:
                functions[device["qdev_id"]] = pci_function(guest, ecam, device["slot"])
    devices = {}
    for entry in guest.ask("x-query-virtio"):
        status = guest.ask("x-query-virtio-status", path=entry["path"])
        name = entry["path"].split("/")[3]
        queues = []
        for index in range(status["num-vqs"]):
            try:
                queue = guest.ask("x-query-virtio-queue-status", path=entry["path"], queue=index)
            except RuntimeError:
                continue  # QEMU keeps numbers for queues the device never set up
            if queue["vring-desc"]:
                queues.append({"index": index, "size": queue["vring-num"], "device allows": queue["vring-num-default"],
                               "address": queue["vring-desc"]})
        accepted = status["guest-features"]
        devices[name] = {
            "kind": entry["name"], "pci": functions.get(name), "mmio": not entry["path"].endswith("/virtio-backend"),
            "offered": sorted(short(status["host-features"]["dev-features"] + status["host-features"]["transports"])),
            "accepted": sorted(short(accepted["dev-features"] + accepted["transports"])),
            "accepted unknown": {key: value for key, value in accepted.items() if key.startswith("unknown")},
            "status": sorted(short(status["status"]["statuses"])), "queues": queues,
        }
    version = guest.ask("query-version")["qemu"]
    return {"qemu": "{major}.{minor}.{micro}".format(**version),
            "acpi": {name: data.hex() for name, data in tables.items() if name in ("APIC", "FACP", "MCFG", "XSDT")},
            "mcfg": [ecam, segment, first_bus], "devices": devices}


class Verdicts:
    def __init__(self, guest):
        self.guest, self.rows = guest, []

    def rule(self, name, ok, what):
        self.rows.append([name, bool(ok), what])


def judge_log(v, text):
    def says(rule, pattern, what):
        v.rule(rule, re.search(pattern, text), what)
    says("M1", r"x2APIC / TIMER .* OK", "the x2APIC timer runs")
    says("M2", r"nijigumo: BootInfo ABIv\d+ ", "Nijigumo handed over BootInfo")
    says("M5", r"RNG SEED\s+Check\s+seeded from firmware", "firmware entropy seeds the kernel")
    says("M6", r"rtc time\s+: unix [1-9]\d* ns from GetTime", "firmware tells the time")
    says("A2", r"ACPI MADT .* OK", "KUMO accepts the MADT")
    says("A4", r"ACPI POWER\s+Check\s+S5 type \d+ at 0x[1-9a-f][0-9a-f]* .* OK", "KUMO finds S5 and its port")
    says("A5", r"ACPI POWER\s+Check .*reset Some\(", "KUMO finds the reset register")
    says("T1", r"PIC / PIT .* OK", "the PIT ticks through the PIC")
    v.rule("T3", LIVE in text, "COM1 carries the boot log")
    v.rule("P6", all(text.count(line) == 1 for line in (
        "drv-virtio-blk: proc koid", "drv-virtio-console: proc koid", "drv-virtio-net: proc koid")),
        "one driver of each kind")
    says("Devices", r"virtio: no socket device on PCI bus 0", "a missing device is reported and tolerated")


def judge_acpi(v, facts):
    tables = {name: bytes.fromhex(data) for name, data in facts["acpi"].items()}
    v.rule("A1", tables.get("XSDT"), "ACPI 2.0 RSDP and XSDT")
    madt, at, kinds = tables.get("APIC", b""), 44, []
    while at + 2 <= len(madt) and madt[at + 1]:
        kinds.append(madt[at])
        at += madt[at + 1]
    v.rule("A2", (kinds.count(0), kinds.count(1)) == (1, 1), f"MADT: {kinds.count(0)} CPU, {kinds.count(1)} I/O APIC")
    base, segment, first_bus = facts["mcfg"]
    v.rule("A3", base and (segment, first_bus) == (0, 0), "MCFG: segment 0 from bus 0")
    fadt = tables.get("FACP", b"")
    v.rule("A4", len(fadt) >= 68 and struct.unpack_from("<I", fadt, 64)[0], "FADT names the PM1 control port")
    v.rule("A5", len(fadt) >= 129 and fadt[116] == 1 and struct.unpack_from("<Q", fadt, 120)[0],
           "FADT names an I/O-port reset register")


def judge_layout(v, name, pci):
    """The host's side of a usable device: P2 to P5 and V6."""
    structures, msix = pci["structures"], pci.get("msix")
    v.rule("V6", msix and "table" in msix, f"{name}: MSI-X with a mapped table")
    homes = {bar for _, bar, _, _ in structures}
    v.rule("P3", {kind for kind, *_ in structures} == {1, 2, 3, 4} and len(homes) == 1,
           f"{name}: all four structures in BAR {sorted(homes)}")
    if not msix or len(homes) != 1:
        return
    start, end = min(s[2] for s in structures), max(s[2] + s[3] for s in structures)
    v.rule("P3", end - start <= 1 << 20, f"{name}: structures span {end - start:#x} bytes")
    v.rule("P5", homes | {msix["bar"]} <= pci["bars"].keys(), f"{name}: firmware assigned the BARs")
    pages = {(bar, page) for _, bar, offset, length in structures
             for page in range(offset >> 12, (offset + length + 4095) >> 12)}
    last = msix["offset"] + 16 * msix["entries"] - 1
    table = {(msix["bar"], page) for page in range(msix["offset"] >> 12, (last >> 12) + 1)}
    v.rule("P4", not pages & table, f"{name}: the MSI-X table shares no page with the structures")


def judge_driven(v, name, device, expected, sizes):
    column, vector = KINDS[device["kind"]]
    want = expected[column]["features"] | {"VERSION_1"}
    v.rule("V1", set(device["accepted"]) == want and not device["accepted unknown"],
           f"{name}: accepted {' '.join(device['accepted'])}, profile says {' '.join(sorted(want))}")
    v.rule("P2", "VERSION_1" in device["offered"], f"{name}: offers VERSION_1")
    v.rule("V2", "IOMMU_PLATFORM" not in device["offered"] and "ACCESS_PLATFORM" not in device["offered"],
           f"{name}: host does not ask for an IOMMU")
    v.rule("Devices", set(device["status"]) == WORKING, f"{name}: status {' '.join(device['status'])}")
    want = sizes or expected[column]["queues"]
    got = [queue["size"] for queue in device["queues"]]
    v.rule("V3", got == want and [queue["index"] for queue in device["queues"]] == list(range(len(want))),
           f"{name}: queue sizes {got}, profile says {want}")
    v.rule("M4", all(0 < queue["address"] < 512 << 30 for queue in device["queues"]), f"{name}: queues in RAM")
    if device["mmio"]:
        return
    pci = device["pci"]
    v.rule("P1", pci, f"{name}: on bus 0")
    if not pci:
        return
    judge_layout(v, name, pci)
    command = pci["command"]
    v.rule("V6", command & MEMORY and command & BUS_MASTER and command & INTX_DISABLE,
           f"{name}: memory and bus mastering on, INTx off ({command:#06x})")
    msix = pci.get("msix", {})
    first, *rest = msix.get("table") or [[0, 0, 1]]
    v.rule("V6", msix.get("enabled") and not msix.get("masked") and not first[2] & 1 and all(e[2] & 1 for e in rest),
           f"{name}: MSI-X on, entry 0 open, {len(rest)} others masked")
    v.rule("V8", first[:2] == [MSI_ADDRESS, vector],
           f"{name}: message {first[1]:#x} to {first[0]:#x}, profile says {vector:#x} to {MSI_ADDRESS:#x}")


def judge_left_alone(v, rule, name, device):
    """A device KUMO must not use ends reset, with nothing accepted, no queue and no MSI-X."""
    idle = not (device["status"] or device["accepted"] or device["accepted unknown"] or device["queues"])
    v.rule(rule, idle, f"{name}: left reset")
    if device["pci"]:
        quiet = not device["pci"].get("msix", {}).get("enabled") and not device["pci"]["command"] & INTX_DISABLE
        v.rule("V5" if rule == "D-1" else rule, quiet, f"{name}: MSI-X off, and INTx not left disabled")


# Why each device KUMO must not drive is there.
SPURNED = {"esp": "D-1", "legacy": "P2", "spare": "P6", "far": "P1", "rng": "P7"}


def judge(name, facts, text, expected):
    v = Verdicts(name)
    _, driven, sizes = GUESTS[name]
    judge_log(v, text)
    judge_acpi(v, facts)
    v.rule("D-1", re.search(r"virtio: PCI 00:0x[0-9a-f]+ skipped: read-only disk", text), "esp: refused as read-only")
    for device, details in sorted(facts["devices"].items()):
        if device in driven:
            judge_driven(v, device, details, expected, sizes.get(device))
        else:
            judge_left_alone(v, SPURNED[device], device, details)
    v.rule("Devices", driven <= facts["devices"].keys(), "every expected device was found")
    if name == "mixed":
        offered = facts["devices"]["disk"]["offered"]
        v.rule("V1", {"RING_PACKED", "PACKED"} & set(offered), "disk: packed queues were on offer")
        ids = {facts["devices"][device]["pci"]["id"] for device in driven}
        v.rule("P2", ids == {0x1000, 0x1001, 0x1003}, "transitional IDs are accepted")
    return v.rows


def run(name, out, expected):
    guest = Qemu(name, out)
    try:
        late = guest.wait_ready()
        guest.connect()
        facts = collect(guest)
        return facts, [["boot", not late, late or "every driver is up"], *judge(name, facts, guest.log(), expected)]
    except (RuntimeError, OSError) as error:
        return None, [["boot", False, str(error)]]
    finally:
        guest.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--output", type=Path, default=ROOT / "build/verification/profile-smoke")
    parser.add_argument("--no-build", action="store_true",
                        help="use the staged amd64 image as it is (it needs KUMO_CONSOLE_LOGLEVEL=7)")
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=True)
    expected = device_table(PROFILE.read_text())
    if not args.no_build:
        build = subprocess.run(["cargo", "xtask", "image", "--arch", "x86_64", "--hardware", "generic-uefi-x86_64"],
                               cwd=ROOT, env=dict(os.environ, KUMO_CONSOLE_LOGLEVEL="7"), capture_output=True, text=True)
        if build.returncode:
            sys.exit("KUMO image build failed:\n" + build.stderr[-3000:])
    with ThreadPoolExecutor() as pool:
        runs = {name: pool.submit(run, name, out, expected) for name in GUESTS}
        results = {name: result.result() for name, result in runs.items()}
    failed = 0
    for name, (_, rows) in results.items():
        bad = {rule for rule, ok, _ in rows if not ok}
        print(f"{name}: holds {' '.join(dict.fromkeys(rule for rule, _, _ in rows if rule not in bad))}")
        for rule, ok, what in rows:
            if not ok:
                print(f"{name}: BREAKS {rule}: {what}")
                failed += 1
    report = {name: {"facts": facts, "rules": rows} for name, (facts, rows) in results.items()}
    (out / "report.json").write_text(json.dumps(report, indent=1) + "\n")
    total = sum(len(rows) for _, rows in results.values())
    versions = {facts["qemu"] for facts, _ in results.values() if facts}
    print(f"profile version 1 on QEMU {'/'.join(versions) or '?'}: {total - failed} of {total} checks passed")
    print("profile-smoke green" if not failed else "profile-smoke RED")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
