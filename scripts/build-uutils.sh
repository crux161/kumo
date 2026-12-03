#!/usr/bin/env bash
#J973_r39_001
# Build the pinned uutils coreutils multicall binary (toolchain/uutils/SOURCE.lock) with an
# assembled NIMBUS SDK and install build/uutils/{coreutils.elf,utils.txt} so `cargo xtask image`
# stages /bin/coreutils plus one `#!` stub per utility (PLAN/029).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SDK="${1:-$ROOT/build/nimbus-sdk/stage/nimbus-sdk-0.1.0+abi5-macos-arm64}"
OUT="$ROOT/build/uutils"

if [ ! -x "$SDK/bin/nimbus-cargo" ]; then
  echo "error: NIMBUS SDK not found at $SDK" >&2
  echo "       assemble it first with ./scripts/nimbus-sdk.sh or pass its path as \$1" >&2
  exit 2
fi

STAGE="$(mktemp -d "${TMPDIR:-/tmp}/kumo-build-uutils.XXXXXX")"
trap 'rm -rf "$STAGE"' EXIT

python3 "$ROOT/toolchain/uutils/port.py" --sdk "$SDK" --out "$STAGE/out" ${UUTILS_CARGO_HOME:+--cargo-home "$UUTILS_CARGO_HOME"}

mkdir -p "$OUT"
cp "$STAGE/out/coreutils.elf" "$STAGE/out/utils.txt" "$STAGE/out/source.json" "$STAGE/out/kumo.diff" "$OUT/"
shasum -a 256 "$OUT/coreutils.elf"
echo "build-uutils: installed $OUT/coreutils.elf ($(wc -l < "$OUT/utils.txt" | tr -d ' ') utilities)"
