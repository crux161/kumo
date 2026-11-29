#!/usr/bin/env python3
#J965_r31_001
"""Build the native LLVM AArch64 ELF linker (SH9-d13), ELF-only ld.lld, and their proof."""
from pathlib import Path
import runpy

if __name__ == "__main__":
    runpy.run_path(str(Path(__file__).with_name("build-support.py")))["main"]("lld")
