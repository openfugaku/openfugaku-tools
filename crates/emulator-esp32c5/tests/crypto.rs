#![cfg(not(target_arch = "wasm32"))]
//! Published vectors through the accelerators' registers.
use fujimod_emulator_cpu_unicorn::rv32::Memory;
use fujimod_emulator_esp32c5::{
    crypto::Crypto,
    dma::{Dma, Space},
    registers::Registers,
};

const AES: u32 = 0x6008_8000;
const SHA: u32 = 0x6008_9000;
const RSA: u32 = 0x6008_a000;

fn go(regs: &mut Registers, address: u32) {
    let sram = Memory::new(0x1000, 0);
    let space = Space {
        sram: &sram,
        flash: None,
        mmu: &[0; _],
    };
    Crypto::default()
        .written(address, 1, regs, &mut Dma::default(), &space)
        .expect("operation");
}

fn put(regs: &mut Registers, address: u32, bytes: &[u8]) {
    for (index, word) in bytes.as_chunks::<4>().0.iter().enumerate() {
        regs.set(address + 4 * index as u32, u32::from_le_bytes(*word));
    }
}

fn take(regs: &Registers, address: u32, bytes: u32) -> Vec<u8> {
    (0..bytes / 4)
        .flat_map(|word| regs.get(address + 4 * word).to_le_bytes())
        .collect()
}

#[test]
fn sha256_of_abc() {
    let mut regs = Registers::default();
    let mut block = [0; 64];
    block[..4].copy_from_slice(b"abc\x80");
    block[63] = 24;
    regs.set(SHA, 2);
    put(&mut regs, SHA + 0x80, &block);
    go(&mut regs, SHA + 0x10);
    let digest = take(&regs, SHA + 0x40, 32);
    assert_eq!(
        digest[..8],
        [0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea]
    );
    assert_eq!(digest[28..], [0xf2, 0x00, 0x15, 0xad]);
}

#[test]
fn aes128_block_from_fips_197() {
    let mut regs = Registers::default();
    let key: Vec<u8> = (0..16).collect();
    let plain: Vec<u8> = (0..16).map(|index| index * 0x11).collect();
    let sealed = [
        0x69, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b, 0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80, 0x70, 0xb4, 0xc5,
        0x5a,
    ];
    put(&mut regs, AES, &key);
    put(&mut regs, AES + 0x20, &plain);
    go(&mut regs, AES + 0x48);
    assert_eq!(take(&regs, AES + 0x30, 16), sealed);
    // Mode bit 2 decrypts.
    regs.set(AES + 0x40, 4);
    put(&mut regs, AES + 0x20, &sealed);
    go(&mut regs, AES + 0x48);
    assert_eq!(take(&regs, AES + 0x30, 16), plain);
}

#[test]
fn plain_multiplication() {
    let mut regs = Registers::default();
    // Two 32-byte operands: X, and one in the upper half of Z.
    regs.set(RSA + 0x804, 15);
    regs.set(RSA + 0x600, u32::MAX);
    regs.set(RSA + 0x200 + 32, u32::MAX);
    go(&mut regs, RSA + 0x814);
    assert_eq!(
        (regs.get(RSA + 0x200), regs.get(RSA + 0x204)),
        (1, 0xffff_fffe)
    );
}
