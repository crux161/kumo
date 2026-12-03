//J971_r37_003
//J971_r37_005
//J971_r37_013
//J973_r39_001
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

// J973_r39_001: uutils links these BSD/POSIX entry points. `lutimes` is `utimes` that does
// not follow a final symlink; it takes the same `utimensat` path, so it fails exactly where
// `utimes` does (today: ENOSYS, the VFS carries no timestamp write). — TEAL
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lutimes(
    path: *const c_char,
    times: *const crate::header::sys_select::timeval,
) -> c_int {
    use crate::{
        c_str::CStr,
        error::ResultExt,
        header::{
            fcntl::{AT_FDCWD, AT_SYMLINK_NOFOLLOW},
            time::timespec,
        },
    };
    if path.is_null() {
        ERRNO.set(EFAULT);
        return -1;
    }
    let path = unsafe { CStr::from_ptr(path) };
    let spec = unsafe { times.as_ref() }.map(|_| unsafe {
        [
            timespec { tv_sec: (*times).tv_sec, tv_nsec: c_long::from((*times).tv_usec) * 1000 },
            timespec {
                tv_sec: (*times.add(1)).tv_sec,
                tv_nsec: c_long::from((*times.add(1)).tv_usec) * 1000,
            },
        ]
    });
    let ptr = spec.as_ref().map_or(core::ptr::null(), |spec| spec.as_ptr());
    unsafe { Sys::utimensat(AT_FDCWD, path, ptr, AT_SYMLINK_NOFOLLOW) }
        .map(|()| 0)
        .or_minus_one_errno()
}

/// POSIX lets `posix_fadvise` be advice only. KUMO keeps no page cache to steer, so a valid
/// descriptor and advice succeed with no effect. Errors are returned, not stored in errno.
#[unsafe(no_mangle)]
pub extern "C" fn posix_fadvise(fd: c_int, _offset: off_t, len: off_t, advice: c_int) -> c_int {
    use crate::header::{errno::EBADF, fcntl::F_GETFD};
    if len < 0 || !(0..=5).contains(&advice) {
        return EINVAL;
    }
    if Sys::fcntl(fd, F_GETFD, 0).is_err() {
        return EBADF;
    }
    0
}

/// `hostname(1)` links the setter. Naming the machine is not a right any process holds on
/// KUMO, so it is refused; reading the name (`gethostname`, `uname`) is unchanged. — TEAL
#[unsafe(no_mangle)]
pub extern "C" fn sethostname(_name: *const c_char, _len: size_t) -> c_int {
    ERRNO.set(crate::header::errno::EPERM);
    -1
}
