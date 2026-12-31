//! A DNG with every option, read back: samples, tiles and tags.

use fujimod_multishot::dng::{DngInfo, DngOptions, DngWriter, Packing};
use fujimod_multishot::dng_reader::DngReader;
use fujimod_multishot::exif::Value;
use fujimod_multishot::ljpeg;
use fujimod_multishot::merge::StripSink;
use fujimod_multishot::tiff::{Tiff, find};
use std::path::{Path, PathBuf};

const W: usize = 1000;
const H: usize = 150;

fn info() -> DngInfo {
    DngInfo {
        make: "FUJIFILM".into(),
        model: "X-T4".into(),
        wb: [1.79, 1., 1.83],
        color_matrix: [1., 0., 0., 0., 1., 0., 0., 0., 1.],
    }
}

fn options(packing: Packing, opcodes: Option<Vec<u8>>) -> DngOptions {
    DngOptions {
        packing,
        complete_first: Some("here.1".into()),
        software: Some("a test".into()),
        orientation: Some(6),
        description: Some("two photos".into()),
        date: Some("2026:01:02 03:04:05".into()),
        baseline_exposure: Some(1.1),
        opcodes,
        tags: vec![(315, Value::Ascii("Somebody".into()))],
        exif: vec![
            (0x829a, Value::Rational(vec![(1, 15)])),
            (0x9000, Value::Undefined(b"0232".to_vec())),
            (0xa434, Value::Ascii("A lens".into())),
        ],
        gps: vec![(1, Value::Ascii("N".into()))],
    }
}

/// A folder of its own per test, removed at the end.
struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("multishot-dng-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn file(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().into_owned()
    }
    fn count(&self) -> usize {
        std::fs::read_dir(&self.0).unwrap().count()
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Noise, a ramp, flat black and white, and black beside white.
fn picture() -> Vec<u16> {
    let mut s = 1u64;
    (0..W * H * 3)
        .map(|i| {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let (x, r) = (i / 3 % W, (s >> 40) as u16);
            match x / 200 {
                0 => r,
                1 => (x * 60 + (r % 50) as usize) as u16,
                2 => 0,
                3 => 65535,
                _ => {
                    if (x + i / 3 / W).is_multiple_of(2) {
                        0
                    } else {
                        65535
                    }
                }
            }
        })
        .collect()
}

fn write(path: &str, px: &[u16], packing: Packing, opcodes: Option<Vec<u8>>) {
    let mut d =
        DngWriter::create_with(path, W, H, 64, &info(), &options(packing, opcodes)).unwrap();
    for (k, rows) in px.chunks(64 * W * 3).enumerate() {
        d.write_rows(64 * k, rows.len() / W / 3, rows).unwrap();
    }
    d.finish().unwrap();
}

/// The samples and the opcode list of a file.
fn read(path: &str) -> (Vec<u16>, Option<Vec<u8>>) {
    let b = std::fs::read(path).unwrap();
    let t = Tiff::new(&b).unwrap();
    let ifd = t.ifd(t.first_ifd().unwrap()).unwrap();
    assert!(ifd.windows(2).all(|e| e[0].tag < e[1].tag), "tags in order");
    let list = |tag| t.uints(find(&ifd, tag).unwrap()).unwrap();
    assert_eq!((list(256)[0] as usize, list(257)[0] as usize), (W, H));
    assert_eq!(list(274), [6]);
    let exif = t
        .ifd(t.uint(find(&ifd, 34665).unwrap()).unwrap() as usize)
        .unwrap();
    assert_eq!(t.ascii(find(&exif, 0xa434).unwrap()).unwrap(), "A lens");
    assert_eq!(t.rational(find(&exif, 0x829a).unwrap()).unwrap(), 1. / 15.);
    assert_eq!(t.ascii(find(&ifd, 305).unwrap()).unwrap(), "a test");
    assert_eq!(t.ascii(find(&ifd, 315).unwrap()).unwrap(), "Somebody");
    let gps = t
        .ifd(t.uint(find(&ifd, 34853).unwrap()).unwrap() as usize)
        .unwrap();
    assert_eq!(t.ascii(find(&gps, 1).unwrap()).unwrap(), "N");
    let brighter = find(&ifd, 50730).unwrap();
    assert_eq!((brighter.kind, t.rational(brighter).unwrap()), (10, 1.1));
    let mut px = vec![0u16; W * H * 3];
    if list(259)[0] == 1 {
        let all: Vec<u8> = list(273)
            .iter()
            .zip(list(279))
            .flat_map(|(&at, n)| b[at as usize..][..n as usize].to_vec())
            .collect();
        px.iter_mut()
            .zip(all.as_chunks::<2>().0)
            .for_each(|(p, b)| *p = u16::from_le_bytes([b[0], b[1]]));
    } else {
        let (tw, th) = (list(322)[0] as usize, list(323)[0] as usize);
        assert!(tw % 16 == 0 && th == 64 && list(324).len() == W.div_ceil(tw) * H.div_ceil(th));
        for (k, (&at, n)) in list(324).iter().zip(list(325)).enumerate() {
            assert!(at % 2 == 0);
            let (a, c, tile) = ljpeg::decode(&b[at as usize..][..n as usize]).unwrap();
            assert_eq!((a, c), (tw, th));
            let (x0, y0) = (k % W.div_ceil(tw) * tw, k / W.div_ceil(tw) * th);
            for y in y0..H.min(y0 + th) {
                for x in x0..W.min(x0 + tw) {
                    px[(y * W + x) * 3..][..3]
                        .copy_from_slice(&tile[((y - y0) * tw + x - x0) * 3..][..3]);
                }
            }
        }
    }
    (
        px,
        find(&ifd, 51022)
            .and_then(|e| Value::read(&t, e))
            .map(|v| v.bytes()),
    )
}

#[test]
fn samples_come_back() {
    let (f, px) = (Folder::new("samples"), picture());
    for p in [Packing::None, Packing::Lossless] {
        let name = f.file(&format!("{p:?}.dng"));
        write(&name, &px, p, Some(vec![0; 4]));
        assert!(read(&name) == (px.clone(), Some(vec![0; 4])), "{p:?}");
    }
    assert_eq!(f.count(), 2);
}

/// LibRaw goes to the next row where a tile's row reaches the picture's width,
/// and goes on reading the same row of the tile. So a tile that is wider than
/// the picture comes out sheared: there must be none.
#[test]
fn narrow_pictures_have_no_wider_tiles() {
    let f = Folder::new("narrow");
    for w in [16, 17, 100, 300, 304, 600, 608, 1000, 12480] {
        let (name, h) = (f.file(&format!("{w}.dng")), 70);
        let px: Vec<u16> = (0..w * h * 3).map(|i| (i * 7919 % 65521) as u16).collect();
        let mut d =
            DngWriter::create_with(&name, w, h, 64, &info(), &options(Packing::Lossless, None))
                .unwrap();
        d.write_rows(0, 64, &px[..64 * w * 3]).unwrap();
        d.write_rows(64, 6, &px[64 * w * 3..]).unwrap();
        d.finish().unwrap();
        let b = std::fs::read(&name).unwrap();
        let t = Tiff::new(&b).unwrap();
        let ifd = t.ifd(t.first_ifd().unwrap()).unwrap();
        let list = |tag| t.uints(find(&ifd, tag).unwrap()).unwrap();
        let tw = list(322)[0] as usize;
        assert!(tw.is_multiple_of(16) && tw <= w, "{w}: tiles of {tw}");
        // as LibRaw reads it
        let mut back = vec![0u16; px.len()];
        for (k, (&at, n)) in list(324).iter().zip(list(325)).enumerate() {
            let (_, _, tile) = ljpeg::decode(&b[at as usize..][..n as usize]).unwrap();
            let (x0, y0) = (k % w.div_ceil(tw) * tw, k / w.div_ceil(tw) * 64);
            let (mut x, mut y) = (0, 0);
            for p in tile.as_chunks::<3>().0 {
                if x0 + x < w && y0 + y < h {
                    back[((y0 + y) * w + x0 + x) * 3..][..3].copy_from_slice(p);
                }
                x += 1;
                if x >= tw || x >= w {
                    (x, y) = (0, y + 1);
                }
            }
        }
        assert!(back == px, "{w}: sheared");
    }
}

#[test]
fn merged_values_are_rounded_and_cut_off() {
    let f = Folder::new("float");
    let name = f.file("a.dng");
    let mut d = DngWriter::create_with(&name, W, H, 64, &info(), &options(Packing::Lossless, None))
        .unwrap();
    let rgb: Vec<f32> = (0..W * H * 3)
        .map(|i| i as f32 / (W * H * 3) as f32 * 1.4 - 0.2)
        .collect();
    for (k, rows) in rgb.chunks(64 * W * 3).enumerate() {
        d.write_strip(64 * k, rows.len() / W / 3, rows).unwrap();
    }
    d.finish().unwrap();
    let want: Vec<u16> = rgb
        .iter()
        .map(|v| (v.clamp(0., 1.) * 65535.).round() as u16)
        .collect();
    assert!(read(&name).0 == want);
}

#[test]
fn unfinished_files_have_no_name() {
    let (f, px) = (Folder::new("cut"), picture());
    let name = f.file("a.dng");
    let mut d = DngWriter::create_with(&name, W, H, 64, &info(), &options(Packing::Lossless, None))
        .unwrap();
    d.write_rows(0, 64, &px[..64 * W * 3]).unwrap();
    assert!(!Path::new(&name).exists() && f.count() == 1);
    // rows out of order, too few
    assert!(
        d.write_rows(0, 64, &px[..64 * W * 3]).is_err()
            && d.write_rows(64, 10, &px[..10 * W * 3]).is_err()
    );
    assert!(d.finish().is_err());
    assert_eq!(f.count(), 0);
}

/// The plain writer: the header is followed by the strips, nothing else, and
/// the file has its name from the start.
#[test]
fn a_plain_file_is_as_long_as_its_strips_say() {
    let f = Folder::new("plain");
    let name = f.file("a.dng");
    let mut d = DngWriter::create(&name, 10, 9, 4, &info()).unwrap();
    assert!(Path::new(&name).exists());
    for (y, n) in [(0, 4), (4, 4), (8, 1)] {
        d.write_strip(y, n, &vec![0.5; n * 30]).unwrap();
    }
    d.finish().unwrap();
    let b = std::fs::read(&name).unwrap();
    let t = Tiff::new(&b).unwrap();
    let ifd = t.ifd(8).unwrap();
    let list = |tag| t.uints(find(&ifd, tag).unwrap()).unwrap();
    assert_eq!(list(279), [240, 240, 60]);
    let at = list(273);
    assert_eq!((at[1] - at[0], at[2] - at[1]), (240, 240));
    assert_eq!(b.len(), at[2] as usize + 60);
    assert_eq!(ifd.len(), 23);
    assert_eq!(
        t.ascii(find(&ifd, 305).unwrap()).unwrap(),
        "fujimod-multishot"
    );
}

/// With `complete_first` a file that is there stays, also one that comes while
/// the DNG is being written.
#[test]
fn a_complete_dng_replaces_nothing() {
    let f = Folder::new("new");
    let (path, px) = (f.file("a.dng"), picture());
    let begin = || DngWriter::create_with(&path, W, H, 64, &info(), &options(Packing::None, None));
    let kind = |e: std::io::Error| e.kind();
    let mut dng = begin().unwrap();
    for (k, rows) in px.chunks(64 * W * 3).enumerate() {
        dng.write_rows(64 * k, rows.len() / W / 3, rows).unwrap();
    }
    std::fs::write(&path, "mine").unwrap();
    let exists = Some(std::io::ErrorKind::AlreadyExists);
    assert_eq!(begin().err().map(kind), exists);
    assert_eq!(dng.finish().err().map(kind), exists);
    assert_eq!(std::fs::read(&path).unwrap(), b"mine");
    assert_eq!(f.count(), 1);
}

/// Both kinds of our DNGs are read again, in whatever pieces, and a DNG like
/// another has its tags, also those that only another program could have added.
#[test]
fn a_dng_like_another() {
    let (f, px) = (Folder::new("like"), picture());
    for p in [Packing::None, Packing::Lossless] {
        let [old, new] = ["old", "new"].map(|n| f.file(&format!("{n}-{p:?}.dng")));
        let mut o = options(Packing::None, Some(vec![0; 4]));
        o.packing = p;
        // XMP longer than any entry that `Value::read` takes, a DOUBLE, a
        // name with a blank at the end, and a pointer that would be wrong
        let more = [
            (700, Value::Byte(vec![b'x'; 100_000])),
            (51041, Value::Raw(12, 2, vec![3; 16])),
            (33432, Value::Ascii("Somebody ".into())),
            (330, Value::Raw(13, 1, vec![8, 0, 0, 0])),
        ];
        o.tags.extend(more.clone());
        let mut d = DngWriter::create_with(&old, W, H, 32, &info(), &o).unwrap();
        px.chunks(1000).for_each(|p| d.add(p).unwrap());
        d.finish().unwrap();

        let mut like = DngReader::open(&old).unwrap();
        assert_eq!((like.width(), like.height(), like.packing()), (W, H, p));
        let mut back = vec![0; px.len()];
        for piece in back.chunks_mut(7 * W * 3) {
            like.read(piece).unwrap();
        }
        assert!(back == px, "{p:?}");
        assert!(like.read(&mut [0; 3]).is_err(), "more rows than there are");

        let changed = DngOptions {
            packing: Packing::Lossless,
            description: Some("another".into()),
            ..Default::default()
        };
        let mut d = DngWriter::create_like(&new, &like, 64, &changed).unwrap();
        px.chunks(100 * W * 3).for_each(|p| d.add(p).unwrap());
        d.finish().unwrap();
        // `read` looks at the EXIF, the GPS and more
        assert!(read(&new) == (px.clone(), Some(vec![0; 4])));
        let d = DngReader::open(&new).unwrap();
        let (t, first) = d.tags().unwrap();
        for (tag, value) in &more[..3] {
            let e = find(&first, *tag).unwrap();
            assert_eq!((e.kind, e.count), value.kind_count());
            assert!(t.bytes(e).unwrap() == value.bytes(), "{tag}");
        }
        assert!(find(&first, 330).is_none());
        assert_eq!(t.ascii(find(&first, 270).unwrap()).unwrap(), "another");
    }
}

#[test]
fn dngs_that_cannot_be_read() {
    let (f, px) = (Folder::new("bad"), picture());
    for p in [Packing::None, Packing::Lossless] {
        let name = f.file(&format!("{p:?}.dng"));
        write(&name, &px, p, None);
        let whole = std::fs::read(&name).unwrap();
        std::fs::write(&name, &whole[..whole.len() * 2 / 3]).unwrap();
        let mut d = DngReader::open(&name).unwrap();
        let e = d.read(&mut vec![0; px.len()]).unwrap_err();
        assert_eq!(e.to_string(), "the file is cut off");
    }
    let text = f.file("text.dng");
    std::fs::write(&text, "hello").unwrap();
    let e = DngReader::open(&text).err().unwrap();
    assert_eq!(e.to_string(), "not a merged DNG");
}
