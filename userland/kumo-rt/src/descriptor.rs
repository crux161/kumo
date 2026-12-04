//J980_r45_002
//! Bare descriptors (PLAN/030 NR1d): what a bare program's descriptor numbers name.
//!
//! The numbers and their flags live in the process owner (`process_fd.rs`), the same table
//! libc uses. A bare program has no libc, so this module holds what each open number names:
//! a granted channel (input, output, or an AF_UNIX stream) or the null device. Startup seats
//! the descriptors a launching parent passed in `STARTUP_TAG_FD` / `STARTUP_TAG_FD_ALIAS`
//! records, replays its dup/close/flags redirects, and closes FD_CLOEXEC descriptors, as
//! libc's intake does. File and directory descriptors need a VFS client a bare program does
//! not have: a redirect that opens a file closes that number instead of leaving it naming
//! something else.
//!
//! `Startup::stdin`/`stdout`/`stderr` are unchanged and own their handles. The descriptors
//! own theirs; aliases share one handle, closed with the last of them.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use kumo_abi::Handle;

use crate::process::{
    self as rt, FdError, FdTeardown, FD_SLOTS, FLAG_CLOEXEC, FLAG_NONBLOCK, FLAG_PIPE,
};

/// Descriptor kinds, as libc's spawn encodes them in an FD record.
pub const KIND_INPUT: u8 = 1;
pub const KIND_OUTPUT: u8 = 2;
pub const KIND_LOCAL_SOCKET: u8 = 3;
pub const KIND_NULL: u8 = 4;

/// Startup tags of the descriptor protocol (four-byte messages, and redirect VMOs).
pub const STARTUP_TAG_FD: u8 = b'd';
pub const STARTUP_TAG_FD_ALIAS: u8 = b'l';
pub const STARTUP_TAG_REDIRECT: u8 = b'r';

/// Redirect record kinds (byte 0 of a redirect VMO: `[kind, fd, to, 0, flags u32 le, path]`).
pub const REDIRECT_OPEN: u8 = 1;
pub const REDIRECT_DUP: u8 = 2;
pub const REDIRECT_CLOSE: u8 = 3;
pub const REDIRECT_OFFSET: u8 = 4;
pub const REDIRECT_FLAGS: u8 = 5;
/// The most redirect VMOs a launch carries (libc's `REDIRECT_MAX`).
pub const REDIRECT_MAX: usize = FD_SLOTS * 2;

/// One open bare descriptor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Descriptor {
    pub kind: u8,
    /// The channel it names; `None` for the null device.
    pub handle: Option<Handle>,
    /// FLAG_CLOEXEC / FLAG_NONBLOCK / FLAG_PIPE.
    pub flags: u32,
}

/// `kind << 32 | handle` per number, meaningful only while the owner holds it open.
static PAYLOAD: [AtomicU64; FD_SLOTS] = [const { AtomicU64::new(0) }; FD_SLOTS];
/// Serializes close and dup2, so the last-alias decision sees every other alias.
static LOCK: AtomicBool = AtomicBool::new(false);

struct Locked;

fn lock() -> Locked {
    while LOCK
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
    Locked
}

impl Drop for Locked {
    fn drop(&mut self) {
        LOCK.store(false, Ordering::Release);
    }
}

fn slot(fd: i32) -> Option<&'static AtomicU64> {
    usize::try_from(fd)
        .ok()
        .and_then(|index| PAYLOAD.get(index))
}

/// Seat `kind` (and its channel) at exactly `fd`, which must be free.
pub fn seat(fd: i32, kind: u8, handle: Option<Handle>, flags: u32) -> Result<(), FdError> {
    if !(KIND_INPUT..=KIND_NULL).contains(&kind) || (kind == KIND_NULL) != handle.is_none() {
        return Err(FdError::Invalid);
    }
    let payload = slot(fd).ok_or(FdError::Invalid)?;
    rt::reserve_fd_exact(fd)?;
    payload.store(
        u64::from(kind) << 32 | u64::from(handle.map_or(0, |h| h.0)),
        Ordering::Relaxed,
    );
    rt::commit_fd(fd, flags)
}

/// What an open bare descriptor names.
pub fn descriptor(fd: i32) -> Option<Descriptor> {
    let flags = rt::fd_flags(fd)?;
    let word = slot(fd)?.load(Ordering::Acquire);
    let handle = word as u32;
    Some(Descriptor {
        kind: (word >> 32) as u8,
        handle: (handle != 0).then_some(Handle(handle)),
        flags,
    })
}

/// Free a closing descriptor's number; its channel closes with its last alias. Under `LOCK`.
fn finish_locked(fd: i32) {
    let Some(payload) = slot(fd) else {
        return;
    };
    let handle = payload.swap(0, Ordering::AcqRel) as u32;
    let _ = rt::release_fd(fd);
    if handle == 0 {
        return;
    }
    let aliased = (0..FD_SLOTS as i32).any(|other| {
        other != fd && descriptor(other).is_some_and(|d| d.handle == Some(Handle(handle)))
    });
    if !aliased {
        let _ = crate::sys::handle_close(Handle(handle));
    }
}

/// Close a bare descriptor. If another thread has it entered ([`rt::enter_fd`]), the close
/// completes when that thread's [`rt::leave_fd`] returns `Now` and it calls [`finish_close`].
pub fn close(fd: i32) -> Result<(), FdError> {
    let _locked = lock();
    if rt::close_fd_begin(fd)? == FdTeardown::Now {
        finish_locked(fd);
    }
    Ok(())
}

/// Complete a close after the last operation left a closing descriptor.
pub fn finish_close(fd: i32) {
    let _locked = lock();
    finish_locked(fd);
}

/// POSIX dup2: `to` becomes an alias of `from` (sharing its channel), without FD_CLOEXEC.
pub fn dup2(from: i32, to: i32) -> Result<i32, FdError> {
    let _locked = lock();
    let source = descriptor(from).ok_or(FdError::Invalid)?;
    if from == to {
        return Ok(to);
    }
    let target = slot(to).ok_or(FdError::Invalid)?;
    let flags = source.flags & (FLAG_NONBLOCK | FLAG_PIPE);
    if rt::claim_idle_fd(to).is_ok() {
        // Replace in place: the number is never free in between.
        let old = target.swap(0, Ordering::AcqRel) as u32;
        target.store(
            u64::from(source.kind) << 32 | u64::from(source.handle.map_or(0, |h| h.0)),
            Ordering::Relaxed,
        );
        rt::commit_fd(to, flags)?;
        if old != 0 {
            let aliased = (0..FD_SLOTS as i32)
                .any(|other| descriptor(other).is_some_and(|d| d.handle == Some(Handle(old))));
            if !aliased {
                let _ = crate::sys::handle_close(Handle(old));
            }
        }
        return Ok(to);
    }
    seat(to, source.kind, source.handle, flags)?;
    Ok(to)
}

/// Startup records gathered while the bootstrap channel drains; seated by [`Self::apply`].
pub struct StartupDescriptors {
    records: [Option<(u8, u32, u8)>; FD_SLOTS],
    aliases: [Option<(u8, u8)>; FD_SLOTS],
    redirects: [u32; REDIRECT_MAX],
    redirect_count: usize,
    /// Records this program could not take (bad kind, too many redirects, file opens).
    pub rejected: usize,
}

impl Default for StartupDescriptors {
    fn default() -> Self {
        Self {
            records: [None; FD_SLOTS],
            aliases: [None; FD_SLOTS],
            redirects: [0; REDIRECT_MAX],
            redirect_count: 0,
            rejected: 0,
        }
    }
}

impl StartupDescriptors {
    /// Take a four-byte FD or alias record. Returns whether `bytes` was a descriptor record
    /// at all, and a handle that is not kept (the caller closes it).
    pub fn record(&mut self, bytes: [u8; 4], handle: u32) -> (bool, Option<Handle>) {
        let fd = usize::from(bytes[1]);
        if fd >= FD_SLOTS || !matches!(bytes[0], STARTUP_TAG_FD | STARTUP_TAG_FD_ALIAS) {
            return (false, None);
        }
        let spare = (handle != 0).then_some(Handle(handle));
        if bytes[0] == STARTUP_TAG_FD_ALIAS {
            self.aliases[fd] = Some((bytes[2], bytes[3]));
            return (true, spare);
        }
        let kind = bytes[2];
        let valid = match kind {
            KIND_INPUT | KIND_OUTPUT | KIND_LOCAL_SOCKET => handle != 0,
            KIND_NULL => handle == 0,
            _ => false,
        };
        if !valid {
            self.rejected += 1;
            return (true, spare);
        }
        let previous = self.records[fd].replace((kind, handle, bytes[3]));
        (
            true,
            previous.and_then(|(_, h, _)| (h != 0).then_some(Handle(h))),
        )
    }

    /// Keep one redirect VMO for [`Self::apply`]. Returns it if there is no room (to close).
    pub fn redirect(&mut self, vmo: Handle) -> Option<Handle> {
        if self.redirect_count == REDIRECT_MAX {
            self.rejected += 1;
            return Some(vmo);
        }
        self.redirects[self.redirect_count] = vmo.0;
        self.redirect_count += 1;
        None
    }

    /// Seat the records, apply the aliases, then the redirects in order, then close every
    /// FD_CLOEXEC descriptor (it was passed only as a redirect source). Returns `rejected`.
    pub fn apply(mut self) -> usize {
        let record_flags = |flags: u8| {
            (if flags & 1 != 0 { FLAG_NONBLOCK } else { 0 })
                | (if flags & 2 != 0 { FLAG_CLOEXEC } else { 0 })
        };
        for (fd, record) in self.records.iter().enumerate() {
            let Some((kind, handle, flags)) = *record else {
                continue;
            };
            let pipe = if flags & 4 != 0 && matches!(kind, KIND_INPUT | KIND_OUTPUT) {
                FLAG_PIPE
            } else {
                0
            };
            let channel = (handle != 0).then_some(Handle(handle));
            if seat(fd as i32, kind, channel, record_flags(flags) | pipe).is_err() {
                self.rejected += 1;
                if let Some(channel) = channel {
                    let _ = crate::sys::handle_close(channel);
                }
            }
        }
        for (fd, alias) in self.aliases.iter().enumerate() {
            let Some((from, flags)) = *alias else {
                continue;
            };
            if dup2(i32::from(from), fd as i32).is_ok() {
                let _ =
                    rt::set_fd_flags(fd as i32, FLAG_NONBLOCK | FLAG_CLOEXEC, record_flags(flags));
            } else {
                self.rejected += 1;
            }
        }
        for &vmo in &self.redirects[..self.redirect_count] {
            let mut header = [0u8; 8];
            let read = crate::sys::vmo_read(Handle(vmo), 0, header.as_mut_ptr(), header.len());
            let _ = crate::sys::handle_close(Handle(vmo));
            if read != 0 {
                self.rejected += 1;
                continue;
            }
            let (kind, fd, to) = (header[0], i32::from(header[1]), i32::from(header[2]));
            let flags = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
            let applied = match kind {
                REDIRECT_DUP => dup2(fd, to).is_ok(),
                REDIRECT_CLOSE => {
                    let _ = close(fd);
                    true
                }
                REDIRECT_FLAGS => {
                    let cloexec = if flags & 1 != 0 { FLAG_CLOEXEC } else { 0 };
                    rt::set_fd_flags(fd, FLAG_CLOEXEC, cloexec).is_ok()
                }
                // A bare program has no VFS client: the number must not keep naming what
                // it named before the parent's redirect, so it is closed.
                REDIRECT_OPEN => {
                    let _ = close(fd);
                    false
                }
                REDIRECT_OFFSET => false,
                _ => false,
            };
            if !applied {
                self.rejected += 1;
            }
        }
        for fd in 0..FD_SLOTS as i32 {
            if descriptor(fd).is_some_and(|d| d.flags & FLAG_CLOEXEC != 0) {
                let _ = close(fd);
            }
        }
        self.rejected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_validate_kinds_and_keep_the_last_per_number() {
        let mut intake = StartupDescriptors::default();
        assert_eq!(intake.record([b'x', 1, 1, 0], 5), (false, None));
        assert_eq!(intake.record([STARTUP_TAG_FD, 64, 1, 0], 5), (false, None));
        assert_eq!(
            intake.record([STARTUP_TAG_FD, 3, KIND_INPUT, 0], 5),
            (true, None)
        );
        assert_eq!(
            intake.record([STARTUP_TAG_FD, 3, KIND_OUTPUT, 0], 6),
            (true, Some(Handle(5)))
        );
        assert_eq!(
            intake.record([STARTUP_TAG_FD, 4, KIND_NULL, 0], 0),
            (true, None)
        );
        assert_eq!(
            intake.record([STARTUP_TAG_FD, 5, KIND_NULL, 0], 9),
            (true, Some(Handle(9)))
        );
        assert_eq!(
            intake.record([STARTUP_TAG_FD, 6, 9, 0], 8),
            (true, Some(Handle(8)))
        );
        assert_eq!(
            intake.record([STARTUP_TAG_FD, 7, KIND_INPUT, 0], 0),
            (true, None)
        );
        assert_eq!(intake.rejected, 3);
        assert_eq!(
            intake.record([STARTUP_TAG_FD_ALIAS, 8, 3, 2], 0),
            (true, None)
        );
        assert_eq!(intake.records[3], Some((KIND_OUTPUT, 6, 0)));
        assert_eq!(intake.aliases[8], Some((3, 2)));
        for vmo in 0..REDIRECT_MAX as u32 {
            assert_eq!(intake.redirect(Handle(100 + vmo)), None);
        }
        assert_eq!(intake.redirect(Handle(999)), Some(Handle(999)));
        assert_eq!(intake.rejected, 4);
    }
}
