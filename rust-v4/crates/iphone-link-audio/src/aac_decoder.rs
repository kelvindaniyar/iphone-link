//! Thread-safe AAC-ELD audio decoder wrapping zlaac.dll native FFI.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use crate::{
    patch_aac_eld_cookie, ZlAacLib, COREDEVICE_AAC_ELD_COOKIE, DEFAULT_AAC_ELD_COOKIE,
    MAX_FRAMES_PER_AU,
};

/// Selects default Apple AudioSpecificConfig cookie (`48 kHz` CoreDevice vs `44.1 kHz` AirPlay).
pub fn select_default_aac_eld_cookie(sample_rate: u32) -> [u8; 4] {
    if sample_rate == 48_000 {
        COREDEVICE_AAC_ELD_COOKIE
    } else {
        DEFAULT_AAC_ELD_COOKIE
    }
}

/// Converts `zl_aac_decode` returned frame count into total interleaved PCM sample count.
pub fn compute_decoded_pcm_sample_count(
    frames_decoded: i32,
    channels: u16,
    buffer_len: usize,
) -> Result<usize, String> {
    if frames_decoded < 0 {
        return Err(format!("AAC decode error code: {}", frames_decoded));
    }
    let total = (frames_decoded as usize)
        .saturating_mul(channels as usize)
        .min(buffer_len);
    Ok(total)
}

/// AAC-ELD audio decoder instance.
pub struct AacEldDecoder {
    lib: ZlAacLib,
    context: *mut std::ffi::c_void,
    sample_rate: u32,
    channels: u16,
    cookie: Vec<u8>,
    dll_path: PathBuf,
}

unsafe impl Send for AacEldDecoder {}
unsafe impl Sync for AacEldDecoder {}

impl AacEldDecoder {
    /// Load zlaac.dll and initialize AAC-ELD decoder context with auto-selected cookie (`48 kHz` vs `44.1 kHz`).
    pub fn new(dll_path: &Path, sample_rate: u32, channels: u16) -> Result<Self, String> {
        let default_cookie = select_default_aac_eld_cookie(sample_rate);
        Self::new_with_cookie(dll_path, sample_rate, channels, &default_cookie)
    }

    /// Load zlaac.dll and initialize AAC-ELD decoder context with an explicit AudioSpecificConfig cookie.
    pub fn new_with_cookie(
        dll_path: &Path,
        sample_rate: u32,
        channels: u16,
        raw_cookie: &[u8],
    ) -> Result<Self, String> {
        let lib = ZlAacLib::load(dll_path)?;
        let cookie = patch_aac_eld_cookie(raw_cookie);
        // SAFETY: `lib.open` expects a valid pointer to `cookie` bytes of length `cookie.len()`
        // and valid sample rate/channel counts; returned opaque handle is checked for null below.
        let context = unsafe {
            (lib.open)(
                cookie.as_ptr(),
                cookie.len() as i32,
                sample_rate as i32,
                channels as i32,
                sample_rate as i32,
            )
        };

        if context.is_null() {
            return Err("zl_aac_open returned null context handle".to_string());
        }

        Ok(Self {
            lib,
            context,
            sample_rate,
            channels,
            cookie,
            dll_path: dll_path.to_path_buf(),
        })
    }

    /// Decode an AAC-ELD Access Unit payload into interleaved 16-bit PCM stereo samples.
    pub fn decode_access_unit(&mut self, payload: &[u8]) -> Result<Vec<i16>, String> {
        if payload.is_empty() {
            return Ok(Vec::new());
        }

        // Buffer sized for stereo 16-bit PCM frames (`MAX_FRAMES_PER_AU * channels` samples).
        let mut out_samples = vec![0i16; MAX_FRAMES_PER_AU * (self.channels as usize)];
        // SAFETY: `self.context` is a non-null handle owned by `Self`, `payload` is non-empty,
        // `out_samples` has capacity `MAX_FRAMES_PER_AU * self.channels`, and `max_frames` passes
        // frame capacity (`MAX_FRAMES_PER_AU`), not sample count.
        let frames_decoded = unsafe {
            (self.lib.decode)(
                self.context,
                payload.as_ptr(),
                payload.len() as i32,
                out_samples.as_mut_ptr(),
                MAX_FRAMES_PER_AU as i32,
            )
        };

        let total_samples =
            compute_decoded_pcm_sample_count(frames_decoded, self.channels, out_samples.len())?;
        out_samples.truncate(total_samples);
        Ok(out_samples)
    }

    /// Reset internal decoder state by reopening decoder context with the stored patched cookie.
    pub fn reset(&mut self) -> Result<(), String> {
        if !self.context.is_null() {
            // SAFETY: `self.context` was created by `self.lib.open` and has not been closed yet.
            unsafe {
                (self.lib.close)(self.context);
            }
            self.context = std::ptr::null_mut();
        }

        // SAFETY: `self.cookie` contains the patched AudioSpecificConfig bytes valid for this call.
        let ctx = unsafe {
            (self.lib.open)(
                self.cookie.as_ptr(),
                self.cookie.len() as i32,
                self.sample_rate as i32,
                self.channels as i32,
                self.sample_rate as i32,
            )
        };

        if ctx.is_null() {
            return Err("Failed to re-initialize AAC-ELD decoder context on reset".to_string());
        }

        self.context = ctx;
        Ok(())
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn cookie(&self) -> &[u8] {
        &self.cookie
    }

    pub fn dll_path(&self) -> &Path {
        &self.dll_path
    }
}

impl Drop for AacEldDecoder {
    fn drop(&mut self) {
        if !self.context.is_null() {
            // SAFETY: `self.context` is a live decoder context owned exclusively by `Self`.
            unsafe {
                (self.lib.close)(self.context);
            }
            self.context = std::ptr::null_mut();
        }
    }
}

/// Thread-safe shared wrapper for AAC-ELD decoder.
pub struct SharedAacDecoder {
    inner: Mutex<Option<AacEldDecoder>>,
}

impl Default for SharedAacDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedAacDecoder {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(None),
        }
    }

    pub fn initialize(&self, dll_path: &Path, sample_rate: u32, channels: u16) -> Result<(), String> {
        let decoder = AacEldDecoder::new(dll_path, sample_rate, channels)?;
        let mut guard = self.inner.lock().map_err(|e| e.to_string())?;
        *guard = Some(decoder);
        Ok(())
    }

    pub fn is_ready(&self) -> bool {
        self.inner.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    pub fn decode(&self, payload: &[u8]) -> Result<Vec<i16>, String> {
        let mut guard = self.inner.lock().map_err(|e| e.to_string())?;
        match guard.as_mut() {
            Some(decoder) => decoder.decode_access_unit(payload),
            None => Err("AAC decoder not initialized".to_string()),
        }
    }

    pub fn reset(&self) -> Result<(), String> {
        let mut guard = self.inner.lock().map_err(|e| e.to_string())?;
        if let Some(decoder) = guard.as_mut() {
            decoder.reset()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_shared_decoder_initial_state() {
        let shared = SharedAacDecoder::new();
        assert!(!shared.is_ready());
        let res = shared.decode(&[0x00, 0x01]);
        assert!(res.is_err());
    }

    #[test]
    fn test_patch_cookie_logic() {
        let patched = patch_aac_eld_cookie(&DEFAULT_AAC_ELD_COOKIE);
        assert_eq!(patched[2] & 0x10, 0x10);
    }

    #[test]
    fn test_tahap299_aac_eld_cookie_48khz_and_reset_preserves_cookie() {
        assert_eq!(select_default_aac_eld_cookie(48_000), COREDEVICE_AAC_ELD_COOKIE);
        assert_eq!(select_default_aac_eld_cookie(44_100), DEFAULT_AAC_ELD_COOKIE);
        let patched_cd = patch_aac_eld_cookie(&COREDEVICE_AAC_ELD_COOKIE);
        assert_eq!(patched_cd, [0xF8, 0xE6, 0x50, 0x00]);
    }

    #[test]
    fn test_tahap299_aac_decoder_max_frames_and_stereo_truncate_math() {
        let cap = MAX_FRAMES_PER_AU * 2;
        assert_eq!(
            compute_decoded_pcm_sample_count(480, 2, cap).unwrap(),
            960
        );
        assert_eq!(
            compute_decoded_pcm_sample_count(512, 2, cap).unwrap(),
            1024
        );
        assert_eq!(
            compute_decoded_pcm_sample_count(MAX_FRAMES_PER_AU as i32 + 50, 2, cap).unwrap(),
            cap
        );
        assert!(compute_decoded_pcm_sample_count(-1, 2, cap).is_err());
    }

    #[test]
    fn test_tahap299_aac_decoder_real_zlaac_dll_48khz_init_and_reset() {
        let dll_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("bins")
            .join("zlaac.dll");
        assert!(dll_path.is_file(), "bins/zlaac.dll must exist for offline decoder check");
        let mut dec = AacEldDecoder::new(&dll_path, 48_000, 2)
            .expect("AacEldDecoder 48kHz stereo init with CoreDevice cookie must succeed");
        let expected_cookie = patch_aac_eld_cookie(&COREDEVICE_AAC_ELD_COOKIE);
        assert_eq!(dec.cookie(), expected_cookie.as_slice());
        dec.reset().expect("reset must reopen with preserved 48kHz cookie");
        assert_eq!(dec.cookie(), expected_cookie.as_slice());
    }
}
