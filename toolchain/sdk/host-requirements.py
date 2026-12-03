#!/usr/bin/env python3
#J968_r34_007
#J973_r40_001
"""Record the actual pinned tools' Mach-O deployment floors; never guess a minimum OS."""
import json
from pathlib import Path
import re
import subprocess
import sys

tools = {name: Path("/opt/homebrew/opt") / formula / "bin" / name for formula, names in
         [("llvm@22", ["clang", "llvm-ar", "llvm-nm", "llvm-strip"]), ("lld@22", ["ld.lld"])] for name in names}
rust = Path(subprocess.check_output(["rustc", "+nightly-2026-06-22", "--print", "sysroot"], text=True).strip())
tools["rustc"] = rust / "bin/rustc"
floors = {}
for name, path in tools.items():
    text = subprocess.check_output(["/usr/bin/otool", "-l", str(path)], text=True)
    versions = re.findall(r"\bminos\s+(\d+(?:\.\d+)+)", text)
    versions += re.findall(r"cmd LC_VERSION_MIN_MACOSX\s+cmdsize \d+\s+version (\d+(?:\.\d+)+)", text)
    if not versions:
        sys.exit(f"nimbus: no macOS deployment floor in {name}")
    floors[name] = max(versions, key=lambda v: tuple(map(int, v.split('.'))))
minimum = max(floors.values(), key=lambda v: tuple(map(int, v.split('.'))))
result = {"architecture": "arm64", "os": "macOS", "minimum_macos": minimum,
          "minimum_method": "maximum LC_BUILD_VERSION/LC_VERSION_MIN_MACOSX of the installed pinned executables",
          "pinned_tool_deployment_floors": floors,
          "tested_macos": subprocess.check_output(["/usr/bin/sw_vers", "-productVersion"], text=True).strip(),
          "llvm": "Homebrew llvm@22 and lld@22 (major 22, versioned keg paths)",
          "rust": "rustup nightly-2026-06-22", "python": ">=3.11 for assembly; >=3.9 for consuming",
          "runner": "QEMU >=11 with EDK2 AArch64 firmware"}
Path(sys.argv[1]).write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
print(f"nimbus: declared macOS minimum {minimum}, measured from pinned tool executables")
