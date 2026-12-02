#!/usr/bin/env python3
#J971_r37_016
"""Check source-aware Git admissions, locked consumers and clippy forwarding."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--sdk", type=Path, required=True)
    p.add_argument("--out", type=Path, required=True)
    a = p.parse_args()
    sdk, out = a.sdk.resolve(), a.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    work = Path(tempfile.mkdtemp(prefix="nimbus-cargo-check-"))
    (out / "work.txt").write_text(str(work) + "\n")
    pin = next(pin for pin in json.loads((sdk / "ADMISSIONS.json").read_text())["crates"] if pin["source"] == "git")
    git_path = str(sdk / pin["path"])
    git_body = 'git=' + json.dumps(pin["url"]) + ',rev=' + json.dumps(pin["rev"])

    class Captured(Exception):
        pass

    def capture(args, cwd):
        previous = os.getcwd(), sys.argv, os.execvpe
        result = {}

        def intercepted(file, argv, env):
            result.update(argv=argv, env=env)
            raise Captured()

        try:
            os.chdir(cwd)
            sys.argv = [str(sdk / "libexec/nimbus-cargo"), "nimbus-cargo", *args]
            os.execvpe = intercepted
            try:
                runpy.run_path(str(sdk / "libexec/nimbus-cargo"), run_name="__main__")
            except Captured:
                return result["argv"]
            raise AssertionError("wrapper did not execute Cargo")
        finally:
            os.chdir(previous[0])
            sys.argv, os.execvpe = previous[1:]

    topology = work / "topology"
    topology.mkdir()
    manifest = topology / "Cargo.toml"
    manifest.write_text('[package]\nname="topology"\nversion="0.0.0"\n[dependencies]\n# nix={' + git_body + '}\n')
    assert git_path not in " ".join(capture(["build"], topology))
    lock = topology / "Cargo.lock"
    git_source = "git+" + pin["url"] + "?rev=" + pin["rev"] + "#" + pin["rev"]
    lock.write_text('[[patch.unused]]\nname="nix"\nsource=' + json.dumps(git_source) + '\n')
    assert git_path not in " ".join(capture(["build"], topology))
    lock.write_text('[[package]]\nname="nix"\nsource=' + json.dumps(git_source) + '\n')
    assert git_path in " ".join(capture(["build"], topology))
    lock.unlink()
    manifest.write_text('[workspace]\nmembers=["member"]\n[workspace.dependencies]\nnix={' + git_body + '}\n')
    member = topology / "member"
    member.mkdir()
    (member / "Cargo.toml").write_text('[package]\nname="member"\nversion="0.0.0"\n[dependencies]\nnix={workspace=true}\n')
    assert git_path in " ".join(capture(["build", "--manifest-path=" + str(member / "Cargo.toml")], work))
    dependency = work / "outside"
    dependency.mkdir()
    (dependency / "Cargo.toml").write_text('[package]\nname="outside"\nversion="0.0.0"\n[dependencies.alias]\npackage="nix"\n' + git_body.replace(",", "\n") + '\n')
    manifest.write_text('[package]\nname="topology"\nversion="0.0.0"\n[dependencies]\noutside={path="../outside"}\n')
    assert git_path in " ".join(capture(["build", "--manifest-path", str(manifest)], work))
    argv = capture(["-q", "clippy", "--offline", "--", "-Dwarnings"], topology)
    configs = [index for index, arg in enumerate(argv) if arg == "--config"]
    assert configs and all(argv.index("clippy") < index < argv.index("--") for index in configs)
    argv = capture(["run", "--package", "clippy"], topology)
    assert argv.index("--config") < argv.index("run", argv.index("cargo") + 1)
    (out / "topology.json").write_text(json.dumps({"passed": True, "checks": 7}, indent=2) + "\n")

    env = os.environ.copy()
    env["CARGO_HOME"] = str(work / "cargo-home")
    env["CARGO_TARGET_DIR"] = str(out / "target")
    for key in ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "CARGO_PROFILE_RELEASE_LTO"]:
        env.pop(key, None)

    def run(label, args, cwd, extra_env=None, metadata=False):
        command = [str(sdk / "bin/nimbus-cargo"), *args]
        (out / (label + "-argv.json")).write_text(json.dumps(command, indent=2) + "\n")
        with (out / (label + ".log")).open("w") as log:
            result = subprocess.run(command, cwd=cwd, env=extra_env or env,
                                    stdout=subprocess.PIPE if metadata else log,
                                    stderr=log if metadata else subprocess.STDOUT, text=True)
        if metadata:
            (out / (label + ".json")).write_text(result.stdout)
        assert result.returncode == 0, label

    project = work / "registry"
    shutil.copytree(sdk / "examples/hello-deps", project, ignore=shutil.ignore_patterns("target", "Cargo.lock"))
    run("registry-lock", ["generate-lockfile", "--offline"], project)
    lock = project / "Cargo.lock"
    expected = hashlib.sha256(lock.read_bytes()).hexdigest()
    for index in range(8):
        run("registry-locked-" + str(index), ["build", "--release", "--locked", "--offline"], project)
        assert hashlib.sha256(lock.read_bytes()).hexdigest() == expected
    run("registry-clippy", ["clippy", "--release", "--locked", "--offline", "--", "-Dwarnings"], project)
    assert hashlib.sha256(lock.read_bytes()).hexdigest() == expected
    if Path("/usr/bin/python3").is_file():
        compatible = env.copy()
        compatible["PATH"] = "/usr/bin:" + compatible["PATH"]
        run("system-python-locked", ["metadata", "--locked", "--offline", "--format-version=1"], project, compatible)
        assert hashlib.sha256(lock.read_bytes()).hexdigest() == expected
    project = work / "git"
    (project / "src").mkdir(parents=True)
    (project / "src/main.rs").write_text('fn main(){assert!(nix::unistd::getpid().as_raw()>0);}\n')
    (project / "Cargo.toml").write_text('[package]\nname="git-admission-check"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nnix={' + git_body + ',features=["process"]}\n')
    run("git-build", ["build", "--release"], project)
    expected_git = hashlib.sha256((project / "Cargo.lock").read_bytes()).hexdigest()
    run("git-locked", ["build", "--release", "--locked", "--offline"], project)
    run("git-clippy", ["clippy", "--release", "--locked", "--offline", "--", "-Dwarnings"], project)
    assert hashlib.sha256((project / "Cargo.lock").read_bytes()).hexdigest() == expected_git
    run("git-metadata", ["metadata", "--locked", "--offline", "--format-version=1"], project, metadata=True)
    packages = json.loads((out / "git-metadata.json").read_text())["packages"]
    admitted = next(package for package in packages if package["name"] == "nix")
    assert Path(admitted["manifest_path"]).parent == sdk / pin["path"]
    (out / "result.json").write_text(json.dumps({"passed": True, "registry_locked_runs": 8,
        "registry_lock_sha256": expected, "git_lock_sha256": expected_git}, indent=2) + "\n")
    print("SDK CARGO SOURCE ADMISSIONS, LOCKED AND CLIPPY OK")


if __name__ == "__main__":
    main()
