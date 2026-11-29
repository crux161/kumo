#!/usr/bin/env python3
#J962_r28_001
"""Build native LLVM ProfileData, FrontendHLSL, Analysis and BitWriter (SH9-d10), upstream llvm-as and
llvm-dis, and their proof."""
from pathlib import Path
import runpy

if __name__ == "__main__":
    runpy.run_path(str(Path(__file__).with_name("build-support.py")))["main"]("bitwriter")
