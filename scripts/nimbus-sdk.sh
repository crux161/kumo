#!/bin/sh
#J968_r34_005
#J968_r34_007
#J969_r35_001
#J970_r36_001
#J971_r37_009
# PLAN/027 SDK1: build the NIMBUS SDK bundle for macOS on Apple Silicon (N9). The SH1 assembly
# (scripts/kumo-sdk.sh) fills a staging tree named for the release; this driver stamps it with
# NIMBUS-SDK.json (every file's sha256, the input pins, the toolchain) and packs a reproducible
# archive: sorted entries, uid/gid 0, no owner names, normalized modes, one fixed mtime.
#
#     scripts/nimbus-sdk.sh [--check-repro]
#
# Output (build/nimbus-sdk by default, NIMBUS_SDK_OUT overrides):
#     nimbus-sdk-<VERSION>-macos-arm64.tar.xz           the bundle (N1: a tarball first)
#     nimbus-sdk-<VERSION>-macos-arm64.NIMBUS-SDK.json  its manifest, also inside the bundle
#     nimbus-sdk-<VERSION>-macos-arm64.tar.xz.sha256
# VERSION is SemVer with the ABI as build metadata (N4), e.g. 0.1.0+abi4.
#
# --check-repro builds twice from empty target/sysroot/image directories at fixed source
# paths, restores the original caches, compares complete manifests and lists differences.
set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${NIMBUS_SDK_OUT:-$ROOT/build/nimbus-sdk}"
SDK_VERSION="0.1.0"
HOST="macos-arm64"
REPRO=0
[ "${1:-}" = "--check-repro" ] && REPRO=1

fail() { printf 'nimbus-sdk: %s\n' "$1" >&2; exit 1; }

[ "$(uname -s)-$(uname -m)" = "Darwin-arm64" ] || fail "the SDK host is macOS on Apple Silicon (N9)"
# SDK2: xz, because macOS /usr/bin/tar (libarchive with liblzma, no libzstd) unpacks it with
# no extra tool; a .tar.zst needs a zstd binary the stranger does not have.
command -v xz >/dev/null 2>&1 || fail "xz is required (brew install xz)"
abi="$(sed -n 's/^pub const ABI_VERSION: u32 = \([0-9][0-9]*\);$/\1/p' "$ROOT/lib/kumo-abi/src/lib.rs")"
[ -n "$abi" ] || fail "cannot read ABI_VERSION from lib/kumo-abi/src/lib.rs"
VERSION="$SDK_VERSION+abi$abi"
NAME="nimbus-sdk-$VERSION-$HOST"
# One timestamp for everything the bundle records: the source commit's, unless the caller pins it.
SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(git -C "$ROOT" log -1 --format=%ct HEAD)}"
export SOURCE_DATE_EPOCH
# N2: the build and consumer drivers use the same versioned kegs. Avoid an activated
# SDK's cargo shim and target compiler variables leaking back into SDK production.
RUSTUP_BIN="$(dirname "$(command -v rustup)")"
PATH="/opt/homebrew/opt/llvm@22/bin:/opt/homebrew/opt/lld@22/bin:$RUSTUP_BIN:$PATH"
export PATH
unset RUSTUP_TOOLCHAIN RUSTC_WRAPPER RUSTC_WORKSPACE_WRAPPER RUST_TARGET_PATH KUMO_GLUE RUSTFLAGS CARGO_ENCODED_RUSTFLAGS
export CC_aarch64_unknown_kumo=/opt/homebrew/opt/llvm@22/bin/clang
export CXX_aarch64_unknown_kumo=/opt/homebrew/opt/llvm@22/bin/clang++
export AR_aarch64_unknown_kumo=/opt/homebrew/opt/llvm@22/bin/llvm-ar
export RANLIB_aarch64_unknown_kumo=/opt/homebrew/opt/llvm@22/bin/llvm-ranlib
export LD_aarch64_unknown_kumo=/opt/homebrew/opt/lld@22/bin/ld.lld
# Two cold builds differed only in lld's CodeView/PDB identity. The SDK ships no PDB;
# suppress that reference at the UEFI link, preserving the root remap for this target.
export CARGO_TARGET_AARCH64_UNKNOWN_UEFI_RUSTFLAGS="--remap-path-prefix=$ROOT=/nimbus/src -Clink-arg=/DEBUG:NONE"
[ -x "$CC_aarch64_unknown_kumo" ] && [ -x "$LD_aarch64_unknown_kumo" ] || fail "brew install llvm@22 lld@22"


# Assemble one staging tree and write its manifest; prints the tree's path.
assemble() {
    local stage="$1"
    rm -rf "$stage"
    mkdir -p "$(dirname "$stage")"
    if [ "$REPRO" -eq 1 ]; then
        python3 "$ROOT/toolchain/sdk/clean-build.py" "$ROOT" "$stage" "$OUT/clean-build-$2.json" >&2 \
            || fail "clean SDK assembly failed (original caches restored; see clean-build-$2.json)"
    else
        KUMO_SDK_OUT="$stage" sh "$ROOT/scripts/kumo-sdk.sh" >&2 || fail "SH1 assembly failed"
    fi
    python3 "$ROOT/toolchain/sdk/licenses.py" "$ROOT" "$stage" >&2 || fail "license inventory failed"
    python3 "$ROOT/toolchain/sdk/postprocess.py" "$stage" >&2 || fail "safe strip failed"
    python3 "$ROOT/toolchain/sdk/host-requirements.py" "$stage/HOST-REQUIREMENTS.json" >&2 || fail "host requirements failed"
    python3 -I - "$stage" "$ROOT" "$NAME" "$VERSION" "$abi" "$HOST" "$SOURCE_DATE_EPOCH" >&2 <<'PY' || fail "SDK manifest failed"
import hashlib, json, os, pathlib, stat, subprocess, sys
stage, root = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
name, version, abi, host, epoch = sys.argv[3], sys.argv[4], int(sys.argv[5]), sys.argv[6], int(sys.argv[7])

def sha(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()

def first_line(cmd):
    try:
        out = subprocess.run(cmd, capture_output=True, text=True, check=True).stdout
    except (OSError, subprocess.CalledProcessError):
        return None
    return out.strip().splitlines()[0] if out.strip() else None

def git(*args):
    return subprocess.check_output(["git", "-C", str(root), *args], text=True).strip()

files = {}
for path in sorted(stage.rglob("*")):
    rel = path.relative_to(stage).as_posix()
    if rel == "NIMBUS-SDK.json" or path.is_dir():
        continue
    if path.is_symlink():
        files[rel] = {"symlink": os.readlink(path)}
        continue
    mode = 0o755 if path.stat().st_mode & stat.S_IXUSR else 0o644
    files[rel] = {"sha256": sha(path), "size": path.stat().st_size, "mode": f"{mode:o}"}

tracked = git("ls-files").splitlines()
pins = sorted(p for p in tracked if p.endswith("SOURCE.lock")
              or (p.startswith("toolchain/") and p.endswith(".patch")))
sdk_inputs = {p.relative_to(root).as_posix() for p in (root / "toolchain/sdk").rglob("*")
              if p.is_file() and "__pycache__" not in p.parts}
inputs = {p: sha(root / p) for p in sorted(set(pins) | sdk_inputs | {
    "scripts/nimbus-sdk.sh", "scripts/kumo-sdk.sh", "scripts/rust-sysroot.sh",
    "scripts/relibc-headers.sh", "targets/aarch64-unknown-kumo.json",
    "scripts/relibc-check.sh", "scripts/rust-std-check.sh", "scripts/kumo-rust-build.sh",
    "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo/config.toml",
    "toolchain/rust/admit-libc.py", "toolchain/rust/std-rt/glue.rs", "toolchain/rust/std-rt/sdk.rs",
    "toolchain/rust/shim/shim.c",
    "lib/kumo-abi/src/lib.rs", "rk3588-orangepi-5-plus.dtb", "firmware/mali_csffw.bin",
    "firmware/LICENCE.mali_csffw"})}

toolchain = json.loads((stage / "versions.json").read_text())["toolchain"]
manifest = {
    "schema": 1,
    "product": "NIMBUS SDK",
    "name": name,
    "version": version,
    "abi": abi,
    "target": "aarch64-unknown-kumo",
    "host": host,
    "host_requirements": json.loads((stage / "HOST-REQUIREMENTS.json").read_text()),
    "licenses": {"index": "LICENSES/index.json", "sha256": sha(stage / "LICENSES/index.json")},
    "os_image": {"commit": git("rev-parse", "HEAD"), "abi": abi, "runner": "qemu-virt-aarch64",
                 "boards": sorted(p.name for p in (stage / "boards").iterdir() if p.is_dir())},
    "cache_policy": "clean target/sysroot/images" if os.environ.get("NIMBUS_CLEAN_REPRO") == "1" else "warm permitted",
    "uefi_debug": "PDB emission disabled at link time; no PDB shipped",
    "source": {
        "commit": git("rev-parse", "HEAD"),
        "tracked_clean": git("status", "--porcelain", "--untracked-files=no") == "",
        "source_date_epoch": epoch,
    },
    "toolchain": {
        "rust": toolchain,
        "rustc": first_line(["rustc", "+" + toolchain, "--version"]),
        "host_rustc": first_line(["rustc", "--version"]),
        "host_cargo": first_line(["cargo", "--version"]),
        "llvm_runtimes": json.loads((root / "toolchain/cxx/SOURCE.lock").read_text())["ref"],
        "libc_crate": "0.2.191",
        "std_libc_crate": "0.2.185",
        "admissions": [{k: p[k] for k in ("name", "version", "source", "rev") if k in p}
                       for p in json.loads((stage / "ADMISSIONS.json").read_text())["crates"]],
        "clang": first_line(["clang", "--version"]),
        "ld.lld": first_line(["ld.lld", "--version"]),
        "qemu-system-aarch64": first_line(["qemu-system-aarch64", "--version"]),
    },
    "inputs": inputs,
    "files": files,
}
(stage / "NIMBUS-SDK.json").write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
print(f"nimbus-sdk: manifest {stage / 'NIMBUS-SDK.json'} ({len(files)} files)")
PY
    printf '%s\n' "$stage"
}

# Pack a staging tree into a reproducible tar.xz (single-threaded xz output is deterministic).
pack() {
    local stage="$1" archive="$2"
    python3 -I - "$stage" "$archive.tar" "$SOURCE_DATE_EPOCH" <<'PY'
import os, pathlib, stat, sys, tarfile
stage, tar_path, epoch = pathlib.Path(sys.argv[1]), sys.argv[2], int(sys.argv[3])
top = stage.name
with tarfile.open(tar_path, "w", format=tarfile.PAX_FORMAT) as tar:
    for path in [stage, *sorted(stage.rglob("*"))]:
        rel = path.relative_to(stage).as_posix()
        info = tar.gettarinfo(str(path), arcname=top if rel == "." else f"{top}/{rel}")
        info.uid = info.gid = 0
        info.uname = info.gname = ""
        info.mtime = epoch
        if info.isdir():
            info.mode = 0o755
        elif info.isreg():
            info.mode = 0o755 if path.stat().st_mode & stat.S_IXUSR else 0o644
        if info.isreg():
            with open(path, "rb") as f:
                tar.addfile(info, f)
        else:
            tar.addfile(info)
PY
    rm -f "$archive"
    xz --format=xz --check=crc64 -9 --threads=1 -q -c "$archive.tar" > "$archive" || fail "xz failed"
    rm -f "$archive.tar"
}

NIMBUS_CLEAN_REPRO="$REPRO"
export NIMBUS_CLEAN_REPRO
STAGE="$(assemble "$OUT/stage/$NAME" a)"
ARCHIVE="$OUT/$NAME.tar.xz"

if [ "$REPRO" -eq 1 ]; then
    ALT="$(assemble "$OUT/stage-repro/$NAME" b)"
    python3 -I - "$STAGE/NIMBUS-SDK.json" "$ALT/NIMBUS-SDK.json" <<'PY' || fail "REPRO FAIL"
import json, sys
a, b = (json.load(open(p)) for p in sys.argv[1:3])
diff = []
for key in sorted(set(a["files"]) | set(b["files"])):
    if a["files"].get(key) != b["files"].get(key):
        diff.append(key)
for key in sorted((set(a) | set(b)) - {"files"}):
    if a.get(key) != b.get(key):
        diff.append(f"<{key}>")
if diff:
    print(f"nimbus-sdk: REPRO FAIL, {len(diff)} differences:", file=sys.stderr)
    for d in diff:
        print(f"  {d}", file=sys.stderr)
    sys.exit(1)
print(f"nimbus-sdk: REPRO OK, {len(a['files'])} files identical across two CLEAN target/sysroot/image builds")
PY
fi

# Publish the local artifact only after a requested clean comparison succeeds.
pack "$STAGE" "$ARCHIVE"
cp "$STAGE/NIMBUS-SDK.json" "$OUT/$NAME.NIMBUS-SDK.json"
( cd "$OUT" && shasum -a 256 "$NAME.tar.xz" > "$NAME.tar.xz.sha256" )
printf 'nimbus-sdk: %s\n' "$ARCHIVE"
cat "$OUT/$NAME.tar.xz.sha256"
