//! The measured internal-flash entry of the shared EXR II mask ROM.

use fujimod_emulator::board::StartupDeviceWrite;
use fujimod_emulator_cpu::arm;
use fujimod_emulator_session::Session;
use serde::Deserialize;
use std::collections::BTreeMap;

const SOURCE: &str = include_str!("../../../catalog/soc/exr2/rom-handoff.toml");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Handoff {
    pub rom_sha256: String,
    tick: u64,
    phase: u64,
    retired_instructions: usize,
    nand_readback: Vec<(u64, u64)>,
    writes: Vec<(u64, u64, u8, u64)>,
    write_overrides: BTreeMap<String, BTreeMap<String, u64>>,
    #[serde(default)]
    memory_writes: BTreeMap<String, Vec<MemoryWrite>>,
    core0: Processor,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MemoryWrite {
    address: u64,
    words: Vec<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Processor {
    cpsr: u32,
    registers: [u32; 16],
    sctlr: u32,
    mpu_selected: u32,
    mpu: Vec<[u32; 3]>,
}

fn node_window_base(session: &Session, name: &str) -> Option<u64> {
    session.definition["devices"]["nodes"]
        .as_array()?
        .iter()
        .find(|node| node.get("name").and_then(|v| v.as_str()) == Some(name))?
        .get("windows")?
        .as_array()?
        .first()?
        .get("base")?
        .as_u64()
}

impl Handoff {
    pub(crate) fn bundled() -> Result<Self, String> {
        toml::from_str(SOURCE).map_err(|error| format!("EXR II rom-handoff.toml: {error}"))
    }

    pub(crate) fn apply(&self, session: &mut Session) -> Result<(), String> {
        let body = session.definition["body_id"]
            .as_str()
            .ok_or("EXR II ROM hand-off needs a body")?;
        let overrides = self.write_overrides.get(body);
        let memory_writes = self.memory_writes.get(body);
        let sd_base = node_window_base(session, "sd").unwrap_or(0xfff5_0000);
        let nand_base = node_window_base(session, "nand").unwrap_or(0xfff5_2000);
        let nand = session.nand_medium("nand")?;
        let geometry = if nand.options().page_bytes == 512 {
            4
        } else {
            1
        };
        let writes =
            self.writes
                .iter()
                .enumerate()
                .map(|(index, &(tick, address, size, value))| {
                    let relocated = if (0xfff5_0000..0xfff5_0200).contains(&address) {
                        sd_base + (address - 0xfff5_0000)
                    } else {
                        address
                    };
                    StartupDeviceWrite {
                        tick,
                        address: relocated,
                        size,
                        value: overrides
                            .and_then(|values| values.get(&index.to_string()))
                            .copied()
                            .unwrap_or(value),
                    }
                });
        let nand_state = std::iter::once((0xfff5_2000, geometry))
            .chain(self.nand_readback.iter().copied())
            .map(|(address, value)| StartupDeviceWrite {
                tick: self.tick,
                address: nand_base + (address - 0xfff5_2000),
                size: 4,
                value,
            });
        session
            .board
            .initialize_device_bus(0, writes.chain(nand_state), self.tick, self.phase)?;
        load_stage_one(session)?;
        if let Some(memory_writes) = memory_writes {
            for write in memory_writes {
                let bytes: Vec<u8> = write
                    .words
                    .iter()
                    .flat_map(|word| word.to_le_bytes())
                    .collect();
                session.board.write_physical(write.address, &bytes)?;
            }
        }

        let cpu = session.board.cpu(0)?;
        let cp15 = |crn, crm, opc2, value: u32| {
            cpu.coprocessor(
                arm::Coprocessor {
                    cp: 15,
                    opc1: 0,
                    crn,
                    crm,
                    opc2,
                    secure: 0,
                    wide: false,
                },
                Some(u64::from(value)),
            )
        };
        for (index, &[base, size, access]) in self.core0.mpu.iter().enumerate() {
            cp15(6, 2, 0, index as u32)?;
            cp15(6, 1, 0, base)?;
            cp15(6, 1, 2, size)?;
            cp15(6, 1, 4, access)?;
        }
        cp15(6, 2, 0, self.core0.mpu_selected)?;
        cp15(1, 0, 0, self.core0.sctlr)?;
        session
            .board
            .write_register(0, arm::CPSR, u64::from(self.core0.cpsr))?;
        for (register, value) in arm::CORE.into_iter().zip(self.core0.registers) {
            session
                .board
                .write_register(0, register, u64::from(value))?;
        }
        let quantum = super::session_quantum(session)?;
        session
            .board
            .initialize_processor_turn(0, self.retired_instructions, quantum)
    }
}

pub(crate) fn load_stage_one(session: &mut Session) -> Result<(), String> {
    const FIRST_STAGE_BLOCK: usize = 2;
    const STAGE_BYTES: usize = 256 * 1024;
    const MARKER_PAGES: u32 = 6;
    const MARKER_BYTE: usize = 5;

    if !session.board.epoch_is_unexecuted() {
        return Err("EXR II stage 1 requires an unexecuted board".into());
    }
    let nand = session.nand_medium("nand")?;
    let pages = nand.options().pages_per_block;
    let block_bytes = nand.options().page_bytes * pages as usize;
    let stage_blocks = (STAGE_BYTES / block_bytes).max(1);
    let mut spare = [0; MARKER_BYTE + 1];
    let mut image = vec![0; stage_blocks * block_bytes];
    let mut good = 0_usize;
    for block in 0..nand.options().bytes / block_bytes as u64 {
        let mut usable = true;
        for page in 0..MARKER_PAGES.min(pages) {
            nand.read_spare(block as u32 * pages + page, &mut spare)?;
            if spare[MARKER_BYTE] != 0xff {
                usable = false;
                break;
            }
        }
        if !usable {
            continue;
        }
        if let Some(index) = good.checked_sub(FIRST_STAGE_BLOCK) {
            let offset = index * block_bytes;
            nand.read(
                block * block_bytes as u64,
                &mut image[offset..offset + block_bytes],
            )?;
            if index + 1 == stage_blocks {
                return session.board.write_physical(0, &image);
            }
        }
        good += 1;
    }
    Err("internal flash does not contain all EXR II stage-1 blocks".into())
}
