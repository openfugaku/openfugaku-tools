use fujimod_recovery::{
    Recipe, SD_BOOT_V2_STAGE3, build_sd_boot_v2_stages, build_sd_boot_v2_two_stage,
};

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

fn bundled(id: &str) -> Recipe {
    Recipe::bundled(id).unwrap().unwrap()
}

/// A stage 3 file that patches nothing: a header alone.
fn empty_stage3(firmware: &str) -> Vec<u8> {
    let catalog = fujimod_catalog::ReferenceCatalog::bundled().unwrap();
    let facts = catalog.sd_boot_v2(firmware).unwrap();
    let mut file = b"FMSDB2\0\0".to_vec();
    for value in [1u32, 0, 72, 0, 0, 0] {
        file.extend(value.to_le_bytes());
    }
    file.extend(facts.resident_region.address.to_le_bytes());
    file.extend(facts.firmware_id.as_bytes());
    file.resize(72, 0);
    let mut crc = u32::MAX;
    for byte in &file {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    file[12..16].copy_from_slice(&(!crc).to_le_bytes());
    file
}

#[test]
fn the_two_stages_are_bound_to_the_xs20() {
    let files = build_sd_boot_v2_stages(&[bundled("xs20-330")]).unwrap();
    assert_eq!(files[0].name, "marble_init.bin");
    assert_eq!(files[1].name, "FM_XP5.BIN");
    let (stage1, stage2) = (&files[0].bytes, &files[1].bytes);
    let branch = u32::from_le_bytes(stage1[..4].try_into().unwrap());
    assert_eq!(branch, 0x1400_0000 | (0x31000 / 4));
    assert!(stage1[4..0x31000].iter().all(|byte| *byte == 0));
    assert!(stage1.len() <= 0x38800);
    assert_eq!(&stage2[..8], b"FMXP5S2\0");

    let catalog = fujimod_catalog::ReferenceCatalog::bundled().unwrap();
    let facts = catalog.sd_boot_v2("xs20-330").unwrap();
    // The setup table finds the body by its setup; divider 4, the recipe's transfer clock.
    let row = stage1
        .windows(4)
        .position(|w| w == facts.setup.crc32.to_le_bytes())
        .unwrap();
    let field = |n: usize| u32::from_le_bytes(stage1[row + 4 * n..][..4].try_into().unwrap());
    assert_eq!(u64::from(field(1)), facts.setup.size);
    assert_eq!((field(5), field(6), field(7)), (4, 0, 0));
    let id = facts.firmware_id.as_bytes();
    let at = stage2.windows(id.len()).position(|w| w == id).unwrap() - 54 * 8;
    assert_eq!(word(stage2, at), 1);
    assert_eq!(word(stage2, at + 8 * 33), BASE + 0x31000);
    assert_eq!(word(stage2, at + 8 * 48), facts.resident_region.address);
}

#[test]
fn a_body_without_facts_has_no_two_stage_startup() {
    let error = build_sd_boot_v2_stages(&[bundled("xs20-330"), bundled("xt5-431")])
        .unwrap_err()
        .to_string();
    assert!(error.contains("No SD boot v2 facts"), "{error}");
}

#[test]
fn a_two_stage_sd_card_holds_the_loaders_and_a_first_install() {
    let xs20 = bundled("xs20-330");
    let build = |loaders: &[&str], release: &[(&str, Vec<u8>)]| {
        let loaders: Vec<_> = loaders.iter().map(|id| bundled(id)).collect();
        let release: Vec<_> = release
            .iter()
            .map(|(path, bytes)| (path.to_string(), bytes.clone()))
            .collect();
        build_sd_boot_v2_two_stage(&xs20, &loaders, "1.2.3", &release)
    };
    let stage3 = empty_stage3("xs20-330");
    let sd_card = build(&["xs20-330"], &[(SD_BOOT_V2_STAGE3, stage3.clone())]).unwrap();
    let paths: Vec<_> = sd_card.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(
        paths[..3],
        [
            "marble_init.bin",
            "FM_XP5.BIN",
            "FUJIMOD/SYSTEM/XS20-330/A.JSN"
        ]
    );
    assert!(paths[3].starts_with("FUJIMOD/SYSTEM/STORE/"));
    assert_eq!((sd_card.len(), &sd_card[3].bytes), (4, &stage3));

    let refusal = |loaders: &[&str], release: &[(&str, Vec<u8>)]| {
        build(loaders, release).unwrap_err().to_string()
    };
    assert_eq!(
        refusal(&["xs20-330"], &[("/boot/other.bin", stage3.clone())]),
        "The release has no /boot/fujimod.bin (stage 3)"
    );
    assert_eq!(
        refusal(&["xe5-112"], &[(SD_BOOT_V2_STAGE3, stage3)]),
        "The SD boot v2 stages leave out the release's firmware"
    );
    assert_eq!(
        refusal(
            &["xs20-330"],
            &[(SD_BOOT_V2_STAGE3, empty_stage3("xe5-112"))]
        ),
        "The stage 3 file is for another firmware"
    );
}
