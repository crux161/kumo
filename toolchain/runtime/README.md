# Native runtime: NR0 reference and NR1a process context

PLAN/030 and DESIGN/008 §1.3 require full native runtime parity with the role of
redox-rt. The source pin and inventory here keep all reference configurations and
operations visible while bounded implementations land. No native fork/exec or
full signal/crash parity is claimed by NR1a.

`SOURCE.lock` pins redox-rt and generic-rt at the existing relibc revision.
`reference-inventory.json` accounts for every public declaration, public field,
assembly export and cfg attribute in those source files. `parity.json` assigns
ownership, current gaps and acceptance requirements. The source scanner masks
Rust comments and literals, checks every public token and refuses unknown public
syntax. It is a source coverage check, not a type checker or behavioral proof.

```sh
python3 toolchain/runtime/inventory.py
python3 -m unittest discover -s toolchain/runtime -p test_inventory.py
```

The reference includes both proc feature configurations and all four reference
architectures. NIMBUS runtime proofs are tracked independently for arm64 and
x86_64. Missing runtime support remains an open parity row. Crash dumping is an
explicit additional row; a panic log does not satisfy it.

## NR1a ownership and linking

Process identity, parent identity, cwd storage/locking and path normalization
are implemented in `userland/kumo-rt/src/process*.rs`.

- `process_state.rs` owns one allocation-free process context. The libc build
  stages it and `process_path.rs` verbatim, so its native C/POSIX entry points
  operate on that context.
- A kumo-target kumo-rt consumer uses the versioned `__kumo_rt_*_v1` C bridge.
  It does not compile another context owner. Rust std and libc therefore observe
  the same pid, parent and cwd even when kumo-rt is linked as a Rust dependency.
- Bare runtime programs compile the same owner directly. They can install their
  authorized startup state without depending on libc. This target choice is
  explicit; no libc dependency cycle or new allocator is introduced.

The bridge uses scalar identities, pointer/length byte ranges, and signed
results: nonnegative length/success, -1 uninitialized, -2 short buffer, -3 invalid
path/range. Cwd bytes exclude the trailing NUL. C adapters add their normal C ABI
behavior and errno mapping. Source/SDK pins bind the v1 bridge and consumers.
No kernel ABI or startup wire format changes in NR1a.

Libc startup publishes the process context after environment/TLS setup and
before application code. An explicit startup cwd wins over the PWD fallback.
State commits normalize absolute paths, reject invalid/oversized input without
modifying cwd, and serialize readers/writers. Lazy initialization cannot replace
a concurrent chdir. The state setters are adapter operations; filesystem lookup,
permission checks and grant delegation stay with their existing owners.

The inherited 255-byte cwd bound and signed-pid range/fallback are preserved and
remain explicit parity gaps. FD tables, process creation/reaping, signal state,
thread/TLS management, fork/exec state repair and dump production have not yet
moved. Future fork must repair the copied context lock and reset the child's
identity; copying this state alone is not an implementation of fork.

## Native context proof

```sh
python3 scripts/native-runtime-context-smoke.py --sdk /path/to/sdk --out /new/evidence
# With the board connected, the same programs via the installed SDK deploy/status tools:
python3 scripts/native-runtime-context-smoke.py --sdk /path/to/sdk --out /new/metal-evidence --target opi5
```

The proof builds a standalone C program, a mixed Rust std/libc/kumo-rt program,
and a bare no_std program from SDK sources. It checks state visibility in both
directions, constructor-time initialization, normalized paths and relative I/O,
invalid/short-buffer operations, concurrent readers/writers, child inheritance
and isolation. The child deliberately receives a conflicting PWD fallback.
Symbol checks require one libc owner, no owner definitions in the kumo-target
runtime archive, and a direct owner in the bare runtime archive. QEMU/metal
results and failures remain in separate evidence directories.

In addition to the SDK's normal prerequisites, the bare proof uses the installed
stable Rust `aarch64-unknown-none` core/alloc target. It does not use a repository
crate or libc. OPI5 proof additionally needs the existing serial/PXE setup from
`scripts/metal-sh3e.py`. A missing device is not a passed metal gate.

## Next ownership boundary

Move the native startup/process record decoding and resource ownership into the
shared runtime, then the coherent child-record/wait/signal-state boundary. Preserve
the existing hereditary grant, one-heap, descriptor alias and signal behaviors.
Use the inventory to close each required operation with native evidence. Full
NR0 contract closure also needs the concrete FD/delegation, exec commit and dump
protocol designs before their implementation gates can close.
