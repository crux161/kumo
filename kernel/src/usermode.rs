//! P5-sora: two-party root channel + kernel-held Sora recipe + supervised restart.
//!
//! The kernel creates a root channel: one endpoint goes to Sora as a bootstrap handle
//! (passed in x0), the other is held directly by the kernel via [`IpcRegistry`] —
//! no handle table needed for the kernel side. Messages cross the process boundary:
//! Sora's `ChannelWrite`/`ChannelRead` go through its process handle table; the kernel
//! reads/writes the peer endpoint via direct [`ChannelPair`] access.
//!
//! Sora's ELF image is retained as a [`SoraRecipe`] so the kernel can relaunch it
//! after a crash (`DESIGN/002`). Stage-A runs a bounded restart loop (3 attempts).

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

//j725
// IRQ-path instrument: the sweep instrument from J723/J724 needed kernel-side numbers to see
// whether the serve wake is late because the timer sweep itself runs late. Counts are cheap
// relaxed atomics; the record prints every 1024 sweeps at NOTICE. — TIMBERDOODLE
static IRQ_BUSY_SKIPS: AtomicU32 = AtomicU32::new(0);
static TIMER_TICK_SKIPS: AtomicU32 = AtomicU32::new(0);
static SWEEP_COUNT: AtomicU32 = AtomicU32::new(0);
static SWEEP_MAX_LATE_NS: AtomicU64 = AtomicU64::new(0);

//j731
//j924
//j822
//J984_r51_001
//J987_r54_001
// Engine census is opt-in through `dmesg -n debug`; lower the level to stop it. Once enabled,
// print list lengths and dispatch window maxima at most every 10 s as Sora enters `PortWait`.
// Ordinary login and shell input must not start periodic diagnostics. — TIMBERDOODLE
#[cfg(target_os = "none")]
static CENSUS_AT_NS: AtomicU64 = AtomicU64::new(0);

#[cfg(target_os = "none")]
fn log_engine_census_if_due() {
    if !crate::kmsg::visible_anywhere(crate::kmsg::DEBUG) {
        return;
    }
    let now = kumo_hal::active::monotonic_nanos();
    let last = CENSUS_AT_NS.load(Ordering::Relaxed);
    if last != 0 && now.saturating_sub(last) < 10_000_000_000 {
        return;
    }
    CENSUS_AT_NS.store(now, Ordering::Relaxed);
    let (c, sora_live, sora_slots) = with_sora(|sora| {
        let table = sora.process.handles();
        (
            sora.engine.census(Some(&sora.process)),
            table.live_count(),
            table.slot_count(),
        )
    });
    let ([call, ctx, irq, vmo], calls) = crate::syscall::take_dispatch_maxima();
    crate::klog_at!(
        kumo_abi::sys::log_level::NOTICE,
        "census: ports={} chans={} binds={} timers={} irqs={} vmos={}/{}dma ctxs={} dvmaps={} procs={} handles={}/{} sora={}/{} | n={} max-us call={} ctx={} irq={} vmo={}\n",
        c.ports,
        c.channels,
        c.port_bindings,
        c.timers,
        c.interrupts,
        c.vmos,
        c.dma_vmos,
        c.device_ctxs,
        c.device_vmar_mappings,
        c.processes,
        c.handles,
        c.handle_slots,
        sora_live,
        sora_slots,
        calls,
        call / 1_000,
        ctx / 1_000,
        irq / 1_000,
        vmo / 1_000
    );
}

use alloc::string::ToString;
use alloc::vec::Vec;
use core::cell::RefCell;

use kumo_abi::{
    find_file, sys::Syscall, BootInfo, Errno, Handle, InitrdError, KoId, ObjectKind,
    ProcessRunFlags, Rights, SORA_INIT_PATH,
};
use kumo_hal::active::{UserImage, UserImageError, UserLoadSegment, UserMapping, UserState};
use kumo_hal::PageFlags;
use kumo_ipc::{Message, MAX_INLINE_BYTES};

use crate::bootstrap::user::{
    plan_elf_process, ElfSegment, UserBootstrapError, USER_IMAGE_BASE, USER_ROOT_BASE,
    USER_ROOT_SIZE, USER_STACK_SIZE, USER_STACK_TOP,
};
use crate::ipc::{ChannelEnd, IpcError, KernelMessage};
use crate::mm::{alloc_zeroed_frame, Vmar, Vmo};
use crate::syscall::{
    commit_process_grants, rollback_process_grants, stage_process_arg, CallCompletion,
    CallDelivery, CallDonation, CallWake, KernelCall, KernelCallResult, SyscallEngine,
};
use crate::task::{Job, Process, Thread, DEFAULT_KERNEL_STACK_SIZE};

/// Maximum restart attempts before giving up and reporting failure.
const MAX_SORA_ATTEMPTS: u32 = 3;

/// Cap on inline bytes copied across a `ChannelRead`/`ChannelWrite` syscall — for Sora and
/// for resident children alike. It was 256, enough for the svc-health/console frames, but that
/// truncated `drv-blk`'s 512-byte block reply (J173). Raised to the IPC inline ceiling
/// (`kumo_ipc::MAX_INLINE_BYTES`) so a full sector returns in one reply. Backward-compatible:
/// the effective length is `min(user_len, MAX_CHANNEL_BYTES)`, so callers asking for less are
/// unchanged. (The kernel→Sora console *routing* path has its own smaller `ROUTE_CHUNK`.)
const MAX_CHANNEL_BYTES: usize = MAX_INLINE_BYTES;

/// The kernel-held Sora recipe: the ELF image and its parsed layout, retained so the
/// kernel can re-spawn Sora after a crash without re-reading the initrd.
struct SoraRecipe {
    /// Sora's raw ELF bytes (the file image from the initrd).
    _elf_bytes: Vec<u8>,
    /// ELF entry point.
    entry: u64,
    /// Initial stack pointer (SP_EL0).
    stack_top: u64,
    /// Loadable segments (file offset/size, VA, mem size, flags).
    segments: Vec<ElfSegment>,
}

/// Live state for one Sora incarnation. The kernel holds the root channel's peer
/// endpoint directly; Sora holds the other end as a handle in its process table.
pub(crate) struct SoraState {
    pub engine: SyscallEngine,
    pub process: Process,
    /// The root Job — child processes are created under this.
    pub root_job: Job,
    /// Stable ID of the root [`ChannelPair`] in the IPC registry.
    pub root_channel: usize,
    /// The kernel's endpoint for the root channel (Left — Sora gets Right).
    pub kernel_end: ChannelEnd,
    /// Stable ID of the console [`ChannelPair`] in the IPC registry.
    pub console_channel: usize,
    /// The kernel's endpoint for the console channel.
    pub console_kernel_end: ChannelEnd,
    /// Stable ID of the block [`ChannelPair`] (P7-g: kernel-as-client block reads).
    pub block_channel: usize,
    /// The kernel's endpoint for the block channel.
    pub block_kernel_end: ChannelEnd,
    /// Stable ID of the network [`ChannelPair`] (P9-c: loopback server).
    pub net_channel: usize,
    /// The kernel's endpoint for the network channel.
    pub net_kernel_end: ChannelEnd,
    /// Stable ID of the keyboard [`ChannelPair`] (P8-a restoration).
    pub keyboard_channel: usize,
    /// The kernel's endpoint for the keyboard channel.
    pub keyboard_kernel_end: ChannelEnd,
    /// Koids of Sora's *own* ends of the console/block/net channels — the koids Sora binds
    /// to its serve-loop `Port`. A kernel-side write to one of these channels signals the
    /// matching port (`signal_channel_ports`) so Sora's `PortWait` wakes; the engine's
    /// `ChannelWrite` does this for user writes, but the kernel writes pairs directly.
    pub console_koid: KoId,
    pub block_koid: KoId,
    pub net_koid: KoId,
    /// Koid of Sora's keyboard endpoint — signalled when the kernel forwards a keystroke,
    /// so Sora's `PortWait` wakes for it (the other serve channels do the same).
    pub keyboard_koid: KoId,
    /// Process currently owning the boot framebuffer after a capability-checked
    /// [`Syscall::FramebufferClaim`]. `None` means the Stage-A HAL console owns it.
    pub framebuffer_owner: Option<KoId>,
    /// Bytes written by `DebugWrite` syscalls during this run.
    pub wrote: usize,
}

struct SoraCell(UnsafeCell<Option<RefCell<SoraState>>>);
unsafe impl Sync for SoraCell {}
static SORA: SoraCell = SoraCell(UnsafeCell::new(None));

/// Retain the stopped runtime's device payload before any replacement allocates RAM.
/// The serialized boot thread calls this outside Sora borrows; IRQ paths tolerate an
/// absent runtime. Refuse replacement if a caller still owns its borrow. — KESTREL
fn discard_previous_runtime() -> Result<(), UsermodeError> {
    let slot = unsafe { &mut *SORA.0.get() };
    if slot
        .as_ref()
        .is_some_and(|state| state.try_borrow_mut().is_err())
    {
        return Err(UsermodeError::ChannelSetup);
    }
    let previous = slot.take();
    // AX1/AX4: the stopped runtime's address space owns an ASID and an anonymous stack, both
    // of which the regular teardown path deliberately skips for the primary process. Read
    // the tagged root and the recorded stack range while the state still exists, drop the
    // runtime, then return the ASID and the stack leaves before the tables. — TIMBERDOODLE
    let aspace = previous
        .as_ref()
        .and_then(|state| state.try_borrow().ok())
        .map(|state| (state.process.ttbr0, state.process.user_stack()));
    drop(previous);
    if let Some((Some(root), user_stack)) = aspace {
        crate::mm::retire_user_aspace(root, user_stack);
    }
    Ok(())
}

pub fn with_sora_mut<F, R>(f: F) -> R
where
    F: FnOnce(&mut SoraState) -> R,
{
    let opt: *mut Option<RefCell<SoraState>> = SORA.0.get();
    let refcell = unsafe { (&mut *opt).as_mut().expect("sora state not initialized") };
    let mut state = refcell.borrow_mut();
    f(&mut *state)
}

pub fn with_sora<F, R>(f: F) -> R
where
    F: FnOnce(&SoraState) -> R,
{
    let opt: *mut Option<RefCell<SoraState>> = SORA.0.get();
    let refcell = unsafe { (&*opt).as_ref().expect("sora state not initialized") };
    let state = refcell.borrow();
    f(&*state)
}

/// Install the ordinary process/syscall runtime for a standalone user image.
///
/// This is the small bootstrapping half shared by non-Sora launchers: the process gets a real
/// handle table and a root channel whose kernel endpoint is already closed, so startup draining
/// observes a genuine channel EOF. Syscalls then enter the same [`svc_hook`] and
/// [`SyscallEngine`] used by Sora rather than a launch-specific trap handler.
#[cfg(all(target_os = "none", target_arch = "x86_64"))]
pub(crate) fn install_standalone_user_runtime(
    root_vmar: Vmar,
    kernel_ttbr0: u64,
) -> Result<Handle, UsermodeError> {
    discard_previous_runtime()?;
    let mut engine = SyscallEngine::new();
    let job = Job::root(engine.objects_mut());
    let mut process = Process::new(engine.objects_mut(), &job, root_vmar);
    let (bootstrap, root_channel, kernel_end) = engine
        .root_channel_create(&mut process)
        .map_err(|_| UsermodeError::ChannelSetup)?;
    engine
        .ipc_mut()
        .channel_pair_mut(root_channel)
        .ok_or(UsermodeError::ChannelSetup)?
        .close(kernel_end);

    crate::user_thread::init(
        engine.objects_mut(),
        process.koid(),
        process.root_vmar(),
        kernel_ttbr0,
    )
    .map_err(|_| UsermodeError::ChannelSetup)?;

    // SAFETY: single-core boot setup; installed before the user thread can issue a syscall.
    unsafe {
        *SORA.0.get() = Some(RefCell::new(SoraState {
            engine,
            process,
            root_job: job,
            root_channel,
            kernel_end,
            console_channel: root_channel,
            console_kernel_end: kernel_end,
            block_channel: root_channel,
            block_kernel_end: kernel_end,
            net_channel: root_channel,
            net_kernel_end: kernel_end,
            keyboard_channel: root_channel,
            keyboard_kernel_end: kernel_end,
            console_koid: KoId(0),
            block_koid: KoId(0),
            net_koid: KoId(0),
            keyboard_koid: KoId(0),
            framebuffer_owner: None,
            wrote: 0,
        }));
    }
    kumo_hal::active::set_svc_hook(svc_hook);
    Ok(bootstrap)
}

/// Attach the materialized address-space root to the standalone process. This activates the
/// normal live-tree checks used by later VMAR syscalls as well as documenting process ownership.
#[cfg(all(target_os = "none", target_arch = "x86_64"))]
pub(crate) fn set_standalone_user_aspace(root: u64) {
    with_sora_mut(|state| state.process.ttbr0 = Some(root));
}

/// Bytes accepted by the shared `DebugWrite` path for the primary user process.
#[cfg(all(target_os = "none", target_arch = "x86_64"))]
pub(crate) fn standalone_user_bytes_written() -> usize {
    with_sora(|state| state.wrote)
}

/// Like [`with_sora_mut`], but yields `None` instead of panicking when the Sora cell is
/// uninitialised (early boot, before Sora exists) or already borrowed — a `klog!` issued
/// from inside a live `SoraState` borrow (e.g. mid-SVC). This is the GUIDANCE/006 §2.1
/// re-entrancy guard: the console fallback can try to reach the framebuffer owner without
/// ever risking a double-borrow panic.
fn try_with_sora_mut<F, R>(f: F) -> Option<R>
where
    F: FnOnce(&mut SoraState) -> R,
{
    let opt: *mut Option<RefCell<SoraState>> = SORA.0.get();
    let refcell = unsafe { (&mut *opt).as_mut()? };
    let mut state = refcell.try_borrow_mut().ok()?;
    Some(f(&mut *state))
}

/// Whether the `SoraState` borrow is free at this instant.
///
/// Preemption's second safety condition. Taking the borrow and dropping it immediately proves
/// nobody holds it; on a single core inside an IRQ handler (interrupts masked) nothing can take it
/// between that proof and the context switch that follows. If it *were* held, switching away would
/// strand the borrow across threads and the next `with_sora_mut` anywhere would panic — the j484
/// freeze, arrived at from a different direction.
pub fn sora_state_is_free() -> bool {
    let opt: *mut Option<RefCell<SoraState>> = SORA.0.get();
    let Some(refcell) = (unsafe { (&mut *opt).as_mut() }) else {
        return false;
    };
    refcell.try_borrow_mut().is_ok()
}

/// Longest command line the kernel shell accepts from Sora's root channel.
const MAX_ROOT_COMMAND_BYTES: usize = 256;

/// Distinct device lines that can wait at once for a busy `SoraState`. A board has a handful of
/// device lines (three xHCI controllers on the Orange Pi 5 Plus), so this never fills in practice.
const DEFERRED_INTERRUPT_SLOTS: usize = 16;

/// Device interrupt keys that fired while `SoraState` was borrowed, kept masked until an IRQ
/// that can take the borrow delivers them. Key 0 is never a device key (those are `>= 32`), so
/// a zero slot is empty.
struct DeferredInterrupts {
    slots: [AtomicU32; DEFERRED_INTERRUPT_SLOTS],
    /// The top-half time each slot's key fired, so a late delivery still reports when the
    /// device raised it (`InterruptWait`'s stamp). Written only from IRQ context, before the
    /// slot's key is published, on the one core that also drains. — TIMBERDOODLE
    stamps: [AtomicU64; DEFERRED_INTERRUPT_SLOTS],
}

impl DeferredInterrupts {
    const fn new() -> Self {
        Self {
            slots: [const { AtomicU32::new(0) }; DEFERRED_INTERRUPT_SLOTS],
            stamps: [const { AtomicU64::new(0) }; DEFERRED_INTERRUPT_SLOTS],
        }
    }

    /// Remember `key`, fired at `stamp_ns`, until the borrow is free. A key already waiting is
    /// not stored twice and keeps its first stamp: a masked line has at most one delivery
    /// outstanding. Returns false only when every slot holds some other key.
    fn defer(&self, key: u32, stamp_ns: u64) -> bool {
        if self
            .slots
            .iter()
            .any(|slot| slot.load(Ordering::Relaxed) == key)
        {
            return true;
        }
        self.slots.iter().zip(&self.stamps).any(|(slot, stamp)| {
            if slot.load(Ordering::Relaxed) != 0 {
                return false;
            }
            stamp.store(stamp_ns, Ordering::Relaxed);
            slot.compare_exchange(0, key, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        })
    }

    /// Hand every waiting key and its stamp to `deliver` and forget it. Returns how many were
    /// delivered.
    fn drain(&self, mut deliver: impl FnMut(u32, u64)) -> usize {
        let mut delivered = 0;
        for (slot, stamp) in self.slots.iter().zip(&self.stamps) {
            let key = slot.swap(0, Ordering::Relaxed);
            if key != 0 {
                deliver(key, stamp.load(Ordering::Relaxed));
                delivered += 1;
            }
        }
        delivered
    }
}

static DEFERRED_INTERRUPTS: DeferredInterrupts = DeferredInterrupts::new();

/// P9-a: signal all interrupt objects bound to `irq`. Called from the timer/device IRQ
/// handler via `set_interrupt_hook`. Wakes Sora after the IRQ epilogue when the boot
/// floor is current.
extern "C" fn signal_irq(irq: u32) {
    let now_ns = kumo_hal::active::monotonic_nanos();
    // Drain the console here, not only on the boot floor. Even with bounded runaway preemption,
    // the IRQ handler is the lowest-latency place to notice an escape sequence from a busy child.
    if let Some(action) = crate::conin::poll_from_irq() {
        crate::conin::run_action_in_irq(action);
    }
    // A device SPI is level-triggered: the line stays asserted until its driver services the
    // device, so re-enabling it at EOI re-fires immediately and storms — which starves the very
    // driver child that would ack it. Mask here, unmask in `complete_interrupt_source` when the
    // driver calls `InterruptComplete`. Mirrors the TLMM GPIO mask/unmask contract. Timer is a
    // PPI (< 32).
    if irq >= 32 {
        kumo_hal::active::mask_spi_interrupt(irq);
    }
    // NEVER take the panicking borrow from IRQ context: an interrupt can land while ordinary
    // kernel code holds `SoraState` (e.g. the shell draining a command), and `with_sora_mut` would
    // double-borrow and panic. If the state is busy, keep the device line MASKED and defer the
    // delivery to the next IRQ that can take the borrow — the periodic timer tick at the latest.
    // Unmasking instead was a livelock: the line is still asserted and EOI has already happened,
    // so the GIC re-delivers before the interrupted holder executes one more instruction, the
    // holder never releases the borrow, and only the UART poll above stays alive. That was the
    // Orange Pi wedge whenever a USB keyboard was armed (sysrq `?`/`r` answer, `t` and quiesce
    // do not). DESIGN/016: a level line stays masked until `InterruptComplete`. — TIMBERDOODLE
    // The kernel unit snapshot precedes any Sora borrow and also runs on timer
    // ticks while the driver has the shared physical line masked. — KESTREL
    #[cfg(feature = "arch_aarch64")]
    let display_fault = kumo_hal::active::display_fault_poll(irq);
    let delivered = try_with_sora_mut(|sora| {
        #[cfg(feature = "arch_aarch64")]
        if let Some(fault) = display_fault {
            sora.engine.signal_display_fault(fault);
        }
        let late = DEFERRED_INTERRUPTS
            .drain(|key, stamp_ns| sora.engine.signal_interrupt_at(key, stamp_ns));
        sora.engine.signal_interrupt_at(irq, now_ns);
        //j725
        // Record how late the sweep would be before it runs, then the running maxima/counts,
        // and print one record every 1024 sweeps. — TIMBERDOODLE
        let sweep_late = sora.engine.timer_sweep_late(now_ns);
        sora.engine.signal_timers(now_ns);
        if sweep_late > SWEEP_MAX_LATE_NS.load(Ordering::Relaxed) {
            SWEEP_MAX_LATE_NS.store(sweep_late, Ordering::Relaxed);
        }
        let sweeps = SWEEP_COUNT.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        if sweeps & 0x3ff == 0 {
            // A sampling record: DEBUG (PLAN/032 Q2). — TEAL (J985_r52_001)
            crate::klog_at!(
                kumo_abi::sys::log_level::DEBUG,
                "sched: sweeps={} max-late={}ns busy-skips={} timer-skips={}\n",
                sweeps,
                SWEEP_MAX_LATE_NS.load(Ordering::Relaxed),
                IRQ_BUSY_SKIPS.load(Ordering::Relaxed),
                TIMER_TICK_SKIPS.load(Ordering::Relaxed)
            );
        }
        //j824
        // AX2 deadlines are one more completion source beside timers. The sweep only marks
        // records complete and collects callers: it never switches or blocks in IRQ.
        // — TIMBERDOODLE
        let calls = sora.engine.sweep_pending_calls(now_ns);
        (late, calls)
    });
    let Some((late, calls)) = delivered else {
        //j725
        // A busy SoraState borrow skips the whole signal path, timer sweep included. Count it,
        // and count the timer PPI separately: those ticks are dropped rather than deferred.
        // — TIMBERDOODLE
        IRQ_BUSY_SKIPS.fetch_add(1, Ordering::Relaxed);
        if irq < 32 {
            TIMER_TICK_SKIPS.fetch_add(1, Ordering::Relaxed);
            crate::user_thread::census_dropped_tick();
        }
        // A full deferral set would lose this line rather than storm the machine; with
        // `DEFERRED_INTERRUPT_SLOTS` far above any board's device-line count it cannot fill.
        if irq >= 32 {
            let _ = DEFERRED_INTERRUPTS.defer(irq, now_ns);
        }
        return;
    };
    // S0: counted on delivery, not on entry, so a deferred line is scored once, when it lands.
    for _ in 0..late {
        crate::ipcstat::note_device_irq();
    }
    if irq >= 32 {
        crate::ipcstat::note_device_irq();
    }
    //j824
    // Deadline completions collected under the engine borrow. Child callers get an explicit
    // safe reschedule (Channel is not in that class); Sora goes through the deferred user
    // wake. No switch happens here; the ordinary payers below run it. — TIMBERDOODLE
    for caller in calls.child_callers {
        crate::user_thread::wake_child_waiting_on_channel_for_call(caller);
    }
    if calls.sora_wake {
        crate::user_thread::request_user_wake();
    }
    crate::user_thread::reschedule_pending_after_irq_signal_if_safe();
    // Timer ticks only: a busy device stream must not drive peer rotation or inflate the runaway
    // budget, or a driver servicing a fast controller would be preempted for doing its job well.
    if irq < 32 {
        // j881: charge the tick before any rotation, to what it interrupted.
        crate::user_thread::census_tick();
        crate::user_thread::preempt_child_on_timer_tick_if_safe();
    }
    // Wake Sora if parked — InterruptWait uses park_current_user().
    if crate::user_thread::is_started()
        && !crate::user_thread::is_done()
        && crate::user_thread::is_parked()
    {
        crate::user_thread::wake_user_after_irq_signal();
    }
}

/// P9-e: check the net channel for a handle transferred by Sora. Returns true if
/// a handle was received.
pub fn net_check_transfer() -> bool {
    with_sora_mut(|sora| {
        let Some(channel) = sora.engine.ipc_mut().channel_pair_mut(sora.net_channel) else {
            return false;
        };
        match channel.read(sora.net_kernel_end) {
            Ok(message) => !message.handles().is_empty(),
            Err(_) => false,
        }
    })
}

/// P9-c: send `data` on the network channel, wake Sora (loopback server echoes it),
/// and read the reply. Returns bytes copied into `buf`.
pub fn net_loopback(data: &[u8], buf: &mut [u8]) -> usize {
    if !crate::user_thread::is_started()
        || crate::user_thread::is_done()
        || !crate::user_thread::is_parked()
    {
        return 0;
    }
    with_sora_mut(|sora| {
        let Ok(message) = Message::new(4, data, &[]) else {
            return;
        };
        let Ok(msg) = KernelMessage::from_borrowed(message) else {
            return;
        };
        let Some(channel) = sora.engine.ipc_mut().channel_pair_mut(sora.net_channel) else {
            return;
        };
        let _ = channel.write(sora.net_kernel_end, msg);
    });
    let net_koid = with_sora(|sora| sora.net_koid);
    signal_and_wake(net_koid);
    with_sora_mut(|sora| {
        let Some(channel) = sora.engine.ipc_mut().channel_pair_mut(sora.net_channel) else {
            return 0;
        };
        match channel.read(sora.net_kernel_end) {
            Ok(reply) => {
                let bytes = reply.bytes();
                let n = bytes.len().min(buf.len());
                buf[..n].copy_from_slice(&bytes[..n]);
                n
            }
            Err(_) => 0,
        }
    })
}

#[derive(Clone, Copy, Debug, Default)]
pub struct UserReport {
    pub entered: bool,
    pub syscalls: u32,
    pub wrote: usize,
    pub chan: (u32, u32),
    pub exit_code: u64,
    /// Bytes the kernel read back from the root channel after the process exited.
    pub handshake: [u8; 32],
    pub handshake_len: usize,
    /// Number of Sora restart attempts (0 = first run succeeded).
    pub attempts: u32,
    /// True if Sora is alive and parked on its console channel (a live server).
    pub serving: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UsermodeError {
    Initrd(InitrdError),
    MissingSora,
    Bootstrap(UserBootstrapError),
    Image(UserImageError),
    BootInfoFrameAllocation,
    #[cfg(feature = "arch_aarch64")]
    DeviceTableMemory(Errno),
    #[cfg(feature = "arch_aarch64")]
    DisplayIoMmuTopology,
    #[cfg(feature = "arch_aarch64")]
    DisplayDmaStop,
    UserThreadInit(crate::user_thread::UserSchedError),
    BadSegmentRange,
    ChannelSetup,
    /// Sora exited non-zero after all restart attempts were exhausted.
    SoraExhausted {
        exit_code: u64,
        attempts: u32,
    },
}

impl From<InitrdError> for UsermodeError {
    fn from(error: InitrdError) -> Self {
        Self::Initrd(error)
    }
}

impl From<UserBootstrapError> for UsermodeError {
    fn from(error: UserBootstrapError) -> Self {
        Self::Bootstrap(error)
    }
}

impl From<UserImageError> for UsermodeError {
    fn from(error: UserImageError) -> Self {
        Self::Image(error)
    }
}

fn user_range_ok(process: &Process, ptr: u64, len: u64) -> bool {
    let vmar = process.root_vmar();
    let base = vmar.base();
    match (base.checked_add(vmar.len()), ptr.checked_add(len)) {
        (Some(vmar_end), Some(end)) => ptr >= base && end <= vmar_end,
        _ => false,
    }
}

/// Queue bytes for the userspace framebuffer owner without switching threads. This
/// helper is safe to call while an SVC already holds `&mut SoraState`: it takes that
/// borrow explicitly instead of re-entering through `with_sora_mut`. `signal_ports`
/// marks drv-fb runnable; the scheduler pumps it at the next ordinary boundary.
fn queue_framebuffer_console(sora: &mut SoraState, bytes: &[u8]) -> bool {
    let Ok(message) = Message::new(1, bytes, &[]) else {
        return false;
    };
    let Ok(message) = KernelMessage::from_borrowed(message) else {
        return false;
    };
    let Some(channel) = sora.engine.ipc_mut().channel_pair_mut(sora.console_channel) else {
        return false;
    };
    if channel.write(sora.console_kernel_end, message).is_err() {
        return false;
    }
    sora.engine
        .signal_ports(sora.console_koid, kumo_abi::Signals::READABLE);
    true
}

/// Direct diagnostics always retain the HAL's selected serial sink. Once drv-fb has claimed the
/// framebuffer, enqueue to its console as well; [`early_console_write`] already suppresses only
/// its dormant framebuffer cursor while continuing an injected PL011. This keeps Pi uart10/RP1
/// diagnostics alive without letting two painters touch the glass. — KESTREL 2026-07-18
fn console_write_in_state(sora: &mut SoraState, bytes: &[u8]) {
    let kernel_owns_fb = kumo_hal::active::framebuffer_console_owned_by_kernel();
    let queued_to_owner = !kernel_owns_fb && queue_framebuffer_console(sora, bytes);
    let (_, write_hal) = console_delivery_plan(kernel_owns_fb, queued_to_owner);
    if write_hal {
        serial_mirror(bytes, queued_to_owner && display_terminal_answers(sora));
    }
}

/// Whether a separate display terminal — drv-fb, holding the claimed framebuffer — reads the
/// console channel and answers status queries. Not while the kernel paints the glass, not when
/// there is no glass (QEMU's Sora reads the console channel itself), and not when Sora claimed
/// the framebuffer for itself. — TEAL
fn display_terminal_answers(sora: &SoraState) -> bool {
    !kumo_hal::active::framebuffer_console_owned_by_kernel()
        && sora
            .framebuffer_owner
            .is_some_and(|owner| owner != sora.process.koid())
}

/// The serial copy's status-query filter between console writes ([`crate::termquery`]).
static SERIAL_QUERY_STRIP: AtomicU32 = AtomicU32::new(0);
/// Held while one console write runs the filter; a write that nests inside it (an interrupt's
/// diagnostic) goes to the serial sink raw rather than interleave with the held bytes.
static SERIAL_QUERY_BUSY: AtomicBool = AtomicBool::new(false);

/// Mirror one console fragment to the HAL's serial sink. While drv-fb's terminal holds the
/// console (this fragment was queued to it) that terminal answers status queries, so they are
/// taken out of the serial copy and the serial terminal never answers a second time. — TEAL
fn serial_mirror(bytes: &[u8], drv_fb_answers: bool) {
    if SERIAL_QUERY_BUSY.swap(true, Ordering::Acquire) {
        kumo_hal::active::early_console_write(bytes);
        return;
    }
    let mut strip =
        crate::termquery::QueryStrip::unpack(SERIAL_QUERY_STRIP.load(Ordering::Relaxed));
    if drv_fb_answers {
        strip.feed(bytes, kumo_hal::active::early_console_write);
    } else {
        strip.flush(kumo_hal::active::early_console_write);
        kumo_hal::active::early_console_write(bytes);
    }
    SERIAL_QUERY_STRIP.store(strip.pack(), Ordering::Relaxed);
    SERIAL_QUERY_BUSY.store(false, Ordering::Release);
}

/// J984_r51_001 (PLAN/032 Q1): serial alone, for a log piece serial's level shows and the
/// console's does not. Whatever the status-query filter holds goes out first, to serial only.
pub(crate) fn serial_only(bytes: &[u8]) {
    if SERIAL_QUERY_BUSY.swap(true, Ordering::Acquire) {
        kumo_hal::active::early_serial_write(bytes);
        return;
    }
    let mut strip =
        crate::termquery::QueryStrip::unpack(SERIAL_QUERY_STRIP.load(Ordering::Relaxed));
    strip.flush(kumo_hal::active::early_serial_write);
    kumo_hal::active::early_serial_write(bytes);
    SERIAL_QUERY_STRIP.store(strip.pack(), Ordering::Relaxed);
    SERIAL_QUERY_BUSY.store(false, Ordering::Release);
}

/// J984_r51_001: echo a log piece to the sinks its level reached (see `kmsg::Echo`). Serial's
/// level is a floor under the console's, so a piece the console shows is shown on both.
fn console_write_sinks_in_state(sora: &mut SoraState, bytes: &[u8], echo: crate::kmsg::Echo) {
    if echo.console {
        console_write_in_state(sora, bytes);
    } else if echo.serial {
        serial_only(bytes);
    }
}

/// Largest piece the boot replay sends drv-fb at once (J559): the size of every other console
/// write. drv-fb used to read its channel 256 bytes at a time, and a channel read drops what
/// does not fit, so a 4 KiB replay showed only the banner's first 256 bytes on the glass.
const FRAMEBUFFER_CONSOLE_PIECE: usize = 256;

/// `LogWrite` (J559): keep `(level, ptr, len)` from `source` in the kernel log, and echo it the
/// way `DebugWrite` writes to each sink whose level allows (J984_r51_001: the console and
/// serial each have one). The caller checks the buffer against its own address space
/// (`readable`). Returns the byte count, or `u64::MAX` for a bad level or buffer.
fn log_write_in_state(sora: &mut SoraState, source: KoId, readable: bool, r: &[u64]) -> u64 {
    let level = r[0];
    let user_ptr = r[1];
    let len = (r[2] as usize).min(256);
    if level > u64::from(crate::kmsg::DEBUG) || !readable {
        return u64::MAX;
    }
    let bytes = unsafe { core::slice::from_raw_parts(user_ptr as *const u8, len) };
    let started = kumo_hal::active::monotonic_nanos();
    let echo = crate::kmsg::record(source.0, level as u8, bytes);
    console_write_sinks_in_state(sora, bytes, echo);
    // j882: the boot CPU census also times LogWrite. It found each echoed line costing
    // 35-170 ms in the kernel framebuffer console's per-line whole-glass scroll. — TEAL
    crate::user_thread::census_log_write(
        echo.any(),
        kumo_hal::active::monotonic_nanos().saturating_sub(started),
    );
    len as u64
}

/// Pure dual-sink policy for [`console_write_without_switch`] (host-tested).
///
/// The first result says the userspace framebuffer owner receives the fragment. The second says
/// the HAL is also called. That HAL call is not a second framebuffer paint: its ownership latch
/// suppresses the dormant cursor and leaves only a selected UART active. — KESTREL 2026-07-18
fn console_delivery_plan(kernel_owns_fb: bool, queued_to_owner: bool) -> (bool, bool) {
    (!kernel_owns_fb && queued_to_owner, true)
}

/// Write a kernel console fragment without switching threads, honouring the framebuffer
/// ownership epoch (J246). While the kernel owns the glass it paints via the HAL; once
/// drv-fb has claimed the framebuffer the HAL cursor is dormant, so the fragment is queued to the
/// owner's console channel while the HAL call continues only a selected serial sink. This
/// is the path every kernel `klog!` falls back to (via `bootstrap::console::write`) when
/// routing through the Sora console server is not active. Re-entrancy safe: if the
/// `SoraState` borrow is unavailable (or Sora does not yet exist) the fragment falls back
/// to the HAL path rather than double-borrowing (GUIDANCE/006 §2.1).
pub(crate) fn console_write_without_switch(bytes: &[u8]) {
    let kernel_owns = kumo_hal::active::framebuffer_console_owned_by_kernel();
    let (queued, answers) = if kernel_owns {
        (false, false)
    } else {
        try_with_sora_mut(|sora| {
            let queued = queue_framebuffer_console(sora, bytes);
            (queued, queued && display_terminal_answers(sora))
        })
        .unwrap_or((false, false))
    };
    let (_, write_hal) = console_delivery_plan(kernel_owns, queued);
    if write_hal {
        serial_mirror(bytes, answers);
    }
}

fn run_sora_child_without_borrow(
    process_handle: Handle,
    entry: u64,
    sp: u64,
    arg: u64,
    arg2: u64,
    flags: u64,
) -> i32 {
    let run_flags = ProcessRunFlags(flags);
    // SH4: the handle table that owns `process_handle` and stages the transferred args is
    // the CALLER's, not Sora's — an ordinary process spawns its own children. Resolve it
    // by caller koid exactly as ProcessKill does.
    let caller_koid = match crate::user_thread::current_process_koid() {
        Some(koid) => koid,
        None => return Errno::Internal.status(),
    };
    if run_flags.contains(ProcessRunFlags::ASYNC) {
        return with_sora_mut(|sora| {
            let caller_ptr: *mut Process = if caller_koid == sora.process.koid() {
                &raw mut sora.process
            } else {
                match sora.engine.process_by_koid_mut(caller_koid) {
                    Some(process) => process as *mut Process,
                    None => return Errno::BadHandle.status(),
                }
            };
            let caller = unsafe { &mut *caller_ptr };
            match sora.engine.dispatch(
                caller,
                KernelCall::ProcessRun {
                    process_handle,
                    entry,
                    sp,
                    arg,
                    arg2,
                    flags,
                },
            ) {
                KernelCallResult::Status(status) => status,
                _ => Errno::Internal.status(),
            }
        });
    }

    let prepared = with_sora_mut(|sora| {
        let caller_ptr: *mut Process = if caller_koid == sora.process.koid() {
            &raw mut sora.process
        } else {
            match sora.engine.process_by_koid_mut(caller_koid) {
                Some(process) => process as *mut Process,
                None => return Err(Errno::BadHandle.status()),
            }
        };
        let caller = unsafe { &mut *caller_ptr };
        let proc_koid =
            match caller
                .handles()
                .require(process_handle, ObjectKind::Process, Rights::WRITE)
            {
                Ok(entry) => entry.koid,
                Err(_) => return Err(Errno::BadHandle.status()),
            };
        let Some(target) = sora.engine.process_by_koid(proc_koid) else {
            return Err(Errno::BadHandle.status());
        };
        let Some(ttbr0) = target.ttbr0 else {
            return Err(Errno::InvalidArgs.status());
        };
        let root_vmar = target.root_vmar();

        if run_flags.contains(ProcessRunFlags::TRANSFER_ARG)
            && run_flags.contains(ProcessRunFlags::TRANSFER_ARG2)
            && arg != 0
            && arg == arg2
        {
            return Err(Errno::InvalidArgs.status());
        }
        // AX4: refuse a full resident set before staging anything. The blocking path commits
        // its grants before switching into the child (the child must see them), and a commit
        // consumes the source's transfer handle, so it cannot be undone afterwards. The gate
        // in `run_prepared_child` still decides admission; this preflight only guarantees a
        // refusal leaves Sora's handle table untouched.
        if !crate::user_thread::resident_has_capacity() {
            return Err(Errno::BadState.status());
        }
        //j825
        // AX4: a spawn that cannot fit its fixed kernel allocations is refused here, before
        // any grant is staged or consumed, exactly like a capacity refusal. The per-spawn
        // gate inside `spawn_child_async`/`run_child` remains authoritative; this preflight
        // only guarantees a memory refusal leaves Sora's handle table untouched and never
        // reaches `alloc`'s panic path. — TIMBERDOODLE
        if !crate::user_thread::spawn_heap_ready() {
            return Err(Errno::NoMemory.status());
        }

        let target_ptr = match sora.engine.process_by_koid_mut(proc_koid) {
            Some(child) => child as *mut Process,
            None => return Err(Errno::BadHandle.status()),
        };
        let (child_arg, child_arg2, grants) = unsafe {
            let child_handles = (*target_ptr).handles_mut();
            let (child_arg, first) = match stage_process_arg(
                caller.handles(),
                child_handles,
                arg,
                run_flags.contains(ProcessRunFlags::TRANSFER_ARG),
            ) {
                Ok(staged) => staged,
                Err(error) => return Err(crate::syscall::errno_from_object(error).status()),
            };
            let (child_arg2, second) = match stage_process_arg(
                caller.handles(),
                child_handles,
                arg2,
                run_flags.contains(ProcessRunFlags::TRANSFER_ARG2),
            ) {
                Ok(staged) => staged,
                Err(error) => {
                    let _ = rollback_process_grants(child_handles, &[first]);
                    return Err(crate::syscall::errno_from_object(error).status());
                }
            };
            (child_arg, child_arg2, [first, second])
        };

        let temp_process = Process::from_parts(proc_koid, root_vmar);
        let thread = match Thread::new(
            sora.engine.objects_mut(),
            &temp_process,
            0,
            0,
            DEFAULT_KERNEL_STACK_SIZE,
        ) {
            Ok(thread) => thread,
            Err(_) => {
                let child_handles = unsafe { (*target_ptr).handles_mut() };
                let _ = rollback_process_grants(child_handles, &grants);
                return Err(Errno::NoMemory.status());
            }
        };
        if commit_process_grants(caller.handles_mut(), &grants).is_err() {
            let child_handles = unsafe { (*target_ptr).handles_mut() };
            let _ = rollback_process_grants(child_handles, &grants);
            return Err(Errno::Internal.status());
        }
        Ok((thread, proc_koid, root_vmar, ttbr0, child_arg, child_arg2))
    });

    match prepared {
        Ok((thread, proc_koid, root_vmar, ttbr0, child_arg, child_arg2)) => {
            crate::user_thread::run_prepared_child(
                thread, proc_koid, root_vmar, ttbr0, entry, sp, child_arg, child_arg2,
            )
        }
        Err(status) => status,
    }
}

fn wait_sora_port_without_borrow(port: Handle) -> u64 {
    let should_wait = Errno::ShouldWait.status();
    loop {
        let result = with_sora_mut(|sora| {
            sora.engine
                .dispatch(&mut sora.process, KernelCall::PortWait { port })
        });
        match result {
            KernelCallResult::PortPacket(packet) => return packet.source.0 as u64,
            KernelCallResult::Status(status)
                if status == should_wait && crate::user_thread::is_started() =>
            {
                crate::user_thread::park_current_user();
            }
            _ => return 0,
        }
    }
}

enum ChildReadOutcome {
    Message {
        len: u64,
        handle: u64,
        //j824
        /// A call request this read consumed; the SVC frame splats its words.
        call: Option<CallDelivery>,
    },
    ShouldWait(KoId),
    Done,
}

enum SoraReadOutcome {
    Message {
        len: u64,
        handle: u64,
        call: Option<CallDelivery>,
    },
    ShouldWait,
    Done,
}

enum ChildPortWaitOutcome {
    Packet(KoId),
    ShouldWait(KoId),
    Done,
}

enum ChildInterruptWaitOutcome {
    /// The pending count and the consumed delivery's top-half stamp.
    Fired(u64, u64),
    ShouldWait(KoId),
    Done,
}

enum ChildDeviceCtxWaitOutcome {
    Status(u64),
    ShouldWait(KoId),
    Done,
}

/// `FutexWait`: compare the user word against `expected`, and park only if they match.
///
/// Returns `Ok` when the thread was woken by a `FutexWake`, and `ShouldWait` when the value had
/// already changed — the caller's cue to re-read and loop rather than sleep. That "already
/// changed" answer is what closes the lost-wakeup race from userspace's side: a waker that updates
/// the word before waking is never missed, because a waiter arriving late simply finds the new
/// value and does not sleep at all.
fn futex_wait(process_koid: KoId, addr: u64, expected: u32) -> u64 {
    // A futex word is a `u32` and must be aligned: an unaligned or null address is a caller bug,
    // not a value that happens not to match.
    if addr == 0 || addr % 4 != 0 {
        return Errno::InvalidArgs.status() as u32 as u64;
    }

    let matched = with_sora_mut(|sora| {
        let Some(process) = sora.engine.process_by_koid_mut(process_koid) else {
            return None;
        };
        if !user_range_ok(process, addr, 4) {
            return None;
        }
        // The calling process's TTBR0 is active for the duration of its own syscall, so its user
        // memory is directly readable here — the same access the persona bridge makes.
        let observed = unsafe { core::ptr::read_volatile(addr as *const u32) };
        Some(observed == expected)
    });

    match matched {
        None => Errno::InvalidArgs.status() as u32 as u64,
        // Value already moved on: do not sleep, and say why, so the caller re-checks.
        Some(false) => Errno::ShouldWait.status() as u32 as u64,
        Some(true) => {
            crate::user_thread::park_current_child_on_futex(process_koid, addr);
            // Control returns here only once a `FutexWake` released this thread.
            Errno::Ok.status() as u32 as u64
        }
    }
}

/// Both Sora and resident children use the same ChannelWrite argument decoder. The child's
/// old arm discarded the optional transfer slot, so a valid reply silently lost its VMO.
/// User bytes have already passed the calling process's range check. — TIMBERDOODLE
fn write_channel_message(
    engine: &mut SyscallEngine,
    process: &mut Process,
    r: &[u64],
    bytes: &[u8],
) -> u64 {
    //J973_r39_002: x3's low half is the transfer handle, its high half the write flags.
    let handle = r[3] as u32;
    let handles = [Handle(handle)];
    let transfer = if handle == 0 { &[][..] } else { &handles[..] };
    let message = match Message::new(1, bytes, transfer) {
        Ok(message) => message,
        Err(_) => return u64::MAX,
    };
    let channel = Handle(r[0] as u32);
    let call = if r[3] & kumo_abi::sys::CHANNEL_WRITE_BOUNDED != 0 {
        KernelCall::ChannelWriteBounded { channel, message }
    } else {
        KernelCall::ChannelWrite { channel, message }
    };
    match engine.dispatch(process, call) {
        KernelCallResult::Status(status) => status as u32 as u64,
        _ => u64::MAX,
    }
}

//J973_r39_002
/// A resident child's bounded write: `ShouldWait` from a full inbox parks the thread on its own
/// endpoint until a read drains the peer's inbox or the peer closes, then the write is tried
/// again with the same bytes and handle (a refused write moves nothing). — TEAL
fn write_child_channel_parking(process_koid: KoId, r: &[u64]) -> u64 {
    enum Outcome {
        Done(u64),
        Park(KoId),
    }
    loop {
        let outcome = with_sora_mut(|sora| {
            let Some(child_ptr) = sora
                .engine
                .process_by_koid_mut(process_koid)
                .map(|p| p as *mut Process)
            else {
                return Outcome::Done(u64::MAX);
            };
            let child = unsafe { &mut *child_ptr };
            let user_ptr = r[1];
            let len = (r[2] as usize).min(MAX_CHANNEL_BYTES);
            if !user_range_ok(child, user_ptr, len as u64) {
                return Outcome::Done(u64::MAX);
            }
            let own_end = match child.handles().get(Handle(r[0] as u32)) {
                Ok(entry) => entry.koid,
                Err(_) => return Outcome::Done(Errno::BadHandle.status() as u32 as u64),
            };
            let bytes = unsafe { core::slice::from_raw_parts(user_ptr as *const u8, len) };
            let status = write_channel_message(&mut sora.engine, child, r, bytes);
            if status == Errno::ShouldWait.status() as u32 as u64 {
                Outcome::Park(own_end)
            } else {
                Outcome::Done(status)
            }
        });
        match outcome {
            Outcome::Done(status) => return status,
            Outcome::Park(own_end) => {
                crate::user_thread::park_current_child_on_channel_writable(own_end)
            }
        }
    }
}

/// `nonblock` (SH4, `CHANNEL_READ_NONBLOCK`): an empty inbox answers `Errno::ShouldWait`
/// in x0 instead of parking — relibc's nonblocking pipe reads map it to EAGAIN. — TEAL
fn read_child_channel_without_borrow(
    process_koid: KoId,
    channel: Handle,
    user_buf: u64,
    cap: usize,
    nonblock: bool,
) -> (u64, u64, Option<CallDelivery>) {
    loop {
        let outcome = with_sora_mut(|sora| {
            let Some(child_ptr) = sora
                .engine
                .process_by_koid_mut(process_koid)
                .map(|p| p as *mut Process)
            else {
                return ChildReadOutcome::Done;
            };
            let child = unsafe { &mut *child_ptr };
            if !user_range_ok(child, user_buf, cap as u64) {
                return ChildReadOutcome::Done;
            }
            let wait_koid = match child.handles().get(channel) {
                Ok(entry) => entry.koid,
                Err(_) => return ChildReadOutcome::Done,
            };

            match sora
                .engine
                .dispatch(child, KernelCall::ChannelRead { channel })
            {
                KernelCallResult::Message(message) => {
                    let bytes = message.bytes();
                    let n = bytes.len().min(cap);
                    unsafe {
                        core::ptr::copy_nonoverlapping(bytes.as_ptr(), user_buf as *mut u8, n)
                    };
                    let handle = message.handles().first().map(|h| h.0 as u64).unwrap_or(0);
                    //j824
                    // The receiver's own frame carries a call's words; legacy readers still
                    // got the bytes above. Consumed records are never splatted twice.
                    // — TIMBERDOODLE
                    let reader = crate::user_thread::current_thread_koid().unwrap_or(KoId(0));
                    let call = sora.engine.note_call_read(child, channel, &message, reader);
                    if let Some(delivery) = call {
                        crate::user_thread::set_current_call(reader, delivery.index);
                        ChildReadOutcome::Message {
                            len: delivery.len as u64,
                            handle: 0,
                            call: Some(delivery),
                        }
                    } else {
                        ChildReadOutcome::Message {
                            len: n as u64,
                            handle,
                            call: None,
                        }
                    }
                }
                KernelCallResult::Status(status) if status == Errno::ShouldWait.status() => {
                    ChildReadOutcome::ShouldWait(wait_koid)
                }
                _ => ChildReadOutcome::Done,
            }
        });

        match outcome {
            ChildReadOutcome::Message { len, handle, call } => return (len, handle, call),
            ChildReadOutcome::ShouldWait(_) if nonblock => {
                return (Errno::ShouldWait.status() as u32 as u64, 0, None);
            }
            ChildReadOutcome::ShouldWait(wait_koid) => {
                crate::user_thread::park_current_child_on_channel(wait_koid);
            }
            ChildReadOutcome::Done => return (0, 0, None),
        }
    }
}

/// Read one message for Sora without carrying its `RefMut` across a scheduler switch.
///
/// Sora multiplexes several channels on one thread, so an unrelated kernel wake must also be
/// allowed to release this read. Preserve the original contract: park once, retry once, and
/// return an empty read if the wake belonged to another channel.
fn read_sora_channel_without_borrow(
    channel: Handle,
    user_buf: u64,
    cap: usize,
) -> (u64, u64, Option<CallDelivery>) {
    let mut parked_once = false;
    loop {
        let outcome = with_sora_mut(|sora| {
            if !user_range_ok(&sora.process, user_buf, cap as u64) {
                return SoraReadOutcome::Done;
            }

            match sora
                .engine
                .dispatch(&mut sora.process, KernelCall::ChannelRead { channel })
            {
                KernelCallResult::Message(message) => {
                    let bytes = message.bytes();
                    let n = bytes.len().min(cap);
                    unsafe {
                        core::ptr::copy_nonoverlapping(bytes.as_ptr(), user_buf as *mut u8, n)
                    };
                    let handle = message.handles().first().map(|h| h.0 as u64).unwrap_or(0);
                    //j824
                    let reader = crate::user_thread::current_thread_koid().unwrap_or(KoId(0));
                    let call = sora
                        .engine
                        .note_call_read(&sora.process, channel, &message, reader);
                    if let Some(delivery) = call {
                        crate::user_thread::set_current_call(reader, delivery.index);
                        SoraReadOutcome::Message {
                            len: delivery.len as u64,
                            handle: 0,
                            call: Some(delivery),
                        }
                    } else {
                        SoraReadOutcome::Message {
                            len: n as u64,
                            handle,
                            call: None,
                        }
                    }
                }
                KernelCallResult::Status(status) if status == Errno::ShouldWait.status() => {
                    SoraReadOutcome::ShouldWait
                }
                _ => SoraReadOutcome::Done,
            }
        });

        match outcome {
            SoraReadOutcome::Message { len, handle, call } => return (len, handle, call),
            SoraReadOutcome::ShouldWait if !parked_once && crate::user_thread::is_started() => {
                parked_once = true;
                crate::user_thread::park_current_user();
            }
            SoraReadOutcome::ShouldWait | SoraReadOutcome::Done => return (0, 0, None),
        }
    }
}

//j824
/// The AX2 synchronous call, end to end from a caller's SVC.
///
/// All engine work (validation, the request into the peer inbox, port readiness and the
/// receiver pre-admission) happens in ONE `with_sora_mut`, then that borrow is dropped
/// before `on_donation` and before the caller parks. `block_current` selects the receiver
/// that was just admitted: that is the direct switch, with no new context-switch or HAL
/// code. A lost wake is impossible on the single-core kernel because no other syscall can
/// run between the completion check and the park.
fn channel_call_without_borrow(
    caller_process: KoId,
    channel: Handle,
    deadline_ns: u64,
    payload_len: usize,
    payload: [u64; 4],
) -> (u64, u64, [u64; 4]) {
    if payload_len > kumo_abi::MAX_CALL_BYTES {
        return (Errno::InvalidArgs.status() as u32 as u64, 0, [0; 4]);
    }
    let Some(caller_thread) = crate::user_thread::current_thread_koid() else {
        return (Errno::Internal.status() as u32 as u64, 0, [0; 4]);
    };
    let mut caller_is_sora = false;
    let installed = with_sora_mut(|sora| {
        caller_is_sora = caller_process == sora.process.koid();
        // Identify a parked receiver from the peer endpoint before mutably borrowing the
        // caller's process table. Sora is not in the wait queue; she qualifies when she
        // holds the peer end and is parked. A queued call just stays in the inbox.
        let peer_koid = {
            let handles = if caller_is_sora {
                Some(sora.process.handles())
            } else {
                sora.engine
                    .process_by_koid(caller_process)
                    .map(|process| process.handles())
            };
            handles.and_then(|handles| {
                handles.get(channel).ok().and_then(|entry| {
                    sora.engine
                        .ipc()
                        .endpoints_for(entry.koid)
                        .ok()
                        .map(|endpoints| endpoints.peer_koid)
                })
            })
        };
        let served_by = peer_koid.and_then(|peer| {
            if sora
                .process
                .handles()
                .holds(peer, ObjectKind::Channel, Rights::empty())
            {
                if crate::user_thread::is_parked() {
                    Some(crate::user_thread::sora_thread_koid())
                } else {
                    None
                }
            } else {
                crate::user_thread::channel_call_waiter(peer)
            }
        });
        // Raw pointers keep the existing engine/child aliasing pattern; the caller table and
        // the engine cannot be borrowed mutably at once through ordinary references.
        let caller_ptr = if caller_is_sora {
            &mut sora.process as *mut Process
        } else {
            sora.engine
                .process_by_koid_mut(caller_process)
                .map(|process| process as *mut Process)
                .ok_or(Errno::BadHandle)?
        };
        let caller = unsafe { &mut *caller_ptr };
        let ticket = sora.engine.begin_channel_call(
            caller,
            channel,
            caller_thread,
            caller_process,
            caller_is_sora,
            deadline_ns,
            payload_len,
            payload,
            served_by,
        )?;
        // A receiver that was not parked still gets ordinary port readability.
        sora.engine
            .signal_ports(ticket.peer_end, kumo_abi::Signals::READABLE);
        Ok::<_, Errno>(ticket)
    });
    let ticket = match installed {
        Ok(ticket) => ticket,
        Err(errno) => return (errno.status() as u32 as u64, 0, [0; 4]),
    };
    // The Sora borrow is dropped. Pre-admit the parked receiver without switching, then
    // record the slot handoff exactly once (sched-1 keeps it a no-op at the level). The
    // caller's `block_current` below selects this receiver: that IS the direct switch.
    // — TIMBERDOODLE
    if let Some(to) = ticket.served_by {
        if let Some(priority) = crate::user_thread::pre_admit_call_receiver(to) {
            crate::user_thread::donate_call_slot(caller_thread, to, priority);
            with_sora_mut(|sora| {
                sora.engine.note_call_donation(
                    ticket.index,
                    CallDonation {
                        from: caller_thread,
                        to,
                        priority,
                    },
                );
            });
        }
    }
    loop {
        let completion = with_sora_mut(|sora| {
            sora.engine
                .take_call_completion(ticket.index, caller_thread)
        });
        match completion {
            CallCompletion::Pending => {
                if caller_is_sora {
                    crate::user_thread::park_current_user();
                } else {
                    crate::user_thread::park_current_child_on_channel(ticket.caller_end);
                }
            }
            CallCompletion::Ready {
                status,
                len,
                words,
                legacy_reply,
                caller_end,
            } => {
                if legacy_reply {
                    with_sora_mut(|sora| sora.engine.pop_legacy_reply(caller_end, len, words));
                }
                return (status.status() as u32 as u64, len as u64, words);
            }
        }
    }
}

/// A child server's `ChannelReply`. The per-thread current_call slot survives a re-park
/// without a reply; a missing slot or a caller that died is BadState and the reply is
/// discarded. — TIMBERDOODLE
fn channel_reply_without_borrow_child(payload_len: usize, payload: [u64; 4]) -> u64 {
    if payload_len > kumo_abi::MAX_CALL_BYTES {
        return Errno::InvalidArgs.status() as u32 as u64;
    }
    let Some(server) = crate::user_thread::current_thread_koid() else {
        return Errno::BadState.status() as u32 as u64;
    };
    let Some(call) = crate::user_thread::current_call_of(server) else {
        return Errno::BadState.status() as u32 as u64;
    };
    match with_sora_mut(|sora| {
        sora.engine
            .channel_reply(call, server, payload_len, payload)
    }) {
        Ok(wake) => {
            wake_call_caller(wake);
            Errno::Ok.status() as u32 as u64
        }
        Err(errno) => errno.status() as u32 as u64,
    }
}

/// Make a completed call's caller runnable. Sora uses the deferred user wake; a child uses
/// the channel wake with an explicit safe reschedule. Never switches. — TIMBERDOODLE
fn wake_call_caller(wake: CallWake) {
    if wake.caller_is_sora {
        crate::user_thread::request_user_wake();
    } else {
        crate::user_thread::wake_child_waiting_on_channel_for_call(wake.caller_end);
    }
}

fn wait_child_port_without_borrow(process_koid: KoId, port: Handle) -> u64 {
    loop {
        let outcome = with_sora_mut(|sora| {
            let Some(child_ptr) = sora
                .engine
                .process_by_koid_mut(process_koid)
                .map(|p| p as *mut Process)
            else {
                return ChildPortWaitOutcome::Done;
            };
            let child = unsafe { &mut *child_ptr };
            let wait_koid = match child.handles().get(port) {
                Ok(entry) => entry.koid,
                Err(_) => return ChildPortWaitOutcome::Done,
            };

            match sora.engine.dispatch(child, KernelCall::PortWait { port }) {
                KernelCallResult::PortPacket(packet) => ChildPortWaitOutcome::Packet(packet.source),
                KernelCallResult::Status(status) if status == Errno::ShouldWait.status() => {
                    ChildPortWaitOutcome::ShouldWait(wait_koid)
                }
                _ => ChildPortWaitOutcome::Done,
            }
        });

        match outcome {
            ChildPortWaitOutcome::Packet(source) => return source.0 as u64,
            ChildPortWaitOutcome::ShouldWait(wait_koid) => {
                crate::user_thread::park_current_child_on_port(wait_koid);
            }
            ChildPortWaitOutcome::Done => return 0,
        }
    }
}

/// Returns `(count, stamp_ns)`: `InterruptWait`'s x0 and x1. — TIMBERDOODLE
fn wait_child_interrupt_without_borrow(process_koid: KoId, interrupt: Handle) -> (u64, u64) {
    loop {
        let outcome = with_sora_mut(|sora| {
            let Some(child_ptr) = sora
                .engine
                .process_by_koid_mut(process_koid)
                .map(|p| p as *mut Process)
            else {
                return ChildInterruptWaitOutcome::Done;
            };
            let child = unsafe { &mut *child_ptr };
            let wait_koid = match child.handles().get(interrupt) {
                Ok(entry) => entry.koid,
                Err(_) => return ChildInterruptWaitOutcome::Done,
            };

            match sora
                .engine
                .dispatch(child, KernelCall::InterruptWait { interrupt })
            {
                KernelCallResult::Handle(count) => ChildInterruptWaitOutcome::Fired(
                    count.0 as u64,
                    sora.engine.interrupt_consumed_stamp(wait_koid),
                ),
                KernelCallResult::Status(status) if status == Errno::ShouldWait.status() => {
                    ChildInterruptWaitOutcome::ShouldWait(wait_koid)
                }
                _ => ChildInterruptWaitOutcome::Done,
            }
        });

        match outcome {
            ChildInterruptWaitOutcome::Fired(count, stamp_ns) => return (count, stamp_ns),
            ChildInterruptWaitOutcome::ShouldWait(wait_koid) => {
                crate::user_thread::park_current_child_on_interrupt(wait_koid);
            }
            ChildInterruptWaitOutcome::Done => return (0, 0),
        }
    }
}

fn wait_child_device_ctx_fault_without_borrow(process_koid: KoId, ctx: Handle) -> u64 {
    loop {
        let outcome = with_sora_mut(|sora| {
            let Some(child_ptr) = sora
                .engine
                .process_by_koid_mut(process_koid)
                .map(|p| p as *mut Process)
            else {
                return ChildDeviceCtxWaitOutcome::Done;
            };
            let child = unsafe { &mut *child_ptr };
            let wait_koid = child.handles().get(ctx).ok().map(|entry| entry.koid);

            match sora
                .engine
                .dispatch(child, KernelCall::DeviceCtxWaitFault { ctx })
            {
                KernelCallResult::Status(status) if status == Errno::ShouldWait.status() => {
                    match wait_koid {
                        Some(wait_koid) => ChildDeviceCtxWaitOutcome::ShouldWait(wait_koid),
                        None => ChildDeviceCtxWaitOutcome::Status(status as u32 as u64),
                    }
                }
                KernelCallResult::Status(status) => {
                    ChildDeviceCtxWaitOutcome::Status(status as u32 as u64)
                }
                _ => ChildDeviceCtxWaitOutcome::Done,
            }
        });

        match outcome {
            ChildDeviceCtxWaitOutcome::Status(status) => return status,
            ChildDeviceCtxWaitOutcome::ShouldWait(wait_koid) => {
                crate::user_thread::park_current_child_on_device_ctx_fault(wait_koid);
            }
            ChildDeviceCtxWaitOutcome::Done => return u64::MAX,
        }
    }
}

/// Tears down the current process before it exits: closes all handles (firing PEER_CLOSED
/// on any channels) and signals TERMINATED on its process object so the supervisor wakes up.
fn teardown_current_process_and_signal() {
    if let Some(koid) = crate::user_thread::current_process_koid() {
        teardown_process_and_signal(koid);
    }
}

/// Close every handle `koid` holds and signal `TERMINATED`: the handle half of an exit, shared
/// by `ProcessExit` (the current process) and `ProcessKill` (another one, J556).
fn teardown_process_and_signal(koid: KoId) {
    // Surviving channel ends whose peer this exit closes. Their readers are woken after the
    // Sora borrow below ends (GUIDANCE/006 §2.1).
    let mut closed_peers = Vec::new();
    //j824
    // AX2 callers this teardown must make runnable, separated from ordinary peer wakes so
    // they get the explicit safe reschedule. — TIMBERDOODLE
    let mut call_peers = Vec::new();
    let mut sora_call_wake = false;
    let reclaim_framebuffer = with_sora_mut(|sora| {
        // The dying process can no longer be a caller: tombstone its records first, so any
        // late reply is discarded instead of overwriting a completion.
        sora.engine.abandon_calls_for_process(koid);
        let reclaim_framebuffer = sora.framebuffer_owner == Some(koid);
        if reclaim_framebuffer {
            sora.framebuffer_owner = None;
        }
        let primary = koid == sora.process.koid();
        let handles = if primary {
            sora.process.handles_mut().drain()
        } else {
            let Some(proc) = sora.engine.process_by_koid_mut(koid) else {
                return reclaim_framebuffer;
            };
            proc.handles_mut().drain()
        };
        //j719
        // Two passes: every drained entry owns its capability reference until it drops, so
        // the registry may only judge an endpoint's last owner after the whole table has
        // been released. — TIMBERDOODLE
        let mut drained = Vec::new();
        for entry in handles {
            let kind = entry.kind;
            let koid = entry.koid;
            drop(entry);
            drained.push((kind, koid));
        }
        for (kind, koid) in drained {
            //j871
            // SH4: an endpoint a duplicate still owns elsewhere (a pipe end the parent
            // kept, or one passed on to a grandchild) outlives this process: no close,
            // no call completion, and its port watches stay. — TEAL
            if kind == kumo_abi::ObjectKind::Channel
                && sora.engine.ipc_mut().endpoint_still_owned(koid)
            {
                continue;
            }
            match kind {
                kumo_abi::ObjectKind::Channel => {
                    if let Ok(peer_koids) = sora.engine.ipc_mut().close_by_koid(koid) {
                        for peer_koid in peer_koids {
                            sora.engine
                                .signal_ports(peer_koid, kumo_abi::Signals::PEER_CLOSED);
                            closed_peers.push(peer_koid);
                        }
                    }
                    //j824
                    // A call whose peer end (or this caller end) just closed completes
                    // PeerClosed exactly once; collect the callers to wake after the borrow.
                    for wake in sora.engine.complete_calls_on_endpoint_closed(koid) {
                        if wake.caller_is_sora {
                            sora_call_wake = true;
                        } else {
                            call_peers.push(wake.caller_end);
                        }
                    }
                }
                // A dying driver's hardware authority is soft-state (DESIGN/002 §3):
                // reclaim its Resource grants so a restarted instance
                // re-binds cleanly instead of stacking orphaned entries in the engine.
                kumo_abi::ObjectKind::Resource => {
                    sora.engine.release_resource(koid);
                }
                //j825
                // AX4: a timer handle is the timer's whole lifetime. The handle drain used
                // to leave its binding in the engine, so every actor left a `TimerBinding`
                // behind and each timer IRQ swept an ever-growing list. — TIMBERDOODLE
                kumo_abi::ObjectKind::Timer => {
                    sora.engine.release_timer(koid);
                }
                _ => {}
            }
            // Any object this process owned may have been a port or a watched object;
            // drop port bindings on either side so a dead watch never lingers.
            if !matches!(
                kind,
                kumo_abi::ObjectKind::DeviceCtx | kumo_abi::ObjectKind::Interrupt
            ) {
                sora.engine.release_port_bindings(koid);
            }
        }
        //j825
        // AX4: every drained entry has now dropped its owner. Reclaim the port/channel
        // records (and the registry slack a burst of actors left) that this process was the
        // last owner of. This is what keeps a spawn/teardown cycle's kernel heap flat; the
        // `true` asks for exact capacity release, because the census that follows a fill
        // compares this heap with the pre-fill one. — TIMBERDOODLE
        sora.engine.reclaim_unowned_ipc(true);
        // Drained entries have now dropped their capability owners. Retain uncertain
        // contexts and retire final IRQ owners before publishing termination; surviving
        // duplicates/grants keep their interrupt binding and watches. No re-entry. — KESTREL
        //j732
        // A dead child's mapping records are references too: release them before the VMO pass
        // so the buffers it mapped can retire (J731). Sora's own teardown keeps hers.
        // — TIMBERDOODLE
        //j825
        // AX4: the record is kept only while its mapping records still reference VMOs. Once
        // every mapping cleared, `retire_vmos` has run and the process object has been
        // signalled, the slot is clearable and reusable; a kept mapping (a refused live-tree
        // clear) retains the record exactly as J731 required. — TIMBERDOODLE
        let mut clear_slot = false;
        if !primary {
            let (released, kept) = sora.engine.release_process_mappings(koid);
            if kept != 0 {
                // A kernel object id: INFO (PLAN/032 leak rule). — TEAL (J985_r52_001)
                crate::klog_at!(
                    kumo_abi::sys::log_level::INFO,
                    "teardown: process {} kept {} of {} mappings (clear refused)\n",
                    koid.0,
                    kept,
                    released + kept
                );
            }
            clear_slot = kept == 0;
            // AX1/AX4: with the mapping records gone, retire the address space: release the
            // ASID and free its L0-L3 table frames plus the anonymous stack leaves
            // AddressSpaceCreate installed outside any VMO. This happens before
            // `retire_vmos` can hand the same frames to a new owner, and even when the
            // process recorded no mappings — every built space owns a root and an ASID.
            // VMO-backed leaf frames stay referenced by their entries until `retire_vmos`
            // releases them below; every free follows the ASID release. Sora's own root is
            // retired by `discard_previous_runtime`. — TIMBERDOODLE
            if let Some((root, user_stack)) = sora
                .engine
                .process_by_koid(koid)
                .and_then(|proc| proc.ttbr0.map(|root| (root, proc.user_stack())))
                // A record that stays may be torn down again. AArch64 notices by the ASID;
                // AMD64 cannot, so there such a process keeps its tables.
                .filter(|_| clear_slot || cfg!(feature = "arch_aarch64"))
            {
                crate::mm::retire_user_aspace(root, user_stack);
            }
        }
        sora.engine.retire_device_contexts();
        sora.engine.retire_interrupts();
        // AX4: Sora's own process lives outside `engine.processes`, so this pass must be
        // told about her handle table explicitly. Anonymous VMO frames are now reclaimable;
        // without her reference a VMO still named by a live Sora handle could be retired.
        sora.engine.retire_vmos(Some(&sora.process));
        if primary {
            sora.process.signal(kumo_abi::Signals::TERMINATED);
        } else if let Some(proc) = sora.engine.process_by_koid_mut(koid) {
            proc.signal(kumo_abi::Signals::TERMINATED);
        } else {
            return reclaim_framebuffer;
        }
        sora.engine
            .signal_ports(koid, kumo_abi::Signals::TERMINATED);
        if clear_slot {
            sora.engine.clear_process_slot(koid);
        }
        reclaim_framebuffer
    });
    // J547: a child parked in `ChannelRead` on a surviving end waits on that endpoint, not on
    // a port, so `signal_ports` alone left it asleep forever. Every per-launch `fatfs` sat
    // like that after its client exited, and on the opi5 each one kept a USB block-client
    // slot until the stick refused the fifth `ls`. Its retried read now sees `PeerClosed`.
    // — TIMBERDOODLE
    for peer in closed_peers {
        crate::user_thread::wake_child_waiting_on_channel(peer);
        //J973_r39_002: and a bounded writer parked behind the dead reader's full inbox.
        crate::user_thread::wake_children_waiting_to_write(peer);
    }
    for peer in call_peers {
        crate::user_thread::wake_child_waiting_on_channel_for_call(peer);
    }
    if sora_call_wake {
        crate::user_thread::request_user_wake();
    }
    if reclaim_framebuffer {
        kumo_hal::active::reclaim_framebuffer_console();
    }
}

/// SH5 `ThreadSpawn`: a sibling thread in the caller's own process. Returns the status and
/// the new thread's koid. — TEAL
fn spawn_thread_without_borrow(entry: u64, sp: u64, arg: u64) -> (kumo_abi::Status, u64) {
    let Some(caller) = crate::user_thread::current_process_koid() else {
        return (Errno::Internal.status(), 0);
    };
    if entry == 0 || sp == 0 || sp % 16 != 0 {
        return (Errno::InvalidArgs.status(), 0);
    }
    with_sora_mut(|sora| {
        if caller == sora.process.koid() {
            return (Errno::NotSupported.status(), 0);
        }
        let Some(process) = sora.engine.process_by_koid(caller) else {
            return (Errno::BadHandle.status(), 0);
        };
        let Some(ttbr0) = process.ttbr0 else {
            return (Errno::InvalidArgs.status(), 0);
        };
        let root_vmar = process.root_vmar();
        match crate::user_thread::spawn_thread(
            sora.engine.objects_mut(),
            caller,
            root_vmar,
            ttbr0,
            entry,
            sp,
            arg,
        ) {
            Ok(koid) => (Errno::Ok.status(), koid.0 as u64),
            Err(status) => (status, 0),
        }
    })
}

/// SH5 `ThreadExit`: unmap the exiting thread's own stack through the ordinary self-only
/// `VmarUnmap` rule (exact recorded mapping), then reclaim its frames at once with a census
/// that includes Sora's own table (as process teardown does).
fn unmap_own_mapping_without_borrow(caller: KoId, virt: u64, len: u64) -> kumo_abi::Status {
    with_sora_mut(|sora| {
        let Some(process) = sora.engine.process_by_koid_mut(caller) else {
            return Errno::BadHandle.status();
        };
        let process = process as *mut Process;
        let status = match sora.engine.dispatch(
            unsafe { &mut *process },
            KernelCall::VmarUnmap {
                process_handle: kumo_abi::INVALID_HANDLE,
                virt,
                len,
            },
        ) {
            KernelCallResult::Status(status) => status,
            _ => Errno::Internal.status(),
        };
        if status == Errno::Ok.status() {
            sora.engine.retire_vmos(Some(&sora.process));
        }
        status
    })
}

/// SH6 `FaultHandlerSet`: record the calling thread's synchronous-fault entry and its
/// alternate stack. Only the range's place inside the caller's own address space is
/// checked here; an entry or stack that is not mapped faults again on delivery, and the
/// registration is one-shot, so that second fault takes the ordinary contained path. — TEAL
fn set_fault_handler_without_borrow(
    entry: u64,
    stack_base: u64,
    stack_size: u64,
) -> kumo_abi::Status {
    let Some(caller) = crate::user_thread::current_process_koid() else {
        return Errno::Internal.status();
    };
    let stack_top = if entry == 0 {
        0
    } else if stack_size == 0 {
        if stack_base != 0 {
            return Errno::InvalidArgs.status();
        }
        0
    } else {
        let Some(top) = stack_base.checked_add(stack_size) else {
            return Errno::InvalidArgs.status();
        };
        let in_range = with_sora(|sora| {
            if caller == sora.process.koid() {
                return None;
            }
            sora.engine
                .process_by_koid(caller)
                .map(|process| user_range_ok(process, stack_base, stack_size))
        });
        match in_range {
            None => return Errno::NotSupported.status(),
            Some(false) => return Errno::InvalidArgs.status(),
            Some(true) => top & !15,
        }
    };
    if crate::user_thread::set_current_fault_entry(entry, stack_top) {
        Errno::Ok.status()
    } else {
        Errno::NotSupported.status()
    }
}

/// SH6 synchronous-fault redirect (HAL `set_fault_resume_hook`, consulted before
/// [`fault_hook`]). A resident thread that registered a `FaultHandlerSet` entry and took a
/// data/instruction abort (SIGSEGV), an alignment fault (SIGBUS) or an undefined
/// instruction (SIGILL) resumes at that entry. Only its saved registers change: the kernel
/// writes no user memory and builds no frame on a user stack; the relibc trampoline builds
/// `siginfo_t` itself. The registration is consumed, so a fault inside the handler is not
/// redirected again. This is the narrow exception to PROPOSAL/004 §1 ratified for SH6:
/// the thread was already stopped by its own fault. Asynchronous signals stay messages.
/// Every other exception class (BRK, SVC from AArch32, ...) and every unregistered thread
/// returns 0: the ordinary TOWER-and-teardown path. — TEAL
#[cfg(feature = "arch_aarch64")]
extern "C" fn fault_resume_hook(esr: u64, far: u64, frame: *mut u64) -> u64 {
    const SIGILL: u64 = 4;
    const SIGBUS: u64 = 7;
    const SIGSEGV: u64 = 11;
    // Trap-frame word indices (`kumo_svc_common`): x0..x30, then ELR, SPSR, SP_EL0.
    const X30: usize = 30;
    const ELR: usize = 31;
    const SP_EL0: usize = 33;
    if frame.is_null() || !crate::user_thread::is_started() {
        return 0;
    }
    let signo = match (esr >> 26) & 0x3f {
        0x20 | 0x24 => SIGSEGV,
        0x22 | 0x26 => SIGBUS,
        0x00 | 0x0e => SIGILL,
        _ => return 0,
    };
    let Some((entry, stack_top)) = crate::user_thread::take_current_fault_entry() else {
        return 0;
    };
    // SAFETY: `frame` is the faulting exception's live 34-word trap frame on this
    // thread's kernel stack (`kumo_svc_common`); the vector restores it right after.
    let (fault_pc, fault_sp, fault_lr) = unsafe {
        let fault_pc = *frame.add(ELR);
        let fault_sp = *frame.add(SP_EL0);
        // J966_r33_001: the faulting x30 names the caller when `pc` is in a shared leaf
        // (an allocator, memcpy); read it before the handler frame clears it.
        let fault_lr = *frame.add(X30);
        let sp = if stack_top != 0 {
            stack_top & !15
        } else {
            fault_sp.wrapping_sub(256) & !15
        };
        *frame.add(0) = signo;
        *frame.add(1) = far;
        *frame.add(2) = esr;
        *frame.add(3) = fault_pc;
        *frame.add(4) = fault_sp;
        *frame.add(X30) = 0;
        *frame.add(ELR) = entry;
        *frame.add(SP_EL0) = sp;
        (fault_pc, fault_sp, fault_lr)
    };
    let process = crate::user_thread::current_process_koid().map_or(0, |koid| koid.0);
    let thread = crate::user_thread::current_thread_koid().map_or(0, |koid| koid.0);
    // Once per delivered signal, with object ids and addresses: DEBUG (PLAN/032 §3.1).
    // — TEAL (J985_r52_001)
    crate::klog_at!(
        crate::kmsg::DEBUG,
        "signal: process {:#x} thread {:#x} sig {} addr {:#x} pc {:#x} lr {:#x} sp {:#x} -> handler\n",
        process,
        thread,
        signo,
        far,
        fault_pc,
        fault_lr,
        fault_sp
    );
    1
}

/// `ProcessKill` (J556). Resolve and check the target under the borrow, then stop its threads
/// and close its handles outside it, in the order an exit uses: the threads first, so no wake the
/// teardown causes can re-admit one. The report says what the process was doing, which is the
/// question a supervisor that gave up on it cannot otherwise answer. — TIMBERDOODLE
fn kill_process_without_borrow(handle: Handle, code: u64, flags: u64) -> kumo_abi::Status {
    // SH6-b: the status the kill reports (0 keeps J556's 137) and the TREE flag.
    let code = if code == 0 {
        crate::user_thread::KILLED_EXIT_CODE
    } else {
        code
    };
    if flags & !kumo_abi::sys::PROCESS_KILL_TREE != 0 {
        return Errno::InvalidArgs.status();
    }
    let Some(caller) = crate::user_thread::current_process_koid() else {
        return Errno::Internal.status();
    };
    let target = with_sora(|sora| {
        let caller_process = if caller == sora.process.koid() {
            &sora.process
        } else {
            sora.engine
                .process_by_koid(caller)
                .ok_or(Errno::BadHandle)?
        };
        sora.engine.process_kill_target(caller_process, handle)
    });
    let target = match target {
        Ok(target) => target,
        Err(error) => return error.status(),
    };
    if flags & kumo_abi::sys::PROCESS_KILL_TREE != 0 {
        // SH6-b: the target's whole spawn tree, deepest first, each with the same status —
        // authority over a process covers what it spawned. — TEAL
        let tree = crate::user_thread::process_descendants(target);
        for member in tree.iter().rev() {
            let report = crate::user_thread::kill_process_threads_with(*member, code);
            teardown_process_and_signal(*member);
            crate::klog!(
                "kill: process {:#x} (tree of {:#x}): {} thread(s), status {:#x}\n",
                member.0,
                target.0,
                report.killed,
                code
            );
        }
    }
    let report = crate::user_thread::kill_process_threads_with(target, code);
    // Asked before the teardown closes that endpoint. A thread parked on a channel that already
    // held a message missed its wake, which is a kernel fault. Parked on an empty one, it was
    // waiting on a peer that never answered.
    // The peer names the channel to whoever holds its other end.
    let channel = report.parked_channel.and_then(|koid| {
        with_sora_mut(|sora| {
            let ipc = sora.engine.ipc_mut();
            let signals = ipc.channel_signals_by_koid(koid).ok()?;
            let peer = ipc.peer_koid_for(koid).ok()?;
            Some((peer, signals.contains(kumo_abi::Signals::READABLE)))
        })
    });
    teardown_process_and_signal(target);
    match (report.parked_on, channel) {
        (Some((kind, object)), Some((peer, unread))) => crate::klog!(
            "kill: process {:#x}: {} thread(s), parked on {} {:#x} (peer {:#x}, {})\n",
            target.0,
            report.killed,
            kind,
            object,
            peer.0,
            if unread {
                "messages waiting: a missed wake"
            } else {
                "empty"
            }
        ),
        (Some((kind, object)), None) => crate::klog!(
            "kill: process {:#x}: {} thread(s), parked on {} {:#x}\n",
            target.0,
            report.killed,
            kind,
            object
        ),
        (None, _) => crate::klog!(
            "kill: process {:#x}: {} thread(s), {} ready to run\n",
            target.0,
            report.killed,
            report.ready
        ),
    }
    Errno::Ok.status()
}

/// Exit code stamped on a thread the kernel terminated for faulting (vs. a clean
/// `ProcessExit`). Cosmetic for resident children (the supervisor detects death by the reap).
const EL0_FAULT_EXIT_CODE: u64 = 0xFA17;

/// A process is exiting via a syscall; if the exit code is non-zero this is an *abend* (a
/// microservice that gave up, not a clean shutdown), so raise a TOWER before it is reaped —
/// the same no-silent-failure rule [`fault_hook`] enforces for CPU faults. A clean
/// `exit(0)` returns immediately and is never reported. For a system-critical victim this
/// never returns (the TOWER halts); otherwise it emits the reversed-TOWER banner and
/// returns so the normal teardown/restart path proceeds.
fn raise_tower_on_abend(exit_code: u64) {
    if exit_code == 0 {
        return;
    }
    //j871
    // SH4: a spawned child's status is its live parent's to collect (waitpid); `exit(7)`
    // under a waiting parent is a result, not a microservice that gave up. — TEAL
    if crate::user_thread::current_exit_is_collected_by_parent() {
        return;
    }
    let victim = crate::user_thread::current_process_koid();
    let (sora_koid, fb_owner) =
        try_with_sora_mut(|sora| (Some(sora.process.koid()), sora.framebuffer_owner == victim))
            .unwrap_or((None, false));
    if fb_owner {
        kumo_hal::active::reclaim_framebuffer_console();
    }
    let emit: fn(&[u8]) = if fb_owner {
        kumo_hal::active::early_console_write
    } else {
        console_write_without_switch
    };
    crate::tower::raise(
        crate::tower::Cause::Abend { exit_code },
        victim,
        fb_owner,
        sora_koid,
        emit,
    );
}

/// A non-mutating snapshot of the active AArch64 EL0 leaf and the instruction bytes it names.
/// Kept stack-only for the fault path. Zeroes mean the walk could not prove a valid leaf.
#[derive(Clone, Copy, Default)]
struct UserFaultProbe {
    pte: u64,
    phys: u64,
    insn: u64,
}

#[cfg(feature = "arch_aarch64")]
const AARCH64_PA_MASK: u64 = 0x0000_ffff_ffff_f000;

#[cfg(feature = "arch_aarch64")]
fn read_phys_u64(phys: u64) -> u64 {
    let mut bytes = [0u8; 8];
    kumo_hal::active::read_phys(phys, &mut bytes);
    u64::from_le_bytes(bytes)
}

#[cfg(feature = "arch_aarch64")]
fn aarch64_table_base(desc: u64) -> Option<u64> {
    (desc & 0b11 == 0b11).then_some(desc & AARCH64_PA_MASK)
}

#[cfg(feature = "arch_aarch64")]
fn aarch64_leaf_phys(desc: u64, va: u64, level: u8) -> Option<u64> {
    let shift = match level {
        1 => 30, // 1 GiB block
        2 => 21, // 2 MiB block
        3 => 12, // 4 KiB page
        _ => return None,
    };
    let expected_type = if level == 3 { 0b11 } else { 0b01 };
    if desc & 0b11 != expected_type {
        return None;
    }
    let offset_mask = (1u64 << shift) - 1;
    Some((desc & AARCH64_PA_MASK & !offset_mask) | (va & offset_mask))
}

/// Walk the current four-level 4 KiB TTBR0 tree through the permanent TTBR1 physmap. This does
/// not execute `AT`, fill a TLB, change address spaces, allocate, or take a lock, so observing a
/// first-fetch failure cannot make it disappear. It supports the L3 pages used by Sora plus the
/// L1/L2 block forms for completeness. — KESTREL 2026-07-18
#[cfg(feature = "arch_aarch64")]
fn probe_active_user_instruction(va: u64) -> UserFaultProbe {
    let root = kumo_hal::active::read_user_aspace_root() & AARCH64_PA_MASK;
    if root == 0 {
        return UserFaultProbe::default();
    }
    let indices = [
        ((va >> 39) & 0x1ff) as u64,
        ((va >> 30) & 0x1ff) as u64,
        ((va >> 21) & 0x1ff) as u64,
        ((va >> 12) & 0x1ff) as u64,
    ];
    let mut table = root;
    for (level, index) in indices.into_iter().enumerate() {
        let desc = read_phys_u64(table + index * 8);
        let level = level as u8;
        if level >= 1 {
            if let Some(phys) = aarch64_leaf_phys(desc, va, level) {
                let mut bytes = [0u8; 4];
                kumo_hal::active::read_phys(phys, &mut bytes);
                return UserFaultProbe {
                    pte: desc,
                    phys,
                    insn: u32::from_le_bytes(bytes) as u64,
                };
            }
        }
        let Some(next) = aarch64_table_base(desc) else {
            return UserFaultProbe {
                pte: desc,
                ..UserFaultProbe::default()
            };
        };
        table = next;
    }
    UserFaultProbe::default()
}

#[cfg(not(feature = "arch_aarch64"))]
fn probe_active_user_instruction(_va: u64) -> UserFaultProbe {
    UserFaultProbe::default()
}

/// HAL fault hook (registered via `set_fault_hook`): an EL0 thread took a non-SVC sync
/// exception — a *user* fault (bad access / illegal instruction). Contain it: terminate just
/// that thread and switch to the scheduler, so one server's crash never halts the kernel
/// (DESIGN/002, §5.6). Never returns to the faulting context.
extern "C" fn fault_hook(esr: u64, elr: u64, far: u64, lr: u64, sp: u64, frame: *const u64) -> ! {
    // `frame` is the trap frame `kumo_svc_common` built: x0..x30 at indices 0..30. Pull the
    // few GP registers that pin a bad-pointer fault (x0 = first arg / `self`, x1, x19 = a
    // callee-saved pointer holding self/sret across calls, x29 = frame pointer). SAFETY:
    // `frame` points at the live, fully-populated 31-entry register file on the kernel stack.
    let (rx0, rx1, rx19, rx29) = if frame.is_null() {
        (0, 0, 0, 0)
    } else {
        unsafe { (*frame.add(0), *frame.add(1), *frame.add(19), *frame.add(29)) }
    };
    let victim = crate::user_thread::current_process_koid();
    let probe = probe_active_user_instruction(elr);
    // Identify the supervisor + framebuffer ownership without risking a double-borrow
    // panic: a fault can land mid-SVC while `SoraState` is already borrowed, so use the
    // non-panicking accessor. A borrowed/uninitialised cell yields `(None, false)` → the
    // fault classifies as system-critical (the honest default when we cannot prove the
    // victim is a restartable child).
    let (sora_koid, fb_owner) =
        try_with_sora_mut(|sora| (Some(sora.process.koid()), sora.framebuffer_owner == victim))
            .unwrap_or((None, false));
    if fb_owner {
        // The renderer itself faulted: no userspace consumer remains, so the kernel must
        // reclaim the glass before the TOWER can be painted onto it.
        kumo_hal::active::reclaim_framebuffer_console();
    }
    // Both console paths funnel through `early_console_write`; pick the one that honours the
    // framebuffer-ownership epoch for this fault.
    let emit: fn(&[u8]) = if fb_owner {
        kumo_hal::active::early_console_write
    } else {
        console_write_without_switch
    };
    // RULE (no silent failure): every process death raises a TOWER (`tower.rs`). A
    // system-critical victim — the supervisor root, or a fault before any supervisor
    // exists — never returns from `raise`: it halts and repaints the banner forever so the
    // disaster cannot scroll away (the X13s has no serial). A restartable microservice gets
    // the reversed-TOWER banner and `raise` returns, so we fall through to contained
    // teardown: reap it, signal `TERMINATED`, and the supervisor restarts it (DESIGN/002).
    crate::tower::raise(
        crate::tower::Cause::Fault {
            esr,
            elr,
            far,
            lr,
            sp,
            x0: rx0,
            x1: rx1,
            x19: rx19,
            x29: rx29,
            pte: probe.pte,
            phys: probe.phys,
            insn: probe.insn,
        },
        victim,
        fb_owner,
        sora_koid,
        emit,
    );
    if crate::user_thread::is_started() {
        teardown_current_process_and_signal();
        crate::user_thread::exit_current_user(EL0_FAULT_EXIT_CODE);
    }
    // No scheduler harness yet (early boot): fall back to the synchronous EL0 exit path.
    kumo_hal::active::el0_exit(EL0_FAULT_EXIT_CODE);
}

/// Dispatch the **target-agnostic** syscalls — the "pure" arms that are simply
/// `engine.dispatch(target, KernelCall::X { .. })` with uniform argument decoding and
/// result mapping, identical regardless of which process issued the SVC. Both SVC
/// dispatch chains route through this single helper: the async/resident-child chain
/// (`cp_koid != sora_koid`, `target == child`) and Sora's own chain
/// (`target == &mut sora.process`). A syscall added here is therefore available to
/// *every* caller at once.
///
/// This retires the recurring missing-child-arm bug class: each of `HandleDuplicate`
/// (J166, "so drv-blk never spawned"), the child `VmoRead` arm, and `HandleKoid`
/// (J248, "drv-fb: port setup failed") was a pure arm that existed in Sora's chain but
/// had to be hand-mirrored into the async chain, and a regression every time it was
/// forgotten. With one shared list the two chains can no longer drift on these arms.
///
/// Returns `true` when `num` named one of these shared syscalls (and `r` now holds the
/// result); `false` when it did not, leaving `r` untouched so the caller can handle its
/// chain-specific arms — the ones that genuinely differ between the two chains
/// (`DebugWrite` console routing, `ChannelRead`/`ChannelWrite`, the framebuffer claim's
/// owner koid, `ProcessCreate`'s parent job, `InterruptWait`'s parking loop).
///
/// User buffers are validated with [`user_range_ok`] against `target`, so the same call
/// issued by Sora or by a resident driver is checked against the *issuing* process's
/// own address space.
fn dispatch_object_syscall(
    engine: &mut SyscallEngine,
    target: &mut Process,
    num: u64,
    r: &mut [u64],
) -> bool {
    if num == Syscall::ClockGet as u64 {
        let result = match r[0] {
            kumo_abi::sys::clock::MONOTONIC => Ok(kumo_hal::active::monotonic_nanos()),
            kumo_abi::sys::clock::REALTIME => {
                crate::clock::realtime_nanos().ok_or(Errno::NotSupported)
            }
            _ => Err(Errno::InvalidArgs),
        };
        match result {
            Ok(nanos) => {
                r[0] = nanos;
                r[1] = 0;
            }
            Err(error) => {
                r[0] = 0;
                r[1] = error as u32 as u64;
            }
        }
    } else if num == Syscall::HandleClose as u64 {
        let handle = Handle(r[0] as u32);
        match engine.dispatch(target, KernelCall::HandleClose { handle }) {
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::HandleDuplicate as u64 {
        // Narrow-or-equal rights duplicate of a handle the issuer already holds (e.g. the
        // initrd VMO shared read-only with drv-blk). The engine enforces that rights can
        // only narrow (no ambient authority, PLAN §5.1). Was J166's missing async arm.
        let handle = Handle(r[0] as u32);
        let rights = Rights(r[1] as u32);
        match engine.dispatch(target, KernelCall::HandleDuplicate { handle, rights }) {
            KernelCallResult::Handle(dup) => r[0] = dup.0 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::HandleKoid as u64 {
        // The koid of a handle the issuer holds — drv-fb needs it to recognise its console
        // channel as the source of a `PortWait` wake (PortCreate + HandleKoid + PortBind).
        // Was J248's missing async arm.
        let handle = Handle(r[0] as u32);
        match engine.dispatch(target, KernelCall::HandleKoid { handle }) {
            KernelCallResult::Handle(koid_handle) => r[0] = koid_handle.0 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::VmoCreate as u64 {
        let size = r[0];
        match engine.dispatch(target, KernelCall::VmoCreate { size }) {
            KernelCallResult::Handle(handle) => r[0] = handle.0 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::VmoCreatePaged as u64 {
        let size = r[0];
        let ptr = r[1];
        let count = r[2];
        let valid = crate::mm::align_up(size)
            .is_some_and(|len| len != 0 && len / crate::mm::PAGE_SIZE == count)
            && ptr % 8 == 0
            && count
                .checked_mul(8)
                .is_some_and(|len| target.user_range_is_writable(ptr, len));
        if !valid {
            r[0] = u64::MAX;
            return true;
        }
        // Require mapped writable output, including the installed stack. The backend writes
        // only after allocation and handle publication succeed. — KESTREL
        match engine.dispatch(
            target,
            KernelCall::VmoCreatePaged {
                size,
                pages: ptr as *mut u64,
                count: count as usize,
            },
        ) {
            KernelCallResult::Handle(handle) => r[0] = handle.0 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::VmoCreateContiguous as u64 {
        // Two-register return: x0 = DMA VMO handle, x1 = physical base. On failure x0 is the
        // sentinel and x1 is cleared so a caller reading the pair never sees a stale phys.
        let size = r[0];
        match engine.dispatch(target, KernelCall::VmoCreateContiguous { size }) {
            KernelCallResult::HandleAndValue { handle, value } => {
                r[0] = handle.0 as u64;
                r[1] = value;
            }
            _ => {
                r[0] = u64::MAX;
                r[1] = 0;
            }
        }
    } else if num == Syscall::LogRead as u64 || num == Syscall::LogLevel as u64 {
        // The kernel log is system state: reading it or changing what the console shows takes
        // a Resource with MANAGE. Only the root resource carries it (children are minted
        // without), so in practice this is Sora's `dmesg` (J559).
        let resource = Handle(r[0] as u32);
        if target
            .handles()
            .require(resource, ObjectKind::Resource, Rights::MANAGE)
            .is_err()
        {
            r[0] = u64::MAX;
        } else if num == Syscall::LogLevel as u64 {
            // J984_r51_001 (PLAN/032 Q1): x2 names the sink; older callers pass 0, the console.
            match r[2] {
                kumo_abi::sys::LOG_SINK_CONSOLE => {
                    r[0] = if r[1] == kumo_abi::sys::LOG_LEVEL_QUERY {
                        u64::from(crate::kmsg::console_level())
                    } else {
                        u8::try_from(r[1])
                            .ok()
                            .and_then(crate::kmsg::set_console_level)
                            .map_or(u64::MAX, u64::from)
                    };
                }
                kumo_abi::sys::LOG_SINK_SERIAL => {
                    let reply = |(level, follows): (u8, bool)| {
                        u64::from(level)
                            | if follows {
                                kumo_abi::sys::LOG_LEVEL_FOLLOWS
                            } else {
                                0
                            }
                    };
                    r[0] = match r[1] {
                        kumo_abi::sys::LOG_LEVEL_QUERY => {
                            reply((crate::kmsg::serial_level(), crate::kmsg::serial_follows()))
                        }
                        kumo_abi::sys::LOG_LEVEL_FOLLOW => {
                            crate::kmsg::set_serial_level(None).map_or(u64::MAX, reply)
                        }
                        level => u8::try_from(level)
                            .ok()
                            .and_then(|level| crate::kmsg::set_serial_level(Some(level)))
                            .map_or(u64::MAX, reply),
                    };
                }
                kumo_abi::sys::LOG_SINK_ECHOES => {
                    let (console, serial) = crate::kmsg::echo_counts();
                    r[0] = console;
                    r[1] = serial;
                }
                _ => r[0] = u64::MAX,
            }
        } else {
            let offset = r[1];
            let user_buf = r[2];
            let len = (r[3] as usize).min(MAX_CHANNEL_BYTES);
            if !user_range_ok(target, user_buf, len as u64) {
                r[0] = u64::MAX;
                return true;
            }
            let dest = unsafe { core::slice::from_raw_parts_mut(user_buf as *mut u8, len) };
            let (n, next) = crate::kmsg::read(offset, dest);
            r[0] = n as u64;
            r[1] = next;
        }
    } else if num == Syscall::VmoRead as u64 {
        // A process reading a VMO it was handed (J186 capability-passing). Validate the
        // destination against the ISSUER's address space and resolve the handle in the
        // ISSUER's table. Kernel `VmoRead` caps each read at `VMO_TRANSFER_MAX` bytes.
        let vmo = Handle(r[0] as u32);
        let offset = r[1];
        let user_buf = r[2];
        let len = (r[3] as usize).min(kumo_abi::sys::VMO_TRANSFER_MAX);
        if !user_range_ok(target, user_buf, len as u64) {
            r[0] = u64::MAX;
            return true;
        }
        match engine.dispatch(
            target,
            KernelCall::VmoRead {
                vmo,
                offset,
                dest: user_buf as *mut u8,
                len,
            },
        ) {
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::VmoWrite as u64 {
        let vmo = Handle(r[0] as u32);
        let offset = r[1];
        let user_buf = r[2];
        let len = match vmo_write_len(r[3]) {
            Ok(len) => len,
            Err(error) => {
                r[0] = error.status() as u32 as u64;
                return true;
            }
        };
        if !user_range_ok(target, user_buf, len as u64) {
            r[0] = u64::MAX;
            return true;
        }
        match engine.dispatch(
            target,
            KernelCall::VmoWrite {
                vmo,
                offset,
                src: user_buf as *const u8,
                len,
            },
        ) {
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::PortCreate as u64 {
        match engine.dispatch(target, KernelCall::PortCreate) {
            KernelCallResult::Handle(handle) => r[0] = handle.0 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::PortBind as u64 {
        let port = Handle(r[0] as u32);
        let object = Handle(r[1] as u32);
        match engine.dispatch(target, KernelCall::PortBind { port, object }) {
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::PortUnbind as u64 {
        let port = Handle(r[0] as u32);
        let object = Handle(r[1] as u32);
        match engine.dispatch(target, KernelCall::PortUnbind { port, object }) {
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::TimerCreate as u64 {
        let delay_ns = r[0];
        let deadline_ns = kumo_hal::active::monotonic_nanos().checked_add(delay_ns);
        if delay_ns == 0 || deadline_ns.is_none() {
            r[0] = Errno::InvalidArgs.status() as u32 as u64;
        } else {
            match engine.dispatch(
                target,
                KernelCall::TimerCreate {
                    deadline_ns: deadline_ns.unwrap(),
                },
            ) {
                KernelCallResult::Handle(handle) => r[0] = handle.0 as u64,
                KernelCallResult::Status(status) => r[0] = status as u32 as u64,
                _ => r[0] = u64::MAX,
            }
        }
    } else if num == Syscall::RandomRead as u64 {
        // J947_r13_001 (SH9-c8): CSPRNG output into the caller's own memory. Any process may
        // ask; ShouldWait when the kernel was never seeded (no fallback entropy exists). — TEAL
        let user_buf = r[0];
        let len = r[1] as usize;
        r[1] = 0;
        r[0] = if r[2] != 0
            || len > kumo_abi::sys::RANDOM_READ_MAX
            || !user_range_ok(target, user_buf, len as u64)
        {
            Errno::InvalidArgs.status() as u32 as u64
        } else {
            let mut bytes = [0u8; kumo_abi::sys::RANDOM_READ_MAX];
            if crate::rng::fill(&mut bytes[..len]) {
                // SAFETY: `user_range_ok` proved `[user_buf, user_buf + len)` is the caller's.
                let dest = unsafe { core::slice::from_raw_parts_mut(user_buf as *mut u8, len) };
                dest.copy_from_slice(&bytes[..len]);
                bytes.fill(0);
                r[1] = len as u64;
                Errno::Ok.status() as u32 as u64
            } else {
                Errno::ShouldWait.status() as u32 as u64
            }
        };
    } else if num == Syscall::VmarSnapshot as u64 {
        r[0] = match engine.dispatch(
            target,
            KernelCall::VmarSnapshot {
                child: Handle(r[0] as u32),
                range: (r[2] != 0).then_some((r[1], r[2])),
            },
        ) {
            KernelCallResult::Status(status) => status as u32 as u64,
            _ => u64::MAX,
        };
    } else if num == Syscall::VmarMap as u64 {
        let process_handle = Handle(r[0] as u32);
        let vmo_handle = Handle(r[1] as u32);
        let vmo_offset = r[2];
        let virt = r[3];
        let len = r[4];
        let flags = PageFlags(r[5]);
        match engine.dispatch(
            target,
            KernelCall::VmarMap {
                process_handle,
                vmo_handle,
                vmo_offset,
                virt,
                len,
                flags,
            },
        ) {
            // Two-register return: x0 = status, x1 = the mapped address. x1 is only meaningful when
            // the caller asked the kernel to place the mapping, and is the address it passed
            // otherwise, so a caller that ignores it is unaffected.
            KernelCallResult::StatusAndValue { status, value } => {
                r[0] = status as u32 as u64;
                r[1] = value;
            }
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::VmarProtect as u64 {
        // SH6: PROT_NONE guard pages at one end of the caller's own mapping (std's
        // alternate signal stack). — TEAL
        match engine.dispatch(
            target,
            KernelCall::VmarProtect {
                process_handle: Handle(r[0] as u32),
                virt: r[1],
                len: r[2],
                prot: r[3],
            },
        ) {
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::VmarUnmap as u64 {
        let process_handle = Handle(r[0] as u32);
        let virt = r[1];
        let len = r[2];
        match engine.dispatch(
            target,
            KernelCall::VmarUnmap {
                process_handle,
                virt,
                len,
            },
        ) {
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::ResourceMintMmio as u64 {
        let resource = Handle(r[0] as u32);
        let phys_base = r[1];
        let len = r[2];
        match engine.dispatch(
            target,
            KernelCall::ResourceMintMmio {
                resource,
                phys_base,
                len,
            },
        ) {
            KernelCallResult::Handle(handle) => r[0] = handle.0 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::ResourceCreateChild as u64 {
        let parent = Handle(r[0] as u32);
        let phys_base = r[1];
        let len = r[2];
        // The IRQ window is packed into the fourth argument: (base << 32) | count.
        let irq_base = (r[3] >> 32) as u32;
        let irq_count = r[3] as u32;
        match engine.dispatch(
            target,
            KernelCall::ResourceCreateChild {
                parent,
                phys_base,
                len,
                irq_base,
                irq_count,
            },
        ) {
            KernelCallResult::Handle(handle) => r[0] = handle.0 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::InterruptCreate as u64 {
        let resource = Handle(r[0] as u32);
        let irq = r[1] as u32;
        match engine.dispatch(target, KernelCall::InterruptCreate { resource, irq }) {
            KernelCallResult::Handle(handle) => r[0] = handle.0 as u64,
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::InterruptComplete as u64 {
        let interrupt = Handle(r[0] as u32);
        match engine.dispatch(target, KernelCall::InterruptComplete { interrupt }) {
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::AddressSpaceCreate as u64 {
        let process_handle = Handle(r[0] as u32);
        let stack_virt = r[1];
        let stack_size = r[2];
        match engine.dispatch(
            target,
            KernelCall::AddressSpaceCreate {
                process_handle,
                stack_virt,
                stack_size,
            },
        ) {
            KernelCallResult::Handle(handle) => r[0] = handle.0 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::ThreadCreate as u64 {
        let process_handle = Handle(r[0] as u32);
        match engine.dispatch(target, KernelCall::ThreadCreate { process_handle }) {
            KernelCallResult::Handle(handle) => r[0] = handle.0 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::ThreadStart as u64 {
        let thread_handle = Handle(r[0] as u32);
        let entry = r[1];
        let sp = r[2];
        let arg = r[3];
        match engine.dispatch(
            target,
            KernelCall::ThreadStart {
                thread_handle,
                entry,
                sp,
                arg,
            },
        ) {
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::ChannelCreate as u64 {
        match engine.dispatch(target, KernelCall::ChannelCreate) {
            KernelCallResult::Handles { first, second } => {
                r[0] = first.0 as u64;
                r[1] = second.0 as u64;
            }
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::ProcessWait as u64 {
        // Unreachable in practice (the top-level `svc_hook` arm intercepts ProcessWait for
        // every process before this chain), but kept so the shared list stays a faithful
        // superset of Sora's former arm.
        match engine.dispatch(target, KernelCall::ProcessWait) {
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::IoMmuFromResource as u64 {
        let resource = Handle(r[0] as u32);
        let Ok(kind) = u32::try_from(r[1]) else {
            r[0] = Errno::InvalidArgs.status() as u32 as u64;
            return true;
        };
        let phys_base = r[2];
        let len = r[3];
        match engine.dispatch(
            target,
            KernelCall::IoMmuFromResource {
                resource,
                kind,
                phys_base,
                len,
            },
        ) {
            KernelCallResult::Handle(handle) => r[0] = handle.0 as u64,
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::DeviceCtxActivate as u64 {
        let call = KernelCall::DeviceCtxActivate {
            ctx: Handle(r[0] as u32),
        };
        r[0] = match engine.dispatch(target, call) {
            KernelCallResult::Status(status) => status as u32 as u64,
            _ => u64::MAX,
        };
    } else if num == Syscall::DeviceCtxCreate as u64 {
        let iommu = Handle(r[0] as u32);
        let stream_or_rid = r[1];
        match engine.dispatch(
            target,
            KernelCall::DeviceCtxCreate {
                iommu,
                stream_or_rid,
            },
        ) {
            KernelCallResult::Handle(handle) => r[0] = handle.0 as u64,
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::DeviceVmarMap as u64 {
        let ctx = Handle(r[0] as u32);
        let vmo = Handle(r[1] as u32);
        let vmo_offset = r[2];
        let len = r[3];
        let iova_hint = r[4];
        let rights = Rights(r[5] as u32);
        match engine.dispatch(
            target,
            KernelCall::DeviceVmarMap {
                ctx,
                vmo,
                vmo_offset,
                len,
                iova_hint,
                rights,
            },
        ) {
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::DeviceVmarUnmap as u64 {
        let ctx = Handle(r[0] as u32);
        let iova = r[1];
        let len = r[2];
        match engine.dispatch(target, KernelCall::DeviceVmarUnmap { ctx, iova, len }) {
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::DeviceCtxWaitFault as u64 {
        let ctx = Handle(r[0] as u32);
        match engine.dispatch(target, KernelCall::DeviceCtxWaitFault { ctx }) {
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::DeviceRegisterWrite as u64 {
        let call = KernelCall::DeviceRegisterWrite {
            resource: Handle(r[0] as u32),
            aperture_base: r[1],
            index: r[2],
            value: r[3],
        };
        match engine.dispatch(target, call) {
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::DeviceResetSet as u64 {
        let call = KernelCall::DeviceResetSet {
            resource: Handle(r[0] as u32),
            aperture_base: r[1],
            line: r[2],
            asserted: r[3],
        };
        match engine.dispatch(target, call) {
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::DevicePowerUp as u64 {
        let resource = Handle(r[0] as u32);
        let aperture_base = r[1];
        match engine.dispatch(
            target,
            KernelCall::DevicePowerUp {
                resource,
                aperture_base,
            },
        ) {
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::DevicePowerStatus as u64 {
        let resource = Handle(r[0] as u32);
        let aperture_base = r[1];
        let user_ptr = r[2];
        let user_len = r[3];
        let record_len = core::mem::size_of::<kumo_abi::DevicePowerStatus>() as u64;
        if user_len < record_len || !user_range_ok(target, user_ptr, record_len) {
            r[0] = Errno::InvalidArgs.status() as u32 as u64;
            return true;
        }
        match engine.dispatch(
            target,
            KernelCall::DevicePowerStatus {
                resource,
                aperture_base,
                user_ptr,
                user_len,
            },
        ) {
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else if num == Syscall::DeviceCtxInfo as u64 {
        let ctx = Handle(r[0] as u32);
        let user_ptr = r[1];
        let user_len = r[2];
        let info_len = core::mem::size_of::<kumo_abi::sys::DeviceCtxInfo>() as u64;
        if user_len < info_len || !user_range_ok(target, user_ptr, info_len) {
            r[0] = Errno::InvalidArgs.status() as u32 as u64;
            return true;
        }
        match engine.dispatch(
            target,
            KernelCall::DeviceCtxInfo {
                ctx,
                user_ptr,
                user_len,
            },
        ) {
            KernelCallResult::Status(status) => r[0] = status as u32 as u64,
            _ => r[0] = u64::MAX,
        }
    } else {
        return false;
    }
    true
}

extern "C" fn svc_hook(regs: *mut u64) {
    //j885
    // SH7 (PLAN.md §10, R1): a persona-hosting thread's foreign `svc` never reaches native
    // dispatch. It is redirected into the in-process shim by rewriting the saved PC/SP (the
    // 34-word frame: x0..x30, ELR, SPSR, SP_EL0); a foreign `svc` inside an open shim call
    // ends the process (0x100 | SIGSYS). — TEAL
    #[cfg(feature = "arch_aarch64")]
    {
        let frame = unsafe { core::slice::from_raw_parts_mut(regs, 34) };
        match crate::user_thread::persona_trap(frame) {
            crate::user_thread::PersonaTrap::Native => {}
            crate::user_thread::PersonaTrap::Redirected => return,
            crate::user_thread::PersonaTrap::Violation => {
                const SIGNALED_SIGSYS: u64 = 0x100 | 31;
                raise_tower_on_abend(SIGNALED_SIGSYS);
                if crate::user_thread::is_started() {
                    crate::user_thread::end_sibling_threads_for_exit();
                    teardown_current_process_and_signal();
                    crate::user_thread::exit_current_user(SIGNALED_SIGSYS);
                }
                kumo_hal::active::el0_exit(SIGNALED_SIGSYS);
            }
        }
    }
    let r = unsafe { core::slice::from_raw_parts_mut(regs, 31) };
    let num = r[8];

    if num == Syscall::PersonaShimSet as u64 {
        let ok = crate::user_thread::set_current_persona(r[0], r[1], r[2], r[3]);
        r[0] = if ok {
            Errno::Ok.status() as u32 as u64
        } else {
            Errno::NotSupported.status() as u32 as u64
        };
        return;
    }

    if num == Syscall::PersonaReturn as u64 {
        #[cfg(feature = "arch_aarch64")]
        {
            let frame = unsafe { core::slice::from_raw_parts_mut(regs, 34) };
            if crate::user_thread::persona_resume(frame) {
                return;
            }
        }
        r[0] = Errno::BadState.status() as u32 as u64;
        return;
    }

    //j916
    if num == Syscall::PersonaContext as u64 {
        // SH7-d3c-2: read or seed the current thread's open persona call (registers only).
        match crate::user_thread::persona_context(r[0], r[1], r[2], r[3]) {
            Some((pc, sp, x8)) => {
                r[0] = Errno::Ok.status() as u32 as u64;
                r[1] = pc;
                r[2] = sp;
                r[3] = x8;
            }
            None => r[0] = Errno::BadState.status() as u32 as u64,
        }
        return;
    }

    if num == Syscall::ProcessExit as u64 {
        raise_tower_on_abend(r[0]);
        if crate::user_thread::is_started() {
            // SH5: exit is a group exit — every sibling thread ends before the address
            // space is retired underneath it.
            crate::user_thread::end_sibling_threads_for_exit();
            teardown_current_process_and_signal();
            crate::user_thread::exit_current_user(r[0]);
        }
        kumo_hal::active::el0_exit(r[0]);
    }

    // ---- threads (SH5) ---------------------------------------------------------------
    //
    // A resident process adds threads to itself only: no handle names the target, so no new
    // authority exists. The supervisor (Sora) is the scheduler pump and takes none of these.
    // — TEAL
    if num == Syscall::ThreadSpawn as u64 {
        let (status, koid) = spawn_thread_without_borrow(r[0], r[1], r[2]);
        r[0] = status as u32 as u64;
        r[1] = koid;
        crate::user_thread::reschedule_if_pending_after_svc();
        return;
    }

    if num == Syscall::ThreadExit as u64 {
        if let Some(cp_koid) = crate::user_thread::current_process_koid() {
            let sora_koid = with_sora(|sora| sora.process.koid());
            if cp_koid != sora_koid && crate::user_thread::is_started() {
                // The thread is in the kernel on its own kernel stack and never returns to
                // EL0, so its user stack can go now. A non-matching range unmaps nothing.
                if r[1] != 0 {
                    let _ = unmap_own_mapping_without_borrow(cp_koid, r[0], r[1]);
                }
                if crate::user_thread::process_live_threads(cp_koid) <= 1 {
                    // The last thread ending ends the process, exactly as ProcessExit(0).
                    crate::user_thread::end_sibling_threads_for_exit();
                    teardown_current_process_and_signal();
                    crate::user_thread::exit_current_user(0);
                }
                crate::user_thread::silence_current_thread();
                crate::user_thread::exit_current_user(0);
            }
        }
        r[0] = Errno::NotSupported.status() as u32 as u64;
        return;
    }

    if num == Syscall::ThreadYield as u64 {
        // j881: a resident child gives up the CPU to the next ready thread. — TEAL
        r[0] = if crate::user_thread::yield_current_child() {
            Errno::Ok.status() as u32 as u64
        } else {
            Errno::NotSupported.status() as u32 as u64
        };
        return;
    }

    if num == Syscall::FaultHandlerSet as u64 {
        r[0] = set_fault_handler_without_borrow(r[0], r[1], r[2]) as u32 as u64;
        return;
    }

    if num == Syscall::ThreadSelf as u64 {
        let thread = crate::user_thread::current_thread_koid().map_or(0, |koid| koid.0 as u64);
        let process = crate::user_thread::current_process_koid();
        let threads = process.map_or(0, crate::user_thread::process_live_threads) as u64;
        let mappings = process.map_or(0, |koid| {
            with_sora(|sora| {
                if koid == sora.process.koid() {
                    sora.process.mappings().len()
                } else {
                    sora.engine
                        .process_by_koid(koid)
                        .map_or(0, |proc| proc.mappings().len())
                }
            })
        }) as u64;
        r[0] = thread;
        r[1] = threads;
        r[2] = mappings;
        // J971_r37_001 (PLAN/028 D3a): `x3` = the caller's process koid, relibc's getpid. A
        // caller that predates it ignores x3. — TEAL
        r[3] = process.map_or(0, |koid| koid.0 as u64);
        return;
    }

    if num == Syscall::ProcessKill as u64 {
        r[0] = kill_process_without_borrow(Handle(r[0] as u32), r[1], r[2]) as u32 as u64;
        crate::user_thread::reschedule_if_pending_after_svc();
        return;
    }

    if num == Syscall::ProcessRun as u64 {
        let process_handle = Handle(r[0] as u32);
        let entry = r[1];
        let sp = r[2];
        let arg = r[3];
        let arg2 = r[4];
        let flags = r[5];
        r[0] = run_sora_child_without_borrow(process_handle, entry, sp, arg, arg2, flags) as u32
            as u64;
        crate::user_thread::reschedule_if_pending_after_svc();
        return;
    }

    if num == Syscall::ProcessWait as u64 {
        // SH4: a resident child waits for its own children without Sora's scheduler pump
        // (it blocks on a port bound to the child process instead); Sora keeps the pump.
        let caller = crate::user_thread::current_process_koid();
        let sora_koid = with_sora(|sora| sora.process.koid());
        r[0] = match caller {
            Some(koid) if koid != sora_koid => crate::user_thread::process_wait_for(koid),
            _ => crate::user_thread::process_wait(),
        } as u32 as u64;
        // One reaped child OF THE CALLER per call: its process koid and exit code ride
        // x1/x2 so a parent can collect exit statuses (waitpid). 0/0 when none this call.
        let (koid, code) = caller
            .and_then(crate::user_thread::take_reaped)
            .map(|(koid, code)| (koid.0 as u64, code))
            .unwrap_or((0, 0));
        r[1] = koid;
        r[2] = code;
        crate::user_thread::reschedule_if_pending_after_svc();
        return;
    }

    if num == Syscall::PortWait as u64 {
        let port = Handle(r[0] as u32);
        if let Some(cp_koid) = crate::user_thread::current_process_koid() {
            let sora_koid = with_sora(|sora| sora.process.koid());
            if cp_koid != sora_koid {
                r[0] = wait_child_port_without_borrow(cp_koid, port);
                crate::user_thread::reschedule_if_pending_after_svc();
                return;
            }
        }
        //j731
        #[cfg(target_os = "none")]
        log_engine_census_if_due();
        r[0] = wait_sora_port_without_borrow(port);
        crate::user_thread::reschedule_if_pending_after_svc();
        return;
    }

    //J973_r39_002: a resident child's bounded, blocking write parks outside Sora's borrow
    // while the reader's inbox is full, then retries — the mirror of a blocking read.
    if num == Syscall::ChannelWrite as u64
        && r[3] & kumo_abi::sys::CHANNEL_WRITE_BOUNDED != 0
        && r[3] & kumo_abi::sys::CHANNEL_WRITE_NONBLOCK == 0
    {
        if let Some(cp_koid) = crate::user_thread::current_process_koid() {
            let sora_koid = with_sora(|sora| sora.process.koid());
            if cp_koid != sora_koid {
                r[0] = write_child_channel_parking(cp_koid, r);
                crate::user_thread::reschedule_if_pending_after_svc();
                return;
            }
        }
    }

    if num == Syscall::ChannelRead as u64 {
        let channel = Handle(r[0] as u32);
        let user_buf = r[1];
        let cap = (r[2] as usize).min(MAX_CHANNEL_BYTES);
        if let Some(cp_koid) = crate::user_thread::current_process_koid() {
            let sora_koid = with_sora(|sora| sora.process.koid());
            if cp_koid != sora_koid {
                // SH4: x3 carries `CHANNEL_READ_NONBLOCK` for relibc's nonblocking pipes.
                let nonblock = r[3] & kumo_abi::sys::CHANNEL_READ_NONBLOCK != 0;
                let (n, handle, call) =
                    read_child_channel_without_borrow(cp_koid, channel, user_buf, cap, nonblock);
                r[0] = n;
                r[1] = handle;
                //j824
                // A call request this read consumed rides the receiver's own frame; the
                // bytes were still copied above for legacy readers. — TIMBERDOODLE
                if let Some(call) = call {
                    r[2..6].copy_from_slice(&call.words);
                }
                crate::user_thread::reschedule_if_pending_after_svc();
                return;
            }
        }
        let (n, handle, call) = read_sora_channel_without_borrow(channel, user_buf, cap);
        r[0] = n;
        r[1] = handle;
        if let Some(call) = call {
            r[2..6].copy_from_slice(&call.words);
        }
        crate::user_thread::reschedule_if_pending_after_svc();
        return;
    }

    //j824
    // ---- AX2 synchronous calls ------------------------------------------------------
    //
    // Both directions are top-level so neither runs under an existing `with_sora_mut`
    // borrow: `channel_call_without_borrow` takes its own, drops it, then parks. The
    // payload is exactly 32 bytes in x2..x5 with length in x6; x7 is reserved zero.
    if num == Syscall::ChannelCall as u64 {
        #[cfg(feature = "arch_x86_64")]
        {
            r[0] = Errno::NotSupported.status() as u32 as u64;
        }
        #[cfg(feature = "arch_aarch64")]
        {
            let channel = Handle(r[0] as u32);
            let deadline_ns = r[1];
            let payload_len = r[6];
            let payload = [r[2], r[3], r[4], r[5]];
            if r[7] != 0 || payload_len > kumo_abi::MAX_CALL_BYTES as u64 {
                r[0] = Errno::InvalidArgs.status() as u32 as u64;
            } else if let Some(cp_koid) = crate::user_thread::current_process_koid() {
                let (status, len, words) = channel_call_without_borrow(
                    cp_koid,
                    channel,
                    deadline_ns,
                    payload_len as usize,
                    payload,
                );
                r[0] = status;
                r[1] = len;
                r[2..6].copy_from_slice(&words);
            } else {
                r[0] = Errno::Internal.status() as u32 as u64;
            }
        }
        crate::user_thread::reschedule_if_pending_after_svc();
        return;
    }

    if num == Syscall::ChannelReply as u64 {
        #[cfg(feature = "arch_x86_64")]
        {
            // No call can exist on this backend; never fall through to Sora's chain arm.
            r[0] = Errno::NotSupported.status() as u32 as u64;
            crate::user_thread::reschedule_if_pending_after_svc();
            return;
        }
        #[cfg(feature = "arch_aarch64")]
        {
            let payload_len = r[0];
            let payload = [r[1], r[2], r[3], r[4]];
            if payload_len > kumo_abi::MAX_CALL_BYTES as u64 || r[5] != 0 || r[6] != 0 || r[7] != 0
            {
                r[0] = Errno::InvalidArgs.status() as u32 as u64;
                return;
            }
            let Some(cp_koid) = crate::user_thread::current_process_koid() else {
                r[0] = Errno::Internal.status() as u32 as u64;
                return;
            };
            let sora_koid = with_sora(|sora| sora.process.koid());
            if cp_koid != sora_koid {
                r[0] = channel_reply_without_borrow_child(payload_len as usize, payload);
                crate::user_thread::reschedule_if_pending_after_svc();
                return;
            }
            // Sora's own reply is answered inside her `with_sora_mut` chain below.
        }
    }

    // ---- futex (D1) ------------------------------------------------------------------
    //
    // The compare and the park must be one indivisible step, or a wake landing between them is
    // lost and the waiter sleeps forever. On this machine that atomicity is **structural** rather
    // than enforced: one core, so no true concurrency; a syscall runs to completion because
    // preemption is permitted only from EL0 (today's watchdog predicate); and the only other way
    // to reach `FutexWake` is another thread's syscall, which cannot run while this one is
    // mid-flight. Nothing can change the word or issue a wake between the load and the park.
    //
    // If either of those ever stops being true — SMP, or preemption inside the kernel — this needs
    // a real lock, and this comment is the record of why it did not need one first.
    // — CORVUS / KESTREL 2026-07-26
    // Both arms are for **resident children**. Sora is the supervisor pump: parking it on a futex
    // would block the thread that dispatches every other thread, and it is not a peer that another
    // worker could wake. The existing wait arms draw the same line, and for the same reason.
    if num == Syscall::FutexWait as u64 {
        if let Some(cp_koid) = crate::user_thread::current_process_koid() {
            let sora_koid = with_sora(|sora| sora.process.koid());
            r[0] = if cp_koid == sora_koid {
                Errno::NotSupported.status() as u32 as u64
            } else {
                futex_wait(cp_koid, r[0], r[1] as u32)
            };
            crate::user_thread::reschedule_if_pending_after_svc();
            return;
        }
    }

    if num == Syscall::FutexWake as u64 {
        if let Some(cp_koid) = crate::user_thread::current_process_koid() {
            let sora_koid = with_sora(|sora| sora.process.koid());
            let (addr, count) = (r[0], r[1] as u32);
            r[0] = if cp_koid == sora_koid {
                Errno::NotSupported.status() as u32 as u64
            } else if addr == 0 || addr % 4 != 0 {
                Errno::InvalidArgs.status() as u32 as u64
            } else {
                crate::user_thread::wake_children_waiting_on_futex(cp_koid, addr, count) as u64
            };
            crate::user_thread::reschedule_if_pending_after_svc();
            return;
        }
    }

    if num == Syscall::InterruptWait as u64 {
        if let Some(cp_koid) = crate::user_thread::current_process_koid() {
            let sora_koid = with_sora(|sora| sora.process.koid());
            if cp_koid != sora_koid {
                let interrupt = Handle(r[0] as u32);
                (r[0], r[1]) = wait_child_interrupt_without_borrow(cp_koid, interrupt);
                crate::user_thread::reschedule_if_pending_after_svc();
                return;
            }
        }
    }

    if num == Syscall::DeviceCtxWaitFault as u64 {
        if let Some(cp_koid) = crate::user_thread::current_process_koid() {
            let sora_koid = with_sora(|sora| sora.process.koid());
            if cp_koid != sora_koid {
                let ctx = Handle(r[0] as u32);
                r[0] = wait_child_device_ctx_fault_without_borrow(cp_koid, ctx);
                crate::user_thread::reschedule_if_pending_after_svc();
                return;
            }
        }
    }

    with_sora_mut(|sora| {
        if let Some(cp_koid) = crate::user_thread::current_process_koid() {
            if cp_koid != sora.process.koid() {
                // P10-d scaffold: child syscalls use Sora's handle table for
                // channel ops (the child's handles were created by Sora and
                // haven't been transferred yet). Real capability-scoped routing
                // uses the child's own table once handle transfer is implemented.
                let child_ptr = sora
                    .engine
                    .process_by_koid_mut(cp_koid)
                    .map(|p| p as *mut Process);
                let Some(child_ptr) = child_ptr else {
                    r[0] = u64::MAX;
                    return;
                };
                let child = unsafe { &mut *child_ptr };
                // Arms that genuinely differ for a resident child are handled inline; every
                // target-agnostic syscall routes through the shared `dispatch_object_syscall`
                // below (against the CHILD's table), so a resident driver now gets the full
                // pure-syscall set Sora has — no more per-arm drift between the two chains.
                if num == Syscall::ProcessCreate as u64 {
                    // SH4: a resident child creates its own children, and the handle lands
                    // in the CHILD's table — the scaffold's own routing principle. The new
                    // process sits under the root job (the policy scope every Sora launch
                    // shares), as in the top-level arm.
                    match sora.engine.dispatch(
                        child,
                        KernelCall::ProcessCreate {
                            parent_job: sora.root_job,
                            vmar_base: r[0],
                            vmar_size: r[1],
                        },
                    ) {
                        KernelCallResult::Handle(handle) => r[0] = handle.0 as u64,
                        _ => r[0] = u64::MAX,
                    }
                } else if num == Syscall::DebugWrite as u64 {
                    let user_ptr = r[0];
                    let len = (r[1] as usize).min(256);
                    if !user_range_ok(child, user_ptr, len as u64) {
                        r[0] = u64::MAX;
                        return;
                    }
                    let bytes = unsafe { core::slice::from_raw_parts(user_ptr as *const u8, len) };
                    // Use the already-held SoraState borrow: after drv-fb's explicit
                    // claim this queues to its console without re-entering the RefCell;
                    // before the claim it remains an ordinary Stage-A HAL write.
                    console_write_in_state(sora, bytes);
                    r[0] = len as u64;
                } else if num == Syscall::LogWrite as u64 {
                    let readable = user_range_ok(child, r[1], r[2].min(256));
                    r[0] = log_write_in_state(sora, cp_koid, readable, r);
                } else if num == Syscall::ChannelRead as u64 {
                    // Child channel reads are served by the top-level
                    // `read_child_channel_without_borrow` arm before this block; this stub is
                    // the inert remainder of that earlier routing.
                    r[0] = 0;
                } else if num == Syscall::ChannelWrite as u64 {
                    let user_ptr = r[1];
                    let len = (r[2] as usize).min(MAX_CHANNEL_BYTES);
                    if !user_range_ok(child, user_ptr, len as u64) {
                        r[0] = u64::MAX;
                        return;
                    }
                    let bytes = unsafe { core::slice::from_raw_parts(user_ptr as *const u8, len) };
                    r[0] = write_channel_message(&mut sora.engine, child, r, bytes);
                } else if num == Syscall::FramebufferClaim as u64 {
                    let resource = Handle(r[0] as u32);
                    let phys_base = r[1];
                    let len = r[2];
                    let validated = matches!(
                        sora.engine.dispatch(
                            child,
                            KernelCall::FramebufferClaim {
                                resource,
                                phys_base,
                                len,
                            },
                        ),
                        KernelCallResult::Status(status) if status == Errno::Ok.status()
                    );
                    if validated && kumo_hal::active::handoff_framebuffer_console(phys_base, len) {
                        sora.framebuffer_owner = Some(cp_koid);
                        // J978_r44_001: from here on the kernel end's inbox carries only
                        // drv-fb's terminal answers; drop whatever an earlier reader left.
                        discard_console_inbox(sora);
                        // drv-fb clears the glass; give it the boot lines the console
                        // showed until now, ahead of anything later (J559).
                        crate::kmsg::take_early(FRAMEBUFFER_CONSOLE_PIECE, |chunk| {
                            let _ = queue_framebuffer_console(sora, chunk);
                        });
                        r[0] = Errno::Ok.status() as u32 as u64;
                    } else {
                        r[0] = Errno::AccessDenied.status() as u32 as u64;
                    }
                } else if num == Syscall::VmarUnmap as u64 {
                    // SH5: a child's munmap returns its frames now, not at the supervisor's
                    // next dispatch: a threaded program can run create/join cycles for as
                    // long as Sora sits in ProcessWait. This census includes Sora's own
                    // table, which a child dispatch alone cannot see. — TEAL
                    if !dispatch_object_syscall(&mut sora.engine, child, num, r) {
                        r[0] = u64::MAX;
                    } else if r[0] == Errno::Ok.status() as u32 as u64 {
                        sora.engine.retire_vmos(Some(&sora.process));
                    }
                } else if !dispatch_object_syscall(&mut sora.engine, child, num, r) {
                    r[0] = u64::MAX;
                }
                return;
            }
        }

        if num == Syscall::DebugWrite as u64 {
            let user_ptr = r[0];
            let len = (r[1] as usize).min(256);
            if !user_range_ok(&sora.process, user_ptr, len as u64) {
                r[0] = u64::MAX;
                return;
            }
            let bytes = unsafe { core::slice::from_raw_parts(user_ptr as *const u8, len) };
            // Never re-enter `with_sora_mut` from Sora's own syscall. The explicit
            // state-borrowing helper routes to drv-fb after ownership handoff and uses
            // the HAL only before that boundary.
            console_write_in_state(sora, bytes);
            sora.wrote += len;
            r[0] = len as u64;
        } else if num == Syscall::LogWrite as u64 {
            let readable = user_range_ok(&sora.process, r[1], r[2].min(256));
            let koid = sora.process.koid();
            r[0] = log_write_in_state(sora, koid, readable, r);
            // Sora's boot output is log records since J559; the USERLAND check counts it as
            // output, as it counts `DebugWrite`.
            if r[0] != u64::MAX {
                sora.wrote += r[0] as usize;
            }
        } else if dispatch_object_syscall(&mut sora.engine, &mut sora.process, num, r) {
            // Handled by the shared target-agnostic dispatcher (HandleClose, VmoRead/Write,
            // VmoCreate, Handle{Koid,Duplicate}, Port{Create,Bind,Unbind}, TimerCreate,
            // VmarMap/VmarUnmap, ResourceMintMmio/CreateChild, InterruptCreate, AddressSpaceCreate,
            // Thread{Create,Start}, ChannelCreate, ProcessWait). One shared list — the async
            // chain above and this Sora chain can no longer drift on these arms.
        } else if num == Syscall::FramebufferClaim as u64 {
            let resource = Handle(r[0] as u32);
            let phys_base = r[1];
            let len = r[2];
            let validated = matches!(
                sora.engine.dispatch(
                    &mut sora.process,
                    KernelCall::FramebufferClaim {
                        resource,
                        phys_base,
                        len,
                    },
                ),
                KernelCallResult::Status(status) if status == Errno::Ok.status()
            );
            if validated && kumo_hal::active::handoff_framebuffer_console(phys_base, len) {
                sora.framebuffer_owner = Some(sora.process.koid());
                r[0] = Errno::Ok.status() as u32 as u64;
            } else {
                r[0] = Errno::AccessDenied.status() as u32 as u64;
            }
        } else if num == Syscall::InterruptWait as u64 {
            let interrupt = Handle(r[0] as u32);
            let should_wait = Errno::ShouldWait.status();
            loop {
                match sora
                    .engine
                    .dispatch(&mut sora.process, KernelCall::InterruptWait { interrupt })
                {
                    KernelCallResult::Handle(count) => {
                        r[0] = count.0 as u64;
                        r[1] =
                            sora.process.handles().get(interrupt).map_or(0, |entry| {
                                sora.engine.interrupt_consumed_stamp(entry.koid)
                            });
                        break;
                    }
                    KernelCallResult::Status(status)
                        if status == should_wait && crate::user_thread::is_started() =>
                    {
                        crate::user_thread::park_current_user();
                    }
                    _ => {
                        r[0] = 0;
                        break;
                    }
                }
            }
        } else if num == Syscall::ProcessCreate as u64 {
            let vmar_base = r[0];
            let vmar_size = r[1];
            // SH4: the new process handle lands in the CALLER's table, exactly as
            // ProcessRun's grants resolve there — an ordinary process spawns its own
            // children. The new process sits under the root job, the policy scope every
            // Sora launch shares (a caller-job-true tree is a later refinement).
            let caller_koid = crate::user_thread::current_process_koid();
            let result = match caller_koid {
                Some(caller_koid) => {
                    let caller_ptr: *mut Process = if caller_koid == sora.process.koid() {
                        &raw mut sora.process
                    } else {
                        match sora.engine.process_by_koid_mut(caller_koid) {
                            Some(process) => process as *mut Process,
                            None => {
                                r[0] = u64::MAX;
                                crate::user_thread::reschedule_if_pending_after_svc();
                                return;
                            }
                        }
                    };
                    let caller = unsafe { &mut *caller_ptr };
                    sora.engine.dispatch(
                        caller,
                        KernelCall::ProcessCreate {
                            parent_job: sora.root_job,
                            vmar_base,
                            vmar_size,
                        },
                    )
                }
                None => KernelCallResult::Status(Errno::Internal.status()),
            };
            match result {
                KernelCallResult::Handle(handle) => r[0] = handle.0 as u64,
                _ => r[0] = u64::MAX,
            }
        } else if num == Syscall::JobSetPolicy as u64 {
            // Only the root chain supports this initial policy mechanism; the supplied Job
            // capability must still pass the engine's type, MANAGE and ownership checks.
            let job = Handle(r[0] as u32);
            let limit = r[1];
            r[0] = match sora
                .engine
                .dispatch(&mut sora.process, KernelCall::JobSetPolicy { job, limit })
            {
                KernelCallResult::Status(status) if status == Errno::Ok.status() => {
                    sora.root_job.set_resident_limit(limit as u32);
                    status as u32 as u64
                }
                KernelCallResult::Status(status) => status as u32 as u64,
                _ => u64::MAX,
            };
        } else if num == Syscall::ChannelWrite as u64 {
            let user_ptr = r[1];
            let len = (r[2] as usize).min(MAX_CHANNEL_BYTES);
            if !user_range_ok(&sora.process, user_ptr, len as u64) {
                r[0] = (-1i32) as u32 as u64;
                return;
            }
            let bytes = unsafe { core::slice::from_raw_parts(user_ptr as *const u8, len) };
            r[0] = write_channel_message(&mut sora.engine, &mut sora.process, r, bytes);
        } else if num == Syscall::ChannelReply as u64 {
            //j824
            // Sora's reply arm lives inside her borrow, beside her other syscalls; her
            // current_call slot is the routing identity, exactly as a child's is.
            // — TIMBERDOODLE
            let payload_len = r[0] as usize;
            let payload = [r[1], r[2], r[3], r[4]];
            if payload_len > kumo_abi::MAX_CALL_BYTES || r[5] != 0 || r[6] != 0 || r[7] != 0 {
                r[0] = Errno::InvalidArgs.status() as u32 as u64;
            } else if let Some(call) = crate::user_thread::sora_current_call() {
                let server = crate::user_thread::sora_thread_koid();
                r[0] = match sora
                    .engine
                    .channel_reply(call, server, payload_len, payload)
                {
                    Ok(wake) => {
                        wake_call_caller(wake);
                        Errno::Ok.status() as u32 as u64
                    }
                    Err(errno) => errno.status() as u32 as u64,
                };
            } else {
                r[0] = Errno::BadState.status() as u32 as u64;
            }
        } else {
            r[0] = u64::MAX;
        }
    });
    crate::user_thread::reschedule_if_pending_after_svc();
}

/// Fallback (no Sora in the initrd): run the embedded EL0 smoke payload via the old
/// synchronous path. The SVC hook reads the `SORA` static, so install a minimal state
/// for it — there is no prior Sora to preserve on this path.
pub fn run(boot: &BootInfo) -> UserReport {
    discard_previous_runtime().expect("stopped previous runtime");
    let mut engine = SyscallEngine::new();
    let job = Job::root(engine.objects_mut());
    let vmar = Vmar::new(USER_ROOT_BASE, USER_ROOT_SIZE).expect("user vmar");
    let process = Process::new(engine.objects_mut(), &job, vmar);

    // SAFETY: single-threaded boot path; installed before any SVC can fire.
    unsafe {
        *SORA.0.get() = Some(RefCell::new(SoraState {
            engine,
            process,
            root_job: job,
            root_channel: 0,
            kernel_end: ChannelEnd::Left,
            console_channel: 0,
            console_kernel_end: ChannelEnd::Left,
            block_channel: 0,
            block_kernel_end: ChannelEnd::Left,
            net_channel: 0,
            net_kernel_end: ChannelEnd::Left,
            keyboard_channel: 0,
            keyboard_kernel_end: ChannelEnd::Left,
            console_koid: KoId(0),
            block_koid: KoId(0),
            net_koid: KoId(0),
            keyboard_koid: KoId(0),
            framebuffer_owner: None,
            wrote: 0,
        }));
    }

    kumo_hal::active::set_svc_hook(svc_hook);
    kumo_hal::active::set_fault_hook(fault_hook);
    let mut alloc = || unsafe { alloc_zeroed_frame(boot) };
    let report = kumo_hal::active::run_el0_smoke(
        USER_IMAGE_BASE,
        USER_STACK_TOP,
        USER_STACK_SIZE,
        &mut alloc,
    )
    .unwrap_or_default();

    let wrote = with_sora(|sora| sora.wrote);
    UserReport {
        entered: report.entered,
        syscalls: report.syscalls,
        wrote,
        chan: (0, 0),
        exit_code: report.exit_code,
        attempts: 0,
        ..Default::default()
    }
}

/// Build a Sora recipe from the initrd. Called once; the recipe is reused across
/// restart attempts.
fn build_recipe(initrd: &[u8]) -> Result<SoraRecipe, UsermodeError> {
    let sora_file = find_file(initrd, SORA_INIT_PATH)?.ok_or(UsermodeError::MissingSora)?;
    let elf_bytes = sora_file.bytes.to_vec();
    let plan = plan_elf_process(&mut crate::object::ObjectManager::new(), &elf_bytes)?;
    Ok(SoraRecipe {
        _elf_bytes: elf_bytes,
        entry: plan.entry,
        stack_top: plan.stack_top,
        segments: plan.load_segments,
    })
}

const FDT_MAGIC: u32 = 0xd00d_feed;
const MAX_DTB_BYTES: u64 = 16 * 1024 * 1024;

/// The byte count a `VmoWrite` call transfers. `VmoRead` keeps the historical 256-byte cap;
/// an over-cap write is refused with `InvalidArgs` instead of silently truncated (J601: a
/// 4096-byte chunk landed as its first 256 bytes, every call reported success, and the D0b
/// live-DTB checksum failed on metal).
fn vmo_write_len(requested: u64) -> Result<usize, Errno> {
    if requested > kumo_abi::sys::VMO_TRANSFER_MAX as u64 {
        return Err(Errno::InvalidArgs);
    }
    Ok(requested as usize)
}

fn dtb_backing_range(address: u64, total_size: u64) -> Option<(u64, u64)> {
    if address == 0 || !(40..=MAX_DTB_BYTES).contains(&total_size) {
        return None;
    }
    let base = address & !(crate::mm::PAGE_SIZE - 1);
    let offset = address.checked_sub(base)?;
    let used = offset.checked_add(total_size)?;
    let len = used.checked_add(crate::mm::PAGE_SIZE - 1)? & !(crate::mm::PAGE_SIZE - 1);
    address.checked_add(total_size)?;
    Some((base, len))
}

/// Validate the firmware/staged FDT header while the kernel identity map is live, then describe
/// the page-aligned physical span that can be exposed to Sora as a read-only normal-memory VMO.
unsafe fn discover_dtb_backing(address: u64) -> Option<(u64, u64)> {
    if address == 0 {
        return None;
    }
    let header = unsafe { core::slice::from_raw_parts(address as *const u8, 8) };
    if u32::from_be_bytes(header[..4].try_into().ok()?) != FDT_MAGIC {
        return None;
    }
    let total_size = u32::from_be_bytes(header[4..8].try_into().ok()?) as u64;
    dtb_backing_range(address, total_size)
}

/// One attempt: build page tables, create root channel, spawn Sora, wait for exit.
/// Returns the handshake and exit code.
fn attempt_sora(
    boot: &BootInfo,
    recipe: &SoraRecipe,
    initrd_bytes: &[u8],
) -> Result<(UserReport, u64), UsermodeError> {
    // Hardware preflight can fail before Sora exists. Keep the already-safe IRQ
    // hook polling serial reset in that state too; a busy/missing Sora defers. — KESTREL
    kumo_hal::active::set_interrupt_hook(signal_irq);

    discard_previous_runtime()?;
    let mut engine = SyscallEngine::new();
    engine.set_boot_info(*boot);
    let job = Job::root(engine.objects_mut());
    let vmar = Vmar::new(USER_ROOT_BASE, USER_ROOT_SIZE).map_err(UserBootstrapError::from)?;
    let mut process = Process::new(engine.objects_mut(), &job, vmar);

    // Root channel (bootstrap): kernel gets Left, Sora gets Right.
    let (sora_handle, root_channel, kernel_end) = engine
        .root_channel_create(&mut process)
        .map_err(|_| UsermodeError::ChannelSetup)?;

    // Console channel: kernel sends console output to Sora. Kernel keeps Left,
    // Sora gets Right as a second handle (passed in x2 at entry).
    let (console_handle, console_channel_idx, console_kernel_end) = engine
        .root_channel_create(&mut process)
        .map_err(|_| UsermodeError::ChannelSetup)?;

    // P7-a: hand the initrd to Sora as a VMO. Sora receives the handle in x3.
    let initrd_vmo_handle = engine
        .root_vmo_create(
            &mut process,
            Vmo::from_physical_range(boot.initrd.start, boot.initrd.len as u64)
                .map_err(|_| UsermodeError::ChannelSetup)?,
            // WRITE lets Sora stage child code into the initrd VMO (VmoWrite) before mapping
            // it RX into a child address space — the P10 process-model demo. A scratch
            // anonymous VMO would avoid mutating the initrd, but that path is deferred.
            Rights::READ | Rights::WRITE | Rights::DUPLICATE | Rights::TRANSFER,
        )
        .map_err(|_| UsermodeError::ChannelSetup)?;

    // J159: BootInfo VMO — a one-page snapshot of the kernel's BootInfo struct
    // so sora (and drv-fb) can read framebuffer geometry without the kernel
    // having to pass every field in registers. Allocated as a dedicated frame
    // and backed by a physical-range VMO (identity-mapped, J153 invariant).
    let bootinfo_vmo_handle = {
        let bootinfo_frame = unsafe { crate::mm::alloc_zeroed_frame(boot) }
            .ok_or(UsermodeError::BootInfoFrameAllocation)?;
        // Write BootInfo into the identity-mapped frame (J153: identity, not physmap).
        // j932 (SH8-f): the loader's command line is copied into the same page, because Sora
        // cannot reach the loader's allocation; the snapshot's `cmdline` is then that page
        // offset and length, never a pointer. Only a current-ABI loader's bounded line is
        // taken (Nijigumo's own LoaderData, kept by the frame allocator). — TEAL
        // J947_r13_001: the firmware seed keys the CSPRNG here, before the first BootInfo copy
        // exists, and never leaves the kernel: the snapshot Sora (and drv-fb) map carries zeros.
        let seeded = crate::rng::seed_from_boot(boot);
        crate::klog!(
            "RNG SEED           Check     {}\n",
            if seeded {
                "seeded from firmware (EFI_RNG_PROTOCOL)"
            } else {
                "UNSEEDED: no firmware entropy; RandomRead refuses"
            }
        );
        let mut snapshot = *boot;
        snapshot.forget_rng_seed();
        snapshot.cmdline = kumo_abi::RawSlice::empty();
        let cmdline_len = boot.cmdline.len as usize;
        if boot.version == kumo_abi::ABI_VERSION
            && boot.cmdline.ptr != 0
            && (1..=kumo_abi::boot::CMDLINE_MAX).contains(&cmdline_len)
        {
            // SAFETY: the loader wrote `cmdline_len` bytes there in its LoaderData allocation,
            // which stays mapped and is never handed out by the frame allocator; the
            // destination is inside the fresh frame, after the struct (asserted in kumo-abi).
            // Byte-sized volatile reads: after the MMU switch the source may sit in a Device-mapped
            // block (stage_a cleaned it to PoC first), where a wide unaligned memcpy load faults.
            for i in 0..cmdline_len {
                unsafe {
                    let byte = core::ptr::read_volatile((boot.cmdline.ptr as *const u8).add(i));
                    (bootinfo_frame as *mut u8)
                        .add(kumo_abi::boot::SNAPSHOT_CMDLINE_OFFSET + i)
                        .write(byte);
                }
            }
            snapshot.cmdline = kumo_abi::RawSlice::from_raw_parts(
                kumo_abi::boot::SNAPSHOT_CMDLINE_OFFSET as u64,
                cmdline_len as u64,
            );
        }
        crate::klog!(
            "BOOT CMDLINE       Check     version={} ptr={:#x} len={} copied={}\n",
            boot.version,
            boot.cmdline.ptr,
            boot.cmdline.len,
            snapshot.cmdline.len
        );
        unsafe { (bootinfo_frame as *mut BootInfo).write(snapshot) };
        // The struct was written through this CPU's cacheable mapping; clean the page to
        // the point of coherency before wrapping it in a VMO for Sora. Without this, Sora's
        // mapping of the same physical frame can read stale RAM on real hardware (X13s —
        // observed as garbage framebuffer geometry), while QEMU's lack of a cache model
        // hides it. Same hazard the scanout path handles with fb_clean_line.
        kumo_hal::active::clean_dcache_to_poc(
            bootinfo_frame as usize,
            crate::mm::PAGE_SIZE as usize,
        );
        let bootinfo_vmo = Vmo::from_physical_range(bootinfo_frame, crate::mm::PAGE_SIZE)
            .map_err(|_| UsermodeError::ChannelSetup)?;
        engine
            .root_vmo_create(
                &mut process,
                bootinfo_vmo,
                Rights::READ | Rights::DUPLICATE | Rights::TRANSFER,
            )
            .map_err(|_| UsermodeError::ChannelSetup)?
    };

    // A generic, read-only DTB capability for userland hardware discovery. The VMO aliases the
    // bootloader-owned normal-memory pages; Sora receives no physical address authority through
    // it and still must narrow the root Resource before launching a matched driver.
    let dtb_vmo_handle = match unsafe { discover_dtb_backing(boot.platform.dtb) } {
        Some((phys_base, len)) => {
            let dtb_vmo = Vmo::from_physical_range(phys_base, len)
                .map_err(|_| UsermodeError::ChannelSetup)?;
            engine
                .root_vmo_create(&mut process, dtb_vmo, Rights::READ | Rights::DUPLICATE)
                .map_err(|_| UsermodeError::ChannelSetup)?
        }
        None => Handle(0),
    };

    // AX4: mint an explicit, non-transferable Job policy capability. Preserve it in x10
    // at Sora entry; process identity alone must not confer policy authority. — TIMBERDOODLE
    let root_job_handle = process
        .handles_mut()
        .insert(job.object(), Rights::MANAGE)
        .map_err(|_| UsermodeError::ChannelSetup)?;

    // P9-b: root Resource — grants access to all physical MMIO and every IRQ line
    // (scaffold; Gouchen will mint per-device Resources later). Sora receives the
    // handle in x5 and narrows it before handing grants to drivers.
    let root_resource_handle = engine
        .root_resource_create(&mut process, 0, u64::MAX, 0, u32::MAX)
        .map_err(|_| UsermodeError::ChannelSetup)?;
    #[cfg(all(feature = "arch_aarch64", target_os = "none"))]
    if boot.board_id() == "orange-pi-5-plus" {
        let unit = kumo_hal::active::display_iommu_from_dtb(boot.platform.dtb)
            .ok_or(UsermodeError::DisplayIoMmuTopology)?;
        // Physical addresses: INFO (PLAN/032 leak rule). — TEAL (J985_r52_001)
        crate::klog_at!(
            kumo_abi::sys::log_level::INFO,
            "DISPLAY IOMMU     Check     live DT banks {:#x}+{:#x}/{:#x}+{:#x}, VOP attachment, IRQ {}; topology only\n",
            unit.banks[0].0,
            unit.banks[0].1,
            unit.banks[1].0,
            unit.banks[1].1,
            unit.interrupt
        );
        match kumo_hal::active::display_interrupt_guard_register(boot.platform.dtb) {
            Ok(banks) => {
                crate::klog_at!(kumo_abi::sys::log_level::NOTICE,
                    "DISPLAY IRQ GUARD Check     IRQ {} reserved across engines; zero MMU sources/masks, paging off; status {:#x}/{:#x}; every GIC enable checked\n",
                    unit.interrupt, banks[0].status, banks[1].status);
            }
            Err(kumo_hal::active::DisplayInterruptError::NoUnit) => {
                return Err(UsermodeError::DisplayIoMmuTopology);
            }
            Err(error) => {
                crate::klog_at!(
                    kumo_abi::sys::log_level::NOTICE,
                    "DISPLAY IRQ GUARD Refuse    {:?}; line cannot be enabled, no MMU commands\n",
                    error
                );
            }
        }
        // Missing evidence refuses GOP pins, not the already-trusted bypass
        // bootstrap. Unsupported enrollment never prints a passing proof. — KESTREL
        match engine.verify_framebuffer_device_pin(&mut process, root_resource_handle) {
            Ok(()) | Err(Errno::NotSupported) => {}
            Err(error) => return Err(UsermodeError::DeviceTableMemory(error)),
        }
        // The candidate root is only a pure-check input, never passed to a live
        // command. This probe has no writable operation or containment claim. — KESTREL
        match kumo_hal::active::display_mmu_read_state(boot.platform.dtb) {
            Ok(states) => {
                if kumo_hal::active::check_display_mmu_stall_request(&states, 0x1000)
                    == Err(kumo_hal::active::DisplayMmuError::NotTranslated)
                {
                    crate::klog_at!(kumo_abi::sys::log_level::NOTICE,
                        "DISPLAY STALL     Check     bypass refuses translator stall, status {:#x}/{:#x}; read-only, no commands, no containment\n",
                        states[0].status, states[1].status);
                } else {
                    crate::klog_at!(kumo_abi::sys::log_level::NOTICE,
                        "DISPLAY STALL     Refuse    unexpected translated state; read-only, no commands\n");
                }
            }
            Err(error) => {
                crate::klog_at!(
                    kumo_abi::sys::log_level::NOTICE,
                    "DISPLAY STALL     Refuse    {:?}; read-only, no commands\n",
                    error
                );
            }
        }
        match kumo_hal::active::display_mmu_read_routes(boot.platform.dtb) {
            Ok(routes) => {
                crate::klog_at!(kumo_abi::sys::log_level::NOTICE,
                    "DISPLAY ROUTES    Audit     global {:#x}, clusters {:x?}, esmart {:x?}, guard={:?}; read-only, no commands\n",
                    routes.global, routes.clusters, routes.esmart, routes.check());
            }
            Err(error) => {
                crate::klog_at!(
                    kumo_abi::sys::log_level::NOTICE,
                    "DISPLAY ROUTES    Refuse    {:?}; read-only, no commands\n",
                    error
                );
            }
        }
    }
    #[cfg(all(feature = "arch_aarch64", target_os = "none"))]
    if boot.board_id() == "orange-pi-5-plus" {
        match kumo_hal::active::display_dma_probe(boot.platform.dtb) {
            Ok((before, blocked, resumed)) => {
                crate::klog_at!(kumo_abi::sys::log_level::NOTICE,
                    "DISPLAY DMA STOP Check     VP2 {:#x}->{:#x}, hold {:#x}, BIU request/ack/idle {:#x}/{:#x}/{:#x}, counter {}->{}; GOP retained; no MMU commands\n",
                    before.ports[2], resumed.ports[2], blocked.hold,
                    blocked.bus.request, blocked.bus.ack, blocked.bus.idle, before.counter, resumed.counter);
            }
            Err(error) => {
                crate::klog_at!(
                    kumo_abi::sys::log_level::ERR,
                    "DISPLAY DMA STOP Refuse    {:?}; no automatic resume or memory release\n",
                    error
                );
                return Err(UsermodeError::DisplayDmaStop);
            }
        }
        engine
            .verify_display_directory_reset(&mut process, root_resource_handle)
            .map_err(UsermodeError::DeviceTableMemory)?;
    }
    #[cfg(all(feature = "arch_aarch64", target_os = "none"))]
    if matches!(boot.board_id(), "qemu-virt-aarch64" | "orange-pi-5-plus") {
        engine
            .verify_private_device_tables(&mut process, root_resource_handle, bootinfo_vmo_handle)
            .map_err(UsermodeError::DeviceTableMemory)?;
        crate::klog_at!(
            kumo_abi::sys::log_level::NOTICE,
            "DEVICE TABLES     Check     private RAM, read-only walk, VMO denial, DMA gap, reuse OK\n"
        );
    }

    // P9-c: network channel — loopback server. Kernel is the first client.
    let (net_handle, net_channel_idx, net_kernel_end) = engine
        .root_channel_create(&mut process)
        .map_err(|_| UsermodeError::ChannelSetup)?;

    // P8-a restoration: keyboard channel — kernel forwards keystrokes to Sora.
    let (kbd_handle, kbd_channel_idx, kbd_kernel_end) = engine
        .root_channel_create(&mut process)
        .map_err(|_| UsermodeError::ChannelSetup)?;

    // P7-g: block channel — the kernel sends block-read requests, Sora serves them from
    // the initrd VMO. Kernel keeps Left; Sora gets Right as a handle (passed in x4).
    let (block_handle, block_channel_idx, block_kernel_end) = engine
        .root_channel_create(&mut process)
        .map_err(|_| UsermodeError::ChannelSetup)?;

    // Seed Sora's root inbox.
    if let Ok(message) = Message::new(1, b"kernel->sora boot\n", &[]) {
        let msg = KernelMessage::from_borrowed(message).map_err(|_| UsermodeError::ChannelSetup)?;
        let channel = engine
            .ipc_mut()
            .channel_pair_mut(root_channel)
            .ok_or(UsermodeError::ChannelSetup)?;
        let _ = channel.write(kernel_end, msg);
    }

    // Build load segments from the recipe.
    let mut load_segments = Vec::new();
    let sora_file = find_file(initrd_bytes, SORA_INIT_PATH)?.ok_or(UsermodeError::MissingSora)?;
    for segment in &recipe.segments {
        let start =
            usize::try_from(segment.file_offset).map_err(|_| UsermodeError::BadSegmentRange)?;
        let len = usize::try_from(segment.file_size).map_err(|_| UsermodeError::BadSegmentRange)?;
        let end = start
            .checked_add(len)
            .ok_or(UsermodeError::BadSegmentRange)?;
        if end > sora_file.bytes.len() {
            return Err(UsermodeError::BadSegmentRange);
        }
        load_segments.push(UserLoadSegment {
            source: &sora_file.bytes[start..end],
            virt_addr: segment.virt_addr,
            mem_size: segment.mem_size,
            writable: segment.flags.contains(PageFlags::WRITE),
            executable: segment.flags.contains(PageFlags::EXECUTE),
        });
    }

    // Build page tables. If the boot handoff has a framebuffer, map it into Sora's
    // address space so it can paint pixels directly (the first driver capability).
    // `fb_slot` is the 2 MiB-aligned mapping slot; the VA handed to Sora carries the
    // framebuffer's offset within its first 2 MiB block, so Sora's writes land at the
    // real scanout base regardless of GOP alignment (the journal-061 paint wart).
    let fb_mapping: UserMapping;
    let fb_va: u64;
    let extra_mappings: &[_];
    if boot.has_framebuffer() {
        const BLOCK_MASK: u64 = (1 << 21) - 1;
        let fb_slot = USER_STACK_TOP + 0x0200_0000; // 32 MiB above user stack (2M-aligned)
        fb_va = fb_slot + (boot.framebuffer.phys & BLOCK_MASK);
        fb_mapping = UserMapping {
            phys_base: boot.framebuffer.phys,
            virt_addr: fb_slot,
            len: boot.framebuffer.len,
            writable: true,
            device: false,
            uncached: true, // Normal-NC for framebuffer
            executable: false,
        };
        extra_mappings = core::slice::from_ref(&fb_mapping);
    } else {
        fb_va = 0;
        extra_mappings = &[];
    }

    let image = UserImage {
        entry: recipe.entry,
        stack_top: recipe.stack_top,
        stack_size: USER_STACK_SIZE,
        bootstrap: sora_handle.0 as u64,
        segments: &load_segments,
        extra_mappings,
    };
    let mut alloc = || unsafe { alloc_zeroed_frame(boot) };
    let user_ttbr0 =
        kumo_hal::active::build_user_tables(&image, &mut alloc).map_err(UsermodeError::Image)?;
    // Store sora's ttbr0 on its Process so the VmarMap live-tree gate
    // (process.ttbr0 == Some(root)) triggers when sora self-maps at runtime.
    process.ttbr0 = Some(user_ttbr0);
    // AX4: the image builder allocates Sora's stack as anonymous frames too, exactly like
    // AddressSpaceCreate does for a child. Record the range so `discard_previous_runtime`
    // and the failure path below can hand those leaves back with the address space.
    if let Some(stack_base) = recipe.stack_top.checked_sub(USER_STACK_SIZE) {
        process.set_user_stack(stack_base, USER_STACK_SIZE);
    }

    let kernel_ttbr0 = kumo_hal::active::read_user_aspace_root();
    let user_state = UserState {
        x: {
            let mut x = [0u64; 31];
            x[0] = sora_handle.0 as u64; // bootstrap handle (root channel)
            x[1] = fb_va; // framebuffer virtual address (0 if none)
            x[2] = console_handle.0 as u64; // console channel handle
            x[3] = initrd_vmo_handle.0 as u64; // initrd VMO handle (P7-a)
            x[4] = block_handle.0 as u64; // block-server channel handle (P7-g)
            x[5] = root_resource_handle.0 as u64; // root Resource handle (P9-b)
            x[6] = net_handle.0 as u64; // network channel handle (P9-c)
            x[7] = kbd_handle.0 as u64; // keyboard channel handle (P8-a)
            x[8] = bootinfo_vmo_handle.0 as u64; // BootInfo VMO handle (J159)
            x[9] = dtb_vmo_handle.0 as u64; // read-only DTB VMO handle
            x[10] = root_job_handle.0 as u64; // root Job policy capability (AX4)
            x
        },
        elr: recipe.entry,
        spsr: 0,
        sp_el0: recipe.stack_top - 16,
        ttbr0: user_ttbr0,
    };

    // Scheduler harness. Bind Sora's thread to Sora's real process koid so syscall
    // dispatch can distinguish Sora from scheduled child processes.
    crate::user_thread::init(
        engine.objects_mut(),
        process.koid(),
        process.root_vmar(),
        kernel_ttbr0,
    )
    .map_err(|error| {
        // AX1/AX4: the address space was built (and its ASID allocated) but never published;
        // return the ASID and the anonymous stack leaves instead of leaking them. This is
        // the only fallible step after `build_user_tables`. — TIMBERDOODLE
        crate::mm::retire_user_aspace(user_ttbr0, process.user_stack());
        UsermodeError::UserThreadInit(error)
    })?;

    // Koids of Sora's own channel ends — the koids Sora binds to its serve-loop port.
    // Resolved from the handle table before `process` is moved into `SoraState`.
    let console_koid = process
        .handles()
        .get(console_handle)
        .map(|e| e.koid)
        .unwrap_or(KoId(0));
    let block_koid = process
        .handles()
        .get(block_handle)
        .map(|e| e.koid)
        .unwrap_or(KoId(0));
    let net_koid = process
        .handles()
        .get(net_handle)
        .map(|e| e.koid)
        .unwrap_or(KoId(0));
    let keyboard_koid = process
        .handles()
        .get(kbd_handle)
        .map(|e| e.koid)
        .unwrap_or(KoId(0));

    // Install Sora state for the SVC hook. (The relaunch recipe stays with `run_sora`'s
    // restart loop — the hook never needs it.)
    unsafe {
        *SORA.0.get() = Some(RefCell::new(SoraState {
            engine,
            process,
            root_job: job,
            root_channel,
            kernel_end,
            console_channel: console_channel_idx,
            console_kernel_end,
            block_channel: block_channel_idx,
            block_kernel_end,
            net_channel: net_channel_idx,
            net_kernel_end,
            keyboard_channel: kbd_channel_idx,
            keyboard_kernel_end: kbd_kernel_end,
            console_koid,
            block_koid,
            net_koid,
            keyboard_koid,
            framebuffer_owner: None,
            wrote: 0,
        }));
    }

    let boot_ctx = kumo_hal::active::ThreadContext::default();
    unsafe { crate::user_thread::pin_boot_context(&boot_ctx) };

    // P6-c: write several console messages from the kernel to Sora's console channel. Since
    // J559 they are empty: the queue-then-drain proof is unchanged, but drv-fb reads this same
    // channel, and the text drew a test pattern across the glass. The lines live in the log.
    for line in 1..=4 {
        crate::klog!("P6: console line {}\n", line);
    }
    with_sora_mut(|sora| {
        for _ in 0..4 {
            if let Ok(message) = Message::new(1, &[], &[]) {
                if let Ok(msg) = KernelMessage::from_borrowed(message) {
                    if let Some(channel) =
                        sora.engine.ipc_mut().channel_pair_mut(sora.console_channel)
                    {
                        let _ = channel.write(sora.console_kernel_end, msg);
                    }
                }
            }
        }
    });

    kumo_hal::active::set_svc_hook(svc_hook);
    kumo_hal::active::set_fault_hook(fault_hook);
    #[cfg(feature = "arch_aarch64")]
    kumo_hal::active::set_fault_resume_hook(fault_resume_hook);
    #[cfg(target_os = "none")]
    crate::user_thread::install_preemption_hook();
    // Returns when Sora *parks* on the (drained) console channel — Sora stays alive as
    // a server — or exits (the legacy/fault path).
    unsafe { crate::user_thread::spawn_user(user_state, user_ttbr0) };

    // P6-d: prove the park/wake cycle live — with Sora parked, push two more console
    // messages; each write wakes Sora, it reads and parks again before we continue. Empty
    // since J559, for the reason P6-c gives; their lines go to the log.
    crate::klog!("P6: live console A\n");
    console_to_sora(&[]);
    crate::klog!("P6: live console B\n");
    console_to_sora(&[]);

    // Read Sora's reply from the root channel (kernel side).
    let mut handshake = [0u8; 32];
    let mut handshake_len = 0;
    let serving = !crate::user_thread::is_done() && crate::user_thread::is_parked();
    let exit_code = if crate::user_thread::is_done() {
        crate::user_thread::exit_code()
    } else {
        0
    };
    let mut wrote = 0;
    with_sora_mut(|sora| {
        wrote = sora.wrote;
        if let Some(channel) = sora.engine.ipc_mut().channel_pair_mut(sora.root_channel) {
            match channel.read(sora.kernel_end) {
                Ok(message) => {
                    let bytes = message.bytes();
                    handshake_len = bytes.len().min(handshake.len());
                    handshake[..handshake_len].copy_from_slice(&bytes[..handshake_len]);
                }
                Err(IpcError::ShouldWait) => {} // Sora didn't reply
                Err(_) => {}
            }
        }
    });

    Ok((
        UserReport {
            entered: true,
            syscalls: kumo_hal::active::syscall_count(),
            wrote,
            chan: (sora_handle.0, 0),
            exit_code,
            handshake,
            handshake_len,
            attempts: 0,
            serving,
        },
        exit_code,
    ))
}

/// P6-e: when true, `bootstrap::console::write` offers each fragment to the live Sora
/// server before falling back to the direct device path. Enabled by `stage_a` once the
/// probe proves Sora is serving; cleared forever by the Tower (a panic must never wake
/// or switch threads).
static CONSOLE_ROUTE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn enable_console_route() {
    CONSOLE_ROUTE.store(true, core::sync::atomic::Ordering::Release);
}

pub fn disable_console_route() {
    CONSOLE_ROUTE.store(false, core::sync::atomic::Ordering::Release);
}

pub fn console_route_enabled() -> bool {
    CONSOLE_ROUTE.load(core::sync::atomic::Ordering::Acquire)
}

/// Largest number of distinct device lines the power path masks in one pass. Every IRQ a
/// driver can hold is a `Resource`-carved grant, and the resident set is far smaller than this.
const MAX_QUIESCE_IRQS: usize = 32;

/// Mask every device SPI that a live interrupt binding owns; returns how many lines were
/// masked. This is how [`crate::power`] quiesces userspace: the resident drivers are
/// IRQ-driven, so a masked line is a driver that can never be woken again — no shutdown
/// protocol for servers to honour, and no DMA engine left poking the GIC while firmware
/// takes the machine down. Paired with [`restore_device_interrupts`] for the one case that
/// is recoverable (a firmware that declines a reset).
pub fn quiesce_device_interrupts() -> Quiesce {
    set_device_interrupt_mask(true)
}

/// Undo [`quiesce_device_interrupts`], re-enabling each bound device line.
pub fn restore_device_interrupts() -> Quiesce {
    set_device_interrupt_mask(false)
}

/// What a quiesce pass actually managed to do.
///
/// The distinction is not pedantry. `Masked(0)` means the binding table was read and held no device
/// lines; `Unavailable` means it could not be read at all, so lines that *are* live were left live.
/// Collapsing both to "0" — which is what `.unwrap_or(0)` used to do — reports a machine going down
/// with a DMA-active controller still asserting exactly as if there had been nothing to stop, and
/// that is the one hazard this whole ordered bring-down exists to prevent. The escape-hatch path
/// made it matter: an IRQ-context quiesce is precisely where the borrow is most likely contended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Quiesce {
    Masked(usize),
    Unavailable,
}

fn set_device_interrupt_mask(masked: bool) -> Quiesce {
    let mut irqs = [0u32; MAX_QUIESCE_IRQS];
    // Snapshot inside the borrow, touch the GIC only after it is released. Calling out while
    // `SoraState` is borrowed is the reentrancy hazard that has frozen this machine twice
    // (a `klog!` inside `with_sora_mut`, and `poll_root_command`'s allocating `to_string`).
    let Some(len) = try_with_sora_mut(|sora| sora.engine.bound_interrupt_irqs(&mut irqs)) else {
        return Quiesce::Unavailable;
    };
    let mut touched = 0;
    for &irq in &irqs[..len] {
        // PPIs (< 32) are the kernel's own — the scheduler timer lives there and must keep
        // ticking until the final SMC. TLMM GPIO lines mask through their own controller.
        if irq < 32 || kumo_abi::decode_tlmm_gpio_irq(irq).is_some() {
            continue;
        }
        if masked {
            kumo_hal::active::mask_spi_interrupt(irq);
        } else {
            kumo_hal::active::unmask_spi_interrupt(irq);
        }
        touched += 1;
    }
    Quiesce::Masked(touched)
}

/// Largest routed fragment: must fit Sora's 256-byte read buffer with margin.
const ROUTE_CHUNK: usize = 192;

/// Queue a port packet for the Sora-bound channel `channel_koid` (so its serve-loop
/// `PortWait` returns that source), then run Sora until it parks again. The kernel writes
/// to channel pairs directly rather than via the engine's `ChannelWrite`, so nothing has
/// signalled the bound port — this does what `ChannelWrite`'s `signal_channel_ports` would.
fn signal_and_wake(channel_koid: KoId) {
    with_sora_mut(|sora| {
        sora.engine
            .signal_ports(channel_koid, kumo_abi::Signals::READABLE);
    });
    crate::user_thread::wake_user();
}

/// Deliver one console message to Sora and wake it to drain. Returns false if the
/// channel write failed (the caller falls back to the direct path).
fn deliver_to_sora(bytes: &[u8]) -> bool {
    let koid = with_sora_mut(|sora| {
        let Ok(message) = Message::new(1, bytes, &[]) else {
            return None;
        };
        let Ok(msg) = KernelMessage::from_borrowed(message) else {
            return None;
        };
        let Some(channel) = sora.engine.ipc_mut().channel_pair_mut(sora.console_channel) else {
            return None;
        };
        if channel.write(sora.console_kernel_end, msg).is_err() {
            return None;
        }
        Some(sora.console_koid)
    });

    if let Some(koid) = koid {
        signal_and_wake(koid);
        true
    } else {
        false
    }
}

/// The userland POST's console check (J966_r33_006, PLAN/014 MP0): queue an empty message on
/// the console channel, run userspace, and look each time the boot floor runs again. The reader
/// is Sora, or drv-fb once it claims the framebuffer (Sora then hands it the console end and logs
/// `console koid fail`); the old global-syscall check passed on the opi5 only by luck. The floor
/// resumes only when userspace idles (~8 s after loop entry on the opi5), so the ms returned is
/// when the read was seen, and `budget_ns` is checked at those resumes, not as a hard deadline.
/// The caller must not hold the console route enabled: this pumps userspace. — TEAL
pub fn console_probe_consumed(budget_ns: u64) -> Option<(&'static str, u64)> {
    if !crate::user_thread::is_started() || crate::user_thread::is_done() {
        return None;
    }
    let reader = if kumo_hal::active::framebuffer_console_owned_by_kernel() {
        "sora"
    } else {
        "drv-fb"
    };
    let queued = with_sora_mut(|sora| {
        let message = Message::new(1, &[], &[]).ok()?;
        let msg = KernelMessage::from_borrowed(message).ok()?;
        let end = sora.console_kernel_end;
        let channel = sora
            .engine
            .ipc_mut()
            .channel_pair_mut(sora.console_channel)?;
        channel.write(end, msg).ok()?;
        Some((channel.peer_drain_target(end), sora.console_koid))
    });
    let (target, koid) = queued?;
    signal_and_wake(koid);
    let start = kumo_hal::active::monotonic_nanos();
    loop {
        let reads = with_sora_mut(|sora| {
            let end = sora.console_kernel_end;
            sora.engine
                .ipc_mut()
                .channel_pair_mut(sora.console_channel)
                .map(|channel| channel.peer_reads(end))
        });
        let elapsed = kumo_hal::active::monotonic_nanos().saturating_sub(start);
        // Wrapping counters: consumed once the reader is at or past the probe's position.
        if reads.is_some_and(|reads| target.wrapping_sub(reads) as i64 <= 0) {
            return Some((reader, elapsed / 1_000_000));
        }
        if elapsed >= budget_ns || crate::user_thread::is_done() {
            return None;
        }
        crate::user_thread::pump_idle_floor();
        kumo_hal::active::spin_once();
    }
}

/// Send one console message to the live Sora server (the P6-c live-wake demo path).
pub fn console_to_sora(bytes: &[u8]) {
    if !crate::user_thread::is_started() {
        return;
    }
    let _ = deliver_to_sora(bytes);
}

/// P7-g: read `len` bytes at `offset` of the "disk" (the initrd) **through the
/// userspace block server**. The kernel is the client here: it writes a 16-byte
/// request (`offset: u64 LE, len: u64 LE`) to the block channel, wakes Sora — which
/// `VmoRead`s the initrd and writes the data back — and reads the reply once Sora has
/// re-parked. Returns the bytes copied into `buf` (0 = server down / refused).
pub fn block_read_via_sora(offset: u64, len: usize, buf: &mut [u8]) -> usize {
    if !crate::user_thread::is_started()
        || crate::user_thread::is_done()
        || !crate::user_thread::is_parked()
    {
        return 0;
    }

    let mut request = [0u8; 16];
    request[..8].copy_from_slice(&offset.to_le_bytes());
    request[8..].copy_from_slice(&(len as u64).to_le_bytes());

    with_sora_mut(|sora| {
        let Ok(message) = Message::new(2, &request, &[]) else {
            return;
        };
        let Ok(msg) = KernelMessage::from_borrowed(message) else {
            return;
        };
        let Some(channel) = sora.engine.ipc_mut().channel_pair_mut(sora.block_channel) else {
            return;
        };
        let _ = channel.write(sora.block_kernel_end, msg);
    });

    // Run Sora until it parks again; single-core and synchronous, so by the time this
    // returns the reply (if any) is sitting in our endpoint's inbox.
    let block_koid = with_sora(|sora| sora.block_koid);
    signal_and_wake(block_koid);

    with_sora_mut(|sora| {
        let Some(channel) = sora.engine.ipc_mut().channel_pair_mut(sora.block_channel) else {
            return 0;
        };
        match channel.read(sora.block_kernel_end) {
            Ok(reply) => {
                let bytes = reply.bytes();
                let n = bytes.len().min(buf.len());
                buf[..n].copy_from_slice(&bytes[..n]);
                n
            }
            Err(_) => 0,
        }
    })
}

/// P7-k: read a byte range from a named file via Sora's block channel. Sends
/// [0x01][file_off:u64 LE][len:u64 LE][path…] as the request; Sora resolves the path,
/// seeks to `file_off`, and returns up to `len` bytes. Returns bytes copied into `buf`.
pub fn file_read_via_sora_at(path: &[u8], file_off: u64, len: usize, buf: &mut [u8]) -> usize {
    if !crate::user_thread::is_started()
        || crate::user_thread::is_done()
        || !crate::user_thread::is_parked()
    {
        return 0;
    }

    let mut req = [0u8; 32];
    req[0] = 0x01;
    req[1..9].copy_from_slice(&file_off.to_le_bytes());
    req[9..17].copy_from_slice(&(len as u64).to_le_bytes());
    let path_len = path.len().min(req.len() - 17);
    req[17..17 + path_len].copy_from_slice(&path[..path_len]);

    with_sora_mut(|sora| {
        let Ok(message) = Message::new(2, &req[..17 + path_len], &[]) else {
            return;
        };
        let Ok(msg) = KernelMessage::from_borrowed(message) else {
            return;
        };
        let Some(channel) = sora.engine.ipc_mut().channel_pair_mut(sora.block_channel) else {
            return;
        };
        let _ = channel.write(sora.block_kernel_end, msg);
    });

    let block_koid = with_sora(|sora| sora.block_koid);
    signal_and_wake(block_koid);

    with_sora_mut(|sora| {
        let Some(channel) = sora.engine.ipc_mut().channel_pair_mut(sora.block_channel) else {
            return 0;
        };
        match channel.read(sora.block_kernel_end) {
            Ok(reply) => {
                let bytes = reply.bytes();
                let n = bytes.len().min(buf.len());
                buf[..n].copy_from_slice(&bytes[..n]);
                n
            }
            Err(_) => 0,
        }
    })
}

/// P7-j: read a named file from the FAT32 filesystem via Sora's block channel. Sends
/// the path bytes as the request; Sora recognises non-16-byte requests as path-based
/// reads and returns the file contents (up to 512 bytes). Returns bytes copied into `buf`.
pub fn file_read_via_sora(path: &[u8], buf: &mut [u8]) -> usize {
    if !crate::user_thread::is_started()
        || crate::user_thread::is_done()
        || !crate::user_thread::is_parked()
    {
        return 0;
    }

    with_sora_mut(|sora| {
        let Ok(message) = Message::new(2, path, &[]) else {
            return;
        };
        let Ok(msg) = KernelMessage::from_borrowed(message) else {
            return;
        };
        let Some(channel) = sora.engine.ipc_mut().channel_pair_mut(sora.block_channel) else {
            return;
        };
        let _ = channel.write(sora.block_kernel_end, msg);
    });

    let block_koid = with_sora(|sora| sora.block_koid);
    signal_and_wake(block_koid);

    with_sora_mut(|sora| {
        let Some(channel) = sora.engine.ipc_mut().channel_pair_mut(sora.block_channel) else {
            return 0;
        };
        match channel.read(sora.block_kernel_end) {
            Ok(reply) => {
                let bytes = reply.bytes();
                let n = bytes.len().min(buf.len());
                buf[..n].copy_from_slice(&bytes[..n]);
                n
            }
            Err(_) => 0,
        }
    })
}

/// The most console bytes one keyboard-channel message carries.
pub const KBD_BATCH_BYTES: usize = 64;

/// P8-a/b: forward console input to Sora over the dedicated keyboard channel.
/// J978_r44_001: `bytes` is one burst as the terminal sent it, delivered as ONE message. A
/// terminal writes an escape sequence or a reply (`ESC[24;1R`) in one go; one message per
/// byte let a reader see a bare ESC, read it as the Escape key, and take the rest as typed
/// text. Returns true if sent.
pub fn kbd_forward(bytes: &[u8]) -> bool {
    if bytes.is_empty() || bytes.len() > KBD_BATCH_BYTES || !kbd_ready() {
        return false;
    }
    // S0's serial denominator. This path is polled by the shell's REPL and raises no interrupt, so
    // a session driven over serial registers as zero input unless it is counted here.
    for _ in bytes {
        crate::ipcstat::note_serial_key();
    }
    deliver_keyboard_input(bytes);
    true
}

/// Whether [`kbd_forward`] can deliver now: Sora is running and parked in its serve loop. The
/// console ring is drained only then, so input that arrives while Sora is busy waits in the
/// ring instead of being dropped a burst at a time.
pub fn kbd_ready() -> bool {
    crate::user_thread::is_started()
        && !crate::user_thread::is_done()
        && crate::user_thread::is_parked()
}

/// drv-fb's terminal answers status queries (`ESC[6n` and the like) on the console channel,
/// back toward the kernel. A VT's answer belongs on the input stream, so read one answer off the
/// kernel end and deliver it to Sora's keyboard channel like typed input; the serial copy of the
/// console carries no queries meanwhile ([`serial_mirror`]), so this is the only answer. Polled
/// beside the UART from the boot floor. Returns whether an answer was delivered. — TEAL
pub fn forward_terminal_replies() -> bool {
    if kumo_hal::active::framebuffer_console_owned_by_kernel() || !kbd_ready() {
        return false;
    }
    let mut reply = [0u8; KBD_BATCH_BYTES];
    let n = with_sora_mut(|sora| {
        if !display_terminal_answers(sora) {
            return None;
        }
        let end = sora.console_kernel_end;
        let channel = sora
            .engine
            .ipc_mut()
            .channel_pair_mut(sora.console_channel)?;
        let message = channel.read(end).ok()?;
        let bytes = message.bytes();
        // An answer is a few bytes opening with ESC (drv-fb queues at most 32); anything
        // else is not one and is dropped rather than typed into the program.
        if bytes.first() != Some(&0x1b) || bytes.len() > 32 {
            return None;
        }
        reply[..bytes.len()].copy_from_slice(bytes);
        Some(bytes.len())
    });
    match n {
        Some(n) => {
            deliver_keyboard_input(&reply[..n]);
            true
        }
        None => false,
    }
}

/// Drop every message waiting at the console channel's kernel end. Called when drv-fb claims
/// the console, so [`forward_terminal_replies`] never mistakes an earlier reader's leftovers for
/// a terminal's answer.
fn discard_console_inbox(sora: &mut SoraState) {
    let end = sora.console_kernel_end;
    if let Some(channel) = sora.engine.ipc_mut().channel_pair_mut(sora.console_channel) {
        while channel.read(end).is_ok() {}
    }
}

/// Write one input batch to Sora's keyboard channel and wake its serve loop.
fn deliver_keyboard_input(bytes: &[u8]) {
    with_sora_mut(|sora| {
        let Ok(message) = Message::new(5, bytes, &[]) else {
            return;
        };
        let Ok(msg) = KernelMessage::from_borrowed(message) else {
            return;
        };
        let Some(channel) = sora
            .engine
            .ipc_mut()
            .channel_pair_mut(sora.keyboard_channel)
        else {
            return;
        };
        let _ = channel.write(sora.keyboard_kernel_end, msg);
    });
    // Signal Sora's keyboard port so its PortWait wakes for this input — the kernel
    // wrote the channel pair directly, which (unlike an engine ChannelWrite) does not
    // signal the bound port on its own. Matches the console/block/net serve helpers.
    let keyboard_koid = with_sora(|sora| sora.keyboard_koid);
    signal_and_wake(keyboard_koid);
}

/// J966_r33_001 (PLAN/014 MP0): Sora has written [`kumo_abi::sys::SORA_SERVING`], so its serve
/// loop is live and can answer the userland POST. Cleared only by a new boot.
static SORA_SERVE_LOOP: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Whether Sora has reached its serve loop (see [`SORA_SERVE_LOOP`]).
pub fn sora_serve_loop_reached() -> bool {
    SORA_SERVE_LOOP.load(core::sync::atomic::Ordering::Acquire)
}

/// P8-b: check the root channel for a completed command line from Sora. If one is
/// waiting, run it through the kernel shell and return the byte count. Returns 0 if
/// no line is available. The caller should emit the prompt after the command output.
pub fn poll_root_command(env: &mut crate::shell::ShellEnv) -> usize {
    // Copy into a stack buffer and do nothing else inside the borrow. Allocating (the old
    // `to_string()`) kept the `SoraState` borrow live across a heap call, and an interrupt landing
    // in that window took `signal_irq` into `with_sora_mut` — a double borrow, i.e. a kernel panic.
    // Pressing Enter both submits the line and produces a key-release interrupt, so the collision
    // was reliable: any command routed to the kernel shell froze the machine.
    let mut buf = [0u8; MAX_ROOT_COMMAND_BYTES];
    let len = with_sora_mut(|sora| {
        let Some(channel) = sora.engine.ipc_mut().channel_pair_mut(sora.root_channel) else {
            return 0;
        };
        let Ok(message) = channel.read(sora.kernel_end) else {
            return 0;
        };
        let bytes = message.bytes();
        let len = bytes.len().min(buf.len());
        buf[..len].copy_from_slice(&bytes[..len]);
        len
    });

    if len == 0 {
        return 0;
    }
    // J966_r33_001: the serve-loop marker is a notice, not a shell line (no prompt).
    if buf[..len] == kumo_abi::sys::SORA_SERVING {
        SORA_SERVE_LOOP.store(true, core::sync::atomic::Ordering::Release);
        return 0;
    }
    //j825
    // Two diagnostic magics share one exchange. AXB1 answers the frozen AXR1 frame while the
    // true census fits it; when it does not, the reply is a 4-byte little-endian status
    // (`Errno::BadState`) so a probe fails cleanly instead of decoding a frame its own
    // decoder rejects. AXB2 answers the capacity-bounded AXR2 frame for ops 0..=13.
    // — TIMBERDOODLE
    if len == 5 && (buf[..4] == kumo_abi::actor::QUERY || buf[..4] == kumo_abi::actor::QUERY2) {
        let wide_query = buf[..4] == kumo_abi::actor::QUERY2;
        let max_op = if wide_query { 13 } else { 8 };
        if buf[4] > max_op {
            return 0;
        }
        let mut status = [0u8; 4];
        let mut legacy_frame = [0u8; kumo_abi::actor::SNAPSHOT_LEN];
        let mut wide_frame = [0u8; kumo_abi::actor::SNAPSHOT2_LEN];
        let reply: &[u8] = if wide_query {
            wide_frame = crate::actorstat::snapshot_wide(buf[4]).encode();
            &wide_frame
        } else if let Some(snapshot) = crate::actorstat::snapshot(buf[4]) {
            legacy_frame = snapshot.encode();
            &legacy_frame
        } else {
            status = kumo_abi::Errno::BadState.status().to_le_bytes();
            &status
        };
        // Snapshot outside SoraState; release the channel borrow before signalling/waking.
        let peer = with_sora_mut(|sora| {
            let end = sora.kernel_end;
            let channel = sora.engine.ipc_mut().channel_pair_mut(sora.root_channel)?;
            let peer = channel.peer_object(end).koid();
            let message = KernelMessage::from_borrowed(Message::new(1, reply, &[]).ok()?).ok()?;
            channel.write(end, message).ok()?;
            Some(peer)
        });
        if let Some(peer) = peer {
            signal_and_wake(peer);
        }
        // A diagnostic exchange is not a completed shell line (no extra prompt).
        return 0;
    }
    let asked = buf[..len].strip_prefix(&kumo_abi::sys::SHELL_REPLY);
    let line = core::str::from_utf8(asked.unwrap_or(&buf[..len])).unwrap_or("");
    env.uptime_ns = kumo_hal::active::monotonic_nanos();
    let preempt = crate::kdemo::preempt_stats();
    env.preempt_ticks = preempt.ticks;
    env.preempt_switches = preempt.switches;
    env.preempted_runaways = crate::user_thread::preempted_runaways();
    env.census = shell_census();
    let tasks = crate::kdemo::tasks();
    if asked.is_some() {
        let mut out = RootReply {
            buf: [0; 256],
            len: 0,
        };
        crate::shell::run_command(line, env, &tasks, &mut out);
        out.flush();
        send_root_reply(&kumo_abi::sys::SHELL_REPLY_END);
        // Sora draws its own prompt once it has the whole answer.
        return 0;
    }
    let mut out = crate::bootstrap::console::Writer;
    crate::shell::run_command(line, env, &tasks, &mut out);
    len
}

/// Shell output on its way back to Sora ([`kumo_abi::sys::SHELL_REPLY`]).
struct RootReply {
    buf: [u8; 256],
    len: usize,
}

impl RootReply {
    fn flush(&mut self) {
        if self.len != 0 {
            send_root_reply(&self.buf[..self.len]);
            self.len = 0;
        }
    }
}

impl core::fmt::Write for RootReply {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        for &byte in text.as_bytes() {
            self.buf[self.len] = byte;
            self.len += 1;
            if self.len == self.buf.len() {
                self.flush();
            }
        }
        Ok(())
    }
}

/// Queue one message for Sora on the root channel. The channel borrow ends before the wake.
fn send_root_reply(bytes: &[u8]) {
    let Some(message) = Message::new(1, bytes, &[])
        .ok()
        .and_then(|message| KernelMessage::from_borrowed(message).ok())
    else {
        return;
    };
    let peer = with_sora_mut(|sora| {
        let end = sora.kernel_end;
        let channel = sora.engine.ipc_mut().channel_pair_mut(sora.root_channel)?;
        let peer = channel.peer_object(end).koid();
        channel.write(end, message).ok()?;
        Some(peer)
    });
    if let Some(peer) = peer {
        signal_and_wake(peer);
    }
}

/// J966_r33_001 (PLAN/014 MP0): the `mem` census, copied before anything prints. — TEAL
fn shell_census() -> crate::shell::Census {
    let residents = crate::user_thread::resident_snapshot_wide();
    crate::shell::Census {
        heap_used_kib: (crate::mm::heap::used() >> 10) as u64,
        frames_issued: crate::mm::frames_issued(),
        frames_free: crate::mm::free_frame_count() as u64,
        frames_freed: crate::mm::frames_freed(),
        frames_reused: crate::mm::frames_reused(),
        residents_live: residents.live,
        residents_stored: residents.stored,
        resident_capacity: residents.capacity,
    }
}

/// Offer a console fragment to the live Sora server. Returns true if Sora rendered it
/// (the caller must not also write it directly). Refuses — returning false for the
/// direct fallback — unless routing is enabled AND Sora is alive and **parked**: the
/// parked check is both the liveness test and the reentrancy guard, since any console
/// write issued while Sora itself is running (its own `DebugWrite`, an SVC handler, a
/// fault path) must take the direct path rather than wake the thread we are inside of.
pub fn try_console_route(bytes: &[u8]) -> bool {
    if !CONSOLE_ROUTE.load(core::sync::atomic::Ordering::Acquire) {
        return false;
    }
    if !crate::user_thread::is_started()
        || crate::user_thread::is_done()
        || !crate::user_thread::is_parked()
    {
        return false;
    }
    let mut offset = 0;
    while offset < bytes.len() {
        let end = (offset + ROUTE_CHUNK).min(bytes.len());
        if !deliver_to_sora(&bytes[offset..end]) {
            // Render the undelivered remainder directly ourselves — never hand it back
            // to the caller, which would double-print the chunks already delivered.
            kumo_hal::active::early_console_write(&bytes[offset..]);
            break;
        }
        offset = end;
    }
    true
}

/// Run Sora with supervised restart: if Sora exits non-zero or crashes, re-spawn up to
/// [`MAX_SORA_ATTEMPTS`] times. Returns the last successful report, or an error if all
/// attempts are exhausted.
pub fn run_sora(boot: &BootInfo, initrd: &[u8]) -> Result<UserReport, UsermodeError> {
    let recipe = build_recipe(initrd)?;
    let mut last_report = None;

    for attempt in 0..MAX_SORA_ATTEMPTS {
        match attempt_sora(boot, &recipe, initrd) {
            Ok((report, 0)) => {
                // Clean exit.
                let mut report = report;
                report.attempts = attempt;
                return Ok(report);
            }
            Ok((report, exit_code)) => {
                // Non-zero exit — may retry.
                last_report = Some((report, exit_code));
            }
            Err(err) => {
                // Bootstrap error (e.g. out of frames) — not retryable.
                return Err(err);
            }
        }
    }

    // All attempts exhausted.
    if let Some((_report, exit_code)) = last_report {
        Err(UsermodeError::SoraExhausted {
            exit_code,
            attempts: MAX_SORA_ATTEMPTS,
        })
    } else {
        Err(UsermodeError::ChannelSetup)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "arch_aarch64")]
    use super::{aarch64_leaf_phys, aarch64_table_base};
    use super::{console_delivery_plan, dtb_backing_range, MAX_DTB_BYTES};
    use super::{DeferredInterrupts, DEFERRED_INTERRUPT_SLOTS};

    #[cfg(feature = "arch_aarch64")]
    #[test]
    fn fault_probe_decodes_tables_blocks_and_pages_without_a_translation() {
        assert_eq!(aarch64_table_base(0x0000_0000_8123_4003), Some(0x8123_4000));
        assert_eq!(aarch64_table_base(0x0000_0000_8123_4001), None);

        let va = 0x0000_0000_0021_3020;
        assert_eq!(
            aarch64_leaf_phys(0x0000_0000_9123_4c03, va, 3),
            Some(0x9123_4020)
        );
        assert_eq!(
            aarch64_leaf_phys(0x0000_0000_8800_0401, va, 2),
            Some(0x8801_3020)
        );
        assert_eq!(aarch64_leaf_phys(0x0000_0000_9123_4c03, va, 2), None);
        assert_eq!(aarch64_leaf_phys(0, va, 3), None);
    }

    #[test]
    fn vmo_write_refuses_over_cap_transfers() {
        use super::vmo_write_len;
        use kumo_abi::sys::VMO_TRANSFER_MAX;
        assert_eq!(vmo_write_len(0), Ok(0));
        assert_eq!(vmo_write_len(VMO_TRANSFER_MAX as u64), Ok(VMO_TRANSFER_MAX));
        assert_eq!(
            vmo_write_len(VMO_TRANSFER_MAX as u64 + 1),
            Err(Errno::InvalidArgs)
        );
        assert_eq!(vmo_write_len(u64::MAX), Err(Errno::InvalidArgs));
    }

    #[test]
    fn dtb_capability_span_is_page_bounded_and_finite() {
        assert_eq!(
            dtb_backing_range(0x4080_0123, 0x2345),
            Some((0x4080_0000, 0x3000))
        );
        assert_eq!(dtb_backing_range(0, 0x1000), None);
        assert_eq!(dtb_backing_range(0x4080_0000, 39), None);
        assert_eq!(dtb_backing_range(0x4080_0000, MAX_DTB_BYTES + 1), None);
    }

    // J247/J470: framebuffer ownership and serial ownership are independent. The kernel-owned
    // epoch paints through the HAL. After drv-fb claims glass, its queue gets the framebuffer
    // copy and the HAL still receives the fragment so its selected UART remains live; the HAL's
    // own ownership latch prevents a second framebuffer paint.

    #[test]
    fn kernel_owned_always_falls_back_to_hal() {
        // While the kernel owns the glass, never route — even if a queue somehow reported
        // success, ownership dominates so the HAL stays the single painter.
        assert_eq!(console_delivery_plan(true, false), (false, true));
        assert_eq!(console_delivery_plan(true, true), (false, true));
    }

    #[test]
    fn after_handoff_successful_queue_keeps_selected_uart_live() {
        // drv-fb owns the framebuffer and accepted the fragment. The HAL is still called for its
        // UART half; its framebuffer half self-suppresses on the ownership latch.
        assert_eq!(console_delivery_plan(false, true), (true, true));
    }

    #[test]
    fn after_handoff_failed_queue_falls_back_to_hal() {
        // drv-fb owns the framebuffer but the queue was refused — a full channel, or the
        // re-entrancy guard declining the borrow. The HAL drops its owned framebuffer half but
        // still carries the bytes on a selected UART rather than losing them to a panic.
        assert_eq!(console_delivery_plan(false, false), (false, true));
    }

    // The shared `dispatch_object_syscall` is the unification of the two SVC dispatch
    // chains. Its *routing* used to be SVC-only (J248: "not host-reachable"), so the
    // missing-arm bug class (J166 HandleDuplicate, the child VmoRead, J248 HandleKoid)
    // could only surface on metal. As a plain function over an engine + a target process
    // it is now host-testable, so these pin the contract both chains depend on.
    use super::dispatch_object_syscall;
    use crate::syscall::SyscallEngine;
    use crate::task::Process;
    use kumo_abi::{sys::Syscall, Errno, Handle};

    fn engine_and_process() -> (SyscallEngine, Process) {
        let mut engine = SyscallEngine::new();
        let job = crate::task::Job::root(engine.objects_mut());
        let vmar = crate::mm::Vmar::new(0xffff_0000_0000_0000, crate::mm::PAGE_SIZE * 16).unwrap();
        let process = Process::new(engine.objects_mut(), &job, vmar);
        (engine, process)
    }

    #[test]
    fn channel_write_register_decoder_transfers_vmo_and_preserves_rights() {
        use crate::syscall::{KernelCall, KernelCallResult};
        let (mut engine, mut process) = engine_and_process();
        let (left, right) = engine.channel_create(&mut process).unwrap();
        let rights = kumo_abi::Rights::READ | kumo_abi::Rights::TRANSFER;
        let vmo = crate::mm::Vmo::from_physical_range(0x100000, crate::mm::PAGE_SIZE).unwrap();
        let grant = engine.root_vmo_create(&mut process, vmo, rights).unwrap();
        let koid = process.handles().get(grant).unwrap().koid;
        let r = [u64::from(left.0), 0, 6, u64::from(grant.0)];
        assert_eq!(
            super::write_channel_message(&mut engine, &mut process, &r, b"buffer"),
            0
        );
        assert!(
            process.handles().get(grant).is_err(),
            "successful transfer consumes the sender's capability"
        );
        let KernelCallResult::Message(message) =
            engine.dispatch(&mut process, KernelCall::ChannelRead { channel: right })
        else {
            panic!("message expected")
        };
        assert_eq!(message.bytes(), b"buffer");
        assert_eq!(message.handles().len(), 1);
        let entry = process.handles().get(message.handles()[0]).unwrap();
        assert_eq!(entry.koid, koid);
        assert_eq!(entry.rights, rights);
        assert_eq!(
            super::write_channel_message(
                &mut engine,
                &mut process,
                &[u64::from(left.0), 0, 4, 0],
                b"data"
            ),
            0
        );
        let KernelCallResult::Message(message) =
            engine.dispatch(&mut process, KernelCall::ChannelRead { channel: right })
        else {
            panic!("message expected")
        };
        assert!(message.handles().is_empty());
    }

    #[test]
    fn channel_write_register_decoder_rejects_missing_transfer_right_without_consuming() {
        use crate::syscall::{KernelCall, KernelCallResult};
        let (mut engine, mut process) = engine_and_process();
        let (left, right) = engine.channel_create(&mut process).unwrap();
        let vmo = crate::mm::Vmo::from_physical_range(0x100000, crate::mm::PAGE_SIZE).unwrap();
        let grant = engine
            .root_vmo_create(&mut process, vmo, kumo_abi::Rights::READ)
            .unwrap();
        let r = [u64::from(left.0), 0, 6, u64::from(grant.0)];
        assert_eq!(
            super::write_channel_message(&mut engine, &mut process, &r, b"buffer"),
            Errno::AccessDenied.status() as u32 as u64
        );
        assert!(process.handles().get(grant).is_ok());
        assert!(
            matches!(engine.dispatch(&mut process,KernelCall::ChannelRead { channel:right }),
            KernelCallResult::Status(s) if s==Errno::ShouldWait.status())
        );
    }

    #[test]
    fn the_kernel_log_is_read_and_tuned_only_with_a_managing_resource() {
        // J559: `dmesg` holds the root resource; a narrowed child resource (no MANAGE) or a
        // non-resource handle may neither read the log nor change what the console shows.
        let mut buffer = alloc::vec![0u8; 3 * crate::mm::PAGE_SIZE as usize];
        let page = crate::mm::PAGE_SIZE;
        let base = (buffer.as_mut_ptr() as u64 + page - 1) & !(page - 1);
        let mut engine = SyscallEngine::new();
        let job = crate::task::Job::root(engine.objects_mut());
        let vmar = crate::mm::Vmar::new(base, page).unwrap();
        let mut process = Process::new(engine.objects_mut(), &job, vmar);
        let root = engine
            .root_resource_create(&mut process, 0x9000_0000, 0x10_0000, 0, 0)
            .unwrap();
        let mut r = [0u64; 31];
        r[0] = root.0 as u64;
        r[1] = 0x9000_0000;
        r[2] = 0x1000;
        assert!(dispatch_object_syscall(
            &mut engine,
            &mut process,
            Syscall::ResourceCreateChild as u64,
            &mut r
        ));
        let child = r[0];
        assert_ne!(child, u64::MAX);

        let _level = crate::kmsg::LEVEL_TEST_LOCK.lock().unwrap();
        crate::kmsg::record(4242, crate::kmsg::INFO, b"j559 test line\n");

        let call = |engine: &mut SyscallEngine, process: &mut Process, num, args: [u64; 4]| {
            let mut r = [0u64; 31];
            r[..4].copy_from_slice(&args);
            assert!(dispatch_object_syscall(engine, process, num, &mut r));
            (r[0], r[1])
        };
        let read = Syscall::LogRead as u64;
        let level = Syscall::LogLevel as u64;
        let query = kumo_abi::sys::LOG_LEVEL_QUERY;
        for denied in [child, 0x7777] {
            assert_eq!(
                call(&mut engine, &mut process, read, [denied, 0, base, 64]).0,
                u64::MAX
            );
            assert_eq!(
                call(&mut engine, &mut process, level, [denied, query, 0, 0]).0,
                u64::MAX
            );
        }

        // Other host tests log from their own threads; a read that meets the ring mid-update
        // returns nothing, so read again until the line shows.
        let mut text = alloc::vec::Vec::new();
        for _ in 0..1000 {
            text.clear();
            let mut offset = 0;
            loop {
                let (n, next) = call(
                    &mut engine,
                    &mut process,
                    read,
                    [root.0 as u64, offset, base, page],
                );
                assert_ne!(n, u64::MAX);
                if n == 0 {
                    break;
                }
                text.extend_from_slice(unsafe {
                    core::slice::from_raw_parts(base as *const u8, n as usize)
                });
                offset = next;
            }
            if text.windows(14).any(|w| w == b"j559 test line") {
                break;
            }
        }
        assert!(text.windows(14).any(|w| w == b"j559 test line"));
        // A buffer outside the caller's address space is refused.
        assert_eq!(
            call(
                &mut engine,
                &mut process,
                read,
                [root.0 as u64, 0, 0x10, 64]
            )
            .0,
            u64::MAX
        );

        let before = crate::kmsg::console_level();
        assert_eq!(
            call(
                &mut engine,
                &mut process,
                level,
                [root.0 as u64, query, 0, 0]
            )
            .0,
            before as u64
        );
        assert_eq!(
            call(&mut engine, &mut process, level, [root.0 as u64, 7, 0, 0]).0,
            before as u64
        );
        assert_eq!(
            call(&mut engine, &mut process, level, [root.0 as u64, 8, 0, 0]).0,
            u64::MAX
        );
        assert_eq!(
            call(
                &mut engine,
                &mut process,
                level,
                [root.0 as u64, before as u64, 0, 0]
            )
            .0,
            7
        );

        // J984_r51_001: serial's own level and the echo counts, through x2.
        use kumo_abi::sys::{
            LOG_LEVEL_FOLLOW, LOG_LEVEL_FOLLOWS, LOG_SINK_ECHOES, LOG_SINK_SERIAL,
        };
        let pinned_before = (!crate::kmsg::serial_follows()).then(crate::kmsg::serial_level);
        crate::kmsg::set_serial_level(None);
        let serial = |engine: &mut SyscallEngine, process: &mut Process, value| {
            call(
                engine,
                process,
                level,
                [root.0 as u64, value, LOG_SINK_SERIAL, 0],
            )
            .0
        };
        assert_eq!(
            serial(&mut engine, &mut process, query),
            before as u64 | LOG_LEVEL_FOLLOWS,
            "serial follows the console by default"
        );
        assert_eq!(
            serial(&mut engine, &mut process, 6),
            before as u64 | LOG_LEVEL_FOLLOWS
        );
        assert_eq!(serial(&mut engine, &mut process, query), 6);
        assert_eq!(serial(&mut engine, &mut process, 8), u64::MAX);
        assert_eq!(serial(&mut engine, &mut process, LOG_LEVEL_FOLLOW), 6);
        assert_eq!(
            serial(&mut engine, &mut process, query),
            before as u64 | LOG_LEVEL_FOLLOWS
        );
        for denied in [child, 0x7777] {
            assert_eq!(
                call(
                    &mut engine,
                    &mut process,
                    level,
                    [denied, query, LOG_SINK_SERIAL, 0]
                )
                .0,
                u64::MAX
            );
        }
        let (console_echoes, serial_echoes) = crate::kmsg::echo_counts();
        let (c, s) = call(
            &mut engine,
            &mut process,
            level,
            [root.0 as u64, query, LOG_SINK_ECHOES, 0],
        );
        assert!(c >= console_echoes && s >= serial_echoes);
        assert_eq!(
            call(
                &mut engine,
                &mut process,
                level,
                [root.0 as u64, query, 9, 0]
            )
            .0,
            u64::MAX,
            "an unknown sink is refused"
        );
        crate::kmsg::set_serial_level(pinned_before);
    }

    #[test]
    fn shared_dispatcher_serves_the_pure_syscall_set() {
        // Every arm here is one a *resident child* used to be denied (the async chain
        // returned u64::MAX for anything not hand-mirrored). Routing them through the one
        // shared list gives any process the full pure set — the point of the unification.
        let (mut engine, mut process) = engine_and_process();

        let mut r = [0u64; 31];
        r[0] = kumo_abi::sys::clock::MONOTONIC;
        r[1] = 0xdead_beef;
        assert!(dispatch_object_syscall(
            &mut engine,
            &mut process,
            Syscall::ClockGet as u64,
            &mut r,
        ));
        assert_eq!(r[1], 0, "ClockGet monotonic status");
        r[0] = 99;
        assert!(dispatch_object_syscall(
            &mut engine,
            &mut process,
            Syscall::ClockGet as u64,
            &mut r
        ));
        assert_eq!(r[0], 0);
        assert_eq!(r[1] as u32 as i32, Errno::InvalidArgs as i32);

        let mut r = [0u64; 31];
        assert!(dispatch_object_syscall(
            &mut engine,
            &mut process,
            Syscall::PortCreate as u64,
            &mut r,
        ));
        let port = r[0];
        assert_ne!(port, u64::MAX, "PortCreate should yield a handle");

        let mut r = [0u64; 31];
        r[0] = 4096; // size
        assert!(dispatch_object_syscall(
            &mut engine,
            &mut process,
            Syscall::VmoCreate as u64,
            &mut r,
        ));
        assert_ne!(r[0], u64::MAX, "VmoCreate should yield a handle");

        let mut r = [0u64; 31];
        assert!(dispatch_object_syscall(
            &mut engine,
            &mut process,
            Syscall::ChannelCreate as u64,
            &mut r,
        ));
        assert_ne!(r[0], u64::MAX, "ChannelCreate should yield a handle pair");
        assert_ne!(r[0], r[1], "the two channel ends are distinct handles");

        // HandleKoid resolves a held handle's koid; the result mapping must surface it.
        let want = process.handles().get(Handle(port as u32)).unwrap().koid.0 as u32 as u64;
        let mut r = [0u64; 31];
        r[0] = port;
        assert!(dispatch_object_syscall(
            &mut engine,
            &mut process,
            Syscall::HandleKoid as u64,
            &mut r,
        ));
        assert_eq!(r[0], want, "HandleKoid should report the handle's koid");

        // HandleClose frees it and reports Ok (status mapping, not the u64::MAX default).
        let mut r = [0u64; 31];
        r[0] = port;
        assert!(dispatch_object_syscall(
            &mut engine,
            &mut process,
            Syscall::HandleClose as u64,
            &mut r,
        ));
        assert_eq!(r[0], Errno::Ok.status() as u32 as u64);
    }

    #[test]
    fn shared_dispatcher_passes_engine_errors_through_the_status_mapping() {
        // A pure arm whose engine call fails must surface the errno (HandleClose maps
        // Status → status), not collapse to the u64::MAX "unhandled" sentinel.
        let (mut engine, mut process) = engine_and_process();
        let mut r = [0u64; 31];
        r[0] = 9999; // a handle the process does not hold
        assert!(dispatch_object_syscall(
            &mut engine,
            &mut process,
            Syscall::HandleClose as u64,
            &mut r,
        ));
        assert_eq!(r[0], Errno::BadHandle.status() as u32 as u64);
    }

    #[test]
    fn shared_dispatcher_declines_chain_specific_syscalls() {
        // The arms that genuinely differ between the two chains (console routing, the
        // blocking/queueing channel ops, the framebuffer claim's owner koid, ProcessCreate's
        // parent job, InterruptWait's parking) must be left to the caller: the helper returns
        // false AND leaves `r` untouched so the per-chain arm runs unshadowed.
        let (mut engine, mut process) = engine_and_process();
        for special in [
            Syscall::DebugWrite,
            Syscall::ChannelRead,
            Syscall::ChannelWrite,
            Syscall::ChannelCall,
            Syscall::ChannelReply,
            Syscall::FramebufferClaim,
            Syscall::ProcessCreate,
            Syscall::InterruptWait,
        ] {
            let mut r = [0u64; 31];
            r[0] = 0xdead_beef;
            assert!(
                !dispatch_object_syscall(&mut engine, &mut process, special as u64, &mut r),
                "{special:?} must be left to its per-chain arm",
            );
            assert_eq!(
                r[0], 0xdead_beef,
                "{special:?}: a declined syscall must not touch r",
            );
        }
    }

    #[test]
    fn interrupt_create_adapter_preserves_refusal_status_and_final_close_rebind() {
        let (mut engine, mut process) = engine_and_process();
        let resource = engine
            .root_resource_create(&mut process, 0x0900_0000, 0x1000, 188, 1)
            .unwrap();
        let mut r = [0u64; 31];
        r[0] = resource.0 as u64;
        r[1] = 188;
        assert!(dispatch_object_syscall(
            &mut engine,
            &mut process,
            Syscall::InterruptCreate as u64,
            &mut r
        ));
        let original = r[0];
        assert!(original > 0 && original <= i32::MAX as u64);
        r[0] = resource.0 as u64;
        r[1] = 188;
        assert!(dispatch_object_syscall(
            &mut engine,
            &mut process,
            Syscall::InterruptCreate as u64,
            &mut r
        ));
        assert_eq!(r[0], Errno::BadState.status() as u32 as u64);
        r[0] = 0;
        assert!(dispatch_object_syscall(
            &mut engine,
            &mut process,
            Syscall::InterruptCreate as u64,
            &mut r
        ));
        assert_eq!(r[0], Errno::BadHandle.status() as u32 as u64);
        r[0] = original;
        assert!(dispatch_object_syscall(
            &mut engine,
            &mut process,
            Syscall::HandleClose as u64,
            &mut r
        ));
        assert_eq!(r[0], 0);
        r[0] = resource.0 as u64;
        r[1] = 188;
        assert!(dispatch_object_syscall(
            &mut engine,
            &mut process,
            Syscall::InterruptCreate as u64,
            &mut r
        ));
        assert!(r[0] > 0 && r[0] <= i32::MAX as u64 && r[0] != original);
    }

    #[test]
    fn shared_dispatcher_keeps_handle_duplicate_available() {
        // J166's regression in concrete form: HandleDuplicate was the arm whose absence from
        // the async chain meant "drv-blk never spawned". The shared list keeps it wired for
        // any process; a bogus handle still maps to the u64::MAX error sentinel.
        let (mut engine, mut process) = engine_and_process();
        let mut r = [0u64; 31];
        r[0] = 9999; // bogus handle
        r[1] = 0; // narrowest rights
        assert!(dispatch_object_syscall(
            &mut engine,
            &mut process,
            Syscall::HandleDuplicate as u64,
            &mut r,
        ));
        assert_eq!(
            r[0],
            u64::MAX,
            "duplicating a handle the process lacks fails"
        );
    }

    // xHCI SPIs on the Orange Pi 5 Plus.
    const XHCI_A: u32 = 0xfc;
    const XHCI_B: u32 = 0xfd;

    fn drained(set: &DeferredInterrupts) -> alloc::vec::Vec<u32> {
        let mut keys = alloc::vec::Vec::new();
        let count = set.drain(|key, _| keys.push(key));
        assert_eq!(count, keys.len());
        keys
    }

    #[test]
    fn a_busy_line_is_remembered_and_delivered_once() {
        let set = DeferredInterrupts::new();
        assert!(set.defer(XHCI_A, 7));
        assert_eq!(drained(&set), [XHCI_A]);
        assert!(drained(&set).is_empty(), "drain forgets what it delivered");
    }

    #[test]
    fn a_line_that_fires_again_while_waiting_is_stored_once() {
        let set = DeferredInterrupts::new();
        assert!(set.defer(XHCI_A, 7));
        assert!(set.defer(XHCI_B, 7));
        assert!(set.defer(XHCI_A, 7));
        assert_eq!(drained(&set), [XHCI_A, XHCI_B]);
    }

    #[test]
    fn a_tlmm_gpio_key_defers_like_any_device_line() {
        let set = DeferredInterrupts::new();
        let key = kumo_abi::sys::tlmm_gpio_irq(104, 1);
        assert!(set.defer(key, 7));
        assert_eq!(drained(&set), [key]);
    }

    #[test]
    fn a_full_set_refuses_a_new_line_but_keeps_the_waiting_ones() {
        let set = DeferredInterrupts::new();
        for key in 0..DEFERRED_INTERRUPT_SLOTS as u32 {
            assert!(set.defer(32 + key, 7));
        }
        assert!(!set.defer(0x200, 7));
        assert!(set.defer(32, 7), "a key already waiting is still accepted");
        assert_eq!(drained(&set).len(), DEFERRED_INTERRUPT_SLOTS);
    }

    #[test]
    fn a_deferred_line_keeps_the_time_it_first_fired() {
        // D1b measures VP2's cadence from these stamps: a delivery deferred behind a busy
        // borrow must report its top-half time, and a refire while waiting must not move it.
        // — TIMBERDOODLE
        let set = DeferredInterrupts::new();
        assert!(set.defer(XHCI_A, 1_000));
        assert!(set.defer(XHCI_B, 2_000));
        assert!(set.defer(XHCI_A, 3_000));
        let mut out = alloc::vec::Vec::new();
        assert_eq!(set.drain(|key, stamp| out.push((key, stamp))), 2);
        assert_eq!(out, [(XHCI_A, 1_000), (XHCI_B, 2_000)]);
        assert!(set.defer(XHCI_A, 4_000));
        out.clear();
        set.drain(|key, stamp| out.push((key, stamp)));
        assert_eq!(out, [(XHCI_A, 4_000)], "a reused slot takes the new stamp");
    }
    #[test]
    fn iommu_kind_high_bits_are_rejected_before_handle_or_hardware_lookup() {
        let mut engine = crate::syscall::SyscallEngine::new();
        let job = crate::task::Job::root(engine.objects_mut());
        let mut process = crate::task::Process::new(
            engine.objects_mut(),
            &job,
            crate::mm::Vmar::new(0, 1 << 32).unwrap(),
        );
        let mut args = [0u64; 8];
        args[1] = (1 << 32) | 4;
        assert!(super::dispatch_object_syscall(
            &mut engine,
            &mut process,
            kumo_abi::Syscall::IoMmuFromResource as u64,
            &mut args
        ));
        assert_eq!(args[0], kumo_abi::Errno::InvalidArgs.status() as u32 as u64);
    }
}
