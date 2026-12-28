use fujimod_fuji_ptp::{
    recipe::{Recipe, Setting, Value},
    settings::*,
};
use std::collections::BTreeMap;

fn documented(firmware: &str) -> Result<Capabilities, String> {
    Capabilities::documented(Identity {
        model: "X-T30 III".into(),
        firmware: firmware.into(),
        serial: "synthetic".into(),
    })
}
fn choice(name: &str) -> Value {
    Value::Choice(name.into())
}
fn recipe(setting: Setting, value: Value) -> Recipe {
    Recipe {
        name: String::new(),
        settings: BTreeMap::from([(setting, value)]),
    }
}
fn snapshot(c: &Capabilities, film: &str) -> Snapshot {
    let mut values: BTreeMap<_, _> = c
        .properties
        .iter()
        .map(|(s, p)| (*s, p.values.values().next().cloned().unwrap_or(vec![1, 0])))
        .collect();
    for (s, v) in [
        (Setting::FilmSimulation, film),
        (Setting::DynamicRangePriority, "OFF"),
        (Setting::WhiteBalance, "DAYLIGHT"),
    ] {
        values.insert(s, c.properties[&s].values[&choice(v)].clone());
    }
    Snapshot {
        identity: c.identity.clone(),
        target: Target::Slot(7),
        values,
    }
}

#[test]
fn exact_firmware_and_read_domains() {
    use Setting::*;
    for firmware in ["1.09", "1.11", "1.100", ""] {
        assert!(documented(firmware).is_err());
    }
    let c = documented("1.10").unwrap();
    assert_eq!(
        (c.slots, c.selector, c.required_usb_mode),
        (7, Some(0xd18c), 6)
    );
    assert!(c.qualification.is_empty());
    assert_eq!(c.properties.len(), 23);
    assert!(c.properties.values().all(|p| p.live_code.is_none()));
    for (setting, name, raw) in [
        (DynamicRange, "AUTO", 0xffffu16),
        (ColorSpace, "ADOBE RGB", 2),
        (WhiteBalance, "KELVIN", 0x8007),
        (WhiteBalance, "CUSTOM 1", 0x8008),
        (WhiteBalance, "CUSTOM 2", 0x8009),
        (WhiteBalance, "CUSTOM 3", 0x800a),
        (WhiteBalance, "AUTO WHITE PRIORITY", 0x8020),
        (WhiteBalance, "AUTO AMBIENCE PRIORITY", 0x8021),
    ] {
        assert_eq!(
            c.properties[&setting].values[&choice(name)],
            raw.to_le_bytes()
        );
    }
    // The camera refused every 4:3 and 5:4 size.
    for (setting, count) in [
        (WhiteBalance, 14),
        (ImageSize, 9),
        (FilmSimulation, 20),
        (SmoothSkin, 0),
    ] {
        assert_eq!(c.properties[&setting].values.len(), count, "{setting:?}");
    }
    for setting in [MonochromeWarmCool, MonochromeMagentaGreen] {
        let values = &c.properties[&setting].values;
        assert_eq!(values[&Value::Integer(5)], 50i16.to_le_bytes());
        assert_eq!(values[&Value::Integer(-3)], (-30i16).to_le_bytes());
    }
}

#[test]
fn only_recoverable_measured_writes_are_planned() {
    use Setting::*;
    let c = documented("1.10").unwrap();
    assert_eq!(
        c.write_order,
        [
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
        ]
    );
    let color = snapshot(&c, "PROVIA");
    let mono = snapshot(&c, "ACROS");
    assert!(plan(&c, &color, &recipe(FilmSimulation, choice("REALA ACE"))).is_ok());
    assert!(plan(&c, &color, &recipe(ColorChrome, choice("STRONG"))).is_ok());
    assert!(plan(&c, &mono, &recipe(ColorChrome, choice("STRONG"))).is_err());
    for (setting, value) in [
        (DynamicRange, Value::Integer(200)),
        (DynamicRangePriority, choice("WEAK")),
        (ImageSize, choice("M 3:2")),
        (WhiteBalance, choice("SHADE")),
        (Clarity, Value::Integer(1)),
        (LensModulationOptimizer, choice("OFF")),
        (ColorSpace, choice("ADOBE RGB")),
        // The camera refused D193 even on a monochrome bank.
        (MonochromeWarmCool, Value::Integer(5)),
        (MonochromeMagentaGreen, Value::Integer(-3)),
    ] {
        assert!(c.properties[&setting].values.contains_key(&value));
        assert!(
            plan(&c, &mono, &recipe(setting, value)).is_err(),
            "{setting:?}"
        );
    }
}

#[test]
fn unknown_smooth_skin_and_remembered_grain_are_preserved() {
    use Setting::*;
    let c = documented("1.10").unwrap();
    let mut bank = snapshot(&c, "PROVIA");
    bank.values.insert(Grain, vec![6, 0]);
    let read = bank.recipe(&c).settings;
    assert_eq!(read[&Grain], choice("OFF"));
    assert!(!read.contains_key(&SmoothSkin));
    assert_eq!(bank.values[&SmoothSkin], [1, 0]);
}
