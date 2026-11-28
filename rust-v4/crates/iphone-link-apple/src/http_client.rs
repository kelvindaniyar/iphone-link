//! Cross-platform HTTPS download for the Developer Disk Image cache, built on `idevice::http`
//! (rustls + webpki roots, redirects followed).

use std::path::Path;
use std::time::Duration;

/// Downloads `url` to `dest` atomically (`<dest>.part` then rename) and returns the byte count.
///
/// `timeout_ms` bounds the whole transfer (at least 2 minutes, since the body is buffered).
/// `on_progress(downloaded, total)` is called at start and on completion.
/// Must be called outside an async runtime thread (it blocks on the shared runtime).
pub fn http_download_to_file_atomic(
    url: &str,
    dest: &Path,
    timeout_ms: u64,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<u64, String> {
    // Plain HTTP is only allowed to loopback (local test mirrors).
    if !(url.starts_with("https://") || url.starts_with("http://127.0.0.1:") || url.starts_with("http://[::1]:")) {
        return Err(format!("refusing non-HTTPS download: {url}"));
    }
    on_progress(0, None);
    let timeout = Duration::from_millis(timeout_ms.max(120_000));
    let resp = crate::link::block_on(async {
        tokio::time::timeout(timeout, idevice::http::get(url)).await
    })
    .map_err(|_| format!("timeout after {}s", timeout.as_secs()))?
    .map_err(|e| format!("{e}"))?;
    if !(200..300).contains(&resp.status) {
        return Err(format!("HTTP {}", resp.status));
    }

    let part = dest.with_extension("part");
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    std::fs::write(&part, &resp.body).map_err(|e| format!("write {}: {e}", part.display()))?;
    std::fs::rename(&part, dest).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        format!("rename {}: {e}", dest.display())
    })?;
    let n = resp.body.len() as u64;
    on_progress(n, Some(n));
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_plain_http() {
        let dest = std::env::temp_dir().join("ipl_http_client_test.bin");
        assert!(http_download_to_file_atomic("http://example.com/x", &dest, 1000, |_, _| {}).is_err());
        assert!(!dest.exists());
    }
}
