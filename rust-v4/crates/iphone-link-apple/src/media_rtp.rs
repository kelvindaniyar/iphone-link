//! RTP depacketizers, SPS parsing, codec records and RTCP helpers for the mirror pipelines.
//!
//! Re-exports `idevice::core_device` so callers have one import path; local items below
//! override the upstream ones where the app needs a richer API (e.g. public parameter sets).
//! The HEVC depacketizer follows upstream `idevice` (MIT, Jackson Coxson).

pub use idevice::core_device::*;

const ANNEXB_START_CODE: [u8; 4] = [0x00, 0x00, 0x00, 0x01];
const HEVC_AUD_NAL: [u8; 3] = [0x46, 0x01, 0x50];
const MAX_REORDER_BUFFER: usize = 128;

/// Fallback coded size when an SPS is present but cannot be parsed.
pub const DEFAULT_CODED_SIZE: (u32, u32) = (1216, 2656);

// ---------------------------------------------------------------------------------------------
// Annex-B helpers
// ---------------------------------------------------------------------------------------------

/// Splits an Annex-B byte stream (3- or 4-byte start codes) into NAL unit slices.
pub fn split_annexb_nalus(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::with_capacity(starts.len());
    for (idx, &(_, body)) in starts.iter().enumerate() {
        let mut end = starts.get(idx + 1).map_or(data.len(), |&(sc, _)| sc);
        // Drop trailing zero bytes that belong to a following 4-byte start code.
        while end > body && data[end - 1] == 0 {
            end -= 1;
        }
        if end > body {
            out.push(&data[body..end]);
        }
    }
    out
}

fn write_annexb(out: &mut Vec<u8>, nal: &[u8]) {
    out.extend_from_slice(&ANNEXB_START_CODE);
    out.extend_from_slice(nal);
}

/// Removes H.264/H.265 emulation-prevention bytes (`00 00 03` -> `00 00`).
fn nal_to_rbsp(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &b in nal {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.pos / 8)?;
        let v = (byte >> (7 - (self.pos % 8))) & 1;
        self.pos += 1;
        Some(u32::from(v))
    }

    fn bits(&mut self, n: usize) -> Option<u32> {
        (0..n).try_fold(0u32, |acc, _| Some((acc << 1) | self.bit()?))
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        if self.pos + n > self.data.len() * 8 {
            return None;
        }
        self.pos += n;
        Some(())
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.bits(zeros)?)
    }
}

// ---------------------------------------------------------------------------------------------
// HEVC SPS
// ---------------------------------------------------------------------------------------------

/// Conformance-window crop in luma pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameTrim {
    pub top: u32,
    pub left: u32,
    pub bottom: u32,
    pub right: u32,
}

impl FrameTrim {
    pub const fn zero() -> Self {
        Self { top: 0, left: 0, bottom: 0, right: 0 }
    }
}

struct HevcSpsInfo {
    /// General profile_tier_level bytes (12) straight from the RBSP.
    ptl: [u8; 12],
    max_sub_layers_minus1: u8,
    temporal_id_nesting: bool,
    chroma_format_idc: u32,
    width: u32,
    height: u32,
    trim: FrameTrim,
    bit_depth_luma_minus8: u32,
    bit_depth_chroma_minus8: u32,
}

fn parse_hevc_sps(sps_nal: &[u8]) -> Option<HevcSpsInfo> {
    if sps_nal.len() < 2 || (sps_nal[0] >> 1) & 0x3F != 33 {
        return None;
    }
    let rbsp = nal_to_rbsp(&sps_nal[2..]);
    let mut r = BitReader::new(&rbsp);
    r.skip(4)?; // sps_video_parameter_set_id
    let max_sub_layers_minus1 = r.bits(3)? as u8;
    let temporal_id_nesting = r.bit()? == 1;
    let ptl: [u8; 12] = rbsp.get(1..13)?.try_into().ok()?;
    r.skip(96)?; // general profile_tier_level
    let subs = usize::from(max_sub_layers_minus1);
    let mut present = Vec::with_capacity(subs);
    for _ in 0..subs {
        present.push((r.bit()? == 1, r.bit()? == 1));
    }
    if subs > 0 {
        r.skip(2 * (8 - subs))?;
    }
    for (profile, level) in present {
        if profile {
            r.skip(88)?;
        }
        if level {
            r.skip(8)?;
        }
    }
    r.ue()?; // sps_seq_parameter_set_id
    let chroma_format_idc = r.ue()?;
    let separate_colour_plane = chroma_format_idc == 3 && r.bit()? == 1;
    let width = r.ue()?;
    let height = r.ue()?;
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return None;
    }
    let (sub_w, sub_h) = match (chroma_format_idc, separate_colour_plane) {
        (1, false) => (2, 2),
        (2, false) => (2, 1),
        _ => (1, 1),
    };
    let mut trim = FrameTrim::zero();
    if r.bit()? == 1 {
        let left = r.ue()?;
        let right = r.ue()?;
        let top = r.ue()?;
        let bottom = r.ue()?;
        trim = FrameTrim {
            top: top.saturating_mul(sub_h),
            left: left.saturating_mul(sub_w),
            bottom: bottom.saturating_mul(sub_h),
            right: right.saturating_mul(sub_w),
        };
        if trim.left + trim.right >= width || trim.top + trim.bottom >= height {
            return None;
        }
    }
    // Bit depths are optional for callers that only need geometry (truncated test SPS).
    let bit_depth_luma_minus8 = r.ue().unwrap_or(0);
    let bit_depth_chroma_minus8 = r.ue().unwrap_or(0);
    Some(HevcSpsInfo {
        ptl,
        max_sub_layers_minus1,
        temporal_id_nesting,
        chroma_format_idc,
        width,
        height,
        trim,
        bit_depth_luma_minus8,
        bit_depth_chroma_minus8,
    })
}

/// Returns the coded `(width, height)` and conformance-window trim of an HEVC SPS NAL.
pub fn parse_hevc_sps_dimensions_and_trim(sps_nal: &[u8]) -> Option<(u32, u32, FrameTrim)> {
    parse_hevc_sps(sps_nal).map(|s| (s.width, s.height, s.trim))
}

/// RFC 6381 / ISO 14496-15 `hvc1.*` codec string from an HEVC SPS NAL.
pub fn hevc_codec_string_from_sps(sps_nal: &[u8]) -> Option<String> {
    let s = parse_hevc_sps(sps_nal)?;
    let p = &s.ptl;
    let space = p[0] >> 6;
    let tier = (p[0] >> 5) & 1;
    let profile_idc = p[0] & 0x1F;
    let compat = u32::from_be_bytes([p[1], p[2], p[3], p[4]]).reverse_bits();
    let mut out = String::from("hvc1.");
    if space > 0 {
        out.push(char::from(b'A' + space - 1));
    }
    out.push_str(&format!(
        "{profile_idc}.{compat:X}.{}{}",
        if tier == 1 { 'H' } else { 'L' },
        p[11]
    ));
    let constraints = &p[5..11];
    let used = constraints.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    for b in &constraints[..used] {
        out.push_str(&format!(".{b:X}"));
    }
    Some(out)
}

/// `HEVCDecoderConfigurationRecord` (`hvcC`) with one VPS, SPS and PPS array.
pub fn build_hvcc_record(vps: &[u8], sps: &[u8], pps: &[u8]) -> Option<Vec<u8>> {
    let s = parse_hevc_sps(sps)?;
    if vps.len() < 2 || pps.len() < 2 {
        return None;
    }
    let mut out = Vec::with_capacity(23 + 15 + vps.len() + sps.len() + pps.len());
    out.push(1); // configurationVersion
    out.extend_from_slice(&s.ptl[..11]); // profile/tier/idc, compat flags, constraint flags
    out.push(s.ptl[11]); // general_level_idc
    out.extend_from_slice(&[0xF0, 0x00]); // min_spatial_segmentation_idc = 0
    out.push(0xFC); // parallelismType = 0
    out.push(0xFC | (s.chroma_format_idc as u8 & 0x03));
    out.push(0xF8 | (s.bit_depth_luma_minus8 as u8 & 0x07));
    out.push(0xF8 | (s.bit_depth_chroma_minus8 as u8 & 0x07));
    out.extend_from_slice(&[0x00, 0x00]); // avgFrameRate
    out.push(((s.max_sub_layers_minus1 + 1) << 3) | (u8::from(s.temporal_id_nesting) << 2) | 0x03);
    out.push(3); // numOfArrays
    for (nal_type, nal) in [(32u8, vps), (33, sps), (34, pps)] {
        out.push(0x80 | nal_type);
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&u16::try_from(nal.len()).ok()?.to_be_bytes());
        out.extend_from_slice(nal);
    }
    Some(out)
}

// ---------------------------------------------------------------------------------------------
// HEVC depacketizer (RFC 7798)
// ---------------------------------------------------------------------------------------------

/// One complete access unit in Annex-B framing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFrame {
    pub data: Vec<u8>,
    pub is_keyframe: bool,
}

fn hevc_nal_type(b0: u8) -> u8 {
    (b0 >> 1) & 0x3F
}

fn hevc_is_irap(t: u8) -> bool {
    (16..=23).contains(&t)
}

/// Reassembles HEVC NAL units from RTP payloads.
///
/// Two entry points: [`push_rtp`](Self::push_rtp) reorders by sequence number and streams
/// Annex-B via [`take_output`](Self::take_output); [`push`](Self::push) assumes in-order
/// payloads and returns a whole [`VideoFrame`] on the RTP marker bit.
#[derive(Debug, Default)]
pub struct HevcDepacketizer {
    reorder: std::collections::BTreeMap<u16, (u32, Vec<u8>)>,
    next_seq: Option<u16>,
    last_ts: Option<u32>,
    fu_buffer: Vec<u8>,
    fu_active: bool,
    pub vps: Option<Vec<u8>>,
    pub sps: Option<Vec<u8>>,
    pub pps: Option<Vec<u8>>,
    params_emitted_since_irap: bool,
    au_has_irap: bool,
    geometry: Option<(u32, u32, FrameTrim)>,
    out: Vec<u8>,
}

impl HevcDepacketizer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sequence-ordered ingest (UDP may reorder). Output is drained with `take_output`.
    pub fn push_rtp(&mut self, seq: u16, timestamp: u32, payload: &[u8]) {
        if self.next_seq.is_none() {
            self.next_seq = Some(seq);
        }
        if let Some(next) = self.next_seq {
            if seq_less_than(seq, next) {
                return;
            }
        }
        self.reorder.insert(seq, (timestamp, payload.to_vec()));
        self.drain_in_order();
        if self.reorder.len() > MAX_REORDER_BUFFER {
            if let Some((&lowest, _)) = self.reorder.iter().next() {
                self.reset_fu();
                self.next_seq = Some(lowest);
                self.drain_in_order();
            }
        }
    }

    /// In-order ingest; returns the completed access unit when `marker` is set.
    pub fn push(&mut self, payload: &[u8], _timestamp: u32, marker: bool) -> Option<VideoFrame> {
        self.process_payload(payload);
        if !marker || self.out.is_empty() {
            return None;
        }
        let is_keyframe = std::mem::take(&mut self.au_has_irap);
        Some(VideoFrame { data: self.take_output(), is_keyframe })
    }

    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.out)
    }

    pub fn has_parameter_sets(&self) -> bool {
        self.vps.is_some() && self.sps.is_some() && self.pps.is_some()
    }

    /// Coded size from the latest SPS (falls back to [`DEFAULT_CODED_SIZE`] if unparseable).
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        self.sps.as_ref()?;
        Some(self.geometry.map_or(DEFAULT_CODED_SIZE, |(w, h, _)| (w, h)))
    }

    pub fn trim(&self) -> FrameTrim {
        self.geometry.map_or(FrameTrim::zero(), |(_, _, t)| t)
    }

    fn drain_in_order(&mut self) {
        while let Some(next) = self.next_seq {
            let Some((ts, payload)) = self.reorder.remove(&next) else {
                break;
            };
            if self.last_ts.is_some_and(|prev| prev != ts) {
                write_annexb(&mut self.out, &HEVC_AUD_NAL);
            }
            self.last_ts = Some(ts);
            self.process_payload(&payload);
            self.next_seq = Some(next.wrapping_add(1));
        }
    }

    fn process_payload(&mut self, payload: &[u8]) {
        if payload.len() < 2 {
            return;
        }
        match hevc_nal_type(payload[0]) {
            48 => {
                self.reset_fu();
                let mut off = 2;
                while off + 2 <= payload.len() {
                    let size = usize::from(u16::from_be_bytes([payload[off], payload[off + 1]]));
                    off += 2;
                    let Some(nal) = payload.get(off..off + size) else {
                        break;
                    };
                    self.emit_nal(nal);
                    off += size;
                }
            }
            49 => self.process_fragmentation(payload),
            _ => {
                self.reset_fu();
                self.emit_nal(payload);
            }
        }
    }

    fn process_fragmentation(&mut self, payload: &[u8]) {
        if payload.len() < 3 {
            return;
        }
        let fu_header = payload[2];
        let fragment = &payload[3..];
        if fu_header & 0x80 != 0 {
            self.fu_buffer.clear();
            self.fu_buffer.push((payload[0] & 0x81) | ((fu_header & 0x3F) << 1));
            self.fu_buffer.push(payload[1]);
            self.fu_buffer.extend_from_slice(fragment);
            self.fu_active = true;
        } else if self.fu_active {
            self.fu_buffer.extend_from_slice(fragment);
        } else {
            return;
        }
        if fu_header & 0x40 != 0 && self.fu_active {
            let nal = std::mem::take(&mut self.fu_buffer);
            self.fu_active = false;
            self.emit_nal(&nal);
        }
    }

    /// Caches parameter sets and re-injects them once before each key frame.
    fn emit_nal(&mut self, nal: &[u8]) {
        if nal.len() < 2 {
            return;
        }
        let t = hevc_nal_type(nal[0]);
        match t {
            32 => self.vps = Some(nal.to_vec()),
            33 => {
                self.geometry = parse_hevc_sps_dimensions_and_trim(nal);
                self.sps = Some(nal.to_vec());
            }
            34 => self.pps = Some(nal.to_vec()),
            _ => {}
        }
        if (32..=34).contains(&t) {
            self.params_emitted_since_irap = true;
        }
        if hevc_is_irap(t) {
            self.au_has_irap = true;
            if !self.params_emitted_since_irap {
                for set in [self.vps.clone(), self.sps.clone(), self.pps.clone()].into_iter().flatten() {
                    write_annexb(&mut self.out, &set);
                }
                self.params_emitted_since_irap = true;
            }
        }
        if t <= 31 && !hevc_is_irap(t) {
            self.params_emitted_since_irap = false;
        }
        write_annexb(&mut self.out, nal);
    }

    fn reset_fu(&mut self) {
        self.fu_buffer.clear();
        self.fu_active = false;
    }
}

/// RFC 1982 16-bit serial comparison: true if `a` precedes `b`.
fn seq_less_than(a: u16, b: u16) -> bool {
    let diff = b.wrapping_sub(a);
    diff != 0 && diff < 0x8000
}

// ---------------------------------------------------------------------------------------------
// H.264 (RFC 6184) — AirPlay mirroring
// ---------------------------------------------------------------------------------------------

/// `avc1.PPCCLL` codec string from an H.264 SPS NAL.
pub fn h264_codec_string_from_sps(sps_nal: &[u8]) -> Option<String> {
    let p = sps_nal.get(1..4)?;
    Some(format!("avc1.{:02X}{:02X}{:02X}", p[0], p[1], p[2]).to_ascii_lowercase())
}

/// `AVCDecoderConfigurationRecord` (`avcC`) with one SPS and one PPS.
pub fn build_avcc_record(sps: &[u8], pps: &[u8]) -> Option<Vec<u8>> {
    let p = sps.get(1..4)?;
    if pps.is_empty() {
        return None;
    }
    let mut out = vec![0x01, p[0], p[1], p[2], 0xFF, 0xE1];
    out.extend_from_slice(&u16::try_from(sps.len()).ok()?.to_be_bytes());
    out.extend_from_slice(sps);
    out.push(1);
    out.extend_from_slice(&u16::try_from(pps.len()).ok()?.to_be_bytes());
    out.extend_from_slice(pps);
    Some(out)
}

/// In-order H.264 RTP depacketizer (single NAL, STAP-A, FU-A).
#[derive(Debug, Default)]
pub struct H264Depacketizer {
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    fu_buffer: Vec<u8>,
    fu_active: bool,
    au_has_params: bool,
    au_has_idr: bool,
    out: Vec<u8>,
}

impl H264Depacketizer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, payload: &[u8], _timestamp: u32, marker: bool) -> Option<VideoFrame> {
        let Some(&hdr) = payload.first() else {
            return None;
        };
        match hdr & 0x1F {
            24 => {
                self.fu_active = false;
                let mut off = 1;
                while off + 2 <= payload.len() {
                    let size = usize::from(u16::from_be_bytes([payload[off], payload[off + 1]]));
                    off += 2;
                    let Some(nal) = payload.get(off..off + size) else {
                        break;
                    };
                    self.emit_nal(nal);
                    off += size;
                }
            }
            28 if payload.len() >= 2 => {
                let fu = payload[1];
                if fu & 0x80 != 0 {
                    self.fu_buffer.clear();
                    self.fu_buffer.push((hdr & 0xE0) | (fu & 0x1F));
                    self.fu_active = true;
                }
                if self.fu_active {
                    self.fu_buffer.extend_from_slice(&payload[2..]);
                    if fu & 0x40 != 0 {
                        let nal = std::mem::take(&mut self.fu_buffer);
                        self.fu_active = false;
                        self.emit_nal(&nal);
                    }
                }
            }
            1..=23 => {
                self.fu_active = false;
                self.emit_nal(payload);
            }
            _ => {}
        }
        if !marker || self.out.is_empty() {
            return None;
        }
        let is_keyframe = std::mem::take(&mut self.au_has_idr);
        self.au_has_params = false;
        Some(VideoFrame { data: std::mem::take(&mut self.out), is_keyframe })
    }

    pub fn codec_string(&self) -> Option<String> {
        h264_codec_string_from_sps(self.sps.as_deref()?)
    }

    pub fn build_avcc(&self) -> Option<Vec<u8>> {
        build_avcc_record(self.sps.as_deref()?, self.pps.as_deref()?)
    }

    fn emit_nal(&mut self, nal: &[u8]) {
        let Some(&hdr) = nal.first() else {
            return;
        };
        match hdr & 0x1F {
            7 => {
                self.sps = Some(nal.to_vec());
                self.au_has_params = true;
            }
            8 => {
                self.pps = Some(nal.to_vec());
                self.au_has_params = true;
            }
            5 => {
                self.au_has_idr = true;
                if !self.au_has_params {
                    for set in [self.sps.clone(), self.pps.clone()].into_iter().flatten() {
                        write_annexb(&mut self.out, &set);
                    }
                    self.au_has_params = true;
                }
            }
            _ => {}
        }
        write_annexb(&mut self.out, nal);
    }
}

// ---------------------------------------------------------------------------------------------
// RTCP
// ---------------------------------------------------------------------------------------------

/// `(sender SSRC, middle 32 bits of NTP)` from the first Sender Report in a compound packet.
pub fn parse_rtcp_sender_report(buf: &[u8]) -> Option<(u32, u32)> {
    SenderReport::parse_first(buf).map(|sr| (sr.ssrc, sr.ntp_middle))
}

/// Compound PLI + FIR keyframe request (32 bytes).
pub fn build_rtcp_pli_fir(our_ssrc: u32, media_ssrc: u32, fir_seq: u8) -> Vec<u8> {
    let mut p = build_pli(our_ssrc, media_ssrc);
    p.extend_from_slice(&build_fir(our_ssrc, media_ssrc, fir_seq));
    p
}

/// Compound RR (one block for `media_ssrc`) + SDES(CNAME).
pub fn build_rtcp_receiver_report_sdes(our_ssrc: u32, media_ssrc: u32, highest_seq: u32, cname: &str) -> Vec<u8> {
    let block = ReportBlock { source_ssrc: media_ssrc, highest_seq, ..ReportBlock::default() };
    build_liveness(our_ssrc, cname, &[block])
}

/// Compound RR + SDES, plus a REMB (draft-alvestrand-rmcat-remb) when `remb_bps > 0`.
pub fn build_rtcp_rr_sdes_remb(our_ssrc: u32, block: ReportBlock, cname: &str, remb_bps: u64) -> Vec<u8> {
    let mut p = build_liveness(our_ssrc, cname, &[block]);
    if remb_bps > 0 {
        let mut exp = 0u32;
        let mut mantissa = remb_bps;
        while mantissa > 0x3_FFFF {
            mantissa >>= 1;
            exp += 1;
        }
        let start = p.len();
        p.extend_from_slice(&[0x80 | 15, 206, 0, 0]);
        p.extend_from_slice(&our_ssrc.to_be_bytes());
        p.extend_from_slice(&0u32.to_be_bytes());
        p.extend_from_slice(b"REMB");
        p.push(1);
        let br = (exp << 18) | mantissa as u32;
        p.extend_from_slice(&br.to_be_bytes()[1..]);
        p.extend_from_slice(&block.source_ssrc.to_be_bytes());
        let words = ((p.len() - start) / 4 - 1) as u16;
        p[start + 2..start + 4].copy_from_slice(&words.to_be_bytes());
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_handles_3_and_4_byte_start_codes() {
        let data = [0, 0, 0, 1, 0x40, 0x01, 0, 0, 1, 0x42, 0x01, 0xAA, 0, 0, 0, 1, 0x26];
        let nalus = split_annexb_nalus(&data);
        assert_eq!(nalus, vec![&[0x40, 0x01][..], &[0x42, 0x01, 0xAA][..], &[0x26][..]]);
        assert!(split_annexb_nalus(&[1, 2, 3]).is_empty());
    }

    #[test]
    fn reorders_rtp_by_sequence() {
        let mut d = HevcDepacketizer::new();
        d.push_rtp(10, 1, &[0x02, 0x01, 0xAA]);
        d.push_rtp(12, 1, &[0x02, 0x01, 0xCC]);
        d.push_rtp(11, 1, &[0x02, 0x01, 0xBB]);
        let out = d.take_output();
        let bodies: Vec<u8> = split_annexb_nalus(&out).iter().map(|n| n[2]).collect();
        assert_eq!(bodies, vec![0xAA, 0xBB, 0xCC]);
    }

    #[test]
    fn remb_block_is_well_formed() {
        let pkt = build_rtcp_rr_sdes_remb(1, ReportBlock::default(), "", 50_000_000);
        let remb = &pkt[44..];
        assert_eq!(remb.len(), 24);
        assert_eq!(&remb[..2], &[0x8F, 206]);
        assert_eq!(u16::from_be_bytes([remb[2], remb[3]]), 5);
        let br = u32::from_be_bytes([0, remb[17], remb[18], remb[19]]);
        assert_eq!(u64::from(br & 0x3_FFFF) << (br >> 18), 50_000_000 & !((1 << (br >> 18)) - 1));
    }

    #[test]
    fn malformed_payloads_do_not_panic() {
        let mut avc = H264Depacketizer::new();
        assert!(avc.push(&[24, 0, 0, 0, 0], 0, true).is_none()); // STAP-A with zero-length NALs
        assert!(avc.push(&[28], 0, true).is_none()); // truncated FU-A
        let mut hevc = HevcDepacketizer::new();
        assert!(hevc.push(&[0x60, 0x01, 0, 0, 0, 5, 0x40], 0, true).is_none()); // AP size overrun
        assert!(hevc.push(&[0x62, 0x01], 0, true).is_none()); // truncated FU
        assert!(parse_hevc_sps_dimensions_and_trim(&[0x42, 0x01, 0xFF, 0xFF, 0xFF]).is_none());
    }

    #[test]
    fn rejects_non_sps_nal() {
        assert!(parse_hevc_sps_dimensions_and_trim(&[0x40, 0x01, 0x00]).is_none());
        assert!(hevc_codec_string_from_sps(&[]).is_none());
    }
}
