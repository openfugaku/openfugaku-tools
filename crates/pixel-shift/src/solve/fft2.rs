//! Real 2D transforms of n x n tiles. The half spectrum is stored transposed:
//! row = horizontal frequency (n / 2 + 1 of them), column = vertical.

use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

pub type C32 = rustfft::num_complex::Complex<f32>;

#[derive(Clone)]
pub struct Plans {
    pub n: usize,
    pub nf: usize,
    r2c: Arc<dyn RealToComplex<f32>>,
    c2r: Arc<dyn ComplexToReal<f32>>,
    fwd: Arc<dyn Fft<f32>>,
    inv: Arc<dyn Fft<f32>>,
}

/// Plans plus the work buffers of one thread.
pub struct Fft2 {
    pub p: Plans,
    tmp: Vec<C32>,
    scratch: Vec<C32>,
}

impl Plans {
    pub fn new(n: usize) -> Self {
        assert!(n >= 4 && n.is_multiple_of(2), "tile size must be even");
        let (mut r, mut c) = (RealFftPlanner::new(), FftPlanner::new());
        Self {
            n,
            nf: n / 2 + 1,
            r2c: r.plan_fft_forward(n),
            c2r: r.plan_fft_inverse(n),
            fwd: c.plan_fft_forward(n),
            inv: c.plan_fft_inverse(n),
        }
    }
}

fn transpose(src: &[C32], dst: &mut [C32], rows: usize, cols: usize) {
    const B: usize = 16;
    assert!(src.len() == rows * cols && dst.len() == src.len());
    for r0 in (0..rows).step_by(B) {
        for c0 in (0..cols).step_by(B) {
            for r in r0..(r0 + B).min(rows) {
                for c in c0..(c0 + B).min(cols) {
                    // SAFETY: r < rows, c < cols and both slices hold rows *
                    // cols values
                    unsafe {
                        *dst.get_unchecked_mut(c * rows + r) = *src.get_unchecked(r * cols + c)
                    };
                }
            }
        }
    }
}

impl Fft2 {
    pub fn new(p: &Plans) -> Self {
        let zero = C32::new(0., 0.);
        let s = [
            p.r2c.get_scratch_len(),
            p.c2r.get_scratch_len(),
            p.fwd.get_inplace_scratch_len(),
            p.inv.get_inplace_scratch_len(),
        ];
        Self {
            p: p.clone(),
            tmp: vec![zero; p.n * p.nf],
            scratch: vec![zero; s.into_iter().max().unwrap()],
        }
    }

    /// Unscaled forward transform; `real` is used as work space.
    pub fn forward(&mut self, real: &mut [f32], spec: &mut [C32]) {
        let (n, nf) = (self.p.n, self.p.nf);
        for (r, t) in real.chunks_exact_mut(n).zip(self.tmp.chunks_exact_mut(nf)) {
            self.p
                .r2c
                .process_with_scratch(r, t, &mut self.scratch)
                .unwrap();
        }
        transpose(&self.tmp, spec, n, nf);
        self.p.fwd.process_with_scratch(spec, &mut self.scratch);
    }

    /// Unscaled inverse transform (n * n times the picture); `spec` is used as
    /// work space.
    pub fn inverse(&mut self, spec: &mut [C32], real: &mut [f32]) {
        let (n, nf) = (self.p.n, self.p.nf);
        self.p.inv.process_with_scratch(spec, &mut self.scratch);
        transpose(spec, &mut self.tmp, nf, n);
        for (r, t) in real.chunks_exact_mut(n).zip(self.tmp.chunks_exact_mut(nf)) {
            t[0].im = 0.;
            t[nf - 1].im = 0.;
            self.p
                .c2r
                .process_with_scratch(t, r, &mut self.scratch)
                .unwrap();
        }
    }
}

/// Signed frequency of bin i in cycles per sample.
pub fn freq(i: usize, n: usize) -> f64 {
    (if i <= (n - 1) / 2 {
        i as f64
    } else {
        i as f64 - n as f64
    }) / n as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        let n = 60;
        let a: Vec<f32> = (0..n * n)
            .map(|i| ((i * 7919) % 101) as f32 / 101.)
            .collect();
        let mut f = Fft2::new(&Plans::new(n));
        let (mut w, mut s, mut b) = (
            a.clone(),
            vec![C32::new(0., 0.); n * (n / 2 + 1)],
            vec![0.; n * n],
        );
        f.forward(&mut w, &mut s);
        assert!((s[0].re - a.iter().sum::<f32>()).abs() < 0.1);
        f.inverse(&mut s, &mut b);
        assert!(
            a.iter()
                .zip(&b)
                .all(|(p, q)| (p - q / (n * n) as f32).abs() < 1e-5)
        );
    }
}
