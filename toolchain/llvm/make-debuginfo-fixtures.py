#!/usr/bin/env python3
#J961_r27_001
"""Generate SH9-d9's host-built debug-info inputs: an AArch64 ELF with DWARF 5 and a BPF object with
BTF. Both compile from this directory by file name under a fixed compilation directory (/kumo), so the
bytes depend on neither the checkout nor the caller's working directory. — TEAL
"""
import hashlib
import json
from pathlib import Path
import subprocess

HERE = Path(__file__).resolve().parent


def emit(name, data):
    text = f"alignas(8) inline constexpr unsigned char {name}[] = {{\n"
    text += "\n".join("    " + ", ".join(f"0x{byte:02x}" for byte in data[i:i + 16]) + "," for i in range(0, len(data), 16))
    return text + "\n};\n"


def generate(out, generated):
    out.mkdir(parents=True, exist_ok=True)
    generated.mkdir(parents=True, exist_ok=True)
    elf_source, bpf_source = HERE / "debuginfo-fixture.c", HERE / "debuginfo-bpf-fixture.c"
    stable = ["-fdebug-compilation-dir=/kumo", "-fno-ident"]
    elf = out / "debuginfo-fixture.elf"
    subprocess.run(["clang", "--target=aarch64-unknown-linux-gnu", "-g", "-gdwarf-5", "-O0", "-ffreestanding",
                    "-fno-stack-protector", "-fno-unwind-tables", "-fno-asynchronous-unwind-tables", *stable,
                    "-nostdlib", "-static", "-fuse-ld=lld", "-Wl,-e,kumo_entry", "-Wl,--build-id=none",
                    "-Wl,-z,norelro", elf_source.name, "-o", str(elf.resolve())], check=True, cwd=HERE)
    bpf = out / "debuginfo-fixture.bpf.o"
    subprocess.run(["clang", "--target=bpfel", "-g", "-O2", *stable, "-c", bpf_source.name, "-o", str(bpf.resolve())],
                   check=True, cwd=HERE)
    header = "// Generated SH9-d9 host inputs (toolchain/llvm/make-debuginfo-fixtures.py).\n#pragma once\n"
    header += emit("FixtureDwarfElf", elf.read_bytes()) + emit("FixtureBpfObject", bpf.read_bytes())
    (generated / "debuginfo-fixtures.h").write_text(header)
    result = {"scope": "host compiles and links the inputs; native APIs read their debug information",
              "clang": subprocess.check_output(["clang", "--version"], text=True).strip(),
              "sources_sha256": {path.name: hashlib.sha256(path.read_bytes()).hexdigest() for path in (elf_source, bpf_source)},
              "files_sha256": {path.name: hashlib.sha256(path.read_bytes()).hexdigest() for path in (elf, bpf)},
              "header_sha256": hashlib.sha256(header.encode()).hexdigest()}
    (out / "manifest.json").write_text(json.dumps(result, indent=2) + "\n")
    return result
