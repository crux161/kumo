//J971_r37_002
//J971_r37_010
//J973_r39_002
//J984_r51_001
//J987_r54_001

pub mod clock {
    pub const MONOTONIC: u64 = 0;
    pub const REALTIME: u64 = 1;
}

#[repr(usize)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Syscall {
    HandleClose = 0,
    HandleDuplicate = 1,
    HandleReplace = 2,
    ChannelCreate = 3,
    ChannelWrite = 4,
    ChannelRead = 5,
    /// Synchronous call into a server over a channel (AX2 fast path).
    ///
    /// Registers, per the ratified v1 ABI:
    /// - `x0` = channel handle; the caller needs `READ` and `WRITE` on it.
    /// - `x1` = absolute monotonic deadline in nanoseconds; `0` means no deadline.
    /// - `x2..=x5` = the payload words: little-endian bytes 0 through 31.
    /// - `x6` = payload length, `0..=32`.
    /// - `x7` = reserved, must be `0` in v1 (no handle transfer).
    ///
    /// Returns `x0` = status (`0` is `Ok`, a negative [`Errno`] otherwise), `x1` = reply
    /// length, `x2..=x5` = reply words, in the encoding [`Syscall::ChannelReply`] takes.
    ///
    /// Call depth is 1: a nested call, a call to the caller's own channel end, and a call to
    /// the kernel-retained channel end are refused with [`Errno::InvalidArgs`]. v1 introduces
    /// no new error values.
    ChannelCall = 6,
    PortCreate = 7,
    PortWait = 8,
    ObjectWaitOne = 9,
    ObjectWaitMany = 10,
    ObjectSignal = 11,
    VmoCreate = 12,
    VmoRead = 13,
    VmoWrite = 14,
    VmarMap = 15,
    /// Make a page-aligned prefix or suffix of one of the caller's own recorded mappings
    /// inaccessible: `(process, virt, len, prot)` with `process` = `INVALID_HANDLE` (self)
    /// and `prot` = 0 (PROT_NONE) only (SH6). The record shrinks and the range's leaves are
    /// cleared; an access there faults. A middle range, a whole record and any other
    /// protection are refused. `VmarUnmap` of the original whole range still releases the
    /// rest, across the hole.
    VmarProtect = 16,
    /// Remove page-aligned mappings from the calling process's address space:
    /// `(process, virt, len)`. `process` must be `INVALID_HANDLE` (self) in this slice; a
    /// real process handle is refused. Every recorded mapping wholly inside the range goes
    /// (J660's exact single record, or SH6's range across a `VmarProtect` guard hole); a
    /// mapping straddling either edge refuses the whole call. The live user page tables
    /// are cleared before each record is removed.
    VmarUnmap = 17,
    ProcessCreate = 18,
    ThreadCreate = 19,
    ThreadStart = 20,
    ProcessExit = 21,
    ResourceMintMmio = 22,
    InterruptCreate = 23,
    /// Wait for a delivery on an interrupt object: `(interrupt)`. Returns the pending count in
    /// x0 (0 on failure) and, since J790, the consumed delivery's top-half stamp in x1: the
    /// `ClockGet` time at which the kernel's IRQ handler took the line, before any `SoraState`
    /// deferral or scheduling, or 0 when unknown.
    InterruptWait = 24,
    InterruptComplete = 25,
    /// x0 selects clock::MONOTONIC (0, existing contract) or clock::REALTIME (1,
    /// ABI v5). Returns nanoseconds in x0 and status in x1; unavailable RTC is
    /// NotSupported. No clock-setting authority is supplied. — KESTREL
    ClockGet = 26,
    TimerCreate = 27,
    FutexWait = 28,
    FutexWake = 29,
    DebugWrite = 30,
    AddressSpaceCreate = 31,
    ProcessRun = 32,
    PortBind = 33,
    HandleKoid = 34,
    /// Block until the async children drain: x0 = status (Ok when all are reaped,
    /// ShouldWait while resident children remain), and since SH4 one reaped child OF THE
    /// CALLER per call reports x1 = its process koid (0 when none) and x2 = its exit code.
    /// A resident child calling it gets no scheduler pump: it reaps its own children and
    /// blocks, if it must, on a port bound to the child process (`TERMINATED`).
    ProcessWait = 35,
    ResourceCreateChild = 36,
    PortUnbind = 37,
    /// Transfer framebuffer text-console ownership from the Stage-A HAL to a
    /// userspace driver holding the matching Resource capability.
    FramebufferClaim = 38,
    IoMmuFromResource = 39,
    DeviceCtxCreate = 40,
    DeviceVmarMap = 41,
    DeviceVmarUnmap = 42,
    DeviceCtxWaitFault = 43,
    DeviceCtxInfo = 44,
    /// Allocate a physically-contiguous, zeroed VMO and report its physical base, so a
    /// userspace driver can hand device-visible addresses to a DMA engine (xHCI rings,
    /// DCBAA, transfer buffers). Distinct from [`Syscall::VmoCreate`], whose anonymous
    /// backing is per-page and non-contiguous. Returns the handle in the primary result
    /// and the physical base in the secondary register (like `ChannelRead`'s handle).
    VmoCreateContiguous = 45,
    /// End a process its caller manages: take its threads off the CPU and out of every wait,
    /// then close its handles as an exit would, so peers see `PEER_CLOSED`. Requires
    /// `Rights::MANAGE` on the process handle, which `ProcessCreate` gives the creator. A
    /// process cannot kill itself (that is [`Syscall::ProcessExit`]).
    /// SH6-b: `x1` is the status the kill reports to the parent (0 keeps 137; relibc
    /// passes `0x100 | signo` for a signal death) and `x2` holds flags:
    /// [`PROCESS_KILL_TREE`] also kills every live process the target spawned, at any
    /// depth, with the same status.
    ProcessKill = 46,
    /// Keep a diagnostic in the kernel log (`dmesg`) at a [`log_level`]: `(level, ptr, len)`.
    /// The console also shows it while its level is at or above the console's. Same authority
    /// as `DebugWrite`, which stays the call for terminal output (J559).
    LogWrite = 47,
    /// Read the kernel log: `(resource, offset, ptr, len)` returns bytes copied in `x0` and the
    /// next offset in `x1`. Needs a Resource handle with `MANAGE` (the root resource).
    LogRead = 48,
    /// Set the console log level: `(resource, level)` returns the previous level;
    /// [`LOG_LEVEL_QUERY`] only reports it. Needs a Resource handle with `MANAGE`.
    /// J984_r51_001 (PLAN/032 Q1): a third argument names the sink. [`LOG_SINK_CONSOLE`] (0, what
    /// every older caller passes) is the console the user reads: the glass, and serial while
    /// serial follows it. [`LOG_SINK_SERIAL`] sets or reports serial's own level, a floor (serial
    /// always shows what the console shows);
    /// [`LOG_LEVEL_FOLLOW`] makes it follow the console again. [`LOG_SINK_ECHOES`] reports how many
    /// log pieces each sink has echoed: the console's in `x0`, serial's in `x1`.
    LogLevel = 49,
    /// Raise the power domain of the device whose register aperture starts at `aperture_base`:
    /// `(resource, aperture_base)` returns a status. The kernel runs the device's whole power-up
    /// sequence (clock first, then power, memory repair, bus out of idle) from its own table;
    /// the caller passes no registers, bits or rates. Needs a Resource with `WRITE` whose window
    /// contains the aperture. Idempotent (DESIGN/020).
    DevicePowerUp = 50,
    /// Report a device's power, bus and clock state: `(resource, aperture_base, ptr, len)`
    /// copies a [`DevicePowerStatus`]. Needs a Resource with `READ` whose window contains the
    /// aperture (DESIGN/020).
    DevicePowerStatus = 51,
    /// Set one approved reset line: `(resource, aperture_base, line_index, asserted)`.
    /// Needs Resource WRITE covering the live DTB-gated device aperture. `asserted` is 0/1;
    /// no register, bit mask or sequence is supplied by the caller (DESIGN/020 D0).
    DeviceResetSet = 52,
    /// One indexed, masked register write: `(resource, aperture_base, register_index, value)`.
    /// Requires Resource WRITE over the live DT-gated aperture. No caller offset or mask.
    DeviceRegisterWrite = 53,
    /// Activate a prepared kernel-owned DeviceCtx; MAP right required.
    DeviceCtxActivate = 54,
    /// Allocate page-scattered, zeroed DMA RAM: (size, physical_pages, page_count).
    /// The output must hold exactly one u64 per rounded-up 4 KiB page. Returns a shared
    /// VMO handle or u64::MAX. Physical addresses are returned only at creation, as with
    /// VmoCreateContiguous; no client buffer ID or wire request reveals them. — KESTREL
    VmoCreatePaged = 55,
    /// Server-side reply to the most recent [`Syscall::ChannelCall`] delivered to this thread.
    ///
    /// Args: `x0` = reply length, `0..=32`; `x1..=x4` = reply words, little-endian. A reply
    /// longer than 32 bytes is refused with [`Errno::InvalidArgs`], never truncated.
    ///
    /// Returns `x0` = `Ok` when the parked caller is handed the reply, or
    /// [`Errno::BadState`] when the caller is no longer parked (it timed out or died); the
    /// reply is discarded.
    ChannelReply = 56,
    /// Set the caller Job's resident-actor policy (AX4). Sora's root chain only.
    ///
    /// Args: `x0` = caller's root Job handle with MANAGE; `x1` = new bound, `1..=288`.
    /// Missing, wrong-type or insufficient-rights handles are refused before any mutation.
    /// Returns [`Errno::Ok`]; [`Errno::InvalidArgs`]
    /// for zero or a bound above 288; [`Errno::BadState`] when the bound is below the number
    /// of actors currently resident, since no policy change may strand live actors above its
    /// own limit. The bound is inherited by children created afterwards and is the admission
    /// limit every later spawn is checked against. A refusal is final for that value: a
    /// policy cap does not clear on retry, so callers must not loop on it. — TIMBERDOODLE
    JobSetPolicy = 57,
    /// Start a sibling thread in the CALLER's own process (SH5): `(entry, sp, arg)` enters
    /// EL0 at `entry` with `sp_el0 = sp` and `x0 = arg`, sharing the caller's address space,
    /// handle table and futex domain. No handle is needed: a process may always add threads
    /// to itself, and no other process can be named. `sp` must be non-zero and 16-byte
    /// aligned. Returns `x0` = status and `x1` = the new thread's koid (its OS thread id).
    /// Refused with [`Errno::BadState`] at the resident bound, [`Errno::NoMemory`] when the
    /// kernel stack cannot be reserved, and [`Errno::NotSupported`] for the supervisor.
    ThreadSpawn = 58,
    /// End the calling thread only (SH5): `(stack_base, stack_size)` names the thread's own
    /// user stack mapping, unmapped (exact match, as `VmarUnmap`) once the thread can no
    /// longer touch it; `(0, 0)` unmaps nothing. Does not return. The last live thread of a
    /// process ending this way ends the process with status 0, exactly as `ProcessExit(0)`.
    ThreadExit = 59,
    /// Self-introspection (SH5): returns `x0` = the calling thread's koid, `x1` = the live
    /// threads of the caller's process (the caller included), `x2` = the caller's recorded
    /// mappings, and (J971_r37_001) `x3` = the caller's own process koid, POSIX `getpid`.
    /// Names nothing outside the caller's own process.
    ThreadSelf = 60,
    /// Register the CALLING thread's synchronous-fault entry (SH6): `(entry, stack_base,
    /// stack_size)`. When this thread later takes a data or instruction abort (SIGSEGV), an
    /// alignment fault (SIGBUS) or an undefined instruction (SIGILL), the kernel rewrites
    /// only its saved registers: PC = `entry`, SP = the top of `[stack_base, +stack_size)`
    /// (or 256 bytes below the faulting SP when `stack_size` is 0), `x0` = signal number,
    /// `x1` = fault address, `x2` = ESR, `x3` = faulting PC, `x4` = faulting SP, `x30` = 0.
    /// It writes no user memory. One-shot: a delivery clears the registration, so a fault
    /// inside the handler ends the process by the ordinary contained path. `entry` 0
    /// clears. A thread made by `ThreadSpawn` inherits its creator's entry without a stack.
    /// The supervisor is refused with [`Errno::NotSupported`].
    FaultHandlerSet = 61,
    /// Give up the CPU (j881): the calling thread goes to the back of its priority level and
    /// the next ready thread runs; with none ready it continues at once. For a poll loop that
    /// must keep its clock deadline (the kernel's timers only resolve to the scheduler tick,
    /// too coarse for a register poll) but should not hold the CPU while it waits. Returns 0;
    /// the supervisor gets [`Errno::NotSupported`].
    ThreadYield = 62,
    /// Register the CALLING thread as a persona shim's host (SH7, PLAN.md §10 R1):
    /// `(entry, code_base, code_len, stack_top)`. From then on an `svc` this thread executes
    /// OUTSIDE `[code_base, code_base + code_len)` is a foreign (Linux) syscall: the kernel
    /// saves the trapping PC, SP and x8, then resumes the thread at `entry` with SP =
    /// `stack_top` and every other register as the foreign code left it. The kernel writes no
    /// user memory and interprets no foreign syscall number. `entry` must lie inside the code
    /// range; `entry` 0 clears. The supervisor is refused with [`Errno::NotSupported`].
    PersonaShimSet = 63,
    /// Leave a persona shim call (SH7): resume the foreign code at its saved PC and SP with
    /// its saved x8 and `x0` = the call's result; every other register is taken as the shim
    /// left it (the shim restores the foreign values first). Only valid inside a redirected
    /// call; otherwise [`Errno::BadState`].
    PersonaReturn = 64,
    /// The CALLING thread's open persona call (SH7-d3c-2): `(op, pc, sp, x8)`. Op
    /// [`PERSONA_CONTEXT_GET`] returns `x1` = the foreign PC after the `svc`, `x2` = its SP,
    /// `x3` = its x8 ([`Errno::BadState`] when no call is open), so a shim can serve Linux
    /// `clone`, whose child resumes where the parent's `svc` did. Op [`PERSONA_CONTEXT_SEED`]
    /// opens a call on a registered thread that has none, as if the foreign code had trapped
    /// at `pc` with `sp` and `x8`; the shim then leaves it with [`Syscall::PersonaReturn`]
    /// like any other. The kernel writes no user memory and interprets no foreign number.
    /// [`Errno::BadState`] when the thread has no registration or (seed) a call is open.
    /// Op [`PERSONA_CONTEXT_MOVE`] (SH7-e2) replaces the open call's `(pc, sp, x8)`, so the
    /// next `PersonaReturn` resumes there instead: a Linux signal handler's entry, the context
    /// `rt_sigreturn` restores, or a restarted `svc` ([`Errno::BadState`] with no open call).
    PersonaContext = 65,
    /// Copy the caller's anonymous VMO mappings into a fresh process named by x0
    /// (MANAGE | WRITE). Preserves addresses, access and aliases. The child receives
    /// independent backing and no handles. AddressSpaceCreate supplies its new stack.
    /// A device or physical mapping refuses the whole operation. Returns a status.
    /// j924: a non-zero length in x2 limits the copy to the mappings wholly inside
    /// `[x1, x1 + x2)`; a mapping that straddles its edge refuses the request.
    VmarSnapshot = 66,
    /// J947_r13_001 (SH9-c8): fill `[x0, x0 + x1)` (at most [`RANDOM_READ_MAX`] bytes) from the
    /// kernel CSPRNG, ChaCha20 keyed from the firmware seed. `x2` (flags) must be 0. Returns a
    /// status in x0 and the byte count in x1. [`Errno::ShouldWait`] when the kernel was never
    /// seeded: there is no second entropy source yet, so it refuses rather than pretend. Any
    /// process may call it; randomness carries no authority. — TEAL
    RandomRead = 67,
}

/// The most bytes one [`Syscall::RandomRead`] fills, as `getentropy` allows.
pub const RANDOM_READ_MAX: usize = 256;

/// [`Syscall::PersonaContext`] op: read the open call's foreign `(pc, sp, x8)`.
pub const PERSONA_CONTEXT_GET: u64 = 0;
/// [`Syscall::PersonaContext`] op: open a call to be left by `PersonaReturn`.
pub const PERSONA_CONTEXT_SEED: u64 = 1;
/// [`Syscall::PersonaContext`] op (SH7-e2): move the open call's foreign `(pc, sp, x8)`.
pub const PERSONA_CONTEXT_MOVE: u64 = 2;

/// `ProcessKill` flag (SH6-b): kill the target's whole spawn tree, the KUMO stand-in for
/// a process group.
pub const PROCESS_KILL_TREE: u64 = 1;

/// Stable indices for the RK3588 display unit's checked D0/D1 write table (DESIGN/022).
/// These are selectors, never byte offsets. Other device apertures do not implement this table.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisplayRegister {
    Vp2Clock = 0,
    InterfaceControl = 1,
    HorizontalTotal = 2,
    HorizontalActive = 3,
    VerticalTotal = 4,
    VerticalActive = 5,
    RegionControl = 6,
    RegionAddress = 7,
    RegionStride = 8,
    RegionActive = 9,
    RegionDisplay = 10,
    RegionOffset = 11,
    InterfaceEnable = 12,
    Vp2Control = 13,
    Commit = 14,
    FrameInterruptEnable = 15,
    FrameInterruptClear = 16,
}

/// Kernel log levels, syslog's numbering: lower is more urgent (J559).
pub mod log_level {
    pub const EMERG: u8 = 0;
    pub const ALERT: u8 = 1;
    pub const CRIT: u8 = 2;
    pub const ERR: u8 = 3;
    pub const WARNING: u8 = 4;
    pub const NOTICE: u8 = 5;
    pub const INFO: u8 = 6;
    pub const DEBUG: u8 = 7;
}

/// The commands the kernel's console shell answers (`kernel/src/shell.rs`, with `power`'s verbs)
/// when Sora forwards a line it does not handle itself. Sora reports any other name as not found,
/// status 127 (J565); the kernel's tests keep this list honest.
pub const KERNEL_SHELL_COMMANDS: &[&str] = &[
    "help", "ver", "banner", "mem", "ps", "ticks", "uptime", "echo", "clear", "ipcstat",
    "shutdown", "poweroff", "halt", "reboot", "reset",
];

/// J966_r33_001 (PLAN/014 MP0): what Sora writes on the root channel as it enters its serve
/// loop. The kernel holds its userland POST until it arrives: the POST's served checks need
/// Sora answering requests, and before this Sora may still be running autoexec, parked in a
/// child wait. A leading NUL keeps it from ever being a typed shell line.
pub const SORA_SERVING: [u8; 4] = *b"\0SRV";

/// Before a line on the root channel: answer it there, not on the kernel's console. The output
/// comes back in messages of at most 256 bytes, then [`SHELL_REPLY_END`] alone. Sora asks this
/// way when its terminal is somewhere the kernel's console does not reach.
pub const SHELL_REPLY: [u8; 4] = *b"\0SHL";
pub const SHELL_REPLY_END: [u8; 1] = [0];

/// `LogLevel`'s level argument that reports the console level without changing it.
pub const LOG_LEVEL_QUERY: u64 = u64::MAX;

/// J984_r51_001: `LogLevel`'s level argument, with [`LOG_SINK_SERIAL`], that makes serial follow
/// the console's level again.
pub const LOG_LEVEL_FOLLOW: u64 = u64::MAX - 1;
/// J984_r51_001: set in a [`LOG_SINK_SERIAL`] reply when serial is following the console.
pub const LOG_LEVEL_FOLLOWS: u64 = 0x100;
/// J984_r51_001: `LogLevel`'s sink argument: the console the user reads (the glass).
pub const LOG_SINK_CONSOLE: u64 = 0;
/// J984_r51_001: `LogLevel`'s sink argument: the serial line, which proofs read.
pub const LOG_SINK_SERIAL: u64 = 1;
/// J984_r51_001: `LogLevel`'s sink argument that reports each sink's echo count.
pub const LOG_SINK_ECHOES: u64 = 2;

pub const IRQ_KIND_TLMM_GPIO: u32 = 0x8000_0000;
pub const TLMM_GPIO_PIN_MASK: u32 = 0x0000_0fff;
pub const TLMM_GPIO_FLAGS_SHIFT: u32 = 12;
pub const TLMM_GPIO_FLAGS_MASK: u32 = 0x000f_f000;

#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IoMmuKind {
    Virtio = 1,
    SmmuV3 = 2,
    /// ARM MMU-500 (SMMUv2) — the SC8280XP `apps_smmu` the X13s USB/display/etc. ride. A wholly
    /// different programming model from SmmuV3 (Stream Match Registers → context banks).
    SmmuV2 = 3,
    /// RK3588's single VOP attachment: two Rockchip-v2 banks, selector zero.
    RockchipV2 = 4,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceCtxInfo {
    pub fault_record: u64,
    pub fault_addr: u64,
}

/// Kind4 ownership status when no fault is queued after activation. `fault_addr` is
/// the generation; fault snapshots retain their distinct bit63 class and IOVA.
pub mod device_ctx_state {
    pub const RECORD: u64 = 1 << 60;
    pub const LIVE: u64 = 1;
    pub const QUARANTINED: u64 = 2;
}

/// Rockchip unit-refusal snapshots in DeviceCtxInfo.fault_record (kind4 only).
/// Low32 bits retain status; IRQ low2 bits, bank, reason and validity are separate.
pub mod device_ctx_fault {
    pub const IRQ_SHIFT: u32 = 32;
    pub const BANK_SHIFT: u32 = 34;
    pub const REASON_SHIFT: u32 = 40;
    pub const UNKNOWN_RAW: u64 = 1 << 48;
    pub const NONZERO_MASK: u64 = 1 << 49;
    pub const NONZERO_PENDING: u64 = 1 << 50;
    pub const SNAPSHOT_VALID: u64 = 1 << 61;
    pub const LINE_MASKED: u64 = 1 << 62;
    pub const KERNEL_DISPLAY: u64 = 1 << 63;
}

/// What [`Syscall::DevicePowerStatus`] copies out (DESIGN/020 §6). The flags let a driver act
/// without knowing its SoC's register layout. Raw-word layout is unit-specific: the GPU
/// preserves its boot report order; the NVMe inherit unit is documented in
/// `docs/orange-pi-5-plus-nvme.md`. The record size/version and flags are unchanged.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DevicePowerStatus {
    /// [`DevicePowerStatus::VERSION`].
    pub version: u32,
    /// `DevicePowerStatus::*` flag bits.
    pub flags: u32,
    /// Unit-specific power/admission diagnostic words (not all necessarily PMU registers).
    pub pmu: [u32; 6],
    /// Unit-specific clock/reset diagnostic words.
    pub cru: [u32; 8],
}

impl DevicePowerStatus {
    pub const VERSION: u32 = 1;
    /// The domain is powered.
    pub const POWERED: u32 = 1 << 0;
    /// The domain's memory repair has completed since it was powered.
    pub const REPAIR_DONE: u32 = 1 << 1;
    /// The device's bus interface is idle (passing no traffic).
    pub const BUS_IDLE: u32 = 1 << 2;
    /// Software is asking the bus interface to go idle.
    pub const BUS_IDLE_REQUESTED: u32 = 1 << 3;
    /// The device clock is at the kernel's safe boot rate.
    pub const CLOCK_AT_BOOT_RATE: u32 = 1 << 4;
    /// Every precondition for touching the aperture holds, so `ResourceMintMmio` will mint it.
    pub const APERTURE_MINTABLE: u32 = 1 << 5;

    pub const fn contains(self, flag: u32) -> bool {
        self.flags & flag == flag
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TlmmGpioIrq {
    pub pin: u32,
    pub flags: u32,
}

pub const fn tlmm_gpio_irq_window_base(pin: u32) -> u32 {
    IRQ_KIND_TLMM_GPIO | (pin & TLMM_GPIO_PIN_MASK)
}

pub const fn tlmm_gpio_irq(pin: u32, flags: u32) -> u32 {
    tlmm_gpio_irq_window_base(pin) | ((flags << TLMM_GPIO_FLAGS_SHIFT) & TLMM_GPIO_FLAGS_MASK)
}

pub const fn decode_tlmm_gpio_irq(irq: u32) -> Option<TlmmGpioIrq> {
    if irq & IRQ_KIND_TLMM_GPIO == 0 {
        None
    } else {
        Some(TlmmGpioIrq {
            pin: irq & TLMM_GPIO_PIN_MASK,
            flags: (irq & TLMM_GPIO_FLAGS_MASK) >> TLMM_GPIO_FLAGS_SHIFT,
        })
    }
}

pub const fn interrupt_authority_key(irq: u32) -> u32 {
    match decode_tlmm_gpio_irq(irq) {
        Some(gpio) => tlmm_gpio_irq_window_base(gpio.pin),
        None => irq,
    }
}

/// Message-signalled interrupts on amd64: an IRQ number in this range is the local-APIC vector a
/// PCI function's MSI-X entry raises. The kernel delivers it; whoever owns the function's
/// configuration space (Sora) programs [`ADDRESS`](x86_msi::ADDRESS) and the vector as the data.
pub mod x86_msi {
    pub const FIRST_VECTOR: u32 = 0x32;
    pub const LAST_VECTOR: u32 = 0x3e;
    /// Fixed delivery to the boot CPU, local-APIC ID 0.
    pub const ADDRESS: u64 = 0xfee0_0000;
}

/// Options for [`Syscall::ProcessRun`].
///
/// Unmarked arguments are copied into the child when they name handles. A
/// transfer-marked argument is instead moved: it is removed from the caller
/// only after the child has been admitted successfully.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ProcessRunFlags(pub u64);

/// `ChannelRead` x3 flag (SH4): do not park when the inbox is empty; x0 answers
/// `Errno::ShouldWait` instead. Honoured on the resident-child read path (relibc's
/// nonblocking pipes); Sora's multiplexed reads keep their park-once contract.
pub const CHANNEL_READ_NONBLOCK: u64 = 1 << 0;

/// `ChannelWrite` x3 carries the transferred handle in its low 32 bits; the high bits are write
/// flags (J973_r39_002). Every existing caller zero-extends a `u32` handle there, so none can
/// set one by accident. `BOUNDED`: respect the reader's inbox bound — a resident child parks
/// until the reader drains it (or closes), Sora gets `Errno::ShouldWait`. relibc sets it on
/// pipe, stdout and local-socket writes.
pub const CHANNEL_WRITE_BOUNDED: u64 = 1 << 32;
/// With [`CHANNEL_WRITE_BOUNDED`]: answer `Errno::ShouldWait` instead of parking (O_NONBLOCK).
pub const CHANNEL_WRITE_NONBLOCK: u64 = 1 << 33;

impl ProcessRunFlags {
    /// Admit the child without blocking the caller.
    pub const ASYNC: Self = Self(1 << 0);
    /// Move `arg` (x0) from the caller's handle table into the child.
    pub const TRANSFER_ARG: Self = Self(1 << 1);
    /// Move `arg2` (x1) from the caller's handle table into the child.
    pub const TRANSFER_ARG2: Self = Self(1 << 2);

    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn bits(self) -> u64 {
        self.0
    }

    pub const fn contains(self, needed: Self) -> bool {
        self.0 & needed.0 == needed.0
    }
}

impl core::ops::BitOr for ProcessRunFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_run_flags_are_composable() {
        let flags = ProcessRunFlags::ASYNC | ProcessRunFlags::TRANSFER_ARG;
        assert!(flags.contains(ProcessRunFlags::ASYNC));
        assert!(flags.contains(ProcessRunFlags::TRANSFER_ARG));
        assert!(!flags.contains(ProcessRunFlags::TRANSFER_ARG2));
        assert_eq!(flags.bits(), 0b011);
    }

    #[test]
    fn framebuffer_mapping_policy_is_distinct_from_device_mmio() {
        let framebuffer = VmarFlags::READ | VmarFlags::WRITE | VmarFlags::UNCACHED;
        assert!(framebuffer.contains(VmarFlags::UNCACHED));
        assert!(!framebuffer.contains(VmarFlags::DEVICE));
        assert_ne!(VmarFlags::UNCACHED.0, VmarFlags::DEVICE.0);
    }

    #[test]
    fn tlmm_gpio_irq_carries_pin_and_flags_but_authorizes_by_line() {
        let irq = tlmm_gpio_irq(104, 8);
        assert_eq!(
            decode_tlmm_gpio_irq(irq),
            Some(TlmmGpioIrq { pin: 104, flags: 8 })
        );
        assert_eq!(interrupt_authority_key(irq), tlmm_gpio_irq_window_base(104));

        // Trigger flags ride with the synthetic IRQ for HAL configuration, while authority stays
        // keyed by TLMM pin. A Resource minted for one trigger encoding therefore still covers the
        // same line if a future board legitimately requests another trigger type. — KESTREL
        let falling = tlmm_gpio_irq(104, 2);
        assert_eq!(
            decode_tlmm_gpio_irq(falling),
            Some(TlmmGpioIrq { pin: 104, flags: 2 })
        );
        assert_eq!(
            interrupt_authority_key(falling),
            interrupt_authority_key(irq)
        );
    }

    #[test]
    fn interrupt_complete_occupies_the_designated_syscall_slot() {
        assert_eq!(Syscall::InterruptComplete as usize, 25);
        assert_eq!(Syscall::TimerCreate as usize, 27);
    }

    #[test]
    fn vmar_unmap_keeps_its_reserved_slot() {
        assert_eq!(Syscall::VmarUnmap as usize, 17);
    }

    #[test]
    fn contiguous_dma_vmo_occupies_the_next_syscall_slot() {
        assert_eq!(Syscall::DeviceCtxInfo as usize, 44);
        assert_eq!(Syscall::VmoCreateContiguous as usize, 45);
        assert_eq!(Syscall::VmoCreatePaged as usize, 55);
        // D1: the futex pair had been reserved numbers with no implementation since the ABI was
        // laid out; pinning them here keeps the now-live syscalls where userland expects them.
        assert_eq!(Syscall::FutexWait as usize, 28);
        assert_eq!(Syscall::FutexWake as usize, 29);
    }

    #[test]
    fn process_kill_follows_the_contiguous_dma_vmo() {
        assert_eq!(Syscall::ProcessKill as usize, 46);
    }

    #[test]
    fn device_power_calls_follow_the_kernel_log_calls() {
        assert_eq!(Syscall::DevicePowerUp as usize, 50);
        assert_eq!(Syscall::DevicePowerStatus as usize, 51);
        assert_eq!(Syscall::DeviceResetSet as usize, 52);
        assert_eq!(Syscall::DeviceRegisterWrite as usize, 53);
        assert_eq!(Syscall::DeviceCtxActivate as usize, 54);
        assert_eq!(Errno::TimedOut.status(), -10);
        assert_eq!(Errno::BadState.status(), -11);
    }

    #[test]
    fn device_power_status_is_a_fixed_64_byte_record() {
        assert_eq!(core::mem::size_of::<DevicePowerStatus>(), 64);
        assert_eq!(core::mem::align_of::<DevicePowerStatus>(), 4);
        let flags = [
            DevicePowerStatus::POWERED,
            DevicePowerStatus::REPAIR_DONE,
            DevicePowerStatus::BUS_IDLE,
            DevicePowerStatus::BUS_IDLE_REQUESTED,
            DevicePowerStatus::CLOCK_AT_BOOT_RATE,
            DevicePowerStatus::APERTURE_MINTABLE,
        ];
        let mut seen = 0;
        for flag in flags {
            assert_eq!(flag.count_ones(), 1);
            assert_eq!(seen & flag, 0, "flag bits overlap");
            seen |= flag;
        }
        let status = DevicePowerStatus {
            flags: DevicePowerStatus::POWERED | DevicePowerStatus::REPAIR_DONE,
            ..DevicePowerStatus::default()
        };
        assert!(status.contains(DevicePowerStatus::POWERED));
        assert!(!status.contains(DevicePowerStatus::APERTURE_MINTABLE));
    }

    #[test]
    fn the_kernel_log_calls_follow_process_kill() {
        assert_eq!(Syscall::LogWrite as usize, 47);
        assert_eq!(Syscall::LogRead as usize, 48);
        assert_eq!(Syscall::LogLevel as usize, 49);
        assert_eq!(log_level::EMERG, 0);
        assert_eq!(log_level::NOTICE, 5);
        assert_eq!(log_level::DEBUG, 7);
    }

    #[test]
    fn channel_call_and_reply_keep_their_abi_slots() {
        // AX2: the fast path's register ABI is pinned by number. 56 is the next free slot
        // after the device calls; renumbering either would break every built client at once.
        assert_eq!(Syscall::ChannelCall as usize, 6);
        assert_eq!(Syscall::ChannelReply as usize, 56);
    }

    #[test]
    fn job_set_policy_keeps_the_next_free_slot() {
        // AX4: policy is additive and chain-private. Renumbering it would silently turn an
        // AX4 client's policy call into whatever occupied the slot.
        assert_eq!(Syscall::JobSetPolicy as usize, 57);
    }

    #[test]
    fn thread_calls_take_the_next_free_slots() {
        // SH5: relibc's pthread runtime calls these by number.
        assert_eq!(Syscall::ThreadSpawn as usize, 58);
        assert_eq!(Syscall::ThreadExit as usize, 59);
        assert_eq!(Syscall::ThreadSelf as usize, 60);
    }

    #[test]
    fn fault_handler_takes_the_next_free_slot() {
        // SH6: relibc's signal runtime calls this by number.
        assert_eq!(Syscall::FaultHandlerSet as usize, 61);
        assert_eq!(Syscall::ThreadYield as usize, 62);
        assert_eq!(Syscall::PersonaShimSet as usize, 63);
        assert_eq!(Syscall::PersonaReturn as usize, 64);
        assert_eq!(Syscall::PersonaContext as usize, 65);
        assert_eq!(Syscall::VmarSnapshot as usize, 66);
        assert_eq!(Syscall::RandomRead as usize, 67);
    }
}

/// The most bytes a single `VmoRead` or `VmoWrite` call moves. Callers chunk at this cap;
/// the kernel refuses an over-cap `VmoWrite` with `InvalidArgs` instead of silently
/// truncating it (J601).
pub const VMO_TRANSFER_MAX: usize = 256;

pub type Status = i32;

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Errno {
    Ok = 0,
    InvalidArgs = -1,
    BadHandle = -2,
    WrongType = -3,
    AccessDenied = -4,
    ShouldWait = -5,
    PeerClosed = -6,
    NoMemory = -7,
    NotSupported = -8,
    Internal = -9,
    /// The hardware did not reach the requested state in time (DESIGN/020).
    TimedOut = -10,
    /// The object is not in a state that allows the operation, e.g. minting the registers of a
    /// powered-down device (DESIGN/020).
    BadState = -11,
}

impl Errno {
    pub const fn status(self) -> Status {
        self as Status
    }

    pub const fn is_ok(self) -> bool {
        matches!(self, Self::Ok)
    }
}

/// Page flags for `vmar_map`. Bit-identical to `kumo_hal::PageFlags` (the
/// arch-neutral HAL owns the canonical definition; these constants let
/// userspace programs construct map flags without depending on the HAL).
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VmarFlags(pub u64);

impl VmarFlags {
    pub const READ: Self = Self(1 << 0);
    pub const WRITE: Self = Self(1 << 1);
    pub const EXECUTE: Self = Self(1 << 2);
    /// EL0-accessible page.
    pub const USER: Self = Self(1 << 3);
    /// Map as Device-nGnRnE memory (MMIO registers), not Normal cacheable.
    pub const DEVICE: Self = Self(1 << 4);
    /// Map MMIO-backed memory as Normal-NC. This is for linear framebuffers whose
    /// bytes are memory-like scanout storage, not device registers.
    pub const UNCACHED: Self = Self(1 << 5);

    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn contains(self, needed: Self) -> bool {
        self.0 & needed.0 == needed.0
    }
}

impl core::ops::BitOr for VmarFlags {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}
