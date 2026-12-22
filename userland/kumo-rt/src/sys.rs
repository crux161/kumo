//J976_r43_001
//J974_r41_001
//J975_r42_001
//J981_r48_001
//J984_r51_001

use kumo_abi::{Handle, Rights, Status, Syscall};

/// Execute a raw syscall: `x8` = number, `x0`-`x3` = args, returns `x0`.
///
/// No `nomem`: several syscalls pass buffer pointers the **kernel writes through**
/// (`ChannelRead`, `VmoRead`) or reads from (`DebugWrite`, `ChannelWrite`). The compiler
/// must treat the `svc` as a full memory barrier, or it is entitled to assume a
/// just-zeroed buffer is still zero after the kernel filled it (and, in release builds,
/// to fold the initrd entry walk into "all paths empty").
#[cfg(target_arch = "aarch64")]
fn syscall_raw(num: u64, x0: u64, x1: u64, x2: u64, x3: u64) -> u64 {
    let ret: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") num,
            in("x0") x0,
            in("x1") x1,
            in("x2") x2,
            in("x3") x3,
            lateout("x0") ret,
            // The kernel's syscall path uses NEON (memcpy/memset in VmoWrite, frame
            // zeroing, etc.) and does NOT save/restore the caller's FP/SIMD state across
            // the trap. Without this the compiler may keep a live v-register (e.g. a
            // vectorized buffer copy) across the `svc` and read back garbage. `clobber_abi`
            // marks the C caller-saved set (incl. v0-v7/v16-v31) as clobbered.
            clobber_abi("C"),
            options(nostack),
        );
    }
    ret
}

/// AMD64 KUMO syscall ABI: `rax` = number, arguments in the SysV integer registers,
/// and the primary result returned in `rax`. `int 0x80` enters the ring-3 IDT gate.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn syscall_raw(num: u64, x0: u64, x1: u64, x2: u64, x3: u64) -> u64 {
    let mut ret = num;
    unsafe {
        core::arch::asm!(
            "int 0x80",
            inlateout("rax") ret,
            in("rdi") x0,
            in("rsi") x1,
            in("rdx") x2,
            in("rcx") x3,
            clobber_abi("C"),
            options(nostack),
        );
    }
    ret
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
fn syscall_raw(_num: u64, _x0: u64, _x1: u64, _x2: u64, _x3: u64) -> u64 {
    0
}

/// [`syscall_raw`] with a typed [`Syscall`] number.
#[inline]
fn syscall(num: Syscall, x0: u64, x1: u64, x2: u64, x3: u64) -> u64 {
    syscall_raw(num as u64, x0, x1, x2, x3)
}

/// 6-argument variant: `x8` = number, `x0`-`x5` = args, returns `x0`.
#[cfg(target_arch = "aarch64")]
fn syscall6(num: Syscall, x0: u64, x1: u64, x2: u64, x3: u64, x4: u64, x5: u64) -> u64 {
    let ret: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") num as u64,
            in("x0") x0,
            in("x1") x1,
            in("x2") x2,
            in("x3") x3,
            in("x4") x4,
            in("x5") x5,
            lateout("x0") ret,
            // See `syscall`: the kernel clobbers FP/SIMD across the trap.
            clobber_abi("C"),
            options(nostack),
        );
    }
    ret
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[allow(dead_code)]
fn syscall6(num: Syscall, x0: u64, x1: u64, x2: u64, x3: u64, x4: u64, x5: u64) -> u64 {
    let mut ret = num as u64;
    unsafe {
        core::arch::asm!(
            "int 0x80",
            inlateout("rax") ret,
            in("rdi") x0,
            in("rsi") x1,
            in("rdx") x2,
            in("rcx") x3,
            in("r8") x4,
            in("r9") x5,
            clobber_abi("C"),
            options(nostack),
        );
    }
    ret
}

/// j911 (PLAN/026 U1): the whole AMD64 KUMO syscall frame. `int 0x80` with the number in RAX
/// and x0–x7 in RDI,RSI,RDX,RCX,R8,R9,R10,R11; the kernel returns x0–x5 in RAX,RDX,RCX,R8,R9,R10
/// (`kumo-hal-x86_64::ring3::int80_results`). The arm64 wrappers name x-registers directly; their
/// x86 twins below go through this one function instead.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn syscall_full(num: Syscall, args: [u64; 8]) -> [u64; 6] {
    let (r0, r1, r2, r3, r4, r5): (u64, u64, u64, u64, u64, u64);
    unsafe {
        core::arch::asm!(
            "int 0x80",
            inlateout("rax") num as u64 => r0,
            in("rdi") args[0],
            in("rsi") args[1],
            inlateout("rdx") args[2] => r1,
            inlateout("rcx") args[3] => r2,
            inlateout("r8") args[4] => r3,
            inlateout("r9") args[5] => r4,
            inlateout("r10") args[6] => r5,
            in("r11") args[7],
            clobber_abi("C"),
            options(nostack),
        );
    }
    [r0, r1, r2, r3, r4, r5]
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
fn syscall6(_num: Syscall, _x0: u64, _x1: u64, _x2: u64, _x3: u64, _x4: u64, _x5: u64) -> u64 {
    0
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn debug_write(ptr: *const u8, len: usize) -> u64 {
    syscall(Syscall::DebugWrite, ptr as u64, len as u64, 0, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn debug_write(_ptr: *const u8, _len: usize) -> u64 {
    0
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn channel_create() -> u64 {
    syscall(Syscall::ChannelCreate, 0, 0, 0, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn channel_create() -> u64 {
    u64::MAX
}

/// J947_r13_001 (SH9-c8): fill `buf` (at most [`kumo_abi::sys::RANDOM_READ_MAX`] bytes) from
/// the kernel CSPRNG. `Err` carries the kernel status, [`kumo_abi::Errno::ShouldWait`] when the
/// kernel was never seeded from firmware.
#[cfg(target_arch = "aarch64")]
pub fn random_read(buf: &mut [u8]) -> Result<usize, i32> {
    let status: u64;
    let count: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") Syscall::RandomRead as u64,
            inlateout("x0") buf.as_mut_ptr() as u64 => status,
            inlateout("x1") buf.len() as u64 => count,
            in("x2") 0u64,
            clobber_abi("C"),
            options(nostack),
        );
    }
    if status == 0 {
        Ok(count as usize)
    } else {
        Err(status as u32 as i32)
    }
}

/// Host builds have no kernel generator.
#[cfg(not(target_arch = "aarch64"))]
pub fn random_read(_buf: &mut [u8]) -> Result<usize, i32> {
    Err(kumo_abi::Errno::NotSupported.status())
}

/// Create a channel pair, returning both handles. `pair.0` = first, `pair.1` = second.
#[cfg(target_arch = "aarch64")]
pub fn channel_create_pair() -> (u64, u64) {
    let h0: u64;
    let h1: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") Syscall::ChannelCreate as u64,
            lateout("x0") h0,
            lateout("x1") h1,
            // See `syscall`: the kernel clobbers FP/SIMD across the trap.
            clobber_abi("C"),
            options(nostack),
        );
    }
    (h0, h1)
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn channel_create_pair() -> (u64, u64) {
    let r = syscall_full(Syscall::ChannelCreate, [0; 8]);
    (r[0], r[1])
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn channel_create_pair() -> (u64, u64) {
    (u64::MAX, u64::MAX)
}

/// Mint the translation-unit capability from a Resource; this does not activate paging.
pub fn iommu_from_resource(
    resource: Handle,
    kind: kumo_abi::sys::IoMmuKind,
    base: u64,
    len: u64,
) -> u64 {
    #[cfg(target_os = "none")]
    {
        syscall(
            Syscall::IoMmuFromResource,
            resource.0 as u64,
            kind as u64,
            base,
            len,
        )
    }
    #[cfg(not(target_os = "none"))]
    {
        let _ = (resource, kind, base, len);
        kumo_abi::Errno::NotSupported.status() as u32 as u64
    }
}

pub fn device_ctx_activate(ctx: Handle) -> Status {
    #[cfg(target_os = "none")]
    {
        syscall(Syscall::DeviceCtxActivate, ctx.0 as u64, 0, 0, 0) as Status
    }
    #[cfg(not(target_os = "none"))]
    {
        let _ = ctx;
        kumo_abi::Errno::NotSupported.status()
    }
}
pub fn device_ctx_info(ctx: Handle, info: &mut kumo_abi::sys::DeviceCtxInfo) -> Status {
    #[cfg(target_os = "none")]
    {
        syscall(
            Syscall::DeviceCtxInfo,
            ctx.0 as u64,
            info as *mut _ as u64,
            core::mem::size_of_val(info) as u64,
            0,
        ) as Status
    }
    #[cfg(not(target_os = "none"))]
    {
        let _ = (ctx, info);
        kumo_abi::Errno::NotSupported.status()
    }
}

pub fn device_ctx_create(iommu: Handle, selector: u64) -> u64 {
    #[cfg(target_os = "none")]
    {
        syscall(Syscall::DeviceCtxCreate, iommu.0 as u64, selector, 0, 0)
    }
    #[cfg(not(target_os = "none"))]
    {
        let _ = (iommu, selector);
        kumo_abi::Errno::NotSupported.status() as u32 as u64
    }
}

/// Map exact VMO pages at the supplied IOVA. READ/WRITE are device access rights.
pub fn device_vmar_map(
    ctx: Handle,
    vmo: Handle,
    offset: u64,
    len: u64,
    iova: u64,
    rights: Rights,
) -> Status {
    #[cfg(target_os = "none")]
    {
        syscall6(
            Syscall::DeviceVmarMap,
            ctx.0 as u64,
            vmo.0 as u64,
            offset,
            len,
            iova,
            rights.0 as u64,
        ) as Status
    }
    #[cfg(not(target_os = "none"))]
    {
        let _ = (ctx, vmo, offset, len, iova, rights);
        kumo_abi::Errno::NotSupported.status()
    }
}

pub fn device_vmar_unmap(ctx: Handle, iova: u64, len: u64) -> Status {
    #[cfg(target_os = "none")]
    {
        syscall(Syscall::DeviceVmarUnmap, ctx.0 as u64, iova, len, 0) as Status
    }
    #[cfg(not(target_os = "none"))]
    {
        let _ = (ctx, iova, len);
        kumo_abi::Errno::NotSupported.status()
    }
}

/// Close one process-local handle. A successful close invalidates the handle
/// immediately; closing it again returns `BadHandle`.
#[cfg(any(
    all(target_arch = "aarch64", target_os = "none"),
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn handle_close(handle: Handle) -> Status {
    syscall(Syscall::HandleClose, handle.0 as u64, 0, 0, 0) as Status
}

#[cfg(not(any(
    all(target_arch = "aarch64", target_os = "none"),
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn handle_close(_handle: Handle) -> Status {
    kumo_abi::Errno::NotSupported.status()
}

/// Turn a handle-returning syscall's raw `u64` result into a handle. Failure comes back as
/// a negative `Errno` widened to `u64` (`AccessDenied` is `0xffff_fffc`), never as
/// `u64::MAX`, so every value above `i32::MAX` is a status, not a handle; handle tables are
/// small and never number that high. `0` is `INVALID_HANDLE`. J601: the D0 probes compared
/// only against `0`/`u64::MAX`, so a refused mint reached `VmarMap` as a bogus handle and the
/// log said only "mapping failed". — TIMBERDOODLE
pub const fn syscall_handle(raw: u64) -> Option<Handle> {
    if raw != 0 && raw <= i32::MAX as u64 {
        Some(Handle(raw as u32))
    } else {
        None
    }
}

/// Duplicate a handle with a subset of its original rights.
/// The new handle shares the same kernel object.
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn handle_duplicate(handle: Handle, rights: Rights) -> u64 {
    syscall(
        Syscall::HandleDuplicate,
        handle.0 as u64,
        rights.0 as u64,
        0,
        0,
    )
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn handle_duplicate(_handle: Handle, _rights: Rights) -> u64 {
    0
}

/// Write a message with an optional handle transfer. Pass `handle` = Handle(0) for
/// no transfer; any non-zero handle is removed from the sender's table and arrives
/// at the receiver.
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn channel_write_with_handle(
    channel: Handle,
    ptr: *const u8,
    len: usize,
    handle: Handle,
) -> Status {
    syscall(
        Syscall::ChannelWrite,
        channel.0 as u64,
        ptr as u64,
        len as u64,
        handle.0 as u64,
    ) as Status
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn channel_write_with_handle(
    _channel: Handle,
    _ptr: *const u8,
    _len: usize,
    _handle: Handle,
) -> Status {
    kumo_abi::Errno::NotSupported.status()
}

/// Sleep until woken, but only if `*addr` still equals `expected`.
///
/// Returns `Ok` when a [`futex_wake`] released this thread, and `ShouldWait` when the word had
/// already changed and no sleep happened. Callers must treat a return as a *hint* and re-check
/// their own condition — a futex remembers nothing, so the loop is the contract:
///
/// ```ignore
/// while state.load(Acquire) != WANTED {
///     futex_wait(state.as_ptr(), OBSERVED);
/// }
/// ```
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn futex_wait(addr: *const u32, expected: u32) -> Status {
    syscall(Syscall::FutexWait, addr as u64, u64::from(expected), 0, 0) as Status
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn futex_wait(_addr: *const u32, _expected: u32) -> Status {
    kumo_abi::Errno::NotSupported.status()
}

/// Wake up to `count` threads parked on `addr`. Returns how many were woken — waking none is
/// normal, not an error: it means nobody had arrived yet, and that waiter will find the updated
/// word instead of sleeping.
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn futex_wake(addr: *const u32, count: u32) -> u64 {
    syscall(Syscall::FutexWake, addr as u64, u64::from(count), 0, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn futex_wake(_addr: *const u32, _count: u32) -> u64 {
    0
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn channel_read(channel: Handle, buf: *mut u8, cap: usize) -> u64 {
    syscall(
        Syscall::ChannelRead,
        channel.0 as u64,
        buf as u64,
        cap as u64,
        0,
    )
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn channel_read(_channel: Handle, _buf: *mut u8, _cap: usize) -> u64 {
    0
}

/// Read from a channel, returning both the byte count and an attached handle.
/// When the peer called `channel_write_with_handle`, the handle travels with
/// the message and is returned here in the second element of the tuple.
#[cfg(target_arch = "aarch64")]
pub fn channel_read_with_handle(channel: Handle, buf: *mut u8, cap: usize) -> (usize, u64) {
    let ret: u64;
    let handle: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") Syscall::ChannelRead as u64,
            in("x0") channel.0 as u64,
            in("x1") buf as u64,
            in("x2") cap as u64,
            // j884: x3 carries CHANNEL_READ_NONBLOCK since j871. Left unset, whatever the
            // register held could make this blocking read answer ShouldWait (drv-gpu's
            // session loop took that for the end of session 1 under gpu-client). — TEAL
            in("x3") 0u64,
            lateout("x0") ret,
            lateout("x1") handle,
            clobber_abi("C"),
            options(nostack),
        );
    }
    (ret as usize, handle)
}

/// Non-blocking [`channel_read_with_handle`]: `None` when the inbox is empty
/// (`CHANNEL_READ_NONBLOCK` answers `Errno::ShouldWait` instead of parking). Other errors
/// come back as `Some((status as u32 as usize, _))`, larger than any buffer; callers check
/// the length against their capacity.
#[cfg(target_arch = "aarch64")]
pub fn channel_try_read_with_handle(
    channel: Handle,
    buf: *mut u8,
    cap: usize,
) -> Option<(usize, u64)> {
    let ret: u64;
    let handle: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") Syscall::ChannelRead as u64,
            in("x0") channel.0 as u64,
            in("x1") buf as u64,
            in("x2") cap as u64,
            in("x3") kumo_abi::sys::CHANNEL_READ_NONBLOCK,
            lateout("x0") ret,
            lateout("x1") handle,
            clobber_abi("C"),
            options(nostack),
        );
    }
    if ret == kumo_abi::Errno::ShouldWait.status() as u32 as u64 {
        return None;
    }
    Some((ret as usize, handle))
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn channel_try_read_with_handle(
    channel: Handle,
    buf: *mut u8,
    cap: usize,
) -> Option<(usize, u64)> {
    let r = syscall_full(
        Syscall::ChannelRead,
        [
            channel.0 as u64,
            buf as u64,
            cap as u64,
            kumo_abi::sys::CHANNEL_READ_NONBLOCK,
            0,
            0,
            0,
            0,
        ],
    );
    if r[0] == kumo_abi::Errno::ShouldWait.status() as u32 as u64 {
        return None;
    }
    Some((r[0] as usize, r[1]))
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn channel_read_with_handle(channel: Handle, buf: *mut u8, cap: usize) -> (usize, u64) {
    // j913: x3 (RCX) is CHANNEL_READ_NONBLOCK's slot. This twin used to leave RCX unset — the
    // j884 bug the arm64 wrapper had already paid — so a blocking read could answer ShouldWait
    // (-5) and drv-blk sliced its buffer to 0xffff_fffb. Pass 0 explicitly, as arm64 does.
    let r = syscall_full(
        Syscall::ChannelRead,
        [channel.0 as u64, buf as u64, cap as u64, 0, 0, 0, 0, 0],
    );
    (r[0] as usize, r[1])
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn channel_read_with_handle(_channel: Handle, _buf: *mut u8, _cap: usize) -> (usize, u64) {
    (0, 0)
}

/// The call-aware read for AX2 servers: [`channel_read`] plus the four register words a
/// `ChannelCall` (syscall 6) delivers.
///
/// Returns `(x0, x1, [x2, x3, x4, x5])`: the byte count (the same value
/// [`channel_read`] returns; `0` means an empty, peer-closed channel in the AX0/AX2
/// protocols), the attached handle or `0`, and the payload words. For a call of at most
/// [`kumo_abi::MAX_CALL_BYTES`] bytes the kernel also copies the payload into `buf` when it
/// is non-empty, so a legacy reader can ignore the words and read bytes; a call-aware
/// server reads the words and may cross-check them against the copy. Bytes past the
/// returned count are undefined and must not be decoded.
///
/// On x86_64 the AX2 register path is not routed, so this returns `NotSupported` in x0 with
/// no words; the aarch64 acceptance path is the only caller.
#[cfg(target_arch = "aarch64")]
pub fn channel_read_call(handle: Handle, buf: &mut [u8]) -> (i64, usize, [u64; 4]) {
    let count: u64;
    let attached: u64;
    let (w0, w1, w2, w3): (u64, u64, u64, u64);
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") Syscall::ChannelRead as u64,
            inlateout("x0") handle.0 as u64 => count,
            inlateout("x1") buf.as_mut_ptr() as u64 => attached,
            inlateout("x2") buf.len() as u64 => w0,
            inlateout("x3") 0u64 => w1,
            inlateout("x4") 0u64 => w2,
            inlateout("x5") 0u64 => w3,
            clobber_abi("C"),
            options(nostack),
        );
    }
    (count as i64, attached as usize, [w0, w1, w2, w3])
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn channel_read_call(handle: Handle, buf: &mut [u8]) -> (i64, usize, [u64; 4]) {
    let r = syscall_full(
        Syscall::ChannelRead,
        [
            handle.0 as u64,
            buf.as_mut_ptr() as u64,
            buf.len() as u64,
            0,
            0,
            0,
            0,
            0,
        ],
    );
    (r[0] as i64, r[1] as usize, [r[2], r[3], r[4], r[5]])
}

/// The x86_64 backend does not implement the AX2 register fast path yet; there is no call
/// frame to return, so the read is refused up front with `NotSupported` in x0.
#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn channel_read_call(_handle: Handle, _buf: &mut [u8]) -> (i64, usize, [u64; 4]) {
    (i64::from(kumo_abi::Errno::NotSupported.status()), 0, [0; 4])
}

pub const STARTUP_TAG_STDIN: u8 = b'i';
pub const STARTUP_TAG_STDOUT: u8 = b'o';
pub const STARTUP_TAG_STDERR: u8 = b'e';
pub const STARTUP_TAG_ARGV: u8 = b'a';
pub const STARTUP_TAG_CAP0: u8 = b'c';
/// j508: a client channel to a filesystem server speaking `kumo-vfs`. A program that
/// receives one can name files; a program that does not cannot, whatever it asks for.
pub const STARTUP_TAG_FS: u8 = b'f';
/// j924 (SH7-f): the session-control channel of a mount-scoped filesystem server, beside a
/// `STARTUP_TAG_FS` session on it. Its holder opens further sessions on the same volume
/// (`[kumo_vfs::SESSION_GRANT][access]` + the server end of a fresh channel), one per process
/// it starts. Only the `linux` launch over the RAM FAT image sends one.
pub const STARTUP_TAG_FS_MOUNT: u8 = b'm';
/// A client channel to the process's terminal line-discipline service. This is
/// separate from stdin/stdout data channels so control RPC replies cannot be
/// mistaken for stream bytes.
pub const STARTUP_TAG_TTY: u8 = b't';
/// J815: a session channel to netstack (DESIGN/026). Only a launcher that grants network access
/// sends one; a program without it cannot address the network at all.
pub const STARTUP_TAG_NET: u8 = b'n';

/// SH2: a read-only env VMO in the argv wire format (`[count u32][K=V\0 ...]`,
/// `kumo_abi::pack_argv`). Only a launcher word that grants an environment sends one;
/// without it the program's environment is empty, never ambient.
pub const STARTUP_TAG_ENV: u8 = b'v';
/// SH6-b / PLAN/028 NS3: the child's end of its per-process signal channel (PROPOSAL/004).
/// Asynchronous signals (`[b'S', sig, group]`) travel down it and caught/ignored masks
/// (`[b'M', caught_le64, ignored_le64]`) travel up it. — PEREGRINE
pub const STARTUP_TAG_SIGNAL: u8 = b's';
/// J972_r38_002 (PLAN/028 NS4): optional read-only `kumo-vfs` session and read-only mount-control
/// channel backing `/initrd/bin` (unprivileged userland executables only; never `etc/shadow` or
/// system drivers), so shells running over a persistent RedoxFS root still find initrd `bin/`
/// tools on `PATH`. — PEREGRINE
pub const STARTUP_TAG_BIN_FS: u8 = b'b';
pub const STARTUP_TAG_BIN_FS_MOUNT: u8 = b'B';
/// J981_r48_001: optional `kumo-vfs` session on the removable volume Sora mounted at
/// `/media/<label>`, sent as `[b'M'][label]` with the session, and its mount-control channel
/// (`'N'`, read-write grants only). libc routes `/media/<label>/...` to it; a bare program has
/// no VFS client, so `startup` closes both without counting them as rejected. — TEAL
pub const STARTUP_TAG_MEDIA_FS: u8 = b'M';
pub const STARTUP_TAG_MEDIA_FS_MOUNT: u8 = b'N';
/// The longest media label (Sora's `MEDIA_NAME_MAX`).
pub const STARTUP_MEDIA_LABEL_MAX: usize = 32;
/// J986_r53_001 (PLAN/032 Q3, D4 a): the client end of an admin login's kernel-log channel.
/// Sora sends it only to the login shell of an admin (root, or a `wheel` member); libc hands
/// every child a duplicate, as it does the tty, so the shell's commands can read the log and
/// nobody else's can. The channel dies with the shell's session.
///
/// A reader writes `[KLOG_OP_READ]` with the client end of a fresh reply channel. Sora answers
/// on it once, `[status][len u32 le]` with a read-only VMO holding `len` bytes of the log,
/// oldest first (`KLOG_STATUS_OK`), or the status alone, then closes it. A bare program has no
/// reader, so `startup` closes the handle quietly. — TEAL
pub const STARTUP_TAG_KLOG: u8 = b'k';
pub const KLOG_OP_READ: u8 = b'R';
pub const KLOG_STATUS_OK: u8 = 0;
pub const KLOG_STATUS_UNAVAILABLE: u8 = 1;
/// The reply's fixed bytes: status, then the snapshot's length.
pub const KLOG_REPLY_LEN: usize = 5;
/// The most a snapshot holds: the kernel's log ring (`kmsg::RING_BYTES`).
pub const KLOG_SNAPSHOT_MAX: usize = 64 * 1024;
pub use crate::process::STARTUP_TAG_PROC;

/// Explicit capabilities supplied to a newly started program. Each present field came
/// from one transferred handle on the bootstrap channel; absent fields grant no authority.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Startup {
    pub stdin: Option<Handle>,
    pub stdout: Option<Handle>,
    pub stderr: Option<Handle>,
    pub argv: Option<Handle>,
    pub cap0: Option<Handle>,
    pub fs: Option<Handle>,
    pub fs_mount: Option<Handle>,
    pub tty: Option<Handle>,
    pub net: Option<Handle>,
    pub env: Option<Handle>,
    /// Initial signal bits from the last valid process record. Since NR1c (J976_r43_001)
    /// startup also commits them to the process signal state (initial and gating mask,
    /// SIG_IGN dispositions). No delivery engine is implied for bare programs.
    pub process_signals: Option<crate::process::InitialSignals>,
    /// Unsupported multibyte messages or unreadable/invalid process records consumed.
    pub rejected: usize,
    /// Intake ended on a negative transport result; other errors may collapse to EOF.
    pub read_failed: bool,
}

impl Startup {
    /// Install one tagged startup handle. The last value for a known tag wins; the
    /// returned handle is no longer part of the startup set and must be closed.
    fn install(&mut self, tag: u8, handle: Handle) -> Option<Handle> {
        let slot = match tag {
            STARTUP_TAG_STDIN => &mut self.stdin,
            STARTUP_TAG_STDOUT => &mut self.stdout,
            STARTUP_TAG_STDERR => &mut self.stderr,
            STARTUP_TAG_ARGV => &mut self.argv,
            STARTUP_TAG_CAP0 => &mut self.cap0,
            STARTUP_TAG_FS => &mut self.fs,
            STARTUP_TAG_FS_MOUNT => &mut self.fs_mount,
            STARTUP_TAG_TTY => &mut self.tty,
            STARTUP_TAG_NET => &mut self.net,
            STARTUP_TAG_ENV => &mut self.env,
            _ => return Some(handle),
        };
        slot.replace(handle)
    }
}

/// Drain a finite startup message and return its explicit capabilities. The sender
/// must close its endpoint after queueing the set; empty + peer-closed then returns
/// zero, so this loop terminates instead of parking. Unknown/duplicate handles are
/// closed rather than becoming ambient authority.
pub fn startup(bootstrap: Handle) -> Startup {
    let mut startup = Startup::default();
    // FD/alias startup messages have four bytes. ChannelRead consumes/truncates to
    // capacity; one byte could mistake a malformed multibyte tag for a simple grant.
    let mut tag = [0u8; 8];
    #[cfg(not(target_os = "kumo"))]
    let mut descriptors = crate::descriptor::StartupDescriptors::default();
    loop {
        let (n, raw_handle) = channel_read_with_handle(bootstrap, tag.as_mut_ptr(), tag.len());
        if n == 0 || (n as i64) < 0 {
            if n == 0 && raw_handle != 0 {
                // A zero-byte message may still transfer a capability. It is not EOF.
                startup.rejected += 1;
                let _ = handle_close(Handle(raw_handle as u32));
                continue;
            }
            startup.read_failed = (n as i64) < 0;
            // A failed/EOF read transfers no handle. Close the bootstrap below;
            // dropping its queue releases grants that were never received.
            break;
        }
        // J980_r45_002 (NR1d): a parent's descriptor records are four bytes, and a null device
        // or an alias carries no handle. A bare program seats them as its descriptors.
        #[cfg(not(target_os = "kumo"))]
        if n == 4 {
            let (taken, spare) =
                descriptors.record([tag[0], tag[1], tag[2], tag[3]], raw_handle as u32);
            if taken {
                if let Some(spare) = spare {
                    let _ = handle_close(spare);
                }
                continue;
            }
        }
        if raw_handle == 0 {
            continue;
        }
        // J981_r48_001: the `/media` view is libc's; a bare program declines it quietly.
        if tag[0] == STARTUP_TAG_MEDIA_FS {
            let _ = handle_close(Handle(raw_handle as u32));
            continue;
        }
        if n != 1 {
            startup.rejected += 1;
            let _ = handle_close(Handle(raw_handle as u32));
            continue;
        }
        if tag[0] == STARTUP_TAG_PROC {
            match crate::process::take_startup_record(Handle(raw_handle as u32)) {
                Ok(signals) => startup.process_signals = Some(signals),
                Err(_) => startup.rejected += 1,
            }
            continue;
        }
        #[cfg(not(target_os = "kumo"))]
        if tag[0] == crate::descriptor::STARTUP_TAG_REDIRECT {
            if let Some(spare) = descriptors.redirect(Handle(raw_handle as u32)) {
                let _ = handle_close(spare);
            }
            continue;
        }
        if let Some(unused) = startup.install(tag[0], Handle(raw_handle as u32)) {
            let _ = handle_close(unused);
        }
    }
    let _ = handle_close(bootstrap);
    #[cfg(not(target_os = "kumo"))]
    {
        startup.rejected += descriptors.apply();
    }
    // J976_r43_001: the last valid record's signal metadata becomes this process's
    // initial signal state, as libc's startup does.
    if let Some(signals) = startup.process_signals {
        crate::process::commit_startup_signals(signals);
    }
    // Explicit process-record cwd wins; bare programs without one start at the
    // namespace root. Environment/argv decoding and signal delivery remain adapters.
    let _ = crate::process::seed_working_directory_state(b"/");
    crate::process::id();
    startup
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn channel_write(channel: Handle, ptr: *const u8, len: usize) -> Status {
    syscall(
        Syscall::ChannelWrite,
        channel.0 as u64,
        ptr as u64,
        len as u64,
        0,
    ) as Status
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn channel_write(_channel: Handle, _ptr: *const u8, _len: usize) -> Status {
    kumo_abi::Errno::NotSupported.status()
}

/// Write one message unless the reader's inbox is full, which answers `Errno::ShouldWait`: the
/// kernel's pipe bound (`CHANNEL_WRITE_BOUNDED`), without parking.
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn channel_try_write(channel: Handle, bytes: &[u8]) -> Status {
    syscall(
        Syscall::ChannelWrite,
        channel.0 as u64,
        bytes.as_ptr() as u64,
        bytes.len() as u64,
        kumo_abi::sys::CHANNEL_WRITE_BOUNDED | kumo_abi::sys::CHANNEL_WRITE_NONBLOCK,
    ) as Status
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn channel_try_write(_channel: Handle, _bytes: &[u8]) -> Status {
    kumo_abi::Errno::NotSupported.status()
}

/// Call a server over `handle` with up to [`kumo_abi::MAX_CALL_BYTES`] payload bytes and block
/// until it replies or `deadline_ns` (absolute monotonic nanoseconds; `0` = no deadline)
/// passes (AX2).
///
/// The payload travels in registers (`x2..=x5`, little-endian, zero-padded): no buffer is
/// shared and no kernel copy happens. Returns `(status, reply_len, reply_words)`, where
/// `status` is the syscall result (`0` = `Ok`, a negative `Errno` otherwise), `reply_len` is
/// how many bytes the server's [`channel_reply`] carried (`0..=32`), and `reply_words` holds
/// them little-endian in `x2..=x5`. Only the first `reply_len` reply bytes are meaningful;
/// ignore the rest rather than decoding them.
///
/// A payload longer than 32 bytes is refused locally with `InvalidArgs`, without issuing the
/// syscall, matching an oversized [`channel_write`].
#[cfg(target_arch = "aarch64")]
pub fn channel_call(handle: Handle, deadline_ns: u64, payload: &[u8]) -> (i64, usize, [u64; 4]) {
    let Some(words) = kumo_abi::pack_call_payload(payload) else {
        return (i64::from(kumo_abi::Errno::InvalidArgs.status()), 0, [0; 4]);
    };
    let status: u64;
    let reply_len: u64;
    let (w0, w1, w2, w3): (u64, u64, u64, u64);
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") Syscall::ChannelCall as u64,
            inlateout("x0") handle.0 as u64 => status,
            inlateout("x1") deadline_ns => reply_len,
            inlateout("x2") words[0] => w0,
            inlateout("x3") words[1] => w1,
            inlateout("x4") words[2] => w2,
            inlateout("x5") words[3] => w3,
            in("x6") payload.len() as u64,
            in("x7") 0u64,
            clobber_abi("C"),
            options(nostack),
        );
    }
    (status as i64, reply_len as usize, [w0, w1, w2, w3])
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn channel_call(handle: Handle, deadline_ns: u64, payload: &[u8]) -> (i64, usize, [u64; 4]) {
    let Some(words) = kumo_abi::pack_call_payload(payload) else {
        return (i64::from(kumo_abi::Errno::InvalidArgs.status()), 0, [0; 4]);
    };
    let r = syscall_full(
        Syscall::ChannelCall,
        [
            handle.0 as u64,
            deadline_ns,
            words[0],
            words[1],
            words[2],
            words[3],
            payload.len() as u64,
            0,
        ],
    );
    (r[0] as i64, r[1] as usize, [r[2], r[3], r[4], r[5]])
}

/// The x86_64 backend does not implement the AX2 register fast path yet, so a call is refused
/// up front instead of entering a syscall the kernel does not route.
#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn channel_call(_handle: Handle, _deadline_ns: u64, _payload: &[u8]) -> (i64, usize, [u64; 4]) {
    (i64::from(kumo_abi::Errno::NotSupported.status()), 0, [0; 4])
}

/// Answer the most recent [`Syscall::ChannelCall`] delivered to this thread with up to
/// [`kumo_abi::MAX_CALL_BYTES`] reply bytes packed little-endian in `words`; only the first
/// `len` bytes are meaningful.
///
/// Returns `0` when the parked caller receives the reply, or `BadState` when it is no longer
/// parked (it timed out or died; the reply is discarded). A reply longer than 32 bytes is
/// refused locally with `InvalidArgs`, never truncated.
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn channel_reply(len: usize, words: [u64; 4]) -> i64 {
    if len > kumo_abi::MAX_CALL_BYTES {
        return i64::from(kumo_abi::Errno::InvalidArgs.status());
    }
    syscall6(
        Syscall::ChannelReply,
        len as u64,
        words[0],
        words[1],
        words[2],
        words[3],
        0,
    ) as i64
}

/// The x86_64 backend does not implement the AX2 register fast path yet, so a reply is refused
/// up front with `NotSupported`; no call can be parked for it to answer.
#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn channel_reply(_len: usize, _words: [u64; 4]) -> i64 {
    i64::from(kumo_abi::Errno::NotSupported.status())
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn vmo_write(vmo: Handle, offset: u64, buf: *const u8, len: usize) -> u64 {
    syscall(
        Syscall::VmoWrite,
        vmo.0 as u64,
        offset,
        buf as u64,
        len as u64,
    )
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn vmo_write(_vmo: Handle, _offset: u64, _buf: *const u8, _len: usize) -> u64 {
    0
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn vmo_create(size: u64) -> u64 {
    syscall(Syscall::VmoCreate, size, 0, 0, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn vmo_create(_size: u64) -> u64 {
    u64::MAX
}

/// Create one shareable DMA VMO backed by independent pages. `pages` must have exactly
/// one entry per rounded-up 4 KiB page; it receives physical addresses only on success.
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn vmo_create_paged(size: u64, pages: &mut [u64]) -> u64 {
    syscall(
        Syscall::VmoCreatePaged,
        size,
        pages.as_mut_ptr() as u64,
        pages.len() as u64,
        0,
    )
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn vmo_create_paged(_size: u64, _pages: &mut [u64]) -> u64 {
    u64::MAX
}

/// Allocate a physically-contiguous, zeroed DMA VMO of `size` bytes (page-rounded) and
/// return `(handle, phys_base)`. The handle maps like an ordinary VMO — pass
/// `VmarFlags::UNCACHED` for a Normal-NC (coherency-free) DMA mapping — while `phys_base` is
/// the device-visible address to program into a DMA engine. On failure `handle == u64::MAX`
/// and `phys_base == 0`. Mirrors `channel_read_with_handle`'s two-register return.
#[cfg(target_arch = "aarch64")]
pub fn vmo_create_contiguous(size: u64) -> (u64, u64) {
    let handle: u64;
    let phys: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") Syscall::VmoCreateContiguous as u64,
            in("x0") size,
            lateout("x0") handle,
            lateout("x1") phys,
            clobber_abi("C"),
            options(nostack),
        );
    }
    (handle, phys)
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn vmo_create_contiguous(size: u64) -> (u64, u64) {
    let mut handle = Syscall::VmoCreateContiguous as u64;
    let mut phys: u64 = 0;
    unsafe {
        core::arch::asm!(
            "int 0x80",
            inlateout("rax") handle,
            in("rdi") size,
            inlateout("rdx") phys,
            clobber_abi("C"),
            options(nostack),
        );
    }
    (handle, phys)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn vmo_create_contiguous(_size: u64) -> (u64, u64) {
    (u64::MAX, 0)
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn vmo_read(vmo: Handle, offset: u64, buf: *mut u8, len: usize) -> u64 {
    syscall(
        Syscall::VmoRead,
        vmo.0 as u64,
        offset,
        buf as u64,
        len as u64,
    )
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn vmo_read(_vmo: Handle, _offset: u64, _buf: *mut u8, _len: usize) -> u64 {
    0
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn vmar_snapshot(child: Handle) -> u64 {
    syscall(Syscall::VmarSnapshot, child.0 as u64, 0, 0, 0)
}

/// j924: [`vmar_snapshot`] limited to the mappings wholly inside `[base, base + len)`.
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn vmar_snapshot_range(child: Handle, base: u64, len: u64) -> u64 {
    syscall(Syscall::VmarSnapshot, child.0 as u64, base, len, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn vmar_snapshot_range(_child: Handle, _base: u64, _len: u64) -> u64 {
    u64::MAX
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn vmar_snapshot(_child: Handle) -> u64 {
    u64::MAX
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn process_create(vmar_base: u64, vmar_size: u64) -> u64 {
    syscall(Syscall::ProcessCreate, vmar_base, vmar_size, 0, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn process_create(_vmar_base: u64, _vmar_size: u64) -> u64 {
    u64::MAX
}

/// Map a VMO into a process's address space (syscall `VmarMap`).
/// `flags` are [`kumo_abi::VmarFlags`] bits OR'd together.
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn vmar_map(
    process: Handle,
    vmo: Handle,
    vmo_offset: u64,
    virt: u64,
    len: u64,
    flags: u64,
) -> u64 {
    syscall6(
        Syscall::VmarMap,
        process.0 as u64,
        vmo.0 as u64,
        vmo_offset,
        virt,
        len,
        flags,
    )
}

/// Map `vmo` into this process at an address the **kernel** chooses. Returns `(status, addr)`.
///
/// Userland cannot pick a base safely: a child's VMAR is 512 MiB from 0 already carrying its image,
/// its stacks and any device mappings, while Sora's is 2 GiB from a different base — no constant is
/// correct in both. The kernel knows every existing mapping, so it places this and reports where.
/// Address 0 is the "you choose" sentinel precisely because the first page is never handed out.
#[cfg(target_arch = "aarch64")]
pub fn vmar_map_anywhere(vmo: Handle, len: u64, flags: u64) -> (u64, u64) {
    let status: u64;
    let addr: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") Syscall::VmarMap as u64,
            in("x0") 0u64,           // process: self
            in("x1") vmo.0 as u64,
            in("x2") 0u64,           // vmo_offset
            in("x3") 0u64,           // virt: 0 asks the kernel to place it
            in("x4") len,
            in("x5") flags,
            lateout("x0") status,
            lateout("x1") addr,
            clobber_abi("C"),
            options(nostack),
        );
    }
    (status, addr)
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn vmar_map_anywhere(vmo: Handle, len: u64, flags: u64) -> (u64, u64) {
    // process: self, vmo_offset 0, virt 0 asks the kernel to place it.
    let r = syscall_full(Syscall::VmarMap, [0, vmo.0 as u64, 0, 0, len, flags, 0, 0]);
    (r[0], r[1])
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn vmar_map_anywhere(_vmo: Handle, _len: u64, _flags: u64) -> (u64, u64) {
    (u64::MAX, 0)
}

/// [`vmar_map_anywhere`] of `len` bytes of `vmo` from page-aligned `vmo_offset` (SH7-d3a): a
/// server maps just the window of a client's VMO that one request names.
#[cfg(target_arch = "aarch64")]
pub fn vmar_map_anywhere_at(vmo: Handle, vmo_offset: u64, len: u64, flags: u64) -> (u64, u64) {
    let status: u64;
    let addr: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") Syscall::VmarMap as u64,
            in("x0") 0u64,           // process: self
            in("x1") vmo.0 as u64,
            in("x2") vmo_offset,
            in("x3") 0u64,           // virt: 0 asks the kernel to place it
            in("x4") len,
            in("x5") flags,
            lateout("x0") status,
            lateout("x1") addr,
            clobber_abi("C"),
            options(nostack),
        );
    }
    (status, addr)
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn vmar_map_anywhere_at(vmo: Handle, vmo_offset: u64, len: u64, flags: u64) -> (u64, u64) {
    // process: self, virt 0 asks the kernel to place it.
    let r = syscall_full(
        Syscall::VmarMap,
        [0, vmo.0 as u64, vmo_offset, 0, len, flags, 0, 0],
    );
    (r[0], r[1])
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn vmar_map_anywhere_at(_vmo: Handle, _vmo_offset: u64, _len: u64, _flags: u64) -> (u64, u64) {
    (u64::MAX, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn vmar_map(
    _process: Handle,
    _vmo: Handle,
    _vmo_offset: u64,
    _virt: u64,
    _len: u64,
    _flags: u64,
) -> u64 {
    u64::MAX
}

/// Remove an exact mapping from this process's address space (syscall `VmarUnmap`).
/// The range must match one recorded mapping exactly; returns 0 on success. (J660)
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn vmar_unmap(virt: u64, len: u64) -> u64 {
    syscall(Syscall::VmarUnmap, 0, virt, len, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn vmar_unmap(_virt: u64, _len: u64) -> u64 {
    u64::MAX
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn thread_create(process: Handle) -> u64 {
    syscall(Syscall::ThreadCreate, process.0 as u64, 0, 0, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn thread_create(_process: Handle) -> u64 {
    u64::MAX
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn thread_start(thread: Handle, entry: u64, sp: u64, arg: u64) -> u64 {
    syscall(Syscall::ThreadStart, thread.0 as u64, entry, sp, arg)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn thread_start(_thread: Handle, _entry: u64, _sp: u64, _arg: u64) -> u64 {
    u64::MAX
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn address_space_create(process: Handle, stack_virt: u64, stack_size: u64) -> u64 {
    syscall(
        Syscall::AddressSpaceCreate,
        process.0 as u64,
        stack_virt,
        stack_size,
        0,
    )
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn address_space_create(_process: Handle, _stack_virt: u64, _stack_size: u64) -> u64 {
    u64::MAX
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn process_run(process: Handle, entry: u64, sp: u64, arg: u64, arg2: u64, flags: u64) -> u64 {
    syscall6(
        Syscall::ProcessRun,
        process.0 as u64,
        entry,
        sp,
        arg,
        arg2,
        flags,
    )
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn process_run(
    _process: Handle,
    _entry: u64,
    _sp: u64,
    _arg: u64,
    _arg2: u64,
    _flags: u64,
) -> u64 {
    u64::MAX
}

/// Keep a diagnostic in the kernel log at `level` (`kumo_abi::sys::log_level`), J559. The console
/// shows it only while its level allows; `dmesg` always can. `debug_write` stays the call for
/// terminal output. Returns the bytes kept (at most 256 a call), or `u64::MAX`.
pub fn log_write(level: u8, bytes: &[u8]) -> u64 {
    let len = bytes.len().min(256);
    syscall(
        Syscall::LogWrite,
        u64::from(level),
        bytes.as_ptr() as u64,
        len as u64,
        0,
    )
}

/// Read the kernel log from byte `offset` into `buf`, holding `resource` with `MANAGE` (J559).
/// Returns the bytes copied (`u64::MAX` when refused) and the offset to read from next.
#[cfg(target_arch = "aarch64")]
pub fn log_read(resource: Handle, offset: u64, buf: &mut [u8]) -> (u64, u64) {
    let copied: u64;
    let next: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") Syscall::LogRead as u64,
            inlateout("x0") resource.0 as u64 => copied,
            inlateout("x1") offset => next,
            in("x2") buf.as_mut_ptr() as u64,
            in("x3") buf.len() as u64,
            clobber_abi("C"),
            options(nostack),
        );
    }
    (copied, next)
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn log_read(resource: Handle, offset: u64, buf: &mut [u8]) -> (u64, u64) {
    let r = syscall_full(
        Syscall::LogRead,
        [
            resource.0 as u64,
            offset,
            buf.as_mut_ptr() as u64,
            buf.len() as u64,
            0,
            0,
            0,
            0,
        ],
    );
    (r[0], r[1])
}

/// Without a second return register here, the next offset is assumed to follow on directly; a
/// ring that wrapped past `offset` is read again from its oldest line instead of skipped to.
#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn log_read(resource: Handle, offset: u64, buf: &mut [u8]) -> (u64, u64) {
    let copied = syscall(
        Syscall::LogRead,
        resource.0 as u64,
        offset,
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
    );
    let next = if copied == u64::MAX {
        offset
    } else {
        offset + copied
    };
    (copied, next)
}

/// Set the console log level (0-7), or with `kumo_abi::sys::LOG_LEVEL_QUERY` only report it.
/// Returns the previous level, or `u64::MAX` when refused. Needs `resource` with `MANAGE`.
pub fn log_level(resource: Handle, level: u64) -> u64 {
    syscall(Syscall::LogLevel, resource.0 as u64, level, 0, 0)
}

/// J984_r51_001: set or report serial's own level (`kumo_abi::sys::LOG_SINK_SERIAL`); `level`
/// may be `LOG_LEVEL_QUERY` or `LOG_LEVEL_FOLLOW`. The reply is the previous level, with
/// `LOG_LEVEL_FOLLOWS` set while serial followed the console, or `u64::MAX` when refused.
pub fn log_serial_level(resource: Handle, level: u64) -> u64 {
    syscall(
        Syscall::LogLevel,
        resource.0 as u64,
        level,
        kumo_abi::sys::LOG_SINK_SERIAL,
        0,
    )
}

/// J984_r51_001: how many log pieces the console and serial have echoed since boot, or `None`
/// when refused.
#[cfg(target_arch = "aarch64")]
pub fn log_echoes(resource: Handle) -> Option<(u64, u64)> {
    let console: u64;
    let serial: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") Syscall::LogLevel as u64,
            inlateout("x0") resource.0 as u64 => console,
            inlateout("x1") kumo_abi::sys::LOG_LEVEL_QUERY => serial,
            in("x2") kumo_abi::sys::LOG_SINK_ECHOES,
            in("x3") 0u64,
            clobber_abi("C"),
            options(nostack),
        );
    }
    (console != u64::MAX).then_some((console, serial))
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn log_echoes(resource: Handle) -> Option<(u64, u64)> {
    let r = syscall_full(
        Syscall::LogLevel,
        [
            resource.0 as u64,
            kumo_abi::sys::LOG_LEVEL_QUERY,
            kumo_abi::sys::LOG_SINK_ECHOES,
            0,
            0,
            0,
            0,
            0,
        ],
    );
    (r[0] != u64::MAX).then_some((r[0], r[1]))
}

/// Without a second return register here, the counts are not reported.
#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn log_echoes(_resource: Handle) -> Option<(u64, u64)> {
    None
}

/// End a process this caller manages (J556). Needs `MANAGE` on `process`, which the handle
/// `process_create` returned carries. Returns 0 on success.
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn process_kill(process: Handle) -> u64 {
    syscall(Syscall::ProcessKill, process.0 as u64, 0, 0, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn process_kill(_process: Handle) -> u64 {
    u64::MAX
}

/// P10-g: block until the async child process exits.
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn process_wait() -> u64 {
    syscall(Syscall::ProcessWait, 0, 0, 0, 0)
}

/// [`process_wait`] plus one reaped child's status: `(status, process_koid, exit_code)`.
/// The kernel reports at most one reaped child per call (SH4); 0/0 means none this time.
#[cfg(target_arch = "aarch64")]
pub fn process_wait_reaped() -> (u64, u64, u64) {
    let status: u64;
    let koid: u64;
    let code: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") Syscall::ProcessWait as u64,
            lateout("x0") status,
            lateout("x1") koid,
            lateout("x2") code,
            clobber_abi("C"),
            options(nostack),
        );
    }
    (status, koid, code)
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn process_wait_reaped() -> (u64, u64, u64) {
    let r = syscall_full(Syscall::ProcessWait, [0; 8]);
    (r[0], r[1], r[2])
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn process_wait_reaped() -> (u64, u64, u64) {
    (u64::MAX, 0, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn process_wait() -> u64 {
    u64::MAX
}

/// SH5 self-census: `(thread_koid, live_threads, mappings)` of the CALLER's own process
/// (`ThreadSelf`). Names nothing outside the caller.
#[cfg(target_arch = "aarch64")]
pub fn thread_self() -> (u64, u64, u64) {
    let thread: u64;
    let threads: u64;
    let mappings: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") Syscall::ThreadSelf as u64,
            lateout("x0") thread,
            lateout("x1") threads,
            lateout("x2") mappings,
            clobber_abi("C"),
            options(nostack),
        );
    }
    (thread, threads, mappings)
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn thread_self() -> (u64, u64, u64) {
    let r = syscall_full(Syscall::ThreadSelf, [0; 8]);
    (r[0], r[1], r[2])
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn thread_self() -> (u64, u64, u64) {
    (0, 0, 0)
}

/// The caller's process koid, returned in ThreadSelf's fourth result register (ABI 5).
#[cfg(all(target_arch = "aarch64", any(target_os = "none", target_os = "kumo")))]
pub fn process_self_koid() -> u64 {
    let koid: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") Syscall::ThreadSelf as u64,
            inlateout("x0") 0_u64 => _,
            inlateout("x1") 0_u64 => _,
            inlateout("x2") 0_u64 => _,
            inlateout("x3") 0_u64 => koid,
            clobber_abi("C"),
            options(nostack),
        );
    }
    koid
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn process_self_koid() -> u64 {
    syscall_full(Syscall::ThreadSelf, [0; 8])[3]
}

#[cfg(not(any(
    all(target_arch = "aarch64", any(target_os = "none", target_os = "kumo")),
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn process_self_koid() -> u64 {
    0
}

/// j881: give up the CPU to the next ready thread at this priority (`ThreadYield`). For poll
/// loops: the caller keeps its own clock deadline but stops holding the CPU while it waits.
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn thread_yield() -> u64 {
    syscall(Syscall::ThreadYield, 0, 0, 0, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn thread_yield() -> u64 {
    0
}

/// Set the root Job's resident-actor bound (PLAN/021 AX4).
/// `job` must name the caller's Job and carry MANAGE. `limit` is in 1..=288;
/// malformed limits and capability refusals never change the policy.
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn job_set_policy(job: Handle, limit: u64) -> i64 {
    (syscall(Syscall::JobSetPolicy, job.0 as u64, limit, 0, 0) as u32 as i32) as i64
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn job_set_policy(_job: Handle, _limit: u64) -> i64 {
    kumo_abi::Errno::NotSupported.status() as i64
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn interrupt_create(resource: Handle, irq: u32) -> u64 {
    syscall(
        Syscall::InterruptCreate,
        resource.0 as u64,
        irq as u64,
        0,
        0,
    )
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn interrupt_create(_resource: Handle, _irq: u32) -> u64 {
    u64::MAX
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn port_wait(port: Handle) -> u64 {
    syscall(Syscall::PortWait, port.0 as u64, 0, 0, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn port_wait(_port: Handle) -> u64 {
    0
}

/// Read the kernel monotonic clock in nanoseconds.
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn clock_get() -> u64 {
    syscall(Syscall::ClockGet, 0, 0, 0, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn clock_get() -> u64 {
    0
}

/// Sleep for `delay_ns` of monotonic time, returning false if the wait could not be set up.
///
/// A one-shot timer bound to a private port, which is the only way a process blocks on time here.
/// `drv-i2c-hid` has hand-rolled this since its bring-up; hoisting it means a caller who wants to
/// wait until a deadline does not have to know that timers are delivered through ports.
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn sleep_ns(delay_ns: u64) -> bool {
    let port_raw = port_create();
    if port_raw == u64::MAX {
        return false;
    }
    let port = Handle(port_raw as u32);
    let timer_raw = timer_create(delay_ns);
    if timer_raw == u64::MAX {
        let _ = handle_close(port);
        return false;
    }
    let timer = Handle(timer_raw as u32);
    let ok = port_bind(port, timer) == 0 && port_wait(port) != 0;
    let _ = handle_close(timer);
    let _ = handle_close(port);
    ok
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn sleep_ns(_delay_ns: u64) -> bool {
    false
}

/// Create a one-shot timer that signals after `delay_ns` of monotonic time.
/// The returned handle is waitable and can be bound to a `Port`.
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn timer_create(delay_ns: u64) -> u64 {
    syscall(Syscall::TimerCreate, delay_ns, 0, 0, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn timer_create(_delay_ns: u64) -> u64 {
    u64::MAX
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn interrupt_wait(interrupt: Handle) -> u64 {
    syscall(Syscall::InterruptWait, interrupt.0 as u64, 0, 0, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn interrupt_wait(_interrupt: Handle) -> u64 {
    0
}

/// [`interrupt_wait`] plus the consumed delivery's stamp: `(count, stamp_ns)`. The stamp is the
/// monotonic time ([`clock_get`]'s clock) at which the kernel's IRQ handler took the line, before
/// any deferral or scheduling, or 0 when unknown. A driver measuring a device's cadence uses it
/// instead of its own wake time, which carries the scheduler's latency. — TIMBERDOODLE
#[cfg(target_arch = "aarch64")]
pub fn interrupt_wait_stamped(interrupt: Handle) -> (u64, u64) {
    let count: u64;
    let stamp: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") Syscall::InterruptWait as u64,
            in("x0") interrupt.0 as u64,
            lateout("x0") count,
            lateout("x1") stamp,
            clobber_abi("C"),
            options(nostack),
        );
    }
    (count, stamp)
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn interrupt_wait_stamped(interrupt: Handle) -> (u64, u64) {
    let r = syscall_full(
        Syscall::InterruptWait,
        [interrupt.0 as u64, 0, 0, 0, 0, 0, 0, 0],
    );
    (r[0], r[1])
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn interrupt_wait_stamped(_interrupt: Handle) -> (u64, u64) {
    (0, 0)
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn interrupt_complete(interrupt: Handle) -> Status {
    syscall(Syscall::InterruptComplete, interrupt.0 as u64, 0, 0, 0) as Status
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn interrupt_complete(_interrupt: Handle) -> Status {
    0
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn resource_mint_mmio(resource: Handle, phys_base: u64, len: u64) -> u64 {
    syscall(
        Syscall::ResourceMintMmio,
        resource.0 as u64,
        phys_base,
        len,
        0,
    )
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn resource_mint_mmio(_resource: Handle, _phys_base: u64, _len: u64) -> u64 {
    u64::MAX
}

/// Raise the device's power domain at its safe boot clock. Requires a Resource with WRITE
/// covering the aperture; the kernel selects the power unit from the live DTB.
#[cfg(all(
    target_os = "none",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub fn device_power_up(resource: Handle, aperture_base: u64) -> Status {
    syscall(
        Syscall::DevicePowerUp,
        resource.0 as u64,
        aperture_base,
        0,
        0,
    ) as Status
}

#[cfg(not(all(
    target_os = "none",
    any(target_arch = "aarch64", target_arch = "x86_64")
)))]
pub fn device_power_up(_resource: Handle, _aperture_base: u64) -> Status {
    kumo_abi::Errno::NotSupported.status()
}

/// Write one field-checked display register through Resource WRITE authority (DESIGN/022).
#[cfg(all(
    target_os = "none",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub fn device_register_write(
    resource: Handle,
    aperture_base: u64,
    index: u32,
    value: u32,
) -> Status {
    syscall(
        Syscall::DeviceRegisterWrite,
        resource.0 as u64,
        aperture_base,
        u64::from(index),
        u64::from(value),
    ) as Status
}
#[cfg(not(all(
    target_os = "none",
    any(target_arch = "aarch64", target_arch = "x86_64")
)))]
pub fn device_register_write(
    _resource: Handle,
    _aperture_base: u64,
    _index: u32,
    _value: u32,
) -> Status {
    kumo_abi::Errno::NotSupported.status()
}

/// Change one DTB-approved reset line; the kernel writes only that line's masked bit.
#[cfg(all(
    target_os = "none",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub fn device_reset_set(resource: Handle, aperture_base: u64, line: u32, asserted: bool) -> Status {
    syscall(
        Syscall::DeviceResetSet,
        resource.0 as u64,
        aperture_base,
        u64::from(line),
        u64::from(asserted),
    ) as Status
}

#[cfg(not(all(
    target_os = "none",
    any(target_arch = "aarch64", target_arch = "x86_64")
)))]
pub fn device_reset_set(
    _resource: Handle,
    _aperture_base: u64,
    _line: u32,
    _asserted: bool,
) -> Status {
    kumo_abi::Errno::NotSupported.status()
}

/// Read the device's power/clock evidence. Requires Resource READ; inspect `record` only on
/// success. The typed buffer supplies the ABI's size and alignment.
#[cfg(all(
    target_os = "none",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub fn device_power_status(
    resource: Handle,
    aperture_base: u64,
    record: &mut kumo_abi::DevicePowerStatus,
) -> Status {
    syscall(
        Syscall::DevicePowerStatus,
        resource.0 as u64,
        aperture_base,
        record as *mut kumo_abi::DevicePowerStatus as u64,
        core::mem::size_of::<kumo_abi::DevicePowerStatus>() as u64,
    ) as Status
}

#[cfg(not(all(
    target_os = "none",
    any(target_arch = "aarch64", target_arch = "x86_64")
)))]
pub fn device_power_status(
    _resource: Handle,
    _aperture_base: u64,
    _record: &mut kumo_abi::DevicePowerStatus,
) -> Status {
    kumo_abi::Errno::NotSupported.status()
}

/// Claim the boot framebuffer for a userspace console driver. The kernel accepts
/// this only when `resource` grants the requested physical range and that range is
/// the framebuffer currently owned by the Stage-A console.
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn framebuffer_claim(resource: Handle, phys_base: u64, len: u64) -> Status {
    syscall(
        Syscall::FramebufferClaim,
        resource.0 as u64,
        phys_base,
        len,
        0,
    ) as Status
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn framebuffer_claim(_resource: Handle, _phys_base: u64, _len: u64) -> Status {
    kumo_abi::Errno::NotSupported.status()
}

/// Carve a child Resource bounded to MMIO `[phys_base, phys_base + len)` and the IRQ
/// window `[irq_base, irq_base + irq_count)`. The IRQ window is packed into one argument
/// as `(irq_base << 32) | irq_count` so the call fits the four-register syscall ABI.
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn resource_create_child(
    parent: Handle,
    phys_base: u64,
    len: u64,
    irq_base: u32,
    irq_count: u32,
) -> u64 {
    let irq_window = ((irq_base as u64) << 32) | (irq_count as u64);
    syscall(
        Syscall::ResourceCreateChild,
        parent.0 as u64,
        phys_base,
        len,
        irq_window,
    )
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn resource_create_child(
    _parent: Handle,
    _phys_base: u64,
    _len: u64,
    _irq_base: u32,
    _irq_count: u32,
) -> u64 {
    u64::MAX
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn port_create() -> u64 {
    syscall(Syscall::PortCreate, 0, 0, 0, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn port_create() -> u64 {
    u64::MAX
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn handle_koid(handle: Handle) -> u64 {
    syscall(Syscall::HandleKoid, handle.0 as u64, 0, 0, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn handle_koid(_handle: Handle) -> u64 {
    0
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn port_bind(port: Handle, object: Handle) -> u64 {
    syscall(Syscall::PortBind, port.0 as u64, object.0 as u64, 0, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn port_bind(_port: Handle, _object: Handle) -> u64 {
    u64::MAX
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn port_unbind(port: Handle, object: Handle) -> u64 {
    syscall(Syscall::PortUnbind, port.0 as u64, object.0 as u64, 0, 0)
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn port_unbind(_port: Handle, _object: Handle) -> u64 {
    u64::MAX
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syscall_handles_reject_widened_errno_statuses() {
        assert_eq!(syscall_handle(1), Some(Handle(1)));
        assert_eq!(syscall_handle(0), None);
        assert_eq!(
            syscall_handle(i32::MAX as u64),
            Some(Handle(i32::MAX as u32))
        );
        assert_eq!(syscall_handle(0x8000_0000), None);
        assert_eq!(syscall_handle(0xffff_fffe), None); // BadHandle = -2
        assert_eq!(syscall_handle(0xffff_ffff), None); // InvalidArgs = -1
        assert_eq!(syscall_handle(u64::MAX), None);
    }

    #[test]
    fn startup_tags_install_explicit_handles_and_reject_unknown_tags() {
        let mut startup = Startup::default();
        assert_eq!(startup.install(STARTUP_TAG_STDOUT, Handle(7)), None);
        assert_eq!(startup.install(STARTUP_TAG_CAP0, Handle(9)), None);
        assert_eq!(startup.install(STARTUP_TAG_TTY, Handle(13)), None);
        assert_eq!(startup.stdout, Some(Handle(7)));
        assert_eq!(startup.cap0, Some(Handle(9)));
        assert_eq!(startup.tty, Some(Handle(13)));
        assert_eq!(startup.install(b'?', Handle(11)), Some(Handle(11)));
    }

    #[test]
    fn duplicate_startup_tag_replaces_and_returns_old_handle() {
        let mut startup = Startup::default();
        assert_eq!(startup.install(STARTUP_TAG_STDOUT, Handle(3)), None);
        assert_eq!(
            startup.install(STARTUP_TAG_STDOUT, Handle(4)),
            Some(Handle(3))
        );
        assert_eq!(startup.stdout, Some(Handle(4)));
    }
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn process_exit(code: u64) -> ! {
    crate::exit_hook::run();
    syscall(Syscall::ProcessExit, code, 0, 0, 0);
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn process_exit(_code: u64) -> ! {
    crate::exit_hook::run();
    loop {
        core::hint::spin_loop();
    }
}

/// End only the calling thread. Since SH5 (j873) `process_exit` is a group exit that ends every
/// sibling, so a thread that finishes before its peers must leave this way. The kernel ends the
/// whole process when the last live thread leaves, as `ProcessExit(0)`. No user stack is
/// released: (0, 0) names none. Exit hooks are the process's, so they do not run here.
/// — TEAL (J943_r09_001)
#[cfg(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
))]
pub fn thread_exit() -> ! {
    syscall(Syscall::ThreadExit, 0, 0, 0, 0);
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(not(any(
    target_arch = "aarch64",
    all(target_arch = "x86_64", target_os = "none")
)))]
pub fn thread_exit() -> ! {
    loop {
        core::hint::spin_loop();
    }
}
