#!/usr/bin/env python3
#J973_r40_001
"""Read-only diagnostics for an installed, relocatable NIMBUS SDK (Python >=3.9)."""

import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import platform
import re
import shutil
import stat
import subprocess
import sys


TARGET = "aarch64-unknown-kumo"
TOOLCHAIN = "nightly-2026-06-22"
LLVM_BIN = Path("/opt/homebrew/opt/llvm@22/bin")
LLD = Path("/opt/homebrew/opt/lld@22/bin/ld.lld")


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def version(value):
    if not isinstance(value, str) or not re.fullmatch(r"\d+(?:\.\d+){0,2}", value):
        raise ValueError(f"invalid version: {value!r}")
    parts = tuple(map(int, value.split(".")))
    return parts + (0,) * (3 - len(parts))


def load_manifest(sdk):
    manifest = json.loads((sdk / "NIMBUS-SDK.json").read_text())
    if not isinstance(manifest, dict) or manifest.get("schema") != 1:
        raise ValueError("expected NIMBUS-SDK.json schema 1")
    for name in ("name", "version", "target", "host"):
        if not isinstance(manifest.get(name), str) or not manifest[name]:
            raise ValueError(f"manifest has no valid {name}")
    abi = manifest.get("abi")
    if type(abi) is not int or abi < 0:
        raise ValueError("manifest has no valid ABI")
    if manifest["target"] != TARGET or manifest["host"] != "macos-arm64":
        raise ValueError("this driver supports macos-arm64 SDKs targeting " + TARGET)
    if not manifest["version"].endswith(f"+abi{abi}"):
        raise ValueError("SDK version and ABI disagree")
    if not isinstance(manifest.get("os_image"), dict) or manifest["os_image"].get("abi") != abi:
        raise ValueError("SDK and boot-image ABI disagree")
    if not isinstance(manifest.get("host_requirements"), dict):
        raise ValueError("manifest has no host_requirements")
    version(manifest["host_requirements"].get("minimum_macos"))
    tools = manifest.get("toolchain")
    if not isinstance(tools, dict) or tools.get("rust") != TOOLCHAIN:
        raise ValueError("manifest Rust toolchain disagrees with the SDK drivers")
    if not isinstance(tools.get("rustc"), str) or not tools["rustc"]:
        raise ValueError("manifest has no pinned rustc version")
    if not isinstance(manifest.get("files"), dict) or not manifest["files"]:
        raise ValueError("manifest has no file inventory")
    return manifest


class Host:
    """All subprocesses are bounded queries; never install, compile or boot anything."""

    system = staticmethod(platform.system)
    machine = staticmethod(platform.machine)
    which = staticmethod(shutil.which)

    def run(self, command):
        env = os.environ.copy()
        env["RUSTUP_AUTO_INSTALL"] = "0"
        try:
            result = subprocess.run([str(arg) for arg in command], capture_output=True,
                                    text=True, errors="replace", timeout=10, env=env)
        except (OSError, subprocess.TimeoutExpired) as error:
            raise ValueError(str(error)) from error
        if result.returncode:
            detail = (result.stderr or result.stdout).strip().splitlines()
            raise ValueError(detail[0] if detail else f"exit {result.returncode}")
        return result.stdout.strip()


class Doctor:
    def __init__(self, sdk, manifest, components, host=None):
        self.sdk, self.manifest = sdk, manifest
        self.components = components
        self.host = host or Host()
        self.checks = []

    def add(self, name, status, message, remedy=None):
        entry = {"id": name, "status": status, "message": message}
        if remedy:
            entry["remedy"] = remedy
        self.checks.append(entry)

    def query(self, name, command, pattern, remedy, required=True):
        try:
            output = self.host.run(command)
            if not re.search(pattern, output):
                raise ValueError("unsupported version: " + (output.splitlines() or ["empty output"])[0])
        except ValueError as error:
            self.add(name, "fail" if required else "warn", str(error), remedy)
            return None
        self.add(name, "pass", output.splitlines()[0])
        return output

    def integrity(self):
        errors = []
        for relative, entry in sorted(self.manifest["files"].items()):
            try:
                parts = PurePosixPath(relative)
                if (not relative or parts.is_absolute() or ".." in parts.parts
                        or parts.as_posix() != relative or relative == "."):
                    raise ValueError("invalid inventory path")
                path = self.sdk / relative
                if not path.resolve().is_relative_to(self.sdk):
                    raise ValueError("path resolves outside the SDK")
                if not isinstance(entry, dict):
                    raise ValueError("invalid inventory entry")
                if "symlink" in entry:
                    if not path.is_symlink() or os.readlink(path) != entry["symlink"]:
                        raise ValueError("symlink differs or is missing")
                    if not path.exists():
                        raise ValueError("symlink target is missing")
                else:
                    if path.is_symlink() or not path.is_file():
                        raise ValueError("regular file is missing or replaced")
                    metadata = path.stat()
                    if metadata.st_size != entry["size"] or sha256(path) != entry["sha256"]:
                        raise ValueError("size or sha256 differs")
                    if stat.S_IMODE(metadata.st_mode) != int(entry["mode"], 8):
                        raise ValueError("file mode differs")
            except (OSError, ValueError, KeyError, TypeError, RuntimeError) as error:
                errors.append(f"{relative}: {error}")
        if errors:
            self.add("bundle.integrity", "fail",
                     f"{len(errors)} inventory mismatch(es): " + "; ".join(errors[:8]),
                     "Re-extract the SDK from its original archive into a new directory.")
        else:
            self.add("bundle.integrity", "pass",
                     f"Verified {len(self.manifest['files'])} listed files and symlinks.")

    def layout(self):
        required = ["env.sh", "targets/" + TARGET + ".json"]
        if self.components in ("c", "rust", "all"):
            required += ["bin/nimbus-cc", "bin/nimbus-c++", "relibc/lib/crt0.o",
                         "relibc/lib/libc.a", "relibc/lib/libc++.a", "relibc/lib/libc++abi.a",
                         "relibc/lib/libunwind.a", "relibc/link.ld", "relibc/eh-sections.ld"]
        if self.components in ("rust", "all"):
            required += ["bin/nimbus-cargo", "libexec/nimbus-rustc", "libexec/nimbus-rust-link",
                         "ADMISSIONS.json"]
        if self.components in ("runner", "all"):
            required += ["bin/nimbus-run", "libexec/nimbus-runner.elf",
                         "boot/EFI/BOOT/BOOTAA64.EFI", "boot/EFI/KUMO/kernel/kumo-kernel.elf",
                         "boot/EFI/KUMO/initrd.img", "boot/EFI/KUMO/nijigumo.conf"]
        missing = [name for name in required
                   if name not in self.manifest["files"] or not (self.sdk / name).is_file()]
        if self.components in ("rust", "all"):
            prefix = f"sysroot/lib/rustlib/{TARGET}/lib/libstd-"
            if not any(name.startswith(prefix) and name.endswith(".rlib")
                       for name in self.manifest["files"]):
                missing.append("prebuilt Rust std")
        self.add("bundle.layout", "fail" if missing else "pass",
                 "Missing required SDK inputs: " + ", ".join(missing) if missing
                 else "Required files for the selected components are installed.",
                 "Re-extract a complete SDK archive." if missing else None)

    def host_checks(self):
        supported = self.host.system() == "Darwin" and self.host.machine() == "arm64"
        self.add("host.platform", "pass" if supported else "fail",
                 f"{self.host.system()} {self.host.machine()}",
                 None if supported else "Run this SDK on an Apple Silicon Mac, outside Rosetta.")
        try:
            current = self.host.run(["/usr/bin/sw_vers", "-productVersion"])
            minimum = self.manifest["host_requirements"]["minimum_macos"]
            if version(current) < version(minimum):
                raise ValueError(f"macOS {current}; this SDK requires macOS {minimum} or newer")
            self.add("host.macos", "pass", f"macOS {current} (minimum {minimum})")
        except ValueError as error:
            self.add("host.macos", "fail", str(error),
                     "Use a Mac meeting this SDK's recorded minimum macOS version.")
        self.add("host.python", "pass" if sys.version_info >= (3, 9) else "fail",
                 f"Python {platform.python_version()} at {sys.executable}",
                 None if sys.version_info >= (3, 9) else "Run the SDK with Python 3.9 or newer.")

    def llvm(self):
        remedy = "brew install llvm@22 lld@22"
        for name in ("clang", "clang++", "llvm-ar", "llvm-ranlib", "llvm-nm", "llvm-strip"):
            pattern = r"clang version 22\." if name.startswith("clang") else r"LLVM version 22\."
            self.query("tool." + name, [LLVM_BIN / name, "--version"], pattern, remedy)
        self.query("tool.ld.lld", [LLD, "--version"], r"LLD 22\.", remedy)

    def rust(self):
        remedy = f"Install rustup, then run: rustup toolchain install {TOOLCHAIN} --profile minimal"
        if not self.host.which("rustup"):
            self.add("tool.rustup", "fail", "rustup is not on PATH", remedy)
            return
        # `rustup run` never installs the toolchain. The shipped std makes rust-src unnecessary.
        self.query("tool.rustc", ["rustup", "run", TOOLCHAIN, "rustc", "--version"],
                   r"\A" + re.escape(self.manifest["toolchain"]["rustc"]) + r"\Z", remedy)
        self.query("tool.cargo", ["rustup", "run", TOOLCHAIN, "cargo", "--version"],
                   r"\Acargo \d+\.\d+", remedy)

    def runner(self):
        qemu = self.host.which("qemu-system-aarch64")
        if not qemu:
            self.add("tool.qemu", "fail", "qemu-system-aarch64 is not on PATH", "brew install qemu")
            return
        self.query("tool.qemu", [qemu, "--version"], r"QEMU emulator version (?:1[1-9]|[2-9]\d|\d{3,})\.",
                   "Install QEMU 11 or newer: brew install qemu")
        firmware = Path(os.environ.get("KUMO_QEMU_FIRMWARE",
                        str(Path(qemu).resolve().parent.parent / "share/qemu")))
        missing = [name for name in ("edk2-aarch64-code.fd", "edk2-arm-vars.fd")
                   if not (firmware / name).is_file() or not os.access(firmware / name, os.R_OK)]
        self.add("runner.firmware", "fail" if missing else "pass",
                 f"{firmware}: missing/unreadable " + ", ".join(missing) if missing else str(firmware),
                 "Install QEMU's EDK2 firmware or set KUMO_QEMU_FIRMWARE to its directory." if missing else None)

    def optional_tools(self):
        for name in ("cmake", "meson", "ninja", "pkg-config"):
            path = self.host.which(name)
            remedy = "Optional build integration: brew install cmake meson ninja pkgconf"
            if not path:
                self.add("optional." + name, "warn", name + " is not on PATH", remedy)
            elif name == "meson":
                try:
                    output = self.host.run([path, "--version"])
                    if version(output) < (1, 3, 0):
                        raise ValueError(f"Meson {output}; integration requires 1.3 or newer")
                    self.add("optional.meson", "pass", output)
                except ValueError as error:
                    self.add("optional.meson", "warn", str(error), remedy)
            else:
                self.query("optional." + name, [path, "--version"], r"\d+\.\d+", remedy, required=False)

    def run(self):
        self.integrity()
        self.layout()
        self.host_checks()
        if self.components in ("c", "rust", "all"):
            self.llvm()
            self.optional_tools()
        if self.components in ("rust", "all"):
            self.rust()
        if self.components in ("runner", "all"):
            self.runner()
        return self.checks


def main(argv=None, sdk=None, host=None):
    parser = argparse.ArgumentParser(description="Inspect an installed NIMBUS SDK without changing it")
    sub = parser.add_subparsers(dest="command", required=True)
    info = sub.add_parser("info", help="show SDK version, ABI, target and host requirements")
    info.add_argument("--json", action="store_true", help="emit machine-readable metadata")
    doctor = sub.add_parser("doctor", help="check bundle integrity and selected host prerequisites")
    doctor.add_argument("--json", action="store_true", help="emit machine-readable checks")
    doctor.add_argument("--components", choices=("all", "c", "rust", "runner"), default="all",
                        help="check all components (default), C/C++, Rust, or the QEMU runner")
    args = parser.parse_args(argv)
    sdk = (sdk or Path(__file__).resolve().parent.parent).resolve()
    if sys.version_info < (3, 9):
        check = {"id": "host.python", "status": "fail", "message": "Python 3.9 or newer is required",
                 "remedy": "Select Python 3.9 or newer on PATH, then rerun nimbus-sdk."}
        if args.json:
            print(json.dumps({"schema": 1, "command": args.command, "ok": False,
                              "sdk": {"sdk_root": str(sdk)}, "checks": [check]}))
        else:
            print("[FAIL] " + check["message"] + ". " + check["remedy"])
        return 1
    try:
        manifest = load_manifest(sdk)
    except (OSError, ValueError, TypeError) as error:
        checks = [{"id": "bundle.manifest", "status": "fail", "message": str(error),
                   "remedy": "Re-extract a complete SDK archive containing NIMBUS-SDK.json."}]
        metadata = {"sdk_root": str(sdk)}
    else:
        metadata = {key: manifest[key] for key in ("name", "version", "abi", "target", "host",
                                                  "host_requirements", "toolchain")}
        metadata.update(sdk_root=str(sdk), manifest_sha256=sha256(sdk / "NIMBUS-SDK.json"))
        checks = Doctor(sdk, manifest, args.components, host).run() if args.command == "doctor" else []
    ok = not any(check["status"] == "fail" for check in checks)
    if args.json:
        print(json.dumps({"schema": 1, "command": args.command, "ok": ok,
                          "sdk": metadata, "checks": checks}, indent=2, sort_keys=True))
    else:
        if "version" in metadata:
            print(f"NIMBUS SDK {metadata['version']} | ABI {metadata['abi']} | {metadata['target']}")
            print(f"SDK: {sdk}")
            if args.command == "info":
                print(f"Host: {metadata['host']}; macOS >= {metadata['host_requirements']['minimum_macos']}")
                print(f"Rust: {metadata['toolchain']['rust']}")
                print(f"Manifest sha256: {metadata['manifest_sha256']}")
        for check in checks:
            print(f"[{check['status'].upper()}] {check['id']}: {check['message']}")
            if check.get("remedy"):
                print("  " + check["remedy"])
        if args.command == "doctor":
            print("NIMBUS SDK doctor: " + ("PASS" if ok else "FAIL"))
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
