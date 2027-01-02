//! Linear DNG output, written strip by strip.
//!
//! The image is three-sample LinearRaw, 16 bits per sample, uncompressed,
//! one TIFF strip per merge strip. Strip sizes are known in advance, so the
//! header with every strip offset is written first and strips are appended
//! as the merge produces them.
//!
//! [`DngOptions`] adds what other merges need: lossless JPEG tiles, the shot's
//! EXIF, opcodes for the reader, and a file that has its name only once it is
//! complete.

use crate::dng_reader::DngReader;
use crate::exif::{self, Tag, Value};
use crate::ljpeg;
use crate::merge::StripSink;
use crate::tiff::find;
use crate::unfinished::Unfinished;
use rayon::prelude::*;
use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

pub struct DngInfo {
    pub make: String,
    pub model: String,
    /// White-balance multipliers `[R, G, B]`; the neutral is their inverse.
    pub wb: [f32; 3],
    /// XYZ (D65) to camera RGB; see [`crate::color`].
    pub color_matrix: [f64; 9],
}

/// XYZ (D65) to linear sRGB, used when no calibrated camera matrix is known:
/// camera RGB is then treated as having sRGB primaries.
pub const XYZ_TO_SRGB: [f64; 9] = [
    3.2406, -1.5372, -0.4986, -0.9689, 1.8758, 0.0415, 0.0557, -0.2040, 1.0570,
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Packing {
    /// Uncompressed strips.
    #[default]
    None,
    /// Lossless JPEG in tiles as high as a merge strip, which must then be a
    /// multiple of 16 rows. Every tile is decoded and compared before it is
    /// written.
    Lossless,
}

/// What a DNG can hold beyond [`DngInfo`]. The default adds nothing.
#[derive(Clone, Debug, Default)]
pub struct DngOptions {
    pub packing: Packing,
    /// Write under another name, which has this mark in it, until the file is
    /// complete ([`Unfinished`]), so that a write that was cut short can't be
    /// taken for a picture. An error, and nothing is written, if there is a
    /// file with this name already.
    pub complete_first: Option<String>,
    /// The program's name; `None`: this crate's.
    pub software: Option<String>,
    /// How to turn the picture, as TIFF counts; `None`: not at all.
    pub orientation: Option<u16>,
    pub description: Option<String>,
    /// Time of the shot, as EXIF writes it.
    pub date: Option<String>,
    /// Stops by which a reader is to brighten the picture.
    pub baseline_exposure: Option<f64>,
    /// OpcodeList3: what a reader does with the picture after reading it.
    pub opcodes: Option<Vec<u8>>,
    /// More tags of the first directory.
    pub tags: Vec<Tag>,
    /// The EXIF directory; none if empty.
    pub exif: Vec<Tag>,
    /// The GPS directory; none if empty.
    pub gps: Vec<Tag>,
}

impl DngOptions {
    /// Puts the options into the first directory, in place of what is there.
    fn apply(&self, entries: &mut Vec<Tag>) {
        let text = |t: &Option<String>| t.clone().map(Value::Ascii);
        let stops = |v: f64| Value::SRational(vec![((v * 100.0).round() as i32, 100)]);
        let mut set: Vec<(u16, Option<Value>)> = vec![
            (270, text(&self.description)),
            (274, self.orientation.map(|v| Value::Short(vec![v]))),
            (305, text(&self.software)),
            (306, text(&self.date)),
            (50730, self.baseline_exposure.map(stops)),
            (51022, self.opcodes.clone().map(Value::Undefined)),
        ];
        set.extend(self.tags.iter().map(|(t, v)| (*t, Some(v.clone()))));
        for (tag, value) in set {
            if let Some(value) = value {
                entries.retain(|e| e.0 != tag);
                entries.push((tag, value));
            }
        }
    }
}

/// Tile width: the multiple of 16 around 512 that leaves the least empty space
/// at the right edge, but never wider than a picture of at least 16 columns.
/// LibRaw ends a row of a tile at the picture's width and takes what is left
/// of it for the next row, which shears pictures narrower than their tiles.
pub fn tile_width(width: usize) -> usize {
    let most = (width / 16).clamp(1, 40);
    let empty = |t: usize| width.next_multiple_of(t) - width;
    (most.div_ceil(2)..=most)
        .map(|k| 16 * k)
        .min_by_key(|&t| (empty(t), t.abs_diff(512)))
        .unwrap_or(16)
}

/// Packs `rows` rows of `width` RGB pixels into lossless JPEG tiles of
/// `tile` (width and height), left to right.
pub fn pack_tiles(
    px: &[u16],
    width: usize,
    rows: usize,
    [across, tile_rows]: [usize; 2],
) -> io::Result<Vec<Vec<u8>>> {
    (0..width.div_ceil(across))
        .into_par_iter()
        .map(|t| {
            // Beyond the picture its last column and row go on: that costs
            // next to nothing.
            let (from, n) = (t * across, across.min(width - t * across));
            let mut tile = Vec::with_capacity(across * tile_rows * 3);
            for y in 0..tile_rows {
                let row = &px[(y.min(rows - 1) * width + from) * 3..][..n * 3];
                tile.extend_from_slice(row);
                for _ in n..across {
                    tile.extend_from_slice(&row[n * 3 - 3..]);
                }
            }
            let packed = ljpeg::encode(&tile, across, tile_rows);
            match ljpeg::decode(&packed) {
                Ok((w, h, back)) if (w, h) == (across, tile_rows) && back == tile => Ok(packed),
                _ => Err(io::Error::other(
                    "a compressed tile does not give back its picture",
                )),
            }
        })
        .collect()
}

/// The TIFF header with all directories; the picture starts right after it.
fn header(entries: &[Tag], exif: &[Tag], gps: &[Tag]) -> Vec<u8> {
    let mut head = exif::block(entries, exif, gps);
    head.resize(head.len().next_multiple_of(16), 0);
    head
}

fn invalid(m: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, m)
}

pub struct DngWriter {
    out: BufWriter<File>,
    width: usize,
    height: usize,
    strip_rows: usize,
    next_row: usize,
    scratch: Vec<u8>,
    options: DngOptions,
    entries: Vec<Tag>,
    /// Bytes written so far, and where each compressed tile went.
    end: u64,
    tiles: Vec<(u32, u32)>,
    /// Rows that [`add`](Self::add) got and that don't fill a strip yet.
    wait: Vec<u16>,
    /// Behind `out`: the file is closed before it is removed.
    unfinished: Option<Unfinished>,
}

impl DngWriter {
    pub fn create(
        path: impl AsRef<Path>,
        width: usize,
        height: usize,
        strip_rows: usize,
        info: &DngInfo,
    ) -> io::Result<Self> {
        Self::create_with(
            path,
            width,
            height,
            strip_rows,
            info,
            &DngOptions::default(),
        )
    }

    pub fn create_with(
        path: impl AsRef<Path>,
        width: usize,
        height: usize,
        strip_rows: usize,
        info: &DngInfo,
        options: &DngOptions,
    ) -> io::Result<Self> {
        let neutral: Vec<(u32, u32)> = info
            .wb
            .iter()
            .map(|&g| (((1.0 / g as f64) * 1_000_000.0).round() as u32, 1_000_000))
            .collect();
        // The samples are the sensor's own linear RGB: black subtracted, no
        // white balance, no color conversion, 1.0 (65535) at the clip level
        // of the shortest exposure used. The color tags describe that space:
        // - UniqueCameraModel (50708): names the body, because the samples are
        //   that body's native RGB and its camera profiles apply.
        // - BlackLevel (50714) 0 and WhiteLevel (50717) 65535 per sample: the
        //   merge already removed the sensor's black and scaled to clipping.
        // - ColorMatrix1 (50721): XYZ to camera RGB without white balance,
        //   the direction DNG defines and LibRaw's table uses.
        // - AnalogBalance (50727) 1: no gain was applied to the samples. The
        //   as-shot white balance must not go here, or readers count it twice.
        // - AsShotNeutral (50728): camera RGB of a neutral object, so the
        //   inverse of the multipliers (green 1); valid only because the
        //   samples are not white-balanced.
        // - BaselineExposure (50730) 0 EV: a single frame's samples keep its
        //   exposure, so readers must not brighten or darken the merge.
        // - CalibrationIlluminant1 (50778) 21, D65: the light the matrix is
        //   for. One matrix, so there is no second illuminant.
        let entries: Vec<(u16, Value)> = vec![
            (254, Value::Long(vec![0])),
            (256, Value::Long(vec![width as u32])),
            (257, Value::Long(vec![height as u32])),
            (258, Value::Short(vec![16, 16, 16])),
            (262, Value::Short(vec![34892])),
            (271, Value::Ascii(info.make.clone())),
            (272, Value::Ascii(info.model.clone())),
            (274, Value::Short(vec![1])),
            (277, Value::Short(vec![3])),
            (284, Value::Short(vec![1])),
            (305, Value::Ascii("fujimod-multishot".into())),
            (50706, Value::Byte(vec![1, 4, 0, 0])),
            (50707, Value::Byte(vec![1, 1, 0, 0])),
            (50708, Value::Ascii(format!("{} {}", info.make, info.model))),
            (50714, Value::Long(vec![0, 0, 0])),
            (50717, Value::Long(vec![65535, 65535, 65535])),
            (
                50721,
                Value::SRational(
                    info.color_matrix
                        .iter()
                        .map(|&v| ((v * 10000.0).round() as i32, 10000))
                        .collect(),
                ),
            ),
            (50727, Value::Rational(vec![(1, 1); 3])),
            (50728, Value::Rational(neutral)),
            (50730, Value::SRational(vec![(0, 1)])),
            (50778, Value::Short(vec![21])),
        ];
        Self::start(path.as_ref(), [width, height], strip_rows, entries, options)
    }

    /// A DNG with the size and all tags of another; what `options` has takes
    /// their place.
    pub fn create_like(
        path: impl AsRef<Path>,
        like: &DngReader,
        strip_rows: usize,
        options: &DngOptions,
    ) -> io::Result<Self> {
        let damaged = |e: String| io::Error::new(io::ErrorKind::InvalidData, e);
        let (t, first) = like.tags().map_err(damaged)?;
        let directory = |tag: u16| -> Result<Vec<Tag>, String> {
            match find(&first, tag) {
                Some(e) => exif::copied(&t, &t.ifd(t.uint(e)? as usize)?),
                None => Ok(vec![]),
            }
        };
        let mut options = options.clone();
        if options.exif.is_empty() {
            options.exif = directory(exif::EXIF_AT).map_err(damaged)?;
        }
        if options.gps.is_empty() {
            options.gps = directory(exif::GPS_AT).map_err(damaged)?;
        }
        let entries = exif::copied(&t, &first).map_err(damaged)?;
        let size = [like.width(), like.height()];
        Self::start(path.as_ref(), size, strip_rows, entries, &options)
    }

    /// `entries`: the first directory. What it says about strips and tiles is
    /// replaced.
    fn start(
        path: &Path,
        [width, height]: [usize; 2],
        strip_rows: usize,
        mut entries: Vec<Tag>,
        options: &DngOptions,
    ) -> io::Result<Self> {
        let lossless = options.packing == Packing::Lossless;
        if lossless && !strip_rows.is_multiple_of(16) {
            return Err(invalid("tiles must be a multiple of 16 rows high"));
        }
        let strips = height.div_ceil(strip_rows);
        let strip_bytes = |k: usize| (strip_rows.min(height - k * strip_rows) * width * 6) as u32;
        entries.retain(|e| !matches!(e.0, 259 | 273 | 278 | 279 | 322..=325));
        options.apply(&mut entries);
        if lossless {
            entries.extend([
                (259, Value::Short(vec![7])),
                (322, Value::Long(vec![tile_width(width) as u32])),
                (323, Value::Long(vec![strip_rows as u32])),
            ]);
            // Only the number of tiles is known yet; `finish` writes the
            // header again.
            let tiles = vec![(0, 0); width.div_ceil(tile_width(width)) * strips];
            set_tiles(&mut entries, &tiles);
        } else {
            entries.extend([
                (259, Value::Short(vec![1])),
                (273, Value::Long(vec![0; strips])),
                (278, Value::Long(vec![strip_rows as u32])),
                (279, Value::Long((0..strips).map(strip_bytes).collect())),
            ]);
        }
        let mut head = header(&entries, &options.exif, &options.gps);
        let data_at = head.len() as u32;
        let total = data_at as u64 + width as u64 * height as u64 * 6;
        if total > u32::MAX as u64 {
            return Err(invalid("image too large for a classic TIFF DNG"));
        }
        if !lossless {
            let offsets = (0..strips).scan(data_at, |at, k| {
                let o = *at;
                *at += strip_bytes(k);
                Some(o)
            });
            let offsets = Value::Long(offsets.collect());
            for e in entries.iter_mut().filter(|e| e.0 == 273) {
                e.1 = offsets.clone();
            }
            head = header(&entries, &options.exif, &options.gps);
        }
        let mark = options.complete_first.as_ref();
        let unfinished = mark.map(|m| Unfinished::new(path, m)).transpose()?;
        let file = File::create(unfinished.as_ref().map_or(path, |u| u.part()))?;
        let mut writer = Self {
            out: BufWriter::with_capacity(1 << 20, file),
            width,
            height,
            strip_rows,
            next_row: 0,
            scratch: Vec::new(),
            options: options.clone(),
            entries,
            end: head.len() as u64,
            tiles: vec![],
            wait: vec![],
            unfinished,
        };
        writer.out.write_all(&head)?;
        Ok(writer)
    }

    /// The next rows as 16-bit samples, three per pixel.
    pub fn write_rows(&mut self, y0: usize, rows: usize, px: &[u16]) -> io::Result<()> {
        self.check(y0, rows, px.len())?;
        if self.options.packing == Packing::Lossless {
            for tile in pack_tiles(
                px,
                self.width,
                rows,
                [tile_width(self.width), self.strip_rows],
            )? {
                let at = u32::try_from(self.end)
                    .map_err(|_| invalid("image too large for a classic TIFF DNG"))?;
                self.tiles.push((at, tile.len() as u32));
                self.out.write_all(&tile)?;
                self.end += tile.len() as u64;
                if tile.len() % 2 == 1 {
                    self.out.write_all(&[0])?;
                    self.end += 1;
                }
            }
        } else {
            self.scratch.clear();
            self.scratch.extend(px.iter().flat_map(|v| v.to_le_bytes()));
            self.out.write_all(&self.scratch)?;
            self.end += self.scratch.len() as u64;
        }
        self.next_row += rows;
        Ok(())
    }

    /// The next rows, as many as there are; not together with `write_rows`.
    pub fn add(&mut self, px: &[u16]) -> io::Result<()> {
        self.wait.extend_from_slice(px);
        let mut wait = std::mem::take(&mut self.wait);
        let strip = self.strip_rows * self.width * 3;
        let whole = wait.len() / strip * strip;
        for rows in wait[..whole].chunks_exact(strip) {
            self.write_rows(self.next_row, self.strip_rows, rows)?;
        }
        wait.drain(..whole);
        self.wait = wait;
        Ok(())
    }

    fn check(&self, y0: usize, rows: usize, samples: usize) -> io::Result<()> {
        let end = y0 + rows;
        if y0 != self.next_row
            || rows == 0
            || end > self.height
            || (rows != self.strip_rows && end != self.height)
            || samples != rows * self.width * 3
        {
            return Err(invalid(
                "DNG strips must arrive in order at the declared size",
            ));
        }
        Ok(())
    }

    /// Bytes of the file so far.
    pub fn bytes_written(&self) -> u64 {
        self.end
    }

    pub fn finish(mut self) -> io::Result<()> {
        let rest = std::mem::take(&mut self.wait);
        if !rest.is_empty() {
            self.write_rows(self.next_row, rest.len() / (self.width * 3), &rest)?;
        }
        if self.next_row != self.height {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "DNG is missing rows",
            ));
        }
        if self.options.packing == Packing::Lossless {
            set_tiles(&mut self.entries, &self.tiles);
            let head = header(&self.entries, &self.options.exif, &self.options.gps);
            self.out.seek(SeekFrom::Start(0))?;
            self.out.write_all(&head)?;
        }
        self.out.flush()?;
        if let Some(unfinished) = self.unfinished.take() {
            self.out.get_ref().sync_all()?;
            unfinished.done()?;
        }
        Ok(())
    }
}

/// Offsets and sizes of the tiles.
fn set_tiles(entries: &mut Vec<Tag>, tiles: &[(u32, u32)]) {
    entries.retain(|e| !matches!(e.0, 324 | 325));
    entries.push((324, Value::Long(tiles.iter().map(|t| t.0).collect())));
    entries.push((325, Value::Long(tiles.iter().map(|t| t.1).collect())));
}

impl StripSink for DngWriter {
    fn write_strip(&mut self, y0: usize, rows: usize, rgb: &[f32]) -> io::Result<()> {
        let px: Vec<u16> = rgb
            .par_iter()
            .with_min_len(1 << 16)
            .map(|v| (v.clamp(0.0, 1.0) * 65535.0).round() as u16)
            .collect();
        self.write_rows(y0, rows, &px)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::CameraColor;
    use crate::tiff::{Entry, Tiff, find};

    #[test]
    fn header_holds_the_color_calibration() {
        let path =
            std::env::temp_dir().join(format!("multishot-dng-color-{}.dng", std::process::id()));
        let info = DngInfo {
            make: "FUJIFILM".into(),
            model: "X-H2S".into(),
            wb: [2.0, 1.0, 1.6],
            color_matrix: CameraColor::for_model("X-H2S").xyz_to_camera,
        };
        let mut dng = DngWriter::create(&path, 2, 2, 2, &info).unwrap();
        dng.write_strip(0, 2, &[0.5; 12]).unwrap();
        dng.finish().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).ok();

        let t = Tiff::new(&bytes).unwrap();
        let ifd = t.ifd(t.first_ifd().unwrap()).unwrap();
        assert!(ifd.windows(2).all(|w| w[0].tag < w[1].tag));
        let entry = |tag| -> Entry { *find(&ifd, tag).unwrap() };
        // Every rational here is longer than 4 bytes, so it sits at an offset.
        let rationals = |tag, kind| -> Vec<(i32, i32)> {
            let e = entry(tag);
            assert_eq!(e.kind, kind, "tag {tag}");
            let at = t.u32(e.value_at).unwrap() as usize;
            (0..e.count as usize)
                .map(|k| {
                    let v = |o| t.u32(at + 8 * k + o).unwrap() as i32;
                    (v(0), v(4))
                })
                .collect()
        };
        assert_eq!(
            rationals(50721, 10),
            [12836, -5909, -1032, -3087, 11132, 2236, -35, 872, 5330].map(|n| (n, 10000))
        );
        assert_eq!(rationals(50727, 5), [(1, 1); 3]);
        assert_eq!(
            rationals(50728, 5),
            [500_000, 1_000_000, 625_000].map(|n| (n, 1_000_000))
        );
        assert_eq!(rationals(50730, 10), [(0, 1)]);
        assert_eq!(t.uints(&entry(50778)).unwrap(), [21]);
        assert_eq!(t.uints(&entry(50714)).unwrap(), [0; 3]);
        assert_eq!(t.uints(&entry(50717)).unwrap(), [65535; 3]);
    }
}
