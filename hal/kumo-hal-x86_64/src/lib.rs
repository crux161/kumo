#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]

//j905
//j907
//j912
//J984_r51_001
//J987_r54_001

mod fpsimd;
mod gdt;
pub mod idt;
mod io_apic;
mod legacy_irq;
mod local_apic;
mod msi;
mod paging;
mod pci_serial;
mod platform_acpi;
mod ring3;
mod userspace;

pub use fpsimd::{prove_fpsimd_boundary, FpSimdReport};
pub use gdt::{install as install_descriptor_tables, DescriptorTableReport};
pub use io_apic::{
    apply_boot_io_apic_timer, inspect_boot_io_apic, plan_boot_io_apic_timer,
    unmask_boot_io_apic_timer, IoApicRedirectionEntry, IoApicReport, IoApicTimerApplied,
    IoApicTimerPlan,
};
pub use pci_serial::{discover_pci_serial_console, PciSerialReport};
pub use platform_acpi::{
    discover_acpi_madt, discover_acpi_power, discover_acpi_root, inspect_acpi_rsdp,
    AcpiLegacyIrqRoute, AcpiMadtReport, AcpiPowerReport, AcpiRootReport, AcpiSoftOff,
};
pub use ring3::{Ring3Error, Ring3Report, PING_TOKEN as RING3_PING_TOKEN};
pub use userspace::first_light_smoke as run_ring3_smoke;
pub use userspace::prepare_scheduled_fpsimd_smoke;
pub use userspace::prepare_scheduled_smoke as prepare_scheduled_ring3_smoke;
pub use userspace::prepare_scheduled_user_image;

pub const ARCH: &str = "x86_64";

pub fn arch_name() -> &'static str {
    ARCH
}

const XSTATE_BYTES: usize = 832;

/// Standard-format x87/SSE/AVX state. The first 512 bytes remain a valid `FXRSTOR64` image for
/// processors without AVX, while the full area covers the AVX component ending at byte 832.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C, align(64))]
struct XState {
    bytes: [u8; XSTATE_BYTES],
}

impl XState {
    const fn initial() -> Self {
        let mut bytes = [0; XSTATE_BYTES];
        bytes[0] = 0x7f;
        bytes[1] = 0x03;
        bytes[24] = 0x80;
        bytes[25] = 0x1f;
        Self { bytes }
    }
}

/// x86_64 thread context. `r12_entry` and `r13_arg` seed a fresh thread; after first entry they
/// are ordinary callee-saved registers. Every switch also eagerly saves/restores the complete
/// enabled x87/SSE/AVX image, so user threads cannot inherit one another's vector state. CPUs
/// without AVX retain the architectural `FXSAVE64` fallback. — KESTREL
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C, align(64))]
pub struct ThreadContext {
    r12_entry: u64,
    r13_arg: u64,
    rbx: u64,
    r14: u64,
    r15: u64,
    rbp: u64,
    rip: u64,
    rsp: u64,
    xstate: XState,
    user: bool,
}

impl Default for ThreadContext {
    fn default() -> Self {
        Self {
            r12_entry: 0,
            r13_arg: 0,
            rbx: 0,
            r14: 0,
            r15: 0,
            rbp: 0,
            rip: 0,
            rsp: 0,
            xstate: XState::initial(),
            user: false,
        }
    }
}

// Written once during single-core first light, before the first context switch. Assembly reads
// these symbols to select the AVX-capable XSAVE path without imposing AVX on baseline x86_64 CPUs.
// — KESTREL
#[no_mangle]
static mut KUMO_XSTATE_MASK: u64 = 0;
#[no_mangle]
static mut KUMO_XSAVE_ENABLED: u8 = 0;

pub(crate) unsafe fn configure_xsave(mask: u64) {
    unsafe {
        core::ptr::addr_of_mut!(KUMO_XSTATE_MASK).write_volatile(mask);
        core::ptr::addr_of_mut!(KUMO_XSAVE_ENABLED).write_volatile(1);
    }
}

impl ThreadContext {
    pub fn new(entry: usize, arg: usize, stack_top: usize, user: bool) -> Self {
        Self {
            r12_entry: entry as u64,
            r13_arg: arg as u64,
            rip: context_trampoline_addr(),
            rsp: stack_top as u64,
            user,
            ..Self::default()
        }
    }

    pub const fn entry(self) -> u64 {
        self.r12_entry
    }

    pub const fn arg(self) -> u64 {
        self.r13_arg
    }

    pub const fn stack_top(self) -> u64 {
        self.rsp
    }

    pub const fn is_user(self) -> bool {
        self.user
    }
}

#[cfg(target_os = "none")]
fn context_trampoline_addr() -> u64 {
    extern "C" {
        fn kumo_context_trampoline();
    }
    kumo_context_trampoline as *const () as usize as u64
}

#[cfg(not(target_os = "none"))]
fn context_trampoline_addr() -> u64 {
    0
}

#[cfg(target_os = "none")]
core::arch::global_asm!(
    ".section .text.kumo_context,\"ax\",@progbits",
    ".code64",
    ".global kumo_context_switch",
    ".type kumo_context_switch,@function",
    "kumo_context_switch:",
    // Preserve the SysV AMD64 callee-saved set in `prev`.
    "  mov %r12, 0(%rdi)",
    "  mov %r13, 8(%rdi)",
    "  mov %rbx, 16(%rdi)",
    "  mov %r14, 24(%rdi)",
    "  mov %r15, 32(%rdi)",
    "  mov %rbp, 40(%rdi)",
    // Save the caller continuation and the post-return stack pointer. Restoring with
    // `jmp` then has exactly the stack effect of returning from this call.
    "  mov (%rsp), %rax",
    "  mov %rax, 48(%rdi)",
    "  lea 8(%rsp), %rax",
    "  mov %rax, 56(%rdi)",
    // Eager FP ownership. Use standard-format XSAVE when first light enabled AVX; retain
    // FXSAVE for baseline x86_64 CPUs. Every state slot is 64-byte aligned.
    "  cmpb $0, KUMO_XSAVE_ENABLED(%rip)",
    "  je 8f",
    "  mov KUMO_XSTATE_MASK(%rip), %rax",
    "  mov %rax, %rdx",
    "  shr $32, %rdx",
    "  xsave64 64(%rdi)",
    "  mov KUMO_XSTATE_MASK(%rip), %rax",
    "  mov %rax, %rdx",
    "  shr $32, %rdx",
    "  xrstor64 64(%rsi)",
    "  jmp 9f",
    "8:",
    "  fxsave64 64(%rdi)",
    "  fxrstor64 64(%rsi)",
    "9:",
    // Load the next context. RSI remains the context pointer until the final indirect jump.
    "  mov 0(%rsi), %r12",
    "  mov 8(%rsi), %r13",
    "  mov 16(%rsi), %rbx",
    "  mov 24(%rsi), %r14",
    "  mov 32(%rsi), %r15",
    "  mov 40(%rsi), %rbp",
    "  mov 56(%rsi), %rsp",
    "  jmp *48(%rsi)",
    ".size kumo_context_switch,.-kumo_context_switch",
    ".global kumo_context_trampoline",
    ".type kumo_context_trampoline,@function",
    "kumo_context_trampoline:",
    // A fresh thread may have been selected from interrupt context. Re-enable maskable
    // interrupts before entering its body, then pass the seeded argument in SysV RDI.
    "  sti",
    "  mov %r13, %rdi",
    "  call *%r12",
    // Thread bodies are expected to terminate through the scheduler. A stray return must
    // not run into adjacent text.
    "1:",
    "  cli",
    "  hlt",
    "  jmp 1b",
    ".size kumo_context_trampoline,.-kumo_context_trampoline",
    ".global kumo_user_enter",
    ".type kumo_user_enter,@function",
    "kumo_user_enter:",
    // R12 points at UserState and R13 carries this thread's kernel-stack top. Install
    // TSS.RSP0 before CPL3 can take an interrupt, then switch to the process PML4.
    "  mov %r13, %rdi",
    "  call x86_set_user_kernel_stack",
    "  mov %r12, %r15",
    "  mov 272(%r15), %rax",
    "  mov %rax, %cr3",
    // Build the hardware privilege-return frame. Only arithmetic flags from `spsr` are
    // admitted; IF and the architecturally fixed bit are always set, while IOPL/NT/VM stay clear.
    "  mov $0x1b, %ax",
    "  mov %ax, %ds",
    "  mov %ax, %es",
    "  pushq $0x1b",
    "  pushq 264(%r15)",
    "  mov 256(%r15), %rax",
    "  and $0xcd5, %rax",
    "  or $0x202, %rax",
    "  push %rax",
    "  pushq $0x23",
    "  pushq 248(%r15)",
    // x[0..14] is Kumo's architecture-neutral initial register image. On AMD64 it
    // materializes as RDI,RSI,RDX,RCX,R8,R9,R10,R11,RAX,RBX,RBP,R12-R15.
    "  mov 0(%r15), %rdi",
    "  mov 8(%r15), %rsi",
    "  mov 16(%r15), %rdx",
    "  mov 24(%r15), %rcx",
    "  mov 32(%r15), %r8",
    "  mov 40(%r15), %r9",
    "  mov 48(%r15), %r10",
    "  mov 56(%r15), %r11",
    "  mov 64(%r15), %rax",
    "  mov 72(%r15), %rbx",
    "  mov 80(%r15), %rbp",
    "  mov 88(%r15), %r12",
    "  mov 96(%r15), %r13",
    "  mov 104(%r15), %r14",
    "  mov 112(%r15), %r15",
    "  iretq",
    ".size kumo_user_enter,.-kumo_user_enter",
    options(att_syntax),
);

#[cfg(target_os = "none")]
#[no_mangle]
extern "C" fn x86_set_user_kernel_stack(stack_top: u64) {
    gdt::set_kernel_stack(stack_top);
}

/// Switch from `prev` to `next`, returning only when another context restores `prev`.
///
/// # Safety
/// Both pointers must identify live, non-aliasing contexts. `next.rsp` must name a valid
/// stack and `next.rip` a valid continuation or the fresh-thread trampoline.
#[cfg(target_os = "none")]
pub unsafe fn switch_context(prev: *mut ThreadContext, next: *const ThreadContext) {
    extern "C" {
        fn kumo_context_switch(prev: *mut ThreadContext, next: *const ThreadContext);
    }
    unsafe { kumo_context_switch(prev, next) };
}

#[cfg(not(target_os = "none"))]
pub unsafe fn switch_context(_prev: *mut ThreadContext, _next: *const ThreadContext) {
    // Host stub — context switching is a no-op in tests.
}

const KERNEL_PAGE_PRESENT: u64 = 1 << 0;
const KERNEL_PAGE_RW: u64 = 1 << 1;
const KERNEL_PAGE_WRITE_THROUGH: u64 = 1 << 3;
const KERNEL_PAGE_CACHE_DISABLE: u64 = 1 << 4;
const KERNEL_PAGE_PS: u64 = 1 << 7;
const KERNEL_PAGE_GLOBAL: u64 = 1 << 8;
const KERNEL_PAGE_NO_EXECUTE: u64 = 1 << 63;
const KERNEL_PAGE_SIZE: u64 = 0x1000;
const KERNEL_PAGE_2M: u64 = 0x20_0000;
const KERNEL_PAGE_1G: u64 = 0x4000_0000;
const KERNEL_MIN_MAP_TOP: u64 = 4 * KERNEL_PAGE_1G;
const KERNEL_MAP_LIMIT: u64 = paging::USER_BASE;
const KERNEL_TABLE_ENTRIES: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct KernelMapPlan {
    top: u64,
    page_directories: usize,
    tables: usize,
}

fn kernel_map_plan(requested_top: u64) -> Option<KernelMapPlan> {
    if requested_top > KERNEL_MAP_LIMIT {
        return None;
    }
    let requested_top = requested_top.max(KERNEL_MIN_MAP_TOP);
    let top = requested_top.checked_add(KERNEL_PAGE_1G - 1)? & !(KERNEL_PAGE_1G - 1);
    if top > KERNEL_MAP_LIMIT {
        return None;
    }
    let page_directories = usize::try_from(top / KERNEL_PAGE_1G).ok()?;
    Some(KernelMapPlan {
        top,
        page_directories,
        // One PML4, one PDPT, then one page directory per mapped GiB.
        tables: 2usize.checked_add(page_directories)?,
    })
}

fn kernel_leaf_flags(is_ram: bool, is_framebuffer: bool, is_kernel: bool) -> u64 {
    let mut flags = KERNEL_PAGE_PRESENT | KERNEL_PAGE_RW | KERNEL_PAGE_PS | KERNEL_PAGE_GLOBAL;
    if !is_kernel {
        flags |= KERNEL_PAGE_NO_EXECUTE;
    }
    if !is_ram || is_framebuffer {
        // Safe first-light policy that does not depend on firmware PAT programming.
        flags |= KERNEL_PAGE_WRITE_THROUGH | KERNEL_PAGE_CACHE_DISABLE;
    }
    flags
}

// ---- Framebuffer write-combining (PLAN/025 X2b, j905) --------------------------------------
//
// The GOP aperture is a prefetchable PCI BAR. Mapped UC (the first-light policy above) every
// 32-bit pixel store is its own bus transaction, which makes a 1080p console clear or scroll
// visibly slow on metal. Linux's efifb and Zircon's boot framebuffer VMO both map it
// write-combining. KUMO does the same through one PAT entry: IA32_PAT.PA4 becomes WC, and only
// framebuffer leaves select index 4 (PAT=1, PCD=0, PWT=0). PA0-PA3 keep the firmware's
// layout, so no live firmware mapping (which never sets the PAT bit) changes type, and PAT WC
// takes precedence over the MTRR UC firmware places on the BAR (SDM Vol. 3A, Table 12-7).

/// IA32_PAT.
const IA32_PAT: u32 = 0x277;
/// PAT memory type: write-combining.
const PAT_TYPE_WC: u64 = 0x01;
/// The PAT entry framebuffer leaves select; its 8-bit field sits at bits 32..40.
const FRAMEBUFFER_PAT_INDEX: u32 = 4;
/// The PAT-index high bit in a 2 MiB leaf (bit 7 there is PS).
const KERNEL_PAGE_PAT_LARGE: u64 = 1 << 12;
/// The PAT-index high bit in a 4 KiB leaf.
const KERNEL_PAGE_PAT_4K: u64 = 1 << 7;

/// `pat` with entry [`FRAMEBUFFER_PAT_INDEX`] set to write-combining and every other entry kept.
const fn pat_with_framebuffer_wc(pat: u64) -> u64 {
    let shift = FRAMEBUFFER_PAT_INDEX * 8;
    (pat & !(0xff << shift)) | (PAT_TYPE_WC << shift)
}

/// Leaf flags for framebuffer bytes once PA4 is WC: present, writable, global, never executable,
/// PAT index 4. `large` picks the 2 MiB encoding (PS + PAT at bit 12) over the 4 KiB one.
const fn framebuffer_wc_flags(large: bool) -> u64 {
    let base = KERNEL_PAGE_PRESENT | KERNEL_PAGE_RW | KERNEL_PAGE_GLOBAL | KERNEL_PAGE_NO_EXECUTE;
    if large {
        base | KERNEL_PAGE_PS | KERNEL_PAGE_PAT_LARGE
    } else {
        base | KERNEL_PAGE_PAT_4K
    }
}

/// How one 2 MiB identity leaf meets the (page-rounded) framebuffer span.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FramebufferCover {
    /// No framebuffer byte in this leaf.
    None,
    /// Every byte of the leaf is framebuffer: one write-combining 2 MiB leaf.
    Full,
    /// The span starts or ends inside the leaf. Its framebuffer pages become write-combining
    /// 4 KiB leaves and the rest keep the leaf's old policy, so a neighbouring device's
    /// registers sharing the 2 MiB block never become write-combining.
    Partial,
}

/// The framebuffer span the kernel map treats as pixels: whole pages from `fb_phys`.
const fn framebuffer_pages(fb_phys: u64, fb_len: u64) -> (u64, u64) {
    if fb_len == 0 {
        return (fb_phys, 0);
    }
    let end = fb_phys.saturating_add(fb_len);
    let end = match end.checked_add(KERNEL_PAGE_SIZE - 1) {
        Some(end) => end & !(KERNEL_PAGE_SIZE - 1),
        None => u64::MAX & !(KERNEL_PAGE_SIZE - 1),
    };
    let start = fb_phys & !(KERNEL_PAGE_SIZE - 1);
    (start, end - start)
}

fn framebuffer_cover(leaf: u64, fb_start: u64, fb_len: u64) -> FramebufferCover {
    if fb_len == 0 || !ranges_overlap(leaf, KERNEL_PAGE_2M, fb_start, fb_len) {
        FramebufferCover::None
    } else if fb_start <= leaf && leaf.saturating_add(KERNEL_PAGE_2M) <= fb_start + fb_len {
        FramebufferCover::Full
    } else {
        FramebufferCover::Partial
    }
}

/// How many 2 MiB leaves below `top` the framebuffer only partly covers (0, 1 or 2): each costs
/// one page table.
fn framebuffer_split_tables(top: u64, fb_start: u64, fb_len: u64) -> usize {
    if fb_len == 0 {
        return 0;
    }
    let first = fb_start & !(KERNEL_PAGE_2M - 1);
    let last = (fb_start + fb_len - 1) & !(KERNEL_PAGE_2M - 1);
    let mut splits = 0;
    for leaf in [first, last] {
        if leaf < top && framebuffer_cover(leaf, fb_start, fb_len) == FramebufferCover::Partial {
            splits += 1;
        }
        if first == last {
            break;
        }
    }
    splits
}

/// What the permanent map gave the framebuffer, for the first-light checkpoint.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FramebufferMapReport {
    /// CPUID.01H:EDX.PAT. Without it the aperture keeps the UC first-light policy.
    pub pat_supported: bool,
    /// IA32_PAT before and after this map was installed.
    pub pat_before: u64,
    pub pat_after: u64,
    /// Framebuffer bytes mapped write-combining (2 MiB leaves plus 4 KiB leaves).
    pub wc_bytes: u64,
    /// Page tables spent splitting partly covered 2 MiB leaves.
    pub split_tables: usize,
}

static FB_MAP_REPORT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static mut FB_MAP: FramebufferMapReport = FramebufferMapReport {
    pat_supported: false,
    pat_before: 0,
    pat_after: 0,
    wc_bytes: 0,
    split_tables: 0,
};

/// The framebuffer side of the last [`enable_kernel_mmu`], or `None` before it ran.
pub fn framebuffer_map_report() -> Option<FramebufferMapReport> {
    if !FB_MAP_REPORT.load(core::sync::atomic::Ordering::Acquire) {
        return None;
    }
    // SAFETY: written once by the single boot CPU before the Release store above.
    Some(unsafe { *core::ptr::addr_of!(FB_MAP) })
}

fn ranges_overlap(a_start: u64, a_len: u64, b_start: u64, b_len: u64) -> bool {
    a_start < b_start.saturating_add(b_len) && b_start < a_start.saturating_add(a_len)
}

#[cfg(target_os = "none")]
fn alloc_kernel_table(
    alloc: &mut dyn FnMut() -> Option<u64>,
    tables: &mut usize,
) -> Result<u64, ()> {
    let frame = alloc().ok_or(())?;
    if frame == 0 || frame & (KERNEL_PAGE_SIZE - 1) != 0 {
        return Err(());
    }
    unsafe { core::ptr::write_bytes(frame as *mut u8, 0, KERNEL_PAGE_SIZE as usize) };
    *tables = tables.checked_add(1).ok_or(())?;
    Ok(frame)
}

/// Build the permanent x86_64 supervisor identity map with 2 MiB leaves and switch CR3.
/// The map always covers the legacy 32-bit MMIO aperture, including the local and I/O APICs,
/// and may grow to (but never overlap) the PML4[1] userspace arena at 512 GiB.
/// Returns `(tables_used, bytes_mapped)`.
///
/// # Safety
/// Every frame returned by `alloc` must be unique, writable through the active identity map,
/// and unavailable to other owners. The caller must be executing in long mode with paging on.
#[cfg(target_os = "none")]
pub unsafe fn enable_kernel_mmu(
    top: u64,
    kernel_phys: u64,
    _kernel_virt: u64,
    kernel_len: u64,
    fb_phys: u64,
    fb_len: u64,
    is_ram: &dyn Fn(u64) -> bool,
    alloc: &mut dyn FnMut() -> Option<u64>,
) -> Result<(usize, u64), ()> {
    let plan = kernel_map_plan(top).ok_or(())?;
    // j905: write-combine the framebuffer when the CPU has a PAT (every x86_64 part does; the
    // check keeps the UC first-light policy honest if one ever does not).
    let pat_supported = core::arch::x86_64::__cpuid(1).edx & (1 << 16) != 0;
    let (fb_start, fb_span) = if pat_supported {
        framebuffer_pages(fb_phys, fb_len)
    } else {
        (fb_phys, 0)
    };
    let split_tables = framebuffer_split_tables(plan.top, fb_start, fb_span);
    let mut wc_bytes = 0u64;
    let mut tables = 0usize;
    let pml4_frame = alloc_kernel_table(alloc, &mut tables)?;
    let pdpt_frame = alloc_kernel_table(alloc, &mut tables)?;
    let pml4 = pml4_frame as *mut u64;
    let pdpt = pdpt_frame as *mut u64;
    unsafe {
        pml4.write_volatile(pdpt_frame | KERNEL_PAGE_PRESENT | KERNEL_PAGE_RW);
    }

    for directory_index in 0..plan.page_directories {
        let pd_frame = alloc_kernel_table(alloc, &mut tables)?;
        unsafe {
            pdpt.add(directory_index)
                .write_volatile(pd_frame | KERNEL_PAGE_PRESENT | KERNEL_PAGE_RW);
        }
        let pd = pd_frame as *mut u64;
        for leaf_index in 0..KERNEL_TABLE_ENTRIES {
            let phys = (directory_index as u64)
                .saturating_mul(KERNEL_PAGE_1G)
                .saturating_add((leaf_index as u64).saturating_mul(KERNEL_PAGE_2M));
            let framebuffer = ranges_overlap(phys, KERNEL_PAGE_2M, fb_phys, fb_len);
            let kernel = ranges_overlap(phys, KERNEL_PAGE_2M, kernel_phys, kernel_len);
            let flags = kernel_leaf_flags(is_ram(phys), framebuffer, kernel);
            let entry = match framebuffer_cover(phys, fb_start, fb_span) {
                FramebufferCover::None => phys | flags,
                FramebufferCover::Full => {
                    wc_bytes += KERNEL_PAGE_2M;
                    phys | framebuffer_wc_flags(true)
                }
                FramebufferCover::Partial => {
                    // Split: framebuffer pages WC, the rest keep this leaf's policy as 4 KiB
                    // leaves (PS dropped; bit 7 means PAT there and stays clear).
                    let pt_frame = alloc_kernel_table(alloc, &mut tables)?;
                    let pt = pt_frame as *mut u64;
                    let rest = flags & !KERNEL_PAGE_PS;
                    for page_index in 0..KERNEL_TABLE_ENTRIES {
                        let page = phys + (page_index as u64) * KERNEL_PAGE_SIZE;
                        let pixels = page >= fb_start && page < fb_start + fb_span;
                        let page_flags = if pixels {
                            wc_bytes += KERNEL_PAGE_SIZE;
                            framebuffer_wc_flags(false)
                        } else {
                            rest
                        };
                        unsafe { pt.add(page_index).write_volatile(page | page_flags) };
                    }
                    pt_frame | KERNEL_PAGE_PRESENT | KERNEL_PAGE_RW
                }
            };
            unsafe { pd.add(leaf_index).write_volatile(entry) };
        }
    }

    if tables != plan.tables + split_tables {
        return Err(());
    }

    // NX is used by every non-kernel leaf. Long mode and CR0.PG are already active here.
    paging::enable_execute_disable();
    // PA4 changes immediately before the switch: nothing maps through index 4 until this CR3.
    let pat_before = if pat_supported {
        unsafe { local_apic::read_msr(IA32_PAT) }
    } else {
        0
    };
    let pat_after = if pat_supported && wc_bytes != 0 {
        let value = pat_with_framebuffer_wc(pat_before);
        unsafe { local_apic::write_msr(IA32_PAT, value) };
        unsafe { local_apic::read_msr(IA32_PAT) }
    } else {
        pat_before
    };
    unsafe {
        core::arch::asm!(
            "mov cr3, {root}",
            root = in(reg) pml4_frame,
            options(nostack, preserves_flags),
        );
    }
    unsafe {
        *core::ptr::addr_of_mut!(FB_MAP) = FramebufferMapReport {
            pat_supported,
            pat_before,
            pat_after,
            wc_bytes,
            split_tables,
        };
    }
    FB_MAP_REPORT.store(true, core::sync::atomic::Ordering::Release);

    Ok((tables, plan.top))
}

/// Host stub: paging setup is a no-op (tests don't run on bare metal).
#[cfg(not(target_os = "none"))]
pub unsafe fn enable_kernel_mmu(
    _top: u64,
    _kernel_phys: u64,
    _kernel_virt: u64,
    _kernel_len: u64,
    _fb_phys: u64,
    _fb_len: u64,
    _is_ram: &dyn Fn(u64) -> bool,
    _alloc: &mut dyn FnMut() -> Option<u64>,
) -> Result<(usize, u64), ()> {
    Ok((0, 0))
}

/// Nanoseconds since the TSC was calibrated against the PIT (`local_apic::initialize`), and 0
/// before that, so nothing reads an uncalibrated clock as elapsed time.
pub fn monotonic_nanos() -> u64 {
    #[cfg(target_os = "none")]
    {
        tsc::nanos()
    }
    #[cfg(not(target_os = "none"))]
    {
        0
    }
}

/// One received console byte: COM1 first, then the PCI serial mirror (AMT SOL). Never waits.
/// Single reader at a time: the timer IRQ, or the boot floor with interrupts masked.
pub fn console_read_byte() -> Option<u8> {
    #[cfg(target_os = "none")]
    {
        serial::read_byte()
    }
    #[cfg(not(target_os = "none"))]
    {
        None
    }
}

/// Accepted and ignored: a PL011 is an ARM peripheral and no x86_64 board has one — this
/// backend's console is the 16550 COM1 it already owns. Mirrored from the aarch64 backend so
/// the shared `stage_a` can inject a board's console base unconditionally (DESIGN/017 §4.3).
pub fn console_set_pl011_base(_base: u64) {}

/// Accepted and ignored: a Synopsys DW-APB UART is an ARM SoC peripheral (the RK3588 debug UART).
/// This backend's console is COM1 at a fixed port, so it needs no injected MMIO base. Mirrored
/// from the aarch64 backend so the shared `stage_a` can inject unconditionally (DESIGN/017 §4.3).
pub fn console_set_dw8250_base(_base: u64) {}

/// Accepted and ignored: the GIC is an ARM interrupt controller. This backend routes interrupts
/// through the APIC/IO-APIC chain it discovers from ACPI, which needs no board fallback.
/// Mirrored from the aarch64 backend so the shared `stage_a` can inject unconditionally
/// (DESIGN/017 §4.4).
pub fn gic_set_no_dtb_fallback(_distributor_base: u64, _redistributor_base: u64, _cpu_base: u64) {}

/// Diagnostic one-way latch mirroring the aarch64 backend: once set, [`early_console_write`]
/// drops output. Set via [`freeze_console`].
static CONSOLE_FROZEN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// j907: consecutive console bytes the PCI serial mirror (AMT SOL) dropped because it would not
/// drain; 0 while it flows or when there is no mirror.
pub fn pci_serial_mirror_stalls() -> u32 {
    #[cfg(target_os = "none")]
    {
        serial::mirror_stalls()
    }
    #[cfg(not(target_os = "none"))]
    {
        0
    }
}

pub fn early_console_write(bytes: &[u8]) {
    if CONSOLE_FROZEN.load(core::sync::atomic::Ordering::Relaxed) {
        return;
    }
    // j905: both sinks, like the arm64 backend. A NUC without a cabled serial header sees the
    // glass; QEMU and a cabled board also see COM1. The glass self-gates on a configured
    // framebuffer the kernel still owns.
    kumo_fbcon::write::<Glass>(bytes);
    early_serial_write(bytes);
}

/// J984_r51_001 (PLAN/032 Q1): the serial half of [`early_console_write`] alone (COM1 and the
/// PCI serial-over-LAN mirror).
pub fn early_serial_write(bytes: &[u8]) {
    if CONSOLE_FROZEN.load(core::sync::atomic::Ordering::Relaxed) {
        return;
    }
    // On the freestanding kernel, drive the 16550 UART at COM1 (0x3F8) — the console
    // GRUB/QEMU leaves usable — so `klog!` produces real output. On the host (CI test
    // build) port I/O is privileged and meaningless, so this is a no-op there.
    #[cfg(target_os = "none")]
    serial::write(bytes);
    #[cfg(not(target_os = "none"))]
    let _ = bytes;
}

/// Freeze the console (drop subsequent output) — parity with the aarch64 backend so the
/// shared kernel fault hook resolves on both targets.
pub fn freeze_console() {
    CONSOLE_FROZEN.store(true, core::sync::atomic::Ordering::Relaxed);
}

/// Relinquish the glass to a userspace console driver; the claim must name the configured
/// framebuffer (see `kumo_fbcon::handoff_framebuffer_console`).
pub fn handoff_framebuffer_console(phys_base: u64, len_bytes: u64) -> bool {
    kumo_fbcon::handoff_framebuffer_console(phys_base, len_bytes)
}

pub fn framebuffer_console_owned_by_kernel() -> bool {
    kumo_fbcon::framebuffer_console_owned_by_kernel()
}

/// Fatal kernel paths take the glass back (see `kumo_fbcon::reclaim_framebuffer_console`).
pub fn reclaim_framebuffer_console() {
    kumo_fbcon::reclaim_framebuffer_console();
}

/// [`kumo_fbcon::Scanout`] for x86_64. The aperture is identity-mapped by both the firmware's
/// tables and the kernel's, and the CPU's view of it is coherent (UC before the kernel map,
/// write-combining after), so there is no line to clean. One `sfence` at the end of each
/// glyph, scroll or fill drains the write-combining buffers, so the last line of a halt is
/// on the glass rather than in a WC buffer.
struct Glass;

impl kumo_fbcon::Scanout for Glass {
    #[inline]
    fn clean_line(_addr: usize) {}

    #[inline]
    fn barrier() {
        #[cfg(target_os = "none")]
        unsafe {
            core::arch::asm!("sfence", options(nostack, preserves_flags));
        }
    }

    #[inline]
    fn va_offset() -> u64 {
        0
    }
}

/// Whether a 16550 line-status value says a received byte is waiting. All ones is an absent port.
#[cfg(any(target_os = "none", test))]
const fn uart_has_byte(line_status: u8) -> bool {
    line_status != 0xff && line_status & 1 != 0
}

/// TSC ticks elapsed at `hz`, as nanoseconds; saturating, and 0 for an uncalibrated clock.
#[cfg(any(target_os = "none", test))]
fn ticks_to_nanos(ticks: u64, hz: u64) -> u64 {
    if hz == 0 {
        return 0;
    }
    u64::try_from(u128::from(ticks) * 1_000_000_000 / u128::from(hz)).unwrap_or(u64::MAX)
}

/// The TSC as the monotonic clock. Single CPU; calibrated once over the same PIT window that
/// calibrates the local-APIC timer.
#[cfg(target_os = "none")]
pub(crate) mod tsc {
    use core::sync::atomic::{AtomicU64, Ordering};

    static HZ: AtomicU64 = AtomicU64::new(0);
    static BASE: AtomicU64 = AtomicU64::new(0);

    pub(crate) fn read() -> u64 {
        // LFENCE keeps the read from moving ahead of earlier loads.
        unsafe {
            core::arch::x86_64::_mm_lfence();
            core::arch::x86_64::_rdtsc()
        }
    }

    /// `elapsed` TSC ticks passed during `reference_ticks` periods of a `reference_hz` clock.
    pub(crate) fn calibrate(elapsed: u64, reference_ticks: u64, reference_hz: u64) {
        if HZ.load(Ordering::Relaxed) != 0 || reference_ticks == 0 {
            return;
        }
        let hz = u128::from(elapsed) * u128::from(reference_hz) / u128::from(reference_ticks);
        BASE.store(read(), Ordering::Relaxed);
        HZ.store(u64::try_from(hz).unwrap_or(0), Ordering::Release);
    }

    pub(crate) fn nanos() -> u64 {
        let hz = HZ.load(Ordering::Acquire);
        if hz == 0 {
            return 0;
        }
        super::ticks_to_nanos(read().saturating_sub(BASE.load(Ordering::Relaxed)), hz)
    }
}

/// 16550 UART (COM1) early console for the freestanding x86_64 kernel.
#[cfg(target_os = "none")]
pub(crate) mod serial {
    use core::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};

    const COM1: u16 = 0x3F8;
    static READY: AtomicBool = AtomicBool::new(false);
    /// j907: a PCI 16550 that mirrors COM1 (AMT Serial-over-LAN on the NUC); 0 = none.
    static MIRROR: AtomicU16 = AtomicU16::new(0);
    /// Consecutive mirror bytes dropped because THR never emptied (see `mirror_putc`).
    static MIRROR_STALLS: AtomicU32 = AtomicU32::new(0);
    /// THR-empty polls before a mirror byte is dropped. A SOL UART with no client attached may
    /// never drain; the kernel console must not wait on the network. Once stalled, each byte gets
    /// only a short poll until the UART drains again (a client connected).
    const MIRROR_SPINS: u32 = 200_000;
    const MIRROR_SPINS_STALLED: u32 = 64;

    pub(crate) unsafe fn outb(port: u16, value: u8) {
        unsafe {
            core::arch::asm!("out dx, al", in("dx") port, in("al") value,
                options(nostack, nomem, preserves_flags));
        }
    }

    unsafe fn inb(port: u16) -> u8 {
        let value: u8;
        unsafe {
            core::arch::asm!("in al, dx", out("al") value, in("dx") port,
                options(nostack, nomem, preserves_flags));
        }
        value
    }

    fn init() {
        unsafe {
            outb(COM1 + 1, 0x00); // disable interrupts
            outb(COM1 + 3, 0x80); // DLAB on
            outb(COM1 + 0, 0x03); // divisor 3 -> 38400 baud (low)
            outb(COM1 + 1, 0x00); // divisor high
            outb(COM1 + 3, 0x03); // 8N1, DLAB off
            outb(COM1 + 2, 0xC7); // enable + clear FIFO, 14-byte threshold
            outb(COM1 + 4, 0x0B); // DTR/RTS/OUT2
        }
    }

    fn putc(byte: u8) {
        unsafe {
            while inb(COM1 + 5) & 0x20 == 0 {} // wait for THR empty
            outb(COM1, byte);
        }
    }

    pub(crate) fn drain() {
        const EMPTY: u8 = 0x40;
        let begin = super::monotonic_nanos();
        while unsafe { inb(COM1 + 5) } & EMPTY == 0
            && super::monotonic_nanos().wrapping_sub(begin) < 100_000_000
        {
            core::hint::spin_loop();
        }
    }

    /// Program a mirror UART the way COM1 is programmed, then start copying the console to it.
    pub(crate) fn set_mirror(base: u16) {
        unsafe {
            outb(base + 1, 0x00); // no interrupts
            outb(base + 3, 0x80); // DLAB on
            outb(base, 0x01); // divisor 1 = 115200 (SOL ignores the rate; real UARTs don't)
            outb(base + 1, 0x00);
            outb(base + 3, 0x03); // 8N1
            outb(base + 2, 0xC7); // FIFO on and cleared
            outb(base + 4, 0x0B); // DTR/RTS/OUT2: a SOL client sees carrier
        }
        MIRROR_STALLS.store(0, Ordering::Relaxed);
        MIRROR.store(base, Ordering::Release);
    }

    fn mirror_putc(base: u16, byte: u8) {
        let spins = if MIRROR_STALLS.load(Ordering::Relaxed) == 0 {
            MIRROR_SPINS
        } else {
            MIRROR_SPINS_STALLED
        };
        for _ in 0..spins {
            if unsafe { inb(base + 5) } & 0x20 != 0 {
                unsafe { outb(base, byte) };
                MIRROR_STALLS.store(0, Ordering::Relaxed);
                return;
            }
            core::hint::spin_loop();
        }
        MIRROR_STALLS.fetch_add(1, Ordering::Relaxed);
    }

    /// Mirror bytes dropped in a row because the mirror UART would not drain (0 = flowing).
    pub(crate) fn mirror_stalls() -> u32 {
        MIRROR_STALLS.load(Ordering::Relaxed)
    }

    /// Take one received byte from the UART at `base`, if it holds one. A port nobody decodes
    /// reads all ones, which would look like an endless stream of 0xff, so that is "no UART".
    fn take_byte(base: u16) -> Option<u8> {
        let status = unsafe { inb(base + 5) };
        (super::uart_has_byte(status)).then(|| unsafe { inb(base) })
    }

    pub(crate) fn read_byte() -> Option<u8> {
        if !READY.load(Ordering::Acquire) {
            return None; // not programmed yet: the first write does that
        }
        take_byte(COM1).or_else(|| match MIRROR.load(Ordering::Acquire) {
            0 => None,
            mirror => take_byte(mirror),
        })
    }

    pub fn write(bytes: &[u8]) {
        if !READY.swap(true, Ordering::AcqRel) {
            init();
        }
        let mirror = MIRROR.load(Ordering::Acquire);
        for &byte in bytes {
            if byte == b'\n' {
                putc(b'\r');
                if mirror != 0 {
                    mirror_putc(mirror, b'\r');
                }
            }
            putc(byte);
            if mirror != 0 {
                mirror_putc(mirror, byte);
            }
        }
    }
}

/// Switch the console's glass half to a linear 32-bpp framebuffer and clear it (j905). The
/// kernel calls this at Nijigumo entry, while the firmware's identity map still covers the
/// aperture; the kernel map keeps it at the same address, so the console survives the CR3
/// switch.
pub fn set_framebuffer(base: u64, len_bytes: u64, width: u32, height: u32, stride: u32) {
    kumo_fbcon::set_framebuffer::<Glass>(base, len_bytes, width, height, stride);
}

/// Bring-up POST band painted straight into the framebuffer (see `kumo_fbcon::fb_paint_band`).
pub fn fb_paint_band(phys: u64, len_bytes: u64, width: u32, stride: u32, y0: u32, color: u32) {
    kumo_fbcon::fb_paint_band::<Glass>(phys, len_bytes, width, stride, y0, color);
}

/// Fill the whole framebuffer with one colour (see `kumo_fbcon::fb_fill`).
pub fn fb_fill(phys: u64, len_bytes: u64, color: u32) {
    kumo_fbcon::fb_fill::<Glass>(phys, len_bytes, color);
}

pub fn clean_dcache_to_poc(_addr: usize, _len: usize) {
    // x86_64 data caches are hardware-coherent across cores (snooping), so a CPU writer
    // and a CPU reader of the same physical frame need no explicit clean. The aarch64
    // backend documents the hand-off hazard this guards against; here it is a no-op.
}

pub fn sync_icache_to_pou(_addr: usize, _len: usize) {
    // x86_64 instruction fetch snoops the (coherent) D-cache, so freshly-written code is
    // visible without an explicit I-cache invalidate. The aarch64 backend must clean to
    // PoC + invalidate the I-cache for VmarMap-loaded child code; here it is a no-op.
}

/// On-screen TOWER QR diagnostic — aarch64-only (X13s has no serial). No framebuffer panic
/// renderer on this backend, so it is a no-op; the human-readable banner still prints.
pub fn render_qr_diag(_text: &[u8]) {}

/// One-shot TOWER QR diagnostic — aarch64-only. No-op on x86_64.
pub fn render_qr_diag_once(_text: &[u8]) {}

/// Current framebuffer geometry `(width, height, stride)`; zeros before [`set_framebuffer`].
pub fn fb_geometry() -> (u32, u32, u32) {
    kumo_fbcon::fb_geometry()
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct El0Report {
    pub entered: bool,
    pub syscalls: u32,
    pub ping_echo: u64,
    pub exit_code: u64,
}

pub fn build_user_tables(
    image: &UserImage<'_>,
    alloc: &mut dyn FnMut() -> Option<u64>,
) -> Result<u64, UserImageError> {
    userspace::build_user_tables(image, alloc)
}

pub fn run_el0_smoke(
    base: u64,
    stack_top: u64,
    stack_size: u64,
    alloc: &mut dyn FnMut() -> Option<u64>,
) -> Result<El0Report, UserImageError> {
    userspace::run_el0_smoke(base, stack_top, stack_size, alloc)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UserImageError {
    Unsupported,
    Empty,
    BadSegment,
    BadStack,
    OutOfFrames,
    ImageTooLarge,
    SegmentOutsideImageBlock,
    StackOutsideStackBlock,
}

/// Initial userspace execution context for scheduler-driven CPL3 entry.
///
/// The shared kernel names the register image `x` to keep one syscall-frame contract. AMD64
/// materializes x0..x14 as RDI, RSI, RDX, RCX, R8, R9, R10, R11, RAX, RBX, RBP, R12..R15.
/// `elr`, `spsr`, `sp_el0`, and `ttbr0` correspond to RIP, sanitized RFLAGS, RSP, and CR3.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct UserState {
    pub x: [u64; 31],
    pub elr: u64,
    pub spsr: u64,
    pub sp_el0: u64,
    pub ttbr0: u64,
}

/// Build the kernel context that enters `state` at CPL3 on its first dispatch.
pub fn user_entry_context(state: *const UserState, kernel_stack_top: usize) -> ThreadContext {
    #[cfg(target_os = "none")]
    let rip = {
        extern "C" {
            fn kumo_user_enter();
        }
        kumo_user_enter as *const () as usize as u64
    };
    #[cfg(not(target_os = "none"))]
    let rip = 0;

    ThreadContext {
        r12_entry: state as u64,
        r13_arg: kernel_stack_top as u64,
        rip,
        rsp: kernel_stack_top as u64,
        user: true,
        ..ThreadContext::default()
    }
}

/// Select the ring-0 entry stack for the next scheduled userspace thread.
pub fn set_user_kernel_stack(kernel_stack_top: usize) {
    #[cfg(target_os = "none")]
    gdt::set_kernel_stack(kernel_stack_top as u64);
    #[cfg(not(target_os = "none"))]
    let _ = kernel_stack_top;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UserLoadSegment<'a> {
    pub source: &'a [u8],
    pub virt_addr: u64,
    pub mem_size: u64,
    pub writable: bool,
    pub executable: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UserMapping {
    pub phys_base: u64,
    pub virt_addr: u64,
    pub len: u64,
    pub writable: bool,
    pub device: bool,
    pub uncached: bool,
    pub executable: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UserImage<'a> {
    pub entry: u64,
    pub stack_top: u64,
    pub stack_size: u64,
    /// Bootstrap handle passed to the process in RDI at entry.
    pub bootstrap: u64,
    pub segments: &'a [UserLoadSegment<'a>],
    /// Extra physical mappings (RAM, framebuffer, or MMIO), materialized as 4 KiB leaves.
    pub extra_mappings: &'a [UserMapping],
}

pub fn run_el0_image(
    image: UserImage<'_>,
    alloc: &mut dyn FnMut() -> Option<u64>,
) -> Result<El0Report, UserImageError> {
    userspace::run_el0_image(image, alloc)
}

pub fn set_svc_hook(hook: extern "C" fn(*mut u64)) {
    ring3::set_svc_hook(hook);
}

/// Register the containment hook for ring-3 CPU exceptions such as #PF, #UD, and #GP.
pub fn set_fault_hook(hook: extern "C" fn(u64, u64, u64, u64, u64, *const u64) -> !) {
    ring3::set_fault_hook(hook);
}

pub fn el0_exit(code: u64) -> ! {
    #[cfg(target_os = "none")]
    {
        ring3::resume(code)
    }
    #[cfg(not(target_os = "none"))]
    {
        let _ = code;
        halt()
    }
}

pub fn syscall_count() -> u32 {
    ring3::syscall_count()
}

/// Install the x86_64 IDT ("the Tower"): 32 CPU-exception vectors report through the j435 handler,
/// and 16 remapped legacy-PIC vectors route through the silent j436 IRQ path.
pub fn install_exception_vectors() {
    // j912: quiesce the legacy PICs first (remapped to 0x20/0x28, every line masked), so a
    // loader that left the BIOS PIC live cannot deliver IRQ0 as vector 8 once ring 3 sets IF.
    #[cfg(target_os = "none")]
    legacy_irq::quiesce();
    #[cfg(target_os = "none")]
    idt::install();
}

/// How many CPU exceptions the Tower has fielded — a boot-time liveness proof for the IDT.
pub fn exceptions_seen() -> u64 {
    #[cfg(target_os = "none")]
    {
        idt::exceptions_seen()
    }
    #[cfg(not(target_os = "none"))]
    {
        0
    }
}

/// How many interrupts have reached the dedicated bootstrap I/O APIC timer vector.
pub fn io_apic_timer_irq_count() -> u64 {
    io_apic::timer_interrupt_count()
}

/// Exercise the installed I/O APIC timer vector without applying its masked route.
pub fn probe_io_apic_timer_interrupt() {
    #[cfg(target_os = "none")]
    unsafe {
        core::arch::asm!(
            "int {vector}",
            vector = const io_apic::TIMER_VECTOR
        );
    }
}

/// Mask IRQ0 on the legacy PIC so the PIT stops delivering through vector 0x20 — a precondition for
/// unmasking the I/O APIC timer route so the timer is not delivered on two paths at once.
pub fn mask_pic_timer_source() {
    #[cfg(target_os = "none")]
    legacy_irq::mask_timer_source();
}

/// Wait (bounded) for the I/O APIC timer vector to reach `start + needed` controller-delivered
/// interrupts. The bound is a hang guard; the running local-APIC timer supplies the `hlt` beat.
pub fn wait_for_io_apic_timer_irqs(start: u64, needed: u64) -> u64 {
    #[cfg(target_os = "none")]
    {
        io_apic::wait_for_timer_interrupts(start, needed, 1 << 12)
    }
    #[cfg(not(target_os = "none"))]
    {
        let _ = start;
        needed
    }
}

/// A hook the local-APIC timer IRQ calls (after EOI) to drive preemptive scheduling. Raw
/// `extern "C" fn()` address; 0 means none. Mirrors the aarch64 spine's `PREEMPT_HOOK`.
static PREEMPT_HOOK: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Install the preemption hook (the scheduler tick). It runs in timer-IRQ context after the
/// local-APIC EOI and may context-switch.
pub fn set_preempt_hook(hook: extern "C" fn()) {
    PREEMPT_HOOK.store(hook as usize, core::sync::atomic::Ordering::Relaxed);
}

/// Stop calling the preemption hook (back to plain timer ticks).
pub fn clear_preempt_hook() {
    PREEMPT_HOOK.store(0, core::sync::atomic::Ordering::Relaxed);
}

/// Run the installed preemption hook, if any — called by the local-APIC timer ISR after EOI.
#[cfg(any(target_os = "none", test))]
pub(crate) fn run_preempt_hook() {
    let hook = PREEMPT_HOOK.load(core::sync::atomic::Ordering::Relaxed);
    if hook != 0 {
        // SAFETY: only ever set from `set_preempt_hook` with a real `extern "C" fn()`.
        let hook: extern "C" fn() = unsafe { core::mem::transmute(hook) };
        hook();
    }
}

/// The interrupt number the shared kernel knows the scheduler tick by: arm64's timer PPI, which
/// Sora binds its timer Interrupt object to. Below 32, so it is never taken for a device line.
#[cfg(any(target_os = "none", test))]
const TIMER_IRQ_KEY: u32 = 27;

static INTERRUPT_HOOK: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Install the hook that delivers IRQs to kernel Interrupt objects, sweeps timers and drains the
/// console (P9-a). It runs in the local-APIC timer IRQ after EOI and may context-switch.
pub fn set_interrupt_hook(hook: extern "C" fn(u32)) {
    INTERRUPT_HOOK.store(hook as usize, core::sync::atomic::Ordering::Relaxed);
}

/// Deliver one scheduler tick to the installed interrupt hook, if any.
#[cfg(any(target_os = "none", test))]
pub(crate) fn run_timer_interrupt_hook() {
    run_interrupt_hook(TIMER_IRQ_KEY);
}

/// Deliver one interrupt, by the kernel's IRQ number, to the installed hook, if any.
#[cfg(any(target_os = "none", test))]
pub(crate) fn run_interrupt_hook(irq: u32) {
    let hook = INTERRUPT_HOOK.load(core::sync::atomic::Ordering::Relaxed);
    if hook != 0 {
        // SAFETY: only ever set from `set_interrupt_hook` with a real `extern "C" fn(u32)`.
        let hook: extern "C" fn(u32) = unsafe { core::mem::transmute(hook) };
        hook(irq);
    }
}

/// What the current interrupt interrupted: CS and RIP from the hardware frame. Written on every
/// interrupt entry (single CPU, IF clear in the handler), read by the scheduler tick.
static INTERRUPTED_CS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static INTERRUPTED_RIP: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

#[cfg(any(target_os = "none", test))]
pub(crate) fn record_interrupted(cs: u64, rip: u64) {
    INTERRUPTED_CS.store(cs, core::sync::atomic::Ordering::Relaxed);
    INTERRUPTED_RIP.store(rip, core::sync::atomic::Ordering::Relaxed);
}

/// Which kind of thread was running at a fatal exception; mirrors the arm64 HAL's type so the
/// arch-generic kernel can install one hook for both backends.
#[repr(u64)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TowerThreadRole {
    #[default]
    Unknown = 0,
    Floor = 1,
    Sora = 2,
    Child = 3,
}

/// What the kernel knows at a fatal exception; mirrors the arm64 HAL's type.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TowerContext {
    pub thread_koid: u64,
    pub process_koid: u64,
    pub role: TowerThreadRole,
    pub switches: u64,
    pub stack_limit: u64,
    pub image_start: u64,
    pub image_end: u64,
}

/// Stub: the x86_64 exception report does not use the kernel's context yet — arm64 spine first.
pub fn set_tower_context_hook(_hook: extern "C" fn(u64) -> TowerContext) {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimerIrqReport {
    pub counter_hz: u64,
    pub period_hz: u64,
    pub irq: u32,
    pub distributor_base: u64,
    pub redistributor_base: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimerIrqError {
    BadPeriod,
    Unsupported,
    Calibration,
}

pub fn init_timer_interrupts(_dtb: u64, period_hz: u64) -> Result<TimerIrqReport, TimerIrqError> {
    let setup = legacy_irq::timer_setup(period_hz).ok_or(TimerIrqError::BadPeriod)?;
    #[cfg(target_os = "none")]
    {
        legacy_irq::initialize(setup);
        irq_unmask();
    }
    Ok(TimerIrqReport {
        counter_hz: setup.input_hz,
        period_hz: setup.actual_hz,
        irq: 0,
        distributor_base: 0,
        redistributor_base: 0,
    })
}

pub fn timer_irq_count() -> u64 {
    legacy_irq::count()
}

/// Parity stub for the aarch64 GIC/TIMER heartbeat-failure probe (J472). The x86 timer
/// gate is PIC/PIT → IO APIC → local APIC; there is no GICv3 virtual-timer delivery
/// chain to snapshot, so the report is a fixed not-applicable line. The shared Stage-A
/// text only calls it on the aarch64 path; the symbol exists so `kumo_hal::active`
/// resolves identically under either backend. — PLOVER 2026-07-22
pub struct GicTimerGateReport {
    text: &'static str,
}

impl GicTimerGateReport {
    pub fn as_str(&self) -> &str {
        self.text
    }
}

pub fn gic_timer_gate_report(_seen: u64) -> GicTimerGateReport {
    GicTimerGateReport {
        text: "GIC / TIMER        Probe      n/a (x86_64 timer gate is PIC/APIC)\n",
    }
}

pub fn wait_for_timer_irqs(_start: u64, needed: u64, _timeout_ns: u64) -> u64 {
    #[cfg(target_os = "none")]
    {
        // The PIT is the first live x86 clock, so this proof has no independent deadline yet;
        // TSC/HPET calibration will make `timeout_ns` enforceable with the APIC timer lane.
        // HLT keeps the successful path idle between ticks. — KESTREL 2026-07-14
        legacy_irq::wait(_start, needed)
    }
    #[cfg(not(target_os = "none"))]
    {
        needed
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LocalTimerReport {
    pub counter_hz: u64,
    pub period_hz: u64,
    pub vector: u32,
}

pub fn init_local_timer_from_reference(
    reference_hz: u64,
    period_hz: u64,
) -> Result<LocalTimerReport, TimerIrqError> {
    if reference_hz == 0 || period_hz == 0 {
        return Err(TimerIrqError::BadPeriod);
    }
    #[cfg(target_os = "none")]
    let setup = local_apic::initialize(reference_hz, period_hz).map_err(|err| match err {
        local_apic::Error::Unsupported => TimerIrqError::Unsupported,
        local_apic::Error::Calibration => TimerIrqError::Calibration,
    })?;
    #[cfg(not(target_os = "none"))]
    let setup = local_apic::TimerSetup {
        counter_hz: reference_hz,
        period_hz,
        initial_count: 1,
    };
    Ok(LocalTimerReport {
        counter_hz: setup.counter_hz,
        period_hz: setup.period_hz,
        vector: u32::from(local_apic::TIMER_VECTOR),
    })
}

pub fn local_timer_irq_count() -> u64 {
    local_apic::count()
}

pub fn wait_for_local_timer_irqs(_start: u64, needed: u64) -> u64 {
    #[cfg(target_os = "none")]
    {
        local_apic::wait(_start, needed)
    }
    #[cfg(not(target_os = "none"))]
    {
        needed
    }
}

pub fn irq_unmask() {
    #[cfg(target_os = "none")]
    unsafe {
        core::arch::asm!("sti", options(nomem, nostack));
    }
}

/// Stub: the x86_64 physmap console migration lands with its paging slice.
pub fn console_use_physmap() {}

/// Where the kernel's map shows physical memory (j912, PLAN/026 U2): the x86 kernel CR3 identity-
/// maps RAM below the userspace window (PML4[0]), and every process CR3 shares that half, so a
/// frame's kernel address is its physical address. arm64 answers with its TTBR1 physmap.
pub const KERNEL_PHYSMAP_BASE: u64 = 0;

/// Read bytes from a physical address into `dest` through the identity map. Before j912 this
/// was an empty stub, so every VMO read through it returned zeros (Sora saw a blank initrd).
#[cfg(target_os = "none")]
pub fn read_phys(phys: u64, dest: &mut [u8]) {
    let src = (KERNEL_PHYSMAP_BASE + phys) as *const u8;
    unsafe { core::ptr::copy_nonoverlapping(src, dest.as_mut_ptr(), dest.len()) };
}

#[cfg(not(target_os = "none"))]
pub fn read_phys(_phys: u64, _dest: &mut [u8]) {}

// ---- x86 user page-table primitives -------------------------------------------------

pub fn user_page_desc(executable: bool, writable: bool) -> u64 {
    paging::user_page_desc(executable, writable)
}

pub fn user_device_page_desc(writable: bool) -> u64 {
    paging::user_device_page_desc(writable)
}

pub fn user_nc_page_desc(writable: bool) -> u64 {
    paging::user_nc_page_desc(writable)
}

/// Map one 4 KiB leaf in an x86 process page-table root.
///
/// # Safety
/// `root`, `pa`, and frames returned by `alloc` must be identity-accessible writable RAM.
pub unsafe fn map_user_page(
    root: u64,
    va: u64,
    pa: u64,
    desc: u64,
    alloc: &mut dyn FnMut() -> Option<u64>,
    tables: &mut usize,
) -> Result<(), ()> {
    unsafe { paging::map_user_page(root, va, pa, desc, alloc, tables) }
}

/// Clear the 4 KiB user leaves covering `[va, va + len)` and flush the TLB.
///
/// # Safety
/// `root` must identify a live, identity-accessible PML4; the range must lie in its user space.
pub unsafe fn unmap_user_span(root: u64, va: u64, len: u64) -> Result<(), ()> {
    unsafe { paging::unmap_user_span(root, va, len) }
}

/// Map a 2 MiB device window using page-granular uncached user leaves.
///
/// # Safety
/// `root`, `pa`, and frames returned by `alloc` must be identity-accessible writable RAM.
pub unsafe fn map_user_device_block(
    root: u64,
    va: u64,
    pa: u64,
    nc: bool,
    writable: bool,
    alloc: &mut dyn FnMut() -> Option<u64>,
    tables: &mut usize,
) -> Result<(), ()> {
    unsafe { paging::map_user_device_block(root, va, pa, nc, writable, alloc, tables) }
}

pub fn read_ttbr0() -> u64 {
    paging::read_root()
}

/// # Safety
/// `root` must identify a live, identity-accessible x86 PML4.
pub unsafe fn set_ttbr0(root: u64) {
    unsafe { paging::set_root(root) };
}

/// Arch-neutral name the kernel uses to switch the user address-space root (CR3 here).
///
/// # Safety
/// `root` must identify a live, identity-accessible x86 PML4.
pub unsafe fn set_user_aspace_root(root: u64) {
    unsafe { paging::set_root(root) };
}

/// Arch-neutral name the kernel uses to read the current user address-space root (CR3 here).
pub fn read_user_aspace_root() -> u64 {
    paging::read_root()
}

/// x86_64 has no ASID field in CR3; AX1's per-address-space ASIDs are AArch64-only
/// (PCIDs are out of scope).
pub fn asid_width() -> u8 {
    0
}

/// x86_64 roots own no ASID, so there is nothing to retire.
pub fn retire_user_aspace(_root: u64) -> bool {
    true
}

/// x86_64 invalidation is the CR3 switch performed by the paging backend.
pub fn invalidate_user_aspace(_root: u64) {}

pub fn halt() -> ! {
    loop {
        #[cfg(target_os = "none")]
        unsafe {
            core::arch::asm!("cli; hlt", options(nomem, nostack));
        }
        core::hint::spin_loop();
    }
}

pub fn spin_once() {
    core::hint::spin_loop();
}

pub fn configure_tlmm_gpio_interrupt(_pin: u32, _flags: u32, _irq_key: u32) -> bool {
    false
}

/// Reset the machine: the register the FADT names, then the one every PC chipset has, then the
/// keyboard controller's line. Returns if it is still running after all three.
pub fn system_reset() {
    #[cfg(target_os = "none")]
    unsafe {
        if let Some((port, value)) = power::reset() {
            serial::outb(port, value);
            power::wait_for_the_end();
        }
        serial::outb(0xcf9, 0x06);
        power::wait_for_the_end();
        serial::outb(0x64, 0xfe);
        power::wait_for_the_end();
    }
}

/// Wait until COM1 has sent everything, for at most 100 ms.
pub fn console_drain() {
    #[cfg(target_os = "none")]
    serial::drain();
}

/// Whether the interrupt being handled landed in ring 3: the safety predicate for preemption (see
/// the arm64 backend). Kernel code reached by `int 0x80` runs with IF clear, so a tick never
/// interrupts it; ring 0 here is the boot floor.
pub fn interrupted_at_el0() -> bool {
    INTERRUPTED_CS.load(core::sync::atomic::Ordering::Relaxed) & 3 == 3
}

/// j881: the boot CPU census's PC sample, the RIP the current interrupt landed on.
pub fn interrupted_pc() -> u64 {
    INTERRUPTED_RIP.load(core::sync::atomic::Ordering::Relaxed)
}

/// Run `f` with maskable interrupts off, restoring the caller's interrupt flag afterwards.
pub fn without_interrupts<R>(f: impl FnOnce() -> R) -> R {
    #[cfg(target_os = "none")]
    {
        let flags: u64;
        unsafe {
            core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags);
        }
        let result = f();
        if flags & (1 << 9) != 0 {
            unsafe { core::arch::asm!("sti") };
        }
        result
    }
    #[cfg(not(target_os = "none"))]
    {
        f()
    }
}

/// Sleep until the next interrupt unless `busy`, and return with interrupts on. The boot floor's
/// idle: it gives a hypervisor its CPU back. `busy` runs with interrupts masked and STI holds them
/// off until HLT has started, so work an interrupt queues is either seen here or ends the sleep.
pub fn wait_for_interrupt_unless(busy: impl FnOnce() -> bool) {
    #[cfg(target_os = "none")]
    unsafe {
        core::arch::asm!("cli", options(nostack));
        if busy() {
            core::arch::asm!("sti", options(nostack));
        } else {
            core::arch::asm!("sti", "hlt", options(nostack));
        }
    }
    #[cfg(not(target_os = "none"))]
    let _ = busy();
}

/// Enter ACPI's soft-off state. Returns if the tables did not say how, or it did not work.
pub fn system_off() {
    #[cfg(target_os = "none")]
    if let Some(off) = power::soft_off() {
        const SLEEP_TYPE: u16 = 7 << 10;
        const SLEEP_ENABLE: u16 = 1 << 13;
        for (port, kind) in off.ports.into_iter().zip(off.types) {
            if port != 0 {
                unsafe {
                    let rest = power::inw(port) & !(SLEEP_TYPE | SLEEP_ENABLE);
                    power::outw(port, rest | u16::from(kind) << 10 | SLEEP_ENABLE);
                }
            }
        }
        power::wait_for_the_end();
    }
}

/// Remember how `report` says this machine is switched off and reset.
pub fn set_acpi_power(report: AcpiPowerReport) {
    #[cfg(target_os = "none")]
    power::set(report);
    #[cfg(not(target_os = "none"))]
    let _ = report;
}

#[cfg(target_os = "none")]
mod power {
    use super::{AcpiPowerReport, AcpiSoftOff};
    use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

    // Ports in the low half, the PM1a one lowest, and their sleep types above; 0 = unknown.
    static SOFT_OFF: AtomicU64 = AtomicU64::new(0);
    // The port, and the value above it; 0 = unknown.
    static RESET: AtomicU32 = AtomicU32::new(0);

    pub fn set(report: AcpiPowerReport) {
        let off = report.soft_off.map_or(0, |off| {
            u64::from(off.ports[0])
                | u64::from(off.ports[1]) << 16
                | u64::from(off.types[0]) << 32
                | u64::from(off.types[1]) << 40
        });
        SOFT_OFF.store(off, Ordering::Relaxed);
        let reset = report
            .reset
            .map_or(0, |(port, value)| u32::from(port) | u32::from(value) << 16);
        RESET.store(reset, Ordering::Relaxed);
    }

    pub fn soft_off() -> Option<AcpiSoftOff> {
        let off = SOFT_OFF.load(Ordering::Relaxed);
        (off != 0).then_some(AcpiSoftOff {
            ports: [off as u16, (off >> 16) as u16],
            types: [(off >> 32) as u8, (off >> 40) as u8],
        })
    }

    pub fn reset() -> Option<(u16, u8)> {
        let reset = RESET.load(Ordering::Relaxed);
        (reset != 0).then_some((reset as u16, (reset >> 16) as u8))
    }

    /// The write that ends the machine may take effect a little later, above all under a VMM.
    pub fn wait_for_the_end() {
        let begin = super::monotonic_nanos();
        while super::monotonic_nanos().wrapping_sub(begin) < 1_000_000_000 {
            core::hint::spin_loop();
        }
    }

    pub unsafe fn inw(port: u16) -> u16 {
        let value: u16;
        unsafe {
            core::arch::asm!("in ax, dx", out("ax") value, in("dx") port,
                options(nostack, nomem, preserves_flags));
        }
        value
    }

    pub unsafe fn outw(port: u16, value: u16) {
        unsafe {
            core::arch::asm!("out dx, ax", in("dx") port, in("ax") value,
                options(nostack, nomem, preserves_flags));
        }
    }
}

/// Stop this CPU: mask interrupts, then park in `hlt`.
#[cfg(target_os = "none")]
pub fn halt_cpu() -> ! {
    unsafe {
        core::arch::asm!("cli", options(nostack, nomem));
        loop {
            core::arch::asm!("hlt", options(nostack, nomem));
        }
    }
}

#[cfg(not(target_os = "none"))]
pub fn halt_cpu() -> ! {
    loop {
        core::hint::spin_loop();
    }
}

/// Accept a device interrupt line. x86 lines are message-signalled ([`msi`]), and the arch-generic
/// kernel keeps the arm64 names. Any other line is refused: nothing would ever deliver it.
#[cfg(target_os = "none")]
pub fn configure_spi_interrupt(irq: u32) -> bool {
    msi::configure(irq)
}

#[cfg(target_os = "none")]
pub fn mask_spi_interrupt(irq: u32) -> bool {
    msi::mask(irq)
}

/// Unmask a line its driver has serviced; a message that arrived meanwhile is raised again.
#[cfg(target_os = "none")]
pub fn unmask_spi_interrupt(irq: u32) -> bool {
    msi::unmask(irq)
}

/// Host builds of the kernel exercise its bindings with arm64 line numbers, as on that backend.
#[cfg(not(target_os = "none"))]
pub fn configure_spi_interrupt(_irq: u32) -> bool {
    true
}

#[cfg(not(target_os = "none"))]
pub fn mask_spi_interrupt(_irq: u32) -> bool {
    true
}

#[cfg(not(target_os = "none"))]
pub fn unmask_spi_interrupt(_irq: u32) -> bool {
    true
}

pub fn configure_i2c21_tlmm_pinctrl_from_dtb(_dtb: u64) -> Option<usize> {
    None
}

/// SMMU register window, mirrored from the aarch64 backend so arch-generic kernel code names one
/// type. There is no MMU-500 on the x86 backend; SMMU discovery is aarch64/X13s-only.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AppsSmmuTopology {
    pub base: u64,
    pub length: u64,
}

pub fn smmu_apps_discover_from_dtb(_dtb: u64) -> Option<AppsSmmuTopology> {
    None
}

/// Device power units (DESIGN/020), mirrored from the aarch64 backend so arch-generic kernel code
/// names one set of types. The x86 backend has no power-unit table: every unit is absent, so the
/// device power syscalls answer `NotSupported` and the mint guard never blocks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DevicePowerUnitInfo {
    pub name: &'static str,
    pub aperture_base: u64,
    pub aperture_len: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PowerStep {
    Repair,
    IdleAck,
    Idle,
}

impl PowerStep {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Repair => "repair",
            Self::IdleAck => "idle-ack",
            Self::Idle => "idle",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DevicePowerUpOutcome {
    AlreadyUp,
    Raised { repair_ns: u64, idle_ns: u64 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DevicePowerError {
    NoUnit,
    PllMismatch { hz: u64 },
    Timeout { step: PowerStep },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DevicePowerReadout {
    pub powered: bool,
    pub repair_done: bool,
    pub bus_idle: bool,
    pub bus_idle_requested: bool,
    pub clock_at_boot_rate: bool,
    pub aperture_ready: bool,
    pub pmu: [u32; 6],
    pub cru: [u32; 8],
}

pub fn device_power_unit(_dtb: u64, _aperture_base: u64) -> Option<DevicePowerUnitInfo> {
    None
}

pub fn device_mmio_read_only(_base: u64, _len: u64) -> bool {
    false
}
pub fn device_register_window(_base: u64) -> Option<u64> {
    None
}
pub fn device_register_valid(_base: u64, _index: u32, _value: u32) -> bool {
    false
}
pub fn device_register_write(_dtb: u64, _base: u64, _index: u32, _value: u32) -> Option<bool> {
    None
}

pub fn device_reset_unit(_dtb: u64, _base: u64) -> Option<(u64, u32)> {
    None
}
pub fn device_reset_set(_dtb: u64, _base: u64, _line: u32, _asserted: bool) -> bool {
    false
}

pub fn device_power_up(
    _dtb: u64,
    _aperture_base: u64,
) -> Result<DevicePowerUpOutcome, DevicePowerError> {
    Err(DevicePowerError::NoUnit)
}

pub fn device_power_status(_dtb: u64, _aperture_base: u64) -> Option<DevicePowerReadout> {
    None
}

pub fn device_aperture_blocked(_dtb: u64, _phys_base: u64, _len: u64) -> bool {
    false
}

pub fn mask_tlmm_gpio_interrupt(_irq_key: u32) -> bool {
    false
}

pub fn complete_tlmm_gpio_interrupt(_irq_key: u32) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_iommu_detach_cannot_authorize_releasing_memory() {
        for kind in [0, 1, u32::MAX] {
            assert!(!iommu_destroy_device_context(kind, 0, u32::MAX));
        }
    }
    use core::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn uart_status_needs_a_waiting_byte_and_a_present_port() {
        assert!(uart_has_byte(0x61));
        assert!(!uart_has_byte(0x60));
        assert!(!uart_has_byte(0xff));
    }

    #[test]
    fn tsc_ticks_become_nanoseconds_without_overflow() {
        assert_eq!(ticks_to_nanos(5, 0), 0);
        assert_eq!(ticks_to_nanos(2_208_000_000, 2_208_000_000), 1_000_000_000);
        // Ten years at 5 GHz: the product needs more than 64 bits.
        let seconds = 10 * 365 * 86_400;
        assert_eq!(
            ticks_to_nanos(seconds * 5_000_000_000, 5_000_000_000),
            seconds * 1_000_000_000
        );
        assert_eq!(ticks_to_nanos(u64::MAX, 1), u64::MAX);
    }

    #[test]
    fn interrupted_ring_comes_from_the_recorded_code_segment() {
        record_interrupted(0x23, 0x8000_0000_1234);
        assert!(interrupted_at_el0());
        assert_eq!(interrupted_pc(), 0x8000_0000_1234);
        record_interrupted(0x08, 0x0100_0000);
        assert!(!interrupted_at_el0());
    }

    #[test]
    fn timer_tick_reaches_the_interrupt_hook_as_the_timer_key() {
        static SEEN: AtomicU64 = AtomicU64::new(0);
        extern "C" fn hook(irq: u32) {
            SEEN.store(u64::from(irq), Ordering::Relaxed);
        }
        set_interrupt_hook(hook);
        run_timer_interrupt_hook();
        assert_eq!(SEEN.load(Ordering::Relaxed), 27);
    }

    #[test]
    fn reports_arch_name() {
        assert_eq!(arch_name(), "x86_64");
    }

    #[test]
    fn kernel_map_plan_uses_one_page_directory_per_gib() {
        assert_eq!(
            kernel_map_plan(KERNEL_PAGE_1G),
            Some(KernelMapPlan {
                top: KERNEL_MIN_MAP_TOP,
                page_directories: 4,
                tables: 6,
            })
        );
        assert_eq!(
            kernel_map_plan(32 * KERNEL_PAGE_1G),
            Some(KernelMapPlan {
                top: 32 * KERNEL_PAGE_1G,
                page_directories: 32,
                tables: 34,
            })
        );
        assert_eq!(
            kernel_map_plan(KERNEL_MAP_LIMIT).unwrap().tables,
            KERNEL_TABLE_ENTRIES + 2
        );
        assert_eq!(kernel_map_plan(KERNEL_MAP_LIMIT + 1), None);
    }

    #[test]
    fn kernel_leaf_policy_is_wx_and_uncaches_devices() {
        let kernel_ram = kernel_leaf_flags(true, false, true);
        assert_eq!(kernel_ram & KERNEL_PAGE_NO_EXECUTE, 0);
        assert_eq!(
            kernel_ram & (KERNEL_PAGE_WRITE_THROUGH | KERNEL_PAGE_CACHE_DISABLE),
            0
        );

        let ordinary_ram = kernel_leaf_flags(true, false, false);
        assert_ne!(ordinary_ram & KERNEL_PAGE_NO_EXECUTE, 0);
        assert_eq!(ordinary_ram & KERNEL_PAGE_CACHE_DISABLE, 0);

        for device in [
            kernel_leaf_flags(false, false, false),
            kernel_leaf_flags(true, true, false),
        ] {
            assert_ne!(device & KERNEL_PAGE_NO_EXECUTE, 0);
            assert_eq!(
                device & (KERNEL_PAGE_WRITE_THROUGH | KERNEL_PAGE_CACHE_DISABLE),
                KERNEL_PAGE_WRITE_THROUGH | KERNEL_PAGE_CACHE_DISABLE
            );
        }
    }

    #[test]
    fn framebuffer_pat_entry_is_write_combining_and_the_rest_are_kept() {
        // The power-on/firmware layout: WB WT UC- UC WB WT UC- UC.
        let reset = 0x0007_0406_0007_0406;
        assert_eq!(pat_with_framebuffer_wc(reset), 0x0007_0401_0007_0406);
        assert_eq!(
            pat_with_framebuffer_wc(reset) & 0xffff_ffff,
            reset & 0xffff_ffff
        );
        assert_eq!(pat_with_framebuffer_wc(u64::MAX) >> 32 & 0xff, PAT_TYPE_WC);

        // Index 4 = PAT bit set, PCD and PWT clear, in both leaf encodings.
        for (large, pat_bit) in [(true, KERNEL_PAGE_PAT_LARGE), (false, KERNEL_PAGE_PAT_4K)] {
            let flags = framebuffer_wc_flags(large);
            assert_ne!(flags & pat_bit, 0);
            assert_eq!(
                flags & (KERNEL_PAGE_WRITE_THROUGH | KERNEL_PAGE_CACHE_DISABLE),
                0
            );
            assert_ne!(flags & KERNEL_PAGE_NO_EXECUTE, 0);
            // Bit 7 is PS in a 2 MiB leaf but PAT in a 4 KiB one; bit 12 is PAT only when large.
            assert_ne!(flags & KERNEL_PAGE_PS, 0);
            assert_eq!(flags & KERNEL_PAGE_PAT_LARGE != 0, large);
        }
    }

    #[test]
    fn framebuffer_leaves_split_only_where_the_aperture_ends_inside_them() {
        // OVMF q35: 1280x800x4 at 2 GiB = 0x3e_8000 bytes, so one full leaf and one partial.
        let (start, span) = framebuffer_pages(0x8000_0000, 1280 * 800 * 4);
        assert_eq!((start, span), (0x8000_0000, 0x3e_8000));
        let top = KERNEL_MIN_MAP_TOP;
        assert_eq!(
            framebuffer_cover(0x8000_0000, start, span),
            FramebufferCover::Full
        );
        assert_eq!(
            framebuffer_cover(0x8020_0000, start, span),
            FramebufferCover::Partial
        );
        assert_eq!(
            framebuffer_cover(0x8040_0000, start, span),
            FramebufferCover::None
        );
        assert_eq!(
            framebuffer_cover(0x7fe0_0000, start, span),
            FramebufferCover::None
        );
        assert_eq!(framebuffer_split_tables(top, start, span), 1);

        // A 1080p aperture starting mid-leaf and ending mid-leaf costs two tables.
        let (start, span) = framebuffer_pages(0x9010_0000, 1920 * 1080 * 4);
        assert_eq!(framebuffer_split_tables(top, start, span), 2);
        // A small framebuffer inside one leaf costs one; an aligned whole leaf costs none.
        assert_eq!(framebuffer_split_tables(top, 0x9000_0000, 0x1000), 1);
        assert_eq!(
            framebuffer_split_tables(top, 0x9000_0000, KERNEL_PAGE_2M),
            0
        );
        // No framebuffer, or one above the mapped top, costs nothing.
        assert_eq!(framebuffer_split_tables(top, 0, 0), 0);
        assert_eq!(framebuffer_split_tables(top, top + 0x1000, 0x1000), 0);
        // The byte length rounds up to whole pages.
        assert_eq!(framebuffer_pages(0x9000_0000, 1), (0x9000_0000, 0x1000));
    }

    #[test]
    fn thread_context_layout_matches_switch_assembly() {
        assert_eq!(core::mem::offset_of!(ThreadContext, r12_entry), 0);
        assert_eq!(core::mem::offset_of!(ThreadContext, r13_arg), 8);
        assert_eq!(core::mem::offset_of!(ThreadContext, rbx), 16);
        assert_eq!(core::mem::offset_of!(ThreadContext, r14), 24);
        assert_eq!(core::mem::offset_of!(ThreadContext, r15), 32);
        assert_eq!(core::mem::offset_of!(ThreadContext, rbp), 40);
        assert_eq!(core::mem::offset_of!(ThreadContext, rip), 48);
        assert_eq!(core::mem::offset_of!(ThreadContext, rsp), 56);
        assert_eq!(core::mem::offset_of!(ThreadContext, xstate), 64);
        assert_eq!(core::mem::offset_of!(ThreadContext, user), 896);
        assert_eq!(core::mem::align_of::<ThreadContext>(), 64);
        assert_eq!(core::mem::size_of::<ThreadContext>(), 960);
    }

    #[test]
    fn fresh_thread_xstate_supports_fx_fallback_and_xsave_init() {
        let context = ThreadContext::default();
        assert_eq!(&context.xstate.bytes[..2], &0x037fu16.to_le_bytes());
        assert_eq!(&context.xstate.bytes[24..28], &0x1f80u32.to_le_bytes());
        assert!(context.xstate.bytes[28..].iter().all(|&byte| byte == 0));
    }

    #[test]
    fn fresh_thread_context_retains_entry_argument_and_stack() {
        let context = ThreadContext::new(0x1234, 0x5678, 0x9000, false);
        assert_eq!(context.entry(), 0x1234);
        assert_eq!(context.arg(), 0x5678);
        assert_eq!(context.stack_top(), 0x9000);
        assert!(!context.is_user());
        assert_eq!(context.rip, 0, "host trampoline is deliberately absent");
    }

    #[test]
    fn user_context_layout_matches_entry_assembly() {
        let state = UserState {
            x: [0; 31],
            elr: 0x8000_1234,
            spsr: 0,
            sp_el0: 0x1000_0000_0000,
            ttbr0: 0x2000,
        };
        assert_eq!(core::mem::offset_of!(UserState, elr), 248);
        assert_eq!(core::mem::offset_of!(UserState, spsr), 256);
        assert_eq!(core::mem::offset_of!(UserState, sp_el0), 264);
        assert_eq!(core::mem::offset_of!(UserState, ttbr0), 272);
        assert_eq!(core::mem::size_of::<UserState>(), 280);

        let context = user_entry_context(&state, 0x9000);
        assert_eq!(context.entry(), &state as *const UserState as u64);
        assert_eq!(context.arg(), 0x9000);
        assert_eq!(context.stack_top(), 0x9000);
        assert!(context.is_user());
        assert_eq!(
            context.rip, 0,
            "host user trampoline is deliberately absent"
        );
    }

    static PROBE: AtomicU64 = AtomicU64::new(0);

    extern "C" fn probe() {
        PROBE.fetch_add(1, Ordering::Relaxed);
    }

    #[test]
    fn preempt_hook_runs_only_while_installed() {
        // No hook installed -> running it does nothing.
        PROBE.store(0, Ordering::Relaxed);
        clear_preempt_hook();
        run_preempt_hook();
        assert_eq!(PROBE.load(Ordering::Relaxed), 0);

        // Installed -> each run fires it exactly once.
        set_preempt_hook(probe);
        run_preempt_hook();
        run_preempt_hook();
        assert_eq!(PROBE.load(Ordering::Relaxed), 2);

        // Cleared -> stops firing.
        clear_preempt_hook();
        run_preempt_hook();
        assert_eq!(PROBE.load(Ordering::Relaxed), 2);
    }
}

pub fn iommu_init(_kind: u32, _phys_base: u64, _len: u64) -> bool {
    false
}

pub fn iommu_create_device_context(
    _kind: u32,
    _phys_base: u64,
    _stream_id: u32,
    _pgd_phys: u64,
) -> bool {
    false
}

/// No detach/drain proof is implemented. Callers must retain reachable memory. — KESTREL
pub fn iommu_destroy_device_context(_kind: u32, _phys_base: u64, _stream_id: u32) -> bool {
    false
}

pub fn iommu_map_device_page(
    _kind: u32,
    _phys_base: u64,
    _stream_id: u32,
    _pgd_phys: u64,
    _iova: u64,
    _phys: u64,
    _rights: u32,
) -> bool {
    false
}

pub fn iommu_unmap_device_range(
    _kind: u32,
    _phys_base: u64,
    _stream_id: u32,
    _pgd_phys: u64,
    _iova: u64,
    _len: u64,
) -> bool {
    false
}
