#!/usr/bin/env bash
#J972_r38_001
# Build the pinned native reedline `brush` binary (toolchain/brush/SOURCE.lock) with an assembled
# NIMBUS SDK and install it at build/brush/brush.elf so `cargo xtask image` stages bin/brush as
# the default login shell (PLAN/028 NS4).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SDK="${1:-$ROOT/build/nimbus-sdk/stage/nimbus-sdk-0.1.0+abi5-macos-arm64}"
OUT="$ROOT/build/brush"

if [ ! -x "$SDK/bin/nimbus-cargo" ]; then
  echo "error: NIMBUS SDK not found at $SDK" >&2
  echo "       assemble it first with ./scripts/nimbus-sdk.sh or pass its path as \$1" >&2
  exit 2
fi

STAGE="$(mktemp -d "${TMPDIR:-/tmp}/kumo-build-brush.XXXXXX")"
trap 'rm -rf "$STAGE"' EXIT

python3 "$ROOT/scripts/native-shell-brush-smoke.py" \
  --sdk "$SDK" \
  --out "$STAGE/out" \
  --build-only

mkdir -p "$OUT"
cp "$STAGE/out/brush.elf" "$OUT/brush.elf"
shasum -a 256 "$OUT/brush.elf"
echo "build-brush: installed $OUT/brush.elf"
