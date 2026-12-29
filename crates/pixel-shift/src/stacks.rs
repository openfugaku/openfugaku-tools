//! Focus stacks: sets taken right after one another, the focus going away from
//! the camera in even steps. Which sets are one, and putting their finished
//! pictures together with [`crate::stack`].
//!
//! A stack is taken for one when at least three positions (complete or not)
//! follow each other with nothing between: the camera's numbers go on, the
//! pause is only as long as the camera needs, lens and exposure are the same,
//! the focus is on M and goes away from the camera in even steps. They are even
//! in one of two ways: always the same number of mm, or the same number of
//! steps of the lens motor (the last position may be infinity); then the mm
//! grow with the distance. Every RAF says where the lens was, exactly
//! (`rafinfo::Focus`). Nobody turns a focus ring that evenly and that fast. Two
//! positions could also be two ordinary sets with a new focus in between: then
//! the program only asks, or names --stack.

use crate::findsets::{Found, Miss, Shot, median, number_step, span};
use crate::merge::Failed;
use crate::stack::{self, Options, Picture};
use crate::{Res, problem, system};
use fujimod_multishot::dng::{DngOptions, DngWriter, Packing};
use std::path::PathBuf;
use std::sync::Arc;

pub use crate::stack::MOST;

/// s between two positions, besides the pause between two photos: the lens
/// takes 2 to 4 s to move, and the card may take 5 s.
const PAUSE_S: f64 = 8.;
/// s between two sets that could be a stack made by hand.
const BY_HAND_S: i64 = 120;
/// Steps of the lens motor: smaller ones say nothing.
const LEAST: f64 = 2.;
/// So much may steps differ that are even for the motor.
const ALIKE: f64 = 2.;

#[derive(Clone, Debug)]
pub struct Stack {
    /// The complete ones, nearest first.
    pub positions: Vec<Found>,
    /// What is missing, in whole sentences.
    pub said: Vec<String>,
}

impl Stack {
    /// The set that was taken first.
    pub fn first(&self) -> &Found {
        self.positions
            .iter()
            .min_by_key(|s| (s.photos[0].time, s.photos[0].number))
            .unwrap()
    }
    /// The picture that gives the stack its size, time and EXIF.
    pub fn middle(&self) -> &Shot {
        &self.positions[self.positions.len() / 2].photos[0]
    }
    /// All photos in the order they were taken.
    fn photos(&self) -> Vec<Shot> {
        let mut all: Vec<Shot> = self
            .positions
            .iter()
            .flat_map(|s| s.photos.iter().cloned())
            .collect();
        all.sort_by_key(|p| (p.time, p.number));
        all
    }
    /// DSCF0002..0221
    pub fn span(&self) -> String {
        span(&self.photos())
    }
    /// The DNG's description, in the manner of those of the positions.
    pub fn about(&self) -> String {
        let (all, n) = (self.photos(), self.positions.len());
        format!(
            "focus stack, {n} positions, {} photos, {} to {}",
            all.len(),
            all[0].name,
            all[all.len() - 1].name
        )
    }
    pub fn holds(&self, s: &Found) -> bool {
        self.positions
            .iter()
            .any(|p| Arc::ptr_eq(&p.photos[0], &s.photos[0]))
    }
    /// Nearest and farthest distance in mm, if the files say: the farthest may
    /// be infinity.
    fn range(&self) -> Option<(f64, f64)> {
        let mm = self
            .positions
            .iter()
            .map(|s| mm(&s.photos))
            .collect::<Option<Vec<f64>>>()?;
        let ends = (
            mm.iter().copied().fold(f64::INFINITY, f64::min),
            mm.iter().copied().fold(0., f64::max),
        );
        // no distance in a nearer one, or in none: the lens doesn't tell it
        (ends.0.is_finite() && (ends.1.is_finite() || mm.windows(2).all(|w| w[0] <= w[1])))
            .then_some(ends)
    }
    /// Nothing lies behind the last position.
    pub fn to_infinity(&self) -> bool {
        self.range().is_some_and(|r| r.1.is_infinite())
    }
    /// "11 positions, focused at about 375 to 409 mm from the camera's sensor"
    pub fn kind(&self) -> String {
        format!(
            "{} positions{}",
            self.positions.len(),
            self.range().map_or(String::new(), |(a, b)| distances(a, b))
        )
    }
}

/// ", focused at about 0.38 to 1.2 m from the camera's sensor"
fn distances(near: f64, far: f64) -> String {
    let meters = |mm: f64| {
        let m = mm / 1000.;
        let t = format!(
            "{m:.*}",
            if m < 1. {
                2
            } else if m < 10. {
                1
            } else {
                0
            }
        );
        if t.contains('.') {
            t.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            t
        }
    };
    let (a, b) = if far < 1000. {
        (format!("{near:.0}"), format!("{far:.0}"))
    } else {
        (meters(near), meters(far))
    };
    let unit = if far < 1000. { "mm" } else { "m" };
    match () {
        _ if near == far => String::new(),
        _ if far.is_infinite() => {
            format!(", focused at about {a} m from the camera's sensor to infinity")
        }
        _ if a == b => format!(", focused at about {a} {unit} from the camera's sensor"),
        _ => format!(", focused at about {a} to {b} {unit} from the camera's sensor"),
    }
}

#[derive(Debug, Default)]
pub struct Seen {
    pub stacks: Vec<Stack>,
    /// Sets that could be one, for people to decide.
    pub maybe: Vec<Stack>,
}

/// Position of the lens in all photos of a set (a zoom's trembles a little), if
/// the focus is known.
fn lens(photos: &[Shot]) -> Option<f64> {
    photos
        .iter()
        .map(|p| p.focus.map(|f| f.position as f64))
        .collect::<Option<Vec<_>>>()
        .map(|v| median(&v))
}
/// Distance; infinity where the photos have none although they say where the
/// lens was.
fn mm(photos: &[Shot]) -> Option<f64> {
    photos
        .iter()
        .map(|p| p.focus.map(|f| f.mm.map_or(f64::INFINITY, f64::from)))
        .collect::<Option<Vec<_>>>()
        .map(|v| median(&v))
}
fn manual(photos: &[Shot]) -> bool {
    photos.iter().all(|p| p.focus.is_some_and(|f| f.manual))
}

/// A set, complete or not.
#[derive(Clone, Copy)]
struct Item<'a> {
    photos: &'a [Shot],
    whole: Option<&'a Found>,
    /// Number of its first photo (also a normal one in front), counted on after
    /// 9999.
    from: i64,
}

impl Item<'_> {
    fn front(&self) -> Option<&Shot> {
        self.whole.and_then(|w| w.front.as_ref())
    }
    fn last(&self) -> &Shot {
        &self.photos[self.photos.len() - 1]
    }
    /// How many numbers a position takes.
    fn takes(&self) -> Option<i64> {
        self.whole
            .map(|w| w.photos.len() as i64 + w.front.is_some() as i64)
    }
}

/// All sets in order of time.
fn items<'a>(found: &'a [Found], missed: &'a [Miss]) -> Vec<Item<'a>> {
    let mut v: Vec<Item> = found
        .iter()
        .map(|f| Item {
            photos: &f.photos,
            whole: Some(f),
            from: 0,
        })
        .chain(missed.iter().map(|m| Item {
            photos: &m.photos,
            whole: None,
            from: 0,
        }))
        .collect();
    v.sort_by_key(|i| (i.photos[0].time, i.photos[0].number));
    let mut at = 0;
    for k in 0..v.len() {
        if k > 0 {
            at += number_step(&v[k - 1].photos[0], &v[k].photos[0]) as i64;
        }
        v[k].from = at - v[k].front().is_some() as i64;
    }
    v
}

fn alike(a: &Item, b: &Item) -> bool {
    let (p, q) = (&a.photos[0], &b.photos[0]);
    p.body == q.body
        && p.settings() == q.settings()
        && a.whole
            .zip(b.whole)
            .is_none_or(|(a, b)| a.pattern == b.pattern)
}

/// Which position each one is, counted from the first; None: the numbers don't
/// fit.
fn places(chain: &[Item]) -> Option<Vec<i64>> {
    let anchor = chain.iter().find(|i| i.whole.is_some())?;
    let takes = anchor.takes()?;
    let at = |i: &Item| {
        (i.whole.is_none() || (i.from - anchor.from) % takes == 0 && i.takes() == Some(takes))
            .then(|| (i.from - anchor.from).div_euclid(takes))
    };
    let v = chain.iter().map(at).collect::<Option<Vec<i64>>>()?;
    v.windows(2)
        .all(|w| w[0] < w[1])
        .then(|| v.iter().map(|i| i - v[0]).collect())
}

/// Could these have been taken as one stack?
fn one_press(chain: &[Item]) -> bool {
    let Some(at) = places(chain) else {
        return false;
    };
    let anchor = chain.iter().find(|i| i.whole.is_some()).unwrap();
    let pace = ((anchor.last().time.0 - anchor.photos[0].time.0) as f64 + 1.)
        / (anchor.photos.len() - 1) as f64;
    let in_time = chain.windows(2).zip(at.windows(2)).all(|(c, at)| {
        let first = c[1].front().unwrap_or(&c[1].photos[0]);
        let s = (first.time.0 - c[0].last().time.0) as f64;
        s <= number_step(c[0].last(), first) as f64 * pace + (at[1] - at[0]) as f64 * PAUSE_S
    });
    let Some(focus) = chain
        .iter()
        .map(|i| lens(i.photos))
        .collect::<Option<Vec<f64>>>()
    else {
        return false;
    };
    let Some(far) = chain
        .iter()
        .map(|i| mm(i.photos))
        .collect::<Option<Vec<f64>>>()
    else {
        return false;
    };
    in_time
        && chain.windows(2).all(|c| alike(&c[0], &c[1]))
        && chain.iter().all(|i| manual(i.photos))
        && even(&at, &focus, &far)
}

/// Does the focus go away from the camera in even steps, for the distance or
/// for the motor?
fn even(at: &[i64], lens: &[f64], mm: &[f64]) -> bool {
    even_mm(at, lens, mm) || even_units(at, lens, mm)
}

/// Always the same number of steps of the motor. The distance may end at
/// infinity, but has to begin before it: a lens that never tells it is none of
/// those we know.
fn even_units(at: &[i64], lens: &[f64], mm: &[f64]) -> bool {
    // between the two there has to be a step that fits all, also over positions
    // that are missing
    let (mut least, mut most) = (LEAST, f64::INFINITY);
    for k in 1..at.len() {
        let (far, n) = (lens[k - 1] - lens[k], (at[k] - at[k - 1]) as f64);
        if far < LEAST * n {
            return false;
        }
        (least, most) = (
            least.max((far - ALIKE / 2.) / n),
            most.min((far + ALIKE / 2.) / n),
        );
    }
    least <= most && mm[0].is_finite() && mm.windows(2).all(|w| w[1] >= w[0])
}

/// Always the same number of mm.
fn even_mm(at: &[i64], lens: &[f64], mm: &[f64]) -> bool {
    let n = at.len();
    if !mm.iter().all(|m| m.is_finite()) {
        return false;
    }
    let steps: Vec<f64> = (1..n)
        .map(|k| (lens[k - 1] - lens[k]) / (at[k] - at[k - 1]) as f64)
        .collect();
    let one = (mm[n - 1] - mm[0]) / at[n - 1] as f64;
    // in steps of the motor they get smaller with the distance, as 1 / distance
    // from the lens does (which is at least 0.4 of that from the sensor).
    // Lenses differ a little from that.
    let slower = |k: usize| 0.4 * mm[k] / (0.4 * mm[k] + 2. * one);
    if steps.iter().any(|s| *s < LEAST)
        || (1..n - 1).any(|k| {
            steps[k] > 1.15 * steps[k - 1] + 2.
                || steps[k] < 0.8 * slower(k - 1) * steps[k - 1] - 2.
        })
    {
        return false;
    }
    // whole mm, and the lens stands on whole steps
    let step = (1..n)
        .map(|k| (mm[k] - mm[k - 1]) / (lens[k - 1] - lens[k]))
        .fold(0., f64::max);
    let line = |k: usize| mm[0] + (mm[n - 1] - mm[0]) * at[k] as f64 / at[n - 1] as f64;
    mm.windows(2).all(|w| w[1] >= w[0])
        && (0..n).all(|k| (mm[k] - line(k)).abs() <= 1. + 1.5 * step)
}

fn stack_of(chain: &[Item]) -> Stack {
    let at = places(chain).unwrap_or_default();
    let mut said = vec![];
    let without = "The others are put together; what is sharp only there will be blurred.";
    for (k, i) in chain.iter().enumerate() {
        if k > 0 && at[k] > at[k - 1] + 1 {
            let (a, b) = (at[k - 1] + 2, at[k]);
            said.push(if a == b {
                format!("Position {a} is not here. {without}")
            } else {
                format!("Positions {a} to {b} are not here. {without}")
            });
        }
        if i.whole.is_none() {
            said.push(format!(
                "Position {} is not complete ({}). {without}",
                at[k] + 1,
                span(i.photos)
            ));
        }
    }
    Stack {
        positions: chain.iter().filter_map(|i| i.whole.cloned()).collect(),
        said,
    }
}

/// The stacks among the sets.
pub fn recognize(found: &[Found], missed: &[Miss]) -> Seen {
    let items = items(found, missed);
    let mut chains: Vec<Vec<Item>> = vec![vec![]];
    for i in &items {
        let last = chains.last_mut().unwrap();
        let longer = [&last[..], &[*i]].concat();
        if last.is_empty() || longer.len() <= MOST && one_press(&longer) {
            *last = longer;
        } else if last.len() == 2 && one_press(&longer[1..]) {
            // the first one was something else
            *last = longer[1..].to_vec();
        } else {
            chains.push(vec![*i]);
        }
    }
    let complete = |c: &[Item]| c.iter().filter(|i| i.whole.is_some()).count();
    chains.retain(|c| c.len() >= 3 && complete(c) >= 2);
    let mut seen = Seen {
        stacks: chains.iter().map(|c| stack_of(c)).collect(),
        maybe: vec![],
    };

    // what is left: sets next to each other whose focus goes one way
    let mut group: Vec<Item> = vec![];
    let mut done = |g: &mut Vec<Item>| {
        if (2..=MOST).contains(&g.len()) {
            seen.maybe.push(by_focus(
                g.iter().filter_map(|i| i.whole.cloned()).collect(),
            ));
        }
        g.clear();
    };
    for i in &items {
        if i.whole.is_none()
            || chains
                .iter()
                .flatten()
                .any(|c| Arc::ptr_eq(&c.photos[0], &i.photos[0]))
        {
            done(&mut group);
            continue;
        }
        if let Some(l) = group.last() {
            let first = i.front().unwrap_or(&i.photos[0]);
            let next = number_step(l.last(), first) == 1
                && first.time.0 - l.last().time.0 <= BY_HAND_S
                && alike(l, i);
            let way = |a: &Item, b: &Item| {
                lens(a.photos).zip(lens(b.photos)).map(|(a, b)| {
                    if (b - a).abs() < LEAST {
                        0.
                    } else {
                        (b - a).signum()
                    }
                })
            };
            let (now, before) = (
                way(l, i),
                (group.len() > 1)
                    .then(|| way(&group[group.len() - 2], l))
                    .flatten(),
            );
            if !next || now == Some(0.) || now.zip(before).is_some_and(|(a, b)| a != b) {
                done(&mut group);
            }
        }
        group.push(*i);
    }
    done(&mut group);
    seen
}

/// Nearest first, if the photos say how they were focused.
fn by_focus(mut sets: Vec<Found>) -> Stack {
    sets.sort_by_key(|s| (s.photos[0].time, s.photos[0].number));
    if sets.iter().all(|s| lens(&s.photos).is_some()) {
        sets.sort_by(|a, b| {
            lens(&b.photos)
                .unwrap()
                .total_cmp(&lens(&a.photos).unwrap())
        });
    }
    Stack {
        positions: sets,
        said: vec![],
    }
}

/// --stack: all complete sets, whatever they look like.
pub fn all(found: &[Found]) -> Res<Stack> {
    if !(2..=MOST).contains(&found.len()) {
        return problem!(
            "--stack puts 2 to {MOST} complete sets together, and {} {} here. Name only the \
             photos of one stack.",
            found.len(),
            if found.len() == 1 { "is" } else { "are" }
        );
    }
    if let Some(s) = found
        .iter()
        .find(|s| s.photos[0].body != found[0].photos[0].body)
    {
        return problem!(
            "--stack: {} and {} were not taken with the same camera, lens and zoom, so they can't \
             be one stack. Name only the photos of one stack.",
            span(&found[0].photos),
            span(&s.photos)
        );
    }
    let mut s = by_focus(found.to_vec());
    if found
        .iter()
        .any(|f| f.photos[0].settings() != found[0].photos[0].settings())
    {
        s.said.push(
            "Careful: the sets were not exposed alike, so the picture may get uneven.".into(),
        );
    }
    Ok(s)
}

/// s for n positions, 3 processor cores.
pub fn time(n: usize) -> f64 {
    20. + 45. * n as f64
}

/// Space for n positions while they are put together, besides the picture
/// itself.
pub fn scratch(n: usize) -> u64 {
    crate::stack::scratch_bytes(n, [12480, 8320]) / 50 * 51
}

/// What `stack` is told to use at most, what the program takes besides that
/// (measured: 2.04 GB in all), and the least that has to be free.
pub const MEMORY: u64 = 1_800_000_000;
pub const AROUND: u64 = 250_000_000;
pub const LEAST_MEMORY: u64 = 1_000_000_000;

/// Rows per tile of the DNG.
const ROWS: usize = 64;

pub struct Job {
    /// The finished pictures, nearest first, and what to call them.
    pub files: Vec<PathBuf>,
    pub names: Vec<String>,
    /// What the DNG says about itself.
    pub about: String,
    /// The last one is focused at infinity.
    pub to_infinity: bool,
    pub out: PathBuf,
    /// Folder for the files it needs while it works; they have no names.
    pub scratch: PathBuf,
    pub threads: usize,
    pub memory: u64,
}

/// Returns what is worth a look. say: how much is done.
pub type Stacker<'a> =
    dyn Fn(&Job, &(dyn Fn(f64) + Sync)) -> Result<Vec<String>, Failed> + Sync + 'a;

pub fn put_together(j: &Job, say: &(dyn Fn(f64) + Sync)) -> Result<Vec<String>, Failed> {
    let mut pictures = j
        .files
        .iter()
        .map(|f| stack::open(f))
        .collect::<Result<Vec<_>, _>>()?;
    let size = pictures[0].size();
    // time, color and lens are those of the position in the middle
    let tags = DngOptions {
        packing: Packing::Lossless,
        complete_first: Some(system::mark()),
        description: Some(j.about.clone()),
        ..Default::default()
    };
    let mut dng = DngWriter::create_like(&j.out, &pictures[pictures.len() / 2], ROWS, &tags)?;
    let mut readers: Vec<&mut dyn Picture> = pictures.iter_mut().map(|p| p as _).collect();
    let options = Options {
        threads: j.threads,
        memory: j.memory,
        ..Options::new(&j.scratch)
    };
    let last = j.files.len() as f32 - 1.;
    // pixels with clear detail: all, sharpest in the first picture, in the last
    let mut sharp = [0u64; 3];
    let found = crate::stack::stack(&mut readers, &options, &|done, _| say(done), &mut |s| {
        for (d, _) in s.depth.iter().zip(s.sure).filter(|(_, s)| **s > 0.5) {
            sharp[0] += 1;
            sharp[1] += (*d < 0.25) as u64;
            sharp[2] += (*d > last - 0.25) as u64;
        }
        dng.add(s.px)
    })?;
    dng.finish()?;
    // where the middle of the picture lies in every position
    let middle = size.map(|n| (n as f64 - 1.) / 2.);
    let at: Vec<[f64; 2]> = found
        .maps
        .iter()
        .map(|m| [0, 1].map(|r| m[r][0] * middle[0] + m[r][1] * middle[1] + m[r][2]))
        .collect();
    Ok(notes(sharp, &at, &j.names, j.to_infinity))
}

/// Largest shift between two positions that the lens makes by itself, px.
const BUMP: f64 = 6.;
/// So much of the sharp detail at one end means that the stack ends in the
/// middle of something.
const CUT_OFF: f64 = 0.03;

fn notes(sharp: [u64; 3], at: &[[f64; 2]], names: &[String], to_infinity: bool) -> Vec<String> {
    let mut out = vec![];
    let part = |k: usize| sharp[k] as f64 / sharp[0].max(1) as f64;
    for (k, which, side, name) in [
        (1, "first", "nearer to", &names[0]),
        (2, "last", "further from", &names[names.len() - 1]),
    ] {
        // nothing is further away than infinity
        if part(k) > CUT_OFF && !(k == 2 && to_infinity) {
            out.push(format!(
                "{:.0} % of the sharp detail comes from the {which} position ({name}), so things \
                 {side} the camera may be blurred",
                100. * part(k)
            ));
        }
    }
    let far = |k: &usize| (at[k + 1][0] - at[*k][0]).hypot(at[k + 1][1] - at[*k][1]);
    if let Some(k) = (0..at.len() - 1)
        .max_by(|a, b| far(a).total_cmp(&far(b)))
        .filter(|k| far(k) > BUMP)
    {
        out.push(format!(
            "the camera moved by {:.0} px between {} and {} (that is evened out)",
            far(&k),
            names[k],
            names[k + 1]
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn even_steps() {
        // 3.5 mm each
        let lens = [
            2309., 2280., 2251., 2223., 2196., 2168., 2141., 2116., 2092., 2069., 2046.,
        ];
        let mm = [
            375., 378., 381., 385., 388., 392., 395., 399., 402., 406., 409.,
        ];
        let at: Vec<i64> = (0..11).collect();
        assert!(even(&at, &lens, &mm));
        assert!((0..9).all(|i| even(&[0, 1, 2], &lens[i..i + 3], &mm[i..i + 3])));
        // one left out
        let (l, m) = ([lens[0], lens[1], lens[3]], [mm[0], mm[1], mm[3]]);
        assert!(even(&[0, 1, 3], &l, &m) && !even(&[0, 1, 2], &l, &m));
        // 0.4 mm: the distance in whole mm says little, the lens enough
        assert!(
            even(
                &[0, 1, 2, 3],
                &[2309., 2306., 2302., 2299.],
                &[375., 375., 376., 376.]
            ) && !even(&[0, 1, 2], &[2309., 2306., 2290.], &[375., 375., 377.])
        );
        // the same focus, coming nearer, uneven
        assert!(
            !even(&[0, 1, 2], &[2309.; 3], &[375.; 3])
                && !even(&[0, 1, 2], &[2251., 2280., 2309.], &[381., 378., 375.])
        );
        assert!(
            !even(&[0, 1, 2], &[2309., 2280., 2270.], &[375., 378., 379.])
                && !even(&[0, 1, 2], &[2309., 2280., 2200.], &[375., 378., 387.])
        );
    }

    #[test]
    fn even_steps_of_the_motor() {
        let fits =
            |lens: &[f64], mm: &[f64]| even(&(0..lens.len() as i64).collect::<Vec<_>>(), lens, mm);
        const NO: f64 = f64::INFINITY;
        // XF50: 0.38 m to 2.3 m, every step 400
        let (lens, mm) = (
            [2249., 1849., 1449., 1049., 649.],
            [382., 442., 541., 690., 1080.],
        );
        assert!(fits(&lens, &mm) && !even_mm(&[0, 1, 2, 3, 4], &lens, &mm));
        // it ends at infinity, or goes on there
        assert!(
            fits(&[700., 450., 200., -50.], &[1010., 1500., 3000., NO])
                && fits(
                    &[200., 100., 0., -100., -200.],
                    &[3000., 5000., 15000., NO, NO]
                )
        );
        // but it doesn't come back from there, or begin there
        assert!(
            !fits(&[700., 450., 200., -50.], &[1010., 1500., NO, 3000.])
                && !fits(&[0., -100., -200.], &[NO; 3])
                && !fits(&[2300., 2200., 2100.], &[NO; 3])
        );
        // the distance falls; the lens comes nearer
        assert!(
            !fits(&[700., 600., 500.], &[1010., 1200., 1190.])
                && !fits(&[500., 600., 700.], &[1300., 1150., 1010.])
        );
        // 2 more or less is even, 3 not, also in the last step
        let far = [1010., 1200., 1500., NO];
        assert!(
            fits(&[700., 600., 498., 398.], &far)
                && !fits(&[700., 600., 497., 397.], &far)
                && !fits(&[700., 600., 500., 397.], &far)
                && !fits(&[700., 600., 500., 420.], &far)
        );
        // two are missing: 3 steps in one
        assert!(
            even(&[0, 1, 4], &[700., 600., 300.], &[1010., 1200., NO])
                && !even(&[0, 1, 4], &[700., 600., 290.], &[1010., 1200., NO])
                && !even(&[0, 1, 2], &[700., 600., 300.], &[1010., 1200., NO])
        );
        // the lens didn't move
        assert!(
            !fits(&[700.; 3], &[1010.; 3]) && !fits(&[700., 699., 698.], &[1010., 1011., 1012.])
        );
    }

    #[test]
    fn distances_in_words() {
        let is = |a: f64, b: f64, t: &str| {
            assert_eq!(distances(a, b), format!(", focused at about {t}"))
        };
        is(375., 409., "375 to 409 mm from the camera's sensor");
        is(384., 999., "384 to 999 mm from the camera's sensor");
        is(384., 1000., "0.38 to 1 m from the camera's sensor");
        is(400., 2345., "0.4 to 2.3 m from the camera's sensor");
        is(9960., 120400., "10 to 120 m from the camera's sensor");
        is(1210., 1220., "1.2 m from the camera's sensor");
        is(
            400.,
            f64::INFINITY,
            "0.4 m from the camera's sensor to infinity",
        );
        is(
            12000.,
            f64::INFINITY,
            "12 m from the camera's sensor to infinity",
        );
        assert_eq!(distances(375., 375.), "");
    }

    #[test]
    fn worth_a_look() {
        let names = ["a", "b", "c"].map(String::from);
        assert!(
            notes(
                [1000, 20, 0],
                &[[0., 0.], [1., 0.], [1., 1.]],
                &names,
                false
            )
            .is_empty()
        );
        let n = notes(
            [1000, 40, 300],
            &[[0., 0.], [1., 0.], [1., 9.]],
            &names,
            false,
        );
        assert!(
            n.len() == 3
                && n[0].starts_with("4 % ")
                && n[1].starts_with("30 % ")
                && n[2].contains("9 px between b and c"),
            "{n:?}"
        );
        // all of the far things are sharp in the last position: as it should be
        let n = notes([1000, 40, 300], &[[0., 0.]; 3], &names, true);
        assert!(
            n.len() == 1 && n[0].contains("nearer to the camera"),
            "{n:?}"
        );
    }
}
