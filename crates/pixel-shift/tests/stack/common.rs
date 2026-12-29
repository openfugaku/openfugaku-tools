//! Stacks out of memory.
use fujimod_pixel_shift::Res;
use fujimod_pixel_shift::stack::{self, Found, Options, Picture};
use std::io;

pub struct Held<'a> {
    pub px: &'a [u16],
    pub w: usize,
    pub h: usize,
    pub y: usize,
}

impl Picture for Held<'_> {
    fn size(&self) -> [usize; 2] {
        [self.w, self.h]
    }
    fn read(&mut self, rows: usize, to: &mut [u16]) -> io::Result<()> {
        to.copy_from_slice(&self.px[self.y * self.w * 3..][..rows * self.w * 3]);
        self.y += rows;
        Ok(())
    }
}

pub struct Out {
    pub px: Vec<u16>,
    pub depth: Vec<f32>,
    pub sure: Vec<f32>,
    pub found: Found,
}

pub fn options() -> Options {
    Options {
        threads: 3,
        ..Options::new(std::env::temp_dir())
    }
}

pub fn run(pictures: &[&[u16]], [w, h]: [usize; 2], o: &Options) -> Res<Out> {
    let mut held: Vec<Held> = pictures.iter().map(|px| Held { px, w, h, y: 0 }).collect();
    let mut all: Vec<&mut dyn Picture> = held.iter_mut().map(|p| p as &mut dyn Picture).collect();
    let (mut px, mut depth, mut sure) = (vec![], vec![], vec![]);
    let found = stack::stack(&mut all, o, &|_, _| {}, &mut |s| {
        assert_eq!(s.y * o.part.map_or(w, |p| p[2]), depth.len());
        px.extend_from_slice(s.px);
        depth.extend_from_slice(s.depth);
        sure.extend_from_slice(s.sure);
        Ok(())
    })?;
    Ok(Out {
        px,
        depth,
        sure,
        found,
    })
}

/// Largest difference.
pub fn most(a: &[u16], b: &[u16]) -> u16 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap()
}

/// xorshift, 0..1
pub struct Dice(pub u64);
impl Dice {
    pub fn roll(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
}
