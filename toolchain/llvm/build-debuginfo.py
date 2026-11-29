#!/usr/bin/env python3
#J961_r27_001
"""Build the native LLVM debug-info libraries (SH9-d9) over Object's complete closure, and their proof."""
from pathlib import Path
import runpy

if __name__ == "__main__":
    runpy.run_path(str(Path(__file__).with_name("build-support.py")))["main"]("debuginfo")
