//! Pure-Rust iOS device communication library (`idevice = 0.1.68` compatible API).

pub mod provider;
pub mod remote_xpc;
pub mod services;
pub mod tcp;
pub mod tls;
pub mod tss;
pub mod tunnel;
pub mod usbmuxd;
pub mod win_http;

pub use services::*;

use std::future::Future;
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tracing::debug;

pub trait ReadWrite: AsyncRead + AsyncWrite + Unpin + Send + Sync + std::fmt::Debug {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + Sync + std::fmt::Debug> ReadWrite for T {}

#[derive(Debug)]
pub enum IdeviceError {
    Io(io::Error),
    Plist(plist::Error),
    Json(serde_json::Error),
    NoEstablishedConnection,
    DeviceNotFound,
    PairingRecordNotFound,
    UnexpectedResponse(String),
    ServiceNotFound(String),
    UnknownErrorType(String),
    Usbmuxd(String),
    InvalidHost,
}

impl std::fmt::Display for IdeviceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Plist(e) => write!(f, "Plist error: {e}"),
            Self::Json(e) => write!(f, "JSON error: {e}"),
            Self::NoEstablishedConnection => write!(f, "No established device connection"),
            Self::DeviceNotFound => write!(f, "Device not found"),
            Self::PairingRecordNotFound => write!(f, "Pairing record not found"),
            Self::UnexpectedResponse(s) => write!(f, "Unexpected response: {s}"),
            Self::ServiceNotFound(s) => write!(f, "Service not found: {s}"),
            Self::UnknownErrorType(s) => write!(f, "Device error: {s}"),
            Self::Usbmuxd(s) => write!(f, "usbmuxd error: {s}"),
            Self::InvalidHost => write!(f, "Invalid host/IP address"),
        }
    }
}

impl std::error::Error for IdeviceError {}

impl From<io::Error> for IdeviceError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<plist::Error> for IdeviceError {
    fn from(e: plist::Error) -> Self {
        Self::Plist(e)
    }
}

impl From<serde_json::Error> for IdeviceError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

impl From<std::net::AddrParseError> for IdeviceError {
    fn from(_: std::net::AddrParseError) -> Self {
        Self::InvalidHost
    }
}

#[derive(Debug)]
pub struct Idevice {
    pub socket: Option<Box<dyn ReadWrite>>,
    pub label: String,
    pub udid: Option<String>,
}

impl Idevice {
    pub fn new(socket: Box<dyn ReadWrite>, label: impl Into<String>) -> Self {
        Self {
            socket: Some(socket),
            label: label.into(),
            udid: None,
        }
    }

    pub fn set_udid(&mut self, udid: String) {
        self.udid = Some(udid);
    }

    pub async fn send_plist(&mut self, message: plist::Value) -> Result<(), IdeviceError> {
        let Some(socket) = &mut self.socket else {
            return Err(IdeviceError::NoEstablishedConnection);
        };
        let bytes = plist::to_bytes_xml(&message)?;
        let len = bytes.len() as u32;
        debug!("Sending plist ({len} bytes)");
        socket.write_all(&len.to_be_bytes()).await?;
        socket.write_all(&bytes).await?;
        socket.flush().await?;
        Ok(())
    }

    pub async fn read_plist_value(&mut self) -> Result<plist::Value, IdeviceError> {
        let Some(socket) = &mut self.socket else {
            return Err(IdeviceError::NoEstablishedConnection);
        };
        let mut len_buf = [0u8; 4];
        socket.read_exact(&mut len_buf).await?;
        let len = u32::from_be_bytes(len_buf) as usize;
        if len > 16 * 1024 * 1024 {
            return Err(IdeviceError::UnexpectedResponse(format!(
                "plist frame too large: {len}"
            )));
        }
        let mut buf = vec![0u8; len];
        socket.read_exact(&mut buf).await?;
        Ok(plist::from_bytes(&buf)?)
    }

    pub async fn read_plist(&mut self) -> Result<plist::Dictionary, IdeviceError> {
        let val = self.read_plist_value().await?;
        let dict = val
            .into_dictionary()
            .ok_or_else(|| IdeviceError::UnexpectedResponse("expected plist dictionary".into()))?;
        if let Some(err_val) = dict.get("Error") {
            let msg = match err_val {
                plist::Value::String(s) => s.clone(),
                plist::Value::Integer(i) => i.to_string(),
                _ => "DeviceError".to_string(),
            };
            return Err(IdeviceError::UnknownErrorType(msg));
        }
        Ok(dict)
    }

    pub async fn send_raw(&mut self, data: &[u8]) -> Result<(), IdeviceError> {
        let Some(socket) = &mut self.socket else {
            return Err(IdeviceError::NoEstablishedConnection);
        };
        socket.write_all(data).await?;
        socket.flush().await?;
        Ok(())
    }

    pub async fn read_raw(&mut self, len: usize) -> Result<Vec<u8>, IdeviceError> {
        let Some(socket) = &mut self.socket else {
            return Err(IdeviceError::NoEstablishedConnection);
        };
        let mut buf = vec![0u8; len];
        socket.read_exact(&mut buf).await?;
        Ok(buf)
    }

    pub async fn read_any(&mut self, max_size: u32) -> Result<Vec<u8>, IdeviceError> {
        let Some(socket) = &mut self.socket else {
            return Err(IdeviceError::NoEstablishedConnection);
        };
        let mut buf = vec![0u8; max_size as usize];
        let n = socket.read(&mut buf).await?;
        buf.truncate(n);
        Ok(buf)
    }

    pub async fn rsd_checkin(&mut self) -> Result<(), IdeviceError> {
        let mut req = plist::Dictionary::new();
        req.insert("Label".into(), plist::Value::String(self.label.clone()));
        req.insert("ProtocolVersion".into(), plist::Value::String("2".into()));
        req.insert("Request".into(), plist::Value::String("RSDCheckin".into()));
        self.send_plist(plist::Value::Dictionary(req)).await?;
        let _ = self.read_plist().await?;
        Ok(())
    }
}

pub trait IdeviceService: Sized {
    fn service_name() -> std::borrow::Cow<'static, str>;

    fn connect(
        provider: &dyn provider::IdeviceProvider,
    ) -> impl Future<Output = Result<Self, IdeviceError>> + Send {
        async move {
            let mut lockdown = lockdown::LockdownClient::connect(provider).await?;
            let pairing_opt = provider.get_pairing_file().await.ok();
            if let Some(ref pairing) = pairing_opt {
                let _ = lockdown.start_session(pairing).await;
            }
            let udid = lockdown
                .get_value(Some("UniqueDeviceID"), None)
                .await
                .ok()
                .and_then(|v| v.as_string().map(str::to_string));
            let (port, ssl) = lockdown.start_service(Self::service_name()).await?;
            let mut idevice = provider.connect(port).await?;
            if ssl {
                if let Some(ref pairing) = pairing_opt {
                    if let Some(raw_sock) = idevice.socket.take() {
                        idevice.socket = Some(crate::tls::upgrade_client_tls(raw_sock, pairing).await?);
                    }
                }
            }
            if let Some(u) = udid {
                idevice.set_udid(u);
            }
            Self::from_stream(idevice).await
        }
    }

    fn from_stream(idevice: Idevice) -> impl Future<Output = Result<Self, IdeviceError>> + Send;
    fn get_socket(&mut self) -> Option<&mut Box<dyn ReadWrite>>;
}

pub trait RsdService: Sized {
    fn rsd_service_name() -> std::borrow::Cow<'static, str>;

    fn from_stream(
        stream: Box<dyn ReadWrite>,
    ) -> impl Future<Output = Result<Self, IdeviceError>> + Send;

    fn connect_rsd(
        provider: &mut impl provider::RsdProvider,
        handshake: &mut rsd::RsdHandshake,
    ) -> impl Future<Output = Result<Self, IdeviceError>> + Send {
        async move {
            let svc_name = Self::rsd_service_name();
            let entry = handshake
                .services
                .get(svc_name.as_ref())
                .ok_or_else(|| IdeviceError::ServiceNotFound(svc_name.to_string()))?;
            let port = entry.port;
            let stream = provider.connect_to_service_port(port).await?;
            Self::from_stream(stream).await
        }
    }
}
