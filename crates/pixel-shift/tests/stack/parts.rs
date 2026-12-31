//! Drawn stacks: parts, sizes, what goes wrong.

use crate::common::*;
use fujimod_pixel_shift::Problem;
use fujimod_pixel_shift::stack::plane::{Plane, blur};
use fujimod_pixel_shift::stack::{self, Options, Picture};
use std::io;

const W: usize = 700;
const H: usize = 519;

/// n pictures: detail everywhere, the left part sharp in the first and the
/// right part in the last; bright points, a white bar beside a dark field,
/// noise.
fn scene(n: usize, w: usize, h: usize) -> Vec<Vec<u16>> {
    let mut d = Dice(77);
    let mut fine = Plane::new(w, h);
    fine.v.iter_mut().for_each(|v| *v = d.roll() - 0.5);
    let fine = blur(&fine, 0.9);
    let mut a = Plane::new(w, h);
    for (i, v) in a.v.iter_mut().enumerate() {
        let (x, y) = (i % w, i / w);
        *v = (9000. + 40000. * fine.v[i]) * (1. + (x as f32 / 90.).sin() * 0.5);
        if (300..330).contains(&x) && y > 200 {
            *v = 90000.;
        } else if (330..420).contains(&x) && y > 200 {
            *v *= 0.03;
        }
    }
    for _ in 0..25 {
        let (x, y, r) = (
            (d.roll() * w as f32) as i64,
            (d.roll() * h as f32) as i64,
            1 + (d.roll() * 4.) as i64,
        );
        for q in (y - r).max(0)..(y + r).min(h as i64) {
            for p in (x - r).max(0)..(x + r).min(w as i64) {
                a.v[q as usize * w + p as usize] = 200000.;
            }
        }
    }
    let soft: Vec<Plane> = (0..5)
        .map(|k| {
            if k == 0 {
                a.clone()
            } else {
                blur(&a, k as f64 * 1.3)
            }
        })
        .collect();
    (0..n)
        .map(|i| {
            let mut px = Vec::with_capacity(w * h * 3);
            for y in 0..h {
                for x in 0..w {
                    let off = ((x as f32 / w as f32) * (n - 1) as f32 - i as f32)
                        .abs()
                        .min(3.99);
                    let (k, f) = (off as usize, off.fract());
                    // every picture a little beside the next
                    let at = y * w + (x + i / 2).min(w - 1);
                    let v = soft[k].v[at] * (1. - f) + soft[k + 1].v[at] * f;
                    for c in [0.6, 1., 0.35] {
                        let v = (v * c).max(0.);
                        px.push(
                            (v + (d.roll() + d.roll() - 1.) * 2.4 * (250. + 0.5 * v).sqrt())
                                .clamp(0., 65535.) as u16,
                        );
                    }
                }
            }
            px
        })
        .collect()
}

fn refs(s: &[Vec<u16>]) -> Vec<&[u16]> {
    s.iter().map(|p| &p[..]).collect()
}

#[test]
fn parts_do_not_show() {
    let s = scene(5, W, H);
    let whole = run(
        &refs(&s),
        [W, H],
        &Options {
            tile: Some(1024),
            ..options()
        },
    )
    .unwrap();
    assert!(whole.px.contains(&65535));
    // the depth goes from the first to the last picture
    let mean = |x: usize| (0..H).map(|y| whole.depth[y * W + x]).sum::<f32>() / H as f32;
    assert!(
        mean(30) < 0.8 && mean(W - 30) > 3.2,
        "{} {}",
        mean(30),
        mean(W - 30)
    );
    for tile in [128, 256, 400] {
        let parts = run(
            &refs(&s),
            [W, H],
            &Options {
                tile: Some(tile),
                ..options()
            },
        )
        .unwrap();
        let off = most(&whole.px, &parts.px);
        println!("parts of {tile}: {off} of 65535 off at most");
        assert!(off <= 2, "parts of {tile}: {off}");
        assert!(
            whole
                .depth
                .iter()
                .zip(&parts.depth)
                .chain(whole.sure.iter().zip(&parts.sure))
                .all(|(a, b)| (a - b).abs() < 1e-3)
        );
    }
}

#[test]
fn same_with_any_number_of_threads() {
    let s = scene(3, 320, 256);
    let a = run(
        &refs(&s),
        [320, 256],
        &Options {
            threads: 1,
            ..options()
        },
    )
    .unwrap();
    let b = run(
        &refs(&s),
        [320, 256],
        &Options {
            threads: 5,
            ..options()
        },
    )
    .unwrap();
    assert!(a.px == b.px && a.depth == b.depth);
}

#[test]
fn few_many_and_odd_sizes() {
    for (n, w, h) in [(2, 333, 257), (30, 235, 222), (4, 1000, 65), (3, 50, 41)] {
        let s = scene(n, w, h);
        let out = run(&refs(&s), [w, h], &options()).unwrap();
        assert_eq!(
            (
                out.px.len(),
                out.depth.len(),
                out.sure.len(),
                out.found.maps.len()
            ),
            (w * h * 3, w * h, w * h, n)
        );
        assert!(
            out.depth.iter().all(|d| (0. ..=(n - 1) as f32).contains(d))
                && out.sure.iter().all(|s| (0. ..=1.).contains(s))
        );
    }
}

/// Large evenly white and black places in all pictures stay as they are.
#[test]
fn nothing_to_choose() {
    let (w, h) = (400, 300);
    let mut s = scene(3, w, h);
    for p in &mut s {
        for y in 0..h {
            p[(y * w + 200) * 3..][..100 * 3].fill(if y < h / 2 { 65535 } else { 0 });
        }
    }
    let out = run(&refs(&s), [w, h], &options()).unwrap();
    let at = |x: usize, y: usize| out.px[(y * w + x) * 3];
    assert_eq!((at(250, 70), at(250, 230)), (65535, 0));
    assert!(out.depth.iter().all(|d| d.is_finite()));
}

#[test]
fn a_part_of_the_picture() {
    let s = scene(4, W, H);
    let whole = run(&refs(&s), [W, H], &options()).unwrap();
    let part = run(
        &refs(&s),
        [W, H],
        &Options {
            part: Some([100, 50, 480, 400]),
            ..options()
        },
    )
    .unwrap();
    assert_eq!(whole.found.maps, part.found.maps);
    // the noise is measured in the part alone, so only nearly the same
    let near = (200..250)
        .flat_map(|y| (200..400).map(move |x| (y, x)))
        .filter(|&(y, x)| {
            whole.px[(y * W + x) * 3].abs_diff(part.px[((y - 50) * 480 + x - 100) * 3]) < 600
        })
        .count();
    assert!(near > 50 * 200 * 99 / 100, "{near}");
}

#[test]
fn what_goes_wrong() {
    let s = scene(3, 200, 160);
    let say = |r: Result<Out, Problem>| r.err().unwrap().0;
    let o = options();
    assert_eq!(
        say(run(&refs(&s)[..1], [200, 160], &o)),
        "a focus stack has 2 to 30 pictures, not 1"
    );
    let (mut a, mut b) = (
        Held {
            px: &s[0],
            w: 200,
            h: 160,
            y: 0,
        },
        Held {
            px: &s[1],
            w: 160,
            h: 200,
            y: 0,
        },
    );
    let e = stack::stack(&mut [&mut a, &mut b], &o, &|_, _| {}, &mut |_| Ok(()))
        .unwrap_err()
        .0;
    assert_eq!(
        e,
        "the pictures don't have the same size: the first one is 200 x 160, number 2 is 160 x 200"
    );
    let gone = Options::new("/there/is/no/such/folder");
    assert!(
        say(run(&refs(&s), [200, 160], &gone))
            .starts_with("the scratch folder /there/is/no/such/folder can't be used: ")
    );

    /// A picture bigger than any disk, whose file can't be read either.
    struct Bad(usize);
    impl Picture for Bad {
        fn size(&self) -> [usize; 2] {
            [self.0; 2]
        }
        fn read(&mut self, _: usize, _: &mut [u16]) -> io::Result<()> {
            Err(io::Error::other("the drive was pulled out"))
        }
    }
    let e = stack::stack(
        &mut [&mut Bad(20_000_000), &mut Bad(20_000_000)],
        &o,
        &|_, _| {},
        &mut |_| Ok(()),
    )
    .unwrap_err()
    .0;
    assert!(
        e.starts_with("too little room on the disk of ") && e.contains("8000000.0 GB are needed"),
        "{e}"
    );
    let e = stack::stack(
        &mut [&mut Bad(200), &mut Bad(200)],
        &o,
        &|_, _| {},
        &mut |_| Ok(()),
    )
    .unwrap_err()
    .0;
    assert_eq!(e, "picture 1 can't be read: the drive was pulled out");
    let mut held: Vec<Held> = s
        .iter()
        .map(|px| Held {
            px,
            w: 200,
            h: 160,
            y: 0,
        })
        .collect();
    let mut all: Vec<&mut dyn Picture> = held.iter_mut().map(|p| p as &mut dyn Picture).collect();
    let e = stack::stack(&mut all, &o, &|_, _| {}, &mut |_| {
        Err(io::ErrorKind::StorageFull.into())
    })
    .unwrap_err()
    .0;
    assert_eq!(e, "the result can't be written: the disk is full");
}

/// Where the first (or last) two pictures are equally sharp the depth lies
/// between them, whichever wins by a hair; and it never leaves the stack.
#[test]
fn depth_at_the_ends() {
    let curve = |e: [f32; 4]| stack::judge::depth_map(&e.map(|v| Plane::of(1, 1, v))).0.v[0];
    for (a, b) in [(1000., 1001.), (1001., 1000.)] {
        assert!((curve([a, b, 40., 1.]) - 0.5).abs() < 0.01);
        assert!((curve([1., 40., a, b]) - 2.5).abs() < 0.01);
    }
    assert_eq!(curve([9000., 1000., 40., 1.]), 0.);
    assert_eq!(curve([1., 40., 1000., 9000.]), 3.);
    let (x, y) = (
        curve([1500., 1000., 40., 1.]),
        curve([1200., 1000., 40., 1.]),
    );
    assert!(0. < x && x < y && y < 0.5, "{x} {y}");
}
