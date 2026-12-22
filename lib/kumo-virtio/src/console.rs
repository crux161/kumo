//J987_r54_001
//! The virtio console (virtio 1.2 section 5.3), one port and no `MULTIPORT`: queue 0 brings bytes
//! in and queue 1 takes bytes out. The device has no request format, so each buffer is just bytes.
//!
//! Everything lives in ONE physically contiguous region the driver owns ([`DmaRegion`]), one
//! [`BufferQueue`] after the other.

use crate::blk::DmaRegion;
use crate::buffers::{BufferQueue, Shape};
use crate::{ids, mmio, negotiate, start_device, Error, MmioIdentity, RegisterIo};

pub const BUFFERS: u16 = 16;
/// Sora reads at most this many bytes per message, so one buffer is one message.
pub const BUFFER_LEN: usize = 256;
const RECEIVE: u16 = 0;
const TRANSMIT: u16 = 1;
const SHAPE: Shape = Shape {
    buffers: BUFFERS,
    buffer_len: BUFFER_LEN,
};

/// How many bytes of contiguous, zeroed DMA memory [`Console::start`] needs.
pub fn region_len() -> Result<usize, Error> {
    Ok(2 * SHAPE.span()?)
}

/// A live console: both queues running, every receive buffer with the device.
pub struct Console {
    receive: BufferQueue,
    transmit: BufferQueue,
    /// Whether the last byte sent was a carriage return.
    after_cr: bool,
}

impl Console {
    /// Negotiate with the device, set up both queues in `mem` and hand it the receive buffers.
    pub fn start(io: &mut impl RegisterIo, mem: &mut impl DmaRegion) -> Result<Self, Error> {
        let identity = MmioIdentity::new(
            io.read32(mmio::MAGIC_VALUE),
            io.read32(mmio::VERSION),
            io.read32(mmio::DEVICE_ID),
            io.read32(mmio::VENDOR_ID),
        )
        .require_modern(ids::CONSOLE)?;
        // No optional feature: size, multiport and emergency write are all left alone.
        let negotiated = negotiate(io, identity, |_| Ok(0))?;
        let receive = BufferQueue::receive(io, mem, negotiated, RECEIVE, 0, SHAPE)?;
        let transmit = BufferQueue::transmit(io, mem, negotiated, TRANSMIT, SHAPE.span()?, SHAPE)?;
        start_device(io)?;
        let mut console = Self {
            receive,
            transmit,
            after_cr: false,
        };
        while let Some(slot) = console.receive.free() {
            console.receive.post(mem, slot, BUFFER_LEN);
        }
        io.write32(mmio::QUEUE_NOTIFY, u32::from(RECEIVE));
        Ok(console)
    }

    /// Copy the next input into `out` and return its length and buffer. The buffer stays the
    /// driver's until [`Self::release`], so input nobody can take yet stops the host's writes
    /// instead of piling up in the guest.
    pub fn receive(
        &mut self,
        mem: &mut impl DmaRegion,
        out: &mut [u8; BUFFER_LEN],
    ) -> Result<Option<(usize, usize)>, Error> {
        let Some((slot, len)) = self.receive.take(mem)? else {
            return Ok(None);
        };
        mem.read(self.receive.buffer(slot), &mut out[..len]);
        Ok(Some((slot, len)))
    }

    /// Return a receive buffer to the device.
    pub fn release(&mut self, io: &mut impl RegisterIo, mem: &mut impl DmaRegion, slot: usize) {
        self.receive.post(mem, slot, BUFFER_LEN);
        io.write32(mmio::QUEUE_NOTIFY, u32::from(RECEIVE));
    }

    /// Take back the transmit buffers the device has finished with.
    pub fn reclaim(&mut self, mem: &mut impl DmaRegion) -> Result<(), Error> {
        while self.transmit.take(mem)?.is_some() {}
        Ok(())
    }

    /// Whether [`Self::send`] can take a byte now.
    pub fn can_send(&self) -> bool {
        self.transmit.free().is_some()
    }

    /// Send the start of `bytes` in one buffer and return how many it took: 0 when every buffer
    /// is with the device. A terminal needs a carriage return before each newline, as COM1 gets.
    pub fn send(
        &mut self,
        io: &mut impl RegisterIo,
        mem: &mut impl DmaRegion,
        bytes: &[u8],
    ) -> usize {
        let Some(slot) = self.transmit.free().filter(|_| !bytes.is_empty()) else {
            return 0;
        };
        let mut out = [0; BUFFER_LEN];
        let (mut len, mut taken) = (0, 0);
        for &byte in bytes {
            let add_cr = byte == b'\n' && !self.after_cr;
            if len + 1 + usize::from(add_cr) > BUFFER_LEN {
                break;
            }
            if add_cr {
                out[len] = b'\r';
                len += 1;
            }
            out[len] = byte;
            len += 1;
            taken += 1;
            self.after_cr = byte == b'\r';
        }
        mem.write(self.transmit.buffer(slot), &out[..len]);
        self.transmit.post(mem, slot, len);
        io.write32(mmio::QUEUE_NOTIFY, u32::from(TRANSMIT));
        taken
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::buffers::fake::{Device, Region};
    use crate::device_features;
    use std::vec::Vec;

    /// The host types `bytes`; how many the guest had room for.
    fn input(device: &mut Device, bytes: &[u8]) -> usize {
        let pieces = bytes.chunks(BUFFER_LEN);
        pieces
            .take_while(|p| device.deliver(p))
            .map(<[u8]>::len)
            .sum()
    }

    /// The host reads everything sent so far.
    fn output(device: &mut Device) -> Vec<u8> {
        let mut out = Vec::new();
        while let Some((head, bytes)) = device.sent() {
            out.extend(bytes);
            device.complete(1, head, 0);
        }
        out
    }

    fn started() -> (Device, Region, Console) {
        let (mut device, mut mem) = Device::new(ids::CONSOLE, region_len().unwrap());
        let console = Console::start(&mut device, &mut mem).unwrap();
        (device, mem, console)
    }

    #[test]
    fn takes_only_version_one_and_offers_every_receive_buffer() {
        let (mut device, _, _) = started();
        assert_eq!(
            device.accepted,
            [0, (device_features::VERSION_1 >> 32) as u32]
        );
        assert_eq!(device.notified, [0]);
        assert_eq!((0..99).take_while(|_| device.pop(0).is_some()).count(), 16);
        assert!(device.pop(1).is_none(), "nothing is sent unasked");
    }

    #[test]
    fn refuses_another_device() {
        let (mut device, mut mem, _) = started();
        device.id = ids::BLOCK;
        assert_eq!(
            Console::start(&mut device, &mut mem).err(),
            Some(Error::UnsupportedDevice)
        );
    }

    #[test]
    fn input_keeps_its_order_past_the_index_wrap() {
        let (mut device, mut mem, mut console) = started();
        let mut out = [0; BUFFER_LEN];
        for round in 0..70_000u32 {
            let typed = round.to_le_bytes();
            assert_eq!(input(&mut device, &typed), 4);
            let (slot, len) = console.receive(&mut mem, &mut out).unwrap().unwrap();
            assert_eq!(out[..len], typed);
            console.release(&mut device, &mut mem, slot);
        }
        assert_eq!(console.receive(&mut mem, &mut out), Ok(None));
    }

    #[test]
    fn input_nobody_takes_stops_the_host() {
        let (mut device, mut mem, mut console) = started();
        assert_eq!(input(&mut device, &[b'x'; 5000]), 4096);
        let mut out = [0; BUFFER_LEN];
        let (slot, _) = console.receive(&mut mem, &mut out).unwrap().unwrap();
        assert_eq!(
            input(&mut device, b"y"),
            0,
            "a held buffer is not the device's"
        );
        console.release(&mut device, &mut mem, slot);
        assert_eq!(input(&mut device, b"y"), 1);
    }

    #[test]
    fn output_waits_for_the_host_and_loses_nothing() {
        let (mut device, mut mem, mut console) = started();
        let text: Vec<u8> = (0..20_000u32).map(|i| b'a' + (i % 23) as u8).collect();
        let (mut sent, mut seen) = (0, Vec::new());
        while sent < text.len() {
            let n = console.send(&mut device, &mut mem, &text[sent..]);
            sent += n;
            if n == 0 {
                assert!(!console.can_send());
                seen.extend(output(&mut device));
                console.reclaim(&mut mem).unwrap();
            }
        }
        seen.extend(output(&mut device));
        assert_eq!(seen, text);
        assert_eq!(device.notified.last(), Some(&1));
    }

    #[test]
    fn newlines_get_one_carriage_return() {
        let (mut device, mut mem, mut console) = started();
        for piece in [&b"a\nb\r"[..], b"\nc\r\n", b"\n"] {
            assert_eq!(
                console.send(&mut device, &mut mem, piece),
                piece.len(),
                "a pair split over two messages stays one"
            );
        }
        assert_eq!(output(&mut device), b"a\r\nb\r\nc\r\n\r\n");
        // A newline that no longer fits with its carriage return waits for the next buffer.
        let mut line = [b'x'; BUFFER_LEN];
        line[BUFFER_LEN - 1] = b'\n';
        assert_eq!(console.send(&mut device, &mut mem, &line), BUFFER_LEN - 1);
    }

    #[test]
    fn a_buffer_the_device_was_not_given_is_an_error() {
        for (head, len) in [(16, 1), (0, 257)] {
            let (mut device, mut mem, mut console) = started();
            device.complete(0, head, len);
            let mut out = [0; BUFFER_LEN];
            assert_eq!(
                console.receive(&mut mem, &mut out),
                Err(Error::UsedRingInvalid)
            );
        }
        let (mut device, mut mem, mut console) = started();
        device.complete(1, 3, 0);
        assert_eq!(console.reclaim(&mut mem), Err(Error::UsedRingInvalid));
    }
}
