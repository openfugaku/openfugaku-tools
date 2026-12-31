//! Lossless JPEG (SOF3) of 16-bit pixels with three samples each, as a DNG
//! holds it in its tiles: one scan, no restarts, a Huffman table per sample.
//! The encoder counts what each of the seven predictors would cost and takes
//! the cheapest. The decoder reads what the encoder writes; it is there to
//! compare every tile with its source before the tile is written.

/// Samples per pixel.
pub const N: usize = 3;
/// Classes of differences: the number of bits of its size, 0 to 16.
const CLASSES: usize = 17;

/// What pixel (x, y) is predicted from; `a` left, `b` above, `c` above left.
#[inline(always)]
fn predict(kind: u8, a: i32, b: i32, c: i32) -> i32 {
    match kind {
        1 => a,
        2 => b,
        3 => c,
        4 => a + b - c,
        5 => a + ((b - c) >> 1),
        6 => b + ((a - c) >> 1),
        _ => (a + b) >> 1,
    }
}

#[inline(always)]
fn class(d: i16) -> u8 {
    // -32768 stands for +32768 too (all is modulo 2^16) and has class 16
    (16 - d.unsigned_abs().leading_zeros()) as u8
}

/// The differences of row y: the first row from the left, the first pixel of
/// the others from above.
fn row(px: &[u16], w: usize, y: usize, kind: u8, out: &mut [i16]) {
    let s = w * N;
    let now = &px[y * s..][..s];
    if y == 0 {
        for i in 0..s {
            out[i] = now[i].wrapping_sub(if i < N { 1 << 15 } else { now[i - N] }) as i16;
        }
        return;
    }
    let up = &px[(y - 1) * s..][..s];
    for i in 0..N {
        out[i] = now[i].wrapping_sub(up[i]) as i16;
    }
    // one loop per predictor, so that each is vectorized
    macro_rules! rest {
        ($k:literal) => {
            for (((o, x), l), u) in out[N..]
                .iter_mut()
                .zip(&now[N..])
                .zip(&now[..s - N])
                .zip(up.windows(N + 1))
            {
                *o = (*x as i32 - predict($k, *l as i32, u[N] as i32, u[0] as i32)) as i16;
            }
        };
    }
    match kind {
        1 => rest!(1),
        2 => rest!(2),
        3 => rest!(3),
        4 => rest!(4),
        5 => rest!(5),
        6 => rest!(6),
        _ => rest!(7),
    }
}

/// Lengths of an optimal prefix code with at most 16 bits that leaves the code
/// of all ones unused, as JPEG asks. Classes that do not occur get 0.
fn lengths(counts: &[u32; CLASSES]) -> [u8; CLASSES] {
    let mut counts = counts.map(|c| c as u64);
    loop {
        // the extra class never occurs, so its code is the longest, and the
        // last of these is the one of all ones
        let mut nodes: Vec<(u64, Vec<usize>)> = vec![(0, vec![CLASSES])];
        nodes.extend(
            (0..CLASSES)
                .filter(|&k| counts[k] > 0)
                .map(|k| (counts[k], vec![k])),
        );
        let mut len = [0u8; CLASSES + 1];
        while nodes.len() > 1 {
            nodes.sort_by_key(|n| std::cmp::Reverse(n.0));
            let (a, b) = (nodes.pop().unwrap(), nodes.pop().unwrap());
            let all: Vec<usize> = a.1.into_iter().chain(b.1).collect();
            all.iter().for_each(|&k| len[k] += 1);
            nodes.push((a.0 + b.0, all));
        }
        if len.iter().all(|&l| l <= 16) {
            return std::array::from_fn(|k| len[k]);
        }
        counts
            .iter_mut()
            .filter(|c| **c > 0)
            .for_each(|c| *c = *c / 2 + 1);
    }
}

struct Table {
    len: [u8; CLASSES],
    code: [u32; CLASSES],
    /// Codes per length 1 to 16, and the classes in the order of their codes:
    /// what the file holds.
    bits: [u8; 16],
    order: Vec<u8>,
}

impl Table {
    fn new(len: [u8; CLASSES]) -> Self {
        let mut order: Vec<u8> = (0..CLASSES as u8)
            .filter(|&k| len[k as usize] > 0)
            .collect();
        order.sort_by_key(|&k| (len[k as usize], k));
        let (mut bits, mut code, mut next, mut last) = ([0u8; 16], [0u32; CLASSES], 0u32, 0u8);
        for &k in &order {
            let l = len[k as usize];
            next <<= l - last;
            (code[k as usize], last) = (next, l);
            next += 1;
            bits[l as usize - 1] += 1;
        }
        Self {
            len,
            code,
            bits,
            order,
        }
    }
}

struct Bits {
    out: Vec<u8>,
    hold: u64,
    n: u32,
}

impl Bits {
    /// At most 32 bits at once.
    #[inline(always)]
    fn put(&mut self, v: u32, n: u32) {
        self.hold = self.hold << n | v as u64;
        self.n += n;
        if self.n >= 32 {
            self.n -= 32;
            let word = ((self.hold >> self.n) as u32).to_be_bytes();
            if word.contains(&0xff) {
                word.iter().for_each(|&b| self.byte(b));
            } else {
                self.out.extend_from_slice(&word);
            }
        }
    }
    fn byte(&mut self, b: u8) {
        self.out.push(b);
        if b == 0xff {
            self.out.push(0);
        }
    }
    fn finish(mut self) -> Vec<u8> {
        let pad = (8 - self.n % 8) % 8;
        self.put((1 << pad) - 1, pad);
        while self.n > 0 {
            self.n -= 8;
            self.byte((self.hold >> self.n) as u8);
        }
        self.out
    }
}

/// `px` holds w * h pixels of three samples.
pub fn encode(px: &[u16], w: usize, h: usize) -> Vec<u8> {
    assert!(w > 0 && h > 0 && w <= 65535 && h <= 65535 && px.len() == w * h * N);
    let mut d = vec![0i16; w * N];
    let mut best: Option<(u64, u8, [Table; N])> = None;
    for kind in 1..=7u8 {
        let mut counts = [[0u32; CLASSES]; N];
        for y in 0..h {
            row(px, w, y, kind, &mut d);
            for p in d.as_chunks::<N>().0 {
                (0..N).for_each(|k| counts[k][class(p[k]) as usize] += 1);
            }
        }
        let tables = counts.map(|c| Table::new(lengths(&c)));
        let cost = (0..N)
            .map(|k| {
                (0..CLASSES)
                    .map(|c| counts[k][c] as u64 * (tables[k].len[c] as u64 + c as u64 % 16))
                    .sum::<u64>()
            })
            .sum();
        if best.as_ref().is_none_or(|b| cost < b.0) {
            best = Some((cost, kind, tables));
        }
    }
    let (cost, kind, tables) = best.unwrap();

    let mut out = Vec::with_capacity(cost as usize / 8 + cost as usize / 400 + 400);
    out.extend_from_slice(&[0xff, 0xd8, 0xff, 0xc3, 0, 8 + 3 * N as u8, 16]);
    out.extend_from_slice(&(h as u16).to_be_bytes());
    out.extend_from_slice(&(w as u16).to_be_bytes());
    out.push(N as u8);
    (0..N as u8).for_each(|k| out.extend_from_slice(&[k, 0x11, 0]));
    let size = 2 + tables.iter().map(|t| 17 + t.order.len()).sum::<usize>();
    out.extend_from_slice(&[0xff, 0xc4]);
    out.extend_from_slice(&(size as u16).to_be_bytes());
    for (k, t) in tables.iter().enumerate() {
        out.push(k as u8);
        out.extend_from_slice(&t.bits);
        out.extend_from_slice(&t.order);
    }
    out.extend_from_slice(&[0xff, 0xda, 0, 6 + 2 * N as u8, N as u8]);
    (0..N as u8).for_each(|k| out.extend_from_slice(&[k, k << 4]));
    out.extend_from_slice(&[kind, 0, 0]);

    let mut bits = Bits { out, hold: 0, n: 0 };
    for y in 0..h {
        row(px, w, y, kind, &mut d);
        for p in d.as_chunks::<N>().0 {
            for (t, &v) in tables.iter().zip(p) {
                let c = class(v) as usize;
                let extra = c as u32 % 16;
                let low = (v as i32 - (v < 0) as i32) as u32 & ((1u32 << extra) - 1);
                bits.put(t.code[c] << extra | low, t.len[c] as u32 + extra);
            }
        }
    }
    let mut out = bits.finish();
    out.extend_from_slice(&[0xff, 0xd9]);
    out
}

/// Reads what `encode` writes: width, height, samples.
pub fn decode(b: &[u8]) -> Result<(usize, usize, Vec<u16>), String> {
    let short = || "lossless JPEG is cut short".to_string();
    let two = |at: usize| {
        b.get(at..at + 2)
            .map(|v| u16::from_be_bytes([v[0], v[1]]) as usize)
            .ok_or_else(short)
    };
    if two(0)? != 0xffd8 {
        return Err("not a JPEG".into());
    }
    let (mut at, mut w, mut h) = (2, 0, 0);
    // per sample: for the next 16 bits, the code's length and class
    let mut tables: Vec<Vec<(u8, u8)>> = vec![vec![]; N];
    let kind = loop {
        let (marker, len) = (two(at)?, two(at + 2)?);
        let s = b.get(at + 4..at + 2 + len).ok_or_else(short)?;
        at += 2 + len;
        match marker {
            0xffc3 => {
                if s.len() != 6 + 3 * N || s[0] != 16 || s[5] != N as u8 {
                    return Err("not 16 bits and three samples".into());
                }
                (h, w) = (
                    u16::from_be_bytes([s[1], s[2]]) as usize,
                    u16::from_be_bytes([s[3], s[4]]) as usize,
                );
            }
            0xffc4 => {
                let mut s = s;
                while s.len() >= 17 {
                    let (id, counts) = (s[0] as usize, &s[1..17]);
                    let n: usize = counts.iter().map(|&c| c as usize).sum();
                    let classes = s.get(17..17 + n).ok_or_else(short)?;
                    if id >= N || classes.iter().any(|&c| c as usize >= CLASSES) {
                        return Err("unexpected Huffman table".into());
                    }
                    let mut look = Vec::with_capacity(1 << 16);
                    let mut k = 0;
                    for (l, &c) in counts.iter().enumerate() {
                        for _ in 0..c {
                            look.resize(look.len() + (1 << (15 - l)), (l as u8 + 1, classes[k]));
                            k += 1;
                        }
                    }
                    if look.len() > 1 << 16 {
                        return Err("impossible Huffman table".into());
                    }
                    look.resize(1 << 16, (0, 0));
                    tables[id] = look;
                    s = &s[17 + n..];
                }
            }
            0xffda => {
                if s.len() != 4 + 2 * N || (0..N).any(|k| s[2 + 2 * k] != (k as u8) << 4) {
                    return Err("unexpected scan".into());
                }
                break s[1 + 2 * N];
            }
            m => return Err(format!("unexpected marker {m:#06x}")),
        }
    };
    if w == 0 || h == 0 || !(1..=7).contains(&kind) || tables.iter().any(|t| t.is_empty()) {
        return Err("incomplete lossless JPEG".into());
    }
    let (mut hold, mut n, mut over) = (0u64, 0u32, 0);
    let s = w * N;
    let mut px = vec![0u16; s * h];
    for i in 0..s * h {
        while n <= 48 {
            let v = b.get(at).copied().unwrap_or(0xff);
            if v == 0xff && b.get(at + 1) != Some(&0) {
                over += 1; // the end: a few bytes of it are looked at, never used
                hold = hold << 8 | 0xff;
            } else {
                hold = hold << 8 | v as u64;
                at += if v == 0xff { 2 } else { 1 };
            }
            n += 8;
        }
        let (len, c) = tables[i % N][(hold >> (n - 16)) as usize & 0xffff];
        if len == 0 {
            return Err("no such Huffman code".into());
        }
        n -= len as u32;
        let extra = c as u32 % 16;
        n -= extra;
        let v = (hold >> n) as u32 & ((1u32 << extra) - 1);
        let d = match c {
            0 => 0,
            16 => 1 << 15,
            _ if v >> (extra - 1) == 0 => v as i32 - (1i32 << extra) + 1,
            _ => v as i32,
        };
        let p = if i < N {
            1 << 15
        } else if i < s {
            px[i - N] as i32
        } else if i % s < N {
            px[i - s] as i32
        } else {
            predict(
                kind,
                px[i - N] as i32,
                px[i - s] as i32,
                px[i - s - N] as i32,
            )
        };
        px[i] = (p + d) as u16;
    }
    if over * 8 > n || n - over * 8 >= 8 || b.get(at..) != Some(&[0xff, 0xd9]) {
        return Err("lossless JPEG does not end where its picture ends".into());
    }
    Ok((w, h, px))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// xorshift
    fn noise(seed: u64) -> impl FnMut() -> u32 {
        let mut s = seed;
        move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 16) as u32
        }
    }

    fn there_and_back(px: &[u16], w: usize, h: usize) -> usize {
        let b = encode(px, w, h);
        let (a, c, q) = decode(&b).unwrap();
        assert!((a, c) == (w, h) && q == px, "{w} x {h}");
        b.len()
    }

    #[test]
    fn random_pixels() {
        let mut r = noise(1);
        for (w, h) in [(1, 1), (1, 7), (5, 1), (16, 16), (512, 64), (33, 9)] {
            let px: Vec<u16> = (0..w * h * N).map(|_| r() as u16).collect();
            there_and_back(&px, w, h);
        }
        // small noise on a ramp: about 5 bits per sample
        let px: Vec<u16> = (0..512 * 64 * N)
            .map(|i| (i / 40) as u16 + (r() % 32) as u16)
            .collect();
        let n = there_and_back(&px, 512, 64);
        assert!(
            n * 8 < px.len() * 7,
            "{} bits per sample",
            n as f64 * 8. / px.len() as f64
        );
    }

    #[test]
    fn flat_pixels() {
        for v in [0, 1, 32767, 32768, 65535] {
            // one bit per sample is the least
            assert!(there_and_back(&vec![v; 512 * 64 * N], 512, 64) < 512 * 64 * N / 8 + 200);
        }
    }

    #[test]
    fn greatest_steps() {
        let mut r = noise(2);
        for (lo, hi) in [
            (0, 65535),
            (0, 32768),
            (32768, 0),
            (0, 32767),
            (32767, 65535),
        ] {
            let px: Vec<u16> = (0..64 * 16 * N)
                .map(|_| if r() & 1 == 0 { lo } else { hi })
                .collect();
            there_and_back(&px, 64, 16);
            let px: Vec<u16> = (0..64 * 16 * N)
                .map(|i| {
                    if (i / N + i / N / 64).is_multiple_of(2) {
                        lo
                    } else {
                        hi
                    }
                })
                .collect();
            there_and_back(&px, 64, 16);
        }
    }

    #[test]
    fn every_class() {
        // each difference class with both signs, very unevenly often, so that
        // the longest codes occur
        let mut r = noise(3);
        let px: Vec<u16> = (0..512 * 64 * N)
            .scan([0u16; N], |s, i| {
                let c = (r().trailing_zeros()).min(16);
                let d = if c == 16 {
                    32768
                } else {
                    (1u32 << c) >> 1 | (r() & ((1u32 << c) - 1) >> 1)
                };
                s[i % N] = if r() & 1 == 0 {
                    s[i % N].wrapping_add(d as u16)
                } else {
                    s[i % N].wrapping_sub(d as u16)
                };
                Some(s[i % N])
            })
            .collect();
        let b = encode(&px, 512, 64);
        assert_eq!(decode(&b).unwrap().2, px);
    }

    #[test]
    fn code_lengths() {
        // Fibonacci counts ask for longer codes than 16 bits
        let mut c = [1u32; CLASSES];
        (2..CLASSES).for_each(|k| c[k] = c[k - 1] + c[k - 2]);
        for c in [
            c,
            [1; CLASSES],
            std::array::from_fn(|k| (k == 5) as u32),
            std::array::from_fn(|k| 1 << k),
        ] {
            let l = lengths(&c);
            assert!((0..CLASSES).all(|k| (l[k] > 0) == (c[k] > 0) && l[k] <= 16));
            // room for the code of all ones
            assert!(
                l.iter()
                    .filter(|&&l| l > 0)
                    .map(|&l| 1u32 << (16 - l))
                    .sum::<u32>()
                    < 1 << 16
            );
            let t = Table::new(l);
            assert!((0..CLASSES).all(|k| l[k] == 0 || t.code[k] < (1 << l[k]) - 1));
        }
    }

    #[test]
    fn broken_files() {
        let px: Vec<u16> = (0..64 * 16 * N).map(|i| (i * i) as u16).collect();
        let b = encode(&px, 64, 16);
        for n in [0, 3, 40, b.len() / 2, b.len() - 2] {
            assert!(decode(&b[..n]).is_err(), "cut to {n}");
        }
    }
}
