//! CDTunnel protocol framing (`CoreDeviceProxy` & `RemotePairing`).

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tracing::debug;

use crate::{IdeviceError, ReadWrite};

const CDTUNNEL_MAGIC: &[u8] = b"CDTunnel";
const DEFAULT_MTU: u16 = 16000;

#[derive(Debug, Clone)]
pub struct TunnelInfo {
    pub client_address: String,
    pub netmask: String,
    pub server_address: String,
    pub mtu: u16,
    pub server_rsd_port: u16,
    pub rsd_loopback_port: Option<u16>,
}

#[derive(Debug)]
pub struct CdTunnel<R: ReadWrite> {
    pub inner: R,
    pub info: TunnelInfo,
}

impl<R: ReadWrite> CdTunnel<R> {
    pub async fn handshake(mut stream: R) -> Result<Self, IdeviceError> {
        let req = json!({
            "type": "clientHandshakeRequest",
            "mtu": DEFAULT_MTU
        });
        let body = serde_json::to_vec(&req)?;
        stream.write_all(CDTUNNEL_MAGIC).await?;
        stream.write_all(&(body.len() as u16).to_be_bytes()).await?;
        stream.write_all(&body).await?;
        stream.flush().await?;

        let mut magic = vec![0u8; CDTUNNEL_MAGIC.len()];
        stream.read_exact(&mut magic).await?;
        if magic.as_slice() != CDTUNNEL_MAGIC {
            return Err(IdeviceError::UnexpectedResponse(
                "invalid CDTunnel magic in handshake response".into(),
            ));
        }

        let mut len_buf = [0u8; 2];
        stream.read_exact(&mut len_buf).await?;
        let resp_len = u16::from_be_bytes(len_buf) as usize;
        let mut resp_buf = vec![0u8; resp_len];
        stream.read_exact(&mut resp_buf).await?;

        let resp: serde_json::Value = serde_json::from_slice(&resp_buf)?;
        debug!("CDTunnel handshake response: {}", resp.to_json_string());

        let client_params = resp
            .get("clientParameters")
            .ok_or_else(|| IdeviceError::UnexpectedResponse("missing clientParameters".into()))?;
        let client_address = client_params
            .get("address")
            .and_then(|v| v.as_str())
            .ok_or_else(|| IdeviceError::UnexpectedResponse("missing client address".into()))?
            .to_string();
        let netmask = client_params
            .get("netmask")
            .and_then(|v| v.as_str())
            .unwrap_or("ffff:ffff:ffff:ffff::")
            .to_string();
        let mtu = client_params
            .get("mtu")
            .and_then(|v| v.as_u64())
            .unwrap_or(1500) as u16;
        let server_address = resp
            .get("serverAddress")
            .and_then(|v| v.as_str())
            .ok_or_else(|| IdeviceError::UnexpectedResponse("missing serverAddress".into()))?
            .to_string();
        let server_rsd_port = resp
            .get("serverRSDPort")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u16;
        let rsd_loopback_port = resp
            .get("loopbackRsdPort")
            .and_then(|v| v.as_u64())
            .map(|p| p as u16);

        Ok(Self {
            inner: stream,
            info: TunnelInfo {
                client_address,
                netmask,
                server_address,
                mtu,
                server_rsd_port,
                rsd_loopback_port,
            },
        })
    }

    pub fn into_inner(self) -> R {
        self.inner
    }
}
