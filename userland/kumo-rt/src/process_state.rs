//J974_r41_001
//J975_r42_001
//J976_r43_001
//J980_r45_001
//J980_r45_002
//J995_r62_001
//! The process context owner. Compiled into native libc, or directly into bare runtime apps.
//!
//! This file, process_path.rs, process_record.rs, process_signal.rs, process_child.rs,
//! process_fd.rs and process_mounts.rs are
//! staged verbatim by relibc-check.sh. A kumo-target kumo-rt consumer imports the versioned C
//! entry points instead of compiling a second owner.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[path = "process_path.rs"]
mod path;
pub use path::{normalize_path, CWD_CAPACITY};

#[path = "process_record.rs"]
// The PAL uses the full codec surface; bare owners only need decode/apply.
#[allow(dead_code)]
mod record;
#[allow(unused_imports)]
pub use record::{
    decode_process_record, encode_process_record, take_process_record, InitialSignals,
    PROCESS_RECORD_BYTES, STARTUP_TAG_PROC,
};

/// NR1d: descriptor numbers and flags.
#[path = "process_fd.rs"]
#[allow(dead_code)]
pub mod fd;

/// PLAN/032 N1: which session serves which path.
#[path = "process_mounts.rs"]
#[allow(dead_code)]
pub mod mounts;

/// NR1c: the child registry and wait-status encoding.
#[path = "process_child.rs"]
#[allow(dead_code)]
pub mod child;
/// NR1c: process-wide signal state (dispositions, pending set, gating and initial masks).
#[path = "process_signal.rs"]
#[allow(dead_code)]
pub mod signal;

struct WorkingDirectory {
    bytes: [u8; CWD_CAPACITY],
    len: usize,
}

struct ProcessContext {
    pid: AtomicU64,
    parent: AtomicU64,
    cwd_lock: AtomicBool,
    cwd: UnsafeCell<WorkingDirectory>,
}

// SAFETY: identity is atomic; all accesses to cwd are serialized by cwd_lock. No borrowed
// reference escapes a lock. No allocator, service RPC or application callback runs under it.
unsafe impl Sync for ProcessContext {}

struct CwdGuard<'a>(&'a ProcessContext);

impl Drop for CwdGuard<'_> {
    fn drop(&mut self) {
        self.0.cwd_lock.store(false, Ordering::Release);
    }
}

impl ProcessContext {
    const fn new() -> Self {
        Self {
            pid: AtomicU64::new(0),
            parent: AtomicU64::new(0),
            cwd_lock: AtomicBool::new(false),
            cwd: UnsafeCell::new(WorkingDirectory {
                bytes: [0; CWD_CAPACITY],
                len: 0,
            }),
        }
    }

    fn with_cwd<T>(&self, operation: impl FnOnce(&mut WorkingDirectory) -> T) -> T {
        while self
            .cwd_lock
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        let _guard = CwdGuard(self);
        // SAFETY: this guard holds the only mutable access until operation returns.
        operation(unsafe { &mut *self.cwd.get() })
    }

    fn id(&self, observed: u64) -> u64 {
        let cached = self.pid.load(Ordering::Acquire);
        if cached != 0 || observed == 0 {
            return cached;
        }
        // Preserve the existing native pid_t contract. Overflow handling remains a named
        // parity gap; migrating ownership does not silently change process identities.
        let candidate = if observed <= i32::MAX as u64 {
            observed
        } else {
            1
        };
        match self
            .pid
            .compare_exchange(0, candidate, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => candidate,
            Err(current) => current,
        }
    }

    fn copy_cwd(&self, out: &mut [u8]) -> isize {
        self.with_cwd(|cwd| {
            if cwd.len == 0 {
                return path::UNINITIALIZED;
            }
            if out.len() < cwd.len {
                return path::BUFFER_TOO_SMALL;
            }
            out[..cwd.len].copy_from_slice(&cwd.bytes[..cwd.len]);
            cwd.len as isize
        })
    }

    fn set_cwd(&self, path: &[u8], only_if_unset: bool) -> isize {
        if path.first() != Some(&b'/') || path.contains(&0) {
            return path::INVALID_PATH;
        }
        let mut normalized = [0; CWD_CAPACITY];
        let Some(len) = normalize_path(b"/", path, &mut normalized) else {
            return path::INVALID_PATH;
        };
        self.with_cwd(|cwd| {
            if !only_if_unset || cwd.len == 0 {
                cwd.bytes[..len].copy_from_slice(&normalized[..len]);
                cwd.len = len;
            }
        });
        0
    }

    fn apply_record(&self, wire: &[u8]) -> Option<InitialSignals> {
        let record = decode_process_record(wire)?;
        let mut normalized = [0; CWD_CAPACITY];
        let len = normalize_path(b"/", record.cwd, &mut normalized)?;
        // Validate before publishing any state. Startup runs before application threads;
        // the cwd lock also preserves the existing reader/writer memory-safety contract.
        self.with_cwd(|cwd| {
            cwd.bytes[..len].copy_from_slice(&normalized[..len]);
            cwd.len = len;
            self.parent.store(record.parent, Ordering::Release);
        });
        Some(record.signals)
    }
}

static CONTEXT: ProcessContext = ProcessContext::new();

/// Decode and commit a complete process record; invalid input changes no state/output.
///
/// # Safety
/// wire denotes len readable bytes; signals denotes two writable, aligned u64s.
/// Both ranges must be valid for this call and disjoint.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __kumo_rt_process_record_apply_v1(
    wire: *const u8,
    len: usize,
    signals: *mut u64,
) -> isize {
    if len != PROCESS_RECORD_BYTES || wire.is_null() || signals.is_null() {
        return record::INVALID_RECORD;
    }
    // SAFETY: the caller supplies the readable range required above.
    let wire = unsafe { core::slice::from_raw_parts(wire, len) };
    let Some(initial) = CONTEXT.apply_record(wire) else {
        return record::INVALID_RECORD;
    };
    // SAFETY: the caller supplies two aligned, exclusively writable words.
    unsafe {
        signals.write(initial.mask);
        signals.add(1).write(initial.ignored);
    }
    0
}

/// Query the cached POSIX pid, or initialize it from a nonzero process koid. Zero only queries.
#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_process_id_v1(observed: u64) -> u64 {
    CONTEXT.id(observed)
}

#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_parent_id_v1() -> u64 {
    CONTEXT.parent.load(Ordering::Acquire).max(1)
}

/// Install a parent identity from the already-authorized startup record.
#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_set_parent_id_v1(parent: u64) {
    CONTEXT.parent.store(parent, Ordering::Release);
}

/// Copy cwd bytes without a trailing NUL. Negative results are the internal v1 error codes.
///
/// # Safety
/// A nonempty output must denote a writable, exclusively borrowed range of len bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __kumo_rt_cwd_copy_v1(out: *mut u8, len: usize) -> isize {
    if len > isize::MAX as usize || (len != 0 && out.is_null()) {
        return path::INVALID_PATH;
    }
    let out = if len == 0 {
        &mut []
    } else {
        // SAFETY: the caller supplies the writable range required above.
        unsafe { core::slice::from_raw_parts_mut(out, len) }
    };
    CONTEXT.copy_cwd(out)
}

/// Commit validated namespace state; this does not perform chdir's filesystem lookup.
///
/// # Safety
/// A nonempty input must denote a readable range of len bytes for the call's duration.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __kumo_rt_cwd_set_v1(
    path: *const u8,
    len: usize,
    only_if_unset: u32,
) -> isize {
    if len > isize::MAX as usize || (len != 0 && path.is_null()) {
        return path::INVALID_PATH;
    }
    let path = if len == 0 {
        &[]
    } else {
        // SAFETY: the caller supplies the readable range required above.
        unsafe { core::slice::from_raw_parts(path, len) }
    };
    CONTEXT.set_cwd(path, only_if_unset != 0)
}

static SIGNALS: signal::SignalState = signal::SignalState::new();
static CHILDREN: child::ChildTable = child::ChildTable::new();

/// Query and/or replace `sig`'s action. `new` and `old` may each be null. SIGKILL and
/// SIGSTOP can be queried but not changed. Returns 0 or `INVALID_SIGNAL`; on error nothing
/// is changed or written.
///
/// # Safety
/// A non-null `new` must be readable and a non-null `old` writable, each one aligned
/// `SignalAction`, valid for this call; they may not overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __kumo_rt_signal_action_v1(
    sig: u32,
    new: *const signal::SignalAction,
    old: *mut signal::SignalAction,
) -> isize {
    let previous = if new.is_null() {
        SIGNALS.action(sig)
    } else {
        // SAFETY: the caller supplies a readable action.
        SIGNALS.set_action(sig, unsafe { new.read() })
    };
    let Some(previous) = previous else {
        return signal::INVALID_SIGNAL;
    };
    if !old.is_null() {
        // SAFETY: the caller supplies a writable action.
        unsafe { old.write(previous) };
    }
    0
}

/// The action to run for one delivery of `sig`. A one-shot handler is reset in the same step.
///
/// # Safety
/// `out` must be a writable, aligned `SignalAction` for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __kumo_rt_signal_deliverable_v1(
    sig: u32,
    out: *mut signal::SignalAction,
) -> isize {
    if out.is_null() {
        return signal::INVALID_SIGNAL;
    }
    match SIGNALS.take_for_delivery(sig) {
        Some(action) => {
            // SAFETY: the caller supplies a writable action.
            unsafe { out.write(action) };
            0
        }
        None => signal::INVALID_SIGNAL,
    }
}

/// Write the (caught, ignored) disposition sets to `out[0]` and `out[1]`.
///
/// # Safety
/// `out` must denote two writable, aligned u64s for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __kumo_rt_signal_dispositions_v1(out: *mut u64) -> isize {
    if out.is_null() {
        return signal::INVALID_SIGNAL;
    }
    let (caught, ignored) = SIGNALS.dispositions();
    // SAFETY: the caller supplies two writable words.
    unsafe {
        out.write(caught);
        out.add(1).write(ignored);
    }
    0
}

/// Commit the launch record's initial mask and ignored set; returns the committed mask.
#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_signal_startup_v1(mask: u64, ignored: u64) -> u64 {
    SIGNALS.startup(mask, ignored)
}

/// `MASK_INITIAL` and `MASK_ACTIVE` query; `MASK_SET_ACTIVE` replaces the gating mask and
/// returns the previous one. An unknown operation changes nothing and returns u64::MAX.
#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_signal_mask_v1(op: u32, value: u64) -> u64 {
    match op {
        signal::MASK_INITIAL => SIGNALS.initial_mask(),
        signal::MASK_ACTIVE => SIGNALS.active_mask(),
        signal::MASK_SET_ACTIVE => SIGNALS.set_active_mask(value),
        _ => u64::MAX,
    }
}

/// `PENDING_QUERY` returns the pending set; `PENDING_RAISE` adds `bits` and returns the new
/// set; `PENDING_TAKE_READY` removes and returns the pending signals the gating mask allows.
/// An unknown operation changes nothing and returns 0.
#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_signal_pending_v1(op: u32, bits: u64) -> u64 {
    match op {
        signal::PENDING_QUERY => SIGNALS.pending(),
        signal::PENDING_RAISE => SIGNALS.raise(bits),
        signal::PENDING_TAKE_READY => SIGNALS.take_ready(),
        _ => 0,
    }
}

/// Record a launched child that retains `process` (and `signal`, or 0). Returns its pid or a
/// negative v1 code. The handles stay the caller's to close until the child is reaped.
#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_child_register_v1(
    koid: u64,
    process: u64,
    signal: u64,
    caught: u64,
    ignored: u64,
) -> isize {
    CHILDREN.register(koid, process, signal, caught, ignored)
}

/// Record the kernel's reap report for `koid`. Returns 1 if it was a live child of ours.
#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_child_exited_v1(koid: u64, code: u64) -> isize {
    CHILDREN.exited(koid, code)
}

/// Wait selection; see `ChildTable::reap`. On `REAPED` the caller owns and must close the
/// handles in `out`.
///
/// # Safety
/// `out` must be a writable, aligned `ChildView` for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __kumo_rt_child_reap_v1(pid: i64, out: *mut child::ChildView) -> isize {
    if out.is_null() {
        return child::CHILD_INVALID;
    }
    let mut view = child::ChildView::default();
    let result = CHILDREN.reap(pid, &mut view);
    // SAFETY: the caller supplies a writable view.
    unsafe { out.write(view) };
    result
}

/// Describe one recorded child. Its handles stay owned by the registry.
///
/// # Safety
/// `out` must be a writable, aligned `ChildView` for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __kumo_rt_child_view_v1(pid: i64, out: *mut child::ChildView) -> isize {
    if out.is_null() {
        return child::CHILD_INVALID;
    }
    let mut view = child::ChildView::default();
    let result = CHILDREN.view(pid, &mut view);
    if result == 0 {
        // SAFETY: the caller supplies a writable view.
        unsafe { out.write(view) };
    }
    result
}

#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_child_set_dispositions_v1(
    pid: i64,
    caught: u64,
    ignored: u64,
) -> isize {
    CHILDREN.set_dispositions(pid, caught, ignored)
}

/// Iterate live children; see `ChildTable::live_at`.
///
/// # Safety
/// `out` must be a writable, aligned `ChildView` for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __kumo_rt_child_live_v1(
    cursor: usize,
    out: *mut child::ChildView,
) -> isize {
    if out.is_null() {
        return child::CHILD_INVALID;
    }
    let mut view = child::ChildView::default();
    let result = CHILDREN.live_at(cursor, &mut view);
    if result > 0 {
        // SAFETY: the caller supplies a writable view.
        unsafe { out.write(view) };
    }
    result
}

static FDS: fd::FdTable = fd::FdTable::new();

/// Claim the lowest free descriptor at or above `min`; see `FdTable::reserve`.
#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_fd_reserve_v1(min: i32) -> isize {
    FDS.reserve(min)
}

/// Claim exactly `fd` if it is free.
#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_fd_reserve_exact_v1(fd: i32) -> isize {
    FDS.reserve_exact(fd)
}

/// Publish a reserved descriptor as open with `flags`.
#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_fd_commit_v1(fd: i32, flags: u32) -> isize {
    FDS.commit(fd, flags)
}

/// Free a reserved or open descriptor; returns its former word.
#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_fd_release_v1(fd: i32) -> isize {
    FDS.release(fd)
}

/// A descriptor's state and flags.
#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_fd_word_v1(fd: i32) -> isize {
    FDS.word(fd)
}

/// Replace the `mask` flag bits of an open descriptor; returns its former word.
#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_fd_set_flags_v1(fd: i32, mask: u32, value: u32) -> isize {
    FDS.set_flags(fd, mask, value)
}

/// Pin an open descriptor for one operation; see `FdTable::enter`.
#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_fd_enter_v1(fd: i32) -> isize {
    FDS.enter(fd)
}

/// Unpin; `FD_LAST` means the caller now tears a closing descriptor down.
#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_fd_leave_v1(fd: i32) -> isize {
    FDS.leave(fd)
}

/// Mark an open descriptor closing; `FD_LAST` means nothing is in flight.
#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_fd_close_begin_v1(fd: i32) -> isize {
    FDS.close_begin(fd)
}

/// Take an idle open descriptor back to reserved, keeping its number.
#[unsafe(no_mangle)]
pub extern "C" fn __kumo_rt_fd_claim_idle_v1(fd: i32) -> isize {
    FDS.claim_idle(fd)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn startup_record_validation_precedes_parent_and_cwd_publication() {
        let context = ProcessContext::new();
        assert_eq!(context.id(42), 42);
        let mut wire = [0; PROCESS_RECORD_BYTES];
        let signals = InitialSignals {
            mask: 0x1234,
            ignored: 0x5678,
        };
        encode_process_record(123, b"/launch/./dir/..", signals, &mut wire).unwrap();
        assert_eq!(context.apply_record(&wire), Some(signals));
        assert_eq!(context.parent.load(Ordering::Acquire), 123);
        let mut cwd = [0; CWD_CAPACITY];
        let len = context.copy_cwd(&mut cwd) as usize;
        assert_eq!(&cwd[..len], b"/launch");
        wire[..8].copy_from_slice(&999_u64.to_le_bytes());
        wire[8] = b'x';
        assert_eq!(context.apply_record(&wire), None);
        assert_eq!(context.parent.load(Ordering::Acquire), 123);
        let len = context.copy_cwd(&mut cwd) as usize;
        assert_eq!(&cwd[..len], b"/launch");
        assert_eq!(context.id(77), 42);
    }

    #[test]
    fn lazy_seed_cannot_overwrite_a_committed_directory() {
        let state = ProcessContext::new();
        assert_eq!(state.copy_cwd(&mut [0; 8]), path::UNINITIALIZED);
        assert_eq!(state.set_cwd(b"/new/./place/..", false), 0);
        assert_eq!(state.set_cwd(b"/old-environment", true), 0);
        let mut out = [0; 32];
        let len = state.copy_cwd(&mut out) as usize;
        assert_eq!(&out[..len], b"/new");
    }

    #[test]
    fn failed_updates_and_short_reads_do_not_modify_state_or_output() {
        let state = ProcessContext::new();
        assert_eq!(state.set_cwd(b"/kept", false), 0);
        for path in [&b"relative"[..], b"/bad\0path", &[b'/'; 0]] {
            assert_eq!(state.set_cwd(path, false), path::INVALID_PATH);
        }
        let long = [b'x'; CWD_CAPACITY + 1];
        let mut absolute = std::vec![b'/'];
        absolute.extend_from_slice(&long);
        assert_eq!(state.set_cwd(&absolute, false), path::INVALID_PATH);
        let mut short = [b'!'; 2];
        assert_eq!(state.copy_cwd(&mut short), path::BUFFER_TOO_SMALL);
        assert_eq!(short, [b'!'; 2]);
        let mut out = [0; CWD_CAPACITY];
        let len = state.copy_cwd(&mut out) as usize;
        assert_eq!(&out[..len], b"/kept");
    }

    #[test]
    fn concurrent_readers_never_observe_a_torn_directory() {
        let state = Arc::new(ProcessContext::new());
        state.set_cwd(b"/one", false);
        let threads: std::vec::Vec<_> = (0..6)
            .map(|index| {
                let state = state.clone();
                thread::spawn(move || {
                    for _ in 0..1000 {
                        if index % 2 == 0 {
                            state.set_cwd(b"/a/considerably/longer/path", false);
                            state.set_cwd(b"/one", false);
                        } else {
                            state.set_cwd(b"/stale", true);
                            let mut out = [0; CWD_CAPACITY];
                            let len = state.copy_cwd(&mut out) as usize;
                            assert!(matches!(
                                &out[..len],
                                b"/one" | b"/a/considerably/longer/path"
                            ));
                        }
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
    }

    #[test]
    fn identity_queries_do_not_initialize_and_initialization_is_stable() {
        let state = ProcessContext::new();
        assert_eq!(state.id(0), 0);
        assert_eq!(state.id(42), 42);
        assert_eq!(state.id(99), 42);
        assert_eq!(state.id(0), 42);
        assert_eq!(ProcessContext::new().id(u64::MAX), 1);
    }

    #[test]
    fn normalization_clamps_at_root_and_handles_capacity_boundaries() {
        let mut out = [0; 12];
        let len = normalize_path(b"/base/dir", b"../../../../x//./y", &mut out).unwrap();
        assert_eq!(&out[..len], b"/x/y");
        let len = normalize_path(b"/ignored", b"/a/../", &mut out).unwrap();
        assert_eq!(&out[..len], b"/");
        assert_eq!(normalize_path(b"/", b"/", &mut []), None);
        assert_eq!(normalize_path(b"/", b"/abc", &mut [0; 4]), Some(4));
        assert_eq!(normalize_path(b"/", b"/abc", &mut [0; 3]), None);
    }
}
