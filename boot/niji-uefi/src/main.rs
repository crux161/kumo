#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]
#![deny(unsafe_op_in_unsafe_fn)]
//j932
//j933
//j934
//J947_r13_001
//J971_r37_010

//! Nijigumo's UEFI front-end (`BOOTAA64.EFI`).
//!
//! This app discovers the machine over UEFI Boot Services (GOP framebuffer, the
//! staged device tree, the firmware memory map), loads the KUMO kernel ELF (and an
//! optional initrd) from the EFI System Partition, assembles and validates the
//! `kumo_abi::BootInfo` handoff, then **exits boot services and jumps to Ziwei**
//! (the kernel `_start`) with `x0` holding the `BootInfo` pointer.
//!
//! Boot-log honesty rule (Guidance 002 §1): every reported line carries real
//! values; an absent device prints `absent`; nothing is faked. All UEFI-console
//! output happens *before* ExitBootServices, so it is visible on a board whose
//! only console is the firmware's (e.g. the X13s); after the jump the kernel's own
//! Stage-A console takes over.
//!
//! The EFI bindings are hand-rolled (no external `uefi` crate) to keep the
//! bootloader dependency-light and auditable; only the protocol members Nijigumo
//! calls are typed, the rest of each service table is opaque pointers so the field
//! offsets stay correct.

#[cfg(feature = "ax88-oracle")]
mod ax88_oracle;
#[cfg(feature = "nvme-oracle")]
mod nvme_oracle;

extern crate alloc;

use core::ffi::c_void;
use core::fmt;
use core::mem::{size_of, MaybeUninit};
#[cfg(not(test))]
use core::panic::PanicInfo;
use core::ptr;

use kumo_abi::{BootInfo, Framebuffer, FramebufferFormat, MemRegion, Range, RawSlice};
use niji_loader::elf::parse_elf64;
#[cfg(target_arch = "aarch64")]
use niji_loader::elf::EM_AARCH64 as KERNEL_MACHINE;
#[cfg(target_arch = "x86_64")]
use niji_loader::elf::EM_X86_64 as KERNEL_MACHINE;
use niji_loader::{summarize_platform, validate_boot_info};
use niji_uefi::{
    build_boot_info, choose_gop_mode, effective_pixel_format, efi_memory_type,
    efi_memory_type_is_firmware_owned, efi_pixel_format, fdt_total_size, framebuffer_from_gop,
    is_fdt_magic, is_plausible_firmware_pointer, mem_region_kind_from_efi, parse_pl011_console,
    reserved_framebuffer_span, BootConfig, GopChoice, GopMode, UefiHandoffSeed, GOP_FALLBACK_MAX,
};

pub type EfiHandle = *mut c_void;
pub type EfiStatus = usize;

const EFI_SUCCESS: EfiStatus = 0;
const EFI_FILE_MODE_READ: u64 = 0x0000_0000_0000_0001;
const EFI_PAGE_SIZE: u64 = 4096;
const EFI_ALLOCATE_ANY_PAGES: u32 = 0;
/// `AllocateAddress`: the x86 kernel is identity-linked at a fixed physical address (PLAN/025).
#[cfg(target_arch = "x86_64")]
const EFI_ALLOCATE_ADDRESS: u32 = 2;
const MAX_DTB_BYTES: u64 = 16 * 1024 * 1024;

/// Staged asset paths on the ESP (backslash-separated, as UEFI expects).
/// One image stages at most one DTB; the loader probes each known board path in order and
/// takes the first that exists (PLAN_VII R1 added the RK3588 entry). — CORVUS
const DTB_ESP_PATHS: &[&str] = &[
    "\\EFI\\KUMO\\dtb\\qcom\\sc8280xp-lenovo-thinkpad-x13s.dtb",
    "\\EFI\\KUMO\\dtb\\rockchip\\rk3588-orangepi-5-plus.dtb",
];
const KERNEL_ESP_PATH: &str = "\\EFI\\KUMO\\kernel\\kumo-kernel.elf";
const INITRD_ESP_PATH: &str = "\\EFI\\KUMO\\initrd.img";
/// The staged boot manifest ([`BootConfig`]). The imager writes one per target image; the loader
/// consumes its fixed-size `board` and optional `console-uart` policy, but still resolves the
/// kernel/initrd/DTB from the constants above. Migrating those path reads to the manifest is a
/// later slice. — KESTREL 2026-07-17
const BOOT_CONFIG_ESP_PATH: &str = "\\EFI\\KUMO\\nijigumo.conf";

// === EFI GUIDs ===============================================================

#[repr(C)]
#[derive(PartialEq, Eq)]
struct EfiGuid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const fn guid(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> EfiGuid {
    EfiGuid {
        data1,
        data2,
        data3,
        data4,
    }
}

const GRAPHICS_OUTPUT_GUID: EfiGuid = guid(
    0x9042_a9de,
    0x23dc,
    0x4a38,
    [0x96, 0xfb, 0x7a, 0xde, 0xd0, 0x80, 0x51, 0x6a],
);
const DXE_SERVICES_GUID: EfiGuid = guid(
    0x05ad_34ba,
    0x6f02,
    0x4214,
    [0x95, 0x2e, 0x4d, 0xa0, 0x39, 0x8e, 0x2b, 0xb9],
);
const LOADED_IMAGE_GUID: EfiGuid = guid(
    0x5b1b_31a1,
    0x9562,
    0x11d2,
    [0x8e, 0x3f, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
);
const SIMPLE_FS_GUID: EfiGuid = guid(
    0x964e_5b22,
    0x6459,
    0x11d2,
    [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
);
/// `EFI_DTB_TABLE_GUID` — the firmware exposes the active flattened device tree as a
/// configuration-table entry under this GUID (the Raspberry Pi pftf/EDK2 firmware does this;
/// it is also what the Linux EFI stub consumes). Lets us recover a DTB on platforms that ship
/// none on the ESP (Pi 5, generic UEFI), while x13s keeps its bundled, newer ESP DTB.
const EFI_DTB_TABLE_GUID: EfiGuid = guid(
    0xb1b6_21d5,
    0xf19c,
    0x41a5,
    [0x83, 0x0b, 0xd9, 0x15, 0x2c, 0x69, 0xaa, 0xe0],
);
/// `EFI_ACPI_20_TABLE_GUID` — the ACPI 2.0+ RSDP in the configuration table.
#[cfg(target_arch = "x86_64")]
const EFI_ACPI_20_TABLE_GUID: EfiGuid = guid(
    0x8868_e871,
    0xe4f1,
    0x11d3,
    [0xbc, 0x22, 0x00, 0x80, 0xc7, 0x3c, 0x88, 0x81],
);
/// `ACPI_TABLE_GUID` — the ACPI 1.0 RSDP, used only when no 2.0 entry exists.
#[cfg(target_arch = "x86_64")]
const EFI_ACPI_10_TABLE_GUID: EfiGuid = guid(
    0xeb9d_2d30,
    0x2d88,
    0x11d3,
    [0x9a, 0x16, 0x00, 0x90, 0x27, 0x3f, 0xc1, 0x4d],
);
/// `EFI_PXE_BASE_CODE_PROTOCOL_GUID` — present on the device handle of an image the firmware
/// downloaded over PXE. It is how a netbooted loader reaches the TFTP server it came from, which
/// is the only way to fetch the remaining payloads: a PXE-booted image has no ESP filesystem.
const PXE_BASE_CODE_GUID: EfiGuid = guid(
    0x03c4_e603,
    0xac28,
    0x11d3,
    [0x9a, 0x2d, 0x00, 0x90, 0x27, 0x3f, 0xc1, 0x4d],
);
/// `EFI_RNG_PROTOCOL_GUID` (UEFI 2.x §37.5). J947_r13_001: the firmware's entropy source,
/// read once before ExitBootServices to seed the kernel CSPRNG through BootInfo.
const RNG_PROTOCOL_GUID: EfiGuid = guid(
    0x3152_bca5,
    0xeade,
    0x433d,
    [0x86, 0x2e, 0xc0, 0x1c, 0xdc, 0x29, 0x1f, 0x44],
);
const FILE_INFO_GUID: EfiGuid = guid(
    0x0957_6e92,
    0x6d3f,
    0x11d2,
    [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
);

// === EFI tables & protocols ==================================================

/// `EFI_RNG_PROTOCOL`: GetInfo, then GetRNG (a NULL algorithm means the firmware's default).
#[repr(C)]
struct EfiRngProtocol {
    get_info: *mut c_void,
    get_rng: extern "efiapi" fn(
        this: *mut EfiRngProtocol,
        algorithm: *const EfiGuid,
        value_length: usize,
        value: *mut u8,
    ) -> EfiStatus,
}

#[repr(C)]
struct EfiTableHeader {
    signature: u64,
    revision: u32,
    header_size: u32,
    crc32: u32,
    reserved: u32,
}

// PI 1.8A PiDxeCis.h / Guid/DxeServices.h: only the read-only GCD getter
// prefix is typed. No allocation, attribute or resource mutation is exposed. — KESTREL
#[repr(C)]
struct DxeServices {
    header: EfiTableHeader,
    unused_memory_services: [usize; 4],
    get_memory_space_descriptor: usize,
}

#[repr(C)]
#[derive(Default)]
struct GcdMemoryDescriptor {
    base: u64,
    len: u64,
    capabilities: u64,
    attributes: u64,
    kind: u32,
    image: usize,
    device: usize,
}

impl GcdMemoryDescriptor {
    fn contains_system_ram(&self, span: Range) -> bool {
        self.kind == 2
            && self.base <= span.start
            && self.len != 0
            && span.len != 0
            && self
                .base
                .checked_add(self.len)
                .zip(span.start.checked_add(span.len))
                .is_some_and(|(end, span_end)| span_end <= end)
    }
}

#[repr(C)]
pub struct EfiSystemTable {
    header: EfiTableHeader,
    firmware_vendor: *mut u16,
    firmware_revision: u32,
    console_in_handle: EfiHandle,
    con_in: *mut EfiSimpleTextInputProtocol,
    console_out_handle: EfiHandle,
    con_out: *mut EfiSimpleTextOutputProtocol,
    standard_error_handle: EfiHandle,
    std_err: *mut EfiSimpleTextOutputProtocol,
    runtime_services: *mut c_void,
    boot_services: *mut EfiBootServices,
    number_of_table_entries: usize,
    configuration_table: *mut c_void,
}

/// Only the first runtime service is needed; firmware owns the rest of the table.
#[repr(C)]
struct EfiRuntimeServices {
    header: EfiTableHeader,
    get_time: Option<extern "efiapi" fn(*mut niji_uefi::time::EfiTime, *mut c_void) -> EfiStatus>,
}

/// One entry of the UEFI configuration table (`EfiSystemTable.configuration_table` is an
/// array of `number_of_table_entries` of these). Scanned for [`EFI_DTB_TABLE_GUID`].
#[repr(C)]
struct EfiConfigurationTable {
    vendor_guid: EfiGuid,
    vendor_table: *mut c_void,
}

#[repr(C)]
struct EfiSimpleTextOutputProtocol {
    reset: extern "efiapi" fn(*mut Self, bool) -> EfiStatus,
    output_string: extern "efiapi" fn(*mut Self, *const u16) -> EfiStatus,
}

#[repr(C)]
struct EfiSimpleTextInputProtocol {
    reset: extern "efiapi" fn(*mut Self, bool) -> EfiStatus,
    read_key_stroke: extern "efiapi" fn(*mut Self, *mut EfiInputKey) -> EfiStatus,
}

#[repr(C)]
struct EfiInputKey {
    scan_code: u16,
    unicode_char: u16,
}

// Boot Services function-pointer types Nijigumo invokes.
type EfiAllocatePages = extern "efiapi" fn(
    alloc_type: u32,
    memory_type: u32,
    pages: usize,
    memory: *mut u64,
) -> EfiStatus;
type EfiGetMemoryMap = extern "efiapi" fn(
    map_size: *mut usize,
    map: *mut c_void,
    map_key: *mut usize,
    desc_size: *mut usize,
    desc_version: *mut u32,
) -> EfiStatus;
type EfiAllocatePool =
    extern "efiapi" fn(pool_type: u32, size: usize, buffer: *mut *mut c_void) -> EfiStatus;
type EfiFreePool = extern "efiapi" fn(buffer: *mut c_void) -> EfiStatus;
type EfiHandleProtocol = extern "efiapi" fn(
    handle: EfiHandle,
    protocol: *const EfiGuid,
    interface: *mut *mut c_void,
) -> EfiStatus;
type EfiExitBootServices = extern "efiapi" fn(image_handle: EfiHandle, map_key: usize) -> EfiStatus;
type EfiStall = extern "efiapi" fn(microseconds: usize) -> EfiStatus;
/// j934: `SetWatchdogTimer(timeout_seconds, code, data_size, data)`; 0 seconds disables it.
type EfiSetWatchdogTimer = unsafe extern "efiapi" fn(usize, u64, usize, *const u16) -> EfiStatus;
type EfiLocateHandleBuffer = extern "efiapi" fn(
    search_type: u32,
    protocol: *const EfiGuid,
    search_key: *mut c_void,
    count: *mut usize,
    handles: *mut *mut EfiHandle,
) -> EfiStatus;
type EfiLocateProtocol = extern "efiapi" fn(
    protocol: *const EfiGuid,
    registration: *mut c_void,
    interface: *mut *mut c_void,
) -> EfiStatus;

/// `EFI_BOOT_SERVICES`, laid out through `LocateProtocol` (the last member we
/// call). Unused slots are opaque pointers so every typed member keeps its
/// spec-defined offset.
#[repr(C)]
struct EfiBootServices {
    header: EfiTableHeader,
    raise_tpl: *const c_void,
    restore_tpl: *const c_void,
    allocate_pages: EfiAllocatePages,
    free_pages: *const c_void,
    get_memory_map: EfiGetMemoryMap,
    allocate_pool: EfiAllocatePool,
    free_pool: EfiFreePool,
    create_event: *const c_void,
    set_timer: *const c_void,
    wait_for_event: *const c_void,
    signal_event: *const c_void,
    close_event: *const c_void,
    check_event: *const c_void,
    install_protocol_interface: *const c_void,
    reinstall_protocol_interface: *const c_void,
    uninstall_protocol_interface: *const c_void,
    handle_protocol: EfiHandleProtocol,
    reserved: *const c_void,
    register_protocol_notify: *const c_void,
    locate_handle: *const c_void,
    locate_device_path: *const c_void,
    install_configuration_table: *const c_void,
    load_image: *const c_void,
    start_image: *const c_void,
    exit: *const c_void,
    unload_image: *const c_void,
    exit_boot_services: EfiExitBootServices,
    get_next_monotonic_count: *const c_void,
    stall: EfiStall,
    set_watchdog_timer: EfiSetWatchdogTimer,
    connect_controller: *const c_void,
    disconnect_controller: *const c_void,
    open_protocol: *const c_void,
    close_protocol: *const c_void,
    open_protocol_information: *const c_void,
    protocols_per_handle: *const c_void,
    locate_handle_buffer: EfiLocateHandleBuffer,
    locate_protocol: EfiLocateProtocol,
}

#[repr(C)]
struct EfiLoadedImageProtocol {
    revision: u32,
    parent_handle: EfiHandle,
    system_table: *const c_void,
    device_handle: EfiHandle,
    file_path: *const c_void,
    reserved: *const c_void,
    load_options_size: u32,
    load_options: *const c_void,
    image_base: *const c_void,
    image_size: u64,
    image_code_type: u32,
    image_data_type: u32,
    unload: *const c_void,
}

#[repr(C)]
struct EfiSimpleFileSystemProtocol {
    revision: u64,
    open_volume: extern "efiapi" fn(*mut Self, *mut *mut EfiFileProtocol) -> EfiStatus,
}

/// `EFI_PXE_BASE_CODE_MTFTP`. `server_ip` is an `EFI_IP_ADDRESS` (16-byte union) and `filename`
/// is NUL-terminated ASCII. Optional pointers may be null.
type EfiPxeBaseCodeMtftp = extern "efiapi" fn(
    this: *mut EfiPxeBaseCodeProtocol,
    operation: u32,
    buffer: *mut c_void,
    overwrite: bool,
    buffer_size: *mut u64,
    block_size: *mut usize,
    server_ip: *const [u8; 16],
    filename: *const u8,
    info: *const c_void,
    dont_use_buffer: bool,
) -> EfiStatus;

const EFI_PXE_TFTP_GET_FILE_SIZE: u32 = 1;
const EFI_PXE_TFTP_READ_FILE: u32 = 2;

/// `EFI_PXE_BASE_CODE_PROTOCOL`, laid out through `Mode` (the last member we read). Unused
/// entries stay opaque so every member we do touch keeps its spec-defined offset.
#[repr(C)]
struct EfiPxeBaseCodeProtocol {
    revision: u64,
    start: *const c_void,
    stop: *const c_void,
    dhcp: *const c_void,
    discover: *const c_void,
    mtftp: EfiPxeBaseCodeMtftp,
    udp_write: *const c_void,
    udp_read: *const c_void,
    set_ip_filter: *const c_void,
    arp: *const c_void,
    set_parameters: *const c_void,
    set_station_ip: *const c_void,
    set_packets: *const c_void,
    mode: *mut EfiPxeBaseCodeMode,
}

/// Prefix of `EFI_PXE_BASE_CODE_MODE` up to the DHCP packets we read the TFTP server address
/// from. The IP fields are `[u32; 4]` so the struct carries `EFI_IP_ADDRESS`'s 4-byte alignment
/// and the explicit pad reproduces the C layout (17 BOOLEANs + TTL + ToS = 19 bytes, padded to
/// 20). Trailing members are omitted: nothing after `proxy_offer` is read.
#[repr(C)]
struct EfiPxeBaseCodeMode {
    started: bool,
    ipv6_available: bool,
    ipv6_supported: bool,
    using_ipv6: bool,
    bis_supported: bool,
    bis_detected: bool,
    auto_arp: bool,
    send_guid: bool,
    dhcp_discover_valid: bool,
    dhcp_ack_received: bool,
    proxy_offer_received: bool,
    pxe_discover_valid: bool,
    pxe_reply_received: bool,
    pxe_bis_reply_received: bool,
    icmp_error_received: bool,
    tftp_error_received: bool,
    make_callbacks: bool,
    ttl: u8,
    tos: u8,
    _pad: u8,
    station_ip: [u32; 4],
    subnet_mask: [u32; 4],
    dhcp_discover: [u8; 1472],
    dhcp_ack: [u8; 1472],
    proxy_offer: [u8; 1472],
}

/// Byte offset of `BootpSiAddr` (the "next server" address) inside an
/// `EFI_PXE_BASE_CODE_DHCPV4_PACKET`: opcode/hwtype/hwaddrlen/gatehops (4) + ident (4) +
/// seconds/flags (4) + ciaddr (4) + yiaddr (4).
const DHCPV4_SIADDR_OFFSET: usize = 20;

#[repr(C)]
struct EfiFileProtocol {
    revision: u64,
    open:
        extern "efiapi" fn(*mut Self, *mut *mut EfiFileProtocol, *const u16, u64, u64) -> EfiStatus,
    close: extern "efiapi" fn(*mut Self) -> EfiStatus,
    delete: *const c_void,
    read: extern "efiapi" fn(*mut Self, *mut usize, *mut c_void) -> EfiStatus,
    write: *const c_void,
    get_position: *const c_void,
    set_position: *const c_void,
    get_info: extern "efiapi" fn(*mut Self, *const EfiGuid, *mut usize, *mut c_void) -> EfiStatus,
    set_info: *const c_void,
    flush: *const c_void,
}

#[repr(C)]
struct EfiGraphicsOutputProtocol {
    query_mode: extern "efiapi" fn(
        *mut Self,
        u32,
        *mut usize,
        *mut *mut EfiGraphicsOutputModeInformation,
    ) -> EfiStatus,
    set_mode: extern "efiapi" fn(*mut Self, u32) -> EfiStatus,
    blt: *const c_void,
    mode: *mut EfiGraphicsOutputProtocolMode,
}

/// The most GOP modes Nijigumo lists and chooses among; firmware lists are far shorter.
const MAX_GOP_MODES: usize = 64;
/// Modes per `GOP mode list` line, which keeps each line inside [`Utf16Line::CAP`].
const GOP_MODES_PER_LINE: usize = 6;

#[repr(C)]
struct EfiGraphicsOutputProtocolMode {
    max_mode: u32,
    mode: u32,
    info: *mut EfiGraphicsOutputModeInformation,
    size_of_info: usize,
    frame_buffer_base: u64,
    frame_buffer_size: usize,
}

#[repr(C)]
struct EfiGraphicsOutputModeInformation {
    version: u32,
    horizontal_resolution: u32,
    vertical_resolution: u32,
    pixel_format: u32,
    pixel_information: [u32; 4],
    pixels_per_scan_line: u32,
}

// === UTF-16 console ==========================================================

/// A fixed-capacity UTF-16 line buffer implementing [`fmt::Write`], so `kprint!`
/// formats directly into the words a UEFI `ConOut` consumes without any heap.
/// Overflow truncates rather than panics — the log must never fault.
struct Utf16Line {
    data: [u16; Self::CAP],
    len: usize,
}

impl Utf16Line {
    const CAP: usize = 256;

    fn new() -> Self {
        Self {
            data: [0; Self::CAP],
            len: 0,
        }
    }

    fn terminated(&mut self) -> &[u16] {
        let end = if self.len < Self::CAP {
            self.len
        } else {
            Self::CAP - 1
        };
        self.data[end] = 0;
        &self.data[..=end]
    }
}

impl fmt::Write for Utf16Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let mut units = [0u16; 2];
        for ch in s.chars() {
            for &unit in ch.encode_utf16(&mut units).iter() {
                if self.len < Self::CAP - 1 {
                    self.data[self.len] = unit;
                    self.len += 1;
                }
            }
        }
        Ok(())
    }
}

fn print_line(con_out: *mut EfiSimpleTextOutputProtocol, args: fmt::Arguments<'_>) {
    let mut line = Utf16Line::new();
    let _ = fmt::Write::write_fmt(&mut line, args);
    put_utf16(con_out, line.terminated());
}

macro_rules! kprint {
    ($con:expr, $($arg:tt)*) => {
        print_line($con, core::format_args!($($arg)*))
    };
}

fn put_utf16(con_out: *mut EfiSimpleTextOutputProtocol, text: &[u16]) {
    if con_out.is_null() {
        return;
    }
    unsafe {
        ((*con_out).output_string)(con_out, text.as_ptr());
    }
}

fn fb_format_name(format: FramebufferFormat) -> &'static str {
    match format {
        FramebufferFormat::Rgb => "RGB",
        FramebufferFormat::Bgr => "BGR",
        FramebufferFormat::Unknown => "unknown",
    }
}

/// Convert an ASCII string into a NUL-terminated UTF-16 stack array for UEFI
/// file paths. Non-ASCII input is not expected here (paths are fixed consts).
fn ascii_to_utf16<const N: usize>(s: &str) -> [u16; N] {
    let mut out = [0u16; N];
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && i + 1 < N {
        out[i] = bytes[i] as u16;
        i += 1;
    }
    out
}

// === Entry point =============================================================

#[no_mangle]
pub extern "efiapi" fn efi_main(
    image_handle: EfiHandle,
    system_table: *mut EfiSystemTable,
) -> EfiStatus {
    let con_out = unsafe { con_out_of(system_table) };

    kprint!(con_out, "\r\nNIJIGUMO Boot Loader v0.1.0\r\n");
    #[cfg(target_arch = "aarch64")]
    kprint!(con_out, "BOOTAA64.EFI loaded\r\n");
    #[cfg(target_arch = "x86_64")]
    kprint!(con_out, "BOOTX64.EFI loaded\r\n");
    // Report the Exception Level before handoff. EDK2-on-RPi enters the OS at EL2 while
    // the X13s firmware enters at EL1; the kernel's high-VA TTBR1 jump assumes EL1, so an
    // EL2 handoff faults at the `br` with no console up yet. Make the level visible here,
    // over the firmware serial that still works.
    #[cfg(target_arch = "aarch64")]
    kprint!(
        con_out,
        "exception lvl: EL{} (kernel handoff assumes EL1)\r\n",
        current_el()
    );

    // On success this never returns — it jumps to the kernel. It returns only when
    // the machine cannot be brought up far enough to hand off; then we keep the
    // first-light text readable and fall back to the firmware.
    unsafe { boot_and_jump(image_handle, system_table, con_out) };

    kprint!(con_out, "\r\nPress any key to return to firmware.\r\n");
    wait_for_key(system_table);

    EFI_SUCCESS
}

unsafe fn con_out_of(system_table: *mut EfiSystemTable) -> *mut EfiSimpleTextOutputProtocol {
    if system_table.is_null() {
        return ptr::null_mut();
    }
    unsafe { (*system_table).con_out }
}

/// Current Exception Level from `CurrentEL[3:2]` (readable at EL1/EL2/EL3). Used only to
/// report the firmware handoff level; the kernel's high-VA jump requires EL1.
#[cfg(target_arch = "aarch64")]
fn current_el() -> u64 {
    let el: u64;
    unsafe {
        core::arch::asm!(
            "mrs {el}, CurrentEL",
            el = out(reg) el,
            options(nomem, nostack, preserves_flags),
        );
    }
    (el >> 2) & 0x3
}

struct KernelLoad {
    entry_virt: u64,
    phys: Range,
    virt: Range,
    boot_ttbr1: u64,
    /// x86: the image waits in a staging buffer until boot services are gone (PLAN/025 X1).
    #[cfg(target_arch = "x86_64")]
    deferred: Option<DeferredMove>,
}

/// An x86 kernel whose linked span is firmware boot-services memory: staged elsewhere, then
/// copied to its linked address after ExitBootServices, when that memory is the OS's. This is
/// what GRUB's relocator does for Multiboot; the checks below make it refuse rather than
/// overwrite anything still live (ACPI/runtime memory, the loader's stack, the firmware page
/// tables, the descriptor tables).
#[cfg(target_arch = "x86_64")]
#[derive(Clone, Copy)]
struct DeferredMove {
    staged: u64,
    linked: u64,
    len: u64,
}

/// Discover the platform, load the kernel + initrd + DTB, assemble & validate the
/// `BootInfo`, exit boot services, and jump to the kernel. Returns only on a
/// failure that leaves us unable to hand off (boot services still active).
unsafe fn boot_and_jump(
    image_handle: EfiHandle,
    system_table: *mut EfiSystemTable,
    con_out: *mut EfiSimpleTextOutputProtocol,
) {
    let boot_services = if system_table.is_null() {
        ptr::null_mut()
    } else {
        unsafe { (*system_table).boot_services }
    };
    if boot_services.is_null() {
        kprint!(con_out, "boot services: UNAVAILABLE - cannot probe\r\n");
        return;
    }
    pool_alloc::enable(boot_services);

    kprint!(con_out, "\r\n--- platform discovery ---\r\n");

    let root = match unsafe { open_payload_source(image_handle, boot_services) } {
        Some(mut source) => {
            if let PayloadSource::Tftp {
                con_out: ref mut out,
                ..
            } = source
            {
                *out = con_out;
            }
            match source {
                PayloadSource::Esp(_) => kprint!(con_out, "payloads     : ESP filesystem\r\n"),
                PayloadSource::Tftp { server_ip, .. } => kprint!(
                    con_out,
                    "payloads     : TFTP from {}.{}.{}.{}\r\n",
                    server_ip[0],
                    server_ip[1],
                    server_ip[2],
                    server_ip[3]
                ),
            }
            source
        }
        None => {
            kprint!(
                con_out,
                "boot volume  : UNAVAILABLE - no ESP filesystem and no PXE TFTP source\r\n"
            );
            return;
        }
    };

    let framebuffer = unsafe { discover_framebuffer(boot_services, con_out) };
    let (dtb_addr, _dtb_len) = unsafe { load_dtb(boot_services, root, con_out, system_table) };
    let kernel = unsafe { load_kernel(boot_services, root, con_out) };
    let (initrd, _initrd_buf) = unsafe { load_initrd(boot_services, root, con_out) };

    let kernel = match kernel {
        Some(kernel) => kernel,
        None => {
            kprint!(
                con_out,
                "\r\nNijigumo cannot continue without a kernel; returning to firmware.\r\n"
            );
            return;
        }
    };

    let bufs = match unsafe { prepare_memory_buffers(boot_services) } {
        Some(bufs) => bufs,
        None => {
            kprint!(
                con_out,
                "memory map   : UNAVAILABLE; returning to firmware.\r\n"
            );
            return;
        }
    };

    let boot_ptr = match unsafe { alloc_bootinfo(boot_services) } {
        Some(ptr) => ptr,
        None => {
            kprint!(
                con_out,
                "bootinfo     : alloc failed; returning to firmware.\r\n"
            );
            return;
        }
    };

    // The x86 kernel finds ACPI through BootInfo; UEFI machines have no legacy RSDP scan area.
    #[cfg(target_arch = "x86_64")]
    let acpi_rsdp = unsafe { firmware_acpi_rsdp(system_table, con_out) };
    #[cfg(not(target_arch = "x86_64"))]
    let acpi_rsdp = 0;

    let seed = UefiHandoffSeed {
        dtb: dtb_addr,
        framebuffer,
        kernel_phys: kernel.phys,
        kernel_virt: kernel.virt,
        initrd,
        acpi_rsdp,
        ..UefiHandoffSeed::empty()
    };
    unsafe { boot_ptr.write(build_boot_info(seed)) };

    // Stamp fixed-size boot policy from the staged manifest: board identity plus an optional,
    // explicit PL011 route. The latter is how a Pi 5 image can follow firmware's current RP1
    // PCIe window without pretending that a movable BAR address is a stable BSP fact.
    unsafe { stamp_boot_config(boot_services, root, con_out, boot_ptr) };
    unsafe { stamp_rng_seed(boot_services, con_out, boot_ptr) };

    #[cfg(feature = "ax88-oracle")]
    if unsafe { (*boot_ptr).board_id() } == "orange-pi-5-plus" {
        unsafe { ax88_oracle::run(boot_services, con_out) };
    }

    // j933 (SH8-g): the root step's extent file, read the same way as `nijigumo.conf`.
    #[cfg(feature = "nvme-prepare-root")]
    nvme_oracle::set_root_extents(unsafe { load_root_extents(boot_services, root, con_out) });
    #[cfg(feature = "nvme-oracle")]
    {
        let reference = niji_uefi::nvme::eligible(unsafe { (*boot_ptr).board_id() })
            && unsafe { nvme_oracle::run(boot_services, con_out, system_table) };
        #[cfg(feature = "nvme-write-reference")]
        if !reference {
            print_line(
                con_out,
                format_args!("NV8 reference/receipt unavailable; refusing proof boot\r\n"),
            );
            spin_forever();
        }
        #[cfg(not(feature = "nvme-write-reference"))]
        let _ = reference;
    }

    // Pre-exit summary + validation, using a provisional memory snapshot.
    if let Some((regions_ptr, regions_len, _key, raw_map)) =
        unsafe { snapshot_memory(boot_services, &bufs) }
    {
        #[cfg(target_arch = "x86_64")]
        if let Some(moved) = kernel.deferred {
            if let Some(hazard) = unsafe { deferred_move_hazard(moved, raw_map) } {
                kprint!(
                    con_out,
                    "kernel move  : refused ({}); returning to firmware.\r\n",
                    hazard
                );
                return;
            }
        }
        unsafe { (*boot_ptr).mem_regions = RawSlice::from_raw_parts(regions_ptr, regions_len) };
        let ram = unsafe { framebuffer_ram(system_table, raw_map, (*boot_ptr).framebuffer, true) };
        unsafe { stamp_framebuffer_ram(boot_ptr, ram.is_some()) };
        kprint!(
            con_out,
            "GOP RAM      : {}\r\n",
            if ram.is_some() {
                "exact page span is reserved RAM (EFI + GCD)"
            } else {
                "not proven; device enrollment disabled"
            }
        );
    }
    let discovery = unsafe { summarize_platform(&*boot_ptr) };
    kprint!(con_out, "\r\nBootInfo ABI : v{}\r\n", unsafe {
        (*boot_ptr).version
    });
    kprint!(
        con_out,
        "memory       : {} regions, {} MiB usable / {} MiB total\r\n",
        discovery.region_count,
        discovery.usable_bytes >> 20,
        discovery.total_bytes >> 20
    );
    kprint!(
        con_out,
        "kernel image : phys {:#x}, virt {:#x}, entry {:#x}\r\n",
        kernel.phys.start,
        kernel.virt.start,
        kernel.entry_virt
    );
    kprint!(
        con_out,
        "initrd       : {}\r\n",
        if discovery.has_initrd {
            "present"
        } else {
            "absent"
        }
    );
    kprint!(con_out, "handoff DTB  : {:#018x}\r\n", unsafe {
        (*boot_ptr).platform.dtb
    });
    kprint!(
        con_out,
        "handoff UART : {:#018x}{}\r\n",
        unsafe { (*boot_ptr).platform.pl011_console_base },
        if unsafe { (*boot_ptr).platform.pl011_console_base } == 0 {
            " (BSP default)"
        } else {
            " (PL011 override)"
        }
    );
    match validate_boot_info(unsafe { &*boot_ptr }) {
        Ok(_) => kprint!(con_out, "handoff      : VALID\r\n"),
        Err(err) => {
            kprint!(
                con_out,
                "handoff      : INVALID {:?} - returning to firmware\r\n",
                err
            );
            return;
        }
    }

    // Optional pre-handoff pause. Works on any board because it uses the firmware's
    // own console input (the X13s USB keyboard included), and times out so automated
    // boots are not blocked.
    unsafe { prompt_pause(system_table, boot_services, con_out) };

    // Read after the optional user pause, before taking the final memory map.
    unsafe { stamp_realtime(system_table, con_out, boot_ptr) };

    kprint!(
        con_out,
        "\r\nLoading MUREX => {:#x}...\r\n",
        kernel.entry_virt
    );

    // ExitBootServices: refill mem_regions from the FINAL map, then exit on the key
    // that map produced. Retry if the map shifts under us.
    let mut exited = false;
    #[cfg(target_arch = "x86_64")]
    let mut final_map = None;
    for _ in 0..8 {
        let (regions_ptr, regions_len, map_key, raw_map) =
            match unsafe { snapshot_memory(boot_services, &bufs) } {
                Some(snap) => snap,
                None => break,
            };
        unsafe { (*boot_ptr).mem_regions = RawSlice::from_raw_parts(regions_ptr, regions_len) };
        // Recompute against each final map; a provisional result cannot survive a
        // changed ExitBootServices snapshot. The getter performs no GCD writes. — KESTREL
        let ram = unsafe { framebuffer_ram(system_table, raw_map, (*boot_ptr).framebuffer, false) };
        unsafe { stamp_framebuffer_ram(boot_ptr, ram.is_some()) };
        // Nothing may allocate from the firmware pool past this point.
        pool_alloc::disable();
        let status = unsafe { ((*boot_services).exit_boot_services)(image_handle, map_key) };
        if status == EFI_SUCCESS {
            exited = true;
            #[cfg(target_arch = "x86_64")]
            {
                final_map = Some(raw_map);
            }
            break;
        }
    }
    if !exited {
        kprint!(
            con_out,
            "ExitBootServices failed; returning to firmware.\r\n"
        );
        return;
    }

    // x86: a staged kernel moves to its linked span now that boot-services memory is free.
    // The final map is rechecked first; the move reads only the LoaderData staging copy.
    #[cfg(target_arch = "x86_64")]
    if let Some(moved) = kernel.deferred {
        match final_map {
            Some(map) => {
                if let Some(hazard) = unsafe { deferred_move_hazard(moved, map) } {
                    com1_halt(hazard);
                }
            }
            None => com1_halt("no final memory map"),
        }
        unsafe {
            ptr::copy_nonoverlapping(
                moved.staged as *const u8,
                moved.linked as *mut u8,
                moved.len as usize,
            )
        };
    }

    // Boot services are gone — no more UEFI console. The kernel's Stage-A console takes
    // over. Make the freshly-copied kernel code coherent for instruction fetch (clean
    // D-cache to PoC, invalidate I-cache), then branch to entry with x0 = BootInfo*.
    unsafe {
        jump_to_kernel(
            kernel.entry_virt,
            kernel.boot_ttbr1,
            boot_ptr,
            kernel.phys.start,
            kernel.phys.len,
        )
    }
}

/// Where Nijigumo reads its kernel, initrd, and DTB from. A disk boot exposes an ESP through
/// `SimpleFileSystem`; a PXE boot has no filesystem at all — its device handle carries
/// `PXE_BASE_CODE` instead, and the payloads come back over TFTP from the server that just sent
/// us. Both are addressed with the same `\EFI\KUMO\...` paths.
#[derive(Clone, Copy)]
enum PayloadSource {
    Esp(*mut EfiFileProtocol),
    Tftp {
        pxe: *mut EfiPxeBaseCodeProtocol,
        server_ip: [u8; 16],
        /// Console for the per-file fetch lines, so a long transfer is not a silent pause.
        con_out: *mut EfiSimpleTextOutputProtocol,
    },
}

/// Open the boot device's volume root (`LoadedImage -> SimpleFileSystem`), or fall back to the
/// PXE Base Code protocol on the same device handle when the image was netbooted.
unsafe fn open_payload_source(
    image_handle: EfiHandle,
    boot_services: *mut EfiBootServices,
) -> Option<PayloadSource> {
    let mut loaded_image: *mut EfiLoadedImageProtocol = ptr::null_mut();
    let status = unsafe {
        ((*boot_services).handle_protocol)(
            image_handle,
            &LOADED_IMAGE_GUID,
            &mut loaded_image as *mut _ as *mut *mut c_void,
        )
    };
    if status != EFI_SUCCESS || loaded_image.is_null() {
        return None;
    }

    let device_handle = unsafe { (*loaded_image).device_handle };
    let mut fs: *mut EfiSimpleFileSystemProtocol = ptr::null_mut();
    let status = unsafe {
        ((*boot_services).handle_protocol)(
            device_handle,
            &SIMPLE_FS_GUID,
            &mut fs as *mut _ as *mut *mut c_void,
        )
    };
    if status == EFI_SUCCESS && !fs.is_null() {
        let mut root: *mut EfiFileProtocol = ptr::null_mut();
        let status = unsafe { ((*fs).open_volume)(fs, &mut root) };
        if status == EFI_SUCCESS && !root.is_null() {
            return Some(PayloadSource::Esp(root));
        }
    }

    unsafe { open_tftp_source(device_handle, boot_services) }
}

/// Build a TFTP payload source from the PXE Base Code protocol on `device_handle`.
///
/// The server address is taken from the DHCP exchange the firmware already completed: `DhcpAck`'s
/// `BootpSiAddr` names the boot server, and under proxyDHCP (the KUMO pxehost setup) it is the
/// `ProxyOffer` that carries it instead — so fall through to that when the ack's field is zero.
unsafe fn open_tftp_source(
    device_handle: EfiHandle,
    boot_services: *mut EfiBootServices,
) -> Option<PayloadSource> {
    let mut pxe: *mut EfiPxeBaseCodeProtocol = ptr::null_mut();
    let status = unsafe {
        ((*boot_services).handle_protocol)(
            device_handle,
            &PXE_BASE_CODE_GUID,
            &mut pxe as *mut _ as *mut *mut c_void,
        )
    };
    if status != EFI_SUCCESS || pxe.is_null() {
        return None;
    }
    let mode = unsafe { (*pxe).mode };
    if mode.is_null() {
        return None;
    }

    // Order matters under proxyDHCP, which is how the KUMO pxehost setup works: the network's
    // real DHCP server answers the lease (and puts ITS OWN address in the ack's `siaddr`), while a
    // separate proxy names the boot server. Observed on this board: ack said 192.168.0.1 (the
    // router) but the firmware booted from 192.168.0.108 (pxehost). So the proxy offer wins
    // whenever the firmware recorded one; the ack is only the fallback for a plain DHCP+TFTP
    // server that serves both roles.
    let mut server_ip = [0u8; 16];
    let mut found = false;
    let proxy_received = unsafe { (*mode).proxy_offer_received };
    let mut candidates: [*const u8; 2] = [ptr::null(), ptr::null()];
    if proxy_received {
        candidates[0] = unsafe { ptr::addr_of!((*mode).proxy_offer) } as *const u8;
        candidates[1] = unsafe { ptr::addr_of!((*mode).dhcp_ack) } as *const u8;
    } else {
        candidates[0] = unsafe { ptr::addr_of!((*mode).dhcp_ack) } as *const u8;
        candidates[1] = unsafe { ptr::addr_of!((*mode).proxy_offer) } as *const u8;
    }
    for bytes in candidates {
        if bytes.is_null() {
            continue;
        }
        let mut candidate = [0u8; 4];
        for (index, slot) in candidate.iter_mut().enumerate() {
            *slot = unsafe { *bytes.add(DHCPV4_SIADDR_OFFSET + index) };
        }
        if candidate != [0, 0, 0, 0] {
            server_ip[..4].copy_from_slice(&candidate);
            found = true;
            break;
        }
    }
    if !found {
        return None;
    }
    Some(PayloadSource::Tftp {
        pxe,
        server_ip,
        con_out: ptr::null_mut(),
    })
}

/// j906 (PLAN/025 X3): where this loader's payloads sit in a KUMO TFTP tree. The arm64 loader
/// keeps the tree root (`EFI/KUMO/...`, the Orange Pi's metal-proven layout); the x86_64 loader
/// reads `amd64/EFI/KUMO/...`, so one `--target all` tree serves both boards without either
/// fetching the other's kernel.
#[cfg(target_arch = "aarch64")]
const TFTP_PAYLOAD_PREFIX: &str = "";
#[cfg(not(target_arch = "aarch64"))]
const TFTP_PAYLOAD_PREFIX: &str = "amd64/";

/// Rewrite an ESP path (`\EFI\KUMO\initrd.img`) as the TFTP filename the server expects
/// (`prefix` + `EFI/KUMO/initrd.img`): drop the leading separator and use forward slashes.
/// Returns a NUL-terminated ASCII buffer; a name that does not fit is rejected rather than
/// truncated.
fn tftp_filename<const N: usize>(prefix: &str, path: &str) -> Option<[u8; N]> {
    let mut out = [0u8; N];
    let mut len = 0usize;
    for byte in prefix.bytes() {
        if len + 1 >= N {
            return None;
        }
        out[len] = byte;
        len += 1;
    }
    let prefix_len = len;
    for byte in path.bytes() {
        let byte = if byte == b'\\' { b'/' } else { byte };
        if len == prefix_len && byte == b'/' {
            continue;
        }
        if len + 1 >= N {
            return None;
        }
        out[len] = byte;
        len += 1;
    }
    (len > prefix_len).then_some(out)
}

/// The text of a [`tftp_filename`] buffer, for the console.
fn tftp_name_str(name: &[u8]) -> &str {
    let len = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    core::str::from_utf8(&name[..len]).unwrap_or("?")
}

/// Read a whole file over TFTP into a caller-chosen allocation. `pages` selects `AllocatePages`
/// (page-aligned, for the initrd) over `AllocatePool`. Returns `(buffer, len)`.
unsafe fn read_tftp_file(
    boot_services: *mut EfiBootServices,
    pxe: *mut EfiPxeBaseCodeProtocol,
    server_ip: &[u8; 16],
    con_out: *mut EfiSimpleTextOutputProtocol,
    path: &str,
    pages: bool,
) -> Option<(*mut c_void, usize)> {
    let name = tftp_filename::<128>(TFTP_PAYLOAD_PREFIX, path)?;

    // Ask the server for the size first: the read needs a buffer big enough for the whole file,
    // and a short buffer is a failed transfer rather than a partial one.
    let mut size: u64 = 0;
    let status = unsafe {
        ((*pxe).mtftp)(
            pxe,
            EFI_PXE_TFTP_GET_FILE_SIZE,
            ptr::null_mut(),
            false,
            &mut size,
            ptr::null_mut(),
            server_ip,
            name.as_ptr(),
            ptr::null(),
            false,
        )
    };
    if status != EFI_SUCCESS || size == 0 {
        return None;
    }

    let mut buffer: *mut c_void = ptr::null_mut();
    if pages {
        let mut address: u64 = 0;
        let page_count = size.div_ceil(EFI_PAGE_SIZE).max(1) as usize;
        let status = unsafe {
            ((*boot_services).allocate_pages)(
                EFI_ALLOCATE_ANY_PAGES,
                efi_memory_type::LOADER_DATA,
                page_count,
                &mut address,
            )
        };
        if status != EFI_SUCCESS || address == 0 {
            return None;
        }
        buffer = address as *mut c_void;
    } else {
        let status = unsafe {
            ((*boot_services).allocate_pool)(
                efi_memory_type::LOADER_DATA,
                size as usize,
                &mut buffer,
            )
        };
        if status != EFI_SUCCESS || buffer.is_null() {
            return None;
        }
    }

    // Ask for full-MTU blocks. Left null, the PXE ROM's RRQ carries no blksize and the transfer
    // runs at RFC 1350's 512 bytes; the firmware still adds its own windowsize (4 on EDK2).
    // A server may answer smaller, or ignore the option and fall back to 512.
    let mut block_size = TFTP_BLOCK_SIZE;
    kprint!(
        con_out,
        "tftp         : {} ({} bytes, blksize {}) ...\r\n",
        tftp_name_str(&name),
        size,
        block_size
    );
    let started = counter_ticks();
    let mut read_size = size;
    let status = unsafe {
        ((*pxe).mtftp)(
            pxe,
            EFI_PXE_TFTP_READ_FILE,
            buffer,
            false,
            &mut read_size,
            &mut block_size,
            server_ip,
            name.as_ptr(),
            ptr::null(),
            false,
        )
    };
    if status != EFI_SUCCESS {
        kprint!(
            con_out,
            "tftp         : {} FAILED (status {:#x})\r\n",
            tftp_name_str(&name),
            status
        );
        if !pages {
            unsafe { ((*boot_services).free_pool)(buffer) };
        }
        return None;
    }
    if let Some(ms) = elapsed_ms(started) {
        kprint!(
            con_out,
            "tftp         : {} bytes in {} ms ({} KiB/s)\r\n",
            read_size,
            ms,
            read_size * 1000 / 1024 / ms.max(1)
        );
    }
    Some((buffer, read_size as usize))
}

/// TFTP block size Nijigumo asks for: a 1500-byte Ethernet MTU less the IPv4 (20), UDP (8)
/// and TFTP (4) headers — the same value the EDK2 PXE ROM asks for when fetching Nijigumo.
const TFTP_BLOCK_SIZE: usize = 1468;

/// The architectural counter (`CNTVCT_EL0`) and its frequency, for the TFTP timing line.
#[cfg(target_arch = "aarch64")]
fn counter_ticks() -> (u64, u64) {
    let (ticks, freq): (u64, u64);
    unsafe {
        core::arch::asm!(
            "isb",
            "mrs {t}, cntvct_el0",
            "mrs {f}, cntfrq_el0",
            t = out(reg) ticks,
            f = out(reg) freq,
            options(nomem, nostack, preserves_flags),
        );
    }
    (ticks, freq)
}

#[cfg(not(target_arch = "aarch64"))]
fn counter_ticks() -> (u64, u64) {
    (0, 0)
}

/// Milliseconds since `start`, or `None` where there is no counter to read.
fn elapsed_ms(start: (u64, u64)) -> Option<u64> {
    let (then, freq) = start;
    if freq == 0 {
        return None;
    }
    let (now, _) = counter_ticks();
    Some(now.wrapping_sub(then) / (freq / 1000).max(1))
}

/// Open `path` on `root`, allocate a `LoaderData` pool, and read the whole file
/// into it. Returns `(buffer, len)`; the caller owns the pool allocation.
unsafe fn read_esp_file(
    boot_services: *mut EfiBootServices,
    root: PayloadSource,
    path: &str,
) -> Option<(*mut c_void, usize)> {
    let root = match root {
        PayloadSource::Esp(root) => root,
        PayloadSource::Tftp {
            pxe,
            server_ip,
            con_out,
        } => {
            return unsafe { read_tftp_file(boot_services, pxe, &server_ip, con_out, path, false) };
        }
    };
    let path16 = ascii_to_utf16::<96>(path);
    let mut file: *mut EfiFileProtocol = ptr::null_mut();
    let status = unsafe { ((*root).open)(root, &mut file, path16.as_ptr(), EFI_FILE_MODE_READ, 0) };
    if status != EFI_SUCCESS || file.is_null() {
        return None;
    }

    let size = match unsafe { file_size_bytes(file) } {
        Some(size) => size,
        None => {
            unsafe { ((*file).close)(file) };
            return None;
        }
    };

    let mut buffer: *mut c_void = ptr::null_mut();
    let status = unsafe {
        ((*boot_services).allocate_pool)(efi_memory_type::LOADER_DATA, size as usize, &mut buffer)
    };
    if status != EFI_SUCCESS || buffer.is_null() {
        unsafe { ((*file).close)(file) };
        return None;
    }

    let mut read_size = size as usize;
    let status = unsafe { ((*file).read)(file, &mut read_size, buffer) };
    unsafe { ((*file).close)(file) };
    if status != EFI_SUCCESS {
        unsafe { ((*boot_services).free_pool)(buffer) };
        return None;
    }
    Some((buffer, read_size))
}

/// Like [`read_esp_file`], but the buffer comes from `AllocatePages` (`LoaderData`), so
/// it is **page-aligned** — required for handoffs the kernel republishes as physical
/// VMOs (the initrd). The pages stay allocated across `ExitBootServices`; the kernel's
/// memory plan excludes the range from the frame allocator.
unsafe fn read_esp_file_pages(
    boot_services: *mut EfiBootServices,
    root: PayloadSource,
    path: &str,
) -> Option<(*mut c_void, usize)> {
    let root = match root {
        PayloadSource::Esp(root) => root,
        PayloadSource::Tftp {
            pxe,
            server_ip,
            con_out,
        } => {
            return unsafe { read_tftp_file(boot_services, pxe, &server_ip, con_out, path, true) };
        }
    };
    let path16 = ascii_to_utf16::<96>(path);
    let mut file: *mut EfiFileProtocol = ptr::null_mut();
    let status = unsafe { ((*root).open)(root, &mut file, path16.as_ptr(), EFI_FILE_MODE_READ, 0) };
    if status != EFI_SUCCESS || file.is_null() {
        return None;
    }

    let size = match unsafe { file_size_bytes(file) } {
        Some(size) => size,
        None => {
            unsafe { ((*file).close)(file) };
            return None;
        }
    };

    let pages = size.div_ceil(EFI_PAGE_SIZE).max(1) as usize;
    let mut base = 0u64;
    let status = unsafe {
        ((*boot_services).allocate_pages)(
            EFI_ALLOCATE_ANY_PAGES,
            efi_memory_type::LOADER_DATA,
            pages,
            &mut base,
        )
    };
    if status != EFI_SUCCESS || base == 0 {
        unsafe { ((*file).close)(file) };
        return None;
    }

    let mut read_size = size as usize;
    let status = unsafe { ((*file).read)(file, &mut read_size, base as *mut c_void) };
    unsafe { ((*file).close)(file) };
    if status != EFI_SUCCESS {
        // `free_pages` is untyped in our minimal bindings; a failed read here means the
        // boot is about to be declared degraded anyway, so the pages are left to the
        // firmware (reclaimed at ExitBootServices accounting like any LoaderData).
        return None;
    }
    Some((base as *mut c_void, read_size))
}

/// Read `EFI_FILE_INFO.FileSize` (at offset 8 of the structure).
unsafe fn file_size_bytes(file: *mut EfiFileProtocol) -> Option<u64> {
    let mut info = [0u8; 512];
    let mut info_size = info.len();
    let status = unsafe {
        ((*file).get_info)(
            file,
            &FILE_INFO_GUID,
            &mut info_size,
            info.as_mut_ptr() as *mut c_void,
        )
    };
    if status != EFI_SUCCESS || info_size < 16 {
        return None;
    }
    let mut file_size = [0u8; 8];
    file_size.copy_from_slice(&info[8..16]);
    Some(u64::from_le_bytes(file_size))
}

/// Sample firmware wall time while GetTime is still callable. No synthetic epoch
/// replaces an absent or malformed RTC. — KESTREL
unsafe fn stamp_realtime(
    system_table: *mut EfiSystemTable,
    con_out: *mut EfiSimpleTextOutputProtocol,
    boot_ptr: *mut BootInfo,
) {
    let runtime = unsafe {
        (*system_table)
            .runtime_services
            .cast::<EfiRuntimeServices>()
    };
    let get_time = if runtime.is_null() {
        None
    } else {
        unsafe { (*runtime).get_time }
    };
    let Some(get_time) = get_time else {
        kprint!(con_out, "rtc time     : absent (no GetTime)\r\n");
        return;
    };
    let mut time = niji_uefi::time::EfiTime::default();
    let status = get_time(&mut time, ptr::null_mut());
    if status != EFI_SUCCESS {
        kprint!(con_out, "rtc time     : absent (GetTime {:#x})\r\n", status);
        return;
    }
    let Some(nanos) = time.unix_nanos() else {
        kprint!(
            con_out,
            "rtc time     : absent (invalid or out-of-range calendar)\r\n"
        );
        return;
    };
    let assumed = time.timezone == niji_uefi::time::UNSPECIFIED_TIMEZONE;
    unsafe {
        (*boot_ptr).realtime_nanos = nanos;
        (*boot_ptr).flags |= BootInfo::FLAG_REALTIME_PRESENT;
        if assumed {
            (*boot_ptr).flags |= BootInfo::FLAG_RTC_UTC_ASSUMED;
        }
    }
    kprint!(
        con_out,
        "rtc time     : unix {} ns from GetTime{}\r\n",
        nanos,
        if assumed {
            " (timezone unspecified; UTC RTC convention)"
        } else {
            ""
        }
    );
}

/// Read the staged boot manifest and stamp its fixed-size policy into `BootInfo`: the board id
/// and, when present, an explicit `console-uart = pl011@0x...` route. The image is built for one
/// board, but RP1's host address is a firmware-selected PCIe window rather than a stable board
/// constant, so that route must remain an explicit per-image override. — KESTREL 2026-07-17
///
/// Absent manifest, non-UTF-8 text, unparseable config, or no `board` key all leave the
/// field empty — the kernel reports "unstamped", which is the pre-existing behaviour. This
/// is deliberately not fatal: the board id is not yet load-bearing, and a boot that reaches
/// the kernel is worth more than one refused over a missing manifest.
/// J947_r13_001: ask the firmware's `EFI_RNG_PROTOCOL` for [`BootInfo::RNG_SEED_LEN`] bytes and
/// stamp them into BootInfo for the kernel CSPRNG. A firmware without the protocol (or one whose
/// GetRNG fails) leaves the seed absent and says so: the kernel then stays unseeded and refuses
/// RandomRead rather than inventing entropy. The bytes are never printed. — TEAL
unsafe fn stamp_rng_seed(
    boot_services: *mut EfiBootServices,
    con_out: *mut EfiSimpleTextOutputProtocol,
    boot_ptr: *mut BootInfo,
) {
    let mut rng: *mut EfiRngProtocol = ptr::null_mut();
    let status = unsafe {
        ((*boot_services).locate_protocol)(
            &RNG_PROTOCOL_GUID,
            ptr::null_mut(),
            &mut rng as *mut _ as *mut *mut c_void,
        )
    };
    if status != EFI_SUCCESS || rng.is_null() {
        kprint!(
            con_out,
            "rng seed     : none (EFI_RNG_PROTOCOL locate {:#x}); kernel RNG stays unseeded\r\n",
            status
        );
        return;
    }
    let mut seed = [0u8; BootInfo::RNG_SEED_LEN];
    let status = unsafe { ((*rng).get_rng)(rng, ptr::null(), seed.len(), seed.as_mut_ptr()) };
    if status != EFI_SUCCESS {
        kprint!(
            con_out,
            "rng seed     : none (GetRNG {:#x}); kernel RNG stays unseeded\r\n",
            status
        );
        return;
    }
    unsafe {
        (*boot_ptr).rng_seed = seed;
        (*boot_ptr).flags |= BootInfo::FLAG_RNG_SEED_PRESENT;
    }
    kprint!(
        con_out,
        "rng seed     : {} bytes from EFI_RNG_PROTOCOL\r\n",
        BootInfo::RNG_SEED_LEN
    );
}

unsafe fn stamp_boot_config(
    boot_services: *mut EfiBootServices,
    root: PayloadSource,
    con_out: *mut EfiSimpleTextOutputProtocol,
    boot_ptr: *mut BootInfo,
) {
    let Some((buffer, len)) = (unsafe { read_esp_file(boot_services, root, BOOT_CONFIG_ESP_PATH) })
    else {
        kprint!(con_out, "board        : unstamped (no manifest)\r\n");
        return;
    };
    let bytes = unsafe { core::slice::from_raw_parts(buffer as *const u8, len) };
    let config = core::str::from_utf8(bytes).ok().and_then(BootConfig::parse);
    let board = config.and_then(|cfg| cfg.board);
    match board {
        // `set_board_id` copies into BootInfo's fixed array, so the pool buffer need not
        // outlive this call.
        Some(board) => {
            unsafe { (*boot_ptr).set_board_id(board) };
            kprint!(con_out, "board        : {}\r\n", board);
        }
        None => kprint!(
            con_out,
            "board        : unstamped (manifest names no board)\r\n"
        ),
    }

    match config.and_then(|cfg| cfg.console_uart) {
        Some(value) => match parse_pl011_console(value) {
            Some(base) => {
                unsafe { (*boot_ptr).platform.pl011_console_base = base };
                kprint!(
                    con_out,
                    "console UART : PL011 override @ {:#018x}\r\n",
                    base
                );
            }
            None => kprint!(
                con_out,
                "console UART : rejected '{}' (using BSP default)\r\n",
                value
            ),
        },
        None => kprint!(con_out, "console UART : BSP default\r\n"),
    }

    // j932 (SH8-f, D2): `root = uuid:<hex>` becomes the command line `root=uuid:<hex>`, written
    // after the struct in BootInfo's own allocation (see `alloc_bootinfo`). The kernel copies
    // it into Sora's BootInfo snapshot; Sora mounts the RedoxFS volume with that UUID at `/`.
    // J978_r46_001: the `options` words follow it on the same line (`BootConfig::cmdline`).
    match config.map(|cfg| (cfg.root, cfg.root_cmdline())) {
        Some((Some(_), Some((line, len)))) if len <= kumo_abi::boot::CMDLINE_MAX => {
            let text = core::str::from_utf8(&line[..len]).unwrap_or("");
            kprint!(con_out, "root         : {}\r\n", text);
        }
        Some((Some(value), _)) => kprint!(
            con_out,
            "root         : rejected '{}' (want uuid:<32 hex digits>; staying on initrd)\r\n",
            value
        ),
        _ => {}
    }
    if let Some((line, len)) = config.and_then(|cfg| cfg.cmdline()) {
        let dst = unsafe { (boot_ptr as *mut u8).add(size_of::<BootInfo>()) };
        unsafe { core::ptr::copy_nonoverlapping(line.as_ptr(), dst, len) };
        unsafe { (*boot_ptr).cmdline = RawSlice::from_raw_parts(dst as u64, len as u64) };
        if config.is_some_and(|cfg| cfg.options.is_some()) {
            let text = core::str::from_utf8(&line[..len]).unwrap_or("");
            kprint!(con_out, "cmdline      : {}\r\n", text);
        }
    }
    unsafe { ((*boot_services).free_pool)(buffer) };
}

/// Resolve the DTB, returning `(phys_addr, len)` or `(0, 0)` if none is found.
///
/// Preference order: (1) a DTB staged on the ESP at one of [`DTB_ESP_PATHS`] — the X13s and
/// the Orange Pi 5 Plus ship their own, newer than the firmware's; (2) the firmware-provided
/// DTB from the UEFI configuration table ([`EFI_DTB_TABLE_GUID`]) — how the Raspberry Pi 5 and
/// other generic-UEFI boards supply their device tree, since they stage none on the ESP. The
/// kept pool buffer is handed to the kernel via BootInfo. A firmware-table blob is first copied
/// into `LoaderData`, so reclaiming firmware-owned pages after `ExitBootServices` cannot invalidate
/// the handoff before the kernel parses it. — KESTREL 2026-07-17
unsafe fn load_dtb(
    boot_services: *mut EfiBootServices,
    root: PayloadSource,
    con_out: *mut EfiSimpleTextOutputProtocol,
    system_table: *mut EfiSystemTable,
) -> (u64, u64) {
    // (1) A staged ESP DTB takes priority; an image stages at most one of these paths.
    for path in DTB_ESP_PATHS {
        let Some((buffer, len)) = (unsafe { read_esp_file(boot_services, root, path) }) else {
            continue;
        };
        let bytes = unsafe { core::slice::from_raw_parts(buffer as *const u8, len) };
        let declared_len = fdt_total_size(bytes).unwrap_or(0) as u64;
        if is_fdt_magic(bytes)
            && (40..=MAX_DTB_BYTES).contains(&declared_len)
            && declared_len <= len as u64
            && len as u64 <= MAX_DTB_BYTES
        {
            kprint!(
                con_out,
                "device tree  : {} @ {:#x} ({} declared / {} file bytes)\r\n",
                path,
                buffer as u64,
                declared_len,
                len
            );
            return (buffer as u64, declared_len);
        }
        kprint!(
            con_out,
            "device tree  : ESP FDT rejected (magic={} declared={} file={}) - trying next source\r\n",
            is_fdt_magic(bytes),
            declared_len,
            len
        );
        unsafe { ((*boot_services).free_pool)(buffer) };
    }

    // (2) Firmware configuration table (Pi 5 / generic UEFI).
    let probe_bufs = match unsafe { prepare_memory_buffers(boot_services) } {
        Some(bufs) => bufs,
        None => {
            kprint!(
                con_out,
                "device tree  : memory map unavailable; firmware DTB not dereferenced\r\n"
            );
            return (0, 0);
        }
    };
    let firmware_dtb = match unsafe { snapshot_memory(boot_services, &probe_bufs) } {
        Some((_regions_ptr, _regions_len, _, raw_map)) => unsafe {
            firmware_dtb(system_table, con_out, raw_map)
        },
        None => {
            kprint!(
                con_out,
                "device tree  : memory map snapshot failed; firmware DTB not dereferenced\r\n"
            );
            None
        }
    };
    if let Some((addr, len)) = firmware_dtb {
        let mut owned: *mut c_void = ptr::null_mut();
        let status = unsafe {
            ((*boot_services).allocate_pool)(efi_memory_type::LOADER_DATA, len as usize, &mut owned)
        };
        if status != EFI_SUCCESS || owned.is_null() {
            kprint!(
                con_out,
                "device tree  : firmware DTB copy failed; rejecting handoff\r\n"
            );
            unsafe { release_memory_buffers(boot_services, probe_bufs) };
            return (0, 0);
        }
        if !is_plausible_firmware_pointer(owned as u64, len, 8)
            || ranges_overlap(addr, len, owned as u64, len)
        {
            kprint!(
                con_out,
                "device tree  : firmware DTB copy destination rejected\r\n"
            );
            unsafe { ((*boot_services).free_pool)(owned) };
            unsafe { release_memory_buffers(boot_services, probe_bufs) };
            return (0, 0);
        }
        unsafe { ptr::copy_nonoverlapping(addr as *const u8, owned as *mut u8, len as usize) };
        unsafe { release_memory_buffers(boot_services, probe_bufs) };
        kprint!(
            con_out,
            "device tree  : copied firmware DTB {:#x} -> LoaderData {:#x} ({} bytes)\r\n",
            addr,
            owned as u64,
            len
        );
        return (owned as u64, len);
    }
    unsafe { release_memory_buffers(boot_services, probe_bufs) };

    kprint!(con_out, "device tree  : absent\r\n");
    (0, 0)
}

/// Scan the UEFI configuration table for [`EFI_DTB_TABLE_GUID`] and, if its blob carries valid
/// FDT magic, return `(phys_addr, totalsize)` read from the FDT header. The firmware owns this
/// memory; the caller must copy it into loader-owned storage before `ExitBootServices`.
/// The ACPI RSDP from the EFI configuration table: the 2.0 entry if present, else 1.0. The
/// pointer is checksum-validated before it is handed to the kernel; zero means "none".
#[cfg(target_arch = "x86_64")]
unsafe fn firmware_acpi_rsdp(
    system_table: *mut EfiSystemTable,
    con_out: *mut EfiSimpleTextOutputProtocol,
) -> u64 {
    const MAX_CONFIG_TABLES: usize = 1024;
    const RSDP_V2_LEN: usize = 36;

    if system_table.is_null() {
        return 0;
    }
    let count = unsafe { (*system_table).number_of_table_entries };
    let tables = unsafe { (*system_table).configuration_table } as *const EfiConfigurationTable;
    if count > MAX_CONFIG_TABLES || tables.is_null() {
        kprint!(con_out, "ACPI RSDP    : configuration table rejected\r\n");
        return 0;
    }
    for (wanted, name) in [
        (EFI_ACPI_20_TABLE_GUID, "ACPI 2.0"),
        (EFI_ACPI_10_TABLE_GUID, "ACPI 1.0"),
    ] {
        for index in 0..count {
            let entry = unsafe { &*tables.add(index) };
            if entry.vendor_guid != wanted || entry.vendor_table.is_null() {
                continue;
            }
            let address = entry.vendor_table as u64;
            let bytes = unsafe { core::slice::from_raw_parts(address as *const u8, RSDP_V2_LEN) };
            match niji_loader::acpi::Rsdp::parse(bytes) {
                Ok(rsdp) => {
                    kprint!(
                        con_out,
                        "ACPI RSDP    : {:#x} ({} table, revision {})\r\n",
                        address,
                        name,
                        rsdp.revision
                    );
                    return address;
                }
                Err(err) => kprint!(
                    con_out,
                    "ACPI RSDP    : {} entry {:#x} invalid ({:?})\r\n",
                    name,
                    address,
                    err
                ),
            }
        }
    }
    kprint!(con_out, "ACPI RSDP    : absent\r\n");
    0
}

unsafe fn firmware_dtb(
    system_table: *mut EfiSystemTable,
    con_out: *mut EfiSimpleTextOutputProtocol,
    memory_map: EfiMemoryMapView,
) -> Option<(u64, u64)> {
    const MAX_CONFIG_TABLES: usize = 1024;

    if system_table.is_null() {
        kprint!(con_out, "EFI tables   : system table is null\r\n");
        return None;
    }
    let count = unsafe { (*system_table).number_of_table_entries };
    let tables = unsafe { (*system_table).configuration_table } as *const EfiConfigurationTable;
    kprint!(
        con_out,
        "EFI tables   : count={} base={:#018x}\r\n",
        count,
        tables as u64
    );
    let table_bytes = count.checked_mul(size_of::<EfiConfigurationTable>());
    if count > MAX_CONFIG_TABLES
        || table_bytes.is_none()
        || !is_plausible_firmware_pointer(
            tables as u64,
            table_bytes.unwrap_or(0) as u64,
            core::mem::align_of::<EfiConfigurationTable>() as u64,
        )
        || !unsafe {
            memory_map.contains_firmware_owned_range(tables as u64, table_bytes.unwrap_or(0) as u64)
        }
    {
        kprint!(
            con_out,
            "EFI tables   : rejected count/base before scan\r\n"
        );
        return None;
    }
    for index in 0..count {
        let entry = unsafe { &*tables.add(index) };
        if entry.vendor_guid != EFI_DTB_TABLE_GUID {
            continue;
        }
        let ptr = entry.vendor_table as *const u8;
        kprint!(
            con_out,
            "EFI DTB match: index={} vendor_table={:#018x}\r\n",
            index,
            ptr as u64
        );
        if !is_plausible_firmware_pointer(ptr as u64, 8, 8)
            || !unsafe { memory_map.contains_firmware_owned_range(ptr as u64, 8) }
        {
            kprint!(
                con_out,
                "EFI DTB hdr : pointer rejected before dereference\r\n"
            );
            continue;
        }
        // Read the 8-byte FDT header (magic + totalsize) to validate and size the blob.
        let head = unsafe { core::slice::from_raw_parts(ptr, 8) };
        let magic = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
        let len = fdt_total_size(head).unwrap_or(0) as u64;
        kprint!(
            con_out,
            "EFI DTB hdr : {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x}  magic={:#010x} size={}\r\n",
            head[0],
            head[1],
            head[2],
            head[3],
            head[4],
            head[5],
            head[6],
            head[7],
            magic,
            len
        );
        if !is_fdt_magic(head) {
            kprint!(con_out, "EFI DTB hdr : bad FDT magic; rejected\r\n");
            continue;
        }
        if !(40..=MAX_DTB_BYTES).contains(&len) {
            kprint!(
                con_out,
                "EFI DTB hdr : implausible totalsize {}; rejected\r\n",
                len
            );
            continue;
        }
        if !is_plausible_firmware_pointer(ptr as u64, len, 8)
            || !unsafe { memory_map.contains_firmware_owned_range(ptr as u64, len) }
        {
            kprint!(
                con_out,
                "EFI DTB blob: complete range is outside readable memory; rejected\r\n"
            );
            continue;
        }
        kprint!(
            con_out,
            "device tree  : firmware table @ {:#x} ({} bytes)\r\n",
            ptr as u64,
            len
        );
        return Some((ptr as u64, len));
    }
    None
}

#[cfg(target_arch = "aarch64")]
const PT_DESC_VALID: u64 = 1 << 0;
#[cfg(target_arch = "aarch64")]
const PT_DESC_TABLE_OR_PAGE: u64 = 1 << 1;
#[cfg(target_arch = "aarch64")]
const PT_DESC_AF: u64 = 1 << 10;
#[cfg(target_arch = "aarch64")]
const PT_DESC_SH_INNER: u64 = 3 << 8;
#[cfg(target_arch = "aarch64")]
const PT_DESC_UXN: u64 = 1 << 54;
#[cfg(target_arch = "aarch64")]
const PT_ADDR_MASK: u64 = 0x0000_ffff_ffff_f000;
#[cfg(target_arch = "aarch64")]
const BOOT_MAIR_WB_INDEX: u64 = 7;

#[cfg(target_arch = "aarch64")]
struct BootPageTables {
    next: u64,
    end: u64,
}

#[cfg(target_arch = "aarch64")]
impl BootPageTables {
    unsafe fn alloc(&mut self) -> Option<u64> {
        if self.next >= self.end {
            return None;
        }
        let page = self.next;
        self.next += EFI_PAGE_SIZE;
        unsafe { ptr::write_bytes(page as *mut u8, 0, EFI_PAGE_SIZE as usize) };
        Some(page)
    }
}

#[cfg(target_arch = "aarch64")]
unsafe fn table_desc(table: u64, index: usize) -> u64 {
    unsafe { ((table + index as u64 * 8) as *const u64).read_volatile() }
}

#[cfg(target_arch = "aarch64")]
unsafe fn write_table_desc(table: u64, index: usize, desc: u64) {
    unsafe { ((table + index as u64 * 8) as *mut u64).write_volatile(desc) };
}

#[cfg(target_arch = "aarch64")]
unsafe fn ensure_boot_table(tables: &mut BootPageTables, parent: u64, index: usize) -> Option<u64> {
    let existing = unsafe { table_desc(parent, index) };
    if existing & PT_DESC_VALID != 0 {
        return Some(existing & PT_ADDR_MASK);
    }
    let child = unsafe { tables.alloc()? };
    unsafe { write_table_desc(parent, index, child | PT_DESC_VALID | PT_DESC_TABLE_OR_PAGE) };
    Some(child)
}

/// Construct the temporary TTBR1 tree used only for the first virtual jump into the
/// high-linked kernel. The kernel replaces this tree with its permanent map during M1.
#[cfg(target_arch = "aarch64")]
unsafe fn build_boot_ttbr1(
    boot_services: *mut EfiBootServices,
    virt_base: u64,
    phys_base: u64,
    len: u64,
) -> Option<u64> {
    if len == 0 || virt_base & (EFI_PAGE_SIZE - 1) != 0 || phys_base & (EFI_PAGE_SIZE - 1) != 0 {
        return None;
    }

    let mapped_pages = len.div_ceil(EFI_PAGE_SIZE) as usize;
    // One root plus L1/L2 slack and one L3 table per 2 MiB of image.
    let table_pages = 4usize.saturating_add(mapped_pages.div_ceil(512));
    let mut table_base = 0u64;
    let status = unsafe {
        ((*boot_services).allocate_pages)(
            EFI_ALLOCATE_ANY_PAGES,
            efi_memory_type::LOADER_DATA,
            table_pages,
            &mut table_base,
        )
    };
    if status != EFI_SUCCESS {
        return None;
    }

    unsafe {
        ptr::write_bytes(
            table_base as *mut u8,
            0,
            table_pages * EFI_PAGE_SIZE as usize,
        )
    };
    let root = table_base;
    let mut tables = BootPageTables {
        next: table_base + EFI_PAGE_SIZE,
        end: table_base + table_pages as u64 * EFI_PAGE_SIZE,
    };

    for page in 0..mapped_pages {
        let va = virt_base + page as u64 * EFI_PAGE_SIZE;
        let pa = phys_base + page as u64 * EFI_PAGE_SIZE;
        let l1 = unsafe { ensure_boot_table(&mut tables, root, ((va >> 39) & 0x1ff) as usize)? };
        let l2 = unsafe { ensure_boot_table(&mut tables, l1, ((va >> 30) & 0x1ff) as usize)? };
        let l3 = unsafe { ensure_boot_table(&mut tables, l2, ((va >> 21) & 0x1ff) as usize)? };
        let desc = pa
            | PT_DESC_VALID
            | PT_DESC_TABLE_OR_PAGE
            | PT_DESC_AF
            | PT_DESC_SH_INNER
            | (BOOT_MAIR_WB_INDEX << 2)
            | PT_DESC_UXN;
        unsafe { write_table_desc(l3, ((va >> 12) & 0x1ff) as usize, desc) };
    }

    Some(root)
}

/// Load the high-linked kernel ELF into arbitrary physical pages, copy each `PT_LOAD`
/// segment (zeroing BSS), and construct the temporary TTBR1 map used for entry.
unsafe fn load_kernel(
    boot_services: *mut EfiBootServices,
    root: PayloadSource,
    con_out: *mut EfiSimpleTextOutputProtocol,
) -> Option<KernelLoad> {
    let (buffer, len) = match unsafe { read_esp_file(boot_services, root, KERNEL_ESP_PATH) } {
        Some(file) => file,
        None => {
            kprint!(
                con_out,
                "kernel       : absent (cannot read {})\r\n",
                KERNEL_ESP_PATH
            );
            return None;
        }
    };

    let bytes = unsafe { core::slice::from_raw_parts(buffer as *const u8, len) };
    let image = match parse_elf64(bytes) {
        Ok(image) => image,
        Err(err) => {
            kprint!(con_out, "kernel       : invalid ELF ({:?})\r\n", err);
            unsafe { ((*boot_services).free_pool)(buffer) };
            return None;
        }
    };
    if image.machine != KERNEL_MACHINE {
        kprint!(
            con_out,
            "kernel       : wrong machine {:#x}\r\n",
            image.machine
        );
        unsafe { ((*boot_services).free_pool)(buffer) };
        return None;
    }

    // Let the firmware pick a free physical region (boards differ wildly: QEMU virt
    // RAM is at 0x40000000, the X13s puts conventional memory up at 0xe0000000+).
    // Linked virtual addresses remain fixed; physical placement changes only the
    // backing pages installed into the temporary TTBR1 map.
    let pages = ((image.load_span() + EFI_PAGE_SIZE - 1) / EFI_PAGE_SIZE) as usize;
    // x86_64 (PLAN/025 X1): the kernel is identity-linked at a fixed physical address and has
    // no relocations, so its pages must be exactly the linked ones. GRUB's Multiboot loader has
    // the same requirement. If firmware owns any page of the span, this fails loudly; the fix
    // then is a higher-half link (X1b), not a silent move.
    #[cfg(target_arch = "x86_64")]
    let (allocate_type, mut load_addr) = {
        if image.virt_base != image.load_base || image.load_base & (EFI_PAGE_SIZE - 1) != 0 {
            kprint!(
                con_out,
                "kernel       : x86 image must be identity-linked and page-aligned (virt {:#x}, phys {:#x})\r\n",
                image.virt_base,
                image.load_base
            );
            unsafe { ((*boot_services).free_pool)(buffer) };
            return None;
        }
        (EFI_ALLOCATE_ADDRESS, image.load_base)
    };
    #[cfg(not(target_arch = "x86_64"))]
    let (allocate_type, mut load_addr) = (EFI_ALLOCATE_ANY_PAGES, 0u64);
    // Allocate the kernel into EfiLoaderCode, not EfiLoaderData: strict UEFI (Qualcomm's
    // SC8280XP firmware) maps loader *data* pages non-executable, so a `br` into the
    // copied kernel faults on instruction fetch and never runs its first instruction —
    // the X13s "red flash, no green" symptom. Lax firmware (the Pi's EDK2, QEMU/AAVMF)
    // maps data executable and masks the bug. EfiLoaderCode is what GRUB and the Linux
    // EFI stub use for loaded kernels.
    #[cfg(target_arch = "x86_64")]
    let mut deferred: Option<DeferredMove> = None;
    let status = unsafe {
        ((*boot_services).allocate_pages)(
            allocate_type,
            efi_memory_type::LOADER_CODE,
            pages,
            &mut load_addr,
        )
    };
    if status != EFI_SUCCESS {
        kprint!(
            con_out,
            "kernel       : AllocatePages ({} pages at {:#x}) failed ({:#x})\r\n",
            pages,
            load_addr,
            status
        );
        #[cfg(target_arch = "x86_64")]
        {
            let movable = unsafe {
                report_span_owners(boot_services, con_out, image.load_base, image.load_span())
            };
            let mut staged = 0u64;
            let status = if movable {
                unsafe {
                    ((*boot_services).allocate_pages)(
                        EFI_ALLOCATE_ANY_PAGES,
                        efi_memory_type::LOADER_DATA,
                        pages,
                        &mut staged,
                    )
                }
            } else {
                kprint!(
                    con_out,
                    "kernel       : linked span holds firmware memory the OS must keep\r\n"
                );
                !0
            };
            if status == EFI_SUCCESS {
                kprint!(
                    con_out,
                    "kernel       : span is boot-services memory; staged at {:#x}, moves to {:#x} after ExitBootServices\r\n",
                    staged,
                    image.load_base
                );
                deferred = Some(DeferredMove {
                    staged,
                    linked: image.load_base,
                    len: image.load_span(),
                });
                load_addr = staged;
            }
        }
    }
    #[cfg(target_arch = "x86_64")]
    let staged_ok = deferred.is_some();
    #[cfg(not(target_arch = "x86_64"))]
    let staged_ok = false;
    if status != EFI_SUCCESS && !staged_ok {
        unsafe { ((*boot_services).free_pool)(buffer) };
        return None;
    }

    if image.load_span() != image.virt_span() {
        kprint!(
            con_out,
            "kernel       : physical/virtual spans differ ({:#x}/{:#x})\r\n",
            image.load_span(),
            image.virt_span()
        );
        unsafe { ((*boot_services).free_pool)(buffer) };
        return None;
    }

    let phys_delta = load_addr.wrapping_sub(image.load_base);

    for segment in image.segments() {
        let phys_offset = segment.phys_addr.wrapping_sub(image.load_base);
        let virt_offset = segment.virt_addr.wrapping_sub(image.virt_base);
        if phys_offset != virt_offset {
            kprint!(
                con_out,
                "kernel       : PT_LOAD physical/virtual layout mismatch\r\n"
            );
            unsafe { ((*boot_services).free_pool)(buffer) };
            return None;
        }
        let src = unsafe { (buffer as *const u8).add(segment.file_offset as usize) };
        let dst = segment.phys_addr.wrapping_add(phys_delta) as *mut u8;
        unsafe { ptr::copy_nonoverlapping(src, dst, segment.file_size as usize) };
        let zero = segment.mem_size.saturating_sub(segment.file_size) as usize;
        if zero > 0 {
            unsafe { ptr::write_bytes(dst.add(segment.file_size as usize), 0, zero) };
        }
    }

    unsafe { ((*boot_services).free_pool)(buffer) };

    let entry_offset = match image.virt_offset(image.entry) {
        Some(offset) => offset,
        None => {
            kprint!(
                con_out,
                "kernel       : entry lies outside PT_LOAD span\r\n"
            );
            return None;
        }
    };
    let entry_phys = load_addr.wrapping_add(entry_offset);
    #[cfg(target_arch = "aarch64")]
    let boot_ttbr1 = match unsafe {
        build_boot_ttbr1(boot_services, image.virt_base, load_addr, image.virt_span())
    } {
        Some(root) => root,
        None => {
            kprint!(con_out, "kernel       : TTBR1 bootstrap map failed\r\n");
            return None;
        }
    };
    // x86 enters on the firmware's identity map; the kernel builds its own CR3 in M1.
    #[cfg(not(target_arch = "aarch64"))]
    let boot_ttbr1 = 0;
    kprint!(
        con_out,
        "kernel       : {} phys {:#x}..{:#x} -> virt {:#x} entry {:#x} (trampoline {:#x})\r\n",
        KERNEL_ESP_PATH,
        load_addr,
        load_addr + image.load_span(),
        image.virt_base,
        image.entry,
        entry_phys
    );
    // A deferred x86 image is reported at the address it will run from, not its staging copy.
    #[cfg(target_arch = "x86_64")]
    let run_addr = deferred.map_or(load_addr, |moved| moved.linked);
    #[cfg(not(target_arch = "x86_64"))]
    let run_addr = load_addr;
    Some(KernelLoad {
        entry_virt: image.entry,
        phys: Range::new(run_addr, image.load_span()),
        virt: Range::new(image.virt_base, image.virt_span()),
        boot_ttbr1,
        #[cfg(target_arch = "x86_64")]
        deferred,
    })
}

/// Load an optional initrd from the ESP into **page-aligned** memory. The kernel turns
/// `BootInfo.initrd` into the first physical VMO (PLAN §8.4), and physical VMOs require
/// a page-aligned base — a pool allocation's `+0x18` would be rejected. Absence is
/// honest, not fatal.
///
/// When the boot manifest names a zstd copy (`initrd_zstd` + `initrd_zstd_sha256` +
/// `initrd_size`, PROPOSAL/025 Z1) that copy is fetched instead: about a fifth of the bytes
/// over TFTP. Its SHA-256 is checked before the decoder sees a byte, the decoded length
/// must equal the declared size, and any failure falls back to the raw initrd.
unsafe fn load_initrd(
    boot_services: *mut EfiBootServices,
    root: PayloadSource,
    con_out: *mut EfiSimpleTextOutputProtocol,
) -> (Range, *mut c_void) {
    if let Some((buffer, len)) = unsafe { load_initrd_zstd(boot_services, root, con_out) } {
        kprint!(
            con_out,
            "initrd       : {} @ {:#x} ({} bytes, page-aligned, from zstd)\r\n",
            INITRD_ESP_PATH,
            buffer as u64,
            len
        );
        return (Range::new(buffer as u64, len as u64), buffer);
    }
    match unsafe { read_esp_file_pages(boot_services, root, INITRD_ESP_PATH) } {
        Some((buffer, len)) => {
            kprint!(
                con_out,
                "initrd       : {} @ {:#x} ({} bytes, page-aligned)\r\n",
                INITRD_ESP_PATH,
                buffer as u64,
                len
            );
            (Range::new(buffer as u64, len as u64), buffer)
        }
        None => {
            kprint!(
                con_out,
                "initrd       : absent ({} not staged)\r\n",
                INITRD_ESP_PATH
            );
            (Range::empty(), ptr::null_mut())
        }
    }
}

/// Initrds larger than this are refused before any allocation (a corrupt manifest must not
/// ask the firmware for gigabytes).
const INITRD_MAX_BYTES: u64 = 512 * 1024 * 1024;

/// The compressed path of [`load_initrd`]: `Some((pages, len))` on a verified decode, `None`
/// (after saying why) whenever the raw initrd should be loaded instead.
unsafe fn load_initrd_zstd(
    boot_services: *mut EfiBootServices,
    root: PayloadSource,
    con_out: *mut EfiSimpleTextOutputProtocol,
) -> Option<(*mut c_void, usize)> {
    unsafe {
        load_manifest_zstd(
            boot_services,
            root,
            con_out,
            |cfg| cfg.initrd_zstd(),
            INITRD_MAX_BYTES,
            "initrd zstd  ",
            "raw initrd",
        )
    }
}

/// j934 (SH8-h): the largest root extent file a re-image boot will decode.
#[cfg(feature = "nvme-prepare-root")]
const ROOT_EXTENTS_MAX_BYTES: u64 = 1024 * 1024 * 1024;

/// j934 (SH8-h): the SH8-g root extent file, decoded from the manifest's zstd copy when it names
/// one (Z1's checks: the compressed stream's SHA-256 before decoding, a declared size bounded
/// before allocating), else the raw file as j933 read it.
#[cfg(feature = "nvme-prepare-root")]
unsafe fn load_root_extents(
    boot_services: *mut EfiBootServices,
    root: PayloadSource,
    con_out: *mut EfiSimpleTextOutputProtocol,
) -> Option<(*mut c_void, usize)> {
    unsafe {
        load_manifest_zstd(
            boot_services,
            root,
            con_out,
            |cfg| cfg.root_extents_zstd(),
            ROOT_EXTENTS_MAX_BYTES,
            "root extents ",
            "raw extent file",
        )
        .or_else(|| {
            read_esp_file(
                boot_services,
                root,
                niji_uefi::nvme_prepare_root::EXTENT_PATH,
            )
        })
    }
}

/// A zstd payload the manifest names (path, compressed SHA-256, decoded size), verified and
/// decoded into fresh LoaderData pages. `label` and `fallback` only shape the console lines.
unsafe fn load_manifest_zstd(
    boot_services: *mut EfiBootServices,
    root: PayloadSource,
    con_out: *mut EfiSimpleTextOutputProtocol,
    pick: for<'c> fn(&BootConfig<'c>) -> Option<niji_uefi::InitrdZstd<'c>>,
    max_bytes: u64,
    label: &str,
    fallback: &str,
) -> Option<(*mut c_void, usize)> {
    let (conf_buf, conf_len) = unsafe { read_esp_file(boot_services, root, BOOT_CONFIG_ESP_PATH) }?;
    let conf = unsafe { core::slice::from_raw_parts(conf_buf as *const u8, conf_len) };
    let zstd = core::str::from_utf8(conf)
        .ok()
        .and_then(BootConfig::parse)
        .and_then(|cfg| pick(&cfg));
    // Copy the path out before the manifest's pool buffer is freed.
    let mut path_buf = [0u8; 96];
    let picked = zstd.and_then(|z| {
        let n = z.path.len();
        (n <= path_buf.len()).then(|| {
            path_buf[..n].copy_from_slice(z.path.as_bytes());
            (n, z.sha256, z.size)
        })
    });
    unsafe { ((*boot_services).free_pool)(conf_buf) };
    let (path_len, sha256, size) = picked?;
    let path = core::str::from_utf8(&path_buf[..path_len]).ok()?;
    if size > max_bytes {
        kprint!(
            con_out,
            "{}: declared size {} refused; {}\r\n",
            label,
            size,
            fallback
        );
        return None;
    }

    let (zbuf, zlen) = match unsafe { read_esp_file(boot_services, root, path) } {
        Some(found) => found,
        None => {
            kprint!(con_out, "{}: {} not found; {}\r\n", label, path, fallback);
            return None;
        }
    };
    let compressed = unsafe { core::slice::from_raw_parts(zbuf as *const u8, zlen) };
    let started = counter_ticks();
    if kumo_sha256::digest(compressed) != sha256 {
        kprint!(con_out, "{}: SHA-256 mismatch; {}\r\n", label, fallback);
        unsafe { ((*boot_services).free_pool)(zbuf) };
        return None;
    }
    let hashed = elapsed_ms(started);

    let mut address: u64 = 0;
    let page_count = size.div_ceil(EFI_PAGE_SIZE).max(1) as usize;
    let status = unsafe {
        ((*boot_services).allocate_pages)(
            EFI_ALLOCATE_ANY_PAGES,
            efi_memory_type::LOADER_DATA,
            page_count,
            &mut address,
        )
    };
    if status != EFI_SUCCESS || address == 0 {
        kprint!(
            con_out,
            "{}: {} pages refused; {}\r\n",
            label,
            page_count,
            fallback
        );
        unsafe { ((*boot_services).free_pool)(zbuf) };
        return None;
    }
    let out = unsafe { core::slice::from_raw_parts_mut(address as *mut u8, size as usize) };
    let decode_started = counter_ticks();
    let decoded = ruzstd::decoding::FrameDecoder::new().decode_all(compressed, out);
    let decode_ms = elapsed_ms(decode_started);
    unsafe { ((*boot_services).free_pool)(zbuf) };
    match decoded {
        Ok(n) if n as u64 == size => {
            kprint!(
                con_out,
                "{}: {} -> {} bytes, sha256 ok ({} ms), decoded in {} ms, heap peak {} KiB\r\n",
                label,
                zlen,
                n,
                hashed.unwrap_or(0),
                decode_ms.unwrap_or(0),
                pool_alloc::peak() / 1024
            );
            Some((address as *mut c_void, n))
        }
        Ok(n) => {
            kprint!(
                con_out,
                "{}: decoded {} bytes, manifest says {}; {}\r\n",
                label,
                n,
                size,
                fallback
            );
            None
        }
        Err(_) => {
            kprint!(con_out, "{}: decode failed; {}\r\n", label, fallback);
            None
        }
    }
    // The pages of a failed decode stay LoaderData; the raw path allocates its own. A boot
    // that reaches that fallback has bigger questions than 10 MB of leaked loader pages.
}

/// The heap `ruzstd` needs (its window and tables), served from the firmware pool while boot
/// services exist. Only the zstd initrd path allocates; [`disable`] runs before
/// ExitBootServices, after which an allocation fails (null) instead of touching a pool the
/// firmware no longer owns.
mod pool_alloc {
    use super::{efi_memory_type, EfiBootServices, EFI_SUCCESS};
    use core::alloc::{GlobalAlloc, Layout};
    use core::ffi::c_void;
    use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

    static BOOT_SERVICES: AtomicPtr<EfiBootServices> = AtomicPtr::new(core::ptr::null_mut());
    static LIVE: AtomicUsize = AtomicUsize::new(0);
    static PEAK: AtomicUsize = AtomicUsize::new(0);

    pub fn enable(boot_services: *mut EfiBootServices) {
        BOOT_SERVICES.store(boot_services, Ordering::SeqCst);
    }

    pub fn disable() {
        BOOT_SERVICES.store(core::ptr::null_mut(), Ordering::SeqCst);
    }

    /// Highest simultaneous bytes requested since boot.
    pub fn peak() -> usize {
        PEAK.load(Ordering::Relaxed)
    }

    struct Pool;

    // Each block is over-allocated by `align + 8`; the pool pointer is stored in the 8 bytes
    // just below the aligned address handed out, so `dealloc` can free it.
    unsafe impl GlobalAlloc for Pool {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let bs = BOOT_SERVICES.load(Ordering::SeqCst);
            if bs.is_null() {
                return core::ptr::null_mut();
            }
            let align = layout.align().max(8);
            let Some(total) = layout.size().checked_add(align + 8) else {
                return core::ptr::null_mut();
            };
            let mut raw: *mut c_void = core::ptr::null_mut();
            let status =
                unsafe { ((*bs).allocate_pool)(efi_memory_type::LOADER_DATA, total, &mut raw) };
            if status != EFI_SUCCESS || raw.is_null() {
                return core::ptr::null_mut();
            }
            let aligned = (raw as usize + 8 + align - 1) & !(align - 1);
            unsafe { *((aligned - 8) as *mut usize) = raw as usize };
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
            aligned as *mut u8
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
            let bs = BOOT_SERVICES.load(Ordering::SeqCst);
            if bs.is_null() || ptr.is_null() {
                return; // after ExitBootServices the pool is gone; nothing to hand back
            }
            let raw = unsafe { *((ptr as usize - 8) as *const usize) } as *mut c_void;
            unsafe { ((*bs).free_pool)(raw) };
        }
    }

    #[cfg(not(test))]
    #[global_allocator]
    static POOL: Pool = Pool;
}

/// A pool allocation for the `BootInfo` so it survives ExitBootServices.
unsafe fn alloc_bootinfo(boot_services: *mut EfiBootServices) -> Option<*mut BootInfo> {
    let mut ptr: *mut c_void = ptr::null_mut();
    let status = unsafe {
        ((*boot_services).allocate_pool)(
            efi_memory_type::LOADER_DATA,
            // j932 (SH8-f): the boot command line lives right after the struct, in the same
            // LoaderData allocation, so it lasts exactly as long as BootInfo does.
            size_of::<BootInfo>() + kumo_abi::boot::CMDLINE_MAX,
            &mut ptr,
        )
    };
    if status != EFI_SUCCESS || ptr.is_null() {
        None
    } else {
        Some(ptr as *mut BootInfo)
    }
}

struct MemBufs {
    desc: *mut c_void,
    desc_cap: usize,
    regions: *mut MemRegion,
    region_cap: usize,
}

#[derive(Clone, Copy)]
struct EfiMemoryMapView {
    descriptors: *const u8,
    count: usize,
    descriptor_size: usize,
}

unsafe fn stamp_framebuffer_ram(boot: *mut BootInfo, proven: bool) {
    unsafe { (*boot).flags &= !BootInfo::FLAG_FRAMEBUFFER_RESERVED_RAM };
    if proven {
        unsafe { (*boot).flags |= BootInfo::FLAG_FRAMEBUFFER_RESERVED_RAM };
    }
}

/// Firmware's GCD distinguishes tested system RAM from MMIO and unspecified
/// reserved resources. An EFI Reserved type or cacheability flag alone cannot.
/// Validate every table/code pointer before invoking the single getter. — KESTREL
unsafe fn framebuffer_ram(
    system: *mut EfiSystemTable,
    map: EfiMemoryMapView,
    fb: Framebuffer,
    diagnose: bool,
) -> Option<Range> {
    let bytes = map.count.checked_mul(map.descriptor_size)?;
    if bytes == 0 || bytes > isize::MAX as usize || map.descriptors.is_null() {
        return None;
    }
    let span = reserved_framebuffer_span(
        fb,
        unsafe { core::slice::from_raw_parts(map.descriptors, bytes) },
        map.descriptor_size,
    )?;
    if !is_plausible_firmware_pointer(system as u64, size_of::<EfiSystemTable>() as u64, 8)
        || !unsafe {
            map.contains_firmware_owned_range(system as u64, size_of::<EfiSystemTable>() as u64)
        }
    {
        return None;
    }
    let count = unsafe { (*system).number_of_table_entries };
    let tables = unsafe { (*system).configuration_table } as *const EfiConfigurationTable;
    let len = count.checked_mul(size_of::<EfiConfigurationTable>())? as u64;
    if count == 0
        || count > 1024
        || !is_plausible_firmware_pointer(tables as u64, len, 8)
        || !unsafe { map.contains_firmware_owned_range(tables as u64, len) }
    {
        return None;
    }
    let mut service = None;
    for i in 0..count {
        let entry = unsafe { &*tables.add(i) };
        if entry.vendor_guid == DXE_SERVICES_GUID {
            if service
                .replace(entry.vendor_table.cast::<DxeServices>())
                .is_some()
            {
                return None;
            }
        }
    }
    // This EDK2 image places its constant DXE table in BootServicesCode, while
    // PI specifies BootServicesData. Both are readable, firmware-owned storage
    // until exit; the getter still requires code backing. — KESTREL
    let service = service?;
    let prefix = size_of::<DxeServices>() as u64;
    if !is_plausible_firmware_pointer(service as u64, prefix, 8)
        || !unsafe {
            map.contains_range_matching(service as u64, prefix, |kind| {
                matches!(
                    kind,
                    efi_memory_type::BOOT_SERVICES_DATA | efi_memory_type::BOOT_SERVICES_CODE
                )
            })
        }
    {
        if diagnose {
            unsafe { report_efi_pointer(map, service as u64, b"DXE table", (*system).con_out) };
        }
        return None;
    }
    let service = unsafe { &*service };
    let header_len = u64::from(service.header.header_size);
    if service.header.signature != 0x5652_4553_5f45_5844
        || !(prefix..=4096).contains(&header_len)
        || !unsafe {
            map.contains_range_matching(service as *const _ as u64, header_len, |kind| {
                matches!(
                    kind,
                    efi_memory_type::BOOT_SERVICES_DATA | efi_memory_type::BOOT_SERVICES_CODE
                )
            })
        }
    {
        return None;
    }
    let getter = service.get_memory_space_descriptor;
    if !is_plausible_firmware_pointer(getter as u64, 4, 4)
        || !unsafe {
            map.contains_range_matching(getter as u64, 4, |kind| {
                matches!(
                    kind,
                    efi_memory_type::BOOT_SERVICES_CODE
                        | efi_memory_type::RUNTIME_SERVICES_CODE
                        | efi_memory_type::LOADER_CODE
                )
            })
        }
    {
        if diagnose {
            unsafe { report_efi_pointer(map, getter as u64, b"GCD getter", (*system).con_out) };
        }
        return None;
    }
    let get: extern "efiapi" fn(u64, *mut GcdMemoryDescriptor) -> EfiStatus =
        unsafe { core::mem::transmute(getter) };
    let mut descriptor = GcdMemoryDescriptor::default();
    let status = get(span.start, &mut descriptor);
    if status != EFI_SUCCESS || !descriptor.contains_system_ram(span) {
        return None;
    }
    Some(span)
}

// Diagnostics are requested only for the provisional lookup. Never print after
// the final map key has been obtained. The raw buffer is internally owned. — KESTREL
unsafe fn report_efi_pointer(
    map: EfiMemoryMapView,
    address: u64,
    name: &[u8],
    out: *mut EfiSimpleTextOutputProtocol,
) {
    for i in 0..map.count {
        let p = unsafe { map.descriptors.add(i * map.descriptor_size) };
        let base = unsafe { ptr::read_unaligned(p.add(8).cast::<u64>()) };
        let pages = unsafe { ptr::read_unaligned(p.add(24).cast::<u64>()) };
        let Some(end) = pages
            .checked_mul(4096)
            .and_then(|len| base.checked_add(len))
        else {
            continue;
        };
        if base <= address && address < end {
            kprint!(
                out,
                "GOP RAM refuse: {} {:#x}, EFI type {} at {:#x}+{:#x}\r\n",
                core::str::from_utf8(name).unwrap_or("pointer"),
                address,
                unsafe { ptr::read_unaligned(p.cast::<u32>()) },
                base,
                end - base
            );
        }
    }
}

impl EfiMemoryMapView {
    /// Check a range against raw EFI types before the lossy `MemRegionKind` conversion. This keeps
    /// Conventional and Unusable pages distinct and rejects both before any raw read.
    /// — KESTREL 2026-07-17
    ///
    /// # Safety
    /// The descriptor buffer must remain live and contain `count` entries of `descriptor_size`.
    unsafe fn contains_firmware_owned_range(self, address: u64, byte_len: u64) -> bool {
        unsafe {
            self.contains_range_matching(address, byte_len, efi_memory_type_is_firmware_owned)
        }
    }

    unsafe fn contains_range_matching(
        self,
        address: u64,
        byte_len: u64,
        accepts: fn(u32) -> bool,
    ) -> bool {
        let Some(end) = address.checked_add(byte_len) else {
            return false;
        };
        if address >= end || self.descriptor_size < 32 {
            return false;
        }
        for index in 0..self.count {
            let descriptor = unsafe { self.descriptors.add(index * self.descriptor_size) };
            let efi_type = unsafe { ptr::read_unaligned(descriptor as *const u32) };
            if !accepts(efi_type) {
                continue;
            }
            let start = unsafe { ptr::read_unaligned(descriptor.add(8) as *const u64) };
            let pages = unsafe { ptr::read_unaligned(descriptor.add(24) as *const u64) };
            let Some(region_len) = pages.checked_mul(EFI_PAGE_SIZE) else {
                continue;
            };
            let Some(region_end) = start.checked_add(region_len) else {
                continue;
            };
            if start <= address && end <= region_end {
                return true;
            }
        }
        false
    }
}

const fn ranges_overlap(a_start: u64, a_len: u64, b_start: u64, b_len: u64) -> bool {
    let Some(a_end) = a_start.checked_add(a_len) else {
        return true;
    };
    let Some(b_end) = b_start.checked_add(b_len) else {
        return true;
    };
    a_start < b_end && b_start < a_end
}

/// Print every firmware memory descriptor overlapping `[start, start + len)` that is not free
/// conventional memory: why a fixed-address kernel placement was refused (PLAN/025 X1).
/// Returns true when the span is fully described and every owner is boot-services memory,
/// which becomes the OS's at ExitBootServices: the image can be staged and moved then.
#[cfg(target_arch = "x86_64")]
unsafe fn report_span_owners(
    boot_services: *mut EfiBootServices,
    con_out: *mut EfiSimpleTextOutputProtocol,
    start: u64,
    len: u64,
) -> bool {
    let Some(bufs) = (unsafe { prepare_memory_buffers(boot_services) }) else {
        return false;
    };
    let mut movable = false;
    if let Some((_, _, _, map)) = unsafe { snapshot_memory(boot_services, &bufs) } {
        movable = true;
        for (efi_type, phys, desc_end) in unsafe { efi_descriptors(map) } {
            if efi_type != efi_memory_type::CONVENTIONAL
                && phys < start.saturating_add(len)
                && start < desc_end
            {
                kprint!(
                    con_out,
                    "  span owner : {} at {:#x}..{:#x}\r\n",
                    efi_type_name(efi_type),
                    phys,
                    desc_end
                );
                movable &= is_boot_services_type(efi_type);
            }
        }
        movable &= unsafe { span_fully_described(map, start, len) };
    }
    unsafe { release_memory_buffers(boot_services, bufs) };
    movable
}

/// `(type, start, end)` of each raw EFI memory descriptor.
#[cfg(target_arch = "x86_64")]
unsafe fn efi_descriptors(map: EfiMemoryMapView) -> impl Iterator<Item = (u32, u64, u64)> {
    (0..map.count).map(move |index| {
        let base = unsafe { map.descriptors.add(index * map.descriptor_size) };
        let efi_type = unsafe { ptr::read_unaligned(base as *const u32) };
        let phys = unsafe { ptr::read_unaligned(base.add(8) as *const u64) };
        let pages = unsafe { ptr::read_unaligned(base.add(24) as *const u64) };
        (
            efi_type,
            phys,
            phys.saturating_add(pages.saturating_mul(EFI_PAGE_SIZE)),
        )
    })
}

#[cfg(target_arch = "x86_64")]
fn is_boot_services_type(efi_type: u32) -> bool {
    efi_type == efi_memory_type::BOOT_SERVICES_CODE
        || efi_type == efi_memory_type::BOOT_SERVICES_DATA
}

#[cfg(target_arch = "x86_64")]
fn efi_type_name(efi_type: u32) -> &'static str {
    match efi_type {
        0 => "Reserved",
        1 => "LoaderCode",
        2 => "LoaderData",
        3 => "BootServicesCode",
        4 => "BootServicesData",
        5 => "RuntimeServicesCode",
        6 => "RuntimeServicesData",
        7 => "Conventional",
        8 => "Unusable",
        9 => "ACPIReclaim",
        10 => "ACPINVS",
        11 => "MMIO",
        12 => "MMIOPortSpace",
        13 => "PalCode",
        14 => "Persistent",
        _ => "Unknown",
    }
}

/// True when every byte of `[start, start + len)` lies in some descriptor (a hole is not RAM).
#[cfg(target_arch = "x86_64")]
unsafe fn span_fully_described(map: EfiMemoryMapView, start: u64, len: u64) -> bool {
    let end = start.saturating_add(len);
    let mut cursor = start;
    // Descriptors are not guaranteed sorted; sweep until no descriptor extends the cursor.
    loop {
        let before = cursor;
        for (_, phys, desc_end) in unsafe { efi_descriptors(map) } {
            if phys <= cursor && cursor < desc_end {
                cursor = desc_end;
            }
        }
        if cursor >= end {
            return true;
        }
        if cursor == before {
            return false;
        }
    }
}

/// Why `moved` cannot be copied to its linked span right now, or `None` when it can. Run on
/// the provisional map before ExitBootServices (so a refusal can still return to firmware) and
/// again on the final map after it, immediately before the copy.
#[cfg(target_arch = "x86_64")]
unsafe fn deferred_move_hazard(moved: DeferredMove, map: EfiMemoryMapView) -> Option<&'static str> {
    let (start, end) = (moved.linked, moved.linked.saturating_add(moved.len));
    let overlaps = |a: u64, b: u64| a < end && start < b;
    if !unsafe { span_fully_described(map, start, moved.len) } {
        return Some("linked span is not all RAM");
    }
    let rsp: u64;
    unsafe { core::arch::asm!("mov {}, rsp", out(reg) rsp, options(nomem, nostack)) };
    for (efi_type, phys, desc_end) in unsafe { efi_descriptors(map) } {
        if !overlaps(phys, desc_end) {
            continue;
        }
        if efi_type != efi_memory_type::CONVENTIONAL && !is_boot_services_type(efi_type) {
            return Some("linked span holds memory the OS must keep");
        }
        if phys <= rsp && rsp < desc_end {
            return Some("linked span holds the loader's stack");
        }
    }
    let mut pseudo = [0u8; 10];
    unsafe { core::arch::asm!("sgdt [{}]", in(reg) pseudo.as_mut_ptr(), options(nostack)) };
    let gdt = u64::from_le_bytes(pseudo[2..10].try_into().unwrap_or([0; 8]));
    let gdt_len = u64::from(u16::from_le_bytes([pseudo[0], pseudo[1]])) + 1;
    unsafe { core::arch::asm!("sidt [{}]", in(reg) pseudo.as_mut_ptr(), options(nostack)) };
    let idt = u64::from_le_bytes(pseudo[2..10].try_into().unwrap_or([0; 8]));
    let idt_len = u64::from(u16::from_le_bytes([pseudo[0], pseudo[1]])) + 1;
    if overlaps(gdt, gdt + gdt_len) || overlaps(idt, idt + idt_len) {
        return Some("linked span holds the firmware GDT/IDT");
    }
    if unsafe { page_tables_overlap(start, end) } {
        return Some("linked span holds the firmware page tables");
    }
    None
}

/// Whether any frame of the 4-level page-table tree under CR3 lies in `[start, end)`.
#[cfg(target_arch = "x86_64")]
unsafe fn page_tables_overlap(start: u64, end: u64) -> bool {
    const PRESENT: u64 = 1;
    const HUGE: u64 = 1 << 7;
    const ADDRESS: u64 = 0x000f_ffff_ffff_f000;
    let inside = |frame: u64| start < frame.saturating_add(4096) && frame < end;
    let read =
        |table: u64, index: usize| unsafe { ptr::read_volatile((table as *const u64).add(index)) };
    let cr3: u64;
    unsafe { core::arch::asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack)) };
    let root = cr3 & ADDRESS;
    if inside(root) {
        return true;
    }
    for pml4_index in 0..512 {
        let pml4e = read(root, pml4_index);
        if pml4e & PRESENT == 0 {
            continue;
        }
        let pdpt = pml4e & ADDRESS;
        if inside(pdpt) {
            return true;
        }
        for pdpt_index in 0..512 {
            let pdpte = read(pdpt, pdpt_index);
            if pdpte & PRESENT == 0 || pdpte & HUGE != 0 {
                continue;
            }
            let pd = pdpte & ADDRESS;
            if inside(pd) {
                return true;
            }
            for pd_index in 0..512 {
                let pde = read(pd, pd_index);
                if pde & PRESENT != 0 && pde & HUGE == 0 && inside(pde & ADDRESS) {
                    return true;
                }
            }
        }
    }
    false
}

/// After ExitBootServices there is no firmware console: report a refused move on COM1, the
/// same port the kernel's console uses, then stop.
#[cfg(target_arch = "x86_64")]
fn com1_halt(reason: &str) -> ! {
    const COM1: u16 = 0x3f8;
    for byte in b"\r\nNijigumo: kernel move refused after ExitBootServices: "
        .iter()
        .chain(reason.as_bytes())
        .chain(b"\r\n")
    {
        for _ in 0..100_000 {
            let status: u8;
            unsafe {
                core::arch::asm!("in al, dx", out("al") status, in("dx") COM1 + 5, options(nomem, nostack))
            };
            if status & 0x20 != 0 {
                break;
            }
        }
        unsafe {
            core::arch::asm!("out dx, al", in("dx") COM1, in("al") *byte, options(nomem, nostack))
        };
    }
    spin_forever()
}

/// Release a temporary memory-map snapshot before the final handoff buffers are prepared.
unsafe fn release_memory_buffers(boot_services: *mut EfiBootServices, bufs: MemBufs) {
    unsafe { ((*boot_services).free_pool)(bufs.regions as *mut c_void) };
    unsafe { ((*boot_services).free_pool)(bufs.desc) };
}

/// Pre-allocate the descriptor + `MemRegion` buffers used to snapshot the memory
/// map. Must run *before* ExitBootServices, since no allocation is possible after.
unsafe fn prepare_memory_buffers(boot_services: *mut EfiBootServices) -> Option<MemBufs> {
    let mut map_size: usize = 0;
    let mut map_key: usize = 0;
    let mut desc_size: usize = 0;
    let mut desc_version: u32 = 0;
    let _ = unsafe {
        ((*boot_services).get_memory_map)(
            &mut map_size,
            ptr::null_mut(),
            &mut map_key,
            &mut desc_size,
            &mut desc_version,
        )
    };
    if map_size == 0 || desc_size == 0 {
        return None;
    }

    // Slack for the descriptor + region allocations we are about to make.
    let cap = map_size + desc_size * 8;
    let mut desc: *mut c_void = ptr::null_mut();
    let status = unsafe {
        ((*boot_services).allocate_pool)(efi_memory_type::BOOT_SERVICES_DATA, cap, &mut desc)
    };
    if status != EFI_SUCCESS || desc.is_null() {
        return None;
    }

    let region_cap = cap / desc_size;
    let mut regions: *mut c_void = ptr::null_mut();
    let status = unsafe {
        ((*boot_services).allocate_pool)(
            efi_memory_type::LOADER_DATA,
            region_cap * size_of::<MemRegion>(),
            &mut regions,
        )
    };
    if status != EFI_SUCCESS || regions.is_null() {
        unsafe { ((*boot_services).free_pool)(desc) };
        return None;
    }

    Some(MemBufs {
        desc,
        desc_cap: cap,
        regions: regions as *mut MemRegion,
        region_cap,
    })
}

/// Snapshot the current memory map into the prepared buffers, converting each
/// descriptor into a `MemRegion`. Returns `(regions_ptr, count, map_key, raw_map)`; the `map_key`
/// is what ExitBootServices must be called with, while `raw_map` preserves EFI memory types for
/// pre-dereference ownership checks.
unsafe fn snapshot_memory(
    boot_services: *mut EfiBootServices,
    bufs: &MemBufs,
) -> Option<(u64, u64, usize, EfiMemoryMapView)> {
    let mut map_size = bufs.desc_cap;
    let mut map_key: usize = 0;
    let mut desc_size: usize = 0;
    let mut desc_version: u32 = 0;
    let status = unsafe {
        ((*boot_services).get_memory_map)(
            &mut map_size,
            bufs.desc,
            &mut map_key,
            &mut desc_size,
            &mut desc_version,
        )
    };
    if status != EFI_SUCCESS
        || desc_size < 40
        || map_size > bufs.desc_cap
        || map_size % desc_size != 0
        || map_size / desc_size > bufs.region_cap
    {
        return None;
    }

    let count = map_size / desc_size;
    let mut written = 0usize;
    let mut i = 0usize;
    while i < count && written < bufs.region_cap {
        let base = unsafe { (bufs.desc as *const u8).add(i * desc_size) };
        let efi_type = unsafe { ptr::read_unaligned(base as *const u32) };
        let phys = unsafe { ptr::read_unaligned(base.add(8) as *const u64) };
        let pages = unsafe { ptr::read_unaligned(base.add(24) as *const u64) };
        let region = MemRegion {
            range: Range::new(phys, pages.saturating_mul(EFI_PAGE_SIZE)),
            kind: mem_region_kind_from_efi(efi_type),
            _reserved: 0,
        };
        unsafe { bufs.regions.add(written).write(region) };
        written += 1;
        i += 1;
    }

    Some((
        bufs.regions as u64,
        written as u64,
        map_key,
        EfiMemoryMapView {
            descriptors: bufs.desc as *const u8,
            count,
            descriptor_size: desc_size,
        },
    ))
}

fn gop_format_name(pixel_format: u32) -> &'static str {
    match pixel_format {
        efi_pixel_format::RGB_RESERVED_8 => "RGB",
        efi_pixel_format::BGR_RESERVED_8 => "BGR",
        efi_pixel_format::BIT_MASK => "MASK",
        efi_pixel_format::BLT_ONLY => "BLT",
        _ => "?",
    }
}

/// ` #N WxH FMT` for each mode of one `GOP mode list` line.
struct GopModeRow<'a>(&'a [GopMode]);

impl fmt::Display for GopModeRow<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for m in self.0 {
            write!(
                f,
                " #{} {}x{} {}",
                m.number,
                m.width,
                m.height,
                gop_format_name(m.pixel_format)
            )?;
        }
        Ok(())
    }
}

/// The current GOP mode, as the mode structure describes it.
unsafe fn current_gop_mode(gop: *mut EfiGraphicsOutputProtocol) -> GopMode {
    let mode = unsafe { (*gop).mode };
    let info = unsafe { (*mode).info };
    let number = unsafe { (*mode).mode };
    if info.is_null() {
        return GopMode {
            number,
            width: 0,
            height: 0,
            pixel_format: efi_pixel_format::BLT_ONLY,
        };
    }
    unsafe {
        GopMode {
            number,
            width: (*info).horizontal_resolution,
            height: (*info).vertical_resolution,
            pixel_format: effective_pixel_format((*info).pixel_format, (*info).pixel_information),
        }
    }
}

/// List every mode the GOP offers and keep the firmware's choice unless it left the VGA
/// fallback (or no linear buffer); then set the largest linear mode within
/// [`GOP_FALLBACK_MAX`] (`choose_gop_mode`). A refused SetMode keeps the firmware's mode.
///
/// QueryMode's buffers are boot-services pool, which KUMO reclaims at ExitBootServices, so
/// they are not freed: FreePool on a buffer a non-conforming firmware did not pool-allocate
/// would be worse than leaving ~40 bytes per mode until the handoff.
unsafe fn select_gop_mode(
    con_out: *mut EfiSimpleTextOutputProtocol,
    gop: *mut EfiGraphicsOutputProtocol,
) {
    let mode = unsafe { (*gop).mode };
    let max_mode = unsafe { (*mode).max_mode };
    let current = unsafe { current_gop_mode(gop) };
    let empty = GopMode {
        number: 0,
        width: 0,
        height: 0,
        pixel_format: efi_pixel_format::BLT_ONLY,
    };
    let mut modes = [empty; MAX_GOP_MODES];
    let mut count = 0;
    for number in 0..max_mode.min(MAX_GOP_MODES as u32) {
        let mut size = 0usize;
        let mut info: *mut EfiGraphicsOutputModeInformation = ptr::null_mut();
        let status = unsafe { ((*gop).query_mode)(gop, number, &mut size, &mut info) };
        if status != EFI_SUCCESS
            || info.is_null()
            || size < size_of::<EfiGraphicsOutputModeInformation>()
        {
            continue;
        }
        modes[count] = unsafe {
            GopMode {
                number,
                width: (*info).horizontal_resolution,
                height: (*info).vertical_resolution,
                pixel_format: effective_pixel_format(
                    (*info).pixel_format,
                    (*info).pixel_information,
                ),
            }
        };
        count += 1;
    }
    let modes = &modes[..count];

    kprint!(
        con_out,
        "GOP modes    : {} of {} queried, current #{} {}x{} {}\r\n",
        count,
        max_mode,
        current.number,
        current.width,
        current.height,
        gop_format_name(current.pixel_format)
    );
    for row in modes.chunks(GOP_MODES_PER_LINE) {
        kprint!(con_out, "GOP mode list:{}\r\n", GopModeRow(row));
    }

    match choose_gop_mode(current, modes) {
        GopChoice::KeepFirmware => kprint!(
            con_out,
            "GOP choice   : firmware mode #{} {}x{} kept\r\n",
            current.number,
            current.width,
            current.height
        ),
        GopChoice::KeepNoBetter => kprint!(
            con_out,
            "GOP choice   : firmware left #{} {}x{} {}; no larger linear mode within {}x{}, kept\r\n",
            current.number,
            current.width,
            current.height,
            gop_format_name(current.pixel_format),
            GOP_FALLBACK_MAX.0,
            GOP_FALLBACK_MAX.1
        ),
        GopChoice::Switch(next) => {
            let status = unsafe { ((*gop).set_mode)(gop, next.number) };
            let now = unsafe { current_gop_mode(gop) };
            if status == EFI_SUCCESS && now.number == next.number {
                kprint!(
                    con_out,
                    "GOP choice   : firmware left #{} {}x{} {}; set #{} {}x{} {}\r\n",
                    current.number,
                    current.width,
                    current.height,
                    gop_format_name(current.pixel_format),
                    now.number,
                    now.width,
                    now.height,
                    gop_format_name(now.pixel_format)
                );
            } else {
                kprint!(
                    con_out,
                    "GOP choice   : SetMode #{} {}x{} refused ({:#x}); now #{} {}x{}\r\n",
                    next.number,
                    next.width,
                    next.height,
                    status,
                    now.number,
                    now.width,
                    now.height
                );
            }
        }
    }
}

/// Locate the active GOP and read its framebuffer. Only a usable *linear* buffer
/// (nonzero base/size, RGB/BGR) is accepted; a BltOnly GOP is reported absent.
unsafe fn discover_framebuffer(
    boot_services: *mut EfiBootServices,
    con_out: *mut EfiSimpleTextOutputProtocol,
) -> Option<Framebuffer> {
    let mut gop: *mut EfiGraphicsOutputProtocol = ptr::null_mut();
    let status = unsafe {
        ((*boot_services).locate_protocol)(
            &GRAPHICS_OUTPUT_GUID,
            ptr::null_mut(),
            &mut gop as *mut _ as *mut *mut c_void,
        )
    };
    if status != EFI_SUCCESS || gop.is_null() {
        kprint!(
            con_out,
            "framebuffer  : absent (GOP locate {:#x})\r\n",
            status
        );
        return None;
    }

    if unsafe { (*gop).mode }.is_null() {
        kprint!(con_out, "framebuffer  : absent (GOP mode null)\r\n");
        return None;
    }
    unsafe { select_gop_mode(con_out, gop) };

    // SetMode rewrites the mode's fields (and may move them), so read them afresh.
    let mode = unsafe { (*gop).mode };
    if mode.is_null() {
        kprint!(con_out, "framebuffer  : absent (GOP mode null)\r\n");
        return None;
    }
    let base = unsafe { (*mode).frame_buffer_base };
    let len = unsafe { (*mode).frame_buffer_size } as u64;
    let info = unsafe { (*mode).info };
    let (width, height, stride, raw_format, masks) = if info.is_null() {
        (0, 0, 0, efi_pixel_format::BLT_ONLY, [0; 4])
    } else {
        unsafe {
            (
                (*info).horizontal_resolution,
                (*info).vertical_resolution,
                (*info).pixels_per_scan_line,
                (*info).pixel_format,
                (*info).pixel_information,
            )
        }
    };
    // j905: an x888 PixelBitMask mode is a byte layout after all (gigaboot does the same).
    let pixel_format = effective_pixel_format(raw_format, masks);
    if raw_format == efi_pixel_format::BIT_MASK {
        kprint!(
            con_out,
            "GOP bitmask  : R {:#010x} G {:#010x} B {:#010x} X {:#010x} -> {}\r\n",
            masks[0],
            masks[1],
            masks[2],
            masks[3],
            gop_format_name(pixel_format)
        );
    }

    let fb = framebuffer_from_gop(base, len, width, height, stride, pixel_format);
    if base == 0 || len == 0 || fb.format == FramebufferFormat::Unknown {
        kprint!(
            con_out,
            "framebuffer  : GOP {}x{} present but no linear buffer - absent\r\n",
            width,
            height
        );
        return None;
    }

    kprint!(
        con_out,
        "framebuffer  : {}x{} {} @ {:#x} ({} KiB)\r\n",
        fb.width,
        fb.height,
        fb_format_name(fb.format),
        fb.phys,
        fb.len >> 10
    );
    Some(fb)
}

/// Make the freshly-copied kernel visible to instruction fetch, enable its temporary
/// TTBR1 map, then branch to the high virtual entry with `x0 = BootInfo*`. Never returns.
///
/// The loader wrote the kernel's `.text` (and patched relocations) with ordinary
/// stores, which sit **dirty in the D-cache**. Real ARM cores do not keep the I- and
/// D-caches coherent, so before fetching that code we must clean each written line —
/// to the Point of *Coherency* (`dc civac`), not just the PoU: on cores whose I-cache
/// fills below the PoU (some DSU/big.LITTLE configs, incl. the SC8280XP) a clean-to-PoU
/// leaves the code stale and the kernel never executes its first instruction. Then we
/// invalidate the I-cache (`ic iallu`). It all appears to work on QEMU, whose caches are
/// modelled coherently. `image_base..image_base+len` is the loaded image (`kernel.phys`).
#[cfg(target_arch = "aarch64")]
unsafe fn jump_to_kernel(
    entry: u64,
    boot_ttbr1: u64,
    boot: *const BootInfo,
    image_base: u64,
    image_len: u64,
) -> ! {
    unsafe {
        let line = dcache_line_size();
        let mut addr = image_base & !(line - 1);
        let end = image_base.wrapping_add(image_len);
        while addr < end {
            core::arch::asm!("dc civac, {a}", a = in(reg) addr, options(nostack, preserves_flags));
            addr = addr.wrapping_add(line);
        }

        // EDK2-on-RPi enters the OS at EL2; the X13s firmware enters at EL1. The kernel is
        // linked high and programs the EL1 translation regime, so at EL2 the `br` below
        // instruction-aborts at zeroth-level translation (the top half is untranslatable
        // under TTBR0_EL2, non-VHE). When we are at EL2, drop to EL1 first: reuse the
        // firmware's EL2 identity map as TTBR0_EL1, install the boot map as TTBR1_EL1,
        // mirror the EL2 T0/PS fields into TCR_EL1, enable the EL1 MMU, and `eret` to the
        // high entry. (E2H is assumed 0, as on RPi EDK2 / QEMU AAVMF; it is cleared below.)
        let current_el: u64;
        core::arch::asm!(
            "mrs {el}, CurrentEL",
            el = out(reg) current_el,
            options(nomem, nostack, preserves_flags),
        );
        if (current_el >> 2) & 0b11 == 2 {
            let tcr_el2: u64;
            let mair_el2: u64;
            let ttbr0_el2: u64;
            let sctlr_el1: u64;
            let hcr_el2: u64;
            core::arch::asm!(
                "mrs {tcr}, tcr_el2",
                "mrs {mair}, mair_el2",
                "mrs {ttbr0}, ttbr0_el2",
                "mrs {sctlr}, sctlr_el1",
                "mrs {hcr}, hcr_el2",
                tcr = out(reg) tcr_el2,
                mair = out(reg) mair_el2,
                ttbr0 = out(reg) ttbr0_el2,
                sctlr = out(reg) sctlr_el1,
                hcr = out(reg) hcr_el2,
                options(nomem, nostack, preserves_flags),
            );

            // TCR_EL1: keep the firmware's T0SZ/IRGN0/ORGN0/SH0/TG0 (bits 0..=15) so
            // TTBR0_EL1 walks the inherited identity map identically; relocate PS->IPS and
            // TBI->TBI0 (their bit positions differ from TCR_EL2); add the same
            // 48-bit / 4 KiB Normal-WB upper half the EL1 path programs for TTBR1.
            let tcr_t1 = (16u64 << 16) // T1SZ
                | (1u64 << 24) // IRGN1: WBWA
                | (1u64 << 26) // ORGN1: WBWA
                | (3u64 << 28) // SH1: inner-shareable
                | (2u64 << 30); // TG1: 4 KiB
            let tcr_el1 = (tcr_el2 & 0xffff)
                | tcr_t1
                | (((tcr_el2 >> 16) & 0x7) << 32) // PS -> IPS
                | (((tcr_el2 >> 20) & 0x1) << 37); // TBI -> TBI0
            let mair_el1 = (mair_el2 & !(0xffu64 << 56)) | (0xffu64 << 56); // slot 7 = Normal WB
                                                                            // The kernel never reprograms SCTLR_EL1, so hand EL1 a complete MMU+caches-on
                                                                            // value: start from its (reset) RES1 pattern and add M | C | I.
            let sctlr_el1 = sctlr_el1 | (1u64 << 0) | (1u64 << 2) | (1u64 << 12);
            // Hand EL1 a clean nVHE HCR_EL2: RW=1 (AArch64 EL1) and everything else 0 — in
            // particular IMO/FMO/AMO=0 so physical IRQ/FIQ/SError are taken to EL1 (not
            // trapped to EL2, where there is no handler after handoff), and E2H/TGE=0 so the
            // EL1 system registers we program are the ones the `eret` uses.
            let _ = hcr_el2;
            let hcr_el2 = 1u64 << 31;
            let spsr_el2 = 0x3c5u64; // EL1h, DAIF (D,A,I,F) masked

            // Hand EL1 the EL2-owned timer/GIC controls, or the kernel's GIC/timer bring-up
            // silently fails after the eret: CNTVOFF_EL2=0 aligns the virtual counter with
            // physical (set in the commit below), and on a PE that has the GICv3 system-
            // register interface (ID_AA64PFR0_EL1.GIC != 0) ICC_SRE_EL2.{Enable,SRE} lets EL1
            // use ICC_*_EL1. A GIC-400/GICv2 board (the Pi 5) has no such interface, so the
            // write is skipped there to avoid an UNDEF.
            let pfr0: u64;
            core::arch::asm!(
                "mrs {pfr0}, id_aa64pfr0_el1",
                pfr0 = out(reg) pfr0,
                options(nomem, nostack, preserves_flags),
            );
            if (pfr0 >> 24) & 0xf != 0 {
                core::arch::asm!(
                    "mrs {t}, icc_sre_el2",
                    "orr {t}, {t}, #1", // SRE (bit 0)
                    "orr {t}, {t}, #8", // Enable (bit 3)
                    "msr icc_sre_el2, {t}",
                    "isb",
                    t = out(reg) _,
                    options(nomem, nostack, preserves_flags),
                );
            }

            core::arch::asm!(
                "dsb sy",
                "ic  iallu",
                "dsb sy",
                "msr hcr_el2, {hcr}",
                "isb",
                "msr mair_el1, {mair}",
                "msr tcr_el1, {tcr}",
                "msr ttbr0_el1, {ttbr0}",
                "msr ttbr1_el1, {ttbr1}",
                "msr sctlr_el1, {sctlr}",
                "msr spsr_el2, {spsr}",
                "msr elr_el2, {elr}",
                "msr cntvoff_el2, xzr",
                "msr cnthctl_el2, {cnthctl}",
                "isb",
                "tlbi vmalle1",
                "dsb ish",
                "isb",
                "eret",
                hcr = in(reg) hcr_el2,
                mair = in(reg) mair_el1,
                tcr = in(reg) tcr_el1,
                ttbr0 = in(reg) ttbr0_el2,
                ttbr1 = in(reg) boot_ttbr1,
                sctlr = in(reg) sctlr_el1,
                spsr = in(reg) spsr_el2,
                elr = in(reg) entry,
                cnthctl = in(reg) 3u64,
                in("x0") boot,
                options(noreturn),
            );
        }

        // Preserve the firmware's TTBR0 geometry while defining a 48-bit, 4 KiB TTBR1
        // regime. MAIR slot 7 is reserved for this temporary Normal-WB mapping.
        let mut mair: u64;
        let mut tcr: u64;
        core::arch::asm!(
            "mrs {mair}, mair_el1",
            "mrs {tcr}, tcr_el1",
            mair = out(reg) mair,
            tcr = out(reg) tcr,
            options(nostack, nomem, preserves_flags),
        );
        mair = (mair & !(0xffu64 << 56)) | (0xffu64 << 56);
        let t1_fields = (0x3fu64 << 16)
            | (1u64 << 23)
            | (0x3u64 << 24)
            | (0x3u64 << 26)
            | (0x3u64 << 28)
            | (0x3u64 << 30);
        tcr = (tcr & !t1_fields)
            | (16u64 << 16) // T1SZ: 48-bit upper VA
            | (1u64 << 24) // IRGN1: WBWA
            | (1u64 << 26) // ORGN1: WBWA
            | (3u64 << 28) // SH1: inner-shareable
            | (2u64 << 30); // TG1: 4 KiB

        core::arch::asm!(
            "dsb sy",
            "ic  iallu",
            "dsb sy",
            "msr mair_el1, {mair}",
            "msr ttbr1_el1, {ttbr1}",
            "msr tcr_el1, {tcr}",
            "isb",
            "tlbi vmalle1",
            "dsb ish",
            "isb",
            "br  {entry}",
            entry = in(reg) entry,
            ttbr1 = in(reg) boot_ttbr1,
            mair = in(reg) mair,
            tcr = in(reg) tcr,
            in("x0") boot,
            options(noreturn),
        )
    }
}

/// x86_64 kernel handoff (PLAN/025 X1): boot services are gone; keep the firmware identity
/// map and enter `_start_bootinfo` with BootInfo in RDI. Interrupts stay masked: the
/// firmware's IDT is not the kernel's, and the kernel installs its own before unmasking.
#[cfg(target_arch = "x86_64")]
unsafe fn jump_to_kernel(
    entry: u64,
    _boot_ttbr1: u64,
    boot: *const BootInfo,
    _image_base: u64,
    _image_len: u64,
) -> ! {
    unsafe {
        core::arch::asm!(
            "cli",
            "cld",
            "jmp {entry}",
            entry = in(reg) entry,
            in("rdi") boot,
            options(noreturn),
        )
    }
}

/// D-cache line size in bytes, from `CTR_EL0.DminLine` (log2 of the line size in
/// 32-bit words). Used to stride `dc civac` over the loaded kernel image.
#[cfg(target_arch = "aarch64")]
unsafe fn dcache_line_size() -> u64 {
    let ctr: u64;
    unsafe {
        core::arch::asm!(
            "mrs {c}, ctr_el0",
            c = out(reg) ctr,
            options(nostack, nomem, preserves_flags),
        );
    }
    let dminline = (ctr >> 16) & 0xf;
    4u64 << dminline
}

/// Offer a brief pre-handoff pause via the firmware console. Drains any stale key,
/// then polls `ConIn` for ~3 seconds; if a key is pressed it holds until a second
/// key, otherwise it continues so unattended/automated boots are not blocked.
unsafe fn prompt_pause(
    system_table: *mut EfiSystemTable,
    boot_services: *mut EfiBootServices,
    con_out: *mut EfiSimpleTextOutputProtocol,
) {
    if system_table.is_null() {
        return;
    }
    let con_in = unsafe { (*system_table).con_in };
    if con_in.is_null() {
        return;
    }

    // Discard buffered input so a stale key does not auto-pause.
    unsafe { ((*con_in).reset)(con_in, false) };

    kprint!(
        con_out,
        "\r\nPress a key within 3s to pause before handoff...\r\n"
    );

    let mut key = MaybeUninit::<EfiInputKey>::uninit();
    let mut pressed = false;
    for _ in 0..30 {
        let status = unsafe { ((*con_in).read_key_stroke)(con_in, key.as_mut_ptr()) };
        if status == EFI_SUCCESS {
            pressed = true;
            break;
        }
        unsafe { ((*boot_services).stall)(100_000) }; // 100 ms
    }

    if pressed {
        kprint!(con_out, "Paused. Press any key to continue handoff.\r\n");
        wait_for_key(system_table);
    } else {
        kprint!(con_out, "No key pressed; continuing.\r\n");
    }
}

fn wait_for_key(system_table: *mut EfiSystemTable) {
    if system_table.is_null() {
        spin_forever();
    }

    let con_in = unsafe { (*system_table).con_in };
    if con_in.is_null() {
        spin_forever();
    }

    let mut key = MaybeUninit::<EfiInputKey>::uninit();
    loop {
        let status = unsafe { ((*con_in).read_key_stroke)(con_in, key.as_mut_ptr()) };
        if status == EFI_SUCCESS {
            break;
        }
        core::hint::spin_loop();
    }
}

fn spin_forever() -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(not(test))]
#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    spin_forever();
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::fmt::Write;

    #[test]
    fn tftp_names_carry_the_arch_prefix_and_reject_overflow() {
        let name = |prefix, path| {
            tftp_filename::<64>(prefix, path).map(|n| std::string::String::from(tftp_name_str(&n)))
        };
        // arm64: the tree root, exactly as before j906.
        assert_eq!(
            name("", "\\EFI\\KUMO\\initrd.img").as_deref(),
            Some("EFI/KUMO/initrd.img")
        );
        // x86_64: its own subtree, so `--target all` holds both kernels.
        assert_eq!(
            name("amd64/", "\\EFI\\KUMO\\kernel\\kumo-kernel.elf").as_deref(),
            Some("amd64/EFI/KUMO/kernel/kumo-kernel.elf")
        );
        // Only the path's own leading separator is dropped.
        assert_eq!(
            name("amd64/", "EFI/KUMO/x").as_deref(),
            Some("amd64/EFI/KUMO/x")
        );
        // Nothing after the prefix, or a name that does not fit with its NUL, is refused.
        assert_eq!(name("amd64/", "\\"), None);
        assert_eq!(name("", ""), None);
        assert!(tftp_filename::<8>("amd64/", "ab").is_none());
        assert!(tftp_filename::<9>("amd64/", "ab").is_some());
        // The build's own prefix: arm64 keeps the root, every other arch gets amd64/.
        assert_eq!(
            TFTP_PAYLOAD_PREFIX.is_empty(),
            cfg!(target_arch = "aarch64")
        );
    }

    #[test]
    fn formats_decimal_and_hex_into_utf16() {
        let mut line = Utf16Line::new();
        write!(line, "n={} x={:#x}", 42u32, 0xabcu32).unwrap();
        let words = line.terminated();
        assert_eq!(*words.last().unwrap(), 0);
        let decoded = std::string::String::from_utf16(&words[..words.len() - 1]).unwrap();
        assert_eq!(decoded, "n=42 x=0xabc");
    }

    #[test]
    fn utf16_line_truncates_without_panicking() {
        let mut line = Utf16Line::new();
        for _ in 0..1000 {
            let _ = write!(line, "0123456789");
        }
        let words = line.terminated();
        assert!(words.len() <= Utf16Line::CAP);
        assert_eq!(*words.last().unwrap(), 0);
    }

    #[test]
    fn ascii_path_is_nul_terminated_utf16() {
        let path = ascii_to_utf16::<96>(KERNEL_ESP_PATH);
        let len = path.iter().position(|&w| w == 0).unwrap();
        let decoded = std::string::String::from_utf16(&path[..len]).unwrap();
        assert_eq!(decoded, KERNEL_ESP_PATH);
        assert_eq!(path[len], 0);
    }

    #[test]
    fn efi_configuration_table_layout_matches_the_uefi_abi() {
        assert_eq!(size_of::<EfiGuid>(), 16);
        assert_eq!(size_of::<EfiConfigurationTable>(), 24);
        assert_eq!(
            core::mem::offset_of!(EfiConfigurationTable, vendor_table),
            16
        );
        assert_eq!(
            core::mem::offset_of!(EfiSystemTable, number_of_table_entries),
            104
        );
        assert_eq!(
            core::mem::offset_of!(EfiSystemTable, configuration_table),
            112
        );
    }

    #[test]
    fn dxe_gcd_layout_and_system_memory_evidence_match_pi() {
        assert_eq!(size_of::<DxeServices>(), 64);
        assert_eq!(
            core::mem::offset_of!(DxeServices, get_memory_space_descriptor),
            56
        );
        assert_eq!(size_of::<GcdMemoryDescriptor>(), 56);
        assert_eq!(core::mem::offset_of!(GcdMemoryDescriptor, kind), 32);
        assert_eq!(core::mem::offset_of!(GcdMemoryDescriptor, image), 40);
        let span = Range::new(0x9000_0000, 8192);
        let mut d = GcdMemoryDescriptor {
            base: span.start,
            len: 8192,
            kind: 2,
            ..Default::default()
        };
        assert!(d.contains_system_ram(span));
        for kind in [0, 1, 3, 4, 5, 6, u32::MAX] {
            d.kind = kind;
            assert!(!d.contains_system_ram(span));
        }
        d.kind = 2;
        d.len = 4096;
        assert!(!d.contains_system_ram(span));
        d.base = u64::MAX - 4095;
        d.len = 8192;
        assert!(!d.contains_system_ram(span));
    }

    #[test]
    fn final_ram_attestation_is_cleared_and_preserves_other_boot_flags() {
        let mut boot = BootInfo::empty(kumo_abi::ABI_VERSION);
        boot.flags = BootInfo::FLAG_FRAMEBUFFER_PRESENT | BootInfo::FLAG_VERIFIED_BOOT_PRESENT;
        let original = boot.flags;
        unsafe { stamp_framebuffer_ram(&mut boot, true) };
        assert_eq!(
            boot.flags,
            original | BootInfo::FLAG_FRAMEBUFFER_RESERVED_RAM
        );
        unsafe { stamp_framebuffer_ram(&mut boot, false) };
        assert_eq!(boot.flags, original);
    }

    #[test]
    fn gcd_getter_is_called_only_after_validated_tables_and_code() {
        use core::sync::atomic::{AtomicUsize, Ordering};
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        extern "efiapi" fn getter(_address: u64, out: *mut GcdMemoryDescriptor) -> EfiStatus {
            CALLS.fetch_add(1, Ordering::Relaxed);
            unsafe {
                out.write(GcdMemoryDescriptor {
                    base: 0x9000_0000,
                    len: 8192,
                    kind: 2,
                    ..Default::default()
                })
            };
            EFI_SUCCESS
        }
        #[repr(C)]
        struct Bundle {
            system: EfiSystemTable,
            service: DxeServices,
            configs: [EfiConfigurationTable; 2],
        }
        // Only scalar and pointer fields: zero is a valid, inert initial value. — KESTREL
        let mut bundle: Bundle = unsafe { core::mem::zeroed() };
        bundle.service.header.signature = 0x5652_4553_5f45_5844;
        bundle.service.header.header_size = size_of::<DxeServices>() as u32;
        bundle.service.get_memory_space_descriptor = getter as *const () as usize;
        bundle.configs[0].vendor_guid = DXE_SERVICES_GUID;
        bundle.configs[0].vendor_table = (&mut bundle.service as *mut DxeServices).cast();
        bundle.configs[1].vendor_guid = DXE_SERVICES_GUID;
        bundle.configs[1].vendor_table = bundle.configs[0].vendor_table;
        bundle.system.configuration_table = bundle.configs.as_mut_ptr().cast();
        bundle.system.number_of_table_entries = 1;
        let mut raw = [0u8; 120];
        fn desc(out: &mut [u8], kind: u32, base: u64, pages: u64) {
            out[..4].copy_from_slice(&kind.to_le_bytes());
            out[8..16].copy_from_slice(&base.to_le_bytes());
            out[24..32].copy_from_slice(&pages.to_le_bytes());
        }
        desc(&mut raw[..40], 0, 0x9000_0000, 2);
        let start = &bundle as *const Bundle as u64;
        let base = start & !4095;
        let pages = (start + size_of::<Bundle>() as u64 - base).div_ceil(4096);
        desc(&mut raw[40..80], 4, base, pages);
        desc(&mut raw[80..], 3, (getter as *const () as u64) & !4095, 1);
        let map = EfiMemoryMapView {
            descriptors: raw.as_ptr(),
            count: 3,
            descriptor_size: 40,
        };
        let fb = Framebuffer {
            phys: 0x9000_0000,
            len: 4100,
            width: 1,
            height: 1025,
            stride: 1,
            format: FramebufferFormat::Bgr,
        };
        assert_eq!(
            unsafe { framebuffer_ram(&mut bundle.system, map, fb, false) },
            Some(Range::new(fb.phys, 8192))
        );
        raw[40..44].copy_from_slice(&efi_memory_type::BOOT_SERVICES_CODE.to_le_bytes());
        assert_eq!(
            unsafe { framebuffer_ram(&mut bundle.system, map, fb, false) },
            Some(Range::new(fb.phys, 8192))
        );
        raw[40..44].copy_from_slice(&efi_memory_type::BOOT_SERVICES_DATA.to_le_bytes());
        let before = CALLS.load(Ordering::Relaxed);
        bundle.system.number_of_table_entries = 2;
        assert!(unsafe { framebuffer_ram(&mut bundle.system, map, fb, false) }.is_none());
        bundle.system.number_of_table_entries = 1;
        bundle.service.header.signature = 0;
        assert!(unsafe { framebuffer_ram(&mut bundle.system, map, fb, false) }.is_none());
        bundle.service.header.signature = 0x5652_4553_5f45_5844;
        bundle.service.get_memory_space_descriptor = 0;
        assert!(unsafe { framebuffer_ram(&mut bundle.system, map, fb, false) }.is_none());
        bundle.service.get_memory_space_descriptor = getter as *const () as usize;
        raw[80..84].copy_from_slice(&efi_memory_type::BOOT_SERVICES_DATA.to_le_bytes());
        assert!(unsafe { framebuffer_ram(&mut bundle.system, map, fb, false) }.is_none());
        bundle.system.configuration_table = ptr::null_mut();
        assert!(unsafe { framebuffer_ram(&mut bundle.system, map, fb, false) }.is_none());
        assert_eq!(CALLS.load(Ordering::Relaxed), before);
    }

    #[test]
    fn raw_efi_map_requires_owned_storage_for_the_complete_range() {
        let mut descriptor = [0u8; 40];
        descriptor[..4].copy_from_slice(&efi_memory_type::BOOT_SERVICES_DATA.to_le_bytes());
        descriptor[8..16].copy_from_slice(&0x4000u64.to_le_bytes());
        descriptor[24..32].copy_from_slice(&2u64.to_le_bytes());
        let view = EfiMemoryMapView {
            descriptors: descriptor.as_ptr(),
            count: 1,
            descriptor_size: descriptor.len(),
        };
        assert!(unsafe { view.contains_firmware_owned_range(0x4080, 0x1000) });
        assert!(!unsafe { view.contains_firmware_owned_range(0x5f00, 0x200) });

        descriptor[..4].copy_from_slice(&efi_memory_type::CONVENTIONAL.to_le_bytes());
        assert!(!unsafe { view.contains_firmware_owned_range(0x4080, 8) });
    }

    #[test]
    fn firmware_dtb_copy_ranges_must_be_disjoint() {
        assert!(!ranges_overlap(0x1000, 0x100, 0x2000, 0x100));
        assert!(ranges_overlap(0x1000, 0x100, 0x1080, 0x100));
        assert!(ranges_overlap(u64::MAX - 3, 8, 0x1000, 8));
    }
}
