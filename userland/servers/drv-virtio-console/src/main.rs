//J987_r54_001
//J990_r58_001
#![no_std]
#![no_main]
//! `drv-virtio-console`: carries bytes between a virtio PCI console and Sora.
//!
//! The bootstrap channel first delivers one [`kumo_virtio::pci::Bootstrap`] frame with a Resource
//! bounded to the console's register pages and one interrupt vector, then a [`DmaGrant`] with
//! the memory it shares with the device. After that it is the
//! terminal: each message to Sora is input from the host, and each message from Sora is output.
//!
//! Neither side can make the other's data pile up here. Input Sora has no room for stays in the
//! receive buffer it arrived in, and output the host has no room for stays in Sora's channel,
//! whose bound Sora respects.

use kumo_abi::{Errno, Handle, VmarFlags};
use kumo_rt::{
    channel_read_with_handle, channel_try_read_with_handle, channel_try_write, handle_close,
    handle_koid, interrupt_complete, interrupt_create, interrupt_wait, port_bind, port_create,
    port_unbind, port_wait, resource_mint_mmio, timer_create, vmar_map,
};
use kumo_virtio::blk::acknowledge_interrupt;
use kumo_virtio::console::{region_len, Console, BUFFER_LEN};
use kumo_virtio::ids;
use kumo_virtio::mapped::{Dma, DmaGrant, PciWindow};
use kumo_virtio::pci::{Bootstrap, PciTransport};

kumo_rt::entry!(main);

const REGISTERS_VA: u64 = kumo_rt::USER_WINDOW_BASE + 0x0000_0000_1100_0000;
const DMA_VA: u64 = kumo_rt::USER_WINDOW_BASE + 0x0000_0000_1200_0000;
/// How soon to offer Sora input again after its channel was full. Nothing signals that a reader
/// made room.
const RETRY_NS: u64 = 10_000_000;

fn fail(message: &[u8]) -> ! {
    let _ = kumo_rt::log_write(kumo_abi::sys::log_level::ERR, message);
    kumo_rt::process_exit(1)
}

fn valid(raw: u64) -> Option<Handle> {
    (raw != 0 && raw != u64::MAX).then_some(Handle(raw as u32))
}

fn map(vmo: Handle, va: u64, len: u64, flags: VmarFlags) -> bool {
    vmar_map(
        Handle(0),
        vmo,
        0,
        va,
        len,
        (VmarFlags::READ | VmarFlags::WRITE | flags).0,
    ) == 0
}

/// A one-shot timer bound to `port`, and its identity there.
fn arm_retry(port: Handle) -> Option<(Handle, u64)> {
    let timer = valid(timer_create(RETRY_NS))?;
    if port_bind(port, timer) != 0 {
        let _ = handle_close(timer);
        return None;
    }
    Some((timer, handle_koid(timer)))
}

#[no_mangle]
extern "C" fn main(_arg0: u64, bootstrap: u64) -> ! {
    let sora = Handle(bootstrap as u32);
    let mut frame = [0u8; Bootstrap::LEN];
    let (n, raw) = channel_read_with_handle(sora, frame.as_mut_ptr(), frame.len());
    let (Some(resource), Some(boot)) = (valid(raw), frame.get(..n).and_then(Bootstrap::decode))
    else {
        fail(b"drv-virtio-console: bad bootstrap\n");
    };
    let window = u64::from(boot.layout.len);
    let Some(irq) = valid(interrupt_create(resource, boot.irq)) else {
        fail(b"drv-virtio-console: interrupt create failed\n");
    };
    if !valid(resource_mint_mmio(resource, boot.layout.base, window))
        .is_some_and(|registers| map(registers, REGISTERS_VA, window, VmarFlags::DEVICE))
    {
        fail(b"drv-virtio-console: register map failed\n");
    }
    let Ok(len) = region_len() else {
        fail(b"drv-virtio-console: bad region layout\n");
    };
    let mut frame = [0u8; DmaGrant::LEN];
    let (n, dma) = channel_read_with_handle(sora, frame.as_mut_ptr(), frame.len());
    let Some(DmaGrant { phys, .. }) = frame
        .get(..n)
        .and_then(|frame| DmaGrant::decode(frame, len))
        .filter(|grant| valid(dma).is_some_and(|dma| map(dma, DMA_VA, grant.len, VmarFlags(0))))
    else {
        fail(b"drv-virtio-console: no DMA memory\n");
    };
    // SAFETY: both ranges were just mapped, for this process's whole life, and are used only
    // through these two values; `decode` checked the layout against the window.
    let (registers, mut mem) =
        unsafe { (PciWindow::new(REGISTERS_VA), Dma::new(DMA_VA, phys, len)) };
    let mut io = PciTransport::new(registers, boot.layout, ids::CONSOLE);

    let Some(port) = valid(port_create()) else {
        fail(b"drv-virtio-console: port create failed\n");
    };
    let irq_koid = handle_koid(irq);
    if port_bind(port, irq) != 0 || port_bind(port, sora) != 0 {
        fail(b"drv-virtio-console: port bind failed\n");
    }
    let Ok(mut console) = Console::start(&mut io, &mut mem) else {
        fail(b"drv-virtio-console: device refused\n");
    };
    let _ = kumo_rt::log_write(
        kumo_abi::sys::log_level::INFO,
        b"drv-virtio-console: online\n",
    );

    let mut typed = [0u8; BUFFER_LEN];
    let mut held: Option<(usize, usize)> = None;
    let mut retry: Option<(Handle, u64)> = None;
    let mut output = [0u8; BUFFER_LEN];
    let (mut at, mut end) = (0, 0);
    loop {
        // The host's typing, to Sora.
        loop {
            if held.is_none() {
                held = match console.receive(&mut mem, &mut typed) {
                    Ok(input) => input,
                    Err(_) => fail(b"drv-virtio-console: receive queue corrupt\n"),
                };
            }
            let Some((slot, len)) = held else { break };
            if len != 0 {
                let status = channel_try_write(sora, &typed[..len]);
                if status == Errno::ShouldWait.status() {
                    retry = retry.or_else(|| arm_retry(port));
                    break;
                }
                if status != 0 {
                    kumo_rt::process_exit(0); // Sora closed the terminal
                }
            }
            console.release(&mut io, &mut mem, slot);
            held = None;
        }

        // Sora's output, to the host.
        if console.reclaim(&mut mem).is_err() {
            fail(b"drv-virtio-console: transmit queue corrupt\n");
        }
        while console.can_send() {
            if at == end {
                let Some((n, extra)) =
                    channel_try_read_with_handle(sora, output.as_mut_ptr(), output.len())
                else {
                    break;
                };
                if let Some(extra) = valid(extra) {
                    let _ = handle_close(extra);
                }
                if n == 0 || n > output.len() {
                    kumo_rt::process_exit(0);
                }
                (at, end) = (0, n);
            }
            at += console.send(&mut io, &mut mem, &output[at..end]);
        }

        let source = port_wait(port);
        if source == irq_koid {
            // Unmask before looking at the queues, so a completion in between interrupts again.
            interrupt_wait(irq);
            acknowledge_interrupt(&mut io);
            interrupt_complete(irq);
        } else if let Some((timer, _)) = retry.take_if(|(_, koid)| *koid == source) {
            let _ = port_unbind(port, timer);
            let _ = handle_close(timer);
        }
    }
}
