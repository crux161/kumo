#!/usr/bin/env python3
#J968_r34_006
"""Reject the measured second allocator in an SDK std ELF, before stripping it."""
from pathlib import Path
import subprocess
import sys

elf = Path(sys.argv[1])
nm = "/opt/homebrew/opt/llvm@22/bin/llvm-nm"
result = subprocess.run([nm, "--defined-only", "--demangle", str(elf)],
                        capture_output=True, text=True)
if result.returncode or not result.stdout.strip():
    elf.unlink(missing_ok=True)
    sys.exit(f"nimbus: cannot verify std allocator symbols in {elf}: {result.stderr.strip()}")
# Measured on the deliberate bad link, not inferred from __rust_alloc (every std
# program has that shim): _RNvCskSM6zEKKwLE_7kumo_rt5ALLOC -> kumo_rt::ALLOC.
names = [line.split(maxsplit=2)[-1] for line in result.stdout.splitlines() if line.strip()]
if "kumo_rt::ALLOC" in names:
    elf.unlink()
    sys.exit("nimbus: refusing std ELF carrying kumo_rt::ALLOC (KumoHeap): "
             "disable kumo-rt's global-allocator feature; std must use System/relibc malloc")
