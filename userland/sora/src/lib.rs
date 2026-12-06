#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]

//j932
//j933
//J971_r37_018
//J971_r37_019
//J972_r38_001

use drv_i2c_hid::{OptionalProbeCandidates, ProbeConfig, ProbePlan};
use kumo_abi::{Errno, Handle, Status};
use kumo_i2c_hid::{
    discover_i2c21_pinctrl, discover_i2c_hid_bus, sc8280xp_i2c21_tlmm_plan, BootMouseReport,
    HidDeviceKind, I2cHidBusTopology, TlmmPinctrlPlan,
};
use kumo_ipc::{Message, MessageError};

/// Relay one stdout message through the bounded DebugWrite sink. Short writes
/// consume only their acknowledged prefix; a failed sink ends this relay.
pub fn relay_console_output(bytes: &[u8], mut write: impl FnMut(&[u8]) -> u64) -> bool {
    // Channel messages grew to 4096 bytes in J545, but DebugWrite still accepts
    // at most 256. A successful syscall does not acknowledge the tail. — KESTREL
    const DEBUG_WRITE_MAX: usize = 256;
    let mut offset = 0;
    while offset < bytes.len() {
        let end = (offset + DEBUG_WRITE_MAX).min(bytes.len());
        let chunk = &bytes[offset..end];
        let written = write(chunk);
        if written == 0 || written > chunk.len() as u64 {
            return false;
        }
        offset += written as usize;
    }
    true
}

pub const SORA_NAME: &str = "Sora";
pub const ROOT_SERVER_ORDINAL_ECHO: u32 = 1;
pub const POINTER_BUTTON_MASK: u8 = 0x07;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PointerPosition {
    pub x: u32,
    pub y: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PointerState {
    width: u32,
    height: u32,
    position: PointerPosition,
    buttons: u8,
    events: u32,
}

impl PointerState {
    pub const fn new(width: u32, height: u32) -> Self {
        let width = if width == 0 { 1 } else { width };
        let height = if height == 0 { 1 } else { height };
        Self {
            width,
            height,
            position: PointerPosition {
                x: width / 2,
                y: height / 2,
            },
            buttons: 0,
            events: 0,
        }
    }

    pub const fn position(self) -> PointerPosition {
        self.position
    }

    pub const fn buttons(self) -> u8 {
        self.buttons
    }

    pub const fn events(self) -> u32 {
        self.events
    }

    pub const fn width(self) -> u32 {
        self.width
    }

    pub const fn height(self) -> u32 {
        self.height
    }

    pub fn apply_boot_mouse(&mut self, report: BootMouseReport) {
        self.position.x = clamp_delta(self.position.x, report.x_delta, self.width);
        self.position.y = clamp_delta(self.position.y, report.y_delta, self.height);
        self.buttons = report.buttons.bits() & POINTER_BUTTON_MASK;
        self.events = self.events.saturating_add(1);
    }
}

impl Default for PointerState {
    fn default() -> Self {
        Self::new(1, 1)
    }
}

fn clamp_delta(position: u32, delta: i8, extent: u32) -> u32 {
    let max = extent.saturating_sub(1);
    let delta = i32::from(delta);
    let next = if delta < 0 {
        position.saturating_sub((-delta) as u32)
    } else {
        position.saturating_add(delta as u32)
    };
    next.min(max)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RestartPolicy {
    Never,
    OnFailure,
    Always,
}

impl RestartPolicy {
    /// Decide whether a terminated instance should be reconstructed. A persistent
    /// service disappearing outside an intentional shutdown is a failure.
    pub const fn should_restart(self, failed: bool) -> bool {
        match self {
            Self::Never => false,
            Self::OnFailure => failed,
            Self::Always => true,
        }
    }
}

/// A bounded restart budget: the floor of DESIGN/002 §5's "give up / escalate"
/// ladder. A supervisor consumes one unit per restart *attempt*; once the cap is
/// reached the service is given up rather than respawned, so a crash-looping
/// instance cannot be restarted forever. The count is transient supervisor state
/// (DESIGN/002 §4) — a Sora restart re-initialises the service plane and resets it,
/// which is acceptable because it holds no critical durable truth.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RestartBudget {
    max_attempts: u32,
    used: u32,
}

impl RestartBudget {
    pub const fn new(max_attempts: u32) -> Self {
        Self {
            max_attempts,
            used: 0,
        }
    }

    /// Record one restart attempt. Returns true if it was within budget (the caller
    /// may proceed to rebuild) and false once the cap is reached (the caller must give
    /// up). Calling it while already exhausted stays false and consumes nothing.
    pub fn try_consume(&mut self) -> bool {
        if self.used >= self.max_attempts {
            return false;
        }
        self.used += 1;
        true
    }

    /// Whether the budget is spent: every future `try_consume` will refuse.
    pub const fn exhausted(&self) -> bool {
        self.used >= self.max_attempts
    }
}

/// Sliding restart-attempt window, including failed replacement spawns. The
/// caller gives up visibly when this refuses; a new launch cannot reset it.
/// Clock rollback fails closed. — TIMBERDOODLE
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RestartIntensity<const N: usize> {
    attempts: [u64; N],
    count: usize,
    period_ns: u64,
    last_now: u64,
}
impl<const N: usize> RestartIntensity<N> {
    pub const fn new(period_ns: u64) -> Self {
        Self {
            attempts: [0; N],
            count: 0,
            period_ns,
            last_now: 0,
        }
    }
    pub fn try_consume(&mut self, now: u64) -> bool {
        if N == 0 || self.period_ns == 0 || now < self.last_now {
            return false;
        }
        self.last_now = now;
        let expired = self.attempts[..self.count]
            .iter()
            .take_while(|&&stamp| now.saturating_sub(stamp) >= self.period_ns)
            .count();
        self.attempts.copy_within(expired..self.count, 0);
        self.count -= expired;
        if self.count == N {
            return false;
        }
        self.attempts[self.count] = now;
        self.count += 1;
        true
    }
}

/// Capped exponential delay between restart attempts. Keeping the schedule as
/// pure supervisor state makes the policy host-testable; the freestanding binary
/// delivers each delay through a one-shot Timer bound to its permanent Port.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RestartBackoff {
    next_delay_ns: u64,
    max_delay_ns: u64,
}

impl RestartBackoff {
    pub const fn new(initial_delay_ns: u64, max_delay_ns: u64) -> Self {
        Self {
            next_delay_ns: if initial_delay_ns < max_delay_ns {
                initial_delay_ns
            } else {
                max_delay_ns
            },
            max_delay_ns,
        }
    }

    /// Return this attempt's delay and advance the next delay, saturating at the cap.
    pub fn next_delay_ns(&mut self) -> u64 {
        let delay = self.next_delay_ns;
        self.next_delay_ns = self.next_delay_ns.saturating_mul(2).min(self.max_delay_ns);
        delay
    }
}

/// One live-mirror pass's outcome across the console views: whether any view stayed live,
/// and whether any present answered Retired (the gate consumed a frame start after its
/// copy). — TIMBERDOODLE
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RefreshOutcome {
    /// At least one view refreshed or was current.
    pub alive: bool,
    /// At least one present retired on the scanout.
    pub retired: bool,
}

impl RefreshOutcome {
    /// No view answered.
    pub const DEAD: Self = Self {
        alive: false,
        retired: false,
    };
    /// At least one view answered, with no retirement proof.
    pub const ALIVE: Self = Self {
        alive: true,
        retired: false,
    };
    /// At least one present retired on the scanout.
    pub const RETIRED: Self = Self {
        alive: true,
        retired: true,
    };
}

/// The live log mirror's idle poll cadence: with no retirement to pace it, the mirror
/// re-reads the stream tails this often. — TIMBERDOODLE
pub const LOG_MIRROR_IDLE_NS: u64 = 250_000_000;

/// The live log mirror's chained cadence after a present answered Retired: the gate's
/// post-copy frame-start wait is the pacing, so the mirror re-enters its loop immediately
/// and the next present begins by waiting for the next frame. No artificial delay.
/// — TIMBERDOODLE
pub const LOG_MIRROR_CHAIN_NS: u64 = 1;

/// The next mirror wake for a completed pass: chain on a retirement, poll when idle.
/// — TIMBERDOODLE
pub fn log_mirror_delay(retired: bool) -> u64 {
    if retired {
        LOG_MIRROR_CHAIN_NS
    } else {
        LOG_MIRROR_IDLE_NS
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServerRecipe<'a> {
    pub name: &'a str,
    pub image_path: &'a str,
    pub restart: RestartPolicy,
}

/// The capabilities Sora retains for one running supervised server.
/// The bootstrap endpoint is moved into the child during `ProcessRun`, so it is
/// deliberately absent here.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SupervisedServer {
    pub process: Handle,
    pub client: Handle,
}

/// One persistent supervisor record: the construction policy needed to rebuild a
/// service and the capabilities for its current live instance.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SupervisedService<'a> {
    pub recipe: ServerRecipe<'a>,
    pub instance: SupervisedServer,
}

pub struct Sora;

impl Sora {
    pub const fn new() -> Self {
        Self
    }

    pub fn echo<'a>(&self, request: Message<'a>) -> Result<Message<'a>, MessageError> {
        Message::new(ROOT_SERVER_ORDINAL_ECHO, request.bytes, request.handles)
    }
}

impl kumo_rt::Server for Sora {
    fn name(&self) -> &'static str {
        SORA_NAME
    }

    fn dispatch(&mut self, _channel: Handle, _message: &[u8]) -> Status {
        Errno::Ok.status()
    }
}

/// Longest `/media/<name>` component. A volume's own name is at most an 11-byte FAT label or a
/// 9-byte `XXXX-XXXX` serial; a name given to `mount` may use the rest (J766).
pub const MEDIA_NAME_MAX: usize = 32;

/// The directory a removable volume mounts under in `/media` (DESIGN/012 §2.1, J545): its label
/// with the padding trimmed, else its serial written `XXXX-XXXX` the way Linux shows a FAT
/// volume's UUID. Bytes a shell would need quoted, and a leading `.` that would hide the mount,
/// become `_`, so `/media/<name>` is always one plain path component.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MediaName {
    bytes: [u8; MEDIA_NAME_MAX],
    len: usize,
}

impl MediaName {
    pub fn new(label: Option<[u8; 11]>, serial: u32) -> MediaName {
        let mut name = MediaName {
            bytes: [0; MEDIA_NAME_MAX],
            len: 0,
        };
        if let Some(label) = label {
            let trimmed = label.trim_ascii_end();
            let trimmed = &trimmed[..trimmed.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1)];
            for (index, byte) in trimmed.iter().enumerate() {
                let plain = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.');
                name.bytes[index] = if plain && !(index == 0 && *byte == b'.') {
                    *byte
                } else {
                    b'_'
                };
            }
            name.len = trimmed.len();
        }
        if name.len == 0 {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            for (index, shift) in [28, 24, 20, 16, 12, 8, 4, 0].into_iter().enumerate() {
                let at = if index < 4 { index } else { index + 1 };
                name.bytes[at] = HEX[(serial >> shift) as usize & 0xf];
            }
            name.bytes[4] = b'-';
            name.len = 9;
        }
        name
    }

    /// A name given to `mount` (J766): 1 to [`MEDIA_NAME_MAX`] bytes of ASCII letters, digits,
    /// `-`, `_` and `.`, not starting with `.`. A name outside that is refused rather than
    /// rewritten, because the user chose it.
    pub fn chosen(name: &[u8]) -> Option<MediaName> {
        let plain = name
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
        if name.is_empty() || name.len() > MEDIA_NAME_MAX || !plain || name[0] == b'.' {
            return None;
        }
        let mut chosen = MediaName {
            bytes: [0; MEDIA_NAME_MAX],
            len: name.len(),
        };
        chosen.bytes[..name.len()].copy_from_slice(name);
        Some(chosen)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

/// `mount`'s mount point (J766): a canonical absolute path naming one `/media/<name>` directory,
/// the only place KUMO mounts a volume. Deeper paths, `/media` itself and other trees are refused.
pub fn mount_point(path: &[u8]) -> Option<MediaName> {
    match media_route(path) {
        MediaRoute::Volume { name, path: b"/" } => MediaName::chosen(name),
        _ => None,
    }
}

/// Storage slots whose driver can offer a volume (J545, transport-independent since J803).
/// Slots 0–2 stay the xHCI controllers usb0, usb1 and host2, so every existing USB name keeps
/// its meaning; slot 3 is the NVMe namespace. A new transport gets a new slot, never a borrowed
/// one: SD (PLAN/018) appends rather than reusing an xHCI index.
pub const STORAGE_DEVICES: usize = 7;
/// The NVMe namespace's slot: `/dev/disk3s1`.
pub const NVME_STORAGE: usize = 3;
/// SH8-b (j928): the RAM work volume's slot, `/dev/disk4s1`, served by drv-blk's device mode
/// and mounted with RedoxFS. It exists only after the shell's `workvol` creates it. — TEAL
pub const WORK_STORAGE: usize = 4;
/// SH8-d (j930): a virtio-blk disk's slot, `/dev/disk5s1` (QEMU's persistent disk). — TEAL
pub const VIRTIO_STORAGE: usize = 5;
/// SH8-g (j933, D4): the NVMe namespace's second partition, the RedoxFS root, `/dev/disk3s2`.
/// Same controller and driver as slot 3; its offers arrive on slot 3's control channel. — TEAL
pub const NVME_ROOT_STORAGE: usize = 6;

/// What carries a storage slot's volume.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StorageTransport {
    /// xHCI controller `n` (USB Bulk-Only/SCSI), removable.
    Usb(u8),
    /// The PCIe NVMe namespace, internal and fixed.
    Nvme,
    /// A RAM volume Sora made itself (SH8-b): it outlives its filesystem server, not a reboot.
    Ram,
    /// A virtio-blk disk (SH8-d): persistent, and its filesystem is read off the disk.
    Virtio,
}

impl StorageTransport {
    pub const fn of(index: usize) -> StorageTransport {
        assert!(index < STORAGE_DEVICES);
        match index {
            NVME_STORAGE | NVME_ROOT_STORAGE => StorageTransport::Nvme,
            WORK_STORAGE => StorageTransport::Ram,
            VIRTIO_STORAGE => StorageTransport::Virtio,
            usb => StorageTransport::Usb(usb as u8),
        }
    }

    /// The word Sora's diagnostics use for it.
    pub const fn name(self) -> &'static [u8] {
        match self {
            StorageTransport::Usb(_) => b"usb",
            StorageTransport::Nvme => b"nvme",
            StorageTransport::Ram => b"ram",
            StorageTransport::Virtio => b"virtio",
        }
    }

    /// Whether an offered volume mounts by itself when `/media` is free. Removable USB sticks
    /// do (J545/J766), and so does the work volume, which is only ever offered because the
    /// shell asked for it. The internal NVMe disk waits for an explicit `mount`, so it never
    /// takes `/media` ahead of the stick a user plugged in.
    pub const fn auto_mounts(self) -> bool {
        matches!(
            self,
            StorageTransport::Usb(_) | StorageTransport::Ram | StorageTransport::Virtio
        )
    }

    /// The filesystem a volume on this transport is assumed to carry: FAT32 everywhere but the
    /// work volume, which is RedoxFS (DESIGN/010's record store). j930: Sora now reads it off
    /// every other volume ([`Filesystem::detect`]); this answers only for the blank RAM volume.
    pub const fn filesystem(self) -> Filesystem {
        match self {
            StorageTransport::Ram => Filesystem::RedoxFs,
            _ => Filesystem::Fat32,
        }
    }
}

/// The filesystems Sora mounts, and so the server it starts for one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Filesystem {
    Fat32,
    RedoxFs,
}

impl Filesystem {
    /// SH8-d (j930, D5): what a volume's first sector says it is. RedoxFS's header signature,
    /// or a FAT boot sector (0x55AA and a `FAT` type string); `None` for anything else, which
    /// Sora leaves unmounted.
    pub fn detect(sector0: &[u8]) -> Option<Filesystem> {
        if sector0.get(..8) == Some(b"RedoxFS\0") {
            return Some(Filesystem::RedoxFs);
        }
        let boot = sector0.get(..512)?;
        let fat_type = &boot[82..85] == b"FAT" || &boot[54..57] == b"FAT";
        (boot[510] == 0x55 && boot[511] == 0xAA && fat_type).then_some(Filesystem::Fat32)
    }

    /// The name `mount` prints, as Linux's `type` column.
    pub const fn name(self) -> &'static [u8] {
        match self {
            Filesystem::Fat32 => b"fat32",
            Filesystem::RedoxFs => b"redoxfs",
        }
    }
}

/// The shell's name for the volume the driver in storage slot `index` offers (J766):
/// `/dev/disk<index>s1`. Each driver serves the one volume it found, so the slice is 1, except
/// j933's NVMe root partition, which is the NVMe disk's second slice, `/dev/disk3s2` (D4).
/// KUMO has no `/dev` tree; the name exists for `mount` and `umount`.
pub fn disk_path(index: usize) -> [u8; 12] {
    assert!(index < STORAGE_DEVICES);
    if index == NVME_ROOT_STORAGE {
        return *b"/dev/disk3s2";
    }
    let mut path = *b"/dev/disk0s1";
    path[9] = b'0' + index as u8;
    path
}

/// The storage slot a `/dev/disk<N>s<P>` name refers to.
pub fn parse_disk(path: &[u8]) -> Option<usize> {
    match path.strip_prefix(b"/dev/disk")? {
        b"3s2" => Some(NVME_ROOT_STORAGE),
        [digit @ b'0'..=b'9', b's', b'1']
            if usize::from(digit - b'0') < STORAGE_DEVICES
                && usize::from(digit - b'0') != NVME_ROOT_STORAGE =>
        {
            Some(usize::from(digit - b'0'))
        }
        _ => None,
    }
}

/// Where a shell path lands in the `/media` tree (DESIGN/012 §2.1, J547).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MediaRoute<'a> {
    /// Not under `/media`: the path means what it meant before.
    Elsewhere,
    /// `/media` itself: the mounted volumes.
    Root,
    /// Inside the volume mounted as `name`, at `path` from its root; `path` starts with `/`.
    Volume { name: &'a [u8], path: &'a [u8] },
}

/// Split a canonical absolute shell path into its `/media` route.
pub fn media_route(path: &[u8]) -> MediaRoute<'_> {
    let Some(rest) = path.strip_prefix(b"/media") else {
        return MediaRoute::Elsewhere;
    };
    if rest.is_empty() || rest == b"/" {
        return MediaRoute::Root;
    }
    let Some(rest) = rest.strip_prefix(b"/") else {
        // `/mediafoo` is not under `/media`.
        return MediaRoute::Elsewhere;
    };
    match rest.iter().position(|byte| *byte == b'/') {
        None => MediaRoute::Volume {
            name: rest,
            path: b"/",
        },
        Some(slash) => MediaRoute::Volume {
            name: &rest[..slash],
            path: &rest[slash..],
        },
    }
}

/// Whether a shell program may be handed `path` to read (J562). `/etc/shadow` holds password
/// hashes, and `cat`/`wc` receive the whole read-only initrd to read it from, so Sora refuses
/// that one path itself until the identity service is the only holder of the shadow file
/// (PLAN/012). `path` is canonical and absolute, as the shell's working directory resolves it.
pub fn shell_may_read(path: &[u8]) -> bool {
    path != b"/etc/shadow"
}

/// `id`'s line for an account, as coreutils prints it: `uid=1000(crux) gid=1000(crux)
/// groups=1000(crux)`. Only the primary group until `/etc/group` membership is served.
pub fn write_id(
    subject: &kumo_identity::protocol::Subject<'_>,
    out: &mut impl core::fmt::Write,
) -> core::fmt::Result {
    let group = |out: &mut dyn core::fmt::Write| {
        if subject.group.is_empty() {
            write!(out, "{}", subject.gid)
        } else {
            write!(out, "{}({})", subject.gid, subject.group)
        }
    };
    write!(out, "uid={}({}) gid=", subject.uid, subject.name)?;
    group(out)?;
    write!(out, " groups=")?;
    group(out)?;
    writeln!(out)
}

/// A short string held by value, for session state that outlives the reply it arrived in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Text<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Text<N> {
    pub const fn empty() -> Self {
        Text {
            bytes: [0; N],
            len: 0,
        }
    }

    /// `None` when `text` does not fit.
    pub fn new(text: &str) -> Option<Self> {
        let mut out = Self::empty();
        out.bytes
            .get_mut(..text.len())?
            .copy_from_slice(text.as_bytes());
        out.len = text.len();
        Some(out)
    }

    pub fn as_str(&self) -> &str {
        // Only ever filled from a `&str`, whole.
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

/// Who the console session is (PLAN/012 item 4), copied out of `identityd`'s reply.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionUser {
    pub name: Text<32>,
    pub group: Text<32>,
    pub home: Text<128>,
    pub shell: Text<64>,
    pub uid: u32,
    pub gid: u32,
    pub root: bool,
    /// J986_r53_001 (PLAN/032 Q3): root or a `wheel` member, so the login shell gets the
    /// kernel-log channel (`dmesg`). — TEAL
    pub admin: bool,
}

impl SessionUser {
    pub fn new(subject: &kumo_identity::protocol::Subject<'_>) -> Option<Self> {
        Some(SessionUser {
            name: Text::new(subject.name)?,
            group: Text::new(subject.group)?,
            home: Text::new(subject.home)?,
            shell: Text::new(subject.shell)?,
            uid: subject.uid,
            gid: subject.gid,
            root: subject.root,
            admin: subject.admin,
        })
    }

    pub fn subject(&self) -> kumo_identity::protocol::Subject<'_> {
        kumo_identity::protocol::Subject {
            name: self.name.as_str(),
            uid: self.uid,
            gid: self.gid,
            group: self.group.as_str(),
            home: self.home.as_str(),
            shell: self.shell.as_str(),
            root: self.root,
            may_log_in: true,
            admin: self.admin,
        }
    }
}

/// Failed logins allowed before the console pauses (PLAN/012).
pub const LOGIN_TRIES: u8 = 3;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LoginStage {
    /// `INDRA login: `, echo on.
    #[default]
    Name,
    /// `Password: `, echo off.
    Password,
    /// The tries are spent; input is ignored until the pause ends.
    Paused,
}

/// What the console should do with the line just submitted at the login prompt.
#[derive(Debug, Eq, PartialEq)]
pub enum LoginStep<'a> {
    /// Ask for the name again: the line was empty.
    AskName,
    /// Turn echo off and ask for the password.
    AskPassword,
    /// Check `password` for `name`. `name` is empty when what was typed cannot be an account,
    /// which the check refuses like any other failure: the prompt never says which part was
    /// wrong.
    Check { name: &'a str, password: &'a [u8] },
    /// Paused; drop the line.
    Ignore,
}

/// The console login (PLAN/012 item 4), as `login(1)` runs it: a name, then a password whatever
/// the name was, then `Login incorrect` or a session.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Login {
    name: [u8; 32],
    name_len: usize,
    stage: LoginStage,
    failures: u8,
}

impl Login {
    pub const fn new() -> Login {
        Login {
            name: [0; 32],
            name_len: 0,
            stage: LoginStage::Name,
            failures: 0,
        }
    }

    pub const fn stage(&self) -> LoginStage {
        self.stage
    }

    pub fn line<'a>(&'a mut self, line: &'a [u8]) -> LoginStep<'a> {
        match self.stage {
            LoginStage::Paused => LoginStep::Ignore,
            LoginStage::Name => {
                let typed = line.trim_ascii();
                if typed.is_empty() {
                    return LoginStep::AskName;
                }
                let name = core::str::from_utf8(typed)
                    .ok()
                    .filter(|name| kumo_identity::valid_name(name));
                self.name_len = match name {
                    Some(name) => {
                        self.name[..name.len()].copy_from_slice(name.as_bytes());
                        name.len()
                    }
                    None => 0,
                };
                self.stage = LoginStage::Password;
                LoginStep::AskPassword
            }
            LoginStage::Password => {
                self.stage = LoginStage::Name;
                let name = core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("");
                LoginStep::Check {
                    name,
                    password: line,
                }
            }
        }
    }

    /// A check failed. Returns whether that spent the last try, pausing the console.
    pub fn failed(&mut self) -> bool {
        self.failures = self.failures.saturating_add(1);
        if self.failures >= LOGIN_TRIES {
            self.failures = 0;
            self.stage = LoginStage::Paused;
            true
        } else {
            false
        }
    }

    /// The pause is over: ask for a name, with the tries renewed.
    pub fn resume(&mut self) {
        self.stage = LoginStage::Name;
    }

    /// Start the prompt over at the name without forgiving failures, as after the terminal
    /// restarted mid-password.
    pub fn restart(&mut self) {
        if self.stage == LoginStage::Password {
            self.stage = LoginStage::Name;
        }
    }
}

/// The hostname from `/etc/hostname`: its first line, if that is a plain hostname, else `kumo`.
pub fn hostname(file: &[u8]) -> Text<64> {
    let first = file
        .split(|&b| b == b'\n')
        .next()
        .unwrap_or(&[])
        .trim_ascii();
    let plain = !first.is_empty()
        && first
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'));
    core::str::from_utf8(first)
        .ok()
        .filter(|_| plain)
        .and_then(Text::new)
        .unwrap_or_else(|| Text::new("kumo").unwrap_or(Text::empty()))
}

/// Which presentation lane the image's cooperative GPU client runs, named by the initrd's
/// `etc/gpu-lane` marker (PLAN/015 §8.32 D1). The marker replaces the compile-time churn
/// flag that G8's acceptance images flipped by hand, so a proof stage needs no Sora rebuild.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GpuLane {
    /// No marker: drv-gpu takes view `GPU_VIEW` at boot for its paint, and the client's lane
    /// carries only `N` and the native producer. Default images stay exactly as before.
    Default,
    /// `view`: Sora keeps view `GPU_VIEW` from drv-gpu and sends `V`, `S`, then `N` over the
    /// lane pair. One launch only: when the client exits, the view returns to Sora and no
    /// session is regranted.
    View,
    /// `churn`: G8's churn lane. The same records as `view`, then supervised session regrants
    /// after each exit under the restart budget (DESIGN/024).
    Churn,
}

impl GpuLane {
    /// Whether Sora keeps view `GPU_VIEW` for the client rather than handing it to drv-gpu.
    pub fn keeps_view(self) -> bool {
        !matches!(self, Self::Default)
    }

    /// Lane names as they appear in Sora's log lines.
    pub fn name(self) -> &'static [u8] {
        match self {
            Self::Default => b"native",
            Self::View => b"view",
            Self::Churn => b"churn",
        }
    }
}

/// The lane `etc/gpu-lane` names: its first line, trimmed, must be exactly `view` or
/// `churn`. Anything else is `None`, so the caller logs the refusal and keeps the default
/// lane rather than guessing which one was meant.
pub fn gpu_lane(file: &[u8]) -> Option<GpuLane> {
    let first = file
        .split(|&b| b == b'\n')
        .next()
        .unwrap_or(&[])
        .trim_ascii();
    match first {
        b"view" => Some(GpuLane::View),
        b"churn" => Some(GpuLane::Churn),
        _ => None,
    }
}

/// The boot-local writable FAT scratch volume is visible at `/tmp`, separate from the
/// read-only initrd root. Only a whole mount component selects its capability. — KESTREL
pub fn scratch_path(path: &[u8]) -> Option<&[u8]> {
    match path.strip_prefix(b"/tmp")? {
        b"" => Some(b"/"),
        rest if rest.starts_with(b"/") => Some(rest),
        _ => None,
    }
}

/// j932 (SH8-f): whether `/` is a RedoxFS root this boot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RootState {
    /// No root was named or found: `/` is the read-only initrd, `/tmp` the RAM FAT image.
    Initrd,
    /// The named RedoxFS volume is mounted at `/`.
    Mounted,
    /// It was mounted and its server was given up (D5): `/` is the initrd again, and nothing
    /// falls back to the FAT image, whose writes would land somewhere the user does not expect.
    Lost,
}

/// j932: where a canonical absolute shell path lands, given the root's state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShellRoute<'a> {
    /// The read-only initrd, as before SH8-f.
    Initrd,
    /// The RAM FAT scratch image at `/tmp` (no root), at this path from its root.
    Scratch(&'a [u8]),
    /// `/media` itself.
    MediaRoot,
    /// A volume under `/media`.
    Media { name: &'a [u8], path: &'a [u8] },
    /// The RedoxFS root, at this (unchanged, absolute) path.
    Root(&'a [u8]),
    /// `/tmp` after the root was lost: refused rather than silently FAT.
    RootLost,
}

/// Route `path`. `/media` stays Sora's own namespace in every state; with a root mounted every
/// other path, `/tmp` included, is the root's.
pub fn shell_route(path: &[u8], root: RootState) -> ShellRoute<'_> {
    match media_route(path) {
        MediaRoute::Root => return ShellRoute::MediaRoot,
        MediaRoute::Volume { name, path } => return ShellRoute::Media { name, path },
        MediaRoute::Elsewhere => {}
    }
    match (root, scratch_path(path)) {
        (RootState::Mounted, _) => ShellRoute::Root(path),
        (RootState::Initrd, Some(scratch)) => ShellRoute::Scratch(scratch),
        (RootState::Lost, Some(_)) => ShellRoute::RootLost,
        (_, None) => ShellRoute::Initrd,
    }
}

/// j932: a RedoxFS header's UUID, from the volume's first block (`Filesystem::detect` said
/// RedoxFS): bytes 16..32, after the signature and the version.
pub fn redoxfs_uuid(sector0: &[u8]) -> Option<[u8; 16]> {
    if sector0.get(..8) != Some(b"RedoxFS\0") {
        return None;
    }
    sector0.get(16..32)?.try_into().ok()
}

/// j932: 32 lowercase hex digits, as `xtask redoxfs-image` prints a UUID.
pub fn uuid_hex(uuid: &[u8; 16]) -> [u8; 32] {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = [0u8; 32];
    for (i, byte) in uuid.iter().enumerate() {
        out[2 * i] = HEX[usize::from(byte >> 4)];
        out[2 * i + 1] = HEX[usize::from(byte & 0xf)];
    }
    out
}

/// Close every present handle, continuing after an error so one failed close
/// cannot strand the remaining authority. Returns whether every close succeeded.
///
/// The closer is injected to keep the ownership policy host-testable; freestanding
/// Sora passes `kumo_rt::handle_close`.
pub fn close_handles(handles: &[Option<Handle>], mut close: impl FnMut(Handle) -> Status) -> bool {
    close_handles_except(handles, &[], &mut close)
}

/// Close every present handle except those explicitly transferred to the caller.
/// This makes a constructor's ownership handoff visible: failed construction keeps
/// nothing, while success preserves only the returned handles.
pub fn close_handles_except(
    handles: &[Option<Handle>],
    keep: &[Handle],
    mut close: impl FnMut(Handle) -> Status,
) -> bool {
    let mut all_closed = true;
    for handle in handles.iter().flatten() {
        if keep.contains(handle) {
            continue;
        }
        if close(*handle) != Errno::Ok.status() {
            all_closed = false;
        }
    }
    all_closed
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct I2cHidBusSummary {
    pub total: usize,
    pub keyboards: usize,
    pub touchpads: usize,
    pub unknown: usize,
}

pub fn summarize_i2c_hid_bus(topology: &I2cHidBusTopology) -> I2cHidBusSummary {
    let mut summary = I2cHidBusSummary::default();
    for device in topology.devices() {
        summary.total += 1;
        match device.kind {
            HidDeviceKind::Keyboard => summary.keyboards += 1,
            HidDeviceKind::Touchpad => summary.touchpads += 1,
            HidDeviceKind::Unknown => summary.unknown += 1,
        }
    }
    summary
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct I2cHidRuntimeTopology {
    pub bus: I2cHidBusTopology,
    pub pinctrl_plan: Option<TlmmPinctrlPlan>,
    pub probe_plan: Option<ProbePlan>,
}

/// Discover the HID-over-I2C bus and its board pinctrl plan from one immutable DTB snapshot.
/// Sora owns only policy here: this does not map or write TLMM MMIO.
pub fn discover_i2c_hid_runtime_topology(dtb: &[u8]) -> Option<I2cHidRuntimeTopology> {
    let bus = discover_i2c_hid_bus(dtb)?;
    let pinctrl_plan =
        discover_i2c21_pinctrl(dtb).and_then(|topology| sc8280xp_i2c21_tlmm_plan(&topology).ok());
    let probe_plan = ProbePlan::for_x13s(bus).ok();
    Some(I2cHidRuntimeTopology {
        bus,
        pinctrl_plan,
        probe_plan,
    })
}

/// The current runtime starts the required keyboard probe while retaining the full child plan.
/// Optional touchpad candidates can be skipped until shared-controller arbitration is ready.
pub fn select_i2c_hid_keyboard_probe(discovery: &I2cHidRuntimeTopology) -> Option<ProbeConfig> {
    discovery
        .probe_plan
        .as_ref()?
        .keyboard()
        .map(|device| device.config)
}

pub fn select_i2c_hid_optional_probe_candidates(
    discovery: &I2cHidRuntimeTopology,
) -> OptionalProbeCandidates {
    match discovery.probe_plan.as_ref() {
        Some(plan) => plan.optional_probe_candidates(),
        None => OptionalProbeCandidates::EMPTY,
    }
}

pub fn select_i2c_hid_optional_attention_irq(discovery: &I2cHidRuntimeTopology) -> Option<u32> {
    select_i2c_hid_optional_probe_candidates(discovery).shared_attention_irq()
}

/// The kernel log levels by name, most urgent first, as `dmesg -n` takes them (J559).
const LOG_LEVEL_NAMES: [&[u8]; 8] = [
    b"emerg", b"alert", b"crit", b"err", b"warn", b"notice", b"info", b"debug",
];

/// `dmesg -n`'s argument: a digit 0-7 or a level name (`warning` is accepted for `warn`).
pub fn parse_log_level(text: &[u8]) -> Option<u8> {
    match text {
        [digit @ b'0'..=b'7'] => Some(digit - b'0'),
        b"warning" => Some(4),
        _ => LOG_LEVEL_NAMES
            .iter()
            .position(|name| *name == text)
            .map(|level| level as u8),
    }
}

/// The name `dmesg -n` reports for a console level the kernel returned.
pub fn log_level_name(level: u64) -> Option<&'static [u8]> {
    usize::try_from(level)
        .ok()
        .and_then(|level| LOG_LEVEL_NAMES.get(level))
        .copied()
}

/// J978_r46_001: the console level `/etc/sysctl.conf` asks for, as Linux's systemd-sysctl
/// reads it. Lines are `key = value`; `#` and `;` start comments; a leading `-` (ignore
/// failure) is accepted. `kernel.printk` (or `kernel/printk`) carries up to four numbers, of
/// which only the first, the console log level, is used; it has Linux's meaning (shows levels
/// below it) and is converted by [`kumo_abi::boot::linux_console_level`]. The last valid
/// assignment wins. `None` when the file does not set it.
pub fn sysctl_console_level(text: &[u8]) -> Option<u8> {
    let mut level = None;
    for raw in text.split(|&b| b == b'\n') {
        let line = trim_ascii(raw);
        if line.is_empty() || line[0] == b'#' || line[0] == b';' {
            continue;
        }
        let line = line.strip_prefix(b"-").unwrap_or(line);
        let Some(eq) = line.iter().position(|&b| b == b'=') else {
            continue;
        };
        let key = trim_ascii(&line[..eq]);
        if key != b"kernel.printk" && key != b"kernel/printk" {
            continue;
        }
        let value = trim_ascii(&line[eq + 1..]);
        let first = value
            .split(|b| b.is_ascii_whitespace())
            .find(|word| !word.is_empty());
        let Some(first) = first else {
            continue;
        };
        if first.is_empty() || first.len() > 2 || !first.iter().all(u8::is_ascii_digit) {
            continue;
        }
        let n = first.iter().fold(0u32, |n, d| n * 10 + u32::from(d - b'0'));
        level = Some(kumo_abi::boot::linux_console_level(n));
    }
    level
}

fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(start, |i| i + 1);
    &bytes[start..end]
}

/// The text cell drv-fb draws, taken from the shared layout crate (pinned to
/// `drv_fb::GLYPH_W`/`GLYPH_H` by a test).
pub const CONSOLE_CELL_PX: (u32, u32) =
    (kumo_graphics::CONSOLE_CELL_W, kumo_graphics::CONSOLE_CELL_H);

/// Restore default colors, clear the entire display, and show the cursor at home.
pub const CONSOLE_SESSION_RESET: &[u8] = b"\x1b[?25l\x1b[0m\x1b[2J\x1b[H\x1b[?25h";

/// What kind of interactive terminal child currently owns the console keyboard (PLAN/028 NS3).
///
/// Full-screen editors (`kilo`) repaint on every keystroke and clear the display on enter/exit,
/// so Sora retains its 64-silent-key watchdog and full-screen reset for them. A native interactive
/// shell (`brush`) may run long-lived foreground commands without echoing keys and should leave
/// its transcript intact when returning to Sora's recovery prompt. — PEREGRINE
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TerminalSessionKind {
    Editor,
    Shell,
}

impl TerminalSessionKind {
    pub const fn to_raw(self) -> u8 {
        match self {
            TerminalSessionKind::Editor => 1,
            TerminalSessionKind::Shell => 2,
        }
    }

    pub const fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(TerminalSessionKind::Editor),
            2 => Some(TerminalSessionKind::Shell),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static [u8] {
        match self {
            TerminalSessionKind::Editor => b"kilo",
            TerminalSessionKind::Shell => b"brush",
        }
    }

    pub const fn has_silent_key_watchdog(self) -> bool {
        matches!(self, TerminalSessionKind::Editor)
    }

    pub const fn clears_screen_on_transition(self) -> bool {
        matches!(self, TerminalSessionKind::Editor)
    }
}

/// Fixed-buffer environment passed to an interactive native shell (`brush`), derived from the
/// active login session without heap allocation. Carries hereditary `KUMO_GRANT=fs` so external
/// commands launched by the shell receive per-child VFS sessions (PROPOSAL/027). — PEREGRINE
pub struct ShellEnv {
    home_buf: [u8; 133],
    home_len: usize,
    user_buf: [u8; 37],
    user_len: usize,
}

impl ShellEnv {
    pub fn for_session(user: Option<SessionUser>) -> Self {
        let home = user
            .as_ref()
            .map(|u| u.home.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("/");
        let name = user
            .as_ref()
            .map(|u| u.name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("root");

        let mut home_buf = [0u8; 133];
        home_buf[..5].copy_from_slice(b"HOME=");
        let home_bytes = home.as_bytes();
        let home_copy = home_bytes.len().min(home_buf.len() - 5);
        home_buf[5..5 + home_copy].copy_from_slice(&home_bytes[..home_copy]);

        let mut user_buf = [0u8; 37];
        user_buf[..5].copy_from_slice(b"USER=");
        let user_bytes = name.as_bytes();
        let user_copy = user_bytes.len().min(user_buf.len() - 5);
        user_buf[5..5 + user_copy].copy_from_slice(&user_bytes[..user_copy]);

        Self {
            home_buf,
            home_len: 5 + home_copy,
            user_buf,
            user_len: 5 + user_copy,
        }
    }

    pub fn pairs(&self) -> [&[u8]; 6] {
        [
            &self.home_buf[..self.home_len],
            &self.user_buf[..self.user_len],
            b"PATH=/usr/bin:/bin:/opt/rust/bin:/initrd/bin:/",
            b"TERM=xterm-256color",
            b"SHELL=/bin/brush",
            b"KUMO_GRANT=fs",
        ]
    }
}

/// Which shell Sora enters immediately after a successful `INDRA login` (PLAN/028 NS4).
///
/// Accounts whose `/etc/passwd` shell is `/bin/brush` launch native `brush` directly (falling back
/// to the in-Sora `kumoza` recovery shell if `bin/brush` is absent from the initrd or exits);
/// accounts naming `/bin/kumoza` enter `kumoza` directly. — PEREGRINE
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoginShellAction {
    /// Stay at Sora's built-in `kumoza` recovery shell prompt.
    RecoveryKumoza,
    /// Spawn native `bin/brush` as the user's login shell.
    NativeBrush,
}

/// Decide the post-login shell from the authenticated `/etc/passwd` record.
pub fn login_shell_action(user: Option<SessionUser>) -> LoginShellAction {
    match user {
        Some(u) if u.shell.as_str() == "/bin/brush" => LoginShellAction::NativeBrush,
        _ => LoginShellAction::RecoveryKumoza,
    }
}

/// Relibc signal-channel message tags (PROPOSAL/004, SH6-b).
pub const SIGNAL_MSG_MASKS: u8 = b'M';
pub const SIGNAL_MSG_SIGNAL: u8 = b'S';
pub const SIGINT_NUM: u8 = 2;

/// Action Sora takes when `0x03` (Ctrl-C) arrives during an active terminal session. — PEREGRINE
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TerminalCtrlCAction {
    /// Pass `0x03` raw to the child's stdin (editor, or shell while line-editor raw mode cleared `ISIG`).
    ForwardRaw,
    /// Echo `^C\r\n` and deliver `[b'S', SIGINT, 1]` over the child's signal channel (group-forwarded).
    SendSigintGroup,
    /// Echo `^C\r\n` without delivering a signal (child explicitly ignored `SIGINT`).
    Ignore,
}

/// Pure Ctrl-C routing policy for interactive terminal sessions (PLAN/028 NS3). — PEREGRINE
pub const fn decide_terminal_ctrl_c(
    kind: TerminalSessionKind,
    mode: ttyd::TerminalMode,
    has_signal_channel: bool,
    ignored_mask: u64,
) -> TerminalCtrlCAction {
    if !matches!(kind, TerminalSessionKind::Shell) || !has_signal_channel || !mode.isig {
        return TerminalCtrlCAction::ForwardRaw;
    }
    let sigint_bit = 1u64 << (SIGINT_NUM as usize - 1);
    if ignored_mask & sigint_bit != 0 {
        TerminalCtrlCAction::Ignore
    } else {
        TerminalCtrlCAction::SendSigintGroup
    }
}

/// Decode a relibc `[b'M', caught_le64, ignored_le64]` disposition update from a child's signal
/// channel. Returns `None` for any shorter or differently tagged frame. — PEREGRINE
pub fn decode_signal_masks_msg(bytes: &[u8]) -> Option<(u64, u64)> {
    if bytes.len() < 17 || bytes[0] != SIGNAL_MSG_MASKS {
        return None;
    }
    let caught = u64::from_le_bytes(bytes[1..9].try_into().ok()?);
    let ignored = u64::from_le_bytes(bytes[9..17].try_into().ok()?);
    Some((caught, ignored))
}

/// Encode a group-forwarded signal delivery message (`[b'S', signo, 1]`). — PEREGRINE
pub const fn encode_signal_group_msg(sig: u8) -> [u8; 3] {
    [SIGNAL_MSG_SIGNAL, sig, 1]
}

/// The grid drv-fb's console has on a `width` x `height` framebuffer, as the window size a
/// full-screen program should paint (J557). `None` when not even one cell fits, or the grid
/// cannot be expressed in a `winsize`.
pub fn console_window(width: u32, height: u32) -> Option<ttyd::WindowSize> {
    // The presenter reserves a view band above the text console (F1a). Both sides derive the
    // console grid from the same shared layout, so a full-screen program never paints past
    // the rows drv-fb actually owns.
    let region = kumo_graphics::console_region(width, height);
    let columns = u16::try_from(region.width / CONSOLE_CELL_PX.0).ok()?;
    let rows = u16::try_from(region.height / CONSOLE_CELL_PX.1).ok()?;
    (rows > 0 && columns > 0).then_some(ttyd::WindowSize { rows, columns })
}

#[cfg(test)]
mod tests {
    extern crate alloc;
    extern crate std;

    use super::*;

    #[test]
    fn sysctl_conf_sets_the_console_level_like_linux() {
        assert_eq!(sysctl_console_level(b""), None);
        assert_eq!(sysctl_console_level(b"# kernel.printk = 3 4 1 3\n"), None);
        assert_eq!(sysctl_console_level(b"kernel.printk = 3 4 1 3\n"), Some(2));
        assert_eq!(
            sysctl_console_level(b"  kernel.printk=4\n"),
            Some(3),
            "quiet's level"
        );
        assert_eq!(sysctl_console_level(b"-kernel/printk = 8 4 1 7"), Some(7));
        assert_eq!(sysctl_console_level(b"kernel.printk = 1\r\n"), Some(0));
        assert_eq!(
            sysctl_console_level(
                b"kernel.printk = 7\nnet.ipv4.ip_forward = 1\nkernel.printk = 4 4 1 7\n"
            ),
            Some(3),
            "the last assignment wins"
        );
        assert_eq!(
            sysctl_console_level(b"kernel.printk = 4\nkernel.printk = x\n"),
            Some(3)
        );
        assert_eq!(
            sysctl_console_level(b"kernel.printk =\n; kernel.printk = 1\n"),
            None
        );
        assert_eq!(sysctl_console_level(b"kernel.printk_ratelimit = 5\n"), None);
    }

    #[test]
    fn shell_routes_follow_the_root() {
        use ShellRoute::*;
        let none = RootState::Initrd;
        assert_eq!(shell_route(b"/", none), Initrd);
        assert_eq!(shell_route(b"/etc/passwd", none), Initrd);
        assert_eq!(shell_route(b"/tmp", none), Scratch(b"/"));
        assert_eq!(shell_route(b"/tmp/a", none), Scratch(b"/a"));
        assert_eq!(shell_route(b"/tmpfoo", none), Initrd);
        let root = RootState::Mounted;
        assert_eq!(shell_route(b"/", root), Root(b"/"));
        assert_eq!(shell_route(b"/tmp/a", root), Root(b"/tmp/a"));
        assert_eq!(shell_route(b"/home/crux", root), Root(b"/home/crux"));
        assert_eq!(shell_route(b"/mediafoo", root), Root(b"/mediafoo"));
        for state in [none, root, RootState::Lost] {
            assert_eq!(shell_route(b"/media", state), MediaRoot);
            assert_eq!(
                shell_route(b"/media/KUMO/x", state),
                Media {
                    name: b"KUMO",
                    path: b"/x"
                }
            );
        }
        let lost = RootState::Lost;
        assert_eq!(shell_route(b"/", lost), Initrd);
        assert_eq!(
            shell_route(b"/tmp/a", lost),
            RootLost,
            "no silent FAT after a loss"
        );
    }

    #[test]
    fn redoxfs_uuid_is_read_from_the_header() {
        let mut sector = [0u8; 4096];
        assert_eq!(redoxfs_uuid(&sector), None);
        sector[..8].copy_from_slice(b"RedoxFS\0");
        sector[16..32].copy_from_slice(b"0123456789abcdef");
        assert_eq!(redoxfs_uuid(&sector), Some(*b"0123456789abcdef"));
        assert_eq!(redoxfs_uuid(&sector[..20]), None);
        assert_eq!(&uuid_hex(&[0xab; 16])[..4], b"abab");
    }
    use alloc::vec::Vec;
    use drv_fb::{Console, BG, GLYPH_H, GLYPH_W};
    use kumo_i2c_hid::{BootMouseReport, MouseButtons};
    use std::alloc::{GlobalAlloc, Layout, System};

    struct TestFramebuffer {
        pixels: *mut u32,
        layout: Layout,
        len: usize,
    }

    impl TestFramebuffer {
        fn new(len: usize) -> Self {
            let layout = Layout::array::<u32>(len).unwrap();
            // The linked KUMO runtime installs a 256 KiB bootstrap allocator;
            // host framebuffers must not invoke its target growth SVC. — KESTREL
            let pixels = unsafe { System.alloc_zeroed(layout) as *mut u32 };
            assert!(!pixels.is_null());
            Self {
                pixels,
                layout,
                len,
            }
        }

        fn pixels(&self) -> &[u32] {
            unsafe { core::slice::from_raw_parts(self.pixels, self.len) }
        }
    }

    impl Drop for TestFramebuffer {
        fn drop(&mut self) {
            unsafe { System.dealloc(self.pixels as *mut u8, self.layout) };
        }
    }

    #[test]
    fn full_kilo_repaint_reaches_pixels_and_final_cursor_through_short_writes() {
        check_kilo_repaint(80, 24);
        check_kilo_repaint(80, 30);
        check_kilo_repaint(200, 56);
    }

    fn check_kilo_repaint(columns: usize, rows: usize) {
        let width = columns * GLYPH_W;
        let height = rows * GLYPH_H;
        let mut repaint = Vec::from(b"\x1b[?25l\x1b[H".as_slice());
        for row in 0..rows - 2 {
            repaint.resize(repaint.len() + columns, b'A' + row as u8);
            repaint.extend_from_slice(b"\x1b[39m\x1b[0K\r\n");
        }
        repaint.extend_from_slice(b"\x1b[0K\x1b[7m");
        repaint.resize(repaint.len() + columns, b'S');
        repaint.extend_from_slice(
            b"\x1b[0m\r\n\x1b[0KHELP: Ctrl-S = save | Ctrl-Q = quit\x1b[2;3H\x1b[?25h",
        );
        assert!(repaint.len() > ttyd::REPLY_BUF_BYTES);
        let actual = TestFramebuffer::new(width * height);
        let mut console = unsafe { Console::new(actual.pixels, width, height, width) };
        let mut relayed = Vec::new();
        // Match relibc's bounded stdout messages, then the console's short writes.
        // At 200x56 the status and final cursor are in the third message. — KESTREL
        for payload in repaint.chunks(kumo_ipc::MAX_INLINE_BYTES) {
            let message = Message::new(1, payload, &[]).unwrap();
            let mut receive = [0u8; kumo_ipc::MAX_INLINE_BYTES];
            receive[..message.bytes.len()].copy_from_slice(message.bytes);
            assert!(relay_console_output(
                &receive[..message.bytes.len()],
                |chunk| {
                    assert!(chunk.len() <= 256);
                    let accepted = chunk.len().min(73);
                    console.write(&chunk[..accepted]);
                    relayed.extend_from_slice(&chunk[..accepted]);
                    accepted as u64
                }
            ));
        }
        assert_eq!(relayed, repaint);
        let expected = TestFramebuffer::new(width * height);
        let mut reference = unsafe { Console::new(expected.pixels, width, height, width) };
        reference.write(&repaint);
        assert!(actual.pixels().iter().eq(expected.pixels()));
        assert_eq!(actual.pixels()[GLYPH_H * width + 2 * GLYPH_W], 0x00ff_ffff);
        assert!(actual.pixels()[(rows - 1) * GLYPH_H * width..]
            .iter()
            .any(|&p| p != BG));
    }

    #[test]
    fn session_reset_clears_the_whole_screen_and_homes_a_default_colored_prompt() {
        for (width, height) in [(1600, 900), (640, 480)] {
            let actual = TestFramebuffer::new(width * height);
            let mut console = unsafe { Console::new(actual.pixels, width, height, width) };
            console.write(b"\x1b[31;44m\x1b[7mold editor text\x1b[2;3H\x1b[?25h");
            // Include the four sub-cell scanlines at the bottom of a 900px display.
            // Nothing from the previous screen may survive the session. — KESTREL
            unsafe { core::slice::from_raw_parts_mut(actual.pixels, actual.len).fill(0x00ab_cdef) };
            console.write(CONSOLE_SESSION_RESET);
            console.write(b"\x1b[?25l");
            assert!(actual.pixels().iter().all(|&p| p == BG));
            console.write(b"\x1b[?25h");
            kumoza::WorkingDirectory::default().write_prompt(|bytes| console.write(bytes));
            assert!(actual.pixels()[..width * GLYPH_H].iter().any(|&p| p != BG));
            assert!(actual.pixels()[width * GLYPH_H..].iter().all(|&p| p == BG));

            let expected = TestFramebuffer::new(width * height);
            let mut reference = unsafe { Console::new(expected.pixels, width, height, width) };
            reference.write(b"\x1b[?25h[MUREX /]> ");
            assert!(actual.pixels().iter().eq(expected.pixels()));
        }
    }

    #[test]
    fn console_relay_stops_on_zero_error_or_invalid_acknowledgement() {
        for result in [0, u64::MAX, 5] {
            let mut calls = 0;
            assert!(!relay_console_output(b"tail", |_| {
                calls += 1;
                result
            }));
            assert_eq!(calls, 1);
        }
    }

    #[test]
    fn root_logic_is_host_testable() {
        let sora = Sora::new();
        let request = Message::call(ROOT_SERVER_ORDINAL_ECHO, b"ping", &[]).unwrap();
        let reply = sora.echo(request).unwrap();
        assert_eq!(reply.bytes, b"ping");
        assert_eq!(reply.header.ordinal, ROOT_SERVER_ORDINAL_ECHO);

        let supervised = SupervisedServer {
            process: Handle(3),
            client: Handle(5),
        };
        assert_eq!(supervised.process, Handle(3));
        assert_eq!(supervised.client, Handle(5));

        let service = SupervisedService {
            recipe: ServerRecipe {
                name: "ttyd",
                image_path: "bin/ttyd",
                restart: RestartPolicy::OnFailure,
            },
            instance: supervised,
        };
        assert_eq!(service.recipe.image_path, "bin/ttyd");
        assert_eq!(service.recipe.restart, RestartPolicy::OnFailure);
        assert_eq!(service.instance.process, Handle(3));
        assert_eq!(service.instance.client, Handle(5));
        assert!(!RestartPolicy::Never.should_restart(false));
        assert!(!RestartPolicy::Never.should_restart(true));
        assert!(!RestartPolicy::OnFailure.should_restart(false));
        assert!(RestartPolicy::OnFailure.should_restart(true));
        assert!(RestartPolicy::Always.should_restart(false));
        assert!(RestartPolicy::Always.should_restart(true));

        let handles = [Some(Handle(7)), None, Some(Handle(11))];
        let mut seen = [Handle(0); 2];
        let mut count = 0;
        let all_closed = close_handles(&handles, |handle| {
            seen[count] = handle;
            count += 1;
            if handle == Handle(7) {
                Errno::BadHandle.status()
            } else {
                Errno::Ok.status()
            }
        });
        assert!(!all_closed);
        assert_eq!(seen, [Handle(7), Handle(11)]);

        let mut closed = Handle(0);
        assert!(close_handles_except(&handles, &[Handle(7)], |handle| {
            closed = handle;
            Errno::Ok.status()
        }));
        assert_eq!(closed, Handle(11));
    }

    #[test]
    fn pointer_state_starts_centered_and_sanitizes_empty_bounds() {
        let pointer = PointerState::new(1920, 1080);
        assert_eq!(pointer.width(), 1920);
        assert_eq!(pointer.height(), 1080);
        assert_eq!(pointer.position(), PointerPosition { x: 960, y: 540 });
        assert_eq!(pointer.buttons(), 0);
        assert_eq!(pointer.events(), 0);

        let empty = PointerState::new(0, 0);
        assert_eq!(empty.width(), 1);
        assert_eq!(empty.height(), 1);
        assert_eq!(empty.position(), PointerPosition { x: 0, y: 0 });
    }

    #[test]
    fn pointer_state_applies_signed_deltas_buttons_and_clamps() {
        let mut pointer = PointerState::new(4, 3);
        pointer.apply_boot_mouse(BootMouseReport {
            buttons: MouseButtons::from_bits(MouseButtons::LEFT | 0x80),
            x_delta: 1,
            y_delta: -1,
        });
        assert_eq!(pointer.position(), PointerPosition { x: 3, y: 0 });
        assert_eq!(pointer.buttons(), MouseButtons::LEFT);
        assert_eq!(pointer.events(), 1);

        pointer.apply_boot_mouse(BootMouseReport {
            buttons: MouseButtons::from_bits(MouseButtons::RIGHT | MouseButtons::MIDDLE),
            x_delta: 100,
            y_delta: 100,
        });
        assert_eq!(pointer.position(), PointerPosition { x: 3, y: 2 });
        assert_eq!(
            pointer.buttons(),
            MouseButtons::RIGHT | MouseButtons::MIDDLE
        );
        assert_eq!(pointer.events(), 2);

        pointer.apply_boot_mouse(BootMouseReport {
            buttons: MouseButtons::from_bits(0),
            x_delta: -100,
            y_delta: -100,
        });
        assert_eq!(pointer.position(), PointerPosition { x: 0, y: 0 });
        assert_eq!(pointer.buttons(), 0);
        assert_eq!(pointer.events(), 3);
    }

    #[test]
    fn i2c_hid_policy_builds_multi_device_probe_plan_and_selects_keyboard() {
        let dtb = include_bytes!("../../../sc8280xp-lenovo-thinkpad-x13s.dtb");
        let discovery =
            discover_i2c_hid_runtime_topology(dtb).expect("X13s i2c21 HID runtime topology");

        assert_eq!(
            summarize_i2c_hid_bus(&discovery.bus),
            I2cHidBusSummary {
                total: 3,
                keyboards: 1,
                touchpads: 2,
                unknown: 0,
            }
        );

        let plan = discovery.pinctrl_plan.expect("X13s i2c21 TLMM plan");
        assert_eq!(plan.updates().len(), 15);
        assert_eq!(plan.updates()[0].offset, 0x51000);
        assert_eq!(plan.updates()[14].offset, 0xb6000);

        let probe_plan = discovery.probe_plan.expect("X13s i2c21 probe plan");
        assert_eq!(probe_plan.devices().len(), 3);
        assert_eq!(probe_plan.required_count(), 1);
        assert_eq!(probe_plan.optional_count(), 2);
        assert!(probe_plan.can_skip_missing_address(0x15));
        assert!(probe_plan.can_skip_missing_address(0x2c));
        assert!(!probe_plan.can_skip_missing_address(0x68));

        let keyboard = select_i2c_hid_keyboard_probe(&discovery).expect("keyboard probe config");
        assert_eq!(keyboard.i2c_address, 0x68);
        assert_eq!(keyboard.hid_descriptor_register, 1);
        assert_eq!(keyboard.attention_irq, kumo_abi::tlmm_gpio_irq(104, 8));

        let optional = select_i2c_hid_optional_probe_candidates(&discovery);
        assert_eq!(optional.candidates().len(), 2);
        assert_eq!(
            select_i2c_hid_optional_attention_irq(&discovery),
            Some(kumo_abi::tlmm_gpio_irq(182, 8))
        );
    }

    #[test]
    fn restart_budget_gives_up_after_its_cap() {
        // A zero cap refuses immediately: a service that may not be restarted is given
        // up on its first death, consuming nothing.
        let mut none = RestartBudget::new(0);
        assert!(none.exhausted());
        assert!(!none.try_consume());

        // A cap of two grants exactly two attempts, then refuses every further one and
        // reports exhaustion. try_consume on a spent budget stays false and is a no-op.
        let mut budget = RestartBudget::new(2);
        assert!(!budget.exhausted());
        assert!(budget.try_consume());
        assert!(!budget.exhausted());
        assert!(budget.try_consume());
        assert!(budget.exhausted());
        assert!(!budget.try_consume());
        assert!(!budget.try_consume());
        assert!(budget.exhausted());
    }

    #[test]
    fn restart_backoff_doubles_and_stays_capped() {
        let mut backoff = RestartBackoff::new(50, 200);
        assert_eq!(backoff.next_delay_ns(), 50);
        assert_eq!(backoff.next_delay_ns(), 100);
        assert_eq!(backoff.next_delay_ns(), 200);
        assert_eq!(backoff.next_delay_ns(), 200);

        // An initial delay above the cap starts at the cap; multiplication cannot wrap.
        let mut capped = RestartBackoff::new(u64::MAX, 7);
        assert_eq!(capped.next_delay_ns(), 7);
        assert_eq!(capped.next_delay_ns(), 7);
    }

    #[test]
    fn the_log_mirror_chains_on_retirement_and_polls_when_idle() {
        // A retired present consumed a frame start, so the gate itself paces the next pass;
        // without one the mirror keeps its historical 250 ms tail poll. — TIMBERDOODLE
        assert_eq!(log_mirror_delay(true), LOG_MIRROR_CHAIN_NS);
        assert_eq!(log_mirror_delay(false), LOG_MIRROR_IDLE_NS);
        assert_eq!(LOG_MIRROR_IDLE_NS, 250_000_000);
        assert!(LOG_MIRROR_CHAIN_NS < LOG_MIRROR_IDLE_NS);
    }

    #[test]
    fn a_labelled_stick_mounts_under_its_label() {
        assert_eq!(
            MediaName::new(Some(*b"STICKY     "), 0x4567_13f4).as_bytes(),
            b"STICKY"
        );
        assert_eq!(
            MediaName::new(Some(*b"KUMO_DATA.1"), 0).as_bytes(),
            b"KUMO_DATA.1"
        );
    }

    #[test]
    fn an_unnamed_stick_mounts_under_its_serial() {
        // CRUX's J543 stick's data volume serial, as Linux would show it.
        assert_eq!(MediaName::new(None, 0x4567_13f4).as_bytes(), b"4567-13F4");
        assert_eq!(MediaName::new(None, 0).as_bytes(), b"0000-0000");
        assert_eq!(
            MediaName::new(Some([b' '; 11]), 0xdead_beef).as_bytes(),
            b"DEAD-BEEF"
        );
        assert_eq!(MediaName::new(Some([0; 11]), 0x1).as_bytes(), b"0000-0001");
    }

    #[test]
    fn a_label_never_needs_quoting_or_hides_itself() {
        assert_eq!(
            MediaName::new(Some(*b"MY DISK    "), 0).as_bytes(),
            b"MY_DISK"
        );
        assert_eq!(
            MediaName::new(Some(*b"A/B*C?     "), 0).as_bytes(),
            b"A_B_C_"
        );
        assert_eq!(
            MediaName::new(Some(*b".HIDDEN    "), 0).as_bytes(),
            b"_HIDDEN"
        );
        assert_eq!(
            MediaName::new(Some(*b"\xc9T\xc9        "), 0).as_bytes(),
            b"_T_"
        );
    }

    #[test]
    fn mount_takes_a_plain_name_as_given() {
        assert_eq!(MediaName::chosen(b"CT").unwrap().as_bytes(), b"CT");
        let longest = [b'a'; MEDIA_NAME_MAX];
        assert_eq!(MediaName::chosen(&longest).unwrap().as_bytes(), longest);
        assert_eq!(MediaName::chosen(&[b'a'; MEDIA_NAME_MAX + 1]), None);
        for refused in [
            b"".as_slice(),
            b".hidden",
            b"..",
            b"MY DISK",
            b"a/b",
            b"\xc9T",
        ] {
            assert_eq!(MediaName::chosen(refused), None, "{refused:?}");
        }
        // A volume's own name always fits beside a chosen one.
        assert!(MediaName::new(Some(*b"KUMO_DATA.1"), 0).as_bytes().len() <= MEDIA_NAME_MAX);
    }

    #[test]
    fn a_mount_point_is_one_media_directory() {
        assert_eq!(mount_point(b"/media/CT").unwrap().as_bytes(), b"CT");
        for refused in [
            b"/media".as_slice(),
            b"/media/",
            b"/media/CT/sub",
            b"/tmp/CT",
            b"/mediaCT",
            b"/media/.CT",
        ] {
            assert_eq!(mount_point(refused), None, "{refused:?}");
        }
    }

    #[test]
    fn a_volume_is_recognized_by_its_first_sector() {
        let mut sector = [0u8; 512];
        assert_eq!(Filesystem::detect(&sector), None, "blank");
        sector[..8].copy_from_slice(b"RedoxFS\0");
        assert_eq!(Filesystem::detect(&sector), Some(Filesystem::RedoxFs));
        let mut fat32 = [0u8; 512];
        fat32[82..87].copy_from_slice(b"FAT32");
        fat32[510] = 0x55;
        fat32[511] = 0xAA;
        assert_eq!(Filesystem::detect(&fat32), Some(Filesystem::Fat32));
        let mut fat16 = [0u8; 512];
        fat16[54..59].copy_from_slice(b"FAT16");
        fat16[510..512].copy_from_slice(&[0x55, 0xAA]);
        assert_eq!(Filesystem::detect(&fat16), Some(Filesystem::Fat32));
        fat16[511] = 0;
        assert_eq!(Filesystem::detect(&fat16), None, "no boot signature");
        assert_eq!(Filesystem::detect(&[0u8; 100]), None, "short");
    }

    #[test]
    fn disks_are_named_by_their_storage_slot() {
        assert_eq!(&disk_path(0), b"/dev/disk0s1");
        assert_eq!(&disk_path(2), b"/dev/disk2s1");
        assert_eq!(&disk_path(NVME_STORAGE), b"/dev/disk3s1");
        for index in 0..STORAGE_DEVICES {
            assert_eq!(parse_disk(&disk_path(index)), Some(index));
        }
        // j933: the NVMe root is the NVMe disk's second slice, never a positional sixth disk.
        assert_eq!(&disk_path(NVME_ROOT_STORAGE), b"/dev/disk3s2");
        assert_eq!(parse_disk(b"/dev/disk6s1"), None);
        assert_eq!(
            StorageTransport::of(NVME_ROOT_STORAGE),
            StorageTransport::Nvme
        );
        assert!(!StorageTransport::of(NVME_ROOT_STORAGE).auto_mounts());
        // USB slots keep their controller numbers; NVMe is its own slot and never auto-mounts.
        for (index, transport) in [
            StorageTransport::Usb(0),
            StorageTransport::Usb(1),
            StorageTransport::Usb(2),
            StorageTransport::Nvme,
            StorageTransport::Ram,
            StorageTransport::Virtio,
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(StorageTransport::of(index), transport);
            assert_eq!(transport.auto_mounts(), index != NVME_STORAGE);
            assert_eq!(
                transport.filesystem(),
                if index == WORK_STORAGE {
                    Filesystem::RedoxFs
                } else {
                    Filesystem::Fat32
                }
            );
        }
        assert_eq!(StorageTransport::Nvme.name(), b"nvme");
        assert_eq!(&disk_path(WORK_STORAGE), b"/dev/disk4s1");
        assert_eq!(&disk_path(VIRTIO_STORAGE), b"/dev/disk5s1");
        for refused in [
            b"/dev/disk6s1".as_slice(),
            b"/dev/disk0s2",
            b"/dev/disk0",
            b"disk0s1",
            b"/dev/disk10s1",
            b"/dev/sda1",
        ] {
            assert_eq!(parse_disk(refused), None, "{refused:?}");
        }
    }

    #[test]
    fn media_paths_route_to_their_volume_and_path() {
        assert_eq!(media_route(b"/media"), MediaRoute::Root);
        assert_eq!(media_route(b"/media/"), MediaRoute::Root);
        assert_eq!(
            media_route(b"/media/KUMO"),
            MediaRoute::Volume {
                name: b"KUMO",
                path: b"/"
            }
        );
        assert_eq!(
            media_route(b"/media/KUMO/"),
            MediaRoute::Volume {
                name: b"KUMO",
                path: b"/"
            }
        );
        assert_eq!(
            media_route(b"/media/KUMO/LOREM_JP.TXT"),
            MediaRoute::Volume {
                name: b"KUMO",
                path: b"/LOREM_JP.TXT"
            }
        );
        assert_eq!(
            media_route(b"/media/4567-13F4/EFI/BOOT"),
            MediaRoute::Volume {
                name: b"4567-13F4",
                path: b"/EFI/BOOT"
            }
        );
    }

    #[test]
    fn other_paths_are_not_media() {
        assert_eq!(media_route(b"etc/autoexec"), MediaRoute::Elsewhere);
        assert_eq!(media_route(b"/mediafoo"), MediaRoute::Elsewhere);
        assert_eq!(media_route(b"media/KUMO"), MediaRoute::Elsewhere);
        assert_eq!(media_route(b""), MediaRoute::Elsewhere);
    }

    #[test]
    fn scratch_mount_and_relative_paths_stay_in_the_canonical_namespace() {
        assert_eq!(scratch_path(b"/tmp"), Some(b"/".as_slice()));
        assert_eq!(
            scratch_path(b"/tmp/HELLO.TXT"),
            Some(b"/HELLO.TXT".as_slice())
        );
        assert_eq!(scratch_path(b"/tmp-other"), None);
        assert_eq!(scratch_path(b"tmp"), None);
        let mut cwd = kumoza::WorkingDirectory::default();
        cwd.change("/media/KUMO", |_| Ok(())).unwrap();
        let path = cwd.resolve("LOREM_JP.TXT").unwrap();
        assert_eq!(
            media_route(path.as_bytes()),
            MediaRoute::Volume {
                name: b"KUMO",
                path: b"/LOREM_JP.TXT",
            }
        );
        let scratch = cwd.resolve("../../tmp/HELLO.TXT").unwrap();
        assert_eq!(
            scratch_path(scratch.as_bytes()),
            Some(b"/HELLO.TXT".as_slice())
        );
        assert_eq!(media_route(scratch.as_bytes()), MediaRoute::Elsewhere);
    }

    #[test]
    fn console_window_is_drv_fbs_own_grid() {
        // J557: the size Kilo is told must be the grid drv-fb actually draws.
        assert_eq!(CONSOLE_CELL_PX, (GLYPH_W as u32, GLYPH_H as u32));
        let window = |w, h| console_window(w, h).map(|s| (s.rows, s.columns));
        assert_eq!(window(1600, 900), Some((37, 160)));
        assert_eq!(window(800, 600), Some((22, 80)));
        assert_eq!(window(640, 480), Some((16, 64)));
        assert_eq!(window(7, 900), None);
        assert_eq!(window(u32::MAX, 900), None);
        // Too short for the view band: the console keeps the whole display.
        assert_eq!(window(800, 287), Some((14, 80)));
    }

    #[test]
    fn dmesg_levels_read_as_digits_or_names() {
        assert_eq!(parse_log_level(b"0"), Some(0));
        assert_eq!(parse_log_level(b"7"), Some(7));
        assert_eq!(parse_log_level(b"notice"), Some(5));
        assert_eq!(parse_log_level(b"warning"), Some(4));
        assert_eq!(parse_log_level(b"debug"), Some(7));
        for bad in [b"8".as_slice(), b"", b"loud", b"77"] {
            assert_eq!(parse_log_level(bad), None);
        }
        assert_eq!(log_level_name(5), Some(b"notice".as_slice()));
        assert_eq!(log_level_name(8), None);
        assert_eq!(log_level_name(u64::MAX), None);
        for level in 0..8u8 {
            assert_eq!(
                parse_log_level(log_level_name(level.into()).unwrap()),
                Some(level)
            );
        }
    }

    #[test]
    fn id_prints_like_coreutils() {
        use kumo_identity::protocol::Subject;
        let mut subject = Subject {
            name: "crux",
            uid: 1000,
            gid: 1000,
            group: "crux",
            home: "/home/crux",
            shell: "/bin/kumoza",
            root: false,
            may_log_in: true,
            admin: false,
        };
        let mut out = alloc::string::String::new();
        write_id(&subject, &mut out).unwrap();
        assert_eq!(out, "uid=1000(crux) gid=1000(crux) groups=1000(crux)\n");
        subject.group = "";
        out.clear();
        write_id(&subject, &mut out).unwrap();
        assert_eq!(out, "uid=1000(crux) gid=1000 groups=1000\n");
    }

    #[test]
    fn login_asks_name_then_password_and_pauses_after_three_failures() {
        let mut login = Login::default();
        assert_eq!(login.line(b"  "), LoginStep::AskName);
        assert_eq!(login.line(b" crux "), LoginStep::AskPassword);
        assert_eq!(login.stage(), LoginStage::Password);
        assert_eq!(
            login.line(b"pw"),
            LoginStep::Check {
                name: "crux",
                password: b"pw"
            }
        );
        assert_eq!(login.stage(), LoginStage::Name);
        assert!(!login.failed());
        // Something that cannot be an account still gets a password prompt, then a check with
        // no name, which fails like any other.
        assert_eq!(login.line(b"Robert'); DROP"), LoginStep::AskPassword);
        assert_eq!(
            login.line(b""),
            LoginStep::Check {
                name: "",
                password: b""
            }
        );
        assert!(!login.failed());
        assert!(login.failed());
        assert_eq!(login.stage(), LoginStage::Paused);
        assert_eq!(login.line(b"crux"), LoginStep::Ignore);
        login.resume();
        assert_eq!(login.line(b"crux"), LoginStep::AskPassword);
        // A terminal restart mid-password goes back to the name and forgives nothing.
        login.restart();
        assert_eq!(login.stage(), LoginStage::Name);
        assert!(!login.failed() && !login.failed() && login.failed());
    }

    #[test]
    fn a_session_user_keeps_what_id_needs() {
        let subject = kumo_identity::protocol::Subject {
            name: "root",
            uid: 0,
            gid: 0,
            group: "root",
            home: "/root",
            shell: "/bin/kumoza",
            root: true,
            may_log_in: true,
            admin: true,
        };
        let user = SessionUser::new(&subject).unwrap();
        assert_eq!(user.subject(), subject);
        let long = "/".repeat(129);
        assert_eq!(
            SessionUser::new(&kumo_identity::protocol::Subject {
                home: &long,
                ..subject
            }),
            None
        );
    }

    #[test]
    fn the_hostname_is_the_first_plain_line() {
        assert_eq!(hostname(b"INDRA\n").as_str(), "INDRA");
        assert_eq!(hostname(b"  indra.local \nextra").as_str(), "indra.local");
        for bad in [&b""[..], b"\n", b"bad host\n", b"a/b", b"\xff"] {
            assert_eq!(hostname(bad).as_str(), "kumo");
        }
    }

    #[test]
    fn the_shell_may_not_read_the_shadow_file() {
        assert!(!shell_may_read(b"/etc/shadow"));
        for path in [
            b"/etc/passwd".as_slice(),
            b"/etc/group",
            b"/etc/hostname",
            b"/etc/shadowy",
        ] {
            assert!(shell_may_read(path));
        }
    }
}

//j720
/// Decode the GPU clock source and divider from `CRU_CLKSEL_CON158` and `CON161`, mirroring
/// `hal/kumo-hal-aarch64/src/mali.rs`'s `MaliG610ClockStatus` decoder exactly. The kernel
/// HAL is not a userland dependency, so this small mirror is deliberate; keep the two in
/// step. — TIMBERDOODLE
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GpuClock {
    pub parent: u8,
    pub divider: u32,
    pub pvtpll: bool,
    pub osc: bool,
}

pub fn decode_gpu_clock(clksel158: u32, clksel161: u32) -> GpuClock {
    GpuClock {
        parent: ((clksel158 >> 5) & 0b111) as u8,
        divider: (clksel158 & 0x1f) + 1,
        pvtpll: clksel158 & (1 << 14) != 0,
        osc: clksel161 & (1 << 2) != 0,
    }
}

impl GpuClock {
    pub fn parent_name(&self) -> &'static str {
        match self.parent {
            0 => "gpll",
            1 => "cpll",
            2 => "aupll",
            3 => "npll",
            4 => "spll",
            _ => "reserved",
        }
    }

    /// The effective rate when the parent is the 1188 MHz GPLL (DESIGN/020); any other
    /// parent or PVTPLL is reported as unknown rather than guessed. — TIMBERDOODLE
    pub fn rate_mhz(&self, gpll_mhz: u32) -> Option<u32> {
        if !self.pvtpll && self.parent == 0 {
            Some(gpll_mhz / self.divider)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod gpu_lane_tests {
    use super::*;

    #[test]
    fn marker_names_view_or_churn_on_its_first_line() {
        assert_eq!(gpu_lane(b"view\n"), Some(GpuLane::View));
        assert_eq!(gpu_lane(b"churn"), Some(GpuLane::Churn));
        assert_eq!(gpu_lane(b"  view \r\nchurn\n"), Some(GpuLane::View));
    }

    #[test]
    fn anything_else_is_refused_not_guessed() {
        for bad in [
            &b""[..],
            b"\n",
            b"View\n",
            b"views\n",
            b"churn view\n",
            b"\nview\n",
            b"native\n",
            b"default\n",
            b"vi\xffew",
        ] {
            assert_eq!(gpu_lane(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn only_marked_lanes_keep_the_view() {
        assert!(!GpuLane::Default.keeps_view());
        assert!(GpuLane::View.keeps_view());
        assert!(GpuLane::Churn.keeps_view());
        assert_eq!(GpuLane::Churn.name(), b"churn");
        assert_eq!(GpuLane::View.name(), b"view");
    }
}

#[cfg(test)]
mod gpu_clock_tests {
    use super::*;

    #[test]
    fn decodes_gpll_six_as_the_ratified_boot_rate() {
        // DESIGN/020: GPLL/6 = 198 MHz; CLKSEL_CON158 holds parent [7:5] and divider [4:0].
        let clock = decode_gpu_clock(5, 0);
        assert_eq!(clock.parent_name(), "gpll");
        assert_eq!(clock.divider, 6);
        assert_eq!(clock.rate_mhz(1188), Some(198));
        assert!(!clock.pvtpll);
    }

    #[test]
    fn pvtpll_and_foreign_parents_never_guess_a_rate() {
        let pvtpll = decode_gpu_clock(1 << 14, 1 << 2);
        assert!(pvtpll.pvtpll && pvtpll.osc);
        assert_eq!(pvtpll.rate_mhz(1188), None);
        let spll = decode_gpu_clock(4 << 5, 0);
        assert_eq!(spll.parent_name(), "spll");
        assert_eq!(spll.rate_mhz(1188), None);
    }
}

#[cfg(test)]
mod intensity_tests {
    use super::RestartIntensity;
    #[test]
    fn burst_refused_and_sliding_boundary_does_not_double_the_limit() {
        let mut p = RestartIntensity::<3>::new(100);
        assert!(p.try_consume(98));
        assert!(p.try_consume(99));
        assert!(p.try_consume(100));
        assert!(!p.try_consume(101));
        assert!(!p.try_consume(197));
        assert!(p.try_consume(198));
        assert!(!p.try_consume(198));
        assert!(p.try_consume(199));
        assert!(p.try_consume(200));
        assert!(!p.try_consume(201));
    }
    #[test]
    fn stable_service_can_recover_later_but_bad_clock_or_empty_policy_refuses() {
        let mut p = RestartIntensity::<1>::new(20);
        assert!(p.try_consume(5));
        assert!(!p.try_consume(4));
        assert!(!p.try_consume(24));
        assert!(p.try_consume(25));
        assert!(p.try_consume(u64::MAX));
        assert!(!p.try_consume(0));
        assert!(!RestartIntensity::<0>::new(20).try_consume(1));
        assert!(!RestartIntensity::<1>::new(0).try_consume(1));
    }

    #[test]
    fn terminal_session_kind_keeps_editor_watchdog_and_spares_shell() {
        use super::{SessionUser, ShellEnv, TerminalSessionKind, Text};

        assert_eq!(TerminalSessionKind::from_raw(0), None);
        assert_eq!(
            TerminalSessionKind::from_raw(TerminalSessionKind::Editor.to_raw()),
            Some(TerminalSessionKind::Editor)
        );
        assert_eq!(
            TerminalSessionKind::from_raw(TerminalSessionKind::Shell.to_raw()),
            Some(TerminalSessionKind::Shell)
        );
        assert!(TerminalSessionKind::Editor.has_silent_key_watchdog());
        assert!(TerminalSessionKind::Editor.clears_screen_on_transition());
        assert!(!TerminalSessionKind::Shell.has_silent_key_watchdog());
        assert!(!TerminalSessionKind::Shell.clears_screen_on_transition());

        let fallback = ShellEnv::for_session(None);
        assert_eq!(
            fallback.pairs(),
            [
                &b"HOME=/"[..],
                &b"USER=root"[..],
                &b"PATH=/usr/bin:/bin:/opt/rust/bin:/initrd/bin:/"[..],
                &b"TERM=xterm-256color"[..],
                &b"SHELL=/bin/brush"[..],
                &b"KUMO_GRANT=fs"[..],
            ]
        );

        let user = SessionUser {
            name: Text::new("crux").unwrap(),
            group: Text::new("crux").unwrap(),
            home: Text::new("/home/crux").unwrap(),
            shell: Text::new("/bin/brush").unwrap(),
            uid: 1000,
            gid: 1000,
            root: false,
            admin: true,
        };
        let env = ShellEnv::for_session(Some(user));
        assert_eq!(env.pairs()[0], b"HOME=/home/crux");
        assert_eq!(env.pairs()[1], b"USER=crux");
        assert_eq!(env.pairs()[5], b"KUMO_GRANT=fs");

        assert_eq!(
            super::login_shell_action(None),
            super::LoginShellAction::RecoveryKumoza
        );
        assert_eq!(
            super::login_shell_action(Some(user)),
            super::LoginShellAction::NativeBrush
        );
        let recovery_user = SessionUser {
            shell: Text::new("/bin/kumoza").unwrap(),
            ..user
        };
        assert_eq!(
            super::login_shell_action(Some(recovery_user)),
            super::LoginShellAction::RecoveryKumoza
        );
    }

    #[test]
    fn ctrl_c_routes_by_session_kind_isig_and_signal_masks() {
        use super::{
            decide_terminal_ctrl_c, decode_signal_masks_msg, encode_signal_group_msg,
            TerminalCtrlCAction, TerminalSessionKind, SIGINT_NUM, SIGNAL_MSG_MASKS,
            SIGNAL_MSG_SIGNAL,
        };

        // Editors always receive raw 0x03.
        assert_eq!(
            decide_terminal_ctrl_c(
                TerminalSessionKind::Editor,
                ttyd::TerminalMode::cooked(),
                true,
                0
            ),
            TerminalCtrlCAction::ForwardRaw
        );
        // Shell in raw mode (reedline editing, ISIG=false) receives raw 0x03.
        assert_eq!(
            decide_terminal_ctrl_c(
                TerminalSessionKind::Shell,
                ttyd::TerminalMode::raw(),
                true,
                0
            ),
            TerminalCtrlCAction::ForwardRaw
        );
        // Shell in cooked mode (ISIG=true) routes Ctrl-C as group SIGINT unless ignored.
        assert_eq!(
            decide_terminal_ctrl_c(
                TerminalSessionKind::Shell,
                ttyd::TerminalMode::cooked(),
                true,
                0
            ),
            TerminalCtrlCAction::SendSigintGroup
        );
        assert_eq!(
            decide_terminal_ctrl_c(
                TerminalSessionKind::Shell,
                ttyd::TerminalMode::cooked(),
                true,
                1u64 << (SIGINT_NUM as usize - 1)
            ),
            TerminalCtrlCAction::Ignore
        );
        assert_eq!(
            decide_terminal_ctrl_c(
                TerminalSessionKind::Shell,
                ttyd::TerminalMode::cooked(),
                false,
                0
            ),
            TerminalCtrlCAction::ForwardRaw
        );

        let mut msg = [0u8; 17];
        msg[0] = SIGNAL_MSG_MASKS;
        msg[1..9].copy_from_slice(&0x02u64.to_le_bytes());
        msg[9..17].copy_from_slice(&0x10u64.to_le_bytes());
        assert_eq!(decode_signal_masks_msg(&msg), Some((0x02, 0x10)));
        assert_eq!(decode_signal_masks_msg(&msg[..16]), None);
        assert_eq!(
            encode_signal_group_msg(SIGINT_NUM),
            [SIGNAL_MSG_SIGNAL, 2, 1]
        );
    }
}
