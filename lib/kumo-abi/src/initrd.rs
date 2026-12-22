//j893
//j928
//j930
//J971_r37_018
//J987_r54_001

pub const INITRD_MAGIC: [u8; 8] = *b"KUMORD01";
pub const INITRD_HEADER_LEN: usize = 16;
pub const INITRD_ENTRY_LEN: usize = 80;
pub const INITRD_PATH_MAX: usize = 64;
pub const INITRD_VERSION: u32 = 1;
/// The most entries an initrd may carry. `ls`, `cat`, `wc` and Sora's `cd` copy the whole entry
/// table into a fixed [`INITRD_TABLE_MAX`]-byte buffer on a 16 KiB stack, and the image builder
/// refuses an initrd that would not fit. J563's `bin/identityd`, the 26th entry, overflowed the
/// 2048 bytes each of them used to hard-code. SH7-d1 (j889): 50, the most whose table still fits
/// 4096 bytes (16 + 50 × 80 = 4016), for the persona probes; later Linux programs live on the
/// FAT image, not the initrd. J978_r46_001: 64 (5136 bytes), because `etc/sysctl.conf` was
/// the 51st entry. The largest reader frame (`wc`: table, argv, read and line buffers) stays
/// under 6 KiB of its 16 KiB stack.
pub const INITRD_MAX_ENTRIES: usize = 64;
pub const INITRD_TABLE_MAX: usize = INITRD_HEADER_LEN + INITRD_MAX_ENTRIES * INITRD_ENTRY_LEN;
pub const SORA_INIT_PATH: &str = "bin/sora";
pub const SVC_HEALTH_PATH: &str = "bin/svc-health";
pub const TTYD_PATH: &str = "bin/ttyd";
pub const DRV_SERIAL_PATH: &str = "bin/drv-serial";
pub const DRV_FB_PATH: &str = "bin/drv-fb";
pub const DRV_GPU_PATH: &str = "bin/drv-gpu";
/// The vendored Arm Mali-G610 CSF firmware (PLAN/013 decision 1, CRUX 2026-10-24): KUMO's first
/// proprietary binary, shipped under `firmware/LICENCE.mali_csffw` in the tree. `drv-gpu` parses
/// it with the G3a parser; G3b loads it into address space 0 and boots the MCU.
pub const MALI_FIRMWARE_PATH: &str = "lib/firmware/mali_csffw.bin";
pub const DRV_I2C_HID_PATH: &str = "bin/drv-i2c-hid";
pub const DRV_XHCI_PATH: &str = "bin/drv-xhci";
pub const DRV_NVME_PATH: &str = "bin/drv-nvme";
pub const DRV_BLK_PATH: &str = "bin/drv-blk";
/// The RK3588 TS-ADC driver (j893): Sora launches it only when the live DTB has the sensor.
pub const DRV_THERMAL_PATH: &str = "bin/drv-thermal";
/// The resident filesystem server. It is handed a read-only backing VMO and the
/// byte offset of a FAT image inside it, then answers `kumo-vfs` Open/Read frames
/// on the same channel — the storage domain's first live server.
pub const FATFS_PATH: &str = "bin/fatfs";
/// SH8-b (j928): the RedoxFS mount-scoped server, started for the RAM work volume.
pub const REDOXFSD_PATH: &str = "bin/redoxfsd";
/// SH8-b (j928): the RedoxFS VFS probe, carried only by the opt-in proof image.
pub const REDOXPROBE_PATH: &str = "bin/redoxprobe";
/// SH8-d (j930): the virtio-blk disk driver Sora starts on boards with a virtio-mmio window.
pub const DRV_VIRTIO_BLK_PATH: &str = "bin/drv-virtio-blk";
/// The virtio PCI console driver Sora starts on amd64.
pub const DRV_VIRTIO_CONSOLE_PATH: &str = "bin/drv-virtio-console";
/// The virtio network driver, a frame provider for netstack.
pub const DRV_VIRTIO_NET_PATH: &str = "bin/drv-virtio-net";
/// The virtio socket driver, which carries a program's bytes to the host's Baton service.
pub const DRV_VIRTIO_VSOCK_PATH: &str = "bin/drv-virtio-vsock";
/// The Baton client, launched by Sora's `baton` word with a stream from that driver.
pub const BATON_PATH: &str = "bin/baton";
pub const FAT32_IMG_PATH: &str = "bin/fat32.img";
/// The identity service (PLAN/012): handed `/etc/passwd`, `/etc/group` and `/etc/shadow` as one
/// read-only bundle, it answers `verify` and `lookup` and is the only process that checks a
/// password.
pub const IDENTITYD_PATH: &str = "bin/identityd";
/// The network service (PLAN/020, DESIGN/026): started by Sora on the first `net` launch; owns
/// the loopback interface and serves socket sessions Sora grants.
pub const NETSTACK_PATH: &str = "bin/netstack";
/// The NET2b socket-contract probe, launched as `net netprobe <mode>`.
pub const NETPROBE_PATH: &str = "bin/netprobe";
/// PROPOSAL/025 N2: fetches the payload archive (the network root layer) into a VMO.
pub const PAYLOADD_PATH: &str = "bin/payloadd";
/// The boot set's pin for the payload archive: `name`, `size` and `sha256` lines. Sora
/// verifies a fetched payload against it before mounting anything.
pub const PAYLOAD_PIN_PATH: &str = "etc/payload";
/// The AX2 call/reply probe (PLAN/021): one binary, five roles selected by argv. Sora's
/// `ax2bench` launches it as `ping`/`pong`/`die`/`never`/`hold`.
pub const ACTORCALL_PATH: &str = "bin/actorcall";
/// The AX4 heapless idle actor (PLAN/021): Sora's `ax4bench` launches 256 copies as one
/// batch to prove resident capacity, flat census after teardown, and wake latency.
pub const AX4IDLE_PATH: &str = "bin/ax4idle";
/// SH7: the in-process Linux personality runtime (PLAN.md §10 R1); a Linux program runs
/// inside it.
pub const PERSONA_LINUX_SHIM_PATH: &str = "bin/persona-linux-shim";
//j890
// SH7-d2: the Linux programs the shim runs live on the FAT image (`/bin`, `/lib`), not here.
/// A from-scratch *native* KUMO userland program (DebugWrite + ProcessExit) — the
/// template a program author copies, and the exec-vertical proof binary.
pub const HELLO_PATH: &str = "bin/hello";

/// A bundled BMP viewer using the software presentation channel and surface VMO.
pub const BMP_VIEW_PATH: &str = "bin/bmp-view";
/// A separate-process presentation client (F1b): Sora transfers one presentation channel and
/// one surface VMO in `x0`/`x1`; the client writes the diagnostic image, presents, and exits.
pub const GFX_CLIENT_PATH: &str = "bin/gfx-client";
/// An input consumer for the focused view (F2b focus routing): receives one input channel in
/// `x0`, logs each byte it receives, and exits when the channel closes.
pub const GFX_KEYS_PATH: &str = "bin/gfx-keys";
/// A long-lived presentation client for the presenter-recovery proof: receives one
/// presentation channel in `x0` and one surface VMO in `x1`, presents once, and parks until
/// the supervisor kills it. — TIMBERDOODLE
pub const GFX_HOLD_PATH: &str = "bin/gfx-hold";
/// G6b's cooperative GPU session proof program; receives only its GPU channel in x0.
pub const GPU_CLIENT_PATH: &str = "bin/gpu-client";
/// G8d-a's QEMU-only contained-close smoke pair. The server speaks the GPU wire to a fake
/// backend and reports both containment records; the client arms a session and parks until
/// Sora kills it. Neither touches the GPU or allocates DMA. — TIMBERDOODLE
pub const GPU_CONTAIN_SERVER_PATH: &str = "bin/gpu-contain-server";
pub const GPU_CONTAIN_CLIENT_PATH: &str = "bin/gpu-contain-client";
/// `ls` as a real program: receives a read-only initrd VMO handle in `x0` and prints
/// the entry list. The first program proven to *use* a passed capability (vs. the
/// capability-less `hello`); launched by the shell's `ls` builtin, which narrows the
/// initrd to read-only before granting it.
pub const LS_PATH: &str = "bin/ls";
/// `args` echoes the arguments it was launched with — the proof program for argv
/// passing: it receives a read-only argv VMO handle in `x1` and walks it with
/// [`crate::unpack_argv`].
pub const ARGS_PATH: &str = "bin/args";
/// `cat` receives a read-only initrd VMO in `x0` and argv in `x1`, then streams
/// the named initrd entry to standard debug output.
pub const CAT_PATH: &str = "bin/cat";
/// `wc` receives a read-only initrd VMO in `x0` and argv in `x1`, then prints the line,
/// word, and byte counts of the named initrd entry to standard debug output.
pub const WC_PATH: &str = "bin/wc";
/// The input-less boot script Sora runs from the initrd: one `bin/<name>` per
/// line, `#` comments and blanks ignored. The X13s autoexec stopgap — programs
/// run and paint to the framebuffer with no keyboard. Parsed by `kumoza`.
/// Placeholder Lua REPL — prints a status message and exits. Piccolo is deferred
/// until vendored for offline builds (DEFERRED/003).
pub const LUA_REPL_PATH: &str = "bin/lua-repl";
/// D2: the two-thread / futex proof program.
pub const THREADS_PATH: &str = "bin/threads";
/// I-a1: statically linked C proof for relibc startup capability intake,
/// fd 1/2 output, retained anonymous allocation growth, and process exit.
pub const RELIBC_SMOKE_PATH: &str = "bin/relibc-smoke";
/// The Rust std gate smoke (DESIGN/008 I-b).
pub const STD_SMOKE_PATH: &str = "bin/std-smoke";
/// SH0 (PLAN/022): the first program built against the prebuilt sysroot with no
/// `-Z build-std`, from two crates and two source files (gate I-c consumer path).
pub const SDK_SMOKE_PATH: &str = "bin/sdk-smoke";
/// The first third-party C program ported to KUMO: antirez's `kilo` editor,
/// byte-identical to upstream, built against KUMO's own C sysroot.
pub const KILO_PATH: &str = "bin/kilo";
/// J986_r53_001 (PLAN/032 Q3): `dmesg`, which reads the kernel log from an admin login (also at
/// `/bin/dmesg` in the shell's root). — TEAL
pub const DMESG_PATH: &str = "bin/dmesg";
/// PLAN/028 NS3: the native interactive shell (`crux161/brush`), optionally staged via
/// `KUMO_BRUSH_ELF` and launched by Sora as an ordinary unprivileged terminal child. — PEREGRINE
pub const BRUSH_PATH: &str = "bin/brush";
pub const AUTOEXEC_PATH: &str = "etc/autoexec";
/// The interim identity files (PLAN/012, J562), at their FHS paths. `etc/shadow` is the only
/// one a shell program may not read.
pub const HOSTNAME_PATH: &str = "etc/hostname";
pub const PASSWD_PATH: &str = "etc/passwd";
pub const GROUP_PATH: &str = "etc/group";
pub const SHADOW_PATH: &str = "etc/shadow";
/// J978_r46_001: kernel parameters Sora applies at boot, as Linux's systemd-sysctl reads
/// `/etc/sysctl.conf`. Today only `kernel.printk` (the console log level) is honored.
pub const SYSCTL_CONF_PATH: &str = "etc/sysctl.conf";
/// The GPU client's presentation lane marker (PLAN/015 §8.32 D1). Its first line is `view` or
/// `churn`; default images carry no marker, and Sora then keeps today's lane unchanged. Only
/// a proof stage adds it, beside the `bin/gpu-client` it replaces.
pub const GPU_LANE_PATH: &str = "etc/gpu-lane";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InitrdError {
    TooSmall,
    BadMagic,
    BadVersion,
    TruncatedTable,
    BadPath,
    BadRange,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InitrdFile<'a> {
    pub path: &'a str,
    pub offset: u64,
    pub bytes: &'a [u8],
}

/// Metadata for one initrd entry, parsed from the header + entry table without
/// requiring the file payload to be present in the input buffer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InitrdEntry<'a> {
    pub path: &'a str,
    pub offset: u64,
    pub len: u64,
}

/// Find a named entry using only the initrd header + complete entry table.
///
/// This is the streaming counterpart to [`find_file`]: callers such as `cat`
/// first read the small table, then read the payload directly from `offset` in
/// bounded chunks instead of mapping or buffering the whole initrd.
pub fn find_entry<'a>(table: &'a [u8], path: &str) -> Result<Option<InitrdEntry<'a>>, InitrdError> {
    let table_end = entry_table_bytes(table)?;
    if table_end > table.len() {
        return Err(InitrdError::TruncatedTable);
    }

    let entry_count = read_u32(table, 12)? as usize;
    for index in 0..entry_count {
        let base = INITRD_HEADER_LEN + index * INITRD_ENTRY_LEN;
        let path_bytes = &table[base..base + INITRD_PATH_MAX];
        let path_len = path_bytes
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(INITRD_PATH_MAX);
        let entry_path =
            core::str::from_utf8(&path_bytes[..path_len]).map_err(|_| InitrdError::BadPath)?;
        let offset = read_u64(table, base + INITRD_PATH_MAX)?;
        let len = read_u64(table, base + INITRD_PATH_MAX + 8)?;
        let _end = offset.checked_add(len).ok_or(InitrdError::BadRange)?;
        if offset < table_end as u64 {
            return Err(InitrdError::BadRange);
        }

        if entry_path == path {
            return Ok(Some(InitrdEntry {
                path: entry_path,
                offset,
                len,
            }));
        }
    }
    Ok(None)
}

pub fn find_file<'a>(initrd: &'a [u8], path: &str) -> Result<Option<InitrdFile<'a>>, InitrdError> {
    if initrd.len() < INITRD_HEADER_LEN {
        return Err(InitrdError::TooSmall);
    }
    if initrd[..8] != INITRD_MAGIC {
        return Err(InitrdError::BadMagic);
    }

    let version = read_u32(initrd, 8)?;
    if version != INITRD_VERSION {
        return Err(InitrdError::BadVersion);
    }

    let entry_count = read_u32(initrd, 12)? as usize;
    let table_bytes = entry_count
        .checked_mul(INITRD_ENTRY_LEN)
        .ok_or(InitrdError::BadRange)?;
    let table_end = INITRD_HEADER_LEN
        .checked_add(table_bytes)
        .ok_or(InitrdError::BadRange)?;
    if table_end > initrd.len() {
        return Err(InitrdError::TruncatedTable);
    }

    for index in 0..entry_count {
        let base = INITRD_HEADER_LEN + index * INITRD_ENTRY_LEN;
        let path_bytes = &initrd[base..base + INITRD_PATH_MAX];
        let path_len = path_bytes
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(INITRD_PATH_MAX);
        let entry_path =
            core::str::from_utf8(&path_bytes[..path_len]).map_err(|_| InitrdError::BadPath)?;
        let offset = read_u64(initrd, base + INITRD_PATH_MAX)?;
        let len = read_u64(initrd, base + INITRD_PATH_MAX + 8)?;

        let start = usize::try_from(offset).map_err(|_| InitrdError::BadRange)?;
        let len = usize::try_from(len).map_err(|_| InitrdError::BadRange)?;
        let end = start.checked_add(len).ok_or(InitrdError::BadRange)?;
        if start < table_end || end > initrd.len() {
            return Err(InitrdError::BadRange);
        }

        if entry_path == path {
            return Ok(Some(InitrdFile {
                path: entry_path,
                offset,
                bytes: &initrd[start..end],
            }));
        }
    }

    Ok(None)
}

/// Iterate the entry paths in an initrd, reading only the header + entry table from
/// `buf` — the file *data* need not be present, so a listing (the shell's `ls`) can
/// `vmo_read` just the first few KiB of the initrd VMO instead of the whole image.
///
/// Yields nothing if the magic or version is wrong. An entry whose path field or
/// non-UTF-8 path runs past `buf` is skipped, so a too-small buffer truncates the list
/// rather than faulting. The yielded `&str`s borrow from `buf`.
pub fn entry_paths(buf: &[u8]) -> impl Iterator<Item = &str> {
    entries(buf).map(|(path, _size)| path)
}

/// Like [`entry_paths`], but also yields each entry's **payload size in bytes** (the
/// `len` field of the entry, independent of the file data being present in `buf`). The
/// shell's `ls` uses this for an `ls -l`-style listing. Same magic/version guard and
/// past-`buf` truncation behavior as [`entry_paths`].
pub fn entries(buf: &[u8]) -> impl Iterator<Item = (&str, u64)> {
    let count = if buf.len() >= INITRD_HEADER_LEN
        && buf[..8] == INITRD_MAGIC
        && read_u32(buf, 8) == Ok(INITRD_VERSION)
    {
        read_u32(buf, 12).unwrap_or(0) as usize
    } else {
        0
    };
    (0..count).filter_map(move |index| {
        let base = INITRD_HEADER_LEN + index * INITRD_ENTRY_LEN;
        let path_field = buf.get(base..base + INITRD_PATH_MAX)?;
        let path_len = path_field
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(INITRD_PATH_MAX);
        let path = core::str::from_utf8(&path_field[..path_len]).ok()?;
        // Entry layout: path[0..64] · offset[64..72] · len[72..80] (LE).
        let size = read_u64(buf, base + INITRD_PATH_MAX + 8).ok()?;
        Some((path, size))
    })
}

/// Return the number of bytes needed to hold the initrd header plus its whole
/// entry table. File payload bytes are not included.
pub fn entry_table_bytes(buf: &[u8]) -> Result<usize, InitrdError> {
    if buf.len() < INITRD_HEADER_LEN {
        return Err(InitrdError::TooSmall);
    }
    if buf[..8] != INITRD_MAGIC {
        return Err(InitrdError::BadMagic);
    }

    let version = read_u32(buf, 8)?;
    if version != INITRD_VERSION {
        return Err(InitrdError::BadVersion);
    }

    let entry_count = read_u32(buf, 12)? as usize;
    let table_bytes = entry_count
        .checked_mul(INITRD_ENTRY_LEN)
        .ok_or(InitrdError::BadRange)?;
    INITRD_HEADER_LEN
        .checked_add(table_bytes)
        .ok_or(InitrdError::BadRange)
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, InitrdError> {
    let end = offset.checked_add(4).ok_or(InitrdError::BadRange)?;
    if end > bytes.len() {
        return Err(InitrdError::TooSmall);
    }
    Ok(u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ]))
}

fn read_u64(bytes: &[u8], offset: usize) -> Result<u64, InitrdError> {
    let end = offset.checked_add(8).ok_or(InitrdError::BadRange)?;
    if end > bytes.len() {
        return Err(InitrdError::TooSmall);
    }
    Ok(u64::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
        bytes[offset + 4],
        bytes[offset + 5],
        bytes[offset + 6],
        bytes[offset + 7],
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;

    fn one_file(path: &str, bytes: &[u8]) -> std::vec::Vec<u8> {
        let mut initrd = std::vec![0; INITRD_HEADER_LEN + INITRD_ENTRY_LEN];
        initrd[..8].copy_from_slice(&INITRD_MAGIC);
        initrd[8..12].copy_from_slice(&INITRD_VERSION.to_le_bytes());
        initrd[12..16].copy_from_slice(&1u32.to_le_bytes());

        let path_bytes = path.as_bytes();
        initrd[INITRD_HEADER_LEN..INITRD_HEADER_LEN + path_bytes.len()].copy_from_slice(path_bytes);
        let offset = initrd.len() as u64;
        initrd[INITRD_HEADER_LEN + INITRD_PATH_MAX..INITRD_HEADER_LEN + INITRD_PATH_MAX + 8]
            .copy_from_slice(&offset.to_le_bytes());
        initrd[INITRD_HEADER_LEN + INITRD_PATH_MAX + 8..INITRD_HEADER_LEN + INITRD_PATH_MAX + 16]
            .copy_from_slice(&(bytes.len() as u64).to_le_bytes());
        initrd.extend_from_slice(bytes);
        initrd
    }

    #[test]
    fn finds_named_file() {
        let initrd = one_file(SORA_INIT_PATH, b"elf-ish");
        let file = find_file(&initrd, SORA_INIT_PATH).unwrap().unwrap();
        assert_eq!(file.path, SORA_INIT_PATH);
        assert_eq!(file.bytes, b"elf-ish");
    }

    fn table_of(paths: &[&str]) -> std::vec::Vec<u8> {
        let mut initrd = std::vec![0; INITRD_HEADER_LEN + paths.len() * INITRD_ENTRY_LEN];
        initrd[..8].copy_from_slice(&INITRD_MAGIC);
        initrd[8..12].copy_from_slice(&INITRD_VERSION.to_le_bytes());
        initrd[12..16].copy_from_slice(&(paths.len() as u32).to_le_bytes());
        for (index, path) in paths.iter().enumerate() {
            let base = INITRD_HEADER_LEN + index * INITRD_ENTRY_LEN;
            initrd[base..base + path.len()].copy_from_slice(path.as_bytes());
        }
        initrd
    }

    #[test]
    fn entry_paths_lists_every_entry() {
        let table = table_of(&[SORA_INIT_PATH, HELLO_PATH, AUTOEXEC_PATH]);
        let paths: std::vec::Vec<&str> = entry_paths(&table).collect();
        assert_eq!(paths, std::vec![SORA_INIT_PATH, HELLO_PATH, AUTOEXEC_PATH]);
    }

    #[test]
    fn entries_yields_path_and_size() {
        // table_of leaves the len field zero; stamp distinct sizes to prove `entries`
        // reads each entry's `len` field, not the (absent) payload.
        let mut table = table_of(&[SORA_INIT_PATH, HELLO_PATH, AUTOEXEC_PATH]);
        for (index, size) in [4096u64, 15, 73].iter().enumerate() {
            let len_off = INITRD_HEADER_LEN + index * INITRD_ENTRY_LEN + INITRD_PATH_MAX + 8;
            table[len_off..len_off + 8].copy_from_slice(&size.to_le_bytes());
        }
        let listed: std::vec::Vec<(&str, u64)> = entries(&table).collect();
        assert_eq!(
            listed,
            std::vec![
                (SORA_INIT_PATH, 4096u64),
                (HELLO_PATH, 15u64),
                (AUTOEXEC_PATH, 73u64),
            ]
        );
    }

    #[test]
    fn finds_entry_metadata_without_payload() {
        let initrd = one_file(AUTOEXEC_PATH, b"echo cloud\n");
        let table_len = INITRD_HEADER_LEN + INITRD_ENTRY_LEN;
        let entry = find_entry(&initrd[..table_len], AUTOEXEC_PATH)
            .unwrap()
            .unwrap();
        assert_eq!(entry.path, AUTOEXEC_PATH);
        assert_eq!(entry.offset, table_len as u64);
        assert_eq!(entry.len, 11);
        assert_eq!(find_entry(&initrd[..table_len], "missing"), Ok(None));
    }

    #[test]
    fn find_entry_requires_the_complete_table() {
        let table = table_of(&[HELLO_PATH, AUTOEXEC_PATH]);
        assert_eq!(
            find_entry(&table[..INITRD_HEADER_LEN + INITRD_ENTRY_LEN], HELLO_PATH),
            Err(InitrdError::TruncatedTable)
        );
    }

    #[test]
    fn the_table_limit_fits_a_child_stack_with_room() {
        assert_eq!(INITRD_TABLE_MAX, 5136);
        // A third of the 16 KiB stack a launched child gets, leaving the rest to its frames.
        assert!(INITRD_TABLE_MAX <= 16 * 1024 / 3);
    }

    #[test]
    fn entry_table_bytes_counts_header_and_entries() {
        let table = table_of(&[SORA_INIT_PATH, HELLO_PATH, AUTOEXEC_PATH]);
        assert_eq!(
            entry_table_bytes(&table),
            Ok(INITRD_HEADER_LEN + 3 * INITRD_ENTRY_LEN)
        );
    }

    #[test]
    fn entry_table_bytes_rejects_bad_header() {
        assert_eq!(entry_table_bytes(b"short"), Err(InitrdError::TooSmall));
        let mut table = table_of(&[HELLO_PATH]);
        table[..8].copy_from_slice(b"badmagic");
        assert_eq!(entry_table_bytes(&table), Err(InitrdError::BadMagic));
        table[..8].copy_from_slice(&INITRD_MAGIC);
        table[8..12].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(entry_table_bytes(&table), Err(InitrdError::BadVersion));
    }

    #[test]
    fn entry_paths_empty_on_bad_magic_and_truncation() {
        assert_eq!(entry_paths(b"not-an-initrd").count(), 0);
        // A header claiming 2 entries but a buffer holding only one entry's bytes:
        // the second (past the buffer) is skipped, not a panic.
        let mut table = table_of(&[HELLO_PATH, AUTOEXEC_PATH]);
        table[12..16].copy_from_slice(&2u32.to_le_bytes());
        table.truncate(INITRD_HEADER_LEN + INITRD_ENTRY_LEN); // drop the 2nd entry's bytes
        let paths: std::vec::Vec<&str> = entry_paths(&table).collect();
        assert_eq!(paths, std::vec![HELLO_PATH]);
    }

    #[test]
    fn rejects_bad_ranges() {
        let mut initrd = one_file(SORA_INIT_PATH, b"elf-ish");
        let bad_offset = 8u64;
        initrd[INITRD_HEADER_LEN + INITRD_PATH_MAX..INITRD_HEADER_LEN + INITRD_PATH_MAX + 8]
            .copy_from_slice(&bad_offset.to_le_bytes());
        assert_eq!(
            find_file(&initrd, SORA_INIT_PATH),
            Err(InitrdError::BadRange)
        );
    }
}
