#!/usr/bin/env python3
#J968_r34_005
#J971_r37_009
#J971_r37_016
#J973_r39_001
"""Cargo integration for both `cargo ... --target ...` and `nimbus-cargo ...`."""
import ast
import json
import os
from pathlib import Path
import re
import sys


TOML_STRING = r'"(?:[^"\\]|\\.)*"|\x27[^\x27]*\x27'


def string_value(token):
    return ast.literal_eval(token) if token.startswith('"') else token[1:-1]


def toml_text(path):
    """Read only the dependency syntax needed for fixed Git admissions (Python3.9)."""
    try:
        text = path.read_text()
    except OSError:
        return ""
    tokens = r'"""[\s\S]*?"""|\x27\x27\x27[\s\S]*?\x27\x27\x27|' + TOML_STRING + r'|#[^\n]*'
    return re.sub(tokens, lambda m: "" if m[0].startswith("#") else m[0], text)


def sections(text):
    pieces = re.split(r"(?m)^\s*(\[(?!\[)[^\n]+\])\s*$", text)
    return zip(pieces[1::2], pieces[2::2])


def dependency_bodies(text):
    for header, body in sections(text):
        table = header[1:-1].strip()
        if not re.search(r"(?:^|\.)(?:dev-|build-)?dependencies(?:\.|$)", table):
            continue
        if table.endswith("dependencies"):
            yield from re.findall(r"\{[^{}]*\}", body)
        else:
            yield body


def field(body, name):
    match = re.search(r"\b" + name + r"\s*=\s*(" + TOML_STRING + ")", body)
    return string_value(match[1]) if match else None


def workspace_members(root, pattern):
    """Expand one `members` entry. `"."` (uutils) names the root itself; pathlib refuses it as a glob."""
    parts = [part for part in pattern.split("/") if part not in ("", ".")]
    if not parts:
        return [root]
    if not any(char in pattern for char in "*?["):
        return [root.joinpath(*parts)]
    return root.glob("/".join(parts))


def consumer_manifests(cargo_args):
    manifest = None
    for index, arg in enumerate(cargo_args):
        if arg == "--manifest-path" and index + 1 < len(cargo_args):
            manifest = Path(cargo_args[index + 1]).resolve()
        elif arg.startswith("--manifest-path="):
            manifest = Path(arg.split("=", 1)[1]).resolve()
    if manifest is None:
        manifest = next((directory / "Cargo.toml" for directory in [Path.cwd(), *Path.cwd().parents]
                         if (directory / "Cargo.toml").is_file()), None)
    if manifest is None:
        return {}
    todo = [manifest]
    if not any(header == "[workspace]" for header, _ in sections(toml_text(manifest))):
        for directory in manifest.parent.parents:
            ancestor = directory / "Cargo.toml"
            if any(header == "[workspace]" for header, _ in sections(toml_text(ancestor))):
                todo.append(ancestor)
                break
    found = {}
    while todo:
        path = todo.pop().resolve()
        if path in found or not path.is_file():
            continue
        text = found[path] = toml_text(path)
        for body in dependency_bodies(text):
            relative = field(body, "path")
            if relative is not None:
                todo.append(path.parent / relative / "Cargo.toml")
        for header, body in sections(text):
            if header == "[package]":
                workspace = field(body, "workspace")
                if workspace is not None:
                    todo.append(path.parent / workspace / "Cargo.toml")
            if header == "[workspace]":
                for array in re.findall(r"(?ms)^\s*(?:members|default-members)\s*=\s*\[(.*?)\]", body):
                    for token in re.findall(TOML_STRING, array):
                        todo.extend(member / "Cargo.toml" for member in workspace_members(path.parent, string_value(token)))
    return found


def uses_git_admission(pin, manifests):
    for path, text in manifests.items():
        for body in dependency_bodies(text):
            if field(body, "git") in (pin["url"], pin["url"] + ".git") and field(body, "rev") == pin["rev"]:
                return True
        # Ignore [[patch.unused]] records left by previous SDKs. Only a package
        # actually resolved from the admitted source calls for this Git patch.
        lock = toml_text(path.parent / "Cargo.lock")
        for block in re.split(r"(?m)^\s*\[\[", lock)[1:]:
            if not block.startswith("package]]"):
                continue
            source = field(block, "source") or ""
            origin = source.split("?", 1)[0].split("#", 1)[0]
            if origin in ("git+" + pin["url"], "git+" + pin["url"] + ".git") and source.rsplit("#", 1)[-1] == pin["rev"]:
                return True
    return False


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
config = ["--config", f"target.{target}.linker=" + json.dumps(str(sdk / "libexec/nimbus-rust-link")),
          "--config", f"target.{target}.runner=" + json.dumps([str(sdk / "bin/nimbus-run")])]
manifests = consumer_manifests(cargo_args)
for index, pin in enumerate(json.loads((sdk / "ADMISSIONS.json").read_text())["crates"]):
    if pin["source"] != "registry" and not uses_git_admission(pin, manifests):
        continue
    source = "crates-io" if pin["source"] == "registry" else json.dumps(pin["url"])
    key = f"patch.{source}.nimbus{index}"
    config += ["--config", key + ".package=" + json.dumps(pin["name"]),
               "--config", key + ".path=" + json.dumps(str(sdk / pin["path"]))]
if "--offline" in cargo_args or "--frozen" in cargo_args:
    config += ["--config", 'source.crates-io.replace-with="nimbus-sdk-vendor"',
               "--config", "source.nimbus-sdk-vendor.directory=" + json.dumps(str(sdk / "vendor"))]
# Cargo's external clippy command does not forward global --config arguments.
# Put them after the subcommand and before the rustc argument separator.
skip = False
subcommand = None
for index, arg in enumerate(cargo_args):
    if skip:
        skip = False
    elif arg in ("--config", "--color", "-Z", "-C"):
        skip = True
    elif not arg.startswith("-"):
        subcommand = index
        break
if subcommand is not None and args[subcommand] == "clippy":
    args[subcommand + 1:subcommand + 1] = config
    config = []
os.execvpe("rustup", ["rustup", "run", "nightly-2026-06-22", "cargo", "-Zjson-target-spec", *config, *args], env)
