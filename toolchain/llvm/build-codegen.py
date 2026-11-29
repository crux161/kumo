#!/usr/bin/env python3
#J964_r30_001
"""Build the native LLVM AArch64 code generator (SH9-d12), upstream llc/opt, and their proof."""
from pathlib import Path
import runpy

if __name__ == "__main__":
    runpy.run_path(str(Path(__file__).with_name("build-support.py")))["main"]("codegen")
