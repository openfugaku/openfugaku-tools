//! Conservative bank maps from public owner reports, not a model-wide value sweep.
//! Evidence and scope: ../../BANK_REPORTS.md.
use super::Capabilities;
use crate::recipe::{Setting, Value};

#[derive(PartialEq, Eq, Clone, Copy)]
enum Body {
    Gfx100s,
    Xm5,
    X100v,
}

pub(super) fn configure(caps: &mut Capabilities) -> Result<(), String> {
    use Setting::*;
    let body = match (
        caps.identity.model.as_str(),
        caps.identity.firmware.as_str(),
    ) {
        ("GFX100S", "2.13") => Body::Gfx100s,
        ("X-M5", "1.30") => Body::Xm5,
        ("X100V", "3.01") => Body::X100v,
        _ => return Err("no matching owner-report bank profile".into()),
    };
    // These are observed values, not inferred ranges. GFX values combine the
    // published September 2.13 bank passes and accepted writes; exclude the
    // separate 1.32 report. X-M5 values are the menu-confirmed public summary.
    // X100V values are this crate's own direct USB qualification (slot read
    // across two live banks plus a verified write+readback test on a third);
    // see BANK_REPORTS.md for the full account, including the two live-only
    // corrections (Highlight/Shadow whole-step encoding; DR Priority Weak
    // rejecting a concurrent tone-curve write) that neither public source
    // used elsewhere in this crate had documented for this body.
    let allowed: &[(Setting, &[u16])] = match body {
        Body::Gfx100s => &[
            (ImageSize, &[14]),
            (ImageQuality, &[2]),
            (DynamicRange, &[100, 400, 65535]),
            (DynamicRangePriority, &[0, 2, 32768]),
            (FilmSimulation, &[1, 3, 11, 14]),
            (MonochromeWarmCool, &[0, 20]),
            (MonochromeMagentaGreen, &[0, 65526]),
            (Grain, &[1, 2, 3, 4, 5]),
            (ColorChrome, &[1, 2, 3]),
            (ColorChromeBlue, &[1, 2]),
            (SmoothSkin, &[1]),
            (WhiteBalance, &[2, 4, 32770, 32800]),
            (WhiteBalanceRed, &[0, 2, 4, 65534, 65535]),
            (WhiteBalanceBlue, &[0, 2, 65531, 65532, 65534]),
            (Highlight, &[0, 5, 10, 15, 65521]),
            (Shadow, &[0, 5, 65526, 65531]),
            (Color, &[0, 10, 30]),
            (Sharpness, &[0, 10, 30, 65516, 65526]),
            (NoiseReduction, &[8192, 12288, 32768]),
            (Clarity, &[0, 30, 65516]),
            (LensModulationOptimizer, &[1]),
            (ColorSpace, &[1]),
        ],
        Body::Xm5 => &[
            (FilmSimulation, &[1, 4, 11, 20]),
            (DynamicRange, &[400, 65535]),
            (DynamicRangePriority, &[0]),
            (Grain, &[1, 2, 3, 4, 5]),
            (ColorChrome, &[1, 2, 3]),
            (ColorChromeBlue, &[1, 2, 3]),
            (WhiteBalance, &[2, 4, 0x8006, 0x8007]),
            (Kelvin, &[5300]),
            (Highlight, &[65531]),
            (Color, &[65526, 20, 30]),
            (Sharpness, &[65516, 0, 10, 30]),
            (NoiseReduction, &[32768, 0]),
            (Clarity, &[65516, 0, 30]),
        ],
        Body::X100v => &[
            // Velvia (2), Classic Chrome (11) and Classic Neg. (17); never tried
            // writing the three XP5-only codes 18-20, which this body's own
            // firmware has no tokens for at all (separate static RE finding).
            (FilmSimulation, &[2, 11, 17]),
            (DynamicRange, &[200, 400]),
            (DynamicRangePriority, &[0]),
            (WhiteBalance, &[4, 32775]),
            (Kelvin, &[7100, 10000]),
            (WhiteBalanceRed, &[9, 65532]),
            (WhiteBalanceBlue, &[65527, 65534]),
            // Live-verified whole-step-only: raw 15/5/-5 (half steps) were
            // rejected with PTP 0x201C; only multiples of 10 were accepted.
            (Highlight, &[0, 10, 20, 65526]),
            (Shadow, &[10, 20, 65516]),
            (Color, &[40, 65516]),
            (Sharpness, &[0, 30, 65516]),
            (NoiseReduction, &[8192, 32768]),
            (Clarity, &[0, 65486, 65506]),
            (Grain, &[3]),
            (ColorChrome, &[3]),
            (ColorChromeBlue, &[1]),
            (MonochromeWarmCool, &[0]),
            (MonochromeMagentaGreen, &[0]),
            // Smooth Skin (0xD198) deliberately excluded: it answers
            // GetDevicePropValue but is absent from this body's own
            // GetDeviceInfo DevicePropertiesSupported list. Unresolved.
        ],
    };
    caps.slots = match body {
        Body::Gfx100s => 6,
        Body::Xm5 => 4,
        Body::X100v => 7,
    };
    caps.selector = Some(0xd18c);
    // All 23 bank properties were readable. Preserve opaque values in snapshots
    // even when the report does not establish a semantic mapping.
    for (setting, property) in &mut caps.properties {
        property.live_code = None;
        if !allowed.iter().any(|(known, _)| known == setting) {
            property.values.clear();
        }
    }
    for &(setting, raw_values) in allowed {
        let p = caps
            .properties
            .get_mut(&setting)
            .ok_or_else(|| format!("missing common property {setting:?}"))?;
        p.live_code = None;
        if setting == DynamicRange && body != Body::X100v {
            p.values
                .insert(Value::Choice("AUTO".into()), vec![255, 255]);
        }
        if body == Body::Gfx100s && setting == ImageSize {
            p.values.clear();
            p.values.insert(Value::Choice("L 4:3".into()), vec![14, 0]);
        }
        if body == Body::Gfx100s && setting == WhiteBalance {
            p.values.insert(
                Value::Choice("AUTO WHITE PRIORITY".into()),
                0x8020u16.to_le_bytes().to_vec(),
            );
        }
        p.values.retain(|_, bytes| {
            bytes.len() == 2 && raw_values.contains(&u16::from_le_bytes([bytes[0], bytes[1]]))
        });
        if p.values.len() != raw_values.len() {
            return Err(format!(
                "common encodings do not cover owner report for {setting:?}"
            ));
        }
    }
    caps.write_order.retain(|setting| {
        if !allowed.iter().any(|(known, _)| known == setting) {
            return false;
        }
        match body {
            // X100V: this crate's own write+readback test covered exactly these
            // ten settings (see BANK_REPORTS.md). Everything else in `allowed`
            // above is read-confirmed only, same distinction GFX100S/X-M5 draw.
            Body::X100v => !matches!(
                setting,
                Kelvin
                    | WhiteBalanceRed
                    | WhiteBalanceBlue
                    | Grain
                    | ColorChrome
                    | ColorChromeBlue
                    | MonochromeWarmCool
                    | MonochromeMagentaGreen
            ),
            // The common order already puts priority before DR and tones, and
            // film before dependent color/monochrome controls. Do not sort by
            // property code.
            Body::Gfx100s | Body::Xm5 => !matches!(
                setting,
                FilmSimulation
                    | WhiteBalance
                    | Kelvin
                    | DynamicRange
                    | DynamicRangePriority
                    | Clarity
            ),
        }
    });
    caps.qualification.clear();
    Ok(())
}
