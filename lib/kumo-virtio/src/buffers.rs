//J987_r54_001
//! A split queue whose descriptors each own a fixed buffer, for devices that stream messages one
//! way per queue (console, network) instead of answering requests.
//!
//! Descriptor `i` always names buffer `i`, so a buffer is either posted to the device or the
//! driver's, and a bit per buffer says which. The rings and the buffers after them are one
//! physically contiguous span of the driver's [`DmaRegion`].

use crate::blk::DmaRegion;
use crate::{
    enable_queue, ActiveSplitQueue, Error, NegotiatedFeatures, RegisterIo, SplitDescriptor,
    SplitQueueLayout, SplitQueueMemory, SPLIT_QUEUE_ALIGN,
};

const PAGE: usize = SPLIT_QUEUE_ALIGN as usize;

/// How many buffers a queue has, at most 32, and how long each is.
#[derive(Clone, Copy)]
pub(crate) struct Shape {
    pub buffers: u16,
    pub buffer_len: usize,
}

impl Shape {
    fn rings(self) -> Result<usize, Error> {
        let rings = SplitQueueLayout::new(self.buffers, SPLIT_QUEUE_ALIGN)?.total_len;
        Ok((rings as usize).next_multiple_of(PAGE))
    }

    /// Bytes of the region one queue takes, in whole pages.
    pub fn span(self) -> Result<usize, Error> {
        let buffers = usize::from(self.buffers) * self.buffer_len;
        Ok(self.rings()? + buffers.next_multiple_of(PAGE))
    }
}

/// One queue whose descriptors each own a fixed buffer.
pub(crate) struct BufferQueue {
    queue: ActiveSplitQueue,
    /// Where this queue's rings start in the region.
    base: usize,
    buffers: usize,
    buffer_len: usize,
    device_writes: bool,
    avail_idx: u16,
    used_seen: u16,
    /// Bit `i`: the device has buffer `i`.
    pub posted: u32,
}

impl BufferQueue {
    /// Enable queue `index` for messages from the device, with its span at `base` in `mem`.
    pub fn receive(
        io: &mut impl RegisterIo,
        mem: &impl DmaRegion,
        negotiated: NegotiatedFeatures,
        index: u16,
        base: usize,
        shape: Shape,
    ) -> Result<Self, Error> {
        Self::enable(io, mem, negotiated, index, base, shape, true)
    }

    /// Enable queue `index` for messages to the device, with its span at `base` in `mem`.
    pub fn transmit(
        io: &mut impl RegisterIo,
        mem: &impl DmaRegion,
        negotiated: NegotiatedFeatures,
        index: u16,
        base: usize,
        shape: Shape,
    ) -> Result<Self, Error> {
        Self::enable(io, mem, negotiated, index, base, shape, false)
    }

    fn enable(
        io: &mut impl RegisterIo,
        mem: &impl DmaRegion,
        negotiated: NegotiatedFeatures,
        index: u16,
        base: usize,
        shape: Shape,
        device_writes: bool,
    ) -> Result<Self, Error> {
        debug_assert!(shape.buffers <= 32);
        let rings = shape.rings()?;
        let queue = enable_queue(
            io,
            negotiated,
            index,
            SplitQueueMemory {
                device_addr: mem.device_addr() + base as u64,
                len: rings as u64,
                preferred_size: shape.buffers,
            },
        )?;
        Ok(Self {
            queue,
            base,
            buffers: base + rings,
            buffer_len: shape.buffer_len,
            device_writes,
            avail_idx: 0,
            used_seen: 0,
            posted: 0,
        })
    }

    /// Where buffer `slot` starts in the region.
    pub fn buffer(&self, slot: usize) -> usize {
        self.buffers + slot * self.buffer_len
    }

    /// A buffer the device does not have.
    pub fn free(&self) -> Option<usize> {
        let slot = self.posted.trailing_ones() as usize;
        (slot < usize::from(self.queue.layout.queue_size)).then_some(slot)
    }

    /// Give buffer `slot` to the device. The caller notifies it.
    pub fn post(&mut self, mem: &mut impl DmaRegion, slot: usize, len: usize) {
        debug_assert!(self.posted & 1 << slot == 0 && len <= self.buffer_len);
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
    pub fn take(&mut self, mem: &mut impl DmaRegion) -> Result<Option<(usize, usize)>, Error> {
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
        if slot >= u32::from(layout.queue_size)
            || self.posted & 1 << slot == 0
            || len > self.buffer_len
        {
            return Err(Error::UsedRingInvalid);
        }
        self.used_seen = self.used_seen.wrapping_add(1);
        self.posted &= !(1 << slot);
        Ok(Some((slot as usize, len)))
    }
}

/// A device to test drivers against.
#[cfg(test)]
pub(crate) mod fake {
    extern crate std;
    use super::*;
    use crate::{device_status, mmio, split_ring};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::vec::Vec;

    const BASE: u64 = 0x4_0000_0000;
    type Ram = Rc<RefCell<Vec<u8>>>;

    pub struct Region(Ram);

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

    /// A device with a receive, a transmit and an event queue that works on its queues only when told to, as a host thread does.
    pub struct Device {
        ram: Ram,
        pub id: u32,
        pub config: [u32; 2],
        status: u32,
        /// Everything by default, so a driver that takes too much is caught.
        pub offered: u64,
        feature_sel: u32,
        pub accepted: [u32; 2],
        driver_sel: u32,
        queue: usize,
        rings: [Ring; 3],
        pub notified: Vec<u32>,
    }

    impl Device {
        /// A device of type `id` and the zeroed guest memory it shares.
        pub fn new(id: u32, region_len: usize) -> (Self, Region) {
            let ram: Ram = Rc::new(RefCell::new(std::vec![0; region_len]));
            let device = Self {
                ram: ram.clone(),
                id,
                config: [0; 2],
                status: 0,
                offered: u64::MAX,
                feature_sel: 0,
                accepted: [0; 2],
                driver_sel: 0,
                queue: 0,
                rings: Default::default(),
                notified: Vec::new(),
            };
            (device, Region(ram))
        }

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
        pub fn pop(&mut self, queue: usize) -> Option<(u16, usize, usize, u16)> {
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

        pub fn complete(&mut self, queue: usize, head: u32, len: u32) {
            let at = self.addr(queue, 4);
            let ring = &mut self.rings[queue];
            let entry = at + 4 + usize::from(ring.used) % ring.size as usize * 8;
            ring.used = ring.used.wrapping_add(1);
            let mut ram = self.ram.borrow_mut();
            ram[entry..entry + 4].copy_from_slice(&head.to_le_bytes());
            ram[entry + 4..entry + 8].copy_from_slice(&len.to_le_bytes());
            ram[at + 2..at + 4].copy_from_slice(&ring.used.to_le_bytes());
        }

        /// Fill one receive buffer with `message`; false when the guest left none.
        pub fn deliver(&mut self, message: &[u8]) -> bool {
            self.fill(0, message)
        }

        /// Report something on the event queue.
        pub fn event(&mut self, message: &[u8]) {
            assert!(self.fill(2, message));
        }

        fn fill(&mut self, queue: usize, message: &[u8]) -> bool {
            let Some((head, at, len, flags)) = self.pop(queue) else {
                return false;
            };
            assert_eq!(flags, split_ring::DESC_F_WRITE);
            assert!(message.len() <= len);
            self.ram.borrow_mut()[at..at + message.len()].copy_from_slice(message);
            self.complete(queue, u32::from(head), message.len() as u32);
            true
        }

        /// Take the oldest message the guest sent, without finishing its buffer.
        pub fn sent(&mut self) -> Option<(u32, Vec<u8>)> {
            let (head, at, len, flags) = self.pop(1)?;
            assert_eq!(flags, 0);
            Some((u32::from(head), self.bytes(at, len)))
        }
    }

    impl RegisterIo for Device {
        fn read32(&mut self, offset: u32) -> u32 {
            match offset {
                mmio::MAGIC_VALUE => mmio::MAGIC,
                mmio::VERSION => mmio::VERSION_MODERN,
                mmio::DEVICE_ID => self.id,
                mmio::DEVICE_FEATURES => (self.offered >> (32 * self.feature_sel)) as u32,
                at if at >= mmio::CONFIG => self.config[(at - mmio::CONFIG) as usize / 4],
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
}
