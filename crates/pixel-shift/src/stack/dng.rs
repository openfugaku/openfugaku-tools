//! Merged DNGs, as `solve` writes them (lossless tiles): read from top to
//! bottom, and the result written with all tags of one of them.

use crate::Res;
use crate::stack::{Picture, failed};
use fujimod_multishot::tiff::{Entry, Tiff, find};
use fujimod_multishot::{dng, ljpeg};
use rayon::prelude::*;
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

fn bad(m: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m.into())
}

/// Where the tiles are.
struct Layout {
    w: usize,
    h: usize,
    tw: usize,
    th: usize,
    at: Vec<u32>,
    size: Vec<u32>,
    /// Where the lists of `at` and `size` are in the file.
    lists: [usize; 2],
}

impl Layout {
    fn read(f: &mut File) -> io::Result<Self> {
        // the directories stand in front of the picture, also after exiftool
        let mut head = vec![];
        f.seek(SeekFrom::Start(0))?;
        f.take(4 << 20).read_to_end(&mut head)?;
        let not = || bad("not a merged DNG of this program");
        let t = Tiff::new(&head).map_err(|_| not())?;
        let ifd = t.first_ifd().and_then(|at| t.ifd(at)).map_err(|_| not())?;
        let entry = |tag: u16| -> io::Result<&Entry> { find(&ifd, tag).ok_or_else(not) };
        let list = |tag: u16| entry(tag).and_then(|e| t.uints(e).map_err(|_| not()));
        let one = |tag: u16| list(tag).and_then(|v| v.first().map(|v| *v as usize).ok_or_else(not));
        if !t.little || one(259)? != 7 || one(262)? != 34892 || one(277)? != 3 {
            return Err(not());
        }
        let place = |tag: u16| entry(tag).and_then(|e| t.data_at(e).map_err(|_| not()));
        let l = Self {
            w: one(256)?,
            h: one(257)?,
            tw: one(322)?,
            th: one(323)?,
            at: list(324)?,
            size: list(325)?,
            lists: [place(324)?, place(325)?],
        };
        if [l.w, l.h, l.tw, l.th].contains(&0)
            || l.at.len() != l.across() * l.h.div_ceil(l.th)
            || l.size.len() != l.at.len()
        {
            return Err(not());
        }
        Ok(l)
    }
    fn across(&self) -> usize {
        self.w.div_ceil(self.tw)
    }
}

pub struct Dng {
    file: File,
    layout: Layout,
    /// The next row of tiles, and rows that were unpacked but not yet asked
    /// for.
    next: usize,
    ready: Vec<u16>,
}

impl Dng {
    pub fn open(path: &Path) -> Res<Self> {
        let open = || -> io::Result<Self> {
            let mut file = File::open(path)?;
            let layout = Layout::read(&mut file)?;
            Ok(Self {
                file,
                layout,
                next: 0,
                ready: vec![],
            })
        };
        open().map_err(failed(format!("{} can't be read", path.display())))
    }

    fn unpack(&mut self) -> io::Result<()> {
        let Layout { w, h, tw, th, .. } = self.layout;
        let (across, first) = (self.layout.across(), self.next * self.layout.across());
        let mut packed = vec![];
        for i in first..first + across {
            let mut b = vec![0; self.layout.size[i] as usize];
            self.file.seek(SeekFrom::Start(self.layout.at[i] as u64))?;
            self.file.read_exact(&mut b).map_err(|e| {
                if e.kind() == io::ErrorKind::UnexpectedEof {
                    bad("the file is cut off")
                } else {
                    e
                }
            })?;
            packed.push(b);
        }
        let tiles = packed
            .par_iter()
            .map(|b| ljpeg::decode(b).map_err(|e| bad(format!("the file is damaged ({e})"))))
            .collect::<io::Result<Vec<_>>>()?;
        if tiles.iter().any(|t| (t.0, t.1) != (tw, th)) {
            return Err(bad("the file is damaged (a tile of the wrong size)"));
        }
        for y in 0..th.min(h - self.next * th) {
            for (i, t) in tiles.iter().enumerate() {
                self.ready
                    .extend_from_slice(&t.2[y * tw * 3..][..tw.min(w - i * tw) * 3]);
            }
        }
        self.next += 1;
        Ok(())
    }
}

impl Picture for Dng {
    fn size(&self) -> [usize; 2] {
        [self.layout.w, self.layout.h]
    }
    fn read(&mut self, _: usize, to: &mut [u16]) -> io::Result<()> {
        while self.ready.len() < to.len() {
            self.unpack()?;
        }
        to.copy_from_slice(&self.ready[..to.len()]);
        self.ready.drain(..to.len());
        Ok(())
    }
}

/// A file that has another name until it is complete, and goes away if it never
/// is.
pub struct Unfinished {
    pub part: PathBuf,
    path: PathBuf,
}

impl Unfinished {
    pub fn new(path: &Path) -> Self {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        Self {
            part: path.with_file_name(format!(".{name}.{}.unfinished", std::process::id())),
            path: path.into(),
        }
    }
    pub fn done(self) -> io::Result<()> {
        if crate::files::taken(&self.path) {
            return Err(io::Error::other(format!(
                "{} is already there",
                self.path.display()
            )));
        }
        std::fs::rename(&self.part, &self.path)
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.part);
    }
}

/// Writes a DNG whose directories are those of `like`, byte for byte, apart
/// from where the tiles are.
pub struct DngWriter {
    out: BufWriter<File>,
    name: Unfinished,
    head: Vec<u8>,
    layout: Layout,
    end: u64,
    at: Vec<u32>,
    size: Vec<u32>,
    wait: Vec<u16>,
}

impl DngWriter {
    pub fn new(path: &Path, like: &Path) -> Res<Self> {
        let from = || -> io::Result<(Layout, Vec<u8>)> {
            let mut f = File::open(like)?;
            let l = Layout::read(&mut f)?;
            let mut head = vec![0; *l.at.iter().min().unwrap() as usize];
            if l.lists.iter().any(|p| p + 4 * l.at.len() > head.len()) {
                return Err(bad("the list of the tiles is behind the picture"));
            }
            f.seek(SeekFrom::Start(0))?;
            f.read_exact(&mut head)?;
            Ok((l, head))
        };
        let (layout, head) = from().map_err(failed(format!("{} can't be read", like.display())))?;
        let name = Unfinished::new(path);
        let mut out = File::create(&name.part)
            .map(|f| BufWriter::with_capacity(1 << 20, f))
            .map_err(failed(format!("{} can't be written", path.display())))?;
        out.write_all(&head)
            .map_err(failed(format!("{} can't be written", path.display())))?;
        Ok(Self {
            out,
            name,
            end: head.len() as u64,
            head,
            layout,
            at: vec![],
            size: vec![],
            wait: vec![],
        })
    }

    fn pack(&mut self, px: &[u16]) -> io::Result<()> {
        let Layout { w, tw, th, .. } = self.layout;
        let rows = px.len() / (w * 3);
        for b in dng::pack_tiles(px, w, rows, [tw, th])? {
            self.at.push(
                u32::try_from(self.end)
                    .map_err(|_| io::Error::other("the picture is too large for a DNG"))?,
            );
            self.size.push(b.len() as u32);
            self.out.write_all(&b)?;
            self.end += b.len() as u64;
            if self.end % 2 == 1 {
                self.out.write_all(&[0])?;
                self.end += 1;
            }
        }
        Ok(())
    }

    /// The next rows, as many as there are.
    pub fn add(&mut self, px: &[u16]) -> io::Result<()> {
        let n = self.layout.th * self.layout.w * 3;
        self.wait.extend_from_slice(px);
        let mut wait = std::mem::take(&mut self.wait);
        let whole = wait.len() / n * n;
        wait[..whole]
            .chunks_exact(n)
            .try_for_each(|p| self.pack(p))?;
        wait.drain(..whole);
        self.wait = wait;
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<()> {
        let rest = std::mem::take(&mut self.wait);
        if !rest.is_empty() {
            self.pack(&rest)?;
        }
        if self.at.len() != self.layout.at.len() {
            return Err(io::Error::other("rows of the picture are missing"));
        }
        for (list, at) in [&self.at, &self.size].iter().zip(self.layout.lists) {
            self.head[at..]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(*list)
                .for_each(|(b, v)| b.copy_from_slice(&v.to_le_bytes()));
        }
        self.out.seek(SeekFrom::Start(0))?;
        self.out.write_all(&self.head)?;
        self.out.flush()?;
        self.out.get_ref().sync_all()?;
        self.name.done()
    }
}
