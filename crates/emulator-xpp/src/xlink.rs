//! Word frames of the X-Processor Pro peer links (the X-mount lens and the
//! in-body stabilizer).
//!
//! A word frame is four bytes, most significant first: bit 0 error, bits 1-5
//! the 5-bit sum of the fields at bits 7, 12, 17, 22 and 27 plus bit 6, bits
//! 6-14 the command, bit 15 the acknowledge flag, bits 16-31 data. An
//! acknowledge frame is `ACK | sequence << 24 | command << 6`.

/// Acknowledge frame bits: bit 27 and the acknowledge flag.
pub const ACK: u32 = 0x0800_8000;

/// The 5-bit checksum of a frame.
pub fn checksum(word: u32) -> u32 {
    ([7, 12, 17, 22, 27]
        .iter()
        .map(|lo| word >> lo & 0x1f)
        .sum::<u32>()
        + (word >> 6 & 1))
        & 0x1f
}
/// `word` with its error bit clear and its checksum in bits 1-5.
pub fn seal(word: u32) -> u32 {
    word & !0x3f | checksum(word) << 1
}
/// The command of a frame.
pub fn command(word: u32) -> u32 {
    (word & 0x7fff) >> 6
}
/// Whether a frame is a message (not empty, not an acknowledge).
pub fn is_message(word: u32) -> bool {
    word != 0 && word & 0x8000 == 0
}
