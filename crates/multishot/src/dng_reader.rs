//! Reads the DNGs of [`crate::dng`] again, from top to bottom.

use crate::dng::Packing;
use crate::ljpeg;
use crate::tiff::{Entry, Tiff, find};
use rayon::prelude::*;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

fn bad(m: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m.into())
}

/// Strips (then as wide as the picture) or tiles, and where they are.
struct Layout {
    width: usize,
    height: usize,
    across: usize,
    rows: usize,
    packing: Packing,
    at: Vec<u32>,
    size: Vec<u32>,
}

impl Layout {
    fn read(t: &Tiff) -> Option<Self> {
        let ifd = t.ifd(t.first_ifd().ok()?).ok()?;
        let list = |tag| t.uints(find(&ifd, tag)?).ok();
        let one = |tag| list(tag)?.first().map(|v| *v as usize);
        if !t.little || one(262)? != 34892 || list(258)? != [16, 16, 16] {
            return None;
        }
        let (width, height) = (one(256)?, one(257)?);
        let packing = match one(259)? {
            1 => Packing::None,
            7 => Packing::Lossless,
            _ => return None,
        };
        let (across, rows, at, size) = match packing {
            Packing::None => (width, one(278)?, list(273)?, list(279)?),
            Packing::Lossless => (one(322)?, one(323)?, list(324)?, list(325)?),
        };
        let l = Self {
            width,
            height,
            across,
            rows,
            packing,
            at,
            size,
        };
        let whole = ![width, height, across, rows].contains(&0)
            && l.at.len() == width.div_ceil(across) * height.div_ceil(rows)
            && l.size.len() == l.at.len();
        let strips = packing == Packing::None;
        let adds_up = |k: usize| l.size[k] as usize == rows.min(height - k * rows) * width * 6;
        (whole && (!strips || (0..l.size.len()).all(adds_up))).then_some(l)
    }
}

pub struct DngReader {
    file: File,
    head: Vec<u8>,
    layout: Layout,
    /// The next row of tiles, and rows that were unpacked but not yet asked
    /// for.
    next: usize,
    ready: Vec<u16>,
}

impl DngReader {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let mut file = File::open(path)?;
        // the directories stand in front of the picture, also after exiftool
        let mut head = vec![];
        (&mut file).take(4 << 20).read_to_end(&mut head)?;
        let layout = Tiff::new(&head).ok().and_then(|t| Layout::read(&t));
        let layout = layout.ok_or_else(|| bad("not a merged DNG"))?;
        Ok(Self {
            file,
            head,
            layout,
            next: 0,
            ready: vec![],
        })
    }

    pub fn width(&self) -> usize {
        self.layout.width
    }

    pub fn height(&self) -> usize {
        self.layout.height
    }

    pub fn packing(&self) -> Packing {
        self.layout.packing
    }

    /// The directories, and the entries of the first one.
    pub fn tags(&self) -> Result<(Tiff<'_>, Vec<Entry>), String> {
        let t = Tiff::new(&self.head)?;
        let first = t.ifd(t.first_ifd()?)?;
        Ok((t, first))
    }

    /// The next rows of the picture, three samples per pixel, as many as fit
    /// into `to`.
    pub fn read(&mut self, to: &mut [u16]) -> io::Result<()> {
        while self.ready.len() < to.len() {
            self.unpack()?;
        }
        to.copy_from_slice(&self.ready[..to.len()]);
        self.ready.drain(..to.len());
        Ok(())
    }

    fn unpack(&mut self) -> io::Result<()> {
        let Layout {
            width,
            height,
            across,
            rows,
            packing,
            ..
        } = self.layout;
        let (tiles, top) = (width.div_ceil(across), self.next * rows);
        if top >= height {
            return Err(io::Error::other("there are no more rows in the picture"));
        }
        let mut packed = vec![];
        for i in self.next * tiles..(self.next + 1) * tiles {
            let mut b = vec![];
            let size = self.layout.size[i] as u64;
            self.file.seek(SeekFrom::Start(self.layout.at[i] as u64))?;
            if (&mut self.file).take(size).read_to_end(&mut b)? as u64 != size {
                return Err(bad("the file is cut off"));
            }
            packed.push(b);
        }
        let n = rows.min(height - top);
        if packing == Packing::None {
            let px = packed[0].as_chunks::<2>().0;
            self.ready.extend(px.iter().map(|b| u16::from_le_bytes(*b)));
        } else {
            let tiles = packed
                .par_iter()
                .map(|b| ljpeg::decode(b).map_err(|e| bad(format!("the file is damaged ({e})"))))
                .collect::<io::Result<Vec<_>>>()?;
            if tiles.iter().any(|t| (t.0, t.1) != (across, rows)) {
                return Err(bad("the file is damaged (a tile of the wrong size)"));
            }
            for y in 0..n {
                for (i, t) in tiles.iter().enumerate() {
                    let row = &t.2[y * across * 3..][..across.min(width - i * across) * 3];
                    self.ready.extend_from_slice(row);
                }
            }
        }
        self.next += 1;
        Ok(())
    }
}
