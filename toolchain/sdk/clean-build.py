#!/usr/bin/env python3
#J968_r34_007
"""Build with an empty target/sysroot/image tree at stable source paths, then restore caches.

Cargo embeds staged path package identities in crate metadata, so two cloned source roots
would test different inputs. Each run gets distinct empty directories at the same paths;
both completed directory trees and the original warm caches are retained independently.
"""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys

root, stage, ledger_path = map(lambda p: Path(p).resolve(), sys.argv[1:])
paths = [Path("target"), Path("build/sysroot"), Path("build/images")]
if any(stage.is_relative_to(root / p) for p in paths):
    sys.exit("nimbus: clean-build SDK output must be outside target/, build/sysroot/ and build/images/")
cache = root / "build/nimbus-clean-builds"
cache.mkdir(parents=True, exist_ok=True)
lock = root / "build/.nimbus-clean-build-lock"
try:
    lock.mkdir()
except FileExistsError:
    sys.exit("nimbus: another clean build owns the cache-parking lock")
index = 1
while True:
    snapshot = cache / f"run-{index:03}"
    try:
        snapshot.mkdir()
        break
    except FileExistsError:
        index += 1
parked = []
process = None
record = {"schema": 1, "snapshot": str(snapshot), "source_paths": "fixed, source stages rebuilt",
          "fresh_directories": [str(p) for p in paths], "original_caches_restored": False}


def interrupted(signum, frame):
    raise KeyboardInterrupt


signal.signal(signal.SIGTERM, interrupted)
try:
    for relative in paths:
        path = root / relative
        if path.is_symlink():
            raise RuntimeError(f"refusing to park a symlinked build cache: {path}")
        destination = snapshot / "warm" / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        existed = path.exists()
        if existed:
            path.rename(destination)
        parked.append((relative, existed))
        assert not path.exists()
    record["initially_empty"] = True
    env = os.environ.copy()
    for key in ("CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER",
                "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"):
        env.pop(key, None)
    env.update(KUMO_SDK_OUT=str(stage), CARGO_INCREMENTAL="0", CCACHE_DISABLE="1", SCCACHE_RECACHE="1")
    print(f"nimbus: CLEAN BUILD {snapshot.name}: target/sysroot/images absent; original caches parked", flush=True)
    process = subprocess.Popen(["sh", str(root / "scripts/kumo-sdk.sh")], cwd=root, env=env, start_new_session=True)
    record["exit_code"] = process.wait()
except BaseException:
    if process is not None and process.poll() is None:
        os.killpg(process.pid, signal.SIGTERM)
        try:
            process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()
    raise
finally:
    for relative, existed in reversed(parked):
        path = root / relative
        built = snapshot / "built" / relative
        built.parent.mkdir(parents=True, exist_ok=True)
        if path.exists():
            path.rename(built)
        if existed:
            (snapshot / "warm" / relative).rename(path)
    record["original_caches_restored"] = True
    ledger_path.parent.mkdir(parents=True, exist_ok=True)
    ledger_path.write_text(json.dumps(record, indent=2, sort_keys=True) + "\n")
    lock.rmdir()
    print(f"nimbus: restored original build caches; retained clean outputs at {snapshot / 'built'}", flush=True)
sys.exit(record["exit_code"])
