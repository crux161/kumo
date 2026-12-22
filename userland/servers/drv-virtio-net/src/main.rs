//J987_r54_001
//J990_r58_001
#![no_std]
#![no_main]
//! `drv-virtio-net`: a KNF1 frame provider (DESIGN/026 section 3) over a virtio PCI network device.
//!
//! The bootstrap channel first delivers one [`kumo_virtio::pci::Bootstrap`] frame with a Resource
//! bounded to the device's register pages and one interrupt vector, then a [`DmaGrant`] with
//! the memory it shares with the device. After that it is Sora's admin
//! channel: each `F` message carries the provider end of a frame channel to one netstack instance,
//! and replaces the one before it.
//!
//! Frames netstack has no credit for stay in the receive buffers they arrived in, so a burst queues
//! in the host, which has room, instead of being dropped here.

use kumo_abi::{Handle, VmarFlags};
use kumo_netstack::budget::{self, RX_CREDIT, TX_CREDIT};
use kumo_netstack::frame::{decode, encode, Body, Frame, TxStatus, HEADER_LEN};
use kumo_netstack::provider::Provider;
use kumo_rt::{
    channel_read_with_handle, channel_try_read_with_handle, channel_write, handle_close,
    handle_koid, interrupt_complete, interrupt_create, interrupt_wait, port_bind, port_create,
    port_unbind, port_wait, resource_mint_mmio, vmar_map,
};
use kumo_virtio::blk::acknowledge_interrupt;
use kumo_virtio::ids;
use kumo_virtio::mapped::{Dma, DmaGrant, PciWindow};
use kumo_virtio::net::{region_len, Net, Received, FRAME_MAX, TRANSMIT_BUFFERS};
use kumo_virtio::pci::{Bootstrap, PciTransport};

kumo_rt::entry!(main);

const REGISTERS_VA: u64 = kumo_rt::USER_WINDOW_BASE + 0x0000_0000_1100_0000;
const DMA_VA: u64 = kumo_rt::USER_WINDOW_BASE + 0x0000_0000_1200_0000;
/// The admin message that carries a fresh frame channel.
const FRAME_CHANNEL_TAG: u8 = b'F';
const _: () = assert!(FRAME_MAX == budget::FRAME_MAX && TRANSMIT_BUFFERS as usize == TX_CREDIT);

fn fail(message: &[u8]) -> ! {
    let _ = kumo_rt::log_write(kumo_abi::sys::log_level::ERR, message);
    kumo_rt::process_exit(1)
}

fn note(message: &[u8]) {
    let _ = kumo_rt::log_write(kumo_abi::sys::log_level::NOTICE, message);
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

/// The channel to one netstack instance, bound to the port, and the protocol state over it.
struct Link {
    channel: Handle,
    port: Handle,
    provider: Provider,
}

impl Link {
    /// Open a generation on a fresh channel: this device's address, then its link state. The
    /// device reports no speed, and without the status feature its link counts as always up.
    fn open(port: Handle, channel: Handle, mac: [u8; 6]) -> Option<Self> {
        if port_bind(port, channel) != 0 {
            let _ = handle_close(channel);
            return None;
        }
        let mut link = Self {
            channel,
            port,
            provider: Provider::new(),
        };
        let hello = link.provider.hello(mac);
        let up = link.provider.link(true, true, 0);
        (link.write(Some(hello)) && link.write(up)).then_some(link)
    }

    /// Send what the protocol state produced. False: the channel is no longer in step with it.
    fn write(&self, frame: Option<Frame<'_>>) -> bool {
        let mut wire = [0u8; FRAME_MAX + HEADER_LEN];
        frame
            .and_then(|frame| encode(&frame, &mut wire))
            .is_some_and(|n| channel_write(self.channel, wire.as_ptr(), n) == 0)
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = port_unbind(self.port, self.channel);
        let _ = handle_close(self.channel);
    }
}

/// The newest frame channel Sora has sent, or `None` when there is none waiting. The flag says
/// whether Sora is still there.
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
        let unused = if n == 1 && tag[0] == FRAME_CHANNEL_TAG {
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
        fail(b"drv-virtio-net: bad bootstrap\n");
    };
    let window = u64::from(boot.layout.len);
    let Some(irq) = valid(interrupt_create(resource, boot.irq)) else {
        fail(b"drv-virtio-net: interrupt create failed\n");
    };
    if !valid(resource_mint_mmio(resource, boot.layout.base, window))
        .is_some_and(|registers| map(registers, REGISTERS_VA, window, VmarFlags::DEVICE))
    {
        fail(b"drv-virtio-net: register map failed\n");
    }
    let Ok(len) = region_len() else {
        fail(b"drv-virtio-net: bad region layout\n");
    };
    let mut frame = [0u8; DmaGrant::LEN];
    let (n, dma) = channel_read_with_handle(admin, frame.as_mut_ptr(), frame.len());
    let Some(DmaGrant { phys, .. }) = frame
        .get(..n)
        .and_then(|frame| DmaGrant::decode(frame, len))
        .filter(|grant| valid(dma).is_some_and(|dma| map(dma, DMA_VA, grant.len, VmarFlags(0))))
    else {
        fail(b"drv-virtio-net: no DMA memory\n");
    };
    // SAFETY: both ranges were just mapped, for this process's whole life, and are used only
    // through these two values; `decode` checked the layout against the window.
    let (registers, mut mem) =
        unsafe { (PciWindow::new(REGISTERS_VA), Dma::new(DMA_VA, phys, len)) };
    let mut io = PciTransport::new(registers, boot.layout, ids::NETWORK);

    let Some(port) = valid(port_create()) else {
        fail(b"drv-virtio-net: port create failed\n");
    };
    let irq_koid = handle_koid(irq);
    if port_bind(port, irq) != 0 || port_bind(port, admin) != 0 {
        fail(b"drv-virtio-net: port bind failed\n");
    }
    let Ok(mut net) = Net::start(&mut io, &mut mem) else {
        fail(b"drv-virtio-net: device refused\n");
    };
    note(b"drv-virtio-net: online\n");

    let mut admin_open = true;
    let mut link: Option<Link> = None;
    // Transmit buffers whose frames came from a channel that has since been replaced: their
    // completions answer nobody.
    let (mut sent, mut stale) = (0u32, 0u32);
    let mut frame = [0u8; FRAME_MAX];
    let mut held: Option<Received> = None;
    loop {
        if admin_open {
            let (grant, open) = take_grant(admin);
            if let Some(channel) = grant {
                stale = sent;
                link = None;
                link = Link::open(port, channel, net.mac());
                note(if link.is_some() {
                    b"drv-virtio-net: frame channel open\n"
                } else {
                    b"drv-virtio-net: frame channel refused\n"
                });
            }
            if !open {
                admin_open = false;
                let _ = port_unbind(port, admin);
                let _ = handle_close(admin);
            }
        }

        // Finished transmissions, answered in the order netstack sent them.
        loop {
            let slot = match net.reclaim(&mut mem) {
                Ok(Some(slot)) => slot,
                Ok(None) => break,
                Err(_) => fail(b"drv-virtio-net: transmit queue corrupt\n"),
            };
            let bit = 1 << slot;
            sent &= !bit;
            if stale & bit != 0 {
                stale &= !bit;
            } else if let Some(open) = &mut link {
                let done = open.provider.tx_done(TxStatus::HandedToBus);
                if !open.write(done) {
                    link = None;
                }
            }
        }

        // Netstack's messages. While every transmit buffer is out they wait in the channel, whose
        // depth netstack's credit bounds.
        while net.can_send() {
            let Some(open) = &mut link else { break };
            let mut wire = [0u8; FRAME_MAX + HEADER_LEN];
            let Some((n, extra)) =
                channel_try_read_with_handle(open.channel, wire.as_mut_ptr(), wire.len())
            else {
                break;
            };
            if let Some(extra) = valid(extra) {
                let _ = handle_close(extra);
            }
            let message = wire.get(..n).and_then(|bytes| decode(bytes, 0).ok());
            let ok = match message {
                Some(message) if open.provider.accept(&message).is_ok() => match message.body {
                    Body::TxFrame(frame) => match net.send(&mut io, &mut mem, frame) {
                        Some(slot) => {
                            sent |= 1 << slot;
                            true
                        }
                        None => {
                            let done = open.provider.tx_done(TxStatus::Dropped);
                            open.write(done)
                        }
                    },
                    Body::QueryCounters => {
                        let counters = open.provider.counters_frame();
                        open.write(counters)
                    }
                    _ => true,
                },
                _ => false,
            };
            if !ok {
                note(b"drv-virtio-net: frame channel closed\n");
                stale = sent;
                link = None;
            }
        }

        // The network's frames.
        loop {
            if held.is_none() {
                held = match net.receive(&mut mem, &mut frame) {
                    Ok(received) => received,
                    Err(_) => fail(b"drv-virtio-net: receive queue corrupt\n"),
                };
            }
            let Some(received) = held else { break };
            if let Some(open) = &mut link {
                let ok = match received.len {
                    Some(_) if open.provider.rx_outstanding() >= RX_CREDIT as u32 => break,
                    Some(len) => {
                        let rx = open.provider.send_rx(&frame[..len]);
                        open.write(rx)
                    }
                    None => {
                        open.provider.note_rx_bad();
                        true
                    }
                };
                if !ok {
                    stale = sent;
                    link = None;
                }
            }
            net.release(&mut io, &mut mem, received.slot);
            held = None;
        }

        if port_wait(port) == irq_koid {
            // Unmask before looking at the queues, so a completion in between interrupts again.
            interrupt_wait(irq);
            acknowledge_interrupt(&mut io);
            interrupt_complete(irq);
        }
    }
}
