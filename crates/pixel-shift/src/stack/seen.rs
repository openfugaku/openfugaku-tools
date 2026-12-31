//! Where a position sees something at all. The size of the picture changes with
//! the focus, so some positions end before the edge of the one in the middle,
//! and `warp` has only mirrored pixels for the rest. Those must not have a say
//! anywhere. So a position goes on, beyond a soft transition, with the pixels
//! of the next one towards the middle, which has more room and is the next best
//! in focus (and so on; the one in the middle has everything). Then no filter
//! meets anything mirrored, at any level, and whatever is decided there is
//! decided between real pixels.

use crate::stack::plane::{Plane, each_row};
use crate::stack::warp::Map;

/// So far inside of its end the windowed sinc of a picture is as good as free
/// of mirrored pixels (px).
const INSIDE: f64 = 3.;
/// The transition (px).
const SOFT: f64 = 8.;
/// Neither is more than so many times what is missing: with little missing
/// there is little to do.
const MOST: f64 = 4.;
/// Less missing than this (px) is nothing.
const NOTHING: f64 = 0.05;

struct Side {
    /// Along x (0) or y (1).
    axis: usize,
    /// How far inside of the end a place is: a + b x + c y.
    far: [f64; 3],
    from: f64,
    soft: f64,
}

impl Side {
    fn far(&self, x: usize, y: usize) -> f64 {
        self.far[0] + self.far[1] * x as f64 + self.far[2] * y as f64
    }
    fn least(&self, [x, y, w, h]: [usize; 4]) -> f64 {
        [
            (x, y),
            (x + w - 1, y),
            (x, y + h - 1),
            (x + w - 1, y + h - 1),
        ]
        .map(|(x, y)| self.far(x, y))
        .into_iter()
        .fold(f64::INFINITY, f64::min)
    }
}

/// The ends of a picture that lie inside of the frame.
pub struct Seen(Vec<Side>);

impl Seen {
    /// m: point of the frame -> point of the picture; both have this size.
    pub fn new(m: &Map, size: [usize; 2]) -> Self {
        let mut sides = vec![];
        for (axis, n) in size.into_iter().enumerate() {
            let r = m[axis];
            for far in [[r[2], r[0], r[1]], [(n - 1) as f64 - r[2], -r[0], -r[1]]] {
                let mut side = Side {
                    axis,
                    far,
                    from: 0.,
                    soft: 0.,
                };
                let missing = -side.least([0, 0, size[0], size[1]]);
                if missing > NOTHING {
                    (side.from, side.soft) = (INSIDE.min(MOST * missing), SOFT.min(MOST * missing));
                    sides.push(side);
                }
            }
        }
        Self(sides)
    }

    /// The parts of an area, none twice, in which the picture isn't everything:
    /// the edges and the corners, each on its own.
    pub fn ends(&self, area: [usize; 4]) -> Vec<[usize; 4]> {
        // what the ends leave in the middle, along both axes
        let mut whole = [[area[0], area[0] + area[2]], [area[1], area[1] + area[3]]];
        for s in &self.0 {
            let a = s.axis;
            let ends = |i: usize| {
                let mut line = area;
                (line[a], line[a + 2]) = (i, 1);
                s.least(line) < s.from + s.soft
            };
            let [first, last] = &mut whole[a];
            if s.far[1 + a] > 0. {
                while first < last && ends(*first) {
                    *first += 1;
                }
            } else {
                while first < last && ends(*last - 1) {
                    *last -= 1;
                }
            }
        }
        let cut = |a: usize| {
            [
                [area[a], whole[a][0]],
                whole[a],
                [whole[a][1], area[a] + area[a + 2]],
            ]
        };
        let (across, down) = (cut(0), cut(1));
        (0..9)
            .filter(|k| *k != 4)
            .map(|k| (across[k % 3], down[k / 3]))
            .filter(|(x, y)| x[0] < x[1] && y[0] < y[1])
            .map(|(x, y)| [x[0], y[0], x[1] - x[0], y[1] - y[0]])
            .collect()
    }

    /// How much of a place is the picture itself, 0..1, for a row from x, y on.
    fn row(&self, x: usize, y: usize, out: &mut [f32]) {
        out.fill(1.);
        for s in &self.0 {
            let start = s.far(x, y) - s.from;
            for (i, o) in out.iter_mut().enumerate() {
                let t = ((start + s.far[1] * i as f64) / s.soft).clamp(0., 1.) as f32;
                *o *= t * t * (3. - 2. * t);
            }
        }
    }

    /// Adds this picture to `sum`, as much of it as is there and as the ones
    /// before have left. x and all others cover `area`.
    pub fn add(&self, x: &[Plane; 3], area: [usize; 4], left: &mut Plane, sum: &mut [Plane; 3]) {
        let mut own = vec![0f32; area[2]];
        for y in 0..area[3] {
            self.row(area[0], area[1] + y, &mut own);
            own.iter_mut()
                .zip(left.row_mut(y))
                .for_each(|(o, l)| (*o, *l) = (*o * *l, *l * (1. - *o)));
            for (s, x) in sum.iter_mut().zip(x) {
                s.row_mut(y)
                    .iter_mut()
                    .zip(x.row(y))
                    .zip(&own)
                    .for_each(|((s, x), o)| *s += x * o);
            }
        }
    }
}

/// A depth map that names only positions that are there. area: where in the
/// frame it is.
pub fn within(depth: &mut Plane, seen: &[Seen], area: [usize; 4]) {
    if seen.iter().all(|s| s.ends(area).is_empty()) {
        return;
    }
    let (w, middle) = (depth.w, seen.len() / 2);
    each_row(true, &mut depth.v, w, |y, out| {
        // from the middle to both ends: how many are there, one that is half
        // there counts half
        let mut many = [vec![0f32; w], vec![0f32; w]];
        let mut own = vec![0f32; w];
        let ways: [Vec<usize>; 2] = [
            (0..middle).rev().collect(),
            (middle + 1..seen.len()).collect(),
        ];
        for (many, way) in many.iter_mut().zip(ways) {
            let mut left = vec![1f32; w];
            for i in way {
                seen[i].row(area[0], area[1] + y, &mut own);
                for ((m, l), o) in many.iter_mut().zip(&mut left).zip(&own) {
                    *l = l.min(*o);
                    *m += *l;
                }
            }
        }
        for ((d, a), b) in out.iter_mut().zip(&many[0]).zip(&many[1]) {
            *d = d.max(middle as f32 - a).min(middle as f32 + b);
        }
    });
}
