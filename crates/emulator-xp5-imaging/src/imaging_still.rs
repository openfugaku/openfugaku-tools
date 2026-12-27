//! Modelled still data path of the X-T5 4.31 (opt-in, `XT5_STILL_PATH=real`):
//! sensor RAW (RAW DMA unit 3) -> RIFP ConvertToYC -> RESZ ResizeToRecordSize -> JPEG main,
//! and RZL2 CreateInnerYC -> JPEG preview and thumbnail.
//!
//! # RIFP 0xffd02000 still runs
//!
//! The recf queue (0x2d3a980 -> 0x2c51a9c) programs the RIFP top page through the register-list
//! DMA 0xffd01000 and starts it (+0x04 = 1). At the end of such a run (the I/O DMA is in
//! register-list mode, +0x4c bit 0, and both addresses below are set), [`rifp_run`] writes the
//! output picture. Words (setters 0x2c52638 / 0x2c52728 / 0x2c52c48, roles decoded statically):
//!
//! * +0x0c / +0x10 input address (bits 31..0 / 34..32), +0x1c input pitch in bytes;
//! * +0x20 input size, +0x24 crop origin, +0x28 crop size, +0x2c output size, each
//!   lines << 16 | pixels (counts, not minus one). A zero crop size takes the input from the
//!   crop origin on; a zero output size takes the crop size;
//! * +0x40 / +0x44 output address, +0x50 output pitch in bytes; packed 4:2:2 (Y0 Y1 Cb Cr).
//!
//! The mode word +0x08 is decoded only for bit 2, RAW output ([`RIFP_MODE_RAW_OUTPUT`]); otherwise
//! the run's input decides what it does:
//!
//! * RAW-to-RAW ([`rifp_raw_copy`]): a run whose mode sets bit 2 and whose input is inside a
//!   still RAW copies the crop's 16-bit samples (packed 12-bit input is unpacked to 14 bits)
//!   to its output, at the output pitch, and the output becomes a derived still RAW
//!   ([`StillRaw`] with the crop's tile site and the source's exposure), which later runs
//!   develop like a still channel picture. X-T5 4.31 FINE+RAW (run90): the first run has mode
//!   0x11220004, input 0xbb10d1e0 (the still RAW at 0xbb00f6b0, from sample 24 of line 66),
//!   7752x5184 to 0x6e30d1c0 pitch 0x3d80; that buffer is the RAF payload and the input of the
//!   two develop runs (mode 0x11221000) to the main and preview pictures. JPEG-only captures
//!   develop straight from the still RAW with mode 0x11220000 (run101, run106; HDR run105 too),
//!   drive-mode BKT with 0x10220010 (RCIZ, run103, run107), and the HDR merge copy is
//!   0x10002002.
//! * ConvertToYC: an input inside the RAW the still channel wrote last, at its pitch, is
//!   developed with the declared X-Trans law ([`fujimod_emulator_imaging::xtrans`]). The tile
//!   site of the first input sample follows from its offset in that RAW (site (0, 0) at the
//!   RAW origin), so a band or a column stripe of the picture develops like the whole. An input
//!   pitch from 1.5 up to (not including) 2 bytes a sample reads packed 12-bit samples (two in
//!   three bytes, the still channel's packed lines), scaled to the law's 14-bit range; the
//!   input must then start on a sample pair. Development inverts the X-T5 sensor response at
//!   the picture's exposure ([`fujimod_emulator_imaging::xtrans::Response::xt5`]), so the
//!   output does not depend on the colour gains or, until it clips, on the exposure.
//! * PostYC (any other input): the input is a packed 4:2:2 picture, copied.
//!
//! A run that writes its picture over a still picture the sensor model recorded replaces that
//! record from the written line on ([`fujimod_emulator_sensor_input::sensor::Sensor::overwrite_still_raw`],
//! called by [`super::preview`]): the guest reused the RAW buffer, so a later run whose input is
//! there reads the picture, not RAW, while a RAW from elsewhere still inherits the record's
//! exposure. X-T50 1.32 in-camera RAW CONVERSION: the two develop runs (mode 0x11221000, input
//! 0x80200000, the card RAW) write their picture at 0xbb200000, inside the still RAW the capture
//! left at 0xbb10d140, and each mode 0x10002002 run that follows reads that picture from
//! 0xbb200000. A card RAW (the `raw.is_none()` RAW-input branch) develops with the whole XP5
//! colour model of `super::colour`: every stage of it reads the words this run programs (the
//! gain row, the group 13 wrapper enabled in the film-1/4 develop only, the extra-colour bank
//! of the film-9/11/12 develop, the selective-colour block of the film-1/4 develop, the 9 x 9
//! luma low-pass enabled in the film-12 ACROS develop, the first-set 3D table selector and the
//! radial lens-shading table), with the bilinear same-colour demosaic and its colour-ratio
//! refinement. The body's catalog calibration (`picture_calibration`, [`super::colour::CardRawCalibration`])
//! adds the level gain of the card RAW and the quadratic shading field the run uses when it
//! programs no radial table; a firmware without one runs the neutral calibration. Every other
//! run develops from the still RAW with the shared nearest-site demosaic and the static
//! `0xff960000` LUT.
//!
//! Either way output pixel (x, y) takes input (crop x + x * crop width / output width, crop y +
//! y * crop lines / output lines), nearest neighbour. Every run, banded or not, is handled on
//! its own; the last output is kept ([`YcOutput`]) for RESZ.
//!
//! # RESZ 0xffd0c000 ([`Resz`])
//!
//! A completion stub (manifest options as for `completion-stub`) whose start (+0x04 bit 0)
//! also scales a packed 4:2:2 picture, nearest neighbour (registers from the drivers
//! 0x13bd5d0.. / 0x13be318, roles decoded statically):
//!
//! * +0x14 source size, +0x18 crop origin, +0x1c crop size, +0x20 output size: (lines - 1) << 16
//!   | (pixels - 1) for the sizes, y << 16 | x for the origin. A zero crop size takes the source.
//! * +0x24 / +0x28 horizontal / vertical: bits 16..17 a power-of-two pre-decimation of the
//!   source (0x13bd86c / 0x13bd918 for RESZ, 0x13c06ac / 0x13c06e4 for RZL2; the shift is
//!   chosen by 0x148942c: 2 when (source - 1) / (output - 1) > 3, 1 when > 1, else 0), bits
//!   0..15 the Q12 step ((decimated crop - 1) << 12) / (output - 1). The crop origin and crop
//!   size count decimated pixels and lines (0x2d17678 shifts the source size right before it
//!   writes the crop), so input pixel x of the crop is source pixel (origin + x) << shift.
//! * +0xd0 / +0xd4 source address bits 34..32 / 31..0, +0xe0 source pitch; +0xe4 / +0xe8 and
//!   +0xf4 the same for the destination.
//! * +0xd8 / +0xdc and +0xec / +0xf0 (second planes) are logged and ignored: only packed pictures are
//!   modelled. The Q12 steps (the output follows crop / output instead), phases and the
//!   31-tap filter are not applied; the pre-decimation is.
//!
//! With the movie path ([`Resz::with_movie_path`], see [`super::movie`]) a start with
//! destination class 2 (+0x10 bits 5..4) and a second destination plane writes two-plane
//! 8-bit 4:2:0: Y at +0xe4 / +0xe8, interleaved Cb, Cr at +0xec / +0xf0, both at the pitch
//! +0xf4 ([`ReszJob::scale_two_plane`]). Classes 3 and 1 are the 10-bit 4:2:0 and 4:2:2 of H.265
//! movies. Its source is the second-plane pair of the source
//! words, or, for an inline start (below), the RIFP run that follows it in the queue: that
//! run's two-plane inline picture, or its developed RAW lines. X-T5 4.31 FHD recording
//! programs +0x10 = 0x10000121 (queue bit 28, source class 1, destination class 2), 1920x1080
//! in, crop and out, steps 0x1000, destination pitch 0x1600 (run93 end state).
//!
//! In RCIZ queue mode (0x1486de0 -> 0x13be318) the driver writes only the destination words:
//! the source is the RIFP inline stream. The same queue argument sets +0x10 bit 28
//! ([`RESZ_QUEUED`]): the configure 0x1486948 stores `queue != 0` (0x14869dc `cmp x1, #0`,
//! `cset`) as the first field of its parameter block, which the setter 0x13bd494 writes to
//! bit 28, and the address setter 0x13be318 skips the four source words when its queue
//! argument is set. The source words therefore keep the last direct start's addresses: after
//! a still, the ResizeToRecordSize source (X-S20 3.30: 0x7a7be000, second plane 0x7c0f9c00)
//! is still there when the movie's queued starts come. The model takes every start with bit
//! 28 as inline, whatever its source words hold [INFERRED: that the block selects its input by
//! bit 28 follows from the driver never programming a source with it; the bit is not traced
//! on the hardware]. A start with bit 28 clear and source address 0 is taken as inline too.
//! The recf queue fill 0x2d3a980 takes this mode when bit
//! 4 of its mode word is set (0x2d10120); it then queues RESZ first (parameters 0x1487770 at
//! 0x2d3aa78, checks, 0x1486de0 at 0x2d3ab94: addresses 0x1486d78, START 0x13bd3d4 queued
//! twice) and only then the RIFP page and the RIFP START (0x2c51a9c at 0x2d3aa04).
//! recfRecizProcess 0x2d3b2d0 drains that queue (0x2c51f98), waits for the RIFP completion
//! (event 0x30, 0x2d3b3ac) and then for RESZ (0x1487fb4). Its check at 0x2d3aaa8 ties the RESZ
//! source lines to the RIFP input lines (RESZ lines = RIFP lines - (0x22 or 6) << shift, a
//! filter margin). So an inline start waits for the next RIFP run to end (or the current one,
//! if one is in progress) and then:
//!
//! * a run with an output address (+0x40 / +0x44): reads that output ([`YcOutput`]) at its pitch;
//! * a run without one (the X-T5 4.31 drive-mode BKT stills): takes the run's output lines as
//!   they are developed ([`rifp_into_resz`]) and scales them straight into the RESZ
//!   destination; nothing else is written. The stream starts at the first RIFP output line: the
//!   margin lines the hardware drops are not modelled.
//!
//! # RZL2 0xff984000 (the same [`Resz`] with [`RZL2`])
//!
//! CreateInnerYC (step 0x26, 0x2d81e2c) runs RZL2 twice through 0x2d1d914 -> 0x2d3ba68: the
//! main picture to buffer id 0x25 (640x480 preview), then id 0x25 to id 0x26 (160x120
//! thumbnail). Its driver (parameters 0x14896d4 -> setter 0x13c055c, addresses 0x1489874 ->
//! 0x13c0384; the mode 2 parameter block from 0x2d17678 / 0x2d15c20) programs the RESZ layout
//! with every address word 4 bytes lower:
//!
//! * +0x10 formats (source class bits 0..1, destination class bits 4..5), +0x14 source size,
//!   +0x18 crop origin, +0x1c crop size, +0x20 output size and the +0x24 / +0x28
//!   pre-decimation, encoded as for RESZ (0x2d17678 subtracts one from even counts). Both
//!   CreateInnerYC passes decimate by 4: 7728x2576 -> crop 1932x644 -> 640x480, then 640x480
//!   -> crop 160x120 -> 160x120;
//! * +0xcc / +0xd0 source address bits 34..32 / 31..0, +0xd4 / +0xd8 source second plane,
//!   +0xdc source pitch; +0xe0 / +0xe4, +0xe8 / +0xec and +0xf0 the same for the destination.
//!
//! The first pass reads every other line of the main picture (0x2d1776c doubles the source
//! pitch and halves its lines), which the programmed words already express. RZL2 has no inline
//! source: a start with source address 0 refuses.
//!
//! # Advanced-filter scaler 0xff983000 (the same [`Resz`] with [`FILTER`])
//!
//! The third scaler of the family, next to RZL2 and with its register layout. Its X-T5 4.31
//! driver (0x1488264..0x1489428, one accessor per word at 0x13bf368..0x13c0000) serves the
//! live view of the drive dial's ADV position (MOVDC 0x2eafcc8 / 0x2eafefc) and the still
//! develop queue (0x2d3b93c):
//!
//! * reset 0x1488330 writes +0x00 = 0 and polls until bit 0 reads 1; the stop 0x1488680(0)
//!   clears the two port enables (+0xf8 / +0xfc bit 28) and polls +0x100 until bits 24 and 8
//!   read 1;
//! * start 0x1488748: parameters (0x1488360 -> setter 0x13bf6d8: +0x10..+0x4c with the RZL2
//!   meaning of +0x10..+0x28, the filter coefficients +0x2c..+0x4c, the pitches +0xdc and
//!   +0xf0, the port words +0xf4..+0xfc, +0x114 and +0x11c), addresses (0x14885f4 -> 0x13bf4f4:
//!   +0xcc / +0xd0 source, +0xd4 / +0xd8 source second plane, +0xe0 / +0xe4 destination,
//!   +0xe8 / +0xec destination second plane), interrupt enable +0x10c = 7 (0x13bfe78) and the
//!   handler 0x14893c8 on interrupt-table entry 0xb (INTID 204), then the port enables and
//!   +0x04 = 1 (0x13bf400);
//! * the handler reads +0x104 (bit 0 done, bits 1 and 2 errors, passed to the caller's
//!   callback as 1 and 2), acknowledges with +0x108 = 7 (0x13bfdcc) and sets the driver state
//!   to "done".
//!
//! Each start scales as RZL2 does, whatever the still path: its live-view user reads the
//! destination as the panel picture. The filter itself (the coefficient words +0x2c..+0x4c
//! and the table the setter loads) is not applied: the destination is the scaled source.
use fujimod_emulator_devices::checkpoint::Checkpoint;
use fujimod_emulator_devices::{Cx, Device};
use fujimod_emulator_imaging::frame::{ten_bit_bytes, ten_bit_line, ten_bit_sample};
use fujimod_emulator_imaging::xtrans;
use fujimod_emulator_sensor_input::sensor::StillRaw;
use fujimod_emulator_xp5_io::completion_stub::CompletionStub;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Arc, Mutex};

/// A picture in guest memory: packed 4:2:2 at `address`, or, with `chroma`, two-plane 8-bit
/// 4:2:2 (a Y plane at `address` and an interleaved Cb, Cr plane at `chroma`, both at `pitch`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct YcPicture {
    pub address: u64,
    pub pitch: u64,
    pub width: u32,
    pub lines: u32,
    /// The chroma plane of a two-plane picture (the movie path's RIFP inline stream).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chroma: Option<u64>,
}

#[derive(Default)]
struct Shared {
    output: Option<YcPicture>,
    rifp_busy: bool,
    deferred: Option<ReszJob>,
}

/// What RIFP and RESZ share: the last picture a RIFP still run wrote, whether a RIFP run is in
/// progress, and a RESZ job that waits for that run's output (an inline start, see the module
/// notes). Only the output is part of a checkpoint (RIFP's); a checkpoint taken between an
/// inline RESZ start and the RIFP completion loses the waiting job. For the movie path's
/// starts that is the frame before the codec opens: while it records, the codec refuses a
/// checkpoint.
#[derive(Clone, Default)]
pub struct YcOutput(Arc<Mutex<Shared>>);
impl YcOutput {
    pub fn get(&self) -> Option<YcPicture> {
        self.0.lock().unwrap().output
    }
    pub fn set(&self, picture: Option<YcPicture>) {
        self.0.lock().unwrap().output = picture;
    }
    /// RIFP: a run started (true) or ended (false).
    pub fn set_busy(&self, busy: bool) {
        self.0.lock().unwrap().rifp_busy = busy;
    }
    /// RIFP: whether the waiting RESZ job, if any, writes two-plane 4:2:0 (the movie path).
    pub fn waits_two_plane(&self) -> bool {
        self.0
            .lock()
            .unwrap()
            .deferred
            .as_ref()
            .is_some_and(ReszJob::movie_planes)
    }
    /// RIFP: the RESZ job waiting for the run that just ended, if any.
    pub fn take_deferred(&self) -> Option<ReszJob> {
        self.0.lock().unwrap().deferred.take()
    }

    /// A class-3 RAW movie start is fed by the separate packed RAW input path.
    pub fn take_raw_movie_job(&self) -> Option<ReszJob> {
        let mut shared = self.0.lock().unwrap();
        if shared
            .deferred
            .as_ref()
            .is_some_and(ReszJob::class_three_inline)
        {
            shared.deferred.take()
        } else {
            None
        }
    }
}

/// Where a scaler of the RESZ family keeps its address words (see the module notes); the size
/// words (+0x14..+0x20) are common.
#[derive(Debug)]
pub struct Layout {
    /// The block's name in log lines.
    pub block: &'static str,
    /// The device name ([`Device::name`]), the manifest window kind.
    pub kind: &'static str,
    /// Source address bits 34..32; bits 31..0 follow at +4, the second plane at +8 / +0xc and
    /// the pitch at +0x10.
    pub source: u64,
    /// The same for the destination.
    pub output: u64,
    /// Whether the block takes the RIFP output inline (RCIZ): a start with +0x10 bit 28
    /// ([`RESZ_QUEUED`]) or with source address 0 reads it.
    pub inline: bool,
}

/// RESZ +0x10 bit 28: the start was configured through the RCIZ register queue, which writes
/// no source words; its source is the RIFP inline stream (see the module notes).
pub const RESZ_QUEUED: u32 = 1 << 28;

/// RESZ 0xffd0c000.
pub static RESZ: Layout = Layout {
    block: "RESZ",
    kind: "imaging-resz",
    source: 0xd0,
    output: 0xe4,
    inline: true,
};

/// RZL2 0xff984000.
pub static RZL2: Layout = Layout {
    block: "RZL2",
    kind: "imaging-rzl2",
    source: 0xcc,
    output: 0xe0,
    inline: false,
};

/// The advanced-filter scaler 0xff983000 (see the module notes): the RZL2 address layout.
pub static FILTER: Layout = Layout {
    block: "advanced-filter scaler",
    kind: "imaging-filter-scaler",
    source: 0xcc,
    output: 0xe0,
    inline: false,
};

impl Layout {
    fn words(&self) -> impl Iterator<Item = u64> + '_ {
        [0x10, 0x14, 0x18, 0x1c, 0x20, 0x24, 0x28]
            .into_iter()
            .chain(
                [self.source, self.output]
                    .into_iter()
                    .flat_map(|o| (0..5).map(move |i| o + 4 * i)),
            )
    }
}

/// The words of one RESZ (or RZL2) start.
#[derive(Clone, Debug)]
pub struct ReszJob {
    base: u64,
    layout: &'static Layout,
    words: std::collections::BTreeMap<u64, u32>,
    /// Whether the scaler's block takes the RIFP RAW movie stream as an inline source (the
    /// block's `inline_source` fact, [`Resz::with_raw_movie_path`]).
    inline_stream: bool,
}

/// What an inline start reads (RCIZ, see the module notes).
enum Inline {
    /// The last RIFP picture in guest memory, if any.
    Picture(Option<YcPicture>),
    /// The packed 4:2:2 lines of a RIFP run without an output address, (pixels, lines),
    /// fed to [`ReszStream::feed`] as the run develops them.
    Stream(usize, usize),
}

/// The checked geometry of one RESZ (or RZL2) start.
struct ReszPlan {
    geometry: String,
    source: u64,
    pitch: usize,
    lines: usize,
    used: usize,
    shift: (usize, usize),
    origin: (usize, usize),
    crop: (usize, usize),
    out: (usize, usize),
    output: u64,
    out_pitch: usize,
}

impl ReszPlan {
    /// The source line (in source lines, after the pre-decimation) that output line `y` reads.
    fn row(&self, y: usize) -> usize {
        (self.origin.1 + y * self.crop.1 / self.out.1) << self.shift.1
    }
}

/// What a start with a two-plane destination reads.
enum TwoPlaneSource {
    /// Its source planes, or, for an inline start, this two-plane RIFP inline picture.
    Picture(Option<YcPicture>),
    /// For an inline start: the lines of a RIFP RAW run without an output address,
    /// (pixels, lines), sampled as the run develops them ([`rifp_into_resz`]).
    Stream(usize, usize),
}

/// The checked geometry of one start with a two-plane destination.
struct TwoPlanePlan {
    geometry: String,
    /// The source planes and their pitch (not used for a stream).
    luma: u64,
    chroma: u64,
    pitch: usize,
    lines: usize,
    used: usize,
    shift: (usize, usize),
    origin: (usize, usize),
    crop: (usize, usize),
    out: (usize, usize),
    output: u64,
    out_chroma: u64,
    out_pitch: usize,
    /// Output luma lines for a chroma line.
    step: usize,
    /// Whether the output has 10-bit samples ([`ten_bit_line`]): bit 0 of the destination class.
    ten_bit: bool,
    /// Source luma lines for a chroma line.
    source_step: usize,
}

impl TwoPlanePlan {
    /// The source pixel that output pixel `x` reads.
    fn column(&self, x: usize) -> usize {
        (self.origin.0 + x * self.crop.0 / self.out.0) << self.shift.0
    }
    /// The source line that output line `y` reads.
    fn row(&self, y: usize) -> usize {
        (self.origin.1 + y * self.crop.1 / self.out.1) << self.shift.1
    }
    /// Write line `y` of an output plane. The model develops 8-bit samples, the upper bits of
    /// 10-bit ones.
    fn write(&self, cx: &mut Cx<'_>, plane: u64, y: usize, line: &[u8]) -> Result<(), String> {
        let at = plane + (y * self.out_pitch) as u64;
        if !self.ten_bit {
            return cx.ram_write(at, line);
        }
        let samples: Vec<u16> = line.iter().map(|sample| u16::from(*sample) << 2).collect();
        cx.ram_write(at, &ten_bit_line(&samples))
    }
}

/// An inline RESZ job that scales the lines of a RIFP run as the run delivers them (RCIZ: the
/// RIFP output goes straight into RESZ, with no picture in memory).
pub struct ReszStream {
    plan: ReszPlan,
    /// The next output line to write.
    next: usize,
    line: Vec<u8>,
}

impl ReszStream {
    /// RIFP output line `y` (packed 4:2:2, the stream width): write every output line that
    /// reads it. Lines arrive in order.
    pub fn feed(&mut self, cx: &mut Cx<'_>, y: usize, line: &[u8]) -> Result<(), String> {
        let p = &self.plan;
        while self.next < p.out.1 && p.row(self.next) == y {
            pick_422(line, p.shift.0, p.origin.0, p.crop.0, &mut self.line);
            cx.ram_write(p.output + (self.next * p.out_pitch) as u64, &self.line)?;
            self.next += 1;
        }
        Ok(())
    }
    /// The run ended: every output line must have been written.
    pub fn finish(self) -> Result<(), String> {
        if self.next < self.plan.out.1 {
            return Err(format!(
                "{}: the RIFP stream ended after output line {} of {}",
                self.plan.geometry, self.next, self.plan.out.1
            ));
        }
        Ok(())
    }
}

impl ReszJob {
    /// Scale this job's picture; `inline` replaces the source of an inline start.
    pub fn scale(&self, cx: &mut Cx<'_>, inline: Option<YcPicture>) -> Result<(), String> {
        let p = self.plan(Inline::Picture(inline))?;
        let bytes = cx.ram_bytes(p.source, p.pitch * (p.lines - 1) + 2 * p.used)?;
        cx.log(&p.geometry);
        scale_422(
            &bytes,
            p.pitch,
            p.shift,
            p.origin,
            p.crop,
            p.out,
            |y, line| cx.ram_write(p.output + (y * p.out_pitch) as u64, line),
        )
    }

    /// This inline job ([`ReszJob::inline_source`]) fed by a RIFP run whose packed 4:2:2 output of
    /// `stream` (pixels, lines) goes straight into RESZ (RCIZ, see the module notes).
    pub fn stream(&self, cx: &mut Cx<'_>, stream: (usize, usize)) -> Result<ReszStream, String> {
        let plan = self.plan(Inline::Stream(stream.0, stream.1))?;
        cx.log(&plan.geometry);
        let line = vec![0; 2 * plan.out.0];
        Ok(ReszStream {
            plan,
            next: 0,
            line,
        })
    }

    fn plan(&self, inline: Inline) -> Result<ReszPlan, String> {
        let word = |o: u64| self.words.get(&o).copied().unwrap_or(0);
        let address = |high: u64| u64::from(word(high + 4)) | (u64::from(word(high) & 7) << 32);
        let size = |w: u32| ((w & 0xffff) as usize + 1, (w >> 16) as usize + 1);
        let (src, dst) = (self.layout.source, self.layout.output);
        let (mut source, mut pitch) = (address(src), word(src + 0x10) as usize);
        let (output, out_pitch) = (address(dst), word(dst + 0x10) as usize);
        let name = self.layout.block;
        let from_rifp = self.inline_source();
        let mut stream = None;
        match inline {
            Inline::Stream(..) if !from_rifp => {
                return Err(format!(
                    "{name} {:#x}: a RIFP stream for a start with source address {source:#x}",
                    self.base
                ));
            }
            Inline::Stream(pixels, lines) => {
                stream = Some((pixels, lines));
                pitch = 2 * pixels;
            }
            Inline::Picture(_) if !from_rifp => {}
            Inline::Picture(inline) => {
                let picture = inline.ok_or_else(|| {
                    if self.layout.inline {
                        format!("{name} start with source address 0 (RCIZ inline) but no RIFP still output")
                    } else {
                        format!("{name} start with source address 0")
                    }
                })?;
                if picture.chroma.is_some() {
                    return Err(format!(
                        "{name} packed 4:2:2 start with source address 0, but the RIFP inline picture is \
                         two-plane ({picture:?})"
                    ));
                }
                (source, pitch) = (picture.address, picture.pitch as usize);
            }
        }
        let (width, lines) = size(word(0x14));
        // Pre-decimation shifts (+0x24 / +0x28 bits 16..17); the crop counts decimated
        // pixels and lines.
        let shift = (
            ((word(0x24) >> 16) & 3) as usize,
            ((word(0x28) >> 16) & 3) as usize,
        );
        let decimated = (width.div_ceil(1 << shift.0), lines.div_ceil(1 << shift.1));
        let origin = ((word(0x18) & 0xffff) as usize, (word(0x18) >> 16) as usize);
        let crop = match word(0x1c) {
            0 => (
                decimated.0 - origin.0.min(decimated.0),
                decimated.1 - origin.1.min(decimated.1),
            ),
            w => size(w),
        };
        let out = size(word(0x20));
        let geometry = format!(
            "{name} {:#x}: source {source:#x}{} pitch {pitch:#x} size {width}x{lines}, crop {crop:?} \
             at {origin:?}{}, output {out:?} at {output:#x} pitch {out_pitch:#x} (+0x10 {:#x})",
            self.base,
            match stream {
                Some((pixels, lines)) => format!(" (RIFP inline stream {pixels}x{lines})"),
                None if from_rifp => " (RIFP output)".into(),
                None => String::new(),
            },
            if shift == (0, 0) {
                String::new()
            } else {
                format!(" after decimation by ({}, {})", 1 << shift.0, 1 << shift.1)
            },
            word(0x10)
        );
        // The X-T5 4.31 still ResizeToRecordSize run programs a second source/destination plane
        // (RESZ +0xd8/+0xdc, +0xec/+0xf0) next to the packed 4:2:2 main plane that the JPEG main
        // encode reads (0x32e1e000, 2 bytes per pixel). Its format is not decoded: scale plane 0
        // only and name the second plane in the log line.
        let planes = [src + 8, src + 0xc, dst + 8, dst + 0xc];
        let geometry = if planes.iter().any(|&o| word(o) != 0) {
            format!(
                "{geometry}; second plane source {:#x}:{:#x} destination {:#x}:{:#x} not modelled",
                word(planes[0]),
                word(planes[1]),
                word(planes[2]),
                word(planes[3])
            )
        } else {
            geometry
        };
        // The setters (0x13bd86c, 0x13c06ac) write only bits 0..17 and a shift up to 2.
        let steps = [word(0x24), word(0x28)];
        if steps.iter().any(|w| w >> 18 != 0 || (w >> 16) & 3 == 3) {
            return Err(format!(
                "{geometry}: undecoded step words +0x24 {:#x} / +0x28 {:#x}",
                steps[0], steps[1]
            ));
        }
        // The block fetches source line y at the source address + y * pitch and reads the pixels
        // the crop reaches from there; the source size word is not bounded by the pitch. The
        // X-T5 4.31 playback full-size resizes program a source wider than the pitch: a JPEG
        // gives a 7760-pixel source, a 15488-byte (7744-pixel) pitch and a 7740-pixel crop, the
        // preview of a RAF a 4432-pixel source, a 0x2280-byte (4416-pixel) pitch and a
        // 4420-pixel crop. So a crop wider than the pitch reads on into the next line's bytes,
        // as the fetch addresses them; the read below covers the last line's whole crop. A RIFP
        // stream has no lines in memory: its crop must fit the stream line.
        let used = ((origin.0 + crop.0) << shift.0)
            .min(width)
            .next_multiple_of(2);
        if output == 0
            || crop.0 == 0
            || crop.1 == 0
            || origin.0 + crop.0 > decimated.0
            || origin.1 + crop.1 > decimated.1
            || out.0 % 2 != 0
            || pitch == 0
            || (stream.is_some() && pitch < 2 * used)
            || out_pitch < 2 * out.0
            // A stream has only the lines the RIFP run delivers.
            || stream.is_some_and(|(_, l)| (origin.1 + (out.1 - 1) * crop.1 / out.1) << shift.1 >= l)
        {
            return Err(format!("{geometry} is outside the modelled layout"));
        }
        Ok(ReszPlan {
            geometry,
            source,
            pitch,
            lines,
            used,
            shift,
            origin,
            crop,
            out,
            output,
            out_pitch,
        })
    }

    /// Whether this job writes a two-plane 4:2:0 picture (movie path, see the module notes):
    /// destination class 2 (+0x10 bits 5..4) with a second destination plane.
    pub fn two_plane(&self) -> bool {
        let word = |o: u64| self.words.get(&o).copied().unwrap_or(0);
        let dst = self.layout.output;
        (word(0x10) >> 4) & 3 == 2 && (word(dst + 0xc) != 0 || word(dst + 8) & 7 != 0)
    }

    /// Whether this job writes the two planes of a movie picture: destination class 2 (H.264) or
    /// 3 (H.265).
    pub fn movie_planes(&self) -> bool {
        self.two_plane() || self.class_three_inline()
    }

    /// Whether this job writes two planes with a chroma line for each luma line (destination class
    /// 1, an H.265 4:2:2 movie; X100VI 1.31 programs +0x10 = 0x10000111). An inline start of a
    /// still looks the same and gets a packed picture in this model, so this counts only for the
    /// start that a movie run of RIFP feeds.
    pub fn all_chroma_lines(&self) -> bool {
        let word = |o: u64| self.words.get(&o).copied().unwrap_or(0);
        let dst = self.layout.output;
        (word(0x10) >> 4) & 3 == 1
            && self.inline_source()
            && (word(dst + 0xc) != 0 || word(dst + 8) & 7 != 0)
    }

    /// Whether this job scales a class-3 RIFP movie stream: destination class 3 (+0x10 is
    /// 0x10000131, queued: the inline stream) and a second destination plane, on
    /// a block that takes the stream inline. The stream is the RAW movie frame, or the YC
    /// picture of a mode 2 run (H.265 4:2:0 at FHD), which the RIFP run that ends tells apart.
    pub fn class_three_inline(&self) -> bool {
        let word = |o| self.words.get(&o).copied().unwrap_or(0);
        let dst = self.layout.output;
        self.inline_stream
            && word(0x10) == 0x1000_0131
            && self.inline_source()
            && (word(dst + 8) & 7 != 0 || word(dst + 0xc) != 0)
    }

    /// Whether the source is the RIFP inline stream: a queued start ([`ReszJob::queued`]), or
    /// source address words that are zero.
    pub fn inline_source(&self) -> bool {
        let word = |o: u64| self.words.get(&o).copied().unwrap_or(0);
        let src = self.layout.source;
        self.queued() || (word(src) & 7 == 0 && word(src + 4) == 0)
    }

    /// Whether this start on a block that takes the RIFP output inline has +0x10 bit 28
    /// ([`RESZ_QUEUED`]): its source words were not programmed and are ignored.
    pub fn queued(&self) -> bool {
        (self.layout.inline || self.inline_stream)
            && self.words.get(&0x10).is_some_and(|w| w & RESZ_QUEUED != 0)
    }

    /// Scale a two-plane picture to the two-plane destination, nearest neighbour; the chroma
    /// plane takes the Cb, Cr pair at the chroma site of each output pixel pair. The source
    /// class (+0x10 bits 1..0) tells 4:2:2, which every movie mode programs, from 4:2:0.
    /// `inline` replaces the source of an inline start (the RIFP inline stream). Returns the log line.
    pub fn scale_two_plane(
        &self,
        cx: &mut Cx<'_>,
        inline: Option<YcPicture>,
    ) -> Result<String, String> {
        let p = self.two_plane_plan(TwoPlaneSource::Picture(inline))?;
        let luma = cx.ram_bytes(p.luma, p.pitch * (p.lines - 1) + p.used)?;
        let chroma_lines = p.lines.div_ceil(p.source_step);
        let chroma = cx.ram_bytes(p.chroma, p.pitch * (chroma_lines - 1) + p.used)?;
        let mut line = vec![0u8; p.out.0];
        for y in 0..p.out.1 {
            let at = p.row(y) * p.pitch;
            for (x, pixel) in line.iter_mut().enumerate() {
                *pixel = luma[at + p.column(x)];
            }
            p.write(cx, p.output, y, &line)?;
        }
        for y in 0..p.out.1.div_ceil(p.step) {
            let at = p.row(p.step * y) / p.source_step * p.pitch;
            for pair in 0..p.out.0 / 2 {
                let x = p.column(2 * pair) & !1;
                line[2 * pair] = chroma[at + x];
                line[2 * pair + 1] = chroma[at + x + 1];
            }
            p.write(cx, p.out_chroma, y, &line)?;
        }
        Ok(p.geometry)
    }

    /// Scale a class-3 inline RIFP movie stream. The stream uses limited-range
    /// 8-bit Y/Cb/Cr and the output, of 10-bit samples, stores Cb/Cr interleaved every second row.
    pub fn scale_raw_movie(
        &self,
        cx: &mut Cx<'_>,
        width: usize,
        lines: usize,
        sample: impl Fn(usize, usize) -> [i32; 3],
    ) -> Result<String, String> {
        if !self.class_three_inline() {
            return Err("RIFP RAW movie requires a class-3 inline RESZ start".into());
        }
        let size = self.words[&0x14];
        let source_width = (size & 0xffff) as usize + 1;
        let source_lines = (size >> 16) as usize + 1;
        let p = self.two_plane_plan(TwoPlaneSource::Stream(source_width, source_lines))?;
        // The source extent includes padding. Only the programmed crop needs
        // to hold active RIFP samples. Sampling the padding is unsupported.
        let last_column = (p.origin.0 + p.crop.0 - 1) << p.shift.0;
        let last_line = (p.origin.1 + p.crop.1 - 1) << p.shift.1;
        if last_column >= width || last_line >= lines {
            return Err(format!(
                "{} samples outside the active {width}x{lines} RIFP stream",
                p.geometry
            ));
        }
        if p.out.0 > 8192 || p.out.1 > 8192 || p.output == p.out_chroma {
            return Err("unsupported two-plane RAW movie destination geometry".into());
        }
        let mut row = vec![0; p.out.0];
        for y in 0..p.out.1 {
            for (x, pixel) in row.iter_mut().enumerate() {
                *pixel = sample(p.column(x), p.row(y))[0] as u8;
            }
            p.write(cx, p.output, y, &row)?;
            if y % 2 != 0 {
                continue;
            }
            for (pair, chroma) in row.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let x = p.column(2 * pair) & !1;
                let y = p.row(y) & !1;
                let color = sample(x, y);
                *chroma = [color[1] as u8, color[2] as u8];
            }
            p.write(cx, p.out_chroma, y / 2, &row)?;
        }
        Ok(p.geometry)
    }

    /// The checked geometry of a start that writes a two-plane picture.
    fn two_plane_plan(&self, source: TwoPlaneSource) -> Result<TwoPlanePlan, String> {
        let word = |o: u64| self.words.get(&o).copied().unwrap_or(0);
        let address = |high: u64| u64::from(word(high + 4)) | (u64::from(word(high) & 7) << 32);
        let size = |w: u32| ((w & 0xffff) as usize + 1, (w >> 16) as usize + 1);
        let (src, dst) = (self.layout.source, self.layout.output);
        let name = self.layout.block;
        let (mut luma, mut chroma, mut pitch) =
            (address(src), address(src + 8), word(src + 0x10) as usize);
        let from_rifp = self.inline_source();
        let (mut width, mut lines) = size(word(0x14));
        let mut stream = None;
        match source {
            TwoPlaneSource::Stream(..) if !from_rifp => {
                return Err(format!(
                    "{name} {:#x}: a RIFP stream for a two-plane start with source address {luma:#x}",
                    self.base
                ));
            }
            TwoPlaneSource::Stream(pixels, stream_lines) => {
                if width > pixels || lines > stream_lines {
                    return Err(format!(
                        "{name} {:#x}: source size {width}x{lines} exceeds the RIFP inline stream \
                         {pixels}x{stream_lines}",
                        self.base
                    ));
                }
                stream = Some((pixels, stream_lines));
            }
            TwoPlaneSource::Picture(_) if !from_rifp => {}
            TwoPlaneSource::Picture(inline) => {
                let picture = inline.ok_or_else(|| {
                    format!("{name} {:#x}: two-plane start with source address 0 but no RIFP inline picture", self.base)
                })?;
                let Some(c) = picture.chroma else {
                    return Err(format!(
                        "{name} {:#x}: two-plane start with source address 0 but the RIFP inline picture is \
                         packed 4:2:2 ({picture:?})",
                        self.base
                    ));
                };
                // The source extent includes RIFP's padding (X100VI 1.31 4K: 3888x2226 for the
                // 3876x2225 picture of its window). Only the crop needs to be in the picture.
                width = width.min(picture.width as usize);
                lines = lines.min(picture.lines as usize);
                (luma, chroma, pitch) = (picture.address, c, picture.pitch as usize);
            }
        }
        let shift = (
            ((word(0x24) >> 16) & 3) as usize,
            ((word(0x28) >> 16) & 3) as usize,
        );
        let decimated = (width.div_ceil(1 << shift.0), lines.div_ceil(1 << shift.1));
        let origin = ((word(0x18) & 0xffff) as usize, (word(0x18) >> 16) as usize);
        let crop = match word(0x1c) {
            0 => (
                decimated.0 - origin.0.min(decimated.0),
                decimated.1 - origin.1.min(decimated.1),
            ),
            w => size(w),
        };
        let out = size(word(0x20));
        let (output, out_chroma, out_pitch) =
            (address(dst), address(dst + 8), word(dst + 0x10) as usize);
        let step = if self.all_chroma_lines() { 1 } else { 2 };
        let ten_bit = word(0x10) & 0x10 != 0;
        let source_step = if word(0x10) & 2 != 0 { 2 } else { 1 };
        let chroma_format = |step| if step == 1 { "4:2:2" } else { "4:2:0" };
        let geometry = format!(
            "{name} {:#x}: two-plane {} source {} size {width}x{lines}, crop {crop:?} at {origin:?}{}, \
             {}{} output {out:?} at {output:#x} / {out_chroma:#x} pitch {out_pitch:#x} (+0x10 {:#x})",
            self.base,
            chroma_format(source_step),
            match stream {
                Some((pixels, stream_lines)) =>
                    format!("RIFP inline stream {pixels}x{stream_lines}"),
                None => format!(
                    "{luma:#x} / {chroma:#x}{} pitch {pitch:#x}",
                    if from_rifp { " (RIFP inline)" } else { "" }
                ),
            },
            if shift == (0, 0) {
                String::new()
            } else {
                format!(" after decimation by ({}, {})", 1 << shift.0, 1 << shift.1)
            },
            if ten_bit { "10-bit " } else { "" },
            chroma_format(step),
            word(0x10)
        );
        let steps = [word(0x24), word(0x28)];
        let used = ((origin.0 + crop.0) << shift.0)
            .min(width)
            .next_multiple_of(2);
        if steps.iter().any(|w| w >> 18 != 0 || (w >> 16) & 3 == 3)
            || (stream.is_none() && (luma == 0 || chroma == 0 || pitch < used))
            || output == 0
            || out_chroma == 0
            || crop.0 == 0
            || crop.1 == 0
            || origin.0 + crop.0 > decimated.0
            || origin.1 + crop.1 > decimated.1
            || out.0 % 2 != 0
            || out_pitch < if ten_bit { ten_bit_bytes(out.0) } else { out.0 }
        {
            return Err(format!("{geometry} is outside the modelled layout"));
        }
        Ok(TwoPlanePlan {
            geometry,
            luma,
            chroma,
            pitch,
            lines,
            used,
            shift,
            origin,
            crop,
            out,
            output,
            out_chroma,
            out_pitch,
            step,
            ten_bit,
            source_step,
        })
    }
}

impl ReszJob {
    /// Whether this job reads a picture of two planes and writes a packed one: a second source
    /// plane, a destination that is not two-plane, source words that were programmed (not a
    /// queued start), and a source class in +0x10 bits 1..0. Bit 1 is 4:2:0, which has half as
    /// many chroma lines; bit 0 is 10-bit samples, three in a word. So class 2 is the picture of
    /// an H.264 movie, 3 that of an H.265 4:2:0 one and 1 that of an H.265 4:2:2 one (X100VI
    /// 1.31 playback and thumbnails). Class 0 is the packed 8-bit picture of a still; it keeps
    /// the second plane of an earlier job in its words.
    pub fn two_plane_source(&self) -> bool {
        let word = |o: u64| self.words.get(&o).copied().unwrap_or(0);
        let src = self.layout.source;
        word(0x10) & 3 != 0
            && (word(src + 0xc) != 0 || word(src + 8) & 7 != 0)
            && !self.two_plane()
            && !self.queued()
    }

    /// Scale a two-plane source (Y plane and interleaved Cb, Cr plane at one pitch, 4:2:0 or
    /// 4:2:2) to a packed 8-bit 4:2:2 destination, nearest neighbour: output pixel pair
    /// (2p, 2p + 1) of line y takes the luma of its two source pixels and the Cb, Cr pair of the
    /// chroma site of source pixel 2p on the source line, or on chroma line (source line) / 2 of
    /// 4:2:0. Of 10-bit samples ([`ten_bit_sample`]) it takes the upper eight bits.
    pub fn scale_from_two_plane(&self, cx: &mut Cx<'_>) -> Result<String, String> {
        let word = |o: u64| self.words.get(&o).copied().unwrap_or(0);
        let address = |high: u64| u64::from(word(high + 4)) | (u64::from(word(high) & 7) << 32);
        let size = |w: u32| ((w & 0xffff) as usize + 1, (w >> 16) as usize + 1);
        let (src, dst) = (self.layout.source, self.layout.output);
        let name = self.layout.block;
        let (luma, chroma, pitch) = (address(src), address(src + 8), word(src + 0x10) as usize);
        let (width, lines) = size(word(0x14));
        let shift = (
            ((word(0x24) >> 16) & 3) as usize,
            ((word(0x28) >> 16) & 3) as usize,
        );
        let decimated = (width.div_ceil(1 << shift.0), lines.div_ceil(1 << shift.1));
        let origin = ((word(0x18) & 0xffff) as usize, (word(0x18) >> 16) as usize);
        let crop = match word(0x1c) {
            0 => (
                decimated.0 - origin.0.min(decimated.0),
                decimated.1 - origin.1.min(decimated.1),
            ),
            w => size(w),
        };
        let out = size(word(0x20));
        let (output, out_pitch) = (address(dst), word(dst + 0x10) as usize);
        let ten_bit = word(0x10) & 1 != 0;
        // Luma lines for a chroma line.
        let step = if word(0x10) & 2 != 0 { 2 } else { 1 };
        let geometry = format!(
            "{name} {:#x}: two-plane {}{} source {luma:#x} / {chroma:#x} pitch {pitch:#x} size \
             {width}x{lines}, crop {crop:?} at {origin:?}{}, packed 4:2:2 output {out:?} at {output:#x} \
             pitch {out_pitch:#x} (+0x10 {:#x}){}",
            self.base,
            if ten_bit { "10-bit " } else { "" },
            if step == 2 { "4:2:0" } else { "4:2:2" },
            if shift == (0, 0) {
                String::new()
            } else {
                format!(" after decimation by ({}, {})", 1 << shift.0, 1 << shift.1)
            },
            word(0x10),
            // As for the packed jobs: a second destination plane next to a packed destination
            // is named and not written.
            match address(dst + 8) {
                0 => String::new(),
                second => format!("; second destination plane {second:#x} not modelled"),
            }
        );
        let steps = [word(0x24), word(0x28)];
        let used = ((origin.0 + crop.0) << shift.0)
            .min(width)
            .next_multiple_of(2);
        let used = if ten_bit { ten_bit_bytes(used) } else { used };
        let sample = |plane: &[u8], line: usize, x: usize| {
            let line = &plane[line * pitch..];
            if ten_bit {
                (ten_bit_sample(line, x) >> 2) as u8
            } else {
                line[x]
            }
        };
        if steps.iter().any(|w| w >> 18 != 0 || (w >> 16) & 3 == 3)
            || luma == 0
            || chroma == 0
            || output == 0
            || crop.0 == 0
            || crop.1 == 0
            || origin.0 + crop.0 > decimated.0
            || origin.1 + crop.1 > decimated.1
            || out.0 % 2 != 0
            || pitch < used
            || out_pitch < 2 * out.0
        {
            return Err(format!("{geometry} is outside the modelled layout"));
        }
        let luma = cx.ram_bytes(luma, pitch * (lines - 1) + used)?;
        let chroma = cx.ram_bytes(chroma, pitch * (lines.div_ceil(step) - 1) + used)?;
        let column = |x: usize| ((origin.0 + x * crop.0 / out.0) << shift.0).min(width - 1);
        let row = |y: usize| ((origin.1 + y * crop.1 / out.1) << shift.1).min(lines - 1);
        let mut line = vec![0u8; 2 * out.0];
        for y in 0..out.1 {
            let source = row(y);
            for pair in 0..out.0 / 2 {
                let x = column(2 * pair);
                line[4 * pair] = sample(&luma, source, x);
                line[4 * pair + 1] = sample(&luma, source, column(2 * pair + 1));
                line[4 * pair + 2] = sample(&chroma, source / step, x & !1);
                line[4 * pair + 3] = sample(&chroma, source / step, x | 1);
            }
            cx.ram_write(output + (y * out_pitch) as u64, &line)?;
        }
        Ok(geometry)
    }
}

fn pixels_lines(word: u32) -> (usize, usize) {
    ((word & 0xffff) as usize, (word >> 16) as usize)
}

/// Nearest-neighbour scale of packed 4:2:2 `source` (pitch `pitch`) from the crop at `origin`
/// of `crop` (pixels, lines) to `out` (pixels, lines), written line by line to `write`. The
/// origin and crop count source pixels and lines decimated by `1 << shift`.
fn scale_422(
    source: &[u8],
    pitch: usize,
    shift: (usize, usize),
    origin: (usize, usize),
    crop: (usize, usize),
    out: (usize, usize),
    mut write: impl FnMut(usize, &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let mut line = vec![0u8; out.0 * 2];
    for y in 0..out.1 {
        let row = &source[((origin.1 + y * crop.1 / out.1) << shift.1) * pitch..];
        pick_422(row, shift.0, origin.0, crop.0, &mut line);
        write(y, &line)?;
    }
    Ok(())
}

/// One output line of [`scale_422`]: `line.len() / 2` pixels from the packed 4:2:2 source line
/// `row`, from the crop at `origin` of `crop` pixels (decimated by `1 << shift`), nearest
/// neighbour; each output pixel pair takes the chroma of its first pixel's source pair.
fn pick_422(row: &[u8], shift: usize, origin: usize, crop: usize, line: &mut [u8]) {
    let out = line.len() / 2;
    for pair in 0..out / 2 {
        let x = [0, 1].map(|i| (origin + (2 * pair + i) * crop / out) << shift);
        line[pair * 4] = row[x[0] / 2 * 4 + x[0] % 2];
        line[pair * 4 + 1] = row[x[1] / 2 * 4 + x[1] % 2];
        line[pair * 4 + 2] = row[x[0] / 2 * 4 + 2];
        line[pair * 4 + 3] = row[x[0] / 2 * 4 + 3];
    }
}

/// One RIFP still run (see the module notes) from the words `word` gives; `raw` is the
/// still channel's last RAW and `default_cfa` is the sensor's declared color filter array
/// when a RAW-input run has no matching still channel RAW. Returns the picture it wrote.
pub fn rifp_run(
    cx: &mut Cx<'_>,
    word: impl Fn(u64) -> u32,
    raw: Option<StillRaw>,
    default_cfa: xtrans::Cfa,
) -> Result<YcPicture, String> {
    rifp_run_with_lut(
        cx,
        word,
        raw,
        default_cfa,
        None,
        super::colour::CardRawCalibration::default(),
    )
}

/// One RIFP still run with an optional `0xff960000..0xff96d000` film 3D LUT memory.
pub fn rifp_run_with_lut(
    cx: &mut Cx<'_>,
    word: impl Fn(u64) -> u32,
    raw: Option<StillRaw>,
    default_cfa: xtrans::Cfa,
    film_lut: Option<&super::colour::FilmLutMemory>,
    calibration: super::colour::CardRawCalibration,
) -> Result<YcPicture, String> {
    let output = u64::from(word(0x40)) | (u64::from(word(0x44) & 7) << 32);
    let out_pitch = (word(0x50) & 0xfffff) as usize;
    let out = rifp_lines(
        cx,
        &word,
        raw,
        default_cfa,
        Some(out_pitch),
        None,
        film_lut,
        calibration,
        |cx, y, line| cx.ram_write(output + (y * out_pitch) as u64, line),
    )?;
    capture_run(cx, &word, output, out_pitch, out)?;
    Ok(YcPicture {
        address: output,
        pitch: out_pitch as u64,
        width: out.0 as u32,
        lines: out.1 as u32,
        chroma: None,
    })
}

/// Observation of the image processor's input and output (`XT5_RIFP_CAPTURE=DIR`): each RIFP
/// still run with an output picture writes `rifp-N.json` (the run's geometry, mode word and
/// colour path words), `rifp-N-input.bin` (the input buffer as the run read it from DRAM,
/// input pitch) and `rifp-N-output.bin` (the output picture read back from DRAM, output
/// pitch; packed 4:2:2 for a develop run) into the directory. `N` counts runs from 0.
fn capture_run(
    cx: &mut Cx<'_>,
    word: &impl Fn(u64) -> u32,
    output: u64,
    out_pitch: usize,
    out: (usize, usize),
) -> Result<(), String> {
    static RUNS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let Some(directory) = std::env::var_os("XT5_RIFP_CAPTURE").filter(|path| !path.is_empty())
    else {
        return Ok(());
    };
    let directory = std::path::PathBuf::from(directory);
    let run = RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let input = u64::from(word(0x0c)) | (u64::from(word(0x10) & 7) << 32);
    let pitch = word(0x1c) as usize;
    let (width, lines) = pixels_lines(word(0x20));
    let write = |name: String, bytes: &[u8]| {
        std::fs::create_dir_all(&directory)
            .and_then(|()| std::fs::write(directory.join(&name), bytes))
            .map_err(|e| format!("XT5_RIFP_CAPTURE {name}: {e}"))
    };
    if lines != 0 && pitch != 0 {
        write(
            format!("rifp-{run}-input.bin"),
            &cx.ram_bytes(input, pitch * lines)?,
        )?;
    }
    if out.1 != 0 && out_pitch != 0 {
        write(
            format!("rifp-{run}-output.bin"),
            &cx.ram_bytes(output, out_pitch * out.1)?,
        )?;
    }
    let colour: Vec<String> = (0x4000u64..0xa000)
        .step_by(4)
        .filter(|offset| word(*offset) != 0)
        .map(|offset| format!("\"{:#x}\":\"{:#x}\"", 0xffd02000 + offset, word(offset)))
        .collect();
    let json = format!(
        "{{\"run\":{run},\"ticks\":{},\"mode\":\"{:#x}\",\"input\":{{\"address\":\"{input:#x}\",\"pitch\":{pitch},\
         \"width\":{width},\"lines\":{lines}}},\"output\":{{\"address\":\"{output:#x}\",\"pitch\":{out_pitch},\
         \"width\":{},\"lines\":{}}},\"words\":{{{}}}}}\n",
        cx.now(),
        word(0x08),
        out.0,
        out.1,
        colour.join(",")
    );
    write(format!("rifp-{run}.json"), json.as_bytes())
}

/// Mode word (+0x08) bit of a RIFP run that writes RAW samples instead of developing them (see
/// the module notes).
pub const RIFP_MODE_RAW_OUTPUT: u32 = 1 << 2;
/// Mode word (+0x08) bits 18..16 of a RIFP run whose input is RAW samples: every observed RAW
/// run has 2 there (0x11220000, 0x11220004, 0x11221000, 0x10220010) and the packed 4:2:2 copy
/// has 0 (0x10002002). The setter 0x2c52590 builds the word from eleven fields: bits 1..0,
/// 2 (RAW output), 4 (inline to RESZ), 8, 13..12, 14, 18..16, 21..19, 24 (output DMA), 28.
pub const RIFP_MODE_INPUT_RAW: u32 = 2;

/// One RIFP RAW-to-RAW run (see the module notes): when the mode sets
/// [`RIFP_MODE_RAW_OUTPUT`], the run has an output address and its input is inside `raw`, copy
/// the crop's samples (14-bit, in 16-bit little-endian containers) to the output and return
/// the derived still RAW; otherwise `None` (the run is developed or copied as before).
pub fn rifp_raw_copy(
    cx: &mut Cx<'_>,
    word: impl Fn(u64) -> u32,
    raw: Option<StillRaw>,
) -> Result<Option<StillRaw>, String> {
    let address = |low, high| u64::from(word(low)) | (u64::from(word(high) & 7) << 32);
    let (input, pitch) = (address(0x0c, 0x10), word(0x1c) as usize);
    let output = address(0x40, 0x44);
    let out_pitch = (word(0x50) & 0xfffff) as usize;
    let Some(r) = raw.filter(|r| {
        word(0x08) & RIFP_MODE_RAW_OUTPUT != 0
            && output != 0
            && r.pitch as usize == pitch
            && input >= r.address
            && input < r.address + r.pitch * u64::from(r.lines)
    }) else {
        return Ok(None);
    };
    let ((width, lines), origin, crop, out) = rifp_window(&word);
    let geometry = format!(
        "RIFP RAW-to-RAW run: input {input:#x} pitch {pitch:#x} size {width}x{lines}, crop {crop:?} \
         at {origin:?}, output {out:?} at {output:#x} pitch {out_pitch:#x} (+0x08 mode {:#x})",
        word(0x08)
    );
    let line = if r.packed12 {
        xtrans::packed12_bytes(width)
    } else {
        2 * width
    };
    if width == 0
        || lines == 0
        || crop.0 == 0
        || crop.1 == 0
        || origin.0 + crop.0 > width
        || origin.1 + crop.1 > lines
        || out != crop
        || out_pitch < 2 * out.0
        || pitch < line
    {
        return Err(format!(
            "{geometry} is outside the modelled layout (a RAW copy does not scale)"
        ));
    }
    let offset = input - r.address;
    let column = offset % r.pitch;
    if r.packed12 && column % 3 != 0 {
        return Err(format!(
            "{geometry}: packed 12-bit input starts inside a sample pair"
        ));
    }
    let sample = if r.packed12 {
        column / 3 * 2
    } else {
        column / 2
    };
    let tile = r.cfa.tile_size();
    let phase = (
        (usize::from(r.phase.0) + (offset / r.pitch) as usize) % tile,
        (usize::from(r.phase.1) + sample as usize) % tile,
    );
    let bytes = cx.ram_bytes(input, pitch * (lines - 1) + line)?;
    let window = if r.packed12 {
        xtrans::Raw::packed12(&bytes, pitch, width, lines, phase, r.cfa)
    } else {
        xtrans::Raw::new(&bytes, pitch, width, lines, phase, r.cfa)
    }
    .map_err(|e| format!("{geometry}: {e}"))?;
    let mut samples = vec![0u8; 2 * out.0];
    for y in 0..out.1 {
        for (x, container) in samples.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            *container = window.sample_at(origin.0 + x, origin.1 + y).to_le_bytes();
        }
        cx.ram_write(output + (y * out_pitch) as u64, &samples)?;
    }
    let derived = StillRaw {
        address: output,
        pitch: out_pitch as u64,
        width: out.0 as u32,
        lines: out.1 as u32,
        packed12: false,
        phase: (
            ((phase.0 + origin.1) % r.cfa.tile_size()) as u8,
            ((phase.1 + origin.0) % r.cfa.tile_size()) as u8,
        ),
        cfa: r.cfa,
        exposure: r.exposure,
    };
    cx.log(&format!(
        "{geometry} copies {} RAW at site {phase:?}: derived 16-bit RAW at site {:?}, exposure {:.3} x reference",
        if r.packed12 { "packed 12-bit" } else { "16-bit" },
        derived.phase,
        derived.exposure
    ));
    Ok(Some(derived))
}

/// One RIFP still run without an output address (RCIZ, see the module notes): its output lines
/// go straight into the inline RESZ `job` that waits for it, which scales them to its
/// destination. Nothing else is written.
///
/// A job with a two-plane 4:2:0 destination ([`ReszJob::two_plane`], the movie path's RAW
/// modes) takes the run's whole input as the stream ([`super::movie`]): each destination line
/// is developed at the input pixels RESZ samples, its luma goes to the Y plane and the Cb, Cr
/// pairs of every other line go to the C plane.
pub fn rifp_into_resz(
    cx: &mut Cx<'_>,
    word: impl Fn(u64) -> u32,
    raw: Option<StillRaw>,
    default_cfa: xtrans::Cfa,
    job: &ReszJob,
) -> Result<(), String> {
    rifp_into_resz_with_lut(
        cx,
        word,
        raw,
        default_cfa,
        job,
        None,
        super::colour::CardRawCalibration::default(),
    )
}

/// [`rifp_into_resz`] with an optional `0xff960000..0xff96d000` film 3D LUT memory.
pub fn rifp_into_resz_with_lut(
    cx: &mut Cx<'_>,
    word: impl Fn(u64) -> u32,
    raw: Option<StillRaw>,
    default_cfa: xtrans::Cfa,
    job: &ReszJob,
    film_lut: Option<&super::colour::FilmLutMemory>,
    calibration: super::colour::CardRawCalibration,
) -> Result<(), String> {
    if job.movie_planes() || super::movie::rifp_whole_frame(&word) && job.all_chroma_lines() {
        let (width, lines) = pixels_lines(word(0x20));
        let p = job.two_plane_plan(TwoPlaneSource::Stream(width, lines))?;
        cx.log(&p.geometry);
        let sampling = Sampling {
            out: p.out,
            rows: (0..p.out.1).map(|y| p.row(y)).collect(),
            columns: (0..p.out.0).map(|x| p.column(x)).collect(),
        };
        let (mut luma, mut chroma) = (vec![0u8; p.out.0], vec![0u8; p.out.0]);
        rifp_lines(
            cx,
            &word,
            raw,
            default_cfa,
            None,
            Some(&sampling),
            film_lut,
            calibration,
            |cx, y, line| {
                for (pair, yc) in line.as_chunks::<4>().0.iter().enumerate() {
                    luma[2 * pair..2 * pair + 2].copy_from_slice(&yc[..2]);
                    chroma[2 * pair..2 * pair + 2].copy_from_slice(&yc[2..]);
                }
                p.write(cx, p.output, y, &luma)?;
                if y % p.step == 0 {
                    p.write(cx, p.out_chroma, y / p.step, &chroma)?;
                }
                Ok(())
            },
        )?;
        return Ok(());
    }
    let (_, _, _, out) = rifp_window(&word);
    let mut stream = job.stream(cx, out)?;
    rifp_lines(
        cx,
        &word,
        raw,
        default_cfa,
        None,
        None,
        film_lut,
        calibration,
        |cx, y, line| stream.feed(cx, y, line),
    )?;
    stream.finish()
}

/// The input pixels a RIFP run develops when RESZ resamples its inline stream: output line `y`
/// takes input line `rows[y]`, output pixel `x` input pixel `columns[x]`.
struct Sampling {
    out: (usize, usize),
    rows: Vec<usize>,
    columns: Vec<usize>,
}

/// The input size, crop origin, crop size and output size of a RIFP run (+0x20..+0x2c, see the
/// module notes), each (pixels, lines).
#[allow(clippy::type_complexity)]
fn rifp_window(
    word: &impl Fn(u64) -> u32,
) -> (
    (usize, usize),
    (usize, usize),
    (usize, usize),
    (usize, usize),
) {
    let (width, lines) = pixels_lines(word(0x20));
    let origin = pixels_lines(word(0x24));
    let crop = match pixels_lines(word(0x28)) {
        (0, _) | (_, 0) => (
            width.saturating_sub(origin.0),
            lines.saturating_sub(origin.1),
        ),
        crop => crop,
    };
    let out = match pixels_lines(word(0x2c)) {
        (0, _) | (_, 0) => crop,
        out => out,
    };
    ((width, lines), origin, crop, out)
}

/// Develop (or copy) a RIFP still run and hand each output line to `emit`, in order. With
/// `out_pitch` the run has an output picture at that pitch; without it the output is the
/// inline stream to RESZ. With `sampling` (a RAW run only) the output is the whole input,
/// sampled as given, and the window words +0x24..+0x2c are not read. Returns the output size
/// (pixels, lines).
#[allow(clippy::too_many_arguments)]
fn rifp_lines(
    cx: &mut Cx<'_>,
    word: &impl Fn(u64) -> u32,
    raw: Option<StillRaw>,
    default_cfa: xtrans::Cfa,
    out_pitch: Option<usize>,
    sampling: Option<&Sampling>,
    film_lut: Option<&super::colour::FilmLutMemory>,
    calibration: super::colour::CardRawCalibration,
    mut emit: impl FnMut(&mut Cx<'_>, usize, &[u8]) -> Result<(), String>,
) -> Result<(usize, usize), String> {
    let address = |low, high| u64::from(word(low)) | (u64::from(word(high) & 7) << 32);
    let (input, pitch) = (address(0x0c, 0x10), word(0x1c) as usize);
    let output = address(0x40, 0x44);
    let card_raw = raw.is_none();
    let ((width, lines), origin, crop, out) = match sampling {
        Some(sampling) => {
            let size = pixels_lines(word(0x20));
            (size, (0, 0), size, sampling.out)
        }
        None => rifp_window(word),
    };
    let develop = raw
        .filter(|r| {
            r.pitch as usize == pitch
                && input >= r.address
                && input < r.address + r.pitch * u64::from(r.lines)
        })
        // A RAW the still channel did not write (in-camera RAW conversion: the RAF payload,
        // read from the card and copied by CopyCropRaw): the mode word says RAW input.
        .or_else(|| {
            (word(0x08) >> 16 & 7 == RIFP_MODE_INPUT_RAW && pitch >= 2 * width && width != 0).then(
                || {
                    StillRaw {
                        address: input,
                        pitch: pitch as u64,
                        width: width as u32,
                        lines: lines as u32,
                        packed12: false,
                        // The RAF payload starts where the RAW-to-RAW copy of the sensor frame
                        // started; taken as the first sample of this input.
                        phase: xtrans::XT5_RAF_SITE,
                        cfa: default_cfa,
                        // The exposure of the session's last still picture, if any (a RAF this
                        // run recorded); the file's own exposure is not read. A card RAW the
                        // sensor channel never recorded develops at the body's calibrated card
                        // RAW level gain (`picture_calibration`), or 1.0 without one.
                        exposure: raw.map_or_else(|| calibration.exposure(), |r| r.exposure),
                    }
                },
            )
        });
    // An input in the still RAW takes its layout; any other input with a pitch of 1.5 up to
    // (not including) 2 bytes a sample would be packed 12-bit RAW (see the module notes).
    let packed12 = develop.map_or(2 * pitch >= 3 * width && pitch < 2 * width, |r| r.packed12);
    let geometry = || {
        format!(
            "RIFP still run: input {input:#x} pitch {pitch:#x} size {width}x{lines} \
             (+0x20 {:#x}), crop {crop:?} at {origin:?}, output {out:?} {} (+0x08 mode {:#x})",
            word(0x20),
            match out_pitch {
                Some(out_pitch) => format!("at {output:#x} pitch {out_pitch:#x}"),
                None => "inline to RESZ (RCIZ)".into(),
            },
            word(0x08)
        )
    };
    if width == 0
        || lines == 0
        || crop.0 == 0
        || crop.1 == 0
        || origin.0 + crop.0 > width
        || origin.1 + crop.1 > lines
        || out.0 < 2
        || out.0 % 2 != 0
        || out_pitch.is_some_and(|p| p < 2 * out.0)
        || (!packed12 && pitch < 2 * width)
        || sampling.is_some_and(|s| {
            s.rows.len() != out.1
                || s.columns.len() != out.0
                || s.rows.iter().any(|&y| y >= lines)
                || s.columns.iter().any(|&x| x >= width)
        })
    {
        return Err(format!("{} is outside the modelled layout", geometry()));
    }
    let line = if packed12 {
        xtrans::packed12_bytes(width)
    } else {
        2 * width
    };
    if packed12 && pitch < line {
        return Err(format!("{} is outside the modelled layout", geometry()));
    }
    let bytes = cx.ram_bytes(input, pitch * (lines - 1) + line)?;
    if packed12 && develop.is_none() {
        return Err(format!(
            "{}: a packed 12-bit input pitch outside the still channel's packed RAW is not modelled",
            geometry()
        ));
    }
    if let Some(r) = develop {
        let offset = input - r.address;
        let column = offset % r.pitch;
        if packed12 && column % 3 != 0 {
            return Err(format!(
                "{}: packed 12-bit input starts inside a sample pair",
                geometry()
            ));
        }
        let sample = if packed12 { column / 3 * 2 } else { column / 2 };
        let tile = r.cfa.tile_size();
        let phase = (
            (usize::from(r.phase.0) + (offset / r.pitch) as usize) % tile,
            (usize::from(r.phase.1) + sample as usize) % tile,
        );
        let raw = if packed12 {
            xtrans::Raw::packed12(&bytes, pitch, width, lines, phase, r.cfa)
        } else {
            xtrans::Raw::new(&bytes, pitch, width, lines, phase, r.cfa)
        }
        .map_err(|e| format!("{}: {e}", geometry()))?
        .with_response(xtrans::Response::xt5(r.exposure));
        // The colour path words of this run (RIFP sub-block pages); a path the firmware left
        // at the declared law keeps the declared development.
        let path = super::colour::ColourPath::from_words(word);
        let path = if card_raw {
            // A RAW the still channel did not record (the in-camera RAW conversion of a card
            // RAF) runs the whole XP5 colour model on every body: each stage below reads the
            // registers this run programs and is inert when its enable is clear or its words
            // are the identity. The 3D table is the first-set selector's answer (the table its
            // pointer names, or none); the lens-shading field is the radial table the run
            // programs, else the body's calibrated quadratic field (`picture_calibration`),
            // else none.
            let lut = super::colour::first_set_lut(word, |address, size| {
                cx.ram_bytes(address, size).ok()
            });
            let exposure = calibration.exposure();
            let shading = super::colour::Shading::radial(raw.width(), raw.lines(), word, exposure)
                .or_else(|| {
                    calibration.shading.map(|c| {
                        super::colour::Shading::quadratic(c, raw.width(), raw.lines(), exposure)
                    })
                });
            let path = path
                .with_gain_row(word)
                .with_lut(lut)
                .with_group13(word)
                .with_luma_filter(word)
                .with_extra_colour(word)
                .with_selective_colour(word);
            // The bilinear same-colour stencil and the colour-ratio refinement are the
            // X-Trans law of this calibration; a Bayer window keeps the nearest-site law.
            let path = if raw.cfa() == xtrans::Cfa::XTrans {
                path.with_bilinear().with_chroma_ratio()
            } else {
                path
            };
            match shading {
                Some(shading) => path.with_shading(shading),
                None => path,
            }
        } else {
            path.with_lut(
                film_lut.and_then(|mem| super::colour::FilmLut::from_words(|o| mem.word(o))),
            )
        };
        cx.log(&format!(
            "{} develops {} RAW at site {phase:?}, exposure {:.3} x reference; colour path: {}{}",
            geometry(),
            if packed12 { "packed 12-bit" } else { "16-bit" },
            r.exposure,
            path.describe(),
            if path.is_declared() {
                " (declared law)"
            } else {
                ""
            }
        ));
        // The linear level tables of the run. With a lens-shading stage the develop multiplies
        // the unclamped linear level of every sample by the field and the exposure before the
        // clip (`colour`'s module notes), so it uses the unclamped f64 table at exposure 1.0;
        // a path without shading uses the rounded table at the run's own exposure.
        let (levels, linear) = if path.is_declared() {
            (None, None)
        } else if path.shading.is_some() {
            (
                None,
                Some(super::colour::linear_levels_unclipped(
                    &xtrans::Response::xt5(1.0),
                )),
            )
        } else {
            (
                Some(super::colour::linear_levels(&xtrans::Response::xt5(
                    r.exposure,
                ))),
                None,
            )
        };
        let developed =
            |line_y: usize, pixels: usize, column: &dyn Fn(usize) -> usize| match &linear {
                Some(linear) => super::colour::develop_422_line_unclipped(
                    &raw, &path, linear, line_y, pixels, column,
                ),
                None => super::colour::develop_422_line(
                    &raw,
                    &path,
                    levels.as_ref().expect("levels of the plain path"),
                    line_y,
                    pixels,
                    column,
                ),
            };
        match (
            path.luma_filter.as_ref(),
            levels.is_some() || linear.is_some(),
        ) {
            // The 9 x 9 luma low-pass (`0xffd07100` bit 8, the ACROS develop pass) filters the
            // developed 8-bit luma plane, so the run develops its whole output picture first
            // and emits the filtered lines afterwards.
            (Some(filter), true) => {
                let (pixels, height) = out;
                let mut luma = vec![0u8; pixels * height];
                let mut chroma = vec![0u8; pixels * height];
                for y in 0..height {
                    let line_y = sampling.map_or(origin.1 + y * crop.1 / height, |s| s.rows[y]);
                    let column = |x: usize| {
                        sampling.map_or(origin.0 + x * crop.0 / pixels, |s| s.columns[x])
                    };
                    let line = developed(line_y, pixels, &column);
                    for (pair, yc) in line.as_chunks::<4>().0.iter().enumerate() {
                        let at = y * pixels + 2 * pair;
                        luma[at] = yc[0];
                        luma[at + 1] = yc[1];
                        chroma[at] = yc[2];
                        chroma[at + 1] = yc[3];
                    }
                }
                let filtered = filter.plane(&luma, pixels, height);
                let mut line = vec![0u8; 2 * pixels];
                for y in 0..height {
                    for pair in 0..pixels / 2 {
                        let at = y * pixels + 2 * pair;
                        line[4 * pair] = filtered[at];
                        line[4 * pair + 1] = filtered[at + 1];
                        line[4 * pair + 2] = chroma[at];
                        line[4 * pair + 3] = chroma[at + 1];
                    }
                    emit(cx, y, &line)?;
                }
            }
            _ => {
                for y in 0..out.1 {
                    let line_y = sampling.map_or(origin.1 + y * crop.1 / out.1, |s| s.rows[y]);
                    let column =
                        |x: usize| sampling.map_or(origin.0 + x * crop.0 / out.0, |s| s.columns[x]);
                    let line = if levels.is_some() || linear.is_some() {
                        developed(line_y, out.0, &column)
                    } else {
                        xtrans::develop_422_line(&raw, line_y, out.0, column)
                    };
                    emit(cx, y, &line)?;
                }
            }
        }
    } else if sampling.is_some() {
        return Err(format!(
            "{}: the input is not a RAW the model can develop (no still channel picture holds it)",
            geometry()
        ));
    } else {
        cx.log(&format!("{} copies packed 4:2:2", geometry()));
        scale_422(&bytes, pitch, (0, 0), origin, crop, out, |y, line| {
            emit(cx, y, line)
        })?;
    }
    Ok(out)
}

/// RESZ 0xffd0c000 or RZL2 0xff984000 ([`Layout`]): a completion stub that, with the still
/// path, scales at each start (see the module notes). Without it (`rifp` `None`) it is the stub
/// alone.
pub struct Resz {
    base: u64,
    layout: &'static Layout,
    stub: CompletionStub,
    rifp: Option<YcOutput>,
    /// The movie path ([`Resz::with_movie_path`]): the RIFP inline picture for two-plane jobs.
    movie: Option<YcOutput>,
    /// Two-plane jobs take the movie path ([`Resz::with_movie_path`]).
    two_plane: bool,
    /// Class-3 inline jobs take the RIFP RAW movie stream ([`Resz::with_raw_movie_path`]).
    raw_movie: bool,
}

impl Resz {
    /// RESZ ([`RESZ`]).
    pub fn new(base: u64, stub: CompletionStub, rifp: Option<YcOutput>) -> Self {
        Self::with_layout(&RESZ, base, stub, rifp)
    }
    pub fn with_layout(
        layout: &'static Layout,
        base: u64,
        stub: CompletionStub,
        rifp: Option<YcOutput>,
    ) -> Self {
        Self {
            base,
            layout,
            stub,
            rifp,
            movie: None,
            two_plane: false,
            raw_movie: false,
        }
    }
    /// The movie path (`XT5_MOVIE_PATH=real`): a start whose destination is two-plane 4:2:0
    /// ([`ReszJob::two_plane`]) scales at once from its source planes or, as an inline start
    /// ([`ReszJob::inline_source`]; RCIZ: the queue starts RESZ before the RIFP run that feeds
    /// it), waits in `output` for
    /// the next RIFP run to end, as an inline still start does. A start the model cannot
    /// follow is logged and only completes. Other starts keep the still-path behaviour.
    pub fn with_movie_path(mut self, output: YcOutput) -> Self {
        self.movie = Some(output);
        self.two_plane = true;
        self
    }
    /// A block that takes the RIFP RAW movie stream as an inline source (its `inline_source`
    /// fact): a class-3 inline start waits for the RIFP run that develops
    /// the sensor's packed RAW movie frame ([`super::movie::rifp_raw_movie`]). Other starts
    /// keep their behaviour.
    pub fn with_raw_movie_path(mut self, output: YcOutput) -> Self {
        self.raw_movie = true;
        self.movie = Some(output);
        self
    }

    fn job(&self) -> ReszJob {
        ReszJob {
            base: self.base,
            layout: self.layout,
            words: self
                .layout
                .words()
                .map(|o| (o, self.stub.word(o)))
                .collect(),
            inline_stream: self.raw_movie,
        }
    }
    /// A start: scale now, or, with an inline layout and an inline source
    /// ([`ReszJob::inline_source`]), when the next (or current) RIFP run ends.
    fn start(&self, cx: &mut Cx<'_>, job: ReszJob, rifp: &YcOutput) -> Result<(), String> {
        if job.two_plane_source() {
            let line = job.scale_from_two_plane(cx)?;
            cx.log(&line);
            return Ok(());
        }
        if !self.layout.inline {
            return job.scale(cx, None);
        }
        let mut shared = rifp.0.lock().unwrap();
        if job.inline_source() {
            // The RCIZ queue starts RESZ before the RIFP run that feeds it (see the module
            // notes), so an idle RIFP waits for its next run too.
            cx.log(&format!(
                "{} {:#x}: inline start waits for the {} RIFP run",
                self.layout.block,
                self.base,
                if shared.rifp_busy { "current" } else { "next" }
            ));
            if shared.deferred.is_some() {
                cx.log("an earlier inline RESZ start got no RIFP run; it is dropped");
            }
            shared.deferred = Some(job);
            return Ok(());
        }
        let output = shared.output;
        drop(shared);
        job.scale(cx, output)
    }
}

impl Device for Resz {
    fn name(&self) -> &'static str {
        self.layout.kind
    }
    fn read(&mut self, cx: &mut Cx<'_>, address: u64, size: u8) -> u64 {
        self.stub.read(cx, address, size)
    }
    fn write(&mut self, cx: &mut Cx<'_>, address: u64, size: u8, value: u64) {
        // The stub ignores a start while a completion is due; so does the scaling.
        let start = address == self.base + 4
            && size == 4
            && value & 1 != 0
            && self.stub.next_deadline(cx.now()).is_none();
        self.stub.write(cx, address, size, value);
        if !start || self.stub.next_deadline(cx.now()).is_none() {
            return;
        }
        let job = self.job();
        if let Some(movie) = &self.movie
            && (self.two_plane && job.two_plane() || job.class_three_inline())
        {
            if job.inline_source() {
                let mut shared = movie.0.lock().unwrap();
                cx.log(&format!(
                    "{} {:#x}: two-plane inline start waits for the {} RIFP run",
                    self.layout.block,
                    self.base,
                    if shared.rifp_busy { "current" } else { "next" }
                ));
                if shared.deferred.is_some() {
                    cx.log("an earlier inline RESZ start got no RIFP run; it is dropped");
                }
                shared.deferred = Some(job);
            } else {
                match job.scale_two_plane(cx, None) {
                    Ok(line) => cx.log(&line),
                    Err(e) => cx.log(&format!("{e}; nothing written")),
                }
            }
        } else if let Some(rifp) = &self.rifp
            && let Err(e) = self.start(cx, job, rifp)
        {
            cx.fail(e);
        }
    }
    fn advance(&mut self, cx: &mut Cx<'_>) {
        self.stub.advance(cx);
    }
    fn event(&mut self, cx: &mut Cx<'_>, token: u64) {
        self.stub.event(cx, token);
    }
    fn next_deadline(&self, now: u64) -> Option<u64> {
        self.stub.next_deadline(now)
    }
    fn checkpoint(&self) -> Result<Checkpoint, String> {
        self.stub.checkpoint()
    }
    fn validate_checkpoint(&self, saved: &Checkpoint) -> Result<(), String> {
        self.stub.validate_checkpoint(saved)
    }
    fn restore_checkpoint(&mut self, saved: &Checkpoint) -> Result<(), String> {
        self.stub.restore_checkpoint(saved)
    }
    fn fingerprint(&self) -> Result<Value, String> {
        self.stub.fingerprint()
    }
    fn save(&self) -> Value {
        self.stub.save()
    }
    fn restore(&mut self, value: &Value) -> Result<(), String> {
        self.stub.restore(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_emulator_devices::test_host::recording::RecordingHost;

    const RAM: u64 = 0x1000_0000;

    /// 8-bit samples as the upper bits of 10-bit ones, three in a little-endian word.
    fn ten_bits(line: &[u8]) -> Vec<u8> {
        line.chunks(3)
            .flat_map(|three| {
                let bits = (0..).zip(three).map(|(n, v)| u32::from(*v) << (10 * n + 2));
                bits.sum::<u32>().to_le_bytes()
            })
            .collect()
    }

    /// A packed 4:2:2 picture whose bytes encode their position.
    fn picture(width: usize, lines: usize, pitch: usize) -> Vec<u8> {
        let mut bytes = vec![0xee; pitch * lines];
        for y in 0..lines {
            for x in 0..width {
                let at = y * pitch + x / 2 * 4;
                bytes[at + x % 2] = (y * 16 + x) as u8;
                bytes[at + 2] = 0x80 | (x / 2) as u8;
                bytes[at + 3] = 0x40 | y as u8;
            }
        }
        bytes
    }

    #[test]
    fn scaling_takes_the_nearest_pixel_and_the_first_pixel_pair_chroma() {
        let source = picture(8, 4, 20);
        let mut out = Vec::new();
        scale_422(&source, 20, (0, 0), (0, 0), (8, 4), (4, 2), |y, line| {
            out.push((y, line.to_vec()));
            Ok(())
        })
        .unwrap();
        assert_eq!(
            out,
            [
                (0, vec![0, 2, 0x80, 0x40, 4, 6, 0x82, 0x40]),
                (1, vec![32, 34, 0x80, 0x42, 36, 38, 0x82, 0x42]),
            ]
        );
    }

    fn rifp_words(input: u64, output: u64) -> impl Fn(u64) -> u32 {
        move |o| match o {
            0x0c => input as u32,
            0x10 => (input >> 32) as u32,
            0x1c => 64,
            0x20 => 12 << 16 | 24,
            0x40 => output as u32,
            0x44 => (output >> 32) as u32,
            0x50 => 48,
            _ => 0,
        }
    }

    /// RAW written by the still channel's law at site (0, 0); a flat colour develops to
    /// its JFIF YCbCr, and an input in that RAW is developed, any other copied.
    #[test]
    fn a_rifp_run_develops_an_input_in_the_still_raw_and_copies_any_other() {
        let colour = [40u8, 180, 90];
        let mut ram = vec![0u8; 0x4000];
        for y in 0..12 {
            xtrans::mosaic_line_with(
                &colour.repeat(24),
                (y, 0),
                &mut ram[y * 64..y * 64 + 48],
                &xtrans::Response::xt5(1.).mosaic_lut(),
            );
        }
        let mut host = RecordingHost {
            ram_base: RAM,
            ram,
            ..Default::default()
        };
        let raw = StillRaw {
            address: RAM,
            pitch: 64,
            width: 24,
            lines: 12,
            packed12: false,
            ..Default::default()
        };
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        let picture = rifp_run(
            &mut cx,
            rifp_words(RAM, RAM + 0x1000),
            Some(raw),
            xtrans::Cfa::XTrans,
        )
        .unwrap();
        assert_eq!(
            picture,
            YcPicture {
                address: RAM + 0x1000,
                pitch: 48,
                width: 24,
                lines: 12,
                chroma: None,
            }
        );
        let [y, cb, cr] = xtrans::ycbcr_jfif(colour).map(|v| v as u8);
        for line in 0..12 {
            let at = 0x1000 + line * 48;
            assert_eq!(&host.ram[at..at + 48], [y, y, cb, cr].repeat(12).as_slice());
        }
        // The developed picture as input (not in the RAW): a straight copy.
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        let words = rifp_words(RAM + 0x1000, RAM + 0x2000);
        let copy = |o| if o == 0x1c { 48 } else { words(o) };
        rifp_run(&mut cx, copy, Some(raw), xtrans::Cfa::XTrans).unwrap();
        assert_eq!(
            host.ram[0x2000..0x2000 + 48 * 12],
            host.ram[0x1000..0x1000 + 48 * 12]
        );
        // A pitch too short for the input refuses.
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        let short = |o| if o == 0x1c { 32 } else { words(o) };
        assert!(rifp_run(&mut cx, short, Some(raw), xtrans::Cfa::XTrans).is_err());
    }

    /// In-camera RAW conversion: the input is a RAW the still channel did not write (the RAF
    /// payload). A run whose mode word says RAW input develops it from site (0, 0); the
    /// programmed tone curves (switch 0xffd06200 bit 16) then decide the output.
    #[test]
    fn a_raw_input_mode_develops_a_raw_the_still_channel_did_not_write() {
        let colour = [40u8, 180, 90];
        let mut ram = vec![0u8; 0x4000];
        // The mosaic uses the exposure the neutral calibration develops a RAW the still channel
        // did not write at (1.0), so the round trip is exact.
        let lut = xtrans::Response::xt5(1.0).mosaic_lut();
        for y in 0..12 {
            xtrans::mosaic_line_with(
                &colour.repeat(24),
                (y, 0),
                &mut ram[y * 64..y * 64 + 48],
                &lut,
            );
        }
        let mut host = RecordingHost {
            ram_base: RAM,
            ram,
            ..Default::default()
        };
        let words = rifp_words(RAM, RAM + 0x1000);
        // Mode 0x11220000 (bits 18..16 = 2): RAW input. No still picture at all.
        let raw_mode = |o| if o == 0x08 { 0x1122_0000 } else { words(o) };
        rifp_run(
            &mut Cx::new(&mut host, 0, 0, 0),
            raw_mode,
            None,
            xtrans::Cfa::XTrans,
        )
        .unwrap();
        let [y, cb, cr] = xtrans::ycbcr_jfif(colour).map(|v| v as u8);
        assert_eq!(
            &host.ram[0x1000..0x1000 + 48],
            [y, y, cb, cr].repeat(12).as_slice()
        );
        // The same input without the RAW mode is a packed 4:2:2 copy.
        let copy = |o| if o == 0x1c { 48 } else { words(o) };
        rifp_run(
            &mut Cx::new(&mut host, 0, 0, 0),
            copy,
            None,
            xtrans::Cfa::XTrans,
        )
        .unwrap();
        assert_eq!(host.ram[0x1000..0x1000 + 48], host.ram[..48]);
        // Straight tone curves, evenly spaced, on all three colours: the output is the linear
        // level, darker than the declared sRGB encoding, and it follows the curve.
        let words = &words;
        let curve = |scale: u32| {
            move |o: u64| match o {
                0x08 => 0x1122_0000,
                0x4200 => 1 << 16,
                0x4224..0x42e4 if (o - 0x4224) % 0x40 < 0x3d => {
                    let point = ((o - 0x4224) % 0x40 / 2) as u32;
                    let level = |point: u32| (point * 0x3fff / 30).min(0x3fff) * scale / 4;
                    level(point)
                        | if point < 30 {
                            level(point + 1) << 16
                        } else {
                            0
                        }
                }
                _ => words(o),
            }
        };
        rifp_run(
            &mut Cx::new(&mut host, 0, 0, 0),
            curve(4),
            None,
            xtrans::Cfa::XTrans,
        )
        .unwrap();
        let straight = host.ram[0x1000];
        assert!(straight < y, "linear {straight} is darker than sRGB {y}");
        rifp_run(
            &mut Cx::new(&mut host, 0, 0, 0),
            curve(2),
            None,
            xtrans::Cfa::XTrans,
        )
        .unwrap();
        let half = host.ram[0x1000];
        assert!(
            (i32::from(half) - i32::from(straight) / 2).abs() <= 1,
            "{half} {straight}"
        );
    }

    /// A develop of a RAW the still channel did not write (the card RAF of an in-camera RAW
    /// conversion) develops at the body's catalog calibration: the level gain E scales the
    /// linear level before the programmed tone curves, and without a calibration the develop
    /// keeps the still channel's reference exposure 1.0.
    #[test]
    fn a_card_raw_develops_at_the_calibrated_level_gain() {
        let colour = [128u8, 128, 128];
        let mut ram = vec![0u8; 0x4000];
        for y in 0..12 {
            xtrans::mosaic_line_with(
                &colour.repeat(24),
                (y, 0),
                &mut ram[y * 64..y * 64 + 48],
                &xtrans::Response::xt5(1.).mosaic_lut(),
            );
        }
        let mut host = RecordingHost {
            ram_base: RAM,
            ram,
            ..Default::default()
        };
        let words = rifp_words(RAM, RAM + 0x1000);
        // RAW input mode, no still RAW record: the card-RAW develop without a calibration
        // (level gain 1.0) is the reference exposure.
        let card = |o: u64| if o == 0x08 { 0x1122_0000 } else { words(o) };
        rifp_run(
            &mut Cx::new(&mut host, 0, 0, 0),
            card,
            None,
            xtrans::Cfa::XTrans,
        )
        .unwrap();
        let neutral_level = host.ram[0x1000];
        assert_eq!(
            neutral_level, 128,
            "no calibration keeps the sRGB byte at exposure 1.0"
        );
        // With a catalog calibration the linear level is scaled by E before the curves.
        let calibration = crate::imaging::colour::CardRawCalibration {
            level_gain: 0.59,
            shading: None,
        };
        rifp_run_with_lut(
            &mut Cx::new(&mut host, 0, 0, 0),
            card,
            None,
            xtrans::Cfa::XTrans,
            None,
            calibration,
        )
        .unwrap();
        let card_level = host.ram[0x1000];
        // The same samples through a still RAW record at the reference exposure 1.0 are
        // unchanged by the card RAW calibration.
        let record = StillRaw {
            address: RAM,
            pitch: 64,
            width: 24,
            lines: 12,
            packed12: false,
            exposure: 1.,
            ..Default::default()
        };
        rifp_run(
            &mut Cx::new(&mut host, 0, 0, 0),
            card,
            Some(record),
            xtrans::Cfa::XTrans,
        )
        .unwrap();
        let record_level = host.ram[0x1000];
        assert_eq!(record_level, 128, "reference exposure keeps the sRGB byte");
        let expect =
            xtrans::srgb_byte((xtrans::srgb_to_linear(colour[0]) * calibration.level_gain).min(1.));
        assert!(
            card_level.abs_diff(expect) <= 1,
            "card {card_level} expected {expect} (neutral {neutral_level}, record {record_level})"
        );
        assert_ne!(card_level, neutral_level);
    }

    /// Host check of the RAW conversion develop on a real file (not run by default; the file
    /// stays outside the repository): `XT5_TEST_RAF=FILE.RAF XT5_TEST_RAF_STRIP=OFFSET
    /// XT5_TEST_RAF_OUT=OUT.ppm cargo test -p fujimod-emulator-xp5-imaging develops_a_raf_file
    /// -- --ignored`. It develops the payload (7752 x 5184 from line 5 of the 7872 x 5196
    /// strip) as a RAW-input RIFP run and writes the picture, one pixel in eight, as a PPM.
    /// `XT5_TEST_RAF_WORDS=FILE` adds RIFP sub-block register words, one `ADDRESS VALUE` pair
    /// of hexadecimal numbers a line (the colour path a firmware job would program). The test
    /// prints the mean Y, Cb, Cr of the centre 512 x 512 pixels.
    #[test]
    #[ignore = "needs a RAF file outside the repository"]
    fn develops_a_raf_file() {
        let (Ok(path), Ok(strip), Ok(out)) = (
            std::env::var("XT5_TEST_RAF"),
            std::env::var("XT5_TEST_RAF_STRIP"),
            std::env::var("XT5_TEST_RAF_OUT"),
        ) else {
            return;
        };
        let (pitch, strip_lines, top, width, lines) =
            (2 * 7872usize, 5196usize, 5usize, 7752usize, 5184usize);
        let file = std::fs::read(path).unwrap();
        let strip: usize = strip.parse().unwrap();
        let mut ram = file[strip..strip + pitch * strip_lines].to_vec();
        let output = ram.len();
        ram.resize(output + pitch * lines, 0);
        let mut host = RecordingHost {
            ram_base: RAM,
            ram,
            ..Default::default()
        };
        let (input, output_address) = (RAM + (top * pitch) as u64, RAM + output as u64);
        let mut programmed = std::collections::BTreeMap::new();
        if let Ok(path) = std::env::var("XT5_TEST_RAF_WORDS") {
            for line in std::fs::read_to_string(path).unwrap().lines() {
                let mut pair = line
                    .split_whitespace()
                    .map(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).unwrap());
                if let (Some(address), Some(value)) = (pair.next(), pair.next()) {
                    programmed.insert(address - 0xffd0_2000, value as u32);
                }
            }
        }
        let words = move |o| match o {
            0x08 => 0x1122_0000,
            0x0c => input as u32,
            0x1c => pitch as u32,
            0x20 => (lines << 16 | width) as u32,
            0x40 => output_address as u32,
            0x50 => pitch as u32,
            _ => programmed.get(&o).copied().unwrap_or(0),
        };
        rifp_run(
            &mut Cx::new(&mut host, 0, 0, 0),
            words,
            None,
            xtrans::Cfa::XTrans,
        )
        .unwrap();
        let mut sums = [0u64; 3];
        for y in lines / 2 - 256..lines / 2 + 256 {
            for pair in width / 4 - 128..width / 4 + 128 {
                let at = output + y * pitch + pair * 4;
                sums[0] += u64::from(host.ram[at]) + u64::from(host.ram[at + 1]);
                sums[1] += u64::from(host.ram[at + 2]);
                sums[2] += u64::from(host.ram[at + 3]);
            }
        }
        let count = 512. * 256.;
        println!(
            "centre Y {:.1} Cb {:.1} Cr {:.1}",
            sums[0] as f64 / (2. * count),
            sums[1] as f64 / count,
            sums[2] as f64 / count
        );
        let (w, h) = (width / 8, lines / 8);
        let mut ppm = format!("P6 {w} {h} 255\n").into_bytes();
        for y in 0..h {
            for x in 0..w {
                let at = output + 8 * y * pitch + (8 * x) / 2 * 4;
                let (luma, cb, cr) = (
                    f64::from(host.ram[at + (8 * x) % 2]),
                    f64::from(host.ram[at + 2]) - 128.,
                    f64::from(host.ram[at + 3]) - 128.,
                );
                for v in [
                    luma + 1.402 * cr,
                    luma - 0.344136 * cb - 0.714136 * cr,
                    luma + 1.772 * cb,
                ] {
                    ppm.push(v.round().clamp(0., 255.) as u8);
                }
            }
        }
        std::fs::write(out, ppm).unwrap();
    }

    /// A RAW-output run (mode bit 2) copies the crop's samples unchanged (14-bit) and returns
    /// a derived RAW with the crop's site and the source exposure; developing the derived RAW
    /// gives the colour. Without the mode bit, or with an input outside the RAW, it does nothing.
    #[test]
    fn a_raw_output_run_copies_14_bit_samples_to_a_derived_raw() {
        let colour = [40u8, 180, 90];
        let response = xtrans::Response::xt5(1.5);
        let mut ram = vec![0u8; 0x4000];
        for y in 0..12 {
            xtrans::mosaic_line_with(
                &colour.repeat(24),
                (y, 0),
                &mut ram[y * 64..y * 64 + 48],
                &response.mosaic_lut(),
            );
        }
        // Saturated and above-range samples stay as they are (at most 14 bits from the sensor).
        ram[2 * 64 + 14..2 * 64 + 16].copy_from_slice(&xtrans::WHITE.to_le_bytes());
        let mut host = RecordingHost {
            ram_base: RAM,
            ram,
            ..Default::default()
        };
        let raw = StillRaw {
            address: RAM,
            pitch: 64,
            width: 24,
            lines: 12,
            exposure: 1.5,
            ..Default::default()
        };
        // Input from sample 1 of line 2 (site (2, 1)); crop 12x6 at (6, 0); output pitch 32.
        let words = rifp_words(RAM + 2 * 64 + 2, RAM + 0x1000);
        let word = |o| match o {
            0x08 => 0x1122_0004,
            0x20 => 10 << 16 | 18,
            0x24 => 6,
            0x28 => 6 << 16 | 12,
            0x2c => 6 << 16 | 12,
            0x50 => 32,
            o => words(o),
        };
        assert_eq!(
            rifp_raw_copy(
                &mut Cx::new(&mut host, 0, 0, 0),
                |o| if o == 8 { 0x1122_0000 } else { word(o) },
                Some(raw)
            )
            .unwrap(),
            None
        );
        let derived = rifp_raw_copy(&mut Cx::new(&mut host, 0, 0, 0), word, Some(raw))
            .unwrap()
            .unwrap();
        assert_eq!(
            derived,
            StillRaw {
                address: RAM + 0x1000,
                pitch: 32,
                width: 12,
                lines: 6,
                phase: (2, 1),
                exposure: 1.5,
                ..Default::default()
            }
        );
        for y in 0..6 {
            for x in 0..12 {
                let at = 0x1000 + y * 32 + 2 * x;
                let from = (2 + y) * 64 + 2 * (1 + 6 + x);
                let sample = u16::from_le_bytes([host.ram[at], host.ram[at + 1]]);
                assert_eq!(
                    &host.ram[at..at + 2],
                    &host.ram[from..from + 2],
                    "({x}, {y})"
                );
                assert!((xtrans::BLACK..=xtrans::WHITE).contains(&sample));
            }
        }
        assert_eq!(
            u16::from_le_bytes([host.ram[0x1000], host.ram[0x1001]]),
            xtrans::WHITE
        );
        // The derived RAW develops like a still channel picture at its own site.
        host.ram.copy_within(2 * 64 + 2..2 * 64 + 4, 2 * 64 + 14);
        let derived = rifp_raw_copy(&mut Cx::new(&mut host, 0, 0, 0), word, Some(raw))
            .unwrap()
            .unwrap();
        let develop_words = rifp_words(RAM + 0x1000, RAM + 0x2000);
        let develop = |o| match o {
            0x1c => 32,
            0x20 => 6 << 16 | 12,
            0x50 => 24,
            o => develop_words(o),
        };
        rifp_run(
            &mut Cx::new(&mut host, 0, 0, 0),
            develop,
            Some(derived),
            xtrans::Cfa::XTrans,
        )
        .unwrap();
        let [y, cb, cr] = xtrans::ycbcr_jfif(colour).map(|v| v as u8);
        for line in 0..6 {
            let at = 0x2000 + line * 24;
            assert_eq!(
                &host.ram[at..at + 24],
                [y, y, cb, cr].repeat(6).as_slice(),
                "line {line}"
            );
        }
        // A scaling RAW copy refuses; an input outside the RAW is not a RAW copy.
        let scaled = |o| if o == 0x2c { 3 << 16 | 6 } else { word(o) };
        assert!(rifp_raw_copy(&mut Cx::new(&mut host, 0, 0, 0), scaled, Some(raw)).is_err());
        let outside = rifp_words(RAM + 0x3000, RAM + 0x1000);
        let outside = |o| if o == 8 { 4 } else { outside(o) };
        assert_eq!(
            rifp_raw_copy(&mut Cx::new(&mut host, 0, 0, 0), outside, Some(raw)).unwrap(),
            None
        );
    }

    /// Packed 12-bit RAW (pitch 40 for 24 samples, 1.5 bytes a sample plus padding): a flat
    /// colour develops to its JFIF YCbCr, from the RAW origin and from a column stripe that
    /// starts on a sample pair; a stripe inside a pair and a packed input outside the RAW refuse.
    #[test]
    fn a_rifp_run_develops_packed_12_bit_raw() {
        let colour = [40u8, 180, 90];
        let (width, pitch) = (24, 40);
        let mut ram = vec![0u8; 0x4000];
        let mut samples = vec![0u8; 2 * width];
        for y in 0..12 {
            xtrans::mosaic_line_with(
                &colour.repeat(width),
                (y, 0),
                &mut samples,
                &xtrans::Response::xt5(1.).mosaic_lut(),
            );
            xtrans::pack12_line(&samples, &mut ram[y * pitch..y * pitch + 36]);
        }
        let mut host = RecordingHost {
            ram_base: RAM,
            ram,
            ..Default::default()
        };
        let raw = StillRaw {
            address: RAM,
            pitch: pitch as u64,
            width: width as u32,
            lines: 12,
            packed12: true,
            ..Default::default()
        };
        let [y, cb, cr] = xtrans::ycbcr_jfif(colour).map(|v| v as u8);
        let words = rifp_words(RAM, RAM + 0x1000);
        let packed = |o| if o == 0x1c { pitch as u32 } else { words(o) };
        rifp_run(
            &mut Cx::new(&mut host, 0, 0, 0),
            packed,
            Some(raw),
            xtrans::Cfa::XTrans,
        )
        .unwrap();
        for line in 0..12 {
            let at = 0x1000 + line * 48;
            assert_eq!(&host.ram[at..at + 48], [y, y, cb, cr].repeat(12).as_slice());
        }
        // A 12-sample stripe from sample 6 (byte 9).
        let words = rifp_words(RAM + 9, RAM + 0x2000);
        let stripe = |o| match o {
            0x1c => pitch as u32,
            0x20 => 12 << 16 | 12,
            o => words(o),
        };
        rifp_run(
            &mut Cx::new(&mut host, 0, 0, 0),
            stripe,
            Some(raw),
            xtrans::Cfa::XTrans,
        )
        .unwrap();
        assert_eq!(
            &host.ram[0x2000..0x2000 + 24],
            [y, y, cb, cr].repeat(6).as_slice()
        );
        let words = rifp_words(RAM + 10, RAM + 0x2000);
        let inside = |o| match o {
            0x1c => pitch as u32,
            0x20 => 12 << 16 | 12,
            o => words(o),
        };
        assert!(
            rifp_run(
                &mut Cx::new(&mut host, 0, 0, 0),
                inside,
                Some(raw),
                xtrans::Cfa::XTrans,
            )
            .is_err()
        );
        let words = rifp_words(RAM + 0x3000, RAM + 0x2000);
        let outside = |o| if o == 0x1c { pitch as u32 } else { words(o) };
        assert!(
            rifp_run(
                &mut Cx::new(&mut host, 0, 0, 0),
                outside,
                Some(raw),
                xtrans::Cfa::XTrans,
            )
            .is_err()
        );
    }

    /// RIFP develops Bayer RGGB still RAWs (both 16-bit and packed 12-bit, including non-zero
    /// stripes) and file RAW inputs (no prior still captured) using `Cfa::BayerRggb`.
    #[test]
    fn a_rifp_run_develops_bayer_rggb_raw_and_file_input() {
        let colour = [215u8, 95, 40];
        let [y, cb, cr] = xtrans::ycbcr_jfif(colour).map(|v| v as u8);
        let lut = xtrans::Response::xt5(1.).mosaic_lut();

        // 16-bit Bayer RGGB still RAW (24x12, pitch 64), developed from an odd-phase stripe.
        let mut ram = vec![0u8; 0x4000];
        for row in 0..12 {
            xtrans::mosaic_line_cfa(
                xtrans::Cfa::BayerRggb,
                &colour.repeat(24),
                (row, 0),
                &mut ram[row * 64..row * 64 + 48],
                &lut,
            );
        }
        let mut host = RecordingHost {
            ram_base: RAM,
            ram,
            ..Default::default()
        };
        let raw = StillRaw {
            address: RAM,
            pitch: 64,
            width: 24,
            lines: 12,
            packed12: false,
            cfa: xtrans::Cfa::BayerRggb,
            ..Default::default()
        };
        // Start at line 1, sample 1 (byte offset 64 + 2): phase (1, 1) in 2x2 Bayer.
        let base_words = rifp_words(RAM + 64 + 2, RAM + 0x1000);
        let stripe = |o| match o {
            0x20 => 8 << 16 | 12,
            0x50 => 24,
            o => base_words(o),
        };
        rifp_run(
            &mut Cx::new(&mut host, 0, 0, 0),
            stripe,
            Some(raw),
            xtrans::Cfa::XTrans,
        )
        .unwrap();
        for line in 0..8 {
            let at = 0x1000 + line * 24;
            assert_eq!(
                &host.ram[at..at + 24],
                [y, y, cb, cr].repeat(6).as_slice(),
                "16-bit bayer line {line}"
            );
        }

        // File RAW mode (no prior still picture at all) respects `default_cfa = BayerRggb`.
        let file_words = rifp_words(RAM, RAM + 0x2000);
        let file_mode = |o| {
            if o == 0x08 {
                0x1122_0000
            } else {
                file_words(o)
            }
        };
        rifp_run(
            &mut Cx::new(&mut host, 0, 0, 0),
            file_mode,
            None,
            xtrans::Cfa::BayerRggb,
        )
        .unwrap();
        for line in 0..12 {
            let at = 0x2000 + line * 48;
            assert_eq!(
                &host.ram[at..at + 48],
                [y, y, cb, cr].repeat(12).as_slice(),
                "file bayer line {line}"
            );
        }

        // Packed 12-bit Bayer RGGB still RAW.
        let (width, pitch) = (24, 40);
        let mut p12_ram = vec![0u8; 0x4000];
        let mut samples = vec![0u8; 2 * width];
        for row in 0..12 {
            xtrans::mosaic_line_cfa(
                xtrans::Cfa::BayerRggb,
                &colour.repeat(width),
                (row, 0),
                &mut samples,
                &lut,
            );
            xtrans::pack12_line(&samples, &mut p12_ram[row * pitch..row * pitch + 36]);
        }
        let mut p12_host = RecordingHost {
            ram_base: RAM,
            ram: p12_ram,
            ..Default::default()
        };
        let p12_raw = StillRaw {
            address: RAM,
            pitch: pitch as u64,
            width: width as u32,
            lines: 12,
            packed12: true,
            cfa: xtrans::Cfa::BayerRggb,
            ..Default::default()
        };
        let p12_words = rifp_words(RAM, RAM + 0x1000);
        let packed = |o| {
            if o == 0x1c {
                pitch as u32
            } else {
                p12_words(o)
            }
        };
        rifp_run(
            &mut Cx::new(&mut p12_host, 0, 0, 0),
            packed,
            Some(p12_raw),
            xtrans::Cfa::XTrans,
        )
        .unwrap();
        for line in 0..12 {
            let at = 0x1000 + line * 48;
            let expected = [y, y, cb, cr].repeat(12);
            for (got, want) in p12_host.ram[at..at + 48].iter().zip(&expected) {
                assert!(
                    got.abs_diff(*want) <= 1,
                    "packed12 bayer line {line}: got {got}, want {want}"
                );
            }
        }
    }

    fn resz() -> Resz {
        let options = toml::from_str(
            "irq = 203\n\
             registers = [{ offset = 0x00, mode = \"constant\", value = 0x1 }]\n\
             starts = [{ offset = 0x04, mask = 0x1 }]\n\
             delay_us = 200\n\
             completion = [{ offset = 0x10c, set = 0x1 }, { offset = 0x04, clear = 0x1 }]\n\
             ack = { offset = 0x110, mode = \"w1c\", status_offset = 0x10c, bits = 0x3 }",
        )
        .unwrap();
        Resz::new(
            0xffd0c000,
            CompletionStub::new(0xffd0c000, 0x1000, options, 1000).unwrap(),
            Some(YcOutput::default()),
        )
    }

    #[test]
    fn a_resz_start_scales_then_completes_as_the_stub() {
        let mut resz = resz();
        let mut host = RecordingHost {
            ram_base: RAM,
            ram: vec![0; 0x2000],
            ..Default::default()
        };
        host.ram[..80].copy_from_slice(&picture(8, 4, 20));
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        for (o, v) in [
            (0x14, 3 << 16 | 7),
            (0x20, 1 << 16 | 3),
            (0xd4, RAM as u32),
            (0xe0, 20),
            (0xe8, RAM as u32 + 0x1000),
            (0xf4, 16),
            (0x04, 1),
        ] {
            resz.write(&mut cx, 0xffd0c000 + o, 4, u64::from(v));
        }
        assert!(cx.refusal().is_none());
        assert_eq!(
            &host.ram[0x1000..0x1008],
            [0, 2, 0x80, 0x40, 4, 6, 0x82, 0x40]
        );
        assert_eq!(
            &host.ram[0x1010..0x1018],
            [32, 34, 0x80, 0x42, 36, 38, 0x82, 0x42]
        );
        host.now = resz.next_deadline(0).unwrap();
        resz.advance(&mut Cx::new(&mut host, 0, 0, 0));
        assert_eq!(
            resz.read(&mut Cx::new(&mut host, 0, 0, 0), 0xffd0c10c, 4) & 1,
            1
        );
        assert!(host.irqs.contains(&(203, true)));
    }

    /// A source wider than its pitch (the X-T5 4.31 RAF preview: a 4432-pixel source and a
    /// 4420-pixel crop at a 4416-pixel pitch): each line is fetched at the source address +
    /// line * pitch, so the pixels past the pitch are the next line's first pixels, and the
    /// last line reads on past the picture. A zero pitch still refuses.
    #[test]
    fn a_resz_crop_wider_than_the_pitch_reads_on_into_the_next_line() {
        let start = |pitch: u32| {
            let mut resz = resz();
            let mut host = RecordingHost {
                ram_base: RAM,
                ram: vec![0; 0x2000],
                ..Default::default()
            };
            // 8 pixels by 4 lines at a 16-byte (8-pixel) pitch; the source is 10 pixels wide.
            host.ram[..64].copy_from_slice(&picture(8, 4, 16));
            let mut cx = Cx::new(&mut host, 0, 0, 0);
            for (o, v) in [
                (0x14, 3 << 16 | 9),
                (0x20, 3 << 16 | 9),
                (0xd4, RAM as u32),
                (0xe0, pitch),
                (0xe8, RAM as u32 + 0x1000),
                (0xf4, 20),
                (0x04, 1),
            ] {
                resz.write(&mut cx, 0xffd0c000 + o, 4, u64::from(v));
            }
            let refused = cx.refusal().is_some();
            (refused, host.ram)
        };
        let (refused, ram) = start(16);
        assert!(!refused);
        // Line 0: pixels 0..7 of line 0, then pixels 0 and 1 of line 1 (the chroma of its pair).
        assert_eq!(&ram[0x1000..0x1004], [0, 1, 0x80, 0x40]);
        assert_eq!(&ram[0x1010..0x1014], [16, 17, 0x80, 0x41]);
        // Line 3: its last pair reads the bytes after the picture.
        assert_eq!(&ram[0x103c..0x1040], [48, 49, 0x80, 0x43]);
        assert_eq!(&ram[0x104c..0x1050], [0, 0, 0, 0]);
        assert!(start(0).0);
    }

    /// A RIFP device with the still and movie paths as given, its I/O DMA in register-list
    /// mode, sharing `shared` with RESZ.
    fn rifp_device(
        cx: &mut Cx<'_>,
        sensor: fujimod_emulator_sensor_input::sensor::Sensor,
        shared: &YcOutput,
        develop: bool,
    ) -> super::super::preview::Preview {
        use super::super::preview::{Io, Preview, StillPath};
        let mut io = Io::default();
        let rifp = Preview::new(
            true,
            io.clone(),
            &toml::from_str("completion_us=100\nsource_luma=128").unwrap(),
        )
        .unwrap()
        .with_still_path(StillPath {
            sensor,
            output: shared.clone(),
            develop,
            movie: true,
            film_lut: None,
            calibration: crate::imaging::colour::CardRawCalibration::default(),
        });
        io.write(cx, 0xffd0104c, 4, 1);
        rifp
    }

    #[test]
    fn first_queued_raw_movie_stripe_develops_into_class_3_resz() {
        use super::super::preview::{Io, Preview, StillPath};
        use fujimod_emulator_imaging::frame::ycbcr;
        use fujimod_emulator_sensor_input::sensor::Sensor;

        let colour = [204, 52, 26];
        let lut = xtrans::Response::xt5(1.).mosaic_lut();
        let mut host = RecordingHost {
            ram_base: RAM,
            ram: vec![0xee; 0x4000],
            ..Default::default()
        };
        let (width, height, pitch) = (24, 16, 40);
        let mut samples = vec![0; 2 * width];
        for y in 0..height {
            xtrans::mosaic_line_with(&colour.repeat(width), (y, 0), &mut samples, &lut);
            xtrans::pack12_line(&samples, &mut host.ram[y * pitch..][..width * 3 / 2]);
        }
        let sensor = Sensor::new(None, Default::default());
        sensor.0.lock().unwrap().movie_raws.push(StillRaw {
            address: RAM,
            width: width as u32,
            lines: height as u32,
            pitch: pitch as u64,
            packed12: true,
            ..Default::default()
        });
        let output = YcOutput::default();
        let mut io = Io::default();
        let mut rifp = Preview::new(
            true,
            io.clone(),
            &toml::from_str("completion_us=100\nsource_luma=128").unwrap(),
        )
        .unwrap()
        .with_raw_movie()
        .with_still_path(StillPath {
            sensor,
            output: output.clone(),
            develop: false,
            movie: true,
            film_lut: None,
            calibration: crate::imaging::colour::CardRawCalibration::default(),
        });
        let mut resz = resz().with_raw_movie_path(output.clone());
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        io.write(&mut cx, 0xffd0104c, 4, 1);
        for (o, value) in [
            (0x10, 0x1000_0131),
            (0x14, 39 << 16 | 39),
            (0x1c, 9 << 16 | 14),
            (0x20, 5 << 16 | 7),
            (0xe8, RAM as u32 + 0x2000),
            (0xf0, RAM as u32 + 0x3000),
            (0xf4, 16),
            (0x04, 1),
        ] {
            resz.write(&mut cx, 0xffd0c000 + o, 4, u64::from(value));
        }
        for (o, value) in [
            (0x08, 0x1012_2010),
            (0x0c, RAM as u32 + 43),
            (0x1c, pitch as u32),
            (0x20, 14 << 16 | 4),
            (0x28, 19),
            (0x2c, 13),
            (0x04, 1),
        ] {
            rifp.write(&mut cx, 0xffd02000 + o, 4, u64::from(value));
        }
        assert_eq!(&host.ram[0x2000..0x2008], &[0xee; 8]);
        host.now = rifp.next_deadline(0).unwrap();
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        rifp.advance(&mut cx);
        assert!(cx.refusal().is_none(), "{:?}", cx.refusal());
        let [luma, cb, cr] = ycbcr(colour).map(|v| v as u8);
        for row in host.ram[0x2000..][..6 * 16].as_chunks::<16>().0 {
            assert_eq!(&row[..12], ten_bits(&[luma; 8]));
            assert_eq!(&row[12..], &[0xee; 4]);
        }
        for row in host.ram[0x3000..][..3 * 16].as_chunks::<16>().0 {
            assert_eq!(&row[..12], ten_bits(&[cb, cr, cb, cr, cb, cr, cb, cr]));
            assert_eq!(&row[12..], &[0xee; 4]);
        }
        assert!(output.take_raw_movie_job().is_none());
    }

    /// H.265 at FHD (X100VI 1.31): a class-3 (4:2:0) or class-1 (4:2:2) RESZ start waits for a
    /// RIFP run with a YC input, as the class-2 start of the H.264 modes does, not for a RAW
    /// run. With the movie path the run's input picture is halved into its planes, for class 1
    /// with a chroma line for each luma line; without it the start is dropped and the run does
    /// not stop.
    #[test]
    fn an_h265_resz_start_takes_the_picture_of_a_yc_movie_run() {
        use super::super::preview::{Io, Preview, StillPath};

        for (movie, class) in [(true, 3), (false, 3), (true, 1), (false, 1)] {
            let mut host = RecordingHost {
                ram_base: RAM,
                ram: vec![0xee; 0x2000],
                ..Default::default()
            };
            for (plane, high) in [(0, 0), (0x100, 0x80)] {
                for (y, x) in (0..4).flat_map(|y| (0..8).map(move |x| (y, x))) {
                    host.ram[plane + y * 16 + x] = high | (y * 16 + x) as u8;
                }
            }
            let shared = YcOutput::default();
            let mut io = Io::default();
            let mut rifp = Preview::new(
                true,
                io.clone(),
                &toml::from_str("completion_us=100\nsource_luma=128").unwrap(),
            )
            .unwrap()
            .with_raw_movie()
            .with_still_path(StillPath {
                sensor: fujimod_emulator_sensor_input::sensor::Sensor::new(
                    None,
                    Default::default(),
                ),
                output: shared.clone(),
                develop: false,
                movie,
                film_lut: None,
                calibration: crate::imaging::colour::CardRawCalibration::default(),
            });
            let mut resz = movie_resz(&shared, class);
            let mut cx = Cx::new(&mut host, 0, 0, 0);
            io.write(&mut cx, 0xffd0104c, 4, 1);
            for (o, v) in [
                (0x10, 0x1000_0101 | class << 4),
                (0x14, 3 << 16 | 7),
                (0x1c, 3 << 16 | 7),
                (0x20, 1 << 16 | 3),
                (0xe8, RAM as u32 + 0x1000),
                (0xf0, RAM as u32 + 0x1100),
                (0xf4, 16),
                (0x04, 1),
            ] {
                resz.write(&mut cx, 0xffd0c000 + o, 4, u64::from(v));
            }
            for (o, v) in [
                (0x08, 0x1000_6012),
                (0x0c, RAM as u32),
                (0x14, RAM as u32 + 0x100),
                (0x1c, 16),
                (0x20, 4 << 16 | 8),
                (0x28, 7),
                (0x2c, 3),
                (0x40, RAM as u32 + 0x1000),
                (0x48, RAM as u32 + 0x1100),
                (0x04, 1),
            ] {
                rifp.write(&mut cx, 0xffd02000 + o, 4, u64::from(v));
            }
            host.now = rifp.next_deadline(0).unwrap();
            let mut cx = Cx::new(&mut host, 0, 0, 0);
            rifp.advance(&mut cx);
            assert!(cx.refusal().is_none(), "{:?}", cx.refusal());
            assert!(shared.take_deferred().is_none());
            if movie {
                let mut lines = vec![
                    (0x1000, [0, 2, 4, 6]),
                    (0x1010, [32, 34, 36, 38]),
                    (0x1100, [0x80, 0x81, 0x84, 0x85]),
                ];
                if class == 1 {
                    lines.push((0x1110, [0xa0, 0xa1, 0xa4, 0xa5]));
                }
                let mut expected = vec![0xee; 0x1000];
                for (at, samples) in lines {
                    expected[at - 0x1000..][..8].copy_from_slice(&ten_bits(&samples));
                }
                assert!(host.ram[0x1000..] == expected);
            } else {
                assert!(host.ram[0x1000..].iter().all(|b| *b == 0xee));
            }
        }
    }

    /// Movie path, YC modes (FHD): the queue starts RESZ (source 0, destination class 2)
    /// before the RIFP run whose two-plane 4:2:2 input of 8x4 (pitch 16) is the inline
    /// picture. RESZ writes nothing until that run ends; then it halves the picture: Y takes
    /// every other pixel of every other line, C the Cb, Cr pair of every other chroma site.
    /// Without the movie path the same start is the still path's packed job, which refuses the
    /// two-plane inline picture.
    #[test]
    fn a_movie_resz_start_scales_the_two_plane_inline_picture_when_the_rifp_run_ends() {
        let mut host = RecordingHost {
            ram_base: RAM,
            ram: vec![0xee; 0x2000],
            ..Default::default()
        };
        for y in 0..4 {
            for x in 0..8 {
                host.ram[y * 16 + x] = (y * 16 + x) as u8;
            }
        }
        for y in 0..4 {
            for x in 0..8 {
                host.ram[0x100 + y * 16 + x] = 0x80 | (y * 16 + x) as u8;
            }
        }
        let inline = YcPicture {
            address: RAM,
            pitch: 16,
            width: 8,
            lines: 4,
            chroma: Some(RAM + 0x100),
        };
        let words = [
            (0x10, 0x1000_0121),
            (0x14, 3 << 16 | 7),
            (0x20, 1 << 16 | 3),
            (0xe0, 16),
            (0xe8, RAM as u32 + 0x1000),
            (0xf0, RAM as u32 + 0x1100),
            (0xf4, 16),
            (0x04, 1),
        ];
        // Without and with the source words a still's direct start left behind (the queued
        // movie start does not program them; +0x10 bit 28 makes it inline all the same).
        for stale in [false, true] {
            host.ram[0x1000..0x1200].fill(0xee);
            let shared = YcOutput::default();
            let mut movie = resz().with_movie_path(shared.clone());
            movie.rifp = Some(shared.clone());
            let mut cx = Cx::new(&mut host, 0, 0, 0);
            let sensor =
                fujimod_emulator_sensor_input::sensor::Sensor::new(None, Default::default());
            let mut rifp = rifp_device(&mut cx, sensor, &shared, true);
            if stale {
                for (o, v) in [(0xd4, RAM as u32 + 0x800), (0xdc, RAM as u32 + 0xa00)] {
                    movie.write(&mut cx, 0xffd0c000 + o, 4, u64::from(v));
                }
            }
            // The X100VI 1.31 4K start: its source extent includes padding around the picture.
            let padded = |o: u64, v: u32| match o {
                0x14 if stale => v + (2 << 16 | 4),
                _ => v,
            };
            for (o, v) in words {
                movie.write(&mut cx, 0xffd0c000 + o, 4, u64::from(padded(o, v)));
            }
            // The X-T5 4.31 FHD run: mode 2 with an input second plane, 8 pixels by 4 lines.
            for (o, v) in [
                (0x08, 0x1000_6012),
                (0x0c, RAM as u32),
                (0x14, RAM as u32 + 0x100),
                (0x1c, 16),
                (0x20, 4 << 16 | 8),
                (0x28, 7),
                (0x2c, 3),
                (0x04, 1),
            ] {
                rifp.write(&mut cx, 0xffd02000 + o, 4, u64::from(v));
            }
            assert!(cx.refusal().is_none());
            assert!(host.ram[0x1000..0x1200].iter().all(|b| *b == 0xee));
            host.now = rifp.next_deadline(0).unwrap();
            let mut cx = Cx::new(&mut host, 0, 0, 0);
            rifp.advance(&mut cx);
            assert!(cx.refusal().is_none(), "{:?}", cx.refusal());
            assert_eq!(
                &host.ram[0x1000..0x1005],
                [0, 2, 4, 6, 0xee],
                "stale {stale}"
            );
            assert_eq!(&host.ram[0x1010..0x1015], [32, 34, 36, 38, 0xee]);
            assert_eq!(&host.ram[0x1100..0x1105], [0x80, 0x81, 0x84, 0x85, 0xee]);
            assert_eq!(host.ram[0x1110], 0xee);
            assert!(shared.take_deferred().is_none());
        }

        let mut still = resz();
        still.rifp.as_ref().unwrap().set(Some(inline));
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        for (o, v) in words {
            still.write(&mut cx, 0xffd0c000 + o, 4, u64::from(v));
        }
        // The still-path start waits for the next RIFP run (RCIZ order); scaling the
        // two-plane inline picture then refuses.
        assert!(cx.refusal().is_none());
        let job = still
            .rifp
            .as_ref()
            .unwrap()
            .take_deferred()
            .expect("a waiting job");
        assert!(
            job.scale(&mut Cx::new(&mut host, 0, 0, 0), Some(inline))
                .is_err()
        );
    }

    /// An inline start (source 0) with RIFP idle waits for the next RIFP run, even when an
    /// older RIFP output exists (the RCIZ queue starts RESZ before RIFP); the waiting job then
    /// reads the picture that run wrote.
    #[test]
    fn a_resz_start_without_source_waits_for_the_next_rifp_run() {
        let mut host = RecordingHost {
            ram_base: RAM,
            ram: vec![0; 0x2000],
            ..Default::default()
        };
        host.ram[..80].copy_from_slice(&picture(8, 4, 20));
        let picture = YcPicture {
            address: RAM,
            pitch: 20,
            width: 8,
            lines: 4,
            chroma: None,
        };
        // The third start is queued (+0x10 bit 28) over source words an earlier direct start
        // left (0x1800, outside the picture): it is inline all the same.
        for (mut resz, queued) in [(resz(), false), (resz_with(picture), false), (resz(), true)] {
            let mut cx = Cx::new(&mut host, 0, 0, 0);
            if queued {
                for (o, v) in [(0x10, RESZ_QUEUED), (0xd4, RAM as u32 + 0x1800), (0xe0, 20)] {
                    resz.write(&mut cx, 0xffd0c000 + o, 4, u64::from(v));
                }
            }
            for (o, v) in [
                (0x14, 3 << 16 | 7),
                (0x20, 3 << 16 | 7),
                (0xe8, RAM as u32 + 0x1000),
                (0xf4, 16),
                (0x04, 1),
            ] {
                resz.write(&mut cx, 0xffd0c000 + o, 4, u64::from(v));
            }
            assert!(cx.refusal().is_none());
            assert!(host.ram[0x1000..0x1040].iter().all(|b| *b == 0));
            let job = resz
                .rifp
                .as_ref()
                .unwrap()
                .take_deferred()
                .expect("a waiting job");
            let mut cx = Cx::new(&mut host, 0, 0, 0);
            job.scale(&mut cx, Some(picture)).unwrap();
            for y in 0..4 {
                assert_eq!(host.ram[0x1000 + y * 16..][..16], host.ram[y * 20..][..16]);
            }
            host.ram[0x1000..0x1040].fill(0);
        }
    }

    /// RCIZ (drive-mode BKT): the queue starts RESZ (source 0) before a RIFP run that has no
    /// output address. When the run ends, its developed lines go straight into the RESZ
    /// destination, halved; nothing is written at the RIFP output words.
    #[test]
    fn a_rifp_run_without_output_streams_into_the_waiting_resz_start() {
        use super::super::preview::{Io, Preview, StillPath};
        let colour = [30u8, 140, 220];
        let mut ram = vec![0u8; 0x4000];
        for y in 0..12 {
            xtrans::mosaic_line_with(
                &colour.repeat(24),
                (y, 0),
                &mut ram[y * 64..y * 64 + 48],
                &xtrans::Response::xt5(1.).mosaic_lut(),
            );
        }
        let mut host = RecordingHost {
            ram_base: RAM,
            ram,
            ..Default::default()
        };
        let sensor = fujimod_emulator_sensor_input::sensor::Sensor::new(None, Default::default());
        sensor.0.lock().unwrap().still_raw = Some(StillRaw {
            address: RAM,
            pitch: 64,
            width: 24,
            lines: 12,
            packed12: false,
            ..Default::default()
        });
        let shared = YcOutput::default();
        let mut io = Io::default();
        let mut rifp = Preview::new(
            true,
            io.clone(),
            &toml::from_str("completion_us=100\nsource_luma=128").unwrap(),
        )
        .unwrap()
        .with_still_path(StillPath {
            sensor,
            output: shared.clone(),
            develop: true,
            movie: false,
            film_lut: None,
            calibration: crate::imaging::colour::CardRawCalibration::default(),
        });
        let mut resz = resz();
        resz.rifp = Some(shared.clone());
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        io.write(&mut cx, 0xffd0104c, 4, 1);
        // RESZ first: source 24x12 (RESZ counts minus one), output 12x6, destination pitch 32.
        for (o, v) in [
            (0x14, 11 << 16 | 23),
            (0x20, 5 << 16 | 11),
            (0xe8, RAM as u32 + 0x2000),
            (0xf4, 32),
            (0x04, 1),
        ] {
            resz.write(&mut cx, 0xffd0c000 + o, 4, u64::from(v));
        }
        // Then RIFP, with no output address.
        let words = rifp_words(RAM, 0);
        for o in [0x0c, 0x10, 0x1c, 0x20] {
            rifp.write(&mut cx, 0xffd02000 + o, 4, u64::from(words(o)));
        }
        rifp.write(&mut cx, 0xffd02004, 4, 1);
        assert!(cx.refusal().is_none());
        host.now = rifp.next_deadline(0).unwrap();
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        rifp.advance(&mut cx);
        assert!(cx.refusal().is_none(), "{:?}", cx.refusal());
        let [y, cb, cr] = xtrans::ycbcr_jfif(colour).map(|v| v as u8);
        for line in 0..6 {
            let at = 0x2000 + line * 32;
            assert_eq!(&host.ram[at..at + 24], [y, y, cb, cr].repeat(6).as_slice());
            assert!(host.ram[at + 24..at + 32].iter().all(|b| *b == 0));
        }
        assert!(host.ram[0x2000 + 6 * 32..].iter().all(|b| *b == 0));
        assert_eq!(shared.get(), None);
        assert!(shared.take_deferred().is_none());
    }

    /// The words of a two-plane RESZ start as the X-T5 4.31 4K recording programs it, scaled
    /// down: source 24x10 (two lines fewer than the RIFP input), crop 24x8, output 12x4,
    /// Y at RAM + 0x2000 and C at RAM + 0x2800, pitch 16.
    const TWO_PLANE_FROM_RAW: [(u64, u32); 8] = [
        (0x10, 0x1000_0121),
        (0x14, 9 << 16 | 23),
        (0x1c, 7 << 16 | 23),
        (0x20, 3 << 16 | 11),
        (0xe8, RAM as u32 + 0x2000),
        (0xf0, RAM as u32 + 0x2800),
        (0xf4, 16),
        (0x04, 1),
    ];

    /// A host whose RAM holds a packed 12-bit RAW of `colour`, 24x12 at pitch 40, and the
    /// sensor that recorded it as its still channel picture; the rest of the RAM is 0xee.
    fn packed_raw_host(
        colour: [u8; 3],
    ) -> (RecordingHost, fujimod_emulator_sensor_input::sensor::Sensor) {
        let mut ram = vec![0xeeu8; 0x4000];
        let mut samples = vec![0u8; 48];
        for y in 0..12 {
            xtrans::mosaic_line_with(
                &colour.repeat(24),
                (y, 0),
                &mut samples,
                &xtrans::Response::xt5(1.).mosaic_lut(),
            );
            xtrans::pack12_line(&samples, &mut ram[y * 40..y * 40 + 36]);
        }
        let sensor = fujimod_emulator_sensor_input::sensor::Sensor::new(None, Default::default());
        sensor.0.lock().unwrap().still_raw = Some(StillRaw {
            address: RAM,
            pitch: 40,
            width: 24,
            lines: 12,
            packed12: true,
            ..Default::default()
        });
        let host = RecordingHost {
            ram_base: RAM,
            ram,
            ..Default::default()
        };
        (host, sensor)
    }

    /// The X-T5 4.31 4K RIFP run, scaled down: RAW input of 24x12 packed 12-bit samples, no
    /// output address, window words that are not sizes (pixels 5..=23, lines 6..=7).
    fn start_raw_movie_run(cx: &mut Cx<'_>, rifp: &mut super::super::preview::Preview) {
        for (o, v) in [
            (0x08, 0x1022_2010),
            (0x0c, RAM as u32),
            (0x1c, 40),
            (0x20, 12 << 16 | 24),
            (0x28, 5 << 16 | 23),
            (0x2c, 6 << 16 | 7),
            (0x04, 1),
        ] {
            rifp.write(cx, 0xffd02000 + o, 4, u64::from(v));
        }
    }

    /// Movie path, RAW modes (4K): the queue starts RESZ (source 0, two-plane destination)
    /// before a RIFP run that develops the sensor RAW and has no output address. When the run
    /// ends, the pixels RESZ samples from the run's whole input are developed straight into
    /// the two destination planes: 12x4 luma, and the Cb, Cr pairs of lines 0 and 2, or of all
    /// four (class 1, H.265 4:2:2). Those of an H.265 movie have 10-bit samples.
    #[test]
    fn a_raw_rifp_run_develops_into_the_waiting_two_plane_resz_start() {
        let colour = [40u8, 180, 90];
        for class in [2, 3, 1] {
            let (mut host, sensor) = packed_raw_host(colour);
            let shared = YcOutput::default();
            let mut resz = movie_resz(&shared, class);
            let mut cx = Cx::new(&mut host, 0, 0, 0);
            let mut rifp = rifp_device(&mut cx, sensor, &shared, true).with_raw_movie();
            start_movie_resz(&mut cx, &mut resz, class);
            start_raw_movie_run(&mut cx, &mut rifp);
            assert!(cx.refusal().is_none());
            assert!(host.ram[0x2000..0x3000].iter().all(|b| *b == 0xee));
            host.now = rifp.next_deadline(0).unwrap();
            let mut cx = Cx::new(&mut host, 0, 0, 0);
            rifp.advance(&mut cx);
            assert!(cx.refusal().is_none(), "{:?}", cx.refusal());
            let [y, cb, cr] = xtrans::ycbcr_jfif(colour).map(|v| v as u8);
            // Twelve 8-bit samples, or 10-bit ones in all 16 bytes of the pitch.
            let samples = |line: Vec<u8>| if class == 2 { line } else { ten_bits(&line) };
            let (luma, chroma) = (samples(vec![y; 12]), samples([cb, cr].repeat(6)));
            let chroma_lines = if class == 1 { 4 } else { 2 };
            let mut expected = vec![0xee; 0x1000];
            for (plane, lines, line) in [(0, 4, luma), (0x800, chroma_lines, chroma)] {
                for n in 0..lines {
                    expected[plane + n * 16..][..line.len()].copy_from_slice(&line);
                }
            }
            assert!(host.ram[0x2000..0x3000] == expected);
            assert_eq!(shared.get(), None);
            assert!(shared.take_deferred().is_none());
        }
    }

    /// The scaler of a RAW movie run: destination class 2 (H.264) on the opt-in movie path, or
    /// class 3 or 1 (H.265 4:2:0 or 4:2:2; X100VI 1.31 4K HQ and 6.2K).
    fn movie_resz(shared: &YcOutput, class: u32) -> Resz {
        let mut resz = if class == 2 {
            resz().with_movie_path(shared.clone())
        } else {
            resz().with_raw_movie_path(shared.clone())
        };
        resz.rifp = Some(shared.clone());
        resz
    }

    fn start_movie_resz(cx: &mut Cx<'_>, resz: &mut Resz, class: u32) {
        for (o, v) in TWO_PLANE_FROM_RAW {
            let v = if o == 0x10 { v & !0x30 | class << 4 } else { v };
            resz.write(cx, 0xffd0c000 + o, 4, u64::from(v));
        }
    }

    /// The same chain without the still path's RAW develop: the waiting start is dropped and
    /// nothing is written; the run does not stop.
    #[test]
    fn a_raw_movie_run_without_the_still_path_writes_nothing() {
        for class in [2, 3, 1] {
            let (mut host, sensor) = packed_raw_host([40, 180, 90]);
            let shared = YcOutput::default();
            let mut resz = movie_resz(&shared, class);
            let mut cx = Cx::new(&mut host, 0, 0, 0);
            let mut rifp = rifp_device(&mut cx, sensor, &shared, false).with_raw_movie();
            start_movie_resz(&mut cx, &mut resz, class);
            assert_eq!(shared.waits_two_plane(), class != 1);
            start_raw_movie_run(&mut cx, &mut rifp);
            host.now = rifp.next_deadline(0).unwrap();
            let mut cx = Cx::new(&mut host, 0, 0, 0);
            rifp.advance(&mut cx);
            assert!(cx.refusal().is_none(), "{:?}", cx.refusal());
            assert!(host.ram[0x2000..0x3000].iter().all(|b| *b == 0xee));
            assert!(shared.take_deferred().is_none());
        }
    }

    /// An inline still RESZ start (RCIZ, class 1) before a RIFP run with no output address also
    /// writes nothing and must not refuse when the movie path is active without
    /// `XT5_STILL_PATH=real`.
    #[test]
    fn an_inline_still_resz_start_without_the_still_path_writes_nothing() {
        use crate::imaging::preview::{Io, Preview, StillPath};

        let (mut host, sensor) = packed_raw_host([40, 180, 90]);
        let mut io = Io::default().with_queue_completion_ticks(1);
        let shared = YcOutput::default();
        let mut rifp = Preview::new(
            true,
            io.clone(),
            &toml::from_str("completion_us=100\nsource_luma=128").unwrap(),
        )
        .unwrap()
        .with_still_path(StillPath {
            sensor,
            output: shared.clone(),
            develop: false,
            movie: true,
            film_lut: None,
            calibration: crate::imaging::colour::CardRawCalibration::default(),
        });
        let mut resz = resz().with_movie_path(shared.clone());
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        io.write(&mut cx, 0xffd0104c, 4, 1);
        for (o, v) in [
            (0x14, 11 << 16 | 23),
            (0x20, 5 << 16 | 11),
            (0xe8, RAM as u32 + 0x2000),
            (0xf4, 32),
            (0x04, 1),
        ] {
            resz.write(&mut cx, 0xffd0c000 + o, 4, u64::from(v));
        }
        let words = rifp_words(RAM, 0);
        for o in [0x0c, 0x10, 0x1c, 0x20] {
            rifp.write(&mut cx, 0xffd02000 + o, 4, u64::from(words(o)));
        }
        rifp.write(&mut cx, 0xffd02004, 4, 1);
        assert!(cx.refusal().is_none());
        host.now = rifp.next_deadline(0).unwrap();
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        rifp.advance(&mut cx);
        assert!(cx.refusal().is_none(), "{:?}", cx.refusal());
        assert!(shared.take_deferred().is_none());
    }

    /// A two-plane start needs a stream at least as large as its source, and a source
    /// address of 0.
    #[test]
    fn a_two_plane_stream_smaller_than_the_resz_source_refuses() {
        // A source address makes the start direct only without the queue bit (+0x10 bit 28).
        let job = |source: u32| ReszJob {
            base: 0xffd0c000,
            layout: &RESZ,
            inline_stream: false,
            words: TWO_PLANE_FROM_RAW
                .into_iter()
                .chain([(0xd4, source)])
                .map(|(o, v)| match o {
                    0x10 if source != 0 => (o, v & !RESZ_QUEUED),
                    _ => (o, v),
                })
                .collect(),
        };
        assert!(job(0).two_plane() && job(0).inline_source());
        assert!(
            job(0)
                .two_plane_plan(TwoPlaneSource::Stream(24, 12))
                .is_ok()
        );
        assert!(
            job(0)
                .two_plane_plan(TwoPlaneSource::Stream(24, 9))
                .is_err()
        );
        assert!(
            job(0)
                .two_plane_plan(TwoPlaneSource::Stream(22, 12))
                .is_err()
        );
        assert!(!job(RAM as u32).inline_source());
        assert!(
            job(RAM as u32)
                .two_plane_plan(TwoPlaneSource::Stream(24, 12))
                .is_err()
        );
    }

    /// The stream ends before the RESZ crop does: the job refuses up front.
    #[test]
    fn a_resz_stream_shorter_than_the_crop_refuses() {
        let job = ReszJob {
            base: 0xffd0c000,
            layout: &RESZ,
            inline_stream: false,
            words: [
                (0x14, 11 << 16 | 23),
                (0x20, 5 << 16 | 11),
                (0xe8, RAM as u32),
                (0xf4, 32),
            ]
            .into_iter()
            .collect(),
        };
        let mut host = RecordingHost {
            ram_base: RAM,
            ram: vec![0; 0x1000],
            ..Default::default()
        };
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        assert!(job.stream(&mut cx, (24, 12)).is_ok());
        assert!(job.stream(&mut cx, (24, 10)).is_err());
        assert!(job.stream(&mut cx, (22, 12)).is_err());
    }

    /// The chain on the devices: the still RAW, a queued RIFP run that develops it, and an
    /// inline RESZ start (source 0) during that run, which scales the RIFP output when the run
    /// ends.
    #[test]
    fn an_inline_resz_start_scales_the_rifp_output_when_the_run_ends() {
        use super::super::preview::{Io, Preview, StillPath};
        let colour = [200u8, 60, 120];
        let mut ram = vec![0u8; 0x4000];
        for y in 0..12 {
            xtrans::mosaic_line_with(
                &colour.repeat(24),
                (y, 0),
                &mut ram[y * 64..y * 64 + 48],
                &xtrans::Response::xt5(1.).mosaic_lut(),
            );
        }
        let mut host = RecordingHost {
            ram_base: RAM,
            ram,
            ..Default::default()
        };
        let sensor = fujimod_emulator_sensor_input::sensor::Sensor::new(None, Default::default());
        sensor.0.lock().unwrap().still_raw = Some(StillRaw {
            address: RAM,
            pitch: 64,
            width: 24,
            lines: 12,
            packed12: false,
            ..Default::default()
        });
        let shared = YcOutput::default();
        let mut io = Io::default();
        let mut rifp = Preview::new(
            true,
            io.clone(),
            &toml::from_str("completion_us=100\nsource_luma=128").unwrap(),
        )
        .unwrap()
        .with_still_path(StillPath {
            sensor,
            output: shared.clone(),
            develop: true,
            movie: false,
            film_lut: None,
            calibration: crate::imaging::colour::CardRawCalibration::default(),
        });
        let mut resz = resz();
        resz.rifp = Some(shared.clone());
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        io.write(&mut cx, 0xffd0104c, 4, 1);
        let words = rifp_words(RAM, RAM + 0x1000);
        for o in [0x0c, 0x10, 0x1c, 0x20, 0x40, 0x44, 0x50] {
            rifp.write(&mut cx, 0xffd02000 + o, 4, u64::from(words(o)));
        }
        rifp.write(&mut cx, 0xffd02004, 4, 1);
        for (o, v) in [
            (0x14, 11 << 16 | 23),
            (0x20, 5 << 16 | 11),
            (0xe8, RAM as u32 + 0x2000),
            (0xf4, 32),
            (0x04, 1),
        ] {
            resz.write(&mut cx, 0xffd0c000 + o, 4, u64::from(v));
        }
        assert!(cx.refusal().is_none());
        assert!(host.ram[0x2000..0x2000 + 24].iter().all(|b| *b == 0));
        host.now = rifp.next_deadline(0).unwrap();
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        rifp.advance(&mut cx);
        assert!(cx.refusal().is_none());
        let [y, cb, cr] = xtrans::ycbcr_jfif(colour).map(|v| v as u8);
        for line in 0..6 {
            let at = 0x2000 + line * 32;
            assert_eq!(&host.ram[at..at + 24], [y, y, cb, cr].repeat(6).as_slice());
        }
        assert_eq!(shared.get().map(|p| p.address), Some(RAM + 0x1000));
    }

    /// One queued RIFP run on the device: program its words and start it, then let it end.
    #[allow(clippy::too_many_arguments)]
    fn run_rifp(
        rifp: &mut super::super::preview::Preview,
        host: &mut RecordingHost,
        mode: u32,
        input: u64,
        pitch: u32,
        size: (u32, u32),
        output: u64,
        out_pitch: u32,
    ) {
        for (o, v) in [
            (0x08, mode),
            (0x0c, input as u32),
            (0x10, (input >> 32) as u32),
            (0x1c, pitch),
            (0x20, size.1 << 16 | size.0),
            (0x40, output as u32),
            (0x44, (output >> 32) as u32),
            (0x50, out_pitch),
        ] {
            let mut cx = Cx::new(&mut *host, 0, 0, 0);
            rifp.write(&mut cx, 0xffd02000 + o, 4, u64::from(v));
            assert!(cx.refusal().is_none());
        }
        let mut cx = Cx::new(&mut *host, 0, 0, 0);
        rifp.write(&mut cx, 0xffd02004, 4, 1);
        assert!(cx.refusal().is_none());
        drop(cx);
        host.now = rifp.next_deadline(0).expect("a scheduled run end");
        let mut cx = Cx::new(&mut *host, 0, 0, 0);
        rifp.advance(&mut cx);
        assert!(cx.refusal().is_none());
    }

    /// X-T50 1.32 in-camera RAW CONVERSION on the devices. The card RAW (a RAW the still
    /// channel did not write, mode 0x11221000) develops to a picture at an address inside the
    /// still RAW the capture left; the two mode 0x10002002 runs that follow read that picture.
    /// The picture replaced the RAW bytes, so the copies read the picture, not RAW, and the
    /// develop still inherits the record's exposure.
    #[test]
    fn a_picture_written_over_the_still_raw_is_copied_not_developed() {
        use super::super::preview::{Io, Preview, StillPath};
        const STILL: usize = 0x000;
        const CARD: usize = 0x800;
        let colour = [40u8, 180, 90];
        let exposure = 1.25;
        let response = xtrans::Response::xt5(exposure);
        let mut ram = vec![0u8; 0x4000];
        for base in [STILL, CARD] {
            for y in 0..12 {
                xtrans::mosaic_line_with(
                    &colour.repeat(24),
                    (y, 0),
                    &mut ram[base + y * 64..base + y * 64 + 48],
                    &response.mosaic_lut(),
                );
            }
        }
        let mut host = RecordingHost {
            ram_base: RAM,
            ram,
            ..Default::default()
        };
        let sensor = fujimod_emulator_sensor_input::sensor::Sensor::new(None, Default::default());
        sensor.record_derived_raw(StillRaw {
            address: RAM + STILL as u64,
            pitch: 64,
            width: 24,
            lines: 12,
            packed12: false,
            phase: (0, 0),
            cfa: Default::default(),
            exposure,
        });
        let shared = YcOutput::default();
        let mut io = Io::default();
        let mut rifp = Preview::new(
            true,
            io.clone(),
            &toml::from_str("completion_us=100\nsource_luma=128").unwrap(),
        )
        .unwrap()
        .with_still_path(StillPath {
            sensor: sensor.clone(),
            output: shared.clone(),
            develop: true,
            movie: false,
            film_lut: None,
            calibration: crate::imaging::colour::CardRawCalibration::default(),
        });
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        io.write(&mut cx, 0xffd0104c, 4, 1);
        drop(cx);
        // Run 0: the card RAW develops (mode 0x11221000) to 0x100, inside the still RAW at 0
        // (24x12, pitch 64): the picture covers lines 4..16 of that RAW.
        run_rifp(
            &mut rifp,
            &mut host,
            0x1122_1000,
            RAM + CARD as u64,
            64,
            (24, 12),
            RAM + 0x100,
            64,
        );
        let [y, cb, cr] = xtrans::ycbcr_jfif(colour).map(|v| v as u8);
        for line in 0..12 {
            let at = 0x100 + line * 64;
            assert_eq!(&host.ram[at..at + 48], [y, y, cb, cr].repeat(12).as_slice());
        }
        // The record kept the lines before the picture and its exposure.
        let record = sensor.still_raw().unwrap();
        assert_eq!((record.lines, record.exposure), (4, exposure));
        // Run 1: mode 0x10002002 from the picture: a copy of the picture's bytes.
        run_rifp(
            &mut rifp,
            &mut host,
            0x1000_2002,
            RAM + 0x100,
            64,
            (24, 12),
            RAM + 0x2000,
            64,
        );
        for line in 0..12 {
            let (to, from) = (0x2000 + line * 64, 0x100 + line * 64);
            assert_eq!(host.ram[to..to + 48], host.ram[from..from + 48]);
        }
        // Run 2: the card RAW develops again, at the record's exposure, to 0x1000.
        run_rifp(
            &mut rifp,
            &mut host,
            0x1122_1000,
            RAM + CARD as u64,
            64,
            (24, 12),
            RAM + 0x1000,
            64,
        );
        for line in 0..12 {
            let (to, from) = (0x1000 + line * 64, 0x100 + line * 64);
            assert_eq!(host.ram[to..to + 48], host.ram[from..from + 48]);
        }
        // Run 3: mode 0x10002002 from that picture: copied byte for byte.
        run_rifp(
            &mut rifp,
            &mut host,
            0x1000_2002,
            RAM + 0x1000,
            64,
            (24, 12),
            RAM + 0x3000,
            64,
        );
        for line in 0..12 {
            let (to, from) = (0x3000 + line * 64, 0x1000 + line * 64);
            assert_eq!(host.ram[to..to + 48], host.ram[from..from + 48]);
        }
    }

    /// RZL2: the RESZ layout with the address words 4 bytes lower and no inline source. Two
    /// starts as CreateInnerYC programs them: every other line of the main picture to the
    /// preview, then the preview to the thumbnail.
    #[test]
    fn rzl2_scales_with_its_address_words_and_refuses_a_zero_source() {
        let options = toml::from_str(
            "irq = 205\n\
             registers = [{ offset = 0x00, mode = \"constant\", value = 0x1 }]\n\
             starts = [{ offset = 0x04, mask = 0x1 }]\n\
             delay_us = 200\n\
             completion = [{ offset = 0x104, set = 0x1 }, { offset = 0x04, clear = 0x1 }]\n\
             ack = { offset = 0x108, mode = \"w1c\", status_offset = 0x104, bits = 0x7 }",
        )
        .unwrap();
        let base = 0xff984000;
        let mut rzl2 = Resz::with_layout(
            &RZL2,
            base,
            CompletionStub::new(base, 0x1000, options, 1000).unwrap(),
            Some(YcOutput::default()),
        );
        assert_eq!(rzl2.name(), "imaging-rzl2");
        let mut host = RecordingHost {
            ram_base: RAM,
            ram: vec![0; 0x2000],
            ..Default::default()
        };
        host.ram[..80].copy_from_slice(&picture(8, 4, 20));
        // Pass 1: lines 0 and 2 (pitch doubled, 2 lines) of the 8x4 picture to 4x2.
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        for (o, v) in [
            (0x14, 1 << 16 | 7),
            (0x1c, 1 << 16 | 7),
            (0x20, 1 << 16 | 3),
            (0xd0, RAM as u32),
            (0xdc, 40),
            (0xe4, RAM as u32 + 0x1000),
            (0xf0, 16),
            (0x04, 1),
        ] {
            rzl2.write(&mut cx, base + o, 4, u64::from(v));
        }
        assert!(cx.refusal().is_none());
        assert_eq!(
            &host.ram[0x1000..0x1008],
            [0, 2, 0x80, 0x40, 4, 6, 0x82, 0x40]
        );
        assert_eq!(
            &host.ram[0x1010..0x1018],
            [32, 34, 0x80, 0x42, 36, 38, 0x82, 0x42]
        );
        host.now = rzl2.next_deadline(0).unwrap();
        rzl2.advance(&mut Cx::new(&mut host, 0, 0, 0));
        assert_eq!(
            rzl2.read(&mut Cx::new(&mut host, 0, 0, 0), base + 0x104, 4) & 1,
            1
        );
        assert!(host.irqs.contains(&(205, true)));
        rzl2.write(&mut Cx::new(&mut host, 0, 0, 0), base + 0x108, 4, 7);
        // Pass 2: the 4x2 preview to 2x1.
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        for (o, v) in [
            (0x14, 1 << 16 | 3),
            (0x1c, 1 << 16 | 3),
            (0x20, 1),
            (0xd0, RAM as u32 + 0x1000),
            (0xdc, 16),
            (0xe4, RAM as u32 + 0x1800),
            (0xf0, 4),
            (0x04, 1),
        ] {
            rzl2.write(&mut cx, base + o, 4, u64::from(v));
        }
        assert!(cx.refusal().is_none());
        assert_eq!(&host.ram[0x1800..0x1804], [0, 4, 0x80, 0x40]);
        // A zero source address refuses, although a RIFP output exists.
        let mut rzl2 = Resz::with_layout(
            &RZL2,
            base,
            CompletionStub::new(
                base,
                0x1000,
                toml::from_str("starts = [{ offset = 0x04, mask = 0x1 }]\ndelay_us = 200").unwrap(),
                1000,
            )
            .unwrap(),
            Some(YcOutput::default()),
        );
        rzl2.rifp.as_ref().unwrap().set(Some(YcPicture {
            address: RAM,
            pitch: 20,
            width: 8,
            lines: 4,
            chroma: None,
        }));
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        for (o, v) in [
            (0x14, 3 << 16 | 7),
            (0x20, 3 << 16 | 7),
            (0xe4, RAM as u32 + 0x1000),
            (0xf0, 16),
            (0x04, 1),
        ] {
            rzl2.write(&mut cx, base + o, 4, u64::from(v));
        }
        assert!(cx.refusal().is_some());
    }

    /// A two-plane 4:2:0 source (source class 2 or 3 with a second source plane; the decoded
    /// movie picture in playback and the movie thumbnail source) is written as packed 4:2:2: each
    /// pixel pair takes its two luma samples and the Cb, Cr pair of its chroma site. Here an
    /// 8x4 picture is halved to 4x2 by RZL2 (crop and output 4x2 after decimation by 2).
    #[test]
    fn a_two_plane_source_scales_to_a_packed_destination() {
        let base = 0xff984000;
        let stub = || {
            CompletionStub::new(
                base,
                0x1000,
                toml::from_str("starts = [{ offset = 0x04, mask = 0x1 }]\ndelay_us = 200").unwrap(),
                1000,
            )
            .unwrap()
        };
        let mut rzl2 = Resz::with_layout(&RZL2, base, stub(), Some(YcOutput::default()));
        let mut host = RecordingHost {
            ram_base: RAM,
            ram: vec![0xee; 0x2000],
            ..Default::default()
        };
        // Y at 0x000 (pitch 16): 10 * line + x. C at 0x100: Cb = 100 + 10 * line + site,
        // Cr = 200 + 10 * line + site.
        for y in 0..4 {
            for x in 0..8 {
                host.ram[y * 16 + x] = (10 * y + x) as u8;
            }
        }
        for y in 0..2 {
            for site in 0..4 {
                host.ram[0x100 + y * 16 + 2 * site] = (100 + 10 * y + site) as u8;
                host.ram[0x100 + y * 16 + 2 * site + 1] = (200 + 10 * y + site) as u8;
            }
        }
        let words = [
            (0x10, 0x102),
            (0x14, 3 << 16 | 7),
            (0x1c, 1 << 16 | 3),
            (0x20, 1 << 16 | 3),
            (0x24, 1 << 16 | 0x1000),
            (0x28, 1 << 16 | 0x1000),
            (0xd0, RAM as u32),
            (0xd8, RAM as u32 + 0x100),
            (0xdc, 16),
            (0xe4, RAM as u32 + 0x1000),
            (0xf0, 16),
            (0x04, 1),
        ];
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        for (o, v) in words {
            rzl2.write(&mut cx, base + o, 4, u64::from(v));
        }
        assert!(cx.refusal().is_none());
        // Output line 0 reads source line 0, pixels 0, 2, 4, 6; line 1 reads source line 2.
        assert_eq!(
            &host.ram[0x1000..0x1009],
            [0, 2, 100, 200, 4, 6, 102, 202, 0xee]
        );
        assert_eq!(
            &host.ram[0x1010..0x1018],
            [20, 22, 110, 210, 24, 26, 112, 212]
        );
        // The same picture with 10-bit samples (three in a word: 12 bytes) as an H.265 4:2:0
        // movie has it (source class 3), and with each chroma line twice, as a 4:2:2 one (1).
        // The pitch can be long enough for a packed line (FHD: 0x1600).
        for (class, lines, pitch) in [(3, 2, 12), (1, 4, 12), (1, 4, 20)] {
            for (at, lines) in [(0, 4), (0x100, lines)] {
                for y in 0..lines {
                    let source = if at == 0 { y } else { y * 2 / lines };
                    let samples = host.ram[at + source * 16..][..8].iter();
                    let samples: Vec<u16> = samples.map(|v| u16::from(*v) << 2).collect();
                    host.ram[at + 0x800 + y * pitch..][..12]
                        .copy_from_slice(&ten_bit_line(&samples));
                }
            }
            host.ram[0x1800..0x1820].fill(0xee);
            let mut ten_bit = Resz::with_layout(&RZL2, base, stub(), Some(YcOutput::default()));
            let mut cx = Cx::new(&mut host, 0, 0, 0);
            for (o, v) in words {
                let v = match o {
                    0x10 => 0x100 | class,
                    0xd0 | 0xd8 => v + 0x800,
                    0xdc => pitch as u32,
                    0xe4 => v + 0x800,
                    _ => v,
                };
                ten_bit.write(&mut cx, base + o, 4, u64::from(v));
            }
            assert!(cx.refusal().is_none());
            assert_eq!(host.ram[0x1800..0x1820], host.ram[0x1000..0x1020]);
        }
        // Without the second source plane, or with source class 0, the job is the packed one.
        for (class, second_plane) in [(2, false), (0, true)] {
            host.ram[0x1000..0x1004].fill(0xee);
            let mut packed = Resz::with_layout(&RZL2, base, stub(), Some(YcOutput::default()));
            let mut cx = Cx::new(&mut host, 0, 0, 0);
            for (o, v) in words {
                let v = if o == 0x10 { 0x100 | class } else { v };
                if o != 0xd8 || second_plane {
                    packed.write(&mut cx, base + o, 4, u64::from(v));
                }
            }
            assert!(cx.refusal().is_none());
            assert_eq!(&host.ram[0x1000..0x1004], [0, 4, 2, 3]);
        }
        // A two-plane destination next to the two-plane source is not this job.
        let mut both = Resz::with_layout(&RZL2, base, stub(), Some(YcOutput::default()));
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        for (o, v) in words {
            if o != 0x04 {
                both.write(
                    &mut cx,
                    base + o,
                    4,
                    u64::from(if o == 0x10 { 0x122 } else { v }),
                );
            }
        }
        both.write(&mut cx, base + 0xec, 4, RAM + 0x1800);
        assert!(both.job().two_plane() && !both.job().two_plane_source());
    }

    /// The advanced-filter scaler: the X-T5 4.31 ADV live-view start shape (source size, crop
    /// and output equal, RZL2 address words). The start copies the picture, completes with
    /// status +0x104 bit 0 and interrupt 204, and the handler's acknowledge (+0x108 = 7) lowers
    /// the line; +0x00 and +0x100 read the driver's reset and stop poll values.
    #[test]
    fn the_filter_scaler_copies_its_source_and_completes_on_interrupt_204() {
        let options = toml::from_str(
            "irq = 204\n\
             registers = [{ offset = 0x00, mode = \"constant\", value = 0x1 },\n\
                          { offset = 0x100, mode = \"constant\", value = 0x01000100 }]\n\
             starts = [{ offset = 0x04, mask = 0x1 }]\n\
             delay_us = 200\n\
             completion = [{ offset = 0x104, set = 0x1 }, { offset = 0x04, clear = 0x1 }]\n\
             ack = { offset = 0x108, mode = \"w1c\", status_offset = 0x104, bits = 0x7 }\n\
             irq_mask_offset = 0x10c\n\
             irq_mask_bit = 0\n\
             irq_mask_set_masks = false",
        )
        .unwrap();
        let base = 0xff983000;
        let mut filter = Resz::with_layout(
            &FILTER,
            base,
            CompletionStub::new(base, 0x1000, options, 1000).unwrap(),
            Some(YcOutput::default()),
        );
        assert_eq!(filter.name(), "imaging-filter-scaler");
        let mut host = RecordingHost {
            ram_base: RAM,
            ram: vec![0; 0x2000],
            ..Default::default()
        };
        host.ram[..80].copy_from_slice(&picture(8, 4, 20));
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        assert_eq!(filter.read(&mut cx, base, 4), 1);
        assert_eq!(filter.read(&mut cx, base + 0x100, 4), 0x0100_0100);
        for (o, v) in [
            (0x10c, 7),
            (0x14, 3 << 16 | 7),
            (0x1c, 3 << 16 | 7),
            (0x20, 3 << 16 | 7),
            (0x24, 0x1000),
            (0x28, 0x1000),
            (0xd0, RAM as u32),
            (0xdc, 20),
            (0xe4, RAM as u32 + 0x1000),
            (0xf0, 32),
            (0x04, 1),
        ] {
            filter.write(&mut cx, base + o, 4, u64::from(v));
        }
        assert!(cx.refusal().is_none());
        for line in 0..4 {
            assert_eq!(
                host.ram[0x1000 + line * 32..][..16],
                host.ram[line * 20..][..16]
            );
        }
        assert!(!host.irqs.contains(&(204, true)));
        host.now = filter.next_deadline(0).unwrap();
        filter.advance(&mut Cx::new(&mut host, 0, 0, 0));
        assert_eq!(
            filter.read(&mut Cx::new(&mut host, 0, 0, 0), base + 0x104, 4),
            1
        );
        assert_eq!(
            filter.read(&mut Cx::new(&mut host, 0, 0, 0), base + 0x04, 4),
            0
        );
        assert_eq!(host.irqs.last(), Some(&(204, true)));
        filter.write(&mut Cx::new(&mut host, 0, 0, 0), base + 0x108, 4, 7);
        assert_eq!(
            filter.read(&mut Cx::new(&mut host, 0, 0, 0), base + 0x104, 4),
            0
        );
        assert_eq!(host.irqs.last(), Some(&(204, false)));
    }

    /// Colour bars through the X-T5 4.31 preview and playback scalers (run45 words): RZL2
    /// decimates the picture by 4 (+0x24 / +0x28 = 0x21000) and crops the whole decimated
    /// picture to the 640x480 preview; RESZ scales its 640x426 letterbox band to the 960x640
    /// panel. Reading the crop in source pixels showed only the first quarter of each axis
    /// (2 of the 8 bars, no lower part).
    #[test]
    fn decimated_crop_keeps_every_colour_bar_from_capture_to_panel() {
        const BARS: usize = 8;
        let bar = |b: usize| [16 + 28 * b as u8, 0x80 + b as u8, 0x40 + b as u8];
        let (width, lines) = (2560, 1920);
        let (preview, panel) = (RAM + 0xa0_0000, RAM + 0xc0_0000);
        let mut ram = vec![0u8; 0xe0_0000];
        for y in 0..lines {
            for pair in 0..width / 2 {
                // The lower quarter is a ramp: Y follows the line.
                let [luma, cb, cr] = if y < lines * 3 / 4 {
                    bar(pair * 2 * BARS / width)
                } else {
                    [(y / 8) as u8, 0x80, 0x80]
                };
                ram[y * width * 2 + pair * 4..][..4].copy_from_slice(&[luma, luma, cb, cr]);
            }
        }
        let mut host = RecordingHost {
            ram_base: RAM,
            ram,
            ..Default::default()
        };
        let stub = |irq: u32| {
            let options = toml::from_str(&format!(
                "irq = {irq}\nstarts = [{{ offset = 0x04, mask = 0x1 }}]\ndelay_us = 200"
            ))
            .unwrap();
            move |base| CompletionStub::new(base, 0x1000, options, 1000).unwrap()
        };
        let base = 0xff984000;
        let mut rzl2 = Resz::with_layout(&RZL2, base, stub(205)(base), Some(YcOutput::default()));
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        for (o, v) in [
            (0x14, 1919 << 16 | 2559),
            (0x1c, 479 << 16 | 639),
            (0x20, 479 << 16 | 639),
            (0x24, 0x21000),
            (0x28, 0x21000),
            (0xd0, RAM as u32),
            (0xdc, 2560 * 2),
            (0xe4, preview as u32),
            (0xf0, 0x500),
            (0x04, 1),
        ] {
            rzl2.write(&mut cx, base + o, 4, u64::from(v));
        }
        assert!(cx.refusal().is_none(), "{:?}", cx.refusal());
        let mut resz = Resz::new(0xffd0c000, stub(203)(0xffd0c000), Some(YcOutput::default()));
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        for (o, v) in [
            (0x14, 431 << 16 | 639),
            (0x1c, 425 << 16 | 639),
            (0x20, 639 << 16 | 959),
            (0x24, 2729),
            (0x28, 2724),
            (0xd4, (preview + 27 * 0x500) as u32),
            (0xe0, 0x500),
            (0xe8, panel as u32),
            (0xf4, 0x780),
            (0x04, 1),
        ] {
            resz.write(&mut cx, 0xffd0c000 + o, 4, u64::from(v));
        }
        assert!(cx.refusal().is_none(), "{:?}", cx.refusal());
        let pixel = |x: usize, y: usize| {
            let at = (panel - RAM) as usize + y * 0x780 + x / 2 * 4;
            let p = &host.ram[at..at + 4];
            [p[x % 2], p[2], p[3]]
        };
        // Preview lines 27..453 are source lines 108..1812: bars down to panel line ~531,
        // the ramp below.
        for b in 0..BARS {
            assert_eq!(pixel(b * 120 + 60, 100), bar(b), "bar {b}");
            assert_eq!(pixel(b * 120 + 60, 500), bar(b), "bar {b} low");
        }
        let ramp = pixel(480, 600)[0];
        assert!(
            usize::from(ramp) >= 1440 / 8 && pixel(480, 639)[0] > ramp,
            "ramp {ramp}"
        );
        // An undecoded shift (3) refuses.
        let mut rzl2 = Resz::with_layout(&RZL2, base, stub(205)(base), Some(YcOutput::default()));
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        for (o, v) in [
            (0x14, 1919 << 16 | 2559),
            (0x20, 479 << 16 | 639),
            (0x24, 0x31000),
            (0xd0, RAM as u32),
            (0xdc, 2560 * 2),
            (0xe4, preview as u32),
            (0xf0, 0x500),
            (0x04, 1),
        ] {
            rzl2.write(&mut cx, base + o, 4, u64::from(v));
        }
        let refusal = cx.refusal().unwrap();
        assert!(refusal.contains("undecoded step words"), "{refusal}");
    }

    fn resz_with(picture: YcPicture) -> Resz {
        let resz = resz();
        resz.rifp.as_ref().unwrap().set(Some(picture));
        resz
    }

    /// Film-1 PROVIA's 40-u16 record (`s42-films-blocks.json` zones).
    const FILM1_GAIN_ROW: [u16; 40] = [
        2190, 2185, 2179, 2174, 2169, 2164, 2159, 2148, 2138, 2129, 2109, 2091, 2073, 2038, 2006,
        1978, 1931, 1891, 1854, 1801, 1732, 1690, 1624, 1644, 1588, 1487, 1417, 1320, 1227, 1141,
        1066, 990, 925, 871, 766, 694, 640, 585, 548, 512,
    ];

    fn set_gain_row_words(words: &mut std::collections::BTreeMap<u64, u32>, points: &[u16; 40]) {
        for (i, pair) in points.chunks(2).enumerate() {
            let high = u32::from(pair.get(1).copied().unwrap_or(0));
            words.insert(0x4008 + 4 * i as u64, u32::from(pair[0]) | high << 16);
        }
    }

    fn set_matrix_words(
        words: &mut std::collections::BTreeMap<u64, u32>,
        at: u64,
        matrix: [[i32; 3]; 3],
    ) {
        for (row, values) in matrix.iter().enumerate() {
            for (column, value) in values.iter().enumerate() {
                let index = 4 * row + column;
                let word = at + (index as u64 / 2) * 4;
                let shift = (index % 2) * 16;
                *words.entry(word).or_default() |= ((*value as u32) & 0x1fff) << shift;
            }
        }
    }

    fn table_bytes(green: bool) -> Vec<u8> {
        let mut bytes = vec![0u8; 0xb640];
        for b in 0..17usize {
            for g in 0..17usize {
                for r in 0..17usize {
                    let bank = ((b & 1) << 2) | ((g & 1) << 1) | (r & 1);
                    let index = (b >> 1) * 81 + (g >> 1) * 9 + (r >> 1);
                    let off = (bank * 729 + index) * 8;
                    let axis = |i: usize| (i as f64 * 4095.0 / 16.0).round() as u32;
                    let node = if green {
                        [0, 4095, 0]
                    } else {
                        [axis(r), axis(g), axis(b)]
                    };
                    let w0 = node[0] | node[1] << 16;
                    bytes[off..off + 4].copy_from_slice(&w0.to_le_bytes());
                    bytes[off + 4..off + 8].copy_from_slice(&node[2].to_le_bytes());
                }
            }
        }
        bytes
    }

    /// The X-T50 1.32 catalog record's `picture_calibration` option, as test data: level gain
    /// 0.59 with the fitted quadratic shading field.
    const TEST_CALIBRATION: crate::imaging::colour::CardRawCalibration =
        crate::imaging::colour::CardRawCalibration {
            level_gain: 0.59,
            shading: Some([0.0021, -0.0002, 0.2760, 0.0205, -0.0086]),
        };
    /// The neutral calibration a firmware without a `picture_calibration` option runs.
    const NEUTRAL: crate::imaging::colour::CardRawCalibration =
        crate::imaging::colour::CardRawCalibration {
            level_gain: 1.0,
            shading: None,
        };

    fn card_raw_line(
        template: &[u8],
        words: &std::collections::BTreeMap<u64, u32>,
        table: Option<&[u8]>,
        calibration: crate::imaging::colour::CardRawCalibration,
        line_bytes: usize,
    ) -> Vec<u8> {
        let mut ram = template.to_vec();
        if let Some(table) = table {
            ram[0x2000..0x2000 + table.len()].copy_from_slice(table);
        }
        let mut host = RecordingHost {
            ram_base: RAM,
            ram,
            ..Default::default()
        };
        let word = |o: u64| words.get(&o).copied().unwrap_or(0);
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        rifp_run_with_lut(&mut cx, word, None, xtrans::Cfa::XTrans, None, calibration).unwrap();
        host.ram[0x1000..0x1000 + line_bytes].to_vec()
    }

    fn card_raw_pixel(
        template: &[u8],
        words: &std::collections::BTreeMap<u64, u32>,
        table: Option<&[u8]>,
        calibration: crate::imaging::colour::CardRawCalibration,
    ) -> [u8; 4] {
        let line = card_raw_line(template, words, table, calibration, 4);
        [line[0], line[1], line[2], line[3]]
    }

    /// A card-RAW develop applies the level gain and the fitted shading field of the catalog
    /// calibration, the gain row the run programs and the first-set 3D table it selects; a
    /// firmware without a calibration runs the same model with the neutral calibration.
    #[test]
    fn card_raw_develop_applies_the_gain_row_calibration_and_first_set_table() {
        // Flat raw samples 4096 on every CFA site.
        let mut template = vec![0u8; 0x10000];
        for chunk in template[..64 * 12].as_chunks_mut::<2>().0.iter_mut() {
            chunk.copy_from_slice(&4096u16.to_le_bytes());
        }
        let mut words = std::collections::BTreeMap::new();
        for (offset, value) in [
            (0x08, 0x1122_0000u32),
            (0x0c, RAM as u32),
            (0x1c, 64),
            (0x20, 12 << 16 | 24),
            (0x40, (RAM + 0x1000) as u32),
            (0x50, 48),
            (0x4004, 0x000c_0e06),
        ] {
            words.insert(offset, value);
        }
        set_gain_row_words(&mut words, &FILM1_GAIN_ROW);

        // Row + E + the lens-shading field, no 3D table selected. The 24 x 12 test frame's
        // pixel pair 0..1 sits at the frame corner (u = -1, v = -1, shade 1.3311).
        assert_eq!(
            card_raw_pixel(&template, &words, None, TEST_CALIBRATION),
            [222, 221, 139, 152]
        );
        // The neutral calibration (level gain 1.0, no fitted field) runs the same gain row on
        // the same words and develops differently: the calibration is the option's doing.
        assert_ne!(
            card_raw_pixel(&template, &words, None, NEUTRAL),
            [222, 221, 139, 152]
        );

        // Enable the first-set selector with a synthetic constant-green table at RAM+0x2000.
        let to_rgb = [[1024, 0, 1436], [1024, -352, -731], [1024, 1815, 0]];
        let to_ycbcr = [[306, 601, 117], [-173, -339, 512], [512, -429, -83]];
        let ptr = (RAM + 0x2000) as u32;
        words.insert(0x6000, 1);
        words.insert(0x6034, ptr);
        words.insert(0x6038, 0);
        words.insert(0x603c, 1);
        set_matrix_words(&mut words, 0x6004, to_rgb);
        set_matrix_words(&mut words, 0x601c, to_ycbcr);
        let green = table_bytes(true);
        // Table output constant green: Y=(601*255+512)>>10? In the model exact [150,44,21].
        assert_eq!(
            card_raw_pixel(&template, &words, Some(&green), TEST_CALIBRATION),
            [150, 150, 44, 21]
        );
        // The selector is the registers' doing: the same words select the same table without a
        // calibration (a constant table gives the same output whatever the level was).
        assert_eq!(
            card_raw_pixel(&template, &words, Some(&green), NEUTRAL),
            [150, 150, 44, 21]
        );
        // Identity 8-bank table decodes and preserves the no-table result.
        let identity = table_bytes(false);
        assert_eq!(
            card_raw_pixel(&template, &words, Some(&identity), TEST_CALIBRATION),
            [222, 221, 139, 152]
        );
        // The gain row is the registers' doing: without a calibration the row words still
        // change the develop.
        let mut bare = words.clone();
        for i in 0..20u64 {
            bare.remove(&(0x4008 + 4 * i));
        }
        assert_ne!(
            card_raw_pixel(&template, &bare, None, NEUTRAL),
            card_raw_pixel(&template, &words, None, NEUTRAL)
        );
    }

    /// A card-RAW develop reads the 13-node radial lens-shading table from the RIFP words
    /// `0xffd0509c..0xffd050cc` (13 words of two Q11 curves averaged at `r^2 = k/12`): a
    /// programmed table replaces the calibrated quadratic field, while a zero table keeps that
    /// field (the pinned `[222, 221, 139, 152]` of the test above).
    #[test]
    fn card_raw_develop_uses_the_programmed_radial_shading_table() {
        let mut template = vec![0u8; 0x10000];
        for chunk in template[..64 * 12].as_chunks_mut::<2>().0.iter_mut() {
            chunk.copy_from_slice(&4096u16.to_le_bytes());
        }
        let mut words = std::collections::BTreeMap::new();
        for (offset, value) in [
            (0x08, 0x1122_0000u32),
            (0x0c, RAM as u32),
            (0x1c, 64),
            (0x20, 12 << 16 | 24),
            (0x40, (RAM + 0x1000) as u32),
            (0x50, 48),
            (0x4004, 0x000c_0e06),
        ] {
            words.insert(offset, value);
        }
        set_gain_row_words(&mut words, &FILM1_GAIN_ROW);
        // Absent table: the quadratic fallback (corner field 1.3311).
        assert_eq!(
            card_raw_pixel(&template, &words, None, TEST_CALIBRATION),
            [222, 221, 139, 152]
        );
        // Zero table words are also absent.
        for k in 0..13u64 {
            words.insert(0x309c + 4 * k, 0);
        }
        assert_eq!(
            card_raw_pixel(&template, &words, None, TEST_CALIBRATION),
            [222, 221, 139, 152]
        );
        // A flat table of 1.0 (Q11 2048 in both halves): the corner pixel takes the exposure
        // E = 0.59 instead of the quadratic corner field 1.3311.
        for k in 0..13u64 {
            words.insert(0x309c + 4 * k, 0x0800_0800);
        }
        let flat = card_raw_pixel(&template, &words, None, TEST_CALIBRATION);
        assert_ne!(flat, [222, 221, 139, 152]);
        assert_eq!(flat, [215, 215, 137, 156]);
        // The traced DSCF0801 (27.4 mm) table words from 0xffd0509c..0xffd050d0: the corner
        // node is 1.7109; the 14th word (a duplicate) is ignored.
        const TRACED: [u32; 14] = [
            0x0800_0816,
            0x082c_0842,
            0x0858_0873,
            0x0889_08a0,
            0x089e_08cb,
            0x08e1_0915,
            0x0950_097c,
            0x09b7_0a00,
            0x0a3a_0a70,
            0x0ad9_0b21,
            0x0b88_0c12,
            0x0c7a_0d26,
            0x0db0_0db0,
            0x0db0_0db0,
        ];
        for (k, value) in TRACED.iter().enumerate() {
            words.insert(0x309c + 4 * k as u64, *value);
        }
        let traced = card_raw_pixel(&template, &words, None, TEST_CALIBRATION);
        assert_ne!(traced, [222, 221, 139, 152]);
        assert_eq!(traced, [226, 224, 141, 150], "pin traced table");
        // The radial table is the registers' doing: a run without a calibration applies it too.
        let mut no_table = words.clone();
        for k in 0..13u64 {
            no_table.insert(0x309c + 4 * k, 0);
        }
        assert_ne!(
            card_raw_pixel(&template, &words, None, NEUTRAL),
            card_raw_pixel(&template, &no_table, None, NEUTRAL)
        );
    }

    /// The colour-ratio stage clips only after the shading/exposure gain:
    /// a flat bright frame (raw 12000 = linear 23415, above FULL) reaches white, where a
    /// pre-gain FULL clamp would cap the curve below the top.
    #[test]
    fn card_raw_develop_reaches_white_above_full_before_the_gain() {
        let mut template = vec![0u8; 0x10000];
        for chunk in template[..64 * 12].as_chunks_mut::<2>().0.iter_mut() {
            chunk.copy_from_slice(&12000u16.to_le_bytes());
        }
        let mut words = std::collections::BTreeMap::new();
        for (offset, value) in [
            (0x08, 0x1122_0000u32),
            (0x0c, RAM as u32),
            (0x1c, 64),
            (0x20, 12 << 16 | 24),
            (0x40, (RAM + 0x1000) as u32),
            (0x50, 48),
            (0x4004, 0x000c_0e06),
        ] {
            words.insert(offset, value);
        }
        set_gain_row_words(&mut words, &FILM1_GAIN_ROW);
        let bright = card_raw_pixel(&template, &words, None, TEST_CALIBRATION);
        assert_eq!(
            bright[0], 255,
            "luma reaches white after the post-gain clip"
        );
    }

    /// A card-RAW develop demosaics with the bilinear same-colour average: a
    /// vertical RAW step develops to intermediate levels at the step, matching the manual
    /// bilinear develop, while the same profile without bilinear jumps.
    #[test]
    fn card_raw_develop_demosaics_a_step_with_bilinear() {
        let (width, lines, pitch) = (32usize, 12usize, 64usize);
        let step = |left: u16, right: u16| {
            let mut template = vec![0u8; 0x10000];
            for y in 0..lines {
                for x in 0..width {
                    let value = if x < width / 2 { left } else { right };
                    let i = y * pitch + 2 * x;
                    template[i..i + 2].copy_from_slice(&value.to_le_bytes());
                }
            }
            template
        };
        let mut words = std::collections::BTreeMap::new();
        for (offset, value) in [
            (0x08, 0x1122_0000u32),
            (0x0c, RAM as u32),
            (0x1c, pitch as u32),
            (0x20, (lines as u32) << 16 | width as u32),
            (0x40, (RAM + 0x1000) as u32),
            (0x50, 2 * width as u32),
            (0x4004, 0x000c_0e06),
        ] {
            words.insert(offset, value);
        }
        set_gain_row_words(&mut words, &FILM1_GAIN_ROW);
        let line_bytes = 4 * width / 2;

        let flat_left = card_raw_line(
            &step(4096, 4096),
            &words,
            None,
            TEST_CALIBRATION,
            line_bytes,
        );
        let flat_right = card_raw_line(
            &step(8192, 8192),
            &words,
            None,
            TEST_CALIBRATION,
            line_bytes,
        );
        let mixed = card_raw_line(
            &step(4096, 8192),
            &words,
            None,
            TEST_CALIBRATION,
            line_bytes,
        );
        assert!(flat_left[0] < flat_right[0]);
        // Pixels whose bilinear and radius-4 chroma-ratio windows stay inside one side
        // (0..11 and 21..31) develop to that side's flat colour; the pairs around the step
        // (pixels 14..17) mix both sides, so they differ from both flat lines.
        assert_eq!(mixed[..24], flat_left[..24], "left of the step");
        assert_eq!(mixed[44..], flat_right[44..], "right of the step");
        assert_ne!(mixed[28..36], flat_left[28..36], "step pair mixes");
        assert_ne!(mixed[28..36], flat_right[28..36], "step pair mixes");

        // The same run without the bilinear option (the nearest-site law on the same
        // gain row, E, table and lens-shading field) differs at the step: the interpolation is
        // the profile's doing.
        let word = |o: u64| words.get(&o).copied().unwrap_or(0);
        let template = step(4096, 8192);
        let raw =
            xtrans::Raw::new(&template, pitch, width, lines, (0, 0), xtrans::Cfa::XTrans).unwrap();
        let linear = crate::imaging::colour::linear_levels_unclipped(&xtrans::Response::xt5(1.0));
        let path = crate::imaging::colour::ColourPath::from_words(word)
            .with_gain_row(word)
            .with_shading(crate::imaging::colour::Shading::quadratic(
                TEST_CALIBRATION.shading.unwrap(),
                width,
                lines,
                TEST_CALIBRATION.exposure(),
            ));
        let nearest = crate::imaging::colour::develop_422_line_unclipped(
            &raw,
            &path,
            &linear,
            0,
            width,
            |x| x,
        );
        let bilinear = crate::imaging::colour::develop_422_line_unclipped(
            &raw,
            &path.with_bilinear().with_chroma_ratio(),
            &linear,
            0,
            width,
            |x| x,
        );
        assert_eq!(mixed, bilinear);
        assert_ne!(mixed, nearest);

        // The neutral calibration (level gain 1.0, no fitted field) develops the same words
        // differently: the calibration is what the catalog record adds.
        assert_ne!(
            card_raw_line(&template, &words, None, NEUTRAL, line_bytes),
            mixed
        );
    }

    /// A card-RAW develop applies the group-4 9 x 9 luma low-pass
    /// (`0xffd07100` bit 8, `0xffd07214..0xffd07232`): enabled, it filters the developed
    /// luma; the colour films' header (bit 8 clear) and the default profile leave it out.
    #[test]
    fn card_raw_develop_applies_the_luma_filter() {
        // A 24 x 12 RAW with a bright 4-pixel stripe: the bilinear develop turns it into a
        // curved peak, which the 9 x 9 kernel moves.
        let (width, lines, pitch) = (24usize, 12usize, 64usize);
        let mut template = vec![0u8; 0x10000];
        for y in 0..lines {
            for x in 0..width {
                let value: u16 = if (10..14).contains(&x) { 16000 } else { 4096 };
                let i = y * pitch + 2 * x;
                template[i..i + 2].copy_from_slice(&value.to_le_bytes());
            }
        }
        let mut words = std::collections::BTreeMap::new();
        for (offset, value) in [
            (0x08, 0x1122_0000u32),
            (0x0c, RAM as u32),
            (0x1c, pitch as u32),
            (0x20, (lines as u32) << 16 | width as u32),
            (0x40, (RAM + 0x1000) as u32),
            (0x50, 2 * width as u32),
            (0x4004, 0x000c_0e06),
        ] {
            words.insert(offset, value);
        }
        set_gain_row_words(&mut words, &FILM1_GAIN_ROW);
        let line_bytes = 4 * width / 2;
        let plain = card_raw_line(&template, &words, None, TEST_CALIBRATION, line_bytes);

        // The ACROS group-4 words: header bit 8 set, the profile-5 kernel. (The header word
        // also sets the chroma-matrix switch, so the identity chroma matrix keeps the chroma
        // of the plain develop.)
        words.insert(0x5100, 0x3011_5115);
        words.insert(0x5234, 0x0400);
        words.insert(0x5238, 0x0400);
        for (i, value) in [
            0x0094_0298u32,
            0x0799_0021,
            0x0010_07e9,
            0x000c_0037,
            0x0005_07f7,
            0x07fc_07ed,
            0x07fe_0003,
            0x0000_0001,
        ]
        .into_iter()
        .enumerate()
        {
            words.insert(0x5214 + 4 * i as u64, value);
        }
        let filtered = card_raw_line(&template, &words, None, TEST_CALIBRATION, line_bytes);
        // Pixels 0..2 and 21..23 keep a 9 x 9 window on the flat background: the filter
        // returns that luma; pixels 3..20 see the stripe and change.
        assert_eq!(filtered[..6], plain[..6], "far left");
        assert_eq!(filtered[42..], plain[42..], "far right");
        assert_ne!(filtered[6..42], plain[6..42], "over the stripe");

        // Bit 8 clear (the colour films' header 0x30111415): the stage is inert.
        let mut off = words.clone();
        off.insert(0x5100, 0x3011_1415);
        assert_eq!(
            card_raw_line(&template, &off, None, TEST_CALIBRATION, line_bytes),
            plain
        );
        // Bit 8 decides without a calibration too: the same words filter there as well.
        assert_ne!(
            card_raw_line(&template, &words, None, NEUTRAL, line_bytes),
            card_raw_line(&template, &off, None, NEUTRAL, line_bytes)
        );
    }

    /// A card-RAW develop applies the processing group 13 wrapper (`0xffd0b500..0xffd0b5f4`)
    /// from the run's words; enable A clear leaves the develop unchanged.
    #[test]
    fn card_raw_develop_applies_the_group13_wrapper() {
        let mut template = vec![0u8; 0x10000];
        for chunk in template[..64 * 12].as_chunks_mut::<2>().0.iter_mut() {
            chunk.copy_from_slice(&4096u16.to_le_bytes());
        }
        let mut words = std::collections::BTreeMap::new();
        for (offset, value) in [
            (0x08, 0x1122_0000u32),
            (0x0c, RAM as u32),
            (0x1c, 64),
            (0x20, 12 << 16 | 24),
            (0x40, (RAM + 0x1000) as u32),
            (0x50, 48),
            (0x4004, 0x000c_0e06),
        ] {
            words.insert(offset, value);
        }
        set_gain_row_words(&mut words, &FILM1_GAIN_ROW);
        let plain = card_raw_pixel(&template, &words, None, TEST_CALIBRATION);

        // The wrapper vector: enable A and B, M1/M2 BT.601, M3 half scale on the diagonal,
        // both curve point lists zero (identity fallback).
        words.insert(0x9500, 1);
        words.insert(0x95f4, 1);
        set_matrix_words(
            &mut words,
            0x9504,
            [[1024, 0, 1436], [1024, -352, -731], [1024, 1815, 0]],
        );
        set_matrix_words(
            &mut words,
            0x951c,
            [[306, 601, 117], [-173, -339, 512], [512, -429, -83]],
        );
        set_matrix_words(
            &mut words,
            0x9588,
            [[0x200, 0, 0], [0, 0x200, 0], [0, 0, 0x200]],
        );
        let wrapped = card_raw_pixel(&template, &words, None, TEST_CALIBRATION);
        assert!(
            wrapped[0] < plain[0] && wrapped[1] < plain[1],
            "half-scale M3 darkens the patch: {plain:?} -> {wrapped:?}"
        );

        // Enable A clear: the same words develop as the plain run.
        words.insert(0x9500, 0);
        assert_eq!(
            card_raw_pixel(&template, &words, None, TEST_CALIBRATION),
            plain
        );

        // Enable A decides without a calibration too.
        words.insert(0x9500, 1);
        let mut off = words.clone();
        off.insert(0x9500, 0);
        assert_ne!(
            card_raw_pixel(&template, &words, None, NEUTRAL),
            card_raw_pixel(&template, &off, None, NEUTRAL)
        );
    }

    /// A card-RAW develop's extra-colour stage (group 4 bit 14): with the
    /// film-9 bank-0 words and bit 14 of `0xffd07100` set the developed plane changes; the same
    /// words with bit 14 clear, and the default profile with the bit set, develop bit-identical
    /// lines. The stage moves chroma only, never the luma byte.
    #[test]
    fn card_raw_develop_applies_extra_colour() {
        let (width, lines, pitch) = (32usize, 12usize, 64usize);
        // A chroma-rich frame: the CFA sites of one pair see strongly different levels.
        let mut template = vec![0u8; 0x10000];
        for y in 0..lines {
            for x in 0..width {
                let value = 1200u16 + 700 * (x as u16 % 5) + 500 * (y as u16 % 3);
                let i = y * pitch + 2 * x;
                template[i..i + 2].copy_from_slice(&value.to_le_bytes());
            }
        }
        let mut words = std::collections::BTreeMap::new();
        for (offset, value) in [
            (0x08, 0x1122_0000u32),
            (0x0c, RAM as u32),
            (0x1c, pitch as u32),
            (0x20, (lines as u32) << 16 | width as u32),
            (0x40, (RAM + 0x1000) as u32),
            (0x50, 2 * width as u32),
            (0x4004, 0x000c_0e06),
            // The identity chroma 2 x 2 the header's bit 4 selects (so the header swap below
            // leaves the chroma stage off in both runs).
            (0x5234, 0x0000_0400),
            (0x5238, 0x0000_0400),
        ] {
            words.insert(offset, value);
        }
        set_gain_row_words(&mut words, &FILM1_GAIN_ROW);
        let line_bytes = 4 * width / 2;
        // No extra colour: the header has no bit 14 and bank 0 is empty.
        let plain = card_raw_line(&template, &words, None, TEST_CALIBRATION, line_bytes);

        // The traced film-9 bank 0 (header 0x30115415, bit 14 set) and its off twin.
        let bank: [(u64, u32); 14] = [
            (0x5300, 0x079b_01f6),
            (0x5304, 0x01f6_0065),
            (0x5308, 0x00b5_0112),
            (0x530c, 0x0000_01a0),
            (0x5310, 0x0e25_0000),
            (0x5314, 0x0000_0ef5),
            (0x5318, 0x0100_0100),
            (0x531c, 0x000e_00df),
            (0x5320, 0x00c8_2800),
            (0x5324, 0),
            (0x5328, 0),
            (0x532c, 0x0100_0100),
            (0x5330, 0x0000_0100),
            (0x5334, 0x0064_001e),
        ];
        let mut on = words.clone();
        on.insert(0x5100u64, 0x3011_5415);
        for (offset, value) in bank {
            on.insert(offset, value);
        }
        let mut off = on.clone();
        off.insert(0x5100u64, 0x3011_1415);
        let with = card_raw_line(&template, &on, None, TEST_CALIBRATION, line_bytes);
        let without = card_raw_line(&template, &off, None, TEST_CALIBRATION, line_bytes);
        // Bit 14 clear: bit-identical to the run without any extra-colour words, and to the
        // plain run (the bank words are inert on their own).
        assert_eq!(without, plain);
        // Bit 14 set: the plane changes (chroma only).
        assert_ne!(with, plain);
        let mut moved_chroma = 0;
        for (i, pair) in plain.chunks(4).enumerate() {
            let other = &with[4 * i..4 * i + 4];
            assert_eq!(pair[0], other[0], "pixel {} luma", 2 * i);
            assert_eq!(pair[1], other[1], "pixel {} luma", 2 * i + 1);
            if pair[2] != other[2] || pair[3] != other[3] {
                moved_chroma += 1;
            }
        }
        assert!(moved_chroma > 0, "no pair moved its chroma");
        eprintln!(
            "extra colour moved {moved_chroma} of {} pairs",
            plain.len() / 4
        );

        // Bit 14 is the register's decision: without a calibration the extra-colour words move
        // the chroma as well, and the same words with bit 14 clear do not.
        let neutral_on = card_raw_line(&template, &on, None, NEUTRAL, line_bytes);
        let neutral_off = card_raw_line(&template, &off, None, NEUTRAL, line_bytes);
        let neutral_plain = card_raw_line(&template, &words, None, NEUTRAL, line_bytes);
        assert_eq!(neutral_plain, neutral_off);
        assert_ne!(neutral_on, neutral_off);
    }

    /// The traced film-1/4 selective-colour block (`0xffd08100..0xffd081a4`, 42 words, offsets
    /// from `0xffd02000`): X100VI ordinary profile 12 under the node law.
    const SELECTIVE_FILM1_WORDS: [(u64, u32); 42] = [
        (0x6100, 0x0000_0001),
        (0x6104, 0x0000_0001),
        (0x6108, 0x1f50_1e91),
        (0x610c, 0x1f17_0000),
        (0x6110, 0x1da8_0258),
        (0x6114, 0x0000_0000),
        (0x6118, 0x02d0_0000),
        (0x611c, 0x0000_1df0),
        (0x6120, 0x00fa_a011),
        (0x6124, 0x00fa_e0a0),
        (0x6128, 0x00fa_e0a0),
        (0x612c, 0x00fa_a011),
        (0x6130, 0x00fa_a011),
        (0x6134, 0x00fa_a011),
        (0x6138, 0x071b_0000),
        (0x613c, 0x0000_0000),
        (0x6140, 0x0400_0000),
        (0x6144, 0x0000_0000),
        (0x6148, 0x0400_0000),
        (0x614c, 0x0000_0000),
        (0x6150, 0x071b_0000),
        (0x6154, 0x0000_0000),
        (0x6158, 0x071b_0000),
        (0x615c, 0x0000_0000),
        (0x6160, 0x071b_0000),
        (0x6164, 0x0000_0000),
        (0x6168, 0x008f_0080),
        (0x616c, 0x0000_0000),
        (0x6170, 0x0380_0100),
        (0x6174, 0x0000_0000),
        (0x6178, 0x0380_0100),
        (0x617c, 0x0000_0000),
        (0x6180, 0x008f_0080),
        (0x6184, 0x0000_0000),
        (0x6188, 0x008f_0080),
        (0x618c, 0x0000_0000),
        (0x6190, 0x008f_0080),
        (0x6194, 0x0000_0000),
        (0x6198, 0x0053_002f),
        (0x619c, 0x00c2_009c),
        (0x61a0, 0x011e_015b),
        (0x61a4, 0x0200_0200),
    ];

    /// A card-RAW develop's selective-colour stage (film-1/4 develop pass): with
    /// the traced film-1 block the developed plane's luma moves and the chroma bytes stay; the
    /// zero block the film-9/11/12 develop passes carry does nothing, an enable-clear block
    /// does nothing, and the default profile is bit-identical with or without the words.
    #[test]
    fn card_raw_develop_applies_selective_colour() {
        let (width, lines, pitch) = (32usize, 12usize, 64usize);
        // A chroma-rich, low-luma frame: the CFA sites of one pair see different levels, and
        // the developed luma sits where the Color Chrome / FX Blue row functions are non-zero
        // (both gates fall to zero above x 160 / 224, so a bright frame would drop nothing).
        let mut template = vec![0u8; 0x10000];
        for y in 0..lines {
            for x in 0..width {
                let value = 1024u16 + 40 + 150 * (x as u16 % 5) + 100 * (y as u16 % 3);
                let i = y * pitch + 2 * x;
                template[i..i + 2].copy_from_slice(&value.to_le_bytes());
            }
        }
        let mut words = std::collections::BTreeMap::new();
        for (offset, value) in [
            (0x08, 0x1122_0000u32),
            (0x0c, RAM as u32),
            (0x1c, pitch as u32),
            (0x20, (lines as u32) << 16 | width as u32),
            (0x40, (RAM + 0x1000) as u32),
            (0x50, 2 * width as u32),
            (0x4004, 0x000c_0e06),
        ] {
            words.insert(offset, value);
        }
        set_gain_row_words(&mut words, &FILM1_GAIN_ROW);
        let line_bytes = 4 * width / 2;
        // No selective-colour words: the plain run.
        let plain = card_raw_line(&template, &words, None, TEST_CALIBRATION, line_bytes);

        let mut on = words.clone();
        for (offset, value) in SELECTIVE_FILM1_WORDS {
            on.insert(offset, value);
        }
        let select = card_raw_line(&template, &on, None, TEST_CALIBRATION, line_bytes);
        assert_ne!(select, plain, "the selective-colour law moved nothing");

        // Luma only: every pair keeps its chroma bytes, and no luma rises.
        let mut moved = 0;
        for (i, pair) in plain.chunks(4).enumerate() {
            let other = &select[4 * i..4 * i + 4];
            assert_eq!(pair[2], other[2], "pair {} Cb", i);
            assert_eq!(pair[3], other[3], "pair {} Cr", i);
            assert!(
                other[0] <= pair[0] && other[1] <= pair[1],
                "pair {} luma rises",
                i
            );
            if other[0] != pair[0] || other[1] != pair[1] {
                moved += 1;
            }
        }
        assert!(moved > 0, "no pair moved its luma");
        eprintln!(
            "selective colour moved the luma of {moved} of {} pairs",
            plain.len() / 4
        );

        // The film-9/11/12 develop state (the block all zero) changes nothing, and neither does
        // the same block with the enable cleared.
        let mut zero = words.clone();
        for (offset, _) in SELECTIVE_FILM1_WORDS {
            zero.insert(offset, 0);
        }
        assert_eq!(
            card_raw_line(&template, &zero, None, TEST_CALIBRATION, line_bytes),
            plain
        );
        let mut off = on.clone();
        off.insert(0x6100u64, 0);
        assert_eq!(
            card_raw_line(&template, &off, None, TEST_CALIBRATION, line_bytes),
            plain
        );

        // Enable bit 0 decides without a calibration too.
        let neutral_on = card_raw_line(&template, &on, None, NEUTRAL, line_bytes);
        let neutral_plain = card_raw_line(&template, &words, None, NEUTRAL, line_bytes);
        assert_ne!(neutral_on, neutral_plain);
    }
}
