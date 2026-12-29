//! The DNG of a stack, and what goes wrong with the DNGs it is made of.

use crate::common::{Dice, options};
use fujimod_multishot::dng::{DngInfo, DngOptions, DngWriter, Packing};
use fujimod_multishot::tiff::Tiff;
use fujimod_pixel_shift::Res;
use fujimod_pixel_shift::stack::{Picture, open, stack};
use fujimod_pixel_shift::system;
use std::path::{Path, PathBuf};

const W: usize = 300;
const H: usize = 210;

fn write(path: &Path, w: usize, h: usize, seed: u64) {
    let info = DngInfo {
        make: "FUJIFILM".into(),
        model: "X-T4".into(),
        wb: [1.9, 1., 1.6],
        color_matrix: [1., 0., 0., 0., 1., 0., 0., 0., 1.],
    };
    let options = DngOptions {
        packing: Packing::Lossless,
        description: Some(format!("picture {seed}")),
        ..Default::default()
    };
    let mut d = Dice(seed + 1);
    let rough = 400. + 900. * seed as f32;
    let px: Vec<u16> = (0..w * h * 3)
        .map(|i| (9000. + (i / 3 % w) as f32 * 40. + d.roll() * rough) as u16)
        .collect();
    let mut d = DngWriter::create_with(path, w, h, 64, &info, &options).unwrap();
    for (i, r) in px.chunks(64 * w * 3).enumerate() {
        d.write_rows(i * 64, r.len() / (w * 3), r).unwrap();
    }
    d.finish().unwrap();
}

/// Returns the pixels, too.
fn put_together(files: &[PathBuf], out: &Path) -> Res<Vec<u16>> {
    let mut pictures = files.iter().map(|f| open(f)).collect::<Res<Vec<_>>>()?;
    let tags = DngOptions {
        packing: Packing::Lossless,
        complete_first: Some(system::mark()),
        description: Some("a stack".into()),
        ..Default::default()
    };
    let mut dng = DngWriter::create_like(out, &pictures[files.len() / 2], 64, &tags).unwrap();
    let mut readers: Vec<&mut dyn Picture> = pictures.iter_mut().map(|p| p as _).collect();
    let mut px = vec![];
    stack(&mut readers, &options(), &|_, _| {}, &mut |s| {
        px.extend_from_slice(s.px);
        dng.add(s.px)
    })?;
    dng.finish().unwrap();
    Ok(px)
}

/// The first directory without the places and sizes of the tiles.
fn tags(path: &Path) -> Vec<(u16, Vec<u32>, String)> {
    let b = std::fs::read(path).unwrap();
    let t = Tiff::new(&b).unwrap();
    let ifd = t.ifd(t.first_ifd().unwrap()).unwrap();
    ifd.iter()
        .filter(|e| ![324, 325].contains(&e.tag))
        .map(|e| {
            let numbers = t.uints(e).unwrap_or_default();
            (e.tag, numbers, t.ascii(e).unwrap_or_default())
        })
        .collect()
}

#[test]
fn dngs_in_and_out() {
    let dir = tempfile::tempdir().unwrap();
    let files = [0, 1, 2].map(|i| dir.path().join(format!("{i}.dng")));
    (0..3).for_each(|i| write(&files[i], W, H, i as u64));
    let out = dir.path().join("stack.dng");
    let px = put_together(&files, &out).unwrap();
    // it holds the result, with the tags of the picture in the middle and a
    // description of its own
    let (mut d, mut back) = (open(&out).unwrap(), vec![0; W * H * 3]);
    assert_eq!(d.size(), [W, H]);
    d.read(&mut back).unwrap();
    assert!(back == px);
    let [mut ours, mut middle] = [&out, &files[1]].map(|f| tags(f));
    let about = |t: &mut Vec<(u16, Vec<u32>, String)>| {
        let at = t.iter().position(|t| t.0 == 270).unwrap();
        t.remove(at).2
    };
    assert_eq!(about(&mut ours), "a stack");
    assert_eq!(about(&mut middle), "picture 1");
    assert_eq!(ours, middle);
}

#[test]
fn dngs_that_cannot_be_used() {
    let dir = tempfile::tempdir().unwrap();
    let at = |n: &str| dir.path().join(n);
    write(&at("a.dng"), W, H, 0);
    write(&at("b.dng"), W, H, 1);
    write(&at("small.dng"), 250, H, 1);
    let whole = std::fs::read(at("b.dng")).unwrap();
    std::fs::write(at("cut.dng"), &whole[..whole.len() * 2 / 3]).unwrap();
    std::fs::write(at("text.dng"), "hello").unwrap();
    let before = std::fs::read_dir(dir.path()).unwrap().count();
    for (second, message) in [
        (
            "small.dng",
            "the pictures don't have the same size: the first one is 300 x 210, number 2 is 250 x \
             210",
        ),
        ("none.dng", "none.dng can't be read: "),
        ("text.dng", "text.dng can't be read: not a merged DNG"),
        ("cut.dng", "picture 2 can't be read: the file is cut off"),
    ] {
        let files = [at("a.dng"), at(second)];
        let e = put_together(&files, &at("out.dng")).unwrap_err().0;
        assert!(e.contains(message), "{message}: {e}");
        // nothing half made stays behind
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), before);
    }
}
