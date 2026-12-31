//! Explicit physical ROM/SRAM and extended 40-bit DRAM windows alongside application DRAM.
use serde::Deserialize;

/// Cortex-A7 physical address space limit (40-bit PA: supersections and LPAE).
const PHYSICAL_LIMIT: u64 = 1u64 << 40;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Region {
    pub base: u64,
    pub size: usize,
    pub permissions: u32,
}
pub(super) struct Window {
    pub base: u64,
    pub size: usize,
}

pub(super) fn validate(regions: Vec<Region>, dram_size: usize) -> Result<Vec<Window>, String> {
    let mut windows: Vec<Window> = Vec::new();
    for region in regions {
        let end = region.base.checked_add(region.size as u64);
        if region.base % 4096 != 0
            || region.size == 0
            || region.size % 4096 != 0
            || region.base < dram_size as u64
            || !end.is_some_and(|end| end <= PHYSICAL_LIMIT)
            || region.permissions == 0
            || region.permissions & !7 != 0
            || windows.iter().any(|other| {
                region.base < other.base + other.size as u64 && other.base < end.unwrap()
            })
        {
            return Err("Invalid or overlapping ARM32 physical memory window".into());
        }
        windows.push(Window {
            base: region.base,
            size: region.size,
        });
    }
    Ok(windows)
}
