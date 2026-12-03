# uutils coreutils on KUMO (PLAN/029)
<!-- J973_r39_001 -->
<!-- J973_r39_002 -->

`SOURCE.lock` pins upstream uutils coreutils (MIT) by tag and commit. `port.py` fetches that
commit outside this checkout, applies the KUMO port, and builds one multicall `coreutils`
binary with an assembled NIMBUS SDK:

```sh
scripts/build-uutils.sh            # -> build/uutils/{coreutils.elf,utils.txt,source.json,kumo.diff}
python3 scripts/uutils-smoke.py --out build/verification/<run>/c1-qemu   # or --target opi5
```

`cargo xtask image` stages `build/uutils/` when it exists (`KUMO_UUTILS_DIR=<dir>` picks
another build, `none` omits it; SDK payload images always omit it). The RAM FAT image gets
`/bin/coreutils` plus one 24-byte stub per utility:

```text
#!/initrd/bin/coreutils
```

FAT has no symbolic links, so the stubs use the interpreter line instead. relibc's spawn,
which is KUMO's `execve`, runs `/initrd/bin/coreutils /bin/ls ARGS` for `ls ARGS`, and the
multicall binary picks the utility from the stub's file name. A stub costs one cluster.
`/initrd/bin` is the read-only image mount that every brush session and its children
receive, whether `/` is that image or a RedoxFS root.

## The port

The port is a rule, not a fork. It keeps upstream reviewable at every version bump:

1. Every `target_os = "linux"` in the workspace sources and manifests becomes
   `any(target_os = "linux", target_os = "kumo")`. This is the same rule the SDK applies
   to its admitted crates: KUMO's libc speaks the Linux ABI.
2. `KEEP_LINUX` and `REVERT` exempt the Linux-only kernel interfaces that KUMO lacks:
   procfs (`parse_size`, the `procfs` dependency), `splice`/`vmsplice`/`tee(2)` (`yes`,
   `tee`), `sysinfo(2)` (`sort`'s buffer hint), cgroup quotas (`nproc`), and rustix's
   raw-`getdents64` `RawDir`. Without that last exemption, directories are read through
   `fdopendir` (`rm -r`, `du`, `cp -r`).
3. One hunk: when the multicall binary is run as `coreutils /path/<util>`, it dispatches on
   the file name, as busybox does.

`lock_pins` move the upstream lockfile onto the SDK's admitted versions (nix 0.31.4,
errno 0.3.15, mio 1.2.5). getrandom 0.2.17, which `seq` reaches through `rand 0.8`, is an
SDK admission (J973_r39_001).

## What is in and what is not

The feature list is in `SOURCE.lock`: `feat_common_core` (78 utilities) plus chmod, du,
env, hostname, install, kill, nproc, stat and sync. `excluded` records why the rest of
Tier 1 stays out: no exec-in-place (`nohup`, and `env CMD`), no `pre_exec` fork hook
(`timeout`), no mount table or statfs (`df`), no `/dev/tty` (`more`), no priorities
(`nice`), the passwd database being confined to Sora (`whoami`), and no utmpx (`uptime`).
`grep`, `find`, `diff`/`cmp`, `sed` and `awk` are separate projects, not coreutils.

`yes | head` used to panic the kernel: a fast pipe writer behind a reader that had stopped
grew the kernel's channel inbox until allocation failed. Since J973_r39_002, relibc marks its
pipe writes as bounded. The kernel holds at most 64 messages or 64 KiB in the reader's inbox
and parks the writer until the reader drains it or exits, as a full Linux pipe does. The
C1 harness proves this (`backpressure`).
