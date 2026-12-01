#!/usr/bin/env python3
#J968_r34_005
#J971_r37_009
"""Cargo integration for both `cargo ... --target ...` and `nimbus-cargo ...`."""
import json
import os
from pathlib import Path
import sys

sdk = Path(__file__).resolve().parent.parent
command_name, *args = sys.argv[1:]
target = "aarch64-unknown-kumo"
if args and args[0].startswith("+"):
    if args.pop(0) != "+nightly-2026-06-22":
        sys.exit("nimbus-cargo: this SDK requires nightly-2026-06-22")
at = args.index("--") if "--" in args else len(args)
cargo_args = args[:at]
if command_name != "cargo" and not any(a == "--target" or a.startswith("--target=") for a in cargo_args):
    if any(a in ("build", "check", "run", "test", "bench", "rustc", "doc", "clippy") for a in cargo_args):
        # Put options before `--`, which separates the program's arguments for `cargo run`.
        args[at:at] = ["--target", target]
env = os.environ.copy()
env["RUSTUP_TOOLCHAIN"] = "nightly-2026-06-22"
env["RUST_TARGET_PATH"] = str(sdk / "targets")
env["RUSTC_WRAPPER"] = str(sdk / "libexec/nimbus-rustc")
env["KUMO_GLUE"] = str(sdk / "sysroot/share/kumo/glue.rs")  # one-version source compatibility
# std ships native objects without LLVM bitcode (PLAN/028 D7b). The rustc wrapper
# also enforces this for custom profiles and explicit cargo rustc options. — KESTREL
env["CARGO_PROFILE_RELEASE_LTO"] = "off"
config = ["--config", f"target.{target}.linker=" + json.dumps(str(sdk / "libexec/nimbus-rust-link")),
          "--config", f"target.{target}.runner=" + json.dumps([str(sdk / "bin/nimbus-run")])]
for index, pin in enumerate(json.loads((sdk / "ADMISSIONS.json").read_text())["crates"]):
    source = "crates-io" if pin["source"] == "registry" else json.dumps(pin["url"])
    key = f"patch.{source}.nimbus{index}"
    config += ["--config", key + ".package=" + json.dumps(pin["name"]),
               "--config", key + ".path=" + json.dumps(str(sdk / pin["path"]))]
if "--offline" in cargo_args or "--frozen" in cargo_args:
    config += ["--config", 'source.crates-io.replace-with="nimbus-sdk-vendor"',
               "--config", "source.nimbus-sdk-vendor.directory=" + json.dumps(str(sdk / "vendor"))]
os.execvpe("rustup", ["rustup", "run", "nightly-2026-06-22", "cargo", "-Zjson-target-spec",
                      *config, *args], env)
