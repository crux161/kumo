#!/usr/bin/env python3
#J961_r27_001
#J962_r28_001
#J963_r29_001
#J964_r30_001
#J965_r31_001
"""Build LLVM's bootstrap libraries (llvmorg-22.1.8) for native KUMO.

The sources are the measured closure pinned in toolchain/llvm/SOURCE.lock; toolchain/llvm/kumo.patch
ports LLVM's Unix layer and KUMO triple on a staged copy; gen-config.py renders the CMake config headers.
Everything compiles against the installed libc++ layer (toolchain/cxx/build-libcxx.py) and relibc,
and the proof links against the resulting archives alone. — TEAL
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
TOOL = ROOT / "toolchain/llvm"
CXX = ROOT / "toolchain/cxx"
# LLVM's own tools run deep (parsers, the demangler, CommandLine): give thread zero a real stack.
MAIN_STACK = 4 * 1024 * 1024

CODEGEN_COMPONENTS = {'CodeGen': 'CodeGen',
 'TransformUtils': 'Transforms/Utils',
 'ScalarOpts': 'Transforms/Scalar',
 'AArch64CodeGen': 'Target/AArch64',
 'ipo': 'Transforms/IPO',
 'Vectorize': 'Transforms/Vectorize',
 'GlobalISel': 'CodeGen/GlobalISel',
 'ObjectYAML': 'ObjectYAML',
 'Instrumentation': 'Transforms/Instrumentation',
 'AsmPrinter': 'CodeGen/AsmPrinter',
 'SelectionDAG': 'CodeGen/SelectionDAG',
 'InstCombine': 'Transforms/InstCombine',
 'SandboxIR': 'SandboxIR',
 'Coroutines': 'Transforms/Coroutines',
 'ObjCARCOpts': 'Transforms/ObjCARC',
 'CGData': 'CGData',
 'Passes': 'Passes',
 'Target': 'Target',
 'FrontendOpenMP': 'Frontend/OpenMP',
 'MIRParser': 'CodeGen/MIRParser',
 'FrontendOffloading': 'Frontend/Offloading',
 'AggressiveInstCombine': 'Transforms/AggressiveInstCombine',
 'Linker': 'Linker',
 'IRPrinter': 'IRPrinter',
 'Plugins': 'Plugins',
 'CFGuard': 'Transforms/CFGuard',
 'FrontendAtomic': 'Frontend/Atomic',
 'FrontendDirective': 'Frontend/Directive',
 'HipStdPar': 'Transforms/HipStdPar',
 'Extensions': 'Extensions'}
ALIASES = {"IPO": "ipo", "ObjCARC": "ObjCARCOpts", "Scalar": "ScalarOpts", "Codegen": "CodeGen"}


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def run(command, *, capture=False, cwd=None):
    command = list(map(str, command))
    if capture:
        return subprocess.check_output(command, text=True, cwd=cwd)
    subprocess.run(command, check=True, cwd=cwd)
    return ""


def units(source):
    """Support's portable sources plus BLAKE3's portable and NEON paths (no x86 SIMD), and Demangle."""
    support = source / "llvm/lib/Support"
    found = sorted(support.glob("*.cpp")) + sorted(support.glob("*.c"))
    found += [support / "BLAKE3" / name for name in ("blake3.c", "blake3_dispatch.c", "blake3_portable.c", "blake3_neon.c")]
    demangle = sorted((source / "llvm/lib/Demangle").glob("*.cpp"))
    return found, demangle


def main(component="support"):
    if component not in ("support", "binaryformat", "targetparser", "object", "mc", "process", "redirect", "core", "irreader", "objectfull", "debuginfo", "bitwriter", "aarch64mc", "codegen", "lld"):
        raise ValueError(f"unknown LLVM bootstrap component: {component}")
    lld_build = component == "lld"
    codegen = component in ("codegen", "lld")
    full_object = component == "objectfull"
    # SH9-d9: the debug-info libraries link against Object's complete closure (SH9-d8). — TEAL
    debuginfo_library = component == "debuginfo"
    # SH9-d10: BitWriter's closure (Analysis, ProfileData, FrontendHLSL) over SH9-d9's. — TEAL
    bitwriter_library = component in ("bitwriter", "codegen", "lld")
    debuginfo_closure = component in ("debuginfo", "bitwriter", "codegen", "lld")
    # SH9-d11: the AArch64 MC target and llvm-mc's own closure (MC, MCParser, MCDisassembler,
    # CodeGenTypes, DWARFCFIChecker); llvm-mc needs neither Object nor Core. — TEAL
    aarch64_mc = component in ("aarch64mc", "codegen", "lld")
    object_closure = component in ("objectfull", "debuginfo", "bitwriter", "codegen", "lld")
    irreader_library = component in ("irreader", "objectfull", "debuginfo", "bitwriter", "codegen", "lld")
    core_library = component in ("core", "irreader", "objectfull", "debuginfo", "bitwriter", "codegen", "lld")
    object_library = component in ("object", "objectfull", "debuginfo", "bitwriter", "codegen", "lld")
    mc_library = component in ("mc", "objectfull", "debuginfo", "bitwriter", "aarch64mc", "codegen", "lld")
    targetparser = component in ("targetparser", "object", "mc", "core", "irreader", "objectfull", "debuginfo", "bitwriter",
                                 "aarch64mc", "codegen", "lld")
    binaryformat = component in ("binaryformat", "targetparser", "object", "mc", "core", "irreader", "objectfull", "debuginfo",
                                 "bitwriter", "aarch64mc", "codegen", "lld")
    whole_closure = component in ("targetparser", "mc", "core", "irreader", "objectfull", "debuginfo", "bitwriter", "aarch64mc", "codegen", "lld")
    tag, label = {"lld": ("SH9-d13", "LLVM ELF linker"), "codegen": ("SH9-d12", "LLVM CodeGen"), "support": ("SH9-d1", "LLVM Support"), "binaryformat": ("SH9-d2", "LLVM BinaryFormat"),
                  "targetparser": ("SH9-d3", "LLVM TargetParser"), "object": ("SH9-d4", "LLVM Object"),
                  "mc": ("SH9-d5", "LLVM MC"),
                  "core": ("SH9-d6", "LLVM Core"),
                  "irreader": ("SH9-d7", "LLVM IR readers"),
                  "objectfull": ("SH9-d8", "LLVM Object closure"),
                  "debuginfo": ("SH9-d9", "LLVM debug info"),
                  "bitwriter": ("SH9-d10", "LLVM BitWriter"),
                  "aarch64mc": ("SH9-d11", "LLVM AArch64 MC"),
                  "process": ("SH9-p1", "LLVM process launch"),
                  "redirect": ("P2c", "LLVM spawn redirects")}[component]
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sysroot", type=Path, default=ROOT / "target/kumo-sysroot")
    parser.add_argument("--out", type=Path, default=ROOT / f"target/llvm-{component}")
    parser.add_argument("--libcxx-out", type=Path, default=ROOT / "target/cxx-libcxx")
    parser.add_argument("--eh-out", type=Path, default=ROOT / "target/cxx-eh")
    parser.add_argument("--jobs", type=int, default=os.cpu_count() or 4)
    parser.add_argument("--tblgen", type=Path, help="LLVM 22.1.8 llvm-tblgen (TargetParser/Object/MC/Core/IRReader)")
    args = parser.parse_args()
    sysroot, out = args.sysroot.resolve(), args.out.resolve()
    libcxx_out, eh_out = args.libcxx_out.resolve(), args.eh_out.resolve()
    libc = sysroot / "lib/libc.a"
    run([sys.executable, CXX / "build-libcxx.py", "--sysroot", sysroot, "--out", libcxx_out, "--eh-out", eh_out])
    layer = libcxx_out / "install"
    for needed in ("include/c++/v1/__config_site", "lib/libc++.a", "lib/libc++abi.a", "lib/libunwind.a"):
        if not (layer / needed).is_file():
            raise RuntimeError(f"installed libc++ layer lacks {needed}")

    lock_path = TOOL / "SOURCE.lock"
    lock = json.loads(lock_path.read_text())
    vendor = TOOL / "vendor"
    for name, pin in lock["files"].items():
        data = (vendor / name).read_bytes()
        blob = hashlib.sha1(b"blob " + str(len(data)).encode() + b"\0" + data).hexdigest()
        if hashlib.sha256(data).hexdigest() != pin["sha256"] or blob != pin["git_blob"]:
            raise RuntimeError(f"source pin mismatch: {name}")
    source = out / "source"
    if source.exists():
        shutil.rmtree(source)
    for name in lock["files"]:
        destination = source / name
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(vendor / name, destination)
    # Inside this repository `git apply` resolves paths from the repository root, not the cwd,
    # and would skip a staged tree silently; name the stage as the patch directory then, as
    # scripts/relibc-check.sh does. Outside it, plain `git apply` from the stage works. — TEAL
    if source.is_relative_to(ROOT):
        run(["git", "-C", ROOT, "apply", f"--directory={source.relative_to(ROOT)}", TOOL / "kumo.patch"])
    else:
        run(["git", "apply", TOOL / "kumo.patch"], cwd=source)
    if "__kumo__" not in (source / "llvm/lib/Support/Unix/Path.inc").read_text():
        raise RuntimeError("kumo.patch did not apply to the staged LLVM sources")
    generated = out / "generated"
    if generated.exists():
        shutil.rmtree(generated)
    runpy.run_path(str(TOOL / "gen-config.py"))["generate"](source / "llvm/include/llvm/Config", generated,
                                                            ("AArch64",) if aarch64_mc else (), ("AArch64",) if codegen else ())
    tablegen = (runpy.run_path(str(TOOL / "gen-target-tables.py"))["generate"](
        source, generated, lock, args.tblgen, object_tables=object_library or mc_library or core_library, core_tables=core_library,
        analysis_tables=bitwriter_library, aarch64_mc_tables=aarch64_mc, codegen_tables=codegen, lld_tables=lld_build) if targetparser else None)
    fixtures = (runpy.run_path(str(TOOL / "make-object-fixtures.py"))["generate"](
        out / "fixtures", generated) if object_library and not debuginfo_closure else None)
    if debuginfo_library:
        fixtures = runpy.run_path(str(TOOL / "make-debuginfo-fixtures.py"))["generate"](out / "fixtures", generated)
    if aarch64_mc:
        fixtures = runpy.run_path(str(TOOL / "make-mc-fixtures.py"))["generate"](out / "fixtures", generated)

    if irreader_library and not debuginfo_closure or bitwriter_library:
        ir_fixtures = runpy.run_path(str(TOOL / "make-ir-fixtures.py"))["generate"](
            out / ("ir-fixtures" if full_object else "fixtures"), generated)
        fixtures = {"object": fixtures, "ir": ir_fixtures} if full_object else ir_fixtures
    if full_object:
        fixtures["formats"] = runpy.run_path(str(TOOL / "make-format-fixtures.py"))["generate"](
            out / "format-fixtures", generated)

    if component == "codegen":
        fixtures = runpy.run_path(str(TOOL / "make-codegen-fixtures.py"))["generate"](out / "fixtures", generated)
    if codegen:
        (generated / "llvm/Support/Extension.def").write_text("#undef HANDLE_EXTENSION\n")
    if lld_build:
        fixtures = runpy.run_path(str(TOOL / "make-lld-fixtures.py"))["generate"](out / "fixtures", generated)
        version = source / "lld/include/lld/Common/Version.inc.in"
        dest = generated / "lld/Common"
        dest.mkdir(parents=True, exist_ok=True)
        (dest / "Version.inc").write_text(version.read_text().replace("@LLD_VERSION@", "22.1.8"))
        (dest / "VCSVersion.inc").write_text("#undef LLD_REVISION\n#undef LLD_REPOSITORY\n")
    out.mkdir(parents=True, exist_ok=True)
    common = ["--target=aarch64-unknown-none", f"--sysroot={sysroot}", "-D__kumo__", "-O2", "-ffreestanding",
              "-fno-pic", "-fno-pie", "-fno-stack-protector", "-ffunction-sections", "-fdata-sections",
              "-D_GNU_SOURCE", "-D__STDC_CONSTANT_MACROS", "-D__STDC_FORMAT_MACROS", "-D__STDC_LIMIT_MACROS",
              "-DLLVM_BUILD_STATIC", "-I", generated, "-I", source / "llvm/include",
              "-I", source / "third-party/siphash/include"]
    if lld_build:
        common += ["-I", source / "lld/include", "-I", source / "lld/ELF", "-I", generated / "lld/ELF", "-I", generated / "lld/Common"]
    cxx = ["-nostdinc++", "-isystem", layer / "include/c++/v1", "-isystem", sysroot / "include", "-std=c++17",
           "-fexceptions", "-frtti", "-funwind-tables"]
    c = ["-isystem", sysroot / "include", "-std=c11"]
    objects = out / "objects"
    objects.mkdir(exist_ok=True)

    special_flags = {}

    def compile_unit(path):
        rel = path.relative_to(source)
        obj = objects / (str(rel).replace("/", "_") + ".o")
        lang = cxx if path.suffix == ".cpp" else c
        driver = "clang++" if path.suffix == ".cpp" else "clang"
        # Upstream's Analysis recipe: constant folding relies on host FP exceptions to refuse
        # invalid folds, so this unit is compiled with -ftrapping-math. — TEAL
        unit_flags = ["-ftrapping-math"] if rel.as_posix() == "llvm/lib/Analysis/ConstantFolding.cpp" else []
        # AArch64's sub-libraries include the target's private headers and generated tables from
        # its top directory, as upstream's include_directories(.. ${CMAKE_CURRENT_BINARY_DIR}/..).
        target_includes = (["-I", source / "llvm/lib/Target/AArch64", "-I", generated / "llvm/lib/Target/AArch64"]
                           if rel.as_posix().startswith("llvm/lib/Target/AArch64/") else [])
        if unit_flags:
            special_flags[rel.as_posix()] = unit_flags
        run([driver, *common, "-I", path.parent, *target_includes, *lang, *unit_flags, "-MD", "-MF", f"{obj}.d", "-c", path, "-o", obj])
        return obj

    support_units, demangle_units = units(source)
    library_units = {"Support": support_units, "Demangle": demangle_units}
    component_paths = {name: name for name in (
        (["BinaryFormat"] if binaryformat else []) + (["TargetParser"] if targetparser else [])
        + (["Object"] if object_library else []) + (["MC"] if mc_library else []))}
    if mc_library:
        component_paths["DebugInfoDWARFLowLevel"] = "DebugInfo/DWARF/LowLevel"
    if core_library:
        component_paths.update({"Core": "IR", "Remarks": "Remarks", "BitstreamReader": "Bitstream/Reader"})
    if irreader_library:
        component_paths.update({"AsmParser": "AsmParser", "BitReader": "Bitcode/Reader", "IRReader": "IRReader"})
    if object_closure:
        component_paths.update({"MCParser": "MC/MCParser", "TextAPI": "TextAPI"})
    if debuginfo_closure:
        component_paths.update({"DebugInfoDWARF": "DebugInfo/DWARF", "DebugInfoCodeView": "DebugInfo/CodeView",
                                "DebugInfoMSF": "DebugInfo/MSF", "DebugInfoPDB": "DebugInfo/PDB",
                                "DebugInfoGSYM": "DebugInfo/GSYM", "DebugInfoBTF": "DebugInfo/BTF",
                                "Symbolize": "DebugInfo/Symbolize"})
    if aarch64_mc:
        component_paths.update({"MCParser": "MC/MCParser", "MCDisassembler": "MC/MCDisassembler",
                                "CodeGenTypes": "CodeGenTypes", "DWARFCFIChecker": "DWARFCFIChecker",
                                "AArch64Info": "Target/AArch64/TargetInfo", "AArch64Utils": "Target/AArch64/Utils",
                                "AArch64Desc": "Target/AArch64/MCTargetDesc", "AArch64AsmParser": "Target/AArch64/AsmParser",
                                "AArch64Disassembler": "Target/AArch64/Disassembler"})
    if bitwriter_library:
        component_paths.update({"ProfileData": "ProfileData", "FrontendHLSL": "Frontend/HLSL",
                                "Analysis": "Analysis", "BitWriter": "Bitcode/Writer"})
    if codegen:
        component_paths.update(CODEGEN_COMPONENTS)
    if lld_build:
        component_paths.update({"LTO": "LTO", "DTLTO": "DTLTO", "Option": "Option", "lldCommon": "lld/Common", "lldELF": "lld/ELF"})
    for name, directory in component_paths.items():
        # Keep every unit from each pinned upstream component's source list. — KESTREL
        base = source / (directory if directory.startswith("lld/") else f"llvm/lib/{directory}")
        cmake = base / "CMakeLists.txt"
        if directory == "DebugInfo/PDB":
            # DIA is excluded when LLVM_ENABLE_DIA_SDK is off. — TEAL
            names = re.findall(r"^\s+((?:Native/)?\w+\.cpp)$", cmake.read_text(), re.MULTILINE)
            found = sorted(base.glob("*.cpp")) + sorted(base.glob("Native/*.cpp"))
        else:
            names = re.findall(r"^\s+([\w/.-]+\.cpp)\s*$", cmake.read_text(), re.MULTILINE)
            parents = {Path(unit).parent for unit in names}
            found = sorted(path for parent in parents for path in (base / parent).glob("*.cpp"))
        if not names or {str(path.relative_to(base)) for path in found} != set(names):
            raise RuntimeError(f"{name} closure differs from its pinned CMake source list")
        library_units[name] = found
    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        library_objects = {name: list(pool.map(compile_unit, paths)) for name, paths in library_units.items()}
    if bitwriter_library and special_flags != {"llvm/lib/Analysis/ConstantFolding.cpp": ["-ftrapping-math"]}:
        raise RuntimeError(f"Analysis per-unit flags not applied as upstream: {special_flags}")
    libdir = out / "install/lib"
    libdir.mkdir(parents=True, exist_ok=True)
    archives = [libdir / (f"lib{name}.a" if name.startswith("lld") else f"libLLVM{name}.a") for name in library_units]
    for archive, members in zip(archives, library_objects.values()):
        archive.unlink(missing_ok=True)
        run(["llvm-ar", "rcs", archive, *members])

    runtime_builtins = None
    runtime_depfiles = []
    if object_closure:
        builtin = compile_unit(source / "compiler-rt/lib/builtins/clear_cache.c")
        runtime_builtins = libdir / "libkumo-builtins.a"
        runtime_builtins.unlink(missing_ok=True)
        run(["llvm-ar", "rcs", runtime_builtins, builtin])
        runtime_depfiles.append(Path(f"{builtin}.d"))

    static_bindings = {}
    if lld_build:
        # C++ permits an absent weak TLS init function for this constant-initialized
        # unsigned. Preserve its ABI null address; never invent a constructor. — KESTREL
        declaration = "LLVM_ABI extern thread_local unsigned threadIndex;"
        definition = "\nthread_local unsigned threadIndex = UINT_MAX;\n"
        if ((source / "llvm/include/llvm/Support/Parallel.h").read_text().count(declaration) != 1
                or (source / "llvm/lib/Support/Parallel.cpp").read_text().count(definition) != 1):
            raise RuntimeError("LLVM parallel TLS initialization contract changed")
        static_bindings["_ZTHN4llvm8parallel11threadIndexE"] = 0
    binding_flags = [f"--defsym={name}={value}" for name, value in static_bindings.items()]

    crt = out / "crt0.o"
    run(["clang", "--target=aarch64-unknown-none", "-c", ROOT / "toolchain/relibc/smoke/crt0.S", "-o", crt])
    native_tool = None
    native_depfiles = []
    native_tools = {}
    # Upstream tools linked unchanged against the built libraries: llvm-dis (SH9-d7) and, with
    # BitWriter, llvm-as (SH9-d10). Hosted main has C linkage; the libraries keep the freestanding
    # configuration. — TEAL
    tools = (["ld.lld", "llvm-mc"] if lld_build else ["llc", "opt", "llvm-mc"] if codegen else ["llvm-dis"] if component == "irreader" else ["llvm-as", "llvm-dis"] if bitwriter_library
             else ["llvm-mc"] if aarch64_mc else [])
    # llvm-mc names component groups; with AArch64 the only target, each group is its library.
    groups = {"AllTargetsCodeGens": "AArch64CodeGen", "AllTargetsAsmParsers": "AArch64AsmParser", "AllTargetsDescs": "AArch64Desc",
              "AllTargetsDisassemblers": "AArch64Disassembler", "AllTargetsInfos": "AArch64Info"}
    for tool_name in tools:
        if tool_name == "ld.lld":
            required = ["lldELF", "lldCommon"]
            tool_paths = [TOOL / "lld-main.cpp"]
            tool_sources = ["toolchain/llvm/lld-main.cpp"]
        else:
            cmake = source / f"llvm/tools/{tool_name}/CMakeLists.txt"
            text = cmake.read_text()
            required = [groups.get(name, name) if aarch64_mc else name
                        for name in re.search(r"set\(LLVM_LINK_COMPONENTS\s+([^)]*)\)", text).group(1).split()]
            required = [ALIASES.get(name, name) for name in required]
            tool_units = re.findall(r"([\w-]+\.cpp)", re.search(r"add_llvm_tool\(\s*[\w-]+\s([^)]*)\)", text).group(1))
            if tool_name == "opt":
                driver = re.search(r"add_llvm_library\(LLVMOptDriver\s+([^)]*)\)", text).group(1)
                tool_units += re.findall(r"([\w-]+\.cpp)", driver)
            tool_sources = [f"llvm/tools/{tool_name}/{unit}" for unit in tool_units]
            tool_paths = [source / unit for unit in tool_sources]
        if set(required) - library_units.keys():
            raise RuntimeError(f"{tool_name} has unbuilt link components: {sorted(set(required) - library_units.keys())}")
        tool_objects = []
        for unit in tool_paths:
            tool_obj = out / f"{tool_name}-{Path(unit).stem}.o"
            run(["clang++", *common, "-fhosted", *cxx, "-MD", "-MF", f"{tool_obj}.d", "-c",
                 unit, "-o", tool_obj])
            native_depfiles.append(Path(f"{tool_obj}.d"))
            tool_objects.append(tool_obj)
        native_tool = out / tool_name
        tool_script = runpy.run_path(str(CXX / "build-libcxx.py"))["stack_link_script"](out)
        run(["ld.lld", "-static", *binding_flags, "--gc-sections", "--eh-frame-hdr", "-z", "noexecstack",
             "-T", CXX / "eh-sections.ld", "-T", tool_script, f"-Map={out / (tool_name + '.map')}", "-o", native_tool,
             out / "crt0.o", *tool_objects, "--start-group", *archives, *([runtime_builtins] if runtime_builtins else []),
             layer / "lib/libc++.a", layer / "lib/libc++abi.a", layer / "lib/libunwind.a", libc, "--end-group"])
        runpy.run_path(str(CXX / "build-libcxx.py"))["set_stack_size"](native_tool, MAIN_STACK)
        if run(["llvm-nm", "--undefined-only", native_tool], capture=True).strip():
            raise RuntimeError(f"unresolved symbols in native {tool_name}")
        native_tools[tool_name] = {"elf_sha256": sha(native_tool), "elf_bytes": native_tool.stat().st_size,
                                   "link_components": required,
                                   "sources": tool_sources}

    smoke = TOOL / f"{component}-smoke.cpp"
    smoke_obj = out / "smoke.o"
    run(["clang++", *common, *cxx, "-MD", "-MF", f"{smoke_obj}.d", "-c", smoke, "-o", smoke_obj])
    libcxx_build = runpy.run_path(str(CXX / "build-libcxx.py"))
    script = libcxx_build["stack_link_script"](out)
    elf = out / f"llvm-{component}-smoke"
    # Retain all component functions beyond Support/Demangle to prove their link closure. — KESTREL
    link_archives = (["--whole-archive", *archives, "--no-whole-archive"] if codegen else
                     ["--whole-archive", *archives[2:], "--no-whole-archive", *archives[:2]]
                     if whole_closure else archives)
    proof_link = ["ld.lld", "-static", *binding_flags, *([] if whole_closure else ["--gc-sections"]), "--eh-frame-hdr", "-z", "noexecstack",
         "-T", CXX / "eh-sections.ld", "-T", script, f"-Map={out / 'link.map'}", "-o", elf, crt, smoke_obj,
         "--start-group", *link_archives, *([runtime_builtins] if runtime_builtins else []), layer / "lib/libc++.a", layer / "lib/libc++abi.a",
         layer / "lib/libunwind.a", libc, "--end-group"]
    run(proof_link)
    if codegen:
        # Verify the complete archive linkage separately; boot the GC proof to
        # keep the initrd and concurrent tool execution within RAM. — KESTREL
        shutil.copyfile(elf, out / "whole-closure.elf")
        shutil.copyfile(out / "link.map", out / "whole-closure.map")
        if run(["llvm-nm", "--undefined-only", out / "whole-closure.elf"], capture=True).strip():
            raise RuntimeError("unresolved whole-library closure")
        run([proof_link[0], "--gc-sections", *proof_link[1:]])
    libcxx_build["set_stack_size"](elf, MAIN_STACK)
    undefined = run(["llvm-nm", "--undefined-only", elf], capture=True)
    (out / "undefined.txt").write_text(undefined)
    if undefined.strip():
        raise RuntimeError(f"unresolved symbols in the {label} smoke:\n{undefined}")

    # Record the measured LLVM inputs, and reject accidental use of an unpinned header. — KESTREL
    dependencies = set(tablegen["source_dependencies"] if tablegen else ())
    for tool_name in tools:
        dependencies.add("lld/ELF/CMakeLists.txt" if tool_name == "ld.lld" else f"llvm/tools/{tool_name}/CMakeLists.txt")
    if runtime_builtins:
        dependencies.add("compiler-rt/LICENSE.TXT")
    resource_roots = tuple(Path(run([driver, "-print-resource-dir"], capture=True).strip()).resolve()
                           for driver in ("clang", "clang++"))
    resource_inputs = {}
    depfiles = [*(objects / (str(path.relative_to(source)).replace("/", "_") + ".o.d")
                      for paths in library_units.values() for path in paths), Path(f"{smoke_obj}.d"), *native_depfiles, *runtime_depfiles]
    raw_inputs = set()
    for depfile in depfiles:
        raw_inputs.update(depfile.read_text().replace("\\\n", " ").split(":", 1)[1].split())
    # Resolve/validate each unique input once across the complete closure. — KESTREL
    combined = out / "all-inputs.d"
    combined.write_text("inputs: " + " ".join(sorted(raw_inputs)) + "\n")

    for path in libcxx_build["dependencies"](combined, ROOT, (source, generated, layer, sysroot, TOOL, *resource_roots)):
        if path.is_relative_to(source):
            name = str(path.relative_to(source))
            if name not in lock["files"]:
                raise RuntimeError(f"unpinned LLVM input: {name}")
            dependencies.add(name)
        elif any(path.is_relative_to(root) for root in resource_roots):
            resource_inputs[str(path)] = sha(path)

    unbuilt = ["TargetParser"] if binaryformat and not targetparser else []
    if object_library or mc_library or core_library:
        links = set()
        for directory in component_paths.values():
            base = source / (directory if directory.startswith("lld/") else f"llvm/lib/{directory}")
            cmake = (base / "CMakeLists.txt").read_text()
            # DEPENDS names generated targets, not LLVM link components. — KESTREL
            block = re.search(r"LINK_COMPONENTS\s+([^)]*)\)", cmake).group(1)
            # ADD_TO_COMPONENT names a component group the library joins (SH9-d11), not a link. — TEAL
            required = re.split(r"\b(?:DEPENDS|ADD_TO_COMPONENT|COMPONENT_NAME|LINK_LIBS)\b", block, maxsplit=1)[0].split()
            for name in required:
                if name == "${LLVM_TARGETS_TO_BUILD}":
                    links.update(["AArch64CodeGen", "AArch64AsmParser", "AArch64Disassembler", "AArch64Desc", "AArch64Info", "AArch64Utils"])
                else:
                    links.add(name)
            linked = re.search(r"LINK_LIBS\s+([^)]*)\)", cmake)
            if linked:
                links.update(n for n in re.split(r"\b(?:DEPENDS|LINK_COMPONENTS)\b", linked.group(1), maxsplit=1)[0].split() if n.startswith("lld"))
        unbuilt = sorted({ALIASES.get(n, n) for n in links} - library_units.keys())
    if codegen and unbuilt:
        raise RuntimeError(f"CodeGen has unbuilt link components: {unbuilt}")
    manifest = {
        "llvm_revision": lock["revision"],
        "llvm_ref": lock["ref"],
        "scope": f"LLVM {' + '.join(library_units)} for aarch64-unknown-kumo against the installed libc++ layer; "
                 "platform port staged by toolchain/llvm/kumo.patch; config rendered by gen-config.py",
        "unbuilt_link_components": unbuilt,
        "whole_archive_components": list(library_units) if codegen else list(library_units)[2:] if whole_closure else [],
        "gc_sections": codegen or not whole_closure,
        "whole_closure_elf_sha256": sha(out / "whole-closure.elf") if codegen else None,
        "proof_scope": ("native ELF linking and native assemble-link-run" if lld_build else "native llc/opt and AArch64 code generation" if codegen else "AArch64 MC: decode, print and re-encode natively; upstream llvm-mc assembles and disassembles" if aarch64_mc else
                        "native bitcode writing, Analysis, and upstream llvm-as/llvm-dis round trips" if bitwriter_library else
                        "native DWARF, Symbolize, GSYM, CodeView/MSF/PDB and BTF" if debuginfo_library else
                        "complete Object linkage, generic binary factories, TextAPI and native indexed archives" if full_object else
                        "native ELF and archive readers" if object_library else
                        "generic MC data directives and DWARF low-level APIs" if mc_library else
                        "native textual IR/bitcode readers and upstream llvm-dis" if irreader_library else
                        "native IR construction, verification, printing, metadata and remarks" if core_library else label),
        "tablegen": tablegen,
        "fixtures": fixtures,
        "native_tools": native_tools,
        "static_weak_bindings": static_bindings,
        "unit_flags": special_flags,
        "runtime_builtins": ({"archive": runtime_builtins.name, "sha256": sha(runtime_builtins),
                              "sources": ["compiler-rt/lib/builtins/clear_cache.c"]} if runtime_builtins else None),
        "units": {name.lower(): len(paths) for name, paths in library_units.items()},
        "source_dependencies": sorted(dependencies),
        "source_closure_files": len(lock["files"]),
        "source_closure_bytes": sum((vendor / name).stat().st_size for name in lock["files"]),
        "clang": run(["clang++", "--version"], capture=True).strip(),
        "clang_c": run(["clang", "--version"], capture=True).strip(),
        "compiler_resource_inputs_sha256": dict(sorted(resource_inputs.items())),
        "inputs_sha256": {str(path): sha(path) for path in (
            Path(__file__).resolve(), lock_path, TOOL / "kumo.patch", TOOL / "gen-config.py", smoke,
            CXX / "build-libcxx.py", CXX / "SOURCE.lock", libc, layer / "lib/libc++.a", layer / "lib/libc++abi.a", layer / "lib/libunwind.a", layer / "include/c++/v1/__config_site",
            *((TOOL / f"build-{component}.py",) if component != "support" else ()),
            *((TOOL / "gen-target-tables.py",) if targetparser else ()),
            *((TOOL / "make-object-fixtures.py", TOOL / "object-fixture.S") if object_library and not debuginfo_closure else ()),
            *((TOOL / "make-ir-fixtures.py", TOOL / "ir-fixture.ll") if irreader_library and not debuginfo_closure or bitwriter_library else ()),
            *((TOOL / "make-debuginfo-fixtures.py", TOOL / "debuginfo-fixture.c", TOOL / "debuginfo-bpf-fixture.c")
              if debuginfo_library else ()),
            *((TOOL / "make-mc-fixtures.py", TOOL / "mc-fixture.s") if aarch64_mc else ()),
            *((TOOL / "make-codegen-fixtures.py", TOOL / "codegen-fixture.ll") if component == "codegen" else ()),
            *((TOOL / "make-lld-fixtures.py", TOOL / "lld-main.cpp", TOOL / "lld-start.s", TOOL / "lld-value.s") if lld_build else ()),
            *((TOOL / "make-format-fixtures.py", TOOL / "format-fixture.c") if full_object else ()))},
        "generated_sha256": {str(path.relative_to(generated)): sha(path)
                             for path in sorted(generated.rglob("*")) if path.is_file()},
        "archives_sha256": {path.name: sha(path) for path in archives},
        "main_stack_bytes": MAIN_STACK,
        "elf_sha256": sha(elf),
        "elf_bytes": elf.stat().st_size,
    }
    (out / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(f"{tag} {label} compile/link green: {elf} "
          f"({' + '.join(f'{len(paths)} {name}' for name, paths in library_units.items())} units)", flush=True)


if __name__ == "__main__":
    main()
