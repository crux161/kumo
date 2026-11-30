#!/usr/bin/env python3
#J968_r34_004
"""T9/N7: prove SDK drivers and CMake/Meson from a relocated copy, including QEMU output."""

import argparse
import os
from pathlib import Path
import shlex
import shutil
import struct
import subprocess
import tempfile


def elf_type(path):
    data = path.read_bytes()
    assert data[:6] == b"\x7fELF\x02\x01", f"not ELF64 LE: {path}"
    assert struct.unpack_from("<H", data, 18)[0] == 183, f"not AArch64: {path}"
    return struct.unpack_from("<H", data, 16)[0]


def stack_size(path):
    data = path.read_bytes()
    phoff, = struct.unpack_from("<Q", data, 32)
    size, count = struct.unpack_from("<HH", data, 54)
    stacks = [struct.unpack_from("<Q", data, phoff + i * size + 40)[0] for i in range(count)
              if struct.unpack_from("<I", data, phoff + i * size)[0] == 0x6474E551]
    assert len(stacks) == 1, f"expected one GNU_STACK: {path}"
    return stacks[0]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sdk", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True, help="persistent command logs")
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    # Keep the copy and products on failure too; print its path before any command.
    work = Path(tempfile.mkdtemp(prefix="nimbus-drivers-"))
    sdk = work / "sdk relocated"
    shutil.copytree(args.sdk.resolve(), sdk, symlinks=True)
    (out / "work.txt").write_text(str(work) + "\n")
    print(f"nimbus-sdk-drivers-check: {work}", flush=True)
    fixture = sdk / "examples/build-systems"
    direct = work / "direct build"
    direct.mkdir()
    env = os.environ.copy()
    # An unrelated host sysroot must not contaminate pkg-config's already-relative paths.
    env["PKG_CONFIG_SYSROOT_DIR"] = "/not-a-kumo-sysroot"
    env.pop("PKG_CONFIG_PATH", None)
    env.pop("KUMO_STACK_SIZE", None)

    def run(label, command, *, cwd=direct, fail=False):
        result = subprocess.run(list(map(str, command)), cwd=cwd, env=env,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        (out / (label + ".log")).write_text(shlex.join(list(map(str, command))) + "\n" + result.stdout)
        if fail:
            assert result.returncode != 0, f"{label}: expected failure"
        elif result.returncode:
            raise RuntimeError(f"{label}: exit {result.returncode}; see {out / (label + '.log')}")
        print(f"  OK {label}", flush=True)
        return result.stdout

    cc, cxx = sdk / "bin/nimbus-cc", sdk / "bin/nimbus-c++"
    for tool in ("cc", "c++", "ld", "ar", "ranlib", "nm", "strip", "pkg-config", "cargo", "run"):
        alias = sdk / "bin" / ("kumo-" + tool)
        assert alias.is_symlink() and os.readlink(alias) == "nimbus-" + tool, alias
    run("cc-version", [cc, "--version"])
    run("cxx-version", [cxx, "--version"])
    run("ld-version", [sdk / "bin/nimbus-ld", "--version"])
    run("bad-source", [cc, "-c", "missing.c"], fail=True)
    run("shared-refused", [cc, "-shared", fixture / "main.c"], fail=True)

    # Real compile/preprocess/assembly phases: no runtime link and no stack editor.
    sentinel = direct / "a.out"
    sentinel.write_text("leave compile-only outputs alone\n")
    common = ["-I", fixture / "include dir", "-DANSWER_BASE=40"]
    response = direct / "compile flags.rsp"
    response.write_text(shlex.join(list(map(str, [*common, "-MMD", "-MF", "answer deps.d",
                                                 "-c", fixture / "answer.c", "-o", "answer one.o"]))))
    run("response-compile", [cc, "@" + str(response)])
    assert elf_type(direct / "answer one.o") == 1
    assert "answer.h" in (direct / "answer deps.d").read_text()
    run("assemble-output", [cc, *common, "-S", fixture / "answer.c", "-o", "answer.s"])
    assert ".text" in (direct / "answer.s").read_text()
    preprocessed = run("preprocess", [cc, *common, "-E", fixture / "answer.c"])
    assert "return 40 + offset()" in preprocessed
    assert "answer.h" in run("dependencies-only", [cc, *common, "-M", fixture / "answer.c"])
    run("syntax-only", [cc, *common, "-fsyntax-only", fixture / "answer.c"])
    dry_run = run("dry-run", [cc, *common, "-###", fixture / "main.c"])
    assert "crt0.o" in dry_run and "libc.a" in dry_run and "lld@22" in dry_run
    run("linker-version-query", [cc, "-Wl,--version", fixture / "main.c", *common])
    assert sentinel.read_text() == "leave compile-only outputs alone\n"
    sentinel.unlink()

    run("offset-compile", [sdk / "bin/kumo-cc", *common, "-c", fixture / "offset.c", "-ooffset.o"])
    run("archive", [sdk / "bin/nimbus-ar", "rcs", "libanswer.a", "answer one.o", "offset.o"])
    run("ranlib", [sdk / "bin/nimbus-ranlib", "libanswer.a"])
    run("main-compile", [cc, *common, "-c", fixture / "main.c", "-o", "main.o"])
    run("separate-link", [cc, "main.o", "libanswer.a", "-o", "direct-c"])
    assert elf_type(direct / "direct-c") == 2
    assert stack_size(direct / "direct-c") == 1048576
    response.write_text(shlex.join(["main.o", "libanswer.a", "-o", "response linked",
                                   "-Xlinker", "-z", "-Xlinker", "stack-size=2097152"]))
    run("response-link", [cc, "@" + str(response)])
    assert stack_size(direct / "response linked") == 2097152
    run("default-output", [cc, "main.o", "libanswer.a"])
    assert elf_type(sentinel) == 2
    run("raw-ld", [sdk / "bin/nimbus-ld", sdk / "relibc/lib/crt0.o", "main.o", "libanswer.a",
                   "-o", "raw-c", "-z", "stack-size=2097152"])
    assert stack_size(direct / "raw-c") == 2097152
    link_map = run("raw-ld-map", [sdk / "bin/nimbus-ld", "-M", "-S", "-E",
                                  sdk / "relibc/lib/crt0.o", "main.o", "libanswer.a", "-o", "raw-map"])
    assert "__relibc_kumo_start" in link_map and elf_type(direct / "raw-map") == 2
    run("verbose-link", [cc, "main.o", "libanswer.a", "-Wl,-v", "-o", "verbose-c"])
    assert elf_type(direct / "verbose-c") == 2 and stack_size(direct / "verbose-c") == 1048576
    run("partial-link", [cc, "-r", "answer one.o", "offset.o", "-o", "combined.o"])
    assert elf_type(direct / "combined.o") == 1
    run("raw-partial-link", [sdk / "bin/kumo-ld", "-r", "main.o", "combined.o", "-o", "combined-main.o"])
    assert elf_type(direct / "combined-main.o") == 1
    run("cxx-compile", [cxx, *common, "-std=c++17", "-c", fixture / "main.cpp", "-o", "main-cxx.o"])
    run("cxx-link", [sdk / "bin/kumo-c++", "main-cxx.o", "libanswer.a", "-o", "direct-cxx",
                    "-Wl,-z,stack-size=2097152"])
    assert stack_size(direct / "direct-cxx") == 2097152

    pc = run("pkg-config", [sdk / "bin/nimbus-pkg-config", "--static", "--cflags", "--libs", "nimbus-libcxx"])
    assert "/not-a-kumo-sysroot" not in pc
    assert "sdk\\ relocated" in pc and "-lc++abi" in pc

    cmake = work / "cmake build"
    run("cmake-configure", ["cmake", "-S", fixture, "-B", cmake, "-G", "Ninja",
                            "-DCMAKE_TOOLCHAIN_FILE=" + str(sdk / "share/cmake/nimbus.toolchain.cmake")])
    run("cmake-build", ["cmake", "--build", cmake, "--verbose"])
    meson = work / "meson build"
    run("meson-configure", ["meson", "setup", meson, fixture,
                            "--cross-file", sdk / "share/meson/nimbus-aarch64.ini"])
    run("meson-build", ["meson", "compile", "-C", meson, "-v"])
    # Boot status alone cannot prove success (T10). Require the workloads' own markers.
    for label, directory, c_name, cxx_name in (("direct", direct, "direct-c", "direct-cxx"),
                                              ("cmake", cmake, "build-c", "build-cxx"),
                                              ("meson", meson, "build-c", "build-cxx")):
        for language, name in (("c", c_name), ("cxx", cxx_name)):
            executable = directory / name
            assert elf_type(executable) == 2
            transcript = run(label + "-" + language + "-qemu", [sdk / "bin/kumo-run", executable])
            marker = ("build-c: two-file library = 42 -> OK" if language == "c" else
                      "build-cxx: build-system exception; two-file library = 42 -> OK")
            assert marker in transcript and "TOWER" not in transcript, f"{label}/{language}: missing marker or fault"
    print("NIMBUS-SDK DRIVERS OK: phases, response files, aliases, stacks, pkg-config; "
          "CMake + Meson two-file libraries and C/C++ programs on QEMU", flush=True)


if __name__ == "__main__":
    main()
