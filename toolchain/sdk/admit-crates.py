#!/usr/bin/env python3
#J971_r37_009
#J973_r39_001
"""Package the fixed, checksum-pinned Linux/KUMO admissions; never alter consumers."""
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tomllib
import urllib.request

root, sdk = map(Path, sys.argv[1:])
policy = json.loads((root / "toolchain/sdk/admissions.json").read_text())
cache = root / "target/sdk-admissions"
cache.mkdir(parents=True, exist_ok=True)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def unpack(data, destination):
    destination.mkdir(parents=True, exist_ok=True)
    with tarfile.open(fileobj=io.BytesIO(data)) as archive:
        archive.extractall(destination, filter="data")


result = []
for pin in policy["crates"]:
    name, version = pin["name"], pin["version"]
    directory = pin.get("directory", f"{name}-{version}")
    destination = sdk / "crates" / ("libc" if name == "libc" else directory)
    if destination.exists():
        shutil.rmtree(destination)
    if pin["source"] == "registry":
        filename = f"{name}-{version}.crate"
        archive = cache / filename
        if not archive.exists():
            cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
            candidates = sorted((cargo_home / "registry/cache").glob("*/" + filename))
            data = next((p.read_bytes() for p in candidates
                         if sha(p.read_bytes()) == pin["sha256"]), None)
            if data is None:
                data = urllib.request.urlopen(
                    f"https://static.crates.io/crates/{name}/{filename}", timeout=60).read()
            if sha(data) != pin["sha256"]:
                sys.exit(f"admissions: source checksum mismatch: {filename}")
            archive.write_bytes(data)
        data = archive.read_bytes()
        if sha(data) != pin["sha256"]:
            sys.exit(f"admissions: cached source checksum mismatch: {filename}")
        raw = cache / directory
        if raw.exists():
            shutil.rmtree(raw)
        unpack(data, cache)
        files = {p.relative_to(raw).as_posix(): sha(p.read_bytes())
                 for p in sorted(raw.rglob("*")) if p.is_file()}
        (raw / ".cargo-checksum.json").write_text(
            json.dumps({"files": files, "package": pin["sha256"]}, sort_keys=True) + "\n")
        # Also ship the older getrandom pin even though Cargo cannot resolve both
        # semver-compatible exact versions in the registry fixture's one graph. — KESTREL
        vendor = sdk / "vendor" / directory
        if not vendor.exists():
            shutil.copytree(raw, vendor)
        shutil.copytree(raw, destination)
    else:
        git = cache / (directory + ".git")
        if not git.exists():
            subprocess.run(["git", "init", "--bare", str(git)], check=True, capture_output=True)
        command = ["git", "--git-dir", str(git)]
        if subprocess.run([*command, "cat-file", "-e", pin["rev"] + "^{commit}"],
                          capture_output=True).returncode:
            subprocess.run([*command, "fetch", "--depth=1", pin["url"], pin["rev"]], check=True)
        revision = subprocess.check_output([*command, "rev-parse", pin["rev"]], text=True).strip()
        assert revision == pin["rev"]
        unpack(subprocess.check_output([*command, "archive", revision]), destination)
    package = tomllib.loads((destination / "Cargo.toml").read_text())["package"]
    assert (package["name"], package["version"]) == (name, version)
    changes = {}
    # Include build.rs and Cargo target tables, not only src/*.rs. The same
    # replacement inside not(...) retains the original Linux exclusion. — KESTREL
    for path in sorted(destination.rglob("*")):
        if not path.is_file() or (path.suffix != ".rs" and path.name != "Cargo.toml"):
            continue
        before = path.read_text()
        after = before.replace('target_os = "linux"',
                               'any(target_os = "linux", target_os = "kumo")')
        if name == "rustix" and path == destination / "build.rs":
            # Its Linux API groups are runtime build-script decisions, not cfgs.
            # Keep the selected backend on libc through rustix_use_libc. — KESTREL
            anchor = 'let os = var("CARGO_CFG_TARGET_OS").unwrap();'
            assert after.count(anchor) == 1
            after = after.replace(anchor, anchor + '\n    let os = if os == "kumo" { "linux".to_owned() } else { os };')
        if name == "getrandom" and version.startswith("0.2.") and path == destination / "src/lib.rs":
            # 0.2's Linux arm calls libc::syscall(SYS_getrandom), which relibc does not
            # export. KUMO joins the getrandom(2) libc-function arm, selected first. — TEAL
            anchor = '        target_os = "hurd",\n'
            assert after.count(anchor) == 1
            after = after.replace(anchor, anchor + '        target_os = "kumo",\n')
        if after != before:
            path.write_text(after)
            changes[path.relative_to(destination).as_posix()] = {
                "before": sha(before.encode()), "after": sha(after.encode())}
    checksum = destination / ".cargo-checksum.json"
    if checksum.exists():
        data = json.loads(checksum.read_text())
        data["files"] = {name: sha((destination / name).read_bytes()) for name in data["files"]}
        checksum.write_text(json.dumps(data, sort_keys=True) + "\n")
    result.append({**pin, "path": destination.relative_to(sdk).as_posix(), "changes": changes})
    print(f"admissions: {directory}: {len(changes)} files")
(sdk / "ADMISSIONS.json").write_text(json.dumps({**policy, "crates": result}, indent=2,
                                               sort_keys=True) + "\n")
