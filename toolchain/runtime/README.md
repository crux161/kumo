# Native runtime: NR0 reference, NR1a context, NR1b launch records, NR1c children and signals, NR1d descriptors
<!-- J976_r43_001 -->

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

NR1b adds `process_record.rs`: the unchanged 279-byte process record (parent
u64 LE, 255 cwd bytes, mask u64 LE, ignored u64 LE), its encoder/decoder, and
bounded 256+23-byte reads with one close on success or read failure. Libc and
bare runtime intake use that source. The v1 `process_record_apply` bridge
validates before publishing parent/cwd or signal outputs; invalid records leave
prior state intact and return -4. Empty/relative cwd and wrong byte lengths are
invalid. Existing launchers emit valid absolute cwd; the maximum 255-byte path
without a terminator remains accepted. Padding after a terminator stays ignored.

Bare `startup` now consumes process records and exposes raw initial signal bits
as `Startup.process_signals`. A fresh process without a record defaults to parent
1 and root cwd; repeated intake never resets an already committed cwd/parent. Environment/PWD decoding remains with libc; bare applications retain
their env/argv capability ownership. Duplicate valid records use the last value;
invalid records cannot overwrite a prior valid record. Signal filtering/delivery
remains the adapter's responsibility. No bare signal engine is claimed.

Bare intake reads up to eight bytes so unsupported four-byte FD records and
malformed simple tags are recognized as multibyte and closed. ChannelRead consumes
and truncates to capacity; a one-byte buffer lost that framing distinction.
`rejected` counts unsupported multibyte/invalid process records. `read_failed`
marks a negative transport result; the current ChannelRead ABI also collapses
some failures to EOF, which this slice does not change. Known simple tags require exactly one byte. Unknown/replaced handles and
the bootstrap close as before; zero-byte messages with transferred handles are
closed and consumed, while EOF has no handle. A failed read transfers no handle;
closing the bootstrap drops remaining queued grants. FD installation remains a
libc adapter.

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
The C parent also launches a bare child, checking parent/cwd/initial signal bits.
Bare fixtures exercise invalid/duplicate records, unreadable record handles,
replaced/unknown capabilities, oversized messages and eight rounds of cleanup.
Symbol checks require one libc owner, no owner definitions in the kumo-target
runtime archive, and a direct owner in the bare runtime archive. QEMU/metal
results and failures remain in separate evidence directories.

In addition to the SDK's normal prerequisites, the bare proof uses the installed
stable Rust `aarch64-unknown-none` core/alloc target. It does not use a repository
crate or libc. OPI5 proof additionally needs the existing serial/PXE setup from
`scripts/metal-sh3e.py`. A missing device is not a passed metal gate.

## NR1c child registry and signal state

`process_child.rs` and `process_signal.rs` hold the next ownership boundary. Libc
stages both verbatim beside `process_state.rs`, which owns one instance of each.
Rust std clients import them through twelve more v1 entries. Bare programs own them
directly.

- **Child registry.** It holds up to 16 children: pid (the process koid), the
  retained process and signal-channel handles, the dispositions the child last
  reported, and the exit code once the kernel reaped it. One spin lock serializes
  every access. No allocator, syscall or callback runs under it. Wait selection and
  removal are one step (`child_reap`): concurrent waiters each get a child at most
  once, and the reaper takes and closes the handles. `wait_status` is the single
  POSIX status encoder. The registry replaces relibc's former unsynchronized
  `static mut` table, which concurrent spawn/wait threads could corrupt. Process
  groups (`waitpid(0)`, `< -1`) are still refused (NR4).
- **Signal state.** It covers the disposition table (handler, flags, mask), the
  pending set, the gating mask (the initial thread's, which process-directed delivery
  honors) and the initial mask. `signal_startup` commits a launch record's mask and
  SIG_IGN set, minus SIGKILL/SIGSTOP. libc and bare startup both call it, so a bare
  child now holds real signal state rather than only raw bits. `signal_deliverable`
  resets an `SA_RESETHAND` handler in the same step it hands it out, and
  `PENDING_TAKE_READY` hands each pending signal out once. All reads are lock-free
  atomics, so the synchronous fault entry can use them after a bad stack.
- **Adapters that stay in libc.** These are kernel waits and port binding, handle
  closing, the signal channel and its handler thread, the fault entry, per-thread
  masks (TLS) and alternate stacks.
- **Behavior changes.** `sigpending` reports the real pending set; it used to
  answer empty while SH6-b queued signals. A `waitpid(-1)` that loses a race
  against another thread's reap re-selects instead of failing with ECHILD.
  `posix_spawn` runs one at a time per process. The descriptor table is still
  unsynchronized, and four spawning threads claimed one slot (EBADF in the proof).

Results: 0 or a pid, `LIVE` 0, `REAPED` 1, -5 invalid signal, -6 registry full,
-7 invalid child/selection, -8 no such child. There is no kernel ABI, wire-format or
heap change. Remaining gaps:

- A registry view lends a handle that a concurrent reaper may close; handles are
  not reference-counted.
- An exited child that has not been reaped is still ESRCH to `kill`.
- Thread-directed pending sets and signal waits are NR4.
- Descriptor calls on different threads can still claim the same free slot. The
  spawn lock only keeps spawns from racing each other.

```sh
python3 scripts/native-runtime-children-smoke.py --sdk /path/to/sdk --out /new/evidence [--target opi5]
```

## Next ownership boundary

Move the remaining argv/env/FD startup adapters into the shared runtime. Preserve
the existing hereditary grant, one-heap, descriptor alias and signal behaviors.
Use the inventory to close each required operation with native evidence. Full
NR0 contract closure also needs the concrete FD/delegation, exec commit and dump
protocol designs before their implementation gates can close.

## NR1d descriptor numbers and flags

`process_fd.rs` owns which descriptor numbers are free, reserved, open or closing, each
descriptor's FD_CLOEXEC, O_NONBLOCK (channel descriptors) and pipe mark, and how many
operations are using it, in one atomic word per slot. Libc stages it verbatim like the
NR1c owners; Rust std clients import ten more v1 entries (`fd_reserve`, `fd_reserve_exact`,
`fd_commit`, `fd_release`, `fd_word`, `fd_set_flags`, `fd_enter`, `fd_leave`,
`fd_close_begin`, `fd_claim_idle`); bare programs own it directly.

- **Numbers.** `reserve` claims the lowest free number by compare-and-swap, *before* the
  VFS or network round trip that fills it, so two threads opening at once can no longer
  be handed the same descriptor (the EBADF race r43 saw). Libc holds the claim as an
  `FdReservation`: `install` writes the slot and commits it open with its flags in one
  step (an O_CLOEXEC descriptor is never visible without FD_CLOEXEC), and dropping it on
  an error path frees the number.
- **What a descriptor names stays in libc.** The `FdSlot` payload (channel, file handle,
  offset, path, epoll set) is written only by the thread holding the number reserved,
  under libc's `FD_LOCK`, or by the operation using an open descriptor. `FD_LOCK`
  serializes close, dup2 and F_DUPFD with the last-alias decisions they make and the
  offset sharing between aliases (J956_r22_001), and the spawn snapshot. Handles are
  closed and services told after it drops.
- **dup2** replaces an open target in place, so its number is never free in between. A
  target that an open in another thread holds reserved stays that open's: `EBUSY`, as on
  Linux. So does a target another thread is using or closing; Linux would replace it and
  let the operation in flight finish on the old file (recorded deviation).
- **Pins (J980_r45_002).** Every libc operation that uses a descriptor (read/write and
  their positioned forms, fstat, fcntl, lseek, getdents, fsync/ftruncate, flock, the
  socket calls, epoll_ctl/epoll_pwait) holds an `FdUse` pin for its duration. `close`
  marks the descriptor CLOSING and returns at once; nothing new can enter it and its
  number is not reused, but what it names stays intact until the last pin drops, and
  that operation finishes the close. A close racing a blocked read therefore neither
  releases the channel under the reader nor lets it write an offset into a reused number.
- **Bare descriptors (J980_r45_002).** `kumo_rt::descriptor` holds what a bare
  program's open numbers name (input/output channel, AF_UNIX stream, null). Startup seats
  a parent's `STARTUP_TAG_FD` and alias records, replays its dup/close/flags redirects and
  closes FD_CLOEXEC descriptors, as libc's intake does. A redirect that opens a file closes
  that number instead (no VFS client in a bare program). `Startup::stdin/stdout/stderr`
  are unchanged.

Proof: `scripts/native-runtime-fd-smoke.py --sdk <sdk> --out <dir> [--target opi5]`.
