//! X-T30 III bank profile, measured over USB by an owner on firmware 1.10.
//! Evidence, limits and the reason for each exclusion: ../../XT30III.md.
use super::Capabilities;
use crate::recipe::{Setting, Value};

/// Refine the common bank map, without granting write authorization.
pub(super) fn configure(caps: &mut Capabilities) -> Result<(), String> {
    if caps.identity.model != "X-T30 III" || caps.identity.firmware != "1.10" {
        return Err("X-T30 III profile requires firmware 1.10".into());
    }
    use Setting::*;
    caps.slots = 7;
    caps.selector = Some(0xd18c);
    caps.required_usb_mode = 6;
    caps.qualification.clear();
    for property in caps.properties.values_mut() {
        property.live_code = None;
    }
    for (setting, name, raw) in [
        (DynamicRange, "AUTO", 0xffffu16),
        (WhiteBalance, "AUTO WHITE PRIORITY", 0x8020),
        (WhiteBalance, "AUTO AMBIENCE PRIORITY", 0x8021),
        (WhiteBalance, "CUSTOM 1", 0x8008),
        (WhiteBalance, "CUSTOM 2", 0x8009),
        (WhiteBalance, "CUSTOM 3", 0x800a),
        (ColorSpace, "ADOBE RGB", 2),
    ] {
        caps.properties
            .get_mut(&setting)
            .ok_or_else(|| format!("missing common X-T30 III property {setting:?}"))?
            .values
            .insert(Value::Choice(name.into()), raw.to_le_bytes().to_vec());
    }
    // Every bank read 1. Its meaning is not established on this body.
    caps.properties
        .get_mut(&SmoothSkin)
        .ok_or("missing common X-T30 III property SmoothSkin")?
        .values
        .clear();
    // Fields the camera refuses, or whose gates and recovery the generic
    // planner cannot check, stay read-only.
    caps.write_order = vec![
        FilmSimulation,
        ImageQuality,
        Grain,
        ColorChrome,
        ColorChromeBlue,
        WhiteBalanceRed,
        WhiteBalanceBlue,
        Highlight,
        Shadow,
        Color,
        Sharpness,
        NoiseReduction,
    ];
    Ok(())
}
