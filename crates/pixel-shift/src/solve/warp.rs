//! Where a photosite of a frame looks in the reference frame: u = x -
//! displacement(x, y), a polynomial over the frame (degree 1 = affine).

/// Exponents (of x, of y) in the order the coefficients are stored; the first
/// 1, 3, 6 or 10 belong to degree 0, 1, 2 or 3.
pub const TERMS: [(usize, usize); 10] = [
    (0, 0),
    (1, 0),
    (0, 1),
    (2, 0),
    (1, 1),
    (0, 2),
    (3, 0),
    (2, 1),
    (1, 2),
    (0, 3),
];

pub fn terms(degree: usize) -> usize {
    (degree + 1) * (degree + 2) / 2
}

#[derive(Clone, Debug)]
pub struct Warp {
    pub degree: usize,
    /// Center and half size of the frame: the polynomial is in ((x - cx) /
    /// half, (y - cy) / half).
    pub cx: f64,
    pub cy: f64,
    pub half: f64,
    pub dx: Vec<f64>,
    pub dy: Vec<f64>,
}

impl Warp {
    pub fn zero(w: usize, h: usize, degree: usize) -> Self {
        let n = terms(degree);
        Self {
            degree,
            cx: w as f64 / 2.,
            cy: h as f64 / 2.,
            half: w.max(h) as f64 / 2.,
            dx: vec![0.; n],
            dy: vec![0.; n],
        }
    }

    pub fn basis(&self, x: f64, y: f64, out: &mut [f64]) {
        let (a, b) = ((x - self.cx) / self.half, (y - self.cy) / self.half);
        let (pa, pb) = ([1., a, a * a, a * a * a], [1., b, b * b, b * b * b]);
        for (o, (i, j)) in out.iter_mut().zip(TERMS) {
            *o = pa[i] * pb[j];
        }
    }

    pub fn at(&self, x: f64, y: f64) -> (f64, f64) {
        let mut b = [0.; 10];
        let n = terms(self.degree);
        self.basis(x, y, &mut b[..n]);
        (
            b[..n].iter().zip(&self.dx).map(|(p, q)| p * q).sum(),
            b[..n].iter().zip(&self.dy).map(|(p, q)| p * q).sum(),
        )
    }

    /// The displacement along row y as two cubics in (x - cx) / half.
    pub fn row(&self, y: f64) -> [[f64; 4]; 2] {
        let b = (y - self.cy) / self.half;
        let pb = [1., b, b * b, b * b * b];
        let mut r = [[0.; 4]; 2];
        for (k, (i, j)) in TERMS.iter().take(terms(self.degree)).enumerate() {
            r[0][*i] += self.dx[k] * pb[*j];
            r[1][*i] += self.dy[k] * pb[*j];
        }
        r
    }

    /// The same warp with more (zero) terms or fewer.
    pub fn with_degree(&self, degree: usize) -> Self {
        let mut w = self.clone();
        w.degree = degree;
        w.dx.resize(terms(degree), 0.);
        w.dy.resize(terms(degree), 0.);
        w
    }

    /// For the report: displacement = P @ [1, x - cx, y - cy].
    pub fn affine(&self) -> [[f64; 3]; 2] {
        let f = |d: &[f64]| {
            [
                d[0],
                d.get(1).unwrap_or(&0.) / self.half,
                d.get(2).unwrap_or(&0.) / self.half,
            ]
        };
        [f(&self.dx), f(&self.dy)]
    }
}

#[inline(always)]
pub fn cubic(c: &[f64; 4], a: f64) -> f64 {
    ((c[3] * a + c[2]) * a + c[1]) * a + c[0]
}

/// Solves the symmetric positive system N x = g (n x n, row-major) by Cholesky;
/// None if N is not positive.
pub fn cholesky(n: usize, m: &[f64], g: &[f64]) -> Option<Vec<f64>> {
    let mut l = m.to_vec();
    for i in 0..n {
        for j in 0..=i {
            let s: f64 = (0..j).map(|k| l[i * n + k] * l[j * n + k]).sum();
            if i == j {
                let d = l[i * n + i] - s;
                if d.is_nan() || d <= 1e-12 * m[i * n + i].abs() {
                    return None;
                }
                l[i * n + i] = d.sqrt();
            } else {
                l[i * n + j] = (l[i * n + j] - s) / l[j * n + j];
            }
        }
    }
    let mut x = g.to_vec();
    for i in 0..n {
        x[i] = (x[i] - (0..i).map(|k| l[i * n + k] * x[k]).sum::<f64>()) / l[i * n + i];
    }
    for i in (0..n).rev() {
        x[i] = (x[i] - (i + 1..n).map(|k| l[k * n + i] * x[k]).sum::<f64>()) / l[i * n + i];
    }
    Some(x)
}
