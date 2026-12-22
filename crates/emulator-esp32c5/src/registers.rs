//! The documented C5 registers: reset values and field access rules from
//! Espressif's headers (`registers.generated.tsv`). A register without a row
//! is refused. Devices read and drive the same storage by address.
use std::{collections::BTreeMap, sync::OnceLock};

pub const BASE: u32 = 0x6000_0000;
const WORDS: usize = 0xd_0000 / 4;

/// Registers the headers omit but the ROM and ESP-IDF drivers program. They
/// only store: none has an effect the model knows of.
const OMITTED: [(u32, &str); 4] = [
    // The ROM clears the SPI0 data lengths beside SPI1's.
    (0x6000_2024, "SPIMEM0_MOSI_DLEN"),
    (0x6000_2028, "SPIMEM0_MISO_DLEN"),
    // The PHY library sets a divider next to PCR_SAR_CLK_DIV_REG.
    (0x6009_614c, "PCR_PHY_DIV"),
    // The UART driver treats the LP UART like the others.
    (0x600b_1488, "LP_UART_CLK_CONF"),
];

struct Row {
    name: &'static str,
    reset: u32,
    stored: u32,
    clears: u32,
    sets: u32,
}

struct Table {
    rows: Vec<Row>,
    /// Row number plus one for each word from BASE, 0 where undocumented.
    index: Vec<u16>,
}

fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = Table {
            rows: Vec::new(),
            index: vec![0; WORDS],
        };
        for line in include_str!("registers.generated.tsv").lines() {
            if line.starts_with('#') {
                continue;
            }
            let mut fields = line.split('\t');
            let address = hex(fields.next());
            let name = fields.next().expect("register name");
            let row = Row {
                name,
                reset: hex(fields.next()),
                stored: hex(fields.next()),
                clears: hex(fields.next()),
                sets: hex(fields.next()),
            };
            table.rows.push(row);
            table.index[word(address).expect("register window")] = table.rows.len() as u16;
        }
        for (address, name) in OMITTED {
            let index = &mut table.index[word(address).expect("register window")];
            assert_eq!(*index, 0, "{name} is documented");
            table.rows.push(Row {
                name,
                reset: 0,
                stored: u32::MAX,
                clears: 0,
                sets: 0,
            });
            *index = table.rows.len() as u16;
        }
        table
    })
}

fn hex(field: Option<&str>) -> u32 {
    u32::from_str_radix(field.expect("register field"), 16).expect("hexadecimal field")
}

fn word(address: u32) -> Option<usize> {
    let word = (address.checked_sub(BASE)? / 4) as usize;
    (word < WORDS).then_some(word)
}

pub struct Registers {
    values: Vec<u32>,
    /// Discovery: undocumented words store plainly and are counted here as
    /// (reads, writes) instead of stopping the guest.
    pub discovered: Option<BTreeMap<u32, (u64, u64)>>,
}

impl Default for Registers {
    fn default() -> Self {
        let table = table();
        Self {
            values: table
                .index
                .iter()
                .map(|&row| {
                    if row == 0 {
                        0
                    } else {
                        table.rows[row as usize - 1].reset
                    }
                })
                .collect(),
            discovered: None,
        }
    }
}

impl Registers {
    fn row(address: u32) -> Option<&'static Row> {
        let table = table();
        let row = table.index[word(address)?];
        (row != 0).then(|| &table.rows[row as usize - 1])
    }

    pub fn name(address: u32) -> Option<&'static str> {
        Self::row(address & !3).map(|row| row.name)
    }

    /// The stored word, whatever its access rules.
    pub fn get(&self, address: u32) -> u32 {
        word(address).map_or(0, |word| self.values[word])
    }

    /// Drive a word from a device.
    pub fn set(&mut self, address: u32, value: u32) {
        if let Some(word) = word(address) {
            self.values[word] = value;
        }
    }

    pub fn bits(&mut self, address: u32, mask: u32, on: bool) {
        let old = self.get(address);
        self.set(address, if on { old | mask } else { old & !mask });
    }

    /// Apply a guest write by the documented field rules.
    pub fn guest_write(&mut self, address: u32, value: u32) -> Result<(), String> {
        let Some(row) = Self::row(address) else {
            let seen = self.discovered.as_mut().ok_or_else(|| {
                format!("undocumented ESP32-C5 register write {address:#x} = {value:#x}")
            })?;
            seen.entry(address).or_default().1 += 1;
            self.set(address, value);
            return Ok(());
        };
        let old = self.get(address);
        let new =
            (old & !row.stored | value & row.stored) & !(value & row.clears) | value & row.sets;
        self.set(address, new);
        Ok(())
    }

    pub fn guest_read(&mut self, address: u32) -> Result<u32, String> {
        if Self::row(address).is_none() {
            let seen = self
                .discovered
                .as_mut()
                .ok_or_else(|| format!("undocumented ESP32-C5 register read {address:#x}"))?;
            seen.entry(address).or_default().0 += 1;
        }
        Ok(self.get(address))
    }
}

/// Widen a sub-word write to its register.
pub fn merge(old: u32, address: u32, size: u32, value: u32) -> Result<u32, String> {
    let shift = 8 * (address & 3);
    match size {
        4 if shift == 0 => Ok(value),
        1 => Ok(old & !(0xff << shift) | (value & 0xff) << shift),
        2 if shift != 24 => Ok(old & !(0xffff << shift) | (value & 0xffff) << shift),
        _ => Err(format!(
            "misaligned register write {address:#x} size {size}"
        )),
    }
}

pub fn extract(word: u32, address: u32, size: u32) -> Result<u32, String> {
    let shift = 8 * (address & 3);
    match size {
        4 if shift == 0 => Ok(word),
        1 => Ok(word >> shift & 0xff),
        2 if shift != 24 => Ok(word >> shift & 0xffff),
        _ => Err(format!("misaligned register read {address:#x} size {size}")),
    }
}
