#!/usr/bin/env python3
#J948_r14_001
#J953_r19_001
#J963_r29_001
#J964_r30_001
"""Render LLVM's CMake config templates for native KUMO (aarch64-unknown-kumo).

LLVM's CMake probes the host and writes llvm/Config/*.h; KUMO has no native CMake run yet, so
this renders the pinned templates with the answers that run would give on relibc. Every value
here is a fact about relibc or a deliberate "off" for this first slice: no dlopen, no crash
backtraces, no zlib/zstd/ICU/iconv. posix_spawn is on (SH9-p1): relibc's KUMO spawn loads the
ELF through the parent's filesystem, and fork/exec does not exist. — TEAL
"""
import argparse
from pathlib import Path
import re

VALUES = {
    # abi-breaking.h
    "LLVM_ENABLE_ABI_BREAKING_CHECKS": "0",
    "LLVM_ENABLE_REVERSE_ITERATION": "0",
    # llvm-config.h
    "LLVM_DEFAULT_TARGET_TRIPLE": "aarch64-unknown-kumo",
    "LLVM_HOST_TRIPLE": "aarch64-unknown-kumo",
    "LLVM_ENABLE_THREADS": "1",
    "LLVM_HAS_ATOMICS": "1",
    "LLVM_ON_UNIX": "1",
    "LLVM_VERSION_MAJOR": "22",
    "LLVM_VERSION_MINOR": "1",
    "LLVM_VERSION_PATCH": "8",
    "PACKAGE_VERSION": "22.1.8",
    "LLVM_UNREACHABLE_OPTIMIZE": "1",
    "HAVE_SYSEXITS_H": "1",
    # config.h: what relibc's headers and libc.a provide
    "BUG_REPORT_URL": "https://github.com/llvm/llvm-project/issues/",
    "BACKTRACE_HEADER": "execinfo.h",
    "HAVE_DECL_FE_ALL_EXCEPT": "1",
    "HAVE_DECL_FE_INEXACT": "1",
    "HAVE_FUTIMENS": "1",
    "HAVE_GETPAGESIZE": "1",
    "HAVE_GETRUSAGE": "1",
    "HAVE_LIBPTHREAD": "1",
    "HAVE_PREAD": "1",
    "HAVE_POSIX_SPAWN": "1",
    "HAVE_PTHREAD_H": "1",
    "HAVE_PTHREAD_MUTEX_LOCK": "1",
    "HAVE_PTHREAD_RWLOCK_INIT": "1",
    "HAVE_SETENV": "1",
    "HAVE_SIGALTSTACK": "1",
    "HAVE_STRERROR_R": "1",
    "HAVE_SYSCONF": "1",
    "HAVE_SYS_MMAN_H": "1",
    "HAVE_SYS_IOCTL_H": "1",
    "HAVE_STRUCT_STAT_ST_MTIM_TV_NSEC": "1",
    "HAVE_UNISTD_H": "1",
    "LTDL_SHLIB_EXT": ".so",
    "LLVM_PLUGIN_EXT": ".so",
    "PACKAGE_BUGREPORT": "https://github.com/llvm/llvm-project/issues/",
    "PACKAGE_NAME": "LLVM",
    "PACKAGE_STRING": "LLVM 22.1.8",
    "PACKAGE_VENDOR": "KUMO",
}
TEMPLATES = {
    "abi-breaking.h.cmake": "abi-breaking.h",
    "llvm-config.h.cmake": "llvm-config.h",
    "config.h.cmake": "config.h",
    "Targets.def.in": "Targets.def",
    "AsmParsers.def.in": "AsmParsers.def",
    "AsmPrinters.def.in": "AsmPrinters.def",
    "Disassemblers.def.in": "Disassemblers.def",
    "TargetExegesis.def.in": "TargetExegesis.def",
    "TargetMCAs.def.in": "TargetMCAs.def",
}


def render(text, values=VALUES):
    """CMake's configure_file: #cmakedefine01, #cmakedefine and ${VAR}/@VAR@ substitution.
    An unset variable is 0 for #cmakedefine01, #undef for #cmakedefine, and empty elsewhere."""
    VALUES = values
    substitute = lambda line: re.sub(r"\$\{(\w+)\}|@(\w+)@", lambda m: VALUES.get(m.group(1) or m.group(2), ""), line)
    out = []
    for line in text.splitlines():
        match = re.match(r"#cmakedefine01 (\w+)", line)
        if match:
            out.append(f"#define {match.group(1)} {VALUES.get(match.group(1), '0')}")
            continue
        match = re.match(r"#cmakedefine (\w+)(.*)", line)
        if match:
            name = match.group(1)
            out.append(f"#define {name}{substitute(match.group(2))}" if name in VALUES else f"/* #undef {name} */")
            continue
        out.append(substitute(line))
    return "\n".join(out) + "\n"


def generate(templates_dir, out, mc_targets=(), codegen_targets=()):
    """`mc_targets` (SH9-d11) enables targets whose MC layer is built: they appear in Targets.def,
    AsmParsers.def and Disassemblers.def, as LLVM_TARGETS_TO_BUILD would list them.
    `codegen_targets` also enables the built asm printers. TargetMCAs, exegesis and native-target
    defines stay empty."""
    values = dict(VALUES)
    values["LLVM_ENUM_TARGETS"] = "".join(f"LLVM_TARGET({target})\n" for target in mc_targets)
    values["LLVM_ENUM_ASM_PARSERS"] = "".join(f"LLVM_ASM_PARSER({target})\n" for target in mc_targets)
    values["LLVM_ENUM_DISASSEMBLERS"] = "".join(f"LLVM_DISASSEMBLER({target})\n" for target in mc_targets)
    values["LLVM_ENUM_ASM_PRINTERS"] = "".join(f"LLVM_ASM_PRINTER({target})\n" for target in codegen_targets)
    config = out / "llvm/Config"
    config.mkdir(parents=True, exist_ok=True)
    for template, name in TEMPLATES.items():
        (config / name).write_text(render((templates_dir / template).read_text(), values))
    support = out / "llvm/Support"
    support.mkdir(parents=True, exist_ok=True)
    # VCSRevision.h names no revision: the source pins live in SOURCE.lock.
    (support / "VCSRevision.h").write_text("#undef LLVM_REVISION\n#undef LLVM_REPOSITORY\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("templates", type=Path, help="llvm/include/llvm/Config with the .cmake/.in templates")
    parser.add_argument("out", type=Path, help="include directory to write llvm/Config/*.h into")
    args = parser.parse_args()
    generate(args.templates, args.out)


if __name__ == "__main__":
    main()
