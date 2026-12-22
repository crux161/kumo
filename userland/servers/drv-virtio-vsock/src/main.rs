//J987_r54_001
//J990_r58_001
#![no_std]
#![no_main]
//! `drv-virtio-vsock`: carries one stream of bytes at a time between a program in KUMO and the
//! host's Baton service, over a virtio PCI socket device.
//!
//! The bootstrap channel first delivers one [`kumo_virtio::pci::Bootstrap`] frame with a Resource
//! bounded to the device's register pages and one interrupt vector, then a [`DmaGrant`] with
//! the memory it shares with the device. After that it is Sora's admin
//! channel: each `S` message carries the driver's end of a channel for one program. The driver
//! opens a fresh connection for it, ending the one before, and each side closing ends the other.
//! Where connections go is fixed here, so holding such a channel means talking to Baton and
//! nothing else.
//!
//! Neither side can make the other's data pile up here. Bytes the program has no room for stay in
//! the receive buffers they arrived in, and bytes the host has no room for stay in the channel.

use kumo_abi::{Errno, Handle, VmarFlags};
use kumo_rt::{
    channel_read_with_handle, channel_try_read_with_handle, channel_try_write, clock_get,
    handle_close, handle_koid, interrupt_complete, interrupt_create, interrupt_wait, port_bind,
    port_create, port_unbind, port_wait, resource_mint_mmio, timer_create, vmar_map,
};
use kumo_virtio::blk::acknowledge_interrupt;
use kumo_virtio::ids;
use kumo_virtio::mapped::{Dma, DmaGrant, PciWindow};
use kumo_virtio::pci::{Bootstrap, PciTransport};
use kumo_virtio::vsock::{region_len, Incoming, Vsock, PAYLOAD};

kumo_rt::entry!(main);

const REGISTERS_VA: u64 = kumo_rt::USER_WINDOW_BASE + 0x0000_0000_1100_0000;
const DMA_VA: u64 = kumo_rt::USER_WINDOW_BASE + 0x0000_0000_1200_0000;
/// The admin message that carries a program's channel.
const STREAM_TAG: u8 = b'S';
/// How soon to offer a program its data again after its channel was full. Nothing signals that a
/// reader made room.
const RETRY_NS: u64 = 10_000_000;

fn fail(message: &[u8]) -> ! {
    let _ = kumo_rt::log_write(kumo_abi::sys::log_level::ERR, message);
    kumo_rt::process_exit(1)
}

fn note(message: &[u8]) {
    let _ = kumo_rt::log_write(kumo_abi::sys::log_level::INFO, message);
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

/// One program's channel, bound to the port.
struct Client {
    channel: Handle,
    port: Handle,
}

impl Client {
    fn new(port: Handle, channel: Handle) -> Option<Self> {
        if port_bind(port, channel) != 0 {
            let _ = handle_close(channel);
            return None;
        }
        Some(Self { channel, port })
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = port_unbind(self.port, self.channel);
        let _ = handle_close(self.channel);
    }
}

/// The newest channel Sora has sent, or `None` when there is none waiting. The flag says whether
/// Sora is still there.
fn take_grant(admin: Handle) -> (Option<Handle>, bool) {
    let mut newest = None;
    loop {
        let mut tag = [0u8; 1];
        let Some((n, raw)) = channel_try_read_with_handle(admin, tag.as_mut_ptr(), tag.len())
        else {
            return (newest, true);
        };
        if n == 0 {
            return (newest, false);
        }
        let Some(channel) = valid(raw) else { continue };
        let unused = if n == 1 && tag[0] == STREAM_TAG {
            newest.replace(channel)
        } else {
            Some(channel)
        };
        if let Some(unused) = unused {
            let _ = handle_close(unused);
        }
    }
}

#[no_mangle]
extern "C" fn main(_arg0: u64, bootstrap: u64) -> ! {
    let admin = Handle(bootstrap as u32);
    let mut frame = [0u8; Bootstrap::LEN];
    let (n, raw) = channel_read_with_handle(admin, frame.as_mut_ptr(), frame.len());
    let (Some(resource), Some(boot)) = (valid(raw), frame.get(..n).and_then(Bootstrap::decode))
    else {
        fail(b"drv-virtio-vsock: bad bootstrap\n");
    };
    let window = u64::from(boot.layout.len);
    let Some(irq) = valid(interrupt_create(resource, boot.irq)) else {
        fail(b"drv-virtio-vsock: interrupt create failed\n");
    };
    if !valid(resource_mint_mmio(resource, boot.layout.base, window))
        .is_some_and(|registers| map(registers, REGISTERS_VA, window, VmarFlags::DEVICE))
    {
        fail(b"drv-virtio-vsock: register map failed\n");
    }
    let Ok(len) = region_len() else {
        fail(b"drv-virtio-vsock: bad region layout\n");
    };
    let mut frame = [0u8; DmaGrant::LEN];
    let (n, dma) = channel_read_with_handle(admin, frame.as_mut_ptr(), frame.len());
    let Some(DmaGrant { phys, .. }) = frame
        .get(..n)
        .and_then(|frame| DmaGrant::decode(frame, len))
        .filter(|grant| valid(dma).is_some_and(|dma| map(dma, DMA_VA, grant.len, VmarFlags(0))))
    else {
        fail(b"drv-virtio-vsock: no DMA memory\n");
    };
    // SAFETY: both ranges were just mapped, for this process's whole life, and are used only
    // through these two values; `decode` checked the layout against the window.
    let (registers, mut mem) =
        unsafe { (PciWindow::new(REGISTERS_VA), Dma::new(DMA_VA, phys, len)) };
    let mut io = PciTransport::new(registers, boot.layout, ids::SOCKET);

    let Some(port) = valid(port_create()) else {
        fail(b"drv-virtio-vsock: port create failed\n");
    };
    let irq_koid = handle_koid(irq);
    if port_bind(port, irq) != 0 || port_bind(port, admin) != 0 {
        fail(b"drv-virtio-vsock: port bind failed\n");
    }
    let Ok(mut vsock) = Vsock::start(&mut io, &mut mem, clock_get() as u32) else {
        fail(b"drv-virtio-vsock: device refused\n");
    };
    note(b"drv-virtio-vsock: online\n");

    let mut admin_open = true;
    let mut client: Option<Client> = None;
    let mut input = [0u8; PAYLOAD];
    // Data from the host the client had no room for: its buffer and length.
    let mut held: Option<(usize, usize)> = None;
    let mut retry: Option<(Handle, u64)> = None;
    // The client's last message, and what of it is still to be sent.
    let mut output = [0u8; PAYLOAD];
    let (mut at, mut end) = (0, 0);
    loop {
        if admin_open {
            let (grant, open) = take_grant(admin);
            if let Some(channel) = grant {
                drop(client.take());
                (at, end) = (0, 0);
                if let Some((slot, _)) = held.take() {
                    vsock.release(&mut io, &mut mem, slot);
                }
                client = Client::new(port, channel);
                if client.is_some() {
                    vsock.connect(&mut io, &mut mem, baton::PORT);
                } else {
                    vsock.close(&mut io, &mut mem);
                }
            }
            if !open {
                admin_open = false;
                let _ = port_unbind(port, admin);
                let _ = handle_close(admin);
            }
        }

        // The host's bytes, to the client.
        loop {
            if held.is_none() {
                held = match vsock.receive(&mut io, &mut mem, &mut input) {
                    Ok(Some(Incoming::Data { slot, len })) => Some((slot, len)),
                    Ok(Some(Incoming::Open)) => continue,
                    Ok(Some(Incoming::Closed)) => {
                        // The client still reads what is in its channel, and then sees the end.
                        client = None;
                        continue;
                    }
                    Ok(None) => break,
                    Err(_) => fail(b"drv-virtio-vsock: device broke the rules\n"),
                };
            }
            let Some((slot, len)) = held else { break };
            if let Some(open) = &client {
                let status = channel_try_write(open.channel, &input[..len]);
                if status == Errno::ShouldWait.status() {
                    retry = retry.or_else(|| arm_retry(port));
                    break;
                }
                if status != 0 {
                    client = None;
                    vsock.close(&mut io, &mut mem);
                }
            }
            vsock.release(&mut io, &mut mem, slot);
            vsock.used(&mut io, &mut mem, len);
            held = None;
        }

        // The client's bytes, to the host.
        if vsock.reclaim(&mut io, &mut mem).is_err() {
            fail(b"drv-virtio-vsock: device broke the rules\n");
        }
        while let Some(open) = &client {
            if at == end {
                let Some((n, extra)) =
                    channel_try_read_with_handle(open.channel, output.as_mut_ptr(), output.len())
                else {
                    break;
                };
                if let Some(extra) = valid(extra) {
                    let _ = handle_close(extra);
                }
                if n == 0 || n > output.len() {
                    client = None;
                    vsock.close(&mut io, &mut mem);
                    break;
                }
                (at, end) = (0, n);
            }
            let sent = vsock.send(&mut io, &mut mem, &output[at..end]);
            if sent == 0 {
                break;
            }
            at += sent;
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
