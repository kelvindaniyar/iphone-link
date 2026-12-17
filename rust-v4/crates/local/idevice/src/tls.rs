//! Win32 SChannel TLS client upgrade for Lockdown `StartSession` & Apple TLS services.
//!
//! Uses built-in Windows OS DLLs (`crypt32.dll`, `advapi32.dll`, `secur32.dll`, `kernel32.dll`)
//! so `EnableSessionSSL` / `EnableServiceSSL` works 100% in-process without external OpenSSL/rustls crates.

use crate::provider::PairingFile;
use crate::{IdeviceError, ReadWrite};

#[cfg(windows)]
mod win_schannel {
    use std::ffi::c_void;
    use std::io;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::task::{Context, Poll};

    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

    use super::*;

    const X509_ASN_ENCODING: u32 = 0x0000_0001;
    const PKCS_7_ASN_ENCODING: u32 = 0x0001_0000;
    const ENCODING_BOTH: u32 = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;
    const CRYPT_STRING_BASE64HEADER: u32 = 0x0000_0000;
    const CRYPT_DECODE_ALLOC_FLAG: u32 = 0x0000_8000;
    const PKCS_RSA_PRIVATE_KEY: *const c_void = 43usize as *const c_void;
    const CERT_KEY_PROV_INFO_PROP_ID: u32 = 2;

    const PROV_RSA_AES: u32 = 24;
    const CRYPT_NEWKEYSET: u32 = 0x0000_0008;
    const CRYPT_DELETEKEYSET: u32 = 0x0000_0010;
    const AT_KEYEXCHANGE: u32 = 1;

    const SCHANNEL_CRED_VERSION: u32 = 4;
    const SECPKG_CRED_OUTBOUND: u32 = 2;
    const SECPKG_ATTR_STREAM_SIZES: u32 = 4;

    const SP_PROT_TLS1_0_CLIENT: u32 = 0x0000_0080;
    const SP_PROT_TLS1_1_CLIENT: u32 = 0x0000_0200;
    const SP_PROT_TLS1_2_CLIENT: u32 = 0x0000_0800;

    const SCH_CRED_NO_SERVERNAME_CHECK: u32 = 0x0000_0008;
    const SCH_CRED_NO_DEFAULT_CREDS: u32 = 0x0000_0010;
    const SCH_CRED_MANUAL_CRED_VALIDATION: u32 = 0x0000_0020;
    const SCH_CRED_AUTO_CRED_VALIDATION: u32 = 0x0000_0004;
    const SCH_CRED_USE_STRONG_CRYPTO: u32 = 0x0040_0000;

    const ISC_REQ_REPLAY_DETECT: u32 = 0x0000_0004;
    const ISC_REQ_SEQUENCE_DETECT: u32 = 0x0000_0008;
    const ISC_REQ_CONFIDENTIALITY: u32 = 0x0000_0010;
    const ISC_REQ_USE_SUPPLIED_CREDS: u32 = 0x0000_0080;
    const ISC_REQ_ALLOCATE_MEMORY: u32 = 0x0000_0100;
    const ISC_REQ_STREAM: u32 = 0x0000_8000;
    const ISC_REQ_MANUAL_CRED_VALIDATION: u32 = 0x0008_0000;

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

    static CONTAINER_SEQ: AtomicU64 = AtomicU64::new(1);

    #[repr(C)]
    #[derive(Clone, Copy, Default, Debug)]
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
    #[derive(Clone, Copy, Default, Debug)]
    struct SecPkgContextStreamSizes {
        cb_header: u32,
        cb_trailer: u32,
        cb_maximum_message: u32,
        c_buffers: u32,
        cb_block_size: u32,
    }

    #[repr(C)]
    struct CRYPT_KEY_PROV_INFO {
        pwsz_container_name: *const u16,
        pwsz_prov_name: *const u16,
        dw_prov_type: u32,
        dw_flags: u32,
        c_prov_param: u32,
        rg_prov_param: *mut c_void,
        dw_key_spec: u32,
    }

    #[repr(C)]
    struct SCHANNEL_CRED {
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

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptStringToBinaryA(
            pszString: *const u8,
            cchString: u32,
            dwFlags: u32,
            pbBinary: *mut u8,
            pcbBinary: *mut u32,
            pdwSkip: *mut u32,
            pdwFlags: *mut u32,
        ) -> i32;
        fn CryptDecodeObjectEx(
            dwCertEncodingType: u32,
            lpszStructType: *const c_void,
            pbEncoded: *const u8,
            cbEncoded: u32,
            dwFlags: u32,
            pDecodePara: *mut c_void,
            pvStructInfo: *mut *mut c_void,
            pcbStructInfo: *mut u32,
        ) -> i32;
        fn CertCreateCertificateContext(
            dwCertEncodingType: u32,
            pbCertEncoded: *const u8,
            cbCertEncoded: u32,
        ) -> *const c_void;
        fn CertSetCertificateContextProperty(
            pCertContext: *const c_void,
            dwPropId: u32,
            dwFlags: u32,
            pvData: *const c_void,
        ) -> i32;
        fn CertFreeCertificateContext(pCertContext: *const c_void) -> i32;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn CryptAcquireContextW(
            phProv: *mut usize,
            szContainer: *const u16,
            szProvider: *const u16,
            dwProvType: u32,
            dwFlags: u32,
        ) -> i32;
        fn CryptImportKey(
            hProv: usize,
            pbData: *const u8,
            dwDataLen: u32,
            hPubKey: usize,
            dwFlags: u32,
            phKey: *mut usize,
        ) -> i32;
        fn CryptDestroyKey(hKey: usize) -> i32;
        fn CryptReleaseContext(hProv: usize, dwFlags: u32) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(hMem: *mut c_void) -> *mut c_void;
    }

    #[link(name = "secur32")]
    extern "system" {
        fn AcquireCredentialsHandleW(
            pszPrincipal: *const u16,
            pszPackage: *const u16,
            fCredentialUse: u32,
            pvLogonId: *mut c_void,
            pAuthData: *mut c_void,
            pGetKeyFn: *mut c_void,
            pvGetKeyArgument: *mut c_void,
            phCredential: *mut SecHandle,
            ptsExpiry: *mut i64,
        ) -> i32;
        fn InitializeSecurityContextW(
            phCredential: *mut SecHandle,
            phContext: *mut SecHandle,
            pszTargetName: *const u16,
            fContextReq: u32,
            Reserved1: u32,
            TargetDataRep: u32,
            pInput: *mut SecBufferDesc,
            Reserved2: u32,
            phNewContext: *mut SecHandle,
            pOutput: *mut SecBufferDesc,
            pfContextAttr: *mut u32,
            ptsExpiry: *mut i64,
        ) -> i32;
        fn QueryContextAttributesW(
            phContext: *mut SecHandle,
            ulAttribute: u32,
            pBuffer: *mut c_void,
        ) -> i32;
        fn EncryptMessage(
            phContext: *mut SecHandle,
            fQOP: u32,
            pMessage: *mut SecBufferDesc,
            MessageSeqNo: u32,
        ) -> i32;
        fn DecryptMessage(
            phContext: *mut SecHandle,
            pMessage: *mut SecBufferDesc,
            MessageSeqNo: u32,
            pfQOP: *mut u32,
        ) -> i32;
        fn DeleteSecurityContext(phContext: *mut SecHandle) -> i32;
        fn FreeCredentialsHandle(phCredential: *mut SecHandle) -> i32;
        fn FreeContextBuffer(pvContextBuffer: *mut c_void) -> i32;
    }

    fn utf16_z(s: &str) -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    }

    fn pem_to_der(pem: &[u8]) -> Result<Vec<u8>, IdeviceError> {
        if pem.is_empty() {
            return Err(IdeviceError::PairingRecordNotFound);
        }
        let mut out_len = 0u32;
        let ok = unsafe {
            CryptStringToBinaryA(
                pem.as_ptr(),
                pem.len() as u32,
                CRYPT_STRING_BASE64HEADER,
                std::ptr::null_mut(),
                &mut out_len,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || out_len == 0 {
            return Err(IdeviceError::UnexpectedResponse(
                "CryptStringToBinaryA length probe failed".into(),
            ));
        }
        let mut buf = vec![0u8; out_len as usize];
        let ok = unsafe {
            CryptStringToBinaryA(
                pem.as_ptr(),
                pem.len() as u32,
                CRYPT_STRING_BASE64HEADER,
                buf.as_mut_ptr(),
                &mut out_len,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(IdeviceError::UnexpectedResponse(
                "CryptStringToBinaryA decode failed".into(),
            ));
        }
        buf.truncate(out_len as usize);
        Ok(buf)
    }

    fn read_der_tlv(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
        let &tag = data.first()?;
        let &len_b = data.get(1)?;
        let (len, hdr_len) = if len_b < 0x80 {
            (len_b as usize, 2)
        } else {
            let num_bytes = (len_b & 0x7F) as usize;
            if num_bytes == 0 || num_bytes > 4 || data.len() < 2 + num_bytes {
                return None;
            }
            let mut l = 0usize;
            for &b in &data[2..2 + num_bytes] {
                l = (l << 8) | (b as usize);
            }
            (l, 2 + num_bytes)
        };
        let end = hdr_len.checked_add(len)?;
        if end > data.len() {
            return None;
        }
        Some((tag, &data[hdr_len..end], &data[end..]))
    }

    /// Extracts inner PKCS#1 `RSAPrivateKey` DER from either PKCS#8 `PrivateKeyInfo` or raw PKCS#1.
    fn unwrap_rsa_private_key_der(key_der: &[u8]) -> &[u8] {
        let Some((0x30, seq_body, _)) = read_der_tlv(key_der) else {
            return key_der;
        };
        let Some((0x02, _, rest)) = read_der_tlv(seq_body) else {
            return key_der;
        };
        // PKCS#8 has AlgorithmIdentifier SEQUENCE (0x30) followed by OCTET STRING (0x04).
        if let Some((0x30, _, after_alg)) = read_der_tlv(rest) {
            if let Some((0x04, inner_rsa, _)) = read_der_tlv(after_alg) {
                return inner_rsa;
            }
        }
        key_der
    }

    struct CredState {
        container_w: Vec<u16>,
        provider_w: Vec<u16>,
        h_prov: usize,
        h_key: usize,
        p_cert: *const c_void,
        h_cred: SecHandle,
        has_cred: bool,
        h_ctx: SecHandle,
        has_ctx: bool,
    }

    impl CredState {
        fn new(pairing: &PairingFile) -> Result<Self, IdeviceError> {
            let cert_der = pem_to_der(&pairing.host_certificate)?;
            let key_der = pem_to_der(&pairing.host_private_key)?;
            let rsa_der = unwrap_rsa_private_key_der(&key_der);

            let seq = CONTAINER_SEQ.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let container_name = format!("iphone-link-tls-{pid}-{seq}");
            let container_w = utf16_z(&container_name);
            let provider_w = utf16_z("Microsoft Enhanced RSA and AES Cryptographic Provider");

            let mut state = Self {
                container_w,
                provider_w,
                h_prov: 0,
                h_key: 0,
                p_cert: std::ptr::null(),
                h_cred: SecHandle::default(),
                has_cred: false,
                h_ctx: SecHandle::default(),
                has_ctx: false,
            };

            let mut blob_ptr: *mut c_void = std::ptr::null_mut();
            let mut blob_len = 0u32;
            let dec_ok = unsafe {
                CryptDecodeObjectEx(
                    ENCODING_BOTH,
                    PKCS_RSA_PRIVATE_KEY,
                    rsa_der.as_ptr(),
                    rsa_der.len() as u32,
                    CRYPT_DECODE_ALLOC_FLAG,
                    std::ptr::null_mut(),
                    &mut blob_ptr,
                    &mut blob_len,
                )
            };
            if dec_ok == 0 || blob_ptr.is_null() || blob_len == 0 {
                return Err(IdeviceError::UnexpectedResponse(
                    "CryptDecodeObjectEx(PKCS_RSA_PRIVATE_KEY) failed".into(),
                ));
            }

            let mut acq_ok = unsafe {
                CryptAcquireContextW(
                    &mut state.h_prov,
                    state.container_w.as_ptr(),
                    state.provider_w.as_ptr(),
                    PROV_RSA_AES,
                    CRYPT_NEWKEYSET,
                )
            };
            if acq_ok == 0 {
                acq_ok = unsafe {
                    CryptAcquireContextW(
                        &mut state.h_prov,
                        state.container_w.as_ptr(),
                        state.provider_w.as_ptr(),
                        PROV_RSA_AES,
                        0,
                    )
                };
            }
            if acq_ok == 0 || state.h_prov == 0 {
                unsafe {
                    LocalFree(blob_ptr);
                }
                return Err(IdeviceError::UnexpectedResponse(
                    "CryptAcquireContextW failed for SChannel key container".into(),
                ));
            }

            let imp_ok = unsafe {
                CryptImportKey(
                    state.h_prov,
                    blob_ptr as *const u8,
                    blob_len,
                    0,
                    0,
                    &mut state.h_key,
                )
            };
            unsafe {
                LocalFree(blob_ptr);
            }
            if imp_ok == 0 || state.h_key == 0 {
                return Err(IdeviceError::UnexpectedResponse(
                    "CryptImportKey failed for HostPrivateKey".into(),
                ));
            }

            state.p_cert = unsafe {
                CertCreateCertificateContext(
                    ENCODING_BOTH,
                    cert_der.as_ptr(),
                    cert_der.len() as u32,
                )
            };
            if state.p_cert.is_null() {
                return Err(IdeviceError::UnexpectedResponse(
                    "CertCreateCertificateContext failed".into(),
                ));
            }

            let kpi = CRYPT_KEY_PROV_INFO {
                pwsz_container_name: state.container_w.as_ptr(),
                pwsz_prov_name: state.provider_w.as_ptr(),
                dw_prov_type: PROV_RSA_AES,
                dw_flags: 0,
                c_prov_param: 0,
                rg_prov_param: std::ptr::null_mut(),
                dw_key_spec: AT_KEYEXCHANGE,
            };
            let prop_ok = unsafe {
                CertSetCertificateContextProperty(
                    state.p_cert,
                    CERT_KEY_PROV_INFO_PROP_ID,
                    0,
                    (&kpi as *const CRYPT_KEY_PROV_INFO).cast::<c_void>(),
                )
            };
            if prop_ok == 0 {
                return Err(IdeviceError::UnexpectedResponse(
                    "CertSetCertificateContextProperty(KEY_PROV_INFO) failed".into(),
                ));
            }

            let pkg_w = utf16_z("Microsoft Unified Security Protocol Provider");
            let certs = [state.p_cert];
            let mut cred = SCHANNEL_CRED {
                dw_version: SCHANNEL_CRED_VERSION,
                c_creds: 1,
                pa_cred: certs.as_ptr(),
                h_root_store: std::ptr::null_mut(),
                c_mappers: 0,
                aph_mappers: std::ptr::null(),
                c_supported_algs: 0,
                palg_supported_algs: std::ptr::null(),
                grbit_enabled_protocols: SP_PROT_TLS1_0_CLIENT
                    | SP_PROT_TLS1_1_CLIENT
                    | SP_PROT_TLS1_2_CLIENT,
                dw_minimum_cipher_strength: 0,
                dw_maximum_cipher_strength: 0,
                dw_session_lifespan: 0,
                dw_flags: SCH_CRED_NO_DEFAULT_CREDS
                    | SCH_CRED_MANUAL_CRED_VALIDATION
                    | SCH_CRED_NO_SERVERNAME_CHECK
                    | SCH_CRED_AUTO_CRED_VALIDATION
                    | SCH_CRED_USE_STRONG_CRYPTO,
                dw_cred_format: 0,
            };
            let mut expiry = 0i64;
            let st = unsafe {
                AcquireCredentialsHandleW(
                    std::ptr::null(),
                    pkg_w.as_ptr(),
                    SECPKG_CRED_OUTBOUND,
                    std::ptr::null_mut(),
                    (&mut cred as *mut SCHANNEL_CRED).cast::<c_void>(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut state.h_cred,
                    &mut expiry,
                )
            };
            if st != SEC_E_OK {
                return Err(IdeviceError::UnexpectedResponse(format!(
                    "AcquireCredentialsHandleW failed: 0x{:08x}",
                    st as u32
                )));
            }
            state.has_cred = true;
            Ok(state)
        }
    }

    impl Drop for CredState {
        fn drop(&mut self) {
            unsafe {
                if self.has_ctx {
                    DeleteSecurityContext(&mut self.h_ctx);
                }
                if self.has_cred {
                    FreeCredentialsHandle(&mut self.h_cred);
                }
                if !self.p_cert.is_null() {
                    CertFreeCertificateContext(self.p_cert);
                }
                if self.h_key != 0 {
                    CryptDestroyKey(self.h_key);
                }
                if self.h_prov != 0 {
                    CryptReleaseContext(self.h_prov, 0);
                    let mut dummy = 0usize;
                    let _ = CryptAcquireContextW(
                        &mut dummy,
                        self.container_w.as_ptr(),
                        self.provider_w.as_ptr(),
                        PROV_RSA_AES,
                        CRYPT_DELETEKEYSET,
                    );
                }
            }
        }
    }

    unsafe impl Send for CredState {}
    unsafe impl Sync for CredState {}

    pub struct SchannelTlsStream {
        inner: Box<dyn ReadWrite>,
        cred: CredState,
        sizes: SecPkgContextStreamSizes,
        cipher_rx: Vec<u8>,
        plain_rx: Vec<u8>,
        plain_pos: usize,
        cipher_tx: Vec<u8>,
        cipher_tx_pos: usize,
        eof: bool,
    }

    impl std::fmt::Debug for SchannelTlsStream {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("SchannelTlsStream")
                .field("cipher_rx_len", &self.cipher_rx.len())
                .field("plain_rx_len", &self.plain_rx.len())
                .field("eof", &self.eof)
                .finish()
        }
    }

    fn step_handshake(
        cred: &mut CredState,
        first: bool,
        in_buf: &mut Vec<u8>,
        isc_flags: u32,
    ) -> (i32, bool, Option<Vec<u8>>) {
        let mut out_sec = [SecBuffer {
            cb_buffer: 0,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: std::ptr::null_mut(),
        }];
        let mut out_desc = SecBufferDesc {
            ul_version: SECBUFFER_VERSION,
            c_buffers: 1,
            p_buffers: out_sec.as_mut_ptr(),
        };
        let mut attrs = 0u32;
        let mut expiry = 0i64;

        let status = if first {
            let st = unsafe {
                InitializeSecurityContextW(
                    &mut cred.h_cred,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    isc_flags,
                    0,
                    0,
                    std::ptr::null_mut(),
                    0,
                    &mut cred.h_ctx,
                    &mut out_desc,
                    &mut attrs,
                    &mut expiry,
                )
            };
            if st >= 0 {
                cred.has_ctx = true;
            }
            st
        } else {
            let mut in_sec = [
                SecBuffer {
                    cb_buffer: in_buf.len() as u32,
                    buffer_type: SECBUFFER_TOKEN,
                    pv_buffer: in_buf.as_mut_ptr().cast::<c_void>(),
                },
                SecBuffer {
                    cb_buffer: 0,
                    buffer_type: SECBUFFER_EMPTY,
                    pv_buffer: std::ptr::null_mut(),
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
                std::ptr::null_mut()
            };
            let st = unsafe {
                InitializeSecurityContextW(
                    &mut cred.h_cred,
                    ctx_ptr,
                    std::ptr::null(),
                    isc_flags,
                    0,
                    0,
                    &mut in_desc,
                    0,
                    &mut cred.h_ctx,
                    &mut out_desc,
                    &mut attrs,
                    &mut expiry,
                )
            };
            if st >= 0 {
                cred.has_ctx = true;
            }
            if st == SEC_E_INCOMPLETE_MESSAGE {
                if !out_sec[0].pv_buffer.is_null() {
                    unsafe { FreeContextBuffer(out_sec[0].pv_buffer) };
                }
                return (st, true, None);
            }
            if in_sec[1].buffer_type == SECBUFFER_EXTRA && in_sec[1].cb_buffer > 0 {
                let extra = (in_sec[1].cb_buffer as usize).min(in_buf.len());
                let drop_n = in_buf.len() - extra;
                in_buf.drain(..drop_n);
            } else {
                in_buf.clear();
            }
            st
        };

        let token = if out_sec[0].cb_buffer > 0 && !out_sec[0].pv_buffer.is_null() {
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    out_sec[0].pv_buffer.cast::<u8>(),
                    out_sec[0].cb_buffer as usize,
                )
                .to_vec()
            };
            unsafe { FreeContextBuffer(out_sec[0].pv_buffer) };
            Some(bytes)
        } else {
            None
        };
        (status, false, token)
    }

    impl SchannelTlsStream {
        pub async fn connect(
            mut inner: Box<dyn ReadWrite>,
            pairing: &PairingFile,
        ) -> Result<Self, IdeviceError> {
            let mut cred = CredState::new(pairing)?;
            let isc_flags = ISC_REQ_SEQUENCE_DETECT
                | ISC_REQ_REPLAY_DETECT
                | ISC_REQ_CONFIDENTIALITY
                | ISC_REQ_USE_SUPPLIED_CREDS
                | ISC_REQ_ALLOCATE_MEMORY
                | ISC_REQ_STREAM
                | ISC_REQ_MANUAL_CRED_VALIDATION;

            let mut in_buf: Vec<u8> = Vec::with_capacity(16384);
            let mut first = true;
            let mut need_read = false;

            loop {
                if need_read {
                    let mut tmp = vec![0u8; 16384];
                    let n = inner.read(&mut tmp).await?;
                    if n == 0 {
                        return Err(IdeviceError::UnexpectedResponse(
                            "EOF during SChannel TLS handshake".into(),
                        ));
                    }
                    in_buf.extend_from_slice(&tmp[..n]);
                    need_read = false;
                }

                let (status, incomplete, token_opt) =
                    step_handshake(&mut cred, first, &mut in_buf, isc_flags);
                first = false;
                if incomplete {
                    need_read = true;
                    continue;
                }

                if let Some(token) = token_opt {
                    inner.write_all(&token).await?;
                    inner.flush().await?;
                }

                if status == SEC_E_OK {
                    break;
                } else if status == SEC_I_CONTINUE_NEEDED || status == SEC_I_INCOMPLETE_CREDENTIALS {
                    if in_buf.is_empty() {
                        need_read = true;
                    }
                } else {
                    return Err(IdeviceError::UnexpectedResponse(format!(
                        "InitializeSecurityContextW failed: 0x{:08x}",
                        status as u32
                    )));
                }
            }

            let mut sizes = SecPkgContextStreamSizes::default();
            let q_st = unsafe {
                QueryContextAttributesW(
                    &mut cred.h_ctx,
                    SECPKG_ATTR_STREAM_SIZES,
                    (&mut sizes as *mut SecPkgContextStreamSizes).cast::<c_void>(),
                )
            };
            if q_st != SEC_E_OK {
                return Err(IdeviceError::UnexpectedResponse(format!(
                    "QueryContextAttributesW(STREAM_SIZES) failed: 0x{:08x}",
                    q_st as u32
                )));
            }

            Ok(Self {
                inner,
                cred,
                sizes,
                cipher_rx: in_buf,
                plain_rx: Vec::new(),
                plain_pos: 0,
                cipher_tx: Vec::new(),
                cipher_tx_pos: 0,
                eof: false,
            })
        }

        fn decrypt_pending(&mut self) -> io::Result<bool> {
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
                        pv_buffer: std::ptr::null_mut(),
                    },
                    SecBuffer {
                        cb_buffer: 0,
                        buffer_type: SECBUFFER_EMPTY,
                        pv_buffer: std::ptr::null_mut(),
                    },
                    SecBuffer {
                        cb_buffer: 0,
                        buffer_type: SECBUFFER_EMPTY,
                        pv_buffer: std::ptr::null_mut(),
                    },
                ];
                let mut desc = SecBufferDesc {
                    ul_version: SECBUFFER_VERSION,
                    c_buffers: 4,
                    p_buffers: bufs.as_mut_ptr(),
                };
                let st = unsafe {
                    DecryptMessage(&mut self.cred.h_ctx, &mut desc, 0, std::ptr::null_mut())
                };
                if st == SEC_E_INCOMPLETE_MESSAGE {
                    return Ok(false);
                }
                if st == SEC_I_CONTEXT_EXPIRED {
                    self.eof = true;
                    self.cipher_rx.clear();
                    return Ok(false);
                }
                if st != SEC_E_OK {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("DecryptMessage failed: 0x{:08x}", st as u32),
                    ));
                }

                let mut extra_len = 0usize;
                for b in &bufs {
                    if b.buffer_type == SECBUFFER_DATA && b.cb_buffer > 0 && !b.pv_buffer.is_null() {
                        let slice = unsafe {
                            std::slice::from_raw_parts(b.pv_buffer.cast::<u8>(), b.cb_buffer as usize)
                        };
                        self.plain_rx.extend_from_slice(slice);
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
                    return Ok(true);
                }
            }
            Ok(false)
        }

        fn flush_cipher_tx(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            while self.cipher_tx_pos < self.cipher_tx.len() {
                match Pin::new(&mut self.inner)
                    .poll_write(cx, &self.cipher_tx[self.cipher_tx_pos..])
                {
                    Poll::Ready(Ok(0)) => {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::WriteZero,
                            "TLS underlying socket closed during write",
                        )));
                    }
                    Poll::Ready(Ok(n)) => {
                        self.cipher_tx_pos += n;
                    }
                    Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                    Poll::Pending => return Poll::Pending,
                }
            }
            self.cipher_tx.clear();
            self.cipher_tx_pos = 0;
            Poll::Ready(Ok(()))
        }
    }

    impl AsyncRead for SchannelTlsStream {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            let this = &mut *self;
            let rem = buf.unfilled_mut().len();
            if rem == 0 {
                return Poll::Ready(Ok(()));
            }

            loop {
                if this.plain_pos < this.plain_rx.len() {
                    let avail = &this.plain_rx[this.plain_pos..];
                    let take = avail.len().min(buf.unfilled_mut().len());
                    buf.put_slice(&avail[..take]);
                    this.plain_pos += take;
                    if this.plain_pos >= this.plain_rx.len() {
                        this.plain_rx.clear();
                        this.plain_pos = 0;
                    }
                    return Poll::Ready(Ok(()));
                }

                if !this.cipher_rx.is_empty() {
                    this.decrypt_pending()?;
                    if this.plain_pos < this.plain_rx.len() {
                        continue;
                    }
                }

                if this.eof {
                    return Poll::Ready(Ok(()));
                }

                let mut tmp = [0u8; 16384];
                let mut rbuf = ReadBuf::new(&mut tmp);
                match Pin::new(&mut this.inner).poll_read(cx, &mut rbuf) {
                    Poll::Ready(Ok(())) => {
                        let filled = rbuf.filled();
                        if filled.is_empty() {
                            this.eof = true;
                            return Poll::Ready(Ok(()));
                        }
                        this.cipher_rx.extend_from_slice(filled);
                    }
                    Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                    Poll::Pending => return Poll::Pending,
                }
            }
        }

        fn set_stream_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
            self.inner.set_stream_nonblocking(nonblocking)
        }
    }

    impl AsyncWrite for SchannelTlsStream {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            if buf.is_empty() {
                return Poll::Ready(Ok(0));
            }
            let this = &mut *self;
            match this.flush_cipher_tx(cx) {
                Poll::Ready(Ok(())) => {}
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }

            let max_msg = (this.sizes.cb_maximum_message as usize).max(1024);
            let take = buf.len().min(max_msg);
            let hdr_len = this.sizes.cb_header as usize;
            let trl_len = this.sizes.cb_trailer as usize;

            this.cipher_tx.clear();
            this.cipher_tx.resize(hdr_len + take + trl_len, 0);
            this.cipher_tx[hdr_len..hdr_len + take].copy_from_slice(&buf[..take]);

            let base_ptr = this.cipher_tx.as_mut_ptr();
            let mut sbufs = [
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
                    pv_buffer: std::ptr::null_mut(),
                },
            ];
            let mut desc = SecBufferDesc {
                ul_version: SECBUFFER_VERSION,
                c_buffers: 4,
                p_buffers: sbufs.as_mut_ptr(),
            };
            let st = unsafe { EncryptMessage(&mut this.cred.h_ctx, 0, &mut desc, 0) };
            if st != SEC_E_OK {
                this.cipher_tx.clear();
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("EncryptMessage failed: 0x{:08x}", st as u32),
                )));
            }

            let actual_len =
                (sbufs[0].cb_buffer + sbufs[1].cb_buffer + sbufs[2].cb_buffer) as usize;
            this.cipher_tx.truncate(actual_len);
            this.cipher_tx_pos = 0;

            match this.flush_cipher_tx(cx) {
                Poll::Ready(Ok(())) | Poll::Pending => Poll::Ready(Ok(take)),
                Poll::Ready(Err(e))
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    // Already encrypted into `this.cipher_tx`; return `Ok(take)` so caller advances
                    // plaintext cursor without duplicating/re-encrypting the same bytes.
                    Poll::Ready(Ok(take))
                }
                Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            }
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            let this = &mut *self;
            match this.flush_cipher_tx(cx) {
                Poll::Ready(Ok(())) => Pin::new(&mut this.inner).poll_flush(cx),
                other => other,
            }
        }

        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            let this = &mut *self;
            match this.flush_cipher_tx(cx) {
                Poll::Ready(Ok(())) => Pin::new(&mut this.inner).poll_shutdown(cx),
                other => other,
            }
        }
    }
}

#[cfg(windows)]
pub async fn upgrade_client_tls(
    socket: Box<dyn ReadWrite>,
    pairing: &PairingFile,
) -> Result<Box<dyn ReadWrite>, IdeviceError> {
    if pairing.host_certificate.is_empty() || pairing.host_private_key.is_empty() {
        return Err(IdeviceError::PairingRecordNotFound);
    }
    let tls = win_schannel::SchannelTlsStream::connect(socket, pairing).await?;
    Ok(Box::new(tls))
}

#[cfg(not(windows))]
pub async fn upgrade_client_tls(
    _socket: Box<dyn ReadWrite>,
    _pairing: &PairingFile,
) -> Result<Box<dyn ReadWrite>, IdeviceError> {
    Err(IdeviceError::UnexpectedResponse(
        "Win32 SChannel TLS is only available on Windows".into(),
    ))
}
