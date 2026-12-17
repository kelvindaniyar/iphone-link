//! Native Win32 MS Clipboard <-> PNG/DIB/UTF-16 bridge for Tahap 304 Universal Clipboard.
//! - Zero external crates (`user32`, `kernel32`, `ole32`, `gdiplus`).
//! - Hidden `HWND_MESSAGE` window with `AddClipboardFormatListener` (`WM_CLIPBOARDUPDATE`) and 30 ms timer debounce.
//! - Strict RAII `Drop` guards (`ClipboardOpenGuard`, `GlobalLockGuard`, `GlobalMemOwner`, `GdipBitmapGuard`, `ComStreamGuard`).
//! - GDI+ PNG encoder locked to `PixelFormat32bppARGB` (`0x0026_200A`) + exact `IStream::Seek` length + pure-Rust stored PNG fallback.
//! - Privacy invariant: NEVER logs clipboard text or raw image bytes.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use iphone_link_apple::pasteboard::{
    PasteboardPayload, MAX_PASTEBOARD_IMAGE_BYTES, MAX_PASTEBOARD_TEXT_BYTES, UTI_PNG,
};
use iphone_link_apple::physical_stream::zlib_wrap_stored;
use iphone_link_apple::win_cng::sha256_chunks;

pub const ECHO_COOLDOWN_MS: u64 = 1_200;
pub const CLIPBOARD_TEXT_CAP_BYTES: usize = MAX_PASTEBOARD_TEXT_BYTES;
pub const CLIPBOARD_IMAGE_CAP_BYTES: usize = MAX_PASTEBOARD_IMAGE_BYTES;

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_DIBV5: u32 = 17;
const GMEM_MOVEABLE: u32 = 0x0002;
const HWND_MESSAGE: isize = -3;
const WM_DESTROY: u32 = 0x0002;
const WM_CLOSE: u32 = 0x0010;
const WM_TIMER: u32 = 0x0113;
const WM_CLIPBOARDUPDATE: u32 = 0x031D;
const DEBOUNCE_TIMER_ID: usize = 1;
const DEBOUNCE_MS: u32 = 30;
const PIXEL_FORMAT_32BPP_ARGB: i32 = 0x0026_200A;
const STREAM_SEEK_SET: u32 = 0;
const STREAM_SEEK_END: u32 = 2;
const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

#[repr(C)]
struct WinGuid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

// Built-in GDI+ PNG Encoder CLSID `{557CF406-1A04-11D3-9A73-0000F81EF32E}`.
const CLSID_PNG_ENCODER: WinGuid = WinGuid {
    data1: 0x557C_F406,
    data2: 0x1A04,
    data3: 0x11D3,
    data4: [0x9A, 0x73, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E],
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardPayload {
    Text(String),
    ImagePng(Vec<u8>),
}

impl ClipboardPayload {
    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Text(_) => "text",
            Self::ImagePng(_) => "png",
        }
    }

    pub fn byte_len(&self) -> usize {
        match self {
            Self::Text(t) => t.len(),
            Self::ImagePng(b) => b.len(),
        }
    }

    pub fn content_sha256(&self) -> [u8; 32] {
        match self {
            Self::Text(t) => sha256_chunks(&[b"TXT\0", t.as_bytes()]),
            Self::ImagePng(b) => sha256_chunks(&[b"IMG\0", b.as_slice()]),
        }
    }

    pub fn into_pasteboard_payload(self) -> PasteboardPayload {
        match self {
            Self::Text(t) => PasteboardPayload::Text(t),
            Self::ImagePng(b) => PasteboardPayload::Image {
                uti: UTI_PNG.into(),
                bytes: b,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardReadError {
    Empty,
    OversizedText(usize),
    OversizedImage(usize),
    LockTimeout,
    DecodeError(String),
}

/// Strictly metadata-only log formatting (NEVER logs clipboard text or image bytes).
pub fn format_safe_clipboard_log_line(action: &str, payload: &ClipboardPayload) -> String {
    format!(
        "action={action} kind={} bytes={}",
        payload.kind_label(),
        payload.byte_len()
    )
}

#[derive(Debug, Clone)]
struct EchoState {
    last_pc_seq: u32,
    last_ios_change_count: u64,
    last_payload_sha256: Option<[u8; 32]>,
    suppress_pc_until: Option<Instant>,
    suppress_ios_until: Option<Instant>,
}

pub struct ClipboardEchoGuard {
    inner: Mutex<EchoState>,
}

impl ClipboardEchoGuard {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(EchoState {
                last_pc_seq: 0,
                last_ios_change_count: 0,
                last_payload_sha256: None,
                suppress_pc_until: None,
                suppress_ios_until: None,
            }),
        }
    }

    pub fn record_ios_to_pc_write(&self, sha256: [u8; 32], pc_seq: u32, ios_cc: u64) {
        self.record_ios_to_pc_write_at(sha256, pc_seq, ios_cc, Instant::now());
    }

    pub fn record_ios_to_pc_write_at(
        &self,
        sha256: [u8; 32],
        pc_seq: u32,
        ios_cc: u64,
        now: Instant,
    ) {
        if let Ok(mut g) = self.inner.lock() {
            g.last_payload_sha256 = Some(sha256);
            if pc_seq != 0 {
                g.last_pc_seq = pc_seq;
            }
            if ios_cc != 0 {
                g.last_ios_change_count = ios_cc;
            }
            g.suppress_pc_until = Some(now + Duration::from_millis(ECHO_COOLDOWN_MS));
        }
    }

    pub fn record_pc_to_ios_push(&self, sha256: [u8; 32], pc_seq: u32, ios_cc: u64) {
        self.record_pc_to_ios_push_at(sha256, pc_seq, ios_cc, Instant::now());
    }

    pub fn record_pc_to_ios_push_at(
        &self,
        sha256: [u8; 32],
        pc_seq: u32,
        ios_cc: u64,
        now: Instant,
    ) {
        if let Ok(mut g) = self.inner.lock() {
            g.last_payload_sha256 = Some(sha256);
            if pc_seq != 0 {
                g.last_pc_seq = pc_seq;
            }
            if ios_cc != 0 {
                g.last_ios_change_count = ios_cc;
            }
            g.suppress_ios_until = Some(now + Duration::from_millis(ECHO_COOLDOWN_MS));
        }
    }

    pub fn should_suppress_pc_event(&self, sha256: [u8; 32], pc_seq: u32, now: Instant) -> bool {
        let Ok(g) = self.inner.lock() else {
            return false;
        };
        if pc_seq != 0 && pc_seq == g.last_pc_seq && g.last_payload_sha256 == Some(sha256) {
            return true;
        }
        if g.last_payload_sha256 == Some(sha256) {
            if let Some(until) = g.suppress_pc_until {
                if now <= until {
                    return true;
                }
            }
        }
        false
    }

    pub fn should_suppress_ios_event(&self, sha256: [u8; 32], ios_cc: u64, now: Instant) -> bool {
        let Ok(g) = self.inner.lock() else {
            return false;
        };
        if ios_cc != 0 && ios_cc == g.last_ios_change_count {
            return true;
        }
        if g.last_payload_sha256 == Some(sha256) {
            if let Some(until) = g.suppress_ios_until {
                if now <= until {
                    return true;
                }
            }
        }
        false
    }
}

impl Default for ClipboardEchoGuard {
    fn default() -> Self {
        Self::new()
    }
}

pub fn encode_utf8_to_utf16le_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn decode_utf16le_nul_to_utf8(units: &[u16]) -> String {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let s = buf.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let s = buf.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_i32_le(buf: &[u8], off: usize) -> Option<i32> {
    let s = buf.get(off..off + 4)?;
    Some(i32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn extract_masked_channel(word: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let shifted_mask = mask >> shift;
    let bits = shifted_mask.count_ones();
    let val = (word & mask) >> shift;
    if bits >= 8 {
        (val >> (bits - 8)) as u8
    } else if bits > 0 {
        ((val * 255) / ((1u32 << bits) - 1)) as u8
    } else {
        0
    }
}

/// Decodes Win32 `CF_DIB` (`BITMAPINFOHEADER` >= 40) or `CF_DIBV5` (124B) into top-down
/// straight BGRA `[B, G, R, A]`. Handles `BI_RGB`, `BI_BITFIELDS`, 24bpp, 32bpp, bottom-up,
/// top-down, and promotes all-zero alpha in 32bpp GDI screenshots to opaque `0xFF`.
pub fn dib_bytes_to_bgra(dib: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    if dib.len() < 40 {
        return Err("DIB buffer smaller than 40-byte BITMAPINFOHEADER".into());
    }
    let header_size = read_u32_le(dib, 0).ok_or("missing biSize")? as usize;
    if header_size < 40 || dib.len() < header_size {
        return Err(format!("invalid DIB header size {header_size}"));
    }
    let width_i32 = read_i32_le(dib, 4).ok_or("missing biWidth")?;
    let height_i32 = read_i32_le(dib, 8).ok_or("missing biHeight")?;
    if width_i32 <= 0 || height_i32 == 0 {
        return Err("non-positive DIB width or zero height".into());
    }
    let width = width_i32 as u32;
    let top_down = height_i32 < 0;
    let height = height_i32.unsigned_abs();
    if width > 16384 || height > 16384 || (u64::from(width) * u64::from(height)) > 64_000_000 {
        return Err(format!("DIB dimensions out of safe bounds ({width}x{height})"));
    }

    let planes = read_u16_le(dib, 12).ok_or("missing biPlanes")?;
    let bpp = read_u16_le(dib, 14).ok_or("missing biBitCount")?;
    let compression = read_u32_le(dib, 16).ok_or("missing biCompression")?;
    let clr_used = read_u32_le(dib, 32).unwrap_or(0) as usize;
    if planes != 1 {
        return Err(format!("unsupported DIB planes {planes}"));
    }
    if bpp != 24 && bpp != 32 {
        return Err(format!("unsupported DIB bit depth {bpp}"));
    }
    if compression != 0 && compression != 3 && compression != 6 {
        return Err(format!("unsupported DIB compression {compression}"));
    }

    let (r_mask, g_mask, b_mask, a_mask, extra_mask_bytes) = if compression == 3 || compression == 6 {
        if header_size >= 56 {
            let rm = read_u32_le(dib, 40).unwrap_or(0x00FF_0000);
            let gm = read_u32_le(dib, 44).unwrap_or(0x0000_FF00);
            let bm = read_u32_le(dib, 48).unwrap_or(0x0000_00FF);
            let am = read_u32_le(dib, 52).unwrap_or(0);
            (rm, gm, bm, am, 0usize)
        } else {
            let mask_cnt = if compression == 6 { 4usize } else { 3usize };
            let mbytes = mask_cnt * 4;
            if dib.len() < header_size + mbytes {
                return Err("truncated BI_BITFIELDS color masks".into());
            }
            let rm = read_u32_le(dib, header_size).unwrap_or(0x00FF_0000);
            let gm = read_u32_le(dib, header_size + 4).unwrap_or(0x0000_FF00);
            let bm = read_u32_le(dib, header_size + 8).unwrap_or(0x0000_00FF);
            let am = if mask_cnt == 4 {
                read_u32_le(dib, header_size + 12).unwrap_or(0)
            } else {
                0
            };
            (rm, gm, bm, am, mbytes)
        }
    } else {
        (
            0x00FF_0000u32,
            0x0000_FF00u32,
            0x0000_00FFu32,
            if bpp == 32 { 0xFF00_0000u32 } else { 0u32 },
            0usize,
        )
    };

    let palette_bytes = clr_used.saturating_mul(4);
    let pixel_offset = header_size
        .saturating_add(extra_mask_bytes)
        .saturating_add(palette_bytes);
    let src_stride = ((width as usize) * (bpp as usize)).div_ceil(32) * 4;
    let needed = pixel_offset.saturating_add(src_stride.saturating_mul(height as usize));
    if dib.len() < needed {
        return Err(format!(
            "DIB pixel buffer truncated: need {needed} bytes, have {}",
            dib.len()
        ));
    }

    let w_us = width as usize;
    let h_us = height as usize;
    let dst_row_bytes = w_us.saturating_mul(4);
    let mut bgra = vec![0u8; dst_row_bytes.saturating_mul(h_us)];

    let is_standard_bgra =
        r_mask == 0x00FF_0000 && g_mask == 0x0000_FF00 && b_mask == 0x0000_00FF;
    let mut any_nonzero_alpha = false;

    for dst_y in 0..h_us {
        let src_y = if top_down { dst_y } else { h_us - 1 - dst_y };
        let src_row = &dib[pixel_offset + src_y * src_stride..pixel_offset + src_y * src_stride + src_stride];
        let dst_row = &mut bgra[dst_y * dst_row_bytes..(dst_y + 1) * dst_row_bytes];

        if bpp == 24 {
            for x in 0..w_us {
                let sp = x * 3;
                let dp = x * 4;
                dst_row[dp] = src_row[sp];
                dst_row[dp + 1] = src_row[sp + 1];
                dst_row[dp + 2] = src_row[sp + 2];
                dst_row[dp + 3] = 0xFF;
            }
            any_nonzero_alpha = true;
        } else if is_standard_bgra {
            for x in 0..w_us {
                let p = x * 4;
                let a = if a_mask == 0xFF00_0000 {
                    let av = src_row[p + 3];
                    if av != 0 {
                        any_nonzero_alpha = true;
                    }
                    av
                } else if a_mask == 0 {
                    any_nonzero_alpha = true;
                    0xFF
                } else {
                    let word = u32::from_le_bytes([src_row[p], src_row[p + 1], src_row[p + 2], src_row[p + 3]]);
                    let av = extract_masked_channel(word, a_mask);
                    if av != 0 {
                        any_nonzero_alpha = true;
                    }
                    av
                };
                dst_row[p] = src_row[p];
                dst_row[p + 1] = src_row[p + 1];
                dst_row[p + 2] = src_row[p + 2];
                dst_row[p + 3] = a;
            }
        } else {
            for x in 0..w_us {
                let p = x * 4;
                let word = u32::from_le_bytes([src_row[p], src_row[p + 1], src_row[p + 2], src_row[p + 3]]);
                let r = extract_masked_channel(word, r_mask);
                let g = extract_masked_channel(word, g_mask);
                let b = extract_masked_channel(word, b_mask);
                let a = if a_mask == 0 {
                    any_nonzero_alpha = true;
                    0xFF
                } else {
                    let av = extract_masked_channel(word, a_mask);
                    if av != 0 {
                        any_nonzero_alpha = true;
                    }
                    av
                };
                dst_row[p] = b;
                dst_row[p + 1] = g;
                dst_row[p + 2] = r;
                dst_row[p + 3] = a;
            }
        }
    }

    if bpp == 32 && !any_nonzero_alpha {
        for px in bgra.chunks_exact_mut(4) {
            px[3] = 0xFF;
        }
    }

    Ok((bgra, width, height))
}

/// Converts top-down RGBA (`[R, G, B, A]`) into `(CF_DIBV5_bytes, CF_DIB_bytes)` (bottom-up 32bpp BGRA)
/// for universal Windows app compatibility (`Ctrl+V` in Paint, WhatsApp, Chrome, Word, PowerPoint).
pub fn rgba_to_cf_dibv5_and_dib(
    rgba: &[u8],
    width: u32,
    height: u32,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return Err("invalid image dimensions for DIB".into());
    }
    let w_us = width as usize;
    let h_us = height as usize;
    let expected = w_us
        .checked_mul(h_us)
        .and_then(|v| v.checked_mul(4))
        .ok_or_else(|| "DIB pixel buffer overflow".to_string())?;
    if rgba.len() < expected {
        return Err("RGBA buffer shorter than width * height * 4".into());
    }

    let row_bytes = w_us * 4;
    let pixel_bytes_u32 = (row_bytes * h_us) as u32;

    // 1. CF_DIBV5 (BITMAPV5HEADER 124 bytes + BI_BITFIELDS + sRGB + bottom-up BGRA)
    let mut dibv5 = Vec::with_capacity(124 + row_bytes * h_us);
    dibv5.extend_from_slice(&124u32.to_le_bytes()); // bV5Size
    dibv5.extend_from_slice(&(width as i32).to_le_bytes()); // bV5Width
    dibv5.extend_from_slice(&(height as i32).to_le_bytes()); // bV5Height (>0 = bottom-up)
    dibv5.extend_from_slice(&1u16.to_le_bytes()); // bV5Planes
    dibv5.extend_from_slice(&32u16.to_le_bytes()); // bV5BitCount
    dibv5.extend_from_slice(&3u32.to_le_bytes()); // bV5Compression = BI_BITFIELDS
    dibv5.extend_from_slice(&pixel_bytes_u32.to_le_bytes()); // bV5SizeImage
    dibv5.extend_from_slice(&2835i32.to_le_bytes()); // bV5XPelsPerMeter (~72 DPI)
    dibv5.extend_from_slice(&2835i32.to_le_bytes()); // bV5YPelsPerMeter
    dibv5.extend_from_slice(&0u32.to_le_bytes()); // bV5ClrUsed
    dibv5.extend_from_slice(&0u32.to_le_bytes()); // bV5ClrImportant
    dibv5.extend_from_slice(&0x00FF_0000u32.to_le_bytes()); // bV5RedMask
    dibv5.extend_from_slice(&0x0000_FF00u32.to_le_bytes()); // bV5GreenMask
    dibv5.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // bV5BlueMask
    dibv5.extend_from_slice(&0xFF00_0000u32.to_le_bytes()); // bV5AlphaMask
    dibv5.extend_from_slice(&0x7352_4742u32.to_le_bytes()); // bV5CSType = 'sRGB'
    dibv5.extend_from_slice(&[0u8; 36]); // bV5Endpoints
    dibv5.extend_from_slice(&0u32.to_le_bytes()); // bV5GammaRed
    dibv5.extend_from_slice(&0u32.to_le_bytes()); // bV5GammaGreen
    dibv5.extend_from_slice(&0u32.to_le_bytes()); // bV5GammaBlue
    dibv5.extend_from_slice(&4u32.to_le_bytes()); // bV5Intent = LCS_GM_IMAGES
    dibv5.extend_from_slice(&0u32.to_le_bytes()); // bV5ProfileData
    dibv5.extend_from_slice(&0u32.to_le_bytes()); // bV5ProfileSize
    dibv5.extend_from_slice(&0u32.to_le_bytes()); // bV5Reserved
    debug_assert_eq!(dibv5.len(), 124);

    // 2. CF_DIB (BITMAPINFOHEADER 40 bytes + BI_RGB + bottom-up 32bpp BGRA)
    let mut dib = Vec::with_capacity(40 + row_bytes * h_us);
    dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
    dib.extend_from_slice(&(width as i32).to_le_bytes()); // biWidth
    dib.extend_from_slice(&(height as i32).to_le_bytes()); // biHeight (>0 = bottom-up)
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    dib.extend_from_slice(&pixel_bytes_u32.to_le_bytes()); // biSizeImage
    dib.extend_from_slice(&2835i32.to_le_bytes());
    dib.extend_from_slice(&2835i32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    debug_assert_eq!(dib.len(), 40);

    for src_y in (0..h_us).rev() {
        let row = &rgba[src_y * row_bytes..(src_y + 1) * row_bytes];
        for px in row.chunks_exact(4) {
            let bgra_px = [px[2], px[1], px[0], px[3]];
            dibv5.extend_from_slice(&bgra_px);
            dib.extend_from_slice(&bgra_px);
        }
    }

    Ok((dibv5, dib))
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    !crc
}

fn push_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(tag);
    out.extend_from_slice(body);
    let crc = crc32_ieee(&out[crc_start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Deterministic 100% pure-Rust PNG encoder using DEFLATE stored blocks (used as offline fallback & test reference).
pub fn encode_bgra_to_png_stored(
    bgra: &[u8],
    width: u32,
    height: u32,
) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("PNG width and height must be non-zero".into());
    }
    let w_us = width as usize;
    let h_us = height as usize;
    let expected = w_us
        .checked_mul(h_us)
        .and_then(|v| v.checked_mul(4))
        .ok_or_else(|| "PNG pixel size overflow".to_string())?;
    if bgra.len() < expected {
        return Err("BGRA buffer too small for PNG dimensions".into());
    }

    let scanline_len = 1 + w_us * 4;
    let mut raw_scanlines = Vec::with_capacity(scanline_len * h_us);
    for y in 0..h_us {
        raw_scanlines.push(0u8); // PNG filter type 0 (None)
        let row = &bgra[y * w_us * 4..(y + 1) * w_us * 4];
        for px in row.chunks_exact(4) {
            raw_scanlines.push(px[2]); // R
            raw_scanlines.push(px[1]); // G
            raw_scanlines.push(px[0]); // B
            raw_scanlines.push(px[3]); // A
        }
    }
    let zlib_idat = zlib_wrap_stored(&raw_scanlines);

    let mut png = Vec::with_capacity(64 + zlib_idat.len());
    png.extend_from_slice(&PNG_SIG);

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // color type RGBA
    ihdr[10] = 0; // compression
    ihdr[11] = 0; // filter
    ihdr[12] = 0; // interlace
    push_png_chunk(&mut png, b"IHDR", &ihdr);
    push_png_chunk(&mut png, b"IDAT", &zlib_idat);
    push_png_chunk(&mut png, b"IEND", &[]);
    Ok(png)
}

#[cfg(windows)]
mod win_native {
    use super::*;

    #[repr(C)]
    struct WndClassW {
        style: u32,
        lpfn_wnd_proc: Option<unsafe extern "system" fn(isize, u32, usize, isize) -> isize>,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: isize,
        h_icon: isize,
        h_cursor: isize,
        hbr_background: isize,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
    }

    #[repr(C)]
    struct MsgW {
        hwnd: isize,
        message: u32,
        w_param: usize,
        l_param: isize,
        time: u32,
        pt_x: i32,
        pt_y: i32,
    }

    #[repr(C)]
    struct GdiplusStartupInput {
        gdiplus_version: u32,
        debug_event_callback: *const c_void,
        suppress_background_thread: i32,
        suppress_external_codecs: i32,
    }

    #[repr(C)]
    struct IStreamVtbl {
        query_interface:
            unsafe extern "system" fn(*mut IStreamRaw, *const c_void, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut IStreamRaw) -> u32,
        release: unsafe extern "system" fn(*mut IStreamRaw) -> u32,
        read: unsafe extern "system" fn(*mut IStreamRaw, *mut u8, u32, *mut u32) -> i32,
        write: unsafe extern "system" fn(*mut IStreamRaw, *const u8, u32, *mut u32) -> i32,
        seek: unsafe extern "system" fn(*mut IStreamRaw, i64, u32, *mut u64) -> i32,
    }

    #[repr(C)]
    struct IStreamRaw {
        vtbl: *const IStreamVtbl,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
        fn LoadLibraryA(lp_lib_file_name: *const u8) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const i8) -> *mut c_void;
    }

    type GlobalAllocFn = unsafe extern "system" fn(u32, usize) -> *mut c_void;
    type GlobalLockFn = unsafe extern "system" fn(*mut c_void) -> *mut c_void;
    type GlobalUnlockFn = unsafe extern "system" fn(*mut c_void) -> i32;
    type GlobalFreeFn = unsafe extern "system" fn(*mut c_void) -> *mut c_void;
    type GlobalSizeFn = unsafe extern "system" fn(*mut c_void) -> usize;

    type OpenClipboardFn = unsafe extern "system" fn(isize) -> i32;
    type CloseClipboardFn = unsafe extern "system" fn() -> i32;
    type EmptyClipboardFn = unsafe extern "system" fn() -> i32;
    type GetClipboardDataFn = unsafe extern "system" fn(u32) -> *mut c_void;
    type SetClipboardDataFn = unsafe extern "system" fn(u32, *mut c_void) -> *mut c_void;
    type IsClipboardFormatAvailableFn = unsafe extern "system" fn(u32) -> i32;
    type RegisterClipboardFormatWFn = unsafe extern "system" fn(*const u16) -> u32;
    type GetClipboardSequenceNumberFn = unsafe extern "system" fn() -> u32;
    type AddClipboardFormatListenerFn = unsafe extern "system" fn(isize) -> i32;
    type RemoveClipboardFormatListenerFn = unsafe extern "system" fn(isize) -> i32;
    type RegisterClassWFn = unsafe extern "system" fn(*const WndClassW) -> u16;
    type CreateWindowExWFn = unsafe extern "system" fn(
        u32,
        *const u16,
        *const u16,
        u32,
        i32,
        i32,
        i32,
        i32,
        isize,
        isize,
        isize,
        *mut c_void,
    ) -> isize;
    type DestroyWindowFn = unsafe extern "system" fn(isize) -> i32;
    type DefWindowProcWFn = unsafe extern "system" fn(isize, u32, usize, isize) -> isize;
    type GetMessageWFn = unsafe extern "system" fn(*mut MsgW, isize, u32, u32) -> i32;
    type TranslateMessageFn = unsafe extern "system" fn(*const MsgW) -> i32;
    type DispatchMessageWFn = unsafe extern "system" fn(*const MsgW) -> isize;
    type PostMessageWFn = unsafe extern "system" fn(isize, u32, usize, isize) -> i32;
    type PostQuitMessageFn = unsafe extern "system" fn(i32);
    type SetTimerFn = unsafe extern "system" fn(isize, usize, u32, *const c_void) -> usize;
    type KillTimerFn = unsafe extern "system" fn(isize, usize) -> i32;
    type SetWindowLongPtrWFn = unsafe extern "system" fn(isize, i32, isize) -> isize;
    type GetWindowLongPtrWFn = unsafe extern "system" fn(isize, i32) -> isize;
    type CreateStreamOnHGlobalFn =
        unsafe extern "system" fn(*mut c_void, i32, *mut *mut IStreamRaw) -> i32;

    struct WinApiTable {
        global_alloc: GlobalAllocFn,
        global_lock: GlobalLockFn,
        global_unlock: GlobalUnlockFn,
        global_free: GlobalFreeFn,
        global_size: GlobalSizeFn,
        open_clipboard: OpenClipboardFn,
        close_clipboard: CloseClipboardFn,
        empty_clipboard: EmptyClipboardFn,
        get_clipboard_data: GetClipboardDataFn,
        set_clipboard_data: SetClipboardDataFn,
        is_clipboard_format_available: IsClipboardFormatAvailableFn,
        register_clipboard_format_w: RegisterClipboardFormatWFn,
        get_clipboard_sequence_number: GetClipboardSequenceNumberFn,
        add_clipboard_format_listener: AddClipboardFormatListenerFn,
        remove_clipboard_format_listener: RemoveClipboardFormatListenerFn,
        register_class_w: RegisterClassWFn,
        create_window_ex_w: CreateWindowExWFn,
        destroy_window: DestroyWindowFn,
        def_window_proc_w: DefWindowProcWFn,
        get_message_w: GetMessageWFn,
        translate_message: TranslateMessageFn,
        dispatch_message_w: DispatchMessageWFn,
        post_message_w: PostMessageWFn,
        post_quit_message: PostQuitMessageFn,
        set_timer: SetTimerFn,
        kill_timer: KillTimerFn,
        set_window_long_ptr_w: SetWindowLongPtrWFn,
        get_window_long_ptr_w: GetWindowLongPtrWFn,
        create_stream_on_hglobal: CreateStreamOnHGlobalFn,
    }

    unsafe fn resolve_sym<T: Copy>(h_mod: *mut c_void, name: &[u8]) -> Option<T> {
        let p = GetProcAddress(h_mod, name.as_ptr() as *const i8);
        if p.is_null() {
            None
        } else {
            Some(std::mem::transmute_copy::<*mut c_void, T>(&p))
        }
    }

    fn win_api() -> Option<&'static WinApiTable> {
        static TABLE: OnceLock<Option<WinApiTable>> = OnceLock::new();
        TABLE
            .get_or_init(|| {
                // SAFETY: Loading fixed Windows system DLLs and resolving Win32 clipboard/COM procs once.
                unsafe {
                    let hk = LoadLibraryA(b"kernel32.dll\0".as_ptr());
                    let hu = LoadLibraryA(b"user32.dll\0".as_ptr());
                    let ho = LoadLibraryA(b"ole32.dll\0".as_ptr());
                    if hk.is_null() || hu.is_null() || ho.is_null() {
                        return None;
                    }
                    Some(WinApiTable {
                        global_alloc: resolve_sym(hk, b"GlobalAlloc\0")?,
                        global_lock: resolve_sym(hk, b"GlobalLock\0")?,
                        global_unlock: resolve_sym(hk, b"GlobalUnlock\0")?,
                        global_free: resolve_sym(hk, b"GlobalFree\0")?,
                        global_size: resolve_sym(hk, b"GlobalSize\0")?,
                        open_clipboard: resolve_sym(hu, b"OpenClipboard\0")?,
                        close_clipboard: resolve_sym(hu, b"CloseClipboard\0")?,
                        empty_clipboard: resolve_sym(hu, b"EmptyClipboard\0")?,
                        get_clipboard_data: resolve_sym(hu, b"GetClipboardData\0")?,
                        set_clipboard_data: resolve_sym(hu, b"SetClipboardData\0")?,
                        is_clipboard_format_available: resolve_sym(
                            hu,
                            b"IsClipboardFormatAvailable\0",
                        )?,
                        register_clipboard_format_w: resolve_sym(
                            hu,
                            b"RegisterClipboardFormatW\0",
                        )?,
                        get_clipboard_sequence_number: resolve_sym(
                            hu,
                            b"GetClipboardSequenceNumber\0",
                        )?,
                        add_clipboard_format_listener: resolve_sym(
                            hu,
                            b"AddClipboardFormatListener\0",
                        )?,
                        remove_clipboard_format_listener: resolve_sym(
                            hu,
                            b"RemoveClipboardFormatListener\0",
                        )?,
                        register_class_w: resolve_sym(hu, b"RegisterClassW\0")?,
                        create_window_ex_w: resolve_sym(hu, b"CreateWindowExW\0")?,
                        destroy_window: resolve_sym(hu, b"DestroyWindow\0")?,
                        def_window_proc_w: resolve_sym(hu, b"DefWindowProcW\0")?,
                        get_message_w: resolve_sym(hu, b"GetMessageW\0")?,
                        translate_message: resolve_sym(hu, b"TranslateMessage\0")?,
                        dispatch_message_w: resolve_sym(hu, b"DispatchMessageW\0")?,
                        post_message_w: resolve_sym(hu, b"PostMessageW\0")?,
                        post_quit_message: resolve_sym(hu, b"PostQuitMessage\0")?,
                        set_timer: resolve_sym(hu, b"SetTimer\0")?,
                        kill_timer: resolve_sym(hu, b"KillTimer\0")?,
                        set_window_long_ptr_w: resolve_sym(hu, b"SetWindowLongPtrW\0")?,
                        get_window_long_ptr_w: resolve_sym(hu, b"GetWindowLongPtrW\0")?,
                        create_stream_on_hglobal: resolve_sym(ho, b"CreateStreamOnHGlobal\0")?,
                    })
                }
            })
            .as_ref()
    }

    #[cfg(test)]
    pub(crate) fn free_hglobal_raw(h: *mut c_void) -> bool {
        let Some(api) = win_api() else {
            return false;
        };
        // SAFETY: Caller passes an unowned `HGLOBAL` allocated via `GlobalAlloc`.
        unsafe { (api.global_free)(h).is_null() }
    }

    fn to_wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct ClipboardOpenGuard;

    impl Drop for ClipboardOpenGuard {
        fn drop(&mut self) {
            if let Some(api) = win_api() {
                // SAFETY: `ClipboardOpenGuard` is constructed only immediately after a successful `OpenClipboard`.
                unsafe {
                    let _ = (api.close_clipboard)();
                }
            }
        }
    }

    struct GlobalLockGuard {
        hmem: *mut c_void,
        ptr: *const c_void,
    }

    impl GlobalLockGuard {
        fn lock(hmem: *mut c_void) -> Option<Self> {
            if hmem.is_null() {
                return None;
            }
            let api = win_api()?;
            // SAFETY: `hmem` is non-null from clipboard or `GlobalAlloc`.
            let ptr = unsafe { (api.global_lock)(hmem) } as *const c_void;
            if ptr.is_null() {
                None
            } else {
                Some(Self { hmem, ptr })
            }
        }

        fn as_bytes(&self) -> &[u8] {
            let Some(api) = win_api() else {
                return &[];
            };
            // SAFETY: `self.hmem` is locked by `GlobalLock`; `GlobalSize` returns allocated byte capacity.
            let sz = unsafe { (api.global_size)(self.hmem) };
            if sz == 0 {
                return &[];
            }
            // SAFETY: `self.ptr` points to `sz` locked readable bytes for the guard's lifetime.
            unsafe { std::slice::from_raw_parts(self.ptr as *const u8, sz) }
        }
    }

    impl Drop for GlobalLockGuard {
        fn drop(&mut self) {
            if let Some(api) = win_api() {
                // SAFETY: `self.hmem` was locked successfully in `GlobalLockGuard::lock`.
                unsafe {
                    let _ = (api.global_unlock)(self.hmem);
                }
            }
        }
    }

    pub(crate) struct GlobalMemOwner {
        hmem: *mut c_void,
    }

    impl GlobalMemOwner {
        pub(crate) fn alloc_and_copy(bytes: &[u8]) -> Result<Self, String> {
            let api = win_api().ok_or_else(|| "Win32 clipboard API unavailable".to_string())?;
            // SAFETY: `GlobalAlloc(GMEM_MOVEABLE, len)` returns either null or an owned moveable handle.
            let hmem = unsafe { (api.global_alloc)(GMEM_MOVEABLE, bytes.len().max(1)) };
            if hmem.is_null() {
                return Err("GlobalAlloc failed".into());
            }
            let owner = Self { hmem };
            // SAFETY: `owner.hmem` is a valid non-null `GlobalAlloc` handle sized >= `bytes.len()`.
            let dst = unsafe { (api.global_lock)(owner.hmem) } as *mut u8;
            if dst.is_null() {
                return Err("GlobalLock failed".into());
            }
            if !bytes.is_empty() {
                // SAFETY: `dst` has writable capacity `bytes.len()` and does not overlap `bytes`.
                unsafe {
                    ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
                }
            }
            // SAFETY: Matches `GlobalLock` above.
            unsafe {
                let _ = (api.global_unlock)(owner.hmem);
            }
            Ok(owner)
        }

        pub(crate) fn into_system_owned(mut self) -> *mut c_void {
            let h = self.hmem;
            self.hmem = ptr::null_mut();
            h
        }
    }

    impl Drop for GlobalMemOwner {
        fn drop(&mut self) {
            if !self.hmem.is_null() {
                if let Some(api) = win_api() {
                    // SAFETY: Ownership was not transferred via `SetClipboardData`; free unused `HGLOBAL`.
                    unsafe {
                        let _ = (api.global_free)(self.hmem);
                    }
                }
            }
        }
    }

    type GdiplusStartupFn =
        unsafe extern "system" fn(*mut usize, *const GdiplusStartupInput, *mut c_void) -> i32;
    type GdipCreateBitmapFromScan0Fn = unsafe extern "system" fn(
        i32,
        i32,
        i32,
        i32,
        *mut u8,
        *mut *mut c_void,
    ) -> i32;
    type GdipSaveImageToStreamFn = unsafe extern "system" fn(
        *mut c_void,
        *mut IStreamRaw,
        *const WinGuid,
        *const c_void,
    ) -> i32;
    type GdipDisposeImageFn = unsafe extern "system" fn(*mut c_void) -> i32;

    struct GdiplusEncodeApi {
        _h_gdiplus: usize,
        startup: Option<GdiplusStartupFn>,
        create_bitmap_from_scan0: GdipCreateBitmapFromScan0Fn,
        save_image_to_stream: GdipSaveImageToStreamFn,
        dispose_image: GdipDisposeImageFn,
    }

    struct GdipBitmapGuard {
        bitmap: *mut c_void,
        dispose: GdipDisposeImageFn,
    }

    impl Drop for GdipBitmapGuard {
        fn drop(&mut self) {
            if !self.bitmap.is_null() {
                // SAFETY: `self.bitmap` was returned by `GdipCreateBitmapFromScan0` and `scan0` is still alive.
                unsafe {
                    let _ = (self.dispose)(self.bitmap);
                }
            }
        }
    }

    struct ComStreamGuard {
        stream: *mut IStreamRaw,
    }

    impl Drop for ComStreamGuard {
        fn drop(&mut self) {
            if !self.stream.is_null() {
                // SAFETY: `self.stream` is a valid COM `IStream*` returned by `CreateStreamOnHGlobal`.
                unsafe {
                    let vtbl = (*self.stream).vtbl;
                    if !vtbl.is_null() {
                        let _ = ((*vtbl).release)(self.stream);
                    }
                }
            }
        }
    }

    fn ensure_ocr_gdiplus_primed() {
        static PRIMED: OnceLock<()> = OnceLock::new();
        PRIMED.get_or_init(|| {
            // Pass 8 bytes so `ocr_engine` primes its process-wide `OnceLock` `GDIPLUS_TOKEN`
            // cleanly with zero edits to `ocr_engine.rs`.
            let _ = crate::ocr_engine::decode_image_bytes_to_rgba(&[0u8; 8]);
        });
    }

    fn get_gdiplus_encode_api() -> Option<&'static GdiplusEncodeApi> {
        static API: OnceLock<Option<GdiplusEncodeApi>> = OnceLock::new();
        API.get_or_init(|| {
            ensure_ocr_gdiplus_primed();
            // SAFETY: Loading `gdiplus.dll` and resolving fixed flat C API symbols.
            unsafe {
                let h = LoadLibraryA(b"gdiplus.dll\0".as_ptr());
                if h.is_null() {
                    return None;
                }
                let p_start = GetProcAddress(h, b"GdiplusStartup\0".as_ptr() as *const i8);
                let p_scan0 = GetProcAddress(h, b"GdipCreateBitmapFromScan0\0".as_ptr() as *const i8);
                let p_save = GetProcAddress(h, b"GdipSaveImageToStream\0".as_ptr() as *const i8);
                let p_disp = GetProcAddress(h, b"GdipDisposeImage\0".as_ptr() as *const i8);
                if p_scan0.is_null() || p_save.is_null() || p_disp.is_null() {
                    return None;
                }
                let startup = if p_start.is_null() {
                    None
                } else {
                    Some(std::mem::transmute::<*mut c_void, GdiplusStartupFn>(p_start))
                };
                Some(GdiplusEncodeApi {
                    _h_gdiplus: h as usize,
                    startup,
                    create_bitmap_from_scan0: std::mem::transmute::<
                        *mut c_void,
                        GdipCreateBitmapFromScan0Fn,
                    >(p_scan0),
                    save_image_to_stream: std::mem::transmute::<
                        *mut c_void,
                        GdipSaveImageToStreamFn,
                    >(p_save),
                    dispose_image: std::mem::transmute::<*mut c_void, GdipDisposeImageFn>(p_disp),
                })
            }
        })
        .as_ref()
    }

    fn ensure_gdiplus_fallback_token(startup: Option<GdiplusStartupFn>) {
        static FALLBACK_TOKEN: OnceLock<usize> = OnceLock::new();
        let _ = FALLBACK_TOKEN.get_or_init(|| {
            let Some(f) = startup else { return 0 };
            let mut token = 0usize;
            let input = GdiplusStartupInput {
                gdiplus_version: 1,
                debug_event_callback: ptr::null(),
                suppress_background_thread: 0,
                suppress_external_codecs: 0,
            };
            // SAFETY: Calling `GdiplusStartup` once as fallback if no token existed in process.
            let st = unsafe { f(&mut token, &input, ptr::null_mut()) };
            if st == 0 {
                token
            } else {
                0
            }
        });
    }

    /// Encodes top-down straight BGRA (`[B, G, R, A]`) pixels to PNG using GDI+
    /// `PixelFormat32bppARGB` (`0x0026200A`) and exact `IStream::Seek(0, STREAM_SEEK_END)` sizing
    /// (Pengetatan #1: never `PARGB` and never `GlobalSize`).
    pub fn encode_bgra_to_png_gdiplus(
        bgra: &[u8],
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, String> {
        if width == 0 || height == 0 || width > 16384 || height > 16384 {
            return Err("invalid image dimensions for GDI+ PNG encoder".into());
        }
        let w_us = width as usize;
        let h_us = height as usize;
        let row_bytes = w_us.checked_mul(4).ok_or("stride overflow")?;
        let needed = row_bytes.checked_mul(h_us).ok_or("pixel size overflow")?;
        if bgra.len() < needed {
            return Err("BGRA buffer shorter than width * height * 4".into());
        }
        let api = get_gdiplus_encode_api().ok_or("gdiplus PNG encoder unavailable")?;
        let mut bitmap: *mut c_void = ptr::null_mut();

        // SAFETY: `bgra` has at least `height * row_bytes` bytes and remains borrowed alive across
        // `GdipSaveImageToStream` until `_bmp_guard` disposes `bitmap`.
        let mut st = unsafe {
            (api.create_bitmap_from_scan0)(
                width as i32,
                height as i32,
                row_bytes as i32,
                PIXEL_FORMAT_32BPP_ARGB,
                bgra.as_ptr() as *mut u8,
                &mut bitmap,
            )
        };
        if st == 18 {
            ensure_gdiplus_fallback_token(api.startup);
            // SAFETY: Retrying after ensuring `GdiplusStartup` token exists in this process.
            st = unsafe {
                (api.create_bitmap_from_scan0)(
                    width as i32,
                    height as i32,
                    row_bytes as i32,
                    PIXEL_FORMAT_32BPP_ARGB,
                    bgra.as_ptr() as *mut u8,
                    &mut bitmap,
                )
            };
        }
        if st != 0 || bitmap.is_null() {
            return Err(format!("GdipCreateBitmapFromScan0 failed status={st}"));
        }
        let _bmp_guard = GdipBitmapGuard {
            bitmap,
            dispose: api.dispose_image,
        };

        let wapi = win_api().ok_or("Win32 API unavailable")?;
        let mut stream: *mut IStreamRaw = ptr::null_mut();
        // SAFETY: Creating a COM `IStream` with `fDeleteOnRelease = 1`; released by `_stm_guard`.
        let hr = unsafe { (wapi.create_stream_on_hglobal)(ptr::null_mut(), 1, &mut stream) };
        if hr < 0 || stream.is_null() {
            return Err(format!("CreateStreamOnHGlobal failed hr=0x{hr:08x}"));
        }
        let _stm_guard = ComStreamGuard { stream };

        // SAFETY: `bitmap`, `stream`, and `CLSID_PNG_ENCODER` are valid non-null pointers.
        let st_save = unsafe {
            (api.save_image_to_stream)(bitmap, stream, &CLSID_PNG_ENCODER, ptr::null())
        };
        if st_save != 0 {
            return Err(format!("GdipSaveImageToStream PNG failed status={st_save}"));
        }

        let mut exact_len: u64 = 0;
        let mut pos_zero: u64 = 0;
        // SAFETY: `stream` and its `IStreamVtbl` are non-null and initialized by `CreateStreamOnHGlobal`.
        let hr_seek_end = unsafe {
            let vtbl = (*stream).vtbl;
            if vtbl.is_null() {
                return Err("IStream vtbl null".into());
            }
            ((*vtbl).seek)(stream, 0, STREAM_SEEK_END, &mut exact_len)
        };
        if hr_seek_end < 0 || exact_len < 8 || exact_len > (MAX_PASTEBOARD_IMAGE_BYTES as u64) {
            return Err(format!(
                "IStream::Seek(END) invalid hr=0x{hr_seek_end:08x} len={exact_len}"
            ));
        }

        // SAFETY: Rewinding stream cursor to offset 0 before reading exact PNG payload.
        let hr_seek_start = unsafe {
            let vtbl = (*stream).vtbl;
            ((*vtbl).seek)(stream, 0, STREAM_SEEK_SET, &mut pos_zero)
        };
        if hr_seek_start < 0 {
            return Err(format!("IStream::Seek(SET) failed hr=0x{hr_seek_start:08x}"));
        }

        let total = exact_len as usize;
        let mut out = vec![0u8; total];
        let mut offset = 0usize;
        while offset < total {
            let want = (total - offset).min(u32::MAX as usize) as u32;
            let mut got: u32 = 0;
            // SAFETY: Writing into valid disjoint slice `&mut out[offset..total]` up to `want` bytes.
            let hr_read = unsafe {
                let vtbl = (*stream).vtbl;
                ((*vtbl).read)(stream, out[offset..].as_mut_ptr(), want, &mut got)
            };
            if hr_read < 0 || got == 0 {
                return Err(format!("IStream::Read failed hr=0x{hr_read:08x}"));
            }
            offset += got as usize;
        }
        if !out.starts_with(&PNG_SIG) {
            return Err("GDI+ output did not start with PNG signature".into());
        }
        Ok(out)
    }

    pub fn png_clipboard_format_id() -> u32 {
        static FMT_PNG: OnceLock<u32> = OnceLock::new();
        *FMT_PNG.get_or_init(|| {
            let Some(api) = win_api() else { return 0 };
            let wide = to_wide_nul("PNG");
            // SAFETY: `wide` is NUL-terminated UTF-16 `"PNG"`.
            unsafe { (api.register_clipboard_format_w)(wide.as_ptr()) }
        })
    }

    fn open_clipboard_with_retry(owner_hwnd: isize) -> Option<ClipboardOpenGuard> {
        let api = win_api()?;
        let backoffs_ms = [10u64, 15, 20, 25, 30];
        for (idx, delay) in backoffs_ms.iter().enumerate() {
            // SAFETY: `owner_hwnd` is either 0 or our valid `HWND_MESSAGE` handle.
            if unsafe { (api.open_clipboard)(owner_hwnd) } != 0 {
                return Some(ClipboardOpenGuard);
            }
            if idx + 1 < backoffs_ms.len() {
                std::thread::sleep(Duration::from_millis(*delay));
            }
        }
        None
    }

    pub fn current_clipboard_seq() -> u32 {
        let Some(api) = win_api() else { return 0 };
        // SAFETY: `GetClipboardSequenceNumber` takes no pointers and is thread-safe.
        unsafe { (api.get_clipboard_sequence_number)() }
    }

    pub fn read_win32_clipboard_payload_with_seq(
        owner_hwnd: isize,
    ) -> Result<(ClipboardPayload, u32), ClipboardReadError> {
        let api = win_api().ok_or(ClipboardReadError::LockTimeout)?;
        let _guard = open_clipboard_with_retry(owner_hwnd).ok_or(ClipboardReadError::LockTimeout)?;
        // SAFETY: Sequence number is queried atomically while clipboard lock is held.
        let seq = unsafe { (api.get_clipboard_sequence_number)() };

        let fmt_png = png_clipboard_format_id();
        // SAFETY: `IsClipboardFormatAvailable` inspects clipboard format table cleanly.
        if fmt_png != 0 && unsafe { (api.is_clipboard_format_available)(fmt_png) } != 0 {
            // SAFETY: Clipboard is open and `"PNG"` format is advertised.
            let h = unsafe { (api.get_clipboard_data)(fmt_png) };
            if let Some(lock) = GlobalLockGuard::lock(h) {
                let raw = lock.as_bytes();
                if let Some(end_sig) = trim_png_to_iend(raw) {
                    if end_sig.len() > CLIPBOARD_IMAGE_CAP_BYTES {
                        return Err(ClipboardReadError::OversizedImage(end_sig.len()));
                    }
                    return Ok((ClipboardPayload::ImagePng(end_sig.to_vec()), seq));
                }
                if raw.len() > CLIPBOARD_IMAGE_CAP_BYTES {
                    return Err(ClipboardReadError::OversizedImage(raw.len()));
                }
                if raw.starts_with(&PNG_SIG) {
                    return Ok((ClipboardPayload::ImagePng(raw.to_vec()), seq));
                }
            }
        }

        for fmt in [CF_DIBV5, CF_DIB] {
            // SAFETY: Checking availability of `CF_DIBV5` / `CF_DIB`.
            if unsafe { (api.is_clipboard_format_available)(fmt) } != 0 {
                // SAFETY: Reading clipboard handle for `fmt` under open clipboard guard.
                let h = unsafe { (api.get_clipboard_data)(fmt) };
                if let Some(lock) = GlobalLockGuard::lock(h) {
                    let raw = lock.as_bytes();
                    if raw.len() > CLIPBOARD_IMAGE_CAP_BYTES * 4 {
                        return Err(ClipboardReadError::OversizedImage(raw.len()));
                    }
                    match dib_bytes_to_bgra(raw) {
                        Ok((bgra, w, h_px)) => {
                            let png = encode_bgra_to_png(&bgra, w, h_px)
                                .map_err(ClipboardReadError::DecodeError)?;
                            if png.len() > CLIPBOARD_IMAGE_CAP_BYTES {
                                return Err(ClipboardReadError::OversizedImage(png.len()));
                            }
                            return Ok((ClipboardPayload::ImagePng(png), seq));
                        }
                        Err(e) => {
                            if fmt == CF_DIB {
                                return Err(ClipboardReadError::DecodeError(e));
                            }
                        }
                    }
                }
            }
        }

        // SAFETY: Checking `CF_UNICODETEXT` availability.
        if unsafe { (api.is_clipboard_format_available)(CF_UNICODETEXT) } != 0 {
            // SAFETY: Reading `CF_UNICODETEXT` handle under open clipboard guard.
            let h = unsafe { (api.get_clipboard_data)(CF_UNICODETEXT) };
            if let Some(lock) = GlobalLockGuard::lock(h) {
                let raw = lock.as_bytes();
                let u16_len = raw.len() / 2;
                let mut units = Vec::with_capacity(u16_len.min(CLIPBOARD_TEXT_CAP_BYTES));
                for ch in raw.chunks_exact(2) {
                    let u = u16::from_le_bytes([ch[0], ch[1]]);
                    if u == 0 {
                        break;
                    }
                    units.push(u);
                    if units.len() * 3 > CLIPBOARD_TEXT_CAP_BYTES * 2 {
                        break;
                    }
                }
                let text = String::from_utf16_lossy(&units);
                if text.len() > CLIPBOARD_TEXT_CAP_BYTES {
                    return Err(ClipboardReadError::OversizedText(text.len()));
                }
                if !text.is_empty() {
                    return Ok((ClipboardPayload::Text(text), seq));
                }
            }
        }

        Err(ClipboardReadError::Empty)
    }

    pub fn write_text_to_win32_clipboard(owner_hwnd: isize, text: &str) -> Result<u32, String> {
        if text.len() > CLIPBOARD_TEXT_CAP_BYTES {
            return Err(format!(
                "Clipboard text exceeds {} byte cap",
                CLIPBOARD_TEXT_CAP_BYTES
            ));
        }
        let api = win_api().ok_or_else(|| "Win32 clipboard API unavailable".to_string())?;
        let wide = encode_utf8_to_utf16le_nul(text);
        let byte_slice: &[u8] =
            // SAFETY: Reinterpreting `Vec<u16>` slice as initialized little-endian bytes of exact size `len * 2`.
            unsafe { std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2) };
        let mem = GlobalMemOwner::alloc_and_copy(byte_slice)?;

        let _guard = open_clipboard_with_retry(owner_hwnd)
            .ok_or_else(|| "OpenClipboard timed out".to_string())?;
        // SAFETY: Clipboard lock held cleanly by `_guard`.
        if unsafe { (api.empty_clipboard)() } == 0 {
            return Err("EmptyClipboard failed".into());
        }
        // SAFETY: Clipboard is open and empty; if `SetClipboardData` returns non-null, Windows owns `hmem`.
        let set_res = unsafe { (api.set_clipboard_data)(CF_UNICODETEXT, mem.hmem) };
        if set_res.is_null() {
            return Err("SetClipboardData(CF_UNICODETEXT) failed".into());
        }
        let _ = mem.into_system_owned();
        // SAFETY: Query updated sequence number while holding clipboard lock.
        Ok(unsafe { (api.get_clipboard_sequence_number)() })
    }

    pub fn write_image_to_win32_clipboard(
        owner_hwnd: isize,
        raw_image_bytes: &[u8],
        is_already_png: bool,
    ) -> Result<u32, String> {
        if raw_image_bytes.len() > CLIPBOARD_IMAGE_CAP_BYTES {
            return Err(format!(
                "Clipboard image exceeds {} byte cap",
                CLIPBOARD_IMAGE_CAP_BYTES
            ));
        }
        let api = win_api().ok_or_else(|| "Win32 clipboard API unavailable".to_string())?;
        let (rgba, w_us, h_us) = crate::ocr_engine::decode_image_bytes_to_rgba(raw_image_bytes)
            .ok_or_else(|| "Failed to decode iOS clipboard image via GDI+".to_string())?;
        let w = u32::try_from(w_us).map_err(|_| "image width overflow")?;
        let h = u32::try_from(h_us).map_err(|_| "image height overflow")?;

        let png_bytes = if is_already_png && raw_image_bytes.starts_with(&PNG_SIG) {
            raw_image_bytes.to_vec()
        } else {
            let mut bgra = Vec::with_capacity(rgba.len());
            for px in rgba.chunks_exact(4) {
                bgra.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
            }
            encode_bgra_to_png(&bgra, w, h)?
        };
        if png_bytes.len() > CLIPBOARD_IMAGE_CAP_BYTES {
            return Err("Encoded PNG clipboard image exceeds 20 MiB cap".into());
        }

        let (dibv5, dib) = rgba_to_cf_dibv5_and_dib(&rgba, w, h)?;
        let fmt_png = png_clipboard_format_id();
        let mem_png = if fmt_png != 0 {
            Some(GlobalMemOwner::alloc_and_copy(&png_bytes)?)
        } else {
            None
        };
        let mem_dibv5 = GlobalMemOwner::alloc_and_copy(&dibv5)?;
        let mem_dib = GlobalMemOwner::alloc_and_copy(&dib)?;

        let _guard = open_clipboard_with_retry(owner_hwnd)
            .ok_or_else(|| "OpenClipboard timed out".to_string())?;
        // SAFETY: Clipboard lock held cleanly by `_guard`.
        if unsafe { (api.empty_clipboard)() } == 0 {
            return Err("EmptyClipboard failed".into());
        }
        if let Some(m_png) = mem_png {
            // SAFETY: Clipboard is open and empty; ownership moves to OS only when return is non-null.
            if !unsafe { (api.set_clipboard_data)(fmt_png, m_png.hmem) }.is_null() {
                let _ = m_png.into_system_owned();
            }
        }
        // SAFETY: `mem_dibv5` handle transferred to Windows only on non-null return.
        if !unsafe { (api.set_clipboard_data)(CF_DIBV5, mem_dibv5.hmem) }.is_null() {
            let _ = mem_dibv5.into_system_owned();
        }
        // SAFETY: `mem_dib` handle transferred to Windows only on non-null return.
        if unsafe { (api.set_clipboard_data)(CF_DIB, mem_dib.hmem) }.is_null() {
            return Err("SetClipboardData(CF_DIB) failed".into());
        }
        let _ = mem_dib.into_system_owned();
        // SAFETY: Query updated sequence number before `_guard` calls `CloseClipboard`.
        Ok(unsafe { (api.get_clipboard_sequence_number)() })
    }

    struct ListenerWindowState {
        seq_tx: mpsc::SyncSender<u32>,
    }

    unsafe extern "system" fn clipboard_listener_wndproc(
        hwnd: isize,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize {
        let Some(api) = win_api() else {
            return 0;
        };
        match msg {
            WM_CLIPBOARDUPDATE => {
                let _ = (api.set_timer)(hwnd, DEBOUNCE_TIMER_ID, DEBOUNCE_MS, ptr::null());
                0
            }
            WM_TIMER if wparam == DEBOUNCE_TIMER_ID => {
                let _ = (api.kill_timer)(hwnd, DEBOUNCE_TIMER_ID);
                let user_ptr = (api.get_window_long_ptr_w)(hwnd, -21 /* GWLP_USERDATA */);
                if user_ptr != 0 {
                    // SAFETY: `GWLP_USERDATA` points to `Box<ListenerWindowState>` alive until `WM_DESTROY`.
                    let st = &*(user_ptr as *const ListenerWindowState);
                    let seq = (api.get_clipboard_sequence_number)();
                    let _ = st.seq_tx.try_send(seq);
                }
                0
            }
            WM_CLOSE => {
                let _ = (api.kill_timer)(hwnd, DEBOUNCE_TIMER_ID);
                let _ = (api.remove_clipboard_format_listener)(hwnd);
                let _ = (api.destroy_window)(hwnd);
                0
            }
            WM_DESTROY => {
                let user_ptr = (api.set_window_long_ptr_w)(hwnd, -21 /* GWLP_USERDATA */, 0);
                if user_ptr != 0 {
                    // SAFETY: Reclaiming the single `Box<ListenerWindowState>` owned by this window.
                    let _ = Box::from_raw(user_ptr as *mut ListenerWindowState);
                }
                (api.post_quit_message)(0);
                0
            }
            _ => (api.def_window_proc_w)(hwnd, msg, wparam, lparam),
        }
    }

    pub struct ClipboardListenerHandle {
        hwnd: Arc<AtomicIsize>,
        stopped: Arc<AtomicBool>,
        last_seen_seq: Arc<AtomicU32>,
        msg_thread: Option<std::thread::JoinHandle<()>>,
        worker_thread: Option<std::thread::JoinHandle<()>>,
    }

    impl ClipboardListenerHandle {
        pub fn start<F>(on_debounced_update: F) -> Result<Self, String>
        where
            F: Fn(u32) + Send + 'static,
        {
            let api = win_api().ok_or_else(|| "Win32 clipboard API unavailable".to_string())?;
            let (seq_tx, seq_rx) = mpsc::sync_channel::<u32>(16);
            let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<isize, String>>(1);
            let hwnd_cell = Arc::new(AtomicIsize::new(0));
            let hwnd_c = Arc::clone(&hwnd_cell);
            let stopped = Arc::new(AtomicBool::new(false));
            let stopped_w = Arc::clone(&stopped);
            let last_seen_seq = Arc::new(AtomicU32::new(current_clipboard_seq()));
            let last_seq_w = Arc::clone(&last_seen_seq);

            let msg_thread = std::thread::Builder::new()
                .name("win-clipboard-listener".into())
                .spawn(move || {
                    let cls_w = to_wide_nul("iPhoneLinkUniversalClipboardListener");
                    let title_w = to_wide_nul("iPhoneLinkClipboardMessageWindow");
                    // SAFETY: Registering `HWND_MESSAGE` class and running `GetMessageW` pump on dedicated thread.
                    unsafe {
                        let h_inst = GetModuleHandleW(ptr::null()) as isize;
                        let wc = WndClassW {
                            style: 0,
                            lpfn_wnd_proc: Some(clipboard_listener_wndproc),
                            cb_cls_extra: 0,
                            cb_wnd_extra: 0,
                            h_instance: h_inst,
                            h_icon: 0,
                            h_cursor: 0,
                            hbr_background: 0,
                            lpsz_menu_name: ptr::null(),
                            lpsz_class_name: cls_w.as_ptr(),
                        };
                        let _ = (api.register_class_w)(&wc);
                        let hwnd = (api.create_window_ex_w)(
                            0,
                            cls_w.as_ptr(),
                            title_w.as_ptr(),
                            0,
                            0,
                            0,
                            0,
                            0,
                            HWND_MESSAGE,
                            0,
                            h_inst,
                            ptr::null_mut(),
                        );
                        if hwnd == 0 {
                            let _ = ready_tx.send(Err("CreateWindowExW HWND_MESSAGE failed".into()));
                            return;
                        }
                        let st_box = Box::new(ListenerWindowState { seq_tx });
                        let _ = (api.set_window_long_ptr_w)(
                            hwnd,
                            -21,
                            Box::into_raw(st_box) as isize,
                        );
                        if (api.add_clipboard_format_listener)(hwnd) == 0 {
                            let _ = (api.destroy_window)(hwnd);
                            let _ = ready_tx
                                .send(Err("AddClipboardFormatListener failed".into()));
                            return;
                        }
                        hwnd_c.store(hwnd, Ordering::SeqCst);
                        let _ = ready_tx.send(Ok(hwnd));

                        let mut msg = MsgW {
                            hwnd: 0,
                            message: 0,
                            w_param: 0,
                            l_param: 0,
                            time: 0,
                            pt_x: 0,
                            pt_y: 0,
                        };
                        while (api.get_message_w)(&mut msg, 0, 0, 0) > 0 {
                            let _ = (api.translate_message)(&msg);
                            let _ = (api.dispatch_message_w)(&msg);
                        }
                    }
                })
                .map_err(|e| format!("Failed spawning win-clipboard-listener: {e}"))?;

            match ready_rx.recv_timeout(Duration::from_secs(2)) {
                Ok(Ok(_hwnd)) => {}
                Ok(Err(e)) => {
                    let _ = msg_thread.join();
                    return Err(e);
                }
                Err(_) => {
                    return Err("Timed out initializing win-clipboard-listener HWND_MESSAGE".into());
                }
            }

            let worker_thread = std::thread::Builder::new()
                .name("win-clipboard-dispatch".into())
                .spawn(move || {
                    while !stopped_w.load(Ordering::Relaxed) {
                        match seq_rx.recv_timeout(Duration::from_millis(120)) {
                            Ok(seq) => {
                                let prev = last_seq_w.swap(seq, Ordering::SeqCst);
                                if seq != 0 && seq != prev {
                                    on_debounced_update(seq);
                                }
                            }
                            Err(mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                })
                .ok();

            Ok(Self {
                hwnd: hwnd_cell,
                stopped,
                last_seen_seq,
                msg_thread: Some(msg_thread),
                worker_thread,
            })
        }

        pub fn owner_hwnd(&self) -> isize {
            self.hwnd.load(Ordering::Acquire)
        }

        pub fn note_external_seq(&self, seq: u32) {
            if seq != 0 {
                self.last_seen_seq.store(seq, Ordering::SeqCst);
            }
        }

        pub fn stop(&mut self) {
            self.stopped.store(true, Ordering::SeqCst);
            let hwnd = self.hwnd.swap(0, Ordering::SeqCst);
            if hwnd != 0 {
                if let Some(api) = win_api() {
                    // SAFETY: Posting `WM_CLOSE` causes `msg_thread` to unregister listener, destroy window, and quit cleanly.
                    unsafe {
                        let _ = (api.post_message_w)(hwnd, WM_CLOSE, 0, 0);
                    }
                }
            }
            if let Some(h) = self.msg_thread.take() {
                let _ = h.join();
            }
            if let Some(h) = self.worker_thread.take() {
                let _ = h.join();
            }
        }
    }

    impl Drop for ClipboardListenerHandle {
        fn drop(&mut self) {
            self.stop();
        }
    }
}

#[cfg(not(windows))]
mod win_native {
    use super::*;

    pub fn encode_bgra_to_png_gdiplus(
        bgra: &[u8],
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, String> {
        encode_bgra_to_png_stored(bgra, width, height)
    }

    pub fn png_clipboard_format_id() -> u32 {
        0
    }

    pub fn current_clipboard_seq() -> u32 {
        0
    }

    pub fn read_win32_clipboard_payload_with_seq(
        _owner_hwnd: isize,
    ) -> Result<(ClipboardPayload, u32), ClipboardReadError> {
        Err(ClipboardReadError::Empty)
    }

    pub fn write_text_to_win32_clipboard(_owner_hwnd: isize, _text: &str) -> Result<u32, String> {
        Err("Win32 clipboard unsupported on non-Windows target".into())
    }

    pub fn write_image_to_win32_clipboard(
        _owner_hwnd: isize,
        _raw_image_bytes: &[u8],
        _is_already_png: bool,
    ) -> Result<u32, String> {
        Err("Win32 clipboard unsupported on non-Windows target".into())
    }

    pub struct ClipboardListenerHandle;

    impl ClipboardListenerHandle {
        pub fn start<F>(_on_debounced_update: F) -> Result<Self, String>
        where
            F: Fn(u32) + Send + 'static,
        {
            Err("Win32 clipboard listener unsupported on non-Windows target".into())
        }

        pub fn owner_hwnd(&self) -> isize {
            0
        }

        pub fn note_external_seq(&self, _seq: u32) {}

        pub fn stop(&mut self) {}
    }
}

pub use win_native::{
    current_clipboard_seq, encode_bgra_to_png_gdiplus, png_clipboard_format_id,
    read_win32_clipboard_payload_with_seq, write_image_to_win32_clipboard,
    write_text_to_win32_clipboard, ClipboardListenerHandle,
};

/// Trims any Win32 `GlobalSize` heap padding after the PNG `IEND` chunk.
pub fn trim_png_to_iend(bytes: &[u8]) -> Option<&[u8]> {
    if !bytes.starts_with(&PNG_SIG) {
        return None;
    }
    let mut off = 8usize;
    while off + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
            as usize;
        let tag = &bytes[off + 4..off + 8];
        let next = off.checked_add(12)?.checked_add(len)?;
        if next > bytes.len() {
            return None;
        }
        if tag == b"IEND" {
            return Some(&bytes[..next]);
        }
        off = next;
    }
    None
}

/// Encodes straight top-down BGRA pixels into PNG using GDI+ primary (DEFLATE) or pure-Rust stored fallback.
pub fn encode_bgra_to_png(bgra: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    match encode_bgra_to_png_gdiplus(bgra, width, height) {
        Ok(png) => Ok(png),
        Err(_) => encode_bgra_to_png_stored(bgra, width, height),
    }
}

pub fn validate_clipboard_payload_size(payload: &ClipboardPayload) -> Result<(), ClipboardReadError> {
    match payload {
        ClipboardPayload::Text(t) if t.len() > CLIPBOARD_TEXT_CAP_BYTES => {
            Err(ClipboardReadError::OversizedText(t.len()))
        }
        ClipboardPayload::ImagePng(b) if b.len() > CLIPBOARD_IMAGE_CAP_BYTES => {
            Err(ClipboardReadError::OversizedImage(b.len()))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tahap304_utf16_utf8_long_multiline_and_emoji_surrogate_roundtrip() {
        let mut src = String::new();
        for i in 0..320 {
            src.push_str(&format!(
                "Baris #{i}: Uji Clipboard Universal \u{1F680}\u{1F4F1}\u{2728} CRLF\r\n"
            ));
        }
        assert!(src.len() > 10 * 1024);
        let wide = encode_utf8_to_utf16le_nul(&src);
        assert_eq!(wide.last().copied(), Some(0));
        // Add trailing garbage after NUL to simulate uninitialized GlobalAlloc tail.
        let mut wide_with_tail = wide.clone();
        wide_with_tail.extend_from_slice(&[0x0041, 0x0042, 0x0043]);
        let decoded = decode_utf16le_nul_to_utf8(&wide_with_tail);
        assert_eq!(decoded, src);
    }

    #[test]
    fn test_tahap304_cf_dibv5_and_dib_to_png_24_32bit_topdown_bottomup() {
        // 1. 24-bit BI_RGB bottom-up (width 3 -> stride 12 with 3 bytes row padding!)
        let mut dib24 = vec![0u8; 40 + 12 * 2];
        dib24[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib24[4..8].copy_from_slice(&3i32.to_le_bytes());
        dib24[8..12].copy_from_slice(&2i32.to_le_bytes()); // bottom-up
        dib24[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib24[14..16].copy_from_slice(&24u16.to_le_bytes());
        // Bottom row (y=1): blue pixel at (0,1), green at (1,1), white at (2,1)
        dib24[40..49].copy_from_slice(&[255, 0, 0, 0, 255, 0, 255, 255, 255]);
        // Top row (y=0): red pixel at (0,0) [B=0,G=0,R=255]
        dib24[52..61].copy_from_slice(&[0, 0, 255, 10, 20, 30, 40, 50, 60]);
        let (bgra24, w24, h24) = dib_bytes_to_bgra(&dib24).unwrap();
        assert_eq!((w24, h24), (3, 2));
        assert_eq!(&bgra24[0..4], &[0, 0, 255, 255]); // top-left pixel red + opaque alpha
        assert_eq!(&bgra24[12..16], &[255, 0, 0, 255]); // bottom-left blue

        let png_stored = encode_bgra_to_png_stored(&bgra24, w24, h24).unwrap();
        assert!(png_stored.starts_with(&PNG_SIG));
        assert_eq!(
            &png_stored[png_stored.len() - 12..png_stored.len() - 4],
            &[0, 0, 0, 0, b'I', b'E', b'N', b'D']
        );

        let png_gdiplus = encode_bgra_to_png_gdiplus(&bgra24, w24, h24).unwrap();
        assert!(png_gdiplus.starts_with(&PNG_SIG));
        // Verify exact IStream length ended precisely at IEND + 4-byte CRC (no GlobalSize padding!)
        assert_eq!(trim_png_to_iend(&png_gdiplus), Some(png_gdiplus.as_slice()));

        // 2. 32-bit BI_RGB with all-zero alpha (classic GDI screenshot) -> must promote to 0xFF!
        let mut dib32_zero_alpha = vec![0u8; 40 + 8];
        dib32_zero_alpha[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib32_zero_alpha[4..8].copy_from_slice(&2i32.to_le_bytes());
        dib32_zero_alpha[8..12].copy_from_slice(&(-1i32).to_le_bytes()); // top-down
        dib32_zero_alpha[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib32_zero_alpha[14..16].copy_from_slice(&32u16.to_le_bytes());
        dib32_zero_alpha[40..48].copy_from_slice(&[11, 22, 33, 0, 44, 55, 66, 0]);
        let (bgra32, _, _) = dib_bytes_to_bgra(&dib32_zero_alpha).unwrap();
        assert_eq!(&bgra32[0..8], &[11, 22, 33, 255, 44, 55, 66, 255]);

        // 3. 32-bit BI_BITFIELDS BITMAPV5HEADER with real partial alpha preserved (not promoted!)
        let rgba_src = [
            200u8, 100, 50, 128, // top row
            10, 20, 30, 255,
            0, 0, 0, 0, // bottom row transparent pixel
            255, 255, 255, 200,
        ];
        let (dibv5, _dib) = rgba_to_cf_dibv5_and_dib(&rgba_src, 2, 2).unwrap();
        let (bgra_v5, w5, h5) = dib_bytes_to_bgra(&dibv5).unwrap();
        assert_eq!((w5, h5), (2, 2));
        assert_eq!(&bgra_v5[0..4], &[50, 100, 200, 128]);
        assert_eq!(&bgra_v5[8..12], &[0, 0, 0, 0]);
    }

    #[test]
    fn test_tahap304_png_to_dib_and_win32_clipboard_image_roundtrip() {
        let mut src_bgra = Vec::with_capacity(4 * 4 * 4);
        for y in 0..4u8 {
            for x in 0..4u8 {
                src_bgra.extend_from_slice(&[x * 50, y * 50, 255 - x * 40, 255]);
            }
        }
        let png = encode_bgra_to_png(&src_bgra, 4, 4).unwrap();
        let (rgba, w, h) = crate::ocr_engine::decode_image_bytes_to_rgba(&png).unwrap();
        assert_eq!((w, h), (4, 4));
        let (dibv5, dib) = rgba_to_cf_dibv5_and_dib(&rgba, w as u32, h as u32).unwrap();
        assert_eq!(read_u32_le(&dibv5, 0), Some(124));
        assert_eq!(read_u32_le(&dibv5, 16), Some(3)); // BI_BITFIELDS
        assert_eq!(read_u32_le(&dib, 0), Some(40));
        assert_eq!(read_u32_le(&dib, 16), Some(0)); // BI_RGB

        let (rt_v5, _, _) = dib_bytes_to_bgra(&dibv5).unwrap();
        let (rt_dib, _, _) = dib_bytes_to_bgra(&dib).unwrap();
        assert_eq!(rt_v5, src_bgra);
        assert_eq!(rt_dib, src_bgra);

        #[cfg(windows)]
        {
            assert_ne!(png_clipboard_format_id(), 0);
            let owner = win_native::GlobalMemOwner::alloc_and_copy(&dibv5).unwrap();
            let h = owner.into_system_owned();
            assert!(!h.is_null());
            // Re-wrap in RAII owner so test frees without mutating host OS clipboard.
            drop(win_native::GlobalMemOwner::alloc_and_copy(b"test").unwrap());
            // Note: free `h` via helper alloc test check using Win32 GlobalFree not needed if wrapped:
            assert!(win_native::free_hglobal_raw(h));
        }
    }

    #[test]
    fn test_tahap304_echo_suppression_prevents_ping_pong_across_sha256_and_cooldown() {
        let guard = ClipboardEchoGuard::new();
        let payload = ClipboardPayload::Text("halo dari iPhone".into());
        let sha = payload.content_sha256();
        let other_sha = ClipboardPayload::Text("konten baru berbeda".into()).content_sha256();
        let t0 = Instant::now();

        guard.record_ios_to_pc_write_at(sha, 101, 55, t0);
        // Within cooldown / matching seq -> suppressed on PC listener
        assert!(guard.should_suppress_pc_event(sha, 101, t0 + Duration::from_millis(100)));
        assert!(guard.should_suppress_pc_event(sha, 102, t0 + Duration::from_millis(500)));
        // Distinct payload -> NOT suppressed
        assert!(!guard.should_suppress_pc_event(other_sha, 102, t0 + Duration::from_millis(100)));
        // After cooldown + seq changed -> allowed
        assert!(!guard.should_suppress_pc_event(sha, 103, t0 + Duration::from_millis(ECHO_COOLDOWN_MS + 100)));

        // PC -> iOS push echo guard
        guard.record_pc_to_ios_push_at(sha, 200, 77, t0);
        assert!(guard.should_suppress_ios_event(sha, 77, t0 + Duration::from_millis(200)));
        assert!(guard.should_suppress_ios_event(sha, 78, t0 + Duration::from_millis(200)));
        assert!(!guard.should_suppress_ios_event(other_sha, 78, t0 + Duration::from_millis(200)));
        assert!(!guard.should_suppress_ios_event(sha, 78, t0 + Duration::from_millis(ECHO_COOLDOWN_MS + 100)));
    }

    #[test]
    fn test_tahap304_payload_size_caps_reject_oversized_text_and_image_safely() {
        let big_text = ClipboardPayload::Text("x".repeat(CLIPBOARD_TEXT_CAP_BYTES + 1));
        assert_eq!(
            validate_clipboard_payload_size(&big_text),
            Err(ClipboardReadError::OversizedText(CLIPBOARD_TEXT_CAP_BYTES + 1))
        );
        let ok_text = ClipboardPayload::Text("x".repeat(CLIPBOARD_TEXT_CAP_BYTES));
        assert!(validate_clipboard_payload_size(&ok_text).is_ok());

        let big_img = ClipboardPayload::ImagePng(vec![0u8; CLIPBOARD_IMAGE_CAP_BYTES + 1]);
        assert_eq!(
            validate_clipboard_payload_size(&big_img),
            Err(ClipboardReadError::OversizedImage(CLIPBOARD_IMAGE_CAP_BYTES + 1))
        );
        let ok_img = ClipboardPayload::ImagePng(vec![0u8; 128]);
        assert!(validate_clipboard_payload_size(&ok_img).is_ok());
    }
}
