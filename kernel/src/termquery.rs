//J978_r44_001
//! Terminal status queries on a console with two glasses.
//!
//! A program asks its terminal where the cursor is (`ESC[6n`), whether it is well (`ESC[5n`),
//! or what it is (`ESC[c`), and the terminal answers on the input stream. On Linux exactly one
//! terminal sits on a tty, so exactly one answer comes back. KUMO mirrors one console to two
//! glasses: drv-fb's terminal on the display and whatever terminal is on the serial line. If
//! both answered, the program would read the second answer as typed text — the `[24;1R` that
//! landed in brush's command line.
//!
//! So KUMO does what a terminal multiplexer does: the display terminal, which keeps the grid
//! the program actually draws on, answers, and the queries are taken out of the serial copy so
//! the serial terminal never sees a question to answer. While the kernel itself paints the
//! display (no drv-fb), nothing answers locally and the serial copy keeps the queries, so a
//! serial terminal answers as before. — TEAL

/// The queries a VT answers on the input stream. Longest first is not needed: none is a
/// prefix of another.
const QUERIES: [&[u8]; 4] = [b"\x1b[6n", b"\x1b[5n", b"\x1b[c", b"\x1b[0c"];
const ESC: u8 = 0x1b;

/// Streaming filter that removes [`QUERIES`] from console output. A query split across writes
/// is held until it either completes (dropped) or proves to be something else (released
/// unchanged), so every other byte passes in order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueryStrip {
    held: [u8; 3],
    len: u8,
}

impl QueryStrip {
    pub const fn new() -> Self {
        Self {
            held: [0; 3],
            len: 0,
        }
    }

    /// Bytes held back as a possible query, waiting for the next write.
    pub fn held(&self) -> &[u8] {
        &self.held[..self.len as usize]
    }

    /// Pack into one word, so a single atomic carries the filter between console writes.
    pub const fn pack(self) -> u32 {
        (self.len as u32) << 24
            | (self.held[0] as u32) << 16
            | (self.held[1] as u32) << 8
            | self.held[2] as u32
    }

    pub const fn unpack(word: u32) -> Self {
        let len = (word >> 24) as u8;
        Self {
            held: [(word >> 16) as u8, (word >> 8) as u8, word as u8],
            len: if len > 3 { 0 } else { len },
        }
    }

    /// Filter `input`, handing every byte that is not part of a query to `emit`, in order.
    /// `emit` is never called with an empty slice.
    pub fn feed(&mut self, input: &[u8], mut emit: impl FnMut(&[u8])) {
        let mut out = |bytes: &[u8]| {
            if !bytes.is_empty() {
                emit(bytes)
            }
        };
        let mut start = 0;
        for (i, &b) in input.iter().enumerate() {
            if self.len == 0 {
                if b == ESC {
                    out(&input[start..i]);
                    self.held[0] = ESC;
                    self.len = 1;
                    start = i + 1;
                }
                continue;
            }
            start = i + 1;
            let mut candidate = [0u8; 4];
            let held = self.len as usize;
            candidate[..held].copy_from_slice(&self.held[..held]);
            candidate[held] = b;
            let candidate = &candidate[..held + 1];
            if QUERIES.contains(&candidate) {
                self.len = 0;
            } else if QUERIES.iter().any(|q| q.starts_with(candidate)) {
                self.held[held] = b;
                self.len += 1;
            } else if b == ESC {
                // Not a query, but the new ESC may start one.
                out(&self.held[..held]);
                self.held[0] = ESC;
                self.len = 1;
            } else {
                out(candidate);
                self.len = 0;
            }
        }
        if self.len == 0 {
            out(&input[start..]);
        }
    }

    /// Release whatever is held, unchanged: the stream is changing hands (the kernel takes the
    /// display back) and no query will complete.
    pub fn flush(&mut self, mut emit: impl FnMut(&[u8])) {
        if self.len != 0 {
            emit(&self.held[..self.len as usize]);
        }
        self.len = 0;
    }
}

#[cfg(test)]
mod tests {
    extern crate alloc;
    use super::*;
    use alloc::vec::Vec;

    fn run(chunks: &[&[u8]]) -> (Vec<u8>, QueryStrip) {
        let mut strip = QueryStrip::new();
        let mut out = Vec::new();
        for chunk in chunks {
            strip.feed(chunk, |b| out.extend_from_slice(b));
            // The kernel keeps the filter in an atomic between writes.
            strip = QueryStrip::unpack(strip.pack());
        }
        (out, strip)
    }

    #[test]
    fn brushs_prompt_loses_its_queries_and_keeps_everything_else() {
        let prompt: &[u8] =
            b"\x1b[?2004h\x1b[6n\x1b[?25lbrush-0.6# \x1b[0K\x1b[?25h\x1b[c\x1b[5n\x1b[0c";
        let expected: &[u8] = b"\x1b[?2004h\x1b[?25lbrush-0.6# \x1b[0K\x1b[?25h";
        let (out, strip) = run(&[prompt]);
        assert_eq!(out, expected);
        assert_eq!(strip.held(), b"");
        for split in 0..=prompt.len() {
            let (out, _) = run(&[&prompt[..split], &prompt[split..]]);
            assert_eq!(out, expected, "split at {split}");
        }
        let bytes: Vec<&[u8]> = prompt.chunks(1).collect();
        assert_eq!(run(&bytes).0, expected, "one byte per write");
    }

    #[test]
    fn near_misses_pass_unchanged() {
        for text in [
            &b"\x1b[6m"[..],
            b"\x1b[66n",
            b"\x1b[0K",
            b"\x1b\x1b[2J",
            b"\x1b[",
            b"plain text",
            b"\x1b[1c",
            b"\x1b]0;title\x07",
        ] {
            let (mut out, mut strip) = run(&[text]);
            strip.flush(|b| out.extend_from_slice(b));
            assert_eq!(out, text, "{text:?}");
        }
    }

    #[test]
    fn a_query_after_a_doubled_escape_is_still_removed() {
        assert_eq!(run(&[b"a\x1b\x1b[6nb"]).0, b"a\x1bb");
    }

    #[test]
    fn a_held_prefix_waits_for_the_next_write_then_flushes_on_handoff() {
        let (out, mut strip) = run(&[b"x\x1b["]);
        assert_eq!(out, b"x");
        assert_eq!(strip.held(), b"\x1b[");
        let mut tail = Vec::new();
        strip.flush(|b| tail.extend_from_slice(b));
        assert_eq!(tail, b"\x1b[");
        assert_eq!(strip.held(), b"");
    }

    #[test]
    fn a_garbage_word_unpacks_to_an_empty_filter() {
        assert_eq!(QueryStrip::unpack(0xff00_0000), QueryStrip::new());
    }
}
