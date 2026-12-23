//J994_r61_001
//! Which instruction this machine's firmware wants for PSCI: its device tree's word, else its
//! ACPI tables'. Read before the kernel changes the page tables, while the firmware's own map of
//! those tables still holds.

use kumo_abi::{BootInfo, MemRegion, MemRegionKind};
use kumo_hal::active::{psci_conduit_from_fdt, PsciConduit};
use niji_loader::acpi::{fadt, RootTable, Rsdp, SdtHeader, RSDP_V2_MIN_LEN, SDT_HEADER_LEN};

const MAX_TABLE_BYTES: usize = 1 << 20;

/// `length` bytes of firmware tables at `address`, if the memory map says they are that.
///
/// # Safety
/// The regions must describe memory that is mapped at its physical address.
unsafe fn table_bytes(address: u64, length: usize, regions: &[MemRegion]) -> Option<&'static [u8]> {
    let end = address.checked_add(length as u64)?;
    let known = regions.iter().any(|region| {
        region.kind == MemRegionKind::Acpi
            && region.range.start <= address
            && end <= region.range.end()
    });
    // SAFETY: inside one region of ACPI tables, which the caller says is mapped.
    (address != 0 && known)
        .then(|| unsafe { core::slice::from_raw_parts(address as *const u8, length) })
}

/// # Safety
/// As for [`table_bytes`].
unsafe fn description_table(address: u64, regions: &[MemRegion]) -> Option<&'static [u8]> {
    let header = unsafe { table_bytes(address, SDT_HEADER_LEN, regions) }?;
    let length = SdtHeader::parse(header).ok()?.length;
    (length <= MAX_TABLE_BYTES)
        .then(|| unsafe { table_bytes(address, length, regions) })
        .flatten()
}

/// # Safety
/// As for [`table_bytes`].
unsafe fn from_acpi(rsdp: u64, regions: &[MemRegion]) -> Option<PsciConduit> {
    let rsdp = Rsdp::parse(unsafe { table_bytes(rsdp, RSDP_V2_MIN_LEN, regions) }?).ok()?;
    let root = rsdp.root_address();
    let bytes = unsafe { description_table(root.physical_address, regions) }?;
    let fadt = RootTable::parse(bytes, root.kind)
        .ok()?
        .entries()
        .filter_map(|address| unsafe { description_table(address, regions) })
        .find(|table| table.starts_with(b"FACP"))?;
    Some(match fadt::psci_uses_hvc(fadt).ok()?? {
        true => PsciConduit::Hvc,
        false => PsciConduit::Smc,
    })
}

/// The conduit and who named it, or `None` if the firmware did not say.
///
/// # Safety
/// `boot` must have passed the handoff checks, its device tree included, and the firmware's
/// identity map must still be live.
pub unsafe fn conduit(boot: &BootInfo, dtb_bytes: usize) -> Option<(PsciConduit, &'static str)> {
    if boot.platform.dtb != 0 {
        // SAFETY: the handoff check bounded this blob.
        let dtb = unsafe { core::slice::from_raw_parts(boot.platform.dtb as *const u8, dtb_bytes) };
        if let Some(conduit) = psci_conduit_from_fdt(dtb) {
            return Some((conduit, "the device tree"));
        }
    }
    let regions = unsafe { boot.mem_regions.as_slice() };
    unsafe { from_acpi(boot.platform.acpi_rsdp, regions) }.map(|conduit| (conduit, "ACPI"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kumo_abi::Range;

    const FADT: usize = 0x100;
    const XSDT: usize = 0x40;

    #[repr(align(64))]
    struct Tables([u8; 0x300]);

    fn sum(bytes: &mut [u8], at: usize) {
        bytes[at] = 0;
        bytes[at] = 0u8.wrapping_sub(bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)));
    }

    fn table(bytes: &mut [u8], signature: &[u8; 4]) {
        let length = bytes.len() as u32;
        bytes[..4].copy_from_slice(signature);
        bytes[4..8].copy_from_slice(&length.to_le_bytes());
    }

    fn tables(flags: u8) -> Box<Tables> {
        let mut all = Box::new(Tables([0; 0x300]));
        let base = all.0.as_ptr() as u64;
        let bytes = &mut all.0;
        bytes[..8].copy_from_slice(b"RSD PTR ");
        bytes[15] = 2;
        bytes[20..24].copy_from_slice(&36u32.to_le_bytes());
        bytes[24..32].copy_from_slice(&(base + XSDT as u64).to_le_bytes());
        sum(&mut bytes[..20], 8);
        sum(&mut bytes[..36], 32);
        let root = &mut bytes[XSDT..XSDT + 52];
        table(root, b"XSDT");
        root[36..44].copy_from_slice(&(1u64 << 40).to_le_bytes()); // a table outside the map
        root[44..52].copy_from_slice(&(base + FADT as u64).to_le_bytes());
        sum(root, 9);
        let fadt = &mut bytes[FADT..FADT + 276];
        table(fadt, b"FACP");
        fadt[129] = flags;
        sum(fadt, 9);
        all
    }

    fn found(tables: &Tables, kind: MemRegionKind, length: u64) -> Option<PsciConduit> {
        let base = tables.0.as_ptr() as u64;
        let regions = [MemRegion {
            range: Range::new(base, length),
            kind,
            _reserved: 0,
        }];
        unsafe { from_acpi(base, &regions) }
    }

    #[test]
    fn acpi_names_the_conduit_when_there_is_no_device_tree() {
        let acpi = MemRegionKind::Acpi;
        assert_eq!(found(&tables(0b11), acpi, 0x300), Some(PsciConduit::Hvc));
        assert_eq!(found(&tables(0b01), acpi, 0x300), Some(PsciConduit::Smc));
        assert_eq!(found(&tables(0b00), acpi, 0x300), None);
    }

    #[test]
    fn nothing_is_read_that_the_memory_map_does_not_call_acpi() {
        let tables = tables(0b11);
        assert_eq!(found(&tables, MemRegionKind::Reserved, 0x300), None);
        assert_eq!(found(&tables, MemRegionKind::Acpi, 0x180), None);
        assert_eq!(unsafe { from_acpi(0, &[]) }, None);
    }
}
