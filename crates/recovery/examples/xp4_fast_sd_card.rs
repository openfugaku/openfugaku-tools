//! Build an X-Processor 4 startup whose FFINIT reads FFBOOT with the loader's
//! own SD transfers instead of the boot ROM's.
//!
//! The update file is not written: a startup card must not carry one.
use fujimod_recovery::{Recipe, SdCardRead};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [firmware, update, output] = args.as_slice() else {
        return Err("Usage: xp4_fast_sd_card FIRMWARE FPUPDATE.DAT NEW_DIRECTORY".into());
    };
    let recipe = Recipe::bundled(firmware)?.ok_or("Missing SD card recipe")?;
    let files = recipe.build_with_sd_card_read(&std::fs::read(update)?, SdCardRead::Fast)?;
    let output = std::path::Path::new(output);
    std::fs::create_dir(output)?;
    for name in ["ffinit.bin", "ffboot.bin"] {
        let file = files
            .iter()
            .find(|file| file.name == name)
            .ok_or("Startup file missing from the build")?;
        std::fs::write(output.join(name), &file.bytes)?;
        println!("{name} {}", file.bytes.len());
    }
    Ok(())
}
