#!/usr/bin/env python3
#J968_r34_007
"""Collect upstream notices plus a deterministic component/license inventory."""
import hashlib
import json
from pathlib import Path
import shutil
import re
import subprocess
import sys
import tomllib

root, sdk = map(Path, sys.argv[1:])
rust = Path(subprocess.check_output(["rustc", "+nightly-2026-06-22", "--print", "sysroot"], text=True).strip())
out = sdk / "LICENSES"
if out.exists():
    shutil.rmtree(out)
out.mkdir()
standard = rust / "share/doc/rust/licenses"
shutil.copytree(standard, out / "standard")
shutil.copyfile(rust / "share/doc/rust/COPYRIGHT-library.html", out / "RUST-COPYRIGHT-library.html")
components = {}


def notices(source):
    result = set()
    for path in source.iterdir():
        if any(word in path.name.upper() for word in ("LICEN", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE")):
            result.update(p for p in path.rglob("*") if p.is_file()) if path.is_dir() else result.add(path)
    return result


def add(key, source, *, expression=None, name=None, version=None):
    if key in components:
        return
    manifest = source / "Cargo.toml" if source.is_dir() else None
    package = tomllib.loads(manifest.read_text()).get("package", {}) if manifest and manifest.is_file() else {}
    expression = expression or package.get("license")
    if isinstance(expression, dict):
        expression = "MIT OR Apache-2.0"  # workspace-inherited KUMO sources
    authors = package.get("authors", [])
    if key in ("kumo-abi", "kumo-ipc", "kumo-rt"):
        authors = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]["package"]["authors"]
    files = notices(source) if source.is_dir() else {source}
    if package.get("license-file"):
        files.add(source / package["license-file"])
    directory = out / "components" / key
    directory.mkdir(parents=True)
    copied = []
    for path in sorted(files):
        if not path.is_file():
            raise RuntimeError(f"missing declared license: {key}/{path.name}")
        relative = path.relative_to(source) if source.is_dir() else Path(path.name)
        target = directory / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(path, target)
        copied.append(target.relative_to(sdk).as_posix())
    # Some published crates carry only their SPDX declaration. Preserve that declaration
    # and attribution, with the standard text; do not invent a copyright year or owner.
    if not copied:
        candidates = [p for p in standard.glob("*.txt") if p.stem in (expression or "")]
        if not candidates:
            raise RuntimeError(f"no license text or available SPDX fallback for {key}: {expression}")
        for path in sorted(candidates):
            shutil.copyfile(path, directory / path.name)
            copied.append((directory / path.name).relative_to(sdk).as_posix())
    attribution = {"name": name or package.get("name", key), "version": version or package.get("version"),
                   "license": expression, "authors": authors, "repository": package.get("repository")}
    (directory / "ATTRIBUTION.json").write_text(json.dumps(attribution, indent=2, sort_keys=True) + "\n")
    components[key] = {**attribution, "notices": copied,
        "notice_sha256": {p: hashlib.sha256((sdk / p).read_bytes()).hexdigest() for p in copied}}


add("relibc", root / "vendor/relibc", expression="MIT", version="5f6afb52692e62dae79154f4dbec2d0e79a07602")
add("dlmalloc-rs", root / "vendor/relibc/dlmalloc-rs")
add("openlibm", root / "vendor/relibc/openlibm", expression="MIT AND BSD notices")
for key, source in [("llvm-libcxx", "toolchain/cxx/vendor/libcxx"),
                    ("llvm-libcxxabi", "toolchain/cxx/vendor/libcxxabi"),
                    ("llvm-libc", "toolchain/cxx/vendor/libc"),
                    ("llvm-libunwind", "toolchain/unwind/vendor")]:
    add(key, root / source, expression="Apache-2.0 WITH LLVM-exception", version="22.1.8")
std_crates = {re.match(r"lib(.+)-[a-f0-9]+\.rlib$", p.name).group(1)
              for p in (sdk / "sysroot/lib/rustlib/aarch64-unknown-kumo/lib").glob("*.rlib")}
for group, base in [("sdk", sdk / "vendor"), ("relibc-deps", root / "toolchain/relibc/vendor"),
                    ("boot-deps", root / "vendor/cargo"),
                    ("rust-std-deps", rust / "lib/rustlib/src/rust/library/vendor")]:
    for source in sorted(base.iterdir()):
        if source.is_dir() and (source / "Cargo.toml").is_file():
            package = tomllib.loads((source / "Cargo.toml").read_text())["package"]
            if group == "rust-std-deps" and package["name"].replace("-", "_") not in std_crates:
                continue  # platform-specific sources not present in the shipped std artifacts
            add(group + "/" + source.name, source)
add("admitted-libc", sdk / "crates/libc")
for crate in ("kumo-abi", "kumo-ipc", "kumo-rt"):
    add(crate, sdk / "crates" / crate, expression="MIT OR Apache-2.0")
# Additional native libraries/ports in the boot payloads: carry the available upstream
# notices as a superset, including nested third-party notices in the pinned LLVM tree.
for group, base in [("native", root / "toolchain"), ("ports", root / "userland/ports")]:
    for path in sorted(base.rglob("*")):
        if path.is_file() and any(path.name.upper().startswith(k) for k in ("LICENSE", "COPYING", "NOTICE", "UNLICENSE")):
            if "vendor" in path.parts or group == "ports":
                key = group + "/" + path.relative_to(base).as_posix().replace("/", "_")
                add(key, path)
(out / "index.json").write_text(json.dumps({"schema": 1, "inventory": "SDK sources and runtime/build-dependency notice superset",
    "rust_std_notices": "LICENSES/RUST-COPYRIGHT-library.html", "components": components}, indent=2, sort_keys=True) + "\n")
(out / "README.md").write_text("# NIMBUS SDK notices\n\nindex.json maps components to their complete copied upstream notices and hashes. "
    "The inventory includes a superset of build and boot dependencies. Rust's library copyright inventory and "
    "its referenced standard license texts are retained. ATTRIBUTION.json preserves Cargo's declaration and authors; "
    "where upstream published no notice file, standard SPDX text accompanies that declaration. "
    "Local KUMO admissions are described by the SDK source pins; upstream license texts are unchanged.\n")
print(f"nimbus: collected notices for {len(components)} components")
