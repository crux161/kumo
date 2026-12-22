//! amd64: find a virtio disk on PCI and hand it to `drv-virtio-blk`.
//!
//! Configuration space is memory-mapped where ACPI's MCFG table says. Sora holds the root
//! Resource, so it reads the tables, scans bus 0 and programs MSI-X itself. The driver's whole
//! authority is the pages holding the virtio registers plus one interrupt vector: not
//! configuration space, and not the MSI-X table.
//!
//! Bus 0 only: QEMU's q35 and crosvm both put their virtio devices there, and no bridge is walked.

use alloc::vec::Vec;
use kumo_abi::sys::x86_msi;
use kumo_abi::{Handle, VmarFlags};
use kumo_pcie::endpoint::ConfigRead;
use kumo_pcie::function::{
    page_offset, update_command, ConfigWrite, Function, COMMAND_BUS_MASTER, COMMAND_INTX_DISABLE,
    COMMAND_MEMORY, CONFIG_LEN, DEVICES, FUNCTIONS,
};
use kumo_rt::{handle_close, resource_create_child, resource_mint_mmio, vmar_map, vmar_unmap};
use kumo_virtio::pci::{is_block, locate, Bootstrap, PciTransport, Window};
use kumo_virtio::{block, device_features, ids};
use niji_loader::acpi::mcfg::{find_segment, EcamWindow};
use niji_loader::acpi::{RootTable, Rsdp, SdtHeader, RSDP_V2_MIN_LEN, SDT_HEADER_LEN};

const CONFIG_VA: u64 = kumo_rt::USER_WINDOW_BASE + 0x3f00_0000;
const REGISTERS_VA: u64 = kumo_rt::USER_WINDOW_BASE + 0x3f20_0000;
const MSIX_VA: u64 = kumo_rt::USER_WINDOW_BASE + 0x3f40_0000;
const ACPI_VA: u64 = kumo_rt::USER_WINDOW_BASE + 0x3f60_0000;
const PAGE: u64 = 0x1000;
const BUS_LEN: u64 = page_offset(DEVICES, 0);
/// Far above any real root table; bounds what a bad length can make Sora map.
const MAX_TABLE: usize = 0x1_0000;

/// Physical memory mapped uncached for as long as this lives.
struct Mapped {
    va: u64,
    len: u64,
    /// Where the requested address lies in the mapping.
    delta: u64,
}

impl Mapped {
    fn new(root: Handle, phys: u64, len: u64, va: u64, write: bool) -> Option<Self> {
        let delta = phys % PAGE;
        let len = len.checked_add(delta)?.checked_next_multiple_of(PAGE)?;
        let view = crate::syscall_handle(resource_mint_mmio(root, phys - delta, len))?;
        let mut flags = VmarFlags::READ | VmarFlags::DEVICE;
        if write {
            flags = flags | VmarFlags::WRITE;
        }
        let status = vmar_map(Handle(0), view, 0, va, len, flags.0);
        let _ = handle_close(view);
        (status == 0).then_some(Self { va, len, delta })
    }

    fn at<T>(&self, offset: u64) -> *mut T {
        let start = self.delta + offset;
        assert!(start + size_of::<T>() as u64 <= self.len);
        (self.va + start) as *mut T
    }

    fn read<T: Copy>(&self, offset: u64) -> T {
        // SAFETY: `at` bounds the access to this live mapping; every caller's offset is aligned.
        unsafe { self.at::<T>(offset).read_volatile() }
    }

    fn write<T: Copy>(&self, offset: u64, value: T) {
        // SAFETY: as `read`; only called on mappings made writable.
        unsafe { self.at::<T>(offset).write_volatile(value) }
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        let _ = vmar_unmap(self.va, self.len);
    }
}

struct Registers(Mapped);

impl Window for Registers {
    fn read8(&mut self, offset: u32) -> u8 {
        self.0.read(offset.into())
    }
    fn read16(&mut self, offset: u32) -> u16 {
        self.0.read(offset.into())
    }
    fn read32(&mut self, offset: u32) -> u32 {
        self.0.read(offset.into())
    }
    fn write8(&mut self, offset: u32, value: u8) {
        self.0.write(offset.into(), value);
    }
    fn write16(&mut self, offset: u32, value: u16) {
        self.0.write(offset.into(), value);
    }
    fn write32(&mut self, offset: u32, value: u32) {
        self.0.write(offset.into(), value);
    }
}

/// One function's configuration page inside the mapped bus.
struct Config<'a> {
    bus: &'a Mapped,
    page: u64,
}

impl ConfigRead for Config<'_> {
    fn read32(&mut self, offset: u16) -> u32 {
        self.bus.read(self.page + u64::from(offset))
    }
}

impl ConfigWrite for Config<'_> {
    fn write16(&mut self, offset: u16, value: u16) {
        self.bus.write(self.page + u64::from(offset), value);
    }
}

fn read_table(root: Handle, phys: u64, len: usize) -> Option<Vec<u8>> {
    if phys == 0 || len > MAX_TABLE {
        return None;
    }
    let mapped = Mapped::new(root, phys, len as u64, ACPI_VA, false)?;
    Some((0..len as u64).map(|at| mapped.read(at)).collect())
}

/// A whole system description table: its header first, for the length.
fn read_sdt(root: Handle, phys: u64) -> Option<Vec<u8>> {
    let header = SdtHeader::parse(&read_table(root, phys, SDT_HEADER_LEN)?).ok()?;
    read_table(root, phys, header.length)
}

fn find_ecam(root: Handle, rsdp: u64) -> Option<EcamWindow> {
    let rsdp = Rsdp::parse(&read_table(root, rsdp, RSDP_V2_MIN_LEN)?).ok()?;
    let address = rsdp.root_address();
    let bytes = read_sdt(root, address.physical_address)?;
    let table = RootTable::parse(&bytes, address.kind).ok()?;
    table.entries().find_map(|phys| {
        let header = SdtHeader::parse(&read_table(root, phys, SDT_HEADER_LEN)?).ok()?;
        if header.signature != *b"MCFG" {
            return None;
        }
        find_segment(&read_sdt(root, phys)?, 0).ok()?
    })
}

/// The first writable modern block device on bus 0, routed to an MSI-X vector and ready for its
/// driver. The boot disk is a read-only virtio device too; it is reset and otherwise left alone.
pub fn find_disk(root: Handle, rsdp: u64) -> Option<(Handle, Bootstrap)> {
    let Some(ecam) = find_ecam(root, rsdp).filter(|ecam| ecam.start_bus == 0) else {
        crate::diag(b"virtio: no PCI configuration window (ACPI MCFG)\n");
        return None;
    };
    let Some(bus) = Mapped::new(root, ecam.base, BUS_LEN, CONFIG_VA, true) else {
        crate::log(b"virtio: PCI configuration map failed\n");
        return None;
    };
    for device in 0..DEVICES {
        for function in 0..FUNCTIONS {
            let mut io = Config {
                bus: &bus,
                page: page_offset(device, function),
            };
            debug_assert!(io.page + CONFIG_LEN <= BUS_LEN);
            let Some(found) = Function::read(&mut io) else {
                if function == 0 {
                    break;
                }
                continue;
            };
            if is_block(&found) {
                match prepare(root, &mut io, &found) {
                    Ok(ready) => return Some(ready),
                    Err(reason) => {
                        crate::diag(b"virtio: PCI 00:");
                        crate::diag_hex(u64::from(device));
                        crate::diag(b" skipped: ");
                        crate::diag(reason);
                        crate::diag(b"\n");
                    }
                }
            }
            if function == 0 && !found.multifunction {
                break;
            }
        }
    }
    crate::diag(b"virtio: no writable block device on PCI bus 0\n");
    None
}

fn prepare(
    root: Handle,
    io: &mut Config<'_>,
    function: &Function,
) -> Result<(Handle, Bootstrap), &'static [u8]> {
    let msix = function.msix(io).ok_or(&b"no MSI-X"[..])?;
    let layout = locate(io, function, Some(&msix)).map_err(|_| &b"unusable register layout"[..])?;
    let table = function
        .memory_bar(msix.table_bar)
        .map(|bar| bar + u64::from(msix.table_offset))
        .ok_or(&b"MSI-X table unmapped"[..])?;
    let before = update_command(io, COMMAND_MEMORY | COMMAND_INTX_DISABLE, 0);
    let restore = |io: &mut Config<'_>| {
        update_command(io, before, !before);
    };
    let features =
        Mapped::new(root, layout.base, layout.len.into(), REGISTERS_VA, true).and_then(|mapped| {
            PciTransport::new(Registers(mapped), layout, ids::BLOCK).offered_features()
        });
    let refused: Option<&'static [u8]> = match features {
        None => Some(b"registers do not answer"),
        Some(bits) if bits & device_features::VERSION_1 == 0 => Some(b"legacy only"),
        Some(bits) if bits & block::FEATURE_RO != 0 => Some(b"read-only disk"),
        Some(_) => None,
    };
    if let Some(reason) = refused {
        restore(io);
        return Err(reason);
    }
    let irq = x86_msi::FIRST_VECTOR;
    let (Some(entries), Some(resource)) = (
        Mapped::new(root, table, msix.table_len(), MSIX_VA, true),
        crate::syscall_handle(resource_create_child(
            root,
            layout.base,
            layout.len.into(),
            irq,
            1,
        )),
    ) else {
        restore(io);
        return Err(b"no table mapping or resource");
    };
    msix.enable_one(
        io,
        |index, value| entries.write(index as u64 * 4, value),
        x86_msi::ADDRESS,
        irq,
    );
    update_command(io, COMMAND_BUS_MASTER, 0);
    Ok((resource, Bootstrap { layout, irq }))
}
