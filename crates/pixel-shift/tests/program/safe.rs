//! What could lose or damage something: a full disk, a drive that goes away,
//! damaged photos, no right to write, pictures that exist already.

use fujimod_multishot::exif::{Value, block};
use fujimod_multishot::unfinished::Unfinished;
use fujimod_pixel_shift::files::{self, check_folder};
use fujimod_pixel_shift::findsets::{Found, Shot};
use fujimod_pixel_shift::merge::{Failed, Solver, Work, titles};
use fujimod_pixel_shift::rafinfo::{Body, DAMAGED, Photo, Time, read};
use fujimod_pixel_shift::shifts;
use fujimod_pixel_shift::solve::job::Job;
use fujimod_pixel_shift::system;
use fujimod_pixel_shift::talk::Talk;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let p =
            std::env::temp_dir().join(format!("pixel-shift test é {name} {}", std::process::id()));
        std::fs::create_dir_all(p.join("photos")).unwrap();
        Self(p)
    }
    fn set(&self) -> Found {
        let photos: Vec<Shot> = (0..8)
            .map(|i| {
                let path = self.0.join(format!("photos/DSCF{:04}.RAF", 1 + i));
                std::fs::write(&path, vec![i as u8; 100]).unwrap();
                let time = Time::read("2026:01:31 21:00:00").unwrap();
                Arc::new(Photo {
                    path,
                    name: format!("DSCF{:04}", 1 + i),
                    number: 1 + i,
                    time,
                    exposure: 0.25,
                    fnumber: 5.6,
                    iso: 200,
                    body: Body::default(),
                    focus: None,
                    turned: 1,
                    look: Mutex::new(None),
                })
            })
            .collect();
        Found {
            photos,
            pattern: 1,
            front: None,
            warnings: vec![],
            partial: false,
        }
    }
    /// Everything in the output folder, also hidden files.
    fn made(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.0.join("out"))
            .into_iter()
            .flatten()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }
    fn merge(&self, solver: &Solver, free: u64) -> (bool, String) {
        self.merge_with_log(solver, free, None)
    }
    fn merge_with_log(&self, solver: &Solver, free: u64, log: Option<PathBuf>) -> (bool, String) {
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
        let w = Work {
            out: self.0.join("out"),
            jpeg: false,
            keep_raws: false,
            threads: 1,
            log,
            talk: &talk,
            solver,
            stacker: &|_, _| panic!("no stack here"),
            free_space: &|_| Ok(free),
            free_memory: &|| None,
        };
        let good = w.work(&[self.set()], &[]);
        let text = String::from_utf8(text.0.lock().unwrap().clone()).unwrap();
        (good, text)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const LOTS: u64 = 1 << 40;

fn paint(j: &Job, _: &(dyn Fn(String) + Sync)) -> Result<(), Failed> {
    Ok(std::fs::write(&j.out, [7; 5000])?)
}

/// As the solver in the middle of its work: the file it is writing is there,
/// under its other name, for as long as this is.
fn half(j: &Job) -> Unfinished {
    let file = files::unfinished(&j.out).unwrap();
    std::fs::write(file.part(), [7; 5000]).unwrap();
    file
}

/// Every merge of a run is in the log, and a file that is there is refused.
#[test]
fn a_log_keeps_everything() {
    use fujimod_pixel_shift::cli::Options;
    let f = Folder::new("log");
    let log = f.0.join("log.txt");
    let read = || {
        let args = ["--log", log.to_str().unwrap(), "photos"].map(Into::into);
        Options::read(args.into_iter(), None).map(|o| o.log)
    };
    assert_eq!(read().ok().unwrap(), Some(log.clone()));
    for step in ["one", "two"] {
        let solver: &Solver = &|_, say| {
            say(step.into());
            Err("no picture".into())
        };
        f.merge_with_log(solver, LOTS, Some(log.clone()));
    }
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(
        text.contains(" s  one\n") && text.contains(" s  two\n"),
        "{text}"
    );
    assert!(read().err().unwrap().0.contains("exists already"));
    assert_eq!(std::fs::read_to_string(&log).unwrap(), text);
}

#[test]
fn a_full_disk() {
    let f = Folder::new("full");
    let (good, text) = f.merge(&|_, _| panic!("must not start"), files::FLOOR + 1000);
    assert!(
        !good && text.contains("Not enough space for the picture") && f.made().is_empty(),
        "{text}"
    );
    // others fill it meanwhile
    let (good, text) = f.merge(
        &|j, _| {
            let _file = half(j);
            Err(io::Error::from(io::ErrorKind::StorageFull).into())
        },
        LOTS,
    );
    assert!(
        !good && text.contains("is full") && f.made().is_empty(),
        "{text} {:?}",
        f.made()
    );
}

#[test]
fn a_drive_that_goes_away() {
    let f = Folder::new("gone");
    let out = f.0.join("out");
    let (good, text) = f.merge(
        &|j, _| {
            let _file = half(j);
            std::fs::remove_dir_all(j.out.parent().unwrap()).unwrap();
            Err(io::Error::other("Device not configured").into())
        },
        LOTS,
    );
    assert!(
        !good && text.contains("Was the drive pulled out?") && !out.exists(),
        "{text}"
    );
    // the photos' drive
    let (good, text) = f.merge(
        &|j, _| {
            let _file = half(j);
            std::fs::remove_file(&j.files[3])?;
            Err(io::Error::other("Device not configured").into())
        },
        LOTS,
    );
    assert!(
        !good && text.contains("DSCF0004.RAF can't be read any more") && f.made().is_empty(),
        "{text}"
    );
    // what was on the drive when it went is removed when it is back; other
    // files stay, those of a program that still runs, and those of another
    // computer, of whose programs nothing is known
    let (host, me) = (system::host().unwrap(), std::process::id());
    let mut stay = [
        format!(".b.dng.{host}.{me}.unfinished"),
        ".b.dng.another-computer.999999999.unfinished".into(),
        ".b.dng.999999999.unfinished".into(),
        format!(".notes.txt.{host}.999999999.unfinished"),
        format!("b.dng.{host}.999999999.unfinished"),
        "a.dng".into(),
    ];
    stay.sort();
    let go =
        ["a.dng", "a.b.jpg", "DSCF0001.RAF"].map(|n| format!(".{n}.{host}.999999999.unfinished"));
    for n in stay.iter().chain(&go) {
        std::fs::write(out.join(n), "x").unwrap();
    }
    files::sweep(&out);
    assert_eq!(f.made(), stay);
}

#[test]
fn what_the_solver_noticed_is_shown() {
    let f = Folder::new("look");
    let (good, text) = f.merge(
        &|j, say| {
            say("left out 3".into());
            say(format!(
                "{}light changed at 8448, 5244",
                fujimod_pixel_shift::solve::job::LOOK
            ));
            paint(j, say)
        },
        LOTS,
    );
    assert!(
        good && text.contains("  Look at: light changed at 8448, 5244.")
            && !text.contains("Nothing looked wrong"),
        "{text}"
    );
}

#[test]
fn an_error_in_the_program_leaves_nothing() {
    let f = Folder::new("error");
    let (good, text) = f.merge(
        &|j, _| {
            let _file = half(j);
            panic!("oops")
        },
        LOTS,
    );
    assert!(
        !good && text.contains("an error in the program itself") && f.made().is_empty(),
        "{text}"
    );
}

#[test]
fn nothing_is_overwritten() {
    let f = Folder::new("there");
    let (good, text) = f.merge(&paint, LOTS);
    assert!(good && f.made() == ["2026-01-31 DSCF0001.dng"], "{text}");
    let dng = f.0.join("out/2026-01-31 DSCF0001.dng");
    std::fs::write(&dng, "mine").unwrap();
    let (good, text) = f.merge(&|_, _| panic!("must not start"), LOTS);
    assert!(
        good && text.contains("is there already") && std::fs::read(&dng).unwrap() == b"mine",
        "{text}"
    );
    // it appears while the merge runs
    std::fs::remove_file(&dng).unwrap();
    let (good, text) = f.merge(
        &|j, s| {
            let file = half(j);
            std::fs::write(&j.out, "other")?;
            s("done".into());
            Ok(file.done()?)
        },
        LOTS,
    );
    assert!(!good && text.contains("exists already"), "{text}");
    assert!(std::fs::read(&dng).unwrap() == b"other" && f.made().len() == 1);
    assert!((0..8).all(|i| {
        std::fs::read(f.0.join(format!("photos/DSCF{:04}.RAF", 1 + i))).unwrap() == [i as u8; 100]
    }));
}

#[cfg(unix)]
#[test]
fn no_right_to_write() {
    use std::os::unix::fs::PermissionsExt;
    let f = Folder::new("rights");
    let locked = f.0.join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    let e = check_folder(&locked.join("Pixel Shift")).unwrap_err().0;
    assert!(
        e.starts_with("Nothing can be written to ") && e.contains("--out"),
        "{e}"
    );
    assert!(check_folder(&f.0.join("new/Pixel Shift")).is_ok() && !f.0.join("new").exists());
    assert!(
        check_folder(Path::new("/Volumes/no such drive/x"))
            .unwrap_err()
            .0
            .starts_with("The drive no such drive is not connected")
    );
}

#[test]
fn damaged_photos() {
    let f = Folder::new("damaged");
    let p = f.0.join("DSCF0001.RAF");
    let mut raf = b"FUJIFILMCCD-RAW 0201FF159505X-T4".to_vec();
    raf.resize(300, 0);
    for bytes in [&raf[..], &raf[..50], b""] {
        std::fs::write(&p, bytes).unwrap();
        assert_eq!(read(&p).unwrap_err(), DAMAGED);
        assert_eq!(shifts::look(&p).unwrap_err(), DAMAGED);
    }
}

/// A DNG that has a set's name already is the set's picture only if it was
/// taken at the same time, also if another program wrote it. Otherwise the set
/// would never be merged.
#[test]
fn a_picture_of_something_else_with_the_name() {
    let f = Folder::new("else");
    let (out, base) = (f.0.join("out"), "2026-01-31 DSCF0001");
    std::fs::create_dir_all(&out).unwrap();
    let other = out.join(format!("{base}.dng"));
    // a photo as it comes from the sensor, which `DngReader` doesn't take
    let first = [(262, Value::Short(vec![32803]))];
    for (time, name) in [
        ("2026:01:31 21:00:00", base.to_string()),
        ("2026:01:31 09:30:00", format!("{base} (2)")),
    ] {
        let exif = [(0x9003, Value::Ascii(time.into()))];
        std::fs::write(&other, block(&first, &exif, &[])).unwrap();
        assert_eq!(titles(&[f.set()], &out), [name], "{time}");
    }
    let before = std::fs::read(&other).unwrap();
    let (good, text) = f.merge(&paint, LOTS);
    assert!(
        good && f.made() == [format!("{base} (2).dng"), format!("{base}.dng")],
        "{text}"
    );
    assert_eq!(std::fs::read(&other).unwrap(), before);
}

#[test]
fn names_of_computers_stay_different() {
    assert_eq!(system::plain("My-Mac2.local"), "My-Mac2");
    assert_eq!(system::plain("B\u{fc}ro pc.home"), "B_fc_ro_20_pc");
    let names = ["B\u{fc}ro", "B\u{e4}ro", "B-ro", "B_ro", "B_fc_ro"].map(system::plain);
    for (i, n) in names.iter().enumerate() {
        assert!(!n.contains('.') && !names[..i].contains(n), "{names:?}");
    }
}
