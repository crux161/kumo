//J990_r58_001
//J992_r59_001
//J992_r60_001
//! Sora's hold on the virtio drivers (DESIGN/027 D4): it makes the memory each one shares with its
//! device, notices when one dies, resets the device before that memory is used for anything else,
//! and starts a new driver.
//!
//! A device keeps running when its driver dies: it may still be writing a disk read or a network
//! frame into the driver's memory. Sora's own handle keeps that memory out of the kernel's hands
//! until the device confirms a reset. If it never does, the memory is kept for good and the device
//! gets no other driver.
//!
//! What is lost with a driver: output on its way to the console, frames on the wire, the Baton
//! stream. Disk requests nobody answered fail in the filesystem server, which is replaced too.

use crate::{
    channel_create_pair, channel_read_with_handle, channel_write_with_handle, handle_close,
    handle_duplicate, handle_koid, log, notice, port_bind, port_create, port_unbind,
    process_exited_on, process_kill, reply_port, run_elf_threads, syscall_handle, Shared,
};
use alloc::vec::Vec;
use core::sync::atomic::Ordering;
use kumo_abi::{Errno, Handle, ProcessRunFlags, Rights};
use kumo_virtio::{block, device_features, ids, mapped::DmaGrant, net, RegisterIo};

/// How long a dead driver's process may take to be reaped, and a disk driver to offer its disk.
const PATIENCE_NS: u64 = 5_000_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Device {
    Disk,
    Console,
    Network,
    Socket,
}

const DEVICES: [Device; 4] = [
    Device::Disk,
    Device::Console,
    Device::Network,
    Device::Socket,
];

impl Device {
    fn driver(self) -> (&'static str, &'static [u8]) {
        match self {
            Self::Disk => (kumo_abi::DRV_VIRTIO_BLK_PATH, b"drv-virtio-blk"),
            Self::Console => (kumo_abi::DRV_VIRTIO_CONSOLE_PATH, b"drv-virtio-console"),
            Self::Network => (kumo_abi::DRV_VIRTIO_NET_PATH, b"drv-virtio-net"),
            Self::Socket => (kumo_abi::DRV_VIRTIO_VSOCK_PATH, b"drv-virtio-vsock"),
        }
    }

    /// The virtio device type.
    pub fn id(self) -> u32 {
        match self {
            Self::Disk => ids::BLOCK,
            Self::Console => ids::CONSOLE,
            Self::Network => ids::NETWORK,
            Self::Socket => ids::SOCKET,
        }
    }

    pub fn noun(self) -> &'static [u8] {
        match self {
            Self::Disk => b"block device",
            Self::Console => b"console",
            Self::Network => b"network device",
            Self::Socket => b"socket device",
        }
    }

    fn purpose(self) -> &'static [u8] {
        match self {
            Self::Disk => b" serves /dev/disk5s1\n",
            Self::Console => b" carries the terminal\n",
            Self::Network => b" serves frames\n",
            Self::Socket => b" reaches the host\n",
        }
    }

    /// Why a device offering these features, or not answering, will not do. A boot disk is a
    /// read-only virtio disk too; it is reset and otherwise left alone.
    pub fn refuse(self, offered: Option<u64>) -> Option<&'static [u8]> {
        let Some(features) = offered else {
            return Some(b"registers do not answer");
        };
        match self {
            _ if features & device_features::VERSION_1 == 0 => Some(b"legacy only"),
            Self::Disk if features & block::FEATURE_RO != 0 => Some(b"read-only disk"),
            Self::Network if features & net::FEATURE_MAC == 0 => Some(b"no address of its own"),
            _ => None,
        }
    }

    fn dma_len(self) -> Option<u64> {
        let len = match self {
            Self::Disk => kumo_virtio::blk::RegionLayout::new().map(|layout| layout.total_len),
            Self::Console => kumo_virtio::console::region_len(),
            Self::Network => kumo_virtio::net::region_len(),
            Self::Socket => kumo_virtio::vsock::region_len(),
        };
        len.ok().map(|len| len as u64)
    }
}

/// Where a device is.
#[derive(Clone, Copy)]
pub enum Place {
    #[cfg(target_arch = "x86_64")]
    Pci(crate::virtio_pci::Place),
    Mmio(crate::virtio_mmio::Place),
}

/// What a driver is started with: its Resource, and the frame that says what is in it.
pub type Grant = (Handle, Vec<u8>);

impl Place {
    /// Reset the device; true once it confirms that. No driver may be running.
    fn stop(&self) -> bool {
        let root = crate::root_resource();
        match *self {
            #[cfg(target_arch = "x86_64")]
            Self::Pci(place) => place.stop(root),
            Self::Mmio(place) => place.stop(root),
        }
    }

    pub fn grant(&self) -> Option<Grant> {
        let root = crate::root_resource();
        match *self {
            #[cfg(target_arch = "x86_64")]
            Self::Pci(place) => place
                .prepare(root)
                .map(|(resource, bootstrap)| (resource, bootstrap.encode().to_vec())),
            Self::Mmio(place) => place
                .prepare(root)
                .map(|(resource, bootstrap)| (resource, bootstrap.encode().to_vec())),
        }
    }
}

/// One running driver process and what Sora holds of it.
#[derive(Clone, Copy)]
struct Instance {
    process: Handle,
    koid: u64,
    /// Sora's end of the driver's channel.
    channel: Handle,
    /// Sora's handle to the memory the driver shares with its device.
    dma: Handle,
}

#[derive(Clone, Copy)]
struct Driver {
    place: Place,
    initrd: Handle,
    /// This driver's own watch, bound when each instance starts: a port bound only after a death
    /// can miss it.
    port: Handle,
    /// `None` while a dead one is being replaced.
    running: Option<Instance>,
    intensity: sora::RestartIntensity<3>,
    backoff: sora::RestartBackoff,
}

static DRIVERS: [Shared<Option<Driver>>; 4] =
    [const { Shared(core::cell::UnsafeCell::new(None)) }; 4];

fn cell(device: Device) -> &'static Shared<Option<Driver>> {
    &DRIVERS[device as usize]
}

/// Start the drivers of the virtio devices this machine has: the first usable one of each kind, on
/// PCI on amd64, and in the virtio-mmio window of a board that has one. Each driver gets a Resource
/// bounded to its device's registers and one interrupt line, and nothing else. The disk is storage
/// slot 5.
pub fn start_all(initrd: Handle) {
    let root = crate::root_resource();
    #[cfg(target_arch = "x86_64")]
    {
        let rsdp = crate::with_boot_info(|boot| boot.platform.acpi_rsdp).unwrap_or(0);
        // The bus is unmapped again before any driver runs: replacing one maps its own page there.
        let found = crate::virtio_pci::Bus::open(root, rsdp)
            .map(|bus| DEVICES.map(|device| bus.find(device)));
        for (device, found) in DEVICES.into_iter().zip(found.into_iter().flatten()) {
            if let Some((place, resource, bootstrap)) = found {
                let grant = (resource, bootstrap.encode().to_vec());
                start(initrd, device, Place::Pci(place), grant, b"PCI ");
            }
        }
    }
    if let Some(window) = crate::board().and_then(|board| board.spec().virtio_mmio) {
        let found = crate::virtio_mmio::find(root, window, DEVICES);
        for (device, place) in DEVICES.into_iter().zip(found) {
            let place = place.map(Place::Mmio);
            if let Some((place, grant)) = place.and_then(|place| Some((place, place.grant()?))) {
                start(initrd, device, place, grant, b"mmio ");
            }
        }
    }
}

/// Start the first driver of the device at `place` with `grant`, and connect it.
fn start(initrd: Handle, device: Device, place: Place, grant: Grant, bus: &[u8]) {
    let Some(port) = syscall_handle(port_create()) else {
        let _ = handle_close(grant.0);
        return;
    };
    let mut driver = Driver {
        place,
        initrd,
        port,
        running: None,
        intensity: sora::RestartIntensity::new(10_000_000_000),
        backoff: sora::RestartBackoff::new(50_000_000, 400_000_000),
    };
    driver.running = launch(&driver, device, grant);
    let Some(instance) = driver.running else {
        let _ = handle_close(port);
        return;
    };
    cell(device).set(Some(driver));
    crate::virtio_connected(device, instance.channel);
    log(&[
        b"virtio: ",
        bus,
        device.noun(),
        b"; ",
        device.driver().1,
        device.purpose(),
    ]
    .concat());
}

/// Run a driver process with its Resource and new memory, and watch it.
fn launch(driver: &Driver, device: Device, (resource, frame): Grant) -> Option<Instance> {
    let (path, name) = device.driver();
    let (ours, theirs) = channel_create_pair();
    let (Some(channel), Some(len)) = (syscall_handle(ours), device.dma_len()) else {
        let _ = handle_close(resource);
        log(b"virtio: control channel unavailable\n");
        return None;
    };
    let give = |frame: &[u8], handle: Handle| {
        let sent = channel_write_with_handle(channel, frame.as_ptr(), frame.len(), handle)
            == Errno::Ok.status();
        if !sent {
            let _ = handle_close(handle);
        }
        sent
    };
    let (vmo, phys) = kumo_rt::vmo_create_contiguous(len);
    let Some(dma) = syscall_handle(vmo) else {
        let _ = handle_close(resource);
        let _ = handle_close(channel);
        log(b"virtio: no DMA memory\n");
        return None;
    };
    let lent = syscall_handle(handle_duplicate(
        dma,
        Rights::READ | Rights::WRITE | Rights::TRANSFER,
    ));
    let flags = (ProcessRunFlags::ASYNC | ProcessRunFlags::TRANSFER_ARG2).bits();
    let mut kept = None;
    let started = give(&frame, resource)
        && lent.is_some_and(|lent| give(&DmaGrant { phys, len }.encode(), lent))
        && run_elf_threads(
            driver.initrd,
            path.as_bytes(),
            0,
            theirs,
            flags,
            name,
            0,
            Some(&mut kept),
        );
    let Some(process) = kept.filter(|_| started) else {
        let _ = handle_close(channel);
        let _ = handle_close(dma);
        log(b"virtio: driver start failed\n");
        return None;
    };
    let _ = port_bind(driver.port, process);
    for port in [reply_port(), crate::serve_port()].into_iter().flatten() {
        let _ = port_bind(port, process);
    }
    Some(Instance {
        process,
        koid: handle_koid(process),
        channel,
        dma,
    })
}

/// The serve loop's port now exists: watch every driver there, and replace any that died before.
pub fn attach_serve(port: Handle) {
    for device in DEVICES {
        if let Some(instance) = cell(device).get().and_then(|driver| driver.running) {
            let _ = port_bind(port, instance.process);
            check(device);
        }
    }
}

/// A port woke for `source`. True if that was a driver's death, which has been dealt with.
pub fn event(source: u64) -> bool {
    let dead = |device: &Device| {
        cell(*device)
            .get()
            .and_then(|driver| driver.running)
            .is_some_and(|instance| instance.koid == source)
    };
    let Some(device) = DEVICES.into_iter().find(dead) else {
        return false;
    };
    replace(device);
    true
}

/// Replace `device`'s driver if it has died, for whoever is about to rely on it. True if it had.
pub fn check(device: Device) -> bool {
    ended_within(device, 1_000) && {
        replace(device);
        true
    }
}

/// `device`'s driver closed its channel, so its end is near if it has not come: wait for it.
pub fn closed(device: Device) {
    if ended_within(device, PATIENCE_NS) {
        replace(device);
    }
}

fn ended_within(device: Device, ns: u64) -> bool {
    cell(device).get().is_some_and(|driver| {
        driver
            .running
            .is_some_and(|instance| process_exited_on(driver.port, instance.process, ns))
    })
}

/// `device`'s driver is dead. Make its device harmless, then start and connect another.
fn replace(device: Device) {
    let Some(mut driver) = cell(device).get() else {
        return;
    };
    let Some(mut dead) = driver.running.take() else {
        return;
    };
    // From here a stale wake for the dead process finds nothing.
    cell(device).set(Some(driver));
    let (_, name) = device.driver();
    let old_channel = dead.channel;
    loop {
        for port in [reply_port(), crate::serve_port()].into_iter().flatten() {
            let _ = port_unbind(port, dead.process);
            let _ = port_unbind(port, dead.channel);
        }
        let _ = handle_close(dead.process);
        if !driver.place.stop() {
            // `dead.dma` stays open on purpose.
            notice(&[
                b"virtio: ",
                name,
                b" died and its device does not confirm a reset; its memory is kept and it gets no new driver\n",
            ]);
            break;
        }
        notice(&[b"virtio: ", name, b" died; its device is reset\n"]);
        let _ = handle_close(dead.dma);
        #[cfg(feature = "fsd-crash-proof")]
        proof::watch_freed(device);
        // A start that fails without a process is another attempt against the same budget.
        let next = loop {
            if !driver.intensity.try_consume(kumo_rt::clock_get()) {
                break None;
            }
            let _ = kumo_rt::sleep_ns(driver.backoff.next_delay_ns());
            let started = driver
                .place
                .grant()
                .and_then(|grant| launch(&driver, device, grant));
            if started.is_some() {
                break started;
            }
        };
        let Some(instance) = next else {
            let _ = driver.place.stop();
            notice(&[
                b"virtio: ",
                name,
                b": giving up (restart intensity or resources exhausted); its device stays reset\n",
            ]);
            break;
        };
        driver.running = Some(instance);
        cell(device).set(Some(driver));
        if connect(device, &driver, instance) {
            notice(&[b"virtio: ", name, b" replaced\n"]);
            let _ = handle_close(old_channel);
            return;
        }
        // It never got as far as its first message.
        let _ = process_kill(instance.process);
        let _ = process_exited_on(driver.port, instance.process, PATIENCE_NS);
        let _ = handle_close(instance.channel);
        driver.running = None;
        cell(device).set(Some(driver));
        dead = instance;
    }
    cell(device).set(None);
    let _ = handle_close(driver.port);
    crate::virtio_lost(device);
    let _ = handle_close(old_channel);
}

/// Reset a device whose driver is dead. If this is false the device must be left alone for good:
/// asking it again can look like success (see [`kumo_virtio::reset`]).
pub fn reset(io: &mut impl RegisterIo) -> bool {
    #[cfg(feature = "fsd-crash-proof")]
    if let Some(stubborn) = proof::stubborn(io) {
        return kumo_virtio::reset(&mut { stubborn });
    }
    kumo_virtio::reset(io)
}

/// Put a replacement driver where the dead one was. A disk is only that once it is offered.
fn connect(device: Device, driver: &Driver, instance: Instance) -> bool {
    if device != Device::Disk {
        crate::virtio_connected(device, instance.channel);
        return true;
    }
    let mut frame = [0u8; drv_blk::MEDIA_READY_LEN];
    if !crate::wait_readable(instance.channel, PATIENCE_NS) {
        return false;
    }
    let (n, _) = channel_read_with_handle(instance.channel, frame.as_mut_ptr(), frame.len());
    let Some(ready) = frame.get(..n).and_then(drv_blk::MediaReady::decode) else {
        return false;
    };
    crate::virtio_connected(device, instance.channel);
    crate::virtio_disk_replaced(driver.initrd, instance.channel, ready);
    true
}

/// `virtio-kill`: end a driver on purpose, for `scripts/virtio-restart-smoke.py` and
/// `scripts/redoxfs-smoke.py`. Only in images built with `KUMO_REDOXPROBE=1`.
#[cfg(feature = "fsd-crash-proof")]
pub mod proof {
    use super::*;
    use core::sync::atomic::{AtomicBool, AtomicU8};
    use kumo_abi::VmarFlags;
    use kumo_virtio::mmio;

    static WATCH: AtomicBool = AtomicBool::new(false);
    static NEXT_RESET: AtomicU8 = AtomicU8::new(WORKS);
    const WORKS: u8 = 0;
    const WEDGED: u8 = 1;
    const HIDDEN: u8 = 2;

    /// A device that never hears its reset and so runs on. If it `hides` that, its status reads 0
    /// all the same, as crosvm's does.
    pub struct Stubborn<'a, IO> {
        io: &'a mut IO,
        hides: bool,
    }

    /// The device behind `io` made stubborn, if `virtio-kill` asked for that.
    pub fn stubborn<IO: RegisterIo>(io: &mut IO) -> Option<Stubborn<'_, IO>> {
        let next = NEXT_RESET.swap(WORKS, Ordering::Relaxed);
        (next != WORKS).then_some(Stubborn {
            io,
            hides: next == HIDDEN,
        })
    }

    impl<IO: RegisterIo> RegisterIo for Stubborn<'_, IO> {
        fn read32(&mut self, offset: u32) -> u32 {
            if self.hides && offset == mmio::STATUS {
                return 0;
            }
            self.io.read32(offset)
        }

        fn write32(&mut self, offset: u32, value: u32) {
            if offset != mmio::STATUS {
                self.io.write32(offset, value);
            }
        }
    }

    /// `virtio-kill <disk|console|net|socket> [armed|busy|wedged|hidden]`: `armed` first waits until the
    /// probe has files open, `busy` leaves slow reads with the disk and then watches the freed
    /// memory, `wedged` keeps the reset from the device, and `hidden` also has its status say it
    /// worked.
    pub fn kill(words: &[alloc::string::String]) -> bool {
        let device = match words.first().map(|word| word.as_str()) {
            Some("disk") => Device::Disk,
            Some("console") => Device::Console,
            Some("net") => Device::Network,
            Some("socket") => Device::Socket,
            _ => return false,
        };
        // Time for a driver that was only just started to get its device going.
        let _ = kumo_rt::sleep_ns(300_000_000);
        match words.get(1).map(|word| word.as_str()) {
            Some("armed") => {
                let slot = if crate::mounted(crate::Slot::Root).is_some() {
                    crate::Slot::Root
                } else {
                    crate::Slot::Media
                };
                if !crate::fsd_probe_armed(slot, b"/sh8c/armed", 0, None) {
                    return false;
                }
            }
            Some("busy") => {
                crate::leave_reads_queued();
                WATCH.store(true, Ordering::Relaxed);
            }
            Some("wedged") => NEXT_RESET.store(WEDGED, Ordering::Relaxed),
            Some("hidden") => NEXT_RESET.store(HIDDEN, Ordering::Relaxed),
            _ => {}
        }
        let running = || cell(device).get().and_then(|driver| driver.running);
        let Some(old) = running() else {
            return false;
        };
        if process_kill(old.process) != 0 || !ended_within(device, PATIENCE_NS) {
            return false;
        }
        notice(&[b"virtio-kill: ", device.driver().1, b" killed\n"]);
        replace(device);
        notice(&[
            b"virtio-kill: ",
            device.driver().1,
            if running().is_some() {
                b" runs again\n" as &[u8]
            } else {
                b" has no replacement\n"
            },
        ]);
        true
    }

    /// Take the memory just freed, as its next owner would, and see whether anything writes to it.
    pub fn watch_freed(device: Device) {
        const VA: u64 = kumo_rt::USER_WINDOW_BASE + 0x3f80_0000;
        if !WATCH.swap(false, Ordering::Relaxed) {
            return;
        }
        let len = device.dma_len().unwrap_or(0);
        let (vmo, phys) = kumo_rt::vmo_create_contiguous(len);
        let flags = (VmarFlags::READ | VmarFlags::WRITE).0;
        let Some(vmo) = syscall_handle(vmo) else {
            return log(b"virtio-kill: FAIL no memory to watch\n");
        };
        if kumo_rt::vmar_map(Handle(0), vmo, 0, VA, len, flags) != 0 {
            return log(b"virtio-kill: FAIL no memory to watch\n");
        }
        let _ = kumo_rt::sleep_ns(3_000_000_000);
        // SAFETY: mapped just above, for this function alone.
        let written =
            (0..len).filter(|at| unsafe { ((VA + at) as *const u8).read_volatile() } != 0);
        let line = alloc::format!(
            "virtio-kill: freed memory at {phys:#x}: {} bytes written by nobody\n",
            written.count()
        );
        notice(&[line.as_bytes()]);
        let _ = kumo_rt::vmar_unmap(VA, len);
        let _ = handle_close(vmo);
    }
}
