#!/usr/bin/env python3
#J968_r34_005
#J968_r34_006
"""The Rust std link contract, independent of the consumer's RUSTFLAGS."""
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys

sdk = Path(__file__).resolve().parent.parent
share = sdk / "sysroot/share/kumo"
# N2: use the checked versioned keg. The nightly's rust-lld also needs a dylib search
# environment that macOS removes when starting this script through /usr/bin/env.
linker = "/opt/homebrew/opt/lld@22/bin/ld.lld"
clean_env = os.environ.copy()
clean_env.pop("CARGO_MAKEFLAGS", None)
try:
    version = subprocess.check_output([linker, "--version"], env=clean_env, text=True)
except (OSError, subprocess.CalledProcessError):
    sys.exit("nimbus-rust-link: lld@22 is required; brew install lld@22")
if "LLD 22." not in version:
    sys.exit("nimbus-rust-link: refusing linker: LLD 22 is required")
contract = ["-T", str(share / "link.ld"), str(share / "start.o"),
            str(share / "libkumo_std_rt.a"), str(share / "libkumo_shim.a"),
            str(share / "libc.a"), "-L", str(share), "-z", "muldefs"]
def expand(args, depth=0):
    if depth > 20:
        sys.exit("nimbus-rust-link: response files nested too deeply")
    result = []
    for arg in args:
        if arg.startswith("@"):
            result.extend(expand(shlex.split(Path(arg[1:]).read_text()), depth + 1))
        else:
            result.append(arg)
    return result


args = expand(sys.argv[1:])
if args[:2] == ["-flavor", "gnu"]:
    args = args[2:]  # ld.lld already selects ELF; this option is for multicall rust-lld
# The guard must see symbols even when cargo/rustflags request a stripped executable.
strip_all = any(a in ("-s", "--strip-all") for a in args)
strip_debug = any(a in ("-S", "--strip-debug") for a in args)
args = [a for a in args if a not in ("-s", "--strip-all", "-S", "--strip-debug")]
match = re.search(r"--jobserver-(?:fds|auth)=(\d+),(\d+)", os.environ.get("CARGO_MAKEFLAGS", ""))
fds = tuple(map(int, match.groups())) if match else ()
try:
    for fd in fds:
        os.fstat(fd)
except OSError:
    fds = ()
result = subprocess.run([linker, *args, *contract], pass_fds=fds,
                        env=os.environ if fds else clean_env)
if result.returncode:
    sys.exit(result.returncode)
output = None
for index, arg in enumerate(args):
    if arg == "-o" and index + 1 < len(args):
        output = args[index + 1]
if output:
    checked = subprocess.call([sys.executable, str(sdk / "libexec/nimbus-check-heap"), output])
    if checked:
        sys.exit(checked)
    if strip_all or strip_debug:
        subprocess.run(["/opt/homebrew/opt/llvm@22/bin/llvm-strip",
                        "--strip-all" if strip_all else "--strip-debug", output], check=True)
    sys.exit(subprocess.call([str(sdk / "libexec/kumo-set-stack"), output]))
