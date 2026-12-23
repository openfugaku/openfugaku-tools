//! EXR board constructors for this crate's models.
use fujimod_emulator_exr2_plan::{
    Model,
    construction::{Builder, Built, Constructors, decode, route},
};

/// Add this crate's EXR constructors.
pub fn register(constructors: &mut Constructors) {
    constructors.add("exr-resizer", exr_resizer);
}

fn exr_resizer(builder: Builder<'_>, model: Model) -> Result<Built, String> {
    let Builder { windows, .. } = builder;
    let Model::ExrResizer { options, irq } = model else {
        return Err("constructor called for another model kind".into());
    };
    let options: crate::resizer::Options = decode(options)?;
    if windows.len() != 1 || windows[0].base != options.base || windows[0].size != 0x1000 {
        return Err("EXR resizer requires exactly its register page".into());
    }
    Ok(Built::Device(Box::new(crate::ExrResizer::new(
        options,
        route(irq)?,
    )?)))
}
