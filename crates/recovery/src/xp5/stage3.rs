//! The stage 3 file of XP5 SD boot v2, `/boot/fujimod.bin` in a release: a header, the
//! resident image, the section 4 words as address, old and new value, then by flag
//! the start record's place and a table of files to stage in RAM.
//!
//! The camera refuses a file that breaks any of these rules and starts stock. The
//! packager refuses it first.
use super::sd_boot_v2_stages::in_stage2_memory;
use crate::image::{Result, extent, require, word};
use fujimod_catalog_sd_boot_v2::FirmwareSdBootV2;

const MAGIC: &[u8; 8] = b"FMSDB2\0\0";
const VERSION: u32 = 1;
const HEADER_BYTES: usize = 72;
const CRC32: usize = 12;
const FIRMWARE_ID: std::ops::Range<usize> = 40..72;
const WORD_BYTES: u64 = 12;
/// The stub shows its result on the status lamp.
const FLAG_LAMP: u32 = 1;
/// The file ends with a stage table.
const FLAG_STAGE: u32 = 2;
/// The resident image confirms its start, so its starts are counted.
const FLAG_CONFIRMS: u32 = 4;
const CONFIRM_BYTES: u64 = 8;
const START_RECORD_BYTES: u64 = 76;
const TABLE_HEADER_BYTES: u64 = 8;
const REQUEST_BYTES: u64 = 48;
const REQUESTS: u64 = 4;
/// What the loader writes in front of a staged file.
const STAGED_HEADER_BYTES: u64 = 32;
const LIST_HEADER_BYTES: u64 = 16;

/// Refuse a stage 3 that this firmware's loader would refuse. The SD card paths of the
/// files it stages.
pub(crate) fn check(file: &[u8], facts: &FirmwareSdBootV2) -> Result<Vec<String>> {
    let format = "The stage 3 file differs from its header";
    require(
        file.len() >= HEADER_BYTES && file.len().is_multiple_of(4) && file[..8] == *MAGIC,
        "Not an XP5 SD boot v2 stage 3 file",
    )?;
    let at = |offset: u64| word(file, offset as usize);
    let field = |n: u64| at(8 + 4 * n).map(u64::from);
    let (length, region_bytes, count, flags) =
        (file.len() as u64, field(3)?, field(4)?, field(5)? as u32);
    let region = u64::from_le_bytes(extent(file, 32, 8)?.try_into().unwrap());
    let words_at = HEADER_BYTES as u64 + region_bytes;
    let confirm_at = words_at + count * WORD_BYTES;
    let confirms = flags & FLAG_CONFIRMS != 0;
    let table_at = confirm_at + if confirms { CONFIRM_BYTES } else { 0 };
    let staged = flags & FLAG_STAGE != 0;
    let mut sealed = file.to_vec();
    sealed[CRC32..CRC32 + 4].fill(0);
    require(
        field(0)? == u64::from(VERSION)
            && field(2)? == length
            && flags & !(FLAG_LAMP | FLAG_STAGE | FLAG_CONFIRMS) == 0
            && region_bytes.is_multiple_of(4)
            && if staged {
                table_at + TABLE_HEADER_BYTES <= length
            } else {
                table_at == length
            }
            && crate::xp4::crc32(&sealed) == word(file, CRC32)?,
        format,
    )?;
    require(
        length <= facts.staging().size,
        "The stage 3 file exceeds the loader's staging buffer",
    )?;

    let mut id = facts.firmware_id.clone().into_bytes();
    id.resize(FIRMWARE_ID.len(), 0);
    require(
        file[FIRMWARE_ID] == id,
        "The stage 3 file is for another firmware",
    )?;

    // The loader puts the word list at the top of the resident region.
    let window = &facts.resident_region;
    let list_bytes = LIST_HEADER_BYTES + count * WORD_BYTES;
    let list_at = (window.address + window.size).saturating_sub(list_bytes) & !15;
    require(
        region.is_multiple_of(4)
            && region >= window.address
            && region
                .checked_add(region_bytes)
                .is_some_and(|end| end <= list_at),
        "The stage 3 image and its word list do not fit the resident region",
    )?;
    let section = &facts.section4;
    let mut previous = None;
    for n in 0..count {
        let address = u64::from(at(words_at + n * WORD_BYTES)?);
        require(
            address.is_multiple_of(4)
                && address >= section.load_address
                && address + 4 <= section.load_address + section.size
                && previous.is_none_or(|before| before < address),
            "A stage 3 word lies outside section 4 or out of order",
        )?;
        previous = Some(address);
    }
    if confirms {
        let record = u64::from(at(confirm_at)?);
        require(
            u64::from(at(confirm_at + 4)?) == START_RECORD_BYTES
                && record.is_multiple_of(8)
                && record >= region
                && record + START_RECORD_BYTES <= region + region_bytes,
            "The stage 3 start record lies outside its image",
        )?;
    }
    if staged {
        check_table(file, table_at, facts)
    } else {
        Ok(Vec::new())
    }
}

/// Each staged file gets memory that nothing uses before it is read.
fn check_table(file: &[u8], table_at: u64, facts: &FirmwareSdBootV2) -> Result<Vec<String>> {
    let count = u64::from(word(file, table_at as usize)?);
    require(
        count <= REQUESTS
            && table_at + TABLE_HEADER_BYTES + count * REQUEST_BYTES == file.len() as u64,
        "The stage 3 file's stage table differs",
    )?;
    let mut taken: Vec<(u64, u64)> = facts
        .sections
        .iter()
        .map(|row| (row.address, row.size))
        .collect();
    let staging = facts.staging();
    taken.extend([
        (facts.reset_stage.load_address, facts.reset_stage.size),
        (facts.resident_region.address, facts.resident_region.size),
        (staging.address, staging.size),
    ]);
    let mut paths = Vec::new();
    for n in 0..count {
        let at = (table_at + TABLE_HEADER_BYTES + n * REQUEST_BYTES) as usize;
        let (address, capacity) = (u64::from(word(file, at)?), u64::from(word(file, at + 4)?));
        let path = extent(file, at + 8, REQUEST_BYTES as usize - 8)?;
        require(
            address.is_multiple_of(64)
                && capacity.is_multiple_of(64)
                && capacity > STAGED_HEADER_BYTES
                && address + capacity <= u64::from(u32::MAX)
                && path[0] != 0
                && path[path.len() - 1] == 0,
            "The stage 3 file's stage table differs",
        )?;
        require(
            !in_stage2_memory(address, capacity)
                && taken
                    .iter()
                    .all(|&(start, size)| start >= address + capacity || address >= start + size),
            "A staged file overlaps memory that is in use",
        )?;
        taken.push((address, capacity));
        let name = path.split(|byte| *byte == 0).next().unwrap_or_default();
        paths.push(String::from_utf8_lossy(name).into_owned());
    }
    Ok(paths)
}

#[cfg(test)]
mod tests;
