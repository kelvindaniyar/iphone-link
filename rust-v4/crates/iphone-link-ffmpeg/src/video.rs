//! H.264 / HEVC Annex-B decoder that converts each picture to tightly packed RGBA (BT.709).

use std::ffi::c_int;

use crate::ffi::{self, DecoderCore, SwsFns, SWS_BILINEAR, SWS_CS_DEFAULT, SWS_CS_ITU709};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    Hevc,
}

/// A decoded picture borrowed from the decoder's reusable buffer (`width * 4` bytes per row).
/// `src_width`/`src_height` are the decoded size before any `set_max_output` downscale.
pub struct VideoFrameRgba<'a> {
    pub width: u32,
    pub height: u32,
    pub src_width: u32,
    pub src_height: u32,
    pub rgba: &'a [u8],
}

pub struct VideoDecoder {
    core: DecoderCore,
    sws_fns: &'static SwsFns,
    sws: *mut std::ffi::c_void,
    sws_key: (c_int, c_int, c_int, c_int, c_int),
    max_out: (u32, u32),
    rgba_fmt: c_int,
    buf: Vec<u8>,
}

unsafe impl Send for VideoDecoder {}

/// Largest picture accepted from the stream (guards the RGBA allocation).
const MAX_DIM: c_int = 8192;

impl VideoDecoder {
    pub fn new(codec: VideoCodec) -> Result<Self, String> {
        let libs = ffi::libs()?;
        let sws_fns = libs
            .sws
            .as_ref()
            .ok_or("FFmpeg libswscale not found — install libswscale (part of ffmpeg)")?;
        let f = &libs.f;
        let id = match codec {
            VideoCodec::H264 => ffi::AV_CODEC_ID_H264,
            VideoCodec::Hevc => ffi::AV_CODEC_ID_HEVC,
        };
        // Slice threads keep latency at one frame; frame threads would add N frames of delay.
        let opts = [
            (c"threads", c"auto"),
            (c"thread_type", c"slice"),
            (c"flags", c"+low_delay"),
        ];
        let ctx = ffi::open_decoder(f, id, 0, &[], &opts)?;
        let rgba_fmt = unsafe { (f.av_get_pix_fmt)(c"rgba".as_ptr()) };
        Ok(Self {
            core: DecoderCore::new(f, ctx)?,
            sws_fns,
            sws: std::ptr::null_mut(),
            sws_key: (-1, -1, -1, -1, -1),
            max_out: (0, 0),
            rgba_fmt,
            buf: Vec::new(),
        })
    }

    /// Downscales output to fit inside `max_w x max_h` (aspect kept, never upscaled); 0 = native.
    pub fn set_max_output(&mut self, max_w: u32, max_h: u32) {
        self.max_out = (max_w, max_h);
    }

    /// Decodes one Annex-B access unit and calls `on_frame` for each finished picture.
    pub fn decode(
        &mut self,
        annexb: &[u8],
        mut on_frame: impl FnMut(VideoFrameRgba<'_>),
    ) -> Result<(), String> {
        let (sws_fns, rgba_fmt) = (self.sws_fns, self.rgba_fmt);
        let max_out = self.max_out;
        let (sws, sws_key, buf) = (&mut self.sws, &mut self.sws_key, &mut self.buf);
        self.core.decode(annexb, |frame| {
            let (w, h, fmt) = (frame.width, frame.height, frame.format);
            if w <= 0 || h <= 0 || w > MAX_DIM || h > MAX_DIM || fmt < 0 {
                return Ok(());
            }
            let (ow, oh) = fit_within(w, h, max_out);
            if *sws_key != (w, h, fmt, ow, oh) || sws.is_null() {
                unsafe {
                    *sws = (sws_fns.sws_get_cached_context)(
                        *sws, w, h, fmt, ow, oh, rgba_fmt, SWS_BILINEAR,
                        std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null(),
                    );
                    if sws.is_null() {
                        return Err(format!("sws_getCachedContext failed for {w}x{h} fmt {fmt}"));
                    }
                    // iPhone streams are BT.709 limited range; swscale defaults to BT.601.
                    let src = (sws_fns.sws_get_coefficients)(SWS_CS_ITU709);
                    let dst = (sws_fns.sws_get_coefficients)(SWS_CS_DEFAULT);
                    (sws_fns.sws_set_colorspace_details)(*sws, src, 0, dst, 1, 0, 1 << 16, 1 << 16);
                }
                *sws_key = (w, h, fmt, ow, oh);
            }
            let stride = ow as usize * 4;
            buf.resize(stride * oh as usize, 0);
            let dst = [buf.as_mut_ptr()];
            let dst_stride = [stride as c_int];
            let n = unsafe {
                (sws_fns.sws_scale)(
                    *sws,
                    frame.data.as_ptr() as *const *const u8,
                    frame.linesize.as_ptr(),
                    0,
                    h,
                    dst.as_ptr(),
                    dst_stride.as_ptr(),
                )
            };
            if n == oh {
                on_frame(VideoFrameRgba {
                    width: ow as u32,
                    height: oh as u32,
                    src_width: w as u32,
                    src_height: h as u32,
                    rgba: &buf[..],
                });
            }
            Ok(())
        })
    }

    /// Drops buffered pictures (e.g. after packet loss, before waiting for the next keyframe).
    pub fn flush(&mut self) {
        self.core.flush();
    }
}

/// Largest even size inside `max` with the source aspect ratio; the source size when it already fits.
fn fit_within(w: c_int, h: c_int, max: (u32, u32)) -> (c_int, c_int) {
    let (mw, mh) = (max.0 as c_int, max.1 as c_int);
    if mw <= 0 || mh <= 0 || (w <= mw && h <= mh) {
        return (w, h);
    }
    let scale = (mw as f64 / w as f64).min(mh as f64 / h as f64);
    let even = |v: f64| ((v as c_int) & !1).max(2);
    (even(w as f64 * scale), even(h as f64 * scale))
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        if !self.sws.is_null() {
            unsafe { (self.sws_fns.sws_free_context)(self.sws) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_within_keeps_aspect_and_never_upscales() {
        assert_eq!(fit_within(1170, 2532, (0, 0)), (1170, 2532));
        assert_eq!(fit_within(640, 480, (1920, 1080)), (640, 480));
        assert_eq!(fit_within(1170, 2532, (600, 600)), (276, 600));
        assert_eq!(fit_within(2532, 1170, (1000, 1000)), (1000, 462));
    }

    #[test]
    fn opens_both_codecs_and_ignores_garbage() {
        if ffi::libs().map(|l| l.sws.is_none()).unwrap_or(true) {
            eprintln!("skipping: system FFmpeg/swscale not installed");
            return;
        }
        for codec in [VideoCodec::H264, VideoCodec::Hevc] {
            let mut d = VideoDecoder::new(codec).expect("decoder opens");
            let mut frames = 0;
            for seed in 1u8..16 {
                let mut junk = vec![0, 0, 0, 1];
                junk.extend((0..200).map(|i: u32| (i as u8).wrapping_mul(seed)));
                let _ = d.decode(&junk, |_| frames += 1);
            }
            d.flush();
            assert_eq!(frames, 0);
        }
    }
}
