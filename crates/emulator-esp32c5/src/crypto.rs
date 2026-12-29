//! The SHA, AES, big-number and elliptic-curve accelerators. Operations
//! complete at once; results and register effects are the hardware's.
//! Layouts: sha_reg.h, aes_reg.h, rsa_reg.h, ecc_mult_reg.h.
use crate::{
    dma::{self, Dma, Space},
    registers::Registers,
};
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit, generic_array::GenericArray};
use num_bigint::BigUint;

const AES: u32 = 0x6008_8000;
const SHA: u32 = 0x6008_9000;
const RSA: u32 = 0x6008_a000;
const ECC: u32 = 0x6008_b000;

/// interrupts.h ETS_AES_INTR_SOURCE, SHA, RSA, ECC.
const SOURCES: [usize; 4] = [78, 79, 80, 81];

#[derive(Default)]
pub struct Crypto {
    aes_done: bool,
    sha_done: bool,
    rsa_done: bool,
}

fn load(regs: &Registers, address: u32, bytes: usize) -> Vec<u8> {
    (0..bytes as u32 / 4)
        .flat_map(|word| regs.get(address + 4 * word).to_le_bytes())
        .collect()
}

fn store(regs: &mut Registers, address: u32, bytes: &[u8]) {
    for (index, word) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let word = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
        regs.set(address + 4 * index as u32, word);
    }
}

fn number(regs: &Registers, address: u32, bytes: usize) -> BigUint {
    BigUint::from_bytes_le(&load(regs, address, bytes))
}

fn store_number(regs: &mut Registers, address: u32, value: &BigUint, bytes: usize) {
    let mut out = value.to_bytes_le();
    out.resize(bytes, 0);
    store(regs, address, &out);
}

impl Crypto {
    /// Operand memories, which the headers name only by their first word.
    pub fn is_memory(address: u32) -> bool {
        (AES + 0x50..AES + 0x90).contains(&address)
            || (SHA + 0x40..SHA + 0x100).contains(&address)
            || (RSA..RSA + 0x800).contains(&address)
            || (ECC + 0x100..ECC + 0x220).contains(&address)
    }

    pub fn read(address: u32) -> Option<u32> {
        // Memory initialization finished; no operation in progress.
        (address == RSA + 0x808 || address == RSA + 0x818).then_some(1)
    }

    pub fn sources(&self, regs: &Registers) -> [(usize, bool); 4] {
        [
            (SOURCES[0], self.aes_done && regs.get(AES + 0xb0) & 1 != 0),
            (SOURCES[1], self.sha_done && regs.get(SHA + 0x28) & 1 != 0),
            (SOURCES[2], self.rsa_done && regs.get(RSA + 0x82c) & 1 != 0),
            (
                SOURCES[3],
                regs.get(ECC + 0x0c) & regs.get(ECC + 0x14) & 1 != 0,
            ),
        ]
    }

    /// React to a register write that is already stored.
    pub fn written(
        &mut self,
        address: u32,
        value: u32,
        regs: &mut Registers,
        dma: &mut Dma,
        space: &Space<'_>,
    ) -> Result<(), String> {
        let go = value & 1 != 0;
        match address {
            a if a == AES + 0x48 && go => self.aes(regs, dma, space)?,
            a if a == AES + 0xac && go => self.aes_done = false,
            a if a == AES + 0xb8 => regs.set(AES + 0x4c, 0),
            a if a == SHA + 0x10 && go => sha_registers(regs, true)?,
            a if a == SHA + 0x14 && go => sha_registers(regs, false)?,
            a if (a == SHA + 0x1c || a == SHA + 0x20) && go => {
                let block = sha_block_bytes(regs)?;
                let blocks = regs.get(SHA + 0x0c) as usize;
                let data = dma.pull(dma::SHA, blocks * block, regs, space)?;
                sha(regs, &data, a == SHA + 0x1c)?;
                self.sha_done = true;
            }
            a if a == SHA + 0x24 && go => self.sha_done = false,
            a if (RSA + 0x80c..=RSA + 0x814).contains(&a) && go => {
                rsa(regs, a - RSA)?;
                self.rsa_done = true;
            }
            a if a == RSA + 0x81c && go => self.rsa_done = false,
            a if a == ECC + 0x18 && go => regs.bits(ECC + 0x0c, 1, false),
            a if a == ECC + 0x1c && go => ecc(regs)?,
            _ => {}
        }
        Ok(())
    }

    fn aes(
        &mut self,
        regs: &mut Registers,
        dma: &mut Dma,
        space: &Space<'_>,
    ) -> Result<(), String> {
        let mode = regs.get(AES + 0x40);
        let cipher = Aes::new(regs, mode)?;
        if regs.get(AES + 0x90) & 1 == 0 {
            let mut block = [0; 16];
            block.copy_from_slice(&load(regs, AES + 0x20, 16));
            cipher.block(&mut block, mode & 4 != 0);
            store(regs, AES + 0x30, &block);
            regs.set(AES + 0x4c, 0);
            return Ok(());
        }
        let bytes = regs.get(AES + 0x98) as usize * 16;
        let mut data = dma.pull(dma::AES, bytes, regs, space)?;
        let mut iv = [0; 16];
        iv.copy_from_slice(&load(regs, AES + 0x50, 16));
        let wide = regs.get(AES + 0x9c) & 1 != 0;
        cipher.run(
            regs.get(AES + 0x94),
            mode & 4 != 0,
            wide,
            &mut iv,
            &mut data,
        )?;
        store(regs, AES + 0x50, &iv);
        dma.push(dma::AES, &data, regs, space)?;
        regs.set(AES + 0x4c, 2);
        self.aes_done = true;
        Ok(())
    }
}

enum Aes {
    Short(Box<aes::Aes128>),
    Long(Box<aes::Aes256>),
}

impl Aes {
    fn new(regs: &Registers, mode: u32) -> Result<Self, String> {
        match mode & 3 {
            0 => Ok(Self::Short(Box::new(aes::Aes128::new(
                GenericArray::from_slice(&load(regs, AES, 16)),
            )))),
            2 => Ok(Self::Long(Box::new(aes::Aes256::new(
                GenericArray::from_slice(&load(regs, AES, 32)),
            )))),
            _ => Err(format!("AES mode {mode} is not supported by the C5")),
        }
    }

    fn block(&self, block: &mut [u8; 16], decrypt: bool) {
        let block = GenericArray::from_mut_slice(block);
        match (self, decrypt) {
            (Self::Short(cipher), false) => cipher.encrypt_block(block),
            (Self::Short(cipher), true) => cipher.decrypt_block(block),
            (Self::Long(cipher), false) => cipher.encrypt_block(block),
            (Self::Long(cipher), true) => cipher.decrypt_block(block),
        }
    }

    /// aes_types.h block modes over whole blocks, leaving the next IV.
    fn run(
        &self,
        mode: u32,
        decrypt: bool,
        wide: bool,
        iv: &mut [u8; 16],
        data: &mut [u8],
    ) -> Result<(), String> {
        let xor = |block: &mut [u8; 16], with: &[u8; 16]| {
            for (byte, with) in block.iter_mut().zip(with) {
                *byte ^= with;
            }
        };
        for chunk in data.as_chunks_mut::<16>().0 {
            let mut block = [0; 16];
            block.copy_from_slice(chunk);
            let input = block;
            match mode {
                0 => self.block(&mut block, decrypt),
                1 if decrypt => {
                    self.block(&mut block, true);
                    xor(&mut block, iv);
                    *iv = input;
                }
                1 => {
                    xor(&mut block, iv);
                    self.block(&mut block, false);
                    *iv = block;
                }
                2 => {
                    self.block(iv, false);
                    xor(&mut block, iv);
                }
                3 => {
                    let mut stream = *iv;
                    self.block(&mut stream, false);
                    xor(&mut block, &stream);
                    let keep = if wide { 0 } else { 12 };
                    for byte in iv[keep..].iter_mut().rev() {
                        *byte = byte.wrapping_add(1);
                        if *byte != 0 {
                            break;
                        }
                    }
                }
                4 => {
                    for byte in &mut block {
                        let mut stream = *iv;
                        self.block(&mut stream, false);
                        let input = *byte;
                        *byte ^= stream[0];
                        iv.rotate_left(1);
                        iv[15] = if decrypt { input } else { *byte };
                    }
                }
                5 => {
                    self.block(iv, false);
                    xor(&mut block, iv);
                    *iv = if decrypt { input } else { block };
                }
                _ => return Err(format!("AES block mode {mode} is not modeled")),
            }
            chunk.copy_from_slice(&block);
        }
        Ok(())
    }
}

const SHA1: [u32; 5] = [
    0x6745_2301,
    0xefcd_ab89,
    0x98ba_dcfe,
    0x1032_5476,
    0xc3d2_e1f0,
];
const SHA224: [u32; 8] = [
    0xc105_9ed8,
    0x367c_d507,
    0x3070_dd17,
    0xf70e_5939,
    0xffc0_0b31,
    0x6858_1511,
    0x64f9_8fa7,
    0xbefa_4fa4,
];
const SHA256: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];
const SHA384: [u64; 8] = [
    0xcbbb_9d5d_c105_9ed8,
    0x629a_292a_367c_d507,
    0x9159_015a_3070_dd17,
    0x152f_ecd8_f70e_5939,
    0x6733_2667_ffc0_0b31,
    0x8eb4_4a87_6858_1511,
    0xdb0c_2e0d_64f9_8fa7,
    0x47b5_481d_befa_4fa4,
];
const SHA512: [u64; 8] = [
    0x6a09_e667_f3bc_c908,
    0xbb67_ae85_84ca_a73b,
    0x3c6e_f372_fe94_f82b,
    0xa54f_f53a_5f1d_36f1,
    0x510e_527f_ade6_82d1,
    0x9b05_688c_2b3e_6c1f,
    0x1f83_d9ab_fb41_bd6b,
    0x5be0_cd19_137e_2179,
];

/// sha_types.h: SHA1, SHA2-224, 256, then the 64-bit family.
fn sha_block_bytes(regs: &Registers) -> Result<usize, String> {
    match regs.get(SHA) {
        0..=2 => Ok(64),
        3 | 4 => Ok(128),
        mode => Err(format!("SHA mode {mode} is not modeled")),
    }
}

fn sha_registers(regs: &mut Registers, first: bool) -> Result<(), String> {
    let block = load(regs, SHA + 0x80, sha_block_bytes(regs)?);
    sha(regs, &block, first)
}

/// Compress whole blocks into the digest memory, which holds big-endian words.
fn sha(regs: &mut Registers, data: &[u8], first: bool) -> Result<(), String> {
    let mode = regs.get(SHA);
    let old = load(regs, SHA + 0x40, 64);
    if sha_block_bytes(regs)? == 64 {
        let mut state = [0u32; 8];
        for (word, bytes) in state.iter_mut().zip(old.as_chunks::<4>().0) {
            *word = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        }
        let blocks: Vec<_> = data
            .as_chunks::<64>()
            .0
            .iter()
            .map(|block| *GenericArray::from_slice(block))
            .collect();
        let words = if mode == 0 {
            let mut short = [state[0], state[1], state[2], state[3], state[4]];
            if first {
                short = SHA1;
            }
            sha1::compress(&mut short, &blocks);
            state[..5].copy_from_slice(&short);
            5
        } else {
            if first {
                state = if mode == 1 { SHA224 } else { SHA256 };
            }
            sha2::compress256(&mut state, &blocks);
            8
        };
        let out: Vec<u8> = state[..words]
            .iter()
            .flat_map(|word| word.to_be_bytes())
            .collect();
        store(regs, SHA + 0x40, &out);
    } else {
        let mut state = if mode == 3 { SHA384 } else { SHA512 };
        if !first {
            for (word, bytes) in state.iter_mut().zip(old.as_chunks::<8>().0) {
                *word = bytes
                    .iter()
                    .fold(0, |word, &byte| word << 8 | u64::from(byte));
            }
        }
        let blocks: Vec<_> = data
            .as_chunks::<128>()
            .0
            .iter()
            .map(|block| *GenericArray::from_slice(block))
            .collect();
        sha2::compress512(&mut state, &blocks);
        let out: Vec<u8> = state.iter().flat_map(|word| word.to_be_bytes()).collect();
        store(regs, SHA + 0x40, &out);
    }
    Ok(())
}

/// Modular exponentiation, modular multiplication and plain multiplication.
fn rsa(regs: &mut Registers, operation: u32) -> Result<(), String> {
    const M: u32 = RSA;
    const Z: u32 = RSA + 0x200;
    const Y: u32 = RSA + 0x400;
    const X: u32 = RSA + 0x600;
    let bytes = 4 * (regs.get(RSA + 0x804) as usize + 1);
    if bytes > 384 && operation != 0x814 || bytes > 512 {
        return Err(format!("RSA operand of {bytes} bytes"));
    }
    if operation == 0x814 {
        let half = bytes / 2;
        let product = number(regs, X, half) * number(regs, Z + half as u32, half);
        store_number(regs, Z, &product, bytes);
        return Ok(());
    }
    let (x, y, modulus) = (
        number(regs, X, bytes),
        number(regs, Y, bytes),
        number(regs, M, bytes),
    );
    if modulus == BigUint::ZERO {
        return Err("RSA operation with a zero modulus".into());
    }
    let result = if operation == 0x80c {
        x.modpow(&y, &modulus)
    } else {
        x * y % modulus
    };
    store_number(regs, Z, &result, bytes);
    Ok(())
}

/// A short Weierstrass curve with a = -3.
struct Curve {
    p: BigUint,
    b: BigUint,
    bytes: usize,
}

type Point = Option<(BigUint, BigUint)>;

impl Curve {
    fn new(length: u32) -> Result<Self, String> {
        let hex =
            |digits: &str| BigUint::parse_bytes(digits.as_bytes(), 16).expect("curve constant");
        let (p, b, bytes) = match length {
            0 => (
                "fffffffffffffffffffffffffffffffeffffffffffffffff",
                "64210519e59c80e70fa7e9ab72243049feb8deecc146b9b1",
                24,
            ),
            1 => (
                "ffffffff00000001000000000000000000000000ffffffffffffffffffffffff",
                "5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b",
                32,
            ),
            2 => (
                "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffe\
                 ffffffff0000000000000000ffffffff",
                "b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875a\
                 c656398d8a2ed19d2a85c8edd3ec2aef",
                48,
            ),
            _ => return Err("the SM2 curve is not modeled".into()),
        };
        Ok(Self {
            p: hex(p),
            b: hex(b),
            bytes,
        })
    }

    fn contains(&self, x: &BigUint, y: &BigUint) -> bool {
        let p = &self.p;
        let minus_three = p - 3u32;
        x < p && y < p && y * y % p == (x * x * x + minus_three * x + &self.b) % p
    }

    fn add(&self, left: &Point, right: &Point) -> Point {
        let (Some((x1, y1)), Some((x2, y2))) = (left, right) else {
            return left.clone().or_else(|| right.clone());
        };
        let p = &self.p;
        let (over, under) = if x1 == x2 {
            if (y1 + y2) % p == BigUint::ZERO {
                return None;
            }
            (x1 * x1 * 3u32 + p - 3u32, y1 * 2u32)
        } else {
            (y2 + p - y1, x2 + p - x1)
        };
        let slope = over * under.modinv(p)? % p;
        let x = (&slope * &slope + p + p - x1 - x2) % p;
        let y = (slope * (x1 + p - &x) + p - y1) % p;
        Some((x, y))
    }

    fn multiply(&self, k: &BigUint, point: Point) -> Point {
        let mut sum = None;
        for bit in (0..k.bits()).rev() {
            sum = self.add(&sum, &sum);
            if k.bit(bit) {
                sum = self.add(&sum, &point);
            }
        }
        sum
    }
}

fn ecc(regs: &mut Registers) -> Result<(), String> {
    const CONF: u32 = ECC + 0x1c;
    const K: u32 = ECC + 0x100;
    const PX: u32 = ECC + 0x130;
    const PY: u32 = ECC + 0x160;
    let conf = regs.get(CONF);
    let curve = Curve::new(conf >> 2 & 3)?;
    let (x, y) = (number(regs, PX, curve.bytes), number(regs, PY, curve.bytes));
    let mode = conf >> 5 & 0xf;
    let mut valid = false;
    // Work modes: multiply, verify, verify then multiply (ecc_ll.h).
    match mode {
        0 | 2 | 3 => {
            if mode != 0 {
                valid = curve.contains(&x, &y);
            }
            if mode == 0 || mode == 3 && valid {
                let k = number(regs, K, curve.bytes);
                let (x, y) = curve.multiply(&k, Some((x, y))).unwrap_or_default();
                store_number(regs, PX, &x, curve.bytes);
                store_number(regs, PY, &y, curve.bytes);
            }
        }
        _ => return Err(format!("ECC work mode {mode} is not modeled")),
    }
    regs.set(CONF, conf & !(1 | 1 << 29) | u32::from(valid) << 29);
    regs.bits(ECC + 0x0c, 1, true);
    Ok(())
}
