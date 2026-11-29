<!-- J961_r27_001 -->
<!-- J962_r28_001 -->
<!-- J963_r29_001 -->
<!-- J964_r30_001 -->
<!-- J965_r31_001 -->
# LLVM for native KUMO — bootstrap libraries and tools

The first native bootstrap slice of PLAN/022 SH9. LLVM's `Support` and `Demangle` libraries
(llvmorg-22.1.8, the same revision as `toolchain/cxx`) are built for `aarch64-unknown-kumo`
against the installed libc++ layer (`toolchain/cxx/build-libcxx.py`) and relibc, and run natively
on KUMO.

SH9-d2 adds all 14 upstream BinaryFormat units as `libLLVMBinaryFormat.a`, with a native proof of
its format, DWARF and metadata helpers. It uses the same revision, libc++ layer, relibc and port.

SH9-d3 builds all 15 TargetParser units as `libLLVMTargetParser.a`, including four tables generated
by the matching LLVM 22.1.8 host `llvm-tblgen`. It closes BinaryFormat's TargetParser dependency.

SH9-d4 builds all 36 Object units as `libLLVMObject.a` and proves native ELF and regular GNU
archive readers. Its general binary/IR factories and writers still need later link components.

SH9-d5 builds all 70 MC units and its three-unit DWARF low-level prerequisite. The native proof
exercises generic MC data-directive streaming and DWARF decoding, with complete component linkage.

SH9-d6 builds all 80 Core IR units and the complete Remarks (11 units) and BitstreamReader
(1 unit) prerequisites. Its native proof constructs, verifies, mutates and prints IR and
round-trips optimization remarks through YAML and LLVM bitstream.

SH9-d7 adds complete AsmParser (4 units), BitReader (5) and IRReader (1) libraries, plus
the real upstream `llvm-dis` executable. Native tools can now read textual IR or bitcode,
and a granted child can run `llvm-dis input.bc -o output.ll`.

SH9-d8 closes Object's complete native component set with MCParser (13 units) and TextAPI
(15 units). Generic binary loading and native indexed archive output are exercised with every
component archive retained. A minimal compiler-rt archive supplies the real cache builtin.

## Sources

`SOURCE.lock` pins the measured closure: 1,443 files, 32,977,521 bytes. SH9-d1's 467 files hold every Support and
Demangle unit; the headers they and the proof include; the Unix layer (`lib/Support/Unix/*.inc`);
BLAKE3's portable and NEON sources (not its x86 SIMD); `third-party/siphash`; the CMake config
templates; and `llvm/LICENSE.TXT`, which also covers SipHash. Each file has its git blob ID and
SHA-256, and `vendor/` holds the exact upstream bytes. The libc++ layer gained four headers LLVM
includes (`<execution>`, `<inttypes.h>`, `<list>`, `<queue>`) in `toolchain/cxx/SOURCE.lock`.

SH9-d2 adds 68 exact upstream files (732,970 bytes): BinaryFormat's CMake source list and all its
units, their measured header/definition closure, and the TargetParser headers they include.
The builder checks BinaryFormat's units against that pinned CMake list. Both builds record the
LLVM inputs their depfiles measured and reject unpinned LLVM files or host system headers;
compiler intrinsic headers are allowed only from the C/C++ drivers' resource directories and
their hashes are recorded separately.

SH9-d3 adds 274 upstream files (13,796,728 bytes): 15 TargetParser units, their measured include
closure and Unix host implementation, the two component/table CMake lists, and 238 TableGen
inputs. The latter include instruction and intrinsic definitions needed to parse the four
upstream target descriptions; this does not build IR, CodeGen or an instruction backend.

SH9-d4 adds 205 upstream files (3,333,189 bytes): every Object unit and its CMake recipe, the
measured headers they require (including MC and IR declarations), and the enum-table recipes
and definitions those headers include. The libc++ layer gains the pinned `<cinttypes>` header.

SH9-d5 adds 141 upstream files (1,504,017 bytes): all MC and DWARF low-level units, both CMake
source lists and their measured header closure. Upstream bytes stay unchanged.

SH9-d6 adds 217 exact upstream files (4,973,488 bytes): Core/Remarks/BitstreamReader sources,
three CMake recipes and the measured header closure. libc++ gains the pinned `<unordered_set>`
header. The same LLVM revision and platform patch apply.

SH9-d7 adds 28 exact upstream files (1,018,211 bytes): all ten reader units, their CMake
recipes and measured headers, plus `llvm-dis.cpp` and its component recipe. No libc++ or
platform patch expansion is needed.

SH9-d8 adds 37 LLVM files (754,752 bytes): all MCParser/TextAPI sources and recipes, plus
seven measured headers. Six compiler-rt files (41,864 bytes), including its licence, add the
unchanged AArch64 `__clear_cache` implementation and header closure. No libc++ or LLVM port
patch changes are needed.

SH9-d9 adds 421 LLVM files (2,526,408 bytes): every DebugInfo DWARF, CodeView, MSF, PDB (without
DIA), GSYM, BTF and Symbolize unit, their seven CMake recipes and the measured header closure.
Each fetched file's blob ID was checked against the pinned revision's tree. libc++abi gains one
pinned unit, `cxa_thread_atexit.cpp` (see `toolchain/cxx/README.md`). No LLVM port patch change is
needed.

SH9-d10 adds 367 LLVM files (7,552,572 bytes): every ProfileData, FrontendHLSL, Analysis and
BitWriter unit and recipe, Analysis's TableGen recipe and its two `.td` inputs, `llvm-as.cpp` and its
recipe, and the measured header closure. libc++ gains the pinned `<cfenv>` header. Each fetched file
was checked against the pinned tree. No LLVM port patch change is needed.

SH9-d11 adds 114 LLVM files (1,818,415 bytes): every unit and recipe of the AArch64 MC libraries
(TargetInfo, Utils, MCTargetDesc, AsmParser, Disassembler), MCDisassembler, CodeGenTypes and
DWARFCFIChecker; the AArch64 target recipe and the `.td` files its MC tables read beyond SH9-d3's;
`llvm-mc`'s two sources and recipe; and the measured header closure. That closure includes some
CodeGen declarations the target's private headers name (headers only).

## The KUMO port (`kumo.patch`)

Applied to a staged copy only, so `vendor/` stays upstream. Every hunk is `__kumo__`-guarded:

- `Unix/Path.inc` `getMainExecutable`: KUMO has no `/proc/self/exe` and no `dladdr`, so `argv[0]`
  is resolved through `getprogpath`, as on OpenBSD and Haiku.
- `Unix/Path.inc` `is_local_impl`: every volume a KUMO process is granted is served by a local
  filesystem server, so the answer is `true`.
- `Unix/Path.inc` `dontNeedImpl`/`willNeedImpl`: VMO mappings take no paging hints, so these are
  no-ops, as on AIX and z/OS.
- `Unix/Program.inc` `Wait`: relibc has `waitpid` but not `wait4` or `rusage`, so it waits with
  `waitpid` and reports no `ProcessStatistics`. Processes are launched with `posix_spawn`
  (SH9-p1, below); KUMO has no fork or exec.
- `TargetParser/Triple.h` and `Triple.cpp`: a KUMO-only `Kumo` OS enum, type-name and exact
  `kumo` spelling recognition. It is appended after existing OS values, which retain their numbers.
  Native tools can parse and normalize their own triple and compute its ELF data layout.

## Configuration (`gen-config.py`)

There is no native CMake run yet, so `gen-config.py` renders the pinned `llvm/Config` templates
with the answers that run would give on relibc. Threads, pthread rwlocks, `sigaltstack`, `sysconf`,
`mmap`, `futimens`, `getrusage`, `strerror_r`, `setenv` and (since SH9-p1) `posix_spawn` are on.
`dlopen`, crash-handler backtraces, zlib, zstd, ICU and iconv are off. The triple is
`aarch64-unknown-kumo`.

## Build and proof

`build-support.py` runs `build-libcxx.py`, verifies every pin, stages the closure, applies the
patch, and renders the config. It then compiles 175 Support units (166 C++, the BSD regex C files
and four BLAKE3 files) and 6 Demangle units into `install/lib/libLLVMSupport.a` and
`libLLVMDemangle.a`, and links `support-smoke.cpp` against them, the libc++ layer and relibc,
refusing any unresolved symbol. The ELF asks for a 4 MiB main stack through `PT_GNU_STACK` (see
toolchain/cxx/README.md, SH9-c6).

The proof covers:

- `SmallVector`, `DenseMap`, `StringMap`, `StringRef`, `Twine`, a 2^100 `APInt`, `APFloat` and
  `formatv`.
- `cl::ParseCommandLineOptions` and `Expected`/`Error` text.
- `sys::path`, and `sys::fs` (`create_directories`, `raw_fd_ostream`, `file_size`,
  `directory_iterator`, `remove_directories`) with `MemoryBuffer::getFile` on the RAM FAT volume.
- SHA-256 (`"abc"`), BLAKE3 (empty input) and xxHash64 (empty input) against their published
  vectors, and `Regex` captures.
- A `DefaultThreadPool` summing 1..100.
- The Itanium demangler on a libc++ name.
- `ConvertUTF8toWide`/`convertWideToUTF8` through `std::wstring`.

```sh
scripts/relibc-headers.sh
python3 toolchain/llvm/build-support.py
python3 scripts/llvm-support-smoke.py --run
python3 scripts/metal-sh9-d1.py --proof build/verification/r14/sh9-d1/llvm-support-smoke
```

This is Support, not a compiler: IR, CodeGen, the AArch64 target, and a native `clang`/`lld`/`rustc`
are later slices. PLAN/014 (SMP) still gates SH9 acceptance.

## BinaryFormat (SH9-d2)

`build-binaryformat.py` uses the same builder to create Support, Demangle and BinaryFormat
archives, then links `binaryformat-smoke.cpp` with no unresolved symbols and a 4 MiB main stack.
No additional KUMO patch is needed. Its proof checks:

- ELF type identification in both byte orders, short/unknown input, archive/Wasm/bitcode/Mach-O
  magic, architecture-name and enum mappings.
- A byte-exact ELF header fixture written, identified, read and removed on the granted RAM FAT
  volume; the file overload's missing-path error.
- DWARF names and reverse lookup, AArch64 CFI, version-dependent form sizes and version gates.
- COFF section-name encoding boundaries, Wasm relocation addends, and XCOFF/DXContainer/SFrame
  tables.
- MessagePack fixed wire bytes, document and YAML round trips, truncated input and EOF.
- Typed AMDGPU metadata acceptance and invalid-type rejection.

```sh
scripts/relibc-headers.sh
python3 scripts/llvm-binaryformat-smoke.py --run
python3 scripts/metal-sh9-d2.py
```

BinaryFormat's upstream link components are Support and TargetParser. The SH9-d2 builder/proof
uses helpers that link with Support/Demangle alone and records TargetParser as unbuilt in that
configuration. Use SH9-d3 below to build the complete dependency set and exercise Mach-O CPU
selection and XCOFF CPU-name normalization.

## TargetParser (SH9-d3)

`build-targetparser.py` builds Support, Demangle, BinaryFormat and TargetParser. Its proof links
both BinaryFormat and TargetParser with `--whole-archive`, without section garbage collection,
so every function in those archives must resolve. No link components remain unbuilt. It retains
the same 4 MiB main stack. The native proof checks:

- The KUMO OS enum, triple parsing/normalization, ELF data layout, process/default triples, and
  upstream's conservative host fallback (`generic` CPU and no detected features).
- Generated AArch64 architecture/CPU/extension tables and ARM parsing, including invalid names.
- Generated RISC-V CPU tables, ISA extensions, ABI selection and invalid-ISA errors.
- Generated PPC features, CPU aliases and X86/LoongArch/CSKY/Xtensa name tables.
- Subtarget feature lists and bitsets spanning multiple words, and AMDGPU architecture names.
- BinaryFormat's formerly unresolved dependencies: ARM parsing, triple architecture names and
  bitness through Mach-O CPU/subtype selection, PPC normalization through XCOFF, plus refusal
  of a non-Mach-O triple with an `Expected` error.

`gen-target-tables.py` requires `llvm-tblgen` **22.1.8**. An incompatible generator fails before
emitting headers. Select it with `--tblgen` or `LLVM_TBLGEN`; default discovery checks
`llvm-tblgen-22`, Homebrew's `llvm@22`, then `llvm-tblgen` on PATH. It generates ARM/AArch64
architecture tables, RISC-V definitions and PPC target features from the pinned descriptions.
Every included `.td` and each primary input must be pinned; LLVM 22's depfile omits the primary
input, so the generator records it explicitly. The manifest records the tool version/hash,
measured inputs and output hashes. The proof runner archives the generated tables too.

```sh
scripts/relibc-headers.sh
python3 scripts/llvm-targetparser-smoke.py --run
# Optional: --tblgen /path/to/llvm-22.1.8/bin/llvm-tblgen
python3 scripts/metal-sh9-d3.py
```

Later slices below add IR, process launch and Object's remaining dependencies. Native
`llvm-mc`/`lld` and PLAN/014's SMP acceptance gates remain open.

## Object ELF/archive readers (SH9-d4)

`build-object.py` builds Support, Demangle, BinaryFormat, TargetParser and all 36 upstream Object
units, checked against Object's pinned CMake source list. No new KUMO patch is needed. It links
`object-smoke.cpp` against the resulting archives, libc++ and relibc with a 4 MiB main stack and
no undefined symbols. Section garbage collection is enabled for this cut.

Object's complete upstream link set also includes **BitReader, Core, MC, IRReader, MCParser and
TextAPI**, which this cut leaves unbuilt and records in its manifest. The proof uses
`ObjectFile::createELFObjectFile` and `Archive::create` directly. The general `createBinary` and
symbolic-file routes, bitcode, other formats, archive/object writers and disassembly await the
remaining components. A compiled archive is not a claim that all its entry points can link yet.

The native proof checks:

- ELF64LE AArch64 identity, section kinds and exact text/rodata bytes, BSS size and alignment.
- Defined/undefined and global symbols, function type, value, size and section association.
- AArch64 ABS64 relocation type/name, symbol, offset and signed addend.
- ELF32BE ARM identity and big-endian data reads. Upstream's `getArch()` reports ARM independently
  of byte order; the typed ELF reader supplies the endian distinction.
- Truncated ELF headers, section-table bounds and invalid symbol string offsets as errors.
- GNU archive member iteration, long names, indexed symbol lookup, absent symbols and truncation
  errors, including parsing both member objects directly.
- Exact file bytes and ELF/archive parsing through `MemoryBuffer::getFile` on the granted RAM
  volume; the temporary files are removed.

`make-object-fixtures.py` assembles `object-fixture.S` on the **host** for AArch64 and big-endian
ARM, creates a deterministic GNU archive and an object with a bad symbol-name offset, and embeds
the input bytes in a generated header. This tests native reading, not native assembly or linking.
The runner archives the original object/archive inputs and their producer versions/hashes.

In Object mode, `gen-target-tables.py` also emits the IR attributes, intrinsic enum, runtime
libcall and CodeGen value-type headers needed to compile Object's sources, using matching
22.1.8 TableGen and the same pinned-input checks. These are definitions, without building the
Core/IR or CodeGen libraries. The manifest records the extra table hashes separately; the proof
runner archives the complete generated include tree. Repeated tables and fixtures are byte-identical.

```sh
scripts/relibc-headers.sh
python3 scripts/llvm-object-smoke.py --run
python3 scripts/metal-sh9-d4.py
```

## MC and DWARF low-level (SH9-d5)

`build-mc.py` builds Support, Demangle, BinaryFormat, TargetParser, MC (70 units) and
DebugInfoDWARFLowLevel (3 units). Both new source lists are checked against their pinned CMake
recipes. MC's four upstream link components are all built. The proof retains the entire MC,
DWARF low-level, BinaryFormat and TargetParser archives with `--whole-archive` and disables
section garbage collection. The resulting ELF has no undefined symbols or unbuilt component
dependencies, and retains the 4 MiB main stack. It uses the same eight matching-version tables
as Object; no additional KUMO patch is needed.

The native proof checks:

- ELF section/symbol uniquing and attributes; absolute/alias expressions, relocatable symbol
  addends, rejection of nonabsolute expressions and division by zero.
- `MCInst` operands and generic data-fixup representation.
- `MCAsmStreamer` assembly text: sections, global labels, integer and byte directives, symbolic
  expressions, ULEB/SLEB directives and alignment. A data-only ELF assembly configuration supplies
  pointer sizes; the required instruction-printer test fixture fails if called. Code emitter and
  assembler backend are absent; no instruction behavior is supplied or tested.
- ELF string-table suffix deduplication and COFF length-prefix/offset bytes.
- DWARF expression decoding and unknown-opcode errors, CFI code/data alignment scaling,
  truncated-CFI errors and the
  unwind-row state machine with CFA and saved-register rules.
- Byte-exact emitted assembly file round trip on RAM FAT, followed by removal.

```sh
scripts/relibc-headers.sh
python3 scripts/llvm-mc-smoke.py --run
python3 scripts/metal-sh9-d5.py
```

This closes MC's library dependency set and proves generic APIs. Target instruction parsing,
encoding, relocation application and object emission need MCParser and a real target backend;
this slice does not provide a native `llvm-mc` executable. Object's reader configuration remains
separate. Upstream's low-level DWARF expression iterator is not a complete operand-bounds
validator; truncated expression operands are outside this proof. The later IR and MCParser
slices below close Object's dependencies; target instruction facilities remain open.
Native `llvm-mc`/`lld` and SMP acceptance remain open; process launching is SH9-p1, below.

## Process launch (SH9-p1)

LLVM's `sys::ExecuteAndWait`, `ExecuteNoWait` and `Wait` launch native KUMO programs the way
clang's driver launches its tools. `gen-config.py` turns `HAVE_POSIX_SPAWN` on, so LLVM never
reaches its `fork` path. relibc's KUMO `posix_spawn` loads the ELF through the parent's
filesystem and passes stdio as channels. `build-process.py` builds Support and Demangle with
`process-smoke.cpp`, which runs the Rust std smoke on the RAM FAT image (`/SMOKE.ELF spawnchild`,
exit 7) three times and checks:

- `findProgramByName("SMOKE.ELF", {"/BIN", "/"})` finds `/SMOKE.ELF`;
- `ExecuteAndWait` returns the child's exit status;
- `ExecuteNoWait` followed by a polling `Wait` (`WNOHANG`) and by a blocking `Wait` both reap
  the child with status 7, and a second wait on a reaped child fails;
- a missing program and a stdout redirect to a file both fail cleanly at spawn time.

The child's stdin is redirected to `/dev/null` (LLVM's empty-path redirect). Its stdout and
stderr are the parent's own. relibc changes for this slice:

- `posix_spawn` accepts `addopen("/dev/null")` on fds 0–2: the child gets no channel there and
  installs `/dev/null` itself, as with Rust's `Stdio::null()`. Other paths return
  `EOPNOTSUPP` for ungranted children. PROPOSAL/027 subsequently supplied fresh hereditary
  child sessions (`KUMO_GRANT=fs`, narrowable to `fs-ro`) and file redirects;
  `scripts/spawn-redirect-smoke.py` proves them through this LLVM process layer.
- `posix_spawn_file_actions_addopen`/`addchdir` copy the caller's path (upstream took ownership
  of it with `CString::from_raw`), and `_destroy` now frees the actions.
- `access`/`faccessat` answer from `stat` instead of `ENOSYS`. KUMO has no users, so the
  filesystem grant is the permission. `X_OK` passes for directories and regular files, since
  spawn runs any readable ELF and FAT stores no execute bits.

```sh
scripts/relibc-headers.sh
python3 scripts/llvm-process-smoke.py --run
python3 scripts/metal-sh9-p1.py
```

## Core IR (SH9-d6)

`build-core.py` builds Support, Demangle, BinaryFormat, TargetParser, Core, Remarks and
BitstreamReader. Every new source list is checked against its pinned upstream CMake recipe.
The proof retains the complete Core/Remarks/BitstreamReader/BinaryFormat/TargetParser archives
without section garbage collection: no undefined symbols and no unbuilt link components.
It keeps the 4 MiB main stack used by the other LLVM proofs.

`gen-target-tables.py` adds `IntrinsicImpl.inc` and all target intrinsic enum headers named by
the pinned IR CMake recipe, using matching LLVM 22.1.8 TableGen. The manifest records their
hashes and every measured `.td` input; the runner archives the generated include tree.
Target intrinsic definitions are needed by IR's intrinsic APIs and auto-upgrade code. They do
not supply an instruction encoder or target backend.

The native proof covers:

- A KUMO module, canonical types and AArch64 aggregate offsets, size and pointer size.
- Branching SSA with a PHI node, its incoming edges and a dominator tree.
- IRBuilder constant folding, replacement/restoration of uses, attributes and the generated
  overloaded `llvm.bswap.i32` intrinsic declaration.
- Verifier errors for a missing PHI predecessor and a wrong return type, followed by successful
  verification after repairs.
- Named metadata and finalized DWARF compile-unit, subprogram, type and source-location metadata.
- YAML and bitstream optimization-remark serialization/parsing with exact semantic equality,
  typed argument decoding, EOF and malformed-input rejection.
- Printed IR with SSA/debug metadata, byte-exact file read-back on RAM FAT and removal.

```sh
scripts/relibc-headers.sh
python3 scripts/llvm-core-smoke.py --run
python3 scripts/metal-sh9-d6.py
```

This is the IR foundation. SH9-d7 below closes textual IR parsing and bitcode reading.
Native bitcode writing, Object's general factories, MCParser, instruction backends, native
compiler tools and SMP acceptance remain later gates.

## IR readers and native llvm-dis (SH9-d7)

`build-irreader.py` builds all AsmParser, BitReader and IRReader units over Core's complete
prerequisites. The library proof retains every component after Support/Demangle with
`--whole-archive` and disables section garbage collection: no LLVM component dependencies
remain unbuilt, and no ELF symbols are undefined. The same builder separately links the
unchanged upstream `llvm/tools/llvm-dis/llvm-dis.cpp` with section GC and its complete link
components. Both ELFs carry a 4 MiB main stack. The tool translation unit uses hosted C++ so
upstream's ordinary `main` has C linkage; libraries keep their freestanding configuration.

`make-ir-fixtures.py` requires matching LLVM 22.1.8 `llvm-as` (set `LLVM_AS` to select it).
It assembles `ir-fixture.ll` on the host and records the producer, source, bitcode and generated
header hashes. This slice proves native bitcode reading; native bitcode writing awaits the
larger BitWriter dependency set.

The native proof covers textual IR parsing and print/reparse, malformed syntax and undefined
SSA diagnostics, eager bitcode reading, lazy function/metadata materialization, bad magic and
truncated input, IRReader's text/bitcode dispatch in memory and through files, and missing-file
errors. Semantic checks cover globals, branching SSA/PHI, function attributes and debug metadata.
It then launches the real native tool with `KUMO_GRANT=fs`, reparses the annotated IR it writes,
checks its LLVM version report through a stdout redirect, and checks a missing-input failure
through stderr. Temporary output files are removed.

The runners use `mtools` (`mformat`, `mcopy`, `mmd`) to prepare a private 40 MiB RAM FAT volume
containing `/DIS.ELF` and the standard boot read fixtures/boot-sector marker. The normal image's 1 MiB free space
cannot hold this host tool. No image-builder, server, kernel or persistent disk change is
needed. The native tool is extracted again on the host to check its exact bytes; the tool,
volume and parent ELF hashes bind the same artifacts to QEMU and metal. Runtime archives and
fixtures are copied to the evidence directory. A successful metal run returns to INDRA login.

```sh
scripts/relibc-headers.sh
python3 scripts/llvm-irreader-smoke.py --run
python3 scripts/metal-sh9-d7.py
```

`llvm-dis` reads LLVM bitcode and emits textual LLVM IR. It supplies no machine-instruction
assembler, optimizer, code generator, linker or native rustc/cargo. SH9-d8 below closes Object's
remaining components (MCParser/TextAPI). BitWriter, real target backends, the native compiler
bootstrap, SMP and measured resource budgets remain later gates.

## Complete Object component set (SH9-d8)

`build-objectfull.py` builds 449 units in 15 LLVM libraries: Support, Demangle, BinaryFormat,
TargetParser, Object, MC, DebugInfoDWARFLowLevel, Core, Remarks, BitstreamReader, AsmParser,
BitReader, IRReader, MCParser and TextAPI. Every component after Support/Demangle is retained
completely, without section GC. Object's full upstream component list is now built: the proof
has no undefined symbols or missing LLVM components and keeps its 4 MiB stack. Older Object
reader mode keeps its earlier dependency boundary.

The complete link first pulled in Support's instruction-cache code and exposed the missing
`__clear_cache` compiler builtin. The builder now supplies it in `libkumo-builtins.a`, compiled
from the pinned, unchanged LLVM compiler-rt implementation. Its normal AArch64 path reads cache
properties, cleans data/instruction cache lines as required, and uses the required barriers.
KUMO already permits those EL0 cache operations through UCI, but the live proof found that
reading CTR_EL0 still trapped. The AArch64 HAL now also enables UCT beside UCI; no syscall or
ABI change is needed. The proof calls the real builtin through LLVM on an unaligned private
buffer and checks the bytes are preserved. The original kernel traps at that CTR_EL0 read.
This does not claim JIT execution, writable executable mappings or SMP instruction-coherence
acceptance.

The runtime proof covers:

- MC lexing of identifiers, directives, integers, strings/comments and a malformed string.
- Generic `createBinary` loading ELF64LE, ELF32BE, ARM64 COFF, arm64 Mach-O and Wasm objects.
- The generic bitcode factory's IR symbolic file, defined symbols and KUMO target triple.
- TextAPI YAML v4 and JSON v5 serialization/parsing, architecture/weak exports, invalid input,
  and Object's TAPI universal/symbolic adapter.
- Native deterministic GNU archive encoding with mixed ELF and bitcode members, long member
  names, indexed symbol lookup and undefined-symbol exclusion; repeated bytes match exactly.
- Error propagation for truncated object formats and unknown magic.
- The upstream archive stream writer writing RAM FAT, exact comparison with the buffer writer,
  owning file-factory read-back, missing-file errors and cleanup.

`make-format-fixtures.py` uses the host compiler to create the COFF/Mach-O/Wasm inputs; existing
object and IR fixture generators supply ELF/bitcode. Their bytes and generated headers are
recorded and reproducible. COFF compilation disables incremental-linker compatibility so the
object timestamp is zero rather than the host wall clock. Machine instructions in those inputs
are produced on the host. The archive bytes are produced natively on KUMO. The archive stream/buffer APIs are tested;
the atomic temporary-file wrapper and thin/external archives are outside this proof.

```sh
scripts/relibc-headers.sh
python3 scripts/llvm-objectfull-smoke.py --run
python3 scripts/metal-sh9-d8.py
```

This closes the Object library dependency set. It does not supply a native `llvm-ar` (its upstream
recipe also needs target components and driver libraries), a machine assembler, optimizer,
code generator, linker, or native rustc/cargo. Native BitWriter prerequisites, real target
instruction/codegen facilities, the compiler bootstrap, SMP and measured budgets remain open.

## Debug information (SH9-d9)

`build-debuginfo.py` builds 636 units in 22 libraries: SH9-d8's complete Object closure plus
DebugInfoDWARF (29), DebugInfoCodeView (40), DebugInfoMSF (4), DebugInfoPDB (93: 40 top-level and
53 `Native/`), DebugInfoGSYM (14), DebugInfoBTF (2) and Symbolize (5). PDB's `DIA/` sources need
Microsoft's DIA SDK (`LLVM_ENABLE_DIA_SDK` is off), so the builder checks PDB against its pinned
list of top-level and `Native/` units. Every component after Support/Demangle is retained whole
without section GC; no link component is unbuilt and the ELF has no undefined symbols. GSYM's
conversion pulls in LLVM's `Parallel.cpp`, the first `thread_local` with a destructor in these
links, which needed `__cxa_thread_atexit` from libc++abi.

`make-debuginfo-fixtures.py` compiles and links two inputs on the host from this directory by file
name, under a fixed compilation directory `/kumo`, so the bytes depend on neither the checkout nor
the working directory:

- an AArch64 ELF with DWARF 5 (`debuginfo-fixture.c`, `-O0` so the `always_inline` call keeps its
  own inlined frame);
- a BPF object with `.BTF` and `.BTF.ext` (`debuginfo-bpf-fixture.c`).

The native proof covers:

- DWARF: the unit's name, directory and version; three subprograms and one inlined site; the line
  table; an address-to-line lookup.
- Symbolize, from the fixture file on the RAM FAT volume: code, two inlined frames (`kumo_twice`
  line 5 inside `kumo_add` line 9) and a data symbol; a missing module is refused.
- GSYM: the DWARF converted by `DwarfTransformer`, encoded, reloaded with `GsymReader`, and the same
  function and inlined lookups; an address outside every function is refused.
- CodeView/MSF/PDB: an arglist and a procedure record written into a PDB (MSF container with info,
  DBI, TPI and IPI streams) on the volume, loaded through `NativeSession`, and the records
  deserialized back. relibc's `mmap` maps no files, so `FileOutputBuffer` uses its upstream
  in-memory fallback.
- BTF: line info and a two-member struct from the BPF object, and Symbolize on the same object.
- Two threads whose `thread_local` destructors run at thread exit.

```sh
scripts/relibc-headers.sh
python3 scripts/llvm-debuginfo-smoke.py --run --tblgen /path/to/llvm-22.1.8/bin/llvm-tblgen
python3 scripts/metal-sh9-d9.py
```

This is native reading and writing of debug information: no `llvm-symbolizer` or
`llvm-dwarfdump` executable yet, no crash-time symbolization in the kernel or Sora, and no
debug info produced by a native compiler. Next: ProfileData, FrontendHLSL, Analysis and BitWriter,
the closure behind a native `llvm-as`.

## BitWriter, Analysis and native llvm-as (SH9-d10)

`build-bitwriter.py` builds 792 units in 26 libraries: SH9-d9's set plus ProfileData (21),
FrontendHLSL (6), Analysis (125) and BitWriter (4). As in upstream's recipe, `ConstantFolding.cpp` is
compiled with `-ftrapping-math`: constant folding relies on host FP exceptions to refuse invalid
folds. The builder records per-unit flags and fails if that flag was not applied. Analysis's
`analysis_gen` table (`TargetLibraryInfo.inc`, `-gen-target-library-info`) comes from its pinned
recipe through `gen-target-tables.py` with the matching LLVM 22.1.8 TableGen. Every component is
retained whole; nothing is unbuilt and the proof has no undefined symbols. The same builder links
the unchanged upstream `llvm-as` (AsmParser, BitWriter, Core, Support) and `llvm-dis` with section
GC, each with a 4 MiB main stack.

The input is SH9-d7's `ir-fixture.ll` and the bitcode the host's LLVM 22.1.8 `llvm-as` makes from it.
The fixture names its `source_filename`, so that bitcode does not depend on the input path. The
proof covers:

- In-process writing with use-list order preserved (as `llvm-as` does): deterministic, and
  byte-identical to the host's bitcode.
- Reading back: the native bitcode reads exactly as the host's bitcode does, and write, read, write,
  read is stable. The reader upgrades an AArch64 datalayout (upstream AutoUpgrade adds the
  `p270`–`p272` address spaces, as host `llvm-as | llvm-dis` does), so the expectation is the module
  the reader makes from the host bitcode, not the text as written.
- A two-module bitcode file with symbol and string tables, both modules listed and parsed.
- Analysis: dominators, LoopInfo, ScalarEvolution's constant trip count (16) and TargetLibraryInfo
  for `aarch64-unknown-kumo`.
- The native tools as granted children on the volume: `llvm-as` writes host-identical bitcode,
  `llvm-dis` turns it back into the same module, `llvm-as --version` reports 22.1.8 through a stdout
  redirect, and malformed IR fails with a diagnostic on stderr.

The runners build a private 48 MiB RAM FAT volume (mtools, as SH9-d7) holding `/AS.ELF` and
`/DIS.ELF`, and check both tools' bytes after copying.

```sh
scripts/relibc-headers.sh
python3 scripts/llvm-bitwriter-smoke.py --run --tblgen /path/to/llvm-22.1.8/bin/llvm-tblgen
python3 scripts/metal-sh9-d10.py
```

Textual IR to bitcode and back now runs entirely on KUMO. No optimizer pass pipeline, target code
generator, linker or native rustc/cargo yet. Next: the Passes/Transforms layers toward `opt`, or
a first target (AArch64) MC layer toward a native `llvm-mc` (SH9-d11, below).

## The AArch64 MC target and native llvm-mc (SH9-d11)

`build-aarch64mc.py` builds the AArch64 target's MC layer and `llvm-mc`'s closure: Support,
Demangle, BinaryFormat, TargetParser, MC, DebugInfoDWARFLowLevel, MCParser, MCDisassembler (5),
CodeGenTypes (1), DWARFCFIChecker (4) and AArch64Info (1), AArch64Utils (1), AArch64Desc (12),
AArch64AsmParser (1) and AArch64Disassembler (2). That is 323 units in 15 libraries. `llvm-mc` needs
neither Object nor Core, so this proof does not link them. Every component is retained whole;
nothing is unbuilt (a recipe's `ADD_TO_COMPONENT` group membership is not a link), and the proof
has no undefined symbols.

- **Tables:** `gen-target-tables.py` (`aarch64_mc_tables`) generates the nine tables the MC layer
  includes, from the pinned AArch64 recipe with matching LLVM 22.1.8 TableGen: asm matcher, both
  asm writers (`-asmwriternum=1`), disassembler, instruction info, code emitter, register info,
  subtarget and system operands. `-gen-register-info` also writes four side tables; all 13 outputs
  are hashed. The CodeGen-side tables (ISel, calling convention, register banks) are not built.
- **Config:** `gen-config.py` takes an MC target list for this component alone. It renders
  `LLVM_TARGET(AArch64)`, the AArch64 asm parser and the AArch64 disassembler, as
  `LLVM_TARGETS_TO_BUILD=AArch64` would. AsmPrinters, TargetMCAs, exegesis and the native-target
  defines stay empty, because their libraries are not built. Every other component renders exactly
  as before.
- **Includes:** the target's sub-libraries get its top directory and generated-table directory on
  the include path, as upstream's recipe gives them.
- **Tool:** the builder links upstream `llvm-mc` (`llvm-mc.cpp`, `Disassembler.cpp`) with section
  GC, expanding its `AllTargets*` groups to the AArch64 libraries
  (10,042,288 bytes).

The reference is the host's LLVM 22.1.8 `llvm-mc` (`make-mc-fixtures.py`). It assembles
`mc-fixture.s` (integer and memory ops, writeback, `movz`, `adrp`/`:lo12:` and `bl` relocations,
SIMD, a system register, a local branch, data with an absolute relocation) for `-triple=aarch64`,
and disassembles that object's `.text` bytes. The proof covers:

- The registry finds AArch64 for `aarch64-unknown-kumo` (`aarch64`, `arm64`, `aarch64_be` and the
  rest registered), with an asm parser and backend.
- In-process: the 13 instructions decode with the native disassembler, print as the host printed
  them, and re-encode with the native code emitter to the same bytes with no fixups. An invalid
  word is refused.
- Native `llvm-mc` as a granted child on the volume assembles the fixture to the host's exact ELF
  object, for `aarch64` and for `aarch64-unknown-kumo`. It disassembles the `.text` bytes to the
  host's exact text, reports LLVM 22.1.8 with the AArch64 targets, and rejects an unknown mnemonic.

```sh
scripts/relibc-headers.sh
python3 scripts/llvm-aarch64mc-smoke.py --run --tblgen /path/to/llvm-22.1.8/bin/llvm-tblgen
python3 scripts/metal-sh9-d11.py
```

KUMO now assembles and disassembles AArch64 natively. Still open: an AArch64 code generator
(CodeGen, SelectionDAG/GlobalISel, the AsmPrinter), the optimizer, a linker (`lld`) and native
rustc/cargo.


## Native AArch64 code generation and optimization (TASK/002, SH9-d12)

`build-codegen.py` extends the shared builder through CodeGen, SelectionDAG,
GlobalISel, AsmPrinter, the AArch64 code generator and the Transforms/Passes
closure. Passes explicitly links CodeGen and GlobalISel, so its default<O2>
proof cannot close as an independent Transforms-only library slice. The upstream
`llc`, `opt` (including OptDriver) and `llvm-mc` sources are linked unchanged.
The source and header additions extend the existing LLVM 22.1.8 pin.

Every listed unit, including CodeGen's LiveDebugValues and AArch64's GISel
subdirectories, is built. The separate `whole-closure.elf` link retains the
complete component archives and must have no undefined symbols. The executable
proof uses section GC to reduce boot memory. Both link maps and the complete
closure's hash are retained. The rendered AArch64 asm-printer registration is
exclusive to this component; earlier components keep their prior configuration.

The matching TableGen reads the pinned multiline AArch64 recipes, including all
four combiner selections, and OpenMP's declaration/implementation recipes. All
inputs and generated outputs are recorded. The public native-target defines,
TargetMCA and exegesis remain disabled.

The private RAM FAT volume carries native llc, opt and llvm-mc. Two fixtures
include loops, external calls and relocations. The proof first emits an AArch64
ELF object through TargetMachine in process, then requires native llc's assembly
and objects and native opt's default<O2> textual IR to match host LLVM 22.1.8
byte for byte. Native llvm-mc must match the host reassembly of both generated assembly files.
For the loop fixture, that object must also equal direct llc object emission.
The debug fixture differs between direct emission and reassembly on the host too. Input comes from stdin so checkout paths cannot affect output.
The host references explicitly use aarch64-unknown-none. The QEMU proof uses
2 GiB for the two 71 MiB tools, llvm-mc and their private volume. Final SH9
RAM and disk acceptance budgets remain open. The FAT32 fixture size follows the
tool sizes, with 512-byte clusters. Profiling the large executables exposed
fatfs image-window thrashing between FAT metadata and file data. The server now
retains the image-base window beside its sliding data window, bounded to two
16 MiB mappings, with the client window placed beyond both slots. Every write
still reaches the authoritative granted VMO. Host tests cover alternating reads,
unaligned image bases, window boundaries, tails and invalid offsets.

```sh
scripts/relibc-headers.sh
python3 scripts/llvm-codegen-smoke.py --run --tblgen /opt/homebrew/opt/llvm@22/bin/llvm-tblgen
python3 scripts/metal-sh9-d12.py
```

This closes TASK/002's tool gate only after both execution proofs pass. Native
rustc/cargo, SMP and measured acceptance budgets remain SH9 gates. — KESTREL 2026-11-29


## Native ELF linker (TASK/003, SH9-d13)

`build-lld.py` adds all 41 upstream ELF-port units (including every Arch source),
13 Common units, LTO, DTLTO and Option to the existing CodeGen closure. Extensions
was already built for opt. All libraries are retained in the separate whole-link
check, and every tool/proof must have zero undefined symbols and no unbuilt
link component. LLD's license and source closure extend the same LLVM 22.1.8 pin.

The small KUMO `lld-main.cpp` uses LLD's public lldMain API with the ELF driver,
as recommended by TASK/003. It preserves the `ld.lld` flavor name even when the
file is `/LD.ELF` on the private FAT volume. Library sources remain unchanged;
the multi-call driver's COFF, MachO, MinGW and Wasm ports are outside this slice.
Version headers render the pinned release honestly, with no VCS revision claim.
Options.inc is generated from the pinned ELF recipe by matching TableGen.
The static link binds LLVM's optional weak TLS constructor for threadIndex to
its ABI null address, after verifying the pinned unsigned constant initializer.
No constructor body is substituted. A four-worker link exercises the real TLS
path and must preserve the exact output bytes. The manifest records the binding.

The host reference is `/opt/homebrew/opt/lld@22/bin/ld.lld` (22.1.8), retaining
its symlink basename for flavor dispatch. It is distinct from the linker used to
build the native programs. Reference and native links use identical relative
inputs, scripts and flags, with `--threads=1`. The proof uses its private volume
root, matching relibc's AT_FDCWD semantics; chdir remains unsupported. Both scripts discard `.comment`,
including vendor-specific linker identification; executable links omit build IDs.
This keeps the comparisons about identical controlled link inputs and options.

The proof first runs native llvm-mc on two assembly files with cross-references
and AArch64 relocations, requiring host-identical objects. Native ld.lld must
produce the host's exact relocatable object and static executable. Undefined,
duplicate and missing inputs must fail with diagnostics. Finally, posix_spawn
and waitpid run the natively assembled and linked executable and require exit
status 42. The files and executable live only on the private RAM FAT volume.

```sh
scripts/relibc-headers.sh
python3 scripts/llvm-lld-smoke.py --run --tblgen /opt/homebrew/opt/llvm@22/bin/llvm-tblgen
python3 scripts/metal-sh9-d13.py
```

LTO libraries are linked completely but bitcode/LTO linking is not exercised by
this first ELF proof. Other linker flavors, compressed debug data, native
rustc/cargo, SMP and final RAM/disk acceptance remain open. — KESTREL 2026-11-29
