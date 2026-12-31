//! Pictures and maps on disk, of which any area can be read. The files have no
//! name (or go away with the program, on Windows), so nothing stays behind,
//! whatever happens.

use std::fs::File;
use std::io;
use std::path::Path;

/// A number as the file holds it.
pub trait Number: Copy + Default + Send {
    const BYTES: usize;
    fn put(self, to: &mut [u8]);
    fn get(b: &[u8]) -> Self;
}
macro_rules! number {
    ($t:ty) => {
        impl Number for $t {
            const BYTES: usize = size_of::<$t>();
            #[inline(always)]
            fn put(self, to: &mut [u8]) {
                to.copy_from_slice(&self.to_le_bytes());
            }
            #[inline(always)]
            fn get(b: &[u8]) -> Self {
                Self::from_le_bytes(b.try_into().unwrap())
            }
        }
    };
}
number!(u8);
number!(u16);
number!(f32);
number!(f64);

/// w x h pixels of `each` numbers.
pub struct Sheet<T> {
    file: File,
    w: usize,
    each: usize,
    kind: std::marker::PhantomData<fn() -> T>,
}

#[cfg(unix)]
fn write_at(f: &File, b: &[u8], at: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(f, b, at)
}
#[cfg(unix)]
fn read_at(f: &File, b: &mut [u8], at: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(f, b, at)
}
#[cfg(windows)]
fn write_at(f: &File, mut b: &[u8], mut at: u64) -> io::Result<()> {
    while !b.is_empty() {
        let n = std::os::windows::fs::FileExt::seek_write(f, b, at)?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        (b, at) = (&b[n..], at + n as u64);
    }
    Ok(())
}
#[cfg(windows)]
fn read_at(f: &File, mut b: &mut [u8], mut at: u64) -> io::Result<()> {
    while !b.is_empty() {
        let n = std::os::windows::fs::FileExt::seek_read(f, b, at)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        (b, at) = (&mut b[n..], at + n as u64);
    }
    Ok(())
}

impl<T: Number> Sheet<T> {
    pub fn new(folder: &Path, w: usize, each: usize) -> io::Result<Self> {
        Ok(Self {
            file: tempfile::tempfile_in(folder)?,
            w,
            each,
            kind: std::marker::PhantomData,
        })
    }

    fn at(&self, x: usize, y: usize) -> u64 {
        ((y * self.w + x) * self.each * T::BYTES) as u64
    }

    /// Calls f with where every piece of the area is in the file, and in a list
    /// of the area alone; whole rows at once if they follow each other.
    fn pieces(
        &self,
        [x, y, w, h]: [usize; 4],
        mut f: impl FnMut(u64, usize, usize) -> io::Result<()>,
    ) -> io::Result<()> {
        let n = w * self.each;
        let (n, h) = if w == self.w { (n * h, 1) } else { (n, h) };
        (0..h).try_for_each(|r| f(self.at(x, y + r), r * n, n))
    }

    pub fn write(&self, area: [usize; 4], v: &[T]) -> io::Result<()> {
        assert_eq!(v.len(), area[2] * area[3] * self.each);
        let mut b = vec![];
        self.pieces(area, |at, from, n| {
            b.resize(n * T::BYTES, 0);
            b.chunks_exact_mut(T::BYTES)
                .zip(&v[from..from + n])
                .for_each(|(b, v)| v.put(b));
            write_at(&self.file, &b, at)
        })
    }

    pub fn read(&self, area: [usize; 4]) -> io::Result<Vec<T>> {
        let mut out = vec![T::default(); area[2] * area[3] * self.each];
        let mut b = vec![];
        self.pieces(area, |at, from, n| {
            b.resize(n * T::BYTES, 0);
            read_at(&self.file, &mut b, at)?;
            out[from..from + n]
                .iter_mut()
                .zip(b.chunks_exact(T::BYTES))
                .for_each(|(v, b)| *v = T::get(b));
            Ok(())
        })?;
        Ok(out)
    }
}
