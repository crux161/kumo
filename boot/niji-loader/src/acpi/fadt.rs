//J994_r61_001
//! The FADT's Arm boot flags: how the firmware wants PSCI to be called (ACPI 6.3 §5.2.9.4).

use super::{AcpiError, DescriptionTable};

/// `ARM_BOOT_ARCH` came with ACPI 5.1. A shorter table says nothing about PSCI.
const ARM_BOOT_ARCH: usize = 129;
const PSCI_COMPLIANT: u16 = 1 << 0;
const PSCI_USE_HVC: u16 = 1 << 1;

/// Whether a checksum-valid FADT asks for `hvc` (true) or `smc` (false) as PSCI's instruction;
/// `Ok(None)` if it does not promise PSCI.
pub fn psci_uses_hvc(bytes: &[u8]) -> Result<Option<bool>, AcpiError> {
    let table = DescriptionTable::parse(bytes)?;
    if table.header().signature != *b"FACP" {
        return Err(AcpiError::InvalidSdtSignature {
            expected: *b"FACP",
            found: table.header().signature,
        });
    }
    let Some(&[low, high]) = table.bytes().get(ARM_BOOT_ARCH..ARM_BOOT_ARCH + 2) else {
        return Ok(None);
    };
    let flags = u16::from_le_bytes([low, high]);
    Ok((flags & PSCI_COMPLIANT != 0).then_some(flags & PSCI_USE_HVC != 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fadt<const N: usize>(flags: u16) -> [u8; N] {
        let mut bytes = [0u8; N];
        bytes[..4].copy_from_slice(b"FACP");
        bytes[4..8].copy_from_slice(&(N as u32).to_le_bytes());
        if N > ARM_BOOT_ARCH + 1 {
            bytes[ARM_BOOT_ARCH..ARM_BOOT_ARCH + 2].copy_from_slice(&flags.to_le_bytes());
        }
        let sum = bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte));
        bytes[9] = 0u8.wrapping_sub(sum);
        bytes
    }

    #[test]
    fn the_flags_name_the_instruction_only_with_psci() {
        assert_eq!(psci_uses_hvc(&fadt::<276>(0b11)), Ok(Some(true)));
        assert_eq!(psci_uses_hvc(&fadt::<276>(0b01)), Ok(Some(false)));
        assert_eq!(psci_uses_hvc(&fadt::<276>(0b10)), Ok(None));
        assert_eq!(psci_uses_hvc(&fadt::<276>(0)), Ok(None));
    }

    #[test]
    fn a_table_too_old_for_the_flags_says_nothing() {
        assert_eq!(psci_uses_hvc(&fadt::<116>(0b11)), Ok(None));
    }

    #[test]
    fn another_table_or_a_bad_checksum_is_an_error() {
        let mut bytes = fadt::<276>(0b11);
        bytes[200] ^= 1;
        assert!(psci_uses_hvc(&bytes).is_err());
        let mut bytes = fadt::<276>(0b11);
        bytes[..4].copy_from_slice(b"APIC");
        assert!(psci_uses_hvc(&bytes).is_err());
    }
}
