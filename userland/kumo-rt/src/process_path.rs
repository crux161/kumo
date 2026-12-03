//J974_r41_001
//! Allocation-free path normalization shared with the native libc runtime owner.

pub const CWD_CAPACITY: usize = 255;
pub const UNINITIALIZED: isize = -1;
pub const BUFFER_TOO_SMALL: isize = -2;
pub const INVALID_PATH: isize = -3;

/// Normalize a path inside an absolute namespace root. No filesystem lookup or grant is made.
pub fn normalize_path(base: &[u8], path: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut len = 0;
    let mut push = |component: &[u8], len: &mut usize| -> Option<()> {
        match component {
            b"" | b"." => {}
            b".." => {
                while *len > 0 && out[*len - 1] != b'/' {
                    *len -= 1;
                }
                if *len > 0 {
                    *len -= 1;
                }
            }
            name => {
                let end = len.checked_add(1)?.checked_add(name.len())?;
                if end > out.len() {
                    return None;
                }
                out[*len] = b'/';
                out[*len + 1..end].copy_from_slice(name);
                *len = end;
            }
        }
        Some(())
    };
    if path.first() != Some(&b'/') {
        for component in base.split(|byte| *byte == b'/') {
            push(component, &mut len)?;
        }
    }
    for component in path.split(|byte| *byte == b'/') {
        push(component, &mut len)?;
    }
    if len == 0 {
        *out.first_mut()? = b'/';
        len = 1;
    }
    Some(len)
}
