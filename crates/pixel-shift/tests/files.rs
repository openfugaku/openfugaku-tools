//! From photos to a DNG and from a DNG to another, and the lens corrections in
//! it.

use fujimod_multishot::dng::{DngInfo, DngOptions, DngWriter, Packing};
use fujimod_multishot::exif::{Exif, Value};
use fujimod_multishot::ljpeg;
use fujimod_multishot::raf::{Raf, RafExtras, RafFixture, Rect};
use fujimod_multishot::source::FrameSource;
use fujimod_multishot::tiff::{Tiff, find};
use fujimod_multishot::xtrans::XTrans;
use fujimod_pixel_shift::solve::job::Job;
use fujimod_pixel_shift::solve::lens::Lens;
use fujimod_pixel_shift::solve::recompress::{SOFTWARE, baseline, recompress};
use std::path::PathBuf;

/// A folder of its own per test, removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let name = format!("pixel-shift-{name}-{}", std::process::id());
        let p = std::env::temp_dir().join(name);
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

/// Width, height and samples of a DNG of ours, and its first directory's values
/// for some tags.
fn read(path: &str, tags: &[u16]) -> (usize, usize, Vec<u16>, Vec<Option<Value>>) {
    let b = std::fs::read(path).unwrap();
    let t = Tiff::new(&b).unwrap();
    let ifd = t.ifd(t.first_ifd().unwrap()).unwrap();
    let list = |tag| t.uints(find(&ifd, tag).unwrap()).unwrap();
    let (w, h) = (list(256)[0] as usize, list(257)[0] as usize);
    let mut px = vec![0u16; w * h * 3];
    if list(259)[0] == 1 {
        let at = list(273)[0] as usize;
        for (p, b) in px.iter_mut().zip(b[at..].as_chunks::<2>().0) {
            *p = u16::from_le_bytes(*b);
        }
    } else {
        let (tw, th) = (list(322)[0] as usize, list(323)[0] as usize);
        for (k, (at, n)) in list(324).into_iter().zip(list(325)).enumerate() {
            let (_, _, tile) = ljpeg::decode(&b[at as usize..][..n as usize]).unwrap();
            let (x0, y0) = (k % w.div_ceil(tw) * tw, k / w.div_ceil(tw) * th);
            let n = tw.min(w - x0) * 3;
            for y in y0..h.min(y0 + th) {
                px[(y * w + x0) * 3..][..n].copy_from_slice(&tile[(y - y0) * tw * 3..][..n]);
            }
        }
    }
    let values = tags
        .iter()
        .map(|&tag| Value::read(&t, find(&ifd, tag)?))
        .collect();
    (w, h, px, values)
}

/// Eight photos of slow waves, each shifted by another part of a photosite.
fn photos(f: &Folder, side: usize) -> Vec<PathBuf> {
    let extras = RafExtras {
        exif: vec![
            (0x829a, Value::Rational(vec![(1, 15)])),
            (0x9003, Value::Ascii("2026:01:02 03:04:05".into())),
            (0xa431, Value::Ascii("0001".into())),
        ],
        first: vec![
            (0x112, Value::Short(vec![6])),
            (0x13b, Value::Ascii("Somebody".into())),
        ],
        records: vec![(
            0x9650,
            [(-172i16).to_be_bytes(), 100i16.to_be_bytes()].concat(),
        )],
        ..Default::default()
    };
    let mut seed = 1u64;
    let mut noise = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 40) as f64 / (1u64 << 24) as f64 - 0.5
    };
    (0..8)
        .map(|j| {
            let (dx, dy) = ((j % 4) as f64 * 0.5, (j / 2) as f64 * 0.5 - 0.75);
            let data: Vec<u16> = (0..side * side)
                .map(|i| {
                    let (x, y) = ((i % side) as f64 - dx, (i / side) as f64 - dy);
                    let v = 3000.
                        + 1500. * (x / 7.).sin() * (y / 9.).cos()
                        + 600. * (x * y / 900.).sin();
                    (1024. + v + 120. * noise()) as u16
                })
                .collect();
            let path = f.0.join(format!("DSCF{:04}.RAF", j + 1));
            let fixture = RafFixture {
                model: "X-T4",
                raw_width: side,
                raw_height: side,
                cfa_raw: XTrans::standard(),
                data: &data,
                bits: 14,
                black: 1024,
                active: Rect {
                    left: 0,
                    top: 0,
                    width: side,
                    height: side,
                },
                exposure_seconds: (1, 15),
                iso: 160,
                wb_grb: [302, 540, 545],
            };
            fixture.write_with(&path, &extras).unwrap();
            path
        })
        .collect()
}

#[test]
fn photos_become_a_dng() {
    const SIDE: usize = 120;
    let f = Folder::new("whole");
    let files = photos(&f, SIDE);
    let out = f.file("a.dng");
    let mut job = Job::new(files.clone(), out.clone().into());
    job.tile = [128, 72, 16];
    job.fringes = "off".into();
    let lines = std::sync::Mutex::new(vec![]);
    job.run(&|m| lines.lock().unwrap().push(m)).unwrap();
    let lines = lines.into_inner().unwrap();
    assert!(lines[0] == "read 8 frames of 120 x 120", "{lines:?}");
    let tags = [274, 305, 315, 50730];
    let (w, h, px, values) = read(&out, &tags);
    assert_eq!((w, h), (2 * SIDE, 2 * SIDE));
    let stops = Some(Value::SRational(vec![(110, 100)]));
    let ours = Some(Value::Ascii(SOFTWARE.into()));
    assert_eq!(
        values,
        [
            Some(Value::Short(vec![1])),
            ours.clone(),
            None,
            stops.clone()
        ]
    );
    // green in the middle against the scene, 1.0 = the white level
    let wrong = (50..190).map(|p| {
        let (x, y) = ((p as f64 + 0.5) / 2. - 0.5, SIDE as f64 / 2. - 0.25);
        let v = 3000. + 1500. * (x / 7.).sin() * f64::cos(y / 9.) + 600. * (x * y / 900.).sin();
        let got = px[(SIDE * 2 * SIDE + p) * 3 + 1] as f64 / 65535. * (16383. - 1024.);
        (got - v).powi(2)
    });
    let rms = (wrong.sum::<f64>() / 140.).sqrt();
    assert!(rms < 50., "{rms}");

    // with everything that says whose photo it is
    job.personal = true;
    job.regions = vec![vec![0, 0, 60, 30]];
    assert!(job.run(&|_| ()).is_err(), "the first DNG would be gone");
    let second = f.file("b.dng");
    job.out = second.clone().into();
    job.run(&|_| ()).unwrap();
    let (_, _, part, values) = read(&second, &tags);
    let name = Some(Value::Ascii("Somebody".into()));
    assert_eq!(values, [Some(Value::Short(vec![6])), ours, name, stops]);
    assert!(part[..360] == px[..360]);
    let raf = Raf::open(&files[0]).unwrap();
    assert_eq!(
        (raf.exif.serials.len(), raf.calibration().black[0][0]),
        (1, 1024.)
    );
}

#[test]
fn a_dng_is_written_again() {
    let f = Folder::new("again");
    let (w, h) = (200, 150);
    let px: Vec<u16> = (0..w * h * 3).map(|i| (i * 7919 % 65521) as u16).collect();
    let write = |name: &str, packing| {
        let info = DngInfo {
            make: "FUJIFILM".into(),
            model: "X-T4".into(),
            wb: [1.8, 1., 1.8],
            color_matrix: [1., 0., 0., 0., 1., 0., 0., 0., 1.],
        };
        let options = DngOptions {
            packing,
            software: Some(SOFTWARE.into()),
            opcodes: Some(vec![0; 4]),
            exif: vec![(0x829a, Value::Rational(vec![(1, 15)]))],
            ..Default::default()
        };
        let mut d = DngWriter::create_with(name, w, h, 32, &info, &options).unwrap();
        for (k, rows) in px.chunks(32 * w * 3).enumerate() {
            d.write_rows(32 * k, rows.len() / w / 3, rows).unwrap();
        }
        d.finish().unwrap();
    };
    let [a, b, c] = ["a", "b", "c"].map(|n| f.file(&format!("{n}.dng")));
    write(&a, Packing::None);
    let old = std::fs::read(&a).unwrap();
    let quiet = |_: String| ();
    recompress(&a, &b, None, true, Packing::Lossless, &quiet).unwrap();
    let opcodes = Some(Value::Undefined(vec![0; 4]));
    assert!(read(&b, &[51022]) == (w, h, px.clone(), vec![opcodes]));
    let exif = Exif::from_jpeg(&[b"Exif\0\0".to_vec(), std::fs::read(&b).unwrap()].concat());
    assert_eq!(exif.shot[0], (0x829a, Value::Rational(vec![(1, 15)])));
    recompress(&a, &c, None, false, Packing::None, &quiet).unwrap();
    assert!(read(&c, &[51022]) == (w, h, px.clone(), vec![None]));
    // never over a file that is there, the input least of all, and only from
    // uncompressed ones
    let lossless = Packing::Lossless;
    assert!(recompress(&a, &a, None, true, lossless, &quiet).is_err());
    assert!(recompress(&a, &b, None, true, lossless, &quiet).is_err());
    assert!(recompress(&b, &f.file("d.dng"), None, true, lossless, &quiet).is_err());
    assert!(std::fs::read(&a).unwrap() == old && f.count() == 3);
}

/// Dynamic range 100, 200 and 400 % on an X-T4; without the record, or with
/// nonsense in it, nothing.
#[test]
fn brightness_from_the_exposure_bias() {
    for (bias, stops) in [(-0.72, 0.1), (-1.72, 1.1), (-2.72, 2.1)] {
        assert!((baseline(Some(bias)).unwrap() - stops).abs() < 1e-9);
    }
    assert!(baseline(None).is_none() && baseline(Some(300.)).is_none());
}

// The XF50mmF2's tables at f/2.8 and the XF16-55mmF2.8's at 16 mm, as the RAFs
// have them.
const R: [f64; 9] = [
    0.3535211268,
    0.5,
    0.6126760563,
    0.7070422535,
    0.7908450704,
    0.8661971831,
    0.9352112676,
    1.,
    1.06056338,
];
const DISTORTION: [f64; 9] = [
    0.1365203857,
    0.2730407715,
    0.409576416,
    0.5460968018,
    0.6729888916,
    0.7902374268,
    0.897857666,
    0.9765625,
    0.9765625,
];
const BARREL: [f64; 9] = [
    -1.172515869,
    -2.354660034,
    -3.458114624,
    -4.434677124,
    -5.274719238,
    -5.918792725,
    -6.328369141,
    -6.426345825,
    -6.426345825,
];
const VIGNETTING: [f64; 9] = [
    99.22460938,
    98.08398438,
    96.10498047,
    93.72949219,
    91.79736328,
    89.43212891,
    85.90576172,
    81.59326172,
    81.59326172,
];

/// Over the radius, in a JPEG at 16 mm: where the picture is read, as a part of
/// the radius.
const MEASURED: [(f64, f64); 9] = [
    (0.2, 1.02560),
    (0.3, 1.02018),
    (0.4, 1.01306),
    (0.5, 1.00484),
    (0.6, 0.99522),
    (0.7, 0.98524),
    (0.8, 0.97532),
    (0.9, 0.96754),
    (0.96, 0.96530),
];

fn table(v: [f64; 9]) -> Vec<f64> {
    [&[416.5555556][..], &R, &v].concat()
}

/// Applies an opcode list to a place in a picture of w x h, as the DNG
/// specification says: where it is read, and the gain there.
fn apply(list: &[u8], w: f64, h: f64, x: f64, y: f64) -> ([f64; 2], f64) {
    let u = |at: usize| u32::from_be_bytes(list[at..at + 4].try_into().unwrap()) as usize;
    let f = |at: usize| f64::from_be_bytes(list[at..at + 8].try_into().unwrap());
    let (mut at, mut place, mut gain) = (4, [x, y], 1.);
    for _ in 0..u(0) {
        let (id, flags, n) = (u(at), u(at + 8), u(at + 12));
        assert!(u(at + 4) == 0x0103_0000 && flags == 1);
        at += 16;
        let polar = |c: usize| {
            let (cx, cy) = (f(c) * w, f(c + 8) * h);
            let m = cx.max(w - cx).hypot(cy.max(h - cy));
            (cx, cy, (x - cx).hypot(y - cy) / m)
        };
        if id == 1 {
            assert!(n == 4 + 8 * 8 && u(at) == 1);
            let (cx, cy, r) = polar(at + 4 + 48);
            let k: f64 = (0..4)
                .map(|i| f(at + 4 + 8 * i) * r.powi(2 * i as i32))
                .sum();
            place = [cx + (x - cx) * k, cy + (y - cy) * k];
        } else {
            assert!(id == 3 && n == 7 * 8);
            let (_, _, r) = polar(at + 40);
            gain = 1.
                + (0..5)
                    .map(|i| f(at + 8 * i) * r.powi(2 * i as i32 + 2))
                    .sum::<f64>();
        }
        at += n;
    }
    assert_eq!(at, list.len());
    (place, gain)
}

#[test]
fn opcodes_follow_the_tables() {
    let (w, h) = (6240., 4160.);
    let half = f64::hypot(w, h) / 2.;
    let lens = Lens::from_tables(&table(DISTORTION), &table(VIGNETTING), w, h);
    assert!(
        lens.warp_off * half < 0.15 && lens.gain_off < 0.0035,
        "{} px, {}",
        lens.warp_off * half,
        lens.gain_off
    );
    let full = [12480, 8320];
    let list = lens.opcodes([0, 0, full[0], full[1]], full).unwrap();
    let ([x, y], gain) = apply(&list, 12480., 8320., 12480., 8320.);
    // the corner stays the corner
    assert!((x - 12480.).hypot(y - 8320.) < 0.3, "{x} {y}");
    assert!((gain - 1.2256).abs() < 0.004, "{gain}");
    assert!(apply(&list, 12480., 8320., 6240., 4160.) == ([6240., 4160.], 1.));
    // at the radii of the table: zoom * (1 + 0.952 of its value), and the zoom
    // is that of the corner
    let zoom = 1. / (1. + 0.00952 * DISTORTION[7]);
    for k in 0..8 {
        let ([x, _], gain) = apply(
            &list,
            12480.,
            8320.,
            6240. + 1.6 * R[k] * half,
            4160. + 1.2 * R[k] * half,
        );
        let r = (x - 6240.) / (1.6 * half);
        assert!(
            (r - R[k] * zoom * (1. + 0.00952 * DISTORTION[k])).abs() * half < 0.15,
            "{k}: {r}"
        );
        assert!((gain - 100. / VIGNETTING[k]).abs() < 0.004, "{k}: {gain}");
    }
}

/// What was measured in an X-T4's JPEG: the
/// part of the way to the corner at which the picture at r is read, over r,
/// within 1 px.
#[test]
fn a_barrel_as_the_camera_corrects_it() {
    let lens = Lens::from_tables(&table(BARREL), &[], 6240., 4160.);
    let k = lens.warp.unwrap();
    let half = f64::hypot(6240., 4160.) / 2.;
    for (r, f) in MEASURED {
        let ours: f64 = (0..4).map(|i| k[i] * f64::powi(r, 2 * i as i32)).sum();
        assert!(
            ((ours - f) * r * half).abs() < 1. + lens.warp_off * half,
            "at {r}: {ours} against {f}, {} px",
            lens.warp_off * half
        );
    }
}

#[test]
fn opcodes_of_a_part_are_those_of_the_whole() {
    let lens = Lens::from_tables(&table(DISTORTION), &table(VIGNETTING), 6240., 4160.);
    let full = [12480, 8320];
    let all = lens.opcodes([0, 0, 12480, 8320], full).unwrap();
    for a in [
        [5000, 1000, 4000, 7000],
        [6240, 4160, 6240, 4160],
        [0, 4000, 6400, 200],
    ] {
        let part = lens.opcodes(a, full).unwrap();
        for (u, v) in [(0., 0.), (0.3, 0.9), (1., 1.), (0.5, 0.1)] {
            let (x, y) = (u * a[2] as f64, v * a[3] as f64);
            let ((p, g), (q, k)) = (
                apply(&part, a[2] as f64, a[3] as f64, x, y),
                apply(&all, 12480., 8320., x + a[0] as f64, y + a[1] as f64),
            );
            assert!(
                (p[0] + a[0] as f64 - q[0]).abs() < 1e-6
                    && (p[1] + a[1] as f64 - q[1]).abs() < 1e-6
                    && (g - k).abs() < 1e-9
            );
        }
    }
    // the middle of the frame can't lie outside
    assert!(lens.opcodes([0, 0, 3000, 3000], full).is_err());
}

#[test]
fn nothing_to_correct() {
    let none = |d: &[f64], v: &[f64]| Lens::from_tables(d, v, 6240., 4160.);
    assert!(none(&[], &[]).is_none());
    assert!(none(&table([0.; 9]), &table([100.; 9])).is_none());
    assert!(none(&[1., 2., 3.], &table([0.; 9])).is_none());
    let l = none(&table(DISTORTION), &table([100.; 9]));
    assert!(l.warp.is_some() && l.gain.is_none());
    // a barrel: the middle of the longer sides is what must not leave the frame
    let l = none(&table(DISTORTION.map(|v| -5. * v)), &[])
        .opcodes([0, 0, 6240, 4160], [6240, 4160])
        .unwrap();
    let (top, _) = apply(&l, 6240., 4160., 3120., 0.);
    assert!(top[1].abs() < 1., "{top:?}");
}

/// The program itself with these arguments: whether it ended well, and what it
/// said.
fn solve(args: &[&str]) -> (bool, String) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_pixel-shift"))
        .arg("solve")
        .args(["--threads", "2", "--fringes", "off", "--tile", "128,72,16"])
        .args(args)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    (out.status.success(), said)
}

/// `solve` never writes over a file, whatever it is told to call its own:
/// `--out *.RAF` with the output's name forgotten makes a photo the output.
#[test]
fn solve_never_replaces_a_file() {
    let f = Folder::new("replace");
    let files = photos(&f, 120);
    let raf: Vec<&str> = files.iter().map(|p| p.to_str().unwrap()).collect();
    let before: Vec<Vec<u8>> = files.iter().map(|p| std::fs::read(p).unwrap()).collect();
    // these options, then the photos
    let refused = |options: &[&str], why: &str| {
        let count = f.count();
        let (good, said) = solve(&[options, &raf].concat());
        assert!(!good && said.contains(why), "{options:?}: {said}");
        assert!(
            !said.contains(" frames of "),
            "{options:?}: only after work"
        );
        for (p, b) in files.iter().zip(&before) {
            assert!(std::fs::read(p).unwrap() == *b, "{options:?} changed {p:?}");
        }
        assert_eq!(f.count(), count, "{options:?}");
    };
    let [dng, second, report, tif] = ["a.dng", "a-2.dng", "r.json", "a.tif"].map(|n| f.file(n));
    let there = "exists already";
    refused(&["--out"], "must end in .dng");
    refused(&["--out", &tif], "must end in .dng");
    refused(&["--out", &dng, "--report"], there);
    refused(&["--odd-only", "--report"], there);
    refused(&["--law", "--report"], there);
    for (file, options) in [
        (
            &second,
            &["--region", "0,0,30,30", "--region", "30,30,30,30"][..],
        ),
        (&report, &["--report", &report]),
        (&dng, &[]),
    ] {
        std::fs::write(file, "mine").unwrap();
        refused(&[&["--out", &dng], options].concat(), there);
        assert_eq!(std::fs::read(file).unwrap(), b"mine");
    }
}

/// The program itself makes a picture, not only the library.
#[test]
fn solve_writes_a_picture() {
    let f = Folder::new("program");
    let files = photos(&f, 120);
    let out = f.file("a.dng");
    let mut args = vec![
        "--rounds", "1", "--steps", "10", "--even", "off", "--out", &out,
    ];
    args.extend(files.iter().map(|p| p.to_str().unwrap()));
    let (good, said) = solve(&args);
    assert!(good, "{said}");
    let (w, h, px, _) = read(&out, &[]);
    assert_eq!((w, h), (240, 240));
    assert!(px.iter().any(|v| *v != px[0]));
}

/// Ctrl-C in the middle of `solve`: the picture it was writing goes, and what
/// was there stays.
#[cfg(unix)]
#[test]
fn a_stopped_solve_leaves_nothing() {
    use std::time::{Duration, Instant};
    let f = Folder::new("stopped");
    let files = photos(&f, 120);
    let count = f.count();
    let hidden = || {
        std::fs::read_dir(&f.0)
            .unwrap()
            .filter(|e| {
                let name = e.as_ref().unwrap().file_name();
                name.to_string_lossy().ends_with(".unfinished")
            })
            .count()
    };
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_pixel-shift"))
        .args(["solve", "--threads", "1", "--fringes", "off"])
        // little work before the picture, and many tiles in it
        .args(["--rounds", "1", "--steps", "10", "--even", "off"])
        .args(["--tile", "128,16,16", "--out", &f.file("a.dng")])
        .args(&files)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while hidden() == 0 {
        let ended = child.try_wait().unwrap().is_some();
        if ended || start.elapsed() > Duration::from_secs(300) {
            let _ = child.kill();
            panic!("no unfinished picture was seen; ended: {ended}");
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    // SAFETY: a signal to the program started above, which was not waited for
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
    let out = child.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.code() == Some(130) && said.contains("Stopped."),
        "{said}"
    );
    assert_eq!(f.count(), count);
}
