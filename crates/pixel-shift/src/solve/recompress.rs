//! Writes an existing DNG of ours again: compressed, and with the EXIF and the
//! lens corrections that a RAF of the set knows. The samples stay the same.

use crate::solve::lens::Lens;
use fujimod_multishot::dng::{DngInfo, DngOptions, DngWriter, Packing};
use fujimod_multishot::exif::{Value, shot};
use fujimod_multishot::raf::Raf;
use fujimod_multishot::source::FrameSource;
use fujimod_multishot::tiff::{Tiff, find};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// The name in our DNGs.
pub const SOFTWARE: &str = "fujimod-pixel-shift";
/// Rows per tile of the new file.
const ROWS: usize = 64;

/// What the DNG tells about lens corrections: opcodes if there are any for this
/// part of the frame, and a sentence for the log.
pub fn corrections(raf: &Raf, area: [usize; 4], full: [usize; 2]) -> (Option<Vec<u8>>, String) {
    let lens = Lens::new(raf);
    if lens.is_none() {
        return (None, "the RAF asks for no lens corrections".into());
    }
    match lens.opcodes(area, full) {
        Ok(o) => (
            Some(o),
            format!(
                "lens corrections, as instructions in the DNG: {}",
                lens.describe((full[0] as f64 / 2.).hypot(full[1] as f64 / 2.))
            ),
        ),
        Err(e) => (None, format!("no lens corrections in the DNG: {e}")),
    }
}

/// How much a reader is to brighten the picture so that it looks like the RAF
/// opened in the same program: the camera exposes less than it shows, and says
/// by how much. The 0.62 are from one comparison by eye in Lightroom (README,
/// "Brightness").
pub fn baseline(exposure_bias: Option<f64>) -> Option<f64> {
    exposure_bias
        .filter(|b| (-6. ..=3.).contains(b))
        .map(|b| -b - 0.62)
}

/// `like`: the reference photo of the merge. `lens`: with the lens corrections.
/// An existing `output` is not touched.
pub fn recompress(
    input: &str,
    output: &str,
    like: Option<&str>,
    lens: bool,
    packing: Packing,
    say: &dyn Fn(String),
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if Path::new(output).exists() {
        return Err(format!("{output} exists already; it is not overwritten").into());
    }
    let mut file = File::open(input)?;
    let before = file.metadata()?.len();
    // the directories stand in front of the picture, also after exiftool
    let mut head = vec![];
    (&mut file).take(4 << 20).read_to_end(&mut head)?;
    let t = Tiff::new(&head).map_err(|e| format!("{input}: {e}"))?;
    let ifd = t.ifd(t.first_ifd()?)?;
    let list = |tag: u16| {
        find(&ifd, tag)
            .ok_or(format!("{input}: tag {tag} is missing"))
            .and_then(|e| t.uints(e))
    };
    let one = |tag: u16| list(tag).map(|v| v.first().copied().unwrap_or(0));
    let text = |tag: u16| find(&ifd, tag).and_then(|e| t.ascii(e).ok());
    if !t.little
        || text(305).is_none_or(|t| !t.starts_with(SOFTWARE))
        || one(262)? != 34892
        || list(258)? != [16, 16, 16]
        || one(259)? != 1
    {
        return Err(format!("{input} is not an uncompressed DNG written by this program").into());
    }
    let (w, h, rows) = (one(256)? as usize, one(257)? as usize, one(278)? as usize);
    let (offsets, sizes) = (list(273)?, list(279)?);
    if w == 0
        || h == 0
        || rows == 0
        || offsets.len() != h.div_ceil(rows)
        || sizes.len() != offsets.len()
        || (0..sizes.len()).any(|k| sizes[k] as usize != rows.min(h - k * rows) * w * 6)
    {
        return Err(format!("{input}: its strips don't add up to a picture of {w} x {h}").into());
    }
    let ratios = |tag: u16, n: usize| {
        find(&ifd, tag)
            .ok_or(format!("{input}: tag {tag} is missing"))
            .and_then(|e| t.rationals(e))
            .and_then(|v| {
                if v.len() == n {
                    Ok(v)
                } else {
                    Err(format!("{input}: tag {tag} is damaged"))
                }
            })
    };
    let (neutral, matrix) = (ratios(50728, 3)?, ratios(50721, 9)?);

    let info = DngInfo {
        make: text(271).unwrap_or_default(),
        model: text(272).unwrap_or_default(),
        wb: std::array::from_fn(|k| (1. / neutral[k]) as f32),
        color_matrix: std::array::from_fn(|k| matrix[k]),
    };
    let mut options = DngOptions {
        packing,
        complete_first: true,
        software: Some(SOFTWARE.into()),
        orientation: Some(one(274)? as u16),
        description: text(270),
        date: text(306),
        exif: find(&ifd, 34665)
            .and_then(|e| t.ifd(t.uint(e).ok()? as usize).ok())
            .map(|d| shot(&t, &d))
            .unwrap_or_default(),
        baseline_exposure: find(&ifd, 50730).and_then(|e| t.rational(e).ok()),
        opcodes: find(&ifd, 51022)
            .filter(|_| lens)
            .and_then(|e| Value::read(&t, e))
            .map(|v| v.bytes()),
        ..Default::default()
    };
    if let Some(name) = like {
        let raf = Raf::open(name)?;
        if raf.model != info.model {
            return Err(format!(
                "{name} is from a {}, the DNG from a {}",
                raf.model, info.model
            )
            .into());
        }
        if raf
            .calibration()
            .wb
            .iter()
            .zip(&info.wb)
            .any(|(a, b)| (a / b - 1.).abs() > 1e-4)
        {
            return Err(format!(
                "{name} is not the first photo of {input}: its white balance is another"
            )
            .into());
        }
        options.date = raf.exposure.datetime.clone();
        options.exif = raf.exif.shot.clone();
        options.baseline_exposure = baseline(raf.exposure_bias);
        let stem = Path::new(name)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy();
        options
            .description
            .get_or_insert(format!("pixel shift, first photo {stem}"));
        let whole = w * raf.active.height == h * raf.active.width && w >= raf.active.width;
        if lens && whole {
            let (opcodes, m) = corrections(&raf, [0, 0, w, h], [w, h]);
            options.opcodes = opcodes;
            say(m);
        } else if lens {
            options.opcodes = None;
            say(format!(
                "no lens corrections: {w} x {h} is not the whole frame of {name}"
            ));
        }
    }
    let known = [
        254, 256, 257, 258, 259, 262, 270, 271, 272, 273, 274, 277, 278, 279, 284, 305, 306, 34665,
        50706, 50707, 50708, 50714, 50717, 50721, 50728, 50730, 50778, 51022,
    ];
    let mut lost: Vec<String> = ifd
        .iter()
        .filter(|e| !known.contains(&e.tag))
        .map(|e| match e.tag {
            315 => "Artist".into(),
            33432 => "Copyright".into(),
            t => format!("tag {t}"),
        })
        .collect();
    let exif = find(&ifd, 34665)
        .and_then(|e| t.uint(e).ok())
        .and_then(|at| t.ifd(at as usize).ok())
        .unwrap_or_default();
    if exif.iter().any(|e| [0xa431, 0xa435].contains(&e.tag)) {
        lost.push("serial numbers".into());
    }
    if !lost.is_empty() {
        say(format!("not taken over from {input}: {}", lost.join(", ")));
    }

    let mut dng = DngWriter::create_with(output, w, h, ROWS, &info, &options)?;
    // strips of the old file need not be as high as the new tiles
    let (mut wait, mut done): (Vec<u16>, usize) = (vec![], 0);
    for (at, n) in offsets.iter().zip(&sizes) {
        file.seek(SeekFrom::Start(*at as u64))?;
        let mut b = vec![0u8; *n as usize];
        file.read_exact(&mut b)?;
        wait.extend(
            b.as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_le_bytes([b[0], b[1]])),
        );
        while done < h {
            let n = ROWS.min(h - done);
            if wait.len() < n * w * 3 {
                break;
            }
            dng.write_rows(done, n, &wait[..n * w * 3])?;
            wait.drain(..n * w * 3);
            done += n;
        }
    }
    let after = dng.bytes_written();
    dng.finish()?;
    say(format!(
        "{output}: {w} x {h}, {:.1} MB, was {:.1} MB ({:.1} %)",
        after as f64 / 1e6,
        before as f64 / 1e6,
        100. * after as f64 / before as f64
    ));
    Ok(())
}
