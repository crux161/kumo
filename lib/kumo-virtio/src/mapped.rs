//J987_r54_001
//! The two memory ranges a virtio driver process maps, behind the traits the engines use:
//! a PCI function's registers and the driver's own DMA memory. Every access is volatile.

use crate::blk::DmaRegion;
use crate::pci::Window;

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
