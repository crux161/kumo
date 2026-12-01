#!/usr/bin/env python3
#J970_r36_001
"""PLAN/027 SDK3: SDK2's programs, deployed by the installed SDK, on a real Orange Pi 5 Plus.

First the SDK2 proof runs unchanged (clean HOME under env -i, install from the tarball, build
and QEMU-run every program, path/license/install audits) and keeps its scratch HOME. Then,
still inside that clean environment, the *installed* SDK's `nimbus-deploy --board opi5
--netboot` stages each program into its own TFTP root. Each root is served with CRUX's local
pxehost (the SDK does not ship it). The board netboots it, and the program's exit status is
read from the serial console by the installed `nimbus-deploy --status`. The gate per program
is that status plus its stdout markers, the same ones the QEMU gate reads.

The board must be powered, cabled to the network and on the serial adapter
(scripts/metal-sh3e.py SERIAL). Between programs it is reset from its login prompt with the
kernel's escape hatch (Ctrl-\\ r), the documented safe method there.
"""
import argparse
import importlib.util
import json
from pathlib import Path
import shutil
import sys
import time

ROOT = Path(__file__).resolve().parent.parent


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--artifact", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True, help="new evidence directory")
    parser.add_argument("--pxehost", type=Path, default=ROOT / "build/tools/pxehost-kumo")
    parser.add_argument("--only", action="append", default=[], help="diagnosis only: these programs; never a gate")
    parser.add_argument("--boot-timeout", type=float, default=300.0, help="seconds per board run")
    args = parser.parse_args()
    sdk2 = load("nimbus_sdk2_proof", ROOT / "scripts/nimbus-sdk2-proof.py")
    board = load("sh3e", ROOT / "scripts/metal-sh3e.py")
    board.PXEHOST = args.pxehost.resolve()
    if not board.PXEHOST.is_file() or shutil.which("tio") is None:
        sys.exit("nimbus-sdk3-proof: needs tio and the local pxehost build")

    proof = sdk2.Proof(argparse.Namespace(artifact=args.artifact, out=args.out, keep=True, diagnose_with=[]))
    qemu_rc = proof.main()
    report = json.loads((proof.out / "report.json").read_text())
    failures = [] if qemu_rc == 0 else ["SDK2 (QEMU) stage failed: " + "; ".join(report["failures"])]
    programs = [p for p in report["programs"] if p.get("elf") and p["verdict"] == "PASS"
                and (not args.only or p["program"] in args.only)]
    sdk = f'. "$HOME/NIMBUS/{sdk2.EXPECTED_SDK}/env.sh"'
    metal = proof.out / "metal"
    metal.mkdir()
    deploys = proof.root / "home/deploy"
    deploys.mkdir()
    for program in programs:
        tree = deploys / program["program"]
        fs = "--fs " if program.get("fs") else ""
        rc, _ = proof.run(f"deploy-{program['program']}",
                          f'{sdk} && nimbus-deploy --board opi5 --netboot "{tree}" {fs}"$HOME/{program["elf"]}"')
        program["deploy_rc"] = rc
        if rc == 0:
            shutil.copy2(tree / "NIMBUS-DEPLOY.json", metal / f"{program['program']}.NIMBUS-DEPLOY.json")
        else:
            failures.append(f"{program['program']}: nimbus-deploy rc={rc}")

    results = []
    log = metal / "serial.log"
    scratch = proof.root
    tio_pid = master = None
    try:
        tio_pid, master = board.start_tio(log)
        first = True
        for program in programs:
            if program.get("deploy_rc"):
                continue
            name = program["program"]
            tree = deploys / name
            record = json.loads((tree / "NIMBUS-DEPLOY.json").read_text())
            pattern = f"NIMBUS-STATUS {record['token']} "
            mark = len(board.log_whole(log))
            pxehost = board.start_pxehost(tree, metal / f"pxehost-{name}.log")
            started = time.monotonic()
            try:
                if first:
                    # A board already running KUMO prints periodic thermal lines, which make
                    # the log non-empty before any prompt shows; poke so the prompt redraws
                    # and wake_board judges the real state.
                    time.sleep(3.0)
                    board.send_raw(b"\n")
                    time.sleep(3.0)
                    board.wake_board(log)  # whatever state the board was left in
                    first = False
                else:
                    board.send_raw(b"\x1cr")  # previous run ended at the login prompt
                deadline = started + args.boot_timeout
                seen = False
                while time.monotonic() < deadline:
                    if pattern in board.log_whole(log)[mark:]:
                        seen = True
                        break
                    time.sleep(1.0)
                # Let the login prompt arrive (it is the next safe reset point) and the
                # record's line flush, then keep this program's slice of the console.
                login_deadline = time.monotonic() + 60.0
                while seen and time.monotonic() < login_deadline:
                    if "INDRA login:" in board.capture_text(log)[-4000:]:
                        break
                    time.sleep(1.0)
                time.sleep(2.0)
            finally:
                pxehost.terminate()
                try:
                    pxehost.wait(timeout=5)
                except Exception:
                    pxehost.kill()
            console = metal / f"console-{name}.log"
            console.write_text(board.log_whole(log)[mark:])
            # The installed SDK reads the status, in the clean environment.
            guest = proof.root / f"home/{name}.console.log"
            shutil.copy2(console, guest)
            status, _ = proof.run(f"status-{name}", f'{sdk} && nimbus-deploy --status "{tree}" "{guest}"')
            text = console.read_text(errors="replace")
            missing = [m for m in program["markers"] if m not in text]
            ok = status == program["expected_status"] and not missing and "TOWER" not in text
            results.append({"program": name, "expected_status": program["expected_status"],
                            "status": status, "missing_markers": missing, "tower": "TOWER" in text,
                            "seconds": round(time.monotonic() - started, 1), "token": record["token"],
                            "gated": program.get("gated", True), "verdict": "PASS" if ok else "FAIL"})
            print(f"  metal {name}: status {status} (want {program['expected_status']}) "
                  f"{'PASS' if ok else 'FAIL'} in {results[-1]['seconds']} s", flush=True)
            if not ok and program.get("gated", True):
                failures.append(f"metal {name}: status {status}, missing {missing}")
    except Exception:
        shutil.rmtree(scratch, ignore_errors=True)
        raise
    finally:
        for stop in (lambda: tio_pid and __import__("os").kill(tio_pid, 15),
                     lambda: master and __import__("os").close(master)):
            try:
                stop()
            except (OSError, ProcessLookupError):
                pass
    gated = [r for r in results if r["gated"]]
    if args.only:
        failures.append("diagnostic run: --only " + ",".join(args.only))
    if len(gated) < 6 and not args.only:
        failures.append(f"only {len(gated)} gated programs reached the board (want 6)")
    # The deployed trees and console captures are produced files too: same builder-path audit.
    audit = proof.path_audit()
    if audit["hit_count"]:
        failures.append(f"path audit after deploy: {audit['hit_count']} hits")
    sdk3 = {"schema": 1, "plan": "PLAN/027 SDK3", "board": "orange-pi-5-plus", "artifact": report.get("sdk"),
            "sdk2_passed": qemu_rc == 0, "metal": results, "path_audit": audit,
            "failures": failures, "passed": not failures}
    (proof.out / "report-sdk3.json").write_text(json.dumps(sdk3, indent=2) + "\n")
    shutil.rmtree(proof.root, ignore_errors=True)
    for failure in failures:
        print(f"FAIL {failure}", flush=True)
    if failures:
        print("NIMBUS-SDK3 PROOF FAILED", flush=True)
        return 1
    print(f"NIMBUS-SDK3 PROOF OK: {len(results)} programs deployed by the installed SDK ran on the "
          f"Orange Pi 5 Plus with their own exit status", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
