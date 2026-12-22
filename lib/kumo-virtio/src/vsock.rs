//J987_r54_001
//! The virtio socket device (virtio 1.2 section 5.10), used for one stream the guest opens to
//! the host. Queue 0 brings packets in, queue 1 takes them out and queue 2 reports that the
//! device started over. Each buffer is a [`HEADER_LEN`]-byte header and at most [`PAYLOAD`] bytes.
//!
//! Nothing can connect to the guest: a request from outside is refused. Each side tells the
//! other how much room it has, so a sender stops by itself. Bytes the guest has not used yet stay
//! in the receive buffers they arrived in.

use crate::blk::DmaRegion;
use crate::buffers::{BufferQueue, Shape};
use crate::{ids, mmio, negotiate, start_device, Error, MmioIdentity, RegisterIo};

/// Streams, which a device without any feature bits has too.
pub const FEATURE_STREAM: u64 = 1 << 0;
/// The host's address.
pub const HOST_CID: u64 = 2;
pub const HEADER_LEN: usize = 44;
/// The most stream bytes one buffer holds.
pub const PAYLOAD: usize = 2048;
pub const RECEIVE_BUFFERS: u16 = 8;
pub const TRANSMIT_BUFFERS: u16 = 4;
/// How many bytes the host may send ahead of the guest: what the receive buffers hold.
pub const RECEIVE_ROOM: u32 = RECEIVE_BUFFERS as u32 * PAYLOAD as u32;
const EVENT_BUFFERS: u16 = 4;
const EVENT_LEN: usize = 4;
const RECEIVE: u16 = 0;
const TRANSMIT: u16 = 1;
const EVENTS: u16 = 2;
/// The lowest of the guest's ports; each connection takes the next one up.
const FIRST_PORT: u32 = 1024;
const STREAM: u16 = 1;
/// A shutdown that ends both directions.
const SHUTDOWN_BOTH: u32 = 3;

mod op {
    pub const REQUEST: u16 = 1;
    pub const RESPONSE: u16 = 2;
    pub const RST: u16 = 3;
    pub const SHUTDOWN: u16 = 4;
    pub const RW: u16 = 5;
    pub const CREDIT_UPDATE: u16 = 6;
    pub const CREDIT_REQUEST: u16 = 7;
}

const PACKETS: usize = HEADER_LEN + PAYLOAD;
const RECEIVE_SHAPE: Shape = Shape {
    buffers: RECEIVE_BUFFERS,
    buffer_len: PACKETS,
};
const TRANSMIT_SHAPE: Shape = Shape {
    buffers: TRANSMIT_BUFFERS,
    buffer_len: PACKETS,
};
const EVENT_SHAPE: Shape = Shape {
    buffers: EVENT_BUFFERS,
    buffer_len: EVENT_LEN,
};

/// How many bytes of contiguous, zeroed DMA memory [`Vsock::start`] needs.
pub fn region_len() -> Result<usize, Error> {
    Ok(RECEIVE_SHAPE.span()? + TRANSMIT_SHAPE.span()? + EVENT_SHAPE.span()?)
}

/// `virtio_vsock_hdr`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Header {
    src_cid: u64,
    dst_cid: u64,
    src_port: u32,
    dst_port: u32,
    len: u32,
    kind: u16,
    op: u16,
    flags: u32,
    /// The sender's receive room, and how many bytes it has used so far.
    room: u32,
    used: u32,
}

impl Header {
    fn encode(&self) -> [u8; HEADER_LEN] {
        let mut out = [0; HEADER_LEN];
        out[0..8].copy_from_slice(&self.src_cid.to_le_bytes());
        out[8..16].copy_from_slice(&self.dst_cid.to_le_bytes());
        out[16..20].copy_from_slice(&self.src_port.to_le_bytes());
        out[20..24].copy_from_slice(&self.dst_port.to_le_bytes());
        out[24..28].copy_from_slice(&self.len.to_le_bytes());
        out[28..30].copy_from_slice(&self.kind.to_le_bytes());
        out[30..32].copy_from_slice(&self.op.to_le_bytes());
        out[32..36].copy_from_slice(&self.flags.to_le_bytes());
        out[36..40].copy_from_slice(&self.room.to_le_bytes());
        out[40..44].copy_from_slice(&self.used.to_le_bytes());
        out
    }

    fn decode(raw: &[u8; HEADER_LEN]) -> Self {
        let half = |at: usize| u16::from_le_bytes([raw[at], raw[at + 1]]);
        let word = |at: usize| u32::from(half(at)) | u32::from(half(at + 2)) << 16;
        let long = |at: usize| u64::from(word(at)) | u64::from(word(at + 4)) << 32;
        Self {
            src_cid: long(0),
            dst_cid: long(8),
            src_port: word(16),
            dst_port: word(20),
            len: word(24),
            kind: half(28),
            op: half(30),
            flags: word(32),
            room: word(36),
            used: word(40),
        }
    }
}

/// The guest's side of its one connection.
struct Stream {
    port: u32,
    host_port: u32,
    open: bool,
    /// Bytes sent, and what the host last said of its room and of how many it has used.
    sent: u32,
    host_room: u32,
    host_used: u32,
    /// Bytes used here, and how many of them the host has been told of.
    used: u32,
    told: u32,
    /// The host asked how much room there is.
    asked: bool,
}

/// What happened to the connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Incoming {
    /// The host accepted it.
    Open,
    /// `len` bytes came in receive buffer `slot`, the driver's until [`Vsock::release`].
    Data { slot: usize, len: usize },
    /// It is over: the host refused or ended it, or the device started over.
    Closed,
}

/// A live socket device with every receive and event buffer posted.
pub struct Vsock {
    receive: BufferQueue,
    transmit: BufferQueue,
    events: BufferQueue,
    cid: u64,
    stream: Option<Stream>,
    next_port: u32,
    /// Packets without data that wait for a transmit buffer.
    control: [Option<Header>; 4],
}

impl Vsock {
    /// Negotiate with the device, set up its queues in `mem` and hand it the buffers.
    ///
    /// `seed` picks the first port and should differ from boot to boot: the host may still hold
    /// connections of the guest that had this address before, and refuses their ports.
    pub fn start(
        io: &mut impl RegisterIo,
        mem: &mut impl DmaRegion,
        seed: u32,
    ) -> Result<Self, Error> {
        let identity = MmioIdentity::new(
            io.read32(mmio::MAGIC_VALUE),
            io.read32(mmio::VERSION),
            io.read32(mmio::DEVICE_ID),
            io.read32(mmio::VENDOR_ID),
        )
        .require_modern(ids::SOCKET)?;
        let negotiated = negotiate(io, identity, |offered| Ok(offered & FEATURE_STREAM))?;
        let cid = read_cid(io)?;
        let second = RECEIVE_SHAPE.span()?;
        let third = second + TRANSMIT_SHAPE.span()?;
        let receive = BufferQueue::receive(io, mem, negotiated, RECEIVE, 0, RECEIVE_SHAPE)?;
        let transmit =
            BufferQueue::transmit(io, mem, negotiated, TRANSMIT, second, TRANSMIT_SHAPE)?;
        let events = BufferQueue::receive(io, mem, negotiated, EVENTS, third, EVENT_SHAPE)?;
        start_device(io)?;
        let mut vsock = Self {
            receive,
            transmit,
            events,
            cid,
            stream: None,
            next_port: usable(seed),
            control: [None; 4],
        };
        while let Some(slot) = vsock.receive.free() {
            vsock.receive.post(mem, slot, PACKETS);
        }
        while let Some(slot) = vsock.events.free() {
            vsock.events.post(mem, slot, EVENT_LEN);
        }
        io.write32(mmio::QUEUE_NOTIFY, u32::from(RECEIVE));
        io.write32(mmio::QUEUE_NOTIFY, u32::from(EVENTS));
        Ok(vsock)
    }

    /// The guest's own address.
    pub fn cid(&self) -> u64 {
        self.cid
    }

    /// Ask the host for a connection to its `port`, ending the one before.
    pub fn connect(&mut self, io: &mut impl RegisterIo, mem: &mut impl DmaRegion, port: u32) {
        self.close(io, mem);
        let stream = Stream {
            port: self.next_port,
            host_port: port,
            open: false,
            sent: 0,
            host_room: 0,
            host_used: 0,
            used: 0,
            told: 0,
            asked: false,
        };
        self.next_port = usable(self.next_port.wrapping_add(1));
        self.queue(packet(self.cid, &stream, op::REQUEST));
        self.stream = Some(stream);
        self.flush(io, mem);
    }

    /// End the connection. Whatever still arrives for it is refused.
    pub fn close(&mut self, io: &mut impl RegisterIo, mem: &mut impl DmaRegion) {
        if let Some(stream) = self.stream.take() {
            let mut last = packet(self.cid, &stream, op::RST);
            if stream.open {
                last.op = op::SHUTDOWN;
                last.flags = SHUTDOWN_BOTH;
            }
            self.queue(last);
            self.flush(io, mem);
        }
    }

    /// The next thing that happened; data goes into `out`.
    pub fn receive(
        &mut self,
        io: &mut impl RegisterIo,
        mem: &mut impl DmaRegion,
        out: &mut [u8; PAYLOAD],
    ) -> Result<Option<Incoming>, Error> {
        // The only event there is: the device started over, maybe with another address, and
        // every connection is gone.
        while let Some((slot, _)) = self.events.take(mem)? {
            self.events.post(mem, slot, EVENT_LEN);
            io.write32(mmio::QUEUE_NOTIFY, u32::from(EVENTS));
            self.cid = read_cid(io)?;
            self.control = [None; 4];
            if self.stream.take().is_some() {
                return Ok(Some(Incoming::Closed));
            }
        }
        while let Some((slot, written)) = self.receive.take(mem)? {
            let at = self.receive.buffer(slot);
            let mut raw = [0; HEADER_LEN];
            mem.read(at, &mut raw);
            let what = written
                .checked_sub(HEADER_LEN)
                .and_then(|len| self.accept(&Header::decode(&raw), slot, len));
            if let Some(Incoming::Data { len, .. }) = what {
                mem.read(at + HEADER_LEN, &mut out[..len]);
                return Ok(what);
            }
            self.release(io, mem, slot);
            self.flush(io, mem);
            if what.is_some() {
                return Ok(what);
            }
        }
        Ok(None)
    }

    fn accept(&mut self, header: &Header, slot: usize, len: usize) -> Option<Incoming> {
        if header.src_cid != HOST_CID || header.dst_cid != self.cid {
            return None;
        }
        let ours = |stream: &&mut Stream| {
            header.kind == STREAM
                && header.dst_port == stream.port
                && header.src_port == stream.host_port
        };
        let Some(stream) = self.stream.as_mut().filter(ours) else {
            self.refuse(header);
            return None;
        };
        stream.host_room = header.room;
        stream.host_used = header.used;
        match (header.op, stream.open) {
            (op::RESPONSE, false) => {
                stream.open = true;
                Some(Incoming::Open)
            }
            (op::RW, true) if header.len as usize == len => {
                (len != 0).then_some(Incoming::Data { slot, len })
            }
            (op::CREDIT_UPDATE, true) => None,
            (op::CREDIT_REQUEST, true) => {
                stream.asked = true;
                None
            }
            // An end, or something that makes no sense here.
            _ => {
                self.stream = None;
                self.refuse(header);
                Some(Incoming::Closed)
            }
        }
    }

    /// Answer a packet that belongs to no connection, or ends one.
    fn refuse(&mut self, header: &Header) {
        if header.op != op::RST {
            self.queue(Header {
                src_cid: self.cid,
                dst_cid: HOST_CID,
                src_port: header.dst_port,
                dst_port: header.src_port,
                kind: header.kind,
                op: op::RST,
                ..Header::default()
            });
        }
    }

    /// Count `len` received bytes as used, which lets the host send that many more.
    pub fn used(&mut self, io: &mut impl RegisterIo, mem: &mut impl DmaRegion, len: usize) {
        if let Some(stream) = &mut self.stream {
            stream.used = stream.used.wrapping_add(len as u32);
        }
        self.flush(io, mem);
    }

    /// Return a receive buffer to the device.
    pub fn release(&mut self, io: &mut impl RegisterIo, mem: &mut impl DmaRegion, slot: usize) {
        self.receive.post(mem, slot, PACKETS);
        io.write32(mmio::QUEUE_NOTIFY, u32::from(RECEIVE));
    }

    /// Take back the transmit buffers the device has finished with, and send what waited for one.
    pub fn reclaim(
        &mut self,
        io: &mut impl RegisterIo,
        mem: &mut impl DmaRegion,
    ) -> Result<(), Error> {
        while self.transmit.take(mem)?.is_some() {}
        self.flush(io, mem);
        Ok(())
    }

    /// Send the start of `bytes` and return how many that is: 0 until the host has accepted the
    /// connection, and while it has no room or every buffer is with the device.
    pub fn send(
        &mut self,
        io: &mut impl RegisterIo,
        mem: &mut impl DmaRegion,
        bytes: &[u8],
    ) -> usize {
        let Some(stream) = self.stream.as_mut().filter(|stream| stream.open) else {
            return 0;
        };
        let ahead = stream.sent.wrapping_sub(stream.host_used);
        let room = stream.host_room.saturating_sub(ahead) as usize;
        let len = bytes.len().min(PAYLOAD).min(room);
        let Some(slot) = self.transmit.free().filter(|_| len != 0) else {
            return 0;
        };
        let mut header = packet(self.cid, stream, op::RW);
        header.len = len as u32;
        stream.sent = stream.sent.wrapping_add(header.len);
        stream.told = stream.used;
        self.put(io, mem, slot, &header, &bytes[..len]);
        len
    }

    fn queue(&mut self, header: Header) {
        // When every place is taken the packet is lost. The other side then finds out by its own
        // deadline, as it would from a guest that died.
        if let Some(free) = self.control.iter_mut().find(|place| place.is_none()) {
            *free = Some(header);
        }
    }

    /// Send the packets without data that are due, as far as there are buffers.
    fn flush(&mut self, io: &mut impl RegisterIo, mem: &mut impl DmaRegion) {
        while let Some(slot) = self.transmit.free() {
            let header = if let Some(header) = self.control[0].take() {
                self.control.rotate_left(1);
                header
            } else {
                let Some(stream) = self.stream.as_mut().filter(|stream| {
                    let untold = stream.used.wrapping_sub(stream.told);
                    stream.open && (stream.asked || untold >= RECEIVE_ROOM / 2)
                }) else {
                    return;
                };
                stream.asked = false;
                stream.told = stream.used;
                packet(self.cid, stream, op::CREDIT_UPDATE)
            };
            self.put(io, mem, slot, &header, &[]);
        }
    }

    fn put(
        &mut self,
        io: &mut impl RegisterIo,
        mem: &mut impl DmaRegion,
        slot: usize,
        header: &Header,
        bytes: &[u8],
    ) {
        let at = self.transmit.buffer(slot);
        mem.write(at, &header.encode());
        mem.write(at + HEADER_LEN, bytes);
        self.transmit.post(mem, slot, HEADER_LEN + bytes.len());
        io.write32(mmio::QUEUE_NOTIFY, u32::from(TRANSMIT));
    }
}

/// `port`, or the lowest one if it is reserved.
fn usable(port: u32) -> u32 {
    if (FIRST_PORT..u32::MAX).contains(&port) {
        port
    } else {
        FIRST_PORT
    }
}

/// A packet of `stream` to the host, with what the guest has room for.
fn packet(cid: u64, stream: &Stream, op: u16) -> Header {
    Header {
        src_cid: cid,
        dst_cid: HOST_CID,
        src_port: stream.port,
        dst_port: stream.host_port,
        kind: STREAM,
        op,
        room: RECEIVE_ROOM,
        used: stream.used,
        ..Header::default()
    }
}

/// The address the device gives this guest. The first three name no guest, nor does all ones.
fn read_cid(io: &mut impl RegisterIo) -> Result<u64, Error> {
    let cid = io.read32(mmio::CONFIG);
    if io.read32(mmio::CONFIG + 4) != 0 || cid <= HOST_CID as u32 || cid == u32::MAX {
        return Err(Error::MissingCid);
    }
    Ok(cid.into())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::buffers::fake::{Device, Region};
    use crate::device_features;
    use std::vec::Vec;

    const PORT: u32 = 4050;

    fn device() -> (Device, Region) {
        let (mut device, mem) = Device::new(ids::SOCKET, region_len().unwrap());
        device.config = [3, 0];
        (device, mem)
    }

    struct Lab {
        device: Device,
        mem: Region,
        vsock: Vsock,
        out: [u8; PAYLOAD],
    }

    impl Lab {
        fn new() -> Self {
            let (mut device, mut mem) = device();
            let vsock = Vsock::start(&mut device, &mut mem, 77_000).unwrap();
            Self {
                device,
                mem,
                vsock,
                out: [0; PAYLOAD],
            }
        }

        /// A lab with an open connection to a host that has `room`.
        fn open(room: u32) -> (Self, u32) {
            let mut lab = Self::new();
            lab.vsock.connect(&mut lab.device, &mut lab.mem, PORT);
            let request = lab.sent().unwrap().0;
            assert_eq!((request.op, request.dst_port), (op::REQUEST, PORT));
            assert_eq!((request.src_cid, request.dst_cid), (3, 2));
            assert_eq!((request.kind, request.room), (STREAM, RECEIVE_ROOM));
            let port = request.src_port;
            assert_eq!(lab.send(b"early"), 0);
            assert_eq!(
                lab.give(host(port, op::RESPONSE, room, 0), b""),
                Some(Incoming::Open)
            );
            (lab, port)
        }

        fn send(&mut self, bytes: &[u8]) -> usize {
            self.vsock.send(&mut self.device, &mut self.mem, bytes)
        }

        fn receive(&mut self) -> Option<Incoming> {
            self.vsock
                .receive(&mut self.device, &mut self.mem, &mut self.out)
                .unwrap()
        }

        /// Deliver a packet from the host and see what the driver makes of it.
        fn give(&mut self, mut header: Header, bytes: &[u8]) -> Option<Incoming> {
            header.len = bytes.len() as u32;
            self.give_raw(&[&header.encode()[..], bytes].concat())
        }

        fn give_raw(&mut self, packet: &[u8]) -> Option<Incoming> {
            assert!(self.device.deliver(packet), "the guest left no buffer");
            self.receive()
        }

        /// Take the guest's oldest packet and finish its buffer.
        fn sent(&mut self) -> Option<(Header, Vec<u8>)> {
            let (head, bytes) = self.device.sent()?;
            self.device.complete(1, head, 0);
            self.vsock.reclaim(&mut self.device, &mut self.mem).unwrap();
            let (header, body) = bytes.split_at(HEADER_LEN);
            Some((Header::decode(header.try_into().unwrap()), body.to_vec()))
        }

        fn use_up(&mut self, slot: usize, len: usize) {
            self.vsock.release(&mut self.device, &mut self.mem, slot);
            self.vsock.used(&mut self.device, &mut self.mem, len);
        }
    }

    fn host(port: u32, op: u16, room: u32, used: u32) -> Header {
        Header {
            src_cid: 2,
            dst_cid: 3,
            src_port: PORT,
            dst_port: port,
            kind: STREAM,
            op,
            room,
            used,
            ..Header::default()
        }
    }

    #[test]
    fn header_matches_the_specification() {
        let header = Header {
            src_cid: 0x0807_0605_0403_0201,
            dst_cid: 0x100f_0e0d_0c0b_0a09,
            src_port: 0x1413_1211,
            dst_port: 0x1817_1615,
            len: 0x1c1b_1a19,
            kind: 0x1e1d,
            op: 0x201f,
            flags: 0x2423_2221,
            room: 0x2827_2625,
            used: 0x2c2b_2a29,
        };
        let raw = header.encode();
        assert!(raw
            .iter()
            .enumerate()
            .all(|(i, b)| usize::from(*b) == i + 1));
        assert_eq!(Header::decode(&raw), header);
    }

    #[test]
    fn takes_its_address_and_streams_only() {
        let mut lab = Lab::new();
        assert_eq!(lab.vsock.cid(), 3);
        assert_eq!(
            lab.device.accepted,
            [
                FEATURE_STREAM as u32,
                (device_features::VERSION_1 >> 32) as u32
            ]
        );
        assert_eq!(lab.device.notified, [0, 2]);
        assert!(lab.sent().is_none(), "nothing is sent unasked");
    }

    #[test]
    fn a_device_without_features_still_has_streams() {
        let (mut device, mut mem) = device();
        device.offered = device_features::VERSION_1;
        assert!(Vsock::start(&mut device, &mut mem, 77_000).is_ok());
        assert_eq!(device.accepted[0], 0);
    }

    #[test]
    fn refuses_an_address_no_guest_has() {
        for config in [[0, 0], [2, 0], [u32::MAX, 0], [3, 1]] {
            let (mut device, mut mem) = device();
            device.config = config;
            assert_eq!(
                Vsock::start(&mut device, &mut mem, 77_000).err(),
                Some(Error::MissingCid)
            );
        }
    }

    #[test]
    fn bytes_cross_both_ways() {
        let (mut lab, port) = Lab::open(1 << 16);
        assert_eq!(lab.send(b"to the host"), 11);
        let (header, body) = lab.sent().unwrap();
        assert_eq!((header.op, header.len), (op::RW, 11));
        assert_eq!(body, b"to the host");
        let Some(Incoming::Data { slot, len }) =
            lab.give(host(port, op::RW, 1 << 16, 11), b"to the guest")
        else {
            panic!("no data");
        };
        assert_eq!(&lab.out[..len], b"to the guest");
        lab.use_up(slot, len);
        // The next packet says those bytes are used; so few are not worth a packet of their own.
        assert!(lab.sent().is_none());
        lab.send(b"x");
        assert_eq!(lab.sent().unwrap().0.used, 12);
    }

    #[test]
    fn the_hosts_room_bounds_what_is_sent() {
        let (mut lab, port) = Lab::open(3000);
        let bytes = [7; 4096];
        assert_eq!(lab.send(&bytes), PAYLOAD);
        assert_eq!(lab.send(&bytes), 3000 - PAYLOAD);
        assert_eq!(lab.send(&bytes), 0);
        assert_eq!(
            (lab.sent().unwrap().1.len(), lab.sent().unwrap().1.len()),
            (2048, 952)
        );
        assert_eq!(lab.send(&bytes), 0, "a free buffer is not room");
        assert_eq!(
            lab.give(host(port, op::CREDIT_UPDATE, 3000, 2048), b""),
            None
        );
        assert_eq!(lab.send(&bytes), PAYLOAD);
        // A host that shrinks its room below what is on its way gets nothing more.
        assert_eq!(
            lab.give(host(port, op::CREDIT_UPDATE, 100, 2048), b""),
            None
        );
        assert_eq!(lab.send(&bytes), 0);
    }

    #[test]
    fn counters_may_wrap() {
        let (mut lab, port) = Lab::open(4096);
        let stream = lab.vsock.stream.as_mut().unwrap();
        stream.sent = u32::MAX - 9;
        stream.used = u32::MAX - 9;
        stream.told = u32::MAX - 9;
        assert_eq!(
            lab.give(host(port, op::CREDIT_UPDATE, 4096, u32::MAX - 9), b""),
            None
        );
        assert_eq!(lab.send(&[1; 2048]), 2048);
        assert_eq!(
            lab.give(host(port, op::CREDIT_UPDATE, 4096, 2038), b""),
            None
        );
        assert_eq!(lab.send(&[1; 2048]), 2048);
        let Some(Incoming::Data { slot, len }) = lab.give(host(port, op::RW, 4096, 2038), &[1; 20])
        else {
            panic!("no data");
        };
        lab.use_up(slot, len);
        assert_eq!(lab.vsock.stream.as_ref().unwrap().used, 10);
    }

    #[test]
    fn the_host_hears_of_new_room_in_time() {
        let (mut lab, port) = Lab::open(1 << 16);
        for round in 1..=12u32 {
            let Some(Incoming::Data { slot, len }) =
                lab.give(host(port, op::RW, 1 << 16, 0), &[1; PAYLOAD])
            else {
                panic!("no data");
            };
            lab.use_up(slot, len);
            // Half the buffers used up: told once, before the host can run out.
            let told = lab.sent();
            assert_eq!(told.is_some(), round % 4 == 0, "round {round}");
            if let Some((header, _)) = told {
                assert_eq!(header.op, op::CREDIT_UPDATE);
                assert_eq!((header.room, header.used), (RECEIVE_ROOM, round * 2048));
            }
        }
        assert_eq!(
            lab.give(host(port, op::CREDIT_REQUEST, 1 << 16, 0), b""),
            None
        );
        assert_eq!(lab.sent().unwrap().0.op, op::CREDIT_UPDATE);
        assert!(lab.sent().is_none());
    }

    #[test]
    fn held_data_stops_the_host() {
        let (mut lab, port) = Lab::open(1 << 16);
        for _ in 0..RECEIVE_BUFFERS {
            let data = lab.give(host(port, op::RW, 1 << 16, 0), &[1; PAYLOAD]);
            assert!(matches!(data, Some(Incoming::Data { .. })));
        }
        assert!(!lab.device.deliver(&host(port, op::RW, 0, 0).encode()));
        lab.use_up(0, PAYLOAD);
        assert!(lab.device.deliver(&host(port, op::RST, 0, 0).encode()));
        assert_eq!(lab.receive(), Some(Incoming::Closed));
    }

    #[test]
    fn the_host_ends_it() {
        for last in [op::RST, op::SHUTDOWN, op::REQUEST, op::RESPONSE, 0, 99] {
            let (mut lab, port) = Lab::open(1 << 16);
            assert_eq!(
                lab.give(host(port, last, 0, 0), b""),
                Some(Incoming::Closed)
            );
            assert_eq!(lab.send(b"late"), 0);
            // A reset needs no answer; the host waits for one to anything else.
            let answer = lab.sent().map(|(header, _)| (header.op, header.src_port));
            assert_eq!(answer, (last != op::RST).then_some((op::RST, port)));
        }
        let mut lab = Lab::new();
        lab.vsock.connect(&mut lab.device, &mut lab.mem, PORT);
        let port = lab.sent().unwrap().0.src_port;
        assert_eq!(
            lab.give(host(port, op::RST, 0, 0), b""),
            Some(Incoming::Closed),
            "nobody listens there"
        );
    }

    #[test]
    fn the_guest_ends_it() {
        let (mut lab, port) = Lab::open(1 << 16);
        lab.vsock.close(&mut lab.device, &mut lab.mem);
        let last = lab.sent().unwrap().0;
        assert_eq!((last.op, last.flags), (op::SHUTDOWN, SHUTDOWN_BOTH));
        // What still arrives belongs to nobody.
        assert_eq!(lab.give(host(port, op::RW, 0, 0), b"late"), None);
        assert_eq!(lab.sent().unwrap().0.op, op::RST);
        assert_eq!(lab.give(host(port, op::RST, 0, 0), b""), None);
        assert!(lab.sent().is_none());
        // A connection nobody answered yet is taken back, and a new one replaces the old.
        lab.vsock.connect(&mut lab.device, &mut lab.mem, PORT);
        assert_eq!(lab.sent().unwrap().0.src_port, port + 1);
        lab.vsock.connect(&mut lab.device, &mut lab.mem, PORT);
        let (old, new) = (lab.sent().unwrap().0, lab.sent().unwrap().0);
        assert_eq!((old.op, old.src_port), (op::RST, port + 1));
        assert_eq!((new.op, new.src_port), (op::REQUEST, port + 2));
    }

    #[test]
    fn ports_start_where_told_and_wrap_past_the_low_ones() {
        for (seed, ports) in [(77_000, [77_000, 77_001]), (0, [1024, 1025])] {
            assert_eq!(ports_from(seed), ports);
        }
        // All ones is no port either.
        assert_eq!(ports_from(u32::MAX - 1), [u32::MAX - 1, 1024]);
        assert_eq!(ports_from(u32::MAX), [1024, 1025]);
    }

    fn ports_from(seed: u32) -> [u32; 2] {
        let (mut device, mut mem) = device();
        let mut vsock = Vsock::start(&mut device, &mut mem, seed).unwrap();
        [(); 2].map(|()| {
            vsock.connect(&mut device, &mut mem, PORT);
            vsock.stream.as_ref().unwrap().port
        })
    }

    #[test]
    fn strangers_are_refused_or_ignored() {
        let (mut lab, port) = Lab::open(1 << 16);
        // The host dialing in, another port of the host, another kind of socket.
        let mut dial = host(port + 9, op::REQUEST, 100, 0);
        dial.src_port = 99;
        let mut elsewhere = host(port, op::RW, 100, 0);
        elsewhere.src_port = 4051;
        let mut packets = host(port, op::RW, 100, 0);
        packets.kind = 2;
        for stranger in [dial, elsewhere, packets] {
            assert_eq!(lab.give(stranger, b""), None);
            let answer = lab.sent().unwrap().0;
            assert_eq!(answer.op, op::RST);
            assert_eq!(
                (answer.src_port, answer.dst_port, answer.kind),
                (stranger.dst_port, stranger.src_port, stranger.kind)
            );
        }
        // Another machine, a packet for one, and half a header.
        let mut foreign = host(port, op::RST, 0, 0);
        foreign.src_cid = 9;
        let mut misdirected = host(port, op::RST, 0, 0);
        misdirected.dst_cid = 9;
        assert_eq!(lab.give(foreign, b""), None);
        assert_eq!(lab.give(misdirected, b""), None);
        assert_eq!(lab.give_raw(&[0; HEADER_LEN - 1]), None);
        assert!(lab.sent().is_none());
        assert_eq!(lab.send(b"still here"), 10);
    }

    #[test]
    fn a_length_that_disagrees_ends_it() {
        let (mut lab, port) = Lab::open(1 << 16);
        let mut header = host(port, op::RW, 0, 0);
        header.len = 3;
        assert_eq!(
            lab.give_raw(&[&header.encode()[..], b"four"].concat()),
            Some(Incoming::Closed)
        );
    }

    #[test]
    fn a_device_that_starts_over_takes_the_connection_with_it() {
        let (mut lab, _) = Lab::open(1 << 16);
        lab.device.config = [5, 0];
        lab.device.event(&[0; 4]);
        assert_eq!(lab.receive(), Some(Incoming::Closed));
        assert_eq!((lab.receive(), lab.vsock.cid()), (None, 5));
        for _ in 0..2 * EVENT_BUFFERS {
            lab.device.event(&[0; 4]);
            assert_eq!(lab.receive(), None);
        }
    }

    #[test]
    fn packets_without_data_wait_for_a_buffer() {
        let (mut lab, port) = Lab::open(1 << 16);
        for _ in 0..TRANSMIT_BUFFERS {
            assert_eq!(lab.send(b"x"), 1);
        }
        assert_eq!(lab.send(b"x"), 0);
        lab.vsock.close(&mut lab.device, &mut lab.mem);
        for _ in 0..TRANSMIT_BUFFERS {
            assert_eq!(lab.sent().unwrap().0.op, op::RW);
        }
        let last = lab.sent().unwrap().0;
        assert_eq!((last.op, last.src_port), (op::SHUTDOWN, port));
    }
}
