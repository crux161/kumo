//j879
//j881
//J955_r21_001
//J957_r23_001
//J966_r33_001
//J988_r55_001
#![feature(restricted_std)]
//! The gate I-b program: std::fs, std::io, std::collections, and std::time over the kumo
//! PAL, with every acceptance line mirrored to the kernel-log ring (the metal serial
//! records only the ring; see the J851 harness law). — TIMBERDOODLE

use std::collections::HashMap;
use std::io::Write;
use std::time::Instant;

include!("../std-rt/glue.rs");



// The serial record interleaves sources per write; every acceptance line goes out as ONE
// formatted LogWrite entry.
fn ring_line(args: core::fmt::Arguments<'_>) {
    use core::fmt::Write as _;
    struct RingBuf {
        buf: [u8; 200],
        at: usize,
    }
    impl core::fmt::Write for RingBuf {
        fn write_str(&mut self, part: &str) -> core::fmt::Result {
            let take = part.len().min(self.buf.len() - self.at);
            self.buf[self.at..self.at + take].copy_from_slice(&part.as_bytes()[..take]);
            self.at += take;
            Ok(())
        }
    }
    let mut line = RingBuf {
        buf: [0u8; 200],
        at: 0,
    };
    let _ = write!(line, "std: net {}", args);
    let _ = write!(line, "\n");
    let _ = kumo_rt::log_write(kumo_abi::sys::log_level::NOTICE, &line.buf[..line.at]);
}

macro_rules! netlog {
    ($($arg:tt)*) => { ring_line(format_args!($($arg)*)) };
}

/// SH2: the env proof's ring record, one formatted entry under "std: env".
fn env_line(args: core::fmt::Arguments<'_>) {
    use core::fmt::Write as _;
    struct RingBuf {
        buf: [u8; 200],
        at: usize,
    }
    impl core::fmt::Write for RingBuf {
        fn write_str(&mut self, part: &str) -> core::fmt::Result {
            let take = part.len().min(self.buf.len() - self.at);
            self.buf[self.at..self.at + take].copy_from_slice(&part.as_bytes()[..take]);
            self.at += take;
            Ok(())
        }
    }
    let mut line = RingBuf {
        buf: [0u8; 200],
        at: 0,
    };
    let _ = write!(line, "std: env {}", args);
    let _ = write!(line, "\n");
    let _ = kumo_rt::log_write(kumo_abi::sys::log_level::NOTICE, &line.buf[..line.at]);
}

macro_rules! envlog {
    ($($arg:tt)*) => { env_line(format_args!($($arg)*)) };
}

/// SH3-d: the std::fs metadata proof's ring record, one formatted entry under
/// "std: sh3".
fn sh3_line(args: core::fmt::Arguments<'_>) {
    use core::fmt::Write as _;
    struct RingBuf {
        buf: [u8; 200],
        at: usize,
    }
    impl core::fmt::Write for RingBuf {
        fn write_str(&mut self, part: &str) -> core::fmt::Result {
            let take = part.len().min(self.buf.len() - self.at);
            self.buf[self.at..self.at + take].copy_from_slice(&part.as_bytes()[..take]);
            self.at += take;
            Ok(())
        }
    }
    let mut line = RingBuf {
        buf: [0u8; 200],
        at: 0,
    };
    let _ = write!(line, "std: sh3 {}", args);
    let _ = write!(line, "\n");
    let _ = kumo_rt::log_write(kumo_abi::sys::log_level::NOTICE, &line.buf[..line.at]);
}

macro_rules! sh3log {
    ($($arg:tt)*) => { sh3_line(format_args!($($arg)*)) };
}

/// SH5: the threads proof's ring record, one formatted entry under "std: sh5".
fn sh5_line(args: core::fmt::Arguments<'_>) {
    let text = format!("std: sh5 {}\n", args);
    let bytes = text.as_bytes();
    let _ = kumo_rt::log_write(
        kumo_abi::sys::log_level::NOTICE,
        &bytes[..bytes.len().min(200)],
    );
}

macro_rules! sh5log {
    ($($arg:tt)*) => { sh5_line(format_args!($($arg)*)) };
}

/// SH6: the signals proof's ring record, one formatted entry under "std: sh6".
fn sh6_line(args: core::fmt::Arguments<'_>) {
    let text = format!("std: sh6 {}\n", args);
    let bytes = text.as_bytes();
    let _ = kumo_rt::log_write(
        kumo_abi::sys::log_level::NOTICE,
        &bytes[..bytes.len().min(200)],
    );
}

macro_rules! sh6log {
    ($($arg:tt)*) => { sh6_line(format_args!($($arg)*)) };
}



fn main() {
    klog("std: main entered\n");
    // The panic message would otherwise go to the console-invisible stderr; the hook
    // routes the location and payload to the kernel-log ring, the serial record.
    std::panic::set_hook(Box::new(|info| {
        // One ring entry: the kernel log interleaves sources per write, so the whole
        // record must travel in a single log_write (256-byte cap).
        use core::fmt::Write as _;
        struct RingBuf {
            buf: [u8; 256],
            at: usize,
        }
        impl core::fmt::Write for RingBuf {
            fn write_str(&mut self, part: &str) -> core::fmt::Result {
                let take = part.len().min(self.buf.len() - self.at);
                self.buf[self.at..self.at + take].copy_from_slice(&part.as_bytes()[..take]);
                self.at += take;
                Ok(())
            }
        }
        let mut line = RingBuf {
            buf: [0u8; 256],
            at: 0,
        };
        let _ = write!(line, "std: panic");
        if let Some(loc) = info.location() {
            let _ = write!(line, " at {}:{}", loc.file(), loc.line());
        }
        if let Some(payload) = info.payload().downcast_ref::<&str>() {
            let _ = write!(line, ": {}", payload);
        } else if let Some(payload) = info.payload().downcast_ref::<String>() {
            let _ = write!(line, ": {}", payload);
        }
        let _ = write!(line, "\n");
        let _ = kumo_rt::log_write(kumo_abi::sys::log_level::NOTICE, &line.buf[..line.at]);
    }));
    // The mode word is the launcher's grant word: only `net` opens a netstack
    // session (slots[1] == "net"), so the wire campaign rides extra arguments.
    match std::env::args().nth(1).as_deref() {
        Some("env") => {
            env_probe();
            return;
        }
        Some("fsmeta") => {
            sh3_probe();
            return;
        }
        Some("mediasuite") => {
            media_suite();
            return;
        }
        Some("mediacheck") => {
            media_check();
            return;
        }
        Some("lockhold") => {
            let args: Vec<String> = std::env::args().collect();
            lock_hold(&args);
            return;
        }
        Some("locktry") => {
            let args: Vec<String> = std::env::args().collect();
            lock_try(&args);
            return;
        }
        // SH4: the std::process::Command proof (scripts/spawn-smoke.py drives spawnparent;
        // the other three are the children it spawns from the image's SMOKE.ELF copy).
        Some("spawnparent") => {
            spawn_parent();
            return;
        }
        Some("spawnchild") => {
            use std::io::{Read as _, Write as _};
            let mut fed = String::new();
            let _ = std::io::stdin().read_to_string(&mut fed);
            print!("child says hi: {}", fed.to_uppercase());
            eprint!("child stderr\n");
            std::io::stdout().flush().ok();
            std::io::stderr().flush().ok();
            std::process::exit(7);
        }
        Some("spawnspin") => {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while std::time::Instant::now() < deadline {}
            std::process::exit(0);
        }
        // SH5: the std::thread proof (scripts/thread-smoke.py drives `threads`; `threadexit`
        // is the child it spawns from SMOKE.ELF to prove exit() from a thread is a group exit).
        Some("threads") => {
            threads_suite();
            return;
        }
        // SH6: the signals proof (scripts/signal-smoke.py drives `signals`; the other two
        // are the children it spawns from SMOKE.ELF).
        Some("signals") => {
            signals_suite();
            return;
        }
        Some("stackoverflow") => sh6_stack_overflow_child(),
        Some("sigasync") => {
            sh6_async_suite();
            return;
        }
        Some("sigchild") => sh6_signal_child(std::env::args().nth(2).as_deref().unwrap_or("")),
        Some("sigpipedefault") => sh6_sigpipe_default_child(),
        Some("threadexit") => {
            let worker = std::thread::spawn(|| {
                std::process::exit(5);
            });
            // The main thread parks in join; the worker's exit ends both.
            let _ = worker.join();
            std::process::exit(9);
        }
        // PROPOSAL/027 P2b: the child filesystem grant proof (scripts/child-grant-smoke.py drives
        // `grants`; `grantchild` is every child and grandchild it spawns from SMOKE.ELF).
        Some("grants") => {
            p2b_grants();
            return;
        }
        // PROPOSAL/027 P2d: the session-budget proof (scripts/session-budget-smoke.py drives
        // `sessions`; `fillchild` and `fillleaf` are the tree it spawns from SMOKE.ELF).
        Some("sessions") => {
            p2d_sessions();
            return;
        }
        Some("fillchild") => p2d_fill_child(std::env::args().nth(2).unwrap_or_default()),
        Some("fillleaf") => p2d_fill_leaf(std::env::args().nth(2).unwrap_or_default()),
        Some("grantchild") => {
            let args: Vec<String> = std::env::args().collect();
            p2b_child(&args[2..]);
        }
        Some("spawnnogrant") => {
            use std::io::Write as _;
            // No filesystem grant travels with a spawn: the file this child was loaded
            // from is not openable by the child.
            match std::fs::File::open("/SMOKE.ELF") {
                Err(_) => print!("nogrant: open refused\n"),
                Ok(_) => print!("nogrant: open succeeded\n"),
            }
            std::io::stdout().flush().ok();
            std::process::exit(0);
        }
        // PLAN/014 MP0: the one-core baseline workload (scripts/mp0-soak.py drives `mp0`;
        // `mp0child` and `mp0spin` are the children it spawns from SMOKE.ELF).
        Some("mp0") => {
            let args: Vec<String> = std::env::args().collect();
            mp0_suite(&args);
            return;
        }
        Some("mp0leak") => {
            mp0_leak_probe();
            return;
        }
        Some("mp0child") => {
            let code = std::env::args().nth(2).and_then(|c| c.parse::<i32>().ok()).unwrap_or(250);
            std::process::exit(code);
        }
        Some("mp0spin") => {
            // A runaway victim for the kill injection; it never outlives its bound.
            let deadline = Instant::now() + std::time::Duration::from_secs(10);
            while Instant::now() < deadline {
                std::hint::spin_loop();
            }
            std::process::exit(0);
        }
        Some("net") => {
            let args: Vec<String> = std::env::args().collect();
            if args.len() >= 5 {
                net_wire(&args);
            } else if args.len() == 4 && args[2] == "recover-wait" {
                recover_wait(&args);
            } else if args.len() == 4 && args[2] == "recover-fresh" {
                recover_fresh(&args);
            } else if args.len() == 4 {
                net_name(&args);
            } else {
                net_campaign();
            }
            return;
        }
        _ => {}
    }
    gate_ib();
}

/// SH2: the environment proof. A granted environment must be visible through std
/// (`std::env`, i.e. relibc's environ), a missing grant must be empty rather than
/// ambient, and setenv/unsetenv must round-trip. The ring records are the evidence.
#[inline(never)]
fn env_probe() {
    let path = std::env::var("PATH");
    let home = std::env::var("HOME");
    let total = std::env::vars().count();
    if path.is_ok() || home.is_ok() {
        match &path {
            Ok(value) => envlog!("PATH={} -> OK", value),
            Err(_) => envlog!("PATH -> FAIL"),
        }
        match &home {
            Ok(value) => envlog!("HOME={} -> OK", value),
            Err(_) => envlog!("HOME -> FAIL"),
        }
        envlog!("granted ({} vars) -> OK", total);
    } else if total == 0 {
        envlog!("empty (no grant) -> OK");
    } else {
        envlog!("empty (no grant) -> FAIL vars={}", total);
    }
    // SAFETY: single-threaded probe; no other thread reads the environment.
    unsafe { std::env::set_var("KUMO_SET", "1") };
    let set = std::env::var("KUMO_SET").ok().as_deref() == Some("1");
    unsafe { std::env::remove_var("KUMO_SET") };
    let removed = std::env::var("KUMO_SET").is_err();
    if set && removed {
        envlog!("set+remove -> OK");
    } else {
        envlog!("set+remove -> FAIL");
    }
}

/// The pre-wire retry, mirroring the NET13a C smoke's proven loop: autoexec runs
/// before the NIC wave, so ENETUNREACH and EAGAIN are retried under one bounded
/// budget with no sleep (each attempt is an IPC round trip, so the budget spans the
/// wave), then reported.
fn wire_retry(what: &str, mut attempt: impl FnMut() -> std::io::Result<usize>, want: usize) -> bool {
    // The wire attach lands as the service wave completes, seconds to tens of seconds
    // after autoexec begins. The budget is wall-clock: each attempt is an IPC round
    // trip whose cost the caller cannot know (attempt counts cost 1 ms in one phase
    // and 29 ms in the C smoke's cadence).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    loop {
        match attempt() {
            Ok(n) if n == want => return true,
            Ok(_) => return false,
            Err(ref e) => {
                use std::io::ErrorKind;
                let transient = e.kind() == ErrorKind::WouldBlock
                    || matches!(e.kind(), ErrorKind::NetworkUnreachable | ErrorKind::NetworkDown)
                    || matches!(e.raw_os_error(), Some(101) | Some(11));
                if !transient || std::time::Instant::now() >= deadline {
                    netlog!("wire {} -> FAIL {:?}", what, e);
                    return false;
                }
            }
        }
    }
}

/// NET15: the same std programs exchange exact bytes with the real peer through AX.
/// argv: `netwire <peer-ip> <udp-port> <tcp-port>`.
#[inline(never)]
fn net_wire(args: &[String]) {
    use std::io::ErrorKind;
    use std::net::{Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
    use std::time::Duration;

    let ip = args.get(2).and_then(|s| s.parse::<Ipv4Addr>().ok());
    let udp_port = args.get(3).and_then(|s| s.parse::<u16>().ok());
    let tcp_port = args.get(4).and_then(|s| s.parse::<u16>().ok());
    let (Some(ip), Some(udp_port), Some(tcp_port)) = (ip, udp_port, tcp_port) else {
        netlog!("wire usage -> FAIL");
        return;
    };
    let mut failures = 0u32;
    macro_rules! check {
        ($cond:expr, $msg:literal) => {
            if $cond {
                netlog!("{} -> OK", $msg);
            } else {
                failures += 1;
                netlog!("{} -> FAIL", $msg);
            }
        };
    }

    // The shared contract with scripts/net15-peer.py: index 0 is the zero-length
    // datagram, index 1 the 1472-byte maximum, every other index the prefix plus
    // index % 16 fill bytes.
    const COUNT: usize = 24;
    fn payload(buf: &mut [u8], side: &[u8], index: usize) -> usize {
        if index == 0 {
            return 0;
        }
        let mut at = 0;
        for part in [side, &b"-std-"[..]] {
            buf[at..at + part.len()].copy_from_slice(part);
            at += part.len();
        }
        let mut digits = [0u8; 4];
        let mut n = 0;
        let mut value = index;
        while value > 0 {
            digits[n] = b'0' + (value % 10) as u8;
            value /= 10;
            n += 1;
        }
        while n > 0 {
            n -= 1;
            buf[at] = digits[n];
            at += 1;
        }
        buf[at] = b'-';
        at += 1;
        if index == 1 {
            while at < 1472 {
                buf[at] = 0;
                at += 1;
            }
        } else {
            for _ in 0..(index % 16) {
                buf[at] = b'x';
                at += 1;
            }
        }
        at
    }

    let sock = match UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], 0))) {
        Ok(s) => s,
        Err(e) => {
            netlog!("wire udp bind -> FAIL {:?}", e);
            return;
        }
    };
    let peer_udp = SocketAddr::from((ip, udp_port));
    let mut tx = [0u8; 1472];
    let mut sent_ok = true;
    for i in 0..COUNT {
        let len = payload(&mut tx, b"kumo", i);
        let ok = wire_retry("udp send", || sock.send_to(&tx[..len], peer_udp), len);
        if !ok {
            sent_ok = false;
            break;
        }
    }
    check!(sent_ok, "udp 24 datagrams sent");

    // Echo the peer's numbered datagrams back to their source, byte-exact.
    let mut rx = [0u8; 1472];
    let mut echoed = 0usize;
    let mut echo_ok = true;
    sock.set_read_timeout(Some(Duration::from_secs(5))).ok();
    while echoed < COUNT {
        let (n, src) = match sock.recv_from(&mut rx) {
            Ok(pair) => pair,
            Err(_) => {
                echo_ok = false;
                break;
            }
        };
        let mut want = [0u8; 1472];
        let wlen = payload(&mut want, b"peer", echoed);
        if n != wlen || rx[..n] != want[..wlen] {
            echo_ok = false;
            break;
        }
        if sock.send_to(&rx[..n], src).is_err() {
            echo_ok = false;
            break;
        }
        echoed += 1;
    }
    check!(echo_ok && echoed == COUNT, "udp 24 peer datagrams echoed exact");

    // TCP: the same generator duplex as the loopback campaign, against the real peer.
    let peer_tcp = SocketAddr::from((ip, tcp_port));
    let mut connected = None;
    let mut attempts = 0u32;
    loop {
        match TcpStream::connect(peer_tcp) {
            Ok(c) => {
                connected = Some(c);
                break;
            }
            Err(ref e)
                if (e.kind() == ErrorKind::WouldBlock
                    || matches!(
                        e.kind(),
                        ErrorKind::NetworkUnreachable | ErrorKind::NetworkDown
                    )
                    || matches!(e.raw_os_error(), Some(101) | Some(11)))
                    && attempts < 1500 =>
            {
                attempts += 1;
            }
            Err(e) => {
                netlog!("wire tcp connect -> FAIL {:?}", e);
                return;
            }
        }
    }
    let stream = connected.expect("connected above");
    let (exact, sent, got) = tcp_duplex(stream);
    check!(
        exact && sent == 12_000 && got == 12_000,
        "tcp 12000-byte duplex + shutdown + EOF"
    );

    // NET15: one background job carries both external phases. The launcher's `wait`
    // drain stalls the autoexec before ttyd when a background program has run, so a
    // second bg job chained through `wait` can never start; the hostname phase rides
    // this job's trailing arguments instead.
    let mut name_failures = 0u32;
    if let (Some(name), Some(name_port)) = (
        args.get(5),
        args.get(6).and_then(|s| s.parse::<u16>().ok()),
    ) {
        let mut connected = None;
        let mut last = None;
        for _ in 0..600 {
            match TcpStream::connect((name.as_str(), name_port)) {
                Ok(c) => {
                    connected = Some(c);
                    break;
                }
                Err(e) => {
                    let transient = matches!(e.raw_os_error(), Some(101) | Some(11) | Some(111));
                    last = Some(e);
                    if !transient {
                        break;
                    }
                }
            }
        }
        match connected {
            Some(stream) => {
                netlog!("name resolve+connect -> OK");
                let (exact, sent, got) = tcp_duplex(stream);
                if exact && sent == 12_000 && got == 12_000 {
                    netlog!("name tcp duplex exact -> OK");
                } else {
                    name_failures += 1;
                    netlog!("name tcp duplex -> FAIL sent={} got={}", sent, got);
                }
            }
            None => {
                name_failures += 1;
                netlog!("name resolve+connect -> FAIL {:?}", last);
            }
        }
    }
    netlog!("name campaign failed={}", name_failures);
    failures += name_failures;

    netlog!("wire campaign failed={}", failures);
    if failures == 0 {
        netlog!("ax -> OK");
    }
}

/// The stream generator, shared by sender and verifier (the C smoke's contract).
/// The loopback campaign's generator duplex, shared by every wire mode: pump 12000
/// generator bytes up, read the peer's 12000 back exact, half-close, and read EOF.
#[inline(never)]
fn tcp_duplex(stream: std::net::TcpStream) -> (bool, usize, usize) {
    use std::io::{ErrorKind, Read, Write};
    use std::net::Shutdown;

    let mut client = match stream.try_clone() {
        Ok(c) => c,
        Err(e) => {
            netlog!("tcp try_clone -> FAIL {:?}", e);
            return (false, 0, 0);
        }
    };
    client.set_nonblocking(true).ok();
    let mut buf = [0u8; 2048];
    let (mut sent, mut got) = (0usize, 0usize);
    let mut shut = false;
    let mut eof = false;
    let mut exact = true;
    for _ in 0..400_000 {
        if got == 12_000 && shut && eof {
            break;
        }
        if sent < 12_000 {
            let n = (12_000 - sent).min(2048);
            for (i, byte) in buf[..n].iter_mut().enumerate() {
                *byte = stream_byte(sent + i);
            }
            match client.write(&buf[..n]) {
                Ok(0) => {}
                Ok(w) => sent += w,
                Err(ref e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(_) => {
                    exact = false;
                    break;
                }
            }
        } else if !shut {
            shut = client.shutdown(Shutdown::Write).is_ok();
        }
        match client.read(&mut buf) {
            Ok(0) => eof = true,
            Ok(n) => {
                if got + n > 12_000 {
                    exact = false;
                    break;
                }
                for (i, byte) in buf[..n].iter().enumerate() {
                    if *byte != stream_byte(got + i) {
                        exact = false;
                        break;
                    }
                }
                if !exact {
                    break;
                }
                got += n;
            }
            Err(ref e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(_) => {
                exact = false;
                break;
            }
        }
    }
    (exact && shut && eof, sent, got)
}

/// NET15: controlled hostname resolution — a `&str` ToSocketAddrs routes through
/// getaddrinfo to relibc's lookup_host, which the kumo hook answers through the NET12
/// resolver over this process's netstack session. argv: `net <name> <tcp-port>`.
#[inline(never)]
fn net_name(args: &[String]) {
    use std::net::TcpStream;

    let name = args.get(2).cloned().unwrap_or_default();
    let Some(port) = args.get(3).and_then(|s| s.parse::<u16>().ok()) else {
        netlog!("name usage -> FAIL");
        return;
    };
    let mut failures = 0u32;
    let mut connected = None;
    let mut last = None;
    for _ in 0..600 {
        match TcpStream::connect((name.as_str(), port)) {
            Ok(c) => {
                connected = Some(c);
                break;
            }
            Err(e) => {
                // ETIMEDOUT already burned the resolver's own bounded budget and is
                // permanent for this boot; EACCES (no launcher grant) and ENOENT are
                // permanent outright. Only the fast transient classes are retried, so
                // a broken boot ends here instead of holding a child for hours.
                let transient = matches!(e.raw_os_error(), Some(101) | Some(11) | Some(111));
                last = Some(e);
                if !transient {
                    break;
                }
            }
        }
    }
    match connected {
        Some(stream) => {
            netlog!("name resolve+connect -> OK");
            let (exact, sent, got) = tcp_duplex(stream);
            if exact && sent == 12_000 && got == 12_000 {
                netlog!("name tcp duplex exact -> OK");
            } else {
                failures += 1;
                netlog!("name tcp duplex -> FAIL sent={} got={}", sent, got);
            }
        }
        None => {
            failures += 1;
            netlog!("name resolve+connect -> FAIL {:?}", last);
        }
    }
    netlog!("name campaign failed={}", failures);
    if failures == 0 {
        netlog!("hostname -> OK");
    }
}

/// NET15-c1 half one: arm a live TCP session and a pending read, so a netstack
/// restart must surface as an explicit old-socket failure (the j821 restartwait shape).
#[inline(never)]
fn recover_wait(args: &[String]) {
    use std::io::Read;
    use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
    use std::time::Duration;

    let Some(port) = args.get(3).and_then(|s| s.parse::<u16>().ok()) else {
        netlog!("recover-wait usage -> FAIL");
        return;
    };
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let listener = match TcpListener::bind(addr) {
        Ok(l) => l,
        Err(e) => {
            netlog!("recover-wait bind -> FAIL {:?}", e);
            return;
        }
    };
    let client = match TcpStream::connect(addr) {
        Ok(c) => c,
        Err(e) => {
            netlog!("recover-wait connect -> FAIL {:?}", e);
            return;
        }
    };
    let mut far = match listener.accept() {
        Ok((s, _)) => s,
        Err(e) => {
            netlog!("recover-wait accept -> FAIL {:?}", e);
            return;
        }
    };
    let _ = far.set_read_timeout(Some(Duration::from_secs(60)));
    netlog!("recover-wait armed (live TCP, pending read)");
    // Sora's NET15-c1 proof gates the supervised kill on this stdout record; the ring
    // record above stays the durable acceptance line. — TIMBERDOODLE
    {
        use std::io::Write as _;
        let mut out = std::io::stdout();
        let _ = out.write_all(b"recover-wait armed\n");
        let _ = out.flush();
    }
    let mut buf = [0u8; 64];
    match far.read(&mut buf) {
        Err(ref e)
            if e.kind() == std::io::ErrorKind::ConnectionReset
                || e.raw_os_error() == Some(104) =>
        {
            netlog!("recover-wait old session -> ECONNRESET ok");
        }
        Err(e) => netlog!("recover-wait old session -> {:?} FAIL", e),
        Ok(n) => netlog!("recover-wait old session -> Ok({}) FAIL", n),
    }
    // J856 diagnostics: localize the dead-session teardown. The records bracket the
    // socket drops and the return into std's exit path.
    netlog!("recover-wait teardown");
    drop(far);
    drop(listener);
    drop(client);
    netlog!("recover-wait teardown done");
    netlog!("recover-wait returning");
}

/// NET15-c1 half two: a fresh process (and therefore a fresh launcher grant to the
/// restarted netstack) rebinds the old port and completes an exact exchange.
#[inline(never)]
fn recover_fresh(args: &[String]) {
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};

    let Some(port) = args.get(3).and_then(|s| s.parse::<u16>().ok()) else {
        netlog!("recover-fresh usage -> FAIL");
        return;
    };
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut failures = 0u32;
    let mut bound = None;
    let mut last = None;
    // Sora delays the netstack respawn; each attempt is an IPC round trip, so the
    // budget spans the gap without spinning.
    for _ in 0..3000 {
        match TcpListener::bind(addr) {
            Ok(l) => {
                bound = Some(l);
                break;
            }
            Err(e) => {
                let transient =
                    matches!(e.raw_os_error(), Some(98) | Some(101) | Some(11) | Some(111) | Some(104));
                last = Some(e);
                if !transient {
                    break;
                }
            }
        }
    }
    let Some(listener) = bound else {
        netlog!("recover-fresh bind -> FAIL {:?}", last);
        netlog!("recover campaign failed=1");
        return;
    };
    netlog!("recover-fresh bind on the old port -> OK");
    match TcpStream::connect(addr) {
        Ok(mut client) => match listener.accept() {
            Ok((mut far, _)) => {
                let _ = client.write_all(b"fresh-session");
                let mut buf = [0u8; 13];
                let ok = far.read_exact(&mut buf).is_ok() && &buf == b"fresh-session";
                if ok {
                    netlog!("recover-fresh exact exchange -> OK");
                } else {
                    failures += 1;
                    netlog!("recover-fresh exact exchange -> FAIL");
                }
            }
            Err(e) => {
                failures += 1;
                netlog!("recover-fresh accept -> FAIL {:?}", e);
            }
        },
        Err(e) => {
            failures += 1;
            netlog!("recover-fresh connect -> FAIL {:?}", e);
        }
    }
    netlog!("recover campaign failed={}", failures);
    if failures == 0 {
        netlog!("recovery -> OK");
    }
}

fn stream_byte(index: usize) -> u8 {
    ((index * 31 + 7) & 0xFF) as u8
}

/// NET14: std::net over the PAL — UdpSocket and TcpListener/TcpStream on loopback, with
/// try_clone, nonblocking/read-timeout readiness, and a server-failure wake.
///
/// The child's stack is 16 KiB, so nothing here may hold a whole stream: sends generate
/// bytes chunk by chunk and the echo drains what it just read.
#[inline(never)]
fn net_campaign() {
    use std::io::{ErrorKind, Read, Write};
    use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
    use std::time::Duration;

    let mut failures = 0u32;
    macro_rules! check {
        ($cond:expr, $msg:literal) => {
            if $cond {
                netlog!("{} -> OK", $msg);
            } else {
                failures += 1;
                netlog!("{} -> FAIL", $msg);
            }
        };
    }

    // Numeric SocketAddrs throughout: the &str path goes through getaddrinfo, which the
    // PAL does not provide (PLAN/020's scope is numeric IPv4).
    let addr_a = SocketAddr::from(([127, 0, 0, 1], 7811));
    let addr_b = SocketAddr::from(([127, 0, 0, 1], 7812));
    // UDP: exact bytes both ways, source address, the size bounds, WouldBlock, timeout.
    let (a, b) = match (UdpSocket::bind(addr_a), UdpSocket::bind(addr_b)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => {
            netlog!("udp bind -> FAIL {:?}", e);
            return;
        }
    };
    let mut got = [0u8; 64];
    let sent = a.send_to(b"kumo-std-udp", addr_b);
    let recv = b.recv_from(&mut got);
    let exact = matches!((sent, recv), (Ok(12), Ok((12, src)))
        if &got[..12] == b"kumo-std-udp"
            && src.port() == 7811
            && src.ip().is_loopback());
    check!(exact, "udp datagram+source");
    let zero = a.send_to(&[], addr_b).is_ok()
        && matches!(b.recv_from(&mut got), Ok((0, _)));
    check!(zero, "udp zero-length");
    let mut big = [0u8; 1472];
    for (i, byte) in big.iter_mut().enumerate() {
        *byte = i as u8;
    }
    // (big_got below is one chunk, not a stream.)
    let mut big_got = [0u8; 1472];
    let big_ok = a.send_to(&big, addr_b).is_ok()
        && matches!(b.recv_from(&mut big_got), Ok((1472, _)))
        && big_got == big;
    check!(big_ok, "udp 1472-byte bound");
    b.set_nonblocking(true).ok();
    let would_block =
        matches!(b.recv_from(&mut got), Err(ref e) if e.kind() == ErrorKind::WouldBlock);
    check!(would_block, "udp nonblocking WouldBlock");
    b.set_nonblocking(false).ok();
    b.set_read_timeout(Some(Duration::from_millis(300))).ok();
    let timed = matches!(
        b.recv_from(&mut got),
        Err(ref e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut
    );
    check!(timed, "udp read timeout");
    b.set_read_timeout(None).ok();
    let recover = a.send_to(b"after", addr_b).is_ok()
        && matches!(b.recv_from(&mut got), Ok((5, _))) && &got[..5] == b"after";
    check!(recover, "udp after timeout");

    // TCP: pair, 12000-byte echo pump, shutdown/EOF, try_clone, server-failure wake.
    let addr_tcp = SocketAddr::from(([127, 0, 0, 1], 7813));
    let listener = match TcpListener::bind(addr_tcp) {
        Ok(l) => l,
        Err(e) => {
            failures += 1;
            netlog!("tcp listener -> FAIL {:?} campaign failed={}", e, failures);
            return;
        }
    };
    let client = match TcpStream::connect(addr_tcp) {
        Ok(c) => c,
        Err(e) => {
            failures += 1;
            netlog!("tcp connect -> FAIL {:?} campaign failed={}", e, failures);
            return;
        }
    };
    let mut client = match client.try_clone() {
        Ok(c) => c,
        Err(_) => {
            failures += 1;
            netlog!("tcp try_clone -> FAIL campaign failed={}", failures);
            return;
        }
    };
    let mut server = match listener.accept() {
        Ok((s, peer)) => {
            check!(peer.port() != 0, "tcp accept peer");
            s
        }
        Err(e) => {
            failures += 1;
            netlog!("tcp accept -> FAIL {:?} campaign failed={}", e, failures);
            return;
        }
    };
    client.set_nonblocking(true).ok();
    server.set_nonblocking(true).ok();
    const TOTAL: usize = 12_000;
    const CHUNK: usize = 2048;
    let mut send_buf = [0u8; CHUNK];
    let mut srv_buf = [0u8; CHUNK];
    let mut cli_buf = [0u8; CHUNK];
    let (mut sent, mut echoed, mut got_total) = (0usize, 0usize, 0usize);
    // The echo buffer holds exactly one read; these track that chunk, not the stream.
    let (mut srv_pending, mut srv_written) = (0usize, 0usize);
    let (mut client_shut, mut server_shut, mut server_eof, mut client_eof) =
        (false, false, false, false);
    let mut exact_stream = true;
    for _ in 0..400_000 {
        if client_eof && server_eof && got_total == TOTAL {
            break;
        }
        if sent < TOTAL {
            let n = (TOTAL - sent).min(CHUNK);
            for (i, byte) in send_buf[..n].iter_mut().enumerate() {
                *byte = stream_byte(sent + i);
            }
            match client.write(&send_buf[..n]) {
                Ok(0) => {}
                Ok(w) => sent += w,
                Err(ref e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(_) => {
                    exact_stream = false;
                    break;
                }
            }
        } else if !client_shut {
            client_shut = client.shutdown(Shutdown::Write).is_ok();
        }
        if srv_written == srv_pending {
            match server.read(&mut srv_buf) {
                Ok(0) => server_eof = true,
                Ok(n) => {
                    srv_pending = n;
                    srv_written = 0;
                    echoed += n;
                }
                Err(ref e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(_) => {
                    exact_stream = false;
                    break;
                }
            }
        }
        while srv_written < srv_pending {
            match server.write(&srv_buf[srv_written..srv_pending]) {
                Ok(0) => break,
                Ok(w) => srv_written += w,
                Err(ref e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => {
                    exact_stream = false;
                    break;
                }
            }
        }
        if server_eof && srv_written == srv_pending && !server_shut {
            server_shut = server.shutdown(Shutdown::Write).is_ok();
        }
        match client.read(&mut cli_buf) {
            Ok(0) => client_eof = true,
            Ok(n) => {
                if got_total + n > TOTAL {
                    exact_stream = false;
                    break;
                }
                for (i, byte) in cli_buf[..n].iter().enumerate() {
                    if *byte != stream_byte(got_total + i) {
                        exact_stream = false;
                        break;
                    }
                }
                if !exact_stream {
                    break;
                }
                got_total += n;
            }
            Err(ref e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(_) => {
                exact_stream = false;
                break;
            }
        }
    }
    check!(
        exact_stream && client_shut && server_eof && client_eof && got_total == TOTAL,
        "tcp 12000-byte duplex + shutdown + EOF"
    );

    // Server failure wakes the client: closing the peer ends a blocked read promptly.
    let addr_wake = SocketAddr::from(([127, 0, 0, 1], 7814));
    let pair = TcpListener::bind(addr_wake).ok().and_then(|l| {
        let c = TcpStream::connect(addr_wake).ok()?;
        let (srv, _) = l.accept().ok()?;
        Some((c, srv))
    });
    if let Some((mut wake_client, wake_server)) = pair {
        wake_client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .ok();
        drop(wake_server);
        let woke = matches!(wake_client.read(&mut cli_buf), Ok(0));
        check!(woke, "server failure wake");
    } else {
        failures += 1;
        netlog!("server failure wake -> FAIL campaign failed={}", failures);
        return;
    }

    netlog!("campaign failed={}", failures);
    if failures == 0 {
        netlog!("loopback -> OK");
    }
}

/// SH3-e: the cargo-shaped basics on the granted volume, whose root this process sees
/// as "/". Leaves the tree in place for the reboot read-back.
#[inline(never)]
fn media_suite() {
    use std::fs;
    macro_rules! check {
        ($cond:expr, $msg:literal) => {
            if $cond {
                sh3log!("{} -> OK", $msg);
            } else {
                sh3log!("{} -> FAIL", $msg);
            }
        };
    }

    // A rerun must not trip on a tree an earlier attempt left behind — including an
    // attempt whose proof lines the console level hid. The suite owns /SH3E and
    // starts from a clean slate.
    let _ = fs::remove_dir_all("/SH3E");
    check!(fs::create_dir("/SH3E").is_ok(), "e1 mkdir");
    check!(fs::create_dir("/SH3E/SRC").is_ok(), "e1 mkdir tree");
    check!(fs::write("/SH3E/TMP.TXT", b"kumo-metal").is_ok(), "e1 write");
    check!(
        fs::rename("/SH3E/TMP.TXT", "/SH3E/FINAL.TXT").is_ok(),
        "e1 rename"
    );
    check!(
        fs::metadata("/SH3E/FINAL.TXT")
            .map(|m| m.len() == 10 && m.is_file())
            .unwrap_or(false),
        "e1 stat"
    );
    check!(
        fs::read("/SH3E/FINAL.TXT")
            .map(|d| d == b"kumo-metal")
            .unwrap_or(false),
        "e1 read"
    );
    match fs::read_dir("/SH3E") {
        Ok(entries) => {
            let mut have_final = false;
            let mut have_src = false;
            for entry in entries.flatten() {
                let name = entry.file_name();
                let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                if name == "FINAL.TXT" && !is_dir {
                    have_final = true;
                }
                if name == "SRC" && is_dir {
                    have_src = true;
                }
            }
            check!(have_final && have_src, "e1 readdir");
        }
        Err(_) => sh3log!("e1 readdir -> FAIL"),
    }
}

/// SH3-e: the reboot read-back — the tree survives a power cycle on real media, then the
/// suite cleans up after itself.
#[inline(never)]
fn media_check() {
    use std::fs;
    macro_rules! check {
        ($cond:expr, $msg:literal) => {
            if $cond {
                sh3log!("{} -> OK", $msg);
            } else {
                sh3log!("{} -> FAIL", $msg);
            }
        };
    }

    check!(
        fs::read("/SH3E/FINAL.TXT")
            .map(|d| d == b"kumo-metal")
            .unwrap_or(false),
        "e3 persisted"
    );
    check!(fs::remove_dir_all("/SH3E").is_ok(), "e3 cleanup");
    check!(
        fs::metadata("/SH3E").map(|_| false).unwrap_or(true),
        "e3 cleaned"
    );
}

/// SH3-e: hold an exclusive lock for a bounded window. No sleep primitive exists in the
/// ABI, so the hold is a clock-bounded spin; preemption keeps the machine responsive and
/// the window is small.
#[inline(never)]
fn lock_hold(args: &[String]) {
    use std::fs;
    use std::time::{Duration, Instant};

    let path = args.get(2).map(String::as_str).unwrap_or("/SH3E/LOCK");
    let ms: u64 = args
        .get(3)
        .and_then(|value| value.parse().ok())
        .unwrap_or(3000);
    match fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .open(path)
    {
        Ok(file) => match file.lock() {
            Ok(()) => {
                sh3log!("lock held");
                let deadline = Instant::now() + Duration::from_millis(ms);
                while Instant::now() < deadline {}
                let _ = file.unlock();
                sh3log!("lock released");
            }
            Err(_) => sh3log!("lock hold -> FAIL"),
        },
        Err(_) => sh3log!("lock hold -> FAIL"),
    }
}

/// SH3-e: the contender — a held exclusive lock answers WouldBlock, and after the holder
/// releases, the same probe acquires.
#[inline(never)]
fn lock_try(args: &[String]) {
    use std::fs;

    let path = args.get(2).map(String::as_str).unwrap_or("/SH3E/LOCK");
    match fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .open(path)
    {
        Ok(file) => match file.try_lock() {
            Ok(()) => {
                sh3log!("lock acquired");
                let _ = file.unlock();
            }
            Err(fs::TryLockError::WouldBlock) => sh3log!("lock wouldblock"),
            Err(_) => sh3log!("lock try -> FAIL"),
        },
        Err(_) => sh3log!("lock try -> FAIL"),
    }
}

/// SH4: std::process::Command over the kernel spawn pipeline. Four records, each one
/// `-> OK` line the harness asserts (or the failure spelled out): a child fed through its
/// stdin pipe whose exact stdout, stderr and exit status come back through
/// wait_with_output (std's poll-driven two-pipe reader); a spinning child killed and
/// reaped with the kernel's killed status; and the no-grant proof — the child cannot open
/// the file it was loaded from, because no filesystem grant travels with a spawn. — TEAL
/// PROPOSAL/027 P2b: one ring record under "std: p2b".
fn p2b_line(args: core::fmt::Arguments<'_>) {
    let text = format!("std: p2b {}\n", args);
    let bytes = text.as_bytes();
    let _ = kumo_rt::log_write(kumo_abi::sys::log_level::NOTICE, &bytes[..bytes.len().min(200)]);
}

macro_rules! p2blog {
    ($($arg:tt)*) => { p2b_line(format_args!($($arg)*)) };
}

const P2B_DIR: &str = "/P2B";
const P2B_ROUNDS: usize = 150;

/// The bytes of one busy file: `size` copies of `byte`.
fn p2b_busy(path: &str, byte: u8, size: usize) -> bool {
    let want = vec![byte; size];
    if std::fs::write(path, &want).is_err() {
        return false;
    }
    let mut good = true;
    for _ in 0..P2B_ROUNDS {
        match std::fs::metadata(path) {
            Ok(meta) if meta.len() as usize == size && meta.is_file() => {}
            _ => good = false,
        }
        match std::fs::read(path) {
            Ok(bytes) if bytes == want => {}
            _ => good = false,
        }
    }
    good
}

/// Every process a `grants` tree spawns. `rw NAME DEPTH`: write /P2B/NAME.TXT, find the marker
/// inherited, and (DEPTH > 1) spawn the next level with no env change. `ro NAME`: read the
/// root file, fail to create, then try to widen by spawning `none` with `KUMO_GRANT=fs`.
/// `none NAME`: must not be able to open anything. `busy K`: concurrent I/O on its own file.
/// Exit 0 on success; failures log their reason and exit nonzero. — TEAL
fn p2b_child(args: &[String]) -> ! {
    use std::process::Command;
    let mode = args.first().map(String::as_str).unwrap_or("");
    let name = args.get(1).cloned().unwrap_or_default();
    let fail = |why: String| -> ! {
        p2blog!("child {} {}: {}", mode, name, why);
        std::process::exit(1)
    };
    let marker = std::env::var("KUMO_GRANT").unwrap_or_default();
    match mode {
        "rw" => {
            let depth: u32 = args.get(2).and_then(|d| d.parse().ok()).unwrap_or(1);
            if marker != "fs" {
                fail(format!("marker {:?}, want \"fs\"", marker));
            }
            let path = format!("{}/{}.TXT", P2B_DIR, name);
            if let Err(e) = std::fs::write(&path, name.as_bytes()) {
                fail(format!("write {}: {:?}", path, e.raw_os_error()));
            }
            if depth > 1 {
                let next = format!("{}1", name);
                match Command::new("/SMOKE.ELF").args(["grantchild", "rw", &next, &(depth - 1).to_string()]).status() {
                    Ok(status) if status.code() == Some(0) => {}
                    other => fail(format!("grandchild {:?}", other.map(|s| s.code()))),
                }
            }
        }
        "ro" => {
            if marker != "fs-ro" {
                fail(format!("marker {:?}, want \"fs-ro\"", marker));
            }
            match std::fs::read(format!("{}/ROOT.TXT", P2B_DIR)) {
                Ok(bytes) if bytes == b"root" => {}
                other => fail(format!("read ROOT.TXT {:?}", other.map_err(|e| e.raw_os_error()))),
            }
            match std::fs::write(format!("{}/{}.TXT", P2B_DIR, name), b"x") {
                Err(e) if e.raw_os_error() == Some(13) => {}
                other => fail(format!("write on a read-only grant: {:?}", other.map_err(|e| e.raw_os_error()))),
            }
            let next = format!("{}1", name);
            match Command::new("/SMOKE.ELF").args(["grantchild", "none", &next]).env("KUMO_GRANT", "fs").status() {
                Ok(status) if status.code() == Some(0) => {}
                other => fail(format!("widening grandchild {:?}", other.map(|s| s.code()))),
            }
        }
        "none" => {
            if std::fs::metadata(format!("{}/ROOT.TXT", P2B_DIR)).is_ok() || std::fs::read("/SMOKE.ELF").is_ok() {
                fail("a child with no grant opened a file".to_string());
            }
        }
        "busy" => {
            // Start only when the parent says so, once every busy child exists: then all of
            // them and the parent are inside their loops at the same time.
            let mut go = String::new();
            if std::io::stdin().read_line(&mut go).is_err() || go != "go\n" {
                fail(format!("no start signal ({:?})", go));
            }
            let k: usize = name.parse().unwrap_or(0);
            if !p2b_busy(&format!("{}/B{}.TXT", P2B_DIR, k), b'a' + k as u8, 100 + 41 * k) {
                fail("wrong stat or read while other processes worked".to_string());
            }
        }
        _ => fail("unknown mode".to_string()),
    }
    std::process::exit(0)
}

/// PROPOSAL/027 P2d: one ring record under "std: p2d".
fn p2d_line(args: core::fmt::Arguments<'_>) {
    let text = format!("std: p2d {}\n", args);
    let bytes = text.as_bytes();
    let _ = kumo_rt::log_write(kumo_abi::sys::log_level::NOTICE, &bytes[..bytes.len().min(200)]);
}

macro_rules! p2dlog {
    ($($arg:tt)*) => { p2d_line(format_args!($($arg)*)) };
}

const P2D_DIR: &str = "/P2D";
const P2D_CHILDREN: usize = 7;
const P2D_LEAVES: usize = 8;

/// A grandchild: wait for `go` (so the whole tree is alive at once), then write and read back
/// its own file. Exit 0 on success.
fn p2d_fill_leaf(name: String) -> ! {
    use std::io::BufRead as _;
    let mut go = String::new();
    let _ = std::io::stdin().lock().read_line(&mut go);
    let path = format!("{}/{}.TXT", P2D_DIR, name);
    let ok = go == "go\n"
        && std::fs::write(&path, name.as_bytes()).is_ok()
        && std::fs::read(&path).map(|b| b == name.as_bytes()).unwrap_or(false);
    if !ok {
        p2dlog!("leaf {} failed (go {:?})", name, go);
    }
    std::process::exit(if ok { 0 } else { 1 })
}

/// A child: spawn eight gated grandchildren, report `ready N` (N spawned) on stdout, wait for
/// `go`, pass it on, and exit with the number of grandchildren that failed (or failed to start).
fn p2d_fill_child(k: String) -> ! {
    use std::io::{BufRead as _, Write as _};
    use std::process::{Command, Stdio};
    let mut leaves: Vec<_> = (0..P2D_LEAVES)
        .filter_map(|j| {
            match Command::new("/SMOKE.ELF")
                .args(["fillleaf", &format!("L{}{}", k, j)])
                .stdin(Stdio::piped())
                .spawn()
            {
                Ok(leaf) => Some(leaf),
                Err(e) => {
                    p2dlog!("child {} could not spawn leaf {}: {:?}", k, j, e.raw_os_error());
                    None
                }
            }
        })
        .collect();
    let started = leaves.len();
    println!("ready {}", started);
    let _ = std::io::stdout().flush();
    let mut go = String::new();
    let _ = std::io::stdin().lock().read_line(&mut go);
    for leaf in leaves.iter_mut() {
        if let Some(mut stdin) = leaf.stdin.take() {
            let _ = stdin.write_all(b"go\n");
        }
    }
    let failed = leaves
        .into_iter()
        .filter(|_| true)
        .map(|mut leaf| leaf.wait().map(|s| s.code() == Some(0)).unwrap_or(false))
        .filter(|ok| !ok)
        .count();
    std::process::exit((failed + (P2D_LEAVES - started)) as i32)
}

/// PROPOSAL/027 P2d: fill one mount-scoped server to its session budget with a live granted
/// tree, see the next grant refused at spawn time, then see the sessions come back. — TEAL
#[inline(never)]
fn p2d_sessions() {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::process::{Command, Stdio};
    let label = "P2d session budget";
    p2dlog!("{} begin", label);
    let mut ok = true;
    let mut check = |good: bool, what: &str, detail: String| {
        if good {
            p2dlog!("{} -> OK", what);
        } else {
            p2dlog!("{} FAIL {}", what, detail);
            ok = false;
        }
    };
    check(std::fs::create_dir(P2D_DIR).is_ok(), "setup /P2D", String::new());

    // 1. This process holds one session; seven children and their 56 grandchildren hold one
    //    each: 64 sessions on this launch's server, all alive at the same time.
    let mut children: Vec<_> = (0..P2D_CHILDREN)
        .map(|k| {
            Command::new("/SMOKE.ELF")
                .args(["fillchild", &k.to_string()])
                .env("KUMO_GRANT", "fs")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
        })
        .collect();
    for (k, child) in children.iter().enumerate() {
        if let Err(e) = child {
            p2dlog!("could not spawn child {}: {:?}", k, e.raw_os_error());
        }
    }
    let mut readies = Vec::new();
    for child in children.iter_mut() {
        let line = child
            .as_mut()
            .ok()
            .and_then(|c| c.stdout.take())
            .and_then(|out| {
                let mut line = String::new();
                BufReader::new(out).read_line(&mut line).ok().map(|_| line)
            })
            .unwrap_or_default();
        readies.push(line.trim().to_string());
    }
    let all_started = children.iter().all(|c| c.is_ok()) && readies.iter().all(|r| r == "ready 8");
    check(all_started, "64 sessions at once: 7 granted children x 8 granted grandchildren",
          format!("{:?}", readies));

    // 2. The 65th session: the server refuses it, and posix_spawn says so (EAGAIN) instead of
    //    starting a child whose filesystem is already dead.
    let extra = Command::new("/SMOKE.ELF").args(["fillleaf", "X"]).env("KUMO_GRANT", "fs").stdin(Stdio::piped()).spawn();
    let refused = match &extra {
        Err(e) => e.raw_os_error() == Some(11),
        Ok(_) => false,
    };
    let detail = format!("{:?}", extra.as_ref().map(|_| "started").map_err(|e| e.raw_os_error()));
    if let Ok(mut child) = extra {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(b"go\n");
        }
        let _ = child.wait();
    }
    check(refused, "the 65th session is refused at spawn with EAGAIN", detail);

    // 3. Release the tree: every grandchild writes and reads its own file.
    for child in children.iter_mut().flatten() {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(b"go\n");
        }
    }
    let codes: Vec<_> = children
        .into_iter()
        .map(|c| c.and_then(|mut c| c.wait()).map(|s| s.code()).ok().flatten())
        .collect();
    let mut files = 0;
    for k in 0..P2D_CHILDREN {
        for j in 0..P2D_LEAVES {
            let name = format!("L{}{}", k, j);
            let path = format!("{}/{}.TXT", P2D_DIR, name);
            if std::fs::read(&path).map(|b| b == name.as_bytes()).unwrap_or(false) {
                files += 1;
            }
            let _ = std::fs::remove_file(&path);
        }
    }
    check(codes.iter().all(|c| *c == Some(0)) && files == P2D_CHILDREN * P2D_LEAVES,
          "56 grandchildren each wrote and read their own file", format!("codes {:?} files {}", codes, files));

    // 4. Their sessions closed with them: a new granted child gets one again.
    let again = Command::new("/SMOKE.ELF").args(["fillleaf", "AGAIN"]).env("KUMO_GRANT", "fs").stdin(Stdio::piped()).spawn();
    let again_ok = match again {
        Ok(mut child) => {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(b"go\n");
            }
            child.wait().map(|s| s.code() == Some(0)).unwrap_or(false)
        }
        Err(_) => false,
    };
    let _ = std::fs::remove_file(format!("{}/AGAIN.TXT", P2D_DIR));
    check(again_ok, "sessions come back when their processes exit", String::new());
    check(std::fs::remove_dir(P2D_DIR).is_ok(), "files removed", String::new());
    if ok {
        p2dlog!("{} green", label);
    } else {
        p2dlog!("{} FAILED", label);
    }
}

/// PROPOSAL/027 P2b: the child filesystem grant tree. Every record is one `-> OK` line, or the
/// failure spelled out; the green line comes only when all of them passed. — TEAL
#[inline(never)]
fn p2b_grants() {
    use std::process::Command;
    let label = "P2b child grants";
    p2blog!("{} begin", label);
    let mut ok = true;
    let mut check = |good: bool, what: &str, detail: String| {
        if good {
            p2blog!("{} -> OK", what);
        } else {
            p2blog!("{} FAIL {}", what, detail);
            ok = false;
        }
    };
    let run = |args: &[&str], grant: Option<&str>| {
        let mut command = Command::new("/SMOKE.ELF");
        command.arg("grantchild").args(args);
        if let Some(grant) = grant {
            command.env("KUMO_GRANT", grant);
        }
        command.status().map(|s| s.code())
    };
    let setup = std::fs::create_dir(P2B_DIR).is_ok() && std::fs::write(format!("{}/ROOT.TXT", P2B_DIR), b"root").is_ok();
    check(setup, "setup /P2B", String::new());

    // 1. KUMO_GRANT=fs at the root of a tree reaches the grandchild without anyone re-asking.
    let status = run(&["rw", "A", "2"], Some("fs"));
    let a = std::fs::read(format!("{}/A.TXT", P2B_DIR)).unwrap_or_default();
    let a1 = std::fs::read(format!("{}/A1.TXT", P2B_DIR)).unwrap_or_default();
    check(matches!(status, Ok(Some(0))) && a == b"A" && a1 == b"A1",
          "read-write tree: child and grandchild wrote their files, marker inherited",
          format!("status {:?} A {:?} A1 {:?}", status, a, a1));

    // 2. KUMO_GRANT=fs-ro: reads, cannot write, and cannot widen for its own child.
    let status = run(&["ro", "R"], Some("fs-ro"));
    let leaked = std::fs::metadata(format!("{}/R.TXT", P2B_DIR)).is_ok();
    check(matches!(status, Ok(Some(0))) && !leaked,
          "read-only grant: reads, write refused EACCES, its child gets nothing",
          format!("status {:?} leaked {}", status, leaked));

    // 3. No marker: no filesystem at all (SH4's rule).
    let status = run(&["none", "N"], None);
    check(matches!(status, Ok(Some(0))), "no marker: the child cannot open anything", format!("status {:?}", status));

    // 4. Three granted children and this process do file I/O at the same time. Each child has
    //    its own session, so nobody reads anyone else's reply.
    let mut children: Vec<_> = (0..3)
        .map(|k| {
            Command::new("/SMOKE.ELF")
                .args(["grantchild", "busy", &k.to_string()])
                .env("KUMO_GRANT", "fs")
                .stdin(std::process::Stdio::piped())
                .spawn()
        })
        .collect();
    for child in children.iter_mut().flatten() {
        use std::io::Write as _;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(b"go\n");
        }
    }
    let mine = p2b_busy(&format!("{}/ROOT2.TXT", P2B_DIR), b'z', 333);
    let codes: Vec<_> = children
        .into_iter()
        .map(|child| child.and_then(|mut c| c.wait()).map(|s| s.code()).ok().flatten())
        .collect();
    check(mine && codes.iter().all(|c| *c == Some(0)),
          "3 granted children and the parent do I/O concurrently, no crossed replies",
          format!("parent {} children {:?}", mine, codes));

    let mut clean = true;
    for name in ["ROOT", "ROOT2", "A", "A1", "B0", "B1", "B2"] {
        clean &= std::fs::remove_file(format!("{}/{}.TXT", P2B_DIR, name)).is_ok();
    }
    clean &= std::fs::remove_dir(P2B_DIR).is_ok();
    check(clean, "files removed", String::new());
    if ok {
        p2blog!("{} green", label);
    } else {
        p2blog!("{} FAILED", label);
    }
}

#[inline(never)]
fn spawn_parent() {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    match Command::new("/SMOKE.ELF")
        .arg("spawnchild")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(mut child) => {
            let fed = child
                .stdin
                .take()
                .map(|mut stdin| stdin.write_all(b"ping from parent\n").is_ok())
                .unwrap_or(false);
            match child.wait_with_output() {
                Ok(output) => {
                    if fed && output.stdout == b"child says hi: PING FROM PARENT\n" {
                        sh3log!("spawn output -> OK");
                    } else {
                        sh3log!(
                            "spawn output FAIL fed={} {:?}",
                            fed,
                            String::from_utf8_lossy(&output.stdout)
                        );
                    }
                    if output.stderr == b"child stderr\n" {
                        sh3log!("spawn stderr -> OK");
                    } else {
                        sh3log!(
                            "spawn stderr FAIL {:?}",
                            String::from_utf8_lossy(&output.stderr)
                        );
                    }
                    if output.status.code() == Some(7) {
                        sh3log!("spawn status -> OK");
                    } else {
                        sh3log!("spawn status FAIL {:?}", output.status);
                    }
                }
                Err(e) => sh3log!("spawn output FAIL wait {:?} {:?}", e.kind(), e.raw_os_error()),
            }
        }
        Err(e) => sh3log!("spawn output FAIL spawn {:?} {:?}", e.kind(), e.raw_os_error()),
    }

    match Command::new("/SMOKE.ELF")
        .arg("spawnspin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
    {
        Ok(mut child) => {
            let killed = child.kill().is_ok();
            match child.wait() {
                // SH6-b: Child::kill is SIGKILL, now reported as WTERMSIG 9 (it was exit 137).
                Ok(status)
                    if killed && {
                        use std::os::unix::process::ExitStatusExt;
                        status.signal() == Some(9)
                    } =>
                {
                    sh3log!("spawn kill -> OK");
                }
                Ok(status) => sh3log!("spawn kill FAIL killed={} {:?}", killed, status),
                Err(e) => sh3log!("spawn kill FAIL wait {:?}", e.kind()),
            }
        }
        Err(e) => sh3log!("spawn kill FAIL spawn {:?} {:?}", e.kind(), e.raw_os_error()),
    }

    match Command::new("/SMOKE.ELF")
        .arg("spawnnogrant")
        .stdin(Stdio::piped())
        .output()
    {
        Ok(output)
            if output.stdout == b"nogrant: open refused\n" && output.status.code() == Some(0) =>
        {
            sh3log!("spawn nogrant -> OK");
        }
        Ok(output) => sh3log!(
            "spawn nogrant FAIL {:?} {:?}",
            String::from_utf8_lossy(&output.stdout),
            output.status
        ),
        Err(e) => sh3log!("spawn nogrant FAIL {:?} {:?}", e.kind(), e.raw_os_error()),
    }
}

/// SH6: the C signal ABI as kumo.patch lays it out — `struct sigaction` in the linux-musl
/// layout the Rust libc crate uses (handler, 128-byte mask, int flags at 136, restorer),
/// and `stack_t` (base, int flags, size).
mod sh6 {
    #[repr(C)]
    pub struct SigAction {
        pub handler: usize,
        pub mask: [u64; 16],
        pub flags: i32,
        pub restorer: usize,
    }

    #[repr(C)]
    pub struct StackT {
        pub sp: usize,
        pub flags: i32,
        pub size: usize,
    }

    pub const SIG_DFL: usize = 0;
    pub const SIG_IGN: usize = 1;
    pub const SIGKILL: i32 = 9;
    pub const SIGUSR1: i32 = 10;
    pub const SIGSEGV: i32 = 11;
    pub const SIGUSR2: i32 = 12;
    pub const SIGPIPE: i32 = 13;
    pub const SA_SIGINFO: i32 = 4;
    pub const SA_ONSTACK: i32 = 0x0800_0000;
    pub const SA_NODEFER: i32 = 0x4000_0000;
    pub const SA_RESETHAND: i32 = 0x8000_0000_u32 as i32;
    pub const SIG_BLOCK: i32 = 0;
    pub const SIG_SETMASK: i32 = 2;
    pub const EPIPE: i32 = 32;
    pub const ENOMEM: i32 = 12;

    unsafe extern "C" {
        pub fn sigaction(sig: i32, act: *const SigAction, old: *mut SigAction) -> i32;
        pub fn sigaltstack(ss: *const StackT, old: *mut StackT) -> i32;
        pub fn sigprocmask(how: i32, set: *const u64, old: *mut u64) -> i32;
        pub fn sigpending(set: *mut u64) -> i32;
        pub fn raise(sig: i32) -> i32;
        pub fn signal(sig: i32, handler: usize) -> usize;
        pub fn pipe(fds: *mut i32) -> i32;
        pub fn write(fd: i32, buf: *const u8, len: usize) -> isize;
        pub fn close(fd: i32) -> i32;
    }

    pub fn errno() -> i32 {
        std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
    }

    pub fn query(sig: i32) -> Option<SigAction> {
        let mut old: SigAction = unsafe { core::mem::zeroed() };
        (unsafe { sigaction(sig, core::ptr::null(), &mut old) } == 0).then_some(old)
    }

    pub fn install(sig: i32, handler: usize, flags: i32) -> bool {
        let act = SigAction {
            handler,
            mask: [0; 16],
            flags,
            restorer: 0,
        };
        unsafe { sigaction(sig, &act, core::ptr::null_mut()) == 0 }
    }

    /// A no-allocation line writer for handler context.
    pub struct Line {
        pub buf: [u8; 192],
        pub len: usize,
    }

    impl core::fmt::Write for Line {
        fn write_str(&mut self, text: &str) -> core::fmt::Result {
            let take = text.len().min(self.buf.len() - self.len);
            self.buf[self.len..self.len + take].copy_from_slice(&text.as_bytes()[..take]);
            self.len += take;
            Ok(())
        }
    }
}

static SH6_USR1_HITS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

extern "C" fn sh6_on_usr1(sig: i32) {
    if sig == sh6::SIGUSR1 {
        SH6_USR1_HITS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// SH6-a: the signal state surface and the synchronous-fault path. The parent proves
/// sigaction/raise/sigprocmask/sigaltstack round-trips and std's SIGPIPE-ignore (EPIPE) in
/// process, then spawns two children: one overflows its stack into the guard page under a
/// rustc-style SA_ONSTACK|SA_SIGINFO handler (reported through the handler, then re-raised
/// with SIG_DFL, so the parent sees WTERMSIG 11, not a TOWER), and one writes to a closed
/// pipe with SIGPIPE at SIG_DFL (WTERMSIG 13). — TEAL
fn signals_suite() {
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Command, Stdio};
    use std::sync::atomic::Ordering;

    let mut fails = Vec::new();
    let mut check = |ok: bool, what: &'static str| {
        if !ok {
            fails.push(what);
        }
    };

    // 1. Dispositions: a fresh SIGUSR1 is SIG_DFL; a handler installs, reads back, and runs
    // synchronously under raise(); SIG_IGN swallows; SIGKILL cannot be caught.
    check(sh6::query(sh6::SIGUSR1).is_some_and(|old| old.handler == sh6::SIG_DFL), "dfl");
    check(sh6::install(sh6::SIGUSR1, sh6_on_usr1 as usize, 0), "install");
    check(
        sh6::query(sh6::SIGUSR1).is_some_and(|old| old.handler == sh6_on_usr1 as usize),
        "readback",
    );
    check(unsafe { sh6::raise(sh6::SIGUSR1) } == 0, "raise");
    check(SH6_USR1_HITS.load(Ordering::SeqCst) == 1, "handler ran");
    check(sh6::install(sh6::SIGUSR2, sh6::SIG_IGN, 0), "ignore");
    check(unsafe { sh6::raise(sh6::SIGUSR2) } == 0, "raise ignored");
    check(!sh6::install(sh6::SIGKILL, sh6::SIG_IGN, 0), "sigkill refused");
    // std's own stack-overflow handler, installed at startup through the Rust libc crate's
    // struct: its flags must read back exactly (the kumo.patch musl-layout ABI).
    check(
        sh6::query(sh6::SIGSEGV).is_some_and(|old| {
            old.handler > sh6::SIG_IGN && old.flags == sh6::SA_SIGINFO | sh6::SA_ONSTACK
        }),
        "std segv handler abi",
    );
    // 2. The mask records and reports; nothing is pending.
    let mut old = u64::MAX;
    let usr1 = 1u64 << (sh6::SIGUSR1 - 1);
    check(unsafe { sh6::sigprocmask(sh6::SIG_BLOCK, &usr1, &mut old) } == 0, "block");
    let mut now = 0u64;
    check(
        unsafe { sh6::sigprocmask(sh6::SIG_SETMASK, &old, &mut now) } == 0 && now & usr1 != 0,
        "mask readback",
    );
    let mut pending = u64::MAX;
    check(unsafe { sh6::sigpending(&mut pending) } == 0 && pending == 0, "pending");
    // 3. The alternate stack: std's own (its stack-overflow reporter installs one per
    // thread at startup; 12 KiB on this target), ENOMEM below MINSIGSTKSZ, then ours set
    // and read back.
    let mut query: sh6::StackT = unsafe { core::mem::zeroed() };
    let std_stack = unsafe { sh6::sigaltstack(core::ptr::null(), &mut query) } == 0
        && query.flags == 0
        && query.sp != 0
        && query.size >= 5120;
    if !std_stack {
        sh6log!(
            "altstack std was sp={:#x} flags={} size={:#x}",
            query.sp,
            query.flags,
            query.size
        );
    }
    check(std_stack, "altstack std");
    let area: &'static mut [u8] = Box::leak(vec![0u8; 64 * 1024].into_boxed_slice());
    let small = sh6::StackT {
        sp: area.as_ptr() as usize,
        flags: 0,
        size: 1024,
    };
    check(
        unsafe { sh6::sigaltstack(&small, core::ptr::null_mut()) } == -1
            && sh6::errno() == sh6::ENOMEM,
        "altstack small",
    );
    let full = sh6::StackT {
        sp: area.as_ptr() as usize,
        flags: 0,
        size: area.len(),
    };
    check(unsafe { sh6::sigaltstack(&full, core::ptr::null_mut()) } == 0, "altstack set");
    check(
        unsafe { sh6::sigaltstack(core::ptr::null(), &mut query) } == 0
            && query.sp == full.sp
            && query.size == full.size
            && query.flags == 0,
        "altstack readback",
    );
    if fails.is_empty() {
        sh6log!("state -> OK");
    } else {
        sh6log!("state FAIL {:?}", fails);
    }

    // 4. SIGPIPE: std set it to SIG_IGN at startup, so a write to a pipe whose reader is
    // gone answers EPIPE.
    let ignored = sh6::query(sh6::SIGPIPE).is_some_and(|old| old.handler == sh6::SIG_IGN);
    let mut fds = [0i32; 2];
    let epipe = unsafe { sh6::pipe(fds.as_mut_ptr()) } == 0 && {
        unsafe { sh6::close(fds[0]) };
        let n = unsafe { sh6::write(fds[1], b"x".as_ptr(), 1) };
        let errno = sh6::errno();
        unsafe { sh6::close(fds[1]) };
        n == -1 && errno == sh6::EPIPE
    };
    if ignored && epipe {
        sh6log!("epipe -> OK");
    } else {
        sh6log!("epipe FAIL ignored={} epipe={}", ignored, epipe);
    }

    // 5. The guard-page overflow, through the handler, in a child.
    match Command::new("/SMOKE.ELF")
        .arg("stackoverflow")
        .stdin(Stdio::piped())
        .output()
    {
        Ok(output) => {
            let report = String::from_utf8_lossy(&output.stderr);
            if report.contains("sh6 handler: SIGSEGV")
                && report.contains("guard=yes")
                && report.contains("altstack=yes")
                && report.contains("code=1")
            {
                sh6log!("overflow handler -> OK");
            } else {
                sh6log!("overflow handler FAIL {:?}", report.trim());
            }
            if output.status.signal() == Some(sh6::SIGSEGV) && output.status.code().is_none() {
                sh6log!("overflow signaled -> OK (WTERMSIG 11)");
            } else {
                sh6log!("overflow signaled FAIL {:?}", output.status);
            }
        }
        Err(error) => sh6log!("overflow spawn FAIL {:?}", error),
    }

    // 6. SIGPIPE at SIG_DFL kills the writer.
    match Command::new("/SMOKE.ELF")
        .arg("sigpipedefault")
        .stdin(Stdio::piped())
        .status()
    {
        Ok(status) if status.signal() == Some(sh6::SIGPIPE) => {
            sh6log!("sigpipe default -> OK (WTERMSIG 13)")
        }
        Ok(status) => sh6log!("sigpipe default FAIL {:?}", status),
        Err(error) => sh6log!("sigpipe default spawn FAIL {:?}", error),
    }
}

/// SH6-b: what the `sigchild` modes print from their handlers (on the hidden thread).
extern "C" fn sh6_child_on_term(sig: i32) {
    unsafe { sh6::write(1, b"caught 15\n".as_ptr(), 10) };
    std::process::exit(if sig == 15 { 0 } else { 5 });
}

extern "C" fn sh6_child_on_int(_sig: i32) {
    unsafe { sh6::write(1, b"cleanup\n".as_ptr(), 8) };
    std::process::exit(130);
}

/// SH6-b children. `catch` spins (a busy main thread) with a SIGTERM handler; `default`
/// and `ignore` (SIGINT at SIG_IGN) block on stdin; `tree`/`treecatch` spawn two `default`
/// grandchildren sharing this stdout, `treecatch` catching SIGINT to clean up. Each says
/// "ready" (or "tree ready") once its dispositions are in place. A deadline ends a spinner
/// that was never signalled, so a failed run cannot starve the machine. — TEAL
fn sh6_signal_child(mode: &str) -> ! {
    use std::io::{Read as _, Write as _};

    let mut keep = Vec::new();
    match mode {
        "catch" => {
            sh6::install(15, sh6_child_on_term as usize, 0);
        }
        "ignore" => {
            sh6::install(2, sh6::SIG_IGN, 0);
        }
        "tree" | "treecatch" => {
            if mode == "treecatch" {
                sh6::install(2, sh6_child_on_int as usize, 0);
            }
            for _ in 0..2 {
                match std::process::Command::new("/SMOKE.ELF")
                    .args(["sigchild", "default"])
                    .stdin(std::process::Stdio::piped())
                    .spawn()
                {
                    Ok(child) => keep.push(child),
                    Err(_) => std::process::exit(6),
                }
            }
        }
        _ => {}
    }
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{}", if keep.is_empty() { "ready" } else { "tree ready" });
    let _ = out.flush();
    if mode == "catch" {
        let deadline = Instant::now() + std::time::Duration::from_secs(20);
        while Instant::now() < deadline {
            std::hint::spin_loop();
        }
        std::process::exit(3);
    }
    let mut buf = [0u8; 16];
    let _ = std::io::stdin().read(&mut buf);
    std::process::exit(4);
}

/// SH6-b: asynchronous signals per PROPOSAL/004 between a parent and its spawned
/// children: a caught SIGTERM runs on the child's hidden handler thread while its main
/// thread spins; an uncaught one is the default death (WTERMSIG 15); an ignored SIGINT
/// leaves the child running; SIGKILL is WTERMSIG 9; a group SIGINT (`kill(-pid)`) takes a
/// default-action tree whole, and a catching tree's handler forwards to its children
/// before cleaning up. A tree is gone when the shared stdout reaches EOF. — TEAL
fn sh6_async_suite() {
    use std::io::{BufRead as _, BufReader, Read as _};
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Child, ChildStdout, Command, Stdio};

    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // The tree children spawn again, so they get the filesystem grant (the SH6-b opt-in).
    let spawn = |mode: &str| {
        let mut command = Command::new("/SMOKE.ELF");
        command.args(["sigchild", mode]).stdin(Stdio::piped()).stdout(Stdio::piped());
        if mode.starts_with("tree") {
            command.env("KUMO_GRANT", "fs");
        }
        command.spawn()
    };
    // Read lines until `want` of them arrived; returns them.
    let lines = |reader: &mut BufReader<ChildStdout>, want: usize| {
        let mut seen = Vec::new();
        while seen.len() < want {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => seen.push(line.trim_end().to_string()),
            }
        }
        seen
    };
    let open = |child: &mut Child| BufReader::new(child.stdout.take().unwrap());

    // 1. Caught: the handler runs on the hidden thread while main spins.
    match spawn("catch") {
        Ok(mut child) => {
            let mut out = open(&mut child);
            let ready = lines(&mut out, 1);
            let sent = unsafe { kill(child.id() as i32, 15) } == 0;
            let mut rest = String::new();
            let _ = out.read_to_string(&mut rest);
            match child.wait() {
                Ok(status) if ready == ["ready"] && sent && status.code() == Some(0)
                    && rest.contains("caught 15") =>
                {
                    sh6log!("async catch -> OK (handler ran while main spun)")
                }
                other => sh6log!("async catch FAIL ready={:?} sent={} {:?} {:?}", ready, sent, rest, other),
            }
        }
        Err(e) => sh6log!("async catch FAIL spawn {:?}", e.kind()),
    }

    // 2. Default: the sender applies it — WTERMSIG 15.
    match spawn("default") {
        Ok(mut child) => {
            let mut out = open(&mut child);
            let ready = lines(&mut out, 1);
            let sent = unsafe { kill(child.id() as i32, 15) } == 0;
            match child.wait() {
                Ok(status) if ready == ["ready"] && sent && status.signal() == Some(15) => {
                    sh6log!("async default -> OK (WTERMSIG 15)")
                }
                other => sh6log!("async default FAIL ready={:?} sent={} {:?}", ready, sent, other),
            }
        }
        Err(e) => sh6log!("async default FAIL spawn {:?}", e.kind()),
    }

    // 3. Ignored: SIGINT changes nothing; SIGTERM still ends it.
    match spawn("ignore") {
        Ok(mut child) => {
            let mut out = open(&mut child);
            let ready = lines(&mut out, 1);
            let sent = unsafe { kill(child.id() as i32, 2) } == 0;
            let settle = Instant::now() + std::time::Duration::from_millis(300);
            while Instant::now() < settle {
                std::hint::spin_loop();
            }
            let alive = matches!(child.try_wait(), Ok(None));
            let _ = unsafe { kill(child.id() as i32, 15) };
            match child.wait() {
                Ok(status) if ready == ["ready"] && sent && alive && status.signal() == Some(15) => {
                    sh6log!("async ignore -> OK")
                }
                other => sh6log!("async ignore FAIL alive={} {:?}", alive, other),
            }
        }
        Err(e) => sh6log!("async ignore FAIL spawn {:?}", e.kind()),
    }

    // 4. SIGKILL through std's Child::kill.
    match spawn("default") {
        Ok(mut child) => {
            let mut out = open(&mut child);
            let ready = lines(&mut out, 1);
            let killed = child.kill().is_ok();
            match child.wait() {
                Ok(status) if ready == ["ready"] && killed && status.signal() == Some(9) => {
                    sh6log!("async sigkill -> OK (WTERMSIG 9)")
                }
                other => sh6log!("async sigkill FAIL {:?}", other),
            }
        }
        Err(e) => sh6log!("async sigkill FAIL spawn {:?}", e.kind()),
    }

    // 5/6. Group SIGINT to a spawn tree: three writers share the pipe, so EOF means all
    // three are gone.
    for (mode, label) in [("tree", "tree default"), ("treecatch", "tree catch")] {
        match spawn(mode) {
            Ok(mut child) => {
                let mut out = open(&mut child);
                let mut ready = lines(&mut out, 3);
                ready.sort();
                let sent = unsafe { kill(-(child.id() as i32), 2) } == 0;
                let mut rest = String::new();
                let eof = out.read_to_string(&mut rest).is_ok();
                let status = child.wait();
                let ok = ready == ["ready", "ready", "tree ready"]
                    && sent
                    && eof
                    && match (mode, &status) {
                        ("tree", Ok(status)) => status.signal() == Some(2),
                        (_, Ok(status)) => status.code() == Some(130) && rest.contains("cleanup"),
                        _ => false,
                    };
                if ok {
                    sh6log!("async {} -> OK (3 processes, EOF)", label);
                } else {
                    sh6log!("async {} FAIL ready={:?} sent={} rest={:?} {:?}", label, ready, sent, rest, status);
                }
            }
            Err(e) => sh6log!("async {} FAIL spawn {:?}", label, e.kind()),
        }
    }
}

static SH6_DEEPEST: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(usize::MAX);
static SH6_ALT: [std::sync::atomic::AtomicUsize; 2] = [
    std::sync::atomic::AtomicUsize::new(0),
    std::sync::atomic::AtomicUsize::new(0),
];

/// rustc's shape (rustc_driver's signal handler): report on the alternate stack, restore
/// the default, and re-raise so the process ends as killed by the signal. Allocation-free.
extern "C" fn sh6_on_segv(sig: i32, info: *mut u8, _context: *mut u8) {
    use core::fmt::Write as _;
    use std::sync::atomic::Ordering;

    let (addr, code) = unsafe {
        (
            core::ptr::read(info.add(16).cast::<usize>()),
            core::ptr::read(info.add(8).cast::<i32>()),
        )
    };
    let marker = 0u8;
    let here = core::ptr::addr_of!(marker) as usize;
    let alt = here >= SH6_ALT[0].load(Ordering::SeqCst) && here < SH6_ALT[1].load(Ordering::SeqCst);
    let deepest = SH6_DEEPEST.load(Ordering::SeqCst);
    let guard = addr < deepest && deepest - addr <= 8192;
    let mut line = sh6::Line {
        buf: [0; 192],
        len: 0,
    };
    let _ = write!(
        line,
        "sh6 handler: SIGSEGV code={} guard={} altstack={} addr={:#x} deepest={:#x}\n",
        code,
        if guard { "yes" } else { "no" },
        if alt { "yes" } else { "no" },
        addr,
        deepest
    );
    unsafe { sh6::write(2, line.buf.as_ptr(), line.len) };
    let _ = kumo_rt::log_write(kumo_abi::sys::log_level::NOTICE, &line.buf[..line.len]);
    unsafe {
        sh6::signal(sig, sh6::SIG_DFL);
        sh6::raise(sig);
    }
}

#[inline(never)]
fn sh6_recurse(depth: u64) -> u64 {
    let mut pad = [0u8; 512];
    std::hint::black_box(&mut pad);
    SH6_DEEPEST.fetch_min(pad.as_ptr() as usize, std::sync::atomic::Ordering::SeqCst);
    pad[0] = depth as u8;
    sh6_recurse(depth + 1).wrapping_add(std::hint::black_box(pad[1]) as u64)
}

fn sh6_stack_overflow_child() -> ! {
    use std::sync::atomic::Ordering;

    let area: &'static mut [u8] = Box::leak(vec![0u8; 64 * 1024].into_boxed_slice());
    SH6_ALT[0].store(area.as_ptr() as usize, Ordering::SeqCst);
    SH6_ALT[1].store(area.as_ptr() as usize + area.len(), Ordering::SeqCst);
    let stack = sh6::StackT {
        sp: area.as_ptr() as usize,
        flags: 0,
        size: area.len(),
    };
    let installed = unsafe { sh6::sigaltstack(&stack, core::ptr::null_mut()) } == 0
        && sh6::install(
            sh6::SIGSEGV,
            sh6_on_segv as usize,
            sh6::SA_SIGINFO | sh6::SA_ONSTACK | sh6::SA_NODEFER | sh6::SA_RESETHAND,
        );
    if !installed {
        eprintln!("sh6 child: handler install failed");
        std::process::exit(2);
    }
    let _ = std::hint::black_box(sh6_recurse(0));
    std::process::exit(3);
}

fn sh6_sigpipe_default_child() -> ! {
    let mut fds = [0i32; 2];
    unsafe {
        sh6::signal(sh6::SIGPIPE, sh6::SIG_DFL);
        if sh6::pipe(fds.as_mut_ptr()) != 0 {
            std::process::exit(2);
        }
        sh6::close(fds[0]);
        sh6::write(fds[1], b"x".as_ptr(), 1);
    }
    std::process::exit(3);
}

/// Spin (no sleep primitive exists yet) until this process's live thread count drops to
/// `want`: a joined thread has posted its result but may not have reached `ThreadExit` yet;
/// timer preemption runs it. Returns the final (threads, mappings).
fn settle_threads(want: u64) -> (u64, u64) {
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let (_, threads, mappings) = kumo_rt::thread_self();
        if threads <= want || Instant::now() > deadline {
            return (threads, mappings);
        }
        // j881: let the exiting thread (and everyone else) run instead of spinning.
        std::thread::yield_now();
    }
}

/// SH5-a: std::thread over relibc's pthread runtime (rlct_clone -> ThreadSpawn). Proves
/// mutex/condvar handoffs between N threads, per-thread TLS, distinct OS thread ids, join,
/// a flat thread and mapping census across repeated create/join cycles (the stack and the
/// TLS/TCB mapping of every exited thread are released), and exit() from a non-main thread
/// ending the whole process. — TEAL
fn threads_suite() {
    use std::cell::Cell;
    use std::sync::{Arc, Barrier, Condvar, Mutex};

    const N: usize = 4;
    const ROUNDS: usize = 25;

    thread_local! {
        static SLOT: Cell<usize> = const { Cell::new(usize::MAX) };
    }

    // 1. Live census: N workers and main meet at a barrier; main counts N + 1 threads.
    let (main_tid, base_threads, _) = kumo_rt::thread_self();
    let gate = Arc::new(Barrier::new(N + 1));
    let release = Arc::new(Barrier::new(N + 1));
    let mut handles = Vec::new();
    for id in 0..N {
        let (gate, release) = (gate.clone(), release.clone());
        handles.push(std::thread::spawn(move || {
            SLOT.with(|slot| slot.set(id));
            gate.wait();
            release.wait();
            let tid = kumo_rt::thread_self().0;
            (SLOT.with(|slot| slot.get()), tid)
        }));
    }
    gate.wait();
    let (_, live, _) = kumo_rt::thread_self();
    release.wait();
    let mut tids = Vec::new();
    let mut tls_ok = true;
    for (id, handle) in handles.into_iter().enumerate() {
        match handle.join() {
            Ok((slot, tid)) => {
                tls_ok &= slot == id;
                tids.push(tid);
            }
            Err(_) => tls_ok = false,
        }
    }
    tids.push(main_tid);
    tids.sort_unstable();
    tids.dedup();
    if base_threads == 1 && live == (N as u64) + 1 {
        sh5log!("live -> OK ({} threads)", live);
    } else {
        sh5log!("live FAIL base={} live={}", base_threads, live);
    }
    if tls_ok && SLOT.with(|slot| slot.get()) == usize::MAX {
        sh5log!("tls -> OK");
    } else {
        sh5log!("tls FAIL");
    }
    if tids.len() == N + 1 && !tids.contains(&0) {
        sh5log!("tids -> OK");
    } else {
        sh5log!("tids FAIL {:?}", tids);
    }

    // 2. Handoffs: a token passes 0 -> 1 -> ... -> N-1 -> 0 under one mutex and condvar,
    // ROUNDS times around the ring; the log must be the exact round-robin order.
    let ring = Arc::new((Mutex::new((0usize, Vec::with_capacity(N * ROUNDS))), Condvar::new()));
    let ring_started = Instant::now();
    let mut workers = Vec::new();
    for id in 0..N {
        let ring = ring.clone();
        workers.push(std::thread::spawn(move || {
            let (lock, turn) = &*ring;
            for _ in 0..ROUNDS {
                let mut state = lock.lock().unwrap();
                while state.0 != id {
                    state = turn.wait(state).unwrap();
                }
                state.1.push(id);
                state.0 = (id + 1) % N;
                turn.notify_all();
            }
        }));
    }
    let joined = workers.into_iter().all(|worker| worker.join().is_ok());
    let order = &ring.0.lock().unwrap().1;
    let exact = order.len() == N * ROUNDS && order.iter().enumerate().all(|(i, id)| *id == i % N);
    let ring_ms = ring_started.elapsed().as_millis();
    if joined && exact {
        sh5log!("handoff -> OK ({} handoffs, {} ms)", order.len(), ring_ms);
    } else {
        sh5log!("handoff FAIL joined={} len={}", joined, order.len());
    }
    let (after, _) = settle_threads(1);
    if after == 1 {
        sh5log!("join -> OK");
    } else {
        sh5log!("join FAIL threads={}", after);
    }

    // j879: the condvar wake latency, measured — two threads ping-pong a token 200 times;
    // each round trip is two wakes. Reported as min/median/max microseconds per round trip.
    {
        let pair = Arc::new((Mutex::new(0u32), Condvar::new()));
        let other = pair.clone();
        const TRIPS: u32 = 200;
        let ponger = std::thread::spawn(move || {
            let (lock, turn) = &*other;
            for _ in 0..TRIPS {
                let mut ball = lock.lock().unwrap();
                while *ball % 2 == 0 {
                    ball = turn.wait(ball).unwrap();
                }
                *ball += 1;
                turn.notify_one();
            }
        });
        let (lock, turn) = &*pair;
        let mut trips = Vec::with_capacity(TRIPS as usize);
        for _ in 0..TRIPS {
            let start = Instant::now();
            let mut ball = lock.lock().unwrap();
            *ball += 1;
            turn.notify_one();
            let mine = *ball + 1;
            while *ball != mine {
                ball = turn.wait(ball).unwrap();
            }
            drop(ball);
            trips.push(start.elapsed().as_micros() as u64);
        }
        let _ = ponger.join();
        trips.sort_unstable();
        sh5log!(
            "pingpong {} trips us min={} median={} max={} total_ms={}",
            TRIPS,
            trips[0],
            trips[trips.len() / 2],
            trips[trips.len() - 1],
            trips.iter().sum::<u64>() / 1000
        );
    }

    // 3. Census: warm up, then 64 create/join cycles. Each exited thread's stack and its
    // TLS/TCB mapping must be gone: same live thread count, same mapping count.
    let cycle = |round: usize| {
        let worker = std::thread::spawn(move || {
            SLOT.with(|slot| slot.set(round));
            SLOT.with(|slot| slot.get()) == round
        });
        worker.join().unwrap_or(false)
    };
    let mut cycles_ok = (0..4).all(cycle);
    let (t0, m0) = settle_threads(1);
    cycles_ok &= (0..64).all(cycle);
    let (t1, m1) = settle_threads(1);
    if cycles_ok && t0 == 1 && t1 == 1 && m0 == m1 {
        sh5log!("cycles flat -> OK (64 cycles, threads {}, mappings {})", t1, m1);
    } else {
        sh5log!("cycles FAIL ok={} threads {}->{} mappings {}->{}", cycles_ok, t0, t1, m0, m1);
    }

    // 4. exit() from a non-main thread is a group exit: the child's main thread is parked
    // in join and still the process ends with the worker's status.
    match std::process::Command::new("/SMOKE.ELF")
        .arg("threadexit")
        .stdin(std::process::Stdio::piped())
        .status()
    {
        Ok(status) if status.code() == Some(5) => sh5log!("group exit -> OK"),
        Ok(status) => sh5log!("group exit FAIL {:?}", status),
        Err(e) => sh5log!("group exit FAIL spawn {:?} {:?}", e.kind(), e.raw_os_error()),
    }
}

/// SH3-d: the std::fs metadata proof. Every call below lands on a Pal method the KUMO
/// overlay grew in SH3-d2 (mkdirat, fstatat, renameat2, unlinkat); this process's
/// launcher-spawned fatfs server answers them over the image that holds this binary.
/// 8.3 names only, matching the FAT driver's recorded scope. — TIMBERDOODLE
#[inline(never)]
fn sh3_probe() {
    use std::fs;
    use std::io::ErrorKind;
    macro_rules! check {
        ($cond:expr, $msg:literal) => {
            if $cond {
                sh3log!("{} -> OK", $msg);
            } else {
                sh3log!("{} -> FAIL", $msg);
            }
        };
    }

    let dir = "/SH3DIR";
    let a = "/SH3DIR/A.TXT";
    let b = "/SH3DIR/B.TXT";
    check!(fs::create_dir(dir).is_ok(), "mkdir");
    check!(
        fs::metadata("/").map(|m| m.is_dir()).unwrap_or(false),
        "root stat"
    );
    check!(
        fs::metadata(dir).map(|m| m.is_dir()).unwrap_or(false),
        "stat dir"
    );
    check!(fs::write(a, b"kumo").is_ok(), "file write");
    check!(
        fs::metadata(a)
            .map(|m| m.len() == 4 && m.is_file())
            .unwrap_or(false),
        "file stat"
    );
    check!(fs::rename(a, b).is_ok(), "rename");
    check!(
        fs::read_to_string(b).map(|t| t == "kumo").unwrap_or(false),
        "read back"
    );
    // SH3-d2b: advisory locks. A lock belongs to the open handle (J988_r55_001), on the
    // mount-scoped servers as on the per-launch one, so contention is observable in
    // one process. The blocking form runs only uncontended: the ABI has no sleep
    // primitive to park a contending caller (recorded deviation).
    let h1 = fs::File::open(b);
    let h2 = fs::File::open(b);
    match (&h1, &h2) {
        (Ok(h1), Ok(h2)) => {
            check!(h1.try_lock().is_ok(), "lock ex");
            check!(
                matches!(h2.try_lock(), Err(fs::TryLockError::WouldBlock)),
                "lock conflict ex"
            );
            check!(
                matches!(h2.try_lock_shared(), Err(fs::TryLockError::WouldBlock)),
                "lock conflict sh"
            );
            check!(h1.unlock().is_ok(), "unlock");
            check!(h2.try_lock_shared().is_ok(), "lock sh");
            check!(
                matches!(h1.try_lock(), Err(fs::TryLockError::WouldBlock)),
                "lock ex vs sh"
            );
            check!(h2.unlock().is_ok(), "shared unlock");
            check!(h1.lock().is_ok() && h1.unlock().is_ok(), "blocking lock free");
            // The fcntl record-lock surface through lockf(3): F_TLOCK/F_ULOCK route to
            // F_SETLK, F_TEST to F_GETLK's whole-file approximation.
            use std::os::unix::io::AsRawFd;
            unsafe extern "C" {
                fn lockf(fd: i32, function: i32, size: i64) -> i32;
            }
            let fd = h1.as_raw_fd();
            check!(unsafe { lockf(fd, 2, 0) } == 0, "fcntl setlk");
            check!(unsafe { lockf(fd, 0, 0) } == 0, "fcntl unlock");
            check!(unsafe { lockf(fd, 3, 0) } == 0, "fcntl getlk");
            // J988_r55_001: the process owns a record lock, so its second open never conflicts.
            let fd2 = h2.as_raw_fd();
            check!(
                unsafe { lockf(fd, 2, 0) == 0 && lockf(fd2, 2, 0) == 0 && lockf(fd2, 0, 0) == 0 },
                "fcntl own process"
            );
        }
        _ => sh3log!("lock handles -> FAIL"),
    }

    // SH3-d2c: directory iteration through std::fs::read_dir (opendir -> getdents ->
    // OP_READ_DIR pages). The subdirectory makes the listing mixed-type, and the root
    // listing exercises paging across the image's own entries.
    check!(fs::create_dir("/SH3DIR/SUB").is_ok(), "mkdir sub");
    match fs::read_dir(dir) {
        Ok(entries) => {
            let mut file_ok = false;
            let mut sub_ok = false;
            let mut count = 0usize;
            for entry in entries.flatten() {
                count += 1;
                let name = entry.file_name();
                let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                if name == "B.TXT" && !is_dir {
                    file_ok = true;
                }
                if name == "SUB" && is_dir {
                    sub_ok = true;
                }
            }
            check!(count == 2 && file_ok && sub_ok, "read dir");
        }
        Err(_) => sh3log!("read dir -> FAIL"),
    }
    match fs::read_dir("/") {
        Ok(entries) => {
            let mut have_dir = false;
            let mut have_efi = false;
            for entry in entries.flatten() {
                let name = entry.file_name();
                let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                if name == "SH3DIR" && is_dir {
                    have_dir = true;
                }
                if name == "EFI" && is_dir {
                    have_efi = true;
                }
            }
            check!(have_dir && have_efi, "read dir root");
        }
        Err(_) => sh3log!("read dir root -> FAIL"),
    }
    match fs::read_dir("/SH3DIR/SUB") {
        Ok(entries) => check!(entries.flatten().next().is_none(), "read dir empty"),
        Err(_) => sh3log!("read dir empty -> FAIL"),
    }
    check!(fs::remove_dir("/SH3DIR/SUB").is_ok(), "rmdir sub");

    // SH3-d2d: the rest of std::fs — seek and at-io over the positional wire, O_APPEND,
    // set_len, try_clone, the directory-tree helpers, and copy (whose set_permissions
    // chain rides the fd-chmod no-op).
    {
        use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
        use std::os::unix::fs::{FileExt, PermissionsExt};

        let c = "/SH3DIR/C.TXT";
        let e = "/SH3DIR/E.TXT";
        check!(fs::write(c, b"abcdef").is_ok(), "d2d write");
        match fs::OpenOptions::new().read(true).write(true).open(c) {
            Ok(mut f) => {
                check!(
                    f.seek(SeekFrom::Start(1)).map(|p| p == 1).unwrap_or(false),
                    "seek"
                );
                let mut two = [0u8; 2];
                check!(f.read_exact(&mut two).is_ok() && &two == b"bc", "seek read");
                check!(
                    f.seek(SeekFrom::End(0)).map(|p| p == 6).unwrap_or(false),
                    "seek end"
                );
                let mut at = [0u8; 2];
                check!(
                    f.read_at(&mut at, 4).map(|n| n == 2).unwrap_or(false) && &at == b"ef",
                    "at read"
                );
                check!(
                    f.write_at(b"XY", 0).map(|n| n == 2).unwrap_or(false),
                    "at write"
                );
            }
            Err(_) => sh3log!("seek -> FAIL"),
        }
        check!(
            fs::read(c).map(|d| d == b"XYcdef").unwrap_or(false),
            "at write readback"
        );
        match fs::OpenOptions::new().append(true).open(c) {
            Ok(mut f) => check!(f.write_all(b"!").is_ok(), "append"),
            Err(_) => sh3log!("append -> FAIL"),
        }
        check!(
            fs::read(c).map(|d| d == b"XYcdef!").unwrap_or(false),
            "append readback"
        );
        match fs::OpenOptions::new().write(true).open(c) {
            Ok(f) => {
                check!(f.set_len(3).is_ok(), "set len");
                check!(
                    f.metadata().map(|m| m.len() == 3).unwrap_or(false),
                    "set len stat"
                );
                check!(
                    f.set_permissions(fs::Permissions::from_mode(0o600))
                        .is_ok(),
                    "fchmod fd"
                );
            }
            Err(e) => sh3log!("set len -> FAIL ({:?} {:?})", e.kind(), e.raw_os_error()),
        }
        match (fs::File::open(c), fs::File::open(c)) {
            (Ok(f1), Ok(mut f2)) => match f1.try_clone() {
                Ok(mut c1) => {
                    let mut a = [0u8; 1];
                    let mut b1 = [0u8; 1];
                    let ok = c1.read_exact(&mut a).is_ok()
                        && a == *b"X"
                        && f2.read_exact(&mut b1).is_ok()
                        && b1 == *b"X";
                    check!(ok, "clone");
                }
                Err(e) => sh3log!("clone -> FAIL ({:?} {:?})", e.kind(), e.raw_os_error()),
            },
            _ => sh3log!("clone -> FAIL (open)"),
        }
        check!(fs::create_dir_all("/SH3DIR/D1/D2").is_ok(), "mkdir all");
        check!(
            fs::metadata("/SH3DIR/D1/D2").map(|m| m.is_dir()).unwrap_or(false),
            "mkdir all stat"
        );
        sh3log!("d2d copy begins");
        check!(fs::copy(c, e).map(|n| n == 3).unwrap_or(false), "copy");
        check!(fs::read(e).map(|d| d == b"XYc").unwrap_or(false), "copy readback");
        sh3log!("d2d remove all begins");
        match fs::remove_dir_all("/SH3DIR/D1") {
            Ok(()) => sh3log!("remove all -> OK"),
            Err(e) => sh3log!("remove all -> FAIL ({:?} {:?})", e.kind(), e.raw_os_error()),
        }
        check!(
            fs::metadata("/SH3DIR/D1").map(|_| false).unwrap_or(true),
            "remove all gone"
        );
        check!(fs::remove_file(c).is_ok(), "d2d cleanup c");
        check!(fs::remove_file(e).is_ok(), "d2d cleanup e");
    }
    check!(
        fs::metadata(a)
            .map(|_| false)
            .unwrap_or_else(|e| e.kind() == ErrorKind::NotFound),
        "old name gone"
    );
    check!(fs::remove_file(b).is_ok(), "unlink");
    check!(fs::remove_dir(dir).is_ok(), "rmdir");
    check!(
        fs::metadata(dir)
            .map(|_| false)
            .unwrap_or_else(|e| e.kind() == ErrorKind::NotFound),
        "stat removed dir"
    );
}

fn gate_ib() {
    let start = Instant::now();
    print!("std: gate I-b -> ");
    let text = std::fs::read_to_string("/HELLO.TXT").unwrap_or_default();
    let mut words: HashMap<String, u32> = HashMap::new();
    for word in text.split_whitespace() {
        *words.entry(word.to_string()).or_insert(0) += 1;
    }
    let args: Vec<String> = std::env::args().collect();
    println!(
        "fs={}B words={} args={} elapsed={:?}",
        text.len(),
        words.len(),
        args.len(),
        start.elapsed()
    );
    std::io::stdout().flush().ok();
    klog("std: gate I-b fs+io+collections+time -> OK\n");
}


/// MP0's ring record, one formatted entry under "std: mp0".
fn mp0_line(args: core::fmt::Arguments<'_>) {
    let text = format!("std: mp0 {}\n", args);
    let bytes = text.as_bytes();
    let _ = kumo_rt::log_write(
        kumo_abi::sys::log_level::NOTICE,
        &bytes[..bytes.len().min(240)],
    );
}

macro_rules! mp0log {
    ($($arg:tt)*) => { mp0_line(format_args!($($arg)*)) };
}

/// MP0's response-time bounds. Generous on purpose: the gate records the measured maxima,
/// and a bound exists to catch a stuck wait, not to grade speed. A 20 Hz tick means sleeps
/// overshoot by up to ~50 ms by design.
mod mp0b {
    use std::time::Duration;
    pub const SPAWN: Duration = Duration::from_secs(5);
    pub const KILL: Duration = Duration::from_secs(5);
    pub const RING: Duration = Duration::from_secs(5);
    pub const FS: Duration = Duration::from_secs(5);
    pub const SLEEP_OVER: Duration = Duration::from_millis(500);
    pub const WAKE_OVER: Duration = Duration::from_millis(500);
    /// No progress record may be further apart than this.
    pub const PROGRESS: Duration = Duration::from_secs(10);
}

#[derive(Default)]
struct Mp0Stats {
    rounds: u64,
    spawns: u64,
    kills: u64,
    hops: u64,
    fs_bytes: u64,
    sleeps: u64,
    idles: u64,
    errors: u64,
    spawn_max_us: u128,
    kill_max_us: u128,
    ring_max_us: u128,
    fs_max_us: u128,
    sleep_over_max_us: u128,
    wake_over_max_us: u128,
    threads_hw: u64,
    mappings_hw: u64,
}

impl Mp0Stats {
    fn fail(&mut self, what: core::fmt::Arguments<'_>) {
        self.errors += 1;
        // Only the first few failures get a record each; the count carries the rest.
        if self.errors <= 16 {
            mp0log!("FAIL round={} {}", self.rounds, what);
        }
    }

    fn census(&mut self) -> (u64, u64) {
        let (_, threads, mappings) = kumo_rt::thread_self();
        self.threads_hw = self.threads_hw.max(threads);
        self.mappings_hw = self.mappings_hw.max(mappings);
        (threads, mappings)
    }
}

/// xorshift64*: a deterministic workload from the recorded seed. Not entropy.
struct Mp0Rng(u64);

impl Mp0Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

/// PLAN/014 MP0-a: one bounded segment of the one-core baseline workload. Each round does
/// counted work across the paths MP0 names and checks every result exactly: a child
/// spawn/exit with a chosen status, every 8th round a contained kill of a spinning child
/// (victim reports SIGKILL, this process carries on), a mutex/condvar token ring over four
/// threads with per-thread TLS, a seeded file written, read back byte for byte and removed
/// on the disposable image volume, a short timed sleep, every 16th round a 2 s idle, and a
/// flat thread/mapping census after each round. `mp0 <seconds> <seed> <segment> [mask]`; the
/// optional mask (default 31) selects operations for diagnosis: 1 spawn, 2 kill, 4 ring,
/// 8 file, 16 sleep/idle. A masked run is not an MP0 pass. — TEAL
fn mp0_suite(args: &[String]) {
    use std::process::{Command, Stdio};
    use std::time::Duration;

    let seconds = args.get(2).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let seed = args.get(3).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let segment = args.get(4).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let mask = args.get(5).and_then(|v| v.parse::<u64>().ok()).unwrap_or(31);
    let trace = args.get(6).map(|v| v == "trace").unwrap_or(false);
    if seconds == 0 || seconds > 3600 {
        mp0log!("FAIL usage: mp0 <seconds 1..=3600> <seed> <segment>");
        return;
    }
    let mut rng = Mp0Rng((seed ^ segment.wrapping_mul(0x9E37_79B9_7F4A_7C15)) | 1);
    let mut st = Mp0Stats::default();
    macro_rules! step {
        ($what:expr) => {
            if trace {
                let local = 0u8;
                let probe = Box::new(0u64);
                mp0log!(
                    "trace round={} {} sp~{:#x} heap~{:#x}",
                    st.rounds,
                    $what,
                    core::ptr::addr_of!(local) as usize,
                    &*probe as *const u64 as usize
                );
            }
        };
    }
    let (t0, m0) = settle_threads(1);
    mp0log!(
        "begin seg={} seconds={} seed={} mask={} threads={} mappings={}",
        segment, seconds, seed, mask, t0, m0
    );
    let start = Instant::now();
    let budget = Duration::from_secs(seconds);
    let mut last_progress = start;
    let mut warm_mappings: Option<u64> = None;
    let mut fs_buf = vec![0u8; 16 * 1024];

    while start.elapsed() < budget {
        st.rounds += 1;
        let round = st.rounds;

        // 1. Spawn and exit with a chosen status.
        let code = (rng.next() % 120 + 1) as i32;
        step!("spawn");
        if mask & 1 != 0 {
        let t = Instant::now();
        match Command::new("/SMOKE.ELF")
            .args(["mp0child", &code.to_string()])
            .stdin(Stdio::piped())
            .status()
        {
            Ok(status) if status.code() == Some(code) => st.spawns += 1,
            Ok(status) => st.fail(format_args!("spawn want {} got {:?}", code, status)),
            Err(e) => st.fail(format_args!("spawn {:?} {:?}", e.kind(), e.raw_os_error())),
        }
        let took = t.elapsed();
        st.spawn_max_us = st.spawn_max_us.max(took.as_micros());
        if took > mp0b::SPAWN {
            st.fail(format_args!("spawn took {} us", took.as_micros()));
        }
        }

        // 2. Contained failure: kill a spinning child; the victim must report SIGKILL.
        step!("kill");
        if round % 8 == 0 && mask & 2 != 0 {
            let t = Instant::now();
            match Command::new("/SMOKE.ELF")
                .arg("mp0spin")
                .stdin(Stdio::piped())
                .spawn()
            {
                Ok(mut child) => {
                    let killed = child.kill().is_ok();
                    match child.wait() {
                        Ok(status)
                            if killed && {
                                use std::os::unix::process::ExitStatusExt;
                                status.signal() == Some(9)
                            } =>
                        {
                            st.kills += 1
                        }
                        Ok(status) => st.fail(format_args!("kill killed={} {:?}", killed, status)),
                        Err(e) => st.fail(format_args!("kill wait {:?}", e.kind())),
                    }
                }
                Err(e) => st.fail(format_args!("kill spawn {:?} {:?}", e.kind(), e.raw_os_error())),
            }
            let took = t.elapsed();
            st.kill_max_us = st.kill_max_us.max(took.as_micros());
            if took > mp0b::KILL {
                st.fail(format_args!("kill took {} us", took.as_micros()));
            }
        }

        // 3. Four-thread token ring: exact hop counts, TLS intact, census at full width.
        step!("ring");
        if mask & 4 != 0 {
        let t = Instant::now();
        let (hops, ok, live) = mp0_ring(4, 200);
        st.hops += hops;
        if !ok || hops != 200 {
            st.fail(format_args!("ring hops={} ok={}", hops, ok));
        }
        st.threads_hw = st.threads_hw.max(live);
        let took = t.elapsed();
        st.ring_max_us = st.ring_max_us.max(took.as_micros());
        if took > mp0b::RING {
            st.fail(format_args!("ring took {} us", took.as_micros()));
        }
        }

        // 4. Disposable file: write a seeded pattern, read it back exactly, remove it.
        let len = 4096 + (rng.next() % (12 * 1024)) as usize;
        let mut x = rng.next();
        step!("fs");
        if mask & 8 != 0 {
        let t = Instant::now();
        for byte in fs_buf[..len].iter_mut() {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            *byte = (x >> 56) as u8;
        }
        let path = "/MP0SOAK.DAT";
        // Diagnosis sub-bits: 64 reads the image's /HELLO.TXT only, 32 skips the read-back,
        // 128 skips the remove.
        let (written, read, removed) = if mask & 64 != 0 {
            let back = std::fs::read("/HELLO.TXT");
            let ok = back.as_ref().map(|b| b.starts_with(b"hello")).unwrap_or(false);
            (Ok(()), if ok { Ok(fs_buf[..len].to_vec()) } else { back }, Ok(()))
        } else {
            let written = std::fs::write(path, &fs_buf[..len]);
            let read = if mask & 32 != 0 { Ok(fs_buf[..len].to_vec()) } else { std::fs::read(path) };
            let removed = if mask & 128 != 0 { Ok(()) } else { std::fs::remove_file(path) };
            (written, read, removed)
        };
        match (written, read, removed) {
            (Ok(()), Ok(back), Ok(())) if back == fs_buf[..len] => st.fs_bytes += len as u64,
            (w, r, d) => st.fail(format_args!(
                "fs len={} write={:?} read={:?} remove={:?}",
                len,
                w.err().map(|e| e.kind()),
                r.map(|b| b.len() == len && b == fs_buf[..len]).map_err(|e| e.kind()),
                d.err().map(|e| e.kind())
            )),
        }
        let took = t.elapsed();
        st.fs_max_us = st.fs_max_us.max(took.as_micros());
        if took > mp0b::FS {
            st.fail(format_args!("fs took {} us", took.as_micros()));
        }
        }

        // 5. A short timed sleep; 6. every 16th round a 2 s idle and wake.
        let (nap, bound, idle) = if round % 16 == 0 {
            (Duration::from_secs(2), mp0b::WAKE_OVER, true)
        } else {
            (Duration::from_millis(10), mp0b::SLEEP_OVER, false)
        };
        step!("sleep");
        if mask & 16 != 0 {
        let t = Instant::now();
        std::thread::sleep(nap);
        let slept = t.elapsed();
        if slept < nap {
            st.fail(format_args!("sleep short {} us of {}", slept.as_micros(), nap.as_micros()));
        }
        let over = slept.saturating_sub(nap);
        if idle {
            st.idles += 1;
            st.wake_over_max_us = st.wake_over_max_us.max(over.as_micros());
        } else {
            st.sleeps += 1;
            st.sleep_over_max_us = st.sleep_over_max_us.max(over.as_micros());
        }
        if over > bound {
            st.fail(format_args!("wake over {} us idle={}", over.as_micros(), idle));
        }
        }
        step!("census");

        // 7. Census: one thread again, mappings flat after the first (warm-up) round.
        let (threads, mappings) = settle_threads(1);
        st.threads_hw = st.threads_hw.max(threads);
        st.mappings_hw = st.mappings_hw.max(mappings);
        let _ = st.census();
        if threads != 1 {
            st.fail(format_args!("census threads {}", threads));
        }
        match warm_mappings {
            None => warm_mappings = Some(mappings),
            Some(w) if w != mappings => {
                st.fail(format_args!("census mappings {} warm {}", mappings, w));
                warm_mappings = Some(mappings);
            }
            Some(_) => {}
        }

        if last_progress.elapsed() >= Duration::from_secs(5) {
            let gap = last_progress.elapsed();
            if gap > mp0b::PROGRESS {
                st.fail(format_args!("progress gap {} ms", gap.as_millis()));
            }
            last_progress = Instant::now();
            mp0log!(
                "progress seg={} rounds={} ms={} spawns={} kills={} hops={} fs={} idles={} errors={}",
                segment,
                st.rounds,
                start.elapsed().as_millis(),
                st.spawns,
                st.kills,
                st.hops,
                st.fs_bytes,
                st.idles,
                st.errors
            );
        }
    }

    let (t1, m1) = settle_threads(1);
    let verdict = if st.errors == 0 && st.rounds > 0 { "OK" } else { "FAIL" };
    mp0log!(
        "end seg={} rounds={} ms={} spawns={} kills={} hops={} fs={} sleeps={} idles={} errors={} threads={} mappings={}->{} hw={}/{} -> {}",
        segment,
        st.rounds,
        start.elapsed().as_millis(),
        st.spawns,
        st.kills,
        st.hops,
        st.fs_bytes,
        st.sleeps,
        st.idles,
        st.errors,
        t1,
        m0,
        m1,
        st.threads_hw,
        st.mappings_hw,
        verdict
    );
    mp0log!(
        "latency seg={} spawn={} kill={} ring={} fs={} sleep_over={} wake_over={} (max us)",
        segment,
        st.spawn_max_us,
        st.kill_max_us,
        st.ring_max_us,
        st.fs_max_us,
        st.sleep_over_max_us,
        st.wake_over_max_us
    );
}

/// `workers` threads pass one token round a mutex/condvar ring for `hops` hops. Returns the
/// hops taken, whether every count and TLS slot checked out exactly, and the live thread
/// count one worker saw while all of them were running.
fn mp0_ring(workers: usize, hops: u64) -> (u64, bool, u64) {
    use std::cell::Cell;
    use std::sync::{Arc, Barrier, Condvar, Mutex};

    thread_local! {
        static MINE: Cell<u64> = const { Cell::new(u64::MAX) };
    }
    struct Token {
        turn: usize,
        taken: u64,
    }
    let shared = Arc::new((Mutex::new(Token { turn: 0, taken: 0 }), Condvar::new()));
    let gate = Arc::new(Barrier::new(workers));
    let mut handles = Vec::new();
    for id in 0..workers {
        let (shared, gate) = (shared.clone(), gate.clone());
        handles.push(std::thread::spawn(move || {
            MINE.with(|m| m.set(id as u64));
            gate.wait();
            let live = if id == 0 { kumo_rt::thread_self().1 } else { 0 };
            let (lock, cv) = &*shared;
            let mut mine = 0u64;
            let mut guard = lock.lock().unwrap();
            loop {
                while guard.turn != id && guard.taken < hops {
                    guard = cv.wait(guard).unwrap();
                }
                if guard.taken >= hops {
                    break;
                }
                guard.taken += 1;
                mine += 1;
                guard.turn = (id + 1) % workers;
                cv.notify_all();
            }
            drop(guard);
            cv.notify_all();
            let tls = MINE.with(|m| m.get()) == id as u64;
            (mine, tls, live)
        }));
    }
    let mut total = 0u64;
    let mut ok = true;
    let mut live = 0u64;
    let even = hops / workers as u64;
    for handle in handles {
        match handle.join() {
            Ok((mine, tls, seen)) => {
                total += mine;
                ok &= tls && mine == even;
                live = live.max(seen);
            }
            Err(_) => ok = false,
        }
    }
    let taken = shared.0.lock().map(|t| t.taken).unwrap_or(0);
    (total, ok && taken == hops && live == workers as u64 + 1, live)
}


/// MP0 regression proof (J966_r33_001): 2000 create/join cycles each of bare pthreads, std
/// threads and std threads with a TLS destructor must leave the mapping census flat. relibc
/// leaked its per-thread `__cxa_thread_atexit` list and pthread key map at every exit, so
/// dlmalloc grew one mapping per ~220 std threads.
fn mp0_leak_probe() {
    use core::ffi::c_void;
    unsafe extern "C" {
        fn pthread_create(
            thread: *mut usize,
            attr: *const c_void,
            start: extern "C" fn(*mut c_void) -> *mut c_void,
            arg: *mut c_void,
        ) -> i32;
        fn pthread_join(thread: usize, retval: *mut *mut c_void) -> i32;
    }
    extern "C" fn nothing(_: *mut c_void) -> *mut c_void {
        core::ptr::null_mut()
    }
    struct Noisy;
    impl Drop for Noisy {
        fn drop(&mut self) {
            std::hint::black_box(self);
        }
    }
    thread_local! {
        static GUARD: core::cell::RefCell<Option<Noisy>> = const { core::cell::RefCell::new(None) };
    }
    const N: u32 = 2000;
    for kind in ["pthread", "std", "stdtls"] {
        let (_, m0) = settle_threads(1);
        let mut failures = 0u32;
        for _ in 0..N {
            match kind {
                "pthread" => unsafe {
                    let mut t = 0usize;
                    if pthread_create(&mut t, core::ptr::null(), nothing, core::ptr::null_mut()) != 0
                        || pthread_join(t, core::ptr::null_mut()) != 0
                    {
                        failures += 1;
                    }
                },
                "std" => {
                    if std::thread::spawn(|| ()).join().is_err() {
                        failures += 1;
                    }
                }
                _ => {
                    let worker = std::thread::spawn(|| GUARD.with(|g| *g.borrow_mut() = Some(Noisy)));
                    if worker.join().is_err() {
                        failures += 1;
                    }
                }
            }
        }
        let (t1, m1) = settle_threads(1);
        mp0log!("leak kind={} cycles={} failures={} threads={} mappings {}->{}", kind, N, failures, t1, m0, m1);
    }
    mp0log!("leak probe done");
}
