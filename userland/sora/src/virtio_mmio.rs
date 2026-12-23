//J992_r60_001
//! Find virtio devices behind the virtio-mmio transports a board has at fixed addresses (QEMU's
//! arm64 `virt`), and hand each to its driver.
//!
//! A driver's whole authority is the page its transport is in plus that transport's one interrupt
//! line. Eight of QEMU's transports share a page, so drivers whose devices are neighbours there can
//! reach each other's registers; PCI keeps them apart.

use crate::virtio_driver::Device;
use kumo_abi::{Handle, VmarFlags};
use kumo_bsp::VirtioMmioWindow;
use kumo_rt::{handle_close, resource_create_child, resource_mint_mmio, vmar_map, vmar_unmap};
use kumo_virtio::mapped::{MmioBootstrap, MmioRegisters};
use kumo_virtio::{mmio, RegisterIo};

const WINDOW_VA: u64 = kumo_rt::USER_WINDOW_BASE + 0x3f00_0000;
const PAGE: u64 = 0x1000;

/// Where a device lives: enough to stop it, and to start another driver for it.
#[derive(Clone, Copy)]
pub struct Place(MmioBootstrap);

impl Place {
    /// Reset the device; true once it confirms that. No driver may be running.
    pub fn stop(&self, root: Handle) -> bool {
        let MmioBootstrap { address, .. } = self.0;
        with_window(root, address, mmio::WINDOW, |va| {
            // SAFETY: `va` maps the transport's registers while this closure runs.
            crate::virtio_driver::reset(&mut unsafe { MmioRegisters::new(va) })
        })
        .unwrap_or(false)
    }

    /// What a driver of this device is started with.
    pub fn prepare(&self, root: Handle) -> Option<(Handle, MmioBootstrap)> {
        let (page, irq) = (self.0.address & !(PAGE - 1), self.0.irq);
        let resource = resource_create_child(root, page, PAGE, irq, 1);
        Some((crate::syscall_handle(resource)?, self.0))
    }
}

/// Run `use_registers` with `len` bytes of transports at `address` mapped, on the address they then
/// have. `None` without a mapping.
fn with_window<R>(
    root: Handle,
    address: u64,
    len: u64,
    use_registers: impl FnOnce(u64) -> R,
) -> Option<R> {
    let page = address & !(PAGE - 1);
    let span = (address - page + len).next_multiple_of(PAGE);
    let view = crate::syscall_handle(resource_mint_mmio(root, page, span))?;
    let flags = VmarFlags::READ | VmarFlags::WRITE | VmarFlags::DEVICE;
    let mapped = vmar_map(Handle(0), view, 0, WINDOW_VA, span, flags.0) == 0;
    let _ = handle_close(view);
    mapped.then(|| {
        let result = use_registers(WINDOW_VA + (address - page));
        let _ = vmar_unmap(WINDOW_VA, span);
        result
    })
}

/// The first usable modern device of each kind in `devices`. Every device looked at is left reset.
pub fn find<const N: usize>(
    root: Handle,
    window: VirtioMmioWindow,
    devices: [Device; N],
) -> [Option<Place>; N] {
    let len = u64::from(window.slots) * window.stride;
    let found = with_window(root, window.base, len, |va| {
        devices.map(|device| {
            let slot = (0..window.slots).find(|&slot| {
                // SAFETY: the slot is inside the window, mapped while this closure runs.
                let mut io = unsafe { MmioRegisters::new(va + u64::from(slot) * window.stride) };
                if io.read32(mmio::MAGIC_VALUE) != mmio::MAGIC
                    || io.read32(mmio::DEVICE_ID) != device.id()
                {
                    return false;
                }
                let refused = if io.read32(mmio::VERSION) == mmio::VERSION_MODERN {
                    device.refuse(kumo_virtio::offered_features(&mut io))
                } else {
                    Some(&b"legacy only"[..])
                };
                if let Some(reason) = refused {
                    crate::diag(b"virtio: mmio slot ");
                    crate::diag_hex(u64::from(slot));
                    crate::diag(b" skipped: ");
                    crate::diag(reason);
                    crate::diag(b"\n");
                }
                refused.is_none()
            });
            if slot.is_none() {
                crate::diag(b"virtio: no ");
                crate::diag(device.noun());
                crate::diag(b" on virtio-mmio\n");
            }
            slot.map(|slot| {
                Place(MmioBootstrap {
                    address: window.base + u64::from(slot) * window.stride,
                    irq: window.first_intid + slot,
                })
            })
        })
    });
    found.unwrap_or_else(|| {
        crate::log(b"virtio: mmio window map failed\n");
        [None; N]
    })
}
