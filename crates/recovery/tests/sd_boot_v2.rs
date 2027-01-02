use fujimod_recovery::Recipe;

const BASE: u64 = 0xff80_0000;

fn word(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

#[test]
fn marble_init_branches_to_a_bound_loader() {
    let recipe = Recipe::bundled("xs20-330").unwrap().unwrap();
    let files = recipe.build_sd_boot_v2().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].name, "marble_init.bin");
    let file = &files[0].bytes;
    let branch = u32::from_le_bytes(file[..4].try_into().unwrap());
    assert_eq!(branch >> 26, 5, "an unconditional branch at offset zero");
    let start = (branch & 0x03ff_ffff) as usize * 4;
    assert!(file[4..start].iter().all(|byte| *byte == 0));
    assert!(BASE + file.len() as u64 <= BASE + 0x38800);

    let catalog = fujimod_catalog::ReferenceCatalog::bundled().unwrap();
    let facts = catalog.sd_boot_v2("xs20-330").unwrap();
    // The binding's first field is its layout version; the firmware id closes it.
    let id = facts.firmware_id.as_bytes();
    let at = file.windows(id.len()).rposition(|w| w == id).unwrap() - 54 * 8;
    let field = |n: usize| word(file, at + 8 * n);
    assert_eq!(field(0), 1);
    // header_copy, setup_base and setup_limit, then the reset stage and staging.
    assert_eq!(field(27), BASE + 0x3a800);
    assert_eq!(field(30), BASE);
    assert_eq!(field(33), BASE + start as u64);
    assert_eq!(field(48), facts.resident_region.address);
    assert_eq!(field(49), facts.resident_region.size);
    let staging = facts.staging();
    assert_eq!((field(50), field(51)), (staging.address, staging.size));
}

#[test]
fn staging_is_clear_of_the_firmware_and_the_resident_region() {
    let catalog = fujimod_catalog::ReferenceCatalog::bundled().unwrap();
    let facts = catalog.sd_boot_v2("xs20-330").unwrap();
    let staging = facts.staging();
    for (address, size) in facts
        .sections
        .iter()
        .map(|row| (row.address, row.size))
        .chain([(facts.resident_region.address, facts.resident_region.size)])
    {
        assert!(staging.address >= address + size);
    }
    assert_eq!(staging.address, 0x600_0000);
}

#[test]
fn a_firmware_without_facts_is_refused() {
    let recipe = Recipe::bundled("xt5-431").unwrap().unwrap();
    let error = recipe.build_sd_boot_v2().unwrap_err().to_string();
    assert!(error.contains("No SD boot v2 facts"), "{error}");
}

#[test]
fn x100vi_131_marble_init_and_staging() {
    let recipe = Recipe::bundled("x100vi-131").unwrap().unwrap();
    let files = recipe.build_sd_boot_v2().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].name, "marble_init.bin");
    let file = &files[0].bytes;
    let branch = u32::from_le_bytes(file[..4].try_into().unwrap());
    assert_eq!(branch >> 26, 5, "an unconditional branch at offset zero");
    let start = (branch & 0x03ff_ffff) as usize * 4;
    assert!(file[4..start].iter().all(|byte| *byte == 0));
    assert!(BASE + file.len() as u64 <= BASE + 0x38800);

    let catalog = fujimod_catalog::ReferenceCatalog::bundled().unwrap();
    let facts = catalog.sd_boot_v2("x100vi-131").unwrap();
    let id = facts.firmware_id.as_bytes();
    let at = file.windows(id.len()).rposition(|w| w == id).unwrap() - 54 * 8;
    let field = |n: usize| word(file, at + 8 * n);
    assert_eq!(field(0), 1);
    assert_eq!(field(27), BASE + 0x3a800);
    assert_eq!(field(30), BASE);
    assert_eq!(field(33), BASE + start as u64);
    assert_eq!(field(48), facts.resident_region.address);
    assert_eq!(field(49), facts.resident_region.size);
    let staging = facts.staging();
    assert_eq!((field(50), field(51)), (staging.address, staging.size));
    for (address, size) in facts
        .sections
        .iter()
        .map(|row| (row.address, row.size))
        .chain([(facts.resident_region.address, facts.resident_region.size)])
    {
        assert!(staging.address >= address + size);
    }
    assert_eq!(staging.address, 0x700_0000);
}

#[test]
fn xe5_112_marble_init_uses_the_4_kib_window_and_its_own_loader() {
    let recipe = Recipe::bundled("xe5-112").unwrap().unwrap();
    let files = recipe.build_sd_boot_v2().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].name, "marble_init.bin");
    let file = &files[0].bytes;
    let branch = u32::from_le_bytes(file[..4].try_into().unwrap());
    assert_eq!(branch >> 26, 5, "an unconditional branch at offset zero");
    let start = (branch & 0x03ff_ffff) as usize * 4;
    // The setup is 0x2c000 bytes and the stack ends at 0x30d00: the first 4 KiB page above both.
    assert_eq!(start, 0x31000);
    assert!(file[4..start].iter().all(|byte| *byte == 0));
    assert!(BASE + file.len() as u64 <= BASE + 0x38800);
    // The standard loader does not fit this window.
    let standard = Recipe::bundled("xs20-330").unwrap().unwrap();
    let standard = &standard.build_sd_boot_v2().unwrap()[0].bytes;
    let standard_start = (u32::from_le_bytes(standard[..4].try_into().unwrap()) & 0x03ff_ffff) * 4;
    assert!(standard.len() - standard_start as usize > 0x38800 - start);

    let catalog = fujimod_catalog::ReferenceCatalog::bundled().unwrap();
    let facts = catalog.sd_boot_v2("xe5-112").unwrap();
    let id = facts.firmware_id.as_bytes();
    let at = file.windows(id.len()).rposition(|w| w == id).unwrap() - 54 * 8;
    let field = |n: usize| word(file, at + 8 * n);
    assert_eq!(field(0), 1);
    assert_eq!(field(27), BASE + 0x3a800);
    assert_eq!(field(30), BASE);
    assert_eq!(field(33), BASE + start as u64);
    assert_eq!(field(48), facts.resident_region.address);
    assert_eq!(field(49), facts.resident_region.size);
    let staging = facts.staging();
    assert_eq!((field(50), field(51)), (staging.address, staging.size));
    for (address, size) in facts
        .sections
        .iter()
        .map(|row| (row.address, row.size))
        .chain([(facts.resident_region.address, facts.resident_region.size)])
    {
        assert!(staging.address >= address + size);
    }
}

#[test]
fn xh2s_730_marble_init_and_staging() {
    let recipe = Recipe::bundled("xh2s-730").unwrap().unwrap();
    let files = recipe.build_sd_boot_v2().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].name, "marble_init.bin");
    let file = &files[0].bytes;
    let branch = u32::from_le_bytes(file[..4].try_into().unwrap());
    assert_eq!(branch >> 26, 5, "an unconditional branch at offset zero");
    let start = (branch & 0x03ff_ffff) as usize * 4;
    assert!(file[4..start].iter().all(|byte| *byte == 0));
    assert!(BASE + file.len() as u64 <= BASE + 0x38800);

    let catalog = fujimod_catalog::ReferenceCatalog::bundled().unwrap();
    let facts = catalog.sd_boot_v2("xh2s-730").unwrap();
    let id = facts.firmware_id.as_bytes();
    let at = file.windows(id.len()).rposition(|w| w == id).unwrap() - 54 * 8;
    let field = |n: usize| word(file, at + 8 * n);
    assert_eq!(field(0), 1);
    assert_eq!(field(27), BASE + 0x3a800);
    assert_eq!(field(30), BASE);
    assert_eq!(field(33), BASE + start as u64);
    assert_eq!(field(48), facts.resident_region.address);
    assert_eq!(field(49), facts.resident_region.size);
    let staging = facts.staging();
    assert_eq!((field(50), field(51)), (staging.address, staging.size));
    for (address, size) in facts
        .sections
        .iter()
        .map(|row| (row.address, row.size))
        .chain([(facts.resident_region.address, facts.resident_region.size)])
    {
        assert!(staging.address >= address + size);
    }
    assert_eq!(staging.address, 0x600_0000);
}
