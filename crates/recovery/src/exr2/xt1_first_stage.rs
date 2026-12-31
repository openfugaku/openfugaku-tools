//! A retrying first stage for X-T1 cards (source: `loaders/xt1-first-stage`).
//! The ROM loads it as `ffboot.bin`; it loads the RAM image from `ffmain.bin`.
use crate::{
    image::{self, File, Result, put, require},
    xp4::crc32,
};
use serde::Deserialize;

pub const IMAGE_FILENAME: &str = "ffmain.bin";
const PROGRAM: &[u8] = include_bytes!("../../assets/sd-boot-v1-xt1-first-stage.generated.bin");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Layout {
    schema: u32,
    image_size: usize,
    crc32_complement_placeholder: u32,
}

/// Turn the ROM's two-file card into header, first stage and image.
pub(crate) fn package(files: Vec<File>) -> Result<Vec<File>> {
    let layout: Layout = serde_json::from_str(include_str!(
        "../../assets/sd-boot-v1-xt1-first-stage.generated.json"
    ))
    .map_err(|e| image::Error::Invalid(e.to_string()))?;
    let [header, ram]: [File; 2] = files
        .try_into()
        .map_err(|_| image::Error::Invalid("X-T1 card is not a header and an image".into()))?;
    require(
        layout.schema == 1 && layout.image_size == ram.bytes.len(),
        "The X-T1 first stage was built for another image size",
    )?;
    let placeholder = layout.crc32_complement_placeholder.to_le_bytes();
    let sites: Vec<usize> = (0..PROGRAM.len())
        .step_by(4)
        .filter(|&at| PROGRAM[at..].starts_with(&placeholder))
        .collect();
    require(sites.len() == 1, "Invalid X-T1 first stage CRC-32 word")?;
    let mut program = PROGRAM.to_vec();
    put(&mut program, sites[0], !crc32(&ram.bytes))?;
    Ok(vec![
        header,
        File::new(&ram.name, program)?,
        File::new(IMAGE_FILENAME, ram.bytes)?,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_the_image_and_records_its_crc32() {
        let card = |size| {
            package(vec![
                File::new("ffsys.bin", vec![1]).unwrap(),
                File::new("ffboot.bin", vec![0; size]).unwrap(),
            ])
        };
        let files = card(30_670_848).unwrap();
        let names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["ffsys.bin", "ffboot.bin", "ffmain.bin"]);
        assert_eq!(files[2].bytes.len(), 30_670_848);
        let stage = &files[1].bytes;
        let changed: Vec<_> = (0..stage.len())
            .filter(|&i| stage[i] != PROGRAM[i])
            .collect();
        let at = changed[0] & !3;
        assert_eq!(!image::word(stage, at).unwrap(), crc32(&files[2].bytes));
        assert!(changed.iter().all(|i| (at..at + 4).contains(i)));
        assert!(card(30_670_844).is_err());
    }
}
