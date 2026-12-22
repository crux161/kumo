#!/usr/bin/env python3
#J968_r34_007
#J970_r36_001
#J971_r37_009
#J987_r54_001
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
for pin in json.loads((sdk / "ADMISSIONS.json").read_text())["crates"]:
    add("admitted/" + Path(pin["path"]).name, sdk / pin["path"])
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
# J970_r36_001 (PLAN/027 SDK3): third-party assets carried inside the boot payloads. The SDK
# redistributes whole boot images (QEMU and the boards), so their embedded fonts, firmware,
# sample data and device tree need their own notices; the Arm EULA (clause 1.2) requires its
# licence to accompany the blob. `verified` is False where the upstream text was not re-read.
def asset(key, sources, *, expression, version=None, provenance, embedded_in, verified=True, note=None):
    directory = out / "components" / key
    directory.mkdir(parents=True)
    copied = []
    for source in sources:
        shutil.copyfile(source, directory / source.name)
        copied.append((directory / source.name).relative_to(sdk).as_posix())
    attribution = {"name": key.split("/", 1)[1], "version": version, "license": expression,
                   "authors": [], "repository": None, "provenance": provenance,
                   "embedded_in": embedded_in, "verified": verified}
    if note:
        attribution["note"] = note
    (directory / "ATTRIBUTION.json").write_text(json.dumps(attribution, indent=2, sort_keys=True) + "\n")
    components[key] = {**attribution, "notices": copied,
        "notice_sha256": {p: hashlib.sha256((sdk / p).read_bytes()).hexdigest() for p in copied}}


asset("payload/mali-csffw", [root / "firmware/LICENCE.mali_csffw", root / "firmware/README.md"],
      expression="LicenseRef-Arm-EULA-mali_csffw", version="git_sha 95a25d71030715381f33105394285e1dcc860a65",
      provenance="linux-firmware arm/mali/arch10.8/mali_csffw.bin (firmware/README.md)",
      embedded_in=["initrd lib/firmware/mali_csffw.bin"])
asset("payload/maple-mono", [root / "userland/servers/drv-fb/assets/maple-mono-OFL.txt"],
      expression="OFL-1.1", provenance="Maple Mono (github.com/subframe7536/maple-font)",
      embedded_in=["initrd bin/drv-fb (assets/maple-ascii.ttf)"])
asset("payload/gnu-unifont", [standard / "OFL-1.1.txt"],
      expression="OFL-1.1 OR GPL-2.0-or-later WITH Font-exception-2.0",
      provenance="GNU Unifont .hex glyphs via scripts/gen-cjk-font.py -> hal/kumo-fbcon/src/cjk_font.bin; "
                 "licence per unifoundry.com/LICENSE.txt (read 2026-11-30)",
      embedded_in=["initrd bin/drv-fb", "kernel ELFs linking hal/kumo-fbcon"])
asset("payload/tinybmp-sample", [root / "vendor/tinybmp/LICENSE-MIT", root / "vendor/tinybmp/LICENSE-APACHE"],
      expression="MIT OR Apache-2.0", provenance="tinybmp tests/logo-rgb888-24bpp.bmp, copied unchanged (j648)",
      embedded_in=["initrd share/images/sample.bmp", "initrd bin/bmp-view"])
asset("payload/persona-musl", [root / "persona/musl/COPYRIGHT"], expression="MIT", version="1.2.5-r13",
      provenance="alpine:3.22 arm64 /lib/ld-musl-aarch64.so.1 (persona/MANIFEST)",
      embedded_in=["initrd bin/fat32.img /lib/ld-musl-aarch64.so.1"])
asset("payload/persona-libmd", [root / "persona/libmd-COPYING"], expression="LicenseRef-libmd (BSD-3-Clause family, see COPYING)",
      version="1.1.0-r0", provenance="alpine:3.22 libmd-dev /usr/lib/libmd.a, linked into persona objprobe",
      embedded_in=["initrd bin/fat32.img objprobe"])
asset("payload/rk3588-orangepi-5-plus-dtb", [standard / "MIT.txt"], expression="GPL-2.0-or-later OR MIT",
      provenance="compiled from mainline Linux arch/arm64/boot/dts/rockchip/rk3588-orangepi-5-plus.dts (J434)",
      embedded_in=["boards/orange-pi-5-plus/EFI/KUMO/dtb/rockchip/rk3588-orangepi-5-plus.dtb"], verified=False,
      note="the usual mainline Rockchip SPDX; the upstream header was not re-read (resources/linux is absent "
           "here and kernel.org/GitHub refused automated reads on 2026-11-30)")

# Every boot-payload file and every initrd entry is classified here, so a new entry fails the
# build until someone decides which notices it needs. "kumo" is KUMO's own source, which with
# the generic groups above (relibc, rust-std-deps, boot-deps, native) covers the linked code.
FIRST_PARTY = ["kumo", "relibc", "rust-std-deps", "boot-deps"]
INITRD = {name: FIRST_PARTY for name in (
    "bin/sora", "bin/svc-health", "bin/ttyd", "bin/drv-serial", "bin/drv-gpu", "bin/drv-i2c-hid",
    "bin/drv-xhci", "bin/drv-nvme", "bin/drv-blk", "bin/drv-thermal", "bin/fatfs", "bin/redoxfsd",
    "bin/drv-virtio-blk", "bin/drv-virtio-console", "bin/drv-virtio-net", "bin/drv-virtio-vsock", "bin/baton", "bin/identityd", "bin/netstack", "bin/netprobe", "bin/actorprobe",
    "bin/asidpair", "bin/actorcall", "bin/ax4idle", "bin/persona-linux-shim", "bin/hello",
    "bin/gfx-client", "bin/gfx-keys", "bin/gfx-hold", "bin/gpu-client", "bin/gpu-contain-server",
    "bin/gpu-contain-client", "bin/ls", "bin/args", "bin/cat", "bin/wc", "bin/lua-repl", "bin/threads",
    "bin/relibc-smoke", "bin/std-smoke", "bin/sdk-smoke", "bin/payloadd",
    "bin/dmesg")}
INITRD.update({
    "bin/drv-fb": FIRST_PARTY + ["payload/maple-mono", "payload/gnu-unifont", "unresolved/console-psf"],
    "lib/firmware/mali_csffw.bin": ["payload/mali-csffw"],
    "bin/fat32.img": FIRST_PARTY + ["payload/persona-musl", "payload/persona-libmd"],
    "bin/bmp-view": FIRST_PARTY + ["payload/tinybmp-sample"],
    "share/images/sample.bmp": ["payload/tinybmp-sample"],
    "bin/kilo": ["ports/kilo_LICENSE"] + FIRST_PARTY,
    "etc/autoexec": ["kumo"], "etc/hostname": ["kumo"], "etc/passwd": ["kumo"],
    "etc/group": ["kumo"], "etc/shadow": ["kumo"],
    # J980_r45_001: the commented sysctl.conf J980 (r46) stages; first-party text.
    "etc/sysctl.conf": ["kumo"],
})
UNRESOLVED = {"unresolved/console-psf": "userland/servers/drv-fb/font8x16.psf (8x20 PSF2, embedded in drv-fb): "
              "copied from feat/qrdiag in the J161 era and rebuilt from the same bitmap at j687; the "
              "upstream font and its licence are not recorded anywhere in the tree"}


def initrd_names(path):
    data = path.read_bytes()
    count = int.from_bytes(data[12:16], "little")
    return [data[16 + i * 80:16 + i * 80 + 64].split(b"\0", 1)[0].decode() for i in range(count)]


payloads = {}
for image in sorted([sdk / "boot", *sorted((sdk / "boards").glob("*"))]):
    rel = image.relative_to(sdk).as_posix()
    for path in sorted(p for p in image.rglob("*") if p.is_file()):
        name = path.relative_to(sdk).as_posix()
        if path.name == "initrd.img":
            entries = {}
            for entry in initrd_names(path):
                if entry not in INITRD:
                    raise RuntimeError(f"{name}: initrd entry {entry} has no notice classification "
                                       "(toolchain/sdk/licenses.py INITRD)")
                entries[entry] = INITRD[entry]
            payloads[name] = {"initrd": entries}
        elif path.suffix == ".dtb":
            payloads[name] = ["payload/rk3588-orangepi-5-plus-dtb"]
        elif path.name == "nijigumo.conf":
            payloads[name] = ["kumo"]
        else:  # BOOTAA64.EFI, kumo-kernel.elf
            payloads[name] = FIRST_PARTY + (["payload/gnu-unifont"] if path.suffix == ".elf" else [])
generic = {"kumo", "relibc", "rust-std-deps", "boot-deps"}
for name, value in payloads.items():
    keys = [k for v in (value["initrd"].values() if isinstance(value, dict) else [value]) for k in v]
    for key in keys:
        if key not in components and key not in generic and key not in UNRESOLVED:
            raise RuntimeError(f"{name}: classification names unknown component {key}")
(out / "index.json").write_text(json.dumps({"schema": 1, "inventory": "SDK sources and runtime/build-dependency notice superset",
    "rust_std_notices": "LICENSES/RUST-COPYRIGHT-library.html", "components": components,
    "payloads": payloads, "unresolved": UNRESOLVED}, indent=2, sort_keys=True) + "\n")
(out / "README.md").write_text("# NIMBUS SDK notices\n\nindex.json maps components to their complete copied upstream notices and hashes. "
    "The inventory includes a superset of build and boot dependencies. Rust's library copyright inventory and "
    "its referenced standard license texts are retained. ATTRIBUTION.json preserves Cargo's declaration and authors; "
    "where upstream published no notice file, standard SPDX text accompanies that declaration. "
    "Local KUMO admissions are described by the SDK source pins; upstream license texts are unchanged.\n")
print(f"nimbus: collected notices for {len(components)} components")
