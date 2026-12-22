#![no_std]
//j891
//j924
//j929
//J944_r10_001
//J972_r38_002
//J988_r55_001

//! `kumo-vfs` — the wire protocol for KUMO's filesystem servers.
//!
//! VEIL: the storage domain is **Houtu** (后土, Sovereign of Earth); this crate is
//! the protocol its sterile-named `vfs`/`fatfs` servers and their clients speak
//! over a `Channel`. Per `DESIGN/001`, a filesystem server never runs in the
//! kernel address space — it is an ordinary userspace process answering this
//! protocol, exactly as `drv-blk` answers its block protocol.
//!
//! This crate is the single source of truth for the request/reply frames, shared
//! by the server (decode requests / encode replies) and clients (encode requests
//! / parse replies) so the two ends can never drift — the same rationale as the
//! `drv-blk` codec (J166). It is `no_std` and allocation-free: every frame is
//! built into a caller-provided buffer, so it runs in any server or `kumo-rt`
//! client.
//!
//! Scope (grown one provable slice at a time, `GUIDANCE/006 §6`): resolve/open,
//! read, create, resize, write, and flush — the bounded surface Kilo's save path
//! needs — and, since J547, listing a directory for `ls`. Namespace mutation beyond create remains a later storage slice.
//! `Read` returns its bytes inline in the reply (bounded by the IPC inline ceiling,
//! J174). Since SH7-d3a, `ReadVmo` is `DESIGN/001`'s VMO file-data transfer: the
//! request carries a VMO and the server writes the bytes into it.

/// Op code: open a file by absolute path. Reply: `(handle, size)` on success.
pub mod reconnect;

pub const OP_OPEN: u8 = 0x00;
/// Op code: read bytes from an open handle. Reply: `[VFS_OK][data…]`.
pub const OP_READ: u8 = 0x01;
/// Op code: open with explicit access/create options.
pub const OP_OPEN_OPTIONS: u8 = 0x02;
/// Op code: write inline bytes to an open handle at an explicit offset.
pub const OP_WRITE: u8 = 0x03;
/// Op code: change an open file's logical length.
pub const OP_SET_LEN: u8 = 0x04;
/// Op code: make preceding writes visible to the backing store.
pub const OP_FLUSH: u8 = 0x05;
/// Op code: list a directory from one of its entries on (J547). Reply: a [`DirReplyWriter`]
/// frame, `[VFS_OK][count]` then `count` records; a count of zero means the listing is done.
pub const OP_READ_DIR: u8 = 0x06;
/// Op code: create a directory at `path` (SH3). Reply: one status byte.
pub const OP_MKDIR: u8 = 0x07;
/// Op code: remove the file at `path` (SH3). Reply: one status byte.
pub const OP_UNLINK: u8 = 0x08;
/// Op code: remove the empty directory at `path` (SH3). Reply: one status byte.
pub const OP_RMDIR: u8 = 0x09;
/// Op code: rename `from` to `to`, replacing an existing file (SH3). One status byte.
pub const OP_RENAME: u8 = 0x0a;
/// Op code: stat `path` (SH3). Reply: [`STAT_REPLY_LEN`] bytes.
pub const OP_STAT: u8 = 0x0b;
/// Op code: link `from` as `to` (SH3). FAT has no hard links; a server answers
/// [`VFS_NOT_SUPPORTED`] and the client falls back to its documented copy path.
pub const OP_LINK: u8 = 0x0c;
/// Op code: advisory lock the open file `handle` (SH3). Reply: one status byte;
/// [`VFS_WOULD_BLOCK`] means another open handle holds the lock.
pub const OP_LOCK: u8 = 0x0d;
/// Op code: record a synthetic permission mode for `path` (SH3-d). FAT stores no
/// modes; a server keeps the recorded value in soft state and reports it from stat.
pub const OP_CHMOD: u8 = 0x0e;
/// Op code: release the open file `handle` (SH3-d2d). Reply: one status byte. Handles
/// are server-table indexes with no lifetime of their own, so this is what keeps the
/// table from exhausting under a client's open/close churn.
pub const OP_CLOSE: u8 = 0x0f;
/// Op code: read file bytes into a VMO the request carries (SH7-d3a, DESIGN/001's zero-copy
/// file data). The frame is [`READ_VMO_REQUEST_LEN`] bytes and the channel message carries one
/// VMO handle; the server writes up to `len` bytes of `handle` from `offset` into that VMO at
/// `vmo_offset`, closes its copy of the VMO, and answers `[status][count: u32 LE]`. `len` is at
/// most [`READ_VMO_MAX`]. A request without a VMO answers [`VFS_BAD_REQUEST`].
pub const OP_READ_VMO: u8 = 0x10;
/// Op code: write `len` file bytes from a VMO the request carries (SH8-c, j929), the mirror of
/// [`OP_READ_VMO`]: the same [`READ_VMO_REQUEST_LEN`] frame and [`READ_VMO_MAX`] bound. The server
/// writes bytes `[vmo_offset, vmo_offset + len)` of the VMO to `handle` at `offset` and answers
/// like [`OP_WRITE`] (`[status][written: u32 LE]`). A server that commits answers only after the
/// write is committed. One that cannot answers [`VFS_NOT_SUPPORTED`], and the client falls back
/// to [`OP_WRITE`].
pub const OP_WRITE_VMO: u8 = 0x11;

/// Open option: the returned handle may read.
pub const OPEN_READ: u8 = 1 << 0;
/// Open option: the returned handle may write and resize.
pub const OPEN_WRITE: u8 = 1 << 1;
/// Open option: create a missing regular file.
pub const OPEN_CREATE: u8 = 1 << 2;
const OPEN_KNOWN: u8 = OPEN_READ | OPEN_WRITE | OPEN_CREATE;

/// Reply status: success.
pub const VFS_OK: u8 = 0x00;
/// Reply status: the path did not resolve to an entry.
pub const VFS_NOT_FOUND: u8 = 0x01;
/// Reply status: the handle is not an open file.
pub const VFS_BAD_HANDLE: u8 = 0x02;
/// Reply status: the path resolved to a directory, not a readable file.
pub const VFS_IS_DIR: u8 = 0x03;
/// Reply status: the request frame was malformed or its op code unknown.
pub const VFS_BAD_REQUEST: u8 = 0x04;
/// Reply status: the volume has no free directory slot or data cluster.
pub const VFS_NO_SPACE: u8 = 0x05;
/// Reply status: the handle's open options do not permit the operation.
pub const VFS_ACCESS_DENIED: u8 = 0x06;
/// Reply status: the backing store failed an I/O operation.
pub const VFS_IO_ERROR: u8 = 0x07;
/// Reply status: a directory was asked for, and the path names a file (J547).
pub const VFS_NOT_DIR: u8 = 0x08;
/// Reply status: the target already exists (SH3 mkdir, or a refused rename target).
pub const VFS_EXISTS: u8 = 0x09;
/// Reply status: the directory is not empty (SH3 rmdir).
pub const VFS_NOT_EMPTY: u8 = 0x0a;
/// Reply status: an advisory lock is held elsewhere (SH3 lock).
pub const VFS_WOULD_BLOCK: u8 = 0x0b;
/// Reply status: the operation is not supported on this volume (e.g. link on FAT).
pub const VFS_NOT_SUPPORTED: u8 = 0x0c;

/// Lock operation: shared (read) lock.
pub const LOCK_SH: u8 = 1 << 0;
/// Lock operation: exclusive (write) lock.
pub const LOCK_EX: u8 = 1 << 1;
/// Lock operation: release this handle's lock.
pub const LOCK_UN: u8 = 1 << 2;
/// Every lock operation bit this protocol defines; exactly one is sent per request.
pub const LOCK_KNOWN: u8 = LOCK_SH | LOCK_EX | LOCK_UN;
/// J988_r55_001: added to one [`LOCK_KNOWN`] operation, this names a POSIX record lock
/// (`fcntl`). The whole session (one process) owns it, so it never conflicts with the same
/// session's locks, and closing any of the session's handles on the file releases it. Without
/// this bit the open handle owns the lock, as `flock` requires.
pub const LOCK_RECORD: u8 = 1 << 3;

/// Is `operation` one [`LOCK_KNOWN`] bit, with or without [`LOCK_RECORD`]?
const fn lock_operation_valid(operation: u8) -> bool {
    let bare = operation & !LOCK_RECORD;
    bare & !LOCK_KNOWN == 0 && bare.count_ones() == 1
}
/// Wire length of a [`Request::Lock`] frame: `op(1) + handle(4) + operation(1)`.
pub const LOCK_REQUEST_LEN: usize = 6;

/// Wire length of a successful stat reply: `status(1) + kind(1) + mode(2) + size(8) + id(8)`.
pub const STAT_REPLY_LEN: usize = 20;
/// The shortest stat reply a parser accepts: the pre-id form, read as id 0 (unknown).
pub const STAT_REPLY_LEN_V1: usize = 12;
/// Stat kind: a regular file.
pub const STAT_KIND_FILE: u8 = 0;
/// Stat kind: a directory.
pub const STAT_KIND_DIRECTORY: u8 = 1;

/// Directory-record flag: the entry is itself a directory.
pub const DIR_RECORD_DIRECTORY: u8 = 1 << 0;
/// Fixed bytes of one directory record: `flags(1) + size(8) + name_len(1)`.
const DIR_RECORD_HEADER: usize = 10;

/// Maximum path length accepted on the wire. ESP paths are short; this keeps an
/// `Open` frame bounded and well within the IPC inline ceiling.
pub const MAX_PATH: usize = 255;

/// j924 (SH7-f): set in the length word of fatfs's image bootstrap (`[base u64][len u64]` +
/// the image VMO) to ask for the mount-scoped server. The bootstrap channel then stays open as
/// the session-control channel: each `[b'S'][access]` message on it carries the server end of
/// one more client session over the same volume.
pub const IMAGE_MOUNT_FLAG: u64 = 1 << 63;
/// J972_r38_002 (PLAN/028 NS4): set alongside [`IMAGE_MOUNT_FLAG`] to force the mount-scoped
/// image server read-only: windows map without `VmarFlags::WRITE` and every granted session is
/// unconditionally read-only regardless of the caller's requested access byte. — PEREGRINE
pub const IMAGE_READ_ONLY_FLAG: u64 = 1 << 62;
/// j924: the session-control grant byte that opens one session; its second byte is the access.
pub const SESSION_GRANT: u8 = b'S';
/// J972_r38_002: the grant's access byte for a read-only session.
pub const SESSION_ACCESS_READ_ONLY: u8 = 0;
/// j924: the grant's access byte for a session that may mutate the volume (fatfs's
/// `SESSION_READ_WRITE`); 0 is read-only.
pub const SESSION_ACCESS_READ_WRITE: u8 = 1;

/// Wire length of a [`Request::Read`] frame: `op(1) + handle(4) + offset(8) + len(4)`.
pub const READ_REQUEST_LEN: usize = 17;
/// Maximum inline data carried by one write request.
pub const MAX_WRITE_DATA: usize = 256;
/// Write header length: `op(1) + handle(4) + offset(8) + len(2)`.
pub const WRITE_HEADER_LEN: usize = 15;
/// Wire length of a [`Request::SetLen`] frame.
pub const SET_LEN_REQUEST_LEN: usize = 13;
/// Wire length of a [`Request::Flush`] frame.
pub const FLUSH_REQUEST_LEN: usize = 5;
/// Wire length of a [`Request::Close`] frame: `op(1) + handle(4)`.
pub const CLOSE_REQUEST_LEN: usize = 5;
/// Wire length of a [`Request::ReadVmo`] frame:
/// `op(1) + handle(4) + offset(8) + len(4) + vmo_offset(8)`.
pub const READ_VMO_REQUEST_LEN: usize = 25;
/// Most bytes one [`Request::ReadVmo`] moves. The server maps the window for the length of the
/// request, so this bounds the address space a client can make it reserve.
pub const READ_VMO_MAX: u32 = 4 * 1024 * 1024;
/// Wire length of a successful `ReadVmo` reply: `status(1) + count(4)`.
pub const READ_VMO_REPLY_LEN: usize = 5;

/// Wire length of a successful `Open` reply: `status(1) + handle(4) + size(8) + id(8)`.
///
/// J944_r10_001: `id` is the server's stable identity for the opened file (see
/// [`StatReply::id`]), so a client can answer `fstat`'s `st_ino` without another round trip.
pub const OPEN_REPLY_LEN: usize = 21;
/// The shortest `Open` reply a parser accepts: the pre-id form, read as id 0 (unknown).
pub const OPEN_REPLY_LEN_V1: usize = 13;
/// Wire length of a successful `Write` reply: `status(1) + written(4)`.
pub const WRITE_REPLY_LEN: usize = 5;

/// A filesystem request on the wire, borrowing its path from the frame buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request<'a> {
    /// Open the file at absolute `path` (e.g. `b"/EFI/BOOT/BOOTAA64.EFI"`).
    Open { path: &'a [u8] },
    /// Open with explicit access and creation options.
    OpenOptions { path: &'a [u8], options: u8 },
    /// Read up to `len` bytes from `handle` starting at byte `offset`.
    Read { handle: u32, offset: u64, len: u32 },
    /// Write `data` to `handle` starting at `offset`.
    Write {
        handle: u32,
        offset: u64,
        data: &'a [u8],
    },
    /// Change the logical length of `handle`.
    SetLen { handle: u32, len: u64 },
    /// Flush preceding mutations for `handle`.
    Flush { handle: u32 },
    /// List the directory at `path`, skipping its first `start` entries (J547).
    ReadDir { path: &'a [u8], start: u32 },
    /// Create a directory at `path` (SH3).
    Mkdir { path: &'a [u8] },
    /// Remove the file at `path` (SH3).
    Unlink { path: &'a [u8] },
    /// Remove the empty directory at `path` (SH3).
    Rmdir { path: &'a [u8] },
    /// Rename `from` to `to`, replacing an existing file atomically (SH3).
    Rename { from: &'a [u8], to: &'a [u8] },
    /// Stat `path` (SH3).
    Stat { path: &'a [u8] },
    /// Link `from` as `to` (SH3); a server without hard links answers
    /// [`VFS_NOT_SUPPORTED`].
    Link { from: &'a [u8], to: &'a [u8] },
    /// Advisory lock `handle` (SH3); one of [`LOCK_SH`], [`LOCK_EX`], [`LOCK_UN`], with
    /// [`LOCK_RECORD`] for a lock the session owns.
    Lock { handle: u32, operation: u8 },
    /// Record a synthetic permission mode for `path` (SH3-d).
    Chmod { path: &'a [u8], mode: u16 },
    /// Release the open file `handle` (SH3-d2d).
    Close { handle: u32 },
    /// Read up to `len` bytes of `handle` from `offset` into the VMO the message carries, at
    /// `vmo_offset` (SH7-d3a).
    ReadVmo {
        handle: u32,
        offset: u64,
        len: u32,
        vmo_offset: u64,
    },
    /// Write `len` bytes of the VMO the message carries, from `vmo_offset`, to `handle` at
    /// `offset` (SH8-c).
    WriteVmo {
        handle: u32,
        offset: u64,
        len: u32,
        vmo_offset: u64,
    },
}

impl<'a> Request<'a> {
    /// An open request for `path`.
    pub const fn open(path: &'a [u8]) -> Request<'a> {
        Request::Open { path }
    }

    pub const fn open_options(path: &'a [u8], options: u8) -> Request<'a> {
        Request::OpenOptions { path, options }
    }

    /// A read request for `len` bytes of `handle` at `offset`.
    pub const fn read(handle: u32, offset: u64, len: u32) -> Request<'a> {
        Request::Read {
            handle,
            offset,
            len,
        }
    }

    pub const fn write(handle: u32, offset: u64, data: &'a [u8]) -> Request<'a> {
        Request::Write {
            handle,
            offset,
            data,
        }
    }

    pub const fn set_len(handle: u32, len: u64) -> Request<'a> {
        Request::SetLen { handle, len }
    }

    pub const fn flush(handle: u32) -> Request<'a> {
        Request::Flush { handle }
    }

    /// A mkdir request for `path`.
    pub const fn mkdir(path: &'a [u8]) -> Request<'a> {
        Request::Mkdir { path }
    }

    /// An unlink request for `path`.
    pub const fn unlink(path: &'a [u8]) -> Request<'a> {
        Request::Unlink { path }
    }

    /// An rmdir request for `path`.
    pub const fn rmdir(path: &'a [u8]) -> Request<'a> {
        Request::Rmdir { path }
    }

    /// A rename request from `from` to `to`.
    pub const fn rename(from: &'a [u8], to: &'a [u8]) -> Request<'a> {
        Request::Rename { from, to }
    }

    /// A stat request for `path`.
    pub const fn stat(path: &'a [u8]) -> Request<'a> {
        Request::Stat { path }
    }

    /// A link request from `from` to `to`.
    pub const fn link(from: &'a [u8], to: &'a [u8]) -> Request<'a> {
        Request::Link { from, to }
    }

    /// A lock request for `handle`: exactly one [`LOCK_KNOWN`] operation, plus
    /// [`LOCK_RECORD`] or not.
    pub const fn lock(handle: u32, operation: u8) -> Request<'a> {
        Request::Lock { handle, operation }
    }

    /// A chmod request recording `mode` for `path`.
    pub const fn chmod(path: &'a [u8], mode: u16) -> Request<'a> {
        Request::Chmod { path, mode }
    }

    /// Encode into `buf`; returns the number of bytes written, or `None` if `buf`
    /// is too small or the path exceeds [`MAX_PATH`].
    pub fn encode_into(&self, buf: &mut [u8]) -> Option<usize> {
        match *self {
            Request::Open { path } => {
                if path.len() > MAX_PATH {
                    return None;
                }
                let n = 3 + path.len();
                let out = buf.get_mut(..n)?;
                out[0] = OP_OPEN;
                out[1..3].copy_from_slice(&(path.len() as u16).to_le_bytes());
                out[3..].copy_from_slice(path);
                Some(n)
            }
            Request::OpenOptions { path, options } => {
                if path.len() > MAX_PATH || options & !OPEN_KNOWN != 0 {
                    return None;
                }
                let n = 4 + path.len();
                let out = buf.get_mut(..n)?;
                out[0] = OP_OPEN_OPTIONS;
                out[1] = options;
                out[2..4].copy_from_slice(&(path.len() as u16).to_le_bytes());
                out[4..].copy_from_slice(path);
                Some(n)
            }
            Request::Read {
                handle,
                offset,
                len,
            } => {
                let out = buf.get_mut(..READ_REQUEST_LEN)?;
                out[0] = OP_READ;
                out[1..5].copy_from_slice(&handle.to_le_bytes());
                out[5..13].copy_from_slice(&offset.to_le_bytes());
                out[13..17].copy_from_slice(&len.to_le_bytes());
                Some(READ_REQUEST_LEN)
            }
            Request::Write {
                handle,
                offset,
                data,
            } => {
                if data.len() > MAX_WRITE_DATA {
                    return None;
                }
                let n = WRITE_HEADER_LEN + data.len();
                let out = buf.get_mut(..n)?;
                out[0] = OP_WRITE;
                out[1..5].copy_from_slice(&handle.to_le_bytes());
                out[5..13].copy_from_slice(&offset.to_le_bytes());
                out[13..15].copy_from_slice(&(data.len() as u16).to_le_bytes());
                out[WRITE_HEADER_LEN..].copy_from_slice(data);
                Some(n)
            }
            Request::SetLen { handle, len } => {
                let out = buf.get_mut(..SET_LEN_REQUEST_LEN)?;
                out[0] = OP_SET_LEN;
                out[1..5].copy_from_slice(&handle.to_le_bytes());
                out[5..13].copy_from_slice(&len.to_le_bytes());
                Some(SET_LEN_REQUEST_LEN)
            }
            Request::Flush { handle } => {
                let out = buf.get_mut(..FLUSH_REQUEST_LEN)?;
                out[0] = OP_FLUSH;
                out[1..5].copy_from_slice(&handle.to_le_bytes());
                Some(FLUSH_REQUEST_LEN)
            }
            Request::ReadDir { path, start } => {
                if path.len() > MAX_PATH {
                    return None;
                }
                let n = 7 + path.len();
                let out = buf.get_mut(..n)?;
                out[0] = OP_READ_DIR;
                out[1..5].copy_from_slice(&start.to_le_bytes());
                out[5..7].copy_from_slice(&(path.len() as u16).to_le_bytes());
                out[7..].copy_from_slice(path);
                Some(n)
            }
            Request::Mkdir { path }
            | Request::Unlink { path }
            | Request::Rmdir { path }
            | Request::Stat { path } => {
                if path.len() > MAX_PATH {
                    return None;
                }
                let op = match *self {
                    Request::Mkdir { .. } => OP_MKDIR,
                    Request::Unlink { .. } => OP_UNLINK,
                    Request::Rmdir { .. } => OP_RMDIR,
                    _ => OP_STAT,
                };
                let n = 3 + path.len();
                let out = buf.get_mut(..n)?;
                out[0] = op;
                out[1..3].copy_from_slice(&(path.len() as u16).to_le_bytes());
                out[3..].copy_from_slice(path);
                Some(n)
            }
            Request::Rename { from, to } | Request::Link { from, to } => {
                if from.len() > MAX_PATH || to.len() > MAX_PATH {
                    return None;
                }
                let op = match *self {
                    Request::Rename { .. } => OP_RENAME,
                    _ => OP_LINK,
                };
                let n = 5 + from.len() + to.len();
                let out = buf.get_mut(..n)?;
                out[0] = op;
                out[1..3].copy_from_slice(&(from.len() as u16).to_le_bytes());
                out[3..3 + from.len()].copy_from_slice(from);
                let at = 3 + from.len();
                out[at..at + 2].copy_from_slice(&(to.len() as u16).to_le_bytes());
                out[at + 2..n].copy_from_slice(to);
                Some(n)
            }
            Request::Lock { handle, operation } => {
                if !lock_operation_valid(operation) {
                    return None;
                }
                let out = buf.get_mut(..LOCK_REQUEST_LEN)?;
                out[0] = OP_LOCK;
                out[1..5].copy_from_slice(&handle.to_le_bytes());
                out[5] = operation;
                Some(LOCK_REQUEST_LEN)
            }
            Request::ReadVmo {
                handle,
                offset,
                len,
                vmo_offset,
            }
            | Request::WriteVmo {
                handle,
                offset,
                len,
                vmo_offset,
            } => {
                if len > READ_VMO_MAX {
                    return None;
                }
                let out = buf.get_mut(..READ_VMO_REQUEST_LEN)?;
                out[0] = if matches!(self, Request::ReadVmo { .. }) {
                    OP_READ_VMO
                } else {
                    OP_WRITE_VMO
                };
                out[1..5].copy_from_slice(&handle.to_le_bytes());
                out[5..13].copy_from_slice(&offset.to_le_bytes());
                out[13..17].copy_from_slice(&len.to_le_bytes());
                out[17..25].copy_from_slice(&vmo_offset.to_le_bytes());
                Some(READ_VMO_REQUEST_LEN)
            }
            Request::Close { handle } => {
                let out = buf.get_mut(..CLOSE_REQUEST_LEN)?;
                out[0] = OP_CLOSE;
                out[1..5].copy_from_slice(&handle.to_le_bytes());
                Some(CLOSE_REQUEST_LEN)
            }
            Request::Chmod { path, mode } => {
                if path.len() > MAX_PATH {
                    return None;
                }
                let n = 5 + path.len();
                let out = buf.get_mut(..n)?;
                out[0] = OP_CHMOD;
                out[1..3].copy_from_slice(&mode.to_le_bytes());
                out[3..5].copy_from_slice(&(path.len() as u16).to_le_bytes());
                out[5..].copy_from_slice(path);
                Some(n)
            }
        }
    }

    /// Decode a request frame, borrowing the path for [`Request::Open`]. Returns
    /// `None` on a short or unknown frame.
    pub fn decode(raw: &'a [u8]) -> Option<Request<'a>> {
        match *raw.first()? {
            OP_OPEN => {
                let plen = u16::from_le_bytes(raw.get(1..3)?.try_into().ok()?) as usize;
                let path = raw.get(3..3 + plen)?;
                Some(Request::Open { path })
            }
            OP_READ => {
                let b = raw.get(..READ_REQUEST_LEN)?;
                Some(Request::Read {
                    handle: u32::from_le_bytes(b[1..5].try_into().ok()?),
                    offset: u64::from_le_bytes(b[5..13].try_into().ok()?),
                    len: u32::from_le_bytes(b[13..17].try_into().ok()?),
                })
            }
            OP_OPEN_OPTIONS => {
                let options = *raw.get(1)?;
                if options & !OPEN_KNOWN != 0 {
                    return None;
                }
                let plen = u16::from_le_bytes(raw.get(2..4)?.try_into().ok()?) as usize;
                let path = raw.get(4..4 + plen)?;
                Some(Request::OpenOptions { path, options })
            }
            OP_WRITE => {
                let header = raw.get(..WRITE_HEADER_LEN)?;
                let len = u16::from_le_bytes(header[13..15].try_into().ok()?) as usize;
                if len > MAX_WRITE_DATA {
                    return None;
                }
                Some(Request::Write {
                    handle: u32::from_le_bytes(header[1..5].try_into().ok()?),
                    offset: u64::from_le_bytes(header[5..13].try_into().ok()?),
                    data: raw.get(WRITE_HEADER_LEN..WRITE_HEADER_LEN + len)?,
                })
            }
            OP_SET_LEN => {
                let b = raw.get(..SET_LEN_REQUEST_LEN)?;
                Some(Request::SetLen {
                    handle: u32::from_le_bytes(b[1..5].try_into().ok()?),
                    len: u64::from_le_bytes(b[5..13].try_into().ok()?),
                })
            }
            OP_FLUSH => {
                let b = raw.get(..FLUSH_REQUEST_LEN)?;
                Some(Request::Flush {
                    handle: u32::from_le_bytes(b[1..5].try_into().ok()?),
                })
            }
            OP_READ_DIR => {
                let start = u32::from_le_bytes(raw.get(1..5)?.try_into().ok()?);
                let plen = u16::from_le_bytes(raw.get(5..7)?.try_into().ok()?) as usize;
                if plen > MAX_PATH {
                    return None;
                }
                Some(Request::ReadDir {
                    path: raw.get(7..7 + plen)?,
                    start,
                })
            }
            OP_MKDIR | OP_UNLINK | OP_RMDIR | OP_STAT => {
                let plen = u16::from_le_bytes(raw.get(1..3)?.try_into().ok()?) as usize;
                if plen > MAX_PATH {
                    return None;
                }
                let path = raw.get(3..3 + plen)?;
                Some(match *raw.first()? {
                    OP_MKDIR => Request::Mkdir { path },
                    OP_UNLINK => Request::Unlink { path },
                    OP_RMDIR => Request::Rmdir { path },
                    _ => Request::Stat { path },
                })
            }
            OP_RENAME | OP_LINK => {
                let plen = u16::from_le_bytes(raw.get(1..3)?.try_into().ok()?) as usize;
                if plen > MAX_PATH {
                    return None;
                }
                let from = raw.get(3..3 + plen)?;
                let at = 3 + plen;
                let tlen = u16::from_le_bytes(raw.get(at..at + 2)?.try_into().ok()?) as usize;
                if tlen > MAX_PATH {
                    return None;
                }
                let to = raw.get(at + 2..at + 2 + tlen)?;
                Some(if *raw.first()? == OP_RENAME {
                    Request::Rename { from, to }
                } else {
                    Request::Link { from, to }
                })
            }
            OP_LOCK => {
                let b = raw.get(..LOCK_REQUEST_LEN)?;
                let operation = b[5];
                if !lock_operation_valid(operation) {
                    return None;
                }
                Some(Request::Lock {
                    handle: u32::from_le_bytes(b[1..5].try_into().ok()?),
                    operation,
                })
            }
            OP_CLOSE => {
                let handle = u32::from_le_bytes(raw.get(1..5)?.try_into().ok()?);
                Some(Request::Close { handle })
            }
            op @ (OP_READ_VMO | OP_WRITE_VMO) => {
                let b = raw.get(..READ_VMO_REQUEST_LEN)?;
                let len = u32::from_le_bytes(b[13..17].try_into().ok()?);
                if len > READ_VMO_MAX {
                    return None;
                }
                let handle = u32::from_le_bytes(b[1..5].try_into().ok()?);
                let offset = u64::from_le_bytes(b[5..13].try_into().ok()?);
                let vmo_offset = u64::from_le_bytes(b[17..25].try_into().ok()?);
                Some(if op == OP_READ_VMO {
                    Request::ReadVmo {
                        handle,
                        offset,
                        len,
                        vmo_offset,
                    }
                } else {
                    Request::WriteVmo {
                        handle,
                        offset,
                        len,
                        vmo_offset,
                    }
                })
            }
            OP_CHMOD => {
                let mode = u16::from_le_bytes(raw.get(1..3)?.try_into().ok()?);
                let plen = u16::from_le_bytes(raw.get(3..5)?.try_into().ok()?) as usize;
                if plen > MAX_PATH {
                    return None;
                }
                Some(Request::Chmod {
                    path: raw.get(5..5 + plen)?,
                    mode,
                })
            }
            _ => None,
        }
    }
}

/// Encode a successful `Open` reply carrying the new `handle`, the file `size` and its `id`.
pub fn encode_open_ok(handle: u32, size: u64, id: u64) -> [u8; OPEN_REPLY_LEN] {
    let mut b = [0u8; OPEN_REPLY_LEN];
    b[0] = VFS_OK;
    b[1..5].copy_from_slice(&handle.to_le_bytes());
    b[5..13].copy_from_slice(&size.to_le_bytes());
    b[13..21].copy_from_slice(&id.to_le_bytes());
    b
}

/// Encode a one-byte status reply — a failure code, or the framing for a reply
/// whose payload (the read data) the caller appends after [`VFS_OK`].
pub const fn encode_status(status: u8) -> [u8; 1] {
    [status]
}

/// Encode a successful write reply carrying the number of bytes committed.
pub fn encode_write_ok(written: u32) -> [u8; WRITE_REPLY_LEN] {
    let mut b = [0u8; WRITE_REPLY_LEN];
    b[0] = VFS_OK;
    b[1..5].copy_from_slice(&written.to_le_bytes());
    b
}

/// Builds a `ReadDir` reply in place: `[VFS_OK][count]`, then one record per entry,
/// `[flags][size: u64 LE][name_len][name]`, for as many entries as fit (J547).
pub struct DirReplyWriter<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl<'a> DirReplyWriter<'a> {
    /// Start an empty listing in `buf`; `None` if it cannot hold even the header.
    pub fn new(buf: &'a mut [u8]) -> Option<DirReplyWriter<'a>> {
        let header = buf.get_mut(..2)?;
        header[0] = VFS_OK;
        header[1] = 0;
        Some(DirReplyWriter { buf, len: 2 })
    }

    /// Append one entry. Returns `false`, writing nothing, when it does not fit or the
    /// reply already holds 255 entries; the client then asks again from the next entry.
    pub fn push(&mut self, is_dir: bool, size: u64, name: &[u8]) -> bool {
        let n = DIR_RECORD_HEADER + name.len();
        if name.len() > u8::MAX as usize || self.buf[1] == u8::MAX {
            return false;
        }
        let Some(record) = self.buf.get_mut(self.len..self.len + n) else {
            return false;
        };
        record[0] = if is_dir { DIR_RECORD_DIRECTORY } else { 0 };
        record[1..9].copy_from_slice(&size.to_le_bytes());
        record[9] = name.len() as u8;
        record[DIR_RECORD_HEADER..].copy_from_slice(name);
        self.len += n;
        self.buf[1] += 1;
        true
    }

    /// Entries written so far.
    pub fn count(&self) -> u8 {
        self.buf[1]
    }

    /// The reply's length in bytes.
    pub fn finish(self) -> usize {
        self.len
    }
}

/// One entry of a `ReadDir` reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirRecord<'a> {
    pub is_dir: bool,
    pub size: u64,
    pub name: &'a [u8],
}

/// The records of a `ReadDir` reply, in order. Iteration stops early at a truncated
/// record rather than reading past the frame.
#[derive(Debug, Clone)]
pub struct DirRecords<'a> {
    rest: &'a [u8],
    remaining: u8,
}

impl<'a> Iterator for DirRecords<'a> {
    type Item = DirRecord<'a>;

    fn next(&mut self) -> Option<DirRecord<'a>> {
        if self.remaining == 0 {
            return None;
        }
        let header = self.rest.get(..DIR_RECORD_HEADER)?;
        let name_len = header[9] as usize;
        let name = self
            .rest
            .get(DIR_RECORD_HEADER..DIR_RECORD_HEADER + name_len)?;
        let record = DirRecord {
            is_dir: header[0] & DIR_RECORD_DIRECTORY != 0,
            size: u64::from_le_bytes(header[1..9].try_into().ok()?),
            name,
        };
        self.rest = &self.rest[DIR_RECORD_HEADER + name_len..];
        self.remaining -= 1;
        Some(record)
    }
}

/// Parse a `ReadDir` reply: its entry count and records on [`VFS_OK`], else the error
/// status. A count of zero means the directory has no entries from the requested start.
pub fn parse_dir_reply(resp: &[u8]) -> Result<(u8, DirRecords<'_>), VfsError> {
    match resp.first() {
        None => Err(VfsError::Empty),
        Some(&VFS_OK) => {
            let count = *resp.get(1).ok_or(VfsError::Malformed)?;
            Ok((
                count,
                DirRecords {
                    rest: &resp[2..],
                    remaining: count,
                },
            ))
        }
        Some(&status) => Err(VfsError::Status(status)),
    }
}

/// Why a reply could not be interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VfsError {
    /// The reply frame was empty (no status byte).
    Empty,
    /// The server returned a non-OK status (e.g. [`VFS_NOT_FOUND`]).
    Status(u8),
    /// The status was OK but the payload was the wrong length.
    Malformed,
}

/// Parse an `Open` reply: `(handle, size)` on [`VFS_OK`], else the error status.
pub fn parse_open_reply(resp: &[u8]) -> Result<(u32, u64), VfsError> {
    parse_open_reply_id(resp).map(|(handle, size, _)| (handle, size))
}

/// Parse an `Open` reply with the file's id: `(handle, size, id)`. A pre-id reply
/// ([`OPEN_REPLY_LEN_V1`] bytes) reads as id 0, which means "unknown".
pub fn parse_open_reply_id(resp: &[u8]) -> Result<(u32, u64, u64), VfsError> {
    match resp.first() {
        None => Err(VfsError::Empty),
        Some(&VFS_OK) => {
            let b = resp.get(..OPEN_REPLY_LEN_V1).ok_or(VfsError::Malformed)?;
            let handle = u32::from_le_bytes(b[1..5].try_into().map_err(|_| VfsError::Malformed)?);
            let size = u64::from_le_bytes(b[5..13].try_into().map_err(|_| VfsError::Malformed)?);
            let id = trailing_id(resp, OPEN_REPLY_LEN_V1);
            Ok((handle, size, id))
        }
        Some(&status) => Err(VfsError::Status(status)),
    }
}

/// The 8-byte id after a reply's pre-id fields, or 0 when the reply ends there.
fn trailing_id(resp: &[u8], at: usize) -> u64 {
    resp.get(at..at + 8)
        .and_then(|bytes| bytes.try_into().ok())
        .map_or(0, u64::from_le_bytes)
}

/// Interpret a `Read` reply `[status][data…]`: the data slice on [`VFS_OK`], else
/// the error status. Mirrors `drv_blk::read_payload`.
pub fn read_payload(resp: &[u8]) -> Result<&[u8], VfsError> {
    match resp.first() {
        None => Err(VfsError::Empty),
        Some(&VFS_OK) => Ok(&resp[1..]),
        Some(&status) => Err(VfsError::Status(status)),
    }
}

/// Encode a successful `ReadVmo` reply: how many bytes landed in the VMO (SH7-d3a).
pub fn encode_read_vmo_ok(count: u32) -> [u8; READ_VMO_REPLY_LEN] {
    let mut b = [0u8; READ_VMO_REPLY_LEN];
    b[0] = VFS_OK;
    b[1..5].copy_from_slice(&count.to_le_bytes());
    b
}

/// Parse the byte count from a `ReadVmo` reply (SH7-d3a).
pub fn parse_read_vmo_reply(resp: &[u8]) -> Result<u32, VfsError> {
    match resp.first() {
        None => Err(VfsError::Empty),
        Some(&VFS_OK) => {
            let b = resp.get(..READ_VMO_REPLY_LEN).ok_or(VfsError::Malformed)?;
            Ok(u32::from_le_bytes(
                b[1..5].try_into().map_err(|_| VfsError::Malformed)?,
            ))
        }
        Some(&status) => Err(VfsError::Status(status)),
    }
}

/// Parse the committed byte count from a `Write` reply.
pub fn parse_write_reply(resp: &[u8]) -> Result<u32, VfsError> {
    match resp.first() {
        None => Err(VfsError::Empty),
        Some(&VFS_OK) => {
            let b = resp.get(..WRITE_REPLY_LEN).ok_or(VfsError::Malformed)?;
            Ok(u32::from_le_bytes(
                b[1..5].try_into().map_err(|_| VfsError::Malformed)?,
            ))
        }
        Some(&status) => Err(VfsError::Status(status)),
    }
}

/// Encode a successful stat reply: kind, synthetic POSIX mode, byte size, and file id.
pub fn encode_stat_ok(kind: u8, mode: u16, size: u64, id: u64) -> [u8; STAT_REPLY_LEN] {
    let mut b = [0u8; STAT_REPLY_LEN];
    b[0] = VFS_OK;
    b[1] = kind;
    b[2..4].copy_from_slice(&mode.to_le_bytes());
    b[4..12].copy_from_slice(&size.to_le_bytes());
    b[12..20].copy_from_slice(&id.to_le_bytes());
    b
}

/// A decoded stat reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatReply {
    pub kind: u8,
    pub mode: u16,
    pub size: u64,
    /// J944_r10_001: the server's stable, nonzero identity for this file on its volume, which
    /// POSIX clients report as `st_ino`. Two paths with the same id name the same file. 0 means
    /// the server did not say (a pre-id reply). — TEAL
    pub id: u64,
}

/// Parse a stat reply; the kind must be one this protocol defines.
pub fn parse_stat_reply(resp: &[u8]) -> Result<StatReply, VfsError> {
    match resp.first() {
        None => Err(VfsError::Empty),
        Some(&VFS_OK) => {
            let b = resp.get(..STAT_REPLY_LEN_V1).ok_or(VfsError::Malformed)?;
            let kind = b[1];
            if kind != STAT_KIND_FILE && kind != STAT_KIND_DIRECTORY {
                return Err(VfsError::Malformed);
            }
            Ok(StatReply {
                kind,
                mode: u16::from_le_bytes([b[2], b[3]]),
                size: u64::from_le_bytes(b[4..12].try_into().map_err(|_| VfsError::Malformed)?),
                id: trailing_id(resp, STAT_REPLY_LEN_V1),
            })
        }
        Some(&status) => Err(VfsError::Status(status)),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn write_vmo_round_trips_as_its_own_op() {
        let request = Request::WriteVmo {
            handle: 9,
            offset: 77,
            len: READ_VMO_MAX,
            vmo_offset: 0x1000,
        };
        let mut buf = [0u8; 64];
        let n = request.encode_into(&mut buf).unwrap();
        assert_eq!((n, buf[0]), (READ_VMO_REQUEST_LEN, OP_WRITE_VMO));
        assert_eq!(Request::decode(&buf[..n]), Some(request));
        let too_big = Request::WriteVmo {
            handle: 9,
            offset: 0,
            len: READ_VMO_MAX + 1,
            vmo_offset: 0,
        };
        assert_eq!(too_big.encode_into(&mut buf), None);
    }

    #[test]
    fn read_vmo_round_trips_and_refuses_oversized_windows() {
        let request = Request::ReadVmo {
            handle: 3,
            offset: 0x1_2345_6789,
            len: READ_VMO_MAX,
            vmo_offset: 0x4000,
        };
        let mut buf = [0u8; 64];
        let n = request.encode_into(&mut buf).unwrap();
        assert_eq!(n, READ_VMO_REQUEST_LEN);
        assert_eq!(Request::decode(&buf[..n]), Some(request));
        assert_eq!(Request::decode(&buf[..n - 1]), None);
        let too_big = Request::ReadVmo {
            handle: 3,
            offset: 0,
            len: READ_VMO_MAX + 1,
            vmo_offset: 0,
        };
        assert_eq!(too_big.encode_into(&mut buf), None);
        buf[13..17].copy_from_slice(&(READ_VMO_MAX + 1).to_le_bytes());
        assert_eq!(Request::decode(&buf[..n]), None);
        assert_eq!(parse_read_vmo_reply(&encode_read_vmo_ok(77)), Ok(77));
        assert_eq!(
            parse_read_vmo_reply(&[VFS_BAD_HANDLE]),
            Err(VfsError::Status(VFS_BAD_HANDLE))
        );
        assert_eq!(parse_read_vmo_reply(&[VFS_OK, 1]), Err(VfsError::Malformed));
    }

    use super::*;

    #[test]
    fn close_request_round_trips() {
        let mut buf = [0u8; CLOSE_REQUEST_LEN];
        let n = Request::Close { handle: 7 }.encode_into(&mut buf).unwrap();
        assert_eq!(n, CLOSE_REQUEST_LEN);
        assert_eq!(buf, [OP_CLOSE, 7, 0, 0, 0]);
        assert!(matches!(
            Request::decode(&buf[..n]),
            Some(Request::Close { handle: 7 })
        ));
        assert!(Request::decode(&[OP_CLOSE, 1, 2]).is_none());
    }

    #[test]
    fn open_request_round_trips() {
        let req = Request::open(b"/EFI/BOOT/BOOTAA64.EFI");
        let mut buf = [0u8; 64];
        let n = req.encode_into(&mut buf).expect("encode");
        assert_eq!(Request::decode(&buf[..n]), Some(req));
    }

    #[test]
    fn read_request_round_trips() {
        let req = Request::read(0x0102_0304, 0x1122_3344_5566_7788, 256);
        let mut buf = [0u8; 64];
        let n = req.encode_into(&mut buf).expect("encode");
        assert_eq!(n, READ_REQUEST_LEN);
        assert_eq!(Request::decode(&buf[..n]), Some(req));
    }

    #[test]
    fn mutation_requests_round_trip() {
        let mut buf = [0u8; WRITE_HEADER_LEN + MAX_WRITE_DATA];
        let open = Request::open_options(b"/NOTES.TXT", OPEN_READ | OPEN_WRITE | OPEN_CREATE);
        let n = open.encode_into(&mut buf).unwrap();
        assert_eq!(Request::decode(&buf[..n]), Some(open));

        let write = Request::write(7, 0x1122, b"cloud");
        let n = write.encode_into(&mut buf).unwrap();
        assert_eq!(Request::decode(&buf[..n]), Some(write));

        let set_len = Request::set_len(7, 0x3344);
        let n = set_len.encode_into(&mut buf).unwrap();
        assert_eq!(Request::decode(&buf[..n]), Some(set_len));

        let flush = Request::flush(7);
        let n = flush.encode_into(&mut buf).unwrap();
        assert_eq!(Request::decode(&buf[..n]), Some(flush));
    }

    #[test]
    fn open_wire_layout_is_le() {
        let path = b"/HELLO.TXT";
        let mut buf = [0u8; 32];
        let n = Request::open(path).encode_into(&mut buf).unwrap();
        assert_eq!(buf[0], OP_OPEN);
        assert_eq!(&buf[1..3], &(path.len() as u16).to_le_bytes());
        assert_eq!(&buf[3..n], path);
    }

    #[test]
    fn read_wire_layout_is_le() {
        let mut buf = [0u8; 32];
        Request::read(0x0a0b_0c0d, 0x0102, 0x0304)
            .encode_into(&mut buf)
            .unwrap();
        assert_eq!(buf[0], OP_READ);
        assert_eq!(&buf[1..5], &0x0a0b_0c0du32.to_le_bytes());
        assert_eq!(&buf[5..13], &0x0102u64.to_le_bytes());
        assert_eq!(&buf[13..17], &0x0304u32.to_le_bytes());
    }

    #[test]
    fn decode_rejects_short_and_unknown_frames() {
        assert_eq!(Request::decode(&[]), None); // no op byte
        assert_eq!(Request::decode(&[0xFF]), None); // unknown op
        assert_eq!(Request::decode(&[OP_READ; READ_REQUEST_LEN - 1]), None); // short read
                                                                             // Open claiming a 4-byte path but only 1 byte present.
        assert_eq!(Request::decode(&[OP_OPEN, 4, 0, b'/']), None);
    }

    #[test]
    fn encode_into_rejects_small_buffer() {
        let mut tiny = [0u8; 2];
        assert_eq!(Request::open(b"/x").encode_into(&mut tiny), None);
        assert_eq!(Request::read(1, 0, 0).encode_into(&mut tiny), None);
        assert_eq!(Request::write(1, 0, b"x").encode_into(&mut tiny), None);
    }

    #[test]
    fn encode_rejects_unknown_open_options_and_oversized_writes() {
        let mut buf = [0u8; WRITE_HEADER_LEN + MAX_WRITE_DATA + 1];
        assert_eq!(
            Request::open_options(b"/x", OPEN_KNOWN | 0x80).encode_into(&mut buf),
            None
        );
        let data = [0u8; MAX_WRITE_DATA + 1];
        assert_eq!(Request::write(1, 0, &data).encode_into(&mut buf), None);
    }

    #[test]
    fn open_path_too_long_is_rejected() {
        let long = [b'a'; MAX_PATH + 1];
        let mut buf = [0u8; MAX_PATH + 8];
        assert_eq!(Request::open(&long).encode_into(&mut buf), None);
    }

    #[test]
    fn open_reply_round_trips() {
        let reply = encode_open_ok(7, 6, 0x0009_0040);
        assert_eq!(reply.len(), OPEN_REPLY_LEN);
        assert_eq!(parse_open_reply(&reply), Ok((7, 6)));
        assert_eq!(parse_open_reply_id(&reply), Ok((7, 6, 0x0009_0040)));
        // A pre-id reply still parses; its id reads as unknown.
        assert_eq!(
            parse_open_reply_id(&reply[..OPEN_REPLY_LEN_V1]),
            Ok((7, 6, 0))
        );
        assert_eq!(
            parse_open_reply_id(&reply[..OPEN_REPLY_LEN_V1 - 1]),
            Err(VfsError::Malformed)
        );
    }

    #[test]
    fn parse_open_reply_surfaces_errors() {
        assert_eq!(parse_open_reply(&[]), Err(VfsError::Empty));
        assert_eq!(
            parse_open_reply(&encode_status(VFS_NOT_FOUND)),
            Err(VfsError::Status(VFS_NOT_FOUND))
        );
        // OK status but a truncated payload.
        assert_eq!(parse_open_reply(&[VFS_OK, 1, 2]), Err(VfsError::Malformed));
    }

    #[test]
    fn read_payload_ok_and_errors() {
        assert_eq!(read_payload(&[VFS_OK, b'e', b's', b'p']), Ok(&b"esp"[..]));
        assert_eq!(read_payload(&[]), Err(VfsError::Empty));
        assert_eq!(
            read_payload(&encode_status(VFS_IS_DIR)),
            Err(VfsError::Status(VFS_IS_DIR))
        );
    }

    #[test]
    fn write_reply_round_trips_and_surfaces_errors() {
        assert_eq!(parse_write_reply(&encode_write_ok(17)), Ok(17));
        assert_eq!(parse_write_reply(&[]), Err(VfsError::Empty));
        assert_eq!(
            parse_write_reply(&encode_status(VFS_NO_SPACE)),
            Err(VfsError::Status(VFS_NO_SPACE))
        );
        assert_eq!(parse_write_reply(&[VFS_OK, 1]), Err(VfsError::Malformed));
    }

    #[test]
    fn read_dir_request_round_trips() {
        let req = Request::ReadDir {
            path: b"/EFI/BOOT",
            start: 14,
        };
        let mut buf = [0u8; 64];
        let n = req.encode_into(&mut buf).expect("encode");
        assert_eq!(n, 7 + 9);
        assert_eq!(Request::decode(&buf[..n]), Some(req));
        let root = Request::ReadDir {
            path: b"/",
            start: 0,
        };
        let n = root.encode_into(&mut buf).expect("encode");
        assert_eq!(Request::decode(&buf[..n]), Some(root));
        assert_eq!(Request::decode(&buf[..6]), None);
    }

    #[test]
    fn a_dir_reply_carries_what_fits_and_reads_back() {
        let mut reply = [0u8; 2 + 2 * (DIR_RECORD_HEADER + 8) + 5];
        let mut writer = DirReplyWriter::new(&mut reply).unwrap();
        assert!(writer.push(true, 0, b"EFI"));
        assert!(writer.push(false, 0x36d, b"LOREM_JP.TXT"));
        // A third record does not fit: nothing is written and the count holds.
        assert!(!writer.push(false, 6, b"HELLO.TXT"));
        assert_eq!(writer.count(), 2);
        let len = writer.finish();
        assert_eq!(len, 2 + (DIR_RECORD_HEADER + 3) + (DIR_RECORD_HEADER + 12));

        let (count, mut records) = parse_dir_reply(&reply[..len]).unwrap();
        assert_eq!(count, 2);
        assert_eq!(
            records.next(),
            Some(DirRecord {
                is_dir: true,
                size: 0,
                name: b"EFI"
            })
        );
        assert_eq!(
            records.next(),
            Some(DirRecord {
                is_dir: false,
                size: 0x36d,
                name: b"LOREM_JP.TXT"
            })
        );
        assert_eq!(records.next(), None);
    }

    #[test]
    fn an_empty_or_failed_dir_reply_is_recognised() {
        let (count, mut records) = parse_dir_reply(&[VFS_OK, 0]).unwrap();
        assert_eq!(count, 0);
        assert_eq!(records.next(), None);
        assert_eq!(
            parse_dir_reply(&[VFS_NOT_DIR]).err(),
            Some(VfsError::Status(VFS_NOT_DIR))
        );
        assert_eq!(parse_dir_reply(&[VFS_OK]).err(), Some(VfsError::Malformed));
        // A count that claims more than the frame holds stops at the frame's end.
        let (_, records) =
            parse_dir_reply(&[VFS_OK, 3, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, b'A']).unwrap();
        assert_eq!(records.count(), 1);
    }

    #[test]
    fn metadata_requests_round_trip() {
        let mut buf = [0u8; 3 + MAX_PATH];
        for req in [
            Request::mkdir(b"/WORK"),
            Request::unlink(b"/WORK/TMP"),
            Request::rmdir(b"/WORK/DONE"),
            Request::stat(b"/WORK/OUT.BIN"),
        ] {
            let n = req.encode_into(&mut buf).unwrap();
            assert_eq!(Request::decode(&buf[..n]), Some(req));
        }
        let lock = Request::lock(0x0102_0304, LOCK_EX);
        let n = lock.encode_into(&mut buf).unwrap();
        assert_eq!(n, LOCK_REQUEST_LEN);
        assert_eq!(Request::decode(&buf[..n]), Some(lock));
        let record = Request::lock(7, LOCK_UN | LOCK_RECORD);
        let n = record.encode_into(&mut buf).unwrap();
        assert_eq!(Request::decode(&buf[..n]), Some(record));
        // The record bit is not an operation, and two operations are none.
        for operation in [0, LOCK_RECORD, LOCK_SH | LOCK_EX, LOCK_EX | 1 << 4] {
            assert_eq!(Request::lock(7, operation).encode_into(&mut buf), None);
            buf[..LOCK_REQUEST_LEN].copy_from_slice(&[OP_LOCK, 7, 0, 0, 0, operation]);
            assert_eq!(Request::decode(&buf[..LOCK_REQUEST_LEN]), None);
        }
        let chmod = Request::chmod(b"/WORK/OUT.BIN", 0o640);
        let n = chmod.encode_into(&mut buf).unwrap();
        assert_eq!(Request::decode(&buf[..n]), Some(chmod));
    }

    #[test]
    fn two_path_requests_round_trip() {
        let mut buf = [0u8; 5 + 2 * MAX_PATH];
        let rename = Request::rename(b"/A/OLD.TXT", b"/A/NEW.TXT");
        let n = rename.encode_into(&mut buf).unwrap();
        assert_eq!(Request::decode(&buf[..n]), Some(rename));
        let link = Request::link(b"/A/NEW.TXT", b"/B/ALIAS.TXT");
        let n = link.encode_into(&mut buf).unwrap();
        assert_eq!(Request::decode(&buf[..n]), Some(link));
        // Both paths at the maximum still fit one frame.
        let long_a = [b'a'; MAX_PATH];
        let long_b = [b'b'; MAX_PATH];
        let big = Request::rename(&long_a, &long_b);
        let n = big.encode_into(&mut buf).unwrap();
        assert_eq!(n, 5 + 2 * MAX_PATH);
        assert_eq!(Request::decode(&buf[..n]), Some(big));
    }

    #[test]
    fn overlong_paths_are_rejected() {
        let long = [b'x'; MAX_PATH + 1];
        let mut buf = [0u8; 3 + MAX_PATH + 1];
        assert_eq!(Request::mkdir(&long).encode_into(&mut buf), None);
        assert_eq!(Request::chmod(&long, 0o755).encode_into(&mut buf), None);
        assert_eq!(Request::rename(&long, b"/T").encode_into(&mut buf), None);
        // A decoded frame whose declared length exceeds MAX_PATH is refused
        // (the header alone decides; the appended bytes exercise the truncation path).
        let mut frame = [0u8; 3 + MAX_PATH + 1];
        frame[0] = OP_MKDIR;
        frame[1..3].copy_from_slice(&((MAX_PATH + 1) as u16).to_le_bytes());
        frame[3..].copy_from_slice(&long);
        assert_eq!(Request::decode(&frame), None);
    }

    #[test]
    fn lock_operations_are_validated() {
        let mut buf = [0u8; LOCK_REQUEST_LEN];
        assert_eq!(Request::lock(1, 0).encode_into(&mut buf), None);
        assert_eq!(
            Request::lock(1, LOCK_SH | LOCK_EX).encode_into(&mut buf),
            None
        );
        assert_eq!(
            Request::lock(1, LOCK_EX | LOCK_UN).encode_into(&mut buf),
            None
        );
        assert_eq!(Request::lock(1, 0x80).encode_into(&mut buf), None);
        assert_eq!(Request::decode(&[OP_LOCK, 1, 0, 0, 0, 0]), None);
        assert_eq!(Request::decode(&[OP_LOCK, 1, 0, 0, 0, 0x08]), None);
    }

    #[test]
    fn stat_reply_round_trips_and_rejects_malformed() {
        let ok = encode_stat_ok(STAT_KIND_DIRECTORY, 0o755, 0, 1);
        assert_eq!(
            parse_stat_reply(&ok),
            Ok(StatReply {
                kind: STAT_KIND_DIRECTORY,
                mode: 0o755,
                size: 0,
                id: 1,
            })
        );
        let file = encode_stat_ok(STAT_KIND_FILE, 0o644, 4096, 0x0009_0040);
        assert_eq!(
            parse_stat_reply(&file),
            Ok(StatReply {
                kind: STAT_KIND_FILE,
                mode: 0o644,
                size: 4096,
                id: 0x0009_0040,
            })
        );
        // A pre-id reply still parses; its id reads as unknown.
        assert_eq!(
            parse_stat_reply(&file[..STAT_REPLY_LEN_V1]).map(|stat| stat.id),
            Ok(0)
        );
        assert_eq!(parse_stat_reply(&[]), Err(VfsError::Empty));
        assert_eq!(parse_stat_reply(&[VFS_OK]), Err(VfsError::Malformed));
        let mut bad_kind = ok;
        bad_kind[1] = 7;
        assert_eq!(parse_stat_reply(&bad_kind), Err(VfsError::Malformed));
        assert_eq!(
            parse_stat_reply(&[VFS_NOT_FOUND]),
            Err(VfsError::Status(VFS_NOT_FOUND))
        );
    }

    #[test]
    fn new_statuses_are_distinct() {
        let old = [
            VFS_OK,
            VFS_NOT_FOUND,
            VFS_BAD_HANDLE,
            VFS_IS_DIR,
            VFS_BAD_REQUEST,
            VFS_NO_SPACE,
            VFS_ACCESS_DENIED,
            VFS_IO_ERROR,
            VFS_NOT_DIR,
        ];
        for (i, a) in old.iter().enumerate() {
            for b in &old[i + 1..] {
                assert_ne!(a, b);
            }
        }
        for status in [
            VFS_EXISTS,
            VFS_NOT_EMPTY,
            VFS_WOULD_BLOCK,
            VFS_NOT_SUPPORTED,
        ] {
            assert!(!old.contains(&status));
        }
    }
}
