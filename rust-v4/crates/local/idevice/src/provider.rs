//! Device connection providers and Apple pairing record helpers.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use crate::usbmuxd::{UsbmuxdAddr, UsbmuxdConnection};
use crate::{Idevice, IdeviceError, ReadWrite};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

fn extract_pem_bytes(dict: &plist::Dictionary, key: &str) -> Vec<u8> {
    match dict.get(key) {
        Some(plist::Value::Data(b)) => b.clone(),
        Some(plist::Value::String(s)) => s.as_bytes().to_vec(),
        _ => Vec::new(),
    }
}

fn lockdown_dir() -> PathBuf {
    let base = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".to_string());
    PathBuf::from(base).join("Apple").join("Lockdown")
}

#[derive(Debug, Clone)]
pub struct PairingFile {
    pub raw: Vec<u8>,
    pub host_id: String,
    pub system_buid: String,
    pub host_certificate: Vec<u8>,
    pub host_private_key: Vec<u8>,
}

impl PairingFile {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, IdeviceError> {
        let val = plist::from_bytes(bytes)?;
        let dict = val
            .as_dictionary()
            .ok_or_else(|| IdeviceError::UnexpectedResponse("pairing file is not a dict".into()))?;
        let host_id = dict
            .get("HostID")
            .and_then(|v| v.as_string())
            .unwrap_or("IPHONE-LINK-HOST")
            .to_string();
        let system_buid = dict
            .get("SystemBUID")
            .and_then(|v| v.as_string())
            .unwrap_or("00000000-0000-0000-0000-000000000000")
            .to_string();
        let host_certificate = extract_pem_bytes(dict, "HostCertificate");
        let host_private_key = extract_pem_bytes(dict, "HostPrivateKey");
        Ok(Self {
            raw: bytes.to_vec(),
            host_id,
            system_buid,
            host_certificate,
            host_private_key,
        })
    }

    pub fn load_from_lockdown_dir(udid: &str) -> Option<Self> {
        let clean = udid.trim_matches('\0').trim();
        if clean.is_empty() {
            return None;
        }
        let dir = lockdown_dir();
        let file_name = if clean.len() == 24 && clean.is_ascii() && !clean.contains('-') {
            format!("{}-{}.plist", &clean[..8], &clean[8..])
        } else {
            format!("{clean}.plist")
        };
        let bytes = std::fs::read(dir.join(file_name)).ok()?;
        let mut pf = Self::from_bytes(&bytes).ok()?;
        if pf.system_buid == "00000000-0000-0000-0000-000000000000" || pf.system_buid.is_empty() {
            if let Ok(sys_bytes) = std::fs::read(dir.join("SystemConfiguration.plist")) {
                if let Ok(sys_val) = plist::from_bytes(&sys_bytes) {
                    if let Some(buid) = sys_val
                        .as_dictionary()
                        .and_then(|d| d.get("SystemBUID"))
                        .and_then(|v| v.as_string())
                    {
                        if !buid.is_empty() {
                            pf.system_buid = buid.to_string();
                        }
                    }
                }
            }
        }
        Some(pf)
    }

    pub fn dummy() -> Self {
        Self {
            raw: Vec::new(),
            host_id: "IPHONE-LINK-HOST".to_string(),
            system_buid: "00000000-0000-0000-0000-000000000000".to_string(),
            host_certificate: Vec::new(),
            host_private_key: Vec::new(),
        }
    }
}

pub trait IdeviceProvider: Send + Sync {
    fn connect(&self, port: u16) -> BoxFuture<'_, Result<Idevice, IdeviceError>>;
    fn get_pairing_file(&self) -> BoxFuture<'_, Result<PairingFile, IdeviceError>>;
    fn label(&self) -> &str;
}

#[derive(Debug, Clone)]
pub struct UsbmuxdProvider {
    pub addr: UsbmuxdAddr,
    pub device_id: u32,
    pub udid: String,
    pub label: String,
}

impl IdeviceProvider for UsbmuxdProvider {
    fn connect(&self, port: u16) -> BoxFuture<'_, Result<Idevice, IdeviceError>> {
        Box::pin(async move {
            let mux = self.addr.connect(1).await?;
            let mut dev = mux
                .connect_to_device(self.device_id, port, self.label.clone())
                .await?;
            dev.set_udid(self.udid.clone());
            Ok(dev)
        })
    }

    fn get_pairing_file(&self) -> BoxFuture<'_, Result<PairingFile, IdeviceError>> {
        Box::pin(async move {
            if let Ok(mut mux) = self.addr.connect(1).await {
                if let Ok(pf) = mux.get_pair_record(&self.udid).await {
                    if !pf.host_certificate.is_empty() && !pf.host_private_key.is_empty() {
                        return Ok(pf);
                    }
                    if let Some(disk_pf) = PairingFile::load_from_lockdown_dir(&self.udid) {
                        return Ok(disk_pf);
                    }
                    return Ok(pf);
                }
            }
            PairingFile::load_from_lockdown_dir(&self.udid)
                .ok_or(IdeviceError::PairingRecordNotFound)
        })
    }

    fn label(&self) -> &str {
        &self.label
    }
}

pub trait RsdProvider: Send {
    fn connect_to_service_port(
        &mut self,
        port: u16,
    ) -> impl Future<Output = Result<Box<dyn ReadWrite>, IdeviceError>> + Send;
}

impl UsbmuxdConnection {
    pub async fn check_ready(&mut self) -> bool {
        self.get_devices().await.is_ok()
    }
}
