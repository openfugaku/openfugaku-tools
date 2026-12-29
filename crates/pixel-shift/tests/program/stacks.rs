//! Focus stacks: which sets are one, and that putting them together loses,
//! overwrites and leaves behind nothing.

use fujimod_multishot::dng::{DngInfo, DngOptions, DngWriter, Packing};
use fujimod_multishot::exif::Value;
use fujimod_pixel_shift::cli::Options;
use fujimod_pixel_shift::files;
use fujimod_pixel_shift::findsets::{Found, Miss, Shot};
use fujimod_pixel_shift::merge::{Failed, Solver, Work};
use fujimod_pixel_shift::rafinfo::{Body, Focus, Photo, Time};
use fujimod_pixel_shift::solve::job::Job;
use fujimod_pixel_shift::stack::Picture;
use fujimod_pixel_shift::stacks::{self, Stack, Stacker, recognize};
use fujimod_pixel_shift::talk::Talk;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const W: usize = 420;
const H: usize = 290;
const LOTS: u64 = 1 << 40;
/// A stack in steps of 3.5 mm: lens, mm.
const NEAR: [(i32, u32); 5] = [
    (2309, 375),
    (2280, 378),
    (2251, 381),
    (2223, 385),
    (2196, 388),
];

/// The same lens in even steps of its motor from 0.38 m to infinity: lens, mm
/// (0: the file has none).
const FAR: [(i32, u32); 7] = [
    (2249, 382),
    (1849, 442),
    (1449, 541),
    (1049, 690),
    (649, 1080),
    (249, 2530),
    (-151, 0),
];

/// n photos from this number and second on, two in three seconds.
fn photos(number: u32, second: i64, n: usize, (position, mm): (i32, u32)) -> Vec<Shot> {
    let t0 = Time::read("2026:01:31 12:42:21").unwrap().0;
    (0..n)
        .map(|i| {
            let number = (number + i as u32 - 1) % 9999 + 1;
            let name = format!("DSCF{number:04}");
            let focus = Some(Focus {
                position,
                mm: Some(mm).filter(|mm| *mm > 0),
                manual: true,
            });
            let time = Time(t0 + second + i as i64 * 2 / 3);
            Arc::new(Photo {
                path: format!("{name}.RAF").into(),
                name,
                number,
                time,
                exposure: 0.125,
                fnumber: 4.,
                iso: 160,
                body: Body::default(),
                focus,
                turned: 1,
                look: Mutex::new(None),
            })
        })
        .collect()
}
fn set(number: u32, second: i64, focus: (i32, u32)) -> Found {
    Found {
        photos: photos(number, second, 20, focus),
        pattern: 0,
        front: None,
        warnings: vec![],
        partial: false,
    }
}
/// Position k of a stack that begins with this photo: a new one every 16 s.
fn position(first: u32, k: usize) -> Found {
    set(first + 20 * k as u32, 16 * k as i64, NEAR[k])
}
fn miss(photos: Vec<Shot>) -> Miss {
    Miss {
        photos,
        reasons: vec!["it was stopped".into()],
        usable: None,
    }
}
fn changed(mut s: Found, f: impl Fn(&mut Photo)) -> Found {
    s.photos
        .iter_mut()
        .for_each(|p| f(Arc::get_mut(p).unwrap()));
    s
}
fn names(s: &Stack) -> Vec<&str> {
    s.positions.iter().map(|p| &p.photos[0].name[4..]).collect()
}

#[test]
fn a_stack_is_recognized() {
    let sets: Vec<Found> = (0..5).map(|k| position(101, k)).collect();
    let seen = recognize(&sets, &[]);
    assert!(seen.stacks.len() == 1 && seen.maybe.is_empty() && seen.stacks[0].said.is_empty());
    let s = &seen.stacks[0];
    assert_eq!(
        (names(s), s.span(), s.kind()),
        (
            vec!["0101", "0121", "0141", "0161", "0181"],
            "DSCF0101..0200".into(),
            "5 positions, focused at about 375 to 388 mm from the camera's sensor".into()
        )
    );
    // numbers go on at 0001
    let round: Vec<Found> = (0..4).map(|k| position(9951, k)).collect();
    assert_eq!(
        names(&recognize(&round, &[]).stacks[0]),
        ["9951", "9971", "9991", "0012"]
    );
    // two stacks, one right after the other: the lens went back to the start
    let two: Vec<Found> = (0..6)
        .map(|k| set(101 + 20 * k as u32, 16 * k as i64, NEAR[k % 3]))
        .collect();
    let seen = recognize(&two, &[]);
    assert_eq!(
        seen.stacks.iter().map(names).collect::<Vec<_>>(),
        [["0101", "0121", "0141"], ["0161", "0181", "0201"]]
    );
    // a set of the same things just before it
    let mut more = vec![set(81, -20, (2400, 365))];
    more.extend(sets.iter().cloned());
    assert_eq!(names(&recognize(&more, &[]).stacks[0]).len(), 5);
}

#[test]
fn from_a_near_to_a_far_point() {
    let far = |k: usize| set(101 + 20 * k as u32, 16 * k as i64, FAR[k]);
    let kind = |range: std::ops::Range<usize>| {
        let sets: Vec<Found> = range.clone().map(far).collect();
        let seen = recognize(&sets, &[]);
        assert!(
            seen.stacks.len() == 1
                && seen.maybe.is_empty()
                && seen.stacks[0].said.is_empty()
                && seen.stacks[0].positions.len() == range.len(),
            "{range:?}"
        );
        (seen.stacks[0].kind(), seen.stacks[0].to_infinity())
    };
    assert_eq!(
        kind(0..7),
        (
            "7 positions, focused at about 0.38 m from the camera's sensor to infinity".into(),
            true
        )
    );
    assert_eq!(
        kind(0..6),
        (
            "6 positions, focused at about 0.38 to 2.5 m from the camera's sensor".into(),
            false
        )
    );
    assert_eq!(
        kind(0..4),
        (
            "4 positions, focused at about 382 to 690 mm from the camera's sensor".into(),
            false
        )
    );
    assert_eq!(
        kind(4..7),
        (
            "3 positions, focused at about 1.1 m from the camera's sensor to infinity".into(),
            true
        )
    );

    // a stack of each kind, one right after the other
    let mut both: Vec<Found> = (0..3).map(|k| position(101, k)).collect();
    both.extend((3..10).map(|k| set(101 + 20 * k as u32, 16 * k as i64, FAR[k - 3])));
    assert_eq!(
        recognize(&both, &[])
            .stacks
            .iter()
            .map(|s| s.positions.len())
            .collect::<Vec<_>>(),
        [3, 7]
    );

    // the one before infinity was stopped, the third is not there
    let sets: Vec<Found> = [0, 1, 3, 4, 6].map(far).into();
    let s = recognize(&sets, &[miss(photos(201, 80, 9, FAR[5]))])
        .stacks
        .remove(0);
    assert!(
        s.positions.len() == 5
            && s.to_infinity()
            && s.said.len() == 2
            && s.said[0].starts_with("Position 3 is not here.")
            && s.said[1].starts_with("Position 6 is not complete"),
        "{:?}",
        s.said
    );
}

#[test]
fn far_sets_that_are_not_a_stack() {
    let none = |lens: &[(i32, u32)], s: i64, maybe: usize| {
        let sets: Vec<Found> = lens
            .iter()
            .enumerate()
            .map(|(k, f)| set(101 + 20 * k as u32, s * k as i64, *f))
            .collect();
        let seen = recognize(&sets, &[]);
        assert!(
            seen.stacks.is_empty() && seen.maybe.len() == maybe,
            "{lens:?}"
        );
    };
    // two: only people know
    none(&FAR[5..], 16, 1);
    // turned by hand: the steps differ; all the way to infinity
    none(&[(2249, 382), (1849, 442), (1440, 543)], 16, 1);
    none(&[(649, 1080), (249, 2530), (-68, 0)], 16, 1);
    // even, but with a pause; coming nearer; always at infinity
    none(&FAR[..4], 30, 1);
    none(&[FAR[6], FAR[5], FAR[4]], 16, 1);
    none(&[(-60, 0); 3], 16, 0);
}

#[test]
fn put_together_as_far_as_infinity() {
    // the program knows it when it says what is worth a look
    for (from, infinite) in [(3, false), (4, true)] {
        let f = Folder::new(&format!("far {from}"));
        let sets: Vec<Found> = (0..3)
            .map(|k| set(101 + 20 * k as u32, 16 * k as i64, FAR[from + k]))
            .collect();
        let (good, text) = f.work(
            &sets,
            &paint,
            &|j, say| {
                assert_eq!(j.to_infinity, infinite);
                stacks::put_together(j, say)
            },
            LOTS,
            LOTS,
        );
        assert!(
            good && text.contains("things nearer to the camera")
                && text.contains("things further from the camera") != infinite
                && text.contains("to infinity") == infinite,
            "{text}"
        );
    }
    // sets named with --stack: the far one has no distance; without any
    // distance nothing is claimed
    let all = |lens: [(i32, u32); 2]| {
        stacks::all(&[set(101, 0, lens[0]), set(161, 600, lens[1])]).unwrap()
    };
    assert_eq!(
        all([FAR[6], FAR[0]]).kind(),
        "2 positions, focused at about 0.38 m from the camera's sensor to infinity"
    );
    for s in [all([(300, 0), (200, 0)]), all([(300, 0), (200, 900)])] {
        assert_eq!((s.kind(), s.to_infinity()), ("2 positions".into(), false));
    }
}

#[test]
fn ordinary_sets_are_not_a_stack() {
    let none = |sets: &[Found], maybe: usize| {
        let seen = recognize(sets, &[]);
        assert!(
            seen.stacks.is_empty() && seen.maybe.len() == maybe,
            "{:?}",
            (seen.stacks.len(), seen.maybe.len())
        );
    };
    let near = |k: usize, focus| set(101 + 20 * k as u32, 16 * k as i64, focus);
    none(&[near(0, NEAR[0])], 0);
    // the same again and again
    none(&[near(0, NEAR[0]), near(1, NEAR[0])], 0);
    none(&[near(0, NEAR[0]), near(1, NEAR[0]), near(2, NEAR[0])], 0);
    // two with another focus: only people know
    none(&[near(0, NEAR[0]), near(1, NEAR[1])], 1);
    // refocused by hand, uneven; or the wrong way
    none(&[near(0, NEAR[0]), near(1, NEAR[1]), near(2, NEAR[4])], 1);
    none(&[near(0, NEAR[2]), near(1, NEAR[1]), near(2, NEAR[0])], 1);
    // even, but with a pause
    none(
        &[0, 1, 2].map(|k| set(101 + 20 * k as u32, 30 * k as i64, NEAR[k])),
        1,
    );
    none(
        &[0, 1, 2].map(|k| set(101 + 20 * k as u32, 600 * k as i64, NEAR[k])),
        0,
    );
    // a photo in between, another exposure, autofocus, focus not known
    none(
        &[0, 1, 2].map(|k| set(101 + 21 * k as u32, 16 * k as i64, NEAR[k])),
        0,
    );
    none(
        &[0, 1, 2].map(|k| changed(position(101, k), |p| p.exposure *= 1. + k as f64)),
        0,
    );
    none(
        &[0, 1, 2].map(|k| {
            changed(position(101, k), |p| {
                p.focus.as_mut().unwrap().manual = false
            })
        }),
        1,
    );
    none(
        &[0, 1, 2].map(|k| changed(position(101, k), |p| p.focus = None)),
        1,
    );
}

#[test]
fn a_stopped_stack() {
    let sets: Vec<Found> = (0..3).map(|k| position(101, k)).collect();
    // stopped in the fourth position
    let seen = recognize(&sets, &[miss(photos(161, 48, 8, NEAR[3]))]);
    assert_eq!(
        (seen.stacks.len(), names(&seen.stacks[0])),
        (1, vec!["0101", "0121", "0141"])
    );
    assert!(
        seen.stacks[0].said[0].starts_with("Position 4 is not complete (DSCF0161..0168)."),
        "{:?}",
        seen.stacks[0].said
    );
    // in the middle: one photo of the second position is missing, the fourth is
    // not there at all
    let sets: Vec<Found> = [0, 2, 4].map(|k| position(101, k)).into();
    let mut p = photos(121, 16, 20, NEAR[1]);
    p.remove(7);
    let s = recognize(&sets, &[miss(p)]).stacks.remove(0);
    assert_eq!(names(&s), ["0101", "0141", "0181"]);
    assert!(
        s.said.len() == 2
            && s.said[0].starts_with("Position 2 is not complete")
            && s.said[1].starts_with("Position 4 is not here."),
        "{:?}",
        s.said
    );
}

#[test]
fn asked_for() {
    let read = |a: &[&str]| Options::read(a.iter().map(|a| a.into()), None);
    assert_eq!(
        (
            read(&["--stack", "x"]).unwrap().stack,
            read(&["--no-stack"]).unwrap().stack,
            read(&["x"]).unwrap().stack
        ),
        (Some(true), Some(false), None)
    );
    assert!(
        read(&["--stack", "--no-stack"])
            .unwrap_err()
            .0
            .contains("exclude each other")
    );
    // from far to near, with pauses: nearest first
    let sets: Vec<Found> = (0..3)
        .map(|k| set(101 + 30 * k as u32, 600 * k as i64, NEAR[2 - k]))
        .collect();
    let s = stacks::all(&sets).unwrap();
    assert_eq!(
        (names(&s), &s.first().photos[0].name[..]),
        (vec!["0161", "0131", "0101"], "DSCF0101")
    );
    assert!(
        stacks::all(&sets[..1])
            .unwrap_err()
            .0
            .contains("2 to 30 complete sets")
    );
    let other = changed(position(101, 1), |p| p.body.lens = "XF23".into());
    assert!(
        stacks::all(&[position(101, 0), other])
            .unwrap_err()
            .0
            .contains("same camera, lens")
    );
}

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let p =
            std::env::temp_dir().join(format!("pixel-shift stack é {name} {}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn file(&self, name: &str) -> PathBuf {
        self.0.join("out").join(name)
    }
    fn made(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.0.join("out"))
            .into_iter()
            .flatten()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }
    fn work(
        &self,
        sets: &[Found],
        solver: &Solver,
        stacker: &Stacker,
        free: u64,
        memory: u64,
    ) -> (bool, String) {
        #[derive(Clone, Default)]
        struct Text(Arc<Mutex<Vec<u8>>>);
        impl Write for Text {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().write(b)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let text = Text::default();
        let talk = Talk::new(Box::new(text.clone()), false);
        // the photos have to be there
        let sets: Vec<Found> = sets
            .iter()
            .map(|s| {
                let mut s = s.clone();
                s.photos = s
                    .photos
                    .iter()
                    .map(|p| {
                        let path = self.0.join(&p.path);
                        std::fs::write(&path, p.number.to_string()).unwrap();
                        Arc::new(Photo {
                            path,
                            name: p.name.clone(),
                            number: p.number,
                            time: p.time,
                            exposure: p.exposure,
                            fnumber: p.fnumber,
                            iso: p.iso,
                            body: p.body.clone(),
                            focus: p.focus,
                            turned: 1,
                            look: Mutex::new(None),
                        })
                    })
                    .collect();
                s
            })
            .collect();
        let w = Work {
            out: self.0.join("out"),
            jpeg: false,
            keep_raws: false,
            threads: 2,
            log: None,
            talk: &talk,
            solver,
            stacker,
            free_space: &|_| Ok(free),
            free_memory: &|| Some(memory),
        };
        let good = w.work(&sets, &recognize(&sets, &[]).stacks);
        let text = String::from_utf8(text.0.lock().unwrap().clone()).unwrap();
        (good, text)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A small DNG as `solve` writes it, with the time of the set; the detail is in
/// another half in every position.
fn paint(j: &Job, _: &(dyn Fn(String) + Sync)) -> Result<(), Failed> {
    let number: usize = std::fs::read_to_string(&j.files[0])?.parse()?;
    let k = (number - 101) / 20;
    let time = Time(Time::read("2026:01:31 12:42:21").unwrap().0 + 16 * k as i64).parts();
    let time = format!(
        "{:04}:{:02}:{:02} {:02}:{:02}:{:02}",
        time[0], time[1], time[2], time[3], time[4], time[5]
    );
    let info = DngInfo {
        make: "FUJIFILM".into(),
        model: "X-T4".into(),
        wb: [1.9, 1., 1.6],
        color_matrix: [1., 0., 0., 0., 1., 0., 0., 0., 1.],
    };
    let options = DngOptions {
        packing: Packing::Lossless,
        description: Some(format!("position {k}")),
        exif: vec![(0x9003, Value::Ascii(time))],
        ..Default::default()
    };
    let px: Vec<u16> = (0..W * H * 3)
        .map(|i| {
            let (x, y) = (i / 3 % W, i / 3 / W);
            let rough = if x * 3 / W == k % 3 { 9000 } else { 200 };
            (15000 + (x * 7919 + y * 104729 + x * y * 31) % rough) as u16
        })
        .collect();
    let mut d = DngWriter::create_with(&j.out, W, H, 64, &info, &options)?;
    for (i, r) in px.chunks(64 * W * 3).enumerate() {
        d.write_rows(i * 64, r.len() / (W * 3), r)?;
    }
    Ok(d.finish()?)
}
fn no_merge(_: &Job, _: &(dyn Fn(String) + Sync)) -> Result<(), Failed> {
    panic!("must not merge")
}
fn no_stack(_: &stacks::Job, _: &(dyn Fn(f64) + Sync)) -> Result<Vec<String>, Failed> {
    panic!("must not start")
}
fn three() -> Vec<Found> {
    (0..3).map(|k| position(101, k)).collect()
}
const POSITIONS: [&str; 3] = [
    "2026-01-31 DSCF0101.dng",
    "2026-01-31 DSCF0121.dng",
    "2026-01-31 DSCF0141.dng",
];
const STACK: &str = "2026-01-31 DSCF0101 stack.dng";
fn with_stack() -> Vec<&'static str> {
    vec![STACK, POSITIONS[0], POSITIONS[1], POSITIONS[2]]
}
fn pixels(p: &Path) -> Vec<u16> {
    let mut d = fujimod_pixel_shift::stack::open(p).unwrap();
    let mut px = vec![0; W * H * 3];
    d.read(&mut px).unwrap();
    px
}

#[test]
fn positions_are_merged_once_and_put_together() {
    let f = Folder::new("whole");
    let (good, text) = f.work(&three(), &paint, &stacks::put_together, LOTS, LOTS);
    assert!(
        good && f.made() == with_stack()
            && text.contains("Focus stack DSCF0101..0160, 3 positions")
            && text.contains(STACK),
        "{text} {:?}",
        f.made()
    );
    // the same as the library makes of these files
    let mut files: Vec<_> = POSITIONS
        .iter()
        .map(|p| fujimod_pixel_shift::stack::open(&f.file(p)).unwrap())
        .collect();
    let mut readers: Vec<&mut dyn Picture> = files.iter_mut().map(|p| p as _).collect();
    let mut px = vec![];
    fujimod_pixel_shift::stack::stack(
        &mut readers,
        &fujimod_pixel_shift::stack::Options {
            threads: 2,
            ..fujimod_pixel_shift::stack::Options::new(&f.0)
        },
        &|_, _| (),
        &mut |s| {
            px.extend_from_slice(s.px);
            Ok(())
        },
    )
    .unwrap();
    assert!(pixels(&f.file(STACK)) == px);
    // it says that it is a stack, and of what
    let about = |name: &str| {
        let d = fujimod_pixel_shift::stack::open(&f.file(name)).unwrap();
        let (t, first) = d.tags().unwrap();
        t.ascii(fujimod_multishot::tiff::find(&first, 270).unwrap())
    };
    assert_eq!(about(POSITIONS[1]).unwrap(), "position 1");
    assert_eq!(
        about(STACK).unwrap(),
        "focus stack, 3 positions, 60 photos, DSCF0101 to DSCF0160"
    );
    // time and tags of the one in the middle
    assert_eq!(
        fujimod_pixel_shift::picture::taken(&f.file(STACK)),
        fujimod_pixel_shift::picture::taken(&f.file(POSITIONS[1]))
    );

    // again: nothing is done
    let (good, text) = f.work(&three(), &no_merge, &no_stack, LOTS, LOTS);
    assert!(
        good && text.matches("is there already").count() == 4,
        "{text}"
    );
    // only the stack is gone: only that is made
    std::fs::remove_file(f.file(STACK)).unwrap();
    let (good, _) = f.work(&three(), &no_merge, &stacks::put_together, LOTS, LOTS);
    assert!(good && pixels(&f.file(STACK)) == px && f.made() == with_stack());
}

#[test]
fn nothing_is_overwritten() {
    let f = Folder::new("over");
    assert!(
        f.work(&three(), &paint, &stacks::put_together, LOTS, LOTS)
            .0
    );
    // the stack of three stays when two more positions have come: another
    // picture is in the middle
    let before = std::fs::read(f.file(STACK)).unwrap();
    let five: Vec<Found> = (0..5).map(|k| position(101, k)).collect();
    let (good, text) = f.work(&five, &paint, &stacks::put_together, LOTS, LOTS);
    assert!(
        good && f
            .made()
            .contains(&"2026-01-31 DSCF0101 stack (2).dng".to_string())
            && std::fs::read(f.file(STACK)).unwrap() == before,
        "{text}"
    );
    // one of that name comes while it works
    std::fs::remove_file(f.file(STACK)).unwrap();
    let other = f.file(STACK);
    let (good, text) = f.work(
        &three(),
        &no_merge,
        &|j, _| {
            let file = files::unfinished(&j.out)?;
            std::fs::write(file.part(), "ours")?;
            std::fs::write(&other, "other")?;
            file.done()?;
            Ok(vec![])
        },
        LOTS,
        LOTS,
    );
    assert!(
        !good
            && text.contains("exists already")
            && std::fs::read(&other).unwrap() == b"other"
            && !f.made().iter().any(|n| n.contains("unfinished")),
        "{text}"
    );
}

#[test]
fn too_little_room() {
    let f = Folder::new("room");
    // enough for a picture at a time, not for the stack
    let few = files::FLOOR + fujimod_pixel_shift::merge::DNG_BYTES + 1000;
    let (good, text) = f.work(&three(), &paint, &no_stack, few, LOTS);
    assert!(
        !good
            && f.made() == POSITIONS
            && text.contains("Careful: Not enough space for all of it")
            && text.contains(
                "The stack was not put together: Not enough space for putting the stack together: \
                 it takes 3."
            ),
        "{text}"
    );
    let (good, text) = f.work(&three(), &no_merge, &no_stack, LOTS, 500_000_000);
    assert!(
        !good
            && f.made() == POSITIONS
            && text.contains("not enough memory: it takes at least 1.0 GB"),
        "{text}"
    );
    // others fill the disk meanwhile
    let (good, text) = f.work(
        &three(),
        &no_merge,
        &|_, _| Err(io::Error::from(io::ErrorKind::StorageFull).into()),
        LOTS,
        LOTS,
    );
    assert!(!good && text.contains("is full"), "{text}");
}

#[test]
fn a_position_that_fails() {
    let f = Folder::new("fails");
    let (good, text) = f.work(
        &three(),
        &|j, s| {
            if j.files[0].ends_with("DSCF0121.RAF") {
                Err("oops".into())
            } else {
                paint(j, s)
            }
        },
        &no_stack,
        LOTS,
        LOTS,
    );
    assert!(
        !good
            && f.made() == [POSITIONS[0], POSITIONS[2]]
            && text.contains("1 of its positions could not be merged"),
        "{text}"
    );
}

#[test]
fn an_early_end_leaves_nothing() {
    let f = Folder::new("end");
    assert!(
        f.work(&three(), &paint, &stacks::put_together, LOTS, LOTS)
            .0
    );
    std::fs::remove_file(f.file(STACK)).unwrap();
    // in the middle: the file is there under its other name
    let half = |j: &stacks::Job| {
        let file = files::unfinished(&j.out).unwrap();
        std::fs::write(file.part(), "x").unwrap();
        assert_eq!(
            f.made().iter().filter(|n| n.contains("unfinished")).count(),
            1
        );
        file
    };
    let (good, text) = f.work(
        &three(),
        &no_merge,
        &|j, _| {
            let _file = half(j);
            Err("oops".into())
        },
        LOTS,
        LOTS,
    );
    assert!(
        !good && text.contains("not put together: oops.") && f.made() == POSITIONS,
        "{text} {:?}",
        f.made()
    );
    let (good, text) = f.work(
        &three(),
        &no_merge,
        &|j, _| {
            let _file = half(j);
            panic!("oops")
        },
        LOTS,
        LOTS,
    );
    assert!(
        !good && text.contains("an error in the program itself") && f.made() == POSITIONS,
        "{text}"
    );
    // a damaged picture
    let whole = std::fs::read(f.file(POSITIONS[2])).unwrap();
    std::fs::write(f.file(POSITIONS[2]), &whole[..whole.len() / 2]).unwrap();
    let (good, text) = f.work(&three(), &no_merge, &stacks::put_together, LOTS, LOTS);
    assert!(
        !good && f.made() == POSITIONS && text.contains("picture 3 can't be read"),
        "{text}"
    );
}
