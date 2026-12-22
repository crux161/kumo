//! The virtio console (virtio 1.2 section 5.3), one port and no `MULTIPORT`: queue 0 brings bytes
//! in and queue 1 takes bytes out. The device has no request format, so each buffer is just bytes.
//!
//! Everything lives in ONE physically contiguous region the driver owns ([`DmaRegion`]): for each
//! queue its rings, then one page of buffers. Descriptor `i` always names buffer `i`, so a buffer
//! is either posted to the device or the driver's, and a bit per buffer says which.

use crate::blk::DmaRegion;
use crate::{
    enable_queue, ids, mmio, negotiate, start_device, ActiveSplitQueue, Error, MmioIdentity,
    NegotiatedFeatures, RegisterIo, SplitDescriptor, SplitQueueLayout, SplitQueueMemory,
    SPLIT_QUEUE_ALIGN,
};

pub const BUFFERS: u16 = 16;
/// Sora reads at most this many bytes per message, so one buffer is one message.
pub const BUFFER_LEN: usize = 256;
const RECEIVE: u16 = 0;
const TRANSMIT: u16 = 1;
const PAGE: usize = SPLIT_QUEUE_ALIGN as usize;
const _: () = assert!(BUFFERS as usize * BUFFER_LEN <= PAGE);

/// Offsets in one queue's half of the region.
fn queue_span() -> Result<(usize, usize), Error> {
    let rings = SplitQueueLayout::new(BUFFERS, SPLIT_QUEUE_ALIGN)?.total_len as usize;
    let buffers = rings.next_multiple_of(PAGE);
    Ok((buffers, buffers + PAGE))
}

/// How many bytes of contiguous, zeroed DMA memory [`Console::start`] needs.
pub fn region_len() -> Result<usize, Error> {
    Ok(2 * queue_span()?.1)
}

/// One queue whose descriptors each own a fixed buffer.
struct BufferQueue {
    queue: ActiveSplitQueue,
    /// Where this queue's rings start in the region.
    base: usize,
    buffers: usize,
    device_writes: bool,
    avail_idx: u16,
    used_seen: u16,
    /// Bit `i`: the device has buffer `i`.
    posted: u32,
}

impl BufferQueue {
    fn buffer(&self, slot: usize) -> usize {
        self.buffers + slot * BUFFER_LEN
    }

    fn free(&self) -> Option<usize> {
        let slot = self.posted.trailing_ones() as usize;
        (slot < usize::from(self.queue.layout.queue_size)).then_some(slot)
    }

    /// Give buffer `slot` to the device. The caller notifies it.
    fn post(&mut self, mem: &mut impl DmaRegion, slot: usize, len: usize) {
        debug_assert!(self.posted & 1 << slot == 0 && len <= BUFFER_LEN);
        let layout = self.queue.layout;
        let mut desc = SplitDescriptor::new(
            mem.device_addr() + self.buffer(slot) as u64,
            len as u32,
            0,
            0,
        );
        if self.device_writes {
            desc = desc.writable();
        }
        let table = self.base + layout.desc_offset as usize;
        mem.write(table + slot * SplitDescriptor::ENCODED_LEN, &desc.encode());
        let avail = self.base + layout.avail_offset as usize;
        let entry = usize::from(self.avail_idx % layout.queue_size);
        mem.write(avail + 4 + entry * 2, &(slot as u16).to_le_bytes());
        mem.barrier();
        self.avail_idx = self.avail_idx.wrapping_add(1);
        mem.write(avail + 2, &self.avail_idx.to_le_bytes());
        mem.barrier();
        self.posted |= 1 << slot;
    }

    /// The next buffer the device is done with, and how many bytes it wrote there.
    fn take(&mut self, mem: &mut impl DmaRegion) -> Result<Option<(usize, usize)>, Error> {
        let layout = self.queue.layout;
        let used = self.base + layout.used_offset as usize;
        let mut idx = [0; 2];
        mem.read(used + 2, &mut idx);
        if u16::from_le_bytes(idx) == self.used_seen {
            return Ok(None);
        }
        mem.barrier();
        let entry = usize::from(self.used_seen % layout.queue_size);
        let mut elem = [0; 8];
        mem.read(used + 4 + entry * 8, &mut elem);
        let slot = u32::from_le_bytes([elem[0], elem[1], elem[2], elem[3]]);
        let len = u32::from_le_bytes([elem[4], elem[5], elem[6], elem[7]]) as usize;
        if slot >= u32::from(layout.queue_size) || self.posted & 1 << slot == 0 || len > BUFFER_LEN
        {
            return Err(Error::UsedRingInvalid);
        }
        self.used_seen = self.used_seen.wrapping_add(1);
        self.posted &= !(1 << slot);
        Ok(Some((slot as usize, len)))
    }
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
        let receive = Self::queue(io, mem, negotiated, RECEIVE)?;
        let transmit = Self::queue(io, mem, negotiated, TRANSMIT)?;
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

    fn queue(
        io: &mut impl RegisterIo,
        mem: &impl DmaRegion,
        negotiated: NegotiatedFeatures,
        index: u16,
    ) -> Result<BufferQueue, Error> {
        let (buffers, span) = queue_span()?;
        let base = usize::from(index) * span;
        let queue = enable_queue(
            io,
            negotiated,
            index,
            SplitQueueMemory {
                device_addr: mem.device_addr() + base as u64,
                len: buffers as u64,
                preferred_size: BUFFERS,
            },
        )?;
        Ok(BufferQueue {
            queue,
            base,
            buffers: base + buffers,
            device_writes: index == RECEIVE,
            avail_idx: 0,
            used_seen: 0,
            posted: 0,
        })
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
    use crate::{device_features, device_status, split_ring};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::vec::Vec;

    const BASE: u64 = 0x4_0000_0000;
    type Ram = Rc<RefCell<Vec<u8>>>;

    struct Region(Ram);

    impl DmaRegion for Region {
        fn device_addr(&self) -> u64 {
            BASE
        }
        fn write(&mut self, offset: usize, bytes: &[u8]) {
            self.0.borrow_mut()[offset..offset + bytes.len()].copy_from_slice(bytes);
        }
        fn read(&mut self, offset: usize, out: &mut [u8]) {
            out.copy_from_slice(&self.0.borrow()[offset..offset + out.len()]);
        }
        fn barrier(&mut self) {}
    }

    #[derive(Default)]
    struct Ring {
        ready: u32,
        size: u32,
        addrs: [u32; 6],
        taken: u16,
        used: u16,
    }

    /// A console device that works on its queues only when told to, as a host thread does.
    struct Device {
        ram: Ram,
        id: u32,
        status: u32,
        feature_sel: u32,
        accepted: [u32; 2],
        driver_sel: u32,
        queue: usize,
        rings: [Ring; 2],
        notified: Vec<u32>,
    }

    impl Device {
        fn addr(&self, queue: usize, i: usize) -> usize {
            let addrs = &self.rings[queue].addrs;
            ((u64::from(addrs[i]) | u64::from(addrs[i + 1]) << 32) - BASE) as usize
        }

        fn bytes(&self, at: usize, len: usize) -> Vec<u8> {
            self.ram.borrow()[at..at + len].to_vec()
        }

        fn word(&self, at: usize) -> u16 {
            u16::from_le_bytes(self.bytes(at, 2).try_into().unwrap())
        }

        /// Pop one chain: its head, buffer offset, length and flags.
        fn pop(&mut self, queue: usize) -> Option<(u16, usize, usize, u16)> {
            assert!(self.status & device_status::DRIVER_OK != 0 && self.rings[queue].ready == 1);
            let avail = self.addr(queue, 2);
            let taken = self.rings[queue].taken;
            if self.word(avail + 2) == taken {
                return None;
            }
            self.rings[queue].taken = taken.wrapping_add(1);
            let size = self.rings[queue].size as usize;
            let head = self.word(avail + 4 + usize::from(taken) % size * 2);
            let desc = self.bytes(self.addr(queue, 0) + usize::from(head) * 16, 16);
            let address = u64::from_le_bytes(desc[0..8].try_into().unwrap());
            let len = u32::from_le_bytes(desc[8..12].try_into().unwrap()) as usize;
            let flags = u16::from_le_bytes(desc[12..14].try_into().unwrap());
            Some((head, (address - BASE) as usize, len, flags))
        }

        fn complete(&mut self, queue: usize, head: u32, len: u32) {
            let at = self.addr(queue, 4);
            let ring = &mut self.rings[queue];
            let entry = at + 4 + usize::from(ring.used) % ring.size as usize * 8;
            ring.used = ring.used.wrapping_add(1);
            let mut ram = self.ram.borrow_mut();
            ram[entry..entry + 4].copy_from_slice(&head.to_le_bytes());
            ram[entry + 4..entry + 8].copy_from_slice(&len.to_le_bytes());
            ram[at + 2..at + 4].copy_from_slice(&ring.used.to_le_bytes());
        }

        /// The host types `bytes`; how many the guest had room for.
        fn input(&mut self, bytes: &[u8]) -> usize {
            let mut done = 0;
            for piece in bytes.chunks(BUFFER_LEN) {
                let Some((head, at, len, flags)) = self.pop(0) else {
                    break;
                };
                assert_eq!((len, flags), (BUFFER_LEN, split_ring::DESC_F_WRITE));
                self.ram.borrow_mut()[at..at + piece.len()].copy_from_slice(piece);
                self.complete(0, u32::from(head), piece.len() as u32);
                done += piece.len();
            }
            done
        }

        /// The host reads everything sent so far.
        fn output(&mut self) -> Vec<u8> {
            let mut out = Vec::new();
            while let Some((head, at, len, flags)) = self.pop(1) {
                assert_eq!(flags, 0);
                out.extend(self.bytes(at, len));
                self.complete(1, u32::from(head), 0);
            }
            out
        }
    }

    impl RegisterIo for Device {
        fn read32(&mut self, offset: u32) -> u32 {
            match offset {
                mmio::MAGIC_VALUE => mmio::MAGIC,
                mmio::VERSION => mmio::VERSION_MODERN,
                mmio::DEVICE_ID => self.id,
                // Everything is offered; the driver must take VERSION_1 alone.
                mmio::DEVICE_FEATURES => u32::MAX,
                mmio::QUEUE_NUM_MAX => 128,
                mmio::QUEUE_READY => self.rings[self.queue].ready,
                mmio::STATUS => self.status,
                _ => 0,
            }
        }

        fn write32(&mut self, offset: u32, value: u32) {
            let ring = &mut self.rings[self.queue];
            match offset {
                mmio::STATUS => self.status = value,
                mmio::DEVICE_FEATURES_SEL => self.feature_sel = value,
                mmio::DRIVER_FEATURES_SEL => self.driver_sel = value,
                mmio::DRIVER_FEATURES => self.accepted[self.driver_sel as usize] = value,
                mmio::QUEUE_SEL => self.queue = value as usize,
                mmio::QUEUE_NUM => ring.size = value,
                mmio::QUEUE_READY => {
                    assert_eq!(self.status & device_status::DRIVER_OK, 0);
                    ring.ready = value;
                }
                mmio::QUEUE_DESC_LOW => ring.addrs[0] = value,
                mmio::QUEUE_DESC_HIGH => ring.addrs[1] = value,
                mmio::QUEUE_AVAIL_LOW => ring.addrs[2] = value,
                mmio::QUEUE_AVAIL_HIGH => ring.addrs[3] = value,
                mmio::QUEUE_USED_LOW => ring.addrs[4] = value,
                mmio::QUEUE_USED_HIGH => ring.addrs[5] = value,
                mmio::QUEUE_NOTIFY => self.notified.push(value),
                _ => {}
            }
        }
    }

    fn started() -> (Device, Region, Console) {
        let ram: Ram = Rc::new(RefCell::new(std::vec![0; region_len().unwrap()]));
        let mut device = Device {
            ram: ram.clone(),
            id: ids::CONSOLE,
            status: 0,
            feature_sel: 0,
            accepted: [0; 2],
            driver_sel: 0,
            queue: 0,
            rings: Default::default(),
            notified: Vec::new(),
        };
        let mut mem = Region(ram);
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
            assert_eq!(device.input(&typed), 4);
            let (slot, len) = console.receive(&mut mem, &mut out).unwrap().unwrap();
            assert_eq!(out[..len], typed);
            console.release(&mut device, &mut mem, slot);
        }
        assert_eq!(console.receive(&mut mem, &mut out), Ok(None));
    }

    #[test]
    fn input_nobody_takes_stops_the_host() {
        let (mut device, mut mem, mut console) = started();
        assert_eq!(device.input(&[b'x'; 5000]), 4096);
        let mut out = [0; BUFFER_LEN];
        let (slot, _) = console.receive(&mut mem, &mut out).unwrap().unwrap();
        assert_eq!(device.input(b"y"), 0, "a held buffer is not the device's");
        console.release(&mut device, &mut mem, slot);
        assert_eq!(device.input(b"y"), 1);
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
                seen.extend(device.output());
                console.reclaim(&mut mem).unwrap();
            }
        }
        seen.extend(device.output());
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
        assert_eq!(device.output(), b"a\r\nb\r\nc\r\n\r\n");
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
