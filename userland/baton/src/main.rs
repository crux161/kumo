//J987_r54_001
#![no_std]
#![no_main]
//! `baton caps|net|check`: ask the host under KUMO about itself and about this guest's network.
//!
//! Sora's `baton` word starts this program with one capability, a channel that carries the bytes
//! of one connection to the host's Baton service. The program can neither choose where that
//! connection goes nor open another. Started any other way, it has none.
//!
//! For `poweroff` and `reboot` Sora starts it as `power STEP OPERATION ID`, which nobody can type:
//! `offered` asks whether the host would do it, and the other steps are Baton's own.
//!
//! `check` also sends what the host must refuse, and 1 MiB of echoes that must come back exactly.

use baton::{network, op, parse, status, time_limit, Capabilities, Header, Network, Step};
use baton::{BODY_MAX, FRAME_MAX, HEADER_LEN, SUCCEEDED, VERSION};
use core::fmt::Write;
use kumo_abi::{unpack_argv, Handle};
use kumo_rt::{
    channel_try_read_with_handle, channel_write, clock_get, debug_write, handle_close, port_bind,
    port_create, port_unbind, port_wait, process_exit, startup, timer_create, vmo_read,
};

kumo_rt::entry!(main);

/// How long the host has for each request.
const DEADLINE_NS: u64 = 5_000_000_000;
/// The driver passes on at most this much in one message, and takes no more.
const CHUNK: usize = 2048;
const ECHOES: u32 = 257;

/// One line of output.
struct Line {
    bytes: [u8; 160],
    len: usize,
}

impl Write for Line {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let take = text.len().min(self.bytes.len() - 1 - self.len);
        self.bytes[self.len..self.len + take].copy_from_slice(&text.as_bytes()[..take]);
        self.len += take;
        Ok(())
    }
}

struct Out(Option<Handle>);

impl Out {
    fn line(&self, text: core::fmt::Arguments<'_>) {
        let mut line = Line {
            bytes: [0; 160],
            len: 0,
        };
        let _ = line.write_str("baton: ");
        let _ = line.write_fmt(text);
        line.bytes[line.len] = b'\n';
        let (ptr, len) = (line.bytes.as_ptr(), line.len + 1);
        match self.0 {
            Some(out) => {
                let _ = channel_write(out, ptr, len);
            }
            None => {
                debug_write(ptr, len);
            }
        }
    }
}

/// Why there is no reply.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Lost {
    /// The connection could not be made, or the host ended it.
    Closed,
    TimedOut,
    /// The host sent something that is not a reply to the request.
    Garbled,
}

/// The connection to the host, and what of its bytes is still unread.
struct Link {
    channel: Handle,
    port: Handle,
    held: &'static mut [u8; FRAME_MAX + CHUNK],
    len: usize,
    next_id: u32,
}

impl Link {
    fn send(&self, bytes: &[u8]) -> Result<(), Lost> {
        for piece in bytes.chunks(CHUNK) {
            if channel_write(self.channel, piece.as_ptr(), piece.len()) != 0 {
                return Err(Lost::Closed);
            }
        }
        Ok(())
    }

    fn send_frame(&self, header: &Header, body: &[u8]) -> Result<(), Lost> {
        self.send(&header.encode(body.len()))?;
        self.send(body)
    }

    /// Wait for the next frame, which stays in `held` until [`Self::done`].
    fn frame(&mut self) -> Result<(Header, usize), Lost> {
        let deadline = clock_get() + DEADLINE_NS;
        loop {
            match parse(&self.held[..self.len]) {
                Ok(Some((header, _, len))) => return Ok((header, len)),
                Ok(None) => {}
                Err(_) => return Err(Lost::Garbled),
            }
            let room = &mut self.held[self.len..];
            match channel_try_read_with_handle(self.channel, room.as_mut_ptr(), room.len()) {
                Some((0, _)) => return Err(Lost::Closed),
                Some((n, extra)) => {
                    if extra != 0 && extra != u64::MAX {
                        let _ = handle_close(Handle(extra as u32));
                    }
                    if n > room.len() {
                        return Err(Lost::Closed);
                    }
                    self.len += n;
                }
                None => self.wait(deadline)?,
            }
        }
    }

    /// Wait for a message on the channel until `deadline`.
    fn wait(&self, deadline: u64) -> Result<(), Lost> {
        let left = deadline.saturating_sub(clock_get());
        let timer = timer_create(left.max(1));
        if left == 0 || timer == 0 || timer == u64::MAX {
            return Err(Lost::TimedOut);
        }
        let timer = Handle(timer as u32);
        if port_bind(self.port, timer) == 0 {
            port_wait(self.port);
            let _ = port_unbind(self.port, timer);
        }
        let _ = handle_close(timer);
        Ok(())
    }

    fn body(&self, len: usize) -> &[u8] {
        &self.held[HEADER_LEN..len]
    }

    /// Drop the frame of `len` bytes that was read last.
    fn done(&mut self, len: usize) {
        self.held.copy_within(len..self.len, 0);
        self.len -= len;
    }

    /// The reply to `request`: its status, and its length for [`Self::body`].
    fn reply(&mut self, request: &Header) -> Result<(u16, usize), Lost> {
        let (header, len) = self.frame()?;
        if header.is_reply() && (header.op, header.id) == (request.op, request.id) {
            Ok((header.status, len))
        } else {
            Err(Lost::Garbled)
        }
    }

    /// Send a request and return its reply's status, with the body run through `read`.
    fn ask<T>(
        &mut self,
        op: u16,
        body: &[u8],
        read: impl FnOnce(&[u8]) -> T,
    ) -> Result<(u16, T), Lost> {
        let id = self.next_id;
        self.next_id += 1;
        self.ask_as(id, op, body, read)
    }

    /// [`Self::ask`] with an ID that was chosen elsewhere.
    fn ask_as<T>(
        &mut self,
        id: u32,
        op: u16,
        body: &[u8],
        read: impl FnOnce(&[u8]) -> T,
    ) -> Result<(u16, T), Lost> {
        let request = Header::request(op, id);
        self.send_frame(&request, body)?;
        let (status, len) = self.reply(&request)?;
        let value = read(self.body(len));
        self.done(len);
        Ok((status, value))
    }
}

fn capabilities(link: &mut Link, out: &Out) -> Result<Option<Capabilities>, Lost> {
    let (status, caps) = link.ask(op::GET_CAPABILITIES, &[], Capabilities::parse)?;
    let Some(caps) = caps.filter(|_| status == status::OK) else {
        out.line(format_args!("capabilities refused, status {status}"));
        return Ok(None);
    };
    out.line(format_args!(
        "host speaks v{} to v{}, frames up to {} B, operations {:#x}",
        caps.version_min, caps.version_max, caps.frame_max, caps.operations
    ));
    // As the host writes it: 8-4-4-4-12 digits.
    let part = |from: usize, to: usize| {
        caps.boot[from..to]
            .iter()
            .fold(0u64, |all, byte| all << 8 | u64::from(*byte))
    };
    out.line(format_args!(
        "host boot {:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        part(0, 4),
        part(4, 6),
        part(6, 8),
        part(8, 10),
        part(10, 16)
    ));
    Ok(Some(caps))
}

fn network_state(link: &mut Link, out: &Out) -> Result<bool, Lost> {
    let (status, network) = link.ask(op::GET_NETWORK_STATE, &[], Network::parse)?;
    if status == status::UNAVAILABLE {
        out.line(format_args!("network state unavailable"));
        return Ok(true);
    }
    let Some(net) = network.filter(|_| status == status::OK) else {
        out.line(format_args!("network state refused, status {status}"));
        return Ok(false);
    };
    if !net.has(network::PRESENT) {
        out.line(format_args!("network none"));
        return Ok(true);
    }
    let on = |flag: u32| if net.has(flag) { "yes" } else { "no" };
    let ([a, b, c, d], [e, f, g, h]) = (net.guest, net.host);
    out.line(format_args!(
        "network {a}.{b}.{c}.{d}/{} host {e}.{f}.{g}.{h} carrier={} leased={}",
        net.prefix,
        on(network::CARRIER),
        on(network::LEASED)
    ));
    out.line(format_args!(
        "uplink={} carrier={} resolver-answered={}",
        on(network::UPLINK),
        on(network::UPLINK_CARRIER),
        on(network::RESOLVER)
    ));
    Ok(true)
}

/// One step of switching the whole machine off or restarting it: `power STEP OPERATION ID`.
fn power<'a>(
    link: &mut Link,
    out: &Out,
    mut args: impl Iterator<Item = &'a [u8]>,
) -> Result<bool, Lost> {
    let step = args.next();
    let (op, what) = match args.next() {
        Some(b"poweroff") => (op::POWER_OFF, "power-off"),
        Some(b"reboot") => (op::REBOOT, "reboot"),
        _ => return Ok(false),
    };
    let id = args
        .next()
        .and_then(|id| core::str::from_utf8(id).ok()?.parse().ok());
    let step = match (step, id) {
        (Some(b"offered"), _) => {
            let (status, caps) = link.ask(op::GET_CAPABILITIES, &[], Capabilities::parse)?;
            return Ok(status == status::OK && caps.is_some_and(|caps| caps.offers(op)));
        }
        (Some(b"prepare"), Some(id)) => (Step::Prepare, id),
        (Some(b"commit"), Some(id)) => (Step::Commit, id),
        (Some(b"cancel"), Some(id)) => (Step::Cancel, id),
        _ => return Ok(false),
    };
    let (status, limit) = link.ask_as(step.1, op, &step.0.encode(), time_limit)?;
    match (status, step.0, limit) {
        (status::OK, Step::Prepare, Some(ms)) => {
            out.line(format_args!(
                "the host agrees to the {what}, within {ms} ms"
            ));
        }
        (status::OK, Step::Commit, Some(_)) => {
            out.line(format_args!("the host takes over the {what}"));
        }
        (status::OK, Step::Cancel, _) => out.line(format_args!("{what} cancelled")),
        (status::BUSY, ..) => out.line(format_args!("another transition is under way")),
        (status::NOT_PREPARED, ..) => out.line(format_args!("the host's time for it ran out")),
        _ => out.line(format_args!("{what} refused, status {status}")),
    }
    Ok(status == status::OK)
}

/// Byte `at` of echo `round`: no two rounds and no two places alike for long.
fn pattern(round: u32, at: usize) -> u8 {
    (round.wrapping_mul(31) as usize + at * 13 + (at >> 8)) as u8
}

fn check(link: &mut Link, out: &Out) -> Result<bool, Lost> {
    let mut good = true;
    let mut expect = |what: &str, ok: bool| {
        out.line(format_args!("{} {what}", if ok { "ok  " } else { "FAIL" }));
        good &= ok;
    };
    let Some(caps) = capabilities(link, out)? else {
        return Ok(false);
    };
    expect(
        "the host speaks this version",
        (caps.version_min..=caps.version_max).contains(&VERSION),
    );
    expect("network state answered", network_state(link, out)?);

    // What the host does not offer it must refuse, and nothing else may happen. A transition it
    // does offer is only asked for in ways that cannot start one.
    for (name, code) in [
        ("power-off not offered, refused", op::POWER_OFF),
        ("reboot not offered, refused", op::REBOOT),
        ("unknown operation refused", 999),
    ] {
        if !caps.offers(code) {
            expect(name, link.ask(code, &[], |_| ())?.0 == status::UNSUPPORTED);
        }
    }
    for (name, code) in [
        ("power-off without a prepare refused", op::POWER_OFF),
        ("reboot without a prepare refused", op::REBOOT),
    ] {
        if caps.offers(code) {
            let commit = link.ask(code, &Step::Commit.encode(), |_| ())?.0;
            let empty = link.ask(code, &[], |_| ())?.0;
            expect(
                name,
                (commit, empty) == (status::NOT_PREPARED, status::BAD_REQUEST),
            );
        }
    }
    let later = Header {
        version: VERSION + 1,
        ..Header::request(op::GET_CAPABILITIES, 70)
    };
    link.send_frame(&later, b"new")?;
    let (code, len) = link.reply(&later)?;
    let range = [
        caps.version_min.to_le_bytes(),
        caps.version_max.to_le_bytes(),
    ];
    let told = link.body(len) == range.as_flattened();
    link.done(len);
    expect(
        "later version refused, and told which is spoken",
        code == status::UNSUPPORTED_VERSION && told,
    );
    expect(
        "unwanted body refused",
        link.ask(op::GET_CAPABILITIES, b"x", |_| ())?.0 == status::BAD_REQUEST,
    );

    // Two requests in one go, under one ID: each is answered, in order.
    let twice = Header::request(op::ECHO, 71);
    link.send_frame(&twice, b"first")?;
    link.send_frame(&twice, b"second")?;
    let mut in_order = true;
    for wanted in [&b"first"[..], b"second"] {
        let (code, len) = link.reply(&twice)?;
        in_order &= code == status::OK && link.body(len) == wanted;
        link.done(len);
    }
    expect("a repeated ID is answered again, in order", in_order);

    // SAFETY: this program has one thread, and nothing else names this buffer.
    let body = unsafe { &mut *core::ptr::addr_of_mut!(BODY) };
    let begin = clock_get();
    let mut exact = true;
    for round in 0..ECHOES {
        for (at, byte) in body.iter_mut().enumerate() {
            *byte = pattern(round, at);
        }
        let (code, same) = link.ask(op::ECHO, body, |reply| reply == &body[..])?;
        exact &= code == status::OK && same;
    }
    let (bytes, ms) = (
        ECHOES as usize * BODY_MAX,
        (clock_get() - begin) / 1_000_000,
    );
    out.line(format_args!("{bytes} bytes echoed in {ms} ms"));
    expect("1 MiB echoed exactly", exact);

    // Last: after a length nobody can send, the next frame cannot be found, so the host hangs up.
    let mut wrong = Header::request(op::ECHO, 72).encode(0);
    wrong[..4].copy_from_slice(&(FRAME_MAX as u32).to_le_bytes());
    link.send(&wrong)?;
    let (header, len) = link.frame()?;
    link.done(len);
    expect(
        "oversized frame refused",
        header.is_reply() && (header.status, header.op, header.id) == (status::BAD_FRAME, 0, 0),
    );
    expect(
        "and the connection closed",
        link.frame() == Err(Lost::Closed),
    );
    Ok(good)
}

static mut HELD: [u8; FRAME_MAX + CHUNK] = [0; FRAME_MAX + CHUNK];
static mut BODY: [u8; BODY_MAX] = [0; BODY_MAX];

#[no_mangle]
extern "C" fn main(bootstrap: u64) -> ! {
    let startup = startup(Handle(bootstrap as u32));
    let out = Out(startup.stdout);
    let mut packed = [0u8; 256];
    let read = startup
        .argv
        .is_some_and(|argv| vmo_read(argv, 0, packed.as_mut_ptr(), packed.len()) == 0);
    let argv = if read { &packed[..] } else { &[] };
    let by_sora = unpack_argv(argv).next() == Some(b"power");
    let mut typed = unpack_argv(argv).skip(1);
    let (mode, rest) = (typed.next().unwrap_or(b"caps"), typed.next());
    if !by_sora && (!matches!(mode, b"caps" | b"net" | b"check") || rest.is_some()) {
        out.line(format_args!("usage: baton [caps|net|check]"));
        process_exit(2);
    }
    let Some(channel) = startup.cap0 else {
        out.line(format_args!("no channel to the host (use Sora's `baton`)"));
        process_exit(2);
    };
    let port = port_create();
    if port == 0 || port == u64::MAX || port_bind(Handle(port as u32), channel) != 0 {
        out.line(format_args!("cannot wait for the host"));
        process_exit(1);
    }
    let mut link = Link {
        channel,
        port: Handle(port as u32),
        // SAFETY: this program has one thread, and this is the only use of the buffer.
        held: unsafe { &mut *core::ptr::addr_of_mut!(HELD) },
        len: 0,
        next_id: 1,
    };
    let result = match mode {
        _ if by_sora => power(&mut link, &out, unpack_argv(argv).skip(1)),
        b"net" => network_state(&mut link, &out),
        b"check" => check(&mut link, &out),
        _ => capabilities(&mut link, &out).map(|caps| caps.is_some()),
    };
    let good = result == Ok(true);
    if let Err(lost) = result {
        out.line(format_args!(
            "{}",
            match lost {
                Lost::Closed => "the host closed the connection",
                Lost::TimedOut => "no answer within 5 s",
                Lost::Garbled => "the host's answer makes no sense",
            }
        ));
    }
    if mode == b"check" && !by_sora {
        out.line(format_args!("check {}", if good { "PASS" } else { "FAIL" }));
    }
    if let Some(stdout) = out.0.filter(|_| good) {
        let _ = channel_write(stdout, SUCCEEDED.as_ptr(), SUCCEEDED.len());
    }
    process_exit(u64::from(!good))
}
