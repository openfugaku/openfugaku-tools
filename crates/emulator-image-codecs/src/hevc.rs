//! A small, deterministic HEVC (H.265) codec for emulated camera movies: 10-bit 4:2:0 (Main 10)
//! and 4:2:2 (Main 4:2:2 10). No guest memory, clocks or device effects.
//!
//! Every picture is an IDR picture of 16x16 coding units, each with one 16x16 luma transform
//! block, one (4:2:0) or two (4:2:2) 8x8 ones in each chroma plane and one of four intra modes
//! (planar, DC, horizontal, vertical). One quantiser per picture follows the size a picture
//! should have. There is no loop filter, so a small target shows its blocks, but any HEVC
//! decoder plays the stream. The encoder takes 8-bit samples; the coded ones are four times
//! as large.
//!
//! Stream layout (ITU-T H.265 sections 7.3 and 9.3):
//! - VPS, SPS and PPS before the first picture and every `parameter_interval`
//!   pictures after it.
//! - One IDR_W_RADL slice segment per picture. CTB, CB and luma transform blocks 16x16, no
//!   PCM, no SAO, deblocking disabled.
//! - Pictures whose size is not a multiple of 16 are padded by edge
//!   replication and cropped back with the conformance window.
//!
//! [`IntraDecoder`] reads these streams back, and no others. The slice data is described once
//! ([`coding_unit`]), over [`Bins`] that are either written or read.
use rusty_h264_common::cabac_tables::{RANGE_LPS, STATE_TRANS};

pub const NAL_VPS: u8 = 32;
pub const NAL_SPS: u8 = 33;
pub const NAL_PPS: u8 = 34;
/// IDR_W_RADL: the X-T5 driver accepts VCL types 0, 1, 19 and 21 only (0x13d178c).
pub const NAL_IDR_W_RADL: u8 = 19;

const CTB: usize = 16;
/// The largest and the middle value of a 10-bit sample.
const MAX_SAMPLE: i32 = 1023;
const MID_SAMPLE: u16 = 512;
/// `init_qp_minus26` is 0: slices give their quantiser as the difference to this one.
const INIT_QP: i32 = 26;
/// The finest quantiser the encoder uses, and that of its first picture.
const FINEST_QP: u8 = 16;
const FIRST_QP: u8 = 24;
const COARSEST_QP: u8 = 51;

/// The chroma format; both have half as many chroma samples as luma samples in a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chroma {
    /// 4:2:0: a chroma line for two luma lines.
    HalfLines,
    /// 4:2:2: a chroma line for each luma line.
    AllLines,
}

impl Chroma {
    /// The lines of each chroma plane of a picture with `height` luma lines.
    pub fn lines(self, height: usize) -> usize {
        height * self.parts() / 2
    }
    /// The 8x8 chroma blocks of one plane in a coding unit, one above the other.
    fn parts(self) -> usize {
        match self {
            Self::HalfLines => 1,
            Self::AllLines => 2,
        }
    }
    /// The transform blocks of a coding unit in coding order: the number, plane (0 luma, 1 Cb,
    /// 2 Cr) and part of each.
    fn blocks(self) -> impl Iterator<Item = (usize, usize, usize)> {
        [(0, 0), (1, 0), (1, 1), (2, 0), (2, 1)]
            .into_iter()
            .enumerate()
            .map(|(block, (plane, part))| (block, plane, part))
            .filter(move |(_, _, part)| *part < self.parts())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntraConfig {
    pub width: usize,
    pub height: usize,
    pub chroma: Chroma,
    /// `general_level_idc` (30 x level, for example 123 for level 4.1).
    pub level_idc: u8,
    /// Parameter sets precede picture 0 and every picture whose index is a
    /// multiple of this value.
    pub parameter_interval: u32,
    /// The size a coded picture should have. A slice is at most a quarter larger, unless the
    /// coarsest quantiser does not reach that.
    pub picture_bytes: usize,
}

impl IntraConfig {
    pub fn validate(self) -> Result<(), String> {
        if !(16..=8192).contains(&self.width)
            || !(16..=4352).contains(&self.height)
            || !self.width.is_multiple_of(2)
            || !self.height.is_multiple_of(2)
            || self.level_idc == 0
            || self.parameter_interval == 0
            || self.picture_bytes == 0
        {
            return Err(format!(
                "HEVC requires an even picture of 16..8192 x 16..4352, a level and a size to code \
                 it to: {self:?}"
            ));
        }
        Ok(())
    }
    fn coded(self) -> (usize, usize) {
        (
            self.width.next_multiple_of(CTB),
            self.height.next_multiple_of(CTB),
        )
    }
    /// The width, height and first sample of each plane in a tight planar picture.
    fn planes(self) -> [(usize, usize, usize); 3] {
        let (luma, half) = (self.width * self.height, self.width / 2);
        let lines = self.chroma.lines(self.height);
        [
            (self.width, self.height, 0),
            (half, lines, luma),
            (half, lines, luma + half * lines),
        ]
    }
    /// The samples of a picture: tight Y, Cb and Cr planes.
    pub fn samples(self) -> usize {
        self.width * (self.height + self.chroma.lines(self.height))
    }
}

pub struct IntraEncoder {
    config: IntraConfig,
    pictures: u64,
    qp: u8,
}

impl IntraEncoder {
    pub fn new(config: IntraConfig) -> Result<Self, String> {
        config.validate()?;
        Ok(Self {
            config,
            pictures: 0,
            qp: FIRST_QP,
        })
    }
    pub fn config(&self) -> IntraConfig {
        self.config
    }
    /// The next picture starts with the parameter sets.
    pub fn request_keyframe(&mut self) {
        self.pictures = 0;
    }

    /// Code one picture of tight planes of 8-bit samples as an Annex B access unit (4-byte
    /// start codes).
    pub fn encode(&mut self, frame: &[u8]) -> Result<Vec<u8>, String> {
        let picture_bytes = self.config.picture_bytes;
        if frame.len() != self.config.samples() {
            return Err("HEVC planar input size differs".into());
        }
        let source = Picture::from_planes(self.config, frame);
        let mut slice = source.slice(self.qp);
        while slice.len() > picture_bytes + picture_bytes / 4 && self.qp < COARSEST_QP {
            // A step of the quantiser scale is a factor of 2^(1/6), about 9/8.
            let mut size = slice.len();
            while size > picture_bytes && self.qp < COARSEST_QP {
                size = size * 8 / 9;
                self.qp += 1;
            }
            slice = source.slice(self.qp);
        }
        let mut out = Vec::with_capacity(slice.len() + slice.len() / 64 + 256);
        if self
            .pictures
            .is_multiple_of(u64::from(self.config.parameter_interval))
        {
            for (kind, payload) in [
                (NAL_VPS, self.config.vps()),
                (NAL_SPS, self.config.sps()),
                (NAL_PPS, self.config.pps()),
            ] {
                push_nal(&mut out, kind, &payload);
            }
        }
        push_nal(&mut out, NAL_IDR_W_RADL, &slice);
        self.pictures += 1;
        // The next picture, probably like this one.
        if slice.len() > picture_bytes {
            self.qp = (self.qp + 1).min(COARSEST_QP);
        } else if slice.len() < picture_bytes / 4 * 3 {
            self.qp = (self.qp - 1).max(FINEST_QP);
        }
        Ok(out)
    }
}

/// Decodes the access units of an [`IntraEncoder`] stream and refuses every other HEVC stream.
#[derive(Default)]
pub struct IntraDecoder {
    /// From the last SPS; the parameter interval and the coded size are not in the stream.
    config: Option<IntraConfig>,
}

impl IntraDecoder {
    /// Decode one Annex B access unit to tight planes of 10-bit samples, with their size and
    /// format. The parameter sets of a unit also apply to the units after it.
    pub fn decode(&mut self, unit: &[u8]) -> Result<(IntraConfig, Vec<u16>), String> {
        let refused = |what: &str| {
            format!(
                "{what} is not of the emulator's own HEVC encoder; a general HEVC decode is not modelled"
            )
        };
        let mut picture = None;
        for nal in nal_units(unit) {
            let kind = nal[0] >> 1 & 63;
            let payload = unescaped(nal.get(2..).unwrap_or_default());
            // The VPS comes before the SPS it belongs to and only repeats its level.
            if kind == NAL_VPS {
                continue;
            }
            if kind == NAL_SPS {
                self.config = sps_config(&payload);
            }
            let config = match self.config {
                Some(config) => config,
                None if kind == NAL_SPS => return Err(refused("the SPS")),
                None => return Err("an HEVC unit before the first SPS".into()),
            };
            match kind {
                NAL_SPS => {}
                NAL_PPS if payload == config.pps() => {}
                NAL_IDR_W_RADL => {
                    let decoded = Picture::from_slice(config, &payload)
                        .ok_or_else(|| refused("the slice"))?;
                    picture = Some((config, decoded.planes(config)));
                }
                kind => return Err(refused(&format!("NAL type {kind}"))),
            }
        }
        picture.ok_or_else(|| "an HEVC unit without a slice".into())
    }
}

/// The parameter sets.
impl IntraConfig {
    fn profile_tier_level(&self, w: &mut Bits) {
        w.put(0, 2); // general_profile_space
        w.put(0, 1); // general_tier_flag (Main tier)
        // Main 10 or, for 4:2:2, a format range extensions profile.
        let profile = match self.chroma {
            Chroma::HalfLines => 2,
            Chroma::AllLines => 4,
        };
        w.put(profile, 5); // general_profile_idc
        w.put(1 << (31 - profile), 32); // general_profile_compatibility_flag[profile]
        w.put(1, 1); // general_progressive_source_flag
        w.put(0, 1); // general_interlaced_source_flag
        w.put(0, 1); // general_non_packed_constraint_flag
        w.put(1, 1); // general_frame_only_constraint_flag
        // The constraint flags that make it Main 4:2:2 10 (Table A.2): at most 12 and 10 bits,
        // at most 4:2:2, and the lower bit rate. All are reserved zeros in Main 10.
        w.put(if profile == 4 { 0b1_1010_0001 } else { 0 }, 9);
        w.put(0, 32);
        w.put(0, 2); // general_reserved_zero_34bits
        w.put(0, 1); // general_inbld_flag / reserved
        w.put(u32::from(self.level_idc), 8);
    }

    fn vps(&self) -> Vec<u8> {
        let mut w = Bits::default();
        w.put(0, 4); // vps_video_parameter_set_id
        w.put(1, 1); // vps_base_layer_internal_flag
        w.put(1, 1); // vps_base_layer_available_flag
        w.put(0, 6); // vps_max_layers_minus1
        w.put(0, 3); // vps_max_sub_layers_minus1
        w.put(1, 1); // vps_temporal_id_nesting_flag
        w.put(0xffff, 16); // vps_reserved_0xffff_16bits
        self.profile_tier_level(&mut w);
        w.put(1, 1); // vps_sub_layer_ordering_info_present_flag
        w.ue(0); // vps_max_dec_pic_buffering_minus1
        w.ue(0); // vps_max_num_reorder_pics
        w.ue(0); // vps_max_latency_increase_plus1
        w.put(0, 6); // vps_max_layer_id
        w.ue(0); // vps_num_layer_sets_minus1
        w.put(0, 1); // vps_timing_info_present_flag
        w.put(0, 1); // vps_extension_flag
        w.trailing();
        w.bytes
    }

    fn sps(&self) -> Vec<u8> {
        let (coded_w, coded_h) = self.coded();
        let mut w = Bits::default();
        w.put(0, 4); // sps_video_parameter_set_id
        w.put(0, 3); // sps_max_sub_layers_minus1
        w.put(1, 1); // sps_temporal_id_nesting_flag
        self.profile_tier_level(&mut w);
        w.ue(0); // sps_seq_parameter_set_id
        w.ue(self.chroma.parts() as u32); // chroma_format_idc: 1 is 4:2:0, 2 is 4:2:2
        w.ue(coded_w as u32); // pic_width_in_luma_samples
        w.ue(coded_h as u32); // pic_height_in_luma_samples
        let (crop_w, crop_h) = (coded_w - self.width, coded_h - self.height);
        if crop_w == 0 && crop_h == 0 {
            w.put(0, 1); // conformance_window_flag
        } else {
            w.put(1, 1);
            // In chroma samples.
            w.ue(0); // conf_win_left_offset
            w.ue((crop_w / 2) as u32); // conf_win_right_offset
            w.ue(0); // conf_win_top_offset
            w.ue(self.chroma.lines(crop_h) as u32); // conf_win_bottom_offset
        }
        w.ue(2); // bit_depth_luma_minus8
        w.ue(2); // bit_depth_chroma_minus8
        w.ue(4); // log2_max_pic_order_cnt_lsb_minus4
        w.put(1, 1); // sps_sub_layer_ordering_info_present_flag
        w.ue(0); // sps_max_dec_pic_buffering_minus1
        w.ue(0); // sps_max_num_reorder_pics
        w.ue(0); // sps_max_latency_increase_plus1
        w.ue(1); // log2_min_luma_coding_block_size_minus3 (16x16)
        w.ue(0); // log2_diff_max_min_luma_coding_block_size (CTB 16x16)
        w.ue(0); // log2_min_luma_transform_block_size_minus2 (4x4)
        w.ue(2); // log2_diff_max_min_luma_transform_block_size (16x16)
        w.ue(0); // max_transform_hierarchy_depth_inter
        w.ue(0); // max_transform_hierarchy_depth_intra
        w.put(0, 1); // scaling_list_enabled_flag
        w.put(0, 1); // amp_enabled_flag
        w.put(0, 1); // sample_adaptive_offset_enabled_flag
        w.put(0, 1); // pcm_enabled_flag
        w.ue(0); // num_short_term_ref_pic_sets
        w.put(0, 1); // long_term_ref_pics_present_flag
        w.put(0, 1); // sps_temporal_mvp_enabled_flag
        w.put(0, 1); // strong_intra_smoothing_enabled_flag
        w.put(0, 1); // vui_parameters_present_flag
        w.put(0, 1); // sps_extension_present_flag
        w.trailing();
        w.bytes
    }

    fn pps(&self) -> Vec<u8> {
        let mut w = Bits::default();
        w.ue(0); // pps_pic_parameter_set_id
        w.ue(0); // pps_seq_parameter_set_id
        w.put(0, 1); // dependent_slice_segments_enabled_flag
        w.put(0, 1); // output_flag_present_flag
        w.put(0, 3); // num_extra_slice_header_bits
        w.put(0, 1); // sign_data_hiding_enabled_flag
        w.put(0, 1); // cabac_init_present_flag
        w.ue(0); // num_ref_idx_l0_default_active_minus1
        w.ue(0); // num_ref_idx_l1_default_active_minus1
        w.se(0); // init_qp_minus26
        w.put(0, 1); // constrained_intra_pred_flag
        w.put(0, 1); // transform_skip_enabled_flag
        w.put(0, 1); // cu_qp_delta_enabled_flag
        w.se(0); // pps_cb_qp_offset
        w.se(0); // pps_cr_qp_offset
        w.put(0, 1); // pps_slice_chroma_qp_offsets_present_flag
        w.put(0, 1); // weighted_pred_flag
        w.put(0, 1); // weighted_bipred_flag
        w.put(0, 1); // transquant_bypass_enabled_flag
        w.put(0, 1); // tiles_enabled_flag
        w.put(0, 1); // entropy_coding_sync_enabled_flag
        w.put(0, 1); // pps_loop_filter_across_slices_enabled_flag
        w.put(1, 1); // deblocking_filter_control_present_flag
        w.put(0, 1); // deblocking_filter_override_enabled_flag
        w.put(1, 1); // pps_deblocking_filter_disabled_flag
        w.put(0, 1); // pps_scaling_list_data_present_flag
        w.put(0, 1); // lists_modification_present_flag
        w.ue(0); // log2_parallel_merge_level_minus2
        w.put(0, 1); // slice_segment_header_extension_present_flag
        w.put(0, 1); // pps_extension_present_flag
        w.trailing();
        w.bytes
    }
}

/// The picture size, format and level of an SPS that [`IntraEncoder`] wrote; `None` for another one.
/// Only the fields up to the conformance window are read: the whole SPS is then compared.
fn sps_config(payload: &[u8]) -> Option<IntraConfig> {
    // One byte of ids, then profile_tier_level(), which ends with general_level_idc.
    let level_idc = *payload.get(12)?;
    let mut fields = Fields {
        bytes: payload,
        bit: 13 * 8,
    };
    fields.ue()?; // sps_seq_parameter_set_id
    let chroma = match fields.ue()? {
        1 => Chroma::HalfLines,
        2 => Chroma::AllLines,
        _ => return None,
    };
    let (coded_w, coded_h) = (fields.ue()?, fields.ue()?);
    // Left, right, top and bottom offsets in chroma samples.
    let mut window = [0; 4];
    if fields.bit()? == 1 {
        for offset in &mut window {
            *offset = fields.ue()?;
        }
    }
    let config = IntraConfig {
        width: coded_w.checked_sub(2 * window[1])?,
        height: coded_h.checked_sub(window[3] * 2 / chroma.parts())?,
        chroma,
        level_idc,
        parameter_interval: 1,
        picture_bytes: 1,
    };
    config.validate().ok()?;
    (config.sps() == payload).then_some(config)
}

const PLANAR: u8 = 0;
const DC: u8 = 1;
const HORIZONTAL: u8 = 10;
const VERTICAL: u8 = 26;

/// The width of plane 0 (luma), 1 (Cb) or 2 (Cr) of a coding unit: its transform block.
const fn side(plane: usize) -> usize {
    if plane == 0 { CTB } else { CTB / 2 }
}

/// The samples or levels of one transform block; a chroma block uses the first 64.
type Block<T> = [T; CTB * CTB];

/// The three planes of a picture at its coded size, `columns` x `rows` coding units.
struct Picture {
    chroma: Chroma,
    columns: usize,
    rows: usize,
    planes: [Vec<u16>; 3],
}

/// A transform block of a picture: its plane, the column and row of its coding unit, and which
/// of the unit's blocks in that plane it is.
#[derive(Clone, Copy)]
struct Place {
    plane: usize,
    column: usize,
    row: usize,
    part: usize,
}

impl Picture {
    fn blank(chroma: Chroma, columns: usize, rows: usize) -> Self {
        let plane = |parts| vec![0; columns * rows * parts * CTB * CTB / 4];
        Self {
            chroma,
            columns,
            rows,
            // A luma block has the samples of four chroma ones.
            planes: [plane(4), plane(chroma.parts()), plane(chroma.parts())],
        }
    }

    fn sized(config: IntraConfig) -> Self {
        let (width, height) = config.coded();
        Self::blank(config.chroma, width / CTB, height / CTB)
    }

    /// Tight planes of 8-bit samples with their right and bottom edges replicated to the coded
    /// size.
    fn from_planes(config: IntraConfig, frame: &[u8]) -> Self {
        let mut picture = Self::sized(config);
        for (index, (width, height, at)) in config.planes().into_iter().enumerate() {
            let pitch = picture.columns * side(index);
            for (y, line) in picture.planes[index].chunks_mut(pitch).enumerate() {
                let source = &frame[at + y.min(height - 1) * width..][..width];
                for (sample, eight) in line.iter_mut().zip(source) {
                    *sample = u16::from(*eight) << 2;
                }
                line[width..].fill(u16::from(source[width - 1]) << 2);
            }
        }
        picture
    }

    fn planes(&self, config: IntraConfig) -> Vec<u16> {
        let mut frame = Vec::with_capacity(config.samples());
        for (index, (width, height, _)) in config.planes().into_iter().enumerate() {
            let pitch = self.columns * side(index);
            for line in self.planes[index].chunks(pitch).take(height) {
                frame.extend_from_slice(&line[..width]);
            }
        }
        frame
    }

    /// Code this picture as a slice segment.
    fn slice(&self, qp: u8) -> Vec<u8> {
        let mut w = Bits::default();
        w.put(1, 1); // first_slice_segment_in_pic_flag
        w.put(0, 1); // no_output_of_prior_pics_flag (IRAP)
        w.ue(0); // slice_pic_parameter_set_id
        w.ue(2); // slice_type = I
        w.se(i32::from(qp) - INIT_QP); // slice_qp_delta
        w.trailing(); // byte_alignment()

        let mut bins = Writer::new(&mut w, qp);
        let mut coded = Self::blank(self.chroma, self.columns, self.rows);
        let mut unit = Unit::default();
        for row in 0..self.rows {
            unit.mode = DC;
            for column in 0..self.columns {
                let left = unit.mode;
                self.choose(&mut coded, (column, row), qp, &mut unit);
                coding_unit(&mut bins, &mut unit, left, self.chroma);
                bins.terminate(row + 1 == self.rows && column + 1 == self.columns);
            }
        }
        w.align_zero();
        w.bytes
    }

    /// Choose the intra mode and the levels of a unit of this picture. `coded` holds the units
    /// before it, as a decoder has them, and gets this one.
    fn choose(&self, coded: &mut Self, at: (usize, usize), qp: u8, unit: &mut Unit) {
        let place = |plane, part| Place {
            plane,
            column: at.0,
            row: at.1,
            part,
        };
        let luma = self.block(place(0, 0));
        let near = coded.neighbours(place(0, 0));
        let difference = |mode: &u8| {
            let predicted = predict(&near, 0, *mode);
            let pairs = luma.iter().zip(&predicted);
            pairs.map(|(a, b)| u32::from(a.abs_diff(*b))).sum::<u32>()
        };
        unit.mode = [DC, PLANAR, VERTICAL, HORIZONTAL]
            .into_iter()
            .min_by_key(difference)
            .unwrap_or(DC);
        for (block, plane, part) in self.chroma.blocks() {
            let place = place(plane, part);
            let predicted = predict(&coded.neighbours(place), plane, unit.mode);
            let source = self.block(place);
            let mut difference = [0; CTB * CTB];
            for (d, (a, b)) in difference.iter_mut().zip(source.iter().zip(&predicted)) {
                *d = i32::from(*a) - i32::from(*b);
            }
            let qp = plane_qp(plane, qp, self.chroma);
            unit.levels[block] = quantised(&difference, side(plane), qp);
            coded.put(place, predicted, &unit.levels[block], qp);
        }
    }

    /// Read a slice segment.
    fn from_slice(config: IntraConfig, payload: &[u8]) -> Option<Self> {
        let mut fields = Fields {
            bytes: payload,
            bit: 0,
        };
        if (fields.bit()?, fields.bit()?, fields.ue()?, fields.ue()?) != (1, 0, 0, 2) {
            return None;
        }
        let delta = fields.ue()? as i32;
        let delta = if delta % 2 == 1 {
            delta / 2 + 1
        } else {
            -delta / 2
        };
        let qp = u8::try_from(INIT_QP + delta).ok()?;
        if qp > COARSEST_QP || fields.bit()? != 1 {
            return None;
        }
        while !fields.bit.is_multiple_of(8) {
            if fields.bit()? != 0 {
                return None;
            }
        }
        let mut bins = Reader::new(&payload[fields.bit / 8..], qp);
        let mut picture = Self::sized(config);
        let mut unit = Unit::default();
        for row in 0..picture.rows {
            unit.mode = DC;
            for column in 0..picture.columns {
                let left = unit.mode;
                unit.levels = [[0; CTB * CTB]; 5];
                coding_unit(&mut bins, &mut unit, left, config.chroma)?;
                for (block, plane, part) in config.chroma.blocks() {
                    let place = Place {
                        plane,
                        column,
                        row,
                        part,
                    };
                    let predicted = predict(&picture.neighbours(place), plane, unit.mode);
                    let qp = plane_qp(plane, qp, config.chroma);
                    picture.put(place, predicted, &unit.levels[block], qp);
                }
                let last = row + 1 == picture.rows && column + 1 == picture.columns;
                if bins.terminate(last) != last {
                    return None;
                }
            }
        }
        // The slice ends with the bits the arithmetic decoder has taken.
        (bins.bit.div_ceil(8) == bins.bytes.len()).then_some(picture)
    }

    /// The pitch of a block's plane and the column and line of its first sample.
    fn corner(&self, place: Place) -> (usize, usize, usize) {
        let n = side(place.plane);
        let parts = if place.plane == 0 {
            1
        } else {
            self.chroma.parts()
        };
        (
            self.columns * n,
            place.column * n,
            (place.row * parts + place.part) * n,
        )
    }

    fn block(&self, place: Place) -> Block<u16> {
        let n = side(place.plane);
        let (pitch, x, y) = self.corner(place);
        let mut block = [0; CTB * CTB];
        for (i, line) in block.chunks_mut(n).take(n).enumerate() {
            line.copy_from_slice(&self.planes[place.plane][(y + i) * pitch + x..][..n]);
        }
        block
    }

    /// Store a block: its prediction and what its levels add.
    fn put(&mut self, place: Place, predicted: Block<u16>, levels: &Block<i16>, qp: u32) {
        let n = side(place.plane);
        let (pitch, x, y) = self.corner(place);
        let mut block = predicted;
        if levels[..n * n].iter().any(|level| *level != 0) {
            let difference = residual(levels, n, qp);
            for (sample, d) in block.iter_mut().zip(&difference[..n * n]) {
                *sample = (i32::from(*sample) + d).clamp(0, MAX_SAMPLE) as u16;
            }
        }
        for (i, line) in block.chunks(n).take(n).enumerate() {
            self.planes[place.plane][(y + i) * pitch + x..][..n].copy_from_slice(line);
        }
    }

    /// The reference samples of a block, with the substitution of those that are not decoded
    /// yet or outside the picture (section 8.4.4.2.2).
    fn neighbours(&self, place: Place) -> Neighbours {
        let n = side(place.plane);
        let samples = &self.planes[place.plane];
        let (pitch, x, y) = self.corner(place);
        let (left, above) = (x > 0, y > 0);
        let corner = 2 * n;
        let mut near = [MID_SAMPLE; 4 * CTB + 1];
        if left {
            // Below the unit nothing is decoded yet, but the unit to the left is complete.
            let count = if place.plane != 0 && place.part + 1 < self.chroma.parts() {
                2 * n
            } else {
                n
            };
            for i in 0..count {
                near[corner - 1 - i] = samples[(y + i) * pitch + x - 1];
            }
            let lowest = near[corner - count];
            near[..corner - count].fill(lowest);
        }
        if above {
            let line = &samples[(y - 1) * pitch..][..pitch];
            // To the right of the unit only the row of units above is decoded.
            let count = if place.part == 0 {
                (2 * n).min(pitch - x)
            } else {
                n
            };
            near[corner + 1..][..count].copy_from_slice(&line[x..][..count]);
            near[corner + 1 + count..].fill(line[x + count - 1]);
        }
        match (left, above) {
            (true, true) => near[corner] = samples[(y - 1) * pitch + x - 1],
            (true, false) => {
                let nearest = near[corner - 1];
                near[corner..].fill(nearest);
            }
            (false, true) => {
                let nearest = near[corner + 1];
                near[..=corner].fill(nearest);
            }
            (false, false) => {}
        }
        near
    }
}

/// The reference samples around a block of n x n: the 2n to its left from the lowest up, the
/// corner at 2n, and the 2n above it from left to right.
type Neighbours = [u16; 4 * CTB + 1];

/// The intra prediction of a block (section 8.4.4.2).
fn predict(near: &Neighbours, plane: usize, mode: u8) -> Block<u16> {
    let n = side(plane);
    let luma = plane == 0;
    let corner = 2 * n;
    let mut filtered = *near;
    if luma && mode == PLANAR {
        for i in 1..2 * corner {
            let sum = u32::from(near[i - 1]) + 2 * u32::from(near[i]) + u32::from(near[i + 1]);
            filtered[i] = ((sum + 2) >> 2) as u16;
        }
    }
    let left = |y: usize| i32::from(filtered[corner - 1 - y]);
    let above = |x: usize| i32::from(filtered[corner + 1 + x]);
    let shift = n.ilog2();
    let mean = ((0..n).map(|i| left(i) + above(i)).sum::<i32>() + n as i32) >> (shift + 1);
    let edge = |along: i32, near: i32| {
        (along + ((near - i32::from(filtered[corner])) >> 1)).clamp(0, MAX_SAMPLE)
    };
    let mut block = [0; CTB * CTB];
    for (y, line) in block.chunks_mut(n).take(n).enumerate() {
        for (x, sample) in line.iter_mut().enumerate() {
            let (down, right) = (y as i32 + 1, x as i32 + 1);
            let size = n as i32;
            // The luma edges of the DC, horizontal and vertical modes are smoothed.
            *sample = match mode {
                PLANAR => {
                    let across = (size - right) * left(y) + right * above(n);
                    let along = (size - down) * above(x) + down * left(n);
                    (across + along + size) >> (shift + 1)
                }
                HORIZONTAL if luma && y == 0 => edge(left(0), above(x)),
                HORIZONTAL => left(y),
                VERTICAL if luma && x == 0 => edge(above(0), left(y)),
                VERTICAL => above(x),
                _ if luma && x == 0 && y == 0 => (left(0) + 2 * mean + above(0) + 2) >> 2,
                _ if luma && y == 0 => (above(x) + 3 * mean + 2) >> 2,
                _ if luma && x == 0 => (left(y) + 3 * mean + 2) >> 2,
                _ => mean,
            } as u16;
        }
    }
    block
}

/// The quantiser of a plane: QpC of Table 8-10 for the chroma planes of 4:2:0. The offset for
/// the sample size, 12, is in the shifts of the transforms.
fn plane_qp(plane: usize, qp: u8, chroma: Chroma) -> u32 {
    let qp = u32::from(qp);
    match qp {
        _ if plane == 0 || chroma == Chroma::AllLines => qp,
        0..30 => qp,
        30..44 => [29, 30, 31, 32, 33, 33, 34, 34, 35, 35, 36, 36, 37, 37][qp as usize - 30],
        _ => qp - 6,
    }
}

/// The 16-point transform matrix of section 8.6.4.2, one basis function in a row. The rows of
/// the 8-point one are the first halves of its even rows.
const MATRIX: [[i32; CTB]; CTB] = {
    // 64 sqrt(2) cos(m pi / 32), as the standard rounds it.
    const COSINE: [i32; 17] = [
        64, 90, 89, 87, 83, 80, 75, 70, 64, 57, 50, 43, 36, 25, 18, 9, 0,
    ];
    let mut matrix = [[64; CTB]; CTB];
    let mut k = 1;
    while k < CTB {
        let mut j = 0;
        while j < CTB {
            let angle = k * (2 * j + 1) % 64;
            let angle = if angle > 32 { 64 - angle } else { angle };
            matrix[k][j] = if angle < 16 {
                COSINE[angle]
            } else {
                -COSINE[32 - angle]
            };
            j += 1;
        }
        k += 1;
    }
    matrix
};

/// Transform the difference between a block and its prediction and quantise it.
fn quantised(difference: &Block<i32>, n: usize, qp: u32) -> Block<i16> {
    const SCALE: [u32; 6] = [26214, 23302, 20560, 18396, 16384, 14564];
    let mut levels = [0; CTB * CTB];
    if difference[..n * n].iter().all(|d| *d == 0) {
        return levels;
    }
    let (log2, step) = (n.ilog2(), CTB / n);
    let mut columns = [0; CTB * CTB];
    for (k, out) in columns.chunks_mut(n).take(n).enumerate() {
        for (y, line) in difference.chunks(n).take(n).enumerate() {
            let factor = MATRIX[k * step][y];
            for (sum, d) in out.iter_mut().zip(line) {
                *sum += factor * d;
            }
        }
        for sum in out {
            *sum = (*sum + (1 << log2)) >> (log2 + 1);
        }
    }
    // Rounding down by a third, as encoders do for intra blocks.
    let shift = 21 - log2 + qp / 6;
    let round = 171 << (shift - 9);
    for (row, out) in levels.chunks_mut(n).take(n).enumerate() {
        let line = &columns[row * n..][..n];
        for (k, level) in out.iter_mut().enumerate() {
            let pairs = MATRIX[k * step][..n].iter().zip(line);
            let sum = pairs.map(|(a, b)| a * b).sum::<i32>();
            let value = (sum + (1 << (log2 + 5))) >> (log2 + 6);
            let size = (value.unsigned_abs().min(32768) * SCALE[qp as usize % 6] + round) >> shift;
            *level = if value < 0 {
                -(size as i32)
            } else {
                size as i32
            } as i16;
        }
    }
    levels
}

/// Scale the levels of a block and transform them back (sections 8.6.3 and 8.6.4.2).
fn residual(levels: &Block<i16>, n: usize, qp: u32) -> Block<i32> {
    const SCALE: [i32; 6] = [40, 45, 51, 57, 64, 72];
    let limited = |value: i32| value.clamp(-32768, 32767);
    let (shift, step) = (n.ilog2() + 3, CTB / n);
    let factor = i64::from(SCALE[qp as usize % 6] * 16) << (qp / 6);
    let mut columns = [0; CTB * CTB];
    for (k, line) in levels.chunks(n).take(n).enumerate() {
        if line.iter().all(|level| *level == 0) {
            continue;
        }
        let mut scaled = [0; CTB];
        for (out, level) in scaled.iter_mut().zip(line) {
            let value = (i64::from(*level) * factor + (1 << (shift - 1))) >> shift;
            *out = value.clamp(-32768, 32767) as i32;
        }
        for (y, out) in columns.chunks_mut(n).take(n).enumerate() {
            let basis = MATRIX[k * step][y];
            for (sum, value) in out.iter_mut().zip(&scaled) {
                *sum += basis * value;
            }
        }
    }
    let mut difference = [0; CTB * CTB];
    for (line, out) in columns.chunks(n).zip(difference.chunks_mut(n)).take(n) {
        for (k, value) in line.iter().enumerate() {
            let value = limited((value + 64) >> 7);
            if value != 0 {
                for (sum, basis) in out.iter_mut().zip(&MATRIX[k * step]) {
                    *sum += basis * value;
                }
            }
        }
        for sum in out {
            *sum = (*sum + 512) >> 10;
        }
    }
    difference
}

/// A coding unit: its intra mode and the levels of its transform blocks ([`Chroma::blocks`]) in
/// raster order.
struct Unit {
    mode: u8,
    levels: [Block<i16>; 5],
}
impl Default for Unit {
    fn default() -> Self {
        Self {
            mode: DC,
            levels: [[0; CTB * CTB]; 5],
        }
    }
}

/// The bins of a slice, written or read. The syntax below gives every bin its value and goes on
/// with the one it gets back: a writer writes the value, a reader ignores it and returns the
/// value in the stream.
trait Bins {
    fn decision(&mut self, context: usize, bin: bool) -> bool;
    fn bypass(&mut self, bin: bool) -> bool;
    /// `end_of_slice_segment_flag`.
    fn terminate(&mut self, bin: bool) -> bool;

    fn bypass_bits(&mut self, value: usize, count: usize) -> usize {
        (0..count).rev().fold(0, |read, bit| {
            read << 1 | usize::from(self.bypass(value >> bit & 1 == 1))
        })
    }
}

/// The context variables of each syntax element, and their initValue for initType 0.
const PART_MODE: usize = 0;
const LISTED_MODE: usize = 1;
const CHROMA_MODE: usize = 2;
const LUMA_CODED: usize = 3;
const CHROMA_CODED: usize = 4;
const LAST_X: usize = 5;
const LAST_Y: usize = LAST_X + 18;
const GROUP_CODED: usize = LAST_Y + 18;
const SIGNIFICANT: usize = GROUP_CODED + 4;
const GREATER_1: usize = SIGNIFICANT + 42;
const GREATER_2: usize = GREATER_1 + 24;
const CONTEXTS: usize = GREATER_2 + 6;
#[rustfmt::skip]
const CONTEXT_INIT: [u8; CONTEXTS] = [
    184, // part_mode
    184, // prev_intra_luma_pred_flag
    63, // intra_chroma_pred_mode
    141, // cbf_luma of an undivided transform tree
    94, // cbf_cb and cbf_cr of one
    // last_sig_coeff_x_prefix, last_sig_coeff_y_prefix
    110, 110, 124, 125, 140, 153, 125, 127, 140, 109, 111, 143, 127, 111, 79, 108, 123, 63,
    110, 110, 124, 125, 140, 153, 125, 127, 140, 109, 111, 143, 127, 111, 79, 108, 123, 63,
    91, 171, 134, 141, // coded_sub_block_flag
    // sig_coeff_flag
    111, 111, 125, 110, 110, 94, 124, 108, 124, 107, 125, 141, 179, 153, 125, 107, 125, 141, 179,
    153, 125, 107, 125, 141, 179, 153, 125,
    140, 139, 182, 182, 152, 136, 152, 136, 153, 136, 139, 111, 136, 139, 111,
    // coeff_abs_level_greater1_flag
    140, 92, 137, 138, 140, 152, 138, 139, 153, 74, 149, 92, 139, 107, 122, 152,
    140, 179, 166, 182, 140, 227, 122, 197,
    138, 153, 136, 167, 152, 152, // coeff_abs_level_greater2_flag
];

/// `coding_unit()` with its prediction and transform units. `left` is the mode of the unit to
/// the left, or DC. `None`: the reader met syntax that the encoder does not write.
fn coding_unit(bins: &mut impl Bins, unit: &mut Unit, left: u8, chroma: Chroma) -> Option<()> {
    if !bins.decision(PART_MODE, true) {
        return None; // not 2Nx2N
    }
    // The unit above is in another CTB row, which counts as DC.
    let mut listed = match left {
        PLANAR | DC => [PLANAR, DC, VERTICAL],
        left => [left, DC, PLANAR],
    };
    let index = listed.iter().position(|mode| *mode == unit.mode);
    if bins.decision(LISTED_MODE, index.is_some()) {
        let index = index.unwrap_or(0);
        let mut coded = 0; // mpm_idx
        while coded < 2 && bins.bypass(coded < index) {
            coded += 1;
        }
        unit.mode = listed[coded];
    } else {
        listed.sort_unstable();
        let below = listed.iter().filter(|mode| **mode < unit.mode).count();
        let rest = usize::from(unit.mode) - below.min(usize::from(unit.mode));
        let mut mode = bins.bypass_bits(rest, 5) as u8; // rem_intra_luma_pred_mode
        for listed in listed {
            mode += u8::from(mode >= listed);
        }
        unit.mode = mode;
    }
    if !matches!(unit.mode, PLANAR | DC | HORIZONTAL | VERTICAL) {
        return None;
    }
    // intra_chroma_pred_mode 4: the luma mode.
    if bins.decision(CHROMA_MODE, false) {
        return None;
    }
    // The coded block flags are those of the chroma blocks, then the luma one.
    let mut coded = [false; 5];
    for (block, plane, _) in chroma.blocks().skip(1).chain(chroma.blocks().take(1)) {
        let context = if plane == 0 { LUMA_CODED } else { CHROMA_CODED };
        let holds = unit.levels[block].iter().any(|level| *level != 0);
        coded[block] = bins.decision(context, holds);
    }
    for (block, plane, _) in chroma.blocks() {
        if coded[block] {
            residual_coding(bins, &mut unit.levels[block], plane)?;
        }
    }
    Some(())
}

/// The up-right diagonal scan of N = SIDE * SIDE positions (x, y) (section 6.5.3).
const fn diagonal<const SIDE: usize, const N: usize>() -> [(usize, usize); N] {
    let mut scan = [(0, 0); N];
    let (mut i, mut sum) = (0, 0);
    while i < N {
        let mut x = 0;
        while x <= sum {
            if x < SIDE && sum - x < SIDE {
                scan[i] = (x, sum - x);
                i += 1;
            }
            x += 1;
        }
        sum += 1;
    }
    scan
}
const SCAN_4: [(usize, usize); 16] = diagonal::<4, 16>();
const SCAN_2: [(usize, usize); 4] = diagonal::<2, 4>();

/// `residual_coding()` of a 16x16 luma or an 8x8 chroma block.
fn residual_coding(bins: &mut impl Bins, levels: &mut Block<i16>, plane: usize) -> Option<()> {
    let n = side(plane);
    let chroma = usize::from(plane != 0);
    // The levels are coded in groups of 4x4, from the last one that is not 0 to the first.
    let groups: &[(usize, usize)] = if chroma == 1 { &SCAN_2 } else { &SCAN_4 };
    let position = |index: usize| {
        let ((group_x, group_y), (x, y)) = (groups[index / 16], SCAN_4[index % 16]);
        (4 * group_x + x, 4 * group_y + y)
    };
    let last = (0..n * n)
        .rev()
        .find(|index| {
            let (x, y) = position(*index);
            levels[y * n + x] != 0
        })
        .unwrap_or(0);
    let end = last_position(bins, position(last), chroma == 1);
    let last = (0..n * n).find(|index| position(*index) == end)?;

    let mut coded = [[false; 5]; 5];
    let mut greater = 1;
    for group in (0..=last / 16).rev() {
        let (group_x, group_y) = groups[group];
        let at = |scan: usize| {
            let (x, y) = SCAN_4[scan];
            (4 * group_y + y) * n + 4 * group_x + x
        };
        let (right, below) = (coded[group_y][group_x + 1], coded[group_y + 1][group_x]);
        let is_last = group == last / 16;
        if !is_last && group != 0 {
            let context = GROUP_CODED + 2 * chroma + usize::from(right || below);
            if !bins.decision(context, (0..16).any(|scan| levels[at(scan)] != 0)) {
                continue;
            }
        }
        coded[group_y][group_x] = true;

        // Which levels are not 0, in coding order: by descending scan position.
        let mut found = [0; 16];
        let mut count = 0;
        let mut first = 16;
        if is_last {
            (found[0], count, first) = (last % 16, 1, last % 16);
        }
        for scan in (0..first).rev() {
            // A coded group whose other 15 levels are 0 has its first one.
            let implied = scan == 0 && count == 0 && !is_last && group != 0;
            let context = SIGNIFICANT + significance(SCAN_4[scan], group, right, below, chroma);
            if implied || bins.decision(context, levels[at(scan)] != 0) {
                found[count] = scan;
                count += 1;
            }
        }
        if count == 0 {
            continue;
        }
        let found = &found[..count];
        let size = |scan: usize| usize::from(levels[at(scan)].unsigned_abs());

        // The first eight say whether they exceed 1, and the first that does whether it exceeds 2.
        let set = if group == 0 || chroma == 1 { 0 } else { 2 } + usize::from(greater == 0);
        greater = 1;
        let mut sizes = [1; 16];
        let mut exceeds = None;
        for (i, scan) in found.iter().enumerate().take(8) {
            let context = GREATER_1 + 16 * chroma + 4 * set + greater;
            if bins.decision(context, size(*scan) > 1) {
                sizes[i] = 2;
                exceeds.get_or_insert(i);
                greater = 0;
            } else if greater > 0 {
                greater = (greater + 1).min(3);
            }
        }
        if let Some(i) = exceeds
            && bins.decision(GREATER_2 + 4 * chroma + set, size(found[i]) > 2)
        {
            sizes[i] = 3;
        }
        let mut negative = [false; 16];
        for (negative, scan) in negative.iter_mut().zip(found) {
            *negative = bins.bypass(levels[at(*scan)] < 0);
        }
        // The rest of those that reached what their flags can say.
        let mut rice = 0;
        for (i, scan) in found.iter().enumerate() {
            let limit = match i {
                8.. => 1,
                _ if exceeds == Some(i) => 3,
                _ => 2,
            };
            if sizes[i] == limit {
                sizes[i] += remaining(bins, size(*scan).saturating_sub(limit), rice)?;
                if sizes[i] > 3 << rice {
                    rice = (rice + 1).min(4);
                }
            }
        }
        for (i, scan) in found.iter().enumerate() {
            let size = i32::try_from(sizes[i]).ok()?;
            levels[at(*scan)] = i16::try_from(if negative[i] { -size } else { size }).ok()?;
        }
    }
    Some(())
}

/// `last_sig_coeff_x_prefix` to `last_sig_coeff_y_suffix`.
fn last_position(bins: &mut impl Bins, last: (usize, usize), chroma: bool) -> (usize, usize) {
    // From 4 on, a prefix stands for 2, 4, ... positions, which the suffix tells apart.
    let suffix_bits = |prefix: usize| (prefix / 2).saturating_sub(1);
    let start = |prefix: usize| match prefix {
        0..4 => prefix,
        _ => (2 + prefix % 2) << suffix_bits(prefix),
    };
    let (offset, longest) = if chroma { (15, 5) } else { (6, 7) };
    let mut prefix = |context: usize, value: usize| {
        let mut coded = 0;
        while coded < longest
            && bins.decision(context + offset + coded / 2, value >= start(coded + 1))
        {
            coded += 1;
        }
        coded
    };
    let prefixes = (prefix(LAST_X, last.0), prefix(LAST_Y, last.1));
    let mut position = |prefix: usize, value: usize| {
        let rest = value.wrapping_sub(start(prefix));
        start(prefix) + bins.bypass_bits(rest, suffix_bits(prefix))
    };
    (position(prefixes.0, last.0), position(prefixes.1, last.1))
}

/// ctxInc of `sig_coeff_flag` (section 9.3.4.2.5) at a position of a 4x4 group, with the state of
/// the groups to its right and below it.
fn significance(
    (x, y): (usize, usize),
    group: usize,
    right: bool,
    below: bool,
    chroma: usize,
) -> usize {
    if group == 0 && x + y == 0 {
        return 27 * chroma;
    }
    let near = |distance| match distance {
        0 => 2,
        1 => 1,
        _ => 0,
    };
    let near = match (right, below) {
        (false, false) => near((x + y).div_ceil(2)),
        (true, false) => near(y),
        (false, true) => near(x),
        (true, true) => 2,
    };
    match chroma {
        0 => 21 + 3 * usize::from(group != 0) + near,
        _ => 27 + 9 + near,
    }
}

/// `coeff_abs_level_remaining` (section 9.3.3.11).
fn remaining(bins: &mut impl Bins, value: usize, rice: usize) -> Option<usize> {
    let start = |ones: usize| match ones {
        0..4 => ones << rice,
        _ => ((1 << (ones - 3)) + 2) << rice,
    };
    let mut ones = 0;
    while bins.bypass(value >= start(ones + 1)) {
        ones += 1;
        if ones == 32 {
            return None;
        }
    }
    let bits = ones.saturating_sub(3) + rice;
    Some(start(ones) + bins.bypass_bits(value.wrapping_sub(start(ones)), bits))
}

#[derive(Clone, Copy, Default)]
struct Context {
    state: u8,
    likely: bool,
}
impl Context {
    /// Section 9.3.2.2.
    fn new(init: u8, qp: u8) -> Self {
        let (slope, offset) = (
            i32::from(init >> 4) * 5 - 45,
            (i32::from(init & 15) << 3) - 16,
        );
        let state = (((slope * i32::from(qp)) >> 4) + offset).clamp(1, 126);
        if state <= 63 {
            Self {
                state: (63 - state) as u8,
                likely: false,
            }
        } else {
            Self {
                state: (state - 64) as u8,
                likely: true,
            }
        }
    }
    fn all(qp: u8) -> [Self; CONTEXTS] {
        CONTEXT_INIT.map(|init| Self::new(init, qp))
    }
    /// The part of `range` of the less likely value.
    fn unlikely_range(self, range: u32) -> u32 {
        u32::from(RANGE_LPS[usize::from(self.state)][(range >> 6 & 3) as usize])
    }
    fn update(&mut self, bin: bool) {
        let next = STATE_TRANS[usize::from(self.state)];
        if bin == self.likely {
            self.state = next[1];
        } else {
            self.likely ^= self.state == 0;
            self.state = next[0];
        }
    }
}

/// The CABAC arithmetic encoder of section 9.3.4.4.
struct Writer<'a> {
    out: &'a mut Bits,
    contexts: [Context; CONTEXTS],
    low: u32,
    range: u32,
    outstanding: u32,
    first: bool,
}
impl<'a> Writer<'a> {
    fn new(out: &'a mut Bits, qp: u8) -> Self {
        Self {
            out,
            contexts: Context::all(qp),
            low: 0,
            range: 510,
            outstanding: 0,
            first: true,
        }
    }
    fn put_bit(&mut self, bit: u32) {
        if self.first {
            self.first = false;
        } else {
            self.out.bit(bit);
        }
        while self.outstanding > 0 {
            self.out.bit(1 - bit);
            self.outstanding -= 1;
        }
    }
    /// Take the top bit of `low`, of which bit 9 is the highest, and double it.
    fn shift(&mut self) {
        if self.low < 256 {
            self.put_bit(0);
        } else if self.low >= 512 {
            self.low -= 512;
            self.put_bit(1);
        } else {
            self.low -= 256;
            self.outstanding += 1;
        }
        self.low <<= 1;
    }
    fn renorm(&mut self) {
        while self.range < 256 {
            self.shift();
            self.range <<= 1;
        }
    }
}
impl Bins for Writer<'_> {
    fn decision(&mut self, context: usize, bin: bool) -> bool {
        let context = &mut self.contexts[context];
        let unlikely = context.unlikely_range(self.range);
        self.range -= unlikely;
        if bin != context.likely {
            self.low += self.range;
            self.range = unlikely;
        }
        context.update(bin);
        self.renorm();
        bin
    }
    fn bypass(&mut self, bin: bool) -> bool {
        // As a renormalisation of `low` alone, with the bin's half of the range added.
        self.low <<= 1;
        if bin {
            self.low += self.range;
        }
        if self.low >= 1024 {
            self.low -= 1024;
            self.put_bit(1);
        } else if self.low < 512 {
            self.put_bit(0);
        } else {
            self.low -= 512;
            self.outstanding += 1;
        }
        bin
    }
    /// A 1 bin also runs EncodeFlush, whose last bit is the `rbsp_stop_one_bit`.
    fn terminate(&mut self, bin: bool) -> bool {
        self.range -= 2;
        if bin {
            self.low += self.range;
            self.range = 2;
            self.renorm();
            self.put_bit(self.low >> 9 & 1);
            self.out.put(self.low >> 7 & 3 | 1, 2);
        } else {
            self.renorm();
        }
        bin
    }
}

/// The CABAC arithmetic decoder of section 9.3.4.3. Past the end of the data it reads zeros.
struct Reader<'a> {
    bytes: &'a [u8],
    bit: usize,
    contexts: [Context; CONTEXTS],
    range: u32,
    offset: u32,
}
impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8], qp: u8) -> Self {
        let mut reader = Self {
            bytes,
            bit: 0,
            contexts: Context::all(qp),
            range: 510,
            offset: 0,
        };
        for _ in 0..9 {
            reader.shift();
        }
        reader
    }
    fn shift(&mut self) {
        let byte = self.bytes.get(self.bit / 8).copied().unwrap_or(0);
        self.offset = self.offset << 1 | u32::from(byte >> (7 - self.bit % 8) & 1);
        self.bit += 1;
    }
    /// Whether the offset is in the part of the interval above `range`, which it then leaves.
    fn above(&mut self, range: u32) -> bool {
        let above = self.offset >= range;
        if above {
            self.offset -= range;
        }
        above
    }
    fn renorm(&mut self) {
        while self.range < 256 {
            self.range <<= 1;
            self.shift();
        }
    }
}
impl Bins for Reader<'_> {
    fn decision(&mut self, context: usize, _: bool) -> bool {
        let state = self.contexts[context];
        let unlikely = state.unlikely_range(self.range);
        self.range -= unlikely;
        let bin = if self.above(self.range) {
            self.range = unlikely;
            !state.likely
        } else {
            state.likely
        };
        self.contexts[context].update(bin);
        self.renorm();
        bin
    }
    fn bypass(&mut self, _: bool) -> bool {
        self.shift();
        self.above(self.range)
    }
    fn terminate(&mut self, _: bool) -> bool {
        self.range -= 2;
        if self.above(self.range) {
            return true;
        }
        self.renorm();
        false
    }
}

/// Reads the bit fields of a parameter set.
struct Fields<'a> {
    bytes: &'a [u8],
    bit: usize,
}
impl Fields<'_> {
    fn bit(&mut self) -> Option<usize> {
        let byte = *self.bytes.get(self.bit / 8)?;
        let value = byte >> (7 - self.bit % 8) & 1;
        self.bit += 1;
        Some(usize::from(value))
    }
    /// An Exp-Golomb code ue(v) of up to 16 significant bits.
    fn ue(&mut self) -> Option<usize> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
        }
        if zeros > 15 {
            return None;
        }
        let mut value = 1;
        for _ in 0..zeros {
            value = value << 1 | self.bit()?;
        }
        Some(value - 1)
    }
}

/// A NAL payload without its emulation prevention bytes.
fn unescaped(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len());
    let mut zeros = 0;
    for &byte in payload {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        out.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }
    out
}

/// Append one NAL unit with a 4-byte start code, a two-byte header and
/// emulation prevention.
fn push_nal(out: &mut Vec<u8>, kind: u8, rbsp: &[u8]) {
    out.extend_from_slice(&[0, 0, 0, 1, kind << 1, 1]);
    let mut zeros = 0;
    for &byte in rbsp {
        if zeros >= 2 && byte <= 3 {
            out.push(3);
            zeros = 0;
        }
        out.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }
}

#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    acc: u8,
    used: u8,
}
impl Bits {
    fn bit(&mut self, bit: u32) {
        self.acc = (self.acc << 1) | (bit & 1) as u8;
        self.used += 1;
        if self.used == 8 {
            self.bytes.push(self.acc);
            self.acc = 0;
            self.used = 0;
        }
    }
    fn put(&mut self, value: u32, count: u32) {
        if self.used == 0 && count == 8 {
            self.bytes.push(value as u8);
            return;
        }
        for i in (0..count).rev() {
            self.bit(value >> i);
        }
    }
    fn ue(&mut self, value: u32) {
        let v = u64::from(value) + 1;
        let len = 64 - v.leading_zeros();
        for _ in 1..len {
            self.bit(0);
        }
        for i in (0..len).rev() {
            self.bit((v >> i) as u32);
        }
    }
    fn se(&mut self, value: i32) {
        self.ue(if value > 0 {
            value as u32 * 2 - 1
        } else {
            (-value) as u32 * 2
        });
    }
    fn align_zero(&mut self) {
        while self.used != 0 {
            self.bit(0);
        }
    }
    fn trailing(&mut self) {
        self.bit(1);
        self.align_zero();
    }
}

/// The NAL units of an Annex B stream (payloads without start codes).
pub fn nal_units(stream: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= stream.len() {
        if stream[i..i + 3] == [0, 0, 1] {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(n, &start)| {
            let mut end = starts.get(n + 1).map_or(stream.len(), |next| next - 3);
            while end > start && stream[end - 1] == 0 {
                end -= 1;
            }
            &stream[start..end]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMATS: [Chroma; 2] = [Chroma::HalfLines, Chroma::AllLines];

    fn config(width: usize, height: usize, chroma: Chroma, picture_bytes: usize) -> IntraConfig {
        IntraConfig {
            width,
            height,
            chroma,
            level_idc: 123,
            parameter_interval: 2,
            picture_bytes,
        }
    }

    /// Bars, a moving gradient, sharp edges and some noise; the chroma planes differ.
    fn picture(config: IntraConfig, n: usize) -> Vec<u8> {
        let mut seed = 0x2545_f491u32 + n as u32;
        let mut frame = Vec::with_capacity(config.samples());
        for (plane, (w, h, _)) in config.planes().into_iter().enumerate() {
            for y in 0..h {
                for x in 0..w {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let bar = (x + 3 * n) * 8 / w % 8 * 24;
                    let ramp = (x + 2 * y + 5 * n) % 97 / 2;
                    let noise = if (x / 32 + y / 32) % 3 == 0 {
                        (seed >> 28) as usize
                    } else {
                        0
                    };
                    let edge = if (x / 5 + y / 7 + plane) % 11 == 0 {
                        90
                    } else {
                        0
                    };
                    frame.push((16 + bar + ramp + noise + edge + 20 * plane).min(255) as u8);
                }
            }
        }
        frame
    }

    /// The peak signal to noise ratio in dB of 10-bit samples coded from 8-bit ones.
    fn psnr(source: &[u8], coded: &[u16]) -> f64 {
        assert_eq!(source.len(), coded.len());
        let square = |(a, b): (&u8, &u16)| u64::from((u16::from(*a) << 2).abs_diff(*b)).pow(2);
        let error = source.iter().zip(coded).map(square).sum::<u64>() as f64 / coded.len() as f64;
        10. * (1020. * 1020. / error.max(1e-9)).log10()
    }

    fn kinds(unit: &[u8]) -> Vec<u8> {
        nal_units(unit).iter().map(|nal| nal[0] >> 1).collect()
    }

    #[test]
    fn parameter_sets_and_one_idr_slice() {
        let config = config(64, 40, Chroma::HalfLines, 4000);
        let mut encoder = IntraEncoder::new(config).unwrap();
        let mut code = |n| encoder.encode(&picture(config, n)).unwrap();
        let first = code(0);
        assert_eq!(kinds(&first), [NAL_VPS, NAL_SPS, NAL_PPS, NAL_IDR_W_RADL]);
        assert_eq!(&first[..4], &[0, 0, 0, 1]);
        assert_eq!(kinds(&code(1)), [NAL_IDR_W_RADL]);
        assert_eq!(kinds(&code(2)).len(), 4);
        encoder.request_keyframe();
        assert_eq!(
            kinds(&encoder.encode(&picture(config, 3)).unwrap()).len(),
            4
        );
    }

    #[test]
    fn emulation_prevention() {
        let mut out = Vec::new();
        push_nal(&mut out, NAL_PPS, &[0, 0, 1, 0, 0, 0, 5]);
        assert_eq!(out, [0, 0, 0, 1, 68, 1, 0, 0, 3, 1, 0, 0, 3, 0, 5]);
    }

    #[test]
    fn rejects_bad_settings() {
        for bad in [
            config(15, 16, Chroma::HalfLines, 100),
            config(64, 4400, Chroma::HalfLines, 100),
            config(64, 64, Chroma::AllLines, 0),
        ] {
            assert!(IntraEncoder::new(bad).is_err());
        }
        let mut encoder = IntraEncoder::new(config(64, 64, Chroma::AllLines, 100)).unwrap();
        assert!(encoder.encode(&[0; 64 * 96]).is_err());
        assert!(encoder.encode(&[0; 64 * 128]).is_ok());
    }

    /// The decoder gives the pictures back close to the source, also from a unit without
    /// parameter sets and for a size that is not a multiple of 16.
    #[test]
    fn the_decoder_reads_the_encoder_back() {
        for (width, height) in [(64, 48), (40, 24), (320, 180)] {
            for chroma in FORMATS {
                let config = config(width, height, chroma, width * height);
                let mut encoder = IntraEncoder::new(config).unwrap();
                let mut decoder = IntraDecoder::default();
                for n in 0..5 {
                    let frame = picture(config, n);
                    let unit = encoder.encode(&frame).unwrap();
                    assert_eq!(nal_units(&unit).len(), if n % 2 == 1 { 1 } else { 4 });
                    let (read, decoded) = decoder.decode(&unit).unwrap();
                    assert_eq!(
                        (read.width, read.height, read.chroma),
                        (width, height, chroma)
                    );
                    let quality = psnr(&frame, &decoded);
                    assert!(quality > 38., "{config:?} picture {n}: {quality} dB");
                }
            }
        }
    }

    /// Every quantiser decodes, with the loss that belongs to it.
    #[test]
    fn a_coarser_quantiser_makes_a_smaller_and_worse_picture() {
        for chroma in FORMATS {
            let config = config(128, 96, chroma, 1);
            let frame = picture(config, 0);
            let source = Picture::from_planes(config, &frame);
            let mut last = (usize::MAX, f64::MAX);
            for qp in 0..=COARSEST_QP {
                let slice = source.slice(qp);
                let decoded = Picture::from_slice(config, &slice).unwrap();
                let quality = psnr(&frame, &decoded.planes(config));
                if qp % 6 == 0 {
                    assert!(slice.len() < last.0 && quality < last.1, "{qp}");
                    last = (slice.len(), quality);
                }
                assert!(qp > 0 || quality > 50.);
            }
        }
    }

    /// The largest levels: a checkerboard of black and white at the finest quantiser.
    #[test]
    fn extreme_levels_survive() {
        for chroma in FORMATS {
            let config = config(32, 32, chroma, 1);
            let frame: Vec<u8> = (0..config.samples())
                .map(|i| if (i % 32 + i / 32) % 2 == 0 { 0 } else { 255 })
                .collect();
            let slice = Picture::from_planes(config, &frame).slice(0);
            let decoded = Picture::from_slice(config, &slice).unwrap();
            assert!(psnr(&frame, &decoded.planes(config)) > 45.);
        }
    }

    /// Pictures follow the size they should have, whatever they show.
    #[test]
    fn pictures_keep_to_their_size() {
        for (target, chroma) in [1_500, 5_000, 15_000].into_iter().zip(FORMATS.repeat(2)) {
            let config = config(320, 180, chroma, target);
            let mut encoder = IntraEncoder::new(config).unwrap();
            let sizes: Vec<usize> = (0..12)
                .map(|n| encoder.encode(&picture(config, n)).unwrap().len())
                .collect();
            let limit = target + target / 4 + 200;
            assert!(
                sizes.iter().all(|size| *size < limit),
                "{target}: {sizes:?}"
            );
            assert!(sizes[11] > target / 2, "{target}: {sizes:?}");
        }
        // A flat picture has almost nothing to code.
        let config = config(640, 360, Chroma::AllLines, 20_000);
        let mut encoder = IntraEncoder::new(config).unwrap();
        let size = encoder.encode(&vec![90; config.samples()]).unwrap().len();
        assert!(size < 400, "{size}");
    }

    /// Cropped three-picture streams and their pictures, which ffmpeg decodes to the same
    /// samples (`ffmpeg -i cropped.hevc -f rawvideo -pix_fmt yuv420p10le`, or yuv422p10le;
    /// 2026-12-26). Pinned so that a change to either is noticed and checked again with another
    /// decoder.
    #[test]
    fn streams_and_their_pictures_match_what_another_decoder_gave() {
        let hash = |bytes: &[u8]| {
            bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, &byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
            })
        };
        let found = FORMATS.map(|chroma| {
            let config = config(200, 120, chroma, 4000);
            let mut encoder = IntraEncoder::new(config).unwrap();
            let mut decoder = IntraDecoder::default();
            let (mut stream, mut pictures) = (Vec::new(), Vec::new());
            for n in 0..3 {
                let unit = encoder.encode(&picture(config, n)).unwrap();
                let (_, decoded) = decoder.decode(&unit).unwrap();
                pictures.extend(decoded.into_iter().flat_map(u16::to_le_bytes));
                stream.extend(unit);
            }
            (stream.len(), hash(&stream), hash(&pictures))
        });
        assert_eq!(
            found,
            [
                (
                    11_845,
                    16_797_454_183_008_117_606,
                    4_978_930_067_204_396_297
                ),
                (
                    12_257,
                    10_806_223_396_607_865_914,
                    7_544_581_126_385_075_913
                )
            ]
        );
    }

    /// Any stream the encoder does not write is refused, not decoded wrongly.
    #[test]
    fn the_decoder_refuses_other_streams() {
        let config = config(64, 48, Chroma::HalfLines, 3000);
        let mut encoder = IntraEncoder::new(config).unwrap();
        let first = encoder.encode(&picture(config, 0)).unwrap();
        let second = encoder.encode(&picture(config, 1)).unwrap();
        let refusal = |unit: &[u8]| IntraDecoder::default().decode(unit).unwrap_err();
        assert!(refusal(&second).contains("before the first SPS"));
        let parts: Vec<Vec<u8>> = nal_units(&first)
            .iter()
            .map(|nal| [&[0, 0, 0, 1][..], *nal].concat())
            .collect();
        assert!(refusal(&parts[..3].concat()).contains("without a slice"));
        // One changed bit in each of the SPS, the PPS and the slice's header.
        for (part, byte, what) in [
            (1, parts[1].len() - 1, "the SPS"),
            (2, parts[2].len() - 1, "NAL type 34"),
            (3, 6, "the slice"),
        ] {
            let mut changed = parts.clone();
            changed[part][byte] ^= 0x40;
            let text = refusal(&changed.concat());
            assert!(text.contains("general HEVC decode"), "{text}");
            assert!(text.contains(what), "{text}");
        }
        // A picture that is not an IDR picture (TRAIL_R).
        let mut other = parts.clone();
        other[3][4] = 1 << 1;
        assert!(refusal(&other.concat()).contains("NAL type 1 "));
        // A cut slice, and one with more after its end.
        assert!(refusal(&first[..first.len() - 500]).contains("the slice"));
        assert!(refusal(&[&first[..], &[1]].concat()).contains("the slice"));
    }
}
