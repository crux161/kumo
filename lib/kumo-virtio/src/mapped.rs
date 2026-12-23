//J987_r54_001
//J990_r58_001
//J992_r60_001
//! The two memory ranges a virtio driver process maps, behind the traits the engines use:
//! its device's registers, on PCI or virtio-mmio, and the driver's own DMA memory. Every access is
//! volatile.

use crate::blk::DmaRegion;
use crate::pci::{Bootstrap, PciTransport, Window};
use crate::{mmio, RegisterIo};

/// The mapped registers of a virtio PCI function; the transport keeps offsets inside them.
pub struct PciWindow(u64);

impl PciWindow {
    /// # Safety
    /// `va` must map, as Device memory for as long as this lives, the whole window of a layout
    /// that `Bootstrap::decode` accepted, and the transport must be made with that layout.
    pub const unsafe fn new(va: u64) -> Self {
        Self(va)
    }
}

macro_rules! window_access {
    ($($read:ident $write:ident $word:ty),*) => {
        $(
            fn $read(&mut self, offset: u32) -> $word {
                // SAFETY: `new` promised the mapping, and `Bootstrap::decode` bounded every
                // structure to it.
                unsafe { ((self.0 + u64::from(offset)) as *const $word).read_volatile() }
            }

            fn $write(&mut self, offset: u32, value: $word) {
                // SAFETY: as the read.
                unsafe { ((self.0 + u64::from(offset)) as *mut $word).write_volatile(value) }
            }
        )*
    };
}

impl Window for PciWindow {
    window_access!(read8 write8 u8, read16 write16 u16, read32 write32 u32);
}

/// The mapped registers of a virtio-mmio transport.
pub struct MmioRegisters(u64);

impl MmioRegisters {
    /// # Safety
    /// `va` must map the transport's registers, as Device memory for as long as this lives.
    pub const unsafe fn new(va: u64) -> Self {
        Self(va)
    }
}

impl RegisterIo for MmioRegisters {
    fn read32(&mut self, offset: u32) -> u32 {
        // SAFETY: `new` promised the mapping.
        unsafe { ((self.0 + u64::from(offset)) as *const u32).read_volatile() }
    }

    fn write32(&mut self, offset: u32, value: u32) {
        // SAFETY: as the read.
        unsafe { ((self.0 + u64::from(offset)) as *mut u32).write_volatile(value) }
    }
}

/// What Sora sends the driver of a virtio-mmio transport with its Resource: where the registers are
/// and the interrupt line.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MmioBootstrap {
    pub address: u64,
    pub irq: u32,
}

impl MmioBootstrap {
    pub const TAG: u8 = b'R';
    pub const LEN: usize = 1 + 8 + 4;

    pub fn encode(&self) -> [u8; Self::LEN] {
        let mut frame = [0; Self::LEN];
        frame[0] = Self::TAG;
        frame[1..9].copy_from_slice(&self.address.to_le_bytes());
        frame[9..].copy_from_slice(&self.irq.to_le_bytes());
        frame
    }

    /// The transport in `frame`, if its registers lie in one page.
    pub fn decode(frame: &[u8]) -> Option<Self> {
        let frame: &[u8; Self::LEN] = frame.try_into().ok()?;
        let [tag, address @ .., a, b, c, d] = *frame;
        let address = u64::from_le_bytes(address);
        (tag == Self::TAG && address % 4 == 0 && address % PAGE + mmio::WINDOW <= PAGE).then_some(
            Self {
                address,
                irq: u32::from_le_bytes([a, b, c, d]),
            },
        )
    }
}

const PAGE: u64 = 0x1000;

/// A driver's first message, which comes with its Resource: which registers it may map and which
/// interrupt line is its own.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Grant {
    Mmio(MmioBootstrap),
    Pci(Bootstrap),
}

impl Grant {
    /// The longest frame.
    pub const LEN: usize = Bootstrap::LEN;

    pub fn decode(frame: &[u8]) -> Option<Self> {
        MmioBootstrap::decode(frame)
            .map(Self::Mmio)
            .or_else(|| Bootstrap::decode(frame).map(Self::Pci))
    }

    /// The pages to map: their physical address and length.
    pub fn pages(&self) -> (u64, u64) {
        match self {
            Self::Mmio(boot) => (boot.address & !(PAGE - 1), PAGE),
            Self::Pci(boot) => (boot.layout.base, boot.layout.len.into()),
        }
    }

    pub fn irq(&self) -> u32 {
        match self {
            Self::Mmio(boot) => boot.irq,
            Self::Pci(boot) => boot.irq,
        }
    }

    /// The registers of a device of type `device_id`.
    ///
    /// # Safety
    /// `va` must map [`Self::pages`], as Device memory for as long as the result lives.
    pub unsafe fn registers(&self, va: u64, device_id: u32) -> Registers {
        match self {
            // SAFETY: the caller mapped the page, and `decode` keeps the registers inside it.
            Self::Mmio(boot) => {
                Registers::Mmio(unsafe { MmioRegisters::new(va + boot.address % PAGE) })
            }
            // SAFETY: the caller mapped the window, and `decode` checked the layout against it.
            Self::Pci(boot) => Registers::Pci(PciTransport::new(
                unsafe { PciWindow::new(va) },
                boot.layout,
                device_id,
            )),
        }
    }
}

/// A device's mapped registers, whichever transport it is behind.
pub enum Registers {
    Mmio(MmioRegisters),
    Pci(PciTransport<PciWindow>),
}

impl RegisterIo for Registers {
    fn read32(&mut self, offset: u32) -> u32 {
        match self {
            Self::Mmio(io) => io.read32(offset),
            Self::Pci(io) => io.read32(offset),
        }
    }

    fn write32(&mut self, offset: u32, value: u32) {
        match self {
            Self::Mmio(io) => io.write32(offset, value),
            Self::Pci(io) => io.write32(offset, value),
        }
    }
}

/// The message that carries a driver its DMA memory, after the one with its Resource. Sora makes
/// the memory and keeps a handle to it, so a driver's death does not free what its device may
/// still be writing to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DmaGrant {
    pub phys: u64,
    pub len: u64,
}

impl DmaGrant {
    const TAG: u8 = b'D';
    pub const LEN: usize = 1 + 8 + 8;

    pub fn encode(&self) -> [u8; Self::LEN] {
        let mut frame = [0; Self::LEN];
        frame[0] = Self::TAG;
        frame[1..9].copy_from_slice(&self.phys.to_le_bytes());
        frame[9..].copy_from_slice(&self.len.to_le_bytes());
        frame
    }

    /// The grant in `frame`, if it is exactly the `len` bytes this driver lays out.
    pub fn decode(frame: &[u8], len: usize) -> Option<Self> {
        let (&tag, rest) = frame.split_first()?;
        let (phys, size) = rest.split_at_checked(8)?;
        let grant = Self {
            phys: u64::from_le_bytes(phys.try_into().ok()?),
            len: u64::from_le_bytes(size.try_into().ok()?),
        };
        (tag == Self::TAG && grant.len == len as u64).then_some(grant)
    }
}

/// Physically contiguous memory the driver shares with its device.
pub struct Dma {
    va: u64,
    phys: u64,
    len: usize,
}

impl Dma {
    /// # Safety
    /// `va` must map `len` contiguous bytes at physical address `phys`, readable, writable and
    /// used through this value alone for as long as it lives.
    pub const unsafe fn new(va: u64, phys: u64, len: usize) -> Self {
        Self { va, phys, len }
    }
}

impl DmaRegion for Dma {
    fn device_addr(&self) -> u64 {
        self.phys
    }

    fn write(&mut self, offset: usize, bytes: &[u8]) {
        assert!(offset + bytes.len() <= self.len);
        // Volatile so the device sees each byte (the J539/J540 noalias lesson).
        for (i, b) in bytes.iter().enumerate() {
            // SAFETY: inside the mapping `new` promised.
            unsafe { ((self.va + (offset + i) as u64) as *mut u8).write_volatile(*b) }
        }
    }

    fn read(&mut self, offset: usize, out: &mut [u8]) {
        assert!(offset + out.len() <= self.len);
        for (i, b) in out.iter_mut().enumerate() {
            // SAFETY: as `write`.
            *b = unsafe { ((self.va + (offset + i) as u64) as *const u8).read_volatile() };
        }
    }

    fn barrier(&mut self) {
        // Order DMA-visible accesses against each other and the doorbell (outer shareable).
        #[cfg(target_arch = "aarch64")]
        // SAFETY: a barrier has no other effect.
        unsafe {
            core::arch::asm!("dmb osh", options(nostack, preserves_flags));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DmaGrant, Grant, MmioBootstrap};

    #[test]
    fn an_mmio_transport_is_granted_as_its_one_page() {
        let boot = MmioBootstrap {
            address: 0x0a00_3e00,
            irq: 79,
        };
        let frame = boot.encode();
        let grant = Grant::decode(&frame).unwrap();
        assert_eq!(grant, Grant::Mmio(boot));
        assert_eq!((grant.pages(), grant.irq()), ((0x0a00_3000, 0x1000), 79));
        assert_eq!(Grant::decode(&frame[..12]), None);
        assert_eq!(Grant::decode(&[]), None);
        for address in [0x0a00_3e04, 0x0a00_3001] {
            let crossing = MmioBootstrap { address, ..boot };
            assert_eq!(Grant::decode(&crossing.encode()), None, "{address:#x}");
        }
        let mut other = frame;
        other[0] = b'D';
        assert_eq!(Grant::decode(&other), None);
    }

    #[test]
    fn a_dma_grant_is_taken_whole_or_not_at_all() {
        let grant = DmaGrant {
            phys: 0x12_3456_7000,
            len: 0x1_3000,
        };
        let frame = grant.encode();
        assert_eq!(DmaGrant::decode(&frame, 0x1_3000), Some(grant));
        assert_eq!(DmaGrant::decode(&frame, 0x1_2000), None);
        assert_eq!(DmaGrant::decode(&frame[..16], 0x1_3000), None);
        assert_eq!(
            DmaGrant::decode(&[&frame[..], &[0]].concat(), 0x1_3000),
            None
        );
        assert_eq!(DmaGrant::decode(&[], 0x1_3000), None);
        let mut other = frame;
        other[0] = b'P';
        assert_eq!(DmaGrant::decode(&other, 0x1_3000), None);
    }
}
