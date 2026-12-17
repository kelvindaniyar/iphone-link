//! Native Rust Apple CoreDevice Pasteboard RemoteXPC client (`com.apple.coredevice.pasteboardservice`)
//! with flow-controlled HTTP/2 framing, Darwin Notification (`com.apple.pasteboard.notify.changed`),
//! adaptive `changeCount` fallback, serialized deduplicated worker queue, and Zero-Clipboard-Leak logging.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, OnceLock};
use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};
use std::time::{Duration, Instant};

use idevice::provider::RsdProvider;
use idevice::remote_xpc::{RemoteXpcClient, XpcObject};
use idevice::services::notification_proxy::NotificationProxyClient;
use idevice::services::rsd::{RsdHandshake, RsdService};

use crate::physical_stream::{CdTunnelRouter, CdTunnelRsdProvider};

pub const SERVICE_PASTEBOARD: &str = "com.apple.coredevice.pasteboardservice";
pub const SERVICE_NOTIFICATION_PROXY_RSD: &str = "com.apple.mobile.notification_proxy.shim.remote";
pub const DARWIN_PASTEBOARD_CHANGED: &str = "com.apple.pasteboard.notify.changed";
pub const GENERAL_PASTEBOARD: &str = "general";

pub const MAX_PASTEBOARD_TEXT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_PASTEBOARD_IMAGE_BYTES: usize = 20 * 1024 * 1024;
pub const PASTEBOARD_RPC_TIMEOUT_MS: u64 = 3_000;
const PASTEBOARD_CONNECT_TIMEOUT_MS: u64 = 1_200;
const PASTEBOARD_CMD_V_TOTAL_BUDGET_MS: u64 = 2_300;
const PASTEBOARD_RETRY_RPC_TIMEOUT_MS: u64 = 2_000;
const ECHO_HOST_HASH_TTL_MS: u64 = 3_000;
const RX_CLIENT_ROTATE_BYTES: usize = 4 * 1024 * 1024;

pub const UTI_UTF8_PLAIN_TEXT: &str = "public.utf8-plain-text";
pub const UTI_URL: &str = "public.url";
pub const UTI_PLAIN_TEXT: &str = "public.plain-text";
pub const UTI_UTF16_EXTERNAL_PLAIN_TEXT: &str = "public.utf16-external-plain-text";
pub const UTI_UTF16_PLAIN_TEXT: &str = "public.utf16-plain-text";
pub const UTI_TEXT: &str = "public.text";
pub const UTI_FILE_URL: &str = "public.file-url";
pub const UTI_PNG: &str = "public.png";
pub const UTI_JPEG: &str = "public.jpeg";
pub const UTI_TIFF: &str = "public.tiff";
pub const UTI_GIF: &str = "com.compuserve.gif";
pub const UTI_WEB_ARCHIVE: &str = "com.apple.webarchive";

/// Image UTIs in strict native-decode priority order (skipping HEIC/WebP that GDI+ may reject).
pub const PREFERRED_IMAGE_UTIS: [&str; 4] = [UTI_PNG, UTI_JPEG, UTI_TIFF, UTI_GIF];
/// Text and URL UTIs in priority order when pulling from iOS Share Sheet / UIPasteboard.
pub const PREFERRED_TEXT_URL_UTIS: [&str; 6] = [
    UTI_UTF8_PLAIN_TEXT,
    UTI_URL,
    UTI_PLAIN_TEXT,
    UTI_UTF16_EXTERNAL_PLAIN_TEXT,
    UTI_UTF16_PLAIN_TEXT,
    UTI_TEXT,
];
pub const TEXT_UTIS: [&str; 3] = [UTI_UTF8_PLAIN_TEXT, UTI_PLAIN_TEXT, UTI_TEXT];

fn is_blocked_pull_uti(uti: &str) -> bool {
    uti == UTI_WEB_ARCHIVE || uti == UTI_FILE_URL
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PasteboardCapability {
    Idle = 0,
    Supported = 1,
    Unsupported = 2,
}

impl PasteboardCapability {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Supported,
            2 => Self::Unsupported,
            _ => Self::Idle,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteboardPullPolicy {
    PromiseSecondary,
    AllPromised,
    AllResolved,
}

impl PasteboardPullPolicy {
    fn wire_key(self) -> &'static str {
        match self {
            Self::PromiseSecondary => "promiseSecondary",
            Self::AllPromised => "allPromised",
            Self::AllResolved => "allResolved",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteboardPayload {
    Text(String),
    Image { uti: String, bytes: Vec<u8> },
}

impl PasteboardPayload {
    pub fn byte_len(&self) -> usize {
        match self {
            Self::Text(s) => s.len(),
            Self::Image { bytes, .. } => bytes.len(),
        }
    }

    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Text(_) => "text",
            Self::Image { uti, .. } => match uti.as_str() {
                UTI_PNG => "png",
                UTI_JPEG => "jpeg",
                UTI_TIFF => "tiff",
                UTI_GIF => "gif",
                _ => "image",
            },
        }
    }

    pub fn content_sha256(&self) -> [u8; 32] {
        match self {
            Self::Text(s) => crate::win_cng::sha256_chunks(&[b"TXT\0", s.as_bytes()]),
            Self::Image { bytes, .. } => crate::win_cng::sha256_chunks(&[b"IMG\0", bytes.as_slice()]),
        }
    }

    pub fn validate_size_cap(&self) -> Result<(), String> {
        match self {
            Self::Text(s) if s.len() > MAX_PASTEBOARD_TEXT_BYTES => Err(format!(
                "Clipboard text exceeds {} byte limit (got {} bytes)",
                MAX_PASTEBOARD_TEXT_BYTES,
                s.len()
            )),
            Self::Image { bytes, .. } if bytes.len() > MAX_PASTEBOARD_IMAGE_BYTES => Err(format!(
                "Clipboard image exceeds {} byte limit (got {} bytes)",
                MAX_PASTEBOARD_IMAGE_BYTES,
                bytes.len()
            )),
            _ => Ok(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteboardChangeId {
    pub nonce: Option<String>,
    pub change_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteboardSnapshot {
    pub change_id: Option<PasteboardChangeId>,
    pub payload: Option<PasteboardPayload>,
    pub advertised_utis: Vec<String>,
    pub promised_supported_utis: Vec<String>,
    pub skipped_uti_summary: Option<String>,
}

#[derive(Debug, Clone)]
pub enum PasteboardEvent {
    CapabilityChanged {
        capability: PasteboardCapability,
        transport_wifi: bool,
        reason: String,
    },
    Active,
    RemoteUpdated {
        payload: PasteboardPayload,
        change_count: u64,
        sha256: [u8; 32],
    },
    SyncError(String),
}

/// Returns true for transient RemoteXPC / HTTP/2 idle transport errors eligible for 1x silent reconnect.
pub fn is_transient_xpc_transport_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    const SUBSTRINGS: [&str; 15] = [
        "failed to fill whole buffer",
        "unexpectedeof",
        "unexpected eof",
        "connectionreset",
        "connection reset",
        "forcibly closed",
        "brokenpipe",
        "broken pipe",
        "connectionaborted",
        "connection aborted",
        "goaway",
        "rst_stream",
        "reset stream",
        "timedout",
        "timed out",
    ];
    if SUBSTRINGS.iter().any(|pat| lower.contains(pat)) || lower.contains("timeout") {
        return true;
    }
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == "eof")
}

/// Maps any raw pasteboard error string to a sanitized, non-PII diagnostic category for `diag_log`.
pub fn classify_pasteboard_error_category(err: &str) -> &'static str {
    let lower = err.to_ascii_lowercase();
    if lower.contains("timeout") || lower.contains("timed out") || lower.contains("timedout") {
        "timeout"
    } else if is_transient_xpc_transport_error(err)
        || lower.contains("disconnect")
        || lower.contains("closed")
    {
        "transport_eof"
    } else if lower.contains("unavailable")
        || lower.contains("unsupported")
        || lower.contains("absent")
        || lower.contains("not ready")
        || lower.contains("no active")
    {
        "unavailable"
    } else if lower.contains("limit") || lower.contains("exceeds") || lower.contains("cap") {
        "size_cap"
    } else {
        "rpc_error"
    }
}

/// Formats strictly privacy-safe metadata for logs (NEVER logs text or image bytes).
pub fn format_safe_payload_metadata(action: &str, payload: &PasteboardPayload) -> String {
    format!(
        "action={action} kind={} bytes={}",
        payload.kind_label(),
        payload.byte_len()
    )
}

pub fn build_pull_request(pasteboard_name: &str, policy: PasteboardPullPolicy) -> XpcObject {
    XpcObject::Dictionary(vec![
        ("command".into(), XpcObject::String("PULL".into())),
        (
            "pasteboardName".into(),
            XpcObject::String(pasteboard_name.into()),
        ),
        (
            "dataPolicy".into(),
            XpcObject::Dictionary(vec![(
                policy.wire_key().into(),
                XpcObject::Dictionary(Vec::new()),
            )]),
        ),
    ])
}

pub fn build_set_text_request(pasteboard_name: &str, text: &str) -> Result<XpcObject, String> {
    if text.len() > MAX_PASTEBOARD_TEXT_BYTES {
        return Err(format!(
            "Clipboard text exceeds {} byte limit",
            MAX_PASTEBOARD_TEXT_BYTES
        ));
    }
    let raw = text.as_bytes().to_vec();
    let types = TEXT_UTIS
        .iter()
        .map(|u| XpcObject::String((*u).into()))
        .collect();
    let data_entries = TEXT_UTIS
        .iter()
        .map(|u| {
            (
                (*u).into(),
                XpcObject::Dictionary(vec![("data".into(), XpcObject::Data(raw.clone()))]),
            )
        })
        .collect();
    let item = XpcObject::Dictionary(vec![
        ("types".into(), XpcObject::Array(types)),
        ("data".into(), XpcObject::Dictionary(data_entries)),
    ]);
    Ok(XpcObject::Dictionary(vec![
        ("command".into(), XpcObject::String("SET".into())),
        (
            "pasteboardName".into(),
            XpcObject::String(pasteboard_name.into()),
        ),
        ("items".into(), XpcObject::Array(vec![item])),
        ("sourceMetadata".into(), XpcObject::Null),
    ]))
}

pub fn build_set_image_request(
    pasteboard_name: &str,
    uti: &str,
    image_bytes: &[u8],
) -> Result<XpcObject, String> {
    if image_bytes.len() > MAX_PASTEBOARD_IMAGE_BYTES {
        return Err(format!(
            "Clipboard image exceeds {} byte limit",
            MAX_PASTEBOARD_IMAGE_BYTES
        ));
    }
    if image_bytes.is_empty() {
        return Err("Clipboard image buffer is empty".into());
    }
    let item = XpcObject::Dictionary(vec![
        (
            "types".into(),
            XpcObject::Array(vec![XpcObject::String(uti.into())]),
        ),
        (
            "data".into(),
            XpcObject::Dictionary(vec![(
                uti.into(),
                XpcObject::Dictionary(vec![("data".into(), XpcObject::Data(image_bytes.to_vec()))]),
            )]),
        ),
    ]);
    Ok(XpcObject::Dictionary(vec![
        ("command".into(), XpcObject::String("SET".into())),
        (
            "pasteboardName".into(),
            XpcObject::String(pasteboard_name.into()),
        ),
        ("items".into(), XpcObject::Array(vec![item])),
        ("sourceMetadata".into(), XpcObject::Null),
    ]))
}

pub fn build_set_request(
    pasteboard_name: &str,
    payload: &PasteboardPayload,
) -> Result<XpcObject, String> {
    match payload {
        PasteboardPayload::Text(t) => build_set_text_request(pasteboard_name, t),
        PasteboardPayload::Image { uti, bytes } => {
            build_set_image_request(pasteboard_name, uti, bytes)
        }
    }
}

fn xpc_as_u64_lossless(val: &XpcObject) -> Option<u64> {
    match val {
        XpcObject::Uint64(u) => Some(*u),
        XpcObject::Int64(i) if *i >= 0 => Some(*i as u64),
        _ => None,
    }
}

fn xpc_nonce_to_string(val: &XpcObject) -> Option<String> {
    match val {
        XpcObject::String(s) if !s.is_empty() => Some(s.clone()),
        XpcObject::Uuid(bytes) => Some(bytes_to_hex(bytes)),
        XpcObject::Data(bytes) if !bytes.is_empty() => Some(bytes_to_hex(bytes)),
        XpcObject::Uint64(u) => Some(format!("{u}")),
        XpcObject::Int64(i) => Some(format!("{i}")),
        _ => None,
    }
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn clean_text_preserving_valid(raw: &str) -> Option<String> {
    if raw.len() > MAX_PASTEBOARD_TEXT_BYTES {
        return None;
    }
    let cleaned = raw.replace(['\0', '\u{FFFC}'], "");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_PASTEBOARD_TEXT_BYTES {
        return None;
    }
    if trimmed.to_ascii_lowercase().starts_with("file://") {
        return None;
    }
    Some(cleaned)
}

fn sanitize_url_candidate(raw: &str) -> Option<String> {
    let cleaned = raw.replace(['\0', '\u{FFFC}'], "");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_PASTEBOARD_TEXT_BYTES {
        return None;
    }
    if trimmed.to_ascii_lowercase().starts_with("file://") {
        return None;
    }
    Some(trimmed.to_string())
}

fn trim_trailing_nul_bytes(bytes: &[u8]) -> &[u8] {
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == 0 {
        end -= 1;
    }
    &bytes[..end]
}

fn trim_leading_ws_and_utf8_bom(bytes: &[u8]) -> &[u8] {
    let s = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let mut idx = 0usize;
    while idx < s.len() && s[idx].is_ascii_whitespace() {
        idx += 1;
    }
    &s[idx..]
}

fn join_url_with_base(rel: &str, base: &str) -> Option<String> {
    let rel_clean = rel.replace(['\0', '\u{FFFC}'], "");
    let rel_t = rel_clean.trim();
    let base_clean = base.replace(['\0', '\u{FFFC}'], "");
    let base_t = base_clean.trim();

    if rel_t.is_empty() {
        return sanitize_url_candidate(base_t);
    }
    if rel_t.contains("://") {
        return sanitize_url_candidate(rel_t);
    }
    if base_t.is_empty() {
        return sanitize_url_candidate(rel_t);
    }
    if base_t.to_ascii_lowercase().starts_with("file://") {
        return None;
    }

    let joined = if rel_t.starts_with('/') {
        let origin = if let Some(scheme_pos) = base_t.find("://") {
            let after_scheme = scheme_pos + 3;
            match base_t[after_scheme..].find('/') {
                Some(slash_pos) => &base_t[..after_scheme + slash_pos],
                None => base_t,
            }
        } else {
            base_t.trim_end_matches('/')
        };
        format!("{origin}{rel_t}")
    } else if rel_t.starts_with('?') || rel_t.starts_with('#') {
        format!("{base_t}{rel_t}")
    } else {
        format!(
            "{}/{}",
            base_t.trim_end_matches('/'),
            rel_t.trim_start_matches('/')
        )
    };
    sanitize_url_candidate(&joined)
}

/// Decodes UTF-16LE/UTF-16BE clipboard text bytes (with optional BOM) and strips `\0` and `\u{FFFC}`.
pub fn decode_utf16_text_payload(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() > MAX_PASTEBOARD_TEXT_BYTES.saturating_mul(2) {
        return None;
    }
    let (is_be, slice) = if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        (false, rest)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        (true, rest)
    } else {
        if bytes.len() < 2 || bytes.len() % 2 != 0 {
            return None;
        }
        let sample = &bytes[..bytes.len().min(256)];
        let mut even_zeros = 0usize;
        let mut odd_zeros = 0usize;
        for (idx, &b) in sample.iter().enumerate() {
            if b == 0 {
                if idx % 2 == 0 {
                    even_zeros += 1;
                } else {
                    odd_zeros += 1;
                }
            }
        }
        (even_zeros > odd_zeros, bytes)
    };
    if slice.len() < 2 || slice.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = slice
        .chunks_exact(2)
        .map(|c| {
            if is_be {
                u16::from_be_bytes([c[0], c[1]])
            } else {
                u16::from_le_bytes([c[0], c[1]])
            }
        })
        .collect();
    let decoded = String::from_utf16_lossy(&units);
    clean_text_preserving_valid(&decoded)
}

fn keyed_archiver_uid_index(val: &plist::Value) -> Option<usize> {
    if let Some(u) = val.as_unsigned_integer() {
        return Some(u as usize);
    }
    val.as_dictionary()
        .and_then(|d| d.get("CF$UID"))
        .and_then(plist::Value::as_unsigned_integer)
        .map(|u| u as usize)
}

fn resolve_keyed_archiver_str(
    objects: &[plist::Value],
    val: &plist::Value,
    depth: u8,
) -> Option<String> {
    if depth > 4 {
        return None;
    }
    if let Some(s) = val.as_string() {
        return if s == "$null" {
            None
        } else {
            Some(s.to_string())
        };
    }
    let idx = keyed_archiver_uid_index(val)?;
    let target = objects.get(idx)?;
    if let Some(s) = target.as_string() {
        return if s == "$null" {
            None
        } else {
            Some(s.to_string())
        };
    }
    if let Some(dict) = target.as_dictionary() {
        if let Some(rel_v) = dict.get("NS.relative") {
            let rel_s = resolve_keyed_archiver_str(objects, rel_v, depth + 1)?;
            if let Some(base_v) = dict.get("NS.base") {
                if let Some(base_s) = resolve_keyed_archiver_str(objects, base_v, depth + 1) {
                    return join_url_with_base(&rel_s, &base_s);
                }
            }
            return sanitize_url_candidate(&rel_s);
        }
        if let Some(ns_s) = dict.get("NS.string") {
            return resolve_keyed_archiver_str(objects, ns_s, depth + 1);
        }
    }
    None
}

fn extract_url_from_keyed_dict(
    objects: &[plist::Value],
    dict: &plist::Dictionary,
) -> Option<String> {
    if let Some(rel_v) = dict.get("NS.relative") {
        let rel_s = resolve_keyed_archiver_str(objects, rel_v, 0)?;
        if let Some(base_v) = dict.get("NS.base") {
            if let Some(base_s) = resolve_keyed_archiver_str(objects, base_v, 0) {
                if let Some(joined) = join_url_with_base(&rel_s, &base_s) {
                    return Some(joined);
                }
            }
        }
        if let Some(clean) = sanitize_url_candidate(&rel_s) {
            return Some(clean);
        }
    }
    if let Some(ns_s) = dict.get("NS.string") {
        if let Some(s) = resolve_keyed_archiver_str(objects, ns_s, 0) {
            if let Some(clean) = sanitize_url_candidate(&s) {
                return Some(clean);
            }
        }
    }
    None
}

fn extract_url_from_plist_value(val: &plist::Value) -> Option<String> {
    match val {
        plist::Value::String(s) => sanitize_url_candidate(s),
        plist::Value::Array(arr) => {
            if let Some(s0) = arr.first().and_then(plist::Value::as_string) {
                let s0_clean = s0.replace(['\0', '\u{FFFC}'], "");
                let s0_t = s0_clean.trim();
                if !s0_t.is_empty() {
                    if s0_t.contains("://") {
                        return sanitize_url_candidate(s0_t);
                    }
                    if let Some(s1) = arr.get(1).and_then(plist::Value::as_string) {
                        if let Some(joined) = join_url_with_base(s0_t, s1) {
                            return Some(joined);
                        }
                    }
                    if let Some(clean) = sanitize_url_candidate(s0_t) {
                        return Some(clean);
                    }
                }
            }
            for item in arr {
                if let Some(s) = item.as_string().and_then(sanitize_url_candidate) {
                    return Some(s);
                }
            }
            None
        }
        plist::Value::Dictionary(dict) => {
            if let Some(objects) = dict.get("$objects").and_then(plist::Value::as_array) {
                if let Some(root_idx) = dict
                    .get("$top")
                    .and_then(plist::Value::as_dictionary)
                    .and_then(|top| top.get("root"))
                    .and_then(keyed_archiver_uid_index)
                {
                    if let Some(root_dict) = objects.get(root_idx).and_then(plist::Value::as_dictionary)
                    {
                        if let Some(found) = extract_url_from_keyed_dict(objects, root_dict) {
                            return Some(found);
                        }
                    }
                }
                for obj in objects {
                    if let Some(sub) = obj.as_dictionary() {
                        if let Some(found) = extract_url_from_keyed_dict(objects, sub) {
                            return Some(found);
                        }
                    }
                }
                for obj in objects {
                    if let Some(s) = obj.as_string() {
                        let lower = s.trim().to_ascii_lowercase();
                        if lower.starts_with("http://") || lower.starts_with("https://") {
                            if let Some(clean) = sanitize_url_candidate(s) {
                                return Some(clean);
                            }
                        }
                    }
                }
            }
            if let Some(found) = extract_url_from_keyed_dict(&[], dict) {
                return Some(found);
            }
            for key in ["url", "URL"] {
                if let Some(s) = dict.get(key).and_then(plist::Value::as_string) {
                    if let Some(clean) = sanitize_url_candidate(s) {
                        return Some(clean);
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// Decodes iOS `public.url` payloads across raw UTF-8/UTF-16 strings, `bplist00`, NSKeyedArchiver, and XML plists.
pub fn decode_ios_url_payload(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() > MAX_PASTEBOARD_TEXT_BYTES.saturating_mul(2) {
        return None;
    }
    if bytes.starts_with(b"bplist00") {
        let parsed = plist::from_bytes(bytes)
            .or_else(|_| plist::from_bytes(trim_trailing_nul_bytes(bytes)))
            .ok()?;
        return extract_url_from_plist_value(&parsed);
    }
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return decode_utf16_text_payload(bytes).and_then(|s| sanitize_url_candidate(&s));
    }
    let nul_trimmed = trim_trailing_nul_bytes(bytes);
    if nul_trimmed.is_empty() {
        return None;
    }
    let ws_trimmed = trim_leading_ws_and_utf8_bom(nul_trimmed);
    if ws_trimmed.starts_with(b"<?xml") || ws_trimmed.starts_with(b"<plist") {
        let parsed = plist::from_bytes(nul_trimmed).ok()?;
        return extract_url_from_plist_value(&parsed);
    }
    std::str::from_utf8(nul_trimmed)
        .ok()
        .and_then(sanitize_url_candidate)
}

fn decode_text_or_url_bytes(uti: &str, bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    match uti {
        UTI_URL => decode_ios_url_payload(bytes),
        UTI_UTF8_PLAIN_TEXT => {
            if bytes.len() > MAX_PASTEBOARD_TEXT_BYTES {
                return None;
            }
            std::str::from_utf8(bytes)
                .ok()
                .and_then(clean_text_preserving_valid)
        }
        UTI_UTF16_EXTERNAL_PLAIN_TEXT | UTI_UTF16_PLAIN_TEXT => decode_utf16_text_payload(bytes),
        UTI_PLAIN_TEXT | UTI_TEXT => {
            if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
                return decode_utf16_text_payload(bytes);
            }
            if bytes.len() <= MAX_PASTEBOARD_TEXT_BYTES {
                if let Ok(utf8) = std::str::from_utf8(bytes) {
                    if let Some(cleaned) = clean_text_preserving_valid(utf8) {
                        return Some(cleaned);
                    }
                }
            }
            if std::str::from_utf8(bytes).is_err() {
                return decode_utf16_text_payload(bytes);
            }
            None
        }
        _ => None,
    }
}

enum RawRepInline<'a> {
    Bytes(&'a [u8]),
    Str(&'a str),
}

struct ParsedRepCandidate<'a> {
    uti: String,
    inline: Option<RawRepInline<'a>>,
    is_promised: bool,
    raw_len: usize,
}

fn entry_has_promise_marker(entry: &XpcObject) -> bool {
    if entry.dict_get("promise").is_some() || entry.dict_get("promiseId").is_some() {
        return true;
    }
    for key in ["promised", "isPromised", "hasPromise"] {
        if let Some(v) = entry.dict_get(key) {
            match v {
                XpcObject::Bool(true) => return true,
                XpcObject::Uint64(u) if *u != 0 => return true,
                XpcObject::Int64(i) if *i != 0 => return true,
                _ => {}
            }
        }
    }
    false
}

fn extract_inline_value<'a>(entry: &'a XpcObject) -> (Option<RawRepInline<'a>>, usize) {
    let inner = entry.dict_get("data").unwrap_or(entry);
    match inner {
        XpcObject::Data(bytes) if !bytes.is_empty() => {
            (Some(RawRepInline::Bytes(bytes.as_slice())), bytes.len())
        }
        XpcObject::String(s) if !s.is_empty() => {
            (Some(RawRepInline::Str(s.as_str())), s.len())
        }
        _ => (None, 0),
    }
}

fn sanitize_uti_name_for_log(uti: &str) -> String {
    let mut out = String::with_capacity(uti.len().min(64));
    for ch in uti.chars().take(64) {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "unknown".to_string()
    } else {
        out
    }
}

fn push_unique_uti(vec: &mut Vec<String>, uti: &str) {
    if !uti.is_empty() && !vec.iter().any(|existing| existing == uti) {
        vec.push(uti.to_string());
    }
}

fn decode_candidate_text_or_url<'a>(cand: &ParsedRepCandidate<'a>) -> Option<String> {
    match cand.inline {
        Some(RawRepInline::Bytes(bytes)) => decode_text_or_url_bytes(&cand.uti, bytes),
        Some(RawRepInline::Str(s)) => {
            if cand.uti == UTI_URL {
                decode_ios_url_payload(s.as_bytes())
            } else {
                clean_text_preserving_valid(s)
            }
        }
        None => None,
    }
}

pub fn parse_pasteboard_reply(reply: &XpcObject) -> Result<PasteboardSnapshot, String> {
    if let Some(err_obj) = reply.dict_get("CoreDevice.error") {
        let code = err_obj
            .dict_get("code")
            .and_then(xpc_as_u64_lossless)
            .unwrap_or(0);
        return Err(format!("pasteboardservice error code={code}"));
    }

    let snapshot = reply.dict_get("pasteboard").unwrap_or(reply);
    let change_id = snapshot.dict_get("metadata").and_then(|meta| {
        let change_count = meta.dict_get("changeCount").and_then(xpc_as_u64_lossless)?;
        let nonce = meta.dict_get("nonce").and_then(xpc_nonce_to_string);
        Some(PasteboardChangeId {
            nonce,
            change_count,
        })
    });

    let mut advertised_utis = Vec::new();
    let mut candidates: Vec<ParsedRepCandidate<'_>> = Vec::new();
    let mut item_summaries: Vec<String> = Vec::new();

    if let Some(XpcObject::Array(items)) = snapshot.dict_get("items") {
        for (item_idx, item) in items.iter().enumerate() {
            let mut item_recorded_utis: Vec<String> = Vec::new();
            let mut item_rep_logs: Vec<String> = Vec::new();

            if let Some(XpcObject::Array(types)) = item.dict_get("types") {
                for t in types {
                    if let Some(ts) = t.as_str() {
                        push_unique_uti(&mut advertised_utis, ts);
                    }
                }
            }

            if let Some(XpcObject::Dictionary(data_entries)) = item.dict_get("data") {
                for (uti, entry) in data_entries {
                    push_unique_uti(&mut advertised_utis, uti);
                    push_unique_uti(&mut item_recorded_utis, uti);
                    let (inline, raw_len) = extract_inline_value(entry);
                    let is_promised = inline.is_none() || entry_has_promise_marker(entry);
                    if item_rep_logs.len() < 8 {
                        item_rep_logs.push(format!(
                            "{}({raw_len}B)",
                            sanitize_uti_name_for_log(uti)
                        ));
                    }
                    candidates.push(ParsedRepCandidate {
                        uti: uti.clone(),
                        inline,
                        is_promised,
                        raw_len,
                    });
                }
            }

            if let Some(XpcObject::Array(reps)) = item.dict_get("representations") {
                for rep in reps {
                    let uti_opt = ["typeIdentifier", "type", "uti"]
                        .iter()
                        .find_map(|k| rep.dict_get(k).and_then(XpcObject::as_str));
                    let Some(uti) = uti_opt else {
                        continue;
                    };
                    push_unique_uti(&mut advertised_utis, uti);
                    push_unique_uti(&mut item_recorded_utis, uti);
                    let (inline, raw_len) = extract_inline_value(rep);
                    let is_promised = inline.is_none() || entry_has_promise_marker(rep);
                    if item_rep_logs.len() < 8 {
                        item_rep_logs.push(format!(
                            "{}({raw_len}B)",
                            sanitize_uti_name_for_log(uti)
                        ));
                    }
                    candidates.push(ParsedRepCandidate {
                        uti: uti.to_string(),
                        inline,
                        is_promised,
                        raw_len,
                    });
                }
            }

            if let Some(XpcObject::Array(types)) = item.dict_get("types") {
                for t in types {
                    let Some(uti) = t.as_str() else {
                        continue;
                    };
                    if item_recorded_utis.iter().any(|existing| existing == uti) {
                        continue;
                    }
                    push_unique_uti(&mut item_recorded_utis, uti);
                    if item_rep_logs.len() < 8 {
                        item_rep_logs.push(format!("{}(0B)", sanitize_uti_name_for_log(uti)));
                    }
                    candidates.push(ParsedRepCandidate {
                        uti: uti.to_string(),
                        inline: None,
                        is_promised: true,
                        raw_len: 0,
                    });
                }
            }

            if !item_rep_logs.is_empty() && item_summaries.len() < 6 {
                item_summaries.push(format!("item{item_idx}: {}", item_rep_logs.join(", ")));
            }
        }
    }

    let mut promised_supported_utis = Vec::new();
    let mut chosen_payload: Option<PasteboardPayload> = None;

    // Group 1: Image UTIs in strict native priority across all items and representations.
    'img_search: for &target_uti in &PREFERRED_IMAGE_UTIS {
        for cand in candidates.iter().filter(|c| c.uti == target_uti) {
            if let Some(RawRepInline::Bytes(raw)) = cand.inline {
                if !raw.is_empty() && raw.len() <= MAX_PASTEBOARD_IMAGE_BYTES {
                    chosen_payload = Some(PasteboardPayload::Image {
                        uti: target_uti.to_string(),
                        bytes: raw.to_vec(),
                    });
                    break 'img_search;
                }
            }
            if cand.is_promised && cand.raw_len == 0 {
                push_unique_uti(&mut promised_supported_utis, target_uti);
            }
        }
    }

    // Group 2: Text & URL UTIs with fallthrough when a candidate decodes empty/invalid/file://.
    if chosen_payload.is_none() {
        'txt_search: for &target_uti in &PREFERRED_TEXT_URL_UTIS {
            if is_blocked_pull_uti(target_uti) {
                continue;
            }
            for cand in candidates.iter().filter(|c| c.uti == target_uti) {
                if is_blocked_pull_uti(&cand.uti) {
                    continue;
                }
                if let Some(valid_txt) = decode_candidate_text_or_url(cand) {
                    chosen_payload = Some(PasteboardPayload::Text(valid_txt));
                    break 'txt_search;
                }
                if cand.is_promised && cand.inline.is_none() {
                    push_unique_uti(&mut promised_supported_utis, target_uti);
                }
            }
        }
    }

    let skipped_uti_summary = if chosen_payload.is_none() && !item_summaries.is_empty() {
        Some(item_summaries.join("; "))
    } else {
        None
    };

    Ok(PasteboardSnapshot {
        change_id,
        payload: chosen_payload,
        advertised_utis,
        promised_supported_utis,
        skipped_uti_summary,
    })
}

async fn pull_over_client_with_timeout(
    client: &mut RemoteXpcClient,
    policy: PasteboardPullPolicy,
    timeout: Duration,
) -> Result<PasteboardSnapshot, String> {
    let req = build_pull_request(GENERAL_PASTEBOARD, policy);
    let reply = tokio::time::timeout(timeout, client.send_receive(&req))
        .await
        .map_err(|_| format!("pasteboard PULL timeout after {}ms", timeout.as_millis()))?
        .map_err(|e| format!("pasteboard PULL RPC failed: {e}"))?;
    parse_pasteboard_reply(&reply)
}

async fn set_over_client_with_timeout(
    client: &mut RemoteXpcClient,
    payload: &PasteboardPayload,
    timeout: Duration,
) -> Result<Option<PasteboardChangeId>, String> {
    payload.validate_size_cap()?;
    let req = build_set_request(GENERAL_PASTEBOARD, payload)?;
    let reply = tokio::time::timeout(timeout, client.send_receive(&req))
        .await
        .map_err(|_| format!("pasteboard SET timeout after {}ms", timeout.as_millis()))?
        .map_err(|e| format!("pasteboard SET RPC failed: {e}"))?;
    let snap = parse_pasteboard_reply(&reply)?;
    Ok(snap.change_id)
}

pub async fn pull_over_client(
    client: &mut RemoteXpcClient,
    policy: PasteboardPullPolicy,
) -> Result<PasteboardSnapshot, String> {
    pull_over_client_with_timeout(
        client,
        policy,
        Duration::from_millis(PASTEBOARD_RPC_TIMEOUT_MS),
    )
    .await
}

pub async fn set_over_client(
    client: &mut RemoteXpcClient,
    payload: &PasteboardPayload,
) -> Result<Option<PasteboardChangeId>, String> {
    set_over_client_with_timeout(
        client,
        payload,
        Duration::from_millis(PASTEBOARD_RPC_TIMEOUT_MS),
    )
    .await
}

struct PushDedupeInner {
    in_flight_sha256: Option<[u8; 32]>,
    last_pushed_sha256: Option<[u8; 32]>,
    last_pushed_change_count: u64,
    last_push_ok: bool,
    last_push_err: Option<String>,
    last_known_ios_change_count: u64,
    own_change_counts: VecDeque<u64>,
    recent_host_hashes: VecDeque<([u8; 32], Instant)>,
    notify_seq: u64,
}

impl PushDedupeInner {
    fn new() -> Self {
        Self {
            in_flight_sha256: None,
            last_pushed_sha256: None,
            last_pushed_change_count: 0,
            last_push_ok: false,
            last_push_err: None,
            last_known_ios_change_count: 0,
            own_change_counts: VecDeque::with_capacity(16),
            recent_host_hashes: VecDeque::with_capacity(16),
            notify_seq: 0,
        }
    }

    fn record_host_hash(&mut self, sha256: [u8; 32], now: Instant) {
        while self.recent_host_hashes.len() >= 16 {
            self.recent_host_hashes.pop_front();
        }
        self.recent_host_hashes.push_back((sha256, now));
    }

    fn prune_and_contains_host_hash(&mut self, sha256: &[u8; 32], now: Instant) -> bool {
        let ttl = Duration::from_millis(ECHO_HOST_HASH_TTL_MS);
        while let Some((_, at)) = self.recent_host_hashes.front() {
            if now.saturating_duration_since(*at) > ttl {
                self.recent_host_hashes.pop_front();
            } else {
                break;
            }
        }
        self.recent_host_hashes
            .iter()
            .any(|(h, at)| h == sha256 && now.saturating_duration_since(*at) <= ttl)
    }

    fn record_own_change_count(&mut self, cc: u64) {
        if cc == 0 {
            return;
        }
        if !self.own_change_counts.contains(&cc) {
            if self.own_change_counts.len() >= 16 {
                self.own_change_counts.pop_front();
            }
            self.own_change_counts.push_back(cc);
        }
        self.last_pushed_change_count = cc;
        self.last_known_ios_change_count = cc;
    }
}

pub enum PasteboardCmd {
    Push {
        payload: PasteboardPayload,
        sha256: [u8; 32],
        reply_tx: Option<mpsc::SyncSender<Result<u64, String>>>,
    },
    PullNow {
        force_emit: bool,
        min_after_change_count: Option<u64>,
        is_background_poll: bool,
        reply_tx: Option<mpsc::SyncSender<Result<PasteboardSnapshot, String>>>,
    },
    ProbeChangeCount {
        is_background_poll: bool,
        reply_tx: mpsc::SyncSender<Result<u64, String>>,
    },
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PasteboardWorkerHealth {
    consecutive_poll_failures: u8,
    reported_degraded: bool,
}

impl PasteboardWorkerHealth {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn consecutive_poll_failures(&self) -> u8 {
        self.consecutive_poll_failures
    }

    pub fn is_degraded(&self) -> bool {
        self.reported_degraded
    }

    /// Resets failure streak on any successful operation. Returns `true` when recovering from degraded state.
    pub fn on_success(&mut self) -> bool {
        self.consecutive_poll_failures = 0;
        if self.reported_degraded {
            self.reported_degraded = false;
            true
        } else {
            false
        }
    }

    /// Suppresses the first transient background poll failure so 1 idle tick glitch never flashes yellow.
    pub fn on_background_poll_failure(&mut self) -> bool {
        self.consecutive_poll_failures = self.consecutive_poll_failures.saturating_add(1);
        if self.consecutive_poll_failures >= 2 {
            self.reported_degraded = true;
            true
        } else {
            false
        }
    }

    pub fn on_explicit_failure(&mut self) -> bool {
        self.reported_degraded = true;
        true
    }
}

struct SessionRuntimeSlot {
    session_gen: u64,
    cmd_tx: Option<mpsc::SyncSender<PasteboardCmd>>,
}

struct PasteboardGlobalHub {
    sync_enabled: AtomicBool,
    capability: AtomicU8,
    dedupe: Mutex<PushDedupeInner>,
    dedupe_cv: Condvar,
    session: Mutex<Option<SessionRuntimeSlot>>,
    events: Mutex<VecDeque<PasteboardEvent>>,
}

impl PasteboardGlobalHub {
    fn new() -> Self {
        Self {
            sync_enabled: AtomicBool::new(true),
            capability: AtomicU8::new(PasteboardCapability::Idle as u8),
            dedupe: Mutex::new(PushDedupeInner::new()),
            dedupe_cv: Condvar::new(),
            session: Mutex::new(None),
            events: Mutex::new(VecDeque::with_capacity(32)),
        }
    }

    fn push_event(&self, ev: PasteboardEvent) {
        if let Ok(mut q) = self.events.lock() {
            if q.len() >= 64 {
                q.pop_front();
            }
            q.push_back(ev);
        }
    }
}

fn hub() -> &'static PasteboardGlobalHub {
    static HUB: OnceLock<PasteboardGlobalHub> = OnceLock::new();
    HUB.get_or_init(PasteboardGlobalHub::new)
}

pub fn set_clipboard_sync_enabled(enabled: bool) {
    hub().sync_enabled.store(enabled, Ordering::SeqCst);
}

pub fn is_clipboard_sync_enabled() -> bool {
    hub().sync_enabled.load(Ordering::SeqCst)
}

pub fn current_capability() -> PasteboardCapability {
    PasteboardCapability::from_u8(hub().capability.load(Ordering::SeqCst))
}

pub fn poll_events() -> Vec<PasteboardEvent> {
    let mut out = Vec::new();
    if let Ok(mut q) = hub().events.lock() {
        while let Some(ev) = q.pop_front() {
            out.push(ev);
        }
    }
    out
}

pub fn record_remote_change_from_ui_probe(change_count: u64) {
    if let Ok(mut d) = hub().dedupe.lock() {
        if change_count > 0 {
            d.last_known_ios_change_count = change_count;
        }
    }
}

fn set_capability_internal(cap: PasteboardCapability, transport_wifi: bool, reason: &str) {
    let prev = PasteboardCapability::from_u8(hub().capability.swap(cap as u8, Ordering::SeqCst));
    if prev != cap || !reason.is_empty() {
        hub().push_event(PasteboardEvent::CapabilityChanged {
            capability: cap,
            transport_wifi,
            reason: reason.to_string(),
        });
    }
}

fn send_cmd_to_active_session(cmd: PasteboardCmd) -> Result<(), String> {
    let tx_opt = hub()
        .session
        .lock()
        .ok()
        .and_then(|g| g.as_ref().and_then(|s| s.cmd_tx.clone()));
    let Some(tx) = tx_opt else {
        return Err("No active CoreDevice pasteboard worker".into());
    };
    tx.try_send(cmd)
        .map_err(|e| format!("pasteboard command queue busy: {e}"))
}

/// Enqueues a background `SET` push from Windows `WM_CLIPBOARDUPDATE`, deduplicating both
/// identical in-flight pushes and already-pushed SHA-256 digests (Pengetatan #2).
pub fn enqueue_auto_push(payload: PasteboardPayload, sha256: [u8; 32]) -> bool {
    if current_capability() != PasteboardCapability::Supported || !is_clipboard_sync_enabled() {
        return false;
    }
    if let Err(err) = payload.validate_size_cap() {
        hub().push_event(PasteboardEvent::SyncError(err));
        return false;
    }
    {
        let Ok(mut d) = hub().dedupe.lock() else {
            return false;
        };
        if d.in_flight_sha256 == Some(sha256) || d.last_pushed_sha256 == Some(sha256) {
            return false;
        }
        d.in_flight_sha256 = Some(sha256);
        d.record_host_hash(sha256, Instant::now());
    }
    if send_cmd_to_active_session(PasteboardCmd::Push {
        payload,
        sha256,
        reply_tx: None,
    })
    .is_err()
    {
        if let Ok(mut d) = hub().dedupe.lock() {
            if d.in_flight_sha256 == Some(sha256) {
                d.in_flight_sha256 = None;
                hub().dedupe_cv.notify_all();
            }
        }
        return false;
    }
    true
}

/// Waits for any identical `WM_CLIPBOARDUPDATE` push already in flight, or pushes `payload` once
/// synchronously via the serialized worker before firing HID `Cmd+V` (Pengetatan #2).
pub fn ensure_pushed_before_cmd_v(
    payload: PasteboardPayload,
    sha256: [u8; 32],
    timeout_ms: u64,
) -> Result<u64, String> {
    if current_capability() != PasteboardCapability::Supported {
        return Err("pasteboardservice unsupported on active session".into());
    }
    payload.validate_size_cap()?;

    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(100));
    {
        let Ok(mut d) = hub().dedupe.lock() else {
            return Err("pasteboard lock poisoned".into());
        };
        if d.last_pushed_sha256 == Some(sha256) && d.in_flight_sha256.is_none() && d.last_push_ok {
            return Ok(d.last_pushed_change_count);
        }
        if d.in_flight_sha256 == Some(sha256) {
            loop {
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    return Err("Timed out waiting for in-flight clipboard sync".into());
                }
                let Ok((next_guard, _)) = hub().dedupe_cv.wait_timeout(d, rem) else {
                    return Err("pasteboard condvar poisoned".into());
                };
                d = next_guard;
                if d.in_flight_sha256 != Some(sha256) {
                    if d.last_pushed_sha256 == Some(sha256) && d.last_push_ok {
                        return Ok(d.last_pushed_change_count);
                    }
                    if let Some(ref e) = d.last_push_err {
                        return Err(e.clone());
                    }
                    break;
                }
            }
        }
        d.in_flight_sha256 = Some(sha256);
        d.record_host_hash(sha256, Instant::now());
    }

    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    if let Err(err) = send_cmd_to_active_session(PasteboardCmd::Push {
        payload,
        sha256,
        reply_tx: Some(reply_tx),
    }) {
        if let Ok(mut d) = hub().dedupe.lock() {
            if d.in_flight_sha256 == Some(sha256) {
                d.in_flight_sha256 = None;
                d.last_push_ok = false;
                d.last_push_err = Some(err.clone());
                hub().dedupe_cv.notify_all();
            }
        }
        return Err(err);
    }

    let rem = deadline.saturating_duration_since(Instant::now());
    match reply_rx.recv_timeout(rem) {
        Ok(res) => res,
        Err(_) => Err("pasteboard Cmd+V sync ack timed out".into()),
    }
}

/// Captures the current iOS `changeCount` baseline before firing HID `Cmd+C` (Pengetatan #3).
pub fn snapshot_baseline_change_count() -> u64 {
    let cached = hub()
        .dedupe
        .lock()
        .map(|d| d.last_known_ios_change_count)
        .unwrap_or(0);
    if cached > 0 || current_capability() != PasteboardCapability::Supported {
        return cached;
    }
    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    if send_cmd_to_active_session(PasteboardCmd::ProbeChangeCount {
        is_background_poll: false,
        reply_tx,
    })
    .is_ok()
    {
        if let Ok(Ok(cc)) = reply_rx.recv_timeout(Duration::from_millis(250)) {
            return cc;
        }
    }
    0
}

/// Waits for Darwin notification or micro-polls `AllPromised` `changeCount` every ~80 ms
/// (up to `max_wait_ms`, typically 600 ms) after HID `Cmd+C`, then pulls payload once changed.
pub fn wait_for_ios_change_and_pull(
    baseline_change_count: u64,
    max_wait_ms: u64,
) -> Result<Option<PasteboardSnapshot>, String> {
    if current_capability() != PasteboardCapability::Supported {
        return Ok(None);
    }
    let start_notify_seq = hub()
        .dedupe
        .lock()
        .map(|d| d.notify_seq)
        .unwrap_or(0);
    let deadline = Instant::now() + Duration::from_millis(max_wait_ms.max(120));

    loop {
        if Instant::now() >= deadline {
            break;
        }
        let changed_or_notified = hub()
            .dedupe
            .lock()
            .map(|d| {
                d.notify_seq != start_notify_seq
                    || (d.last_known_ios_change_count > 0
                        && d.last_known_ios_change_count != baseline_change_count)
            })
            .unwrap_or(false);
        if changed_or_notified {
            break;
        }

        let (probe_tx, probe_rx) = mpsc::sync_channel(1);
        if send_cmd_to_active_session(PasteboardCmd::ProbeChangeCount {
            is_background_poll: false,
            reply_tx: probe_tx,
        })
        .is_ok()
        {
            let slice = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(120));
            if let Ok(Ok(cc)) = probe_rx.recv_timeout(slice) {
                if cc != baseline_change_count {
                    break;
                }
            }
        }

        if let Ok(d) = hub().dedupe.lock() {
            let rem = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(80));
            if rem.is_zero() {
                break;
            }
            let _ = hub().dedupe_cv.wait_timeout(d, rem);
        } else {
            break;
        }
    }

    let (pull_tx, pull_rx) = mpsc::sync_channel(1);
    send_cmd_to_active_session(PasteboardCmd::PullNow {
        force_emit: false,
        min_after_change_count: Some(baseline_change_count),
        is_background_poll: false,
        reply_tx: Some(pull_tx),
    })?;
    let rem = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(PASTEBOARD_RPC_TIMEOUT_MS));
    match pull_rx.recv_timeout(rem) {
        Ok(Ok(snap)) => {
            if let Some(ref cid) = snap.change_id {
                if baseline_change_count > 0 && cid.change_count == baseline_change_count {
                    return Ok(None);
                }
            }
            Ok(Some(snap))
        }
        Ok(Err(e)) => Err(e),
        Err(_) => Err("Timed out waiting for iOS pasteboard pull".into()),
    }
}

pub struct PasteboardSessionGuard {
    session_gen: u64,
    stop: Arc<AtomicBool>,
    worker_join: Option<std::thread::JoinHandle<()>>,
    detector_join: Option<std::thread::JoinHandle<()>>,
}

impl Drop for PasteboardSessionGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut slot) = hub().session.lock() {
            if let Some(ref s) = *slot {
                if s.session_gen == self.session_gen {
                    *slot = None;
                }
            }
        }
        if let Ok(mut d) = hub().dedupe.lock() {
            d.in_flight_sha256 = None;
            d.last_pushed_sha256 = None;
            d.last_push_ok = false;
            d.last_push_err = None;
            d.last_known_ios_change_count = 0;
            d.own_change_counts.clear();
            hub().dedupe_cv.notify_all();
        }
        hub().capability.store(PasteboardCapability::Idle as u8, Ordering::SeqCst);
        hub().push_event(PasteboardEvent::CapabilityChanged {
            capability: PasteboardCapability::Idle,
            transport_wifi: false,
            reason: "session_stopped".into(),
        });
        if let Some(h) = self.worker_join.take() {
            let _ = h.join();
        }
        if let Some(h) = self.detector_join.take() {
            let _ = h.join();
        }
    }
}

/// Attaches the session-scoped `com.apple.coredevice.pasteboardservice` worker and Darwin/polling
/// change detector on top of the active `CdTunnelRouter` (USB or Wi-Fi).
pub(crate) fn start_session_pasteboard_worker(
    router: Arc<CdTunnelRouter>,
    pb_port: u16,
    np_port: u16,
    is_wifi_transport: bool,
    session_gen: u64,
    stop: Arc<AtomicBool>,
) -> PasteboardSessionGuard {
    let session_stop = Arc::new(AtomicBool::new(false));
    if pb_port == 0 {
        set_capability_internal(
            PasteboardCapability::Unsupported,
            is_wifi_transport,
            "service_absent_in_rsd",
        );
        crate::diag_log::record(
            "pasteboard",
            "com.apple.coredevice.pasteboardservice absent in RSD handshake; using HID fallback",
        );
        return PasteboardSessionGuard {
            session_gen,
            stop: session_stop,
            worker_join: None,
            detector_join: None,
        };
    }

    let (cmd_tx, cmd_rx) = mpsc::sync_channel::<PasteboardCmd>(16);
    {
        if let Ok(mut d) = hub().dedupe.lock() {
            *d = PushDedupeInner::new();
            hub().dedupe_cv.notify_all();
        }
        if let Ok(mut slot) = hub().session.lock() {
            *slot = Some(SessionRuntimeSlot {
                session_gen,
                cmd_tx: Some(cmd_tx.clone()),
            });
        }
    }
    set_capability_internal(
        PasteboardCapability::Supported,
        is_wifi_transport,
        if is_wifi_transport {
            "coredevice_wifi"
        } else {
            "coredevice_usb"
        },
    );
    crate::diag_log::record(
        "pasteboard",
        &format!("pasteboardservice ready on pb_port={pb_port} np_port={np_port} wifi={is_wifi_transport}"),
    );

    let w_router = Arc::clone(&router);
    let w_stop = Arc::clone(&stop);
    let w_sess_stop = Arc::clone(&session_stop);
    let worker_join = std::thread::Builder::new()
        .name("iphone-pasteboard-xpc".into())
        .spawn(move || {
            run_pasteboard_worker_loop(
                w_router,
                pb_port,
                session_gen,
                w_stop,
                w_sess_stop,
                cmd_rx,
            );
        })
        .ok();

    let d_router = Arc::clone(&router);
    let d_stop = Arc::clone(&stop);
    let d_sess_stop = Arc::clone(&session_stop);
    let detector_join = std::thread::Builder::new()
        .name("iphone-pasteboard-notify".into())
        .spawn(move || {
            run_change_detector_loop(
                d_router,
                np_port,
                is_wifi_transport,
                session_gen,
                d_stop,
                d_sess_stop,
                cmd_tx,
            );
        })
        .ok();

    PasteboardSessionGuard {
        session_gen,
        stop: session_stop,
        worker_join,
        detector_join,
    }
}

fn should_stop_session(
    session_gen: u64,
    global_stop: &AtomicBool,
    session_stop: &AtomicBool,
) -> bool {
    global_stop.load(Ordering::Relaxed)
        || session_stop.load(Ordering::Relaxed)
        || crate::mirror::current_live_session_gen() != session_gen
}

async fn connect_coredevice_pasteboard_client(
    router: &Arc<CdTunnelRouter>,
    pb_port: u16,
    timeout: Duration,
) -> Result<RemoteXpcClient, String> {
    let mut provider = CdTunnelRsdProvider {
        router: Arc::clone(router),
    };
    tokio::time::timeout(timeout, async move {
        let stream = provider
            .connect_to_service_port(pb_port)
            .await
            .map_err(|e| format!("pasteboard TCP connect failed: {e}"))?;
        RemoteXpcClient::connect(stream)
            .await
            .map_err(|e| format!("pasteboard RemoteXPC handshake failed: {e}"))
    })
    .await
    .map_err(|_| format!("pasteboard connect timeout after {}ms", timeout.as_millis()))?
}

struct PooledXpcClient {
    client: Option<RemoteXpcClient>,
    approx_rx_bytes: usize,
}

impl PooledXpcClient {
    fn new() -> Self {
        Self {
            client: None,
            approx_rx_bytes: 0,
        }
    }

    async fn ensure_connected<F, Fut>(
        &mut self,
        timeout: Duration,
        connect_fn: &mut F,
    ) -> Result<&mut RemoteXpcClient, String>
    where
        F: FnMut(Duration) -> Fut,
        Fut: Future<Output = Result<RemoteXpcClient, String>>,
    {
        if self.approx_rx_bytes >= RX_CLIENT_ROTATE_BYTES {
            self.invalidate();
        }
        if self.client.is_none() {
            let cli = connect_fn(timeout).await?;
            self.client = Some(cli);
            self.approx_rx_bytes = 0;
        }
        self.client
            .as_mut()
            .ok_or_else(|| "pasteboard client missing".to_string())
    }

    async fn pull_with_reconnect_once<F, Fut, S>(
        &mut self,
        policy: PasteboardPullPolicy,
        first_timeout: Duration,
        retry_timeout: Duration,
        mut connect_fn: F,
        should_stop: S,
    ) -> Result<PasteboardSnapshot, String>
    where
        F: FnMut(Duration) -> Fut,
        Fut: Future<Output = Result<RemoteXpcClient, String>>,
        S: Fn() -> bool,
    {
        if should_stop() {
            self.invalidate();
            return Err("pasteboard session stopping".into());
        }
        let connect_to = Duration::from_millis(PASTEBOARD_CONNECT_TIMEOUT_MS);
        let cli = self.ensure_connected(connect_to, &mut connect_fn).await?;
        let first_err = match pull_over_client_with_timeout(cli, policy, first_timeout).await {
            Ok(snap) => return Ok(snap),
            Err(e) => e,
        };
        self.invalidate();
        if should_stop() || !is_transient_xpc_transport_error(&first_err) {
            return Err(first_err);
        }
        crate::diag_log::record(
            "pasteboard",
            &format!(
                "transient pull_err category={} triggering 1x reconnect",
                classify_pasteboard_error_category(&first_err)
            ),
        );
        let cli2 = match self.ensure_connected(connect_to, &mut connect_fn).await {
            Ok(c) => c,
            Err(ce) => {
                self.invalidate();
                return Err(ce);
            }
        };
        if should_stop() {
            self.invalidate();
            return Err("pasteboard session stopping".into());
        }
        match pull_over_client_with_timeout(cli2, policy, retry_timeout).await {
            Ok(snap) => Ok(snap),
            Err(retry_err) => {
                self.invalidate();
                Err(retry_err)
            }
        }
    }

    async fn set_with_reconnect_once<F, Fut, S>(
        &mut self,
        payload: &PasteboardPayload,
        total_budget: Option<Duration>,
        mut connect_fn: F,
        should_stop: S,
    ) -> Result<Option<PasteboardChangeId>, String>
    where
        F: FnMut(Duration) -> Fut,
        Fut: Future<Output = Result<RemoteXpcClient, String>>,
        S: Fn() -> bool,
    {
        if should_stop() {
            self.invalidate();
            return Err("pasteboard session stopping".into());
        }
        let started = Instant::now();
        let first_connect_to = Duration::from_millis(PASTEBOARD_CONNECT_TIMEOUT_MS);
        let first_rpc_to =
            total_budget.unwrap_or_else(|| Duration::from_millis(PASTEBOARD_RPC_TIMEOUT_MS));
        let cli = self.ensure_connected(first_connect_to, &mut connect_fn).await?;
        let first_err = match set_over_client_with_timeout(cli, payload, first_rpc_to).await {
            Ok(res) => return Ok(res),
            Err(e) => e,
        };
        self.invalidate();
        if should_stop() || !is_transient_xpc_transport_error(&first_err) {
            return Err(first_err);
        }
        let rem_budget = match total_budget {
            Some(total) => {
                let rem = total.saturating_sub(started.elapsed());
                if rem < Duration::from_millis(250) {
                    return Err(first_err);
                }
                Some(rem)
            }
            None => None,
        };
        crate::diag_log::record(
            "pasteboard",
            &format!(
                "transient set_err category={} triggering 1x reconnect",
                classify_pasteboard_error_category(&first_err)
            ),
        );
        let retry_connect_to = match rem_budget {
            Some(rem) => Duration::from_millis(PASTEBOARD_CONNECT_TIMEOUT_MS)
                .min(rem / 2)
                .max(Duration::from_millis(100)),
            None => Duration::from_millis(PASTEBOARD_CONNECT_TIMEOUT_MS),
        };
        let cli2 = match self.ensure_connected(retry_connect_to, &mut connect_fn).await {
            Ok(c) => c,
            Err(ce) => {
                self.invalidate();
                return Err(ce);
            }
        };
        if should_stop() {
            self.invalidate();
            return Err("pasteboard session stopping".into());
        }
        let retry_rpc_to = match total_budget {
            Some(total) => {
                let rem = total.saturating_sub(started.elapsed());
                if rem.is_zero() {
                    self.invalidate();
                    return Err(first_err);
                }
                rem.min(Duration::from_millis(PASTEBOARD_RETRY_RPC_TIMEOUT_MS))
            }
            None => Duration::from_millis(PASTEBOARD_RETRY_RPC_TIMEOUT_MS),
        };
        match set_over_client_with_timeout(cli2, payload, retry_rpc_to).await {
            Ok(res) => Ok(res),
            Err(retry_err) => {
                self.invalidate();
                Err(retry_err)
            }
        }
    }

    async fn pull_resolved_with_reconnect_once<F, Fut, S>(
        &mut self,
        first_timeout: Duration,
        retry_timeout: Duration,
        mut connect_fn: F,
        should_stop: S,
    ) -> Result<PasteboardSnapshot, String>
    where
        F: FnMut(Duration) -> Fut,
        Fut: Future<Output = Result<RemoteXpcClient, String>>,
        S: Fn() -> bool,
    {
        let first = self
            .pull_with_reconnect_once(
                PasteboardPullPolicy::PromiseSecondary,
                first_timeout,
                retry_timeout,
                &mut connect_fn,
                &should_stop,
            )
            .await?;
        if first.payload.is_some() || first.promised_supported_utis.is_empty() || should_stop() {
            return Ok(first);
        }
        crate::diag_log::record(
            "pasteboard",
            &format!(
                "pull_promise_secondary_resolve promised_count={}",
                first.promised_supported_utis.len()
            ),
        );
        self.pull_with_reconnect_once(
            PasteboardPullPolicy::AllResolved,
            first_timeout,
            retry_timeout,
            connect_fn,
            should_stop,
        )
        .await
    }

    fn invalidate(&mut self) {
        self.client = None;
        self.approx_rx_bytes = 0;
    }

    fn note_rx_bytes(&mut self, n: usize) {
        self.approx_rx_bytes = self.approx_rx_bytes.saturating_add(n);
    }
}

fn run_pasteboard_worker_loop(
    router: Arc<CdTunnelRouter>,
    pb_port: u16,
    session_gen: u64,
    global_stop: Arc<AtomicBool>,
    session_stop: Arc<AtomicBool>,
    cmd_rx: mpsc::Receiver<PasteboardCmd>,
) {
    tokio::block_on_future(async move {
        let mut pool = PooledXpcClient::new();
        let mut health = PasteboardWorkerHealth::new();
        let rpc_timeout = Duration::from_millis(PASTEBOARD_RPC_TIMEOUT_MS);
        let retry_timeout = Duration::from_millis(PASTEBOARD_RETRY_RPC_TIMEOUT_MS);

        // Non-fatal initial AllPromised query establishes baseline changeCount without pulling content.
        if !should_stop_session(session_gen, &global_stop, &session_stop) {
            let connect_fn = |to: Duration| connect_coredevice_pasteboard_client(&router, pb_port, to);
            let should_stop = || should_stop_session(session_gen, &global_stop, &session_stop);
            if let Ok(snap) = pool
                .pull_with_reconnect_once(
                    PasteboardPullPolicy::AllPromised,
                    rpc_timeout,
                    retry_timeout,
                    connect_fn,
                    should_stop,
                )
                .await
            {
                if let Some(ref cid) = snap.change_id {
                    if let Ok(mut d) = hub().dedupe.lock() {
                        d.last_known_ios_change_count = cid.change_count;
                    }
                }
            } else {
                pool.invalidate();
            }
        }

        while !should_stop_session(session_gen, &global_stop, &session_stop) {
            let cmd = match cmd_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(c) => c,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };

            let connect_fn = |to: Duration| connect_coredevice_pasteboard_client(&router, pb_port, to);
            let should_stop = || should_stop_session(session_gen, &global_stop, &session_stop);

            match cmd {
                PasteboardCmd::Push {
                    payload,
                    sha256,
                    reply_tx,
                } => {
                    let budget = if reply_tx.is_some() {
                        Some(Duration::from_millis(PASTEBOARD_CMD_V_TOTAL_BUDGET_MS))
                    } else {
                        None
                    };
                    let res = pool
                        .set_with_reconnect_once(&payload, budget, connect_fn, should_stop)
                        .await;
                    let mapped = match res {
                        Ok(cid_opt) => {
                            let cc = cid_opt.as_ref().map(|c| c.change_count).unwrap_or(0);
                            crate::diag_log::record(
                                "pasteboard",
                                &format!(
                                    "{} change_count={cc}",
                                    format_safe_payload_metadata("push_ok", &payload)
                                ),
                            );
                            if let Ok(mut d) = hub().dedupe.lock() {
                                if d.in_flight_sha256 == Some(sha256) {
                                    d.in_flight_sha256 = None;
                                }
                                d.last_pushed_sha256 = Some(sha256);
                                d.last_push_ok = true;
                                d.last_push_err = None;
                                d.record_host_hash(sha256, Instant::now());
                                d.record_own_change_count(cc);
                                hub().dedupe_cv.notify_all();
                            }
                            let _ = health.on_success();
                            hub().push_event(PasteboardEvent::Active);
                            Ok(cc)
                        }
                        Err(err) => {
                            pool.invalidate();
                            crate::diag_log::record(
                                "pasteboard",
                                &format!(
                                    "{} category={}",
                                    format_safe_payload_metadata("push_err", &payload),
                                    classify_pasteboard_error_category(&err)
                                ),
                            );
                            if let Ok(mut d) = hub().dedupe.lock() {
                                if d.in_flight_sha256 == Some(sha256) {
                                    d.in_flight_sha256 = None;
                                }
                                d.last_push_ok = false;
                                d.last_push_err = Some(err.clone());
                                hub().dedupe_cv.notify_all();
                            }
                            if !should_stop() && health.on_explicit_failure() {
                                hub().push_event(PasteboardEvent::SyncError(err.clone()));
                            }
                            Err(err)
                        }
                    };
                    if let Some(tx) = reply_tx {
                        let _ = tx.send(mapped);
                    }
                }
                PasteboardCmd::ProbeChangeCount {
                    is_background_poll,
                    reply_tx,
                } => {
                    let res = pool
                        .pull_with_reconnect_once(
                            PasteboardPullPolicy::AllPromised,
                            rpc_timeout,
                            retry_timeout,
                            connect_fn,
                            should_stop,
                        )
                        .await;
                    let out = match res {
                        Ok(snap) => {
                            if health.on_success() {
                                hub().push_event(PasteboardEvent::Active);
                            }
                            let cc = snap.change_id.as_ref().map(|c| c.change_count).unwrap_or(0);
                            if cc > 0 {
                                if let Ok(mut d) = hub().dedupe.lock() {
                                    if cc != d.last_known_ios_change_count {
                                        d.last_known_ios_change_count = cc;
                                        hub().dedupe_cv.notify_all();
                                    }
                                }
                            }
                            Ok(cc)
                        }
                        Err(e) => {
                            pool.invalidate();
                            crate::diag_log::record(
                                "pasteboard",
                                &format!(
                                    "probe_err bg={is_background_poll} category={}",
                                    classify_pasteboard_error_category(&e)
                                ),
                            );
                            if is_background_poll
                                && !should_stop()
                                && health.on_background_poll_failure()
                            {
                                hub().push_event(PasteboardEvent::SyncError(e.clone()));
                            }
                            Err(e)
                        }
                    };
                    let _ = reply_tx.send(out);
                }
                PasteboardCmd::PullNow {
                    force_emit,
                    min_after_change_count,
                    is_background_poll,
                    reply_tx,
                } => {
                    let res = pool
                        .pull_resolved_with_reconnect_once(
                            rpc_timeout,
                            retry_timeout,
                            connect_fn,
                            should_stop,
                        )
                        .await;
                    match res {
                        Ok(snap) => {
                            if let Some(ref p) = snap.payload {
                                pool.note_rx_bytes(p.byte_len());
                            } else if let Some(ref summary) = snap.skipped_uti_summary {
                                crate::diag_log::record(
                                    "pasteboard",
                                    &format!("pasteboard PULL skipped: no supported UTI [{summary}]"),
                                );
                            }
                            let recovered = health.on_success();
                            if recovered || reply_tx.is_some() {
                                hub().push_event(PasteboardEvent::Active);
                            }
                            let cc = snap.change_id.as_ref().map(|c| c.change_count).unwrap_or(0);
                            let mut emit_event = None;
                            if let Ok(mut d) = hub().dedupe.lock() {
                                let prev_cc = d.last_known_ios_change_count;
                                if cc > 0 {
                                    d.last_known_ios_change_count = cc;
                                }
                                let unchanged = !force_emit && cc > 0 && cc == prev_cc;
                                let is_own_cc = cc > 0 && d.own_change_counts.contains(&cc);
                                let not_newer_than_min = min_after_change_count
                                    .map(|min_cc| min_cc > 0 && cc == min_cc)
                                    .unwrap_or(false);
                                if !unchanged && !is_own_cc && !not_newer_than_min {
                                    if let Some(ref p) = snap.payload {
                                        let sha = p.content_sha256();
                                        if !d.prune_and_contains_host_hash(&sha, Instant::now()) {
                                            emit_event = Some(PasteboardEvent::RemoteUpdated {
                                                payload: p.clone(),
                                                change_count: cc,
                                                sha256: sha,
                                            });
                                        }
                                    }
                                }
                                hub().dedupe_cv.notify_all();
                            }
                            if let Some(ev) = emit_event {
                                if let PasteboardEvent::RemoteUpdated { ref payload, .. } = ev {
                                    crate::diag_log::record(
                                        "pasteboard",
                                        &format!(
                                            "{} change_count={cc}",
                                            format_safe_payload_metadata("pull_ok", payload)
                                        ),
                                    );
                                }
                                if reply_tx.is_none() {
                                    hub().push_event(ev);
                                }
                            }
                            if let Some(tx) = reply_tx {
                                let _ = tx.send(Ok(snap));
                            }
                        }
                        Err(err) => {
                            pool.invalidate();
                            crate::diag_log::record(
                                "pasteboard",
                                &format!(
                                    "pull_err bg={is_background_poll} category={}",
                                    classify_pasteboard_error_category(&err)
                                ),
                            );
                            if !should_stop() {
                                let should_emit = if is_background_poll {
                                    health.on_background_poll_failure()
                                } else {
                                    health.on_explicit_failure()
                                };
                                if should_emit {
                                    hub().push_event(PasteboardEvent::SyncError(err.clone()));
                                }
                            }
                            if let Some(tx) = reply_tx {
                                let _ = tx.send(Err(err));
                            }
                        }
                    }
                }
            }
        }
    });
}

fn interruptible_waker() -> Waker {
    fn clone_fn(data: *const ()) -> RawWaker {
        // SAFETY: `data` was created with `Arc::into_raw` of a valid `Arc<std::thread::Thread>`.
        let arc = unsafe { Arc::from_raw(data as *const std::thread::Thread) };
        let cloned = Arc::clone(&arc);
        std::mem::forget(arc);
        RawWaker::new(Arc::into_raw(cloned) as *const (), &VTABLE)
    }
    fn wake_fn(data: *const ()) {
        // SAFETY: `data` is an owned pointer from `Arc::into_raw`.
        let arc = unsafe { Arc::from_raw(data as *const std::thread::Thread) };
        arc.unpark();
    }
    fn wake_by_ref_fn(data: *const ()) {
        // SAFETY: `data` is an owned pointer from `Arc::into_raw`; borrow via `forget`.
        let arc = unsafe { Arc::from_raw(data as *const std::thread::Thread) };
        arc.unpark();
        std::mem::forget(arc);
    }
    fn drop_fn(data: *const ()) {
        // SAFETY: `data` is the final `Arc` reference being dropped.
        let _ = unsafe { Arc::from_raw(data as *const std::thread::Thread) };
    }
    static VTABLE: RawWakerVTable =
        RawWakerVTable::new(clone_fn, wake_fn, wake_by_ref_fn, drop_fn);
    let ptr = Arc::into_raw(Arc::new(std::thread::current())) as *const ();
    // SAFETY: `VTABLE` and `ptr` satisfy `RawWaker` contract.
    unsafe { Waker::from_raw(RawWaker::new(ptr, &VTABLE)) }
}

/// Polls a single pinned future repeatedly without dropping it mid-frame, aborting within 50 ms on stop.
fn poll_future_interruptible<F: Future>(
    fut: F,
    session_gen: u64,
    global_stop: &AtomicBool,
    session_stop: &AtomicBool,
) -> Option<F::Output> {
    let mut fut = std::pin::pin!(fut);
    let waker = interruptible_waker();
    let mut cx = Context::from_waker(&waker);
    loop {
        if should_stop_session(session_gen, global_stop, session_stop) {
            return None;
        }
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(out) => return Some(out),
            Poll::Pending => std::thread::park_timeout(Duration::from_millis(50)),
        }
    }
}

fn run_change_detector_loop(
    router: Arc<CdTunnelRouter>,
    np_port: u16,
    is_wifi_transport: bool,
    session_gen: u64,
    global_stop: Arc<AtomicBool>,
    session_stop: Arc<AtomicBool>,
    cmd_tx: mpsc::SyncSender<PasteboardCmd>,
) {
    let mut use_polling_fallback = np_port == 0;
    if !use_polling_fallback {
        let mut services = HashMap::new();
        services.insert(
            SERVICE_NOTIFICATION_PROXY_RSD.to_string(),
            RsdService {
                entitlement: String::new(),
                port: np_port,
                uses_remote_xpc: false,
                features: None,
                service_version: None,
            },
        );
        let hs = RsdHandshake {
            services,
            protocol_version: 7,
            uuid: String::new(),
        };
        for np_attempt in 0..2u8 {
            if should_stop_session(session_gen, &global_stop, &session_stop) {
                return;
            }
            if np_attempt > 0 {
                let backoff_end = Instant::now() + Duration::from_millis(500);
                while Instant::now() < backoff_end {
                    if should_stop_session(session_gen, &global_stop, &session_stop) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            let mut provider = CdTunnelRsdProvider {
                router: Arc::clone(&router),
            };
            let mut hs_try = hs.clone();
            let np_init = tokio::block_on_future(async {
                tokio::time::timeout(
                    Duration::from_millis(PASTEBOARD_RPC_TIMEOUT_MS),
                    async {
                        let mut np =
                            NotificationProxyClient::connect_rsd(&mut provider, &mut hs_try).await?;
                        np.observe_notification(DARWIN_PASTEBOARD_CHANGED).await?;
                        Ok::<NotificationProxyClient, idevice::IdeviceError>(np)
                    },
                )
                .await
            });

            match np_init {
                Ok(Ok(mut np)) => {
                    crate::diag_log::record(
                        "pasteboard",
                        if np_attempt == 0 {
                            "subscribed to com.apple.pasteboard.notify.changed via NotificationProxy"
                        } else {
                            "NotificationProxy silent 1x reconnect succeeded"
                        },
                    );
                    let mut try_silent_reconnect = false;
                    loop {
                        if should_stop_session(session_gen, &global_stop, &session_stop) {
                            return;
                        }
                        let next = poll_future_interruptible(
                            np.receive_notification(),
                            session_gen,
                            &global_stop,
                            &session_stop,
                        );
                        match next {
                            None => return,
                            Some(Ok(name)) => {
                                if name == DARWIN_PASTEBOARD_CHANGED {
                                    if let Ok(mut d) = hub().dedupe.lock() {
                                        d.notify_seq = d.notify_seq.wrapping_add(1);
                                        hub().dedupe_cv.notify_all();
                                    }
                                    if is_clipboard_sync_enabled() {
                                        let _ = cmd_tx.try_send(PasteboardCmd::PullNow {
                                            force_emit: false,
                                            min_after_change_count: None,
                                            is_background_poll: true,
                                            reply_tx: None,
                                        });
                                    }
                                }
                            }
                            Some(Err(e)) => {
                                let err_s = e.to_string();
                                let cat = classify_pasteboard_error_category(&err_s);
                                if np_attempt == 0 && is_transient_xpc_transport_error(&err_s) {
                                    crate::diag_log::record(
                                        "pasteboard",
                                        &format!(
                                            "NotificationProxy idle/eof category={cat}; attempting silent 1x reconnect"
                                        ),
                                    );
                                    try_silent_reconnect = true;
                                } else {
                                    crate::diag_log::record(
                                        "pasteboard",
                                        &format!(
                                            "NotificationProxy ended category={cat}; falling back silently to adaptive changeCount polling"
                                        ),
                                    );
                                    use_polling_fallback = true;
                                }
                                break;
                            }
                        }
                    }
                    drop(np);
                    if !try_silent_reconnect {
                        break;
                    }
                }
                other => {
                    let cat = match other {
                        Err(_) => "timeout",
                        Ok(Err(e)) => classify_pasteboard_error_category(&e.to_string()),
                        Ok(Ok(_)) => "unknown",
                    };
                    crate::diag_log::record(
                        "pasteboard",
                        &format!(
                            "NotificationProxy unavailable category={cat}; using silent adaptive changeCount fallback"
                        ),
                    );
                    use_polling_fallback = true;
                    break;
                }
            }
        }
    }

    if !use_polling_fallback {
        return;
    }

    let poll_interval = Duration::from_millis(if is_wifi_transport { 3_000 } else { 1_500 });
    while !should_stop_session(session_gen, &global_stop, &session_stop) {
        let slice_end = Instant::now() + poll_interval;
        while Instant::now() < slice_end {
            if should_stop_session(session_gen, &global_stop, &session_stop) {
                return;
            }
            let rem = slice_end
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(80));
            std::thread::sleep(rem);
        }
        if !is_clipboard_sync_enabled() {
            continue;
        }
        let prev_cc = hub()
            .dedupe
            .lock()
            .map(|d| d.last_known_ios_change_count)
            .unwrap_or(0);
        let (tx, rx) = mpsc::sync_channel(1);
        if cmd_tx
            .try_send(PasteboardCmd::ProbeChangeCount {
                is_background_poll: true,
                reply_tx: tx,
            })
            .is_ok()
        {
            if let Ok(Ok(new_cc)) = rx.recv_timeout(Duration::from_millis(PASTEBOARD_RPC_TIMEOUT_MS))
            {
                if new_cc > 0 && new_cc != prev_cc {
                    let _ = cmd_tx.try_send(PasteboardCmd::PullNow {
                        force_emit: false,
                        min_after_change_count: None,
                        is_background_poll: true,
                        reply_tx: None,
                    });
                }
            }
        }
    }
}

#[doc(hidden)]
pub fn set_test_capability_override(cap: PasteboardCapability) {
    if cfg!(test) || std::env::var_os("IPHONE_LINK_TEST_LOOPBACK_ONLY").is_some() {
        hub().capability.store(cap as u8, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use idevice::remote_xpc::{
        build_h2_frame, build_xpc_wrapper, decode_xpc_object, XPC_FLAG_ALWAYS_SET,
        XPC_FLAG_DATA_PRESENT, XPC_FLAG_REPLY, XPC_WRAPPER_MAGIC,
    };
    use std::net::TcpListener;

    fn extract_inline_data<'a>(data_map: &'a XpcObject, uti: &str) -> Option<&'a [u8]> {
        let entry = data_map.dict_get(uti)?;
        if let Some(XpcObject::Data(bytes)) = entry.dict_get("data") {
            if !bytes.is_empty() {
                return Some(bytes.as_slice());
            }
        }
        if let XpcObject::Data(bytes) = entry {
            if !bytes.is_empty() {
                return Some(bytes.as_slice());
            }
        }
        None
    }

    fn extract_webarchive_image(archive_bytes: &[u8]) -> Option<(String, Vec<u8>)> {
        let val = plist::from_bytes(archive_bytes).ok()?;
        let dict = val.as_dictionary()?;
        let subs = dict.get("WebSubresources")?.as_array()?;
        let mime_to_uti = [
            ("image/png", UTI_PNG),
            ("image/jpeg", UTI_JPEG),
            ("image/tiff", UTI_TIFF),
            ("image/gif", UTI_GIF),
        ];
        for &(target_mime, target_uti) in &mime_to_uti {
            for res in subs {
                let Some(rd) = res.as_dictionary() else {
                    continue;
                };
                let mime = rd
                    .get("WebResourceMIMEType")
                    .and_then(|v| v.as_string())
                    .unwrap_or("");
                if !mime.eq_ignore_ascii_case(target_mime) {
                    continue;
                }
                if let Some(plist::Value::Data(bytes)) = rd.get("WebResourceData") {
                    if !bytes.is_empty() && bytes.len() <= MAX_PASTEBOARD_IMAGE_BYTES {
                        return Some((target_uti.to_string(), bytes.clone()));
                    }
                }
            }
        }
        None
    }

    #[test]
    fn test_tahap304_xpc_pasteboard_get_set_encode_decode_text_and_png() {
        let pull_req = build_pull_request(GENERAL_PASTEBOARD, PasteboardPullPolicy::PromiseSecondary);
        assert_eq!(pull_req.dict_get("command").and_then(XpcObject::as_str), Some("PULL"));
        assert_eq!(
            pull_req.dict_get("pasteboardName").and_then(XpcObject::as_str),
            Some("general")
        );
        assert!(pull_req
            .dict_get("dataPolicy")
            .and_then(|d| d.dict_get("promiseSecondary"))
            .is_some());

        let set_txt = build_set_text_request(GENERAL_PASTEBOARD, "Halo Universal Clipboard").unwrap();
        assert_eq!(set_txt.dict_get("command").and_then(XpcObject::as_str), Some("SET"));
        assert_eq!(set_txt.dict_get("sourceMetadata"), Some(&XpcObject::Null));

        let fake_png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR".to_vec();
        let fake_heic = b"FAKE_HEIC_BYTES".to_vec();
        // Reply containing both picture stand-in U+FFFC text, HEIC, and PNG: PNG must win and U+FFFC must drop.
        let reply = XpcObject::Dictionary(vec![
            ("command".into(), XpcObject::String("PULL_REPLY".into())),
            (
                "pasteboard".into(),
                XpcObject::Dictionary(vec![
                    (
                        "metadata".into(),
                        XpcObject::Dictionary(vec![
                            ("changeCount".into(), XpcObject::Uint64(42)),
                            ("nonce".into(), XpcObject::String("n-42".into())),
                        ]),
                    ),
                    (
                        "items".into(),
                        XpcObject::Array(vec![XpcObject::Dictionary(vec![
                            (
                                "types".into(),
                                XpcObject::Array(vec![
                                    XpcObject::String("public.heic".into()),
                                    XpcObject::String(UTI_PNG.into()),
                                    XpcObject::String(UTI_UTF8_PLAIN_TEXT.into()),
                                ]),
                            ),
                            (
                                "data".into(),
                                XpcObject::Dictionary(vec![
                                    (
                                        "public.heic".into(),
                                        XpcObject::Dictionary(vec![(
                                            "data".into(),
                                            XpcObject::Data(fake_heic),
                                        )]),
                                    ),
                                    (
                                        UTI_PNG.into(),
                                        XpcObject::Dictionary(vec![(
                                            "data".into(),
                                            XpcObject::Data(fake_png.clone()),
                                        )]),
                                    ),
                                    (
                                        UTI_UTF8_PLAIN_TEXT.into(),
                                        XpcObject::Dictionary(vec![(
                                            "data".into(),
                                            XpcObject::Data("\u{FFFC} \n".as_bytes().to_vec()),
                                        )]),
                                    ),
                                ]),
                            ),
                        ])]),
                    ),
                ]),
            ),
        ]);

        let snap = parse_pasteboard_reply(&reply).unwrap();
        assert_eq!(
            snap.change_id,
            Some(PasteboardChangeId {
                nonce: Some("n-42".into()),
                change_count: 42
            })
        );
        assert_eq!(
            snap.payload,
            Some(PasteboardPayload::Image {
                uti: UTI_PNG.into(),
                bytes: fake_png.clone(),
            })
        );
        let safe_log = format_safe_payload_metadata(
            "test",
            &PasteboardPayload::Text("TOP_SECRET_CLIPBOARD_TOKEN_999".into()),
        );
        assert!(!safe_log.contains("TOP_SECRET_CLIPBOARD_TOKEN_999"));
        assert!(safe_log.contains("kind=text bytes=30"));

        // Verify XML/binary plist webarchive image extraction & oversize rejection.
        let mut res_dict = plist::Dictionary::new();
        res_dict.insert("WebResourceMIMEType".into(), plist::Value::String("image/jpeg".into()));
        res_dict.insert("WebResourceData".into(), plist::Value::Data(b"\xFF\xD8\xFF\xE0TEST".to_vec()));
        let mut root_dict = plist::Dictionary::new();
        root_dict.insert(
            "WebSubresources".into(),
            plist::Value::Array(vec![plist::Value::Dictionary(res_dict)]),
        );
        let archive_bytes = plist::to_bytes_bplist00(&plist::Value::Dictionary(root_dict)).unwrap();
        let extracted = extract_webarchive_image(&archive_bytes).unwrap();
        assert_eq!(extracted.0, UTI_JPEG);
        assert_eq!(extracted.1, b"\xFF\xD8\xFF\xE0TEST");

        let huge_txt = "A".repeat(MAX_PASTEBOARD_TEXT_BYTES + 1);
        assert!(build_set_text_request(GENERAL_PASTEBOARD, &huge_txt).is_err());
        let huge_img = vec![0x42u8; MAX_PASTEBOARD_IMAGE_BYTES + 1];
        assert!(build_set_image_request(GENERAL_PASTEBOARD, UTI_PNG, &huge_img).is_err());
    }

    #[test]
    fn test_tahap304_flow_controlled_remote_xpc_large_png_over_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        // > 256 KiB synthetic PNG payload (exceeds 65,535 B RFC 7540 initial peer window by > 4x).
        let big_png: Vec<u8> = (0..(280 * 1024))
            .map(|i| ((i * 31 + 7) & 0xFF) as u8)
            .collect();
        let expected_len = big_png.len();

        let srv_handle = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut preface = [0u8; 24];
            std::io::Read::read_exact(&mut sock, &mut preface).unwrap();
            assert_eq!(&preface, idevice::remote_xpc::HTTP2_MAGIC);

            // Send initial peer SETTINGS with strict 65_535 window size + MAX_FRAME_SIZE 16384.
            let mut settings = Vec::new();
            settings.extend_from_slice(&4u16.to_be_bytes());
            settings.extend_from_slice(&65_535u32.to_be_bytes());
            std::io::Write::write_all(&mut sock, &build_h2_frame(4, 0, 0, &settings)).unwrap();

            let mut acc_stream1 = Vec::new();
            loop {
                let mut hdr = [0u8; 9];
                if std::io::Read::read_exact(&mut sock, &mut hdr).is_err() {
                    break;
                }
                let flen = ((hdr[0] as usize) << 16) | ((hdr[1] as usize) << 8) | (hdr[2] as usize);
                let ftype = hdr[3];
                let sid = u32::from_be_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) & 0x7FFF_FFFF;
                let mut body = vec![0u8; flen];
                if flen > 0 {
                    std::io::Read::read_exact(&mut sock, &mut body).unwrap();
                }
                if ftype == 0 {
                    // Assert peer never exceeded 16 KiB frame size or initial 65_535 window before WINDOW_UPDATE.
                    assert!(flen <= 16_384, "frame exceeded 16 KiB flow-control limit: {flen}");
                    if sid == 1 {
                        acc_stream1.extend_from_slice(&body);
                    }
                    // Grant WINDOW_UPDATE on both stream 0 and stream `sid`.
                    if flen > 0 {
                        let inc = (flen as u32).to_be_bytes();
                        std::io::Write::write_all(&mut sock, &build_h2_frame(8, 0, 0, &inc)).unwrap();
                        std::io::Write::write_all(&mut sock, &build_h2_frame(8, 0, sid, &inc)).unwrap();
                    }
                    while acc_stream1.len() >= 24 {
                        let magic = u32::from_le_bytes([
                            acc_stream1[0],
                            acc_stream1[1],
                            acc_stream1[2],
                            acc_stream1[3],
                        ]);
                        assert_eq!(magic, XPC_WRAPPER_MAGIC);
                        let sz = u64::from_le_bytes([
                            acc_stream1[8],
                            acc_stream1[9],
                            acc_stream1[10],
                            acc_stream1[11],
                            acc_stream1[12],
                            acc_stream1[13],
                            acc_stream1[14],
                            acc_stream1[15],
                        ]) as usize;
                        if acc_stream1.len() < 24 + sz {
                            break;
                        }
                        let pkt = acc_stream1[..24 + sz].to_vec();
                        acc_stream1.drain(..24 + sz);
                        if sz < 12 {
                            continue;
                        }
                        let mut off = 32usize;
                        if let Some(obj) = decode_xpc_object(&pkt, &mut off) {
                            if obj.dict_get("command").and_then(XpcObject::as_str) == Some("SET") {
                                let received_bytes = obj
                                    .dict_get("items")
                                    .and_then(|a| match a {
                                        XpcObject::Array(v) => v.first(),
                                        _ => None,
                                    })
                                    .and_then(|item| item.dict_get("data"))
                                    .and_then(|dm| extract_inline_data(dm, UTI_PNG))
                                    .map(|b| b.len())
                                    .unwrap_or(0);
                                assert_eq!(received_bytes, expected_len);
                                let reply = XpcObject::Dictionary(vec![
                                    ("command".into(), XpcObject::String("SET_REPLY".into())),
                                    (
                                        "pasteboard".into(),
                                        XpcObject::Dictionary(vec![(
                                            "metadata".into(),
                                            XpcObject::Dictionary(vec![
                                                ("changeCount".into(), XpcObject::Uint64(99)),
                                            ]),
                                        )]),
                                    ),
                                ]);
                                let rep_bytes = build_xpc_wrapper(
                                    XPC_FLAG_ALWAYS_SET | XPC_FLAG_DATA_PRESENT | XPC_FLAG_REPLY,
                                    1,
                                    Some(&reply),
                                );
                                std::io::Write::write_all(&mut sock, &build_h2_frame(0, 0, 3, &rep_bytes))
                                    .unwrap();
                                std::io::Write::flush(&mut sock).unwrap();
                                return;
                            }
                        }
                    }
                }
            }
        });

        let cid = tokio::block_on_future(async move {
            let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            let mut client = RemoteXpcClient::connect(Box::new(stream)).await.unwrap();
            let payload = PasteboardPayload::Image {
                uti: UTI_PNG.into(),
                bytes: big_png,
            };
            set_over_client(&mut client, &payload).await.unwrap()
        });
        assert_eq!(
            cid,
            Some(PasteboardChangeId {
                nonce: None,
                change_count: 99
            })
        );
        let _ = srv_handle.join();
    }

    fn spawn_loopback_pasteboard_server(
        behavior_per_conn: Vec<&'static str>,
    ) -> (
        std::net::SocketAddr,
        Arc<std::sync::atomic::AtomicUsize>,
        std::thread::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let accepted_c = Arc::clone(&accepted);
        let handle = std::thread::spawn(move || {
            for mode in behavior_per_conn {
                let Ok((mut sock, _)) = listener.accept() else {
                    break;
                };
                accepted_c.fetch_add(1, Ordering::SeqCst);
                let _ = sock.set_read_timeout(Some(Duration::from_secs(3)));
                let mut preface = [0u8; 24];
                if std::io::Read::read_exact(&mut sock, &mut preface).is_err() {
                    continue;
                }
                if &preface != idevice::remote_xpc::HTTP2_MAGIC {
                    continue;
                }
                let _ = std::io::Write::write_all(&mut sock, &build_h2_frame(4, 0, 0, &[]));
                let _ = std::io::Write::flush(&mut sock);

                let mut acc_stream1 = Vec::new();
                'conn_loop: loop {
                    let mut hdr = [0u8; 9];
                    if std::io::Read::read_exact(&mut sock, &mut hdr).is_err() {
                        break;
                    }
                    let flen = ((hdr[0] as usize) << 16)
                        | ((hdr[1] as usize) << 8)
                        | (hdr[2] as usize);
                    let ftype = hdr[3];
                    let flags = hdr[4];
                    let sid = u32::from_be_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) & 0x7FFF_FFFF;
                    let mut body = vec![0u8; flen];
                    if flen > 0 && std::io::Read::read_exact(&mut sock, &mut body).is_err() {
                        break;
                    }
                    if ftype == 4 && (flags & 0x01) == 0 {
                        let _ = std::io::Write::write_all(&mut sock, &build_h2_frame(4, 1, 0, &[]));
                        let _ = std::io::Write::flush(&mut sock);
                    } else if ftype == 0 {
                        if sid == 1 {
                            acc_stream1.extend_from_slice(&body);
                        }
                        if flen > 0 {
                            let inc = (flen as u32).to_be_bytes();
                            let _ = std::io::Write::write_all(&mut sock, &build_h2_frame(8, 0, 0, &inc));
                            let _ = std::io::Write::write_all(&mut sock, &build_h2_frame(8, 0, sid, &inc));
                            let _ = std::io::Write::flush(&mut sock);
                        }
                        while acc_stream1.len() >= 24 {
                            let sz = u64::from_le_bytes([
                                acc_stream1[8],
                                acc_stream1[9],
                                acc_stream1[10],
                                acc_stream1[11],
                                acc_stream1[12],
                                acc_stream1[13],
                                acc_stream1[14],
                                acc_stream1[15],
                            ]) as usize;
                            if acc_stream1.len() < 24 + sz {
                                break;
                            }
                            let pkt = acc_stream1[..24 + sz].to_vec();
                            acc_stream1.drain(..24 + sz);
                            if sz < 12 {
                                continue;
                            }
                            let mut off = 32usize;
                            if let Some(obj) = decode_xpc_object(&pkt, &mut off) {
                                let cmd = obj.dict_get("command").and_then(XpcObject::as_str);
                                if matches!(cmd, Some("PULL") | Some("SET")) {
                                    match mode {
                                        "eof" => {
                                            let _ = sock.shutdown(std::net::Shutdown::Both);
                                            break 'conn_loop;
                                        }
                                        "pull_ok" => {
                                            let reply = XpcObject::Dictionary(vec![
                                                ("command".into(), XpcObject::String("PULL_REPLY".into())),
                                                (
                                                    "pasteboard".into(),
                                                    XpcObject::Dictionary(vec![
                                                        (
                                                            "metadata".into(),
                                                            XpcObject::Dictionary(vec![(
                                                                "changeCount".into(),
                                                                XpcObject::Uint64(77),
                                                            )]),
                                                        ),
                                                        (
                                                            "items".into(),
                                                            XpcObject::Array(vec![XpcObject::Dictionary(vec![
                                                                (
                                                                    "types".into(),
                                                                    XpcObject::Array(vec![XpcObject::String(
                                                                        UTI_UTF8_PLAIN_TEXT.into(),
                                                                    )]),
                                                                ),
                                                                (
                                                                    "data".into(),
                                                                    XpcObject::Dictionary(vec![(
                                                                        UTI_UTF8_PLAIN_TEXT.into(),
                                                                        XpcObject::Dictionary(vec![(
                                                                            "data".into(),
                                                                            XpcObject::Data(b"reconnected-ok".to_vec()),
                                                                        )]),
                                                                    )]),
                                                                ),
                                                            ])]),
                                                        ),
                                                    ]),
                                                ),
                                            ]);
                                            let rep_bytes = build_xpc_wrapper(
                                                XPC_FLAG_ALWAYS_SET | XPC_FLAG_DATA_PRESENT | XPC_FLAG_REPLY,
                                                1,
                                                Some(&reply),
                                            );
                                            let _ = std::io::Write::write_all(
                                                &mut sock,
                                                &build_h2_frame(0, 0, 3, &rep_bytes),
                                            );
                                            let _ = std::io::Write::flush(&mut sock);
                                            break 'conn_loop;
                                        }
                                        "set_ok" => {
                                            let reply = XpcObject::Dictionary(vec![
                                                ("command".into(), XpcObject::String("SET_REPLY".into())),
                                                (
                                                    "pasteboard".into(),
                                                    XpcObject::Dictionary(vec![(
                                                        "metadata".into(),
                                                        XpcObject::Dictionary(vec![(
                                                            "changeCount".into(),
                                                            XpcObject::Uint64(78),
                                                        )]),
                                                    )]),
                                                ),
                                            ]);
                                            let rep_bytes = build_xpc_wrapper(
                                                XPC_FLAG_ALWAYS_SET | XPC_FLAG_DATA_PRESENT | XPC_FLAG_REPLY,
                                                1,
                                                Some(&reply),
                                            );
                                            let _ = std::io::Write::write_all(
                                                &mut sock,
                                                &build_h2_frame(0, 0, 3, &rep_bytes),
                                            );
                                            let _ = std::io::Write::flush(&mut sock);
                                            break 'conn_loop;
                                        }
                                        _ => break 'conn_loop,
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });
        (addr, accepted, handle)
    }

    async fn connect_loopback_xpc(addr: std::net::SocketAddr) -> Result<RemoteXpcClient, String> {
        let stream = tokio::net::TcpStream::connect(addr)
            .await
            .map_err(|e| format!("tcp connect: {e}"))?;
        RemoteXpcClient::connect(Box::new(stream))
            .await
            .map_err(|e| format!("xpc connect: {e}"))
    }

    #[test]
    fn test_tahap304_v2_transient_xpc_eof_triggers_single_reconnect_and_succeeds() {
        for transient in [
            "pasteboard PULL RPC failed: xpc error: XPC root recv read err: failed to fill whole buffer",
            "UnexpectedEof",
            "unexpected eof",
            "ConnectionReset by peer",
            "connection reset",
            "BrokenPipe",
            "broken pipe",
            "RemoteXPC peer sent HTTP/2 GOAWAY",
            "RST_STREAM received",
            "RemoteXPC peer reset stream 1",
            "pasteboard PULL timeout after 3000ms",
            "stream frame read EOF",
        ] {
            assert!(
                is_transient_xpc_transport_error(transient),
                "expected transient transport error for: {transient}"
            );
        }
        for non_transient in [
            "pasteboardservice error code=403",
            "Clipboard text exceeds 2097152 byte limit",
            "pasteboardservice unsupported on active session",
            "invalid RemoteXPC wrapper magic",
        ] {
            assert!(
                !is_transient_xpc_transport_error(non_transient),
                "expected non-transient error for: {non_transient}"
            );
        }

        // Sub-test 1: PULL hits idle EOF on conn #1, silently reconnects once to conn #2 and succeeds.
        let (addr1, acc1, srv1) = spawn_loopback_pasteboard_server(vec!["eof", "pull_ok"]);
        let snap1 = tokio::block_on_future(async move {
            let mut pool = PooledXpcClient::new();
            let res = pool
                .pull_with_reconnect_once(
                    PasteboardPullPolicy::PromiseSecondary,
                    Duration::from_secs(2),
                    Duration::from_secs(2),
                    |_| connect_loopback_xpc(addr1),
                    || false,
                )
                .await;
            assert!(pool.client.is_some());
            res
        })
        .unwrap();
        assert_eq!(acc1.load(Ordering::SeqCst), 2);
        assert_eq!(snap1.change_id.as_ref().map(|c| c.change_count), Some(77));
        assert_eq!(snap1.payload, Some(PasteboardPayload::Text("reconnected-ok".into())));
        let _ = srv1.join();

        // Sub-test 2: SET hits idle EOF on conn #1, silently reconnects once to conn #2 and succeeds.
        let (addr2, acc2, srv2) = spawn_loopback_pasteboard_server(vec!["eof", "set_ok"]);
        let cid2 = tokio::block_on_future(async move {
            let mut pool = PooledXpcClient::new();
            let payload = PasteboardPayload::Text("set-retry-ok".into());
            pool.set_with_reconnect_once(
                &payload,
                Some(Duration::from_millis(PASTEBOARD_CMD_V_TOTAL_BUDGET_MS)),
                |_| connect_loopback_xpc(addr2),
                || false,
            )
            .await
        })
        .unwrap();
        assert_eq!(acc2.load(Ordering::SeqCst), 2);
        assert_eq!(cid2.as_ref().map(|c| c.change_count), Some(78));
        let _ = srv2.join();

        // Sub-test 3: Double EOF stops cleanly after exact 1x reconnect (never infinite loops).
        let (addr3, acc3, srv3) = spawn_loopback_pasteboard_server(vec!["eof", "eof"]);
        let err3 = tokio::block_on_future(async move {
            let mut pool = PooledXpcClient::new();
            let res = pool
                .pull_with_reconnect_once(
                    PasteboardPullPolicy::AllPromised,
                    Duration::from_secs(2),
                    Duration::from_secs(2),
                    |_| connect_loopback_xpc(addr3),
                    || false,
                )
                .await;
            assert!(pool.client.is_none());
            res
        });
        assert!(err3.is_err());
        assert_eq!(acc3.load(Ordering::SeqCst), 2);
        let _ = srv3.join();

        // Sub-test 4: Shutdown flag blocks retry cleanly after conn #1 fails.
        let (addr4, acc4, srv4) = spawn_loopback_pasteboard_server(vec!["eof"]);
        let stop_checks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let stop_checks_c = Arc::clone(&stop_checks);
        let err4 = tokio::block_on_future(async move {
            let mut pool = PooledXpcClient::new();
            pool.pull_with_reconnect_once(
                PasteboardPullPolicy::AllPromised,
                Duration::from_secs(2),
                Duration::from_secs(2),
                |_| connect_loopback_xpc(addr4),
                move || stop_checks_c.fetch_add(1, Ordering::SeqCst) >= 1,
            )
            .await
        });
        assert!(err4.is_err());
        assert_eq!(acc4.load(Ordering::SeqCst), 1);
        let _ = srv4.join();
    }

    #[test]
    fn test_tahap304_v2_sticky_error_recovers_to_active_after_successful_op() {
        let mut health = PasteboardWorkerHealth::new();
        assert_eq!(health.consecutive_poll_failures(), 0);
        assert!(!health.is_degraded());

        // 1st transient background poll failure stays silent so UI does not flash yellow.
        assert!(!health.on_background_poll_failure());
        assert_eq!(health.consecutive_poll_failures(), 1);
        assert!(!health.is_degraded());

        // 2nd consecutive background failure surfaces degraded state once.
        assert!(health.on_background_poll_failure());
        assert_eq!(health.consecutive_poll_failures(), 2);
        assert!(health.is_degraded());

        // A single successful PULL/SET clears consecutive counter and signals active recovery.
        assert!(health.on_success());
        assert_eq!(health.consecutive_poll_failures(), 0);
        assert!(!health.is_degraded());

        // Subsequent successes do not report spurious recovery transitions.
        assert!(!health.on_success());

        // Explicit Cmd+C/SET failure marks degraded, and next success recovers cleanly.
        assert!(health.on_explicit_failure());
        assert!(health.is_degraded());
        assert!(health.on_success());
        assert!(!health.is_degraded());
        assert_eq!(health.consecutive_poll_failures(), 0);
    }

    #[test]
    fn test_tahap305_public_url_raw_utf8_decodes_to_text_payload() {
        let link = "https://www.instagram.com/reel/example123/";
        let reply = XpcObject::Dictionary(vec![
            ("command".into(), XpcObject::String("PULL_REPLY".into())),
            (
                "pasteboard".into(),
                XpcObject::Dictionary(vec![
                    (
                        "metadata".into(),
                        XpcObject::Dictionary(vec![("changeCount".into(), XpcObject::Uint64(101))]),
                    ),
                    (
                        "items".into(),
                        XpcObject::Array(vec![XpcObject::Dictionary(vec![
                            (
                                "types".into(),
                                XpcObject::Array(vec![
                                    XpcObject::String("public.url-name".into()),
                                    XpcObject::String("dyn.ah62d4rv4ge81k3p2".into()),
                                    XpcObject::String(UTI_URL.into()),
                                ]),
                            ),
                            (
                                "data".into(),
                                XpcObject::Dictionary(vec![
                                    (
                                        "public.url-name".into(),
                                        XpcObject::Dictionary(vec![(
                                            "data".into(),
                                            XpcObject::Data(b"Instagram Reel Title".to_vec()),
                                        )]),
                                    ),
                                    (
                                        "dyn.ah62d4rv4ge81k3p2".into(),
                                        XpcObject::Dictionary(vec![(
                                            "data".into(),
                                            XpcObject::Data(b"opaque-metadata".to_vec()),
                                        )]),
                                    ),
                                    (
                                        UTI_URL.into(),
                                        XpcObject::Dictionary(vec![(
                                            "data".into(),
                                            XpcObject::Data(link.as_bytes().to_vec()),
                                        )]),
                                    ),
                                ]),
                            ),
                        ])]),
                    ),
                ]),
            ),
        ]);

        let snap = parse_pasteboard_reply(&reply).unwrap();
        assert_eq!(
            snap.payload,
            Some(PasteboardPayload::Text(link.to_string()))
        );
        assert_eq!(snap.skipped_uti_summary, None);
    }

    #[test]
    fn test_tahap305_public_url_bplist_and_xml_plist_decodes_cleanly() {
        // (a) Apple bplist00 Array [url, base]
        let arr_val = plist::Value::Array(vec![
            plist::Value::String("https://www.threads.net/@user/post/abc\0".into()),
            plist::Value::String(String::new()),
        ]);
        let bplist_arr = plist::to_bytes_bplist00(&arr_val).unwrap();
        assert_eq!(
            decode_ios_url_payload(&bplist_arr),
            Some("https://www.threads.net/@user/post/abc".to_string())
        );

        // (b) bplist00 NSKeyedArchiver with $objects (NS.relative + NS.base)
        let mut top = plist::Dictionary::new();
        top.insert("root".into(), plist::Value::Integer(plist::Integer::Unsigned(1)));
        let mut ns_url_obj = plist::Dictionary::new();
        ns_url_obj.insert("NS.relative".into(), plist::Value::Integer(plist::Integer::Unsigned(2)));
        ns_url_obj.insert("NS.base".into(), plist::Value::Integer(plist::Integer::Unsigned(3)));
        let mut base_url_obj = plist::Dictionary::new();
        base_url_obj.insert("NS.relative".into(), plist::Value::Integer(plist::Integer::Unsigned(4)));
        let mut ka_root = plist::Dictionary::new();
        ka_root.insert("$archiver".into(), plist::Value::String("NSKeyedArchiver".into()));
        ka_root.insert("$version".into(), plist::Value::Integer(plist::Integer::Unsigned(100_000)));
        ka_root.insert("$top".into(), plist::Value::Dictionary(top));
        ka_root.insert(
            "$objects".into(),
            plist::Value::Array(vec![
                plist::Value::String("$null".into()),
                plist::Value::Dictionary(ns_url_obj),
                plist::Value::String("/reel/xyz123".into()),
                plist::Value::Dictionary(base_url_obj),
                plist::Value::String("https://www.instagram.com/explore/".into()),
            ]),
        );
        let bplist_ka = plist::to_bytes_bplist00(&plist::Value::Dictionary(ka_root)).unwrap();
        assert_eq!(
            decode_ios_url_payload(&bplist_ka),
            Some("https://www.instagram.com/reel/xyz123".to_string())
        );

        // (c) XML plist array
        let xml_plist = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
            <plist version=\"1.0\"><array>\
            <string>https://youtu.be/dQw4w9WgXcQ</string>\
            <string></string>\
            </array></plist>\0\0";
        assert_eq!(
            decode_ios_url_payload(xml_plist),
            Some("https://youtu.be/dQw4w9WgXcQ".to_string())
        );
    }

    #[test]
    fn test_tahap305_fallback_text_utis_and_utf16_bom_decode_cleanly() {
        let mut le_bom = vec![0xFFu8, 0xFEu8];
        for unit in "Halo UTF16LE \u{1F680}\0".encode_utf16() {
            le_bom.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(
            decode_utf16_text_payload(&le_bom),
            Some("Halo UTF16LE \u{1F680}".to_string())
        );

        let mut be_bom = vec![0xFEu8, 0xFFu8];
        for unit in "Halo UTF16BE".encode_utf16() {
            be_bom.extend_from_slice(&unit.to_be_bytes());
        }
        assert_eq!(
            decode_utf16_text_payload(&be_bom),
            Some("Halo UTF16BE".to_string())
        );

        // Fallback text UTIs + fallthrough when public.utf8-plain-text holds only U+FFFC / nul.
        let reply_fallthrough = XpcObject::Dictionary(vec![(
            "pasteboard".into(),
            XpcObject::Dictionary(vec![(
                "items".into(),
                XpcObject::Array(vec![XpcObject::Dictionary(vec![(
                    "data".into(),
                    XpcObject::Dictionary(vec![
                        (
                            UTI_UTF8_PLAIN_TEXT.into(),
                            XpcObject::Dictionary(vec![(
                                "data".into(),
                                XpcObject::Data("\u{FFFC} \0".as_bytes().to_vec()),
                            )]),
                        ),
                        (
                            UTI_URL.into(),
                            XpcObject::Dictionary(vec![(
                                "data".into(),
                                XpcObject::Data(b"https://x.com/example/status/1".to_vec()),
                            )]),
                        ),
                    ]),
                )])]),
            )]),
        )]);
        let snap1 = parse_pasteboard_reply(&reply_fallthrough).unwrap();
        assert_eq!(
            snap1.payload,
            Some(PasteboardPayload::Text(
                "https://x.com/example/status/1".to_string()
            ))
        );

        let reply_utf16_ext = XpcObject::Dictionary(vec![(
            "pasteboard".into(),
            XpcObject::Dictionary(vec![(
                "items".into(),
                XpcObject::Array(vec![XpcObject::Dictionary(vec![(
                    "data".into(),
                    XpcObject::Dictionary(vec![(
                        UTI_UTF16_EXTERNAL_PLAIN_TEXT.into(),
                        XpcObject::Dictionary(vec![("data".into(), XpcObject::Data(le_bom))]),
                    )]),
                )])]),
            )]),
        )]);
        let snap2 = parse_pasteboard_reply(&reply_utf16_ext).unwrap();
        assert_eq!(
            snap2.payload,
            Some(PasteboardPayload::Text("Halo UTF16LE \u{1F680}".to_string()))
        );

        // Skipped summary reports sanitized UTI names + sizes only (zero payload content leak).
        let secret_marker = "SECRET_UNSUPPORTED_TEXT_TOKEN";
        let reply_unsupported = XpcObject::Dictionary(vec![(
            "pasteboard".into(),
            XpcObject::Dictionary(vec![(
                "items".into(),
                XpcObject::Array(vec![XpcObject::Dictionary(vec![(
                    "data".into(),
                    XpcObject::Dictionary(vec![(
                        "dyn.custom".into(),
                        XpcObject::Dictionary(vec![(
                            "data".into(),
                            XpcObject::Data(secret_marker.as_bytes().to_vec()),
                        )]),
                    )]),
                )])]),
            )]),
        )]);
        let snap3 = parse_pasteboard_reply(&reply_unsupported).unwrap();
        assert_eq!(snap3.payload, None);
        let summary = snap3.skipped_uti_summary.unwrap();
        assert!(summary.contains("dyn.custom("));
        assert!(!summary.contains(secret_marker));
    }

    fn send_pull_reply_frame(sock: &mut std::net::TcpStream, pasteboard: XpcObject) {
        let reply = XpcObject::Dictionary(vec![
            ("command".into(), XpcObject::String("PULL_REPLY".into())),
            ("pasteboard".into(), pasteboard),
        ]);
        let rep_bytes = build_xpc_wrapper(
            XPC_FLAG_ALWAYS_SET | XPC_FLAG_DATA_PRESENT | XPC_FLAG_REPLY,
            1,
            Some(&reply),
        );
        let _ = std::io::Write::write_all(sock, &build_h2_frame(0, 0, 3, &rep_bytes));
        let _ = std::io::Write::flush(sock);
    }

    #[test]
    fn test_tahap305_multi_item_promised_url_resolves_and_file_url_rejected() {
        // 1. Rejection of public.file-url, file:// inside public.url, and com.apple.webarchive.
        let reply_file_url = XpcObject::Dictionary(vec![(
            "pasteboard".into(),
            XpcObject::Dictionary(vec![(
                "items".into(),
                XpcObject::Array(vec![XpcObject::Dictionary(vec![(
                    "data".into(),
                    XpcObject::Dictionary(vec![
                        (
                            UTI_FILE_URL.into(),
                            XpcObject::Dictionary(vec![(
                                "data".into(),
                                XpcObject::Data(
                                    b"file:///var/mobile/Media/DCIM/IMG_0001.JPG".to_vec(),
                                ),
                            )]),
                        ),
                        (
                            UTI_URL.into(),
                            XpcObject::Dictionary(vec![(
                                "data".into(),
                                XpcObject::Data(b"FILE:///var/mobile/secret.txt".to_vec()),
                            )]),
                        ),
                    ]),
                )])]),
            )]),
        )]);
        let blocked_snap = parse_pasteboard_reply(&reply_file_url).unwrap();
        assert_eq!(blocked_snap.payload, None);
        assert!(blocked_snap.promised_supported_utis.is_empty());
        assert!(blocked_snap.skipped_uti_summary.is_some());

        // When public.jpeg + public.file-url coexist, Group 1 image wins.
        let reply_img_with_file = XpcObject::Dictionary(vec![(
            "pasteboard".into(),
            XpcObject::Dictionary(vec![(
                "items".into(),
                XpcObject::Array(vec![XpcObject::Dictionary(vec![(
                    "data".into(),
                    XpcObject::Dictionary(vec![
                        (
                            UTI_FILE_URL.into(),
                            XpcObject::Dictionary(vec![(
                                "data".into(),
                                XpcObject::Data(b"file:///var/mobile/IMG.JPG".to_vec()),
                            )]),
                        ),
                        (
                            UTI_JPEG.into(),
                            XpcObject::Dictionary(vec![(
                                "data".into(),
                                XpcObject::Data(b"\xFF\xD8\xFF\xE0JPEG".to_vec()),
                            )]),
                        ),
                    ]),
                )])]),
            )]),
        )]);
        let img_snap = parse_pasteboard_reply(&reply_img_with_file).unwrap();
        assert_eq!(
            img_snap.payload,
            Some(PasteboardPayload::Image {
                uti: UTI_JPEG.to_string(),
                bytes: b"\xFF\xD8\xFF\xE0JPEG".to_vec(),
            })
        );

        // 2. Multi-item + promised public.url resolved by secondary AllResolved RPC over loopback.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let pull_rpc_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let rpc_cnt_c = Arc::clone(&pull_rpc_count);
        let url_bplist = plist::to_bytes_bplist00(&plist::Value::Array(vec![
            plist::Value::String("https://www.instagram.com/p/promised999/".into()),
            plist::Value::String(String::new()),
        ]))
        .unwrap();

        let srv = std::thread::spawn(move || {
            let Ok((mut sock, _)) = listener.accept() else {
                return;
            };
            let _ = sock.set_read_timeout(Some(Duration::from_secs(3)));
            let mut preface = [0u8; 24];
            if std::io::Read::read_exact(&mut sock, &mut preface).is_err() {
                return;
            }
            let _ = std::io::Write::write_all(&mut sock, &build_h2_frame(4, 0, 0, &[]));
            let _ = std::io::Write::flush(&mut sock);
            let mut acc_stream1 = Vec::new();
            'srv_loop: loop {
                let mut hdr = [0u8; 9];
                if std::io::Read::read_exact(&mut sock, &mut hdr).is_err() {
                    break;
                }
                let flen = ((hdr[0] as usize) << 16) | ((hdr[1] as usize) << 8) | (hdr[2] as usize);
                let ftype = hdr[3];
                let flags = hdr[4];
                let sid = u32::from_be_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) & 0x7FFF_FFFF;
                let mut body = vec![0u8; flen];
                if flen > 0 && std::io::Read::read_exact(&mut sock, &mut body).is_err() {
                    break;
                }
                if ftype == 4 && (flags & 0x01) == 0 {
                    let _ = std::io::Write::write_all(&mut sock, &build_h2_frame(4, 1, 0, &[]));
                    let _ = std::io::Write::flush(&mut sock);
                } else if ftype == 0 {
                    if sid == 1 {
                        acc_stream1.extend_from_slice(&body);
                    }
                    if flen > 0 {
                        let inc = (flen as u32).to_be_bytes();
                        let _ = std::io::Write::write_all(&mut sock, &build_h2_frame(8, 0, 0, &inc));
                        let _ = std::io::Write::write_all(&mut sock, &build_h2_frame(8, 0, sid, &inc));
                        let _ = std::io::Write::flush(&mut sock);
                    }
                    while acc_stream1.len() >= 24 {
                        let sz = u64::from_le_bytes([
                            acc_stream1[8],
                            acc_stream1[9],
                            acc_stream1[10],
                            acc_stream1[11],
                            acc_stream1[12],
                            acc_stream1[13],
                            acc_stream1[14],
                            acc_stream1[15],
                        ]) as usize;
                        if acc_stream1.len() < 24 + sz {
                            break;
                        }
                        let pkt = acc_stream1[..24 + sz].to_vec();
                        acc_stream1.drain(..24 + sz);
                        if sz < 12 {
                            continue;
                        }
                        let mut off = 32usize;
                        if let Some(obj) = decode_xpc_object(&pkt, &mut off) {
                            if obj.dict_get("command").and_then(XpcObject::as_str) == Some("PULL") {
                                let idx = rpc_cnt_c.fetch_add(1, Ordering::SeqCst);
                                let policy_dict = obj.dict_get("dataPolicy");
                                if idx == 0 {
                                    assert!(policy_dict
                                        .and_then(|d| d.dict_get("promiseSecondary"))
                                        .is_some());
                                    // item[0]: metadata only; item[1]: promised public.url in representations
                                    let pb = XpcObject::Dictionary(vec![
                                        (
                                            "metadata".into(),
                                            XpcObject::Dictionary(vec![(
                                                "changeCount".into(),
                                                XpcObject::Uint64(505),
                                            )]),
                                        ),
                                        (
                                            "items".into(),
                                            XpcObject::Array(vec![
                                                XpcObject::Dictionary(vec![(
                                                    "data".into(),
                                                    XpcObject::Dictionary(vec![(
                                                        "com.apple.linkpresentation.metadata".into(),
                                                        XpcObject::Dictionary(vec![(
                                                            "data".into(),
                                                            XpcObject::Data(b"meta".to_vec()),
                                                        )]),
                                                    )]),
                                                )]),
                                                XpcObject::Dictionary(vec![(
                                                    "representations".into(),
                                                    XpcObject::Array(vec![XpcObject::Dictionary(vec![
                                                        (
                                                            "typeIdentifier".into(),
                                                            XpcObject::String(UTI_URL.into()),
                                                        ),
                                                        ("promised".into(), XpcObject::Bool(true)),
                                                    ])]),
                                                )]),
                                            ]),
                                        ),
                                    ]);
                                    send_pull_reply_frame(&mut sock, pb);
                                } else {
                                    assert!(policy_dict
                                        .and_then(|d| d.dict_get("allResolved"))
                                        .is_some());
                                    let pb = XpcObject::Dictionary(vec![
                                        (
                                            "metadata".into(),
                                            XpcObject::Dictionary(vec![(
                                                "changeCount".into(),
                                                XpcObject::Uint64(505),
                                            )]),
                                        ),
                                        (
                                            "items".into(),
                                            XpcObject::Array(vec![
                                                XpcObject::Dictionary(vec![(
                                                    "data".into(),
                                                    XpcObject::Dictionary(vec![(
                                                        "public.url-name".into(),
                                                        XpcObject::Dictionary(vec![(
                                                            "data".into(),
                                                            XpcObject::Data(b"Post".to_vec()),
                                                        )]),
                                                    )]),
                                                )]),
                                                XpcObject::Dictionary(vec![(
                                                    "representations".into(),
                                                    XpcObject::Array(vec![XpcObject::Dictionary(vec![
                                                        (
                                                            "typeIdentifier".into(),
                                                            XpcObject::String(UTI_URL.into()),
                                                        ),
                                                        (
                                                            "data".into(),
                                                            XpcObject::Data(url_bplist.clone()),
                                                        ),
                                                    ])]),
                                                )]),
                                            ]),
                                        ),
                                    ]);
                                    send_pull_reply_frame(&mut sock, pb);
                                    break 'srv_loop;
                                }
                            }
                        }
                    }
                }
            }
        });

        let resolved_snap = tokio::block_on_future(async move {
            let mut pool = PooledXpcClient::new();
            pool.pull_resolved_with_reconnect_once(
                Duration::from_secs(2),
                Duration::from_secs(2),
                |_| connect_loopback_xpc(addr),
                || false,
            )
            .await
        })
        .unwrap();
        assert_eq!(pull_rpc_count.load(Ordering::SeqCst), 2);
        assert_eq!(
            resolved_snap.payload,
            Some(PasteboardPayload::Text(
                "https://www.instagram.com/p/promised999/".to_string()
            ))
        );
        let _ = srv.join();
    }
}
