#!/bin/sh
#j857
#j897
#J968_r34_002
#J968_r34_005
# SH0 (PLAN/022): build the multi-file, multi-crate sdk-smoke against the prebuilt
# sysroot, with no -Z build-std. The sysroot carries the link contract (start.o,
# link.ld, the kumo shim, relibc's libc.a), so the consumer's whole Rust toolchain
# dependency is `--sysroot` plus those link arguments.
#
#     scripts/kumo-rust-build.sh
set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TOOLCHAIN="nightly-2026-06-22"
SYSROOT="${KUMO_SYSROOT:-$ROOT/build/sysroot/aarch64-unknown-kumo}"
CRATE="${KUMO_SDK_SMOKE_CRATE:-$ROOT/toolchain/rust/sdk-smoke}"
TARGET_DIR="${KUMO_SDK_SMOKE_TARGET:-$ROOT/target/sdk-smoke}"

fail() { printf 'kumo-rust-build: %s\n' "$1" >&2; exit 1; }

[ -f "$SYSROOT/manifest.json" ] ||
    fail "no sysroot at $SYSROOT; run scripts/rust-sysroot.sh (or: cargo xtask sysroot)"
[ -f "$SYSROOT/share/kumo/libc.a" ] || fail "sysroot lacks share/kumo/libc.a"

export RUSTFLAGS="--sysroot=$SYSROOT \
-C link-arg=-T$SYSROOT/share/kumo/link.ld \
-C link-arg=$SYSROOT/share/kumo/start.o \
-C link-arg=$SYSROOT/share/kumo/libkumo_shim.a \
-C link-arg=$SYSROOT/share/kumo/libc.a \
-C link-arg=-L$SYSROOT/share/kumo \
-C link-arg=-z -C link-arg=muldefs \
--remap-path-prefix=$ROOT=/nimbus/src \
--remap-path-prefix=$(rustc +"$TOOLCHAIN" --print sysroot)=/nimbus/rust"
export CARGO_TARGET_DIR="$TARGET_DIR"

# Cargo does not fingerprint --sysroot's contents. T5 changes std in place under the
# same crate filenames, so invalidating only the final binary leaves sdk-smoke-lib
# depending on the old std (E0460). Key this dedicated consumer cache to the manifest.
sysroot_sha="$(shasum -a 256 "$SYSROOT/manifest.json" | cut -d' ' -f1)"
if [ ! -f "$TARGET_DIR/.kumo-sysroot-sha256" ] || \
   [ "$(cat "$TARGET_DIR/.kumo-sysroot-sha256")" != "$sysroot_sha" ]; then
    rm -rf "${TARGET_DIR:?}"
    mkdir -p "$TARGET_DIR"
    printf '%s\n' "$sysroot_sha" > "$TARGET_DIR/.kumo-sysroot-sha256"
fi

out="$TARGET_DIR/aarch64-unknown-kumo/release/sdk-smoke"
# j897: libc.a reaches the link as a bare argument cargo does not fingerprint, so a newer
# relibc would otherwise leave the old binary in place. The release binary is only an
# uplift (hard link) of deps/sdk_smoke-<hash>, which cargo re-uplifts without relinking,
# so the deps artifact goes too; with it missing, cargo rebuilds and relinks the crate.
if [ -f "$out" ] && [ "$SYSROOT/share/kumo/libc.a" -nt "$out" ]; then
    rm -f "$out" "$TARGET_DIR"/aarch64-unknown-kumo/release/deps/sdk_smoke-*
fi

cd "$CRATE"
cargo +"$TOOLCHAIN" build --release \
    --target "$ROOT/targets/aarch64-unknown-kumo.json" -Zjson-target-spec

[ -f "$out" ] || fail "sdk-smoke binary missing at $out"
printf 'KUMO sdk-smoke: %s\n' "$out"
