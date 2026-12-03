//J976_r43_001
//! Process-wide native signal state (PLAN/030 NR1c).
//!
//! This holds the disposition table, the pending set, the gating mask the delivery path
//! honors, and the initial mask from the launch record. Libc compiles this file into its one
//! owner (relibc-check.sh stages it verbatim). Bare programs own it directly. Delivery
//! mechanics stay with the adapters: the handler thread, the kernel fault entry, per-thread
//! masks and alternate stacks. This state holds no capability and performs no syscall.

use core::sync::atomic::{AtomicU64, Ordering};

/// Signals are numbered 1..=64. Index 0 is unused, so an index is the signal number.
pub const SIGNAL_SLOTS: usize = 65;
pub const SIGKILL: u32 = 9;
pub const SIGSTOP: u32 = 19;
/// `SA_RESETHAND` (Linux/musl value): the handler reverts to SIG_DFL when it is delivered.
pub const SA_RESETHAND: u64 = 0x8000_0000;
pub const SIG_DFL: u64 = 0;
pub const SIG_IGN: u64 = 1;
pub const UNBLOCKABLE: u64 = bit(SIGKILL) | bit(SIGSTOP);

/// v1 error code: the signal number is out of range, or the action cannot be changed.
pub const INVALID_SIGNAL: isize = -5;

/// `__kumo_rt_signal_mask_v1` operations.
pub const MASK_INITIAL: u32 = 0;
pub const MASK_ACTIVE: u32 = 1;
pub const MASK_SET_ACTIVE: u32 = 2;

/// `__kumo_rt_signal_pending_v1` operations.
pub const PENDING_QUERY: u32 = 0;
pub const PENDING_RAISE: u32 = 1;
pub const PENDING_TAKE_READY: u32 = 2;

/// The bit for `sig` in every mask and set here: bit `sig - 1`, as in a Linux `sigset_t`.
pub const fn bit(sig: u32) -> u64 {
    if sig == 0 || sig >= SIGNAL_SLOTS as u32 {
        0
    } else {
        1 << (sig - 1)
    }
}

/// One disposition. `handler` is SIG_DFL (0), SIG_IGN (1) or a handler address.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SignalAction {
    pub handler: u64,
    pub flags: u64,
    pub mask: u64,
}

pub struct SignalState {
    handler: [AtomicU64; SIGNAL_SLOTS],
    flags: [AtomicU64; SIGNAL_SLOTS],
    mask: [AtomicU64; SIGNAL_SLOTS],
    initial: AtomicU64,
    active: AtomicU64,
    pending: AtomicU64,
}

fn valid(sig: u32) -> bool {
    sig != 0 && (sig as usize) < SIGNAL_SLOTS
}

impl SignalState {
    pub const fn new() -> Self {
        Self {
            handler: [const { AtomicU64::new(SIG_DFL) }; SIGNAL_SLOTS],
            flags: [const { AtomicU64::new(0) }; SIGNAL_SLOTS],
            mask: [const { AtomicU64::new(0) }; SIGNAL_SLOTS],
            initial: AtomicU64::new(0),
            active: AtomicU64::new(0),
            pending: AtomicU64::new(0),
        }
    }

    /// Read `sig`'s action. A writer publishes flags and mask before the handler (Release).
    /// A reader that sees the new handler (Acquire) therefore also sees its flags and mask.
    pub fn action(&self, sig: u32) -> Option<SignalAction> {
        if !valid(sig) {
            return None;
        }
        let i = sig as usize;
        let handler = self.handler[i].load(Ordering::Acquire);
        Some(SignalAction {
            handler,
            flags: self.flags[i].load(Ordering::Acquire),
            mask: self.mask[i].load(Ordering::Acquire),
        })
    }

    /// Replace `sig`'s action and return the previous one. SIGKILL and SIGSTOP keep SIG_DFL.
    pub fn set_action(&self, sig: u32, new: SignalAction) -> Option<SignalAction> {
        if !valid(sig) || sig == SIGKILL || sig == SIGSTOP {
            return None;
        }
        let old = self.action(sig)?;
        let i = sig as usize;
        self.flags[i].store(new.flags, Ordering::Release);
        self.mask[i].store(new.mask, Ordering::Release);
        self.handler[i].store(new.handler, Ordering::Release);
        Some(old)
    }

    /// The action to run for one delivery of `sig`, now. A one-shot (`SA_RESETHAND`) handler
    /// reverts to SIG_DFL in the same step, so two concurrent deliveries cannot both run it.
    pub fn take_for_delivery(&self, sig: u32) -> Option<SignalAction> {
        if !valid(sig) {
            return None;
        }
        let i = sig as usize;
        loop {
            let current = self.action(sig)?;
            if current.handler <= SIG_IGN || current.flags & SA_RESETHAND == 0 {
                return Some(current);
            }
            if self.handler[i]
                .compare_exchange(
                    current.handler,
                    SIG_DFL,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
            {
                return Some(current);
            }
        }
    }

    /// The signals this process catches (a handler is installed) and ignores (SIG_IGN).
    pub fn dispositions(&self) -> (u64, u64) {
        let (mut caught, mut ignored) = (0, 0);
        for sig in 1..SIGNAL_SLOTS as u32 {
            match self.handler[sig as usize].load(Ordering::Acquire) {
                SIG_DFL => {}
                SIG_IGN => ignored |= bit(sig),
                _ => caught |= bit(sig),
            }
        }
        (caught, ignored)
    }

    /// Commit the launch record's signal state, before application code runs. The mask
    /// becomes both the initial and the gating mask. The ignored set becomes SIG_IGN
    /// dispositions. Bits for SIGKILL and SIGSTOP are dropped from both. Returns the mask
    /// that was committed.
    pub fn startup(&self, mask: u64, ignored: u64) -> u64 {
        let mask = mask & !UNBLOCKABLE;
        self.initial.store(mask, Ordering::Release);
        self.active.store(mask, Ordering::Release);
        for sig in 1..SIGNAL_SLOTS as u32 {
            if ignored & bit(sig) != 0 && sig != SIGKILL && sig != SIGSTOP {
                self.handler[sig as usize].store(SIG_IGN, Ordering::Release);
            }
        }
        mask
    }

    pub fn initial_mask(&self) -> u64 {
        self.initial.load(Ordering::Acquire)
    }

    pub fn active_mask(&self) -> u64 {
        self.active.load(Ordering::Acquire)
    }

    /// Replace the gating mask and return the previous one. SIGKILL and SIGSTOP stay unblocked.
    pub fn set_active_mask(&self, mask: u64) -> u64 {
        self.active.swap(mask & !UNBLOCKABLE, Ordering::AcqRel)
    }

    pub fn pending(&self) -> u64 {
        self.pending.load(Ordering::Acquire)
    }

    /// Mark signals pending, returning the new set. Standard signals coalesce.
    pub fn raise(&self, bits: u64) -> u64 {
        self.pending.fetch_or(bits, Ordering::AcqRel) | bits
    }

    /// Remove and return every pending signal the gating mask does not block. A signal is
    /// handed out once even when several threads take at the same time.
    pub fn take_ready(&self) -> u64 {
        let mut old = self.pending.load(Ordering::Acquire);
        loop {
            let ready = old & !self.active.load(Ordering::Acquire);
            if ready == 0 {
                return 0;
            }
            match self.pending.compare_exchange_weak(
                old,
                old & !ready,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return ready,
                Err(current) => old = current,
            }
        }
    }
}

impl Default for SignalState {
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

    const SIGUSR1: u32 = 10;
    const SIGUSR2: u32 = 12;

    #[test]
    fn actions_round_trip_and_reject_uncatchable_or_out_of_range_signals() {
        let state = SignalState::new();
        let action = SignalAction {
            handler: 0x4000,
            flags: 4,
            mask: bit(SIGUSR2),
        };
        assert_eq!(
            state.set_action(SIGUSR1, action),
            Some(SignalAction::default())
        );
        assert_eq!(state.action(SIGUSR1), Some(action));
        for sig in [0, SIGKILL, SIGSTOP, 65, u32::MAX] {
            assert_eq!(state.set_action(sig, action), None);
        }
        assert_eq!(state.action(SIGKILL), Some(SignalAction::default()));
        assert_eq!(state.action(0), None);
        assert_eq!(state.action(64), Some(SignalAction::default()));
    }

    #[test]
    fn one_shot_handlers_run_once_under_concurrent_delivery() {
        let state = Arc::new(SignalState::new());
        for _ in 0..200 {
            state.set_action(
                SIGUSR1,
                SignalAction {
                    handler: 0x5000,
                    flags: SA_RESETHAND,
                    mask: 0,
                },
            );
            let threads: std::vec::Vec<_> = (0..4)
                .map(|_| {
                    let state = state.clone();
                    thread::spawn(move || {
                        state.take_for_delivery(SIGUSR1).unwrap().handler == 0x5000
                    })
                })
                .collect();
            let ran = threads
                .into_iter()
                .map(|t| t.join().unwrap())
                .filter(|ran| *ran)
                .count();
            assert_eq!(ran, 1);
            assert_eq!(state.action(SIGUSR1).unwrap().handler, SIG_DFL);
        }
        state.set_action(
            SIGUSR2,
            SignalAction {
                handler: 0x6000,
                flags: 0,
                mask: 0,
            },
        );
        assert_eq!(state.take_for_delivery(SIGUSR2).unwrap().handler, 0x6000);
        assert_eq!(state.action(SIGUSR2).unwrap().handler, 0x6000);
    }

    #[test]
    fn startup_commits_masks_and_ignored_dispositions_without_uncatchables() {
        let state = SignalState::new();
        let all = u64::MAX;
        assert_eq!(
            state.startup(all, bit(SIGUSR2) | bit(SIGKILL) | bit(SIGSTOP)),
            all & !UNBLOCKABLE
        );
        assert_eq!(state.initial_mask(), all & !UNBLOCKABLE);
        assert_eq!(state.active_mask(), all & !UNBLOCKABLE);
        assert_eq!(state.dispositions(), (0, bit(SIGUSR2)));
        assert_eq!(state.action(SIGKILL).unwrap().handler, SIG_DFL);
        state.set_action(
            SIGUSR1,
            SignalAction {
                handler: 0x7000,
                ..Default::default()
            },
        );
        assert_eq!(state.dispositions(), (bit(SIGUSR1), bit(SIGUSR2)));
    }

    #[test]
    fn pending_signals_wait_for_the_gating_mask_and_are_taken_once() {
        let state = Arc::new(SignalState::new());
        assert_eq!(state.set_active_mask(bit(SIGUSR1) | UNBLOCKABLE), 0);
        assert_eq!(state.active_mask(), bit(SIGUSR1));
        assert_eq!(
            state.raise(bit(SIGUSR1) | bit(SIGUSR2)),
            bit(SIGUSR1) | bit(SIGUSR2)
        );
        assert_eq!(state.take_ready(), bit(SIGUSR2));
        assert_eq!(state.pending(), bit(SIGUSR1));
        assert_eq!(state.take_ready(), 0);
        state.set_active_mask(0);
        let takers: std::vec::Vec<_> = (0..4)
            .map(|_| {
                let state = state.clone();
                thread::spawn(move || state.take_ready())
            })
            .collect();
        let taken: std::vec::Vec<u64> = takers.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(
            taken.iter().filter(|bits| **bits == bit(SIGUSR1)).count(),
            1
        );
        assert_eq!(taken.iter().fold(0, |all, bits| all | bits), bit(SIGUSR1));
        assert_eq!(state.pending(), 0);
    }
}
