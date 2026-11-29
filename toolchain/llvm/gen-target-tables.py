#!/usr/bin/env python3
#J950_r16_001
#J951_r17_001
#J958_r24_001
#J962_r28_001
"""Generate bootstrap LLVM tables with the pinned LLVM TableGen version."""
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess

TABLES = (
    ("ARM", "ARM", "arm-target-def", "ARMTargetParserDef.inc"),
    ("AArch64", "AArch64", "arm-target-def", "AArch64TargetParserDef.inc"),
    ("RISCV", "RISCV", "riscv-target-def", "RISCVTargetParserDef.inc"),
    ("PowerPC", "PPC", "target-features", "PPCGenTargetFeatures.inc"),
)
OBJECT_TABLES = (
    ("IR/Attributes.td", "attrs", "IR/Attributes.inc"),
    ("IR/Intrinsics.td", "intrinsic-enums", "IR/IntrinsicEnums.inc"),
    ("IR/RuntimeLibcalls.td", "runtime-libcalls", "IR/RuntimeLibcalls.inc"),
    ("CodeGen/ValueTypes.td", "vt", "CodeGen/GenVT.inc"),
)


def generate(source, generated, lock, requested=None, *, object_tables=False, core_tables=False, analysis_tables=False):
    version = lock["ref"].removeprefix("llvmorg-")
    if requested is not None or os.environ.get("LLVM_TBLGEN"):
        candidate = str(requested) if requested is not None else os.environ["LLVM_TBLGEN"]
    else:
        candidates = (shutil.which("llvm-tblgen-" + version.split(".")[0]),
                      f"/opt/homebrew/opt/llvm@{version.split('.')[0]}/bin/llvm-tblgen",
                      shutil.which("llvm-tblgen"))
        candidate = next((p for p in candidates if p and Path(p).is_file()), None)
    resolved = shutil.which(candidate) if candidate else None
    if not resolved:
        raise RuntimeError(f"LLVM {version} llvm-tblgen is required; set --tblgen or LLVM_TBLGEN")
    tool = Path(resolved).resolve()
    banner = subprocess.check_output([str(tool), "--version"], text=True).strip()
    if not re.search(r"\bLLVM version " + re.escape(version) + r"\b", banner):
        raise RuntimeError(f"TableGen must match the pinned LLVM {version}; {tool} reports {banner}")
    out = generated / "llvm/TargetParser"
    out.mkdir(parents=True, exist_ok=True)
    dependencies = set()
    recipes = [(f"llvm/lib/Target/{target}/{entry}.td", action, f"llvm/TargetParser/{name}")
               for target, entry, action, name in TABLES]
    if object_tables:
        recipes += [("llvm/include/llvm/" + td, action, "llvm/" + dest)
                    for td, action, dest in OBJECT_TABLES]
    core_recipes = []
    if core_tables:
        cmake = source / "llvm/include/llvm/IR/CMakeLists.txt"
        if "llvm/include/llvm/IR/CMakeLists.txt" not in lock["files"]:
            raise RuntimeError("unpinned Core table recipe")
        dependencies.add("llvm/include/llvm/IR/CMakeLists.txt")
        # Use the pinned upstream recipe for every target intrinsic enum. — TEAL
        core_recipes = [("llvm/include/llvm/IR/Intrinsics.td", "intrinsic-impl", "llvm/IR/IntrinsicImpl.inc")]
        core_recipes += [("llvm/include/llvm/IR/Intrinsics.td", "intrinsic-enums", "llvm/IR/" + name, prefix)
                         for name, prefix in re.findall(r"tablegen\(LLVM (Intrinsics\w+\.h) -gen-intrinsic-enums -intrinsic-prefix=(\w+)\)", cmake.read_text())]
        recipes += core_recipes
    analysis_recipes = []
    if analysis_tables:
        # SH9-d10: Analysis's `analysis_gen` target, read from its pinned recipe. — TEAL
        cmake = source / "llvm/include/llvm/Analysis/CMakeLists.txt"
        if "llvm/include/llvm/Analysis/CMakeLists.txt" not in lock["files"]:
            raise RuntimeError("unpinned Analysis table recipe")
        dependencies.add("llvm/include/llvm/Analysis/CMakeLists.txt")
        text = cmake.read_text()
        definitions = re.findall(r"set\(LLVM_TARGET_DEFINITIONS (\w+\.td)\)", text)
        tables = re.findall(r"tablegen\(LLVM (\w+\.inc) -gen-([\w-]+)\)", text)
        if definitions != ["TargetLibraryInfo.td"] or tables != [("TargetLibraryInfo.inc", "target-library-info")]:
            raise RuntimeError("the pinned Analysis table recipe changed")
        analysis_recipes = [("llvm/include/llvm/Analysis/" + definitions[0], action, "llvm/Analysis/" + name)
                            for name, action in tables]
        recipes += analysis_recipes
    for recipe in recipes:
        primary, action, destination = recipe[:3]
        td = source / primary
        # LLVM 22's depfile lists includes, omitting the main .td input. — KESTREL
        if primary not in lock["files"]:
            raise RuntimeError(f"unpinned TableGen input: {primary}")
        dependencies.add(primary)
        output = generated / destination
        output.parent.mkdir(parents=True, exist_ok=True)
        depfile = output.with_name(output.name + ".d")
        command = [str(tool), "-gen-" + action, "-I", str(source / "llvm/include"),
                   "-I", str(td.parent), str(td), "-o", str(output), "-d", str(depfile)]
        if len(recipe) == 4:
            command += ["-intrinsic-prefix=" + recipe[3]]
        subprocess.run(command, check=True)
        for raw in depfile.read_text().replace("\\\n", " ").split(":", 1)[1].split():
            path = Path(raw).resolve()
            if not path.is_relative_to(source):
                raise RuntimeError(f"TableGen input outside the pinned source stage: {path}")
            name = str(path.relative_to(source))
            if name not in lock["files"]:
                raise RuntimeError(f"unpinned TableGen input: {name}")
            dependencies.add(name)
    return {
        **({"core_outputs_sha256": {r[2]: hashlib.sha256((generated / r[2]).read_bytes()).hexdigest()
                                     for r in core_recipes}} if core_tables else {}),
        **({"analysis_outputs_sha256": {r[2]: hashlib.sha256((generated / r[2]).read_bytes()).hexdigest()
                                         for r in analysis_recipes}} if analysis_tables else {}),
        "tool": str(tool),
        "version": banner,
        "tool_sha256": hashlib.sha256(tool.read_bytes()).hexdigest(),
        "source_dependencies": sorted(dependencies),
        "outputs_sha256": {name: hashlib.sha256((out / name).read_bytes()).hexdigest()
                           for _, _, _, name in TABLES},
        **({"object_outputs_sha256": {
            "llvm/" + dest: hashlib.sha256((generated / "llvm" / dest).read_bytes()).hexdigest()
            for _, _, dest in OBJECT_TABLES}} if object_tables else {}),
    }
