#!/usr/bin/env python3
#J968_r34_005
#J971_r37_009
"""Cargo rustc wrapper: the target sysroot never reaches host/proc-macro compilations."""
import os
from pathlib import Path
import sys

sdk = Path(__file__).resolve().parent.parent
compiler, *args = sys.argv[1:]
target = None
for index, arg in enumerate(args):
    if arg == "--target" and index + 1 < len(args):
        target = args[index + 1]
        if target == "aarch64-unknown-kumo":
            args[index + 1] = str(sdk / "targets/aarch64-unknown-kumo.json")
    elif arg.startswith("--target="):
        target = arg.split("=", 1)[1]
        if target == "aarch64-unknown-kumo":
            args[index] = "--target=" + str(sdk / "targets/aarch64-unknown-kumo.json")
if target and (target == "aarch64-unknown-kumo" or Path(target).name == "aarch64-unknown-kumo.json"):
    # Unlike target.rustflags, this survives a user's RUSTFLAGS. Cargo has already
    # separated the host build-script/proc-macro graph by passing an explicit --target.
    # This nightly records different target identities for a lookup name and JSON path.
    # Normalize to the path used to build std while keeping Cargo's public named target.
    # Cargo's target-information probes also need rustc's unstable-options gate.
    # Last compiler options enforce D7b for every KUMO profile without changing
    # host build-script/proc-macro or host-only Cargo profile settings. — KESTREL
    args += ["-Zunstable-options", "--sysroot", str(sdk / "sysroot"),
             "--cfg", "rustix_use_libc", "--cfg", "mio_unsupported_force_waker_pipe",
             "--cfg", 'getrandom_backend="linux_getrandom"',
             "-Clto=off", "-Clinker-plugin-lto=no"]
os.execvp(compiler, [compiler, *args])
