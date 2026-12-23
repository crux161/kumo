#!/usr/bin/env python3
"""Does `poweroff` end an arm64 machine, and does `reboot` reset it?

QEMU's `virt` has no EL3, so its firmware takes PSCI calls through `hvc`, where the boards take
`smc`. Each guest runs one of the commands from its boot script. QEMU itself says how the machine
ended, and the kernel's log says who named the instruction: ACPI, or with `acpi=off` the device
tree. Nothing here covers `smc`; that needs a board.

    python3 scripts/psci-smoke.py [--output DIR]
"""
# J994_r61_001
import argparse
import importlib.util
import json
import socket
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SECONDS = 90
# Guest: its command, the machine's options, who names the instruction, and QEMU's reason.
GUESTS = {
    "poweroff": ("poweroff", "", "ACPI", "guest-shutdown"),
    "reboot": ("reboot", "", "ACPI", "guest-reset"),
    "poweroff-tree": ("poweroff", ",acpi=off", "the device tree", "guest-shutdown"),
    "reboot-tree": ("reboot", ",acpi=off", "the device tree", "guest-reset"),
}


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), ROOT / f"scripts/{name}.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


sys.dont_write_bytecode = True
restart = load("virtio-restart-smoke")


def machine(options):
    class Machine(restart.Virt):
        MACHINE = [word + options if word.startswith("virt,") else word for word in restart.Virt.MACHINE]
    return Machine


def ending(guest, deadline):
    """QEMU's reason for the machine's end, or None."""
    guest.connect()
    while (left := deadline - time.monotonic()) > 0:
        guest.socket.settimeout(left)
        try:
            line = guest.file.readline()
        except (TimeoutError, socket.timeout):
            break
        if not line:
            break
        event = json.loads(line)
        if event.get("event") == "SHUTDOWN":
            return event["data"]["reason"]
    return None


def run(name, out):
    _, options, source, reason = GUESTS[name]
    guest = machine(options)(name, out)
    try:
        while not guest.monitor.exists():
            time.sleep(0.05)
        ended = ending(guest, time.monotonic() + SECONDS)
        try:
            code = guest.process.wait(10)
        except restart.profile.subprocess.TimeoutExpired:
            code = "still running"
        log = guest.log()
        says = f"PSCI               Check     hvc, says {source}   OK"
        return [(f"the kernel's log has: {says}", says in log),
                (f"QEMU's reason is {reason}, not {ended}", ended == reason),
                (f"QEMU ends by itself with 0, not {code}", code == 0),
                ("no crash", not any(bad in log for bad in (*restart.profile.CRASHES, "CPU EXCEPTION")))]
    finally:
        guest.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--output", type=Path, default=ROOT / "build/verification/psci-smoke")
    out = parser.parse_args().output.resolve()
    out.mkdir(parents=True, exist_ok=True)
    restart.ARCH = "aarch64"
    restart.build()
    restart.profile.ESP = ROOT / "build/images" / restart.HARDWARE["aarch64"]

    def boot(command):
        def devices(work):
            restart.stage(work, f"{command}\n")
            return restart.devices(work)
        return devices

    restart.profile.GUESTS = {name: (boot(row[0]), set(), {}) for name, row in GUESTS.items()}
    with ThreadPoolExecutor() as pool:
        results = dict(zip(GUESTS, pool.map(lambda name: run(name, out), GUESTS)))
    failed = 0
    for name, rows in results.items():
        print(f"{name}: {sum(ok for _, ok in rows)} of {len(rows)}")
        for what, ok in rows:
            if not ok:
                failed += 1
                print(f"{name}: FAILS: {what}")
    print("psci-smoke RED" if failed else "psci-smoke green")
    return bool(failed)


if __name__ == "__main__":
    sys.exit(main())
