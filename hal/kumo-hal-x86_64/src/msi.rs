//J987_r54_001
#![cfg_attr(not(target_os = "none"), allow(dead_code))]

//! Message-signalled device interrupts on the local APIC.
//!
//! A PCI function's MSI-X entry writes a vector number to the local APIC, so no I/O APIC route or
//! firmware interrupt table is involved. The shared kernel knows each vector as its IRQ number,
//! [`kumo_abi::sys::x86_msi`] names the range, and Sora programs the messages.
//!
//! The kernel masks a line when it fires and unmasks it when the driver completes it. A message
//! has no level to hold, so one that arrives in between would be lost. It is latched here instead
//! and raised again by a self-IPI at unmask, which is what an MSI-X pending bit does.

use core::sync::atomic::{AtomicU32, Ordering};
use kumo_abi::sys::x86_msi;

/// The lines' state, one bit per vector. One CPU, and interrupts are off in the handler and in
/// system calls, so relaxed single operations are enough.
struct Lines {
    configured: AtomicU32,
    masked: AtomicU32,
    pending: AtomicU32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Arrival {
    /// Not one of these vectors.
    Foreign,
    /// Nobody bound it, or its driver has not completed the last one (then it is latched).
    Held,
    Deliver,
}

impl Lines {
    const fn new() -> Self {
        Self {
            configured: AtomicU32::new(0),
            masked: AtomicU32::new(0),
            pending: AtomicU32::new(0),
        }
    }

    fn bit(irq: u32) -> Option<u32> {
        (x86_msi::FIRST_VECTOR..=x86_msi::LAST_VECTOR)
            .contains(&irq)
            .then(|| 1 << (irq - x86_msi::FIRST_VECTOR))
    }

    fn configure(&self, irq: u32) -> bool {
        let Some(bit) = Self::bit(irq) else {
            return false;
        };
        self.pending.fetch_and(!bit, Ordering::Relaxed);
        self.masked.fetch_and(!bit, Ordering::Relaxed);
        self.configured.fetch_or(bit, Ordering::Relaxed);
        true
    }

    fn mask(&self, irq: u32) -> bool {
        let Some(bit) = Self::bit(irq) else {
            return false;
        };
        self.masked.fetch_or(bit, Ordering::Relaxed);
        true
    }

    /// `None` for a foreign line, else whether a latched message must be raised again.
    fn unmask(&self, irq: u32) -> Option<bool> {
        let bit = Self::bit(irq)?;
        self.masked.fetch_and(!bit, Ordering::Relaxed);
        Some(self.pending.fetch_and(!bit, Ordering::Relaxed) & bit != 0)
    }

    fn arrive(&self, irq: u32) -> Arrival {
        let Some(bit) = Self::bit(irq) else {
            return Arrival::Foreign;
        };
        if self.configured.load(Ordering::Relaxed) & bit == 0 {
            return Arrival::Held;
        }
        if self.masked.load(Ordering::Relaxed) & bit != 0 {
            self.pending.fetch_or(bit, Ordering::Relaxed);
            return Arrival::Held;
        }
        Arrival::Deliver
    }
}

static LINES: Lines = Lines::new();

pub(crate) fn configure(irq: u32) -> bool {
    LINES.configure(irq)
}

pub(crate) fn mask(irq: u32) -> bool {
    LINES.mask(irq)
}

pub(crate) fn unmask(irq: u32) -> bool {
    match LINES.unmask(irq) {
        None => false,
        Some(raise) => {
            #[cfg(target_os = "none")]
            if raise {
                crate::local_apic::raise_self(irq as u8);
            }
            let _ = raise;
            true
        }
    }
}

/// Acknowledge a device vector, then hand it to the kernel's interrupt hook, which masks it and
/// may switch threads (so the EOI comes first, as for the timer).
#[cfg(target_os = "none")]
pub(crate) fn handle(vector: u8) -> bool {
    let arrival = LINES.arrive(u32::from(vector));
    if arrival == Arrival::Foreign {
        return false;
    }
    crate::local_apic::acknowledge_external();
    if arrival == Arrival::Deliver {
        crate::run_interrupt_hook(u32::from(vector));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const IRQ: u32 = x86_msi::FIRST_VECTOR;

    #[test]
    fn only_the_device_vectors_are_lines() {
        let lines = Lines::new();
        for irq in [0, 27, 0x31, 0x3f, 0x80, u32::MAX] {
            assert!(!lines.configure(irq));
            assert!(!lines.mask(irq));
            assert_eq!(lines.unmask(irq), None);
            assert_eq!(lines.arrive(irq), Arrival::Foreign);
        }
        assert!(lines.configure(x86_msi::LAST_VECTOR));
    }

    #[test]
    fn an_unbound_vector_is_acknowledged_but_not_delivered() {
        let lines = Lines::new();
        assert_eq!(lines.arrive(IRQ), Arrival::Held);
        lines.configure(IRQ);
        assert_eq!(lines.arrive(IRQ), Arrival::Deliver);
        assert_eq!(lines.arrive(IRQ + 1), Arrival::Held);
    }

    #[test]
    fn a_message_behind_the_mask_is_raised_once_at_unmask() {
        let lines = Lines::new();
        lines.configure(IRQ);
        lines.mask(IRQ);
        assert_eq!(lines.arrive(IRQ), Arrival::Held);
        assert_eq!(lines.arrive(IRQ), Arrival::Held);
        assert_eq!(lines.unmask(IRQ), Some(true));
        assert_eq!(lines.arrive(IRQ), Arrival::Deliver);
        assert_eq!(lines.unmask(IRQ), Some(false));
    }

    #[test]
    fn a_new_binding_does_not_inherit_the_last_ones_state() {
        let lines = Lines::new();
        lines.configure(IRQ);
        lines.mask(IRQ);
        lines.arrive(IRQ);
        lines.configure(IRQ);
        assert_eq!(lines.arrive(IRQ), Arrival::Deliver);
        assert_eq!(lines.unmask(IRQ), Some(false));
    }
}
