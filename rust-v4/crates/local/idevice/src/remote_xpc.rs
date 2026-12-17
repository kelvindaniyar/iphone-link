//! Pure-Rust Apple RemoteXPC over HTTP/2 wire client (`XpcObject`, `XpcWrapper`,
//! flow-controlled `DATA` frames, and out-of-band `FileTransfer` streams).
//!
//! Matches Apple's `remoted` / `cryptexd` (`com.apple.security.cryptexd.remote`) wire framing
//! byte-for-byte with zero external crates.

use std::collections::{HashMap, HashSet, VecDeque};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{IdeviceError, ReadWrite};

pub const HTTP2_MAGIC: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

pub const XPC_WRAPPER_MAGIC: u32 = 0x29B0_0B92;
pub const XPC_PAYLOAD_MAGIC: u32 = 0x4213_3742;
pub const XPC_PAYLOAD_PROTOCOL_VERSION: u32 = 0x0000_0005;

pub const XPC_FLAG_ALWAYS_SET: u32 = 0x0000_0001;
pub const XPC_FLAG_DATA_PRESENT: u32 = 0x0000_0100;
pub const XPC_FLAG_WANTING_REPLY: u32 = 0x0001_0000;
pub const XPC_FLAG_REPLY: u32 = 0x0002_0000;
pub const XPC_FLAG_FILE_TX_STREAM_REQUEST: u32 = 0x0010_0000;
pub const XPC_FLAG_FILE_TX_STREAM_RESPONSE: u32 = 0x0020_0000;
pub const XPC_FLAG_INIT_HANDSHAKE: u32 = 0x0040_0000;

pub const XPC_TYPE_NULL: u32 = 0x0000_1000;
pub const XPC_TYPE_BOOL: u32 = 0x0000_2000;
pub const XPC_TYPE_INT64: u32 = 0x0000_3000;
pub const XPC_TYPE_UINT64: u32 = 0x0000_4000;
pub const XPC_TYPE_DOUBLE: u32 = 0x0000_5000;
pub const XPC_TYPE_DATE: u32 = 0x0000_7000;
pub const XPC_TYPE_DATA: u32 = 0x0000_8000;
pub const XPC_TYPE_STRING: u32 = 0x0000_9000;
pub const XPC_TYPE_UUID: u32 = 0x0000_A000;
pub const XPC_TYPE_ARRAY: u32 = 0x0000_E000;
pub const XPC_TYPE_DICT: u32 = 0x0000_F000;
pub const XPC_TYPE_FILE_TRANSFER: u32 = 0x0001_A000;

const ROOT_CHANNEL: u32 = 1;
const REPLY_CHANNEL: u32 = 3;
const DEFAULT_PEER_WINDOW_SIZE: i64 = 65_535;
const MAX_OUTBOUND_FRAME_SIZE: usize = 16_384;
const LOCAL_INITIAL_WINDOW_SIZE: u32 = 16 * 1024 * 1024;
const LOCAL_WINDOW_INCREMENT: u32 = LOCAL_INITIAL_WINDOW_SIZE - 65_535;

/// Recursive Apple XPC object value.
#[derive(Debug, Clone, PartialEq)]
pub enum XpcObject {
    Null,
    Bool(bool),
    Int64(i64),
    Uint64(u64),
    Double(f64),
    Date(i64),
    Data(Vec<u8>),
    String(String),
    Uuid([u8; 16]),
    Array(Vec<XpcObject>),
    Dictionary(Vec<(String, XpcObject)>),
    FileTransfer { transfer_id: u64, size: u64 },
}

impl XpcObject {
    pub fn dict_get(&self, key: &str) -> Option<&XpcObject> {
        match self {
            Self::Dictionary(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_data(&self) -> Option<&[u8]> {
        match self {
            Self::Data(b) => Some(b.as_slice()),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            Self::Bool(b) => Some(b),
            Self::Uint64(u) => Some(u != 0),
            Self::Int64(i) => Some(i != 0),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match *self {
            Self::Uint64(u) => Some(u),
            Self::Int64(i) if i >= 0 => Some(i as u64),
            Self::Bool(b) => Some(if b { 1 } else { 0 }),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Self::Int64(i) => Some(i),
            Self::Uint64(u) => i64::try_from(u).ok(),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[XpcObject]> {
        match self {
            Self::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    pub fn as_dict(&self) -> Option<&[(String, XpcObject)]> {
        match self {
            Self::Dictionary(entries) => Some(entries.as_slice()),
            _ => None,
        }
    }
}

fn pad4(out: &mut Vec<u8>, len: usize) {
    let rem = len % 4;
    if rem != 0 {
        for _ in 0..(4 - rem) {
            out.push(0);
        }
    }
}

fn write_cstring_aligned(out: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    out.extend_from_slice(b);
    out.push(0);
    pad4(out, b.len() + 1);
}

pub fn encode_xpc_object(out: &mut Vec<u8>, obj: &XpcObject) {
    match obj {
        XpcObject::Null => out.extend_from_slice(&XPC_TYPE_NULL.to_le_bytes()),
        XpcObject::Bool(b) => {
            out.extend_from_slice(&XPC_TYPE_BOOL.to_le_bytes());
            out.extend_from_slice(&(if *b { 1u32 } else { 0u32 }).to_le_bytes());
        }
        XpcObject::Int64(v) => {
            out.extend_from_slice(&XPC_TYPE_INT64.to_le_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        }
        XpcObject::Uint64(v) => {
            out.extend_from_slice(&XPC_TYPE_UINT64.to_le_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        }
        XpcObject::Double(v) => {
            out.extend_from_slice(&XPC_TYPE_DOUBLE.to_le_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        }
        XpcObject::Date(v) => {
            out.extend_from_slice(&XPC_TYPE_DATE.to_le_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        }
        XpcObject::Data(bytes) => {
            out.extend_from_slice(&XPC_TYPE_DATA.to_le_bytes());
            out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(bytes);
            pad4(out, bytes.len());
        }
        XpcObject::String(s) => {
            out.extend_from_slice(&XPC_TYPE_STRING.to_le_bytes());
            let b = s.as_bytes();
            let with_nul = b.len() + 1;
            out.extend_from_slice(&(with_nul as u32).to_le_bytes());
            out.extend_from_slice(b);
            out.push(0);
            pad4(out, with_nul);
        }
        XpcObject::Uuid(raw) => {
            out.extend_from_slice(&XPC_TYPE_UUID.to_le_bytes());
            out.extend_from_slice(raw);
        }
        XpcObject::Array(items) => {
            out.extend_from_slice(&XPC_TYPE_ARRAY.to_le_bytes());
            let mut body = Vec::new();
            body.extend_from_slice(&(items.len() as u32).to_le_bytes());
            for item in items {
                encode_xpc_object(&mut body, item);
            }
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&body);
        }
        XpcObject::Dictionary(entries) => {
            out.extend_from_slice(&XPC_TYPE_DICT.to_le_bytes());
            let mut body = Vec::new();
            body.extend_from_slice(&(entries.len() as u32).to_le_bytes());
            for (k, v) in entries {
                write_cstring_aligned(&mut body, k);
                encode_xpc_object(&mut body, v);
            }
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&body);
        }
        XpcObject::FileTransfer { transfer_id, size } => {
            out.extend_from_slice(&XPC_TYPE_FILE_TRANSFER.to_le_bytes());
            out.extend_from_slice(&transfer_id.to_le_bytes());
            let meta = XpcObject::Dictionary(vec![("s".into(), XpcObject::Uint64(*size))]);
            encode_xpc_object(out, &meta);
        }
    }
}

pub fn build_xpc_wrapper(flags: u32, message_id: u64, payload: Option<&XpcObject>) -> Vec<u8> {
    let mut body = Vec::new();
    if let Some(obj) = payload {
        body.extend_from_slice(&XPC_PAYLOAD_MAGIC.to_le_bytes());
        body.extend_from_slice(&XPC_PAYLOAD_PROTOCOL_VERSION.to_le_bytes());
        encode_xpc_object(&mut body, obj);
    }
    let mut out = Vec::with_capacity(24 + body.len());
    out.extend_from_slice(&XPC_WRAPPER_MAGIC.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&(body.len() as u64).to_le_bytes());
    out.extend_from_slice(&message_id.to_le_bytes());
    out.extend_from_slice(&body);
    out
}

fn read_u32_le(data: &[u8], off: &mut usize) -> Option<u32> {
    let b = data.get(*off..*off + 4)?;
    *off += 4;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_u64_le(data: &[u8], off: &mut usize) -> Option<u64> {
    let b = data.get(*off..*off + 8)?;
    *off += 8;
    Some(u64::from_le_bytes([
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
    ]))
}

fn read_cstring_aligned(data: &[u8], off: &mut usize) -> Option<String> {
    let start = *off;
    let rel_nul = data.get(start..)?.iter().position(|&b| b == 0)?;
    let s = String::from_utf8_lossy(&data[start..start + rel_nul]).into_owned();
    let raw_len = rel_nul + 1;
    let aligned = (raw_len + 3) & !3;
    *off = start + aligned.min(data.len().saturating_sub(start));
    Some(s)
}

pub fn decode_xpc_object(data: &[u8], off: &mut usize) -> Option<XpcObject> {
    let ty = read_u32_le(data, off)?;
    match ty {
        XPC_TYPE_NULL => Some(XpcObject::Null),
        XPC_TYPE_BOOL => {
            let v = read_u32_le(data, off)?;
            Some(XpcObject::Bool(v != 0))
        }
        XPC_TYPE_INT64 => Some(XpcObject::Int64(read_u64_le(data, off)? as i64)),
        XPC_TYPE_UINT64 => Some(XpcObject::Uint64(read_u64_le(data, off)?)),
        XPC_TYPE_DOUBLE => Some(XpcObject::Double(f64::from_bits(read_u64_le(data, off)?))),
        XPC_TYPE_DATE => Some(XpcObject::Date(read_u64_le(data, off)? as i64)),
        XPC_TYPE_DATA => {
            let len = read_u32_le(data, off)? as usize;
            let bytes = data.get(*off..*off + len)?.to_vec();
            let aligned = (len + 3) & !3;
            *off += aligned.min(data.len().saturating_sub(*off));
            Some(XpcObject::Data(bytes))
        }
        XPC_TYPE_STRING => {
            let len = read_u32_le(data, off)? as usize;
            let slice = data.get(*off..*off + len)?;
            let trimmed = slice.strip_suffix(&[0]).unwrap_or(slice);
            let s = String::from_utf8_lossy(trimmed).into_owned();
            let aligned = (len + 3) & !3;
            *off += aligned.min(data.len().saturating_sub(*off));
            Some(XpcObject::String(s))
        }
        XPC_TYPE_UUID => {
            let b = data.get(*off..*off + 16)?;
            let mut arr = [0u8; 16];
            arr.copy_from_slice(b);
            *off += 16;
            Some(XpcObject::Uuid(arr))
        }
        XPC_TYPE_ARRAY => {
            let byte_len = read_u32_le(data, off)? as usize;
            let end = (*off).checked_add(byte_len)?;
            let count = read_u32_le(data, off)? as usize;
            let mut items = Vec::with_capacity(count.min(4096));
            for _ in 0..count {
                if *off >= end {
                    break;
                }
                items.push(decode_xpc_object(data, off)?);
            }
            *off = end;
            Some(XpcObject::Array(items))
        }
        XPC_TYPE_DICT => {
            let byte_len = read_u32_le(data, off)? as usize;
            let end = (*off).checked_add(byte_len)?;
            let count = read_u32_le(data, off)? as usize;
            let mut entries = Vec::with_capacity(count.min(4096));
            for _ in 0..count {
                if *off >= end {
                    break;
                }
                let k = read_cstring_aligned(data, off)?;
                let v = decode_xpc_object(data, off)?;
                entries.push((k, v));
            }
            *off = end;
            Some(XpcObject::Dictionary(entries))
        }
        XPC_TYPE_FILE_TRANSFER => {
            let transfer_id = read_u64_le(data, off)?;
            let meta = decode_xpc_object(data, off)?;
            let size = meta.dict_get("s").and_then(XpcObject::as_u64).unwrap_or(0);
            Some(XpcObject::FileTransfer { transfer_id, size })
        }
        _ => Some(XpcObject::Null),
    }
}

pub fn build_h2_frame(ftype: u8, flags: u8, stream_id: u32, payload: &[u8]) -> Vec<u8> {
    let l = payload.len();
    let mut out = Vec::with_capacity(9 + l);
    out.push(((l >> 16) & 0xFF) as u8);
    out.push(((l >> 8) & 0xFF) as u8);
    out.push((l & 0xFF) as u8);
    out.push(ftype);
    out.push(flags);
    out.extend_from_slice(&(stream_id & 0x7FFF_FFFF).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

#[derive(Debug, Clone)]
struct H2Frame {
    ftype: u8,
    flags: u8,
    stream_id: u32,
    body: Vec<u8>,
}

/// Flow-controlled Apple RemoteXPC HTTP/2 client supporting standard RPCs and
/// multi-stream `FileTransfer` uploads (`cryptexd::install`).
pub struct RemoteXpcClient {
    stream: Box<dyn ReadWrite>,
    next_msg_id: u64,
    next_outbound_stream_id: u32,
    peer_initial_window: i64,
    outbound_conn_window: i64,
    outbound_stream_windows: HashMap<u32, i64>,
    finished_file_streams: HashSet<u32>,
    buffered_data_frames: VecDeque<H2Frame>,
    xpc_acc: Vec<u8>,
}

impl RemoteXpcClient {
    /// Performs the Apple RemoteXPC HTTP/2 handshake (`PRI * HTTP/2.0`, streams 1 & 3,
    /// `SETTINGS` exchange) over `stream`.
    pub async fn connect(mut stream: Box<dyn ReadWrite>) -> Result<Self, IdeviceError> {
        let mut init = Vec::with_capacity(256);
        init.extend_from_slice(HTTP2_MAGIC);

        let mut settings = Vec::with_capacity(12);
        // SETTINGS_MAX_CONCURRENT_STREAMS (3) = 100
        settings.extend_from_slice(&3u16.to_be_bytes());
        settings.extend_from_slice(&100u32.to_be_bytes());
        // SETTINGS_INITIAL_WINDOW_SIZE (4) = 16 MB
        settings.extend_from_slice(&4u16.to_be_bytes());
        settings.extend_from_slice(&LOCAL_INITIAL_WINDOW_SIZE.to_be_bytes());
        init.extend_from_slice(&build_h2_frame(4, 0, 0, &settings));
        init.extend_from_slice(&build_h2_frame(
            8,
            0,
            0,
            &LOCAL_WINDOW_INCREMENT.to_be_bytes(),
        ));
        // HEADERS#1, DATA#1(empty dict), HEADERS#3, DATA#1(0x0201), DATA#3(INIT_HANDSHAKE)
        init.extend_from_slice(&build_h2_frame(1, 0x04, ROOT_CHANNEL, &[]));
        let empty_dict = XpcObject::Dictionary(Vec::new());
        let d1_init = build_xpc_wrapper(XPC_FLAG_ALWAYS_SET, 0, Some(&empty_dict));
        let d1_term = build_xpc_wrapper(0x0201, 0, None);
        let d3_init = build_xpc_wrapper(XPC_FLAG_ALWAYS_SET | XPC_FLAG_INIT_HANDSHAKE, 0, None);
        init.extend_from_slice(&build_h2_frame(0, 0, ROOT_CHANNEL, &d1_init));
        init.extend_from_slice(&build_h2_frame(1, 0x04, REPLY_CHANNEL, &[]));
        init.extend_from_slice(&build_h2_frame(0, 0, ROOT_CHANNEL, &d1_term));
        init.extend_from_slice(&build_h2_frame(0, 0, REPLY_CHANNEL, &d3_init));

        stream.write_all(&init).await?;
        stream.flush().await?;

        let mut client = Self {
            stream,
            next_msg_id: 1,
            next_outbound_stream_id: 5,
            peer_initial_window: DEFAULT_PEER_WINDOW_SIZE,
            outbound_conn_window: DEFAULT_PEER_WINDOW_SIZE,
            outbound_stream_windows: HashMap::new(),
            finished_file_streams: HashSet::new(),
            buffered_data_frames: VecDeque::new(),
            xpc_acc: Vec::new(),
        };
        // Charge handshake DATA frames against peer flow-control windows (matches remotexpc.py).
        client.consume_outbound(ROOT_CHANNEL, d1_init.len());
        client.consume_outbound(ROOT_CHANNEL, d1_term.len());
        client.consume_outbound(REPLY_CHANNEL, d3_init.len());

        // Read until peer sends its non-ACK SETTINGS frame, capturing any early WINDOW_UPDATEs.
        loop {
            let f = client.read_h2_frame().await?;
            if f.ftype == 4 && (f.flags & 0x01) == 0 {
                client.apply_flow_control_frame(&f);
                let ack = build_h2_frame(4, 0x01, 0, &[]);
                client.stream.write_all(&ack).await?;
                client.stream.flush().await?;
                break;
            }
            if !client.apply_flow_control_frame(&f) {
                if f.ftype == 6 && (f.flags & 0x01) == 0 && f.body.len() == 8 {
                    let pong = build_h2_frame(6, 0x01, 0, &f.body);
                    client.stream.write_all(&pong).await?;
                    client.stream.flush().await?;
                } else if f.ftype == 0 && !f.body.is_empty() {
                    client.buffered_data_frames.push_back(f);
                }
            }
        }

        Ok(client)
    }

    async fn read_h2_frame(&mut self) -> Result<H2Frame, IdeviceError> {
        let mut hdr = [0u8; 9];
        self.stream.read_exact(&mut hdr).await?;
        let len = ((hdr[0] as usize) << 16) | ((hdr[1] as usize) << 8) | (hdr[2] as usize);
        let ftype = hdr[3];
        let flags = hdr[4];
        let stream_id = u32::from_be_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) & 0x7FFF_FFFF;
        if len > 16 * 1024 * 1024 {
            return Err(IdeviceError::UnexpectedResponse(format!(
                "HTTP/2 frame too large: {len}"
            )));
        }
        let mut body = vec![0u8; len];
        if len > 0 {
            self.stream.read_exact(&mut body).await?;
        }
        Ok(H2Frame {
            ftype,
            flags,
            stream_id,
            body,
        })
    }

    fn outbound_budget(&self, stream_id: u32) -> usize {
        let stream_win = self
            .outbound_stream_windows
            .get(&stream_id)
            .copied()
            .unwrap_or(self.peer_initial_window);
        let avail = self.outbound_conn_window.min(stream_win);
        if avail <= 0 {
            0
        } else {
            (avail as usize).min(MAX_OUTBOUND_FRAME_SIZE)
        }
    }

    fn consume_outbound(&mut self, stream_id: u32, amount: usize) {
        let amt = amount as i64;
        self.outbound_conn_window -= amt;
        let entry = self
            .outbound_stream_windows
            .entry(stream_id)
            .or_insert(self.peer_initial_window);
        *entry -= amt;
    }

    fn apply_flow_control_frame(&mut self, f: &H2Frame) -> bool {
        if f.ftype == 8 && f.body.len() == 4 {
            let inc = (u32::from_be_bytes([f.body[0], f.body[1], f.body[2], f.body[3]])
                & 0x7FFF_FFFF) as i64;
            if f.stream_id == 0 {
                self.outbound_conn_window += inc;
            } else {
                let entry = self
                    .outbound_stream_windows
                    .entry(f.stream_id)
                    .or_insert(self.peer_initial_window);
                *entry += inc;
            }
            return true;
        }
        if f.ftype == 4 && (f.flags & 0x01) == 0 {
            for pair in f.body.chunks_exact(6) {
                let id = u16::from_be_bytes([pair[0], pair[1]]);
                let val = u32::from_be_bytes([pair[2], pair[3], pair[4], pair[5]]) as i64;
                if id == 4 {
                    let delta = val - self.peer_initial_window;
                    self.peer_initial_window = val;
                    for win in self.outbound_stream_windows.values_mut() {
                        *win += delta;
                    }
                }
            }
            return true;
        }
        false
    }

    async fn pump_one_frame(&mut self) -> Result<(), IdeviceError> {
        loop {
            let f = self.read_h2_frame().await?;
            if f.ftype == 7 {
                return Err(IdeviceError::UnexpectedResponse(
                    "RemoteXPC peer sent HTTP/2 GOAWAY".into(),
                ));
            }
            if f.ftype == 3 {
                if self.finished_file_streams.contains(&f.stream_id) {
                    continue;
                }
                return Err(IdeviceError::UnexpectedResponse(format!(
                    "RemoteXPC peer reset stream {}",
                    f.stream_id
                )));
            }
            if f.ftype == 6 && (f.flags & 0x01) == 0 && f.body.len() == 8 {
                let pong = build_h2_frame(6, 0x01, 0, &f.body);
                self.stream.write_all(&pong).await?;
                self.stream.flush().await?;
                continue;
            }
            if f.ftype == 4 && (f.flags & 0x01) == 0 {
                self.apply_flow_control_frame(&f);
                let ack = build_h2_frame(4, 0x01, 0, &[]);
                self.stream.write_all(&ack).await?;
                self.stream.flush().await?;
                return Ok(());
            }
            if self.apply_flow_control_frame(&f) {
                return Ok(());
            }
            if f.ftype == 0 && !f.body.is_empty() {
                self.buffered_data_frames.push_back(f);
                return Ok(());
            }
        }
    }

    async fn send_flow_controlled_with_progress(
        &mut self,
        stream_id: u32,
        data: &[u8],
        mut on_progress: impl FnMut(usize, usize),
    ) -> Result<(), IdeviceError> {
        let mut offset = 0usize;
        let mut last_reported = 0usize;
        let total = data.len();
        while offset < total {
            while self.outbound_budget(stream_id) == 0 {
                self.pump_one_frame().await?;
            }
            let budget = self.outbound_budget(stream_id);
            let end = (offset + budget).min(total);
            let chunk = &data[offset..end];
            let frame = build_h2_frame(0, 0, stream_id, chunk);
            self.consume_outbound(stream_id, chunk.len());
            self.stream.write_all(&frame).await?;
            offset = end;
            if offset == total || offset.saturating_sub(last_reported) >= 256 * 1024 {
                last_reported = offset;
                on_progress(offset, total);
            }
        }
        self.stream.flush().await?;
        Ok(())
    }

    async fn send_flow_controlled(&mut self, stream_id: u32, data: &[u8]) -> Result<(), IdeviceError> {
        self.send_flow_controlled_with_progress(stream_id, data, |_, _| {})
            .await
    }

    /// Sends one XPC dictionary request on `ROOT_CHANNEL` (stream 1).
    pub async fn send_request(
        &mut self,
        dict: &XpcObject,
        wanting_reply: bool,
    ) -> Result<(), IdeviceError> {
        let mut flags = XPC_FLAG_ALWAYS_SET;
        if dict.as_dict().map(|d| !d.is_empty()).unwrap_or(true) {
            flags |= XPC_FLAG_DATA_PRESENT;
        }
        if wanting_reply {
            flags |= XPC_FLAG_WANTING_REPLY;
        }
        let msg_id = self.next_msg_id;
        self.next_msg_id = (self.next_msg_id + 1) | 1;
        let wrapper = build_xpc_wrapper(flags, msg_id, Some(dict));
        self.send_flow_controlled(ROOT_CHANNEL, &wrapper).await
    }

    /// Pushes one announced `XpcObject::FileTransfer` payload on its own odd HTTP/2 stream
    /// (`5, 7, 9, 11, 13, ...`) while invoking `on_progress(sent_bytes, total_bytes)`.
    pub async fn send_file_transfer_with_progress(
        &mut self,
        transfer_id: u64,
        data: &[u8],
        mut on_progress: impl FnMut(usize, usize),
    ) -> Result<(), IdeviceError> {
        let stream_id = self.next_outbound_stream_id;
        self.next_outbound_stream_id += 2;

        let hdrs = build_h2_frame(1, 0x04, stream_id, &[]);
        self.stream.write_all(&hdrs).await?;

        let preamble =
            build_xpc_wrapper(XPC_FLAG_FILE_TX_STREAM_REQUEST | XPC_FLAG_ALWAYS_SET, transfer_id, None);
        self.send_flow_controlled(stream_id, &preamble).await?;
        if !data.is_empty() {
            self.send_flow_controlled_with_progress(stream_id, data, &mut on_progress)
                .await?;
        } else {
            on_progress(0, 0);
        }

        let end_frame = build_h2_frame(0, 0x01, stream_id, &[]);
        self.stream.write_all(&end_frame).await?;
        self.stream.flush().await?;
        self.finished_file_streams.insert(stream_id);
        Ok(())
    }

    /// Pushes one announced `XpcObject::FileTransfer` payload on its own odd HTTP/2 stream
    /// (`5, 7, 9, 11, 13, ...`), prefixed by the `FILE_TX_STREAM_REQUEST` preamble carrying `transfer_id`.
    pub async fn send_file_transfer(
        &mut self,
        transfer_id: u64,
        data: &[u8],
    ) -> Result<(), IdeviceError> {
        self.send_file_transfer_with_progress(transfer_id, data, |_, _| {})
            .await
    }

    /// Receives the next non-empty XPC dictionary reply from the remote service.
    pub async fn receive_response(&mut self) -> Result<XpcObject, IdeviceError> {
        loop {
            let f = if let Some(buffered) = self.buffered_data_frames.pop_front() {
                buffered
            } else {
                let raw = self.read_h2_frame().await?;
                if raw.ftype == 7 {
                    return Err(IdeviceError::UnexpectedResponse(
                        "RemoteXPC peer closed connection (GOAWAY)".into(),
                    ));
                }
                if raw.ftype == 3 {
                    if self.finished_file_streams.contains(&raw.stream_id) {
                        continue;
                    }
                    return Err(IdeviceError::UnexpectedResponse(format!(
                        "RemoteXPC peer reset stream {}",
                        raw.stream_id
                    )));
                }
                if raw.ftype == 6 && (raw.flags & 0x01) == 0 && raw.body.len() == 8 {
                    let pong = build_h2_frame(6, 0x01, 0, &raw.body);
                    self.stream.write_all(&pong).await?;
                    self.stream.flush().await?;
                    continue;
                }
                if raw.ftype == 4 && (raw.flags & 0x01) == 0 {
                    self.apply_flow_control_frame(&raw);
                    let ack = build_h2_frame(4, 0x01, 0, &[]);
                    self.stream.write_all(&ack).await?;
                    self.stream.flush().await?;
                    continue;
                }
                if self.apply_flow_control_frame(&raw) || raw.ftype != 0 {
                    continue;
                }
                raw
            };

            if f.body.is_empty() {
                continue;
            }
            // Skip FILE_TX_STREAM_RESPONSE preambles arriving on file-transfer streams.
            if self.finished_file_streams.contains(&f.stream_id) {
                continue;
            }
            self.xpc_acc.extend_from_slice(&f.body);
            while self.xpc_acc.len() >= 24 {
                let magic = u32::from_le_bytes([
                    self.xpc_acc[0],
                    self.xpc_acc[1],
                    self.xpc_acc[2],
                    self.xpc_acc[3],
                ]);
                if magic != XPC_WRAPPER_MAGIC {
                    return Err(IdeviceError::UnexpectedResponse(format!(
                        "invalid RemoteXPC wrapper magic 0x{magic:08x}"
                    )));
                }
                let size = u64::from_le_bytes([
                    self.xpc_acc[8],
                    self.xpc_acc[9],
                    self.xpc_acc[10],
                    self.xpc_acc[11],
                    self.xpc_acc[12],
                    self.xpc_acc[13],
                    self.xpc_acc[14],
                    self.xpc_acc[15],
                ]) as usize;
                if self.xpc_acc.len() < 24 + size {
                    break;
                }
                let frame_bytes = self.xpc_acc[..24 + size].to_vec();
                self.xpc_acc.drain(..24 + size);
                if size < 12 {
                    continue;
                }
                let payload_magic = u32::from_le_bytes([
                    frame_bytes[24],
                    frame_bytes[25],
                    frame_bytes[26],
                    frame_bytes[27],
                ]);
                if payload_magic != XPC_PAYLOAD_MAGIC {
                    continue;
                }
                let mut off = 32usize;
                if let Some(obj) = decode_xpc_object(&frame_bytes, &mut off) {
                    if let XpcObject::Dictionary(ref entries) = obj {
                        if !entries.is_empty() {
                            return Ok(obj);
                        }
                    }
                }
            }
        }
    }

    pub async fn send_receive(&mut self, dict: &XpcObject) -> Result<XpcObject, IdeviceError> {
        self.send_request(dict, true).await?;
        self.receive_response().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_xpc_object_with_file_transfer() {
        let req = XpcObject::Dictionary(vec![
            ("routine".into(), XpcObject::String("install".into())),
            (
                "argv".into(),
                XpcObject::Dictionary(vec![
                    ("client-version".into(), XpcObject::Uint64(3)),
                    ("image-type-index".into(), XpcObject::Int64(10)),
                    (
                        "image".into(),
                        XpcObject::FileTransfer {
                            transfer_id: 1,
                            size: 4096,
                        },
                    ),
                ]),
            ),
        ]);
        let wrapped = build_xpc_wrapper(
            XPC_FLAG_ALWAYS_SET | XPC_FLAG_DATA_PRESENT | XPC_FLAG_WANTING_REPLY,
            1,
            Some(&req),
        );
        let mut off = 32usize;
        let decoded = decode_xpc_object(&wrapped, &mut off).expect("decode XPC object");
        assert_eq!(decoded.dict_get("routine").and_then(XpcObject::as_str), Some("install"));
        let argv = decoded.dict_get("argv").unwrap();
        assert_eq!(argv.dict_get("client-version").and_then(XpcObject::as_u64), Some(3));
        assert_eq!(argv.dict_get("image-type-index").and_then(XpcObject::as_i64), Some(10));
        assert_eq!(
            argv.dict_get("image"),
            Some(&XpcObject::FileTransfer {
                transfer_id: 1,
                size: 4096
            })
        );
    }
}
