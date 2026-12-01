//J971_r37_010
//! A boot RTC anchor plus the architecture's existing monotonic clock. — KESTREL
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use kumo_abi::BootInfo;

static PRESENT: AtomicBool = AtomicBool::new(false);
static UNIX_ANCHOR: AtomicU64 = AtomicU64::new(0);
static MONOTONIC_ANCHOR: AtomicU64 = AtomicU64::new(0);

/// Called once, after validating the loader and before publishing user processes.
pub(crate) fn initialize(boot: &BootInfo) {
    if boot.has_realtime() {
        UNIX_ANCHOR.store(boot.realtime_nanos, Ordering::Relaxed);
        MONOTONIC_ANCHOR.store(kumo_hal::active::monotonic_nanos(), Ordering::Relaxed);
        PRESENT.store(true, Ordering::Release);
    }
}

fn anchored_time(unix: u64, monotonic: u64, now: u64) -> Option<u64> {
    unix.checked_add(now.checked_sub(monotonic)?)
}

pub(crate) fn realtime_nanos() -> Option<u64> {
    if !PRESENT.load(Ordering::Acquire) {
        return None;
    }
    anchored_time(
        UNIX_ANCHOR.load(Ordering::Relaxed),
        MONOTONIC_ANCHOR.load(Ordering::Relaxed),
        kumo_hal::active::monotonic_nanos(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtc_anchor_preserves_epoch_and_monotonic_elapsed_time() {
        assert_eq!(
            anchored_time(1_795_000_000_000_000_000, 8_000, 9_234),
            Some(1_795_000_000_000_001_234)
        );
        assert_eq!(anchored_time(0, 900, 901), Some(1));
        assert_eq!(anchored_time(u64::MAX, 0, 1), None);
        assert_eq!(anchored_time(7, 20, 19), None);
    }
}
