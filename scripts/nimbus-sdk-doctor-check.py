#!/usr/bin/env python3
#J973_r40_001
"""Exercise SDK diagnostics and, optionally, a relocated installed SDK."""

import argparse
import contextlib
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[1]
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("nimbus_sdk", ROOT / "toolchain/sdk/sdk.py")
sdk_tool = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sdk_tool)


class FakeHost:
    def __init__(self, prefix):
        self.prefix = prefix
        self.queries = []
        self.macos = "27.0.0"
        self.absent = set()
        self.responses = {}

    def system(self):
        return "Darwin"

    def machine(self):
        return "arm64"

    def which(self, name):
        # Optional build systems are absent by default; they must not fail the base.
        return str(self.prefix / "bin" / name) if name in {"rustup", "qemu-system-aarch64"} - self.absent else None

    def run(self, command):
        args = tuple(map(str, command))
        self.queries.append(args)
        name = Path(args[0]).name
        if name in self.responses:
            response = self.responses[name]
            if isinstance(response, Exception):
                raise response
            return response
        if name == "sw_vers":
            return self.macos
        if name.startswith("clang"):
            return "Homebrew clang version 22.1.8"
        if name.startswith("llvm-"):
            return "LLVM version 22.1.8"
        if name == "ld.lld":
            return "Homebrew LLD 22.1.8 (compatible with GNU linkers)"
        if name == "rustup":
            return ("rustc 1.98.0-nightly (91fe22da8 2026-06-21)"
                    if args[-2] == "rustc" else "cargo 1.98.0-nightly")
        if name == "qemu-system-aarch64":
            return "QEMU emulator version 11.1.3"
        raise AssertionError("unexpected host query: " + repr(args))


class DoctorTests(unittest.TestCase):
    def fixture(self):
        temp = tempfile.TemporaryDirectory(prefix="nimbus-doctor-test-")
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        sdk = root / "SDK with spaces"
        # A small complete inventory lets failures exercise real file and symlink operations.
        files = ["env.sh", "targets/aarch64-unknown-kumo.json", "bin/nimbus-cc", "bin/nimbus-c++",
                 "bin/nimbus-cargo", "bin/nimbus-run", "libexec/nimbus-rustc",
                 "libexec/nimbus-rust-link", "libexec/nimbus-runner.elf", "ADMISSIONS.json",
                 "relibc/lib/crt0.o", "relibc/lib/libc.a", "relibc/lib/libc++.a",
                 "relibc/lib/libc++abi.a", "relibc/lib/libunwind.a", "relibc/link.ld",
                 "relibc/eh-sections.ld", "sysroot/lib/rustlib/aarch64-unknown-kumo/lib/libstd-fixture.rlib",
                 "boot/EFI/BOOT/BOOTAA64.EFI", "boot/EFI/KUMO/kernel/kumo-kernel.elf",
                 "boot/EFI/KUMO/initrd.img", "boot/EFI/KUMO/nijigumo.conf"]
        entries = {}
        for relative in files:
            path = sdk / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes((relative + "\n").encode())
            mode = 0o755 if relative.startswith("bin/") else 0o644
            path.chmod(mode)
            entries[relative] = {"size": path.stat().st_size, "sha256": sdk_tool.sha256(path), "mode": f"{mode:o}"}
        (sdk / "bin/kumo-cc").symlink_to("nimbus-cc")
        entries["bin/kumo-cc"] = {"symlink": "nimbus-cc"}
        manifest = {"schema": 1, "name": "nimbus-sdk-0.1.0+abi5-macos-arm64", "version": "0.1.0+abi5",
                    "abi": 5, "os_image": {"abi": 5}, "host": "macos-arm64", "target": "aarch64-unknown-kumo",
                    "host_requirements": {"minimum_macos": "27.0"},
                    "toolchain": {"rust": "nightly-2026-06-22", "rustc": "rustc 1.98.0-nightly (91fe22da8 2026-06-21)"},
                    "files": entries}
        (sdk / "NIMBUS-SDK.json").write_text(json.dumps(manifest))
        prefix = root / "qemu"
        for name in ("edk2-aarch64-code.fd", "edk2-arm-vars.fd"):
            path = prefix / "share/qemu" / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.touch()
        return sdk, manifest, FakeHost(prefix)

    def invoke(self, sdk, host, *args):
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            status = sdk_tool.main([*args, "--json"], sdk=sdk, host=host)
        report = json.loads(output.getvalue())
        return status, report, {item["id"]: item for item in report["checks"]}

    def test_healthy_minimal_host_and_no_writes(self):
        sdk, _, host = self.fixture()
        before = snapshot(sdk)
        status, report, checks = self.invoke(sdk, host, "doctor")
        self.assertEqual(status, 0)
        self.assertTrue(report["ok"])
        self.assertEqual(checks["optional.meson"]["status"], "warn")
        self.assertEqual(before, snapshot(sdk))
        self.assertTrue(all("--version" in query or "-productVersion" in query for query in host.queries))
        self.assertFalse(any("rust-src" in arg or arg == "install" for query in host.queries for arg in query))

    def test_c_profile_does_not_require_rust_or_qemu(self):
        sdk, _, host = self.fixture()
        host.absent.update({"rustup", "qemu-system-aarch64"})
        status, _, checks = self.invoke(sdk, host, "doctor", "--components", "c")
        self.assertEqual(status, 0)
        self.assertNotIn("tool.rustup", checks)
        self.assertNotIn("tool.qemu", checks)

    def test_rust_toolchain_failure_has_install_command_without_installing(self):
        sdk, _, host = self.fixture()
        host.responses["rustup"] = ValueError("toolchain is not installed")
        status, _, checks = self.invoke(sdk, host, "doctor", "--components", "rust")
        self.assertEqual(status, 1)
        self.assertIn("rustup toolchain install nightly-2026-06-22 --profile minimal", checks["tool.rustc"]["remedy"])
        self.assertFalse(any("install" in query for query in host.queries))

    def test_optional_old_meson_does_not_fail_the_compiler_profile(self):
        sdk, _, host = self.fixture()
        original = host.which
        host.which = lambda name: str(host.prefix / "bin/meson") if name == "meson" else original(name)
        host.responses["meson"] = "1.2.0"
        status, _, checks = self.invoke(sdk, host, "doctor", "--components", "c")
        self.assertEqual(status, 0)
        self.assertEqual(checks["optional.meson"]["status"], "warn")

    def test_old_python_is_a_readable_json_error(self):
        sdk, _, host = self.fixture()
        with patch.object(sys, "version_info", (3, 8, 0)):
            status, _, checks = self.invoke(sdk, host, "doctor")
        self.assertEqual(status, 1)
        self.assertEqual(checks["host.python"]["status"], "fail")
        self.assertEqual(host.queries, [])

    def test_wrong_llvm_and_older_macos_are_both_reported(self):
        sdk, _, host = self.fixture()
        host.responses["clang"] = "clang version 23.1.0"
        host.macos = "26.9"
        status, _, checks = self.invoke(sdk, host, "doctor", "--components", "c")
        self.assertEqual(status, 1)
        self.assertEqual(checks["tool.clang"]["status"], "fail")
        self.assertEqual(checks["host.macos"]["status"], "fail")
        self.assertEqual(checks["tool.ld.lld"]["status"], "pass")

    def test_inventory_damage_is_detected(self):
        mutations = {
            "content": lambda sdk: (sdk / "relibc/lib/libc.a").write_bytes(b"damaged"),
            "missing": lambda sdk: (sdk / "relibc/lib/crt0.o").unlink(),
            "mode": lambda sdk: (sdk / "bin/nimbus-cc").chmod(0o644),
            "symlink": lambda sdk: ((sdk / "bin/kumo-cc").unlink(), (sdk / "bin/kumo-cc").symlink_to("missing")),
        }
        for name, mutate in mutations.items():
            with self.subTest(name=name):
                sdk, _, host = self.fixture()
                mutate(sdk)
                status, _, checks = self.invoke(sdk, host, "doctor")
                self.assertEqual(status, 1)
                self.assertEqual(checks["bundle.integrity"]["status"], "fail")

    def test_parent_symlink_cannot_hide_an_external_file(self):
        sdk, _, host = self.fixture()
        shutil.move(str(sdk / "relibc"), str(sdk.parent / "outside"))
        (sdk / "relibc").symlink_to(sdk.parent / "outside", target_is_directory=True)
        status, _, checks = self.invoke(sdk, host, "doctor")
        self.assertEqual(status, 1)
        self.assertIn("outside the SDK", checks["bundle.integrity"]["message"])

    def test_bad_manifest_produces_json_failure(self):
        for content in ("{", "[]", '{"schema": 99}'):
            with self.subTest(content=content):
                sdk, _, host = self.fixture()
                (sdk / "NIMBUS-SDK.json").write_text(content)
                status, report, checks = self.invoke(sdk, host, "info")
                self.assertEqual(status, 1)
                self.assertFalse(report["ok"])
                self.assertIn("bundle.manifest", checks)
                self.assertEqual(host.queries, [])

    def test_abi_disagreement_is_not_a_healthy_installation(self):
        sdk, manifest, host = self.fixture()
        manifest["os_image"]["abi"] = 4
        (sdk / "NIMBUS-SDK.json").write_text(json.dumps(manifest))
        status, _, checks = self.invoke(sdk, host, "doctor")
        self.assertEqual(status, 1)
        self.assertIn("ABI disagree", checks["bundle.manifest"]["message"])

    def test_runner_profile_and_firmware_override(self):
        sdk, _, host = self.fixture()
        host.absent.add("rustup")
        firmware = host.prefix / "elsewhere"
        firmware.mkdir()
        with patch.dict(os.environ, {"KUMO_QEMU_FIRMWARE": str(firmware)}):
            status, _, checks = self.invoke(sdk, host, "doctor", "--components", "runner")
            self.assertEqual(status, 1)
            self.assertEqual(checks["runner.firmware"]["status"], "fail")
            for name in ("edk2-aarch64-code.fd", "edk2-arm-vars.fd"):
                (firmware / name).touch()
            status, _, checks = self.invoke(sdk, host, "doctor", "--components", "runner")
        self.assertEqual(status, 0)
        self.assertNotIn("tool.clang", checks)

    def test_missing_inventory_entries_cannot_hide_missing_component(self):
        sdk, manifest, host = self.fixture()
        del manifest["files"]["relibc/lib/libc.a"]
        (sdk / "NIMBUS-SDK.json").write_text(json.dumps(manifest))
        status, _, checks = self.invoke(sdk, host, "doctor", "--components", "c")
        self.assertEqual(status, 1)
        self.assertEqual(checks["bundle.integrity"]["status"], "pass")
        self.assertEqual(checks["bundle.layout"]["status"], "fail")


def snapshot(root):
    return {str(path.relative_to(root)): (os.readlink(path) if path.is_symlink()
            else (path.stat().st_mode, hashlib.sha256(path.read_bytes()).hexdigest()))
            for path in root.rglob("*") if path.is_symlink() or path.is_file()}


def installed_proof(sdk, out):
    with tempfile.TemporaryDirectory(prefix="nimbus SDK doctor ", dir="/private/tmp") as directory:
        relocated = Path(directory) / sdk.name
        shutil.copytree(sdk, relocated, symlinks=True)
        before = snapshot(relocated)
        for label, command in [("info", ["nimbus-sdk", "info", "--json"]),
                               ("doctor", ["nimbus-sdk", "doctor", "--json"]),
                               ("alias", ["kumo-sdk", "info", "--json"])]:
            result = subprocess.run([str(relocated / "bin" / command[0]), *command[1:]],
                                    cwd=directory, capture_output=True, text=True, timeout=120)
            (out / f"{label}.json").write_text(result.stdout)
            (out / f"{label}.stderr").write_text(result.stderr)
            report = json.loads(result.stdout)
            assert result.returncode == 0 and report["ok"], (label, result.stderr, result.stdout)
            assert report["sdk"]["sdk_root"] == str(relocated)
        assert snapshot(relocated) == before, "diagnostics changed the installed SDK"
        (relocated / "relibc/lib/libc.a").write_bytes(b"deliberately corrupted archive\n")
        result = subprocess.run([str(relocated / "bin/nimbus-sdk"), "doctor", "--components", "c", "--json"],
                                cwd=directory, capture_output=True, text=True, timeout=120)
        (out / "corrupt.json").write_text(result.stdout)
        report = json.loads(result.stdout)
        assert result.returncode == 1 and not report["ok"]
        assert any(check["id"] == "bundle.integrity" and check["status"] == "fail" for check in report["checks"])
        print("Installed SDK: relocation, aliases, real host checks, no writes and corruption refusal pass.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True, help="new evidence directory")
    parser.add_argument("--sdk", type=Path, help="also check a relocated copy of this installed SDK")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=False)
    with (args.out / "unit-tests.log").open("w") as log:
        result = unittest.TextTestRunner(stream=log, verbosity=2).run(unittest.defaultTestLoader.loadTestsFromTestCase(DoctorTests))
    (args.out / "result.json").write_text(json.dumps({"tests": result.testsRun, "passed": result.wasSuccessful()}, indent=2) + "\n")
    if not result.wasSuccessful():
        sys.exit((args.out / "unit-tests.log").read_text())
    if args.sdk:
        installed_proof(args.sdk.resolve(), args.out)
    print(f"NIMBUS SDK4a DOCTOR CHECK OK ({result.testsRun} cases)")


if __name__ == "__main__":
    main()
