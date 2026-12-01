#!/usr/bin/env python3
#J968_r34_005
"""Apply std's mechanical Linux/KUMO admission to the pinned libc 0.2.185 crate."""
import hashlib
import json
from pathlib import Path
import sys
import tomllib

root = Path(sys.argv[1])
assert tomllib.loads((root / "Cargo.toml").read_text())["package"]["version"] == "0.2.185"
count = 0
for path in (root / "src").rglob("*.rs"):
    text = path.read_text()
    updated = text.replace('target_os = "linux"', 'any(target_os = "linux", target_os = "kumo")')
    if updated != text:
        path.write_text(updated)
        count += 1
checksum = root / ".cargo-checksum.json"
if checksum.exists():
    data = json.loads(checksum.read_text())
    data["files"] = {name: hashlib.sha256((root / name).read_bytes()).hexdigest()
                     for name in data["files"]}
    checksum.write_text(json.dumps(data, sort_keys=True) + "\n")
print(f"libc: aliased kumo->linux in {count} files")
