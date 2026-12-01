#!/usr/bin/env python3
#J968_r34_005
"""Verify the offline cache against the checked-in Cargo.lock before packaging it."""
import hashlib
import json
from pathlib import Path
import sys
import tomllib

lock, vendor = map(Path, sys.argv[1:])
count = 0
for package in tomllib.loads(lock.read_text())["package"]:
    if "checksum" not in package:
        continue
    crate = vendor / (package["name"] + "-" + package["version"])
    data = json.loads((crate / ".cargo-checksum.json").read_text())
    if data["package"] != package["checksum"]:
        sys.exit(f"nimbus: registry package pin mismatch: {crate.name}")
    for name, expected in data["files"].items():
        if hashlib.sha256((crate / name).read_bytes()).hexdigest() != expected:
            sys.exit(f"nimbus: registry file checksum mismatch: {crate.name}/{name}")
    count += 1
print(f"nimbus: verified {count} pinned offline registry packages")
