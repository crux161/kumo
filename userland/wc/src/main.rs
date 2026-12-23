#![no_std]
#![no_main]
//j563
//J995_r62_001

//! `wc` — line/word/byte counts of one file, via explicit capabilities.
//!
//! Like `cat`, Sora transfers one bootstrap channel in `x0`. Its finite startup message
//! grants stdout, a read-only argv VMO, and a read-only initrd VMO as explicit capabilities.
//! `wc` locates the named entry, streams it through the host-tested `wc` core in 256-byte
//! chunks, and writes `<lines> <words> <bytes> <path>` to stdout. When Sora grants a
//! filesystem instead of the initrd, it reads the file there, as `cat` does. It has no ambient
//! filesystem authority. (Reading standard input — the `… | wc` form — waits for the shell
//! stdio model, DESIGN/013.)

use kumo_abi::{
    entry_table_bytes, find_entry, unpack_argv, Handle, INITRD_HEADER_LEN, INITRD_TABLE_MAX,
};
use kumo_rt::{channel_read, channel_write, debug_write, process_exit, startup, vmo_read};
use kumo_vfs::{
    parse_open_reply, read_payload, Request, VfsError, MAX_PATH, VFS_IS_DIR, VFS_NOT_FOUND,
};
use wc::Counter;

kumo_rt::entry!(main);

/// Diagnostics go to `DebugWrite` (the program's own error channel), distinct from the
/// ordinary count output which travels over the granted stdout capability.
fn fail(message: &[u8]) -> ! {
    debug_write(message.as_ptr(), message.len());
    process_exit(1)
}

/// Emit ordinary program output over stdout; fall back to `DebugWrite` only if Sora granted
/// no stdout channel (`Handle(0)`).
fn emit(stdout: Handle, bytes: &[u8]) {
    if stdout.0 == 0 {
        debug_write(bytes.as_ptr(), bytes.len());
    } else {
        let _ = channel_write(stdout, bytes.as_ptr(), bytes.len());
    }
}

/// Append one byte to `buf` at `pos`, advancing `pos`; silently drops on overflow.
fn push_byte(buf: &mut [u8], pos: &mut usize, byte: u8) {
    if *pos < buf.len() {
        buf[*pos] = byte;
        *pos += 1;
    }
}

/// Append `value` in decimal to `buf` at `pos`.
fn push_dec(buf: &mut [u8], pos: &mut usize, mut value: usize) {
    let mut digits = [0u8; 20];
    let mut len = 0;
    loop {
        digits[len] = b'0' + (value % 10) as u8;
        value /= 10;
        len += 1;
        if value == 0 {
            break;
        }
    }
    for i in 0..len {
        push_byte(buf, pos, digits[len - 1 - i]);
    }
}

/// One `kumo-vfs` request and its reply over `fs`.
fn vfs_call<'a>(fs: Handle, request: &[u8], reply: &'a mut [u8]) -> &'a [u8] {
    if channel_write(fs, request.as_ptr(), request.len()) != 0 {
        fail(b"wc: filesystem gone\n");
    }
    let n = channel_read(fs, reply.as_mut_ptr(), reply.len());
    if n == 0 || n == u64::MAX {
        fail(b"wc: filesystem gone\n");
    }
    &reply[..n as usize]
}

/// Feed the file `path` on the filesystem behind `fs` to `counter`.
fn count_volume(fs: Handle, path: &[u8], counter: &mut Counter) {
    const CHUNK: usize = 256;
    let mut request = [0u8; 4 + MAX_PATH];
    let mut reply = [0u8; 1 + CHUNK];
    let Some(len) = Request::open(path).encode_into(&mut request) else {
        fail(b"wc: path too long\n");
    };
    let (handle, size) = match parse_open_reply(vfs_call(fs, &request[..len], &mut reply)) {
        Ok(open) => open,
        Err(VfsError::Status(VFS_NOT_FOUND)) => fail(b"wc: not found\n"),
        Err(VfsError::Status(VFS_IS_DIR)) => fail(b"wc: is a directory\n"),
        Err(_) => fail(b"wc: open failed\n"),
    };
    let mut offset = 0u64;
    while offset < size {
        let len = Request::read(handle, offset, CHUNK as u32)
            .encode_into(&mut request)
            .unwrap_or_else(|| fail(b"wc: read request\n"));
        match read_payload(vfs_call(fs, &request[..len], &mut reply)) {
            Ok(data) if !data.is_empty() => {
                counter.feed(data);
                offset += data.len() as u64;
            }
            _ => fail(b"wc: read failed\n"),
        }
    }
}

/// Write the counts and exit.
fn report(stdout: Handle, counter: Counter, path_bytes: &[u8]) -> ! {
    let counts = counter.counts();
    let mut line = [0u8; 160];
    let mut pos = 0;
    push_dec(&mut line, &mut pos, counts.lines);
    push_byte(&mut line, &mut pos, b' ');
    push_dec(&mut line, &mut pos, counts.words);
    push_byte(&mut line, &mut pos, b' ');
    push_dec(&mut line, &mut pos, counts.bytes);
    push_byte(&mut line, &mut pos, b' ');
    for &byte in path_bytes {
        push_byte(&mut line, &mut pos, byte);
    }
    push_byte(&mut line, &mut pos, b'\n');
    emit(stdout, &line[..pos]);

    process_exit(0)
}

#[no_mangle]
extern "C" fn main(
    bootstrap_handle: u64,
    _a2: u64,
    _a3: u64,
    _a4: u64,
    _a5: u64,
    _a6: u64,
    _a7: u64,
    _a8: u64,
) -> ! {
    let startup = startup(Handle(bootstrap_handle as u32));
    let argv_handle = startup
        .argv
        .unwrap_or_else(|| fail(b"wc: no argv handle\n"));
    let stdout = startup.stdout.unwrap_or(Handle(0));

    let mut argv_buf = [0u8; 256];
    if vmo_read(argv_handle, 0, argv_buf.as_mut_ptr(), argv_buf.len()) != 0 {
        fail(b"wc: argv read fail\n");
    }
    let mut argv = unpack_argv(&argv_buf);
    let _program = argv.next();
    let path_bytes = match (argv.next(), argv.next()) {
        (Some(path), None) => path,
        _ => fail(b"usage: wc <path>\n"),
    };
    if let Some(fs) = startup.fs {
        let mut counter = Counter::new();
        count_volume(fs, path_bytes, &mut counter);
        report(stdout, counter, path_bytes);
    }
    let initrd = startup
        .cap0
        .unwrap_or_else(|| fail(b"wc: no initrd handle\n"));
    let path = match core::str::from_utf8(path_bytes) {
        Ok(path) => path,
        Err(_) => fail(b"wc: bad path\n"),
    };

    // Read the initrd entry table (mirrors `cat`).
    let mut table = [0u8; INITRD_TABLE_MAX];
    if vmo_read(initrd, 0, table.as_mut_ptr(), INITRD_HEADER_LEN) != 0 {
        fail(b"wc: initrd read fail\n");
    }
    let table_len = match entry_table_bytes(&table[..INITRD_HEADER_LEN]) {
        Ok(len) if len <= table.len() => len,
        Ok(_) => fail(b"wc: table too large\n"),
        Err(_) => fail(b"wc: bad initrd\n"),
    };
    let mut filled = INITRD_HEADER_LEN;
    while filled < table_len {
        let chunk = (table_len - filled).min(256);
        if vmo_read(initrd, filled as u64, table[filled..].as_mut_ptr(), chunk) != 0 {
            fail(b"wc: initrd read fail\n");
        }
        filled += chunk;
    }

    let entry = match find_entry(&table[..table_len], path) {
        Ok(Some(entry)) => entry,
        Ok(None) => fail(b"wc: not found\n"),
        Err(_) => fail(b"wc: bad initrd\n"),
    };

    // Stream the file through the counting core, 256 bytes at a time.
    let mut counter = Counter::new();
    let mut offset = entry.offset;
    let mut remaining = entry.len;
    let mut buf = [0u8; 256];
    while remaining != 0 {
        let chunk = remaining.min(buf.len() as u64) as usize;
        if vmo_read(initrd, offset, buf.as_mut_ptr(), chunk) != 0 {
            fail(b"wc: file read fail\n");
        }
        counter.feed(&buf[..chunk]);
        offset += chunk as u64;
        remaining -= chunk as u64;
    }

    report(stdout, counter, path_bytes)
}
