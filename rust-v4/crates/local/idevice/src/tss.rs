//! Native Rust Apple TSS (`gs.apple.com/TSS/controller?action=2`) Personalization Client.
//!
//! Supports BOTH:
//! - **Personalized DDI (`iOS 17–26`):** `ApImg4Ticket` personalization (`ApBoardID`, `ApChipID`,
//!   `ApECID`, `ApNonce`, `Ap,*`, `Manifest` + `RestoreRequestRules`).
//! - **Cryptex1 DDI (`iOS 27+`):** `Cryptex1,Ticket` personalization (`@Cryptex1,Ticket`,
//!   `Cryptex1,UDID`, `Cryptex1,Nonce`, `Cryptex1,*`, personalized `Cryptex1,*` manifest digests).
//!
//! Uses pure Win32 WinHTTP (`crate::win_http`) — zero external crates, zero PowerShell/curl/Python.
//! Supports `IPHONE_LINK_TSS_URL` override for offline Mock Test M-3 verification.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::IdeviceError;

/// Primary Apple TSS endpoint (matches `libauthinstall` / `pymobiledevice3`).
pub const TSS_CONTROLLER_ACTION_URL: &str = "http://gs.apple.com/TSS/controller?action=2";
/// HTTPS fallback endpoint if port 80 is blocked or redirected.
pub const TSS_CONTROLLER_ACTION_URL_HTTPS: &str = "https://gs.apple.com/TSS/controller?action=2";
/// Client version string matching modern Xcode / `libauthinstall`.
pub const TSS_CLIENT_VERSION_STRING: &str = "libauthinstall-1104.0.9";
/// Environment override for offline/local TSS mock servers.
pub const ENV_TSS_URL: &str = "IPHONE_LINK_TSS_URL";

const CRYPTEX_VARIANT_SUFFIX: &str = "Developer Disk Image Cryptex";

/// Device AppleImage4 chip instance returned by `cryptexd` `read-personalization-id`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChipInstance {
    pub chip_id: u64,
    pub ecid: u64,
    pub board_id: u64,
    pub production_mode: bool,
    pub security_mode: bool,
    pub security_domain: u64,
}

/// Builds the 16-byte `Cryptex1,UDID` = `chip_id.to_be_bytes() || ecid.to_be_bytes()`.
pub fn cryptex1_udid(chip: &ChipInstance) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0..8].copy_from_slice(&chip.chip_id.to_be_bytes());
    out[8..16].copy_from_slice(&chip.ecid.to_be_bytes());
    out
}

/// Parses an integer stored in a plist either as `Value::Integer` or decimal/hex `Value::String`.
pub fn parse_plist_u64(val: &plist::Value) -> Option<u64> {
    if let Some(u) = val.as_unsigned_integer() {
        return Some(u);
    }
    if let Some(i) = val.as_signed_integer() {
        if i >= 0 {
            return Some(i as u64);
        }
    }
    if let Some(s) = val.as_string() {
        let t = s.trim();
        if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
            return u64::from_str_radix(hex, 16).ok();
        }
        return t.parse::<u64>().ok();
    }
    None
}

fn new_tss_uuid() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x5A5A_1234_5678_9ABC);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let a = (nanos >> 16) as u32;
    let b = ((nanos ^ seq) & 0xFFFF) as u16;
    let c = 0x4000u16 | (((nanos >> 8) ^ seq) as u16 & 0x0FFF);
    let d = 0x8000u16 | ((seq.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 48) as u16 & 0x3FFF);
    let e = nanos.wrapping_mul(6364136223846793005).wrapping_add(seq) & 0x0000_FFFF_FFFF_FFFF;
    format!("{a:08X}-{b:04X}-{c:04X}-{d:04X}-{e:012X}")
}

/// Selects the Cryptex1 build identity from `BuildManifest.plist` whose `Info.Variant`
/// ends with `"Developer Disk Image Cryptex"`.
pub fn select_cryptex_build_identity(
    manifest: &plist::Dictionary,
) -> Result<&plist::Dictionary, IdeviceError> {
    let identities = manifest
        .get("BuildIdentities")
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            IdeviceError::UnexpectedResponse("missing BuildIdentities in BuildManifest".into())
        })?;
    identities
        .iter()
        .filter_map(|v| v.as_dictionary())
        .find(|d| {
            d.get("Info")
                .and_then(|v| v.as_dictionary())
                .and_then(|info| info.get("Variant"))
                .and_then(|v| v.as_string())
                .map(|s| s.ends_with(CRYPTEX_VARIANT_SUFFIX))
                .unwrap_or(false)
        })
        .or_else(|| {
            identities
                .iter()
                .filter_map(|v| v.as_dictionary())
                .find(|d| d.get("Cryptex1,ChipID").is_some())
        })
        .or_else(|| {
            identities
                .iter()
                .filter_map(|v| v.as_dictionary())
                .find(|d| d.get("Manifest").is_some())
        })
        .ok_or_else(|| {
            IdeviceError::UnexpectedResponse(
                "no Developer Disk Image Cryptex identity found in BuildManifest".into(),
            )
        })
}

/// Selects the Personalized build identity matching `(board_id, chip_id)` from `BuildManifest.plist`.
pub fn select_personalized_build_identity(
    manifest: &plist::Dictionary,
    board_id: u64,
    chip_id: u64,
) -> Result<&plist::Dictionary, IdeviceError> {
    let identities = manifest
        .get("BuildIdentities")
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            IdeviceError::UnexpectedResponse("missing BuildIdentities in BuildManifest".into())
        })?;

    if let Some(exact) = identities.iter().filter_map(|v| v.as_dictionary()).find(|d| {
        let b = d.get("ApBoardID").and_then(parse_plist_u64);
        let c = d.get("ApChipID").and_then(parse_plist_u64);
        b == Some(board_id) && c == Some(chip_id)
    }) {
        return Ok(exact);
    }

    // If none of the identities specify ApBoardID/ApChipID (minimal manifest), accept first with Manifest.
    let any_has_ids = identities
        .iter()
        .filter_map(|v| v.as_dictionary())
        .any(|d| d.get("ApBoardID").is_some() && d.get("ApChipID").is_some());
    if !any_has_ids {
        if let Some(first) = identities
            .iter()
            .filter_map(|v| v.as_dictionary())
            .find(|d| d.get("Manifest").is_some())
        {
            return Ok(first);
        }
    }

    Err(IdeviceError::UnexpectedResponse(format!(
        "No matching Personalized BuildIdentity for BoardID=0x{board_id:X}, ChipID=0x{chip_id:X}"
    )))
}

/// Applies Apple `RestoreRequestRules` to a manifest component entry before TSS signing.
pub fn apply_restore_request_rules(
    tss_entry: &mut plist::Dictionary,
    rules: &[plist::Value],
    production_mode: bool,
    security_mode: bool,
) {
    for rule_val in rules {
        let Some(rule) = rule_val.as_dictionary() else {
            continue;
        };
        let Some(conditions) = rule.get("Conditions").and_then(|v| v.as_dictionary()) else {
            continue;
        };
        let mut fulfilled = true;
        for (ckey, cval) in conditions {
            let expected = match ckey.as_str() {
                "ApRawProductionMode" | "ApCurrentProductionMode" => Some(plist::Value::Boolean(production_mode)),
                "ApRawSecurityMode" => Some(plist::Value::Boolean(security_mode)),
                "ApRequiresImage4" => Some(plist::Value::Boolean(true)),
                "ApDemotionPolicyOverride" | "ApInRomDFU" => Some(plist::Value::Boolean(false)),
                _ => None,
            };
            let matches = match (expected, cval) {
                (Some(plist::Value::Boolean(a)), plist::Value::Boolean(b)) => a && (a == *b),
                (Some(ref a), b) => a == b,
                _ => false,
            };
            if !matches {
                fulfilled = false;
                break;
            }
        }
        if !fulfilled {
            continue;
        }
        if let Some(actions) = rule.get("Actions").and_then(|v| v.as_dictionary()) {
            for (akey, aval) in actions {
                if aval.as_unsigned_integer() == Some(255) || aval.as_signed_integer() == Some(255) {
                    continue;
                }
                tss_entry.insert(akey.clone(), aval.clone());
            }
        }
    }
}

/// Builds the complete Personalized DDI (`iOS 17–26`) TSS request dictionary.
pub fn build_personalized_tss_request(
    build_manifest: &plist::Dictionary,
    identifiers: &plist::Dictionary,
    nonce: &[u8],
    ecid: u64,
) -> Result<plist::Dictionary, IdeviceError> {
    let board_id = identifiers
        .get("BoardId")
        .or_else(|| identifiers.get("ApBoardID"))
        .and_then(parse_plist_u64)
        .ok_or_else(|| {
            IdeviceError::UnexpectedResponse("missing BoardId in PersonalizationIdentifiers".into())
        })?;
    let chip_id = identifiers
        .get("ChipID")
        .or_else(|| identifiers.get("ApChipID"))
        .and_then(parse_plist_u64)
        .ok_or_else(|| {
            IdeviceError::UnexpectedResponse("missing ChipID in PersonalizationIdentifiers".into())
        })?;

    let build_identity = select_personalized_build_identity(build_manifest, board_id, chip_id)?;
    let manifest = build_identity
        .get("Manifest")
        .and_then(|v| v.as_dictionary())
        .ok_or_else(|| {
            IdeviceError::UnexpectedResponse("missing Manifest in Personalized BuildIdentity".into())
        })?;

    let mut req = plist::Dictionary::new();
    req.insert("@HostPlatformInfo".into(), plist::Value::String("mac".into()));
    req.insert(
        "@VersionInfo".into(),
        plist::Value::String(TSS_CLIENT_VERSION_STRING.into()),
    );
    req.insert("@UUID".into(), plist::Value::String(new_tss_uuid()));
    req.insert("@ApImg4Ticket".into(), plist::Value::Boolean(true));
    req.insert("@BBTicket".into(), plist::Value::Boolean(true));
    req.insert("ApBoardID".into(), plist::Value::from(board_id));
    req.insert("ApChipID".into(), plist::Value::from(chip_id));
    req.insert("ApECID".into(), plist::Value::from(ecid));
    req.insert("ApNonce".into(), plist::Value::Data(nonce.to_vec()));
    req.insert("ApProductionMode".into(), plist::Value::Boolean(true));
    req.insert("ApSecurityDomain".into(), plist::Value::from(1u64));
    req.insert("ApSecurityMode".into(), plist::Value::Boolean(true));
    req.insert("SepNonce".into(), plist::Value::Data(vec![0u8; 20]));
    req.insert("UID_MODE".into(), plist::Value::Boolean(false));

    for (k, v) in identifiers {
        if k.starts_with("Ap,") {
            req.insert(k.clone(), v.clone());
        }
    }

    let default_rules = manifest
        .get("LoadableTrustCache")
        .and_then(|v| v.as_dictionary())
        .and_then(|d| d.get("Info"))
        .and_then(|v| v.as_dictionary())
        .and_then(|info| info.get("RestoreRequestRules"))
        .and_then(|v| v.as_array());

    for (comp_name, comp_val) in manifest {
        if comp_name.starts_with("Cryptex1,") {
            continue;
        }
        let Some(entry) = comp_val.as_dictionary() else {
            continue;
        };
        let Some(info) = entry.get("Info").and_then(|v| v.as_dictionary()) else {
            continue;
        };
        if entry.get("Trusted").and_then(|v| v.as_boolean()) != Some(true) {
            continue;
        }

        let mut tss_entry = entry.clone();
        tss_entry.remove("Info");
        let rules_opt = info
            .get("RestoreRequestRules")
            .and_then(|v| v.as_array())
            .or(default_rules);
        if let Some(rules) = rules_opt {
            apply_restore_request_rules(&mut tss_entry, rules, true, true);
        }
        if !tss_entry.contains_key("Digest") {
            tss_entry.insert("Digest".into(), plist::Value::Data(Vec::new()));
        }
        req.insert(comp_name.clone(), plist::Value::Dictionary(tss_entry));
    }

    Ok(req)
}

/// Builds the complete Cryptex1 (`iOS 27+`) TSS request dictionary matching Xcode `CoreDeviceService`.
pub fn build_cryptex1_tss_request(
    build_identity: &plist::Dictionary,
    chip: &ChipInstance,
    nonce: &[u8],
) -> Result<plist::Dictionary, IdeviceError> {
    let get_req_u64 = |key: &str| -> Result<u64, IdeviceError> {
        build_identity
            .get(key)
            .and_then(parse_plist_u64)
            .ok_or_else(|| {
                IdeviceError::UnexpectedResponse(format!("missing {key} in Cryptex1 BuildIdentity"))
            })
    };
    let get_req_val = |key: &str| -> Result<plist::Value, IdeviceError> {
        build_identity.get(key).cloned().ok_or_else(|| {
            IdeviceError::UnexpectedResponse(format!("missing {key} in Cryptex1 BuildIdentity"))
        })
    };

    let mut req = plist::Dictionary::new();
    req.insert("@HostPlatformInfo".into(), plist::Value::String("mac".into()));
    req.insert(
        "@VersionInfo".into(),
        plist::Value::String(TSS_CLIENT_VERSION_STRING.into()),
    );
    req.insert("@UUID".into(), plist::Value::String(new_tss_uuid()));
    req.insert("@Cryptex1,Ticket".into(), plist::Value::Boolean(true));
    req.insert(
        "Cryptex1,ChipID".into(),
        plist::Value::from(get_req_u64("Cryptex1,ChipID")?),
    );
    req.insert("Cryptex1,Type".into(), get_req_val("Cryptex1,Type")?);
    req.insert(
        "Cryptex1,SubType".into(),
        plist::Value::from(get_req_u64("Cryptex1,SubType")?),
    );
    req.insert(
        "Cryptex1,ProductClass".into(),
        plist::Value::from(get_req_u64("Cryptex1,ProductClass")?),
    );
    req.insert(
        "Cryptex1,UseProductClass".into(),
        get_req_val("Cryptex1,UseProductClass")?,
    );
    req.insert(
        "Cryptex1,NonceDomain".into(),
        plist::Value::from(get_req_u64("Cryptex1,NonceDomain")?),
    );
    req.insert("Cryptex1,Version".into(), get_req_val("Cryptex1,Version")?);
    req.insert(
        "Cryptex1,PreauthorizationVersion".into(),
        get_req_val("Cryptex1,PreauthorizationVersion")?,
    );
    req.insert("Cryptex1,Nonce".into(), plist::Value::Data(nonce.to_vec()));
    req.insert(
        "Cryptex1,ProductionMode".into(),
        plist::Value::Boolean(chip.production_mode),
    );
    req.insert(
        "Cryptex1,UDID".into(),
        plist::Value::Data(cryptex1_udid(chip).to_vec()),
    );
    req.insert("Cryptex1,UniqueTagList".into(), plist::Value::Data(Vec::new()));

    let manifest = build_identity
        .get("Manifest")
        .and_then(|v| v.as_dictionary())
        .ok_or_else(|| {
            IdeviceError::UnexpectedResponse("missing Manifest in Cryptex1 BuildIdentity".into())
        })?;

    for (key, entry_val) in manifest {
        if !key.starts_with("Cryptex1,") {
            continue;
        }
        let Some(entry) = entry_val.as_dictionary() else {
            continue;
        };
        let personalize = entry
            .get("Info")
            .and_then(|v| v.as_dictionary())
            .and_then(|info| info.get("Personalize"))
            .and_then(|v| v.as_boolean())
            .unwrap_or(false);
        if !personalize {
            continue;
        }
        let Some(digest) = entry.get("Digest").cloned() else {
            continue;
        };
        let mut comp = plist::Dictionary::new();
        comp.insert("Digest".into(), digest);
        req.insert(key.clone(), plist::Value::Dictionary(comp));
    }

    Ok(req)
}

/// Parses an Apple TSS HTTP response body (`STATUS=0&MESSAGE=SUCCESS&REQUEST_STRING=<?xml ...>`).
pub fn parse_tss_response(body: &[u8]) -> Result<plist::Dictionary, IdeviceError> {
    let text = String::from_utf8_lossy(body);
    let (prefix, plist_part) = if let Some((left, right)) = text.split_once("REQUEST_STRING=") {
        (left, Some(right.trim()))
    } else {
        (text.as_ref(), None)
    };

    let mut status_val = String::new();
    let mut message_val = String::new();
    for pair in prefix.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            match k.trim() {
                "STATUS" => status_val = v.trim().to_string(),
                "MESSAGE" => message_val = v.trim().to_string(),
                _ => {}
            }
        }
    }

    if !message_val.eq_ignore_ascii_case("SUCCESS") {
        return Err(IdeviceError::UnexpectedResponse(format!(
            "Apple TSS signing ditolak (STATUS={status_val}, MESSAGE={message_val})"
        )));
    }

    let plist_str = plist_part.ok_or_else(|| {
        IdeviceError::UnexpectedResponse("Apple TSS response missing REQUEST_STRING plist".into())
    })?;
    let val = plist::from_bytes(plist_str.as_bytes())?;
    val.into_dictionary().ok_or_else(|| {
        IdeviceError::UnexpectedResponse("Apple TSS REQUEST_STRING is not a plist dictionary".into())
    })
}

/// Resolves the active TSS URL(s) to try: `IPHONE_LINK_TSS_URL` override if set,
/// otherwise Apple's HTTPS endpoint first with plain HTTP fallback.
fn tss_candidate_urls() -> Vec<String> {
    if let Ok(custom) = std::env::var(ENV_TSS_URL) {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return vec![trimmed.to_string()];
        }
    }
    vec![
        TSS_CONTROLLER_ACTION_URL_HTTPS.to_string(),
        TSS_CONTROLLER_ACTION_URL.to_string(),
    ]
}

/// Sends a TSS plist request to Apple TSS (or `IPHONE_LINK_TSS_URL`) via pure WinHTTP.
pub fn send_tss_request(req: &plist::Dictionary) -> Result<plist::Dictionary, IdeviceError> {
    let xml = plist::to_bytes_xml(&plist::Value::Dictionary(req.clone()))?;
    let urls = tss_candidate_urls();
    let mut last_err = String::new();
    for url in &urls {
        match crate::win_http::http_post_xml(
            url,
            &xml,
            "InetURL/1.0",
            &[
                ("Content-Type", "text/xml; charset=\"utf-8\""),
                ("Cache-Control", "no-cache"),
            ],
            12_000,
        ) {
            Ok(resp) if resp.status_code == 200 => {
                return parse_tss_response(&resp.body);
            }
            Ok(resp) => {
                last_err = format!("Apple TSS HTTP status {} dari {url}", resp.status_code);
            }
            Err(e) => {
                last_err = e;
            }
        }
    }
    Err(IdeviceError::UnexpectedResponse(format!(
        "Gagal menghubungi server Apple TSS (butuh internet 1x untuk menandatangani DDI; periksa internet/DNS/firewall PC): {last_err}"
    )))
}

/// Requests a signed `ApImg4Ticket` for Personalized DDI (`iOS 17-26`).
pub fn request_personalized_ticket(
    build_manifest: &plist::Dictionary,
    identifiers: &plist::Dictionary,
    nonce: &[u8],
    ecid: u64,
) -> Result<Vec<u8>, IdeviceError> {
    let req = build_personalized_tss_request(build_manifest, identifiers, nonce, ecid)?;
    let resp = send_tss_request(&req)?;
    resp.get("ApImg4Ticket")
        .and_then(|v| v.as_data())
        .map(|b| b.to_vec())
        .ok_or_else(|| {
            IdeviceError::UnexpectedResponse("Apple TSS response missing ApImg4Ticket".into())
        })
}

/// Polls a blocking closure on a dedicated OS thread without blocking `tokio::block_on_future`
/// so outer `tokio::time::timeout` wrappers can preempt WinHTTP calls cleanly.
async fn run_blocking_nonblocking<F, T>(f: F) -> Result<T, IdeviceError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, Waker};

    struct ThreadFuture<R> {
        done: Arc<AtomicBool>,
        result: Arc<Mutex<Option<R>>>,
        waker: Arc<Mutex<Option<Waker>>>,
    }
    impl<R> Unpin for ThreadFuture<R> {}
    impl<R> Future for ThreadFuture<R> {
        type Output = Result<R, IdeviceError>;
        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            if self.done.load(Ordering::Acquire) {
                if let Ok(mut g) = self.result.lock() {
                    if let Some(v) = g.take() {
                        return Poll::Ready(Ok(v));
                    }
                }
                return Poll::Ready(Err(IdeviceError::UnexpectedResponse(
                    "TSS blocking thread aborted without result".into(),
                )));
            }
            if let Ok(mut wg) = self.waker.lock() {
                *wg = Some(cx.waker().clone());
            }
            if self.done.load(Ordering::Acquire) {
                if let Ok(mut g) = self.result.lock() {
                    if let Some(v) = g.take() {
                        return Poll::Ready(Ok(v));
                    }
                }
            }
            Poll::Pending
        }
    }

    let done = Arc::new(AtomicBool::new(false));
    let result: Arc<Mutex<Option<T>>> = Arc::new(Mutex::new(None));
    let waker: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
    let (d, r, w) = (Arc::clone(&done), Arc::clone(&result), Arc::clone(&waker));
    std::thread::Builder::new()
        .name("iphone-tss-http".into())
        .spawn(move || {
            let out = f();
            if let Ok(mut g) = r.lock() {
                *g = Some(out);
            }
            d.store(true, Ordering::Release);
            if let Ok(mut wg) = w.lock() {
                if let Some(wk) = wg.take() {
                    wk.wake();
                }
            }
        })
        .map_err(|e| IdeviceError::UnexpectedResponse(format!("TSS thread spawn failed: {e}")))?;

    ThreadFuture {
        done,
        result,
        waker,
    }
    .await
}

/// Async non-blocking wrapper running `request_personalized_ticket` on a dedicated blocking thread.
pub async fn request_personalized_ticket_async(
    build_manifest: plist::Dictionary,
    identifiers: plist::Dictionary,
    nonce: Vec<u8>,
    ecid: u64,
) -> Result<Vec<u8>, IdeviceError> {
    run_blocking_nonblocking(move || {
        request_personalized_ticket(&build_manifest, &identifiers, &nonce, ecid)
    })
    .await?
}

/// Requests a signed `Cryptex1,Ticket` (or `ApImg4Ticket` fallback) for Cryptex1 DDI (`iOS 27+`).
pub fn request_cryptex1_ticket(
    build_identity: &plist::Dictionary,
    chip: &ChipInstance,
    nonce: &[u8],
) -> Result<Vec<u8>, IdeviceError> {
    let req = build_cryptex1_tss_request(build_identity, chip, nonce)?;
    let resp = send_tss_request(&req)?;
    resp.get("Cryptex1,Ticket")
        .or_else(|| resp.get("ApImg4Ticket"))
        .and_then(|v| v.as_data())
        .map(|b| b.to_vec())
        .ok_or_else(|| {
            IdeviceError::UnexpectedResponse("Apple TSS response missing Cryptex1,Ticket".into())
        })
}

/// Async non-blocking wrapper running `request_cryptex1_ticket` on a dedicated blocking thread.
pub async fn request_cryptex1_ticket_async(
    build_identity: plist::Dictionary,
    chip: ChipInstance,
    nonce: Vec<u8>,
) -> Result<Vec<u8>, IdeviceError> {
    run_blocking_nonblocking(move || request_cryptex1_ticket(&build_identity, &chip, &nonce))
        .await?
}

/// Zero-dependency FIPS 180-4 SHA-384 digest (used for Personalized DDI `QueryPersonalizationManifest`).
pub fn sha384(data: &[u8]) -> [u8; 48] {
    const K: [u64; 80] = [
        0x428a2f98d728ae22, 0x7137449123ef65cd, 0xb5c0fbcfec4d3b2f, 0xe9b5dba58189dbbc,
        0x3956c25bf348b538, 0x59f111f1b605d019, 0x923f82a4af194f9b, 0xab1c5ed5da6d8118,
        0xd807aa98a3030242, 0x12835b0145706fbe, 0x243185be4ee4b28c, 0x550c7dc3d5ffb4e2,
        0x72be5d74f27b896f, 0x80deb1fe3b1696b1, 0x9bdc06a725c71235, 0xc19bf174cf692694,
        0xe49b69c19ef14ad2, 0xefbe4786384f25e3, 0x0fc19dc68b8cd5b5, 0x240ca1cc77ac9c65,
        0x2de92c6f592b0275, 0x4a7484aa6ea6e483, 0x5cb0a9dcbd41fbd4, 0x76f988da831153b5,
        0x983e5152ee66dfab, 0xa831c66d2db43210, 0xb00327c898fb213f, 0xbf597fc7beef0ee4,
        0xc6e00bf33da88fc2, 0xd5a79147930aa725, 0x06ca6351e003826f, 0x142929670a0e6e70,
        0x27b70a8546d22ffc, 0x2e1b21385c26c926, 0x4d2c6dfc5ac42aed, 0x53380d139d95b3df,
        0x650a73548baf63de, 0x766a0abb3c77b2a8, 0x81c2c92e47edaee6, 0x92722c851482353b,
        0xa2bfe8a14cf10364, 0xa81a664bbc423001, 0xc24b8b70d0f89791, 0xc76c51a30654be30,
        0xd192e819d6ef5218, 0xd69906245565a910, 0xf40e35855771202a, 0x106aa07032bbd1b8,
        0x19a4c116b8d2d0c8, 0x1e376c085141ab53, 0x2748774cdf8eeb99, 0x34b0bcb5e19b48a8,
        0x391c0cb3c5c95a63, 0x4ed8aa4ae3418acb, 0x5b9cca4f7763e373, 0x682e6ff3d6b2b8a3,
        0x748f82ee5defb2fc, 0x78a5636f43172f60, 0x84c87814a1f0ab72, 0x8cc702081a6439ec,
        0x90befffa23631e28, 0xa4506cebde82bde9, 0xbef9a3f7b2c67915, 0xc67178f2e372532b,
        0xca273eceea26619c, 0xd186b8c721c0c207, 0xeada7dd6cde0eb1e, 0xf57d4f7fee6ed178,
        0x06f067aa72176fba, 0x0a637dc5a2c898a6, 0x113f9804bef90dae, 0x1b710b35131c471b,
        0x28db77f523047d84, 0x32caab7b40c72493, 0x3c9ebe0a15c9bebc, 0x431d67c49c100d4c,
        0x4cc5d4becb3e42b6, 0x597f299cfc657e2a, 0x5fcb6fab3ad6faec, 0x6c44198c4a475817,
    ];

    let mut h: [u64; 8] = [
        0xcbbb9d5dc1059ed8,
        0x629a292a367cd507,
        0x9159015a3070dd17,
        0x152fecd8f70e5939,
        0x67332667ffc00b31,
        0x8eb44a8768581511,
        0xdb0c2e0d64f98fa7,
        0x47b5481dbefa4fa4,
    ];

    let bit_len = (data.len() as u128) * 8;
    let mut padded = Vec::with_capacity(data.len() + 144);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() + 16) % 128 != 0 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.chunks_exact(128) {
        let mut w = [0u64; 80];
        for i in 0..16 {
            w[i] = u64::from_be_bytes([
                block[i * 8],
                block[i * 8 + 1],
                block[i * 8 + 2],
                block[i * 8 + 3],
                block[i * 8 + 4],
                block[i * 8 + 5],
                block[i * 8 + 6],
                block[i * 8 + 7],
            ]);
        }
        for i in 16..80 {
            let s0 = w[i - 15].rotate_right(1) ^ w[i - 15].rotate_right(8) ^ (w[i - 15] >> 7);
            let s1 = w[i - 2].rotate_right(19) ^ w[i - 2].rotate_right(61) ^ (w[i - 2] >> 6);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..80 {
            let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 48];
    for i in 0..6 {
        out[i * 8..(i + 1) * 8].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sha384_nist_abc_vector() {
        let digest = sha384(b"abc");
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
        );
    }

    #[test]
    fn test_cryptex1_udid_and_tss_request_shape() {
        let chip = ChipInstance {
            chip_id: 0x8150,
            ecid: 0x0002_31AC_0000_0001,
            board_id: 0x0A,
            production_mode: true,
            security_mode: true,
            security_domain: 1,
        };
        let udid = cryptex1_udid(&chip);
        assert_eq!(&udid[0..8], &0x8150u64.to_be_bytes());
        assert_eq!(&udid[8..16], &0x0002_31AC_0000_0001u64.to_be_bytes());

        let mut id = plist::Dictionary::new();
        id.insert("Cryptex1,ChipID".into(), plist::Value::String("0x20000".into()));
        id.insert("Cryptex1,Type".into(), plist::Value::String("Cryptex1".into()));
        id.insert("Cryptex1,SubType".into(), plist::Value::from(1u64));
        id.insert("Cryptex1,ProductClass".into(), plist::Value::from(2u64));
        id.insert("Cryptex1,UseProductClass".into(), plist::Value::Boolean(true));
        id.insert("Cryptex1,NonceDomain".into(), plist::Value::from(4u64));
        id.insert("Cryptex1,Version".into(), plist::Value::String("27.2".into()));
        id.insert("Cryptex1,PreauthorizationVersion".into(), plist::Value::String("1.0".into()));
        let mut manifest = plist::Dictionary::new();
        let mut tc = plist::Dictionary::new();
        tc.insert("Digest".into(), plist::Value::Data(vec![0xAA; 48]));
        let mut tc_info = plist::Dictionary::new();
        tc_info.insert("Personalize".into(), plist::Value::Boolean(true));
        tc.insert("Info".into(), plist::Value::Dictionary(tc_info));
        manifest.insert("Cryptex1,GenericTrustCache".into(), plist::Value::Dictionary(tc));
        let mut dmg = plist::Dictionary::new();
        dmg.insert("Digest".into(), plist::Value::Data(vec![0xBB; 48]));
        let mut dmg_info = plist::Dictionary::new();
        dmg_info.insert("Personalize".into(), plist::Value::Boolean(false));
        dmg.insert("Info".into(), plist::Value::Dictionary(dmg_info));
        manifest.insert("Cryptex1,GenericDmg".into(), plist::Value::Dictionary(dmg));
        id.insert("Manifest".into(), plist::Value::Dictionary(manifest));

        let req = build_cryptex1_tss_request(&id, &chip, &[0x11; 48]).unwrap();
        assert_eq!(req.get("@Cryptex1,Ticket").and_then(|v| v.as_boolean()), Some(true));
        assert_eq!(req.get("Cryptex1,UDID").and_then(|v| v.as_data()), Some(udid.as_slice()));
        assert!(req.contains_key("Cryptex1,GenericTrustCache"));
        assert!(!req.contains_key("Cryptex1,GenericDmg"));
    }
}
