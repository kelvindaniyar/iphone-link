//! AAC / AAC-ELD decoder producing interleaved signed 16-bit PCM (the `zlaac.dll` contract).

use std::ffi::{c_int, CStr};

use crate::ffi::{self, DecoderCore, Fns, AVMEDIA_TYPE_AUDIO, AV_CODEC_ID_AAC};

pub struct AacDecoder {
    core: DecoderCore,
    swr: *mut std::ffi::c_void,
    swr_in_fmt: c_int,
    out_channels: u16,
    out_rate: u32,
}

unsafe impl Send for AacDecoder {}

impl AacDecoder {
    /// `asc` is the AudioSpecificConfig (magic cookie). Output is `out_channels` (1 or 2)
    /// interleaved S16 at `out_rate` Hz.
    pub fn open(asc: &[u8], out_channels: u16, out_rate: u32) -> Result<Self, String> {
        if asc.is_empty() {
            return Err("AudioSpecificConfig must not be empty".into());
        }
        if !(8_000..=192_000).contains(&out_rate) {
            return Err(format!("unsupported output rate {out_rate}"));
        }
        let f = ffi::fns()?;
        let ctx = ffi::open_decoder(f, AV_CODEC_ID_AAC, AVMEDIA_TYPE_AUDIO, asc, &[])?;
        Ok(Self {
            core: DecoderCore::new(f, ctx)?,
            swr: std::ptr::null_mut(),
            swr_in_fmt: -1,
            out_channels: out_channels.clamp(1, 2),
            out_rate,
        })
    }

    pub fn out_channels(&self) -> u16 {
        self.out_channels
    }

    /// Decodes one access unit into `out` and returns the number of frames written
    /// (each frame = `out_channels` samples). Output beyond `out`'s capacity is dropped.
    pub fn decode(&mut self, au: &[u8], out: &mut [i16]) -> Result<usize, String> {
        let ch = self.out_channels as usize;
        let cap_frames = out.len() / ch;
        let mut written = 0usize;
        let f = self.core.f;
        let ctx = self.core.ctx;
        let (swr, swr_in_fmt) = (&mut self.swr, &mut self.swr_in_fmt);
        let (out_channels, out_rate) = (self.out_channels, self.out_rate);
        self.core.decode(au, |frame| {
            if frame.format != *swr_in_fmt || swr.is_null() {
                unsafe { configure_swr(f, ctx, swr, frame.format, out_channels, out_rate)? };
                *swr_in_fmt = frame.format;
            }
            let room = cap_frames - written;
            if room == 0 || frame.nb_samples <= 0 {
                return Ok(());
            }
            let out_ptr = out[written * ch..].as_mut_ptr() as *mut u8;
            let n = unsafe {
                (f.swr_convert)(
                    *swr,
                    &out_ptr,
                    room.min(c_int::MAX as usize) as c_int,
                    frame.extended_data as *const *const u8,
                    frame.nb_samples,
                )
            };
            if n < 0 {
                return Err(format!("swr_convert: {}", ffi::err_string(f, n)));
            }
            written += n as usize;
            Ok(())
        })?;
        Ok(written)
    }

    pub fn reset(&mut self) {
        self.core.flush();
    }
}

impl Drop for AacDecoder {
    fn drop(&mut self) {
        if !self.swr.is_null() {
            unsafe { (self.core.f.swr_free)(&mut self.swr) };
        }
    }
}

/// (Re)creates the resampler from the decoder's actual layout/rate/format to S16 output.
unsafe fn configure_swr(
    f: &Fns,
    ctx: *mut std::ffi::c_void,
    swr: &mut *mut std::ffi::c_void,
    in_fmt: c_int,
    out_channels: u16,
    out_rate: u32,
) -> Result<(), String> {
    if !swr.is_null() {
        (f.swr_free)(swr);
    }
    *swr = (f.swr_alloc)();
    if swr.is_null() {
        return Err("swr_alloc failed".into());
    }
    let s = *swr;

    let mut in_rate = 0i64;
    if (f.av_opt_get_int)(ctx, c"ar".as_ptr(), 0, &mut in_rate) < 0 || in_rate <= 0 {
        return Err("decoder reported no sample rate".into());
    }
    let out_layout: &CStr = if out_channels == 1 { c"mono" } else { c"stereo" };

    // FFmpeg >= 5.1: AVChannelLayout options, set from the decoder's own layout string.
    let mut in_layout: *mut u8 = std::ptr::null_mut();
    let new_api = (f.av_opt_get)(ctx, c"ch_layout".as_ptr(), 0, &mut in_layout) >= 0
        && !in_layout.is_null();
    if new_api {
        let r1 = (f.av_opt_set)(s, c"in_chlayout".as_ptr(), in_layout as *const _, 0);
        (f.av_free)(in_layout as *mut _);
        let r2 = (f.av_opt_set)(s, c"out_chlayout".as_ptr(), out_layout.as_ptr(), 0);
        if r1 < 0 || r2 < 0 {
            return Err("swresample rejected channel layout".into());
        }
    } else {
        // FFmpeg 4.x: legacy channel-count / mask options.
        let mut in_ch = 0i64;
        let _ = (f.av_opt_get_int)(ctx, c"ac".as_ptr(), 0, &mut in_ch);
        let mask = |n: i64| if n == 1 { 0x4 } else { 0x3 };
        (f.av_opt_set_int)(s, c"in_channel_layout".as_ptr(), mask(in_ch), 0);
        (f.av_opt_set_int)(s, c"in_channel_count".as_ptr(), in_ch.max(1), 0);
        (f.av_opt_set_int)(s, c"out_channel_layout".as_ptr(), mask(out_channels as i64), 0);
        (f.av_opt_set_int)(s, c"out_channel_count".as_ptr(), out_channels as i64, 0);
    }
    let s16 = (f.av_get_sample_fmt)(c"s16".as_ptr());
    (f.av_opt_set_int)(s, c"in_sample_rate".as_ptr(), in_rate, 0);
    (f.av_opt_set_int)(s, c"out_sample_rate".as_ptr(), out_rate as i64, 0);
    (f.av_opt_set_sample_fmt)(s, c"in_sample_fmt".as_ptr(), in_fmt, 0);
    (f.av_opt_set_sample_fmt)(s, c"out_sample_fmt".as_ptr(), s16, 0);
    let r = (f.swr_init)(s);
    if r < 0 {
        return Err(format!("swr_init: {}", ffi::err_string(f, r)));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Apple's AAC-ELD 44.1 kHz stereo cookie with frameLengthFlag (480 samples/frame).
    const ELD_ASC: [u8; 4] = [0xF8, 0xE8, 0x50, 0x00];

    #[test]
    fn opens_aac_eld_and_lc_and_survives_garbage() {
        if ffi::fns().is_err() {
            eprintln!("skipping: system FFmpeg not installed");
            return;
        }
        let mut eld = AacDecoder::open(&ELD_ASC, 2, 48_000).expect("AAC-ELD opens");
        let mut lc = AacDecoder::open(&[0x12, 0x10], 2, 44_100).expect("AAC-LC opens");
        let mut out = vec![0i16; 8192 * 2];
        // Random bytes must yield an error or zero frames, never a crash or overflow.
        for seed in 0u8..32 {
            let junk: Vec<u8> = (0..(seed as usize * 7 + 1)).map(|i| (i as u8).wrapping_mul(seed | 1)).collect();
            let _ = eld.decode(&junk, &mut out);
            let _ = lc.decode(&junk, &mut out[..10]);
        }
        assert!(AacDecoder::open(&[], 2, 48_000).is_err());
    }
}
