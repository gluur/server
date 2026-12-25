//! From nanokvm-libkvm (MIT, see LICENSE-MIT); changed for Gluur: macroblocks that continue their neighbour are predicted.
//!
//! Minimal H.264 encoder written from ITU-T H.264 (Constrained Baseline,
//! CAVLC, 4:2:0, 8 bit, one slice per picture, no B pictures).
//!
//! It is deliberately simple and lossless-ish in structure:
//!
//! * Pictures are made of `I_PCM` macroblocks (clause 7.3.5,
//!   mb_type 25 in I slices): raw samples, no prediction, no transform.
//! * P pictures use `P_Skip` for every macroblock that is identical to the
//!   same macroblock of the previous picture, and `I_PCM` (mb_type 30 in P
//!   slices, i.e. 5 + 25) for every changed macroblock. Skipped macroblocks
//!   are run-length coded with `mb_skip_run`. Because the only inter
//!   macroblocks are P_Skip with zero motion everywhere, the predicted
//!   motion vector is always zero (clause 8.4.1.1) and a skipped macroblock
//!   is an exact copy of the co-located reference macroblock.
//! * The decoded picture therefore equals the source picture exactly, so the
//!   encoder can keep the source as its reference without a reconstruction
//!   loop.
//! * The deblocking filter is disabled in every slice header
//!   (`disable_deblocking_filter_idc = 1`).
//! * `pic_order_cnt_type` is 2 (output order = decoding order), every
//!   picture is a reference picture, `max_num_ref_frames` is 1.
//! * Heights that are not a multiple of 16 are coded padded (edge rows
//!   replicated) and cropped through the SPS (`frame_cropping`), e.g. 1080
//!   is coded as 1088.
//!
//! Output is an Annex-B byte stream with 4-byte start codes. The encoder
//! ignores any bit rate target: the stream size follows from picture
//! content only.

use super::bitwriter::{BitWriter, write_nal};
use super::yuv::Yuv420;

const NAL_SLICE: u8 = 1;
const NAL_IDR: u8 = 5;
const NAL_SPS: u8 = 7;
const NAL_PPS: u8 = 8;

/// `log2_max_frame_num_minus4` written into the SPS: frame_num has 8 bits.
const LOG2_MAX_FRAME_NUM: u32 = 8;

/// Encoder for one stream (fixed picture size and frame rate).
#[derive(Debug)]
pub struct H264Encoder {
    width: usize,
    height: usize,
    mb_w: usize,
    mb_h: usize,
    sps: Vec<u8>,
    pps: Vec<u8>,
    /// Previous picture as coded (padded to whole macroblocks).
    prev: Coded,
    cur: Coded,
    have_prev: bool,
    frame_num: u32,
    idr_pic_id: u32,
    /// Coefficients per block of each macroblock of this slice, as clause 9.2.1 counts them: 16 for `I_PCM`, else 0.
    coeffs: Vec<u8>,
}

/// A macroblock-aligned picture.
#[derive(Debug)]
struct Coded {
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
    y_stride: usize,
    c_stride: usize,
}

impl Coded {
    fn new(mb_w: usize, mb_h: usize) -> Coded {
        Coded {
            y: vec![0; mb_w * mb_h * 256],
            u: vec![0; mb_w * mb_h * 64],
            v: vec![0; mb_w * mb_h * 64],
            y_stride: mb_w * 16,
            c_stride: mb_w * 8,
        }
    }

    /// Copy `src` in, replicating the last row/column into the padding.
    /// Samples are clamped to >= 1 so that PCM data never contains a zero
    /// sample (older editions of the spec forbid that).
    fn load(&mut self, src: &Yuv420) {
        Self::load_plane(&mut self.y, self.y_stride, &src.y, src.width, src.height);
        let (cw, ch) = (src.chroma_width(), src.chroma_height());
        let c_stride = self.c_stride;
        Self::load_plane(&mut self.u, c_stride, &src.u, cw, ch);
        Self::load_plane(&mut self.v, c_stride, &src.v, cw, ch);
    }

    fn load_plane(dst: &mut [u8], dst_stride: usize, src: &[u8], w: usize, h: usize) {
        let dst_h = dst.len() / dst_stride;
        for row in 0..dst_h {
            let sr = row.min(h - 1);
            let (head, tail) = dst[row * dst_stride..(row + 1) * dst_stride].split_at_mut(w);
            for (d, &s) in head.iter_mut().zip(&src[sr * w..sr * w + w]) {
                *d = s.max(1);
            }
            let last = head[w - 1];
            tail.fill(last);
        }
    }
}

impl H264Encoder {
    /// `width`/`height` must be even and non-zero; `fps` is written to the
    /// VUI timing info only.
    pub fn new(width: usize, height: usize, fps: u32) -> H264Encoder {
        assert!(width > 0 && height > 0 && width % 2 == 0 && height % 2 == 0);
        let mb_w = width.div_ceil(16);
        let mb_h = height.div_ceil(16);
        let sps = build_sps(width, height, mb_w, mb_h, fps.max(1));
        let pps = build_pps();
        H264Encoder {
            width,
            height,
            mb_w,
            mb_h,
            sps,
            pps,
            prev: Coded::new(mb_w, mb_h),
            cur: Coded::new(mb_w, mb_h),
            have_prev: false,
            frame_num: 0,
            idr_pic_id: 0,
            coeffs: vec![0; mb_w * mb_h],
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    /// Encode one picture as one access unit. With `idr` (or when there is
    /// no previous picture) the unit is `SPS PPS IDR-slice`, otherwise a
    /// single non-IDR P slice. Returns the Annex-B bytes and whether the unit
    /// is an IDR.
    pub fn encode(&mut self, frame: &Yuv420, idr: bool) -> (Vec<u8>, bool) {
        assert_eq!((frame.width, frame.height), (self.width, self.height));
        let idr = idr || !self.have_prev;
        self.cur.load(frame);
        let mut out;
        if idr {
            self.frame_num = 0;
            self.idr_pic_id = (self.idr_pic_id + 1) & 0xffff;
            let mut rbsp = BitWriter::with_capacity(self.mb_w * self.mb_h * 385 + 64);
            self.slice_header(&mut rbsp, true);
            self.write_i_slice_data(&mut rbsp);
            rbsp.put_trailing_bits();
            let bytes = rbsp.into_bytes();
            out = Vec::with_capacity(bytes.len() + bytes.len() / 200 + 128);
            write_nal(&mut out, 3, NAL_SPS, &self.sps);
            write_nal(&mut out, 3, NAL_PPS, &self.pps);
            write_nal(&mut out, 3, NAL_IDR, &bytes);
        } else {
            self.frame_num = (self.frame_num + 1) & ((1 << LOG2_MAX_FRAME_NUM) - 1);
            let mut rbsp = BitWriter::with_capacity(4096);
            self.slice_header(&mut rbsp, false);
            self.write_p_slice_data(&mut rbsp);
            rbsp.put_trailing_bits();
            let bytes = rbsp.into_bytes();
            out = Vec::with_capacity(bytes.len() + bytes.len() / 200 + 16);
            write_nal(&mut out, 2, NAL_SLICE, &bytes);
        }
        std::mem::swap(&mut self.prev, &mut self.cur);
        self.have_prev = true;
        (out, idr)
    }

    /// slice_header() (clause 7.3.3) for the single slice of a picture.
    fn slice_header(&self, w: &mut BitWriter, idr: bool) {
        w.put_ue(0); // first_mb_in_slice
        w.put_ue(if idr { 7 } else { 5 }); // slice_type: I / P, all slices alike
        w.put_ue(0); // pic_parameter_set_id
        w.put_bits(LOG2_MAX_FRAME_NUM, self.frame_num); // frame_num
        if idr {
            w.put_ue(self.idr_pic_id); // idr_pic_id
        }
        // pic_order_cnt_type == 2: nothing here.
        if !idr {
            w.put_bit(false); // num_ref_idx_active_override_flag
            w.put_bit(false); // ref_pic_list_modification_flag_l0
        }
        // dec_ref_pic_marking() (nal_ref_idc != 0)
        if idr {
            w.put_bit(false); // no_output_of_prior_pics_flag
            w.put_bit(false); // long_term_reference_flag
        } else {
            w.put_bit(false); // adaptive_ref_pic_marking_mode_flag
        }
        w.put_se(0); // slice_qp_delta
        w.put_ue(1); // disable_deblocking_filter_idc: filter off
    }

    /// I slice data.
    fn write_i_slice_data(&mut self, w: &mut BitWriter) {
        self.coeffs.fill(0);
        for mby in 0..self.mb_h {
            for mbx in 0..self.mb_w {
                self.write_intra(w, mbx, mby, 0);
            }
        }
    }

    /// One intra macroblock. If it exactly continues the pixels to its left or above it, it is `I_16x16` with that
    /// prediction and no residual (a few bits), otherwise `I_PCM`. `base` is 0 in I slices and 5 in P slices (Table 7-13).
    fn write_intra(&mut self, w: &mut BitWriter, mbx: usize, mby: usize, base: u32) {
        let c = &self.cur;
        let luma = predict(&c.y, c.y_stride, mbx, mby, 16);
        let chroma = match (
            predict(&c.u, c.c_stride, mbx, mby, 8),
            predict(&c.v, c.c_stride, mbx, mby, 8),
        ) {
            (Some(u), Some(v)) => {
                if u.0 && v.0 {
                    Some(1) // horizontal
                } else if u.1 && v.1 {
                    Some(2) // vertical
                } else {
                    None
                }
            }
            _ => None,
        };
        let at = mby * self.mb_w + mbx;
        if let (Some(luma), Some(chroma)) = (luma, chroma) {
            // Intra16x16PredMode 1 is horizontal, 0 is vertical; no coefficients at all.
            w.put_ue(base + 1 + u32::from(luma.0)); // mb_type
            w.put_ue(chroma); // intra_chroma_pred_mode
            w.put_se(0); // mb_qp_delta
            // Intra16x16DCLevel: coeff_token for no coefficients (Table 9-5), chosen by the neighbours (clause 9.2.1).
            let left = (mbx > 0).then(|| u32::from(self.coeffs[at - 1]));
            let above = (mby > 0).then(|| u32::from(self.coeffs[at - self.mb_w]));
            let n = match (left, above) {
                (Some(a), Some(b)) => (a + b).div_ceil(2),
                (Some(n), None) | (None, Some(n)) => n,
                (None, None) => 0,
            };
            match n {
                0..=1 => w.put_bits(1, 0b1),
                2..=3 => w.put_bits(2, 0b11),
                4..=7 => w.put_bits(4, 0b1111),
                _ => w.put_bits(6, 0b00_0011),
            }
            self.coeffs[at] = 0;
        } else {
            w.put_ue(base + 25); // mb_type I_PCM
            self.write_pcm(w, mbx, mby);
            self.coeffs[at] = 16;
        }
    }

    /// P slice data: skip runs plus intra macroblocks where something changed.
    fn write_p_slice_data(&mut self, w: &mut BitWriter) {
        self.coeffs.fill(0);
        let mut skip_run = 0u32;
        for mby in 0..self.mb_h {
            for mbx in 0..self.mb_w {
                if self.mb_unchanged(mbx, mby) {
                    skip_run += 1;
                    continue;
                }
                w.put_ue(skip_run); // mb_skip_run (may be 0)
                skip_run = 0;
                self.write_intra(w, mbx, mby, 5);
            }
        }
        if skip_run > 0 {
            // Trailing skipped macroblocks: the slice ends after the run
            // (more_rbsp_data() is false).
            w.put_ue(skip_run);
        }
    }

    fn mb_unchanged(&self, mbx: usize, mby: usize) -> bool {
        let (c, p) = (&self.cur, &self.prev);
        for r in 0..16 {
            let o = (mby * 16 + r) * c.y_stride + mbx * 16;
            if c.y[o..o + 16] != p.y[o..o + 16] {
                return false;
            }
        }
        for r in 0..8 {
            let o = (mby * 8 + r) * c.c_stride + mbx * 8;
            if c.u[o..o + 8] != p.u[o..o + 8] || c.v[o..o + 8] != p.v[o..o + 8] {
                return false;
            }
        }
        true
    }

    /// pcm_alignment_zero_bit + pcm_sample_luma[256] + two chroma blocks of 64.
    fn write_pcm(&self, w: &mut BitWriter, mbx: usize, mby: usize) {
        w.align_zero();
        let c = &self.cur;
        for r in 0..16 {
            let o = (mby * 16 + r) * c.y_stride + mbx * 16;
            w.put_bytes(&c.y[o..o + 16]);
        }
        for plane in [&c.u, &c.v] {
            for r in 0..8 {
                let o = (mby * 8 + r) * c.c_stride + mbx * 8;
                w.put_bytes(&plane[o..o + 8]);
            }
        }
    }
}

/// Whether a block of `n` by `n` samples repeats the column to its left, and the row above it. `None` if neither.
fn predict(plane: &[u8], stride: usize, mbx: usize, mby: usize, n: usize) -> Option<(bool, bool)> {
    let at = mby * n * stride + mbx * n;
    let mut rows = (0..n).map(|r| at + r * stride);
    let left = mbx > 0
        && rows
            .clone()
            .all(|o| plane[o..o + n].iter().all(|s| *s == plane[o - 1]));
    let above = mby > 0 && rows.all(|o| plane[o..o + n] == plane[at - stride..at - stride + n]);
    (left || above).then_some((left, above))
}

/// Smallest level (level_idc) whose frame size and macroblock rate limits
/// (Table A-1) admit the stream.
fn level_idc(mbs: usize, fps: u32) -> u8 {
    // (level_idc, MaxFS, MaxMBPS)
    const LEVELS: [(u8, usize, u64); 11] = [
        (30, 1620, 40_500),
        (31, 3600, 108_000),
        (32, 5120, 216_000),
        (40, 8192, 245_760),
        (42, 8704, 522_240),
        (50, 22_080, 589_824),
        (51, 36_864, 983_040),
        (52, 36_864, 2_073_600),
        (60, 139_264, 4_177_920),
        (61, 139_264, 8_355_840),
        (62, 139_264, 16_711_680),
    ];
    let rate = mbs as u64 * u64::from(fps);
    LEVELS
        .iter()
        .find(|&&(_, fs, mbps)| mbs <= fs && rate <= mbps)
        .map_or(62, |l| l.0)
}

/// Sequence parameter set RBSP (clause 7.3.2.1.1) with VUI.
fn build_sps(width: usize, height: usize, mb_w: usize, mb_h: usize, fps: u32) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.put_bits(8, 66); // profile_idc: Baseline
    w.put_bits(8, 0xC0); // constraint_set0 + constraint_set1 (Constrained Baseline), reserved zeros
    w.put_bits(8, u32::from(level_idc(mb_w * mb_h, fps)));
    w.put_ue(0); // seq_parameter_set_id
    w.put_ue(LOG2_MAX_FRAME_NUM - 4); // log2_max_frame_num_minus4
    w.put_ue(2); // pic_order_cnt_type
    w.put_ue(1); // max_num_ref_frames
    w.put_bit(false); // gaps_in_frame_num_value_allowed_flag
    w.put_ue(mb_w as u32 - 1); // pic_width_in_mbs_minus1
    w.put_ue(mb_h as u32 - 1); // pic_height_in_map_units_minus1
    w.put_bit(true); // frame_mbs_only_flag
    w.put_bit(true); // direct_8x8_inference_flag
    let crop_r = (mb_w * 16 - width) / 2; // CropUnitX = 2 for 4:2:0
    let crop_b = (mb_h * 16 - height) / 2; // CropUnitY = 2 (frame_mbs_only)
    if crop_r > 0 || crop_b > 0 {
        w.put_bit(true); // frame_cropping_flag
        w.put_ue(0);
        w.put_ue(crop_r as u32);
        w.put_ue(0);
        w.put_ue(crop_b as u32);
    } else {
        w.put_bit(false);
    }
    // VUI (Annex E)
    w.put_bit(true); // vui_parameters_present_flag
    w.put_bit(false); // aspect_ratio_info_present_flag
    w.put_bit(false); // overscan_info_present_flag
    w.put_bit(true); // video_signal_type_present_flag
    w.put_bits(3, 5); // video_format: unspecified
    w.put_bit(false); // video_full_range_flag: limited range
    w.put_bit(true); // colour_description_present_flag
    w.put_bits(8, 6); // colour_primaries: SMPTE 170M (BT.601)
    w.put_bits(8, 6); // transfer_characteristics
    w.put_bits(8, 6); // matrix_coefficients
    w.put_bit(false); // chroma_loc_info_present_flag
    w.put_bit(true); // timing_info_present_flag
    w.put_bits(32, 1); // num_units_in_tick
    w.put_bits(32, 2 * fps); // time_scale (two ticks per frame)
    w.put_bit(true); // fixed_frame_rate_flag
    w.put_bit(false); // nal_hrd_parameters_present_flag
    w.put_bit(false); // vcl_hrd_parameters_present_flag
    w.put_bit(false); // pic_struct_present_flag
    w.put_bit(true); // bitstream_restriction_flag
    w.put_bit(true); // motion_vectors_over_pic_boundaries_flag
    w.put_ue(0); // max_bytes_per_pic_denom
    w.put_ue(0); // max_bits_per_mb_denom
    w.put_ue(15); // log2_max_mv_length_horizontal
    w.put_ue(15); // log2_max_mv_length_vertical
    w.put_ue(0); // max_num_reorder_frames
    w.put_ue(1); // max_dec_frame_buffering
    w.put_trailing_bits();
    w.into_bytes()
}

/// Picture parameter set RBSP (clause 7.3.2.2).
fn build_pps() -> Vec<u8> {
    let mut w = BitWriter::new();
    w.put_ue(0); // pic_parameter_set_id
    w.put_ue(0); // seq_parameter_set_id
    w.put_bit(false); // entropy_coding_mode_flag: CAVLC
    w.put_bit(false); // bottom_field_pic_order_in_frame_present_flag
    w.put_ue(0); // num_slice_groups_minus1
    w.put_ue(0); // num_ref_idx_l0_default_active_minus1
    w.put_ue(0); // num_ref_idx_l1_default_active_minus1
    w.put_bit(false); // weighted_pred_flag
    w.put_bits(2, 0); // weighted_bipred_idc
    w.put_se(0); // pic_init_qp_minus26
    w.put_se(0); // pic_init_qs_minus26
    w.put_se(0); // chroma_qp_index_offset
    w.put_bit(true); // deblocking_filter_control_present_flag
    w.put_bit(false); // constrained_intra_pred_flag
    w.put_bit(false); // redundant_pic_cnt_present_flag
    w.put_trailing_bits();
    w.into_bytes()
}

/// Split an Annex-B stream into `(nal_unit_type, nal bytes including header)`.
/// Used by tests.
#[cfg(test)]
fn split_annexb(data: &[u8]) -> Vec<(u8, &[u8])> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (n, &s) in starts.iter().enumerate() {
        let mut e = starts.get(n + 1).map_or(data.len(), |&next| next - 3);
        // Drop the leading zero of a 4-byte start code (and trailing zeros).
        while e > s && data[e - 1] == 0 {
            e -= 1;
        }
        if s < e {
            out.push((data[s] & 0x1f, &data[s..e]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nal_types(au: &[u8]) -> Vec<u8> {
        split_annexb(au).iter().map(|n| n.0).collect()
    }

    fn noise(w: usize, h: usize, seed: u32) -> Yuv420 {
        let mut p = Yuv420::new(w, h);
        let mut x = seed;
        for v in p.y.iter_mut().chain(&mut p.u).chain(&mut p.v) {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *v = (x >> 24) as u8 | 1;
        }
        p
    }

    #[test]
    fn units_have_the_right_parts() {
        let mut e = H264Encoder::new(64, 48, 30);
        // The first picture is complete, also when that was not asked.
        let (au, idr) = e.encode(&noise(64, 48, 1), false);
        assert!(idr);
        assert_eq!(nal_types(&au), [7, 8, 5]);
        let (au, idr) = e.encode(&noise(64, 48, 2), false);
        assert!(!idr);
        assert_eq!(nal_types(&au), [1]);
        let (au, idr) = e.encode(&noise(64, 48, 2), true);
        assert!(idr);
        assert_eq!(nal_types(&au), [7, 8, 5]);
    }

    #[test]
    fn flat_and_unchanged_areas_are_small() {
        let mut p = Yuv420::new(1280, 720);
        p.fill_rect(320, 160, 640, 320, (90, 100, 160));
        let mut e = H264Encoder::new(1280, 720, 30);
        let (full, _) = e.encode(&p, true);
        assert!(full.len() < 60_000, "{} bytes", full.len());
        let (same, _) = e.encode(&p, false);
        assert!(same.len() < 20, "{} bytes", same.len());
    }

    #[test]
    fn sps_signals_cropping_for_1080() {
        let sps = build_sps(1920, 1080, 120, 68, 30);
        assert_eq!(&sps[..3], &[66, 0xC0, 40]);
        assert_eq!(build_sps(1920, 1080, 120, 68, 60)[2], 42);
    }
}
