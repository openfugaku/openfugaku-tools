//! XP5 SD boot v2: `marble_init.bin` for a startup that runs the installed firmware.
//!
//! The boot ROM loads the file to the SRAM base and enters it there. Offset zero
//! branches to the loader, placed above the stock stack and below the boot
//! workspace. The loader copies the installed header and setup from serial NOR,
//! runs them, reads `FUJIMOD.BIN` from the SD card and redirects the reset
//! stage's section 4 load to a stub that patches the loaded section.
//! `marble_init.bin` carries no firmware bytes, and nothing writes internal flash.
use super::{
    BoardLayout, CardLoader, Setup, bind_transfer_clock, branch, check_flash_lamp, extension_window,
};
use crate::image::{self, File, Result, put, require};
use fujimod_catalog_sd_boot_v2::FirmwareSdBootV2;
use serde::Deserialize;

/// A compiled loader and the offsets the packager binds in it.
struct Asset {
    image: &'static [u8],
    layout: &'static str,
}
const STANDARD: Asset = Asset {
    image: include_bytes!("../../assets/sd-boot-v2-xp5-loader.generated.bin"),
    layout: include_str!("../../assets/sd-boot-v2-xp5-loader.generated.json"),
};
/// The same sources built for size with a smaller read buffer, for the X-E5's
/// SRAM window. It keeps the SD host as the boot ROM left it and reads FAT32 only.
const XE5: Asset = Asset {
    image: include_bytes!("../../assets/sd-boot-v2-xp5-xe5-loader.generated.bin"),
    layout: include_str!("../../assets/sd-boot-v2-xp5-xe5-loader.generated.json"),
};

fn asset(loader: CardLoader) -> Result<&'static Asset> {
    match loader {
        CardLoader::Standard => Ok(&STANDARD),
        CardLoader::Xe5 => Ok(&XE5),
        CardLoader::Xm5 => Err(image::Error::Invalid(
            "No XP5 SD boot v2 loader is built for this body's card loader".into(),
        )),
    }
}

/// The binding layout this packager fills (`abi` is its first field).
const BINDING_ABI: u64 = 1;
const BINDING_WORDS: usize = 54;
const FIRMWARE_ID_BYTES: usize = 32;
pub(super) const BINDING_BYTES: usize = 8 * BINDING_WORDS + FIRMWARE_ID_BYTES;
/// Where the boot ROM keeps the flash header, from the SRAM base.
const HEADER_COPY: u64 = 0x3a800;
/// First address of the boot ROM's workspace, from the SRAM base.
pub(super) const WORKSPACE: u64 = 0x38800;
/// Polls before a flash or SD card operation is abandoned.
const POLLS: u64 = 1_000_000;
const SD_STARTUP_MS: u64 = 500;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Layout {
    schema: u32,
    image_bytes: usize,
    symbols: Symbols,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Symbols {
    sdb2_entry: usize,
    sdb2_binding: usize,
    setup_sd_board: usize,
}

/// The binding words that hold a fact of the processor, equal on every body, and
/// the first address the copied setup must not reach.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Processor {
    /// Controller, aperture, window mask, clock and clock commit.
    flash: [u64; 5],
    /// Six address, value pairs.
    pins: Vec<u64>,
    lamp: [u64; 8],
    setup_flash_offset: u64,
    pub setup_base: u64,
    setup_limit: u64,
}

/// The binding words that differ between bodies; all zero in a stage that finds
/// its body when it runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Body {
    header_crc32: u64,
    pub setup_size: u64,
    pub setup_crc32: u64,
    pub initializer_call: u64,
    pub initializer_call_word: u64,
    initializer: u64,
    pub delay: u64,
    /// From the reset stage to the staging buffer, in the binding's order.
    install: [u64; 14],
}

/// The two halves of a body's binding, from its XP5 setup facts and its SD boot
/// v2 facts (validated by the caller), for a loader that starts at `limit`.
pub(super) fn facts_binding(
    setup: &Setup,
    facts: &FirmwareSdBootV2,
    limit: u64,
) -> Result<(Processor, Body)> {
    check_flash_lamp(&setup.flash, &setup.lamp)?;
    let initializer_call = setup.base + setup.bootstrap_offset as u64 - 0x800 + 36;
    require(
        setup.base == facts.setup.load_address
            && setup.low_length as u64 == facts.setup.size
            && setup.reset_copy_size as u64 == facts.reset_stage.size
            && facts.initializer_call.address == initializer_call
            && branch(initializer_call, setup.initializer.address as u64, true)?
                == facts.initializer_call.word,
        "The SD boot v2 facts differ from the XP5 setup facts",
    )?;
    let flash = &setup.flash;
    let lamp = &setup.lamp;
    let load = &facts.section4_load;
    let staging = facts.staging();
    let processor = Processor {
        flash: [
            flash.controller,
            flash.aperture,
            u64::from(flash.window_mask),
            flash.clock,
            flash.clock_commit,
        ],
        pins: flash
            .pins
            .iter()
            .flat_map(|pin| [pin.address, u64::from(pin.value)])
            .collect(),
        lamp: [
            lamp.pio_base,
            lamp.clock_address,
            u64::from(lamp.clock_mask),
            lamp.reset_address,
            u64::from(lamp.reset_mask),
            u64::from(lamp.green_port),
            u64::from(lamp.red_port),
            u64::from(lamp.pin),
        ],
        setup_flash_offset: facts.setup.flash_offset,
        setup_base: setup.base,
        setup_limit: limit,
    };
    let body = Body {
        header_crc32: u64::from(facts.header.crc32),
        setup_size: facts.setup.size,
        setup_crc32: u64::from(facts.setup.crc32),
        initializer_call: facts.initializer_call.address,
        initializer_call_word: u64::from(facts.initializer_call.word),
        initializer: setup.initializer.address as u64,
        delay: setup.delay.address as u64,
        install: [
            facts.reset_stage.load_address,
            facts.reset_stage.size,
            u64::from(facts.reset_stage.crc32),
            load.call_site,
            u64::from(load.call_word),
            load.decode,
            load.padding.address,
            load.padding.size,
            facts.section4.load_address,
            facts.section4.size,
            facts.resident_region.address,
            facts.resident_region.size,
            staging.address,
            staging.size,
        ],
    };
    Ok((processor, body))
}

/// A packed binding: every field 64 bits, in the loader's order, then the id.
pub(super) fn pack_binding(processor: &Processor, body: &Body, id: &str) -> Result<Vec<u8>> {
    let mut words = vec![BINDING_ABI];
    words.extend(processor.flash);
    words.push(POLLS);
    words.extend(&processor.pins);
    words.extend(processor.lamp);
    words.extend([
        processor.setup_base + HEADER_COPY,
        body.header_crc32,
        processor.setup_flash_offset,
        processor.setup_base,
        body.setup_size,
        body.setup_crc32,
        processor.setup_limit,
        body.initializer_call,
        body.initializer_call_word,
        body.initializer,
        body.delay,
    ]);
    words.extend(body.install);
    words.extend([POLLS, SD_STARTUP_MS]);
    require(
        words.len() == BINDING_WORDS && id.len() < FIRMWARE_ID_BYTES,
        "XP5 SD boot v2 binding differs",
    )?;
    let mut bytes: Vec<u8> = words.iter().flat_map(|v| v.to_le_bytes()).collect();
    bytes.extend_from_slice(id.as_bytes());
    bytes.resize(BINDING_BYTES, 0);
    Ok(bytes)
}

/// Fill the binding template at `at`, which holds its layout version alone.
pub(super) fn put_binding(program: &mut [u8], at: usize, binding: &[u8]) -> Result<()> {
    let template = image::extent(program, at, binding.len())?;
    require(
        template[..8] == BINDING_ABI.to_le_bytes() && template[8..].iter().all(|v| *v == 0),
        "XP5 SD boot v2 binding template changed",
    )?;
    program[at..at + binding.len()].copy_from_slice(binding);
    Ok(())
}

/// `marble_init.bin`: a branch at offset zero to `program`, `offset` bytes above
/// the SRAM base.
pub(super) fn marble_init(base: u64, offset: usize, program: &[u8]) -> Result<File> {
    let mut file = vec![0; offset + program.len()];
    put(&mut file, 0, branch(base, base + offset as u64, false)?)?;
    file[offset..].copy_from_slice(program);
    File::new("marble_init.bin", file)
}

/// Build `marble_init.bin` from a body's XP5 setup facts and its SD boot v2 facts.
pub(crate) fn package(setup: &Setup, facts: &FirmwareSdBootV2) -> Result<Vec<File>> {
    facts.validate().map_err(image::Error::Invalid)?;
    let asset = asset(setup.card_loader)?;
    let layout: Layout =
        serde_json::from_str(asset.layout).map_err(|e| image::Error::Invalid(e.to_string()))?;
    require(
        layout.schema == 1
            && layout.image_bytes == asset.image.len()
            && layout.symbols.sdb2_entry == 0,
        "XP5 SD boot v2 loader layout differs",
    )?;
    let window = extension_window(
        setup.base,
        setup.base + facts.setup.size,
        setup.stack,
        setup.extension_alignment,
    );
    let (processor, body) = facts_binding(setup, facts, window.start)?;
    require(
        window.end == setup.base + WORKSPACE
            && window.start + asset.image.len() as u64 <= window.end,
        "XP5 SD boot v2 loader exceeds the SRAM workspace",
    )?;

    let mut program = asset.image.to_vec();
    put_binding(
        &mut program,
        layout.symbols.sdb2_binding,
        &pack_binding(&processor, &body, &facts.firmware_id)?,
    )?;

    // A stock-selector startup keeps the card routing the boot ROM left and reads the
    // card at the divider the body's stock driver programs; this startup does the same.
    let mut board = setup.board.clone();
    let mut divider = None;
    if let Some(stock) = &setup.stock_selector {
        board.operations = Vec::new();
        divider = stock.transfer_clock_divider;
    }
    BoardLayout::WithOperations.bind(&mut program, layout.symbols.setup_sd_board, &board)?;
    if let Some(divider) = divider {
        bind_transfer_clock(&mut program, divider)?;
    }
    let offset = (window.start - setup.base) as usize;
    Ok(vec![marble_init(setup.base, offset, &program)?])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_single_file_loaders_read_no_release_store() {
        let holds = |image: &[u8], text: &str| {
            image
                .windows(text.len())
                .any(|bytes| bytes == text.as_bytes())
        };
        let store = ["/boot/fujimod.bin", "FUJIMOD/SYSTEM", "A.JSN", "B.JSN"];
        for loader in [CardLoader::Standard, CardLoader::Xe5] {
            let image = asset(loader).unwrap().image;
            assert!(holds(image, "FUJIMOD.BIN"));
            assert!(!store.iter().any(|path| holds(image, path)));
        }
        let stage2 = include_bytes!("../../assets/sd-boot-v2-xp5-stage2.generated.bin");
        assert!(!holds(stage2, "FUJIMOD.BIN"));
        for path in store {
            assert!(holds(stage2, path), "{path}");
        }
    }

    #[test]
    fn a_card_loader_without_a_v2_build_is_refused() {
        let error = match asset(CardLoader::Xm5) {
            Ok(_) => panic!("the xm5 card loader has no SD boot v2 build"),
            Err(error) => error.to_string(),
        };
        assert_eq!(
            error,
            "No XP5 SD boot v2 loader is built for this body's card loader"
        );
    }
}
