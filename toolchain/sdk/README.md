# NIMBUS SDK: C, C++ and Rust

The SDK targets `aarch64-unknown-kumo` on an Apple Silicon Mac. Install Python 3,
Homebrew `llvm@22` and `lld@22` (`brew install llvm@22 lld@22`), and QEMU to run programs.
The compiler and archive drivers use the versioned `/opt/homebrew/opt` kegs and refuse
other LLVM major versions. CMake, Meson >= 1.3, Ninja, and pkg-config are optional build tools.

## Install

```sh
brew install llvm@22 lld@22 qemu            # cmake ninja meson pkg-config: optional
rustup toolchain install nightly-2026-06-22 --profile minimal   # for Rust only
shasum -a 256 -c nimbus-sdk-0.1.0+abi4-macos-arm64.tar.xz.sha256
mkdir -p ~/NIMBUS
tar -xf nimbus-sdk-0.1.0+abi4-macos-arm64.tar.xz -C ~/NIMBUS
SDK=~/NIMBUS/nimbus-sdk-0.1.0+abi4-macos-arm64
```

macOS's own `tar` unpacks the `.tar.xz` with no extra tool, and macOS's `/usr/bin/python3`
is enough to run the SDK's Python drivers. The SDK is relocatable: any directory works, and
nothing outside it is written at install time. `NIMBUS-SDK.json` lists every installed
file's size, mode and sha256.

The compiler drivers accept normal clang arguments, including separate compilation,
dependency files, response files, objects, archives, `-I`, `-D`, and `-o`:

```sh
SDK=/path/to/nimbus-sdk-0.1.0+abi4-macos-arm64
"$SDK/bin/nimbus-cc" -c hello.c -o hello.o
"$SDK/bin/nimbus-cc" hello.o -o hello
"$SDK/bin/nimbus-c++" hello.cpp -o hello-cxx
"$SDK/bin/nimbus-run" ./hello
```

`-c`, `-S`, `-E`, dependency-only and syntax checks never link. Executable links add
the SDK's startup, linker script, and static runtimes; C++ includes libc++, libc++abi
and libunwind. Shared libraries are unsupported. The main thread's stack defaults to
1 MiB; override with `KUMO_STACK_SIZE` (bytes) or `-Wl,-z,stack-size=2097152`.
`nimbus-ld` accepts ordinary lld arguments; supply `relibc/lib/crt0.o` yourself when
linking a C program directly. `-r` produces a relocatable object without startup/runtime
injection or stack editing. `nimbus-ar`, `nimbus-ranlib`, `nimbus-nm`, and `nimbus-strip`
use LLVM 22. The corresponding `kumo-*` names are compatibility symlinks and accept the
same arguments. The old SDK spelling `kumo-cc out.elf source.c` becomes
`kumo-cc source.c -o out.elf`; the repository's `scripts/kumo-cc.sh` is unchanged.

For CMake:

```sh
cmake -S . -B build -G Ninja \
  -DCMAKE_TOOLCHAIN_FILE="$SDK/share/cmake/nimbus.toolchain.cmake"
cmake --build build
```

For Meson:

```sh
meson setup build --cross-file "$SDK/share/meson/nimbus-aarch64.ini"
meson compile -C build
```

Both files locate the SDK relative to themselves. Cross-compiled configure probes are
not executed on the Mac. Run the resulting executable explicitly with `nimbus-run`.
The runner returns the program's actual wait status. A timeout returns 124; a launcher
failure without a valid status record returns 125. Boot completion is not a success result.

`nimbus-pkg-config` searches the SDK's `lib/pkgconfig` instead of the host's built-in
package directories. It provides `nimbus-libc` and `nimbus-libcxx`; `PKG_CONFIG_PATH`
may add your own target packages. For example, use `dependency('nimbus-libc')` in Meson
or `pkg_check_modules(... IMPORTED_TARGET nimbus-libc)` with CMake's FindPkgConfig.
Their paths remain relative to the `.pc` file and work after moving the SDK.

For Rust, install `nightly-2026-06-22` with rustup, then source the SDK environment
from bash or zsh:

```sh
. "$SDK/env.sh"
cargo build --target aarch64-unknown-kumo
# Or let the convenience command select the target:
nimbus-cargo build --release
```

Programs use plain `fn main()`. No `include!` or `restricted_std` feature is needed,
including in third-party dependencies. The SDK's `cargo` entry point supplies the
pinned nightly and config; its rustc wrapper applies the prebuilt sysroot only to
KUMO target crates. Host build scripts and proc macros use the host sysroot. User
`RUSTFLAGS` are preserved. The named target is internally normalized to the JSON
spec used to build std, as required by this nightly's target identity checks.
For POSIX sh, set `NIMBUS_SDK_ROOT` before sourcing `env.sh`.

Std programs use one heap: std's `System` allocator through relibc malloc. The linker
rejects an ELF containing kumo-rt's `KumoHeap` allocator (`kumo_rt::ALLOC`); leave its
`global-allocator` feature disabled. This check first links with symbol pruning disabled,
then lets lld apply the original strip/discard/retain options after verification.

Crates.io is available by default. The SDK patches `libc` with its mechanically
admitted 0.2.185 crate (`libc = "=0.2.185"` selects this pin). A dependency requiring
a newer libc needs a separately admitted version; the SDK does not rewrite it.
`--offline` selects the shipped vendor closure, including the pinned serde/serde_json
derive example. It works with an empty Cargo home. To use additional crates offline,
vendor your project's closure and supply Cargo's source configuration. The old
`KUMO_GLUE` include remains available for one version; the startup archive is extracted
only when the application's own symbols do not already supply it.

`examples/hello-deps` round-trips JSON with serde derive, writes/reads/removes a file,
spawns a child with exit code 42, sleeps on a std thread, and calls the admitted libc.
Build it with the commands above, then grant a disposable scratch filesystem:

```sh
nimbus-run --fs target/aarch64-unknown-kumo/debug/hello-deps
```

With `--fs`, the program also appears at `/SMOKE.ELF` inside that disposable filesystem
so it can spawn itself. The program and all filesystem changes are discarded after
the run. `--file HOST:GUEST` stages files (including long names and nested directories)
and grants this disposable filesystem. The default program has no filesystem grant.
Use `--` to separate program arguments from runner options; spaces and empty arguments
are preserved. The current target ABI limits argv to 16 strings / 256 packed bytes.

```sh
nimbus-run --file ./input.txt:/data/input.txt --timeout 120 ./program -- "an argument" ""
```

`LICENSES/index.json` inventories copied upstream notices and attribution, including
the Rust library copyright inventory and the shipped vendor closure. Debug sections
are stripped from ELF/archive files while retaining Rust metadata, link symbols and
unwind data; `share/doc/nimbus-sdk/STRIP.json` records the measured savings.
`HOST-REQUIREMENTS.json` records the macOS deployment floors of the pinned tools used
to build this artifact. This build declares macOS 27.0 because those installed LLVM 22
kegs advertise that floor, and was tested on macOS 27.0; older systems are not claimed.

For producers, `scripts/nimbus-sdk.sh --check-repro` builds twice with empty target,
sysroot and image trees at fixed source paths, compares complete manifests, and only
then packs the archive. Original build caches are parked/restored; each clean build's
outputs and a ledger remain under `build/nimbus-clean-builds/` and the output directory.
UEFI PDB emission is disabled for the SDK build; its unused CodeView identity otherwise
varies across cold links even with SOURCE_DATE_EPOCH. The SDK ships no PDB files.

Build-system reference: [CMake toolchains](https://cmake.org/cmake/help/latest/manual/cmake-toolchains.7.html),
[Meson cross compilation](https://mesonbuild.com/Cross-compilation.html), and
[Meson relocatable machine files](https://mesonbuild.com/Machine-files.html).
