//! A picture as seen from the one in the middle: windowed sinc (Lanczos 4),
//! rows first, then columns; for turns of a small part of a degree.

use crate::stack::plane::{Plane, reflect101};
use std::io;
use std::sync::LazyLock;

/// Point of the middle picture -> point of another one.
pub type Map = [[f64; 3]; 2];
pub const SAME: Map = [[1., 0., 0.], [0., 1., 0.]];

const STEPS: usize = 1024;

/// STEPS shifts of 0..=1 px x 8 pixels.
static TAPS: LazyLock<Vec<[f32; 8]>> = LazyLock::new(|| {
    let sinc = |x: f64| {
        if x == 0. {
            1.
        } else {
            (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x)
        }
    };
    (0..=STEPS)
        .map(|s| {
            let k: [f64; 8] = std::array::from_fn(|i| i as f64 - 3. - s as f64 / STEPS as f64)
                .map(|x| sinc(x) * sinc(x / 4.));
            let sum: f64 = k.iter().sum();
            k.map(|v| (v / sum) as f32)
        })
        .collect()
});

/// First of the 8 samples and which taps, for a place.
#[inline(always)]
fn place(at: f64) -> (i64, usize) {
    let first = at.floor();
    (
        first as i64 - 3,
        ((at - first) * STEPS as f64 + 0.5) as usize,
    )
}

#[inline(always)]
fn sum(t: &[f32; 8], s: &[f32]) -> f32 {
    let s: &[f32; 8] = s[..8].try_into().unwrap();
    let p: [f32; 8] = std::array::from_fn(|i| t[i] * s[i]);
    let q: [f32; 4] = std::array::from_fn(|i| p[i] + p[i + 4]);
    (q[0] + q[1]) + (q[2] + q[3])
}

/// The part (x, y, w, h) of a picture of `size` moved by m, three colors, cut
/// off at black and white. read: an area (x, y, w, h) of the picture, three
/// samples per pixel.
pub fn moved(
    read: impl Fn([usize; 4]) -> io::Result<Vec<u16>>,
    size: [usize; 2],
    m: &Map,
    area: [usize; 4],
) -> io::Result<[Plane; 3]> {
    let [left, top, bw, bh] = area;
    let [w, h] = size;
    if *m == SAME {
        let px = read(area)?;
        return Ok(std::array::from_fn(|k| Plane {
            w: bw,
            h: bh,
            v: px[k..].iter().step_by(3).map(|v| *v as f32).collect(),
        }));
    }
    // what is read: the area as seen there, and the reach of the taps
    let range = |r: usize, n: usize| {
        let at = |x: usize, y: usize| m[r][0] * x as f64 + m[r][1] * y as f64 + m[r][2];
        let c = [
            at(left, top),
            at(left + bw - 1, top),
            at(left, top + bh - 1),
            at(left + bw - 1, top + bh - 1),
        ];
        let (lo, hi) = (
            c.iter().copied().fold(f64::INFINITY, f64::min).floor() as i64 - 6,
            c.iter().copied().fold(f64::NEG_INFINITY, f64::max).ceil() as i64 + 7,
        );
        (
            lo.min(n as i64 - 16).max(0) as usize,
            (hi.max(16) as usize).min(n),
        )
    };
    let ((x0, x1), (y0, y1)) = (range(0, w), range(1, h));
    let px = read([x0, y0, x1 - x0, y1 - y0])?;
    let nw = x1 - x0;
    let inside = |i: i64, lo: usize, hi: usize, n: usize| reflect101(i, n).clamp(lo, hi - 1) - lo;

    // row q of the picture is met by column p of the result at y = (q - m10 p -
    // m12) / m11
    let mut side: [Plane; 3] = std::array::from_fn(|_| Plane::new(bw, y1 - y0));
    let step = m[0][0] - m[0][1] * m[1][0] / m[1][1];
    let mut line: [Vec<f32>; 3] = std::array::from_fn(|_| vec![0.; nw]);
    for q in 0..y1 - y0 {
        let row = &px[q * nw * 3..][..nw * 3];
        for (k, l) in line.iter_mut().enumerate() {
            l.iter_mut()
                .zip(row[k..].iter().step_by(3))
                .for_each(|(o, v)| *o = *v as f32);
        }
        let start = m[0][1] * ((q + y0) as f64 - m[1][2]) / m[1][1] + m[0][2];
        let [a, b, c] = &mut side;
        let outs = a.row_mut(q).iter_mut().zip(b.row_mut(q)).zip(c.row_mut(q));
        for (p, ((oa, ob), oc)) in outs.enumerate() {
            let (first, k) = place((left + p) as f64 * step + start);
            let t = &TAPS[k];
            if first >= x0 as i64 && first + 8 <= x1 as i64 {
                let f = first as usize - x0;
                (*oa, *ob, *oc) = (
                    sum(t, &line[0][f..]),
                    sum(t, &line[1][f..]),
                    sum(t, &line[2][f..]),
                );
            } else {
                let at: [usize; 8] = std::array::from_fn(|j| inside(first + j as i64, x0, x1, w));
                let s = |l: &[f32]| sum(t, &at.map(|i| l[i]));
                (*oa, *ob, *oc) = (s(&line[0]), s(&line[1]), s(&line[2]));
            }
        }
    }
    drop(px);
    Ok(side.map(|side| {
        let mut out = Plane::new(bw, bh);
        for y in 0..bh {
            let at = |p: usize| {
                place(m[1][0] * (left + p) as f64 + m[1][1] * (top + y) as f64 + m[1][2])
            };
            let o = out.row_mut(y);
            let mut p = 0;
            // the rows change slowly along the picture: whole runs have the
            // same taps
            while p < bw {
                let now = at(p);
                let (mut same, mut jump) = (p, 64);
                while same + 1 < bw && jump > 0 {
                    let far = (same + jump).min(bw - 1);
                    if at(far) == now {
                        same = far
                    } else {
                        jump /= 2
                    }
                }
                let end = same + 1;
                let r: [&[f32]; 8] =
                    std::array::from_fn(|j| &side.row(inside(now.0 + j as i64, y0, y1, h))[p..end]);
                let t = &TAPS[now.1];
                let [r0, r1, r2, r3, r4, r5, r6, r7] = r;
                for (x, o) in o[p..end].iter_mut().enumerate() {
                    let v = (t[0] * r0[x] + t[1] * r1[x])
                        + (t[2] * r2[x] + t[3] * r3[x])
                        + ((t[4] * r4[x] + t[5] * r5[x]) + (t[6] * r6[x] + t[7] * r7[x]));
                    *o = v.clamp(0., 65535.);
                }
                p = end;
            }
        }
        out
    }))
}
