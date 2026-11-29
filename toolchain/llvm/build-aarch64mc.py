#!/usr/bin/env python3
#J963_r29_001
"""Build the native LLVM AArch64 MC target (SH9-d11), upstream llvm-mc, and their proof."""
from pathlib import Path
import runpy

if __name__ == "__main__":
    runpy.run_path(str(Path(__file__).with_name("build-support.py")))["main"]("aarch64mc")
