//J987_r54_001
//! `fill <seed>` and `sum`: a 64 MiB pattern file written in bulk, and its SHA-256 read back.
//!
//! The pattern is a pure function of the seed, so whoever chose the seed (the host) knows the
//! digest without trusting anything the guest computes. `sum` is never told the seed: it only
//! reports what the disk holds.

use crate::Fail;
use kumo_sha256::Sha256;
use kumo_vfs::{
    parse_open_reply, parse_read_vmo_reply, parse_write_reply, Request, OPEN_CREATE, OPEN_READ,
    OPEN_WRITE, VFS_NOT_FOUND, VFS_OK,
};

pub const PATTERN_PATH: &[u8] = b"/pattern.bin";
pub const PATTERN_LEN: u64 = 64 << 20;
/// Bytes per request: one committed RedoxFS transaction each.
pub const PIECE: usize = 1 << 20;

/// A session that can carry one buffer of [`PIECE`] bytes shared with the server.
pub trait Bulk {
    /// Exchange one request; `carry` sends the shared buffer with it.
    fn call(&mut self, request: &[u8], carry: bool, reply: &mut [u8]) -> Option<usize>;
    fn buffer(&mut self) -> &mut [u8];
}

/// 64-bit word `index` of the pattern (SplitMix64), stored little-endian.
pub fn word(seed: u64, index: u64) -> u64 {
    let mut x = seed.wrapping_add(index.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

fn call<'r, B: Bulk>(
    bulk: &mut B,
    request: Request<'_>,
    carry: bool,
    reply: &'r mut [u8; 32],
    step: Fail,
) -> Result<&'r [u8], Fail> {
    let mut frame = [0u8; 64];
    let n = request.encode_into(&mut frame).ok_or(step)?;
    let got = bulk.call(&frame[..n], carry, reply).ok_or(step)?;
    reply.get(..got).filter(|r| !r.is_empty()).ok_or(step)
}

/// Replace the pattern file with `len` bytes of the pattern for `seed`, then flush it. Returns
/// the digest of what was sent.
pub fn fill<B: Bulk>(bulk: &mut B, seed: u64, len: u64) -> Result<[u8; 32], Fail> {
    let reply = &mut [0u8; 32];
    let gone = call(
        bulk,
        Request::Unlink { path: PATTERN_PATH },
        false,
        reply,
        "unlink",
    )?;
    if gone[0] != VFS_OK && gone[0] != VFS_NOT_FOUND {
        return Err("unlink");
    }
    let open = Request::OpenOptions {
        path: PATTERN_PATH,
        options: OPEN_WRITE | OPEN_CREATE,
    };
    let (handle, _) =
        parse_open_reply(call(bulk, open, false, reply, "create")?).map_err(|_| "create")?;
    let mut hash = Sha256::new();
    let mut offset = 0;
    while offset < len {
        let n = (len - offset).min(PIECE as u64) as usize;
        let piece = &mut bulk.buffer()[..n];
        for (i, out) in piece.chunks_mut(8).enumerate() {
            let bytes = word(seed, offset / 8 + i as u64).to_le_bytes();
            out.copy_from_slice(&bytes[..out.len()]);
        }
        hash.update(piece);
        let write = Request::WriteVmo {
            handle,
            offset,
            len: n as u32,
            vmo_offset: 0,
        };
        if parse_write_reply(call(bulk, write, true, reply, "write")?) != Ok(n as u32) {
            return Err("write");
        }
        offset += n as u64;
    }
    for (request, step) in [
        (Request::Flush { handle }, "flush"),
        (Request::Close { handle }, "close"),
    ] {
        if call(bulk, request, false, reply, step)?[0] != VFS_OK {
            return Err(step);
        }
    }
    Ok(hash.finish())
}

/// The digest of the pattern file, which must be exactly `len` bytes long.
pub fn sum<B: Bulk>(bulk: &mut B, len: u64) -> Result<[u8; 32], Fail> {
    let reply = &mut [0u8; 32];
    let open = Request::OpenOptions {
        path: PATTERN_PATH,
        options: OPEN_READ,
    };
    let (handle, size) =
        parse_open_reply(call(bulk, open, false, reply, "open")?).map_err(|_| "open")?;
    if size != len {
        return Err("size");
    }
    let mut hash = Sha256::new();
    let mut offset = 0;
    while offset < len {
        let n = (len - offset).min(PIECE as u64) as usize;
        // Stale bytes must not pass for data the server never delivered.
        bulk.buffer()[..n].fill(0);
        let read = Request::ReadVmo {
            handle,
            offset,
            len: n as u32,
            vmo_offset: 0,
        };
        if parse_read_vmo_reply(call(bulk, read, true, reply, "read")?) != Ok(n as u32) {
            return Err("read");
        }
        hash.update(&bulk.buffer()[..n]);
        offset += n as u64;
    }
    if call(bulk, Request::Close { handle }, false, reply, "close")?[0] != VFS_OK {
        return Err("close");
    }
    Ok(hash.finish())
}
