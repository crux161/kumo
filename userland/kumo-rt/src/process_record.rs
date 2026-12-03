//J975_r42_001
//! The existing native process-record wire format. No OS syscall, heap or libc dependency.
use super::path::{normalize_path, CWD_CAPACITY};

pub const STARTUP_TAG_PROC: u8 = b'p';
pub const PROCESS_RECORD_BYTES: usize = 8 + CWD_CAPACITY + 16;
pub const INVALID_RECORD: isize = -4;

/// Initial signal bits from the launch record. The signal adapter applies its policy
/// (including SIGKILL/SIGSTOP filtering); these are not a bare signal-delivery engine.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InitialSignals {
    pub mask: u64,
    pub ignored: u64,
}

pub struct ProcessRecord<'a> {
    pub parent: u64,
    pub cwd: &'a [u8],
    pub signals: InitialSignals,
}

pub fn decode_process_record(wire: &[u8]) -> Option<ProcessRecord<'_>> {
    if wire.len() != PROCESS_RECORD_BYTES {
        return None;
    }
    let path = &wire[8..8 + CWD_CAPACITY];
    let len = path
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(path.len());
    let cwd = &path[..len];
    if cwd.first() != Some(&b'/') {
        return None;
    }
    Some(ProcessRecord {
        parent: u64::from_le_bytes(wire[..8].try_into().ok()?),
        cwd,
        signals: InitialSignals {
            mask: u64::from_le_bytes(wire[8 + CWD_CAPACITY..16 + CWD_CAPACITY].try_into().ok()?),
            ignored: u64::from_le_bytes(wire[16 + CWD_CAPACITY..].try_into().ok()?),
        },
    })
}

/// Emit the unchanged little-endian, fixed-width record. On failure out is untouched.
pub fn encode_process_record(
    parent: u64,
    cwd: &[u8],
    signals: InitialSignals,
    out: &mut [u8; PROCESS_RECORD_BYTES],
) -> Option<()> {
    if cwd.first() != Some(&b'/') || cwd.contains(&0) {
        return None;
    }
    let mut path = [0; CWD_CAPACITY];
    let len = normalize_path(b"/", cwd, &mut path)?;
    out.fill(0);
    out[..8].copy_from_slice(&parent.to_le_bytes());
    out[8..8 + len].copy_from_slice(&path[..len]);
    out[8 + CWD_CAPACITY..16 + CWD_CAPACITY].copy_from_slice(&signals.mask.to_le_bytes());
    out[16 + CWD_CAPACITY..].copy_from_slice(&signals.ignored.to_le_bytes());
    Some(())
}

/// Consume a record source: two bounded reads (256 + 23), then exactly one close,
/// including read failure. Callbacks must not panic; validation happens after close.
pub fn take_process_record<T: Copy>(
    handle: T,
    mut read: impl FnMut(T, u64, &mut [u8]) -> bool,
    close: impl FnOnce(T),
) -> Option<[u8; PROCESS_RECORD_BYTES]> {
    let mut wire = [0; PROCESS_RECORD_BYTES];
    let mut offset = 0;
    let mut complete = true;
    for chunk in wire.chunks_mut(256) {
        if !read(handle, offset, chunk) {
            complete = false;
            break;
        }
        offset += chunk.len() as u64;
    }
    close(handle);
    complete.then_some(wire)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::cell::RefCell;
    use std::vec::Vec;

    #[test]
    fn legacy_wire_offsets_and_maximum_unterminated_cwd_are_preserved() {
        let mut legacy = [0; PROCESS_RECORD_BYTES];
        legacy[..8].copy_from_slice(&123_u64.to_le_bytes());
        legacy[8..263].fill(b'x');
        legacy[8] = b'/';
        legacy[263..271].copy_from_slice(&0x1234_u64.to_le_bytes());
        legacy[271..279].copy_from_slice(&0x5678_u64.to_le_bytes());
        let decoded = decode_process_record(&legacy).unwrap();
        assert_eq!(decoded.parent, 123);
        assert_eq!(decoded.cwd.len(), 255);
        assert_eq!(
            decoded.signals,
            InitialSignals {
                mask: 0x1234,
                ignored: 0x5678
            }
        );
        let mut encoded = [b'!'; PROCESS_RECORD_BYTES];
        encode_process_record(decoded.parent, decoded.cwd, decoded.signals, &mut encoded).unwrap();
        assert_eq!(encoded, legacy);
    }

    #[test]
    fn malformed_lengths_and_paths_are_refused_without_output_mutation() {
        let mut wire = [0; PROCESS_RECORD_BYTES];
        encode_process_record(
            4,
            b"/ok",
            InitialSignals {
                mask: 9,
                ignored: 19,
            },
            &mut wire,
        )
        .unwrap();
        for len in 0..PROCESS_RECORD_BYTES {
            assert!(decode_process_record(&wire[..len]).is_none());
        }
        assert!(decode_process_record(&[0; PROCESS_RECORD_BYTES + 1]).is_none());
        let mut long = [b'x'; 256];
        long[0] = b'/';
        for bad in [&b"relative"[..], b"", b"/bad\0tail", &long] {
            let kept = wire;
            assert_eq!(
                encode_process_record(
                    99,
                    bad,
                    InitialSignals {
                        mask: 0,
                        ignored: 0
                    },
                    &mut wire
                ),
                None
            );
            assert_eq!(wire, kept);
        }
        wire[8] = 0;
        assert!(decode_process_record(&wire).is_none());
        wire[8] = b'x';
        assert!(decode_process_record(&wire).is_none());
    }

    #[test]
    fn read_failures_close_once_and_never_return_partial_wire() {
        for failing_read in [0, 1, 2] {
            let events = RefCell::new(Vec::new());
            let mut index = 0;
            let wire = take_process_record(
                7,
                |handle, offset, out| {
                    assert_eq!(handle, 7);
                    events.borrow_mut().push((offset, out.len()));
                    let success = index != failing_read;
                    index += 1;
                    out.fill(42);
                    success
                },
                |handle| {
                    assert_eq!(handle, 7);
                    events.borrow_mut().push((u64::MAX, 0));
                },
            );
            assert_eq!(wire.is_some(), failing_read == 2);
            let events = events.borrow();
            assert_eq!(events[0], (0, 256));
            if failing_read != 0 {
                assert_eq!(events[1], (256, 23));
            }
            assert_eq!(events.last(), Some(&(u64::MAX, 0)));
            assert_eq!(events.iter().filter(|e| e.0 == u64::MAX).count(), 1);
        }
    }
}
