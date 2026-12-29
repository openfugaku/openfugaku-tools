//! Puts the pictures of a focus stack together, everything sharp.
//!
//! 1. Noise: how much there is at which brightness; all decisions are made on
//!    values where it is 1 everywhere.
//! 2. Lining up: every picture to the next ones, at half size, one similarity
//!    each.
//! 3. Depth map: the picture with the most fine detail around each pixel;
//!    unsure places are filled from around them.
//! 4. Putting together: a Laplacian pyramid, steered by detail and depth map;
//!    bright points and light spilled over dark places have rules of their own.
//!
//! The size of the picture changes with the focus: where a position has no
//! pixels it has no say in 3 and 4 (`seen`).
//!
//! Every picture is read once, from top to bottom, and kept in a scratch
//! folder. The work is done in parts, each with a margin wider than the filters
//! reach, so that they don't show.

pub mod align;
pub mod fuse;
pub mod judge;
pub mod linalg;
pub mod noise;
pub mod plane;
pub mod scratch;
pub mod seen;
pub mod warp;

use crate::{Problem, Res};
use align::{Aligner, from_half};
use fujimod_multishot::dng_reader::DngReader;
use judge::{FILL_SCALE, Look};
use noise::{Noise, TILE, USUAL};
use plane::Plane;
use rayon::prelude::*;
use scratch::Sheet;
use seen::Seen;
use std::io;
use std::path::{Path, PathBuf};
use warp::{Map, moved};

fn failed(what: impl std::fmt::Display) -> impl FnOnce(io::Error) -> Problem {
    move |e| {
        Problem(if e.kind() == io::ErrorKind::StorageFull {
            format!("{what}: the disk is full")
        } else {
            format!("{what}: {e}")
        })
    }
}

/// One position of the stack, linear, black at 0 and white at 65535.
pub trait Picture: Send {
    /// Width and height.
    fn size(&self) -> [usize; 2];
    /// The next `rows` rows, three samples per pixel, into `to` (width * rows *
    /// 3). Called from top to bottom, each row once, one picture after another,
    /// in the thread pool of `stack`.
    fn read(&mut self, rows: usize, to: &mut [u16]) -> io::Result<()>;
}

impl Picture for DngReader {
    fn size(&self) -> [usize; 2] {
        [self.width(), self.height()]
    }
    fn read(&mut self, _: usize, to: &mut [u16]) -> io::Result<()> {
        DngReader::read(self, to)
    }
}

/// A merged picture, to read it.
pub fn open(path: &Path) -> Res<DngReader> {
    DngReader::open(path).map_err(failed(format!("{} can't be read", path.display())))
}

/// The next rows of the result, from top to bottom.
pub struct Strip<'a> {
    /// The first row, and how many.
    pub y: usize,
    pub rows: usize,
    /// Three samples per pixel.
    pub px: &'a [u16],
    /// Which picture is the sharp one, 0 = first; between two pictures as a
    /// fraction. Unsure places are filled from around them.
    pub depth: &'a [f32],
    /// How sure the depth was before that, 0 ..= 1.
    pub sure: &'a [f32],
}

pub struct Options {
    /// Needs `scratch_bytes`; nothing is left there.
    pub scratch: PathBuf,
    /// 0: as many as there are processor cores.
    pub threads: usize,
    /// About how much memory to use (bytes), a floor of about 0.6 GB aside.
    /// More makes it faster: less is done twice.
    pub memory: u64,
    /// Only this part (x, y, w, h) of the picture in the middle. The pictures
    /// are lined up as a whole anyway.
    pub part: Option<[usize; 4]>,
    /// Line up at full size, not at half size: for small pictures.
    pub line_up_whole: bool,
    /// Size of the parts the work is done in, a multiple of 16. None: what fits
    /// into `memory`.
    pub tile: Option<usize>,
}

impl Options {
    pub fn new(scratch: impl Into<PathBuf>) -> Self {
        Self {
            scratch: scratch.into(),
            threads: 0,
            memory: 1_800_000_000,
            part: None,
            line_up_whole: false,
            tile: None,
        }
    }
}

/// What was found on the way.
#[derive(Clone, Debug)]
pub struct Found {
    pub noise: [Noise; 3],
    /// Point of the picture in the middle -> point of every picture.
    pub maps: Vec<Map>,
}

/// Fewest and most pictures of a stack.
pub const MOST: usize = 30;
/// Beyond these margins nothing changes a pixel: for the depth map (the filters
/// of `judge` reach 116) and the rest (`fuse` on top of it; measured).
const MARGIN_DEPTH: usize = 128;
const MARGIN_FUSE: usize = 192;
/// Parts and their margins start at multiples of this, so that all the smaller
/// pictures fit: 2 ^ LEVELS, FILL_SCALE and the 4 of `judge::spill` divide it.
const GRID: usize = 16;
const TILES: [usize; 7] = [2048, 1536, 1280, 1024, 768, 512, 256];
/// Rows read at once.
const ROWS: usize = 128;
/// Progress: reading and lining up, then the depth map.
const DONE: [f64; 2] = [0.4, 0.62];

/// Bytes needed in the scratch folder.
pub fn scratch_bytes(pictures: usize, [w, h]: [usize; 2]) -> u64 {
    (pictures * 6 + 8) as u64 * (w * h) as u64
}

/// Memory for parts of this size, measured: what stays per picture, what a
/// thread needs on top, the rows of the result.
fn needs(tile: usize, n: usize, threads: usize, [w, h]: [usize; 2]) -> u64 {
    let part = (tile + 2 * MARGIN_FUSE).min(w) * (tile + 2 * MARGIN_FUSE).min(h);
    (part * (28 * n + 60 * threads.min(n) + 60) + 14 * w * tile.min(h)) as u64 + 100_000_000
}

struct Work<'a> {
    sheets: Vec<Sheet<u16>>,
    size: [usize; 2],
    /// x, y, w, h of what is wanted.
    area: [usize; 4],
    found: Found,
    /// Where every picture sees something.
    seen: Vec<Seen>,
    tile: usize,
    progress: &'a (dyn Fn(f64, &str) + Sync),
}

/// A part: with its margin, in the wanted area; and where it lies in that.
struct Part {
    own: [usize; 4],
    wide: [usize; 4],
}

impl Work<'_> {
    fn parts(&self, y: usize, margin: usize) -> Vec<Part> {
        let [_, _, w, h] = self.area;
        let around =
            |a: usize, n: usize| (a.saturating_sub(margin), (a + self.tile + margin).min(n));
        (0..w)
            .step_by(self.tile)
            .map(|x| {
                let ((l, r), (t, b)) = (around(x, w), around(y, h));
                Part {
                    own: [x, y, self.tile.min(w - x), self.tile.min(h - y)],
                    wide: [l, t, r - l, b - t],
                }
            })
            .collect()
    }

    /// Picture i lined up, in an area of the wanted part. Where it ends the
    /// next ones towards the middle go on.
    fn lined_up(&self, i: usize, area: [usize; 4]) -> Res<[Plane; 3]> {
        let area = self.in_frame(area);
        let one = |i: usize, area| {
            moved(
                |a| self.sheets[i].read(a),
                self.size,
                &self.found.maps[i],
                area,
            )
            .map_err(failed("the scratch file can't be read"))
        };
        let mut x = one(i, area)?;
        for end in self.seen[i].ends(area) {
            let [ex, ey, w, h] = end;
            let mut left = Plane::of(w, h, 1.);
            let mut sum = std::array::from_fn(|_| Plane::new(w, h));
            let mut now = i;
            loop {
                self.seen[now].add(&one(now, end)?, end, &mut left, &mut sum);
                // the one in the middle leaves nothing
                if now == self.n() / 2 || left.v.iter().all(|l| *l == 0.) {
                    break;
                }
                now = if now < self.n() / 2 { now + 1 } else { now - 1 };
            }
            for (x, s) in x.iter_mut().zip(&sum) {
                (0..h).for_each(|r| {
                    x.row_mut(ey - area[1] + r)[ex - area[0]..][..w].copy_from_slice(s.row(r))
                });
            }
        }
        Ok(x)
    }

    fn in_frame(&self, [x, y, w, h]: [usize; 4]) -> [usize; 4] {
        [x + self.area[0], y + self.area[1], w, h]
    }

    fn n(&self) -> usize {
        self.sheets.len()
    }

    /// Depth and how sure, for the part with its margin.
    fn depth(&self, p: &Part) -> Res<(Plane, Plane)> {
        let w = p.wide[2];
        let one = |i: usize| -> Res<_> {
            let x = self.lined_up(i, p.wide)?;
            Ok((
                Look::new(&x),
                judge::detail(&judge::evened_gray(&x, &self.found.noise)),
                judge::clipped(&[&x]),
            ))
        };
        let all: Vec<_> = (0..self.n()).into_par_iter().map(one).collect::<Res<_>>()?;
        let mut clipped = vec![0u8; w * p.wide[3]];
        let (mut looks, mut energy) = (vec![], vec![]);
        for (l, e, c) in all {
            looks.push(l);
            energy.push(e);
            clipped.iter_mut().zip(c).for_each(|(a, b)| *a |= b);
        }
        let light = judge::weights(looks, &clipped, None).light;
        energy
            .par_iter_mut()
            .zip(&light)
            .for_each(|(e, l)| e.v.iter_mut().zip(&l.v).for_each(|(e, l)| *e *= l));
        drop(light);
        let (mut depth, sure) = judge::depth_map(&energy);
        seen::within(&mut depth, &self.seen, self.in_frame(p.wide));
        Ok((depth, sure))
    }
}

/// The part `own` of a plane that covers `wide`.
fn inner<'a>(a: &'a Plane, p: &'a Part) -> impl Iterator<Item = &'a [f32]> {
    let (x, y) = (p.own[0] - p.wide[0], p.own[1] - p.wide[1]);
    (y..y + p.own[3]).map(move |y| &a.row(y)[x..x + p.own[2]])
}

/// Reads a picture into its sheet; returns its evened gray at half size if
/// `half`.
fn take_in(
    picture: &mut dyn Picture,
    sheet: &Sheet<u16>,
    [w, h]: [usize; 2],
    half: bool,
    nth: usize,
) -> Res<Option<Plane>> {
    let mut gray = Plane::new(w / 2, if half { h / 2 } else { 0 });
    let mut px = vec![];
    for y in (0..h).step_by(ROWS) {
        let n = ROWS.min(h - y);
        px.resize(n * w * 3, 0);
        picture
            .read(n, &mut px)
            .map_err(failed(format!("picture {nth} can't be read")))?;
        sheet
            .write([0, y, w, n], &px)
            .map_err(failed("the scratch file can't be written"))?;
        if half {
            let rows = (n / 2).min(h / 2 - y / 2);
            gray.v[y / 2 * (w / 2)..][..rows * (w / 2)]
                .par_chunks_mut(w / 2)
                .zip(px.par_chunks(2 * w * 3))
                .for_each(|(o, two)| {
                    let (a, b) = two.split_at(w * 3);
                    let (a, b) = (a.as_chunks::<6>().0, b.as_chunks::<6>().0);
                    for (o, (a, b)) in o.iter_mut().zip(a.iter().zip(b)) {
                        *o = (0..3)
                            .map(|k| {
                                noise::MIX[k]
                                    * USUAL[k].even(
                                        ((a[k] as u32
                                            + a[k + 3] as u32
                                            + b[k] as u32
                                            + b[k + 3] as u32
                                            + 2)
                                            >> 2) as f32,
                                    )
                            })
                            .sum();
                    }
                });
        }
    }
    Ok(half.then_some(gray))
}

/// Level and fine variance of the tiles of all three colors.
fn noise_tiles(sheet: &Sheet<u16>, [x, y, w, h]: [usize; 4]) -> Res<[Vec<noise::Tile>; 3]> {
    const BLOCK: usize = 8 * TILE;
    let high = h / TILE * TILE;
    let blocks: Vec<[Vec<noise::Tile>; 3]> = (0..high.div_ceil(BLOCK))
        .into_par_iter()
        .map(|b| {
            let from = b * BLOCK;
            let (top, n) = (noise::EDGE.min(from), BLOCK.min(high - from));
            let rows = top + (n + noise::EDGE).min(h - from);
            let px = sheet
                .read([x, y + from - top, w, rows])
                .map_err(failed("the scratch file can't be read"))?;
            Ok(std::array::from_fn(|k| {
                noise::tiles(
                    &Plane {
                        w,
                        h: rows,
                        v: px[k..].iter().step_by(3).map(|v| *v as f32).collect(),
                    },
                    top,
                    n,
                )
            }))
        })
        .collect::<Res<_>>()?;
    let mut out: [Vec<noise::Tile>; 3] = Default::default();
    blocks
        .into_iter()
        .for_each(|b| out.iter_mut().zip(b).for_each(|(o, b)| o.extend(b)));
    Ok(out)
}

/// Puts the pictures together; they are in the order of the focus. progress:
/// how much is done (0 ..= 1) and with what. sink: takes the result; an error
/// of it ends the work.
pub fn stack(
    pictures: &mut [&mut dyn Picture],
    o: &Options,
    progress: &(dyn Fn(f64, &str) + Sync),
    sink: &mut (dyn FnMut(Strip) -> io::Result<()> + Send),
) -> Res<Found> {
    let n = pictures.len();
    if !(2..=MOST).contains(&n) {
        return Err(Problem(format!(
            "a focus stack has 2 to {MOST} pictures, not {n}"
        )));
    }
    let size = pictures[0].size();
    if let Some((i, s)) = pictures
        .iter()
        .map(|p| p.size())
        .enumerate()
        .find(|(_, s)| *s != size)
    {
        return Err(Problem(format!(
            "the pictures don't have the same size: the first one is {} x {}, number {} is {} x {}",
            size[0],
            size[1],
            i + 1,
            s[0],
            s[1]
        )));
    }
    let [w, h] = size;
    let area = o.part.unwrap_or([0, 0, w, h]);
    if w.min(h) < 32 || area[2].min(area[3]) < 16 {
        return Err(Problem(format!("{w} x {h} is too small")));
    }
    if area[0] + area[2] > w || area[1] + area[3] > h {
        return Err(Problem(format!(
            "the part {area:?} is not inside of the picture of {w} x {h}"
        )));
    }
    let need = scratch_bytes(n, size);
    // Windows names the free space of a folder that isn't there, too.
    let free = std::fs::metadata(&o.scratch)
        .and_then(|_| fs4::available_space(&o.scratch))
        .map_err(failed(format!(
            "the scratch folder {} can't be used",
            o.scratch.display()
        )))?;
    if free < need + need / 50 {
        return Err(Problem(format!(
            "too little room on the disk of {}: {:.1} GB are needed while the pictures are put \
             together, {:.1} GB are free",
            o.scratch.display(),
            need as f64 / 1e9,
            free as f64 / 1e9
        )));
    }
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(o.threads)
        .build()
        .map_err(|e| Problem(e.to_string()))?;
    let threads = pool.current_num_threads();
    let tile = o.tile.unwrap_or_else(|| {
        TILES
            .into_iter()
            .find(|t| needs(*t, n, threads, [area[2], area[3]]) <= o.memory)
            .unwrap_or(TILES[TILES.len() - 1])
    });
    if tile == 0 || !tile.is_multiple_of(GRID) {
        return Err(Problem(format!(
            "the size of the parts has to be a multiple of {GRID}"
        )));
    }

    // read, line up, measure the noise
    let mut aligner = if o.line_up_whole {
        Aligner::new(w, h)
    } else {
        Aligner::new(w / 2, h / 2)
    };
    let (mut sheets, mut tiles): (Vec<Sheet<u16>>, [Vec<Vec<noise::Tile>>; 3]) = Default::default();
    for (i, p) in pictures.iter_mut().enumerate() {
        progress(DONE[0] * i as f64 / n as f64, "reading and lining up");
        let sheet = Sheet::new(&o.scratch, w, 3).map_err(failed("no scratch file can be made"))?;
        let t = pool.install(|| {
            let gray = take_in(*p, &sheet, size, !o.line_up_whole, i + 1)?;
            gray.into_iter().for_each(|g| aligner.add(g));
            noise_tiles(&sheet, area)
        })?;
        tiles.iter_mut().zip(t).for_each(|(a, b)| a.push(b));
        sheets.push(sheet);
    }
    let noise: [Noise; 3] = std::array::from_fn(|k| noise::fit(k, &tiles[k]));
    drop(tiles);
    if o.line_up_whole {
        for s in &sheets {
            let px = s
                .read([0, 0, w, h])
                .map_err(failed("the scratch file can't be read"))?;
            let x = std::array::from_fn(|k| Plane {
                w,
                h,
                v: px[k..].iter().step_by(3).map(|v| *v as f32).collect(),
            });
            pool.install(|| aligner.add(judge::evened_gray(&x, &noise)));
        }
    }
    let maps = aligner.maps();
    let maps = if o.line_up_whole {
        maps
    } else {
        maps.iter().map(from_half).collect()
    };
    let seen = maps.iter().map(|m| Seen::new(m, size)).collect();
    let work = Work {
        sheets,
        size,
        area,
        seen,
        found: Found { noise, maps },
        tile,
        progress,
    };
    pool.install(|| work.finish(&o.scratch, sink))?;
    Ok(work.found)
}

impl Work<'_> {
    fn finish(
        &self,
        scratch: &std::path::Path,
        sink: &mut (dyn FnMut(Strip) -> io::Result<()> + Send),
    ) -> Res<()> {
        let [_, _, w, h] = self.area;
        let sheet =
            || Sheet::<f32>::new(scratch, w, 1).map_err(failed("no scratch file can be made"));
        let (depths, sures) = (sheet()?, sheet()?);
        let all = (w.div_ceil(self.tile) * h.div_ceil(self.tile)) as f64;

        let (sw, sh) = (w.div_ceil(FILL_SCALE), h.div_ceil(FILL_SCALE));
        let mut small = [Plane::new(sw, sh), Plane::new(sw, sh)];
        let mut done = 0.;
        for y in (0..h).step_by(self.tile) {
            for p in self.parts(y, MARGIN_DEPTH) {
                (self.progress)(DONE[0] + (DONE[1] - DONE[0]) * done / all, "depth map");
                let (d, s) = self.depth(&p)?;
                let [d, s] = [&d, &s].map(|a| Plane {
                    w: p.own[2],
                    h: p.own[3],
                    v: inner(a, &p).collect::<Vec<_>>().concat(),
                });
                depths
                    .write(p.own, &d.v)
                    .and_then(|_| sures.write(p.own, &s.v))
                    .map_err(failed("the scratch file can't be written"))?;
                let both = [d.with(&s, |d, s| d * s), s].map(|a| plane::shrink(&a, FILL_SCALE));
                for (whole, part) in small.iter_mut().zip(&both) {
                    for r in 0..part.h {
                        whole.row_mut(p.own[1] / FILL_SCALE + r)[p.own[0] / FILL_SCALE..][..part.w]
                            .copy_from_slice(part.row(r));
                    }
                }
                done += 1.;
            }
        }
        let [d, s] = small;
        let around = judge::fill_small(d, s);

        done = 0.;
        let read = |s: &Sheet<f32>, a: [usize; 4]| {
            s.read(a)
                .map(|v| Plane {
                    w: a[2],
                    h: a[3],
                    v,
                })
                .map_err(failed("the scratch file can't be read"))
        };
        for y in (0..h).step_by(self.tile) {
            let rows = self.tile.min(h - y);
            let (mut px, mut whole) = (vec![0u16; rows * w * 3], vec![0f32; rows * w]);
            for p in self.parts(y, MARGIN_FUSE) {
                (self.progress)(DONE[1] + (1. - DONE[1]) * done / all, "putting together");
                let mut depth = judge::filled(
                    read(&depths, p.wide)?,
                    &read(&sures, p.wide)?,
                    &around,
                    p.wide,
                );
                seen::within(&mut depth, &self.seen, self.in_frame(p.wide));
                let lined: Vec<(Look, [Plane; 3])> = (0..self.n())
                    .into_par_iter()
                    .map(|i| self.lined_up(i, p.wide).map(|x| (Look::new(&x), x)))
                    .collect::<Res<_>>()?;
                let (looks, lined): (Vec<_>, Vec<_>) = lined.into_iter().unzip();
                let clipped = judge::clipped(&lined.iter().collect::<Vec<_>>());
                let weights = judge::weights(looks, &clipped, Some(&depth));
                let a = fuse::fuse(lined, &self.found.noise, &depth, weights);
                for (k, a) in a.iter().enumerate() {
                    for (r, from) in inner(a, &p).enumerate() {
                        let to = &mut px[(r * w + p.own[0]) * 3..][..p.own[2] * 3];
                        to[k..]
                            .iter_mut()
                            .step_by(3)
                            .zip(from)
                            .for_each(|(o, v)| *o = v.clamp(0., 65535.).round_ties_even() as u16);
                    }
                }
                inner(&depth, &p).enumerate().for_each(|(r, from)| {
                    whole[r * w + p.own[0]..][..p.own[2]].copy_from_slice(from)
                });
                done += 1.;
            }
            let sure = read(&sures, [0, y, w, rows])?.v;
            sink(Strip {
                y,
                rows,
                px: &px,
                depth: &whole,
                sure: &sure,
            })
            .map_err(failed("the result can't be written"))?;
        }
        (self.progress)(1., "done");
        Ok(())
    }
}
