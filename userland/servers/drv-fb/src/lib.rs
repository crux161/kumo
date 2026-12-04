#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]
//j692
//j695
//j700
//j702
//j711
//j711
//j911
//J978_r44_001

//! `drv-fb` rendering core — a pure, host-tested UTF-8 console over a 32-bpp
//! linear framebuffer. ASCII and box drawing occupy one cell (`GLYPH_W` x `GLYPH_H`);
//! CJK occupies a 16x16 bitmap scaled through area coverage into a double-width cell.
//!
//! Per `PLAN §9` (server logic is arch-neutral and host-testable before it ever runs
//! on metal) the load-bearing content lives here, not in the bin: a [`Console`] that
//! turns console-channel bytes into pixels, exercised by `cargo test -p drv-fb` against
//! an in-memory buffer. The thin `kumo-rt` bootstrap (mapping the framebuffer VMO,
//! pumping the channel) is the only part that needs the image pipeline.
//!
//! The glyph blitter is the Stage-A kernel console's (`kumo-hal-aarch64`), ported to
//! userspace. The framebuffer driver — not the kernel — now owns the glass (`DESIGN/007`,
//! the Redox posture of `PLAN_IV`).

pub mod dtb_topology;
mod font;
pub use font::Coverage;
pub mod probe_va;
pub mod rk3588;
pub mod rk3588_clock;
pub mod rk3588_hdmi;
pub mod rk3588_latch;
pub mod rk3588_mode;
pub mod rk3588_phy_image;
pub mod rk3588_relock;
pub mod rk3588_scanout;
pub mod rk3588_shared;
pub mod rk3588_vblank;

/// Glyph cell dimensions, shared with the layout crate so the band, the winsize and the
/// console pixels cannot drift apart.
pub const GLYPH_W: usize = kumo_graphics::CONSOLE_CELL_W as usize;
pub const GLYPH_H: usize = kumo_graphics::CONSOLE_CELL_H as usize;

/// PLAN/016 C0: crisp off-white on black. R, G and B are equal, so this single constant
/// is the same pixel under both RGB888x and BGR888x — the renderer never needs to know
/// the framebuffer's channel order (identical reasoning to the Stage-A console).
pub const FG: u32 = 0x00ee_eeee;
pub const BG: u32 = 0x0000_0000;

/// Byte order of the three color channels in one little-endian framebuffer pixel.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PixelOrder {
    Rgb,
    Bgr,
}

impl PixelOrder {
    pub const fn pixel(self, red: u8, green: u8, blue: u8) -> u32 {
        match self {
            Self::Rgb => red as u32 | (green as u32) << 8 | (blue as u32) << 16,
            Self::Bgr => blue as u32 | (green as u32) << 8 | (red as u32) << 16,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ParseState {
    Ground,
    Escape,
    Csi,
}

const ESCAPE: u8 = 0x1b;
const CSI_PARAM_LIMIT: usize = 4;
const CSI_BYTE_LIMIT: u8 = 32;

#[derive(Default)]
struct Utf8Decoder {
    value: u32,
    minimum: u32,
    remaining: u8,
}

/// Clean one cache line containing `addr` to the point of coherency. The display
/// controller scans the framebuffer from RAM; on metal, CPU pixel writes can sit in the
/// D-cache where the scanout never sees them (a blank screen even though the driver is
/// running). No-op on the host; harmless on QEMU and on WC/Device buffers.
/// j911: every cache clean and barrier in this file is arm64-only. On x86 the CPU's caches
/// snoop and user framebuffer mappings are uncached or write-combining, so the host no-ops
/// (`clean_pixels` below) serve x86 too.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
#[inline]
unsafe fn fb_clean_line(addr: usize) {
    unsafe {
        core::arch::asm!("dc cvac, {a}", a = in(reg) addr, options(nostack, preserves_flags))
    };
}

/// Blit one glyph into a 32-bpp framebuffer. Bounds-checked against `len_px`, so a bad
/// geometry truncates instead of scribbling past the buffer.
///
/// # Safety
/// `base` must point at `len_px` writable `u32` pixels.
unsafe fn blit_glyph(
    (base, shadow): (*mut u32, *mut u32),
    len_px: usize,
    stride: usize,
    position: (usize, usize),
    glyph: &font::Glyph,
    width: usize,
    colors: (u32, u32),
) {
    let (x_px, y_px) = position;
    let (fg, bg) = colors;
    for (ry, &bits) in glyph.rows.iter().enumerate() {
        let py = y_px + ry;
        let row_start = py.wrapping_mul(stride).wrapping_add(x_px);
        for rx in 0..width {
            // Rows are 16 bits; a wide glyph's 20-px span stays blank past bit 15.
            // — TIMBERDOODLE
            let on = rx < 16 && (bits >> (15 - rx)) & 1 != 0;
            let idx = row_start.wrapping_add(rx);
            if idx < len_px {
                let color = if on { fg } else { bg };
                unsafe {
                    shadow.add(idx).write(color);
                    base.add(idx).write_volatile(color);
                }
            }
        }
        // Clean both endpoints, including a wide glyph's second cache line. — KESTREL
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        if row_start < len_px {
            unsafe {
                fb_clean_line(base.add(row_start) as usize);
                let row_end = row_start + width - 1;
                if row_end < len_px {
                    fb_clean_line(base.add(row_end) as usize);
                }
            }
        }
    }
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    unsafe {
        core::arch::asm!("dsb ish", options(nostack, preserves_flags));
    }
}

/// Blend one face glyph's coverage into a console cell. Every pixel of the cell gets a
/// colour computed only from `(foreground, background, coverage)` — never a read of the
/// glass — so erase, scroll and repaint stay idempotent (DESIGN/024). The blend endpoints
/// are exact: coverage 0 is the background and 255 the foreground.
///
/// # Safety
/// `base` must point at `len_px` writable `u32` pixels.
unsafe fn blit_face_cell(
    (base, shadow): (*mut u32, *mut u32),
    len_px: usize,
    stride: usize,
    position: (usize, usize),
    coverage: &font::Coverage,
    colors: (u32, u32),
) {
    let (x_px, y_px) = position;
    let (fg, bg) = colors;
    for (ry, row) in coverage.iter().enumerate() {
        let py = y_px + ry;
        let row_start = py.wrapping_mul(stride).wrapping_add(x_px);
        for (rx, value) in row.iter().enumerate() {
            let idx = row_start.wrapping_add(rx);
            if idx < len_px {
                let color = blend_coverage(bg, fg, *value);
                unsafe {
                    shadow.add(idx).write(color);
                    base.add(idx).write_volatile(color);
                }
            }
        }
        // Clean both endpoints of the row, as the bit blitter does. — TIMBERDOODLE
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        if row_start < len_px {
            unsafe {
                fb_clean_line(base.add(row_start) as usize);
                let row_end = row_start + GLYPH_W - 1;
                if row_end < len_px {
                    fb_clean_line(base.add(row_end) as usize);
                }
            }
        }
    }
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    unsafe {
        core::arch::asm!("dsb ish", options(nostack, preserves_flags));
    }
}

/// The area coverage of one wide-cell pixel: the 16x16 bitmap source scales into the
/// 2*GLYPH_W x GLYPH_H double cell at 5:4, so each output pixel is the exact integer area
/// overlap of its 4x4 subpixel box with the inked source bits, rounded to 8 bits
/// `(ink * 255 + 8) / 16` with exact 0 and 255 endpoints. — TIMBERDOODLE
fn wide_pixel_coverage(rows: &[u16; GLYPH_H], x: usize, y: usize) -> u8 {
    let (sx0, sx1) = (x * 4, x * 4 + 4);
    let (sy0, sy1) = (y * 4, y * 4 + 4);
    let mut ink = 0u32;
    for source_x in sx0 / 5..=(sx1 - 1) / 5 {
        let overlap_x = (5 * source_x + 5).min(sx1) - (5 * source_x).max(sx0);
        for source_y in sy0 / 5..=(sy1 - 1) / 5 {
            if rows[source_y] & (0x8000 >> source_x) != 0 {
                let overlap_y = (5 * source_y + 5).min(sy1) - (5 * source_y).max(sy0);
                ink += (overlap_x * overlap_y) as u32;
            }
        }
    }
    ((ink * 255 + 8) / 16) as u8
}

/// Blend one wide glyph's bitmap into a console double cell: the 16x16 source is
/// area-resampled to the 2*GLYPH_W x GLYPH_H span (PLAN/016 C4-c), so CJK fills its cell
/// and gains the face's greyscale edges while every pixel stays determined by
/// `(foreground, background, coverage)` alone (DESIGN/024). — TIMBERDOODLE
///
/// # Safety
/// `base` must point at `len_px` writable `u32` pixels.
unsafe fn blit_wide_glyph(
    (base, shadow): (*mut u32, *mut u32),
    len_px: usize,
    stride: usize,
    position: (usize, usize),
    rows: &[u16; GLYPH_H],
    width: usize,
    colors: (u32, u32),
) {
    let (x_px, y_px) = position;
    let (fg, bg) = colors;
    for ry in 0..GLYPH_H {
        let py = y_px + ry;
        let row_start = py.wrapping_mul(stride).wrapping_add(x_px);
        for rx in 0..width {
            let idx = row_start.wrapping_add(rx);
            if idx < len_px {
                let color = blend_coverage(bg, fg, wide_pixel_coverage(rows, rx, ry));
                unsafe {
                    shadow.add(idx).write(color);
                    base.add(idx).write_volatile(color);
                }
            }
        }
        // Clean both endpoints of the row, as the narrow blitters do. — TIMBERDOODLE
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        if row_start < len_px {
            unsafe {
                fb_clean_line(base.add(row_start) as usize);
                let row_end = row_start + width - 1;
                if row_end < len_px {
                    fb_clean_line(base.add(row_end) as usize);
                }
            }
        }
    }
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    unsafe {
        core::arch::asm!("dsb ish", options(nostack, preserves_flags));
    }
}

/// A `GLYPH_W` x `GLYPH_H` text grid over a 32-bpp linear framebuffer. Holds cursor/parser
/// state; the
/// pixels live in the caller's framebuffer mapping. Recoverable by construction — the
/// console grid is derivable, never critical private RAM (`DESIGN/002`).
pub struct Console {
    base: *mut u32,
    glass: *mut u32,
    /// A copy of every pixel in ordinary cached memory, which every draw writes beside `base`
    /// and every read uses instead (J554). The glass is mapped non-cacheable, and a read there
    /// is a full memory round trip per pixel: scrolling a 1600x900 screen by reading it back
    /// took about 165 ms a line on the opi5. Equal to `base` when no shadow was given.
    shadow: *mut u32,
    len_px: usize,
    stride: usize,
    cols: usize,
    rows: usize,
    col: usize,
    row: usize,
    pixel_order: PixelOrder,
    foreground: u32,
    background: u32,
    reverse: bool,
    parse_state: ParseState,
    utf8: Utf8Decoder,
    csi_params: [u16; CSI_PARAM_LIMIT],
    csi_param_count: usize,
    csi_value: u16,
    csi_has_value: bool,
    csi_private: bool,
    csi_overflow: bool,
    csi_bytes: u8,
    cursor_visible: bool,
    cursor_drawn: bool,
    /// Cells touched since the last [`Console::take_damage`]: `(col0, row0, col1, row1)`
    /// half-open and clamped to the grid. — TIMBERDOODLE
    dirty: Option<(usize, usize, usize, usize)>,
    /// PLAN/016 C4: the process-wide coverage atlas; glyphs in it skip per-draw
    /// rasterization. Storage lives with the caller, never this struct. — TIMBERDOODLE
    atlas: Option<&'static [Coverage]>,
    /// The cursor saved by `ESC 7` / `CSI s`, as `(col, row)`.
    saved_cursor: (usize, usize),
    /// Answers to status queries (DSR/DA) waiting for the owner; see [`Console::take_reply`].
    reply: [u8; 32],
    reply_len: usize,
}

impl Console {
    /// Build a console over `width_px` x `height_px` pixels at `stride` pixels per
    /// scanline (0 ⇒ `width_px`), clearing the screen to [`BG`].
    ///
    /// # Safety
    /// `base` must point at a writable framebuffer of at least `stride * height_px`
    /// `u32` pixels and outlive the `Console`.
    pub unsafe fn new(base: *mut u32, width_px: usize, height_px: usize, stride: usize) -> Console {
        unsafe { Self::new_with_pixel_order(base, width_px, height_px, stride, PixelOrder::Bgr) }
    }

    /// Build a console with the framebuffer's declared channel byte order.
    ///
    /// # Safety
    /// `base` must point at a writable framebuffer of at least `stride * height_px`
    /// `u32` pixels and outlive the `Console`.
    pub unsafe fn new_with_pixel_order(
        base: *mut u32,
        width_px: usize,
        height_px: usize,
        stride: usize,
        pixel_order: PixelOrder,
    ) -> Console {
        unsafe { Self::new_shadowed(base, base, width_px, height_px, stride, pixel_order) }
    }

    /// Build a console that draws to `base` and keeps a copy of every pixel at `shadow`, so
    /// scrolling and the cursor never read the framebuffer back (J554).
    ///
    /// # Safety
    /// `base` and `shadow` must each point at a writable buffer of at least
    /// `stride * height_px` `u32` pixels, outlive the `Console`, and either be the same buffer
    /// or not overlap.
    pub unsafe fn new_shadowed(
        base: *mut u32,
        shadow: *mut u32,
        width_px: usize,
        height_px: usize,
        stride: usize,
        pixel_order: PixelOrder,
    ) -> Console {
        unsafe {
            Self::new_shadowed_inner(base, shadow, width_px, height_px, stride, pixel_order, true)
        }
    }

    /// Build a console over an existing picture without clearing it. The incremental log
    /// view rewrites only the rows that changed, so its surface must survive construction.
    /// — TIMBERDOODLE
    ///
    /// # Safety
    /// `base` must point at a writable framebuffer of at least `stride * height_px`
    /// `u32` pixels and outlive the `Console`.
    pub unsafe fn new_preserving(
        base: *mut u32,
        width_px: usize,
        height_px: usize,
        stride: usize,
    ) -> Console {
        unsafe {
            Self::new_shadowed_inner(
                base,
                base,
                width_px,
                height_px,
                stride,
                PixelOrder::Bgr,
                false,
            )
        }
    }

    unsafe fn new_shadowed_inner(
        base: *mut u32,
        shadow: *mut u32,
        width_px: usize,
        height_px: usize,
        stride: usize,
        pixel_order: PixelOrder,
        clear: bool,
    ) -> Console {
        let stride = if stride == 0 { width_px } else { stride };
        let mut con = Console {
            base,
            glass: base,
            shadow,
            len_px: stride.saturating_mul(height_px),
            stride,
            cols: width_px / GLYPH_W,
            rows: height_px / GLYPH_H,
            col: 0,
            row: 0,
            pixel_order,
            foreground: FG,
            background: BG,
            reverse: false,
            parse_state: ParseState::Ground,
            utf8: Utf8Decoder::default(),
            csi_params: [0; CSI_PARAM_LIMIT],
            csi_param_count: 0,
            csi_value: 0,
            csi_has_value: false,
            csi_private: false,
            csi_overflow: false,
            csi_bytes: 0,
            cursor_visible: false,
            cursor_drawn: false,
            dirty: None,
            atlas: None,
            saved_cursor: (0, 0),
            reply: [0; 32],
            reply_len: 0,
        };
        if clear {
            con.clear();
        }
        con
    }

    /// Briefly render only into the cached shadow while measuring vblank. Every
    /// parser/cursor/scroll operation still runs; the old glass stays valid. Leaving
    /// the window copies the final shadow once. No-shadow consoles decline deferral.
    /// The caller must bound the window and restore output afterward. — KESTREL
    pub fn defer_output(&mut self, defer: bool) -> bool {
        if defer {
            if self.is_renderable() && self.shadow != self.glass {
                self.base = self.shadow;
            }
        } else if self.base != self.glass {
            self.base = self.glass;
            unsafe {
                self.flush_shadow(self.len_px);
            }
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            unsafe {
                for i in (0..self.len_px).step_by(16) {
                    fb_clean_line(self.base.add(i) as usize);
                }
                core::arch::asm!("dsb ish", options(nostack, preserves_flags));
            }
        }
        self.output_deferred()
    }
    pub fn output_deferred(&self) -> bool {
        self.base != self.glass
    }

    /// True when this console can actually paint: a non-null base over a non-empty extent
    /// with a usable text grid. A console that fails this must never touch `base` — every
    /// write path (`clear`, `write_byte`) bails early, so a null/implausible framebuffer
    /// (e.g. garbage BootInfo geometry, see the `is_plausible` doctrine) raises no fault and
    /// leaves the HAL console live (DESIGN/002: never hold critical state you cannot paint).
    fn is_renderable(&self) -> bool {
        !self.base.is_null() && self.len_px > 0 && self.cols > 0 && self.rows > 0
    }

    /// Fill the whole framebuffer with [`BG`].
    pub fn clear(&mut self) {
        if !self.is_renderable() {
            return;
        }
        self.fill_display(BG);
        self.col = 0;
        self.row = 0;
        self.foreground = FG;
        self.background = BG;
        self.reverse = false;
        self.reset_parser();
        self.utf8 = Utf8Decoder::default();
        self.cursor_visible = false;
        self.cursor_drawn = false;
    }

    // Full-display erase includes scanlines outside the last complete text row
    // (900px is 56 rows plus four pixels), without changing terminal state. — KESTREL
    fn fill_display(&mut self, color: u32) {
        for idx in 0..self.len_px {
            unsafe { self.put(idx, color) };
        }
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        unsafe {
            let mut j = 0;
            while j < self.len_px {
                fb_clean_line(self.base.add(j) as usize);
                j += 16; // 64-byte cache line / 4-byte pixel
            }
            core::arch::asm!("dsb ish", options(nostack, preserves_flags));
        }
    }

    /// Feed one byte through the persistent terminal parser. UTF-8 and CSI sequences
    /// may span separate calls, matching arbitrarily split console-channel reads.
    pub fn write_byte(&mut self, b: u8) {
        if !self.is_renderable() {
            return;
        }

        self.remove_cursor();
        self.consume_byte(b);
        if self.cursor_visible && self.parse_state == ParseState::Ground && self.utf8.remaining == 0
        {
            self.draw_cursor();
        }
    }

    fn consume_byte(&mut self, b: u8) {
        match self.parse_state {
            ParseState::Ground => self.consume_utf8(b),
            ParseState::Escape => match b {
                b'[' => self.begin_csi(),
                ESCAPE => {}
                b'7' => {
                    self.saved_cursor = (self.col, self.row);
                    self.reset_parser();
                }
                b'8' => {
                    self.restore_cursor();
                    self.reset_parser();
                }
                _ => self.reset_parser(),
            },
            ParseState::Csi => self.consume_csi(b),
        }
    }

    fn consume_utf8(&mut self, b: u8) {
        if self.utf8.remaining != 0 {
            if b & 0xc0 == 0x80 {
                self.utf8.value = (self.utf8.value << 6) | u32::from(b & 0x3f);
                self.utf8.remaining -= 1;
                if self.utf8.remaining == 0 {
                    let scalar = self.utf8.value;
                    let valid = scalar >= self.utf8.minimum && char::from_u32(scalar).is_some();
                    self.render_scalar(if valid { scalar } else { 0xfffd });
                }
                return;
            }
            self.utf8 = Utf8Decoder::default();
            self.render_scalar(0xfffd);
            // Reprocess a non-continuation byte, including ESC and newlines:
            // malformed text must not swallow the next terminal control. — KESTREL
        }
        let (remaining, value, minimum) = match b {
            ESCAPE => {
                self.parse_state = ParseState::Escape;
                return;
            }
            0..=0x7f => {
                self.render_scalar(u32::from(b));
                return;
            }
            0xc2..=0xdf => (1, u32::from(b & 0x1f), 0x80),
            0xe0..=0xef => (2, u32::from(b & 0x0f), 0x800),
            0xf0..=0xf4 => (3, u32::from(b & 0x07), 0x10000),
            _ => {
                self.render_scalar(0xfffd);
                return;
            }
        };
        self.utf8 = Utf8Decoder {
            value,
            minimum,
            remaining,
        };
    }

    fn render_scalar(&mut self, scalar: u32) {
        match scalar {
            0x0a => self.newline(),
            0x0d => self.col = 0,
            0x08 => {
                if self.col > 0 {
                    self.col -= 1;
                }
            }
            _ => {
                let colors = (self.effective_foreground(), self.effective_background());
                // PLAN/016 C4: the shared atlas answers first; per-draw rasterization is
                // the fallback and the only path for scalars outside it. — TIMBERDOODLE
                let coverage = if scalar < 0x80 {
                    let key = if (0x20..=0x7e).contains(&(scalar as u8)) {
                        scalar as u8
                    } else {
                        b'?'
                    };
                    self.atlas
                        .and_then(|atlas| atlas.get((key - 0x20) as usize).copied())
                        .or_else(|| font::face_coverage(scalar as u8))
                } else {
                    None
                };
                match coverage {
                    // PLAN/016 C1 / DESIGN/024: face glyphs blend per-pixel greyscale.
                    Some(coverage) => {
                        let columns = 1.min(self.cols);
                        if self.col + columns > self.cols {
                            self.newline();
                        }
                        unsafe {
                            blit_face_cell(
                                (self.base, self.shadow),
                                self.len_px,
                                self.stride,
                                (self.col * GLYPH_W, self.row * GLYPH_H),
                                &coverage,
                                colors,
                            );
                        }
                        self.mark(self.col, self.row, self.col + columns, self.row + 1);
                        self.col += columns;
                    }
                    None => {
                        let glyph = font::glyph(scalar);
                        // A one-column framebuffer clips a wide glyph to its visible
                        // half instead of writing through stride padding. — KESTREL
                        let columns = glyph.columns.min(self.cols);
                        if self.col + columns > self.cols {
                            self.newline();
                        }
                        unsafe {
                            if glyph.columns == 2 {
                                // PLAN/016 C4-c / DESIGN/024: wide bitmaps scale into
                                // the double cell through area coverage. — TIMBERDOODLE
                                blit_wide_glyph(
                                    (self.base, self.shadow),
                                    self.len_px,
                                    self.stride,
                                    (self.col * GLYPH_W, self.row * GLYPH_H),
                                    &glyph.rows,
                                    columns * GLYPH_W,
                                    colors,
                                );
                            } else {
                                blit_glyph(
                                    (self.base, self.shadow),
                                    self.len_px,
                                    self.stride,
                                    (self.col * GLYPH_W, self.row * GLYPH_H),
                                    &glyph,
                                    columns * GLYPH_W,
                                    colors,
                                );
                            }
                        }
                        self.mark(self.col, self.row, self.col + columns, self.row + 1);
                        self.col += columns;
                    }
                }
            }
        }
    }

    fn begin_csi(&mut self) {
        self.parse_state = ParseState::Csi;
        self.csi_params = [0; CSI_PARAM_LIMIT];
        self.csi_param_count = 0;
        self.csi_value = 0;
        self.csi_has_value = false;
        self.csi_private = false;
        self.csi_overflow = false;
        self.csi_bytes = 0;
    }

    fn reset_parser(&mut self) {
        self.parse_state = ParseState::Ground;
        self.csi_param_count = 0;
        self.csi_value = 0;
        self.csi_has_value = false;
        self.csi_private = false;
        self.csi_overflow = false;
        self.csi_bytes = 0;
    }

    fn consume_csi(&mut self, b: u8) {
        self.csi_bytes = self.csi_bytes.saturating_add(1);
        if self.csi_bytes > CSI_BYTE_LIMIT {
            self.reset_parser();
            return;
        }

        match b {
            ESCAPE => {
                self.reset_parser();
                self.parse_state = ParseState::Escape;
            }
            b'?' if self.csi_bytes == 1 => self.csi_private = true,
            b'0'..=b'9' => {
                self.csi_value = self
                    .csi_value
                    .saturating_mul(10)
                    .saturating_add(u16::from(b - b'0'));
                self.csi_has_value = true;
            }
            b';' => self.push_csi_param(),
            0x40..=0x7e => {
                if self.csi_has_value || self.csi_param_count != 0 {
                    self.push_csi_param();
                }
                self.execute_csi(b);
                self.reset_parser();
            }
            _ => self.reset_parser(),
        }
    }

    fn push_csi_param(&mut self) {
        if self.csi_param_count < CSI_PARAM_LIMIT {
            self.csi_params[self.csi_param_count] = self.csi_value;
            self.csi_param_count += 1;
        } else {
            self.csi_overflow = true;
        }
        self.csi_value = 0;
        self.csi_has_value = false;
    }

    fn execute_csi(&mut self, final_byte: u8) {
        if self.csi_overflow {
            return;
        }
        if self.csi_private {
            if self.csi_param_count == 1 && self.csi_params[0] == 25 {
                match final_byte {
                    b'h' => self.cursor_visible = true,
                    b'l' => self.cursor_visible = false,
                    _ => {}
                }
            }
            return;
        }

        // Cursor motion is the VT100 subset a line editor repaints with (reedline, readline,
        // linenoise): relative moves, absolute column/row, save/restore, and the status
        // reports. Moves clamp at the edges and never scroll, as on a Linux VT. — TEAL
        let n = self.csi_one_based(0) as usize;
        match final_byte {
            b'H' | b'f' => {
                let row = self.csi_one_based(0).saturating_sub(1) as usize;
                let col = self.csi_one_based(1).saturating_sub(1) as usize;
                self.row = row.min(self.rows - 1);
                self.col = col.min(self.cols - 1);
            }
            b'A' => self.row = self.row.saturating_sub(n),
            b'B' | b'e' => self.row = (self.row + n).min(self.rows - 1),
            b'C' | b'a' => self.col = (self.col + n).min(self.cols - 1),
            b'D' => self.col = self.col.saturating_sub(n),
            b'E' => {
                self.row = (self.row + n).min(self.rows - 1);
                self.col = 0;
            }
            b'F' => {
                self.row = self.row.saturating_sub(n);
                self.col = 0;
            }
            b'G' | b'`' => self.col = (n - 1).min(self.cols - 1),
            b'd' => self.row = (n - 1).min(self.rows - 1),
            b's' => self.saved_cursor = (self.col, self.row),
            b'u' => self.restore_cursor(),
            b'S' => {
                let (col, row) = (self.col, self.row);
                for _ in 0..n.min(self.rows) {
                    self.scroll();
                }
                (self.col, self.row) = (col, row);
            }
            b'n' => match self.csi_param(0) {
                5 => self.queue_reply(b"\x1b[0n"),
                6 => self.queue_cursor_report(),
                _ => {}
            },
            b'c' if self.csi_param(0) == 0 => self.queue_reply(b"\x1b[?6c"),
            b'J' => self.erase_display(self.csi_param(0)),
            b'K' => self.erase_line(self.csi_param(0)),
            b'm' => self.apply_sgr(),
            _ => {}
        }
    }

    fn restore_cursor(&mut self) {
        let (col, row) = self.saved_cursor;
        self.col = col.min(self.cols - 1);
        self.row = row.min(self.rows - 1);
    }

    /// Queue a terminal's answer to a status query (DSR, DA). The owner reads it with
    /// [`Console::take_reply`] and returns it on the input stream, where a real terminal's
    /// answer goes. A reply that does not fit is dropped whole, never cut. — TEAL
    fn queue_reply(&mut self, bytes: &[u8]) {
        if self.reply_len + bytes.len() <= self.reply.len() {
            self.reply[self.reply_len..self.reply_len + bytes.len()].copy_from_slice(bytes);
            self.reply_len += bytes.len();
        }
    }

    fn queue_cursor_report(&mut self) {
        let mut report = [0u8; 16];
        let mut len = 0;
        let mut push = |b: u8| {
            report[len] = b;
            len += 1;
        };
        push(ESCAPE);
        push(b'[');
        for (index, value) in [self.row + 1, self.col + 1].into_iter().enumerate() {
            if index == 1 {
                push(b';');
            }
            let mut digits = [0u8; 5];
            let mut count = 0;
            let mut v = value.min(65_535);
            loop {
                digits[count] = b'0' + (v % 10) as u8;
                count += 1;
                v /= 10;
                if v == 0 {
                    break;
                }
            }
            for &d in digits[..count].iter().rev() {
                push(d);
            }
        }
        push(b'R');
        self.queue_reply(&report[..len]);
    }

    /// Take the answers queued for status queries since the last call (see
    /// [`Console::queue_reply`]). Returns how many bytes were copied into `out`.
    pub fn take_reply(&mut self, out: &mut [u8]) -> usize {
        let n = self.reply_len.min(out.len());
        out[..n].copy_from_slice(&self.reply[..n]);
        self.reply.copy_within(n..self.reply_len, 0);
        self.reply_len -= n;
        n
    }

    fn csi_param(&self, index: usize) -> u16 {
        self.csi_params.get(index).copied().unwrap_or(0)
    }

    fn csi_one_based(&self, index: usize) -> u16 {
        match self.csi_param(index) {
            0 => 1,
            value => value,
        }
    }

    fn apply_sgr(&mut self) {
        if self.csi_param_count == 0 {
            self.reset_sgr();
            return;
        }
        let mut index = 0;
        while index < self.csi_param_count {
            match self.csi_params[index] {
                0 => self.reset_sgr(),
                7 => self.reverse = true,
                27 => self.reverse = false,
                30..=37 => self.foreground = self.ansi_color(self.csi_params[index] - 30),
                39 => self.foreground = FG,
                40..=47 => self.background = self.ansi_color(self.csi_params[index] - 40),
                49 => self.background = BG,
                // Extended colours (`38;5;N`, `38;2;R;G;B`, and 48/58 alike) are not drawn on
                // this console, but their sub-parameters must not be read as attributes:
                // `38;5;7` is not reverse video, and `38;5;0` is not a reset (J565).
                38 | 48 | 58 if index + 1 < self.csi_param_count => {
                    index += match self.csi_params[index + 1] {
                        5 => 2,
                        2 => 4,
                        _ => 0,
                    };
                }
                _ => {}
            }
            index += 1;
        }
    }

    fn reset_sgr(&mut self) {
        self.foreground = FG;
        self.background = BG;
        self.reverse = false;
    }

    fn ansi_color(&self, index: u16) -> u32 {
        let (red, green, blue) = match index {
            0 => (0x00, 0x00, 0x00),
            1 => (0xaa, 0x00, 0x00),
            2 => (0x00, 0xaa, 0x00),
            3 => (0xaa, 0xaa, 0x00),
            4 => (0x00, 0x00, 0xaa),
            5 => (0xaa, 0x00, 0xaa),
            6 => (0x00, 0xaa, 0xaa),
            _ => (0xaa, 0xaa, 0xaa),
        };
        self.pixel_order.pixel(red, green, blue)
    }

    fn effective_foreground(&self) -> u32 {
        if self.reverse {
            self.background
        } else {
            self.foreground
        }
    }

    fn effective_background(&self) -> u32 {
        if self.reverse {
            self.foreground
        } else {
            self.background
        }
    }

    /// Render a run of console bytes.
    pub fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_byte(b);
        }
    }

    fn erase_line(&mut self, mode: u16) {
        let background = self.effective_background();
        let col = self.col.min(self.cols);
        match mode {
            0 => self.fill_cells(self.row, self.row + 1, col, self.cols, background),
            1 => self.fill_cells(
                self.row,
                self.row + 1,
                0,
                col.saturating_add(1).min(self.cols),
                background,
            ),
            2 => self.fill_cells(self.row, self.row + 1, 0, self.cols, background),
            _ => {}
        }
    }

    /// Erase in display (CSI `J`), what `clear` sends (J553): `0` from the cursor to the end of
    /// the screen, `1` from the start of the screen through the cursor, `2` all of it. `3` asks
    /// a terminal to drop its saved lines; this console keeps none, so the screen is left alone,
    /// as xterm leaves it. Like `K`, the cursor stays where it is and erased cells take the
    /// current background.
    ///
    /// Without this the kernel shell's `clear` (`ESC[2J ESC[H`) only homed the cursor, and the
    /// old text stayed on the glass under the prompt. — TIMBERDOODLE
    fn erase_display(&mut self, mode: u16) {
        let background = self.effective_background();
        let col = self.col.min(self.cols);
        match mode {
            0 => {
                self.fill_cells(self.row, self.row + 1, col, self.cols, background);
                self.fill_cells(self.row + 1, self.rows, 0, self.cols, background);
            }
            1 => {
                self.fill_cells(0, self.row, 0, self.cols, background);
                self.fill_cells(
                    self.row,
                    self.row + 1,
                    0,
                    col.saturating_add(1).min(self.cols),
                    background,
                );
            }
            2 => self.fill_display(background),
            _ => {}
        }
    }

    fn fill_cells(
        &mut self,
        row_start: usize,
        row_end: usize,
        col_start: usize,
        col_end: usize,
        color: u32,
    ) {
        let row_start = row_start.min(self.rows);
        let row_end = row_end.min(self.rows);
        let col_start = col_start.min(self.cols);
        let col_end = col_end.min(self.cols);
        if row_start >= row_end || col_start >= col_end {
            return;
        }

        // A line editor ends every repaint with `ESC[J`, erasing to the bottom of the screen:
        // a million pixels per keystroke on a 1600x900 glass, nearly all of them already the
        // background. The shadow holds every pixel the console last drew, so a pixel that already
        // has `color` is left alone and marks no damage; only changed pixels are written and
        // presented. (J978_r44_001) — TEAL
        for cell_row in row_start..row_end {
            for pixel_row in 0..GLYPH_H {
                let y = cell_row * GLYPH_H + pixel_row;
                let start = (y * self.stride + col_start * GLYPH_W).min(self.len_px);
                let end = (y * self.stride + col_end * GLYPH_W).min(self.len_px);
                let mut wrote = false;
                for index in start..end {
                    if unsafe { self.shadow.add(index).read() } != color {
                        unsafe { self.put(index, color) };
                        wrote = true;
                    }
                }
                #[cfg(all(target_arch = "aarch64", target_os = "none"))]
                if wrote {
                    unsafe {
                        fb_clean_line(self.base.add(start) as usize);
                        fb_clean_line(self.base.add(end - 1) as usize);
                    }
                }
                let _ = wrote;
            }
        }
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        unsafe {
            core::arch::asm!("dsb ish", options(nostack, preserves_flags));
        }
    }

    fn draw_cursor(&mut self) {
        self.mark(self.col, self.row, self.col + 1, self.row + 1);
        if !self.cursor_drawn && self.col < self.cols && self.row < self.rows {
            self.invert_cursor_cell();
            self.cursor_drawn = true;
        }
    }

    fn remove_cursor(&mut self) {
        if self.cursor_drawn {
            self.invert_cursor_cell();
            self.cursor_drawn = false;
        }
    }

    fn invert_cursor_cell(&mut self) {
        for pixel_row in 0..GLYPH_H {
            let y = self.row * GLYPH_H + pixel_row;
            let start = y * self.stride + self.col * GLYPH_W;
            let end = (start + GLYPH_W).min(self.len_px);
            for index in start..end {
                let pixel = unsafe { self.shadow.add(index).read() };
                unsafe { self.put(index, pixel ^ 0x00ff_ffff) };
            }
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            if start < end {
                unsafe {
                    fb_clean_line(self.base.add(start) as usize);
                    fb_clean_line(self.base.add(end - 1) as usize);
                }
            }
        }
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        unsafe {
            core::arch::asm!("dsb ish", options(nostack, preserves_flags));
        }
    }

    /// Advance to the start of the next line, scrolling when the cursor falls off the
    /// bottom so the newest line is always the last visible row.
    fn newline(&mut self) {
        self.col = 0;
        if self.row + 1 >= self.rows {
            self.scroll();
        } else {
            self.row += 1;
        }
    }

    /// Scroll the text grid up by one glyph row: move every full glyph band up
    /// `GLYPH_H` pixel rows and clear the freed bottom band. Leaves the cursor on the
    /// (now blank) last row.
    /// Copy the first `len` pixels of the shadow to the glass, two pixels per store where both
    /// buffers allow it. A no-op when there is no separate shadow.
    ///
    /// # Safety
    /// `len` must be at most `len_px`.
    unsafe fn flush_shadow(&self, len: usize) {
        if self.shadow == self.base {
            return;
        }
        let paired =
            (self.base as usize).is_multiple_of(8) && (self.shadow as usize).is_multiple_of(8);
        let mut idx = 0;
        if paired {
            let (glass, copy) = (self.base as *mut u64, self.shadow as *const u64);
            while idx + 1 < len {
                unsafe { glass.add(idx / 2).write_volatile(copy.add(idx / 2).read()) };
                idx += 2;
            }
        }
        while idx < len {
            unsafe {
                self.base
                    .add(idx)
                    .write_volatile(self.shadow.add(idx).read())
            };
            idx += 1;
        }
    }

    /// Write one pixel to the shadow and the glass.
    ///
    /// # Safety
    /// `index` must be below `len_px`.
    unsafe fn put(&mut self, index: usize, color: u32) {
        // PLAN/016 C3 S1 / DESIGN/025: every pixel write marks its cell so the server can
        // present the console as batched damage instead of per-glyph glass writes.
        // — TIMBERDOODLE
        if self.stride != 0 {
            let x = index % self.stride;
            let y = index / self.stride;
            self.mark(x / GLYPH_W, y / GLYPH_H, x / GLYPH_W + 1, y / GLYPH_H + 1);
        }
        unsafe {
            self.shadow.add(index).write(color);
            if !core::ptr::eq(self.base, self.shadow) {
                self.base.add(index).write_volatile(color);
            }
        }
    }

    /// Record that cells `[col0, col1) x [row0, row1)` were touched, clamped to the grid.
    fn mark(&mut self, col0: usize, row0: usize, col1: usize, row1: usize) {
        let col0 = col0.min(self.cols);
        let row0 = row0.min(self.rows);
        let col1 = col1.min(self.cols);
        let row1 = row1.min(self.rows);
        if col0 >= col1 || row0 >= row1 {
            return;
        }
        self.dirty = Some(match self.dirty {
            Some((c0, r0, c1, r1)) => (c0.min(col0), r0.min(row0), c1.max(col1), r1.max(row1)),
            None => (col0, row0, col1, row1),
        });
    }

    /// Take the pixel rectangle touched since the last call, in console-local coordinates.
    /// The console's caller presents exactly this rectangle to the glass. — TIMBERDOODLE
    pub fn take_damage(&mut self) -> Option<kumo_graphics::Damage> {
        let (col0, row0, col1, row1) = self.dirty.take()?;
        Some(kumo_graphics::Damage {
            x: (col0 * GLYPH_W) as u32,
            y: (row0 * GLYPH_H) as u32,
            width: ((col1 - col0) * GLYPH_W) as u32,
            height: ((row1 - row0) * GLYPH_H) as u32,
        })
    }

    /// PLAN/016 C4: attach the process-wide coverage atlas so glyphs in it skip per-draw
    /// rasterization. The atlas outlives the console by construction. — TIMBERDOODLE
    pub fn atlas_attached(mut self, atlas: &'static [Coverage]) -> Console {
        self.atlas = Some(atlas);
        self
    }

    fn scroll(&mut self) {
        self.mark(0, 0, self.cols, self.rows);
        let shift = GLYPH_H * self.stride;
        let visible = (self.rows * GLYPH_H * self.stride).min(self.len_px);
        let kept = visible.saturating_sub(shift);
        // Move the picture up one text row in the cached shadow, blank the freed bottom row
        // there, then copy the result out. The glass is only ever written. — TIMBERDOODLE
        unsafe {
            core::ptr::copy(self.shadow.add(shift), self.shadow, kept);
            for idx in kept..visible {
                self.shadow.add(idx).write(BG);
            }
            self.flush_shadow(visible);
        }
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        unsafe {
            let mut j = 0;
            while j < visible.min(self.len_px) {
                fb_clean_line(self.base.add(j) as usize);
                j += 16;
            }
            core::arch::asm!("dsb ish", options(nostack, preserves_flags));
        }
        self.col = 0;
        self.row = self.rows - 1;
    }
}

/// Paint the server-owned band: background, then each view's chrome frame and well in the
/// server's back-to-front order, so an upper view's chrome and well cover a lower view where
/// they overlap. `write` receives absolute framebuffer indices (`row * stride + x`); callers
/// write through volatile pointers because this is device memory. Client pixels never reach
/// the chrome. — TIMBERDOODLE
pub fn paint_band<F: FnMut(usize, u32)>(
    band: &kumo_graphics::Band,
    width: usize,
    stride: usize,
    order: PixelOrder,
    mut write: F,
) {
    let rgb = |pixel: u32| order.pixel((pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8);
    let background = rgb(kumo_graphics::BAND_BG);
    for y in 0..band.height as usize {
        for x in 0..width {
            write(y * stride + x, background);
        }
    }
    let chrome = rgb(kumo_graphics::VIEW_CHROME_COLOR);
    let well = rgb(kumo_graphics::VIEW_BG);
    for &index in &band.order {
        let view = &band.views[index];
        let left = view.x as usize - kumo_graphics::VIEW_CHROME as usize;
        let top = view.y as usize - kumo_graphics::VIEW_CHROME as usize;
        let chrome_width = view.width as usize + 2 * kumo_graphics::VIEW_CHROME as usize;
        let chrome_height = view.height as usize + 2 * kumo_graphics::VIEW_CHROME as usize;
        for y in 0..chrome_height {
            for x in 0..chrome_width {
                write((top + y) * stride + left + x, chrome);
            }
        }
        for y in 0..view.height as usize {
            for x in 0..view.width as usize {
                write((view.y as usize + y) * stride + view.x as usize + x, well);
            }
        }
    }
}

/// Software cursor geometry: a 12x19 arrow whose hot spot is its top-left pixel.
pub const CURSOR_WIDTH: u32 = 12;
pub const CURSOR_HEIGHT: u32 = 19;

/// Mask rows: `.` transparent, `1` white body, `2` black outline.
const CURSOR_ROWS: [&[u8; CURSOR_WIDTH as usize]; CURSOR_HEIGHT as usize] = [
    b"2...........",
    b"22..........",
    b"212.........",
    b"2112........",
    b"21112.......",
    b"211112......",
    b"2111112.....",
    b"21111112....",
    b"211111112...",
    b"2111111112..",
    b"21111111112.",
    b"211111111122",
    b"21111112211.",
    b"2111221122..",
    b"2122.211....",
    b"22...211....",
    b"2.....22....",
    b"............",
    b"............",
];

/// The framebuffer rectangle one cursor sprite covers at `(x, y)`.
pub fn cursor_damage(x: u32, y: u32) -> kumo_graphics::Damage {
    kumo_graphics::Damage {
        x,
        y,
        width: CURSOR_WIDTH,
        height: CURSOR_HEIGHT,
    }
}

/// The smallest rectangle containing both, unclipped.
pub fn union_damage(a: kumo_graphics::Damage, b: kumo_graphics::Damage) -> kumo_graphics::Damage {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    let right = a.x.saturating_add(a.width).max(b.x.saturating_add(b.width));
    let bottom =
        a.y.saturating_add(a.height)
            .max(b.y.saturating_add(b.height));
    kumo_graphics::Damage {
        x,
        y,
        width: right.saturating_sub(x),
        height: bottom.saturating_sub(y),
    }
}

/// Clip a rectangle to a `width`x`height` framebuffer; `None` when nothing remains.
pub fn clip_damage(
    rect: kumo_graphics::Damage,
    width: u32,
    height: u32,
) -> Option<kumo_graphics::Damage> {
    let x0 = rect.x.min(width);
    let y0 = rect.y.min(height);
    let x1 = rect.x.saturating_add(rect.width).min(width);
    let y1 = rect.y.saturating_add(rect.height).min(height);
    (x1 > x0 && y1 > y0).then_some(kumo_graphics::Damage {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}

/// The band rectangle a view's chrome frame covers: the view expanded by the chrome border,
/// clipped to the band's height. The caller clips the x extent and the framebuffer.
pub fn chrome_damage(view: &kumo_graphics::View, band_height: u32) -> kumo_graphics::Damage {
    let border = kumo_graphics::VIEW_CHROME;
    let x = view.x.saturating_sub(border);
    let y = view.y.saturating_sub(border);
    let right = view.x.saturating_add(view.width).saturating_add(border);
    let bottom = view
        .y
        .saturating_add(view.height)
        .saturating_add(border)
        .min(band_height);
    kumo_graphics::Damage {
        x,
        y,
        width: right.saturating_sub(x),
        height: bottom.saturating_sub(y),
    }
}

/// Draw one line of ASCII text at `(x, y)` through the console's glyph atlas: each cell is
/// `GLYPH_W` wide and `GLYPH_H` tall, and a set coverage bit writes `color`. This is the seam
/// a scalable face can replace later; today the atlas is the in-tree PSF coverage. The
/// framebuffer is non-cacheable, so no cache maintenance is needed. — TIMBERDOODLE
pub fn blit_ascii<W: FnMut(usize, u32)>(
    text: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    order: PixelOrder,
    x: u32,
    y: u32,
    color: u32,
    mut write: W,
) {
    let color = order.pixel((color >> 16) as u8, (color >> 8) as u8, color as u8);
    for (index, byte) in text.iter().enumerate() {
        let glyph = font::glyph(*byte as u32);
        let cell_x = x.saturating_add((index * GLYPH_W) as u32);
        for (row, bits) in glyph.rows.iter().enumerate() {
            let py = y.saturating_add(row as u32);
            if py >= height {
                break;
            }
            let columns = (glyph.columns * GLYPH_W).min(16);
            for column in 0..columns {
                if bits & (0x8000 >> column) == 0 {
                    continue;
                }
                let px = cell_x.saturating_add(column as u32);
                if px >= width {
                    break;
                }
                write(py as usize * stride + px as usize, color);
            }
        }
    }
}

/// The vendored face: Maple Mono NF CN by subframe7536, subset to ASCII under the SIL Open
/// Font License 1.1 (the license text ships beside the asset). — TIMBERDOODLE
const FACE_TTF: &[u8] = include_bytes!("../assets/maple-ascii.ttf");

/// PLAN/016 C4: the shared coverage atlas spans the printable ASCII range.
pub const ATLAS_GLYPHS: usize = 95;

/// PLAN/016 C4: fill the shared coverage atlas from the vendored face; false when the face
/// cannot be parsed, which leaves every console on per-draw rasterization. — TIMBERDOODLE
pub fn fill_atlas(atlas: &mut [Coverage]) -> bool {
    if atlas.len() < ATLAS_GLYPHS {
        return false;
    }
    for (index, ch) in (0x20u8..=0x7e).enumerate() {
        let Some(coverage) = font::face_coverage(ch) else {
            return false;
        };
        atlas[index] = coverage;
    }
    true
}

/// Whether the console's ASCII glyphs are being drawn from the vendored face.
pub fn font_face_ascii_ready() -> bool {
    font::face_ascii_ready()
}

/// Draw one line of ASCII at `(x, y)` rasterized from the vendored face at `GLYPH_H` pixels.
/// Coverage of at least one half writes `color`, so the result is pure ink on the background
/// and callers keep their exact pixel rules. Returns false when the face cannot be parsed.
/// The framebuffer is non-cacheable, so no cache maintenance is needed. — TIMBERDOODLE
pub fn blit_face<W: FnMut(usize, u32)>(
    text: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    order: PixelOrder,
    x: u32,
    y: u32,
    color: u32,
    mut write: W,
) -> bool {
    use ab_glyph::{Font as _, FontRef, PxScale, ScaleFont as _};
    let Ok(font) = FontRef::try_from_slice(FACE_TTF) else {
        return false;
    };
    let scale = PxScale::from(GLYPH_H as f32);
    let scaled = font.as_scaled(scale);
    let color = order.pixel((color >> 16) as u8, (color >> 8) as u8, color as u8);
    let mut caret = x as f32;
    for byte in text {
        let glyph_id = font.glyph_id(*byte as char);
        let glyph = glyph_id
            .with_scale_and_position(scale, ab_glyph::point(caret, y as f32 + scaled.ascent()));
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, coverage| {
                if coverage < 0.5 {
                    return;
                }
                let px = bounds.min.x + gx as f32;
                let py = bounds.min.y + gy as f32;
                if px < 0.0 || py < 0.0 {
                    return;
                }
                let (px, py) = (px as u32, py as u32);
                if px >= width || py >= height {
                    return;
                }
                write(py as usize * stride + px as usize, color);
            });
        }
        caret += scaled.h_advance(glyph_id);
    }
    true
}

/// Fill a framebuffer rectangle with one colour, clipped to the framebuffer. `write` receives
/// absolute indices; the framebuffer is non-cacheable, so no cache maintenance is needed.
pub fn fill_rect<W: FnMut(usize, u32)>(
    width: u32,
    height: u32,
    stride: usize,
    rect: kumo_graphics::Damage,
    color: u32,
    mut write: W,
) {
    let Some(rect) = clip_damage(rect, width, height) else {
        return;
    };
    for y in rect.y..rect.y + rect.height {
        for x in rect.x..rect.x + rect.width {
            write(y as usize * stride + x as usize, color);
        }
    }
}

/// Blend `ink` over `background` at `coverage` (0..=1) bytewise in the order's packed space:
/// both pixels share the packing, so each of the three colour bytes lerps independently.
pub fn blend_ink(background: u32, ink: u32, coverage: f32) -> u32 {
    let coverage = (coverage.clamp(0.0, 1.0) * 256.0) as u32;
    let mut out = 0u32;
    for shift in [0u32, 8, 16] {
        let background = (background >> shift) & 0xff;
        let ink = (ink >> shift) & 0xff;
        let value = (background * (256 - coverage) + ink * coverage + 128) >> 8;
        out |= value.min(255) << shift;
    }
    out
}

/// Lerp between `background` and `ink` by 8-bit `coverage`, bytewise in the packed space.
/// Endpoints are exact (0 gives the background, 255 the ink), which the console relies on
/// for idempotent repaints (DESIGN/024). — TIMBERDOODLE
pub fn blend_coverage(background: u32, ink: u32, coverage: u8) -> u32 {
    let mut out = 0u32;
    for shift in [0u32, 8, 16] {
        let bg = ((background >> shift) & 0xff) as i32;
        let fg = ((ink >> shift) & 0xff) as i32;
        let delta = fg - bg;
        let rounding = if delta >= 0 { 127 } else { -127 };
        let value = bg + (delta * i32::from(coverage) + rounding) / 255;
        out |= (value.clamp(0, 255) as u32) << shift;
    }
    out
}

/// Draw one line of ASCII at `(x, y)` rasterized from the vendored face, alpha-blending each
/// covered pixel against the pixel already on the glass. The scale follows the console cell
/// height, so the band labels and the chrome titles grow with the console font. `read`
/// supplies the background for that pixel; the framebuffer is non-cacheable, so no cache
/// maintenance is needed. Returns false when the face cannot be parsed. — TIMBERDOODLE
#[allow(clippy::too_many_arguments)]
pub fn blit_face_alpha<R: Fn(usize) -> u32, W: FnMut(usize, u32)>(
    text: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    order: PixelOrder,
    x: u32,
    y: u32,
    color: u32,
    read: R,
    mut write: W,
) -> bool {
    use ab_glyph::{Font as _, FontRef, PxScale, ScaleFont as _};
    let Ok(font) = FontRef::try_from_slice(FACE_TTF) else {
        return false;
    };
    let scale = PxScale::from(GLYPH_H as f32);
    let scaled = font.as_scaled(scale);
    let color = order.pixel((color >> 16) as u8, (color >> 8) as u8, color as u8);
    let mut caret = x as f32;
    for byte in text {
        let glyph_id = font.glyph_id(*byte as char);
        let glyph = glyph_id
            .with_scale_and_position(scale, ab_glyph::point(caret, y as f32 + scaled.ascent()));
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, coverage| {
                if coverage == 0.0 {
                    return;
                }
                let px = bounds.min.x + gx as f32;
                let py = bounds.min.y + gy as f32;
                if px < 0.0 || py < 0.0 {
                    return;
                }
                let (px, py) = (px as u32, py as u32);
                if px >= width || py >= height {
                    return;
                }
                let at = py as usize * stride + px as usize;
                write(at, blend_ink(read(at), color, coverage));
            });
        }
        caret += scaled.h_advance(glyph_id);
    }
    true
}

/// Copy one framebuffer rectangle of the console image from its shadow to the glass. The shadow
/// is the authoritative console picture; the glass lags it only while console output is
/// deferred for vblank measurement.
pub fn copy_shadow_rect<S: Fn(usize) -> u32, W: FnMut(usize, u32)>(
    stride: usize,
    read: S,
    rect: kumo_graphics::Damage,
    mut write: W,
) {
    for y in rect.y..rect.y.saturating_add(rect.height) {
        for x in rect.x..rect.x.saturating_add(rect.width) {
            let at = y as usize * stride + x as usize;
            write(at, read(at));
        }
    }
}

/// Draw the software cursor at `(x, y)`, clipped to the framebuffer. `write` receives absolute
/// framebuffer indices; the framebuffer is non-cacheable, so no cache maintenance is needed.
pub fn draw_cursor<W: FnMut(usize, u32)>(
    width: u32,
    height: u32,
    stride: usize,
    order: PixelOrder,
    x: u32,
    y: u32,
    mut write: W,
) {
    let white = order.pixel(0xff, 0xff, 0xff);
    let black = order.pixel(0, 0, 0);
    for (row, pixels) in CURSOR_ROWS.iter().enumerate() {
        let py = y.saturating_add(row as u32);
        if py >= height {
            break;
        }
        for (col, mask) in pixels.iter().enumerate() {
            let px = x.saturating_add(col as u32);
            if px >= width {
                break;
            }
            let color = match *mask {
                b'1' => white,
                b'2' => black,
                _ => continue,
            };
            write(py as usize * stride + px as usize, color);
        }
    }
}

/// Present one client surface into its server-owned view. The server copies only the
/// intersection of the surface and the view: `read_pixel` is never called outside the view,
/// and `write_pixel` never touches chrome or the other view. A surface larger than its view
/// is clipped, not rejected. Invalid geometry is rejected before any read or write.
/// `read_pixel` receives an index inside the validated backing extent; shared mappings
/// should read volatile, never through a Rust reference.
pub fn present_view<R: FnMut(usize) -> u32, W: FnMut(usize, u32)>(
    view: &kumo_graphics::View,
    stride: usize,
    surface: kumo_graphics::Surface,
    backing_bytes: usize,
    order: PixelOrder,
    mut read_pixel: R,
    mut write_pixel: W,
) -> Result<(), kumo_graphics::Status> {
    if !surface.fits(backing_bytes) || view.width == 0 || view.height == 0 {
        return Err(kumo_graphics::Status::BadSurface);
    }
    let well = order.pixel(0, 0, 0);
    for y in 0..view.height as usize {
        for x in 0..view.width as usize {
            let color = if x < surface.width as usize && y < surface.height as usize {
                let pixel = read_pixel(y * surface.stride as usize + x);
                order.pixel((pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8)
            } else {
                well
            };
            write_pixel((view.y as usize + y) * stride + view.x as usize + x, color);
        }
    }
    Ok(())
}

/// Present only the declared damage. An empty set is the whole surface and delegates to
/// `present_view`. Each rectangle is clipped to the surface and then to the view; no pixel
/// outside the damage is read or written, so a client's undeclared changes never reach the
/// glass. Overlapping rectangles may copy the same pixel twice. The caller must pass a
/// decoded (validated) set and enforce the first-present rule. — TIMBERDOODLE
pub fn present_damage<R: FnMut(usize) -> u32, W: FnMut(usize, u32)>(
    view: &kumo_graphics::View,
    stride: usize,
    surface: kumo_graphics::Surface,
    backing_bytes: usize,
    order: PixelOrder,
    damage: kumo_graphics::DamageSet,
    mut read_pixel: R,
    mut write_pixel: W,
) -> Result<(), kumo_graphics::Status> {
    if !surface.fits(backing_bytes) || view.width == 0 || view.height == 0 {
        return Err(kumo_graphics::Status::BadSurface);
    }
    if damage.is_full() {
        return present_view(
            view,
            stride,
            surface,
            backing_bytes,
            order,
            read_pixel,
            write_pixel,
        );
    }
    for rect in damage.rects() {
        let Some(rect) = rect.clipped_to(surface) else {
            continue;
        };
        let x1 = rect.x.saturating_add(rect.width).min(view.width);
        let y1 = rect.y.saturating_add(rect.height).min(view.height);
        for y in rect.y..y1 {
            for x in rect.x..x1 {
                let pixel = read_pixel(y as usize * surface.stride as usize + x as usize);
                write_pixel(
                    (view.y as usize + y as usize) * stride + view.x as usize + x as usize,
                    order.pixel((pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8),
                );
            }
        }
    }
    Ok(())
}

/// Compose one present into the server-owned band. The affected screen region is the whole
/// presenting view content for a full present, or each surface-clipped damage rectangle for a
/// partial one. Every pixel in that region is recomposed from all layers in the band's
/// back-to-front order: each covering view draws its chrome, its client content (when a
/// retained surface is supplied and covers the pixel), or its well. The presenting view's
/// content is supplied by the caller even on its first full present. Pixels outside the
/// region are not touched, so a lower view's present cannot erase an upper view outside its
/// own region and a closed client's retained content stays composed. The focused view's chrome
/// uses [`kumo_graphics::VIEW_CHROME_FOCUS`]. — TIMBERDOODLE
#[allow(clippy::too_many_arguments)]
pub fn compose_present_focused<W: FnMut(usize, u32), R: FnMut(usize, usize) -> u32>(
    band: &kumo_graphics::Band,
    stride: usize,
    presenting: usize,
    damage: kumo_graphics::DamageSet,
    surface: kumo_graphics::Surface,
    backing_bytes: usize,
    content: &[Option<kumo_graphics::Surface>; kumo_graphics::VIEW_COUNT],
    order: PixelOrder,
    focus: Option<usize>,
    mut read: R,
    mut write: W,
) -> Result<(), kumo_graphics::Status> {
    if !surface.fits(backing_bytes) || presenting >= kumo_graphics::VIEW_COUNT {
        return Err(kumo_graphics::Status::BadSurface);
    }
    let view = &band.views[presenting];
    if view.width == 0 || view.height == 0 {
        return Err(kumo_graphics::Status::BadSurface);
    }
    let full;
    let targets: &[kumo_graphics::Damage] = if damage.is_full() {
        full = [kumo_graphics::Damage {
            x: 0,
            y: 0,
            width: surface.width,
            height: surface.height,
        }];
        &full
    } else {
        damage.rects()
    };
    for rect in targets {
        let Some(rect) = rect.clipped_to(surface) else {
            continue;
        };
        let x1 = rect.x.saturating_add(rect.width).min(view.width);
        let y1 = rect.y.saturating_add(rect.height).min(view.height);
        for y in rect.y..y1 {
            for x in rect.x..x1 {
                let sx = view.x + x;
                let sy = view.y + y;
                let color = compose_band_pixel(band, order, focus, content, &mut read, sx, sy);
                write(sy as usize * stride + sx as usize, color);
            }
        }
    }
    Ok(())
}

/// One band pixel composed from every layer in back-to-front order: chrome, retained client
/// content, or a well. Shared by [`compose_present`] and [`repaint_band_rect`].
fn compose_band_pixel<R: FnMut(usize, usize) -> u32>(
    band: &kumo_graphics::Band,
    order: PixelOrder,
    focus: Option<usize>,
    content: &[Option<kumo_graphics::Surface>; kumo_graphics::VIEW_COUNT],
    read: &mut R,
    sx: u32,
    sy: u32,
) -> u32 {
    let rgb = |pixel: u32| order.pixel((pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8);
    let band_bg = rgb(kumo_graphics::BAND_BG);
    let chrome = rgb(kumo_graphics::VIEW_CHROME_COLOR);
    let focused_chrome = rgb(kumo_graphics::VIEW_CHROME_FOCUS);
    let well = rgb(kumo_graphics::VIEW_BG);
    let border = kumo_graphics::VIEW_CHROME;
    let mut color = band_bg;
    for &layer in &band.order {
        let other = &band.views[layer];
        if sx < other.x.saturating_sub(border)
            || sy < other.y.saturating_sub(border)
            || sx >= other.x.saturating_add(other.width).saturating_add(border)
            || sy >= other.y.saturating_add(other.height).saturating_add(border)
        {
            continue;
        }
        if sx < other.x
            || sx >= other.x.saturating_add(other.width)
            || sy < other.y
            || sy >= other.y.saturating_add(other.height)
        {
            color = if focus == Some(layer) {
                focused_chrome
            } else {
                chrome
            };
            continue;
        }
        match content[layer] {
            Some(description) => {
                let lx = sx - other.x;
                let ly = sy - other.y;
                if lx < description.width && ly < description.height {
                    let pixel = read(
                        layer,
                        ly as usize * description.stride as usize + lx as usize,
                    );
                    color = rgb(pixel);
                } else {
                    color = well;
                }
            }
            None => color = well,
        }
    }
    color
}

/// Recompose one arbitrary band rectangle across its layers. Unlike [`compose_present`] this is
/// not tied to a presenting view's surface or damage: it is how the server repairs the scene
/// under a moved cursor. The rectangle must already be clipped to the band.
pub fn repaint_band_rect<W: FnMut(usize, u32), R: FnMut(usize, usize) -> u32>(
    band: &kumo_graphics::Band,
    stride: usize,
    rect: kumo_graphics::Damage,
    content: &[Option<kumo_graphics::Surface>; kumo_graphics::VIEW_COUNT],
    order: PixelOrder,
    focus: Option<usize>,
    mut read: R,
    mut write: W,
) {
    for y in rect.y..rect.y.saturating_add(rect.height) {
        for x in rect.x..rect.x.saturating_add(rect.width) {
            let color = compose_band_pixel(band, order, focus, content, &mut read, x, y);
            write(y as usize * stride + x as usize, color);
        }
    }
}

/// [`compose_present_focused`] with no focused view; the clients and smokes that predate focus
/// keep their exact pixel model. — TIMBERDOODLE
#[allow(clippy::too_many_arguments)]
pub fn compose_present<W: FnMut(usize, u32), R: FnMut(usize, usize) -> u32>(
    band: &kumo_graphics::Band,
    stride: usize,
    presenting: usize,
    damage: kumo_graphics::DamageSet,
    surface: kumo_graphics::Surface,
    backing_bytes: usize,
    content: &[Option<kumo_graphics::Surface>; kumo_graphics::VIEW_COUNT],
    order: PixelOrder,
    read: R,
    write: W,
) -> Result<(), kumo_graphics::Status> {
    compose_present_focused(
        band,
        stride,
        presenting,
        damage,
        surface,
        backing_bytes,
        content,
        order,
        None,
        read,
        write,
    )
}

/// Emit the framebuffer cache spans a Present wrote, so the server cleans only the accepted
/// damage instead of the whole view. A full set is the surface rectangle; partial sets are
/// each rectangle clipped to the surface and then to the view. Each row is one linear span
/// at the view's framebuffer origin. — TIMBERDOODLE
pub fn clean_present<F: FnMut(usize, usize)>(
    view: &kumo_graphics::View,
    stride: usize,
    surface: kumo_graphics::Surface,
    damage: kumo_graphics::DamageSet,
    mut clean: F,
) {
    let full;
    let targets: &[kumo_graphics::Damage] = if damage.is_full() {
        full = [kumo_graphics::Damage {
            x: 0,
            y: 0,
            width: surface.width,
            height: surface.height,
        }];
        &full
    } else {
        damage.rects()
    };
    for rect in targets {
        let Some(rect) = rect.clipped_to(surface) else {
            continue;
        };
        let x1 = rect.x.saturating_add(rect.width).min(view.width);
        let y1 = rect.y.saturating_add(rect.height).min(view.height);
        if rect.x >= x1 || rect.y >= y1 {
            continue;
        }
        let len = (x1 - rect.x) as usize;
        for y in rect.y..y1 {
            let start = (view.y as usize + y as usize) * stride + view.x as usize + rect.x as usize;
            clean(start, len);
        }
    }
}

//j711
/// G8c lane narration bound: a churn client presents 100+ frames per run, so the serial log
/// and the console see only a lane's first three presents. The reply still carries the
/// status, so silence loses no information. — TIMBERDOODLE
pub fn present_is_narrated(presented: u32) -> bool {
    presented < 3
}

/// Clean the cache lines covering `start..start + len` pixels, then DSB. No-op off target.
///
/// # Safety
/// `base` must point at a framebuffer mapping covering `start..start + len` pixels, and the
/// caller must own that mapping for the duration of the call.
#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
pub unsafe fn clean_pixels(_base: *mut u32, _start: usize, _len: usize) {}

/// Clean the cache lines covering `start..start + len` pixels, then DSB.
///
/// # Safety
/// `base` must point at a framebuffer mapping covering `start..start + len` pixels, and the
/// caller must own that mapping for the duration of the call.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub unsafe fn clean_pixels(base: *mut u32, start: usize, len: usize) {
    unsafe {
        let mut offset = 0;
        while offset < len {
            fb_clean_line(base.add(start + offset) as usize);
            offset += 16;
        }
        core::arch::asm!("dsb ish", options(nostack, preserves_flags));
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    // A small in-memory framebuffer: three cells wide by two cells tall.
    const W: usize = 3 * GLYPH_W;
    const H: usize = 2 * GLYPH_H;
    const STRIDE: usize = W;

    fn fresh() -> [u32; W * H] {
        [BG; W * H]
    }

    #[test]
    fn band_paint_draws_background_chrome_and_view_wells() {
        let layout = kumo_graphics::Band {
            height: 64,
            views: [
                kumo_graphics::View {
                    x: 8,
                    y: 4,
                    width: 32,
                    height: 24,
                },
                kumo_graphics::View {
                    x: 56,
                    y: 4,
                    width: 32,
                    height: 24,
                },
            ],
            order: [0, 1],
        };
        let width = 96;
        const STRIDE: usize = 100;
        let mut glass = [0xf00d_u32; STRIDE * 64 + 1];
        for order in [PixelOrder::Rgb, PixelOrder::Bgr] {
            glass.fill(0xf00d);
            paint_band(&layout, width, STRIDE, order, |index, color| {
                glass[index] = color
            });
            let rgb =
                |pixel: u32| order.pixel((pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8);
            assert_eq!(glass[0], rgb(kumo_graphics::BAND_BG));
            assert_eq!(glass[2 * STRIDE + 6], rgb(kumo_graphics::VIEW_CHROME_COLOR));
            assert_eq!(glass[4 * STRIDE + 8], rgb(kumo_graphics::VIEW_BG));
            assert_eq!(glass[4 * STRIDE + 96], 0xf00d);
            assert_eq!(glass[STRIDE * 64], 0xf00d);
        }
    }

    #[test]
    fn overlapping_views_paint_in_the_server_order() {
        let layout = kumo_graphics::Band {
            height: 16,
            views: [
                kumo_graphics::View {
                    x: 4,
                    y: 2,
                    width: 8,
                    height: 8,
                },
                kumo_graphics::View {
                    x: 8,
                    y: 2,
                    width: 8,
                    height: 8,
                },
            ],
            order: [0, 1],
        };
        let mut glass = [0u32; 32 * 16];
        paint_band(&layout, 32, 32, PixelOrder::Rgb, |index, color| {
            glass[index] = color
        });
        let rgb = |pixel: u32| {
            PixelOrder::Rgb.pixel((pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8)
        };
        // The upper view's left chrome border overwrites the lower view's content.
        assert_eq!(glass[5 * 32 + 6], rgb(kumo_graphics::VIEW_CHROME_COLOR));
        // Inside the overlap, the upper view's well is above the lower view's well.
        assert_eq!(glass[5 * 32 + 10], rgb(kumo_graphics::VIEW_BG));
        assert_eq!(glass[5 * 32 + 5], rgb(kumo_graphics::VIEW_BG));
        assert_eq!(glass[0], rgb(kumo_graphics::BAND_BG));
    }

    #[test]
    fn compose_present_keeps_upper_content_and_chrome_over_a_lower_present() {
        let layout = kumo_graphics::Band {
            height: 16,
            views: [
                kumo_graphics::View {
                    x: 4,
                    y: 4,
                    width: 8,
                    height: 4,
                },
                kumo_graphics::View {
                    x: 8,
                    y: 4,
                    width: 8,
                    height: 4,
                },
            ],
            order: [0, 1],
        };
        const STRIDE: usize = 32;
        let mut glass = [0xdead_beef_u32; STRIDE * 16];
        let surface = kumo_graphics::Surface {
            width: 8,
            height: 4,
            stride: 8,
            format: kumo_graphics::XRGB8888,
        };
        let red = [0x00ff_0000_u32; 32];
        let blue = [0x0000_00ff_u32; 32];
        let content = [Some(surface), Some(surface)];
        let read = |layer: usize, at: usize| if layer == 0 { red[at] } else { blue[at] };
        compose_present(
            &layout,
            STRIDE,
            0,
            kumo_graphics::DamageSet::FULL,
            surface,
            red.len() * 4,
            &content,
            PixelOrder::Rgb,
            read,
            |at, color| glass[at] = color,
        )
        .unwrap();
        let rgb = |pixel: u32| {
            PixelOrder::Rgb.pixel((pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8)
        };
        // Lower-only pixels show the presenting content; the overlap shows the upper content.
        assert_eq!(glass[5 * STRIDE + 5], rgb(red[0]));
        assert_eq!(glass[5 * STRIDE + 10], rgb(blue[0]));
        // The upper view's chrome border is above the lower content.
        assert_eq!(glass[5 * STRIDE + 7], rgb(kumo_graphics::VIEW_CHROME_COLOR));
        // Nothing outside the presenting view's content region is touched.
        assert_eq!(glass[5 * STRIDE + 14], 0xdead_beef);
        // The upper view's own present leaves the lower view's visible pixels intact.
        compose_present(
            &layout,
            STRIDE,
            1,
            kumo_graphics::DamageSet::FULL,
            surface,
            blue.len() * 4,
            &content,
            PixelOrder::Rgb,
            read,
            |at, color| glass[at] = color,
        )
        .unwrap();
        assert_eq!(glass[5 * STRIDE + 5], rgb(red[0]));
        assert_eq!(glass[5 * STRIDE + 14], rgb(blue[0]));
    }

    #[test]
    fn compose_present_honors_damage_wells_and_the_surface_extent() {
        let layout = kumo_graphics::Band {
            height: 16,
            views: [
                kumo_graphics::View {
                    x: 4,
                    y: 4,
                    width: 8,
                    height: 4,
                },
                kumo_graphics::View {
                    x: 8,
                    y: 4,
                    width: 8,
                    height: 4,
                },
            ],
            order: [0, 1],
        };
        const STRIDE: usize = 32;
        let mut glass = [0xdead_beef_u32; STRIDE * 16];
        let surface = kumo_graphics::Surface {
            width: 8,
            height: 4,
            stride: 8,
            format: kumo_graphics::XRGB8888,
        };
        let red = [0x00ff_0000_u32; 32];
        let content = [Some(surface), None];
        let damage = kumo_graphics::DamageSet::single(kumo_graphics::Damage {
            x: 0,
            y: 0,
            width: 2,
            height: 1,
        })
        .unwrap();
        let mut writes = 0;
        compose_present(
            &layout,
            STRIDE,
            0,
            damage,
            surface,
            red.len() * 4,
            &content,
            PixelOrder::Rgb,
            |_, at| red[at],
            |at, color| {
                writes += 1;
                glass[at] = color;
            },
        )
        .unwrap();
        assert_eq!(writes, 2);
        let red_pixel = PixelOrder::Rgb.pixel(0xff, 0, 0);
        assert_eq!(glass[4 * STRIDE + 4], red_pixel);
        assert_eq!(glass[4 * STRIDE + 5], red_pixel);
        assert_eq!(glass[4 * STRIDE + 6], 0xdead_beef);
        // A damage rectangle inside the upper view's well shows the well, not the lower client.
        let damage = kumo_graphics::DamageSet::single(kumo_graphics::Damage {
            x: 4,
            y: 0,
            width: 2,
            height: 1,
        })
        .unwrap();
        compose_present(
            &layout,
            STRIDE,
            0,
            damage,
            surface,
            red.len() * 4,
            &content,
            PixelOrder::Rgb,
            |_, at| red[at],
            |at, color| glass[at] = color,
        )
        .unwrap();
        assert_eq!(glass[4 * STRIDE + 8], 0x0000_0000);
        let invalid = kumo_graphics::Surface {
            width: 9,
            ..surface
        };
        assert_eq!(
            compose_present(
                &layout,
                STRIDE,
                0,
                kumo_graphics::DamageSet::FULL,
                invalid,
                8,
                &content,
                PixelOrder::Rgb,
                |_, _| 0,
                |_, _| {}
            ),
            Err(kumo_graphics::Status::BadSurface)
        );
    }

    #[test]
    fn present_clips_to_the_view_and_never_touches_guards_or_chrome() {
        let view = kumo_graphics::View {
            x: 8,
            y: 4,
            width: 8,
            height: 4,
        };
        const STRIDE: usize = 20;
        let mut glass = [0xdead_beef_u32; STRIDE * 16];
        let surface = kumo_graphics::Surface {
            width: 12,
            height: 6,
            stride: 12,
            format: kumo_graphics::XRGB8888,
        };
        let mut source = [0u32; 12 * 6];
        for y in 0..6 {
            for x in 0..12 {
                source[y * 12 + x] = if x < 8 && y < 4 {
                    0x0012_3456
                } else {
                    kumo_graphics::CLIP_POISON
                };
            }
        }
        let mut reads = 0;
        present_view(
            &view,
            STRIDE,
            surface,
            source.len() * 4,
            PixelOrder::Rgb,
            |index| {
                reads += 1;
                source[index]
            },
            |index, color| glass[index] = color,
        )
        .unwrap();
        assert_eq!(reads, 8 * 4);
        let expected = PixelOrder::Rgb.pixel(0x12, 0x34, 0x56);
        for y in 0..4 {
            for x in 0..8 {
                assert_eq!(glass[(4 + y) * STRIDE + 8 + x], expected);
            }
        }
        assert_eq!(glass[(4 + 4) * STRIDE + 8], 0xdead_beef);
        assert_eq!(glass[4 * STRIDE + 16], 0xdead_beef);
        assert_eq!(glass[3 * STRIDE + 8], 0xdead_beef);
        assert_eq!(glass[4 * STRIDE + 7], 0xdead_beef);
    }

    #[test]
    fn invalid_surfaces_never_read_or_write() {
        let view = kumo_graphics::View {
            x: 2,
            y: 2,
            width: 8,
            height: 8,
        };
        let mut glass = [0xdead_beef_u32; 16 * 16];
        let before = glass;
        let valid = kumo_graphics::Surface {
            width: 8,
            height: 8,
            stride: 8,
            format: kumo_graphics::XRGB8888,
        };
        for (surface, backing) in [
            (valid, 8 * 8 * 4 - 1),
            (kumo_graphics::Surface { format: 9, ..valid }, 4096),
            (kumo_graphics::Surface { width: 0, ..valid }, 4096),
            (kumo_graphics::Surface { stride: 1, ..valid }, 4096),
        ] {
            let mut reads = 0;
            assert_eq!(
                present_view(
                    &view,
                    16,
                    surface,
                    backing,
                    PixelOrder::Rgb,
                    |_| {
                        reads += 1;
                        0
                    },
                    |index, color| glass[index] = color,
                ),
                Err(kumo_graphics::Status::BadSurface)
            );
            assert_eq!(reads, 0);
            assert_eq!(glass, before);
        }
    }

    #[test]
    fn damage_presents_only_the_declared_rectangles() {
        let view = kumo_graphics::View {
            x: 8,
            y: 4,
            width: 8,
            height: 4,
        };
        const STRIDE: usize = 20;
        let mut glass = [0xdead_beef_u32; STRIDE * 16];
        let surface = kumo_graphics::Surface {
            width: 12,
            height: 6,
            stride: 12,
            format: kumo_graphics::XRGB8888,
        };
        let mut source = [kumo_graphics::CLIP_POISON; 12 * 6];
        let rect = kumo_graphics::Damage {
            x: 2,
            y: 1,
            width: 3,
            height: 2,
        };
        for y in 1..3 {
            for x in 2..5 {
                source[y * 12 + x] = 0x0012_3456;
            }
        }
        let mut reads = 0;
        present_damage(
            &view,
            STRIDE,
            surface,
            source.len() * 4,
            PixelOrder::Rgb,
            kumo_graphics::DamageSet::single(rect).unwrap(),
            |index| {
                reads += 1;
                source[index]
            },
            |index, color| glass[index] = color,
        )
        .unwrap();
        assert_eq!(reads, 3 * 2);
        let expected = PixelOrder::Rgb.pixel(0x12, 0x34, 0x56);
        for y in 1..3 {
            for x in 2..5 {
                assert_eq!(glass[(4 + y) * STRIDE + 8 + x], expected);
            }
        }
        let mut intact = 0;
        for y in 0..4 {
            for x in 0..8 {
                if !(2..5).contains(&x) || !(1..3).contains(&y) {
                    assert_eq!(glass[(4 + y) * STRIDE + 8 + x], 0xdead_beef);
                    intact += 1;
                }
            }
        }
        assert_eq!(intact, 8 * 4 - 6);
    }

    #[test]
    fn damage_clips_to_the_view_and_the_surface() {
        let view = kumo_graphics::View {
            x: 8,
            y: 4,
            width: 8,
            height: 4,
        };
        const STRIDE: usize = 20;
        let mut glass = [0xdead_beef_u32; STRIDE * 16];
        let surface = kumo_graphics::Surface {
            width: 12,
            height: 6,
            stride: 12,
            format: kumo_graphics::XRGB8888,
        };
        let mut source = [kumo_graphics::CLIP_POISON; 12 * 6];
        source[3 * 12 + 6] = 0x0012_3456;
        source[3 * 12 + 7] = 0x0012_3456;
        let rect = kumo_graphics::Damage {
            x: 6,
            y: 3,
            width: 10,
            height: 10,
        };
        let mut reads = 0;
        present_damage(
            &view,
            STRIDE,
            surface,
            source.len() * 4,
            PixelOrder::Rgb,
            kumo_graphics::DamageSet::single(rect).unwrap(),
            |index| {
                reads += 1;
                source[index]
            },
            |index, color| glass[index] = color,
        )
        .unwrap();
        assert_eq!(reads, 2);
        let expected = PixelOrder::Rgb.pixel(0x12, 0x34, 0x56);
        assert_eq!(glass[7 * STRIDE + 14], expected);
        assert_eq!(glass[7 * STRIDE + 15], expected);
        assert_eq!(glass[7 * STRIDE + 13], 0xdead_beef);
        assert_eq!(glass[8 * STRIDE + 14], 0xdead_beef);
    }

    #[test]
    fn clean_present_emits_only_the_damaged_view_spans() {
        let view = kumo_graphics::View {
            x: 8,
            y: 4,
            width: 8,
            height: 4,
        };
        let surface = kumo_graphics::Surface {
            width: 12,
            height: 6,
            stride: 12,
            format: kumo_graphics::XRGB8888,
        };
        const STRIDE: usize = 20;
        let mut spans = [(0usize, 0usize); 8];
        let mut count = 0;
        clean_present(
            &view,
            STRIDE,
            surface,
            kumo_graphics::DamageSet::FULL,
            |start, len| {
                spans[count] = (start, len);
                count += 1;
            },
        );
        assert_eq!(count, 4);
        for (index, y) in (4..8).enumerate() {
            assert_eq!(spans[index], (y * STRIDE + 8, 8));
        }

        let rect = kumo_graphics::DamageSet::single(kumo_graphics::Damage {
            x: 6,
            y: 3,
            width: 10,
            height: 10,
        })
        .unwrap();
        count = 0;
        clean_present(&view, STRIDE, surface, rect, |start, len| {
            spans[count] = (start, len);
            count += 1;
        });
        assert_eq!(count, 1);
        assert_eq!(spans[0], (7 * STRIDE + 8 + 6, 2));

        let outside = kumo_graphics::DamageSet::single(kumo_graphics::Damage {
            x: 20,
            y: 20,
            width: 2,
            height: 2,
        })
        .unwrap();
        count = 0;
        clean_present(&view, STRIDE, surface, outside, |_, _| count += 1);
        assert_eq!(count, 0);

        let wide = kumo_graphics::DamageSet::single(kumo_graphics::Damage {
            x: 0,
            y: 0,
            width: 12,
            height: 6,
        })
        .unwrap();
        count = 0;
        clean_present(&view, STRIDE, surface, wide, |start, len| {
            spans[count] = (start, len);
            count += 1;
        });
        assert_eq!(count, 4);
        assert!(spans[..count].iter().all(|&(_, len)| len == 8));
    }

    #[test]
    fn cursor_rectangles_union_and_clip_at_the_framebuffer() {
        let a = cursor_damage(10, 20);
        assert_eq!((a.width, a.height), (CURSOR_WIDTH, CURSOR_HEIGHT));
        let b = cursor_damage(4, 30);
        let union = union_damage(a, b);
        assert_eq!(
            union,
            kumo_graphics::Damage {
                x: 4,
                y: 20,
                width: 6 + CURSOR_WIDTH,
                height: 10 + CURSOR_HEIGHT,
            }
        );
        assert_eq!(clip_damage(union, 800, 600), Some(union));
        let edge = clip_damage(cursor_damage(796, 4), 800, 600);
        assert_eq!(
            edge,
            Some(kumo_graphics::Damage {
                x: 796,
                y: 4,
                width: 4,
                height: CURSOR_HEIGHT,
            })
        );
        assert_eq!(clip_damage(cursor_damage(800, 0), 800, 600), None);
    }

    #[test]
    fn draw_cursor_paints_the_mask_and_clips_at_the_edge() {
        const WIDTH: usize = 16;
        const HEIGHT: usize = 24;
        let mut glass = [0xdead_beef; WIDTH * HEIGHT];
        draw_cursor(14, 23, WIDTH, PixelOrder::Rgb, 12, 20, |at, color| {
            glass[at] = color
        });
        let white = PixelOrder::Rgb.pixel(0xff, 0xff, 0xff);
        let black = PixelOrder::Rgb.pixel(0, 0, 0);
        // Hot spot is the black outline; the body below it is white; transparent stays put.
        assert_eq!(glass[20 * WIDTH + 12], black);
        assert_eq!(glass[21 * WIDTH + 12], black);
        assert_eq!(glass[22 * WIDTH + 13], white);
        assert_eq!(glass[20 * WIDTH + 14], 0xdead_beef);
        // The sprite is clipped at the right and bottom edges: no writes outside the array.
        assert_eq!(glass[23 * WIDTH + 15], 0xdead_beef);
    }

    #[test]
    fn copy_shadow_rect_copies_only_the_rectangle() {
        const STRIDE: usize = 8;
        let shadow: [u32; 48] = core::array::from_fn(|index| index as u32);
        let mut glass = [0u32; 48];
        let rect = kumo_graphics::Damage {
            x: 2,
            y: 1,
            width: 3,
            height: 2,
        };
        copy_shadow_rect(STRIDE, |at| shadow[at], rect, |at, pixel| glass[at] = pixel);
        assert_eq!(glass[1 * STRIDE + 2], 1 * STRIDE as u32 + 2);
        assert_eq!(glass[2 * STRIDE + 4], 2 * STRIDE as u32 + 4);
        assert_eq!(glass[0], 0);
        assert_eq!(glass[1 * STRIDE + 5], 0);
        assert_eq!(glass[3 * STRIDE + 2], 0);
    }

    #[test]
    fn repaint_band_rect_recomposes_background_chrome_and_content() {
        let Some(band) = kumo_graphics::band(800, 600) else {
            return;
        };
        const STRIDE: usize = 800;
        let view = band.views[0];
        let chrome = PixelOrder::Rgb.pixel(0x5a, 0x8f, 0xc8);
        let surface = kumo_graphics::DEMO;
        let content = {
            let mut content = [None; kumo_graphics::VIEW_COUNT];
            content[0] = Some(surface);
            content
        };
        let mut pixels = [0u32; 16 * 16];
        let rect = kumo_graphics::Damage {
            x: view.x,
            y: view.y,
            width: 16,
            height: 16,
        };
        repaint_band_rect(
            &band,
            STRIDE,
            rect,
            &content,
            PixelOrder::Rgb,
            None,
            |_layer, at| {
                let lx = at % surface.stride as usize;
                let ly = at / surface.stride as usize;
                kumo_graphics::demo_pixel(lx as u32, ly as u32)
            },
            |at, color| {
                pixels[(at / STRIDE - view.y as usize) * 16 + at % STRIDE - view.x as usize] = color
            },
        );
        assert!(pixels.iter().all(|pixel| *pixel != 0));
        // The band background outside every view survives a rectangle over it.
        let outside = kumo_graphics::Damage {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        };
        let mut background = [0u32; 16];
        repaint_band_rect(
            &band,
            STRIDE,
            outside,
            &content,
            PixelOrder::Rgb,
            None,
            |_, _| 0,
            |at, color| background[(at / STRIDE) * 4 + at % STRIDE] = color,
        );
        let band_bg = PixelOrder::Rgb.pixel(0x16, 0x1b, 0x22);
        assert!(background.iter().all(|pixel| *pixel == band_bg));
        // One pixel of the view's chrome frame is the chrome colour, not background.
        let mut chrome_pixel = 0u32;
        repaint_band_rect(
            &band,
            STRIDE,
            kumo_graphics::Damage {
                x: view.x - 1,
                y: view.y,
                width: 1,
                height: 1,
            },
            &content,
            PixelOrder::Rgb,
            None,
            |_, _| 0,
            |_, color| chrome_pixel = color,
        );
        assert_eq!(chrome_pixel, chrome);
    }

    #[test]
    fn repaint_band_rect_highlights_the_focused_views_chrome() {
        let Some(band) = kumo_graphics::band(800, 600) else {
            return;
        };
        const STRIDE: usize = 800;
        let content = [None; kumo_graphics::VIEW_COUNT];
        let view = band.views[0];
        let chrome = kumo_graphics::Damage {
            x: view.x - 1,
            y: view.y,
            width: 1,
            height: 1,
        };
        let mut highlighted = 0u32;
        repaint_band_rect(
            &band,
            STRIDE,
            chrome,
            &content,
            PixelOrder::Rgb,
            Some(0),
            |_, _| 0,
            |_, color| highlighted = color,
        );
        assert_eq!(highlighted, PixelOrder::Rgb.pixel(0xf0, 0xb0, 0x40));
        let mut normal = 0u32;
        repaint_band_rect(
            &band,
            STRIDE,
            chrome,
            &content,
            PixelOrder::Rgb,
            None,
            |_, _| 0,
            |_, color| normal = color,
        );
        assert_eq!(normal, PixelOrder::Rgb.pixel(0x5a, 0x8f, 0xc8));
    }

    #[test]
    fn chrome_damage_expands_by_the_border_and_clamps_to_the_band() {
        let view = kumo_graphics::View {
            x: 10,
            y: 20,
            width: 100,
            height: 50,
        };
        assert_eq!(
            chrome_damage(&view, 90),
            kumo_graphics::Damage {
                x: 8,
                y: 18,
                width: 104,
                height: 54,
            }
        );
        let tall = kumo_graphics::View {
            x: 0,
            y: 0,
            width: 10,
            height: 200,
        };
        assert_eq!(chrome_damage(&tall, 90).height, 90);
        assert_eq!(chrome_damage(&tall, 90).x, 0);
    }

    #[test]
    fn blit_ascii_writes_the_glyph_coverage_and_clips() {
        let mut glass = [0u32; 16 * 40];
        blit_ascii(
            b"V0",
            40,
            16,
            40,
            PixelOrder::Rgb,
            0,
            0,
            0x00ff_ffff,
            |at, color| glass[at] = color,
        );
        let white = PixelOrder::Rgb.pixel(0xff, 0xff, 0xff);
        let lit = glass.iter().filter(|pixel| **pixel == white).count();
        assert!(lit > 8, "only {lit} glyph pixels");
        // A width of four clips the first cell and the whole second cell.
        blit_ascii(
            b"V0",
            4,
            16,
            40,
            PixelOrder::Rgb,
            0,
            0,
            0x00ff_ffff,
            |at, _| assert!(at % 40 < 4, "wrote outside the width"),
        );
    }

    #[test]
    fn blit_face_rasterizes_the_vendored_face_and_clips() {
        let mut glass = [0u32; 20 * 64];
        assert!(blit_face(
            b"V",
            64,
            20,
            64,
            PixelOrder::Rgb,
            0,
            0,
            0x00ff_ffff,
            |at, color| glass[at] = color
        ));
        let white = PixelOrder::Rgb.pixel(0xff, 0xff, 0xff);
        let ink = glass.iter().filter(|pixel| **pixel == white).count();
        assert!(ink > 8, "only {ink} face pixels");
        // A narrow framebuffer clips the outline instead of writing outside it.
        assert!(blit_face(
            b"V",
            4,
            20,
            64,
            PixelOrder::Rgb,
            0,
            0,
            0x00ff_ffff,
            |at, _| assert!(at % 64 < 4, "wrote outside the width"),
        ));
    }

    #[test]
    fn blend_ink_lerps_each_colour_byte_between_background_and_ink() {
        let background = PixelOrder::Rgb.pixel(0x16, 0x1b, 0x22);
        let white = PixelOrder::Rgb.pixel(0xff, 0xff, 0xff);
        assert_eq!(blend_ink(background, white, 0.0), background);
        assert_eq!(blend_ink(background, white, 1.0), white);
        let half = blend_ink(background, white, 0.5);
        let red = (half >> 16) & 0xff;
        let green = (half >> 8) & 0xff;
        let blue = half & 0xff;
        assert!((0x16..=0xff).contains(&red) && red > 0x16 && red < 0xff);
        assert!((0x1b..=0xff).contains(&green) && green > 0x1b && green < 0xff);
        assert!((0x22..=0xff).contains(&blue) && blue > 0x22 && blue < 0xff);
    }

    #[test]
    fn blit_face_alpha_blends_against_the_glass_and_never_darkens() {
        let background = PixelOrder::Rgb.pixel(0x16, 0x1b, 0x22);
        let mut glass = [background; 20 * 64];
        let snapshot = glass;
        assert!(blit_face_alpha(
            b"V",
            64,
            20,
            64,
            PixelOrder::Rgb,
            0,
            0,
            0x00ff_ffff,
            |at| snapshot[at],
            |at, color| glass[at] = color,
        ));
        let white = PixelOrder::Rgb.pixel(0xff, 0xff, 0xff);
        let mut partial = 0;
        for pixel in glass {
            if pixel == background {
                continue;
            }
            for shift in [0u32, 8, 16] {
                let channel = (pixel >> shift) & 0xff;
                let floor = (background >> shift) & 0xff;
                assert!(channel >= floor, "blend darkened a channel");
            }
            if pixel != white {
                partial += 1;
            }
        }
        assert!(partial > 8, "only {partial} partially covered pixels");
    }

    #[test]
    fn fill_rect_paints_and_clips_at_the_framebuffer() {
        let mut glass = [0u32; 8 * 8];
        fill_rect(
            8,
            8,
            8,
            kumo_graphics::Damage {
                x: 6,
                y: 6,
                width: 4,
                height: 4,
            },
            0x0012_3456,
            |at, color| glass[at] = color,
        );
        assert_eq!(glass[6 * 8 + 6], 0x0012_3456);
        assert_eq!(glass[7 * 8 + 7], 0x0012_3456);
        assert_eq!(glass[5 * 8 + 6], 0);
        assert_eq!(glass[6 * 8 + 5], 0);
    }

    #[test]
    fn empty_damage_is_the_whole_surface() {
        let view = kumo_graphics::View {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        };
        let surface = kumo_graphics::Surface {
            width: 4,
            height: 4,
            stride: 4,
            format: kumo_graphics::XRGB8888,
        };
        let source = [0x0012_3456_u32; 16];
        let mut full = [0u32; 16];
        present_damage(
            &view,
            4,
            surface,
            source.len() * 4,
            PixelOrder::Rgb,
            kumo_graphics::DamageSet::FULL,
            |index| source[index],
            |index, color| full[index] = color,
        )
        .unwrap();
        let mut reference = [0u32; 16];
        present_view(
            &view,
            4,
            surface,
            source.len() * 4,
            PixelOrder::Rgb,
            |index| source[index],
            |index, color| reference[index] = color,
        )
        .unwrap();
        assert_eq!(full, reference);
    }

    #[test]
    fn two_views_stay_independent() {
        let views = [
            kumo_graphics::View {
                x: 0,
                y: 0,
                width: 4,
                height: 4,
            },
            kumo_graphics::View {
                x: 8,
                y: 0,
                width: 4,
                height: 4,
            },
        ];
        const STRIDE: usize = 16;
        let mut glass = [0xdead_beef_u32; STRIDE * 16];
        let surface = kumo_graphics::Surface {
            width: 4,
            height: 4,
            stride: 4,
            format: kumo_graphics::XRGB8888,
        };
        let red = [0x00ff_0000_u32; 16];
        present_view(
            &views[0],
            STRIDE,
            surface,
            red.len() * 4,
            PixelOrder::Rgb,
            |index| red[index],
            |index, color| glass[index] = color,
        )
        .unwrap();
        assert_eq!(glass[8], 0xdead_beef);
        let blue = [0x0000_00ff_u32; 16];
        present_view(
            &views[1],
            STRIDE,
            surface,
            blue.len() * 4,
            PixelOrder::Rgb,
            |index| blue[index],
            |index, color| glass[index] = color,
        )
        .unwrap();
        assert_eq!(glass[0], PixelOrder::Rgb.pixel(0xff, 0, 0));
        assert_eq!(glass[8], PixelOrder::Rgb.pixel(0, 0, 0xff));
    }

    #[test]
    fn console_text_stays_below_the_band() {
        const WIDTH: usize = 32;
        const HEIGHT: usize = 64;
        const BAND: usize = 16;
        let mut glass = [0xdead_beef_u32; WIDTH * HEIGHT + 1];
        let mut shadow = [0u32; WIDTH * HEIGHT];
        let mut con = unsafe {
            Console::new_shadowed(
                glass.as_mut_ptr().add(BAND * WIDTH),
                shadow.as_mut_ptr().add(BAND * WIDTH),
                WIDTH,
                HEIGHT - BAND,
                WIDTH,
                PixelOrder::Bgr,
            )
        };
        for _ in 0..12 {
            con.write(b"A\r\nB\r\nC\r\nD\r\nE\r\n");
        }
        assert!(glass[..BAND * WIDTH]
            .iter()
            .all(|pixel| *pixel == 0xdead_beef));
        assert_eq!(glass[WIDTH * HEIGHT], 0xdead_beef);
        // DESIGN/024: antialiased text need not contain a full-coverage pixel; any
        // non-background console pixel proves the text reached the glass. — TIMBERDOODLE
        assert!(glass[BAND * WIDTH..].iter().any(|&pixel| pixel != BG));
    }

    /// Assert that glyph-cell `(cx, cy)` holds exactly the bitmap for `ch`.
    fn assert_cell(buf: &[u32], ch: u8, cx: usize, cy: usize) {
        assert_cell_colors(buf, STRIDE, ch, cx, cy, FG, BG);
    }

    fn assert_cell_colors(
        buf: &[u32],
        stride: usize,
        ch: u8,
        cx: usize,
        cy: usize,
        foreground: u32,
        background: u32,
    ) {
        // DESIGN/024: the console blends the same coverage the face rasterizes.
        let coverage = font::face_coverage(ch).expect("the vendored face parses");
        for ry in 0..GLYPH_H {
            for rx in 0..GLYPH_W {
                let got = buf[(cy * GLYPH_H + ry) * stride + (cx * GLYPH_W + rx)];
                let want = blend_coverage(background, foreground, coverage[ry][rx]);
                assert_eq!(
                    got, want,
                    "pixel mismatch for {:?} at cell ({cx},{cy}) sub ({rx},{ry})",
                    ch as char
                );
            }
        }
    }

    fn assert_wide_cell(buf: &[u32], stride: usize, rows: &[u16; GLYPH_H], cx: usize, cy: usize) {
        // PLAN/016 C4-c: the bitmap scales into the whole double cell through area
        // coverage, so the oracle is the coverage blend, not the source bit. The scaler
        // itself is pinned by hand-computed weights in its own test. — TIMBERDOODLE
        for y in 0..GLYPH_H {
            for x in 0..2 * GLYPH_W {
                let want = blend_coverage(BG, FG, wide_pixel_coverage(rows, x, y));
                assert_eq!(
                    buf[(cy * GLYPH_H + y) * stride + cx * GLYPH_W + x],
                    want,
                    "pixel mismatch at cell ({cx},{cy}) sub ({x},{y})"
                );
            }
        }
    }

    #[test]
    fn wide_bitmap_coverage_weights_are_exact_five_to_four() {
        // Source pixel (0,0) spans subpixels [0,5) on both axes and output pixel (0,0)
        // spans [0,4): its 4x4 overlap is fully inked (255). (1,0) and (0,1) keep one
        // subpixel of the column or row (4 of 16 => (4*255+8)/16 = 64), (1,1) keeps one
        // subpixel (1 of 16 => 16), and pixels past the source edge see nothing.
        // — TIMBERDOODLE
        let mut corner = [0u16; GLYPH_H];
        corner[0] = 0x8000;
        assert_eq!(wide_pixel_coverage(&corner, 0, 0), 255);
        assert_eq!(wide_pixel_coverage(&corner, 1, 0), 64);
        assert_eq!(wide_pixel_coverage(&corner, 0, 1), 64);
        assert_eq!(wide_pixel_coverage(&corner, 1, 1), 16);
        assert_eq!(wide_pixel_coverage(&corner, 2, 0), 0);
        assert_eq!(wide_pixel_coverage(&corner, 0, 2), 0);
        // Blank and full sources hit the endpoints exactly.
        let blank = [0u16; GLYPH_H];
        assert!(
            (0..GLYPH_H).all(|y| (0..2 * GLYPH_W).all(|x| wide_pixel_coverage(&blank, x, y) == 0))
        );
        let full = [0xffffu16; GLYPH_H];
        assert!(
            (0..GLYPH_H).all(|y| (0..2 * GLYPH_W).all(|x| wide_pixel_coverage(&full, x, y) == 255))
        );
        // Area is conserved: the rounded coverage mass tracks ink * 255 * 25/16.
        let mut sample = [0u16; GLYPH_H];
        sample[3] = 0x8321;
        sample[9] = 0x0ff0;
        let ink: u32 = sample.iter().map(|bits| bits.count_ones()).sum();
        let total: u32 = (0..GLYPH_H)
            .map(|y| {
                (0..2 * GLYPH_W)
                    .map(|x| u32::from(wide_pixel_coverage(&sample, x, y)))
                    .sum::<u32>()
            })
            .sum();
        let expected = ink * 255 * 25 / 16;
        assert!(
            total.abs_diff(expected) <= 200,
            "coverage mass {total} vs {expected}"
        );
    }

    #[test]
    fn japanese_bitmap_and_mixed_cell_advances_are_exact() {
        const WIDTH: usize = 48;
        let mut buf = [BG; WIDTH * GLYPH_H];
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), WIDTH, GLYPH_H, WIDTH) };
        con.write("AあB".as_bytes());

        // Golden U+3042 rows from the existing Unifont asset, independent of
        // the new lookup and width-aware blitter. — KESTREL
        const HIRAGANA_A: [u16; GLYPH_H] = [
            0x0000, 0x0400, 0x0200, 0x02c0, 0x1f00, 0x0480, 0x0480, 0x07e0, 0x0d10, 0x1508, 0x2208,
            0x2608, 0x2a10, 0x1060, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
        ];
        assert_eq!(font::glyph('あ' as u32).rows, HIRAGANA_A);
        assert_cell_colors(&buf, WIDTH, b'A', 0, 0, FG, BG);
        assert_wide_cell(&buf, WIDTH, &HIRAGANA_A, 1, 0);
        // Output row 0 spans only source row 0, which is blank. — TIMBERDOODLE
        assert!((GLYPH_W..3 * GLYPH_W).all(|x| buf[x] == BG));
        assert_cell_colors(&buf, WIDTH, b'B', 3, 0, FG, BG);
        assert_eq!(con.col, 4);
    }

    #[test]
    fn japanese_and_ansi_repaint_survives_every_read_boundary() {
        const WIDTH: usize = 64;
        const HEIGHT: usize = 48;
        let bytes =
            "\x1b[?25l\x1b[H┏━━━━━━┓\r\n┃\x1b[31m日本語\x1b[0m┃\r\n┗━━━━━━┛\x1b[2;2H\x1b[?25h"
                .as_bytes();
        let mut expected = [BG; WIDTH * HEIGHT];
        let mut reference = unsafe { Console::new(expected.as_mut_ptr(), WIDTH, HEIGHT, WIDTH) };
        reference.write(bytes);
        for split in 0..=bytes.len() {
            let mut buf = [BG; WIDTH * HEIGHT];
            let mut con = unsafe { Console::new(buf.as_mut_ptr(), WIDTH, HEIGHT, WIDTH) };
            con.write(&bytes[..split]);
            con.write(&bytes[split..]);
            assert!(buf == expected, "split at byte {split}");
        }
        let mut buf = [BG; WIDTH * HEIGHT];
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), WIDTH, HEIGHT, WIDTH) };
        for &byte in bytes {
            con.write_byte(byte);
        }
        assert!(buf == expected);
        assert_eq!((con.col, con.row), (1, 1));
        assert!(con.cursor_drawn);
        con.write(b"\x1b[?25l");
        // Cursor hiding restores the wide glyph's first cell exactly. — KESTREL
        reference.write(b"\x1b[?25l");
        assert!(buf == expected);
    }

    #[test]
    fn malformed_utf8_cannot_hide_the_next_ascii_or_ansi_control() {
        // 24 cells wide, so the 23-column stream never wraps.
        const WIDTH: usize = 24 * GLYPH_W;
        let mut buf = [BG; WIDTH * GLYPH_H];
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), WIDTH, GLYPH_H, WIDTH) };
        con.write(&[
            0xe7, b'A', 0xed, 0xa0, 0x80, b'B', 0xf4, 0x90, 0x80, 0x80, b'C', 0xc0, 0xaf, b'D',
            0xe0, 0x80, 0xaf, b'E', 0xf0, 0x80, 0x80, 0xaf, b'F', 0xc3, 0xa9, b'G',
        ]);
        let mut expected = [BG; WIDTH * GLYPH_H];
        let mut reference = unsafe { Console::new(expected.as_mut_ptr(), WIDTH, GLYPH_H, WIDTH) };
        reference.write("�A�B�C��D�E�F�G".as_bytes());
        assert!(buf == expected);
        assert_eq!(con.col, 23);

        con.clear();
        con.write(b"\xe7\x1b[31mR");
        assert_cell_colors(&buf, WIDTH, b'R', 2, 0, 0x00aa_0000, BG);
        assert_eq!(con.parse_state, ParseState::Ground);
        assert_eq!(con.utf8.remaining, 0);

        con.clear();
        con.write(&[0xe7]);
        con.clear();
        con.write(b"A");
        assert_eq!(con.col, 1);
        assert_cell_colors(&buf, WIDTH, b'A', 0, 0, FG, BG);
    }

    #[test]
    fn wide_glyph_wraps_before_the_margin_and_scrolls_whole_rows() {
        let mut buf = fresh();
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };
        con.write("ABあ".as_bytes());
        assert_cell(&buf, b'A', 0, 0);
        assert_cell(&buf, b'B', 1, 0);
        assert_cell(&buf, b' ', 2, 0);
        assert_wide_cell(&buf, STRIDE, &font::glyph('あ' as u32).rows, 0, 1);
        con.write("日".as_bytes());
        assert_wide_cell(&buf, STRIDE, &font::glyph('あ' as u32).rows, 0, 0);
        assert_wide_cell(&buf, STRIDE, &font::glyph('日' as u32).rows, 0, 1);
        assert_eq!((con.col, con.row), (2, 1));
    }

    #[test]
    fn one_column_wide_glyph_never_touches_stride_padding_or_guards() {
        const STRIDE: usize = 16;
        const CANARY: u32 = 0x1234_5678;
        let mut buf = [CANARY; STRIDE * GLYPH_H + 16];
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), GLYPH_W, GLYPH_H, STRIDE) };
        for y in 0..GLYPH_H {
            buf[y * STRIDE + GLYPH_W..(y + 1) * STRIDE].fill(CANARY);
        }
        con.write("あ".as_bytes());
        for y in 0..GLYPH_H {
            assert!(buf[y * STRIDE + GLYPH_W..(y + 1) * STRIDE]
                .iter()
                .all(|&p| p == CANARY));
        }
        assert!(buf[STRIDE * GLYPH_H..].iter().all(|&p| p == CANARY));
        assert_eq!(con.col, 1);
    }

    #[test]
    fn missing_four_byte_scalar_is_one_visible_wide_glyph() {
        let mut buf = fresh();
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };
        con.write("🙂A".as_bytes());
        assert_eq!(con.col, 3);
        assert_wide_cell(&buf, STRIDE, &font::glyph(0xfffd).rows, 0, 0);
        assert_cell(&buf, b'A', 2, 0);
    }

    /// DESIGN/024: blend endpoints are exact, so erase and repaint can rely on them.
    #[test]
    fn a_preserving_console_leaves_the_picture_and_draws_over_it() {
        let mut buf = [0x1234_5678u32; W * H];
        let mut con = unsafe { Console::new_preserving(buf.as_mut_ptr(), W, H, STRIDE) };
        assert!(buf.iter().all(|&pixel| pixel == 0x1234_5678));
        con.write(b"A");
        assert_cell(&buf, b'A', 0, 0);
        // Only the written cell row is repainted; the rest keeps its picture.
        assert!(buf[GLYPH_H * STRIDE..]
            .iter()
            .all(|&pixel| pixel == 0x1234_5678));
    }

    #[test]
    fn the_shared_atlas_matches_per_draw_rasterization() {
        let mut atlas = [[[0u8; GLYPH_W]; GLYPH_H]; ATLAS_GLYPHS];
        assert!(fill_atlas(&mut atlas));
        for (index, ch) in (0x20u8..=0x7e).enumerate() {
            assert_eq!(
                atlas[index],
                font::face_coverage(ch).expect("the vendored face parses"),
                "atlas entry for {:?}",
                ch as char
            );
        }
    }

    #[test]
    fn an_atlas_console_renders_identically_to_a_per_draw_console() {
        let mut atlas = [[[0u8; GLYPH_W]; GLYPH_H]; ATLAS_GLYPHS];
        assert!(fill_atlas(&mut atlas));
        let shared_atlas: &'static [Coverage] = std::boxed::Box::leak(std::boxed::Box::new(atlas));
        let mut direct = fresh();
        let mut attached = fresh();
        let mut plain = unsafe { Console::new(direct.as_mut_ptr(), W, H, STRIDE) };
        let mut shared = unsafe { Console::new(attached.as_mut_ptr(), W, H, STRIDE) }
            .atlas_attached(shared_atlas);
        for text in [b"Aa0!".as_slice(), b"~? zz".as_slice()] {
            plain.write(text);
            shared.write(text);
        }
        assert!(direct == attached);
    }

    #[test]
    fn dirty_cells_track_writes_wide_glyphs_scrolls_and_clears() {
        let mut buf = fresh();
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };
        // The constructor's clear is the first damage; discard it.
        let _ = con.take_damage();
        con.write(b"A");
        assert_eq!(
            con.take_damage(),
            Some(kumo_graphics::Damage {
                x: 0,
                y: 0,
                width: GLYPH_W as u32,
                height: GLYPH_H as u32,
            })
        );
        assert_eq!(con.take_damage(), None);
        // A wide glyph at column 1 spans two cells.
        con.write("あ".as_bytes());
        assert_eq!(
            con.take_damage(),
            Some(kumo_graphics::Damage {
                x: GLYPH_W as u32,
                y: 0,
                width: 2 * GLYPH_W as u32,
                height: GLYPH_H as u32,
            })
        );
        // A scroll touches the whole grid.
        con.write(b"\r\n\r\nX");
        let scrolled = con.take_damage().expect("scroll damages the whole grid");
        assert_eq!((scrolled.x, scrolled.y), (0, 0));
        assert_eq!((scrolled.width, scrolled.height), (W as u32, H as u32));
        // So does a clear.
        con.clear();
        let full = con.take_damage().expect("clear damages the whole grid");
        assert_eq!((full.x, full.y), (0, 0));
        assert_eq!((full.width, full.height), (W as u32, H as u32));
    }

    #[test]
    fn coverage_blend_endpoints_are_exact() {
        for (bg, fg) in [
            (BG, FG),
            (0x0012_3456, 0x00ab_cdef),
            (0x00ff_ffff, 0x0000_0000),
        ] {
            assert_eq!(blend_coverage(bg, fg, 0), bg);
            assert_eq!(blend_coverage(bg, fg, 255), fg);
        }
    }

    /// DESIGN/024: face edges land strictly between the two cell colours.
    #[test]
    fn face_edges_blend_between_the_cell_colours() {
        let coverage = font::face_coverage(b'A').expect("the vendored face parses");
        let mut edge = None;
        for (y, row) in coverage.iter().enumerate() {
            for (x, &value) in row.iter().enumerate() {
                if value != 0 && value != 255 {
                    edge = Some((x, y, value));
                }
            }
        }
        let (x, y, value) = edge.expect("A carries an antialiased edge");
        let got = blend_coverage(BG, FG, value);
        assert_ne!(got, BG, "edge pixel collapsed to background at ({x},{y})");
        assert_ne!(got, FG, "edge pixel collapsed to foreground at ({x},{y})");
    }

    /// DESIGN/024: a cell repainted through different glyphs returns byte-identical.
    #[test]
    fn cell_repaint_is_byte_identical_through_the_blend() {
        let mut buf = fresh();
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };
        con.write(b"A");
        let first = buf;
        con.write(b"\rB");
        con.write(b"\rA");
        assert!(buf == first);
    }

    /// DESIGN/024: reverse video swaps the blend colours, keeping the same coverage.
    #[test]
    fn reverse_video_blends_against_swapped_colours() {
        let mut normal = fresh();
        let mut flipped = fresh();
        let mut plain = unsafe { Console::new(normal.as_mut_ptr(), W, H, STRIDE) };
        let mut reversed = unsafe { Console::new(flipped.as_mut_ptr(), W, H, STRIDE) };
        plain.write(b"R");
        reversed.write(b"\x1b[7mR");
        let coverage = font::face_coverage(b'R').expect("the vendored face parses");
        for (y, row) in coverage.iter().enumerate() {
            for (x, &value) in row.iter().enumerate() {
                assert_eq!(normal[y * STRIDE + x], blend_coverage(BG, FG, value));
                assert_eq!(flipped[y * STRIDE + x], blend_coverage(FG, BG, value));
            }
        }
    }

    #[test]
    fn new_clears_to_background() {
        let mut buf = fresh();
        buf[0] = 0xDEAD_BEEF;
        let _con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };
        assert!(buf.iter().all(|&p| p == BG));
    }

    #[test]
    fn renders_one_glyph_exactly() {
        let mut buf = fresh();
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };
        con.write(b"A");
        assert_cell(&buf, b'A', 0, 0);
        assert_cell(&buf, b' ', 1, 0);
    }

    #[test]
    fn newline_moves_to_next_row_column_zero() {
        let mut buf = fresh();
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };
        con.write(b"A\nB");
        assert_cell(&buf, b'A', 0, 0);
        assert_cell(&buf, b'B', 0, 1);
    }

    #[test]
    fn carriage_return_overwrites_from_column_zero() {
        let mut buf = fresh();
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };
        con.write(b"A\rB");
        assert_cell(&buf, b'B', 0, 0);
    }

    #[test]
    fn backspace_moves_left_so_space_can_erase() {
        let mut buf = fresh();
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };
        con.write(b"AB\x08 \x08C");
        assert_cell(&buf, b'A', 0, 0);
        assert_cell(&buf, b'C', 1, 0);
        assert_cell(&buf, b' ', 2, 0);
    }

    #[test]
    fn wraps_at_right_edge() {
        let mut buf = fresh();
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };
        con.write(b"123W");
        assert_cell(&buf, b'1', 0, 0);
        assert_cell(&buf, b'2', 1, 0);
        assert_cell(&buf, b'3', 2, 0);
        assert_cell(&buf, b'W', 0, 1);
    }

    #[test]
    fn non_printable_renders_tofu_question_mark() {
        let mut buf = fresh();
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };
        con.write(&[0x01]);
        assert_cell(&buf, b'?', 0, 0);
    }

    #[test]
    fn scrolls_when_cursor_falls_off_the_bottom() {
        let mut buf = fresh();
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };
        con.write(b"X\nY\n");
        assert_cell(&buf, b'Y', 0, 0);
        assert_cell(&buf, b' ', 0, 1);
        con.write(b"Z");
        assert_cell(&buf, b'Z', 0, 1);
    }

    #[test]
    fn ansi_home_and_erase_line_replace_instead_of_printing_escapes() {
        let mut buf = fresh();
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };
        con.write(b"ABC\nDEF");

        con.write(b"\x1b[HXY\x1b[0K");

        assert_cell(&buf, b'X', 0, 0);
        assert_cell(&buf, b'Y', 1, 0);
        assert_cell(&buf, b' ', 2, 0);
        assert_cell(&buf, b'D', 0, 1);
    }

    // A 5x4-cell screen for erase-in-display: room above, beside and below a cursor.
    const ED_W: usize = 5 * GLYPH_W;
    const ED_H: usize = 4 * GLYPH_H;

    /// A screen whose every cell holds a letter, `A` to `T` in reading order.
    fn full_screen(buf: &mut [u32; ED_W * ED_H]) -> Console {
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), ED_W, ED_H, ED_W) };
        con.write(b"ABCDE\r\nFGHIJ\r\nKLMNO\r\nPQRST");
        con
    }

    /// The cells of `buf` that still hold their `full_screen` letter, row by row (`.` = blank).
    fn cells(buf: &[u32; ED_W * ED_H]) -> [[u8; 5]; 4] {
        let mut out = [[b'.'; 5]; 4];
        for (row, line) in out.iter_mut().enumerate() {
            for (col, cell) in line.iter_mut().enumerate() {
                let letter = b'A' + (row * 5 + col) as u8;
                let coverage = font::face_coverage(letter).expect("the vendored face parses");
                let holds = (0..GLYPH_H).all(|ry| {
                    (0..GLYPH_W).all(|rx| {
                        buf[(row * GLYPH_H + ry) * ED_W + col * GLYPH_W + rx]
                            == blend_coverage(BG, FG, coverage[ry][rx])
                    })
                });
                let blank = (0..GLYPH_H).all(|ry| {
                    (0..GLYPH_W)
                        .all(|rx| buf[(row * GLYPH_H + ry) * ED_W + col * GLYPH_W + rx] == BG)
                });
                *cell = match (holds, blank) {
                    (true, _) => letter,
                    (false, true) => b'.',
                    _ => b'?',
                };
            }
        }
        out
    }

    #[test]
    fn the_kernel_shells_clear_blanks_every_cell_and_the_prompt_returns_home() {
        // `kernel/src/shell.rs` answers `clear` with ESC[2J then ESC[H; the prompt follows.
        let mut buf = [BG; ED_W * ED_H];
        let mut con = full_screen(&mut buf);
        con.write(b"\x1b[2J\x1b[H");
        assert_eq!(cells(&buf), [*b"....."; 4]);
        assert_eq!((con.col, con.row), (0, 0));
        con.write(b"P");
        assert_cell_colors(&buf, ED_W, b'P', 0, 0, FG, BG);
        assert_eq!((con.col, con.row), (1, 0));
    }

    #[test]
    fn busybox_and_ncurses_clear_sequences_blank_the_screen_at_any_read_split() {
        // busybox `clear` sends ESC[H ESC[J; ncurses `clear` adds ESC[2J and ESC[3J.
        for sequence in [&b"\x1b[H\x1b[J"[..], b"\x1b[H\x1b[2J\x1b[3J"] {
            for split in 0..=sequence.len() {
                let mut buf = [BG; ED_W * ED_H];
                let mut con = full_screen(&mut buf);
                con.write(&sequence[..split]);
                con.write(&sequence[split..]);
                assert_eq!(cells(&buf), [*b"....."; 4], "split at {split}");
                assert_eq!((con.col, con.row), (0, 0));
            }
        }
    }

    #[test]
    fn erase_below_and_above_keep_the_other_side_and_the_cursor() {
        let mut buf = [BG; ED_W * ED_H];
        let mut con = full_screen(&mut buf);
        con.write(b"\x1b[2;3H\x1b[0J");
        assert_eq!(cells(&buf), [*b"ABCDE", *b"FG...", *b".....", *b"....."]);
        assert_eq!((con.col, con.row), (2, 1));

        let mut buf = [BG; ED_W * ED_H];
        let mut con = full_screen(&mut buf);
        con.write(b"\x1b[2;3H\x1b[1J");
        assert_eq!(cells(&buf), [*b".....", *b"...IJ", *b"KLMNO", *b"PQRST"]);
        assert_eq!((con.col, con.row), (2, 1));
    }

    #[test]
    fn erase_display_leaves_the_cursor_where_it_was() {
        let mut buf = [BG; ED_W * ED_H];
        let mut con = full_screen(&mut buf);
        con.write(b"\x1b[3;2H\x1b[2J");
        assert_eq!(cells(&buf), [*b"....."; 4]);
        assert_eq!((con.col, con.row), (1, 2));
        con.write(b"X");
        assert_cell_colors(&buf, ED_W, b'X', 1, 2, FG, BG);
    }

    #[test]
    fn relative_and_absolute_cursor_moves_clamp_at_the_edges() {
        // What a line editor repaints with (J978_r44_001): CUU/CUD/CUF/CUB, CNL/CPL, CHA, VPA.
        let mut buf = [BG; ED_W * ED_H];
        let mut con = full_screen(&mut buf);
        let steps: [(&[u8], (usize, usize)); 14] = [
            (b"\x1b[2;3H", (2, 1)),
            (b"\x1b[A", (2, 0)),
            (b"\x1b[9A", (2, 0)),
            (b"\x1b[2B", (2, 2)),
            (b"\x1b[9B", (2, 3)),
            (b"\x1b[C", (3, 3)),
            (b"\x1b[9C", (4, 3)),
            (b"\x1b[3D", (1, 3)),
            (b"\x1b[9D", (0, 3)),
            (b"\x1b[4G", (3, 3)),
            (b"\x1b[G", (0, 3)),
            (b"\x1b[2d", (0, 1)),
            (b"\x1b[2;3H\x1b[E", (0, 2)),
            (b"\x1b[2;3H\x1b[F", (0, 0)),
        ];
        for (sequence, expected) in steps {
            con.write(sequence);
            assert_eq!((con.col, con.row), expected, "{sequence:?}");
        }
        // Moves never touch a cell.
        assert_eq!(cells(&buf), [*b"ABCDE", *b"FGHIJ", *b"KLMNO", *b"PQRST"]);
    }

    #[test]
    fn save_and_restore_cursor_in_both_spellings_at_any_read_split() {
        for sequence in [
            &b"\x1b[2;4H\x1b7\x1b[H\x1b8"[..],
            b"\x1b[2;4H\x1b[s\x1b[H\x1b[u",
        ] {
            for split in 0..=sequence.len() {
                let mut buf = [BG; ED_W * ED_H];
                let mut con = full_screen(&mut buf);
                con.write(&sequence[..split]);
                con.write(&sequence[split..]);
                assert_eq!((con.col, con.row), (3, 1), "split at {split}");
                con.write(b"x");
                assert_eq!((con.col, con.row), (4, 1));
            }
        }
    }

    #[test]
    fn status_queries_queue_the_answers_a_vt_gives() {
        let mut buf = [BG; ED_W * ED_H];
        let mut con = full_screen(&mut buf);
        let mut out = [0u8; 64];
        assert_eq!(con.take_reply(&mut out), 0);
        // CPR is one-based row;col, the answer brush's prompt waits for.
        con.write(b"\x1b[3;2H\x1b[6n");
        let n = con.take_reply(&mut out);
        assert_eq!(&out[..n], b"\x1b[3;2R");
        assert_eq!(con.take_reply(&mut out), 0, "a reply is taken once");
        // Device status and primary device attributes, as the Linux VT answers them.
        con.write(b"\x1b[5n\x1b[c");
        let n = con.take_reply(&mut out);
        assert_eq!(&out[..n], b"\x1b[0n\x1b[?6c");
        // A short reader takes the head and leaves the rest in order.
        con.write(b"\x1b[6n");
        let mut two = [0u8; 2];
        assert_eq!(con.take_reply(&mut two), 2);
        let n = con.take_reply(&mut out);
        assert_eq!(&[&two[..], &out[..n]].concat(), b"\x1b[3;2R");
        // Queries never paint or move the cursor.
        assert_eq!(cells(&buf)[2], *b"KLMNO");
        assert_eq!((con.col, con.row), (1, 2));
    }

    #[test]
    fn a_full_reply_buffer_drops_whole_answers_never_halves() {
        let mut buf = [BG; ED_W * ED_H];
        let mut con = full_screen(&mut buf);
        con.write(b"\x1b[H");
        for _ in 0..16 {
            con.write(b"\x1b[6n");
        }
        let mut out = [0u8; 64];
        let n = con.take_reply(&mut out);
        assert_eq!(n % b"\x1b[1;1R".len(), 0);
        assert!(out[..n].chunks(6).all(|r| r == b"\x1b[1;1R"));
    }

    #[test]
    fn erasing_cells_that_are_already_blank_writes_and_presents_nothing() {
        // reedline ends every keystroke's repaint with ESC[J below an empty screen.
        let mut buf = [BG; ED_W * ED_H];
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), ED_W, ED_H, ED_W) };
        con.write(b"ab");
        let _ = con.take_damage();
        con.write(b"\x1b[2;1H\x1b[J");
        assert_eq!(
            con.take_damage(),
            None,
            "blank rows below the line stay untouched"
        );
        // Erasing ink still erases it, and presents exactly that row.
        con.write(b"\x1b[1;1H\x1b[J");
        let damage = con.take_damage().expect("the inked row is presented");
        assert_eq!((damage.y, damage.height), (0, GLYPH_H as u32));
        assert!(buf.iter().all(|&pixel| pixel == BG));
    }

    #[test]
    fn scroll_up_keeps_the_cursor_where_it_was() {
        let mut buf = [BG; ED_W * ED_H];
        let mut con = full_screen(&mut buf);
        con.write(b"\x1b[2;2H\x1b[S");
        assert_eq!((con.col, con.row), (1, 1));
        assert_eq!(cells(&buf)[3], *b".....");
    }

    #[test]
    fn erasing_saved_lines_leaves_the_visible_screen() {
        let mut buf = [BG; ED_W * ED_H];
        let mut con = full_screen(&mut buf);
        con.write(b"\x1b[3J");
        assert_eq!(cells(&buf), [*b"ABCDE", *b"FGHIJ", *b"KLMNO", *b"PQRST"]);
    }

    #[test]
    fn erased_cells_take_the_current_background_like_erase_line() {
        let mut buf = [BG; ED_W * ED_H];
        let mut con = full_screen(&mut buf);
        con.write(b"\x1b[44m\x1b[2J");
        let blue = con.ansi_color(4);
        assert!(buf.iter().all(|&pixel| pixel == blue));
    }

    #[test]
    fn deferred_console_keeps_glass_unchanged_and_restores_complete_terminal_state() {
        let mut glass = [0u32; ED_W * ED_H];
        let mut shadow = [0u32; ED_W * ED_H];
        let mut reference = [0u32; ED_W * ED_H];
        let mut con = unsafe {
            Console::new_shadowed(
                glass.as_mut_ptr(),
                shadow.as_mut_ptr(),
                ED_W,
                ED_H,
                ED_W,
                PixelOrder::Bgr,
            )
        };
        let mut expected = unsafe { Console::new(reference.as_mut_ptr(), ED_W, ED_H, ED_W) };
        con.write(b"before");
        expected.write(b"before");
        let frozen = glass;
        assert!(con.defer_output(true));
        assert!(con.defer_output(true));
        for bytes in [
            b"\r\nline1\r\nline2\r\nline3\r\nline4".as_slice(),
            b"\x1b[2J\x1b[H",
            b"UTF8 \xe4\xb8\xad\x1b[?25h\x1b[7m!\x1b[0m\x1b[K",
            b"\r\nlast",
        ] {
            con.write(bytes);
            expected.write(bytes);
            assert_eq!(glass, frozen);
        }
        assert!(!con.defer_output(false));
        assert_eq!(glass, reference);
        assert_eq!(shadow, reference);
        assert!(!con.defer_output(false));
        con.write(b"again");
        expected.write(b"again");
        assert_eq!(glass, reference);
    }
    #[test]
    fn consoles_without_a_separate_shadow_never_claim_deferred_output() {
        let mut glass = [0u32; ED_W * ED_H];
        let mut con = unsafe { Console::new(glass.as_mut_ptr(), ED_W, ED_H, ED_W) };
        assert!(!con.defer_output(true));
        con.write(b"live");
        assert!(glass.iter().any(|p| *p != BG));
        assert!(!con.defer_output(false));
    }

    /// The same bytes through an unshadowed console (the reference) and a shadowed one.
    fn shadowed_against_reference(
        bytes: &[u8],
    ) -> ([u32; ED_W * ED_H], [u32; ED_W * ED_H], [u32; ED_W * ED_H]) {
        let mut reference = [BG; ED_W * ED_H];
        let mut glass = [0x00ee_eeee; ED_W * ED_H];
        let mut shadow = [0x0012_3456; ED_W * ED_H];
        unsafe { Console::new(reference.as_mut_ptr(), ED_W, ED_H, ED_W) }.write(bytes);
        unsafe {
            Console::new_shadowed(
                glass.as_mut_ptr(),
                shadow.as_mut_ptr(),
                ED_W,
                ED_H,
                ED_W,
                PixelOrder::Bgr,
            )
        }
        .write(bytes);
        (reference, glass, shadow)
    }

    #[test]
    fn a_shadowed_console_paints_exactly_what_an_unshadowed_one_does() {
        // Text, colours, Japanese, a wrap, enough newlines to scroll twice, an erase and a
        // visible cursor: every drawing path (J554).
        let bytes = "AB\x1b[44mC\x1b[0mD\r\nあE\r\nFGHIJKL\r\nM\r\nN\r\nO\x1b[1;2H\x1b[0J\x1b[?25h"
            .as_bytes();
        let (reference, glass, shadow) = shadowed_against_reference(bytes);
        assert!(glass == reference);
        assert!(shadow == reference);
    }

    #[test]
    fn scrolling_and_the_cursor_never_read_the_glass() {
        let mut glass = [BG; ED_W * ED_H];
        let mut shadow = [BG; ED_W * ED_H];
        let mut con = unsafe {
            Console::new_shadowed(
                glass.as_mut_ptr(),
                shadow.as_mut_ptr(),
                ED_W,
                ED_H,
                ED_W,
                PixelOrder::Bgr,
            )
        };
        con.write(b"A\r\nB\r\nC\r\nD");
        // Scribble over the glass behind the console's back. Anything read from the glass
        // would carry the scribble along.
        glass.fill(0x00ab_cdef);
        con.write(b"\r\nE");
        let mut reference = [BG; ED_W * ED_H];
        unsafe { Console::new(reference.as_mut_ptr(), ED_W, ED_H, ED_W) }
            .write(b"A\r\nB\r\nC\r\nD\r\nE");
        assert!(glass == reference, "scroll copied out of the glass");

        glass.fill(0x00ab_cdef);
        con.write(b"\x1b[?25h\x1b[?25l");
        // Only the cursor's cell (column 1 after `E`) was drawn, inverted and restored, and
        // both from the shadow: it is the blank cell the shadow holds, not the scribble.
        assert_eq!((con.col, con.row), (1, 3));
        for y in 0..GLYPH_H {
            let start = (3 * GLYPH_H + y) * ED_W + GLYPH_W;
            assert!(glass[start..start + GLYPH_W]
                .iter()
                .all(|&pixel| pixel == BG));
        }
    }

    #[test]
    fn erase_to_end_after_a_full_row_preserves_its_last_cell() {
        let mut buf = fresh();
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };

        con.write(b"ABC\x1b[0K");

        assert_cell(&buf, b'C', 2, 0);
    }

    #[test]
    fn ansi_cursor_position_survives_split_channel_reads() {
        let mut buf = fresh();
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };

        con.write(b"\x1b[2;");
        con.write(b"3H");
        con.write(b"Z");

        assert_cell(&buf, b'Z', 2, 1);
        assert_eq!(con.parse_state, ParseState::Ground);
    }

    #[test]
    fn ansi_sgr_renders_kilo_colors_and_reverse_video() {
        let mut buf = fresh();
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };

        con.write(b"\x1b[31mR\x1b[34mB\x1b[0m\r\n\x1b[7mS\x1b[0m");

        assert_cell_colors(&buf, STRIDE, b'R', 0, 0, 0x00aa_0000, BG);
        assert_cell_colors(&buf, STRIDE, b'B', 1, 0, 0x0000_00aa, BG);
        assert_cell_colors(&buf, STRIDE, b'S', 0, 1, BG, FG);
    }

    #[test]
    fn extended_colour_sub_parameters_are_skipped_not_misread() {
        let mut buf = fresh();
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };

        // `7` and `0` here are colour indices, not reverse video and reset; `31` after a
        // complete `38;5;N` still applies.
        con.write(b"\x1b[31m\x1b[38;5;7mA\x1b[38;5;0;34mB\x1b[48;2;1;2;3mC");

        assert_cell_colors(&buf, STRIDE, b'A', 0, 0, 0x00aa_0000, BG);
        assert_cell_colors(&buf, STRIDE, b'B', 1, 0, 0x0000_00aa, BG);
        assert_cell_colors(&buf, STRIDE, b'C', 2, 0, 0x0000_00aa, BG);
    }

    #[test]
    fn ansi_palette_respects_rgb_framebuffer_byte_order() {
        let mut buf = fresh();
        let mut con = unsafe {
            Console::new_with_pixel_order(buf.as_mut_ptr(), W, H, STRIDE, PixelOrder::Rgb)
        };

        con.write(b"\x1b[31mR\x1b[34mB");

        assert_cell_colors(&buf, STRIDE, b'R', 0, 0, 0x0000_00aa, BG);
        assert_cell_colors(&buf, STRIDE, b'B', 1, 0, 0x00aa_0000, BG);
    }

    #[test]
    fn kilo_cursor_show_and_hide_is_a_reversible_overlay() {
        let mut buf = fresh();
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };

        con.write(b"\x1b[2;2H\x1b[?25h");
        for ry in 0..GLYPH_H {
            for rx in 0..GLYPH_W {
                assert_eq!(buf[(GLYPH_H + ry) * STRIDE + GLYPH_W + rx], 0x00ff_ffff);
            }
        }
        assert!(con.cursor_drawn);

        con.write(b"\x1b[?25l");
        assert_cell(&buf, b' ', 1, 1);
        assert!(!con.cursor_drawn);
    }

    #[test]
    fn excessive_csi_parameters_are_swallowed_without_wedging_text() {
        let mut buf = fresh();
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), W, H, STRIDE) };

        con.write(b"\x1b[1;2;3;4;5mA");

        assert_cell(&buf, b'A', 0, 0);
        assert_eq!(con.parse_state, ParseState::Ground);
    }

    #[test]
    fn kilo_repaint_transcript_produces_cells_not_escape_glyphs() {
        // Five columns by three rows of cells; the asserts address cells up to (4, 2).
        const KILO_W: usize = 5 * GLYPH_W;
        const KILO_H: usize = 3 * GLYPH_H;
        let mut buf = [BG; KILO_W * KILO_H];
        let mut con = unsafe { Console::new(buf.as_mut_ptr(), KILO_W, KILO_H, KILO_W) };

        for chunk in [
            b"\x1b[?25l\x1b[".as_slice(),
            b"Habc\x1b[39m\x1b[0K\r\n".as_slice(),
            b"\x1b[0K\x1b[7mSTAT \x1b[0m\r\n".as_slice(),
            b"\x1b[0Kok\x1b[1;2".as_slice(),
            b"H\x1b[?25h".as_slice(),
        ] {
            con.write(chunk);
        }
        assert!(con.cursor_drawn);
        con.write(b"\x1b[?25l");

        assert_cell_colors(&buf, KILO_W, b'a', 0, 0, FG, BG);
        assert_cell_colors(&buf, KILO_W, b'b', 1, 0, FG, BG);
        assert_cell_colors(&buf, KILO_W, b'c', 2, 0, FG, BG);
        assert_cell_colors(&buf, KILO_W, b' ', 4, 0, FG, BG);
        assert_cell_colors(&buf, KILO_W, b'S', 0, 1, BG, FG);
        assert_cell_colors(&buf, KILO_W, b'T', 1, 1, BG, FG);
        assert_cell_colors(&buf, KILO_W, b'o', 0, 2, FG, BG);
        assert_cell_colors(&buf, KILO_W, b'k', 1, 2, FG, BG);
    }

    //j711
    #[test]
    fn lane_narration_covers_exactly_the_first_three_presents() {
        assert!(present_is_narrated(0));
        assert!(present_is_narrated(1));
        assert!(present_is_narrated(2));
        assert!(!present_is_narrated(3));
        assert!(!present_is_narrated(4));
        assert!(!present_is_narrated(u32::MAX));
    }

    //j711
    #[test]
    fn every_existing_smoke_client_stays_fully_narrated() {
        // gfx-client presents 3 native frames; bmp-view, gfx-demo and gfx-hold present 1;
        // gfx-damage presents 2. The bound must not silence any of their records.
        for presented in 0..3 {
            assert!(present_is_narrated(presented));
        }
    }

    //j711
    #[test]
    fn a_hundred_frame_churn_run_narrates_three_lines_per_lane() {
        let narrated = (0..=100u32)
            .filter(|presented| present_is_narrated(*presented))
            .count();
        assert_eq!(narrated, 3);
    }
}
