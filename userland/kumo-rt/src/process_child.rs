//J976_r43_001
//! The native child registry and wait-status encoding (PLAN/030 NR1c).
//!
//! A child is a process this process launched and retained. The registry records its
//! POSIX pid (the process koid), the retained process and signal-channel handles, the
//! dispositions it last reported, and its exit code once the kernel reaped it. Libc compiles
//! this file into its one owner (relibc-check.sh stages it verbatim). Bare programs own it
//! directly. The registry only records handles; it never opens, waits on or closes one.
//! Whoever reaps an entry takes its handles and closes them.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

/// The existing native limit on retained children per process.
pub const MAX_CHILDREN: usize = 16;

/// v1 results.
pub const LIVE: isize = 0;
pub const REAPED: isize = 1;
pub const CHILD_FULL: isize = -6;
pub const CHILD_INVALID: isize = -7;
pub const NO_CHILD: isize = -8;

/// A process that ended by a signal exits with this bit plus the signal number. The kernel
/// carries the code untouched; [`wait_status`] reports it as WIFSIGNALED/WTERMSIG.
pub const SIGNALED_EXIT: u64 = 0x100;

/// One registry entry as the bridge hands it out. `exited` is 1 once `code` is valid.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ChildView {
    pub pid: u64,
    pub process: u64,
    pub signal: u64,
    pub caught: u64,
    pub ignored: u64,
    pub code: u64,
    pub exited: u64,
}

/// The POSIX wait status for a kernel exit code: `(code & 0xff) << 8` for an exit, the
/// signal number for a death by signal.
pub const fn wait_status(code: u64) -> i32 {
    if code & !0x7f == SIGNALED_EXIT {
        (code & 0x7f) as i32
    } else {
        ((code & 0xff) as i32) << 8
    }
}

pub struct ChildTable {
    lock: AtomicBool,
    slots: UnsafeCell<[Option<ChildView>; MAX_CHILDREN]>,
}

// SAFETY: every access to slots is serialized by lock. No reference escapes it, and no
// allocator, syscall, service RPC or application callback runs while it is held.
unsafe impl Sync for ChildTable {}

struct Guard<'a>(&'a AtomicBool);

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn pid_of(koid: u64) -> Option<u64> {
    (koid > 0 && koid <= i32::MAX as u64).then_some(koid)
}

impl ChildTable {
    pub const fn new() -> Self {
        Self {
            lock: AtomicBool::new(false),
            slots: UnsafeCell::new([None; MAX_CHILDREN]),
        }
    }

    fn with<T>(&self, operation: impl FnOnce(&mut [Option<ChildView>; MAX_CHILDREN]) -> T) -> T {
        while self
            .lock
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        let _guard = Guard(&self.lock);
        // SAFETY: the guard holds the only access until operation returns.
        operation(unsafe { &mut *self.slots.get() })
    }

    /// Record a launched child. Returns its pid, `CHILD_FULL`, or `CHILD_INVALID` for a koid
    /// outside the pid_t range, a missing process handle or a pid already recorded.
    pub fn register(
        &self,
        koid: u64,
        process: u64,
        signal: u64,
        caught: u64,
        ignored: u64,
    ) -> isize {
        let Some(pid) = pid_of(koid) else {
            return CHILD_INVALID;
        };
        if process == 0 {
            return CHILD_INVALID;
        }
        self.with(|slots| {
            if slots.iter().flatten().any(|child| child.pid == pid) {
                return CHILD_INVALID;
            }
            let Some(free) = slots.iter_mut().find(|slot| slot.is_none()) else {
                return CHILD_FULL;
            };
            *free = Some(ChildView {
                pid,
                process,
                signal,
                caught,
                ignored,
                code: 0,
                exited: 0,
            });
            pid as isize
        })
    }

    /// The kernel reaped `koid` with `code`. Returns 1 when that was a live child of ours,
    /// otherwise 0: another process's child, or one already recorded, keeps its first code.
    pub fn exited(&self, koid: u64, code: u64) -> isize {
        self.with(|slots| {
            match slots
                .iter_mut()
                .flatten()
                .find(|child| child.pid == koid && child.exited == 0)
            {
                Some(child) => {
                    child.code = code;
                    child.exited = 1;
                    1
                }
                None => 0,
            }
        })
    }

    /// Wait selection, reaping at most once. `pid > 0` names one child; `-1` takes any exited
    /// child first. An exited child is removed and returned (`REAPED`), so exactly one caller
    /// gets it. `LIVE` means the child (for `-1`: some child) has not exited yet; for a
    /// specific pid `out` then describes it. `NO_CHILD` means there is nothing to wait for.
    /// Process-group selections (`0`, `< -1`) are `CHILD_INVALID` until groups exist (NR4).
    pub fn reap(&self, pid: i64, out: &mut ChildView) -> isize {
        if pid == 0 || pid < -1 {
            return CHILD_INVALID;
        }
        self.with(|slots| {
            let selected = if pid == -1 {
                match slots
                    .iter()
                    .position(|slot| slot.is_some_and(|child| child.exited != 0))
                {
                    Some(index) => index,
                    None if slots.iter().any(|slot| slot.is_some()) => {
                        *out = ChildView::default();
                        return LIVE;
                    }
                    None => return NO_CHILD,
                }
            } else {
                match slots
                    .iter()
                    .position(|slot| slot.is_some_and(|child| child.pid == pid as u64))
                {
                    Some(index) => index,
                    None => return NO_CHILD,
                }
            };
            let child = slots[selected].expect("selected slot is occupied");
            *out = child;
            if child.exited == 0 {
                return LIVE;
            }
            slots[selected] = None;
            REAPED
        })
    }

    /// Describe one recorded child, live or exited, without changing it.
    pub fn view(&self, pid: i64, out: &mut ChildView) -> isize {
        self.with(|slots| {
            match slots
                .iter()
                .flatten()
                .find(|child| pid > 0 && child.pid == pid as u64)
            {
                Some(child) => {
                    *out = *child;
                    0
                }
                None => NO_CHILD,
            }
        })
    }

    /// Store the dispositions a live child last reported up its signal channel.
    pub fn set_dispositions(&self, pid: i64, caught: u64, ignored: u64) -> isize {
        self.with(|slots| {
            match slots
                .iter_mut()
                .flatten()
                .find(|child| pid > 0 && child.pid == pid as u64)
            {
                Some(child) => {
                    child.caught = caught;
                    child.ignored = ignored;
                    0
                }
                None => NO_CHILD,
            }
        })
    }

    /// The first live child at registry position `cursor` or later. Returns the cursor to
    /// pass next, or `NO_CHILD` when no live child remains. Iteration is a sequence of
    /// snapshots, not one: children registered or reaped meanwhile may or may not appear.
    pub fn live_at(&self, cursor: usize, out: &mut ChildView) -> isize {
        self.with(|slots| {
            for (index, slot) in slots.iter().enumerate().skip(cursor) {
                if let Some(child) = slot.filter(|child| child.exited == 0) {
                    *out = child;
                    return (index + 1) as isize;
                }
            }
            NO_CHILD
        })
    }
}

impl Default for ChildTable {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn wait_statuses_match_posix_encoding() {
        assert_eq!(wait_status(0), 0);
        assert_eq!(wait_status(43), 43 << 8);
        assert_eq!(wait_status(0x1_2b), 0x2b);
        assert_eq!(wait_status(SIGNALED_EXIT | 9), 9);
        assert_eq!(wait_status(SIGNALED_EXIT | 15), 15);
        assert_eq!(wait_status(137), 137 << 8);
        assert_eq!(wait_status(0x2ff), 0xff << 8);
    }

    #[test]
    fn registration_validates_and_bounds_the_table() {
        let table = ChildTable::new();
        assert_eq!(table.register(0, 5, 0, 0, 0), CHILD_INVALID);
        assert_eq!(
            table.register(i32::MAX as u64 + 1, 5, 0, 0, 0),
            CHILD_INVALID
        );
        assert_eq!(table.register(40, 0, 0, 0, 0), CHILD_INVALID);
        for koid in 0..MAX_CHILDREN as u64 {
            assert_eq!(
                table.register(100 + koid, 7, 8, 1, 2),
                (100 + koid) as isize
            );
        }
        assert_eq!(table.register(100, 7, 0, 0, 0), CHILD_INVALID);
        assert_eq!(table.register(999, 7, 0, 0, 0), CHILD_FULL);
        let mut view = ChildView::default();
        assert_eq!(table.view(103, &mut view), 0);
        assert_eq!(
            view,
            ChildView {
                pid: 103,
                process: 7,
                signal: 8,
                caught: 1,
                ignored: 2,
                code: 0,
                exited: 0
            }
        );
    }

    #[test]
    fn exits_record_once_and_reaping_hands_each_child_out_once() {
        let table = ChildTable::new();
        let mut view = ChildView::default();
        assert_eq!(table.reap(-1, &mut view), NO_CHILD);
        assert_eq!(table.reap(0, &mut view), CHILD_INVALID);
        assert_eq!(table.reap(-5, &mut view), CHILD_INVALID);
        table.register(11, 21, 31, 0, 0);
        table.register(12, 22, 0, 0, 0);
        assert_eq!(table.reap(11, &mut view), LIVE);
        assert_eq!(view.process, 21);
        assert_eq!(table.reap(-1, &mut view), LIVE);
        assert_eq!(table.exited(99, 5), 0);
        assert_eq!(table.exited(12, 4), 1);
        assert_eq!(table.exited(12, 6), 0);
        assert_eq!(table.reap(-1, &mut view), REAPED);
        assert_eq!(
            (view.pid, view.process, view.code, view.exited),
            (12, 22, 4, 1)
        );
        assert_eq!(table.reap(12, &mut view), NO_CHILD);
        assert_eq!(table.view(12, &mut view), NO_CHILD);
        table.exited(11, SIGNALED_EXIT | 9);
        assert_eq!(table.reap(11, &mut view), REAPED);
        assert_eq!(wait_status(view.code), 9);
        assert_eq!(table.reap(-1, &mut view), NO_CHILD);
        assert_eq!(table.register(12, 23, 0, 0, 0), 12);
    }

    #[test]
    fn iteration_and_disposition_updates_see_only_live_children() {
        let table = ChildTable::new();
        for koid in [5, 6, 7] {
            table.register(koid, koid + 10, koid + 20, 0, 0);
        }
        table.exited(6, 0);
        assert_eq!(table.set_dispositions(7, 0x10, 0x20), 0);
        assert_eq!(table.set_dispositions(70, 0, 0), NO_CHILD);
        let mut view = ChildView::default();
        let mut cursor = 0;
        let mut seen = std::vec::Vec::new();
        loop {
            let next = table.live_at(cursor, &mut view);
            if next == NO_CHILD {
                break;
            }
            seen.push((view.pid, view.caught, view.ignored));
            cursor = next as usize;
        }
        assert_eq!(seen, [(5, 0, 0), (7, 0x10, 0x20)]);
    }

    #[test]
    fn concurrent_registration_exit_and_reaping_lose_and_duplicate_nothing() {
        let table = Arc::new(ChildTable::new());
        let workers: std::vec::Vec<_> = (0..4u64)
            .map(|worker| {
                let table = table.clone();
                thread::spawn(move || {
                    let mut reaped = 0;
                    for round in 0..500u64 {
                        let koid = 1000 + worker * 1000 + round;
                        while table.register(koid, koid, 0, 0, 0) == CHILD_FULL {
                            core::hint::spin_loop();
                        }
                        assert_eq!(table.exited(koid, round & 0xff), 1);
                        let mut view = ChildView::default();
                        assert_eq!(table.reap(koid as i64, &mut view), REAPED);
                        assert_eq!(view.code, round & 0xff);
                        reaped += 1;
                    }
                    reaped
                })
            })
            .collect();
        let total: u64 = workers.into_iter().map(|w| w.join().unwrap()).sum();
        assert_eq!(total, 2000);
        assert_eq!(table.reap(-1, &mut ChildView::default()), NO_CHILD);
    }
}
