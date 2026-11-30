#!/usr/bin/env python3
#J968_r34_004
"""The SDK's cc/c++/ld driver. All user arguments retain their order and boundaries."""

import os
from pathlib import Path
import re
import shlex
import subprocess
import sys

SDK = Path(__file__).resolve().parent.parent
LLVM = Path("/opt/homebrew/opt/llvm@22/bin")
LLD = Path("/opt/homebrew/opt/lld@22/bin/ld.lld")


def checked_tool(path, version_pattern):
    try:
        version = subprocess.check_output([str(path), "--version"], text=True)
    except (OSError, subprocess.CalledProcessError):
        sys.exit(f"nimbus: {path} is required; brew install llvm@22 lld@22")
    if not re.search(version_pattern, version):
        sys.exit(f"nimbus: refusing {path}: LLVM 22 is required")
    return str(path)


def expand_response_files(args, depth=0):
    # Clang on this macOS host uses GNU/POSIX response-file quoting. Expand before deciding
    # the phase/output, including when CMake puts -c or -o inside a response file.
    if depth > 20:
        sys.exit("nimbus: response files nested too deeply")
    expanded = []
    for arg in args:
        if arg.startswith("@"):
            expanded.extend(expand_response_files(shlex.split(Path(arg[1:]).read_text()), depth + 1))
        else:
            expanded.append(arg)
    return expanded


def link_options(args, raw_ld=False):
    if raw_ld:
        return args
    result = []
    for index, arg in enumerate(args):
        if arg.startswith("-Wl,"):
            result.extend(arg[4:].split(","))
        elif arg == "-Xlinker" and index + 1 < len(args):
            result.append(args[index + 1])
    return result


def output_path(args):
    out = "a.out"
    for index, arg in enumerate(args):
        if arg in ("-o", "--output") and index + 1 < len(args):
            out = args[index + 1]
        elif arg.startswith("-o") and len(arg) > 2:
            out = arg[2:]
        elif arg.startswith("--output="):
            out = arg.split("=", 1)[1]
    return out


def main():
    mode = sys.argv[1]
    args = expand_response_files(sys.argv[2:])
    if mode in ("ar", "ranlib", "nm", "strip"):
        tool = checked_tool(LLVM / ("llvm-" + mode), r"LLVM version 22\.")
        os.execv(tool, [tool, *args])
    if mode == "pkg-config":
        env = os.environ.copy()
        # pkg-config's built-in host search directories must never supply target packages.
        env["PKG_CONFIG_LIBDIR"] = str(SDK / "lib/pkgconfig")
        env.pop("PKG_CONFIG_SYSROOT_DIR", None)  # .pc files already carry self-relative paths
        os.execvpe("pkg-config", ["pkg-config", *args], env)

    raw_ld = mode == "ld"
    cxx = mode == "c++"
    linker_args = link_options(args, raw_ld)
    partial = "-r" in args or "-r" in linker_args or "--relocatable" in linker_args
    query = (not args or args == ["-v"] or any(
        a in ("--version", "-dumpversion", "-dumpmachine", "--help", "-help")
        or a.startswith(("-print-", "--print-")) for a in args)
        or any(a in ("--version", "--help") for a in linker_args))
    # -M/-S/-E have linker meanings too (map, strip debug, export dynamic). Only the
    # compiler treats them as phases. Likewise lld -v with inputs still performs a link.
    compile_only = not raw_ld and any(
        a in ("-c", "-S", "-E", "-M", "-MM", "-fsyntax-only", "--analyze") for a in args)
    link = not (query or compile_only or partial)
    if "-shared" in args or "--shared" in args or "-shared" in linker_args or "--shared" in linker_args:
        sys.exit("nimbus: shared libraries are unsupported; build a static library")

    sysroot = SDK / "relibc"
    ld = checked_tool(LLD, r"LLD 22\.") if raw_ld or not compile_only else None
    if raw_ld:
        command = [ld]
        if link:
            command += ["-static", "--gc-sections", "-z", "noexecstack", "-T", str(sysroot / "link.ld"),
                        "-L", str(sysroot / "lib")]
        command += args
        if link:
            command += [str(sysroot / "lib/libc.a")]
    else:
        cc = checked_tool(LLVM / ("clang++" if cxx else "clang"), r"clang version 22\.")
        # The explicit ELF environment selects clang's BareMetal linker driver. Without
        # it, clang delegates aarch64-unknown-none links to macOS's /usr/bin/gcc.
        command = [cc, "--target=aarch64-unknown-none-elf", "-D__kumo__", "-O2",
                   "-fno-pic", "-fno-pie", "-fno-stack-protector", "-ffunction-sections",
                   "-fdata-sections", f"--sysroot={sysroot}"]
        if cxx:
            # Hosted C++ is essential: -ffreestanding makes clang mangle main.
            command += ["-std=c++23", "-fexceptions", "-frtti", "-funwind-tables",
                        "-nostdinc++", "-isystem", str(sysroot / "include/c++/v1")]
        else:
            command += ["-ffreestanding"]
        command += ["-isystem", str(sysroot / "include")]
        if not compile_only:
            command += [f"-fuse-ld={ld}", "-nostdlib"]
        if link:
            def to_ld(*options):
                return [word for option in options for word in ("-Xlinker", str(option))]
            command += to_ld("-static", "--gc-sections", "-z", "noexecstack", "-L", sysroot / "lib")
            if cxx:
                command += to_ld("--eh-frame-hdr", "-T", sysroot / "eh-sections.ld")
            command += to_ld("-T", sysroot / "link.ld")
            if "-nostdlib" not in args and "-nostartfiles" not in args:
                command += to_ld(sysroot / "lib/crt0.o")
        command += args
        if link and "-nostdlib" not in args and "-nodefaultlibs" not in args:
            libraries = ["libc++.a", "libc++abi.a", "libunwind.a", "libc.a"] if cxx else ["libc.a"]
            command += to_ld("--start-group", *(sysroot / "lib" / lib for lib in libraries), "--end-group")

    result = subprocess.run(command)
    if result.returncode:
        return result.returncode
    if link and "-###" not in args:
        # lld leaves explicit PT_GNU_STACK's size at zero, even with -z stack-size.
        # Preserve a requested linker stack size; otherwise keep the SDK's 1 MiB default.
        size = None
        for option in linker_args:
            if option.startswith("stack-size="):
                size = str(int(option.split("=", 1)[1], 0))
        command = [str(SDK / "libexec/kumo-set-stack"), output_path(args)]
        if size is not None:
            command.append(size)
        return subprocess.call(command)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError) as error:
        sys.exit(f"nimbus: {error}")
