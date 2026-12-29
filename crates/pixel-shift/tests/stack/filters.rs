//! What the filters have to keep, whatever the picture.

use fujimod_pixel_shift::stack::plane::{Plane, blur, dilate, down, resize, up_into};

#[test]
fn a_blur_spreads_and_keeps_the_light() {
    let even = blur(&Plane::of(40, 30, 7.), 2.5);
    assert!(even.v.iter().all(|v| (v - 7.).abs() < 1e-4));
    let (w, h) = (61, 51);
    let mut one = Plane::new(w, h);
    one.v[25 * w + 30] = 1.;
    for sigma in [0.8, 1.5, 3.] {
        let b = blur(&one, sigma);
        let sum: f64 = b.v.iter().map(|v| *v as f64).sum();
        assert!((sum - 1.).abs() < 1e-4, "{sigma}: {sum}");
        // the same to all sides, and as wide as it should be
        let mut wide = 0.;
        for (i, v) in b.v.iter().enumerate() {
            let (x, y) = (i % w, i / w);
            assert!((v - b.v[(50 - y) * w + 60 - x]).abs() < 1e-7);
            wide += *v as f64 * (x as f64 - 30.).powi(2);
        }
        assert!((wide.sqrt() / sigma - 1.).abs() < 0.03, "{sigma}: {wide}");
    }
}

/// At the border the picture goes on mirrored: light there isn't lost.
#[test]
fn a_blur_at_the_border() {
    let mut one = Plane::new(40, 40);
    one.v[0] = 1.;
    let b = blur(&one, 2.);
    let sum: f64 = b.v.iter().map(|v| *v as f64).sum();
    assert!((sum - 1.).abs() < 1e-4, "{sum}");
}

/// Half and double size keep the light, and a slope stays one away from the
/// borders.
#[test]
fn half_and_double_size() {
    let double = |a: &Plane, w, h| {
        let mut to = Plane::new(w, h);
        up_into(a, &mut to, |_, v| v);
        to
    };
    for (w, h) in [(40, 30), (41, 31), (2, 2), (1, 5), (1, 1)] {
        let small = down(&Plane::of(w, h, 7.));
        assert_eq!((small.w, small.h), (w.div_ceil(2), h.div_ceil(2)));
        let large = double(&small, w, h);
        assert!(
            small
                .v
                .iter()
                .chain(&large.v)
                .all(|v| (v - 7.).abs() < 1e-5)
        );
    }
    let (w, h) = (64, 48);
    let slope = Plane {
        w,
        h,
        v: (0..w * h).map(|i| (i % w * 3 + i / w) as f32).collect(),
    };
    let back = double(&down(&slope), w, h);
    for y in 8..h - 8 {
        for x in 8..w - 8 {
            assert!((back.v[y * w + x] - slope.v[y * w + x]).abs() < 1e-3);
        }
    }
}

/// Another size: the edges stay, so x + 1/2 grows with the size.
#[test]
fn other_sizes() {
    let slope = Plane {
        w: 20,
        h: 1,
        v: (0..20).map(|i| i as f32 + 0.5).collect(),
    };
    for w in [30, 60, 100] {
        let to = resize(&slope, w, 3);
        for x in w / 10..w - w / 10 {
            let want = (x as f32 + 0.5) * 20. / w as f32;
            assert!((to.v[w + x] - want).abs() < 1e-4, "{w}: {x}");
        }
    }
}

/// The largest value around: a point becomes a disk.
#[test]
fn a_point_becomes_a_disk() {
    let (w, r) = (41, 9);
    let mut a = vec![0u8; w * w];
    a[20 * w + 20] = 1;
    let disk = dilate(&a, w, r);
    for (i, v) in disk.iter().enumerate() {
        let away = ((i % w) as f64 - 20.).hypot((i / w) as f64 - 20.);
        assert!(*v == 1 || away > r as f64 - 0.5, "{i}: a hole");
        assert!(*v == 0 || away < r as f64 + 0.5, "{i}: too far");
    }
}
