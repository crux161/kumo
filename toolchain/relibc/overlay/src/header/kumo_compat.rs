//J971_r37_003
//J971_r37_005
//J971_r37_013
//! Linux-facing libc entry points used by the admitted native shell dependencies.

use crate::{
    header::{
        errno::{EFAULT, EINVAL, ENOSYS, ESRCH},
        signal::{SIGRTMAX, SIGRTMIN},
    },
    platform::{ERRNO, Pal, Sys, types::*},
};

/// Shared deadline implementation for the SDK's Linux-facing futex syscall shim.
/// Mode 0 is absolute monotonic, 1 relative monotonic, 2 absolute realtime.
/// Returns zero or a negative errno; the C syscall wrapper publishes errno.
///
/// # Safety
/// `addr` must name an aligned atomic word, and `timeout` must be null or readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __relibc_kumo_futex_wait(
    addr: *mut u32,
    expected: u32,
    timeout: *const crate::header::time::timespec,
    mode: c_uint,
) -> c_long {
    use crate::{error::Errno, header::time::{self, timespec, CLOCK_MONOTONIC}};
    let result = (|| -> core::result::Result<(), Errno> {
        if mode > 2 { return Err(Errno(EINVAL)); }
        let deadline = match unsafe { timeout.as_ref() } {
            None => None,
            Some(timeout) => {
                if timeout.tv_sec < 0 || !(0..1_000_000_000).contains(&timeout.tv_nsec) {
                    return Err(Errno(EINVAL));
                }
                Some(match mode {
                    0 => timeout.clone(),
                    1 => {
                        let mut now = timespec::default();
                        if unsafe { time::clock_gettime(CLOCK_MONOTONIC, &raw mut now) } != 0 {
                            return Err(Errno(ERRNO.get()));
                        }
                        timespec::add(&now, timeout).ok_or(Errno(EINVAL))?
                    }
                    _ => time::timespec_realtime_to_monotonic(timeout)?,
                })
            }
        };
        unsafe { Sys::futex_wait(addr, expected, deadline.as_ref()) }
    })();
    match result { Ok(()) => 0, Err(Errno(error)) => -c_long::from(error) }
}

/// Native wake counterpart; returns a count or a negative errno.
///
/// # Safety
/// `addr` must name an aligned atomic word used by the caller's waiters.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __relibc_kumo_futex_wake(addr: *mut u32, count: c_uint) -> c_long {
    match unsafe { Sys::futex_wake(addr, count) } {
        Ok(count) => c_long::from(count),
        Err(crate::error::Errno(error)) => -c_long::from(error),
    }
}

/// Affinity for the caller on the single active CPU. This is a query, and does not
/// grant control over another process or change scheduler policy. — KESTREL
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sched_getaffinity(pid: pid_t, size: size_t, mask: *mut c_void) -> c_int {
    let error = if pid < 0 || size < core::mem::size_of::<usize>() {
        Some(EINVAL)
    } else if mask.is_null() {
        Some(EFAULT)
    } else if pid != 0 && pid != Sys::getpid() && pid != Sys::gettid() {
        Some(ESRCH)
    } else {
        None
    };
    if let Some(error) = error {
        ERRNO.set(error);
        return -1;
    }
    unsafe {
        core::ptr::write_bytes(mask.cast::<u8>(), 0, size);
        mask.cast::<u8>().write(1);
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn __libc_current_sigrtmin() -> c_int {
    SIGRTMIN as c_int
}

#[unsafe(no_mangle)]
pub extern "C" fn __libc_current_sigrtmax() -> c_int {
    SIGRTMAX as c_int
}

/// The admitted libc crate links sscanf to this Linux spelling. Delegate to the same
/// ISO scanf engine instead of maintaining a second parser. — KESTREL
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __isoc99_sscanf(
    text: *const c_char,
    format: *const c_char,
    args: ...
) -> c_int {
    unsafe { crate::header::stdio::vsscanf(text, format, args) }
}

fn unavailable() -> c_int {
    ERRNO.set(ENOSYS);
    -1
}

// The VFS wire carries no mount statistics or watch protocol. Returning ENOSYS lets
// callers take their supported fallback without fabricating mount state. — KESTREL
#[unsafe(no_mangle)]
pub extern "C" fn statfs(_path: *const c_char, _buf: *mut c_void) -> c_int {
    unavailable()
}

#[unsafe(no_mangle)]
pub extern "C" fn fstatfs(_fd: c_int, _buf: *mut c_void) -> c_int {
    unavailable()
}

#[unsafe(no_mangle)]
pub extern "C" fn inotify_init() -> c_int {
    unavailable()
}

#[unsafe(no_mangle)]
pub extern "C" fn inotify_init1(_flags: c_int) -> c_int {
    unavailable()
}

#[unsafe(no_mangle)]
pub extern "C" fn inotify_add_watch(_fd: c_int, _path: *const c_char, _mask: c_uint) -> c_int {
    unavailable()
}

#[unsafe(no_mangle)]
pub extern "C" fn inotify_rm_watch(_fd: c_int, _watch: c_int) -> c_int {
    unavailable()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_spawn_file_actions_addchdir_np(
    actions: *mut crate::header::spawn::posix_spawn_file_actions_t,
    path: *const c_char,
) -> c_int {
    unsafe { crate::header::spawn::posix_spawn_file_actions_addchdir(actions, path) }
}
