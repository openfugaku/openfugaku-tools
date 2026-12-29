//! Values of TIFF directories, reading and writing them, and the parts of a
//! photo's EXIF that a merged picture can take over.

use crate::tiff::{Entry, Tiff, find};

/// The pointers from the first directory to the EXIF and GPS directories.
pub const EXIF_AT: u16 = 0x8769;
pub const GPS_AT: u16 = 0x8825;

/// One directory entry: tag and values.
pub type Tag = (u16, Value);

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Byte(Vec<u8>),
    Ascii(String),
    Short(Vec<u16>),
    Long(Vec<u32>),
    Rational(Vec<(u32, u32)>),
    Undefined(Vec<u8>),
    SRational(Vec<(i32, i32)>),
    /// Kind, count and bytes of an entry of any kind, as a little-endian file
    /// holds them.
    Raw(u16, u32, Vec<u8>),
}

impl Value {
    pub fn kind_count(&self) -> (u16, u32) {
        match self {
            Value::Byte(v) => (1, v.len() as u32),
            Value::Ascii(s) => (2, s.len() as u32 + 1),
            Value::Short(v) => (3, v.len() as u32),
            Value::Long(v) => (4, v.len() as u32),
            Value::Rational(v) => (5, v.len() as u32),
            Value::Undefined(v) => (7, v.len() as u32),
            Value::SRational(v) => (10, v.len() as u32),
            Value::Raw(kind, count, _) => (*kind, *count),
        }
    }

    /// The values as a little-endian TIFF stream holds them.
    pub fn bytes(&self) -> Vec<u8> {
        match self {
            Value::Byte(v) | Value::Undefined(v) | Value::Raw(_, _, v) => v.clone(),
            Value::Ascii(s) => [s.as_bytes(), &[0]].concat(),
            Value::Short(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
            Value::Long(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
            Value::Rational(v) => v
                .iter()
                .flat_map(|(n, d)| [n.to_le_bytes(), d.to_le_bytes()].concat())
                .collect(),
            Value::SRational(v) => v
                .iter()
                .flat_map(|(n, d)| [n.to_le_bytes(), d.to_le_bytes()].concat())
                .collect(),
        }
    }

    /// The values of an entry; `None` for a kind that is not handled or a
    /// damaged entry.
    pub fn read(t: &Tiff, e: &Entry) -> Option<Self> {
        if e.count == 0 || e.count > 1 << 16 {
            return None;
        }
        let pairs = || {
            let at = t.data_at(e).ok()?;
            (0..e.count as usize)
                .map(|i| Some((t.u32(at + 8 * i).ok()?, t.u32(at + 8 * i + 4).ok()?)))
                .collect::<Option<Vec<_>>>()
        };
        let bytes = || Some(t.uints(e).ok()?.into_iter().map(|v| v as u8).collect());
        Some(match e.kind {
            1 => Value::Byte(bytes()?),
            2 => Value::Ascii(t.ascii(e).ok()?),
            3 => Value::Short(t.uints(e).ok()?.into_iter().map(|v| v as u16).collect()),
            4 => Value::Long(t.uints(e).ok()?),
            5 => Value::Rational(pairs()?),
            7 => Value::Undefined(bytes()?),
            10 => {
                let signed = |(n, d)| (n as i32, d as i32);
                Value::SRational(pairs()?.into_iter().map(signed).collect())
            }
            _ => return None,
        })
    }
}

/// Every entry of a little-endian directory as it is, whatever its kind, for
/// another file. Left out are pointers to further directories, which would
/// point at nothing there.
pub fn copied(t: &Tiff, entries: &[Entry]) -> Result<Vec<Tag>, String> {
    const POINTERS: [u16; 4] = [0x14a, EXIF_AT, GPS_AT, 0xa005];
    if !t.little {
        return Err("not a little-endian TIFF".into());
    }
    entries
        .iter()
        .filter(|e| !POINTERS.contains(&e.tag) && e.kind != 13)
        .map(|e| Ok((e.tag, Value::Raw(e.kind, e.count, t.bytes(e)?.to_vec()))))
        .collect()
}

/// Tags that describe the shot, its time and the lens. Left out: names,
/// serial numbers, the maker's own data, and what is only true of the
/// embedded JPEG.
const SHOT: [u16; 29] = [
    0x829a, 0x829d, // exposure time, f-number
    0x8822, 0x8827, 0x8830, 0x8831, // program, ISO and its kind
    0x9000, 0x9003, 0x9004, 0x9010, 0x9011, 0x9012, 0x9291, 0x9292, // version, times
    0x9201, 0x9202, 0x9203, 0x9204, 0x9205, // speed, aperture, brightness, bias
    0x9207, 0x9208, 0x9209, 0x920a, // metering, light, flash, focal length
    0xa402, 0xa403, 0xa405, // exposure mode, white balance, 35 mm focal length
    0xa432, 0xa433, 0xa434, // lens
];

/// What a photo's EXIF records, sorted by how personal it is, so that a
/// caller decides what goes into a file that may be passed on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Exif {
    /// The shot, its time and the lens.
    pub shot: Vec<Tag>,
    /// Artist and copyright, tags of the first directory.
    pub names: Vec<Tag>,
    /// Serial numbers of the camera and the lens.
    pub serials: Vec<Tag>,
    /// The GPS directory.
    pub gps: Vec<Tag>,
    /// How to turn the picture, 1 to 8 as TIFF counts; `None` if not recorded.
    pub orientation: Option<u16>,
}

impl Exif {
    /// Reads the EXIF block of a JPEG. What is missing or damaged is empty.
    pub fn from_jpeg(jpeg: &[u8]) -> Self {
        Self::read(jpeg).unwrap_or_default()
    }

    fn read(jpeg: &[u8]) -> Option<Self> {
        let start = jpeg.windows(6).position(|w| w == b"Exif\0\0")?;
        let tiff = Tiff::new(&jpeg[start + 6..]).ok()?;
        let first = tiff.ifd(tiff.first_ifd().ok()?).ok()?;
        let one = |tag| find(&first, tag).and_then(|e| tiff.uint(e).ok());
        let exif = tiff.ifd(one(EXIF_AT)? as usize).ok()?;
        let gps = one(GPS_AT).and_then(|at| tiff.ifd(at as usize).ok());
        Some(Self {
            shot: shot(&tiff, &exif),
            names: filled(&tiff, &first, |t| matches!(t, 0x13b | 0x8298)),
            serials: filled(&tiff, &exif, |t| matches!(t, 0xa431 | 0xa435)),
            gps: gps.map_or(vec![], |d| filled(&tiff, &d, |_| true)),
            orientation: one(0x112).map(|v| v as u16).filter(|v| (1..=8).contains(v)),
        })
    }
}

/// The entries with these tags whose text is not blank: cameras fill names
/// that nobody entered with spaces.
fn filled(t: &Tiff, entries: &[Entry], tags: impl Fn(u16) -> bool) -> Vec<Tag> {
    let blank = |v: &Value| matches!(v, Value::Ascii(s) if s.trim_matches(['\0', ' ']).is_empty());
    entries
        .iter()
        .filter(|e| tags(e.tag))
        .filter_map(|e| Some((e.tag, Value::read(t, e).filter(|v| !blank(v))?)))
        .collect()
}

/// The entries of an EXIF directory that describe the shot.
pub fn shot(t: &Tiff, exif: &[Entry]) -> Vec<Tag> {
    let mut v: Vec<Tag> = SHOT
        .iter()
        .filter_map(|&tag| Some((tag, Value::read(t, find(exif, tag)?)?)))
        .collect();
    if !v.is_empty() && !v.iter().any(|e| e.0 == 0x9000) {
        v.push((0x9000, Value::Undefined(b"0232".to_vec())));
    }
    v
}

/// A little-endian TIFF directory at offset `at`, sorted by tag, followed by
/// the values that do not fit into it.
pub fn directory(entries: &[Tag], at: u32) -> Vec<u8> {
    let mut entries: Vec<_> = entries.iter().collect();
    entries.sort_by_key(|e| e.0);
    let extra_at = at + 2 + 12 * entries.len() as u32 + 4;
    let mut head = (entries.len() as u16).to_le_bytes().to_vec();
    let mut extra = Vec::new();
    for (tag, v) in entries {
        let (kind, count) = v.kind_count();
        let mut bytes = v.bytes();
        head.extend_from_slice(&tag.to_le_bytes());
        head.extend_from_slice(&kind.to_le_bytes());
        head.extend_from_slice(&count.to_le_bytes());
        if bytes.len() <= 4 {
            bytes.resize(4, 0);
            head.extend_from_slice(&bytes);
        } else {
            head.extend_from_slice(&(extra_at + extra.len() as u32).to_le_bytes());
            extra.extend_from_slice(&bytes);
            if extra.len() % 2 == 1 {
                extra.push(0);
            }
        }
    }
    head.extend_from_slice(&0u32.to_le_bytes());
    head.extend_from_slice(&extra);
    head
}

/// A TIFF stream of a first directory and, unless they are empty, the EXIF and
/// GPS directories it points to: the EXIF block of a JPEG, or the head of a
/// TIFF file.
pub fn block(first: &[Tag], exif: &[Tag], gps: &[Tag]) -> Vec<u8> {
    let pointers = [(EXIF_AT, exif), (GPS_AT, gps)];
    let mut first: Vec<Tag> = first
        .iter()
        .filter(|e| pointers.iter().all(|p| p.0 != e.0))
        .cloned()
        .collect();
    let used = || pointers.iter().filter(|p| !p.1.is_empty());
    first.extend(used().map(|p| (p.0, Value::Long(vec![0]))));
    let mut at = 8 + directory(&first, 8).len() as u32;
    let mut rest = vec![];
    for (tag, entries) in used() {
        for e in first.iter_mut().filter(|e| e.0 == *tag) {
            e.1 = Value::Long(vec![at]);
        }
        let d = directory(entries, at);
        at += d.len() as u32;
        rest.extend(d);
    }
    [b"II*\0\x08\0\0\0".to_vec(), directory(&first, 8), rest].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_reads_back() {
        let text = |t: &str| Value::Ascii(t.into());
        let first = [
            (0x13b, text("Somebody")),
            (0x8298, text("   ")),
            (0x112, Value::Short(vec![6])),
        ];
        let exif = [
            (0x829a, Value::Rational(vec![(1, 15)])),
            (0x9204, Value::SRational(vec![(-2, 3)])),
            (0xa431, text("1234")),
            (0x927c, Value::Undefined(vec![7; 20])),
        ];
        let gps = [(2, Value::Rational(vec![(0, 1), (0, 1), (0, 1)]))];
        let jpeg = [b"\xff\xd8Exif\0\0".to_vec(), block(&first, &exif, &gps)].concat();
        let e = Exif::from_jpeg(&jpeg);
        let version = (0x9000, Value::Undefined(b"0232".to_vec()));
        assert_eq!(e.shot, [exif[0].clone(), exif[1].clone(), version]);
        assert_eq!(e.names, first[..1]);
        assert_eq!(e.serials, exif[2..3]);
        assert_eq!(e.gps, gps);
        assert_eq!(e.orientation, Some(6));
        assert_eq!(Exif::from_jpeg(&jpeg[..40]), Exif::default());
    }
}
