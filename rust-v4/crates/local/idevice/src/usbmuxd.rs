//! USB Multiplexing Daemon (usbmuxd) protocol client (`127.0.0.1:27015` / `USBMUXD_SOCKET_ADDRESS`).

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::str::FromStr;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tracing::debug;

use crate::provider::{PairingFile, UsbmuxdProvider};
use crate::{Idevice, IdeviceError, ReadWrite};

pub const MAX_USBMUX_PAYLOAD_LEN: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connection {
    Usb,
    Network(IpAddr),
    Unknown(String),
}

#[derive(Debug, Clone)]
pub struct UsbmuxdDevice {
    pub connection_type: Connection,
    pub udid: String,
    pub device_id: u32,
}

impl UsbmuxdDevice {
    pub fn to_provider(&self, addr: UsbmuxdAddr, label: impl Into<String>) -> UsbmuxdProvider {
        UsbmuxdProvider {
            addr,
            device_id: self.device_id,
            udid: self.udid.clone(),
            label: label.into(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum UsbmuxdListenEvent {
    Connected(UsbmuxdDevice),
    Disconnected(u64),
}

#[derive(Clone, Debug)]
pub enum UsbmuxdAddr {
    TcpSocket(SocketAddr),
}

impl UsbmuxdAddr {
    pub const DEFAULT_PORT: u16 = 27015;

    pub fn from_env_var() -> Result<Self, std::net::AddrParseError> {
        match std::env::var("USBMUXD_SOCKET_ADDRESS") {
            Ok(var) if !var.trim().is_empty() => Ok(Self::TcpSocket(SocketAddr::from_str(var.trim())?)),
            _ => Ok(Self::default()),
        }
    }

    pub async fn to_socket(&self) -> Result<Box<dyn ReadWrite>, IdeviceError> {
        match self {
            Self::TcpSocket(addr) => {
                let s = tokio::net::TcpStream::connect(*addr).await?;
                let _ = s.set_nodelay(true);
                #[cfg(windows)]
                {
                    use std::os::windows::io::AsRawSocket;
                    #[link(name = "ws2_32")]
                    extern "system" {
                        fn setsockopt(
                            s: usize,
                            level: i32,
                            optname: i32,
                            optval: *const u8,
                            optlen: i32,
                        ) -> i32;
                        fn WSAIoctl(
                            s: usize,
                            dw_io_control_code: u32,
                            lpv_in_buffer: *const core::ffi::c_void,
                            cb_in_buffer: u32,
                            lpv_out_buffer: *mut core::ffi::c_void,
                            cb_out_buffer: u32,
                            lpcb_bytes_returned: *mut u32,
                            lp_overlapped: *mut core::ffi::c_void,
                            lp_completion_routine: *mut core::ffi::c_void,
                        ) -> i32;
                    }
                    #[repr(C)]
                    struct TcpKeepalive {
                        onoff: u32,
                        keepalivetime: u32,
                        keepaliveinterval: u32,
                    }
                    let raw = s.as_raw_socket() as usize;
                    let buf_sz: i32 = 4 * 1024 * 1024;
                    let ka_on: i32 = 1;
                    let ka_vals = TcpKeepalive {
                        onoff: 1,
                        keepalivetime: 10_000,
                        keepaliveinterval: 2_000,
                    };
                    let freq: u32 = 1;
                    let mut returned: u32 = 0;
                    unsafe {
                        let _ = setsockopt(raw, 0xFFFF, 0x1002, (&buf_sz as *const i32).cast(), 4);
                        let _ = setsockopt(raw, 0xFFFF, 0x1001, (&buf_sz as *const i32).cast(), 4);
                        let _ = setsockopt(raw, 0xFFFF, 0x0008, (&ka_on as *const i32).cast(), 4);
                        let _ = WSAIoctl(
                            raw,
                            0x9800_0004, // SIO_KEEPALIVE_VALS
                            (&ka_vals as *const TcpKeepalive).cast(),
                            std::mem::size_of::<TcpKeepalive>() as u32,
                            std::ptr::null_mut(),
                            0,
                            &mut returned,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        );
                        let _ = WSAIoctl(
                            raw,
                            0x9800_0017, // SIO_TCP_SET_ACK_FREQUENCY
                            (&freq as *const u32).cast(),
                            4,
                            std::ptr::null_mut(),
                            0,
                            &mut returned,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        );
                    }
                }
                Ok(Box::new(s))
            }
        }
    }

    pub async fn connect(&self, tag: u32) -> Result<UsbmuxdConnection, IdeviceError> {
        let socket = self.to_socket().await?;
        Ok(UsbmuxdConnection::new(socket, tag))
    }
}

impl Default for UsbmuxdAddr {
    fn default() -> Self {
        if let Ok(var) = std::env::var("USBMUXD_SOCKET_ADDRESS") {
            if let Ok(addr) = SocketAddr::from_str(var.trim()) {
                return Self::TcpSocket(addr);
            }
        }
        Self::TcpSocket(SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::new(127, 0, 0, 1),
            Self::DEFAULT_PORT,
        )))
    }
}

#[derive(Debug)]
pub struct UsbmuxdConnection {
    socket: Box<dyn ReadWrite>,
    tag: u32,
}

impl UsbmuxdConnection {
    pub const XML_PLIST_VERSION: u32 = 1;
    pub const RESULT_MESSAGE_TYPE: u32 = 1;
    pub const PLIST_MESSAGE_TYPE: u32 = 8;

    pub fn new(socket: Box<dyn ReadWrite>, tag: u32) -> Self {
        Self { socket, tag }
    }

    pub async fn default() -> Result<Self, IdeviceError> {
        let addr = UsbmuxdAddr::default();
        let socket = addr.to_socket().await?;
        Ok(Self::new(socket, 1))
    }

    async fn write_plist(&mut self, dict: plist::Dictionary) -> Result<(), IdeviceError> {
        let body = plist::to_bytes_xml(&plist::Value::Dictionary(dict))?;
        let total_len = (16 + body.len()) as u32;
        self.tag = self.tag.wrapping_add(1);
        let mut header = [0u8; 16];
        header[0..4].copy_from_slice(&total_len.to_le_bytes());
        header[4..8].copy_from_slice(&Self::XML_PLIST_VERSION.to_le_bytes());
        header[8..12].copy_from_slice(&Self::PLIST_MESSAGE_TYPE.to_le_bytes());
        header[12..16].copy_from_slice(&self.tag.to_le_bytes());
        self.socket.write_all(&header).await?;
        self.socket.write_all(&body).await?;
        self.socket.flush().await?;
        Ok(())
    }

    async fn read_plist(&mut self) -> Result<plist::Dictionary, IdeviceError> {
        let mut header = [0u8; 16];
        self.socket.read_exact(&mut header).await?;
        let total_len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
        if total_len < 16 || (total_len - 16) > MAX_USBMUX_PAYLOAD_LEN {
            return Err(IdeviceError::Usbmuxd(format!(
                "invalid usbmuxd packet length {total_len}"
            )));
        }
        let mut payload = vec![0u8; total_len - 16];
        self.socket.read_exact(&mut payload).await?;
        let val = plist::from_bytes(&payload)?;
        val.into_dictionary()
            .ok_or_else(|| IdeviceError::UnexpectedResponse("expected usbmuxd plist dict".into()))
    }

    pub async fn get_devices(&mut self) -> Result<Vec<UsbmuxdDevice>, IdeviceError> {
        let mut req = plist::Dictionary::new();
        req.insert("MessageType".into(), plist::Value::String("ListDevices".into()));
        req.insert(
            "ClientVersionString".into(),
            plist::Value::String("iphone-link-v5".into()),
        );
        req.insert("ProgName".into(), plist::Value::String("iphone-link".into()));
        self.write_plist(req).await?;
        let resp = self.read_plist().await?;
        let Some(list) = resp.get("DeviceList").and_then(|v| v.as_array()) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for item in list {
            let Some(entry) = item.as_dictionary() else {
                continue;
            };
            let props = entry
                .get("Properties")
                .and_then(|v| v.as_dictionary())
                .unwrap_or(entry);
            let Some(udid) = props.get("SerialNumber").and_then(|v| v.as_string()) else {
                continue;
            };
            let device_id = props
                .get("DeviceID")
                .and_then(|v| v.as_unsigned_integer())
                .or_else(|| entry.get("DeviceID").and_then(|v| v.as_unsigned_integer()))
                .unwrap_or(0) as u32;
            let conn_str = props
                .get("ConnectionType")
                .and_then(|v| v.as_string())
                .unwrap_or("USB");
            let connection_type = match conn_str {
                "USB" => Connection::Usb,
                "Network" => {
                    let ip_str = props
                        .get("NetworkAddress")
                        .and_then(|v| v.as_string())
                        .unwrap_or("127.0.0.1");
                    let ip = IpAddr::from_str(ip_str)
                        .unwrap_or(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)));
                    Connection::Network(ip)
                }
                other => Connection::Unknown(other.to_string()),
            };
            out.push(UsbmuxdDevice {
                connection_type,
                udid: udid.to_string(),
                device_id,
            });
        }
        debug!("usbmuxd get_devices -> {} device(s)", out.len());
        Ok(out)
    }

    pub async fn get_device(&mut self, udid: &str) -> Result<UsbmuxdDevice, IdeviceError> {
        let list = self.get_devices().await?;
        list.into_iter()
            .find(|d| d.udid == udid)
            .ok_or(IdeviceError::DeviceNotFound)
    }

    pub async fn get_pair_record(&mut self, udid: &str) -> Result<PairingFile, IdeviceError> {
        let mut req = plist::Dictionary::new();
        req.insert("MessageType".into(), plist::Value::String("ReadPairRecord".into()));
        req.insert("PairRecordID".into(), plist::Value::String(udid.to_string()));
        self.write_plist(req).await?;
        let res = self.read_plist().await?;
        match res.get("PairRecordData").and_then(|v| v.as_data()) {
            Some(bytes) => PairingFile::from_bytes(bytes),
            None => Err(IdeviceError::PairingRecordNotFound),
        }
    }

    pub async fn connect_to_device(
        mut self,
        device_id: u32,
        port: u16,
        label: impl Into<String>,
    ) -> Result<Idevice, IdeviceError> {
        let mut req = plist::Dictionary::new();
        req.insert("MessageType".into(), plist::Value::String("Connect".into()));
        req.insert("DeviceID".into(), plist::Value::from(device_id));
        req.insert("PortNumber".into(), plist::Value::from(port.to_be()));
        self.write_plist(req).await?;
        let res = self.read_plist().await?;
        let code = res
            .get("Number")
            .and_then(|v| v.as_unsigned_integer())
            .ok_or_else(|| IdeviceError::UnexpectedResponse("missing Number in Connect reply".into()))?;
        match code {
            0 => Ok(Idevice::new(self.socket, label)),
            2 => Err(IdeviceError::DeviceNotFound),
            3 => Err(IdeviceError::Usbmuxd("connection refused".into())),
            other => Err(IdeviceError::Usbmuxd(format!("connect error code {other}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_usbmuxd_4mib_payload_cap_constant() {
        assert_eq!(MAX_USBMUX_PAYLOAD_LEN, 4 * 1024 * 1024);
    }
}
