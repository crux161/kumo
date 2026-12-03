//J974_r41_001
//J975_r42_001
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

mod abi {
    #[cfg(not(target_os = "kumo"))]
    pub use super::owner::{
        __kumo_rt_cwd_copy_v1, __kumo_rt_cwd_set_v1, __kumo_rt_parent_id_v1,
        __kumo_rt_process_id_v1, __kumo_rt_process_record_apply_v1, __kumo_rt_set_parent_id_v1,
    };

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
