//! XP4 start from the boot ROM: the ROM reads the card's `ffinit.bin` and
//! `ffboot.bin` itself, as a camera does with its SD boot buttons held.
//!
//! Every core starts at the ROM's reset vector. No firmware image, loader
//! handoff or entry register is placed: the card's first stage trains DRAM and
//! loads the program. The firmware's [`FirmwareRomStart`] record declares what
//! that stage meets, so a body with a record needs no code here.
use fujimod_catalog::{
    reference::{MemoryKind, RegionSize, ResolvedSelection},
    rom_start::FirmwareRomStart,
};
use fujimod_catalog_configuration::ProcessorEmulation;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// The file whose presence on the card selects this start.
const FIRST_STAGE: &str = "ffinit.bin";

/// Power-controller registers the first stages read the settings header from
/// when the firmware's own profile names none: 48..=55, two bytes each.
const HEADER_REGISTER: u8 = 48;

/// One selected ROM start.
#[derive(Clone)]
pub(crate) struct RomStart {
    facts: FirmwareRomStart,
    /// The boot ROM window's base, where every core starts.
    pub entry: u64,
}

/// Whether the card holds a first stage in its root folder.
pub(crate) fn on_card<'a>(mut names: impl Iterator<Item = &'a String>) -> bool {
    names.any(|name| {
        name.trim_start_matches('/')
            .eq_ignore_ascii_case(FIRST_STAGE)
    })
}

/// The bundled ROM start record of `firmware`.
pub(crate) fn facts(firmware: &str) -> Result<Option<FirmwareRomStart>, String> {
    Ok(fujimod_catalog::ReferenceCatalog::bundled()?
        .rom_start(firmware)
        .cloned())
}

impl RomStart {
    /// Check `rom` against the firmware's record.
    pub fn new(reference: &ResolvedSelection, rom: &[u8]) -> Result<Self, String> {
        let firmware = &reference.firmware.id;
        let facts = facts(firmware)?
            .ok_or_else(|| format!("firmware {firmware} declares no ROM start facts"))?;
        let window = reference
            .soc
            .memory_regions
            .iter()
            .find(|region| region.kind == MemoryKind::Rom)
            .ok_or("the processor declares no boot ROM window")?;
        if window.size
            != (RegionSize::Bytes {
                bytes: rom.len() as u64,
            })
            || format!("{:x}", Sha256::digest(rom)) != facts.boot_rom.sha256
        {
            return Err(format!("the boot ROM is not the one {firmware} starts in"));
        }
        Ok(Self {
            facts,
            entry: window.base,
        })
    }

    /// The selection with the processor's boot ROM and SRAM mapped on every
    /// core. An application start maps neither the ROM nor the input buffer's
    /// SRAM, which the ROM runs the card's first stage from.
    pub fn map_memory(&self, reference: &mut ResolvedSelection) {
        for region in &reference.soc.memory_regions {
            let permissions = match region.kind {
                MemoryKind::Rom => 5,
                MemoryKind::Sram => 7,
                _ => continue,
            };
            for processor in &reference.soc.processors {
                if reference
                    .soc
                    .mappings
                    .iter()
                    .any(|mapping| mapping.core == processor.id && mapping.physical == region.base)
                {
                    continue;
                }
                reference
                    .soc
                    .mappings
                    .push(fujimod_catalog::reference::AddressMapping {
                        id: format!("rom-start-{}-{}", region.id, processor.id),
                        core: processor.id.clone(),
                        address: region.base,
                        physical: region.base,
                        size: region.size,
                        permissions,
                    });
            }
        }
    }

    /// Declare the ROM start's inputs on a board definition: plain ROM and SRAM
    /// windows, the boot-source strap set to the card, the banks and fixed
    /// words the first stage uses, and the power controller's reset registers.
    pub fn apply(
        &self,
        reference: &ResolvedSelection,
        definition: &mut Value,
    ) -> Result<(), String> {
        let regions: Vec<Value> = reference
            .soc
            .memory_regions
            .iter()
            .filter_map(|region| {
                let permissions = match region.kind {
                    MemoryKind::Rom => 5,
                    MemoryKind::Sram => 7,
                    _ => return None,
                };
                let RegionSize::Bytes { bytes } = region.size else {
                    return None;
                };
                Some(json!({"base": region.base, "size": bytes, "permissions": permissions}))
            })
            .collect();
        definition["memory_regions"] = json!(regions);
        let cycles = ProcessorEmulation::bundled(&reference.soc.id)?
            .pmu_cycles_per_tick
            .ok_or("the ROM start needs the processor's PMU cycles per tick")?;
        definition["pmu_cycles_per_tick"] = json!(cycles);

        let banks = definition["register_banks"]
            .as_array_mut()
            .ok_or("the board definition has no register banks")?;
        banks.extend(
            self.facts
                .last_write_banks
                .iter()
                .map(|bank| json!([bank.base, bank.end])),
        );

        let blocks = definition["xpp_register_blocks"]
            .as_array_mut()
            .ok_or("the board definition has no register blocks")?;
        for words in &self.facts.fixed_words {
            let block = blocks
                .iter_mut()
                .find(|block| block["base"] == json!(words.base))
                .ok_or_else(|| {
                    format!("ROM start words name no register block {:#x}", words.base)
                })?;
            block["fixed"]
                .as_array_mut()
                .ok_or("a register block has no fixed words")?
                .extend(
                    words
                        .words
                        .iter()
                        .map(|word| json!([word.offset, word.value])),
                );
        }
        let strap = &self.facts.boot_strap;
        let window = reference
            .soc
            .blocks
            .iter()
            .find(|block| block.id == strap.block_id)
            .ok_or_else(|| format!("unknown boot strap block {}", strap.block_id))?;
        blocks.retain(|block| block["base"] != json!(window.base));
        blocks.push(json!({
            "base": window.base,
            "size": window.size,
            "idle": [],
            "fixed": [[0, strap.sd_card_word]],
        }));

        if !self.facts.power_inputs.is_empty() {
            let power = power_registers(definition).ok_or("the ROM start needs power inputs")?;
            for input in &self.facts.power_inputs {
                power.insert(input.register.to_string(), json!(input.value));
            }
        }
        Ok(())
    }

    /// Serve the settings header from the power controller to a first stage
    /// whose firmware profile names no register. Registers the body declares
    /// keep their value.
    pub fn place_header(&self, definition: &mut Value, header: &[u8]) -> Result<(), String> {
        let power = power_registers(definition).ok_or("the ROM start needs power inputs")?;
        let (words, _) = header.as_chunks::<2>();
        for (register, word) in (HEADER_REGISTER..).zip(words) {
            power
                .entry(register.to_string())
                .or_insert_with(|| json!(u16::from_le_bytes(*word)));
        }
        Ok(())
    }
}

/// The input registers of the board's power controller, of either kind.
fn power_registers(definition: &mut Value) -> Option<&mut Map<String, Value>> {
    let kind = ["power_spi", "checksum_power_spi"]
        .into_iter()
        .find(|kind| !definition[*kind].is_null())?;
    definition.get_mut(kind)?.get_mut(5)?.as_object_mut()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_catalog_resolution::ResolvedConfiguration;
    use fujimod_emulator_xp4_board as xp4;

    /// Every bundled ROM start record applies to its body's board: the strap
    /// selects the card, the power registers read their declared values and the
    /// result is a valid definition.
    #[test]
    fn every_record_applies_to_its_board() {
        let catalog = fujimod_catalog::ReferenceCatalog::bundled().unwrap();
        for id in ["x100v-301", "xe4-201", "xs10-311", "xt3-511", "xt4-212"] {
            let resolved = ResolvedConfiguration::from_records(id).unwrap();
            let start = RomStart {
                facts: catalog.rom_start(id).unwrap().clone(),
                entry: 0xfff0_0000,
            };
            let mut reference = resolved.reference.clone();
            start.map_memory(&mut reference);
            for core in &reference.soc.processors {
                for base in [0xfff0_0000, 0xfff1_0000, 0xfff1_e000] {
                    assert_eq!(
                        reference
                            .soc
                            .mappings
                            .iter()
                            .filter(|m| m.core == core.id && m.address == base)
                            .count(),
                        1,
                        "{id} {base:#x}"
                    );
                }
            }
            let registers = vec![Vec::new(); reference.soc.processors.len()];
            let mut definition = xp4::catalog::definition(&resolved, registers, &[]).unwrap();
            start.apply(&reference, &mut definition).unwrap();
            let strap = definition["xpp_register_blocks"]
                .as_array()
                .unwrap()
                .last()
                .unwrap();
            assert_eq!(strap["fixed"], json!([[0, 0]]), "{id}");
            let declared = power_registers(&mut definition).unwrap().clone();
            for input in &start.facts.power_inputs {
                assert_eq!(declared[&input.register.to_string()], json!(input.value));
            }
            start.place_header(&mut definition, &[1, 2, 3, 4]).unwrap();
            let served = power_registers(&mut definition).unwrap();
            assert!(declared.iter().all(|(key, value)| served[key] == *value));
            serde_json::from_value::<xp4::Definition>(definition).unwrap();
        }
    }

    #[test]
    fn a_wrong_rom_is_refused_and_the_first_stage_selects_the_start() {
        let resolved = ResolvedConfiguration::from_records("x100v-301").unwrap();
        assert!(RomStart::new(&resolved.reference, &[0; 0x8000]).is_err());
        let names = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert!(on_card(names(&["DCIM/a.jpg", "FFINIT.BIN"]).iter()));
        assert!(!on_card(names(&["backup/ffinit.bin", "ffboot.bin"]).iter()));
    }
}
