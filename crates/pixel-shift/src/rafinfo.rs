//! What a RAF says about itself: number, time, settings. Reads only the first
//! part of the file.

use crate::shifts::Look;
use fujimod_multishot::tiff::{Tiff, find};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Must be equal in a set.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Body {
    pub model: String,
    pub serial: String,
    pub lens: String,
    pub lens_serial: String,
    pub focal: f64,
    pub size: [u32; 2],
}

/// Seconds since 1970, as the camera's clock showed them (no time zone).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Time(pub i64);

impl Time {
    pub fn new(y: i64, m: i64, d: i64, h: i64, min: i64, s: i64) -> Option<Self> {
        let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
        let days = [31, 28 + leap as i64, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        if !(1..=9999).contains(&y)
            || !(1..=12).contains(&m)
            || d < 1
            || d > days[m as usize - 1]
            || !(0..24).contains(&h)
            || !(0..60).contains(&min)
            || !(0..62).contains(&s)
        {
            return None;
        }
        // days since 0000-03-01, so that the leap day ends a year
        let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
        Some(Self(
            (365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 1 - 719_468) * 86400
                + h * 3600
                + min * 60
                + s,
        ))
    }

    /// "2026:01:31 21:03:00"
    pub fn read(text: &str) -> Option<Self> {
        let (day, clock) = text.trim().split_once(' ')?;
        let three = |s: &str| -> Option<[i64; 3]> {
            s.split(':')
                .map(|v| v.trim().parse().ok())
                .collect::<Option<Vec<i64>>>()?
                .try_into()
                .ok()
        };
        let ([y, m, d], [h, min, s]) = (three(day)?, three(clock)?);
        Self::new(y, m, d, h, min, s)
    }

    /// Year, month, day, hour, minute, second.
    pub fn parts(&self) -> [i64; 6] {
        let (days, s) = (self.0.div_euclid(86400) + 719_468, self.0.rem_euclid(86400));
        let era = days.div_euclid(146_097);
        let doe = days.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        [
            yoe + era * 400 + (m <= 2) as i64,
            m,
            doy - (153 * mp + 2) / 5 + 1,
            s / 3600,
            s / 60 % 60,
            s % 60,
        ]
    }

    /// 2026-01-31
    pub fn day(&self) -> String {
        let [y, m, d, ..] = self.parts();
        format!("{y:04}-{m:02}-{d:02}")
    }

    /// 31 Jan 2026, 21:03
    pub fn words(&self) -> String {
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let [y, m, d, h, min, _] = self.parts();
        format!("{d} {} {y}, {h:02}:{min:02}", MONTHS[m as usize - 1])
    }
}

/// Where the lens was focused, as the camera writes it into every RAF.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Focus {
    /// Place of the focusing lens in steps of its motor; more = nearer. Exact
    /// to one step (XF50 at 0.4 m: 0.13 mm); a half-closed aperture shifts all
    /// by the same amount.
    pub position: i32,
    /// Distance from the sensor in whole mm, as the camera reckons it. None:
    /// infinity, or the lens doesn't tell it.
    pub mm: Option<u32>,
    pub manual: bool,
}

#[derive(Debug)]
pub struct Photo {
    pub path: PathBuf,
    /// DSCF0002
    pub name: String,
    pub number: u32,
    pub time: Time,
    /// s
    pub exposure: f64,
    pub fnumber: f64,
    pub iso: u32,
    pub body: Body,
    /// None: the file doesn't say, or not in the place that is known.
    pub focus: Option<Focus>,
    /// EXIF orientation
    pub turned: u16,
    /// What `shifts` needs of the picture: 1.6 MB, only there while its run is
    /// looked at.
    pub look: Mutex<Option<Arc<Look>>>,
}

impl Photo {
    pub fn settings(&self) -> [f64; 3] {
        [self.exposure, self.fnumber, self.iso as f64]
    }
    pub fn look(&self) -> Option<Arc<Look>> {
        self.look.lock().unwrap().clone()
    }
}

/// (name for people, number) from the file name, or None: the camera's own name
/// may have something in front of it.
pub fn name_of(path: &Path) -> Option<(String, u32)> {
    let file = path.file_name()?.to_string_lossy().into_owned();
    let stem = file
        .get(..file.len().checked_sub(4)?)
        .filter(|s| file[s.len()..].eq_ignore_ascii_case(".raf"))?;
    let c: Vec<char> = stem.chars().collect();
    let digits = c
        .iter()
        .rev()
        .take(4)
        .take_while(|c| c.is_ascii_digit())
        .count();
    if digits == 0 {
        return None;
    }
    let number = c[c.len() - digits..]
        .iter()
        .collect::<String>()
        .parse()
        .ok()?;
    if digits == 4 && c.len() >= 8 {
        let own = &c[c.len() - 8..];
        if own[..3]
            .iter()
            .all(|c| c.is_ascii_alphabetic() || *c == '_')
            && (own[3].is_ascii_alphanumeric() || own[3] == '_')
        {
            return Some((own.iter().collect::<String>().to_ascii_uppercase(), number));
        }
    }
    Some((stem.to_string(), number))
}

pub const DAMAGED: &str = "damaged, or not completely copied";

/// A Photo, or the reason why not.
pub fn read(path: &Path) -> Result<Photo, String> {
    let (name, number) = name_of(path).ok_or("no number in its name")?;
    let mut f = File::open(path).map_err(|e| format!("can't be read ({e})"))?;
    let mut head = [0u8; 100];
    f.read_exact(&mut head).map_err(|_| DAMAGED)?;
    if &head[..15] != b"FUJIFILMCCD-RAW" {
        return Err("not a RAF".into());
    }
    let be = |at: usize| u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
    let mut jpeg = vec![];
    f.seek(SeekFrom::Start(be(84) as u64))
        .and_then(|_| {
            (&mut f)
                .take(be(88).min(1 << 17) as u64)
                .read_to_end(&mut jpeg)
        })
        .map_err(|_| DAMAGED)?;
    let (own, size) = (be(92), be(96));
    let mut block = vec![];
    let _ = f
        .seek(SeekFrom::Start(own as u64))
        .and_then(|_| f.take(size.min(1 << 17) as u64).read_to_end(&mut block));
    let focus = focus(&block, manual(&jpeg));
    exif(&jpeg)
        .map(|(time, [exposure, fnumber], iso, body, turned)| Photo {
            path: path.into(),
            name,
            number,
            time,
            exposure,
            fnumber,
            iso,
            body,
            focus,
            turned,
            look: Mutex::new(None),
        })
        .ok_or(DAMAGED.into())
}

/// Focus from the RAF's own directory (big-endian): its entry 0xc000 is what
/// was known at the photo (little-endian). The places in it were found by
/// comparing photos taken with the X-T4 at known focus positions; the distance
/// is 2^24 / mm.
fn focus(block: &[u8], manual: bool) -> Option<Focus> {
    const SIZE: usize = 21984;
    const POSITION: usize = 0x6b6;
    const NEARNESS: usize = 0x2e4c;
    let be = |at: usize| {
        block
            .get(at..at + 2)
            .map(|b| u16::from_be_bytes([b[0], b[1]]) as usize)
    };
    let mut at = 4;
    for _ in 0..be(2)? {
        let (tag, n) = (be(at)?, be(at + 2)?);
        if tag == 0xc000 {
            // a file of another kind may keep it elsewhere: then nothing is said
            let d = block.get(at + 4..at + 4 + n).filter(|d| d.len() == SIZE)?;
            let near = u32::from_le_bytes(d[NEARNESS..NEARNESS + 4].try_into().unwrap());
            let mm = ((1 << 24) as f64 / near.max(1) as f64).round() as u32;
            return Some(Focus {
                position: i16::from_le_bytes([d[POSITION], d[POSITION + 1]]) as i32,
                mm: Some(mm).filter(|mm| (20..1_000_000).contains(mm)),
                manual,
            });
        }
        at += 4 + n;
    }
    None
}

/// Focus switch on M? From Fujifilm's own part of the EXIF.
fn manual(jpeg: &[u8]) -> bool {
    let mode = || {
        let t = Tiff::new(jpeg.get(12..)?).ok()?;
        let first = t.ifd(t.first_ifd().ok()?).ok()?;
        let x = t.ifd(t.uint(find(&first, 0x8769)?).ok()? as usize).ok()?;
        let own = t.buf.get(t.data_at(find(&x, 0x927c)?).ok()?..)?;
        if own.get(..8)? != b"FUJIFILM" {
            return None;
        }
        // no header of its own, and always little-endian
        let own = Tiff {
            buf: own,
            little: true,
        };
        own.uint(find(&own.ifd(own.u32(8).ok()? as usize).ok()?, 0x1021)?)
            .ok()
    };
    mode() == Some(1)
}

type Facts = (Time, [f64; 2], u32, Body, u16);

fn exif(jpeg: &[u8]) -> Option<Facts> {
    if jpeg.get(..4)? != b"\xff\xd8\xff\xe1" || jpeg.get(6..12)? != b"Exif\0\0" {
        return None;
    }
    let t = Tiff::new(&jpeg[12..]).ok()?;
    let first = t.ifd(t.first_ifd().ok()?).ok()?;
    let x = t.ifd(t.uint(find(&first, 0x8769)?).ok()? as usize).ok()?;
    let text = |d: &[_], tag| {
        find(d, tag)
            .and_then(|e| t.ascii(e).ok())
            .unwrap_or_default()
            .trim_matches(['\0', ' '])
            .to_string()
    };
    let number = |tag| find(&x, tag).and_then(|e| t.rational(e).ok());
    let one = |d: &[_], tag| find(d, tag).and_then(|e| t.uint(e).ok());
    let body = Body {
        model: text(&first, 0x110),
        serial: text(&x, 0xa431),
        lens: text(&x, 0xa434),
        lens_serial: text(&x, 0xa435),
        focal: number(0x920a).unwrap_or(0.),
        size: [0xa002, 0xa003].map(|tag| one(&x, tag).unwrap_or(0)),
    };
    let turned = one(&first, 0x112).unwrap_or(1) as u16;
    Some((
        Time::read(&text(&x, 0x9003))?,
        [number(0x829a)?, number(0x829d)?],
        one(&x, 0x8827)?,
        body,
        turned,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_numbers() {
        let n = |s: &str| name_of(Path::new(s));
        assert_eq!(n("a/DSCF0002.RAF"), Some(("DSCF0002".into(), 2)));
        assert_eq!(n("_dsf9999.raf"), Some(("_DSF9999".into(), 9999)));
        assert_eq!(n("ñ \u{e9} _DSF0001.RAF"), Some(("_DSF0001".into(), 1)));
        assert_eq!(n("2026-01-31 DSCF0002.RAF"), Some(("DSCF0002".into(), 2)));
        assert_eq!(n("ñöß 12.RAF"), Some(("ñöß 12".into(), 12)));
        assert_eq!(
            (n("night.RAF"), n("DSCF0002.JPG"), n("é")),
            (None, None, None)
        );
    }

    #[test]
    fn where_it_was_focused() {
        let mut d = vec![0u8; 21984];
        d[0x6b6..0x6b8].copy_from_slice(&2309i16.to_le_bytes());
        d[0x2e4c..0x2e50].copy_from_slice(&44739u32.to_le_bytes());
        let block = |d: &[u8]| {
            [
                &[0, 0, 0, 2, 1, 0x13, 0, 2, 7, 7, 0xc0, 0][..],
                &(d.len() as u16).to_be_bytes(),
                d,
            ]
            .concat()
        };
        assert_eq!(
            focus(&block(&d), true),
            Some(Focus {
                position: 2309,
                mm: Some(375),
                manual: true
            })
        );
        assert_eq!(
            (
                focus(&block(&d[..21980]), true),
                focus(&block(&d)[..5000], true),
                focus(&[], true)
            ),
            (None, None, None)
        );
        d[0x2e4c..0x2e50].fill(0);
        assert_eq!(
            focus(&block(&d), false),
            Some(Focus {
                position: 2309,
                mm: None,
                manual: false
            })
        );
    }

    #[test]
    fn times() {
        for (y, m, d) in [
            (1970, 1, 1),
            (2000, 2, 29),
            (2024, 2, 29),
            (2026, 12, 31),
            (2027, 1, 1),
            (2100, 3, 1),
        ] {
            assert_eq!(
                Time::new(y, m, d, 23, 59, 58).unwrap().parts(),
                [y, m, d, 23, 59, 58]
            );
        }
        assert_eq!(Time::new(1970, 1, 2, 0, 0, 1).unwrap().0, 86401);
        let t = Time::read("2026:01:31 21:03:00").unwrap();
        assert_eq!(
            (t.day(), t.words()),
            ("2026-01-31".into(), "31 Jan 2026, 21:03".into())
        );
        assert!(
            Time::read("2026:02:29 21:03:00").is_none()
                && Time::read("    :  :     :  :  ").is_none()
                && Time::read("").is_none()
        );
    }
}
