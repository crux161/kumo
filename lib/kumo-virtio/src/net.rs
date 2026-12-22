//J987_r54_001
//! The virtio network device (virtio 1.2 section 5.1), one queue pair and no offload: queue 0
//! brings Ethernet frames in and queue 1 takes them out. Each buffer is a [`HEADER_LEN`]-byte
//! header and one whole frame.
//!
//! With no offload negotiated the device must hand over complete frames with finished checksums,
//! and gets the same. Its header may still carry a remark, such as that somebody has already
//! verified the checksum: Linux passes that on from a real network card. Remarks are ignored.

use crate::blk::DmaRegion;
use crate::buffers::{BufferQueue, Shape};
use crate::{ids, mmio, negotiate, start_device, Error, MmioIdentity, RegisterIo};

/// The device has its own address in configuration space.
pub const FEATURE_MAC: u64 = 1 << 5;
/// An untagged frame of a 1500-byte MTU link, without its checksum trailer.
pub const FRAME_MAX: usize = 1514;
const FRAME_MIN: usize = 14;
/// `virtio_net_hdr_v1`. A VERSION_1 device always uses the form with `num_buffers`.
pub const HEADER_LEN: usize = 12;
/// The one header flag that means work left for the driver: the checksum is not finished.
const NEEDS_CHECKSUM: u8 = 1;
pub const RECEIVE_BUFFERS: u16 = 32;
pub const TRANSMIT_BUFFERS: u16 = 16;
/// Room for more than the largest frame, so one that is too long is seen as such.
const BUFFER_LEN: usize = 2048;
const RECEIVE: u16 = 0;
const TRANSMIT: u16 = 1;

const RECEIVE_SHAPE: Shape = Shape {
    buffers: RECEIVE_BUFFERS,
    buffer_len: BUFFER_LEN,
};
const TRANSMIT_SHAPE: Shape = Shape {
    buffers: TRANSMIT_BUFFERS,
    buffer_len: BUFFER_LEN,
};

/// How many bytes of contiguous, zeroed DMA memory [`Net::start`] needs.
pub fn region_len() -> Result<usize, Error> {
    Ok(RECEIVE_SHAPE.span()? + TRANSMIT_SHAPE.span()?)
}

/// Something in receive buffer `slot`, the driver's until [`Net::release`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Received {
    pub slot: usize,
    /// The frame's length, or `None` when what arrived is not one the driver can use.
    pub len: Option<usize>,
}

/// A live network device: both queues running, every receive buffer with the device.
pub struct Net {
    receive: BufferQueue,
    transmit: BufferQueue,
    mac: [u8; 6],
}

impl Net {
    /// Negotiate with the device, set up both queues in `mem` and hand it the receive buffers.
    pub fn start(io: &mut impl RegisterIo, mem: &mut impl DmaRegion) -> Result<Self, Error> {
        let identity = MmioIdentity::new(
            io.read32(mmio::MAGIC_VALUE),
            io.read32(mmio::VERSION),
            io.read32(mmio::DEVICE_ID),
            io.read32(mmio::VENDOR_ID),
        )
        .require_modern(ids::NETWORK)?;
        let negotiated = negotiate(io, identity, |offered| match offered & FEATURE_MAC {
            0 => Err(Error::MissingMac),
            mac => Ok(mac),
        })?;
        let mac = read_mac(io);
        // Group addresses, and the all-zero one, name no single station.
        if mac[0] & 1 != 0 || mac == [0; 6] {
            return Err(Error::MissingMac);
        }
        let base = RECEIVE_SHAPE.span()?;
        let receive = BufferQueue::receive(io, mem, negotiated, RECEIVE, 0, RECEIVE_SHAPE)?;
        let transmit = BufferQueue::transmit(io, mem, negotiated, TRANSMIT, base, TRANSMIT_SHAPE)?;
        start_device(io)?;
        let mut net = Self {
            receive,
            transmit,
            mac,
        };
        while let Some(slot) = net.receive.free() {
            net.receive.post(mem, slot, BUFFER_LEN);
        }
        io.write32(mmio::QUEUE_NOTIFY, u32::from(RECEIVE));
        Ok(net)
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    /// Copy the next frame into `out`. Its buffer stays the driver's until [`Self::release`], so
    /// frames nobody can take yet queue in the host instead of the guest.
    pub fn receive(
        &mut self,
        mem: &mut impl DmaRegion,
        out: &mut [u8; FRAME_MAX],
    ) -> Result<Option<Received>, Error> {
        let Some((slot, written)) = self.receive.take(mem)? else {
            return Ok(None);
        };
        let at = self.receive.buffer(slot);
        // An unfinished checksum or a merged frame is work the driver never agreed to do.
        let mut offload = [0; 2];
        mem.read(at, &mut offload);
        let [flags, gso_type] = offload;
        let whole = flags & NEEDS_CHECKSUM == 0 && gso_type == 0;
        let len = written
            .checked_sub(HEADER_LEN)
            .filter(|len| (FRAME_MIN..=FRAME_MAX).contains(len) && whole);
        if let Some(len) = len {
            mem.read(at + HEADER_LEN, &mut out[..len]);
        }
        Ok(Some(Received { slot, len }))
    }

    /// Return a receive buffer to the device.
    pub fn release(&mut self, io: &mut impl RegisterIo, mem: &mut impl DmaRegion, slot: usize) {
        self.receive.post(mem, slot, BUFFER_LEN);
        io.write32(mmio::QUEUE_NOTIFY, u32::from(RECEIVE));
    }

    /// The next transmit buffer the device has finished with, free again.
    pub fn reclaim(&mut self, mem: &mut impl DmaRegion) -> Result<Option<usize>, Error> {
        Ok(self.transmit.take(mem)?.map(|(slot, _)| slot))
    }

    /// Whether [`Self::send`] has a buffer for a frame now.
    pub fn can_send(&self) -> bool {
        self.transmit.free().is_some()
    }

    /// Send one frame and return the buffer it went in; `None` when every buffer is with the
    /// device or `frame` is not a frame.
    pub fn send(
        &mut self,
        io: &mut impl RegisterIo,
        mem: &mut impl DmaRegion,
        frame: &[u8],
    ) -> Option<usize> {
        if !(FRAME_MIN..=FRAME_MAX).contains(&frame.len()) {
            return None;
        }
        let slot = self.transmit.free()?;
        let at = self.transmit.buffer(slot);
        // The memory came zeroed and only frames are ever written after the header, so the
        // header is still the all-zero "no offload" one.
        mem.write(at + HEADER_LEN, frame);
        self.transmit.post(mem, slot, HEADER_LEN + frame.len());
        io.write32(mmio::QUEUE_NOTIFY, u32::from(TRANSMIT));
        Some(slot)
    }
}

fn read_mac(io: &mut impl RegisterIo) -> [u8; 6] {
    loop {
        let before = io.read32(mmio::CONFIG_GENERATION);
        let low = io.read32(mmio::CONFIG).to_le_bytes();
        let high = io.read32(mmio::CONFIG + 4).to_le_bytes();
        if io.read32(mmio::CONFIG_GENERATION) == before {
            return [low[0], low[1], low[2], low[3], high[0], high[1]];
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::buffers::fake::{Device, Region};
    use crate::device_features;
    use std::vec::Vec;

    const MAC: [u8; 6] = [0x52, 0x54, 0, 0x4b, 0x55, 0x4d];

    fn device() -> (Device, Region) {
        let (mut device, mem) = Device::new(ids::NETWORK, region_len().unwrap());
        // The two bytes after the address are the link status.
        device.config = [0x4b00_5452, 0xffff_4d55];
        (device, mem)
    }

    fn started() -> (Device, Region, Net) {
        let (mut device, mut mem) = device();
        let net = Net::start(&mut device, &mut mem).unwrap();
        (device, mem, net)
    }

    /// A message as the host writes it: the header, then the frame.
    fn message(frame: &[u8]) -> Vec<u8> {
        let mut message = std::vec![0; HEADER_LEN];
        message[10] = 1;
        message.extend(frame);
        message
    }

    #[test]
    fn takes_the_address_and_no_offload() {
        let (mut device, _, net) = started();
        assert_eq!(net.mac(), MAC);
        assert_eq!(
            device.accepted,
            [
                FEATURE_MAC as u32,
                (device_features::VERSION_1 >> 32) as u32
            ]
        );
        assert_eq!(device.notified, [0]);
        assert_eq!((0..99).take_while(|_| device.pop(0).is_some()).count(), 32);
        assert!(device.pop(1).is_none(), "nothing is sent unasked");
    }

    #[test]
    fn refuses_a_device_without_its_own_address() {
        let refusal = |change: fn(&mut Device)| {
            let (mut device, mut mem) = device();
            change(&mut device);
            Net::start(&mut device, &mut mem).err()
        };
        assert_eq!(
            refusal(|d| d.offered &= !FEATURE_MAC),
            Some(Error::MissingMac)
        );
        assert_eq!(refusal(|d| d.config = [0; 2]), Some(Error::MissingMac));
        assert_eq!(refusal(|d| d.config[0] |= 1), Some(Error::MissingMac));
        assert_eq!(
            refusal(|d| d.id = ids::CONSOLE),
            Some(Error::UnsupportedDevice)
        );
    }

    #[test]
    fn frames_cross_whole_both_ways() {
        let (mut device, mut mem, mut net) = started();
        let mut out = [0; FRAME_MAX];
        for len in [FRAME_MIN, 60, 777, FRAME_MAX] {
            let frame: Vec<u8> = (0..len).map(|i| (i * 7 + len) as u8 | 1).collect();
            assert!(device.deliver(&message(&frame)));
            let got = net.receive(&mut mem, &mut out).unwrap().unwrap();
            assert_eq!(got.len, Some(len));
            assert_eq!(out[..len], frame);
            net.release(&mut device, &mut mem, got.slot);

            let slot = net.send(&mut device, &mut mem, &frame).unwrap();
            let (head, sent) = device.sent().unwrap();
            assert_eq!(head as usize, slot);
            assert_eq!(sent[..HEADER_LEN], [0; HEADER_LEN]);
            assert_eq!(sent[HEADER_LEN..], frame);
            device.complete(1, head, 0);
            assert_eq!(net.reclaim(&mut mem), Ok(Some(slot)));
        }
        assert_eq!(net.reclaim(&mut mem), Ok(None));
    }

    #[test]
    fn what_is_not_a_plain_frame_is_reported_and_its_buffer_reusable() {
        let (mut device, mut mem, mut net) = started();
        let mut needs_checksum = message(&[1; 60]);
        needs_checksum[0] = 1;
        let mut segmented = message(&[1; 60]);
        segmented[1] = 1;
        let mut out = [0; FRAME_MAX];
        for bad in [
            Vec::new(),
            std::vec![0; HEADER_LEN - 1],
            message(&[1; FRAME_MIN - 1]),
            message(&[1; FRAME_MAX + 1]),
            needs_checksum,
            segmented,
        ] {
            assert!(device.deliver(&bad));
            let got = net.receive(&mut mem, &mut out).unwrap().unwrap();
            assert_eq!(got.len, None);
            net.release(&mut device, &mut mem, got.slot);
        }
        assert!(device.deliver(&message(&[1; 60])));
        assert_eq!(
            net.receive(&mut mem, &mut out).unwrap().unwrap().len,
            Some(60)
        );
        for len in [0, FRAME_MIN - 1, FRAME_MAX + 1] {
            assert_eq!(net.send(&mut device, &mut mem, &[1; 1600][..len]), None);
        }
    }

    #[test]
    fn a_checksum_already_verified_is_no_reason_to_refuse() {
        let (mut device, mut mem, mut net) = started();
        let mut out = [0; FRAME_MAX];
        // DATA_VALID, as behind a real network card, then every flag but NEEDS_CSUM.
        for flags in [2, !NEEDS_CHECKSUM] {
            let mut marked = message(&[7; 60]);
            marked[0] = flags;
            assert!(device.deliver(&marked));
            let got = net.receive(&mut mem, &mut out).unwrap().unwrap();
            assert_eq!((got.len, &out[..60]), (Some(60), &[7; 60][..]));
            net.release(&mut device, &mut mem, got.slot);
        }
    }

    #[test]
    fn held_frames_stop_the_host_and_a_full_queue_stops_the_guest() {
        let (mut device, mut mem, mut net) = started();
        let mut out = [0; FRAME_MAX];
        let mut held = Vec::new();
        for i in 0..RECEIVE_BUFFERS as u8 {
            assert!(device.deliver(&message(&[i; 60])));
            held.push(net.receive(&mut mem, &mut out).unwrap().unwrap());
            assert_eq!(out[0], i, "frames keep their order");
        }
        assert!(!device.deliver(&message(&[0; 60])));
        net.release(&mut device, &mut mem, held[5].slot);
        assert!(device.deliver(&message(&[0; 60])));

        for _ in 0..TRANSMIT_BUFFERS {
            assert!(net.can_send());
            assert!(net.send(&mut device, &mut mem, &[2; 60]).is_some());
        }
        assert!(!net.can_send());
        assert_eq!(net.send(&mut device, &mut mem, &[2; 60]), None);
        // The device may finish them in any order.
        device.sent().unwrap();
        let (second, _) = device.sent().unwrap();
        device.complete(1, second, 0);
        assert_eq!(net.reclaim(&mut mem), Ok(Some(second as usize)));
        assert!(net.can_send());
    }

    #[test]
    fn a_buffer_the_device_was_not_given_is_an_error() {
        let (mut device, mut mem, mut net) = started();
        device.complete(0, 32, 60);
        let mut out = [0; FRAME_MAX];
        assert_eq!(net.receive(&mut mem, &mut out), Err(Error::UsedRingInvalid));
        device.complete(1, 0, 0);
        assert_eq!(net.reclaim(&mut mem), Err(Error::UsedRingInvalid));
    }
}
