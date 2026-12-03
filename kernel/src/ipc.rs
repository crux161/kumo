//j731
//j824
//j825
//j871
//J966_r33_006

use alloc::vec::Vec;

use kumo_abi::{Handle, KoId, ObjectKind, Rights, Signals};
use kumo_ipc::{Message, MessageHeader, MAX_INLINE_BYTES, MAX_MESSAGE_HANDLES};

use crate::object::{HandleReferences, KernelObject, ObjectError, ObjectManager, OwnedHandleEntry};
use crate::task::Process;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IpcError {
    BadHandle,
    WrongType,
    AccessDenied,
    TableFull,
    TooManyBytes,
    TooManyHandles,
    ShouldWait,
    PeerClosed,
    NotChannel,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct IpcReport {
    pub channels: usize,
    pub ports: usize,
    pub calls: usize,
    pub bytes: usize,
    pub handle_count: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KernelMessage {
    pub header: MessageHeader,
    bytes: Vec<u8>,
    handles: Vec<Handle>,
    transfers: Vec<OwnedHandleEntry>,
}

impl KernelMessage {
    pub fn new(ordinal: u32, bytes: &[u8], handles: &[Handle]) -> Result<Self, IpcError> {
        Self::from_borrowed(Message::new(ordinal, bytes, handles).map_err(map_message_error)?)
    }

    pub fn call(ordinal: u32, bytes: &[u8], handles: &[Handle]) -> Result<Self, IpcError> {
        Self::from_borrowed(Message::call(ordinal, bytes, handles).map_err(map_message_error)?)
    }

    pub fn reply_to(request: &Self, bytes: &[u8], handles: &[Handle]) -> Result<Self, IpcError> {
        let mut reply = Self::new(request.header.ordinal, bytes, handles)?;
        reply.header = reply.header.is_reply();
        Ok(reply)
    }

    pub fn from_borrowed(message: Message<'_>) -> Result<Self, IpcError> {
        if message.bytes.len() > MAX_INLINE_BYTES {
            return Err(IpcError::TooManyBytes);
        }
        if message.handles.len() > MAX_MESSAGE_HANDLES {
            return Err(IpcError::TooManyHandles);
        }

        Ok(Self {
            header: message.header,
            bytes: message.bytes.to_vec(),
            handles: message.handles.to_vec(),
            transfers: Vec::new(),
        })
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn handles(&self) -> &[Handle] {
        &self.handles
    }

    fn attach_transfers(&mut self, transfers: Vec<OwnedHandleEntry>) {
        self.transfers = transfers;
    }

    fn install_transfers(&mut self, process: &mut Process) -> Result<(), IpcError> {
        let mut installed = Vec::new();
        installed
            .try_reserve(self.transfers.len())
            .map_err(|_| IpcError::TableFull)?;
        for entry in &self.transfers {
            match process.handles_mut().insert_entry(entry.clone()) {
                Ok(handle) => installed.push(handle),
                Err(error) => {
                    // Roll back every target grant, retaining the queued owners for a
                    // retry. No copied metadata substitutes for ownership. — KESTREL
                    for handle in installed {
                        process.handles_mut().close(handle)?;
                    }
                    return Err(error.into());
                }
            }
        }
        self.handles = installed;
        self.header.handles_len = self.handles.len() as u32;
        self.transfers.clear();
        Ok(())
    }
}

impl From<ObjectError> for IpcError {
    fn from(error: ObjectError) -> Self {
        match error {
            ObjectError::BadHandle => Self::BadHandle,
            ObjectError::WrongType => Self::WrongType,
            ObjectError::AccessDenied => Self::AccessDenied,
            ObjectError::TableFull => Self::TableFull,
        }
    }
}

fn map_message_error(error: kumo_ipc::MessageError) -> IpcError {
    match error {
        kumo_ipc::MessageError::TooManyBytes => IpcError::TooManyBytes,
        kumo_ipc::MessageError::TooManyHandles => IpcError::TooManyHandles,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChannelEnd {
    Left,
    Right,
}

//j824
/// Both endpoints of the channel pair that owns a koid, with the pair's stable registry
/// index. `peer_kernel_retained` marks an opposite end with no owning handle (the kernel's
/// half of a root channel); AX2 v1 refuses to call such an end. — TIMBERDOODLE
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ChannelEndpoints {
    pub pair: usize,
    pub end: ChannelEnd,
    pub end_koid: KoId,
    pub peer: ChannelEnd,
    pub peer_koid: KoId,
    pub peer_kernel_retained: bool,
}

//J973_r39_002
/// Messages a bounded write may leave queued in one inbox. A `ChannelWrite` that sets
/// `CHANNEL_WRITE_BOUNDED` (relibc's pipes and stdout) finds the inbox full at this many and
/// answers `ShouldWait`; a resident child then parks until the reader drains it. Plain writes
/// are not limited: servers, Sora and the kernel keep their protocols. `yes | head` is the
/// reason: an unbounded writer behind a reader that has stopped grew the 8 MiB kernel heap
/// until an allocation failed. — TEAL
pub const INBOX_BOUND_MESSAGES: usize = 64;
/// Payload bytes a bounded write may leave queued in one inbox: Linux's default pipe size.
pub const INBOX_BOUND_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug)]
struct EndpointState {
    object: KernelObject,
    inbox: Vec<KernelMessage>,
    open: bool,
    //j719
    /// Counts the handles that still own this endpoint. A close may only reap the inbox
    /// once this observer says no owner remains; the kernel-retained end of a root
    /// channel has no observer and is never reaped. — TIMBERDOODLE
    references: Option<crate::object::HandleReferences>,
    /// Messages ever read from this endpoint's inbox (J966_r33_006): with the inbox length
    /// it tells whether a given queued message has been consumed, while writes continue.
    reads: u64,
}

impl EndpointState {
    /// Payload bytes queued in this inbox. Linear, but the bounded path consults it only
    /// below [`INBOX_BOUND_MESSAGES`] messages, or right after a read.
    fn queued_bytes(&self) -> usize {
        self.inbox.iter().map(|message| message.bytes().len()).sum()
    }
}

#[derive(Clone, Debug)]
pub struct ChannelPair {
    left: EndpointState,
    right: EndpointState,
}

#[derive(Clone, Debug)]
pub struct IpcRegistry {
    channels: Vec<ChannelPair>,
    ports: Vec<Port>,
}

impl IpcRegistry {
    pub const fn new() -> Self {
        Self {
            channels: Vec::new(),
            ports: Vec::new(),
        }
    }

    /// Create a root channel: one endpoint goes to `process` as a handle, the other
    /// is retained by the kernel. Returns `(process_handle, stable_pair_id, kernel_end)`.
    /// The kernel reads/writes `kernel_end` via [`channel_pair_mut`](Self::channel_pair_mut).
    pub fn root_channel_create(
        &mut self,
        objects: &mut ObjectManager,
        process: &mut Process,
    ) -> Result<(Handle, usize, ChannelEnd), IpcError> {
        let mut channel = ChannelPair::new(objects);
        //j719
        let (right, right_references) = process.handles_mut().insert_channel(
            channel.object(ChannelEnd::Right),
            Rights::READ | Rights::WRITE | Rights::TRANSFER | Rights::DUPLICATE | Rights::WAIT,
        )?;
        channel.set_references(None, Some(right_references));
        // AX4: retain an endpoint koid rather than a Vec slot, since reclamation moves
        // slots and must never retarget a kernel-owned channel. — TIMBERDOODLE
        let id = channel.object(ChannelEnd::Left).koid().0 as usize;
        self.channels.push(channel);
        Ok((right, id, ChannelEnd::Left))
    }

    pub fn channel_create(
        &mut self,
        objects: &mut ObjectManager,
        process: &mut Process,
    ) -> Result<(Handle, Handle), IpcError> {
        let mut channel = ChannelPair::new(objects);
        //j719
        let (left, left_references) = process.handles_mut().insert_channel(
            channel.object(ChannelEnd::Left),
            Rights::READ | Rights::WRITE | Rights::TRANSFER | Rights::DUPLICATE | Rights::WAIT,
        )?;
        let (right, right_references) = process.handles_mut().insert_channel(
            channel.object(ChannelEnd::Right),
            Rights::READ | Rights::WRITE | Rights::TRANSFER | Rights::DUPLICATE | Rights::WAIT,
        )?;
        channel.set_references(Some(left_references), Some(right_references));
        self.channels.push(channel);
        Ok((left, right))
    }

    pub fn port_create(
        &mut self,
        objects: &mut ObjectManager,
        process: &mut Process,
    ) -> Result<Handle, IpcError> {
        //j825
        // AX4: mint the same ownership observer channels use. Every duplicate, transfer or
        // queued grant clones the handle's Rc, so the port record can be reclaimed with its
        // last owner instead of outliving the process that made it. — TIMBERDOODLE
        let mut port = Port::new(objects);
        let (handle, references) = process.handles_mut().insert_referenced(
            port.object(),
            Rights::WAIT | Rights::TRANSFER | Rights::DUPLICATE,
        )?;
        port.references = Some(references);
        self.ports.push(port);
        Ok(handle)
    }

    pub fn port_wait(&mut self, process: &Process, port: Handle) -> Result<PortPacket, IpcError> {
        let port_entry = process
            .handles()
            .require(port, ObjectKind::Port, Rights::WAIT)?;
        self.port_mut_by_koid(port_entry.koid)?.wait()
    }

    pub fn port_queue_signal(
        &mut self,
        process: &Process,
        port: Handle,
        source: KoId,
        signals: Signals,
    ) -> Result<(), IpcError> {
        let port_entry = process
            .handles()
            .require(port, ObjectKind::Port, Rights::WAIT)?;
        self.port_mut_by_koid(port_entry.koid)?
            .queue_signal(source, signals);
        Ok(())
    }

    /// Signal a port directly by koid (no process handle lookup). Used by
    /// port-channel bindings when a message arrives on a bound channel.
    pub fn port_queue_signal_by_koid(&mut self, port_koid: KoId, source: KoId, signals: Signals) {
        if let Ok(port) = self.port_mut_by_koid(port_koid) {
            port.queue_signal(source, signals);
        }
    }

    pub fn channel_write(
        &mut self,
        process: &mut Process,
        channel: Handle,
        message: Message<'_>,
    ) -> Result<(), IpcError> {
        self.channel_write_with(process, channel, message, false)
    }

    //J973_r39_002
    /// A write that respects [`INBOX_BOUND_MESSAGES`] / [`INBOX_BOUND_BYTES`]: a full peer
    /// inbox answers `ShouldWait` and the caller keeps its message and handles.
    pub fn channel_write_bounded(
        &mut self,
        process: &mut Process,
        channel: Handle,
        message: Message<'_>,
    ) -> Result<(), IpcError> {
        self.channel_write_with(process, channel, message, true)
    }

    fn channel_write_with(
        &mut self,
        process: &mut Process,
        channel: Handle,
        message: Message<'_>,
        bounded: bool,
    ) -> Result<(), IpcError> {
        let channel_entry =
            process
                .handles()
                .require(channel, ObjectKind::Channel, Rights::WRITE)?;
        let end = self.channel_end_for(channel_entry.koid)?;
        let mut transfers = Vec::new();
        for (index, handle) in message.handles.iter().enumerate() {
            if message.handles[..index].contains(handle) {
                return Err(IpcError::BadHandle);
            }
            let entry = process.handles().get(*handle)?;
            if !entry.rights.contains(Rights::TRANSFER) {
                return Err(IpcError::AccessDenied);
            }
            transfers.push(process.handles().clone_entry(*handle)?);
        }

        let source_handles = message.handles;
        let mut message = KernelMessage::from_borrowed(message)?;
        message.attach_transfers(transfers);
        let channel = self.channel_mut_by_koid(channel_entry.koid)?;
        if bounded {
            channel.write_bounded(end, message)?;
        } else {
            channel.write(end, message)?;
        }

        for &handle in source_handles {
            process.handles_mut().close(handle)?;
        }
        Ok(())
    }

    pub fn channel_read(
        &mut self,
        process: &mut Process,
        channel: Handle,
    ) -> Result<KernelMessage, IpcError> {
        let channel_entry =
            process
                .handles()
                .require(channel, ObjectKind::Channel, Rights::READ)?;
        let end = self.channel_end_for(channel_entry.koid)?;
        let channel = self.channel_mut_by_koid(channel_entry.koid)?;
        // Keep the front message in its inbox until all receiver grants are installed.
        // A full receiver table cannot destroy the last queued capability. — KESTREL
        if let Some(message) = channel.endpoint_mut(end).inbox.first_mut() {
            message.install_transfers(process)?;
        }
        channel.read(end)
    }

    pub fn channel_call<F>(
        &mut self,
        process: &mut Process,
        channel: Handle,
        request: Message<'_>,
        server: F,
    ) -> Result<KernelMessage, IpcError>
    where
        F: FnOnce(KernelMessage) -> Result<KernelMessage, IpcError>,
    {
        let channel_entry = process.handles().require(
            channel,
            ObjectKind::Channel,
            Rights::READ | Rights::WRITE,
        )?;
        let end = self.channel_end_for(channel_entry.koid)?;
        let request = KernelMessage::from_borrowed(request)?;
        let channel = self.channel_mut_by_koid(channel_entry.koid)?;
        channel.call(end, request, server)
    }

    fn channel_end_for(&self, koid: KoId) -> Result<ChannelEnd, IpcError> {
        for channel in &self.channels {
            if channel.object(ChannelEnd::Left).koid() == koid {
                return Ok(ChannelEnd::Left);
            }
            if channel.object(ChannelEnd::Right).koid() == koid {
                return Ok(ChannelEnd::Right);
            }
        }
        Err(IpcError::NotChannel)
    }

    /// True when any queued message still owns a transferred handle for `koid`. A queued
    /// capability is not in any process table until the receiver reads it, so a VMO release
    /// must consult the mailboxes as well as every process. — TIMBERDOODLE
    pub fn koid_queued(&self, koid: KoId) -> bool {
        self.channels.iter().any(|channel| {
            [&channel.left, &channel.right].iter().any(|endpoint| {
                endpoint
                    .inbox
                    .iter()
                    .any(|message| message.transfers.iter().any(|entry| entry.koid == koid))
            })
        })
    }

    pub fn peer_koid_for(&self, koid: KoId) -> Result<KoId, IpcError> {
        for channel in &self.channels {
            if channel.object(ChannelEnd::Left).koid() == koid {
                return Ok(channel.object(ChannelEnd::Right).koid());
            }
            if channel.object(ChannelEnd::Right).koid() == koid {
                return Ok(channel.object(ChannelEnd::Left).koid());
            }
        }
        Err(IpcError::NotChannel)
    }

    //j824
    /// The endpoints and stable pair index that own `koid`. Used by the AX2 call path to
    /// reach the peer inbox and to reject calls to the kernel-retained end. — TIMBERDOODLE
    pub(crate) fn endpoints_for(&self, koid: KoId) -> Result<ChannelEndpoints, IpcError> {
        for (pair, channel) in self.channels.iter().enumerate() {
            for end in [ChannelEnd::Left, ChannelEnd::Right] {
                if channel.object(end).koid() == koid {
                    let opposite = peer(end);
                    return Ok(ChannelEndpoints {
                        pair,
                        end,
                        end_koid: koid,
                        peer: opposite,
                        peer_koid: channel.object(opposite).koid(),
                        peer_kernel_retained: channel.endpoint(opposite).references.is_none(),
                    });
                }
            }
        }
        Err(IpcError::NotChannel)
    }

    //j824
    /// Deliver one synchronous call request from the caller's endpoint into its peer's
    /// inbox. Rights, depth and kernel-retained-end policy are the engine's job; this owns
    /// only the registry half, so a request can never be forged through a foreign handle.
    pub(crate) fn install_call(
        &mut self,
        caller_end_koid: KoId,
        message: KernelMessage,
    ) -> Result<ChannelEndpoints, IpcError> {
        let endpoints = self.endpoints_for(caller_end_koid)?;
        let channel = self.channel_mut_by_koid(caller_end_koid)?;
        channel.write(endpoints.end, message)?;
        Ok(endpoints)
    }

    //j824
    /// Remove the queued message a legacy `ChannelWrite` left behind after it completed a
    /// parked call with the same bytes. Searches from the back so an older byte-identical
    /// message survives. Ordinary ordinal-1, flag-0 writes only. — TIMBERDOODLE
    pub(crate) fn remove_message_with_bytes(&mut self, end_koid: KoId, bytes: &[u8]) -> bool {
        let Ok(end) = self.channel_end_for(end_koid) else {
            return false;
        };
        let Ok(channel) = self.channel_mut_by_koid(end_koid) else {
            return false;
        };
        let inbox = &mut channel.endpoint_mut(end).inbox;
        if let Some(index) = inbox.iter().rposition(|message| {
            message.header.ordinal == 1 && message.header.flags == 0 && message.bytes() == bytes
        }) {
            inbox.remove(index);
            true
        } else {
            false
        }
    }

    //J973_r39_002
    /// After a read from the endpoint `koid`: the koid of the peer end whose parked bounded
    /// writers may resume, once the inbox has drained to half its bound. `None` above the
    /// low-water mark, so a full pipe wakes its writer once per half-buffer, not per message.
    pub fn writers_to_wake_after_read(&self, koid: KoId) -> Option<KoId> {
        let endpoints = self.endpoints_for(koid).ok()?;
        let channel = self.channels.get(endpoints.pair)?;
        channel
            .below_low_water(endpoints.end)
            .then_some(endpoints.peer_koid)
    }

    /// Report the pending [`Signals`] on the channel endpoint identified by `koid`
    /// (`READABLE` iff its inbox is non-empty, plus `WRITABLE`/`PEER_CLOSED` per peer
    /// state). Read-only. Used by the `ChannelRead` re-arm to decide whether a bound
    /// port still owes the reader a wake for a message left behind by a coalesced burst.
    pub fn channel_signals_by_koid(&self, koid: KoId) -> Result<Signals, IpcError> {
        for channel in &self.channels {
            if channel.object(ChannelEnd::Left).koid() == koid {
                return Ok(channel.signals(ChannelEnd::Left));
            }
            if channel.object(ChannelEnd::Right).koid() == koid {
                return Ok(channel.signals(ChannelEnd::Right));
            }
        }
        Err(IpcError::NotChannel)
    }

    /// Access a kernel-retained pair by its stable ID from [`Self::root_channel_create`].
    pub fn channel_pair_mut(&mut self, id: usize) -> Option<&mut ChannelPair> {
        self.channel_mut_by_koid(KoId(id as u64)).ok()
    }

    fn channel_mut_by_koid(&mut self, koid: KoId) -> Result<&mut ChannelPair, IpcError> {
        for channel in &mut self.channels {
            if channel.object(ChannelEnd::Left).koid() == koid
                || channel.object(ChannelEnd::Right).koid() == koid
            {
                return Ok(channel);
            }
        }
        Err(IpcError::NotChannel)
    }

    //j731
    /// Registry sizes for the J731 census. Since AX4, a port is removed when its last
    /// owning handle closes, so this is the live port count, not every port ever created.
    /// — TIMBERDOODLE
    pub fn port_count(&self) -> usize {
        self.ports.len()
    }

    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }

    fn port_mut_by_koid(&mut self, koid: KoId) -> Result<&mut Port, IpcError> {
        for port in &mut self.ports {
            if port.object().koid() == koid {
                return Ok(port);
            }
        }
        Err(IpcError::BadHandle)
    }

    //j871
    /// True while some handle other than the one just released — a duplicate in any
    /// table, a staged grant or a queued transfer — still owns the endpoint `koid`
    /// (SH4). Unknown koids and observer-less endpoints answer false. — TEAL
    pub fn endpoint_still_owned(&mut self, koid: KoId) -> bool {
        let Ok(end) = self.channel_end_for(koid) else {
            return false;
        };
        self.channel_mut_by_koid(koid).is_ok_and(|channel| {
            channel
                .endpoint(end)
                .references
                .as_ref()
                .is_some_and(|references| references.is_referenced())
        })
    }

    //j719
    /// Close the endpoint named by `koid` and, only when this close removed its last
    /// owning handle, reap what it still holds: its inbox — messages no surviving owner
    /// can ever read — and, through every dropped transfer that carries a channel
    /// endpoint, that endpoint too when its own last owner is likewise gone. A dropped
    /// capability is closed the way a closed handle would be, so the carried endpoint's
    /// peer observes `PEER_CLOSED` instead of waiting on something that no longer exists.
    /// Returns every peer koid that must be signalled/woken: the direct peer and any
    /// cascaded peers. — TIMBERDOODLE
    pub fn close_by_koid(&mut self, koid: KoId) -> Result<Vec<KoId>, IpcError> {
        let end = self.channel_end_for(koid)?;
        let mut signals = Vec::new();
        let mut carried = Vec::new();
        //j871
        // SH4: a duplicated endpoint closes with its LAST owner. Before this, any one
        // handle's close marked the endpoint closed and signalled the peer while a
        // duplicate still lived elsewhere — a spawned child's pipe ends died the moment
        // the parent dropped its own copies. An endpoint without an observer (a root
        // channel's kernel-retained end) cannot prove ownership and closes as before.
        // — TEAL
        if self.endpoint_still_owned(koid) {
            return Ok(Vec::new());
        }
        {
            let channel = self.channel_mut_by_koid(koid)?;
            channel.close(end);
            if channel.endpoint(peer(end)).open {
                signals.push(channel.object(peer(end)).koid());
            }
            if last_owner(channel.endpoint(end)) {
                collect_carried_transfers(channel.endpoint_mut(end), &mut carried);
            }
        }
        while let Some(carried_koid) = carried.pop() {
            let Ok(carried_end) = self.channel_end_for(carried_koid) else {
                continue;
            };
            let Ok(channel) = self.channel_mut_by_koid(carried_koid) else {
                continue;
            };
            if !channel.endpoint(carried_end).open || !last_owner(channel.endpoint(carried_end)) {
                continue;
            }
            channel.close(carried_end);
            if channel.endpoint(peer(carried_end)).open {
                signals.push(channel.object(peer(carried_end)).koid());
            }
            collect_carried_transfers(channel.endpoint_mut(carried_end), &mut carried);
        }
        //j825
        // AX4: once neither endpoint has an owner, the pair is unreachable forever. Drop it
        // here (the last close call) so a spawn/teardown cycle leaves no channel record.
        // — TIMBERDOODLE
        self.reap_unowned_channels();
        Ok(signals)
    }

    ///j825
    /// AX4: remove a channel pair whose endpoints are both closed and unowned. The inbox
    /// vectors (and their retained capacity) are freed with the record; each inbox was
    /// already drained by the `last_owner` close. Kernel-retained root ends have no
    /// observer, so a root channel is never reaped. Returns how many pairs were dropped.
    /// — TIMBERDOODLE
    pub fn reap_unowned_channels(&mut self) -> usize {
        let mut removed = 0;
        let mut index = 0;
        while index < self.channels.len() {
            let pair = &self.channels[index];
            let dead = |end: ChannelEnd| {
                let endpoint = pair.endpoint(end);
                !endpoint.open && last_owner(endpoint)
            };
            if dead(ChannelEnd::Left) && dead(ChannelEnd::Right) {
                self.channels.remove(index);
                removed += 1;
            } else {
                index += 1;
            }
        }
        removed
    }

    ///j825
    /// AX4: remove every port whose last owning handle is gone, returning the koids so the
    /// caller can drop their bindings. A port built directly with `Port::new` has no
    /// observer and is never reclaimed. — TIMBERDOODLE
    pub fn take_unreferenced_ports(&mut self) -> Vec<KoId> {
        let mut removed = Vec::new();
        let mut index = 0;
        while index < self.ports.len() {
            let unreferenced = self.ports[index]
                .references
                .as_ref()
                .is_some_and(|references| !references.is_referenced());
            if unreferenced {
                removed.push(self.ports.remove(index).object.koid());
            } else {
                index += 1;
            }
        }
        removed
    }

    ///j825
    /// Release channel/port vector capacity that a burst of actors left high-watered.
    /// `shrink_to_fit` may decline the move if the allocator cannot satisfy it, so this is
    /// safe on a teardown path; the sparse threshold keeps ordinary traffic from churning.
    /// — TIMBERDOODLE
    pub fn shrink_sparse(&mut self) {
        // AX4: the burst tail is what survives a capacity fill. A slack of `2 * len + 8`
        // keeps an ordinary open/close oscillation from reallocating (a push doubles, so a
        // doubled capacity is still within the band) while leaving only a few elements of
        // dead capacity once a 1024-pair high-water mark is behind us. 64 elements was
        // 7 KiB of channels alone — more than the final AX4 census gate allows.
        // — TIMBERDOODLE
        if self.channels.capacity() > self.channels.len() * 2 + 8 {
            self.channels.shrink_to_fit();
        }
        if self.ports.capacity() > self.ports.len() * 2 + 8 {
            self.ports.shrink_to_fit();
        }
    }

    ///j825
    /// AX4: exact capacity release at process teardown. [`Self::shrink_sparse`] tolerates up
    /// a geometric band of slack so ordinary close traffic does not reallocate; a
    /// teardown burst is the one point where every byte of that slack is worth reclaiming, so
    /// this drops it unconditionally. `shrink_to_fit` keeps the old block if the allocator
    /// cannot satisfy the move, which keeps this safe on an out-of-memory teardown. A fill of
    /// 288 actors leaves the channels vector at a 1024-pair high-water mark; the slack alone
    /// is tens of KiB, more than the AX4 heap gate allows to survive the cycle. — TIMBERDOODLE
    pub fn compact(&mut self) {
        self.channels.shrink_to_fit();
        self.ports.shrink_to_fit();
    }

    ///j825
    /// Backing-vector capacities `(channels, ports)`, for the AX4 reclamation tests. — TIMBERDOODLE
    #[cfg(test)]
    pub fn capacities(&self) -> (usize, usize) {
        (self.channels.capacity(), self.ports.capacity())
    }
}

impl Default for IpcRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ChannelPair {
    pub fn new(objects: &mut ObjectManager) -> Self {
        Self {
            left: EndpointState {
                object: objects.create(ObjectKind::Channel),
                inbox: Vec::new(),
                open: true,
                references: None,
                reads: 0,
            },
            right: EndpointState {
                object: objects.create(ObjectKind::Channel),
                inbox: Vec::new(),
                open: true,
                references: None,
                reads: 0,
            },
        }
    }

    pub fn object(&self, end: ChannelEnd) -> KernelObject {
        self.endpoint(end).object
    }

    pub fn peer_object(&self, end: ChannelEnd) -> KernelObject {
        self.endpoint(peer(end)).object
    }

    pub fn signals(&self, end: ChannelEnd) -> Signals {
        let endpoint = self.endpoint(end);
        let peer = self.endpoint(peer(end));
        let mut signals = Signals::empty();
        if !endpoint.inbox.is_empty() {
            signals |= Signals::READABLE;
        }
        if peer.open {
            signals |= Signals::WRITABLE;
        } else {
            signals |= Signals::PEER_CLOSED;
        }
        signals
    }

    pub fn write(&mut self, from: ChannelEnd, message: KernelMessage) -> Result<(), IpcError> {
        if !self.endpoint(peer(from)).open {
            return Err(IpcError::PeerClosed);
        }
        self.endpoint_mut(peer(from)).inbox.push(message);
        Ok(())
    }

    //J973_r39_002
    /// [`write`](Self::write) under the inbox bound. One message always fits an empty inbox;
    /// a kernel-retained peer (no ownership observer) is never limited, since the kernel
    /// drains those ends itself and would never wake a parked writer.
    pub fn write_bounded(
        &mut self,
        from: ChannelEnd,
        message: KernelMessage,
    ) -> Result<(), IpcError> {
        let target = self.endpoint(peer(from));
        if !target.open {
            return Err(IpcError::PeerClosed);
        }
        if target.references.is_some() && !target.inbox.is_empty() {
            let full = target.inbox.len() >= INBOX_BOUND_MESSAGES
                || target.queued_bytes() + message.bytes().len() > INBOX_BOUND_BYTES;
            if full {
                return Err(IpcError::ShouldWait);
            }
        }
        self.write(from, message)
    }

    /// True when `end`'s inbox holds at most half of either bound.
    pub fn below_low_water(&self, end: ChannelEnd) -> bool {
        let endpoint = self.endpoint(end);
        endpoint.inbox.len() <= INBOX_BOUND_MESSAGES / 2
            && endpoint.queued_bytes() <= INBOX_BOUND_BYTES / 2
    }

    /// The peer's read position: `reads + inbox.len()` is the count the peer will have read
    /// once everything `from` has written so far is consumed (J966_r33_006). — TEAL
    pub fn peer_drain_target(&self, from: ChannelEnd) -> u64 {
        let peer = self.endpoint(peer(from));
        peer.reads.wrapping_add(peer.inbox.len() as u64)
    }

    /// Messages the peer of `from` has read so far (J966_r33_006).
    pub fn peer_reads(&self, from: ChannelEnd) -> u64 {
        self.endpoint(peer(from)).reads
    }

    pub fn read(&mut self, end: ChannelEnd) -> Result<KernelMessage, IpcError> {
        if !self.endpoint(end).inbox.is_empty() {
            let endpoint = self.endpoint_mut(end);
            let message = endpoint.inbox.remove(0);
            endpoint.reads = endpoint.reads.wrapping_add(1);
            // AX4: a long-lived console/channel survives actor teardown. Release its burst
            // capacity as it drains; reclaiming only dead channel pairs leaves the console's
            // high-water allocation behind forever. Keep ordinary traffic inside the same
            // geometric slack band as the registry. — TIMBERDOODLE
            if endpoint.inbox.capacity() > endpoint.inbox.len().saturating_mul(2).saturating_add(8)
            {
                endpoint.inbox.shrink_to_fit();
            }
            return Ok(message);
        }
        // Inbox empty. A still-open peer means "wait for a future write" (ShouldWait → park); a
        // closed peer means end-of-stream — no writer is left, so report PeerClosed so a drainer
        // can stop instead of parking forever. This is the DESIGN/013 prerequisite that makes a
        // synchronous "spawn, then drain the child's stdout channel" terminate.
        if self.endpoint(peer(end)).open {
            Err(IpcError::ShouldWait)
        } else {
            Err(IpcError::PeerClosed)
        }
    }

    pub fn call<F>(
        &mut self,
        from: ChannelEnd,
        request: KernelMessage,
        server: F,
    ) -> Result<KernelMessage, IpcError>
    where
        F: FnOnce(KernelMessage) -> Result<KernelMessage, IpcError>,
    {
        self.write(from, request)?;
        let request = self.read(peer(from))?;
        let mut reply = server(request)?;
        reply.header = reply.header.is_reply();
        self.write(peer(from), reply)?;
        self.read(from)
    }

    pub fn close(&mut self, end: ChannelEnd) {
        self.endpoint_mut(end).open = false;
    }

    fn endpoint(&self, end: ChannelEnd) -> &EndpointState {
        match end {
            ChannelEnd::Left => &self.left,
            ChannelEnd::Right => &self.right,
        }
    }

    fn endpoint_mut(&mut self, end: ChannelEnd) -> &mut EndpointState {
        match end {
            ChannelEnd::Left => &mut self.left,
            ChannelEnd::Right => &mut self.right,
        }
    }

    //j719
    /// Attach the ownership observers minted when the endpoints' first handles were
    /// inserted. — TIMBERDOODLE
    fn set_references(
        &mut self,
        left: Option<crate::object::HandleReferences>,
        right: Option<crate::object::HandleReferences>,
    ) {
        self.left.references = left;
        self.right.references = right;
    }
}

fn peer(end: ChannelEnd) -> ChannelEnd {
    match end {
        ChannelEnd::Left => ChannelEnd::Right,
        ChannelEnd::Right => ChannelEnd::Left,
    }
}

//j719
/// True when no handle — table entry, staged grant or queued transfer — still owns this
/// endpoint. An endpoint without an observer (a root channel's kernel-retained end) can
/// never prove that, so it is never reaped. — TIMBERDOODLE
fn last_owner(endpoint: &EndpointState) -> bool {
    endpoint
        .references
        .as_ref()
        .is_some_and(|references| !references.is_referenced())
}

//j719
/// Drain one endpoint's inbox — no surviving owner can read it — and collect the koids of
/// channel endpoints carried by the dropped messages. — TIMBERDOODLE
fn collect_carried_transfers(endpoint: &mut EndpointState, carried: &mut Vec<KoId>) {
    for message in endpoint.inbox.drain(..) {
        for entry in message.transfers {
            if entry.kind == ObjectKind::Channel {
                carried.push(entry.koid);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PortPacket {
    pub source: KoId,
    pub signals: Signals,
}

#[derive(Clone, Debug)]
pub struct Port {
    object: KernelObject,
    packets: Vec<PortPacket>,
    //j825
    /// Counts the handles that still own this port; `None` only for a port a test built
    /// directly. `take_unreferenced_ports` reclaims the record when this says zero.
    /// — TIMBERDOODLE
    references: Option<HandleReferences>,
}

impl Port {
    pub fn new(objects: &mut ObjectManager) -> Self {
        Self {
            object: objects.create(ObjectKind::Port),
            packets: Vec::new(),
            references: None,
        }
    }

    pub const fn object(&self) -> KernelObject {
        self.object
    }

    pub fn queue_signal(&mut self, source: KoId, signals: Signals) {
        if let Some(packet) = self
            .packets
            .iter_mut()
            .find(|packet| packet.source == source)
        {
            packet.signals |= signals;
            return;
        }
        self.packets.push(PortPacket { source, signals });
    }

    pub fn wait(&mut self) -> Result<PortPacket, IpcError> {
        if self.packets.is_empty() {
            Err(IpcError::ShouldWait)
        } else {
            let packet = self.packets.remove(0);
            //j825
            // AX4: a fill/wake burst queues one packet per source and then drains them; once
            // the last packet is gone, drop the high-water capacity with it instead of keeping
            // it for the life of the port. The small cap keeps ordinary event traffic
            // (console/block/net wakeups, one packet at a time) allocation-free.
            // — TIMBERDOODLE
            if self.packets.is_empty() && self.packets.capacity() > 16 {
                self.packets.shrink_to_fit();
            }
            Ok(packet)
        }
    }

    pub fn signals(&self) -> Signals {
        if self.packets.is_empty() {
            Signals::empty()
        } else {
            Signals::READABLE
        }
    }
}

pub fn smoke() -> Result<IpcReport, IpcError> {
    let mut objects = ObjectManager::new();
    let mut channel = ChannelPair::new(&mut objects);
    let mut port = Port::new(&mut objects);

    let payload = b"sora?";
    let handles = [Handle(11), Handle(12)];
    channel.write(ChannelEnd::Left, KernelMessage::new(1, payload, &handles)?)?;
    let received = channel.read(ChannelEnd::Right)?;

    let request = KernelMessage::call(2, b"ping", &[])?;
    let reply = channel.call(ChannelEnd::Left, request, |request| {
        KernelMessage::reply_to(&request, b"pong", &[])
    })?;

    port.queue_signal(channel.object(ChannelEnd::Left).koid(), Signals::READABLE);
    let _packet = port.wait()?;

    Ok(IpcReport {
        channels: 1,
        ports: 1,
        calls: 1,
        bytes: received.bytes().len() + reply.bytes().len(),
        handle_count: received.handles().len() + reply.handles().len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    //J966_r33_006
    #[test]
    fn drain_target_marks_a_probe_consumed_while_writes_continue() {
        let mut objects = ObjectManager::new();
        let mut pair = ChannelPair::new(&mut objects);
        let log = |n| KernelMessage::new(n, b"log", &[]).unwrap();
        pair.write(ChannelEnd::Left, log(1)).unwrap();
        pair.write(ChannelEnd::Left, log(2)).unwrap();
        // The probe is the third queued message: it is consumed at three reads.
        pair.write(ChannelEnd::Left, KernelMessage::new(9, b"", &[]).unwrap())
            .unwrap();
        let target = pair.peer_drain_target(ChannelEnd::Left);
        assert_eq!(target, 3);
        pair.read(ChannelEnd::Right).unwrap();
        pair.write(ChannelEnd::Left, log(3)).unwrap(); // later writes do not move the target
        pair.read(ChannelEnd::Right).unwrap();
        assert!(pair.peer_reads(ChannelEnd::Left) < target);
        assert_eq!(pair.read(ChannelEnd::Right).unwrap().header.ordinal, 9);
        assert_eq!(pair.peer_reads(ChannelEnd::Left), target);
        // An empty read does not count.
        pair.read(ChannelEnd::Right).unwrap();
        assert!(pair.read(ChannelEnd::Right).is_err());
        assert_eq!(pair.peer_reads(ChannelEnd::Left), 4);
    }

    //j719
    #[test]
    fn live_channel_releases_burst_storage_without_losing_messages() {
        let mut objects = ObjectManager::new();
        let mut pair = ChannelPair::new(&mut objects);
        for ordinal in 0..1024 {
            pair.write(
                ChannelEnd::Left,
                KernelMessage::new(ordinal, b"burst", &[]).unwrap(),
            )
            .unwrap();
        }
        assert!(pair.endpoint(ChannelEnd::Right).inbox.capacity() >= 1024);
        for ordinal in 0..1024 {
            let message = pair.read(ChannelEnd::Right).unwrap();
            assert_eq!(message.header.ordinal, ordinal);
            assert_eq!(message.bytes(), b"burst");
        }
        assert!(pair.endpoint(ChannelEnd::Right).inbox.capacity() <= 8);
        pair.write(
            ChannelEnd::Left,
            KernelMessage::new(1024, b"after", &[]).unwrap(),
        )
        .unwrap();
        assert_eq!(pair.read(ChannelEnd::Right).unwrap().bytes(), b"after");
    }

    //J973_r39_002
    /// `yes | head`: a bounded writer stops at the inbox bound (by count or by bytes) and keeps
    /// its message and handle; plain writes are untouched; draining to half the bound names the
    /// writer's end for a wake, and a closed reader turns the bound into `PeerClosed`.
    #[test]
    fn bounded_writes_stop_at_the_inbox_bound_and_resume_at_low_water() {
        let mut objects = ObjectManager::new();
        let mut process = test_process(&mut objects);
        let mut ipc = IpcRegistry::new();
        let (left, right) = ipc.channel_create(&mut objects, &mut process).unwrap();
        let left_koid = process.handles().get(left).unwrap().koid;
        let right_koid = process.handles().get(right).unwrap().koid;
        for _ in 0..INBOX_BOUND_MESSAGES {
            ipc.channel_write_bounded(&mut process, left, Message::new(1, b"y\n", &[]).unwrap())
                .unwrap();
        }
        let (context_handle, _refs) = context(&mut objects, &mut process);
        assert_eq!(
            ipc.channel_write_bounded(
                &mut process,
                left,
                Message::new(1, b"y\n", &[context_handle]).unwrap()
            ),
            Err(IpcError::ShouldWait)
        );
        // The refused write moved nothing: the handle is still the writer's.
        assert!(process.handles().get(context_handle).is_ok());
        // A plain write is not limited (servers, Sora, the kernel).
        ipc.channel_write(&mut process, left, Message::new(1, b"plain", &[]).unwrap())
            .unwrap();
        // Above half the bound, a read wakes nobody; at half, it names the writer's end.
        // 65 queued (the bound plus the plain write): 33 reads reach half.
        for _ in 0..(INBOX_BOUND_MESSAGES / 2 + 1) {
            assert_eq!(ipc.writers_to_wake_after_read(right_koid), None);
            ipc.channel_read(&mut process, right).unwrap();
        }
        assert_eq!(ipc.writers_to_wake_after_read(right_koid), Some(left_koid));
        while ipc.channel_read(&mut process, right).is_ok() {}

        // The byte bound: sixteen full 4 KiB messages fill 64 KiB; one more byte waits.
        let page = [0u8; 4096];
        for _ in 0..(INBOX_BOUND_BYTES / page.len()) {
            ipc.channel_write_bounded(&mut process, left, Message::new(1, &page, &[]).unwrap())
                .unwrap();
        }
        assert_eq!(
            ipc.channel_write_bounded(&mut process, left, Message::new(1, b"x", &[]).unwrap()),
            Err(IpcError::ShouldWait)
        );
        // The reader exits: the parked writer's retry sees the closed pipe, not a full one.
        process.handles_mut().remove(right).unwrap();
        ipc.close_by_koid(right_koid).unwrap();
        assert_eq!(
            ipc.channel_write_bounded(&mut process, left, Message::new(1, b"x", &[]).unwrap()),
            Err(IpcError::PeerClosed)
        );
    }

    /// One message always fits an empty inbox, and a kernel-retained end is never bounded:
    /// the kernel drains those itself and would never wake a parked writer.
    #[test]
    fn bounded_writes_never_refuse_an_empty_inbox_or_a_kernel_end() {
        let mut objects = ObjectManager::new();
        let mut pair = ChannelPair::new(&mut objects);
        for _ in 0..(INBOX_BOUND_MESSAGES * 2) {
            let message = KernelMessage::new(1, b"k", &[]).unwrap();
            pair.write_bounded(ChannelEnd::Left, message).unwrap();
        }
        assert_eq!(
            pair.endpoint(ChannelEnd::Right).inbox.len(),
            INBOX_BOUND_MESSAGES * 2
        );
    }

    #[test]
    fn closing_one_duplicate_keeps_the_queued_config_for_the_survivor() {
        let mut objects = ObjectManager::new();
        let mut process = test_process(&mut objects);
        let mut ipc = IpcRegistry::new();
        let (left, right) = ipc.channel_create(&mut objects, &mut process).unwrap();
        let survivor = process
            .handles_mut()
            .duplicate(right, Rights::READ | Rights::WRITE)
            .unwrap();
        let (context_handle, _refs) = context(&mut objects, &mut process);
        ipc.channel_write(
            &mut process,
            left,
            Message::new(1, b"config", &[context_handle]).unwrap(),
        )
        .unwrap();
        // Closing one handle is not the end of the endpoint: the survivor still reads.
        let right_koid = process.handles().get(right).unwrap().koid;
        process.handles_mut().remove(right).unwrap();
        //j871
        // SH4: nor does the peer hear PEER_CLOSED while the survivor lives, and it can
        // still write to it; the survivor's own close is the one that signals. — TEAL
        let signals = ipc.close_by_koid(right_koid).unwrap();
        assert!(signals.is_empty());
        let received = ipc.channel_read(&mut process, survivor).unwrap();
        assert_eq!(received.bytes(), b"config");
        assert_eq!(received.handles().len(), 1);
        ipc.channel_write(&mut process, left, Message::new(1, b"more", &[]).unwrap())
            .unwrap();
        process.handles_mut().remove(survivor).unwrap();
        assert_eq!(ipc.close_by_koid(right_koid).unwrap().len(), 1);
        assert_eq!(
            ipc.channel_write(&mut process, left, Message::new(1, b"late", &[]).unwrap()),
            Err(IpcError::PeerClosed)
        );
    }

    //j719
    #[test]
    fn the_last_close_reaps_the_inbox_and_closes_carried_channel_ends() {
        let mut objects = ObjectManager::new();
        let mut sender = test_process(&mut objects);
        let mut ipc = IpcRegistry::new();
        let (a_left, a_right) = ipc.channel_create(&mut objects, &mut sender).unwrap();
        let a_left_koid = sender.handles().get(a_left).unwrap().koid;
        let a_right_koid = sender.handles().get(a_right).unwrap().koid;
        let (b_left, b_right) = ipc.channel_create(&mut objects, &mut sender).unwrap();
        let b_left_koid = sender.handles().get(b_left).unwrap().koid;
        let b_right_koid = sender.handles().get(b_right).unwrap().koid;
        ipc.channel_write(
            &mut sender,
            b_left,
            Message::new(1, b"carried end", &[a_left]).unwrap(),
        )
        .unwrap();
        assert!(ipc.koid_queued(a_left_koid));
        // The only handle to the receiving end goes; nothing else owns it.
        sender.handles_mut().remove(b_right).unwrap();
        let signals = ipc.close_by_koid(b_right_koid).unwrap();
        assert_eq!(signals.len(), 2);
        assert!(signals.contains(&b_left_koid));
        assert!(signals.contains(&a_right_koid));
        assert!(ipc
            .channel_signals_by_koid(a_right_koid)
            .unwrap()
            .contains(Signals::PEER_CLOSED));
        assert!(!ipc.koid_queued(a_left_koid));
    }

    //j719
    #[test]
    fn the_last_close_reaps_queued_transfers_and_releases_their_references() {
        let mut objects = ObjectManager::new();
        let mut sender = test_process(&mut objects);
        let mut ipc = IpcRegistry::new();
        let (left, right) = ipc.channel_create(&mut objects, &mut sender).unwrap();
        let right_koid = sender.handles().get(right).unwrap().koid;
        let (handle, refs) = context(&mut objects, &mut sender);
        let koid = sender.handles().get(handle).unwrap().koid;
        ipc.channel_write(
            &mut sender,
            left,
            Message::new(1, b"ctx", &[handle]).unwrap(),
        )
        .unwrap();
        assert!(ipc.koid_queued(koid));
        assert!(refs.is_referenced());
        sender.handles_mut().remove(right).unwrap();
        ipc.close_by_koid(right_koid).unwrap();
        assert!(!ipc.koid_queued(koid));
        assert!(!refs.is_referenced());
    }

    fn context(
        objects: &mut ObjectManager,
        process: &mut Process,
    ) -> (Handle, crate::object::HandleReferences) {
        process
            .handles_mut()
            .insert_device_context(
                objects.create(ObjectKind::DeviceCtx),
                Rights::MAP | Rights::DUPLICATE | Rights::TRANSFER,
            )
            .unwrap()
    }

    #[test]
    fn queued_context_survives_source_process_drain_and_receiver_installation() {
        let mut objects = ObjectManager::new();
        let mut sender = test_process(&mut objects);
        let mut receiver = test_process(&mut objects);
        let mut ipc = IpcRegistry::new();
        let (left, right) = ipc.channel_create(&mut objects, &mut sender).unwrap();
        let grant = sender
            .handles()
            .stage_grant_to(receiver.handles_mut(), right, true)
            .unwrap();
        sender.handles_mut().commit_grant(grant).unwrap();
        let (handle, refs) = context(&mut objects, &mut sender);
        let koid = sender.handles().get(handle).unwrap().koid;
        ipc.channel_write(
            &mut sender,
            left,
            Message::new(1, b"context", &[handle]).unwrap(),
        )
        .unwrap();
        assert_eq!(sender.handles().get(handle), Err(ObjectError::BadHandle));
        drop(sender.handles_mut().drain());
        drop(sender);
        assert!(refs.is_referenced());
        let received = ipc.channel_read(&mut receiver, grant.target()).unwrap();
        let handle = received.handles()[0];
        assert_eq!(
            receiver
                .handles()
                .require(handle, ObjectKind::DeviceCtx, Rights::MAP)
                .unwrap()
                .koid,
            koid
        );
        drop(received);
        assert!(refs.is_referenced());
        receiver.handles_mut().close(handle).unwrap();
        assert!(!refs.is_referenced());
    }

    #[test]
    fn failed_receiver_prefix_install_keeps_the_queue_and_rolls_back_target_owners() {
        let mut objects = ObjectManager::new();
        let mut sender = test_process(&mut objects);
        let mut receiver = test_process(&mut objects);
        let mut ipc = IpcRegistry::new();
        let (left, right) = ipc.channel_create(&mut objects, &mut sender).unwrap();
        let grant = sender
            .handles()
            .stage_grant_to(receiver.handles_mut(), right, true)
            .unwrap();
        sender.handles_mut().commit_grant(grant).unwrap();
        let (a, refs_a) = context(&mut objects, &mut sender);
        let (b, refs_b) = context(&mut objects, &mut sender);
        ipc.channel_write(&mut sender, left, Message::new(1, b"two", &[a, b]).unwrap())
            .unwrap();
        drop(sender);
        let before = receiver.handles().live_count();
        receiver.handles_mut().fail_insert_after(Some(1));
        assert_eq!(
            ipc.channel_read(&mut receiver, grant.target()),
            Err(IpcError::TableFull)
        );
        assert_eq!(receiver.handles().live_count(), before);
        assert!(refs_a.is_referenced() && refs_b.is_referenced());
        receiver.handles_mut().fail_insert_after(None);
        let received = ipc.channel_read(&mut receiver, grant.target()).unwrap();
        assert_eq!(received.bytes(), b"two");
        assert_eq!(received.handles().len(), 2);
        drop(receiver.handles_mut().drain());
        assert!(!refs_a.is_referenced() && !refs_b.is_referenced());
    }

    #[test]
    fn failed_send_and_repeated_source_handle_leave_no_ghost_context_owner() {
        let mut objects = ObjectManager::new();
        let mut process = test_process(&mut objects);
        let mut ipc = IpcRegistry::new();
        let (left, right) = ipc.channel_create(&mut objects, &mut process).unwrap();
        let (handle, refs) = context(&mut objects, &mut process);
        assert_eq!(
            ipc.channel_write(
                &mut process,
                left,
                Message::new(1, b"bad", &[handle, handle]).unwrap()
            ),
            Err(IpcError::BadHandle)
        );
        assert!(process.handles().get(handle).is_ok());
        assert_eq!(
            ipc.channel_read(&mut process, right),
            Err(IpcError::ShouldWait)
        );
        let right_koid = process.handles().get(right).unwrap().koid;
        // j871: the endpoint closes with its last owner, so release the handle first.
        process.handles_mut().remove(right).unwrap();
        ipc.close_by_koid(right_koid).unwrap();
        assert_eq!(
            ipc.channel_write(
                &mut process,
                left,
                Message::new(1, b"closed", &[handle]).unwrap()
            ),
            Err(IpcError::PeerClosed)
        );
        process.handles_mut().close(handle).unwrap();
        assert!(!refs.is_referenced());
    }

    #[test]
    fn kernel_message_clones_hold_a_context_until_the_last_queued_owner_drops() {
        let mut objects = ObjectManager::new();
        let mut process = test_process(&mut objects);
        let mut ipc = IpcRegistry::new();
        let (left, _) = ipc.channel_create(&mut objects, &mut process).unwrap();
        let (handle, refs) = context(&mut objects, &mut process);
        ipc.channel_write(
            &mut process,
            left,
            Message::new(1, b"cap", &[handle]).unwrap(),
        )
        .unwrap();
        let message = ipc
            .channel_mut_by_koid(process.handles().get(left).unwrap().koid)
            .unwrap()
            .read(ChannelEnd::Right)
            .unwrap();
        let copy = message.clone();
        drop(message);
        assert!(refs.is_referenced());
        drop(copy);
        assert!(!refs.is_referenced());
    }

    #[test]
    fn dropping_the_queue_discards_its_context_ownership() {
        let mut objects = ObjectManager::new();
        let mut process = test_process(&mut objects);
        let mut ipc = IpcRegistry::new();
        let (left, _) = ipc.channel_create(&mut objects, &mut process).unwrap();
        let (handle, refs) = context(&mut objects, &mut process);
        ipc.channel_write(
            &mut process,
            left,
            Message::new(1, b"cap", &[handle]).unwrap(),
        )
        .unwrap();
        drop(process);
        assert!(refs.is_referenced());
        drop(ipc);
        assert!(!refs.is_referenced());
    }
    use kumo_abi::{Rights, INVALID_HANDLE};

    fn test_process(objects: &mut ObjectManager) -> Process {
        let job = crate::task::Job::root(objects);
        let vmar = crate::mm::Vmar::new(0xffff_0000_0000_0000, crate::mm::PAGE_SIZE * 16).unwrap();
        Process::new(objects, &job, vmar)
    }

    #[test]
    fn channel_moves_messages_to_the_peer_inbox() {
        let mut objects = ObjectManager::new();
        let mut channel = ChannelPair::new(&mut objects);
        let message = KernelMessage::new(7, b"ping", &[Handle(42)]).unwrap();

        assert!(channel
            .signals(ChannelEnd::Left)
            .contains(Signals::WRITABLE));
        assert_eq!(channel.read(ChannelEnd::Right), Err(IpcError::ShouldWait));

        channel.write(ChannelEnd::Left, message).unwrap();
        assert!(channel
            .signals(ChannelEnd::Right)
            .contains(Signals::READABLE));

        let received = channel.read(ChannelEnd::Right).unwrap();
        assert_eq!(received.header.ordinal, 7);
        assert_eq!(received.bytes(), b"ping");
        assert_eq!(received.handles(), &[Handle(42)]);
        assert!(!channel
            .signals(ChannelEnd::Right)
            .contains(Signals::READABLE));
    }

    #[test]
    fn channel_close_reports_peer_closed_and_rejects_writes() {
        let mut objects = ObjectManager::new();
        let mut channel = ChannelPair::new(&mut objects);

        channel.close(ChannelEnd::Right);

        assert!(channel
            .signals(ChannelEnd::Left)
            .contains(Signals::PEER_CLOSED));
        assert_eq!(
            channel.write(
                ChannelEnd::Left,
                KernelMessage::new(1, b"lost", &[]).unwrap()
            ),
            Err(IpcError::PeerClosed)
        );
    }

    #[test]
    fn read_drains_queued_messages_then_reports_peer_closed() {
        // The DESIGN/013 drain primitive: messages queued before the writer closed still read
        // out, and the *empty* read afterward returns PeerClosed (not ShouldWait) so a drainer
        // stops instead of parking forever.
        let mut objects = ObjectManager::new();
        let mut channel = ChannelPair::new(&mut objects);

        channel
            .write(
                ChannelEnd::Left,
                KernelMessage::new(1, b"out", &[]).unwrap(),
            )
            .unwrap();
        channel.close(ChannelEnd::Left); // writer closes after queuing its output

        let received = channel.read(ChannelEnd::Right).unwrap();
        assert_eq!(received.bytes(), b"out");
        assert_eq!(channel.read(ChannelEnd::Right), Err(IpcError::PeerClosed));
    }

    #[test]
    fn channel_call_round_trips_a_reply() {
        let mut objects = ObjectManager::new();
        let mut channel = ChannelPair::new(&mut objects);
        let request = KernelMessage::call(9, b"hello", &[]).unwrap();

        let reply = channel
            .call(ChannelEnd::Left, request, |request| {
                assert_eq!(request.bytes(), b"hello");
                KernelMessage::reply_to(&request, b"world", &[])
            })
            .unwrap();

        assert_eq!(reply.header.ordinal, 9);
        assert!(reply.header.flags & MessageHeader::FLAG_IS_REPLY != 0);
        assert_eq!(reply.bytes(), b"world");
    }

    #[test]
    fn channel_objects_can_be_installed_as_capabilities() {
        let mut objects = ObjectManager::new();
        let channel = ChannelPair::new(&mut objects);
        let mut handles = crate::object::HandleTable::new();

        let left = handles
            .insert(
                channel.object(ChannelEnd::Left),
                Rights::READ | Rights::WRITE | Rights::TRANSFER,
            )
            .unwrap();
        let right = handles
            .insert(channel.peer_object(ChannelEnd::Left), Rights::READ)
            .unwrap();

        assert_ne!(left, INVALID_HANDLE);
        assert!(handles
            .require(left, ObjectKind::Channel, Rights::WRITE)
            .is_ok());
        assert_eq!(
            handles.require(right, ObjectKind::Channel, Rights::WRITE),
            Err(crate::object::ObjectError::AccessDenied)
        );
    }

    #[test]
    fn port_queues_signal_packets_fifo() {
        let mut objects = ObjectManager::new();
        let mut port = Port::new(&mut objects);
        let source = KoId(55);

        assert_eq!(port.wait(), Err(IpcError::ShouldWait));
        port.queue_signal(source, Signals::READABLE | Signals::PEER_CLOSED);
        assert!(port.signals().contains(Signals::READABLE));

        let packet = port.wait().unwrap();
        assert_eq!(packet.source, source);
        assert!(packet.signals.contains(Signals::READABLE));
        assert!(packet.signals.contains(Signals::PEER_CLOSED));
    }

    #[test]
    fn draining_a_port_releases_its_packet_capacity() {
        //j825
        // AX4: a fill/wake burst leaves one packet per source in the port; the capacity is
        // kernel heap that would otherwise survive the cycle. The drain path must hand it
        // back rather than keep the high-water mark for the port's life. — TIMBERDOODLE
        let mut objects = ObjectManager::new();
        let mut port = Port::new(&mut objects);
        for source in 0..64 {
            port.queue_signal(KoId(source), Signals::READABLE);
        }
        assert!(port.packets.capacity() >= 64);
        while port.wait().is_ok() {}
        assert_eq!(port.packets.capacity(), 0);
    }

    #[test]
    fn port_coalesces_duplicate_source_signals_without_starving_peers() {
        let mut objects = ObjectManager::new();
        let mut port = Port::new(&mut objects);
        let noisy = KoId(55);
        let peer = KoId(77);

        port.queue_signal(noisy, Signals::READABLE);
        port.queue_signal(noisy, Signals::PEER_CLOSED);
        port.queue_signal(noisy, Signals::READABLE);
        port.queue_signal(peer, Signals::IRQ);
        port.queue_signal(noisy, Signals::IRQ);

        let first = port.wait().unwrap();
        assert_eq!(first.source, noisy);
        assert!(first.signals.contains(Signals::READABLE));
        assert!(first.signals.contains(Signals::PEER_CLOSED));
        assert!(first.signals.contains(Signals::IRQ));

        let second = port.wait().unwrap();
        assert_eq!(second.source, peer);
        assert!(second.signals.contains(Signals::IRQ));
        assert_eq!(port.wait(), Err(IpcError::ShouldWait));
    }

    #[test]
    fn registry_creates_channel_endpoint_handles() {
        let mut objects = ObjectManager::new();
        let mut process = test_process(&mut objects);
        let mut ipc = IpcRegistry::new();

        let (left, right) = ipc.channel_create(&mut objects, &mut process).unwrap();

        assert!(process
            .handles()
            .require(left, ObjectKind::Channel, Rights::READ | Rights::WRITE)
            .is_ok());
        assert!(process
            .handles()
            .require(right, ObjectKind::Channel, Rights::TRANSFER)
            .is_ok());
        assert_eq!(process.handles().live_count(), 2);
    }

    #[test]
    fn registry_write_requires_channel_write_right() {
        let mut objects = ObjectManager::new();
        let mut process = test_process(&mut objects);
        let mut ipc = IpcRegistry::new();
        let (left, _right) = ipc.channel_create(&mut objects, &mut process).unwrap();
        let read_only = process.handles_mut().duplicate(left, Rights::READ).unwrap();
        let msg = Message::new(1, b"nope", &[]).unwrap();

        assert_eq!(
            ipc.channel_write(&mut process, read_only, msg),
            Err(IpcError::AccessDenied)
        );
    }

    #[test]
    fn registry_transfers_handles_by_consuming_sender_capabilities() {
        let mut objects = ObjectManager::new();
        let mut process = test_process(&mut objects);
        let mut ipc = IpcRegistry::new();
        let (left, right) = ipc.channel_create(&mut objects, &mut process).unwrap();
        let event = objects.create(ObjectKind::Event);
        let event_handle = process
            .handles_mut()
            .insert(event, Rights::WAIT | Rights::TRANSFER)
            .unwrap();
        let transfer_handles = [event_handle];
        let msg = Message::new(3, b"cap", &transfer_handles).unwrap();

        ipc.channel_write(&mut process, left, msg).unwrap();

        assert_eq!(
            process.handles().get(event_handle),
            Err(ObjectError::BadHandle)
        );
        let received = ipc.channel_read(&mut process, right).unwrap();
        assert_eq!(received.bytes(), b"cap");
        assert_eq!(received.handles().len(), 1);
        let received_handle = received.handles()[0];
        assert_ne!(received_handle, event_handle);
        assert!(process
            .handles()
            .require(received_handle, ObjectKind::Event, Rights::WAIT)
            .is_ok());
    }

    #[test]
    fn registry_rejects_transfer_without_transfer_right() {
        let mut objects = ObjectManager::new();
        let mut process = test_process(&mut objects);
        let mut ipc = IpcRegistry::new();
        let (left, _right) = ipc.channel_create(&mut objects, &mut process).unwrap();
        let event = objects.create(ObjectKind::Event);
        let event_handle = process.handles_mut().insert(event, Rights::WAIT).unwrap();
        let transfer_handles = [event_handle];
        let msg = Message::new(3, b"cap", &transfer_handles).unwrap();

        assert_eq!(
            ipc.channel_write(&mut process, left, msg),
            Err(IpcError::AccessDenied)
        );
        assert!(process.handles().get(event_handle).is_ok());
    }

    #[test]
    fn registry_channel_call_enforces_read_write_and_returns_reply() {
        let mut objects = ObjectManager::new();
        let mut process = test_process(&mut objects);
        let mut ipc = IpcRegistry::new();
        let (left, _right) = ipc.channel_create(&mut objects, &mut process).unwrap();
        let request = Message::call(99, b"ping", &[]).unwrap();

        let reply = ipc
            .channel_call(&mut process, left, request, |request| {
                assert_eq!(request.bytes(), b"ping");
                KernelMessage::reply_to(&request, b"pong", &[])
            })
            .unwrap();

        assert_eq!(reply.bytes(), b"pong");
        assert!(reply.header.flags & MessageHeader::FLAG_IS_REPLY != 0);
    }

    #[test]
    fn registry_creates_and_waits_on_ports() {
        let mut objects = ObjectManager::new();
        let mut process = test_process(&mut objects);
        let mut ipc = IpcRegistry::new();
        let port = ipc.port_create(&mut objects, &mut process).unwrap();
        let source = KoId(77);

        assert!(process
            .handles()
            .require(port, ObjectKind::Port, Rights::WAIT)
            .is_ok());
        assert_eq!(ipc.port_wait(&process, port), Err(IpcError::ShouldWait));

        ipc.port_queue_signal(&process, port, source, Signals::READABLE)
            .unwrap();
        let packet = ipc.port_wait(&process, port).unwrap();
        assert_eq!(packet.source, source);
        assert!(packet.signals.contains(Signals::READABLE));
    }

    #[test]
    fn registry_port_wait_requires_wait_right() {
        let mut objects = ObjectManager::new();
        let mut process = test_process(&mut objects);
        let mut ipc = IpcRegistry::new();
        let port = ipc.port_create(&mut objects, &mut process).unwrap();
        let transfer_only = process
            .handles_mut()
            .duplicate(port, Rights::TRANSFER)
            .unwrap();

        assert_eq!(
            ipc.port_wait(&process, transfer_only),
            Err(IpcError::AccessDenied)
        );
    }

    #[test]
    fn smoke_exercises_channel_call_and_port() {
        let report = smoke().unwrap();
        assert_eq!(report.channels, 1);
        assert_eq!(report.ports, 1);
        assert_eq!(report.calls, 1);
        assert_eq!(report.bytes, 9);
        assert_eq!(report.handle_count, 2);
    }
}
