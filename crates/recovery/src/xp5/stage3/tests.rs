use super::*;
use crate::image::put;

fn facts() -> FirmwareSdBootV2 {
    crate::sd_boot_v2_facts("xs20-330").unwrap()
}

/// The parts of a made-up stage 3 file; the X-S20's addresses, no firmware bytes.
struct Stage3 {
    id: String,
    region: u64,
    image: Vec<u8>,
    words: Vec<[u32; 3]>,
    confirm: Option<(u32, u32)>,
    staged: Vec<(u32, u32, &'static str)>,
}

impl Stage3 {
    fn new(facts: &FirmwareSdBootV2) -> Self {
        let section = facts.section4.load_address as u32;
        Self {
            id: facts.firmware_id.clone(),
            region: facts.resident_region.address,
            image: (0..128).collect(),
            words: vec![[section, 1, 2], [section + 8, 3, 4]],
            confirm: Some((facts.resident_region.address as u32 + 8, 76)),
            staged: vec![
                (0x620_0000, 0x1000, "ONE.BIN"),
                (0x640_0000, 0x1000, "DIR/TWO.BIN"),
            ],
        }
    }

    fn file(&self) -> Vec<u8> {
        let mut body = self.image.clone();
        body.extend(self.words.iter().flatten().flat_map(|v| v.to_le_bytes()));
        let mut flags = FLAG_LAMP;
        if let Some((address, bytes)) = self.confirm {
            flags |= FLAG_CONFIRMS;
            body.extend([address, bytes].iter().flat_map(|v| v.to_le_bytes()));
        }
        if !self.staged.is_empty() {
            flags |= FLAG_STAGE;
            body.extend((self.staged.len() as u32).to_le_bytes());
            body.extend([0; 4]);
            for (address, capacity, path) in &self.staged {
                body.extend([address, capacity].iter().flat_map(|v| v.to_le_bytes()));
                let mut name = path.as_bytes().to_vec();
                name.resize(40, 0);
                body.extend(name);
            }
        }
        let mut file = MAGIC.to_vec();
        for value in [
            VERSION,
            0,
            (HEADER_BYTES + body.len()) as u32,
            self.image.len() as u32,
            self.words.len() as u32,
            flags,
        ] {
            file.extend(value.to_le_bytes());
        }
        file.extend(self.region.to_le_bytes());
        let mut id = self.id.clone().into_bytes();
        id.resize(32, 0);
        file.extend(id);
        file.extend(body);
        seal(&mut file);
        file
    }
}

fn seal(file: &mut [u8]) {
    file[CRC32..CRC32 + 4].fill(0);
    let crc32 = crate::xp4::crc32(file);
    put(file, CRC32, crc32).unwrap();
}

#[test]
fn a_whole_stage_3_is_accepted() {
    let facts = facts();
    let mut stage3 = Stage3::new(&facts);
    assert_eq!(
        check(&stage3.file(), &facts).unwrap(),
        ["ONE.BIN", "DIR/TWO.BIN"]
    );
    (stage3.confirm, stage3.staged) = (None, Vec::new());
    assert!(check(&stage3.file(), &facts).unwrap().is_empty());
    // An SD card that patches nothing: no image and no words.
    (stage3.image, stage3.words) = (Vec::new(), Vec::new());
    check(&stage3.file(), &facts).unwrap();
}

#[test]
fn a_damaged_file_is_refused() {
    let facts = facts();
    let file = Stage3::new(&facts).file();
    let refusal = |file: &[u8]| check(file, &facts).unwrap_err().to_string();
    assert_eq!(refusal(&[]), "Not an XP5 SD boot v2 stage 3 file");
    let mut other = file.clone();
    other[0] ^= 1;
    assert_eq!(refusal(&other), "Not an XP5 SD boot v2 stage 3 file");
    for at in [8, 12, 16, 20, 24, 28, 100, file.len() - 1] {
        let mut damaged = file.clone();
        damaged[at] ^= 0x10;
        assert_eq!(
            refusal(&damaged),
            "The stage 3 file differs from its header",
            "byte {at}"
        );
    }
    let format = "The stage 3 file differs from its header";
    assert_eq!(refusal(&file[..file.len() - 4]), format);
    // Sizes that a right CRC-32 does not save.
    for (at, value) in [(20, u32::MAX - 3), (24, u32::MAX), (28, 8)] {
        let mut other = file.clone();
        put(&mut other, at, value).unwrap();
        seal(&mut other);
        assert_eq!(refusal(&other), format);
    }
}

#[test]
fn a_file_the_loader_would_refuse_is_refused() {
    let facts = facts();
    let refused = |change: &dyn Fn(&mut Stage3), message: &str| {
        let mut stage3 = Stage3::new(&facts);
        change(&mut stage3);
        assert_eq!(
            check(&stage3.file(), &facts).unwrap_err().to_string(),
            message
        );
    };
    refused(
        &|stage3| stage3.id = "cam-100".into(),
        "The stage 3 file is for another firmware",
    );
    let region = "The stage 3 image and its word list do not fit the resident region";
    refused(&|stage3| stage3.region -= 4, region);
    refused(
        &|stage3| stage3.region += facts.resident_region.size,
        region,
    );
    // The word list needs 16 + 2 * 12 bytes at the top of the region.
    refused(
        &|stage3| stage3.image = vec![0; facts.resident_region.size as usize - 32],
        region,
    );
    let words = "A stage 3 word lies outside section 4 or out of order";
    let section = &facts.section4;
    let end = (section.load_address + section.size) as u32;
    refused(&|stage3| stage3.words[1][0] = end, words);
    refused(&|stage3| stage3.words[0][0] -= 4, words);
    refused(&|stage3| stage3.words[0][0] += 2, words);
    refused(&|stage3| stage3.words[1][0] = stage3.words[0][0], words);
    let record = "The stage 3 start record lies outside its image";
    let first = facts.resident_region.address as u32;
    refused(&|stage3| stage3.confirm = Some((first + 56, 76)), record);
    refused(&|stage3| stage3.confirm = Some((first + 4, 76)), record);
    refused(&|stage3| stage3.confirm = Some((first, 72)), record);
}

#[test]
fn a_staged_file_gets_memory_of_its_own() {
    let facts = facts();
    let refusal = |staged: Vec<(u32, u32, &'static str)>| {
        let mut stage3 = Stage3::new(&facts);
        stage3.staged = staged;
        check(&stage3.file(), &facts).unwrap_err().to_string()
    };
    let used = "A staged file overlaps memory that is in use";
    for address in [
        facts.staging().address as u32,
        facts.section4.load_address as u32 & !63,
        facts.resident_region.address as u32,
        0x760_0000 - 64,
        0x76f_ffc0,
    ] {
        assert_eq!(refusal(vec![(address, 128, "ONE.BIN")]), used);
    }
    assert_eq!(
        refusal(vec![
            (0x620_0000, 0x1000, "ONE.BIN"),
            (0x620_0fc0, 0x1000, "TWO.BIN")
        ]),
        used
    );
    let table = "The stage 3 file's stage table differs";
    for request in [
        (0x620_0004, 0x1000, "ONE.BIN"),
        (0x620_0000, 0x1004, "ONE.BIN"),
        (0x620_0000, 0, "ONE.BIN"),
        (0x620_0000, 0x1000, ""),
        (
            0x620_0000,
            0x1000,
            "A234567890123456789012345678901234567890",
        ),
    ] {
        assert_eq!(refusal(vec![request]), table);
    }
    assert_eq!(refusal(vec![(0x620_0000, 0x40, "ONE.BIN"); 5]), table);
}
