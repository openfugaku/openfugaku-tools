//! Small systems of equations, row by row in one list.

/// x of a x = b; a: n x n, b: n x m.
pub fn solve(a: &[f64], b: &[f64], n: usize) -> Vec<f64> {
    let m = b.len() / n;
    let (mut a, mut b) = (a.to_vec(), b.to_vec());
    for i in 0..n {
        let p = (i..n)
            .max_by(|&p, &q| a[p * n + i].abs().total_cmp(&a[q * n + i].abs()))
            .unwrap();
        if p != i {
            (0..n).for_each(|k| a.swap(i * n + k, p * n + k));
            (0..m).for_each(|k| b.swap(i * m + k, p * m + k));
        }
        for q in i + 1..n {
            let f = a[q * n + i] / a[i * n + i];
            if f != 0. {
                (i..n).for_each(|k| a[q * n + k] -= f * a[i * n + k]);
                (0..m).for_each(|k| b[q * m + k] -= f * b[i * m + k]);
            }
        }
    }
    for i in (0..n).rev() {
        for k in 0..m {
            let s: f64 = (i + 1..n).map(|j| a[i * n + j] * b[j * m + k]).sum();
            b[i * m + k] = (b[i * m + k] - s) / a[i * n + i];
        }
    }
    b
}

pub type M4 = [[f64; 4]; 4];

pub fn inverse(a: &M4) -> M4 {
    let one: Vec<f64> = (0..16).map(|i| (i % 5 == 0) as u8 as f64).collect();
    let x = solve(a.as_flattened(), &one, 4);
    std::array::from_fn(|r| std::array::from_fn(|c| x[4 * r + c]))
}

/// The value below which this part of them lies; between two values in
/// proportion.
pub fn quantile(mut v: Vec<f64>, q: f64) -> f64 {
    v.sort_unstable_by(f64::total_cmp);
    let at = q * (v.len() - 1) as f64;
    let i = at as usize;
    v[i] + (v[(i + 1).min(v.len() - 1)] - v[i]) * (at - i as f64)
}

pub fn median(v: Vec<f64>) -> f64 {
    quantile(v, 0.5)
}
