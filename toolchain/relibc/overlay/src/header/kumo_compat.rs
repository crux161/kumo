//J971_r37_003
//J971_r37_005
//! Linux-facing libc entry points used by the admitted native shell dependencies.

use crate::{
    header::{
        errno::{EFAULT, EINVAL, ENOSYS, ESRCH},
        signal::{SIGRTMAX, SIGRTMIN},
    },
    platform::{ERRNO, Pal, Sys, types::*},
};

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
