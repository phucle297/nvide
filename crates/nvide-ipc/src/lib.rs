//! NRPC framing, version handshake, multiplexing, and bounded queues.

pub use nvide_rpc_schema as schema;
use std::{
    collections::{BTreeSet, VecDeque},
    fmt,
    io::{self, Read, Write},
    sync::{Condvar, Mutex, MutexGuard},
    time::{Duration, Instant},
};

pub use nvide_platform::{
    local_endpoint, monotonic_ns as platform_monotonic_ns, sibling_executable, FileLock,
    LocalListener, LocalStream,
};

pub const HEADER_LEN: usize = 10;
pub const MAX_PAYLOAD: usize = 16 * 1024 * 1024;
pub const MAX_OPEN_REQUESTS: usize = 1_024;
pub const MAX_QUEUE_FRAMES: usize = 1_024;
pub const MAX_QUEUE_BYTES: usize = 32 * 1024 * 1024;
const QUEUE_WAIT: Duration = Duration::from_secs(5);

pub const REQ: u16 = 0x0001;
pub const RESP: u16 = 0x0002;
pub const PUSH: u16 = 0x0004;
pub const ERR: u16 = 0x0008;
pub const CANCEL: u16 = 0x0010;
pub const COMPRESSED: u16 = 0x0020;
pub const PRIORITY: u16 = 0x0040;

const KNOWN_FLAGS: u16 = REQ | RESP | PUSH | ERR | CANCEL | COMPRESSED | PRIORITY;
const BASE_FLAGS: u16 = REQ | RESP | PUSH | CANCEL;
pub const MESSAGE_HELLO: u8 = 1;
pub const MESSAGE_HELLO_ACK: u8 = 2;
pub const MESSAGE_ERROR: u8 = 3;
pub const MESSAGE_EDIT: u8 = 10;
pub const MESSAGE_VIEWPORT: u8 = 11;
pub const MESSAGE_HEARTBEAT: u8 = 12;
pub const MESSAGE_KEY: u8 = 13;
pub const MESSAGE_VIEW_REQUEST: u8 = 14;
pub const MESSAGE_OPEN: u8 = 15;
pub const MESSAGE_EDITOR_VIEW: u8 = 16;
pub const MESSAGE_LANGUAGE: u8 = 17;
pub const MESSAGE_LANGUAGE_REPLY: u8 = 18;
pub const MESSAGE_GIT: u8 = 19;
pub const MESSAGE_GIT_REPLY: u8 = 20;

/// The newest minor of major 1 that this build speaks (ADR-0025, ADR-0031, ADR-0032).
const NEWEST_MINOR: u16 = 3;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Frame {
    pub stream_id: u32,
    pub flags: u16,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn new(stream_id: u32, flags: u16, payload: Vec<u8>) -> Result<Self, ProtocolError> {
        validate_flags(flags, &payload)?;
        if payload.len() > MAX_PAYLOAD {
            return Err(ProtocolError::Oversized {
                length: payload.len(),
                maximum: MAX_PAYLOAD,
            });
        }
        Ok(Self {
            stream_id,
            flags,
            payload,
        })
    }

    pub fn write_to(&self, mut writer: impl Write) -> Result<(), ProtocolError> {
        self.write_to_before(&mut writer, Instant::now() + QUEUE_WAIT)
    }

    fn write_to_before(
        &self,
        writer: &mut impl Write,
        deadline: Instant,
    ) -> Result<(), ProtocolError> {
        validate_flags(self.flags, &self.payload)?;
        let length = u32::try_from(self.payload.len()).map_err(|_| ProtocolError::Oversized {
            length: self.payload.len(),
            maximum: MAX_PAYLOAD,
        })?;
        if self.payload.len() > MAX_PAYLOAD {
            return Err(ProtocolError::Oversized {
                length: self.payload.len(),
                maximum: MAX_PAYLOAD,
            });
        }
        write_all_before(writer, &length.to_le_bytes(), deadline)?;
        write_all_before(writer, &self.stream_id.to_le_bytes(), deadline)?;
        write_all_before(writer, &self.flags.to_le_bytes(), deadline)?;
        write_all_before(writer, &self.payload, deadline)?;
        Ok(())
    }

    fn write_once(&self, writer: &mut impl Write) -> Result<(), ProtocolError> {
        let bytes = self.encoded()?;
        match writer.write(&bytes) {
            Ok(written) if written == bytes.len() => Ok(()),
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "NRPC cancellation write was partial",
            )
            .into()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn encoded(&self) -> Result<Vec<u8>, ProtocolError> {
        let mut bytes = Vec::with_capacity(HEADER_LEN + self.payload.len());
        self.write_to(&mut bytes)?;
        Ok(bytes)
    }
}

#[derive(Debug)]
pub enum ProtocolError {
    Io(io::Error),
    TruncatedFrame,
    Oversized { length: usize, maximum: usize },
    UnknownFlags(u16),
    InvalidFlags(u16),
    CompressionUnsupported,
    CancelHasPayload,
    Schema(schema::SchemaError),
    HandshakeRequired,
    InvalidHandshake,
    IncompatibleMajor,
    RoleMismatch,
    StreamIdExhausted,
    InvalidStream(u32),
    Lifecycle(&'static str),
    QueueFull,
    RequestTimeout(u32),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(formatter),
            Self::TruncatedFrame => formatter.write_str("truncated NRPC frame"),
            Self::Oversized { length, maximum } => {
                write!(formatter, "NRPC payload {length} exceeds {maximum}")
            }
            Self::UnknownFlags(flags) => write!(formatter, "unknown NRPC flags {flags:#06x}"),
            Self::InvalidFlags(flags) => write!(formatter, "invalid NRPC flags {flags:#06x}"),
            Self::CompressionUnsupported => formatter.write_str("NRPC compression is unsupported"),
            Self::CancelHasPayload => formatter.write_str("NRPC cancellation must be payload-free"),
            Self::Schema(error) => error.fmt(formatter),
            Self::HandshakeRequired => formatter.write_str("NRPC handshake is not complete"),
            Self::InvalidHandshake => formatter.write_str("invalid NRPC handshake"),
            Self::IncompatibleMajor => formatter.write_str("incompatible NRPC major version"),
            Self::RoleMismatch => formatter.write_str("NRPC peers advertise the same role"),
            Self::StreamIdExhausted => formatter.write_str("NRPC stream IDs are exhausted"),
            Self::InvalidStream(stream) => write!(formatter, "invalid NRPC stream {stream}"),
            Self::Lifecycle(message) => write!(formatter, "NRPC lifecycle error: {message}"),
            Self::QueueFull => formatter.write_str("NRPC queue budget is exhausted"),
            Self::RequestTimeout(stream) => write!(formatter, "NRPC stream {stream} timed out"),
        }
    }
}

impl std::error::Error for ProtocolError {}

impl From<io::Error> for ProtocolError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<schema::SchemaError> for ProtocolError {
    fn from(error: schema::SchemaError) -> Self {
        Self::Schema(error)
    }
}

pub fn read_frame(mut reader: impl Read, maximum: usize) -> Result<Option<Frame>, ProtocolError> {
    read_frame_before(&mut reader, maximum, Instant::now() + QUEUE_WAIT)
}

fn read_frame_before(
    reader: &mut impl Read,
    maximum: usize,
    deadline: Instant,
) -> Result<Option<Frame>, ProtocolError> {
    let maximum = maximum.min(MAX_PAYLOAD);
    let mut header = [0_u8; HEADER_LEN];
    if read_before(reader, &mut header[..1], deadline)? == 0 {
        return Ok(None);
    }
    read_exact_or_truncated(reader, &mut header[1..], deadline)?;
    let length = u32::from_le_bytes(
        header[0..4]
            .try_into()
            .map_err(|_| ProtocolError::TruncatedFrame)?,
    ) as usize;
    if length > maximum {
        return Err(ProtocolError::Oversized { length, maximum });
    }
    let stream_id = u32::from_le_bytes(
        header[4..8]
            .try_into()
            .map_err(|_| ProtocolError::TruncatedFrame)?,
    );
    let flags = u16::from_le_bytes(
        header[8..10]
            .try_into()
            .map_err(|_| ProtocolError::TruncatedFrame)?,
    );
    let mut payload = vec![0; length];
    read_exact_or_truncated(reader, &mut payload, deadline)?;
    Ok(Some(Frame::new(stream_id, flags, payload)?))
}

/// Waits for the next frame without a deadline: ADR-0017 heartbeats govern idle liveness, and the
/// ADR-0020 frame deadline starts at the first byte.
fn read_frame_when_ready(
    reader: &mut impl Read,
    maximum: usize,
) -> Result<Option<Frame>, ProtocolError> {
    let mut first = [0_u8; 1];
    loop {
        match reader.read(&mut first) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if is_timeout(&error) => std::thread::sleep(Duration::from_millis(1)),
            Err(error) => return Err(error.into()),
        }
    }
    read_frame_before(
        &mut first.as_slice().chain(reader),
        maximum,
        Instant::now() + QUEUE_WAIT,
    )
}

fn is_timeout(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

fn read_exact_or_truncated(
    reader: &mut impl Read,
    mut bytes: &mut [u8],
    deadline: Instant,
) -> Result<(), ProtocolError> {
    while !bytes.is_empty() {
        match read_before(reader, bytes, deadline)? {
            0 => return Err(ProtocolError::TruncatedFrame),
            read => bytes = &mut bytes[read..],
        }
    }
    Ok(())
}

fn read_before(
    reader: &mut impl Read,
    bytes: &mut [u8],
    deadline: Instant,
) -> Result<usize, ProtocolError> {
    loop {
        if Instant::now() >= deadline {
            return Err(
                io::Error::new(io::ErrorKind::TimedOut, "NRPC frame read timed out").into(),
            );
        }
        match reader.read(bytes) {
            Ok(read) if Instant::now() < deadline => return Ok(read),
            Ok(_) => {
                return Err(
                    io::Error::new(io::ErrorKind::TimedOut, "NRPC frame read timed out").into(),
                )
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if is_timeout(&error) => std::thread::sleep(Duration::from_millis(1)),
            Err(error) => return Err(error.into()),
        }
    }
}

fn write_all_before(
    writer: &mut impl Write,
    mut bytes: &[u8],
    deadline: Instant,
) -> Result<(), ProtocolError> {
    while !bytes.is_empty() {
        if Instant::now() >= deadline {
            return Err(
                io::Error::new(io::ErrorKind::TimedOut, "NRPC frame write timed out").into(),
            );
        }
        match writer.write(bytes) {
            Ok(0) => std::thread::sleep(Duration::from_millis(1)),
            Ok(written) if Instant::now() < deadline => bytes = &bytes[written..],
            Ok(_) => {
                return Err(
                    io::Error::new(io::ErrorKind::TimedOut, "NRPC frame write timed out").into(),
                )
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if is_timeout(&error) => std::thread::sleep(Duration::from_millis(1)),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn flush_before(writer: &mut impl Write, deadline: Instant) -> Result<(), ProtocolError> {
    writer.flush()?;
    if Instant::now() >= deadline {
        return Err(io::Error::new(io::ErrorKind::TimedOut, "NRPC flush timed out").into());
    }
    Ok(())
}

fn validate_flags(flags: u16, payload: &[u8]) -> Result<(), ProtocolError> {
    if flags & !KNOWN_FLAGS != 0 {
        return Err(ProtocolError::UnknownFlags(flags & !KNOWN_FLAGS));
    }
    if flags & COMPRESSED != 0 {
        return Err(ProtocolError::CompressionUnsupported);
    }
    if (flags & BASE_FLAGS).count_ones() != 1 || flags & ERR != 0 && flags & RESP == 0 {
        return Err(ProtocolError::InvalidFlags(flags));
    }
    if flags & CANCEL != 0 && !payload.is_empty() {
        return Err(ProtocolError::CancelHasPayload);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Side {
    Connector,
    Listener,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HandshakeState {
    Awaiting,
    Established,
    Closed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AcceptedFrame {
    Request(Frame),
    Response(Frame),
    Push(Frame),
    Cancel(u32),
    Heartbeat(u64),
}

pub struct Session {
    side: Side,
    role: schema::Role,
    state: HandshakeState,
    maximum: usize,
    minor: u16,
    next_stream: u32,
    remote_high_water: u32,
    local_open: BTreeSet<u32>,
    local_cancelled: BTreeSet<u32>,
    remote_open: BTreeSet<u32>,
    remote_cancelled: BTreeSet<u32>,
}

impl Session {
    pub fn new(side: Side, role: schema::Role, maximum: usize) -> Self {
        Self {
            side,
            role,
            state: HandshakeState::Awaiting,
            maximum: maximum.min(MAX_PAYLOAD),
            minor: 0,
            next_stream: if side == Side::Connector { 1 } else { 2 },
            remote_high_water: 0,
            local_open: BTreeSet::new(),
            local_cancelled: BTreeSet::new(),
            remote_open: BTreeSet::new(),
            remote_cancelled: BTreeSet::new(),
        }
    }

    pub fn is_established(&self) -> bool {
        self.state == HandshakeState::Established
    }

    /// The negotiated minor version; 0 before the handshake.
    pub fn minor(&self) -> u16 {
        self.minor
    }

    pub fn maximum_payload(&self) -> usize {
        self.maximum
    }

    pub fn start_handshake(&self) -> Result<Frame, ProtocolError> {
        if self.side != Side::Connector || self.state != HandshakeState::Awaiting {
            return Err(ProtocolError::InvalidHandshake);
        }
        let hello = schema::Hello {
            supported_versions: (0..=NEWEST_MINOR)
                .rev()
                .map(|minor| schema::Version { major: 1, minor })
                .collect(),
            role: self.role,
            max_payload: self.maximum as u32,
        };
        Frame::new(
            0,
            REQ,
            message(MESSAGE_HELLO, schema::encode_hello(&hello)?),
        )
    }

    pub fn accept_hello(&mut self, frame: Frame) -> Result<Frame, ProtocolError> {
        if self.side != Side::Listener
            || self.state != HandshakeState::Awaiting
            || frame.stream_id != 0
            || frame.flags & REQ == 0
        {
            self.state = HandshakeState::Closed;
            return Err(ProtocolError::InvalidHandshake);
        }
        let hello = schema::decode_hello(message_body(&frame.payload, MESSAGE_HELLO)?)?;
        if hello.role == self.role {
            self.state = HandshakeState::Closed;
            return Err(ProtocolError::RoleMismatch);
        }
        // A peer that speaks a newer minor also speaks every older one.
        let Some(minor) = hello
            .supported_versions
            .iter()
            .filter(|version| version.major == 1)
            .map(|version| version.minor.min(NEWEST_MINOR))
            .max()
        else {
            self.state = HandshakeState::Closed;
            let error = schema::RpcError {
                code: schema::ErrorCode::IncompatibleMajor,
                message: "NRPC 1.x is required".to_owned(),
            };
            return Frame::new(
                0,
                RESP | ERR,
                message(MESSAGE_ERROR, schema::encode_error(&error)),
            );
        };
        self.minor = minor;
        self.maximum = negotiated_maximum(self.maximum, hello.max_payload as usize);
        self.state = HandshakeState::Established;
        Frame::new(
            0,
            RESP,
            message(
                MESSAGE_HELLO_ACK,
                schema::encode_hello_ack(schema::HelloAck {
                    selected_version: schema::Version { major: 1, minor },
                    role: self.role,
                    max_payload: self.maximum as u32,
                }),
            ),
        )
    }

    pub fn accept_hello_ack(&mut self, frame: Frame) -> Result<(), ProtocolError> {
        if self.side != Side::Connector
            || self.state != HandshakeState::Awaiting
            || frame.stream_id != 0
            || frame.flags & RESP == 0
        {
            self.state = HandshakeState::Closed;
            return Err(ProtocolError::InvalidHandshake);
        }
        if frame.flags & ERR != 0 {
            let error = schema::decode_error(message_body(&frame.payload, MESSAGE_ERROR)?)?;
            self.state = HandshakeState::Closed;
            return match error.code {
                schema::ErrorCode::IncompatibleMajor => Err(ProtocolError::IncompatibleMajor),
                _ => Err(ProtocolError::InvalidHandshake),
            };
        }
        let ack = schema::decode_hello_ack(message_body(&frame.payload, MESSAGE_HELLO_ACK)?)?;
        if ack.role == self.role {
            self.state = HandshakeState::Closed;
            return Err(ProtocolError::RoleMismatch);
        }
        if ack.selected_version.major != 1 {
            self.state = HandshakeState::Closed;
            return Err(ProtocolError::IncompatibleMajor);
        }
        if ack.selected_version.minor > NEWEST_MINOR {
            // The listener cannot select a minor that was not advertised.
            self.state = HandshakeState::Closed;
            return Err(ProtocolError::InvalidHandshake);
        }
        self.minor = ack.selected_version.minor;
        self.maximum = negotiated_maximum(self.maximum, ack.max_payload as usize);
        self.state = HandshakeState::Established;
        Ok(())
    }

    pub fn open_request(&mut self, payload: Vec<u8>) -> Result<Frame, ProtocolError> {
        self.require_established()?;
        self.require_payload_fits(&payload)?;
        if self.local_open.len() >= MAX_OPEN_REQUESTS {
            return Err(ProtocolError::QueueFull);
        }
        let stream = self.next_stream;
        self.next_stream = self
            .next_stream
            .checked_add(2)
            .ok_or(ProtocolError::StreamIdExhausted)?;
        self.local_open.insert(stream);
        Frame::new(stream, REQ, payload)
    }

    pub fn cancel(&mut self, stream: u32) -> Result<Frame, ProtocolError> {
        self.require_established()?;
        if stream == 0 || stream % 2 != self.next_stream % 2 || stream >= self.next_stream {
            return Err(ProtocolError::InvalidStream(stream));
        }
        self.local_open.remove(&stream);
        self.local_cancelled.insert(stream);
        Frame::new(stream, CANCEL, Vec::new())
    }

    pub fn accept_frame(&mut self, frame: Frame) -> Result<Option<AcceptedFrame>, ProtocolError> {
        self.require_established()?;
        if frame.stream_id == 0 {
            if frame.flags & PUSH == 0 {
                return Err(ProtocolError::Lifecycle("stream 0 is control-only"));
            }
            let sequence =
                schema::decode_heartbeat(message_body(&frame.payload, MESSAGE_HEARTBEAT)?)?;
            return Ok(Some(AcceptedFrame::Heartbeat(sequence)));
        }
        if frame.flags & REQ != 0 {
            self.accept_new_remote(frame.stream_id, false)?;
            self.remote_open.insert(frame.stream_id);
            return Ok(Some(AcceptedFrame::Request(frame)));
        }
        if frame.flags & PUSH != 0 {
            if self.local_open.contains(&frame.stream_id) {
                return Ok(Some(AcceptedFrame::Push(frame)));
            }
            if self.local_cancelled.contains(&frame.stream_id) {
                return Ok(None);
            }
            if !self.remote_open.contains(&frame.stream_id) {
                self.accept_new_remote(frame.stream_id, true)?;
            }
            return Ok(Some(AcceptedFrame::Push(frame)));
        }
        if frame.flags & CANCEL != 0 {
            if frame.stream_id % 2 != self.remote_parity()
                || frame.stream_id > self.remote_high_water
            {
                return Err(ProtocolError::InvalidStream(frame.stream_id));
            }
            if self.remote_open.remove(&frame.stream_id) {
                self.remote_cancelled.insert(frame.stream_id);
            }
            return Ok(Some(AcceptedFrame::Cancel(frame.stream_id)));
        }

        if self.local_open.remove(&frame.stream_id) {
            return Ok(Some(AcceptedFrame::Response(frame)));
        }
        if self.local_cancelled.contains(&frame.stream_id) {
            return Ok(None);
        }
        Err(ProtocolError::InvalidStream(frame.stream_id))
    }

    pub fn response(&mut self, stream: u32, payload: Vec<u8>) -> Result<Frame, ProtocolError> {
        self.require_established()?;
        self.require_payload_fits(&payload)?;
        self.finish_remote(stream)?;
        Frame::new(stream, RESP, payload)
    }

    pub fn error_response(
        &mut self,
        stream: u32,
        error: schema::RpcError,
    ) -> Result<Frame, ProtocolError> {
        self.require_established()?;
        let payload = message(MESSAGE_ERROR, schema::encode_error(&error));
        self.require_payload_fits(&payload)?;
        self.finish_remote(stream)?;
        Frame::new(stream, RESP | ERR, payload)
    }

    pub fn heartbeat(sequence: u64) -> Result<Frame, ProtocolError> {
        Frame::new(
            0,
            PUSH,
            message(MESSAGE_HEARTBEAT, schema::encode_heartbeat(sequence)),
        )
    }

    fn accept_new_remote(&mut self, stream: u32, terminal: bool) -> Result<(), ProtocolError> {
        if stream % 2 != self.remote_parity() || stream <= self.remote_high_water {
            return Err(ProtocolError::InvalidStream(stream));
        }
        if !terminal && self.remote_open.len() >= MAX_OPEN_REQUESTS {
            return Err(ProtocolError::QueueFull);
        }
        self.remote_high_water = stream;
        Ok(())
    }

    fn finish_remote(&mut self, stream: u32) -> Result<(), ProtocolError> {
        if self.remote_open.remove(&stream) || self.remote_cancelled.remove(&stream) {
            Ok(())
        } else {
            Err(ProtocolError::InvalidStream(stream))
        }
    }

    fn remote_parity(&self) -> u32 {
        match self.side {
            Side::Connector => 0,
            Side::Listener => 1,
        }
    }

    fn require_payload_fits(&self, payload: &[u8]) -> Result<(), ProtocolError> {
        if payload.len() > self.maximum {
            return Err(ProtocolError::Oversized {
                length: payload.len(),
                maximum: self.maximum,
            });
        }
        Ok(())
    }

    fn require_established(&self) -> Result<(), ProtocolError> {
        if self.state == HandshakeState::Established {
            Ok(())
        } else {
            Err(ProtocolError::HandshakeRequired)
        }
    }
}

fn negotiated_maximum(local: usize, remote: usize) -> usize {
    match (local.min(MAX_PAYLOAD), remote.min(MAX_PAYLOAD)) {
        (0, 0) => MAX_PAYLOAD,
        (0, remote) => remote,
        (local, 0) => local,
        (local, remote) => local.min(remote),
    }
}

fn message(kind: u8, body: Vec<u8>) -> Vec<u8> {
    let mut payload = Vec::with_capacity(body.len() + 1);
    payload.push(kind);
    payload.extend(body);
    payload
}

pub fn application_message(kind: u8, body: Vec<u8>) -> Vec<u8> {
    message(kind, body)
}

pub fn application_body(payload: &[u8], expected: u8) -> Result<&[u8], ProtocolError> {
    message_body(payload, expected)
}

fn message_body(payload: &[u8], expected: u8) -> Result<&[u8], ProtocolError> {
    match payload.split_first() {
        Some((&kind, body)) if kind == expected => Ok(body),
        _ => Err(ProtocolError::InvalidHandshake),
    }
}

#[derive(Default)]
pub struct BoundedQueue {
    state: Mutex<QueueState>,
    available: Condvar,
}

#[derive(Default)]
struct QueueState {
    frames: VecDeque<Frame>,
    bytes: usize,
}

impl BoundedQueue {
    pub fn push(&self, frame: Frame) -> Result<(), ProtocolError> {
        self.push_before(frame, Instant::now() + QUEUE_WAIT)
    }

    fn push_before(&self, frame: Frame, deadline: Instant) -> Result<(), ProtocolError> {
        let frame_bytes = HEADER_LEN
            .checked_add(frame.payload.len())
            .ok_or(ProtocolError::QueueFull)?;
        let mut state = self.lock_state();
        loop {
            let next_bytes = state
                .bytes
                .checked_add(frame_bytes)
                .ok_or(ProtocolError::QueueFull)?;
            if state.frames.len() < MAX_QUEUE_FRAMES && next_bytes <= MAX_QUEUE_BYTES {
                state.bytes = next_bytes;
                state.frames.push_back(frame);
                return Ok(());
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Err(ProtocolError::QueueFull);
            };
            // Capacity is rechecked before the deadline so a slot freed at expiry is not lost.
            state = match self.available.wait_timeout(state, remaining) {
                Ok((state, _)) => state,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
    }

    pub fn pop(&self) -> Option<Frame> {
        let mut state = self.lock_state();
        let frame = state.frames.pop_front()?;
        state.bytes -= HEADER_LEN + frame.payload.len();
        // Waiters need different amounts of space, so any one of them may be the one that fits.
        self.available.notify_all();
        Some(frame)
    }

    pub fn len(&self) -> usize {
        self.lock_state().frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lock_state().frames.is_empty()
    }

    fn lock_state(&self) -> MutexGuard<'_, QueueState> {
        match self.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

pub struct Client<S> {
    stream: S,
    session: Session,
    /// Set once frame boundaries are lost or the peer violates the protocol.
    closed: bool,
}

struct CountingReader<'a, S> {
    inner: &'a mut S,
    count: usize,
}

impl<S: Read> Read for CountingReader<'_, S> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(bytes)?;
        self.count += read;
        Ok(read)
    }
}

impl<S: Read + Write> Client<S> {
    pub fn connect(mut stream: S, role: schema::Role) -> Result<Self, ProtocolError> {
        let deadline = Instant::now() + QUEUE_WAIT;
        let mut session = Session::new(Side::Connector, role, MAX_PAYLOAD);
        session
            .start_handshake()?
            .write_to_before(&mut stream, deadline)?;
        flush_before(&mut stream, deadline)?;
        let reply = read_frame_before(&mut stream, MAX_PAYLOAD, deadline)?
            .ok_or(ProtocolError::TruncatedFrame)?;
        session.accept_hello_ack(reply)?;
        Ok(Self {
            stream,
            session,
            closed: false,
        })
    }

    fn require_open(&self) -> Result<(), ProtocolError> {
        if self.closed {
            Err(io::Error::new(io::ErrorKind::NotConnected, "NRPC connection is closed").into())
        } else {
            Ok(())
        }
    }

    fn send(&mut self, frame: &Frame, deadline: Instant) -> Result<(), ProtocolError> {
        self.require_open()?;
        let result = frame
            .write_to_before(&mut self.stream, deadline)
            .and_then(|()| flush_before(&mut self.stream, deadline));
        self.closed = result.is_err();
        result
    }

    /// Returns `None` for a frame the session ignores, such as a response racing a cancellation.
    fn receive(&mut self, deadline: Instant) -> Result<Option<AcceptedFrame>, ProtocolError> {
        self.require_open()?;
        let mut reader = CountingReader {
            inner: &mut self.stream,
            count: 0,
        };
        let result = read_frame_before(&mut reader, self.session.maximum_payload(), deadline);
        let received_nothing = reader.count == 0;
        let result = result
            .and_then(|frame| frame.ok_or(ProtocolError::TruncatedFrame))
            .and_then(|frame| self.session.accept_frame(frame));
        if let Err(error) = &result {
            // Only a timeout between frames leaves the connection usable.
            self.closed = !(received_nothing
                && matches!(error, ProtocolError::Io(error) if is_timeout(error)));
        }
        result
    }

    pub fn edit(
        &mut self,
        request: &schema::EditRequest,
    ) -> Result<schema::ViewportSnapshot, ProtocolError> {
        self.edit_before(request, Instant::now() + QUEUE_WAIT)
    }

    pub fn edit_before(
        &mut self,
        request: &schema::EditRequest,
        deadline: Instant,
    ) -> Result<schema::ViewportSnapshot, ProtocolError> {
        let body = self.request(
            MESSAGE_EDIT,
            schema::encode_edit(request),
            MESSAGE_VIEWPORT,
            deadline,
        )?;
        Ok(schema::decode_viewport(&body)?)
    }

    pub fn key(
        &mut self,
        request: &schema::KeyRequest,
    ) -> Result<schema::EditorView, ProtocolError> {
        self.key_before(request, Instant::now() + QUEUE_WAIT)
    }

    pub fn key_before(
        &mut self,
        request: &schema::KeyRequest,
        deadline: Instant,
    ) -> Result<schema::EditorView, ProtocolError> {
        self.editor_request(MESSAGE_KEY, schema::encode_key(request), deadline)
    }

    pub fn view(
        &mut self,
        request: &schema::ViewRequest,
    ) -> Result<schema::EditorView, ProtocolError> {
        self.view_before(request, Instant::now() + QUEUE_WAIT)
    }

    pub fn view_before(
        &mut self,
        request: &schema::ViewRequest,
        deadline: Instant,
    ) -> Result<schema::EditorView, ProtocolError> {
        let body = schema::encode_view_request(request);
        self.editor_request(MESSAGE_VIEW_REQUEST, body, deadline)
    }

    pub fn open(
        &mut self,
        request: &schema::OpenRequest,
    ) -> Result<schema::EditorView, ProtocolError> {
        let deadline = Instant::now() + QUEUE_WAIT;
        self.editor_request(MESSAGE_OPEN, schema::encode_open(request), deadline)
    }

    /// Tells the language host what changed and returns what it has to say.
    pub fn language_before(
        &mut self,
        commands: &[schema::LanguageCommand],
        deadline: Instant,
    ) -> Result<Vec<schema::LanguageEvent>, ProtocolError> {
        if self.session.minor() < 2 {
            return Err(ProtocolError::Lifecycle("the peer does not speak NRPC 1.2"));
        }
        let body = schema::encode_language_request(commands)?;
        let body = self.request(MESSAGE_LANGUAGE, body, MESSAGE_LANGUAGE_REPLY, deadline)?;
        Ok(schema::decode_language_reply(&body)?)
    }

    /// Asks the Git host for one thing. It answers when that is done.
    pub fn git_before(
        &mut self,
        request: &schema::GitRequest,
        deadline: Instant,
    ) -> Result<schema::GitReply, ProtocolError> {
        if self.session.minor() < 3 {
            return Err(ProtocolError::Lifecycle("the peer does not speak NRPC 1.3"));
        }
        let body = schema::encode_git_request(request)?;
        let body = self.request(MESSAGE_GIT, body, MESSAGE_GIT_REPLY, deadline)?;
        Ok(schema::decode_git_reply(&body)?)
    }

    fn editor_request(
        &mut self,
        kind: u8,
        body: Vec<u8>,
        deadline: Instant,
    ) -> Result<schema::EditorView, ProtocolError> {
        if self.session.minor() < 1 {
            return Err(ProtocolError::Lifecycle("the peer does not speak NRPC 1.1"));
        }
        let body = self.request(kind, body, MESSAGE_EDITOR_VIEW, deadline)?;
        Ok(schema::decode_editor_view(&body)?)
    }

    fn request(
        &mut self,
        kind: u8,
        body: Vec<u8>,
        expected: u8,
        deadline: Instant,
    ) -> Result<Vec<u8>, ProtocolError> {
        self.require_open()?;
        let frame = self.session.open_request(application_message(kind, body))?;
        let stream_id = frame.stream_id;
        self.send(&frame, deadline)?;
        let accepted = loop {
            match self.receive(deadline) {
                // Late replies to earlier requests that timed out are not this response.
                Ok(None | Some(AcceptedFrame::Heartbeat(_))) => {}
                Ok(Some(accepted)) => break accepted,
                Err(ProtocolError::Io(error)) if is_timeout(&error) => {
                    let cancellation = self.session.cancel(stream_id)?;
                    if !self.closed {
                        self.closed = cancellation.write_once(&mut self.stream).is_err();
                    }
                    return Err(ProtocolError::RequestTimeout(stream_id));
                }
                Err(error) => return Err(error),
            }
        };
        let result = match accepted {
            AcceptedFrame::Response(frame) if frame.flags & ERR == 0 => {
                Ok(application_body(&frame.payload, expected)?.to_vec())
            }
            AcceptedFrame::Response(frame) => {
                let error = schema::decode_error(application_body(&frame.payload, MESSAGE_ERROR)?)?;
                Err(ProtocolError::Lifecycle(match error.code {
                    schema::ErrorCode::IncompatibleMajor => "incompatible major",
                    schema::ErrorCode::MalformedRequest => "malformed request",
                    schema::ErrorCode::UnknownMethod => "unknown method",
                    schema::ErrorCode::InvalidArgument => "invalid argument",
                    schema::ErrorCode::Internal => "core failure",
                }))
            }
            _ => Err(ProtocolError::Lifecycle("expected a response")),
        };
        if Instant::now() >= deadline {
            return Err(ProtocolError::RequestTimeout(stream_id));
        }
        result
    }

    pub fn heartbeat(&mut self, sequence: u64) -> Result<(), ProtocolError> {
        self.heartbeat_before(sequence, Instant::now() + QUEUE_WAIT)
    }

    pub fn heartbeat_before(
        &mut self,
        sequence: u64,
        deadline: Instant,
    ) -> Result<(), ProtocolError> {
        self.send(&Session::heartbeat(sequence)?, deadline)?;
        loop {
            match self.receive(deadline)? {
                Some(AcceptedFrame::Heartbeat(received)) if received == sequence => return Ok(()),
                // Late replies to earlier requests that timed out are not this heartbeat.
                None => {}
                Some(AcceptedFrame::Heartbeat(received)) if received < sequence => {}
                _ => return Err(ProtocolError::Lifecycle("heartbeat sequence mismatch")),
            }
        }
    }
}

/// A request the core answers. The terminal host answers `Key` and `View`, and the language host
/// answers `Language`. The Git host answers `Git`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Request {
    Edit(schema::EditRequest),
    Key(schema::KeyRequest),
    View(schema::ViewRequest),
    Open(schema::OpenRequest),
    Language(Vec<schema::LanguageCommand>),
    Git(schema::GitRequest),
}

impl Request {
    /// Returns `None` for a method the negotiated minor does not have.
    fn decode(payload: &[u8], minor: u16) -> Result<Option<Self>, ProtocolError> {
        let Some((&kind, body)) = payload.split_first() else {
            return Ok(None);
        };
        Ok(Some(match kind {
            MESSAGE_EDIT => Self::Edit(schema::decode_edit(body)?),
            MESSAGE_KEY if minor >= 1 => Self::Key(schema::decode_key(body)?),
            MESSAGE_VIEW_REQUEST if minor >= 1 => Self::View(schema::decode_view_request(body)?),
            MESSAGE_OPEN if minor >= 1 => Self::Open(schema::decode_open(body)?),
            MESSAGE_LANGUAGE if minor >= 2 => {
                Self::Language(schema::decode_language_request(body)?)
            }
            MESSAGE_GIT if minor >= 3 => Self::Git(schema::decode_git_request(body)?),
            _ => return Ok(None),
        }))
    }
}

/// `Edit` is answered by `Viewport`, `Language` by `Language`, `Git` by `Git`, and every other request by `View`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Response {
    Viewport(schema::ViewportSnapshot),
    View(schema::EditorView),
    Language(Vec<schema::LanguageEvent>),
    Git(schema::GitReply),
}

impl Response {
    fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        Ok(match self {
            Self::Viewport(viewport) => {
                application_message(MESSAGE_VIEWPORT, schema::encode_viewport(viewport))
            }
            Self::View(view) => {
                application_message(MESSAGE_EDITOR_VIEW, schema::encode_editor_view(view)?)
            }
            Self::Language(events) => application_message(
                MESSAGE_LANGUAGE_REPLY,
                schema::encode_language_reply(events)?,
            ),
            Self::Git(reply) => {
                application_message(MESSAGE_GIT_REPLY, schema::encode_git_reply(reply)?)
            }
        })
    }
}

/// Answers requests as `role` until the peer disconnects.
pub fn serve<S, F>(mut stream: S, role: schema::Role, mut handle: F) -> Result<(), ProtocolError>
where
    S: Read + Write,
    F: FnMut(Request) -> Result<Response, schema::RpcError>,
{
    let handshake_deadline = Instant::now() + QUEUE_WAIT;
    let mut session = Session::new(Side::Listener, role, MAX_PAYLOAD);
    let hello = read_frame_before(&mut stream, MAX_PAYLOAD, handshake_deadline)?
        .ok_or(ProtocolError::TruncatedFrame)?;
    let reply = session.accept_hello(hello)?;
    reply.write_to_before(&mut stream, handshake_deadline)?;
    flush_before(&mut stream, handshake_deadline)?;
    if !session.is_established() {
        return Err(ProtocolError::IncompatibleMajor);
    }

    while let Some(frame) = read_frame_when_ready(&mut stream, session.maximum_payload())? {
        match session.accept_frame(frame)? {
            Some(AcceptedFrame::Request(frame)) => {
                let response = match Request::decode(&frame.payload, session.minor())? {
                    None => session.error_response(
                        frame.stream_id,
                        schema::RpcError {
                            code: schema::ErrorCode::UnknownMethod,
                            message: "unknown method".to_owned(),
                        },
                    )?,
                    Some(request) => match handle(request) {
                        Ok(response) => match session.response(frame.stream_id, response.encode()?)
                        {
                            Err(error @ ProtocolError::Oversized { .. }) => session
                                .error_response(
                                    frame.stream_id,
                                    schema::RpcError {
                                        code: schema::ErrorCode::Internal,
                                        message: error.to_string(),
                                    },
                                )?,
                            response => response?,
                        },
                        Err(error) => session.error_response(frame.stream_id, error)?,
                    },
                };
                response.write_to(&mut stream)?;
                stream.flush()?;
            }
            Some(AcceptedFrame::Heartbeat(sequence)) => {
                Session::heartbeat(sequence)?.write_to(&mut stream)?;
                stream.flush()?;
            }
            Some(_) | None => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn edit_only(request: Request) -> Result<schema::EditRequest, schema::RpcError> {
        match request {
            Request::Edit(edit) => Ok(edit),
            other => Err(schema::RpcError {
                code: schema::ErrorCode::UnknownMethod,
                message: format!("{other:?}"),
            }),
        }
    }

    #[test]
    fn methods_need_the_minor_that_added_them() -> Result<(), ProtocolError> {
        let request = schema::ViewRequest {
            trace_id: 1,
            size: schema::ViewSize {
                rows: 1,
                columns: 1,
            },
            close: false,
        };
        let payload =
            application_message(MESSAGE_VIEW_REQUEST, schema::encode_view_request(&request));
        assert_eq!(Request::decode(&payload, 0)?, None);
        assert_eq!(Request::decode(&payload, 1)?, Some(Request::View(request)));
        let payload = application_message(MESSAGE_LANGUAGE, schema::encode_language_request(&[])?);
        assert_eq!(Request::decode(&payload, 1)?, None);
        assert_eq!(
            Request::decode(&payload, 2)?,
            Some(Request::Language(Vec::new()))
        );
        let request = schema::GitRequest {
            trusted: false,
            action: schema::GitAction::Status,
        };
        let payload = application_message(MESSAGE_GIT, schema::encode_git_request(&request)?);
        assert_eq!(Request::decode(&payload, 2)?, None);
        assert_eq!(Request::decode(&payload, 3)?, Some(Request::Git(request)));
        assert_eq!(Request::decode(&[], 1)?, None);
        assert_eq!(Request::decode(&[200], 1)?, None);
        assert!(Request::decode(&[MESSAGE_KEY, 0xff], 1).is_err());
        Ok(())
    }

    struct SlowReader {
        bytes: Vec<u8>,
        offset: usize,
    }

    impl Read for SlowReader {
        fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
            std::thread::sleep(Duration::from_millis(50));
            if self.offset >= self.bytes.len() || output.is_empty() {
                return Ok(0);
            }
            output[0] = self.bytes[self.offset];
            self.offset += 1;
            Ok(1)
        }
    }

    struct StalledWriter;

    impl Write for StalledWriter {
        fn write(&mut self, _bytes: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::WouldBlock, "stalled"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn frame_codec_rejects_bad_input() -> Result<(), ProtocolError> {
        let frame = Frame::new(3, REQ, b"hello".to_vec())?;
        assert_eq!(
            read_frame(frame.encoded()?.as_slice(), MAX_PAYLOAD)?,
            Some(frame)
        );
        assert!(matches!(
            read_frame(&[1, 2][..], MAX_PAYLOAD),
            Err(ProtocolError::TruncatedFrame)
        ));

        let mut oversized = vec![0; HEADER_LEN];
        oversized[0..4].copy_from_slice(&((MAX_PAYLOAD as u32) + 1).to_le_bytes());
        assert!(matches!(
            read_frame(oversized.as_slice(), MAX_PAYLOAD),
            Err(ProtocolError::Oversized { .. })
        ));
        assert!(matches!(
            Frame::new(1, REQ | RESP, Vec::new()),
            Err(ProtocolError::InvalidFlags(_))
        ));
        assert!(matches!(
            Frame::new(1, REQ | 0x8000, Vec::new()),
            Err(ProtocolError::UnknownFlags(_))
        ));
        assert!(matches!(
            Frame::new(1, COMPRESSED | REQ, Vec::new()),
            Err(ProtocolError::CompressionUnsupported)
        ));
        Ok(())
    }

    #[test]
    fn frame_deadlines_cover_the_aggregate_operation() -> Result<(), ProtocolError> {
        let frame = Frame::new(1, REQ, b"slow".to_vec())?;
        let mut reader = SlowReader {
            bytes: frame.encoded()?,
            offset: 0,
        };
        let started = Instant::now();
        assert!(matches!(
            read_frame_before(
                &mut reader,
                MAX_PAYLOAD,
                Instant::now() + Duration::from_millis(100)
            ),
            Err(ProtocolError::Io(ref error)) if error.kind() == io::ErrorKind::TimedOut
        ));
        assert!(started.elapsed() < Duration::from_millis(500));

        let mut writer = StalledWriter;
        assert!(matches!(
            write_all_before(
                &mut writer,
                b"frame",
                Instant::now() + Duration::from_millis(100)
            ),
            Err(ProtocolError::Io(ref error)) if error.kind() == io::ErrorKind::TimedOut
        ));
        Ok(())
    }

    #[test]
    fn handshake_negotiates_limit_and_compatible_minor() -> Result<(), ProtocolError> {
        let mut connector = Session::new(Side::Connector, schema::Role::Ui, 4096);
        let mut listener = Session::new(Side::Listener, schema::Role::Core, 2048);
        let mut hello = schema::decode_hello(application_body(
            &connector.start_handshake()?.payload,
            MESSAGE_HELLO,
        )?)?;
        hello.supported_versions = vec![schema::Version { major: 1, minor: 9 }];
        let reply = listener.accept_hello(Frame::new(
            0,
            REQ,
            application_message(MESSAGE_HELLO, schema::encode_hello(&hello)?),
        )?)?;
        connector.accept_hello_ack(reply)?;
        assert!(connector.is_established() && listener.is_established());
        assert_eq!(connector.maximum_payload(), 2048);
        assert_eq!((connector.minor(), listener.minor()), (3, 3));

        let mut listener = Session::new(Side::Listener, schema::Role::Core, 2048);
        hello.supported_versions = vec![schema::Version { major: 1, minor: 0 }];
        listener.accept_hello(Frame::new(
            0,
            REQ,
            application_message(MESSAGE_HELLO, schema::encode_hello(&hello)?),
        )?)?;
        assert_eq!(listener.minor(), 0);
        Ok(())
    }

    #[test]
    fn incompatible_major_returns_error_and_closes() -> Result<(), ProtocolError> {
        let mut listener = Session::new(Side::Listener, schema::Role::Core, MAX_PAYLOAD);
        let hello = schema::Hello {
            supported_versions: vec![schema::Version { major: 2, minor: 0 }],
            role: schema::Role::Ui,
            max_payload: MAX_PAYLOAD as u32,
        };
        let reply = listener.accept_hello(Frame::new(
            0,
            REQ,
            application_message(MESSAGE_HELLO, schema::encode_hello(&hello)?),
        )?)?;
        assert_eq!(reply.flags, RESP | ERR);
        assert!(!listener.is_established());
        Ok(())
    }

    #[test]
    fn streams_enforce_parity_branching_and_cancellation() -> Result<(), ProtocolError> {
        let (mut connector, mut listener) = connected_sessions()?;
        let request = connector.open_request(vec![MESSAGE_EDIT])?;
        assert_eq!(request.stream_id, 1);
        assert!(matches!(
            listener.accept_frame(request.clone())?,
            Some(AcceptedFrame::Request(_))
        ));
        let response = listener.response(request.stream_id, vec![MESSAGE_VIEWPORT])?;
        assert!(matches!(
            connector.accept_frame(response)?,
            Some(AcceptedFrame::Response(_))
        ));

        let second = connector.open_request(vec![MESSAGE_EDIT])?;
        listener.accept_frame(second.clone())?;
        listener.accept_frame(connector.cancel(second.stream_id)?)?;
        let raced = listener.response(second.stream_id, Vec::new())?;
        assert!(listener.response(second.stream_id, Vec::new()).is_err());
        assert!(connector.accept_frame(raced)?.is_none());
        assert!(listener
            .accept_frame(Frame::new(4, REQ, Vec::new())?)
            .is_err());
        Ok(())
    }

    #[test]
    fn generated_headers_never_panic() {
        let mut state = 11_u64;
        for length in 0..256 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let mut bytes = state.to_le_bytes().repeat(length / 8 + 1);
            bytes.truncate(length);
            let _ = read_frame(bytes.as_slice(), 4096);
        }
    }

    #[test]
    fn bounded_queue_waits_and_times_out() -> Result<(), ProtocolError> {
        let queue = std::sync::Arc::new(BoundedQueue::default());
        for stream in 1..=MAX_QUEUE_FRAMES {
            queue.push(Frame::new(stream as u32, PUSH, Vec::new())?)?;
        }
        assert!(matches!(
            queue.push_before(
                Frame::new((MAX_QUEUE_FRAMES + 1) as u32, PUSH, Vec::new())?,
                Instant::now()
            ),
            Err(ProtocolError::QueueFull)
        ));

        let producer = std::sync::Arc::clone(&queue);
        let waiting = std::thread::spawn(move || {
            producer.push(Frame::new((MAX_QUEUE_FRAMES + 2) as u32, PUSH, Vec::new())?)
        });
        std::thread::sleep(Duration::from_millis(10));
        assert!(queue.pop().is_some());
        waiting
            .join()
            .map_err(|_| ProtocolError::Lifecycle("queue thread panicked"))??;
        assert_eq!(queue.len(), MAX_QUEUE_FRAMES);
        Ok(())
    }

    #[test]
    fn request_timeout_sends_cancel() -> Result<(), ProtocolError> {
        let reply = Frame::new(
            0,
            RESP,
            application_message(
                MESSAGE_HELLO_ACK,
                schema::encode_hello_ack(schema::HelloAck {
                    selected_version: schema::Version { major: 1, minor: 0 },
                    role: schema::Role::Core,
                    max_payload: MAX_PAYLOAD as u32,
                }),
            ),
        )?
        .encoded()?;
        let mut client = Client::connect(TimeoutStream::new(reply), schema::Role::Ui)?;
        let started = Instant::now();
        assert!(matches!(
            client.edit_before(
                &schema::EditRequest {
                    trace_id: 1,
                    expected_version: 0,
                    char_offset: 0,
                    text: "x".to_owned(),
                    dispatch_ns: 1,
                },
                Instant::now() + Duration::from_millis(20)
            ),
            Err(ProtocolError::RequestTimeout(1))
        ));
        assert!(started.elapsed() < Duration::from_millis(500));

        let mut written = client.stream.written.as_slice();
        assert_eq!(
            read_frame(&mut written, MAX_PAYLOAD)?.map(|frame| frame.stream_id),
            Some(0)
        );
        assert_eq!(
            read_frame(&mut written, MAX_PAYLOAD)?.map(|frame| frame.flags),
            Some(REQ)
        );
        assert_eq!(
            read_frame(&mut written, MAX_PAYLOAD)?.map(|frame| frame.flags),
            Some(CANCEL)
        );
        Ok(())
    }

    #[test]
    fn edit_deadline_is_shared_across_write_and_read() -> Result<(), ProtocolError> {
        let (session, _) = connected_sessions()?;
        let stream = SlowTransactionStream {
            written: Vec::new(),
            writes: 0,
        };
        let mut client = Client {
            stream,
            session,
            closed: false,
        };
        let started = Instant::now();
        assert!(matches!(
            client.edit_before(
                &schema::EditRequest {
                    trace_id: 1,
                    expected_version: 0,
                    char_offset: 0,
                    text: "x".to_owned(),
                    dispatch_ns: 1,
                },
                Instant::now() + Duration::from_millis(800)
            ),
            Err(ProtocolError::RequestTimeout(1))
        ));
        assert!(started.elapsed() < Duration::from_millis(1_100));
        let mut written = client.stream.written.as_slice();
        assert_eq!(
            read_frame(&mut written, MAX_PAYLOAD)?.map(|frame| frame.flags),
            Some(REQ)
        );
        assert_eq!(
            read_frame(&mut written, MAX_PAYLOAD)?.map(|frame| frame.flags),
            Some(CANCEL)
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn real_stream_roundtrip_uses_generated_messages() -> Result<(), Box<dyn std::error::Error>> {
        let (client_stream, server_stream) = nvide_platform::LocalStream::pair()?;
        let server = std::thread::spawn(move || {
            serve(server_stream, schema::Role::Core, |request| {
                let edit = edit_only(request)?;
                Ok(Response::Viewport(schema::ViewportSnapshot {
                    trace_id: edit.trace_id,
                    version: edit.expected_version + 1,
                    text: edit.text,
                    core_received_ns: edit.dispatch_ns + 1,
                    version_increment_ns: edit.dispatch_ns + 2,
                    viewport_emit_ns: edit.dispatch_ns + 3,
                }))
            })
        });
        let mut client = Client::connect(client_stream, schema::Role::Ui)?;
        client.heartbeat(4)?;
        let viewport = client.edit(&schema::EditRequest {
            trace_id: 9,
            expected_version: 0,
            char_offset: 0,
            text: "x".to_owned(),
            dispatch_ns: 1,
        })?;
        assert_eq!(viewport.version, 1);
        drop(client);
        server.join().map_err(|_| "server thread panicked")??;
        Ok(())
    }

    #[test]
    fn pushes_belong_to_open_or_fresh_streams() -> Result<(), ProtocolError> {
        let (mut connector, mut listener) = connected_sessions()?;
        let request = connector.open_request(vec![MESSAGE_EDIT])?;
        listener.accept_frame(request.clone())?;
        let push = Frame::new(request.stream_id, PUSH, vec![1])?;
        assert!(matches!(
            connector.accept_frame(push.clone())?,
            Some(AcceptedFrame::Push(_))
        ));
        connector.accept_frame(listener.response(request.stream_id, Vec::new())?)?;
        assert!(connector.accept_frame(push).is_err());

        let cancelled = connector.open_request(vec![MESSAGE_EDIT])?;
        connector.cancel(cancelled.stream_id)?;
        let raced = Frame::new(cancelled.stream_id, PUSH, vec![1])?;
        assert!(connector.accept_frame(raced)?.is_none());

        let standalone = Frame::new(2, PUSH, vec![1])?;
        assert!(connector.accept_frame(standalone.clone())?.is_some());
        assert!(connector.accept_frame(standalone).is_err());
        assert!(connector.cancel(0).is_err());
        assert!(connector.cancel(2).is_err());
        assert!(connector.cancel(cancelled.stream_id + 2).is_err());
        assert!(listener
            .accept_frame(Frame::new(cancelled.stream_id, CANCEL, Vec::new())?)
            .is_err());
        Ok(())
    }

    #[test]
    fn completed_streams_leave_no_session_state() -> Result<(), ProtocolError> {
        let (mut connector, mut listener) = connected_sessions()?;
        for _ in 0..MAX_OPEN_REQUESTS + 1 {
            let request = connector.open_request(Vec::new())?;
            listener.accept_frame(request.clone())?;
            let response = listener.response(request.stream_id, Vec::new())?;
            assert!(connector.accept_frame(response.clone())?.is_some());
            assert!(connector.accept_frame(response).is_err());
        }
        assert!(connector.local_open.is_empty() && connector.local_cancelled.is_empty());
        assert!(listener.remote_open.is_empty() && listener.remote_cancelled.is_empty());
        Ok(())
    }

    #[test]
    fn negotiated_limit_bounds_outbound_payloads_without_leaking_streams(
    ) -> Result<(), ProtocolError> {
        let mut connector = Session::new(Side::Connector, schema::Role::Ui, MAX_PAYLOAD);
        let mut listener = Session::new(Side::Listener, schema::Role::Core, 1024);
        connector.accept_hello_ack(listener.accept_hello(connector.start_handshake()?)?)?;
        assert!(matches!(
            connector.open_request(vec![0; 1025]),
            Err(ProtocolError::Oversized {
                length: 1025,
                maximum: 1024
            })
        ));
        let request = connector.open_request(vec![0; 1024])?;
        assert_eq!(request.stream_id, 1);
        listener.accept_frame(request)?;
        assert!(listener.response(1, vec![0; 1025]).is_err());
        listener.response(1, vec![0; 1024])?;
        Ok(())
    }

    #[test]
    fn connector_rejects_an_unadvertised_minor() -> Result<(), ProtocolError> {
        let mut connector = Session::new(Side::Connector, schema::Role::Ui, MAX_PAYLOAD);
        let ack = schema::encode_hello_ack(schema::HelloAck {
            selected_version: schema::Version {
                major: 1,
                minor: NEWEST_MINOR + 1,
            },
            role: schema::Role::Core,
            max_payload: MAX_PAYLOAD as u32,
        });
        let frame = Frame::new(0, RESP, application_message(MESSAGE_HELLO_ACK, ack))?;
        assert!(matches!(
            connector.accept_hello_ack(frame),
            Err(ProtocolError::InvalidHandshake)
        ));
        assert!(!connector.is_established());
        Ok(())
    }

    #[test]
    fn generated_frames_never_panic_a_session() -> Result<(), ProtocolError> {
        let mut state = 5_u64;
        for _case in 0..64 {
            let (mut connector, mut listener) = connected_sessions()?;
            for _frame in 0..64 {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                let bits = state >> 32;
                let flags = [REQ, RESP, RESP | ERR, PUSH, CANCEL][bits as usize % 5];
                let payload = if flags == CANCEL {
                    Vec::new()
                } else {
                    vec![(bits >> 8) as u8; (bits >> 16) as usize % 4]
                };
                let frame = Frame::new((bits >> 4) as u32 % 8, flags, payload)?;
                let _ = connector.accept_frame(frame.clone());
                let _ = listener.accept_frame(frame);
            }
        }
        Ok(())
    }

    fn edit_request(trace_id: u64) -> schema::EditRequest {
        schema::EditRequest {
            trace_id,
            expected_version: 0,
            char_offset: 0,
            text: "x".to_owned(),
            dispatch_ns: 1,
        }
    }

    fn viewport(trace_id: u64) -> schema::ViewportSnapshot {
        schema::ViewportSnapshot {
            trace_id,
            version: 1,
            text: "x".to_owned(),
            core_received_ns: 1,
            version_increment_ns: 1,
            viewport_emit_ns: 1,
        }
    }

    fn viewport_frame(stream: u32, trace_id: u64) -> Result<Frame, ProtocolError> {
        Frame::new(
            stream,
            RESP,
            application_message(
                MESSAGE_VIEWPORT,
                schema::encode_viewport(&viewport(trace_id)),
            ),
        )
    }

    #[test]
    fn late_replies_do_not_fail_the_next_request() -> Result<(), ProtocolError> {
        let (session, _) = connected_sessions()?;
        let mut client = Client {
            stream: TimeoutStream::new(Vec::new()),
            session,
            closed: false,
        };
        let soon = || Instant::now() + Duration::from_millis(20);
        assert!(client.heartbeat_before(1, soon()).is_err());
        assert!(client.edit_before(&edit_request(1), soon()).is_err());

        let mut late = Session::heartbeat(1)?.encoded()?;
        late.extend(viewport_frame(1, 1)?.encoded()?);
        late.extend(Session::heartbeat(2)?.encoded()?);
        client.stream.reply = io::Cursor::new(late);
        client.heartbeat(2)?;

        assert!(client.heartbeat_before(3, soon()).is_err());
        let mut late = Session::heartbeat(3)?.encoded()?;
        late.extend(viewport_frame(3, 2)?.encoded()?);
        client.stream.reply = io::Cursor::new(late);
        assert_eq!(client.edit(&edit_request(2))?.trace_id, 2);
        Ok(())
    }

    #[test]
    fn a_timeout_inside_a_frame_closes_the_client() -> Result<(), ProtocolError> {
        let (session, _) = connected_sessions()?;
        let reply = viewport_frame(1, 1)?.encoded()?;
        let mut client = Client {
            stream: TimeoutStream::new(reply[..HEADER_LEN + 1].to_vec()),
            session,
            closed: false,
        };
        let deadline = Instant::now() + Duration::from_millis(20);
        assert!(matches!(
            client.edit_before(&edit_request(1), deadline),
            Err(ProtocolError::RequestTimeout(1))
        ));
        client.stream.reply = io::Cursor::new(Session::heartbeat(1)?.encoded()?);
        assert!(matches!(
            client.heartbeat(1),
            Err(ProtocolError::Io(ref error)) if error.kind() == io::ErrorKind::NotConnected
        ));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn an_idle_server_outlives_the_frame_deadline() -> Result<(), Box<dyn std::error::Error>> {
        let (client_stream, server_stream) = nvide_platform::LocalStream::pair()?;
        let server = std::thread::spawn(move || {
            serve(server_stream, schema::Role::Core, |_| unreachable!())
        });
        let mut client = Client::connect(client_stream, schema::Role::Ui)?;
        std::thread::sleep(QUEUE_WAIT + Duration::from_millis(200));
        client.heartbeat(1)?;
        drop(client);
        server.join().map_err(|_| "server thread panicked")??;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn an_oversized_response_fails_only_its_request() -> Result<(), Box<dyn std::error::Error>> {
        let (client_stream, server_stream) = nvide_platform::LocalStream::pair()?;
        let server = std::thread::spawn(move || {
            serve(server_stream, schema::Role::Core, |request| {
                let mut reply = viewport(edit_only(request)?.trace_id);
                reply.text = "x".repeat(MAX_PAYLOAD);
                Ok(Response::Viewport(reply))
            })
        });
        let mut client = Client::connect(client_stream, schema::Role::Ui)?;
        assert!(matches!(
            client.edit(&edit_request(1)),
            Err(ProtocolError::Lifecycle("core failure"))
        ));
        client.heartbeat(1)?;
        drop(client);
        server.join().map_err(|_| "server thread panicked")??;
        Ok(())
    }

    #[test]
    fn a_large_waiter_does_not_starve_a_smaller_one() -> Result<(), ProtocolError> {
        let queue = std::sync::Arc::new(BoundedQueue::default());
        queue.push(Frame::new(1, PUSH, vec![0; 1024])?)?;
        queue.push(Frame::new(3, PUSH, vec![0; MAX_PAYLOAD])?)?;
        queue.push(Frame::new(
            5,
            PUSH,
            vec![0; MAX_PAYLOAD - 1024 - 3 * HEADER_LEN],
        )?)?;
        let spawn_push = |stream, length| {
            let queue = std::sync::Arc::clone(&queue);
            let handle = std::thread::spawn(move || {
                queue.push_before(
                    Frame::new(stream, PUSH, vec![0; length])?,
                    Instant::now() + Duration::from_secs(2),
                )
            });
            std::thread::sleep(Duration::from_millis(50));
            handle
        };
        let large = spawn_push(7, MAX_PAYLOAD);
        let small = spawn_push(9, 512);
        assert!(queue.pop().is_some());
        let started = Instant::now();
        small
            .join()
            .map_err(|_| ProtocolError::Lifecycle("queue thread panicked"))??;
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(matches!(large.join(), Ok(Err(ProtocolError::QueueFull))));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn malformed_schema_closes_real_stream() -> Result<(), Box<dyn std::error::Error>> {
        let (client_stream, server_stream) = nvide_platform::LocalStream::pair()?;
        let server = std::thread::spawn(move || {
            serve(server_stream, schema::Role::Core, |_| unreachable!())
        });
        let mut client = Client::connect(client_stream, schema::Role::Ui)?;
        client
            .session
            .open_request(application_message(MESSAGE_EDIT, vec![0xff]))?
            .write_to(&mut client.stream)?;
        client.stream.flush()?;
        let result = server.join().map_err(|_| "server thread panicked")?;
        assert!(matches!(result, Err(ProtocolError::Schema(_))));
        assert!(read_frame(&mut client.stream, MAX_PAYLOAD)?.is_none());
        Ok(())
    }

    struct TimeoutStream {
        reply: std::io::Cursor<Vec<u8>>,
        written: Vec<u8>,
    }

    struct SlowTransactionStream {
        written: Vec<u8>,
        writes: usize,
    }

    impl Read for SlowTransactionStream {
        fn read(&mut self, _bytes: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "stalled response",
            ))
        }
    }

    impl Write for SlowTransactionStream {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.writes == 0 {
                std::thread::sleep(Duration::from_millis(400));
            }
            self.writes += 1;
            self.written.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl TimeoutStream {
        fn new(reply: Vec<u8>) -> Self {
            Self {
                reply: std::io::Cursor::new(reply),
                written: Vec::new(),
            }
        }
    }

    impl Read for TimeoutStream {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            if self.reply.position() < self.reply.get_ref().len() as u64 {
                self.reply.read(bytes)
            } else {
                Err(io::Error::new(io::ErrorKind::TimedOut, "test timeout"))
            }
        }
    }

    impl Write for TimeoutStream {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.written.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn connected_sessions() -> Result<(Session, Session), ProtocolError> {
        let mut connector = Session::new(Side::Connector, schema::Role::Ui, MAX_PAYLOAD);
        let mut listener = Session::new(Side::Listener, schema::Role::Core, MAX_PAYLOAD);
        let reply = listener.accept_hello(connector.start_handshake()?)?;
        connector.accept_hello_ack(reply)?;
        Ok((connector, listener))
    }
}
