//! Which photos are pixel-shift sets? Only logic: the photos' own data and a
//! function that measures how far the picture moved between two of them.
//!
//! 1. `runs`: photos of one camera and lens, taken one after the other with
//!    consecutive numbers. Everything else can't be a set.
//! 2. `find`: in a run, the measured steps from photo to photo are laid over
//!    the commanded steps of each known pattern, at every possible start.
//!    Photos are placed by their file number, so a missing photo leaves a hole
//!    and doesn't move the rest.
//! 3. The best place wins. All photos there and all where they should be: a
//!    set. Otherwise a miss with the reasons. Then the same again with the
//!    photos left and right of it.

use crate::rafinfo::Photo;
use crate::shifts::{COLS, Move, ROWS};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

pub type Shot = Arc<Photo>;

/// Commanded places of the sensor, px.
pub const PATTERNS: [(&str, &[[f64; 2]]); 2] = [
    (
        "full20",
        &[
            [0.0, 0.0],
            [0.0, -0.5],
            [0.0, -1.0],
            [0.5, -1.0],
            [0.5, -0.5],
            [0.5, 0.0],
            [1.0, 0.0],
            [1.5, 0.0],
            [1.5, 0.5],
            [1.0, 0.5],
            [0.5, 0.5],
            [0.5, 1.0],
            [0.5, 1.5],
            [0.0, 1.5],
            [0.0, 1.0],
            [0.0, 0.5],
            [-0.5, 0.5],
            [-1.0, 0.5],
            [-1.0, 0.0],
            [-0.5, 0.0],
        ],
    ),
    (
        "mixed8",
        &[
            [0.0, 0.0],
            [1.0, -0.5],
            [1.5, 0.5],
            [1.0, 1.5],
            [0.5, 0.5],
            [-0.5, 1.0],
            [-1.0, 0.0],
            [-0.5, -1.0],
        ],
    ),
];
/// Photos of a stopped set that are worth merging.
pub const FEWEST: usize = 6;
/// Longest time between two photos of a set, besides three exposure times
/// (longest seen: 10 s).
const WAIT_S: f64 = 20.;
/// More photos than that in one second are a burst: the fastest sets take 0.6 s
/// per photo (the RAF's time has whole seconds).
const BURST: usize = 3;
/// So many numbers may be missing in one place.
const HOLE: u32 = 8;
/// px: a step that is this close to the commanded one is right (steps are 0.5
/// px and longer).
const NEAR: f64 = 0.3;
/// px: more than that between two photos is a bump; the merge itself evens out
/// smaller movements.
const JUMP: f64 = 1.5;
/// The normal photo in front is this close to the first shifted one: px, and
/// seconds besides three exposure times.
const NEXT_TO: f64 = 15.;
const FRONT_S: f64 = 15.;
/// Contrast of the finest detail against the set's median.
const SHARP: f64 = 0.88;
/// Brightest photo of a set against its darkest, when the exposure changed: so
/// far the merge is shown to lose nothing (README, "Sets with a changing
/// exposure").
const APART: f64 = 1.6;

/// After 9999 comes 0001.
pub fn number_step(a: &Photo, b: &Photo) -> u32 {
    match (b.number as i64 - a.number as i64).rem_euclid(9999) {
        0 => 9999,
        n => n as u32,
    }
}

fn follows(a: &Photo, b: &Photo) -> bool {
    let (n, s) = (number_step(a, b), (b.time.0 - a.time.0) as f64);
    // automatic exposure may differ a little: a reason in the miss, or a
    // warning
    let close = a
        .settings()
        .iter()
        .zip(b.settings())
        .zip([1., 0.5, 1.])
        .all(|((u, v), k)| (u.max(1e-9) / v.max(1e-9)).log2().abs() <= k);
    n <= HOLE + 1 && s >= 0. && s <= n as f64 * (WAIT_S + 3. * a.exposure.max(b.exposure)) && close
}

/// At least FEWEST photos that could be a set by their numbers, times and
/// settings.
pub fn runs(photos: &[Shot]) -> Vec<Vec<Shot>> {
    let mut bodies: Vec<(&Photo, BTreeMap<_, Shot>)> = vec![];
    for p in photos {
        let i = bodies
            .iter()
            .position(|b| b.0.body == p.body)
            .unwrap_or_else(|| {
                bodies.push((p, BTreeMap::new()));
                bodies.len() - 1
            });
        // the same photo given twice counts once
        bodies[i]
            .1
            .entry((p.time, p.number))
            .or_insert_with(|| p.clone());
    }
    let mut out: Vec<Vec<Shot>> = vec![];
    for (_, same) in bodies {
        let mut run: Vec<Shot> = vec![];
        for p in same.into_values() {
            if run.last().is_some_and(|l| {
                !follows(l, &p) || run.len() >= BURST && run[run.len() - BURST].time == p.time
            }) {
                out.push(std::mem::take(&mut run));
            }
            run.push(p);
        }
        out.push(run);
    }
    out.retain(|r| r.len() >= FEWEST);
    out.sort_by_key(|r| (r[0].time, r[0].number));
    out
}

#[derive(Clone, Debug)]
pub struct Found {
    /// The shifted ones; the first is the reference of the merge.
    pub photos: Vec<Shot>,
    /// Place in PATTERNS.
    pub pattern: usize,
    /// The normal photo before them.
    pub front: Option<Shot>,
    pub warnings: Vec<String>,
    pub partial: bool,
}

impl Found {
    /// How many photos the pattern has.
    pub fn whole(&self) -> usize {
        PATTERNS[self.pattern].1.len()
    }
    pub fn kind(&self) -> String {
        let n = self.whole();
        let front = self.front.as_ref().map_or(String::new(), |f| {
            format!(", normal photo in front ({})", f.name)
        });
        (if self.partial {
            format!("{} of {n} shifted photos", self.photos.len())
        } else {
            format!("{n} shifted photos")
        }) + &front
    }
}

#[derive(Clone, Debug)]
pub struct Miss {
    pub photos: Vec<Shot>,
    pub reasons: Vec<String>,
    /// A partial Found, when at least FEWEST photos go together.
    pub usable: Option<Found>,
}

/// DSCF0002..0009
pub fn span(photos: &[Shot]) -> String {
    let (a, b) = (&photos[0].name, &photos[photos.len() - 1].name);
    let cut = |s: &str| s.char_indices().rev().nth(3).map_or(0, |c| c.0);
    let (i, j) = (cut(a), cut(b));
    if a == b {
        a.clone()
    } else {
        format!("{a}..{}", if a[..i] == b[..j] { &b[j..] } else { b })
    }
}

#[derive(Clone, Copy, Debug)]
struct Fit {
    pattern: usize,
    /// Number of the pattern's first photo, counted as in `at`.
    start: i64,
    /// Photos first..=last of the stretch.
    first: usize,
    last: usize,
    /// Steps that are as commanded.
    right: usize,
}

type Step = Option<[f64; 2]>;

impl Fit {
    fn places(&self) -> &'static [[f64; 2]] {
        PATTERNS[self.pattern].1
    }
    fn complete(&self, at: &[i64]) -> bool {
        let n = self.places().len();
        at[self.first] == self.start
            && self.last - self.first + 1 == n
            && at[self.last] - self.start + 1 == n as i64
    }
    /// How far step i is from the commanded one; None: not measurable.
    fn off(&self, at: &[i64], steps: &[Step], i: usize) -> Option<f64> {
        let p = self.places();
        let (a, b) = (
            p[(at[i] - self.start) as usize],
            p[(at[i + 1] - self.start) as usize],
        );
        steps[i].map(|s| (s[0] - (b[0] - a[0])).hypot(s[1] - (b[1] - a[1])))
    }
}

/// The best place of a pattern on photos lo..=hi; at: their numbers without
/// wrap, steps[i]: movement from photo i to i + 1.
fn best_fit(at: &[i64], steps: &[Step], lo: usize, hi: usize) -> Option<Fit> {
    let mut best: Option<((bool, f64, bool), Fit)> = None;
    for (pattern, (_, places)) in PATTERNS.iter().enumerate() {
        let n = places.len() as i64;
        for start in at[lo] - n + 2..at[hi] {
            let mut i = (lo..=hi).find(|&k| at[k] >= start).unwrap();
            let mut f = Fit {
                pattern,
                start,
                first: i,
                last: i,
                right: 0,
            };
            let mut total = 0.;
            while i < hi && at[i + 1] < start + n {
                let e = f.off(at, steps, i);
                let ok = e.is_some_and(|e| e < NEAR);
                if total <= 0. {
                    (total, f.right, f.first) = (0., 0, i);
                }
                total += if ok {
                    1.
                } else if e.is_none() {
                    -0.1
                } else {
                    -1.5
                };
                f.right += ok as usize;
                i += 1;
                if ok && f.right >= 3 {
                    f.last = i;
                    // when two places explain as much, the one whose first
                    // photo is here
                    let rank = (f.complete(at), total, at[f.first] == start);
                    if best.as_ref().is_none_or(|b| rank > b.0) {
                        best = Some((rank, f));
                    }
                }
            }
        }
    }
    let mut f = best?.1;
    let end = f.start + f.places().len() as i64;
    // photos with the numbers in front belong to the set whatever they show;
    // those behind may be other photos after a stop, but one or two up to the
    // last number are the set's
    f.first = (lo..=f.first).find(|&k| at[k] >= f.start).unwrap();
    let tail: Vec<usize> = (f.last + 1..=hi).filter(|&k| at[k] < end).collect();
    if (1..=2).contains(&tail.len()) && at[tail[tail.len() - 1]] == end - 1 {
        f.last = tail[tail.len() - 1];
    }
    (f.complete(at) || !by_chance(at, steps, lo, hi, &f)).then_some(f)
}

/// Could the right steps be luck? Yes, when more than one or two are wrong, or
/// the photos around it also often move like the pattern: a series from a shaky
/// tripod.
fn by_chance(at: &[i64], steps: &[Step], lo: usize, hi: usize, f: &Fit) -> bool {
    let p = f.places();
    let others: Vec<[f64; 2]> = (lo..hi)
        .filter(|i| !(f.first..f.last).contains(i))
        .filter_map(|i| steps[i])
        .collect();
    let mut hits = 0.;
    if !others.is_empty() {
        let near = others
            .iter()
            .flat_map(|s| {
                p.windows(2).map(move |w| {
                    ((s[0] - (w[1][0] - w[0][0])).hypot(s[1] - (w[1][1] - w[0][1])) < NEAR) as usize
                })
            })
            .sum::<usize>();
        hits = near as f64 / (others.len() * (p.len() - 1)) as f64;
    }
    // how often a step is right by luck
    let q = (hits * others.len() as f64 + 0.5) / (others.len() as f64 + 10.);
    let wrong = (f.first..f.last)
        .filter(|&i| f.off(at, steps, i).is_some_and(|e| e >= NEAR))
        .count() as f64;
    let right = f.right as f64;
    wrong > (0.1 * right).max(1.)
        || right * (0.9 / q).ln() + wrong * (0.1 / (1. - q)).ln()
            < (((hi - lo + p.len()) * PATTERNS.len()) as f64).ln() + 3.
}

/// Reads and compares the photos.
pub trait Eyes {
    /// The photos of the run that can be compared.
    fn start(&mut self, run: Vec<Shot>) -> Vec<Shot>;
    /// Movement of photo b against a.
    fn moved(&self, a: &Shot, b: &Shot) -> Move;
    /// No more comparisons with these.
    fn done(&mut self, _run: &[Shot]) {}
}

/// (sets, misses) in order of time.
pub fn find(photos: &[Shot], eyes: &mut dyn Eyes) -> (Vec<Found>, Vec<Miss>) {
    let (mut found, mut missed): (Vec<Found>, Vec<Miss>) = (vec![], vec![]);
    for run in runs(photos) {
        let run = eyes.start(run);
        if run.len() < FEWEST {
            continue;
        }
        let mut at = vec![run[0].number as i64];
        run.windows(2)
            .for_each(|w| at.push(at[at.len() - 1] + number_step(&w[0], &w[1]) as i64));
        let steps: Vec<Step> = run
            .windows(2)
            .map(|w| eyes.moved(&w[0], &w[1]).xy)
            .collect();
        let (mut claimed, mut todo) = (HashSet::new(), vec![(0i64, run.len() as i64 - 1)]);
        while let Some((lo, hi)) = todo.pop() {
            if hi < lo {
                continue;
            }
            let (l, h) = (lo as usize, hi as usize);
            let Some(fit) = (hi - lo >= 3)
                .then(|| best_fit(&at, &steps, l, h))
                .flatten()
            else {
                missed.extend(restless(&run[l..=h], &steps[l..h]));
                continue;
            };
            claimed.extend(fit.first..=fit.last);
            match judge(
                &run,
                &at,
                &fit,
                eyes,
                fit.last < run.len() - 1 && at[fit.last + 1] == at[fit.last] + 1,
            ) {
                Ok(s) => found.push(s),
                Err(m) => missed.push(m),
            }
            todo.push((lo, fit.first as i64 - 1));
            todo.push((fit.last as i64 + 1, hi));
        }
        for i in 0..run.len() - 1 {
            let (p, first) = (&run[i], &run[i + 1]);
            let near = steps[i].is_some_and(|s| s[0].hypot(s[1]) < NEXT_TO)
                && (first.time.0 - p.time.0) as f64 <= FRONT_S + 3. * p.exposure;
            if claimed.contains(&i)
                || at[i + 1] != at[i] + 1
                || p.settings() != first.settings()
                || !near
            {
                continue;
            }
            // of the partial ones, those that begin with the pattern's first
            // photo
            let whole = missed
                .iter_mut()
                .filter(|m| {
                    m.usable
                        .as_ref()
                        .is_some_and(|u| Arc::ptr_eq(&m.photos[0], &u.photos[0]))
                })
                .filter_map(|m| m.usable.as_mut());
            if let Some(s) = found
                .iter_mut()
                .chain(whole)
                .find(|s| Arc::ptr_eq(&s.photos[0], first))
            {
                s.front = Some(p.clone());
            }
        }
        eyes.done(&run);
    }
    found.sort_by_key(|s| (s.photos[0].time, s.photos[0].number));
    missed.sort_by_key(|s| (s.photos[0].time, s.photos[0].number));
    (found, missed)
}

/// Photos taken like a set (even intervals) in which the shifts can't be seen.
fn restless(photos: &[Shot], steps: &[Step]) -> Option<Miss> {
    let n = photos.len();
    if n < 8 || (steps.iter().filter(|s| s.is_none()).count() as f64) < 0.4 * steps.len() as f64 {
        return None;
    }
    let gaps: Vec<f64> = photos
        .windows(2)
        .map(|w| (w[1].time.0 - w[0].time.0) as f64)
        .collect();
    let alike = PATTERNS
        .iter()
        .any(|p| p.1.len() == n || p.1.len() == n - 1);
    if gaps[1..].iter().copied().fold(0., f64::max) > 2. * median(&gaps) + 2. || !alike {
        return None;
    }
    let why = "the picture changes too much from photo to photo to see the shifts: a moving \
               subject, a camera that was not on a tripod, or hardly any detail";
    Some(Miss {
        photos: photos.to_vec(),
        reasons: vec![why.into()],
        usable: None,
    })
}

pub fn median(v: &[f64]) -> f64 {
    let mut v = v.to_vec();
    v.sort_unstable_by(f64::total_cmp);
    (v[(v.len() - 1) / 2] + v[v.len() / 2]) / 2.
}

/// The set, or a miss with every reason. goes_on: the camera's numbers continue
/// right after the last photo.
fn judge(
    run: &[Shot],
    at: &[i64],
    fit: &Fit,
    eyes: &dyn Eyes,
    goes_on: bool,
) -> Result<Found, Miss> {
    let (photos, p) = (&run[fit.first..=fit.last], fit.places());
    let n = p.len();
    let place: Vec<usize> = (fit.first..=fit.last)
        .map(|i| (at[i] - fit.start) as usize)
        .collect();
    let last = place[place.len() - 1];
    let looks: Vec<Move> = photos.iter().map(|q| eyes.moved(&photos[0], q)).collect();
    // where the camera went by itself
    let off: Vec<Step> = looks
        .iter()
        .zip(&place)
        .map(|(m, &k)| {
            m.xy.map(|m| [0, 1].map(|c| m[c] - (p[k][c] - p[place[0]][c])))
        })
        .collect();
    let known: Vec<usize> = (0..photos.len()).filter(|&i| off[i].is_some()).collect();
    let mut why = vec![];
    // a partial merge can't go across the place before these photos
    let mut cut = HashSet::new();

    let label = |k: usize| name_at(photos, &place, k);
    let tail = |s: &str| {
        s.char_indices()
            .rev()
            .nth(3)
            .map_or(s.to_string(), |c| s[c.0..].to_string())
    };
    if place[0] > 0 {
        let many = if place[0] == 1 {
            "photo is".to_string()
        } else {
            format!("{} photos are", place[0])
        };
        let to = if place[0] > 1 {
            format!("..{}", tail(&label(place[0] - 1)))
        } else {
            String::new()
        };
        why.push(format!("the first {many} missing ({}{to})", label(0)));
    }
    let holes: Vec<String> = (place[0]..last)
        .filter(|k| !place.contains(k))
        .map(label)
        .collect();
    if !holes.is_empty() {
        why.push(format!(
            "{} {} missing",
            holes.join(", "),
            if holes.len() == 1 { "is" } else { "are" }
        ));
    }
    if last < n - 1 {
        why.push(if goes_on {
            format!("it was stopped after {} of {n} photos", last + 1)
        } else {
            format!(
                "only the first {} of {n} photos are here: it was stopped early, or the rest was \
                 not copied",
                last + 1
            )
        });
    }
    if !evens_out(photos) {
        let changed: Vec<usize> = (1..photos.len())
            .filter(|&i| photos[i].settings() != photos[i - 1].settings())
            .collect();
        if let Some(&i) = changed.first() {
            why.push(format!(
                "the exposure changed at {} ({} -> {}); use manual exposure and a fixed ISO",
                photos[i].name,
                exposure_text(&photos[i - 1]),
                exposure_text(&photos[i])
            ));
        }
        cut.extend(changed);
    }
    let jumps: Vec<(usize, usize, f64)> = known
        .windows(2)
        .map(|w| {
            let (a, b) = (off[w[0]].unwrap(), off[w[1]].unwrap());
            (w[0], w[1], (b[0] - a[0]).hypot(b[1] - a[1]))
        })
        .collect();
    for &(i, j, d) in jumps.iter().filter(|j| j.2 > JUMP) {
        cut.insert(j);
        why.push(format!(
            "the camera was bumped between {} and {} (the picture moved by {d:.1} px)",
            photos[i].name, photos[j].name
        ));
    }
    let lost: Vec<&str> = (0..photos.len())
        .filter(|&i| off[i].is_none())
        .map(|i| photos[i].name.as_str())
        .collect();
    if lost.len() as f64 > (0.1 * photos.len() as f64).max(1.) {
        why.push(format!(
            "the picture changes too much in {} of {} photos ({}{}): a moving subject?",
            lost.len(),
            photos.len(),
            lost[0],
            if lost.len() > 1 { " and others" } else { "" }
        ));
    }
    let wrong = jumps.iter().filter(|j| j.2 > NEAR).count();
    if why.is_empty() && wrong as f64 > 0.25 * (n - 1) as f64 {
        why.push(format!(
            "the camera was not steady: {wrong} of {} steps are off by more than {NEAR} px (wind, \
             a soft floor, a touch?)",
            n - 1
        ));
    }
    let all: Vec<[f64; 2]> = known.iter().map(|&i| off[i].unwrap()).collect();
    if why.is_empty() {
        return Ok(Found {
            photos: photos.to_vec(),
            pattern: fit.pattern,
            front: None,
            warnings: warnings_of(photos, &looks, &all, &lost),
            partial: false,
        });
    }
    let (mut piece, mut best): (Vec<usize>, Vec<usize>) = (vec![], vec![]);
    for (i, there) in off.iter().enumerate() {
        if cut.contains(&i) {
            piece.clear();
        }
        if there.is_some() {
            piece.push(i);
        }
        if piece.len() > best.len() {
            best = piece.clone();
        }
    }
    let usable = (best.len() >= FEWEST).then(|| {
        let part: Vec<Shot> = best.iter().map(|&i| photos[i].clone()).collect();
        let again: Vec<Move> = part.iter().map(|q| eyes.moved(&part[0], q)).collect();
        let off: Vec<[f64; 2]> = best
            .iter()
            .map(|&i| [0, 1].map(|c| off[i].unwrap()[c] - off[best[0]].unwrap()[c]))
            .collect();
        Found {
            warnings: warnings_of(&part, &again, &off, &[]),
            photos: part,
            pattern: fit.pattern,
            front: None,
            partial: true,
        }
    });
    Err(Miss {
        photos: photos.to_vec(),
        reasons: why,
        usable,
    })
}

/// What the photo number k of the pattern is called, also when it is not here.
fn name_at(photos: &[Shot], place: &[usize], k: usize) -> String {
    let p = &photos[0];
    let front = p
        .name
        .char_indices()
        .rev()
        .nth(3)
        .map_or("", |c| &p.name[..c.0]);
    format!(
        "{front}{:04}",
        (p.number as i64 + k as i64 - place[0] as i64 - 1).rem_euclid(9999) + 1
    )
}

/// Six digits, no zeros at the end.
pub fn short(v: f64) -> String {
    if v == 0. {
        return "0".into();
    }
    let e = v.abs().log10().floor() as i32;
    if !(-5..6).contains(&e) {
        return format!("{v:e}");
    }
    let s = format!("{v:.*}", (5 - e).max(0) as usize);
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').into()
    } else {
        s
    }
}

fn seconds(t: f64) -> String {
    if t >= 0.3 {
        short(t)
    } else {
        format!("1/{:.0}", 1. / t)
    }
}

pub fn exposure_text(p: &Photo) -> String {
    format!(
        "{} s, f/{}, ISO {}",
        seconds(p.exposure),
        short(p.fnumber),
        p.iso
    )
}

/// Brightest against darkest photo; None: not known.
fn apart(photos: &[Shot]) -> Option<f64> {
    let levels: Vec<f64> = photos
        .iter()
        .map(|p| p.look().map_or(0., |l| l.level))
        .collect();
    let (lo, hi) = levels
        .iter()
        .fold((f64::MAX, 0f64), |(a, b), v| (a.min(*v), b.max(*v)));
    (lo > 0.).then(|| hi / lo)
}

/// Can the merge even out that the exposure changed? The aperture must be the
/// same: it changes the sharpness.
fn evens_out(photos: &[Shot]) -> bool {
    photos.iter().all(|p| p.fnumber == photos[0].fnumber)
        && apart(photos).is_some_and(|a| a <= APART)
}

pub const CHANGED: &str = "the exposure changed during the set";

/// None when all are exposed alike (or the merge can't take them together
/// anyway).
fn exposure_warning(photos: &[Shot]) -> Option<String> {
    if photos.iter().all(|p| p.settings() == photos[0].settings()) || !evens_out(photos) {
        return None;
    }
    let (t, iso) = photos
        .iter()
        .fold(([f64::MAX, 0.], [u32::MAX, 0]), |(t, i), p| {
            (
                [t[0].min(p.exposure), t[1].max(p.exposure)],
                [i[0].min(p.iso), i[1].max(p.iso)],
            )
        });
    let span = |a: String, b: String| if a == b { a } else { format!("{a} to {b}") };
    let (t, iso) = (
        span(seconds(t[0]), seconds(t[1])),
        span(iso[0].to_string(), iso[1].to_string()),
    );
    let far = 100. * (apart(photos)? - 1.);
    Some(format!(
        "{CHANGED} ({t} s, ISO {iso}, brightness up to {far:.0} % apart): the merge evens that \
         out, but manual exposure and a fixed ISO are safer"
    ))
}

/// What may look wrong in the merged picture, in words. looks: every photo
/// against the first.
fn warnings_of(photos: &[Shot], looks: &[Move], off: &[[f64; 2]], lost: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = exposure_warning(photos).into_iter().collect();
    let (others, ok): (Vec<&Move>, Vec<&Move>) = (
        looks[1..].iter().collect(),
        looks[1..].iter().filter(|m| m.xy.is_some()).collect(),
    );
    let share = |of: &[&Move], what: &dyn Fn(&Move) -> bool| {
        of.iter().filter(|m| what(m)).count() as f64 / of.len().max(1) as f64
    };
    let places = looks[0].seen.len();
    let seen: Vec<bool> = (0..places)
        .map(|i| share(&others, &|m| m.seen[i]) > 0.5)
        .collect();
    if !ok.is_empty() && seen.contains(&true) {
        // in more than every seventh photo
        let moving: Vec<usize> = (0..places)
            .filter(|&i| seen[i] && share(&ok, &|m| m.away[i]) > 0.15)
            .collect();
        if moving.len() > 1 {
            out.push(format!(
                "something moved in about {:.0} % of the picture, mostly {}",
                100. * moving.len() as f64 / places as f64,
                place(&moving)
            ));
        }
    }
    if let Some(l) = lost.first() {
        out.push(format!("{l} shows something else than the others"));
    }
    if !off.is_empty() {
        let mid = [0, 1].map(|c| median(&off.iter().map(|o| o[c]).collect::<Vec<_>>()));
        let far = off
            .iter()
            .map(|o| (o[0] - mid[0]).hypot(o[1] - mid[1]))
            .fold(0., f64::max);
        if far > 0.7 {
            out.push(format!(
                "the camera moved by up to {far:.1} px by itself (the merge evens that out)"
            ));
        }
    }
    let pics: Vec<_> = photos.iter().filter_map(|p| p.look()).collect();
    if let Some(first) = pics.first() {
        if first.white > 0.01 {
            out.push(format!(
                "{:.0} % of the picture is blown out (pure white)",
                100. * first.white
            ));
        }
        let usual: Vec<f64> = (0..first.fine.len())
            .map(|i| median(&pics.iter().map(|p| p.fine[i]).collect::<Vec<_>>()))
            .collect();
        let sharp = |p: &crate::shifts::Look| {
            median(
                &p.fine
                    .iter()
                    .zip(&usual)
                    .map(|(f, u)| f / u)
                    .collect::<Vec<_>>(),
            )
            .sqrt()
        };
        let soft: Vec<&str> = photos
            .iter()
            .zip(&pics)
            .filter(|(_, l)| sharp(l) < SHARP)
            .map(|(p, _)| p.name.as_str())
            .collect();
        match soft.len() {
            0 => (),
            1 => out.push(format!("{} is less sharp than the others", soft[0])),
            n => out.push(format!(
                "{n} photos are less sharp than the others ({}{})",
                soft[..n.min(3)].join(", "),
                if n > 3 { ", ..." } else { "" }
            )),
        }
    }
    out
}

fn place(moving: &[usize]) -> String {
    let mean = |f: &dyn Fn(usize) -> usize, n: usize| {
        (moving.iter().map(|&i| f(i) as f64).sum::<f64>() / moving.len() as f64 + 0.5) / n as f64
    };
    let (y, x) = (mean(&|i| i / COLS, ROWS), mean(&|i| i % COLS, COLS));
    let v = if y < 0.36 {
        "at the top"
    } else if y > 0.64 {
        "at the bottom"
    } else {
        ""
    };
    let h = if x < 0.36 {
        "on the left"
    } else if x > 0.64 {
        "on the right"
    } else {
        ""
    };
    let s = [v, h]
        .into_iter()
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if s.is_empty() {
        "in the middle".into()
    } else {
        s
    }
}
