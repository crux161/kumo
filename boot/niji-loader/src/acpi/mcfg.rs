//J987_r54_001
//! The MCFG table: where PCI Express configuration space is memory-mapped (PCI Firmware
//! Specification 3.x §4.1.2).

use super::{read_u32, read_u64, AcpiError, DescriptionTable, SDT_HEADER_LEN};

/// The fixed header plus eight reserved bytes.
const MCFG_HEADER_LEN: usize = SDT_HEADER_LEN + 8;
const ALLOCATION_LEN: usize = 16;

/// One segment's window. Bus `start_bus` is at `base + (start_bus << 20)`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EcamWindow {
    pub base: u64,
    pub segment: u16,
    pub start_bus: u8,
    pub end_bus: u8,
}

/// The first allocation for `segment` in a checksum-valid MCFG; `Ok(None)` if it names none.
pub fn find_segment(bytes: &[u8], segment: u16) -> Result<Option<EcamWindow>, AcpiError> {
    let table = DescriptionTable::parse(bytes)?;
    if table.header().signature != *b"MCFG" {
        return Err(AcpiError::InvalidSdtSignature {
            expected: *b"MCFG",
            found: table.header().signature,
        });
    }
    let length = table.bytes().len();
    if length < MCFG_HEADER_LEN {
        return Err(AcpiError::InvalidLength {
            length,
            minimum: MCFG_HEADER_LEN,
        });
    }
    Ok(table.bytes()[MCFG_HEADER_LEN..]
        .chunks_exact(ALLOCATION_LEN)
        .map(|entry| {
            let buses = read_u32(entry, 8);
            EcamWindow {
                base: read_u64(entry, 0),
                segment: buses as u16,
                start_bus: (buses >> 16) as u8,
                end_bus: (buses >> 24) as u8,
            }
        })
        .find(|window| window.segment == segment && window.start_bus <= window.end_bus))
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    fn mcfg(entries: &[(u64, u16, u8, u8)]) -> Vec<u8> {
        let mut table = std::vec![0u8; MCFG_HEADER_LEN];
        table[..4].copy_from_slice(b"MCFG");
        table[8] = 1;
        for (base, segment, start, end) in entries {
            table.extend_from_slice(&base.to_le_bytes());
            table.extend_from_slice(&segment.to_le_bytes());
            table.extend_from_slice(&[*start, *end, 0, 0, 0, 0]);
        }
        let len = table.len() as u32;
        table[4..8].copy_from_slice(&len.to_le_bytes());
        let sum = table.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte));
        table[9] = 0u8.wrapping_sub(sum);
        table
    }

    #[test]
    fn finds_the_segment_and_its_buses() {
        let table = mcfg(&[(0x1000_0000, 1, 0, 3), (0xb000_0000, 0, 0, 255)]);
        assert_eq!(
            find_segment(&table, 0),
            Ok(Some(EcamWindow {
                base: 0xb000_0000,
                segment: 0,
                start_bus: 0,
                end_bus: 255,
            }))
        );
        assert_eq!(find_segment(&table, 2), Ok(None));
    }

    #[test]
    fn rejects_another_table_a_bad_sum_and_a_short_one() {
        let mut table = mcfg(&[(0xb000_0000, 0, 0, 255)]);
        table[50] ^= 1;
        assert!(matches!(
            find_segment(&table, 0),
            Err(AcpiError::InvalidChecksum(_))
        ));
        let mut other = mcfg(&[]);
        other[0] = b'X';
        other[9] = other[9].wrapping_sub(b'X' - b'M');
        assert!(matches!(
            find_segment(&other, 0),
            Err(AcpiError::InvalidSdtSignature { .. })
        ));
        assert!(find_segment(&table[..40], 0).is_err());
        assert_eq!(find_segment(&mcfg(&[]), 0), Ok(None));
    }
}
