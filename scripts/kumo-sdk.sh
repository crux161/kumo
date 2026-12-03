#!/bin/sh
#J971_r37_009
#J971_r37_018
#J972_r38_001
#J973_r40_001
#J974_r41_001
#J973_r39_001
# SH1 (PLAN/022): assemble kumo-sdk/ (the Athanor) from the built artifacts. The SDK is
# self-contained and relocatable: every wrapper computes its root from its own path, the
# runtime crates ship as sources with generated manifests, and the registry closure is
# vendored for offline builds.
#
#     scripts/kumo-sdk.sh
#
# Output: build/kumo-sdk (KUMO_SDK_OUT overrides).
set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${KUMO_SDK_OUT:-$ROOT/build/kumo-sdk}"
TOOLCHAIN="nightly-2026-06-22"
SYSROOT_SRC="${KUMO_SYSROOT:-$ROOT/build/sysroot/aarch64-unknown-kumo}"
RELIBC_SYSROOT="$ROOT/target/kumo-sysroot"
IMAGE="$ROOT/build/images/qemu-virt-aarch64"
# J970_r36_001 (PLAN/027 SDK3): the board payloads nimbus-deploy stages.
BOARD_IMAGE="$ROOT/build/images/orange-pi-5-plus"
VENDOR="$ROOT/vendor/cargo"

fail() { printf 'kumo-sdk: %s\n' "$1" >&2; exit 1; }

# Inputs, growing them through the existing drivers when absent.
# Reuse only a sysroot whose recorded inputs still match this checkout.
if ! python3 - "$SYSROOT_SRC/manifest.json" "$ROOT" "$RELIBC_SYSROOT" <<'PYSYSROOTINPUTS'
import hashlib, json
from pathlib import Path
import sys
manifest, root, libc = map(Path, sys.argv[1:])
try:
    inputs = json.loads(manifest.read_text())["inputs"]
    for name, expected in inputs.items():
        path = libc / "lib/libc.a" if name == "libc.a" else root / name
        assert hashlib.sha256(path.read_bytes()).hexdigest() == expected
    assert "toolchain/rust/std-rt/sdk.rs" in inputs
except (OSError, ValueError, KeyError, AssertionError):
    sys.exit(1)
PYSYSROOTINPUTS
then
    sh "$ROOT/scripts/rust-sysroot.sh" || fail "rust-sysroot failed"
fi
[ -f "$RELIBC_SYSROOT/lib/libc.a" ] || sh "$ROOT/scripts/relibc-headers.sh" \
    || fail "relibc-headers failed"
# J968_r34_003 (PLAN/027 SDK1, N8): the full SH9 libc++ (EH + RTTI, locale, filesystem, wide)
# over this relibc. build-libcxx.py also builds libc++abi + libunwind (build-eh.py) and proves
# the layer with its own smoke link.
CXX_OUT="$ROOT/target/cxx-libcxx"
python3 "$ROOT/toolchain/cxx/build-libcxx.py" --sysroot "$RELIBC_SYSROOT" --out "$CXX_OUT" \
    --eh-out "$ROOT/target/cxx-eh" >&2 || fail "C++ layer build failed"
# The runner is the program's only window: the payloads are always built at
# KUMO_CONSOLE_LOGLEVEL=6 so the transcript carries the autoexec and program records.
# A quiet image hid them once (J858) and cost a whole diagnostic cycle.
# Force KUMO_BRUSH_ELF=none and KUMO_UUTILS_DIR=none so ambient build/brush and build/uutils outputs never leak into SDK payloads. — PEREGRINE, TEAL (J973_r39_001)
( cd "$ROOT" && KUMO_BRUSH_ELF=none KUMO_UUTILS_DIR=none KUMO_CONSOLE_LOGLEVEL=6 cargo xtask image --arch aarch64 --hardware qemu-virt-aarch64 ) \
    || fail "qemu-virt image build failed"
( cd "$ROOT" && KUMO_BRUSH_ELF=none KUMO_UUTILS_DIR=none KUMO_CONSOLE_LOGLEVEL=6 cargo xtask image --arch aarch64 --hardware orange-pi-5-plus ) \
    || fail "orange-pi-5-plus image build failed"

rm -rf "$OUT"
mkdir -p "$OUT/targets" "$OUT/bin" "$OUT/sysroot" "$OUT/relibc/lib" "$OUT/relibc/include" \
    "$OUT/boot/EFI/BOOT" "$OUT/boot/EFI/KUMO/kernel" "$OUT/crates" "$OUT/vendor" \
    "$OUT/examples/hello-rust/src" "$OUT/examples/hello-c" "$OUT/examples/hello-cxx" \
    "$OUT/cookbook" "$OUT/libexec" "$OUT/relibc/include/c++"

# The prebuilt Rust sysroot (its manifest and cargo-config fragment ride along).
cp -R "$SYSROOT_SRC/." "$OUT/sysroot/"
# J968_r34_002: cargo-config.toml is the in-repo consumer fragment; it names this checkout's
# absolute paths, and the SDK's kumo-cargo derives every path from its own location instead.
rm -f "$OUT/sysroot/cargo-config.toml"
cp "$ROOT/targets/aarch64-unknown-kumo.json" "$OUT/targets/"
# The C side of the SDK: headers, libc.a, crt0 and the link script.
cp -R "$RELIBC_SYSROOT/include/." "$OUT/relibc/include/"
cp "$RELIBC_SYSROOT/lib/libc.a" "$OUT/relibc/lib/"
cp "$ROOT/toolchain/relibc/smoke/crt0.S" "$OUT/relibc/"
# J968_r34_003 (T8): the shipped link script carries a PT_GNU_STACK header, the field Sora's
# loader reads for thread zero's stack (else 16 KiB). lld does not size an explicit header, so
# the wrappers set it after linking (libexec/kumo-set-stack, 1 MiB unless KUMO_STACK_SIZE).
python3 - "$ROOT/toolchain/relibc/smoke/link.ld" "$OUT/relibc/link.ld" <<'PYLD'
import sys
script = open(sys.argv[1]).read()
marker = "    tls    PT_TLS  FLAGS(4);"
if script.count(marker) != 1:
    sys.exit("kumo-sdk: relibc link.ld changed shape: no single PT_TLS line")
open(sys.argv[2], "w").write(script.replace(marker, marker + "\n    stack  PT_GNU_STACK FLAGS(6);"))
PYLD
# The C++ layer: headers, libc++, libc++abi, libunwind and the EH section script.
cp -R "$CXX_OUT/install/include/c++/." "$OUT/relibc/include/c++/"
cp "$CXX_OUT/install/lib/libc++.a" "$CXX_OUT/install/lib/libc++abi.a" "$CXX_OUT/install/lib/libunwind.a" \
    "$OUT/relibc/lib/"
cp "$ROOT/toolchain/cxx/eh-sections.ld" "$OUT/relibc/eh-sections.ld"
# The real native unwinder and a script matching Rust's load segments. — KESTREL
cp "$CXX_OUT/install/lib/libunwind.a" "$OUT/sysroot/share/kumo/libunwind.a"
cp "$ROOT/toolchain/sdk/rust-eh-sections.ld" "$OUT/sysroot/share/kumo/"
# Rebuild the SDK shim without abort-only _Unwind_* stand-ins, which would
# otherwise satisfy references before the real archive is searched. — KESTREL
/opt/homebrew/opt/llvm@22/bin/clang --target=aarch64-unknown-none -O2 -ffreestanding \
    -fno-builtin -DKUMO_NATIVE_UNWIND -c "$ROOT/toolchain/rust/shim/shim.c" \
    -o "$OUT/sysroot/share/kumo/shim.o"
/opt/homebrew/opt/llvm@22/bin/llvm-ar rcs "$OUT/sysroot/share/kumo/libkumo_shim.a" \
    "$OUT/sysroot/share/kumo/shim.o"
rm "$OUT/sysroot/share/kumo/shim.o"
python3 - "$OUT/sysroot/share/kumo/link.ld" <<'PYRUSTSTACK'
from pathlib import Path
import sys
path = Path(sys.argv[1])
text = path.read_text()
marker = "    tls    PT_TLS  FLAGS(4);"
assert text.count(marker) == 1
path.write_text(text.replace(marker, marker + "\n    stack  PT_GNU_STACK FLAGS(6);"))
PYRUSTSTACK
# Consumers' entry glue (include-source; see toolchain/rust/std-rt/glue.rs).
cp "$ROOT/toolchain/rust/std-rt/glue.rs" "$OUT/sysroot/share/kumo/glue.rs"
# The boot payloads the runner repacks.
cp "$IMAGE/EFI/BOOT/BOOTAA64.EFI" "$OUT/boot/EFI/BOOT/"
cp "$IMAGE/EFI/KUMO/kernel/kumo-kernel.elf" "$OUT/boot/EFI/KUMO/kernel/"
cp "$IMAGE/EFI/KUMO/initrd.img" "$IMAGE/EFI/KUMO/nijigumo.conf" "$OUT/boot/EFI/KUMO/"
# J970_r36_001 (SDK3): the Orange Pi 5 Plus payloads nimbus-deploy stages, exactly the files
# nijigumo.conf names. The compressed initrd is not shipped and its keys are dropped: every
# deployment restages the raw initrd, which Nijigumo would otherwise never read.
B="$OUT/boards/orange-pi-5-plus/EFI"
mkdir -p "$B/BOOT" "$B/KUMO/kernel" "$B/KUMO/dtb/rockchip"
cp "$BOARD_IMAGE/EFI/BOOT/BOOTAA64.EFI" "$B/BOOT/"
cp "$BOARD_IMAGE/EFI/KUMO/kernel/kumo-kernel.elf" "$B/KUMO/kernel/"
cp "$BOARD_IMAGE/EFI/KUMO/initrd.img" "$B/KUMO/"
cp "$BOARD_IMAGE/EFI/KUMO/dtb/rockchip/rk3588-orangepi-5-plus.dtb" "$B/KUMO/dtb/rockchip/"
grep -Ev '^(initrd_zstd|initrd_zstd_sha256|initrd_size) =' "$BOARD_IMAGE/EFI/KUMO/nijigumo.conf" \
    > "$B/KUMO/nijigumo.conf"
grep -q '^board = orange-pi-5-plus$' "$B/KUMO/nijigumo.conf" || fail "orange-pi-5-plus manifest names another board"

# Runtime crates: sources verbatim, self-contained manifests generated (the originals
# inherit authors/edition/license/version from the kumo workspace).
for crate in kumo-abi:lib/kumo-abi kumo-ipc:lib/kumo-ipc kumo-rt:userland/kumo-rt; do
    name=${crate%%:*}
    src=${crate#*:}
    mkdir -p "$OUT/crates/$name"
    cp -R "$ROOT/$src/src" "$OUT/crates/$name/"
done
cat > "$OUT/crates/kumo-abi/Cargo.toml" <<'EOF'
[package]
name = "kumo-abi"
version = "0.1.0"
edition = "2024"
publish = false

[workspace]

[lib]
path = "src/lib.rs"
EOF
cat > "$OUT/crates/kumo-ipc/Cargo.toml" <<'EOF'
[package]
name = "kumo-ipc"
version = "0.1.0"
edition = "2024"
publish = false

[workspace]

[dependencies]
kumo-abi = { path = "../kumo-abi" }

[lib]
path = "src/lib.rs"
EOF
cat > "$OUT/crates/kumo-rt/Cargo.toml" <<'EOF'
[package]
name = "kumo-rt"
version = "0.1.0"
edition = "2024"
publish = false

[workspace]

[dependencies]
kumo-abi = { path = "../kumo-abi" }
kumo-ipc = { path = "../kumo-ipc" }
linked_list_allocator = "0.10.6"

[features]
default = []
global-allocator = []

[lib]
path = "src/lib.rs"

[lints.rust]
unexpected_cfgs = { level = "warn", check-cfg = ['cfg(target_os, values("kumo"))'] }
EOF

# N6: online is the default; --offline uses this pinned registry closure.
SDK_VENDOR="$ROOT/target/sdk-vendor"
SDK_LOCK_SHA="$(python3 - "$ROOT" <<'PYLOCK'
import hashlib
from pathlib import Path
import sys
base = Path(sys.argv[1]) / 'toolchain/sdk/registry'
print(hashlib.sha256((base / 'Cargo.lock').read_bytes() +
                     (base / 'getrandom042/Cargo.lock').read_bytes()).hexdigest())
PYLOCK
)"
if [ ! -f "$SDK_VENDOR/.nimbus-lock-sha256" ] || \
   [ "$(cat "$SDK_VENDOR/.nimbus-lock-sha256")" != "$SDK_LOCK_SHA" ]; then
    (cd "${TMPDIR:-/tmp}" && cargo +"$TOOLCHAIN" vendor --locked --versioned-dirs \
      --sync "$ROOT/toolchain/sdk/registry/getrandom042/Cargo.toml" \
      --manifest-path "$ROOT/toolchain/sdk/registry/Cargo.toml" "$SDK_VENDOR") >&2 \
      || fail "SDK registry vendoring failed"
    printf '%s\n' "$SDK_LOCK_SHA" > "$SDK_VENDOR/.nimbus-lock-sha256"
fi
python3 "$ROOT/toolchain/sdk/verify-registry.py" "$ROOT/toolchain/sdk/registry/Cargo.lock" "$SDK_VENDOR"
python3 "$ROOT/toolchain/sdk/verify-registry.py" "$ROOT/toolchain/sdk/registry/getrandom042/Cargo.lock" "$SDK_VENDOR"
for crate in "$SDK_VENDOR"/*; do
    [ -d "$crate" ] || continue
    cp -R "$crate" "$OUT/vendor/"
done
# Fixed path patches, separate from the checksum-verified raw registry closure.
python3 "$ROOT/toolchain/sdk/admit-crates.py" "$ROOT" "$OUT"
cp -R "$ROOT/toolchain/sdk/examples/hello-deps" "$OUT/examples/"

# ---- wrappers (self-relative; never bake absolute SDK paths) ----
cp "$ROOT/toolchain/sdk/sdk.py" "$OUT/libexec/nimbus-sdk"
cat > "$OUT/bin/nimbus-sdk" <<'EOF'
#!/bin/sh
set -eu
SDK="$(cd "$(dirname "$0")/.." && pwd)"
exec python3 "$SDK/libexec/nimbus-sdk" "$@"
EOF
chmod +x "$OUT/bin/nimbus-sdk"
ln -s nimbus-sdk "$OUT/bin/kumo-sdk"
# J968_r34_004 (T9, N2, N7): normal compiler arguments, pinned host tools, final names.
cp "$ROOT/toolchain/sdk/compiler.py" "$OUT/libexec/nimbus-compiler"
mkdir -p "$OUT/share/cmake" "$OUT/share/meson" "$OUT/lib/pkgconfig"
cp "$ROOT/toolchain/sdk/nimbus.toolchain.cmake" "$OUT/share/cmake/"
cp "$ROOT/toolchain/sdk/nimbus-aarch64.ini" "$OUT/share/meson/"
cp "$ROOT/toolchain/sdk/"*.pc "$OUT/lib/pkgconfig/"
cp "$ROOT/toolchain/sdk/README.md" "$OUT/README.md"
cp -R "$ROOT/toolchain/sdk/examples/build-systems" "$OUT/examples/"
for tool in cc c++ ld ar ranlib nm strip pkg-config; do
    mode="$tool"
    [ "$mode" != cc ] || mode=c
    cat > "$OUT/bin/nimbus-$tool" <<EOF
#!/bin/sh
set -eu
SDK="\$(cd "\$(dirname "\$0")/.." && pwd)"
exec python3 "\$SDK/libexec/nimbus-compiler" "$mode" "\$@"
EOF
    chmod +x "$OUT/bin/nimbus-$tool"
    ln -s "nimbus-$tool" "$OUT/bin/kumo-$tool"
done
# Ship startup once; compiler invocations never share or delete an object directory.
"$OUT/bin/nimbus-cc" -c "$OUT/relibc/crt0.S" -o "$OUT/relibc/lib/crt0.o"
cat > "$OUT/libexec/kumo-set-stack" <<'PYSTACK'
#!/usr/bin/env python3
"""kumo-set-stack <elf> [bytes]: size thread zero's stack in a linked KUMO image.

Writes the image's one PT_GNU_STACK p_memsz, the field Sora's loader reads (else it gives
16 KiB). lld does not size an explicit PHDRS header itself. Default 1 MiB, or KUMO_STACK_SIZE.
"""
import os
import struct
import sys

if len(sys.argv) not in (2, 3):
    sys.exit(__doc__.splitlines()[0])
path = sys.argv[1]
size = int(sys.argv[2] if len(sys.argv) == 3 else os.environ.get("KUMO_STACK_SIZE", 1 << 20))
data = bytearray(open(path, "rb").read())
if data[:4] != b"\x7fELF" or data[4] != 2 or data[5] != 1:
    sys.exit(f"kumo-set-stack: {path}: not an ELF64 little-endian image")
phoff, = struct.unpack_from("<Q", data, 0x20)
phentsize, phnum = struct.unpack_from("<HH", data, 0x36)
hits = [phoff + i * phentsize for i in range(phnum)
        if struct.unpack_from("<I", data, phoff + i * phentsize)[0] == 0x6474E551]
if len(hits) != 1:
    sys.exit(f"kumo-set-stack: {path}: expected exactly one PT_GNU_STACK, found {len(hits)}")
struct.pack_into("<Q", data, hits[0] + 40, size)
open(path, "wb").write(bytes(data))
PYSTACK
chmod +x "$OUT/libexec/kumo-set-stack"
# J968_r34_005 (T4-T7): plain cargo after env.sh, named target and target-only sysroot.
cp "$ROOT/toolchain/sdk/cargo.py" "$OUT/libexec/nimbus-cargo"
cp "$ROOT/toolchain/sdk/rustc.py" "$OUT/libexec/nimbus-rustc"
cp "$ROOT/toolchain/sdk/rust-link.py" "$OUT/libexec/nimbus-rust-link"
cp "$ROOT/toolchain/sdk/check-heap.py" "$OUT/libexec/nimbus-check-heap"
cp "$ROOT/toolchain/sdk/scratch.py" "$OUT/libexec/nimbus_scratch.py"
cp "$ROOT/toolchain/sdk/stage.py" "$OUT/libexec/nimbus_stage.py"
cp "$ROOT/toolchain/sdk/env.sh" "$OUT/env.sh"
chmod +x "$OUT/libexec/nimbus-rustc" "$OUT/libexec/nimbus-rust-link"
for tool in cargo nimbus-cargo; do
    cat > "$OUT/bin/$tool" <<EOF
#!/bin/sh
SDK="\$(cd "\$(dirname "\$0")/.." && pwd)"
exec python3 "\$SDK/libexec/nimbus-cargo" "$tool" "\$@"
EOF
    chmod +x "$OUT/bin/$tool"
done
ln -s nimbus-cargo "$OUT/bin/kumo-cargo"
cp "$ROOT/toolchain/sdk/run.py" "$OUT/bin/kumo-run"
# T10: a tiny target-side supervisor reports waitpid's actual status through a nonce
# record; the host never treats a completed boot or login prompt as program success.
"$OUT/bin/nimbus-cc" "$ROOT/toolchain/sdk/runner.c" -o "$OUT/libexec/nimbus-runner.elf"
# The remaining SH1 wrappers keep their behaviour but acquire the N7 command names.
cp "$ROOT/toolchain/sdk/deploy.py" "$OUT/bin/kumo-deploy"
for tool in run deploy; do
    mv "$OUT/bin/kumo-$tool" "$OUT/bin/nimbus-$tool"
    chmod +x "$OUT/bin/nimbus-$tool"
    ln -s "nimbus-$tool" "$OUT/bin/kumo-$tool"
done

# Examples: the gate I-d subjects.
cat > "$OUT/examples/hello-rust/Cargo.toml" <<'EOF'
[package]
name = "hello-rust"
version = "0.1.0"
edition = "2024"
publish = false

[workspace]

[[bin]]
name = "hello-rust"
path = "src/main.rs"

[dependencies]
kumo-abi = { path = "../../crates/kumo-abi" }
kumo-rt = { path = "../../crates/kumo-rt", default-features = false }

[profile.release]
opt-level = 2
EOF
cat > "$OUT/examples/hello-rust/src/main.rs" <<'EOF'
// Plain Rust entry; startup is in the SDK link contract.
fn main() {
    println!("hello-rust: hello from the kumo-sdk -> OK");
    let _ = kumo_rt::log_write(
        kumo_abi::sys::log_level::NOTICE,
        b"hello-rust: hello from the kumo-sdk (ring) -> OK\n",
    );
}
EOF
cat > "$OUT/examples/hello-c/hello-c.c" <<'EOF'
#include <stdio.h>

int main(void) {
    printf("hello-c: hello from the kumo-sdk -> OK\n");
    return 0;
}
EOF
# J968_r34_003 (SDK1 gate c): iostream, a thread and a caught exception through kumo-c++.
cat > "$OUT/examples/hello-cxx/hello-cxx.cpp" <<'EOF'
#include <iostream>
#include <numeric>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>

int main() {
    std::cout << "hello-cxx: iostream from the kumo-sdk -> OK" << std::endl;

    std::vector<int> values(1000);
    std::iota(values.begin(), values.end(), 1);
    long total = 0;
    std::thread worker([&] { total = std::accumulate(values.begin(), values.end(), 0L); });
    worker.join();
    if (total != 500500) {
        std::cout << "hello-cxx: thread sum " << total << " FAILED" << std::endl;
        return 1;
    }
    std::cout << "hello-cxx: thread summed " << total << " -> OK" << std::endl;

    try {
        throw std::runtime_error("from the kumo-sdk");
    } catch (const std::exception& error) {
        std::cout << "hello-cxx: caught '" << error.what() << "' -> OK" << std::endl;
    }
    return 0;
}
EOF
cat > "$OUT/cookbook/README.md" <<'EOF'
# NIMBUS SDK cookbook

See `../README.md` for the compiler-driver contract, host requirements, and CMake/Meson
commands. Worked examples:

- `examples/hello-rust`: `bin/nimbus-cargo run --release` (sysroot, link contract and runner).
- `examples/hello-c`: `bin/nimbus-cc hello-c.c -o hello-c`, then `bin/nimbus-run ./hello-c`.
- `examples/hello-cxx`: `bin/nimbus-c++ hello-cxx.cpp -o hello-cxx` (iostream, thread, exception).
- `examples/build-systems`: a two-file C static library linked into C and C++ programs,
  with both CMake and Meson project files and target pkg-config dependencies.

EOF

for example in hello-rust hello-deps; do
    "$OUT/bin/nimbus-cargo" generate-lockfile --offline \
        --manifest-path "$OUT/examples/$example/Cargo.toml" >&2
done
# J971_r37_009: Cargo orders [[patch.unused]] nondeterministically when one crate is patched from
# two sources (nix from crates.io and from its Git URL), so two clean SDK builds shipped the same
# lockfile with its records in different orders. Sort them by (name, version, source); the
# packages and their resolution are unchanged. Cargo's own --locked check is flaky on such graphs
# whatever the file order, so the SDK never builds these examples with --locked.
python3 - "$OUT/examples/hello-rust/Cargo.lock" "$OUT/examples/hello-deps/Cargo.lock" <<'PYCANON'
import re
import sys
from pathlib import Path

def key(block):
    fields = dict(re.findall(r'^(\w+) = "([^"]*)"', block, re.M))
    return fields.get("name", ""), fields.get("version", ""), fields.get("source", "")

for name in sys.argv[1:]:
    path = Path(name)
    head, _, body = path.read_text().partition("\n[[")
    blocks = [("[[" + b if not b.startswith("[[") else b).rstrip("\n")
              for b in ("[[" + body).split("\n\n[[")]
    packages = [b for b in blocks if not b.startswith("[[patch.unused]]")]
    unused = sorted((b for b in blocks if b.startswith("[[patch.unused]]")), key=key)
    path.write_text((head + "\n" + "\n\n".join(packages + unused)).rstrip("\n") + "\n")
PYCANON

# The version stamp: one JSON naming the unit.
python3 - "$OUT" "$TOOLCHAIN" "$ROOT" <<'PY'
import datetime, hashlib, json, os, pathlib, subprocess, sys
out, toolchain, root = pathlib.Path(sys.argv[1]), sys.argv[2], pathlib.Path(sys.argv[3])
# J968_r34_001 (PLAN/027 SDK1): the assembly date is the source's, never a literal or the clock.
epoch = os.environ.get("SOURCE_DATE_EPOCH") or subprocess.check_output(
    ["git", "-C", str(root), "log", "-1", "--format=%ct", "HEAD"], text=True).strip()
assembled = datetime.datetime.fromtimestamp(int(epoch), datetime.timezone.utc).strftime("%Y-%m-%d")
def sha(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()
version = subprocess.check_output(["rustc", "+" + toolchain, "--version", "--verbose"], text=True)
stamp = {
    "schema": 1,
    "layout": "kumo-sdk/1",
    "target": "aarch64-unknown-kumo",
    "toolchain": toolchain,
    "rustc": version.strip().splitlines()[0],
    "assembled": assembled,
    "artifacts": {
        "sysroot/manifest.json": sha(out / "sysroot/manifest.json"),
        "relibc/lib/libc.a": sha(out / "relibc/lib/libc.a"),
        "relibc/crt0.S": sha(out / "relibc/crt0.S"),
        "relibc/link.ld": sha(out / "relibc/link.ld"),
        "boot/EFI/BOOT/BOOTAA64.EFI": sha(out / "boot/EFI/BOOT/BOOTAA64.EFI"),
        "boot/EFI/KUMO/kernel/kumo-kernel.elf": sha(out / "boot/EFI/KUMO/kernel/kumo-kernel.elf"),
        "boot/EFI/KUMO/initrd.img": sha(out / "boot/EFI/KUMO/initrd.img"),
        "boards/orange-pi-5-plus/EFI/BOOT/BOOTAA64.EFI": sha(out / "boards/orange-pi-5-plus/EFI/BOOT/BOOTAA64.EFI"),
        "boards/orange-pi-5-plus/EFI/KUMO/kernel/kumo-kernel.elf": sha(out / "boards/orange-pi-5-plus/EFI/KUMO/kernel/kumo-kernel.elf"),
        "boards/orange-pi-5-plus/EFI/KUMO/initrd.img": sha(out / "boards/orange-pi-5-plus/EFI/KUMO/initrd.img"),
        "boards/orange-pi-5-plus/EFI/KUMO/dtb/rockchip/rk3588-orangepi-5-plus.dtb": sha(out / "boards/orange-pi-5-plus/EFI/KUMO/dtb/rockchip/rk3588-orangepi-5-plus.dtb"),
        "sysroot/share/kumo/glue.rs": sha(out / "sysroot/share/kumo/glue.rs"),
    },
    "vendor": sorted(p.name for p in (out / "vendor").iterdir()),
}
(out / "versions.json").write_text(json.dumps(stamp, indent=2) + "\n")
print(f"kumo-sdk: {out} ({len(stamp['artifacts'])} stamped artifacts)")
PY
printf 'kumo-sdk: assembled %s\n' "$OUT"
