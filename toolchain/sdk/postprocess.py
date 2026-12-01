#!/usr/bin/env python3
#J968_r34_007
"""Strip debug sections only, preserving Rust metadata, link symbols and unwind tables."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys

sdk = Path(sys.argv[1])
records = {}
for path in sorted(sdk.rglob("*")):
    if not path.is_file() or path.is_symlink():
        continue
    data = path.read_bytes()
    if not (data.startswith(b"\x7fELF") or data.startswith(b"!<arch>\n")):
        continue
    before = len(data)
    subprocess.run(["/opt/homebrew/opt/llvm@22/bin/llvm-strip", "--strip-debug", "-D", str(path)], check=True)
    records[path.relative_to(sdk).as_posix()] = {"before": before, "after": path.stat().st_size}
report = sdk / "share/doc/nimbus-sdk/STRIP.json"
report.parent.mkdir(parents=True, exist_ok=True)
report.write_text(json.dumps({"policy": "debug sections only; preserve symbols, Rust metadata and unwind/load sections",
    "saved_bytes": sum(r["before"] - r["after"] for r in records.values()), "files": records}, indent=2, sort_keys=True) + "\n")
def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()
# The inner SH0 and legacy SH1 manifests describe the shipped bytes, not pre-strip inputs.
manifest = sdk / "sysroot/manifest.json"
m = json.loads(manifest.read_text())
m["artifacts"] = {p: sha(sdk / "sysroot" / p) for p in m["artifacts"]}
m["packaging"] = "debug-only strip; SDK stack contract"
manifest.write_text(json.dumps(m, indent=2, sort_keys=True) + "\n")
manifest = sdk / "versions.json"
m = json.loads(manifest.read_text())
m["artifacts"] = {p: sha(sdk / p) for p in m["artifacts"]}
manifest.write_text(json.dumps(m, indent=2, sort_keys=True) + "\n")
print(f"nimbus: stripped debug sections from {len(records)} files; saved {json.loads(report.read_text())['saved_bytes']} bytes")
