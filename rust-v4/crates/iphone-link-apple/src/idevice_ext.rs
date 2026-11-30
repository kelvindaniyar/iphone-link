//! App-side helpers that fill gaps in the official `idevice` crate.

use std::path::PathBuf;

use idevice::pairing_file::PairingFile;

/// System lockdown directories where usbmuxd / Apple Mobile Device Service store pair records.
pub fn system_lockdown_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if cfg!(windows) {
        let base = std::env::var_os("ALLUSERSPROFILE")
            .or_else(|| std::env::var_os("ProgramData"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        dirs.push(base.join("Apple").join("Lockdown"));
    } else if cfg!(target_os = "macos") {
        dirs.push(PathBuf::from("/var/db/lockdown"));
    } else {
        dirs.push(PathBuf::from("/var/lib/lockdown"));
    }
    dirs
}

/// Reads `<lockdown dir>/<udid>.plist` directly (fallback when usbmuxd cannot serve the record).
/// Returns `None` for malformed UDIDs so a caller-supplied value can never escape the directory.
pub fn load_pairing_from_lockdown_dir(udid: &str) -> Option<PairingFile> {
    let udid = udid.trim();
    if udid.is_empty() || !udid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    system_lockdown_dirs()
        .into_iter()
        .map(|d| d.join(format!("{udid}.plist")))
        .find_map(|p| PairingFile::read_from_file(&p).ok())
}

/// Lockdown queries the official client does not wrap.
#[allow(async_fn_in_trait)]
pub trait LockdownExt {
    /// `DeveloperModeStatus` from the `com.apple.security.mac.amfi` lockdown domain.
    async fn get_developer_mode_status(&mut self) -> Result<bool, idevice::IdeviceError>;
}

impl LockdownExt for idevice::lockdown::LockdownClient {
    async fn get_developer_mode_status(&mut self) -> Result<bool, idevice::IdeviceError> {
        let v = self
            .get_value(Some("DeveloperModeStatus"), Some("com.apple.security.mac.amfi"))
            .await?;
        v.as_boolean().ok_or_else(|| {
            idevice::IdeviceError::UnexpectedResponse("DeveloperModeStatus is not a boolean".into())
        })
    }
}

/// RSD service name of the iOS 17+ cryptex daemon.
pub const CRYPTEXD_SERVICE_NAME: &str = "com.apple.security.cryptexd.remote";

/// Progress events of [`install_ddi_with_progress`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DdiInstallProgress {
    CheckingChipId,
    ReadingNonce,
    RequestingTss,
    UploadingAsset { label: &'static str, sent: usize, total: usize },
    WaitingMountReply,
}

/// Personalizes and installs the Cryptex1 DeveloperDiskImage, reporting each step.
///
/// Mirrors `idevice::cryptexd::install_ddi`; when `verify_installed` is set the cryptex
/// list is re-read afterwards and a missing DDI is reported as `ImageNotMounted`.
pub async fn install_ddi_with_progress(
    provider: &mut impl idevice::provider::RsdProvider,
    handshake: &mut idevice::rsd::RsdHandshake,
    assets: &idevice::cryptexd::Cryptex1Assets,
    verify_installed: bool,
    mut on_progress: impl FnMut(DdiInstallProgress),
) -> Result<(), idevice::IdeviceError> {
    use idevice::cryptexd::{CryptexInstallRequest, CryptexdClient, CryptexdError};
    use idevice::{IdeviceError, ReadWrite, RsdService as _};

    async fn client(
        provider: &mut impl idevice::provider::RsdProvider,
        handshake: &mut idevice::rsd::RsdHandshake,
    ) -> Result<CryptexdClient<Box<dyn ReadWrite>>, IdeviceError> {
        CryptexdClient::connect_rsd(provider, handshake).await
    }

    on_progress(DdiInstallProgress::CheckingChipId);
    let chip = client(provider, handshake).await?.read_personalization_identifiers().await?;
    on_progress(DdiInstallProgress::ReadingNonce);
    let nonce = client(provider, handshake).await?.cryptex_nonce(assets.nonce_domain()?).await?;

    on_progress(DdiInstallProgress::RequestingTss);
    let mut tss = idevice::tss::TSSRequest::new();
    tss.add_cryptex1_tags(&assets.build_identity, &chip, &nonce)?;
    let response = tss
        .send()
        .await?
        .into_dictionary()
        .ok_or(CryptexdError::MissingField("(TSS response)"))?;
    let im4m = response
        .get("Cryptex1,Ticket")
        .or_else(|| response.get("ApImg4Ticket"))
        .and_then(|v| v.as_data())
        .ok_or(CryptexdError::MissingField("Cryptex1,Ticket"))?
        .to_vec();

    // cryptexd pushes all payloads inside a single `install` routine; report its bounds.
    let total = assets.image.len();
    on_progress(DdiInstallProgress::UploadingAsset { label: "image", sent: 0, total });
    let request = CryptexInstallRequest::new(
        assets.image.clone(),
        assets.trustcache.clone(),
        im4m,
        assets.info.clone(),
        assets.volumehash.clone(),
        assets.cryptex1_properties()?,
    );
    let install = client(provider, handshake).await?.install(request);
    on_progress(DdiInstallProgress::WaitingMountReply);
    install.await?;
    on_progress(DdiInstallProgress::UploadingAsset { label: "image", sent: total, total });

    if verify_installed && idevice::cryptexd::installed_ddi(provider, handshake).await?.is_none() {
        return Err(IdeviceError::ImageNotMounted);
    }
    Ok(())
}

/// Test fixture: adds the fields a usbmuxd pair record always carries (PEM-wrapped placeholder
/// certificates/keys) to a mock record, so the official `PairingFile` parser accepts it.
#[cfg(test)]
pub(crate) fn fill_mock_pair_record(pair: &mut plist::Dictionary) {
    const PEM_CERT: &[u8] = b"-----BEGIN CERTIFICATE-----\nTU9DSw==\n-----END CERTIFICATE-----\n";
    const PEM_KEY: &[u8] = b"-----BEGIN PRIVATE KEY-----\nTU9DSw==\n-----END PRIVATE KEY-----\n";
    let defaults: [(&str, plist::Value); 8] = [
        ("DeviceCertificate", plist::Value::Data(PEM_CERT.to_vec())),
        ("HostCertificate", plist::Value::Data(PEM_CERT.to_vec())),
        ("RootCertificate", plist::Value::Data(PEM_CERT.to_vec())),
        ("HostPrivateKey", plist::Value::Data(PEM_KEY.to_vec())),
        ("RootPrivateKey", plist::Value::Data(PEM_KEY.to_vec())),
        ("HostID", plist::Value::String("MOCK-HOST-ID".into())),
        ("SystemBUID", plist::Value::String("MOCK-BUID".into())),
        ("WiFiMACAddress", plist::Value::String("00:00:00:00:00:00".into())),
    ];
    for (k, v) in defaults {
        if !pair.contains_key(k) {
            pair.insert(k.into(), v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_pair_record_parses_with_official_parser() {
        let mut pair = plist::Dictionary::new();
        fill_mock_pair_record(&mut pair);
        let bytes = crate::plist_ext::to_bytes_xml(&plist::Value::Dictionary(pair)).unwrap();
        PairingFile::from_bytes(&bytes).expect("fixture must parse");
    }

    #[test]
    fn rejects_path_traversal_udid() {
        assert!(load_pairing_from_lockdown_dir("../../etc/passwd").is_none());
        assert!(load_pairing_from_lockdown_dir("").is_none());
    }
}
