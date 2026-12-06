#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]
//j734
//j742
//j754
//j756
//j778

extern crate alloc;

mod client;

use alloc::vec::Vec;
use core::fmt::{self, Write};
use drv_gpu::contain::{Containment, SessionNext};
//j734
//j743
use drv_gpu::{
    ack_cs_irqs, ack_group_events, await_job_irq, check_paint, classify_job_wait, clear_job_irqs,
    cs_irq_req, csf_doorbell, enable_as, enable_as0, first_stream, flush_page_tables, flush_range,
    init_global_interface, job_irq_csg, job_slot, job_wrapper, kumo_paint_data, kumo_paint_stream,
    latched_fault, latest_flush_id, map_range, mcu_boot, mmu_info, mmu_rawstat,
    paint_reference_checksum, power_l2, probe, program_group, program_queue, publish_insert,
    queue_extract, queue_insert, quiet_mmu, read_cs_control, read_cs_status, read_csg_control,
    read_fault_as, ring_offset, shared_region_contains, soft_reset, spin_store_stream, start_group,
    store_stream, surface_chunks, unmap_ranges, wake_stream, write_job_words, ClockIo, Completion,
    CompletionIo, CsControl, CsFeatures, CsgControl, Fault, Firmware, FirmwareMemory, GlbIo,
    GlobalInterface, GroupConfig, JobCall, JobWait, MmioIo, PageAttrs, ProbeError, ProbeIo,
    QueueConfig, QueueIface, ResetPath, SectionFlags, TableArena, TableMemory, UnmapRange,
    APERTURE_BASE, APERTURE_LEN, BOOTSTRAP_FIRMWARE, BOOTSTRAP_VIEW_CHANNEL,
    BOOTSTRAP_VIEW_SURFACE, CSF_SHARED_REGION_START, CSG_CONTROL_BASE, CSG_STREAM_CONTROL_OFFSET,
    CS_LINE_BYTES, GLB_DOORBELL, GLB_DOORBELL_REQ, GLB_PING_TIMEOUT_NS, GPU_VIEW,
    JOB_IRQ_GLOBAL_IF, KUMO_PAINT_BINARY_VA, KUMO_PAINT_DATA_VA, KUMO_PAINT_V10,
    KUMO_PAINT_WORKGROUPS, PAGE_SIZE, PAINT_BYTES, PAINT_HEIGHT, PAINT_STREAM_MAX, PAINT_SURFACE,
    PAINT_WIDTH, SPIN_STREAM_WORDS, SURFACE_CHUNK_BYTES, SYNC_STATUS_OFFSET,
};
use drv_gpu::{
    cs_control_mcu, queues_complete, QueueCounters, QueueJob, GROUP_QUEUES, QUEUE_SYNC_STRIDE,
};
use drv_gpu::{csg_pending_events, disable_as, range_unmapped, stop_group};
use kumo_abi::initrd::{
    find_entry, INITRD_ENTRY_LEN, INITRD_HEADER_LEN, INITRD_TABLE_MAX, MALI_FIRMWARE_PATH,
};
use kumo_abi::{sys::log_level, DevicePowerStatus, Errno, Handle, Status, VmarFlags};
use kumo_graphics::{Present, Reply, Status as PresentStatus, REPLY_LEN};

kumo_rt::entry!(main);

const MMIO_VA: u64 = 0x1100_0000;
/// The vendored image is 282624 bytes. The staging buffer lives in BSS, so the ELF loader maps it
/// zero-filled and the initrd does not carry it.
const FIRMWARE_MAX: usize = 320 * 1024;
/// Seven loadable sections need L0, L1, L2 and one L3 per 2 MiB region the image touches: nine
/// tables for the vendored image, with room to spare.
//j734
/// J734's second group adds AS2's four tables (L0-L3) to the nine for the image, AS1's and the
/// client's; eight more pages keep the old headroom.
// The client window needs one L3 per 2 MiB, even after churn visits every region.
// Add these to the resident firmware/two-group allowance. — KESTREL
//j754
// G7q-a: the heap window needs one L3 per 2 MiB too, so a full budget of heaps never runs the
// arena dry mid-map. — TIMBERDOODLE
const TABLE_ARENA_LEN: u64 = (24
    + (kumo_gpu::VA_END - kumo_gpu::VA_START) / (2 * 1024 * 1024)
    + (kumo_gpu::HEAP_VA_END - kumo_gpu::HEAP_VA_START) / (2 * 1024 * 1024))
    * PAGE_SIZE;
const MAX_SECTIONS: usize = 8;
/// The RK3588 arch timer runs at 24 MHz (the boot report's GIC/TIMER line and RESEARCH/009 §9.3);
/// the firmware's timers are expressed in 1024-tick units of it.
const GLB_TIMER_HZ: u32 = 24_000_000;
/// The group's structures in the MCU's address space (AS0): the queue's two interface pages and
/// the suspend buffer. The firmware confines host-supplied MCU addresses to its shared region
/// (RESEARCH/009 §7.8), so these live inside 0x0400_0000-0x07FF_FFFF, clear of the section the
/// image loads at the region's start. Metal (J584): an address outside the region truncated to
/// 0x0100_1000 and faulted writing the read-only firmware image. — TIMBERDOODLE
const MCU_IO_PAGES_VA: u64 = 0x0410_0000;
/// VK1-b (CRUX 2026-11-04: every bring-up programs three queues): queue `q`'s two interface
/// pages sit at `MCU_IO_PAGES_VA + q * 2` pages, so queue 0's are where they always were.
/// The suspend buffer follows all three, still clear of group B's pages.
const MCU_IO_LEN: u64 = GROUP_QUEUES as u64 * 2 * PAGE_SIZE;
const MCU_SUSPEND_VA: u64 = MCU_IO_PAGES_VA + MCU_IO_LEN;
const _: () = assert!(shared_region_contains(MCU_IO_PAGES_VA));
const _: () = assert!(shared_region_contains(MCU_SUSPEND_VA));
/// The group's own address space (AS1), one page each: the ring; the target words (the first
/// stream's at +0, wrapped job n's at +64n); the streams the §10.6 wrapper CALLs, one 64-byte
/// line per job; and the queue's sync object. All of it is GPU-uncached and no-execute, as
/// panthor maps its rings and sync objects.
const AS1_WORK_VA: u64 = 0x1000_0000;
const RING_SIZE: u64 = 0x1000;
const AS1_TARGET_VA: u64 = AS1_WORK_VA + PAGE_SIZE;
const AS1_STREAMS_VA: u64 = AS1_WORK_VA + 2 * PAGE_SIZE;
const AS1_SYNC_VA: u64 = AS1_WORK_VA + 3 * PAGE_SIZE;
/// VK1-b: queues 1 and 2 get a ring page each after the sync page; queue `q`'s sync object is
/// `q` lines into the sync page ([`QUEUE_SYNC_STRIDE`]).
const WORK_LEN: u64 = (3 + GROUP_QUEUES as u64) * PAGE_SIZE;
const fn ring_va(queue: u32) -> u64 {
    if queue == 0 {
        AS1_WORK_VA
    } else {
        AS1_WORK_VA + (3 + queue as u64) * PAGE_SIZE
    }
}
const fn queue_iface_of(queue: u32) -> QueueIface {
    QueueIface::at(MCU_IO_PAGES_VA + queue as u64 * 2 * PAGE_SIZE)
}
const fn queue_sync_va(queue: u32) -> u64 {
    AS1_SYNC_VA + queue as u64 * QUEUE_SYNC_STRIDE
}
const _: () = assert!(ring_va(GROUP_QUEUES as u32 - 1) + RING_SIZE <= AS1_WORK_VA + WORK_LEN);
const _: () =
    assert!(queue_sync_va(GROUP_QUEUES as u32 - 1) + QUEUE_SYNC_STRIDE <= AS1_SYNC_VA + PAGE_SIZE);
/// Two wrapped jobs: the second proves the ring advances past a wrapper and the sync object
/// counts rather than being set.
const WRAPPED_JOBS: u64 = 2;
const WRAPPED_VALUE_BASE: u32 = 0xC0DE_0000;
/// G5c-2: job 3 dispatches kumo_paint. Its stream sits 1 KiB into the streams page, clear of
/// the store jobs' lines; the target is its own 128 KiB in AS1, inside the same 2 MiB table as
/// the work buffer.
const PAINT_JOB: u64 = WRAPPED_JOBS + 1;
const PAINT_STREAM_VA: u64 = AS1_STREAMS_VA + 0x400;
const AS1_PAINT_VA: u64 = AS1_WORK_VA + 0x10_0000;
/// DESIGN/019's clip poison, never a value of the reference pattern.
const PAINT_POISON: u32 = 0x00FF_00FF;
const _: () = assert!(PAINT_STREAM_VA + (PAINT_STREAM_MAX as u64) * 8 <= AS1_SYNC_VA);
//j733
/// J733: job 4 spins on the command-stream processor while the driver edits AS1 live, so the edit
/// lands under a queue that is provably running (RESEARCH/017 §3.3.8; U3's flush-ID question
/// rides along). Its stream takes the streams page's third and fourth lines, its started marker
/// the target line after its own. The scratch page it maps and unmaps sits in the work buffer's
/// 2 MiB table, so no table is allocated, in a packed 32 KiB region nothing else uses.
/// — TIMBERDOODLE
const SPIN_JOB: u64 = PAINT_JOB + 1;
/// The last bring-up job; a client's signal points count on from its seqno.
const BRINGUP_JOBS: u64 = SPIN_JOB;
const SPIN_STREAM_VA: u64 = AS1_STREAMS_VA + 2 * CS_LINE_BYTES;
const SPIN_MARKER_VA: u64 = AS1_TARGET_VA + (SPIN_JOB + 1) * CS_LINE_BYTES;
const SPIN_STARTED: u32 = 0x5717_0004;
/// 2^18 decrements: ~170 ms at the ~660 ns per iteration metal measured at GPLL/6 (the first run's
/// 2^22 took 2.76 s), a thousand times the edit's ~0.1 ms, far below the firmware's ~13 s progress
/// timeout (2,560,000 x 1024 cycles at 198 MHz).
const SPIN_ITERATIONS: u32 = 1 << 18;
const SPIN_START_TIMEOUT_NS: u64 = 100_000_000;
const SPIN_TIMEOUT_NS: u64 = 5_000_000_000;
const AS1_SCRATCH_VA: u64 = AS1_WORK_VA + 0x18_0000;
const _: () = assert!(SPIN_STREAM_VA + (SPIN_STREAM_WORDS as u64) * 8 <= PAINT_STREAM_VA);
const _: () = assert!(SPIN_MARKER_VA + 4 <= AS1_STREAMS_VA);
const _: () = assert!(AS1_SCRATCH_VA >= AS1_PAINT_VA + PAINT_BYTES);
const _: () = assert!(AS1_SCRATCH_VA % 0x8000 == 0 && AS1_SCRATCH_VA < AS1_WORK_VA + 0x20_0000);
//j734
/// J734: a second group on CSG slot 1 in its own address space (AS2), raised only for the
/// cross-group half of the G8b gate and retired before the wrapped jobs. Its queue pages and
/// suspend buffer sit in AS0 just past group A's, inside the same 2 MiB table; its ring,
/// streams, target and sync object use AS1's layout at the same VAs in AS2, so nothing it
/// touches is reachable through AS1.
const B_SLOT: u32 = 1;
const B_AS: u32 = 2;
const B_IO_PAGES_VA: u64 = 0x0411_0000;
const B_SUSPEND_VA: u64 = B_IO_PAGES_VA + 2 * PAGE_SIZE;
const _: () = assert!(shared_region_contains(B_IO_PAGES_VA));
const _: () = assert!(shared_region_contains(B_SUSPEND_VA));
const _: () = assert!(B_IO_PAGES_VA >> 21 == MCU_IO_PAGES_VA >> 21);
/// Twice job 4's spin: B must outlast the AS1 edit and group A's whole store.
const B_SPIN_ITERATIONS: u32 = 1 << 19;
const B_STARTED: u32 = 0x5717_00B1;
const B_VALUE: u32 = 0xC0DE_00B1;
/// Group A's direct store while B spins: a target line past job 4's marker.
const A_CONCURRENT_VA: u64 = AS1_TARGET_VA + (SPIN_JOB + 2) * CS_LINE_BYTES;
const A_CONCURRENT_VALUE: u32 = 0xC0DE_00A1;
const _: () = assert!(A_CONCURRENT_VA + 4 <= AS1_STREAMS_VA);
const GROUP_STOP_TIMEOUT_NS: u64 = 100_000_000;
const GROUP_SLOT: u32 = 0;
const GROUP_AS: u32 = 1;
const GROUP_START_TIMEOUT_NS: u64 = 100_000_000;
const WORK_TIMEOUT_NS: u64 = 1_000_000_000;
//j756
/// How long a stall report waits for the firmware to refresh the stream status words.
const STATUS_UPDATE_TIMEOUT_NS: u64 = 10_000_000;
/// After the stream lands, how long the firmware's extract may take to catch up (polled).
const DRAIN_TIMEOUT_NS: u64 = 100_000_000;
const FIRST_WORK_VALUE: u32 = 0x00C0_FFEE;
const TILER_PRESENT_LO: u32 = 0x110;
const TILER_PRESENT_HI: u32 = 0x114;
/// RESEARCH/009 §4.3: `TILER_FEATURES` at GPU_CONTROL +0x00C, `[4:0]` a log2 bin size and
/// `[11:8]` the level count. Read-only, in the same powered block as the identity registers.
const TILER_FEATURES: u32 = 0x00C;
/// RESEARCH/009 §4.3: `TEXTURE_FEATURES[0..3]` at GPU_CONTROL +0x0B0..0x0BC. All four words
/// are read in the same powered block: element 0 is upstream's compressed-format mask and
/// AFRC gate, while elements 1..3 are attested verbatim and never decoded here. — TIMBERDOODLE
const TEXTURE_FEATURES_0: u32 = 0x0B0;
const TEXTURE_FEATURES_1: u32 = 0x0B4;
const TEXTURE_FEATURES_2: u32 = 0x0B8;
const TEXTURE_FEATURES_3: u32 = 0x0BC;
/// RESEARCH/009 §4.3: `CORE_FEATURES` at GPU_CONTROL +0x008, `[7:0]` the GPU variant upstream
/// derives to select its model table entry. Read-only, same powered block as the reads above.
const CORE_FEATURES: u32 = 0x008;
/// RESEARCH/009 §4.3: `THREAD_MAX_THREADS` at GPU_CONTROL +0x0A0,
/// `THREAD_MAX_WORKGROUP_SIZE` at +0x0A4 and `THREAD_FEATURES` at +0x0AC, whose `[21:0]`
/// field is registers per core and `[31:24]` maximum tasks per core. Read-only, in the same
/// powered block as the reads above; the upstream derivations are the consumer's. — TIMBERDOODLE
const THREAD_MAX_THREADS: u32 = 0x0A0;
const THREAD_MAX_WORKGROUP_SIZE: u32 = 0x0A4;
const THREAD_FEATURES: u32 = 0x0AC;
/// RESEARCH/009 §4.2/§15: `L2_FEATURES` at +0x004 and `MEM_FEATURES` at +0x010. Both are oracle
/// cells with expected [R] values (0x0712_0306 / 0x301) that have never been measured. Read-only,
/// in the same powered block, attested raw so one boot records them. — TIMBERDOODLE
const L2_FEATURES: u32 = 0x004;
const MEM_FEATURES: u32 = 0x010;
/// RESEARCH/009 §4.2/§4.3: `CSF_ID` at +0x01C carries the command-stream and MCU hardware
/// revisions; `GPU_REVID` at +0x280 and `COHERENCY_FEATURES` at +0x300 have no [R] value at all.
/// Read-only, same powered block, attested raw for the remaining §15 oracle cells. — TIMBERDOODLE
const CSF_ID: u32 = 0x01C;
const GPU_REVID: u32 = 0x280;
const COHERENCY_FEATURES: u32 = 0x300;

static mut FIRMWARE_IMAGE: [u8; FIRMWARE_MAX] = [0; FIRMWARE_MAX];

/// From G2a on the aperture is mapped writable Device memory: reset, L2 and MMU writes land here.
struct Device {
    resource: Handle,
    interrupt: Option<Handle>,
    port: Option<Handle>,
    timer: Option<Handle>,
}

/// One contiguous DMA allocation mapped Normal-NC into this process. The GPU sees `phys`; the CPU
/// writes through `va` with volatile stores only (the J539/J540 noalias lesson).
#[derive(Clone, Copy)]
struct Mapping {
    /// Kept open for the life of the allocation: the handle is what keeps the VMO (and the
    /// firmware's memory) alive; it is closed only by [`release_mapping`].
    handle: Handle,
    va: u64,
    phys: u64,
    /// The exact VMO length, so release can remove precisely this mapping. — TIMBERDOODLE
    len: u64,
}

fn map_contiguous(len: u64) -> Option<Mapping> {
    let (raw, phys) = kumo_rt::vmo_create_contiguous(len);
    let handle = valid_handle(raw)?;
    let (status, va) = kumo_rt::vmar_map_anywhere(
        handle,
        len,
        (VmarFlags::READ | VmarFlags::WRITE | VmarFlags::UNCACHED).0,
    );
    if status != 0 || va == 0 || va & (PAGE_SIZE - 1) != 0 {
        let _ = kumo_rt::handle_close(handle);
        return None;
    }
    Some(Mapping {
        handle,
        va,
        phys,
        len,
    })
}

/// Release the driver's side of one DMA allocation: remove the CPU mapping first, then close
/// the VMO handle. The client's granted duplicate is the client's own and is unaffected; the
/// caller must already have proved the GPU cannot reach `phys` (a cleared binding plus
/// `FLUSH_PT`, or a confirmed soft reset). — TIMBERDOODLE
fn release_mapping(mapping: Mapping) {
    let _ = kumo_rt::vmar_unmap(mapping.va, mapping.len);
    let _ = kumo_rt::handle_close(mapping.handle);
}

fn zero_mapping(mapping: &Mapping, len: u64) {
    for offset in 0..len {
        // SAFETY: byte inside the mapped DMA VMO.
        unsafe { ((mapping.va + offset) as *mut u8).write_volatile(0) };
    }
}

fn copy_mapping(mapping: &Mapping, bytes: &[u8]) {
    for (offset, byte) in bytes.iter().enumerate() {
        // SAFETY: byte inside the mapped DMA VMO.
        unsafe { ((mapping.va + offset as u64) as *mut u8).write_volatile(*byte) };
    }
}

/// Page-table access for the library's mapper: every physical address it asks about lies in the
/// arena's contiguous VMO, so a subtraction maps it into this process's uncached window.
struct TableDma {
    arena: Mapping,
}

impl TableMemory for TableDma {
    fn read64(&mut self, phys: u64) -> u64 {
        // SAFETY: as `write64`.
        unsafe { ((self.arena.va + (phys - self.arena.phys)) as *const u64).read_volatile() }
    }

    fn write64(&mut self, phys: u64, value: u64) {
        // SAFETY: the library only passes arena physical addresses, 8-byte aligned inside the VMO.
        unsafe { ((self.arena.va + (phys - self.arena.phys)) as *mut u64).write_volatile(value) };
    }
}

#[derive(Clone, Copy)]
struct Loaded {
    va: u64,
    len: u64,
    mapping: Mapping,
    flags: SectionFlags,
}

/// Handle-returning syscalls report failure as a negative status; 0 is never a valid handle.
fn valid_handle(raw: u64) -> Option<Handle> {
    if raw == 0 || (raw as i64) < 0 {
        None
    } else {
        Some(Handle(raw as u32))
    }
}

// SAFETY: every caller runs only after the aperture's Device mapping succeeded, and only uses
// fixed words inside the 2 MiB grant. — TIMBERDOODLE
fn read_aperture(offset: u32) -> u32 {
    unsafe { ((MMIO_VA + u64::from(offset)) as *const u32).read_volatile() }
}

// SAFETY: as `read_aperture`. The dsb orders each store before the next MMIO access, matching
// the kernel's `PhysPowerIo` convention for device registers. — TIMBERDOODLE
fn write_aperture(offset: u32, value: u32) {
    unsafe { ((MMIO_VA + u64::from(offset)) as *mut u32).write_volatile(value) };
    dsb();
}

#[inline(always)]
fn dsb() {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!("dsb sy", options(nostack, preserves_flags));
    }
}

impl ProbeIo for Device {
    fn power_up(&mut self) -> Status {
        kumo_rt::device_power_up(self.resource, APERTURE_BASE)
    }

    fn power_status(&mut self) -> Result<DevicePowerStatus, Status> {
        let mut record = DevicePowerStatus::default();
        let status = kumo_rt::device_power_status(self.resource, APERTURE_BASE, &mut record);
        log(
            log_level::INFO,
            format_args!(
                "drv-gpu: power status={} version={} flags=0x{:02x}\n",
                status, record.version, record.flags
            ),
        );
        if status == 0 {
            Ok(record)
        } else {
            Err(status)
        }
    }

    fn map_aperture(&mut self) -> Result<(), ProbeError> {
        let raw = kumo_rt::resource_mint_mmio(self.resource, APERTURE_BASE, APERTURE_LEN);
        let Some(vmo) = valid_handle(raw) else {
            return Err(ProbeError::Mint);
        };
        let status = kumo_rt::vmar_map(
            Handle(0),
            vmo,
            0,
            MMIO_VA,
            APERTURE_LEN,
            (VmarFlags::READ | VmarFlags::WRITE | VmarFlags::DEVICE).0,
        ) as Status;
        let _ = kumo_rt::handle_close(vmo);
        if status == 0 {
            Ok(())
        } else {
            Err(ProbeError::Map(status))
        }
    }

    fn read32(&mut self, offset: u32) -> u32 {
        read_aperture(offset)
    }
}

impl MmioIo for Device {
    fn read32(&mut self, offset: u32) -> u32 {
        read_aperture(offset)
    }

    fn write32(&mut self, offset: u32, value: u32) {
        write_aperture(offset, value);
    }
}

impl ClockIo for Device {
    fn now_ns(&mut self) -> u64 {
        kumo_rt::clock_get()
    }

    fn delay_us(&mut self, us: u64) {
        let deadline = kumo_rt::clock_get().saturating_add(us.saturating_mul(1_000));
        while kumo_rt::clock_get() < deadline {
            core::hint::spin_loop();
        }
    }
}

impl CompletionIo for Device {
    fn arm_completion(&mut self, irq: u32, timeout_ns: u64) -> Result<(), Status> {
        // Bind the port wait BEFORE the caller issues its command: a completion that fired
        // between the command and the bind would mask the SPI with no waiter left to complete
        // it, the same arm-after-assert race drv-xhci lost on metal. — TIMBERDOODLE
        let raw = kumo_rt::interrupt_create(self.resource, irq);
        let Some(interrupt) = valid_handle(raw) else {
            return Err(raw as u32 as i32);
        };
        let Some(port) = valid_handle(kumo_rt::port_create()) else {
            let _ = kumo_rt::handle_close(interrupt);
            return Err(Errno::Internal.status());
        };
        let timer_raw = kumo_rt::timer_create(timeout_ns);
        let Some(timer) = valid_handle(timer_raw) else {
            let _ = kumo_rt::handle_close(port);
            let _ = kumo_rt::handle_close(interrupt);
            return Err(Errno::Internal.status());
        };
        if kumo_rt::port_bind(port, interrupt) != 0 || kumo_rt::port_bind(port, timer) != 0 {
            let _ = kumo_rt::port_unbind(port, interrupt);
            let _ = kumo_rt::port_unbind(port, timer);
            let _ = kumo_rt::handle_close(timer);
            let _ = kumo_rt::handle_close(port);
            let _ = kumo_rt::handle_close(interrupt);
            return Err(Errno::Internal.status());
        }
        self.interrupt = Some(interrupt);
        self.port = Some(port);
        self.timer = Some(timer);
        Ok(())
    }

    fn wait_completion(&mut self) -> Completion {
        let (Some(port), Some(timer), Some(interrupt)) = (self.port, self.timer, self.interrupt)
        else {
            return Completion::TimedOut;
        };
        let timer_koid = kumo_rt::handle_koid(timer);
        let source = kumo_rt::port_wait(port);
        if source == 0 || source == timer_koid {
            return Completion::TimedOut;
        }
        let _ = kumo_rt::interrupt_wait(interrupt);
        Completion::Fired
    }

    fn complete(&mut self) {
        if let Some(port) = self.port.take() {
            if let Some(interrupt) = self.interrupt {
                let _ = kumo_rt::port_unbind(port, interrupt);
            }
            if let Some(timer) = self.timer.take() {
                let _ = kumo_rt::port_unbind(port, timer);
                let _ = kumo_rt::handle_close(timer);
            }
            let _ = kumo_rt::handle_close(port);
        }
        if let Some(interrupt) = self.interrupt.take() {
            let _ = kumo_rt::interrupt_complete(interrupt);
            let _ = kumo_rt::handle_close(interrupt);
        }
    }
}

fn log(level: u8, args: fmt::Arguments<'_>) {
    struct Line {
        bytes: [u8; 256],
        len: usize,
    }
    impl Write for Line {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            let end = self.len + text.len();
            let dest = self.bytes.get_mut(self.len..end).ok_or(fmt::Error)?;
            dest.copy_from_slice(text.as_bytes());
            self.len = end;
            Ok(())
        }
    }
    let mut line = Line {
        bytes: [0; 256],
        len: 0,
    };
    let _ = line.write_fmt(args);
    let _ = kumo_rt::log_write(level, &line.bytes[..line.len]);
}

/// Copy `dest.len()` bytes from the initrd VMO, `VmoRead`'s 256-byte cap at a time.
fn read_initrd(initrd: Handle, offset: u64, dest: &mut [u8]) -> bool {
    let mut copied = 0usize;
    while copied < dest.len() {
        let chunk = (dest.len() - copied).min(256);
        // SAFETY: `copied < dest.len()` and `chunk` stays inside the slice.
        let ptr = unsafe { dest.as_mut_ptr().add(copied) };
        if kumo_rt::vmo_read(initrd, offset + copied as u64, ptr, chunk) != 0 {
            return false;
        }
        copied += chunk;
    }
    true
}

/// Read the initrd header and entry table into `table`, returning the table's byte length.
fn read_initrd_table(initrd: Handle, table: &mut [u8; INITRD_TABLE_MAX]) -> Option<usize> {
    if !read_initrd(initrd, 0, &mut table[..INITRD_HEADER_LEN]) {
        return None;
    }
    let count = u32::from_le_bytes([table[12], table[13], table[14], table[15]]) as usize;
    let table_bytes = INITRD_HEADER_LEN.checked_add(count.checked_mul(INITRD_ENTRY_LEN)?)?;
    if table_bytes > INITRD_TABLE_MAX {
        return None;
    }
    if !read_initrd(
        initrd,
        INITRD_HEADER_LEN as u64,
        &mut table[INITRD_HEADER_LEN..table_bytes],
    ) {
        return None;
    }
    Some(table_bytes)
}

/// One MCU address window this process has mapped: `mcu..mcu+len` corresponds to `cpu..`.
#[derive(Clone, Copy, Default)]
struct McuWindow {
    mcu: u64,
    cpu: u64,
    len: u64,
}

/// The firmware's shared input/output blocks, the global doorbell, and every MCU window G4a/G4b
/// touch. The windows translate firmware VAs into this process's Normal-NC mappings.
struct SharedGlb<'a> {
    device: &'a mut Device,
    input: u64,
    output: u64,
    windows: [McuWindow; 3],
}

impl<'a> SharedGlb<'a> {
    fn new(device: &'a mut Device, input: u64, output: u64, windows: [McuWindow; 3]) -> Self {
        Self {
            device,
            input,
            output,
            windows,
        }
    }

    fn cpu_for(&self, mcu: u64) -> Option<u64> {
        self.windows
            .iter()
            .find(|window| window.len != 0 && mcu >= window.mcu && mcu < window.mcu + window.len)
            .map(|window| window.cpu + (mcu - window.mcu))
    }
}

/// The shared section alone, for reading the CSG/CS control blocks before the other windows
/// exist.
struct SharedMemory {
    mcu: u64,
    cpu: u64,
    len: u64,
}

impl FirmwareMemory for SharedMemory {
    fn read32(&mut self, mcu: u64) -> u32 {
        let Some(offset) = mcu
            .checked_sub(self.mcu)
            .filter(|offset| *offset < self.len)
        else {
            return 0;
        };
        // SAFETY: the offset stays inside the shared section this process maps.
        unsafe { ((self.cpu + offset) as *const u32).read_volatile() }
    }

    fn write32(&mut self, mcu: u64, value: u32) {
        let Some(offset) = mcu
            .checked_sub(self.mcu)
            .filter(|offset| *offset < self.len)
        else {
            return;
        };
        // SAFETY: as `read32`.
        unsafe { ((self.cpu + offset) as *mut u32).write_volatile(value) };
    }
}

impl FirmwareMemory for SharedGlb<'_> {
    fn read32(&mut self, mcu: u64) -> u32 {
        match self.cpu_for(mcu) {
            // SAFETY: windows only cover memory this process mapped.
            Some(cpu) => unsafe { (cpu as *const u32).read_volatile() },
            None => 0,
        }
    }

    fn write32(&mut self, mcu: u64, value: u32) {
        match self.cpu_for(mcu) {
            // SAFETY: as `read32`. The driver only writes firmware-provided VAs it has checked
            // against a window, so the None arm is unreachable.
            Some(cpu) => unsafe { (cpu as *mut u32).write_volatile(value) },
            None => {}
        }
    }
}

impl GlbIo for SharedGlb<'_> {
    fn read_input(&mut self, offset: u32) -> u32 {
        // SAFETY: the input block lies inside the shared section this process maps.
        unsafe { ((self.input + u64::from(offset)) as *const u32).read_volatile() }
    }

    fn write_input(&mut self, offset: u32, value: u32) {
        // SAFETY: as `read_input`.
        unsafe { ((self.input + u64::from(offset)) as *mut u32).write_volatile(value) };
    }

    fn read_output(&mut self, offset: u32) -> u32 {
        // SAFETY: the output block lies inside the same section.
        unsafe { ((self.output + u64::from(offset)) as *const u32).read_volatile() }
    }

    fn ring_doorbell(&mut self) {
        // Order the Normal-NC input stores before the Device doorbell write.
        dsb();
        self.device.write32(GLB_DOORBELL, 1);
    }
}

impl ClockIo for SharedGlb<'_> {
    fn now_ns(&mut self) -> u64 {
        self.device.now_ns()
    }

    fn delay_us(&mut self, us: u64) {
        self.device.delay_us(us);
    }
}

/// Everything a stalled stream leaves behind, at NOTICE so the boot console shows it: the CS
/// status (current instruction, what it waits on, fault and fatal words), both request/ack
/// pairs, the queue's counters, and any AS1 fault. J585-J587 used these to tell a dead doorbell
/// from a misplaced queue page; the wrapper's waits and sync add show up in `wait`/`sync`.
fn report_stream_stall(
    device: &mut Device,
    input: u64,
    output: u64,
    windows: [McuWindow; 3],
    csg: CsgControl,
    cs: CsControl,
) {
    {
        let mut glb_io = SharedGlb::new(&mut *device, input, output, windows);
        //j756
        // The status words are only as fresh as the last STATUS_UPDATE, so request one first and
        // say whether the firmware answered. — TIMBERDOODLE
        let fresh = drv_gpu::refresh_csg_status(
            &mut glb_io,
            csg.input_va,
            csg.output_va,
            GROUP_SLOT,
            STATUS_UPDATE_TIMEOUT_NS,
        );
        let status = read_cs_status(&mut glb_io, cs.output_va);
        // Carries GPU/physical addresses: INFO (PLAN/032 leak rule). — TEAL (J985_r52_001)
        log(
            log_level::INFO,
            format_args!(
                "drv-gpu: CS status ({}) cmd_ptr=0x{:x} blocked={} wait=0x{:08x} sync=0x{:x}@0x{:x} fault=0x{:08x} fatal=0x{:08x}\n",
                if fresh { "refreshed" } else { "stale" },
                status.cmd_ptr,
                status.blocked_reason,
                status.wait,
                status.wait_sync_value,
                status.wait_sync_ptr,
                status.fault,
                status.fatal
            ),
        );
        let cs_req = glb_io.read32(cs.input_va);
        let cs_ack = glb_io.read32(cs.output_va);
        let csg_doorbell_req = glb_io.read32(csg.input_va + 0x08);
        let csg_doorbell_ack = glb_io.read32(csg.output_va + 0x08);
        let cs_irq_ack = glb_io.read32(csg.input_va + 0x0C);
        let cs_irq_req = glb_io.read32(csg.output_va + 0x0C);
        log(
            log_level::NOTICE,
            format_args!(
                "drv-gpu: CS req=0x{:08x} ack=0x{:08x}; CSG doorbell=0x{:x}/0x{:x} irq=0x{:x}/0x{:x}\n",
                cs_req, cs_ack, csg_doorbell_req, csg_doorbell_ack, cs_irq_ack, cs_irq_req
            ),
        );
        let iface = QueueIface::at(MCU_IO_PAGES_VA);
        let insert = queue_insert(&mut glb_io, iface);
        let extract = u64::from(glb_io.read32(iface.input_va + 0x08))
            | (u64::from(glb_io.read32(iface.input_va + 0x0C)) << 32);
        let consumed = queue_extract(&mut glb_io, iface);
        log(
            log_level::NOTICE,
            format_args!(
                "drv-gpu: queue insert=0x{:x} extract=0x{:x} consumed=0x{:x}\n",
                insert, extract, consumed
            ),
        );
    }
    let rawstat = mmu_rawstat(device);
    log(
        log_level::NOTICE,
        format_args!("drv-gpu: MMU rawstat=0x{:08x}\n", rawstat),
    );
    // Zeroed fault registers decode to "OK Atomic"; print them only when AS1's rawstat bit says a
    // fault is actually latched.
    if rawstat & (1u32 << GROUP_AS) != 0 {
        if let Some(fault) = read_fault_as(device, GROUP_AS) {
            // Carries GPU/physical addresses: INFO (PLAN/032 leak rule). — TEAL (J985_r52_001)
            log(
                log_level::INFO,
                format_args!(
                    "drv-gpu: AS{} fault at VA=0x{:016x}: {} {:?} (raw=0x{:08x})\n",
                    GROUP_AS,
                    fault.address,
                    drv_gpu::exception_name(fault.exception),
                    fault.access,
                    fault.raw
                ),
            );
        }
    }
}

/// G3b: after the reset, read the vendored firmware out of the initrd, map its sections into
/// address space 0 with their own flags, boot the MCU, and validate the global interface the
/// firmware publishes. The NOTICE lines are the ones a boot report relies on. — TIMBERDOODLE
//j714
/// One session of DESIGN/024's long-lived handoff. The first act is the blocking read of the
/// next `g` record, so no GPU state moves until Sora grants a session; the soft-reset ladder
/// behind that read is the fresh clean start every grant requires, and the tables, arena and
/// firmware staging are allocated per call so a new session never borrows the last one's DMA
/// (reclaim is G8d-c's). `first_session` gates the `v`/`s` view records and the G5b paint
/// into them: the view is the boot-time proof, so only the first session reads or paints it.
/// A setup failure returns the exit code it returned before G8d-b; a session that reached
/// service returns the `Containment` its close produced, and only a confirmed release lets
/// the caller read another `g`. — TIMBERDOODLE
fn run_mali(
    device: &mut Device,
    initrd: Handle,
    bootstrap: Handle,
    shader_present: u64,
    first_session: bool,
    //j716
    // Every contiguous-DMA mapping this bring-up creates is recorded here so the caller can
    // release the session's DMA in full after a confirmed release (G8d-c). — TIMBERDOODLE
    dma: &mut Vec<Mapping>,
) -> Result<Containment, u8> {
    let mut tag = [0u8; 1];
    let (len, raw) = kumo_rt::channel_read_with_handle(bootstrap, tag.as_mut_ptr(), 1);
    let Some(client_channel) =
        valid_handle(raw).filter(|_| len == 1 && tag[0] == drv_gpu::BOOTSTRAP_CLIENT)
    else {
        log(
            log_level::ERR,
            format_args!("drv-gpu: no client session grant\n"),
        );
        return Err(1);
    };
    match soft_reset(device) {
        Ok(ResetPath::Interrupt) => log(
            log_level::NOTICE,
            format_args!("drv-gpu: soft reset complete: completion interrupt\n"),
        ),
        Ok(ResetPath::PolledAfterTimeout) => log(
            log_level::NOTICE,
            format_args!("drv-gpu: soft reset complete: rawstat recheck\n"),
        ),
        Err(error) => {
            log(
                log_level::ERR,
                format_args!("drv-gpu: soft reset failed: {:?}\n", error),
            );
            return Err(1);
        }
    }

    let mmu = mmu_info(device);
    log(
        log_level::INFO,
        format_args!(
            "drv-gpu: MMU features=0x{:08x} va={} pa={} as_present=0x{:02x}\n",
            mmu.features, mmu.va_bits, mmu.pa_bits, mmu.as_present
        ),
    );
    if mmu.va_bits != 48 {
        log(
            log_level::ERR,
            format_args!(
                "drv-gpu: the four-level tables need 48 VA bits, hardware reports {}\n",
                mmu.va_bits
            ),
        );
        return Err(1);
    }
    if mmu.as_present & 1 == 0 {
        log(
            log_level::ERR,
            format_args!(
                "drv-gpu: no address space 0 (as_present=0x{:02x})\n",
                mmu.as_present
            ),
        );
        return Err(1);
    }

    match power_l2(device) {
        Ok(l2) => log(
            log_level::NOTICE,
            format_args!(
                "drv-gpu: L2 online, present=0x{:x} ready=0x{:x}, coherency none (features=0x{:08x})\n",
                l2.present, l2.ready, l2.coherency_features
            ),
        ),
        Err(error) => {
            log(
                log_level::ERR,
                format_args!("drv-gpu: L2 power-on failed: {:?}\n", error),
            );
            return Err(1);
        }
    }

    // The launcher granted this process a read-only initrd: find the vendored image, copy it in
    // 256-byte VmoRead chunks, and validate it before any GPU state depends on it.
    let mut table = [0u8; INITRD_TABLE_MAX];
    let Some(table_bytes) = read_initrd_table(initrd, &mut table) else {
        log(
            log_level::ERR,
            format_args!("drv-gpu: initrd table unreadable\n"),
        );
        return Err(1);
    };
    let entry = match find_entry(&table[..table_bytes], MALI_FIRMWARE_PATH) {
        Ok(Some(entry)) => entry,
        Ok(None) => {
            log(
                log_level::ERR,
                format_args!("drv-gpu: firmware image missing from the initrd\n"),
            );
            return Err(1);
        }
        Err(_) => {
            log(
                log_level::ERR,
                format_args!("drv-gpu: initrd entry table invalid\n"),
            );
            return Err(1);
        }
    };
    if entry.len as usize > FIRMWARE_MAX {
        log(
            log_level::ERR,
            format_args!("drv-gpu: firmware image larger than the staging buffer\n"),
        );
        return Err(1);
    }
    // SAFETY: one driver process, and the staging buffer is only used during this boot.
    let buffer = unsafe {
        core::slice::from_raw_parts_mut(
            core::ptr::addr_of_mut!(FIRMWARE_IMAGE) as *mut u8,
            FIRMWARE_MAX,
        )
    };
    if !read_initrd(initrd, entry.offset, &mut buffer[..entry.len as usize]) {
        log(
            log_level::ERR,
            format_args!("drv-gpu: firmware image unreadable\n"),
        );
        return Err(1);
    }
    let firmware = match Firmware::parse(&buffer[..entry.len as usize]) {
        Ok(firmware) => firmware,
        Err(error) => {
            log(
                log_level::ERR,
                format_args!("drv-gpu: firmware parse failed: {:?}\n", error),
            );
            return Err(1);
        }
    };
    let build = firmware
        .build_sha()
        .and_then(|sha| core::str::from_utf8(sha).ok())
        .unwrap_or("unknown");
    log(
        log_level::INFO,
        format_args!(
            "drv-gpu: firmware image {}b, version hash 0x{:08x}, build {}\n",
            entry.len,
            firmware.version_hash(),
            build
        ),
    );

    // Page tables come from one contiguous arena; every loadable section gets its own contiguous
    // allocation, zero-filled and then initialized from the image.
    let Some(arena_mapping) = map_contiguous(TABLE_ARENA_LEN) else {
        log(
            log_level::ERR,
            format_args!("drv-gpu: table arena allocation failed\n"),
        );
        return Err(1);
    };
    dma.push(arena_mapping);
    zero_mapping(&arena_mapping, TABLE_ARENA_LEN);
    let mut table_memory = TableDma {
        arena: arena_mapping,
    };
    let Some(mut arena) = TableArena::new(arena_mapping.phys, TABLE_ARENA_LEN) else {
        log(
            log_level::ERR,
            format_args!("drv-gpu: table arena rejected\n"),
        );
        return Err(1);
    };
    let Some(transtab) = arena.alloc_table(&mut table_memory) else {
        log(log_level::ERR, format_args!("drv-gpu: no L0 table\n"));
        return Err(1);
    };

    let mut loaded: [Option<Loaded>; MAX_SECTIONS] = [None; MAX_SECTIONS];
    let mut count = 0usize;
    for section in firmware.loadable() {
        if count == MAX_SECTIONS {
            log(
                log_level::ERR,
                format_args!("drv-gpu: more firmware sections than the loader holds\n"),
            );
            let _ = soft_reset(device);
            return Err(1);
        }
        let Some(mapping) = map_contiguous(section.len) else {
            // PLAN/032 leak rule: the failure without its address, which goes to INFO. — TEAL (J985_r52_001)
            log(
                log_level::ERR,
                format_args!("drv-gpu: firmware section allocation failed\n"),
            );
            log(
                log_level::INFO,
                format_args!(
                    "drv-gpu: section at VA=0x{:016x} allocation failed\n",
                    section.va
                ),
            );
            let _ = soft_reset(device);
            return Err(1);
        };
        dma.push(mapping);
        zero_mapping(&mapping, section.len);
        copy_mapping(&mapping, section.data);
        let attrs = section.flags.page_attrs();
        if let Err(error) = map_range(
            &mut table_memory,
            &mut arena,
            transtab,
            section.va,
            mapping.phys,
            section.len,
            attrs,
        ) {
            // PLAN/032 leak rule: the failure without its address, which goes to INFO. — TEAL (J985_r52_001)
            log(
                log_level::ERR,
                format_args!("drv-gpu: firmware section map failed: {:?}\n", error),
            );
            log(
                log_level::INFO,
                format_args!("drv-gpu: section at VA=0x{:016x} map failed\n", section.va),
            );
            let _ = soft_reset(device);
            return Err(1);
        }
        loaded[count] = Some(Loaded {
            va: section.va,
            len: section.len,
            mapping,
            flags: section.flags,
        });
        count += 1;
    }
    if count == 0 {
        log(
            log_level::ERR,
            format_args!("drv-gpu: no loadable firmware sections\n"),
        );
        let _ = soft_reset(device);
        return Err(1);
    }
    dsb();
    log(
        log_level::INFO,
        format_args!(
            "drv-gpu: {} sections loaded, transtab=0x{:x} arena=0x{:x}\n",
            count, transtab, arena_mapping.phys
        ),
    );

    quiet_mmu(device);
    if let Err(error) = enable_as0(device, transtab, mmu.va_bits) {
        log(
            log_level::ERR,
            format_args!("drv-gpu: AS0 enable failed: {:?}\n", error),
        );
        return Err(1);
    }
    // Carries GPU/physical addresses: INFO (PLAN/032 leak rule). — TEAL (J985_r52_001)
    log(
        log_level::INFO,
        format_args!(
            "drv-gpu: AS0 online, transtab=0x{:x} sections={}\n",
            transtab, count
        ),
    );

    match mcu_boot(device) {
        Ok(observed) => log(
            log_level::INFO,
            format_args!(
                "drv-gpu: MCU boot completed ({:?}), rawstat=0x{:08x}\n",
                observed.completion, observed.rawstat
            ),
        ),
        Err(error) => {
            log(
                log_level::ERR,
                format_args!("drv-gpu: firmware boot failed: {:?}\n", error),
            );
            if let Some(fault) = latched_fault(device) {
                // PLAN/032 leak rule: the failure without its address, which goes to INFO. — TEAL (J985_r52_001)
                log(
                    log_level::ERR,
                    format_args!(
                        "drv-gpu: AS0 fault: {} {:?} (raw=0x{:08x})\n",
                        drv_gpu::exception_name(fault.exception),
                        fault.access,
                        fault.raw
                    ),
                );
                log(
                    log_level::INFO,
                    format_args!("drv-gpu: AS0 fault at VA=0x{:016x}\n", fault.address),
                );
            }
            let _ = soft_reset(device);
            return Err(1);
        }
    }

    let shared = loaded[..count]
        .iter()
        .flatten()
        .find(|section| section.va == CSF_SHARED_REGION_START);
    let Some(shared) = shared else {
        log(
            log_level::ERR,
            format_args!("drv-gpu: no shared firmware section was loaded\n"),
        );
        let _ = soft_reset(device);
        return Err(1);
    };
    let mut control = [0u32; 8];
    for (index, word) in control.iter_mut().enumerate() {
        // SAFETY: the control block sits at the start of the shared section, which this process
        // maps Normal-NC; volatile reads see the MCU's stores.
        *word = unsafe { ((shared.mapping.va + index as u64 * 4) as *const u32).read_volatile() };
    }
    match GlobalInterface::read(control, shared.va, shared.len) {
        Ok(glb) => {
            log(
                log_level::NOTICE,
                format_args!(
                    "drv-gpu: firmware v{}.{}.{} running, features=0x{:08x}\n",
                    glb.major(),
                    glb.minor(),
                    glb.patch(),
                    glb.features
                ),
            );
            log(
                log_level::INFO,
                format_args!(
                    "drv-gpu: global interface groups={} stride=0x{:x} in=0x{:x} out=0x{:x} flags=0x{:08x}\n",
                    glb.group_num,
                    glb.group_stride,
                    glb.input_va,
                    glb.output_va,
                    shared.flags.0
                ),
            );
            let input = shared.mapping.va + (glb.input_va - shared.va);
            let output = shared.mapping.va + (glb.output_va - shared.va);
            let ping = {
                let mut glb_io =
                    SharedGlb::new(&mut *device, input, output, [McuWindow::default(); 3]);
                init_global_interface(
                    &mut glb_io,
                    shader_present,
                    GLB_TIMER_HZ,
                    GLB_PING_TIMEOUT_NS,
                )
            };
            match ping {
                Ok(report) => {
                    log(
                        log_level::NOTICE,
                        format_args!(
                            "drv-gpu: global interface initialized, ping acknowledged (req=0x{:08x} ack=0x{:08x})\n",
                            report.req, report.ack
                        ),
                    );
                    // The config and ping acknowledgements are in GLB_INIT_ACK_IRQ_MASK, so they
                    // latch JOB IRQ bit 31 while the line is masked; the handshake above polled
                    // them, so the bit is stale. J588's job 1 still read it (0x80000001).
                    clear_job_irqs(device, JOB_IRQ_GLOBAL_IF);
                }
                Err(error) => {
                    log(
                        log_level::ERR,
                        format_args!("drv-gpu: global interface init failed: {:?}\n", error),
                    );
                    let _ = soft_reset(device);
                    return Err(1);
                }
            }
            // G4b: the first command-stream group. Its control blocks live in the shared
            // section; the queue's interface pages and the suspend buffer go into the MCU's
            // address space at VAs the image leaves free; the ring and the target word get the
            // group's own space (AS1).
            let mut shared_memory = SharedMemory {
                mcu: shared.va,
                cpu: shared.mapping.va,
                len: shared.len,
            };
            let csg_mcu = shared.va + u64::from(CSG_CONTROL_BASE);
            let csg = read_csg_control(&mut shared_memory, csg_mcu);
            let cs = read_cs_control(
                &mut shared_memory,
                csg_mcu + u64::from(CSG_STREAM_CONTROL_OFFSET),
            );
            // VK1-b: CSG0's three queues; queue 0's block is `cs`, at the same address.
            let queue_cs: [CsControl; GROUP_QUEUES] = core::array::from_fn(|q| {
                read_cs_control(
                    &mut shared_memory,
                    cs_control_mcu(csg_mcu, csg.stream_stride, q as u32),
                )
            });
            let inside = |va: u64| va >= shared.va && va < shared.va + shared.len;
            if !inside(csg.input_va)
                || !inside(csg.output_va)
                || !inside(cs.input_va)
                || !inside(cs.output_va)
                || queue_cs
                    .iter()
                    .any(|control| !inside(control.input_va) || !inside(control.output_va))
            {
                log(
                    log_level::ERR,
                    format_args!("drv-gpu: CSG/CS blocks outside the shared section\n"),
                );
                let _ = soft_reset(device);
                return Err(1);
            }
            if !(8..=32).contains(&csg.stream_num) {
                log(
                    log_level::ERR,
                    format_args!(
                        "drv-gpu: unexpected CSG stream count {} (stride 0x{:x})\n",
                        csg.stream_num, csg.stream_stride
                    ),
                );
                let _ = soft_reset(device);
                return Err(1);
            }
            log(
                log_level::INFO,
                format_args!(
                    "drv-gpu: CSG 0 streams={} stride=0x{:x} suspend={}b in=0x{:x} out=0x{:x}\n",
                    csg.stream_num,
                    csg.stream_stride,
                    csg.suspend_size,
                    csg.input_va,
                    csg.output_va
                ),
            );
            log(
                log_level::INFO,
                format_args!(
                    "drv-gpu: CS 0 in=0x{:x} out=0x{:x} features=0x{:08x}\n",
                    cs.input_va, cs.output_va, cs.features
                ),
            );

            let noexec_uncached = PageAttrs {
                cached: false,
                readonly: false,
                executable: false,
            };
            let Some(io_pages) = map_contiguous(MCU_IO_LEN) else {
                log(
                    log_level::ERR,
                    format_args!("drv-gpu: queue interface pages allocation failed\n"),
                );
                let _ = soft_reset(device);
                return Err(1);
            };
            dma.push(io_pages);
            zero_mapping(&io_pages, MCU_IO_LEN);
            if let Err(error) = map_range(
                &mut table_memory,
                &mut arena,
                transtab,
                MCU_IO_PAGES_VA,
                io_pages.phys,
                MCU_IO_LEN,
                noexec_uncached,
            ) {
                log(
                    log_level::ERR,
                    format_args!("drv-gpu: queue interface pages map failed: {:?}\n", error),
                );
                let _ = soft_reset(device);
                return Err(1);
            }

            let suspend_len = (u64::from(csg.suspend_size) + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
            let mut suspend_va = 0u64;
            let mut suspend_window = McuWindow::default();
            if suspend_len > 0 {
                let Some(mapping) = map_contiguous(suspend_len) else {
                    log(
                        log_level::ERR,
                        format_args!("drv-gpu: suspend buffer allocation failed\n"),
                    );
                    let _ = soft_reset(device);
                    return Err(1);
                };
                dma.push(mapping);
                zero_mapping(&mapping, suspend_len);
                if let Err(error) = map_range(
                    &mut table_memory,
                    &mut arena,
                    transtab,
                    MCU_SUSPEND_VA,
                    mapping.phys,
                    suspend_len,
                    noexec_uncached,
                ) {
                    log(
                        log_level::ERR,
                        format_args!("drv-gpu: suspend buffer map failed: {:?}\n", error),
                    );
                    let _ = soft_reset(device);
                    return Err(1);
                }
                suspend_va = MCU_SUSPEND_VA;
                suspend_window = McuWindow {
                    mcu: MCU_SUSPEND_VA,
                    cpu: mapping.va,
                    len: suspend_len,
                };
            }
            // AS0 gained mappings while it is live; panthor flushes page-table caches after
            // every such change, and so must KUMO. — TIMBERDOODLE
            if let Err(error) = flush_page_tables(device, 0) {
                log(
                    log_level::ERR,
                    format_args!("drv-gpu: AS0 page-table flush failed: {:?}\n", error),
                );
                let _ = soft_reset(device);
                return Err(1);
            }

            let Some(work) = map_contiguous(WORK_LEN) else {
                log(
                    log_level::ERR,
                    format_args!("drv-gpu: group work buffer allocation failed\n"),
                );
                let _ = soft_reset(device);
                return Err(1);
            };
            dma.push(work);
            zero_mapping(&work, WORK_LEN);
            let Some(as1_l0) = arena.alloc_table(&mut table_memory) else {
                log(log_level::ERR, format_args!("drv-gpu: no table for AS1\n"));
                let _ = soft_reset(device);
                return Err(1);
            };
            if let Err(error) = map_range(
                &mut table_memory,
                &mut arena,
                as1_l0,
                AS1_WORK_VA,
                work.phys,
                WORK_LEN,
                noexec_uncached,
            ) {
                log(
                    log_level::ERR,
                    format_args!("drv-gpu: AS1 work map failed: {:?}\n", error),
                );
                let _ = soft_reset(device);
                return Err(1);
            }
            // G5a's offscreen target: one 256x128 XRGB8888 view, poisoned so a pixel the GPU
            // never wrote shows up as a mismatch.
            let Some(paint) = map_contiguous(PAINT_BYTES) else {
                log(
                    log_level::ERR,
                    format_args!("drv-gpu: paint target allocation failed\n"),
                );
                let _ = soft_reset(device);
                return Err(1);
            };
            dma.push(paint);
            for offset in (0..PAINT_BYTES).step_by(4) {
                // SAFETY: a word inside the paint target's Normal-NC DMA mapping.
                unsafe { ((paint.va + offset) as *mut u32).write_volatile(PAINT_POISON) };
            }
            if let Err(error) = map_range(
                &mut table_memory,
                &mut arena,
                as1_l0,
                AS1_PAINT_VA,
                paint.phys,
                PAINT_BYTES,
                noexec_uncached,
            ) {
                log(
                    log_level::ERR,
                    format_args!("drv-gpu: AS1 paint target map failed: {:?}\n", error),
                );
                let _ = soft_reset(device);
                return Err(1);
            }
            // Separate GPU permissions: the binary is cached read-only executable; descriptor
            // and push data are uncached read-only no-execute. CPU uploads use Normal-NC, and
            // AS1 is still disabled while these mappings are installed. — TIMBERDOODLE
            let data = match kumo_paint_data(AS1_PAINT_VA) {
                Ok(data) => data,
                Err(error) => {
                    log(
                        log_level::ERR,
                        format_args!("drv-gpu: kernel data refused: {:?}\n", error),
                    );
                    let _ = soft_reset(device);
                    return Err(1);
                }
            };
            for (gpu_va, bytes, executable) in [
                (KUMO_PAINT_BINARY_VA, KUMO_PAINT_V10.binary, true),
                (KUMO_PAINT_DATA_VA, data.as_slice(), false),
            ] {
                let Some(mapping) = map_contiguous(PAGE_SIZE) else {
                    // PLAN/032 leak rule: the failure without its address, which goes to INFO. — TEAL (J985_r52_001)
                    log(
                        log_level::ERR,
                        format_args!("drv-gpu: kernel allocation failed\n"),
                    );
                    log(
                        log_level::INFO,
                        format_args!("drv-gpu: kernel allocation failed at 0x{:x}\n", gpu_va),
                    );
                    let _ = soft_reset(device);
                    return Err(1);
                };
                dma.push(mapping);
                zero_mapping(&mapping, PAGE_SIZE);
                copy_mapping(&mapping, bytes);
                if let Err(error) = map_range(
                    &mut table_memory,
                    &mut arena,
                    as1_l0,
                    gpu_va,
                    mapping.phys,
                    PAGE_SIZE,
                    PageAttrs {
                        cached: executable,
                        readonly: true,
                        executable,
                    },
                ) {
                    // PLAN/032 leak rule: the failure without its address, which goes to INFO. — TEAL (J985_r52_001)
                    log(
                        log_level::ERR,
                        format_args!("drv-gpu: kernel map failed: {:?}\n", error),
                    );
                    log(
                        log_level::INFO,
                        format_args!("drv-gpu: kernel map failed at 0x{:x}\n", gpu_va),
                    );
                    let _ = soft_reset(device);
                    return Err(1);
                }
            }
            // Carries GPU/physical addresses: INFO (PLAN/032 leak rule). — TEAL (J985_r52_001)
            log(log_level::INFO, format_args!(
                "drv-gpu: kumo_paint executable at 0x{:x} ({} bytes), descriptors at 0x{:x}, workgroups={}x{}x{} local={}x{}x{}\n",
                KUMO_PAINT_BINARY_VA, KUMO_PAINT_V10.binary.len(), KUMO_PAINT_DATA_VA,
                KUMO_PAINT_WORKGROUPS[0], KUMO_PAINT_WORKGROUPS[1], KUMO_PAINT_WORKGROUPS[2],
                KUMO_PAINT_V10.local_size[0], KUMO_PAINT_V10.local_size[1], KUMO_PAINT_V10.local_size[2]
            ));
            dsb();
            if let Err(error) = enable_as(device, GROUP_AS, as1_l0, mmu.va_bits) {
                log(
                    log_level::ERR,
                    format_args!("drv-gpu: AS1 enable failed: {:?}\n", error),
                );
                let _ = soft_reset(device);
                return Err(1);
            }
            log(
                log_level::INFO,
                format_args!(
                    "drv-gpu: AS1 online for the group, transtab=0x{:x}\n",
                    as1_l0
                ),
            );

            let tiler_present = u64::from(read_aperture(TILER_PRESENT_LO))
                | (u64::from(read_aperture(TILER_PRESENT_HI)) << 32);
            // Attested raw and never interpreted here; upstream decodes the bin size and level
            // count. Logged so the board's measurement is on record independently of any
            // client, which is what RESEARCH/009's oracle table asks for. — SAKER
            let tiler_features = read_aperture(TILER_FEATURES);
            let texture_features = [
                read_aperture(TEXTURE_FEATURES_0),
                read_aperture(TEXTURE_FEATURES_1),
                read_aperture(TEXTURE_FEATURES_2),
                read_aperture(TEXTURE_FEATURES_3),
            ];
            let core_features = read_aperture(CORE_FEATURES);
            let thread_max_threads = read_aperture(THREAD_MAX_THREADS);
            let thread_max_workgroup_size = read_aperture(THREAD_MAX_WORKGROUP_SIZE);
            let thread_features = read_aperture(THREAD_FEATURES);
            log(
                log_level::NOTICE,
                format_args!(
                    "drv-gpu: CORE_FEATURES=0x{:08x} TILER_FEATURES=0x{:08x} TEXTURE_FEATURES0=0x{:08x}; attested raw, not decoded\n",
                    core_features, tiler_features, texture_features[0]
                ),
            );
            // The rest of the same four-word group. Element 0 above remains the absence gate;
            // these three were read in the same powered block, so a zero here is an attested
            // value and is never reinterpreted. — TIMBERDOODLE
            log(
                log_level::NOTICE,
                format_args!(
                    "drv-gpu: TEXTURE_FEATURES1=0x{:08x} TEXTURE_FEATURES2=0x{:08x} TEXTURE_FEATURES3=0x{:08x}; attested raw, not decoded\n",
                    texture_features[1], texture_features[2], texture_features[3]
                ),
            );
            // A separate line, so the earlier measurement keeps its exact words. All three
            // zero means the group is absent, which the client boundary reports as
            // NotSupported; nothing is derived here. — TIMBERDOODLE
            log(
                log_level::NOTICE,
                format_args!(
                    "drv-gpu: THREAD_MAX_THREADS=0x{:08x} THREAD_MAX_WORKGROUP_SIZE=0x{:08x} THREAD_FEATURES=0x{:08x}; attested raw, not decoded\n",
                    thread_max_threads, thread_max_workgroup_size, thread_features
                ),
            );
            // The remaining RESEARCH/009 §15 oracle words, read in the same powered block and
            // logged raw so one boot records every open cell. These are measurements, not
            // decoded policy: no driver path selects on them. — TIMBERDOODLE
            let l2_features = read_aperture(L2_FEATURES);
            let mem_features = read_aperture(MEM_FEATURES);
            let csf_id = read_aperture(CSF_ID);
            let gpu_revid = read_aperture(GPU_REVID);
            let coherency_features = read_aperture(COHERENCY_FEATURES);
            log(
                log_level::NOTICE,
                format_args!(
                    "drv-gpu: L2_FEATURES=0x{:08x} MEM_FEATURES=0x{:08x} CSF_ID=0x{:08x} GPU_REVID=0x{:08x} COHERENCY_FEATURES=0x{:08x}; attested raw, not decoded\n",
                    l2_features, mem_features, csf_id, gpu_revid, coherency_features
                ),
            );
            let windows = [
                McuWindow {
                    mcu: shared.va,
                    cpu: shared.mapping.va,
                    len: shared.len,
                },
                McuWindow {
                    mcu: MCU_IO_PAGES_VA,
                    cpu: io_pages.va,
                    len: MCU_IO_LEN,
                },
                suspend_window,
            ];
            // One source for the queue interface pages: program_queue's ringbuf fields and
            // publish_insert take the same value, so the host and the firmware cannot disagree
            // about which page carries insert/extract. — TIMBERDOODLE
            let queue_iface = QueueIface::at(MCU_IO_PAGES_VA);
            let queue = QueueConfig {
                ring_va: AS1_WORK_VA,
                ring_size: RING_SIZE,
                ring_input_va: queue_iface.input_va,
                ring_output_va: queue_iface.output_va,
                doorbell: GROUP_SLOT + 1,
                priority: 0,
            };
            let group = GroupConfig {
                compute_mask: shader_present,
                fragment_mask: shader_present,
                tiler_mask: tiler_present,
                max_compute: shader_present.count_ones(),
                max_fragment: shader_present.count_ones(),
                max_tiler: tiler_present.count_ones(),
                priority: 0,
                address_space: GROUP_AS,
                suspend_va,
                protm_suspend_va: 0,
                queue_mask: (1 << GROUP_QUEUES) - 1,
            };
            // Carries GPU/physical addresses: INFO (PLAN/032 leak rule). — TEAL (J985_r52_001)
            log(
                log_level::INFO,
                format_args!(
                    "drv-gpu: group masks compute=0x{:x} tiler=0x{:x} endpoint=0x{:08x} as={} ring=0x{:x} pages=0x{:x} suspend=0x{:x}\n",
                    shader_present,
                    tiler_present,
                    (group.max_compute & 0xFF)
                        | ((group.max_fragment & 0xFF) << 8)
                        | ((group.max_tiler & 0xF) << 16),
                    GROUP_AS,
                    AS1_WORK_VA,
                    MCU_IO_PAGES_VA,
                    suspend_va
                ),
            );
            let start = {
                let mut glb_io = SharedGlb::new(&mut *device, input, output, windows);
                program_queue(&mut glb_io, cs.input_va, queue);
                // VK1-b: the subqueues share queue 0's doorbell and priority, each with its
                // own ring and interface pages.
                for (q, control) in queue_cs.iter().enumerate().skip(1) {
                    let iface = queue_iface_of(q as u32);
                    program_queue(
                        &mut glb_io,
                        control.input_va,
                        QueueConfig {
                            ring_va: ring_va(q as u32),
                            ring_input_va: iface.input_va,
                            ring_output_va: iface.output_va,
                            ..queue
                        },
                    );
                }
                program_group(&mut glb_io, csg.input_va, csg.output_va, group);
                start_group(
                    &mut glb_io,
                    csg.input_va,
                    csg.output_va,
                    GROUP_SLOT,
                    GROUP_START_TIMEOUT_NS,
                )
            };
            match start {
                Ok(ack) => log(
                    log_level::NOTICE,
                    format_args!(
                        "drv-gpu: group started on CSG {} (ack=0x{:08x})\n",
                        GROUP_SLOT, ack
                    ),
                ),
                Err(error) => {
                    log(
                        log_level::ERR,
                        format_args!("drv-gpu: group start failed: {:?}\n", error),
                    );
                    // Name what the firmware did with the request: a stale doorbell, a CSG state
                    // word that never moved, a stream fault, or an AS0 MMU fault on the queue
                    // pages all point at different causes. — TIMBERDOODLE
                    {
                        let mut glb_io = SharedGlb::new(&mut *device, input, output, windows);
                        let doorbell_ack = glb_io.read_output(GLB_DOORBELL_REQ);
                        log(
                            log_level::INFO,
                            format_args!("drv-gpu: GLB doorbell_ack=0x{:08x}\n", doorbell_ack),
                        );
                        let ack = glb_io.read32(csg.output_va);
                        let doorbell = glb_io.read32(csg.output_va + 0x08);
                        let cs_irq_req = glb_io.read32(csg.output_va + 0x0C);
                        let state = glb_io.read32(csg.output_va + 0x18);
                        log(
                            log_level::INFO,
                            format_args!(
                                "drv-gpu: CSG out ack=0x{:08x} doorbell=0x{:08x} cs_irq_req=0x{:08x} state=0x{:08x}\n",
                                ack, doorbell, cs_irq_req, state
                            ),
                        );
                        let status = read_cs_status(&mut glb_io, cs.output_va);
                        log(
                            log_level::INFO,
                            format_args!(
                                "drv-gpu: CS status cmd_ptr=0x{:x} blocked={} fault=0x{:08x} fatal=0x{:08x}\n",
                                status.cmd_ptr, status.blocked_reason, status.fault, status.fatal
                            ),
                        );
                    }
                    if let Some(fault) = latched_fault(device) {
                        // PLAN/032 leak rule: the failure without its address, which goes to INFO. — TEAL (J985_r52_001)
                        log(
                            log_level::ERR,
                            format_args!(
                                "drv-gpu: AS0 fault: {} {:?} (raw=0x{:08x})\n",
                                drv_gpu::exception_name(fault.exception),
                                fault.access,
                                fault.raw
                            ),
                        );
                        log(
                            log_level::INFO,
                            format_args!("drv-gpu: AS0 fault at VA=0x{:016x}\n", fault.address),
                        );
                    }
                    let _ = soft_reset(device);
                    return Err(1);
                }
            }

            {
                let mut glb_io = SharedGlb::new(&mut *device, input, output, windows);
                let cs_ack = glb_io.read32(cs.output_va);
                log(
                    log_level::NOTICE,
                    format_args!("drv-gpu: CS 0 ack=0x{:08x}\n", cs_ack),
                );
            }
            let stream = first_stream(AS1_TARGET_VA);
            let position = ring_offset(0, RING_SIZE);
            for (index, word) in stream.iter().enumerate() {
                // SAFETY: five words inside the ring's first page, which this process maps
                // Normal-NC in AS1's backing buffer.
                unsafe {
                    ((work.va + (position + index * 8) as u64) as *mut u64).write_volatile(*word)
                };
            }
            dsb();
            {
                let mut glb_io = SharedGlb::new(&mut *device, input, output, windows);
                let queue_input_va = queue_iface.input_va;
                publish_insert(&mut glb_io, queue_iface, (stream.len() * 8) as u64);
                let insert = u64::from(glb_io.read32(queue_input_va))
                    | (u64::from(glb_io.read32(queue_input_va + 4)) << 32);
                log(
                    log_level::NOTICE,
                    format_args!("drv-gpu: queue published insert=0x{:x}\n", insert),
                );
            }
            dsb();
            {
                let mut glb_io = SharedGlb::new(&mut *device, input, output, windows);
                wake_stream(&mut glb_io, csg.input_va, csg.output_va, GROUP_SLOT, 0);
            }
            device.write32(csf_doorbell(GROUP_SLOT + 1), 1);
            log(
                log_level::INFO,
                format_args!(
                    "drv-gpu: first stream submitted ({} bytes, target VA 0x{:016x})\n",
                    stream.len() * 8,
                    AS1_TARGET_VA
                ),
            );

            let target = work.va + (AS1_TARGET_VA - AS1_WORK_VA);
            let deadline = device.now_ns().saturating_add(WORK_TIMEOUT_NS);
            loop {
                // SAFETY: the target word is the work buffer's second page, Normal-NC.
                let value = unsafe { (target as *const u32).read_volatile() };
                if value == FIRST_WORK_VALUE {
                    log(
                        log_level::NOTICE,
                        format_args!(
                            "drv-gpu: first GPU work: the command stream wrote 0x{:08x}\n",
                            value
                        ),
                    );
                    break;
                }
                if device.now_ns() >= deadline {
                    log(
                        log_level::ERR,
                        format_args!(
                            "drv-gpu: the first stream did not land within the timeout (target=0x{:08x})\n",
                            value
                        ),
                    );
                    report_stream_stall(&mut *device, input, output, windows, csg, cs);
                    let _ = soft_reset(device);
                    return Err(1);
                }
                device.delay_us(100);
            }

            {
                // RESEARCH/009 §9.7 and §11.5: once the stream lands the firmware's extract should
                // reach the published insert, and any pending per-stream event is acknowledged by
                // copying cs_irq_req into cs_irq_ack. — TIMBERDOODLE
                let expected_insert = (stream.len() * 8) as u64;
                let iface = QueueIface::at(MCU_IO_PAGES_VA);
                let drain_deadline = device.now_ns() + DRAIN_TIMEOUT_NS;
                let mut glb_io = SharedGlb::new(&mut *device, input, output, windows);
                let extract = loop {
                    let extract = queue_extract(&mut glb_io, iface);
                    if extract >= expected_insert || glb_io.now_ns() >= drain_deadline {
                        break extract;
                    }
                    glb_io.delay_us(100);
                };
                let status = read_cs_status(&mut glb_io, cs.output_va);
                let req = cs_irq_req(&mut glb_io, csg.output_va);
                let ack = glb_io.read32(csg.input_va + 0x0C);
                // Carries GPU/physical addresses: INFO (PLAN/032 leak rule). — TEAL (J985_r52_001)
                log(
                    log_level::INFO,
                    format_args!(
                        "drv-gpu: queue drained extract=0x{:x} cmd_ptr=0x{:x} blocked={} irq=0x{:x}/0x{:x} pending=0x{:x}\n",
                        extract, status.cmd_ptr, status.blocked_reason, req, ack, req ^ ack
                    ),
                );
                ack_cs_irqs(&mut glb_io, csg.input_va, req);
                let acked = glb_io.read32(csg.input_va + 0x0C);
                log(
                    log_level::NOTICE,
                    format_args!("drv-gpu: stream irqs acknowledged (ack=0x{:x})\n", acked),
                );
            }

            //j734
            // The cross-group half of the G8b gate, before the wrapped jobs so group B is gone
            // by the time anything waits on a JOB interrupt. — TIMBERDOODLE
            let proof = prove_two_groups(
                device,
                dma,
                &mut table_memory,
                &mut arena,
                TwoGroupSetup {
                    as0_root: transtab,
                    as1_root: as1_l0,
                    va_bits: mmu.va_bits,
                    as_present: mmu.as_present,
                    shared: windows[0],
                    input,
                    output,
                    group_stride: glb.group_stride,
                    group,
                    a_csg: csg,
                    a_iface: queue_iface,
                    a_work: work,
                    a_windows: windows,
                    scratch_pa: paint.phys,
                    attrs: noexec_uncached,
                },
            );
            match proof {
                Ok(report) => report.log(),
                Err(cause) => {
                    log(
                        log_level::ERR,
                        format_args!("drv-gpu: two-group proof failed: {}\n", cause),
                    );
                    report_stream_stall(&mut *device, input, output, windows, csg, cs);
                    let _ = soft_reset(device);
                    return Err(1);
                }
            }

            // G4c: two jobs through RESEARCH/009 §10.6's wrapper, the way panthor submits every
            // job. Each wrapper flushes, CALLs its own store stream, waits for every scoreboard
            // and adds 1 to the queue's sync object; a job is done when the seqno reaches its
            // number (§11.4). Metal (J588): SYNC_UPDATE and IDLE are raised per job and JOB IRQ
            // bit 0 follows, so G4d waits on that interrupt. — TIMBERDOODLE
            let features = CsFeatures::decode(cs.features);
            let iface = QueueIface::at(MCU_IO_PAGES_VA);
            let sync = work.va + (AS1_SYNC_VA - AS1_WORK_VA);
            let mut seqno = 0;
            let mut flush_ids = [0u32; BRINGUP_JOBS as usize];
            //j733
            let mut live_update = None;
            for job in 1..=BRINGUP_JOBS {
                // Jobs 1 and 2 store one value each; job 3 runs the compute kernel; job 4 spins
                // while AS1 is edited under it.
                let painting = job == PAINT_JOB;
                let spinning = job == SPIN_JOB;
                let target_va = AS1_TARGET_VA + job * CS_LINE_BYTES;
                let value = WRAPPED_VALUE_BASE | job as u32;
                let mut words = [0u64; PAINT_STREAM_MAX];
                let (stream_va, len) = if painting {
                    let stream = match kumo_paint_stream(features) {
                        Ok(stream) => stream,
                        Err(error) => {
                            log(
                                log_level::ERR,
                                format_args!("drv-gpu: compute stream refused: {:?}\n", error),
                            );
                            let _ = soft_reset(device);
                            return Err(1);
                        }
                    };
                    words[..stream.len()].copy_from_slice(&stream);
                    (PAINT_STREAM_VA, stream.len())
                } else if spinning {
                    let Some(stream) = spin_store_stream(
                        SPIN_MARKER_VA,
                        SPIN_STARTED,
                        target_va,
                        value,
                        SPIN_ITERATIONS,
                    ) else {
                        log(
                            log_level::ERR,
                            format_args!("drv-gpu: spin stream refused\n"),
                        );
                        let _ = soft_reset(device);
                        return Err(1);
                    };
                    words[..stream.len()].copy_from_slice(&stream);
                    (SPIN_STREAM_VA, stream.len())
                } else {
                    let stream = store_stream(target_va, value);
                    words[..stream.len()].copy_from_slice(&stream);
                    (AS1_STREAMS_VA + (job - 1) * CS_LINE_BYTES, stream.len())
                };
                let stream_cpu = work.va + (stream_va - AS1_WORK_VA);
                for (index, word) in words[..len].iter().enumerate() {
                    // SAFETY: the stream lies in the streams page of AS1's Normal-NC backing
                    // buffer: a store job on its own line, the paint stream from 1 KiB (the
                    // const assert keeps it below the sync page).
                    unsafe { ((stream_cpu + index as u64 * 8) as *mut u64).write_volatile(*word) };
                }
                dsb();
                let call = JobCall {
                    latest_flush: latest_flush_id(device),
                    stream_va,
                    stream_len: (len * 8) as u32,
                    sync_va: AS1_SYNC_VA,
                };
                flush_ids[job as usize - 1] = call.latest_flush;
                let wrapper = match job_wrapper(features, call) {
                    Ok(words) => words,
                    Err(error) => {
                        log(
                            log_level::ERR,
                            format_args!(
                                "drv-gpu: job {} wrapper refused: {:?} (CS features=0x{:08x})\n",
                                job, error, cs.features
                            ),
                        );
                        let _ = soft_reset(device);
                        return Err(1);
                    }
                };
                let (insert, extract) = {
                    let mut glb_io = SharedGlb::new(&mut *device, input, output, windows);
                    (
                        queue_insert(&mut glb_io, iface),
                        queue_extract(&mut glb_io, iface),
                    )
                };
                let Some(slot) = job_slot(insert, extract, RING_SIZE) else {
                    log(
                        log_level::ERR,
                        format_args!(
                            "drv-gpu: job {} has no room in the ring (insert=0x{:x} extract=0x{:x})\n",
                            job, insert, extract
                        ),
                    );
                    let _ = soft_reset(device);
                    return Err(1);
                };
                // G4d: wait for the job on the JOB interrupt (INTID 124) instead of polling. The
                // first wait is armed before the doorbell rings (inside `await_job_irq`), so a
                // fast job cannot complete into nothing; a wake that leaves the seqno short, such
                // as a late IDLE from the previous job, re-arms for the time left. Each wake runs
                // §11.5's order: JOB_INT is already cleared, then the global events, the stream
                // level, the group events.
                //
                // Before arming, every event still pending is acknowledged and only then are the
                // JOB_INT bits behind them cleared. J589's first metal run armed with the direct
                // stream's group IDLE (and a global IDLE) unacknowledged, and the firmware raised
                // no JOB interrupt for the job's SYNC_UPDATE: it signals a group whose events are
                // all acknowledged, which panthor's handler always leaves behind. — TIMBERDOODLE
                let csg_bit = job_irq_csg(GROUP_SLOT);
                let stale = {
                    let mut glb_io = SharedGlb::new(&mut *device, input, output, windows);
                    ack_group_events(&mut glb_io, csg.input_va, csg.output_va)
                };
                if stale.any() {
                    log(
                        log_level::NOTICE,
                        format_args!(
                            "drv-gpu: job {} acknowledged stale events before arming: csg=0x{:08x} glb=0x{:08x} cs_irq=0x{:x}/0x{:x}\n",
                            job, stale.csg, stale.glb, stale.cs_irq_req, stale.cs_irq_ack
                        ),
                    );
                }
                clear_job_irqs(device, csg_bit | JOB_IRQ_GLOBAL_IF);
                let started = device.now_ns();
                let deadline = started.saturating_add(if spinning {
                    SPIN_TIMEOUT_NS
                } else {
                    WORK_TIMEOUT_NS
                });
                let mut waits = 0u32;
                let mut fired = 0u32;
                let (mut rawstat, mut stat, mut events, mut glb_events) = (0u32, 0u32, 0u32, 0u32);
                let (last, irq_req, irq_ack) = loop {
                    let remaining = deadline.saturating_sub(device.now_ns()).max(1_000);
                    let submit = waits == 0;
                    let irq = match await_job_irq(device, csg_bit, remaining, |device| {
                        if !submit {
                            return;
                        }
                        write_job_words(insert, slot, &wrapper, RING_SIZE, |offset, word| {
                            // SAFETY: `offset` is below RING_SIZE, inside the ring page of AS1's
                            // Normal-NC backing buffer.
                            unsafe { ((work.va + offset as u64) as *mut u64).write_volatile(word) };
                        });
                        dsb();
                        {
                            let mut glb_io = SharedGlb::new(&mut *device, input, output, windows);
                            publish_insert(&mut glb_io, iface, slot.end);
                        }
                        dsb();
                        {
                            let mut glb_io = SharedGlb::new(&mut *device, input, output, windows);
                            wake_stream(&mut glb_io, csg.input_va, csg.output_va, GROUP_SLOT, 0);
                        }
                        device.write32(csf_doorbell(GROUP_SLOT + 1), 1);
                        if spinning {
                            live_update = Some(update_under_spin(
                                device,
                                &mut table_memory,
                                &mut arena,
                                as1_l0,
                                paint.phys,
                                work,
                                noexec_uncached,
                            ));
                        }
                    }) {
                        Ok(irq) => irq,
                        Err(status) => {
                            log(
                                log_level::ERR,
                                format_args!(
                                    "drv-gpu: job {} could not arm the JOB interrupt wait: {}\n",
                                    job, status
                                ),
                            );
                            let _ = soft_reset(device);
                            return Err(1);
                        }
                    };
                    if submit {
                        log(
                            log_level::INFO,
                            format_args!(
                                "drv-gpu: job {} submitted: wrapper 0x{:x}..0x{:x} calls 0x{:x} ({} bytes), flush id 0x{:x}\n",
                                job, slot.start, slot.end, stream_va, call.stream_len, call.latest_flush
                            ),
                        );
                    }
                    waits += 1;
                    if irq.completion == Completion::Fired && irq.rawstat & csg_bit != 0 {
                        fired += 1;
                    }
                    rawstat |= irq.rawstat;
                    stat |= irq.stat;
                    let acked = {
                        let mut glb_io = SharedGlb::new(&mut *device, input, output, windows);
                        ack_group_events(&mut glb_io, csg.input_va, csg.output_va)
                    };
                    glb_events |= acked.glb;
                    events |= acked.csg;
                    let (irq_req, irq_ack) = (acked.cs_irq_req, acked.cs_irq_ack);
                    // SAFETY: the sync object is 8-byte aligned in AS1's Normal-NC sync page; one
                    // 64-bit load sees the GPU's 64-bit add whole.
                    seqno = unsafe { (sync as *const u64).read_volatile() };
                    if seqno >= job
                        || irq.completion == Completion::TimedOut
                        || device.now_ns() >= deadline
                    {
                        break (irq.completion, irq_req, irq_ack);
                    }
                };
                let elapsed_us = (device.now_ns() - started) / 1_000;
                // SAFETY: the status word of the same sync object.
                let status = unsafe { ((sync + SYNC_STATUS_OFFSET) as *const u32).read_volatile() };
                // SAFETY: job n's target word on its own line of the target page.
                let landed = unsafe {
                    ((work.va + (target_va - AS1_WORK_VA)) as *const u32).read_volatile()
                };
                let (consumed, cs_req, cs_ack) = {
                    let mut glb_io = SharedGlb::new(&mut *device, input, output, windows);
                    (
                        queue_extract(&mut glb_io, iface),
                        glb_io.read32(cs.input_va),
                        glb_io.read32(cs.output_va),
                    )
                };
                let outcome = classify_job_wait(seqno >= job, last, fired);
                match outcome {
                    JobWait::Interrupt => log(
                        log_level::NOTICE,
                        format_args!(
                            "drv-gpu: job {} signalled on the JOB interrupt: seqno={} status=0x{:x} target=0x{:08x} extract=0x{:x} (waits={}, {} us)\n",
                            job, seqno, status, landed, consumed, waits, elapsed_us
                        ),
                    ),
                    JobWait::Stalled => log(
                        log_level::ERR,
                        format_args!(
                            "drv-gpu: job {} did not signal within the timeout (seqno={} status=0x{:x} target=0x{:08x} waits={} fired={})\n",
                            job, seqno, status, landed, waits, fired
                        ),
                    ),
                    JobWait::NoInterrupt => log(
                        log_level::ERR,
                        format_args!(
                            "drv-gpu: job {} reached seqno={} but the JOB interrupt never fired (waits={} target=0x{:08x})\n",
                            job, seqno, waits, landed
                        ),
                    ),
                    JobWait::LateSeqno => log(
                        log_level::ERR,
                        format_args!(
                            "drv-gpu: job {}'s JOB interrupt fired before its seqno landed (seqno={} after {} waits, {} fired)\n",
                            job, seqno, waits, fired
                        ),
                    ),
                }
                log(
                    log_level::NOTICE,
                    format_args!(
                        "drv-gpu: job {} events csg=0x{:08x} glb=0x{:08x} cs_irq=0x{:x}/0x{:x} cs=0x{:08x}/0x{:08x} job_irq=0x{:08x}/0x{:08x} (acknowledged)\n",
                        job, events, glb_events, irq_req, irq_ack, cs_req, cs_ack, rawstat, stat
                    ),
                );
                //j733
                // Reported before the outcome check, so a stalled spin still says what the edit saw.
                if let Some(update) = live_update.take() {
                    if !update.report(elapsed_us) {
                        report_stream_stall(&mut *device, input, output, windows, csg, cs);
                        let _ = soft_reset(device);
                        return Err(1);
                    }
                }
                if outcome != JobWait::Interrupt {
                    report_stream_stall(&mut *device, input, output, windows, csg, cs);
                    let _ = soft_reset(device);
                    return Err(1);
                }
                if seqno != job || status != 0 || (!painting && landed != value) {
                    log(
                        log_level::ERR,
                        format_args!(
                            "drv-gpu: job {} finished wrong (expected seqno={} status=0x0 target=0x{:08x})\n",
                            job, job, value
                        ),
                    );
                    report_stream_stall(&mut *device, input, output, windows, csg, cs);
                    let _ = soft_reset(device);
                    return Err(1);
                }
                if painting {
                    // G5c-2: the shader wrote the surface through a GPU-uncached mapping and cleaned
                    // L2/LSC before signalling, and the CPU maps it Normal-NC, so a volatile read
                    // after the interrupt sees the result with no cache maintenance (§13).
                    let check = check_paint(|x, y| {
                        // SAFETY: (x, y) lies inside the 256x128 target; one aligned word.
                        unsafe {
                            ((paint.va + u64::from(y * PAINT_WIDTH + x) * 4) as *const u32)
                                .read_volatile()
                        }
                    });
                    let reference = paint_reference_checksum();
                    log(
                        log_level::NOTICE,
                        format_args!(
                            "drv-gpu: job {} painted {}x{} with kumo_paint compute: mismatches={} checksum=0x{:08x} (reference 0x{:08x})\n",
                            job, PAINT_WIDTH, PAINT_HEIGHT, check.mismatches, check.checksum, reference
                        ),
                    );
                    if let Some((x, y, got, want)) = check.first {
                        log(
                            log_level::ERR,
                            format_args!(
                                "drv-gpu: first wrong pixel ({}, {}): got 0x{:08x}, want 0x{:08x}{}\n",
                                x,
                                y,
                                got,
                                want,
                                if got == PAINT_POISON { " (never written)" } else { "" }
                            ),
                        );
                        report_stream_stall(&mut *device, input, output, windows, csg, cs);
                        let _ = soft_reset(device);
                        return Err(1);
                    }
                }
            }
            log(
                log_level::NOTICE,
                format_args!(
                    "drv-gpu: {} wrapped jobs complete; queue sync object seqno={}; flush ids 0x{:x} 0x{:x} 0x{:x} 0x{:x}\n",
                    BRINGUP_JOBS, seqno, flush_ids[0], flush_ids[1], flush_ids[2], flush_ids[3]
                ),
            );
            // G5b: only a pixel-exact paint reaches here, so the view never shows a bad image.
            //j714
            // The `v`/`s` records are consumed once, by the first session: the view is the
            // boot-time proof of G5b, not a per-session service. A later session neither
            // reads records Sora will not send again nor paints a view it never received;
            // the paint job above already re-proved this session's compute path offscreen.
            // — TIMBERDOODLE
            if first_session {
                present_paint(bootstrap, paint.va);
            }

            Ok(client::serve(
                client_channel,
                device,
                &mut table_memory,
                &mut arena,
                as1_l0,
                work,
                input,
                output,
                windows,
                csg,
                cs,
                queue_cs,
                shader_present,
                mmu.features,
                tiler_features,
                texture_features,
                core_features,
                thread_max_threads,
                thread_max_workgroup_size,
                thread_features,
                // G7o-a: the same words logged above, plus the protocol this driver wrote
                // before L2 power-up. Served raw; upstream derives slices, bus width and
                // coherency from them. — TIMBERDOODLE
                drv_gpu::protocol::DeviceMemory {
                    l2_features,
                    mem_features,
                    coherency_features,
                    coherency_protocol: drv_gpu::GPU_COHERENCY_NONE,
                },
            ))
        }
        Err(error) => {
            log(
                log_level::ERR,
                format_args!("drv-gpu: global interface invalid: {:?}\n", error),
            );
            let _ = soft_reset(device);
            Err(1)
        }
    }
}

//j733
/// What job 4's live AS1 edit saw. `in_flight` is the proof's precondition: the started marker
/// landed before the edit, and neither the job's value nor its seqno had landed after it.
/// — TIMBERDOODLE
struct LiveUpdate {
    started: bool,
    wait_us: u64,
    edit_us: u64,
    in_flight: bool,
    seqno: u64,
    /// LATEST_FLUSH_ID before the edit, after the first FLUSH_PT, and after the second (U3).
    flush_ids: [u32; 3],
    fault: Option<Fault>,
    error: Option<&'static str>,
}

impl LiveUpdate {
    /// Log the record once the job has finished; false when the edit failed or faulted the space,
    /// which the caller contains like any failed job. A job that finished before the edit makes
    /// the proof void, not the session wrong.
    fn report(&self, job_us: u64) -> bool {
        // Carries GPU/physical addresses: INFO (PLAN/032 leak rule). — TEAL (J985_r52_001)
        log(
            log_level::INFO,
            format_args!(
                "drv-gpu: job {} ran under a live AS1 edit: started={} after {} us; map+flush and unmap+flush of 0x{:x} took {} us; in flight after={} (seqno={}); job {} us; flush ids 0x{:x} 0x{:x} 0x{:x}; fault={:?}\n",
                SPIN_JOB,
                self.started,
                self.wait_us,
                AS1_SCRATCH_VA,
                self.edit_us,
                self.in_flight,
                self.seqno,
                job_us,
                self.flush_ids[0],
                self.flush_ids[1],
                self.flush_ids[2],
                self.fault
            ),
        );
        if let Some(error) = self.error {
            log(
                log_level::ERR,
                format_args!("drv-gpu: live AS1 edit failed: {}\n", error),
            );
            return false;
        }
        if self.fault.is_some() {
            return false;
        }
        if !self.in_flight {
            log(
                log_level::WARNING,
                format_args!(
                    "drv-gpu: live AS1 edit proof void: job {} was not observed running across it\n",
                    SPIN_JOB
                ),
            );
        }
        true
    }
}

/// Wait for job 4's started marker, then map a scratch page into live AS1, invalidate only its
/// packed region, unmap it, and invalidate again: G8b's VmBind/VmUnbind sequence (RESEARCH/017
/// §3.3.1), issued while the queue runs. No CSG, CS, MCU or doorbell register is touched.
fn update_under_spin(
    device: &mut Device,
    tables: &mut TableDma,
    arena: &mut TableArena,
    root: u64,
    scratch_pa: u64,
    work: Mapping,
    attrs: PageAttrs,
) -> LiveUpdate {
    let cpu = |va: u64| work.va + (va - AS1_WORK_VA);
    let begin = device.now_ns();
    let deadline = begin.saturating_add(SPIN_START_TIMEOUT_NS);
    let started = loop {
        // SAFETY: the marker word on its own line of AS1's Normal-NC target page.
        let seen = unsafe { (cpu(SPIN_MARKER_VA) as *const u32).read_volatile() } == SPIN_STARTED;
        if seen || device.now_ns() >= deadline {
            break seen;
        }
        device.delay_us(10);
    };
    let wait_us = (device.now_ns() - begin) / 1_000;
    let mut flush_ids = [latest_flush_id(device), 0, 0];
    let edit_begin = device.now_ns();
    let error = edit_scratch(
        device,
        tables,
        arena,
        root,
        scratch_pa,
        attrs,
        &mut flush_ids,
    )
    .err();
    let edit_us = (device.now_ns() - edit_begin) / 1_000;
    // The fault registers read back zero when nothing faulted; only AS1's rawstat bit says one is
    // latched, as the boot-time AS1 report already checks. J733's first metal run took the zero
    // decode for a fault and failed a clean job.
    let fault = if mmu_rawstat(device) & (1u32 << GROUP_AS) != 0 {
        read_fault_as(device, GROUP_AS)
    } else {
        None
    };
    // SAFETY: job 4's target word and the queue's sync object, both in AS1's Normal-NC pages.
    let (landed, seqno) = unsafe {
        (
            (cpu(AS1_TARGET_VA + SPIN_JOB * CS_LINE_BYTES) as *const u32).read_volatile(),
            (cpu(AS1_SYNC_VA) as *const u64).read_volatile(),
        )
    };
    LiveUpdate {
        started,
        wait_us,
        edit_us,
        in_flight: started && landed == 0 && seqno < SPIN_JOB,
        seqno,
        flush_ids,
        fault,
        error,
    }
}

//j734
/// What [`prove_two_groups`] needs from group A's bring-up.
struct TwoGroupSetup {
    as0_root: u64,
    as1_root: u64,
    va_bits: u32,
    as_present: u32,
    shared: McuWindow,
    input: u64,
    output: u64,
    group_stride: u32,
    group: GroupConfig,
    a_csg: CsgControl,
    a_iface: QueueIface,
    a_work: Mapping,
    a_windows: [McuWindow; 3],
    scratch_pa: u64,
    attrs: PageAttrs,
}

/// What the two-group proof saw; every field is a measurement the record prints.
struct TwoGroupReport {
    b_started_us: u64,
    edit_us: u64,
    flush_ids: [u32; 3],
    a_store_us: u64,
    b_running_after_edit: bool,
    b_done_first_us: Option<u64>,
    b_in_flight: bool,
    b_us: u64,
    b_status: u32,
    stop_ack: u32,
}

impl TwoGroupReport {
    fn log(&self) {
        log(
            log_level::NOTICE,
            format_args!(
                "drv-gpu: two groups: CSG{}/AS{} spinning after {} us; AS1 edit {} us under it (flush ids 0x{:x} 0x{:x} 0x{:x}); CSG{} running after the edit={}\n",
                B_SLOT,
                B_AS,
                self.b_started_us,
                self.edit_us,
                self.flush_ids[0],
                self.flush_ids[1],
                self.flush_ids[2],
                B_SLOT,
                self.b_running_after_edit
            ),
        );
        log(
            log_level::NOTICE,
            format_args!(
                "drv-gpu: two groups: CSG0 store landed in {} us; CSG{} finished first={:?} us\n",
                self.a_store_us, B_SLOT, self.b_done_first_us
            ),
        );
        log(
            log_level::NOTICE,
            format_args!(
                "drv-gpu: two groups: CSG{} still in flight after both={}; finished status=0x{:x} value=0x{:08x} in {} us; no AS1/AS2 fault; CSG{} stopped (ack=0x{:08x}), AS{} off\n",
                B_SLOT, self.b_in_flight, self.b_status, B_VALUE, self.b_us, B_SLOT, self.stop_ack, B_AS
            ),
        );
    }
}

/// RESEARCH/017 §3.3.8's two-group proof. Raise group B on CSG1 in its own address space, start
/// it spinning, and while it provably runs: edit AS1 live (J733's map/flush/unmap/flush) and
/// let group A on CSG0 run a store. B must still be running afterwards and must then finish
/// clean, with neither space faulted. B is acknowledged, terminated and its space disabled
/// before returning, so the session goes on with exactly the one group it had. Errors name the
/// step; the caller contains them with the usual stall report and soft reset. — TIMBERDOODLE
fn prove_two_groups(
    device: &mut Device,
    dma: &mut Vec<Mapping>,
    tables: &mut TableDma,
    arena: &mut TableArena,
    setup: TwoGroupSetup,
) -> Result<TwoGroupReport, &'static str> {
    if setup.as_present & (1 << B_AS) == 0 {
        return Err("no AS2 on this GPU");
    }
    let mut shared_memory = SharedMemory {
        mcu: setup.shared.mcu,
        cpu: setup.shared.cpu,
        len: setup.shared.len,
    };
    let csg_mcu = setup.shared.mcu
        + u64::from(CSG_CONTROL_BASE)
        + u64::from(setup.group_stride) * u64::from(B_SLOT);
    let csg = read_csg_control(&mut shared_memory, csg_mcu);
    let cs = read_cs_control(
        &mut shared_memory,
        csg_mcu + u64::from(CSG_STREAM_CONTROL_OFFSET),
    );
    let inside = |va: u64| va >= setup.shared.mcu && va < setup.shared.mcu + setup.shared.len;
    if !inside(csg.input_va)
        || !inside(csg.output_va)
        || !inside(cs.input_va)
        || !inside(cs.output_va)
    {
        return Err("CSG1/CS blocks outside the shared section");
    }
    let suspend_len = (u64::from(csg.suspend_size) + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
    if MCU_SUSPEND_VA + suspend_len > B_IO_PAGES_VA {
        return Err("group A's suspend buffer reaches group B's pages");
    }
    // `map_range` overwrites silently: prove B's MCU pages free of every firmware section first.
    if !range_unmapped(
        tables,
        setup.as0_root,
        B_IO_PAGES_VA,
        2 * PAGE_SIZE + suspend_len,
    ) {
        return Err("group B's AS0 pages are already mapped");
    }
    let io_pages = map_contiguous(2 * PAGE_SIZE).ok_or("group B interface pages")?;
    dma.push(io_pages);
    zero_mapping(&io_pages, 2 * PAGE_SIZE);
    map_range(
        tables,
        arena,
        setup.as0_root,
        B_IO_PAGES_VA,
        io_pages.phys,
        2 * PAGE_SIZE,
        setup.attrs,
    )
    .map_err(|_| "group B interface pages map")?;
    let mut suspend_window = McuWindow::default();
    if suspend_len > 0 {
        let suspend = map_contiguous(suspend_len).ok_or("group B suspend buffer")?;
        dma.push(suspend);
        zero_mapping(&suspend, suspend_len);
        map_range(
            tables,
            arena,
            setup.as0_root,
            B_SUSPEND_VA,
            suspend.phys,
            suspend_len,
            setup.attrs,
        )
        .map_err(|_| "group B suspend buffer map")?;
        suspend_window = McuWindow {
            mcu: B_SUSPEND_VA,
            cpu: suspend.va,
            len: suspend_len,
        };
    }
    flush_page_tables(device, 0).map_err(|_| "AS0 flush for group B")?;

    let as2_l0 = arena.alloc_table(tables).ok_or("no table for AS2")?;
    let work = map_contiguous(WORK_LEN).ok_or("group B work buffer")?;
    dma.push(work);
    zero_mapping(&work, WORK_LEN);
    map_range(
        tables,
        arena,
        as2_l0,
        AS1_WORK_VA,
        work.phys,
        WORK_LEN,
        setup.attrs,
    )
    .map_err(|_| "AS2 work map")?;
    dsb();
    enable_as(device, B_AS, as2_l0, setup.va_bits).map_err(|_| "AS2 enable")?;

    let b_windows = [
        setup.shared,
        McuWindow {
            mcu: B_IO_PAGES_VA,
            cpu: io_pages.va,
            len: 2 * PAGE_SIZE,
        },
        suspend_window,
    ];
    let b_iface = QueueIface::at(B_IO_PAGES_VA);
    {
        let mut glb_io = SharedGlb::new(&mut *device, setup.input, setup.output, b_windows);
        program_queue(
            &mut glb_io,
            cs.input_va,
            QueueConfig {
                ring_va: AS1_WORK_VA,
                ring_size: RING_SIZE,
                ring_input_va: b_iface.input_va,
                ring_output_va: b_iface.output_va,
                doorbell: B_SLOT + 1,
                priority: 0,
            },
        );
        program_group(
            &mut glb_io,
            csg.input_va,
            csg.output_va,
            GroupConfig {
                address_space: B_AS,
                suspend_va: if suspend_len > 0 { B_SUSPEND_VA } else { 0 },
                ..setup.group
            },
        );
        start_group(
            &mut glb_io,
            csg.input_va,
            csg.output_va,
            B_SLOT,
            GROUP_START_TIMEOUT_NS,
        )
        .map_err(|_| "group B start")?;
    }

    // B's spin under the §10.6 wrapper, so its sync object reports a status.
    let cpu = |va: u64| work.va + (va - AS1_WORK_VA);
    let b_target = AS1_TARGET_VA + SPIN_JOB * CS_LINE_BYTES;
    let stream = spin_store_stream(
        SPIN_MARKER_VA,
        B_STARTED,
        b_target,
        B_VALUE,
        B_SPIN_ITERATIONS,
    )
    .ok_or("group B spin stream")?;
    for (index, word) in stream.iter().enumerate() {
        // SAFETY: the streams page of B's Normal-NC work buffer; the const assert keeps the
        // spin stream below the paint stream's offset.
        unsafe { ((cpu(SPIN_STREAM_VA) + index as u64 * 8) as *mut u64).write_volatile(*word) };
    }
    dsb();
    let wrapper = job_wrapper(
        CsFeatures::decode(cs.features),
        JobCall {
            latest_flush: latest_flush_id(device),
            stream_va: SPIN_STREAM_VA,
            stream_len: (stream.len() * 8) as u32,
            sync_va: AS1_SYNC_VA,
        },
    )
    .map_err(|_| "group B wrapper")?;
    let slot = job_slot(0, 0, RING_SIZE).ok_or("group B ring")?;
    write_job_words(0, slot, &wrapper, RING_SIZE, |offset, word| {
        // SAFETY: `offset` is below RING_SIZE, inside the ring page of B's work buffer.
        unsafe { ((work.va + offset as u64) as *mut u64).write_volatile(word) };
    });
    dsb();
    {
        let mut glb_io = SharedGlb::new(&mut *device, setup.input, setup.output, b_windows);
        publish_insert(&mut glb_io, b_iface, slot.end);
    }
    dsb();
    {
        let mut glb_io = SharedGlb::new(&mut *device, setup.input, setup.output, b_windows);
        wake_stream(&mut glb_io, csg.input_va, csg.output_va, B_SLOT, 0);
    }
    let rung = device.now_ns();
    device.write32(csf_doorbell(B_SLOT + 1), 1);
    // SAFETY: one aligned word of B's Normal-NC work buffer.
    let read32 = |va: u64| unsafe { (cpu(va) as *const u32).read_volatile() };
    let deadline = rung.saturating_add(SPIN_START_TIMEOUT_NS);
    while read32(SPIN_MARKER_VA) != B_STARTED {
        if device.now_ns() >= deadline {
            return Err("group B never reached its spin");
        }
        device.delay_us(10);
    }
    let b_started_us = (device.now_ns() - rung) / 1_000;

    // Under B's spin: G8b's live edit on group A's space, then a store by group A itself.
    let mut flush_ids = [latest_flush_id(device), 0, 0];
    let edit_begin = device.now_ns();
    edit_scratch(
        device,
        tables,
        arena,
        setup.as1_root,
        setup.scratch_pa,
        setup.attrs,
        &mut flush_ids,
    )?;
    let edit_us = (device.now_ns() - edit_begin) / 1_000;
    // SAFETY: B's sync object, 8-byte aligned in its Normal-NC sync page.
    let b_seqno = || unsafe { (cpu(AS1_SYNC_VA) as *const u64).read_volatile() };
    // The claim itself: the queue in the other group and space is still running after the edit.
    let b_running_after_edit = read32(b_target) == 0 && b_seqno() == 0;
    let a_cpu = |va: u64| setup.a_work.va + (va - AS1_WORK_VA);
    let a_stream = store_stream(A_CONCURRENT_VA, A_CONCURRENT_VALUE);
    let a_insert = {
        let mut glb_io = SharedGlb::new(&mut *device, setup.input, setup.output, setup.a_windows);
        queue_insert(&mut glb_io, setup.a_iface)
    };
    // The prefetcher reads whole 64-byte lines and already holds the first stream's line, NOPs
    // past its end included: a stream written mid-line runs its first words as those stale NOPs
    // (J586's rule, which `job_slot` keeps). J734's second run placed this store at 0x30, lost its
    // address and value, and re-stored the first stream's word instead. Start on a fresh line.
    let a_start = (a_insert + CS_LINE_BYTES - 1) & !(CS_LINE_BYTES - 1);
    let mut position = a_insert & !7;
    while position < a_start {
        // SAFETY: inside the ring page of A's Normal-NC work buffer; A's queue is drained.
        unsafe {
            ((setup.a_work.va + ring_offset(position, RING_SIZE) as u64) as *mut u64)
                .write_volatile(0)
        };
        position += 8;
    }
    for (index, word) in a_stream.iter().enumerate() {
        let offset = ring_offset(a_start + index as u64 * 8, RING_SIZE);
        // SAFETY: as above.
        unsafe { ((setup.a_work.va + offset as u64) as *mut u64).write_volatile(*word) };
    }
    dsb();
    // Clear the first stream's leftover IDLE and stream events first, as every wrapped job does
    // before its doorbell.
    {
        let mut glb_io = SharedGlb::new(&mut *device, setup.input, setup.output, setup.a_windows);
        ack_group_events(&mut glb_io, setup.a_csg.input_va, setup.a_csg.output_va);
    }
    let a_rung = device.now_ns();
    {
        let mut glb_io = SharedGlb::new(&mut *device, setup.input, setup.output, setup.a_windows);
        publish_insert(
            &mut glb_io,
            setup.a_iface,
            a_start + (a_stream.len() * 8) as u64,
        );
    }
    dsb();
    {
        let mut glb_io = SharedGlb::new(&mut *device, setup.input, setup.output, setup.a_windows);
        wake_stream(
            &mut glb_io,
            setup.a_csg.input_va,
            setup.a_csg.output_va,
            GROUP_SLOT,
            0,
        );
    }
    device.write32(csf_doorbell(GROUP_SLOT + 1), 1);
    // Whether A runs beside B or only after it is a finding, not the claim: wait out B's whole
    // budget and note which finished first. Only a store that never lands is an error.
    let deadline = a_rung.saturating_add(SPIN_TIMEOUT_NS);
    let mut b_done_first_us = None;
    // SAFETY: A's Normal-NC target page, one aligned word.
    while unsafe { (a_cpu(A_CONCURRENT_VA) as *const u32).read_volatile() } != A_CONCURRENT_VALUE {
        if b_done_first_us.is_none() && b_seqno() >= 1 {
            b_done_first_us = Some((device.now_ns() - a_rung) / 1_000);
        }
        if device.now_ns() >= deadline {
            let mut glb_io =
                SharedGlb::new(&mut *device, setup.input, setup.output, setup.a_windows);
            let (insert, extract) = (
                queue_insert(&mut glb_io, setup.a_iface),
                queue_extract(&mut glb_io, setup.a_iface),
            );
            let state = glb_io.read32(setup.a_csg.output_va + 0x18);
            let pending =
                csg_pending_events(&mut glb_io, setup.a_csg.input_va, setup.a_csg.output_va);
            let rawstat = mmu_rawstat(glb_io.device);
            log(
                log_level::ERR,
                format_args!(
                    "drv-gpu: group A store stuck: insert=0x{:x} extract=0x{:x} csg0 state=0x{:08x} pending=0x{:08x} mmu rawstat=0x{:08x}; B done first={:?} us\n",
                    insert, extract, state, pending, rawstat, b_done_first_us
                ),
            );
            return Err("group A's store never landed");
        }
        device.delay_us(10);
    }
    let a_store_us = (device.now_ns() - a_rung) / 1_000;
    let b_in_flight = read32(b_target) == 0 && b_seqno() == 0;

    let deadline = rung.saturating_add(SPIN_TIMEOUT_NS);
    while b_seqno() < 1 {
        if device.now_ns() >= deadline {
            return Err("group B never finished its spin");
        }
        device.delay_us(100);
    }
    let b_us = (device.now_ns() - rung) / 1_000;
    let b_status = read32(AS1_SYNC_VA + SYNC_STATUS_OFFSET);
    if mmu_rawstat(device) & ((1 << GROUP_AS) | (1 << B_AS)) != 0 {
        return Err("an AS1 or AS2 fault is latched");
    }
    if b_status != 0 || read32(b_target) != B_VALUE {
        return Err("group B finished wrong");
    }

    // Leave the slot as it was found: no pending event, terminated, its space off.
    let stop_ack = {
        let mut glb_io = SharedGlb::new(&mut *device, setup.input, setup.output, b_windows);
        ack_group_events(&mut glb_io, csg.input_va, csg.output_va);
        let ack = stop_group(
            &mut glb_io,
            csg.input_va,
            csg.output_va,
            B_SLOT,
            GROUP_STOP_TIMEOUT_NS,
        )
        .map_err(|_| "group B stop")?;
        ack_group_events(&mut glb_io, csg.input_va, csg.output_va);
        ack
    };
    clear_job_irqs(device, job_irq_csg(B_SLOT));
    disable_as(device, B_AS).map_err(|_| "AS2 disable")?;
    Ok(TwoGroupReport {
        b_started_us,
        edit_us,
        flush_ids,
        a_store_us,
        b_running_after_edit,
        b_done_first_us,
        b_in_flight,
        b_us,
        b_status,
        stop_ack,
    })
}

/// The edit itself: map, invalidate the packed region, unmap, invalidate again, sampling
/// LATEST_FLUSH_ID after each invalidation into `flush_ids[1..]`.
fn edit_scratch(
    device: &mut Device,
    tables: &mut TableDma,
    arena: &mut TableArena,
    root: u64,
    scratch_pa: u64,
    attrs: PageAttrs,
    flush_ids: &mut [u32; 3],
) -> Result<(), &'static str> {
    map_range(
        tables,
        arena,
        root,
        AS1_SCRATCH_VA,
        scratch_pa,
        PAGE_SIZE,
        attrs,
    )
    .map_err(|_| "scratch map")?;
    flush_range(device, GROUP_AS, AS1_SCRATCH_VA, PAGE_SIZE).map_err(|_| "flush after map")?;
    flush_ids[1] = latest_flush_id(device);
    let scratch = [UnmapRange {
        va: AS1_SCRATCH_VA,
        len: PAGE_SIZE,
    }];
    unmap_ranges(tables, root, &scratch).map_err(|_| "scratch unmap")?;
    flush_range(device, GROUP_AS, AS1_SCRATCH_VA, PAGE_SIZE).map_err(|_| "flush after unmap")?;
    flush_ids[2] = latest_flush_id(device);
    Ok(())
}

/// G5b: take view [`GPU_VIEW`] from the bootstrap channel, copy the painted target into its
/// surface and present it through drv-fb, the DESIGN/019 F0 contract `gfx-client` proved (J569).
/// The target is Normal-NC and the paint already completed and cleaned the caches, so volatile
/// reads see the GPU's pixels (§13). The view's handles stay open: the view remains the GPU's
/// for the life of the boot. — TIMBERDOODLE
fn present_paint(bootstrap: Handle, paint_va: u64) {
    let mut tag = [0u8; 1];
    let (len, channel) = kumo_rt::channel_read_with_handle(bootstrap, tag.as_mut_ptr(), 1);
    let Some(channel) =
        valid_handle(channel).filter(|_| len == 1 && tag[0] == BOOTSTRAP_VIEW_CHANNEL)
    else {
        log(
            log_level::NOTICE,
            format_args!("drv-gpu: no view granted; the painted target stays offscreen\n"),
        );
        return;
    };
    let (len, surface) = kumo_rt::channel_read_with_handle(bootstrap, tag.as_mut_ptr(), 1);
    let Some(surface) =
        valid_handle(surface).filter(|_| len == 1 && tag[0] == BOOTSTRAP_VIEW_SURFACE)
    else {
        log(
            log_level::ERR,
            format_args!("drv-gpu: view {} arrived without its surface\n", GPU_VIEW),
        );
        return;
    };
    //j714
    // The handoff receiver stays open: DESIGN/024 makes the bootstrap pair the long-lived
    // session lane, and the first session's job ended with the view grant, not the handoff.
    // Closing it here would turn Sora's next `g` into PeerClosed and end the driver at one
    // session. — TIMBERDOODLE
    for (offset, _, _) in surface_chunks() {
        let mut bytes = [0u8; SURFACE_CHUNK_BYTES];
        for (index, pixel) in bytes.chunks_exact_mut(4).enumerate() {
            // SAFETY: a word of the 256x128 target; `surface_chunks` stays inside it.
            let value =
                unsafe { ((paint_va + offset + index as u64 * 4) as *const u32).read_volatile() };
            pixel.copy_from_slice(&value.to_le_bytes());
        }
        if kumo_rt::vmo_write(surface, offset, bytes.as_ptr(), bytes.len()) != 0 {
            log(
                log_level::ERR,
                format_args!(
                    "drv-gpu: view {} surface write failed at 0x{:x}\n",
                    GPU_VIEW, offset
                ),
            );
            return;
        }
    }
    let sequence = 1;
    let frame = Present {
        sequence,
        surface: PAINT_SURFACE,
        damage: kumo_graphics::DamageSet::FULL,
    }
    .encode();
    if kumo_rt::channel_write(channel, frame.as_ptr(), frame.len()) != 0 {
        log(
            log_level::ERR,
            format_args!("drv-gpu: view {} present request failed\n", GPU_VIEW),
        );
        return;
    }
    let mut reply = [0u8; REPLY_LEN + 1];
    let len = kumo_rt::channel_read(channel, reply.as_mut_ptr(), reply.len()) as usize;
    match reply.get(..len).and_then(Reply::decode) {
        Some(reply) if reply.sequence == sequence && reply.status == PresentStatus::Copied => log(
            log_level::NOTICE,
            format_args!(
                "drv-gpu: view {} on screen: drv-fb copied the GPU-painted {}x{} surface (software GOP)\n",
                GPU_VIEW, PAINT_WIDTH, PAINT_HEIGHT
            ),
        ),
        Some(reply) => log(
            log_level::ERR,
            format_args!(
                "drv-gpu: drv-fb answered sequence {} with {:?}\n",
                reply.sequence, reply.status
            ),
        ),
        None => log(
            log_level::ERR,
            format_args!("drv-gpu: no reply from drv-fb for view {}\n", GPU_VIEW),
        ),
    }
}

/// The firmware runs on memory this process owns: exiting would free the sections under the MCU.
/// Park instead, waking only to sleep again if the empty port ever returns without a signal.
fn park() -> ! {
    if let Some(port) = valid_handle(kumo_rt::port_create()) {
        loop {
            let source = kumo_rt::port_wait(port);
            if source == 0 {
                let _ = kumo_rt::sleep_ns(1_000_000_000);
            }
        }
    }
    loop {
        let _ = kumo_rt::sleep_ns(1_000_000_000);
    }
}

#[no_mangle]
extern "C" fn main(resource: u64, bootstrap: u64) -> ! {
    // G5b: x1 is a bootstrap channel. Its first message carries the initrd handle the firmware
    // is read from (x1 itself until J590); the view arrives later on the same channel.
    // G8d-b: the same pair is the long-lived session handoff — every later `g` is a fresh
    // session's server end, and this receiver stays open across sessions. — TIMBERDOODLE
    let bootstrap = Handle(bootstrap as u32);
    let mut tag = [0u8; 1];
    let (len, initrd) = kumo_rt::channel_read_with_handle(bootstrap, tag.as_mut_ptr(), 1);
    let Some(initrd) = valid_handle(initrd).filter(|_| len == 1 && tag[0] == BOOTSTRAP_FIRMWARE)
    else {
        log(
            log_level::ERR,
            format_args!("drv-gpu: no firmware handle on the bootstrap channel\n"),
        );
        kumo_rt::process_exit(1)
    };
    let mut device = Device {
        resource: Handle(resource as u32),
        interrupt: None,
        port: None,
        timer: None,
    };
    log(
        log_level::INFO,
        format_args!(
            "drv-gpu: power-up requested, aperture=0x{:08x}\n",
            APERTURE_BASE
        ),
    );
    let exit_code = match probe(&mut device) {
        Ok(identity) => {
            kumo_rt::boot_ok_fmt(format_args!(
                "drv-gpu: online, Mali-G610 GPU_ID=0x{:08x}, {} cores\n",
                identity.gpu_id,
                identity.cores()
            ));
            log(
                log_level::INFO,
                format_args!(
                    "drv-gpu: SHADER_PRESENT=0x{:016x}; identity probe complete\n",
                    identity.shader_present
                ),
            );
            //j714
            // DESIGN/024's session loop: the bootstrap pair is the long-lived handoff, so
            // every `g` record is one session's server end and `run_mali` blocks on it
            // before touching the GPU. Only a containment that proved quiescence licenses
            // another turn, and the reset that opens the next turn is run_mali's own ladder;
            // a poison closes the handoff receiver — no handle is left for a grant this
            // driver will never serve — and parks with everything retained. Sora's
            // RestartBudget owns the attempt count; the driver keeps accepting while it can
            // serve honestly. — TIMBERDOODLE
            let mut first_session = true;
            let mut session_number = 0u32;
            //j716
            // One session's bring-up DMA, cleared by release after every confirmed close.
            // — TIMBERDOODLE
            let mut session_dma: Vec<Mapping> = Vec::new();
            loop {
                session_number += 1;
                log(
                    log_level::NOTICE,
                    format_args!("drv-gpu: serving session {}\n", session_number),
                );
                match run_mali(
                    &mut device,
                    initrd,
                    bootstrap,
                    identity.shader_present,
                    first_session,
                    &mut session_dma,
                ) {
                    Ok(containment) => match containment.next() {
                        //j716
                        // G8d-c: a confirmed release licenses reclaiming the session's
                        // bring-up DMA as well as its wire session. Each mapping is a
                        // contiguous-DMA VMO, so unmapping and closing it returns the frames
                        // to the kernel's free list once no reference remains (J708's retire
                        // pass is the mechanism); the next session's bring-up allocates from
                        // the same pool. Poison retains everything instead. — TIMBERDOODLE
                        SessionNext::Regrant => {
                            let count = session_dma.len();
                            let mut bytes = 0u64;
                            for mapping in session_dma.drain(..) {
                                bytes += mapping.len;
                                release_mapping(mapping);
                            }
                            log(
                                log_level::NOTICE,
                                format_args!(
                                    "drv-gpu: session {} bring-up released mappings={} bytes={}\n",
                                    session_number, count, bytes
                                ),
                            );
                            first_session = false;
                        }
                        SessionNext::Park => {
                            //j714
                            // Retain everything and refuse every further grant. Closing this
                            // receiver stops Sora's next `g` at the send; a grant already
                            // queued in the kernel mailbox keeps its handle until that queue
                            // is dropped, which this driver cannot reach without reading it,
                            // so the containment record is the honest account of what was
                            // kept. — TIMBERDOODLE
                            let _ = kumo_rt::handle_close(bootstrap);
                            park()
                        }
                    },
                    Err(code) => break code,
                }
            }
        }
        Err(ProbeError::PowerUp(status)) if status == Errno::NotSupported.status() => {
            log(
                log_level::INFO,
                format_args!("drv-gpu: DevicePowerUp NotSupported; aperture untouched\n"),
            );
            0
        }
        Err(ProbeError::NotReady(power)) => {
            log(
                log_level::ERR,
                format_args!(
                    "drv-gpu: aperture refused: power version={} flags=0x{:02x}\n",
                    power.version, power.flags
                ),
            );
            1
        }
        Err(error) => {
            log(
                log_level::ERR,
                format_args!("drv-gpu: probe failed: {:?}\n", error),
            );
            1
        }
    };
    let _ = kumo_rt::handle_close(device.resource);
    kumo_rt::process_exit(u64::from(exit_code))
}
