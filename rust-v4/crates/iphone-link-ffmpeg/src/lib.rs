//! Runtime bindings to the system FFmpeg libraries (`libavcodec`, `libavutil`, `libswresample`,
//! `libswscale`) for the Linux build.
//!
//! The libraries are opened with `dlopen`, so no FFmpeg headers are needed at build time and one
//! binary works across FFmpeg 4.4 – 8.x (Ubuntu 22.04 … Kali rolling). Only struct prefixes that
//! have been ABI-stable since FFmpeg 4 are touched directly; everything else goes through AVOptions.
#![cfg(unix)]

mod aac;
mod ffi;
mod video;

pub use aac::AacDecoder;
pub use video::{VideoCodec, VideoDecoder, VideoFrameRgba};

/// Packed `libavcodec` version (`major << 16 | minor << 8 | micro`) of the loaded library.
pub fn avcodec_version() -> Result<u32, String> {
    let f = ffi::fns()?;
    Ok(unsafe { (f.avcodec_version)() })
}

/// Whether the system FFmpeg can decode `codec` to RGBA (decoder present and libswscale loaded).
pub fn has_video_decoder(codec: VideoCodec) -> bool {
    let Ok(lib) = ffi::libs() else { return false };
    let id = match codec {
        VideoCodec::H264 => ffi::AV_CODEC_ID_H264,
        VideoCodec::Hevc => ffi::AV_CODEC_ID_HEVC,
    };
    lib.sws.is_some() && !unsafe { (lib.f.avcodec_find_decoder)(id) }.is_null()
}

/// Human-readable description of the loaded FFmpeg libraries, for diagnostics.
pub fn describe() -> Result<String, String> {
    let lib = ffi::libs()?;
    let v = unsafe { (lib.f.avcodec_version)() };
    Ok(format!(
        "libavcodec {}.{}.{} ({}), swscale {}",
        v >> 16,
        (v >> 8) & 0xff,
        v & 0xff,
        lib.avcodec_soname,
        if lib.sws.is_some() { "available" } else { "missing" }
    ))
}
