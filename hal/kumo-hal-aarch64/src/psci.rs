//J994_r61_001
//! PSCI, the firmware interface that powers an Arm machine off and resets it.
//!
//! The firmware says which instruction reaches it. On the boards KUMO knows that is `smc`; a
//! virtual machine without EL3 (QEMU's `virt`) wants `hvc`, and there `smc` is undefined.

use core::sync::atomic::{AtomicBool, Ordering};

use kumo_fdt::{string_value, Fdt};

const SYSTEM_OFF: u64 = 0x8400_0008;
const SYSTEM_RESET: u64 = 0x8400_0009;

/// The instruction that calls PSCI.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PsciConduit {
    Smc,
    Hvc,
}

impl PsciConduit {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Smc => "smc",
            Self::Hvc => "hvc",
        }
    }
}

/// `smc` until the boot path finds what the firmware asks for.
static USE_HVC: AtomicBool = AtomicBool::new(false);

pub fn set_psci_conduit(conduit: PsciConduit) {
    USE_HVC.store(conduit == PsciConduit::Hvc, Ordering::Relaxed);
}

/// What the `method` of a device tree's `/psci` node asks for.
pub fn psci_conduit_from_fdt(bytes: &[u8]) -> Option<PsciConduit> {
    let node = Fdt::new(bytes)?.root()?.child(b"psci")?;
    match string_value(node.property(b"method")?) {
        b"smc" => Some(PsciConduit::Smc),
        b"hvc" => Some(PsciConduit::Hvc),
        _ => None,
    }
}

/// Call a PSCI function that takes no arguments. SMCCC lets it change x0 to x17.
#[cfg(target_os = "none")]
fn call(function: u64) {
    macro_rules! conduit {
        ($instruction:literal) => {
            // SAFETY: the firmware named this instruction, and the two functions used here
            // either end this machine or decline without touching memory.
            unsafe {
                core::arch::asm!(
                    $instruction,
                    inout("x0") function => _,
                    out("x1") _, out("x2") _, out("x3") _, out("x4") _, out("x5") _, out("x6") _,
                    out("x7") _, out("x8") _, out("x9") _, out("x10") _, out("x11") _,
                    out("x12") _, out("x13") _, out("x14") _, out("x15") _, out("x16") _,
                    out("x17") _,
                    options(nostack),
                )
            }
        };
    }
    if USE_HVC.load(Ordering::Relaxed) {
        conduit!("hvc #0")
    } else {
        conduit!("smc #0")
    }
}

/// On a host there is no firmware: every call is declined.
#[cfg(not(target_os = "none"))]
fn call(_function: u64) {}

/// Reset the machine. Used by the shell's `reboot`, so a netbooted development loop never needs
/// the power switch. Returns only if the firmware declines; the caller then keeps running.
pub fn system_reset() {
    call(SYSTEM_RESET);
}

/// Power the machine off. Returns only if the firmware declines or does not implement it, in which
/// case the caller should fall back to [`crate::halt_cpu`]: a board that cannot cut its own power
/// can still be brought to a full stop.
pub fn system_off() {
    call(SYSTEM_OFF);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_boards_device_trees_ask_for_smc() {
        for dtb in [
            &include_bytes!("../../../rk3588-orangepi-5-plus.dtb")[..],
            &include_bytes!("../../../sc8280xp-lenovo-thinkpad-x13s.dtb")[..],
        ] {
            assert_eq!(psci_conduit_from_fdt(dtb), Some(PsciConduit::Smc));
        }
    }

    #[test]
    fn only_the_method_property_decides() {
        let dtb = include_bytes!("../../../rk3588-orangepi-5-plus.dtb");
        let tree = Fdt::new(dtb).unwrap();
        let node = tree.root().unwrap().child(b"psci").unwrap();
        let method = node.property(b"method").unwrap();
        let at = method.as_ptr() as usize - dtb.as_ptr() as usize;
        for (method, wanted) in [(b"hvc\0", Some(PsciConduit::Hvc)), (b"abc\0", None)] {
            let mut changed = dtb.to_vec();
            changed[at..at + 4].copy_from_slice(method);
            assert_eq!(psci_conduit_from_fdt(&changed), wanted);
        }
        assert_eq!(psci_conduit_from_fdt(&dtb[..100]), None);
    }
}
