//j444
//j445
//j446
//j447
//J987_r54_001

//! Legacy IA-PC ACPI discovery windows.

#[cfg(target_os = "none")]
use niji_loader::acpi::find_rsdp;
#[cfg(any(target_os = "none", test))]
use niji_loader::acpi::madt::{InterruptPolarity, InterruptTriggerMode, Madt, MadtEntry};
#[cfg(target_os = "none")]
use niji_loader::acpi::{RootTable, SdtHeader, SDT_HEADER_LEN};
use niji_loader::acpi::{RootTableKind, Rsdp, RsdpLocation};

#[cfg(target_os = "none")]
const EBDA_SEGMENT_POINTER: usize = 0x040e;
#[cfg(target_os = "none")]
const EBDA_SCAN_LEN: usize = 1024;
#[cfg(target_os = "none")]
const EBDA_MIN: u64 = 0x0400;
#[cfg(target_os = "none")]
const CONVENTIONAL_MEMORY_END: u64 = 0x0a_0000;
#[cfg(target_os = "none")]
const BIOS_ROM_START: u64 = 0x0e_0000;
#[cfg(target_os = "none")]
const BIOS_ROM_LEN: usize = 0x02_0000;
#[cfg(any(target_os = "none", test))]
const KERNEL_PHYS_MAP_END: u64 = crate::paging::USER_BASE;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AcpiRootReport {
    pub rsdp_address: u64,
    pub revision: u8,
    pub root_address: u64,
    pub uses_xsdt: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AcpiMadtReport {
    pub address: u64,
    pub local_interrupt_controller_address: u32,
    pub pcat_compatible: bool,
    pub io_apic_count: usize,
    pub first_io_apic_address: Option<u32>,
    pub first_io_apic_gsi_base: Option<u32>,
    pub source_override_count: usize,
    pub legacy_timer_route: Option<AcpiLegacyIrqRoute>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AcpiLegacyIrqRoute {
    pub isa_irq: u8,
    pub global_system_interrupt: u32,
    pub active_low: bool,
    pub level_triggered: bool,
    pub overridden: bool,
    pub candidate_io_apic_id: u8,
    pub candidate_io_apic_address: u32,
    pub candidate_io_apic_gsi_base: u32,
}

impl From<RsdpLocation> for AcpiRootReport {
    fn from(location: RsdpLocation) -> Self {
        let root = location.rsdp.root_address();
        Self {
            rsdp_address: location.physical_address,
            revision: location.rsdp.revision,
            root_address: root.physical_address,
            uses_xsdt: root.kind == RootTableKind::Xsdt,
        }
    }
}

/// Validate an RSDP supplied by a structured boot protocol such as Multiboot2.
pub fn inspect_acpi_rsdp(bytes: &[u8], physical_address: u64) -> Option<AcpiRootReport> {
    Some(
        RsdpLocation {
            physical_address,
            rsdp: Rsdp::parse(bytes).ok()?,
        }
        .into(),
    )
}

/// Find the RSDP in the ACPI-defined EBDA/BIOS windows of an IA-PC boot.
pub fn discover_acpi_root() -> Option<AcpiRootReport> {
    #[cfg(target_os = "none")]
    {
        // The Multiboot trampoline identity-maps the low GiB, so both firmware windows are readable
        // here. Keep those mappings and the unsafe slice construction inside the x86 HAL. — KESTREL
        unsafe {
            let segment = core::ptr::read_volatile(EBDA_SEGMENT_POINTER as *const u16);
            let ebda = u64::from(segment) << 4;
            if ebda >= EBDA_MIN
                && ebda
                    .checked_add(EBDA_SCAN_LEN as u64)
                    .is_some_and(|end| end <= CONVENTIONAL_MEMORY_END)
            {
                let bytes = core::slice::from_raw_parts(ebda as *const u8, EBDA_SCAN_LEN);
                if let Some(location) = find_rsdp(bytes, ebda) {
                    return Some(location.into());
                }
            }

            let bytes = core::slice::from_raw_parts(BIOS_ROM_START as *const u8, BIOS_ROM_LEN);
            find_rsdp(bytes, BIOS_ROM_START).map(Into::into)
        }
    }
    #[cfg(not(target_os = "none"))]
    {
        None
    }
}

/// Validate the selected root table and decode its first checksum-valid MADT. `mapped_top`
/// is the exclusive end of the permanent physical map installed before ACPI discovery.
pub fn discover_acpi_madt(root: AcpiRootReport, mapped_top: u64) -> Option<AcpiMadtReport> {
    #[cfg(target_os = "none")]
    unsafe {
        let kind = if root.uses_xsdt {
            RootTableKind::Xsdt
        } else {
            RootTableKind::Rsdt
        };
        let root_bytes = mapped_sdt(root.root_address, mapped_top)?;
        let root_table = RootTable::parse(root_bytes, kind).ok()?;
        for address in root_table.entries() {
            let Some(bytes) = mapped_sdt(address, mapped_top) else {
                continue;
            };
            if !bytes.starts_with(b"APIC") {
                continue;
            }
            if let Some(report) = summarize_madt(address, bytes) {
                return Some(report);
            }
        }
        None
    }
    #[cfg(not(target_os = "none"))]
    {
        let _ = (root, mapped_top);
        None
    }
}

/// How this machine is switched off and reset, as its FADT and `\_S5_` object say.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AcpiPowerReport {
    pub soft_off: Option<AcpiSoftOff>,
    /// The I/O port of the reset register, and what to write there.
    pub reset: Option<(u16, u8)>,
}

/// The PM1 control ports and the sleep type each takes for S5. The second port is 0 when the
/// machine has one register block.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AcpiSoftOff {
    pub ports: [u16; 2],
    pub types: [u8; 2],
}

/// Read how to switch the machine off and reset it from the FADT, and from the DSDT or an SSDT.
pub fn discover_acpi_power(root: AcpiRootReport, mapped_top: u64) -> AcpiPowerReport {
    let mut report = AcpiPowerReport::default();
    #[cfg(target_os = "none")]
    unsafe {
        let kind = if root.uses_xsdt {
            RootTableKind::Xsdt
        } else {
            RootTableKind::Rsdt
        };
        let Some(root_table) = mapped_sdt(root.root_address, mapped_top)
            .and_then(|bytes| RootTable::parse(bytes, kind).ok())
        else {
            return report;
        };
        let tables = || {
            root_table
                .entries()
                .filter_map(|address| mapped_sdt(address, mapped_top))
        };
        let Some(fadt) = tables().find(|table| table.starts_with(b"FACP")) else {
            return report;
        };
        report.reset = fadt_reset(fadt);
        let types = fadt_dsdt(fadt)
            .and_then(|address| mapped_sdt(address, mapped_top))
            .and_then(s5_types)
            .or_else(|| {
                tables()
                    .filter(|table| table.starts_with(b"SSDT"))
                    .find_map(s5_types)
            });
        report.soft_off = fadt_pm1_control(fadt)
            .zip(types)
            .map(|(ports, types)| AcpiSoftOff { ports, types });
    }
    #[cfg(not(target_os = "none"))]
    {
        let _ = (root, mapped_top, &mut report);
    }
    report
}

#[cfg(any(target_os = "none", test))]
fn field<const N: usize>(table: &[u8], at: usize) -> Option<[u8; N]> {
    table.get(at..at + N)?.try_into().ok()
}

/// The address in the Generic Address Structure at `at`, if it is an I/O port.
#[cfg(any(target_os = "none", test))]
fn io_port(table: &[u8], at: usize) -> Option<u16> {
    const SYSTEM_IO: u8 = 1;
    let address = u64::from_le_bytes(field(table, at + 4)?);
    (*table.get(at)? == SYSTEM_IO && address != 0)
        .then(|| u16::try_from(address).ok())
        .flatten()
}

#[cfg(any(target_os = "none", test))]
fn fadt_reset(fadt: &[u8]) -> Option<(u16, u8)> {
    const RESET_REG_SUP: u32 = 1 << 10;
    let flags = u32::from_le_bytes(field(fadt, 112)?);
    if flags & RESET_REG_SUP == 0 {
        return None;
    }
    Some((io_port(fadt, 116)?, *fadt.get(128)?))
}

/// The DSDT's address: the 64-bit field, or the older 32-bit one.
#[cfg(any(target_os = "none", test))]
fn fadt_dsdt(fadt: &[u8]) -> Option<u64> {
    field(fadt, 140)
        .map(u64::from_le_bytes)
        .filter(|address| *address != 0)
        .or_else(|| Some(u32::from_le_bytes(field(fadt, 40)?).into()))
        .filter(|address| *address != 0)
}

/// The PM1a and PM1b control ports: the extended fields, or the older ones.
#[cfg(any(target_os = "none", test))]
fn fadt_pm1_control(fadt: &[u8]) -> Option<[u16; 2]> {
    let port = |extended, legacy| {
        io_port(fadt, extended).or_else(|| {
            u16::try_from(u32::from_le_bytes(field(fadt, legacy)?))
                .ok()
                .filter(|port| *port != 0)
        })
    };
    Some([port(172, 64)?, port(184, 68).unwrap_or(0)])
}

/// The sleep types in `Name (_S5_, Package {a, b, ...})`. Firmware writes that object with
/// constants, so its bytes can be found without an AML interpreter.
#[cfg(any(target_os = "none", test))]
fn s5_types(table: &[u8]) -> Option<[u8; 2]> {
    const NAME_OP: u8 = 0x08;
    const PACKAGE_OP: u8 = 0x12;
    let mut rest = table;
    loop {
        let at = rest.windows(4).position(|name| name == b"_S5_")?;
        let before = &rest[..at];
        let named = before.ends_with(&[NAME_OP]) || before.ends_with(&[NAME_OP, b'\\']);
        rest = &rest[at + 4..];
        if !named || rest.first() != Some(&PACKAGE_OP) {
            continue;
        }
        // The length's first byte counts the bytes that follow it; then the element count.
        let elements = 2 + usize::from(rest.get(1)? >> 6) + 1;
        let (a, next) = small_constant(rest.get(elements..)?)?;
        let (b, _) = small_constant(next)?;
        return (a < 8 && b < 8).then_some([a, b]);
    }
}

/// An AML integer constant below 256, and what follows it.
#[cfg(any(target_os = "none", test))]
fn small_constant(aml: &[u8]) -> Option<(u8, &[u8])> {
    let (value, len) = match *aml.first()? {
        op @ (0 | 1) => (op, 1),
        0x0a => (*aml.get(1)?, 2),
        0x0b if aml.get(2) == Some(&0) => (aml[1], 3),
        0x0c if aml.get(2..5) == Some(&[0; 3]) => (aml[1], 5),
        _ => return None,
    };
    Some((value, &aml[len..]))
}

#[cfg(any(target_os = "none", test))]
fn summarize_madt(address: u64, bytes: &[u8]) -> Option<AcpiMadtReport> {
    let madt = Madt::parse(bytes).ok()?;
    let mut io_apic_count = 0usize;
    let mut first_io_apic_address = None;
    let mut first_io_apic_gsi_base = None;
    let mut source_override_count = 0usize;
    for entry in madt.entries() {
        match entry {
            MadtEntry::IoApic(io_apic) => {
                io_apic_count += 1;
                if first_io_apic_address.is_none() {
                    first_io_apic_address = Some(io_apic.address);
                    first_io_apic_gsi_base = Some(io_apic.global_system_interrupt_base);
                }
            }
            MadtEntry::InterruptSourceOverride(_) => source_override_count += 1,
            MadtEntry::Other { .. } => {}
        }
    }
    let legacy_timer_route = madt.legacy_irq_route(0).ok().and_then(|route| {
        let mut candidate = None;
        for entry in madt.entries() {
            let MadtEntry::IoApic(io_apic) = entry else {
                continue;
            };
            if io_apic.global_system_interrupt_base <= route.global_system_interrupt
                && candidate.is_none_or(|current: niji_loader::acpi::madt::IoApic| {
                    io_apic.global_system_interrupt_base > current.global_system_interrupt_base
                })
            {
                candidate = Some(io_apic);
            }
        }
        let candidate = candidate?;
        Some(AcpiLegacyIrqRoute {
            isa_irq: route.isa_irq,
            global_system_interrupt: route.global_system_interrupt,
            active_low: route.polarity == InterruptPolarity::ActiveLow,
            level_triggered: route.trigger_mode == InterruptTriggerMode::Level,
            overridden: route.overridden,
            candidate_io_apic_id: candidate.id,
            candidate_io_apic_address: candidate.address,
            candidate_io_apic_gsi_base: candidate.global_system_interrupt_base,
        })
    });
    Some(AcpiMadtReport {
        address,
        local_interrupt_controller_address: madt.local_interrupt_controller_address(),
        pcat_compatible: madt.pcat_compatible(),
        io_apic_count,
        first_io_apic_address,
        first_io_apic_gsi_base,
        source_override_count,
        legacy_timer_route,
    })
}

#[cfg(target_os = "none")]
unsafe fn mapped_sdt(address: u64, mapped_top: u64) -> Option<&'static [u8]> {
    if !sdt_range_is_mapped(address, SDT_HEADER_LEN as u64, mapped_top) {
        return None;
    }
    let address = usize::try_from(address).ok()?;
    // Firmware owns the root-table pointers. Validate their fixed header before extending the
    // slice to its declared length inside the permanent kernel physical map. — KESTREL
    let header_bytes = unsafe { core::slice::from_raw_parts(address as *const u8, SDT_HEADER_LEN) };
    let header = SdtHeader::parse(header_bytes).ok()?;
    if !sdt_range_is_mapped(address as u64, header.length as u64, mapped_top) {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts(address as *const u8, header.length) })
}

#[cfg(any(target_os = "none", test))]
fn sdt_range_is_mapped(address: u64, len: u64, mapped_top: u64) -> bool {
    address != 0
        && len != 0
        && mapped_top <= KERNEL_PHYS_MAP_END
        && address
            .checked_add(len)
            .is_some_and(|end| end <= mapped_top)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_preserves_selected_root_kind() {
        let report = AcpiRootReport::from(RsdpLocation {
            physical_address: 0xe0010,
            rsdp: niji_loader::acpi::Rsdp {
                revision: 2,
                length: 36,
                rsdt_address: 0x1234_0000,
                xsdt_address: Some(0x1234_5678_0000),
            },
        });
        assert_eq!(report.rsdp_address, 0xe0010);
        assert_eq!(report.root_address, 0x1234_5678_0000);
        assert!(report.uses_xsdt);
    }

    /// A FADT with only `fields` set: offsets and the bytes there.
    fn fadt(fields: &[(usize, &[u8])]) -> [u8; 244] {
        let mut table = [0; 244];
        for (at, bytes) in fields {
            table[*at..at + bytes.len()].copy_from_slice(bytes);
        }
        table
    }

    #[test]
    fn the_reset_register_counts_only_when_supported_and_a_port() {
        let register = [1, 8, 0, 1, 0xf9, 0x0c, 0, 0, 0, 0, 0, 0, 6];
        let supported = 0x400u32.to_le_bytes();
        let both = fadt(&[(112, &supported), (116, &register)]);
        assert_eq!(fadt_reset(&both), Some((0xcf9, 6)));
        assert_eq!(fadt_reset(&fadt(&[(116, &register)])), None);
        let mut memory = both;
        memory[116] = 0;
        assert_eq!(fadt_reset(&memory), None);
        assert_eq!(fadt_reset(&both[..120]), None, "an ACPI 1.0 table");
    }

    #[test]
    fn pm1_ports_and_the_dsdt_come_from_the_newer_fields_first() {
        let old: [(usize, &[u8]); 3] = [
            (40, &[0, 0, 0xe0, 0x7f]),
            (64, &[4, 6, 0, 0]),
            (68, &[4, 7, 0, 0]),
        ];
        assert_eq!(fadt_pm1_control(&fadt(&old)), Some([0x604, 0x704]));
        assert_eq!(fadt_dsdt(&fadt(&old)), Some(0x7fe0_0000));
        assert_eq!(fadt_pm1_control(&fadt(&old)[..116]), Some([0x604, 0x704]));
        let mut table = fadt(&old);
        table[172..184].copy_from_slice(&[1, 16, 0, 2, 4, 8, 0, 0, 0, 0, 0, 0]);
        table[140..148].copy_from_slice(&0x7fd0_0000u64.to_le_bytes());
        assert_eq!(fadt_pm1_control(&table), Some([0x804, 0x704]));
        assert_eq!(fadt_dsdt(&table), Some(0x7fd0_0000));
        assert_eq!(fadt_pm1_control(&fadt(&[])), None);
        assert_eq!(fadt_dsdt(&fadt(&[])), None);
    }

    #[test]
    fn sleep_types_are_read_from_the_s5_package() {
        // As crosvm writes it, as QEMU does, and with every other way to say a small number.
        assert_eq!(s5_types(b"..\x08_S5_\x12\x06\x04\0\0\0\0.."), Some([0, 0]));
        assert_eq!(
            s5_types(b"\x08_S1_\x12\x06\x04\x01\x01\0\0\x08\\_S5_\x12\x08\x04\x0a\x05\x0a\x07\0\0"),
            Some([5, 7])
        );
        assert_eq!(
            s5_types(b"\x08_S5_\x12\x4b\x00\x04\x0b\x05\0\x0c\x01\0\0\0\0\0"),
            Some([5, 1])
        );
        // A mention that is not the definition, a type that does not fit, and cut-off tables.
        assert_eq!(s5_types(b"\x70_S5_\x60"), None);
        assert_eq!(s5_types(b"\x08_S5_\x12\x08\x04\x0a\x08\0\0\0"), None);
        let whole = b"\x08_S5_\x12\x06\x04\x01\x01";
        for end in 0..whole.len() {
            assert_eq!(s5_types(&whole[..end]), None);
        }
        assert_eq!(s5_types(whole), Some([1, 1]));
        assert_eq!(
            s5_types(b"\x70_S5_\x60\x08_S5_\x12\x06\x04\x01\0\0\0"),
            Some([1, 0])
        );
    }

    #[test]
    fn permanent_physmap_admits_acpi_above_bootstrap_gib() {
        const FOUR_GIB: u64 = 4 << 30;
        assert!(sdt_range_is_mapped(0x43fe_2328, 128, FOUR_GIB));
        assert!(!sdt_range_is_mapped(0x43fe_2328, 128, 1 << 30));
        assert!(sdt_range_is_mapped(FOUR_GIB - 128, 128, FOUR_GIB));
        assert!(!sdt_range_is_mapped(0, 128, FOUR_GIB));
        assert!(!sdt_range_is_mapped(FOUR_GIB - 127, 128, FOUR_GIB));
        assert!(!sdt_range_is_mapped(0x1000, 128, KERNEL_PHYS_MAP_END + 1));
    }

    #[test]
    fn madt_summary_uses_the_existing_record_decoder() {
        const LEN: usize = niji_loader::acpi::madt::MADT_HEADER_LEN + 34;
        let mut bytes = [0u8; LEN];
        bytes[..4].copy_from_slice(b"APIC");
        bytes[4..8].copy_from_slice(&(LEN as u32).to_le_bytes());
        bytes[8] = 5;
        bytes[36..40].copy_from_slice(&0xfee0_0000u32.to_le_bytes());
        bytes[40..44].copy_from_slice(&1u32.to_le_bytes());
        bytes[44..56].copy_from_slice(&[1, 12, 7, 0, 0x00, 0x00, 0xc0, 0xfe, 0, 0, 0, 0]);
        bytes[56..68].copy_from_slice(&[1, 12, 8, 0, 0x00, 0x10, 0xc0, 0xfe, 24, 0, 0, 0]);
        bytes[68..].copy_from_slice(&[2, 10, 0, 0, 26, 0, 0, 0, 0, 0]);
        let sum = bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte));
        bytes[9] = 0u8.wrapping_sub(sum);

        assert_eq!(
            summarize_madt(0x7fe2_1000, &bytes),
            Some(AcpiMadtReport {
                address: 0x7fe2_1000,
                local_interrupt_controller_address: 0xfee0_0000,
                pcat_compatible: true,
                io_apic_count: 2,
                first_io_apic_address: Some(0xfec0_0000),
                first_io_apic_gsi_base: Some(0),
                source_override_count: 1,
                legacy_timer_route: Some(AcpiLegacyIrqRoute {
                    isa_irq: 0,
                    global_system_interrupt: 26,
                    active_low: false,
                    level_triggered: false,
                    overridden: true,
                    candidate_io_apic_id: 8,
                    candidate_io_apic_address: 0xfec0_1000,
                    candidate_io_apic_gsi_base: 24,
                }),
            })
        );
    }
}
