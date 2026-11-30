//! dlopen loader and the minimal FFmpeg ABI surface used by this crate.

use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::sync::OnceLock;

use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};

/// `RTLD_NOLOAD` (same value on glibc and musl): only return a library that is already loaded.
const RTLD_NOLOAD: c_int = 0x4;

pub const AVMEDIA_TYPE_AUDIO: c_int = 1;
pub const AV_CODEC_ID_H264: c_int = 27;
pub const AV_CODEC_ID_HEVC: c_int = 173;
pub const AV_CODEC_ID_AAC: c_int = 0x15002;
pub const AVERROR_EAGAIN: c_int = -11;
pub const AVERROR_EOF: c_int = -0x2046_4F45;
pub const AV_INPUT_BUFFER_PADDING_SIZE: usize = 64;
const AV_LOG_ERROR: c_int = 16;
pub const SWS_BILINEAR: c_int = 2;
pub const SWS_CS_ITU709: c_int = 1;
pub const SWS_CS_DEFAULT: c_int = 5;

/// Leading fields of `AVCodecParameters` (unchanged since FFmpeg 3.1).
#[repr(C)]
pub struct AVCodecParameters {
    pub codec_type: c_int,
    pub codec_id: c_int,
    pub codec_tag: u32,
    pub extradata: *mut u8,
    pub extradata_size: c_int,
}

/// Leading fields of `AVPacket` (unchanged since FFmpeg 4).
#[repr(C)]
pub struct AVPacket {
    pub buf: *mut c_void,
    pub pts: i64,
    pub dts: i64,
    pub data: *mut u8,
    pub size: c_int,
}

/// Leading fields of `AVFrame` (unchanged since FFmpeg 4).
#[repr(C)]
pub struct AVFrame {
    pub data: [*mut u8; 8],
    pub linesize: [c_int; 8],
    pub extended_data: *mut *mut u8,
    pub width: c_int,
    pub height: c_int,
    pub nb_samples: c_int,
    pub format: c_int,
}

type Obj = *mut c_void;

pub struct Fns {
    // libavcodec
    pub avcodec_version: unsafe extern "C" fn() -> c_uint,
    pub avcodec_find_decoder: unsafe extern "C" fn(c_int) -> *const c_void,
    pub avcodec_alloc_context3: unsafe extern "C" fn(*const c_void) -> Obj,
    pub avcodec_free_context: unsafe extern "C" fn(*mut Obj),
    pub avcodec_parameters_alloc: unsafe extern "C" fn() -> *mut AVCodecParameters,
    pub avcodec_parameters_free: unsafe extern "C" fn(*mut *mut AVCodecParameters),
    pub avcodec_parameters_to_context: unsafe extern "C" fn(Obj, *const AVCodecParameters) -> c_int,
    pub avcodec_open2: unsafe extern "C" fn(Obj, *const c_void, *mut Obj) -> c_int,
    pub avcodec_send_packet: unsafe extern "C" fn(Obj, *const AVPacket) -> c_int,
    pub avcodec_receive_frame: unsafe extern "C" fn(Obj, *mut AVFrame) -> c_int,
    pub avcodec_flush_buffers: unsafe extern "C" fn(Obj),
    pub av_packet_alloc: unsafe extern "C" fn() -> *mut AVPacket,
    pub av_packet_free: unsafe extern "C" fn(*mut *mut AVPacket),
    // libavutil
    pub av_frame_alloc: unsafe extern "C" fn() -> *mut AVFrame,
    pub av_frame_free: unsafe extern "C" fn(*mut *mut AVFrame),
    pub av_frame_unref: unsafe extern "C" fn(*mut AVFrame),
    pub av_mallocz: unsafe extern "C" fn(usize) -> *mut c_void,
    pub av_free: unsafe extern "C" fn(*mut c_void),
    pub av_log_set_level: unsafe extern "C" fn(c_int),
    pub av_strerror: unsafe extern "C" fn(c_int, *mut c_char, usize) -> c_int,
    pub av_get_sample_fmt: unsafe extern "C" fn(*const c_char) -> c_int,
    pub av_get_pix_fmt: unsafe extern "C" fn(*const c_char) -> c_int,
    pub av_opt_set: unsafe extern "C" fn(Obj, *const c_char, *const c_char, c_int) -> c_int,
    pub av_opt_set_int: unsafe extern "C" fn(Obj, *const c_char, i64, c_int) -> c_int,
    pub av_opt_set_sample_fmt: unsafe extern "C" fn(Obj, *const c_char, c_int, c_int) -> c_int,
    pub av_opt_get: unsafe extern "C" fn(Obj, *const c_char, c_int, *mut *mut u8) -> c_int,
    pub av_opt_get_int: unsafe extern "C" fn(Obj, *const c_char, c_int, *mut i64) -> c_int,
    // libswresample
    pub swr_alloc: unsafe extern "C" fn() -> Obj,
    pub swr_init: unsafe extern "C" fn(Obj) -> c_int,
    pub swr_free: unsafe extern "C" fn(*mut Obj),
    pub swr_convert: unsafe extern "C" fn(Obj, *const *mut u8, c_int, *const *const u8, c_int) -> c_int,
}

pub struct SwsFns {
    pub sws_get_cached_context: unsafe extern "C" fn(
        Obj, c_int, c_int, c_int, c_int, c_int, c_int, c_int, Obj, Obj, *const f64,
    ) -> Obj,
    pub sws_free_context: unsafe extern "C" fn(Obj),
    pub sws_scale: unsafe extern "C" fn(
        Obj, *const *const u8, *const c_int, c_int, c_int, *const *mut u8, *const c_int,
    ) -> c_int,
    pub sws_get_coefficients: unsafe extern "C" fn(c_int) -> *const c_int,
    pub sws_set_colorspace_details: unsafe extern "C" fn(
        Obj, *const c_int, c_int, *const c_int, c_int, c_int, c_int, c_int,
    ) -> c_int,
}

pub struct Libs {
    _avutil: Library,
    _avcodec: Library,
    _swresample: Library,
    _swscale: Option<Library>,
    pub avcodec_soname: String,
    pub f: Fns,
    pub sws: Option<SwsFns>,
}

// The loaded tables are immutable function pointers.
unsafe impl Send for Libs {}
unsafe impl Sync for Libs {}

/// Newest first. libavcodec N links exactly one libavutil/libswresample major, found via RTLD_NOLOAD.
const AVCODEC_MAJORS: &[u32] = &[63, 62, 61, 60, 59, 58];
const AVUTIL_MAJORS: &[u32] = &[61, 60, 59, 58, 57, 56];
const SWRESAMPLE_MAJORS: &[u32] = &[7, 6, 5, 4, 3];

fn open(name: &str, flags: c_int) -> Option<Library> {
    unsafe { Library::open(Some(name), flags).ok() }
}

fn open_already_loaded(stem: &str, majors: &[u32]) -> Option<Library> {
    majors
        .iter()
        .find_map(|m| open(&format!("lib{stem}.so.{m}"), RTLD_NOW | RTLD_LOCAL | RTLD_NOLOAD))
}

macro_rules! sym {
    ($lib:expr, $name:literal) => {
        // SAFETY: the field type spells out the C prototype of the exported FFmpeg symbol.
        unsafe {
            *$lib
                .get(concat!($name, "\0").as_bytes())
                .map_err(|e| format!("FFmpeg symbol {} missing: {e}", $name))?
        }
    };
}

fn load() -> Result<Libs, String> {
    let (avcodec, avcodec_soname) = AVCODEC_MAJORS
        .iter()
        .find_map(|m| {
            let name = format!("libavcodec.so.{m}");
            open(&name, RTLD_NOW | RTLD_LOCAL).map(|l| (l, name))
        })
        .ok_or_else(|| {
            "FFmpeg libavcodec not found — install it (Debian/Ubuntu/Kali/Mint: `sudo apt install libavcodec-extra`, \
             Fedora: ffmpeg-libs from RPM Fusion, Arch: ffmpeg)"
                .to_string()
        })?;
    let avutil = open_already_loaded("avutil", AVUTIL_MAJORS)
        .ok_or_else(|| format!("libavutil matching {avcodec_soname} not loaded"))?;
    let swresample = open_already_loaded("swresample", SWRESAMPLE_MAJORS)
        .ok_or_else(|| format!("libswresample matching {avcodec_soname} not loaded"))?;

    let f = Fns {
        avcodec_version: sym!(avcodec, "avcodec_version"),
        avcodec_find_decoder: sym!(avcodec, "avcodec_find_decoder"),
        avcodec_alloc_context3: sym!(avcodec, "avcodec_alloc_context3"),
        avcodec_free_context: sym!(avcodec, "avcodec_free_context"),
        avcodec_parameters_alloc: sym!(avcodec, "avcodec_parameters_alloc"),
        avcodec_parameters_free: sym!(avcodec, "avcodec_parameters_free"),
        avcodec_parameters_to_context: sym!(avcodec, "avcodec_parameters_to_context"),
        avcodec_open2: sym!(avcodec, "avcodec_open2"),
        avcodec_send_packet: sym!(avcodec, "avcodec_send_packet"),
        avcodec_receive_frame: sym!(avcodec, "avcodec_receive_frame"),
        avcodec_flush_buffers: sym!(avcodec, "avcodec_flush_buffers"),
        av_packet_alloc: sym!(avcodec, "av_packet_alloc"),
        av_packet_free: sym!(avcodec, "av_packet_free"),
        av_frame_alloc: sym!(avutil, "av_frame_alloc"),
        av_frame_free: sym!(avutil, "av_frame_free"),
        av_frame_unref: sym!(avutil, "av_frame_unref"),
        av_mallocz: sym!(avutil, "av_mallocz"),
        av_free: sym!(avutil, "av_free"),
        av_log_set_level: sym!(avutil, "av_log_set_level"),
        av_strerror: sym!(avutil, "av_strerror"),
        av_get_sample_fmt: sym!(avutil, "av_get_sample_fmt"),
        av_get_pix_fmt: sym!(avutil, "av_get_pix_fmt"),
        av_opt_set: sym!(avutil, "av_opt_set"),
        av_opt_set_int: sym!(avutil, "av_opt_set_int"),
        av_opt_set_sample_fmt: sym!(avutil, "av_opt_set_sample_fmt"),
        av_opt_get: sym!(avutil, "av_opt_get"),
        av_opt_get_int: sym!(avutil, "av_opt_get_int"),
        swr_alloc: sym!(swresample, "swr_alloc"),
        swr_init: sym!(swresample, "swr_init"),
        swr_free: sym!(swresample, "swr_free"),
        swr_convert: sym!(swresample, "swr_convert"),
    };
    unsafe { (f.av_log_set_level)(AV_LOG_ERROR) };

    let (swscale, sws) = match load_swscale() {
        Some((lib, fns)) => (Some(lib), Some(fns)),
        None => (None, None),
    };
    Ok(Libs {
        _avutil: avutil,
        _avcodec: avcodec,
        _swresample: swresample,
        _swscale: swscale,
        avcodec_soname,
        f,
        sws,
    })
}

/// libswscale is not a dependency of libavcodec; its major tracks libavutil (avutil N ↔ swscale N-51).
fn load_swscale() -> Option<(Library, SwsFns)> {
    let avutil_major = AVUTIL_MAJORS.iter().copied().find(|m| {
        open(&format!("libavutil.so.{m}"), RTLD_NOW | RTLD_LOCAL | RTLD_NOLOAD).is_some()
    })?;
    let lib = open(&format!("libswscale.so.{}", avutil_major - 51), RTLD_NOW | RTLD_LOCAL)?;
    let fns = (|| -> Result<SwsFns, String> {
        Ok(SwsFns {
            sws_get_cached_context: sym!(lib, "sws_getCachedContext"),
            sws_free_context: sym!(lib, "sws_freeContext"),
            sws_scale: sym!(lib, "sws_scale"),
            sws_get_coefficients: sym!(lib, "sws_getCoefficients"),
            sws_set_colorspace_details: sym!(lib, "sws_setColorspaceDetails"),
        })
    })()
    .ok()?;
    Some((lib, fns))
}

static LIBS: OnceLock<Result<Libs, String>> = OnceLock::new();

pub fn libs() -> Result<&'static Libs, String> {
    LIBS.get_or_init(load).as_ref().map_err(Clone::clone)
}

pub fn fns() -> Result<&'static Fns, String> {
    libs().map(|l| &l.f)
}

pub fn err_string(f: &Fns, code: c_int) -> String {
    let mut buf = [0 as c_char; 128];
    unsafe {
        if (f.av_strerror)(code, buf.as_mut_ptr(), buf.len()) == 0 {
            return CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned();
        }
    }
    format!("FFmpeg error {code}")
}

/// Opens a decoder for `codec_id`, optionally with codec-specific extradata (e.g. an AAC ASC).
/// `opts` are AVOptions applied before `avcodec_open2`; unknown options are ignored.
pub fn open_decoder(
    f: &Fns,
    codec_id: c_int,
    media_type: c_int,
    extradata: &[u8],
    opts: &[(&CStr, &CStr)],
) -> Result<Obj, String> {
    unsafe {
        let codec = (f.avcodec_find_decoder)(codec_id);
        if codec.is_null() {
            return Err(format!("FFmpeg has no decoder for codec id {codec_id}"));
        }
        let mut ctx = (f.avcodec_alloc_context3)(codec);
        if ctx.is_null() {
            return Err("avcodec_alloc_context3 failed".into());
        }
        if !extradata.is_empty() {
            let mut par = (f.avcodec_parameters_alloc)();
            if par.is_null() {
                (f.avcodec_free_context)(&mut ctx);
                return Err("avcodec_parameters_alloc failed".into());
            }
            let ed = (f.av_mallocz)(extradata.len() + AV_INPUT_BUFFER_PADDING_SIZE) as *mut u8;
            if ed.is_null() {
                (f.avcodec_parameters_free)(&mut par);
                (f.avcodec_free_context)(&mut ctx);
                return Err("av_mallocz failed".into());
            }
            std::ptr::copy_nonoverlapping(extradata.as_ptr(), ed, extradata.len());
            (*par).codec_type = media_type;
            (*par).codec_id = codec_id;
            (*par).extradata = ed;
            (*par).extradata_size = extradata.len() as c_int;
            let r = (f.avcodec_parameters_to_context)(ctx, par);
            (f.avcodec_parameters_free)(&mut par);
            if r < 0 {
                (f.avcodec_free_context)(&mut ctx);
                return Err(format!("avcodec_parameters_to_context: {}", err_string(f, r)));
            }
        }
        for (k, v) in opts {
            let _ = (f.av_opt_set)(ctx, k.as_ptr(), v.as_ptr(), 0);
        }
        let r = (f.avcodec_open2)(ctx, codec, std::ptr::null_mut());
        if r < 0 {
            (f.avcodec_free_context)(&mut ctx);
            return Err(format!("avcodec_open2: {}", err_string(f, r)));
        }
        Ok(ctx)
    }
}

/// Owned codec context + packet + frame, freed together.
pub struct DecoderCore {
    pub f: &'static Fns,
    pub ctx: Obj,
    pub pkt: *mut AVPacket,
    pub frame: *mut AVFrame,
}

impl DecoderCore {
    pub fn new(f: &'static Fns, ctx: Obj) -> Result<Self, String> {
        let mut core = Self { f, ctx, pkt: std::ptr::null_mut(), frame: std::ptr::null_mut() };
        unsafe {
            core.pkt = (f.av_packet_alloc)();
            core.frame = (f.av_frame_alloc)();
        }
        if core.pkt.is_null() || core.frame.is_null() {
            return Err("FFmpeg packet/frame allocation failed".into());
        }
        Ok(core)
    }

    /// Sends one packet and calls `on_frame` for every frame the decoder releases.
    pub fn decode(
        &mut self,
        data: &[u8],
        mut on_frame: impl FnMut(&AVFrame) -> Result<(), String>,
    ) -> Result<(), String> {
        if data.is_empty() || data.len() > c_int::MAX as usize {
            return Ok(());
        }
        let f = self.f;
        unsafe {
            // A packet without `buf` is copied (with padding) by avcodec_send_packet.
            (*self.pkt).data = data.as_ptr() as *mut u8;
            (*self.pkt).size = data.len() as c_int;
            let r = (f.avcodec_send_packet)(self.ctx, self.pkt);
            (*self.pkt).data = std::ptr::null_mut();
            (*self.pkt).size = 0;
            if r < 0 && r != AVERROR_EAGAIN {
                return Err(format!("avcodec_send_packet: {}", err_string(f, r)));
            }
            loop {
                let r = (f.avcodec_receive_frame)(self.ctx, self.frame);
                if r == AVERROR_EAGAIN || r == AVERROR_EOF {
                    return Ok(());
                }
                if r < 0 {
                    return Err(format!("avcodec_receive_frame: {}", err_string(f, r)));
                }
                let res = on_frame(&*self.frame);
                (f.av_frame_unref)(self.frame);
                res?;
            }
        }
    }

    pub fn flush(&mut self) {
        unsafe { (self.f.avcodec_flush_buffers)(self.ctx) };
    }
}

impl Drop for DecoderCore {
    fn drop(&mut self) {
        unsafe {
            if !self.frame.is_null() {
                (self.f.av_frame_free)(&mut self.frame);
            }
            if !self.pkt.is_null() {
                (self.f.av_packet_free)(&mut self.pkt);
            }
            if !self.ctx.is_null() {
                (self.f.avcodec_free_context)(&mut self.ctx);
            }
        }
    }
}

// The context is only ever used by one owner at a time.
unsafe impl Send for DecoderCore {}
