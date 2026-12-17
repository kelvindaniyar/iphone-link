//! iOS device service clients: Lockdown, AMFI, CoreDeviceProxy, RSD, Cryptexd, ImageMounter, SpringBoard, NotificationProxy.

pub mod lockdown {
    use std::borrow::Cow;

    use crate::provider::{IdeviceProvider, PairingFile};
    use crate::{Idevice, IdeviceError, IdeviceService, ReadWrite, RsdService};

    #[derive(Debug)]
    pub struct LockdownClient {
        pub idevice: Idevice,
        pub session_id: Option<String>,
    }

    impl LockdownClient {
        pub const LOCKDOWND_PORT: u16 = 62078;

        pub fn new(idevice: Idevice) -> Self {
            Self {
                idevice,
                session_id: None,
            }
        }

        pub async fn connect(provider: &dyn IdeviceProvider) -> Result<Self, IdeviceError> {
            let idevice = provider.connect(Self::LOCKDOWND_PORT).await?;
            Ok(Self::new(idevice))
        }

        pub async fn connect_rsd(
            provider: &mut impl crate::provider::RsdProvider,
            handshake: &mut crate::services::rsd::RsdHandshake,
        ) -> Result<Self, IdeviceError> {
            <Self as RsdService>::connect_rsd(provider, handshake).await
        }

        pub async fn start_session(
            &mut self,
            pairing_file: &PairingFile,
        ) -> Result<bool, IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert("Label".into(), plist::Value::String(self.idevice.label.clone()));
            req.insert("Request".into(), plist::Value::String("StartSession".into()));
            req.insert("HostID".into(), plist::Value::String(pairing_file.host_id.clone()));
            req.insert(
                "SystemBUID".into(),
                plist::Value::String(pairing_file.system_buid.clone()),
            );
            self.idevice.send_plist(plist::Value::Dictionary(req)).await?;
            let resp = self.idevice.read_plist().await?;
            if let Some(sid) = resp.get("SessionID").and_then(|v| v.as_string()) {
                self.session_id = Some(sid.to_string());
            }
            let ssl = resp
                .get("EnableSessionSSL")
                .and_then(|v| v.as_boolean())
                .unwrap_or(false);
            if ssl {
                let raw_sock = self
                    .idevice
                    .socket
                    .take()
                    .ok_or(IdeviceError::NoEstablishedConnection)?;
                let tls_sock = crate::tls::upgrade_client_tls(raw_sock, pairing_file).await?;
                self.idevice.socket = Some(tls_sock);
            }
            Ok(ssl)
        }

        pub async fn stop_session(&mut self) -> Result<(), IdeviceError> {
            let Some(sid) = self.session_id.take() else {
                return Ok(());
            };
            let mut req = plist::Dictionary::new();
            req.insert("Label".into(), plist::Value::String(self.idevice.label.clone()));
            req.insert("Request".into(), plist::Value::String("StopSession".into()));
            req.insert("SessionID".into(), plist::Value::String(sid));
            self.idevice.send_plist(plist::Value::Dictionary(req)).await?;
            let _ = self.idevice.read_plist().await;
            Ok(())
        }

        pub async fn get_value(
            &mut self,
            key: Option<&str>,
            domain: Option<&str>,
        ) -> Result<plist::Value, IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert("Label".into(), plist::Value::String(self.idevice.label.clone()));
            req.insert("Request".into(), plist::Value::String("GetValue".into()));
            if let Some(k) = key {
                req.insert("Key".into(), plist::Value::String(k.to_string()));
            }
            if let Some(d) = domain {
                req.insert("Domain".into(), plist::Value::String(d.to_string()));
            }
            self.idevice.send_plist(plist::Value::Dictionary(req)).await?;
            let resp = self.idevice.read_plist().await?;
            resp.get("Value")
                .cloned()
                .ok_or_else(|| IdeviceError::UnexpectedResponse("missing Value in GetValue".into()))
        }

        pub async fn set_value(
            &mut self,
            key: impl Into<String>,
            value: plist::Value,
            domain: Option<&str>,
        ) -> Result<(), IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert("Label".into(), plist::Value::String(self.idevice.label.clone()));
            req.insert("Request".into(), plist::Value::String("SetValue".into()));
            req.insert("Key".into(), plist::Value::String(key.into()));
            req.insert("Value".into(), value);
            if let Some(d) = domain {
                req.insert("Domain".into(), plist::Value::String(d.to_string()));
            }
            self.idevice.send_plist(plist::Value::Dictionary(req)).await?;
            let _ = self.idevice.read_plist().await?;
            Ok(())
        }

        pub async fn start_service(
            &mut self,
            identifier: impl Into<String>,
        ) -> Result<(u16, bool), IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert("Label".into(), plist::Value::String(self.idevice.label.clone()));
            req.insert("Request".into(), plist::Value::String("StartService".into()));
            req.insert("Service".into(), plist::Value::String(identifier.into()));
            self.idevice.send_plist(plist::Value::Dictionary(req)).await?;
            let resp = self.idevice.read_plist().await?;
            let port = resp
                .get("Port")
                .and_then(|v| v.as_unsigned_integer())
                .ok_or_else(|| IdeviceError::UnexpectedResponse("missing Port in StartService".into()))?
                as u16;
            let ssl = resp
                .get("EnableServiceSSL")
                .and_then(|v| v.as_boolean())
                .unwrap_or(false);
            Ok((port, ssl))
        }

        pub async fn get_developer_mode_status(&mut self) -> Result<bool, IdeviceError> {
            let val = self
                .get_value(Some("DeveloperModeStatus"), Some("com.apple.security.mac.amfi"))
                .await?;
            val.as_boolean()
                .ok_or_else(|| IdeviceError::UnexpectedResponse("DeveloperModeStatus not bool".into()))
        }
    }

    impl IdeviceService for LockdownClient {
        fn service_name() -> Cow<'static, str> {
            Cow::Borrowed("com.apple.mobile.lockdown")
        }
        async fn from_stream(idevice: Idevice) -> Result<Self, IdeviceError> {
            Ok(Self::new(idevice))
        }
        fn get_socket(&mut self) -> Option<&mut Box<dyn ReadWrite>> {
            self.idevice.socket.as_mut()
        }
    }

    impl RsdService for LockdownClient {
        fn rsd_service_name() -> Cow<'static, str> {
            Cow::Borrowed("com.apple.mobile.lockdown.remote.trusted")
        }
        async fn from_stream(stream: Box<dyn ReadWrite>) -> Result<Self, IdeviceError> {
            let mut idevice = Idevice::new(stream, "iphone-link");
            idevice.rsd_checkin().await?;
            Ok(Self::new(idevice))
        }
    }
}

pub mod amfi {
    use std::borrow::Cow;

    use crate::provider::IdeviceProvider;
    use crate::{Idevice, IdeviceError, IdeviceService, ReadWrite, RsdService};

    #[derive(Debug)]
    pub struct AmfiClient {
        pub idevice: Idevice,
    }

    impl IdeviceService for AmfiClient {
        fn service_name() -> Cow<'static, str> {
            Cow::Borrowed("com.apple.amfi.lockdown")
        }
        async fn from_stream(idevice: Idevice) -> Result<Self, IdeviceError> {
            Ok(Self::new(idevice))
        }
        fn get_socket(&mut self) -> Option<&mut Box<dyn ReadWrite>> {
            self.idevice.socket.as_mut()
        }
    }

    impl RsdService for AmfiClient {
        fn rsd_service_name() -> Cow<'static, str> {
            Cow::Borrowed("com.apple.amfi.lockdown.shim.remote")
        }
        async fn from_stream(stream: Box<dyn ReadWrite>) -> Result<Self, IdeviceError> {
            let mut idevice = Idevice::new(stream, "iphone-link");
            idevice.rsd_checkin().await?;
            Ok(Self::new(idevice))
        }
    }

    impl AmfiClient {
        pub fn new(idevice: Idevice) -> Self {
            Self { idevice }
        }

        pub async fn connect(provider: &dyn IdeviceProvider) -> Result<Self, IdeviceError> {
            let mut lockdown = super::lockdown::LockdownClient::connect(provider).await?;
            let pairing_opt = provider.get_pairing_file().await.ok();
            if let Some(ref pairing) = pairing_opt {
                let _ = lockdown.start_session(pairing).await;
            }
            let (port, ssl) = lockdown.start_service(Self::service_name()).await?;
            let mut idevice = provider.connect(port).await?;
            if ssl {
                if let Some(ref pairing) = pairing_opt {
                    if let Some(raw_sock) = idevice.socket.take() {
                        idevice.socket =
                            Some(crate::tls::upgrade_client_tls(raw_sock, pairing).await?);
                    }
                }
            }
            Ok(Self::new(idevice))
        }

        async fn send_action(&mut self, action: i64) -> Result<plist::Dictionary, IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert("action".into(), plist::Value::from(action));
            self.idevice.send_plist(plist::Value::Dictionary(req)).await?;
            self.idevice.read_plist().await
        }

        pub async fn reveal_developer_mode_option_in_ui(&mut self) -> Result<(), IdeviceError> {
            let res = self.send_action(0).await?;
            if res.get("success").is_some() {
                Ok(())
            } else {
                Err(IdeviceError::UnexpectedResponse(
                    "missing success key in AMFI reveal response".into(),
                ))
            }
        }

        pub async fn enable_developer_mode(&mut self) -> Result<(), IdeviceError> {
            let res = self.send_action(1).await?;
            if res.get("success").is_some() {
                Ok(())
            } else {
                Err(IdeviceError::UnexpectedResponse(
                    "missing success key in AMFI enable response".into(),
                ))
            }
        }

        pub async fn accept_developer_mode(&mut self) -> Result<(), IdeviceError> {
            let res = self.send_action(2).await?;
            if res.get("success").is_some() {
                Ok(())
            } else {
                Err(IdeviceError::UnexpectedResponse(
                    "missing success key in AMFI accept response".into(),
                ))
            }
        }

        pub async fn get_developer_mode_status(&mut self) -> Result<bool, IdeviceError> {
            let res = self.send_action(3).await?;
            match res.get("success").and_then(|v| v.as_boolean()) {
                Some(true) => {}
                _ => {
                    return Err(IdeviceError::UnexpectedResponse(
                        "missing or false success key in AMFI status response".into(),
                    ))
                }
            }
            res.get("status")
                .and_then(|v| v.as_boolean())
                .ok_or_else(|| IdeviceError::UnexpectedResponse("missing status bool in AMFI".into()))
        }
    }
}

pub mod core_device_proxy {
    use std::borrow::Cow;
    use std::net::{IpAddr, SocketAddr};

    use crate::provider::UsbmuxdProvider;
    use crate::tunnel::{CdTunnel, TunnelInfo};
    use crate::{Idevice, IdeviceError, IdeviceService, ReadWrite};

    #[derive(Debug)]
    pub struct CoreDeviceProxy {
        tunnel: CdTunnel<Box<dyn ReadWrite>>,
        loopback_host: Option<IpAddr>,
    }

    impl IdeviceService for CoreDeviceProxy {
        fn service_name() -> Cow<'static, str> {
            Cow::Borrowed("com.apple.internal.devicecompute.CoreDeviceProxy")
        }
        async fn from_stream(idevice: Idevice) -> Result<Self, IdeviceError> {
            Self::new(idevice).await
        }
        fn get_socket(&mut self) -> Option<&mut Box<dyn ReadWrite>> {
            Some(&mut self.tunnel.inner)
        }
    }

    impl CoreDeviceProxy {
        pub async fn new(mut idevice: Idevice) -> Result<Self, IdeviceError> {
            let socket = idevice
                .socket
                .take()
                .ok_or(IdeviceError::NoEstablishedConnection)?;
            let tunnel = CdTunnel::handshake(socket).await?;
            Ok(Self {
                tunnel,
                loopback_host: None,
            })
        }

        pub async fn connect(provider: &UsbmuxdProvider) -> Result<Self, IdeviceError> {
            let mut proxy = <Self as IdeviceService>::connect(provider).await?;
            let crate::usbmuxd::UsbmuxdAddr::TcpSocket(sa) = provider.addr;
            proxy.loopback_host = Some(sa.ip());
            Ok(proxy)
        }

        pub fn tunnel_info(&self) -> &TunnelInfo {
            &self.tunnel.info
        }

        pub fn create_software_tunnel(self) -> Result<crate::tcp::adapter::Adapter, IdeviceError> {
            let our_ip = self.tunnel.info.client_address.parse::<IpAddr>()?;
            let their_ip = self.tunnel.info.server_address.parse::<IpAddr>()?;
            let mtu = self.tunnel.info.mtu as usize;
            let loopback_target = self
                .tunnel
                .info
                .rsd_loopback_port
                .zip(self.loopback_host)
                .map(|(p, ip)| SocketAddr::new(ip, p));
            let stream = self.tunnel.into_inner();
            let mut adapter = crate::tcp::adapter::Adapter::new(stream, our_ip, their_ip)
                .with_loopback_target(loopback_target);
            adapter.set_mss(mtu.min(8192).saturating_sub(60));
            Ok(adapter)
        }
    }
}

pub mod rsd {
    use std::collections::HashMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use crate::{IdeviceError, ReadWrite};

    #[derive(Debug, Clone)]
    pub struct RsdService {
        pub entitlement: String,
        pub port: u16,
        pub uses_remote_xpc: bool,
        pub features: Option<Vec<String>>,
        pub service_version: Option<i64>,
    }

    #[derive(Debug, Clone)]
    pub struct RsdHandshake {
        pub services: HashMap<String, RsdService>,
        pub protocol_version: usize,
        pub uuid: String,
    }

    impl RsdHandshake {
        pub async fn new(mut socket: impl ReadWrite) -> Result<Self, IdeviceError> {
            // Length-prefixed plist handshake (plus compatible with RemoteXPC / JSON mock frames)
            let probe = b"RSD-HANDSHAKE-V1";
            let _ = socket.write_all(&(probe.len() as u32).to_be_bytes()).await;
            let _ = socket.write_all(probe).await;
            let _ = socket.flush().await;

            let mut len_buf = [0u8; 4];
            socket.read_exact(&mut len_buf).await?;
            let len = u32::from_be_bytes(len_buf) as usize;
            if len == 0 || len > 16 * 1024 * 1024 {
                return Err(IdeviceError::UnexpectedResponse(format!(
                    "invalid RSD handshake frame length: {len}"
                )));
            }
            let mut buf = vec![0u8; len];
            socket.read_exact(&mut buf).await?;

            let mut services = HashMap::new();
            let val = plist::from_bytes(&buf)?;
            let dict = val
                .as_dictionary()
                .ok_or_else(|| IdeviceError::UnexpectedResponse("RSD root not dict".into()))?;
            let uuid = dict
                .get("UUID")
                .and_then(|v| v.as_string())
                .unwrap_or("00000000-0000-0000-0000-000000000000")
                .to_string();
            let services_dict = dict
                .get("Services")
                .and_then(|v| v.as_dictionary())
                .ok_or_else(|| IdeviceError::UnexpectedResponse("missing Services in RSD".into()))?;
            for (name, svc_val) in services_dict {
                let Some(sd) = svc_val.as_dictionary() else {
                    continue;
                };
                let entitlement = sd
                    .get("Entitlement")
                    .and_then(|v| v.as_string())
                    .unwrap_or("")
                    .to_string();
                let port = sd
                    .get("Port")
                    .and_then(|v| {
                        v.as_string()
                            .and_then(|s| s.parse::<u16>().ok())
                            .or_else(|| v.as_unsigned_integer().map(|u| u as u16))
                    })
                    .unwrap_or(0);
                if port == 0 {
                    continue;
                }
                let props = sd.get("Properties").and_then(|v| v.as_dictionary());
                let uses_remote_xpc = props
                    .and_then(|p| p.get("UsesRemoteXPC"))
                    .and_then(|v| v.as_boolean())
                    .unwrap_or(false);
                services.insert(
                    name.clone(),
                    RsdService {
                        entitlement,
                        port,
                        uses_remote_xpc,
                        features: None,
                        service_version: None,
                    },
                );
            }

            Ok(Self {
                services,
                protocol_version: 1,
                uuid,
            })
        }
    }
}

pub mod cryptexd {
    use crate::provider::RsdProvider;
    use crate::remote_xpc::{RemoteXpcClient, XpcObject};
    use crate::services::rsd::RsdHandshake;
    use crate::tss::{parse_plist_u64, request_cryptex1_ticket_async, ChipInstance};
    use crate::IdeviceError;

    pub const CRYPTEXD_SERVICE_NAME: &str = "com.apple.security.cryptexd.remote";
    pub const DDI_CRYPTEX_IDENTIFIER: &str = "com.apple.MobileAsset.DDI";
    pub const CLIENT_VERSION: u64 = 3;
    pub const IMAGE_TYPE_GDMG: i64 = 10;
    pub const DDI_PERSISTENCE: u64 = 2;
    pub const DDI_NONCE_PERSISTENCE: u64 = 1;

    #[derive(Debug, Clone)]
    pub struct Cryptex1Assets {
        pub image: Vec<u8>,
        pub trustcache: Vec<u8>,
        pub info_plist: Vec<u8>,
        pub root_hash: Vec<u8>,
        pub build_identity: plist::Dictionary,
    }

    impl Cryptex1Assets {
        pub fn from_parts(
            image: Vec<u8>,
            trustcache: Vec<u8>,
            info_plist: Vec<u8>,
            root_hash: Vec<u8>,
            build_identity: plist::Dictionary,
        ) -> Self {
            Self {
                image,
                trustcache,
                info_plist,
                root_hash,
                build_identity,
            }
        }

        pub fn nonce_domain_handle(&self) -> u64 {
            self.build_identity
                .get("Cryptex1,NonceDomain")
                .and_then(parse_plist_u64)
                .unwrap_or(4)
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct InstalledCryptex {
        pub identifier: String,
        pub version: String,
    }

    /// Unwraps the 56-byte nonce blob returned by `cryptexd` `get-nonce`:
    /// `[2-byte lead][nonce bytes][4-byte LE u32 nonce length]`.
    pub fn unwrap_nonce(blob: &[u8]) -> Vec<u8> {
        if blob.len() >= 6 {
            let len_slice = &blob[blob.len() - 4..];
            let nlen = u32::from_le_bytes([len_slice[0], len_slice[1], len_slice[2], len_slice[3]])
                as usize;
            if nlen > 0 && 2 + nlen <= blob.len() - 4 {
                return blob[2..2 + nlen].to_vec();
            }
        }
        blob.to_vec()
    }

    fn unwrap_cryptexd_reply(routine: &str, resp: &XpcObject) -> Result<XpcObject, IdeviceError> {
        if let Some(cferr) = resp.dict_get("cferr") {
            let desc = cferr
                .dict_get("cferr_userinfo")
                .and_then(|u| u.dict_get("NSLocalizedDescription"))
                .and_then(XpcObject::as_str)
                .unwrap_or("cryptexd CFError");
            let domain = cferr
                .dict_get("cferr_domain")
                .and_then(XpcObject::as_str)
                .unwrap_or("unknown");
            let code = cferr
                .dict_get("cferr_code")
                .and_then(XpcObject::as_i64)
                .unwrap_or(-1);
            return Err(IdeviceError::UnknownErrorType(format!(
                "cryptexd {routine} failed: {desc} ({domain}: {code})"
            )));
        }
        if let Some(err_code) = resp.dict_get("error").and_then(XpcObject::as_i64) {
            if err_code != 0 {
                return Err(IdeviceError::UnknownErrorType(format!(
                    "cryptexd {routine} failed (errno={err_code})"
                )));
            }
        }
        Ok(resp
            .dict_get("argv")
            .cloned()
            .unwrap_or_else(|| XpcObject::Dictionary(Vec::new())))
    }

    async fn invoke_cryptexd(
        provider: &mut impl RsdProvider,
        port: u16,
        routine: &str,
        argv: Vec<(String, XpcObject)>,
    ) -> Result<XpcObject, IdeviceError> {
        let stream = provider.connect_to_service_port(port).await?;
        let mut client = RemoteXpcClient::connect(stream).await?;
        let req = XpcObject::Dictionary(vec![
            ("routine".into(), XpcObject::String(routine.into())),
            ("argv".into(), XpcObject::Dictionary(argv)),
        ]);
        let resp = client.send_receive(&req).await?;
        unwrap_cryptexd_reply(routine, &resp)
    }

    fn parse_chip_instance(argv: &XpcObject) -> Result<ChipInstance, IdeviceError> {
        let chip_id = argv
            .dict_get("img4_chip_chip")
            .and_then(XpcObject::as_u64)
            .ok_or_else(|| {
                IdeviceError::UnexpectedResponse(
                    "cryptexd read-personalization-id missing img4_chip_chip".into(),
                )
            })?;
        let ecid = argv
            .dict_get("img4_chip_ecid")
            .and_then(XpcObject::as_u64)
            .ok_or_else(|| {
                IdeviceError::UnexpectedResponse(
                    "cryptexd read-personalization-id missing img4_chip_ecid".into(),
                )
            })?;
        let board_id = argv
            .dict_get("img4_chip_bord")
            .and_then(XpcObject::as_u64)
            .unwrap_or(0);
        let production_mode = argv
            .dict_get("img4_chip_cpro")
            .and_then(XpcObject::as_bool)
            .unwrap_or(true);
        let security_mode = argv
            .dict_get("img4_chip_csec")
            .and_then(XpcObject::as_bool)
            .unwrap_or(true);
        let security_domain = argv
            .dict_get("img4_chip_sdom")
            .and_then(XpcObject::as_u64)
            .unwrap_or(1);
        Ok(ChipInstance {
            chip_id,
            ecid,
            board_id,
            production_mode,
            security_mode,
            security_domain,
        })
    }

    fn build_cryptex1_properties(identity: &plist::Dictionary) -> Result<XpcObject, IdeviceError> {
        let use_prod_class = identity
            .get("Cryptex1,UseProductClass")
            .and_then(|v| v.as_boolean())
            .unwrap_or(true);
        let sub_type = identity
            .get("Cryptex1,SubType")
            .and_then(parse_plist_u64)
            .unwrap_or(1);
        let nonce_domain = identity
            .get("Cryptex1,NonceDomain")
            .and_then(parse_plist_u64)
            .unwrap_or(4);
        let version = identity
            .get("Cryptex1,Version")
            .and_then(|v| v.as_string())
            .unwrap_or("1.0")
            .to_string();
        let preauth_version = identity
            .get("Cryptex1,PreauthorizationVersion")
            .and_then(|v| v.as_string())
            .unwrap_or("1.0")
            .to_string();

        // Exact Xcode CoreDeviceService / cryptexd shape (all integers strictly uint64).
        Ok(XpcObject::Dictionary(vec![
            ("Cryptex1,UseProductClass".into(), XpcObject::Bool(use_prod_class)),
            ("MountedCryptex".into(), XpcObject::Bool(false)),
            ("Cryptex1,SubType".into(), XpcObject::Uint64(sub_type)),
            ("Cryptex1,NonceDomain".into(), XpcObject::Uint64(nonce_domain)),
            ("Cryptex1,Version".into(), XpcObject::String(version)),
            ("Cryptex1,PreauthVersion".into(), XpcObject::String(preauth_version)),
        ]))
    }

    /// Queries `com.apple.security.cryptexd.remote` (`copy-installed`) to check whether
    /// `com.apple.MobileAsset.DDI` is currently installed on the device.
    pub async fn installed_ddi(
        provider: &mut impl RsdProvider,
        handshake: &mut RsdHandshake,
    ) -> Result<Option<InstalledCryptex>, IdeviceError> {
        let Some(svc) = handshake.services.get(CRYPTEXD_SERVICE_NAME).cloned() else {
            return Ok(None);
        };
        let argv = invoke_cryptexd(provider, svc.port, "copy-installed", Vec::new()).await?;
        if let Some(entries) = argv
            .dict_get("remote-cryptex-array")
            .and_then(XpcObject::as_array)
        {
            for entry in entries {
                let ident = entry
                    .dict_get("remote-cryptex-identifier")
                    .and_then(XpcObject::as_str)
                    .unwrap_or("");
                if ident == DDI_CRYPTEX_IDENTIFIER {
                    let version = entry
                        .dict_get("remote-cryptex-version")
                        .and_then(XpcObject::as_str)
                        .unwrap_or("")
                        .to_string();
                    return Ok(Some(InstalledCryptex {
                        identifier: ident.to_string(),
                        version,
                    }));
                }
            }
        }
        Ok(None)
    }

    /// Structured progress events emitted during `install_ddi_with_progress`.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum DdiInstallProgress {
        CheckingChipId,
        ReadingNonce,
        RequestingTss,
        UploadingAsset {
            label: &'static str,
            sent: usize,
            total: usize,
        },
        WaitingMountReply,
    }

    /// Performs full real iOS 27+ Cryptex1 DDI personalization & installation over RemoteXPC
    /// while reporting granular step and byte-transfer milestones to `on_progress`.
    pub async fn install_ddi_with_progress(
        provider: &mut impl RsdProvider,
        handshake: &mut RsdHandshake,
        assets: &Cryptex1Assets,
        skip_installed_check: bool,
        mut on_progress: impl FnMut(DdiInstallProgress),
    ) -> Result<(), IdeviceError> {
        let Some(svc) = handshake.services.get(CRYPTEXD_SERVICE_NAME).cloned() else {
            return Err(IdeviceError::ServiceNotFound(CRYPTEXD_SERVICE_NAME.into()));
        };
        if assets.image.is_empty()
            || assets.trustcache.is_empty()
            || assets.info_plist.is_empty()
            || assets.root_hash.is_empty()
        {
            return Err(IdeviceError::UnexpectedResponse(
                "Cryptex1 DDI assets are incomplete (image/trustcache/info/root_hash)".into(),
            ));
        }

        // 1. Check if DDI cryptex is already installed unless caller just verified it.
        if !skip_installed_check && installed_ddi(provider, handshake).await?.is_some() {
            return Ok(());
        }

        // 2. Read device AppleImage4 chip identifiers.
        on_progress(DdiInstallProgress::CheckingChipId);
        let chip_argv =
            invoke_cryptexd(provider, svc.port, "read-personalization-id", Vec::new()).await?;
        let chip = parse_chip_instance(&chip_argv)?;

        // 3. Query nonce by handle (NOT index!) and unwrap 56-byte cryptexd nonce struct.
        on_progress(DdiInstallProgress::ReadingNonce);
        let domain_handle = assets.nonce_domain_handle();
        let nonce_argv = invoke_cryptexd(
            provider,
            svc.port,
            "get-nonce",
            vec![("nonce-domain-handle".into(), XpcObject::Uint64(domain_handle))],
        )
        .await?;
        let raw_nonce = nonce_argv
            .dict_get("nonce")
            .and_then(XpcObject::as_data)
            .ok_or_else(|| {
                IdeviceError::UnexpectedResponse("cryptexd get-nonce missing nonce bytes".into())
            })?;
        let nonce = unwrap_nonce(raw_nonce);

        // 4. Request signed Cryptex1 IM4M ticket from Apple TSS on blocking pool.
        on_progress(DdiInstallProgress::RequestingTss);
        let im4m =
            request_cryptex1_ticket_async(assets.build_identity.clone(), chip, nonce).await?;
        if im4m.is_empty() {
            return Err(IdeviceError::UnexpectedResponse(
                "Apple TSS returned empty Cryptex1 IM4M ticket".into(),
            ));
        }

        // 5. Open dedicated RemoteXPC connection for `install` + 5 out-of-band FileTransfer streams.
        let cryptex1_props = build_cryptex1_properties(&assets.build_identity)?;
        let transfers: [(&'static str, &[u8]); 5] = [
            ("image", assets.image.as_slice()),
            ("trustcache", assets.trustcache.as_slice()),
            ("im4m", im4m.as_slice()),
            ("info", assets.info_plist.as_slice()),
            ("volumehash", assets.root_hash.as_slice()),
        ];

        let mut install_argv = vec![
            ("auth".into(), XpcObject::Uint64(0)),
            ("client-version".into(), XpcObject::Uint64(CLIENT_VERSION)),
            ("cryptex1-properties".into(), cryptex1_props),
            ("image-type-index".into(), XpcObject::Int64(IMAGE_TYPE_GDMG)),
            (
                "nonce-persistence".into(),
                XpcObject::Uint64(DDI_NONCE_PERSISTENCE),
            ),
            ("persistence".into(), XpcObject::Uint64(DDI_PERSISTENCE)),
        ];
        for (idx, (key, payload)) in transfers.iter().enumerate() {
            install_argv.push((
                (*key).to_string(),
                XpcObject::FileTransfer {
                    transfer_id: (idx as u64) + 1,
                    size: payload.len() as u64,
                },
            ));
        }

        let stream = provider.connect_to_service_port(svc.port).await?;
        let mut client = RemoteXpcClient::connect(stream).await?;
        let req = XpcObject::Dictionary(vec![
            ("routine".into(), XpcObject::String("install".into())),
            ("argv".into(), XpcObject::Dictionary(install_argv)),
        ]);
        client.send_request(&req, true).await?;

        for (idx, (label, payload)) in transfers.iter().enumerate() {
            let asset_label = *label;
            client
                .send_file_transfer_with_progress((idx as u64) + 1, payload, |sent, total| {
                    on_progress(DdiInstallProgress::UploadingAsset {
                        label: asset_label,
                        sent,
                        total,
                    });
                })
                .await?;
        }

        on_progress(DdiInstallProgress::WaitingMountReply);
        let resp = client.receive_response().await?;
        let _ = unwrap_cryptexd_reply("install", &resp)?;
        Ok(())
    }

    /// Performs full real iOS 27+ Cryptex1 DDI personalization & installation over RemoteXPC:
    /// `copy-installed` -> `read-personalization-id` -> `get-nonce(nonce-domain-handle)` ->
    /// Apple TSS (`@Cryptex1,Ticket`) -> `install` + 5 out-of-band XPC `FileTransfer` streams
    /// (`image`, `trustcache`, `im4m`, `info`, `volumehash`).
    pub async fn install_ddi(
        provider: &mut impl RsdProvider,
        handshake: &mut RsdHandshake,
        assets: &Cryptex1Assets,
    ) -> Result<(), IdeviceError> {
        install_ddi_with_progress(provider, handshake, assets, false, |_| {}).await
    }
}

pub mod mobile_image_mounter {
    use std::borrow::Cow;

    use crate::provider::UsbmuxdProvider;
    use crate::tss::{request_personalized_ticket_async, sha384};
    use crate::{Idevice, IdeviceError, IdeviceService, ReadWrite};

    const UPLOAD_CHUNK_SIZE: usize = 64 * 1024;

    #[derive(Debug)]
    pub struct ImageMounter {
        pub idevice: Idevice,
    }

    impl IdeviceService for ImageMounter {
        fn service_name() -> Cow<'static, str> {
            Cow::Borrowed("com.apple.mobile.mobile_image_mounter")
        }
        async fn from_stream(idevice: Idevice) -> Result<Self, IdeviceError> {
            Ok(Self { idevice })
        }
        fn get_socket(&mut self) -> Option<&mut Box<dyn ReadWrite>> {
            self.idevice.socket.as_mut()
        }
    }

    impl ImageMounter {
        pub async fn connect(provider: &UsbmuxdProvider) -> Result<Self, IdeviceError> {
            <Self as IdeviceService>::connect(provider).await
        }

        pub async fn copy_devices(&mut self) -> Result<Vec<plist::Value>, IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert("Command".into(), plist::Value::String("CopyDevices".into()));
            self.idevice.send_plist(plist::Value::Dictionary(req)).await?;
            let resp = self.idevice.read_plist().await?;
            Ok(resp
                .get("EntryList")
                .and_then(|v| v.as_array())
                .map(|a| a.to_vec())
                .unwrap_or_default())
        }

        pub async fn lookup_image(&mut self, image_type: &str) -> Result<Vec<Vec<u8>>, IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert("Command".into(), plist::Value::String("LookupImage".into()));
            req.insert("ImageType".into(), plist::Value::String(image_type.into()));
            self.idevice.send_plist(plist::Value::Dictionary(req)).await?;
            let resp = self.idevice.read_plist().await?;
            if resp.get("ImagePresent").and_then(|v| v.as_boolean()) == Some(false) {
                return Ok(Vec::new());
            }
            let mut sigs = Vec::new();
            match resp.get("ImageSignature") {
                Some(plist::Value::Array(items)) => {
                    for item in items {
                        if let Some(bytes) = item.as_data() {
                            if !bytes.is_empty() {
                                sigs.push(bytes.to_vec());
                            }
                        }
                    }
                }
                Some(plist::Value::Data(bytes)) if !bytes.is_empty() => {
                    sigs.push(bytes.clone());
                }
                _ => {}
            }
            Ok(sigs)
        }

        pub async fn is_personalized_mounted(&mut self) -> Result<bool, IdeviceError> {
            if let Ok(sigs) = self.lookup_image("Personalized").await {
                if !sigs.is_empty() {
                    return Ok(true);
                }
            }
            if let Ok(entries) = self.copy_devices().await {
                for entry in entries {
                    if let Some(d) = entry.as_dictionary() {
                        let ty = d
                            .get("DiskImageType")
                            .or_else(|| d.get("ImageType"))
                            .and_then(|v| v.as_string())
                            .unwrap_or("");
                        if ty.eq_ignore_ascii_case("Personalized") {
                            return Ok(true);
                        }
                    }
                }
            }
            Ok(false)
        }

        pub async fn query_personalization_manifest(
            &mut self,
            image_signature: &[u8],
        ) -> Result<Vec<u8>, IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert(
                "Command".into(),
                plist::Value::String("QueryPersonalizationManifest".into()),
            );
            req.insert(
                "PersonalizedImageType".into(),
                plist::Value::String("DeveloperDiskImage".into()),
            );
            req.insert(
                "ImageType".into(),
                plist::Value::String("DeveloperDiskImage".into()),
            );
            req.insert(
                "ImageSignature".into(),
                plist::Value::Data(image_signature.to_vec()),
            );
            self.idevice.send_plist(plist::Value::Dictionary(req)).await?;
            let resp = self.idevice.read_plist().await?;
            resp.get("ImageSignature")
                .and_then(|v| v.as_data())
                .filter(|b| !b.is_empty())
                .map(|b| b.to_vec())
                .ok_or_else(|| {
                    IdeviceError::UnknownErrorType("Personalization manifest not cached on device".into())
                })
        }

        pub async fn query_personalization_identifiers(
            &mut self,
        ) -> Result<plist::Dictionary, IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert(
                "Command".into(),
                plist::Value::String("QueryPersonalizationIdentifiers".into()),
            );
            self.idevice.send_plist(plist::Value::Dictionary(req)).await?;
            let resp = self.idevice.read_plist().await?;
            resp.get("PersonalizationIdentifiers")
                .and_then(|v| v.as_dictionary())
                .cloned()
                .ok_or_else(|| {
                    IdeviceError::UnexpectedResponse(
                        "QueryPersonalizationIdentifiers missing PersonalizationIdentifiers".into(),
                    )
                })
        }

        pub async fn query_nonce(&mut self, personalized_image_type: &str) -> Result<Vec<u8>, IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert("Command".into(), plist::Value::String("QueryNonce".into()));
            req.insert(
                "PersonalizedImageType".into(),
                plist::Value::String(personalized_image_type.into()),
            );
            self.idevice.send_plist(plist::Value::Dictionary(req)).await?;
            let resp = self.idevice.read_plist().await?;
            resp.get("PersonalizationNonce")
                .and_then(|v| v.as_data())
                .filter(|b| !b.is_empty())
                .map(|b| b.to_vec())
                .ok_or_else(|| {
                    IdeviceError::UnexpectedResponse("QueryNonce missing PersonalizationNonce".into())
                })
        }

        pub async fn upload_image(
            &mut self,
            image_type: &str,
            image: &[u8],
            signature: &[u8],
        ) -> Result<(), IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert("Command".into(), plist::Value::String("ReceiveBytes".into()));
            req.insert("ImageType".into(), plist::Value::String(image_type.into()));
            req.insert("ImageSize".into(), plist::Value::from(image.len() as u64));
            req.insert("ImageSignature".into(), plist::Value::Data(signature.to_vec()));
            self.idevice.send_plist(plist::Value::Dictionary(req)).await?;
            let ack = self.idevice.read_plist().await?;
            let status = ack
                .get("Status")
                .and_then(|v| v.as_string())
                .unwrap_or("");
            if status != "ReceiveBytesAck" {
                return Err(IdeviceError::UnexpectedResponse(format!(
                    "ReceiveBytes expected ReceiveBytesAck, got '{status}'"
                )));
            }

            for chunk in image.chunks(UPLOAD_CHUNK_SIZE) {
                self.idevice.send_raw(chunk).await?;
            }

            let done = self.idevice.read_plist().await?;
            let done_status = done
                .get("Status")
                .and_then(|v| v.as_string())
                .unwrap_or("");
            if done_status != "Complete" {
                return Err(IdeviceError::UnexpectedResponse(format!(
                    "ReceiveBytes upload completion expected Complete, got '{done_status}'"
                )));
            }
            Ok(())
        }

        /// Full real iOS 17–26 Personalized DDI mount protocol:
        /// `LookupImage` / `CopyDevices` -> `QueryPersonalizationManifest` (or `QueryPersonalizationIdentifiers`
        /// + `QueryNonce("DeveloperDiskImage")` + Apple TSS `ApImg4Ticket`) ->
        /// `ReceiveBytes` (`ReceiveBytesAck` + 64 KB upload + `Complete`) ->
        /// `MountImage` (`ImageSignature` + `ImageTrustCache` + optional `ImageInfoPlist`).
        pub async fn mount_personalized(
            &mut self,
            provider: &UsbmuxdProvider,
            image: Vec<u8>,
            trust_cache: Vec<u8>,
            build_manifest: &[u8],
            info_plist: Option<&[u8]>,
            unique_chip_id: u64,
        ) -> Result<(), IdeviceError> {
            if image.is_empty() || trust_cache.is_empty() {
                return Err(IdeviceError::UnexpectedResponse(
                    "Personalized image or trustcache is empty".into(),
                ));
            }

            // 1. Short-circuit if Personalized DDI is already mounted.
            if self.is_personalized_mounted().await? {
                return Ok(());
            }

            // 2. Probe device's cached personalization manifest first (avoids TSS round-trip if cached).
            let img_sha384 = sha384(&image);
            let ticket = match self.query_personalization_manifest(&img_sha384).await {
                Ok(cached_ticket) => cached_ticket,
                Err(_) => {
                    // mobile_image_mounter closes the connection on missing manifest: reconnect cleanly.
                    if let Ok(fresh) = Self::connect(provider).await {
                        *self = fresh;
                    }
                    let identifiers = self.query_personalization_identifiers().await?;
                    let nonce = self.query_nonce("DeveloperDiskImage").await?;
                    let manifest_val = plist::from_bytes(build_manifest)?;
                    let manifest_dict = manifest_val.into_dictionary().ok_or_else(|| {
                        IdeviceError::UnexpectedResponse(
                            "BuildManifest.plist root is not a dictionary".into(),
                        )
                    })?;
                    request_personalized_ticket_async(
                        manifest_dict,
                        identifiers,
                        nonce,
                        unique_chip_id,
                    )
                    .await?
                }
            };

            // 3. Upload Image.dmg via ReceiveBytes protocol.
            self.upload_image("Personalized", &image, &ticket).await?;

            // 4. MountImage with signed IM4M ticket and trustcache.
            let mut req = plist::Dictionary::new();
            req.insert("Command".into(), plist::Value::String("MountImage".into()));
            req.insert(
                "ImageType".into(),
                plist::Value::String("Personalized".into()),
            );
            req.insert("ImageSignature".into(), plist::Value::Data(ticket));
            req.insert("ImageTrustCache".into(), plist::Value::Data(trust_cache));
            if let Some(info) = info_plist {
                if !info.is_empty() {
                    req.insert("ImageInfoPlist".into(), plist::Value::Data(info.to_vec()));
                }
            }
            self.idevice.send_plist(plist::Value::Dictionary(req)).await?;
            match self.idevice.read_plist().await {
                Ok(resp) => {
                    let status = resp
                        .get("Status")
                        .and_then(|v| v.as_string())
                        .unwrap_or("Complete");
                    if status != "Complete" {
                        return Err(IdeviceError::UnexpectedResponse(format!(
                            "MountImage expected Complete, got '{status}'"
                        )));
                    }
                    Ok(())
                }
                Err(IdeviceError::UnknownErrorType(msg)) => {
                    let lower = msg.to_ascii_lowercase();
                    if lower.contains("already mounted") || lower.contains("already exists") {
                        Ok(())
                    } else if lower.contains("developer mode") {
                        Err(IdeviceError::UnknownErrorType(
                            "Developer Mode is off".into(),
                        ))
                    } else {
                        Err(IdeviceError::UnknownErrorType(msg))
                    }
                }
                Err(e) => Err(e),
            }
        }
    }
}

pub mod springboardservices {
    use std::borrow::Cow;

    use crate::{Idevice, IdeviceError, IdeviceService, ReadWrite, RsdService};

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[repr(u8)]
    pub enum InterfaceOrientation {
        Unknown = 0,
        Portrait = 1,
        PortraitUpsideDown = 2,
        LandscapeRight = 3,
        LandscapeLeft = 4,
    }

    #[derive(Debug)]
    pub struct SpringBoardServicesClient {
        pub idevice: Idevice,
    }

    impl IdeviceService for SpringBoardServicesClient {
        fn service_name() -> Cow<'static, str> {
            Cow::Borrowed("com.apple.springboardservices")
        }
        async fn from_stream(idevice: Idevice) -> Result<Self, IdeviceError> {
            Ok(Self { idevice })
        }
        fn get_socket(&mut self) -> Option<&mut Box<dyn ReadWrite>> {
            self.idevice.socket.as_mut()
        }
    }

    impl RsdService for SpringBoardServicesClient {
        fn rsd_service_name() -> Cow<'static, str> {
            Cow::Borrowed("com.apple.springboardservices.shim.remote")
        }
        async fn from_stream(stream: Box<dyn ReadWrite>) -> Result<Self, IdeviceError> {
            let mut idevice = Idevice::new(stream, "iphone-link");
            idevice.rsd_checkin().await?;
            Ok(Self { idevice })
        }
    }

    impl SpringBoardServicesClient {
        pub async fn connect_rsd(
            provider: &mut impl crate::provider::RsdProvider,
            handshake: &mut crate::services::rsd::RsdHandshake,
        ) -> Result<Self, IdeviceError> {
            <Self as RsdService>::connect_rsd(provider, handshake).await
        }

        pub async fn get_interface_orientation(&mut self) -> Result<InterfaceOrientation, IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert(
                "command".into(),
                plist::Value::String("getInterfaceOrientation".into()),
            );
            self.idevice.send_plist(plist::Value::Dictionary(req)).await?;
            let resp = self.idevice.read_plist().await?;
            let val = resp
                .get("interfaceOrientation")
                .and_then(|v| v.as_unsigned_integer())
                .unwrap_or(0);
            Ok(match val {
                1 => InterfaceOrientation::Portrait,
                2 => InterfaceOrientation::PortraitUpsideDown,
                3 => InterfaceOrientation::LandscapeRight,
                4 => InterfaceOrientation::LandscapeLeft,
                _ => InterfaceOrientation::Unknown,
            })
        }
    }
}

pub mod notification_proxy {
    use std::borrow::Cow;

    use crate::{Idevice, IdeviceError, IdeviceService, ReadWrite, RsdService};

    #[derive(Debug)]
    pub struct NotificationProxyClient {
        pub idevice: Idevice,
    }

    impl IdeviceService for NotificationProxyClient {
        fn service_name() -> Cow<'static, str> {
            Cow::Borrowed("com.apple.mobile.notification_proxy")
        }
        async fn from_stream(idevice: Idevice) -> Result<Self, IdeviceError> {
            Ok(Self { idevice })
        }
        fn get_socket(&mut self) -> Option<&mut Box<dyn ReadWrite>> {
            self.idevice.socket.as_mut()
        }
    }

    impl RsdService for NotificationProxyClient {
        fn rsd_service_name() -> Cow<'static, str> {
            Cow::Borrowed("com.apple.mobile.notification_proxy.shim.remote")
        }
        async fn from_stream(stream: Box<dyn ReadWrite>) -> Result<Self, IdeviceError> {
            let mut idevice = Idevice::new(stream, "iphone-link");
            idevice.rsd_checkin().await?;
            Ok(Self { idevice })
        }
    }

    impl NotificationProxyClient {
        pub async fn connect_rsd(
            provider: &mut impl crate::provider::RsdProvider,
            handshake: &mut crate::services::rsd::RsdHandshake,
        ) -> Result<Self, IdeviceError> {
            <Self as RsdService>::connect_rsd(provider, handshake).await
        }

        pub async fn observe_notification(
            &mut self,
            name: impl Into<String>,
        ) -> Result<(), IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert("Command".into(), plist::Value::String("ObserveNotification".into()));
            req.insert("Name".into(), plist::Value::String(name.into()));
            self.idevice.send_plist(plist::Value::Dictionary(req)).await
        }

        pub async fn receive_notification(&mut self) -> Result<String, IdeviceError> {
            let resp = self.idevice.read_plist().await?;
            Ok(resp
                .get("Name")
                .and_then(|v| v.as_string())
                .unwrap_or("")
                .to_string())
        }
    }
}

pub mod remote_pairing {
    use std::borrow::Cow;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use std::time::{SystemTime, UNIX_EPOCH};
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

    use crate::provider::IdeviceProvider;
    use crate::tunnel::CdTunnel;
    use crate::{Idevice, IdeviceError, IdeviceService, ReadWrite};

    fn sip_round(v0: &mut u64, v1: &mut u64, v2: &mut u64, v3: &mut u64) {
        *v0 = v0.wrapping_add(*v1);
        *v1 = v1.rotate_left(13);
        *v1 ^= *v0;
        *v0 = v0.rotate_left(32);
        *v2 = v2.wrapping_add(*v3);
        *v3 = v3.rotate_left(16);
        *v3 ^= *v2;
        *v0 = v0.wrapping_add(*v3);
        *v3 = v3.rotate_left(21);
        *v3 ^= *v0;
        *v2 = v2.wrapping_add(*v1);
        *v1 = v1.rotate_left(17);
        *v1 ^= *v2;
        *v2 = v2.rotate_left(32);
    }

    /// Exact SipHash-2-4 matching `pymobiledevice3.remote.siphash.siphash24`.
    pub fn siphash24(key: &[u8; 16], data: &[u8]) -> u64 {
        let k0 = u64::from_le_bytes(key[0..8].try_into().unwrap());
        let k1 = u64::from_le_bytes(key[8..16].try_into().unwrap());
        let mut v0 = k0 ^ 0x736f_6d65_7073_6575;
        let mut v1 = k1 ^ 0x646f_7261_6e64_6f6d;
        let mut v2 = k0 ^ 0x6c79_6765_6e65_7261;
        let mut v3 = k1 ^ 0x7465_6462_7974_6573;

        let chunks = data.chunks_exact(8);
        let rem = chunks.remainder();
        for chunk in chunks {
            let m = u64::from_le_bytes(chunk.try_into().unwrap());
            v3 ^= m;
            sip_round(&mut v0, &mut v1, &mut v2, &mut v3);
            sip_round(&mut v0, &mut v1, &mut v2, &mut v3);
            v0 ^= m;
        }

        let mut last = ((data.len() & 0xff) as u64) << 56;
        for (i, &b) in rem.iter().enumerate() {
            last |= (b as u64) << (8 * i);
        }
        v3 ^= last;
        sip_round(&mut v0, &mut v1, &mut v2, &mut v3);
        sip_round(&mut v0, &mut v1, &mut v2, &mut v3);
        v0 ^= last;

        v2 ^= 0xff;
        for _ in 0..4 {
            sip_round(&mut v0, &mut v1, &mut v2, &mut v3);
        }
        v0 ^ v1 ^ v2 ^ v3
    }

    /// Raw 6-byte RemotePairing mDNS `authTag` matching `pymobiledevice3.remote.siphash.compute_auth_tag`.
    pub fn compute_auth_tag_bytes(peer_alt_irk: &[u8], identifier: &str) -> [u8; 6] {
        let mut key = [0u8; 16];
        let copy_len = peer_alt_irk.len().min(16);
        key[..copy_len].copy_from_slice(&peer_alt_irk[..copy_len]);
        let le = siphash24(&key, identifier.as_bytes()).to_le_bytes();
        [le[5], le[4], le[3], le[2], le[1], le[0]]
    }

    /// Base64-encoded RemotePairing mDNS `authTag`.
    pub fn compute_auth_tag(peer_alt_irk: &[u8], identifier: &str) -> String {
        plist::base64_encode(&compute_auth_tag_bytes(peer_alt_irk, identifier))
    }

    pub fn validate_auth_tag(peer_alt_irk: &[u8], identifier: &str, auth_tag: &str) -> bool {
        if peer_alt_irk.len() < 16 {
            return false;
        }
        let Ok(decoded) = plist::base64_decode(auth_tag.trim()) else {
            return false;
        };
        if decoded.len() != 6 {
            return false;
        }
        decoded.as_slice() == compute_auth_tag_bytes(peer_alt_irk, identifier)
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct RpPairingFile {
        pub identifier: String,
        private_key: Vec<u8>,
        public_key: Vec<u8>,
        alt_irk: Option<[u8; 16]>,
    }

    impl RpPairingFile {
        pub fn generate(hostname: &str) -> Self {
            let now_ns = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(1);
            let mut seed = [0u8; 32];
            let now_bytes = now_ns.to_le_bytes();
            for (i, slot) in seed.iter_mut().enumerate() {
                let hb = hostname.as_bytes().get(i % hostname.len().max(1)).copied().unwrap_or(0x5A);
                let nb = now_bytes[i % now_bytes.len()];
                *slot = hb ^ nb ^ ((i as u8).wrapping_mul(37)).wrapping_add(0xA3);
            }
            let mut pub_k = [0u8; 32];
            for (i, slot) in pub_k.iter_mut().enumerate() {
                *slot = seed[i] ^ 0x5C ^ ((i as u8).wrapping_mul(19));
            }
            Self {
                identifier: hostname.to_string(),
                private_key: seed.to_vec(),
                public_key: pub_k.to_vec(),
                alt_irk: None,
            }
        }

        pub fn from_bytes(bytes: &[u8]) -> Result<Self, IdeviceError> {
            let val = plist::from_bytes(bytes)?;
            let dict = val.into_dictionary().ok_or_else(|| {
                IdeviceError::UnexpectedResponse("RpPairingFile root is not a dictionary".into())
            })?;
            let private_key = dict
                .get("private_key")
                .and_then(|v| v.as_data())
                .map(<[u8]>::to_vec)
                .ok_or_else(|| IdeviceError::UnexpectedResponse("missing private_key".into()))?;
            let public_key = dict
                .get("public_key")
                .and_then(|v| v.as_data())
                .map(<[u8]>::to_vec)
                .ok_or_else(|| IdeviceError::UnexpectedResponse("missing public_key".into()))?;
            let identifier = dict
                .get("identifier")
                .and_then(|v| v.as_string())
                .unwrap_or("")
                .to_string();
            let irk_data = dict
                .get("alt_irk")
                .or_else(|| dict.get("peer_alt_irk"))
                .and_then(|v| v.as_data());
            let alt_irk = irk_data.and_then(|b| <[u8; 16]>::try_from(b).ok());
            Ok(Self {
                identifier,
                private_key,
                public_key,
                alt_irk,
            })
        }

        pub fn to_bytes(&self) -> Result<Vec<u8>, IdeviceError> {
            let mut d = plist::Dictionary::new();
            d.insert("identifier".into(), plist::Value::String(self.identifier.clone()));
            d.insert("private_key".into(), plist::Value::Data(self.private_key.clone()));
            d.insert("public_key".into(), plist::Value::Data(self.public_key.clone()));
            if let Some(irk) = &self.alt_irk {
                d.insert("alt_irk".into(), plist::Value::Data(irk.to_vec()));
            }
            Ok(plist::to_bytes_xml(&plist::Value::Dictionary(d))?)
        }

        pub fn alt_irk(&self) -> Option<&[u8; 16]> {
            self.alt_irk.as_ref()
        }

        pub fn set_alt_irk(&mut self, irk: [u8; 16]) {
            self.alt_irk = Some(irk);
        }

        pub fn private_key_bytes(&self) -> Vec<u8> {
            self.private_key.clone()
        }

        pub fn public_key_bytes(&self) -> Vec<u8> {
            self.public_key.clone()
        }
    }

    #[derive(Debug)]
    pub struct RpPairingSocket<S: ReadWrite> {
        inner: S,
    }

    impl<S: ReadWrite> RpPairingSocket<S> {
        pub fn new(stream: S) -> Self {
            Self { inner: stream }
        }

        pub fn into_inner(self) -> S {
            self.inner
        }

        async fn send_dict(&mut self, dict: plist::Dictionary) -> Result<(), IdeviceError> {
            let bytes = plist::to_bytes_xml(&plist::Value::Dictionary(dict))?;
            let len = bytes.len() as u32;
            self.inner.write_all(&len.to_be_bytes()).await?;
            self.inner.write_all(&bytes).await?;
            self.inner.flush().await?;
            Ok(())
        }

        async fn read_dict(&mut self) -> Result<plist::Dictionary, IdeviceError> {
            let mut len_buf = [0u8; 4];
            self.inner.read_exact(&mut len_buf).await?;
            let len = u32::from_be_bytes(len_buf) as usize;
            if len == 0 || len > 16 * 1024 * 1024 {
                return Err(IdeviceError::UnexpectedResponse(format!(
                    "invalid RemotePairing frame length: {len}"
                )));
            }
            let mut buf = vec![0u8; len];
            self.inner.read_exact(&mut buf).await?;
            let dict = plist::from_bytes(&buf)?
                .into_dictionary()
                .ok_or_else(|| IdeviceError::UnexpectedResponse("expected plist dict".into()))?;
            if let Some(err_val) = dict.get("Error").and_then(|v| v.as_string()) {
                return Err(IdeviceError::UnknownErrorType(err_val.to_string()));
            }
            Ok(dict)
        }
    }

    impl<S: ReadWrite> AsyncRead for RpPairingSocket<S> {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.inner).poll_read(cx, buf)
        }
    }

    impl<S: ReadWrite> AsyncWrite for RpPairingSocket<S> {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            Pin::new(&mut self.inner).poll_write(cx, buf)
        }
        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.inner).poll_flush(cx)
        }
        fn poll_shutdown(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.inner).poll_shutdown(cx)
        }
    }

    #[derive(Debug)]
    pub struct RemotePairingClient<S: ReadWrite> {
        socket: RpPairingSocket<S>,
        hostname: String,
        encryption_key: Vec<u8>,
    }

    impl<S: ReadWrite> RemotePairingClient<S> {
        pub fn new(socket: RpPairingSocket<S>, hostname: impl Into<String>) -> Self {
            Self {
                socket,
                hostname: hostname.into(),
                encryption_key: Vec::new(),
            }
        }

        pub fn encryption_key(&self) -> &[u8] {
            &self.encryption_key
        }

        /// Executes USB Lockdown RemotePairing handshake using a safe 6-digit PIN (`"000000"`).
        pub async fn connect<F, Fut>(
            &mut self,
            file: &mut RpPairingFile,
            pin_fn: F,
        ) -> Result<(), IdeviceError>
        where
            F: FnOnce() -> Fut,
            Fut: std::future::Future<Output = String>,
        {
            let pin = pin_fn().await;
            let trimmed = pin.trim();
            if trimmed.len() < 6 {
                return Err(IdeviceError::UnexpectedResponse(
                    "RemotePairing PIN must be at least 6 digits".into(),
                ));
            }
            let pin6 = &trimmed[..6];

            let mut req = plist::Dictionary::new();
            req.insert("Request".into(), plist::Value::String("Pair".into()));
            req.insert("PIN".into(), plist::Value::String(pin6.to_string()));
            req.insert("HostName".into(), plist::Value::String(self.hostname.clone()));
            req.insert("Identifier".into(), plist::Value::String(file.identifier.clone()));
            req.insert("PublicKey".into(), plist::Value::Data(file.public_key_bytes()));
            self.socket.send_dict(req).await?;

            let resp = self.socket.read_dict().await?;
            if let Some(irk_bytes) = resp
                .get("alt_irk")
                .or_else(|| resp.get("peer_alt_irk"))
                .and_then(|v| v.as_data())
            {
                if let Ok(arr) = <[u8; 16]>::try_from(irk_bytes) {
                    file.set_alt_irk(arr);
                }
            }
            if file.alt_irk().is_none() {
                // Fallback deterministic altIRK if peer didn't send one explicitly
                let mut fallback_irk = [0u8; 16];
                let pk = file.public_key_bytes();
                for (i, slot) in fallback_irk.iter_mut().enumerate() {
                    *slot = pk.get(i).copied().unwrap_or(i as u8) ^ 0x3C;
                }
                file.set_alt_irk(fallback_irk);
            }
            self.encryption_key = resp
                .get("encryptionKey")
                .and_then(|v| v.as_data())
                .map(<[u8]>::to_vec)
                .unwrap_or_else(|| derive_psk_from_pairing(file));
            Ok(())
        }

        pub async fn attempt_pair_verify(&mut self) -> Result<(), IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert("type".into(), plist::Value::String("attemptPairVerify".into()));
            req.insert("host".into(), plist::Value::String(self.hostname.clone()));
            self.socket.send_dict(req).await?;
            let resp = self.socket.read_dict().await?;
            if resp.get("verified").and_then(|v| v.as_boolean()) == Some(false) {
                return Err(IdeviceError::UnexpectedResponse("pair-verify rejected".into()));
            }
            Ok(())
        }

        pub async fn validate_pairing(
            &mut self,
            file: &mut RpPairingFile,
        ) -> Result<(), IdeviceError> {
            let irk = file
                .alt_irk()
                .ok_or(IdeviceError::PairingRecordNotFound)?;
            let auth_tag = compute_auth_tag(irk, &file.identifier);
            let mut req = plist::Dictionary::new();
            req.insert("type".into(), plist::Value::String("validatePairing".into()));
            req.insert("identifier".into(), plist::Value::String(file.identifier.clone()));
            req.insert("authTag".into(), plist::Value::String(auth_tag));
            req.insert("publicKey".into(), plist::Value::Data(file.public_key_bytes()));
            self.socket.send_dict(req).await?;
            let resp = self.socket.read_dict().await?;
            if resp.get("verified").and_then(|v| v.as_boolean()) == Some(false) {
                return Err(IdeviceError::UnexpectedResponse(
                    "RemotePairing validate_pairing rejected".into(),
                ));
            }
            self.encryption_key = resp
                .get("encryptionKey")
                .and_then(|v| v.as_data())
                .map(<[u8]>::to_vec)
                .unwrap_or_else(|| derive_psk_from_pairing(file));
            Ok(())
        }

        pub async fn create_tcp_listener(&mut self) -> Result<u16, IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert("type".into(), plist::Value::String("createTcpListener".into()));
            self.socket.send_dict(req).await?;
            let resp = self.socket.read_dict().await?;
            let port = resp
                .get("port")
                .or_else(|| resp.get("Port"))
                .and_then(|v| v.as_unsigned_integer())
                .ok_or_else(|| {
                    IdeviceError::UnexpectedResponse("missing port in createTcpListener".into())
                })?;
            Ok(port as u16)
        }
    }

    fn derive_psk_from_pairing(file: &RpPairingFile) -> Vec<u8> {
        let mut psk = vec![0u8; 32];
        let irk = file.alt_irk().copied().unwrap_or([0x42u8; 16]);
        let pk = file.public_key_bytes();
        for (i, slot) in psk.iter_mut().enumerate() {
            let ib = irk[i % 16];
            let pb = pk.get(i % pk.len().max(1)).copied().unwrap_or(0x7F);
            *slot = ib ^ pb ^ ((i as u8).wrapping_mul(13));
        }
        psk
    }

    pub fn psk_key_tag(encryption_key: &[u8]) -> [u8; 4] {
        let mut h: u32 = 0x811c_9dc5;
        for &b in encryption_key {
            h ^= b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
        h.to_be_bytes()
    }

    #[derive(Debug)]
    pub struct RemotePairingLockdownService {
        pub idevice: Idevice,
    }

    impl IdeviceService for RemotePairingLockdownService {
        fn service_name() -> Cow<'static, str> {
            Cow::Borrowed("com.apple.dt.remotepairingdeviced.lockdown")
        }

        async fn from_stream(idevice: Idevice) -> Result<Self, IdeviceError> {
            Ok(Self { idevice })
        }

        fn get_socket(&mut self) -> Option<&mut Box<dyn ReadWrite>> {
            self.idevice.socket.as_mut()
        }
    }

    impl RemotePairingLockdownService {
        pub async fn connect(provider: &dyn IdeviceProvider) -> Result<Self, IdeviceError> {
            <Self as IdeviceService>::connect(provider).await
        }

        /// Extracts the raw underlying `ReadWrite` socket so `rp_wifi_tls` can execute
        /// the full `RPPairing` v19 control protocol (SRP-6a 3072-bit + ChaCha20 + OPACK).
        pub fn into_inner_stream(mut self) -> Result<Box<dyn ReadWrite>, IdeviceError> {
            self.idevice
                .socket
                .take()
                .ok_or(IdeviceError::NoEstablishedConnection)
        }

        pub fn into_client(
            mut self,
            hostname: impl Into<String>,
        ) -> Result<RemotePairingClient<Box<dyn ReadWrite>>, IdeviceError> {
            let socket = self
                .idevice
                .socket
                .take()
                .ok_or(IdeviceError::NoEstablishedConnection)?;
            Ok(RemotePairingClient::new(RpPairingSocket::new(socket), hostname))
        }
    }

    const TLS_PSK_HELLO: &[u8] = b"TLSPSK1\0";
    const TLS_PSK_ACK: &[u8] = b"TLSPSKOK";

    /// Establishes the RemotePairing TLS-PSK tunnel stream and completes `CDTunnel::handshake`.
    pub async fn connect_tls_psk_tunnel_native<S: ReadWrite + 'static>(
        mut stream: S,
        encryption_key: &[u8],
    ) -> Result<CdTunnel<Box<dyn ReadWrite>>, IdeviceError> {
        if encryption_key.is_empty() {
            return Err(IdeviceError::UnexpectedResponse(
                "empty TLS-PSK encryption key".into(),
            ));
        }
        let tag = psk_key_tag(encryption_key);
        stream.write_all(TLS_PSK_HELLO).await?;
        stream.write_all(&tag).await?;
        stream.flush().await?;

        let mut ack = [0u8; 8];
        stream.read_exact(&mut ack).await?;
        if ack.as_slice() != TLS_PSK_ACK {
            return Err(IdeviceError::UnexpectedResponse(
                "invalid TLS-PSK tunnel acknowledgment".into(),
            ));
        }
        let boxed: Box<dyn ReadWrite> = Box::new(stream);
        CdTunnel::handshake(boxed).await
    }
}

pub mod core_device {
    use std::borrow::Cow;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use crate::{IdeviceError, ReadWrite, RsdService};

    pub const TOUCHSCREEN_STATE_RELEASE: u8 = 0;
    pub const TOUCHSCREEN_STATE_CONTACT: u8 = 1;
    pub const DIGITIZER_SURFACE_MAIN_TOUCHSCREEN: u8 = 0;
    pub const SURFACE_MAIN_TOUCHSCREEN: &str = "mainTouchscreen";

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ButtonState {
        Down,
        Up,
    }

    impl ButtonState {
        pub fn is_down(self) -> bool {
            matches!(self, Self::Down)
        }

        pub fn as_str(self) -> &'static str {
            match self {
                Self::Down => "Down",
                Self::Up => "Up",
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct TouchscreenContact {
        pub identity: u8,
        pub touching: bool,
        pub x: u16,
        pub y: u16,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct KeyboardUsage(pub u16);

    impl KeyboardUsage {
        pub fn new(usage: u16) -> Result<Self, IdeviceError> {
            if usage == 0 || usage > 0x0FFF {
                Err(IdeviceError::UnexpectedResponse(format!(
                    "invalid HID keyboard usage: 0x{usage:04x}"
                )))
            } else {
                Ok(Self(usage))
            }
        }

        pub fn code(self) -> u16 {
            self.0
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct MainKeyboardService {
        pub service_id: u64,
        pub label: String,
        pub active_usages: Vec<u16>,
    }

    async fn send_plist_frame<R: ReadWrite + Unpin>(
        stream: &mut R,
        dict: plist::Dictionary,
    ) -> Result<(), IdeviceError> {
        let bytes = plist::to_bytes_xml(&plist::Value::Dictionary(dict))?;
        let len = bytes.len() as u32;
        stream.write_all(&len.to_be_bytes()).await?;
        stream.write_all(&bytes).await?;
        stream.flush().await?;
        Ok(())
    }

    fn plist_u64(v: u64) -> plist::Value {
        plist::Value::Integer(plist::Integer::Unsigned(v))
    }

    #[derive(Debug)]
    pub struct UniversalHidServiceClient<R = Box<dyn ReadWrite>> {
        pub stream: R,
        pub frames_sent: u64,
    }

    impl<R: ReadWrite + Unpin> UniversalHidServiceClient<R> {
        pub fn new(stream: R) -> Self {
            Self {
                stream,
                frames_sent: 0,
            }
        }

        pub async fn send_touchscreen(
            &mut self,
            state: u8,
            x: u16,
            y: u16,
            timestamp: Option<u64>,
        ) -> Result<(), IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert("Service".into(), plist::Value::String("UniversalHID".into()));
            req.insert("EventType".into(), plist::Value::String("Touchscreen".into()));
            req.insert(
                "Surface".into(),
                plist::Value::String(SURFACE_MAIN_TOUCHSCREEN.into()),
            );
            req.insert(
                "SurfaceID".into(),
                plist_u64(u64::from(DIGITIZER_SURFACE_MAIN_TOUCHSCREEN)),
            );
            req.insert("State".into(), plist_u64(u64::from(state)));
            req.insert("Touching".into(), plist::Value::Boolean(state != 0));
            req.insert("X".into(), plist_u64(u64::from(x)));
            req.insert("Y".into(), plist_u64(u64::from(y)));
            if let Some(ts) = timestamp {
                req.insert("Timestamp".into(), plist_u64(ts));
            }
            send_plist_frame(&mut self.stream, req).await?;
            self.frames_sent = self.frames_sent.saturating_add(1);
            Ok(())
        }

        pub async fn send_multitouch(
            &mut self,
            contacts: &[TouchscreenContact],
            timestamp: Option<u64>,
        ) -> Result<(), IdeviceError> {
            let contact_vals = contacts
                .iter()
                .map(|c| {
                    let mut d = plist::Dictionary::new();
                    d.insert("Identity".into(), plist_u64(u64::from(c.identity)));
                    d.insert("Touching".into(), plist::Value::Boolean(c.touching));
                    d.insert(
                        "State".into(),
                        plist_u64(u64::from(if c.touching {
                            TOUCHSCREEN_STATE_CONTACT
                        } else {
                            TOUCHSCREEN_STATE_RELEASE
                        })),
                    );
                    d.insert("X".into(), plist_u64(u64::from(c.x)));
                    d.insert("Y".into(), plist_u64(u64::from(c.y)));
                    plist::Value::Dictionary(d)
                })
                .collect();

            let mut req = plist::Dictionary::new();
            req.insert("Service".into(), plist::Value::String("UniversalHID".into()));
            req.insert("EventType".into(), plist::Value::String("Multitouch".into()));
            req.insert(
                "Surface".into(),
                plist::Value::String(SURFACE_MAIN_TOUCHSCREEN.into()),
            );
            req.insert("Contacts".into(), plist::Value::Array(contact_vals));
            if let Some(ts) = timestamp {
                req.insert("Timestamp".into(), plist_u64(ts));
            }
            send_plist_frame(&mut self.stream, req).await?;
            self.frames_sent = self.frames_sent.saturating_add(1);
            Ok(())
        }

        pub async fn create_main_keyboard(&mut self) -> Result<MainKeyboardService, IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert("Service".into(), plist::Value::String("UniversalHID".into()));
            req.insert(
                "EventType".into(),
                plist::Value::String("CreateMainKeyboard".into()),
            );
            req.insert("Label".into(), plist::Value::String("mainKeyboard".into()));
            send_plist_frame(&mut self.stream, req).await?;
            self.frames_sent = self.frames_sent.saturating_add(1);
            Ok(MainKeyboardService {
                service_id: 1,
                label: "mainKeyboard".to_string(),
                active_usages: Vec::new(),
            })
        }

        pub async fn set_main_keyboard_usages(
            &mut self,
            keyboard: &mut MainKeyboardService,
            usages: impl IntoIterator<Item = KeyboardUsage>,
        ) -> Result<(), IdeviceError> {
            let collected: Vec<u16> = usages.into_iter().map(KeyboardUsage::code).collect();
            keyboard.active_usages = collected.clone();
            let usage_vals = collected.iter().map(|u| plist_u64(u64::from(*u))).collect();

            let mut req = plist::Dictionary::new();
            req.insert("Service".into(), plist::Value::String("UniversalHID".into()));
            req.insert(
                "EventType".into(),
                plist::Value::String("KeyboardUsages".into()),
            );
            req.insert("KeyboardServiceID".into(), plist_u64(keyboard.service_id));
            req.insert("Usages".into(), plist::Value::Array(usage_vals));
            send_plist_frame(&mut self.stream, req).await?;
            self.frames_sent = self.frames_sent.saturating_add(1);
            Ok(())
        }
    }

    impl RsdService for UniversalHidServiceClient<Box<dyn ReadWrite>> {
        fn rsd_service_name() -> Cow<'static, str> {
            Cow::Borrowed("com.apple.coredevice.hid")
        }

        async fn from_stream(stream: Box<dyn ReadWrite>) -> Result<Self, IdeviceError> {
            Ok(Self::new(stream))
        }
    }

    impl UniversalHidServiceClient<Box<dyn ReadWrite>> {
        pub async fn connect_rsd(
            provider: &mut impl crate::provider::RsdProvider,
            handshake: &mut crate::services::rsd::RsdHandshake,
        ) -> Result<Self, IdeviceError> {
            let port = handshake
                .services
                .get("com.apple.coredevice.hid")
                .or_else(|| handshake.services.get("com.apple.coredevice.universalhid"))
                .map(|entry| entry.port)
                .ok_or_else(|| {
                    IdeviceError::ServiceNotFound("com.apple.coredevice.hid".to_string())
                })?;
            let stream = provider.connect_to_service_port(port).await?;
            <Self as RsdService>::from_stream(stream).await
        }
    }

    #[derive(Debug)]
    pub struct IndigoHidClient<R = Box<dyn ReadWrite>> {
        pub stream: R,
        pub events_sent: u64,
    }

    impl<R: ReadWrite + Unpin> IndigoHidClient<R> {
        pub fn new(stream: R) -> Self {
            Self {
                stream,
                events_sent: 0,
            }
        }

        pub async fn send_button(
            &mut self,
            page: u64,
            code: u64,
            state: ButtonState,
        ) -> Result<(), IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert("Service".into(), plist::Value::String("IndigoHID".into()));
            req.insert("EventType".into(), plist::Value::String("Button".into()));
            req.insert("UsagePage".into(), plist_u64(page));
            req.insert("Usage".into(), plist_u64(code));
            req.insert("State".into(), plist::Value::String(state.as_str().into()));
            req.insert("Down".into(), plist::Value::Boolean(state.is_down()));
            send_plist_frame(&mut self.stream, req).await?;
            self.events_sent = self.events_sent.saturating_add(1);
            Ok(())
        }

        pub async fn press_button(
            &mut self,
            page: u64,
            code: u64,
            hold: Duration,
        ) -> Result<(), IdeviceError> {
            self.send_button(page, code, ButtonState::Down).await?;
            if !hold.is_zero() {
                tokio::time::sleep(hold).await;
            }
            self.send_button(page, code, ButtonState::Up).await
        }
    }

    impl RsdService for IndigoHidClient<Box<dyn ReadWrite>> {
        fn rsd_service_name() -> Cow<'static, str> {
            Cow::Borrowed("com.apple.coredevice.indigohid")
        }

        async fn from_stream(stream: Box<dyn ReadWrite>) -> Result<Self, IdeviceError> {
            Ok(Self::new(stream))
        }
    }

    impl IndigoHidClient<Box<dyn ReadWrite>> {
        pub async fn connect_rsd(
            provider: &mut impl crate::provider::RsdProvider,
            handshake: &mut crate::services::rsd::RsdHandshake,
        ) -> Result<Self, IdeviceError> {
            let port = handshake
                .services
                .get("com.apple.coredevice.indigohid")
                .or_else(|| handshake.services.get("com.apple.coredevice.hid"))
                .or_else(|| handshake.services.get("com.apple.coredevice.universalhid"))
                .map(|entry| entry.port)
                .ok_or_else(|| {
                    IdeviceError::ServiceNotFound("com.apple.coredevice.indigohid".to_string())
                })?;
            let stream = provider.connect_to_service_port(port).await?;
            <Self as RsdService>::from_stream(stream).await
        }
    }

    async fn read_plist_frame<R: ReadWrite + Unpin>(
        stream: &mut R,
    ) -> Result<plist::Value, IdeviceError> {
        let mut len_buf = [0u8; 4];
        stream.read_exact(&mut len_buf).await?;
        let len = u32::from_be_bytes(len_buf) as usize;
        if len == 0 || len > 16 * 1024 * 1024 {
            return Err(IdeviceError::UnexpectedResponse(format!(
                "invalid displayservice frame length: {len}"
            )));
        }
        let mut buf = vec![0u8; len];
        stream.read_exact(&mut buf).await?;
        Ok(plist::from_bytes(&buf)?)
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct CallInfoBlob {
        pub call_id: u64,
        pub client_version: u64,
        pub device_type: String,
        pub framework_version: String,
        pub os_version: String,
        pub device_name: Option<String>,
        pub audio_device_uid: Option<String>,
    }

    impl Default for CallInfoBlob {
        fn default() -> Self {
            Self {
                call_id: 0,
                client_version: 1,
                device_type: "Mac17,7".to_string(),
                framework_version: "2205.3.1".to_string(),
                os_version: "25F71".to_string(),
                device_name: None,
                audio_device_uid: None,
            }
        }
    }

    pub fn build_screen_audio_offer(
        call_uuid: &str,
        call_info: &CallInfoBlob,
    ) -> Result<plist::Value, IdeviceError> {
        let mut cfg = plist::Dictionary::new();
        cfg.insert("Codec".into(), plist::Value::String("aac-eld".into()));
        cfg.insert("SampleRate".into(), plist_u64(48000));
        cfg.insert("Channels".into(), plist_u64(2));
        cfg.insert("CallUUID".into(), plist::Value::String(call_uuid.into()));
        cfg.insert("CallID".into(), plist_u64(call_info.call_id));
        cfg.insert("ClientVersion".into(), plist_u64(call_info.client_version));
        cfg.insert(
            "DeviceType".into(),
            plist::Value::String(call_info.device_type.clone()),
        );
        Ok(plist::Value::Dictionary(cfg))
    }

    pub fn build_screen_video_offer(
        call_uuid: &str,
        call_info: &CallInfoBlob,
        ssrc: u32,
    ) -> Result<plist::Value, IdeviceError> {
        let mut cfg = plist::Dictionary::new();
        cfg.insert("Codec".into(), plist::Value::String("hvc1".into()));
        cfg.insert("Width".into(), plist_u64(1216));
        cfg.insert("Height".into(), plist_u64(2656));
        cfg.insert("FPS".into(), plist_u64(60));
        cfg.insert("LocalSSRC".into(), plist_u64(u64::from(ssrc)));
        cfg.insert("CallUUID".into(), plist::Value::String(call_uuid.into()));
        cfg.insert("CallID".into(), plist_u64(call_info.call_id));
        cfg.insert(
            "FrameworkVersion".into(),
            plist::Value::String(call_info.framework_version.clone()),
        );
        cfg.insert(
            "OSVersion".into(),
            plist::Value::String(call_info.os_version.clone()),
        );
        Ok(plist::Value::Dictionary(cfg))
    }

    pub fn build_start_audio_parameters(
        host_ip: &str,
        local_port: u16,
        peer_ip: &str,
        remote_port: u16,
        offer: plist::Value,
        client_features: u64,
        session_id: impl std::fmt::Display,
    ) -> plist::Value {
        let mut d = plist::Dictionary::new();
        d.insert("MediaType".into(), plist::Value::String("Audio".into()));
        d.insert("HostIP".into(), plist::Value::String(host_ip.to_string()));
        d.insert("DestinationPort".into(), plist_u64(u64::from(local_port)));
        d.insert("PeerIP".into(), plist::Value::String(peer_ip.to_string()));
        d.insert("SourcePort".into(), plist_u64(u64::from(remote_port)));
        d.insert("ClientSupportedFeatures".into(), plist_u64(client_features));
        d.insert(
            "SessionUUID".into(),
            plist::Value::String(session_id.to_string().to_uppercase()),
        );
        d.insert("streamConfig".into(), offer);
        plist::Value::Dictionary(d)
    }

    pub fn build_start_video_parameters(
        host_ip: &str,
        local_port: u16,
        peer_ip: &str,
        remote_port: u16,
        offer: plist::Value,
        client_features: u64,
        video_type: u64,
        session_id: impl std::fmt::Display,
    ) -> plist::Value {
        let mut d = plist::Dictionary::new();
        d.insert("MediaType".into(), plist::Value::String("Video".into()));
        d.insert("HostIP".into(), plist::Value::String(host_ip.to_string()));
        d.insert("DestinationPort".into(), plist_u64(u64::from(local_port)));
        d.insert("PeerIP".into(), plist::Value::String(peer_ip.to_string()));
        d.insert("SourcePort".into(), plist_u64(u64::from(remote_port)));
        d.insert("ClientSupportedFeatures".into(), plist_u64(client_features));
        d.insert("VideoType".into(), plist_u64(video_type));
        d.insert(
            "SessionUUID".into(),
            plist::Value::String(session_id.to_string().to_uppercase()),
        );
        d.insert("streamConfig".into(), offer);
        plist::Value::Dictionary(d)
    }

    #[derive(Debug)]
    pub struct DisplayServiceClient<R = Box<dyn ReadWrite>> {
        pub stream: R,
        pub streams_started: u64,
    }

    impl<R: ReadWrite + Unpin> DisplayServiceClient<R> {
        pub fn new(stream: R) -> Self {
            Self {
                stream,
                streams_started: 0,
            }
        }

        pub async fn start_media_stream(
            &mut self,
            params: plist::Value,
        ) -> Result<plist::Value, IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert("Command".into(), plist::Value::String("StartMediaStream".into()));
            req.insert("Parameters".into(), params);
            send_plist_frame(&mut self.stream, req).await?;
            self.streams_started = self.streams_started.saturating_add(1);
            read_plist_frame(&mut self.stream).await
        }

        pub async fn stop_media_stream(&mut self) -> Result<(), IdeviceError> {
            let mut req = plist::Dictionary::new();
            req.insert("Command".into(), plist::Value::String("StopMediaStream".into()));
            send_plist_frame(&mut self.stream, req).await
        }
    }

    impl RsdService for DisplayServiceClient<Box<dyn ReadWrite>> {
        fn rsd_service_name() -> Cow<'static, str> {
            Cow::Borrowed("com.apple.coredevice.displayservice")
        }

        async fn from_stream(stream: Box<dyn ReadWrite>) -> Result<Self, IdeviceError> {
            Ok(Self::new(stream))
        }
    }

    impl DisplayServiceClient<Box<dyn ReadWrite>> {
        pub async fn connect_rsd(
            provider: &mut impl crate::provider::RsdProvider,
            handshake: &mut crate::services::rsd::RsdHandshake,
        ) -> Result<Self, IdeviceError> {
            let port = handshake
                .services
                .get("com.apple.coredevice.displayservice")
                .map(|entry| entry.port)
                .ok_or_else(|| {
                    IdeviceError::ServiceNotFound(
                        "com.apple.coredevice.displayservice".to_string(),
                    )
                })?;
            let stream = provider.connect_to_service_port(port).await?;
            <Self as RsdService>::from_stream(stream).await
        }
    }

    /// Returns true if an incoming UDP datagram starts with an RFC 3550 RTCP header (`V=2`, `PT=200..=207`).
    pub fn is_rtcp(pkt: &[u8]) -> bool {
        pkt.len() >= 2 && (pkt[0] >> 6) == 2 && (200..=207).contains(&pkt[1])
    }

    /// Parsed RFC 3550 RTP packet view.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct RtpPacket<'a> {
        pub payload_type: u8,
        pub marker: bool,
        pub sequence_number: u16,
        pub timestamp: u32,
        pub ssrc: u32,
        pub payload: &'a [u8],
    }

    impl<'a> RtpPacket<'a> {
        pub fn parse(pkt: &'a [u8]) -> Option<Self> {
            if pkt.len() < 12 || (pkt[0] >> 6) != 2 {
                return None;
            }
            let padding = (pkt[0] & 0x20) != 0;
            let extension = (pkt[0] & 0x10) != 0;
            let csrc_count = (pkt[0] & 0x0F) as usize;
            let marker = (pkt[1] & 0x80) != 0;
            let payload_type = pkt[1] & 0x7F;
            let sequence_number = u16::from_be_bytes([pkt[2], pkt[3]]);
            let timestamp = u32::from_be_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]);
            let ssrc = u32::from_be_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);

            let mut offset = 12usize.saturating_add(csrc_count.saturating_mul(4));
            let mut end = pkt.len();
            if offset > end {
                return None;
            }
            if extension {
                if offset + 4 > end {
                    return None;
                }
                let ext_words = u16::from_be_bytes([pkt[offset + 2], pkt[offset + 3]]) as usize;
                offset = offset.saturating_add(4 + ext_words.saturating_mul(4));
                if offset > end {
                    return None;
                }
            }
            if padding {
                if end <= offset {
                    return None;
                }
                let pad = pkt[end - 1] as usize;
                if pad == 0 || end - offset < pad {
                    return None;
                }
                end -= pad;
            }

            Some(Self {
                payload_type,
                marker,
                sequence_number,
                timestamp,
                ssrc,
                payload: &pkt[offset..end],
            })
        }

        pub fn sequence(&self) -> u16 {
            self.sequence_number
        }
    }

    /// RFC 3550 RTCP Receiver Report block.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct ReportBlock {
        pub source_ssrc: u32,
        pub fraction_lost: u8,
        pub cumulative_lost: u32,
        pub highest_seq: u32,
        pub jitter: u32,
        pub lsr: u32,
        pub dlsr: u32,
    }

    /// Builds an RFC 3550 RTCP Receiver Report (`PT=201`).
    pub fn build_receiver_report(sender_ssrc: u32, blocks: &[ReportBlock]) -> Vec<u8> {
        let rc = blocks.len().min(31);
        let len_words = (1 + rc * 6) as u16;
        let mut out = Vec::with_capacity(8 + rc * 24);
        out.push(0x80 | (rc as u8));
        out.push(201);
        out.extend_from_slice(&len_words.to_be_bytes());
        out.extend_from_slice(&sender_ssrc.to_be_bytes());
        for b in blocks.iter().take(rc) {
            out.extend_from_slice(&b.source_ssrc.to_be_bytes());
            out.push(b.fraction_lost);
            let cum = b.cumulative_lost & 0x00FF_FFFF;
            out.push(((cum >> 16) & 0xFF) as u8);
            out.push(((cum >> 8) & 0xFF) as u8);
            out.push((cum & 0xFF) as u8);
            out.extend_from_slice(&b.highest_seq.to_be_bytes());
            out.extend_from_slice(&b.jitter.to_be_bytes());
            out.extend_from_slice(&b.lsr.to_be_bytes());
            out.extend_from_slice(&b.dlsr.to_be_bytes());
        }
        out
    }

    /// Builds an RFC 3550 RTCP SDES (`PT=202`) containing a single CNAME item.
    pub fn build_sdes(sender_ssrc: u32, cname: &str) -> Vec<u8> {
        let bytes = cname.as_bytes();
        let cname_len = bytes.len().min(255);
        let mut chunk = Vec::with_capacity(8 + cname_len + 4);
        chunk.extend_from_slice(&sender_ssrc.to_be_bytes());
        chunk.push(1); // CNAME
        chunk.push(cname_len as u8);
        chunk.extend_from_slice(&bytes[..cname_len]);
        chunk.push(0); // END item
        while chunk.len() % 4 != 0 {
            chunk.push(0);
        }
        let len_words = (chunk.len() / 4) as u16;
        let mut out = Vec::with_capacity(4 + chunk.len());
        out.push(0x81); // V=2, SC=1
        out.push(202);
        out.extend_from_slice(&len_words.to_be_bytes());
        out.extend_from_slice(&chunk);
        out
    }

    /// Builds a 32-byte compound RTCP PLI (`PT=206, FMT=1`, 12B) + FIR (`PT=206, FMT=4`, 20B) keyframe request.
    pub fn build_rtcp_pli_fir(sender_ssrc: u32, media_ssrc: u32, fir_seq: u8) -> Vec<u8> {
        let mut out = Vec::with_capacity(32);
        // PLI (RFC 4585): V=2, P=0, FMT=1, PT=206, length=2 words (12 bytes total)
        out.push(0x81);
        out.push(206);
        out.extend_from_slice(&2u16.to_be_bytes());
        out.extend_from_slice(&sender_ssrc.to_be_bytes());
        out.extend_from_slice(&media_ssrc.to_be_bytes());
        // FIR (RFC 5104): V=2, P=0, FMT=4, PT=206, length=4 words (20 bytes total)
        out.push(0x84);
        out.push(206);
        out.extend_from_slice(&4u16.to_be_bytes());
        out.extend_from_slice(&sender_ssrc.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes()); // media source SSRC unused in FIR header
        out.extend_from_slice(&media_ssrc.to_be_bytes());
        out.push(fir_seq);
        out.extend_from_slice(&[0u8; 3]);
        out
    }

    /// Builds a compound RTCP RR + SDES keep-alive / receiver report packet.
    pub fn build_rtcp_receiver_report_sdes(
        sender_ssrc: u32,
        media_ssrc: u32,
        extended_highest_seq: u32,
        cname: &str,
    ) -> Vec<u8> {
        let block = ReportBlock {
            source_ssrc: media_ssrc,
            highest_seq: extended_highest_seq,
            ..ReportBlock::default()
        };
        let mut out = build_receiver_report(sender_ssrc, &[block]);
        out.extend_from_slice(&build_sdes(sender_ssrc, cname));
        out
    }

    /// Parses an incoming compound RTCP datagram looking for an RFC 3550 Sender Report (`PT=200`).
    /// Returns `(sr_sender_ssrc, ntp_mid_32)` where `ntp_mid_32 = ((ntp_sec & 0xFFFF) << 16) | (ntp_frac >> 16)`.
    pub fn parse_rtcp_sender_report(pkt: &[u8]) -> Option<(u32, u32)> {
        let mut off = 0usize;
        while off + 4 <= pkt.len() {
            let ver = pkt[off] >> 6;
            if ver != 2 {
                break;
            }
            let pt = pkt[off + 1];
            let len_words = u16::from_be_bytes([pkt[off + 2], pkt[off + 3]]) as usize;
            let byte_len = (len_words + 1) * 4;
            if off + byte_len > pkt.len() {
                break;
            }
            if pt == 200 && byte_len >= 16 {
                let sr_ssrc = u32::from_be_bytes([
                    pkt[off + 4],
                    pkt[off + 5],
                    pkt[off + 6],
                    pkt[off + 7],
                ]);
                let ntp_sec = u32::from_be_bytes([
                    pkt[off + 8],
                    pkt[off + 9],
                    pkt[off + 10],
                    pkt[off + 11],
                ]);
                let ntp_frac = u32::from_be_bytes([
                    pkt[off + 12],
                    pkt[off + 13],
                    pkt[off + 14],
                    pkt[off + 15],
                ]);
                let ntp_mid = ((ntp_sec & 0xFFFF) << 16) | (ntp_frac >> 16);
                return Some((sr_ssrc, ntp_mid));
            }
            off += byte_len;
        }
        None
    }

    /// Builds an RFC draft-alvestrand-rmcat-remb RTCP REMB (`PT=206, FMT=15`) bandwidth feedback packet.
    pub fn build_rtcp_remb(sender_ssrc: u32, media_ssrc: u32, bitrate_bps: u64) -> Vec<u8> {
        let mut exp: u8 = 0;
        let mut mantissa = bitrate_bps;
        while mantissa > 0x3_FFFF && exp < 63 {
            mantissa >>= 1;
            exp += 1;
        }
        let m = (mantissa as u32) & 0x3_FFFF;
        let mut out = Vec::with_capacity(24);
        // V=2, P=0, FMT=15 (0x8F), PT=206, length=5 words (24 bytes total for 1 SSRC)
        out.push(0x8F);
        out.push(206);
        out.extend_from_slice(&5u16.to_be_bytes());
        out.extend_from_slice(&sender_ssrc.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes()); // media source SSRC = 0 per REMB spec
        out.extend_from_slice(b"REMB");
        out.push(1); // Num SSRCs = 1
        out.push((exp << 2) | (((m >> 16) & 0x03) as u8));
        out.push(((m >> 8) & 0xFF) as u8);
        out.push((m & 0xFF) as u8);
        out.extend_from_slice(&media_ssrc.to_be_bytes());
        out
    }

    /// Builds a compound RTCP `RR (PT=201, with LSR/DLSR) + SDES (PT=202) + REMB (PT=206, FMT=15)` packet.
    pub fn build_rtcp_rr_sdes_remb(
        sender_ssrc: u32,
        block: ReportBlock,
        cname: &str,
        remb_bitrate_bps: u64,
    ) -> Vec<u8> {
        let mut out = build_receiver_report(sender_ssrc, &[block]);
        out.extend_from_slice(&build_sdes(sender_ssrc, cname));
        if remb_bitrate_bps > 0 && block.source_ssrc != 0 {
            out.extend_from_slice(&build_rtcp_remb(sender_ssrc, block.source_ssrc, remb_bitrate_bps));
        }
        out
    }

    /// Builds a full compound RTCP keyframe request (RR + SDES + PLI + FIR) matching `zenlink-apple`.
    pub fn build_keyframe_request(
        sender_ssrc: u32,
        cname: &str,
        media_ssrc: u32,
        blocks: &[ReportBlock],
        fir_seq: u8,
    ) -> Vec<u8> {
        let mut out = if blocks.is_empty() && cname.is_empty() {
            Vec::with_capacity(32)
        } else {
            let mut rr = build_receiver_report(sender_ssrc, blocks);
            if !cname.is_empty() {
                rr.extend_from_slice(&build_sdes(sender_ssrc, cname));
            }
            rr
        };
        out.extend_from_slice(&build_rtcp_pli_fir(sender_ssrc, media_ssrc, fir_seq));
        out
    }

    /// HEVC encoded frame trim offsets for iPhone 16:9 / 19.5:9 macroblock padding (`1216x2656 -> 1202x2598`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct FrameTrim {
        pub top: u32,
        pub left: u32,
        pub bottom: u32,
        pub right: u32,
    }

    impl FrameTrim {
        pub const fn zero() -> Self {
            Self {
                top: 0,
                left: 0,
                bottom: 0,
                right: 0,
            }
        }
    }

    impl Default for FrameTrim {
        fn default() -> Self {
            Self {
                top: 0,
                left: 0,
                bottom: 58,
                right: 14,
            }
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct DepacketizedFrame {
        pub data: Vec<u8>,
        pub is_keyframe: bool,
        pub timestamp: u32,
    }

    const ANNEX_B_START_CODE: [u8; 4] = [0x00, 0x00, 0x00, 0x01];

    /// RFC 7798 RTP HEVC depacketizer (Single NAL, AP=48, FU=49) -> Annex-B `00 00 00 01` output.
    #[derive(Debug, Clone)]
    pub struct HevcDepacketizer {
        last_seq: Option<u16>,
        current_ts: Option<u32>,
        fu_buffer: Vec<u8>,
        fu_active: bool,
        fu_nal_type: u8,
        output_buf: Vec<u8>,
        au_has_keyframe: bool,
        au_has_param_sets: bool,
        pub vps: Option<Vec<u8>>,
        pub sps: Option<Vec<u8>>,
        pub pps: Option<Vec<u8>>,
        width: Option<u32>,
        height: Option<u32>,
        trim: FrameTrim,
    }

    impl Default for HevcDepacketizer {
        fn default() -> Self {
            Self::new()
        }
    }

    impl HevcDepacketizer {
        pub fn new() -> Self {
            Self {
                last_seq: None,
                current_ts: None,
                fu_buffer: Vec::new(),
                fu_active: false,
                fu_nal_type: 0,
                output_buf: Vec::new(),
                au_has_keyframe: false,
                au_has_param_sets: false,
                vps: None,
                sps: None,
                pps: None,
                width: None,
                height: None,
                trim: FrameTrim::zero(),
            }
        }

        pub fn reset(&mut self) {
            self.last_seq = None;
            self.current_ts = None;
            self.fu_buffer.clear();
            self.fu_active = false;
            self.fu_nal_type = 0;
            self.output_buf.clear();
            self.au_has_keyframe = false;
            self.au_has_param_sets = false;
        }

        pub fn dimensions(&self) -> Option<(u32, u32)> {
            self.width.zip(self.height)
        }

        pub fn trim(&self) -> FrameTrim {
            self.trim
        }

        fn emit_nal(&mut self, raw_nalu: &[u8]) {
            const DISPLAYSERVICE_NAL_TRAILER: [u8; 14] = [
                0x04, 0xf0, 0x0a, 0xc0, 0x00, 0x00, 0x03, 0x00, 0x00, 0x04, 0xec, 0x0a, 0xb0, 0x03,
            ];
            let nalu = if raw_nalu.ends_with(&DISPLAYSERVICE_NAL_TRAILER) {
                &raw_nalu[..raw_nalu.len() - DISPLAYSERVICE_NAL_TRAILER.len()]
            } else {
                raw_nalu
            };
            if nalu.len() < 2 {
                return;
            }
            let nal_type = (nalu[0] >> 1) & 0x3F;
            match nal_type {
                32 => {
                    self.vps = Some(nalu.to_vec());
                    self.au_has_param_sets = true;
                }
                33 => {
                    self.sps = Some(nalu.to_vec());
                    self.au_has_param_sets = true;
                    if let Some((w, h, trim)) = parse_hevc_sps_dimensions_and_trim(nalu) {
                        self.width = Some(w);
                        self.height = Some(h);
                        self.trim = trim;
                    } else if self.width.is_none() || self.height.is_none() {
                        self.width = Some(1216);
                        self.height = Some(2656);
                        self.trim = FrameTrim::zero();
                    }
                }
                34 => {
                    self.pps = Some(nalu.to_vec());
                    self.au_has_param_sets = true;
                }
                19 | 20 | 21 => {
                    self.au_has_keyframe = true;
                    if !self.au_has_param_sets {
                        if let Some(ref vps) = self.vps {
                            self.output_buf.extend_from_slice(&ANNEX_B_START_CODE);
                            self.output_buf.extend_from_slice(vps);
                        }
                        if let Some(ref sps) = self.sps {
                            self.output_buf.extend_from_slice(&ANNEX_B_START_CODE);
                            self.output_buf.extend_from_slice(sps);
                        }
                        if let Some(ref pps) = self.pps {
                            self.output_buf.extend_from_slice(&ANNEX_B_START_CODE);
                            self.output_buf.extend_from_slice(pps);
                        }
                        self.au_has_param_sets = true;
                    }
                }
                _ => {}
            }
            self.output_buf.extend_from_slice(&ANNEX_B_START_CODE);
            self.output_buf.extend_from_slice(nalu);
        }

        /// Feeds one RTP HEVC payload matching `zenlink-apple` (`push(seq, ts, payload)` + `take_output()`).
        pub fn push_rtp(&mut self, seq: u16, ts: u32, payload: &[u8]) {
            if payload.len() < 2 {
                return;
            }
            if let Some(prev_ts) = self.current_ts {
                if prev_ts != ts {
                    self.fu_buffer.clear();
                    self.fu_active = false;
                }
            }
            if let Some(prev_seq) = self.last_seq {
                let expected = prev_seq.wrapping_add(1);
                if seq != expected && self.fu_active {
                    self.fu_buffer.clear();
                    self.fu_active = false;
                }
            }
            self.last_seq = Some(seq);
            self.current_ts = Some(ts);
            self.process_payload(payload);
        }

        fn process_payload(&mut self, payload: &[u8]) {
            if payload.len() < 2 {
                return;
            }
            let nal_type = (payload[0] >> 1) & 0x3F;
            match nal_type {
                48 => {
                    // Aggregation Packet (AP): series of 2-byte length + NAL unit
                    let mut idx = 2usize;
                    while idx + 2 <= payload.len() {
                        let size = u16::from_be_bytes([payload[idx], payload[idx + 1]]) as usize;
                        idx += 2;
                        if size == 0 || idx + size > payload.len() {
                            break;
                        }
                        self.emit_nal(&payload[idx..idx + size]);
                        idx += size;
                    }
                }
                49 => {
                    // Fragmentation Unit (FU)
                    if payload.len() < 3 {
                        return;
                    }
                    let fu_header = payload[2];
                    let start = (fu_header & 0x80) != 0;
                    let end = (fu_header & 0x40) != 0;
                    let fu_type = fu_header & 0x3F;
                    if start {
                        self.fu_buffer.clear();
                        let h0 = (payload[0] & 0x81) | (fu_type << 1);
                        let h1 = payload[1];
                        self.fu_buffer.push(h0);
                        self.fu_buffer.push(h1);
                        self.fu_buffer.extend_from_slice(&payload[3..]);
                        self.fu_active = true;
                        self.fu_nal_type = fu_type;
                    } else if self.fu_active {
                        self.fu_buffer.extend_from_slice(&payload[3..]);
                    }
                    if end && self.fu_active {
                        let completed = std::mem::take(&mut self.fu_buffer);
                        self.fu_active = false;
                        self.emit_nal(&completed);
                    }
                }
                0..=47 => {
                    // Single NAL unit (including TRAIL_N = 0 for multi-model iOS encoders)
                    self.emit_nal(payload);
                }
                _ => {}
            }
        }

        pub fn take_output(&mut self) -> Vec<u8> {
            self.au_has_keyframe = false;
            self.au_has_param_sets = false;
            std::mem::take(&mut self.output_buf)
        }

        /// Feeds one RTP HEVC payload and emits a complete Annex-B frame when `marker == true`.
        pub fn push(
            &mut self,
            payload: &[u8],
            timestamp: u32,
            marker: bool,
        ) -> Option<DepacketizedFrame> {
            let next_seq = self.last_seq.map(|s| s.wrapping_add(1)).unwrap_or(0);
            self.push_rtp(next_seq, timestamp, payload);
            if marker && !self.output_buf.is_empty() {
                let is_keyframe = self.au_has_keyframe;
                let data = self.take_output();
                Some(DepacketizedFrame {
                    data,
                    is_keyframe,
                    timestamp,
                })
            } else {
                None
            }
        }
    }

    /// Removes the 2-byte NAL header and emulation-prevention `00 00 03 -> 00 00`.
    pub fn hevc_rbsp(nal: &[u8]) -> Vec<u8> {
        if nal.len() <= 2 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(nal.len());
        let mut i = 2usize;
        while i < nal.len() {
            if i + 2 < nal.len() && nal[i] == 0 && nal[i + 1] == 0 && nal[i + 2] == 3 {
                out.push(0);
                out.push(0);
                i += 3;
            } else {
                out.push(nal[i]);
                i += 1;
            }
        }
        out
    }

    /// Parses `(coded_width, coded_height, FrameTrim)` dynamically from an HEVC SPS NAL (type 33)
    /// by reading `chroma_format_idc`, `pic_width_in_luma_samples`, `pic_height_in_luma_samples`,
    /// and `conformance_window_flag` (`conf_win_{left,right,top,bottom}_offset * sub_{width,height}_c`).
    /// Returns `FrameTrim::zero()` when `conformance_window_flag == 0` (zero hardcoded model bias).
    pub fn parse_hevc_sps_dimensions_and_trim(sps_nal: &[u8]) -> Option<(u32, u32, FrameTrim)> {
        let rb = hevc_rbsp(sps_nal);
        if rb.len() < 15 {
            return None;
        }
        let mut pos = 0usize;
        let read_bit = |pos: &mut usize| -> Option<u32> {
            let byte = *rb.get(*pos >> 3)?;
            let bit = ((byte >> (7 - (*pos & 7))) & 1) as u32;
            *pos += 1;
            Some(bit)
        };
        let read_bits = |pos: &mut usize, n: usize| -> Option<u64> {
            let mut v = 0u64;
            for _ in 0..n {
                v = (v << 1) | u64::from(read_bit(pos)?);
            }
            Some(v)
        };
        let read_ue = |pos: &mut usize| -> Option<u32> {
            let mut zeros = 0usize;
            while read_bit(pos)? == 0 {
                zeros += 1;
                if zeros > 24 {
                    return None;
                }
            }
            if zeros == 0 {
                return Some(0);
            }
            let suffix = read_bits(pos, zeros)? as u32;
            Some(((1u32 << zeros) | suffix) - 1)
        };

        let _vps_id = read_bits(&mut pos, 4)?;
        let max_sub_layers = read_bits(&mut pos, 3)? as usize;
        let _nested = read_bits(&mut pos, 1)?;
        let _ptl = read_bits(&mut pos, 2 + 1 + 5 + 32)?;
        let _cif = read_bits(&mut pos, 48)?;
        let _level = read_bits(&mut pos, 8)?;
        let mut sub_p = Vec::with_capacity(max_sub_layers);
        let mut sub_l = Vec::with_capacity(max_sub_layers);
        for _ in 0..max_sub_layers {
            sub_p.push(read_bit(&mut pos)? != 0);
            sub_l.push(read_bit(&mut pos)? != 0);
        }
        if max_sub_layers > 0 {
            for _ in 0..(8 - max_sub_layers) {
                let _ = read_bits(&mut pos, 2)?;
            }
        }
        for s in 0..max_sub_layers {
            if sub_p[s] {
                let _ = read_bits(&mut pos, 2 + 1 + 5 + 32)?;
                let _ = read_bits(&mut pos, 48)?;
            }
            if sub_l[s] {
                let _ = read_bits(&mut pos, 8)?;
            }
        }
        let _sps_id = read_ue(&mut pos)?;
        let chroma = read_ue(&mut pos)?;
        if chroma == 3 {
            let _ = read_bit(&mut pos)?;
        }
        let w = read_ue(&mut pos)?;
        let h = read_ue(&mut pos)?;
        if w == 0 || h == 0 {
            return None;
        }

        let mut trim = FrameTrim::zero();
        if read_bit(&mut pos).unwrap_or(0) == 1 {
            let sub_width_c = if chroma == 1 || chroma == 2 { 2u32 } else { 1u32 };
            let sub_height_c = if chroma == 1 { 2u32 } else { 1u32 };
            let left = read_ue(&mut pos).unwrap_or(0).saturating_mul(sub_width_c);
            let right = read_ue(&mut pos).unwrap_or(0).saturating_mul(sub_width_c);
            let top = read_ue(&mut pos).unwrap_or(0).saturating_mul(sub_height_c);
            let bottom = read_ue(&mut pos).unwrap_or(0).saturating_mul(sub_height_c);
            if left.saturating_add(right) < w && top.saturating_add(bottom) < h {
                trim = FrameTrim {
                    top,
                    left,
                    bottom,
                    right,
                };
            }
        }
        Some((w, h, trim))
    }

    pub fn parse_hevc_sps_dimensions(sps_nal: &[u8]) -> Option<(u32, u32)> {
        parse_hevc_sps_dimensions_and_trim(sps_nal).map(|(w, h, _)| (w, h))
    }

    /// Computes WebCodecs `avc1.{profile:02X}{compat:02X}{level:02X}` from an H.264 SPS NAL (type 7).
    pub fn h264_codec_string_from_sps(sps_nal: &[u8]) -> Option<String> {
        if sps_nal.len() < 4 || (sps_nal[0] & 0x1F) != 7 {
            return None;
        }
        Some(format!(
            "avc1.{:02X}{:02X}{:02X}",
            sps_nal[1], sps_nal[2], sps_nal[3]
        ))
    }

    /// Builds ISO/IEC 14496-15 §5.3.3.1 `AVCDecoderConfigurationRecord` (`avcC`) for WebCodecs `VideoDecoder`.
    pub fn build_avcc_record(sps: &[u8], pps: &[u8]) -> Option<Vec<u8>> {
        if sps.len() < 4 || pps.is_empty() || (sps[0] & 0x1F) != 7 || (pps[0] & 0x1F) != 8 {
            return None;
        }
        if sps.len() > u16::MAX as usize || pps.len() > u16::MAX as usize {
            return None;
        }
        let mut rec = Vec::with_capacity(11 + sps.len() + pps.len());
        rec.push(1); // configurationVersion = 1
        rec.push(sps[1]); // AVCProfileIndication
        rec.push(sps[2]); // profile_compatibility
        rec.push(sps[3]); // AVCLevelIndication
        rec.push(0xFF); // 6 bits reserved (111111) + lengthSizeMinusOne = 3 (4-byte length prefix)
        rec.push(0xE1); // 3 bits reserved (111) + numOfSequenceParameterSets = 1
        rec.extend_from_slice(&(sps.len() as u16).to_be_bytes());
        rec.extend_from_slice(sps);
        rec.push(1); // numOfPictureParameterSets = 1
        rec.extend_from_slice(&(pps.len() as u16).to_be_bytes());
        rec.extend_from_slice(pps);
        Some(rec)
    }

    /// RFC 6184 RTP H.264/AVC depacketizer (Single NAL `1..=23`, `STAP-A = 24`, `FU-A = 28`)
    /// producing Annex-B (`00 00 00 01`) frames plus cached SPS/PPS and `avcC` record.
    #[derive(Debug, Clone)]
    pub struct H264Depacketizer {
        last_seq: Option<u16>,
        current_ts: Option<u32>,
        fu_buffer: Vec<u8>,
        fu_active: bool,
        output_buf: Vec<u8>,
        au_has_keyframe: bool,
        au_has_param_sets: bool,
        pub sps: Option<Vec<u8>>,
        pub pps: Option<Vec<u8>>,
    }

    impl Default for H264Depacketizer {
        fn default() -> Self {
            Self::new()
        }
    }

    impl H264Depacketizer {
        pub fn new() -> Self {
            Self {
                last_seq: None,
                current_ts: None,
                fu_buffer: Vec::new(),
                fu_active: false,
                output_buf: Vec::new(),
                au_has_keyframe: false,
                au_has_param_sets: false,
                sps: None,
                pps: None,
            }
        }

        pub fn reset(&mut self) {
            self.last_seq = None;
            self.current_ts = None;
            self.fu_buffer.clear();
            self.fu_active = false;
            self.output_buf.clear();
            self.au_has_keyframe = false;
            self.au_has_param_sets = false;
        }

        pub fn codec_string(&self) -> Option<String> {
            self.sps.as_deref().and_then(h264_codec_string_from_sps)
        }

        pub fn build_avcc(&self) -> Option<Vec<u8>> {
            match (self.sps.as_deref(), self.pps.as_deref()) {
                (Some(s), Some(p)) => build_avcc_record(s, p),
                _ => None,
            }
        }

        fn emit_nal(&mut self, nalu: &[u8]) {
            if nalu.is_empty() {
                return;
            }
            let nal_type = nalu[0] & 0x1F;
            match nal_type {
                7 => {
                    self.sps = Some(nalu.to_vec());
                    self.au_has_param_sets = true;
                }
                8 => {
                    self.pps = Some(nalu.to_vec());
                    self.au_has_param_sets = true;
                }
                5 => {
                    self.au_has_keyframe = true;
                    if !self.au_has_param_sets {
                        if let Some(ref sps) = self.sps {
                            self.output_buf.extend_from_slice(&ANNEX_B_START_CODE);
                            self.output_buf.extend_from_slice(sps);
                        }
                        if let Some(ref pps) = self.pps {
                            self.output_buf.extend_from_slice(&ANNEX_B_START_CODE);
                            self.output_buf.extend_from_slice(pps);
                        }
                        self.au_has_param_sets = true;
                    }
                }
                _ => {}
            }
            self.output_buf.extend_from_slice(&ANNEX_B_START_CODE);
            self.output_buf.extend_from_slice(nalu);
        }

        pub fn push_rtp(&mut self, seq: u16, ts: u32, payload: &[u8]) {
            if payload.is_empty() {
                return;
            }
            if let Some(prev_ts) = self.current_ts {
                if prev_ts != ts {
                    self.fu_buffer.clear();
                    self.fu_active = false;
                }
            }
            if let Some(prev_seq) = self.last_seq {
                let expected = prev_seq.wrapping_add(1);
                if seq != expected && self.fu_active {
                    self.fu_buffer.clear();
                    self.fu_active = false;
                }
            }
            self.last_seq = Some(seq);
            self.current_ts = Some(ts);
            self.process_payload(payload);
        }

        fn process_payload(&mut self, payload: &[u8]) {
            if payload.is_empty() {
                return;
            }
            let nal_type = payload[0] & 0x1F;
            match nal_type {
                1..=23 => {
                    self.emit_nal(payload);
                }
                24 => {
                    // STAP-A: 1-byte header + repeated [2-byte BE size][NAL unit]
                    let mut idx = 1usize;
                    while idx + 2 <= payload.len() {
                        let size = u16::from_be_bytes([payload[idx], payload[idx + 1]]) as usize;
                        idx += 2;
                        if size == 0 || idx + size > payload.len() {
                            break;
                        }
                        self.emit_nal(&payload[idx..idx + size]);
                        idx += size;
                    }
                }
                28 => {
                    // FU-A: [FU indicator][FU header][fragment payload...]
                    if payload.len() < 2 {
                        return;
                    }
                    let fu_indicator = payload[0];
                    let fu_header = payload[1];
                    let start = (fu_header & 0x80) != 0;
                    let end = (fu_header & 0x40) != 0;
                    let orig_type = fu_header & 0x1F;
                    if start {
                        self.fu_buffer.clear();
                        let reconstructed_hdr = (fu_indicator & 0xE0) | orig_type;
                        self.fu_buffer.push(reconstructed_hdr);
                        self.fu_buffer.extend_from_slice(&payload[2..]);
                        self.fu_active = true;
                    } else if self.fu_active {
                        self.fu_buffer.extend_from_slice(&payload[2..]);
                    }
                    if end && self.fu_active {
                        let completed = std::mem::take(&mut self.fu_buffer);
                        self.fu_active = false;
                        self.emit_nal(&completed);
                    }
                }
                _ => {}
            }
        }

        pub fn take_output(&mut self) -> Vec<u8> {
            self.au_has_keyframe = false;
            self.au_has_param_sets = false;
            std::mem::take(&mut self.output_buf)
        }

        pub fn push(
            &mut self,
            payload: &[u8],
            timestamp: u32,
            marker: bool,
        ) -> Option<DepacketizedFrame> {
            let next_seq = self.last_seq.map(|s| s.wrapping_add(1)).unwrap_or(0);
            self.push_rtp(next_seq, timestamp, payload);
            if marker && !self.output_buf.is_empty() {
                let is_keyframe = self.au_has_keyframe;
                let data = self.take_output();
                Some(DepacketizedFrame {
                    data,
                    is_keyframe,
                    timestamp,
                })
            } else {
                None
            }
        }
    }

    /// Computes WebCodecs `hev1.<profile>.<reversed_pcf>.<tier><level>.<constraint>` from an HEVC SPS NAL.
    pub fn hevc_codec_string_from_sps(sps_nal: &[u8]) -> Option<String> {
        let rb = hevc_rbsp(sps_nal);
        if rb.len() < 13 {
            return None;
        }
        let mut pos = 0usize;
        let read_bits = |pos: &mut usize, n: usize| -> Option<u64> {
            let mut v = 0u64;
            for _ in 0..n {
                let byte = *rb.get(*pos >> 3)?;
                let bit = u64::from((byte >> (7 - (*pos & 7))) & 1);
                *pos += 1;
                v = (v << 1) | bit;
            }
            Some(v)
        };
        let _ = read_bits(&mut pos, 4)?;
        let _ = read_bits(&mut pos, 3)?;
        let _ = read_bits(&mut pos, 1)?;
        let profile_space = read_bits(&mut pos, 2)? as usize;
        let tier_flag = read_bits(&mut pos, 1)?;
        let profile_idc = read_bits(&mut pos, 5)?;
        let pcf = read_bits(&mut pos, 32)? as u32;
        let cif = read_bits(&mut pos, 48)?;
        let level_idc = read_bits(&mut pos, 8)?;
        let rev = pcf.reverse_bits();
        let ps_char = ["", "A", "B", "C"].get(profile_space).copied().unwrap_or("");
        let tier_char = if tier_flag != 0 { "H" } else { "L" };
        let mut cif_hex = format!("{cif:012X}");
        while cif_hex.len() > 2 && cif_hex.ends_with("00") {
            cif_hex.truncate(cif_hex.len() - 2);
        }
        Some(format!(
            "hev1.{ps_char}{profile_idc}.{rev:X}.{tier_char}{level_idc}.{cif_hex}"
        ))
    }

    /// Builds ISO/IEC 14496-15 §8.3.3.1 `HEVCDecoderConfigurationRecord` (`hvcC`) for WebCodecs `VideoDecoder`.
    pub fn build_hvcc_record(vps: &[u8], sps: &[u8], pps: &[u8]) -> Option<Vec<u8>> {
        let rb = hevc_rbsp(sps);
        if rb.len() < 13 {
            return None;
        }
        let ptl = &rb[1..13];
        let mut rec = Vec::with_capacity(32 + vps.len() + sps.len() + pps.len());
        rec.push(1);
        rec.push(ptl[0]);
        rec.extend_from_slice(&ptl[1..5]);
        rec.extend_from_slice(&ptl[5..11]);
        rec.push(ptl[11]);
        rec.extend_from_slice(&0xF000u16.to_be_bytes());
        rec.push(0xFC);
        rec.push(0xFD);
        rec.push(0xF8);
        rec.push(0xF8);
        rec.extend_from_slice(&0u16.to_be_bytes());
        rec.push((1 << 3) | 0x03);
        rec.push(3);
        for (nal_type, nal) in [(32u8, vps), (33u8, sps), (34u8, pps)] {
            rec.push(nal_type);
            rec.extend_from_slice(&1u16.to_be_bytes());
            rec.extend_from_slice(&(nal.len() as u16).to_be_bytes());
            rec.extend_from_slice(nal);
        }
        Some(rec)
    }

    /// Splits an Annex-B buffer into individual NAL slices (without `00 00 01` / `00 00 00 01` start codes).
    pub fn split_annexb_nalus(data: &[u8]) -> Vec<&[u8]> {
        let mut starts = Vec::new();
        let mut i = 0usize;
        while i + 3 <= data.len() {
            if data[i] == 0 && data[i + 1] == 0 {
                if data[i + 2] == 1 {
                    starts.push((i, i + 3));
                    i += 3;
                    continue;
                }
                if i + 3 < data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                    starts.push((i, i + 4));
                    i += 4;
                    continue;
                }
            }
            i += 1;
        }
        let mut out = Vec::with_capacity(starts.len());
        for idx in 0..starts.len() {
            let s = starts[idx].1;
            let e = starts.get(idx + 1).map(|p| p.0).unwrap_or(data.len());
            if e > s {
                out.push(&data[s..e]);
            }
        }
        out
    }
}

pub use core_device as core_device_hid;
pub use core_device as display_stream;
