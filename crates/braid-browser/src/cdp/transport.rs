//! Chrome DevTools Protocol messages and transport abstraction.
//!
//! macOS and Linux use the portless `--remote-debugging-pipe` transport (NUL-delimited JSON over
//! file descriptors 3 and 4). Windows may fall back to the loopback WebSocket transport behind the
//! same [`CdpTransport`] trait.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use uuid::Uuid;

use crate::error::{BrowserError, BrowserResult};

/// Maximum CDP frame payload accepted from a transport, guarding against runaway allocations.
const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
/// Size of each transport read chunk.
const READ_CHUNK_BYTES: usize = 32 * 1024;
/// Connections closed from a read error still allow a bounded shutdown wait.
const WS_HANDSHAKE_LIMIT: usize = 16 * 1024;

/// One JSON-RPC CDP request sent to Chromium.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct CdpRequest {
    pub id: u64,
    pub method: String,
    pub params: Value,
    #[serde(
        rename = "sessionId",
        alias = "session_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub session_id: Option<String>,
}

/// Structured CDP protocol error.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct CdpError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

/// One CDP response or event frame received from Chromium.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct CdpResponse {
    pub id: Option<u64>,
    pub result: Option<Value>,
    pub error: Option<CdpError>,
    pub method: Option<String>,
    pub params: Option<Value>,
    #[serde(rename = "sessionId", alias = "session_id")]
    pub session_id: Option<String>,
}

/// Byte-frame transport underneath the CDP client.
#[async_trait]
pub trait CdpTransport: Send + Sync {
    /// Send one complete JSON frame to Chromium (without a trailing NUL).
    async fn send_frame(&self, payload: &[u8]) -> BrowserResult<()>;

    /// Receive the next complete JSON frame from Chromium, or `None` on clean EOF.
    async fn recv_frame(&self) -> BrowserResult<Option<Vec<u8>>>;

    /// Receive the next frame into a caller-owned buffer, reusing its allocation.
    ///
    /// Returns `Ok(true)` when a frame was written into `buf` and `Ok(false)` on clean EOF.
    async fn recv_frame_into(&self, buf: &mut Vec<u8>) -> BrowserResult<bool> {
        match self.recv_frame().await? {
            Some(frame) => {
                buf.clear();
                buf.extend_from_slice(&frame);
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Close the transport and release its file descriptors or socket.
    async fn close(&self) -> BrowserResult<()>;

    /// Whether the transport is still open.
    fn is_open(&self) -> bool;

    /// Diagnostic name of this transport implementation.
    fn transport_name(&self) -> &'static str;
}

/// Reusable read state of the pipe transport.
struct PipeReaderState {
    reader: Box<dyn AsyncRead + Send + Unpin>,
    buffer: Vec<u8>,
    start: usize,
}

/// Reusable write state of the pipe transport.
struct PipeWriterState {
    writer: Box<dyn AsyncWrite + Send + Unpin>,
    buffer: Vec<u8>,
}

/// Portless pipe transport over Chromium fd 3/4 (macOS/Linux default).
///
/// Chrome reads CDP commands from descriptor 3 and writes responses/events to descriptor 4, with
/// every message encoded as JSON terminated by a single NUL byte. Reads and writes hold separate
/// async locks so a pending read never blocks an outgoing command, and both directions reuse their
/// accumulation buffers across frames.
pub struct PipeTransport {
    closed: AtomicBool,
    reader: tokio::sync::Mutex<Option<PipeReaderState>>,
    writer: tokio::sync::Mutex<Option<PipeWriterState>>,
}

impl Default for PipeTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl PipeTransport {
    /// Create an unconnected pipe transport placeholder.
    ///
    /// Wave 0 callers may keep constructing this value; real I/O uses [`Self::from_reader_writer`]
    /// or the Unix descriptor constructors below.
    pub fn new() -> Self {
        Self {
            closed: AtomicBool::new(false),
            reader: tokio::sync::Mutex::new(None),
            writer: tokio::sync::Mutex::new(None),
        }
    }

    /// Build a pipe transport from any async reader and writer pair.
    pub fn from_reader_writer<R, W>(reader: R, writer: W) -> Self
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        Self {
            closed: AtomicBool::new(false),
            reader: tokio::sync::Mutex::new(Some(PipeReaderState {
                reader: Box::new(reader),
                buffer: Vec::with_capacity(READ_CHUNK_BYTES),
                start: 0,
            })),
            writer: tokio::sync::Mutex::new(Some(PipeWriterState {
                writer: Box::new(writer),
                buffer: Vec::with_capacity(1024),
            })),
        }
    }

    /// Build a pipe transport from Tokio Unix pipe halves.
    #[cfg(unix)]
    pub fn from_tokio_pipes(
        reader: tokio::net::unix::pipe::Receiver,
        writer: tokio::net::unix::pipe::Sender,
    ) -> Self {
        Self::from_reader_writer(reader, writer)
    }

    /// Build a pipe transport from raw owned descriptors connected to Chrome fd 4 (read) and fd 3
    /// (write).
    #[cfg(unix)]
    pub fn from_owned_fds(
        read_fd: std::os::fd::OwnedFd,
        write_fd: std::os::fd::OwnedFd,
    ) -> io::Result<Self> {
        let reader = tokio::net::unix::pipe::Receiver::from_owned_fd(read_fd)?;
        let writer = tokio::net::unix::pipe::Sender::from_owned_fd(write_fd)?;
        Ok(Self::from_tokio_pipes(reader, writer))
    }

    /// Whether this transport was constructed with live I/O endpoints.
    pub fn is_connected(&self) -> bool {
        self.is_open()
    }
}

#[async_trait]
impl CdpTransport for PipeTransport {
    async fn send_frame(&self, payload: &[u8]) -> BrowserResult<()> {
        if self.closed.load(Ordering::Acquire) {
            return Err(BrowserError::Cdp(
                "pipe transport is already closed".to_owned(),
            ));
        }
        let mut guard = self.writer.lock().await;
        let Some(state) = guard.as_mut() else {
            return Err(BrowserError::InvalidRequest(
                "pipe transport is not connected".to_owned(),
            ));
        };
        state.buffer.clear();
        state.buffer.extend_from_slice(payload);
        state.buffer.push(0);
        if let Err(error) = state.writer.write_all(&state.buffer).await {
            self.closed.store(true, Ordering::Release);
            return Err(BrowserError::Io(error));
        }
        if let Err(error) = state.writer.flush().await {
            self.closed.store(true, Ordering::Release);
            return Err(BrowserError::Io(error));
        }
        Ok(())
    }

    async fn recv_frame(&self) -> BrowserResult<Option<Vec<u8>>> {
        let mut frame = Vec::new();
        if self.recv_frame_into(&mut frame).await? {
            Ok(Some(frame))
        } else {
            Ok(None)
        }
    }

    async fn recv_frame_into(&self, out: &mut Vec<u8>) -> BrowserResult<bool> {
        let mut guard = self.reader.lock().await;
        let Some(state) = guard.as_mut() else {
            return Err(BrowserError::InvalidRequest(
                "pipe transport is not connected".to_owned(),
            ));
        };
        loop {
            if let Some(relative) = state.buffer[state.start..]
                .iter()
                .position(|byte| *byte == 0)
            {
                let end = state.start + relative;
                out.clear();
                out.extend_from_slice(&state.buffer[state.start..end]);
                state.start = end + 1;
                if state.start == state.buffer.len() {
                    state.buffer.clear();
                    state.start = 0;
                } else if state.start >= READ_CHUNK_BYTES {
                    state.buffer.drain(..state.start);
                    state.start = 0;
                }
                return Ok(true);
            }
            if state.buffer.len().saturating_sub(state.start) > MAX_FRAME_BYTES {
                self.closed.store(true, Ordering::Release);
                return Err(BrowserError::Cdp(
                    "CDP pipe frame exceeded the maximum allowed size".to_owned(),
                ));
            }
            let mut chunk = [0u8; READ_CHUNK_BYTES];
            match state.reader.read(&mut chunk).await {
                Ok(0) => {
                    self.closed.store(true, Ordering::Release);
                    return Ok(false);
                }
                Ok(read) => {
                    state.buffer.extend_from_slice(&chunk[..read]);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    self.closed.store(true, Ordering::Release);
                    return Err(BrowserError::Io(error));
                }
            }
        }
    }

    async fn close(&self) -> BrowserResult<()> {
        self.closed.store(true, Ordering::Release);
        let mut writer = self.writer.lock().await;
        if let Some(mut state) = writer.take() {
            let _ = state.writer.shutdown().await;
        }
        Ok(())
    }

    fn is_open(&self) -> bool {
        !self.closed.load(Ordering::Acquire)
    }

    fn transport_name(&self) -> &'static str {
        "pipe"
    }
}

/// Loopback WebSocket fallback transport (used where pipe descriptors are unavailable).
///
/// The implementation speaks the minimal RFC 6455 client handshake and text-frame framing needed
/// for CDP over a loopback endpoint; it is intentionally dependency-free so the crate stays lean.
pub struct LoopbackWsTransport {
    closed: AtomicBool,
    reader: tokio::sync::Mutex<Option<WsReader>>,
    writer: tokio::sync::Mutex<Option<WsWriter>>,
}

struct WsReader {
    stream: tokio::net::tcp::OwnedReadHalf,
    buffer: Vec<u8>,
    start: usize,
    fragments: Vec<u8>,
}

struct WsWriter {
    stream: tokio::net::tcp::OwnedWriteHalf,
    mask_seed: u32,
}

struct WsFrame {
    fin: bool,
    opcode: u8,
    payload: Vec<u8>,
}

impl Default for LoopbackWsTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl LoopbackWsTransport {
    /// Create an unconnected WebSocket transport placeholder.
    pub fn new() -> Self {
        Self {
            closed: AtomicBool::new(false),
            reader: tokio::sync::Mutex::new(None),
            writer: tokio::sync::Mutex::new(None),
        }
    }

    /// Connect to a loopback `ws://` endpoint and complete the RFC 6455 handshake.
    pub async fn connect(url: &str) -> BrowserResult<Self> {
        let parsed = url::Url::parse(url).map_err(|error| {
            BrowserError::InvalidRequest(format!("invalid loopback WebSocket URL: {error}"))
        })?;
        if parsed.scheme() != "ws" {
            return Err(BrowserError::Unsupported(format!(
                "loopback WebSocket transport only supports ws:// (got {})",
                parsed.scheme()
            )));
        }
        let host = parsed
            .host_str()
            .ok_or_else(|| BrowserError::InvalidRequest("WebSocket URL has no host".to_owned()))?;
        let port = parsed.port_or_known_default().unwrap_or(80);
        let mut stream = tokio::net::TcpStream::connect((host, port))
            .await
            .map_err(BrowserError::Io)?;
        let _ = stream.set_nodelay(true);
        let mut path = parsed.path().to_owned();
        if path.is_empty() {
            path.push('/');
        }
        if let Some(query) = parsed.query() {
            path.push('?');
            path.push_str(query);
        }
        let key = base64_encode(&Uuid::now_v7().into_bytes());
        let host_header = if parsed.port().is_some() {
            format!("{host}:{port}")
        } else {
            host.to_owned()
        };
        let handshake = format!(
            "GET {path} HTTP/1.1\r\nHost: {host_header}\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(handshake.as_bytes())
            .await
            .map_err(BrowserError::Io)?;
        let mut received = Vec::new();
        let header_end = loop {
            if let Some(position) = received.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
            if received.len() > WS_HANDSHAKE_LIMIT {
                return Err(BrowserError::Cdp(
                    "loopback WebSocket handshake header exceeded limit".to_owned(),
                ));
            }
            let mut chunk = [0u8; 1024];
            let read = stream.read(&mut chunk).await.map_err(BrowserError::Io)?;
            if read == 0 {
                return Err(BrowserError::Cdp(
                    "loopback WebSocket closed during handshake".to_owned(),
                ));
            }
            received.extend_from_slice(&chunk[..read]);
        };
        let head = String::from_utf8_lossy(&received[..header_end]);
        let status_line = head.lines().next().unwrap_or_default();
        let mut status_parts = status_line.split_whitespace();
        let _http_version = status_parts.next();
        let status_code = status_parts.next().unwrap_or_default();
        if status_code != "101" {
            return Err(BrowserError::Cdp(format!(
                "loopback WebSocket handshake rejected with status `{status_code}`"
            )));
        }
        let leftover = received.split_off(header_end);
        let (read_half, write_half) = stream.into_split();
        let mut buffer = Vec::with_capacity(READ_CHUNK_BYTES);
        buffer.extend_from_slice(&leftover);
        let mask_seed = u32::from_le_bytes(
            Uuid::now_v7().into_bytes()[0..4]
                .try_into()
                .unwrap_or([1, 2, 3, 4]),
        );
        Ok(Self {
            closed: AtomicBool::new(false),
            reader: tokio::sync::Mutex::new(Some(WsReader {
                stream: read_half,
                buffer,
                start: 0,
                fragments: Vec::new(),
            })),
            writer: tokio::sync::Mutex::new(Some(WsWriter {
                stream: write_half,
                mask_seed,
            })),
        })
    }

    async fn write_ws_frame(&self, opcode: u8, payload: &[u8]) -> BrowserResult<()> {
        if self.closed.load(Ordering::Acquire) {
            return Err(BrowserError::Cdp(
                "loopback WebSocket transport is closed".to_owned(),
            ));
        }
        let mut guard = self.writer.lock().await;
        let Some(state) = guard.as_mut() else {
            return Err(BrowserError::InvalidRequest(
                "loopback WebSocket transport is not connected".to_owned(),
            ));
        };
        state.mask_seed = state.mask_seed.wrapping_add(0x9e37_79b9);
        let mask = state.mask_seed.to_le_bytes();
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | (opcode & 0x0f));
        let length = payload.len();
        if length <= 125 {
            frame.push(0x80 | length as u8);
        } else if length <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(length as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(length as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (index, byte) in payload.iter().enumerate() {
            frame.push(byte ^ mask[index % 4]);
        }
        if let Err(error) = state.stream.write_all(&frame).await {
            self.closed.store(true, Ordering::Release);
            return Err(BrowserError::Io(error));
        }
        if let Err(error) = state.stream.flush().await {
            self.closed.store(true, Ordering::Release);
            return Err(BrowserError::Io(error));
        }
        Ok(())
    }
}

impl WsReader {
    fn compact(&mut self) {
        if self.start == self.buffer.len() {
            self.buffer.clear();
            self.start = 0;
        } else if self.start >= READ_CHUNK_BYTES {
            self.buffer.drain(..self.start);
            self.start = 0;
        }
    }

    async fn read_more(&mut self) -> io::Result<usize> {
        let mut chunk = [0u8; READ_CHUNK_BYTES];
        let read = self.stream.read(&mut chunk).await?;
        if read > 0 {
            self.buffer.extend_from_slice(&chunk[..read]);
        }
        Ok(read)
    }

    fn try_parse_frame(&mut self) -> io::Result<Option<WsFrame>> {
        let available = &self.buffer[self.start..];
        if available.len() < 2 {
            return Ok(None);
        }
        let first = available[0];
        let second = available[1];
        let fin = first & 0x80 != 0;
        let opcode = first & 0x0f;
        let masked = second & 0x80 != 0;
        let length_code = second & 0x7f;
        let mut cursor = 2usize;
        let payload_len = match length_code {
            0..=125 => length_code as usize,
            126 => {
                if available.len() < cursor + 2 {
                    return Ok(None);
                }
                cursor += 2;
                u16::from_be_bytes([available[2], available[3]]) as usize
            }
            127 => {
                if available.len() < cursor + 8 {
                    return Ok(None);
                }
                let raw: [u8; 8] = available[2..10].try_into().unwrap_or_default();
                cursor += 8;
                usize::try_from(u64::from_be_bytes(raw)).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "WebSocket frame too large")
                })?
            }
            _ => unreachable!(),
        };
        if payload_len > MAX_FRAME_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "WebSocket frame exceeded the maximum allowed size",
            ));
        }
        let mask = if masked {
            if available.len() < cursor + 4 {
                return Ok(None);
            }
            let raw: [u8; 4] = available[cursor..cursor + 4].try_into().unwrap_or_default();
            cursor += 4;
            Some(raw)
        } else {
            None
        };
        let total = cursor + payload_len;
        if available.len() < total {
            return Ok(None);
        }
        let mut payload = available[cursor..total].to_vec();
        if let Some(mask) = mask {
            for (index, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[index % 4];
            }
        }
        self.start += total;
        self.compact();
        Ok(Some(WsFrame {
            fin,
            opcode,
            payload,
        }))
    }
}

#[async_trait]
impl CdpTransport for LoopbackWsTransport {
    async fn send_frame(&self, payload: &[u8]) -> BrowserResult<()> {
        self.write_ws_frame(0x1, payload).await
    }

    async fn recv_frame(&self) -> BrowserResult<Option<Vec<u8>>> {
        let mut frame = Vec::new();
        if self.recv_frame_into(&mut frame).await? {
            Ok(Some(frame))
        } else {
            Ok(None)
        }
    }

    async fn recv_frame_into(&self, out: &mut Vec<u8>) -> BrowserResult<bool> {
        loop {
            let payload = {
                let mut guard = self.reader.lock().await;
                let Some(state) = guard.as_mut() else {
                    return Err(BrowserError::InvalidRequest(
                        "loopback WebSocket transport is not connected".to_owned(),
                    ));
                };
                let frame = loop {
                    if let Some(frame) = state.try_parse_frame().map_err(BrowserError::Io)? {
                        break Some(frame);
                    }
                    match state.read_more().await {
                        Ok(0) => {
                            self.closed.store(true, Ordering::Release);
                            break None;
                        }
                        Ok(_) => continue,
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(error) => {
                            self.closed.store(true, Ordering::Release);
                            return Err(BrowserError::Io(error));
                        }
                    }
                };
                let Some(frame) = frame else {
                    return Ok(false);
                };
                match frame.opcode {
                    0x0 => {
                        state.fragments.extend_from_slice(&frame.payload);
                        if frame.fin {
                            std::mem::take(&mut state.fragments)
                        } else {
                            continue;
                        }
                    }
                    0x1 | 0x2 => {
                        if frame.fin {
                            frame.payload
                        } else {
                            state.fragments.clear();
                            state.fragments.extend_from_slice(&frame.payload);
                            continue;
                        }
                    }
                    0x8 => {
                        self.closed.store(true, Ordering::Release);
                        return Ok(false);
                    }
                    0x9 => {
                        drop(guard);
                        self.write_ws_frame(0xA, &frame.payload).await?;
                        continue;
                    }
                    0xA => continue,
                    _ => continue,
                }
            };
            out.clear();
            out.extend_from_slice(&payload);
            return Ok(true);
        }
    }

    async fn close(&self) -> BrowserResult<()> {
        if !self.closed.swap(true, Ordering::AcqRel) {
            let _ = self.write_ws_frame_unchecked(0x8, &[]).await;
        }
        if let Some(mut writer) = self.writer.lock().await.take() {
            let _ = writer.stream.shutdown().await;
        }
        Ok(())
    }

    fn is_open(&self) -> bool {
        !self.closed.load(Ordering::Acquire)
    }

    fn transport_name(&self) -> &'static str {
        "loopback_ws"
    }
}

impl LoopbackWsTransport {
    async fn write_ws_frame_unchecked(&self, opcode: u8, payload: &[u8]) -> BrowserResult<()> {
        let mut guard = self.writer.lock().await;
        let Some(state) = guard.as_mut() else {
            return Ok(());
        };
        state.mask_seed = state.mask_seed.wrapping_add(0x9e37_79b9);
        let mask = state.mask_seed.to_le_bytes();
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | (opcode & 0x0f));
        let length = payload.len();
        if length <= 125 {
            frame.push(0x80 | length as u8);
        } else if length <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(length as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(length as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (index, byte) in payload.iter().enumerate() {
            frame.push(byte ^ mask[index % 4]);
        }
        let _ = state.stream.write_all(&frame).await;
        let _ = state.stream.flush().await;
        Ok(())
    }
}

/// Encode bytes with the standard base64 alphabet and padding.
pub(crate) fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut chunks = input.chunks_exact(3);
    for chunk in &mut chunks {
        let triple = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | chunk[2] as u32;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(triple & 0x3f) as usize] as char);
    }
    match chunks.remainder() {
        [first] => {
            let triple = (*first as u32) << 16;
            out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        }
        [first, second] => {
            let triple = ((*first as u32) << 16) | ((*second as u32) << 8);
            out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

/// Decode standard base64 text, tolerating surrounding whitespace.
pub(crate) fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    fn value(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let filtered: Vec<u8> = input
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    if !filtered.len().is_multiple_of(4) {
        return Err("base64 input length is not a multiple of four".to_owned());
    }
    let mut out = Vec::with_capacity(filtered.len() / 4 * 3);
    for chunk in filtered.chunks_exact(4) {
        let a = value(chunk[0]).ok_or_else(|| "invalid base64 byte".to_owned())? as u32;
        let b = value(chunk[1]).ok_or_else(|| "invalid base64 byte".to_owned())? as u32;
        let c_pad = chunk[2] == b'=';
        let d_pad = chunk[3] == b'=';
        if c_pad && !d_pad {
            return Err("invalid base64 padding".to_owned());
        }
        let c = if c_pad {
            0
        } else {
            value(chunk[2]).ok_or_else(|| "invalid base64 byte".to_owned())? as u32
        };
        let d = if d_pad {
            0
        } else {
            value(chunk[3]).ok_or_else(|| "invalid base64 byte".to_owned())? as u32
        };
        let triple = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((triple >> 16) & 0xff) as u8);
        if !c_pad {
            out.push(((triple >> 8) & 0xff) as u8);
        }
        if !d_pad {
            out.push((triple & 0xff) as u8);
        }
    }
    Ok(out)
}
