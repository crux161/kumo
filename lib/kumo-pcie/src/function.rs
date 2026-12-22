//J987_r54_001
//! Any PCI function through its ECAM configuration page: identity, BARs, the capability list and
//! MSI-X. [`crate::endpoint`] is the strict NVMe-only probe; this is what a bus scan uses.

use crate::endpoint::{decode_bar, Bar, ConfigRead};

/// Configuration writes. Both registers written here are 16 bits wide and share a dword with
/// something else, and crosvm ignores an MSI-X control write of any other width.
pub trait ConfigWrite: ConfigRead {
    fn write16(&mut self, offset: u16, value: u16);
}

/// Bytes one function's configuration space spans in an ECAM window.
pub const CONFIG_LEN: u64 = 0x1000;
pub const DEVICES: u8 = 32;
pub const FUNCTIONS: u8 = 8;

const COMMAND: u16 = 0x04;
pub const COMMAND_MEMORY: u16 = 1 << 1;
pub const COMMAND_BUS_MASTER: u16 = 1 << 2;
pub const COMMAND_INTX_DISABLE: u16 = 1 << 10;
const STATUS_CAPABILITIES: u32 = 1 << 20;

const CAP_MSIX: u8 = 0x11;
const MSIX_ENABLE: u16 = 1 << 15;
const MSIX_FUNCTION_MASK: u16 = 1 << 14;

/// Where a function's page lies from the start of its bus, in an ECAM window.
pub const fn page_offset(device: u8, function: u8) -> u64 {
    ((device as u64) << 15) | ((function as u64) << 12)
}

/// A present type-0 function.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Function {
    pub vendor: u16,
    pub device: u16,
    pub multifunction: bool,
    /// Header type 0: a device with six BARs, not a bridge.
    pub endpoint: bool,
    pub bars: [u32; 6],
    capabilities: bool,
}

impl Function {
    /// `None` when nothing answers there.
    pub fn read(io: &mut impl ConfigRead) -> Option<Self> {
        let id = io.read32(0);
        if id as u16 == 0xffff || id as u16 == 0 {
            return None;
        }
        let header = (io.read32(0x0c) >> 16) as u8;
        let endpoint = header & 0x7f == 0;
        Some(Self {
            vendor: id as u16,
            device: (id >> 16) as u16,
            multifunction: header & 0x80 != 0,
            endpoint,
            bars: core::array::from_fn(|i| {
                if endpoint {
                    io.read32(0x10 + i as u16 * 4)
                } else {
                    0
                }
            }),
            capabilities: io.read32(COMMAND) & STATUS_CAPABILITIES != 0,
        })
    }

    /// The address firmware gave memory BAR `index`.
    pub fn memory_bar(&self, index: u8) -> Option<u64> {
        match decode_bar(&self.bars, index) {
            Ok(Bar::Memory { address, .. }) if address != 0 => Some(address),
            _ => None,
        }
    }

    /// Visit each standard capability as (ID, offset). The walk is bounded, so a looping list ends.
    pub fn capabilities<IO: ConfigRead>(
        &self,
        io: &mut IO,
        mut visit: impl FnMut(&mut IO, u8, u16),
    ) {
        if !self.capabilities {
            return;
        }
        let mut next = io.read32(0x34) as u8 & !3;
        for _ in 0..48 {
            if next < 0x40 {
                return;
            }
            let head = io.read32(u16::from(next));
            visit(io, head as u8, u16::from(next));
            next = (head >> 8) as u8 & !3;
        }
    }

    pub fn msix(&self, io: &mut impl ConfigRead) -> Option<Msix> {
        let mut found = None;
        self.capabilities(io, |io, id, offset| {
            if id == CAP_MSIX && offset <= 0xf4 && found.is_none() {
                let table = io.read32(offset + 4);
                found = Some(Msix {
                    offset,
                    entries: (io.read32(offset) >> 16 & 0x7ff) as u16 + 1,
                    table_bar: (table & 7) as u8,
                    table_offset: table & !7,
                });
            }
        });
        found
    }
}

/// Set and clear command-register bits; returns the register as it was.
pub fn update_command(io: &mut impl ConfigWrite, set: u16, clear: u16) -> u16 {
    let before = io.read32(COMMAND) as u16;
    io.write16(COMMAND, (before & !clear) | set);
    before
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Msix {
    offset: u16,
    pub entries: u16,
    pub table_bar: u8,
    pub table_offset: u32,
}

impl Msix {
    pub fn table_len(&self) -> u64 {
        u64::from(self.entries) * 16
    }

    /// Route table entry 0 to `address`/`data` through `table` (dword `index` of the table), mask
    /// every other entry, and switch the function to MSI-X. The function stays masked while the
    /// table changes, so no half-written message can be sent. Entry 0 is unmasked last, once the
    /// function is not: crosvm connects a vector only at that moment.
    pub fn enable_one(
        &self,
        io: &mut impl ConfigWrite,
        mut table: impl FnMut(usize, u32),
        address: u64,
        data: u32,
    ) {
        let at = self.offset + 2;
        let control = (io.read32(self.offset) >> 16) as u16;
        io.write16(at, control | MSIX_ENABLE | MSIX_FUNCTION_MASK);
        for entry in 0..usize::from(self.entries) {
            table(entry * 4 + 3, 1);
        }
        table(0, address as u32);
        table(1, (address >> 32) as u32);
        table(2, data);
        io.write16(at, (control | MSIX_ENABLE) & !MSIX_FUNCTION_MASK);
        table(3, 0);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    struct Config {
        words: [u32; 64],
        writes: Vec<(u16, u16)>,
    }

    impl ConfigRead for Config {
        fn read32(&mut self, offset: u16) -> u32 {
            self.words[usize::from(offset / 4)]
        }
    }

    impl ConfigWrite for Config {
        fn write16(&mut self, offset: u16, value: u16) {
            self.writes.push((offset, value));
            let shift = u32::from(offset % 4) * 8;
            let word = &mut self.words[usize::from(offset / 4)];
            *word = *word & !(0xffff << shift) | u32::from(value) << shift;
        }
    }

    fn device() -> Config {
        let mut words = [0; 64];
        words[0] = 0x1042_1af4;
        words[1] = 0x0010_0000;
        words[3] = 0x0080_0000;
        words[4 + 1] = 0xfebd_5000;
        words[4 + 4] = 0xfe00_000c;
        words[4 + 5] = 0x80;
        words[0x34 / 4] = 0x98;
        words[0x98 / 4] = 0x0001_8411;
        words[0x9c / 4] = 1;
        words[0x84 / 4] = 0x0000_0009;
        Config {
            words,
            writes: Vec::new(),
        }
    }

    #[test]
    fn reads_identity_and_both_bar_widths() {
        let function = Function::read(&mut device()).unwrap();
        assert_eq!((function.vendor, function.device), (0x1af4, 0x1042));
        assert!(function.multifunction && function.endpoint);
        assert_eq!(function.memory_bar(1), Some(0xfebd_5000));
        assert_eq!(function.memory_bar(4), Some(0x80_fe00_0000));
        for absent in [0, 2, 5, 6] {
            assert_eq!(function.memory_bar(absent), None);
        }
        let mut empty = device();
        empty.words[0] = u32::MAX;
        assert_eq!(Function::read(&mut empty), None);
    }

    #[test]
    fn a_looping_capability_list_ends() {
        let mut io = device();
        io.words[0x84 / 4] = 0x0000_9809;
        let function = Function::read(&mut io).unwrap();
        let mut visits = 0;
        function.capabilities(&mut io, |_, _, _| visits += 1);
        assert_eq!(visits, 48);
    }

    #[test]
    fn msix_is_masked_while_its_table_changes() {
        let mut io = device();
        let function = Function::read(&mut io).unwrap();
        let msix = function.msix(&mut io).unwrap();
        assert_eq!((msix.entries, msix.table_bar, msix.table_offset), (2, 1, 0));
        let mut table = [0xdead_beef; 8];
        msix.enable_one(&mut io, |i, v| table[i] = v, 0xfee0_0000, 0x32);
        assert_eq!(table[..4], [0xfee0_0000, 0, 0x32, 0]);
        assert_eq!(table[7], 1);
        assert_eq!(
            io.writes,
            [(0x9a, 0xc001), (0x9a, 0x8001)],
            "enabled and masked first, unmasked last"
        );
    }

    /// crosvm's rules (devices/src/pci/msix.rs): a vector is connected when its entry goes from
    /// masked to unmasked while the function is enabled and unmasked, and never afterwards.
    #[test]
    fn the_vector_is_connected_under_crosvms_rules() {
        use core::cell::RefCell;

        struct Model {
            control: u16,
            entry: [u32; 4],
            connected: Option<[u32; 3]>,
        }
        struct Port<'m>(&'m RefCell<Model>);
        impl ConfigRead for Port<'_> {
            fn read32(&mut self, offset: u16) -> u32 {
                assert_eq!(offset, 0x98);
                u32::from(self.0.borrow().control) << 16 | 0x8411
            }
        }
        impl ConfigWrite for Port<'_> {
            fn write16(&mut self, offset: u16, value: u16) {
                assert_eq!(offset, 0x9a);
                self.0.borrow_mut().control = value;
            }
        }

        let model = RefCell::new(Model {
            control: 0,
            entry: [0, 0, 0, 1],
            connected: None,
        });
        let msix = Msix {
            offset: 0x98,
            entries: 1,
            table_bar: 0,
            table_offset: 0,
        };
        msix.enable_one(
            &mut Port(&model),
            |index, value| {
                let mut model = model.borrow_mut();
                let was_masked = model.entry[3] & 1 != 0;
                model.entry[index] = value;
                if was_masked && model.entry[3] & 1 == 0 && model.control >> 14 == 2 {
                    model.connected = Some([model.entry[0], model.entry[1], model.entry[2]]);
                }
            },
            0xfee0_0000,
            0x32,
        );
        assert_eq!(model.borrow().connected, Some([0xfee0_0000, 0, 0x32]));
    }

    #[test]
    fn a_command_update_leaves_status_alone() {
        let mut io = device();
        io.words[1] = 0xf910_0400;
        assert_eq!(update_command(&mut io, COMMAND_MEMORY, 0), 0x400);
        assert_eq!(io.writes, [(4, 0x0402)]);
        assert_eq!(io.words[1] >> 16, 0xf910);
    }
}
