//J964_r30_001
//! Bounded image mappings: retain the image-header/FAT window while file data slides.

pub const IMAGE_WINDOW_LEN: u64 = 16 * 1024 * 1024;
pub const IMAGE_WINDOW_SLOTS: u64 = 2;

/// The fixed virtual slot, aligned VMO offset and bounded mapping length.
/// Slot zero retains the window containing the volume base; slot one holds other data.
/// Both alias the authoritative VMO, so writes and server restarts need no cache recovery.
/// — KESTREL
pub fn image_window(base: u64, len: u64, offset: u64) -> Option<(usize, u64, u64)> {
    if base >= len || offset >= len {
        return None;
    }
    let start = offset & !(IMAGE_WINDOW_LEN - 1);
    let prefix = base & !(IMAGE_WINDOW_LEN - 1);
    Some((
        usize::from(start != prefix),
        start,
        IMAGE_WINDOW_LEN.min(len - start),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternating_metadata_and_large_file_keeps_both_mappings() {
        let base = 3 * IMAGE_WINDOW_LEN + 512;
        let len = 12 * IMAGE_WINDOW_LEN;
        let mut mapped = [None; 2];
        let mut maps = 0;
        for _ in 0..1000 {
            for offset in [base + 4096, base + 6 * IMAGE_WINDOW_LEN] {
                let (slot, start, _) = image_window(base, len, offset).unwrap();
                if mapped[slot] != Some(start) {
                    maps += 1;
                    mapped[slot] = Some(start);
                }
            }
        }
        assert_eq!(maps, 2);
        let (slot, next, _) = image_window(base, len, base + 7 * IMAGE_WINDOW_LEN).unwrap();
        assert_eq!(slot, 1);
        mapped[slot] = Some(next);
        assert_eq!(mapped[0], Some(3 * IMAGE_WINDOW_LEN));
    }

    #[test]
    fn tail_bounds_and_window_boundaries() {
        let len = 2 * IMAGE_WINDOW_LEN + 4096;
        assert_eq!(image_window(512, len, 0), Some((0, 0, IMAGE_WINDOW_LEN)));
        assert_eq!(
            image_window(512, len, IMAGE_WINDOW_LEN),
            Some((1, IMAGE_WINDOW_LEN, IMAGE_WINDOW_LEN))
        );
        assert_eq!(
            image_window(512, len, len - 1),
            Some((1, 2 * IMAGE_WINDOW_LEN, 4096))
        );
        assert_eq!(image_window(512, len, len), None);
        assert_eq!(image_window(len, len, 0), None);
        assert_eq!(image_window(0, 0, 0), None);
        let (_, start, size) = image_window(0, u64::MAX, u64::MAX - 1).unwrap();
        assert_eq!(start.checked_add(size), Some(u64::MAX));
    }
}
