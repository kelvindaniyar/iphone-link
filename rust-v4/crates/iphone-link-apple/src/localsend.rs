//! Native Rust LocalSend Protocol v2.1 / v2.2 Drag-and-Drop Sender (Tahap 300 / 301).
//!
//! Zero external crates, zero PC LocalSend installation required, zero RAM blowup:
//! streams files in 64 KiB chunks directly to iPhone / PC LocalSend over verified
//! private LAN IPv4 addresses via Pure-Rust TLS 1.3 (RFC 8446) + Direct Windows
//! Schannel SSPI TLS 1.2 fallback + Pure-Rust HTTP/1.1, with fast 3-tier /24 LAN
//! subnet discovery, optional PIN support (HTTP 401), instant TcpStream::shutdown
//! cancellation, and real self-signed TLS 1.3 loopback tests.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, OnceLock, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Number, Value};

pub const LOCALSEND_DEFAULT_PORT: u16 = 53317;
pub const LOCALSEND_MULTICAST_ADDR: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 167);
pub const LOCALSEND_MAX_DROP_FILES: usize = 500;
pub const LOCALSEND_UPLOAD_CHUNK_BYTES: usize = 128 * 1024;
pub const LOCALSEND_PROGRESS_EMIT_BYTES: u64 = 256 * 1024;
pub const LOCALSEND_PROGRESS_EMIT_INTERVAL_MS: u64 = 120;
pub const LOCALSEND_SPEED_SAMPLE_MIN_MS: u64 = 80;
pub const LOCALSEND_MAX_CONCURRENT_RX_CONNS: usize = 4;
pub const LOCALSEND_OFFER_TIMEOUT_SECS: u64 = 60;
pub const LOCALSEND_INFO_TIMEOUT_MS: u32 = 2_500;
pub const LOCALSEND_CONNECT_PROBE_TIMEOUT_MS: u32 = 800;
pub const LOCALSEND_SUBNET_TCP_TIMEOUT_MS: u32 = 250;
pub const LOCALSEND_SUBNET_BUDGET_MS: u64 = 3_500;
pub const LOCALSEND_SUBNET_WORKERS: usize = 36;
pub const LOCALSEND_MAX_SUBNET_IFACES: usize = 2;
pub const LOCALSEND_PREPARE_TIMEOUT_MS: u32 = 75_000;
pub const LOCALSEND_UPLOAD_TIMEOUT_MS: u32 = 60_000;
pub const LOCALSEND_CANCEL_TIMEOUT_MS: u32 = 2_000;
pub const LOCALSEND_MULTICAST_DISCOVER_MS: u64 = 1_200;
pub const LOCALSEND_MAX_PROBE_CANDIDATES: usize = 6;
pub const LOCALSEND_MAX_JSON_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
pub const LOCALSEND_MAX_ACK_RESPONSE_BYTES: usize = 64 * 1024;

pub const SECURITY_FLAG_IGNORE_UNKNOWN_CA: u32 = 0x0100;
pub const SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE: u32 = 0x0200;
pub const SECURITY_FLAG_IGNORE_CERT_CN_INVALID: u32 = 0x1000;
pub const SECURITY_FLAG_IGNORE_CERT_DATE_INVALID: u32 = 0x2000;
pub const LAN_SELF_SIGNED_TLS_FLAGS_MASK: u32 = SECURITY_FLAG_IGNORE_UNKNOWN_CA
    | SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE
    | SECURITY_FLAG_IGNORE_CERT_CN_INVALID
    | SECURITY_FLAG_IGNORE_CERT_DATE_INVALID;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalSendProtocol {
    Https,
    Http,
}

impl LocalSendProtocol {
    pub fn as_str(self) -> &'static str {
        match self {
            LocalSendProtocol::Https => "https",
            LocalSendProtocol::Http => "http",
        }
    }

    pub fn is_https(self) -> bool {
        matches!(self, LocalSendProtocol::Https)
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("http") {
            LocalSendProtocol::Http
        } else {
            LocalSendProtocol::Https
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSendPeer {
    pub alias: String,
    pub ip: Ipv4Addr,
    pub port: u16,
    pub protocol: LocalSendProtocol,
    pub device_model: String,
    pub device_type: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSendUploadFile {
    pub id: String,
    pub local_path: PathBuf,
    pub file_name: String,
    pub size: u64,
    pub mime_type: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalSendPrepareResult {
    Ok {
        session_id: String,
        file_tokens: BTreeMap<String, String>,
    },
    QuickFinished204,
    PinRequired401,
    Rejected403,
    Busy409,
    RateLimited429,
    ServerError(u32, String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalSendTransferDirection {
    Sending,
    Receiving,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocalSendTransferProgress {
    pub direction: LocalSendTransferDirection,
    pub peer_alias: String,
    pub file_index: usize,
    pub file_count: usize,
    pub current_file: String,
    pub bytes_transferred: u64,
    pub total_bytes: u64,
    pub percent: f32,
    pub speed_bytes_per_sec: u64,
    pub eta_secs: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalSendReceiverStatus {
    Active { port: u16, alias: String },
    Stopped,
    PortInUse { port: u16 },
    Error(String),
}

/// Smoothed Exponential Moving Average (`alpha = 0.25`) transfer speed and ETA calculator
/// with zero-division and synthetic clock safety guards.
pub struct LocalSendSpeedTracker {
    started_at: Instant,
    last_sample_at: Instant,
    last_sample_bytes: u64,
    ema_bps: f64,
}

impl Default for LocalSendSpeedTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalSendSpeedTracker {
    pub fn new() -> Self {
        Self::new_at(Instant::now())
    }

    pub fn new_at(now: Instant) -> Self {
        Self {
            started_at: now,
            last_sample_at: now,
            last_sample_bytes: 0,
            ema_bps: 0.0,
        }
    }

    pub fn record(&mut self, bytes_done: u64, total_bytes: u64) -> (u64, Option<u64>) {
        self.record_at(bytes_done, total_bytes, Instant::now())
    }

    pub fn record_at(
        &mut self,
        bytes_done: u64,
        total_bytes: u64,
        now: Instant,
    ) -> (u64, Option<u64>) {
        let sample_dt = now.saturating_duration_since(self.last_sample_at);
        if sample_dt >= Duration::from_millis(LOCALSEND_SPEED_SAMPLE_MIN_MS) {
            let delta = bytes_done.saturating_sub(self.last_sample_bytes) as f64;
            let secs = sample_dt.as_secs_f64();
            if secs > 0.0 && delta >= 0.0 {
                let inst = delta / secs;
                self.ema_bps = if self.ema_bps <= 0.0 {
                    inst
                } else {
                    0.25 * inst + 0.75 * self.ema_bps
                };
            }
            self.last_sample_at = now;
            self.last_sample_bytes = bytes_done;
        }

        let total_dt = now.saturating_duration_since(self.started_at).as_secs_f64();
        let speed = if self.ema_bps >= 1.0 {
            self.ema_bps.round() as u64
        } else if total_dt >= 0.01 && bytes_done > 0 {
            ((bytes_done as f64) / total_dt).round() as u64
        } else {
            0
        };

        let eta = if total_bytes > 0 && bytes_done >= total_bytes {
            Some(0)
        } else if speed == 0 || bytes_done >= total_bytes {
            None
        } else {
            Some(total_bytes.saturating_sub(bytes_done).div_ceil(speed))
        };
        (speed, eta)
    }

    pub fn compute_percent(bytes_done: u64, total_bytes: u64) -> f32 {
        if total_bytes == 0 {
            100.0
        } else {
            ((bytes_done as f64 / total_bytes as f64) * 100.0).clamp(0.0, 100.0) as f32
        }
    }

    pub fn should_emit_progress(
        last_emit_at: Instant,
        now: Instant,
        bytes_done: u64,
        total_bytes: u64,
        force: bool,
    ) -> bool {
        force
            || bytes_done == 0
            || (total_bytes > 0 && bytes_done >= total_bytes)
            || now.saturating_duration_since(last_emit_at)
                >= Duration::from_millis(LOCALSEND_PROGRESS_EMIT_INTERVAL_MS)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LocalSendProgressEvent {
    Discovering,
    SelectPeer {
        peers: Vec<LocalSendPeer>,
    },
    WaitingAccept {
        peer_alias: String,
        file_count: usize,
        total_bytes: u64,
    },
    PinRequired {
        peer: LocalSendPeer,
        message: String,
    },
    Uploading {
        peer_alias: String,
        file_index: usize,
        file_count: usize,
        current_file: String,
        bytes_sent: u64,
        total_bytes: u64,
        speed_bytes_per_sec: u64,
        eta_secs: Option<u64>,
    },
    Done {
        peer_alias: String,
        files_sent: usize,
        total_bytes: u64,
    },
    IncomingOffer {
        session_id: String,
        peer_alias: String,
        peer_model: String,
        file_count: usize,
        total_bytes: u64,
        preview_names: Vec<String>,
    },
    Receiving(LocalSendTransferProgress),
    ReceiveDone {
        peer_alias: String,
        files_received: usize,
        total_bytes: u64,
        saved_names: Vec<String>,
    },
    ReceiverStatusChanged(LocalSendReceiverStatus),
    Cancelled {
        message: String,
    },
    ScanCompleted {
        peers: Vec<LocalSendPeer>,
        error: Option<String>,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalSendHttpErrorKind {
    PortClosed12029,
    Timeout12002,
    HostUnreachable12007,
    TlsFallbackCandidate,
    Cancelled,
    Other(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalSendTransportError {
    ConnectionRefused,
    Timeout,
    HostUnreachable,
    TlsHandshakeFailed {
        stage: &'static str,
        detail: String,
    },
    TlsAlert(u8),
    InvalidHttpResponse {
        detail: String,
    },
    ResponseTooLarge,
    Cancelled,
    IoError(i32),
}

impl fmt::Display for LocalSendTransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConnectionRefused => write!(f, "TCP 53317 refused"),
            Self::Timeout => write!(f, "timeout"),
            Self::HostUnreachable => write!(f, "network unreachable"),
            Self::TlsHandshakeFailed { stage, detail } => write!(f, "TLS {stage}: {detail}"),
            Self::TlsAlert(code) => write!(f, "TLS alert {code}"),
            Self::InvalidHttpResponse { detail } => write!(f, "invalid HTTP ({detail})"),
            Self::ResponseTooLarge => write!(f, "response too large"),
            Self::Cancelled => write!(f, "cancelled"),
            Self::IoError(os_code) => write!(f, "socket io error {os_code}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalSendDiagError {
    NotPrivateLan,
    Cancelled,
    WinHttp {
        code: u32,
        stage: &'static str,
        scheme: &'static str,
    },
    Transport {
        scheme: &'static str,
        stage: &'static str,
        err: LocalSendTransportError,
    },
    DualSchemeFailed {
        stage: &'static str,
        https_err: Box<LocalSendTransportError>,
        http_err: Box<LocalSendTransportError>,
    },
    HttpRejected {
        status: u32,
        endpoint: &'static str,
    },
    NoPeerFoundOnLan {
        probed_count: usize,
        last_error: Option<Box<LocalSendDiagError>>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanInterfaceCandidate {
    pub ip: Ipv4Addr,
    pub prefix_len: u8,
    pub if_type: u32,
    pub is_up: bool,
    pub friendly_hint_virtual: bool,
}

/// Thread-safe abort slot storing the active `Arc<TcpStream>` so UI cancellation
/// immediately shuts down blocking sockets while safely releasing ownership on Drop.
#[derive(Clone, Default)]
pub struct ActiveRequestAbortSlot {
    inner: Arc<Mutex<Option<Arc<TcpStream>>>>,
}

impl ActiveRequestAbortSlot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn install(&self, stream: Arc<TcpStream>) {
        match self.inner.lock() {
            Ok(mut guard) => {
                *guard = Some(stream);
            }
            Err(poisoned) => {
                *poisoned.into_inner() = Some(stream);
            }
        }
    }

    pub fn clear(&self) {
        let taken = match self.inner.lock() {
            Ok(mut guard) => guard.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        drop(taken);
    }

    pub fn abort(&self) {
        let taken = match self.inner.lock() {
            Ok(mut guard) => guard.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        if let Some(stream) = taken {
            #[cfg(windows)]
            {
                use std::os::windows::io::AsRawSocket;
                type FnCancelIoEx = unsafe extern "system" fn(*mut c_void, *const c_void) -> i32;
                // SAFETY: dynamically loads `CancelIoEx` from `kernel32.dll` and cancels any pending
                // synchronous/overlapped I/O on the live socket owned by `stream` without closing its handle.
                unsafe {
                    if let Some(cancel_io_ex) =
                        win_dll_loader::load_dll_proc::<FnCancelIoEx>("kernel32.dll", b"CancelIoEx\0")
                    {
                        let _ = cancel_io_ex(stream.as_raw_socket() as usize as *mut c_void, ptr::null());
                    }
                }
            }
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

struct RequestSlotGuard<'a> {
    slot: &'a ActiveRequestAbortSlot,
}

impl<'a> RequestSlotGuard<'a> {
    fn new(slot: &'a ActiveRequestAbortSlot) -> Self {
        Self { slot }
    }
}

impl Drop for RequestSlotGuard<'_> {
    fn drop(&mut self) {
        self.slot.clear();
    }
}

/// Returns `true` strictly for RFC 1918 private LAN IPv4 ranges and RFC 3927 link-local.
/// Always rejects `127.0.0.1`, `0.0.0.0`, multicast, and public IPv4 addresses.
pub fn is_private_lan_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 10
        || (o[0] == 172 && (16..=31).contains(&o[1]))
        || (o[0] == 192 && o[1] == 168)
        || (o[0] == 169 && o[1] == 254)
}

/// Returns `true` when `ip` is permitted as a LocalSend destination on this build.
/// Loopback `127.0.0.1` is permitted ONLY during loopback unit tests.
pub fn is_allowed_localsend_target_ipv4(ip: Ipv4Addr) -> bool {
    is_private_lan_ipv4(ip)
        || (ip == Ipv4Addr::LOCALHOST
            && (cfg!(test) || crate::connection::is_loopback_only_test_mode()))
}

/// Returns `true` ONLY when HTTPS is enabled AND `ip` is a verified private LAN IPv4 address.
/// Never applies certificate bypass flags to public IPs or loopback addresses.
pub fn should_apply_lan_self_signed_tls_flags(ip: Ipv4Addr, use_https: bool) -> bool {
    use_https && is_private_lan_ipv4(ip)
}

/// Returns `true` when our custom LAN verifier is allowed to accept a LocalSend self-signed cert:
/// strictly RFC 1918 / link-local IPs in production, plus `127.0.0.1` ONLY in loopback test mode.
pub fn should_accept_localsend_self_signed_cert(ip: Ipv4Addr, use_https: bool) -> bool {
    use_https && is_allowed_localsend_target_ipv4(ip)
}

/// Parses an explicit IPv4 literal host (rejecting DNS names, public IPs, and multicast)
/// before initiating any WinHTTP connection.
pub fn validate_localsend_target_host(host: &str) -> Result<Ipv4Addr, String> {
    let trimmed = host.trim();
    let ip: Ipv4Addr = trimmed
        .parse()
        .map_err(|_| "Host LocalSend harus berupa alamat IPv4 LAN yang valid".to_string())?;
    if !is_allowed_localsend_target_ipv4(ip) {
        return Err("Alamat IP tujuan bukan jaringan LAN privat yang diizinkan".to_string());
    }
    Ok(ip)
}

fn der_encode_len(len: usize, out: &mut Vec<u8>) {
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xFF {
        out.push(0x81);
        out.push(len as u8);
    } else {
        out.push(0x82);
        out.push(((len >> 8) & 0xFF) as u8);
        out.push((len & 0xFF) as u8);
    }
}

fn der_tlv(tag: u8, val: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + val.len());
    out.push(tag);
    der_encode_len(val.len(), &mut out);
    out.extend_from_slice(val);
    out
}

fn der_seq(parts: &[&[u8]]) -> Vec<u8> {
    let total: usize = parts.iter().map(|p| p.len()).sum();
    let mut body = Vec::with_capacity(total);
    for p in parts {
        body.extend_from_slice(p);
    }
    der_tlv(0x30, &body)
}

fn unix_secs_to_utctime_bytes(unix_secs: u64) -> Vec<u8> {
    let days = (unix_secs / 86_400) as i64;
    let rem = (unix_secs % 86_400) as u32;
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let mut y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    let clamped_y = y.clamp(2025, 2049) as u64;
    format!("{:02}{:02}{:02}{:02}{:02}{:02}Z", clamped_y % 100, m, d, hh, mm, ss).into_bytes()
}

fn build_x509_extension(oid_tlv: &[u8], critical: bool, value_der: &[u8]) -> Vec<u8> {
    let oct = der_tlv(0x04, value_der);
    if critical {
        der_seq(&[oid_tlv, &[0x01, 0x01, 0xFF], &oct])
    } else {
        der_seq(&[oid_tlv, &oct])
    }
}

fn sha256_upper_hex(data: &[u8]) -> String {
    let digest = crate::win_cng::sha256(data);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02X}"));
    }
    out
}

#[cfg(windows)]
pub(crate) struct LocalSendClientIdentity {
    pub keypair: crate::win_cng::EcdsaP256KeyPair,
    pub cert_der: Vec<u8>,
    pub fingerprint: String,
}

#[cfg(windows)]
fn build_localsend_client_identity() -> Result<LocalSendClientIdentity, String> {
    let keypair = crate::win_cng::EcdsaP256KeyPair::generate()?;
    let mut serial = [0u8; 16];
    if crate::win_cng::fill_random(&mut serial).is_err() {
        let now_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(1);
        serial.copy_from_slice(&now_ns.to_be_bytes());
    }
    // Positive canonical DER INTEGER with non-zero MSB=0 bit-0=1 (no extra 0x00 needed)
    serial[0] = (serial[0] & 0x7F) | 0x01;

    let version_v3 = der_tlv(0xA0, &[0x02, 0x01, 0x02]);
    let serial_tlv = der_tlv(0x02, &serial);
    // ecdsa-with-SHA256 (1.2.840.10045.4.3.2) strictly WITHOUT NULL parameter per RFC 5758
    let sig_alg = der_seq(&[&[0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02]]);

    // Issuer & Subject: CN=LocalSend (neutral Zero-PII)
    let cn_oid = &[0x06u8, 0x03, 0x55, 0x04, 0x03];
    let cn_val = der_tlv(0x0C, b"LocalSend");
    let attr_tv = der_seq(&[cn_oid, &cn_val]);
    let rdn = der_tlv(0x31, &attr_tv);
    let name_dn = der_seq(&[&rdn]);

    let (nb_bytes, na_bytes) = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => {
            let now = d.as_secs();
            let nb = unix_secs_to_utctime_bytes(now.saturating_sub(86_400));
            let na = unix_secs_to_utctime_bytes(now.saturating_add(10 * 365 * 86_400));
            (nb, na)
        }
        Err(_) => (b"250101000000Z".to_vec(), b"351231235959Z".to_vec()),
    };
    let validity = der_seq(&[&der_tlv(0x17, &nb_bytes), &der_tlv(0x17, &na_bytes)]);

    // SubjectPublicKeyInfo: id-ecPublicKey (1.2.840.10045.2.1) + prime256v1 (1.2.840.10045.3.1.7)
    let ec_alg = der_seq(&[
        &[0x06, 0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01],
        &[0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07],
    ]);
    let mut pk_bits = Vec::with_capacity(66);
    pk_bits.push(0x00);
    pk_bits.extend_from_slice(keypair.public_key_sec1());
    let spki = der_seq(&[&ec_alg, &der_tlv(0x03, &pk_bits)]);

    // X.509 v3 Extensions: BasicConstraints(CA:FALSE), KeyUsage(digitalSignature), EKU(serverAuth+clientAuth)
    let ext_bc = build_x509_extension(&[0x06, 0x03, 0x55, 0x1D, 0x13], true, &[0x30, 0x00]);
    let ext_ku = build_x509_extension(&[0x06, 0x03, 0x55, 0x1D, 0x0F], true, &[0x03, 0x02, 0x07, 0x80]);
    let eku_seq = der_seq(&[
        &[0x06, 0x08, 0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01],
        &[0x06, 0x08, 0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x02],
    ]);
    let ext_eku = build_x509_extension(&[0x06, 0x03, 0x55, 0x1D, 0x25], false, &eku_seq);
    let exts_explicit = der_tlv(0xA3, &der_seq(&[&ext_bc, &ext_ku, &ext_eku]));

    let tbs = der_seq(&[
        &version_v3,
        &serial_tlv,
        &sig_alg,
        &name_dn,
        &validity,
        &name_dn,
        &spki,
        &exts_explicit,
    ]);
    let tbs_hash = crate::win_cng::sha256(&tbs);
    let sig_der = keypair.sign_sha256_der(&tbs_hash)?;
    let mut sig_bits = Vec::with_capacity(1 + sig_der.len());
    sig_bits.push(0x00);
    sig_bits.extend_from_slice(&sig_der);
    let cert_der = der_seq(&[&tbs, &sig_alg, &der_tlv(0x03, &sig_bits)]);
    let fingerprint = sha256_upper_hex(&cert_der);

    Ok(LocalSendClientIdentity {
        keypair,
        cert_der,
        fingerprint,
    })
}

#[cfg(windows)]
static LOCALSEND_CLIENT_IDENTITY: OnceLock<Result<LocalSendClientIdentity, String>> = OnceLock::new();

#[cfg(windows)]
pub(crate) fn localsend_client_identity() -> Result<&'static LocalSendClientIdentity, String> {
    match LOCALSEND_CLIENT_IDENTITY.get_or_init(build_localsend_client_identity) {
        Ok(id) => Ok(id),
        Err(e) => Err(e.clone()),
    }
}

/// Returns the 64-character uppercase hex SHA-256 fingerprint of the process mTLS client
/// X.509 certificate so JSON metadata in `/register`, `/prepare-upload`, and multicast matches mTLS.
pub fn generate_sender_fingerprint() -> String {
    #[cfg(windows)]
    if let Ok(identity) = localsend_client_identity() {
        return identity.fingerprint.clone();
    }
    let mut seed = [0u8; 32];
    if crate::win_cng::fill_random(&mut seed).is_err() {
        let now_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = u128::from(std::process::id());
        let a = now_ns.to_le_bytes();
        let b = (now_ns ^ pid.rotate_left(17)).to_le_bytes();
        seed[..16].copy_from_slice(&a);
        seed[16..].copy_from_slice(&b);
    }
    sha256_upper_hex(&seed)
}

/// Percent-encodes query components using RFC 3986 unreserved characters (`A-Za-z0-9-_.~`).
pub fn encode_query_component(raw: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(raw.len() + 8);
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

/// Constant-time byte-slice comparison for cryptographic tokens and HMAC verify tags.
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff: u8 = if a.len() == b.len() { 0 } else { 1 };
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Decodes `%XX` percent-encoded (and `+` -> space) HTTP query components into clean UTF-8.
pub fn decode_query_component(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let h1 = (bytes[i + 1] as char).to_digit(16);
            let h2 = (bytes[i + 2] as char).to_digit(16);
            if let (Some(a), Some(b)) = (h1, h2) {
                out.push(((a << 4) | b) as u8);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn is_windows_reserved_stem(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn truncate_filename_keeping_ext(name: &str, max_chars: usize) -> String {
    if name.chars().count() <= max_chars {
        return name.to_string();
    }
    if let Some(dot_idx) = name.rfind('.') {
        let ext = &name[dot_idx..];
        let ext_chars = ext.chars().count();
        if dot_idx > 0 && ext_chars <= 24 && ext_chars + 4 < max_chars {
            let stem_budget = max_chars - ext_chars;
            let stem_part: String = name[..dot_idx].chars().take(stem_budget).collect();
            return format!("{stem_part}{ext}");
        }
    }
    name.chars().take(max_chars).collect()
}

/// Strictly sanitizes untrusted incoming `fileName` values from remote LAN devices:
/// blocks traversal (`..`), UNC/drive prefixes, illegal Windows characters, trailing dots/spaces,
/// Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1-9`, `LPT1-9`), and caps length <= 180 chars.
pub fn sanitize_incoming_relative_file_name(raw: &str) -> Result<String, String> {
    if raw.contains('\0') {
        return Err("Nama file mengandung byte NUL ilegal".to_string());
    }
    let normalized = raw.trim().replace('\\', "/");
    if normalized.is_empty() {
        return Err("Nama file kosong".to_string());
    }
    if normalized.starts_with("//") {
        return Err("Path UNC tidak diizinkan".to_string());
    }
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err("Prefix drive Windows tidak diizinkan".to_string());
    }

    let mut clean_segments: Vec<String> = Vec::new();
    for raw_seg in normalized.trim_start_matches('/').split('/') {
        if raw_seg.is_empty() || raw_seg == "." {
            continue;
        }
        if raw_seg == ".." {
            return Err("Path traversal (..) tidak diizinkan".to_string());
        }
        if raw_seg.len() >= 2 && raw_seg.as_bytes()[1] == b':' && raw_seg.as_bytes()[0].is_ascii_alphabetic() {
            return Err("Prefix drive Windows tidak diizinkan".to_string());
        }
        let mut cleaned: String = raw_seg
            .chars()
            .map(|c| {
                if c <= '\x1F' || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        cleaned = cleaned.trim_end_matches(&['.', ' ']).to_string();
        if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
            continue;
        }
        let stem = cleaned.split('.').next().unwrap_or(cleaned.as_str());
        if is_windows_reserved_stem(stem) {
            cleaned = format!("_{cleaned}");
        }
        cleaned = truncate_filename_keeping_ext(&cleaned, 180);
        clean_segments.push(cleaned);
    }

    if clean_segments.is_empty() {
        return Err("Nama file tidak memiliki karakter valid".to_string());
    }
    Ok(clean_segments.join("/"))
}

/// Resolves MIME type by file extension for LocalSend metadata (`prepare-upload`).
pub fn resolve_mime_type(file_name: &str) -> &'static str {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "m4v" => "video/x-m4v",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "7z" => "application/x-7z-compressed",
        "txt" | "log" | "md" => "text/plain",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
}

/// Normalizes separators (`\` -> `/`), removes leading slashes, and rejects traversal (`..`)
/// or drive-letter prefixes so relative `fileName` values stay clean and Zero-PII.
pub fn sanitize_relative_file_name(rel: &str) -> Result<String, String> {
    let replaced = rel.replace('\\', "/");
    let trimmed = replaced.trim_start_matches('/');
    if trimmed.is_empty() {
        return Err("Nama file relatif kosong".to_string());
    }
    let mut parts = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains(':') {
            return Err("Path file relatif tidak valid".to_string());
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        return Err("Nama file relatif kosong".to_string());
    }
    Ok(parts.join("/"))
}

fn is_hidden_file_name(name: &str) -> bool {
    name.starts_with('.')
}

fn collect_dir_recursive(
    dir_path: &Path,
    rel_prefix: &str,
    out: &mut Vec<LocalSendUploadFile>,
    next_id: &mut usize,
) -> Result<(), String> {
    let entries = fs::read_dir(dir_path)
        .map_err(|_| "Sebagian folder tidak dapat dibaca saat menyiapkan kirim file".to_string())?;
    let mut sorted_paths: Vec<PathBuf> = Vec::new();
    for entry_res in entries {
        let Ok(entry) = entry_res else {
            continue;
        };
        sorted_paths.push(entry.path());
    }
    sorted_paths.sort();

    for child_path in sorted_paths {
        let Some(base_os) = child_path.file_name() else {
            continue;
        };
        let base_name = base_os.to_string_lossy();
        if is_hidden_file_name(&base_name) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&child_path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let rel_candidate = format!("{rel_prefix}/{base_name}");
        if meta.is_dir() {
            collect_dir_recursive(&child_path, &rel_candidate, out, next_id)?;
        } else if meta.is_file() {
            if out.len() >= LOCALSEND_MAX_DROP_FILES {
                return Err(format!(
                    "Jumlah file melebihi batas aman {LOCALSEND_MAX_DROP_FILES} file"
                ));
            }
            let file_name = sanitize_relative_file_name(&rel_candidate)?;
            let mime_type = resolve_mime_type(&file_name);
            let id = format!("f{}", *next_id);
            *next_id += 1;
            out.push(LocalSendUploadFile {
                id,
                local_path: child_path,
                file_name,
                size: meta.len(),
                mime_type,
            });
        }
    }
    Ok(())
}

/// Expands dropped files and folders into validated upload entries (max 500 files, skips
/// hidden `.` entries and symlinks, normalizes paths with `/`, zero local directory leaks).
pub fn collect_drop_files(paths: &[PathBuf]) -> Result<Vec<LocalSendUploadFile>, String> {
    let mut out = Vec::new();
    let mut next_id = 1usize;

    for raw_path in paths {
        let Some(base_os) = raw_path.file_name() else {
            continue;
        };
        let base_name = base_os.to_string_lossy();
        if is_hidden_file_name(&base_name) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(raw_path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            let safe_dir = sanitize_relative_file_name(&base_name)?;
            collect_dir_recursive(raw_path, &safe_dir, &mut out, &mut next_id)?;
        } else if meta.is_file() {
            if out.len() >= LOCALSEND_MAX_DROP_FILES {
                return Err(format!(
                    "Jumlah file melebihi batas aman {LOCALSEND_MAX_DROP_FILES} file"
                ));
            }
            let file_name = sanitize_relative_file_name(&base_name)?;
            let mime_type = resolve_mime_type(&file_name);
            let id = format!("f{}", next_id);
            next_id += 1;
            out.push(LocalSendUploadFile {
                id,
                local_path: raw_path.clone(),
                file_name,
                size: meta.len(),
                mime_type,
            });
        }
    }

    if out.is_empty() {
        return Err("Tidak ada file valid yang dapat dikirim".to_string());
    }
    Ok(out)
}

/// Builds LocalSend `DeviceInfoDto` JSON value (`version: "2.1"`, desktop sender/receiver).
pub fn build_sender_info_json_with_alias_port(
    alias: &str,
    fingerprint: &str,
    port: u16,
    protocol: LocalSendProtocol,
    include_announce: Option<bool>,
) -> Value {
    let clean_alias = alias.trim();
    let effective_alias = if clean_alias.is_empty() {
        "iPhone Link PC"
    } else {
        clean_alias
    };
    let mut map = Map::new();
    map.insert("alias".to_string(), Value::String(effective_alias.to_string()));
    map.insert("version".to_string(), Value::String("2.1".to_string()));
    map.insert("deviceModel".to_string(), Value::String("Windows".to_string()));
    map.insert("deviceType".to_string(), Value::String("desktop".to_string()));
    map.insert("fingerprint".to_string(), Value::String(fingerprint.to_string()));
    map.insert(
        "port".to_string(),
        Value::Number(Number::PosInt(u64::from(port))),
    );
    map.insert(
        "protocol".to_string(),
        Value::String(protocol.as_str().to_string()),
    );
    map.insert("download".to_string(), Value::Bool(false));
    if let Some(announce) = include_announce {
        map.insert("announce".to_string(), Value::Bool(announce));
    }
    Value::Object(map)
}

/// Builds LocalSend `DeviceInfoDto` JSON value (`version: "2.1"`, desktop sender).
pub fn build_sender_info_json(
    fingerprint: &str,
    protocol: LocalSendProtocol,
    include_announce: Option<bool>,
) -> Value {
    build_sender_info_json_with_alias_port(
        "iPhone Link PC",
        fingerprint,
        LOCALSEND_DEFAULT_PORT,
        protocol,
        include_announce,
    )
}

/// Serializes `POST /api/localsend/v2/prepare-upload` JSON payload using pure-std `serde_json`.
pub fn build_prepare_upload_json(
    fingerprint: &str,
    protocol: LocalSendProtocol,
    files: &[LocalSendUploadFile],
) -> Result<String, String> {
    let info_val = build_sender_info_json(fingerprint, protocol, None);
    let mut files_map = Map::new();
    for f in files {
        let mut f_obj = Map::new();
        f_obj.insert("id".to_string(), Value::String(f.id.clone()));
        f_obj.insert("fileName".to_string(), Value::String(f.file_name.clone()));
        f_obj.insert("size".to_string(), Value::Number(Number::PosInt(f.size)));
        f_obj.insert(
            "fileType".to_string(),
            Value::String(f.mime_type.to_string()),
        );
        files_map.insert(f.id.clone(), Value::Object(f_obj));
    }
    let mut root = Map::new();
    root.insert("info".to_string(), info_val);
    root.insert("files".to_string(), Value::Object(files_map));
    serde_json::to_string(&Value::Object(root))
        .map_err(|e| format!("Gagal menyusun payload prepare-upload: {e}"))
}

/// Maps HTTP status and response JSON from `POST /api/localsend/v2/prepare-upload`.
pub fn parse_prepare_upload_response(
    status: u32,
    body: &[u8],
) -> Result<LocalSendPrepareResult, String> {
    match status {
        200 => {
            let val = serde_json::from_slice(body)
                .map_err(|e| format!("Respons JSON prepare-upload tidak valid: {e}"))?;
            let session_id = val
                .get("sessionId")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Respons prepare-upload tidak memiliki sessionId".to_string())?
                .to_string();
            let mut file_tokens = BTreeMap::new();
            if let Some(files_obj) = val.get("files").and_then(|v| v.as_object()) {
                for (fid, tok_val) in files_obj {
                    if let Some(tok) = tok_val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        file_tokens.insert(fid.clone(), tok.to_string());
                    }
                }
            }
            Ok(LocalSendPrepareResult::Ok {
                session_id,
                file_tokens,
            })
        }
        204 => Ok(LocalSendPrepareResult::QuickFinished204),
        401 => Ok(LocalSendPrepareResult::PinRequired401),
        403 => Ok(LocalSendPrepareResult::Rejected403),
        409 => Ok(LocalSendPrepareResult::Busy409),
        429 => Ok(LocalSendPrepareResult::RateLimited429),
        other => Ok(LocalSendPrepareResult::ServerError(
            other,
            String::from_utf8_lossy(body).trim().to_string(),
        )),
    }
}

/// Maps LocalSend HTTP response codes into localized actionable status strings.
pub fn map_http_status_to_user_message(status: u32, lang_en: bool) -> String {
    match status {
        200 => {
            if lang_en {
                "Transfer complete".to_string()
            } else {
                "Pengiriman selesai".to_string()
            }
        }
        204 => {
            if lang_en {
                "Finished via Quick Save".to_string()
            } else {
                "Selesai lewat Quick Save".to_string()
            }
        }
        401 => {
            if lang_en {
                "Enter LocalSend PIN shown on iPhone".to_string()
            } else {
                "Masukkan PIN LocalSend di iPhone".to_string()
            }
        }
        403 => {
            if lang_en {
                "Transfer declined on iPhone".to_string()
            } else {
                "Pengiriman ditolak oleh iPhone".to_string()
            }
        }
        409 => {
            if lang_en {
                "iPhone LocalSend is busy with another transfer".to_string()
            } else {
                "LocalSend iPhone sedang sibuk menerima sesi lain".to_string()
            }
        }
        429 => {
            if lang_en {
                "Too many requests. Wait a few seconds and retry".to_string()
            } else {
                "Terlalu cepat mencoba, tunggu beberapa detik".to_string()
            }
        }
        500..=599 => {
            if lang_en {
                format!("iPhone LocalSend internal error (HTTP {status})")
            } else {
                format!("LocalSend iPhone mengalami gangguan internal (HTTP {status})")
            }
        }
        other => {
            if lang_en {
                format!("Unexpected LocalSend response (HTTP {other})")
            } else {
                format!("Respons LocalSend tidak terduga (HTTP {other})")
            }
        }
    }
}

/// Classifies WinHTTP error codes to distinguish port refusal, timeout, DNS/route loss, vs TLS fallback.
pub fn classify_winhttp_error(err_code: u32) -> LocalSendHttpErrorKind {
    match err_code {
        12029 => LocalSendHttpErrorKind::PortClosed12029,
        12002 => LocalSendHttpErrorKind::Timeout12002,
        12007 => LocalSendHttpErrorKind::HostUnreachable12007,
        12175 | 12152 | 12030 | 12044 | 12045 | 12157 | 12179 => {
            LocalSendHttpErrorKind::TlsFallbackCandidate
        }
        12017 | 6 => LocalSendHttpErrorKind::Cancelled,
        other => LocalSendHttpErrorKind::Other(other),
    }
}

fn format_transport_error_clause(err: &LocalSendTransportError, lang_en: bool) -> String {
    match err {
        LocalSendTransportError::ConnectionRefused => {
            if lang_en {
                "TCP port 53317 refused connection".to_string()
            } else {
                "port TCP 53317 menolak koneksi".to_string()
            }
        }
        LocalSendTransportError::Timeout => {
            if lang_en {
                "connection timed out".to_string()
            } else {
                "koneksi timeout".to_string()
            }
        }
        LocalSendTransportError::HostUnreachable => {
            if lang_en {
                "LAN route unreachable".to_string()
            } else {
                "rute LAN tidak terjangkau".to_string()
            }
        }
        LocalSendTransportError::TlsHandshakeFailed { stage, detail } => {
            if lang_en {
                format!("TLS {stage} failed ({detail})")
            } else {
                format!("TLS {stage} gagal ({detail})")
            }
        }
        LocalSendTransportError::TlsAlert(code) => {
            if *code == 116 {
                if lang_en {
                    "TLS alert 116 (certificate_required / mTLS)".to_string()
                } else {
                    "TLS alert 116 (certificate_required / mTLS)".to_string()
                }
            } else {
                format!("TLS alert {code}")
            }
        }
        LocalSendTransportError::InvalidHttpResponse { detail } => {
            if lang_en {
                format!("non-HTTP/invalid HTTP response ({detail})")
            } else {
                format!("respons bukan HTTP valid ({detail})")
            }
        }
        LocalSendTransportError::ResponseTooLarge => {
            if lang_en {
                "response exceeded memory safety cap".to_string()
            } else {
                "respons melebihi batas aman memori".to_string()
            }
        }
        LocalSendTransportError::Cancelled => {
            if lang_en {
                "cancelled".to_string()
            } else {
                "dibatalkan".to_string()
            }
        }
        LocalSendTransportError::IoError(os_code) => {
            if lang_en {
                format!("socket error {os_code}")
            } else {
                format!("error soket {os_code}")
            }
        }
    }
}

/// Formats structured Zero-PII LocalSend errors with honest dual-scheme diagnostics for UI.
pub fn format_localsend_diag_error(err: &LocalSendDiagError, lang_en: bool) -> String {
    match err {
        LocalSendDiagError::NotPrivateLan => {
            if lang_en {
                "Target IPv4 address is not an allowed private LAN host".to_string()
            } else {
                "Alamat IPv4 tujuan bukan host LAN privat yang diizinkan".to_string()
            }
        }
        LocalSendDiagError::Cancelled => {
            if lang_en {
                "Transfer cancelled".to_string()
            } else {
                "Pengiriman dibatalkan".to_string()
            }
        }
        LocalSendDiagError::DualSchemeFailed {
            stage,
            https_err,
            http_err,
        } => {
            let h_s = format_transport_error_clause(https_err, lang_en);
            let p_s = format_transport_error_clause(http_err, lang_en);
            if lang_en {
                format!(
                    "HTTPS failed at {stage}: {h_s}; plain HTTP fallback on port 53317 failed: {p_s}."
                )
            } else {
                format!(
                    "HTTPS gagal saat {stage}: {h_s}; fallback HTTP port 53317 gagal: {p_s}."
                )
            }
        }
        LocalSendDiagError::Transport {
            scheme,
            stage,
            err: t_err,
        } => match t_err {
            LocalSendTransportError::ConnectionRefused => {
                if lang_en {
                    "iPhone port 53317 refused connection. Open the LocalSend app on iPhone.".to_string()
                } else {
                    "Port 53317 iPhone belum merespons (koneksi ditolak). Buka aplikasi LocalSend di layar iPhone.".to_string()
                }
            }
            LocalSendTransportError::Timeout => {
                if lang_en {
                    "Connection to iPhone timed out. Check shared Wi-Fi without AP Isolation and allow LocalSend in Windows Firewall.".to_string()
                } else {
                    "Koneksi ke iPhone timeout. Pastikan satu jaringan Wi-Fi tanpa AP Isolation dan izinkan LocalSend di Windows Firewall.".to_string()
                }
            }
            LocalSendTransportError::HostUnreachable => {
                if lang_en {
                    "LAN route to iPhone is unreachable. Check Wi-Fi connection.".to_string()
                } else {
                    "Jalur jaringan LAN ke iPhone tidak terjangkau. Periksa koneksi Wi-Fi.".to_string()
                }
            }
            LocalSendTransportError::Cancelled => {
                if lang_en {
                    "Transfer cancelled".to_string()
                } else {
                    "Pengiriman dibatalkan".to_string()
                }
            }
            other => {
                let clause = format_transport_error_clause(other, lang_en);
                if lang_en {
                    format!("LocalSend failed ({scheme} {stage}): {clause}.")
                } else {
                    format!("LocalSend gagal ({scheme} {stage}): {clause}.")
                }
            }
        },
        LocalSendDiagError::WinHttp { code, stage, scheme } => match classify_winhttp_error(*code) {
            LocalSendHttpErrorKind::PortClosed12029 => {
                if lang_en {
                    "iPhone port 53317 has not responded yet (code 12029). Open the LocalSend app on iPhone.".to_string()
                } else {
                    "Port 53317 iPhone belum merespons (kode 12029). Buka aplikasi LocalSend di layar iPhone.".to_string()
                }
            }
            LocalSendHttpErrorKind::Timeout12002 => {
                if lang_en {
                    "Connection to iPhone timed out (code 12002). Check shared Wi-Fi without AP Isolation and allow LocalSend in Windows Firewall.".to_string()
                } else {
                    "Koneksi ke iPhone timeout (kode 12002). Pastikan satu jaringan Wi-Fi tanpa AP Isolation dan izinkan LocalSend di Windows Firewall.".to_string()
                }
            }
            LocalSendHttpErrorKind::HostUnreachable12007 => {
                if lang_en {
                    "LAN route to iPhone is unreachable (code 12007). Check Wi-Fi connection.".to_string()
                } else {
                    "Jalur jaringan LAN ke iPhone tidak terjangkau (kode 12007). Periksa koneksi Wi-Fi.".to_string()
                }
            }
            LocalSendHttpErrorKind::TlsFallbackCandidate => {
                if lang_en {
                    format!(
                        "HTTPS/TLS handshake failed (code {code}) and HTTP fallback on port 53317 failed at {stage}. Ensure LocalSend is active on iPhone."
                    )
                } else {
                    format!(
                        "Handshake HTTPS/TLS gagal (kode {code}) dan fallback HTTP port 53317 gagal saat {stage}. Pastikan aplikasi LocalSend aktif di iPhone."
                    )
                }
            }
            LocalSendHttpErrorKind::Cancelled => {
                if lang_en {
                    "Transfer cancelled".to_string()
                } else {
                    "Pengiriman dibatalkan".to_string()
                }
            }
            LocalSendHttpErrorKind::Other(c) => {
                if lang_en {
                    format!(
                        "LocalSend connection failed ({scheme} {stage}, code {c}). Ensure LocalSend is open on iPhone."
                    )
                } else {
                    format!(
                        "Koneksi LocalSend gagal ({scheme} {stage}, kode {c}). Pastikan LocalSend terbuka di iPhone."
                    )
                }
            }
        },
        LocalSendDiagError::HttpRejected { status, endpoint } => {
            if *status == 404 || *status == 405 {
                if lang_en {
                    format!(
                        "Device responded with HTTP {status} on {endpoint} port 53317 (not a compatible LocalSend v2 endpoint)."
                    )
                } else {
                    format!(
                        "Perangkat merespons HTTP {status} pada {endpoint} di port 53317 (bukan LocalSend v2 yang kompatibel)."
                    )
                }
            } else if lang_en {
                format!("LocalSend rejected {endpoint} with HTTP {status}.")
            } else {
                format!("LocalSend menolak {endpoint} dengan HTTP {status}.")
            }
        }
        LocalSendDiagError::NoPeerFoundOnLan {
            probed_count,
            last_error,
        } => {
            if let Some(inner) = last_error.as_deref() {
                let cause = format_localsend_diag_error(inner, lang_en);
                if *probed_count > 0 {
                    if lang_en {
                        format!(
                            "No active LocalSend v2 device found ({probed_count} candidate(s) probed). Last cause: {cause}"
                        )
                    } else {
                        format!(
                            "LocalSend aktif belum ditemukan ({probed_count} kandidat dicek). Penyebab terakhir: {cause}"
                        )
                    }
                } else {
                    cause
                }
            } else if lang_en {
                "No active LocalSend v2 device found on local Wi-Fi (0 candidates responded). Open LocalSend on iPhone and click Rescan.".to_string()
            } else {
                "Tidak ada perangkat LocalSend v2 aktif ditemukan di Wi-Fi lokal (0 kandidat merespons). Buka aplikasi LocalSend di iPhone lalu klik Pindai Ulang.".to_string()
            }
        }
    }
}

pub fn format_winhttp_failure_message(err_code: u32, lang_en: bool) -> String {
    format_localsend_diag_error(
        &LocalSendDiagError::WinHttp {
            code: err_code,
            stage: "transfer",
            scheme: "https/http",
        },
        lang_en,
    )
}

fn parse_peer_from_json_value(
    val: &Value,
    src_ip: Ipv4Addr,
    own_fingerprint: &str,
    default_protocol: LocalSendProtocol,
) -> Option<LocalSendPeer> {
    if !is_allowed_localsend_target_ipv4(src_ip) {
        return None;
    }
    let obj = val.as_object()?;
    let fp = obj
        .get("fingerprint")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if !own_fingerprint.is_empty() && !fp.is_empty() && fp.eq_ignore_ascii_case(own_fingerprint) {
        return None;
    }
    let alias = obj
        .get("alias")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("iPhone")
        .to_string();
    let device_model = obj
        .get("deviceModel")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let device_type = obj
        .get("deviceType")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("mobile")
        .to_string();
    let port = obj
        .get("port")
        .and_then(|v| v.as_u64())
        .and_then(|p| u16::try_from(p).ok())
        .filter(|&p| p > 0)
        .unwrap_or(LOCALSEND_DEFAULT_PORT);
    let protocol = obj
        .get("protocol")
        .and_then(|v| v.as_str())
        .map(LocalSendProtocol::from_str_lossy)
        .unwrap_or(default_protocol);

    Some(LocalSendPeer {
        alias,
        ip: src_ip,
        port,
        protocol,
        device_model,
        device_type,
        fingerprint: fp.to_string(),
    })
}

/// Parses a LocalSend UDP multicast announce / info JSON packet into a verified peer.
pub fn parse_multicast_announce_peer(
    payload: &[u8],
    src_ip: Ipv4Addr,
    own_fingerprint: &str,
) -> Option<LocalSendPeer> {
    let val = serde_json::from_slice(payload).ok()?;
    parse_peer_from_json_value(&val, src_ip, own_fingerprint, LocalSendProtocol::Https)
}

/// Parses an incoming UDP multicast packet and returns `(peer, reply_bytes)` ONLY when the
/// peer sent `"announce": true` so responders reply once with `"announce": false` without ping-pong storms.
pub fn handle_multicast_announce_packet(
    raw: &[u8],
    src_ip: Ipv4Addr,
    own_fingerprint: &str,
    own_alias: &str,
    port: u16,
) -> Option<(LocalSendPeer, Vec<u8>)> {
    let val: Value = serde_json::from_slice(raw).ok()?;
    let peer = parse_peer_from_json_value(&val, src_ip, own_fingerprint, LocalSendProtocol::Https)?;
    let wants_reply = val
        .as_object()
        .and_then(|o| o.get("announce"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !wants_reply {
        return None;
    }
    let reply = serde_json::to_vec(&build_sender_info_json_with_alias_port(
        own_alias,
        own_fingerprint,
        port,
        LocalSendProtocol::Https,
        Some(false),
    ))
    .ok()?;
    Some((peer, reply))
}

fn peer_match_specificity(peer: &LocalSendPeer, preferred_model: Option<&str>) -> u8 {
    let Some(pref) = preferred_model.map(str::trim).filter(|s| !s.is_empty()) else {
        return 2;
    };
    let pref_low = pref.to_ascii_lowercase();
    let alias_low = peer.alias.to_ascii_lowercase();
    let model_low = peer.device_model.to_ascii_lowercase();
    if alias_low == pref_low
        || (!alias_low.is_empty()
            && alias_low != "iphone"
            && alias_low != "ipad"
            && (pref_low.contains(&alias_low) || alias_low.contains(&pref_low)))
        || (!model_low.is_empty() && model_low == pref_low)
    {
        0
    } else if !model_low.is_empty()
        && (pref_low.contains(&model_low) || model_low.contains(&pref_low))
    {
        1
    } else {
        2
    }
}

fn is_mobile_peer(peer: &LocalSendPeer) -> bool {
    peer.device_type.eq_ignore_ascii_case("mobile")
        || peer.device_model.to_ascii_lowercase().contains("iphone")
        || peer.device_model.to_ascii_lowercase().contains("ipad")
}

/// Deduplicates peers by IP and ranks preferred IP / mobile model match / mobile devices first.
pub fn rank_discovered_peers(
    peers: Vec<LocalSendPeer>,
    preferred_model: Option<&str>,
    preferred_ip: Option<Ipv4Addr>,
) -> Vec<LocalSendPeer> {
    let mut by_ip: BTreeMap<Ipv4Addr, LocalSendPeer> = BTreeMap::new();
    for peer in peers {
        if !is_allowed_localsend_target_ipv4(peer.ip) {
            continue;
        }
        by_ip.entry(peer.ip).or_insert(peer);
    }

    let mut ranked: Vec<LocalSendPeer> = by_ip.into_values().collect();
    ranked.sort_by(|a, b| {
        let score = |p: &LocalSendPeer| -> (u8, u8, u8, String, String) {
            let ip_rank = if preferred_ip == Some(p.ip) { 0 } else { 1 };
            let mobile_rank = if is_mobile_peer(p) { 0 } else { 1 };
            let model_rank = peer_match_specificity(p, preferred_model);
            (
                ip_rank,
                mobile_rank,
                model_rank,
                p.alias.to_ascii_lowercase(),
                p.ip.to_string(),
            )
        };
        score(a).cmp(&score(b))
    });
    ranked
}

#[cfg(windows)]
mod win_dll_loader {
    use super::*;

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *const c_void;
    }

    pub unsafe fn load_dll_proc<T: Copy>(dll_ascii: &str, sym_nul: &[u8]) -> Option<T> {
        let mut dll_w: Vec<u16> = dll_ascii.encode_utf16().collect();
        dll_w.push(0);
        // SAFETY: `dll_w` is NUL-terminated UTF-16 naming a standard Windows system DLL.
        let h_mod = LoadLibraryW(dll_w.as_ptr());
        if h_mod.is_null() {
            return None;
        }
        // SAFETY: `h_mod` is non-null and `sym_nul` is NUL-terminated ASCII symbol name.
        let p = GetProcAddress(h_mod, sym_nul.as_ptr());
        if p.is_null() {
            None
        } else {
            // SAFETY: `p` is verified non-null and matches the `system` ABI function type `T`.
            Some(std::mem::transmute_copy::<*const c_void, T>(&p))
        }
    }
}

mod native_transport {
    use super::*;

    #[derive(Clone)]
    pub(super) struct TcpStreamArc(pub(super) Arc<TcpStream>);

    impl Read for TcpStreamArc {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            (&*self.0).read(buf)
        }
    }

    impl Write for TcpStreamArc {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            (&*self.0).write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            (&*self.0).flush()
        }
    }

    fn map_io_err(e: io::Error, cancel_flag: &AtomicBool) -> LocalSendTransportError {
        if cancel_flag.load(Ordering::Acquire) {
            return LocalSendTransportError::Cancelled;
        }
        match e.kind() {
            io::ErrorKind::ConnectionRefused => LocalSendTransportError::ConnectionRefused,
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => LocalSendTransportError::Timeout,
            io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => {
                LocalSendTransportError::HostUnreachable
            }
            _ => LocalSendTransportError::IoError(e.raw_os_error().unwrap_or(-1)),
        }
    }

    pub(super) fn stream_read_chunk(
        sock: &mut TcpStreamArc,
        buf: &mut [u8],
        cancel_flag: &AtomicBool,
    ) -> Result<usize, LocalSendTransportError> {
        loop {
            if cancel_flag.load(Ordering::Acquire) {
                return Err(LocalSendTransportError::Cancelled);
            }
            match sock.read(buf) {
                Ok(n) => {
                    if cancel_flag.load(Ordering::Acquire) {
                        return Err(LocalSendTransportError::Cancelled);
                    }
                    return Ok(n);
                }
                Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(map_io_err(e, cancel_flag)),
            }
        }
    }

    fn stream_read_exact_stage(
        sock: &mut TcpStreamArc,
        mut buf: &mut [u8],
        stage: &'static str,
        cancel_flag: &AtomicBool,
    ) -> Result<(), LocalSendTransportError> {
        while !buf.is_empty() {
            let n = stream_read_chunk(sock, buf, cancel_flag)?;
            if n == 0 {
                return Err(LocalSendTransportError::InvalidHttpResponse {
                    detail: format!("unexpected EOF at {stage}"),
                });
            }
            let tmp = buf;
            buf = &mut tmp[n..];
        }
        Ok(())
    }

    pub(super) fn stream_write_all(
        sock: &mut TcpStreamArc,
        mut data: &[u8],
        cancel_flag: &AtomicBool,
    ) -> Result<(), LocalSendTransportError> {
        while !data.is_empty() {
            if cancel_flag.load(Ordering::Acquire) {
                return Err(LocalSendTransportError::Cancelled);
            }
            match sock.write(data) {
                Ok(0) => {
                    return Err(LocalSendTransportError::IoError(0));
                }
                Ok(n) => {
                    data = &data[n..];
                }
                Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(map_io_err(e, cancel_flag)),
            }
        }
        Ok(())
    }

    #[cfg(windows)]
    pub(super) mod tls13 {
        use super::*;
        use crate::rp_wifi_tls::{chacha20_poly1305_decrypt, chacha20_poly1305_encrypt, x25519, x25519_public};
        use crate::win_cng::{
            fill_random, hmac_sha256_chunks, hmac_sha384_chunks, sha256, sha256_chunks, sha384_chunks,
            AesGcmKey,
        };

        const TLS13_MAX_PLAINTEXT: usize = 16 * 1024;
        const TLS13_MAX_RECORD_READ: usize = 20 * 1024;
        const HRR_RANDOM: [u8; 32] = [
            0xCF, 0x21, 0xAD, 0x74, 0xE5, 0x9A, 0x61, 0x11, 0xBE, 0x1D, 0x8C, 0x02, 0x1E, 0x65,
            0xB8, 0x91, 0xC2, 0xA2, 0x11, 0x16, 0x7A, 0xBB, 0x8C, 0x5E, 0x07, 0x9E, 0x09, 0xE2,
            0xC8, 0xA8, 0x33, 0x9C,
        ];

        #[derive(Clone, Copy, PartialEq, Eq)]
        enum CipherSuite {
            Aes128GcmSha256,
            Aes256GcmSha384,
            ChaCha20Poly1305Sha256,
        }

        impl CipherSuite {
            fn from_u16(v: u16) -> Option<Self> {
                match v {
                    0x1301 => Some(Self::Aes128GcmSha256),
                    0x1302 => Some(Self::Aes256GcmSha384),
                    0x1303 => Some(Self::ChaCha20Poly1305Sha256),
                    _ => None,
                }
            }

            fn to_u16(self) -> u16 {
                match self {
                    Self::Aes128GcmSha256 => 0x1301,
                    Self::Aes256GcmSha384 => 0x1302,
                    Self::ChaCha20Poly1305Sha256 => 0x1303,
                }
            }

            fn hash_len(self) -> usize {
                match self {
                    Self::Aes256GcmSha384 => 48,
                    Self::Aes128GcmSha256 | Self::ChaCha20Poly1305Sha256 => 32,
                }
            }

            fn key_len(self) -> usize {
                match self {
                    Self::Aes128GcmSha256 => 16,
                    Self::Aes256GcmSha384 | Self::ChaCha20Poly1305Sha256 => 32,
                }
            }

            fn hash(self, data: &[u8]) -> Result<Vec<u8>, LocalSendTransportError> {
                match self {
                    Self::Aes256GcmSha384 => sha384_chunks(&[data])
                        .map(|h| h.to_vec())
                        .map_err(|d| LocalSendTransportError::TlsHandshakeFailed {
                            stage: "sha384",
                            detail: d,
                        }),
                    Self::Aes128GcmSha256 | Self::ChaCha20Poly1305Sha256 => {
                        Ok(sha256_chunks(&[data]).to_vec())
                    }
                }
            }

            fn hmac_chunks(
                self,
                key: &[u8],
                chunks: &[&[u8]],
            ) -> Result<Vec<u8>, LocalSendTransportError> {
                match self {
                    Self::Aes256GcmSha384 => hmac_sha384_chunks(key, chunks)
                        .map(|h| h.to_vec())
                        .map_err(|d| LocalSendTransportError::TlsHandshakeFailed {
                            stage: "hmac384",
                            detail: d,
                        }),
                    Self::Aes128GcmSha256 | Self::ChaCha20Poly1305Sha256 => {
                        Ok(hmac_sha256_chunks(key, chunks).to_vec())
                    }
                }
            }
        }

        fn hkdf_extract(
            cipher: CipherSuite,
            salt: &[u8],
            ikm: &[u8],
        ) -> Result<Vec<u8>, LocalSendTransportError> {
            let zeros = vec![0u8; cipher.hash_len()];
            let real_salt = if salt.is_empty() { &zeros[..] } else { salt };
            cipher.hmac_chunks(real_salt, &[ikm])
        }

        fn hkdf_expand_label(
            cipher: CipherSuite,
            secret: &[u8],
            label: &[u8],
            context: &[u8],
            out_len: usize,
        ) -> Result<Vec<u8>, LocalSendTransportError> {
            let full_label_len = 6usize + label.len();
            if full_label_len > 255 || context.len() > 255 || out_len > 255 {
                return Err(LocalSendTransportError::TlsHandshakeFailed {
                    stage: "hkdf",
                    detail: "invalid HKDF label length".to_string(),
                });
            }
            let len_be = (out_len as u16).to_be_bytes();
            let mut info = Vec::with_capacity(4 + full_label_len + context.len());
            info.extend_from_slice(&len_be);
            info.push(full_label_len as u8);
            info.extend_from_slice(b"tls13 ");
            info.extend_from_slice(label);
            info.push(context.len() as u8);
            info.extend_from_slice(context);

            let mut out = Vec::with_capacity(out_len);
            let mut prev: Vec<u8> = Vec::new();
            let mut counter: u8 = 1;
            while out.len() < out_len {
                let c_arr = [counter];
                let block = if prev.is_empty() {
                    cipher.hmac_chunks(secret, &[&info, &c_arr])?
                } else {
                    cipher.hmac_chunks(secret, &[&prev, &info, &c_arr])?
                };
                let take = (out_len - out.len()).min(block.len());
                out.extend_from_slice(&block[..take]);
                prev = block;
                counter = counter.saturating_add(1);
            }
            Ok(out)
        }

        fn derive_secret(
            cipher: CipherSuite,
            secret: &[u8],
            label: &[u8],
            transcript_hash: &[u8],
        ) -> Result<Vec<u8>, LocalSendTransportError> {
            hkdf_expand_label(cipher, secret, label, transcript_hash, cipher.hash_len())
        }

        enum TrafficAead {
            AesGcm(AesGcmKey),
            ChaCha20([u8; 32]),
        }

        struct TrafficState {
            cipher: CipherSuite,
            secret: Vec<u8>,
            aead: TrafficAead,
            iv: [u8; 12],
            seq: u64,
        }

        impl TrafficState {
            fn from_secret(
                cipher: CipherSuite,
                secret: Vec<u8>,
            ) -> Result<Self, LocalSendTransportError> {
                let key_bytes = hkdf_expand_label(cipher, &secret, b"key", b"", cipher.key_len())?;
                let iv_vec = hkdf_expand_label(cipher, &secret, b"iv", b"", 12)?;
                let mut iv = [0u8; 12];
                if iv_vec.len() != 12 {
                    return Err(LocalSendTransportError::TlsHandshakeFailed {
                        stage: "iv",
                        detail: "unexpected IV length".to_string(),
                    });
                }
                iv.copy_from_slice(&iv_vec);

                let aead = match cipher {
                    CipherSuite::Aes128GcmSha256 | CipherSuite::Aes256GcmSha384 => {
                        let key = AesGcmKey::new(&key_bytes).map_err(|d| {
                            LocalSendTransportError::TlsHandshakeFailed {
                                stage: "aes_key",
                                detail: d,
                            }
                        })?;
                        TrafficAead::AesGcm(key)
                    }
                    CipherSuite::ChaCha20Poly1305Sha256 => {
                        if key_bytes.len() != 32 {
                            return Err(LocalSendTransportError::TlsHandshakeFailed {
                                stage: "chacha_key",
                                detail: "invalid chacha key length".to_string(),
                            });
                        }
                        let mut k = [0u8; 32];
                        k.copy_from_slice(&key_bytes);
                        TrafficAead::ChaCha20(k)
                    }
                };
                Ok(Self {
                    cipher,
                    secret,
                    aead,
                    iv,
                    seq: 0,
                })
            }

            fn next_nonce(&mut self) -> Result<[u8; 12], LocalSendTransportError> {
                let seq_be = self.seq.to_be_bytes();
                self.seq = self.seq.checked_add(1).ok_or_else(|| {
                    LocalSendTransportError::TlsHandshakeFailed {
                        stage: "nonce",
                        detail: "sequence number overflow".to_string(),
                    }
                })?;
                let mut nonce = self.iv;
                for i in 0..8 {
                    nonce[4 + i] ^= seq_be[i];
                }
                Ok(nonce)
            }

            fn encrypt_into(
                &mut self,
                inner_type: u8,
                plaintext: &[u8],
                out_wire: &mut Vec<u8>,
            ) -> Result<(), LocalSendTransportError> {
                let mut inner = Vec::with_capacity(plaintext.len() + 1);
                inner.extend_from_slice(plaintext);
                inner.push(inner_type);
                let rec_len = inner.len() + 16;
                let hdr = [
                    0x17,
                    0x03,
                    0x03,
                    ((rec_len >> 8) & 0xFF) as u8,
                    (rec_len & 0xFF) as u8,
                ];
                let nonce = self.next_nonce()?;
                out_wire.extend_from_slice(&hdr);
                match &self.aead {
                    TrafficAead::AesGcm(key) => {
                        let (ct, tag) = key.encrypt(&nonce, &hdr, &inner).map_err(|d| {
                            LocalSendTransportError::TlsHandshakeFailed {
                                stage: "encrypt",
                                detail: d,
                            }
                        })?;
                        out_wire.extend_from_slice(&ct);
                        out_wire.extend_from_slice(&tag);
                    }
                    TrafficAead::ChaCha20(key) => {
                        let ct_and_tag = chacha20_poly1305_encrypt(key, &nonce, &inner, &hdr);
                        out_wire.extend_from_slice(&ct_and_tag);
                    }
                }
                Ok(())
            }

            fn decrypt_record(
                &mut self,
                outer_hdr: &[u8; 5],
                ct_and_tag: &[u8],
            ) -> Result<(u8, Vec<u8>), LocalSendTransportError> {
                if ct_and_tag.len() < 17 {
                    return Err(LocalSendTransportError::TlsHandshakeFailed {
                        stage: "decrypt",
                        detail: "ciphertext record too short".to_string(),
                    });
                }
                let nonce = self.next_nonce()?;
                let mut plain = match &self.aead {
                    TrafficAead::AesGcm(key) => {
                        let split = ct_and_tag.len() - 16;
                        let mut tag = [0u8; 16];
                        tag.copy_from_slice(&ct_and_tag[split..]);
                        key.decrypt(&nonce, outer_hdr, &ct_and_tag[..split], &tag)
                            .map_err(|d| LocalSendTransportError::TlsHandshakeFailed {
                                stage: "decrypt",
                                detail: d,
                            })?
                    }
                    TrafficAead::ChaCha20(key) => {
                        chacha20_poly1305_decrypt(key, &nonce, ct_and_tag, outer_hdr).map_err(|d| {
                            LocalSendTransportError::TlsHandshakeFailed {
                                stage: "decrypt",
                                detail: d,
                            }
                        })?
                    }
                };
                while let Some(&last) = plain.last() {
                    if last == 0 {
                        plain.pop();
                    } else {
                        let inner_type = last;
                        plain.pop();
                        return Ok((inner_type, plain));
                    }
                }
                Err(LocalSendTransportError::TlsHandshakeFailed {
                    stage: "padding",
                    detail: "missing inner content type".to_string(),
                })
            }

            fn update_key(&mut self) -> Result<(), LocalSendTransportError> {
                let next_sec = hkdf_expand_label(
                    self.cipher,
                    &self.secret,
                    b"traffic upd",
                    b"",
                    self.cipher.hash_len(),
                )?;
                *self = Self::from_secret(self.cipher, next_sec)?;
                Ok(())
            }
        }

        pub enum ConnectAttempt {
            Connected(Tls13Stream),
            NonTlsPlaintext(LocalSendTransportError),
            TrySchannelFallback(LocalSendTransportError),
        }

        pub struct Tls13Stream {
            sock: TcpStreamArc,
            read_state: TrafficState,
            write_state: TrafficState,
            plain_rx: Vec<u8>,
            plain_pos: usize,
            hs_rx: Vec<u8>,
            eof: bool,
            pub leaf_cert_sha256: String,
        }

        fn push_u16(out: &mut Vec<u8>, v: u16) {
            out.extend_from_slice(&v.to_be_bytes());
        }

        fn push_ext(out: &mut Vec<u8>, ext_type: u16, body: &[u8]) {
            push_u16(out, ext_type);
            push_u16(out, body.len() as u16);
            out.extend_from_slice(body);
        }

        fn build_client_hello(
            client_pub: &[u8; 32],
        ) -> Result<(Vec<u8>, Vec<u8>), LocalSendTransportError> {
            let mut rnd = [0u8; 32];
            fill_random(&mut rnd).map_err(|d| LocalSendTransportError::TlsHandshakeFailed {
                stage: "rng_random",
                detail: d,
            })?;
            let mut session_id = [0u8; 32];
            fill_random(&mut session_id).map_err(|d| {
                LocalSendTransportError::TlsHandshakeFailed {
                    stage: "rng_sid",
                    detail: d,
                }
            })?;

            let mut exts = Vec::with_capacity(96);
            // supported_versions (0x002b): 1-byte list length = 2, version = 0x0304
            push_ext(&mut exts, 0x002b, &[0x02, 0x03, 0x04]);
            // supported_groups (0x000a): 2-byte list length = 2, x25519 (0x001d)
            push_ext(&mut exts, 0x000a, &[0x00, 0x02, 0x00, 0x1d]);
            // signature_algorithms (0x000d)
            push_ext(
                &mut exts,
                0x000d,
                &[
                    0x00, 0x12, 0x04, 0x03, 0x08, 0x04, 0x04, 0x01, 0x08, 0x07, 0x05, 0x03, 0x08,
                    0x05, 0x05, 0x01, 0x08, 0x06, 0x06, 0x01,
                ],
            );
            // application_layer_protocol_negotiation (0x0010): "http/1.1"
            push_ext(
                &mut exts,
                0x0010,
                &[0x00, 0x09, 0x08, b'h', b't', b't', b'p', b'/', b'1', b'.', b'1'],
            );
            // key_share (0x0033): client_shares_len = 36, group = 0x001d, kex_len = 32, pub
            let mut ks = Vec::with_capacity(38);
            push_u16(&mut ks, 36);
            push_u16(&mut ks, 0x001d);
            push_u16(&mut ks, 32);
            ks.extend_from_slice(client_pub);
            push_ext(&mut exts, 0x0033, &ks);

            let mut ch_body = Vec::with_capacity(128 + exts.len());
            push_u16(&mut ch_body, 0x0303);
            ch_body.extend_from_slice(&rnd);
            ch_body.push(32);
            ch_body.extend_from_slice(&session_id);
            // Cipher suites: AES-128-GCM-SHA256, CHACHA20-POLY1305-SHA256, AES-256-GCM-SHA384
            push_u16(&mut ch_body, 6);
            push_u16(&mut ch_body, 0x1301);
            push_u16(&mut ch_body, 0x1303);
            push_u16(&mut ch_body, 0x1302);
            // Compression methods: null
            ch_body.push(1);
            ch_body.push(0);
            push_u16(&mut ch_body, exts.len() as u16);
            ch_body.extend_from_slice(&exts);

            let ch_len = ch_body.len();
            let mut hs_msg = Vec::with_capacity(4 + ch_len);
            hs_msg.push(0x01);
            hs_msg.push(((ch_len >> 16) & 0xFF) as u8);
            hs_msg.push(((ch_len >> 8) & 0xFF) as u8);
            hs_msg.push((ch_len & 0xFF) as u8);
            hs_msg.extend_from_slice(&ch_body);

            let mut record = Vec::with_capacity(5 + hs_msg.len());
            record.extend_from_slice(&[0x16, 0x03, 0x01]);
            push_u16(&mut record, hs_msg.len() as u16);
            record.extend_from_slice(&hs_msg);
            Ok((hs_msg, record))
        }

        fn read_tls_record_raw(
            sock: &mut TcpStreamArc,
            cancel_flag: &AtomicBool,
            is_first_server_flight: bool,
        ) -> Result<(u8, [u8; 5], Vec<u8>), ConnectAttemptError> {
            let mut hdr = [0u8; 5];
            let mut filled = 0usize;
            while filled < 5 {
                let n = stream_read_chunk(sock, &mut hdr[filled..], cancel_flag)
                    .map_err(ConnectAttemptError::Fatal)?;
                if n == 0 {
                    let err = LocalSendTransportError::InvalidHttpResponse {
                        detail: "unexpected EOF waiting TLS record".to_string(),
                    };
                    return Err(if filled == 0 && is_first_server_flight {
                        ConnectAttemptError::TrySchannel(err)
                    } else {
                        ConnectAttemptError::TrySchannel(err)
                    });
                }
                filled += n;
                if is_first_server_flight && filled >= 1 && !matches!(hdr[0], 0x14 | 0x15 | 0x16 | 0x17)
                {
                    return Err(ConnectAttemptError::NonTls(
                        LocalSendTransportError::InvalidHttpResponse {
                            detail: "server sent non-TLS plaintext response".to_string(),
                        },
                    ));
                }
            }
            let rtype = hdr[0];
            if !matches!(rtype, 0x14 | 0x15 | 0x16 | 0x17) {
                return Err(if is_first_server_flight {
                    ConnectAttemptError::NonTls(LocalSendTransportError::InvalidHttpResponse {
                        detail: format!("non-TLS record byte 0x{rtype:02x}"),
                    })
                } else {
                    ConnectAttemptError::TrySchannel(LocalSendTransportError::TlsHandshakeFailed {
                        stage: "record_type",
                        detail: format!("unexpected record 0x{rtype:02x}"),
                    })
                });
            }
            let rlen = u16::from_be_bytes([hdr[3], hdr[4]]) as usize;
            if rlen > TLS13_MAX_RECORD_READ {
                return Err(if is_first_server_flight {
                    ConnectAttemptError::NonTls(LocalSendTransportError::InvalidHttpResponse {
                        detail: "oversized non-TLS record".to_string(),
                    })
                } else {
                    ConnectAttemptError::TrySchannel(LocalSendTransportError::TlsHandshakeFailed {
                        stage: "record_len",
                        detail: format!("record len {rlen} exceeds max"),
                    })
                });
            }
            let mut payload = vec![0u8; rlen];
            stream_read_exact_stage(sock, &mut payload, "tls_record", cancel_flag)
                .map_err(ConnectAttemptError::Fatal)?;
            Ok((rtype, hdr, payload))
        }

        enum ConnectAttemptError {
            Fatal(LocalSendTransportError),
            NonTls(LocalSendTransportError),
            TrySchannel(LocalSendTransportError),
        }

        struct ParsedServerHello {
            cipher: CipherSuite,
            server_pub: [u8; 32],
        }

        fn parse_server_hello_msg(body: &[u8]) -> Result<ParsedServerHello, ConnectAttemptError> {
            if body.len() < 38 {
                return Err(ConnectAttemptError::TrySchannel(
                    LocalSendTransportError::TlsHandshakeFailed {
                        stage: "server_hello",
                        detail: "ServerHello truncated".to_string(),
                    },
                ));
            }
            let mut pos = 0usize;
            let legacy_ver = u16::from_be_bytes([body[pos], body[pos + 1]]);
            pos += 2;
            if legacy_ver != 0x0303 {
                return Err(ConnectAttemptError::TrySchannel(
                    LocalSendTransportError::TlsHandshakeFailed {
                        stage: "server_hello",
                        detail: format!("legacy_version 0x{legacy_ver:04x}"),
                    },
                ));
            }
            if body[pos..pos + 32] == HRR_RANDOM {
                return Err(ConnectAttemptError::TrySchannel(
                    LocalSendTransportError::TlsHandshakeFailed {
                        stage: "hello_retry_request",
                        detail: "server requested HelloRetryRequest".to_string(),
                    },
                ));
            }
            pos += 32;
            let sid_len = body[pos] as usize;
            pos += 1;
            if pos + sid_len + 3 > body.len() {
                return Err(ConnectAttemptError::TrySchannel(
                    LocalSendTransportError::TlsHandshakeFailed {
                        stage: "server_hello",
                        detail: "invalid session id length".to_string(),
                    },
                ));
            }
            pos += sid_len;
            let cipher_u16 = u16::from_be_bytes([body[pos], body[pos + 1]]);
            pos += 2;
            let cipher = CipherSuite::from_u16(cipher_u16).ok_or_else(|| {
                ConnectAttemptError::TrySchannel(LocalSendTransportError::TlsHandshakeFailed {
                    stage: "cipher_suite",
                    detail: format!("unsupported cipher 0x{cipher_u16:04x}"),
                })
            })?;
            pos += 1; // compression_method
            if pos + 2 > body.len() {
                return Err(ConnectAttemptError::TrySchannel(
                    LocalSendTransportError::TlsHandshakeFailed {
                        stage: "server_hello",
                        detail: "ServerHello without TLS 1.3 extensions (likely TLS 1.2)".to_string(),
                    },
                ));
            }
            let exts_len = u16::from_be_bytes([body[pos], body[pos + 1]]) as usize;
            pos += 2;
            if pos + exts_len > body.len() {
                return Err(ConnectAttemptError::TrySchannel(
                    LocalSendTransportError::TlsHandshakeFailed {
                        stage: "server_hello",
                        detail: "truncated extensions".to_string(),
                    },
                ));
            }
            let exts = &body[pos..pos + exts_len];
            let mut ep = 0usize;
            let mut is_tls13 = false;
            let mut server_pub: Option<[u8; 32]> = None;
            while ep + 4 <= exts.len() {
                let et = u16::from_be_bytes([exts[ep], exts[ep + 1]]);
                let el = u16::from_be_bytes([exts[ep + 2], exts[ep + 3]]) as usize;
                ep += 4;
                if ep + el > exts.len() {
                    break;
                }
                let eb = &exts[ep..ep + el];
                ep += el;
                if et == 0x002b && eb.len() == 2 && eb == [0x03, 0x04] {
                    is_tls13 = true;
                } else if et == 0x0033 && eb.len() >= 4 {
                    let grp = u16::from_be_bytes([eb[0], eb[1]]);
                    let klen = u16::from_be_bytes([eb[2], eb[3]]) as usize;
                    if grp == 0x001d && klen == 32 && eb.len() == 4 + 32 {
                        let mut pk = [0u8; 32];
                        pk.copy_from_slice(&eb[4..36]);
                        server_pub = Some(pk);
                    }
                }
            }
            if !is_tls13 {
                return Err(ConnectAttemptError::TrySchannel(
                    LocalSendTransportError::TlsHandshakeFailed {
                        stage: "supported_versions",
                        detail: "server did not negotiate TLS 1.3".to_string(),
                    },
                ));
            }
            let Some(spub) = server_pub else {
                return Err(ConnectAttemptError::TrySchannel(
                    LocalSendTransportError::TlsHandshakeFailed {
                        stage: "key_share",
                        detail: "missing X25519 key_share in ServerHello".to_string(),
                    },
                ));
            };
            Ok(ParsedServerHello {
                cipher,
                server_pub: spub,
            })
        }

        fn extract_leaf_cert_sha256(body: &[u8]) -> Result<String, LocalSendTransportError> {
            if body.is_empty() {
                return Err(LocalSendTransportError::TlsHandshakeFailed {
                    stage: "certificate",
                    detail: "empty Certificate message".to_string(),
                });
            }
            let ctx_len = body[0] as usize;
            let mut pos = 1 + ctx_len;
            if pos + 3 > body.len() {
                return Err(LocalSendTransportError::TlsHandshakeFailed {
                    stage: "certificate",
                    detail: "truncated certificate_list".to_string(),
                });
            }
            let list_len =
                ((body[pos] as usize) << 16) | ((body[pos + 1] as usize) << 8) | (body[pos + 2] as usize);
            pos += 3;
            if list_len < 5 || pos + list_len > body.len() || pos + 3 > body.len() {
                return Err(LocalSendTransportError::TlsHandshakeFailed {
                    stage: "certificate",
                    detail: "empty certificate_list".to_string(),
                });
            }
            let cert_len =
                ((body[pos] as usize) << 16) | ((body[pos + 1] as usize) << 8) | (body[pos + 2] as usize);
            pos += 3;
            if cert_len == 0 || pos + cert_len > body.len() {
                return Err(LocalSendTransportError::TlsHandshakeFailed {
                    stage: "certificate",
                    detail: "invalid leaf cert length".to_string(),
                });
            }
            let digest = sha256(&body[pos..pos + cert_len]);
            let mut hex = String::with_capacity(64);
            for b in digest {
                hex.push_str(&format!("{b:02X}"));
            }
            Ok(hex)
        }

        fn build_handshake_msg(msg_type: u8, body: &[u8]) -> Vec<u8> {
            let len = body.len();
            let mut out = Vec::with_capacity(4 + len);
            out.push(msg_type);
            out.push(((len >> 16) & 0xFF) as u8);
            out.push(((len >> 8) & 0xFF) as u8);
            out.push((len & 0xFF) as u8);
            out.extend_from_slice(body);
            out
        }

        pub fn connect(
            mut sock: TcpStreamArc,
            target_ip: Ipv4Addr,
            cancel_flag: &AtomicBool,
        ) -> ConnectAttempt {
            if !should_accept_localsend_self_signed_cert(target_ip, true) {
                return ConnectAttempt::TrySchannelFallback(
                    LocalSendTransportError::TlsHandshakeFailed {
                        stage: "policy",
                        detail: "self-signed TLS disallowed for non-LAN IP".to_string(),
                    },
                );
            }

            let mut client_priv = [0u8; 32];
            if let Err(d) = fill_random(&mut client_priv) {
                return ConnectAttempt::TrySchannelFallback(
                    LocalSendTransportError::TlsHandshakeFailed {
                        stage: "rng_priv",
                        detail: d,
                    },
                );
            }
            let client_pub = x25519_public(&client_priv);
            let (ch_hs, ch_record) = match build_client_hello(&client_pub) {
                Ok(v) => v,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };
            if let Err(e) = stream_write_all(&mut sock, &ch_record, cancel_flag) {
                return ConnectAttempt::TrySchannelFallback(e);
            }
            let mut transcript = ch_hs;

            let mut hs_buf: Vec<u8> = Vec::with_capacity(8192);
            let mut first_flight = true;
            let sh_body = loop {
                while hs_buf.len() < 4
                    || hs_buf.len()
                        < 4 + (((hs_buf[1] as usize) << 16)
                            | ((hs_buf[2] as usize) << 8)
                            | (hs_buf[3] as usize))
                {
                    match read_tls_record_raw(&mut sock, cancel_flag, first_flight) {
                        Ok((0x14, _, _)) => {
                            first_flight = false;
                            continue;
                        }
                        Ok((0x15, _, p)) => {
                            let desc = if p.len() >= 2 { p[1] } else { 40 };
                            return ConnectAttempt::TrySchannelFallback(
                                LocalSendTransportError::TlsAlert(desc),
                            );
                        }
                        Ok((0x16, _, p)) => {
                            first_flight = false;
                            hs_buf.extend_from_slice(&p);
                        }
                        Ok((other, _, _)) => {
                            let err = LocalSendTransportError::TlsHandshakeFailed {
                                stage: "server_hello",
                                detail: format!("unexpected record 0x{other:02x}"),
                            };
                            return ConnectAttempt::TrySchannelFallback(err);
                        }
                        Err(ConnectAttemptError::NonTls(e)) => {
                            return ConnectAttempt::NonTlsPlaintext(e);
                        }
                        Err(ConnectAttemptError::Fatal(e)) => {
                            if matches!(e, LocalSendTransportError::Cancelled) {
                                return ConnectAttempt::NonTlsPlaintext(e);
                            }
                            return ConnectAttempt::TrySchannelFallback(e);
                        }
                        Err(ConnectAttemptError::TrySchannel(e)) => {
                            return ConnectAttempt::TrySchannelFallback(e);
                        }
                    }
                }
                let msg_type = hs_buf[0];
                let msg_len =
                    ((hs_buf[1] as usize) << 16) | ((hs_buf[2] as usize) << 8) | (hs_buf[3] as usize);
                if msg_type != 0x02 {
                    return ConnectAttempt::TrySchannelFallback(
                        LocalSendTransportError::TlsHandshakeFailed {
                            stage: "server_hello",
                            detail: format!("expected ServerHello 0x02, got 0x{msg_type:02x}"),
                        },
                    );
                }
                let raw_sh: Vec<u8> = hs_buf.drain(..4 + msg_len).collect();
                break raw_sh;
            };

            let sh = match parse_server_hello_msg(&sh_body[4..]) {
                Ok(v) => v,
                Err(ConnectAttemptError::TrySchannel(e))
                | Err(ConnectAttemptError::Fatal(e))
                | Err(ConnectAttemptError::NonTls(e)) => {
                    return ConnectAttempt::TrySchannelFallback(e);
                }
            };
            transcript.extend_from_slice(&sh_body);

            let shared_secret = x25519(&client_priv, &sh.server_pub);
            if shared_secret.iter().all(|&b| b == 0) {
                return ConnectAttempt::TrySchannelFallback(
                    LocalSendTransportError::TlsHandshakeFailed {
                        stage: "x25519",
                        detail: "all-zero ECDHE secret".to_string(),
                    },
                );
            }

            let cipher = sh.cipher;
            let zero_ikm = vec![0u8; cipher.hash_len()];
            let empty_hash = match cipher.hash(b"") {
                Ok(h) => h,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };
            let hs_hash = match cipher.hash(&transcript) {
                Ok(h) => h,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };
            let early_sec = match hkdf_extract(cipher, &[], &zero_ikm) {
                Ok(v) => v,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };
            let derived_early = match derive_secret(cipher, &early_sec, b"derived", &empty_hash) {
                Ok(v) => v,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };
            let hs_sec = match hkdf_extract(cipher, &derived_early, &shared_secret) {
                Ok(v) => v,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };
            let c_hs_sec = match derive_secret(cipher, &hs_sec, b"c hs traffic", &hs_hash) {
                Ok(v) => v,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };
            let s_hs_sec = match derive_secret(cipher, &hs_sec, b"s hs traffic", &hs_hash) {
                Ok(v) => v,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };

            let mut c_hs_state = match TrafficState::from_secret(cipher, c_hs_sec.clone()) {
                Ok(v) => v,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };
            let mut s_hs_state = match TrafficState::from_secret(cipher, s_hs_sec.clone()) {
                Ok(v) => v,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };

            let mut saw_encrypted_ext = false;
            let mut cert_req_ctx: Option<Vec<u8>> = None;
            let mut leaf_cert_sha256 = String::new();
            let mut saw_cert_verify = false;

            loop {
                while hs_buf.len() < 4
                    || hs_buf.len()
                        < 4 + (((hs_buf[1] as usize) << 16)
                            | ((hs_buf[2] as usize) << 8)
                            | (hs_buf[3] as usize))
                {
                    let (rtype, hdr, payload) =
                        match read_tls_record_raw(&mut sock, cancel_flag, false) {
                            Ok(v) => v,
                            Err(ConnectAttemptError::TrySchannel(e))
                            | Err(ConnectAttemptError::Fatal(e))
                            | Err(ConnectAttemptError::NonTls(e)) => {
                                return ConnectAttempt::TrySchannelFallback(e);
                            }
                        };
                    match rtype {
                        0x14 => continue,
                        0x15 => {
                            let desc = if payload.len() >= 2 { payload[1] } else { 40 };
                            return ConnectAttempt::TrySchannelFallback(
                                LocalSendTransportError::TlsAlert(desc),
                            );
                        }
                        0x17 => {
                            let (inner_type, inner_data) =
                                match s_hs_state.decrypt_record(&hdr, &payload) {
                                    Ok(v) => v,
                                    Err(e) => return ConnectAttempt::TrySchannelFallback(e),
                                };
                            match inner_type {
                                0x16 => hs_buf.extend_from_slice(&inner_data),
                                0x15 => {
                                    let desc = if inner_data.len() >= 2 {
                                        inner_data[1]
                                    } else {
                                        40
                                    };
                                    return ConnectAttempt::TrySchannelFallback(
                                        LocalSendTransportError::TlsAlert(desc),
                                    );
                                }
                                other => {
                                    return ConnectAttempt::TrySchannelFallback(
                                        LocalSendTransportError::TlsHandshakeFailed {
                                            stage: "handshake_inner",
                                            detail: format!("unexpected inner type 0x{other:02x}"),
                                        },
                                    );
                                }
                            }
                        }
                        other => {
                            return ConnectAttempt::TrySchannelFallback(
                                LocalSendTransportError::TlsHandshakeFailed {
                                    stage: "handshake_record",
                                    detail: format!("unexpected record 0x{other:02x}"),
                                },
                            );
                        }
                    }
                }

                let msg_type = hs_buf[0];
                let msg_len =
                    ((hs_buf[1] as usize) << 16) | ((hs_buf[2] as usize) << 8) | (hs_buf[3] as usize);
                let raw_msg: Vec<u8> = hs_buf.drain(..4 + msg_len).collect();
                let body = &raw_msg[4..];

                match msg_type {
                    0x08 => {
                        saw_encrypted_ext = true;
                        transcript.extend_from_slice(&raw_msg);
                    }
                    0x0d => {
                        if body.is_empty() {
                            return ConnectAttempt::TrySchannelFallback(
                                LocalSendTransportError::TlsHandshakeFailed {
                                    stage: "cert_request",
                                    detail: "empty CertificateRequest".to_string(),
                                },
                            );
                        }
                        let ctx_len = body[0] as usize;
                        if 1 + ctx_len + 2 > body.len() {
                            return ConnectAttempt::TrySchannelFallback(
                                LocalSendTransportError::TlsHandshakeFailed {
                                    stage: "cert_request",
                                    detail: "malformed CertificateRequest extensions".to_string(),
                                },
                            );
                        }
                        let exts_len =
                            u16::from_be_bytes([body[1 + ctx_len], body[2 + ctx_len]]) as usize;
                        let exts_start = 1 + ctx_len + 2;
                        if exts_start + exts_len > body.len() {
                            return ConnectAttempt::TrySchannelFallback(
                                LocalSendTransportError::TlsHandshakeFailed {
                                    stage: "cert_request",
                                    detail: "truncated CertificateRequest extensions".to_string(),
                                },
                            );
                        }
                        let cr_exts = &body[exts_start..exts_start + exts_len];
                        let mut ep = 0usize;
                        let mut saw_sig_algs = false;
                        let mut supports_p256 = false;
                        while ep + 4 <= cr_exts.len() {
                            let et = u16::from_be_bytes([cr_exts[ep], cr_exts[ep + 1]]);
                            let el = u16::from_be_bytes([cr_exts[ep + 2], cr_exts[ep + 3]]) as usize;
                            ep += 4;
                            if ep + el > cr_exts.len() {
                                break;
                            }
                            let eb = &cr_exts[ep..ep + el];
                            ep += el;
                            if et == 0x000d && eb.len() >= 2 {
                                saw_sig_algs = true;
                                let list_len = u16::from_be_bytes([eb[0], eb[1]]) as usize;
                                let mut sp = 2usize;
                                while sp + 1 < (2 + list_len).min(eb.len()) {
                                    let scheme = u16::from_be_bytes([eb[sp], eb[sp + 1]]);
                                    if scheme == 0x0403 {
                                        supports_p256 = true;
                                        break;
                                    }
                                    sp += 2;
                                }
                            }
                        }
                        if saw_sig_algs && !supports_p256 {
                            return ConnectAttempt::TrySchannelFallback(
                                LocalSendTransportError::TlsHandshakeFailed {
                                    stage: "cert_request_sigalg",
                                    detail: "server CertificateRequest omitted ecdsa_secp256r1_sha256 (0x0403)"
                                        .to_string(),
                                },
                            );
                        }
                        cert_req_ctx = Some(body[1..1 + ctx_len].to_vec());
                        transcript.extend_from_slice(&raw_msg);
                    }
                    0x0b => {
                        if !should_accept_localsend_self_signed_cert(target_ip, true) {
                            return ConnectAttempt::TrySchannelFallback(
                                LocalSendTransportError::TlsHandshakeFailed {
                                    stage: "cert_policy",
                                    detail: "peer cert rejected by LAN policy".to_string(),
                                },
                            );
                        }
                        match extract_leaf_cert_sha256(body) {
                            Ok(fp) => leaf_cert_sha256 = fp,
                            Err(e) => return ConnectAttempt::TrySchannelFallback(e),
                        }
                        transcript.extend_from_slice(&raw_msg);
                    }
                    0x0f => {
                        if body.len() < 4 {
                            return ConnectAttempt::TrySchannelFallback(
                                LocalSendTransportError::TlsHandshakeFailed {
                                    stage: "cert_verify",
                                    detail: "malformed CertificateVerify".to_string(),
                                },
                            );
                        }
                        let sig_len = u16::from_be_bytes([body[2], body[3]]) as usize;
                        if sig_len == 0 || 4 + sig_len > body.len() {
                            return ConnectAttempt::TrySchannelFallback(
                                LocalSendTransportError::TlsHandshakeFailed {
                                    stage: "cert_verify",
                                    detail: "invalid CertificateVerify signature".to_string(),
                                },
                            );
                        }
                        saw_cert_verify = true;
                        transcript.extend_from_slice(&raw_msg);
                    }
                    0x14 => {
                        if !saw_encrypted_ext || leaf_cert_sha256.is_empty() || !saw_cert_verify {
                            return ConnectAttempt::TrySchannelFallback(
                                LocalSendTransportError::TlsHandshakeFailed {
                                    stage: "handshake_order",
                                    detail: "missing server Certificate/Verify before Finished".to_string(),
                                },
                            );
                        }
                        let pre_sf_hash = match cipher.hash(&transcript) {
                            Ok(v) => v,
                            Err(e) => return ConnectAttempt::TrySchannelFallback(e),
                        };
                        let sf_key = match hkdf_expand_label(
                            cipher,
                            &s_hs_sec,
                            b"finished",
                            b"",
                            cipher.hash_len(),
                        ) {
                            Ok(v) => v,
                            Err(e) => return ConnectAttempt::TrySchannelFallback(e),
                        };
                        let expected_sf = match cipher.hmac_chunks(&sf_key, &[&pre_sf_hash]) {
                            Ok(v) => v,
                            Err(e) => return ConnectAttempt::TrySchannelFallback(e),
                        };
                        if expected_sf.len() != body.len() {
                            return ConnectAttempt::TrySchannelFallback(
                                LocalSendTransportError::TlsHandshakeFailed {
                                    stage: "server_finished",
                                    detail: "ServerFinished length mismatch".to_string(),
                                },
                            );
                        }
                        let mut diff = 0u8;
                        for (a, b) in expected_sf.iter().zip(body.iter()) {
                            diff |= a ^ b;
                        }
                        if diff != 0 {
                            return ConnectAttempt::TrySchannelFallback(
                                LocalSendTransportError::TlsHandshakeFailed {
                                    stage: "server_finished",
                                    detail: "ServerFinished HMAC verify failed".to_string(),
                                },
                            );
                        }
                        transcript.extend_from_slice(&raw_msg);
                        break;
                    }
                    other => {
                        return ConnectAttempt::TrySchannelFallback(
                            LocalSendTransportError::TlsHandshakeFailed {
                                stage: "handshake_msg",
                                detail: format!("unexpected msg 0x{other:02x}"),
                            },
                        );
                    }
                }
            }

            // Compute application traffic secrets from Hash(ClientHello .. ServerFinished)
            let sf_hash = match cipher.hash(&transcript) {
                Ok(v) => v,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };
            let derived_hs = match derive_secret(cipher, &hs_sec, b"derived", &empty_hash) {
                Ok(v) => v,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };
            let master_sec = match hkdf_extract(cipher, &derived_hs, &zero_ikm) {
                Ok(v) => v,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };
            let c_ap_sec = match derive_secret(cipher, &master_sec, b"c ap traffic", &sf_hash) {
                Ok(v) => v,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };
            let s_ap_sec = match derive_secret(cipher, &master_sec, b"s ap traffic", &sf_hash) {
                Ok(v) => v,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };

            let read_state = match TrafficState::from_secret(cipher, s_ap_sec) {
                Ok(v) => v,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };
            let write_state = match TrafficState::from_secret(cipher, c_ap_sec) {
                Ok(v) => v,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };

            // Send plaintext CCS + encrypted mTLS ClientCertificate & CertificateVerify (if requested) + ClientFinished
            let mut client_flight = Vec::with_capacity(768);
            client_flight.extend_from_slice(&[0x14, 0x03, 0x03, 0x00, 0x01, 0x01]);
            if let Some(ctx) = cert_req_ctx {
                let identity = match localsend_client_identity() {
                    Ok(id) => id,
                    Err(detail) => {
                        return ConnectAttempt::TrySchannelFallback(
                            LocalSendTransportError::TlsHandshakeFailed {
                                stage: "client_identity",
                                detail,
                            },
                        );
                    }
                };
                let cder = &identity.cert_der;
                let list_len = 3usize + cder.len() + 2;
                let mut cert_body = Vec::with_capacity(4 + ctx.len() + list_len);
                cert_body.push(ctx.len() as u8);
                cert_body.extend_from_slice(&ctx);
                cert_body.push(((list_len >> 16) & 0xFF) as u8);
                cert_body.push(((list_len >> 8) & 0xFF) as u8);
                cert_body.push((list_len & 0xFF) as u8);
                cert_body.push(((cder.len() >> 16) & 0xFF) as u8);
                cert_body.push(((cder.len() >> 8) & 0xFF) as u8);
                cert_body.push((cder.len() & 0xFF) as u8);
                cert_body.extend_from_slice(cder);
                cert_body.extend_from_slice(&[0x00, 0x00]);
                let cert_hs = build_handshake_msg(0x0b, &cert_body);
                transcript.extend_from_slice(&cert_hs);
                if let Err(e) = c_hs_state.encrypt_into(0x16, &cert_hs, &mut client_flight) {
                    return ConnectAttempt::TrySchannelFallback(e);
                }

                // RFC 8446 Section 4.4.3 client CertificateVerify signed with ecdsa_secp256r1_sha256 (0x0403)
                let cv_hash = match cipher.hash(&transcript) {
                    Ok(v) => v,
                    Err(e) => return ConnectAttempt::TrySchannelFallback(e),
                };
                let mut signed_content = Vec::with_capacity(64 + 34 + cv_hash.len());
                signed_content.resize(64, 0x20);
                signed_content.extend_from_slice(b"TLS 1.3, client CertificateVerify");
                signed_content.push(0x00);
                signed_content.extend_from_slice(&cv_hash);
                let sign_digest = sha256(&signed_content);
                let sig_der = match identity.keypair.sign_sha256_der(&sign_digest) {
                    Ok(s) => s,
                    Err(detail) => {
                        return ConnectAttempt::TrySchannelFallback(
                            LocalSendTransportError::TlsHandshakeFailed {
                                stage: "client_cert_verify",
                                detail,
                            },
                        );
                    }
                };
                let mut cv_body = Vec::with_capacity(4 + sig_der.len());
                push_u16(&mut cv_body, 0x0403);
                push_u16(&mut cv_body, sig_der.len() as u16);
                cv_body.extend_from_slice(&sig_der);
                let cv_hs = build_handshake_msg(0x0f, &cv_body);
                transcript.extend_from_slice(&cv_hs);
                if let Err(e) = c_hs_state.encrypt_into(0x16, &cv_hs, &mut client_flight) {
                    return ConnectAttempt::TrySchannelFallback(e);
                }
            }
            let pre_cf_hash = match cipher.hash(&transcript) {
                Ok(v) => v,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };
            let cf_key = match hkdf_expand_label(
                cipher,
                &c_hs_sec,
                b"finished",
                b"",
                cipher.hash_len(),
            ) {
                Ok(v) => v,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };
            let cf_verify = match cipher.hmac_chunks(&cf_key, &[&pre_cf_hash]) {
                Ok(v) => v,
                Err(e) => return ConnectAttempt::TrySchannelFallback(e),
            };
            let cf_hs = build_handshake_msg(0x14, &cf_verify);
            if let Err(e) = c_hs_state.encrypt_into(0x16, &cf_hs, &mut client_flight) {
                return ConnectAttempt::TrySchannelFallback(e);
            }
            if let Err(e) = stream_write_all(&mut sock, &client_flight, cancel_flag) {
                return ConnectAttempt::TrySchannelFallback(e);
            }

            ConnectAttempt::Connected(Tls13Stream {
                sock,
                read_state,
                write_state,
                plain_rx: Vec::new(),
                plain_pos: 0,
                hs_rx: Vec::new(),
                eof: false,
                leaf_cert_sha256,
            })
        }

        impl Tls13Stream {
            pub fn write_all_batched(
                &mut self,
                data: &[u8],
                cancel_flag: &AtomicBool,
            ) -> Result<(), LocalSendTransportError> {
                if data.is_empty() {
                    return Ok(());
                }
                let mut wire = Vec::with_capacity(data.len() + 128);
                for chunk in data.chunks(TLS13_MAX_PLAINTEXT) {
                    self.write_state.encrypt_into(0x17, chunk, &mut wire)?;
                }
                stream_write_all(&mut self.sock, &wire, cancel_flag)
            }

            pub fn read_chunk(
                &mut self,
                out: &mut [u8],
                cancel_flag: &AtomicBool,
            ) -> Result<usize, LocalSendTransportError> {
                if out.is_empty() {
                    return Ok(0);
                }
                loop {
                    if self.plain_pos < self.plain_rx.len() {
                        let avail = &self.plain_rx[self.plain_pos..];
                        let take = avail.len().min(out.len());
                        out[..take].copy_from_slice(&avail[..take]);
                        self.plain_pos += take;
                        if self.plain_pos >= self.plain_rx.len() {
                            self.plain_rx.clear();
                            self.plain_pos = 0;
                        }
                        return Ok(take);
                    }
                    if self.eof {
                        return Ok(0);
                    }
                    let mut hdr = [0u8; 5];
                    let n = stream_read_chunk(&mut self.sock, &mut hdr[..1], cancel_flag)?;
                    if n == 0 {
                        self.eof = true;
                        return Ok(0);
                    }
                    stream_read_exact_stage(&mut self.sock, &mut hdr[1..], "app_hdr", cancel_flag)?;
                    let rtype = hdr[0];
                    let rlen = u16::from_be_bytes([hdr[3], hdr[4]]) as usize;
                    if rlen > TLS13_MAX_RECORD_READ {
                        return Err(LocalSendTransportError::TlsHandshakeFailed {
                            stage: "app_record_len",
                            detail: format!("oversized record {rlen}"),
                        });
                    }
                    let mut payload = vec![0u8; rlen];
                    stream_read_exact_stage(&mut self.sock, &mut payload, "app_body", cancel_flag)?;
                    match rtype {
                        0x14 => continue,
                        0x15 => {
                            let desc = if payload.len() >= 2 { payload[1] } else { 0 };
                            if desc == 0 {
                                self.eof = true;
                                return Ok(0);
                            }
                            return Err(LocalSendTransportError::TlsAlert(desc));
                        }
                        0x17 => {
                            let (inner_type, inner_data) =
                                self.read_state.decrypt_record(&hdr, &payload)?;
                            match inner_type {
                                0x17 => {
                                    self.plain_rx.extend_from_slice(&inner_data);
                                    self.plain_pos = 0;
                                }
                                0x16 => {
                                    self.hs_rx.extend_from_slice(&inner_data);
                                    self.process_post_handshake(cancel_flag)?;
                                }
                                0x15 => {
                                    let desc = if inner_data.len() >= 2 {
                                        inner_data[1]
                                    } else {
                                        0
                                    };
                                    if desc == 0 {
                                        self.eof = true;
                                        return Ok(0);
                                    }
                                    return Err(LocalSendTransportError::TlsAlert(desc));
                                }
                                0x14 => continue,
                                other => {
                                    return Err(LocalSendTransportError::TlsHandshakeFailed {
                                        stage: "app_inner",
                                        detail: format!("unexpected inner type 0x{other:02x}"),
                                    });
                                }
                            }
                        }
                        other => {
                            return Err(LocalSendTransportError::TlsHandshakeFailed {
                                stage: "app_record",
                                detail: format!("unexpected record 0x{other:02x}"),
                            });
                        }
                    }
                }
            }

            fn process_post_handshake(
                &mut self,
                cancel_flag: &AtomicBool,
            ) -> Result<(), LocalSendTransportError> {
                while self.hs_rx.len() >= 4 {
                    let msg_len = ((self.hs_rx[1] as usize) << 16)
                        | ((self.hs_rx[2] as usize) << 8)
                        | (self.hs_rx[3] as usize);
                    if self.hs_rx.len() < 4 + msg_len {
                        break;
                    }
                    let msg_type = self.hs_rx[0];
                    let raw: Vec<u8> = self.hs_rx.drain(..4 + msg_len).collect();
                    if msg_type == 0x04 {
                        // Post-handshake NewSessionTicket ignored cleanly
                        continue;
                    } else if msg_type == 0x18 && raw.len() == 5 {
                        let req_upd = raw[4];
                        self.read_state.update_key()?;
                        if req_upd == 1 {
                            let ku_msg = build_handshake_msg(0x18, &[0]);
                            let mut wire = Vec::with_capacity(64);
                            self.write_state.encrypt_into(0x16, &ku_msg, &mut wire)?;
                            stream_write_all(&mut self.sock, &wire, cancel_flag)?;
                            self.write_state.update_key()?;
                        }
                    }
                }
                Ok(())
            }

            pub fn send_close_notify(&mut self, cancel_flag: &AtomicBool) {
                let mut wire = Vec::with_capacity(48);
                if self.write_state.encrypt_into(0x15, &[1, 0], &mut wire).is_ok() {
                    let _ = stream_write_all(&mut self.sock, &wire, cancel_flag);
                }
            }
        }

        pub(in crate::localsend) mod server {
            use super::*;
            use crate::win_cng::EcdhP256KeyPair;

            const MAX_CLIENT_HELLO_BYTES: usize = 32 * 1024;

            struct ParsedClientHello {
                sid: Vec<u8>,
                cipher: CipherSuite,
                supports_tls13: bool,
                supports_x25519: bool,
                supports_p256: bool,
                x25519_pub: Option<[u8; 32]>,
                p256_pub: Option<[u8; 65]>,
                alpn_http11: bool,
            }

            fn tls_err(stage: &'static str, detail: impl Into<String>) -> LocalSendTransportError {
                LocalSendTransportError::TlsHandshakeFailed {
                    stage,
                    detail: detail.into(),
                }
            }

            fn read_client_hello_handshake_msg(
                sock: &mut TcpStreamArc,
                hs_buf: &mut Vec<u8>,
                cancel: &AtomicBool,
            ) -> Result<Vec<u8>, LocalSendTransportError> {
                loop {
                    if hs_buf.len() >= 4 {
                        let mlen = ((hs_buf[1] as usize) << 16)
                            | ((hs_buf[2] as usize) << 8)
                            | (hs_buf[3] as usize);
                        if mlen > MAX_CLIENT_HELLO_BYTES {
                            return Err(tls_err("srv_ch_len", "ClientHello exceeds 32 KiB limit"));
                        }
                        if hs_buf.len() >= 4 + mlen {
                            if hs_buf[0] != 0x01 {
                                return Err(tls_err(
                                    "srv_ch_type",
                                    format!("expected ClientHello 0x01 got 0x{:02x}", hs_buf[0]),
                                ));
                            }
                            return Ok(hs_buf.drain(..4 + mlen).collect());
                        }
                    }
                    let (rtype, _hdr, payload) = read_tls_record_raw(sock, cancel, false).map_err(|e| {
                        match e {
                            ConnectAttemptError::Fatal(t)
                            | ConnectAttemptError::NonTls(t)
                            | ConnectAttemptError::TrySchannel(t) => t,
                        }
                    })?;
                    if rtype == 0x14 {
                        continue;
                    }
                    if rtype == 0x15 {
                        let desc = if payload.len() >= 2 { payload[1] } else { 0 };
                        return Err(LocalSendTransportError::TlsAlert(desc));
                    }
                    if rtype != 0x16 {
                        return Err(tls_err("srv_ch_rec", format!("unexpected record 0x{rtype:02x}")));
                    }
                    if hs_buf.len().saturating_add(payload.len()) > MAX_CLIENT_HELLO_BYTES {
                        return Err(tls_err("srv_ch_oom", "ClientHello buffer overflow"));
                    }
                    hs_buf.extend_from_slice(&payload);
                }
            }

            fn parse_client_hello(raw_msg: &[u8]) -> Result<ParsedClientHello, LocalSendTransportError> {
                if raw_msg.len() < 4 || raw_msg[0] != 0x01 {
                    return Err(tls_err("srv_ch", "malformed ClientHello header"));
                }
                let body = &raw_msg[4..];
                if body.len() < 38 {
                    return Err(tls_err("srv_ch", "ClientHello truncated"));
                }
                let mut pos = 34usize; // legacy_version (2) + random (32)
                let sid_len = body[pos] as usize;
                pos += 1;
                if sid_len > 32 || pos + sid_len + 2 > body.len() {
                    return Err(tls_err("srv_ch_sid", "invalid session_id length"));
                }
                let sid = body[pos..pos + sid_len].to_vec();
                pos += sid_len;

                let cs_len = u16::from_be_bytes([body[pos], body[pos + 1]]) as usize;
                pos += 2;
                if cs_len < 2 || cs_len % 2 != 0 || pos + cs_len >= body.len() {
                    return Err(tls_err("srv_ch_cs", "invalid cipher_suites length"));
                }
                let mut chosen_cipher: Option<CipherSuite> = None;
                for pair in body[pos..pos + cs_len].chunks_exact(2) {
                    let suite_id = u16::from_be_bytes([pair[0], pair[1]]);
                    if chosen_cipher.is_none() {
                        chosen_cipher = CipherSuite::from_u16(suite_id);
                    }
                }
                pos += cs_len;
                let cipher = chosen_cipher
                    .ok_or_else(|| tls_err("srv_ch_cs", "no mutually supported TLS 1.3 cipher suite"))?;

                let comp_len = body[pos] as usize;
                pos += 1;
                if pos + comp_len + 2 > body.len() {
                    return Err(tls_err("srv_ch_exts", "missing ClientHello extensions"));
                }
                pos += comp_len;

                let exts_len = u16::from_be_bytes([body[pos], body[pos + 1]]) as usize;
                pos += 2;
                if pos + exts_len > body.len() {
                    return Err(tls_err("srv_ch_exts", "truncated ClientHello extensions"));
                }
                let exts = &body[pos..pos + exts_len];

                let mut supports_tls13 = false;
                let mut supports_x25519 = false;
                let mut supports_p256 = false;
                let mut x25519_pub: Option<[u8; 32]> = None;
                let mut p256_pub: Option<[u8; 65]> = None;
                let mut alpn_http11 = false;

                let mut ep = 0usize;
                while ep + 4 <= exts.len() {
                    let et = u16::from_be_bytes([exts[ep], exts[ep + 1]]);
                    let el = u16::from_be_bytes([exts[ep + 2], exts[ep + 3]]) as usize;
                    ep += 4;
                    if ep + el > exts.len() {
                        break;
                    }
                    let eb = &exts[ep..ep + el];
                    ep += el;

                    match et {
                        0x002b if !eb.is_empty() => {
                            let list_len = (eb[0] as usize).min(eb.len() - 1);
                            for vp in eb[1..1 + list_len].chunks_exact(2) {
                                if vp == [0x03, 0x04] {
                                    supports_tls13 = true;
                                }
                            }
                        }
                        0x000a if eb.len() >= 2 => {
                            let list_len = (u16::from_be_bytes([eb[0], eb[1]]) as usize).min(eb.len() - 2);
                            for gp in eb[2..2 + list_len].chunks_exact(2) {
                                match u16::from_be_bytes([gp[0], gp[1]]) {
                                    0x001d => supports_x25519 = true,
                                    0x0017 => supports_p256 = true,
                                    _ => {} // Ignore GREASE / PQ / unsupported groups cleanly
                                }
                            }
                        }
                        0x0033 if eb.len() >= 2 => {
                            let list_len = (u16::from_be_bytes([eb[0], eb[1]]) as usize).min(eb.len() - 2);
                            let mut kp = 2usize;
                            let end = 2 + list_len;
                            while kp + 4 <= end {
                                let grp = u16::from_be_bytes([eb[kp], eb[kp + 1]]);
                                let klen = u16::from_be_bytes([eb[kp + 2], eb[kp + 3]]) as usize;
                                kp += 4;
                                if kp + klen > end {
                                    break;
                                }
                                let kbytes = &eb[kp..kp + klen];
                                kp += klen;
                                if grp == 0x001d && klen == 32 && x25519_pub.is_none() {
                                    let mut pk = [0u8; 32];
                                    pk.copy_from_slice(kbytes);
                                    x25519_pub = Some(pk);
                                } else if grp == 0x0017 && klen == 65 && kbytes[0] == 0x04 && p256_pub.is_none() {
                                    let mut pk = [0u8; 65];
                                    pk.copy_from_slice(kbytes);
                                    p256_pub = Some(pk);
                                }
                            }
                        }
                        0x0010 if eb.len() >= 2 => {
                            let list_len = (u16::from_be_bytes([eb[0], eb[1]]) as usize).min(eb.len() - 2);
                            let mut ap = 2usize;
                            let end = 2 + list_len;
                            while ap < end {
                                let plen = eb[ap] as usize;
                                ap += 1;
                                if plen == 0 || ap + plen > end {
                                    break;
                                }
                                if &eb[ap..ap + plen] == b"http/1.1" {
                                    alpn_http11 = true;
                                }
                                ap += plen;
                            }
                        }
                        _ => {}
                    }
                }

                Ok(ParsedClientHello {
                    sid,
                    cipher,
                    supports_tls13,
                    supports_x25519,
                    supports_p256,
                    x25519_pub,
                    p256_pub,
                    alpn_http11,
                })
            }

            pub fn accept(
                sock_arc: Arc<TcpStream>,
                cancel_flag: &AtomicBool,
            ) -> Result<Tls13Stream, LocalSendTransportError> {
                let mut sock = TcpStreamArc(sock_arc);
                let mut hs_buf = Vec::new();
                let ch1_raw = read_client_hello_handshake_msg(&mut sock, &mut hs_buf, cancel_flag)?;
                let ch1 = parse_client_hello(&ch1_raw)?;
                if !ch1.supports_tls13 {
                    return Err(tls_err("srv_ver", "client did not offer TLS 1.3 (0x0304)"));
                }

                let mut transcript = Vec::with_capacity(ch1_raw.len() + 2048);
                let mut ch_active = ch1;

                if ch_active.x25519_pub.is_none() && ch_active.p256_pub.is_none() {
                    let hrr_group: u16 = if ch_active.supports_x25519 {
                        0x001d
                    } else if ch_active.supports_p256 {
                        0x0017
                    } else {
                        return Err(tls_err("srv_hrr", "client offered neither x25519 nor secp256r1"));
                    };

                    let mut hrr_body = Vec::with_capacity(96);
                    push_u16(&mut hrr_body, 0x0303);
                    hrr_body.extend_from_slice(&HRR_RANDOM);
                    hrr_body.push(ch_active.sid.len() as u8);
                    hrr_body.extend_from_slice(&ch_active.sid);
                    push_u16(&mut hrr_body, ch_active.cipher.to_u16());
                    hrr_body.push(0x00);

                    let mut hrr_exts = Vec::with_capacity(16);
                    push_ext(&mut hrr_exts, 0x002b, &[0x03, 0x04]);
                    push_ext(&mut hrr_exts, 0x0033, &hrr_group.to_be_bytes());
                    push_u16(&mut hrr_body, hrr_exts.len() as u16);
                    hrr_body.extend_from_slice(&hrr_exts);

                    let hrr_hs = build_handshake_msg(0x02, &hrr_body);
                    let mut hrr_wire = Vec::with_capacity(16 + hrr_hs.len());
                    hrr_wire.extend_from_slice(&[0x16, 0x03, 0x03]);
                    push_u16(&mut hrr_wire, hrr_hs.len() as u16);
                    hrr_wire.extend_from_slice(&hrr_hs);
                    hrr_wire.extend_from_slice(&[0x14, 0x03, 0x03, 0x00, 0x01, 0x01]);
                    stream_write_all(&mut sock, &hrr_wire, cancel_flag)?;

                    let ch1_hash = ch_active.cipher.hash(&ch1_raw)?;
                    transcript.extend_from_slice(&[0xFE, 0x00, 0x00, ch1_hash.len() as u8]);
                    transcript.extend_from_slice(&ch1_hash);
                    transcript.extend_from_slice(&hrr_hs);

                    let ch2_raw = read_client_hello_handshake_msg(&mut sock, &mut hs_buf, cancel_flag)?;
                    let ch2 = parse_client_hello(&ch2_raw)?;
                    if !ch2.supports_tls13 || ch2.cipher != ch_active.cipher {
                        return Err(tls_err("srv_ch2", "ClientHello2 parameters incompatible after HRR"));
                    }
                    transcript.extend_from_slice(&ch2_raw);
                    ch_active = ch2;
                } else {
                    transcript.extend_from_slice(&ch1_raw);
                }

                let cipher = ch_active.cipher;
                let (selected_group, server_kex_pub, shared): (u16, Vec<u8>, Vec<u8>) =
                    if let Some(cpub) = ch_active.x25519_pub {
                        let mut s_priv = [0u8; 32];
                        fill_random(&mut s_priv).map_err(|d| tls_err("srv_x25519_rng", d))?;
                        let s_pub = x25519_public(&s_priv);
                        let ss = x25519(&s_priv, &cpub);
                        (0x001d, s_pub.to_vec(), ss.to_vec())
                    } else if let Some(cpub_p256) = ch_active.p256_pub {
                        let kp = EcdhP256KeyPair::generate()
                            .map_err(|d| tls_err("srv_p256_gen", d))?;
                        let ss = kp
                            .agree_shared_secret(&cpub_p256)
                            .map_err(|d| tls_err("srv_p256_agree", d))?;
                        (0x0017, kp.public_key_sec1().to_vec(), ss.to_vec())
                    } else {
                        return Err(tls_err("srv_kex", "missing supported X25519/P-256 key_share"));
                    };

                let mut server_random = [0u8; 32];
                fill_random(&mut server_random).map_err(|d| tls_err("srv_rng", d))?;
                if server_random == HRR_RANDOM {
                    server_random[0] ^= 0x01;
                }

                let mut sh_body = Vec::with_capacity(140);
                push_u16(&mut sh_body, 0x0303);
                sh_body.extend_from_slice(&server_random);
                sh_body.push(ch_active.sid.len() as u8);
                sh_body.extend_from_slice(&ch_active.sid);
                push_u16(&mut sh_body, cipher.to_u16());
                sh_body.push(0x00);

                let mut ks_srv = Vec::with_capacity(4 + server_kex_pub.len());
                push_u16(&mut ks_srv, selected_group);
                push_u16(&mut ks_srv, server_kex_pub.len() as u16);
                ks_srv.extend_from_slice(&server_kex_pub);
                let mut sh_exts = Vec::with_capacity(12 + ks_srv.len());
                push_ext(&mut sh_exts, 0x002b, &[0x03, 0x04]);
                push_ext(&mut sh_exts, 0x0033, &ks_srv);
                push_u16(&mut sh_body, sh_exts.len() as u16);
                sh_body.extend_from_slice(&sh_exts);

                let sh_hs = build_handshake_msg(0x02, &sh_body);
                transcript.extend_from_slice(&sh_hs);

                let mut sh_wire = Vec::with_capacity(16 + sh_hs.len());
                sh_wire.extend_from_slice(&[0x16, 0x03, 0x03]);
                push_u16(&mut sh_wire, sh_hs.len() as u16);
                sh_wire.extend_from_slice(&sh_hs);
                sh_wire.extend_from_slice(&[0x14, 0x03, 0x03, 0x00, 0x01, 0x01]);
                stream_write_all(&mut sock, &sh_wire, cancel_flag)?;

                let zero_ikm = vec![0u8; cipher.hash_len()];
                let empty_hash = cipher.hash(b"")?;
                let hs_hash = cipher.hash(&transcript)?;
                let early_sec = hkdf_extract(cipher, &[], &zero_ikm)?;
                let derived_early = derive_secret(cipher, &early_sec, b"derived", &empty_hash)?;
                let hs_sec = hkdf_extract(cipher, &derived_early, &shared)?;
                let c_hs_sec = derive_secret(cipher, &hs_sec, b"c hs traffic", &hs_hash)?;
                let s_hs_sec = derive_secret(cipher, &hs_sec, b"s hs traffic", &hs_hash)?;
                let mut c_hs_state = TrafficState::from_secret(cipher, c_hs_sec.clone())?;
                let mut s_hs_state = TrafficState::from_secret(cipher, s_hs_sec.clone())?;

                // EncryptedExtensions (0x08): advertise ALPN "http/1.1" if client offered it
                let ee_body = if ch_active.alpn_http11 {
                    let mut b = Vec::with_capacity(16);
                    let alpn_payload = [0x00, 0x09, 0x08, b'h', b't', b't', b'p', b'/', b'1', b'.', b'1'];
                    let mut exts = Vec::with_capacity(15);
                    push_ext(&mut exts, 0x0010, &alpn_payload);
                    push_u16(&mut b, exts.len() as u16);
                    b.extend_from_slice(&exts);
                    b
                } else {
                    vec![0x00, 0x00]
                };
                let ee_hs = build_handshake_msg(0x08, &ee_body);
                transcript.extend_from_slice(&ee_hs);

                // Certificate (0x0b) using unified X.509 v3 DER identity matching JSON fingerprint
                let identity = localsend_client_identity().map_err(|d| tls_err("srv_id", d))?;
                let cder = &identity.cert_der;
                let list_len = 3 + cder.len() + 2;
                let mut cert_body = Vec::with_capacity(4 + list_len);
                cert_body.push(0x00);
                cert_body.push(((list_len >> 16) & 0xFF) as u8);
                cert_body.push(((list_len >> 8) & 0xFF) as u8);
                cert_body.push((list_len & 0xFF) as u8);
                cert_body.push(((cder.len() >> 16) & 0xFF) as u8);
                cert_body.push(((cder.len() >> 8) & 0xFF) as u8);
                cert_body.push((cder.len() & 0xFF) as u8);
                cert_body.extend_from_slice(cder);
                cert_body.extend_from_slice(&[0x00, 0x00]);
                let cert_hs = build_handshake_msg(0x0b, &cert_body);
                transcript.extend_from_slice(&cert_hs);

                // CertificateVerify (0x0f): ecdsa_secp256r1_sha256 (0x0403)
                let cv_hash = cipher.hash(&transcript)?;
                let mut signed_content = Vec::with_capacity(64 + 34 + cv_hash.len());
                signed_content.resize(64, 0x20);
                signed_content.extend_from_slice(b"TLS 1.3, server CertificateVerify");
                signed_content.push(0x00);
                signed_content.extend_from_slice(&cv_hash);
                let digest = sha256(&signed_content);
                let sig_der = identity
                    .keypair
                    .sign_sha256_der(&digest)
                    .map_err(|d| tls_err("srv_cv_sign", d))?;
                let mut cv_body = Vec::with_capacity(4 + sig_der.len());
                push_u16(&mut cv_body, 0x0403);
                push_u16(&mut cv_body, sig_der.len() as u16);
                cv_body.extend_from_slice(&sig_der);
                let cv_hs = build_handshake_msg(0x0f, &cv_body);
                transcript.extend_from_slice(&cv_hs);

                // ServerFinished (0x14)
                let pre_sf_hash = cipher.hash(&transcript)?;
                let sf_key = hkdf_expand_label(cipher, &s_hs_sec, b"finished", b"", cipher.hash_len())?;
                let sf_verify = cipher.hmac_chunks(&sf_key, &[&pre_sf_hash])?;
                let sf_hs = build_handshake_msg(0x14, &sf_verify);
                transcript.extend_from_slice(&sf_hs);

                // Derive application traffic secrets at Hash(ClientHello .. ServerFinished)
                let sf_hash = cipher.hash(&transcript)?;
                let derived_hs = derive_secret(cipher, &hs_sec, b"derived", &empty_hash)?;
                let master_sec = hkdf_extract(cipher, &derived_hs, &zero_ikm)?;
                let c_ap_sec = derive_secret(cipher, &master_sec, b"c ap traffic", &sf_hash)?;
                let s_ap_sec = derive_secret(cipher, &master_sec, b"s ap traffic", &sf_hash)?;
                let read_state = TrafficState::from_secret(cipher, c_ap_sec)?;
                let write_state = TrafficState::from_secret(cipher, s_ap_sec)?;

                let mut flight = Vec::with_capacity(
                    ee_hs.len() + cert_hs.len() + cv_hs.len() + sf_hs.len(),
                );
                flight.extend_from_slice(&ee_hs);
                flight.extend_from_slice(&cert_hs);
                flight.extend_from_slice(&cv_hs);
                flight.extend_from_slice(&sf_hs);

                let mut enc_flight = Vec::with_capacity(flight.len() + 64);
                for chunk in flight.chunks(TLS13_MAX_PLAINTEXT) {
                    s_hs_state.encrypt_into(0x16, chunk, &mut enc_flight)?;
                }
                stream_write_all(&mut sock, &enc_flight, cancel_flag)?;

                // Read client Finished under c_hs_state (handling CCS / fragmented handshake)
                let mut cli_hs = Vec::new();
                loop {
                    while cli_hs.len() < 4
                        || cli_hs.len()
                            < 4 + (((cli_hs[1] as usize) << 16)
                                | ((cli_hs[2] as usize) << 8)
                                | (cli_hs[3] as usize))
                    {
                        let (rt, rh, rp) = read_tls_record_raw(&mut sock, cancel_flag, false).map_err(
                            |e| match e {
                                ConnectAttemptError::Fatal(t)
                                | ConnectAttemptError::NonTls(t)
                                | ConnectAttemptError::TrySchannel(t) => t,
                            },
                        )?;
                        if rt == 0x14 {
                            continue;
                        }
                        if rt == 0x15 {
                            let desc = if rp.len() >= 2 { rp[1] } else { 0 };
                            return Err(LocalSendTransportError::TlsAlert(desc));
                        }
                        if rt != 0x17 {
                            return Err(tls_err("srv_cli_rec", format!("unexpected record 0x{rt:02x}")));
                        }
                        let (it, idata) = c_hs_state.decrypt_record(&rh, &rp)?;
                        if it == 0x15 {
                            let desc = if idata.len() >= 2 { idata[1] } else { 0 };
                            return Err(LocalSendTransportError::TlsAlert(desc));
                        }
                        if it == 0x16 {
                            cli_hs.extend_from_slice(&idata);
                            if cli_hs.len() > MAX_CLIENT_HELLO_BYTES {
                                return Err(tls_err("srv_cli_oom", "client handshake flight too large"));
                            }
                        }
                    }
                    let mtype = cli_hs[0];
                    let mlen = ((cli_hs[1] as usize) << 16)
                        | ((cli_hs[2] as usize) << 8)
                        | (cli_hs[3] as usize);
                    let raw_msg: Vec<u8> = cli_hs.drain(..4 + mlen).collect();
                    if mtype == 0x14 {
                        let cf_key = hkdf_expand_label(
                            cipher,
                            &c_hs_sec,
                            b"finished",
                            b"",
                            cipher.hash_len(),
                        )?;
                        let expected_cf = cipher.hmac_chunks(&cf_key, &[&sf_hash])?;
                        if !constant_time_eq(&expected_cf, &raw_msg[4..]) {
                            return Err(tls_err("srv_cf", "ClientFinished HMAC mismatch"));
                        }
                        break;
                    } else if mtype == 0x0b || mtype == 0x0f {
                        transcript.extend_from_slice(&raw_msg);
                    } else {
                        return Err(tls_err("srv_cli_msg", format!("unexpected client msg 0x{mtype:02x}")));
                    }
                }

                Ok(Tls13Stream {
                    sock,
                    read_state,
                    write_state,
                    plain_rx: Vec::new(),
                    plain_pos: 0,
                    hs_rx: Vec::new(),
                    eof: false,
                    leaf_cert_sha256: identity.fingerprint.clone(),
                })
            }
        }

        #[cfg(test)]
        pub mod tls13_test_loopback {
            use super::*;
            use crate::rp_wifi_tls::{ed25519_public_from_seed, ed25519_sign};

            fn der_len(len: usize) -> Vec<u8> {
                if len < 0x80 {
                    vec![len as u8]
                } else if len <= 0xFF {
                    vec![0x81, len as u8]
                } else {
                    vec![0x82, ((len >> 8) & 0xFF) as u8, (len & 0xFF) as u8]
                }
            }

            fn der_tlv(tag: u8, val: &[u8]) -> Vec<u8> {
                let mut out = vec![tag];
                out.extend_from_slice(&der_len(val.len()));
                out.extend_from_slice(val);
                out
            }

            fn der_concat(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
                let mut inner = Vec::new();
                for p in parts {
                    inner.extend_from_slice(p);
                }
                der_tlv(tag, &inner)
            }

            /// Builds a deterministic ASN.1 DER X.509 v3 self-signed certificate matching LocalSend iOS
            /// characteristics: `CN=LocalSend User`, no SAN extension, extreme GeneralizedTime dates
            /// (`1975` to `4096`), signed with Ed25519 (`1.3.101.112`).
            pub fn build_localsend_self_signed_cert_der(seed: &[u8; 32]) -> Vec<u8> {
                let pub_key = ed25519_public_from_seed(seed);
                let alg_id = der_concat(0x30, &[&[0x06, 0x03, 0x2B, 0x65, 0x70]]);
                let version = der_tlv(0xA0, &[0x02, 0x01, 0x02]);
                let serial = der_tlv(0x02, &[0x31, 0x30, 0x31, 0x30, 0x31, 0x30, 0x31, 0x30]);

                let cn_oid = der_tlv(0x06, &[0x55, 0x04, 0x03]);
                let cn_val = der_tlv(0x0C, b"LocalSend User");
                let attr_tv = der_concat(0x30, &[&cn_oid, &cn_val]);
                let rdn = der_concat(0x31, &[&attr_tv]);
                let name_dn = der_concat(0x30, &[&rdn]);

                let not_before = der_tlv(0x18, b"19750101000000Z");
                let not_after = der_tlv(0x18, b"40960101000000Z");
                let validity = der_concat(0x30, &[&not_before, &not_after]);

                let mut pk_bits = vec![0x00];
                pk_bits.extend_from_slice(&pub_key);
                let spki = der_concat(0x30, &[&alg_id, &der_tlv(0x03, &pk_bits)]);

                let tbs = der_concat(
                    0x30,
                    &[
                        &version, &serial, &alg_id, &name_dn, &validity, &name_dn, &spki,
                    ],
                );
                let sig = ed25519_sign(seed, &tbs);
                let mut sig_bits = vec![0x00];
                sig_bits.extend_from_slice(&sig);
                der_concat(0x30, &[&tbs, &alg_id, &der_tlv(0x03, &sig_bits)])
            }

            pub struct Tls13LoopbackConn {
                sock: TcpStreamArc,
                c_ap: TrafficState,
                s_ap: TrafficState,
                rx_plain: Vec<u8>,
                eof: bool,
                pub client_alpn: Option<String>,
                pub client_had_sni: bool,
                pub client_cert_sha256: Option<String>,
                pub client_cert_verified: bool,
            }

            pub fn der_read_tlv<'a>(buf: &'a [u8], pos: &mut usize) -> Result<(u8, &'a [u8]), String> {
                if *pos + 2 > buf.len() {
                    return Err("DER truncated TLV header".to_string());
                }
                let tag = buf[*pos];
                let lb = buf[*pos + 1];
                *pos += 2;
                let len = if lb < 0x80 {
                    lb as usize
                } else {
                    let count = (lb & 0x7F) as usize;
                    if count == 0 || count > 4 || *pos + count > buf.len() {
                        return Err("DER invalid multi-byte length".to_string());
                    }
                    let mut v = 0usize;
                    for &b in &buf[*pos..*pos + count] {
                        v = (v << 8) | usize::from(b);
                    }
                    *pos += count;
                    v
                };
                if *pos + len > buf.len() {
                    return Err("DER truncated value".to_string());
                }
                let val = &buf[*pos..*pos + len];
                *pos += len;
                Ok((tag, val))
            }

            pub fn extract_p256_spki_pubkey_from_cert_der(cert_der: &[u8]) -> Result<[u8; 65], String> {
                let mut root_pos = 0usize;
                let (ctag, cert_seq) = der_read_tlv(cert_der, &mut root_pos)?;
                if ctag != 0x30 || root_pos != cert_der.len() {
                    return Err("DER root Certificate is not exact SEQUENCE".to_string());
                }
                let mut cpos = 0usize;
                let (ttag, tbs) = der_read_tlv(cert_seq, &mut cpos)?;
                if ttag != 0x30 {
                    return Err("DER TBSCertificate is not SEQUENCE".to_string());
                }
                let mut tpos = 0usize;
                let _version = der_read_tlv(tbs, &mut tpos)?;
                let _serial = der_read_tlv(tbs, &mut tpos)?;
                let _sig = der_read_tlv(tbs, &mut tpos)?;
                let _issuer = der_read_tlv(tbs, &mut tpos)?;
                let _validity = der_read_tlv(tbs, &mut tpos)?;
                let _subject = der_read_tlv(tbs, &mut tpos)?;
                let (stag, spki) = der_read_tlv(tbs, &mut tpos)?;
                if stag != 0x30 {
                    return Err("DER SPKI is not SEQUENCE".to_string());
                }
                let mut spos = 0usize;
                let (atag, _alg) = der_read_tlv(spki, &mut spos)?;
                if atag != 0x30 {
                    return Err("DER SPKI alg is not SEQUENCE".to_string());
                }
                let (btag, bval) = der_read_tlv(spki, &mut spos)?;
                if btag != 0x03 || bval.len() != 66 || bval[0] != 0x00 || bval[1] != 0x04 {
                    return Err("DER SPKI BIT STRING is not 65B uncompressed P-256 point".to_string());
                }
                let mut out = [0u8; 65];
                out.copy_from_slice(&bval[1..66]);
                Ok(out)
            }

            pub fn accept_tls13(
                raw: TcpStream,
                cert_seed: &[u8; 32],
                cert_der: &[u8],
                send_cert_req: bool,
                emit_new_session_ticket: bool,
            ) -> Result<Tls13LoopbackConn, String> {
                let _ = raw.set_nodelay(true);
                let _ = raw.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = raw.set_write_timeout(Some(Duration::from_secs(5)));
                let mut sock = TcpStreamArc(Arc::new(raw));
                let cancel = AtomicBool::new(false);

                let (rtype, _hdr, rec) = read_tls_record_raw(&mut sock, &cancel, false)
                    .map_err(|_| "server failed reading ClientHello record".to_string())?;
                if rtype != 0x16 || rec.len() < 4 || rec[0] != 0x01 {
                    return Err("expected ClientHello handshake record".to_string());
                }
                let ch_raw = rec;
                let body = &ch_raw[4..];
                if body.len() < 38 {
                    return Err("ClientHello body too short".to_string());
                }
                let mut pos = 34usize;
                let sid_len = body[pos] as usize;
                pos += 1;
                if pos + sid_len + 2 > body.len() {
                    return Err("ClientHello session_id overflow".to_string());
                }
                let client_sid = &body[pos..pos + sid_len];
                pos += sid_len;
                let cs_len = u16::from_be_bytes([body[pos], body[pos + 1]]) as usize;
                pos += 2 + cs_len;
                if pos >= body.len() {
                    return Err("ClientHello cipher_suites overflow".to_string());
                }
                let comp_len = body[pos] as usize;
                pos += 1 + comp_len;
                if pos + 2 > body.len() {
                    return Err("ClientHello missing extensions".to_string());
                }
                let exts_len = u16::from_be_bytes([body[pos], body[pos + 1]]) as usize;
                pos += 2;
                let exts = &body[pos..(pos + exts_len).min(body.len())];

                let mut ep = 0usize;
                let mut client_pub: Option<[u8; 32]> = None;
                let mut client_alpn: Option<String> = None;
                let mut client_had_sni = false;
                while ep + 4 <= exts.len() {
                    let et = u16::from_be_bytes([exts[ep], exts[ep + 1]]);
                    let el = u16::from_be_bytes([exts[ep + 2], exts[ep + 3]]) as usize;
                    ep += 4;
                    if ep + el > exts.len() {
                        break;
                    }
                    let eb = &exts[ep..ep + el];
                    ep += el;
                    if et == 0x0000 {
                        client_had_sni = true;
                    } else if et == 0x0010 && eb.len() >= 3 {
                        let plen = eb[2] as usize;
                        if 3 + plen <= eb.len() {
                            client_alpn = Some(String::from_utf8_lossy(&eb[3..3 + plen]).to_string());
                        }
                    } else if et == 0x0033 && eb.len() >= 6 {
                        let list_len = u16::from_be_bytes([eb[0], eb[1]]) as usize;
                        let mut kp = 2usize;
                        while kp + 4 <= (2 + list_len).min(eb.len()) {
                            let grp = u16::from_be_bytes([eb[kp], eb[kp + 1]]);
                            let klen = u16::from_be_bytes([eb[kp + 2], eb[kp + 3]]) as usize;
                            kp += 4;
                            if grp == 0x001d && klen == 32 && kp + 32 <= eb.len() {
                                let mut pk = [0u8; 32];
                                pk.copy_from_slice(&eb[kp..kp + 32]);
                                client_pub = Some(pk);
                                break;
                            }
                            kp += klen;
                        }
                    }
                }
                let cpub = client_pub.ok_or_else(|| "missing X25519 key_share".to_string())?;

                let server_priv = [0x37u8; 32];
                let server_pub = x25519_public(&server_priv);
                let mut sh_body = Vec::with_capacity(96);
                push_u16(&mut sh_body, 0x0303);
                sh_body.extend_from_slice(&[0x19u8; 32]);
                sh_body.push(client_sid.len() as u8);
                sh_body.extend_from_slice(client_sid);
                push_u16(&mut sh_body, 0x1301);
                sh_body.push(0x00);

                let mut sh_exts = Vec::with_capacity(48);
                push_ext(&mut sh_exts, 0x002b, &[0x03, 0x04]);
                let mut ks_srv = Vec::with_capacity(36);
                push_u16(&mut ks_srv, 0x001d);
                push_u16(&mut ks_srv, 32);
                ks_srv.extend_from_slice(&server_pub);
                push_ext(&mut sh_exts, 0x0033, &ks_srv);
                push_u16(&mut sh_body, sh_exts.len() as u16);
                sh_body.extend_from_slice(&sh_exts);

                let sh_hs = build_handshake_msg(0x02, &sh_body);
                let mut transcript = Vec::with_capacity(ch_raw.len() + sh_hs.len() + 512);
                transcript.extend_from_slice(&ch_raw);
                transcript.extend_from_slice(&sh_hs);

                let mut sh_wire = Vec::with_capacity(16 + sh_hs.len());
                sh_wire.extend_from_slice(&[0x16, 0x03, 0x03]);
                push_u16(&mut sh_wire, sh_hs.len() as u16);
                sh_wire.extend_from_slice(&sh_hs);
                sh_wire.extend_from_slice(&[0x14, 0x03, 0x03, 0x00, 0x01, 0x01]);
                stream_write_all(&mut sock, &sh_wire, &cancel).map_err(|e| format!("{e}"))?;

                let cipher = CipherSuite::Aes128GcmSha256;
                let shared = x25519(&server_priv, &cpub);
                let zero_ikm = [0u8; 32];
                let empty_hash = cipher.hash(b"").map_err(|e| format!("{e}"))?;
                let hs_hash = cipher.hash(&transcript).map_err(|e| format!("{e}"))?;
                let early_sec = hkdf_extract(cipher, &[], &zero_ikm).map_err(|e| format!("{e}"))?;
                let derived_early =
                    derive_secret(cipher, &early_sec, b"derived", &empty_hash).map_err(|e| format!("{e}"))?;
                let hs_sec = hkdf_extract(cipher, &derived_early, &shared).map_err(|e| format!("{e}"))?;
                let c_hs_sec =
                    derive_secret(cipher, &hs_sec, b"c hs traffic", &hs_hash).map_err(|e| format!("{e}"))?;
                let s_hs_sec =
                    derive_secret(cipher, &hs_sec, b"s hs traffic", &hs_hash).map_err(|e| format!("{e}"))?;
                let mut c_hs_state =
                    TrafficState::from_secret(cipher, c_hs_sec.clone()).map_err(|e| format!("{e}"))?;
                let mut s_hs_state =
                    TrafficState::from_secret(cipher, s_hs_sec.clone()).map_err(|e| format!("{e}"))?;

                let ee_hs = build_handshake_msg(0x08, &[0x00, 0x00]);
                transcript.extend_from_slice(&ee_hs);

                let mut flight = Vec::new();
                flight.extend_from_slice(&ee_hs);

                if send_cert_req {
                    let cr_body = [
                        0x04, b'm', b't', b'l', b's', // certificate_request_context = "mtls"
                        0x00, 0x0C, // extensions length = 12
                        0x00, 0x0D, // signature_algorithms (0x000d)
                        0x00, 0x08, // ext data len = 8
                        0x00, 0x06, // list len = 6
                        0x04, 0x03, // ecdsa_secp256r1_sha256
                        0x08, 0x04, // rsa_pss_rsae_sha256
                        0x08, 0x07, // ed25519
                    ];
                    let cr_hs = build_handshake_msg(0x0d, &cr_body);
                    transcript.extend_from_slice(&cr_hs);
                    flight.extend_from_slice(&cr_hs);
                }

                let list_len = 3 + cert_der.len() + 2;
                let mut cert_body = Vec::with_capacity(4 + list_len);
                cert_body.push(0x00);
                cert_body.extend_from_slice(&[
                    ((list_len >> 16) & 0xFF) as u8,
                    ((list_len >> 8) & 0xFF) as u8,
                    (list_len & 0xFF) as u8,
                ]);
                cert_body.extend_from_slice(&[
                    ((cert_der.len() >> 16) & 0xFF) as u8,
                    ((cert_der.len() >> 8) & 0xFF) as u8,
                    (cert_der.len() & 0xFF) as u8,
                ]);
                cert_body.extend_from_slice(cert_der);
                cert_body.extend_from_slice(&[0x00, 0x00]);
                let cert_hs = build_handshake_msg(0x0b, &cert_body);
                transcript.extend_from_slice(&cert_hs);
                flight.extend_from_slice(&cert_hs);

                let th_cv = cipher.hash(&transcript).map_err(|e| format!("{e}"))?;
                let mut cv_input = Vec::with_capacity(64 + 34 + 32);
                cv_input.resize(64, 0x20);
                cv_input.extend_from_slice(b"TLS 1.3, server CertificateVerify\0");
                cv_input.extend_from_slice(&th_cv);
                let cv_sig = ed25519_sign(cert_seed, &cv_input);
                let mut cv_body = Vec::with_capacity(4 + 64);
                push_u16(&mut cv_body, 0x0807);
                push_u16(&mut cv_body, 64);
                cv_body.extend_from_slice(&cv_sig);
                let cv_hs = build_handshake_msg(0x0f, &cv_body);
                transcript.extend_from_slice(&cv_hs);
                flight.extend_from_slice(&cv_hs);

                let pre_sf_hash = cipher.hash(&transcript).map_err(|e| format!("{e}"))?;
                let sf_key = hkdf_expand_label(cipher, &s_hs_sec, b"finished", b"", 32)
                    .map_err(|e| format!("{e}"))?;
                let sf_verify = cipher
                    .hmac_chunks(&sf_key, &[&pre_sf_hash])
                    .map_err(|e| format!("{e}"))?;
                let sf_hs = build_handshake_msg(0x14, &sf_verify);
                transcript.extend_from_slice(&sf_hs);
                flight.extend_from_slice(&sf_hs);

                let sf_hash = cipher.hash(&transcript).map_err(|e| format!("{e}"))?;
                let derived_hs =
                    derive_secret(cipher, &hs_sec, b"derived", &empty_hash).map_err(|e| format!("{e}"))?;
                let master_sec =
                    hkdf_extract(cipher, &derived_hs, &zero_ikm).map_err(|e| format!("{e}"))?;
                let c_ap_sec =
                    derive_secret(cipher, &master_sec, b"c ap traffic", &sf_hash).map_err(|e| format!("{e}"))?;
                let s_ap_sec =
                    derive_secret(cipher, &master_sec, b"s ap traffic", &sf_hash).map_err(|e| format!("{e}"))?;
                let c_ap = TrafficState::from_secret(cipher, c_ap_sec).map_err(|e| format!("{e}"))?;
                let mut s_ap =
                    TrafficState::from_secret(cipher, s_ap_sec).map_err(|e| format!("{e}"))?;

                let mut enc_flight = Vec::with_capacity(flight.len() + 32);
                s_hs_state
                    .encrypt_into(0x16, &flight, &mut enc_flight)
                    .map_err(|e| format!("{e}"))?;
                stream_write_all(&mut sock, &enc_flight, &cancel).map_err(|e| format!("{e}"))?;

                let mut cli_hs = Vec::new();
                let mut client_cert_sha256: Option<String> = None;
                let mut client_pubkey: Option<[u8; 65]> = None;
                let mut client_cert_verified = false;
                loop {
                    while cli_hs.len() < 4
                        || cli_hs.len()
                            < 4 + (((cli_hs[1] as usize) << 16)
                                | ((cli_hs[2] as usize) << 8)
                                | (cli_hs[3] as usize))
                    {
                        let (rt, rh, rp) = read_tls_record_raw(&mut sock, &cancel, false)
                            .map_err(|_| "server failed reading client flight".to_string())?;
                        if rt == 0x14 {
                            continue;
                        }
                        if rt != 0x17 {
                            return Err(format!("unexpected client record type 0x{rt:02x}"));
                        }
                        let (it, idata) = c_hs_state
                            .decrypt_record(&rh, &rp)
                            .map_err(|e| format!("{e}"))?;
                        if it == 0x16 {
                            cli_hs.extend_from_slice(&idata);
                        }
                    }
                    let mtype = cli_hs[0];
                    let mlen = ((cli_hs[1] as usize) << 16)
                        | ((cli_hs[2] as usize) << 8)
                        | (cli_hs[3] as usize);
                    let raw_msg: Vec<u8> = cli_hs.drain(..4 + mlen).collect();
                    if mtype == 0x0b {
                        let b = &raw_msg[4..];
                        if b.len() < 11 || b[0] != 4 || &b[1..5] != b"mtls" {
                            return Err("unexpected client Certificate context".to_string());
                        }
                        let list_len =
                            ((b[5] as usize) << 16) | ((b[6] as usize) << 8) | (b[7] as usize);
                        let clen =
                            ((b[8] as usize) << 16) | ((b[9] as usize) << 8) | (b[10] as usize);
                        if list_len < 5 || clen == 0 || 11 + clen > b.len() {
                            return Err("client Certificate message missing leaf DER".to_string());
                        }
                        let cder = &b[11..11 + clen];
                        let pk = extract_p256_spki_pubkey_from_cert_der(cder)?;
                        client_pubkey = Some(pk);
                        client_cert_sha256 = Some(sha256_upper_hex(cder));
                        transcript.extend_from_slice(&raw_msg);
                    } else if mtype == 0x0f {
                        let b = &raw_msg[4..];
                        let pk = client_pubkey.ok_or_else(|| {
                            "client CertificateVerify arrived without Certificate".to_string()
                        })?;
                        if b.len() < 4 || b[0] != 0x04 || b[1] != 0x03 {
                            return Err("client CertificateVerify expected 0x0403 ECDSA P-256".to_string());
                        }
                        let slen = u16::from_be_bytes([b[2], b[3]]) as usize;
                        if slen == 0 || 4 + slen > b.len() {
                            return Err("invalid client CertificateVerify length".to_string());
                        }
                        let sig_der = &b[4..4 + slen];
                        let cv_hash = cipher.hash(&transcript).map_err(|e| format!("{e}"))?;
                        let mut signed_content = Vec::with_capacity(64 + 34 + cv_hash.len());
                        signed_content.resize(64, 0x20);
                        signed_content.extend_from_slice(b"TLS 1.3, client CertificateVerify\0");
                        signed_content.extend_from_slice(&cv_hash);
                        let digest = sha256(&signed_content);
                        if !crate::win_cng::verify_ecdsa_p256_der(&pk, &digest, sig_der)? {
                            return Err("client CertificateVerify signature rejected".to_string());
                        }
                        client_cert_verified = true;
                        transcript.extend_from_slice(&raw_msg);
                    } else if mtype == 0x14 {
                        if send_cert_req && !client_cert_verified {
                            return Err("client did not complete mTLS CertificateVerify".to_string());
                        }
                        let pre_cf_hash = cipher.hash(&transcript).map_err(|e| format!("{e}"))?;
                        let cf_key = hkdf_expand_label(cipher, &c_hs_sec, b"finished", b"", 32)
                            .map_err(|e| format!("{e}"))?;
                        let expected_cf = cipher
                            .hmac_chunks(&cf_key, &[&pre_cf_hash])
                            .map_err(|e| format!("{e}"))?;
                        if expected_cf != raw_msg[4..] {
                            return Err("ClientFinished HMAC mismatch".to_string());
                        }
                        break;
                    } else {
                        return Err(format!("unexpected client handshake msg 0x{mtype:02x}"));
                    }
                }

                if emit_new_session_ticket {
                    let nst_msg = build_handshake_msg(0x04, &[0x00, 0x00, 0x00, 0x3c, 0x00, 0x00, 0x00, 0x01, 0x01, 0x01, 0x02, 0xAA, 0xBB, 0x00, 0x00]);
                    let mut nst_wire = Vec::new();
                    s_ap.encrypt_into(0x16, &nst_msg, &mut nst_wire)
                        .map_err(|e| format!("{e}"))?;
                    stream_write_all(&mut sock, &nst_wire, &cancel)
                        .map_err(|e| format!("{e}"))?;
                }

                Ok(Tls13LoopbackConn {
                    sock,
                    c_ap,
                    s_ap,
                    rx_plain: Vec::new(),
                    eof: false,
                    client_alpn,
                    client_had_sni,
                    client_cert_sha256,
                    client_cert_verified,
                })
            }

            impl Tls13LoopbackConn {
                pub fn read_app_exact(&mut self, len_target: &mut Vec<u8>) -> Result<(), String> {
                    let cancel = AtomicBool::new(false);
                    loop {
                        if let Some(pos) = self.rx_plain.windows(4).position(|w| w == b"\r\n\r\n") {
                            let hdr_end = pos + 4;
                            let hdr_str = String::from_utf8_lossy(&self.rx_plain[..hdr_end]);
                            let mut cl = 0usize;
                            for line in hdr_str.split("\r\n") {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        cl = v.trim().parse::<usize>().unwrap_or(0);
                                    }
                                }
                            }
                            if self.rx_plain.len() >= hdr_end + cl {
                                *len_target = self.rx_plain[..hdr_end + cl].to_vec();
                                self.rx_plain.drain(..hdr_end + cl);
                                return Ok(());
                            }
                        }
                        if self.eof {
                            return Err("unexpected EOF reading TLS HTTP request".to_string());
                        }
                        let mut hdr = [0u8; 5];
                        let n = stream_read_chunk(&mut self.sock, &mut hdr[..1], &cancel)
                            .map_err(|e| format!("{e}"))?;
                        if n == 0 {
                            self.eof = true;
                            continue;
                        }
                        stream_read_exact_stage(&mut self.sock, &mut hdr[1..], "srv_hdr", &cancel)
                            .map_err(|e| format!("{e}"))?;
                        let rlen = u16::from_be_bytes([hdr[3], hdr[4]]) as usize;
                        let mut body = vec![0u8; rlen];
                        stream_read_exact_stage(&mut self.sock, &mut body, "srv_body", &cancel)
                            .map_err(|e| format!("{e}"))?;
                        if hdr[0] == 0x14 {
                            continue;
                        }
                        let (it, idata) = self
                            .c_ap
                            .decrypt_record(&hdr, &body)
                            .map_err(|e| format!("{e}"))?;
                        if it == 0x17 {
                            self.rx_plain.extend_from_slice(&idata);
                        } else if it == 0x15 {
                            self.eof = true;
                        }
                    }
                }

                pub fn write_app_and_close(&mut self, data: &[u8]) -> Result<(), String> {
                    let cancel = AtomicBool::new(false);
                    let mut wire = Vec::with_capacity(data.len() + 64);
                    for chunk in data.chunks(TLS13_MAX_PLAINTEXT) {
                        self.s_ap
                            .encrypt_into(0x17, chunk, &mut wire)
                            .map_err(|e| format!("{e}"))?;
                    }
                    self.s_ap
                        .encrypt_into(0x15, &[1, 0], &mut wire)
                        .map_err(|e| format!("{e}"))?;
                    stream_write_all(&mut self.sock, &wire, &cancel).map_err(|e| format!("{e}"))
                }
            }
        }
    }

    #[cfg(windows)]
    mod schannel_sspi {
        use super::*;
        use crate::localsend::win_dll_loader::load_dll_proc;

        const SP_PROT_TLS1_2_CLIENT: u32 = 0x0000_0800;
        const SCH_CRED_NO_SERVERNAME_CHECK: u32 = 0x0000_0008;
        const SCH_CRED_NO_DEFAULT_CREDS: u32 = 0x0000_0010;
        const SCH_CRED_MANUAL_CRED_VALIDATION: u32 = 0x0000_0020;
        const SCH_CRED_IGNORE_NO_REVOCATION_CHECK: u32 = 0x0000_0080;
        const SCH_CRED_IGNORE_REVOCATION_OFFLINE: u32 = 0x0000_0100;

        const ISC_REQ_REPLAY_DETECT: u32 = 0x0000_0004;
        const ISC_REQ_SEQUENCE_DETECT: u32 = 0x0000_0008;
        const ISC_REQ_CONFIDENTIALITY: u32 = 0x0000_0010;
        const ISC_REQ_USE_SUPPLIED_CREDS: u32 = 0x0000_0080;
        const ISC_REQ_ALLOCATE_MEMORY: u32 = 0x0000_0100;
        const ISC_REQ_STREAM: u32 = 0x0000_8000;
        const ISC_REQ_MANUAL_CRED_VALIDATION: u32 = 0x0008_0000;

        const SCHANNEL_CRED_VERSION: u32 = 4;
        const SECPKG_CRED_OUTBOUND: u32 = 2;
        const SECPKG_ATTR_STREAM_SIZES: u32 = 4;

        const SECBUFFER_VERSION: u32 = 0;
        const SECBUFFER_EMPTY: u32 = 0;
        const SECBUFFER_DATA: u32 = 1;
        const SECBUFFER_TOKEN: u32 = 2;
        const SECBUFFER_EXTRA: u32 = 5;
        const SECBUFFER_STREAM_TRAILER: u32 = 6;
        const SECBUFFER_STREAM_HEADER: u32 = 7;

        const SEC_E_OK: i32 = 0;
        const SEC_I_CONTINUE_NEEDED: i32 = 0x0009_0312;
        const SEC_I_CONTEXT_EXPIRED: i32 = 0x0009_0317;
        const SEC_I_INCOMPLETE_CREDENTIALS: i32 = 0x0009_0320;
        const SEC_E_INCOMPLETE_MESSAGE: i32 = 0x8009_0318u32 as i32;

        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct SecHandle {
            dw_lower: usize,
            dw_upper: usize,
        }

        #[repr(C)]
        #[derive(Clone, Copy)]
        struct SecBuffer {
            cb_buffer: u32,
            buffer_type: u32,
            pv_buffer: *mut c_void,
        }

        #[repr(C)]
        struct SecBufferDesc {
            ul_version: u32,
            c_buffers: u32,
            p_buffers: *mut SecBuffer,
        }

        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct SecPkgContextStreamSizes {
            cb_header: u32,
            cb_trailer: u32,
            cb_maximum_message: u32,
            c_buffers: u32,
            cb_block_size: u32,
        }

        #[repr(C)]
        struct SchannelCred {
            dw_version: u32,
            c_creds: u32,
            pa_cred: *const *const c_void,
            h_root_store: *mut c_void,
            c_mappers: u32,
            aph_mappers: *const *mut c_void,
            c_supported_algs: u32,
            palg_supported_algs: *const u32,
            grbit_enabled_protocols: u32,
            dw_minimum_cipher_strength: u32,
            dw_maximum_cipher_strength: u32,
            dw_session_lifespan: u32,
            dw_flags: u32,
            dw_cred_format: u32,
        }

        type FnAcquireCredsW = unsafe extern "system" fn(
            *const u16,
            *const u16,
            u32,
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *mut SecHandle,
            *mut i64,
        ) -> i32;
        type FnInitSecCtxW = unsafe extern "system" fn(
            *mut SecHandle,
            *mut SecHandle,
            *const u16,
            u32,
            u32,
            u32,
            *mut SecBufferDesc,
            u32,
            *mut SecHandle,
            *mut SecBufferDesc,
            *mut u32,
            *mut i64,
        ) -> i32;
        type FnQueryCtxAttrsW = unsafe extern "system" fn(*mut SecHandle, u32, *mut c_void) -> i32;
        type FnEncryptMsg =
            unsafe extern "system" fn(*mut SecHandle, u32, *mut SecBufferDesc, u32) -> i32;
        type FnDecryptMsg =
            unsafe extern "system" fn(*mut SecHandle, *mut SecBufferDesc, u32, *mut u32) -> i32;
        type FnDeleteSecCtx = unsafe extern "system" fn(*mut SecHandle) -> i32;
        type FnFreeCredsHandle = unsafe extern "system" fn(*mut SecHandle) -> i32;
        type FnFreeContextBuf = unsafe extern "system" fn(*mut c_void) -> i32;

        #[derive(Clone, Copy)]
        struct SspiApi {
            acquire_creds: FnAcquireCredsW,
            init_ctx: FnInitSecCtxW,
            query_attrs: FnQueryCtxAttrsW,
            encrypt_msg: FnEncryptMsg,
            decrypt_msg: FnDecryptMsg,
            delete_ctx: FnDeleteSecCtx,
            free_creds: FnFreeCredsHandle,
            free_buf: FnFreeContextBuf,
        }

        fn load_sspi() -> Option<SspiApi> {
            // SAFETY: dynamically loads standard `secur32.dll` SSPI exports checking each non-null pointer.
            unsafe {
                Some(SspiApi {
                    acquire_creds: load_dll_proc("secur32.dll", b"AcquireCredentialsHandleW\0")?,
                    init_ctx: load_dll_proc("secur32.dll", b"InitializeSecurityContextW\0")?,
                    query_attrs: load_dll_proc("secur32.dll", b"QueryContextAttributesW\0")?,
                    encrypt_msg: load_dll_proc("secur32.dll", b"EncryptMessage\0")?,
                    decrypt_msg: load_dll_proc("secur32.dll", b"DecryptMessage\0")?,
                    delete_ctx: load_dll_proc("secur32.dll", b"DeleteSecurityContext\0")?,
                    free_creds: load_dll_proc("secur32.dll", b"FreeCredentialsHandle\0")?,
                    free_buf: load_dll_proc("secur32.dll", b"FreeContextBuffer\0")?,
                })
            }
        }

        struct CredState {
            api: SspiApi,
            h_cred: SecHandle,
            has_cred: bool,
            h_ctx: SecHandle,
            has_ctx: bool,
        }

        impl Drop for CredState {
            fn drop(&mut self) {
                // SAFETY: `h_ctx` / `h_cred` are owned handles allocated by SSPI if boolean flags are set.
                unsafe {
                    if self.has_ctx {
                        let _ = (self.api.delete_ctx)(&mut self.h_ctx);
                    }
                    if self.has_cred {
                        let _ = (self.api.free_creds)(&mut self.h_cred);
                    }
                }
            }
        }

        pub struct SchannelStream {
            sock: TcpStreamArc,
            cred: CredState,
            sizes: SecPkgContextStreamSizes,
            cipher_rx: Vec<u8>,
            plain_rx: Vec<u8>,
            plain_pos: usize,
            eof: bool,
        }

        pub fn connect(
            mut sock: TcpStreamArc,
            target_ip: Ipv4Addr,
            cancel_flag: &AtomicBool,
        ) -> Result<SchannelStream, LocalSendTransportError> {
            if !should_accept_localsend_self_signed_cert(target_ip, true) {
                return Err(LocalSendTransportError::TlsHandshakeFailed {
                    stage: "schannel_policy",
                    detail: "self-signed TLS disallowed for non-LAN IP".to_string(),
                });
            }
            let api = load_sspi().ok_or_else(|| LocalSendTransportError::TlsHandshakeFailed {
                stage: "schannel_load",
                detail: "secur32.dll exports unavailable".to_string(),
            })?;

            let pkg_w: Vec<u16> = "Microsoft Unified Security Protocol Provider\0"
                .encode_utf16()
                .collect();
            let mut sch_cred = SchannelCred {
                dw_version: SCHANNEL_CRED_VERSION,
                c_creds: 0,
                pa_cred: ptr::null(),
                h_root_store: ptr::null_mut(),
                c_mappers: 0,
                aph_mappers: ptr::null(),
                c_supported_algs: 0,
                palg_supported_algs: ptr::null(),
                grbit_enabled_protocols: SP_PROT_TLS1_2_CLIENT,
                dw_minimum_cipher_strength: 0,
                dw_maximum_cipher_strength: 0,
                dw_session_lifespan: 0,
                dw_flags: SCH_CRED_NO_DEFAULT_CREDS
                    | SCH_CRED_MANUAL_CRED_VALIDATION
                    | SCH_CRED_NO_SERVERNAME_CHECK
                    | SCH_CRED_IGNORE_NO_REVOCATION_CHECK
                    | SCH_CRED_IGNORE_REVOCATION_OFFLINE,
                dw_cred_format: 0,
            };
            let mut cred = CredState {
                api,
                h_cred: SecHandle::default(),
                has_cred: false,
                h_ctx: SecHandle::default(),
                has_ctx: false,
            };
            let mut expiry = 0i64;
            // SAFETY: `pkg_w` is NUL-terminated UTF-16 and `sch_cred` lives across `AcquireCredentialsHandleW`.
            let st_acq = unsafe {
                (api.acquire_creds)(
                    ptr::null(),
                    pkg_w.as_ptr(),
                    SECPKG_CRED_OUTBOUND,
                    ptr::null_mut(),
                    (&mut sch_cred as *mut SchannelCred).cast::<c_void>(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &mut cred.h_cred,
                    &mut expiry,
                )
            };
            if st_acq != SEC_E_OK {
                return Err(LocalSendTransportError::TlsHandshakeFailed {
                    stage: "schannel_cred",
                    detail: format!("0x{:08x}", st_acq as u32),
                });
            }
            cred.has_cred = true;

            let isc_flags = ISC_REQ_SEQUENCE_DETECT
                | ISC_REQ_REPLAY_DETECT
                | ISC_REQ_CONFIDENTIALITY
                | ISC_REQ_USE_SUPPLIED_CREDS
                | ISC_REQ_ALLOCATE_MEMORY
                | ISC_REQ_STREAM
                | ISC_REQ_MANUAL_CRED_VALIDATION;

            let mut in_buf: Vec<u8> = Vec::with_capacity(16_384);
            let mut first = true;
            let mut need_read = false;
            let mut incomp_retries = 0u8;

            loop {
                if cancel_flag.load(Ordering::Acquire) {
                    return Err(LocalSendTransportError::Cancelled);
                }
                if need_read {
                    let mut tmp = [0u8; 16_384];
                    let n = stream_read_chunk(&mut sock, &mut tmp, cancel_flag)?;
                    if n == 0 {
                        return Err(LocalSendTransportError::TlsHandshakeFailed {
                            stage: "schannel_eof",
                            detail: "EOF during Schannel handshake".to_string(),
                        });
                    }
                    in_buf.extend_from_slice(&tmp[..n]);
                    need_read = false;
                }

                let mut out_sec = [SecBuffer {
                    cb_buffer: 0,
                    buffer_type: SECBUFFER_TOKEN,
                    pv_buffer: ptr::null_mut(),
                }];
                let mut out_desc = SecBufferDesc {
                    ul_version: SECBUFFER_VERSION,
                    c_buffers: 1,
                    p_buffers: out_sec.as_mut_ptr(),
                };
                let mut attrs = 0u32;
                let mut exp2 = 0i64;

                let st = if first {
                    first = false;
                    // SAFETY: outbound initial `InitializeSecurityContextW` with `pszTargetName = null`.
                    let rc = unsafe {
                        (api.init_ctx)(
                            &mut cred.h_cred,
                            ptr::null_mut(),
                            ptr::null(),
                            isc_flags,
                            0,
                            0,
                            ptr::null_mut(),
                            0,
                            &mut cred.h_ctx,
                            &mut out_desc,
                            &mut attrs,
                            &mut exp2,
                        )
                    };
                    if rc >= 0 {
                        cred.has_ctx = true;
                    }
                    rc
                } else {
                    let mut in_sec = [
                        SecBuffer {
                            cb_buffer: in_buf.len() as u32,
                            buffer_type: SECBUFFER_TOKEN,
                            pv_buffer: if in_buf.is_empty() {
                                ptr::null_mut()
                            } else {
                                in_buf.as_mut_ptr().cast::<c_void>()
                            },
                        },
                        SecBuffer {
                            cb_buffer: 0,
                            buffer_type: SECBUFFER_EMPTY,
                            pv_buffer: ptr::null_mut(),
                        },
                    ];
                    let mut in_desc = SecBufferDesc {
                        ul_version: SECBUFFER_VERSION,
                        c_buffers: 2,
                        p_buffers: in_sec.as_mut_ptr(),
                    };
                    let ctx_ptr = if cred.has_ctx {
                        &mut cred.h_ctx
                    } else {
                        ptr::null_mut()
                    };
                    // SAFETY: `in_sec[0]` spans `in_buf` and `out_desc` receives SSPI output buffer.
                    let rc = unsafe {
                        (api.init_ctx)(
                            &mut cred.h_cred,
                            ctx_ptr,
                            ptr::null(),
                            isc_flags,
                            0,
                            0,
                            &mut in_desc,
                            0,
                            &mut cred.h_ctx,
                            &mut out_desc,
                            &mut attrs,
                            &mut exp2,
                        )
                    };
                    if rc >= 0 {
                        cred.has_ctx = true;
                    }
                    if rc == SEC_E_INCOMPLETE_MESSAGE {
                        if !out_sec[0].pv_buffer.is_null() {
                            // SAFETY: SSPI allocated output buffer freed on incomplete message retry.
                            unsafe {
                                let _ = (api.free_buf)(out_sec[0].pv_buffer);
                            }
                        }
                        need_read = true;
                        continue;
                    }
                    if in_sec[1].buffer_type == SECBUFFER_EXTRA && in_sec[1].cb_buffer > 0 {
                        let extra = (in_sec[1].cb_buffer as usize).min(in_buf.len());
                        let drop_n = in_buf.len() - extra;
                        in_buf.drain(..drop_n);
                    } else {
                        in_buf.clear();
                    }
                    rc
                };

                if out_sec[0].cb_buffer > 0 && !out_sec[0].pv_buffer.is_null() {
                    // SAFETY: `pv_buffer` holds `cb_buffer` initialized bytes allocated by SSPI.
                    let token = unsafe {
                        std::slice::from_raw_parts(
                            out_sec[0].pv_buffer.cast::<u8>(),
                            out_sec[0].cb_buffer as usize,
                        )
                        .to_vec()
                    };
                    // SAFETY: freed immediately after copying out into owned `Vec<u8>`.
                    unsafe {
                        let _ = (api.free_buf)(out_sec[0].pv_buffer);
                    }
                    stream_write_all(&mut sock, &token, cancel_flag)?;
                }

                if st == SEC_E_OK {
                    break;
                } else if st == SEC_I_CONTINUE_NEEDED {
                    if in_buf.is_empty() {
                        need_read = true;
                    }
                } else if st == SEC_I_INCOMPLETE_CREDENTIALS && incomp_retries < 2 {
                    incomp_retries += 1;
                    if in_buf.is_empty() {
                        need_read = false;
                    }
                } else {
                    return Err(LocalSendTransportError::TlsHandshakeFailed {
                        stage: "schannel_isc",
                        detail: format!("0x{:08x}", st as u32),
                    });
                }
            }

            let mut sizes = SecPkgContextStreamSizes::default();
            // SAFETY: active SSPI context populated cleanly into stack struct `sizes`.
            let q_st = unsafe {
                (api.query_attrs)(
                    &mut cred.h_ctx,
                    SECPKG_ATTR_STREAM_SIZES,
                    (&mut sizes as *mut SecPkgContextStreamSizes).cast::<c_void>(),
                )
            };
            if q_st != SEC_E_OK {
                return Err(LocalSendTransportError::TlsHandshakeFailed {
                    stage: "schannel_sizes",
                    detail: format!("0x{:08x}", q_st as u32),
                });
            }

            Ok(SchannelStream {
                sock,
                cred,
                sizes,
                cipher_rx: in_buf,
                plain_rx: Vec::new(),
                plain_pos: 0,
                eof: false,
            })
        }

        impl SchannelStream {
            pub fn write_all_batched(
                &mut self,
                data: &[u8],
                cancel_flag: &AtomicBool,
            ) -> Result<(), LocalSendTransportError> {
                let max_msg = (self.sizes.cb_maximum_message as usize).max(1024);
                let hdr_len = self.sizes.cb_header as usize;
                let trl_len = self.sizes.cb_trailer as usize;
                let mut offset = 0usize;
                let mut rec_buf = Vec::new();
                let mut wire_buf = Vec::with_capacity(data.len().min(64 * 1024) + 512);
                while offset < data.len() {
                    let take = (data.len() - offset).min(max_msg);
                    rec_buf.clear();
                    rec_buf.resize(hdr_len + take + trl_len, 0);
                    rec_buf[hdr_len..hdr_len + take].copy_from_slice(&data[offset..offset + take]);
                    let base_ptr = rec_buf.as_mut_ptr();
                    // SAFETY: `rec_buf` spans `[hdr_len | take | trl_len]` writable contiguous bytes.
                    let mut bufs = [
                        SecBuffer {
                            cb_buffer: hdr_len as u32,
                            buffer_type: SECBUFFER_STREAM_HEADER,
                            pv_buffer: base_ptr.cast::<c_void>(),
                        },
                        SecBuffer {
                            cb_buffer: take as u32,
                            buffer_type: SECBUFFER_DATA,
                            pv_buffer: unsafe { base_ptr.add(hdr_len).cast::<c_void>() },
                        },
                        SecBuffer {
                            cb_buffer: trl_len as u32,
                            buffer_type: SECBUFFER_STREAM_TRAILER,
                            pv_buffer: unsafe { base_ptr.add(hdr_len + take).cast::<c_void>() },
                        },
                        SecBuffer {
                            cb_buffer: 0,
                            buffer_type: SECBUFFER_EMPTY,
                            pv_buffer: ptr::null_mut(),
                        },
                    ];
                    let mut desc = SecBufferDesc {
                        ul_version: SECBUFFER_VERSION,
                        c_buffers: 4,
                        p_buffers: bufs.as_mut_ptr(),
                    };
                    // SAFETY: `h_ctx` is established and `desc` describes valid spans in `rec_buf`.
                    let st = unsafe { (self.cred.api.encrypt_msg)(&mut self.cred.h_ctx, 0, &mut desc, 0) };
                    if st != SEC_E_OK {
                        return Err(LocalSendTransportError::TlsHandshakeFailed {
                            stage: "schannel_encrypt",
                            detail: format!("0x{:08x}", st as u32),
                        });
                    }
                    let actual_len =
                        (bufs[0].cb_buffer + bufs[1].cb_buffer + bufs[2].cb_buffer) as usize;
                    wire_buf.extend_from_slice(&rec_buf[..actual_len]);
                    offset += take;
                }
                stream_write_all(&mut self.sock, &wire_buf, cancel_flag)
            }

            pub fn read_chunk(
                &mut self,
                out: &mut [u8],
                cancel_flag: &AtomicBool,
            ) -> Result<usize, LocalSendTransportError> {
                if out.is_empty() {
                    return Ok(0);
                }
                loop {
                    if self.plain_pos < self.plain_rx.len() {
                        let avail = &self.plain_rx[self.plain_pos..];
                        let take = avail.len().min(out.len());
                        out[..take].copy_from_slice(&avail[..take]);
                        self.plain_pos += take;
                        if self.plain_pos >= self.plain_rx.len() {
                            self.plain_rx.clear();
                            self.plain_pos = 0;
                        }
                        return Ok(take);
                    }
                    if !self.cipher_rx.is_empty() {
                        while !self.cipher_rx.is_empty() {
                            let mut bufs = [
                                SecBuffer {
                                    cb_buffer: self.cipher_rx.len() as u32,
                                    buffer_type: SECBUFFER_DATA,
                                    pv_buffer: self.cipher_rx.as_mut_ptr().cast::<c_void>(),
                                },
                                SecBuffer {
                                    cb_buffer: 0,
                                    buffer_type: SECBUFFER_EMPTY,
                                    pv_buffer: ptr::null_mut(),
                                },
                                SecBuffer {
                                    cb_buffer: 0,
                                    buffer_type: SECBUFFER_EMPTY,
                                    pv_buffer: ptr::null_mut(),
                                },
                                SecBuffer {
                                    cb_buffer: 0,
                                    buffer_type: SECBUFFER_EMPTY,
                                    pv_buffer: ptr::null_mut(),
                                },
                            ];
                            let mut desc = SecBufferDesc {
                                ul_version: SECBUFFER_VERSION,
                                c_buffers: 4,
                                p_buffers: bufs.as_mut_ptr(),
                            };
                            // SAFETY: `h_ctx` is active and `desc` wraps `self.cipher_rx`.
                            let st = unsafe {
                                (self.cred.api.decrypt_msg)(
                                    &mut self.cred.h_ctx,
                                    &mut desc,
                                    0,
                                    ptr::null_mut(),
                                )
                            };
                            if st == SEC_E_INCOMPLETE_MESSAGE {
                                break;
                            }
                            if st == SEC_I_CONTEXT_EXPIRED {
                                self.eof = true;
                                self.cipher_rx.clear();
                                break;
                            }
                            if st != SEC_E_OK {
                                return Err(LocalSendTransportError::TlsHandshakeFailed {
                                    stage: "schannel_decrypt",
                                    detail: format!("0x{:08x}", st as u32),
                                });
                            }
                            let mut extra_len = 0usize;
                            for b in &bufs {
                                if b.buffer_type == SECBUFFER_DATA
                                    && b.cb_buffer > 0
                                    && !b.pv_buffer.is_null()
                                {
                                    // SAFETY: `DecryptMessage` wrote valid plaintext slice inside `cipher_rx`.
                                    let sl = unsafe {
                                        std::slice::from_raw_parts(
                                            b.pv_buffer.cast::<u8>(),
                                            b.cb_buffer as usize,
                                        )
                                    };
                                    self.plain_rx.extend_from_slice(sl);
                                } else if b.buffer_type == SECBUFFER_EXTRA && b.cb_buffer > 0 {
                                    extra_len = (b.cb_buffer as usize).min(self.cipher_rx.len());
                                }
                            }
                            if extra_len > 0 {
                                let drop_n = self.cipher_rx.len() - extra_len;
                                self.cipher_rx.drain(..drop_n);
                            } else {
                                self.cipher_rx.clear();
                            }
                            if self.plain_pos < self.plain_rx.len() {
                                break;
                            }
                        }
                        if self.plain_pos < self.plain_rx.len() {
                            continue;
                        }
                    }
                    if self.eof {
                        return Ok(0);
                    }
                    let mut tmp = [0u8; 16_384];
                    let n = stream_read_chunk(&mut self.sock, &mut tmp, cancel_flag)?;
                    if n == 0 {
                        self.eof = true;
                        return Ok(0);
                    }
                    self.cipher_rx.extend_from_slice(&tmp[..n]);
                }
            }
        }
    }

    #[cfg(not(windows))]
    mod tls13 {
        use super::*;

        pub enum ConnectAttempt {
            Connected(Tls13Stream),
            NonTlsPlaintext(LocalSendTransportError),
            TrySchannelFallback(LocalSendTransportError),
        }

        pub struct Tls13Stream {
            pub leaf_cert_sha256: String,
        }

        pub fn connect(
            _sock: TcpStreamArc,
            _target_ip: Ipv4Addr,
            _cancel_flag: &AtomicBool,
        ) -> ConnectAttempt {
            ConnectAttempt::TrySchannelFallback(LocalSendTransportError::TlsHandshakeFailed {
                stage: "platform",
                detail: "TLS 1.3 CNG client is Windows-only".to_string(),
            })
        }

        impl Tls13Stream {
            pub fn write_all_batched(
                &mut self,
                _data: &[u8],
                _cancel_flag: &AtomicBool,
            ) -> Result<(), LocalSendTransportError> {
                Ok(())
            }

            pub fn read_chunk(
                &mut self,
                _out: &mut [u8],
                _cancel_flag: &AtomicBool,
            ) -> Result<usize, LocalSendTransportError> {
                Ok(0)
            }
        }
    }

    #[cfg(not(windows))]
    mod schannel_sspi {
        use super::*;

        pub struct SchannelStream;

        pub fn connect(
            _sock: TcpStreamArc,
            _target_ip: Ipv4Addr,
            _cancel_flag: &AtomicBool,
        ) -> Result<SchannelStream, LocalSendTransportError> {
            Err(LocalSendTransportError::TlsHandshakeFailed {
                stage: "platform",
                detail: "Schannel SSPI is Windows-only".to_string(),
            })
        }

        impl SchannelStream {
            pub fn write_all_batched(
                &mut self,
                _data: &[u8],
                _cancel_flag: &AtomicBool,
            ) -> Result<(), LocalSendTransportError> {
                Ok(())
            }

            pub fn read_chunk(
                &mut self,
                _out: &mut [u8],
                _cancel_flag: &AtomicBool,
            ) -> Result<usize, LocalSendTransportError> {
                Ok(0)
            }
        }
    }

    enum LocalSendStream {
        Plain(TcpStreamArc),
        Tls13(tls13::Tls13Stream),
        SchannelTls12(schannel_sspi::SchannelStream),
    }

    impl LocalSendStream {
        fn write_all_batched(
            &mut self,
            data: &[u8],
            cancel_flag: &AtomicBool,
        ) -> Result<(), LocalSendTransportError> {
            match self {
                Self::Plain(s) => stream_write_all(s, data, cancel_flag),
                Self::Tls13(t) => t.write_all_batched(data, cancel_flag),
                Self::SchannelTls12(s) => s.write_all_batched(data, cancel_flag),
            }
        }

        fn read_chunk(
            &mut self,
            out: &mut [u8],
            cancel_flag: &AtomicBool,
        ) -> Result<usize, LocalSendTransportError> {
            match self {
                Self::Plain(s) => stream_read_chunk(s, out, cancel_flag),
                Self::Tls13(t) => t.read_chunk(out, cancel_flag),
                Self::SchannelTls12(s) => s.read_chunk(out, cancel_flag),
            }
        }
    }

    fn tcp_connect_arc(
        ip: Ipv4Addr,
        port: u16,
        connect_timeout_ms: u32,
        io_timeout_ms: u32,
        cancel_flag: &AtomicBool,
        abort_slot: &ActiveRequestAbortSlot,
    ) -> Result<TcpStreamArc, LocalSendTransportError> {
        if cancel_flag.load(Ordering::Acquire) {
            return Err(LocalSendTransportError::Cancelled);
        }
        let addr = SocketAddr::V4(SocketAddrV4::new(ip, port));
        let raw_sock = TcpStream::connect_timeout(
            &addr,
            Duration::from_millis(u64::from(connect_timeout_ms.clamp(150, 30_000))),
        )
        .map_err(|e| map_io_err(e, cancel_flag))?;
        let _ = raw_sock.set_nodelay(true);
        let io_dur = Some(Duration::from_millis(u64::from(
            io_timeout_ms.clamp(250, 120_000),
        )));
        let _ = raw_sock.set_read_timeout(io_dur);
        let _ = raw_sock.set_write_timeout(io_dur);
        let arc = Arc::new(raw_sock);
        abort_slot.install(arc.clone());
        Ok(TcpStreamArc(arc))
    }

    fn connect_transport_stream(
        ip: Ipv4Addr,
        port: u16,
        protocol: LocalSendProtocol,
        connect_timeout_ms: u32,
        io_timeout_ms: u32,
        cancel_flag: &AtomicBool,
        abort_slot: &ActiveRequestAbortSlot,
    ) -> Result<LocalSendStream, LocalSendTransportError> {
        let sock = tcp_connect_arc(
            ip,
            port,
            connect_timeout_ms,
            io_timeout_ms,
            cancel_flag,
            abort_slot,
        )?;
        if !protocol.is_https() {
            return Ok(LocalSendStream::Plain(sock));
        }
        match tls13::connect(sock, ip, cancel_flag) {
            tls13::ConnectAttempt::Connected(t13) => {
                crate::diag_log::record(
                    "localsend",
                    &format!("tls13 connected fp_prefix={}", &t13.leaf_cert_sha256.chars().take(8).collect::<String>()),
                );
                Ok(LocalSendStream::Tls13(t13))
            }
            tls13::ConnectAttempt::NonTlsPlaintext(err13) => Err(err13),
            tls13::ConnectAttempt::TrySchannelFallback(err13) => {
                if cancel_flag.load(Ordering::Acquire)
                    || matches!(err13, LocalSendTransportError::Cancelled)
                {
                    return Err(LocalSendTransportError::Cancelled);
                }
                let sock2 = match tcp_connect_arc(
                    ip,
                    port,
                    connect_timeout_ms,
                    io_timeout_ms,
                    cancel_flag,
                    abort_slot,
                ) {
                    Ok(s) => s,
                    Err(LocalSendTransportError::Cancelled) => {
                        return Err(LocalSendTransportError::Cancelled);
                    }
                    Err(_) => return Err(err13),
                };
                match schannel_sspi::connect(sock2, ip, cancel_flag) {
                    Ok(sch) => {
                        crate::diag_log::record("localsend", "schannel tls1.2 fallback connected");
                        Ok(LocalSendStream::SchannelTls12(sch))
                    }
                    Err(LocalSendTransportError::Cancelled) => {
                        Err(LocalSendTransportError::Cancelled)
                    }
                    Err(_) => Err(err13),
                }
            }
        }
    }

    fn find_crlf_crlf(buf: &[u8]) -> Option<usize> {
        buf.windows(4).position(|w| w == b"\r\n\r\n")
    }

    pub(crate) fn read_http11_response_from_reader<F>(
        mut read_fn: F,
        max_body_bytes: usize,
    ) -> Result<(u32, Vec<u8>), LocalSendTransportError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, LocalSendTransportError>,
    {
        const MAX_HDR_BYTES: usize = 64 * 1024;
        let mut buf: Vec<u8> = Vec::with_capacity(4096);
        let mut tmp = [0u8; 16 * 1024];
        let header_end = loop {
            if let Some(pos) = find_crlf_crlf(&buf) {
                break pos + 4;
            }
            if buf.len() >= MAX_HDR_BYTES {
                return Err(LocalSendTransportError::InvalidHttpResponse {
                    detail: "headers exceed 64 KiB".to_string(),
                });
            }
            let n = read_fn(&mut tmp)?;
            if n == 0 {
                return Err(LocalSendTransportError::InvalidHttpResponse {
                    detail: if buf.is_empty() {
                        "empty response / unexpected EOF".to_string()
                    } else {
                        "truncated HTTP headers".to_string()
                    },
                });
            }
            buf.extend_from_slice(&tmp[..n]);
        };

        let header_str = std::str::from_utf8(&buf[..header_end]).map_err(|_| {
            LocalSendTransportError::InvalidHttpResponse {
                detail: "non-UTF8 HTTP headers".to_string(),
            }
        })?;
        let mut lines = header_str.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        if !status_line.starts_with("HTTP/1.") {
            return Err(LocalSendTransportError::InvalidHttpResponse {
                detail: "missing HTTP/1.x status line".to_string(),
            });
        }
        let status: u32 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or_else(|| LocalSendTransportError::InvalidHttpResponse {
                detail: "invalid status code".to_string(),
            })?;

        let mut content_length: Option<u64> = None;
        let mut is_chunked = false;
        for line in lines {
            if line.is_empty() {
                continue;
            }
            if let Some((k, v)) = line.split_once(':') {
                let kl = k.trim();
                let vl = v.trim();
                if kl.eq_ignore_ascii_case("transfer-encoding")
                    && vl.to_ascii_lowercase().contains("chunked")
                {
                    is_chunked = true;
                } else if kl.eq_ignore_ascii_case("content-length") {
                    content_length = vl.parse::<u64>().ok();
                }
            }
        }

        if (100..200).contains(&status) || status == 204 || status == 304 {
            return Ok((status, Vec::new()));
        }

        let mut pending = buf.split_off(header_end);

        if is_chunked {
            let mut out = Vec::with_capacity(1024);
            let mut cursor = 0usize;
            let ensure_at_least =
                |pending: &mut Vec<u8>,
                 cursor: &mut usize,
                 need: usize,
                 tmp_buf: &mut [u8],
                 read_fn: &mut F|
                 -> Result<bool, LocalSendTransportError> {
                    if *cursor > 8192 {
                        pending.drain(..*cursor);
                        *cursor = 0;
                    }
                    while pending.len().saturating_sub(*cursor) < need {
                        let n = read_fn(tmp_buf)?;
                        if n == 0 {
                            return Ok(false);
                        }
                        pending.extend_from_slice(&tmp_buf[..n]);
                    }
                    Ok(true)
                };

            loop {
                let crlf_pos = loop {
                    if let Some(rel) = pending[cursor..].windows(2).position(|w| w == b"\r\n") {
                        break cursor + rel;
                    }
                    if pending.len().saturating_sub(cursor) > 1024 {
                        return Err(LocalSendTransportError::InvalidHttpResponse {
                            detail: "chunked size line too long".to_string(),
                        });
                    }
                    let n = read_fn(&mut tmp)?;
                    if n == 0 {
                        return Err(LocalSendTransportError::InvalidHttpResponse {
                            detail: "EOF inside chunked length".to_string(),
                        });
                    }
                    pending.extend_from_slice(&tmp[..n]);
                };

                let sz_line = std::str::from_utf8(&pending[cursor..crlf_pos]).map_err(|_| {
                    LocalSendTransportError::InvalidHttpResponse {
                        detail: "non-UTF8 chunk size".to_string(),
                    }
                })?;
                let hex_part = sz_line.split(';').next().unwrap_or("").trim();
                let chunk_len = usize::from_str_radix(hex_part, 16).map_err(|_| {
                    LocalSendTransportError::InvalidHttpResponse {
                        detail: "invalid hex chunk size".to_string(),
                    }
                })?;
                cursor = crlf_pos + 2;

                if chunk_len == 0 {
                    break;
                }
                let next_total = out.len().saturating_add(chunk_len);
                if next_total > max_body_bytes {
                    return Err(LocalSendTransportError::ResponseTooLarge);
                }
                if !ensure_at_least(&mut pending, &mut cursor, chunk_len + 2, &mut tmp, &mut read_fn)? {
                    return Err(LocalSendTransportError::InvalidHttpResponse {
                        detail: "EOF inside chunked body".to_string(),
                    });
                }
                out.extend_from_slice(&pending[cursor..cursor + chunk_len]);
                cursor += chunk_len;
                if &pending[cursor..cursor + 2] != b"\r\n" {
                    return Err(LocalSendTransportError::InvalidHttpResponse {
                        detail: "missing CRLF after chunk".to_string(),
                    });
                }
                cursor += 2;
            }
            return Ok((status, out));
        }

        if let Some(cl) = content_length {
            if cl > max_body_bytes as u64 {
                return Err(LocalSendTransportError::ResponseTooLarge);
            }
            let target = cl as usize;
            if pending.len() > target {
                pending.truncate(target);
                return Ok((status, pending));
            }
            let mut out = pending;
            out.reserve(target.saturating_sub(out.len()));
            while out.len() < target {
                let n = read_fn(&mut tmp)?;
                if n == 0 {
                    return Err(LocalSendTransportError::InvalidHttpResponse {
                        detail: "truncated Content-Length body".to_string(),
                    });
                }
                let take = n.min(target - out.len());
                out.extend_from_slice(&tmp[..take]);
            }
            return Ok((status, out));
        }

        // No Content-Length or Transfer-Encoding: read until clean EOF within cap.
        let mut out = pending;
        if out.len() > max_body_bytes {
            return Err(LocalSendTransportError::ResponseTooLarge);
        }
        loop {
            let n = read_fn(&mut tmp)?;
            if n == 0 {
                break;
            }
            if out.len().saturating_add(n) > max_body_bytes {
                return Err(LocalSendTransportError::ResponseTooLarge);
            }
            out.extend_from_slice(&tmp[..n]);
        }
        Ok((status, out))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn json_request(
        ip: Ipv4Addr,
        port: u16,
        protocol: LocalSendProtocol,
        method: &str,
        path_and_query: &str,
        json_body: Option<&[u8]>,
        connect_timeout_ms: u32,
        receive_timeout_ms: u32,
        cancel_flag: &AtomicBool,
        abort_slot: &ActiveRequestAbortSlot,
    ) -> Result<(u32, Vec<u8>), LocalSendTransportError> {
        if !is_allowed_localsend_target_ipv4(ip) {
            return Err(LocalSendTransportError::InvalidHttpResponse {
                detail: "target IPv4 disallowed".to_string(),
            });
        }
        if cancel_flag.load(Ordering::Acquire) {
            return Err(LocalSendTransportError::Cancelled);
        }

        let _req_guard = RequestSlotGuard::new(abort_slot);
        let mut stream = connect_transport_stream(
            ip,
            port,
            protocol,
            connect_timeout_ms,
            receive_timeout_ms,
            cancel_flag,
            abort_slot,
        )?;

        let body_len = json_body.map_or(0, |b| b.len());
        let mut req_head = format!(
            "{method} {path_and_query} HTTP/1.1\r\nHost: {ip}:{port}\r\nUser-Agent: iPhoneLink-LocalSend/2.1\r\nConnection: close\r\n"
        );
        if json_body.is_some() {
            req_head.push_str(&format!(
                "Content-Type: application/json\r\nAccept: application/json\r\nContent-Length: {body_len}\r\n"
            ));
        } else {
            req_head.push_str("Accept: application/json\r\nContent-Length: 0\r\n");
        }
        req_head.push_str("\r\n");

        if let Some(body) = json_body {
            let mut combined = Vec::with_capacity(req_head.len() + body.len());
            combined.extend_from_slice(req_head.as_bytes());
            combined.extend_from_slice(body);
            stream.write_all_batched(&combined, cancel_flag)?;
        } else {
            stream.write_all_batched(req_head.as_bytes(), cancel_flag)?;
        }

        read_http11_response_from_reader(
            |buf| stream.read_chunk(buf, cancel_flag),
            LOCALSEND_MAX_JSON_RESPONSE_BYTES,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stream_file_upload(
        ip: Ipv4Addr,
        port: u16,
        protocol: LocalSendProtocol,
        path_and_query: &str,
        file_path: &Path,
        file_size: u64,
        cancel_flag: &AtomicBool,
        abort_slot: &ActiveRequestAbortSlot,
        on_chunk_written: &mut dyn FnMut(u64),
    ) -> Result<u32, LocalSendTransportError> {
        if !is_allowed_localsend_target_ipv4(ip) {
            return Err(LocalSendTransportError::InvalidHttpResponse {
                detail: "target IPv4 disallowed".to_string(),
            });
        }
        if cancel_flag.load(Ordering::Acquire) {
            return Err(LocalSendTransportError::Cancelled);
        }

        let mut file = File::open(file_path).map_err(|e| {
            LocalSendTransportError::IoError(e.raw_os_error().unwrap_or(-1))
        })?;

        let _req_guard = RequestSlotGuard::new(abort_slot);
        let mut stream = connect_transport_stream(
            ip,
            port,
            protocol,
            3_000,
            LOCALSEND_UPLOAD_TIMEOUT_MS,
            cancel_flag,
            abort_slot,
        )?;

        let req_head = format!(
            "POST {path_and_query} HTTP/1.1\r\nHost: {ip}:{port}\r\nUser-Agent: iPhoneLink-LocalSend/2.1\r\nContent-Type: application/octet-stream\r\nAccept: */*\r\nContent-Length: {file_size}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all_batched(req_head.as_bytes(), cancel_flag)?;

        if file_size > 0 {
            let mut remaining = file_size;
            let mut buf = vec![0u8; LOCALSEND_UPLOAD_CHUNK_BYTES];
            while remaining > 0 {
                if cancel_flag.load(Ordering::Acquire) {
                    return Err(LocalSendTransportError::Cancelled);
                }
                let want = (remaining.min(buf.len() as u64)) as usize;
                let n = file
                    .read(&mut buf[..want])
                    .map_err(|e| map_io_err(e, cancel_flag))?;
                if n == 0 {
                    break;
                }
                stream.write_all_batched(&buf[..n], cancel_flag)?;
                remaining = remaining.saturating_sub(n as u64);
                on_chunk_written(n as u64);
            }
        }

        if cancel_flag.load(Ordering::Acquire) {
            return Err(LocalSendTransportError::Cancelled);
        }
        let (status, _) = read_http11_response_from_reader(
            |buf| stream.read_chunk(buf, cancel_flag),
            LOCALSEND_MAX_ACK_RESPONSE_BYTES,
        )?;
        Ok(status)
    }

    #[cfg(all(test, windows))]
    pub fn tls13_probe_cert_sha256_for_test(
        ip: Ipv4Addr,
        port: u16,
    ) -> Result<String, LocalSendTransportError> {
        let cancel_flag = AtomicBool::new(false);
        let abort_slot = ActiveRequestAbortSlot::new();
        let _guard = RequestSlotGuard::new(&abort_slot);
        let sock = tcp_connect_arc(ip, port, 1_500, 3_000, &cancel_flag, &abort_slot)?;
        match tls13::connect(sock, ip, &cancel_flag) {
            tls13::ConnectAttempt::Connected(t13) => Ok(t13.leaf_cert_sha256),
            tls13::ConnectAttempt::NonTlsPlaintext(e)
            | tls13::ConnectAttempt::TrySchannelFallback(e) => Err(e),
        }
    }
}

pub mod receiver {
    use super::*;

    const MAX_HTTP_REQ_HEAD_BYTES: usize = 32 * 1024;
    const MAX_JSON_REQ_BODY_BYTES: usize = 1024 * 1024;
    const MAX_UPLOAD_SINGLE_FILE_BYTES: u64 = 16 * 1024 * 1024 * 1024; // 16 GiB safety cap

    #[derive(Debug, Clone)]
    pub struct LocalSendReceiverConfig {
        pub bind_addr: Ipv4Addr,
        pub port: u16,
        pub alias: String,
        pub receive_dir: PathBuf,
        pub quick_save: bool,
        pub enable_multicast: bool,
    }

    impl Default for LocalSendReceiverConfig {
        fn default() -> Self {
            Self {
                bind_addr: Ipv4Addr::UNSPECIFIED,
                port: LOCALSEND_DEFAULT_PORT,
                alias: "iPhone Link PC".to_string(),
                receive_dir: PathBuf::from("Downloads"),
                quick_save: false,
                enable_multicast: true,
            }
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum OfferDecision {
        Pending,
        Accepted,
        Rejected,
    }

    #[derive(Clone, Copy)]
    enum ReceiveFileState {
        Pending,
        Uploading { bytes_written: u64 },
        Done { final_size: u64 },
        Failed,
    }

    struct ReceiveFileEntry {
        file_index: usize,
        sanitized_rel: String,
        leaf_name: String,
        expected_size: u64,
        token: String,
        state: ReceiveFileState,
    }

    struct ActiveReceiveSession {
        session_id: String,
        peer_alias: String,
        dest_dir: PathBuf,
        files: BTreeMap<String, ReceiveFileEntry>,
        total_expected_bytes: u64,
        offer_decision: Arc<(Mutex<OfferDecision>, Condvar)>,
        speed_tracker: LocalSendSpeedTracker,
        last_emit_at: Instant,
        cancelled: Arc<AtomicBool>,
        saved_names: Vec<String>,
        reserved_paths: BTreeSet<PathBuf>,
        upload_sockets: Vec<Arc<TcpStream>>,
    }

    struct ReceiverShared {
        stop_flag: AtomicBool,
        config: RwLock<LocalSendReceiverConfig>,
        own_fingerprint: String,
        bound_port: u16,
        ui_tx: mpsc::SyncSender<LocalSendProgressEvent>,
        active_conns: Mutex<Vec<Arc<TcpStream>>>,
        active_conn_count: AtomicUsize,
        active_session: Mutex<Option<ActiveReceiveSession>>,
        passive_peers: Mutex<BTreeMap<Ipv4Addr, LocalSendPeer>>,
    }

    struct ActiveConnCountGuard(Arc<ReceiverShared>, Arc<TcpStream>);

    impl Drop for ActiveConnCountGuard {
        fn drop(&mut self) {
            self.0.active_conn_count.fetch_sub(1, Ordering::AcqRel);
            if let Ok(mut list) = self.0.active_conns.lock() {
                list.retain(|s| !Arc::ptr_eq(s, &self.1));
            }
        }
    }

    struct PartFileCleanupGuard {
        path: Option<PathBuf>,
    }

    impl PartFileCleanupGuard {
        fn new(path: PathBuf) -> Self {
            Self { path: Some(path) }
        }

        fn disarm(&mut self) {
            self.path = None;
        }
    }

    impl Drop for PartFileCleanupGuard {
        fn drop(&mut self) {
            if let Some(ref p) = self.path {
                let _ = fs::remove_file(p);
            }
        }
    }

    enum ServerTransport {
        Plain(Arc<TcpStream>),
        #[cfg(windows)]
        Tls(native_transport::tls13::Tls13Stream),
    }

    impl ServerTransport {
        fn read_chunk(
            &mut self,
            out: &mut [u8],
            cancel_flag: &AtomicBool,
        ) -> Result<usize, LocalSendTransportError> {
            match self {
                Self::Plain(sock) => loop {
                    if cancel_flag.load(Ordering::Acquire) {
                        return Err(LocalSendTransportError::Cancelled);
                    }
                    match (&**sock).read(out) {
                        Ok(n) => {
                            if cancel_flag.load(Ordering::Acquire) {
                                return Err(LocalSendTransportError::Cancelled);
                            }
                            return Ok(n);
                        }
                        Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) if cancel_flag.load(Ordering::Acquire) => {
                            return Err(LocalSendTransportError::Cancelled);
                        }
                        Err(e) => {
                            return Err(LocalSendTransportError::IoError(
                                e.raw_os_error().unwrap_or(-1),
                            ));
                        }
                    }
                },
                #[cfg(windows)]
                Self::Tls(tls) => tls.read_chunk(out, cancel_flag),
            }
        }

        fn write_all(&mut self, data: &[u8], cancel_flag: &AtomicBool) -> Result<(), LocalSendTransportError> {
            match self {
                Self::Plain(sock) => {
                    let mut rem = data;
                    while !rem.is_empty() {
                        if cancel_flag.load(Ordering::Acquire) {
                            return Err(LocalSendTransportError::Cancelled);
                        }
                        match (&**sock).write(rem) {
                            Ok(0) => return Err(LocalSendTransportError::IoError(0)),
                            Ok(n) => rem = &rem[n..],
                            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
                            Err(e) => {
                                return Err(LocalSendTransportError::IoError(
                                    e.raw_os_error().unwrap_or(-1),
                                ));
                            }
                        }
                    }
                    Ok(())
                }
                #[cfg(windows)]
                Self::Tls(tls) => tls.write_all_batched(data, cancel_flag),
            }
        }

        fn close_gracefully(&mut self, cancel_flag: &AtomicBool) {
            #[cfg(windows)]
            if let Self::Tls(tls) = self {
                tls.send_close_notify(cancel_flag);
            }
            if let Self::Plain(sock) = self {
                let _ = sock.shutdown(Shutdown::Write);
            }
        }
    }

    struct BufferedServerReader<'a> {
        transport: &'a mut ServerTransport,
        buf: Vec<u8>,
        pos: usize,
        cancel_flag: &'a AtomicBool,
    }

    impl<'a> BufferedServerReader<'a> {
        fn new(transport: &'a mut ServerTransport, leftover: Vec<u8>, cancel_flag: &'a AtomicBool) -> Self {
            Self {
                transport,
                buf: leftover,
                pos: 0,
                cancel_flag,
            }
        }

        fn refill(&mut self) -> Result<usize, LocalSendTransportError> {
            if self.pos < self.buf.len() {
                return Ok(self.buf.len() - self.pos);
            }
            self.buf.clear();
            self.pos = 0;
            let mut tmp = vec![0u8; 64 * 1024];
            let n = self.transport.read_chunk(&mut tmp, self.cancel_flag)?;
            if n > 0 {
                self.buf.extend_from_slice(&tmp[..n]);
            }
            Ok(n)
        }

        fn read_byte(&mut self) -> Result<u8, LocalSendTransportError> {
            if self.pos >= self.buf.len() {
                let n = self.refill()?;
                if n == 0 {
                    return Err(LocalSendTransportError::InvalidHttpResponse {
                        detail: "unexpected EOF reading body".to_string(),
                    });
                }
            }
            let b = self.buf[self.pos];
            self.pos += 1;
            Ok(b)
        }

        fn read_exact_buf(&mut self, mut dst: &mut [u8]) -> Result<(), LocalSendTransportError> {
            while !dst.is_empty() {
                if self.pos < self.buf.len() {
                    let take = (self.buf.len() - self.pos).min(dst.len());
                    dst[..take].copy_from_slice(&self.buf[self.pos..self.pos + take]);
                    self.pos += take;
                    let rest = dst;
                    dst = &mut rest[take..];
                    continue;
                }
                let n = self.refill()?;
                if n == 0 {
                    return Err(LocalSendTransportError::InvalidHttpResponse {
                        detail: "truncated HTTP request payload".to_string(),
                    });
                }
            }
            Ok(())
        }

        fn read_line_crlf(&mut self, max_len: usize) -> Result<String, LocalSendTransportError> {
            let mut line = Vec::with_capacity(64);
            loop {
                let b = self.read_byte()?;
                if b == b'\n' {
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    return Ok(String::from_utf8_lossy(&line).to_string());
                }
                line.push(b);
                if line.len() > max_len {
                    return Err(LocalSendTransportError::ResponseTooLarge);
                }
            }
        }

        fn read_exact_streaming<F>(
            &mut self,
            mut remaining: u64,
            on_chunk: &mut F,
        ) -> Result<(), String>
        where
            F: FnMut(&[u8]) -> Result<(), String>,
        {
            while remaining > 0 {
                if self.pos < self.buf.len() {
                    let take = remaining.min((self.buf.len() - self.pos) as u64) as usize;
                    on_chunk(&self.buf[self.pos..self.pos + take])?;
                    self.pos += take;
                    remaining = remaining.saturating_sub(take as u64);
                    continue;
                }
                let want = remaining.min(LOCALSEND_UPLOAD_CHUNK_BYTES as u64) as usize;
                let mut tmp = vec![0u8; want];
                let n = self
                    .transport
                    .read_chunk(&mut tmp, self.cancel_flag)
                    .map_err(|e| format!("{e}"))?;
                if n == 0 {
                    return Err("Koneksi terputus sebelum file selesai diterima".to_string());
                }
                on_chunk(&tmp[..n])?;
                remaining = remaining.saturating_sub(n as u64);
            }
            Ok(())
        }
    }

    struct ParsedHttpRequestHead {
        method: String,
        path: String,
        query: String,
        content_length: Option<u64>,
        is_chunked: bool,
        expect_100: bool,
        leftover: Vec<u8>,
    }

    fn read_http11_request_head(
        transport: &mut ServerTransport,
        cancel_flag: &AtomicBool,
    ) -> Result<ParsedHttpRequestHead, LocalSendTransportError> {
        let mut raw = Vec::with_capacity(2048);
        let mut tmp = [0u8; 4096];
        let hdr_end = loop {
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            let n = transport.read_chunk(&mut tmp, cancel_flag)?;
            if n == 0 {
                return Err(LocalSendTransportError::InvalidHttpResponse {
                    detail: "empty HTTP request".to_string(),
                });
            }
            if raw.len().saturating_add(n) > MAX_HTTP_REQ_HEAD_BYTES {
                return Err(LocalSendTransportError::ResponseTooLarge);
            }
            raw.extend_from_slice(&tmp[..n]);
        };

        let head_str = String::from_utf8_lossy(&raw[..hdr_end]);
        let leftover = raw[hdr_end..].to_vec();
        let mut lines = head_str.split("\r\n");
        let req_line = lines.next().unwrap_or("");
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_ascii_uppercase();
        let target = parts.next().unwrap_or("/");
        if method.is_empty() || !target.starts_with('/') {
            return Err(LocalSendTransportError::InvalidHttpResponse {
                detail: "invalid HTTP request line".to_string(),
            });
        }
        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p.to_string(), q.to_string()),
            None => (target.to_string(), String::new()),
        };

        let mut content_length: Option<u64> = None;
        let mut is_chunked = false;
        let mut expect_100 = false;
        for line in lines {
            if line.is_empty() {
                continue;
            }
            if let Some((k, v)) = line.split_once(':') {
                let k_low = k.trim().to_ascii_lowercase();
                let v_trim = v.trim();
                match k_low.as_str() {
                    "content-length" => {
                        content_length = v_trim.parse::<u64>().ok();
                    }
                    "transfer-encoding" => {
                        if v_trim.to_ascii_lowercase().contains("chunked") {
                            is_chunked = true;
                        }
                    }
                    "expect" => {
                        if v_trim.eq_ignore_ascii_case("100-continue") {
                            expect_100 = true;
                        }
                    }
                    _ => {}
                }
            }
        }

        Ok(ParsedHttpRequestHead {
            method,
            path,
            query,
            content_length,
            is_chunked,
            expect_100,
            leftover,
        })
    }

    fn read_small_http_body(
        head: &mut ParsedHttpRequestHead,
        transport: &mut ServerTransport,
        cancel_flag: &AtomicBool,
    ) -> Result<Vec<u8>, String> {
        if head.expect_100 {
            let _ = transport.write_all(b"HTTP/1.1 100 Continue\r\n\r\n", cancel_flag);
        }
        // Anti-hang rule: if neither Content-Length nor Transfer-Encoding: chunked is present,
        // treat body as 0 bytes immediately (e.g. GET /info or POST /cancel).
        if !head.is_chunked && head.content_length.is_none() {
            return Ok(Vec::new());
        }
        let leftover = std::mem::take(&mut head.leftover);
        let mut reader = BufferedServerReader::new(transport, leftover, cancel_flag);
        let mut out = Vec::new();
        if head.is_chunked {
            stream_chunked_body_into(&mut reader, &mut |chunk| {
                if out.len().saturating_add(chunk.len()) > MAX_JSON_REQ_BODY_BYTES {
                    return Err("Payload JSON melebihi batas 1 MiB".to_string());
                }
                out.extend_from_slice(chunk);
                Ok(())
            })?;
            return Ok(out);
        }
        let len = head.content_length.unwrap_or(0);
        if len > MAX_JSON_REQ_BODY_BYTES as u64 {
            return Err("Payload JSON melebihi batas 1 MiB".to_string());
        }
        reader.read_exact_streaming(len, &mut |chunk| {
            out.extend_from_slice(chunk);
            Ok(())
        })?;
        Ok(out)
    }

    fn stream_chunked_body_into<F>(
        reader: &mut BufferedServerReader<'_>,
        on_chunk: &mut F,
    ) -> Result<u64, String>
    where
        F: FnMut(&[u8]) -> Result<(), String>,
    {
        let mut total: u64 = 0;
        loop {
            let size_line = reader
                .read_line_crlf(256)
                .map_err(|e| format!("Chunk header gagal dibaca: {e}"))?;
            let hex_part = size_line.split(';').next().unwrap_or("").trim();
            let chunk_size = u64::from_str_radix(hex_part, 16)
                .map_err(|_| "Ukuran chunk HTTP tidak valid".to_string())?;
            if chunk_size == 0 {
                loop {
                    let tr = reader
                        .read_line_crlf(4096)
                        .map_err(|e| format!("Trailer chunked gagal dibaca: {e}"))?;
                    if tr.is_empty() {
                        break;
                    }
                }
                return Ok(total);
            }
            if total.saturating_add(chunk_size) > MAX_UPLOAD_SINGLE_FILE_BYTES {
                return Err("Ukuran file melebihi batas maksimal 16 GiB".to_string());
            }
            reader.read_exact_streaming(chunk_size, on_chunk)?;
            total = total.saturating_add(chunk_size);
            let mut crlf = [0u8; 2];
            reader
                .read_exact_buf(&mut crlf)
                .map_err(|e| format!("Pemisah CRLF chunked tidak lengkap: {e}"))?;
            if &crlf != b"\r\n" {
                return Err("Pemisah CRLF chunked tidak valid".to_string());
            }
        }
    }

    fn write_http11_response(
        transport: &mut ServerTransport,
        status: u16,
        reason: &str,
        content_type: &str,
        body: &[u8],
        cancel_flag: &AtomicBool,
    ) {
        let head = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let mut wire = Vec::with_capacity(head.len() + body.len());
        wire.extend_from_slice(head.as_bytes());
        wire.extend_from_slice(body);
        let _ = transport.write_all(&wire, cancel_flag);
    }

    fn write_json_response(
        transport: &mut ServerTransport,
        status: u16,
        reason: &str,
        val: &Value,
        cancel_flag: &AtomicBool,
    ) {
        let bytes = serde_json::to_vec(val).unwrap_or_else(|_| b"{}".to_vec());
        write_http11_response(
            transport,
            status,
            reason,
            "application/json; charset=utf-8",
            &bytes,
            cancel_flag,
        );
    }

    fn write_json_error(
        transport: &mut ServerTransport,
        status: u16,
        reason: &str,
        message: &str,
        cancel_flag: &AtomicBool,
    ) {
        let mut map = Map::new();
        map.insert("message".to_string(), Value::String(message.to_string()));
        write_json_response(
            transport,
            status,
            reason,
            &Value::Object(map),
            cancel_flag,
        );
    }

    fn parse_query_params(query: &str) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        for pair in query.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (k_raw, v_raw) = match pair.split_once('=') {
                Some((k, v)) => (k, v),
                None => (pair, ""),
            };
            map.insert(decode_query_component(k_raw), decode_query_component(v_raw));
        }
        map
    }

    fn generate_random_hex_id(bytes_len: usize) -> String {
        let mut buf = vec![0u8; bytes_len.clamp(8, 32)];
        if crate::win_cng::fill_random(&mut buf).is_err() {
            let now_ns = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(1);
            for (i, b) in buf.iter_mut().enumerate() {
                *b = ((now_ns >> ((i % 16) * 8)) & 0xFF) as u8 ^ (i as u8).wrapping_mul(37);
            }
        }
        let mut s = String::with_capacity(buf.len() * 2);
        for b in buf {
            s.push_str(&format!("{b:02x}"));
        }
        s
    }

    pub fn probe_dir_writable(dir: &Path) -> Result<(), String> {
        fs::create_dir_all(dir)
            .map_err(|e| format!("Gagal membuat folder tujuan LocalSend: {e}"))?;
        let probe = dir.join(format!(
            ".ipl_ls_probe_{}_{}",
            std::process::id(),
            generate_random_hex_id(8)
        ));
        let f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
            .map_err(|e| format!("Folder tujuan tidak dapat ditulisi: {e}"))?;
        drop(f);
        let _ = fs::remove_file(&probe);
        Ok(())
    }

    fn split_stem_and_dot_ext(leaf: &str) -> (&str, &str) {
        if let Some(dot) = leaf.rfind('.') {
            if dot > 0 {
                return (&leaf[..dot], &leaf[dot..]);
            }
        }
        (leaf, "")
    }

    fn open_part_and_reserve_target(
        base_dir: &Path,
        sanitized_rel: &str,
        reserved_paths: &mut BTreeSet<PathBuf>,
    ) -> Result<(PathBuf, File, PathBuf), String> {
        let rel_path = Path::new(sanitized_rel);
        let parent_rel = rel_path.parent().unwrap_or_else(|| Path::new(""));
        let leaf = rel_path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Nama berkas tujuan tidak valid".to_string())?;

        let target_dir = if parent_rel.as_os_str().is_empty() {
            base_dir.to_path_buf()
        } else {
            base_dir.join(parent_rel)
        };
        fs::create_dir_all(&target_dir)
            .map_err(|e| format!("Gagal menyiapkan sub-folder tujuan: {e}"))?;

        let (stem, dot_ext) = split_stem_and_dot_ext(leaf);
        let mut chosen_final: Option<PathBuf> = None;
        for idx in 0usize..10_000usize {
            let cand_name = if idx == 0 {
                leaf.to_string()
            } else {
                format!("{stem} ({idx}){dot_ext}")
            };
            let cand_path = target_dir.join(cand_name);
            if !cand_path.exists() && !reserved_paths.contains(&cand_path) {
                reserved_paths.insert(cand_path.clone());
                chosen_final = Some(cand_path);
                break;
            }
        }
        let final_path = chosen_final
            .ok_or_else(|| "Terlalu banyak berkas duplikat pada folder tujuan".to_string())?;

        let part_name = format!("{stem}.ipl_part.{}", generate_random_hex_id(8));
        let part_path = target_dir.join(part_name);
        let part_file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part_path)
            .map_err(|e| format!("Gagal membuat berkas sementara .part: {e}"))?;

        Ok((part_path, part_file, final_path))
    }

    fn atomic_rename_with_collision_guard(
        part_path: &Path,
        initial_final: &Path,
        reserved_paths: &mut BTreeSet<PathBuf>,
    ) -> Result<PathBuf, String> {
        let Some(target_dir) = initial_final.parent() else {
            return Err("Path tujuan akhir tidak memiliki direktori induk".to_string());
        };
        let leaf = initial_final
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| "Nama berkas akhir tidak valid".to_string())?;
        let (stem, dot_ext) = split_stem_and_dot_ext(leaf);

        if !initial_final.exists() && fs::rename(part_path, initial_final).is_ok() {
            return Ok(initial_final.to_path_buf());
        }
        for idx in 1usize..10_000usize {
            let cand = target_dir.join(format!("{stem} ({idx}){dot_ext}"));
            if !cand.exists() && !reserved_paths.contains(&cand) {
                reserved_paths.insert(cand.clone());
                if fs::rename(part_path, &cand).is_ok() {
                    return Ok(cand);
                }
            }
        }
        Err("Gagal memindahkan berkas .part ke nama tujuan akhir tanpa menimpa berkas ada".to_string())
    }

    fn shutdown_sockets_except(shared: &ReceiverShared, except_sock: Option<&Arc<TcpStream>>) {
        let mut to_close: Vec<Arc<TcpStream>> = Vec::new();
        if let Ok(conns) = shared.active_conns.lock() {
            for s in conns.iter() {
                let is_self = except_sock.is_some_and(|ex| Arc::ptr_eq(s, ex));
                if !is_self {
                    to_close.push(s.clone());
                }
            }
        }
        for s in to_close {
            let _ = s.shutdown(Shutdown::Both);
        }
    }

    fn handle_http_connection(
        shared: &Arc<ReceiverShared>,
        raw: TcpStream,
        peer_ip: Ipv4Addr,
        _conn_guard: ActiveConnCountGuard,
        sock_arc: Arc<TcpStream>,
    ) {
        let _ = raw.set_nonblocking(false);
        let _ = raw.set_nodelay(true);
        let _ = raw.set_read_timeout(Some(Duration::from_millis(3_000)));
        let _ = raw.set_write_timeout(Some(Duration::from_secs(30)));

        // First-byte peek: 0x16 -> TLS 1.3 Server; ASCII HTTP verb -> plain HTTP/1.1
        let started_peek = Instant::now();
        let mut first = [0u8; 1];
        loop {
            if shared.stop_flag.load(Ordering::Acquire) {
                return;
            }
            match sock_arc.peek(&mut first) {
                Ok(0) => return,
                Ok(_) => break,
                Err(ref e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
                    ) =>
                {
                    if started_peek.elapsed() >= Duration::from_secs(3) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return,
            }
        }

        let mut transport = if first[0] == 0x16 {
            #[cfg(windows)]
            {
                match native_transport::tls13::server::accept(sock_arc.clone(), &shared.stop_flag) {
                    Ok(tls) => ServerTransport::Tls(tls),
                    Err(_) => return,
                }
            }
            #[cfg(not(windows))]
            {
                return;
            }
        } else if matches!(first[0], b'G' | b'P' | b'O' | b'H' | b'D') {
            ServerTransport::Plain(sock_arc.clone())
        } else {
            return;
        };

        let Ok(mut head) = read_http11_request_head(&mut transport, &shared.stop_flag) else {
            return;
        };

        let route = (head.method.as_str(), head.path.as_str());
        match route {
            ("GET", "/api/localsend/v2/info") => {
                let (alias, port) = shared
                    .config
                    .read()
                    .map(|c| (c.alias.clone(), shared.bound_port))
                    .unwrap_or_else(|_| ("iPhone Link PC".to_string(), shared.bound_port));
                let info_val = build_sender_info_json_with_alias_port(
                    &alias,
                    &shared.own_fingerprint,
                    port,
                    LocalSendProtocol::Https,
                    None,
                );
                write_json_response(&mut transport, 200, "OK", &info_val, &shared.stop_flag);
            }
            ("POST", "/api/localsend/v2/register") => {
                let body = read_small_http_body(&mut head, &mut transport, &shared.stop_flag)
                    .unwrap_or_default();
                if let Ok(val) = serde_json::from_slice(&body) {
                    if let Some(peer) = parse_peer_from_json_value(
                        &val,
                        peer_ip,
                        &shared.own_fingerprint,
                        LocalSendProtocol::Https,
                    ) {
                        if let Ok(mut cache) = shared.passive_peers.lock() {
                            cache.insert(peer.ip, peer);
                        }
                    }
                }
                let (alias, port) = shared
                    .config
                    .read()
                    .map(|c| (c.alias.clone(), shared.bound_port))
                    .unwrap_or_else(|_| ("iPhone Link PC".to_string(), shared.bound_port));
                let info_val = build_sender_info_json_with_alias_port(
                    &alias,
                    &shared.own_fingerprint,
                    port,
                    LocalSendProtocol::Https,
                    None,
                );
                write_json_response(&mut transport, 200, "OK", &info_val, &shared.stop_flag);
            }
            ("POST", "/api/localsend/v2/prepare-upload") => {
                handle_prepare_upload(shared, &mut head, &mut transport, peer_ip);
            }
            ("POST", "/api/localsend/v2/upload") => {
                handle_upload(shared, &mut head, &mut transport, &sock_arc);
            }
            ("POST", "/api/localsend/v2/cancel") => {
                handle_cancel(shared, &head, &mut transport, &sock_arc);
            }
            _ => {
                write_json_error(
                    &mut transport,
                    404,
                    "Not Found",
                    "Not found",
                    &shared.stop_flag,
                );
            }
        }
        transport.close_gracefully(&shared.stop_flag);
    }

    fn handle_prepare_upload(
        shared: &Arc<ReceiverShared>,
        head: &mut ParsedHttpRequestHead,
        transport: &mut ServerTransport,
        peer_ip: Ipv4Addr,
    ) {
        let Ok(body) = read_small_http_body(head, transport, &shared.stop_flag) else {
            write_json_error(
                transport,
                400,
                "Bad Request",
                "Invalid prepare-upload body",
                &shared.stop_flag,
            );
            return;
        };
        let Ok(val) = serde_json::from_slice(&body) else {
            write_json_error(
                transport,
                400,
                "Bad Request",
                "Malformed JSON payload",
                &shared.stop_flag,
            );
            return;
        };

        let (receive_dir, quick_save) = match shared.config.read() {
            Ok(c) => (c.receive_dir.clone(), c.quick_save),
            Err(_) => {
                write_json_error(
                    transport,
                    500,
                    "Internal Server Error",
                    "Internal config lock error",
                    &shared.stop_flag,
                );
                return;
            }
        };

        if let Err(dir_err) = probe_dir_writable(&receive_dir) {
            let _ = shared.ui_tx.send(LocalSendProgressEvent::Error {
                message: dir_err.clone(),
            });
            write_json_error(
                transport,
                500,
                "Internal Server Error",
                &dir_err,
                &shared.stop_flag,
            );
            return;
        }

        let Some(root_obj) = val.as_object() else {
            write_json_error(
                transport,
                400,
                "Bad Request",
                "Expected JSON object",
                &shared.stop_flag,
            );
            return;
        };
        let peer_info_val = root_obj.get("info").cloned().unwrap_or(Value::Null);
        let parsed_peer = parse_peer_from_json_value(
            &peer_info_val,
            peer_ip,
            &shared.own_fingerprint,
            LocalSendProtocol::Https,
        );
        let (peer_alias, peer_model) = match parsed_peer {
            Some(ref p) => {
                if let Ok(mut cache) = shared.passive_peers.lock() {
                    cache.insert(p.ip, p.clone());
                }
                (p.alias.clone(), p.device_model.clone())
            }
            None => ("iPhone".to_string(), "iPhone".to_string()),
        };

        let Some(files_obj) = root_obj.get("files").and_then(|v| v.as_object()) else {
            write_json_error(
                transport,
                400,
                "Bad Request",
                "Missing files object",
                &shared.stop_flag,
            );
            return;
        };
        if files_obj.is_empty() || files_obj.len() > LOCALSEND_MAX_DROP_FILES {
            write_json_error(
                transport,
                400,
                "Bad Request",
                "Invalid file count (must be 1..=500)",
                &shared.stop_flag,
            );
            return;
        }

        let mut entries: BTreeMap<String, ReceiveFileEntry> = BTreeMap::new();
        let mut resp_tokens: Map<String, Value> = Map::new();
        let mut preview_names: Vec<String> = Vec::new();
        let mut total_bytes: u64 = 0;

        for (idx, (fid, fval)) in files_obj.iter().enumerate() {
            let Some(fobj) = fval.as_object() else {
                write_json_error(
                    transport,
                    400,
                    "Bad Request",
                    "Invalid file entry",
                    &shared.stop_flag,
                );
                return;
            };
            let raw_name = fobj
                .get("fileName")
                .and_then(|v| v.as_str())
                .unwrap_or("file.bin");
            let sanitized_rel = match sanitize_incoming_relative_file_name(raw_name) {
                Ok(s) => s,
                Err(msg) => {
                    write_json_error(transport, 400, "Bad Request", &msg, &shared.stop_flag);
                    return;
                }
            };
            let leaf_name = Path::new(&sanitized_rel)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&sanitized_rel)
                .to_string();
            let size = fobj.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            if size > MAX_UPLOAD_SINGLE_FILE_BYTES {
                write_json_error(
                    transport,
                    400,
                    "Bad Request",
                    "File size exceeds 16 GiB safety limit",
                    &shared.stop_flag,
                );
                return;
            }
            total_bytes = total_bytes.saturating_add(size);
            if preview_names.len() < 3 {
                preview_names.push(leaf_name.clone());
            }
            let token = generate_random_hex_id(16);
            resp_tokens.insert(fid.clone(), Value::String(token.clone()));
            entries.insert(
                fid.clone(),
                ReceiveFileEntry {
                    file_index: idx + 1,
                    sanitized_rel,
                    leaf_name,
                    expected_size: size,
                    token,
                    state: ReceiveFileState::Pending,
                },
            );
        }

        let session_id = generate_random_hex_id(16);
        let initial_decision = if quick_save {
            OfferDecision::Accepted
        } else {
            OfferDecision::Pending
        };
        let decision_pair = Arc::new((Mutex::new(initial_decision), Condvar::new()));
        let session_cancelled = Arc::new(AtomicBool::new(false));
        let now = Instant::now();

        {
            let Ok(mut active) = shared.active_session.lock() else {
                write_json_error(
                    transport,
                    500,
                    "Internal Server Error",
                    "Session mutex error",
                    &shared.stop_flag,
                );
                return;
            };
            if let Some(ref existing) = *active {
                let all_done = existing
                    .files
                    .values()
                    .all(|e| matches!(e.state, ReceiveFileState::Done { .. }));
                if !existing.cancelled.load(Ordering::Acquire) && !all_done {
                    write_json_error(
                        transport,
                        409,
                        "Conflict",
                        "Blocked by another active session",
                        &shared.stop_flag,
                    );
                    return;
                }
            }
            *active = Some(ActiveReceiveSession {
                session_id: session_id.clone(),
                peer_alias: peer_alias.clone(),
                dest_dir: receive_dir,
                files: entries,
                total_expected_bytes: total_bytes,
                offer_decision: decision_pair.clone(),
                speed_tracker: LocalSendSpeedTracker::new_at(now),
                last_emit_at: now,
                cancelled: session_cancelled.clone(),
                saved_names: Vec::new(),
                reserved_paths: BTreeSet::new(),
                upload_sockets: Vec::new(),
            });
        }

        if !quick_save {
            let file_count = resp_tokens.len();
            let _ = shared.ui_tx.send(LocalSendProgressEvent::IncomingOffer {
                session_id: session_id.clone(),
                peer_alias: peer_alias.clone(),
                peer_model,
                file_count,
                total_bytes,
                preview_names,
            });

            let deadline = Instant::now() + Duration::from_secs(LOCALSEND_OFFER_TIMEOUT_SECS);
            let (lock, cvar) = &*decision_pair;
            let mut decided = OfferDecision::Pending;
            if let Ok(mut guard) = lock.lock() {
                while *guard == OfferDecision::Pending
                    && !shared.stop_flag.load(Ordering::Acquire)
                    && !session_cancelled.load(Ordering::Acquire)
                {
                    let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                        break;
                    };
                    let slice = rem.min(Duration::from_millis(250));
                    match cvar.wait_timeout(guard, slice) {
                        Ok((g, _)) => guard = g,
                        Err(poisoned) => guard = poisoned.into_inner().0,
                    }
                }
                decided = *guard;
            }
            if decided != OfferDecision::Accepted
                || shared.stop_flag.load(Ordering::Acquire)
                || session_cancelled.load(Ordering::Acquire)
            {
                if let Ok(mut active) = shared.active_session.lock() {
                    if active
                        .as_ref()
                        .is_some_and(|s| s.session_id == session_id)
                    {
                        *active = None;
                    }
                }
                write_json_error(
                    transport,
                    403,
                    "Forbidden",
                    "Rejected or timed out",
                    &shared.stop_flag,
                );
                return;
            }
        }

        let mut ok_map = Map::new();
        ok_map.insert("sessionId".to_string(), Value::String(session_id));
        ok_map.insert("files".to_string(), Value::Object(resp_tokens));
        write_json_response(
            transport,
            200,
            "OK",
            &Value::Object(ok_map),
            &shared.stop_flag,
        );
    }

    fn handle_upload(
        shared: &Arc<ReceiverShared>,
        head: &mut ParsedHttpRequestHead,
        transport: &mut ServerTransport,
        sock_arc: &Arc<TcpStream>,
    ) {
        let _ = sock_arc.set_read_timeout(Some(Duration::from_secs(60)));
        if head.expect_100 {
            let _ = transport.write_all(b"HTTP/1.1 100 Continue\r\n\r\n", &shared.stop_flag);
        }

        let qp = parse_query_params(&head.query);
        let session_id = qp.get("sessionId").map(String::as_str).unwrap_or("");
        let file_id = qp.get("fileId").map(String::as_str).unwrap_or("");
        let token = qp.get("token").map(String::as_str).unwrap_or("");
        if session_id.is_empty() || file_id.is_empty() || token.is_empty() {
            write_json_error(
                transport,
                400,
                "Bad Request",
                "Missing query parameters",
                &shared.stop_flag,
            );
            return;
        }

        let (
            session_cancel,
            part_path,
            part_file,
            initial_final,
            leaf_name,
            file_index,
            file_count,
            expected_size,
            peer_alias,
            total_expected_bytes,
            progress_bytes_at_start,
        ) = {
            let Ok(mut active_guard) = shared.active_session.lock() else {
                write_json_error(
                    transport,
                    500,
                    "Internal Server Error",
                    "Session mutex error",
                    &shared.stop_flag,
                );
                return;
            };
            let Some(ref mut sess) = *active_guard else {
                write_json_error(
                    transport,
                    403,
                    "Forbidden",
                    "No active session",
                    &shared.stop_flag,
                );
                return;
            };
            if !constant_time_eq(sess.session_id.as_bytes(), session_id.as_bytes()) {
                write_json_error(
                    transport,
                    409,
                    "Conflict",
                    "Invalid sessionId",
                    &shared.stop_flag,
                );
                return;
            }
            if sess.cancelled.load(Ordering::Acquire) {
                write_json_error(
                    transport,
                    403,
                    "Forbidden",
                    "Session cancelled",
                    &shared.stop_flag,
                );
                return;
            }
            if let Ok(dec) = sess.offer_decision.0.lock() {
                if *dec != OfferDecision::Accepted {
                    write_json_error(
                        transport,
                        403,
                        "Forbidden",
                        "Offer not accepted",
                        &shared.stop_flag,
                    );
                    return;
                }
            }

            let dest_dir = sess.dest_dir.clone();
            let Some(entry) = sess.files.get(file_id) else {
                write_json_error(
                    transport,
                    403,
                    "Forbidden",
                    "Invalid fileId",
                    &shared.stop_flag,
                );
                return;
            };
            if !constant_time_eq(entry.token.as_bytes(), token.as_bytes())
                || !matches!(entry.state, ReceiveFileState::Pending)
            {
                write_json_error(
                    transport,
                    403,
                    "Forbidden",
                    "Invalid or already used token",
                    &shared.stop_flag,
                );
                return;
            }
            let sanitized_rel = entry.sanitized_rel.clone();
            let leaf_name = entry.leaf_name.clone();
            let file_index = entry.file_index;
            let expected_size = entry.expected_size;

            let (part_path, part_file, initial_final) = match open_part_and_reserve_target(
                &dest_dir,
                &sanitized_rel,
                &mut sess.reserved_paths,
            ) {
                Ok(v) => v,
                Err(msg) => {
                    let _ = shared.ui_tx.try_send(LocalSendProgressEvent::Error {
                        message: msg.clone(),
                    });
                    write_json_error(
                        transport,
                        500,
                        "Internal Server Error",
                        &msg,
                        &shared.stop_flag,
                    );
                    return;
                }
            };

            if let Some(entry_mut) = sess.files.get_mut(file_id) {
                entry_mut.state = ReceiveFileState::Uploading { bytes_written: 0 };
            }
            sess.upload_sockets.push(sock_arc.clone());
            let file_count = sess.files.len();
            let peer_alias = sess.peer_alias.clone();
            let total_expected = sess.total_expected_bytes;
            let sum_done: u64 = sess
                .files
                .values()
                .map(|e| match e.state {
                    ReceiveFileState::Uploading { bytes_written } => bytes_written,
                    ReceiveFileState::Done { final_size } => final_size,
                    _ => 0,
                })
                .sum();
            sess.last_emit_at = Instant::now();
            (
                sess.cancelled.clone(),
                part_path,
                part_file,
                initial_final,
                leaf_name,
                file_index,
                file_count,
                expected_size,
                peer_alias,
                total_expected,
                sum_done,
            )
        };

        let mut cleanup_guard = PartFileCleanupGuard::new(part_path.clone());
        let _ = shared
            .ui_tx
            .try_send(LocalSendProgressEvent::Receiving(LocalSendTransferProgress {
                direction: LocalSendTransferDirection::Receiving,
                peer_alias: peer_alias.clone(),
                file_index,
                file_count,
                current_file: leaf_name.clone(),
                bytes_transferred: progress_bytes_at_start,
                total_bytes: total_expected_bytes,
                percent: LocalSendSpeedTracker::compute_percent(
                    progress_bytes_at_start,
                    total_expected_bytes,
                ),
                speed_bytes_per_sec: 0,
                eta_secs: None,
            }));

        let mut writer = BufWriter::with_capacity(LOCALSEND_UPLOAD_CHUNK_BYTES, part_file);
        let mut written_for_file: u64 = 0;

        let combined_stop = AtomicBool::new(false);
        let leftover = std::mem::take(&mut head.leftover);
        let stream_res: Result<(), String> = (|| {
            let mut reader = BufferedServerReader::new(transport, leftover, &shared.stop_flag);
            let mut handle_chunk = |chunk: &[u8]| -> Result<(), String> {
                if shared.stop_flag.load(Ordering::Acquire)
                    || session_cancel.load(Ordering::Acquire)
                {
                    combined_stop.store(true, Ordering::Release);
                    return Err("Penerimaan dibatalkan".to_string());
                }
                writer
                    .write_all(chunk)
                    .map_err(|e| format!("Gagal menulis berkas ke disk: {e}"))?;
                written_for_file = written_for_file.saturating_add(chunk.len() as u64);

                let mut emit_ev: Option<LocalSendTransferProgress> = None;
                if let Ok(mut active) = shared.active_session.lock() {
                    if let Some(ref mut sess) = *active {
                        if sess.session_id == session_id {
                            if let Some(e) = sess.files.get_mut(file_id) {
                                e.state = ReceiveFileState::Uploading {
                                    bytes_written: written_for_file,
                                };
                            }
                            let sum_done: u64 = sess
                                .files
                                .values()
                                .map(|e| match e.state {
                                    ReceiveFileState::Uploading { bytes_written } => bytes_written,
                                    ReceiveFileState::Done { final_size } => final_size,
                                    _ => 0,
                                })
                                .sum();
                            let now = Instant::now();
                            let (spd, eta) = sess
                                .speed_tracker
                                .record_at(sum_done, sess.total_expected_bytes, now);
                            if LocalSendSpeedTracker::should_emit_progress(
                                sess.last_emit_at,
                                now,
                                sum_done,
                                sess.total_expected_bytes,
                                false,
                            ) {
                                sess.last_emit_at = now;
                                emit_ev = Some(LocalSendTransferProgress {
                                    direction: LocalSendTransferDirection::Receiving,
                                    peer_alias: sess.peer_alias.clone(),
                                    file_index,
                                    file_count: sess.files.len(),
                                    current_file: leaf_name.clone(),
                                    bytes_transferred: sum_done,
                                    total_bytes: sess.total_expected_bytes,
                                    percent: LocalSendSpeedTracker::compute_percent(
                                        sum_done,
                                        sess.total_expected_bytes,
                                    ),
                                    speed_bytes_per_sec: spd,
                                    eta_secs: eta,
                                });
                            }
                        }
                    }
                }
                if let Some(prog) = emit_ev {
                    let _ = shared.ui_tx.try_send(LocalSendProgressEvent::Receiving(prog));
                }
                Ok(())
            };

            if head.is_chunked {
                stream_chunked_body_into(&mut reader, &mut handle_chunk)?;
            } else {
                let target_len = head.content_length.unwrap_or(expected_size);
                if target_len > MAX_UPLOAD_SINGLE_FILE_BYTES {
                    return Err("Ukuran unggahan melebihi batas".to_string());
                }
                reader.read_exact_streaming(target_len, &mut handle_chunk)?;
            }
            if !head.is_chunked && expected_size > 0 && written_for_file != expected_size {
                return Err("Ukuran berkas terpotong sebelum selesai".to_string());
            }
            Ok(())
        })();

        if let Err(err_msg) = stream_res {
            drop(writer);
            drop(cleanup_guard); // Deterministic `.ipl_part.*` deletion before reporting failure
            let was_cancelled = session_cancel.load(Ordering::Acquire)
                || shared.stop_flag.load(Ordering::Acquire)
                || combined_stop.load(Ordering::Acquire);
            if let Ok(mut active) = shared.active_session.lock() {
                if let Some(ref mut sess) = *active {
                    if sess.session_id == session_id {
                        if let Some(e) = sess.files.get_mut(file_id) {
                            e.state = ReceiveFileState::Failed;
                        }
                        if !was_cancelled {
                            // Clear failed session so future sends aren't stuck with 409 Conflict
                            *active = None;
                        }
                    }
                }
            }
            if !was_cancelled {
                let _ = shared.ui_tx.send(LocalSendProgressEvent::Error {
                    message: err_msg.clone(),
                });
            }
            let status = if was_cancelled { 409 } else { 500 };
            write_json_error(
                transport,
                status,
                if was_cancelled { "Cancelled" } else { "Internal Server Error" },
                &err_msg,
                &shared.stop_flag,
            );
            return;
        }

        if let Err(e) = writer.flush() {
            drop(writer);
            drop(cleanup_guard);
            let msg = format!("Gagal melakukan flush berkas: {e}");
            let _ = shared.ui_tx.send(LocalSendProgressEvent::Error {
                message: msg.clone(),
            });
            write_json_error(
                transport,
                500,
                "Internal Server Error",
                &msg,
                &shared.stop_flag,
            );
            return;
        }
        drop(writer); // Must close Windows file handle before atomic rename

        let mut finish_events: Vec<LocalSendProgressEvent> = Vec::new();
        let rename_res: Result<(), String> = (|| {
            let Ok(mut active) = shared.active_session.lock() else {
                return Err("Session mutex error".to_string());
            };
            let Some(ref mut sess) = *active else {
                return Err("Sesi penerimaan telah dibatalkan".to_string());
            };
            if sess.session_id != session_id || sess.cancelled.load(Ordering::Acquire) {
                return Err("Sesi penerimaan telah dibatalkan".to_string());
            }
            let saved_final = atomic_rename_with_collision_guard(
                &part_path,
                &initial_final,
                &mut sess.reserved_paths,
            )?;
            cleanup_guard.disarm();
            let saved_leaf = saved_final
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&leaf_name)
                .to_string();
            sess.saved_names.push(saved_leaf);
            if let Some(e) = sess.files.get_mut(file_id) {
                e.state = ReceiveFileState::Done {
                    final_size: written_for_file,
                };
            }
            let all_done = sess
                .files
                .values()
                .all(|e| matches!(e.state, ReceiveFileState::Done { .. }));
            if all_done {
                let sum_done: u64 = sess
                    .files
                    .values()
                    .map(|e| match e.state {
                        ReceiveFileState::Done { final_size } => final_size,
                        _ => 0,
                    })
                    .sum();
                let (spd, _) = sess.speed_tracker.record(sum_done, sess.total_expected_bytes);
                finish_events.push(LocalSendProgressEvent::Receiving(
                    LocalSendTransferProgress {
                        direction: LocalSendTransferDirection::Receiving,
                        peer_alias: sess.peer_alias.clone(),
                        file_index: sess.files.len(),
                        file_count: sess.files.len(),
                        current_file: leaf_name.clone(),
                        bytes_transferred: sum_done,
                        total_bytes: sess.total_expected_bytes.max(sum_done),
                        percent: 100.0,
                        speed_bytes_per_sec: spd,
                        eta_secs: Some(0),
                    },
                ));
                finish_events.push(LocalSendProgressEvent::ReceiveDone {
                    peer_alias: sess.peer_alias.clone(),
                    files_received: sess.files.len(),
                    total_bytes: sum_done,
                    saved_names: sess.saved_names.clone(),
                });
                *active = None;
            }
            Ok(())
        })();

        if let Err(err_msg) = rename_res {
            drop(cleanup_guard);
            let _ = shared.ui_tx.send(LocalSendProgressEvent::Error {
                message: err_msg.clone(),
            });
            write_json_error(
                transport,
                500,
                "Internal Server Error",
                &err_msg,
                &shared.stop_flag,
            );
            return;
        }

        let mut ok_map = Map::new();
        ok_map.insert("status".to_string(), Value::String("ok".to_string()));
        write_json_response(
            transport,
            200,
            "OK",
            &Value::Object(ok_map),
            &shared.stop_flag,
        );
        for ev in finish_events {
            let _ = shared.ui_tx.send(ev);
        }
    }

    fn handle_cancel(
        shared: &Arc<ReceiverShared>,
        head: &ParsedHttpRequestHead,
        transport: &mut ServerTransport,
        sock_arc: &Arc<TcpStream>,
    ) {
        let qp = parse_query_params(&head.query);
        let sid = qp.get("sessionId").map(String::as_str).unwrap_or("");
        let mut to_shutdown: Vec<Arc<TcpStream>> = Vec::new();
        let mut matched = false;
        if let Ok(mut active) = shared.active_session.lock() {
            let matches_sid = active.as_ref().is_some_and(|s| {
                sid.is_empty() || constant_time_eq(s.session_id.as_bytes(), sid.as_bytes())
            });
            if matches_sid {
                if let Some(sess) = active.take() {
                    matched = true;
                    sess.cancelled.store(true, Ordering::SeqCst);
                    if let Ok(mut d) = sess.offer_decision.0.lock() {
                        *d = OfferDecision::Rejected;
                    }
                    sess.offer_decision.1.notify_all();
                    for usock in sess.upload_sockets {
                        if !Arc::ptr_eq(&usock, sock_arc) {
                            to_shutdown.push(usock);
                        }
                    }
                }
            }
        }
        for s in to_shutdown {
            let _ = s.shutdown(Shutdown::Both);
        }
        if matched {
            let _ = shared.ui_tx.send(LocalSendProgressEvent::Cancelled {
                message: "Pengirim membatalkan transfer".to_string(),
            });
        }
        let mut ok_map = Map::new();
        ok_map.insert("cancelled".to_string(), Value::Bool(matched));
        write_json_response(
            transport,
            200,
            "OK",
            &Value::Object(ok_map),
            &shared.stop_flag,
        );
    }

    /// Running LocalSend v2.1/v2.2 HTTPS + HTTP + Multicast receiver with deterministic blocking stop.
    pub struct LocalSendReceiverHandle {
        shared: Arc<ReceiverShared>,
        tcp_thread: Option<JoinHandle<()>>,
        mcast_thread: Option<JoinHandle<()>>,
    }

    impl LocalSendReceiverHandle {
        pub fn start(
            config: LocalSendReceiverConfig,
            ui_tx: mpsc::SyncSender<LocalSendProgressEvent>,
        ) -> Result<Self, LocalSendReceiverStatus> {
            let listener = TcpListener::bind((config.bind_addr, config.port)).map_err(|e| {
                if e.kind() == io::ErrorKind::AddrInUse {
                    let st = LocalSendReceiverStatus::PortInUse { port: config.port };
                    let _ = ui_tx.send(LocalSendProgressEvent::ReceiverStatusChanged(st.clone()));
                    st
                } else {
                    let st = LocalSendReceiverStatus::Error(format!(
                        "Gagal membuka port {} LocalSend: {e}",
                        config.port
                    ));
                    let _ = ui_tx.send(LocalSendProgressEvent::ReceiverStatusChanged(st.clone()));
                    st
                }
            })?;
            let bound_port = listener.local_addr().map(|a| a.port()).unwrap_or(config.port);
            let _ = listener.set_nonblocking(true);

            let own_fp = generate_sender_fingerprint();
            let alias = if config.alias.trim().is_empty() {
                "iPhone Link PC".to_string()
            } else {
                config.alias.trim().to_string()
            };
            let enable_mcast =
                config.enable_multicast && !crate::connection::is_loopback_only_test_mode();

            let shared = Arc::new(ReceiverShared {
                stop_flag: AtomicBool::new(false),
                config: RwLock::new(config),
                own_fingerprint: own_fp,
                bound_port,
                ui_tx: ui_tx.clone(),
                active_conns: Mutex::new(Vec::new()),
                active_conn_count: AtomicUsize::new(0),
                active_session: Mutex::new(None),
                passive_peers: Mutex::new(BTreeMap::new()),
            });

            let shared_tcp = shared.clone();
            let tcp_thread = std::thread::Builder::new()
                .name("localsend-rx-tcp".to_string())
                .spawn(move || {
                    while !shared_tcp.stop_flag.load(Ordering::Acquire) {
                        match listener.accept() {
                            Ok((raw, addr)) => {
                                let SocketAddr::V4(v4) = addr else {
                                    continue;
                                };
                                let peer_ip = *v4.ip();
                                if !is_allowed_localsend_target_ipv4(peer_ip) {
                                    continue;
                                }
                                let prev = shared_tcp
                                    .active_conn_count
                                    .fetch_add(1, Ordering::SeqCst);
                                if prev >= LOCALSEND_MAX_CONCURRENT_RX_CONNS {
                                    shared_tcp.active_conn_count.fetch_sub(1, Ordering::AcqRel);
                                    continue;
                                }
                                let sock_arc = match raw.try_clone() {
                                    Ok(cloned) => Arc::new(cloned),
                                    Err(_) => {
                                        shared_tcp.active_conn_count.fetch_sub(1, Ordering::AcqRel);
                                        continue;
                                    }
                                };
                                if let Ok(mut conns) = shared_tcp.active_conns.lock() {
                                    conns.push(sock_arc.clone());
                                }
                                let guard = ActiveConnCountGuard(shared_tcp.clone(), sock_arc.clone());
                                let s_worker = shared_tcp.clone();
                                let _ = std::thread::Builder::new()
                                    .name("localsend-rx-conn".to_string())
                                    .spawn(move || {
                                        handle_http_connection(
                                            &s_worker, raw, peer_ip, guard, sock_arc,
                                        );
                                    });
                            }
                            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                                std::thread::sleep(Duration::from_millis(25));
                            }
                            Err(_) => {
                                if shared_tcp.stop_flag.load(Ordering::Acquire) {
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(40));
                            }
                        }
                    }
                })
                .map_err(|e| LocalSendReceiverStatus::Error(format!("Gagal spawn receiver thread: {e}")))?;

            let mcast_thread = if enable_mcast {
                let shared_mcast = shared.clone();
                std::thread::Builder::new()
                    .name("localsend-mcast-rx".to_string())
                    .spawn(move || {
                        run_multicast_responder_loop(&shared_mcast);
                    })
                    .ok()
            } else {
                None
            };

            let _ = ui_tx.send(LocalSendProgressEvent::ReceiverStatusChanged(
                LocalSendReceiverStatus::Active {
                    port: bound_port,
                    alias,
                },
            ));

            Ok(Self {
                shared,
                tcp_thread: Some(tcp_thread),
                mcast_thread,
            })
        }

        pub fn bound_port(&self) -> u16 {
            self.shared.bound_port
        }

        pub fn update_config(&self, receive_dir: PathBuf, quick_save: bool) {
            if let Ok(mut c) = self.shared.config.write() {
                c.receive_dir = receive_dir;
                c.quick_save = quick_save;
            }
        }

        pub fn respond_to_offer(&self, session_id: &str, accept: bool) {
            let mut wake_pair: Option<Arc<(Mutex<OfferDecision>, Condvar)>> = None;
            if let Ok(active) = self.shared.active_session.lock() {
                if let Some(ref sess) = *active {
                    if session_id.is_empty()
                        || constant_time_eq(sess.session_id.as_bytes(), session_id.as_bytes())
                    {
                        wake_pair = Some(sess.offer_decision.clone());
                    }
                }
            }
            if let Some(pair) = wake_pair {
                if let Ok(mut d) = pair.0.lock() {
                    *d = if accept {
                        OfferDecision::Accepted
                    } else {
                        OfferDecision::Rejected
                    };
                }
                pair.1.notify_all();
            }
        }

        pub fn cancel_active_receive(&self) {
            let mut to_shutdown: Vec<Arc<TcpStream>> = Vec::new();
            let mut had_active = false;
            if let Ok(mut active) = self.shared.active_session.lock() {
                if let Some(sess) = active.take() {
                    had_active = true;
                    sess.cancelled.store(true, Ordering::SeqCst);
                    if let Ok(mut d) = sess.offer_decision.0.lock() {
                        *d = OfferDecision::Rejected;
                    }
                    sess.offer_decision.1.notify_all();
                    to_shutdown = sess.upload_sockets;
                }
            }
            for s in to_shutdown {
                let _ = s.shutdown(Shutdown::Both);
            }
            if had_active {
                let _ = self.shared.ui_tx.send(LocalSendProgressEvent::Cancelled {
                    message: "Penerimaan file dibatalkan".to_string(),
                });
            }
        }

        pub fn cached_peers(&self) -> Vec<LocalSendPeer> {
            self.shared
                .passive_peers
                .lock()
                .map(|m| m.values().cloned().collect())
                .unwrap_or_default()
        }

        /// Cleanly stops TCP listener, multicast responder, and active HTTP workers, blocking until
        /// port 53317 is released so rapid OFF -> ON toggles never trigger false `AddrInUse`.
        pub fn stop(&mut self) {
            self.shared.stop_flag.store(true, Ordering::SeqCst);
            if let Ok(mut active) = self.shared.active_session.lock() {
                if let Some(sess) = active.take() {
                    sess.cancelled.store(true, Ordering::SeqCst);
                    if let Ok(mut d) = sess.offer_decision.0.lock() {
                        *d = OfferDecision::Rejected;
                    }
                    sess.offer_decision.1.notify_all();
                }
            }
            shutdown_sockets_except(&self.shared, None);
            if let Some(h) = self.tcp_thread.take() {
                let _ = h.join();
            }
            if let Some(h) = self.mcast_thread.take() {
                let _ = h.join();
            }
            let _ = self
                .shared
                .ui_tx
                .try_send(LocalSendProgressEvent::ReceiverStatusChanged(
                    LocalSendReceiverStatus::Stopped,
                ));
        }
    }

    impl Drop for LocalSendReceiverHandle {
        fn drop(&mut self) {
            if self.tcp_thread.is_some() || self.mcast_thread.is_some() {
                self.stop();
            }
        }
    }

    fn run_multicast_responder_loop(shared: &Arc<ReceiverShared>) {
        let ifaces = enumerate_windows_lan_ipv4_interfaces();
        let listener = lan_net_ffi::bind_localsend_multicast_listener(&ifaces);
        let mut sender_sockets: Vec<UdpSocket> = Vec::new();
        for &local_v4 in &ifaces {
            if let Some(sock) = lan_net_ffi::create_multicast_sender_for_iface(local_v4) {
                sender_sockets.push(sock);
            }
        }
        let alias = shared
            .config
            .read()
            .map(|c| c.alias.clone())
            .unwrap_or_else(|_| "iPhone Link PC".to_string());
        let announce_bytes = serde_json::to_vec(&build_sender_info_json_with_alias_port(
            &alias,
            &shared.own_fingerprint,
            shared.bound_port,
            LocalSendProtocol::Https,
            Some(true),
        ))
        .unwrap_or_default();
        let mcast_target = SocketAddr::V4(SocketAddrV4::new(
            LOCALSEND_MULTICAST_ADDR,
            LOCALSEND_DEFAULT_PORT,
        ));
        for sock in &sender_sockets {
            let _ = sock.send_to(&announce_bytes, mcast_target);
        }

        let mut last_reply_by_ip: BTreeMap<Ipv4Addr, Instant> = BTreeMap::new();
        let mut buf = [0u8; 4096];
        while !shared.stop_flag.load(Ordering::Acquire) {
            let Some(ref sock) = listener else {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            match sock.recv_from(&mut buf) {
                Ok((n, SocketAddr::V4(src))) => {
                    let src_ip = *src.ip();
                    if !is_allowed_localsend_target_ipv4(src_ip) {
                        continue;
                    }
                    if let Some(peer) =
                        parse_multicast_announce_peer(&buf[..n], src_ip, &shared.own_fingerprint)
                    {
                        if let Ok(mut cache) = shared.passive_peers.lock() {
                            cache.insert(peer.ip, peer);
                        }
                    }
                    if let Some((peer, reply)) = handle_multicast_announce_packet(
                        &buf[..n],
                        src_ip,
                        &shared.own_fingerprint,
                        &alias,
                        shared.bound_port,
                    ) {
                        let now = Instant::now();
                        let allow = last_reply_by_ip
                            .get(&src_ip)
                            .is_none_or(|t| now.saturating_duration_since(*t) >= Duration::from_millis(500));
                        if allow {
                            last_reply_by_ip.insert(src_ip, now);
                            for s in &sender_sockets {
                                let _ = s.send_to(&reply, mcast_target);
                                let _ = s.send_to(&reply, SocketAddrV4::new(peer.ip, LOCALSEND_DEFAULT_PORT));
                            }
                        }
                    }
                }
                _ => {
                    std::thread::sleep(Duration::from_millis(40));
                }
            }
        }
    }
}

pub use receiver::{probe_dir_writable, LocalSendReceiverConfig, LocalSendReceiverHandle};

/// Filters and prioritizes physical Wi-Fi (`if_type == 71`) and Ethernet (`if_type == 6`) private LAN
/// interfaces while rejecting down adapters, loopback, APIPA (`169.254.x.x`), and virtual VPN/Hyper-V NICs.
pub fn select_lan_multicast_interfaces(candidates: &[LanInterfaceCandidate]) -> Vec<Ipv4Addr> {
    let mut wifi_phys = Vec::new();
    let mut eth_phys = Vec::new();
    let mut other_phys = Vec::new();
    let mut virtual_lan = Vec::new();

    for c in candidates {
        if !c.is_up || c.ip.is_loopback() || c.ip.is_unspecified() {
            continue;
        }
        let o = c.ip.octets();
        if o[0] == 169 && o[1] == 254 {
            continue;
        }
        if !is_private_lan_ipv4(c.ip) {
            continue;
        }
        if c.friendly_hint_virtual {
            if !virtual_lan.contains(&c.ip) {
                virtual_lan.push(c.ip);
            }
        } else if c.if_type == 71 {
            if !wifi_phys.contains(&c.ip) {
                wifi_phys.push(c.ip);
            }
        } else if c.if_type == 6 {
            if !eth_phys.contains(&c.ip) {
                eth_phys.push(c.ip);
            }
        } else if !other_phys.contains(&c.ip) {
            other_phys.push(c.ip);
        }
    }

    let mut out = Vec::new();
    for ip in wifi_phys.into_iter().chain(eth_phys).chain(other_phys) {
        if !out.contains(&ip) {
            out.push(ip);
        }
    }
    if out.is_empty() {
        for ip in virtual_lan {
            if !out.contains(&ip) {
                out.push(ip);
            }
        }
    }
    out
}

#[cfg(windows)]
mod lan_net_ffi {
    use super::win_dll_loader::load_dll_proc;
    use super::*;
    use std::os::windows::io::{AsRawSocket, FromRawSocket};

    type FnWsSocket = unsafe extern "system" fn(i32, i32, i32) -> usize;
    type FnWsSetsockopt = unsafe extern "system" fn(usize, i32, i32, *const u8, i32) -> i32;
    type FnWsBind = unsafe extern "system" fn(usize, *const SockAddrInRaw, i32) -> i32;
    type FnWsClosesocket = unsafe extern "system" fn(usize) -> i32;

    type FnGetAdaptersAddresses = unsafe extern "system" fn(
        family: u32,
        flags: u32,
        reserved: *mut c_void,
        adapter_addresses: *mut c_void,
        size_pointer: *mut u32,
    ) -> u32;

    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    struct SockAddrInRaw {
        sin_family: u16,
        sin_port: u16,
        sin_addr: [u8; 4],
        sin_zero: [u8; 8],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    struct SocketAddress {
        lp_sockaddr: *const u8,
        i_sockaddr_length: i32,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct IpAdapterUnicastAddress {
        length: u32,
        flags: u32,
        next: *const IpAdapterUnicastAddress,
        address: SocketAddress,
        prefix_origin: u32,
        suffix_origin: u32,
        dad_state: u32,
        valid_lifetime: u32,
        preferred_lifetime: u32,
        lease_lifetime: u32,
        on_link_prefix_length: u8,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct IpAdapterAddresses {
        length: u32,
        if_index: u32,
        next: *const IpAdapterAddresses,
        adapter_name: *const i8,
        first_unicast_address: *const IpAdapterUnicastAddress,
        first_anycast_address: *const c_void,
        first_multicast_address: *const c_void,
        first_dns_server_address: *const c_void,
        dns_suffix: *const u16,
        description: *const u16,
        friendly_name: *const u16,
        physical_address: [u8; 8],
        physical_address_length: u32,
        flags: u32,
        mtu: u32,
        if_type: u32,
        oper_status: i32,
    }

    unsafe fn utf16_ptr_to_lower(ptr_w: *const u16) -> String {
        if ptr_w.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        // SAFETY: `ptr_w` points into the active `GetAdaptersAddresses` heap buffer and is NUL-terminated.
        while len < 256 && *ptr_w.add(len) != 0 {
            len += 1;
        }
        // SAFETY: `len` code units starting at `ptr_w` are initialized UTF-16 values before the NUL terminator.
        let slice = std::slice::from_raw_parts(ptr_w, len);
        String::from_utf16_lossy(slice).to_ascii_lowercase()
    }

    fn is_virtual_adapter_label(friendly_lower: &str, desc_lower: &str) -> bool {
        const VIRTUAL_KEYWORDS: &[&str] = &[
            "hyper-v",
            "wsl",
            "vethernet",
            "loopback",
            "virtual",
            "vpn",
            "tap",
            "tun",
            "wireguard",
            "tailscale",
            "vmware",
            "virtualbox",
            "zerotier",
            "hamachi",
            "radmin",
            "km-test",
        ];
        VIRTUAL_KEYWORDS
            .iter()
            .any(|kw| friendly_lower.contains(kw) || desc_lower.contains(kw))
    }

    pub fn enumerate_lan_ipv4_with_prefix() -> Vec<(Ipv4Addr, u8)> {
        // SAFETY: dynamically resolves `GetAdaptersAddresses` from `iphlpapi.dll` with non-null check.
        let Some(get_adapters) =
            (unsafe { load_dll_proc::<FnGetAdaptersAddresses>("iphlpapi.dll", b"GetAdaptersAddresses\0") })
        else {
            return fallback_wifi_lan_ips().into_iter().map(|ip| (ip, 24)).collect();
        };

        const AF_INET_U32: u32 = 2;
        const GAA_FLAGS: u32 = 0x0002 | 0x0004 | 0x0010;
        const ERROR_SUCCESS: u32 = 0;
        const ERROR_BUFFER_OVERFLOW: u32 = 111;

        let mut buf_bytes: u32 = 0;
        // SAFETY: pass-1 buffer size query with null output pointer writes only into `buf_bytes`.
        let rc1 = unsafe { get_adapters(AF_INET_U32, GAA_FLAGS, ptr::null_mut(), ptr::null_mut(), &mut buf_bytes) };
        if (rc1 != ERROR_BUFFER_OVERFLOW && rc1 != ERROR_SUCCESS)
            || buf_bytes == 0
            || buf_bytes > 2 * 1024 * 1024
        {
            return fallback_wifi_lan_ips().into_iter().map(|ip| (ip, 24)).collect();
        }

        let mut aligned_buf: Vec<u64> = vec![0u64; (buf_bytes as usize).div_ceil(8)];
        // SAFETY: `aligned_buf` provides `buf_bytes` writable bytes with 8-byte alignment for `IpAdapterAddresses`.
        let mut rc2 = unsafe {
            get_adapters(
                AF_INET_U32,
                GAA_FLAGS,
                ptr::null_mut(),
                aligned_buf.as_mut_ptr().cast::<c_void>(),
                &mut buf_bytes,
            )
        };
        if rc2 == ERROR_BUFFER_OVERFLOW && buf_bytes > 0 && buf_bytes <= 2 * 1024 * 1024 {
            aligned_buf.resize((buf_bytes as usize).div_ceil(8), 0u64);
            // SAFETY: resized `aligned_buf` matches the updated `buf_bytes` returned by Windows.
            rc2 = unsafe {
                get_adapters(
                    AF_INET_U32,
                    GAA_FLAGS,
                    ptr::null_mut(),
                    aligned_buf.as_mut_ptr().cast::<c_void>(),
                    &mut buf_bytes,
                )
            };
        }
        if rc2 != ERROR_SUCCESS {
            return fallback_wifi_lan_ips().into_iter().map(|ip| (ip, 24)).collect();
        }

        let mut candidates = Vec::new();
        let mut cur = aligned_buf.as_ptr().cast::<IpAdapterAddresses>();
        let mut adapter_steps = 0usize;
        while !cur.is_null() && adapter_steps < 256 {
            adapter_steps += 1;
            // SAFETY: `cur` walks a valid linked list inside `aligned_buf` populated by `GetAdaptersAddresses`.
            let ad = unsafe { &*cur };
            if ad.length >= 108 {
                let is_up = ad.oper_status == 1;
                // SAFETY: `ad.friendly_name` and `ad.description` point to NUL-terminated UTF-16 strings in `aligned_buf`.
                let friendly_low = unsafe { utf16_ptr_to_lower(ad.friendly_name) };
                // SAFETY: same lifetime inside `aligned_buf`.
                let desc_low = unsafe { utf16_ptr_to_lower(ad.description) };
                let is_virtual = is_virtual_adapter_label(&friendly_low, &desc_low);

                let mut u_cur = ad.first_unicast_address;
                let mut u_steps = 0usize;
                while !u_cur.is_null() && u_steps < 64 {
                    u_steps += 1;
                    // SAFETY: `u_cur` walks unicast addresses inside `aligned_buf`.
                    let ua = unsafe { &*u_cur };
                    if !ua.address.lp_sockaddr.is_null() && ua.address.i_sockaddr_length >= 8 {
                        // SAFETY: `lp_sockaddr` points to at least 8 bytes (`SOCKADDR_IN` is 16 bytes when `AF_INET`).
                        let sa = unsafe { &*(ua.address.lp_sockaddr.cast::<SockAddrInRaw>()) };
                        if sa.sin_family == 2 && ua.address.i_sockaddr_length >= 16 {
                            let ip = Ipv4Addr::from(sa.sin_addr);
                            let prefix_len = if ua.length >= 60 && ua.on_link_prefix_length > 0 {
                                ua.on_link_prefix_length
                            } else {
                                24
                            };
                            candidates.push(LanInterfaceCandidate {
                                ip,
                                prefix_len,
                                if_type: ad.if_type,
                                is_up,
                                friendly_hint_virtual: is_virtual,
                            });
                        }
                    }
                    u_cur = ua.next;
                }
            }
            cur = ad.next;
        }

        let ordered_ips = select_lan_multicast_interfaces(&candidates);
        if ordered_ips.is_empty() {
            return fallback_wifi_lan_ips().into_iter().map(|ip| (ip, 24)).collect();
        }
        ordered_ips
            .into_iter()
            .map(|ip| {
                let pfx = candidates
                    .iter()
                    .find(|c| c.ip == ip)
                    .map(|c| c.prefix_len)
                    .unwrap_or(24);
                (ip, pfx)
            })
            .collect()
    }

    pub fn enumerate_lan_ipv4_interfaces() -> Vec<Ipv4Addr> {
        enumerate_lan_ipv4_with_prefix()
            .into_iter()
            .map(|(ip, _)| ip)
            .collect()
    }

    pub fn bind_localsend_multicast_listener(ifaces: &[Ipv4Addr]) -> Option<UdpSocket> {
        let _wsa_init = UdpSocket::bind("127.0.0.1:0").ok()?;
        // SAFETY: loads standard Winsock2 symbols cleanly via `LoadLibraryW` + `GetProcAddress`.
        let (ws_socket, ws_setsockopt, ws_bind, ws_closesocket) = unsafe {
            (
                load_dll_proc::<FnWsSocket>("ws2_32.dll", b"socket\0")?,
                load_dll_proc::<FnWsSetsockopt>("ws2_32.dll", b"setsockopt\0")?,
                load_dll_proc::<FnWsBind>("ws2_32.dll", b"bind\0")?,
                load_dll_proc::<FnWsClosesocket>("ws2_32.dll", b"closesocket\0")?,
            )
        };
        const AF_INET: i32 = 2;
        const SOCK_DGRAM: i32 = 2;
        const IPPROTO_UDP: i32 = 17;
        const SOL_SOCKET: i32 = 0xFFFF;
        const SO_REUSEADDR: i32 = 0x0004;
        const INVALID_SOCKET: usize = !0usize;

        // SAFETY: standard Winsock2 datagram socket creation after `UdpSocket` initialized WSA.
        let raw = unsafe { ws_socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP) };
        if raw == INVALID_SOCKET {
            return None;
        }
        let reuse: i32 = 1;
        // SAFETY: `raw` is a live UDP socket and `reuse` points to a valid `i32`.
        unsafe {
            let _ = ws_setsockopt(
                raw,
                SOL_SOCKET,
                SO_REUSEADDR,
                (&reuse as *const i32).cast::<u8>(),
                std::mem::size_of::<i32>() as i32,
            );
        }
        let addr = SockAddrInRaw {
            sin_family: AF_INET as u16,
            sin_port: LOCALSEND_DEFAULT_PORT.to_be(),
            sin_addr: [0, 0, 0, 0],
            sin_zero: [0; 8],
        };
        // SAFETY: `raw` and `addr` are valid for `SockAddrInRaw` length.
        let rc = unsafe { ws_bind(raw, &addr, std::mem::size_of::<SockAddrInRaw>() as i32) };
        if rc != 0 {
            // SAFETY: closing failed unbound socket `raw`.
            unsafe {
                let _ = ws_closesocket(raw);
            }
            return None;
        }
        // SAFETY: `raw` is a valid bound UDP socket whose ownership now transfers exclusively to `UdpSocket`.
        let sock = unsafe { UdpSocket::from_raw_socket(raw as u64) };
        let _ = sock.set_read_timeout(Some(Duration::from_millis(80)));
        let _ = sock.set_multicast_ttl_v4(4);
        let _ = sock.join_multicast_v4(&LOCALSEND_MULTICAST_ADDR, &Ipv4Addr::UNSPECIFIED);
        for &iface_ip in ifaces {
            if is_private_lan_ipv4(iface_ip) {
                let _ = sock.join_multicast_v4(&LOCALSEND_MULTICAST_ADDR, &iface_ip);
            }
        }
        Some(sock)
    }

    pub fn create_multicast_sender_for_iface(local_ip: Ipv4Addr) -> Option<UdpSocket> {
        const IPPROTO_IP: i32 = 0;
        const IP_MULTICAST_IF: i32 = 9;
        let sock = UdpSocket::bind(SocketAddrV4::new(local_ip, 0)).ok()?;
        let _ = sock.set_read_timeout(Some(Duration::from_millis(80)));
        let _ = sock.set_multicast_ttl_v4(4);
        let in_addr = local_ip.octets();
        // SAFETY: `sock` exposes a live Winsock handle and `in_addr` holds 4 network-byte-order IPv4 bytes.
        if let Some(ws_setsockopt) =
            unsafe { load_dll_proc::<FnWsSetsockopt>("ws2_32.dll", b"setsockopt\0") }
        {
            // SAFETY: setting outgoing multicast interface on live socket `sock`.
            unsafe {
                let _ = ws_setsockopt(
                    sock.as_raw_socket() as usize,
                    IPPROTO_IP,
                    IP_MULTICAST_IF,
                    in_addr.as_ptr(),
                    in_addr.len() as i32,
                );
            }
        }
        Some(sock)
    }
}

#[cfg(not(windows))]
mod lan_net_ffi {
    use super::*;

    pub fn enumerate_lan_ipv4_with_prefix() -> Vec<(Ipv4Addr, u8)> {
        fallback_wifi_lan_ips().into_iter().map(|ip| (ip, 24)).collect()
    }

    pub fn enumerate_lan_ipv4_interfaces() -> Vec<Ipv4Addr> {
        fallback_wifi_lan_ips()
    }

    pub fn bind_localsend_multicast_listener(ifaces: &[Ipv4Addr]) -> Option<UdpSocket> {
        let sock = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, LOCALSEND_DEFAULT_PORT)).ok()?;
        let _ = sock.set_read_timeout(Some(Duration::from_millis(80)));
        let _ = sock.set_multicast_ttl_v4(4);
        for &iface_ip in ifaces {
            if is_private_lan_ipv4(iface_ip) {
                let _ = sock.join_multicast_v4(&LOCALSEND_MULTICAST_ADDR, &iface_ip);
            }
        }
        Some(sock)
    }

    pub fn create_multicast_sender_for_iface(local_ip: Ipv4Addr) -> Option<UdpSocket> {
        let sock = UdpSocket::bind(SocketAddrV4::new(local_ip, 0)).ok()?;
        let _ = sock.set_read_timeout(Some(Duration::from_millis(80)));
        let _ = sock.set_multicast_ttl_v4(4);
        Some(sock)
    }
}

fn fallback_wifi_lan_ips() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    for ip_str in crate::wifi::local_ipv4_addresses() {
        if let Ok(ip) = ip_str.trim().parse::<Ipv4Addr>() {
            let o = ip.octets();
            if is_private_lan_ipv4(ip) && !(o[0] == 169 && o[1] == 254) && !out.contains(&ip) {
                out.push(ip);
            }
        }
    }
    out
}

pub fn enumerate_windows_lan_ipv4_interfaces() -> Vec<Ipv4Addr> {
    lan_net_ffi::enumerate_lan_ipv4_interfaces()
}

pub(crate) fn enumerate_windows_lan_ipv4_with_prefix() -> Vec<(Ipv4Addr, u8)> {
    lan_net_ffi::enumerate_lan_ipv4_with_prefix()
}

/// Builds bounded `/24` LAN subnet sweep targets (`1..=254`) from physical RFC 1918 interfaces,
/// skipping `.0`, `.255`, self-IP, APIPA `169.254.x.x`, public IPs, and already probed hosts.
pub fn build_lan_subnet_sweep_targets(
    local_ifaces: &[(Ipv4Addr, u8)],
    already_probed: &BTreeSet<Ipv4Addr>,
) -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    let mut seen_subnets: BTreeSet<[u8; 3]> = BTreeSet::new();
    let mut used_ifaces = 0usize;

    for &(local_ip, _prefix_len) in local_ifaces {
        if used_ifaces >= LOCALSEND_MAX_SUBNET_IFACES {
            break;
        }
        let o = local_ip.octets();
        if local_ip.is_loopback()
            || local_ip.is_unspecified()
            || (o[0] == 169 && o[1] == 254)
            || !is_private_lan_ipv4(local_ip)
        {
            continue;
        }
        let prefix24 = [o[0], o[1], o[2]];
        if !seen_subnets.insert(prefix24) {
            continue;
        }
        used_ifaces += 1;
        for host in 1u8..=254u8 {
            let cand = Ipv4Addr::new(o[0], o[1], o[2], host);
            if cand == local_ip || already_probed.contains(&cand) {
                continue;
            }
            out.push(cand);
        }
    }
    out
}

fn push_unique_lan_candidate(out: &mut Vec<Ipv4Addr>, ip: Ipv4Addr) {
    if out.len() >= LOCALSEND_MAX_PROBE_CANDIDATES {
        return;
    }
    if is_allowed_localsend_target_ipv4(ip) && !out.contains(&ip) {
        out.push(ip);
    }
}

/// Builds a prioritized deduplicated list (max 6) of private LAN IPv4 probe candidates
/// combining active UI/mirror hints, selected metadata IP, `wifi_state.json` devices, and records.
pub fn collect_candidate_lan_ips(
    active_hints: &[Ipv4Addr],
    selected_meta_ip: Option<Ipv4Addr>,
    wifi_state_json: &Value,
    record_ips: &[Ipv4Addr],
) -> Vec<Ipv4Addr> {
    let mut out: Vec<Ipv4Addr> = Vec::with_capacity(LOCALSEND_MAX_PROBE_CANDIDATES);

    for &ip in active_hints {
        push_unique_lan_candidate(&mut out, ip);
    }
    if let Some(ip) = selected_meta_ip {
        push_unique_lan_candidate(&mut out, ip);
    }
    if let Some(devices) = wifi_state_json.get("devices").and_then(|v| v.as_object()) {
        for (_udid, entry) in devices {
            if out.len() >= LOCALSEND_MAX_PROBE_CANDIDATES {
                break;
            }
            for key in ["lastIp", "last_ip"] {
                if let Some(raw_ip) = entry.get(key).and_then(|v| v.as_str()) {
                    if let Ok(parsed) = raw_ip.trim().parse::<Ipv4Addr>() {
                        push_unique_lan_candidate(&mut out, parsed);
                    }
                }
            }
        }
    }
    for &ip in record_ips {
        push_unique_lan_candidate(&mut out, ip);
    }
    out
}

fn diag_error_priority(err: &LocalSendDiagError) -> u8 {
    match err {
        LocalSendDiagError::Cancelled => 7,
        LocalSendDiagError::HttpRejected { .. } => 6,
        LocalSendDiagError::DualSchemeFailed { .. } => 5,
        LocalSendDiagError::Transport { err, .. } => match err {
            LocalSendTransportError::Cancelled => 7,
            LocalSendTransportError::TlsHandshakeFailed { .. }
            | LocalSendTransportError::TlsAlert(_) => 4,
            LocalSendTransportError::InvalidHttpResponse { .. }
            | LocalSendTransportError::ResponseTooLarge
            | LocalSendTransportError::IoError(_) => 3,
            LocalSendTransportError::ConnectionRefused => 2,
            LocalSendTransportError::Timeout | LocalSendTransportError::HostUnreachable => 1,
        },
        LocalSendDiagError::WinHttp { code, .. } => match classify_winhttp_error(*code) {
            LocalSendHttpErrorKind::TlsFallbackCandidate => 4,
            LocalSendHttpErrorKind::PortClosed12029 => 2,
            LocalSendHttpErrorKind::Timeout12002 => 1,
            LocalSendHttpErrorKind::HostUnreachable12007 => 1,
            LocalSendHttpErrorKind::Cancelled => 7,
            LocalSendHttpErrorKind::Other(_) => 2,
        },
        LocalSendDiagError::NoPeerFoundOnLan { .. } | LocalSendDiagError::NotPrivateLan => 0,
    }
}

fn pick_more_informative_diag_error(
    prev: Option<LocalSendDiagError>,
    next: LocalSendDiagError,
) -> LocalSendDiagError {
    match prev {
        Some(old) if diag_error_priority(&old) > diag_error_priority(&next) => old,
        _ => next,
    }
}

pub fn should_fallback_to_plain_http(err: &LocalSendTransportError) -> bool {
    matches!(
        err,
        LocalSendTransportError::TlsHandshakeFailed { .. }
            | LocalSendTransportError::TlsAlert(_)
            | LocalSendTransportError::InvalidHttpResponse { .. }
            | LocalSendTransportError::IoError(_)
    )
}

pub(crate) fn probe_single_scheme(
    ip: Ipv4Addr,
    port: u16,
    scheme: LocalSendProtocol,
    own_fingerprint: &str,
    cancel_flag: &AtomicBool,
    abort_slot: &ActiveRequestAbortSlot,
) -> Result<LocalSendPeer, LocalSendDiagError> {
    if !is_allowed_localsend_target_ipv4(ip) {
        return Err(LocalSendDiagError::NotPrivateLan);
    }
    let reg_body = serde_json::to_vec(&build_sender_info_json(own_fingerprint, scheme, None))
        .map_err(|_| LocalSendDiagError::NotPrivateLan)?;

    let reg_res = native_transport::json_request(
        ip,
        port,
        scheme,
        "POST",
        "/api/localsend/v2/register",
        Some(&reg_body),
        LOCALSEND_CONNECT_PROBE_TIMEOUT_MS,
        LOCALSEND_INFO_TIMEOUT_MS,
        cancel_flag,
        abort_slot,
    );

    let parse_peer = |body: &[u8]| -> LocalSendPeer {
        if let Ok(val) = serde_json::from_slice(body) {
            if let Some(peer) = parse_peer_from_json_value(&val, ip, own_fingerprint, scheme) {
                return peer;
            }
        }
        LocalSendPeer {
            alias: "iPhone".to_string(),
            ip,
            port,
            protocol: scheme,
            device_model: "iPhone".to_string(),
            device_type: "mobile".to_string(),
            fingerprint: String::new(),
        }
    };

    match reg_res {
        Ok((200, body)) => Ok(parse_peer(&body)),
        Ok((404, _)) | Ok((405, _)) => {
            let info_res = native_transport::json_request(
                ip,
                port,
                scheme,
                "GET",
                "/api/localsend/v2/info",
                None,
                LOCALSEND_CONNECT_PROBE_TIMEOUT_MS,
                LOCALSEND_INFO_TIMEOUT_MS,
                cancel_flag,
                abort_slot,
            );
            match info_res {
                Ok((200, body)) => Ok(parse_peer(&body)),
                Ok((status, _)) => Err(LocalSendDiagError::HttpRejected {
                    status,
                    endpoint: "/info",
                }),
                Err(LocalSendTransportError::Cancelled) => Err(LocalSendDiagError::Cancelled),
                Err(t_err) => Err(LocalSendDiagError::Transport {
                    scheme: scheme.as_str(),
                    stage: "/info",
                    err: t_err,
                }),
            }
        }
        Ok((status, _)) => Err(LocalSendDiagError::HttpRejected {
            status,
            endpoint: "/register",
        }),
        Err(LocalSendTransportError::Cancelled) => Err(LocalSendDiagError::Cancelled),
        Err(t_err) => Err(LocalSendDiagError::Transport {
            scheme: scheme.as_str(),
            stage: "/register",
            err: t_err,
        }),
    }
}

/// Probes `POST /api/localsend/v2/register` (falling back to `GET /info` only on HTTP 404/405)
/// over Pure-Rust TLS 1.3 (+ Direct Schannel SSPI TLS 1.2 fallback) first, then falls back 1x to
/// sticky plain HTTP only on TLS/non-TLS mismatch, preserving both errors on dual failure.
pub fn probe_localsend_peer_with_diag(
    ip: Ipv4Addr,
    port: u16,
    own_fingerprint: &str,
    cancel_flag: &AtomicBool,
    abort_slot: &ActiveRequestAbortSlot,
) -> Result<LocalSendPeer, LocalSendDiagError> {
    if !is_allowed_localsend_target_ipv4(ip) {
        return Err(LocalSendDiagError::NotPrivateLan);
    }
    match probe_single_scheme(
        ip,
        port,
        LocalSendProtocol::Https,
        own_fingerprint,
        cancel_flag,
        abort_slot,
    ) {
        Ok(peer) => Ok(peer),
        Err(LocalSendDiagError::Transport {
            stage: https_stage,
            err: https_err,
            ..
        }) if should_fallback_to_plain_http(&https_err) => {
            match probe_single_scheme(
                ip,
                port,
                LocalSendProtocol::Http,
                own_fingerprint,
                cancel_flag,
                abort_slot,
            ) {
                Ok(mut peer) => {
                    peer.protocol = LocalSendProtocol::Http;
                    Ok(peer)
                }
                Err(LocalSendDiagError::Cancelled) => Err(LocalSendDiagError::Cancelled),
                Err(LocalSendDiagError::Transport {
                    stage: http_stage,
                    err: http_err,
                    ..
                }) => Err(LocalSendDiagError::DualSchemeFailed {
                    stage: http_stage,
                    https_err: Box::new(https_err),
                    http_err: Box::new(http_err),
                }),
                Err(LocalSendDiagError::HttpRejected { status, endpoint }) => {
                    Err(LocalSendDiagError::HttpRejected { status, endpoint })
                }
                Err(other) => {
                    let _ = https_stage;
                    Err(other)
                }
            }
        }
        Err(err) => Err(err),
    }
}

/// Backwards-compatible wrapper around `probe_localsend_peer_with_diag`.
pub fn probe_localsend_info(
    ip: Ipv4Addr,
    port: u16,
    own_fingerprint: &str,
    cancel_flag: &AtomicBool,
    abort_slot: &ActiveRequestAbortSlot,
) -> Result<LocalSendPeer, String> {
    probe_localsend_peer_with_diag(ip, port, own_fingerprint, cancel_flag, abort_slot)
        .map_err(|e| format_localsend_diag_error(&e, false))
}

fn probe_candidates_parallel(
    candidates: &[Ipv4Addr],
    own_fingerprint: &str,
    cancel_flag: &AtomicBool,
) -> (Vec<LocalSendPeer>, Option<LocalSendDiagError>, BTreeSet<Ipv4Addr>) {
    let mut probed_ips: BTreeSet<Ipv4Addr> = BTreeSet::new();
    for &ip in candidates {
        probed_ips.insert(ip);
    }
    if candidates.is_empty() || cancel_flag.load(Ordering::Acquire) {
        return (
            Vec::new(),
            if cancel_flag.load(Ordering::Acquire) {
                Some(LocalSendDiagError::Cancelled)
            } else {
                None
            },
            probed_ips,
        );
    }

    let results: Mutex<Vec<(usize, Result<LocalSendPeer, LocalSendDiagError>)>> =
        Mutex::new(Vec::with_capacity(candidates.len()));
    std::thread::scope(|scope| {
        for (idx, &ip) in candidates.iter().enumerate() {
            let results_ref = &results;
            scope.spawn(move || {
                let local_slot = ActiveRequestAbortSlot::new();
                let res = probe_localsend_peer_with_diag(
                    ip,
                    LOCALSEND_DEFAULT_PORT,
                    own_fingerprint,
                    cancel_flag,
                    &local_slot,
                );
                if let Ok(mut guard) = results_ref.lock() {
                    guard.push((idx, res));
                }
            });
        }
    });

    let mut ordered = match results.into_inner() {
        Ok(v) => v,
        Err(poisoned) => poisoned.into_inner(),
    };
    ordered.sort_by_key(|(idx, _)| *idx);

    let mut peers = Vec::new();
    let mut best_err: Option<LocalSendDiagError> = None;
    for (_, res) in ordered {
        match res {
            Ok(peer) => peers.push(peer),
            Err(LocalSendDiagError::Cancelled) => {
                return (peers, Some(LocalSendDiagError::Cancelled), probed_ips);
            }
            Err(e) => {
                best_err = Some(pick_more_informative_diag_error(best_err, e));
            }
        }
    }
    (peers, best_err, probed_ips)
}

fn discover_localsend_peers_multicast_internal(
    own_fingerprint: &str,
    timeout_ms: u64,
    extra_candidate_ips: &[Ipv4Addr],
    already_probed: &BTreeSet<Ipv4Addr>,
    cancel_flag: &AtomicBool,
) -> (Vec<LocalSendPeer>, Option<LocalSendDiagError>, BTreeSet<Ipv4Addr>) {
    let mut newly_probed: BTreeSet<Ipv4Addr> = BTreeSet::new();
    if crate::connection::is_loopback_only_test_mode() || cancel_flag.load(Ordering::Acquire) {
        return (Vec::new(), None, newly_probed);
    }

    let announce_bytes = serde_json::to_vec(&build_sender_info_json(
        own_fingerprint,
        LocalSendProtocol::Https,
        Some(true),
    ))
    .unwrap_or_default();

    let ifaces = enumerate_windows_lan_ipv4_interfaces();
    let mcast_listener = lan_net_ffi::bind_localsend_multicast_listener(&ifaces);
    let mut sender_sockets: Vec<UdpSocket> = Vec::new();
    for &local_v4 in &ifaces {
        if let Some(sock) = lan_net_ffi::create_multicast_sender_for_iface(local_v4) {
            sender_sockets.push(sock);
        }
    }

    let target = SocketAddr::V4(SocketAddrV4::new(
        LOCALSEND_MULTICAST_ADDR,
        LOCALSEND_DEFAULT_PORT,
    ));
    for sock in &sender_sockets {
        let _ = sock.send_to(&announce_bytes, target);
    }

    let mut discovered_ips: BTreeSet<Ipv4Addr> = BTreeSet::new();
    let mut direct_peers: Vec<LocalSendPeer> = Vec::new();

    let started = Instant::now();
    let deadline = started + Duration::from_millis(timeout_ms.clamp(250, 3_000));
    let mut second_burst_sent = false;
    let mut recv_buf = [0u8; 4096];

    while Instant::now() < deadline && !cancel_flag.load(Ordering::Acquire) {
        if !second_burst_sent && started.elapsed() >= Duration::from_millis(300) {
            second_burst_sent = true;
            for sock in &sender_sockets {
                let _ = sock.send_to(&announce_bytes, target);
            }
        }
        let mut got_any = false;
        if let Some(ref listener) = mcast_listener {
            if let Ok((n, SocketAddr::V4(src))) = listener.recv_from(&mut recv_buf) {
                got_any = true;
                let src_ip = *src.ip();
                if is_private_lan_ipv4(src_ip) {
                    if let Some(peer) =
                        parse_multicast_announce_peer(&recv_buf[..n], src_ip, own_fingerprint)
                    {
                        discovered_ips.insert(src_ip);
                        direct_peers.push(peer);
                    }
                }
            }
        }
        for sock in &sender_sockets {
            if let Ok((n, SocketAddr::V4(src))) = sock.recv_from(&mut recv_buf) {
                got_any = true;
                let src_ip = *src.ip();
                if is_private_lan_ipv4(src_ip) {
                    if let Some(peer) =
                        parse_multicast_announce_peer(&recv_buf[..n], src_ip, own_fingerprint)
                    {
                        discovered_ips.insert(src_ip);
                        direct_peers.push(peer);
                    }
                }
            }
        }
        if !got_any {
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    for &ip in extra_candidate_ips {
        if is_private_lan_ipv4(ip) {
            discovered_ips.insert(ip);
        }
    }

    let to_probe: Vec<Ipv4Addr> = discovered_ips
        .into_iter()
        .filter(|ip| !already_probed.contains(ip))
        .collect();
    for &ip in &to_probe {
        newly_probed.insert(ip);
    }
    let (verified, last_err, _) = probe_candidates_parallel(&to_probe, own_fingerprint, cancel_flag);
    if verified.is_empty() {
        let suppress_unverified_udp = matches!(
            last_err,
            Some(
                LocalSendDiagError::DualSchemeFailed { .. }
                    | LocalSendDiagError::HttpRejected { .. }
                    | LocalSendDiagError::Transport {
                        err: LocalSendTransportError::TlsAlert(_)
                            | LocalSendTransportError::TlsHandshakeFailed { .. },
                        ..
                    }
            )
        );
        if suppress_unverified_udp {
            (Vec::new(), last_err, newly_probed)
        } else {
            (direct_peers, last_err, newly_probed)
        }
    } else {
        (verified, last_err, newly_probed)
    }
}

/// Tier 3 fast parallel `/24` LAN subnet sweep (`<= 3.5 s` budget, `36` workers, `250 ms` TCP
/// connect pre-filter, followed by HTTP/HTTPS `POST /register` only on hosts with port 53317 open).
/// Strictly disabled during `IPHONE_LINK_TEST_LOOPBACK_ONLY=1` so offline tests never hit the LAN.
fn sweep_lan_subnet_peers(
    own_fingerprint: &str,
    already_probed: &BTreeSet<Ipv4Addr>,
    cancel_flag: &AtomicBool,
) -> (Vec<LocalSendPeer>, Option<LocalSendDiagError>, BTreeSet<Ipv4Addr>) {
    let mut swept_ips: BTreeSet<Ipv4Addr> = BTreeSet::new();
    if crate::connection::is_loopback_only_test_mode() || cancel_flag.load(Ordering::Acquire) {
        return (Vec::new(), None, swept_ips);
    }

    let ifaces = enumerate_windows_lan_ipv4_with_prefix();
    let targets = build_lan_subnet_sweep_targets(&ifaces, already_probed);
    if targets.is_empty() {
        return (Vec::new(), None, swept_ips);
    }

    let deadline = Instant::now() + Duration::from_millis(LOCALSEND_SUBNET_BUDGET_MS);
    let next_idx = AtomicUsize::new(0);
    let open_hosts: Mutex<Vec<Ipv4Addr>> = Mutex::new(Vec::new());
    let checked_count = AtomicUsize::new(0);
    let worker_count = LOCALSEND_SUBNET_WORKERS.min(targets.len()).max(1);
    let connect_timeout = Duration::from_millis(u64::from(LOCALSEND_SUBNET_TCP_TIMEOUT_MS));

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let targets_ref = &targets;
            let idx_ref = &next_idx;
            let open_ref = &open_hosts;
            let checked_ref = &checked_count;
            scope.spawn(move || loop {
                if cancel_flag.load(Ordering::Acquire) || Instant::now() >= deadline {
                    break;
                }
                let idx = idx_ref.fetch_add(1, Ordering::Relaxed);
                let Some(&ip) = targets_ref.get(idx) else {
                    break;
                };
                checked_ref.fetch_add(1, Ordering::Relaxed);
                let addr = SocketAddr::V4(SocketAddrV4::new(ip, LOCALSEND_DEFAULT_PORT));
                if let Ok(sock) = TcpStream::connect_timeout(&addr, connect_timeout) {
                    drop(sock);
                    if let Ok(mut guard) = open_ref.lock() {
                        guard.push(ip);
                    }
                }
            });
        }
    });

    if cancel_flag.load(Ordering::Acquire) {
        return (Vec::new(), Some(LocalSendDiagError::Cancelled), swept_ips);
    }

    let open_ips = match open_hosts.into_inner() {
        Ok(v) => v,
        Err(poisoned) => poisoned.into_inner(),
    };
    let checked = checked_count.load(Ordering::Relaxed).min(targets.len());
    for &ip in targets.iter().take(checked) {
        swept_ips.insert(ip);
    }

    crate::diag_log::record(
        "localsend",
        &format!(
            "subnet sweep checked={} open_53317={}",
            checked,
            open_ips.len()
        ),
    );
    if open_ips.is_empty() {
        return (Vec::new(), None, swept_ips);
    }

    let (peers, err, _) = probe_candidates_parallel(&open_ips, own_fingerprint, cancel_flag);
    (peers, err, swept_ips)
}

/// Discovers active LocalSend peers via multi-adapter UDP multicast `224.0.0.167:53317` plus cached LAN IPs.
/// Disabled in loopback-only test mode to prevent firewall dialogs.
pub fn discover_localsend_peers_multicast(
    own_fingerprint: &str,
    timeout_ms: u64,
    cancel_flag: &AtomicBool,
    abort_slot: &ActiveRequestAbortSlot,
) -> Vec<LocalSendPeer> {
    let _ = abort_slot;
    let wifi_state = crate::wifi::load_wifi_state_value();
    let record_ips: Vec<Ipv4Addr> = crate::wifi::all_records()
        .into_iter()
        .filter_map(|rec| {
            crate::wifi::read_device_metadata_from_wifi_state(&rec.udid)
                .last_ip
                .and_then(|s| s.trim().parse::<Ipv4Addr>().ok())
        })
        .collect();
    let cands = collect_candidate_lan_ips(&[], None, &wifi_state, &record_ips);
    let already_probed = BTreeSet::new();
    let (peers, _, _) = discover_localsend_peers_multicast_internal(
        own_fingerprint,
        timeout_ms,
        &cands,
        &already_probed,
        cancel_flag,
    );
    peers
}

fn gather_all_lan_candidates(
    selected_udid: Option<&str>,
    active_hints: &[Ipv4Addr],
) -> (Option<Ipv4Addr>, Vec<Ipv4Addr>) {
    let preferred_ip = selected_udid
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|udid| {
            crate::wifi::read_device_metadata_from_wifi_state(udid)
                .last_ip
                .and_then(|ip_s| ip_s.trim().parse::<Ipv4Addr>().ok())
                .filter(|&ip| is_allowed_localsend_target_ipv4(ip))
        });
    let wifi_state = crate::wifi::load_wifi_state_value();
    let record_ips: Vec<Ipv4Addr> = crate::wifi::all_records()
        .into_iter()
        .filter_map(|rec| {
            crate::wifi::read_device_metadata_from_wifi_state(&rec.udid)
                .last_ip
                .and_then(|ip_s| ip_s.trim().parse::<Ipv4Addr>().ok())
        })
        .collect();
    let candidates = collect_candidate_lan_ips(active_hints, preferred_ip, &wifi_state, &record_ips);
    (preferred_ip, candidates)
}

fn select_auto_resolve_peers(
    ranked: Vec<LocalSendPeer>,
    preferred_model: Option<&str>,
    preferred_ip: Option<Ipv4Addr>,
) -> Vec<LocalSendPeer> {
    if let Some(pref_ip) = preferred_ip {
        if let Some(exact) = ranked.iter().find(|p| p.ip == pref_ip) {
            return vec![exact.clone()];
        }
    }
    let mobile_peers: Vec<LocalSendPeer> = ranked
        .iter()
        .filter(|p| is_mobile_peer(p))
        .cloned()
        .collect();
    if mobile_peers.len() == 1 {
        return mobile_peers;
    }
    if mobile_peers.len() >= 2 {
        let model_matches: Vec<LocalSendPeer> = mobile_peers
            .iter()
            .filter(|p| peer_match_specificity(p, preferred_model) == 0)
            .cloned()
            .collect();
        if model_matches.len() == 1 {
            return model_matches;
        }
        return mobile_peers;
    }
    if ranked.len() == 1 {
        vec![ranked[0].clone()]
    } else {
        ranked
    }
}

fn run_tier2_multicast_and_tier3_subnet(
    own_fingerprint: &str,
    candidates: &[Ipv4Addr],
    already_probed: &BTreeSet<Ipv4Addr>,
    cancel_flag: &AtomicBool,
) -> (Vec<LocalSendPeer>, Option<LocalSendDiagError>, BTreeSet<Ipv4Addr>) {
    let (mcast_res, subnet_res) = std::thread::scope(|scope| {
        let h_mcast = scope.spawn(|| {
            discover_localsend_peers_multicast_internal(
                own_fingerprint,
                LOCALSEND_MULTICAST_DISCOVER_MS,
                candidates,
                already_probed,
                cancel_flag,
            )
        });
        let h_subnet = scope.spawn(|| {
            sweep_lan_subnet_peers(own_fingerprint, already_probed, cancel_flag)
        });
        let mr = h_mcast.join().unwrap_or_default();
        let sr = h_subnet.join().unwrap_or_default();
        (mr, sr)
    });

    let mut combined = mcast_res.0;
    combined.extend(subnet_res.0);

    let mut probed = already_probed.clone();
    probed.extend(mcast_res.2);
    probed.extend(subnet_res.2);

    let mut best_err: Option<LocalSendDiagError> = None;
    for err_opt in [mcast_res.1, subnet_res.1] {
        if let Some(err) = err_opt {
            if matches!(err, LocalSendDiagError::Cancelled) {
                return (combined, Some(LocalSendDiagError::Cancelled), probed);
            }
            best_err = Some(pick_more_informative_diag_error(best_err, err));
        }
    }
    (combined, best_err, probed)
}

/// Resolves target LocalSend peer(s) via 3-tier pipeline:
/// Tier 1 (parallel active mirror/cache probe) -> concurrent Tier 2 (multicast) + Tier 3 (/24 sweep).
pub fn resolve_target_peers_with_hints(
    selected_udid: Option<&str>,
    preferred_model: Option<&str>,
    active_hints: &[Ipv4Addr],
    own_fingerprint: &str,
    cancel_flag: &AtomicBool,
    abort_slot: &ActiveRequestAbortSlot,
) -> Result<Vec<LocalSendPeer>, LocalSendDiagError> {
    let _ = abort_slot;
    let (preferred_ip, candidates) = gather_all_lan_candidates(selected_udid, active_hints);

    crate::diag_log::record("localsend", "tier1 probing LAN candidates on port 53317");
    let (tier1_peers, mut best_err, probed_tier1) =
        probe_candidates_parallel(&candidates, own_fingerprint, cancel_flag);
    if matches!(best_err, Some(LocalSendDiagError::Cancelled))
        || cancel_flag.load(Ordering::Acquire)
    {
        return Err(LocalSendDiagError::Cancelled);
    }

    if !tier1_peers.is_empty() {
        let ranked = rank_discovered_peers(tier1_peers, preferred_model, preferred_ip);
        return Ok(select_auto_resolve_peers(
            ranked,
            preferred_model,
            preferred_ip,
        ));
    }

    crate::diag_log::record(
        "localsend",
        "tier2+tier3 running concurrent multicast and /24 subnet sweep",
    );
    let (tier23_peers, t23_err, all_probed) =
        run_tier2_multicast_and_tier3_subnet(own_fingerprint, &candidates, &probed_tier1, cancel_flag);
    if let Some(e) = t23_err {
        if matches!(e, LocalSendDiagError::Cancelled) {
            return Err(LocalSendDiagError::Cancelled);
        }
        best_err = Some(pick_more_informative_diag_error(best_err, e));
    }

    let ranked = rank_discovered_peers(tier23_peers, preferred_model, preferred_ip);
    if ranked.is_empty() {
        return Err(LocalSendDiagError::NoPeerFoundOnLan {
            probed_count: all_probed.len(),
            last_error: best_err.map(Box::new),
        });
    }
    Ok(select_auto_resolve_peers(
        ranked,
        preferred_model,
        preferred_ip,
    ))
}

/// Scans all 3 tiers (cache + multicast + parallel `/24` LAN subnet sweep) so manual Rescan
/// discovers every active iPhone and desktop LocalSend receiver on the LAN.
pub fn scan_localsend_peers(
    selected_udid: Option<&str>,
    preferred_model: Option<&str>,
    active_hints: &[Ipv4Addr],
    own_fingerprint: &str,
    cancel_flag: &AtomicBool,
    abort_slot: &ActiveRequestAbortSlot,
) -> Result<Vec<LocalSendPeer>, LocalSendDiagError> {
    let _ = abort_slot;
    let (preferred_ip, candidates) = gather_all_lan_candidates(selected_udid, active_hints);

    let (tier1_peers, mut best_err, probed_tier1) =
        probe_candidates_parallel(&candidates, own_fingerprint, cancel_flag);
    if matches!(best_err, Some(LocalSendDiagError::Cancelled))
        || cancel_flag.load(Ordering::Acquire)
    {
        return Err(LocalSendDiagError::Cancelled);
    }

    let (tier23_peers, t23_err, all_probed) =
        run_tier2_multicast_and_tier3_subnet(own_fingerprint, &candidates, &probed_tier1, cancel_flag);
    if let Some(e) = t23_err {
        if matches!(e, LocalSendDiagError::Cancelled) {
            return Err(LocalSendDiagError::Cancelled);
        }
        best_err = Some(pick_more_informative_diag_error(best_err, e));
    }

    let mut found = tier1_peers;
    found.extend(tier23_peers);
    let ranked = rank_discovered_peers(found, preferred_model, preferred_ip);
    if ranked.is_empty() {
        return Err(LocalSendDiagError::NoPeerFoundOnLan {
            probed_count: all_probed.len(),
            last_error: best_err.map(Box::new),
        });
    }
    Ok(ranked)
}

/// Backwards-compatible peer resolver wrapper returning formatted diagnostic text on failure.
pub fn resolve_target_peers(
    selected_udid: Option<&str>,
    preferred_model: Option<&str>,
    own_fingerprint: &str,
    cancel_flag: &AtomicBool,
    abort_slot: &ActiveRequestAbortSlot,
) -> Result<Vec<LocalSendPeer>, String> {
    resolve_target_peers_with_hints(
        selected_udid,
        preferred_model,
        &[],
        own_fingerprint,
        cancel_flag,
        abort_slot,
    )
    .map_err(|e| format_localsend_diag_error(&e, false))
}

/// Sends a best-effort `POST /api/localsend/v2/cancel?sessionId=...` to dismiss iPhone's dialog.
pub fn send_cancel_best_effort(peer: &LocalSendPeer, session_id: &str) {
    if session_id.trim().is_empty() || !is_allowed_localsend_target_ipv4(peer.ip) {
        return;
    }
    let path = format!(
        "/api/localsend/v2/cancel?sessionId={}",
        encode_query_component(session_id)
    );
    let no_cancel = AtomicBool::new(false);
    let local_slot = ActiveRequestAbortSlot::new();
    let _ = native_transport::json_request(
        peer.ip,
        peer.port,
        peer.protocol,
        "POST",
        &path,
        None,
        LOCALSEND_CANCEL_TIMEOUT_MS,
        LOCALSEND_CANCEL_TIMEOUT_MS,
        &no_cancel,
        &local_slot,
    );
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalSendDirectTransferOutcome {
    Completed,
    ProtocolOrSessionError(String),
    NetworkUnreachable {
        err: LocalSendTransportError,
        message: String,
    },
}

/// Returns `true` ONLY when a direct transfer failure to a known peer indicates TCP/route reachability
/// loss (port refused, timeout, or unreachable LAN route) that warrants re-running 3-tier LAN scan.
pub fn should_fallback_to_lan_discovery(err: &LocalSendTransportError) -> bool {
    matches!(
        err,
        LocalSendTransportError::ConnectionRefused
            | LocalSendTransportError::Timeout
            | LocalSendTransportError::HostUnreachable
    )
}

/// Executes `prepare-upload` -> chunked 64 KiB `/upload` loop and classifies outcome so callers can
/// avoid redundant 253-IP LAN sweeps on protocol/session errors (`401`/`403`/`409`/`TLS Alert`).
pub fn execute_localsend_transfer_to_peer_classified<F>(
    peer: &LocalSendPeer,
    files: &[LocalSendUploadFile],
    pin: Option<&str>,
    own_fingerprint: &str,
    cancel_flag: &AtomicBool,
    abort_slot: &ActiveRequestAbortSlot,
    emit_network_unreachable: bool,
    mut emit: F,
) -> LocalSendDirectTransferOutcome
where
    F: FnMut(LocalSendProgressEvent),
{
    if files.is_empty() {
        let msg = "Tidak ada file valid yang dapat dikirim".to_string();
        emit(LocalSendProgressEvent::Error {
            message: msg.clone(),
        });
        return LocalSendDirectTransferOutcome::ProtocolOrSessionError(msg);
    }
    if !is_allowed_localsend_target_ipv4(peer.ip) {
        let msg = "Target IPv4 tidak berada di LAN privat yang diizinkan".to_string();
        emit(LocalSendProgressEvent::Error {
            message: msg.clone(),
        });
        return LocalSendDirectTransferOutcome::ProtocolOrSessionError(msg);
    }

    let total_all_bytes: u64 = files.iter().map(|f| f.size).sum();
    emit(LocalSendProgressEvent::WaitingAccept {
        peer_alias: peer.alias.clone(),
        file_count: files.len(),
        total_bytes: total_all_bytes,
    });
    crate::diag_log::record(
        "localsend",
        &format!("prepare-upload files={} bytes={}", files.len(), total_all_bytes),
    );

    let req_body = match build_prepare_upload_json(own_fingerprint, peer.protocol, files) {
        Ok(b) => b,
        Err(msg) => {
            emit(LocalSendProgressEvent::Error {
                message: msg.clone(),
            });
            return LocalSendDirectTransferOutcome::ProtocolOrSessionError(msg);
        }
    };
    let prepare_path = match pin.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => format!(
            "/api/localsend/v2/prepare-upload?pin={}",
            encode_query_component(p)
        ),
        None => "/api/localsend/v2/prepare-upload".to_string(),
    };

    let (prep_status, prep_body) = match native_transport::json_request(
        peer.ip,
        peer.port,
        peer.protocol,
        "POST",
        &prepare_path,
        Some(req_body.as_bytes()),
        3_000,
        LOCALSEND_PREPARE_TIMEOUT_MS,
        cancel_flag,
        abort_slot,
    ) {
        Ok(res) => res,
        Err(t_err) => {
            if cancel_flag.load(Ordering::Acquire)
                || matches!(t_err, LocalSendTransportError::Cancelled)
            {
                let msg = "Pengiriman dibatalkan".to_string();
                emit(LocalSendProgressEvent::Cancelled {
                    message: msg.clone(),
                });
                return LocalSendDirectTransferOutcome::ProtocolOrSessionError(msg);
            }
            let msg = format_localsend_diag_error(
                &LocalSendDiagError::Transport {
                    scheme: peer.protocol.as_str(),
                    stage: "/prepare-upload",
                    err: t_err.clone(),
                },
                false,
            );
            crate::diag_log::record("localsend", "prepare-upload transport error");
            if should_fallback_to_lan_discovery(&t_err) {
                if emit_network_unreachable {
                    emit(LocalSendProgressEvent::Error {
                        message: msg.clone(),
                    });
                }
                return LocalSendDirectTransferOutcome::NetworkUnreachable {
                    err: t_err,
                    message: msg,
                };
            }
            emit(LocalSendProgressEvent::Error {
                message: msg.clone(),
            });
            return LocalSendDirectTransferOutcome::ProtocolOrSessionError(msg);
        }
    };

    let parsed = match parse_prepare_upload_response(prep_status, &prep_body) {
        Ok(p) => p,
        Err(msg) => {
            emit(LocalSendProgressEvent::Error {
                message: msg.clone(),
            });
            return LocalSendDirectTransferOutcome::ProtocolOrSessionError(msg);
        }
    };
    let (session_id, file_tokens) = match parsed {
        LocalSendPrepareResult::Ok {
            session_id,
            file_tokens,
        } => (session_id, file_tokens),
        LocalSendPrepareResult::QuickFinished204 => {
            crate::diag_log::record("localsend", "prepare-upload HTTP 204 quick finish");
            emit(LocalSendProgressEvent::Done {
                peer_alias: peer.alias.clone(),
                files_sent: files.len(),
                total_bytes: total_all_bytes,
            });
            return LocalSendDirectTransferOutcome::Completed;
        }
        LocalSendPrepareResult::PinRequired401 => {
            let msg = map_http_status_to_user_message(401, false);
            emit(LocalSendProgressEvent::PinRequired {
                peer: peer.clone(),
                message: msg.clone(),
            });
            return LocalSendDirectTransferOutcome::ProtocolOrSessionError(msg);
        }
        LocalSendPrepareResult::Rejected403 => {
            let msg = map_http_status_to_user_message(403, false);
            emit(LocalSendProgressEvent::Error {
                message: msg.clone(),
            });
            return LocalSendDirectTransferOutcome::ProtocolOrSessionError(msg);
        }
        LocalSendPrepareResult::Busy409 => {
            let msg = map_http_status_to_user_message(409, false);
            emit(LocalSendProgressEvent::Error {
                message: msg.clone(),
            });
            return LocalSendDirectTransferOutcome::ProtocolOrSessionError(msg);
        }
        LocalSendPrepareResult::RateLimited429 => {
            let msg = map_http_status_to_user_message(429, false);
            emit(LocalSendProgressEvent::Error {
                message: msg.clone(),
            });
            return LocalSendDirectTransferOutcome::ProtocolOrSessionError(msg);
        }
        LocalSendPrepareResult::ServerError(code, _) => {
            let msg = map_http_status_to_user_message(code, false);
            emit(LocalSendProgressEvent::Error {
                message: msg.clone(),
            });
            return LocalSendDirectTransferOutcome::ProtocolOrSessionError(msg);
        }
    };

    let accepted_files: Vec<(&LocalSendUploadFile, &String)> = files
        .iter()
        .filter_map(|f| file_tokens.get(&f.id).map(|tok| (f, tok)))
        .collect();
    if accepted_files.is_empty() {
        let msg = "Tidak ada file yang dipilih oleh penerima di iPhone".to_string();
        emit(LocalSendProgressEvent::Error {
            message: msg.clone(),
        });
        return LocalSendDirectTransferOutcome::ProtocolOrSessionError(msg);
    }

    let total_accepted_bytes: u64 = accepted_files.iter().map(|(f, _)| f.size).sum();
    let accepted_count = accepted_files.len();
    let mut total_sent: u64 = 0;
    let mut speed_tracker = LocalSendSpeedTracker::new();
    let mut last_emit_at: Instant;

    for (idx, (f, token)) in accepted_files.iter().enumerate() {
        if cancel_flag.load(Ordering::Acquire) {
            send_cancel_best_effort(peer, &session_id);
            let msg = "Pengiriman dibatalkan".to_string();
            emit(LocalSendProgressEvent::Cancelled {
                message: msg.clone(),
            });
            return LocalSendDirectTransferOutcome::ProtocolOrSessionError(msg);
        }

        let upload_path = format!(
            "/api/localsend/v2/upload?sessionId={}&fileId={}&token={}",
            encode_query_component(&session_id),
            encode_query_component(&f.id),
            encode_query_component(token),
        );

        let (speed_bps, eta) = speed_tracker.record(total_sent, total_accepted_bytes);
        last_emit_at = Instant::now();
        emit(LocalSendProgressEvent::Uploading {
            peer_alias: peer.alias.clone(),
            file_index: idx + 1,
            file_count: accepted_count,
            current_file: f.file_name.clone(),
            bytes_sent: total_sent,
            total_bytes: total_accepted_bytes,
            speed_bytes_per_sec: speed_bps,
            eta_secs: eta,
        });

        let peer_alias = peer.alias.clone();
        let cur_file_name = f.file_name.clone();

        let upload_res = native_transport::stream_file_upload(
            peer.ip,
            peer.port,
            peer.protocol,
            &upload_path,
            &f.local_path,
            f.size,
            cancel_flag,
            abort_slot,
            &mut |written_chunk| {
                total_sent = total_sent.saturating_add(written_chunk);
                let now = Instant::now();
                let (speed_bps, eta) = speed_tracker.record_at(total_sent, total_accepted_bytes, now);
                if LocalSendSpeedTracker::should_emit_progress(
                    last_emit_at,
                    now,
                    total_sent,
                    total_accepted_bytes,
                    false,
                ) {
                    last_emit_at = now;
                    emit(LocalSendProgressEvent::Uploading {
                        peer_alias: peer_alias.clone(),
                        file_index: idx + 1,
                        file_count: accepted_count,
                        current_file: cur_file_name.clone(),
                        bytes_sent: total_sent,
                        total_bytes: total_accepted_bytes,
                        speed_bytes_per_sec: speed_bps,
                        eta_secs: eta,
                    });
                }
            },
        );

        match upload_res {
            Ok(200) | Ok(204) => {
                if total_accepted_bytes > 0 && idx + 1 == accepted_count {
                    let (speed_bps, _) = speed_tracker.record(total_sent, total_accepted_bytes);
                    emit(LocalSendProgressEvent::Uploading {
                        peer_alias: peer.alias.clone(),
                        file_index: idx + 1,
                        file_count: accepted_count,
                        current_file: f.file_name.clone(),
                        bytes_sent: total_sent,
                        total_bytes: total_accepted_bytes,
                        speed_bytes_per_sec: speed_bps,
                        eta_secs: Some(0),
                    });
                }
            }
            Ok(status) => {
                let msg = map_http_status_to_user_message(status, false);
                emit(LocalSendProgressEvent::Error {
                    message: msg.clone(),
                });
                return LocalSendDirectTransferOutcome::ProtocolOrSessionError(msg);
            }
            Err(t_err) => {
                if cancel_flag.load(Ordering::Acquire)
                    || matches!(t_err, LocalSendTransportError::Cancelled)
                {
                    send_cancel_best_effort(peer, &session_id);
                    let msg = "Pengiriman dibatalkan".to_string();
                    emit(LocalSendProgressEvent::Cancelled {
                        message: msg.clone(),
                    });
                    return LocalSendDirectTransferOutcome::ProtocolOrSessionError(msg);
                }
                let msg = format_localsend_diag_error(
                    &LocalSendDiagError::Transport {
                        scheme: peer.protocol.as_str(),
                        stage: "/upload",
                        err: t_err,
                    },
                    false,
                );
                emit(LocalSendProgressEvent::Error {
                    message: msg.clone(),
                });
                return LocalSendDirectTransferOutcome::ProtocolOrSessionError(msg);
            }
        }
    }

    crate::diag_log::record(
        "localsend",
        &format!(
            "upload complete files={} bytes={}",
            accepted_count, total_accepted_bytes
        ),
    );
    emit(LocalSendProgressEvent::Done {
        peer_alias: peer.alias.clone(),
        files_sent: accepted_count,
        total_bytes: total_accepted_bytes,
    });
    LocalSendDirectTransferOutcome::Completed
}

/// Executes `prepare-upload` -> chunked 64 KiB `/upload` loop (with optional PIN and instant abort).
pub fn execute_localsend_transfer_to_peer<F>(
    peer: &LocalSendPeer,
    files: &[LocalSendUploadFile],
    pin: Option<&str>,
    own_fingerprint: &str,
    cancel_flag: &AtomicBool,
    abort_slot: &ActiveRequestAbortSlot,
    emit: F,
) -> Result<(), String>
where
    F: FnMut(LocalSendProgressEvent),
{
    match execute_localsend_transfer_to_peer_classified(
        peer,
        files,
        pin,
        own_fingerprint,
        cancel_flag,
        abort_slot,
        true,
        emit,
    ) {
        LocalSendDirectTransferOutcome::Completed => Ok(()),
        LocalSendDirectTransferOutcome::ProtocolOrSessionError(msg)
        | LocalSendDirectTransferOutcome::NetworkUnreachable { message: msg, .. } => Err(msg),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    #[test]
    fn test_tahap300_is_private_lan_ipv4_allows_only_rfc1918_and_link_local() {
        assert!(is_private_lan_ipv4(Ipv4Addr::new(10, 0, 0, 5)));
        assert!(is_private_lan_ipv4(Ipv4Addr::new(172, 16, 0, 1)));
        assert!(is_private_lan_ipv4(Ipv4Addr::new(172, 31, 255, 254)));
        assert!(is_private_lan_ipv4(Ipv4Addr::new(192, 168, 1, 25)));
        assert!(is_private_lan_ipv4(Ipv4Addr::new(169, 254, 10, 20)));

        assert!(!is_private_lan_ipv4(Ipv4Addr::new(127, 0, 0, 1)));
        assert!(!is_private_lan_ipv4(Ipv4Addr::new(0, 0, 0, 0)));
        assert!(!is_private_lan_ipv4(Ipv4Addr::new(172, 15, 255, 255)));
        assert!(!is_private_lan_ipv4(Ipv4Addr::new(172, 32, 0, 1)));
        assert!(!is_private_lan_ipv4(Ipv4Addr::new(8, 8, 8, 8)));
        assert!(!is_private_lan_ipv4(Ipv4Addr::new(224, 0, 0, 167)));
    }

    #[test]
    fn test_tahap300_tls_ignore_flags_blocked_for_public_and_non_lan_hosts() {
        assert!(should_apply_lan_self_signed_tls_flags(
            Ipv4Addr::new(192, 168, 1, 10),
            true
        ));
        assert!(should_apply_lan_self_signed_tls_flags(
            Ipv4Addr::new(10, 1, 2, 3),
            true
        ));
        assert!(!should_apply_lan_self_signed_tls_flags(
            Ipv4Addr::new(192, 168, 1, 10),
            false
        ));
        assert!(!should_apply_lan_self_signed_tls_flags(
            Ipv4Addr::new(127, 0, 0, 1),
            true
        ));
        assert!(!should_apply_lan_self_signed_tls_flags(
            Ipv4Addr::new(1, 1, 1, 1),
            true
        ));
        assert!(validate_localsend_target_host("example.com").is_err());
        assert!(validate_localsend_target_host("8.8.8.8").is_err());
        assert!(validate_localsend_target_host("192.168.1.50").is_ok());
    }

    #[test]
    fn test_tahap300_mime_type_resolver_media_docs_archives_and_fallback() {
        assert_eq!(resolve_mime_type("photo.JPG"), "image/jpeg");
        assert_eq!(resolve_mime_type("IMG_001.heic"), "image/heic");
        assert_eq!(resolve_mime_type("screen.png"), "image/png");
        assert_eq!(resolve_mime_type("clip.mp4"), "video/mp4");
        assert_eq!(resolve_mime_type("movie.MOV"), "video/quicktime");
        assert_eq!(resolve_mime_type("manual.pdf"), "application/pdf");
        assert_eq!(resolve_mime_type("archive.zip"), "application/zip");
        assert_eq!(resolve_mime_type("notes.txt"), "text/plain");
        assert_eq!(
            resolve_mime_type("firmware.bin"),
            "application/octet-stream"
        );
    }

    #[test]
    fn test_tahap300_prepare_upload_json_serializer_schema_and_zero_pii_filename() {
        let files = vec![LocalSendUploadFile {
            id: "f1".to_string(),
            local_path: PathBuf::from("secret_user_dir/sub/liburan \"bali\".jpg"),
            file_name: "liburan \"bali\".jpg".to_string(),
            size: 123456,
            mime_type: "image/jpeg",
        }];
        let json_str =
            build_prepare_upload_json(&"a".repeat(64), LocalSendProtocol::Https, &files).unwrap();
        assert!(!json_str.contains("secret_user_dir"));
        let val = serde_json::from_str(&json_str).unwrap();
        assert_eq!(val["info"]["alias"].as_str(), Some("iPhone Link PC"));
        assert_eq!(val["info"]["version"].as_str(), Some("2.1"));
        assert_eq!(val["info"]["deviceModel"].as_str(), Some("Windows"));
        assert_eq!(val["info"]["deviceType"].as_str(), Some("desktop"));
        assert_eq!(val["info"]["port"].as_u64(), Some(53317));
        assert_eq!(val["info"]["download"].as_bool(), Some(false));
        assert_eq!(
            val["files"]["f1"]["fileName"].as_str(),
            Some("liburan \"bali\".jpg")
        );
        assert_eq!(val["files"]["f1"]["size"].as_u64(), Some(123456));
        assert_eq!(val["files"]["f1"]["fileType"].as_str(), Some("image/jpeg"));
    }

    #[test]
    fn test_tahap300_prepare_upload_response_parser_full_and_partial_accept() {
        let full_body = br#"{"sessionId":"sess-99","files":{"f1":"tokA","f2":"tokB"}}"#;
        let full = parse_prepare_upload_response(200, full_body).unwrap();
        assert_eq!(
            full,
            LocalSendPrepareResult::Ok {
                session_id: "sess-99".to_string(),
                file_tokens: BTreeMap::from([
                    ("f1".to_string(), "tokA".to_string()),
                    ("f2".to_string(), "tokB".to_string()),
                ]),
            }
        );

        let partial_body = br#"{"sessionId":"sess-100","files":{"f2":"only2"}}"#;
        let partial = parse_prepare_upload_response(200, partial_body).unwrap();
        assert_eq!(
            partial,
            LocalSendPrepareResult::Ok {
                session_id: "sess-100".to_string(),
                file_tokens: BTreeMap::from([("f2".to_string(), "only2".to_string())]),
            }
        );
        assert!(parse_prepare_upload_response(200, br#"{"files":{}}"#).is_err());
    }

    #[test]
    fn test_tahap300_http_status_mapper_200_204_401_403_409_429_500() {
        assert_eq!(
            parse_prepare_upload_response(204, b"").unwrap(),
            LocalSendPrepareResult::QuickFinished204
        );
        assert_eq!(
            parse_prepare_upload_response(401, b"").unwrap(),
            LocalSendPrepareResult::PinRequired401
        );
        assert_eq!(
            parse_prepare_upload_response(403, b"").unwrap(),
            LocalSendPrepareResult::Rejected403
        );
        assert_eq!(
            parse_prepare_upload_response(409, b"").unwrap(),
            LocalSendPrepareResult::Busy409
        );
        assert_eq!(
            parse_prepare_upload_response(429, b"").unwrap(),
            LocalSendPrepareResult::RateLimited429
        );
        assert!(matches!(
            parse_prepare_upload_response(500, b"boom").unwrap(),
            LocalSendPrepareResult::ServerError(500, _)
        ));
        assert!(map_http_status_to_user_message(401, false).contains("PIN"));
        assert!(map_http_status_to_user_message(403, false).contains("ditolak"));
        assert!(map_http_status_to_user_message(409, false).contains("sibuk"));
    }

    #[test]
    fn test_tahap300_winhttp_error_mapper_closed_timeout_and_tls_fallback_trigger() {
        assert_eq!(
            classify_winhttp_error(12029),
            LocalSendHttpErrorKind::PortClosed12029
        );
        assert_eq!(
            classify_winhttp_error(12002),
            LocalSendHttpErrorKind::Timeout12002
        );
        assert_eq!(
            classify_winhttp_error(12007),
            LocalSendHttpErrorKind::HostUnreachable12007
        );
        assert_eq!(
            classify_winhttp_error(12175),
            LocalSendHttpErrorKind::TlsFallbackCandidate
        );
        assert_eq!(
            classify_winhttp_error(12152),
            LocalSendHttpErrorKind::TlsFallbackCandidate
        );
        assert_eq!(
            classify_winhttp_error(12030),
            LocalSendHttpErrorKind::TlsFallbackCandidate
        );
        assert_eq!(
            classify_winhttp_error(12017),
            LocalSendHttpErrorKind::Cancelled
        );
        assert!(format_winhttp_failure_message(12029, false).contains("LocalSend"));
        assert!(format_winhttp_failure_message(12002, true).contains("12002"));
        assert!(format_winhttp_failure_message(12002, true).contains("LocalSend"));
    }

    #[test]
    fn test_tahap300_url_percent_encoding_session_file_token_and_pin() {
        assert_eq!(encode_query_component("abc-123_X.~"), "abc-123_X.~");
        assert_eq!(
            encode_query_component("tok+/= with space&pin=12#"),
            "tok%2B%2F%3D%20with%20space%26pin%3D12%23"
        );
    }

    fn read_http_request_and_body(stream: &mut std::net::TcpStream) -> (String, Vec<u8>) {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let header_end = loop {
            let n = stream.read(&mut tmp).unwrap();
            assert!(n > 0, "unexpected EOF before HTTP headers");
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let header_text = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let content_len = header_text
            .lines()
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                if k.trim().eq_ignore_ascii_case("Content-Length") {
                    v.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        let mut body = buf[header_end..].to_vec();
        while body.len() < content_len {
            let n = stream.read(&mut tmp).unwrap();
            if n == 0 {
                break;
            }
            body.extend_from_slice(&tmp[..n]);
        }
        body.truncate(content_len);
        (header_text, body)
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap300_streaming_chunk_upload_64kib_to_local_mock_http_server() {
        crate::connection::set_loopback_only_test_mode(true);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let tmp_dir = std::env::temp_dir().join(format!("ls_t300_stream_{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp_dir);
        let src_path = tmp_dir.join("clip_stream.bin");
        let payload: Vec<u8> = (0..(300 * 1024 + 37)).map(|i| (i % 251) as u8).collect();
        fs::write(&src_path, &payload).unwrap();

        let expected_payload = payload.clone();
        let srv = std::thread::spawn(move || {
            let mut uploaded = Vec::new();
            for _ in 0..2 {
                let (mut s, _) = listener.accept().unwrap();
                let (hdrs, body) = read_http_request_and_body(&mut s);
                let first_line = hdrs.lines().next().unwrap_or("");
                if first_line.starts_with("POST /api/localsend/v2/prepare-upload") {
                    let resp_json = r#"{"sessionId":"s-300","files":{"f1":"t-1"}}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp_json.len(),
                        resp_json
                    );
                    s.write_all(resp.as_bytes()).unwrap();
                } else if first_line.starts_with("POST /api/localsend/v2/upload?sessionId=s-300&fileId=f1&token=t-1") {
                    uploaded = body;
                    s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .unwrap();
                } else {
                    panic!("Unexpected request: {first_line}");
                }
            }
            assert_eq!(uploaded, expected_payload);
        });

        let files = collect_drop_files(std::slice::from_ref(&src_path)).unwrap();
        let peer = LocalSendPeer {
            alias: "Mock iPhone".to_string(),
            ip: Ipv4Addr::LOCALHOST,
            port,
            protocol: LocalSendProtocol::Http,
            device_model: "iPhone".to_string(),
            device_type: "mobile".to_string(),
            fingerprint: "peerfp".to_string(),
        };
        let cancel_flag = AtomicBool::new(false);
        let abort_slot = ActiveRequestAbortSlot::new();
        let mut events = Vec::new();
        execute_localsend_transfer_to_peer(
            &peer,
            &files,
            None,
            &"f".repeat(64),
            &cancel_flag,
            &abort_slot,
            |ev| events.push(ev),
        )
        .unwrap();
        srv.join().unwrap();
        let _ = fs::remove_dir_all(&tmp_dir);

        assert!(matches!(
            events.last(),
            Some(LocalSendProgressEvent::Done {
                files_sent: 1,
                total_bytes,
                ..
            }) if *total_bytes == payload.len() as u64
        ));
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap300_cancel_mid_transfer_stops_chunks_and_calls_cancel_endpoint() {
        crate::connection::set_loopback_only_test_mode(true);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let tmp_dir = std::env::temp_dir().join(format!("ls_t300_cancel_{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp_dir);
        let src_path = tmp_dir.join("big_cancel.bin");
        let payload = vec![0x5Au8; 1024 * 1024];
        fs::write(&src_path, &payload).unwrap();

        let cancel_hit = Arc::new(AtomicBool::new(false));
        let cancel_hit_srv = cancel_hit.clone();
        let stop_srv = Arc::new(AtomicBool::new(false));
        let stop_srv_t = stop_srv.clone();
        let _ = listener.set_nonblocking(false);
        let srv = std::thread::spawn(move || {
            let mut conns = Vec::new();
            while !stop_srv_t.load(Ordering::Acquire) {
                let Ok((mut s, _)) = listener.accept() else {
                    break;
                };
                let cancel_flag_c = cancel_hit_srv.clone();
                conns.push(std::thread::spawn(move || {
                    let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
                    let mut head = [0u8; 2048];
                    let n = s.read(&mut head).unwrap_or(0);
                    let text = String::from_utf8_lossy(&head[..n]);
                    let first_line = text.lines().next().unwrap_or("");
                    if first_line.starts_with("POST /api/localsend/v2/prepare-upload") {
                        let resp_json = r#"{"sessionId":"s-cancel","files":{"f1":"t-c"}}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            resp_json.len(),
                            resp_json
                        );
                        let _ = s.write_all(resp.as_bytes());
                    } else if first_line.starts_with("POST /api/localsend/v2/cancel?sessionId=s-cancel")
                    {
                        cancel_flag_c.store(true, Ordering::SeqCst);
                        let _ = s.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    } else if first_line.starts_with("POST /api/localsend/v2/upload") {
                        let mut drain = [0u8; 64 * 1024];
                        let mut total_rx = 0usize;
                        while let Ok(k) = s.read(&mut drain) {
                            if k == 0 {
                                break;
                            }
                            total_rx += k;
                            if total_rx > 1024 * 1024 {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(10));
                        }
                    }
                }));
                if cancel_hit_srv.load(Ordering::Acquire) {
                    break;
                }
            }
            for h in conns {
                let _ = h.join();
            }
        });

        let files = collect_drop_files(std::slice::from_ref(&src_path)).unwrap();
        let peer = LocalSendPeer {
            alias: "Mock iPhone".to_string(),
            ip: Ipv4Addr::LOCALHOST,
            port,
            protocol: LocalSendProtocol::Http,
            device_model: "iPhone".to_string(),
            device_type: "mobile".to_string(),
            fingerprint: "peerfp".to_string(),
        };
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let abort_slot = ActiveRequestAbortSlot::new();
        let cancel_cb = cancel_flag.clone();
        let slot_cb = abort_slot.clone();
        let mut saw_cancelled = false;
        let res = execute_localsend_transfer_to_peer(
            &peer,
            &files,
            None,
            &"f".repeat(64),
            &cancel_flag,
            &abort_slot,
            |ev| {
                if let LocalSendProgressEvent::Uploading { bytes_sent, .. } = &ev {
                    if *bytes_sent > 0 {
                        cancel_cb.store(true, Ordering::SeqCst);
                        slot_cb.abort();
                    }
                } else if matches!(ev, LocalSendProgressEvent::Cancelled { .. }) {
                    saw_cancelled = true;
                }
            },
        );
        stop_srv.store(true, Ordering::SeqCst);
        let _ = std::net::TcpStream::connect(("127.0.0.1", port));
        let _ = srv.join();
        let _ = fs::remove_dir_all(&tmp_dir);

        assert!(res.is_err());
        assert!(saw_cancelled);
        assert!(cancel_hit.load(Ordering::SeqCst));
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap300_multi_file_batch_transfer_and_204_quick_finish() {
        crate::connection::set_loopback_only_test_mode(true);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let tmp_dir = std::env::temp_dir().join(format!("ls_t300_batch_{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp_dir);
        let p1 = tmp_dir.join("one.txt");
        let p2 = tmp_dir.join("two.png");
        fs::write(&p1, b"hello").unwrap();
        fs::write(&p2, b"png-bytes").unwrap();

        let srv = std::thread::spawn(move || {
            // Transfer 1: 2 files accepted via 200 OK + 2 uploads; Transfer 2: HTTP 204 quick finish
            for req_idx in 0..4 {
                let (mut s, _) = listener.accept().unwrap();
                let (hdrs, body) = read_http_request_and_body(&mut s);
                let first_line = hdrs.lines().next().unwrap_or("");
                if req_idx == 0 {
                    assert!(first_line.starts_with("POST /api/localsend/v2/prepare-upload"));
                    let body_str = String::from_utf8_lossy(&body);
                    assert!(body_str.contains("\"f1\"") && body_str.contains("\"f2\""));
                    let resp_json = r#"{"sessionId":"s-batch","files":{"f1":"t1","f2":"t2"}}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp_json.len(),
                        resp_json
                    );
                    s.write_all(resp.as_bytes()).unwrap();
                } else if req_idx == 1 || req_idx == 2 {
                    assert!(first_line.starts_with("POST /api/localsend/v2/upload"));
                    s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .unwrap();
                } else {
                    assert!(first_line.starts_with("POST /api/localsend/v2/prepare-upload"));
                    s.write_all(
                        b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .unwrap();
                }
            }
        });

        let files = collect_drop_files(&[p1, p2]).unwrap();
        assert_eq!(files.len(), 2);
        let peer = LocalSendPeer {
            alias: "Mock iPhone".to_string(),
            ip: Ipv4Addr::LOCALHOST,
            port,
            protocol: LocalSendProtocol::Http,
            device_model: "iPhone".to_string(),
            device_type: "mobile".to_string(),
            fingerprint: "peerfp".to_string(),
        };
        let cancel_flag = AtomicBool::new(false);
        let abort_slot = ActiveRequestAbortSlot::new();
        let mut events1 = Vec::new();
        execute_localsend_transfer_to_peer(
            &peer,
            &files,
            None,
            &"f".repeat(64),
            &cancel_flag,
            &abort_slot,
            |ev| events1.push(ev),
        )
        .unwrap();
        assert!(matches!(
            events1.last(),
            Some(LocalSendProgressEvent::Done { files_sent: 2, .. })
        ));

        let mut events2 = Vec::new();
        execute_localsend_transfer_to_peer(
            &peer,
            &files,
            None,
            &"f".repeat(64),
            &cancel_flag,
            &abort_slot,
            |ev| events2.push(ev),
        )
        .unwrap();
        assert!(matches!(
            events2.last(),
            Some(LocalSendProgressEvent::Done { files_sent: 2, .. })
        ));
        srv.join().unwrap();
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn test_tahap300_drop_input_filter_empty_files_missing_paths_and_folders() {
        let tmp_dir = std::env::temp_dir().join(format!("ls_t300_drop_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        let album_dir = tmp_dir.join("Album");
        let nested = album_dir.join("Sub");
        fs::create_dir_all(&nested).unwrap();
        let empty_file = album_dir.join("empty.txt");
        let hidden_file = album_dir.join(".DS_Store");
        let pic_file = nested.join("pic.heic");
        fs::write(&empty_file, b"").unwrap();
        fs::write(&hidden_file, b"ignored").unwrap();
        fs::write(&pic_file, b"heic-data").unwrap();
        let missing = tmp_dir.join("does_not_exist.jpg");

        let collected = collect_drop_files(&[missing.clone(), album_dir.clone()]).unwrap();
        let names: Vec<&str> = collected.iter().map(|f| f.file_name.as_str()).collect();
        assert!(names.contains(&"Album/empty.txt"));
        assert!(names.contains(&"Album/Sub/pic.heic"));
        assert!(!names.iter().any(|n| n.contains(".DS_Store")));
        assert!(collected
            .iter()
            .any(|f| f.file_name == "Album/empty.txt" && f.size == 0));

        assert!(collect_drop_files(&[missing]).is_err());
        assert!(sanitize_relative_file_name("../secret.txt").is_err());
        assert!(sanitize_relative_file_name("folder\\sub\\img.png").is_ok());

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn test_tahap300_multicast_announce_json_parse_and_device_priority_filter() {
        let own_fp = "0".repeat(64);
        let self_payload = serde_json::to_vec(&build_sender_info_json(
            &own_fp,
            LocalSendProtocol::Https,
            Some(true),
        ))
        .unwrap();
        assert!(
            parse_multicast_announce_peer(&self_payload, Ipv4Addr::new(192, 168, 1, 50), &own_fp)
                .is_none()
        );
        // Reject public source IPs even with valid JSON
        let iphone_a = br#"{"alias":"iPhone 17 Pro","version":"2.1","deviceModel":"iPhone","deviceType":"mobile","fingerprint":"fpA","port":53317,"protocol":"https"}"#;
        assert!(
            parse_multicast_announce_peer(iphone_a, Ipv4Addr::new(8, 8, 8, 8), &own_fp).is_none()
        );
        let peer_a =
            parse_multicast_announce_peer(iphone_a, Ipv4Addr::new(192, 168, 1, 31), &own_fp)
                .unwrap();

        let desktop_b = LocalSendPeer {
            alias: "Work PC".to_string(),
            ip: Ipv4Addr::new(192, 168, 1, 20),
            port: 53317,
            protocol: LocalSendProtocol::Https,
            device_model: "Windows".to_string(),
            device_type: "desktop".to_string(),
            fingerprint: "fpB".to_string(),
        };
        let iphone_c = LocalSendPeer {
            alias: "iPhone 11 Pro Max".to_string(),
            ip: Ipv4Addr::new(192, 168, 1, 32),
            port: 53317,
            protocol: LocalSendProtocol::Https,
            device_model: "iPhone".to_string(),
            device_type: "mobile".to_string(),
            fingerprint: "fpC".to_string(),
        };

        let ranked = rank_discovered_peers(
            vec![desktop_b, iphone_c, peer_a],
            Some("iPhone 17 Pro"),
            None,
        );
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].alias, "iPhone 17 Pro");
        assert_eq!(ranked[1].device_type, "mobile");
        assert_eq!(ranked[2].device_type, "desktop");
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap300_v2_probe_prefers_post_register_and_falls_back_to_get_info_on_404_405() {
        crate::connection::set_loopback_only_test_mode(true);
        let cancel_flag = AtomicBool::new(false);
        let abort_slot = ActiveRequestAbortSlot::new();

        // Case 1: Peer supports POST /api/localsend/v2/register -> succeeds on 1 request without GET /info
        let l1 = TcpListener::bind("127.0.0.1:0").unwrap();
        let p1 = l1.local_addr().unwrap().port();
        let srv1 = std::thread::spawn(move || {
            let (mut s, _) = l1.accept().unwrap();
            let (hdrs, body) = read_http_request_and_body(&mut s);
            let first = hdrs.lines().next().unwrap_or("");
            assert!(
                first.starts_with("POST /api/localsend/v2/register"),
                "Expected POST /register, got: {first}"
            );
            let req_json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(req_json["alias"].as_str(), Some("iPhone Link PC"));
            let peer_json = r#"{"alias":"iPhone 17 Pro","version":"2.1","deviceModel":"iPhone","deviceType":"mobile","fingerprint":"fpReg1","port":53317,"protocol":"http"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                peer_json.len(),
                peer_json
            );
            s.write_all(resp.as_bytes()).unwrap();
        });
        let peer1 = probe_single_scheme(
            Ipv4Addr::LOCALHOST,
            p1,
            LocalSendProtocol::Http,
            &"a".repeat(64),
            &cancel_flag,
            &abort_slot,
        )
        .unwrap();
        assert_eq!(peer1.alias, "iPhone 17 Pro");
        srv1.join().unwrap();

        // Case 2: Older peer returns HTTP 404/405 on POST /register -> falls back safely to GET /info
        for status_code in [404u32, 405u32] {
            let l2 = TcpListener::bind("127.0.0.1:0").unwrap();
            let p2 = l2.local_addr().unwrap().port();
            let srv2 = std::thread::spawn(move || {
                let (mut s1, _) = l2.accept().unwrap();
                let (h1, _) = read_http_request_and_body(&mut s1);
                assert!(h1.lines().next().unwrap_or("").starts_with("POST /api/localsend/v2/register"));
                let err_resp = format!(
                    "HTTP/1.1 {status_code} Rejected\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                s1.write_all(err_resp.as_bytes()).unwrap();

                let (mut s2, _) = l2.accept().unwrap();
                let (h2, _) = read_http_request_and_body(&mut s2);
                assert!(h2.lines().next().unwrap_or("").starts_with("GET /api/localsend/v2/info"));
                let peer_json = r#"{"alias":"Legacy iPhone","deviceModel":"iPhone","deviceType":"mobile","fingerprint":"fpInfo","port":53317,"protocol":"http"}"#;
                let ok_resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    peer_json.len(),
                    peer_json
                );
                s2.write_all(ok_resp.as_bytes()).unwrap();
            });
            let peer2 = probe_single_scheme(
                Ipv4Addr::LOCALHOST,
                p2,
                LocalSendProtocol::Http,
                &"b".repeat(64),
                &cancel_flag,
                &abort_slot,
            )
            .unwrap();
            assert_eq!(peer2.alias, "Legacy iPhone");
            srv2.join().unwrap();
        }
    }

    #[test]
    fn test_tahap300_v2_tls_self_signed_mask_is_0x3300_and_locked_to_private_lan() {
        assert_eq!(LAN_SELF_SIGNED_TLS_FLAGS_MASK, 0x3300);
        assert_ne!(LAN_SELF_SIGNED_TLS_FLAGS_MASK & SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE, 0);
        assert!(should_apply_lan_self_signed_tls_flags(Ipv4Addr::new(10, 0, 0, 9), true));
        assert!(should_apply_lan_self_signed_tls_flags(Ipv4Addr::new(172, 16, 5, 4), true));
        assert!(should_apply_lan_self_signed_tls_flags(Ipv4Addr::new(192, 168, 50, 2), true));
        assert!(!should_apply_lan_self_signed_tls_flags(Ipv4Addr::new(192, 168, 50, 2), false));
        assert!(!should_apply_lan_self_signed_tls_flags(Ipv4Addr::new(127, 0, 0, 1), true));
        assert!(!should_apply_lan_self_signed_tls_flags(Ipv4Addr::new(8, 8, 4, 4), true));
    }

    #[test]
    fn test_tahap300_v2_winhttp_tls_fallback_classifier_covers_all_schannel_codes() {
        for code in [12175, 12152, 12030, 12044, 12045, 12157, 12179] {
            assert_eq!(
                classify_winhttp_error(code),
                LocalSendHttpErrorKind::TlsFallbackCandidate,
                "Expected TlsFallbackCandidate for WinHTTP code {code}"
            );
        }
        assert_eq!(classify_winhttp_error(12029), LocalSendHttpErrorKind::PortClosed12029);
        assert_eq!(classify_winhttp_error(12002), LocalSendHttpErrorKind::Timeout12002);
        assert_eq!(classify_winhttp_error(12007), LocalSendHttpErrorKind::HostUnreachable12007);
        assert_eq!(classify_winhttp_error(12017), LocalSendHttpErrorKind::Cancelled);
        assert_eq!(classify_winhttp_error(6), LocalSendHttpErrorKind::Cancelled);
        assert_eq!(classify_winhttp_error(12005), LocalSendHttpErrorKind::Other(12005));
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap300_v2_https_tls_failure_falls_back_sticky_to_http_register() {
        crate::connection::set_loopback_only_test_mode(true);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let srv = std::thread::spawn(move || {
            // Connection 1: WinHTTP attempts HTTPS TLS ClientHello -> close socket immediately with non-TLS bytes
            let (mut s1, _) = listener.accept().unwrap();
            let mut hello = [0u8; 256];
            let _ = s1.read(&mut hello);
            let _ = s1.write_all(b"PLAIN-NON-TLS\r\n");
            let _ = s1.shutdown(std::net::Shutdown::Both);

            // Connection 2: probe_localsend_peer_with_diag retries over plain HTTP POST /register -> returns 200 OK
            let (mut s2, _) = listener.accept().unwrap();
            let (hdrs, _) = read_http_request_and_body(&mut s2);
            assert!(
                hdrs.lines().next().unwrap_or("").starts_with("POST /api/localsend/v2/register"),
                "Fallback HTTP probe must call POST /register, got: {hdrs}"
            );
            let peer_json = r#"{"alias":"Plain HTTP iPhone","version":"2.1","deviceModel":"iPhone","deviceType":"mobile","fingerprint":"fpHttpOnly","port":53317,"protocol":"https"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                peer_json.len(),
                peer_json
            );
            s2.write_all(resp.as_bytes()).unwrap();
        });

        let cancel_flag = AtomicBool::new(false);
        let abort_slot = ActiveRequestAbortSlot::new();
        let peer = probe_localsend_peer_with_diag(
            Ipv4Addr::LOCALHOST,
            port,
            &"c".repeat(64),
            &cancel_flag,
            &abort_slot,
        )
        .unwrap();
        assert_eq!(peer.alias, "Plain HTTP iPhone");
        assert_eq!(peer.protocol, LocalSendProtocol::Http);
        srv.join().unwrap();
    }

    #[test]
    fn test_tahap300_v2_multicast_interface_selector_prioritizes_physical_lan_over_virtual_and_apipa() {
        let candidates = vec![
            LanInterfaceCandidate {
                ip: Ipv4Addr::new(127, 0, 0, 1),
                prefix_len: 8,
                if_type: 24,
                is_up: true,
                friendly_hint_virtual: false,
            },
            LanInterfaceCandidate {
                ip: Ipv4Addr::new(169, 254, 12, 34),
                prefix_len: 16,
                if_type: 6,
                is_up: true,
                friendly_hint_virtual: false,
            },
            LanInterfaceCandidate {
                ip: Ipv4Addr::new(172, 28, 0, 1),
                prefix_len: 16,
                if_type: 6,
                is_up: true,
                friendly_hint_virtual: true,
            },
            LanInterfaceCandidate {
                ip: Ipv4Addr::new(192, 168, 50, 99),
                prefix_len: 24,
                if_type: 71,
                is_up: false,
                friendly_hint_virtual: false,
            },
            LanInterfaceCandidate {
                ip: Ipv4Addr::new(192, 168, 1, 20),
                prefix_len: 24,
                if_type: 6,
                is_up: true,
                friendly_hint_virtual: false,
            },
            LanInterfaceCandidate {
                ip: Ipv4Addr::new(192, 168, 1, 21),
                prefix_len: 24,
                if_type: 71,
                is_up: true,
                friendly_hint_virtual: false,
            },
        ];
        let picked = select_lan_multicast_interfaces(&candidates);
        assert_eq!(
            picked,
            vec![Ipv4Addr::new(192, 168, 1, 21), Ipv4Addr::new(192, 168, 1, 20)]
        );
    }

    #[test]
    fn test_tahap300_v2_diagnostic_error_formatter_distinguishes_codes_and_zero_pii() {
        let e_closed = LocalSendDiagError::WinHttp {
            code: 12029,
            stage: "/register",
            scheme: "https",
        };
        let e_timeout = LocalSendDiagError::WinHttp {
            code: 12002,
            stage: "/register",
            scheme: "https",
        };
        let e_tls = LocalSendDiagError::WinHttp {
            code: 12179,
            stage: "/register",
            scheme: "http",
        };
        let e_http404 = LocalSendDiagError::HttpRejected {
            status: 404,
            endpoint: "/info",
        };
        let e_lan = LocalSendDiagError::NoPeerFoundOnLan {
            probed_count: 2,
            last_error: Some(Box::new(e_closed.clone())),
        };

        let s_closed = format_localsend_diag_error(&e_closed, false);
        let s_timeout = format_localsend_diag_error(&e_timeout, false);
        let s_tls = format_localsend_diag_error(&e_tls, true);
        let s_404 = format_localsend_diag_error(&e_http404, false);
        let s_lan = format_localsend_diag_error(&e_lan, false);

        assert!(s_closed.contains("12029"));
        assert!(s_timeout.contains("12002"));
        assert!(s_tls.contains("12179"));
        assert!(s_404.contains("404"));
        assert!(s_lan.contains("2 kandidat") && s_lan.contains("12029"));
        for msg in [&s_closed, &s_timeout, &s_tls, &s_404, &s_lan] {
            assert!(!msg.contains("192.168."));
            assert!(!msg.contains("00008150-"));
            assert!(!msg.contains('\u{2014}') && !msg.contains('\u{2013}'));
        }
    }

    #[test]
    fn test_tahap300_v2_active_hint_ips_and_wifi_state_entries_prioritized_in_candidates() {
        crate::connection::set_loopback_only_test_mode(true);
        let active_hints = vec![Ipv4Addr::new(192, 168, 10, 50)];
        let selected_meta = Some(Ipv4Addr::new(192, 168, 10, 51));
        let wifi_json = serde_json::json!({
            "devices": {
                "DEV1": { "lastIp": "192.168.10.50" },
                "DEV2": { "last_ip": "10.0.0.22" },
                "PUB": { "lastIp": "8.8.8.8" },
                "DEV3": { "lastIp": "172.16.1.33" },
                "DEV4": { "last_ip": "192.168.10.54" },
                "DEV5": { "lastIp": "192.168.10.55" },
                "DEV6": { "lastIp": "192.168.10.56" }
            }
        });
        let records = vec![Ipv4Addr::new(192, 168, 10, 57), Ipv4Addr::new(10, 0, 0, 22)];
        let cands = collect_candidate_lan_ips(&active_hints, selected_meta, &wifi_json, &records);

        assert_eq!(cands[0], Ipv4Addr::new(192, 168, 10, 50));
        assert_eq!(cands[1], Ipv4Addr::new(192, 168, 10, 51));
        assert!(!cands.contains(&Ipv4Addr::new(8, 8, 8, 8)));
        assert!(cands.len() <= LOCALSEND_MAX_PROBE_CANDIDATES);
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap301_tls13_self_signed_localsend_register_and_fingerprint() {
        crate::connection::set_loopback_only_test_mode(true);
        let seed = [0xA5u8; 32];
        let cert_der =
            native_transport::tls13::tls13_test_loopback::build_localsend_self_signed_cert_der(&seed);
        assert!(cert_der.windows(b"LocalSend User".len()).any(|w| w == b"LocalSend User"));
        assert!(cert_der.windows(b"19750101000000Z".len()).any(|w| w == b"19750101000000Z"));
        assert!(cert_der.windows(b"40960101000000Z".len()).any(|w| w == b"40960101000000Z"));
        assert!(!cert_der.windows(3).any(|w| w == [0x55, 0x1D, 0x11]));

        let digest = crate::win_cng::sha256(&cert_der);
        let mut expected_fp = String::with_capacity(64);
        for b in digest {
            expected_fp.push_str(&format!("{b:02X}"));
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let cert_srv = cert_der.clone();

        let srv = std::thread::spawn(move || {
            // Connection 1: POST /api/localsend/v2/register over real TLS 1.3 self-signed cert
            let (s1, _) = listener.accept().unwrap();
            let mut tls1 = native_transport::tls13::tls13_test_loopback::accept_tls13(
                s1,
                &seed,
                &cert_srv,
                false,
                false,
            )
            .unwrap();
            assert_eq!(tls1.client_alpn.as_deref(), Some("http/1.1"));
            assert!(!tls1.client_had_sni);

            let mut req_raw = Vec::new();
            tls1.read_app_exact(&mut req_raw).unwrap();
            let hdr_pos = req_raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            let hdrs = String::from_utf8_lossy(&req_raw[..hdr_pos]);
            assert!(hdrs.starts_with("POST /api/localsend/v2/register HTTP/1.1"));
            let peer_json = r#"{"alias":"17 PRO (#46)","version":"2.1","deviceModel":"iPhone","deviceType":"mobile","fingerprint":"fpTls13Peer","port":53317,"protocol":"https"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                peer_json.len(),
                peer_json
            );
            tls1.write_app_and_close(resp.as_bytes()).unwrap();

            // Connection 2: direct TLS 1.3 handshake to verify extracted cert SHA-256 fingerprint
            let (s2, _) = listener.accept().unwrap();
            let _tls2 = native_transport::tls13::tls13_test_loopback::accept_tls13(
                s2,
                &seed,
                &cert_srv,
                false,
                false,
            )
            .unwrap();
        });

        let cancel_flag = AtomicBool::new(false);
        let abort_slot = ActiveRequestAbortSlot::new();
        let peer = probe_localsend_peer_with_diag(
            Ipv4Addr::LOCALHOST,
            port,
            &"d".repeat(64),
            &cancel_flag,
            &abort_slot,
        )
        .unwrap();
        assert_eq!(peer.alias, "17 PRO (#46)");
        assert_eq!(peer.protocol, LocalSendProtocol::Https);

        let extracted_fp =
            native_transport::tls13_probe_cert_sha256_for_test(Ipv4Addr::LOCALHOST, port).unwrap();
        assert_eq!(extracted_fp, expected_fp);
        srv.join().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap301_tls13_self_signed_prepare_and_streaming_upload_64kib() {
        crate::connection::set_loopback_only_test_mode(true);
        let seed = [0x5Au8; 32];
        let cert_der =
            native_transport::tls13::tls13_test_loopback::build_localsend_self_signed_cert_der(&seed);

        let tmp_dir = std::env::temp_dir().join(format!(
            "iphone_link_t301_upload_{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&tmp_dir);
        let src_path = tmp_dir.join("clip_test_t301.mov");
        let payload: Vec<u8> = (0..(220 * 1024 + 37)).map(|i| (i % 251) as u8).collect();
        fs::write(&src_path, &payload).unwrap();
        let expected_payload = payload.clone();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = std::thread::spawn(move || {
            // Conn 1: prepare-upload
            let (s1, _) = listener.accept().unwrap();
            let mut t1 = native_transport::tls13::tls13_test_loopback::accept_tls13(
                s1, &seed, &cert_der, false, false,
            )
            .unwrap();
            let mut prep_req = Vec::new();
            t1.read_app_exact(&mut prep_req).unwrap();
            let hp1 = prep_req.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            let h1 = String::from_utf8_lossy(&prep_req[..hp1]);
            assert!(h1.starts_with("POST /api/localsend/v2/prepare-upload HTTP/1.1"));
            let prep_json = r#"{"sessionId":"tls13-sess","files":{"f1":"tok-tls13"}}"#;
            let resp1 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                prep_json.len(),
                prep_json
            );
            t1.write_app_and_close(resp1.as_bytes()).unwrap();

            // Conn 2: /upload with post-handshake NewSessionTicket and >200 KiB streamed body
            let (s2, _) = listener.accept().unwrap();
            let mut t2 = native_transport::tls13::tls13_test_loopback::accept_tls13(
                s2, &seed, &cert_der, false, true,
            )
            .unwrap();
            let mut up_req = Vec::new();
            t2.read_app_exact(&mut up_req).unwrap();
            let hp2 = up_req.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            let h2 = String::from_utf8_lossy(&up_req[..hp2]);
            assert!(h2.starts_with(
                "POST /api/localsend/v2/upload?sessionId=tls13-sess&fileId=f1&token=tok-tls13 HTTP/1.1"
            ));
            let rx_body = &up_req[hp2 + 4..];
            assert_eq!(rx_body, expected_payload.as_slice());
            t2.write_app_and_close(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
        });

        let files = collect_drop_files(std::slice::from_ref(&src_path)).unwrap();
        let peer = LocalSendPeer {
            alias: "17 PRO (#46)".to_string(),
            ip: Ipv4Addr::LOCALHOST,
            port,
            protocol: LocalSendProtocol::Https,
            device_model: "iPhone".to_string(),
            device_type: "mobile".to_string(),
            fingerprint: "fp1".to_string(),
        };
        let cancel_flag = AtomicBool::new(false);
        let abort_slot = ActiveRequestAbortSlot::new();
        let mut events = Vec::new();
        execute_localsend_transfer_to_peer(
            &peer,
            &files,
            None,
            &"e".repeat(64),
            &cancel_flag,
            &abort_slot,
            |ev| events.push(ev),
        )
        .unwrap();

        assert!(events
            .iter()
            .any(|e| matches!(e, LocalSendProgressEvent::Done { total_bytes, .. } if *total_bytes == payload.len() as u64)));
        srv.join().unwrap();
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap301_tls13_self_signed_pin_401_challenge_and_retry() {
        crate::connection::set_loopback_only_test_mode(true);
        let seed = [0x33u8; 32];
        let cert_der =
            native_transport::tls13::tls13_test_loopback::build_localsend_self_signed_cert_der(&seed);

        let tmp_dir = std::env::temp_dir().join(format!("iphone_link_t301_pin_{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp_dir);
        let src_path = tmp_dir.join("note.txt");
        fs::write(&src_path, b"secret-note").unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = std::thread::spawn(move || {
            // 1. Challenge 401 on prepare-upload without PIN
            let (s1, _) = listener.accept().unwrap();
            let mut t1 = native_transport::tls13::tls13_test_loopback::accept_tls13(
                s1, &seed, &cert_der, false, false,
            )
            .unwrap();
            let mut req1 = Vec::new();
            t1.read_app_exact(&mut req1).unwrap();
            t1.write_app_and_close(
                b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .unwrap();

            // 2. Retry prepare-upload with ?pin=1357 -> 200 OK
            let (s2, _) = listener.accept().unwrap();
            let mut t2 = native_transport::tls13::tls13_test_loopback::accept_tls13(
                s2, &seed, &cert_der, false, false,
            )
            .unwrap();
            let mut req2 = Vec::new();
            t2.read_app_exact(&mut req2).unwrap();
            let hp2 = req2.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            let h2 = String::from_utf8_lossy(&req2[..hp2]);
            assert!(h2.starts_with("POST /api/localsend/v2/prepare-upload?pin=1357 HTTP/1.1"));
            let ok_body = r#"{"sessionId":"pin-sess","files":{"f1":"tok-pin"}}"#;
            let resp2 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                ok_body.len(),
                ok_body
            );
            t2.write_app_and_close(resp2.as_bytes()).unwrap();

            // 3. Upload -> 200 OK
            let (s3, _) = listener.accept().unwrap();
            let mut t3 = native_transport::tls13::tls13_test_loopback::accept_tls13(
                s3, &seed, &cert_der, false, false,
            )
            .unwrap();
            let mut req3 = Vec::new();
            t3.read_app_exact(&mut req3).unwrap();
            let hp3 = req3.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            assert_eq!(&req3[hp3 + 4..], b"secret-note");
            t3.write_app_and_close(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
        });

        let files = collect_drop_files(std::slice::from_ref(&src_path)).unwrap();
        let peer = LocalSendPeer {
            alias: "iPhone PIN".to_string(),
            ip: Ipv4Addr::LOCALHOST,
            port,
            protocol: LocalSendProtocol::Https,
            device_model: "iPhone".to_string(),
            device_type: "mobile".to_string(),
            fingerprint: "fpPin".to_string(),
        };
        let cancel_flag = AtomicBool::new(false);
        let abort_slot = ActiveRequestAbortSlot::new();
        let mut evs1 = Vec::new();
        let r1 = execute_localsend_transfer_to_peer(
            &peer,
            &files,
            None,
            &"f".repeat(64),
            &cancel_flag,
            &abort_slot,
            |e| evs1.push(e),
        );
        assert!(r1.is_err());
        assert!(evs1.iter().any(|e| matches!(e, LocalSendProgressEvent::PinRequired { .. })));

        let mut evs2 = Vec::new();
        execute_localsend_transfer_to_peer(
            &peer,
            &files,
            Some("1357"),
            &"f".repeat(64),
            &cancel_flag,
            &abort_slot,
            |e| evs2.push(e),
        )
        .unwrap();
        assert!(evs2.iter().any(|e| matches!(e, LocalSendProgressEvent::Done { .. })));
        srv.join().unwrap();
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap301_tls13_handles_optional_mtls_certificate_request() {
        crate::connection::set_loopback_only_test_mode(true);
        let seed = [0x7Eu8; 32];
        let cert_der =
            native_transport::tls13::tls13_test_loopback::build_localsend_self_signed_cert_der(&seed);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let srv = std::thread::spawn(move || {
            let (s1, _) = listener.accept().unwrap();
            let mut t1 = native_transport::tls13::tls13_test_loopback::accept_tls13(
                s1, &seed, &cert_der, true, false,
            )
            .unwrap();
            assert!(t1.client_cert_verified);
            assert_eq!(
                t1.client_cert_sha256.as_deref(),
                Some(generate_sender_fingerprint().as_str())
            );
            let mut req = Vec::new();
            t1.read_app_exact(&mut req).unwrap();
            let peer_json = r#"{"alias":"mTLS iPhone","version":"2.1","deviceModel":"iPhone","deviceType":"mobile","fingerprint":"fpMtls","port":53317,"protocol":"https"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                peer_json.len(),
                peer_json
            );
            t1.write_app_and_close(resp.as_bytes()).unwrap();
        });

        let cancel_flag = AtomicBool::new(false);
        let abort_slot = ActiveRequestAbortSlot::new();
        let peer = probe_localsend_peer_with_diag(
            Ipv4Addr::LOCALHOST,
            port,
            &"1".repeat(64),
            &cancel_flag,
            &abort_slot,
        )
        .unwrap();
        assert_eq!(peer.alias, "mTLS iPhone");
        srv.join().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap301_dual_scheme_diagnostics_preserves_original_https_and_http_errors() {
        crate::connection::set_loopback_only_test_mode(true);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let srv = std::thread::spawn(move || {
            // Conn 1 (TLS 1.3): respond with fatal TLS Alert 40 (handshake_failure)
            let (mut s1, _) = listener.accept().unwrap();
            let mut buf = [0u8; 256];
            let _ = s1.read(&mut buf);
            let _ = s1.write_all(&[0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 40]);

            // Conn 2 (Schannel TLS 1.2 fallback): respond with same fatal TLS Alert 40
            let (mut s2, _) = listener.accept().unwrap();
            let _ = s2.read(&mut buf);
            let _ = s2.write_all(&[0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 40]);

            // Conn 3 (Plain HTTP fallback): drain request cleanly, then reply with invalid non-HTTP bytes
            let (mut s3, _) = listener.accept().unwrap();
            let _ = read_http_request_and_body(&mut s3);
            let _ = s3.write_all(b"NOT-HTTP-AT-ALL\r\n\r\n");
            let _ = s3.shutdown(Shutdown::Write);
            std::thread::sleep(Duration::from_millis(20));
            drop((s1, s2, s3));
        });

        let cancel_flag = AtomicBool::new(false);
        let abort_slot = ActiveRequestAbortSlot::new();
        let err = probe_localsend_peer_with_diag(
            Ipv4Addr::LOCALHOST,
            port,
            &"2".repeat(64),
            &cancel_flag,
            &abort_slot,
        )
        .unwrap_err();

        match &err {
            LocalSendDiagError::DualSchemeFailed {
                stage,
                https_err,
                http_err,
            } => {
                assert_eq!(*stage, "/register");
                assert!(matches!(**https_err, LocalSendTransportError::TlsAlert(40)));
                assert!(matches!(
                    **http_err,
                    LocalSendTransportError::InvalidHttpResponse { .. }
                ));
            }
            other => panic!("Expected DualSchemeFailed, got {other:?}"),
        }

        for lang_en in [false, true] {
            let msg = format_localsend_diag_error(&err, lang_en);
            assert!(msg.contains("40"), "Missing original TLS alert 40: {msg}");
            assert!(
                msg.contains("HTTP"),
                "Missing HTTP fallback context: {msg}"
            );
            assert!(!msg.contains("127.0.0.1"));
            assert!(!msg.contains("192.168."));
            assert!(!msg.contains('\u{2014}') && !msg.contains('\u{2013}'));
        }
        srv.join().unwrap();
    }

    #[test]
    fn test_tahap301_http11_parser_content_length_chunked_and_oom_cap() {
        fn run_parse(chunks: &[&[u8]], cap: usize) -> Result<(u32, Vec<u8>), LocalSendTransportError> {
            let mut idx = 0usize;
            native_transport::read_http11_response_from_reader(
                |out| {
                    if idx >= chunks.len() {
                        return Ok(0);
                    }
                    let src = chunks[idx];
                    let take = src.len().min(out.len());
                    out[..take].copy_from_slice(&src[..take]);
                    if take == src.len() {
                        idx += 1;
                    }
                    Ok(take)
                },
                cap,
            )
        }

        // 1. Content-Length across fragmented reads
        let (st1, b1) = run_parse(
            &[b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhe", b"llo"],
            1024,
        )
        .unwrap();
        assert_eq!(st1, 200);
        assert_eq!(b1, b"hello");

        // 2. Transfer-Encoding: chunked across multiple chunks + extension
        let (st2, b2) = run_parse(
            &[
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;ext=1\r\nalpha\r\n",
                b"4\r\nbeta\r\n0\r\n\r\n",
            ],
            1024,
        )
        .unwrap();
        assert_eq!(st2, 200);
        assert_eq!(b2, b"alphabeta");

        // 3. Connection: close until EOF
        let (st3, b3) = run_parse(&[b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nab", b"cd"], 1024)
            .unwrap();
        assert_eq!(st3, 200);
        assert_eq!(b3, b"abcd");

        // 4. OOM cap rejection on Content-Length and chunked
        assert!(matches!(
            run_parse(&[b"HTTP/1.1 200 OK\r\nContent-Length: 9999\r\n\r\n"], 128),
            Err(LocalSendTransportError::ResponseTooLarge)
        ));
        assert!(matches!(
            run_parse(&[b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nA0\r\n"], 64),
            Err(LocalSendTransportError::ResponseTooLarge)
        ));
    }

    #[test]
    fn test_tahap301_subnet_24_target_generator_skips_self_public_apipa_and_respects_loopback_mode() {
        let ifaces = vec![
            (Ipv4Addr::new(127, 0, 0, 1), 8),
            (Ipv4Addr::new(169, 254, 8, 9), 16),
            (Ipv4Addr::new(8, 8, 8, 8), 24),
            (Ipv4Addr::new(192, 168, 50, 10), 24),
        ];
        let mut probed = BTreeSet::new();
        probed.insert(Ipv4Addr::new(192, 168, 50, 1));
        let targets = build_lan_subnet_sweep_targets(&ifaces, &probed);

        assert_eq!(targets.len(), 252);
        assert!(!targets.contains(&Ipv4Addr::new(192, 168, 50, 0)));
        assert!(!targets.contains(&Ipv4Addr::new(192, 168, 50, 1)));
        assert!(!targets.contains(&Ipv4Addr::new(192, 168, 50, 10)));
        assert!(!targets.contains(&Ipv4Addr::new(192, 168, 50, 255)));
        assert!(!targets.iter().any(|ip| ip.octets()[0] == 169 || ip.octets()[0] == 8));

        // Loopback test mode must completely disable LAN Tier 3 sweeps
        crate::connection::set_loopback_only_test_mode(true);
        let cancel = AtomicBool::new(false);
        let (peers, _, swept) = sweep_lan_subnet_peers(&"3".repeat(64), &probed, &cancel);
        assert!(peers.is_empty());
        assert!(swept.is_empty());
    }

    #[test]
    fn test_tahap301_tcp_abort_slot_shutdown_unblocks_blocking_read_instantly() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = std::thread::spawn(move || {
            let (_s, _addr) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_millis(600));
        });

        let sock = Arc::new(TcpStream::connect(("127.0.0.1", port)).unwrap());
        let _ = sock.set_read_timeout(Some(Duration::from_secs(10)));
        let slot = ActiveRequestAbortSlot::new();
        slot.install(sock.clone());

        let slot_bg = slot.clone();
        let aborter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            slot_bg.abort();
        });

        let started = Instant::now();
        let mut buf = [0u8; 16];
        let _ = (&*sock).read(&mut buf);
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(500),
            "abort_slot.abort() took too long to unblock socket read: {elapsed:?}"
        );
        aborter.join().unwrap();
        srv.join().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap302_x509_v3_der_cert_structure_and_fingerprint_sync() {
        use native_transport::tls13::tls13_test_loopback::{
            der_read_tlv, extract_p256_spki_pubkey_from_cert_der,
        };

        let id = localsend_client_identity().expect("client identity");
        let fp = generate_sender_fingerprint();
        assert_eq!(fp, id.fingerprint);
        assert_eq!(fp.len(), 64);
        assert!(fp.bytes().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b)));
        assert_eq!(fp, sha256_upper_hex(&id.cert_der));

        let mut root_pos = 0usize;
        let (ctag, cert_seq) = der_read_tlv(&id.cert_der, &mut root_pos).unwrap();
        assert_eq!(ctag, 0x30);
        assert_eq!(root_pos, id.cert_der.len());

        let mut cpos = 0usize;
        let (ttag, tbs) = der_read_tlv(cert_seq, &mut cpos).unwrap();
        let (satag, outer_alg) = der_read_tlv(cert_seq, &mut cpos).unwrap();
        let (sigtag, sig_bits) = der_read_tlv(cert_seq, &mut cpos).unwrap();
        assert_eq!(ttag, 0x30);
        assert_eq!(satag, 0x30);
        assert_eq!(sigtag, 0x03);
        assert_eq!(cpos, cert_seq.len());
        // ecdsa-with-SHA256 OID without NULL param
        assert_eq!(
            outer_alg,
            &[0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02]
        );
        assert_eq!(sig_bits[0], 0x00);

        let mut tpos = 0usize;
        let (vtag, vval) = der_read_tlv(tbs, &mut tpos).unwrap();
        assert_eq!(vtag, 0xA0);
        assert_eq!(vval, &[0x02, 0x01, 0x02]);

        let (stag, sval) = der_read_tlv(tbs, &mut tpos).unwrap();
        assert_eq!(stag, 0x02);
        assert_eq!(sval.len(), 16);
        assert_eq!(sval[0] & 0x80, 0);

        let (_ia_tag, inner_alg) = der_read_tlv(tbs, &mut tpos).unwrap();
        assert_eq!(inner_alg, outer_alg);
        let (_iss_tag, iss_val) = der_read_tlv(tbs, &mut tpos).unwrap();
        assert!(iss_val.windows(b"LocalSend".len()).any(|w| w == b"LocalSend"));
        let (_val_tag, val_seq) = der_read_tlv(tbs, &mut tpos).unwrap();
        let mut vp = 0usize;
        let (nb_t, nb_v) = der_read_tlv(val_seq, &mut vp).unwrap();
        let (na_t, na_v) = der_read_tlv(val_seq, &mut vp).unwrap();
        assert_eq!(nb_t, 0x17);
        assert_eq!(na_t, 0x17);
        assert_eq!(nb_v.len(), 13);
        assert_eq!(na_v.len(), 13);

        let (_sub_tag, sub_val) = der_read_tlv(tbs, &mut tpos).unwrap();
        assert_eq!(sub_val, iss_val);
        let _spki = der_read_tlv(tbs, &mut tpos).unwrap();
        let (ext_tag, ext_outer) = der_read_tlv(tbs, &mut tpos).unwrap();
        assert_eq!(ext_tag, 0xA3);
        assert_eq!(tpos, tbs.len());

        // Check BasicConstraints 30 00, KeyUsage 03 02 07 80, and EKU serverAuth+clientAuth
        assert!(ext_outer.windows(2).any(|w| w == [0x30, 0x00]));
        assert!(ext_outer.windows(4).any(|w| w == [0x03, 0x02, 0x07, 0x80]));
        assert!(ext_outer
            .windows(10)
            .any(|w| w == [0x06, 0x08, 0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01]));
        assert!(ext_outer
            .windows(10)
            .any(|w| w == [0x06, 0x08, 0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x02]));

        let pk = extract_p256_spki_pubkey_from_cert_der(&id.cert_der).unwrap();
        assert_eq!(&pk, id.keypair.public_key_sec1());
        let tbs_raw = &cert_seq[..tbs.len() + 2 + if tbs.len() >= 128 { if tbs.len() > 255 { 2 } else { 1 } } else { 0 }];
        let digest = crate::win_cng::sha256(tbs_raw);
        assert!(crate::win_cng::verify_ecdsa_p256_der(&pk, &digest, &sig_bits[1..]).unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap302_tls13_mtls_full_client_auth_and_fingerprint_match() {
        crate::connection::set_loopback_only_test_mode(true);
        let seed = [0x91u8; 32];
        let cert_der =
            native_transport::tls13::tls13_test_loopback::build_localsend_self_signed_cert_der(&seed);
        let fp = generate_sender_fingerprint();

        // Case A: Strict mTLS server requires CertificateRequest + signature_algorithms 0x0403 and
        // asserts JSON payload `fingerprint` matches SHA-256(client_cert_der).
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let cert_a = cert_der.clone();
        let srv_a = std::thread::spawn(move || {
            let (s1, _) = listener.accept().unwrap();
            let mut t1 = native_transport::tls13::tls13_test_loopback::accept_tls13(
                s1, &seed, &cert_a, true, false,
            )
            .unwrap();
            assert!(t1.client_cert_verified);
            let mtls_fp = t1.client_cert_sha256.clone().unwrap();

            let mut req_raw = Vec::new();
            t1.read_app_exact(&mut req_raw).unwrap();
            let hp = req_raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            let req_json: Value = serde_json::from_slice(&req_raw[hp + 4..]).unwrap();
            assert_eq!(req_json["fingerprint"].as_str(), Some(mtls_fp.as_str()));

            let peer_json = r#"{"alias":"17 PRO mTLS","version":"2.1","deviceModel":"iPhone","deviceType":"mobile","fingerprint":"fpMtlsOk","port":53317,"protocol":"https"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                peer_json.len(),
                peer_json
            );
            t1.write_app_and_close(resp.as_bytes()).unwrap();
        });

        let cancel_flag = AtomicBool::new(false);
        let abort_slot = ActiveRequestAbortSlot::new();
        let peer_a =
            probe_localsend_peer_with_diag(Ipv4Addr::LOCALHOST, port, &fp, &cancel_flag, &abort_slot)
                .unwrap();
        assert_eq!(peer_a.alias, "17 PRO mTLS");
        srv_a.join().unwrap();

        // Case B: Legacy non-mTLS server (without CertificateRequest) remains backward-compatible
        let l2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let p2 = l2.local_addr().unwrap().port();
        let srv_b = std::thread::spawn(move || {
            let (s2, _) = l2.accept().unwrap();
            let mut t2 = native_transport::tls13::tls13_test_loopback::accept_tls13(
                s2, &seed, &cert_der, false, false,
            )
            .unwrap();
            assert!(!t2.client_cert_verified);
            assert!(t2.client_cert_sha256.is_none());
            let mut req_raw = Vec::new();
            t2.read_app_exact(&mut req_raw).unwrap();
            let peer_json = r#"{"alias":"Legacy Server","version":"2.1","deviceModel":"iPhone","deviceType":"mobile","fingerprint":"fpLegacyOk","port":53317,"protocol":"https"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                peer_json.len(),
                peer_json
            );
            t2.write_app_and_close(resp.as_bytes()).unwrap();
        });
        let peer_b =
            probe_localsend_peer_with_diag(Ipv4Addr::LOCALHOST, p2, &fp, &cancel_flag, &abort_slot)
                .unwrap();
        assert_eq!(peer_b.alias, "Legacy Server");
        srv_b.join().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap302_known_target_direct_transfer_avoids_redundant_subnet_sweep_and_maps_alert_116() {
        crate::connection::set_loopback_only_test_mode(true);
        assert!(!should_fallback_to_lan_discovery(&LocalSendTransportError::TlsAlert(116)));
        assert!(should_fallback_to_lan_discovery(&LocalSendTransportError::ConnectionRefused));
        assert!(should_fallback_to_lan_discovery(&LocalSendTransportError::Timeout));
        assert!(should_fallback_to_lan_discovery(&LocalSendTransportError::HostUnreachable));

        let diag116 = format_localsend_diag_error(
            &LocalSendDiagError::Transport {
                scheme: "https",
                stage: "/register",
                err: LocalSendTransportError::TlsAlert(116),
            },
            false,
        );
        assert!(diag116.contains("TLS alert 116"));
        assert!(diag116.contains("certificate_required"));
        assert!(!diag116.contains("192.168."));

        let tmp_dir = std::env::temp_dir().join(format!("iphone_link_t302_direct_{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp_dir);
        let src_path = tmp_dir.join("sample.txt");
        fs::write(&src_path, b"payload").unwrap();
        let files = collect_drop_files(std::slice::from_ref(&src_path)).unwrap();
        let fp = generate_sender_fingerprint();
        let cancel_flag = AtomicBool::new(false);
        let abort_slot = ActiveRequestAbortSlot::new();

        // 1. HTTP 403 / 401 from known peer -> ProtocolOrSessionError (NEVER falls back to subnet sweep)
        for status in [403u32, 401u32] {
            let l1 = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = l1.local_addr().unwrap().port();
            let srv = std::thread::spawn(move || {
                let (mut s, _) = l1.accept().unwrap();
                let _ = read_http_request_and_body(&mut s);
                let resp = format!("HTTP/1.1 {status} Err\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = s.write_all(resp.as_bytes());
            });
            let peer = LocalSendPeer {
                alias: "17 PRO".to_string(),
                ip: Ipv4Addr::LOCALHOST,
                port,
                protocol: LocalSendProtocol::Http,
                device_model: "iPhone".to_string(),
                device_type: "mobile".to_string(),
                fingerprint: "fpKnown".to_string(),
            };
            let outcome = execute_localsend_transfer_to_peer_classified(
                &peer,
                &files,
                None,
                &fp,
                &cancel_flag,
                &abort_slot,
                false,
                |_| {},
            );
            assert!(
                matches!(outcome, LocalSendDirectTransferOutcome::ProtocolOrSessionError(_)),
                "HTTP {status} must return ProtocolOrSessionError without LAN sweep"
            );
            srv.join().unwrap();
        }

        // 2. Closed unused loopback port -> NetworkUnreachable (permits fallback to LAN discovery)
        let closed_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = closed_listener.local_addr().unwrap().port();
        drop(closed_listener);
        let dead_peer = LocalSendPeer {
            alias: "Moved iPhone".to_string(),
            ip: Ipv4Addr::LOCALHOST,
            port: closed_port,
            protocol: LocalSendProtocol::Http,
            device_model: "iPhone".to_string(),
            device_type: "mobile".to_string(),
            fingerprint: "fpMoved".to_string(),
        };
        let mut emitted = Vec::new();
        let outcome_dead = execute_localsend_transfer_to_peer_classified(
            &dead_peer,
            &files,
            None,
            &fp,
            &cancel_flag,
            &abort_slot,
            false,
            |ev| emitted.push(ev),
        );
        assert!(matches!(
            outcome_dead,
            LocalSendDirectTransferOutcome::NetworkUnreachable {
                err: LocalSendTransportError::ConnectionRefused,
                ..
            }
        ));
        assert!(
            !emitted.iter().any(|e| matches!(e, LocalSendProgressEvent::Error { .. })),
            "emit_network_unreachable=false must suppress premature Error UI event before fallback scan"
        );
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn test_tahap303_speed_tracker_ema_mbps_kbps_eta_and_zero_div_guard() {
        let t0 = Instant::now();
        let mut tracker = LocalSendSpeedTracker::new_at(t0);

        // Zero elapsed & zero bytes must never panic or divide by zero
        let (s0, eta0) = tracker.record_at(0, 10_000_000, t0);
        assert_eq!(s0, 0);
        assert_eq!(eta0, None);
        assert_eq!(LocalSendSpeedTracker::compute_percent(0, 0), 100.0);

        // First sample at +100ms: 1_000_000 bytes => 10_000_000 B/s
        let t1 = t0 + Duration::from_millis(100);
        let (s1, eta1) = tracker.record_at(1_000_000, 10_000_000, t1);
        assert_eq!(s1, 10_000_000);
        assert_eq!(eta1, Some(1));

        // Second sample at +200ms: +2_000_000 bytes (20_000_000 B/s inst) => EMA = 0.25*20M + 0.75*10M = 12.5M
        let t2 = t1 + Duration::from_millis(100);
        let (s2, eta2) = tracker.record_at(3_000_000, 10_000_000, t2);
        assert!((12_400_000..=12_600_000).contains(&s2), "unexpected EMA speed: {s2}");
        assert_eq!(eta2, Some(1));

        // Completion clamps percent to 100.0 and ETA to Some(0)
        let t3 = t2 + Duration::from_millis(100);
        let (_s3, eta3) = tracker.record_at(10_000_000, 10_000_000, t3);
        assert_eq!(eta3, Some(0));
        assert_eq!(LocalSendSpeedTracker::compute_percent(10_000_000, 10_000_000), 100.0);
    }

    #[test]
    fn test_tahap303_progress_throttle_120ms_with_start_and_completion_bypass() {
        let t0 = Instant::now();
        // Start (bytes == 0) always emits even at dt == 0
        assert!(LocalSendSpeedTracker::should_emit_progress(t0, t0, 0, 1_000_000, false));
        // Mid-transfer < 120ms must be throttled
        assert!(!LocalSendSpeedTracker::should_emit_progress(
            t0,
            t0 + Duration::from_millis(40),
            500_000,
            1_000_000,
            false
        ));
        assert!(!LocalSendSpeedTracker::should_emit_progress(
            t0,
            t0 + Duration::from_millis(119),
            500_000,
            1_000_000,
            false
        ));
        // At >= 120ms emits cleanly
        assert!(LocalSendSpeedTracker::should_emit_progress(
            t0,
            t0 + Duration::from_millis(120),
            500_000,
            1_000_000,
            false
        ));
        // Completion (bytes >= total) bypasses 120ms throttle immediately
        assert!(LocalSendSpeedTracker::should_emit_progress(
            t0,
            t0 + Duration::from_millis(5),
            1_000_000,
            1_000_000,
            false
        ));
        // Explicit force bypass (file switch) always emits
        assert!(LocalSendSpeedTracker::should_emit_progress(
            t0,
            t0 + Duration::from_millis(1),
            128_000,
            1_000_000,
            true
        ));
    }

    #[cfg(windows)]
    fn run_custom_tls13_client_for_test(
        port: u16,
        use_p256: bool,
        send_empty_keyshare_first: bool,
        send_grease_and_pq: bool,
    ) -> Result<(String, bool), String> {
        use crate::rp_wifi_tls::{chacha20_poly1305_encrypt, x25519, x25519_public};
        use crate::win_cng::{sha256, AesGcmKey, EcdhP256KeyPair};

        let mut sock = TcpStream::connect(("127.0.0.1", port)).map_err(|e| format!("connect: {e}"))?;
        let _ = sock.set_nodelay(true);
        let _ = sock.set_read_timeout(Some(Duration::from_secs(5)));

        let mut rnd = [0u8; 32];
        crate::win_cng::fill_random(&mut rnd).unwrap();
        let sid = [0x42u8; 32];

        let mut x_priv = [0u8; 32];
        crate::win_cng::fill_random(&mut x_priv).unwrap();
        let x_pub = x25519_public(&x_priv);
        let p256_kp = if use_p256 {
            Some(EcdhP256KeyPair::generate()?)
        } else {
            None
        };

        let build_ch = |include_real_share: bool| -> Vec<u8> {
            let mut exts = Vec::new();
            // supported_versions (0x002b)
            exts.extend_from_slice(&[0x00, 0x2B, 0x00, 0x03, 0x02, 0x03, 0x04]);
            // supported_groups (0x000a)
            let mut sg = Vec::new();
            if send_grease_and_pq {
                sg.extend_from_slice(&[0x2A, 0x2A, 0x11, 0xEC]); // GREASE + X25519MLKEM768
            }
            if use_p256 {
                sg.extend_from_slice(&[0x00, 0x17]);
            } else {
                sg.extend_from_slice(&[0x00, 0x1D]);
            }
            exts.extend_from_slice(&[0x00, 0x0A]);
            exts.extend_from_slice(&((2 + sg.len()) as u16).to_be_bytes());
            exts.extend_from_slice(&(sg.len() as u16).to_be_bytes());
            exts.extend_from_slice(&sg);
            // sig algs (0x000d)
            exts.extend_from_slice(&[0x00, 0x0D, 0x00, 0x06, 0x00, 0x04, 0x04, 0x03, 0x08, 0x04]);
            // ALPN "http/1.1"
            exts.extend_from_slice(&[0x00, 0x10, 0x00, 0x0B, 0x00, 0x09, 0x08]);
            exts.extend_from_slice(b"http/1.1");
            // key_share (0x0033)
            let mut ks_entries = Vec::new();
            if send_grease_and_pq && !include_real_share {
                // Unknown PQ key_share to trigger HRR
                ks_entries.extend_from_slice(&[0x11, 0xEC, 0x00, 0x04, 0xDE, 0xAD, 0xBE, 0xEF]);
            }
            if include_real_share {
                if let Some(ref kp) = p256_kp {
                    let pk = kp.public_key_sec1();
                    ks_entries.extend_from_slice(&[0x00, 0x17]);
                    ks_entries.extend_from_slice(&(pk.len() as u16).to_be_bytes());
                    ks_entries.extend_from_slice(pk);
                } else {
                    ks_entries.extend_from_slice(&[0x00, 0x1D, 0x00, 0x20]);
                    ks_entries.extend_from_slice(&x_pub);
                }
            }
            exts.extend_from_slice(&[0x00, 0x33]);
            exts.extend_from_slice(&((2 + ks_entries.len()) as u16).to_be_bytes());
            exts.extend_from_slice(&(ks_entries.len() as u16).to_be_bytes());
            exts.extend_from_slice(&ks_entries);

            let mut body = Vec::new();
            body.extend_from_slice(&[0x03, 0x03]);
            body.extend_from_slice(&rnd);
            body.push(32);
            body.extend_from_slice(&sid);
            // Include GREASE + TLS_AES_128_GCM_SHA256
            body.extend_from_slice(&[0x00, 0x04, 0x0A, 0x0A, 0x13, 0x01]);
            body.extend_from_slice(&[0x01, 0x00]);
            body.extend_from_slice(&(exts.len() as u16).to_be_bytes());
            body.extend_from_slice(&exts);

            let mut hs = vec![0x01];
            let l = body.len();
            hs.extend_from_slice(&[((l >> 16) & 0xFF) as u8, ((l >> 8) & 0xFF) as u8, (l & 0xFF) as u8]);
            hs.extend_from_slice(&body);
            hs
        };

        fn send_rec(s: &mut TcpStream, rtype: u8, payload: &[u8]) {
            let mut w = vec![rtype, 0x03, 0x03];
            w.extend_from_slice(&(payload.len() as u16).to_be_bytes());
            w.extend_from_slice(payload);
            s.write_all(&w).unwrap();
        }
        fn read_rec(s: &mut TcpStream) -> (u8, [u8; 5], Vec<u8>) {
            let mut h = [0u8; 5];
            s.read_exact(&mut h).unwrap();
            let l = u16::from_be_bytes([h[3], h[4]]) as usize;
            let mut b = vec![0u8; l];
            s.read_exact(&mut b).unwrap();
            (h[0], h, b)
        }
        fn hkdf_x(sec: &[u8], lbl: &[u8], ctx: &[u8], len: usize) -> Vec<u8> {
            let fl = 6 + lbl.len();
            let mut info = Vec::new();
            info.extend_from_slice(&(len as u16).to_be_bytes());
            info.push(fl as u8);
            info.extend_from_slice(b"tls13 ");
            info.extend_from_slice(lbl);
            info.push(ctx.len() as u8);
            info.extend_from_slice(ctx);
            crate::win_cng::hmac_sha256_chunks(sec, &[&info, &[1u8]])[..len].to_vec()
        }

        let ch1 = build_ch(!send_empty_keyshare_first);
        send_rec(&mut sock, 0x16, &ch1);

        let mut transcript = Vec::new();
        let mut saw_hrr = false;
        let sh_hs = loop {
            let (rt, _, rec) = read_rec(&mut sock);
            if rt == 0x14 {
                continue;
            }
            assert_eq!(rt, 0x16);
            assert_eq!(rec[0], 0x02);
            if &rec[6..38]
                == [
                    0xCF, 0x21, 0xAD, 0x74, 0xE5, 0x9A, 0x61, 0x11, 0xBE, 0x1D, 0x8C, 0x02, 0x1E, 0x65,
                    0xB8, 0x91, 0xC2, 0xA2, 0x11, 0x16, 0x7A, 0xBB, 0x8C, 0x5E, 0x07, 0x9E, 0x09, 0xE2,
                    0xC8, 0xA8, 0x33, 0x9C,
                ]
            {
                saw_hrr = true;
                let ch1_h = sha256(&ch1);
                transcript.extend_from_slice(&[0xFE, 0x00, 0x00, 32]);
                transcript.extend_from_slice(&ch1_h);
                transcript.extend_from_slice(&rec);
                let ch2 = build_ch(true);
                send_rec(&mut sock, 0x16, &ch2);
                transcript.extend_from_slice(&ch2);
                continue;
            }
            if !saw_hrr {
                transcript.extend_from_slice(&ch1);
            }
            transcript.extend_from_slice(&rec);
            break rec;
        };

        // Extract server key_share from SH
        let sh_body = &sh_hs[4..];
        let sid_len = sh_body[34] as usize;
        let exts_off = 35 + sid_len + 3 + 2;
        let sh_exts = &sh_body[exts_off..];
        let mut ep = 0usize;
        let mut srv_kex: Vec<u8> = Vec::new();
        while ep + 4 <= sh_exts.len() {
            let et = u16::from_be_bytes([sh_exts[ep], sh_exts[ep + 1]]);
            let el = u16::from_be_bytes([sh_exts[ep + 2], sh_exts[ep + 3]]) as usize;
            ep += 4;
            if et == 0x0033 && el >= 4 {
                let kl = u16::from_be_bytes([sh_exts[ep + 2], sh_exts[ep + 3]]) as usize;
                srv_kex = sh_exts[ep + 4..ep + 4 + kl].to_vec();
            }
            ep += el;
        }
        let shared = if let Some(ref kp) = p256_kp {
            kp.agree_shared_secret(&srv_kex)?.to_vec()
        } else {
            let spub: [u8; 32] = srv_kex.try_into().map_err(|_| "bad x25519 share".to_string())?;
            x25519(&x_priv, &spub).to_vec()
        };

        let _ = chacha20_poly1305_encrypt; // keep clippy clean
        let zeros = [0u8; 32];
        let empty_h = sha256(b"");
        let early = crate::win_cng::hmac_sha256_chunks(&zeros, &[&zeros]);
        let d_early = hkdf_x(&early, b"derived", &empty_h, 32);
        let hs_sec = crate::win_cng::hmac_sha256_chunks(&d_early, &[&shared]);
        let hs_h = sha256(&transcript);
        let c_hs = hkdf_x(&hs_sec, b"c hs traffic", &hs_h, 32);
        let s_hs = hkdf_x(&hs_sec, b"s hs traffic", &hs_h, 32);
        let s_hs_key = AesGcmKey::new(&hkdf_x(&s_hs, b"key", b"", 16))?;
        let s_hs_iv: [u8; 12] = hkdf_x(&s_hs, b"iv", b"", 12).try_into().unwrap();
        let c_hs_key = AesGcmKey::new(&hkdf_x(&c_hs, b"key", b"", 16))?;
        let c_hs_iv: [u8; 12] = hkdf_x(&c_hs, b"iv", b"", 12).try_into().unwrap();

        let mut s_seq = 0u64;
        let mut srv_hs_buf = Vec::new();
        let mut cert_sha256 = String::new();
        loop {
            while srv_hs_buf.len() < 4
                || srv_hs_buf.len()
                    < 4 + (((srv_hs_buf[1] as usize) << 16)
                        | ((srv_hs_buf[2] as usize) << 8)
                        | (srv_hs_buf[3] as usize))
            {
                let (rt, rh, rp) = read_rec(&mut sock);
                if rt == 0x14 {
                    continue;
                }
                assert_eq!(rt, 0x17);
                let mut nonce = s_hs_iv;
                for (i, b) in s_seq.to_be_bytes().iter().enumerate() {
                    nonce[4 + i] ^= *b;
                }
                s_seq += 1;
                let sp = rp.len() - 16;
                let mut tag = [0u8; 16];
                tag.copy_from_slice(&rp[sp..]);
                let mut pt = s_hs_key.decrypt(&nonce, &rh, &rp[..sp], &tag)?;
                while pt.last() == Some(&0) {
                    pt.pop();
                }
                if pt.pop() == Some(0x16) {
                    srv_hs_buf.extend_from_slice(&pt);
                }
            }
            let mt = srv_hs_buf[0];
            let ml = ((srv_hs_buf[1] as usize) << 16)
                | ((srv_hs_buf[2] as usize) << 8)
                | (srv_hs_buf[3] as usize);
            let msg: Vec<u8> = srv_hs_buf.drain(..4 + ml).collect();
            if mt == 0x0b {
                let cder_len = ((msg[8] as usize) << 16) | ((msg[9] as usize) << 8) | (msg[10] as usize);
                let h = sha256(&msg[11..11 + cder_len]);
                cert_sha256 = h.iter().map(|b| format!("{b:02X}")).collect();
            }
            transcript.extend_from_slice(&msg);
            if mt == 0x14 {
                break;
            }
        }

        let sf_h = sha256(&transcript);
        let d_hs = hkdf_x(&hs_sec, b"derived", &empty_h, 32);
        let master = crate::win_cng::hmac_sha256_chunks(&d_hs, &[&zeros]);
        let c_ap = hkdf_x(&master, b"c ap traffic", &sf_h, 32);
        let s_ap = hkdf_x(&master, b"s ap traffic", &sf_h, 32);

        let cf_key = hkdf_x(&c_hs, b"finished", b"", 32);
        let cf_ver = crate::win_cng::hmac_sha256_chunks(&cf_key, &[&sf_h]);
        let mut cf_hs = vec![0x14, 0x00, 0x00, 32];
        cf_hs.extend_from_slice(&cf_ver);
        cf_hs.push(0x16);
        let cf_hdr = [0x17, 0x03, 0x03, ((cf_hs.len() + 16) >> 8) as u8, ((cf_hs.len() + 16) & 0xFF) as u8];
        let (ct, tag) = c_hs_key.encrypt(&c_hs_iv, &cf_hdr, &cf_hs)?;
        let mut wire = Vec::new();
        wire.extend_from_slice(&cf_hdr);
        wire.extend_from_slice(&ct);
        wire.extend_from_slice(&tag);
        sock.write_all(&wire).unwrap();

        let c_ap_key = AesGcmKey::new(&hkdf_x(&c_ap, b"key", b"", 16))?;
        let c_ap_iv: [u8; 12] = hkdf_x(&c_ap, b"iv", b"", 12).try_into().unwrap();
        let s_ap_key = AesGcmKey::new(&hkdf_x(&s_ap, b"key", b"", 16))?;
        let s_ap_iv: [u8; 12] = hkdf_x(&s_ap, b"iv", b"", 12).try_into().unwrap();

        // Send HTTP GET /api/localsend/v2/info over TLS 1.3 and verify 200 JSON contains matching fingerprint
        let mut http_req = b"GET /api/localsend/v2/info HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n".to_vec();
        http_req.push(0x17);
        let req_hdr = [0x17, 0x03, 0x03, ((http_req.len() + 16) >> 8) as u8, ((http_req.len() + 16) & 0xFF) as u8];
        let (rct, rtag) = c_ap_key.encrypt(&c_ap_iv, &req_hdr, &http_req)?;
        let mut rwire = Vec::new();
        rwire.extend_from_slice(&req_hdr);
        rwire.extend_from_slice(&rct);
        rwire.extend_from_slice(&rtag);
        sock.write_all(&rwire).unwrap();

        let (_, rh, rp) = read_rec(&mut sock);
        let sp = rp.len() - 16;
        let mut r_tag = [0u8; 16];
        r_tag.copy_from_slice(&rp[sp..]);
        let pt = s_ap_key.decrypt(&s_ap_iv, &rh, &rp[..sp], &r_tag)?;
        let resp_str = String::from_utf8_lossy(&pt);
        assert!(resp_str.contains("200 OK"), "expected 200 OK got: {resp_str}");
        assert!(
            resp_str.contains(&cert_sha256),
            "JSON fingerprint must match TLS 1.3 server Certificate DER SHA-256"
        );
        Ok((cert_sha256, saw_hrr))
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap303_tls13_server_x25519_and_ecdh_p256_handshake_with_cert_fingerprint_sync() {
        crate::connection::set_loopback_only_test_mode(true);
        let tmp_dir = std::env::temp_dir().join(format!("ls_t303_rx_tls_{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp_dir);
        let (tx, _rx) = mpsc::sync_channel(16);
        let mut handle = LocalSendReceiverHandle::start(
            LocalSendReceiverConfig {
                bind_addr: Ipv4Addr::LOCALHOST,
                port: 0,
                alias: "iPhone Link PC".to_string(),
                receive_dir: tmp_dir.clone(),
                quick_save: true,
                enable_multicast: false,
            },
            tx,
        )
        .unwrap();
        let port = handle.bound_port();
        let own_fp = generate_sender_fingerprint();

        // 1. X25519 1-RTT client (our native client)
        let cancel = AtomicBool::new(false);
        let abort = ActiveRequestAbortSlot::new();
        let (st, body) = native_transport::json_request(
            Ipv4Addr::LOCALHOST,
            port,
            LocalSendProtocol::Https,
            "GET",
            "/api/localsend/v2/info",
            None,
            2_000,
            2_000,
            &cancel,
            &abort,
        )
        .unwrap();
        assert_eq!(st, 200);
        let info_v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(info_v["fingerprint"].as_str(), Some(own_fp.as_str()));

        // 2. ECDH P-256 (secp256r1) 1-RTT client
        let (fp_p256, saw_hrr) = run_custom_tls13_client_for_test(port, true, false, true).unwrap();
        assert!(!saw_hrr);
        assert_eq!(fp_p256, own_fp);

        handle.stop();
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap303_tls13_server_hello_retry_request_and_grease_skip() {
        crate::connection::set_loopback_only_test_mode(true);
        let tmp_dir = std::env::temp_dir().join(format!("ls_t303_rx_hrr_{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp_dir);
        let (tx, _rx) = mpsc::sync_channel(16);
        let mut handle = LocalSendReceiverHandle::start(
            LocalSendReceiverConfig {
                bind_addr: Ipv4Addr::LOCALHOST,
                port: 0,
                alias: "iPhone Link PC".to_string(),
                receive_dir: tmp_dir.clone(),
                quick_save: true,
                enable_multicast: false,
            },
            tx,
        )
        .unwrap();
        let port = handle.bound_port();
        let own_fp = generate_sender_fingerprint();

        let (cert_fp, saw_hrr) = run_custom_tls13_client_for_test(port, false, true, true).unwrap();
        assert!(saw_hrr, "server must issue RFC 8446 HelloRetryRequest when CH1 only sends unknown PQ key_share");
        assert_eq!(cert_fp, own_fp);

        handle.stop();
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap303_receiver_first_byte_peek_serves_tls_and_plain_http_info_register() {
        crate::connection::set_loopback_only_test_mode(true);
        let tmp_dir = std::env::temp_dir().join(format!("ls_t303_rx_peek_{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp_dir);
        let (tx, _rx) = mpsc::sync_channel(16);
        let mut handle = LocalSendReceiverHandle::start(
            LocalSendReceiverConfig {
                bind_addr: Ipv4Addr::LOCALHOST,
                port: 0,
                alias: "iPhone Link PC".to_string(),
                receive_dir: tmp_dir.clone(),
                quick_save: true,
                enable_multicast: false,
            },
            tx,
        )
        .unwrap();
        let port = handle.bound_port();
        let cancel = AtomicBool::new(false);
        let abort = ActiveRequestAbortSlot::new();
        let reg_body = serde_json::to_vec(&build_sender_info_json(
            "remotePhoneFp123",
            LocalSendProtocol::Http,
            None,
        ))
        .unwrap();

        // Plain HTTP POST /register + GET /info
        let (s_http, b_http) = native_transport::json_request(
            Ipv4Addr::LOCALHOST,
            port,
            LocalSendProtocol::Http,
            "POST",
            "/api/localsend/v2/register",
            Some(&reg_body),
            2_000,
            2_000,
            &cancel,
            &abort,
        )
        .unwrap();
        assert_eq!(s_http, 200);
        let v_http: Value = serde_json::from_slice(&b_http).unwrap();
        assert_eq!(v_http["alias"].as_str(), Some("iPhone Link PC"));

        // HTTPS POST /register on exact same TCP port
        let (s_https, b_https) = native_transport::json_request(
            Ipv4Addr::LOCALHOST,
            port,
            LocalSendProtocol::Https,
            "POST",
            "/api/localsend/v2/register",
            Some(&reg_body),
            2_000,
            2_000,
            &cancel,
            &abort,
        )
        .unwrap();
        assert_eq!(s_https, 200);
        let v_https: Value = serde_json::from_slice(&b_https).unwrap();
        assert_eq!(v_https["fingerprint"].as_str(), Some(generate_sender_fingerprint().as_str()));

        // Remote peer was cached into passive radar
        let cached = handle.cached_peers();
        assert_eq!(cached.len(), 1);
        assert_eq!(cached[0].fingerprint, "remotePhoneFp123");

        handle.stop();
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap303_receiver_prepare_upload_accept_reject_403_busy_409_and_quick_save() {
        crate::connection::set_loopback_only_test_mode(true);
        let tmp_dir = std::env::temp_dir().join(format!("ls_t303_rx_prep_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        let _ = fs::create_dir_all(&tmp_dir);
        let (tx, rx) = mpsc::sync_channel(32);
        let mut handle = LocalSendReceiverHandle::start(
            LocalSendReceiverConfig {
                bind_addr: Ipv4Addr::LOCALHOST,
                port: 0,
                alias: "iPhone Link PC".to_string(),
                receive_dir: tmp_dir.clone(),
                quick_save: false,
                enable_multicast: false,
            },
            tx,
        )
        .unwrap();
        let port = handle.bound_port();
        let prep_payload = br#"{"info":{"alias":"17 PRO","version":"2.1","deviceModel":"iPhone","deviceType":"mobile","fingerprint":"fp17pro","port":53317,"protocol":"https"},"files":{"f1":{"id":"f1","fileName":"photo.jpg","size":5,"fileType":"image/jpeg"}}}"#;

        // 1. Standard mode (Quick Save OFF): Reject -> 403
        let j_rej = std::thread::spawn(move || {
            let cancel = AtomicBool::new(false);
            let abort = ActiveRequestAbortSlot::new();
            native_transport::json_request(
                Ipv4Addr::LOCALHOST,
                port,
                LocalSendProtocol::Https,
                "POST",
                "/api/localsend/v2/prepare-upload",
                Some(prep_payload),
                2_000,
                10_000,
                &cancel,
                &abort,
            )
            .unwrap()
        });
        let mut got_sid = String::new();
        while let Ok(ev) = rx.recv_timeout(Duration::from_secs(3)) {
            if let LocalSendProgressEvent::IncomingOffer { session_id, peer_alias, .. } = ev {
                assert_eq!(peer_alias, "17 PRO");
                got_sid = session_id;
                break;
            }
        }
        assert!(!got_sid.is_empty());
        handle.respond_to_offer(&got_sid, false);
        assert_eq!(j_rej.join().unwrap().0, 403);

        // 2. Accept -> 200, concurrent second prepare -> 409 Conflict
        let j_acc = std::thread::spawn(move || {
            let cancel = AtomicBool::new(false);
            let abort = ActiveRequestAbortSlot::new();
            native_transport::json_request(
                Ipv4Addr::LOCALHOST,
                port,
                LocalSendProtocol::Https,
                "POST",
                "/api/localsend/v2/prepare-upload",
                Some(prep_payload),
                2_000,
                10_000,
                &cancel,
                &abort,
            )
            .unwrap()
        });
        let mut sid_acc = String::new();
        while let Ok(ev) = rx.recv_timeout(Duration::from_secs(3)) {
            if let LocalSendProgressEvent::IncomingOffer { session_id, .. } = ev {
                sid_acc = session_id;
                break;
            }
        }
        assert!(!sid_acc.is_empty());
        // Concurrent second session before first finishes -> 409 Conflict
        let (st_409, _) = native_transport::json_request(
            Ipv4Addr::LOCALHOST,
            port,
            LocalSendProtocol::Http,
            "POST",
            "/api/localsend/v2/prepare-upload",
            Some(prep_payload),
            2_000,
            2_000,
            &AtomicBool::new(false),
            &ActiveRequestAbortSlot::new(),
        )
        .unwrap();
        assert_eq!(st_409, 409);

        handle.respond_to_offer(&sid_acc, true);
        let (st_200, _) = j_acc.join().unwrap();
        assert_eq!(st_200, 200);
        handle.cancel_active_receive();

        // 3. Quick Save ON -> instant 200 without user click
        handle.update_config(tmp_dir.clone(), true);
        let (st_qs, _) = native_transport::json_request(
            Ipv4Addr::LOCALHOST,
            port,
            LocalSendProtocol::Https,
            "POST",
            "/api/localsend/v2/prepare-upload",
            Some(prep_payload),
            2_000,
            2_000,
            &AtomicBool::new(false),
            &ActiveRequestAbortSlot::new(),
        )
        .unwrap();
        assert_eq!(st_qs, 200);

        handle.stop();
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap303_receiver_streaming_upload_content_length_and_chunked_atomic_part_rename() {
        crate::connection::set_loopback_only_test_mode(true);
        let tmp_dir = std::env::temp_dir().join(format!("ls_t303_rx_up_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        let _ = fs::create_dir_all(&tmp_dir);

        let src_dir = tmp_dir.join("src");
        let dst_dir = tmp_dir.join("dst");
        let _ = fs::create_dir_all(&src_dir);
        let _ = fs::create_dir_all(&dst_dir);

        let f1_src = src_dir.join("clip1.bin");
        let f2_src = src_dir.join("clip2.bin");
        let payload1: Vec<u8> = (0..300_000usize).map(|i| (i % 251) as u8).collect();
        let payload2: Vec<u8> = (0..180_000usize).map(|i| ((i * 7) % 251) as u8).collect();
        fs::write(&f1_src, &payload1).unwrap();
        fs::write(&f2_src, &payload2).unwrap();

        let (tx, rx) = mpsc::sync_channel(128);
        let mut handle = LocalSendReceiverHandle::start(
            LocalSendReceiverConfig {
                bind_addr: Ipv4Addr::LOCALHOST,
                port: 0,
                alias: "iPhone Link PC".to_string(),
                receive_dir: dst_dir.clone(),
                quick_save: true,
                enable_multicast: false,
            },
            tx,
        )
        .unwrap();
        let port = handle.bound_port();

        // 1. End-to-end Sender (HTTPS TLS 1.3) -> Receiver multi-file streaming
        let files = collect_drop_files(&[f1_src, f2_src]).unwrap();
        let rx_peer = LocalSendPeer {
            alias: "iPhone Link PC".to_string(),
            ip: Ipv4Addr::LOCALHOST,
            port,
            protocol: LocalSendProtocol::Https,
            device_model: "Windows".to_string(),
            device_type: "desktop".to_string(),
            fingerprint: generate_sender_fingerprint(),
        };
        let (stx, _srx) = mpsc::sync_channel(32);
        execute_localsend_transfer_to_peer(
            &rx_peer,
            &files,
            None,
            "senderFpExtern123",
            &AtomicBool::new(false),
            &ActiveRequestAbortSlot::new(),
            |ev| {
                let _ = stx.try_send(ev);
            },
        )
        .unwrap();

        let mut recv_done_count = 0usize;
        let mut saw_receiving_pct = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                LocalSendProgressEvent::Receiving(p) => {
                    if p.percent > 0.0 {
                        saw_receiving_pct = true;
                    }
                }
                LocalSendProgressEvent::ReceiveDone {
                    files_received,
                    total_bytes,
                    ..
                } => {
                    recv_done_count += 1;
                    assert_eq!(files_received, 2);
                    assert_eq!(total_bytes as usize, payload1.len() + payload2.len());
                }
                _ => {}
            }
        }
        assert!(saw_receiving_pct);
        assert_eq!(recv_done_count, 1);
        assert_eq!(fs::read(dst_dir.join("clip1.bin")).unwrap(), payload1);
        assert_eq!(fs::read(dst_dir.join("clip2.bin")).unwrap(), payload2);

        // 2. Parallel multi-file + Transfer-Encoding: chunked + Expect: 100-continue test
        let prep_two = br#"{"info":{"alias":"17 PRO","version":"2.1","deviceModel":"iPhone","deviceType":"mobile","fingerprint":"fpP2","port":53317,"protocol":"http"},"files":{"a":{"id":"a","fileName":"chunked_a.txt","size":11,"fileType":"text/plain"},"b":{"id":"b","fileName":"chunked_b.txt","size":9,"fileType":"text/plain"}}}"#;
        let (st_p, body_p) = native_transport::json_request(
            Ipv4Addr::LOCALHOST,
            port,
            LocalSendProtocol::Http,
            "POST",
            "/api/localsend/v2/prepare-upload",
            Some(prep_two),
            2_000,
            2_000,
            &AtomicBool::new(false),
            &ActiveRequestAbortSlot::new(),
        )
        .unwrap();
        assert_eq!(st_p, 200);
        let pj: Value = serde_json::from_slice(&body_p).unwrap();
        let sid = pj["sessionId"].as_str().unwrap().to_string();
        let tok_a = pj["files"]["a"].as_str().unwrap().to_string();
        let tok_b = pj["files"]["b"].as_str().unwrap().to_string();

        // Start file 'a' on socket 1, complete 'b' on socket 2 first -> ReceiveDone must wait until 'a' ALSO finishes!
        let mut s_a = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let req_a_head = format!(
            "POST /api/localsend/v2/upload?sessionId={}&fileId=a&token={} HTTP/1.1\r\nHost: 127.0.0.1\r\nExpect: 100-continue\r\nTransfer-Encoding: chunked\r\n\r\n",
            encode_query_component(&sid),
            encode_query_component(&tok_a)
        );
        s_a.write_all(req_a_head.as_bytes()).unwrap();
        let mut cont_buf = [0u8; 64];
        let n_cont = s_a.read(&mut cont_buf).unwrap();
        assert!(String::from_utf8_lossy(&cont_buf[..n_cont]).contains("100 Continue"));

        let mut s_b = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let req_b = format!(
            "POST /api/localsend/v2/upload?sessionId={}&fileId=b&token={} HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\n\r\n9\r\nparallelB\r\n0\r\n\r\n",
            encode_query_component(&sid),
            encode_query_component(&tok_b)
        );
        s_b.write_all(req_b.as_bytes()).unwrap();
        let mut resp_b = String::new();
        s_b.read_to_string(&mut resp_b).unwrap();
        assert!(resp_b.contains("200 OK"));

        // Verify ReceiveDone has NOT fired yet while 'a' is still uploading
        while let Ok(ev) = rx.try_recv() {
            assert!(
                !matches!(ev, LocalSendProgressEvent::ReceiveDone { .. }),
                "ReceiveDone must NOT fire before all parallel files complete!"
            );
        }

        // Now finish chunked body on socket 'a'
        s_a.write_all(b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n").unwrap();
        let mut resp_a = String::new();
        s_a.read_to_string(&mut resp_a).unwrap();
        assert!(resp_a.contains("200 OK"));

        let mut saw_two_done = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok(LocalSendProgressEvent::ReceiveDone { files_received, .. }) =
                rx.recv_timeout(Duration::from_millis(100))
            {
                assert_eq!(files_received, 2);
                saw_two_done = true;
                break;
            }
        }
        assert!(saw_two_done);
        assert_eq!(fs::read_to_string(dst_dir.join("chunked_a.txt")).unwrap(), "hello world");
        assert_eq!(fs::read_to_string(dst_dir.join("chunked_b.txt")).unwrap(), "parallelB");

        // Ensure zero `.ipl_part.` temporary files remain
        let leftover_parts: Vec<_> = fs::read_dir(&dst_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".ipl_part."))
            .collect();
        assert!(leftover_parts.is_empty(), "zero .ipl_part.* temp files must remain");

        handle.stop();
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap303_receiver_cancel_and_disconnect_cleans_up_part_file_without_leak() {
        crate::connection::set_loopback_only_test_mode(true);
        let tmp_dir = std::env::temp_dir().join(format!("ls_t303_rx_cancel_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        let _ = fs::create_dir_all(&tmp_dir);
        let (tx, rx) = mpsc::sync_channel(32);
        let mut handle = LocalSendReceiverHandle::start(
            LocalSendReceiverConfig {
                bind_addr: Ipv4Addr::LOCALHOST,
                port: 0,
                alias: "iPhone Link PC".to_string(),
                receive_dir: tmp_dir.clone(),
                quick_save: true,
                enable_multicast: false,
            },
            tx,
        )
        .unwrap();
        let port = handle.bound_port();

        // 1. Start upload claiming Content-Length: 10000, send only 100 bytes, then drop TCP socket abruptly
        let prep_p = br#"{"info":{"alias":"17 PRO","version":"2.1","deviceModel":"iPhone","deviceType":"mobile","fingerprint":"fpAbort","port":53317,"protocol":"http"},"files":{"x":{"id":"x","fileName":"aborted.mp4","size":10000,"fileType":"video/mp4"}}}"#;
        let (st, bp) = native_transport::json_request(
            Ipv4Addr::LOCALHOST,
            port,
            LocalSendProtocol::Http,
            "POST",
            "/api/localsend/v2/prepare-upload",
            Some(prep_p),
            2_000,
            2_000,
            &AtomicBool::new(false),
            &ActiveRequestAbortSlot::new(),
        )
        .unwrap();
        assert_eq!(st, 200);
        let v: Value = serde_json::from_slice(&bp).unwrap();
        let sid = v["sessionId"].as_str().unwrap().to_string();
        let tok = v["files"]["x"].as_str().unwrap().to_string();

        {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let head = format!(
                "POST /api/localsend/v2/upload?sessionId={sid}&fileId=x&token={tok} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 10000\r\n\r\n"
            );
            s.write_all(head.as_bytes()).unwrap();
            s.write_all(&[0x55u8; 100]).unwrap();
            s.flush().unwrap();
        }
        std::thread::sleep(Duration::from_millis(250));
        assert!(!tmp_dir.join("aborted.mp4").exists());
        let parts_after_drop: Vec<_> = fs::read_dir(&tmp_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".ipl_part."))
            .collect();
        assert!(parts_after_drop.is_empty());

        // 2. Zero-body POST /cancel?sessionId=... completes immediately without waiting for EOF!
        let (st2, bp2) = native_transport::json_request(
            Ipv4Addr::LOCALHOST,
            port,
            LocalSendProtocol::Http,
            "POST",
            "/api/localsend/v2/prepare-upload",
            Some(prep_p),
            2_000,
            2_000,
            &AtomicBool::new(false),
            &ActiveRequestAbortSlot::new(),
        )
        .unwrap();
        assert_eq!(st2, 200);
        let v2: Value = serde_json::from_slice(&bp2).unwrap();
        let sid2 = v2["sessionId"].as_str().unwrap().to_string();

        let mut sc = TcpStream::connect(("127.0.0.1", port)).unwrap();
        sc.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        // Deliberately NO Content-Length header on POST /cancel!
        let cancel_req = format!("POST /api/localsend/v2/cancel?sessionId={sid2} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        sc.write_all(cancel_req.as_bytes()).unwrap();
        let mut cresp = String::new();
        sc.read_to_string(&mut cresp).unwrap();
        assert!(cresp.contains("200 OK"));

        let mut saw_cancel_ev = false;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, LocalSendProgressEvent::Cancelled { .. }) {
                saw_cancel_ev = true;
            }
        }
        assert!(saw_cancel_ev);

        handle.stop();
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn test_tahap303_filename_sanitizer_blocks_traversal_reserved_windows_names_and_auto_renames() {
        assert!(sanitize_incoming_relative_file_name("../evil.exe").is_err());
        assert!(sanitize_incoming_relative_file_name("sub/../../evil.exe").is_err());
        assert!(sanitize_incoming_relative_file_name("//server/share/evil.txt").is_err());
        let mut drive_like = String::from("C");
        drive_like.push(':');
        drive_like.push_str("/Windows/System32/cmd.exe");
        assert!(sanitize_incoming_relative_file_name(&drive_like).is_err());

        // Windows reserved names prefixed with '_'
        assert_eq!(sanitize_incoming_relative_file_name("CON").unwrap(), "_CON");
        assert_eq!(sanitize_incoming_relative_file_name("nul.txt").unwrap(), "_nul.txt");
        assert_eq!(sanitize_incoming_relative_file_name("COM9.jpg").unwrap(), "_COM9.jpg");

        // Illegal chars & trailing dots/spaces replaced safely
        assert_eq!(
            sanitize_incoming_relative_file_name("Album 1/photo<>:\"*.jpg . ").unwrap(),
            "Album 1/photo_____.jpg"
        );

        // Long filename capped <= 180 chars preserving extension
        let long_stem = "a".repeat(220);
        let long_clean = sanitize_incoming_relative_file_name(&format!("{long_stem}.heic")).unwrap();
        assert!(long_clean.chars().count() <= 180);
        assert!(long_clean.ends_with(".heic"));

        // Auto-rename collision avoidance + atomic `.ipl_part.` never overwrites existing file
        let tmp_dir = std::env::temp_dir().join(format!("ls_t303_rename_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        let _ = fs::create_dir_all(&tmp_dir);
        fs::write(tmp_dir.join("foto.jpg"), b"original").unwrap();
        fs::write(tmp_dir.join("foto (1).jpg"), b"second").unwrap();

        let (tx, _rx) = mpsc::sync_channel(16);
        let mut handle = LocalSendReceiverHandle::start(
            LocalSendReceiverConfig {
                bind_addr: Ipv4Addr::LOCALHOST,
                port: 0,
                alias: "iPhone Link PC".to_string(),
                receive_dir: tmp_dir.clone(),
                quick_save: true,
                enable_multicast: false,
            },
            tx,
        )
        .unwrap();
        crate::connection::set_loopback_only_test_mode(true);
        let prep = br#"{"info":{"alias":"17 PRO","version":"2.1","deviceModel":"iPhone","deviceType":"mobile","fingerprint":"fpRen","port":53317,"protocol":"http"},"files":{"1":{"id":"1","fileName":"foto.jpg","size":3,"fileType":"image/jpeg"}}}"#;
        let (st, bp) = native_transport::json_request(
            Ipv4Addr::LOCALHOST,
            handle.bound_port(),
            LocalSendProtocol::Http,
            "POST",
            "/api/localsend/v2/prepare-upload",
            Some(prep),
            2_000,
            2_000,
            &AtomicBool::new(false),
            &ActiveRequestAbortSlot::new(),
        )
        .unwrap();
        assert_eq!(st, 200);
        let v: Value = serde_json::from_slice(&bp).unwrap();
        let sid = v["sessionId"].as_str().unwrap();
        let tok = v["files"]["1"].as_str().unwrap();
        let mut s = TcpStream::connect(("127.0.0.1", handle.bound_port())).unwrap();
        let up_req = format!(
            "POST /api/localsend/v2/upload?sessionId={sid}&fileId=1&token={tok} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 3\r\n\r\nnew"
        );
        s.write_all(up_req.as_bytes()).unwrap();
        let mut r = String::new();
        s.read_to_string(&mut r).unwrap();
        assert!(r.contains("200 OK"));

        assert_eq!(fs::read(tmp_dir.join("foto.jpg")).unwrap(), b"original");
        assert_eq!(fs::read(tmp_dir.join("foto (1).jpg")).unwrap(), b"second");
        assert_eq!(fs::read(tmp_dir.join("foto (2).jpg")).unwrap(), b"new");

        handle.stop();
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn test_tahap303_receiver_port_conflict_addr_in_use_returns_graceful_status() {
        let holder = TcpListener::bind("127.0.0.1:0").unwrap();
        let occupied_port = holder.local_addr().unwrap().port();
        let (tx, rx) = mpsc::sync_channel(16);
        let tmp_dir = std::env::temp_dir().join(format!("ls_t303_port_{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp_dir);

        // Occupied port returns clean PortInUse without panic
        let res = LocalSendReceiverHandle::start(
            LocalSendReceiverConfig {
                bind_addr: Ipv4Addr::LOCALHOST,
                port: occupied_port,
                alias: "iPhone Link PC".to_string(),
                receive_dir: tmp_dir.clone(),
                quick_save: false,
                enable_multicast: false,
            },
            tx.clone(),
        );
        assert!(matches!(res, Err(LocalSendReceiverStatus::PortInUse { port }) if port == occupied_port));
        let ev = rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(matches!(
            ev,
            LocalSendProgressEvent::ReceiverStatusChanged(LocalSendReceiverStatus::PortInUse { port }) if port == occupied_port
        ));

        // Release holder and verify rapid OFF -> ON toggle rebinds exact same port cleanly
        drop(holder);
        let mut h1 = LocalSendReceiverHandle::start(
            LocalSendReceiverConfig {
                bind_addr: Ipv4Addr::LOCALHOST,
                port: occupied_port,
                alias: "iPhone Link PC".to_string(),
                receive_dir: tmp_dir.clone(),
                quick_save: false,
                enable_multicast: false,
            },
            tx.clone(),
        )
        .unwrap();
        h1.stop();

        let mut h2 = LocalSendReceiverHandle::start(
            LocalSendReceiverConfig {
                bind_addr: Ipv4Addr::LOCALHOST,
                port: occupied_port,
                alias: "iPhone Link PC".to_string(),
                receive_dir: tmp_dir.clone(),
                quick_save: false,
                enable_multicast: false,
            },
            tx,
        )
        .expect("port must be released synchronously before stop() returns");
        assert_eq!(h2.bound_port(), occupied_port);
        h2.stop();
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn test_tahap303_multicast_announce_responder_replies_with_announce_false_and_caches_peer() {
        crate::connection::set_loopback_only_test_mode(true);
        let own_fp = generate_sender_fingerprint();
        let announce_true = br#"{"alias":"17 PRO","version":"2.1","deviceModel":"iPhone","deviceType":"mobile","fingerprint":"peerIphone17Fp","port":53317,"protocol":"https","announce":true}"#;
        let (peer, reply_bytes) = handle_multicast_announce_packet(
            announce_true,
            Ipv4Addr::new(192, 168, 50, 17),
            &own_fp,
            "iPhone Link PC",
            53317,
        )
        .expect("announce:true from remote iPhone must elicit reply");
        assert_eq!(peer.alias, "17 PRO");
        assert_eq!(peer.fingerprint, "peerIphone17Fp");
        let reply_json: Value = serde_json::from_slice(&reply_bytes).unwrap();
        assert_eq!(reply_json["announce"].as_bool(), Some(false));
        assert_eq!(reply_json["fingerprint"].as_str(), Some(own_fp.as_str()));
        assert_eq!(reply_json["alias"].as_str(), Some("iPhone Link PC"));

        // announce:false must NOT trigger another multicast reply (prevents broadcast storm)
        let announce_false = br#"{"alias":"17 PRO","version":"2.1","deviceModel":"iPhone","deviceType":"mobile","fingerprint":"peerIphone17Fp","port":53317,"protocol":"https","announce":false}"#;
        assert!(handle_multicast_announce_packet(
            announce_false,
            Ipv4Addr::new(192, 168, 50, 17),
            &own_fp,
            "iPhone Link PC",
            53317,
        )
        .is_none());

        // Self-echo (matching own_fingerprint) must be ignored
        let self_echo = serde_json::to_vec(&build_sender_info_json_with_alias_port(
            "iPhone Link PC",
            &own_fp,
            53317,
            LocalSendProtocol::Https,
            Some(true),
        ))
        .unwrap();
        assert!(handle_multicast_announce_packet(
            &self_echo,
            Ipv4Addr::new(192, 168, 50, 2),
            &own_fp,
            "iPhone Link PC",
            53317,
        )
        .is_none());
    }
}
