//! Pure Native Win32 WinHTTP (`winhttp.dll`) HTTP/HTTPS Client for Apple TSS & DDI Auto-Downloader.
//!
//! Zero external crates, zero PowerShell, zero `curl.exe`, zero `python.exe`.
//! Supports both HTTPS (`WINHTTP_FLAG_SECURE`) and plain HTTP (including `http://127.0.0.1:<port>/...`
//! loopback endpoints for offline Mock Test M-3, bypassing any system proxy for loopback hosts),
//! HTTP 301/302/303/307/308 redirect following, streaming progress callbacks, and atomic
//! `.part` -> `fs::rename` file downloads.

use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::ptr;

#[cfg(windows)]
mod ffi {
    use std::ffi::c_void;

    pub type Hinternet = *mut c_void;
    pub type Bool = i32;

    pub const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
    pub const WINHTTP_ACCESS_TYPE_NO_PROXY: u32 = 1;
    pub const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;

    pub const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;

    pub const WINHTTP_ADDREQ_FLAG_ADD: u32 = 0x2000_0000;
    pub const WINHTTP_ADDREQ_FLAG_REPLACE: u32 = 0x8000_0000;

    pub const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
    pub const WINHTTP_OPTION_REDIRECT_POLICY_NEVER: u32 = 0;

    pub const WINHTTP_QUERY_CONTENT_LENGTH: u32 = 5;
    pub const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
    pub const WINHTTP_QUERY_LOCATION: u32 = 33;
    pub const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;

    pub const ERROR_WINHTTP_TIMEOUT: u32 = 12002;
    pub const ERROR_WINHTTP_NAME_NOT_RESOLVED: u32 = 12007;
    pub const ERROR_WINHTTP_CANNOT_CONNECT: u32 = 12029;
    pub const ERROR_WINHTTP_CONNECTION_ERROR: u32 = 12030;
    pub const ERROR_WINHTTP_SECURE_FAILURE: u32 = 12175;

    #[link(name = "winhttp")]
    extern "system" {
        pub fn WinHttpOpen(
            psz_agent_w: *const u16,
            dw_access_type: u32,
            psz_proxy_w: *const u16,
            psz_proxy_bypass_w: *const u16,
            dw_flags: u32,
        ) -> Hinternet;

        pub fn WinHttpSetTimeouts(
            h_internet: Hinternet,
            n_resolve_timeout: i32,
            n_connect_timeout: i32,
            n_send_timeout: i32,
            n_receive_timeout: i32,
        ) -> Bool;

        pub fn WinHttpConnect(
            h_session: Hinternet,
            pswz_server_name: *const u16,
            n_server_port: u16,
            dw_reserved: u32,
        ) -> Hinternet;

        pub fn WinHttpOpenRequest(
            h_connect: Hinternet,
            pwsz_verb: *const u16,
            pwsz_object_name: *const u16,
            pwsz_version: *const u16,
            pwsz_referrer: *const u16,
            ppwsz_accept_types: *const *const u16,
            dw_flags: u32,
        ) -> Hinternet;

        pub fn WinHttpSetOption(
            h_internet: Hinternet,
            dw_option: u32,
            lp_buffer: *const c_void,
            dw_buffer_length: u32,
        ) -> Bool;

        pub fn WinHttpAddRequestHeaders(
            h_request: Hinternet,
            lpsz_headers: *const u16,
            dw_headers_length: u32,
            dw_modifiers: u32,
        ) -> Bool;

        pub fn WinHttpSendRequest(
            h_request: Hinternet,
            lpsz_headers: *const u16,
            dw_headers_length: u32,
            lp_optional: *mut c_void,
            dw_optional_length: u32,
            dw_total_length: u32,
            dw_context: usize,
        ) -> Bool;

        pub fn WinHttpReceiveResponse(h_request: Hinternet, lp_reserved: *mut c_void) -> Bool;

        pub fn WinHttpQueryHeaders(
            h_request: Hinternet,
            dw_info_level: u32,
            pwsz_name: *const u16,
            lp_buffer: *mut c_void,
            lpdw_buffer_length: *mut u32,
            lpdw_index: *mut u32,
        ) -> Bool;

        pub fn WinHttpQueryDataAvailable(
            h_request: Hinternet,
            lpdw_number_of_bytes_available: *mut u32,
        ) -> Bool;

        pub fn WinHttpReadData(
            h_request: Hinternet,
            lp_buffer: *mut c_void,
            dw_number_of_bytes_to_read: u32,
            lpdw_number_of_bytes_read: *mut u32,
        ) -> Bool;

        pub fn WinHttpCloseHandle(h_internet: Hinternet) -> Bool;
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetLastError() -> u32;
    }
}

/// Parsed HTTP/HTTPS URL components.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUrl {
    pub https: bool,
    pub host: String,
    pub port: u16,
    pub path_and_query: String,
}

impl ParsedUrl {
    pub fn is_loopback(&self) -> bool {
        self.host.eq_ignore_ascii_case("localhost")
            || self.host == "127.0.0.1"
            || self.host == "::1"
    }
}

/// Parses an `http://` or `https://` URL into host, port, scheme, and path+query.
pub fn parse_http_url(raw: &str) -> Result<ParsedUrl, String> {
    let trimmed = raw.trim();
    let (https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("Unsupported URL scheme (expected http:// or https://): {trimmed}"));
    };

    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => match rest.find('?') {
            Some(idx) => (&rest[..idx], format!("/{}", &rest[idx..])),
            None => (rest, "/".to_string()),
        },
    };

    let default_port = if https { 443 } else { 80 };
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let close = bracketed
            .find(']')
            .ok_or_else(|| format!("Invalid IPv6 host in URL: {trimmed}"))?;
        let host_part = bracketed[..close].to_string();
        let tail = &bracketed[close + 1..];
        let port = if let Some(pstr) = tail.strip_prefix(':') {
            pstr.parse::<u16>()
                .map_err(|_| format!("Invalid port in URL: {trimmed}"))?
        } else {
            default_port
        };
        (host_part, port)
    } else if let Some((h, pstr)) = authority.rsplit_once(':') {
        let port = pstr
            .parse::<u16>()
            .map_err(|_| format!("Invalid port in URL: {trimmed}"))?;
        (h.to_string(), port)
    } else {
        (authority.to_string(), default_port)
    };

    if host.is_empty() {
        return Err(format!("Empty host in URL: {trimmed}"));
    }

    Ok(ParsedUrl {
        https,
        host,
        port,
        path_and_query,
    })
}

/// Resolves a potentially relative HTTP `Location` redirect target against `base`.
fn resolve_redirect_url(base: &ParsedUrl, location: &str) -> Result<String, String> {
    let loc = location.trim();
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return Ok(loc.to_string());
    }
    let scheme = if base.https { "https" } else { "http" };
    let default_port = if base.https { 443 } else { 80 };
    let host_disp = if base.host.contains(':') {
        format!("[{}]", base.host)
    } else {
        base.host.clone()
    };
    let port_part = if base.port == default_port {
        String::new()
    } else {
        format!(":{}", base.port)
    };
    if loc.starts_with('/') {
        Ok(format!("{scheme}://{host_disp}{port_part}{loc}"))
    } else {
        Ok(format!("{scheme}://{host_disp}{port_part}/{loc}"))
    }
}

#[cfg(windows)]
fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
struct WinHttpHandle(ffi::Hinternet);

#[cfg(windows)]
impl WinHttpHandle {
    fn new(raw: ffi::Hinternet) -> Option<Self> {
        if raw.is_null() {
            None
        } else {
            Some(Self(raw))
        }
    }

    fn raw(&self) -> ffi::Hinternet {
        self.0
    }
}

#[cfg(windows)]
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = ffi::WinHttpCloseHandle(self.0);
            }
            self.0 = ptr::null_mut();
        }
    }
}

#[cfg(windows)]
fn format_winhttp_error(context: &str, url: &str) -> String {
    let code = unsafe { ffi::GetLastError() };
    let detail = match code {
        ffi::ERROR_WINHTTP_NAME_NOT_RESOLVED => {
            "Tidak ada koneksi internet atau DNS tidak dapat dijangkau (offline / DNS unresolved)"
        }
        ffi::ERROR_WINHTTP_CANNOT_CONNECT | ffi::ERROR_WINHTTP_CONNECTION_ERROR => {
            "Gagal terhubung ke server (offline atau koneksi diblokir)"
        }
        ffi::ERROR_WINHTTP_TIMEOUT => "Koneksi ke server timeout (periksa jaringan internet Anda)",
        ffi::ERROR_WINHTTP_SECURE_FAILURE => {
            "Handshake HTTPS/TLS gagal (periksa jam sistem Windows atau sertifikat)"
        }
        _ => "Kesalahan jaringan WinHTTP",
    };
    format!("{context} gagal untuk {url}: {detail} [WinHTTP={code}]")
}

/// HTTP response returned by `http_post_xml` or `http_get_bytes`.
#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status_code: u32,
    pub body: Vec<u8>,
}

#[cfg(windows)]
fn query_status_code(h_req: ffi::Hinternet) -> Result<u32, String> {
    let mut status: u32 = 0;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        ffi::WinHttpQueryHeaders(
            h_req,
            ffi::WINHTTP_QUERY_STATUS_CODE | ffi::WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            (&mut status as *mut u32).cast::<c_void>(),
            &mut size,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(format!(
            "WinHttpQueryHeaders(STATUS_CODE) failed [WinHTTP={}]",
            unsafe { ffi::GetLastError() }
        ));
    }
    Ok(status)
}

#[cfg(windows)]
fn query_header_string(h_req: ffi::Hinternet, info_level: u32) -> Option<String> {
    let mut byte_len: u32 = 0;
    unsafe {
        let _ = ffi::WinHttpQueryHeaders(
            h_req,
            info_level,
            ptr::null(),
            ptr::null_mut(),
            &mut byte_len,
            ptr::null_mut(),
        );
    }
    if byte_len < 2 || byte_len > 65536 {
        return None;
    }
    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    let ok = unsafe {
        ffi::WinHttpQueryHeaders(
            h_req,
            info_level,
            ptr::null(),
            buf.as_mut_ptr().cast::<c_void>(),
            &mut byte_len,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return None;
    }
    let chars = (byte_len as usize) / 2;
    let slice = &buf[..chars.min(buf.len())];
    let trimmed = match slice.iter().position(|&c| c == 0) {
        Some(n) => &slice[..n],
        None => slice,
    };
    Some(String::from_utf16_lossy(trimmed))
}

#[cfg(windows)]
fn open_request_with_redirects(
    method: &str,
    initial_url: &str,
    user_agent: &str,
    extra_headers: &[(&str, &str)],
    body: Option<&[u8]>,
    timeout_ms: u32,
) -> Result<(WinHttpHandle, WinHttpHandle, WinHttpHandle, u32, Option<u64>, String), String> {
    let mut current_url = initial_url.to_string();
    let mut current_method = method.to_string();
    let mut current_body = body;
    let ua_w = to_wide_nul(user_agent);

    for _redirect_hop in 0..=5u8 {
        let parsed = parse_http_url(&current_url)?;
        let access = if parsed.is_loopback() {
            ffi::WINHTTP_ACCESS_TYPE_NO_PROXY
        } else {
            ffi::WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
        };

        let session = WinHttpHandle::new(unsafe {
            ffi::WinHttpOpen(ua_w.as_ptr(), access, ptr::null(), ptr::null(), 0)
        })
        .or_else(|| {
            WinHttpHandle::new(unsafe {
                ffi::WinHttpOpen(
                    ua_w.as_ptr(),
                    ffi::WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                    ptr::null(),
                    ptr::null(),
                    0,
                )
            })
        })
        .ok_or_else(|| format_winhttp_error("WinHttpOpen", &current_url))?;

        let t_ms = timeout_ms.clamp(1_000, 300_000) as i32;
        let conn_ms = t_ms.min(15_000);
        unsafe {
            let _ = ffi::WinHttpSetTimeouts(session.raw(), conn_ms, conn_ms, t_ms, t_ms);
        }

        let host_w = to_wide_nul(&parsed.host);
        let connect = WinHttpHandle::new(unsafe {
            ffi::WinHttpConnect(session.raw(), host_w.as_ptr(), parsed.port, 0)
        })
        .ok_or_else(|| format_winhttp_error("WinHttpConnect", &current_url))?;

        let verb_w = to_wide_nul(&current_method);
        let path_w = to_wide_nul(&parsed.path_and_query);
        let flags = if parsed.https {
            ffi::WINHTTP_FLAG_SECURE
        } else {
            0
        };
        let request = WinHttpHandle::new(unsafe {
            ffi::WinHttpOpenRequest(
                connect.raw(),
                verb_w.as_ptr(),
                path_w.as_ptr(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                flags,
            )
        })
        .ok_or_else(|| format_winhttp_error("WinHttpOpenRequest", &current_url))?;

        // Handle redirects explicitly so HTTPS->HTTP and cross-host GitHub CDN redirects work cleanly.
        let never_redirect: u32 = ffi::WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        unsafe {
            let _ = ffi::WinHttpSetOption(
                request.raw(),
                ffi::WINHTTP_OPTION_REDIRECT_POLICY,
                (&never_redirect as *const u32).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
            );
        }

        for (k, v) in extra_headers {
            let hdr_line = format!("{k}: {v}\r\n");
            let hdr_w = to_wide_nul(&hdr_line);
            let char_len = (hdr_w.len().saturating_sub(1)) as u32;
            unsafe {
                let _ = ffi::WinHttpAddRequestHeaders(
                    request.raw(),
                    hdr_w.as_ptr(),
                    char_len,
                    ffi::WINHTTP_ADDREQ_FLAG_ADD | ffi::WINHTTP_ADDREQ_FLAG_REPLACE,
                );
            }
        }

        let (opt_ptr, opt_len) = match current_body {
            Some(bytes) if !bytes.is_empty() => {
                (bytes.as_ptr() as *mut c_void, bytes.len() as u32)
            }
            _ => (ptr::null_mut(), 0u32),
        };
        let sent = unsafe {
            ffi::WinHttpSendRequest(
                request.raw(),
                ptr::null(),
                0,
                opt_ptr,
                opt_len,
                opt_len,
                0,
            )
        };
        if sent == 0 {
            return Err(format_winhttp_error("WinHttpSendRequest", &current_url));
        }

        let recvd = unsafe { ffi::WinHttpReceiveResponse(request.raw(), ptr::null_mut()) };
        if recvd == 0 {
            return Err(format_winhttp_error("WinHttpReceiveResponse", &current_url));
        }

        let status = query_status_code(request.raw())?;
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = query_header_string(request.raw(), ffi::WINHTTP_QUERY_LOCATION) {
                current_url = resolve_redirect_url(&parsed, &loc)?;
                if status == 303 {
                    current_method = "GET".to_string();
                    current_body = None;
                }
                continue;
            }
        }

        let content_len = query_header_string(request.raw(), ffi::WINHTTP_QUERY_CONTENT_LENGTH)
            .and_then(|s| s.trim().parse::<u64>().ok());

        return Ok((session, connect, request, status, content_len, current_url));
    }

    Err(format!("Too many HTTP redirects (> 5) for {initial_url}"))
}

/// Sends an HTTP/HTTPS `POST` with an XML plist body (e.g. Apple TSS `gs.apple.com/TSS/controller?action=2`
/// or local loopback mock `http://127.0.0.1:<port>/TSS/controller?action=2`).
#[cfg(windows)]
pub fn http_post_xml(
    url: &str,
    xml_body: &[u8],
    user_agent: &str,
    extra_headers: &[(&str, &str)],
    timeout_ms: u32,
) -> Result<HttpResponse, String> {
    let mut headers: Vec<(&str, &str)> = Vec::with_capacity(extra_headers.len() + 2);
    let mut has_ct = false;
    let mut has_cc = false;
    for &(k, v) in extra_headers {
        if k.eq_ignore_ascii_case("Content-Type") {
            has_ct = true;
        }
        if k.eq_ignore_ascii_case("Cache-Control") {
            has_cc = true;
        }
        headers.push((k, v));
    }
    if !has_ct {
        headers.push(("Content-Type", "text/xml; charset=\"utf-8\""));
    }
    if !has_cc {
        headers.push(("Cache-Control", "no-cache"));
    }

    let (_sess, _conn, req, status, content_len, final_url) = open_request_with_redirects(
        "POST",
        url,
        user_agent,
        &headers,
        Some(xml_body),
        timeout_ms,
    )?;

    let mut out = Vec::with_capacity(content_len.unwrap_or(4096).min(16 * 1024 * 1024) as usize);
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let mut avail: u32 = 0;
        let q_ok = unsafe { ffi::WinHttpQueryDataAvailable(req.raw(), &mut avail) };
        if q_ok == 0 {
            return Err(format_winhttp_error("WinHttpQueryDataAvailable", &final_url));
        }
        if avail == 0 {
            break;
        }
        let to_read = (avail as usize).min(chunk.len()) as u32;
        let mut read_n: u32 = 0;
        let r_ok = unsafe {
            ffi::WinHttpReadData(
                req.raw(),
                chunk.as_mut_ptr().cast::<c_void>(),
                to_read,
                &mut read_n,
            )
        };
        if r_ok == 0 {
            return Err(format_winhttp_error("WinHttpReadData", &final_url));
        }
        if read_n == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..read_n as usize]);
        if out.len() > 64 * 1024 * 1024 {
            return Err(format!("HTTP response exceeded 64 MB safety cap for {final_url}"));
        }
    }

    Ok(HttpResponse {
        status_code: status,
        body: out,
    })
}

/// Performs an HTTP/HTTPS `GET` and returns the full response bytes.
#[cfg(windows)]
pub fn http_get_bytes(url: &str, timeout_ms: u32) -> Result<HttpResponse, String> {
    let (_sess, _conn, req, status, content_len, final_url) = open_request_with_redirects(
        "GET",
        url,
        "iPhoneLink/5.0",
        &[("Cache-Control", "no-cache")],
        None,
        timeout_ms,
    )?;

    let mut out = Vec::with_capacity(content_len.unwrap_or(4096).min(64 * 1024 * 1024) as usize);
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let mut avail: u32 = 0;
        let q_ok = unsafe { ffi::WinHttpQueryDataAvailable(req.raw(), &mut avail) };
        if q_ok == 0 {
            return Err(format_winhttp_error("WinHttpQueryDataAvailable", &final_url));
        }
        if avail == 0 {
            break;
        }
        let to_read = (avail as usize).min(chunk.len()) as u32;
        let mut read_n: u32 = 0;
        let r_ok = unsafe {
            ffi::WinHttpReadData(
                req.raw(),
                chunk.as_mut_ptr().cast::<c_void>(),
                to_read,
                &mut read_n,
            )
        };
        if r_ok == 0 {
            return Err(format_winhttp_error("WinHttpReadData", &final_url));
        }
        if read_n == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..read_n as usize]);
    }

    Ok(HttpResponse {
        status_code: status,
        body: out,
    })
}

/// Atomically downloads `url` to `dest_path` via `<dest_path>.part` -> `fs::rename`.
/// Deletes `<dest_path>.part` on ANY error so zero corrupt partial files remain on disk.
#[cfg(windows)]
pub fn http_download_to_file_atomic<F>(
    url: &str,
    dest_path: &Path,
    timeout_ms: u32,
    mut on_progress: F,
) -> Result<u64, String>
where
    F: FnMut(u64, Option<u64>),
{
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Gagal membuat folder tujuan {}: {e}", parent.display()))?;
    }

    let part_path = PathBuf::from(format!("{}.part", dest_path.display()));
    let _ = fs::remove_file(&part_path);

    let download_res = (|| -> Result<u64, String> {
        let (_sess, _conn, req, status, content_len, final_url) = open_request_with_redirects(
            "GET",
            url,
            "iPhoneLink/5.0",
            &[("Cache-Control", "no-cache")],
            None,
            timeout_ms,
        )?;
        if status != 200 {
            return Err(format!(
                "HTTP status {status} saat mengunduh {final_url}"
            ));
        }

        let mut file = File::create(&part_path)
            .map_err(|e| format!("Gagal membuat file sementara {}: {e}", part_path.display()))?;
        let mut downloaded: u64 = 0;
        let mut buf = vec![0u8; 64 * 1024];

        loop {
            let mut avail: u32 = 0;
            let q_ok = unsafe { ffi::WinHttpQueryDataAvailable(req.raw(), &mut avail) };
            if q_ok == 0 {
                return Err(format_winhttp_error("WinHttpQueryDataAvailable", &final_url));
            }
            if avail == 0 {
                break;
            }
            let to_read = (avail as usize).min(buf.len()) as u32;
            let mut read_n: u32 = 0;
            let r_ok = unsafe {
                ffi::WinHttpReadData(
                    req.raw(),
                    buf.as_mut_ptr().cast::<c_void>(),
                    to_read,
                    &mut read_n,
                )
            };
            if r_ok == 0 {
                return Err(format_winhttp_error("WinHttpReadData", &final_url));
            }
            if read_n == 0 {
                break;
            }
            file.write_all(&buf[..read_n as usize])
                .map_err(|e| format!("Gagal menulis file sementara {}: {e}", part_path.display()))?;
            downloaded = downloaded.saturating_add(u64::from(read_n));
            on_progress(downloaded, content_len);
        }

        if downloaded == 0 {
            return Err(format!("Server mengembalikan berkas kosong (0 byte) untuk {final_url}"));
        }
        if let Some(expected) = content_len {
            if expected > 0 && downloaded < expected {
                return Err(format!(
                    "Unduhan terputus ({downloaded}/{expected} byte) untuk {final_url}"
                ));
            }
        }
        file.flush()
            .map_err(|e| format!("Gagal flush {}: {e}", part_path.display()))?;
        drop(file);

        if dest_path.exists() {
            let _ = fs::remove_file(dest_path);
        }
        fs::rename(&part_path, dest_path).map_err(|e| {
            format!(
                "Gagal memindahkan {} -> {}: {e}",
                part_path.display(),
                dest_path.display()
            )
        })?;
        Ok(downloaded)
    })();

    if download_res.is_err() {
        let _ = fs::remove_file(&part_path);
    }
    download_res
}

#[cfg(not(windows))]
pub fn http_post_xml(
    _url: &str,
    _xml_body: &[u8],
    _user_agent: &str,
    _extra_headers: &[(&str, &str)],
    _timeout_ms: u32,
) -> Result<HttpResponse, String> {
    Err("WinHTTP client is only available on Windows".into())
}

#[cfg(not(windows))]
pub fn http_get_bytes(_url: &str, _timeout_ms: u32) -> Result<HttpResponse, String> {
    Err("WinHTTP client is only available on Windows".into())
}

#[cfg(not(windows))]
pub fn http_download_to_file_atomic<F>(
    _url: &str,
    _dest_path: &Path,
    _timeout_ms: u32,
    _on_progress: F,
) -> Result<u64, String>
where
    F: FnMut(u64, Option<u64>),
{
    Err("WinHTTP client is only available on Windows".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write as IoWrite};
    use std::net::TcpListener;

    #[test]
    fn test_parse_http_url_variants() {
        let u1 = parse_http_url("https://raw.githubusercontent.com/doronz88/DeveloperDiskImage/main/PersonalizedImages/Xcode_iOS_DDI_Cryptex/Image.dmg").unwrap();
        assert!(u1.https);
        assert_eq!(u1.host, "raw.githubusercontent.com");
        assert_eq!(u1.port, 443);
        assert!(u1.path_and_query.ends_with("/Image.dmg"));

        let u2 = parse_http_url("http://gs.apple.com/TSS/controller?action=2").unwrap();
        assert!(!u2.https);
        assert_eq!(u2.host, "gs.apple.com");
        assert_eq!(u2.port, 80);
        assert_eq!(u2.path_and_query, "/TSS/controller?action=2");

        let u3 = parse_http_url("http://127.0.0.1:18443/TSS/controller?action=2").unwrap();
        assert!(!u3.https);
        assert!(u3.is_loopback());
        assert_eq!(u3.port, 18443);
    }

    #[cfg(windows)]
    #[test]
    fn test_winhttp_post_xml_and_atomic_download_over_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let payload = b"SYNTHETIC-DDI-ASSET-PAYLOAD-251".to_vec();
        let payload_srv = payload.clone();

        let srv = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut s, _) = listener.accept().unwrap();
                let mut req_buf = vec![0u8; 8192];
                let n = s.read(&mut req_buf).unwrap();
                let req_str = String::from_utf8_lossy(&req_buf[..n]).to_string();
                if req_str.starts_with("POST /TSS/controller?action=2") {
                    let body = "STATUS=0&MESSAGE=SUCCESS&REQUEST_STRING=<plist version=\"1.0\"><dict/></plist>";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = s.write_all(resp.as_bytes());
                } else if req_str.starts_with("GET /redirect-asset") {
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/asset.bin\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = s.write_all(resp.as_bytes());
                } else if req_str.starts_with("GET /asset.bin") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload_srv.len()
                    );
                    let _ = s.write_all(hdr.as_bytes());
                    let _ = s.write_all(&payload_srv);
                }
                let _ = s.flush();
            }
        });

        let post_resp = http_post_xml(
            &format!("http://127.0.0.1:{port}/TSS/controller?action=2"),
            b"<plist version=\"1.0\"><dict/></plist>",
            "InetURL/1.0",
            &[],
            5_000,
        )
        .expect("WinHTTP POST to loopback TSS should succeed");
        assert_eq!(post_resp.status_code, 200);
        assert!(String::from_utf8_lossy(&post_resp.body).contains("MESSAGE=SUCCESS"));

        let tmp = std::env::temp_dir().join(format!("ipl-winhttp-test-{}.bin", std::process::id()));
        let part = PathBuf::from(format!("{}.part", tmp.display()));
        let _ = fs::remove_file(&tmp);
        let _ = fs::remove_file(&part);
        let mut seen_bytes = 0u64;
        let written = http_download_to_file_atomic(
            &format!("http://127.0.0.1:{port}/redirect-asset"),
            &tmp,
            5_000,
            |done, _| seen_bytes = done,
        )
        .expect("WinHTTP redirect atomic download should succeed");
        assert_eq!(written as usize, payload.len());
        assert_eq!(seen_bytes as usize, payload.len());
        assert_eq!(fs::read(&tmp).unwrap(), payload);
        assert!(!part.exists(), ".part file must not remain after atomic rename");

        let _ = fs::remove_file(&tmp);
        let _ = srv.join();
    }
}
