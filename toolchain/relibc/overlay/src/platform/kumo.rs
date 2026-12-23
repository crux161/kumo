//J971_r37_020
//J972_r38_002
//J972_r38_003
//J974_r41_001
//J975_r42_001
//J973_r39_001
//J973_r39_002
//J976_r43_001
//J978_r44_001
//J981_r48_001
//J988_r55_001
//J995_r62_001
// Generated from relibc's Pal traits at the revision pinned by KUMO. I-a1 made
// startup-channel intake, fd 1/2 write, process exit, and retained anonymous maps live;
// I-a2 lays KUMO's capabilities out as the SysV startup view relibc's own start path
// expects. — KESTREL / TIMBERDOODLE

#![allow(deprecated)]

use core::{
    num::NonZeroU64,
    sync::atomic::{AtomicU32, AtomicU64, Ordering},
};

use super::{
    Pal, PalEpoll, PalPtrace, PalSignal, PalSocket,
    auxv_defs::{AT_NULL, AT_PAGESZ, AT_PHDR, AT_PHENT, AT_PHNUM},
    types::*,
};
use crate::{
    c_str::CStr,
    error::{Errno, Result},
    header::{
        bits_sigset_t::sigset_t,
        signal::{sigaction, sigevent, siginfo_t, sigval, stack_t},
        sys_epoll::epoll_event,
        sys_resource::{rlimit, rusage},
        sys_select::timeval,
        sys_socket::{msghdr, sockaddr, socklen_t},
        sys_stat::stat,
        sys_statvfs::statvfs,
        sys_time::{itimerval, timezone},
        sys_utsname::utsname,
        termios::{ECHO, ICANON, ISIG, VMIN, termios},
        time::{itimerspec, timespec},
    },
    iter::NulTerminated,
    ld_so::tcb::OsSpecific,
    out::Out,
    pthread,
    start::Stack,
};

pub struct Sys;

// Staged verbatim from userland/kumo-rt/src by relibc-check.sh. Native libc owns the
// instance; kumo-target kumo-rt clients resolve these same versioned runtime symbols.
#[path = "kumo-runtime/process_state.rs"]
mod runtime_process;
use runtime_process::mounts::{MountTable, MOUNT_PATH_MAX, STARTUP_TAG_BIND, Source};
use runtime_process::normalize_path;
use runtime_process::{child::ChildView, signal::SignalAction};

// ---- J976_r43_001 (NR1c): adapters over kumo-rt's signal state and child registry. ----
// libc keeps the mechanics (kernel waits, handles, the handler thread, fault entry and
// per-thread masks); the state itself has one owner, reached through its v1 entries. — TEAL

fn rt_signal_action(sig: usize) -> SignalAction {
    let mut old = SignalAction::default();
    let _ = unsafe {
        runtime_process::__kumo_rt_signal_action_v1(sig as u32, core::ptr::null(), &mut old)
    };
    old
}

fn rt_signal_handler(sig: usize) -> usize {
    rt_signal_action(sig).handler as usize
}

fn rt_set_signal_action(sig: usize, action: SignalAction) -> bool {
    unsafe {
        runtime_process::__kumo_rt_signal_action_v1(sig as u32, &action, core::ptr::null_mut())
            == 0
    }
}

fn rt_signal_dispositions() -> (u64, u64) {
    let mut out = [0u64; 2];
    let _ = unsafe { runtime_process::__kumo_rt_signal_dispositions_v1(out.as_mut_ptr()) };
    (out[0], out[1])
}

fn rt_child_view(pid: i64) -> Option<ChildView> {
    let mut view = ChildView::default();
    (unsafe { runtime_process::__kumo_rt_child_view_v1(pid, &mut view) } == 0).then_some(view)
}

/// Call `each` with a snapshot of every live child, in registry order.
fn rt_for_each_live_child(mut each: impl FnMut(ChildView)) {
    let mut cursor = 0usize;
    loop {
        let mut view = ChildView::default();
        let next = unsafe { runtime_process::__kumo_rt_child_live_v1(cursor, &mut view) };
        if next <= 0 {
            return;
        }
        each(view);
        cursor = next as usize;
    }
}

const SYSCALL_HANDLE_CLOSE: u64 = 0;
const SYSCALL_CHANNEL_WRITE: u64 = 4;
const SYSCALL_CHANNEL_READ: u64 = 5;
const SYSCALL_VMO_CREATE: u64 = 12;
const SYSCALL_VMO_READ: u64 = 13;
const SYSCALL_VMAR_MAP: u64 = 15;
const SYSCALL_PROCESS_EXIT: u64 = 21;
const SYSCALL_CLOCK_GET: u64 = 26;
/// J947_r13_001: RandomRead(buf, len, flags) -> (status, count), at most RANDOM_READ_MAX bytes.
const SYSCALL_RANDOM_READ: u64 = 67;
const RANDOM_READ_MAX: usize = 256;
/// `Errno::ShouldWait` as the kernel returns it: the CSPRNG was never seeded.
const KUMO_STATUS_SHOULD_WAIT: u64 = (-5i32) as u32 as u64;
const SYSCALL_FUTEX_WAIT: u64 = 28;
const SYSCALL_FUTEX_WAKE: u64 = 29;
const SYSCALL_HANDLE_DUPLICATE: u64 = 1;
const SYSCALL_CHANNEL_CREATE: u64 = 3;
const SYSCALL_PORT_CREATE: u64 = 7;
const SYSCALL_PORT_WAIT: u64 = 8;
const SYSCALL_TIMER_CREATE: u64 = 27;
const SYSCALL_PORT_BIND: u64 = 33;
const SYSCALL_PORT_UNBIND: u64 = 37;
const SYSCALL_VMO_WRITE: u64 = 14;
const SYSCALL_PROCESS_CREATE: u64 = 18;
const SYSCALL_ADDRESS_SPACE_CREATE: u64 = 31;
const SYSCALL_PROCESS_RUN: u64 = 32;
const SYSCALL_HANDLE_KOID: u64 = 34;
const SYSCALL_PROCESS_WAIT: u64 = 35;
const SYSCALL_PROCESS_KILL: u64 = 46;
const SYSCALL_VMAR_UNMAP: u64 = 17;
const SYSCALL_VMAR_PROTECT: u64 = 16;
const SYSCALL_THREAD_SPAWN: u64 = 58;
const SYSCALL_THREAD_EXIT: u64 = 59;
const SYSCALL_THREAD_SELF: u64 = 60;
const SYSCALL_FAULT_HANDLER_SET: u64 = 61;
const SYSCALL_THREAD_YIELD: u64 = 62;

// SH4 spawn constants. The VMAR bits mirror `kumo_abi::VmarFlags`; a child's segments are
// user pages. Rights::ALL for the duplicated standard handles.
const VMAR_EXECUTE: u64 = 1 << 2;
const VMAR_USER: u64 = 1 << 3;
/// Rights for a duplicated standard handle: enough to use the channel end and transfer it
/// into the child, and no more — a duplicate may only narrow its source (the kernel
/// refuses amplification), and Sora's transfers use exactly this subset.
// DUPLICATE | TRANSFER | READ | WRITE. SH6-b: DUPLICATE stays on the copy, or a spawned
// child could never pass its own stdio (or an opted-in filesystem grant) to a child of
// its own: SH4's copies dropped it, which closed a grandchild's fds 1 and 2 and made
// std's startup abort. Nothing widens: duplicating already required DUPLICATE. — TEAL
const RIGHTS_CHANNEL: u64 = 0x1 | 0x2 | 0x4 | 0x8;
const PROCESS_RUN_ASYNC: u64 = 1 << 0;
const PROCESS_RUN_TRANSFER_ARG: u64 = 1 << 1;
/// The child address-space reservation ProcessCreate is given, as Sora gives its children.
const CHILD_VMAR_SIZE: u64 = 0x2000_0000;
/// J972_r38_002 (PLAN/028 NS4): 64 GiB address space + 256 KiB initial stack for
/// `persona-linux-shim`, matching Sora's `PERSONA_WINDOW_SIZE` and the shim's `SPAWN_STACK_SIZE`.
const PERSONA_VMAR_SIZE: u64 = 0x10_0000_0000;
const PERSONA_STACK_SIZE: u64 = 0x4_0000;
/// The child stack arena top, as Sora's loader fixes it.
const CHILD_STACK_TOP: u64 = 0x1001_0000;
const DEFAULT_CHILD_STACK: u64 = 0x4000;
const MAX_CHILD_STACK: u64 = 8 * 1024 * 1024;
const MAX_CHILDREN: usize = runtime_process::child::MAX_CHILDREN;
const PT_LOAD: u32 = 1;
const PT_INTERP: u32 = 3;
const PT_GNU_STACK: u32 = 0x6474_E551;
const ET_DYN: u16 = 3;
/// `ChannelRead` x3: answer `ShouldWait` on an empty inbox instead of parking (SH4; mirrors
/// `kumo_abi::sys::CHANNEL_READ_NONBLOCK`).
const CHANNEL_READ_NONBLOCK: u64 = 1 << 0;
/// Epoll sets this process may hold open at once, and the descriptors each may watch.
/// relibc's `poll` makes one transient set per call; std's piped-output loop watches two.
const EPOLL_SETS: usize = 4;
const EPOLL_ENTRIES: usize = 8;

/// KUMO statuses this backend distinguishes. The whole error space is negative, which is
/// what lets `FutexWake` return a woken count in the same register.
const KUMO_OK: i32 = 0;
const KUMO_SHOULD_WAIT: i32 = -5;
const KUMO_NOT_SUPPORTED: i32 = -8;

const STARTUP_TAG_STDIN: u8 = b'i';
const STARTUP_TAG_STDOUT: u8 = b'o';
const STARTUP_TAG_STDERR: u8 = b'e';
const STARTUP_TAG_ARGV: u8 = b'a';
const STARTUP_TAG_FS: u8 = b'f';
/// J954_r20_001: the mount's session-control channel (kumo-rt `STARTUP_TAG_FS_MOUNT`).
const STARTUP_TAG_FS_MOUNT: u8 = b'm';
/// J972_r38_002 (PLAN/028 NS4): optional read-only VFS session and mount-control channel for
/// `/initrd/bin` (unprivileged userland executables; never `etc/shadow` or system drivers).
const STARTUP_TAG_BIN_FS: u8 = b'b';
const STARTUP_TAG_BIN_FS_MOUNT: u8 = b'B';
/// J981_r48_001: optional VFS session on the removable volume Sora mounted at `/media/<label>`
/// when this process tree's login shell started. The message is `[b'M'][label ...]` (1..=32
/// label bytes) and carries the session; `'N'` carries its mount-control channel (read-write
/// grants only), so spawn can mint each granted child a media session of its own. — TEAL
const STARTUP_TAG_MEDIA_FS: u8 = b'M';
const STARTUP_TAG_MEDIA_FS_MOUNT: u8 = b'N';
/// Sora's `MEDIA_NAME_MAX`: the longest `/media/<label>` component.
const MEDIA_LABEL_MAX: usize = 32;
const STARTUP_TAG_TTY: u8 = b't';
/// J986_r53_001 (PLAN/032 Q3, D4 a): mirror of `kumo-rt`'s `STARTUP_TAG_KLOG` and its read
/// protocol: an admin login's kernel-log channel, which `klogctl` reads through and spawn hands
/// to every child. A read is `[KLOG_OP_READ]` + a reply channel; the reply is
/// `[KLOG_STATUS_OK][len u32 le]` + a read-only VMO of the log, oldest first. — TEAL
const STARTUP_TAG_KLOG: u8 = b'k';
const KLOG_OP_READ: u8 = b'R';
const KLOG_STATUS_OK: u8 = 0;
const KLOG_REPLY_LEN: usize = 5;
/// The kernel's log ring (`kmsg::RING_BYTES`): the most one snapshot holds.
pub(crate) const KLOG_SNAPSHOT_MAX: usize = 64 * 1024;
/// Mirror of `kumo-rt`'s `STARTUP_TAG_NET` (userland/kumo-rt/src/sys.rs). Only `net`
/// launches receive the client end of a `kns1` session channel; absent, sockets do not
/// exist in this process (DESIGN/026 §4). — TIMBERDOODLE
const STARTUP_TAG_NET: u8 = b'n';
/// SH2: mirror of `kumo-rt`'s `STARTUP_TAG_ENV`; the env VMO uses the argv wire
/// format (`[count u32][K=V\0 ...]`) and only an explicit launcher grant sends one.
const STARTUP_TAG_ENV: u8 = b'v';
/// SH6-b: the child's end of its signal channel (PROPOSAL/004's event channel). The
/// spawner keeps the other end; asynchronous signals travel down it and this process's
/// caught/ignored masks travel up it.
const STARTUP_TAG_SIGNAL: u8 = b's';
/// SH6-b: the environment entry that asks a spawn to grant the child a filesystem. Since
/// J955_r21_001 (PROPOSAL/027 P2b) it is hereditary: it stays in the child's env.
const KUMO_GRANT_FS: &[u8] = b"KUMO_GRANT=fs";
/// J955_r21_001: the hereditary marker for a read-only grant.
const KUMO_GRANT_FS_RO: &[u8] = b"KUMO_GRANT=fs-ro";
/// kumo-vfs session-control grant (`SESSION_GRANT`) and its access byte (j924).
const VFS_SESSION_GRANT: u8 = b'S';
const VFS_SESSION_READ_ONLY: u8 = 0;
const VFS_SESSION_READ_WRITE: u8 = 1;
/// J956_r22_001 (PROPOSAL/027 P2c): one replayed spawn file action per startup message: a
/// read-only VMO holding `[kind u8][fd u8][to u8][0][flags u32 LE]` + the path (open only).
const STARTUP_TAG_REDIRECT: u8 = b'r';
/// J971_r37_001 (PLAN/028 NS1): relibc's process record, a read-only VMO holding
/// `[parent pid u64 LE][cwd bytes]`. Only relibc's spawn sends it; any other child closes it
/// as an unknown tag, and a process without it seeds its cwd from `PWD`. — TEAL
const STARTUP_TAG_PROC: u8 = runtime_process::STARTUP_TAG_PROC;
const REDIRECT_OPEN: u8 = 1;
const REDIRECT_DUP: u8 = 2;
const REDIRECT_CLOSE: u8 = 3;
const REDIRECT_OFFSET: u8 = 4;
const REDIRECT_FLAGS: u8 = 5;
const STARTUP_TAG_FD: u8 = b'd';
const STARTUP_TAG_FD_ALIAS: u8 = b'l';
const REDIRECT_HEADER: usize = 8;
/// Paths use the VFS bound; fixed records cross the VMO boundary in bounded chunks.
const REDIRECT_PATH_MAX: usize = VFS_MAX_PATH;
const REDIRECT_MAX: usize = FD_SLOTS * 2;
/// A redirect the child could not open again before `main` (POSIX's failed-exec status).
const REDIRECT_FAILURE_STATUS: u64 = 127;

/// A spawn file action on any admitted descriptor, replayed on the child session in order.
#[derive(Clone, Copy)]
struct Redirect {
    kind: u8,
    fd: u8,
    to: u8,
    flags: u32,
    path: [u8; REDIRECT_PATH_MAX],
    path_len: usize,
}

/// J956_r22_001: the access a spawn with this env grants its child, or None. A marker only
/// grants with the session-control channel in hand (P2b); `fs-ro` wins over `fs`.
fn spawn_grant(envs: &[&[u8]]) -> Option<u8> {
    let mut grant = None;
    for env in envs {
        if *env == KUMO_GRANT_FS_RO {
            grant = Some(VFS_SESSION_READ_ONLY);
        } else if *env == KUMO_GRANT_FS && grant.is_none() {
            grant = Some(VFS_SESSION_READ_WRITE);
        }
    }
    grant.filter(|_| FS_MOUNT_HANDLE.load(Ordering::Relaxed) != 0)
}

/// J956_r22_001: replay the parent's redirects (startup tag 'r') on this process's own
/// session, after stdio is seated and before `main`. A file that cannot be opened again (it
/// was renamed after the parent opened it) ends the process with status 127. — TEAL
fn apply_startup_redirects(vmos: &[u32]) {
    for &vmo in vmos {
        let mut record = [0u8; REDIRECT_HEADER + REDIRECT_PATH_MAX + 1];
        let ok = vmo_read_all(vmo, &mut record[..REDIRECT_HEADER + REDIRECT_PATH_MAX]);
        close_handle(vmo);
        let (kind, fd, to) = (record[0], c_int::from(record[1]), c_int::from(record[2]));
        let flags = u32::from_le_bytes(record[4..8].try_into().unwrap()) as c_int;
        let applied = ok
            && match kind {
                REDIRECT_OPEN => {
                    // The record is zero-padded, so the path is NUL-terminated in place.
                    let path = unsafe { CStr::from_ptr(record[REDIRECT_HEADER..].as_ptr().cast()) };
                    match Sys::openat(crate::header::fcntl::AT_FDCWD, path, flags, 0) {
                        Ok(opened) if opened == fd => true,
                        Ok(opened) => {
                            let seated = Sys::dup2(opened, fd).is_ok();
                            let _ = Sys::close(opened);
                            set_fd_cloexec(fd, flags & 0x80000 != 0);
                            seated
                        }
                        Err(_) => false,
                    }
                }
                REDIRECT_DUP => {
                    let ok = Sys::dup2(fd, to).is_ok();
                    if ok { set_fd_cloexec(to, false); }
                    ok
                }
                REDIRECT_FLAGS => { set_fd_cloexec(fd, flags & 1 != 0); true }
                REDIRECT_OFFSET => {
                    let offset = i64::from_le_bytes(record[REDIRECT_HEADER..REDIRECT_HEADER + 8].try_into().unwrap());
                    Sys::lseek(fd, offset, crate::header::stdio::SEEK_SET).is_ok()
                }
                REDIRECT_CLOSE => {
                    let _ = Sys::close(fd);
                    true
                }
                _ => false,
            };
        if !applied {
            let _ = syscall4(SYSCALL_PROCESS_EXIT, REDIRECT_FAILURE_STATUS, 0, 0, 0);
        }
    }
}

/// J956_r22_001: one redirect as its startup VMO.
fn redirect_vmo(redirect: &Redirect) -> Option<u32> {
    let mut record = [0u8; REDIRECT_HEADER + REDIRECT_PATH_MAX];
    record[0] = redirect.kind;
    record[1] = redirect.fd;
    record[2] = redirect.to;
    record[4..8].copy_from_slice(&redirect.flags.to_le_bytes());
    record[REDIRECT_HEADER..REDIRECT_HEADER + redirect.path_len].copy_from_slice(&redirect.path[..redirect.path_len]);
    let vmo = vmo_create_raw(record.len() as u64)?;
    for (i, chunk) in record.chunks(256).enumerate() {
        if vmo_write(vmo, (i * 256) as u64, chunk.as_ptr(), chunk.len()) != 0 {
            close_handle(vmo); return None;
        }
    }
    Some(vmo)
}

// The `kumo-vfs` wire protocol. relibc is built from its own vendored source tree by a
// separate cargo invocation, so it cannot depend on the `kumo-vfs` crate; these constants
// are the second copy of that protocol and must move with it. The acceptance transcript
// is what proves the two ends still agree. — TIMBERDOODLE
const VFS_OP_OPEN: u8 = 0x00;
const VFS_OP_READ: u8 = 0x01;
const VFS_OP_OPEN_OPTIONS: u8 = 0x02;
const VFS_OP_WRITE: u8 = 0x03;
const VFS_OP_SET_LEN: u8 = 0x04;
const VFS_OP_FLUSH: u8 = 0x05;
const VFS_OP_READ_DIR: u8 = 0x06;
/// The server's inline reply ceiling bounds one listing page; a smaller client buffer
/// would make ChannelRead truncate the page silently, so reads always take this much.
const VFS_READ_DIR_BUF: usize = 1024;
/// Fixed bytes of one listing record: `flags(1) + size(8) + name_len(1)`.
const VFS_DIR_RECORD_HEADER: usize = 10;
/// Record flag: the entry is itself a directory.
const VFS_DIR_RECORD_DIRECTORY: u8 = 1 << 0;
const VFS_OP_MKDIR: u8 = 0x07;
const VFS_OP_UNLINK: u8 = 0x08;
const VFS_OP_RMDIR: u8 = 0x09;
const VFS_OP_RENAME: u8 = 0x0a;
const VFS_OP_STAT: u8 = 0x0b;
const VFS_OP_LINK: u8 = 0x0c;
const VFS_OP_LOCK: u8 = 0x0d;
const VFS_OP_CHMOD: u8 = 0x0e;
const VFS_OP_CLOSE: u8 = 0x0f;
/// Wire length of a close request: `op(1) + handle(4)`.
const CLOSE_REQUEST_LEN: usize = 5;
const VFS_OPEN_READ: u8 = 1 << 0;
const VFS_OPEN_WRITE: u8 = 1 << 1;
const VFS_OPEN_CREATE: u8 = 1 << 2;
const VFS_OK: u8 = 0x00;
const VFS_NOT_FOUND: u8 = 0x01;
const VFS_BAD_HANDLE: u8 = 0x02;
const VFS_IS_DIR: u8 = 0x03;
const VFS_BAD_REQUEST: u8 = 0x04;
const VFS_NO_SPACE: u8 = 0x05;
const VFS_ACCESS_DENIED: u8 = 0x06;
const VFS_IO_ERROR: u8 = 0x07;
const VFS_NOT_DIR: u8 = 0x08;
const VFS_EXISTS: u8 = 0x09;
const VFS_NOT_EMPTY: u8 = 0x0a;
const VFS_WOULD_BLOCK: u8 = 0x0b;
const VFS_NOT_SUPPORTED: u8 = 0x0c;
// J944_r10_001: stat and open replies end in the server's 8-byte file id; the pre-id lengths
// are still accepted and read as id 0. A nonzero id is reported as st_ino on device VFS_DEV.
const VFS_STAT_REPLY_LEN: usize = 20;
const VFS_STAT_REPLY_LEN_V1: usize = 12;
const VFS_DEV: u64 = 1;
const VFS_STAT_KIND_FILE: u8 = 0;
const VFS_STAT_KIND_DIRECTORY: u8 = 1;
const VFS_LOCK_SH: u8 = 1 << 0;
const VFS_LOCK_EX: u8 = 1 << 1;
const VFS_LOCK_UN: u8 = 1 << 2;
/// J988_r55_001: added for `fcntl` record locks, which the process owns and not the open file.
const VFS_LOCK_RECORD: u8 = 1 << 3;
/// Wire length of a lock request: `op(1) + handle(4) + operation(1)`.
const LOCK_REQUEST_LEN: usize = 6;
const VFS_MAX_PATH: usize = 255;
const VFS_READ_REQUEST_LEN: usize = 17;
const VFS_OPEN_REPLY_LEN: usize = 21;
const VFS_OPEN_REPLY_LEN_V1: usize = 13;
const VFS_WRITE_HEADER_LEN: usize = 15;
const VFS_WRITE_REPLY_LEN: usize = 5;
/// The server's inline read payload ceiling, so one reply always fits one buffer.
const VFS_READ_MAX: usize = 256;

// The small `ttyd` control protocol. Stream bytes stay on the separately granted
// stdin/stdout channels; only terminal-owned state crosses this channel. relibc is built
// separately from the workspace, so these values intentionally mirror the `ttyd` crate.
// — KESTREL
const TTY_OP_GET_MODE: u8 = 0x04;
const TTY_OP_SET_MODE: u8 = 0x05;
const TTY_OK: u8 = 0x00;
const TTY_EVENT_MODE: u8 = 0x02;
const TTY_OP_GET_WINDOW_SIZE: u8 = 0x06;
const TTY_EVENT_WINDOW_SIZE: u8 = 0x03;
const TTY_MODE_CANONICAL: u8 = 1 << 0;
const TTY_MODE_ECHO: u8 = 1 << 1;
const TTY_MODE_ISIG: u8 = 1 << 2;
const TTY_REPLY_HEADER_BYTES: usize = 6;

// The `kns1`/`knr1` session protocol (DESIGN/026 §4, §6). Like the vfs constants above,
// this is a deliberate second copy: relibc builds from its own vendored tree by a separate
// cargo invocation and cannot depend on `kumo-netstack`. The NET13a acceptance transcript
// is what proves the two ends still agree. — TIMBERDOODLE
const KNS1_MAGIC: [u8; 4] = *b"KNS1";
const KNR1_MAGIC: [u8; 4] = *b"KNR1";
const KNS1_VERSION: u16 = 1;
const KNS1_HEADER_LEN: usize = 32;
const KNS1_ADDR_LEN: usize = 8;
const KNS1_FAMILY_IPV4: u16 = 2;
const KNS1_WAIT_READABLE: u8 = 1;
const KNS1_WAIT_WRITABLE: u8 = 2;
const KNS1_WAIT_CONNECTED: u8 = 4;
const KNS1_UDP_PAYLOAD_MAX: usize = 1472;
const KNS1_STREAM_PAYLOAD_MAX: usize = 2048;
const KNS1_MESSAGE_MAX: usize = KNS1_HEADER_LEN + KNS1_STREAM_PAYLOAD_MAX;
const KNS1_OP_HELLO: u16 = 1;
const KNS1_OP_SOCKET: u16 = 2;
const KNS1_OP_BIND: u16 = 3;
const KNS1_OP_CONNECT: u16 = 4;
const KNS1_OP_LISTEN: u16 = 5;
const KNS1_OP_ACCEPT: u16 = 6;
const KNS1_OP_SEND: u16 = 7;
const KNS1_OP_SEND_TO: u16 = 8;
const KNS1_OP_RECV: u16 = 9;
const KNS1_OP_RECV_FROM: u16 = 10;
const KNS1_OP_SHUTDOWN: u16 = 11;
const KNS1_OP_CLOSE: u16 = 12;
const KNS1_OP_WAIT: u16 = 13;
const KNS1_OP_GET_NAME: u16 = 14;
const KNS1_OP_RESOLVE: u16 = 15;
const KNS1_SOCKET_UDP: u64 = 1;
const KNS1_SOCKET_TCP: u64 = 2;
const KNS1_LISTEN_BACKLOG_MAX: u64 = 4;
/// IPPROTO_UDP / IPPROTO_TCP: the only protocols `socket()` accepts.
const KNS1_IPPROTO_UDP: c_int = 17;
const KNS1_IPPROTO_TCP: c_int = 6;
/// `sizeof(struct sockaddr_in)`: family, port, address, and eight zero bytes.
const SOCKADDR_IN_LEN: usize = 16;

/// Wire-compatible view of relibc's C `struct winsize`. Its upstream Rust fields are
/// intentionally private, while the PAL must fill the caller-owned C object.
#[repr(C)]
struct KumoWinsize {
    rows: u16,
    columns: u16,
    x_pixels: u16,
    y_pixels: u16,
}

const VMAR_READ: u64 = 1 << 0;
const VMAR_WRITE: u64 = 1 << 1;
const PAGE_SIZE: usize = 4096;

/// Packed startup capacity. Transfer calls remain bounded to 256 bytes; older
/// page-sized launcher records remain valid. — KESTREL
const ARGV_BYTES: usize = 16 * 1024;
/// The environment uses the same bounded copy protocol as argv.
const ENV_BYTES: usize = 16 * 1024;
/// Arguments the startup image has room for, matching the launcher's own argv ceiling.
const ARGV_MAX: usize = 256;
const ENV_MAX: usize = 256;
/// `argc`, `argv` and its terminator, an empty `envp`, then five auxiliary-vector pairs.
const STARTUP_WORDS: usize = 1 + (ARGV_MAX + 1) + 1 + (ENV_MAX + 1) + 10;
/// Exit status for a startup precondition that failed before stdio existed. Distinct so a
/// silent abort can never be mistaken for a run that reached `main`.
const STARTUP_FAILURE_STATUS: c_int = 70;

static STDIN_HANDLE: AtomicU32 = AtomicU32::new(0);
static STDOUT_HANDLE: AtomicU32 = AtomicU32::new(0);
static STDERR_HANDLE: AtomicU32 = AtomicU32::new(0);
/// The client end of a filesystem server's `kumo-vfs` channel, or `0` when the launcher
/// granted none — in which case this process cannot name a file at all.
static FS_HANDLE: AtomicU32 = AtomicU32::new(0);
/// J954_r20_001 (PROPOSAL/027 P2a): the mount's session-control channel (`'m'`), when the launcher
/// granted one. Holding it is authority to open more read-write sessions on the same volume
/// (`[b'S'][access]` + a server end); P2b mints one per granted child with it. Kept, not
/// closed, from P2a on; nothing sends on it yet.
static FS_MOUNT_HANDLE: AtomicU32 = AtomicU32::new(0);
/// J972_r38_002 (PLAN/028 NS4): read-only `/initrd/bin` session and mount-control channels.
static BIN_FS_HANDLE: AtomicU32 = AtomicU32::new(0);
static BIN_FS_MOUNT_HANDLE: AtomicU32 = AtomicU32::new(0);
/// J981_r48_001: the `/media/<label>` session and mount-control channels. `MOUNTS` has the label.
static MEDIA_FS_HANDLE: AtomicU32 = AtomicU32::new(0);
static MEDIA_FS_MOUNT_HANDLE: AtomicU32 = AtomicU32::new(0);
/// J995_r62_001 (PLAN/032 N1): which session serves which path. Written only while this process
/// takes its startup grants, before any other thread runs.
static mut MOUNTS: MountTable = MountTable::new();
/// The explicitly granted client end of this process's `ttyd` control channel.
static TTY_HANDLE: AtomicU32 = AtomicU32::new(0);
/// J986_r53_001: this process's end of its admin login's kernel-log channel (0 = none, so
/// `klogctl` answers EPERM).
static KLOG_HANDLE: AtomicU32 = AtomicU32::new(0);
/// The explicitly granted client end of this process's `kns1` netstack session, or `0`
/// when the launcher granted none — in which case no socket can exist at all.
static NET_HANDLE: AtomicU32 = AtomicU32::new(0);
/// SH6-b: this process's end of its signal channel, from the spawner (0 = none).
static SIGNAL_HANDLE: AtomicU32 = AtomicU32::new(0);
/// The session generation the first HELLO answer established; zero before it.
static NET_GENERATION: AtomicU32 = AtomicU32::new(0);
/// Request ids start at one; zero is never a legal id (DESIGN/026 §4).
static NET_NEXT_REQUEST: AtomicU32 = AtomicU32::new(1);

/// What a POSIX `int fd` denotes in this process.
///
/// `DESIGN/008 §1.2`: there is no kernel fd. This is the one per-process table, and every
/// descriptor in it is a capability the launcher granted — an input or output channel, or a
/// file the filesystem server opened on our behalf. Nothing here can be forged from an integer.
#[derive(Clone, Copy)]
enum FdSlot {
    Closed,
    /// A granted channel this descriptor reads from. Whether a tty, a pipe, or a one-shot
    /// message sits on the far end is the launcher's business, not this program's.
    Input(u32),
    /// A granted channel this descriptor writes to.
    Output(u32),
    /// An AF_UNIX stream endpoint; the channel carries bytes in both directions.
    LocalSocket(u32),
    /// A file open on the filesystem server, plus this side's read cursor.
    File {
        handle: u32,
        offset: u64,
        size: u64,
        /// Bit 0: O_APPEND (SH3-d2d) — writes start at the recorded end. Carried by
        /// dup and try_clone with the rest of the slot.
        flags: u8,
        /// The server's id for the file (J944_r10_001): fstat's st_ino. 0 = unknown.
        ino: u64,
        path: [u8; VFS_MAX_PATH],
        path_len: u16,
        access: c_int,
    },
    /// A directory opened with O_DIRECTORY (SH3-d2c): the resolved path this launch's
    /// server lists, plus the entry-index cursor posix_getdents resumes from. getdents
    /// itself is stateless — the caller owns the cookie — so it leaves the cursor.
    Dir {
        path: [u8; VFS_MAX_PATH],
        path_len: u16,
        cursor: u32,
        /// The server's id for the directory (J944_r10_001): fstat's st_ino. 0 = unknown.
        ino: u64,
    },
    /// A socket in this process's netstack session; the id names it inside KNS1.
    Socket {
        id: u32,
        /// KNS1 socket kind: 1 = UDP, 2 = TCP.
        kind: u8,
        /// Bit 0: O_NONBLOCK (fcntl F_SETFL); survives dup2, as POSIX requires.
        flags: u8,
        /// SO_RCVTIMEO / SO_SNDTIMEO in milliseconds; 0 = no timeout (block forever).
        rcv_timeo_ms: u16,
        snd_timeo_ms: u16,
    },
    /// An epoll instance (SH4): a kernel port the watched channels are bound to. relibc's
    /// `poll` is built on it, which is what std's piped-stdio reader needs.
    Epoll {
        set: u8,
    },
    /// `/dev/null` (j897): reads are end-of-file, writes are consumed whole. It needs no
    /// grant and names no capability, so a program launched without a stream (std fills
    /// a closed fd 0..2 from /dev/null before main, and aborts if it cannot) still starts.
    Null,
}

/// The one device path this backend answers itself, with or without a filesystem grant.
const DEV_NULL: &[u8] = b"/dev/null";

/// One watched descriptor of an epoll set: the channel it names (bound to the set's port
/// when readable interest was registered) and the koid `PortWait` reports for it.
#[derive(Clone, Copy)]
struct EpollEntry {
    fd: c_int,
    events: u32,
    data: u64,
    handle: u32,
    koid: u64,
    bound: bool,
}

#[derive(Clone, Copy)]
struct EpollSet {
    port: u32,
    entries: [Option<EpollEntry>; EPOLL_ENTRIES],
}

// Registration/close run on threads other than the blocked poller. Never retain
// a mutable table reference across a park, and resolve wake packets against the
// current watch set. — KESTREL
static EPOLL_TABLE: crate::sync::Mutex<[Option<EpollSet>; EPOLL_SETS]> =
    crate::sync::Mutex::new([None; EPOLL_SETS]);

// J980_r45_001 (PLAN/030 NR1d): descriptor numbers and their flags live in kumo-rt's owner
// (`process_fd.rs`). It hands out each number exactly once, before the service round trip
// that fills it, and holds FD_CLOEXEC, O_NONBLOCK for channel descriptors (per descriptor,
// not per open file description: a dup does not share it, a recorded deviation) and the pipe
// mark. Pipe identity is separate from channel direction: tty grants also use Input/Output,
// so it is preserved through dup and the startup fd record's bit 2 (KESTREL).
use runtime_process::fd::{FLAG_CLOEXEC, FLAG_NONBLOCK, FLAG_PIPE};

/// J980_r45_001: serializes what reads or rewrites more than one slot: close, dup2 and
/// F_DUPFD (their last-alias decisions), offset sharing between aliases, and the spawn
/// snapshot. No service call or handle close runs under it; teardown happens after it drops.
static FD_LOCK: crate::sync::Mutex<()> = crate::sync::Mutex::new(());

/// Descriptors this backend can hold. POSIX programs expect 0/1/2 to be stdio, so the table
/// is indexed directly by the descriptor number.
/// J957_r23_001 (PROPOSAL/027 P2d): 64, up from 16. A driver holds two pipe ends per running
/// child (std's piped stdin + stdout), so 16 stopped a parent at its sixth child with EMFILE.
/// A slot is at most a directory path wide, so the static table is about 18 KiB.
const FD_SLOTS: usize = runtime_process::fd::FD_SLOTS;

/// What each descriptor names. J980_r45_001: a slot is written only by the thread holding its
/// number reserved (`FdReservation::install`), under `FD_LOCK`, or by the operation using an
/// open descriptor on its own slot (offsets, socket flags), which pins it (`FdUse`,
/// J980_r45_002) so a concurrent close cannot tear it down underneath. A free or reserved
/// number reads as `Closed`.
static mut FD_TABLE: [FdSlot; FD_SLOTS] = [FdSlot::Closed; FD_SLOTS];

/// One `kns1` request/reply exchange buffer. Single-threaded until the kernel owns the
/// thread pointer (J507), so one buffer serves every call; the reply lands over the
/// request after the kernel has consumed it.
static mut NET_MESSAGE: [u8; KNS1_MESSAGE_MAX] = [0; KNS1_MESSAGE_MAX];

/// The packed argv page as delivered, kept for the lifetime of the process because the
/// `argv` pointers relibc publishes borrow the strings in place.
static mut ARGV_IMAGE: [u8; ARGV_BYTES] = [0; ARGV_BYTES];
static mut ENV_IMAGE: [u8; ENV_BYTES] = [0; ENV_BYTES];

/// The SysV initial-process image relibc reads through [`Stack`]. Both statics are written
/// exactly once, by the startup thread, before any other thread can exist.
static mut STARTUP_IMAGE: [usize; STARTUP_WORDS] = [0; STARTUP_WORDS];

fn syscall4(number: u64, x0: u64, x1: u64, x2: u64, x3: u64) -> u64 {
    let result;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") number,
            in("x0") x0,
            in("x1") x1,
            in("x2") x2,
            in("x3") x3,
            lateout("x0") result,
            clobber_abi("C"),
            options(nostack),
        );
    }
    result
}

/// J947_r13_001 `RandomRead`: fill `buf` from the kernel CSPRNG; returns (status, count).
fn random_read(buf: &mut [u8]) -> (u64, u64) {
    let status;
    let count;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") SYSCALL_RANDOM_READ,
            inlateout("x0") buf.as_mut_ptr() as u64 => status,
            inlateout("x1") buf.len() as u64 => count,
            in("x2") 0u64,
            clobber_abi("C"),
            options(nostack),
        );
    }
    (status, count)
}

/// SH5 `ThreadSpawn`: a sibling thread entering `entry` with `sp`; returns (status, koid).
fn thread_spawn(entry: u64, sp: u64) -> (u64, u64) {
    let status;
    let koid;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") SYSCALL_THREAD_SPAWN,
            in("x0") entry,
            in("x1") sp,
            in("x2") 0_u64,
            lateout("x0") status,
            lateout("x1") koid,
            clobber_abi("C"),
            options(nostack),
        );
    }
    (status, koid)
}

/// SH5 `ThreadSelf`: the calling thread's koid (its OS thread id).
fn thread_self_koid() -> u64 {
    syscall4(SYSCALL_THREAD_SELF, 0, 0, 0, 0)
}

// SH5: where a thread made by `rlct_clone` enters EL0. relibc's `pthread::create` pushed,
// from the stack pointer upward: new_thread_shim, start_routine, arg, the new Tcb, the
// synchronization mutex, then three padding words (64 bytes in all, so the stack end is
// reached again and stays 16-byte aligned). The shim takes the next four as its arguments
// and never returns. — TEAL
core::arch::global_asm!(
    ".text",
    ".global __relibc_kumo_thread_entry",
    ".type __relibc_kumo_thread_entry, %function",
    "__relibc_kumo_thread_entry:",
    "  ldp x9, x0, [sp]",
    "  ldp x1, x2, [sp, #16]",
    "  ldr x3, [sp, #32]",
    "  add sp, sp, #64",
    "  br x9",
);

/// The trampoline's address, PC-relative (no extern declaration: the backend's method
/// census counts indented `fn` lines).
fn thread_entry_address() -> u64 {
    let address: u64;
    unsafe {
        core::arch::asm!(
            "adrp {0}, __relibc_kumo_thread_entry",
            "add {0}, {0}, :lo12:__relibc_kumo_thread_entry",
            out(reg) address,
            options(nomem, nostack, preserves_flags),
        );
    }
    address
}

// ---- SH6-a signals: dispositions, the alternate stack, and synchronous faults ----------
//
// Per the SH6 ruling (2026-11-11): a thread's OWN synchronous fault (SIGSEGV/SIGBUS/SIGILL)
// is redirected by the kernel to `__relibc_kumo_signal_entry` on the registered alternate
// stack (`FaultHandlerSet`); asynchronous signals stay PROPOSAL/004 messages (SH6-b). No
// asynchronous delivery exists yet, so nothing is ever pending and the mask only records.
// — TEAL

const SIG_COUNT: usize = 65;
const SIGILL_NO: usize = 4;
const SIGBUS_NO: usize = 7;
const SIGKILL_NO: usize = 9;
const SIGSEGV_NO: usize = 11;
const SIGPIPE_NO: usize = 13;
const SIGSTOP_NO: usize = 19;
const SA_SIGINFO_FLAG: usize = 4;
const SS_ONSTACK_FLAG: c_int = 1;
const SS_DISABLE_FLAG: c_int = 2;
/// Linux aarch64's MINSIGSTKSZ.
const MIN_SIGNAL_STACK: usize = 5120;
/// A process that ended by a signal exits with this bit plus the signal number; `waitpid`
/// reports it as WIFSIGNALED/WTERMSIG. The kernel carries the code untouched.
const SIGNALED_EXIT: u64 = runtime_process::child::SIGNALED_EXIT;
const STATUS_PEER_CLOSED: i32 = -6;
const _: [(); SIG_COUNT] = [(); runtime_process::signal::SIGNAL_SLOTS];

// J976_r43_001: process-wide dispositions (0 = SIG_DFL, 1 = SIG_IGN, otherwise the
// handler address), the pending set and the initial/gating masks now live in kumo-rt's
// signal state; see the rt_signal_* adapters above.

/// This thread's alternate signal stack (`sigaltstack`), or a zero base when none.
#[thread_local]
static ALT_STACK_BASE: core::cell::Cell<usize> = core::cell::Cell::new(0);
#[thread_local]
static ALT_STACK_SIZE: core::cell::Cell<usize> = core::cell::Cell::new(0);
/// This thread's blocked-signal mask (`sigprocmask`), bit `sig - 1`.
#[thread_local]
static SIGNAL_MASK: core::cell::Cell<Option<u64>> = core::cell::Cell::new(None);
static MAIN_SIGNAL_THREAD: AtomicU64 = AtomicU64::new(0);

core::arch::global_asm!(
    ".text",
    ".global __relibc_kumo_signal_entry",
    ".type __relibc_kumo_signal_entry, %function",
    "__relibc_kumo_signal_entry:",
    // The kernel left x0..x4 = (signo, fault address, ESR, fault PC, fault SP) and SP on
    // the alternate stack. Terminate the frame chain for any unwinder, then deliver.
    "  mov x29, #0",
    "  mov x30, #0",
    "  bl __relibc_kumo_signal_deliver",
    "  brk #0x6b",
);

fn signal_entry_address() -> u64 {
    let address: u64;
    unsafe {
        core::arch::asm!(
            "adrp {0}, __relibc_kumo_signal_entry",
            "add {0}, {0}, :lo12:__relibc_kumo_signal_entry",
            out(reg) address,
            options(nomem, nostack, preserves_flags),
        );
    }
    address
}

fn current_stack_pointer() -> usize {
    let sp: usize;
    unsafe {
        core::arch::asm!("mov {0}, sp", out(reg) sp, options(nomem, nostack, preserves_flags));
    }
    sp
}

fn on_alt_stack() -> bool {
    let base = ALT_STACK_BASE.get();
    let sp = current_stack_pointer();
    base != 0 && sp >= base && sp < base + ALT_STACK_SIZE.get()
}

/// Re-arm the CALLING thread's kernel registration from the current dispositions and its
/// alternate stack: an entry only while a synchronous signal has a real handler.
fn refresh_fault_registration() {
    let caught = [SIGSEGV_NO, SIGBUS_NO, SIGILL_NO]
        .iter()
        .any(|&sig| rt_signal_handler(sig) > 1);
    let entry = if caught { signal_entry_address() } else { 0 };
    let base = ALT_STACK_BASE.get();
    let (base, size) = if entry != 0 && base != 0 {
        (base as u64, ALT_STACK_SIZE.get() as u64)
    } else {
        (0, 0)
    };
    let _ = syscall4(SYSCALL_FAULT_HANDLER_SET, entry, base, size, 0);
}

/// End the process as killed by `sig` (no stdio flush, as a signal death has none).
fn exit_signaled(sig: usize) -> ! {
    let _ = syscall4(
        SYSCALL_PROCESS_EXIT,
        SIGNALED_EXIT | (sig as u64 & 0x7f),
        0,
        0,
        0,
    );
    loop {
        core::hint::spin_loop();
    }
}

/// Signals whose default action is to do nothing. With no job control on KUMO the stop
/// signals are ignored too (recorded deviation).
fn ignored_by_default(sig: usize) -> bool {
    matches!(sig, 17 | 18 | 19 | 20 | 21 | 22 | 23 | 28)
}

/// Run `sig`'s disposition synchronously on this thread (`raise`, SIGPIPE).
fn run_disposition(sig: usize) {
    // NR1c: one owner step reads the action and resets a one-shot handler, so concurrent
    // deliveries cannot both run an SA_RESETHAND handler.
    let mut action = SignalAction::default();
    if unsafe { runtime_process::__kumo_rt_signal_deliverable_v1(sig as u32, &mut action) } != 0 {
        return;
    }
    match action.handler as usize {
        0 if ignored_by_default(sig) => {}
        0 => exit_signaled(sig),
        1 => {}
        handler => {
            let flags = action.flags as usize;
            if flags & SA_SIGINFO_FLAG != 0 {
                let mut info = [0u64; 16];
                info[0] = sig as u64; // si_signo; si_errno 0; si_code SI_USER (0)
                let handler: extern "C" fn(c_int, *mut c_void, *mut c_void) =
                    unsafe { core::mem::transmute(handler) };
                handler(sig as c_int, info.as_mut_ptr().cast(), core::ptr::null_mut());
            } else {
                let handler: extern "C" fn(c_int) = unsafe { core::mem::transmute(handler) };
                handler(sig as c_int);
            }
        }
    }
}

/// The write side of a closed pipe or channel: SIGPIPE's disposition, then EPIPE.
fn broken_pipe() -> Errno {
    use crate::header::errno::EPIPE;

    run_disposition(SIGPIPE_NO);
    Errno(EPIPE)
}

// ---- SH6-b asynchronous signals (PROPOSAL/004) -------------------------------------
//
// A signal to another process is a message on that process's signal channel, never an
// interruption: the target's relibc starts a hidden thread (only once it catches some
// asynchronous signal) that blocks on the channel and runs the disposition there, on its
// own thread — no reentrancy into the interrupted code. What a target catches or ignores
// travels up the same channel, so a sender can apply the default itself when there is
// nobody to deliver to: `ProcessKill` with `0x100 | signo`. A group (`kill(-pid)`,
// `killpg`) is the spawn tree under `pid`: the handler thread forwards a group signal to
// this process's own children before running the handler, and a default-action group
// death takes the whole tree in one kernel call. — TEAL

const SIGNAL_MSG_MASKS: u8 = b'M';
const SIGNAL_MSG_SIGNAL: u8 = b'S';
static SIGNAL_THREAD_STARTED: AtomicU32 = AtomicU32::new(0);
static SIGNAL_REPORTED: [core::sync::atomic::AtomicU64; 2] =
    [const { core::sync::atomic::AtomicU64::new(u64::MAX) }; 2];

/// Signals the hidden thread can deliver: everything but the synchronous faults and the
/// two that cannot be caught.
fn is_async_signal(sig: usize) -> bool {
    sig != 0
        && sig < SIG_COUNT
        && !matches!(sig, SIGSEGV_NO | SIGBUS_NO | SIGILL_NO | SIGKILL_NO | SIGSTOP_NO)
}

/// This process's (caught, ignored) asynchronous-signal masks, bit `sig - 1`.
fn async_masks() -> (u64, u64) {
    let mut asynchronous = 0u64;
    for sig in 1..SIG_COUNT {
        if is_async_signal(sig) {
            asynchronous |= 1 << (sig - 1);
        }
    }
    let (caught, ignored) = rt_signal_dispositions();
    let (mut caught, ignored) = (caught & asynchronous, ignored & asynchronous);
    // The compatibility signal thread queues a signal masked by the initial thread;
    // report it as handled so the spawner does not apply its default kill. — KESTREL
    caught |= runtime_process::__kumo_rt_signal_mask_v1(runtime_process::signal::MASK_ACTIVE, 0)
        & !ignored;
    caught &= !(1 << (SIGKILL_NO - 1) | 1 << (SIGSTOP_NO - 1) | 1 << (SIGSEGV_NO - 1) | 1 << (SIGBUS_NO - 1) | 1 << (SIGILL_NO - 1));
    (caught, ignored)
}

pub fn init_spawn_signals() {
    // Publish the shared native process context after environ/TLS are initialized and
    // before application code. A STARTUP_TAG_PROC cwd wins over the PWD fallback.
    let mut cwd = [0; VFS_MAX_PATH];
    cwd_copy(&mut cwd);
    self_pid();
    MAIN_SIGNAL_THREAD.store(thread_self_koid(), Ordering::Release);
    refresh_async_registration();
}

fn drain_pending_signals() {
    loop {
        // NR1c: the owner removes exactly the signals the gating mask allows, once.
        let ready =
            runtime_process::__kumo_rt_signal_pending_v1(runtime_process::signal::PENDING_TAKE_READY, 0);
        if ready == 0 { return; }
        for sig in 1..SIG_COUNT {
            if ready & (1 << (sig - 1)) != 0 { run_disposition(sig); }
        }
    }
}

/// After an asynchronous disposition changed: start the handler thread once something is
/// caught, and report the masks to the spawner when they differ from the last report.
fn refresh_async_registration() {
    let channel = SIGNAL_HANDLE.load(Ordering::Acquire);
    if channel == 0 {
        return;
    }
    let (caught, ignored) = async_masks();
    if caught != 0
        && SIGNAL_THREAD_STARTED
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    {
        let started = unsafe {
            crate::pthread::create(None, signal_thread_main, core::ptr::null_mut())
        };
        match started {
            Ok(thread) => unsafe {
                let _ = crate::header::pthread::pthread_detach(thread);
            },
            Err(_) => SIGNAL_THREAD_STARTED.store(0, Ordering::Release),
        }
    }
    if SIGNAL_REPORTED[0].load(Ordering::Acquire) == caught
        && SIGNAL_REPORTED[1].load(Ordering::Acquire) == ignored
    {
        return;
    }
    let mut message = [0u8; 17];
    message[0] = SIGNAL_MSG_MASKS;
    message[1..9].copy_from_slice(&caught.to_le_bytes());
    message[9..17].copy_from_slice(&ignored.to_le_bytes());
    if channel_write_bytes(channel, &message) == 0 {
        SIGNAL_REPORTED[0].store(caught, Ordering::Release);
        SIGNAL_REPORTED[1].store(ignored, Ordering::Release);
    }
}

/// The hidden handler thread: one signal message at a time, run where it lands.
extern "C" fn signal_thread_main(_arg: *mut c_void) -> *mut c_void {
    let channel = SIGNAL_HANDLE.load(Ordering::Acquire);
    let mut message = [0u8; 16];
    loop {
        let n = channel_read_bytes(channel, &mut message);
        if n == 0 || n == u64::MAX {
            // The spawner is gone: no signal can arrive any more.
            return core::ptr::null_mut();
        }
        if n < 3 || message[0] != SIGNAL_MSG_SIGNAL {
            continue;
        }
        let sig = message[1] as usize;
        if !is_async_signal(sig) {
            continue;
        }
        if message[2] != 0 {
            forward_to_children(sig);
        }
        let _ = runtime_process::__kumo_rt_signal_pending_v1(
            runtime_process::signal::PENDING_RAISE,
            1 << (sig - 1),
        );
        drain_pending_signals();
    }
}

/// Fold every masks report the child sent since the last look into `child` and into its
/// registry entry (NR1c). A child reaped meanwhile just keeps its final view.
fn child_signal_sync(child: &mut ChildView) {
    if child.signal == 0 {
        return;
    }
    let mut message = [0u8; 32];
    let mut changed = false;
    loop {
        let n = channel_read_bytes_nonblock(child.signal as u32, &mut message);
        if n == 0 || n == u64::MAX || n as u32 as i32 == KUMO_SHOULD_WAIT {
            break;
        }
        if n as usize >= 17 && message[0] == SIGNAL_MSG_MASKS {
            child.caught = u64::from_le_bytes(message[1..9].try_into().unwrap());
            child.ignored = u64::from_le_bytes(message[9..17].try_into().unwrap());
            changed = true;
        }
    }
    if changed {
        let _ = runtime_process::__kumo_rt_child_set_dispositions_v1(
            child.pid as i64,
            child.caught,
            child.ignored,
        );
    }
}

/// Deliver `sig` to one live child (and, for a group, its spawn tree). Returns the kernel
/// status of a default-action kill, or 0.
fn signal_child(child: &mut ChildView, sig: usize, group: bool) -> u64 {
    child_signal_sync(child);
    let bit = 1u64 << (sig - 1);
    if sig != SIGKILL_NO && child.caught & bit != 0 {
        let message = [SIGNAL_MSG_SIGNAL, sig as u8, u8::from(group)];
        if channel_write_bytes(child.signal as u32, &message) == 0 {
            return 0;
        }
        // Nobody reads any more: fall through to the default.
    }
    if sig != SIGKILL_NO && (child.ignored & bit != 0 || ignored_by_default(sig)) {
        // Recorded limit: an ignoring member does not pass a group signal on to the
        // processes it spawned.
        return 0;
    }
    process_kill_signaled(child.process as u32, sig, group)
}

/// A group signal reached this process: pass it on to every live child's tree first.
fn forward_to_children(sig: usize) {
    rt_for_each_live_child(|mut child| {
        let _ = signal_child(&mut child, sig, true);
    });
}

/// Where the kernel's fault redirect lands (via `__relibc_kumo_signal_entry`), on the
/// alternate stack when one is registered. Builds `siginfo_t` and a minimal `ucontext_t`
/// here, never in the kernel. `si_addr` is written at offset 16, where Linux and the Rust
/// libc crate read it, and at offset 24, where relibc's own `siginfo` places it. A
/// synchronous fault never resumes: a handler that returns, an ignored or a default
/// disposition all end the process as killed by the signal (recorded deviation; on
/// Linux the re-executed instruction faults again to the same end). — TEAL
#[unsafe(no_mangle)]
unsafe extern "C" fn __relibc_kumo_signal_deliver(
    signo: u64,
    far: u64,
    esr: u64,
    pc: u64,
    sp: u64,
) -> ! {
    let sig = (signo as usize).min(SIG_COUNT - 1);
    // NR1c: lock-free atomic reads from the owner, so this stays usable after a bad stack.
    let action = rt_signal_action(sig);
    let handler = action.handler as usize;
    if handler > 1 {
        let code: u64 = match sig {
            SIGSEGV_NO => match esr & 0x3c {
                0x08 | 0x0c => 2, // access flag / permission fault: SEGV_ACCERR
                _ => 1,           // translation and the rest: SEGV_MAPERR
            },
            _ => 1, // BUS_ADRALN, ILL_ILLOPC
        };
        let mut info = [0u64; 16];
        info[0] = signo; // si_signo (low half), si_errno 0 (high half)
        info[1] = code; // si_code (low half)
        info[2] = far; // si_addr: Linux / libc-crate offset
        info[3] = far; // si_addr: relibc offset
        // ucontext: uc_flags, uc_link, uc_stack {ss_sp, ss_flags, ss_size}; the rest zero.
        let mut context = [0u64; 160];
        context[2] = ALT_STACK_BASE.get() as u64;
        context[3] = if ALT_STACK_BASE.get() != 0 {
            SS_ONSTACK_FLAG as u64
        } else {
            SS_DISABLE_FLAG as u64
        };
        context[4] = ALT_STACK_SIZE.get() as u64;
        let _ = (pc, sp);
        if action.flags as usize & SA_SIGINFO_FLAG != 0 {
            let handler: extern "C" fn(c_int, *mut c_void, *mut c_void) =
                unsafe { core::mem::transmute(handler) };
            handler(
                sig as c_int,
                info.as_mut_ptr().cast(),
                context.as_mut_ptr().cast(),
            );
        } else {
            let handler: extern "C" fn(c_int) = unsafe { core::mem::transmute(handler) };
            handler(sig as c_int);
        }
    }
    let _ = rt_set_signal_action(sig, SignalAction::default());
    exit_signaled(sig)
}

fn channel_read_with_handle(channel: u32, bytes: &mut [u8]) -> (u64, u64) {
    let count;
    let handle;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") SYSCALL_CHANNEL_READ,
            in("x0") u64::from(channel),
            in("x1") bytes.as_mut_ptr() as u64,
            in("x2") bytes.len() as u64,
            // j884: blocking — x3 (CHANNEL_READ_NONBLOCK since j871) must not be left to
            // chance, or the startup intake can stop early and drop granted handles. — TEAL
            in("x3") 0_u64,
            lateout("x0") count,
            lateout("x1") handle,
            clobber_abi("C"),
            options(nostack),
        );
    }
    (count, handle)
}

fn vmar_map_anywhere(vmo: u32, len: usize) -> (u64, u64) {
    let status;
    let address;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") SYSCALL_VMAR_MAP,
            in("x0") 0_u64,
            in("x1") u64::from(vmo),
            in("x2") 0_u64,
            in("x3") 0_u64,
            in("x4") len as u64,
            in("x5") VMAR_READ | VMAR_WRITE,
            lateout("x0") status,
            lateout("x1") address,
            clobber_abi("C"),
            options(nostack),
        );
    }
    (status, address)
}

/// A successful syscall's handle/status word. Kernel errors arrive zero-extended — a
/// negative i32 in the low word — so `u64::MAX`-only screens let refusals masquerade as
/// handles; every raw handle helper goes through here.
fn syscall_ok(value: u64) -> Option<u32> {
    if value == 0 || (value as u32 as i32) < 0 {
        return None;
    }
    Some(value as u32)
}

fn channel_pair() -> Option<(u32, u32)> {
    let first: u64;
    let second: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") SYSCALL_CHANNEL_CREATE,
            lateout("x0") first,
            lateout("x1") second,
            clobber_abi("C"),
            options(nostack),
        );
    }
    Some((syscall_ok(first)?, syscall_ok(second)?))
}

fn vmo_create_raw(len: u64) -> Option<u32> {
    syscall_ok(syscall4(SYSCALL_VMO_CREATE, len, 0, 0, 0))
}

fn vmo_write(vmo: u32, offset: u64, src: *const u8, len: usize) -> u64 {
    syscall4(SYSCALL_VMO_WRITE, u64::from(vmo), offset, src as u64, len as u64)
}

/// One startup tag plus one transferred handle, the wire the child's intake loop reads.
fn channel_write_tag(channel: u32, tag: u8, handle: u32) -> u64 {
    syscall4(
        SYSCALL_CHANNEL_WRITE,
        u64::from(channel),
        (&raw const tag) as u64,
        1,
        u64::from(handle),
    )
}

/// J955_r21_001: `bytes` plus one transferred handle in one message (a session grant). The
/// handle stays the caller's when the write fails.
fn channel_write_bytes_with_handle(channel: u32, bytes: &[u8], handle: u32) -> u64 {
    syscall4(
        SYSCALL_CHANNEL_WRITE,
        u64::from(channel),
        bytes.as_ptr() as u64,
        bytes.len() as u64,
        u64::from(handle),
    )
}

fn handle_duplicate_raw(handle: u32) -> Option<u32> {
    syscall_ok(syscall4(
        SYSCALL_HANDLE_DUPLICATE,
        u64::from(handle),
        RIGHTS_CHANNEL,
        0,
        0,
    ))
}

fn handle_koid_raw(handle: u32) -> Option<u64> {
    let koid = syscall4(SYSCALL_HANDLE_KOID, u64::from(handle), 0, 0, 0);
    if koid == 0 || (koid as u32 as i32) < 0 {
        return None;
    }
    Some(koid)
}

fn process_create_raw(vmar_base: u64, vmar_size: u64) -> Option<u32> {
    syscall_ok(syscall4(SYSCALL_PROCESS_CREATE, vmar_base, vmar_size, 0, 0))
}

fn process_run_raw(process: u32, entry: u64, sp: u64, arg: u64, arg2: u64, flags: u64) -> u64 {
    let status: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") SYSCALL_PROCESS_RUN,
            in("x0") u64::from(process),
            in("x1") entry,
            in("x2") sp,
            in("x3") arg,
            in("x4") arg2,
            in("x5") flags,
            lateout("x0") status,
            clobber_abi("C"),
            options(nostack),
        );
    }
    status
}

fn process_wait_pair() -> (u64, u64, u64) {
    let status: u64;
    let koid: u64;
    let code: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") SYSCALL_PROCESS_WAIT,
            lateout("x0") status,
            lateout("x1") koid,
            lateout("x2") code,
            clobber_abi("C"),
            options(nostack),
        );
    }
    (status, koid, code)
}

fn process_kill_raw(process: u32) -> u64 {
    syscall4(SYSCALL_PROCESS_KILL, u64::from(process), 0, 0, 0)
}

/// SH6-b `ProcessKill` with the status the parent sees and, for a group, the whole spawn
/// tree (`PROCESS_KILL_TREE`).
fn process_kill_signaled(process: u32, sig: usize, tree: bool) -> u64 {
    syscall4(
        SYSCALL_PROCESS_KILL,
        u64::from(process),
        SIGNALED_EXIT | sig as u64,
        u64::from(tree),
        0,
    )
}

fn address_space_create(process: u32, stack_top: u64, stack_size: u64) -> u64 {
    syscall4(
        SYSCALL_ADDRESS_SPACE_CREATE,
        u64::from(process),
        stack_top,
        stack_size,
        0,
    )
}

/// Map a child's segment: vmar_map_anywhere's shape, but the child names the address space
/// and the virtual address is explicit.
fn vmar_map_child(
    process: u32,
    vmo: u32,
    vmo_offset: u64,
    virt: u64,
    len: u64,
    flags: u64,
) -> u64 {
    let status: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") SYSCALL_VMAR_MAP,
            in("x0") u64::from(process),
            in("x1") u64::from(vmo),
            in("x2") vmo_offset,
            in("x3") virt,
            in("x4") len,
            in("x5") flags,
            lateout("x0") status,
            clobber_abi("C"),
            options(nostack),
        );
    }
    status
}

/// Build one startup VMO in the argv/env wire format: `[count u32][item\0 ...]`.
fn startup_image(items: &[&[u8]]) -> Option<u32> {
    let len = items.iter().try_fold(4usize, |n, item| n.checked_add(item.len() + 1))?;
    if len > ARGV_BYTES { return None; }
    // Spawn can run on the original launcher's 16KiB stack. — KESTREL
    let mut wire = alloc::vec![0u8; len];
    wire[0..4].copy_from_slice(&(items.len() as u32).to_le_bytes());
    let mut at = 4usize;
    for item in items {
        let end = at + item.len() + 1;
        if end > wire.len() {
            return None;
        }
        wire[at..at + item.len()].copy_from_slice(item);
        wire[at + item.len()] = 0;
        at = end;
    }
    // J972_r38_002: kumo-rt tools and `persona-linux-shim` read a full 256/4096-byte page from
    // the argv/env VMO (matching Sora's `write_argv`), so always allocate at least one 4 KiB page.
    let vmo = vmo_create_raw((at as u64).max(4096))?;
    for (index, chunk) in wire[..at].chunks(256).enumerate() {
        if vmo_write(vmo, (index * 256) as u64, chunk.as_ptr(), chunk.len()) != 0 {
            close_handle(vmo);
            return None;
        }
    }
    Some(vmo)
}

// The loader's page arithmetic lives at module scope: the scaffold gate counts
// four-space `fn` lines as Pal methods, and nested helpers would inflate the trait count.
fn align_up4k(value: u64) -> Option<u64> {
    value.checked_add(0xFFF).map(|value| value & !0xFFF)
}

fn align_down4k(value: u64) -> u64 {
    value & !0xFFF
}

fn page_flags(elf: u32) -> u64 {
    let mut flags = VMAR_USER;
    if elf & 4 != 0 {
        flags |= 1; // PF_R
    }
    if elf & 2 != 0 {
        flags |= 2; // PF_W
    }
    if elf & 1 != 0 {
        flags |= VMAR_EXECUTE; // PF_X
    }
    flags
}

/// J972_r38_002 (PLAN/028 NS4): locate `persona-linux-shim` through this process's own VFS
/// capabilities (root volume first, then the read-only `/initrd/bin` view).
fn open_persona_linux_shim() -> Option<c_int> {
    use crate::header::fcntl::{AT_FDCWD, O_RDONLY};
    for candidate in [
        c"/usr/libexec/kumo/persona-linux-shim",
        c"/initrd/bin/persona-linux-shim",
        c"/bin/persona-linux-shim",
    ] {
        let path = unsafe { CStr::from_ptr(candidate.as_ptr().cast()) };
        if let Ok(fd) = Sys::openat(AT_FDCWD, path, O_RDONLY, 0) {
            return Some(fd);
        }
    }
    None
}

/// J973_r39_001: the longest `#!` line read, as Linux's BINPRM_BUF_SIZE.
const SHEBANG_MAX: usize = 256;
/// J973_r39_001: interpreter hops allowed before ELOOP, as Linux's BINPRM_MAX_RECURSION.
const SHEBANG_MAX_DEPTH: u8 = 4;

/// J973_r39_001: split a `#!` line (the bytes after `#!`) into the interpreter path and its
/// optional single argument, with Linux's rules: blanks around both are dropped, and the
/// argument is everything after the interpreter, inner blanks included. `None` when the line
/// has no newline inside `SHEBANG_MAX` or names no interpreter. Returned paths are owned and
/// NUL-terminated for `CStr`.
fn parse_shebang(line: &[u8]) -> Option<(alloc::vec::Vec<u8>, Option<alloc::vec::Vec<u8>>)> {
    let blank = |b: &u8| *b == b' ' || *b == b'\t';
    let end = line.iter().position(|&b| b == b'\n')?;
    let line = &line[..end];
    let start = line.iter().position(|b| !blank(b))?;
    let line = &line[start..];
    let split = line.iter().position(blank).unwrap_or(line.len());
    let mut interpreter = line[..split].to_vec();
    if interpreter.is_empty() || interpreter.contains(&0) {
        return None;
    }
    interpreter.push(0);
    let rest = &line[split..];
    let argument = match (rest.iter().position(|b| !blank(b)), rest.iter().rposition(|b| !blank(b))) {
        (Some(first), Some(last)) if !rest[first..=last].contains(&0) => Some(rest[first..=last].to_vec()),
        (Some(_), Some(_)) => return None,
        _ => None,
    };
    Some((interpreter, argument))
}

/// The kernel spawn pipeline, ported from Sora's loader (SH4): the ELF is read through
/// THIS process's filesystem grant, staged into a child VMO, mapped into a fresh process,
/// given a stack, and run asynchronously with one transferred bootstrap channel carrying
/// exactly the tagged grants built here. Nothing is ambient: the child receives what was
/// enqueued and no more. — TIMBERDOODLE
fn spawn_elf(
    program: CStr,
    args: &[&[u8]],
    envs: &[&[u8]],
    stdio: &[Option<(u8, u32)>; 3],
    redirects: &[Redirect],
    inherited: &[(u8, FdSlot, bool, bool)],
    cwd: &[u8],
    mask: u64,
    ignored: u64,
) -> Result<pid_t> {
    spawn_image(program, args, envs, stdio, redirects, inherited, cwd, mask, ignored, 0)
}

/// J973_r39_001: what `execve` does for a `#!` script on Linux, here because relibc's spawn
/// is KUMO's exec. The interpreter runs as `interpreter [argument] program args[1..]`, read
/// through the same filesystem grant; the script's own `argv[0]` is dropped. A script naming
/// a script nests up to `SHEBANG_MAX_DEPTH` times. — TEAL
/// J981_r48_001: queue a fresh `/media/<label>` session (and, for a read-write grant, the
/// mount-control channel) on a child's bootstrap channel. Any failure grants nothing.
fn spawn_media_grant(sender: u32, control: u32, label: &[u8], access: u8) {
    let Some((session, server)) = channel_pair() else {
        return;
    };
    let request = [VFS_SESSION_GRANT, access];
    if channel_write_bytes_with_handle(control, &request, server) != 0 {
        close_handle(server);
        close_handle(session);
        return;
    }
    // A full session table closes the session it was handed (J957_r23_001): ask first.
    let probe = [VFS_OP_STAT, 1, 0, b'/'];
    let mut answer = [0u8; VFS_STAT_REPLY_LEN];
    let n = if channel_write_bytes(session, &probe) == 0 {
        channel_read_bytes(session, &mut answer)
    } else {
        0
    };
    if n == 0 || n == u64::MAX || answer[0] != VFS_OK {
        close_handle(session);
        return;
    }
    let mut message = [0u8; 1 + MEDIA_LABEL_MAX];
    message[0] = STARTUP_TAG_MEDIA_FS;
    message[1..1 + label.len()].copy_from_slice(label);
    if channel_write_bytes_with_handle(sender, &message[..1 + label.len()], session) != 0 {
        close_handle(session);
        return;
    }
    if access == VFS_SESSION_READ_WRITE {
        if let Some(duplicate) = handle_duplicate_raw(control) {
            if channel_write_tag(sender, STARTUP_TAG_MEDIA_FS_MOUNT, duplicate) != 0 {
                close_handle(duplicate);
            }
        }
    }
}

fn spawn_image(
    program: CStr,
    args: &[&[u8]],
    envs: &[&[u8]],
    stdio: &[Option<(u8, u32)>; 3],
    redirects: &[Redirect],
    inherited: &[(u8, FdSlot, bool, bool)],
    cwd: &[u8],
    mask: u64,
    ignored: u64,
    depth: u8,
) -> Result<pid_t> {
    use crate::header::{
        errno::{E2BIG, EAGAIN, EINVAL, EIO, ELOOP, ENOEXEC, ENOMEM},
        fcntl::{AT_FDCWD, O_RDONLY},
    };

    #[derive(Clone, Copy)]
    struct Segment {
        file_offset: u64,
        virt_addr: u64,
        file_size: u64,
        mem_size: u64,
        flags: u64,
    }

    let mut fd = Sys::openat(AT_FDCWD, program, O_RDONLY, 0)?;

    let mut line = [0u8; SHEBANG_MAX];
    let read = Sys::pread(fd, &mut line, 0);
    if let Ok(n) = read
        && n >= 2
        && line[..2] == *b"#!"
    {
        let _ = Sys::close(fd);
        if depth >= SHEBANG_MAX_DEPTH {
            return Err(Errno(ELOOP));
        }
        let (interpreter, argument) = parse_shebang(&line[2..n]).ok_or(Errno(ENOEXEC))?;
        let mut script_args: alloc::vec::Vec<&[u8]> = alloc::vec::Vec::with_capacity(args.len() + 2);
        script_args.push(&interpreter[..interpreter.len() - 1]);
        if let Some(argument) = argument.as_deref() {
            script_args.push(argument);
        }
        script_args.push(program.to_bytes());
        if args.len() > 1 {
            script_args.extend_from_slice(&args[1..]);
        }
        let interpreter = CStr::from_bytes_with_nul(&interpreter).map_err(|_| Errno(ENOEXEC))?;
        return spawn_image(
            interpreter, &script_args, envs, stdio, redirects, inherited, cwd, mask, ignored,
            depth + 1,
        );
    }

    let mut vmo = 0u32;
    let mut process = 0u32;
    let mut child_end = 0u32;
    let mut sender = 0u32;
    let mut signal_end = 0u32;
    let result = (|| -> Result<pid_t> {
        let mut header = [0u8; 64];
        let n = Sys::pread(fd, &mut header, 0)?;
        if n != 64
            || header[0..4] != [0x7F, b'E', b'L', b'F']
            || header[4] != 2
            || header[5] != 1
        {
            return Err(Errno(EINVAL));
        }
        let e_type = u16::from_le_bytes([header[0x10], header[0x11]]);
        let mut entry = u64::from_le_bytes(header[0x18..0x20].try_into().unwrap());
        let phoff = u64::from_le_bytes(header[0x20..0x28].try_into().unwrap());
        let phentsize = usize::from(u16::from_le_bytes([header[0x36], header[0x37]]));
        let phnum = u16::from_le_bytes([header[0x38], header[0x39]]);
        if phentsize < 56 || phnum == 0 || phnum > 32 {
            return Err(Errno(EINVAL));
        }

        let empty = Segment {
            file_offset: 0,
            virt_addr: 0,
            file_size: 0,
            mem_size: 0,
            flags: 0,
        };
        let mut segments = [empty; 8];
        let mut segment_count = 0usize;
        let mut vmo_len = 0u64;
        let mut stack_request = 0u64;
        let mut has_interp = false;
        let mut too_many_loads = false;
        for index in 0..u64::from(phnum) {
            let mut ph = [0u8; 56];
            let off = phoff + index * phentsize as u64;
            if Sys::pread(fd, &mut ph, off as off_t)? != 56 {
                return Err(Errno(EIO));
            }
            let kind = u32::from_le_bytes(ph[0..4].try_into().unwrap());
            let elf_flags = u32::from_le_bytes(ph[4..8].try_into().unwrap());
            let file_offset = u64::from_le_bytes(ph[8..16].try_into().unwrap());
            let virt_addr = u64::from_le_bytes(ph[16..24].try_into().unwrap());
            let file_size = u64::from_le_bytes(ph[32..40].try_into().unwrap());
            let mem_size = u64::from_le_bytes(ph[40..48].try_into().unwrap());
            if kind == PT_INTERP {
                has_interp = true;
            } else if kind == PT_GNU_STACK {
                stack_request = mem_size;
            } else if kind == PT_LOAD && mem_size != 0 {
                if segment_count >= segments.len() {
                    too_many_loads = true;
                    continue;
                }
                segments[segment_count] = Segment {
                    file_offset,
                    virt_addr,
                    file_size,
                    mem_size,
                    flags: page_flags(elf_flags),
                };
                segment_count += 1;
                // The VMO must cover the mapping's full memory extent, not just the file
                // bytes: a segment's BSS zero-fill rides the same aligned window, so
                // size from align_down(file_offset) through align_up(page delta +
                // mem_size). Sora's loader sizes identically.
                let vmo_offset = align_down4k(file_offset);
                let delta = virt_addr & 0xFFF;
                let span = delta
                    .checked_add(mem_size)
                    .and_then(align_up4k)
                    .ok_or(Errno(EINVAL))?;
                vmo_len = vmo_len.max(
                    vmo_offset.checked_add(span).ok_or(Errno(EINVAL))?,
                );
            }
        }
        // J972_r38_002 (PLAN/028 NS4): dynamic/PIE Linux ELFs (such as `/opt/rust/bin/cargo`
        // and `rustc`) run inside `persona-linux-shim` with this process's own unprivileged
        // filesystem grant — zero kernel edits, zero ambient authority.
        let is_linux_elf = e_type == ET_DYN || has_interp;
        if is_linux_elf {
            let shim_fd = open_persona_linux_shim().ok_or(Errno(ENOEXEC))?;
            let _ = Sys::close(fd);
            fd = shim_fd;

            let n = Sys::pread(fd, &mut header, 0)?;
            if n != 64
                || header[0..4] != [0x7F, b'E', b'L', b'F']
                || header[4] != 2
                || header[5] != 1
            {
                return Err(Errno(ENOEXEC));
            }
            entry = u64::from_le_bytes(header[0x18..0x20].try_into().unwrap());
            let shim_phoff = u64::from_le_bytes(header[0x20..0x28].try_into().unwrap());
            let shim_phentsize = usize::from(u16::from_le_bytes([header[0x36], header[0x37]]));
            let shim_phnum = u16::from_le_bytes([header[0x38], header[0x39]]);
            if shim_phentsize < 56 || shim_phnum == 0 || shim_phnum > 8 {
                return Err(Errno(ENOEXEC));
            }
            segments = [empty; 8];
            segment_count = 0;
            vmo_len = 0;
            stack_request = 0;
            for index in 0..u64::from(shim_phnum) {
                let mut ph = [0u8; 56];
                let off = shim_phoff + index * shim_phentsize as u64;
                if Sys::pread(fd, &mut ph, off as off_t)? != 56 {
                    return Err(Errno(EIO));
                }
                let kind = u32::from_le_bytes(ph[0..4].try_into().unwrap());
                let elf_flags = u32::from_le_bytes(ph[4..8].try_into().unwrap());
                let file_offset = u64::from_le_bytes(ph[8..16].try_into().unwrap());
                let virt_addr = u64::from_le_bytes(ph[16..24].try_into().unwrap());
                let file_size = u64::from_le_bytes(ph[32..40].try_into().unwrap());
                let mem_size = u64::from_le_bytes(ph[40..48].try_into().unwrap());
                if kind == PT_GNU_STACK {
                    stack_request = mem_size;
                } else if kind == PT_LOAD && mem_size != 0 {
                    segments[segment_count] = Segment {
                        file_offset,
                        virt_addr,
                        file_size,
                        mem_size,
                        flags: page_flags(elf_flags),
                    };
                    segment_count += 1;
                    let vmo_offset = align_down4k(file_offset);
                    let delta = virt_addr & 0xFFF;
                    let span = delta
                        .checked_add(mem_size)
                        .and_then(align_up4k)
                        .ok_or(Errno(EINVAL))?;
                    vmo_len = vmo_len.max(
                        vmo_offset.checked_add(span).ok_or(Errno(EINVAL))?,
                    );
                }
            }
        } else if phnum > 8 || too_many_loads {
            return Err(Errno(EINVAL));
        }
        if segment_count == 0 {
            return Err(Errno(EINVAL));
        }

        let len = align_up4k(vmo_len.max(1)).ok_or(Errno(EINVAL))?;
        vmo = vmo_create_raw(len).ok_or(Errno(ENOMEM))?;
        let mut chunk = [0u8; 256];
        for segment in &segments[..segment_count] {
            let mut copied = 0u64;
            while copied < segment.file_size {
                let take = ((segment.file_size - copied) as usize).min(chunk.len());
                let got = Sys::pread(
                    fd,
                    &mut chunk[..take],
                    (segment.file_offset + copied) as off_t,
                )?;
                if got != take
                    || vmo_write(
                        vmo,
                        segment.file_offset + copied,
                        chunk.as_ptr(),
                        take,
                    ) != 0
                {
                    return Err(Errno(EIO));
                }
                copied += take as u64;
            }
        }

        let vmar_size = if is_linux_elf {
            PERSONA_VMAR_SIZE
        } else {
            CHILD_VMAR_SIZE
        };
        process = process_create_raw(0, vmar_size).ok_or(Errno(ENOMEM))?;
        for segment in &segments[..segment_count] {
            let delta = segment.virt_addr & 0xFFF;
            let virt = align_down4k(segment.virt_addr);
            let map_len = align_up4k(delta + segment.mem_size).ok_or(Errno(EINVAL))?;
            let vmo_offset = align_down4k(segment.file_offset);
            let map_status = vmar_map_child(process, vmo, vmo_offset, virt, map_len, segment.flags);
            if map_status != 0 {
                return Err(Errno(ENOMEM));
            }
        }

        let base_stack = match stack_request {
            0 => DEFAULT_CHILD_STACK,
            size if size <= MAX_CHILD_STACK => size.max(DEFAULT_CHILD_STACK),
            _ => return Err(Errno(EINVAL)),
        };
        let stack_size = if is_linux_elf {
            base_stack.max(PERSONA_STACK_SIZE)
        } else {
            base_stack
        };
        // Sora's loader convention: this call reports failure as u64::MAX; any other
        // value (a mapped address) is success.
        let as_value = address_space_create(process, CHILD_STACK_TOP, stack_size);
        if as_value == u64::MAX {
            return Err(Errno(ENOMEM));
        }

        let Some((first, second)) = channel_pair() else {
            return Err(Errno(ENOMEM));
        };
        child_end = first;
        sender = second;
        // SH6-b: the child's signal channel; this process keeps `signal_end`.
        let Some((ours, theirs)) = channel_pair() else {
            return Err(Errno(ENOMEM));
        };
        signal_end = ours;
        if channel_write_tag(sender, STARTUP_TAG_SIGNAL, theirs) != 0 {
            close_handle(theirs);
            return Err(Errno(EIO));
        }
        let stdio_slice = if is_linux_elf { &stdio[..2] } else { &stdio[..] };
        for entry in stdio_slice.iter().flatten() {
            let (tag, source) = *entry;
            let handle = handle_duplicate_raw(source).ok_or(Errno(EIO))?;
            if channel_write_tag(sender, tag, handle) != 0 {
                close_handle(handle);
                return Err(Errno(EIO));
            }
        }
        if !is_linux_elf {
            // J971_r37_020 (PLAN/028 NS3): a process holding a terminal control capability shares
            // that capability with children that inherit at least one non-pipe terminal fd, so
            // foreground programs launched by an interactive shell see real `TIOCGWINSZ` / `TCGETS`
            // while piped or file-redirected fds continue answering `ENOTTY`. — PEREGRINE
            let tty = TTY_HANDLE.load(Ordering::Relaxed);
            if tty != 0
                && inherited.iter().any(|&(fd, slot, _, _)| {
                    matches!(slot, FdSlot::Input(_) | FdSlot::Output(_))
                        && !fd_pipe(c_int::from(fd))
                })
            {
                let duplicate = handle_duplicate_raw(tty).ok_or(Errno(EIO))?;
                if channel_write_tag(sender, STARTUP_TAG_TTY, duplicate) != 0 {
                    close_handle(duplicate);
                    return Err(Errno(EIO));
                }
            }
            // J986_r53_001 (PLAN/032 Q3): an admin login's kernel-log channel follows every
            // child, piped or not (`dmesg | tail`): it says who the session is, not where its
            // output goes. A Linux persona child gets none, as it gets no tty. — TEAL
            let klog = KLOG_HANDLE.load(Ordering::Relaxed);
            if klog != 0 {
                let duplicate = handle_duplicate_raw(klog).ok_or(Errno(EIO))?;
                if channel_write_tag(sender, STARTUP_TAG_KLOG, duplicate) != 0 {
                    close_handle(duplicate);
                    return Err(Errno(EIO));
                }
            }
            let mut aliases: alloc::vec::Vec<(u32, u8)> = alloc::vec::Vec::new();
            for &(fd, slot, nonblock, cloexec) in inherited {
                let flags = u8::from(nonblock) | u8::from(cloexec) << 1 | u8::from(fd_pipe(c_int::from(fd))) << 2;
                let (kind, source) = match slot {
                    FdSlot::Input(h) => (1, h), FdSlot::Output(h) => (2, h),
                    FdSlot::LocalSocket(h) => (3, h), FdSlot::Null => (4, 0),
                    _ => continue,
                };
                if let Some(&(_, from)) = aliases.iter().find(|(h, _)| *h == source && source != 0) {
                    if channel_write_bytes(sender, &[STARTUP_TAG_FD_ALIAS, fd, from, flags]) != 0 { return Err(Errno(EIO)); }
                } else {
                    let bytes = [STARTUP_TAG_FD, fd, kind, flags];
                    if source == 0 {
                        if channel_write_bytes(sender, &bytes) != 0 { return Err(Errno(EIO)); }
                    } else {
                        let duplicate = handle_duplicate_raw(source).ok_or(Errno(EIO))?;
                        if channel_write_bytes_with_handle(sender, &bytes, duplicate) != 0 { close_handle(duplicate); return Err(Errno(EIO)); }
                        aliases.push((source, fd));
                    }
                }
            }
        }
        // SH6-b: the filesystem grant travels only when this spawn asks for it (the ratified
        // opt-in; SH4's default is "no grant"). J955_r21_001 (PROPOSAL/027 P2b, G1/G4 (a)):
        // the child gets a session of its own, minted over the mount's session-control
        // channel, never a duplicate of ours; the marker stays in the child's env, so one
        // opt-in at the root of a tree covers the tree; `KUMO_GRANT=fs-ro` narrows to a
        // read-only session without the control channel, so nothing below it can widen. A
        // process without the control channel grants nothing, whatever its env says. — TEAL
        let control = FS_MOUNT_HANDLE.load(Ordering::Relaxed);
        if let Some(access) = spawn_grant(envs) {
            let (session, server) = channel_pair().ok_or(Errno(ENOMEM))?;
            let request = [VFS_SESSION_GRANT, access];
            if channel_write_bytes_with_handle(control, &request, server) != 0 {
                close_handle(server);
                close_handle(session);
                return Err(Errno(EIO));
            }
            // J957_r23_001 (PROPOSAL/027 P2d): a server whose session table is full closes
            // the session it was handed. Ask it one question first (stat "/"), so a refused
            // grant fails this spawn with EAGAIN instead of starting a child whose filesystem
            // is already dead.
            let probe = [VFS_OP_STAT, 1, 0, b'/'];
            let mut answer = [0u8; VFS_STAT_REPLY_LEN];
            let n = if channel_write_bytes(session, &probe) == 0 {
                channel_read_bytes(session, &mut answer)
            } else {
                0
            };
            if n == 0 || n == u64::MAX || answer[0] != VFS_OK {
                close_handle(session);
                return Err(Errno(EAGAIN));
            }
            if channel_write_tag(sender, STARTUP_TAG_FS, session) != 0 {
                close_handle(session);
                return Err(Errno(EIO));
            }
            if access == VFS_SESSION_READ_WRITE {
                let Some(duplicate) = handle_duplicate_raw(control) else {
                    return Err(Errno(ENOMEM));
                };
                if channel_write_tag(sender, STARTUP_TAG_FS_MOUNT, duplicate) != 0 {
                    close_handle(duplicate);
                    return Err(Errno(EIO));
                }
            }
            // J972_r38_002 (PLAN/028 NS4): carry the read-only `/initrd/bin` view to native
            // granted children so subshells resolve `/initrd/bin/*` too. The backing `fatfs`
            // mount forces `SESSION_READ_ONLY` on a read-only VMO, so it can never widen.
            let bin_control = BIN_FS_MOUNT_HANDLE.load(Ordering::Relaxed);
            if !is_linux_elf && bin_control != 0 {
                let (bin_session, bin_server) = channel_pair().ok_or(Errno(ENOMEM))?;
                let bin_request = [VFS_SESSION_GRANT, VFS_SESSION_READ_ONLY];
                if channel_write_bytes_with_handle(bin_control, &bin_request, bin_server) != 0 {
                    close_handle(bin_server);
                    close_handle(bin_session);
                    return Err(Errno(EIO));
                }
                let n = if channel_write_bytes(bin_session, &probe) == 0 {
                    channel_read_bytes(bin_session, &mut answer)
                } else {
                    0
                };
                if n == 0 || n == u64::MAX || answer[0] != VFS_OK {
                    close_handle(bin_session);
                    return Err(Errno(EAGAIN));
                }
                if channel_write_tag(sender, STARTUP_TAG_BIN_FS, bin_session) != 0 {
                    close_handle(bin_session);
                    return Err(Errno(EIO));
                }
                if access == VFS_SESSION_READ_WRITE {
                    let Some(duplicate) = handle_duplicate_raw(bin_control) else {
                        return Err(Errno(ENOMEM));
                    };
                    if channel_write_tag(sender, STARTUP_TAG_BIN_FS_MOUNT, duplicate) != 0 {
                        close_handle(duplicate);
                        return Err(Errno(EIO));
                    }
                }
            }
            // J981_r48_001: `/media/<label>` travels with the filesystem grant to native
            // children too, minted over the media mount's control channel exactly as the
            // root's session is. Best-effort: a volume gone since login leaves the child
            // without `/media`, never without its spawn.
            let media_control = MEDIA_FS_MOUNT_HANDLE.load(Ordering::Relaxed);
            if !is_linux_elf && media_control != 0 {
                if let Some(label) = media_label() {
                    spawn_media_grant(sender, media_control, label, access);
                }
            }
            // J995_r62_001: and the second paths of those sessions, after the sessions.
            if !is_linux_elf {
                for (path, source) in mounts().binds() {
                    let mut message = [0u8; 2 + MOUNT_PATH_MAX];
                    message[0] = STARTUP_TAG_BIND;
                    message[1] = match source {
                        Source::Image => STARTUP_TAG_BIN_FS,
                        _ => continue,
                    };
                    message[2..2 + path.len()].copy_from_slice(path);
                    if channel_write_bytes(sender, &message[..2 + path.len()]) != 0 {
                        return Err(Errno(EIO));
                    }
                }
            }
        }
        if is_linux_elf {
            let mut shim_args: alloc::vec::Vec<&[u8]> =
                alloc::vec::Vec::with_capacity(args.len() + 1);
            shim_args.push(b"persona-linux-shim");
            shim_args.push(program.to_bytes());
            if args.len() > 1 {
                shim_args.extend_from_slice(&args[1..]);
            }
            let Some(argv_vmo) = startup_image(&shim_args) else {
                return Err(Errno(E2BIG));
            };
            if channel_write_tag(sender, STARTUP_TAG_ARGV, argv_vmo) != 0 {
                close_handle(argv_vmo);
                return Err(Errno(EIO));
            }
            let mut pwd_pair: alloc::vec::Vec<u8> = alloc::vec::Vec::with_capacity(4 + cwd.len());
            pwd_pair.extend_from_slice(b"PWD=");
            pwd_pair.extend_from_slice(cwd);
            let mut has_armcap = false;
            let mut shim_envs: alloc::vec::Vec<&[u8]> =
                alloc::vec::Vec::with_capacity(envs.len() + 2);
            for &pair in envs {
                if pair.starts_with(b"PWD=") {
                    continue;
                }
                if pair.starts_with(b"OPENSSL_armcap=") {
                    has_armcap = true;
                }
                shim_envs.push(pair);
            }
            shim_envs.push(&pwd_pair);
            // J972_r38_003: OpenSSL's aarch64 constructor probes crypto extensions with
            // SIGILL unless `OPENSSL_armcap` is set (matching SH7-g's CARGO_ENV). Default it
            // to 0 for shimmed Linux binaries unless the caller specified a value.
            if !has_armcap {
                shim_envs.push(b"OPENSSL_armcap=0");
            }
            let Some(env_vmo) = startup_image(&shim_envs) else {
                return Err(Errno(E2BIG));
            };
            if channel_write_tag(sender, STARTUP_TAG_ENV, env_vmo) != 0 {
                close_handle(env_vmo);
                return Err(Errno(EIO));
            }
        } else {
            // J956_r22_001 (P2c): the redirects ride after the session, in action order.
            for redirect in redirects {
                let vmo = redirect_vmo(redirect).ok_or(Errno(ENOMEM))?;
                if channel_write_tag(sender, STARTUP_TAG_REDIRECT, vmo) != 0 {
                    close_handle(vmo);
                    return Err(Errno(EIO));
                }
            }
            let Some(argv_vmo) = startup_image(args) else {
                return Err(Errno(E2BIG));
            };
            if channel_write_tag(sender, STARTUP_TAG_ARGV, argv_vmo) != 0 {
                close_handle(argv_vmo);
                return Err(Errno(EIO));
            }
            if !envs.is_empty() {
                let Some(env_vmo) = startup_image(envs) else {
                    return Err(Errno(E2BIG));
                };
                if channel_write_tag(sender, STARTUP_TAG_ENV, env_vmo) != 0 {
                    close_handle(env_vmo);
                    return Err(Errno(EIO));
                }
            }
            // J971_r37_001: our pid and the child's working directory.
            let proc_vmo = proc_record(cwd, mask, ignored).ok_or(Errno(ENOMEM))?;
            if channel_write_tag(sender, STARTUP_TAG_PROC, proc_vmo) != 0 {
                close_handle(proc_vmo);
                return Err(Errno(EIO));
            }
        }
        // The child's intake reads until EOF: the sender must close after the queue.
        close_handle(sender);
        sender = 0;

        let koid = handle_koid_raw(process).ok_or(Errno(EINVAL))?;
        let status = process_run_raw(
            process,
            entry,
            CHILD_STACK_TOP - 0x10,
            u64::from(child_end),
            0,
            PROCESS_RUN_ASYNC | PROCESS_RUN_TRANSFER_ARG,
        ) as u32 as i32;
        if status != 0 {
            return Err(Errno(-status));
        }
        // The bootstrap child end was transferred; the VMO mapping kept ours.
        child_end = 0;
        close_handle(vmo);
        vmo = 0;

        // NR1c: the shared registry records the child. Its pid is its process koid (D3a),
        // and a masked initial signal is reported as caught until the child says otherwise.
        let registered = runtime_process::__kumo_rt_child_register_v1(
            koid,
            u64::from(process),
            u64::from(signal_end),
            mask & !ignored,
            ignored,
        );
        let Some(pid) = c_int::try_from(registered).ok().filter(|pid| *pid > 0) else {
            let _ = process_kill_raw(process);
            return Err(Errno(EAGAIN));
        };
        process = 0;
        signal_end = 0;
        Ok(pid)
    })();

    if result.is_err() {
        if sender != 0 {
            close_handle(sender);
        }
        if signal_end != 0 {
            close_handle(signal_end);
        }
        if child_end != 0 {
            close_handle(child_end);
        }
        if process != 0 {
            let _ = process_kill_raw(process);
            close_handle(process);
        }
        if vmo != 0 {
            close_handle(vmo);
        }
    }
    let _ = Sys::close(fd);
    result
}

fn vmo_read(vmo: u32, offset: u64, dest: *mut u8, len: usize) -> u64 {
    syscall4(
        SYSCALL_VMO_READ,
        u64::from(vmo),
        offset,
        dest as u64,
        len as u64,
    )
}

/// J973_r39_002: `ChannelWrite` x3 flag bits above the handle (kumo-abi): respect the reader's
/// inbox bound, and answer ShouldWait instead of parking.
const CHANNEL_WRITE_BOUNDED: u64 = 1 << 32;
const CHANNEL_WRITE_NONBLOCK: u64 = 1 << 33;

/// J973_r39_002: a byte-stream write (pipe, stdout, local socket). The kernel bounds the
/// reader's inbox: a full one parks this thread until the reader drains it (backpressure, as
/// a full pipe blocks on Linux), or answers ShouldWait for a nonblocking descriptor. A fast
/// writer behind a stopped reader (`yes | head`) can no longer grow the kernel heap. — TEAL
fn channel_write_stream(channel: u32, bytes: &[u8], nonblock: bool) -> u64 {
    let flags = CHANNEL_WRITE_BOUNDED | if nonblock { CHANNEL_WRITE_NONBLOCK } else { 0 };
    syscall4(
        SYSCALL_CHANNEL_WRITE,
        u64::from(channel),
        bytes.as_ptr() as u64,
        bytes.len() as u64,
        flags,
    )
}

fn channel_write_bytes(channel: u32, bytes: &[u8]) -> u64 {
    syscall4(
        SYSCALL_CHANNEL_WRITE,
        u64::from(channel),
        bytes.as_ptr() as u64,
        bytes.len() as u64,
        0,
    )
}

fn channel_read_bytes(channel: u32, buf: &mut [u8]) -> u64 {
    syscall4(
        SYSCALL_CHANNEL_READ,
        u64::from(channel),
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
        0,
    )
}

/// `channel_read_bytes` that answers `KUMO_SHOULD_WAIT` (zero-extended in the count word)
/// on an empty inbox instead of parking.
// SH6-a: the unread rest of a channel message. ChannelRead is a datagram read: a message
// larger than the caller's buffer is consumed whole and its tail dropped. A POSIX pipe
// keeps that tail for the next read (std's read_to_end opens with a 32-byte probe, which
// cut a child's stderr line at 32 bytes), so a short read takes the message into a
// full-size buffer and parks the rest here, keyed by the channel handle (dup aliases
// share it, as they share a file description). — TEAL
const CHANNEL_MESSAGE_MAX: usize = 4096;
const PIPE_STASH_SLOTS: usize = FD_SLOTS;

struct PipeStash {
    handle: u32,
    start: usize,
    end: usize,
    bytes: [u8; CHANNEL_MESSAGE_MAX],
}

// Pipe readiness and readers can contend on different runtime threads. Sleep on
// relibc's futex mutex so a waiter does not spin while its owner needs the CPU.
// The guard also releases the stash during unwinding. — KESTREL
static PIPE_STASH: crate::sync::Mutex<[PipeStash; PIPE_STASH_SLOTS]> = crate::sync::Mutex::new([const {
    PipeStash {
        handle: 0,
        start: 0,
        end: 0,
        bytes: [0; CHANNEL_MESSAGE_MAX],
    }
}; PIPE_STASH_SLOTS]);

fn with_pipe_stash<R>(f: impl FnOnce(&mut [PipeStash; PIPE_STASH_SLOTS]) -> R) -> R {
    let mut stash = PIPE_STASH.lock();
    f(&mut *stash)
}

/// Copy a parked remainder for `handle` into `buf`, if one exists.
fn pipe_stash_take(handle: u32, buf: &mut [u8]) -> Option<usize> {
    with_pipe_stash(|stash| {
        let slot = stash
            .iter_mut()
            .find(|slot| slot.handle == handle && slot.start < slot.end)?;
        let take = buf.len().min(slot.end - slot.start);
        buf[..take].copy_from_slice(&slot.bytes[slot.start..slot.start + take]);
        slot.start += take;
        if slot.start == slot.end {
            slot.handle = 0;
        }
        Some(take)
    })
}

/// Forget `handle`'s remainder (its last descriptor closed).
fn pipe_stash_drop(handle: u32) {
    with_pipe_stash(|stash| {
        for slot in stash.iter_mut().filter(|slot| slot.handle == handle) {
            slot.handle = 0;
            slot.start = 0;
            slot.end = 0;
        }
    });
}

/// One POSIX read from a channel: a parked remainder first, then a fresh message whose
/// tail, if `buf` is short, is parked. Returns the raw ChannelRead status on failure.
fn channel_read_posix(handle: u32, buf: &mut [u8], nonblock: bool) -> u64 {
    if let Some(n) = pipe_stash_take(handle, buf) {
        return n as u64;
    }
    let read = |into: &mut [u8]| {
        if nonblock {
            channel_read_bytes_nonblock(handle, into)
        } else {
            channel_read_bytes(handle, into)
        }
    };
    if buf.len() >= CHANNEL_MESSAGE_MAX {
        return read(buf);
    }
    let mut message = [0u8; CHANNEL_MESSAGE_MAX];
    let n = read(&mut message);
    if n == u64::MAX || n as u32 as i32 == KUMO_SHOULD_WAIT {
        return n;
    }
    let n = (n as usize).min(CHANNEL_MESSAGE_MAX);
    let take = n.min(buf.len());
    buf[..take].copy_from_slice(&message[..take]);
    if n > take {
        let parked = with_pipe_stash(|stash| {
            let Some(slot) = stash.iter_mut().find(|slot| slot.handle == 0) else {
                return false;
            };
            slot.handle = handle;
            slot.bytes[..n - take].copy_from_slice(&message[take..n]);
            slot.start = 0;
            slot.end = n - take;
            true
        });
        // With every slot busy the tail is lost, as before this fix (recorded limit).
        let _ = parked;
    }
    take as u64
}

/// J978_r44_001: `read()` on a stream channel (stdin, a pipe): wait as `channel_read_posix`
/// does for the first message, then also take every message already queued, without
/// waiting, until `buf` is full. Linux's tty and pipe `read()` return everything buffered,
/// and terminal parsers rely on it. A reply such as `ESC[24;1R` must arrive in one read, or
/// its ESC reads as the Escape key and the rest as typed text. A tail that does not fit goes
/// to the pipe stash, as for a single message.
fn channel_read_stream(handle: u32, buf: &mut [u8], nonblock: bool) -> u64 {
    let first = channel_read_posix(handle, buf, nonblock);
    if first == 0 || first == u64::MAX || first as u32 as i32 == KUMO_SHOULD_WAIT {
        return first;
    }
    let mut total = (first as usize).min(buf.len());
    while total < buf.len() {
        let n = channel_read_posix(handle, &mut buf[total..], true);
        if n == 0 || n == u64::MAX || n as u32 as i32 == KUMO_SHOULD_WAIT {
            break;
        }
        total += (n as usize).min(buf.len() - total);
    }
    total as u64
}

fn channel_read_bytes_nonblock(channel: u32, buf: &mut [u8]) -> u64 {
    syscall4(
        SYSCALL_CHANNEL_READ,
        u64::from(channel),
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
        CHANNEL_READ_NONBLOCK,
    )
}

/// One `kumo-vfs` request/reply exchange. The read blocks until the server answers, which
/// is the whole reason the launcher spawns the server before the client.
/// J954_r20_001 (PROPOSAL/027 P2a): one VFS round trip at a time per process. A session
/// answers requests in order on one channel, and any holder of the channel reads the next
/// message, so two threads that each wrote a request could each read the other's reply (the
/// P2a proof saw hundreds of wrong stats and reads in 8 threads x 200 rounds). The lock is
/// relibc's futex mutex, so a waiter sleeps while the holder is blocked on the server. — TEAL
static VFS_CALL_LOCK: crate::sync::Mutex<()> = crate::sync::Mutex::new(());
/// J976_r43_001 (NR1c): serializes `Sys::spawn`; see its use there.
static SPAWN_LOCK: crate::sync::Mutex<()> = crate::sync::Mutex::new(());

fn vfs_call_on(channel: u32, request: &[u8], reply: &mut [u8]) -> Result<usize> {
    use crate::header::errno::{EBADF, EIO};

    if channel == 0 {
        return Err(Errno(EBADF));
    }
    let _one_round_trip = VFS_CALL_LOCK.lock();
    if channel_write_bytes(channel, request) != 0 {
        return Err(Errno(EIO));
    }
    let n = channel_read_bytes(channel, reply);
    if n == 0 || n == u64::MAX {
        return Err(Errno(EIO));
    }
    Ok(n as usize)
}

/// J995_r62_001: this process's mount table; see `MOUNTS` for why a shared reference is sound.
fn mounts() -> &'static MountTable {
    unsafe { &*(&raw const MOUNTS) }
}

/// J981_r48_001: the granted `/media/<label>` label.
fn media_label() -> Option<&'static [u8]> {
    mounts().children(b"/media").next()
}

/// J981_r48_001: labels are Sora's media names (letters, digits, `-`, `_`, `.`). Anything else
/// is refused, and so is the grant with it.
fn is_media_label(label: &[u8]) -> bool {
    let plain = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.');
    !label.is_empty() && label.len() <= MEDIA_LABEL_MAX && label[0] != b'.' && label.iter().all(plain)
}

/// J995_r62_001: lay the sessions out as one namespace. `/initrd` and `/media` hold mounts
/// only, and a process that has the boot image's programs has both, so a login shell sees
/// `/media` before any volume is there.
fn mount_grants(media: &[u8]) {
    let table = unsafe { &mut *(&raw mut MOUNTS) };
    let image = BIN_FS_HANDLE.load(Ordering::Relaxed) != 0;
    table.mount(b"/", Source::Root, b"/");
    if image {
        table.mount(b"/initrd", Source::Directory, b"/");
        table.mount(b"/initrd/bin", Source::Image, b"/bin");
    }
    if image || !media.is_empty() {
        table.mount(b"/media", Source::Directory, b"/");
    }
    if !media.is_empty() {
        let mut path = [0u8; MOUNT_PATH_MAX];
        path[..7].copy_from_slice(b"/media/");
        path[7..7 + media.len()].copy_from_slice(media);
        table.mount(&path[..7 + media.len()], Source::Media, b"/");
    }
}

/// J995_r62_001: whether nothing may be created, changed or removed at `path`: it is in the
/// boot image, or in a directory that only holds mounts.
fn is_read_only_mount(path: &[u8]) -> bool {
    matches!(mounts().route(path).0, Source::Directory | Source::Image)
}

/// Which session serves `path`, the path that session knows it by, and the `FD_FILE_*` mount
/// bit a descriptor opened through it keeps (0 for the root grant). ENOENT for a name in a
/// directory that only holds mounts.
fn vfs_route(path: &[u8]) -> Result<(u32, &[u8], u8)> {
    let (source, served) = mounts().route(path);
    let mount = match source {
        Source::Directory => return Err(Errno(crate::header::errno::ENOENT)),
        Source::Root => 0,
        Source::Image => FD_FILE_BIN_FS,
        Source::Media => FD_FILE_MEDIA_FS,
    };
    Ok((vfs_channel_for_flags(mount), served, mount))
}

/// J995_r62_001: `st_dev` for a mount bit: each session numbers its own files, so equal file
/// ids on two of them are two files.
fn mount_dev(mount: u8) -> u64 {
    VFS_DEV + u64::from(mount & FD_FILE_MOUNT_MASK)
}

/// What `stat` needs to know about a path.
struct PathStat {
    kind: u8,
    mode: u16,
    size: u64,
    ino: u64,
    dev: u64,
}

/// J995_r62_001: one directory that exists only in the mount table.
const MOUNT_DIRECTORY: PathStat = PathStat {
    kind: VFS_STAT_KIND_DIRECTORY,
    mode: 0o555,
    size: 0,
    ino: 0,
    dev: MOUNT_DIRECTORY_DEV,
};
const MOUNT_DIRECTORY_DEV: u64 = VFS_DEV + 1; // no `mount_dev` value: bit 0 is O_APPEND

/// Stat a canonical absolute path through the session that serves it.
fn path_stat(path: &[u8]) -> Result<PathStat> {
    use crate::header::errno::EIO;

    if let Some(ino) = mounts().directory(path) {
        return Ok(PathStat { ino, ..MOUNT_DIRECTORY });
    }
    let (channel, served, mount) = vfs_route(path)?;
    let mut request = [0u8; 3 + VFS_MAX_PATH];
    request[0] = VFS_OP_STAT;
    request[1..3].copy_from_slice(&(served.len() as u16).to_le_bytes());
    request[3..3 + served.len()].copy_from_slice(served);
    let mut reply = [0u8; VFS_STAT_REPLY_LEN];
    let n = vfs_call_on(channel, &request[..3 + served.len()], &mut reply)?;
    if reply[0] != VFS_OK {
        // The parent of a mount point exists even where its filesystem has no such directory.
        if reply[0] == VFS_NOT_FOUND && mounts().children(path).next().is_some() {
            return Ok(MOUNT_DIRECTORY);
        }
        return Err(vfs_errno(reply[0]));
    }
    if n < VFS_STAT_REPLY_LEN_V1 {
        return Err(Errno(EIO));
    }
    let kind = reply[1];
    Ok(PathStat {
        kind,
        mode: if mount == FD_FILE_BIN_FS {
            0o555
        } else {
            u16::from_le_bytes(reply[2..4].try_into().unwrap())
        },
        size: u64::from_le_bytes(reply[4..12].try_into().unwrap()),
        ino: reply_id(&reply, n, VFS_STAT_REPLY_LEN_V1),
        dev: mount_dev(mount),
    })
}

fn vfs_channel_for_flags(flags: u8) -> u32 {
    if flags & FD_FILE_BIN_FS != 0 {
        BIN_FS_HANDLE.load(Ordering::Relaxed)
    } else if flags & FD_FILE_MEDIA_FS != 0 {
        MEDIA_FS_HANDLE.load(Ordering::Relaxed)
    } else {
        FS_HANDLE.load(Ordering::Relaxed)
    }
}

fn tty_call(request: &[u8], reply: &mut [u8]) -> Result<usize> {
    use crate::header::errno::{EIO, ENOTTY};

    let channel = TTY_HANDLE.load(Ordering::Relaxed);
    if channel == 0 {
        return Err(Errno(ENOTTY));
    }
    if channel_write_bytes(channel, request) != 0 {
        return Err(Errno(EIO));
    }
    let n = channel_read_bytes(channel, reply);
    if n == 0 || n == u64::MAX {
        return Err(Errno(EIO));
    }
    Ok(n as usize)
}

// ---- J971_r37_001 (PLAN/028 NS1): the working directory and this process's pid ----------
// A process's working directory is an absolute, normalized path inside its filesystem grant
// (the grant's root is `/`). It is seeded by the spawner's STARTUP_TAG_PROC record, else by
// `PWD` from the environment (Sora's launcher sets it), else `/`. `chdir` checks that the
// target is a directory; every relative path resolves against it. A pid is the process koid
// (D3a): ThreadSelf returns it in x3, and a parent names a child by the same koid. — TEAL
// The wire's cwd bound and the shared runtime state must evolve together.
const _: [(); VFS_MAX_PATH] = [(); runtime_process::CWD_CAPACITY];

fn cwd_seed(path: &[u8]) {
    let result = unsafe { runtime_process::__kumo_rt_cwd_set_v1(path.as_ptr(), path.len(), 0) };
    if result != 0 {
        // Preserve startup's existing invalid/missing-PWD fallback.
        unsafe { runtime_process::__kumo_rt_cwd_set_v1(b"/".as_ptr(), 1, 0); }
    }
}

/// Copy shared cwd, lazily seeding PWD only when no process record/chdir initialized it.
fn cwd_copy(out: &mut [u8; VFS_MAX_PATH]) -> usize {
    let copied = unsafe { runtime_process::__kumo_rt_cwd_copy_v1(out.as_mut_ptr(), out.len()) };
    if copied >= 0 { return copied as usize; }
    let pwd = unsafe { crate::header::stdlib::getenv(c"PWD".as_ptr().cast()) };
    let bytes = if pwd.is_null() { &b""[..] } else {
        unsafe { core::ffi::CStr::from_ptr(pwd.cast()) }.to_bytes()
    };
    let seeded = unsafe { runtime_process::__kumo_rt_cwd_set_v1(bytes.as_ptr(), bytes.len(), 1) };
    if seeded != 0 {
        unsafe { runtime_process::__kumo_rt_cwd_set_v1(b"/".as_ptr(), 1, 1); }
    }
    let copied = unsafe { runtime_process::__kumo_rt_cwd_copy_v1(out.as_mut_ptr(), out.len()) };
    usize::try_from(copied).expect("native runtime cwd initialized within VFS_MAX_PATH")
}

/// ThreadSelf's x3 (J971_r37_001): the caller's process koid, 0 on a kernel that predates it.
fn thread_self_process_koid() -> u64 {
    let koid;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") SYSCALL_THREAD_SELF,
            inlateout("x0") 0_u64 => _,
            inlateout("x1") 0_u64 => _,
            inlateout("x2") 0_u64 => _,
            inlateout("x3") 0_u64 => koid,
            clobber_abi("C"),
            options(nostack),
        );
    }
    koid
}

fn self_pid() -> pid_t {
    let cached = runtime_process::__kumo_rt_process_id_v1(0);
    if cached != 0 { return cached as pid_t; }
    runtime_process::__kumo_rt_process_id_v1(thread_self_process_koid().max(1)) as pid_t
}

/// The record a spawned child takes as STARTUP_TAG_PROC: our pid and the child's cwd.
fn signal_mask() -> u64 {
    SIGNAL_MASK.get().unwrap_or_else(|| {
        runtime_process::__kumo_rt_signal_mask_v1(runtime_process::signal::MASK_INITIAL, 0)
    })
}

fn proc_record(cwd: &[u8], mask: u64, ignored: u64) -> Option<u32> {
    let mut wire = [0; runtime_process::PROCESS_RECORD_BYTES];
    runtime_process::encode_process_record(
        self_pid() as u64, cwd, runtime_process::InitialSignals { mask, ignored }, &mut wire,
    )?;
    let vmo = vmo_create_raw(wire.len() as u64)?;
    for (index, chunk) in wire.chunks(256).enumerate() {
        if vmo_write(vmo, (index * 256) as u64, chunk.as_ptr(), chunk.len()) != 0 {
            close_handle(vmo);
            return None;
        }
    }
    Some(vmo)
}

/// Take a STARTUP_TAG_PROC record: the parent's pid and our initial cwd.
fn take_proc_record(vmo: u32) {
    let Some(wire) = runtime_process::take_process_record(
        vmo,
        |vmo, offset, out| vmo_read(vmo, offset, out.as_mut_ptr(), out.len()) == 0,
        close_handle,
    ) else { return; };
    let mut signals = [0; 2];
    let status = unsafe {
        runtime_process::__kumo_rt_process_record_apply_v1(wire.as_ptr(), wire.len(), signals.as_mut_ptr())
    };
    // A failed read or malformed record is ignored as a whole; it never publishes a
    // partial parent/cwd/signal state, and its transferred VMO has already been closed.
    if status == 0 {
        // NR1c: the owner commits the initial and gating masks and the SIG_IGN set, and
        // drops SIGKILL/SIGSTOP from both, as bare startup does.
        let _ = runtime_process::__kumo_rt_signal_startup_v1(signals[0], signals[1]);
    }
}

/// A directory check for chdir: VFS_OP_STAT on an already resolved absolute path.
fn require_directory(path: &[u8]) -> Result<()> {
    use crate::header::errno::ENOTDIR;

    if path != b"/" && path_stat(path)?.kind != VFS_STAT_KIND_DIRECTORY {
        return Err(Errno(ENOTDIR));
    }
    Ok(())
}

/// Resolve paths inside the filesystem grant, normalizing absolute paths as well as
/// relative paths against the cwd. No path can walk above the grant's root. — KESTREL
fn vfs_path<'a>(path: &'a [u8], buf: &'a mut [u8; VFS_MAX_PATH]) -> Result<&'a [u8]> {
    use crate::header::errno::{ENOENT, ENAMETOOLONG};

    if path.is_empty() {
        return Err(Errno(ENOENT));
    }
    // J971_r37_001: a relative path resolves against the working directory (`.` is the
    // directory itself), so `cd sub && cat file` reads /sub/file. — TEAL
    let mut cwd = [0u8; VFS_MAX_PATH];
    let cwd_len = if path[0] == b'/' { 0 } else { cwd_copy(&mut cwd) };
    let len = normalize_path(&cwd[..cwd_len], path, buf).ok_or(Errno(ENAMETOOLONG))?;
    Ok(&buf[..len])
}

/// Map a vfs status byte onto the closest honest errno.
fn vfs_errno(status: u8) -> Errno {
    use crate::header::errno::{
        EACCES, EAGAIN, EBADF, EEXIST, EINVAL, EIO, EISDIR, ENOENT, ENOSPC, ENOTDIR, ENOTEMPTY,
        EOPNOTSUPP,
    };

    match status {
        VFS_NOT_FOUND => Errno(ENOENT),
        VFS_BAD_HANDLE => Errno(EBADF),
        VFS_IS_DIR => Errno(EISDIR),
        VFS_BAD_REQUEST => Errno(EINVAL),
        VFS_NO_SPACE => Errno(ENOSPC),
        VFS_ACCESS_DENIED => Errno(EACCES),
        VFS_IO_ERROR => Errno(EIO),
        VFS_NOT_DIR => Errno(ENOTDIR),
        VFS_EXISTS => Errno(EEXIST),
        VFS_NOT_EMPTY => Errno(ENOTEMPTY),
        VFS_WOULD_BLOCK => Errno(EAGAIN),
        VFS_NOT_SUPPORTED => Errno(EOPNOTSUPP),
        _ => Errno(EIO),
    }
}

/// Resolve an `…at` path against the cwd or a directory descriptor's recorded path.
/// Absolute names ignore dirfd; both forms normalize dot components. — KESTREL
fn at_path<'a>(dirfd: c_int, path: &'a [u8], buf: &'a mut [u8; VFS_MAX_PATH]) -> Result<&'a [u8]> {
    use crate::header::{
        errno::{EINVAL, ENOENT, ENAMETOOLONG},
        fcntl::AT_FDCWD,
    };

    if path.is_empty() {
        return Err(Errno(ENOENT));
    }
    if dirfd == AT_FDCWD || path.first() == Some(&b'/') {
        return vfs_path(path, buf);
    }
    let Some(FdSlot::Dir {
        path: dir_path,
        path_len,
        ..
    }) = fd_slot(dirfd).map(|slot| *slot)
    else {
        return Err(Errno(EINVAL));
    };
    let dir = &dir_path[..usize::from(path_len)];
    let len = normalize_path(dir, path, buf).ok_or(Errno(ENAMETOOLONG))?;
    Ok(&buf[..len])
}

/// One status-only `kumo-vfs` exchange on the session a route chose (J981_r48_001: every
/// caller names its session). The SH3 namespace ops answer exactly one status byte on success
/// or failure alike; `vfs_call_on` already rejects a dead channel.
fn vfs_status_on(channel: u32, request: &[u8]) -> Result<()> {
    let mut reply = [0u8; 4];
    vfs_call_on(channel, request, &mut reply)?;
    if reply[0] != VFS_OK {
        return Err(vfs_errno(reply[0]));
    }
    Ok(())
}

/// One `OP_LOCK` exchange (`[op][handle][operation]`, one status byte) for an open
/// file handle (SH3-d2b). A conflicting holder answers WOULD_BLOCK, which `vfs_errno`
/// maps to EAGAIN — the errno both flock(2) with LOCK_NB and the fcntl lock calls
/// report. — TIMBERDOODLE
fn vfs_lock(fildes: c_int, operation: u8) -> Result<()> {
    use crate::header::errno::EBADF;

    let Some(FdSlot::File { handle, flags, .. }) = fd_slot(fildes).map(|slot| *slot) else {
        return Err(Errno(EBADF));
    };
    let mut request = [0u8; LOCK_REQUEST_LEN];
    request[0] = VFS_OP_LOCK;
    request[1..5].copy_from_slice(&handle.to_le_bytes());
    request[5] = operation;
    vfs_status_on(vfs_channel_for_flags(flags), &request)
}

/// Fetch one `OP_READ_DIR` page for `path` from entry `start` and lay whole `dirent`
/// records into `buf` (SH3-d2c). Each record carries the musl aarch64 layout std and
/// libc read: `d_ino` at 0, the resume cookie at 8, `d_reclen` at 16, `d_type` at 18
/// and the NUL-terminated name from 19 — the same shape relibc's DIR consumes. Records
/// never straddle the returned length, cookies are entry indexes (record i's cookie is
/// the index of the record after it), and a record that cannot fit is EINVAL for the
/// caller to grow the buffer and retry from the same cookie. — TIMBERDOODLE
///
/// J995_r62_001: after the server's last entry come the mount points in this directory that
/// the server does not list itself, with cookies from `MOUNT_COOKIE`.
fn dir_read_page(path: &[u8], start: u32, buf: &mut [u8]) -> Result<usize> {
    use crate::header::errno::{EINVAL, ENOENT};

    let mounts = mounts();
    let listed = mounts.directory(path).is_none();
    if listed && start < MOUNT_COOKIE {
        match dir_read_served(path, start, buf) {
            Ok(0) => {}
            Err(Errno(ENOENT)) if mounts.children(path).next().is_some() => {}
            page => return page,
        }
    }
    let first = start.saturating_sub(MOUNT_COOKIE);
    let mut written = 0usize;
    for (index, name) in (0u32..).zip(mounts.children(path)).skip(first as usize) {
        if listed && is_served(path, name) {
            continue;
        }
        match dir_record(&mut buf[written..], MOUNT_COOKIE + index + 1, true, name) {
            Some(len) => written += len,
            None if written == 0 => return Err(Errno(EINVAL)),
            None => break,
        }
    }
    Ok(written)
}

/// J995_r62_001: the cookie of the first mount point in a listing; servers count from 0.
const MOUNT_COOKIE: u32 = 1 << 31;

/// Whether the session that serves directory `dir` has `name` in it, whatever is mounted there.
fn is_served(dir: &[u8], name: &[u8]) -> bool {
    let Ok((channel, served, _)) = vfs_route(dir) else {
        return false;
    };
    let mut path = [0u8; VFS_MAX_PATH];
    let Some(len) = normalize_path(served, name, &mut path) else {
        return false;
    };
    let mut request = [0u8; 3 + VFS_MAX_PATH];
    request[0] = VFS_OP_STAT;
    request[1..3].copy_from_slice(&(len as u16).to_le_bytes());
    request[3..3 + len].copy_from_slice(&path[..len]);
    let mut reply = [0u8; VFS_STAT_REPLY_LEN];
    vfs_call_on(channel, &request[..3 + len], &mut reply).is_ok() && reply[0] == VFS_OK
}

/// Lay one `dirent` record at the start of `buf`; `None` when it does not fit.
fn dir_record(buf: &mut [u8], cookie: u32, directory: bool, name: &[u8]) -> Option<usize> {
    use crate::header::dirent::{DT_DIR, DT_REG};

    let reclen = (19 + name.len() + 1 + 7) & !7;
    let rec = buf.get_mut(..reclen)?;
    rec.fill(0);
    rec[0..8].copy_from_slice(&u64::from(cookie).to_le_bytes()); // d_ino: synthetic
    rec[8..16].copy_from_slice(&u64::from(cookie).to_le_bytes()); // d_off: resume cookie
    rec[16..18].copy_from_slice(&(reclen as u16).to_le_bytes());
    rec[18] = if directory { DT_DIR } else { DT_REG } as u8;
    rec[19..19 + name.len()].copy_from_slice(name);
    Some(reclen)
}

/// One page of the entries the server lists.
fn dir_read_served(path: &[u8], start: u32, buf: &mut [u8]) -> Result<usize> {
    use crate::header::errno::{EINVAL, EIO};

    let (channel, remote, _) = vfs_route(path)?;
    let mut request = [0u8; 7 + VFS_MAX_PATH];
    request[0] = VFS_OP_READ_DIR;
    request[1..5].copy_from_slice(&start.to_le_bytes());
    request[5..7].copy_from_slice(&(remote.len() as u16).to_le_bytes());
    request[7..7 + remote.len()].copy_from_slice(remote);
    let mut reply = [0u8; VFS_READ_DIR_BUF];
    let n = vfs_call_on(channel, &request[..7 + remote.len()], &mut reply)?;
    if reply[0] != VFS_OK {
        return Err(vfs_errno(reply[0]));
    }
    if n < 2 {
        return Err(Errno(EIO));
    }
    let count = reply[1];
    let mut at = 2usize;
    let mut written = 0usize;
    for i in 0..u32::from(count) {
        let header = reply.get(at..at + VFS_DIR_RECORD_HEADER).ok_or(Errno(EIO))?;
        let directory = header[0] & VFS_DIR_RECORD_DIRECTORY != 0;
        let name_len = usize::from(header[9]);
        let name = reply
            .get(at + VFS_DIR_RECORD_HEADER..at + VFS_DIR_RECORD_HEADER + name_len)
            .ok_or(Errno(EIO))?;
        at += VFS_DIR_RECORD_HEADER + name_len;
        match dir_record(&mut buf[written..], start + i + 1, directory, name) {
            Some(len) => written += len,
            None if written == 0 => return Err(Errno(EINVAL)),
            None => break,
        }
    }
    Ok(written)
}

/// Encode a one-path SH3 request (`[op][len u16][path]`) and exchange it.
fn vfs_path_status(op: u8, path: &[u8]) -> Result<()> {
    use crate::header::errno::{ENAMETOOLONG, EROFS};

    if is_read_only_mount(path) {
        return Err(Errno(EROFS));
    }
    if path.len() > VFS_MAX_PATH {
        return Err(Errno(ENAMETOOLONG));
    }
    let (channel, path, _) = vfs_route(path)?;
    let mut request = [0u8; 3 + VFS_MAX_PATH];
    request[0] = op;
    request[1..3].copy_from_slice(&(path.len() as u16).to_le_bytes());
    request[3..3 + path.len()].copy_from_slice(path);
    vfs_status_on(channel, &request[..3 + path.len()])
}

/// Encode a two-path SH3 request (`[op][len u16][from][len u16][to]`) and exchange it.
fn vfs_two_path_status(op: u8, from: &[u8], to: &[u8]) -> Result<()> {
    use crate::header::errno::{ENAMETOOLONG, EROFS, EXDEV};

    if is_read_only_mount(from) || is_read_only_mount(to) {
        return Err(Errno(EROFS));
    }
    if from.len() > VFS_MAX_PATH || to.len() > VFS_MAX_PATH {
        return Err(Errno(ENAMETOOLONG));
    }
    // J981_r48_001: both names must live on one session; across views it is EXDEV, as a
    // rename between two Linux mounts is, and `mv` falls back to copy-and-delete.
    let (channel, from, from_mount) = vfs_route(from)?;
    let (_, to, to_mount) = vfs_route(to)?;
    if from_mount != to_mount {
        return Err(Errno(EXDEV));
    }
    let mut request = [0u8; 5 + 2 * VFS_MAX_PATH];
    request[0] = op;
    request[1..3].copy_from_slice(&(from.len() as u16).to_le_bytes());
    request[3..3 + from.len()].copy_from_slice(from);
    let at = 3 + from.len();
    request[at..at + 2].copy_from_slice(&(to.len() as u16).to_le_bytes());
    request[at + 2..at + 2 + to.len()].copy_from_slice(to);
    vfs_status_on(channel, &request[..at + 2 + to.len()])
}

/// Ask the server to record a synthetic mode (SH3-d). FAT stores no permission bits; the
/// mount-scoped server keeps the value in its mode table and reports it from stat. A
/// per-launch server owns no table and answers `NOT_SUPPORTED`, which callers treat as
/// "keep the synthetic default", not as a failure.
fn vfs_chmod(path: &[u8], mode: mode_t) -> Result<()> {
    use crate::header::errno::ENAMETOOLONG;

    if path.len() > VFS_MAX_PATH {
        return Err(Errno(ENAMETOOLONG));
    }
    let (channel, path, _) = vfs_route(path)?;
    let mut request = [0u8; 5 + VFS_MAX_PATH];
    request[0] = VFS_OP_CHMOD;
    request[1..3].copy_from_slice(&((mode & 0o7777) as u16).to_le_bytes());
    request[3..5].copy_from_slice(&(path.len() as u16).to_le_bytes());
    request[5..5 + path.len()].copy_from_slice(path);
    vfs_status_on(channel, &request[..5 + path.len()])
}

/// Fill a `stat` from the fields FAT can honestly answer. Device, inode, owner, and
/// timestamps stay zero — the wire reply carries none — while kind, mode (synthetic, per
/// SH3-d), and size are real. `stat::default()` seeds the struct so every field is
/// written even when the caller's out-pointer is uninitialized. — TIMBERDOODLE
///
/// J944_r10_001: the reply now carries the server's file id. A nonzero id becomes st_ino on
/// device VFS_DEV, so st_dev/st_ino name one file, as POSIX requires and libc++'s
/// `equivalent`/`copy_file` rely on; with all zeros every file was "the same file". — TEAL
fn fill_stat(mut buf: Out<'_, stat>, file_type: mode_t, mode: u16, nlink: u64, size: u64, dev: u64, ino: u64) {
    let mut st = stat::default();
    if ino != 0 {
        st.st_dev = dev as _;
        st.st_ino = ino as _;
    }
    st.st_mode = file_type | mode_t::from(mode & 0o7777);
    st.st_nlink = nlink as _;
    st.st_size = size as _;
    st.st_blksize = 512;
    st.st_blocks = size.div_ceil(512) as _;
    unsafe { *buf.as_mut_ptr() = st };
}

fn fd_slot(fildes: c_int) -> Option<&'static mut FdSlot> {
    let index = usize::try_from(fildes).ok()?;
    if index >= FD_SLOTS {
        return None;
    }
    // One table, one writer; see `FD_TABLE`.
    unsafe { (&raw mut FD_TABLE).cast::<FdSlot>().add(index).as_mut() }
}

/// The file id after a reply's pre-id fields, or 0 when the reply ends there (J944_r10_001).
fn reply_id(reply: &[u8], n: usize, at: usize) -> u64 {
    if n < at + 8 {
        return 0;
    }
    reply
        .get(at..at + 8)
        .and_then(|bytes| bytes.try_into().ok())
        .map_or(0, u64::from_le_bytes)
}

/// Whether an open descriptor has `flag` (FLAG_*) in the shared owner.
fn fd_flag(fd: c_int, flag: u32) -> bool {
    let word = runtime_process::__kumo_rt_fd_word_v1(fd);
    runtime_process::fd::is_open(word) && word as u32 & flag != 0
}

fn set_fd_flag(fd: c_int, flag: u32, value: bool) {
    let _ = runtime_process::__kumo_rt_fd_set_flags_v1(fd, flag, if value { flag } else { 0 });
}

/// The owner's flag bits for a descriptor about to be installed.
fn fd_flags(nonblock: bool, cloexec: bool, pipe: bool) -> u32 {
    (if nonblock { FLAG_NONBLOCK } else { 0 })
        | (if cloexec { FLAG_CLOEXEC } else { 0 })
        | (if pipe { FLAG_PIPE } else { 0 })
}

fn fd_nonblock(fildes: c_int) -> bool {
    fd_flag(fildes, FLAG_NONBLOCK)
}

fn set_fd_nonblock(fildes: c_int, nonblock: bool) {
    set_fd_flag(fildes, FLAG_NONBLOCK, nonblock);
}

fn fd_cloexec(fd: c_int) -> bool {
    fd_flag(fd, FLAG_CLOEXEC)
}

fn set_fd_cloexec(fd: c_int, value: bool) {
    set_fd_flag(fd, FLAG_CLOEXEC, value);
}

fn fd_pipe(fd: c_int) -> bool {
    fd_flag(fd, FLAG_PIPE)
}

fn local_nonblock(handle: u32, value: bool) {
    for fd in 0..FD_SLOTS as c_int {
        if matches!(fd_slot(fd), Some(FdSlot::LocalSocket(h)) if *h == handle) {
            set_fd_nonblock(fd, value);
        }
    }
}

unsafe fn local_name(address: *mut sockaddr, length: *mut socklen_t) -> Result<()> {
    use crate::header::{errno::EFAULT, sys_socket::constants::AF_UNIX};
    if address.is_null() || length.is_null() { return Err(Errno(EFAULT)); }
    let family = (AF_UNIX as u16).to_ne_bytes();
    unsafe {
        core::ptr::copy_nonoverlapping(family.as_ptr(), address.cast::<u8>(), (*length as usize).min(2));
        *length = 2;
    }
    Ok(())
}

fn local_send(handle: u32, bytes: &[u8], no_signal: bool, nonblock: bool) -> Result<usize> {
    use crate::header::errno::{EAGAIN, EIO, EPIPE};
    let mut written = 0;
    for chunk in bytes.chunks(CHANNEL_MESSAGE_MAX) {
        let status = channel_write_stream(handle, chunk, nonblock);
        if status != 0 {
            if written != 0 { return Ok(written); }
            return Err(if status as u32 as i32 == STATUS_PEER_CLOSED {
                if no_signal { Errno(EPIPE) } else { broken_pipe() }
            } else if status as u32 as i32 == KUMO_SHOULD_WAIT { Errno(EAGAIN) } else { Errno(EIO) });
        }
        written += chunk.len();
    }
    Ok(written)
}

/// Readiness probes preserve all consumed bytes in the same stash reads use. This
/// supplies level-triggered readiness, including timeout-zero and partial reads. — KESTREL
fn channel_ready(handle: u32) -> bool {
    with_pipe_stash(|stash| {
        if stash.iter().any(|s| s.handle == handle && s.start < s.end) { return true; }
        let Some(slot) = stash.iter_mut().find(|s| s.handle == 0) else { return false; };
        let n = channel_read_bytes_nonblock(handle, &mut slot.bytes);
        // A watch can have been copied just before another thread closes its last
        // descriptor. An invalid capability is not readable data. — KESTREL
        if (n as u32 as i32) < 0 { return false; }
        if n != 0 {
            slot.handle = handle;
            slot.start = 0;
            slot.end = (n as usize).min(CHANNEL_MESSAGE_MAX);
        }
        true
    })
}

fn epoll_snapshot(set: u8) -> Option<EpollSet> {
    EPOLL_TABLE.lock().get(usize::from(set)).copied().flatten()
}

/// Release an epoll set: unbind every watched channel, close the port, free the slot.
fn epoll_release(set: u8) {
    let instance = EPOLL_TABLE.lock().get_mut(usize::from(set)).and_then(Option::take);
    if let Some(instance) = instance {
        for watched in instance.entries.iter().flatten() {
            if watched.bound {
                let _ = port_unbind_raw(instance.port, watched.handle);
            }
        }
        close_handle(instance.port);
    }
}

/// Like close on Linux epoll: discard watches when their final descriptor alias
/// closes. A watch remains live if another fd still owns the same channel.
fn epoll_forget_handle(handle: u32) {
    let mut table = EPOLL_TABLE.lock();
    for instance in table.iter_mut().flatten() {
        for watched in &mut instance.entries {
            if watched.is_some_and(|entry| entry.handle == handle) {
                if let Some(entry) = watched.take() {
                    if entry.bound { let _ = port_unbind_raw(instance.port, handle); }
                }
            }
        }
    }
}

fn port_create_raw() -> Option<u32> {
    syscall_ok(syscall4(SYSCALL_PORT_CREATE, 0, 0, 0, 0))
}

fn port_bind_raw(port: u32, object: u32) -> u64 {
    syscall4(SYSCALL_PORT_BIND, u64::from(port), u64::from(object), 0, 0)
}

fn port_unbind_raw(port: u32, object: u32) -> u64 {
    syscall4(SYSCALL_PORT_UNBIND, u64::from(port), u64::from(object), 0, 0)
}

/// Block until a bound object signals; the answer is that object's koid (0 on failure).
fn port_wait_raw(port: u32) -> u64 {
    syscall4(SYSCALL_PORT_WAIT, u64::from(port), 0, 0, 0)
}

fn timer_create_raw(delay_ns: u64) -> Option<u32> {
    syscall_ok(syscall4(SYSCALL_TIMER_CREATE, delay_ns, 0, 0, 0))
}

/// One timed park (J966_r33_001): a private port bound to a one-shot timer of `delay_ns`.
/// Every handle is closed before returning; a refused timer, bind or wait is EIO.
fn sleep_once(delay_ns: u64) -> Result<()> {
    use crate::header::errno::EIO;

    let port = port_create_raw().ok_or(Errno(EIO))?;
    let Some(timer) = timer_create_raw(delay_ns) else {
        close_handle(port);
        return Err(Errno(EIO));
    };
    let bound = port_bind_raw(port, timer) == 0;
    let woke = bound && port_wait_raw(port) != 0;
    if bound {
        let _ = port_unbind_raw(port, timer);
    }
    close_handle(timer);
    close_handle(port);
    if woke { Ok(()) } else { Err(Errno(EIO)) }
}

/// Park until the process behind `process` terminates (SH4 waitpid): a private port bound
/// to the process object, which the kernel signals `TERMINATED` — replayed at bind time
/// when the child already ended. Any wake releases the caller; it re-reaps and re-checks.
fn wait_process_terminated(process: u32) -> Result<()> {
    use crate::header::errno::EIO;

    let port = port_create_raw().ok_or(Errno(EIO))?;
    let bound = port_bind_raw(port, process) == 0;
    let woke = bound && port_wait_raw(port) != 0;
    if bound {
        let _ = port_unbind_raw(port, process);
    }
    close_handle(port);
    if woke {
        Ok(())
    } else {
        Err(Errno(EIO))
    }
}

/// Older launchers allocate one page; a failed read beyond that page ends the copy,
/// not the valid prefix. New larger startup VMOs are copied in bounded chunks. — KESTREL
fn vmo_read_all(vmo: u32, out: &mut [u8]) -> bool {
    let mut offset = 0;
    for chunk in out.chunks_mut(256) {
        if vmo_read(vmo, offset as u64, chunk.as_mut_ptr(), chunk.len()) != 0 { return false; }
        offset += chunk.len();
    }
    true
}

fn startup_read(vmo: u32, out: &mut [u8]) -> usize {
    let mut copied = 0;
    for chunk in out.chunks_mut(256) {
        if vmo_read(vmo, copied as u64, chunk.as_mut_ptr(), chunk.len()) != 0 { break; }
        copied += chunk.len();
    }
    copied
}

fn wait_any_terminated() -> Result<()> {
    use crate::header::errno::{ECHILD, EIO};
    let port = port_create_raw().ok_or(Errno(EIO))?;
    let mut bound = [0u32; MAX_CHILDREN]; let mut n = 0;
    let mut failed = false;
    rt_for_each_live_child(|child| {
        if failed || n == MAX_CHILDREN { return; }
        let process = child.process as u32;
        if port_bind_raw(port, process) != 0 { failed = true; return; }
        bound[n] = process; n += 1;
    });
    let woke = !failed && n > 0 && port_wait_raw(port) != 0;
    for &handle in &bound[..n] { let _ = port_unbind_raw(port, handle); }
    close_handle(port);
    if woke { Ok(()) } else { Err(Errno(if n == 0 { ECHILD } else { EIO })) }
}

/// J980_r45_001: a descriptor number this thread holds reserved. Nobody else is handed it,
/// and it reads as closed until `install` publishes what it names. Dropping it unused (an
/// error on the way) frees the number again.
struct FdReservation(c_int);

impl FdReservation {
    /// Write what the descriptor names, then publish it as open with `flags`, so it is never
    /// visible without its FD_CLOEXEC.
    fn install(self, slot: FdSlot, flags: u32) -> c_int {
        let fd = self.0;
        core::mem::forget(self);
        if let Some(target) = fd_slot(fd) {
            *target = slot;
        }
        let _ = runtime_process::__kumo_rt_fd_commit_v1(fd, flags);
        fd
    }
}

impl Drop for FdReservation {
    fn drop(&mut self) {
        let _ = runtime_process::__kumo_rt_fd_release_v1(self.0);
    }
}

/// Claim the lowest free descriptor at or above 3, as `open` does here: 0..2 belong to the
/// granted streams.
fn fd_alloc() -> Option<FdReservation> {
    fd_alloc_from(3)
}

/// Claim the lowest free descriptor at or above `min` (POSIX F_DUPFD semantics).
fn fd_alloc_from(min: c_int) -> Option<FdReservation> {
    let fd = runtime_process::__kumo_rt_fd_reserve_v1(min);
    (fd >= 0).then_some(FdReservation(fd as c_int))
}

/// Install `slot` at exactly `fd` if that number is free (startup intake, dup2).
fn fd_install_exact(fd: c_int, slot: FdSlot, flags: u32) -> bool {
    let claimed = runtime_process::__kumo_rt_fd_reserve_exact_v1(fd);
    if claimed < 0 {
        return false;
    }
    FdReservation(fd).install(slot, flags);
    true
}

/// J980_r45_002: one operation's pin on an open descriptor. While any pin is held, a close
/// only marks the descriptor closing: what it names (the channel, the file handle, the offset
/// it writes back) stays intact, and the number cannot be reused. The last pin to drop
/// finishes the close.
struct FdUse(c_int);

fn fd_use(fd: c_int) -> Result<FdUse> {
    if runtime_process::__kumo_rt_fd_enter_v1(fd) == 0 {
        Ok(FdUse(fd))
    } else {
        Err(Errno(crate::header::errno::EBADF))
    }
}

impl Drop for FdUse {
    fn drop(&mut self) {
        if runtime_process::__kumo_rt_fd_leave_v1(self.0) == runtime_process::fd::FD_LAST {
            fd_finish_close(self.0);
        }
    }
}

/// Tear down a closing descriptor nothing uses any more and free its number.
fn fd_finish_close(fd: c_int) {
    let teardown = {
        let _table = FD_LOCK.lock();
        fd_take(fd, None, true)
    };
    if let Some(teardown) = teardown {
        teardown.run();
    }
}

/// True when the shared owner holds `fd` open (not free, reserved or closing).
fn fd_is_open(fd: c_int) -> bool {
    runtime_process::fd::is_open(runtime_process::__kumo_rt_fd_word_v1(fd))
}

/// What a close or a dup2 replacement leaves to release once `FD_LOCK` is dropped.
enum Teardown {
    None,
    Epoll(u8),
    Channel(u32),
    Socket(u32),
    File(u32, u8),
}

impl Teardown {
    fn run(self) {
        match self {
            Teardown::None => {}
            Teardown::Epoll(set) => epoll_release(set),
            Teardown::Channel(handle) => {
                epoll_forget_handle(handle);
                pipe_stash_drop(handle);
                close_handle(handle);
            }
            Teardown::Socket(id) => {
                let _ = net_call(KNS1_OP_CLOSE, id, 0, 0, &[]);
            }
            Teardown::File(handle, flags) => vfs_close_handle(handle, flags),
        }
    }
}

/// Empty `fildes` and, if `free`, free its number; call under `FD_LOCK`. `None` if it was not
/// open. What it named is released only with its last alias, and never while `keep` (dup2's
/// source) names it too.
fn fd_take(fildes: c_int, keep: Option<FdSlot>, free: bool) -> Option<Teardown> {
    let slot = fd_slot(fildes)?;
    let taken = core::mem::replace(slot, FdSlot::Closed);
    if matches!(taken, FdSlot::Closed) {
        return None;
    }
    if free {
        let _ = runtime_process::__kumo_rt_fd_release_v1(fildes);
    }
    Some(match taken {
        FdSlot::Epoll { set } => Teardown::Epoll(set),
        // Release the channel end with its last alias (SH4): a pipe peer must see
        // PEER_CLOSED when this process is done writing or reading.
        FdSlot::Input(handle) | FdSlot::Output(handle) | FdSlot::LocalSocket(handle) => {
            if channel_alias_count(handle, fildes) == 0
                && keep.is_none_or(|source| handle_matches_no_source(handle, source))
            {
                Teardown::Channel(handle)
            } else {
                Teardown::None
            }
        }
        // Release the session's socket when this was its last descriptor; a dup2 alias
        // keeps it alive, and a dead session cannot fail the close.
        FdSlot::Socket { id, .. } => {
            let source_same = matches!(keep, Some(FdSlot::Socket { id: other, .. }) if other == id);
            if socket_alias_count(id, fildes) == 0 && !source_same {
                Teardown::Socket(id)
            } else {
                Teardown::None
            }
        }
        // Release the server-side slot (SH3-d2d): a vfs handle is a server-table index with
        // no lifetime of its own, so client close is what frees it. J956_r22_001: only with
        // its last alias; a dup of it must keep working.
        FdSlot::File { handle, flags, .. } => {
            let mount = flags & FD_FILE_MOUNT_MASK;
            let source_same = matches!(keep, Some(FdSlot::File { handle: h, flags: sf, .. }) if h == handle && sf & FD_FILE_MOUNT_MASK == mount);
            if file_alias_count(handle, mount, fildes) == 0 && !source_same {
                Teardown::File(handle, flags)
            } else {
                Teardown::None
            }
        }
        _ => Teardown::None,
    })
}

// J976_r43_001 (NR1c): spawned children (SH4) are recorded in kumo-rt's child registry
// (`process_child.rs`): pid (= process koid, D3a), retained process and signal-channel
// handles, the dispositions the child last reported, and its exit code once reaped. The
// former unsynchronized `static mut` table is gone; the registry serializes every access.

fn close_handle(handle: u32) {
    if handle != 0 {
        let _ = syscall4(SYSCALL_HANDLE_CLOSE, u64::from(handle), 0, 0, 0);
    }
}

/// J986_r53_001 (PLAN/032 Q3, D4 a): whether this process holds an admin login's kernel-log
/// channel, the only way to read the log (`klogctl`).
pub(crate) fn klog_granted() -> bool {
    KLOG_HANDLE.load(Ordering::Relaxed) != 0
}

/// One snapshot of the kernel log from Sora over the kernel-log channel: up to `out.len()` of
/// its newest bytes, copied into `out` in order; returns the count. EPERM without the channel,
/// or once the login session that granted it has ended (Sora closed it); EIO when Sora could
/// not read the log. — TEAL
pub(crate) fn klog_read_tail(out: &mut [u8]) -> Result<usize> {
    use crate::header::errno::{EIO, EPERM};
    let klog = KLOG_HANDLE.load(Ordering::Relaxed);
    if klog == 0 {
        return Err(Errno(EPERM));
    }
    let (ours, theirs) = channel_pair().ok_or(Errno(EIO))?;
    if channel_write_bytes_with_handle(klog, &[KLOG_OP_READ], theirs) != 0 {
        close_handle(theirs);
        close_handle(ours);
        return Err(Errno(EPERM));
    }
    let mut reply = [0u8; KLOG_REPLY_LEN];
    let (count, vmo) = channel_read_with_handle(ours, &mut reply);
    close_handle(ours);
    let vmo = vmo as u32;
    let ok = count == KLOG_REPLY_LEN as u64 && reply[0] == KLOG_STATUS_OK && vmo != 0;
    if !ok {
        if vmo != 0 {
            close_handle(vmo);
        }
        // No reply at all means Sora closed the channel's server end: the session is over.
        return Err(Errno(if count > KLOG_REPLY_LEN as u64 { EPERM } else { EIO }));
    }
    let len = (u32::from_le_bytes([reply[1], reply[2], reply[3], reply[4]]) as usize)
        .min(KLOG_SNAPSHOT_MAX);
    let take = len.min(out.len());
    let mut offset = len - take;
    let mut copied = 0;
    // VmoRead copies at most 256 bytes a call.
    for chunk in out[..take].chunks_mut(256) {
        if vmo_read(vmo, offset as u64, chunk.as_mut_ptr(), chunk.len()) != 0 {
            close_handle(vmo);
            return Err(Errno(EIO));
        }
        offset += chunk.len();
        copied += chunk.len();
    }
    close_handle(vmo);
    Ok(copied)
}

fn install_startup_handle(slot: &AtomicU32, handle: u32) {
    let old = slot.swap(handle, Ordering::Relaxed);
    if old != 0 && old != handle {
        close_handle(old);
    }
}


fn le16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn le64(bytes: &[u8], at: usize) -> u64 {
    let mut word = [0u8; 8];
    word.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(word)
}

/// Map a KNS1 status to the errno a POSIX caller expects (DESIGN/026 §6 to errno.h).
fn net_status_errno(status: u16) -> Errno {
    use crate::header::errno::{
        EADDRINUSE, EADDRNOTAVAIL, EAFNOSUPPORT, EAGAIN, EBADF, ECONNREFUSED, ECONNRESET,
        EINPROGRESS, EINVAL, EIO, EISCONN, EMFILE, EMSGSIZE, ENOENT, ENOSYS, ENETUNREACH,
        ENOTCONN, EPIPE, ETIMEDOUT,
    };
    Errno(match status {
        1 | 2 | 3 => EINVAL,   // BadVersion / BadOp / BadLength
        4 => EBADF,            // BadSocket
        5 => ECONNRESET,       // StaleSession
        6 => EMFILE,           // QuotaExceeded
        7 => EADDRINUSE,
        8 => EADDRNOTAVAIL,
        9 => ECONNREFUSED,
        10 => ECONNRESET,
        11 => ENOTCONN,
        12 => EISCONN,
        13 => EAGAIN,
        14 => EINPROGRESS,
        15 => ETIMEDOUT,
        16 => EMSGSIZE,
        17 => EAFNOSUPPORT,    // Unsupported: a capability this stack lacks
        18 => EINVAL,
        19 => EPIPE,           // ShutDown
        20 => ENETUNREACH,
        21 => ECONNRESET,      // ProtocolViolation
        22 => ENOENT,          // NotFound
        23 => ENOSYS,          // NotConfigured
        _ => EIO,
    })
}

fn net_status_ok(status: u16) -> Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(net_status_errno(status))
    }
}

/// One `kns1` request/reply exchange. The session is strictly request/reply — one
/// outstanding message at a time — so the blocking read answers this write. Returns
/// (status, generation, socket, result, payload length); the payload stays in NET_MESSAGE.
fn net_exchange(
    handle: u32,
    op: u16,
    socket: u32,
    generation: u32,
    flags: u16,
    arg: u64,
    payload: &[u8],
) -> Result<(u16, u32, u32, u64, usize)> {
    use crate::header::errno::{ECONNRESET, EINVAL, EIO};

    let total = KNS1_HEADER_LEN
        .checked_add(payload.len())
        .ok_or(Errno(EIO))?;
    if total > KNS1_MESSAGE_MAX || payload.len() > u16::MAX as usize {
        return Err(Errno(EINVAL));
    }
    let request_id = loop {
        let id = NET_NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
        if id != 0 {
            break id;
        }
    };
    // SAFETY: one table, one writer; see `NET_MESSAGE`. The request is fully copied and
    // written before the reply is read over it.
    let message = unsafe { (&raw mut NET_MESSAGE).as_mut().unwrap() };
    message[0..4].copy_from_slice(&KNS1_MAGIC);
    message[4..6].copy_from_slice(&KNS1_VERSION.to_le_bytes());
    message[6..8].copy_from_slice(&op.to_le_bytes());
    message[8..12].copy_from_slice(&request_id.to_le_bytes());
    message[12..16].copy_from_slice(&socket.to_le_bytes());
    message[16..20].copy_from_slice(&generation.to_le_bytes());
    message[20..22].copy_from_slice(&flags.to_le_bytes());
    message[22..24].copy_from_slice(&(payload.len() as u16).to_le_bytes());
    message[24..32].copy_from_slice(&arg.to_le_bytes());
    message[KNS1_HEADER_LEN..total].copy_from_slice(payload);
    if channel_write_bytes(handle, &message[..total]) != 0 {
        return Err(Errno(EIO));
    }
    let n = channel_read_bytes(handle, message);
    if n == u64::MAX || (n as usize) < KNS1_HEADER_LEN {
        // The kernel answers a closed channel with none: the session provider is gone.
        return Err(Errno(ECONNRESET));
    }
    let n = n as usize;
    if message[0..4] != KNR1_MAGIC
        || le16(message, 4) != KNS1_VERSION
        || le16(message, 22) as usize != n - KNS1_HEADER_LEN
        || le32(message, 8) != request_id
    {
        return Err(Errno(EIO));
    }
    Ok((
        le16(message, 20),
        le32(message, 16),
        le32(message, 12),
        le64(message, 24),
        n - KNS1_HEADER_LEN,
    ))
}

/// Establish the session generation once: HELLO travels with generation 0, and its answer
/// carries the generation every later request must repeat.
fn net_hello(handle: u32) -> Result<()> {
    use crate::header::errno::EIO;

    let (status, generation, _socket, _result, _len) =
        net_exchange(handle, KNS1_OP_HELLO, 0, 0, 0, 0, &[])?;
    net_status_ok(status)?;
    if generation == 0 {
        return Err(Errno(EIO));
    }
    NET_GENERATION.store(generation, Ordering::Relaxed);
    Ok(())
}

fn net_session() -> Result<u32> {
    use crate::header::errno::EACCES;

    let handle = NET_HANDLE.load(Ordering::Relaxed);
    if handle == 0 {
        // Network access is a launcher decision (DESIGN/026 §4): without the session
        // capability a socket cannot exist, and pretending otherwise would be a stub.
        return Err(Errno(EACCES));
    }
    Ok(handle)
}

fn net_call(
    op: u16,
    socket: u32,
    arg: u64,
    flags: u16,
    payload: &[u8],
) -> Result<(u16, u32, u64, usize)> {
    use crate::header::errno::ECONNRESET;

    let handle = net_session()?;
    let mut generation = NET_GENERATION.load(Ordering::Relaxed);
    if generation == 0 {
        net_hello(handle)?;
        generation = NET_GENERATION.load(Ordering::Relaxed);
    }
    let (status, reply_generation, reply_socket, result, len) =
        net_exchange(handle, op, socket, generation, flags, arg, payload)?;
    if reply_generation != generation {
        // A different generation is a different session; nothing ties this reply to us.
        return Err(Errno(ECONNRESET));
    }
    Ok((status, reply_socket, result, len))
}


const FD_SOCK_NONBLOCK: u8 = 1;
/// Bit 0 of FdSlot::File::flags: O_APPEND (SH3-d2d).
const FD_FILE_APPEND: u8 = 1 << 0;
/// J972_r38_002 (PLAN/028 NS4): file handle lives on `BIN_FS_HANDLE` (read-only `/initrd/bin`).
const FD_FILE_BIN_FS: u8 = 1 << 2;
/// J981_r48_001: file handle lives on `MEDIA_FS_HANDLE` (`/media/<label>`).
const FD_FILE_MEDIA_FS: u8 = 1 << 3;
/// The bits that name which session a file handle belongs to: handles are only comparable,
/// and only aliases, within one session.
const FD_FILE_MOUNT_MASK: u8 = FD_FILE_BIN_FS | FD_FILE_MEDIA_FS;
const SOCKET_KIND_UDP: u8 = 1;
const SOCKET_KIND_TCP: u8 = 2;

fn socket_info(fildes: c_int) -> Result<(u32, u8, u8, u16, u16)> {
    use crate::header::errno::{EBADF, ENOTSOCK};

    match fd_slot(fildes).map(|slot| *slot) {
        Some(FdSlot::Socket {
            id,
            kind,
            flags,
            rcv_timeo_ms,
            snd_timeo_ms,
        }) => Ok((id, kind, flags, rcv_timeo_ms, snd_timeo_ms)),
        Some(FdSlot::Closed) | None => Err(Errno(EBADF)),
        Some(_) => Err(Errno(ENOTSOCK)),
    }
}

/// How many descriptors other than `skip` name the same session socket.
/// Descriptors other than `skip` that name the same channel handle (SH4): `dup2` copies a
/// channel slot by handle, so the kernel handle is released only with its last alias —
/// otherwise a pipe writer's `close` would never let the reader see PEER_CLOSED.
fn channel_alias_count(handle: u32, skip: c_int) -> usize {
    let mut count = 0;
    for index in 0..FD_SLOTS {
        if index as c_int == skip {
            continue;
        }
        match fd_slot(index as c_int) {
            Some(FdSlot::Input(other)) | Some(FdSlot::Output(other)) | Some(FdSlot::LocalSocket(other)) if *other == handle => {
                count += 1;
            }
            _ => {}
        }
    }
    count
}

/// True unless `source` itself names `handle` (dup2 onto an alias of the source).
fn handle_matches_no_source(handle: u32, source: FdSlot) -> bool {
    !matches!(source, FdSlot::Input(other) | FdSlot::Output(other) | FdSlot::LocalSocket(other) if other == handle)
}

/// J956_r22_001: descriptors other than `skip` that alias the open file `handle`. A vfs
/// handle is per open, and dup copies it, so equal handles in one process are one open file
/// description (POSIX): they share the offset, the size and O_APPEND, and the server-side
/// entry closes with the last of them.
fn file_alias_count(handle: u32, mount: u8, skip: c_int) -> usize {
    let mut count = 0;
    for index in 0..FD_SLOTS {
        if index as c_int == skip {
            continue;
        }
        if let Some(FdSlot::File { handle: other, flags, .. }) = fd_slot(index as c_int) {
            if *other == handle && *flags & FD_FILE_MOUNT_MASK == mount {
                count += 1;
            }
        }
    }
    count
}

/// J956_r22_001: after `fildes` moved its offset, size or flags, give every alias of the same
/// open file the same values, so `dup`, `dup2` and `F_DUPFD` share one file position.
fn file_share(fildes: c_int) {
    let _table = FD_LOCK.lock();
    let Some(FdSlot::File { handle, offset, size, flags, .. }) = fd_slot(fildes).map(|slot| *slot) else {
        return;
    };
    let mount = flags & FD_FILE_MOUNT_MASK;
    for index in 0..FD_SLOTS {
        if index as c_int == fildes {
            continue;
        }
        if let Some(FdSlot::File { handle: other, offset: o, size: s, flags: f, .. }) = fd_slot(index as c_int) {
            if *other == handle && *f & FD_FILE_MOUNT_MASK == mount {
                *o = offset;
                *s = size;
                *f = flags;
            }
        }
    }
}

/// Release the server-side entry of an open file (SH3-d2d). Best-effort: a close never
/// surfaces server failure.
fn vfs_close_handle(handle: u32, flags: u8) {
    let mut request = [0u8; CLOSE_REQUEST_LEN];
    request[0] = VFS_OP_CLOSE;
    request[1..5].copy_from_slice(&handle.to_le_bytes());
    let mut reply = [0u8; 1];
    let _ = vfs_call_on(vfs_channel_for_flags(flags), &request, &mut reply);
}

fn socket_alias_count(id: u32, skip: c_int) -> usize {
    let mut count = 0;
    for index in 0..FD_SLOTS {
        if index as c_int == skip {
            continue;
        }
        if let Some(FdSlot::Socket { id: other, .. }) = fd_slot(index as c_int) {
            if *other == id {
                count += 1;
            }
        }
    }
    count
}

/// Wait for `interest` on a socket, honoring a POSIX timeout budget: 0 blocks until
/// ready; otherwise expiry answers EAGAIN. The bounded windows keep every single KNS1
/// wait under the stack's own 60 s cap.
fn wait_interest(id: u32, interest: u8, timeout_ms: u16) -> Result<()> {
    use crate::header::errno::EAGAIN;

    const WINDOW_MS: u32 = 2000;
    let mut remaining = if timeout_ms == 0 {
        None
    } else {
        Some(u32::from(timeout_ms))
    };
    loop {
        let window = remaining.map_or(WINDOW_MS, |r| r.clamp(1, WINDOW_MS));
        let (status, _s, _r, _len) = net_call(
            KNS1_OP_WAIT,
            id,
            u64::from(interest) | (u64::from(window) << 32),
            0,
            &[],
        )?;
        match status {
            0 => return Ok(()),
            15 => {
                if let Some(r) = remaining.as_mut() {
                    *r = r.saturating_sub(window);
                    if *r == 0 {
                        return Err(Errno(EAGAIN));
                    }
                }
            }
            other => return Err(net_status_errno(other)),
        }
    }
}

/// Stream send: one KNS1 SEND per call, so partial sends surface exactly as POSIX
/// defines them. A full buffer blocks through WAIT_WRITABLE unless nonblocking.
fn stream_send(info: (u32, u8, u8, u16, u16), data: &[u8]) -> Result<usize> {
    use crate::header::errno::EAGAIN;

    let (id, _kind, flags, _rcv, snd_timeo) = info;
    if data.is_empty() {
        return Ok(0);
    }
    let chunk = &data[..data.len().min(KNS1_STREAM_PAYLOAD_MAX)];
    loop {
        let (status, _s, result, _len) = net_call(KNS1_OP_SEND, id, 0, 0, chunk)?;
        match status {
            0 => return Ok(result as usize),
            13 => {
                if flags & FD_SOCK_NONBLOCK != 0 {
                    return Err(Errno(EAGAIN));
                }
                wait_interest(id, KNS1_WAIT_WRITABLE, snd_timeo)?;
            }
            other => return Err(net_status_errno(other)),
        }
    }
}

/// Stream receive: one KNS1 RECV per call; a zero-length answer is the orderly EOF.
fn stream_recv(
    info: (u32, u8, u8, u16, u16),
    nonblock: bool,
    out: *mut u8,
    len: usize,
    address: *mut sockaddr,
    address_len: *mut socklen_t,
) -> Result<usize> {
    use crate::header::errno::EAGAIN;

    let (id, _kind, _flags, rcv_timeo, _snd) = info;
    if len == 0 {
        return Ok(0);
    }
    let max = len.min(KNS1_STREAM_PAYLOAD_MAX);
    loop {
        let (status, _s, _result, payload_len) = net_call(KNS1_OP_RECV, id, max as u64, 0, &[])?;
        match status {
            0 => {
                let message = unsafe { (&raw const NET_MESSAGE).as_ref().unwrap() };
                let data = &message[KNS1_HEADER_LEN..KNS1_HEADER_LEN + payload_len];
                let take = data.len().min(max);
                if take > 0 {
                    unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), out, take) };
                }
                if !address.is_null() && !address_len.is_null() {
                    fill_sockaddr_from_getname(id, true, address, address_len)?;
                }
                return Ok(take);
            }
            13 => {
                if nonblock {
                    return Err(Errno(EAGAIN));
                }
                wait_interest(id, KNS1_WAIT_READABLE, rcv_timeo)?;
            }
            other => return Err(net_status_errno(other)),
        }
    }
}

/// Fill a C sockaddr from KNS1 GETNAME (payload: local addr then peer addr).
fn fill_sockaddr_from_getname(
    id: u32,
    peer: bool,
    address: *mut sockaddr,
    address_len: *mut socklen_t,
) -> Result<()> {
    use crate::header::errno::EIO;

    let (status, _s, _r, payload_len) = net_call(KNS1_OP_GET_NAME, id, 0, 0, &[])?;
    net_status_ok(status)?;
    if payload_len < 2 * KNS1_ADDR_LEN {
        return Err(Errno(EIO));
    }
    let message = unsafe { (&raw const NET_MESSAGE).as_ref().unwrap() };
    let base = KNS1_HEADER_LEN + if peer { KNS1_ADDR_LEN } else { 0 };
    let filled = sockaddr_in_fill(
        [
            message[base + 4],
            message[base + 5],
            message[base + 6],
            message[base + 7],
        ],
        le16(message, base + 2),
    );
    let cap = unsafe { (*address_len as usize).min(SOCKADDR_IN_LEN) };
    unsafe {
        core::ptr::copy_nonoverlapping(filled.as_ptr(), address.cast::<u8>(), cap);
        *address_len = SOCKADDR_IN_LEN as socklen_t;
    }
    Ok(())
}

fn socket_id(fildes: c_int) -> Result<u32> {
    use crate::header::errno::{EBADF, ENOTSOCK};

    match fd_slot(fildes).map(|slot| *slot) {
        Some(FdSlot::Socket { id, .. }) => Ok(id),
        Some(FdSlot::Closed) | None => Err(Errno(EBADF)),
        Some(_) => Err(Errno(ENOTSOCK)),
    }
}

/// Parse the C `sockaddr_in` KUMO accepts: IPv4 only, `sizeof(sockaddr_in)` bytes.
///
/// SAFETY: the caller passes the pointer POSIX defined together with its length.
unsafe fn sockaddr_in_parse(
    address: *const sockaddr,
    address_len: socklen_t,
) -> Result<([u8; 4], u16)> {
    use crate::header::errno::{EAFNOSUPPORT, EINVAL};
    use crate::header::sys_socket::constants::AF_INET;

    if address.is_null() {
        return Err(Errno(EINVAL));
    }
    if (address_len as usize) < SOCKADDR_IN_LEN {
        return Err(Errno(EINVAL));
    }
    let bytes = unsafe { core::slice::from_raw_parts(address.cast::<u8>(), SOCKADDR_IN_LEN) };
    if c_int::from(u16::from_ne_bytes([bytes[0], bytes[1]])) != AF_INET {
        return Err(Errno(EAFNOSUPPORT));
    }
    Ok((
        [bytes[4], bytes[5], bytes[6], bytes[7]],
        u16::from_be_bytes([bytes[2], bytes[3]]),
    ))
}

fn sockaddr_in_fill(ip: [u8; 4], port: u16) -> [u8; SOCKADDR_IN_LEN] {
    use crate::header::sys_socket::constants::AF_INET;

    let mut out = [0u8; SOCKADDR_IN_LEN];
    out[0..2].copy_from_slice(&(AF_INET as u16).to_ne_bytes());
    out[2..4].copy_from_slice(&port.to_be_bytes());
    out[4..8].copy_from_slice(&ip);
    out
}

/// A startup precondition failed before stdio existed. Report through the granted output
/// channel — the only authority held this early — and exit with a distinct status, so a
/// program that never reached `main` can never be read as one that ran. — TIMBERDOODLE
fn startup_fail(message: &[u8]) -> ! {
    let handle = STDERR_HANDLE.load(Ordering::Relaxed);
    if handle != 0 {
        let _ = syscall4(
            SYSCALL_CHANNEL_WRITE,
            u64::from(handle),
            message.as_ptr() as u64,
            message.len() as u64,
            0,
        );
    }
    <Sys as Pal>::exit(STARTUP_FAILURE_STATUS)
}

/// Drain KUMO's finite bootstrap capability set, keeping only what this slice can honour.
///
/// Unknown capabilities are closed rather than becoming ambient authority. Returns the
/// granted argv VMO, or `0` when the launcher granted none. — KESTREL / TIMBERDOODLE
fn take_bootstrap_capabilities(bootstrap: u32) -> (u32, u32) {
    let mut argv_vmo = 0_u32;
    let mut env_vmo = 0_u32;
    let mut redirect_vmos = [0_u32; REDIRECT_MAX];
    let mut redirect_count = 0usize;
    // Room for `[STARTUP_TAG_BIND][tag][path]`, the longest message. `[b'M'][label]`
    // (J981_r48_001) is at most 1 + MEDIA_LABEL_MAX; every other one is one or four bytes.
    let mut bytes = [0u8; 2 + MOUNT_PATH_MAX];
    let mut media = [0u8; MEDIA_LABEL_MAX];
    let mut media_len = 0usize;
    let mut binds = [[0u8; MOUNT_PATH_MAX]; 2];
    let mut bind_lens = [0usize; 2];
    let mut extra: [Option<(u8, u32, u8)>; FD_SLOTS] = [None; FD_SLOTS];
    let mut aliases: [Option<(u8, u8)>; FD_SLOTS] = [None; FD_SLOTS];
    loop {
        let (count, raw_handle) = channel_read_with_handle(bootstrap, &mut bytes);
        if count == 0 || count == u64::MAX {
            break;
        }
        let handle = raw_handle as u32;
        if count >= 4 && matches!(bytes[0], STARTUP_TAG_FD | STARTUP_TAG_FD_ALIAS) && usize::from(bytes[1]) < FD_SLOTS {
            let fd = usize::from(bytes[1]);
            if bytes[0] == STARTUP_TAG_FD {
                extra[fd] = Some((bytes[2], handle, bytes[3]));
            } else {
                aliases[fd] = Some((bytes[2], bytes[3]));
                close_handle(handle);
            }
            continue;
        }
        // J995_r62_001: a second path for the boot image's programs. There is no other bind.
        if bytes[0] == STARTUP_TAG_BIND {
            let path = &bytes[2..(count as usize).clamp(2, 2 + MOUNT_PATH_MAX)];
            if let Some(slot) = bind_lens.iter().position(|len| *len == 0) {
                if bytes[1] == STARTUP_TAG_BIN_FS {
                    binds[slot][..path.len()].copy_from_slice(path);
                    bind_lens[slot] = path.len();
                }
            }
            close_handle(handle);
            continue;
        }
        if handle == 0 { continue; }
        // J981_r48_001: the `/media/<label>` session arrives with its label. A message that
        // does not fit, or whose label is not a media name, grants nothing.
        if bytes[0] == STARTUP_TAG_MEDIA_FS {
            let len = count as usize;
            if (2..=bytes.len()).contains(&len)
                && MEDIA_FS_HANDLE.load(Ordering::Relaxed) == 0
                && is_media_label(&bytes[1..len])
            {
                media_len = len - 1;
                media[..media_len].copy_from_slice(&bytes[1..len]);
                install_startup_handle(&MEDIA_FS_HANDLE, handle);
            } else {
                close_handle(handle);
            }
            continue;
        }
        match bytes[0] {
            STARTUP_TAG_STDIN => install_startup_handle(&STDIN_HANDLE, handle),
            STARTUP_TAG_STDOUT => install_startup_handle(&STDOUT_HANDLE, handle),
            STARTUP_TAG_STDERR => install_startup_handle(&STDERR_HANDLE, handle),
            STARTUP_TAG_ARGV => {
                close_handle(core::mem::replace(&mut argv_vmo, handle));
            }
            STARTUP_TAG_FS => install_startup_handle(&FS_HANDLE, handle),
            STARTUP_TAG_FS_MOUNT => install_startup_handle(&FS_MOUNT_HANDLE, handle),
            STARTUP_TAG_BIN_FS => install_startup_handle(&BIN_FS_HANDLE, handle),
            STARTUP_TAG_BIN_FS_MOUNT => install_startup_handle(&BIN_FS_MOUNT_HANDLE, handle),
            STARTUP_TAG_MEDIA_FS_MOUNT => install_startup_handle(&MEDIA_FS_MOUNT_HANDLE, handle),
            STARTUP_TAG_REDIRECT if redirect_count < REDIRECT_MAX => {
                redirect_vmos[redirect_count] = handle;
                redirect_count += 1;
            }
            STARTUP_TAG_TTY => install_startup_handle(&TTY_HANDLE, handle),
            STARTUP_TAG_KLOG => install_startup_handle(&KLOG_HANDLE, handle),
            STARTUP_TAG_NET => install_startup_handle(&NET_HANDLE, handle),
            STARTUP_TAG_SIGNAL => install_startup_handle(&SIGNAL_HANDLE, handle),
            STARTUP_TAG_ENV => {
                close_handle(core::mem::replace(&mut env_vmo, handle));
            }
            STARTUP_TAG_PROC => take_proc_record(handle),
            _ => close_handle(handle),
        }
    }
    close_handle(bootstrap);
    mount_grants(&media[..media_len]);
    for (path, len) in binds.iter().zip(bind_lens).filter(|(_, len)| *len != 0) {
        // A path the table refuses is not mounted, and what was there stays visible.
        unsafe { &mut *(&raw mut MOUNTS) }.bind(&path[..len], Source::Image, b"/bin");
    }

    // Today's launcher grants one output channel. Treat it as both POSIX output
    // streams until distinct stderr authority is supplied. — KESTREL
    let stdout = STDOUT_HANDLE.load(Ordering::Relaxed);
    let stderr = STDERR_HANDLE.load(Ordering::Relaxed);
    if stderr == 0 {
        STDERR_HANDLE.store(stdout, Ordering::Relaxed);
    } else if stdout == 0 {
        STDOUT_HANDLE.store(stderr, Ordering::Relaxed);
    }

    // Seat the granted channels as the descriptors C expects them at. A stream that was not
    // granted leaves its descriptor closed rather than aliased onto one that was: a program
    // reading fd 0 it never received must fail, not quietly read somewhere else.
    let stdin = STDIN_HANDLE.load(Ordering::Relaxed);
    let stdout = STDOUT_HANDLE.load(Ordering::Relaxed);
    let stderr = STDERR_HANDLE.load(Ordering::Relaxed);
    if stdin != 0 {
        fd_install_exact(0, FdSlot::Input(stdin), 0);
    }
    for (fildes, handle) in [(1, stdout), (2, stderr)] {
        if handle == 0 {
            continue;
        }
        fd_install_exact(fildes, FdSlot::Output(handle), 0);
    }
    for (fd, item) in extra.iter().enumerate() {
        let Some((kind, handle, flags)) = *item else { continue; };
        let _ = Sys::close(fd as c_int);
        let slot = match kind {
            1 => FdSlot::Input(handle), 2 => FdSlot::Output(handle),
            3 => FdSlot::LocalSocket(handle), 4 => FdSlot::Null,
            _ => { close_handle(handle); continue; },
        };
        fd_install_exact(fd as c_int, slot, fd_flags(flags & 1 != 0, flags & 2 != 0, flags & 4 != 0 && matches!(kind, 1 | 2)));
    }
    for (fd, alias) in aliases.iter().enumerate() {
        if let Some((from, flags)) = *alias {
            if Sys::dup2(c_int::from(from), fd as c_int).is_ok() {
                set_fd_nonblock(fd as c_int, flags & 1 != 0); set_fd_cloexec(fd as c_int, flags & 2 != 0);
            }
        }
    }
    apply_startup_redirects(&redirect_vmos[..redirect_count]);
    for fd in 0..FD_SLOTS as c_int {
        if fd_cloexec(fd) { let _ = Sys::close(fd); }
    }
    for (fd, target) in [(0, &STDIN_HANDLE), (1, &STDOUT_HANDLE), (2, &STDERR_HANDLE)] {
        let handle = match fd_slot(fd).copied() {
            Some(FdSlot::Input(h) | FdSlot::Output(h) | FdSlot::LocalSocket(h)) => h,
            _ => 0,
        };
        target.store(handle, Ordering::Relaxed);
    }
    (argv_vmo, env_vmo)
}

/// SH2: turn a granted env VMO into relibc's environment. The strings are copied out
/// and leaked for the process lifetime (as `start.rs`'s `copy_string_array` does), the
/// pointer array lands in `OUR_ENVIRON`, and `environ` names it, so relibc's getenv,
/// setenv and unsetenv keep owning one array. No grant installs the empty environment.
/// — TIMBERDOODLE
unsafe fn install_environ(env_vmo: u32) {
    use alloc::ffi::CString;
    use alloc::vec::Vec;

    let mut pointers: Vec<*mut c_char> = Vec::new();
    if env_vmo != 0 {
        // Only one startup path runs before user threads. Keep the expanded input
        // in the process startup storage: legacy launchers have a 16KiB stack. — KESTREL
        let buffer = unsafe { core::slice::from_raw_parts_mut((&raw mut ENV_IMAGE).cast::<u8>(), ENV_BYTES) };
        if startup_read(env_vmo, buffer) >= 4 {
            let count = u32::from_le_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]) as usize;
            let mut pos = 4usize;
            let mut taken = 0usize;
            while taken < count.min(ENV_MAX) && pos < ENV_BYTES {
                let start = pos;
                while pos < ENV_BYTES && buffer[pos] != 0 {
                    pos += 1;
                }
                if pos == ENV_BYTES {
                    break;
                }
                if let Ok(text) = CString::new(&buffer[start..pos]) {
                    pointers.push(text.into_raw());
                    taken += 1;
                }
                pos += 1;
            }
        }
    }
    pointers.push(core::ptr::null_mut());
    unsafe {
        crate::platform::OUR_ENVIRON.unsafe_set(pointers);
        crate::platform::environ = crate::platform::OUR_ENVIRON.unsafe_mut().as_mut_ptr();
    }
}

/// Lay KUMO's granted capabilities out as the SysV initial-process image.
///
/// KUMO packs argv as `[argc: u32 LE][arg0]\0[arg1]\0 …` into one read-only VMO, so the
/// copied page can back the `argv` pointers directly. `envp` is deliberately a lone
/// terminator: KUMO grants no environment capability yet, and inventing one here would be
/// ambient authority wearing a POSIX name. `AT_PHDR`/`AT_PHENT`/`AT_PHNUM` are read from
/// this image's own mapped ELF header, which is how relibc's static TLS setup finds
/// `PT_TLS` without the kernel loader growing a POSIX opinion. — TIMBERDOODLE
unsafe fn build_startup_image(argv_vmo: u32, env_vmo: u32) -> &'static Stack {
    unsafe extern "C" {
        /// Defined by the linker when the ELF header is covered by a `PT_LOAD` segment.
        static __ehdr_start: [u8; 64];
    }

    let image = (&raw mut STARTUP_IMAGE).cast::<usize>();
    let argv_bytes = (&raw mut ARGV_IMAGE).cast::<u8>();
    let env_bytes = (&raw mut ENV_IMAGE).cast::<u8>();

    let mut argc = 0_usize;
    if argv_vmo != 0 && startup_read(argv_vmo, unsafe { core::slice::from_raw_parts_mut(argv_bytes, ARGV_BYTES) }) >= 4 {
        let header = unsafe { core::ptr::read_unaligned(argv_bytes.cast::<[u8; 4]>()) };
        let packed = u32::from_le_bytes(header) as usize;
        let mut pos = header.len();
        while argc < packed.min(ARGV_MAX) && pos < ARGV_BYTES {
            let start = pos;
            while pos < ARGV_BYTES && unsafe { *argv_bytes.add(pos) } != 0 {
                pos += 1;
            }
            if pos == ARGV_BYTES {
                // A truncated tail is dropped rather than published unterminated.
                break;
            }
            unsafe { image.add(1 + argc).write(argv_bytes.add(start) as usize) };
            argc += 1;
            pos += 1;
        }
    }

    // SH2: the env block, same walk as argv; an ungranted program gets an empty envp,
    // which is exactly "no environment", not an ambient one.
    let mut envc = 0_usize;
    if env_vmo != 0 && startup_read(env_vmo, unsafe { core::slice::from_raw_parts_mut(env_bytes, ENV_BYTES) }) >= 4 {
        let header = unsafe { core::ptr::read_unaligned(env_bytes.cast::<[u8; 4]>()) };
        let packed = u32::from_le_bytes(header) as usize;
        let mut pos = header.len();
        while envc < packed.min(ENV_MAX) && pos < ENV_BYTES {
            let start = pos;
            while pos < ENV_BYTES && unsafe { *env_bytes.add(pos) } != 0 {
                pos += 1;
            }
            if pos == ENV_BYTES {
                break;
            }
            unsafe { image.add(2 + argc + envc).write(env_bytes.add(start) as usize) };
            envc += 1;
            pos += 1;
        }
    }

    unsafe {
        image.write(argc);
        image.add(1 + argc).write(0);
        image.add(2 + argc + envc).write(0);
    }

    let ehdr = (&raw const __ehdr_start).cast::<u8>();
    if unsafe { core::ptr::read_unaligned(ehdr.cast::<[u8; 4]>()) } != *b"\x7fELF" {
        startup_fail(b"relibc: no mapped ELF header for KUMO startup\n");
    }
    let phoff = unsafe { core::ptr::read_unaligned(ehdr.add(32).cast::<u64>()) } as usize;
    let phentsize = unsafe { core::ptr::read_unaligned(ehdr.add(54).cast::<u16>()) } as usize;
    let phnum = unsafe { core::ptr::read_unaligned(ehdr.add(56).cast::<u16>()) } as usize;

    let auxv = 3 + argc + envc;
    let vector = [
        AT_PHDR,
        ehdr as usize + phoff,
        AT_PHENT,
        phentsize,
        AT_PHNUM,
        phnum,
        AT_PAGESZ,
        PAGE_SIZE,
        AT_NULL,
        0,
    ];
    for (index, entry) in vector.into_iter().enumerate() {
        unsafe { image.add(auxv + index).write(entry) };
    }

    unsafe { &*image.cast::<Stack>() }
}

/// KUMO's C startup entry. `_start` hands over the finite bootstrap channel and the
/// address of `main`; everything after the SysV image is built — TLS activation, stdio,
/// the init arrays, `main`, and exit — is upstream relibc's own start path. — TIMBERDOODLE
/// The Rust `std` entry's startup intake: install the fd handles from the bootstrap
/// stream exactly as the C start path does, and hand the argv VMO back to the caller,
/// which owns its parse and close. std owns the rest of its runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __kumo_startup(bootstrap: u64) -> u32 {
    let (argv_vmo, env_vmo) = take_bootstrap_capabilities(bootstrap as u32);
    unsafe { install_environ(env_vmo) };
    close_handle(env_vmo);
    // The std entry bypasses relibc_start_v1, which is what normally initializes stdio
    // and the main thread's Pthread record. Without this, exit's flush_io_streams walks
    // a null FILE and faults, and pthread_self has no record (J856). Mirror start.rs's
    // order: stdio first, then pthread; both are idempotent per-process.
    unsafe {
        crate::header::stdio::stdin = crate::header::stdio::default_stdin().get();
        crate::header::stdio::stdout = crate::header::stdio::default_stdout().get();
        crate::header::stdio::stderr = crate::header::stdio::default_stderr().get();
        crate::pthread::init();
    }
    init_spawn_signals();
    argv_vmo
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __relibc_kumo_start(
    bootstrap: u64,
    main: unsafe extern "C" fn(
        argc: isize,
        argv: *mut *mut c_char,
        envp: *mut *mut c_char,
    ) -> c_int,
) -> ! {
    // KUMO does not yet define `tpidr_el0` for a fresh EL0 thread, and firmware leaves a
    // stale value in it. relibc reads a non-zero thread pointer as "TLS is already
    // active", skips its static setup, and then dereferences that stale value. Claiming
    // the register here is the crt0's job — it is this thread's own state, and a later
    // kernel slice that owns the thread pointer makes this a no-op rather than a
    // conflict. — TIMBERDOODLE
    unsafe {
        core::arch::asm!(
            "msr tpidr_el0, xzr",
            options(nomem, nostack, preserves_flags)
        )
    };

    let (argv_vmo, env_vmo) = take_bootstrap_capabilities(bootstrap as u32);
    let stack = unsafe { build_startup_image(argv_vmo, env_vmo) };
    close_handle(argv_vmo);
    close_handle(env_vmo);
    unsafe { crate::start::relibc_start_v1(stack, main) }
}

impl Sys {
    /// NET15: resolve a dotted name through the NET12 resolver over the session channel.
    ///
    /// Polls under the launcher's own netprobe cadence: InProgress and NetUnreachable
    /// are retried while a temporary unbound UDP socket parks the caller in the
    /// netstack's Wait for 200 ms each step — never a spin, because a spinning child
    /// outranks Sora and can starve the very service wave that wires the NIC.
    pub fn resolve_host(host: &str) -> Result<[u8; 4], Errno> {
        use crate::header::errno::{ECONNREFUSED, EINVAL, EIO, ENOENT, ETIMEDOUT};

        let name = host.as_bytes();
        if name.is_empty() || name.len() > 255 {
            return Err(Errno(EINVAL));
        }
        let (status, _s, pause, _len) = net_call(KNS1_OP_SOCKET, 0, KNS1_SOCKET_UDP, 0, &[])?;
        if status != 0 {
            return Err(Errno(EIO));
        }
        // The reply's result word is u64; socket ids ride the u32 fields.
        let pause = pause as u32;
        let mut attempts = 0u32;
        let mut outcome = Err(Errno(ETIMEDOUT));
        loop {
            let (status, _s, result, _len) = net_call(KNS1_OP_RESOLVE, 0, 0, 0, name)?;
            match status {
                0 => {
                    outcome = Ok((result as u32).to_be_bytes());
                    break;
                }
                14 | 20 => {
                    attempts += 1;
                    if attempts > 1500 {
                        break;
                    }
                    let _ = wait_interest(pause, KNS1_WAIT_READABLE, 200);
                }
                22 => {
                    outcome = Err(Errno(ENOENT));
                    break;
                }
                23 => {
                    outcome = Err(Errno(ECONNREFUSED));
                    break;
                }
                _ => {
                    outcome = Err(Errno(EIO));
                    break;
                }
            }
        }
        let _ = net_call(KNS1_OP_CLOSE, pause, 0, 0, &[]);
        outcome
    }

    pub unsafe fn ioctl(fd: c_int, request: c_ulong, out: *mut c_void) -> Result<c_int> {
        use crate::header::{
            errno::{EBADF, EFAULT, EIO, ENOTTY},
            sys_ioctl::{TCGETS, TCSETS, TCSETSF, TCSETSW, TIOCGWINSZ},
        };

        // FIONBIO: std's set_nonblocking asks through ioctl, not fcntl.
        if request == crate::header::sys_ioctl::constants::FIONBIO {
            if out.is_null() {
                return Err(Errno(EFAULT));
            }
            let value = unsafe { core::ptr::read_unaligned(out.cast::<c_int>()) };
            let slot = fd_slot(fd).ok_or(Errno(EBADF))?;
            return match slot {
                FdSlot::LocalSocket(handle) => {
                    local_nonblock(*handle, value != 0);
                    Ok(0)
                }
                FdSlot::Socket { flags, .. } => {
                    *flags = if value != 0 { FD_SOCK_NONBLOCK } else { 0 };
                    Ok(0)
                }
                // A pipe or tty end (SH4): std's piped-output reader flips both pipes.
                FdSlot::Input(_) | FdSlot::Output(_) => {
                    set_fd_nonblock(fd, value != 0);
                    Ok(0)
                }
                FdSlot::Closed => Err(Errno(EBADF)),
                _ => Err(Errno(ENOTTY)),
            };
        }

        match fd_slot(fd).map(|slot| *slot) {
            None | Some(FdSlot::Closed) => return Err(Errno(EBADF)),
            Some(FdSlot::File { .. })
            | Some(FdSlot::Socket { .. })
            | Some(FdSlot::Dir { .. })
            | Some(FdSlot::Epoll { .. })
            | Some(FdSlot::Null) => {
                return Err(Errno(ENOTTY));
            }
            Some(FdSlot::LocalSocket(_)) => return Err(Errno(ENOTTY)),
            Some(FdSlot::Input(_)) | Some(FdSlot::Output(_)) => {}
        }
        if fd_pipe(fd) { return Err(Errno(ENOTTY)); }
        // Unknown requests may carry scalar arguments. Only the controls we implement
        // require a non-null output pointer; the rest must answer ENOTTY. — KESTREL
        if out.is_null() && matches!(request, TCGETS | TCSETS | TCSETSF | TCSETSW | TIOCGWINSZ) {
            return Err(Errno(EFAULT));
        }

        match request {
            TCGETS => {
                let mut reply = [0u8; TTY_REPLY_HEADER_BYTES + 1];
                let n = tty_call(&[TTY_OP_GET_MODE], &mut reply)?;
                if n != reply.len()
                    || reply[0] != TTY_OK
                    || reply[1] != TTY_EVENT_MODE
                    || u16::from_le_bytes([reply[2], reply[3]]) != 0
                    || u16::from_le_bytes([reply[4], reply[5]]) != 1
                {
                    return Err(Errno(EIO));
                }

                let mode = reply[TTY_REPLY_HEADER_BYTES];
                let mut value = termios::default();
                if mode & TTY_MODE_CANONICAL != 0 {
                    value.c_lflag |= ICANON as u32;
                }
                if mode & TTY_MODE_ECHO != 0 {
                    value.c_lflag |= ECHO as u32;
                }
                if mode & TTY_MODE_ISIG != 0 {
                    value.c_lflag |= ISIG as u32;
                }
                value.c_cc[VMIN] = 1;
                unsafe { out.cast::<termios>().write(value) };
                Ok(0)
            }
            TCSETS | TCSETSW | TCSETSF => {
                let value = unsafe { &*out.cast::<termios>() };
                let mode = (if value.c_lflag & ICANON as u32 != 0 {
                    TTY_MODE_CANONICAL
                } else {
                    0
                }) | (if value.c_lflag & ECHO as u32 != 0 {
                    TTY_MODE_ECHO
                } else {
                    0
                }) | (if value.c_lflag & ISIG as u32 != 0 {
                    TTY_MODE_ISIG
                } else {
                    0
                });
                let action = (request - TCSETS) as u8;
                let mut reply = [0u8; TTY_REPLY_HEADER_BYTES];
                let n = tty_call(&[TTY_OP_SET_MODE, mode, action], &mut reply)?;
                if n != reply.len() || reply[0] != TTY_OK {
                    return Err(Errno(EIO));
                }
                Ok(0)
            }
            TIOCGWINSZ => {
                let mut reply = [0u8; TTY_REPLY_HEADER_BYTES + 4];
                let n = tty_call(&[TTY_OP_GET_WINDOW_SIZE], &mut reply)?;
                if n != reply.len()
                    || reply[0] != TTY_OK
                    || reply[1] != TTY_EVENT_WINDOW_SIZE
                    || u16::from_le_bytes([reply[2], reply[3]]) != 0
                    || u16::from_le_bytes([reply[4], reply[5]]) != 4
                {
                    return Err(Errno(EIO));
                }
                let rows = u16::from_le_bytes([
                    reply[TTY_REPLY_HEADER_BYTES],
                    reply[TTY_REPLY_HEADER_BYTES + 1],
                ]);
                let columns = u16::from_le_bytes([
                    reply[TTY_REPLY_HEADER_BYTES + 2],
                    reply[TTY_REPLY_HEADER_BYTES + 3],
                ]);
                if rows == 0 || columns == 0 {
                    return Err(Errno(EIO));
                }
                unsafe {
                    out.cast::<KumoWinsize>().write(KumoWinsize {
                        rows,
                        columns,
                        x_pixels: 0,
                        y_pixels: 0,
                    })
                };
                Ok(0)
            }
            // J971_r37_001: Linux answers ENOTTY for a terminal request it does not
            // serve; ENOSYS made Rust and nix callers treat a probe as a hard failure.
            _ => Err(Errno(crate::header::errno::ENOTTY)),
        }
    }
}

/// Map POSIX clock ids onto the explicit ABI 5 monotonic/realtime selectors. — KESTREL
fn clock_kind(clk_id: clockid_t) -> Result<u64> {
    use crate::header::{
        errno::EINVAL,
        time::{CLOCK_BOOTTIME, CLOCK_MONOTONIC, CLOCK_MONOTONIC_COARSE, CLOCK_MONOTONIC_RAW, CLOCK_REALTIME, CLOCK_REALTIME_COARSE},
    };
    match clk_id {
        CLOCK_MONOTONIC | CLOCK_MONOTONIC_RAW | CLOCK_MONOTONIC_COARSE | CLOCK_BOOTTIME => Ok(0),
        CLOCK_REALTIME | CLOCK_REALTIME_COARSE => Ok(1),
        _ => Err(Errno(EINVAL)),
    }
}

fn clock_nanos(kind: u64) -> Result<u64> {
    let mut nanos = kind;
    let status: u64;
    unsafe {
        core::arch::asm!("svc #0", in("x8") SYSCALL_CLOCK_GET, inlateout("x0") nanos,
             lateout("x1") status, clobber_abi("C"), options(nostack));
    }
    if status == 0 { Ok(nanos) } else { Err(Errno(crate::header::errno::EIO)) }
}

const fn unsupported() -> Errno {
    Errno(crate::header::errno::ENOSYS)
}

impl Pal for Sys {
    /// J953_r19_001: access/faccessat answer from stat. KUMO has no users: holding the
    /// filesystem grant is the permission, so an existing path passes F_OK, R_OK and W_OK
    /// (a write the volume refuses still fails at write time, with the server's error).
    /// X_OK passes for directories (search) and regular files: spawn runs any ELF it can
    /// read and FAT keeps no execute bits. /dev/null is not executable. LLVM's
    /// sys::fs::exists and can_execute (findProgramByName) ride on this. — TEAL
    fn faccessat(fd: c_int, path: CStr, amode: c_int, flags: c_int) -> Result<()> {
        use crate::header::{
            errno::{EACCES, EINVAL, EROFS},
            fcntl::{AT_EACCESS, AT_SYMLINK_NOFOLLOW},
            unistd::{R_OK, W_OK, X_OK},
        };

        if amode & !(R_OK | W_OK | X_OK) != 0 || flags & !(AT_EACCESS | AT_SYMLINK_NOFOLLOW) != 0 {
            return Err(Errno(EINVAL));
        }
        let mut st = stat::default();
        Self::fstatat(fd, Some(path), Out::from_mut(&mut st), 0)?;
        if amode & W_OK != 0 {
            let mut resolved = [0u8; VFS_MAX_PATH];
            if let Ok(abs) = at_path(fd, path.to_bytes(), &mut resolved) {
                if is_read_only_mount(abs) {
                    return Err(Errno(EROFS));
                }
            }
        }
        let kind = st.st_mode & 0o170000;
        if amode & X_OK != 0 && kind != 0o040000 && kind != 0o100000 {
            return Err(Errno(EACCES));
        }
        Ok(())
    }

    unsafe fn brk(addr: *mut c_void) -> Result<*mut c_void> {
        Err(unsupported())
    }

    /// J971_r37_001: resolve, check that it is a directory, then make it the cwd. — TEAL
    fn chdir(path: CStr) -> Result<()> {
        let mut resolved = [0u8; VFS_MAX_PATH];
        let path = vfs_path(path.to_bytes(), &mut resolved)?;
        require_directory(path)?;
        cwd_seed(path);
        Ok(())
    }

    //j759
    /// Monotonic clocks keep their existing counter. Realtime uses the firmware RTC
    /// anchor plus monotonic elapsed time; no RTC returns EIO. CPU-time clocks remain
    /// unsupported. No clock-setting authority is granted. — KESTREL
    fn clock_getres(clk_id: clockid_t, tp: Option<Out<timespec>>) -> Result<()> {
        clock_kind(clk_id)?;
        if let Some(mut tp) = tp {
            tp.write(timespec {
                tv_sec: 0,
                tv_nsec: 1,
            });
        }
        Ok(())
    }

    fn clock_gettime(clk_id: clockid_t, mut tp: Out<timespec>) -> Result<()> {
        let nanos = clock_nanos(clock_kind(clk_id)?)?;
        tp.write(timespec {
            tv_sec: (nanos / 1_000_000_000) as time_t,
            tv_nsec: (nanos % 1_000_000_000) as c_long,
        });
        Ok(())
    }

    unsafe fn clock_settime(clk_id: clockid_t, tp: *const timespec) -> Result<()> {
        Err(unsupported())
    }

    /// Release a descriptor.
    ///
    /// `kumo-vfs` has no close op yet: the server's open table is freed when its channel
    /// does, and the launcher gives each program its own server instance, so a leaked
    /// server-side entry cannot outlive the program that made it. Closing an output
    /// descriptor does not close the underlying channel, which other descriptors alias.
    fn close(fildes: c_int) -> Result<()> {
        use crate::header::errno::EBADF;

        // J980_r45_002: a close marks the descriptor closing. If an operation is still using
        // it, the last one to finish tears it down (`FdUse`); otherwise this close does, now.
        // J980_r45_001: the teardown is decided under FD_LOCK and run after it.
        match runtime_process::__kumo_rt_fd_close_begin_v1(fildes) {
            runtime_process::fd::FD_LAST => {
                fd_finish_close(fildes);
                Ok(())
            }
            0 => Ok(()),
            _ => Err(Errno(EBADF)),
        }
    }

    /// POSIX dup2: the target is replaced by an alias of the source; a socket alias
    /// keeps the session entry alive until the last descriptor naming it closes.
    fn dup2(fildes: c_int, fildes2: c_int) -> Result<c_int> {
        use crate::header::errno::{EBADF, EBUSY};

        if fildes2 < 0 || fildes2 as usize >= FD_SLOTS {
            return Err(Errno(EBADF));
        }
        let teardown = {
            let _table = FD_LOCK.lock();
            let source = *fd_slot(fildes).ok_or(Errno(EBADF))?;
            if matches!(source, FdSlot::Closed) || !fd_is_open(fildes) {
                return Err(Errno(EBADF));
            }
            if fildes == fildes2 {
                return Ok(fildes2);
            }
            let flags = fd_flags(fd_nonblock(fildes), false, fd_pipe(fildes));
            // J980_r45_001: an open target is replaced in place, so its number is never free
            // in between. A free one is claimed; one that an open in another thread holds
            // reserved stays that open's, as on Linux (EBUSY). J980_r45_002: so does a target
            // another thread is using or closing (recorded deviation: Linux replaces it and
            // lets the operation in flight finish on the old file).
            if runtime_process::__kumo_rt_fd_claim_idle_v1(fildes2) == 0 {
                let teardown = fd_take(fildes2, Some(source), false).unwrap_or(Teardown::None);
                FdReservation(fildes2).install(source, flags);
                teardown
            } else if fd_install_exact(fildes2, source, flags) {
                Teardown::None
            } else {
                return Err(Errno(EBUSY));
            }
        };
        teardown.run();
        Ok(fildes2)
    }

    unsafe fn execve(path: CStr, argv: *const *mut c_char, envp: *const *mut c_char) -> Result<()> {
        Err(unsupported())
    }

    unsafe fn fexecve(
        fildes: c_int,
        argv: *const *mut c_char,
        envp: *const *mut c_char,
    ) -> Result<()> {
        Err(unsupported())
    }

    fn exit(status: c_int) -> ! {
        let _ = syscall4(SYSCALL_PROCESS_EXIT, status as u64, 0, 0, 0);
        loop {
            core::hint::spin_loop();
        }
    }

    /// SH5: end this thread only. The kernel unmaps the thread's own stack once it can no
    /// longer touch it (relibc passes a zero size for a caller-provided stack), and the
    /// process's last thread ending this way ends the process with status 0. — TEAL
    unsafe fn exit_thread(stack_base: *mut (), stack_size: usize) -> ! {
        let _ = syscall4(
            SYSCALL_THREAD_EXIT,
            stack_base as u64,
            stack_size as u64,
            0,
            0,
        );
        loop {
            core::hint::spin_loop();
        }
    }

    /// J971_r37_001: a directory descriptor's recorded path becomes the cwd. — TEAL
    fn fchdir(fildes: c_int) -> Result<()> {
        let _use = fd_use(fildes)?; // J980_r45_002
        use crate::header::errno::{EBADF, ENOTDIR};

        match fd_slot(fildes).map(|slot| *slot) {
            Some(FdSlot::Dir { path, path_len, .. }) => {
                cwd_seed(&path[..usize::from(path_len)]);
                Ok(())
            }
            None | Some(FdSlot::Closed) => Err(Errno(EBADF)),
            Some(_) => Err(Errno(ENOTDIR)),
        }
    }

    fn fchmodat(dirfd: c_int, path: Option<CStr>, mode: mode_t, flags: c_int) -> Result<()> {
        use crate::header::{
            errno::{EINVAL, EOPNOTSUPP},
            fcntl::{AT_EMPTY_PATH, AT_SYMLINK_NOFOLLOW},
        };

        if flags & !(AT_SYMLINK_NOFOLLOW | AT_EMPTY_PATH) != 0 {
            return Err(Errno(EINVAL));
        }
        let _ = mode;
        let Some(path) = path.map(|p| p.to_bytes()).filter(|p| !p.is_empty()) else {
            // fchmod on an open descriptor. FAT records no modes and the synthetic table
            // is path-keyed, so the fd form succeeds as a documented no-op on an open
            // file — std::fs::copy's set_permissions chain depends on that succeeding
            // (JOURNAL/869). A non-file descriptor stays explicit.
            if flags & AT_EMPTY_PATH != 0
                && matches!(fd_slot(dirfd).map(|slot| *slot), Some(FdSlot::File { .. }))
            {
                return Ok(());
            }
            return Err(Errno(EOPNOTSUPP));
        };
        let mut resolved = [0u8; VFS_MAX_PATH];
        let path = at_path(dirfd, path, &mut resolved)?;
        vfs_chmod(path, mode)
    }

    fn fchownat(fildes: c_int, path: CStr, owner: uid_t, group: gid_t, flags: c_int) -> Result<()> {
        Err(unsupported())
    }

    fn fdatasync(fildes: c_int) -> Result<()> {
        let _use = fd_use(fildes)?; // J980_r45_002
        Err(unsupported())
    }

    /// Advisory locks over the vfs `OP_LOCK` (SH3-d2b). POSIX operation bits are
    /// LOCK_SH=1, LOCK_EX=2, LOCK_NB=4, LOCK_UN=8; the wire carries exactly one of
    /// SH=1, EX=2, UN=4, so LOCK_UN maps 8 to 4 and LOCK_NB is stripped. The server's
    /// lock is non-blocking by design: a conflicting request answers EAGAIN, which is
    /// also what a LOCK_NB caller expects. The ABI has no sleep primitive to park a
    /// blocking caller, so a contending blocking request deviates the same way —
    /// recorded in JOURNAL/867; LOCK_NB is exact. — TIMBERDOODLE
    fn flock(fd: c_int, operation: c_int) -> Result<()> {
        let _use = fd_use(fd)?; // J980_r45_002
        use crate::header::sys_file::{LOCK_EX, LOCK_NB, LOCK_SH, LOCK_UN};

        let wire = match operation & !LOCK_NB {
            LOCK_SH => VFS_LOCK_SH,
            LOCK_EX => VFS_LOCK_EX,
            LOCK_UN => VFS_LOCK_UN,
            _ => return Err(Errno(crate::header::errno::EINVAL)),
        };
        vfs_lock(fd, wire)
    }

    /// stat/lstat/fstat all land here (the Pal defaults route to this one method). Path
    /// stats run over `OP_STAT`; an fd stat (`AT_EMPTY_PATH`) answers from the descriptor
    /// table, where a file's size is the one recorded at open — a documented admission
    /// until the fd→path table arrives with SH3-d2c. — TIMBERDOODLE
    fn fstatat(fildes: c_int, path: Option<CStr>, buf: Out<stat>, flags: c_int) -> Result<()> {
        use crate::header::{
            errno::{EBADF, EINVAL, ENOENT},
            fcntl::{AT_EMPTY_PATH, AT_SYMLINK_NOFOLLOW},
        };

        if flags & !(AT_SYMLINK_NOFOLLOW | AT_EMPTY_PATH) != 0 {
            return Err(Errno(EINVAL));
        }
        let path = path.map(|p| p.to_bytes()).filter(|p| !p.is_empty());
        let Some(path) = path else {
            if flags & AT_EMPTY_PATH == 0 {
                return Err(Errno(ENOENT));
            }
            let _use = fd_use(fildes)?; // J980_r45_002
            let slot = fd_slot(fildes).ok_or(Errno(EBADF))?;
            match *slot {
                FdSlot::Closed => return Err(Errno(EBADF)),
                FdSlot::File { size, ino, flags, .. } => {
                    fill_stat(buf, 0o100000, 0o644, 1, size, mount_dev(flags), ino); // S_IFREG
                    return Ok(());
                }
                FdSlot::Input(_) | FdSlot::Output(_) => {
                    // Tokio validates S_IFIFO before accepting an async pipe. Tty
                    // grants remain character devices; a pipe retains its own type.
                    let kind = if fd_pipe(fildes) { 0o010000 } else { 0o020000 };
                    fill_stat(buf, kind, 0o666, 1, 0, 0, 0);
                    return Ok(());
                }
                FdSlot::Socket { .. } | FdSlot::LocalSocket(_) => {
                    fill_stat(buf, 0o140000, 0o666, 1, 0, 0, 0); // S_IFSOCK
                    return Ok(());
                }
                FdSlot::Null => {
                    // j897: Linux's /dev/null is character device 1:3, mode 0666.
                    fill_stat(buf, 0o020000, 0o666, 1, 0, 0, 0); // S_IFCHR
                    return Ok(());
                }
                FdSlot::Epoll { .. } => {
                    // An epoll instance is an anonymous inode, as on Linux.
                    fill_stat(buf, 0o020000, 0o600, 1, 0, 0, 0); // S_IFCHR
                    return Ok(());
                }
                FdSlot::Dir { path, path_len, ino, .. } => {
                    let dev = vfs_route(&path[..usize::from(path_len)])
                        .map_or(MOUNT_DIRECTORY_DEV, |(_, _, mount)| mount_dev(mount));
                    // The same synthetic directory shape the path branch reports
                    // (SH3-d2c): fdopendir's S_IFDIR gate and stat's nlink ride on it.
                    fill_stat(buf, 0o040000, 0o755, 2, 0, dev, ino); // S_IFDIR
                    return Ok(());
                }
            }
        };
        if path == DEV_NULL {
            fill_stat(buf, 0o020000, 0o666, 1, 0, 0, 0); // S_IFCHR (j897)
            return Ok(());
        }
        let mut resolved = [0u8; VFS_MAX_PATH];
        let path = at_path(fildes, path, &mut resolved)?;
        let st = path_stat(path)?;
        let (file_type, nlink): (mode_t, u64) = match st.kind {
            VFS_STAT_KIND_DIRECTORY => (0o040000, 2), // S_IFDIR
            VFS_STAT_KIND_FILE => (0o100000, 1),      // S_IFREG
            _ => (0, 0),
        };
        fill_stat(buf, file_type, st.mode, nlink, st.size, st.dev, st.ino);
        Ok(())
    }

    fn fstatvfs(fildes: c_int, buf: Out<statvfs>) -> Result<()> {
        let _use = fd_use(fildes)?; // J980_r45_002
        Err(unsupported())
    }

    /// F_GETFL / F_SETFL with O_NONBLOCK: the only descriptor flag this backend owns.
    fn fcntl(fildes: c_int, cmd: c_int, arg: c_ulonglong) -> Result<c_int> {
        let _use = fd_use(fildes)?; // J980_r45_002
        use crate::header::bits_open_flags::{O_APPEND, O_NONBLOCK};
        use crate::header::errno::{EBADF, EINVAL, EMFILE};
        use crate::header::fcntl::{
            F_DUPFD, F_DUPFD_CLOEXEC, F_GETFD, F_GETFL, F_GETLK, F_RDLCK, F_SETFD, F_SETFL,
            F_SETLK, F_SETLKW, F_UNLCK, F_WRLCK, flock as flock_record,
        };

        let slot = fd_slot(fildes).ok_or(Errno(EBADF))?;
        match cmd {
            F_GETFL => match *slot {
                FdSlot::Closed => Err(Errno(EBADF)),
                FdSlot::Socket { flags, .. } => Ok(if flags & FD_SOCK_NONBLOCK != 0 {
                    O_NONBLOCK
                } else {
                    0
                }),
                FdSlot::File { flags, access, .. } => Ok(access | if flags & FD_FILE_APPEND != 0 {
                    O_APPEND
                } else {
                    0
                }),
                FdSlot::Input(_) | FdSlot::Output(_) | FdSlot::LocalSocket(_) => Ok((match *slot {
                    FdSlot::Output(_) => crate::header::fcntl::O_WRONLY,
                    FdSlot::LocalSocket(_) => crate::header::fcntl::O_RDWR,
                    _ => 0,
                }) | if fd_nonblock(fildes) {
                    O_NONBLOCK
                } else {
                    0
                }),
                _ => Ok(0),
            },
            F_SETFL => match slot {
                FdSlot::LocalSocket(handle) => {
                    local_nonblock(*handle, (arg as c_int) & O_NONBLOCK != 0);
                    Ok(0)
                }
                FdSlot::Input(_) | FdSlot::Output(_) => {
                    set_fd_nonblock(fildes, (arg as c_int) & O_NONBLOCK != 0);
                    Ok(0)
                }
                FdSlot::Socket { flags, .. } => {
                    *flags = if (arg as c_int) & O_NONBLOCK != 0 {
                        FD_SOCK_NONBLOCK
                    } else {
                        0
                    };
                    Ok(0)
                }
                FdSlot::File { flags, .. } => {
                    let preserved = *flags & FD_FILE_MOUNT_MASK;
                    *flags = preserved
                        | if (arg as c_int) & O_APPEND != 0 {
                            FD_FILE_APPEND
                        } else {
                            0
                        };
                    file_share(fildes);
                    Ok(0)
                }
                FdSlot::Closed => Err(Errno(EBADF)),
                FdSlot::Null => Ok(0), // j897: no flag changes what /dev/null does
                _ => Err(Errno(EINVAL)),
            },
            // Descriptor flags differ from the shared open-description flags. — KESTREL
            F_GETFD | F_SETFD => {
                if matches!(*slot, FdSlot::Closed) { return Err(Errno(EBADF)); }
                if cmd == F_SETFD { set_fd_cloexec(fildes, arg & 1 != 0); return Ok(0); }
                Ok(i32::from(fd_cloexec(fildes)))
            },
            // POSIX record locks are whole-file here (SH3-d2b): the wire lock has no
            // range, so l_start/l_len/l_whence are accepted and ignored. The C fcntl
            // passes the caller's struct pointer as c_ulonglong without translation.
            // F_SETLKW shares F_SETLK's one-shot answer for the flock deviation's
            // reason: no sleep primitive exists to park a contending caller.
            F_GETLK | F_SETLK | F_SETLKW => {
                if !matches!(*slot, FdSlot::File { .. }) {
                    return Err(Errno(EBADF));
                }
                if arg == 0 {
                    return Err(Errno(EINVAL));
                }
                let record = unsafe { &mut *(arg as usize as *mut flock_record) };
                if cmd == F_GETLK {
                    // No wire query exists; this backend knows of no conflicting holder
                    // when asked, so the whole-file answer is F_UNLCK. Recorded
                    // approximation (JOURNAL/867).
                    record.l_type = F_UNLCK as _;
                    return Ok(0);
                }
                let operation = match record.l_type as c_int {
                    F_RDLCK => VFS_LOCK_SH,
                    F_WRLCK => VFS_LOCK_EX,
                    F_UNLCK => VFS_LOCK_UN,
                    _ => return Err(Errno(EINVAL)),
                };
                vfs_lock(fildes, operation | VFS_LOCK_RECORD)?;
                Ok(0)
            }
            // dup() is the trait default `fcntl(F_DUPFD, 0)`; std's try_clone lands here.
            F_DUPFD | F_DUPFD_CLOEXEC => {
                // J980_r45_001: under FD_LOCK, so a racing close of the source counts the copy
                // as an alias and keeps what both name.
                let _table = FD_LOCK.lock();
                let source = *fd_slot(fildes).ok_or(Errno(EBADF))?;
                if matches!(source, FdSlot::Closed) || !fd_is_open(fildes) {
                    return Err(Errno(EBADF));
                }
                let Some(new) = fd_alloc_from(arg as c_int) else {
                    return Err(Errno(EMFILE));
                };
                let flags = fd_flags(fd_nonblock(fildes), cmd == F_DUPFD_CLOEXEC, fd_pipe(fildes));
                Ok(new.install(source, flags))
            }
            _ => Err(Errno(EINVAL)),
        }
    }

    unsafe fn fork() -> Result<pid_t> {
        Err(unsupported())
    }

    /// J973_r39_001: the normalized absolute path a file or directory descriptor was opened
    /// at. With no symbolic links anywhere in KUMO's namespace that path is canonical, which
    /// is all relibc's `realpath` (open O_PATH, then fpath) needs. — TEAL
    fn fpath(fildes: c_int, out: &mut [u8]) -> Result<usize> {
        let _use = fd_use(fildes)?; // J980_r45_002
        use crate::header::errno::{EBADF, ENAMETOOLONG};
        let (path, path_len) = match fd_slot(fildes).map(|slot| *slot) {
            Some(FdSlot::File { path, path_len, .. }) | Some(FdSlot::Dir { path, path_len, .. }) => {
                (path, usize::from(path_len))
            }
            _ => return Err(Errno(EBADF)),
        };
        let out = out.get_mut(..path_len).ok_or(Errno(ENAMETOOLONG))?;
        out.copy_from_slice(&path[..path_len]);
        Ok(path_len)
    }

    fn fsync(fildes: c_int) -> Result<()> {
        let _use = fd_use(fildes)?; // J980_r45_002
        use crate::header::errno::{EBADF, EIO};

        let Some(FdSlot::File { handle, flags, .. }) = fd_slot(fildes).map(|slot| *slot) else {
            return Err(Errno(EBADF));
        };
        if flags & FD_FILE_BIN_FS != 0 {
            return Ok(());
        }
        let mut request = [0u8; 5];
        request[0] = VFS_OP_FLUSH;
        request[1..5].copy_from_slice(&handle.to_le_bytes());
        let mut reply = [0u8; 1];
        let n = vfs_call_on(vfs_channel_for_flags(flags), &request, &mut reply)?;
        if n != 1 || reply[0] != VFS_OK {
            return Err(if n == 0 {
                Errno(EIO)
            } else {
                vfs_errno(reply[0])
            });
        }
        Ok(())
    }

    fn ftruncate(fildes: c_int, length: off_t) -> Result<()> {
        let _use = fd_use(fildes)?; // J980_r45_002
        use crate::header::errno::{EBADF, EINVAL, EIO, EROFS};

        let length = u64::try_from(length).map_err(|_| Errno(EINVAL))?;
        let Some(FdSlot::File { handle, flags, .. }) = fd_slot(fildes).map(|slot| *slot) else {
            return Err(Errno(EBADF));
        };
        if flags & FD_FILE_BIN_FS != 0 {
            return Err(Errno(EROFS));
        }
        let mut request = [0u8; 13];
        request[0] = VFS_OP_SET_LEN;
        request[1..5].copy_from_slice(&handle.to_le_bytes());
        request[5..13].copy_from_slice(&length.to_le_bytes());
        let mut reply = [0u8; 1];
        let n = vfs_call_on(vfs_channel_for_flags(flags), &request, &mut reply)?;
        if n != 1 || reply[0] != VFS_OK {
            return Err(if n == 0 {
                Errno(EIO)
            } else {
                vfs_errno(reply[0])
            });
        }
        if let Some(FdSlot::File { size, .. }) = fd_slot(fildes) {
            *size = length;
        }
        file_share(fildes);
        Ok(())
    }

    /// KUMO's `FutexWait` compares the word and parks only on a match, reporting
    /// `ShouldWait` when the value had already moved on. Finite waits use bounded
    /// timer parks around predicate/deadline checks until native timed futexes exist.
    unsafe fn futex_wait(addr: *mut u32, val: u32, deadline: Option<&timespec>) -> Result<()> {
        use crate::header::errno::{EAGAIN, EFAULT, EINVAL, ETIMEDOUT};

        if let Some(deadline) = deadline {
            if addr.is_null() { return Err(Errno(EFAULT)); }
            if addr as usize % core::mem::align_of::<AtomicU32>() != 0
                || deadline.tv_sec < 0 || !(0..1_000_000_000).contains(&deadline.tv_nsec) {
                return Err(Errno(EINVAL));
            }
            let until = (deadline.tv_sec as u64).checked_mul(1_000_000_000)
                .and_then(|ns| ns.checked_add(deadline.tv_nsec as u64)).ok_or(Errno(EINVAL))?;
            // Finite waits poll the atomic word between bounded timer parks;
            // they never busy-spin. Detection can lag by 10ms plus a scheduler tick,
            // and these waits are not in FutexWake's native queued count.
            // Untimed waits keep atomic compare-and-park. — KESTREL
            let word = unsafe { &*addr.cast::<AtomicU32>() };
            loop {
                if word.load(Ordering::Acquire) != val { return Err(Errno(EAGAIN)); }
                let now = clock_nanos(0)?;
                if now >= until { return Err(Errno(ETIMEDOUT)); }
                sleep_once((until - now).min(10_000_000))?;
            }
        }
        let status = syscall4(SYSCALL_FUTEX_WAIT, addr as u64, u64::from(val), 0, 0) as i32;
        match status {
            KUMO_OK => Ok(()),
            KUMO_SHOULD_WAIT => Err(Errno(EAGAIN)),
            KUMO_NOT_SUPPORTED => Err(unsupported()),
            _ => Err(Errno(EINVAL)),
        }
    }

    /// `FutexWake` answers with the number of threads released; waking none is the normal
    /// uncontended case, not a failure. Negative KUMO statuses are the error space, and a
    /// woken count can never reach them. — TIMBERDOODLE
    unsafe fn futex_wake(addr: *mut u32, num: u32) -> Result<u32> {
        use crate::header::errno::EINVAL;

        let woken = syscall4(SYSCALL_FUTEX_WAKE, addr as u64, u64::from(num), 0, 0);
        match woken as i32 {
            KUMO_NOT_SUPPORTED => Err(unsupported()),
            status if status < 0 => Err(Errno(EINVAL)),
            _ => Ok(woken as u32),
        }
    }

    unsafe fn utimensat(
        dirfd: c_int,
        path: CStr,
        times: *const timespec,
        flag: c_int,
    ) -> Result<()> {
        Err(unsupported())
    }

    /// J971_r37_001: the working directory, NUL-terminated; ERANGE when `buf` is short.
    fn getcwd(mut buf: Out<[u8]>) -> Result<()> {
        use crate::header::errno::ERANGE;

        let mut cwd = [0u8; VFS_MAX_PATH];
        let len = cwd_copy(&mut cwd);
        if buf.len() < len + 1 {
            return Err(Errno(ERANGE));
        }
        buf.subslice(0, len).copy_from_slice(&cwd[..len]);
        buf.index(len).write(0);
        Ok(())
    }

    /// Page OP_READ_DIR from the caller's entry-index cookie (SH3-d2c). Only whole,
    /// 8-byte-aligned dirent records are emitted; a record that does not fit the
    /// caller's buffer is the grow signal (EINVAL, retried with the same cookie), and a
    /// zero-record page is end-of-listing. The server is stateless across pages, so no
    /// per-fd cursor is kept here.
    fn getdents(fd: c_int, buf: &mut [u8], opaque_offset: u64) -> Result<usize> {
        let _use = fd_use(fd)?; // J980_r45_002
        use crate::header::errno::{EBADF, EINVAL};

        let Ok(start) = u32::try_from(opaque_offset) else {
            return Err(Errno(EINVAL));
        };
        let Some(FdSlot::Dir { path, path_len, .. }) = fd_slot(fd).map(|slot| *slot) else {
            return Err(Errno(EBADF));
        };
        dir_read_page(&path[..usize::from(path_len)], start, buf)
    }

    /// The cookie is the entry index itself and the server pages statelessly, so a
    /// seek has nothing to do beyond validating the descriptor (SH3-d2c).
    fn dir_seek(fd: c_int, opaque_offset: u64) -> Result<()> {
        let _use = fd_use(fd)?; // J980_r45_002
        use crate::header::errno::{EBADF, EINVAL};

        if opaque_offset > u64::from(u32::MAX) {
            return Err(Errno(EINVAL));
        }
        match fd_slot(fd).map(|slot| *slot) {
            Some(FdSlot::Dir { .. }) => Ok(()),
            _ => Err(Errno(EBADF)),
        }
    }

    /// Read one record's length and resume cookie from the fixed musl dirent offsets
    /// (d_off at 8, d_reclen at 16). A zero or short record is malformed; returning
    /// None surfaces EIO rather than looping forever (SH3-d2c).
    unsafe fn dent_reclen_offset(this_dent: &[u8], offset: usize) -> Option<(u16, u64)> {
        let _ = offset;
        if this_dent.len() < 19 {
            return None;
        }
        let reclen = u16::from_le_bytes([this_dent[16], this_dent[17]]);
        if reclen < 19 {
            return None;
        }
        let next = u64::from_le_bytes(this_dent[8..16].try_into().unwrap());
        Some((reclen, next))
    }

    fn getegid() -> gid_t {
        0
    }

    fn geteuid() -> uid_t {
        0
    }

    fn getgid() -> gid_t {
        0
    }

    fn getgroups(list: Out<[gid_t]>) -> Result<c_int> {
        Err(unsupported())
    }

    fn getpagesize() -> usize {
        PAGE_SIZE
    }

    fn getpgid(pid: pid_t) -> Result<pid_t> {
        Err(unsupported())
    }

    /// J971_r37_001 (PLAN/028 D3a, T16): the process koid.
    fn getpid() -> pid_t {
        self_pid()
    }

    /// J971_r37_001: the spawning process's pid from STARTUP_TAG_PROC; 1 (the supervisor)
    /// for a process Sora launched directly.
    fn getppid() -> pid_t {
        runtime_process::__kumo_rt_parent_id_v1() as pid_t
    }

    fn getpriority(which: c_int, who: id_t) -> Result<c_int> {
        Err(unsupported())
    }

    /// KUMO has no entropy object yet (recorded deviation): bytes are mixed from the
    /// monotonic clock and an internal counter, and that is not cryptographic. HashMap
    /// seeding is its consumer today; security-grade randomness is a later concern.
    /// J947_r13_001: the kernel CSPRNG (ChaCha20 keyed from firmware entropy) answers. A kernel
    /// the firmware never seeded refuses; then, as Linux before its pool is ready, only
    /// `GRND_INSECURE` callers (Rust std's HashMap keys) get the clock xorshift below, and every
    /// other caller gets EAGAIN (nothing would ever seed the kernel later, so it never blocks).
    /// — TEAL
    fn getrandom(buf: &mut [u8], flags: c_uint) -> Result<usize> {
        use crate::header::errno::{EAGAIN, EINVAL, EIO};

        const GRND_NONBLOCK: c_uint = 1;
        const GRND_INSECURE: c_uint = 4;
        if flags & !(GRND_NONBLOCK | GRND_INSECURE) != 0 {
            return Err(Errno(EINVAL));
        }
        let mut done = 0;
        while done < buf.len() {
            let take = (buf.len() - done).min(RANDOM_READ_MAX);
            match random_read(&mut buf[done..done + take]) {
                (0, count) => done += count as usize,
                (KUMO_STATUS_SHOULD_WAIT, _) if flags & GRND_INSECURE != 0 => break,
                (KUMO_STATUS_SHOULD_WAIT, _) => return Err(Errno(EAGAIN)),
                _ => return Err(Errno(EIO)),
            }
        }
        if done == buf.len() {
            return Ok(done);
        }
        let total = buf.len();
        let buf = &mut buf[done..];
        static STATE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
        let mut state = STATE.load(Ordering::Relaxed);
        if state == 0 {
            let nanos = syscall4(SYSCALL_CLOCK_GET, 0, 0, 0, 0);
            state = nanos
                ^ (&raw const STATE as usize as u64).rotate_left(17)
                ^ 0x9e37_79b9_7f4a_7c15;
            if state == 0 {
                state = 0x9e37_79b9_7f4a_7c15;
            }
        }
        for byte in buf.iter_mut() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *byte = state as u8;
        }
        STATE.store(state, Ordering::Relaxed);
        Ok(total)
    }

    fn getresgid(
        rgid: Option<Out<gid_t>>,
        egid: Option<Out<gid_t>>,
        sgid: Option<Out<gid_t>>,
    ) -> Result<()> {
        Err(unsupported())
    }

    fn getresuid(
        ruid: Option<Out<uid_t>>,
        euid: Option<Out<uid_t>>,
        suid: Option<Out<uid_t>>,
    ) -> Result<()> {
        Err(unsupported())
    }

    fn getrlimit(resource: c_int, rlim: Out<rlimit>) -> Result<()> {
        Err(unsupported())
    }

    unsafe fn setrlimit(resource: c_int, rlim: *const rlimit) -> Result<()> {
        Err(unsupported())
    }

    fn getrusage(who: c_int, r_usage: Out<rusage>) -> Result<()> {
        Err(unsupported())
    }

    fn getsid(pid: pid_t) -> Result<pid_t> {
        Err(unsupported())
    }

    fn gettid() -> pid_t {
        thread_self_koid() as pid_t
    }

    /// J971_r37_010 (PLAN/028 NS1-d): the same ABI 5 realtime clock as
    /// `clock_gettime(CLOCK_REALTIME)`, at microsecond resolution. NIMBUS keeps a UTC RTC,
    /// so the obsolete timezone out-parameter reports UTC with no DST. — TEAL
    fn gettimeofday(mut tp: Out<timeval>, tzp: Option<Out<timezone>>) -> Result<()> {
        let nanos = clock_nanos(clock_kind(crate::header::time::CLOCK_REALTIME)?)?;
        tp.write(timeval {
            tv_sec: (nanos / 1_000_000_000) as time_t,
            tv_usec: ((nanos % 1_000_000_000) / 1_000) as suseconds_t,
        });
        if let Some(mut tz) = tzp {
            tz.write(timezone { tz_minuteswest: 0, tz_dsttime: 0 });
        }
        Ok(())
    }

    fn getuid() -> uid_t {
        0
    }

    fn linkat(fd1: c_int, oldpath: CStr, fd2: c_int, newpath: CStr, flags: c_int) -> Result<()> {
        use crate::header::errno::EINVAL;

        if flags != 0 {
            return Err(Errno(EINVAL));
        }
        let mut old_resolved = [0u8; VFS_MAX_PATH];
        let oldpath = at_path(fd1, oldpath.to_bytes(), &mut old_resolved)?;
        let mut new_resolved = [0u8; VFS_MAX_PATH];
        let newpath = at_path(fd2, newpath.to_bytes(), &mut new_resolved)?;
        // FAT has no hard links; the server answers NOT_SUPPORTED, which maps to
        // EOPNOTSUPP for the caller's copy fallback.
        vfs_two_path_status(VFS_OP_LINK, oldpath, newpath)
    }

    /// Cursor movement over the descriptor table (SH3-d2d). The wire is positional —
    /// READ and WRITE carry explicit offsets — so a seek is pure client state: SEEK_SET,
    /// SEEK_CUR and SEEK_END over the slot's cursor and its recorded size. Channels and
    /// sockets are not seekable (ESPIPE); directories have no byte cursor (EINVAL).
    /// — TIMBERDOODLE
    fn lseek(fildes: c_int, offset: off_t, whence: c_int) -> Result<off_t> {
        let _use = fd_use(fildes)?; // J980_r45_002
        use crate::header::{
            errno::{EBADF, EINVAL, ESPIPE},
            unistd::{SEEK_CUR, SEEK_END, SEEK_SET},
        };

        let Some(slot) = fd_slot(fildes) else {
            return Err(Errno(EBADF));
        };
        let (cursor, size) = match *slot {
            FdSlot::Closed => return Err(Errno(EBADF)),
            FdSlot::Input(_) | FdSlot::Output(_) | FdSlot::LocalSocket(_) | FdSlot::Socket { .. } => {
                return Err(Errno(ESPIPE));
            }
            FdSlot::Dir { .. } | FdSlot::Epoll { .. } => return Err(Errno(EINVAL)),
            // j897: Linux answers any seek on /dev/null with 0.
            FdSlot::Null => return Ok(0),
            FdSlot::File { offset, size, .. } => (offset, size),
        };
        let base = match whence {
            SEEK_SET => 0,
            SEEK_CUR => i64::try_from(cursor).map_err(|_| Errno(EINVAL))?,
            SEEK_END => i64::try_from(size).map_err(|_| Errno(EINVAL))?,
            _ => return Err(Errno(EINVAL)),
        };
        let Some(next) = base.checked_add(offset) else {
            return Err(Errno(EINVAL));
        };
        if next < 0 {
            return Err(Errno(EINVAL));
        }
        let next = next as u64;
        if let FdSlot::File { offset, .. } = slot {
            *offset = next;
        }
        file_share(fildes);
        Ok(next as off_t)
    }

    fn mkdirat(fildes: c_int, path: CStr, mode: mode_t) -> Result<()> {
        let mut resolved = [0u8; VFS_MAX_PATH];
        let path = at_path(fildes, path.to_bytes(), &mut resolved)?;
        vfs_path_status(VFS_OP_MKDIR, path)?;
        // FAT has no permission bits; record the requested mode in the server's synthetic
        // table when there is one. A per-launch server answers NOT_SUPPORTED and the
        // directory simply keeps the default synthetic mode.
        let _ = vfs_chmod(path, mode);
        Ok(())
    }

    fn mkfifoat(dir_fd: c_int, path: CStr, mode: mode_t) -> Result<()> {
        Err(unsupported())
    }

    fn mknodat(fildes: c_int, path: CStr, mode: mode_t, dev: dev_t) -> Result<()> {
        Err(unsupported())
    }

    unsafe fn mlock(addr: *const c_void, len: usize) -> Result<()> {
        Err(unsupported())
    }

    unsafe fn mlockall(flags: c_int) -> Result<()> {
        Err(unsupported())
    }

    unsafe fn mmap(
        addr: *mut c_void,
        len: usize,
        prot: c_int,
        flags: c_int,
        fildes: c_int,
        off: off_t,
    ) -> Result<*mut c_void> {
        use crate::header::{
            errno::{EINVAL, ENOMEM},
            sys_mman::{MAP_ANON, MAP_PRIVATE, MAP_STACK, PROT_READ, PROT_WRITE},
        };

        // SH6: MAP_STACK is a placement hint (std's linux alternate signal stack asks for
        // it); every anonymous mapping here is already stack-suitable. — TEAL
        let valid = addr.is_null()
            && len != 0
            && fildes == -1
            && off == 0
            && flags & !MAP_STACK == MAP_ANON | MAP_PRIVATE
            && prot & !(PROT_READ | PROT_WRITE) == 0;
        if !valid {
            return Err(Errno(EINVAL));
        }
        let Some(len) = len
            .checked_add(PAGE_SIZE - 1)
            .map(|len| len & !(PAGE_SIZE - 1))
        else {
            return Err(Errno(ENOMEM));
        };
        let raw_vmo = syscall4(SYSCALL_VMO_CREATE, len as u64, 0, 0, 0);
        if raw_vmo == 0 || raw_vmo == u64::MAX {
            return Err(Errno(ENOMEM));
        }
        let vmo = raw_vmo as u32;
        let (status, address) = vmar_map_anywhere(vmo, len);
        close_handle(vmo);
        if status != 0 || address == 0 {
            return Err(Errno(ENOMEM));
        }
        Ok(address as *mut c_void)
    }

    unsafe fn mremap(
        addr: *mut c_void,
        len: usize,
        new_len: usize,
        flags: c_int,
        args: *mut c_void,
    ) -> Result<*mut c_void> {
        Err(unsupported())
    }

    /// SH6: PROT_NONE at one end of a mapping made by [`Self::mmap`] — the guard page std's
    /// stack-overflow machinery puts under each alternate signal stack. Other protections
    /// and middle ranges are not supported yet (the kernel answers which). — TEAL
    unsafe fn mprotect(addr: *mut c_void, len: usize, prot: c_int) -> Result<()> {
        use crate::header::{errno::EINVAL, sys_mman::PROT_NONE};

        if prot != PROT_NONE {
            return Err(unsupported());
        }
        let Some(len) = len
            .checked_add(PAGE_SIZE - 1)
            .map(|len| len & !(PAGE_SIZE - 1))
        else {
            return Err(Errno(EINVAL));
        };
        if addr.is_null() || len == 0 || addr as usize % PAGE_SIZE != 0 {
            return Err(Errno(EINVAL));
        }
        match syscall4(SYSCALL_VMAR_PROTECT, 0, addr as u64, len as u64, 0) {
            0 => Ok(()),
            status if status as u32 as i32 == -8 => Err(unsupported()),
            _ => Err(Errno(EINVAL)),
        }
    }

    unsafe fn msync(addr: *mut c_void, len: usize, flags: c_int) -> Result<()> {
        Err(unsupported())
    }

    unsafe fn munlock(addr: *const c_void, len: usize) -> Result<()> {
        Err(unsupported())
    }

    unsafe fn madvise(addr: *mut c_void, len: usize, flags: c_int) -> Result<()> {
        Err(unsupported())
    }

    unsafe fn munlockall() -> Result<()> {
        Err(unsupported())
    }

    /// SH5: release whole mappings made by [`Self::mmap`] (rounded up to the page as `mmap`
    /// rounded it). SH6: every mapping wholly inside the range goes, so the original range
    /// of a mapping with an `mprotect` guard hole releases the rest. A range that would
    /// split a mapping is refused with EINVAL; relibc's allocator never releases part of a
    /// segment on KUMO (`can_release_part`). The frames return to the kernel once nothing
    /// maps them. — TEAL
    unsafe fn munmap(addr: *mut c_void, len: usize) -> Result<()> {
        use crate::header::errno::EINVAL;

        let Some(len) = len
            .checked_add(PAGE_SIZE - 1)
            .map(|len| len & !(PAGE_SIZE - 1))
        else {
            return Err(Errno(EINVAL));
        };
        if addr.is_null() || len == 0 || addr as usize % PAGE_SIZE != 0 {
            return Err(Errno(EINVAL));
        }
        match syscall4(SYSCALL_VMAR_UNMAP, 0, addr as u64, len as u64, 0) {
            0 => Ok(()),
            _ => Err(Errno(EINVAL)),
        }
    }

    /// J966_r33_001 (PLAN/014 MP0): sleep on the kernel's only timed block, a one-shot Timer
    /// bound to a private Port (the shape `kumo_rt::sleep_ns` uses). Timers resolve to the
    /// scheduler tick, so a sleep may overshoot by up to a tick; it never returns early, because
    /// the deadline is re-read from the monotonic clock and any remainder is slept again. No
    /// signal interrupts it (there is no EINTR here), so a non-null `rmtp` reads zero. — TEAL
    unsafe fn nanosleep(rqtp: *const timespec, rmtp: *mut timespec) -> Result<()> {
        use crate::header::errno::{EFAULT, EINVAL};

        if rqtp.is_null() {
            return Err(Errno(EFAULT));
        }
        let request = unsafe { &*rqtp };
        if request.tv_sec < 0 || request.tv_nsec < 0 || request.tv_nsec >= 1_000_000_000 {
            return Err(Errno(EINVAL));
        }
        let delay = (request.tv_sec as u64)
            .saturating_mul(1_000_000_000)
            .saturating_add(request.tv_nsec as u64);
        let deadline = syscall4(SYSCALL_CLOCK_GET, 0, 0, 0, 0).saturating_add(delay);
        loop {
            let now = syscall4(SYSCALL_CLOCK_GET, 0, 0, 0, 0);
            if now >= deadline {
                break;
            }
            sleep_once(deadline - now)?;
        }
        if !rmtp.is_null() {
            unsafe {
                *rmtp = timespec {
                    tv_sec: 0,
                    tv_nsec: 0,
                };
            }
        }
        Ok(())
    }

    /// Open a file through the granted filesystem server.
    ///
    /// Only `AT_FDCWD` is accepted, and a relative path resolves against the root of the
    /// granted filesystem (see `vfs_path`) until a working-directory capability exists. Access
    /// and create intent cross the vfs wire; no ambient write authority is inferred from an
    /// integer fd.
    fn openat(dirfd: c_int, path: CStr, oflag: c_int, mode: mode_t) -> Result<c_int> {
        use crate::header::{
            errno::{EINVAL, EISDIR, EMFILE, ENAMETOOLONG, ENOTDIR, EROFS},
            fcntl::{
                O_ACCMODE, O_APPEND, O_CREAT, O_DIRECTORY, O_RDONLY, O_RDWR, O_TRUNC, O_WRONLY,
            },
        };

        let access = match oflag & O_ACCMODE {
            O_RDONLY => VFS_OPEN_READ,
            O_WRONLY => VFS_OPEN_WRITE,
            O_RDWR => VFS_OPEN_READ | VFS_OPEN_WRITE,
            _ => return Err(Errno(EINVAL)),
        };
        if oflag & O_TRUNC != 0 && access & VFS_OPEN_WRITE == 0 {
            return Err(Errno(EINVAL));
        }
        let options = access
            | if oflag & O_CREAT != 0 {
                VFS_OPEN_CREATE
            } else {
                0
            };
        let path = path.to_bytes();
        if path.is_empty() {
            return Err(Errno(ENAMETOOLONG));
        }
        // j897: /dev/null is answered here, before any path reaches the filesystem
        // server, so it opens in a process that holds no filesystem grant at all.
        if path == DEV_NULL {
            const O_DIRECTORY_BITS: c_int = O_DIRECTORY | 0x4000;
            if oflag & O_DIRECTORY_BITS != 0 {
                return Err(Errno(ENOTDIR));
            }
            // POSIX's lowest-free-descriptor rule, from 0: unlike files (fd_alloc keeps
            // 0..2 for granted streams), the null device is exactly what belongs in an
            // ungranted std stream, and std's start-up relies on landing there.
            let fildes = fd_alloc_from(0).ok_or(Errno(EMFILE))?;
            return Ok(fildes.install(FdSlot::Null, fd_flags(false, oflag & 0x80000 != 0, false)));
        }
        let mut resolved = [0u8; VFS_MAX_PATH];
        let path = at_path(dirfd, path, &mut resolved)?;
        if is_read_only_mount(path)
            && (access & VFS_OPEN_WRITE != 0 || oflag & (O_CREAT | O_TRUNC) != 0)
        {
            return Err(Errno(EROFS));
        }
        // O_DIRECTORY (SH3-d2c): directories are opened as path records, not server
        // handles. One OP_STAT gates existence and kind, so opendir fails like POSIX
        // (ENOENT / ENOTDIR) instead of at the first listing. The bit carries two
        // numbers: relibc's headers (linux-forked) say 0x1_0000 while the Rust libc
        // crate's musl aarch64 table — what std compiled against, and what its
        // remove_dir_all passes — says 0x4000, so both are honored; 0x4000 is O_DIRECT
        // in relibc's numbering, which this volume cannot honor anyway (SH3-d2d).
        const O_DIRECTORY_COMPAT: c_int = 0x4000;
        // J973_r39_001: O_PATH (`realpath`) opens a directory as the same path record; on a
        // file it falls through to an ordinary read open below. — TEAL
        const O_PATH: c_int = 0x20_0000;
        let want_dir = oflag & (O_DIRECTORY | O_DIRECTORY_COMPAT) != 0;
        if want_dir || oflag & O_PATH != 0 {
            if options != VFS_OPEN_READ {
                return Err(Errno(EINVAL));
            }
            let st = path_stat(path)?;
            if st.kind == VFS_STAT_KIND_DIRECTORY {
                let fildes = fd_alloc().ok_or(Errno(EMFILE))?;
                let mut dir_path = [0u8; VFS_MAX_PATH];
                dir_path[..path.len()].copy_from_slice(path);
                let dir = FdSlot::Dir {
                    path: dir_path,
                    path_len: path.len() as u16,
                    cursor: 0,
                    ino: st.ino,
                };
                return Ok(fildes.install(dir, fd_flags(false, oflag & 0x80000 != 0, false)));
            }
            if want_dir {
                return Err(Errno(ENOTDIR));
            }
        }
        if mounts().directory(path).is_some() {
            return Err(Errno(EISDIR));
        }
        let fildes = fd_alloc().ok_or(Errno(EMFILE))?;

        let (channel, remote, mount) = vfs_route(path)?;
        let mut request = [0u8; 4 + VFS_MAX_PATH];
        request[0] = VFS_OP_OPEN_OPTIONS;
        request[1] = options;
        request[2..4].copy_from_slice(&(remote.len() as u16).to_le_bytes());
        request[4..4 + remote.len()].copy_from_slice(remote);
        let mut reply = [0u8; VFS_OPEN_REPLY_LEN];
        let n = vfs_call_on(channel, &request[..4 + remote.len()], &mut reply)?;

        if reply[0] != VFS_OK {
            return Err(vfs_errno(reply[0]));
        }
        if n < VFS_OPEN_REPLY_LEN_V1 {
            return Err(vfs_errno(u8::MAX));
        }
        let handle = u32::from_le_bytes(reply[1..5].try_into().unwrap());
        let size = u64::from_le_bytes(reply[5..13].try_into().unwrap());
        let ino = reply_id(&reply, n, VFS_OPEN_REPLY_LEN_V1);
        let mut stored_path = [0u8; VFS_MAX_PATH]; stored_path[..path.len()].copy_from_slice(path);
        let file = FdSlot::File {
            handle,
            offset: 0,
            size,
            ino,
            flags: (if oflag & O_APPEND != 0 {
                FD_FILE_APPEND
            } else {
                0
            }) | mount,
            path: stored_path,
            path_len: path.len() as u16,
            access: oflag & O_ACCMODE,
        };
        let fildes = fildes.install(file, fd_flags(false, oflag & 0x80000 != 0, false));
        if oflag & O_TRUNC != 0 {
            if let Err(error) = Self::ftruncate(fildes, 0) {
                // J980_r45_001: a full close, so the server-side open is released too.
                let _ = Self::close(fildes);
                return Err(error);
            }
        }
        Ok(fildes)
    }

    /// A pipe over one channel pair (SH4): the read end in fildes[0], the write end in
    /// fildes[1], the two ends of the same channel.
    fn pipe2(mut fildes: Out<[c_int; 2]>, flags: c_int) -> Result<()> {
        use crate::header::errno::EMFILE;

        let Some((first, second)) = channel_pair() else {
            return Err(Errno(EMFILE));
        };
        // J980_r45_001: both numbers are reserved before either is published, so no other
        // thread can be handed either one, and a failure frees both.
        let (Some(read_fd), Some(write_fd)) = (fd_alloc(), fd_alloc()) else {
            close_handle(first);
            close_handle(second);
            return Err(Errno(EMFILE));
        };
        let end_flags = fd_flags(flags & 0x800 != 0, flags & 0x80000 != 0, true);
        let read_fd = read_fd.install(FdSlot::Input(first), end_flags);
        let write_fd = write_fd.install(FdSlot::Output(second), end_flags);
        unsafe { *fildes.as_mut_ptr() = [read_fd, write_fd] };
        Ok(())
    }

    fn posix_fallocate(fd: c_int, offset: u64, length: NonZeroU64) -> Result<()> {
        Err(unsupported())
    }

    /// The per-fd form: resume from the slot's cursor and advance it by the records
    /// actually emitted, mirroring the lseek protocol the reference backends use
    /// (SH3-d2c). A record that cannot fit is EINVAL, as for getdents.
    fn posix_getdents(fildes: c_int, buf: &mut [u8]) -> Result<usize> {
        let _use = fd_use(fildes)?; // J980_r45_002
        use crate::header::errno::EBADF;

        let Some(FdSlot::Dir {
            path,
            path_len,
            cursor,
            ..
        }) = fd_slot(fildes).map(|slot| *slot)
        else {
            return Err(Errno(EBADF));
        };
        let n = dir_read_page(&path[..usize::from(path_len)], cursor, buf)?;
        // The last record's cookie is where the next page starts.
        let mut at = 0usize;
        let mut next = cursor;
        while at < n {
            next = u32::from_le_bytes(buf[at + 8..at + 12].try_into().unwrap());
            at += usize::from(u16::from_le_bytes([buf[at + 16], buf[at + 17]]));
        }
        if let Some(FdSlot::Dir { cursor, .. }) = fd_slot(fildes) {
            *cursor = next;
        }
        Ok(n)
    }

    /// SH5: a sibling thread over `ThreadSpawn`, entering `__relibc_kumo_thread_entry` on
    /// the stack `pthread::create` prepared. The kernel's refusals (resident bound, kernel
    /// memory) are the "insufficient resources" EAGAIN. — TEAL
    unsafe fn rlct_clone(
        stack: *mut usize,
        _os_specific: &mut OsSpecific,
    ) -> Result<pthread::OsTid, Errno> {
        use crate::header::errno::EAGAIN;

        let (status, koid) = thread_spawn(thread_entry_address(), stack as u64);
        if status != 0 || koid == 0 {
            return Err(Errno(EAGAIN));
        }
        Ok(pthread::OsTid {
            thread_id: koid as usize,
        })
    }

    unsafe fn rlct_kill(os_tid: pthread::OsTid, signal: usize) -> Result<()> {
        Err(unsupported())
    }

    fn current_os_tid() -> pthread::OsTid {
        pthread::OsTid {
            thread_id: thread_self_koid() as usize,
        }
    }

    /// Read from an input channel or an open file. Short reads are normal on both — the
    /// channel delivers one message at a time and the file server answers at most
    /// [`VFS_READ_MAX`] bytes per exchange — so callers loop, which is what stdio does.
    /// End of input is a zero-length read, not an error.
    fn read(fildes: c_int, buf: &mut [u8]) -> Result<usize> {
        let _use = fd_use(fildes)?; // J980_r45_002
        use crate::header::errno::{EAGAIN, EBADF, ENOTCONN};

        if buf.is_empty() {
            return Ok(0);
        }
        let slot = fd_slot(fildes).ok_or(Errno(EBADF))?;
        let (handle, offset, size, flags) = match *slot {
            FdSlot::Null => return Ok(0), // j897: always end-of-file
            // A channel read parks until a message arrives, and answers 0 once the writer
            // is gone — which is exactly POSIX end-of-file, so it needs no translation.
            FdSlot::Input(handle) | FdSlot::LocalSocket(handle) => {
                let n = if matches!(*slot, FdSlot::Input(_)) {
                    channel_read_stream(handle, buf, fd_nonblock(fildes))
                } else {
                    channel_read_posix(handle, buf, fd_nonblock(fildes))
                };
                return if n == u64::MAX {
                    Err(Errno(EBADF))
                } else if n as u32 as i32 == KUMO_SHOULD_WAIT {
                    // SH4: O_NONBLOCK and nothing queued yet (the peer is still open).
                    Err(Errno(EAGAIN))
                } else {
                    Ok((n as usize).min(buf.len()))
                };
            }
            FdSlot::File {
                handle,
                offset,
                size,
                flags,
                ..
            } => (handle, offset, size, flags),
            FdSlot::Socket { kind, .. } => {
                if kind != SOCKET_KIND_TCP {
                    return Err(Errno(ENOTCONN));
                }
                let info = socket_info(fildes)?;
                return stream_recv(
                    info,
                    info.2 & FD_SOCK_NONBLOCK != 0,
                    buf.as_mut_ptr(),
                    buf.len(),
                    core::ptr::null_mut(),
                    core::ptr::null_mut(),
                );
            }
            _ => return Err(Errno(EBADF)),
        };
        if offset >= size {
            return Ok(0);
        }
        let want = buf
            .len()
            .min(VFS_READ_MAX)
            .min((size - offset).try_into().unwrap_or(usize::MAX));

        let mut request = [0u8; VFS_READ_REQUEST_LEN];
        request[0] = VFS_OP_READ;
        request[1..5].copy_from_slice(&handle.to_le_bytes());
        request[5..13].copy_from_slice(&offset.to_le_bytes());
        request[13..17].copy_from_slice(&(want as u32).to_le_bytes());
        let mut reply = [0u8; 1 + VFS_READ_MAX];
        let n = vfs_call_on(vfs_channel_for_flags(flags), &request, &mut reply)?;

        if reply[0] != VFS_OK {
            return Err(vfs_errno(reply[0]));
        }
        let got = (n - 1).min(want);
        buf[..got].copy_from_slice(&reply[1..1 + got]);
        // Re-fetch the slot: the borrow above ended with the request, and this keeps the
        // cursor update in one obvious place.
        if let Some(FdSlot::File { offset, .. }) = fd_slot(fildes) {
            *offset += got as u64;
        }
        file_share(fildes);
        Ok(got)
    }

    /// Positional read: the wire read already carries an offset, so this is read()'s
    /// frame without the cursor update (SH3-d2d). O_APPEND does not affect reads.
    fn pread(fildes: c_int, buf: &mut [u8], offset: off_t) -> Result<usize> {
        let _use = fd_use(fildes)?; // J980_r45_002
        use crate::header::errno::{EBADF, EINVAL};

        if offset < 0 {
            return Err(Errno(EINVAL));
        }
        let offset = offset as u64;
        if matches!(fd_slot(fildes).map(|slot| *slot), Some(FdSlot::Null)) {
            return Ok(0); // j897
        }
        let Some(FdSlot::File { handle, size, flags, .. }) = fd_slot(fildes).map(|slot| *slot) else {
            return Err(Errno(EBADF));
        };
        if buf.is_empty() || offset >= size {
            return Ok(0);
        }
        let want = buf
            .len()
            .min(VFS_READ_MAX)
            .min((size - offset).try_into().unwrap_or(usize::MAX));
        let mut request = [0u8; VFS_READ_REQUEST_LEN];
        request[0] = VFS_OP_READ;
        request[1..5].copy_from_slice(&handle.to_le_bytes());
        request[5..13].copy_from_slice(&offset.to_le_bytes());
        request[13..17].copy_from_slice(&(want as u32).to_le_bytes());
        let mut reply = [0u8; 1 + VFS_READ_MAX];
        let n = vfs_call_on(vfs_channel_for_flags(flags), &request, &mut reply)?;
        if reply[0] != VFS_OK {
            return Err(vfs_errno(reply[0]));
        }
        let got = (n - 1).min(want);
        buf[..got].copy_from_slice(&reply[1..1 + got]);
        Ok(got)
    }

    /// J973_r39_001: KUMO's filesystems hold no symbolic links, so a path that exists is
    /// "not a link" (EINVAL), as POSIX says, and a missing one fails as `stat` does. ENOSYS
    /// here broke every canonicalizing walk (`readlink -f`, `realpath`). — TEAL
    fn readlinkat(dirfd: c_int, pathname: CStr, _out: &mut [u8]) -> Result<usize> {
        use crate::header::{errno::EINVAL, fcntl::AT_SYMLINK_NOFOLLOW};
        let mut st = stat::default();
        Self::fstatat(dirfd, Some(pathname), Out::from_mut(&mut st), AT_SYMLINK_NOFOLLOW)?;
        Err(Errno(EINVAL))
    }

    fn renameat2(
        old_dir: c_int,
        old_path: CStr,
        new_dir: c_int,
        new_path: CStr,
        flags: c_uint,
    ) -> Result<()> {
        use crate::header::errno::EINVAL;

        // RENAME_NOREPLACE and RENAME_EXCHANGE have no cheap FAT implementation; refusing
        // unknown flags rather than silently dropping them keeps the atomic-rename
        // promise honest.
        if flags != 0 {
            return Err(Errno(EINVAL));
        }
        let mut old_resolved = [0u8; VFS_MAX_PATH];
        let old_path = at_path(old_dir, old_path.to_bytes(), &mut old_resolved)?;
        let mut new_resolved = [0u8; VFS_MAX_PATH];
        let new_path = at_path(new_dir, new_path.to_bytes(), &mut new_resolved)?;
        vfs_two_path_status(VFS_OP_RENAME, old_path, new_path)
    }

    /// j881: `ThreadYield` — the next ready thread at this priority runs first.
    fn sched_yield() -> Result<()> {
        match syscall4(SYSCALL_THREAD_YIELD, 0, 0, 0, 0) as i32 {
            KUMO_OK => Ok(()),
            _ => Err(unsupported()),
        }
    }

    unsafe fn setgroups(size: size_t, list: *const gid_t) -> Result<()> {
        Err(unsupported())
    }

    fn setpgid(pid: pid_t, pgid: pid_t) -> Result<()> {
        Err(unsupported())
    }

    fn setpriority(which: c_int, who: id_t, prio: c_int) -> Result<()> {
        Err(unsupported())
    }

    fn setresgid(rgid: gid_t, egid: gid_t, sgid: gid_t) -> Result<()> {
        Err(unsupported())
    }

    fn setresuid(ruid: uid_t, euid: uid_t, suid: uid_t) -> Result<()> {
        Err(unsupported())
    }

    fn setsid() -> Result<c_int> {
        Err(unsupported())
    }

    /// posix_spawn over the kernel spawn pipeline (SH4). The child is loaded from THIS
    /// process's filesystem grant and receives exactly the tagged grants built here —
    /// stdio, explicitly inherited descriptors, and argv/env VMOs. File actions are
    /// validated in the parent and replayed in order on the child's own VFS session;
    /// chdir affects the child only. Reopened files copy the initial position, while
    /// duplicates within the child share one position. — KESTREL
    unsafe fn spawn(
        program: CStr,
        fac: Option<&crate::header::spawn::posix_spawn_file_actions_t>,
        fat: Option<&crate::header::spawn::posix_spawnattr_t>,
        argv: NulTerminated<*mut c_char>,
        envp: Option<NulTerminated<*mut c_char>>,
    ) -> Result<pid_t> {
        use crate::header::{
            errno::{E2BIG, EACCES, EINVAL, ENAMETOOLONG, EOPNOTSUPP},
            fcntl::{AT_FDCWD, O_ACCMODE, O_CREAT, O_EXCL, O_RDONLY, O_TRUNC},
            spawn::Action,
        };

        // J976_r43_001 (NR1c): one spawn at a time per process. It was added because two
        // spawning threads' `openat`s could claim one descriptor (EBADF from four spawning
        // threads). J980_r45_001 (NR1d) fixed that at the root: numbers are now reserved in
        // kumo-rt's owner before the VFS round trip, and the descriptor snapshot below is
        // taken under FD_LOCK. The lock stays because spawn's VFS round trips already run one
        // at a time, so it costs no parallelism, and it keeps one launch's grants together.
        let _one_spawn = SPAWN_LOCK.lock();
        let mut cwd = [0u8; VFS_MAX_PATH];
        let mut cwd_len = cwd_copy(&mut cwd);
        let mut mask = signal_mask();
        // NR1c: SIG_IGN dispositions are inherited across spawn, from the shared owner.
        let mut ignored = rt_signal_dispositions().1;
        if let Some(attr) = fat {
            // Linux/musl flag values, matching the corrected KUMO spawn header. — KESTREL
            if attr.flags & !(2 | 4 | 8) != 0 { return Err(Errno(EOPNOTSUPP)); }
            if attr.flags & 8 != 0 { mask = attr.sigmask as u64; }
            if attr.flags & 4 != 0 { ignored &= !(attr.sigdefault as u64); }
            // D5c: SETPGROUP is accepted until process groups arrive in NS5. — KESTREL
        }
        let mut args: alloc::vec::Vec<&[u8]> = alloc::vec::Vec::new();
        for arg in argv {
            if args.len() == ARGV_MAX {
                return Err(Errno(E2BIG));
            }
            args.push(unsafe { CStr::from_ptr(*arg) }.to_bytes());
        }
        let argn = args.len();
        if argn == 0 {
            return Err(Errno(EINVAL));
        }
        let mut envs: alloc::vec::Vec<&[u8]> = alloc::vec::Vec::new();
        if let Some(envp) = envp {
            for env in envp {
                if envs.len() == ENV_MAX {
                    return Err(Errno(E2BIG));
                }
                envs.push(unsafe { CStr::from_ptr(*env) }.to_bytes());
            }
        }
        let envn = envs.len();

        for items in [&args[..argn], &envs[..envn]] {
            let total = items.iter().try_fold(4usize, |n, item| n.checked_add(item.len() + 1));
            if total.is_none_or(|n| n > ARGV_BYTES) { return Err(Errno(E2BIG)); }
        }

        let grant = spawn_grant(&envs[..envn]);
        // Snapshot occupied slots only: a path-bearing slot is large, and cloning
        // 64 empty entries needlessly grows the allocator's retained arena. — KESTREL
        let original: alloc::vec::Vec<(usize, FdSlot)> = {
            let _table = FD_LOCK.lock();
            (0..FD_SLOTS).filter_map(|fd| {
                let slot = fd_slot(fd as c_int).copied()?;
                // J980_r45_002: a descriptor that is closing is not inherited.
                (!matches!(slot, FdSlot::Closed) && fd_is_open(fd as c_int)).then_some((fd, slot))
            }).collect()
        };
        let mut planned = original.clone();
        let mut touched = [false; FD_SLOTS]; let mut needed = [false; FD_SLOTS];
        let mut actions: alloc::vec::Vec<Redirect> = alloc::vec::Vec::new();
        let make = |kind, fd, to, flags| Redirect { kind, fd, to, flags, path: [0; REDIRECT_PATH_MAX], path_len: 0 };
        if let Some(fac) = fac {
            for action in fac {
                if actions.len() >= FD_SLOTS { return Err(Errno(E2BIG)); }
                match action {
                    Action::Chdir(path) => {
                        if path.as_bytes().is_empty() { return Err(Errno(crate::header::errno::ENOENT)); }
                        let mut resolved = [0u8; VFS_MAX_PATH];
                        let len = normalize_path(&cwd[..cwd_len], path.as_bytes(), &mut resolved).ok_or(Errno(ENAMETOOLONG))?;
                        require_directory(&resolved[..len])?; cwd[..len].copy_from_slice(&resolved[..len]); cwd_len = len;
                    }
                    Action::FChdir(fd) => {
                        let Some(FdSlot::Dir { path, path_len, .. }) = planned.iter().find(|(n, _)| *n as c_int == fd).map(|(_, slot)| *slot) else { return Err(Errno(crate::header::errno::ENOTDIR)); };
                        cwd_len = usize::from(path_len); cwd[..cwd_len].copy_from_slice(&path[..cwd_len]);
                    }
                    Action::Dup2(from, to) => {
                        if !(0..FD_SLOTS as c_int).contains(&from) || !(0..FD_SLOTS as c_int).contains(&to) { return Err(Errno(crate::header::errno::EBADF)); }
                        let source = planned.iter().find(|(n, _)| *n == from as usize).map(|(_, slot)| *slot).ok_or(Errno(crate::header::errno::EBADF))?;
                        if !touched[from as usize] { needed[from as usize] = true; }
                        if let Some((_, slot)) = planned.iter_mut().find(|(n, _)| *n == to as usize) { *slot = source; } else { planned.push((to as usize, source)); }
                        touched[to as usize] = true;
                        actions.push(make(REDIRECT_DUP, from as u8, to as u8, 0));
                    }
                    Action::Close(fd) => {
                        if !(0..FD_SLOTS as c_int).contains(&fd) { return Err(Errno(crate::header::errno::EBADF)); }
                        planned.retain(|(n, _)| *n != fd as usize); touched[fd as usize] = true;
                        actions.push(make(REDIRECT_CLOSE, fd as u8, 0, 0));
                    }
                    Action::Open { fd, path, flag, mode } => {
                        if !(0..FD_SLOTS as c_int).contains(&fd) { return Err(Errno(crate::header::errno::EBADF)); }
                        if path.as_bytes().is_empty() { return Err(Errno(crate::header::errno::ENOENT)); }
                        let mut resolved = [0u8; VFS_MAX_PATH];
                        let len = normalize_path(&cwd[..cwd_len], path.as_bytes(), &mut resolved).ok_or(Errno(ENAMETOOLONG))?;
                        if &resolved[..len] != DEV_NULL {
                            if grant.is_none() { return Err(Errno(EOPNOTSUPP)); }
                            if grant == Some(VFS_SESSION_READ_ONLY) && flag & O_ACCMODE != O_RDONLY { return Err(Errno(EACCES)); }
                        }
                        let path = alloc::ffi::CString::new(&resolved[..len]).map_err(|_| Errno(EINVAL))?;
                        let probe = Sys::openat(AT_FDCWD, CStr::borrow(&path), flag, mode)?;
                        let source = fd_slot(probe).copied().unwrap(); let _ = Sys::close(probe);
                        if let Some((_, slot)) = planned.iter_mut().find(|(n, _)| *n == fd as usize) { *slot = source; } else { planned.push((fd as usize, source)); }
                        let mut record = make(REDIRECT_OPEN, fd as u8, 0, (flag & !(O_CREAT | O_TRUNC | O_EXCL)) as u32);
                        record.path[..len].copy_from_slice(&resolved[..len]); record.path_len = len;
                        actions.push(record); touched[fd as usize] = true;
                    }
                }
            }
        }
        let mut inherited = alloc::vec::Vec::new();
        let mut initial = alloc::vec::Vec::new();
        let mut files: alloc::vec::Vec<(u32, u8)> = alloc::vec::Vec::new();
        for &(fd, slot) in &original {
            let cloexec = fd_cloexec(fd as c_int);
            if cloexec && !needed[fd] {
                // Explicitly erase stdio after the legacy intake's fallback aliases;
                // a CLOEXEC channel must never reach the child by that route. — KESTREL
                if fd < 3 { inherited.push((fd as u8, FdSlot::Null, false, true)); }
                continue;
            }
            match slot {
                FdSlot::Closed => {},
                FdSlot::Input(_) | FdSlot::Output(_) | FdSlot::LocalSocket(_) | FdSlot::Null => inherited.push((fd as u8, slot, fd_nonblock(fd as c_int), cloexec)),
                FdSlot::File { handle, path, path_len, access, offset, flags, .. } => {
                    if touched[fd] && !needed[fd] { continue; }
                    if grant.is_none() { return Err(Errno(EOPNOTSUPP)); }
                    if grant == Some(VFS_SESSION_READ_ONLY) && access != O_RDONLY { return Err(Errno(EACCES)); }
                    if let Some(&(_, from)) = files.iter().find(|(h, _)| *h == handle) {
                        initial.push(make(REDIRECT_DUP, from, fd as u8, 0));
                    } else {
                        let mut record = make(REDIRECT_OPEN, fd as u8, 0, (access | if flags & FD_FILE_APPEND != 0 { crate::header::fcntl::O_APPEND } else { 0 }) as u32);
                        let len=usize::from(path_len); record.path[..len].copy_from_slice(&path[..len]); record.path_len=len; initial.push(record);
                        let mut record=make(REDIRECT_OFFSET,fd as u8,0,0); record.path[..8].copy_from_slice(&(offset as i64).to_le_bytes()); record.path_len=8;initial.push(record);
                        files.push((handle,fd as u8));
                    }
                    initial.push(make(REDIRECT_FLAGS, fd as u8, 0, u32::from(cloexec)));
                }
                FdSlot::Dir { path, path_len, .. } => {
                    if touched[fd] && !needed[fd] { continue; }
                    if grant.is_none() { return Err(Errno(EOPNOTSUPP)); }
                    let mut record = make(REDIRECT_OPEN, fd as u8, 0, crate::header::fcntl::O_DIRECTORY as u32);
                    let len = usize::from(path_len); record.path[..len].copy_from_slice(&path[..len]); record.path_len = len; initial.push(record);
                    initial.push(make(REDIRECT_FLAGS, fd as u8, 0, u32::from(cloexec)));
                }
                _ => return Err(Errno(EOPNOTSUPP)),
            }
        }
        initial.extend(actions);
        if initial.len() > REDIRECT_MAX { return Err(Errno(E2BIG)); }
        // J972_r38_002: derive legacy `STARTUP_TAG_STDIN/STDOUT/STDERR` from `planned`
        // (post-`fac` state) so `kumo-rt` tools (`ls`, `cat`, `args`, `persona-linux-shim`)
        // honor pipe `Dup2` actions and command substitutions while `relibc` children still
        // replay `STARTUP_TAG_FD` + `STARTUP_TAG_REDIRECT` identically.
        let mut stdio = [None; 3];
        for fd in 0..3usize {
            if !touched[fd] && fd_cloexec(fd as c_int) && !needed[fd] { continue; }
            if let Some(FdSlot::Input(handle) | FdSlot::Output(handle)) = planned.iter().find(|(n, _)| *n == fd).map(|(_, slot)| *slot) {
                stdio[fd] = Some(([STARTUP_TAG_STDIN, STARTUP_TAG_STDOUT, STARTUP_TAG_STDERR][fd], handle));
            }
        }
        let mut absolute = [0u8; VFS_MAX_PATH];
        let len = normalize_path(&cwd[..cwd_len], program.to_bytes(), &mut absolute).ok_or(Errno(ENAMETOOLONG))?;
        let executable = alloc::ffi::CString::new(&absolute[..len]).map_err(|_| Errno(EINVAL))?;
        spawn_elf(CStr::borrow(&executable), &args[..argn], &envs[..envn], &stdio, &initial, &inherited, &cwd[..cwd_len], mask, ignored)
    }

    fn symlinkat(path1: CStr, fd: c_int, path2: CStr) -> Result<()> {
        Err(unsupported())
    }

    fn sync() -> Result<()> {
        Err(unsupported())
    }

    fn timer_create(clock_id: clockid_t, evp: &sigevent, timerid: Out<timer_t>) -> Result<()> {
        Err(unsupported())
    }

    fn timer_delete(timerid: timer_t) -> Result<()> {
        Err(unsupported())
    }

    fn timer_gettime(timerid: timer_t, value: Out<itimerspec>) -> Result<()> {
        Err(unsupported())
    }

    fn timer_settime(
        timerid: timer_t,
        flags: c_int,
        value: &itimerspec,
        ovalue: Option<Out<itimerspec>>,
    ) -> Result<()> {
        Err(unsupported())
    }

    fn umask(mask: mode_t) -> mode_t {
        0
    }

    /// J971_r37_001 (PLAN/028 NS1): name the system. KUMO has one host name until a
    /// naming service exists; the release is the kernel ABI the program was built for.
    fn uname(mut utsname: Out<utsname>) -> Result<()> {
        fn field(out: &mut [c_char], text: &[u8]) {
            let n = text.len().min(out.len() - 1);
            for (slot, byte) in out.iter_mut().zip(text[..n].iter()) {
                *slot = *byte as c_char;
            }
            for slot in &mut out[n..] {
                *slot = 0;
            }
        }
        let mut value: utsname = unsafe { core::mem::zeroed() };
        field(&mut value.sysname, b"KUMO");
        field(&mut value.nodename, b"nimbus");
        field(&mut value.release, b"abi4");
        field(&mut value.version, b"NIMBUS");
        field(&mut value.machine, b"aarch64");
        utsname.write(value);
        Ok(())
    }

    fn unlinkat(fd: c_int, path: CStr, flags: c_int) -> Result<()> {
        use crate::header::{errno::EINVAL, fcntl::AT_REMOVEDIR};

        if flags & !AT_REMOVEDIR != 0 {
            return Err(Errno(EINVAL));
        }
        let mut resolved = [0u8; VFS_MAX_PATH];
        let path = at_path(fd, path.to_bytes(), &mut resolved)?;
        let op = if flags & AT_REMOVEDIR != 0 {
            VFS_OP_RMDIR
        } else {
            VFS_OP_UNLINK
        };
        vfs_path_status(op, path)
    }

    /// Ownership is the wait (SH4): pids name table slots for processes this process
    /// retained from posix_spawn. Each ProcessWait pump reports one reaped child of this
    /// process (koid and exit code); the POSIX status word is the exited encoding
    /// `(code & 0xFF) << 8` (a killed child carries the kernel's 137), and a reported
    /// child's pid is released. WNOHANG checks without blocking; otherwise the caller parks
    /// on a port bound to the child process until it terminates. Only a specific pid is
    /// supported historically; NS1-b also waits for any child with `-1`. Group waits
    /// remain deferred with process groups. — KESTREL
    ///
    /// J976_r43_001 (NR1c): selection and reaping are one step in kumo-rt's registry, so
    /// concurrent waiters each get a child at most once; the loser of a race sees ECHILD.
    /// The reaper takes the entry's handles and closes them here. — TEAL
    fn waitpid(pid: pid_t, stat_loc: Option<Out<c_int>>, options: c_int) -> Result<pid_t> {
        use crate::header::errno::ECHILD;
        use runtime_process::child::{LIVE, REAPED};

        const WNOHANG: c_int = 1;
        loop {
            // Drain everything the kernel has reaped for this process, ours or a sibling's.
            loop {
                let (_, koid, code) = process_wait_pair();
                if koid == 0 {
                    break;
                }
                let _ = runtime_process::__kumo_rt_child_exited_v1(koid, code);
            }
            let mut child = ChildView::default();
            match unsafe { runtime_process::__kumo_rt_child_reap_v1(i64::from(pid), &mut child) } {
                REAPED => {
                    // SH6-a: a signal death carries SIGNALED_EXIT | signo (WIFSIGNALED).
                    if let Some(mut out) = stat_loc {
                        unsafe { *out.as_mut_ptr() = runtime_process::child::wait_status(child.code) };
                    }
                    close_handle(child.process as u32);
                    if child.signal != 0 {
                        close_handle(child.signal as u32);
                    }
                    return Ok(child.pid as pid_t);
                }
                LIVE if options & WNOHANG != 0 => return Ok(0),
                LIVE if pid == -1 => match wait_any_terminated() {
                    // Another thread's drain recorded the last live child as exited between
                    // our selection and the bind: select again (it reaps or says ECHILD).
                    Err(Errno(ECHILD)) => continue,
                    other => other?,
                },
                LIVE => {
                    if let Err(error) = wait_process_terminated(child.process as u32) {
                        // Another thread reaped this child (and closed the handle we were
                        // waiting on): there is nothing left for us to collect.
                        if rt_child_view(i64::from(pid)).is_none() {
                            return Err(Errno(ECHILD));
                        }
                        return Err(error);
                    }
                }
                // NO_CHILD, and process-group selections (0, < -1) until NR4.
                _ => return Err(Errno(ECHILD)),
            }
        }
    }

    /// Write through the channel or file capability this descriptor names. File writes are
    /// split into bounded inline vfs frames; one POSIX call still reports the accumulated
    /// result, and the per-process cursor advances only by acknowledged bytes.
    fn write(fildes: c_int, buf: &[u8]) -> Result<usize> {
        let _use = fd_use(fildes)?; // J980_r45_002
        use crate::header::errno::{EBADF, EIO, ENOTCONN};

        if buf.is_empty() {
            return Ok(0);
        }
        match fd_slot(fildes).map(|slot| *slot) {
            Some(FdSlot::LocalSocket(handle)) => {
                local_send(handle, buf, false, fd_nonblock(fildes))
            }
            Some(FdSlot::Output(handle)) if handle != 0 => {
                use crate::header::errno::EAGAIN;
                let nonblock = fd_nonblock(fildes);
                // J973_r39_002: only a real pipe (pipe2, here or in a relibc parent) is
                // bounded. Sora's capture channels are not: Sora drains a finite child's
                // stdout only until the child first parks, so a bounded writer there would
                // stall with nobody left to drain it. — TEAL
                let bounded = fd_pipe(fildes);
                // A full-screen repaint can exceed ChannelWrite's 4096-byte
                // bound. A successful message does not acknowledge the whole
                // POSIX buffer; report only committed progress. — KESTREL
                let mut written = 0;
                for chunk in buf.chunks(4096) {
                    let status = if bounded {
                        channel_write_stream(handle, chunk, nonblock)
                    } else {
                        channel_write_bytes(handle, chunk)
                    };
                    if status != 0 {
                        // SH6-a: the reader is gone — SIGPIPE's disposition, then EPIPE.
                        if written == 0 && status as u32 as i32 == STATUS_PEER_CLOSED {
                            return Err(broken_pipe());
                        }
                        // J973_r39_002: O_NONBLOCK on a full pipe.
                        if written == 0 && status as u32 as i32 == KUMO_SHOULD_WAIT {
                            return Err(Errno(EAGAIN));
                        }
                        return if written == 0 { Err(Errno(EIO)) } else { Ok(written) };
                    }
                    written += chunk.len();
                }
                Ok(written)
            }
            Some(FdSlot::File {
                handle,
                mut offset,
                mut size,
                flags,
                ino,
                path,
                path_len,
                access,
            }) => {
                if flags & FD_FILE_BIN_FS != 0 {
                    return Err(Errno(crate::header::errno::EROFS));
                }
                let mut total = 0usize;
                while total < buf.len() {
                    // O_APPEND (SH3-d2d): every chunk starts at the recorded end, so a
                    // growing file is never overwritten from a stale cursor.
                    if flags & FD_FILE_APPEND != 0 {
                        offset = size;
                    }
                    let take = (buf.len() - total).min(VFS_READ_MAX);
                    let mut request = [0u8; VFS_WRITE_HEADER_LEN + VFS_READ_MAX];
                    request[0] = VFS_OP_WRITE;
                    request[1..5].copy_from_slice(&handle.to_le_bytes());
                    request[5..13].copy_from_slice(&offset.to_le_bytes());
                    request[13..15].copy_from_slice(&(take as u16).to_le_bytes());
                    request[VFS_WRITE_HEADER_LEN..VFS_WRITE_HEADER_LEN + take]
                        .copy_from_slice(&buf[total..total + take]);
                    let mut reply = [0u8; VFS_WRITE_REPLY_LEN];
                    let result = vfs_call_on(
                        vfs_channel_for_flags(flags),
                        &request[..VFS_WRITE_HEADER_LEN + take],
                        &mut reply,
                    );
                    let n = match result {
                        Ok(n) => n,
                        Err(error) if total == 0 => return Err(error),
                        Err(_) => break,
                    };
                    if n != VFS_WRITE_REPLY_LEN || reply[0] != VFS_OK {
                        if total == 0 {
                            return Err(if n == 0 {
                                Errno(EIO)
                            } else {
                                vfs_errno(reply[0])
                            });
                        }
                        break;
                    }
                    let written =
                        u32::from_le_bytes(reply[1..5].try_into().unwrap()) as usize;
                    if written == 0 || written > take {
                        if total == 0 {
                            return Err(Errno(EIO));
                        }
                        break;
                    }
                    total += written;
                    offset += written as u64;
                    size = size.max(offset);
                    if written < take {
                        break;
                    }
                }
                if let Some(slot) = fd_slot(fildes) {
                    *slot = FdSlot::File {
                        handle,
                        offset,
                        size,
                        flags,
                        ino,
                        path,
                        path_len,
                        access,
                    };
                }
                file_share(fildes);
                Ok(total)
            }
            Some(FdSlot::Socket { kind, .. }) if kind == SOCKET_KIND_TCP => {
                let info = socket_info(fildes)?;
                stream_send(info, buf)
            }
            Some(FdSlot::Socket { .. }) => Err(Errno(ENOTCONN)),
            Some(FdSlot::Null) => Ok(buf.len()), // j897: consumed whole
            _ => Err(Errno(EBADF)),
        }
    }

    /// Positional write: write()'s frame loop with an explicit offset, no O_APPEND
    /// (POSIX semantics), no cursor movement; the recorded size still grows so later
    /// bound checks see the extension (SH3-d2d).
    fn pwrite(fildes: c_int, buf: &[u8], offset: off_t) -> Result<usize> {
        let _use = fd_use(fildes)?; // J980_r45_002
        use crate::header::errno::{EBADF, EINVAL, EIO};

        if offset < 0 {
            return Err(Errno(EINVAL));
        }
        let mut offset = offset as u64;
        if matches!(fd_slot(fildes).map(|slot| *slot), Some(FdSlot::Null)) {
            return Ok(buf.len()); // j897
        }
        let Some(FdSlot::File { handle, mut size, flags, .. }) = fd_slot(fildes).map(|slot| *slot) else {
            return Err(Errno(EBADF));
        };
        if flags & FD_FILE_BIN_FS != 0 {
            return Err(Errno(crate::header::errno::EROFS));
        }
        let mut total = 0usize;
        while total < buf.len() {
            let take = (buf.len() - total).min(VFS_READ_MAX);
            let mut request = [0u8; VFS_WRITE_HEADER_LEN + VFS_READ_MAX];
            request[0] = VFS_OP_WRITE;
            request[1..5].copy_from_slice(&handle.to_le_bytes());
            request[5..13].copy_from_slice(&offset.to_le_bytes());
            request[13..15].copy_from_slice(&(take as u16).to_le_bytes());
            request[VFS_WRITE_HEADER_LEN..VFS_WRITE_HEADER_LEN + take]
                .copy_from_slice(&buf[total..total + take]);
            let mut reply = [0u8; VFS_WRITE_REPLY_LEN];
            let result = vfs_call_on(vfs_channel_for_flags(flags), &request[..VFS_WRITE_HEADER_LEN + take], &mut reply);
            let n = match result {
                Ok(n) => n,
                Err(error) if total == 0 => return Err(error),
                Err(_) => break,
            };
            if n != VFS_WRITE_REPLY_LEN || reply[0] != VFS_OK {
                if total == 0 {
                    return Err(if n == 0 {
                        Errno(EIO)
                    } else {
                        vfs_errno(reply[0])
                    });
                }
                break;
            }
            let written = u32::from_le_bytes(reply[1..5].try_into().unwrap()) as usize;
            if written == 0 || written > take {
                if total == 0 {
                    return Err(Errno(EIO));
                }
                break;
            }
            total += written;
            offset += written as u64;
            size = size.max(offset);
            if written < take {
                break;
            }
        }
        if let Some(FdSlot::File { size: slot_size, .. }) = fd_slot(fildes) {
            *slot_size = size;
        }
        file_share(fildes);
        Ok(total)
    }

    fn verify() -> bool {
        true
    }
}

/// Epoll over one kernel port (SH4). Readable interest in a channel descriptor binds the
/// channel to the set's port; the kernel queues READABLE/PEER_CLOSED packets for it (level
/// state replayed at bind time), and `PortWait` names the channel that signalled. Writable
/// interest in a channel is answered at once — a channel write never parks. A timeout is a
/// one-shot timer bound to the same port. Files, directories and sockets refuse (EPERM), as
/// Linux refuses regular files. — TEAL
impl PalEpoll for Sys {
    fn epoll_create1(flags: c_int) -> Result<c_int> {
        use crate::header::errno::EMFILE;

        let _ = flags;
        let mut table = EPOLL_TABLE.lock();
        let Some(set) = table.iter().position(Option::is_none) else {
            return Err(Errno(EMFILE));
        };
        let port = port_create_raw().ok_or(Errno(EMFILE))?;
        let Some(fd) = fd_alloc() else {
            close_handle(port);
            return Err(Errno(EMFILE));
        };
        table[set] = Some(EpollSet {
            port,
            entries: [None; EPOLL_ENTRIES],
        });
        Ok(fd.install(FdSlot::Epoll { set: set as u8 }, fd_flags(false, flags & 0x80000 != 0, false)))
    }

    unsafe fn epoll_ctl(epfd: c_int, op: c_int, fd: c_int, event: *mut epoll_event) -> Result<()> {
        let _use = fd_use(epfd)?; // J980_r45_002
        use crate::header::{
            errno::{EBADF, EEXIST, EINVAL, ENOENT, ENOSPC, EPERM},
            sys_epoll::{EPOLL_CTL_ADD, EPOLL_CTL_DEL, EPOLL_CTL_MOD, EPOLLIN},
        };

        let set = match fd_slot(epfd).map(|slot| *slot) {
            Some(FdSlot::Epoll { set }) => set,
            Some(FdSlot::Closed) | None => return Err(Errno(EBADF)),
            _ => return Err(Errno(EINVAL)),
        };
        let handle = match fd_slot(fd).map(|slot| *slot) {
            Some(FdSlot::Input(handle)) | Some(FdSlot::Output(handle)) | Some(FdSlot::LocalSocket(handle)) => handle,
            Some(FdSlot::Closed) | None => return Err(Errno(EBADF)),
            _ => return Err(Errno(EPERM)),
        };
        let readable_end = matches!(fd_slot(fd).map(|slot| *slot), Some(FdSlot::Input(_) | FdSlot::LocalSocket(_)));
        let mut table = EPOLL_TABLE.lock();
        let instance = table.get_mut(usize::from(set)).and_then(Option::as_mut).ok_or(Errno(EBADF))?;
        let port = instance.port;
        let (events, data) = if event.is_null() {
            (0, 0)
        } else {
            let event = unsafe { core::ptr::read_unaligned(event) };
            (event.events, unsafe { event.data.u64 })
        };
        let existing = instance
            .entries
            .iter()
            .position(|entry| entry.is_some_and(|entry| entry.fd == fd && entry.handle == handle));
        match op {
            EPOLL_CTL_ADD => {
                if existing.is_some() {
                    return Err(Errno(EEXIST));
                }
                let Some(index) = instance.entries.iter().position(Option::is_none) else {
                    return Err(Errno(ENOSPC));
                };
                let koid = handle_koid_raw(handle).ok_or(Errno(EBADF))?;
                let bound = readable_end && events & EPOLLIN != 0;
                if bound && port_bind_raw(port, handle) != 0 {
                    return Err(Errno(EBADF));
                }
                instance.entries[index] = Some(EpollEntry {
                    fd,
                    events,
                    data,
                    handle,
                    koid,
                    bound,
                });
                Ok(())
            }
            EPOLL_CTL_DEL => {
                let index = existing.ok_or(Errno(ENOENT))?;
                if let Some(entry) = instance.entries[index].take() {
                    if entry.bound {
                        let _ = port_unbind_raw(port, entry.handle);
                    }
                }
                Ok(())
            }
            EPOLL_CTL_MOD => {
                let index = existing.ok_or(Errno(ENOENT))?;
                let Some(entry) = instance.entries[index].as_mut() else {
                    return Err(Errno(ENOENT));
                };
                let want_bound = readable_end && events & EPOLLIN != 0;
                if want_bound && !entry.bound {
                    if port_bind_raw(port, entry.handle) != 0 {
                        return Err(Errno(EBADF));
                    }
                } else if !want_bound && entry.bound {
                    let _ = port_unbind_raw(port, entry.handle);
                }
                entry.events = events;
                entry.data = data;
                entry.bound = want_bound;
                Ok(())
            }
            _ => Err(Errno(EINVAL)),
        }
    }

    unsafe fn epoll_pwait(
        epfd: c_int,
        events: *mut epoll_event,
        maxevents: c_int,
        timeout: c_int,
        sigmask: *const sigset_t,
    ) -> Result<usize> {
        let _use = fd_use(epfd)?; // J980_r45_002
        use crate::header::{
            errno::{EBADF, EFAULT, EINVAL, EIO},
            sys_epoll::{epoll_data, EPOLLIN, EPOLLOUT},
        };

        let _ = sigmask;
        let set = match fd_slot(epfd).map(|slot| *slot) {
            Some(FdSlot::Epoll { set }) => set,
            Some(FdSlot::Closed) | None => return Err(Errno(EBADF)),
            _ => return Err(Errno(EINVAL)),
        };
        if events.is_null() || maxevents <= 0 {
            return Err(Errno(EFAULT));
        }
        let max = maxevents as usize;
        let instance = epoll_snapshot(set).ok_or(Errno(EBADF))?;
        let mut count = 0usize;
        let emit = |count: &mut usize, ready: u32, data: u64| {
            if *count < max {
                let record = epoll_event {
                    events: ready,
                    data: epoll_data { u64: data },
                };
                unsafe { core::ptr::write_unaligned(events.add(*count), record) };
                *count += 1;
            }
        };

        // Writable interest is satisfied without waiting: a channel write never parks.
        for entry in instance.entries.iter().flatten() {
            let mut ready = 0;
            if entry.events & EPOLLOUT != 0 { ready |= EPOLLOUT; }
            if entry.events & EPOLLIN != 0 && entry.bound && channel_ready(entry.handle) { ready |= EPOLLIN; }
            if ready != 0 { emit(&mut count, ready, entry.data); }
        }
        if count > 0 {
            return Ok(count);
        }
        if timeout == 0 {
            return Ok(0);
        }

        let mut timer: Option<(u32, u64)> = None;
        if timeout > 0 {
            let handle = timer_create_raw(timeout as u64 * 1_000_000).ok_or(Errno(EIO))?;
            let koid = handle_koid_raw(handle).unwrap_or(0);
            if port_bind_raw(instance.port, handle) != 0 {
                close_handle(handle);
                return Err(Errno(EIO));
            }
            timer = Some((handle, koid));
        }
        let result = loop {
            let source = port_wait_raw(instance.port);
            if source == 0 {
                break Err(Errno(EIO));
            }
            if timer.is_some_and(|(_, koid)| koid == source) {
                break Ok(0);
            }
            // A new registration may have produced this packet while PortWait
            // was parked. The pre-wait snapshot cannot identify that watch.
            let current = epoll_snapshot(set).filter(|current| current.port == instance.port);
            let Some(current) = current else { break Err(Errno(EBADF)); };
            if let Some(entry) = current
                .entries
                .iter()
                .flatten()
                .find(|entry| entry.bound && entry.koid == source)
            {
                // READABLE or PEER_CLOSED alike: the read will not park (data or EOF).
                if channel_ready(entry.handle) {
                    emit(&mut count, EPOLLIN, entry.data);
                    break Ok(count);
                }
            }
            // A packet for a channel no longer watched: wait again.
        };
        if let Some((handle, _)) = timer {
            let _ = port_unbind_raw(instance.port, handle);
            close_handle(handle);
        }
        result
    }
}

impl PalPtrace for Sys {
    unsafe fn ptrace(
        request: c_int,
        pid: pid_t,
        addr: *mut c_void,
        data: *mut c_void,
    ) -> Result<c_int> {
        Err(unsupported())
    }
}

impl PalSignal for Sys {
    fn getitimer(which: c_int, out: &mut itimerval) -> Result<()> {
        Err(unsupported())
    }

    /// SH6-b: signal a spawned child by pid, or its spawn tree by `-pid` (the KUMO
    /// process group). A caught signal is a message the child's handler thread runs; an
    /// ignored one is dropped; otherwise the default action applies here, as a kill whose
    /// status reads WIFSIGNALED. `pid` 0 is this process's own group: its children's trees,
    /// then itself. Any other pid (no relation to this process) is ESRCH. — TEAL
    fn kill(pid: pid_t, sig: c_int) -> Result<()> {
        use crate::header::errno::{EINVAL, EPERM, ESRCH};

        if sig < 0 || sig as usize >= SIG_COUNT {
            return Err(Errno(EINVAL));
        }
        let sig = sig as usize;
        if pid == -1 {
            return Err(Errno(EPERM));
        }
        if pid == 0 {
            if sig != 0 {
                forward_to_children(sig);
                run_disposition(sig);
            }
            return Ok(());
        }
        let group = pid < 0;
        // NR1c: a snapshot of the registry entry; its handles stay the registry's.
        let Some(mut child) = rt_child_view(i64::from(pid.checked_abs().ok_or(Errno(ESRCH))?))
        else {
            return Err(Errno(ESRCH));
        };
        if child.exited != 0 {
            return Err(Errno(ESRCH));
        }
        if sig == 0 {
            return Ok(());
        }
        let status = signal_child(&mut child, sig, group) as u32 as i32;
        if status != 0 {
            return Err(Errno(-status));
        }
        Ok(())
    }

    fn sigqueue(pid: pid_t, sig: c_int, val: sigval) -> Result<()> {
        Err(unsupported())
    }

    /// SH6-b: `kill(-pgrp, sig)` — the spawn tree under `pgrp`.
    fn killpg(pgrp: pid_t, sig: c_int) -> Result<()> {
        use crate::header::errno::EINVAL;

        if pgrp <= 0 {
            return Err(Errno(EINVAL));
        }
        Self::kill(-pgrp, sig)
    }

    /// SH6-a: run `sig`'s disposition on this thread now — a handler is called, SIG_IGN
    /// and default-ignored signals return, and a default terminating action ends the
    /// process as killed by `sig` (rustc's `signal(sig, SIG_DFL); raise(sig)`). — TEAL
    fn raise(sig: c_int) -> Result<()> {
        use crate::header::errno::EINVAL;

        if sig == 0 {
            return Ok(());
        }
        if sig < 0 || sig as usize >= SIG_COUNT {
            return Err(Errno(EINVAL));
        }
        run_disposition(sig as usize);
        Ok(())
    }

    fn setitimer(which: c_int, new: &itimerval, old: Option<&mut itimerval>) -> Result<()> {
        Err(unsupported())
    }

    /// SH6-a: a real process-wide disposition table. Installing or removing a handler for
    /// SIGSEGV, SIGBUS or SIGILL re-arms the calling thread's kernel fault registration;
    /// other threads keep the registration they inherited at spawn (recorded deviation:
    /// re-arm per thread). SIGKILL and SIGSTOP cannot be caught or ignored. — TEAL
    fn sigaction(sig: c_int, act: Option<&sigaction>, oact: Option<&mut sigaction>) -> Result<()> {
        use crate::header::errno::EINVAL;

        if sig <= 0 || sig as usize >= SIG_COUNT {
            return Err(Errno(EINVAL));
        }
        let sig = sig as usize;
        if act.is_some() && (sig == SIGKILL_NO || sig == SIGSTOP_NO) {
            return Err(Errno(EINVAL));
        }
        // NR1c: kumo-rt's signal state owns the table; one owner call replaces the action
        // and returns the one it replaced.
        let new_action = act.map(|new| SignalAction {
            handler: new.sa_handler.map_or(0, |handler| handler as usize) as u64,
            flags: u64::from(new.sa_flags as u32),
            mask: new.sa_mask as u64,
        });
        let mut previous = SignalAction::default();
        let status = unsafe {
            runtime_process::__kumo_rt_signal_action_v1(
                sig as u32,
                new_action.as_ref().map_or(core::ptr::null(), |action| action as *const _),
                &mut previous,
            )
        };
        if status != 0 {
            return Err(Errno(EINVAL));
        }
        if let Some(old) = oact {
            *old = unsafe { core::mem::zeroed() };
            old.sa_handler = unsafe { core::mem::transmute(previous.handler as usize) };
            old.sa_flags = previous.flags as u32 as c_int;
            old.sa_mask = previous.mask as sigset_t;
        }
        if act.is_some() {
            if matches!(sig, SIGSEGV_NO | SIGBUS_NO | SIGILL_NO) {
                refresh_fault_registration();
            } else if is_async_signal(sig) {
                refresh_async_registration();
            }
        }
        Ok(())
    }

    /// SH6-a: this thread's alternate signal stack, handed to the kernel with the fault
    /// registration. EPERM while running on it; ENOMEM below MINSIGSTKSZ. — TEAL
    unsafe fn sigaltstack(ss: Option<&stack_t>, old_ss: Option<&mut stack_t>) -> Result<()> {
        use crate::header::errno::{EINVAL, ENOMEM, EPERM};

        let (base, size, on) = (ALT_STACK_BASE.get(), ALT_STACK_SIZE.get(), on_alt_stack());
        if let Some(new) = ss {
            if on {
                return Err(Errno(EPERM));
            }
            if new.ss_flags & !(SS_DISABLE_FLAG | SS_ONSTACK_FLAG) != 0 {
                return Err(Errno(EINVAL));
            }
            if new.ss_flags & SS_DISABLE_FLAG == 0 && new.ss_size < MIN_SIGNAL_STACK {
                return Err(Errno(ENOMEM));
            }
        }
        if let Some(old) = old_ss {
            old.ss_sp = base as *mut c_void;
            old.ss_size = size;
            old.ss_flags = if base == 0 {
                SS_DISABLE_FLAG
            } else if on {
                SS_ONSTACK_FLAG
            } else {
                0
            };
        }
        if let Some(new) = ss {
            if new.ss_flags & SS_DISABLE_FLAG != 0 {
                ALT_STACK_BASE.set(0);
                ALT_STACK_SIZE.set(0);
            } else {
                ALT_STACK_BASE.set(new.ss_sp as usize);
                ALT_STACK_SIZE.set(new.ss_size);
            }
            refresh_fault_registration();
        }
        Ok(())
    }

    /// J976_r43_001 (NR1c): the process-directed signals that arrived while the gating
    /// (initial thread's) mask blocked them and wait in kumo-rt's pending set. Before NR1c
    /// this always answered the empty set, although SH6-b's handler thread queued signals.
    /// Thread-directed pending sets remain NR4 work. — TEAL
    fn sigpending(set: &mut sigset_t) -> Result<()> {
        *set = runtime_process::__kumo_rt_signal_pending_v1(runtime_process::signal::PENDING_QUERY, 0)
            as sigset_t;
        Ok(())
    }

    /// Per-thread mask query/update. In the cooperative SH6 delivery model, the initial
    /// native thread's mask gates process-directed signals; pending ordinary signals
    /// coalesce until unblocked. Synchronous faults still ignore this mask. — KESTREL
    fn sigprocmask(how: c_int, set: Option<&sigset_t>, oset: Option<&mut sigset_t>) -> Result<()> {
        use crate::header::errno::EINVAL;

        const SIG_BLOCK: c_int = 0;
        const SIG_UNBLOCK: c_int = 1;
        const SIG_SETMASK: c_int = 2;
        // SIGKILL and SIGSTOP cannot be blocked.
        const UNBLOCKABLE: u64 = (1 << (SIGKILL_NO - 1)) | (1 << (SIGSTOP_NO - 1));
        let old = signal_mask();
        if let Some(&set) = set {
            let set = set as u64;
            let new = match how {
                SIG_BLOCK => old | set,
                SIG_UNBLOCK => old & !set,
                SIG_SETMASK => set,
                _ => return Err(Errno(EINVAL)),
            };
            SIGNAL_MASK.set(Some(new & !UNBLOCKABLE));
        }
        if let Some(oset) = oset {
            *oset = old as sigset_t;
        }
        if set.is_some() && MAIN_SIGNAL_THREAD.load(Ordering::Acquire) == thread_self_koid() {
            let _ = runtime_process::__kumo_rt_signal_mask_v1(
                runtime_process::signal::MASK_SET_ACTIVE,
                signal_mask(),
            );
            refresh_async_registration();
            drain_pending_signals();
        }
        Ok(())
    }

    fn sigsuspend(mask: &sigset_t) -> Errno {
        unsupported()
    }

    fn sigtimedwait(
        set: &sigset_t,
        sig: Option<&mut siginfo_t>,
        tp: Option<&timespec>,
    ) -> Result<c_int> {
        Err(unsupported())
    }
}

impl PalSocket for Sys {
    unsafe fn accept(
        socket: c_int,
        address: *mut sockaddr,
        address_len: *mut socklen_t,
    ) -> Result<c_int> {
        let _use = fd_use(socket)?; // J980_r45_002
        use crate::header::errno::{EAGAIN, EMFILE};

        let info = socket_info(socket)?;
        let (id, _kind, flags, _rcv, _snd) = info;
        loop {
            let (status, new_id, _result, payload_len) = net_call(KNS1_OP_ACCEPT, id, 0, 0, &[])?;
            match status {
                0 => {
                    let Some(fildes) = fd_alloc() else {
                        let _ = net_call(KNS1_OP_CLOSE, new_id, 0, 0, &[]);
                        return Err(Errno(EMFILE));
                    };
                    let fildes = fildes.install(
                        FdSlot::Socket {
                            id: new_id,
                            kind: SOCKET_KIND_TCP,
                            flags: 0,
                            rcv_timeo_ms: 0,
                            snd_timeo_ms: 0,
                        },
                        0,
                    );
                    if !address.is_null() && !address_len.is_null() && payload_len >= KNS1_ADDR_LEN {
                        let message = unsafe { (&raw const NET_MESSAGE).as_ref().unwrap() };
                        let base = KNS1_HEADER_LEN;
                        let filled = sockaddr_in_fill(
                            [
                                message[base + 4],
                                message[base + 5],
                                message[base + 6],
                                message[base + 7],
                            ],
                            le16(message, base + 2),
                        );
                        let cap = unsafe { (*address_len as usize).min(SOCKADDR_IN_LEN) };
                        unsafe {
                            core::ptr::copy_nonoverlapping(
                                filled.as_ptr(),
                                address.cast::<u8>(),
                                cap,
                            );
                            *address_len = SOCKADDR_IN_LEN as socklen_t;
                        }
                    }
                    return Ok(fildes);
                }
                13 => {
                    if flags & FD_SOCK_NONBLOCK != 0 {
                        return Err(Errno(EAGAIN));
                    }
                    wait_interest(id, KNS1_WAIT_CONNECTED, 0)?;
                }
                other => return Err(net_status_errno(other)),
            }
        }
    }

    unsafe fn bind(socket: c_int, address: *const sockaddr, address_len: socklen_t) -> Result<()> {
        let _use = fd_use(socket)?; // J980_r45_002
        let (id, _kind, _flags, _rcv, _snd) = socket_info(socket)?;
        let (ip, port) = unsafe { sockaddr_in_parse(address, address_len) }?;
        let mut payload = [0u8; KNS1_ADDR_LEN];
        payload[0..2].copy_from_slice(&KNS1_FAMILY_IPV4.to_le_bytes());
        payload[2..4].copy_from_slice(&port.to_le_bytes());
        payload[4..8].copy_from_slice(&ip);
        let (status, _reply_socket, _result, _len) = net_call(KNS1_OP_BIND, id, 0, 0, &payload)?;
        net_status_ok(status)
    }

    /// Stream connect. The session answers InProgress while the handshake runs;
    /// nonblocking callers get EINPROGRESS and may poll through getsockopt(SO_ERROR),
    /// blocking callers wait CONNECTED in one bounded 60 s window.
    unsafe fn connect(
        socket: c_int,
        address: *const sockaddr,
        address_len: socklen_t,
    ) -> Result<c_int> {
        let _use = fd_use(socket)?; // J980_r45_002
        use crate::header::errno::{EINPROGRESS, EOPNOTSUPP, ETIMEDOUT};

        let (id, kind, flags, _rcv, _snd) = socket_info(socket)?;
        if kind != SOCKET_KIND_TCP {
            return Err(Errno(EOPNOTSUPP));
        }
        let (ip, port) = unsafe { sockaddr_in_parse(address, address_len) }?;
        let mut payload = [0u8; KNS1_ADDR_LEN];
        payload[0..2].copy_from_slice(&KNS1_FAMILY_IPV4.to_le_bytes());
        payload[2..4].copy_from_slice(&port.to_le_bytes());
        payload[4..8].copy_from_slice(&ip);
        let (status, _reply_socket, _result, _len) = net_call(KNS1_OP_CONNECT, id, 0, 0, &payload)?;
        match status {
            0 => Ok(0),
            14 => {
                if flags & FD_SOCK_NONBLOCK != 0 {
                    return Err(Errno(EINPROGRESS));
                }
                let (wait_status, _s, _r, _l) = net_call(
                    KNS1_OP_WAIT,
                    id,
                    u64::from(KNS1_WAIT_CONNECTED) | (60_000u64 << 32),
                    0,
                    &[],
                )?;
                match wait_status {
                    0 => Ok(0),
                    15 => Err(Errno(ETIMEDOUT)),
                    other => Err(net_status_errno(other)),
                }
            }
            other => Err(net_status_errno(other)),
        }
    }

    unsafe fn getpeername(
        socket: c_int,
        address: *mut sockaddr,
        address_len: *mut socklen_t,
    ) -> Result<()> {
        let _use = fd_use(socket)?; // J980_r45_002
        use crate::header::errno::ENOTCONN;

        if matches!(fd_slot(socket), Some(FdSlot::LocalSocket(_))) {
            return unsafe { local_name(address, address_len) };
        }
        let (id, _kind, _flags, _rcv, _snd) = socket_info(socket)?;
        let (status, _s, _r, payload_len) = net_call(KNS1_OP_GET_NAME, id, 0, 0, &[])?;
        net_status_ok(status)?;
        if payload_len < 2 * KNS1_ADDR_LEN {
            return Err(Errno(crate::header::errno::EIO));
        }
        let message = unsafe { (&raw const NET_MESSAGE).as_ref().unwrap() };
        let base = KNS1_HEADER_LEN + KNS1_ADDR_LEN;
        if le16(message, base + 2) == 0 {
            return Err(Errno(ENOTCONN));
        }
        if address.is_null() || address_len.is_null() {
            return Ok(());
        }
        let filled = sockaddr_in_fill(
            [
                message[base + 4],
                message[base + 5],
                message[base + 6],
                message[base + 7],
            ],
            le16(message, base + 2),
        );
        let cap = unsafe { (*address_len as usize).min(SOCKADDR_IN_LEN) };
        unsafe {
            core::ptr::copy_nonoverlapping(filled.as_ptr(), address.cast::<u8>(), cap);
            *address_len = SOCKADDR_IN_LEN as socklen_t;
        }
        Ok(())
    }

    unsafe fn getsockname(
        socket: c_int,
        address: *mut sockaddr,
        address_len: *mut socklen_t,
    ) -> Result<()> {
        let _use = fd_use(socket)?; // J980_r45_002
        if matches!(fd_slot(socket), Some(FdSlot::LocalSocket(_))) {
            return unsafe { local_name(address, address_len) };
        }
        let (id, _kind, _flags, _rcv, _snd) = socket_info(socket)?;
        let (status, _s, _r, payload_len) = net_call(KNS1_OP_GET_NAME, id, 0, 0, &[])?;
        net_status_ok(status)?;
        if payload_len < 2 * KNS1_ADDR_LEN {
            return Err(Errno(crate::header::errno::EIO));
        }
        if address.is_null() || address_len.is_null() {
            return Ok(());
        }
        let message = unsafe { (&raw const NET_MESSAGE).as_ref().unwrap() };
        let base = KNS1_HEADER_LEN;
        let filled = sockaddr_in_fill(
            [
                message[base + 4],
                message[base + 5],
                message[base + 6],
                message[base + 7],
            ],
            le16(message, base + 2),
        );
        let cap = unsafe { (*address_len as usize).min(SOCKADDR_IN_LEN) };
        unsafe {
            core::ptr::copy_nonoverlapping(filled.as_ptr(), address.cast::<u8>(), cap);
            *address_len = SOCKADDR_IN_LEN as socklen_t;
        }
        Ok(())
    }

    /// SO_RCVTIMEO / SO_SNDTIMEO are real (stored and honored) and SO_ERROR reports the
    /// pending connect error; anything else refuses by name (ENOPROTOOPT).
    unsafe fn getsockopt(
        socket: c_int,
        level: c_int,
        option_name: c_int,
        option_value: *mut c_void,
        option_len: *mut socklen_t,
    ) -> Result<()> {
        let _use = fd_use(socket)?; // J980_r45_002
        use crate::header::errno::{EINPROGRESS, EINVAL, ENOPROTOOPT};
        use crate::header::sys_socket::constants::{
            SO_ERROR, SO_RCVTIMEO, SO_SNDTIMEO, SOL_SOCKET,
        };

        if matches!(fd_slot(socket), Some(FdSlot::LocalSocket(_))) {
            use crate::header::sys_socket::constants::SO_TYPE;
            if option_value.is_null() || option_len.is_null() { return Err(Errno(EINVAL)); }
            if level != SOL_SOCKET || !matches!(option_name, SO_ERROR | SO_TYPE) {
                return Err(Errno(ENOPROTOOPT));
            }
            let value: c_int = if option_name == SO_TYPE { 1 } else { 0 };
            let cap = unsafe { (*option_len as usize).min(core::mem::size_of::<c_int>()) };
            unsafe {
                core::ptr::copy_nonoverlapping((&raw const value).cast::<u8>(), option_value.cast::<u8>(), cap);
                *option_len = core::mem::size_of::<c_int>() as socklen_t;
            }
            return Ok(());
        }
        let (id, _kind, _flags, rcv_timeo, snd_timeo) = socket_info(socket)?;
        if option_value.is_null() || option_len.is_null() {
            return Err(Errno(EINVAL));
        }
        if level == SOL_SOCKET && (option_name == SO_RCVTIMEO || option_name == SO_SNDTIMEO) {
            let ms = if option_name == SO_RCVTIMEO {
                rcv_timeo
            } else {
                snd_timeo
            };
            let value = timeval {
                tv_sec: time_t::from(ms / 1000),
                // u32 arithmetic: u16 microsecond math wraps (300 * 1000 > 65535).
                tv_usec: (u32::from(ms % 1000) * 1000) as suseconds_t,
            };
            let cap = unsafe { (*option_len as usize).min(core::mem::size_of::<timeval>()) };
            unsafe {
                core::ptr::copy_nonoverlapping(
                    (&raw const value).cast::<u8>(),
                    option_value.cast::<u8>(),
                    cap,
                );
                *option_len = core::mem::size_of::<timeval>() as socklen_t;
            }
            return Ok(());
        }
        if level == SOL_SOCKET && option_name == SO_ERROR {
            // Zero when established, EINPROGRESS while the handshake runs, and the
            // session's own refusal otherwise: never a fake zero.
            let (status, _s, result, _l) = net_call(
                KNS1_OP_WAIT,
                id,
                u64::from(KNS1_WAIT_CONNECTED),
                0,
                &[],
            )?;
            let value: c_int = match status {
                0 if result & u64::from(KNS1_WAIT_CONNECTED) != 0 => 0,
                0 => EINPROGRESS,
                9 => crate::header::errno::ECONNREFUSED,
                other => net_status_errno(other).0,
            };
            let cap = unsafe { (*option_len as usize).min(core::mem::size_of::<c_int>()) };
            unsafe {
                core::ptr::copy_nonoverlapping(
                    (&raw const value).cast::<u8>(),
                    option_value.cast::<u8>(),
                    cap,
                );
                *option_len = core::mem::size_of::<c_int>() as socklen_t;
            }
            return Ok(());
        }
        Err(Errno(ENOPROTOOPT))
    }

    fn listen(socket: c_int, backlog: c_int) -> Result<()> {
        let _use = fd_use(socket)?; // J980_r45_002
        use crate::header::errno::EOPNOTSUPP;

        let (id, kind, _flags, _rcv, _snd) = socket_info(socket)?;
        if kind != SOCKET_KIND_TCP {
            return Err(Errno(EOPNOTSUPP));
        }
        let backlog = backlog.clamp(1, KNS1_LISTEN_BACKLOG_MAX as c_int) as u64;
        let (status, _reply_socket, _result, _len) =
            net_call(KNS1_OP_LISTEN, id, backlog, 0, &[])?;
        net_status_ok(status)
    }

    unsafe fn recvfrom(
        socket: c_int,
        buf: *mut c_void,
        len: size_t,
        flags: c_int,
        address: *mut sockaddr,
        address_len: *mut socklen_t,
    ) -> Result<usize> {
        let _use = fd_use(socket)?; // J980_r45_002
        use crate::header::errno::{EAGAIN, EFAULT, EIO};
        use crate::header::sys_socket::constants::MSG_DONTWAIT;

        if let Some(FdSlot::LocalSocket(handle)) = fd_slot(socket).map(|slot| *slot) {
            use crate::header::errno::{EOPNOTSUPP, EAGAIN};
            if flags & !MSG_DONTWAIT != 0 { return Err(Errno(EOPNOTSUPP)); }
            if len != 0 && buf.is_null() { return Err(Errno(EFAULT)); }
            if len == 0 { return Ok(0); }
            if !address.is_null() || !address_len.is_null() { return Err(Errno(EOPNOTSUPP)); }
            let bytes = unsafe { core::slice::from_raw_parts_mut(buf.cast::<u8>(), len) };
            let n = channel_read_posix(handle, bytes, fd_nonblock(socket) || flags & MSG_DONTWAIT != 0);
            return if n as u32 as i32 == KUMO_SHOULD_WAIT { Err(Errno(EAGAIN)) }
                else if n == u64::MAX { Err(Errno(EIO)) } else { Ok(n as usize) };
        }
        let info = socket_info(socket)?;
        if len != 0 && buf.is_null() {
            return Err(Errno(EFAULT));
        }
        if len == 0 {
            return Ok(0);
        }
        if info.1 == SOCKET_KIND_TCP {
            return stream_recv(
                info,
                flags & MSG_DONTWAIT != 0 || info.2 & FD_SOCK_NONBLOCK != 0,
                buf.cast::<u8>(),
                len,
                address,
                address_len,
            );
        }
        let id = info.0;
        let max = len.min(KNS1_UDP_PAYLOAD_MAX);
        let nonblock = flags & MSG_DONTWAIT != 0 || info.2 & FD_SOCK_NONBLOCK != 0;
        loop {
            let (status, _reply_socket, _result, payload_len) =
                net_call(KNS1_OP_RECV_FROM, id, max as u64, 0, &[])?;
            if status == 13 {
                if nonblock {
                    return Err(Errno(EAGAIN));
                }
                // The descriptor's SO_RCVTIMEO bounds the wait (0 blocks; expiry is
                // EAGAIN) — the same rule the stream path follows.
                wait_interest(id, KNS1_WAIT_READABLE, info.3)?;
                continue;
            }
            net_status_ok(status)?;
            if payload_len < KNS1_ADDR_LEN {
                return Err(Errno(EIO));
            }
            let message = unsafe { (&raw const NET_MESSAGE).as_ref().unwrap() };
            let payload = &message[KNS1_HEADER_LEN..KNS1_HEADER_LEN + payload_len];
            let data = &payload[KNS1_ADDR_LEN..];
            let take = data.len().min(max);
            unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), buf.cast::<u8>(), take) };
            if !address.is_null() && !address_len.is_null() {
                let filled = sockaddr_in_fill(
                    [payload[4], payload[5], payload[6], payload[7]],
                    le16(payload, 2),
                );
                let cap = unsafe { (*address_len as usize).min(SOCKADDR_IN_LEN) };
                unsafe {
                    core::ptr::copy_nonoverlapping(filled.as_ptr(), address.cast::<u8>(), cap);
                    *address_len = SOCKADDR_IN_LEN as socklen_t;
                }
            }
            return Ok(take);
        }
    }

    unsafe fn recvmsg(socket: c_int, msg: *mut msghdr, flags: c_int) -> Result<usize> {
        let _use = fd_use(socket)?; // J980_r45_002
        let _ = (socket, msg, flags);
        Err(unsupported())
    }

    unsafe fn sendmsg(socket: c_int, msg: *const msghdr, flags: c_int) -> Result<usize> {
        let _use = fd_use(socket)?; // J980_r45_002
        let _ = (socket, msg, flags);
        Err(unsupported())
    }

    unsafe fn sendto(
        socket: c_int,
        buf: *const c_void,
        len: size_t,
        flags: c_int,
        dest_addr: *const sockaddr,
        dest_len: socklen_t,
    ) -> Result<usize> {
        let _use = fd_use(socket)?; // J980_r45_002
        use crate::header::errno::{EDESTADDRREQ, EISCONN, EMSGSIZE, EFAULT};

        if let Some(FdSlot::LocalSocket(handle)) = fd_slot(socket).map(|slot| *slot) {
            use crate::header::{errno::EOPNOTSUPP, sys_socket::constants::{MSG_DONTWAIT, MSG_NOSIGNAL}};
            if flags & !(MSG_DONTWAIT | MSG_NOSIGNAL) != 0 { return Err(Errno(EOPNOTSUPP)); }
            if !dest_addr.is_null() && dest_len != 0 { return Err(Errno(EISCONN)); }
            if len != 0 && buf.is_null() { return Err(Errno(EFAULT)); }
            let bytes = if len == 0 { &[][..] } else { unsafe { core::slice::from_raw_parts(buf.cast::<u8>(), len) } };
            let nonblock = fd_nonblock(socket) || flags & MSG_DONTWAIT != 0;
            return local_send(handle, bytes, flags & MSG_NOSIGNAL != 0, nonblock);
        }
        let _ = flags;
        let info = socket_info(socket)?;
        if len != 0 && buf.is_null() {
            return Err(Errno(EFAULT));
        }
        if info.1 == SOCKET_KIND_TCP {
            if !dest_addr.is_null() && dest_len != 0 {
                return Err(Errno(EISCONN));
            }
            let data = if len == 0 {
                &[][..]
            } else {
                unsafe { core::slice::from_raw_parts(buf.cast::<u8>(), len) }
            };
            return stream_send(info, data);
        }
        if len > KNS1_UDP_PAYLOAD_MAX {
            return Err(Errno(EMSGSIZE));
        }
        if dest_addr.is_null() || dest_len == 0 {
            return Err(Errno(EDESTADDRREQ));
        }
        let (ip, port) = unsafe { sockaddr_in_parse(dest_addr, dest_len) }?;
        let data = if len == 0 {
            &[][..]
        } else {
            unsafe { core::slice::from_raw_parts(buf.cast::<u8>(), len) }
        };
        let mut payload = [0u8; KNS1_ADDR_LEN + KNS1_UDP_PAYLOAD_MAX];
        payload[0..2].copy_from_slice(&KNS1_FAMILY_IPV4.to_le_bytes());
        payload[2..4].copy_from_slice(&port.to_le_bytes());
        payload[4..8].copy_from_slice(&ip);
        payload[KNS1_ADDR_LEN..KNS1_ADDR_LEN + data.len()].copy_from_slice(data);
        let (status, _reply_socket, _result, _payload_len) =
            net_call(KNS1_OP_SEND_TO, info.0, 0, 0, &payload[..KNS1_ADDR_LEN + data.len()])?;
        net_status_ok(status)?;
        Ok(data.len())
    }

    unsafe fn setsockopt(
        socket: c_int,
        level: c_int,
        option_name: c_int,
        option_value: *const c_void,
        option_len: socklen_t,
    ) -> Result<()> {
        let _use = fd_use(socket)?; // J980_r45_002
        use crate::header::errno::{EINVAL, ENOPROTOOPT};
        use crate::header::sys_socket::constants::{
            SO_RCVTIMEO, SO_REUSEADDR, SO_SNDTIMEO, SOL_SOCKET,
        };

        let _ = socket_info(socket)?;
        if level == SOL_SOCKET && option_name == SO_REUSEADDR {
            // The stack releases the port when the socket closes, so binding a recently
            // closed port already succeeds: the reuse flag's guarantee is vacuous here.
            return Ok(());
        }
        if level == SOL_SOCKET && (option_name == SO_RCVTIMEO || option_name == SO_SNDTIMEO) {
            if option_value.is_null() || (option_len as usize) < core::mem::size_of::<timeval>() {
                return Err(Errno(EINVAL));
            }
            let value = unsafe { core::ptr::read_unaligned(option_value.cast::<timeval>()) };
            let secs = u32::try_from(value.tv_sec.max(0)).unwrap_or(u32::MAX);
            let usecs = u32::try_from(value.tv_usec.max(0)).unwrap_or(0);
            let ms = secs
                .saturating_mul(1000)
                .saturating_add(usecs / 1000)
                .min(u32::from(u16::MAX)) as u16;
            let slot = fd_slot(socket).ok_or(Errno(EINVAL))?;
            match slot {
                FdSlot::Socket {
                    rcv_timeo_ms,
                    snd_timeo_ms,
                    ..
                } => {
                    if option_name == SO_RCVTIMEO {
                        *rcv_timeo_ms = ms;
                    } else {
                        *snd_timeo_ms = ms;
                    }
                    Ok(())
                }
                _ => Err(Errno(EINVAL)),
            }
        } else {
            Err(Errno(ENOPROTOOPT))
        }
    }

    fn shutdown(socket: c_int, how: c_int) -> Result<()> {
        let _use = fd_use(socket)?; // J980_r45_002
        use crate::header::errno::{EINVAL, ENOTCONN};

        let (id, kind, _flags, _rcv, _snd) = socket_info(socket)?;
        if kind != SOCKET_KIND_TCP {
            return Err(Errno(ENOTCONN));
        }
        // POSIX how: 0 = SHUT_RD, 1 = SHUT_WR, 2 = SHUT_RDWR; KNS1 bits: 1 read, 2 write.
        let bits = match how {
            0 => 1u64,
            1 => 2u64,
            2 => 3u64,
            _ => return Err(Errno(EINVAL)),
        };
        let (status, _reply_socket, _result, _len) =
            net_call(KNS1_OP_SHUTDOWN, id, bits, 0, &[])?;
        net_status_ok(status)
    }

    unsafe fn socket(domain: c_int, kind: c_int, protocol: c_int) -> Result<c_int> {
        use crate::header::errno::{EAFNOSUPPORT, EMFILE, EPROTONOSUPPORT};
        use crate::header::sys_socket::constants::{
            AF_INET, SOCK_CLOEXEC, SOCK_DGRAM, SOCK_NONBLOCK, SOCK_STREAM,
        };

        if domain != AF_INET {
            return Err(Errno(EAFNOSUPPORT));
        }
        let nonblock = kind & SOCK_NONBLOCK != 0;
        let base = kind & !(SOCK_NONBLOCK | SOCK_CLOEXEC);
        let (kns1_kind, fd_kind, proto) = if base == SOCK_DGRAM {
            (KNS1_SOCKET_UDP, SOCKET_KIND_UDP, KNS1_IPPROTO_UDP)
        } else if base == SOCK_STREAM {
            (KNS1_SOCKET_TCP, SOCKET_KIND_TCP, KNS1_IPPROTO_TCP)
        } else {
            return Err(Errno(EPROTONOSUPPORT));
        };
        if protocol != 0 && protocol != proto {
            return Err(Errno(EPROTONOSUPPORT));
        }
        let (status, id, _result, _len) = net_call(KNS1_OP_SOCKET, 0, kns1_kind, 0, &[])?;
        net_status_ok(status)?;
        let Some(fildes) = fd_alloc() else {
            let _ = net_call(KNS1_OP_CLOSE, id, 0, 0, &[]);
            return Err(Errno(EMFILE));
        };
        let socket = FdSlot::Socket {
            id,
            kind: fd_kind,
            flags: if nonblock { FD_SOCK_NONBLOCK } else { 0 },
            rcv_timeo_ms: 0,
            snd_timeo_ms: 0,
        };
        Ok(fildes.install(socket, 0))
    }

    fn socketpair(domain: c_int, kind: c_int, protocol: c_int, sv: &mut [c_int; 2]) -> Result<()> {
        use crate::header::{errno::{EAFNOSUPPORT, EPROTONOSUPPORT, EMFILE},
            sys_socket::constants::{AF_UNIX, SOCK_STREAM, SOCK_NONBLOCK, SOCK_CLOEXEC}};
        if domain != AF_UNIX { return Err(Errno(EAFNOSUPPORT)); }
        if protocol != 0 || kind & !(SOCK_NONBLOCK | SOCK_CLOEXEC) != SOCK_STREAM {
            return Err(Errno(EPROTONOSUPPORT));
        }
        let (first, second) = channel_pair().ok_or(Errno(EMFILE))?;
        let (Some(a), Some(b)) = (fd_alloc_from(0), fd_alloc_from(0)) else {
            close_handle(first); close_handle(second); return Err(Errno(EMFILE));
        };
        let end_flags = fd_flags(kind & SOCK_NONBLOCK != 0, kind & SOCK_CLOEXEC != 0, false);
        *sv = [a.install(FdSlot::LocalSocket(first), end_flags), b.install(FdSlot::LocalSocket(second), end_flags)];
        Ok(())
    }
}
