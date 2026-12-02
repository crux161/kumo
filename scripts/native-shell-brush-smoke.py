#!/usr/bin/env python3
#J971_r37_015
#J971_r37_018
"""Build the brush fork with the SDK and prove NS2 on QEMU or an OPI5 netboot."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parent.parent


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--sdk", type=Path, required=True)
    p.add_argument("--source", type=Path, help="diagnostic override: use an existing checkout")
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--target", choices=["qemu", "opi5"], default="qemu")
    p.add_argument("--no-build", action="store_true", help="diagnosis only: use the existing ELF")
    p.add_argument("--build-only", action="store_true", help="fetch and build the pinned shell without running it")
    p.add_argument("--timeout", type=float, default=300)
    p.add_argument("--pxehost", type=Path, default=Path("/Volumes/V93/kumo/build/tools/pxehost-kumo"))
    a = p.parse_args()
    sdk, out = a.sdk.resolve(), a.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    pin = json.loads((ROOT / "toolchain/brush/SOURCE.lock").read_text())
    # Cargo discovers .cargo/config in ancestor directories even for a nested
    # independent workspace. Keep consumer manifests outside the KUMO checkout.
    work = Path(tempfile.mkdtemp(prefix="nimbus-brush-"))
    (out / "work.txt").write_text(str(work) + "\n")
    env = os.environ.copy()
    for key in ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "CARGO_PROFILE_RELEASE_LTO"]:
        env.pop(key, None)
    for key, tool in [("CC", "nimbus-cc"), ("CXX", "nimbus-c++"), ("AR", "nimbus-ar")]:
        env[key + "_aarch64_unknown_kumo"] = str(sdk / "bin" / tool)
    # A replaced external libc archive does not invalidate Cargo's cached native
    # link. Give each proof its own target directory and snapshot the executable.
    env["CARGO_TARGET_DIR"] = str(out / "target")
    if a.source:
        source = a.source.resolve()
        revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=source, text=True).strip()
        changes = subprocess.check_output(["git", "status", "--porcelain"], cwd=source, text=True)
        (out / "tracked.diff").write_bytes(subprocess.check_output(["git", "diff", "HEAD"], cwd=source))
        for item in subprocess.check_output(["git", "ls-files", "--others", "--exclude-standard"], cwd=source, text=True).splitlines():
            target = out / "untracked-source" / item
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(source / item, target)
        source_mode = "diagnostic checkout"
    else:
        if a.no_build:
            p.error("--no-build requires --source")
        # Cargo fetches the complete fork at the ratified Git revision. A small
        # parser dependency discovers that checkout; the actual shell build uses
        # the fork's workspace and lockfile, rather than this fetch-only graph.
        fetch = work / "fetch"
        (fetch / "src").mkdir(parents=True)
        (fetch / "src/lib.rs").write_text("")
        (fetch / "Cargo.toml").write_text(
            '[package]\nname="nimbus-brush-fetch"\nversion="0.0.0"\nedition="2024"\n[workspace]\n'
            '[dependencies]\nbrush-parser={git=' + json.dumps(pin["repository"]) +
            ',rev=' + json.dumps(pin["revision"]) + '}\n')
        env["CARGO_HOME"] = str(work / "cargo-home")
        with (out / "fetch.log").open("w") as log:
            subprocess.run([str(sdk / "bin/nimbus-cargo"), "fetch", "--manifest-path", str(fetch / "Cargo.toml"),
                            "--target", "aarch64-unknown-kumo"], env=env, cwd=fetch,
                           stdout=log, stderr=subprocess.STDOUT, check=True)
        matches = []
        for checkout in (work / "cargo-home/git/checkouts").glob("*/*"):
            if (checkout / "tests/kumo/run.py").is_file():
                revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=checkout, text=True).strip()
                if revision == pin["revision"]:
                    matches.append(checkout)
        if len(matches) != 1:
            raise RuntimeError("Cargo did not fetch exactly one checkout of the pinned brush revision")
        source = work / "source"
        shutil.copytree(matches[0], source, symlinks=True, ignore=shutil.ignore_patterns(".git", "target"))
        revision, changes, source_mode = pin["revision"], "", "cargo pinned revision"
    (out / "source.json").write_text(json.dumps({"revision": revision, "changes": changes,
        "mode": source_mode, "pin": pin}, indent=2) + "\n")
    if (sdk / "DIAGNOSTIC.json").exists():
        shutil.copy2(sdk / "DIAGNOSTIC.json", out / "SDK-DIAGNOSTIC.json")
    if not a.no_build:
        with (out / "build.log").open("w") as log:
            subprocess.run([str(sdk / "bin/nimbus-cargo"), "build", "--release", "--no-default-features",
                            "--features", ",".join(pin["features"]), "--bin", pin["binary"]], cwd=source, env=env,
                           stdout=log, stderr=subprocess.STDOUT, check=True)
    elf = (source / "target" if a.no_build else out / "target") / ("aarch64-unknown-kumo/release/" + pin["binary"])
    shutil.copy2(elf, out / "brush.elf")
    if a.build_only:
        print("Native brush built: " + str(out / "brush.elf"))
        return
    suite = source / "tests/kumo/run.py"
    command = ["python3", str(suite), "--sdk", str(sdk), "--brush", str(out / "brush.elf"), "--out", str(out / "suite")]
    tree = out / "tftp"
    if a.target == "opi5":
        command += ["--netboot", str(tree)]
    subprocess.run(command, check=True)
    if a.target == "qemu":
        print("NS2 BRUSH QEMU GREEN")
        return
    board = load("brush_board", ROOT / "scripts/metal-sh3e.py")
    board.PXEHOST = a.pxehost.resolve()
    if subprocess.run(["lsof", board.SERIAL], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0:
        raise RuntimeError("serial adapter is already in use")
    record = json.loads((tree / "NIMBUS-DEPLOY.json").read_text())
    marker = "NIMBUS-STATUS " + record["token"] + " "
    log = out / "serial.log"
    host = board.start_pxehost(tree, out / "pxehost.log")
    tio = master = None
    try:
        tio, master = board.start_tio(log)
        time.sleep(3)
        board.send_raw(b"\n")
        time.sleep(3)
        board.wake_board(log)
        deadline = time.monotonic() + a.timeout
        while marker not in board.log_whole(log):
            if time.monotonic() >= deadline:
                raise RuntimeError("no native brush status record before timeout")
            time.sleep(0.5)
        deadline = time.monotonic() + 60
        while "INDRA login:" not in board.capture_text(log)[-4000:]:
            if time.monotonic() >= deadline:
                raise RuntimeError("no login prompt after native brush exit")
            time.sleep(0.5)
        time.sleep(2)
    finally:
        if tio is not None:
            board.stop_all(host, tio, master)
        else:
            host.terminate()
            host.wait(timeout=5)
    with (out / "status.log").open("w") as status_log:
        status = subprocess.run([str(sdk / "bin/nimbus-deploy"), "--status", str(tree), str(log)],
                                stdout=status_log, stderr=subprocess.STDOUT).returncode
    result = load("brush_suite", suite).verify(log.read_text(errors="replace"), status)
    result.update({"target": "opi5", "token": record["token"], "source": revision})
    (out / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    assert result["passed"], result
    print("NS2 BRUSH OPI5 GREEN")


if __name__ == "__main__":
    main()
