# NIMBUS SDK: C and C++

The SDK targets `aarch64-unknown-kumo` on an Apple Silicon Mac. Install Python 3,
Homebrew `llvm@22` and `lld@22` (`brew install llvm@22 lld@22`), and QEMU to run programs.
The compiler and archive drivers use the versioned `/opt/homebrew/opt` kegs and refuse
other LLVM major versions. CMake, Meson >= 1.3, Ninja, and pkg-config are optional build tools.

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
The runner currently reports boot completion; verify the program's own success marker
in its output (per-program exit status is pending PLAN/027 T10).

`nimbus-pkg-config` searches the SDK's `lib/pkgconfig` instead of the host's built-in
package directories. It provides `nimbus-libc` and `nimbus-libcxx`; `PKG_CONFIG_PATH`
may add your own target packages. For example, use `dependency('nimbus-libc')` in Meson
or `pkg_check_modules(... IMPORTED_TARGET nimbus-libc)` with CMake's FindPkgConfig.
Their paths remain relative to the `.pc` file and work after moving the SDK.

Rust builds still use `nimbus-cargo` (alias `kumo-cargo`) and the examples' existing
glue. Plain cargo and plain `fn main` are the next SDK1 slice (PLAN/027 T4–T7).

Build-system reference: [CMake toolchains](https://cmake.org/cmake/help/latest/manual/cmake-toolchains.7.html),
[Meson cross compilation](https://mesonbuild.com/Cross-compilation.html), and
[Meson relocatable machine files](https://mesonbuild.com/Machine-files.html).
