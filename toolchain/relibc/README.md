<!-- j508 -->
<!-- j509 -->
<!-- j736 -->
<!-- j738 -->
<!-- j740 -->
<!-- J973_r39_001 -->
# KUMO relibc overlay

PLAN/029 (uutils) adds the following. Spawn runs `#!` scripts: the interpreter is run as
`interpreter [arg] script args...`, a `#!` line is read up to 256 bytes, and at most 4
interpreters may be nested, as on Linux. `readlinkat` answers EINVAL ("not a link") for a
path that exists, because KUMO has no symbolic links. `fpath` returns a file or directory
descriptor's recorded path. Opening a directory with O_PATH gives a directory record, so
`realpath` works. `lutimes` takes the `utimensat` path. `posix_fadvise` validates its
arguments and then does nothing. `sethostname` answers EPERM. — TEAL, 2026-12-02 (J973_r39_001)

J973_r39_002: writes to a pipe made by `pipe2` set `CHANNEL_WRITE_BOUNDED`, as do writes
to a local socket. A pipe made by a relibc parent counts too. A full reader parks the writer,
and O_NONBLOCK gets EAGAIN instead. Sora's capture channels stay unbounded until Sora drains
finite children continuously. — TEAL

G7m's static build-ID proof exposed upstream ELF typedefs with the wrong width:
`Elf64_Word` and `Elf64_Sword` were 64 bits. The overlay makes them 32 bits;
`Xword`/`Sxword` remain 64 bits. The consumer pins ELF64 header/program/note sizes
and validates the running note against llvm-readelf (J740). — SAKER, 2026-10-31

G7m enables relibc's pinned openlibm implementation (`math_libm`) and adds
`open_memstream` for Mesa's compiler diagnostics. The memory writer uses C-owned
storage, publishes its buffer on flush/close, preserves seeks and zero-filled
holes, and returns ownership to the caller for `free`. It creates no descriptor;
`fileno` refuses with `EBADF`. The SDK installs the pinned openlibm headers and
generates math constants/classification declarations usable from both C and C++.

```sh
scripts/relibc-headers.sh
python3 scripts/mesa-libc-smoke.py --run
```

The QEMU proof covers growth, overwrite, seek, holes, empty streams, close/free,
invalid operations and the 26 measured math exports. The C++ regression also
passes; the remaining Mesa link gaps are DRM/synchronization and build IDs.
Implementation and acceptance decisions — SAKER, 2026-10-31 (J738).

G7l's C++ acceptance adds a nonzero initialized TLS variable. It exposed a
static-startup bug: `STATIC_TCB_MASTER.offset` used the segment's rounded size,
so the initial `.tdata` bytes were copied past their variant-I location on KUMO
AArch64. The KUMO overlay now uses offset zero for that path. The existing smoke
checked zero-filled TLS and did not expose the misplaced initializer. The C++ proof exercises the repaired initializer; the scheduled thread/TLS
regression also passes its TLS and C startup checks. Its later deferred-timer
fault reproduces with the old libc and unchanged kernel (J736). — SAKER, 2026-10-31 (J736)

KUMO keeps the audited upstream tree pristine at `vendor/relibc` and applies
`kumo.patch` plus `overlay/` to an ephemeral source tree. This makes the
upstream pin reviewable and prevents local platform work from being confused
with Redox-owned source.

Run:

```sh
git submodule update --init --recursive vendor/relibc
./scripts/relibc-check.sh
```

I-a2 runs relibc's own startup path on KUMO. `_start` hands the finite bootstrap
channel and `main` to `__relibc_kumo_start`, which drains the capability set,
copies the granted argv VMO, and lays it out as the SysV initial-process image —
`argc`, `argv`, an empty `envp`, and an auxiliary vector whose
`AT_PHDR`/`AT_PHENT`/`AT_PHNUM` come from the running image's own mapped ELF
header. Upstream `relibc_start_v1` then owns TLS activation, stdio, the init
arrays, `main`, and exit. I-a3 adds the per-process FD table and file I/O: a
granted `kumo-vfs` channel backs `openat`/`read`/`close`, so C `fopen`/`fread`
name real files. Gate I-a is closed; expansion since then is demand-driven, one
failing libc call at a time (`DESIGN/008 §1.4`), and `read` on a granted input
channel was the first — a channel answers zero once its writer is gone, which is
end of file with no translation. Live paths are startup, the FD table, channel
reads and writes, file reads, process exit, anonymous allocation over
kernel-placed VMOs, and the futex pair; every other required `Pal`, `PalEpoll`,
`PalPtrace`, `PalSignal`, and `PalSocket` method remains an explicit `ENOSYS`,
inert value, or diverging trap.

`envp` is empty on purpose rather than stubbed: KUMO grants no environment
capability, and synthesising one would be ambient authority wearing a POSIX name.

A stream that was not granted leaves its descriptor **closed**, never aliased onto
one that was. A program that reads an fd 0 it never received fails, rather than
quietly reading somewhere else.

The check produces a static AArch64 smoke image at
`target/relibc-smoke/relibc-smoke`. `cargo xtask image` packages it as
`bin/relibc-smoke`, `etc/autoexec` runs it at every boot, and the shell exposes
it with arguments:

```text
[MUREX> relibc i-a3
relibc: C runtime smoke
fatfs starting
fatfs: serving
relibc: argc=2
relibc: argv[0]=relibc
relibc: argv[1]=i-a3
relibc: tls=17 errno=9 tls@0x10011000 image@0x220000
relibc: stderr channel -> OK
relibc: fopen+fread /HELLO.TXT (6 bytes) -> hello!
relibc: absent path refused errno=2
relibc: stdin read 17 bytes -> "a line from sora" then EOF
relibc: startup+printf+argv+tls+calloc+file+stdin -> OK
```

The `tls@`/`image@` pair is the point of that line: the thread-local lives in the
mapped TLS block reached through `tpidr_el0`, not in the program image, and
`errno=9` is `EBADF` arriving through relibc's own `#[thread_local]` storage.

The `fatfs` lines are a private filesystem server, spawned for this launch alone:
its whole authority is a read-only alias of the backing VMO, and it exits when
its one client's channel closes.

That program is still header-free deliberately. Gate I-a is closed, but a C
program that `#include`s `<stdio.h>` needs the installed header set and a
`--sysroot`, which belong to the SDK (gate I-d), not here.

The overlay temporarily selects relibc's Linux AArch64 C data layouts and
numeric header constants. It does not select the Linux platform module or issue
Linux syscalls. Any constant becomes KUMO ABI only when a later slice exercises
and accepts the corresponding interface.
