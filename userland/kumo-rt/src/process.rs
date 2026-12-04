//J974_r41_001
//J975_r42_001
//J976_r43_001
//J980_r45_001
//J980_r45_002
//! Shared native process context (PLAN/030 NR1a).
//!
//! KUMO-target consumers import the owner compiled into libc. Bare runtime programs own
//! the same implementation directly. There is no second CWD/PID cache in a Rust std client.
//! These state operations grant no filesystem access and do not implement fork or exec.

#![cfg_attr(not(target_os = "kumo"), allow(unused_unsafe))]

#[path = "process_path.rs"]
mod path;
pub use path::{normalize_path, CWD_CAPACITY};

#[path = "process_record.rs"]
mod record;
pub use record::{
    decode_process_record, encode_process_record, InitialSignals, PROCESS_RECORD_BYTES,
    STARTUP_TAG_PROC,
};

#[cfg(not(target_os = "kumo"))]
#[path = "process_state.rs"]
mod owner;

// J976_r43_001: one definition of the shared signal/child types. A bare program takes the
// owner's own modules; a kumo-target client compiles only their types and imports the owner.
#[cfg(not(target_os = "kumo"))]
use owner::{child, fd, signal};
#[cfg(target_os = "kumo")]
#[path = "process_child.rs"]
#[allow(dead_code)]
mod child;
#[cfg(target_os = "kumo")]
#[path = "process_fd.rs"]
#[allow(dead_code)]
mod fd;
#[cfg(target_os = "kumo")]
#[path = "process_signal.rs"]
#[allow(dead_code)]
mod signal;
pub use child::{wait_status, ChildView, MAX_CHILDREN, SIGNALED_EXIT};
pub use fd::{FD_SLOTS, FLAG_CLOEXEC, FLAG_NONBLOCK, FLAG_PIPE};
pub use signal::{bit as signal_bit, SignalAction, SA_RESETHAND, SIG_DFL, SIG_IGN};

mod abi {
    #[cfg(not(target_os = "kumo"))]
    pub use super::owner::{
        __kumo_rt_child_exited_v1, __kumo_rt_child_live_v1, __kumo_rt_child_reap_v1,
        __kumo_rt_child_register_v1, __kumo_rt_child_set_dispositions_v1, __kumo_rt_child_view_v1,
        __kumo_rt_cwd_copy_v1, __kumo_rt_cwd_set_v1, __kumo_rt_fd_claim_idle_v1,
        __kumo_rt_fd_close_begin_v1, __kumo_rt_fd_commit_v1, __kumo_rt_fd_enter_v1,
        __kumo_rt_fd_leave_v1, __kumo_rt_fd_release_v1, __kumo_rt_fd_reserve_exact_v1,
        __kumo_rt_fd_reserve_v1, __kumo_rt_fd_set_flags_v1, __kumo_rt_fd_word_v1,
        __kumo_rt_parent_id_v1, __kumo_rt_process_id_v1, __kumo_rt_process_record_apply_v1,
        __kumo_rt_set_parent_id_v1, __kumo_rt_signal_action_v1, __kumo_rt_signal_deliverable_v1,
        __kumo_rt_signal_dispositions_v1, __kumo_rt_signal_mask_v1, __kumo_rt_signal_pending_v1,
        __kumo_rt_signal_startup_v1,
    };

    #[cfg(target_os = "kumo")]
    use super::{child::ChildView, signal::SignalAction};

    #[cfg(target_os = "kumo")]
    unsafe extern "C" {
        pub fn __kumo_rt_process_id_v1(observed: u64) -> u64;
        pub fn __kumo_rt_parent_id_v1() -> u64;
        pub fn __kumo_rt_set_parent_id_v1(parent: u64);
        pub fn __kumo_rt_cwd_copy_v1(out: *mut u8, len: usize) -> isize;
        pub fn __kumo_rt_cwd_set_v1(path: *const u8, len: usize, only_if_unset: u32) -> isize;
        pub fn __kumo_rt_process_record_apply_v1(
            wire: *const u8,
            len: usize,
            signals: *mut u64,
        ) -> isize;
        pub fn __kumo_rt_signal_action_v1(
            sig: u32,
            new: *const SignalAction,
            old: *mut SignalAction,
        ) -> isize;
        pub fn __kumo_rt_signal_deliverable_v1(sig: u32, out: *mut SignalAction) -> isize;
        pub fn __kumo_rt_signal_dispositions_v1(out: *mut u64) -> isize;
        pub fn __kumo_rt_signal_startup_v1(mask: u64, ignored: u64) -> u64;
        pub fn __kumo_rt_signal_mask_v1(op: u32, value: u64) -> u64;
        pub fn __kumo_rt_signal_pending_v1(op: u32, bits: u64) -> u64;
        pub fn __kumo_rt_child_register_v1(
            koid: u64,
            process: u64,
            signal: u64,
            caught: u64,
            ignored: u64,
        ) -> isize;
        pub fn __kumo_rt_child_exited_v1(koid: u64, code: u64) -> isize;
        pub fn __kumo_rt_child_reap_v1(pid: i64, out: *mut ChildView) -> isize;
        pub fn __kumo_rt_child_view_v1(pid: i64, out: *mut ChildView) -> isize;
        pub fn __kumo_rt_child_set_dispositions_v1(pid: i64, caught: u64, ignored: u64) -> isize;
        pub fn __kumo_rt_child_live_v1(cursor: usize, out: *mut ChildView) -> isize;
        pub fn __kumo_rt_fd_reserve_v1(min: i32) -> isize;
        pub fn __kumo_rt_fd_reserve_exact_v1(fd: i32) -> isize;
        pub fn __kumo_rt_fd_commit_v1(fd: i32, flags: u32) -> isize;
        pub fn __kumo_rt_fd_release_v1(fd: i32) -> isize;
        pub fn __kumo_rt_fd_word_v1(fd: i32) -> isize;
        pub fn __kumo_rt_fd_set_flags_v1(fd: i32, mask: u32, value: u32) -> isize;
        pub fn __kumo_rt_fd_enter_v1(fd: i32) -> isize;
        pub fn __kumo_rt_fd_leave_v1(fd: i32) -> isize;
        pub fn __kumo_rt_fd_close_begin_v1(fd: i32) -> isize;
        pub fn __kumo_rt_fd_claim_idle_v1(fd: i32) -> isize;
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContextError {
    Uninitialized,
    BufferTooSmall,
    InvalidPath,
    InvalidRecord,
}

fn result(code: isize) -> Result<usize, ContextError> {
    match code {
        path::UNINITIALIZED => Err(ContextError::Uninitialized),
        path::BUFFER_TOO_SMALL => Err(ContextError::BufferTooSmall),
        path::INVALID_PATH => Err(ContextError::InvalidPath),
        record::INVALID_RECORD => Err(ContextError::InvalidRecord),
        len if len >= 0 => Ok(len as usize),
        _ => Err(ContextError::InvalidPath),
    }
}

/// Install metadata from an authorized launch record. This grants no capabilities.
pub fn apply_process_record(wire: &[u8]) -> Result<InitialSignals, ContextError> {
    let mut signals = [0; 2];
    // SAFETY: readable wire and a disjoint, exclusively borrowed two-word output.
    result(unsafe {
        abi::__kumo_rt_process_record_apply_v1(wire.as_ptr(), wire.len(), signals.as_mut_ptr())
    })?;
    Ok(InitialSignals {
        mask: signals[0],
        ignored: signals[1],
    })
}

/// Consume a process-record VMO, closing it even if reading/validation fails.
pub fn take_startup_record(vmo: kumo_abi::Handle) -> Result<InitialSignals, ContextError> {
    let wire = record::take_process_record(
        vmo,
        |vmo, offset, out| crate::sys::vmo_read(vmo, offset, out.as_mut_ptr(), out.len()) == 0,
        |vmo| {
            let _ = crate::sys::handle_close(vmo);
        },
    )
    .ok_or(ContextError::InvalidRecord)?;
    apply_process_record(&wire)
}

/// The cached native POSIX identity, initialized from the caller's process koid.
pub fn id() -> u32 {
    // SAFETY: the scalar-only v1 entry points have no pointer preconditions.
    let cached = unsafe { abi::__kumo_rt_process_id_v1(0) };
    if cached != 0 {
        return cached as u32;
    }
    let observed = crate::sys::process_self_koid().max(1);
    unsafe { abi::__kumo_rt_process_id_v1(observed) as u32 }
}

pub fn parent_id() -> u32 {
    // SAFETY: scalar-only query.
    unsafe { abi::__kumo_rt_parent_id_v1() as u32 }
}

/// Install the parent identity carried by the launcher's authorized process record.
pub fn set_parent_id(parent: u64) {
    // SAFETY: scalar-only state update; this confers no process handle or signal authority.
    unsafe { abi::__kumo_rt_set_parent_id_v1(parent) }
}

/// Copy cwd bytes without a trailing NUL. The caller owns the output buffer.
pub fn copy_working_directory(out: &mut [u8]) -> Result<usize, ContextError> {
    // SAFETY: out is an exclusively borrowed writable slice for this call.
    result(unsafe { abi::__kumo_rt_cwd_copy_v1(out.as_mut_ptr(), out.len()) })
}

/// Commit absolute cwd state after the caller's filesystem lookup/validation succeeds.
/// This metadata operation does not perform an OS chdir or change filesystem authority.
pub fn set_working_directory_state(path: &[u8]) -> Result<(), ContextError> {
    // SAFETY: path is a readable borrowed slice for this call.
    result(unsafe { abi::__kumo_rt_cwd_set_v1(path.as_ptr(), path.len(), 0) }).map(|_| ())
}

/// Lazy initialization, which never overwrites a concurrently committed cwd.
pub fn seed_working_directory_state(path: &[u8]) -> Result<(), ContextError> {
    // SAFETY: path is a readable borrowed slice for this call.
    result(unsafe { abi::__kumo_rt_cwd_set_v1(path.as_ptr(), path.len(), 1) }).map(|_| ())
}

// ---- NR1c: process-wide signal state ------------------------------------------------------

/// `sig`'s current action, or `None` for a signal number outside 1..=64.
pub fn signal_action(sig: u32) -> Option<SignalAction> {
    let mut old = SignalAction::default();
    // SAFETY: a null new action queries; old is an exclusively borrowed action.
    (unsafe { abi::__kumo_rt_signal_action_v1(sig, core::ptr::null(), &mut old) } == 0)
        .then_some(old)
}

/// Replace `sig`'s action, returning the previous one. `None` (and no change) for an invalid
/// signal, SIGKILL or SIGSTOP. Installing a handler here arranges no delivery by itself:
/// delivery is the adapter's (libc's handler thread and fault entry).
pub fn set_signal_action(sig: u32, action: SignalAction) -> Option<SignalAction> {
    let mut old = SignalAction::default();
    // SAFETY: both actions are borrowed for this call and disjoint.
    (unsafe { abi::__kumo_rt_signal_action_v1(sig, &action, &mut old) } == 0).then_some(old)
}

/// The action to run for one delivery of `sig`; a one-shot handler is reset in the same step.
pub fn take_signal_for_delivery(sig: u32) -> Option<SignalAction> {
    let mut out = SignalAction::default();
    // SAFETY: out is an exclusively borrowed action.
    (unsafe { abi::__kumo_rt_signal_deliverable_v1(sig, &mut out) } == 0).then_some(out)
}

/// The (caught, ignored) signal sets, bit `sig - 1`.
pub fn signal_dispositions() -> (u64, u64) {
    let mut out = [0; 2];
    // SAFETY: out is two exclusively borrowed words.
    unsafe { abi::__kumo_rt_signal_dispositions_v1(out.as_mut_ptr()) };
    (out[0], out[1])
}

/// Commit a launch record's signal metadata as this process's initial state. Startup does
/// this; returns the committed mask (SIGKILL/SIGSTOP removed).
pub fn commit_startup_signals(initial: InitialSignals) -> u64 {
    // SAFETY: scalar-only state update.
    unsafe { abi::__kumo_rt_signal_startup_v1(initial.mask, initial.ignored) }
}

pub fn initial_signal_mask() -> u64 {
    // SAFETY: scalar-only query.
    unsafe { abi::__kumo_rt_signal_mask_v1(signal::MASK_INITIAL, 0) }
}

/// The mask that gates process-directed delivery (the initial thread's mask).
pub fn active_signal_mask() -> u64 {
    // SAFETY: scalar-only query.
    unsafe { abi::__kumo_rt_signal_mask_v1(signal::MASK_ACTIVE, 0) }
}

/// Replace the gating mask, returning the previous one. This does not deliver anything that
/// became unblocked: take [`take_ready_signals`] afterwards.
pub fn set_active_signal_mask(mask: u64) -> u64 {
    // SAFETY: scalar-only state update.
    unsafe { abi::__kumo_rt_signal_mask_v1(signal::MASK_SET_ACTIVE, mask) }
}

pub fn pending_signals() -> u64 {
    // SAFETY: scalar-only query.
    unsafe { abi::__kumo_rt_signal_pending_v1(signal::PENDING_QUERY, 0) }
}

/// Mark signals pending and return the new pending set.
pub fn raise_pending_signals(bits: u64) -> u64 {
    // SAFETY: scalar-only state update.
    unsafe { abi::__kumo_rt_signal_pending_v1(signal::PENDING_RAISE, bits) }
}

/// Remove and return the pending signals the gating mask does not block.
pub fn take_ready_signals() -> u64 {
    // SAFETY: scalar-only state update.
    unsafe { abi::__kumo_rt_signal_pending_v1(signal::PENDING_TAKE_READY, 0) }
}

// ---- NR1c: child registry --------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChildError {
    /// The registry already holds [`MAX_CHILDREN`] children.
    Full,
    /// The koid is outside the pid_t range, the process handle is missing, the pid is
    /// already recorded, or a wait selection names a process group.
    Invalid,
    /// No such child, or nothing left to wait for.
    NoChild,
}

fn child_result(code: isize) -> Result<isize, ChildError> {
    match code {
        child::CHILD_FULL => Err(ChildError::Full),
        child::CHILD_INVALID => Err(ChildError::Invalid),
        child::NO_CHILD => Err(ChildError::NoChild),
        code if code >= 0 => Ok(code),
        _ => Err(ChildError::Invalid),
    }
}

/// What a wait selection found.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reap {
    /// The child exited and was removed. The caller now owns its handles and closes them.
    Reaped(ChildView),
    /// Not exited yet. For a specific pid this describes the child; for `-1` it is empty.
    Live(ChildView),
}

/// Record a launched child that retains `process` (and its signal channel, or 0). Returns
/// the child's pid. The handles become the registry's to hand out at reap time.
pub fn register_child(
    koid: u64,
    process: u64,
    signal: u64,
    caught: u64,
    ignored: u64,
) -> Result<u32, ChildError> {
    // SAFETY: scalar-only state update.
    child_result(unsafe {
        abi::__kumo_rt_child_register_v1(koid, process, signal, caught, ignored)
    })
    .map(|pid| pid as u32)
}

/// Record the kernel's reap report. True when `koid` was a live child of this process.
pub fn child_exited(koid: u64, code: u64) -> bool {
    // SAFETY: scalar-only state update.
    unsafe { abi::__kumo_rt_child_exited_v1(koid, code) == 1 }
}

/// Wait selection that reaps at most once: `pid > 0` for one child, `-1` for any.
pub fn reap_child(pid: i64) -> Result<Reap, ChildError> {
    let mut view = ChildView::default();
    // SAFETY: view is an exclusively borrowed ChildView.
    let code = child_result(unsafe { abi::__kumo_rt_child_reap_v1(pid, &mut view) })?;
    Ok(if code == child::REAPED {
        Reap::Reaped(view)
    } else {
        Reap::Live(view)
    })
}

/// Describe one recorded child, live or exited, without changing it.
pub fn child_view(pid: i64) -> Option<ChildView> {
    let mut view = ChildView::default();
    // SAFETY: view is an exclusively borrowed ChildView.
    (unsafe { abi::__kumo_rt_child_view_v1(pid, &mut view) } == 0).then_some(view)
}

/// Store the dispositions a live child last reported. False when there is no such child.
pub fn set_child_dispositions(pid: i64, caught: u64, ignored: u64) -> bool {
    // SAFETY: scalar-only state update.
    unsafe { abi::__kumo_rt_child_set_dispositions_v1(pid, caught, ignored) == 0 }
}

/// The live children, one registry snapshot per step.
pub fn live_children() -> impl Iterator<Item = ChildView> {
    let mut cursor = 0usize;
    core::iter::from_fn(move || {
        let mut view = ChildView::default();
        // SAFETY: view is an exclusively borrowed ChildView.
        let next = unsafe { abi::__kumo_rt_child_live_v1(cursor, &mut view) };
        (next > 0).then(|| {
            cursor = next as usize;
            view
        })
    })
}

// ---- NR1d: descriptor numbers and flags ------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FdError {
    /// Every descriptor at or above the minimum is taken (EMFILE).
    Full,
    /// Off the table, or unknown flag bits (EBADF / EINVAL).
    Invalid,
    /// Not in the state the call needs: taken for an exact claim, not reserved for a commit
    /// or release, not open for a flag change.
    State,
}

fn fd_result(code: isize) -> Result<isize, FdError> {
    match code {
        fd::FD_FULL => Err(FdError::Full),
        fd::FD_STATE => Err(FdError::State),
        code if code >= 0 => Ok(code),
        _ => Err(FdError::Invalid),
    }
}

/// Claim the lowest free descriptor at or above `min`. Commit it once what it names exists,
/// or release it.
pub fn reserve_fd(min: i32) -> Result<i32, FdError> {
    // SAFETY: scalar-only state update.
    fd_result(unsafe { abi::__kumo_rt_fd_reserve_v1(min) }).map(|fd| fd as i32)
}

/// Claim exactly `fd` if it is free.
pub fn reserve_fd_exact(fd: i32) -> Result<i32, FdError> {
    // SAFETY: scalar-only state update.
    fd_result(unsafe { abi::__kumo_rt_fd_reserve_exact_v1(fd) }).map(|fd| fd as i32)
}

/// Publish a reserved descriptor as open with `flags` (FLAG_*).
pub fn commit_fd(fd: i32, flags: u32) -> Result<(), FdError> {
    // SAFETY: scalar-only state update.
    fd_result(unsafe { abi::__kumo_rt_fd_commit_v1(fd, flags) }).map(drop)
}

/// Free a reserved or open descriptor. Returns the flags it had.
pub fn release_fd(fd: i32) -> Result<u32, FdError> {
    // SAFETY: scalar-only state update.
    fd_result(unsafe { abi::__kumo_rt_fd_release_v1(fd) }).map(|word| word as u32 & fd::FLAGS)
}

/// The flags of an open descriptor, or `None` if it is not open.
pub fn fd_flags(fd: i32) -> Option<u32> {
    // SAFETY: scalar-only state read.
    let word = unsafe { abi::__kumo_rt_fd_word_v1(fd) };
    fd::is_open(word).then_some(word as u32 & fd::FLAGS)
}

/// Replace the `mask` flags of an open descriptor with `value`'s. Returns the former flags.
pub fn set_fd_flags(fd: i32, mask: u32, value: u32) -> Result<u32, FdError> {
    // SAFETY: scalar-only state update.
    fd_result(unsafe { abi::__kumo_rt_fd_set_flags_v1(fd, mask, value) })
        .map(|word| word as u32 & fd::FLAGS)
}

/// What `leave_fd` or `close_fd_begin` asks of the caller.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FdTeardown {
    /// Others still use the descriptor; the last of them tears it down.
    Later,
    /// The caller tears the descriptor down now and then calls [`release_fd`].
    Now,
}

fn teardown_result(code: isize) -> Result<FdTeardown, FdError> {
    fd_result(code).map(|code| {
        if code == fd::FD_LAST {
            FdTeardown::Now
        } else {
            FdTeardown::Later
        }
    })
}

/// Pin an open descriptor for one operation (J980_r45_002).
pub fn enter_fd(fd: i32) -> Result<(), FdError> {
    // SAFETY: scalar-only state update.
    fd_result(unsafe { abi::__kumo_rt_fd_enter_v1(fd) }).map(drop)
}

/// Unpin a descriptor. `Now` when this was the last operation on a closing one.
pub fn leave_fd(fd: i32) -> Result<FdTeardown, FdError> {
    // SAFETY: scalar-only state update.
    teardown_result(unsafe { abi::__kumo_rt_fd_leave_v1(fd) })
}

/// Mark an open descriptor closing. `Now` when nothing is in flight.
pub fn close_fd_begin(fd: i32) -> Result<FdTeardown, FdError> {
    // SAFETY: scalar-only state update.
    teardown_result(unsafe { abi::__kumo_rt_fd_close_begin_v1(fd) })
}

/// Take an open descriptor with nothing in flight back to reserved, keeping its number, so
/// dup2 can replace it in place; [`commit_fd`] publishes the replacement.
pub fn claim_idle_fd(fd: i32) -> Result<(), FdError> {
    // SAFETY: scalar-only state update.
    fd_result(unsafe { abi::__kumo_rt_fd_claim_idle_v1(fd) }).map(drop)
}
