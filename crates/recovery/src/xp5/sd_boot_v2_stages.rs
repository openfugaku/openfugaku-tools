//! XP5 SD boot v2 in two stages: one `marble_init.bin` and one `FM_XP5.BIN` for
//! every body they are bound to.
//!
//! Stage 1 is `marble_init.bin`, SRAM code. It copies the installed setup from
//! serial NOR, finds it by CRC-32 in its setup table, runs it and loads stage 2.
//! Stage 2 is `FM_XP5.BIN`, DRAM code. It finds its body's binding by the CRC-32 of
//! the header and the setup, chooses a release in the store and installs its
//! stage 3. Neither file carries firmware bytes, and nothing writes internal flash.
use super::{
    Board, BoardLayout, CardLoader, ExtensionAlignment, Setup, check_transfer_clock,
    extension_window,
    sd_boot_v2::{
        BINDING_BYTES, Body, Processor, WORKSPACE, facts_binding, marble_init, pack_binding,
        put_binding,
    },
};
use crate::image::{self, File, Result, put, require, word};
use fujimod_catalog_sd_boot_v2::{Extent, FirmwareSdBootV2};
use serde::{Deserialize, de::DeserializeOwned};

/// A compiled stage and the offsets the packager binds in it.
struct Asset<'a> {
    image: &'a [u8],
    layout: &'a str,
}
const STAGE1: Asset = Asset {
    image: include_bytes!("../../assets/sd-boot-v2-xp5-stage1.generated.bin"),
    layout: include_str!("../../assets/sd-boot-v2-xp5-stage1.generated.json"),
};
const STAGE2: Asset = Asset {
    image: include_bytes!("../../assets/sd-boot-v2-xp5-stage2.generated.bin"),
    layout: include_str!("../../assets/sd-boot-v2-xp5-stage2.generated.json"),
};

/// Where stage 1 starts, from the SRAM base: the first page above the highest stock
/// setup stack of the X-Processor 5 bodies. It ends at the boot ROM's workspace.
const STAGE1_START: u64 = 0x31000;
/// The binding id of stage 1, which serves no single firmware.
const STAGE1_ID: &str = "xp5";
/// Stage 1's setup table: rows of eight 32-bit words, a zero row ends it.
const SETUP_ROWS: usize = 16;
const SETUP_ROW_BYTES: usize = 32;
/// Stage 2's table of bindings; a zero binding ends it.
const BODY_ROWS: usize = 16;
/// The DRAM stage 2 is linked for, with its zeroed data and stack.
pub(super) const STAGE2_MEMORY: Extent = Extent {
    address: 0x760_0000,
    size: 0x10_0000,
};
const STAGE2_MAGIC: &[u8; 8] = b"FMXP5S2\0";
const STAGE2_VERSION: u32 = 1;
const STAGE2_CRC32: usize = 12;
const STAGE2_HEADER_BYTES: u32 = 32;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Layout<Symbols> {
    schema: u32,
    image_bytes: usize,
    image_sha256: String,
    symbols: Symbols,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stage1Symbols {
    sdb2_entry: usize,
    sdb2_binding: usize,
    setup_sd_board: usize,
    stage1_setups: usize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stage2Symbols {
    fm_xp5_bodies: usize,
}

impl Asset<'_> {
    /// A copy of the image and its symbols, after checking the image against its layout.
    fn open<Symbols: DeserializeOwned>(&self) -> Result<(Vec<u8>, Symbols)> {
        let layout: Layout<Symbols> =
            serde_json::from_str(self.layout).map_err(|e| image::Error::Invalid(e.to_string()))?;
        require(
            layout.schema == 1
                && layout.image_bytes == self.image.len()
                && layout.image_sha256 == fujimod_firmware::sha256(self.image),
            "An XP5 SD boot v2 stage differs from its layout",
        )?;
        Ok((self.image.to_vec(), layout.symbols))
    }
}

/// What the two stages take from one body.
struct Bound {
    processor: Processor,
    body: Body,
    board: Board,
    divider: u8,
    /// Keep the SD host as the boot ROM left it.
    inherited_host: bool,
    firmware_id: String,
}

fn bind(setup: &Setup, facts: &FirmwareSdBootV2) -> Result<Bound> {
    let refuse = |message: &str| {
        Err(image::Error::Invalid(format!(
            "{}: {message}",
            facts.firmware_id
        )))
    };
    facts.validate().map_err(image::Error::Invalid)?;
    let inherited_host = match setup.card_loader {
        CardLoader::Standard => false,
        CardLoader::Xe5 => true,
        CardLoader::Xm5 => {
            return refuse("no XP5 SD boot v2 stage is built for this body's SD card loader");
        }
    };
    // Stage 1 has no board operations. It starts the SD card on the routing the boot
    // ROM left, as a stock-selector startup does.
    if !inherited_host && (setup.stock_selector.is_none() || !setup.host_prelude.is_empty()) {
        return refuse("SD boot v2 stage 1 cannot run this body's SD board operations");
    }
    let limit = setup.base + STAGE1_START;
    let window = extension_window(
        setup.base,
        setup.base + facts.setup.size,
        setup.stack,
        ExtensionAlignment::Page4KiB,
    );
    if window.start > limit {
        return refuse("the stock setup reaches into SD boot v2 stage 1");
    }
    let taken = facts
        .sections
        .iter()
        .map(|row| (row.address, row.size))
        .chain(
            [&facts.resident_region, &facts.staging()].map(|extent| (extent.address, extent.size)),
        )
        .chain([(facts.reset_stage.load_address, facts.reset_stage.size)]);
    for (address, size) in taken {
        if in_stage2_memory(address, size) {
            return refuse("SD boot v2 stage 2 overlaps memory this firmware uses");
        }
    }
    let divider = setup
        .stock_selector
        .as_ref()
        .and_then(|stock| stock.transfer_clock_divider)
        .unwrap_or(1);
    check_transfer_clock(divider)?;
    let (processor, body) = facts_binding(setup, facts, limit)?;
    Ok(Bound {
        processor,
        body,
        board: Board {
            operations: Vec::new(),
            ..setup.board.clone()
        },
        divider,
        inherited_host,
        firmware_id: facts.firmware_id.clone(),
    })
}

pub(super) fn in_stage2_memory(address: u64, size: u64) -> bool {
    address < STAGE2_MEMORY.address + STAGE2_MEMORY.size
        && STAGE2_MEMORY.address < address.saturating_add(size)
}

/// Fill the zero template at `at`.
fn put_table(program: &mut [u8], at: usize, capacity: usize, rows: &[u8]) -> Result<()> {
    require(
        rows.len() <= capacity
            && image::extent(program, at, capacity)?
                .iter()
                .all(|v| *v == 0),
        "An XP5 SD boot v2 stage table differs",
    )?;
    program[at..at + rows.len()].copy_from_slice(rows);
    Ok(())
}

fn setup_row(bound: &Bound) -> Result<Vec<u8>> {
    let body = &bound.body;
    let mut row = Vec::with_capacity(SETUP_ROW_BYTES);
    for value in [
        body.setup_crc32,
        body.setup_size,
        body.initializer_call,
        body.initializer_call_word,
        body.delay,
        u64::from(bound.divider),
        u64::from(bound.inherited_host),
        0,
    ] {
        let value = u32::try_from(value).map_err(|_| {
            image::Error::Invalid(format!(
                "{}: a setup fact exceeds 32 bits",
                bound.firmware_id
            ))
        })?;
        row.extend(value.to_le_bytes());
    }
    Ok(row)
}

fn stage1(asset: &Asset, bodies: &[Bound]) -> Result<File> {
    let (mut program, symbols) = asset.open::<Stage1Symbols>()?;
    require(
        symbols.sdb2_entry == 0 && STAGE1_START + program.len() as u64 <= WORKSPACE,
        "XP5 SD boot v2 stage 1 exceeds its SRAM window",
    )?;
    let shared = &bodies[0];
    let same = |bound: &Bound| {
        bound.processor == shared.processor
            && bound.board.host == shared.board.host
            && bound.board.timeout_setting == shared.board.timeout_setting
    };
    require(
        bodies.iter().all(same),
        "The bodies differ in a fact SD boot v2 stage 1 holds once",
    )?;
    let binding = pack_binding(&shared.processor, &Body::default(), STAGE1_ID)?;
    put_binding(&mut program, symbols.sdb2_binding, &binding)?;
    BoardLayout::HostOnly.bind(&mut program, symbols.setup_sd_board, &shared.board)?;
    let rows = bodies.iter().map(setup_row).collect::<Result<Vec<_>>>()?;
    put_table(
        &mut program,
        symbols.stage1_setups,
        SETUP_ROWS * SETUP_ROW_BYTES,
        &rows.concat(),
    )?;
    marble_init(shared.processor.setup_base, STAGE1_START as usize, &program)
}

fn stage2(asset: &Asset, bodies: &[Bound]) -> Result<File> {
    let (mut file, symbols) = asset.open::<Stage2Symbols>()?;
    let length = file.len() as u32;
    let field = |n: usize| word(&file, 8 + 4 * n);
    // The version, a zero CRC-32, the file's size, its memory with the zeroed part, then
    // the load address and the entry.
    let (memory, address, entry) = (field(3)?, u64::from(field(4)?), u64::from(field(5)?));
    let code = STAGE2_MEMORY.address + u64::from(STAGE2_HEADER_BYTES)
        ..STAGE2_MEMORY.address + u64::from(length);
    require(
        image::extent(&file, 0, 8)? == STAGE2_MAGIC
            && field(0)? == STAGE2_VERSION
            && field(1)? == 0
            && field(2)? == length
            && length.is_multiple_of(4)
            && address == STAGE2_MEMORY.address
            && entry.is_multiple_of(4)
            && code.contains(&entry),
        "The XP5 SD boot v2 stage 2 header differs",
    )?;
    require(
        memory >= length && memory.is_multiple_of(4) && u64::from(memory) <= STAGE2_MEMORY.size,
        "XP5 SD boot v2 stage 2 exceeds its DRAM",
    )?;
    let rows = bodies
        .iter()
        .map(|bound| pack_binding(&bound.processor, &bound.body, &bound.firmware_id))
        .collect::<Result<Vec<_>>>()?;
    put_table(
        &mut file,
        symbols.fm_xp5_bodies,
        BODY_ROWS * BINDING_BYTES,
        &rows.concat(),
    )?;
    let crc32 = crate::xp4::crc32(&file);
    put(&mut file, STAGE2_CRC32, crc32)?;
    File::new("FM_XP5.BIN", file)
}

/// `marble_init.bin` and `FM_XP5.BIN` for `bodies`, in the order given.
pub(crate) fn package(bodies: &[(&Setup, &FirmwareSdBootV2)]) -> Result<Vec<File>> {
    build(&STAGE1, &STAGE2, bodies)
}

fn build(
    first: &Asset,
    second: &Asset,
    bodies: &[(&Setup, &FirmwareSdBootV2)],
) -> Result<Vec<File>> {
    require(
        (1..=SETUP_ROWS.min(BODY_ROWS)).contains(&bodies.len()),
        "The SD boot v2 stages take 1 to 16 bodies",
    )?;
    let bodies = bodies
        .iter()
        .map(|(setup, facts)| bind(setup, facts))
        .collect::<Result<Vec<_>>>()?;
    for (n, bound) in bodies.iter().enumerate() {
        if let Some(other) = bodies[..n]
            .iter()
            .find(|other| other.body.setup_crc32 == bound.body.setup_crc32)
        {
            return Err(image::Error::Invalid(format!(
                "{} and {} have the same stock setup",
                other.firmware_id, bound.firmware_id
            )));
        }
    }
    Ok(vec![stage1(first, &bodies)?, stage2(second, &bodies)?])
}

#[cfg(test)]
mod tests;
