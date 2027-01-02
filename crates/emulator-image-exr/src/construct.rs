//! EXR board constructors for this crate's models.
use fujimod_emulator_exr2_plan::{
    Model,
    construction::{Builder, Built, Constructors, decode, route},
};

/// Add this crate's EXR constructors.
pub fn register(constructors: &mut Constructors) {
    constructors.add("exr-resizer", exr_resizer);
    constructors.add("exr-still-engine", exr_still_engine);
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

fn exr_still_engine(builder: Builder<'_>, model: Model) -> Result<Built, String> {
    let Builder {
        id,
        resources,
        windows,
        ..
    } = builder;
    let Model::ExrStillEngine {
        options,
        white_balance,
    } = model
    else {
        return Err("constructor called for another model kind".into());
    };
    let options: crate::still::Options = decode(options)?;
    let declared: Vec<_> = windows.iter().map(|w| (w.base, w.size)).collect();
    if declared
        != [
            (options.registers.base, options.registers.size),
            (options.parameters, 0x1000),
        ]
    {
        return Err("EXR still engine requires its register and parameter pages".into());
    }
    let mut engine = crate::ExrStillEngine::new(options)?;
    if let Some(name) = white_balance {
        engine.attach_white_balance(fujimod_emulator_exr2_images::image_wire!(
            resources, id, name, Parameters
        ));
    }
    Ok(Built::Device(Box::new(engine)))
}
