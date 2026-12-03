//J974_r41_001
//J975_r42_001
//! The process context owner. Compiled into native libc, or directly into bare runtime apps.
//!
//! This file, process_path.rs and process_record.rs are staged verbatim by relibc-check.sh. A kumo-target
//! kumo-rt consumer imports the versioned C entry points instead of compiling a second owner.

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
