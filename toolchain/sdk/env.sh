#J968_r34_005
# Source from bash/zsh. POSIX sh users set NIMBUS_SDK_ROOT before sourcing this file.
if [ -n "${BASH_VERSION:-}" ]; then
    NIMBUS_SDK_ROOT="$(cd "$(dirname "${BASH_SOURCE:-$0}")" && pwd)"
elif [ -n "${ZSH_VERSION:-}" ]; then
    eval 'NIMBUS_SDK_ROOT="$(cd "$(dirname "${(%):-%x}")" && pwd)"'
elif [ -z "${NIMBUS_SDK_ROOT:-}" ]; then
    echo 'nimbus: set NIMBUS_SDK_ROOT to the SDK directory before sourcing env.sh in sh' >&2
    return 1
fi
export NIMBUS_SDK_ROOT
export PATH="$NIMBUS_SDK_ROOT/bin:$PATH"
export RUSTUP_TOOLCHAIN=nightly-2026-06-22
export RUST_TARGET_PATH="$NIMBUS_SDK_ROOT/targets"
export KUMO_GLUE="$NIMBUS_SDK_ROOT/sysroot/share/kumo/glue.rs"
export CC_aarch64_unknown_kumo="$NIMBUS_SDK_ROOT/bin/nimbus-cc"
export CXX_aarch64_unknown_kumo="$NIMBUS_SDK_ROOT/bin/nimbus-c++"
export AR_aarch64_unknown_kumo="$NIMBUS_SDK_ROOT/bin/nimbus-ar"
