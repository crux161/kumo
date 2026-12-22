//J987_r54_001
//! Modern virtio over PCI (virtio 1.2 §4.1), behind the same [`RegisterIo`] the MMIO transport
//! uses: [`PciTransport`] answers virtio-mmio register offsets from the PCI structures, so feature
//! negotiation, queue activation and the block engine are shared unchanged.
//!
//! [`locate`] turns a function's capabilities into the one page range a driver needs. Whoever owns
//! configuration space maps nothing else for it; the MSI-X table in particular stays out of reach.

use crate::{device_status, ids, mmio, RegisterIo, RESET_POLL_LIMIT};
use kumo_pcie::endpoint::ConfigRead;
use kumo_pcie::function::{Function, Msix};

pub const VENDOR: u16 = 0x1af4;
/// Modern device IDs are this plus the virtio device type.
const MODERN_ID_BASE: u16 = 0x1040;
const CAP_VENDOR: u8 = 0x09;
const PAGE: u64 = 0x1000;

const COMMON_LEN: u32 = 56;
const DEVICE_FEATURE_SELECT: u32 = 0;
const DEVICE_FEATURE: u32 = 4;
const DRIVER_FEATURE_SELECT: u32 = 8;
const DRIVER_FEATURE: u32 = 12;
const DEVICE_STATUS: u32 = 20;
const CONFIG_GENERATION: u32 = 21;
const QUEUE_SELECT: u32 = 22;
const QUEUE_SIZE: u32 = 24;
const QUEUE_MSIX_VECTOR: u32 = 26;
const QUEUE_ENABLE: u32 = 28;
const QUEUE_NOTIFY_OFF: u32 = 30;
const QUEUE_DESC: u32 = 32;
const QUEUE_DRIVER: u32 = 40;
const QUEUE_DEVICE: u32 = 48;

/// Whether a function is a virtio block device, by either ID it can carry.
pub fn is_block(function: &Function) -> bool {
    is_device(function, ids::BLOCK, ids::TRANSITIONAL_BLOCK)
}

/// Whether a function is a virtio console, by either ID it can carry.
pub fn is_console(function: &Function) -> bool {
    is_device(function, ids::CONSOLE, ids::TRANSITIONAL_CONSOLE)
}

/// Whether a function is a virtio network device, by either ID it can carry.
pub fn is_net(function: &Function) -> bool {
    is_device(function, ids::NETWORK, ids::TRANSITIONAL_NETWORK)
}

/// Whether a function is a virtio socket device, by either ID it can carry.
pub fn is_vsock(function: &Function) -> bool {
    is_device(function, ids::SOCKET, ids::TRANSITIONAL_SOCKET)
}

fn is_device(function: &Function, modern: u32, transitional: u32) -> bool {
    function.endpoint
        && function.vendor == VENDOR
        && (function.device == MODERN_ID_BASE + modern as u16
            || function.device == transitional as u16)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LocateError {
    /// No common, notify, ISR or device structure: a legacy-only device.
    Missing,
    /// A structure's BAR is absent, or the structures are spread over several.
    Bar,
    /// A structure is too small or misaligned, or the range is unreasonable.
    Shape,
    /// The registers share a page with the MSI-X table, which a driver must not reach.
    MsixOverlap,
}

/// The driver's register window and where each structure lies in it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Layout {
    /// Page-aligned physical base and length.
    pub base: u64,
    pub len: u32,
    pub common: u32,
    pub notify: u32,
    pub notify_len: u32,
    pub notify_multiplier: u32,
    pub isr: u32,
    pub device: u32,
    pub device_len: u32,
}

/// Longest window a driver maps.
pub const MAX_WINDOW: u32 = 0x10_0000;

/// Find the four structures of a modern device and the smallest page range that holds them.
pub fn locate(
    io: &mut impl ConfigRead,
    function: &Function,
    msix: Option<&Msix>,
) -> Result<Layout, LocateError> {
    // Indexed by cfg_type 1..=4: common, notify, ISR, device. The first of each type counts.
    let mut found: [Option<(u8, u32, u32)>; 4] = [None; 4];
    let mut notify_multiplier = 0;
    function.capabilities(io, |io, id, offset| {
        if id != CAP_VENDOR || offset > 0xf0 {
            return;
        }
        let kind = (io.read32(offset) >> 24) as usize;
        if !(1..=4).contains(&kind) || found[kind - 1].is_some() {
            return;
        }
        let bar = io.read32(offset + 4) as u8;
        found[kind - 1] = Some((bar, io.read32(offset + 8), io.read32(offset + 12)));
        if kind == 2 && offset <= 0xec {
            notify_multiplier = io.read32(offset + 16);
        }
    });
    let [Some(common), Some(notify), Some(isr), Some(device)] = found else {
        return Err(LocateError::Missing);
    };
    let bar = common.0;
    if [notify, isr, device].iter().any(|part| part.0 != bar) {
        return Err(LocateError::Bar);
    }
    let bar_base = function.memory_bar(bar).ok_or(LocateError::Bar)?;
    if common.2 < COMMON_LEN
        || common.1 % 4 != 0
        || device.1 % 4 != 0
        || notify.1 % 2 != 0
        || notify.2 < 2
        || isr.2 == 0
    {
        return Err(LocateError::Shape);
    }
    let parts = [common, notify, isr, device];
    let start = parts
        .iter()
        .map(|part| u64::from(part.1))
        .min()
        .unwrap_or(0)
        & !(PAGE - 1);
    let end = parts
        .iter()
        .map(|part| u64::from(part.1) + u64::from(part.2))
        .max()
        .unwrap_or(0)
        .next_multiple_of(PAGE);
    if end - start > u64::from(MAX_WINDOW) || bar_base % PAGE != 0 {
        return Err(LocateError::Shape);
    }
    if let Some(msix) = msix.filter(|msix| msix.table_bar == bar) {
        let table = u64::from(msix.table_offset);
        if table < end && table + msix.table_len() > start {
            return Err(LocateError::MsixOverlap);
        }
    }
    let within = |at: u32| at - start as u32;
    Ok(Layout {
        base: bar_base.checked_add(start).ok_or(LocateError::Shape)?,
        len: (end - start) as u32,
        common: within(common.1),
        notify: within(notify.1),
        notify_len: notify.2,
        notify_multiplier,
        isr: within(isr.1),
        device: within(device.1),
        device_len: device.2,
    })
}

/// What Sora sends a driver with its Resource: the register window and its interrupt line.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Bootstrap {
    pub layout: Layout,
    pub irq: u32,
}

impl Bootstrap {
    pub const TAG: u8 = b'P';
    pub const LEN: usize = 1 + 8 + 9 * 4;

    pub fn encode(&self) -> [u8; Self::LEN] {
        let l = &self.layout;
        let mut frame = [0; Self::LEN];
        frame[0] = Self::TAG;
        frame[1..9].copy_from_slice(&l.base.to_le_bytes());
        let words = [
            l.len,
            l.common,
            l.notify,
            l.notify_len,
            l.notify_multiplier,
            l.isr,
            l.device,
            l.device_len,
            self.irq,
        ];
        for (at, word) in frame[9..].chunks_exact_mut(4).zip(words) {
            at.copy_from_slice(&word.to_le_bytes());
        }
        frame
    }

    pub fn decode(frame: &[u8]) -> Option<Self> {
        if frame.len() != Self::LEN || frame[0] != Self::TAG {
            return None;
        }
        let word = |i: usize| {
            let at = 9 + i * 4;
            u32::from_le_bytes([frame[at], frame[at + 1], frame[at + 2], frame[at + 3]])
        };
        let mut base = [0; 8];
        base.copy_from_slice(&frame[1..9]);
        let layout = Layout {
            base: u64::from_le_bytes(base),
            len: word(0),
            common: word(1),
            notify: word(2),
            notify_len: word(3),
            notify_multiplier: word(4),
            isr: word(5),
            device: word(6),
            device_len: word(7),
        };
        let fits = |at: u32, len: u32| at.checked_add(len).is_some_and(|end| end <= layout.len);
        (layout.len <= MAX_WINDOW
            && fits(layout.common, COMMON_LEN)
            && fits(layout.notify, layout.notify_len)
            && fits(layout.isr, 1)
            && fits(layout.device, layout.device_len))
        .then_some(Self {
            layout,
            irq: word(8),
        })
    }
}

/// Register accesses in the window, each at the width the virtio structure defines.
pub trait Window {
    fn read8(&mut self, offset: u32) -> u8;
    fn read16(&mut self, offset: u32) -> u16;
    fn read32(&mut self, offset: u32) -> u32;
    fn write8(&mut self, offset: u32, value: u8);
    fn write16(&mut self, offset: u32, value: u16);
    fn write32(&mut self, offset: u32, value: u32);
}

/// A virtio-mmio register file made of the PCI structures. It routes every queue it enables to
/// MSI-X table entry 0.
pub struct PciTransport<W> {
    window: W,
    layout: Layout,
    device_id: u32,
    /// The queue the queue registers name now.
    selected: usize,
    /// Where each enabled queue is notified.
    notify: [Option<u32>; MAX_QUEUES],
}

/// The most queues a driver here uses: a socket device's receive, transmit and event queues.
const MAX_QUEUES: usize = 3;

impl<W: Window> PciTransport<W> {
    pub fn new(window: W, layout: Layout, device_id: u32) -> Self {
        Self {
            window,
            layout,
            device_id,
            selected: 0,
            notify: [None; MAX_QUEUES],
        }
    }

    /// The features the device offers. Resets it before and after: this is for choosing a device,
    /// before any driver owns it.
    pub fn offered_features(&mut self) -> Option<u64> {
        self.reset()?;
        self.write32(mmio::STATUS, device_status::ACKNOWLEDGE);
        self.write32(
            mmio::STATUS,
            device_status::ACKNOWLEDGE | device_status::DRIVER,
        );
        let features = crate::read_device_features(self);
        self.reset()?;
        Some(features)
    }

    fn reset(&mut self) -> Option<()> {
        self.write32(mmio::STATUS, 0);
        (0..RESET_POLL_LIMIT)
            .any(|_| self.read32(mmio::STATUS) == 0)
            .then_some(())
    }

    fn enable_queue(&mut self) {
        let common = self.layout.common;
        if self.selected >= MAX_QUEUES {
            return;
        }
        self.window.write16(common + QUEUE_MSIX_VECTOR, 0);
        // A device that cannot take the vector reads back 0xffff. Leave the queue off then:
        // it would never interrupt, and `activate_block_queue` reports the refusal.
        if self.window.read16(common + QUEUE_MSIX_VECTOR) != 0 {
            return;
        }
        let index = u32::from(self.window.read16(common + QUEUE_NOTIFY_OFF));
        let Some(at) = index
            .checked_mul(self.layout.notify_multiplier)
            .filter(|at| {
                at.checked_add(2)
                    .is_some_and(|end| end <= self.layout.notify_len)
            })
        else {
            return;
        };
        self.notify[self.selected] = Some(self.layout.notify + at);
        self.window.write16(common + QUEUE_ENABLE, 1);
    }
}

/// The common-configuration offset of a queue address register, if `offset` is one.
fn queue_address(offset: u32) -> Option<u32> {
    Some(match offset {
        mmio::QUEUE_DESC_LOW => QUEUE_DESC,
        mmio::QUEUE_DESC_HIGH => QUEUE_DESC + 4,
        mmio::QUEUE_AVAIL_LOW => QUEUE_DRIVER,
        mmio::QUEUE_AVAIL_HIGH => QUEUE_DRIVER + 4,
        mmio::QUEUE_USED_LOW => QUEUE_DEVICE,
        mmio::QUEUE_USED_HIGH => QUEUE_DEVICE + 4,
        _ => return None,
    })
}

impl<W: Window> RegisterIo for PciTransport<W> {
    fn read32(&mut self, offset: u32) -> u32 {
        let common = self.layout.common;
        match offset {
            mmio::MAGIC_VALUE => mmio::MAGIC,
            mmio::VERSION => mmio::VERSION_MODERN,
            mmio::DEVICE_ID => self.device_id,
            mmio::VENDOR_ID => u32::from(VENDOR),
            mmio::DEVICE_FEATURES => self.window.read32(common + DEVICE_FEATURE),
            mmio::QUEUE_NUM_MAX => u32::from(self.window.read16(common + QUEUE_SIZE)),
            mmio::QUEUE_READY => u32::from(self.window.read16(common + QUEUE_ENABLE)),
            mmio::STATUS => u32::from(self.window.read8(common + DEVICE_STATUS)),
            // Reading the ISR byte also clears it. With MSI-X on, the device leaves it at zero.
            mmio::INTERRUPT_STATUS => u32::from(self.window.read8(self.layout.isr)),
            mmio::CONFIG_GENERATION => u32::from(self.window.read8(common + CONFIG_GENERATION)),
            config if config >= mmio::CONFIG => {
                let at = config - mmio::CONFIG;
                match at.checked_add(4) {
                    Some(end) if end <= self.layout.device_len => {
                        self.window.read32(self.layout.device + at)
                    }
                    _ => 0,
                }
            }
            _ => 0,
        }
    }

    fn write32(&mut self, offset: u32, value: u32) {
        let common = self.layout.common;
        if let Some(at) = queue_address(offset) {
            return self.window.write32(common + at, value);
        }
        match offset {
            mmio::DEVICE_FEATURES_SEL => {
                self.window.write32(common + DEVICE_FEATURE_SELECT, value);
            }
            mmio::DRIVER_FEATURES_SEL => {
                self.window.write32(common + DRIVER_FEATURE_SELECT, value);
            }
            mmio::DRIVER_FEATURES => self.window.write32(common + DRIVER_FEATURE, value),
            mmio::QUEUE_SEL => {
                self.selected = value as usize;
                self.window.write16(common + QUEUE_SELECT, value as u16);
            }
            mmio::QUEUE_NUM => self.window.write16(common + QUEUE_SIZE, value as u16),
            mmio::QUEUE_READY if value == 1 => self.enable_queue(),
            mmio::QUEUE_NOTIFY => {
                if let Some(at) = self.notify.get(value as usize).copied().flatten() {
                    self.window.write16(at, value as u16);
                }
            }
            mmio::STATUS => self.window.write8(common + DEVICE_STATUS, value as u8),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::{
        activate_block_queue, block, device_features, negotiate_writable_block, Error,
        SplitQueueMemory,
    };
    use std::vec::Vec;

    struct Config([u32; 64]);

    impl ConfigRead for Config {
        fn read32(&mut self, offset: u16) -> u32 {
            self.0[usize::from(offset / 4)]
        }
    }

    /// One virtio capability at `at`: type, BAR, offset, length, notify multiplier.
    fn capability(words: &mut [u32; 64], at: usize, next: u32, part: (u32, u32, u32, u32)) {
        words[at / 4] = part.0 << 24 | 0x14 << 16 | next << 8 | 0x09;
        words[at / 4 + 1] = part.1;
        words[at / 4 + 2] = part.2;
        words[at / 4 + 3] = part.3;
        words[at / 4 + 4] = 4;
    }

    /// crosvm's layout: everything in BAR 0, the MSI-X table at 0x6000.
    fn crosvm() -> Config {
        let mut words = [0; 64];
        words[0] = 0x1042_1af4;
        words[1] = 0x0010_0000;
        words[4] = 0xfe00_0000;
        words[0x34 / 4] = 0x40;
        capability(&mut words, 0x40, 0x54, (1, 0, 0, 56));
        capability(&mut words, 0x54, 0x68, (3, 0, 0x1000, 1));
        capability(&mut words, 0x68, 0x7c, (4, 0, 0x2000, 0x1000));
        capability(&mut words, 0x7c, 0x90, (2, 0, 0x3000, 0x1000));
        words[0x90 / 4] = 0x0000_0011;
        words[0x94 / 4] = 0x6000;
        Config(words)
    }

    fn place(mut io: Config) -> Result<Layout, LocateError> {
        let function = Function::read(&mut io).unwrap();
        assert!(is_block(&function));
        let msix = function.msix(&mut io);
        locate(&mut io, &function, msix.as_ref())
    }

    #[test]
    fn locates_the_registers_without_the_msix_table() {
        let layout = place(crosvm()).unwrap();
        assert_eq!((layout.base, layout.len), (0xfe00_0000, 0x4000));
        assert_eq!(
            (layout.common, layout.isr, layout.device, layout.notify),
            (0, 0x1000, 0x2000, 0x3000)
        );
        assert_eq!(layout.notify_multiplier, 4);
        let boot = Bootstrap { layout, irq: 0x32 };
        assert_eq!(Bootstrap::decode(&boot.encode()), Some(boot));
    }

    #[test]
    fn refuses_layouts_a_driver_cannot_be_given() {
        let mut overlap = crosvm();
        overlap.0[0x94 / 4] = 0x3800;
        assert_eq!(place(overlap), Err(LocateError::MsixOverlap));
        let mut split = crosvm();
        split.0[0x58 / 4] = 2;
        assert_eq!(place(split), Err(LocateError::Bar));
        let mut legacy = crosvm();
        legacy.0[0x34 / 4] = 0x90;
        assert_eq!(place(legacy), Err(LocateError::Missing));
        let mut short = crosvm();
        short.0[0x4c / 4] = 40;
        assert_eq!(place(short), Err(LocateError::Shape));
    }

    #[test]
    fn a_bootstrap_outside_its_window_is_refused() {
        let mut layout = place(crosvm()).unwrap();
        layout.device = 0x3800;
        let boot = Bootstrap { layout, irq: 0x32 };
        assert_eq!(Bootstrap::decode(&boot.encode()), None);
        assert_eq!(Bootstrap::decode(&[b'R'; 17]), None);
    }

    /// The register file of a crosvm-shaped device, checking every access width.
    struct Device {
        ram: Vec<u8>,
        features: u64,
        refuse_vector: bool,
        writes: Vec<(u32, u32)>,
    }

    impl Device {
        fn new(features: u64) -> Self {
            let mut ram = std::vec![0; 0x4000];
            ram[QUEUE_SIZE as usize] = 128;
            ram[QUEUE_NOTIFY_OFF as usize] = 3;
            ram[0x2000..0x2008].copy_from_slice(&0x1_0000_0002u64.to_le_bytes());
            Self {
                ram,
                features,
                refuse_vector: false,
                writes: Vec::new(),
            }
        }

        fn store(&mut self, offset: u32, bytes: &[u8], value: u32) {
            self.writes.push((offset, value));
            let at = offset as usize;
            self.ram[at..at + bytes.len()].copy_from_slice(bytes);
        }
    }

    impl Window for &mut Device {
        fn read8(&mut self, offset: u32) -> u8 {
            assert!([DEVICE_STATUS, CONFIG_GENERATION, 0x1000].contains(&offset));
            self.ram[offset as usize]
        }
        fn read16(&mut self, offset: u32) -> u16 {
            assert!((QUEUE_SELECT..QUEUE_DESC).contains(&offset) && offset % 2 == 0);
            u16::from_le_bytes([self.ram[offset as usize], self.ram[offset as usize + 1]])
        }
        fn read32(&mut self, offset: u32) -> u32 {
            if offset == DEVICE_FEATURE {
                return (self.features >> (32 * self.ram[0])) as u32;
            }
            assert!(offset >= 0x2000 && offset % 4 == 0);
            let at = offset as usize;
            u32::from_le_bytes(self.ram[at..at + 4].try_into().unwrap())
        }
        fn write8(&mut self, offset: u32, value: u8) {
            assert_eq!(offset, DEVICE_STATUS);
            self.store(offset, &[value], u32::from(value));
        }
        fn write16(&mut self, offset: u32, value: u16) {
            assert!((QUEUE_SELECT..QUEUE_DESC).contains(&offset) || offset >= 0x3000);
            let kept = if offset == QUEUE_MSIX_VECTOR && self.refuse_vector {
                0xffff
            } else {
                value
            };
            self.store(offset, &kept.to_le_bytes(), u32::from(value));
        }
        fn write32(&mut self, offset: u32, value: u32) {
            assert!(offset < 16 || (QUEUE_DESC..COMMON_LEN).contains(&offset));
            self.store(offset, &value.to_le_bytes(), value);
        }
    }

    fn activate(device: &mut Device) -> Result<(), Error> {
        let layout = place(crosvm()).unwrap();
        let mut io = PciTransport::new(device, layout, ids::BLOCK);
        let negotiated = negotiate_writable_block(&mut io)?;
        assert!(negotiated.supports_flush());
        let memory = SplitQueueMemory {
            device_addr: 0x1_2345_6000,
            len: 0x4000,
            preferred_size: 8,
        };
        activate_block_queue(&mut io, negotiated, 0, memory)?;
        assert_eq!(crate::blk::read_capacity(&mut io), 0x1_0000_0002);
        io.write32(mmio::QUEUE_NOTIFY, 0);
        Ok(())
    }

    const WRITABLE: u64 = device_features::VERSION_1 | block::FEATURE_FLUSH;

    #[test]
    fn the_shared_driver_code_runs_over_pci_structures() {
        let mut device = Device::new(WRITABLE);
        activate(&mut device).unwrap();
        let at = |offset: u32| device.writes.iter().position(|write| write.0 == offset);
        assert!(at(QUEUE_DESC + 4) < at(QUEUE_ENABLE) && at(QUEUE_DESC + 4).is_some());
        assert!(at(QUEUE_MSIX_VECTOR) < at(QUEUE_ENABLE));
        assert_eq!(device.ram[QUEUE_SIZE as usize], 8);
        assert_eq!(
            device.ram[32..40],
            0x1_2345_6000u64.to_le_bytes(),
            "descriptor table"
        );
        assert_eq!(
            device.writes.last(),
            Some(&(0x3000 + 3 * 4, 0)),
            "notified at queue_notify_off times the multiplier"
        );
    }

    #[test]
    fn a_refused_vector_or_wild_notify_offset_leaves_the_queue_off() {
        let mut device = Device::new(WRITABLE);
        device.refuse_vector = true;
        assert_eq!(activate(&mut device), Err(Error::QueueRejected));
        let mut device = Device::new(WRITABLE);
        device.ram[QUEUE_NOTIFY_OFF as usize + 1] = 0xff;
        assert_eq!(activate(&mut device), Err(Error::QueueRejected));
    }

    #[test]
    fn each_queue_is_notified_at_its_own_address() {
        let mut device = Device::new(WRITABLE);
        let layout = place(crosvm()).unwrap();
        let mut io = PciTransport::new(&mut device, layout, ids::CONSOLE);
        for queue in [0, 1] {
            io.window.ram[QUEUE_NOTIFY_OFF as usize] = 5 + queue as u8;
            io.write32(mmio::QUEUE_SEL, queue);
            io.write32(mmio::QUEUE_READY, 1);
        }
        io.write32(mmio::QUEUE_NOTIFY, 0);
        io.write32(mmio::QUEUE_NOTIFY, 1);
        io.write32(mmio::QUEUE_NOTIFY, 2);
        let notified: Vec<_> = device.writes.iter().filter(|w| w.0 >= 0x3000).collect();
        assert_eq!(notified, [&(0x3000 + 5 * 4, 0), &(0x3000 + 6 * 4, 1)]);
    }

    #[test]
    fn probing_features_leaves_the_device_reset() {
        let mut device = Device::new(WRITABLE | block::FEATURE_RO);
        let layout = place(crosvm()).unwrap();
        let features = PciTransport::new(&mut device, layout, ids::BLOCK).offered_features();
        assert_eq!(features, Some(WRITABLE | block::FEATURE_RO));
        assert_eq!(device.ram[DEVICE_STATUS as usize], 0);
    }
}
