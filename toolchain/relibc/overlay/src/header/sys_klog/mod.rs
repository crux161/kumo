//J986_r53_001
//! `sys/klog.h`: `klogctl`, Linux's kernel-log call (see
//! <https://www.man7.org/linux/man-pages/man2/syslog.2.html>).
//!
//! PLAN/032 Q3 (D4 a): on KUMO only an admin login (root, or a member of `wheel`) can read the
//! kernel log. Sora hands such a login's shell a kernel-log channel and every process it starts
//! inherits it; `klogctl` reads through it. Without it every action answers EPERM, as Linux
//! does under `dmesg_restrict` without CAP_SYSLOG. The channel grants reads of a snapshot only:
//! the destructive read, clearing and the console level stay with Sora's own `dmesg`.
//!
//! As in glibc, the header declares only the function; callers name the actions by number
//! (util-linux's `dmesg` defines its own `SYSLOG_ACTION_*` enum). — TEAL

use core::slice;

use crate::{
    header::errno::{EINVAL, EPERM},
    platform::{ERRNO, sys, types::c_char, types::c_int},
};

const SYSLOG_ACTION_CLOSE: c_int = 0;
const SYSLOG_ACTION_OPEN: c_int = 1;
const SYSLOG_ACTION_READ_ALL: c_int = 3;
const SYSLOG_ACTION_SIZE_BUFFER: c_int = 10;

/// See <https://www.man7.org/linux/man-pages/man2/syslog.2.html>.
///
/// `SYSLOG_ACTION_READ_ALL` (3) copies the newest `len` bytes of the log into `bufp` and
/// returns how many; `SYSLOG_ACTION_SIZE_BUFFER` (10) returns the log's size; `OPEN` (1) and
/// `CLOSE` (0) do nothing. Every other action in 0..=10 is EPERM, anything else EINVAL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn klogctl(type_: c_int, bufp: *mut c_char, len: c_int) -> c_int {
    let fail = |errno| {
        ERRNO.set(errno);
        -1
    };
    if !(0..=10).contains(&type_) {
        return fail(EINVAL);
    }
    if !sys::klog_granted() {
        return fail(EPERM);
    }
    match type_ {
        SYSLOG_ACTION_CLOSE | SYSLOG_ACTION_OPEN => 0,
        SYSLOG_ACTION_SIZE_BUFFER => sys::KLOG_SNAPSHOT_MAX as c_int,
        SYSLOG_ACTION_READ_ALL => {
            if len < 0 || (bufp.is_null() && len > 0) {
                return fail(EINVAL);
            }
            if len == 0 {
                return 0;
            }
            let out = unsafe { slice::from_raw_parts_mut(bufp.cast::<u8>(), len as usize) };
            match sys::klog_read_tail(out) {
                Ok(count) => count as c_int,
                Err(error) => fail(error.0),
            }
        }
        _ => fail(EPERM),
    }
}
