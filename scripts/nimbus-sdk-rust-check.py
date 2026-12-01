#!/usr/bin/env python3
#J968_r34_005
#J971_r37_009
"""T4-T7: plain Cargo, host proc macros, admitted libc, online/offline and QEMU."""
import argparse
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sdk", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="nimbus-rust-"))
    sdk = work / "SDK relocated"
    shutil.copytree(args.sdk.resolve(), sdk, symlinks=True)
    (out / "work.txt").write_text(str(work) + "\n")
    print(f"nimbus-sdk-rust-check: {work}", flush=True)
    env = os.environ.copy()
    # Exercise user flags without losing the sysroot/link contract or contaminating host crates.
    env["RUSTFLAGS"] = "--cfg=sdk_user_flags --check-cfg=cfg(sdk_user_flags) -Cdebuginfo=0"
    env.pop("CARGO_ENCODED_RUSTFLAGS", None)
    for name in ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "RUSTUP_TOOLCHAIN", "RUST_TARGET_PATH"):
        env.pop(name, None)

    def run(label, command, cwd, extra=None):
        current_env = dict(env, **(extra or {}))
        result = subprocess.run(list(map(str, command)), cwd=cwd, env=current_env,
                                capture_output=True, text=True)
        (out / (label + ".log")).write_text(shlex.join(list(map(str, command))) + "\n" +
                                           result.stdout + "\nSTDERR:\n" + result.stderr)
        if result.returncode:
            raise RuntimeError(f"{label}: exit {result.returncode}; see {out / (label + '.log')}")
        print(f"  OK {label}", flush=True)
        return result.stdout

    # The shell must discover ordinary `cargo` from a sourced, relocated SDK.
    def cargo(label, arguments, cwd, extra, wrapper=False, shell="/bin/bash"):
        script = '. "$1/env.sh"; shift; exec ' + ("nimbus-cargo" if wrapper else "cargo") + ' "$@"'
        flags = ["--noprofile", "--norc"] if shell == "/bin/bash" else ["-f"]
        return run(label, [shell, *flags, "-c", script, "sdk-check", sdk, *arguments], cwd, extra)

    for mode in ("online", "offline"):
        project = work / (mode + " project")
        shutil.copytree(sdk / "examples/hello-deps", project)
        source = project / "src/main.rs"
        text = source.read_text()
        assert "#![feature" not in text and "include!" not in text
        source.write_text(text + '\n#[cfg(not(sdk_user_flags))]\ncompile_error!("SDK lost user RUSTFLAGS");\n')
        cargo_home = work / (mode + " empty cargo home")
        target_dir = work / (mode + " target")
        cargo_home.mkdir()
        extra = {"CARGO_HOME": str(cargo_home), "CARGO_TARGET_DIR": str(target_dir)}
        flags = ["--offline"] if mode == "offline" else []
        cargo(mode + "-plain-build", ["build", "--target", "aarch64-unknown-kumo", "--locked", "-vv", *flags],
              project, extra, shell="/bin/zsh" if mode == "offline" else "/bin/bash")
        metadata = json.loads(cargo(mode + "-metadata", ["metadata", "--format-version=1", "--locked", *flags],
                                    project, extra))
        libc = [p for p in metadata["packages"] if p["name"] == "libc"]
        assert len(libc) == 1 and libc[0]["version"] == "0.2.191"
        assert Path(libc[0]["manifest_path"]).resolve() == (sdk / "crates/libc/Cargo.toml").resolve()
        macro = list((target_dir / "debug/deps").glob("libserde_derive-*.dylib"))
        assert len(macro) == 1 and macro[0].read_bytes()[:4] in (b"\xcf\xfa\xed\xfe", b"\xca\xfe\xba\xbe")
        binary = target_dir / "aarch64-unknown-kumo/debug/hello-deps"
        assert binary.read_bytes()[:6] == b"\x7fELF\x02\x01"
        transcript = run(mode + "-qemu", [sdk / "bin/nimbus-run", "--fs", binary], project, extra)
        for marker in ("serde derive + JSON", "file write/read/remove", "Command child status 42",
                       "thread + sleep", "admitted libc write", "all checks"):
            assert f"hello-deps: {marker} -> OK" in transcript, marker
        assert "TOWER" not in transcript
        if mode == "offline":
            assert not list((cargo_home / "registry").rglob("*.crate")), "offline build populated a registry cache"
            for package in metadata["packages"]:
                if (package.get("source") or "").startswith("registry+"):
                    assert Path(package["manifest_path"]).resolve().is_relative_to((sdk / "vendor").resolve())
            cargo("wrapper-build", ["build", "--offline", "--release", "--locked"], project, extra, wrapper=True)

    # Host code still uses the host sysroot after sourcing the SDK.
    host = work / "host project"
    (host / "src").mkdir(parents=True)
    (host / "Cargo.toml").write_text('[package]\nname="host-check"\nversion="0.1.0"\nedition="2024"\n[workspace]\n')
    (host / "src/main.rs").write_text('fn main() { println!("host-check -> OK"); }\n')
    extra = {"CARGO_HOME": str(work / "host cargo home"), "CARGO_TARGET_DIR": str(work / "host target")}
    assert "host-check -> OK" in cargo("host-run", ["run", "--offline", "--target", "aarch64-apple-darwin"], host, extra)

    legacy = work / "legacy project"
    (legacy / "src").mkdir(parents=True)
    (legacy / "Cargo.toml").write_text('[package]\nname="legacy-check"\nversion="0.1.0"\nedition="2024"\n'
        '[workspace]\n[dependencies]\n'
        'kumo-abi={path=' + json.dumps(str(sdk / "crates/kumo-abi")) + '}\n'
        'kumo-rt={path=' + json.dumps(str(sdk / "crates/kumo-rt")) + ',default-features=false}\n')
    (legacy / "src/main.rs").write_text('include!(env!("KUMO_GLUE"));\n'
                                         'fn main() { println!("legacy-check -> OK"); }\n')
    extra = {"CARGO_HOME": str(work / "legacy cargo home"), "CARGO_TARGET_DIR": str(work / "legacy target")}
    cargo("legacy-build", ["build", "--release", "--offline"], legacy, extra, wrapper=True)
    transcript = run("legacy-qemu", [sdk / "bin/nimbus-run",
        work / "legacy target/aarch64-unknown-kumo/release/legacy-check"], legacy, extra)
    assert "legacy-check -> OK" in transcript and "TOWER" not in transcript
    print("NIMBUS-SDK RUST OK: plain main + named target, user RUSTFLAGS, host proc macros, "
          "libc patch, fresh online/offline Cargo homes, serde/fs/Command/thread/sleep on QEMU", flush=True)


if __name__ == "__main__":
    main()
