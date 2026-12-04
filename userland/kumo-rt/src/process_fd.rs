//J980_r45_001
//J980_r45_002
//! Descriptor numbers and descriptor flags (PLAN/030 NR1d).
//!
//! A POSIX descriptor is a small integer that names one slot of a per-process table. This
//! file owns the numbers: which are free, which one an `open` in flight has claimed, and which
//! are open, plus the per-descriptor flags FD_CLOEXEC, O_NONBLOCK (for descriptors whose open
//! file description lives in libc) and the pipe mark. Libc keeps what an open descriptor
//! *denotes* (its channel, file handle, offset and path) next to each number. It writes that
//! only while it holds the number reserved, or under its own descriptor lock.
//!
//! The number is claimed before any service round trip, so two threads opening at once can
//! no longer be handed the same descriptor (r43's EBADF race). Libc compiles this file into
//! its one owner (relibc-check.sh stages it verbatim). Bare programs own it directly.
//!
//! Every slot is one atomic word, so the table needs no lock: lowest-free allocation is a
//! compare-and-swap scan, and a racing claim moves on to the next free number.
//!
//! J980_r45_002: an operation that uses an open descriptor pins it (`enter`/`leave`, a busy
//! count in the same word). `close_begin` marks a descriptor CLOSING: no new operation can
//! enter it, and its number cannot be claimed, but what it names stays intact until the last
//! operation leaves. Whoever brings the busy count to zero on a CLOSING descriptor (the close
//! itself, or the last `leave`) tears it down and releases the number. So a close racing a
//! read never releases the handle under the reader, and the reader never writes its offset
//! into a number that was reused meanwhile.

use core::sync::atomic::{AtomicU32, Ordering};

/// The existing native limit on descriptors per process (J957_r23_001).
pub const FD_SLOTS: usize = 64;

/// Slot states, in the low two bits of a slot word.
const STATE_MASK: u32 = 0b11;
pub const FREE: u32 = 0;
pub const RESERVED: u32 = 1;
pub const OPEN: u32 = 2;
/// Closed by its owner, still in use: the last operation to leave tears it down.
pub const CLOSING: u32 = 3;

/// Per-descriptor flags, above the state.
pub const FLAG_CLOEXEC: u32 = 1 << 8;
pub const FLAG_NONBLOCK: u32 = 1 << 9;
pub const FLAG_PIPE: u32 = 1 << 10;
pub const FLAGS: u32 = FLAG_CLOEXEC | FLAG_NONBLOCK | FLAG_PIPE;

/// Operations in flight on a descriptor, in the top half of its word.
const BUSY_ONE: u32 = 1 << 16;
const BUSY_MASK: u32 = 0xffff << 16;

const fn busy(word: u32) -> u32 {
    (word & BUSY_MASK) >> 16
}

/// v1 results.
/// Every descriptor at or above the requested minimum is taken.
pub const FD_FULL: isize = -9;
/// The number is outside the table, or the flags name bits this version does not know.
pub const FD_INVALID: isize = -10;
/// The slot is not in the state the call needs: not free for an exact claim, not reserved
/// for a commit or release, not open for a flag change or a close.
pub const FD_STATE: isize = -11;
/// `leave` (and `close_begin` with nothing in flight) returns this when the caller must now
/// tear the descriptor down and release its number.
pub const FD_LAST: isize = 1;

pub struct FdTable {
    slots: [AtomicU32; FD_SLOTS],
}

fn index(fd: i32) -> Option<usize> {
    usize::try_from(fd).ok().filter(|&index| index < FD_SLOTS)
}

impl FdTable {
    pub const fn new() -> Self {
        Self {
            slots: [const { AtomicU32::new(FREE) }; FD_SLOTS],
        }
    }

    /// Claim the lowest free descriptor at or above `min` (POSIX: open, dup, F_DUPFD).
    /// Returns it, or `FD_FULL`. The claim holds no flags until it is committed.
    pub fn reserve(&self, min: i32) -> isize {
        let start = usize::try_from(min.max(0)).unwrap_or(FD_SLOTS);
        for (index, slot) in self.slots.iter().enumerate().skip(start) {
            if slot
                .compare_exchange(FREE, RESERVED, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                return index as isize;
            }
        }
        FD_FULL
    }

    /// Claim exactly `fd` if it is free (dup2 onto a closed number, startup intake).
    pub fn reserve_exact(&self, fd: i32) -> isize {
        let Some(index) = index(fd) else {
            return FD_INVALID;
        };
        match self.slots[index].compare_exchange(
            FREE,
            RESERVED,
            Ordering::Acquire,
            Ordering::Relaxed,
        ) {
            Ok(_) => fd as isize,
            Err(_) => FD_STATE,
        }
    }

    /// Publish a reserved descriptor as open with `flags`. The release ordering makes the
    /// payload libc wrote while it held the reservation visible with the number.
    pub fn commit(&self, fd: i32, flags: u32) -> isize {
        let Some(index) = index(fd) else {
            return FD_INVALID;
        };
        if flags & !FLAGS != 0 {
            return FD_INVALID;
        }
        match self.slots[index].compare_exchange(
            RESERVED,
            OPEN | flags,
            Ordering::Release,
            Ordering::Relaxed,
        ) {
            Ok(_) => 0,
            Err(_) => FD_STATE,
        }
    }

    /// Free a descriptor that is reserved (an open that failed) or closing and idle (the end
    /// of a close). Returns the slot's former word, or `FD_STATE` if it was already free.
    pub fn release(&self, fd: i32) -> isize {
        let Some(index) = index(fd) else {
            return FD_INVALID;
        };
        let previous = self.slots[index].swap(FREE, Ordering::AcqRel);
        if previous & STATE_MASK == FREE {
            FD_STATE
        } else {
            previous as isize
        }
    }

    /// The slot word: state in the low bits, flags above. `FD_INVALID` off the table.
    pub fn word(&self, fd: i32) -> isize {
        match index(fd) {
            Some(index) => self.slots[index].load(Ordering::Acquire) as isize,
            None => FD_INVALID,
        }
    }

    /// Replace the `mask` flag bits of an open descriptor with `value`'s. Returns the former
    /// word, or `FD_STATE` if the descriptor is not open.
    pub fn set_flags(&self, fd: i32, mask: u32, value: u32) -> isize {
        let Some(index) = index(fd) else {
            return FD_INVALID;
        };
        if (mask | value) & !FLAGS != 0 {
            return FD_INVALID;
        }
        match self.slots[index].fetch_update(Ordering::AcqRel, Ordering::Acquire, |word| {
            (word & STATE_MASK == OPEN).then_some((word & !mask) | (value & mask))
        }) {
            Ok(previous) => previous as isize,
            Err(_) => FD_STATE,
        }
    }

    /// Pin an open descriptor for one operation. Returns 0, or `FD_STATE` if it is not open
    /// (free, reserved, or closing) or already has 65535 operations in flight.
    pub fn enter(&self, fd: i32) -> isize {
        let Some(index) = index(fd) else {
            return FD_INVALID;
        };
        match self.slots[index].fetch_update(Ordering::Acquire, Ordering::Acquire, |word| {
            (word & STATE_MASK == OPEN && busy(word) < 0xffff).then(|| word + BUSY_ONE)
        }) {
            Ok(_) => 0,
            Err(_) => FD_STATE,
        }
    }

    /// Unpin. Returns `FD_LAST` when this was the last operation on a closing descriptor:
    /// the caller must now tear it down and `release` it. Otherwise 0.
    pub fn leave(&self, fd: i32) -> isize {
        let Some(index) = index(fd) else {
            return FD_INVALID;
        };
        match self.slots[index].fetch_update(Ordering::AcqRel, Ordering::Acquire, |word| {
            (busy(word) > 0).then(|| word - BUSY_ONE)
        }) {
            Ok(previous) if previous & STATE_MASK == CLOSING && busy(previous) == 1 => FD_LAST,
            Ok(_) => 0,
            Err(_) => FD_STATE,
        }
    }

    /// Mark an open descriptor closing. Returns `FD_LAST` if nothing is in flight, so the
    /// caller tears it down now; 0 if the last operation to `leave` will; `FD_STATE` if it
    /// was not open.
    pub fn close_begin(&self, fd: i32) -> isize {
        let Some(index) = index(fd) else {
            return FD_INVALID;
        };
        match self.slots[index].fetch_update(Ordering::AcqRel, Ordering::Acquire, |word| {
            (word & STATE_MASK == OPEN).then_some((word & !STATE_MASK) | CLOSING)
        }) {
            Ok(previous) if busy(previous) == 0 => FD_LAST,
            Ok(_) => 0,
            Err(_) => FD_STATE,
        }
    }

    /// Take an open descriptor with nothing in flight back to reserved, keeping its number
    /// (dup2 replacing a target in place). Its flags are dropped; `commit` sets new ones.
    /// `FD_STATE` if it is not open or is in use.
    pub fn claim_idle(&self, fd: i32) -> isize {
        let Some(index) = index(fd) else {
            return FD_INVALID;
        };
        match self.slots[index].fetch_update(Ordering::AcqRel, Ordering::Acquire, |word| {
            (word & STATE_MASK == OPEN && busy(word) == 0).then_some(RESERVED)
        }) {
            Ok(_) => 0,
            Err(_) => FD_STATE,
        }
    }
}

impl Default for FdTable {
    fn default() -> Self {
        Self::new()
    }
}

/// True when a slot word (from [`FdTable::word`]) names an open descriptor.
pub const fn is_open(word: isize) -> bool {
    word >= 0 && (word as u32) & STATE_MASK == OPEN
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn reservation_is_lowest_free_and_exact_claims_respect_state() {
        let table = FdTable::new();
        assert_eq!(table.reserve(3), 3);
        assert_eq!(table.reserve(3), 4);
        assert_eq!(table.reserve(0), 0);
        assert_eq!(table.commit(3, FLAG_CLOEXEC), 0);
        assert!(is_open(table.word(3)));
        assert!(!is_open(table.word(4)));
        assert_eq!(table.release(4), RESERVED as isize);
        assert_eq!(table.reserve(3), 4);
        assert_eq!(table.reserve_exact(3), FD_STATE);
        assert_eq!(table.reserve_exact(9), 9);
        assert_eq!(table.reserve_exact(64), FD_INVALID);
        assert_eq!(table.reserve_exact(-1), FD_INVALID);
        assert_eq!(table.commit(9, 1 << 20), FD_INVALID);
        assert_eq!(table.commit(5, 0), FD_STATE);
        assert_eq!(table.release(5), FD_STATE);
        assert_eq!(table.reserve(70), FD_FULL);
        assert_eq!(table.reserve(-5), 1);
    }

    #[test]
    fn flags_change_only_on_open_descriptors_and_free_with_them() {
        let table = FdTable::new();
        assert_eq!(table.reserve(0), 0);
        assert_eq!(table.set_flags(0, FLAG_CLOEXEC, FLAG_CLOEXEC), FD_STATE);
        assert_eq!(table.commit(0, FLAG_PIPE), 0);
        assert_eq!(
            table.set_flags(0, FLAG_NONBLOCK, FLAG_NONBLOCK),
            (OPEN | FLAG_PIPE) as isize
        );
        assert_eq!(
            table.set_flags(0, FLAG_PIPE, 0),
            (OPEN | FLAG_PIPE | FLAG_NONBLOCK) as isize
        );
        assert_eq!(table.word(0), (OPEN | FLAG_NONBLOCK) as isize);
        assert_eq!(table.set_flags(0, 1 << 3, 0), FD_INVALID);
        assert_eq!(table.release(0), (OPEN | FLAG_NONBLOCK) as isize);
        assert_eq!(table.reserve(0), 0);
        assert_eq!(table.commit(0, 0), 0);
        assert_eq!(
            table.word(0),
            OPEN as isize,
            "a reused number starts with no flags"
        );
    }

    #[test]
    fn a_close_waits_for_operations_in_flight_and_the_last_one_tears_down() {
        let table = FdTable::new();
        assert_eq!(table.reserve(3), 3);
        assert_eq!(table.enter(3), FD_STATE, "a reserved number cannot be used");
        assert_eq!(table.commit(3, FLAG_PIPE), 0);
        assert_eq!(table.enter(3), 0);
        assert_eq!(table.enter(3), 0);
        assert_eq!(
            table.claim_idle(3),
            FD_STATE,
            "dup2 cannot replace a busy descriptor"
        );
        assert_eq!(table.close_begin(3), 0, "two operations are in flight");
        assert_eq!(table.close_begin(3), FD_STATE);
        assert_eq!(
            table.enter(3),
            FD_STATE,
            "nothing new enters a closing descriptor"
        );
        assert_eq!(table.reserve_exact(3), FD_STATE);
        assert_eq!(table.reserve(3), 4, "its number is not reused yet");
        assert!(!is_open(table.word(3)));
        assert_eq!(table.leave(3), 0);
        assert_eq!(table.leave(3), FD_LAST);
        assert_eq!(table.leave(3), FD_STATE);
        assert!(table.release(3) >= 0);
        assert_eq!(table.reserve(3), 3);
        assert_eq!(table.commit(3, 0), 0);
        assert_eq!(
            table.close_begin(3),
            FD_LAST,
            "an idle close tears down at once"
        );
        assert!(table.release(3) >= 0);
        assert_eq!(table.reserve_exact(3), 3);
        assert_eq!(table.commit(3, FLAG_CLOEXEC), 0);
        assert_eq!(table.claim_idle(3), 0);
        assert_eq!(
            table.word(3),
            RESERVED as isize,
            "a replaced target keeps its number"
        );
        assert_eq!(table.commit(3, 0), 0);
    }

    #[test]
    fn concurrent_use_and_close_tear_down_exactly_once() {
        for _ in 0..200 {
            let table = Arc::new(FdTable::new());
            assert_eq!(table.reserve(0), 0);
            assert_eq!(table.commit(0, 0), 0);
            let lasts = Arc::new(AtomicU32::new(0));
            let users: std::vec::Vec<_> = (0..4)
                .map(|_| {
                    let table = table.clone();
                    let lasts = lasts.clone();
                    thread::spawn(move || {
                        while table.enter(0) == 0 {
                            if table.leave(0) == FD_LAST {
                                lasts.fetch_add(1, Ordering::AcqRel);
                            }
                        }
                    })
                })
                .collect();
            if table.close_begin(0) == FD_LAST {
                lasts.fetch_add(1, Ordering::AcqRel);
            }
            for user in users {
                user.join().unwrap();
            }
            assert_eq!(lasts.load(Ordering::Acquire), 1);
            assert_eq!(table.word(0) as u32 & STATE_MASK, CLOSING);
            assert_eq!(busy(table.word(0) as u32), 0);
        }
    }

    #[test]
    fn concurrent_open_and_close_storms_never_share_a_number() {
        let table = Arc::new(FdTable::new());
        let owners: Arc<std::vec::Vec<AtomicU32>> =
            Arc::new((0..FD_SLOTS).map(|_| AtomicU32::new(0)).collect());
        let workers: std::vec::Vec<_> = (1..=8u32)
            .map(|worker| {
                let table = table.clone();
                let owners = owners.clone();
                thread::spawn(move || {
                    let mut held = std::vec::Vec::new();
                    for round in 0..4000u32 {
                        if held.len() < 6 && round % 3 != 2 {
                            let fd = table.reserve(3);
                            if fd == FD_FULL {
                                continue;
                            }
                            let fd = fd as i32;
                            // Nobody else may hold this number while we do.
                            assert_eq!(owners[fd as usize].swap(worker, Ordering::AcqRel), 0);
                            assert_eq!(table.commit(fd, 0), 0);
                            held.push(fd);
                        } else if let Some(fd) = held.pop() {
                            assert_eq!(owners[fd as usize].swap(0, Ordering::AcqRel), worker);
                            assert!(table.release(fd) >= 0);
                        }
                    }
                    for fd in held {
                        assert_eq!(owners[fd as usize].swap(0, Ordering::AcqRel), worker);
                        assert!(table.release(fd) >= 0);
                    }
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
        for fd in 0..FD_SLOTS as i32 {
            assert_eq!(table.word(fd), FREE as isize);
        }
    }
}
