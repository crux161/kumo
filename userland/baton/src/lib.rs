//J987_r54_001
#![no_std]
//! Baton v1: how KUMO and the host under it talk about the machine they share. This is the
//! guest's side of the wire format; Kimbap's `baton/protocol/README.md` specifies it, and
//! `vectors.txt` is a copy of the vectors there.

pub const VERSION: u16 = 1;
/// The host's vsock port.
pub const PORT: u32 = 4050;
pub const HEADER_LEN: usize = 16;
pub const FRAME_MAX: usize = 4096;
pub const BODY_MAX: usize = FRAME_MAX - HEADER_LEN;
const LENGTH_LEN: usize = 4;
/// The program's last message on its output if it succeeded. Sora does not get the exit code of
/// a child that had to wait, and must not take a refusal for a yes.
pub const SUCCEEDED: [u8; 1] = [6];
const REPLY: u16 = 1;

pub mod op {
    pub const GET_CAPABILITIES: u16 = 1;
    pub const GET_NETWORK_STATE: u16 = 2;
    pub const POWER_OFF: u16 = 3;
    pub const REBOOT: u16 = 4;
    pub const ECHO: u16 = 5;
}

pub mod status {
    pub const OK: u16 = 0;
    pub const UNSUPPORTED_VERSION: u16 = 1;
    pub const UNSUPPORTED: u16 = 2;
    pub const BAD_FRAME: u16 = 3;
    pub const BAD_REQUEST: u16 = 4;
    pub const UNAVAILABLE: u16 = 5;
    pub const BUSY: u16 = 6;
    pub const NOT_PREPARED: u16 = 7;
}

/// A step of a PowerOff or a Reboot. All steps of one carry the same ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    /// Ask whether the host will do it.
    Prepare = 1,
    /// Everything is flushed: the host may act, and will.
    Commit = 2,
    Cancel = 3,
}

impl Step {
    pub const fn encode(self) -> [u8; 4] {
        [self as u8, 0, 0, 0]
    }
}

/// How long the host now waits, in milliseconds: the reply to a step.
pub fn time_limit(body: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(body.try_into().ok()?))
}

/// The fields of a frame's header after its length.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Header {
    pub version: u16,
    pub op: u16,
    pub id: u32,
    pub status: u16,
    pub flags: u16,
}

impl Header {
    pub const fn request(op: u16, id: u32) -> Self {
        Self {
            version: VERSION,
            op,
            id,
            status: status::OK,
            flags: 0,
        }
    }

    /// Whether this is a reply this client can read.
    pub const fn is_reply(&self) -> bool {
        self.version == VERSION && self.flags == REPLY
    }

    /// The header of a frame with `body` bytes after it.
    pub fn encode(&self, body: usize) -> [u8; HEADER_LEN] {
        let mut out = [0; HEADER_LEN];
        out[0..4].copy_from_slice(&((HEADER_LEN - LENGTH_LEN + body) as u32).to_le_bytes());
        out[4..6].copy_from_slice(&self.version.to_le_bytes());
        out[6..8].copy_from_slice(&self.op.to_le_bytes());
        out[8..12].copy_from_slice(&self.id.to_le_bytes());
        out[12..14].copy_from_slice(&self.status.to_le_bytes());
        out[14..16].copy_from_slice(&self.flags.to_le_bytes());
        out
    }
}

/// The length on the wire is one no frame has.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BadLength;

/// The frame at the start of `bytes` and how long it is, or `None` while it is not all there.
pub fn parse(bytes: &[u8]) -> Result<Option<(Header, &[u8], usize)>, BadLength> {
    let Some(length) = bytes.get(..LENGTH_LEN) else {
        return Ok(None);
    };
    let length = u32::from_le_bytes([length[0], length[1], length[2], length[3]]) as usize;
    if !(HEADER_LEN - LENGTH_LEN..=FRAME_MAX - LENGTH_LEN).contains(&length) {
        return Err(BadLength);
    }
    let end = LENGTH_LEN + length;
    let Some(frame) = bytes.get(..end) else {
        return Ok(None);
    };
    let half = |at: usize| u16::from_le_bytes([frame[at], frame[at + 1]]);
    let header = Header {
        version: half(4),
        op: half(6),
        id: u32::from(half(8)) | u32::from(half(10)) << 16,
        status: half(12),
        flags: half(14),
    };
    Ok(Some((header, &frame[HEADER_LEN..], end)))
}

/// What a host offers: the reply to GetCapabilities.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Capabilities {
    pub version_min: u16,
    pub version_max: u16,
    pub frame_max: u32,
    pub operations: u64,
    /// New at every boot of the host.
    pub boot: [u8; 16],
}

impl Capabilities {
    pub fn parse(body: &[u8]) -> Option<Self> {
        let body: &[u8; 32] = body.try_into().ok()?;
        let mut operations = [0; 8];
        operations.copy_from_slice(&body[8..16]);
        let mut boot = [0; 16];
        boot.copy_from_slice(&body[16..]);
        Some(Self {
            version_min: u16::from_le_bytes([body[0], body[1]]),
            version_max: u16::from_le_bytes([body[2], body[3]]),
            frame_max: u32::from_le_bytes([body[4], body[5], body[6], body[7]]),
            operations: u64::from_le_bytes(operations),
            boot,
        })
    }

    pub const fn offers(&self, op: u16) -> bool {
        op < 64 && self.operations >> op & 1 != 0
    }
}

/// What the host knows of the guest's network: the reply to GetNetworkState. Each flag is a
/// fact of its own.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Network {
    pub flags: u32,
    pub guest: [u8; 4],
    pub host: [u8; 4],
    pub prefix: u8,
}

pub mod network {
    /// The guest has a network.
    pub const PRESENT: u32 = 1 << 0;
    /// A VMM is attached to it.
    pub const CARRIER: u32 = 1 << 1;
    /// The guest took its lease.
    pub const LEASED: u32 = 1 << 2;
    /// There is a way out.
    pub const UPLINK: u32 = 1 << 3;
    pub const UPLINK_CARRIER: u32 = 1 << 4;
    /// The uplink's DNS server has answered.
    pub const RESOLVER: u32 = 1 << 5;
}

impl Network {
    pub fn parse(body: &[u8]) -> Option<Self> {
        let body: &[u8; 16] = body.try_into().ok()?;
        Some(Self {
            flags: u32::from_le_bytes([body[0], body[1], body[2], body[3]]),
            guest: [body[4], body[5], body[6], body[7]],
            host: [body[8], body[9], body[10], body[11]],
            prefix: body[12],
        })
    }

    pub const fn has(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::String;
    use std::vec::Vec;

    const BOOT: [u8; 16] = *b"0123456789abcdef";

    fn bytes(hex: &str) -> Vec<u8> {
        let boot: String = BOOT.iter().map(|b| std::format!("{b:02x}")).collect();
        let hex = hex.replace("{boot}", &boot);
        (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
            .collect()
    }

    /// The request and reply of a vector.
    fn vector(name: &str) -> (Vec<u8>, Vec<u8>) {
        let line = include_str!("vectors.txt")
            .lines()
            .find(|line| line.split(' ').next() == Some(name))
            .unwrap();
        let mut parts = line.split(' ').skip(1);
        (bytes(parts.next().unwrap()), bytes(parts.next().unwrap()))
    }

    fn frame(header: Header, body: &[u8]) -> Vec<u8> {
        [&header.encode(body.len())[..], body].concat()
    }

    /// The parsed reply of a vector.
    fn reply(name: &str) -> (Header, Vec<u8>) {
        let raw = vector(name).1;
        let (header, body, len) = parse(&raw).unwrap().unwrap();
        assert_eq!(len, raw.len());
        assert!(header.is_reply());
        (header, body.to_vec())
    }

    #[test]
    fn requests_match_the_vectors() {
        for (name, op, id, body) in [
            ("capabilities", op::GET_CAPABILITIES, 7, &b""[..]),
            ("network", op::GET_NETWORK_STATE, 8, b""),
            ("echo", op::ECHO, 9, b"KUMO"),
            ("echo-empty", op::ECHO, 10, b""),
            ("power-off", op::POWER_OFF, 11, b""),
            ("reboot", op::REBOOT, 12, b""),
        ] {
            assert_eq!(
                frame(Header::request(op, id), body),
                vector(name).0,
                "{name}"
            );
        }
        let later = Header {
            version: 2,
            ..Header::request(op::GET_CAPABILITIES, 14)
        };
        assert_eq!(frame(later, b"new"), vector("later-version").0);
    }

    #[test]
    fn replies_match_the_vectors() {
        let (header, body) = reply("capabilities");
        assert_eq!((header.op, header.id), (op::GET_CAPABILITIES, 7));
        let caps = Capabilities::parse(&body).unwrap();
        assert_eq!((caps.version_min, caps.version_max), (1, 1));
        assert_eq!((caps.frame_max, caps.boot), (4096, BOOT));
        let offered: Vec<u16> = (0..=u16::MAX).filter(|op| caps.offers(*op)).collect();
        assert_eq!(
            offered,
            [op::GET_CAPABILITIES, op::GET_NETWORK_STATE, op::ECHO]
        );

        let network = Network::parse(&reply("network").1).unwrap();
        assert_eq!(network.flags, 0x3f);
        assert!(network.has(network::PRESENT) && network.has(network::RESOLVER));
        assert_eq!(
            (network.guest, network.host),
            ([10, 77, 0, 2], [10, 77, 0, 1])
        );
        assert_eq!(network.prefix, 24);

        for (name, status) in [
            ("power-off", status::UNSUPPORTED),
            ("reboot", status::UNSUPPORTED),
            ("unknown-opcode", status::UNSUPPORTED),
            ("later-version", status::UNSUPPORTED_VERSION),
            ("unwanted-body", status::BAD_REQUEST),
            ("oversized", status::BAD_FRAME),
        ] {
            assert_eq!(reply(name).0.status, status, "{name}");
        }
    }

    #[test]
    fn transitions_match_the_vectors() {
        let (off, reboot) = (op::POWER_OFF, op::REBOOT);
        for (name, op, id, step, status, limit) in [
            ("prepare", off, 21, Step::Prepare, status::OK, Some(30_000)),
            ("cancel", off, 21, Step::Cancel, status::OK, Some(0)),
            (
                "commit-reboot",
                reboot,
                23,
                Step::Commit,
                status::OK,
                Some(15_000),
            ),
            (
                "commit-cancelled",
                off,
                21,
                Step::Commit,
                status::NOT_PREPARED,
                None,
            ),
            (
                "other-operation",
                reboot,
                21,
                Step::Prepare,
                status::BUSY,
                None,
            ),
        ] {
            assert_eq!(
                frame(Header::request(op, id), &step.encode()),
                vector(name).0,
                "{name}"
            );
            let (header, body) = reply(name);
            assert_eq!((header.op, header.id, header.status), (op, id, status));
            assert_eq!(time_limit(&body), limit, "{name}");
        }
        let caps = Capabilities::parse(&reply("capabilities-offered").1).unwrap();
        assert!(caps.offers(off) && caps.offers(reboot));
    }

    #[test]
    fn a_frame_is_taken_once_it_is_whole() {
        let mut raw = vector("echo").1;
        let whole = raw.len();
        raw.extend(vector("network").1);
        for end in 0..whole {
            assert_eq!(parse(&raw[..end]), Ok(None));
        }
        let (header, body, len) = parse(&raw).unwrap().unwrap();
        assert_eq!((header.id, body, len), (9, &b"KUMO"[..], whole));
        assert_eq!(parse(&raw[whole..]).unwrap().unwrap().0.id, 8);
    }

    #[test]
    fn only_lengths_a_frame_can_have() {
        assert_eq!(parse(&vector("oversized").0), Err(BadLength));
        assert_eq!(parse(&vector("undersized").0), Err(BadLength));
        assert_eq!(parse(&u32::MAX.to_le_bytes()), Err(BadLength));
        let longest = frame(Header::request(op::ECHO, 1), &[7; BODY_MAX]);
        assert_eq!(longest.len(), FRAME_MAX);
        assert_eq!(parse(&longest).unwrap().unwrap().2, FRAME_MAX);
    }

    #[test]
    fn bodies_of_another_size_are_refused() {
        assert_eq!(Capabilities::parse(&[0; 31]), None);
        assert_eq!(Network::parse(&[0; 17]), None);
    }
}
