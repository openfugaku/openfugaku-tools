use fujimod_fuji_ptp::{
    backup::{SettingsFile, legacy::*},
    recipe::{Setting, Value},
};
fn file(model: &str, len: usize) -> SettingsFile {
    let mut b = vec![0; len];
    b[..16].copy_from_slice(b"FUJIFILMX-BACKUP");
    b[16..20].copy_from_slice(b"0100");
    b[20..20 + model.len()].copy_from_slice(model.as_bytes());
    b[0x98..0x9c].copy_from_slice(&0xa8u32.to_le_bytes());
    b[0xa0..0xa4].copy_from_slice(&((len - 0xa8) as u32).to_le_bytes());
    SettingsFile::parse(b).unwrap()
}
fn patch(f: &SettingsFile, at: usize, bytes: &[u8]) -> SettingsFile {
    let mut b = f.bytes().to_vec();
    b[at..at + bytes.len()].copy_from_slice(bytes);
    SettingsFile::parse(b).unwrap()
}
#[test]
fn only_published_body_sizes_and_slots_are_accepted() {
    for (model, len) in [("X100F", 5660), ("X-T3", 33404)] {
        let f = file(model, len);
        let reader = Inspector::new(&f).unwrap();
        assert!(reader.firmware_evidence().contains("Unrecorded"));
        assert!(reader.slot(0).is_err());
        assert!(reader.slot(8).is_err());
        for slot in 1..=7 {
            assert_eq!(reader.slot(slot).unwrap().number, slot);
        }
        for length in [len - 1, len + 1] {
            assert!(Inspector::new(&file(model, length)).is_err());
        }
        assert!(f.edit("1.00", &[]).is_err());
    }
    for model in ["X-T20", "X-T2", "X-E3", "X-Pro2", "X-T30"] {
        for len in [5660, 33404] {
            assert!(Inspector::new(&file(model, len)).is_err());
        }
    }
}
#[test]
fn layouts_are_distinct_and_color_lookup_is_not_linear() {
    for (model, len, first, color, chrome) in [
        ("X100F", 5660, 3909, 7, None),
        ("X-T3", 33404, 31658, 9, Some(14)),
    ] {
        let original = file(model, len);
        let a = first + 6 * 256;
        let f = patch(&original, a + color, &[7]);
        let reader = Inspector::new(&f).unwrap();
        let slot = reader.slot(7).unwrap();
        assert_eq!(
            slot.fields
                .iter()
                .find(|f| f.setting == Setting::FilmSimulation)
                .unwrap()
                .offset,
            a
        );
        assert_eq!(
            reader.inspect_look(7).unwrap().recipe.settings[&Setting::Color],
            Value::Integer(-2)
        );
        let f = patch(&f, a + color, &[8]);
        assert_eq!(
            Inspector::new(&f)
                .unwrap()
                .inspect_look(7)
                .unwrap()
                .recipe
                .settings[&Setting::Color],
            Value::Integer(-1)
        );
        assert_eq!(
            slot.fields
                .iter()
                .find(|f| f.setting == Setting::ColorChrome)
                .map(|f| f.offset),
            chrome.map(|r| a + r)
        );
    }
}
#[test]
fn partial_recipes_do_not_guess_grain_size_kelvin_or_missing_films() {
    let base = file("X100F", 5660);
    let a = 3909;
    let f = patch(&patch(&base, a - 33, &[8]), a - 32, &[10]);
    let r = Inspector::new(&f).unwrap().inspect_look(1).unwrap();
    assert_eq!(r.recipe.settings[&Setting::Kelvin], Value::Integer(5000));
    assert!(r.unresolved.contains_key(&Setting::Grain));
    let f = patch(&f, a - 32, &[9]);
    let r = Inspector::new(&f).unwrap().inspect_look(1).unwrap();
    assert_eq!(r.unresolved[&Setting::Kelvin], [9]);
    let f = patch(&f, a - 33, &[1]);
    let r = Inspector::new(&f).unwrap().inspect_look(1).unwrap();
    assert!(!r.recipe.settings.contains_key(&Setting::Kelvin));
    assert!(!r.unresolved.contains_key(&Setting::Kelvin));
    let f = patch(&f, a, &[14]);
    let r = Inspector::new(&f).unwrap().inspect_look(1).unwrap();
    assert_eq!(
        r.recipe.settings[&Setting::FilmSimulation],
        Value::Choice("ACROS".into())
    );
    assert!(!r.recipe.settings.contains_key(&Setting::Color));
    let f = patch(&f, a, &[18]);
    let r = Inspector::new(&f).unwrap().inspect_look(1).unwrap();
    assert_eq!(r.unresolved[&Setting::FilmSimulation], [18]);
    assert!(r.unresolved.contains_key(&Setting::Color));
    let xt3 = patch(&file("X-T3", 33404), 31658, &[18]);
    assert_eq!(
        Inspector::new(&xt3)
            .unwrap()
            .inspect_look(1)
            .unwrap()
            .recipe
            .settings[&Setting::FilmSimulation],
        Value::Choice("ETERNA".into())
    );
}
#[test]
fn checksum_comparison_obeys_only_the_documented_xt3_exclusions() {
    let original = file("X-T3", 33404);
    let sum = Inspector::new(&original).unwrap().checksum().unwrap();
    assert_eq!(sum.computed, 0xff56);
    assert!(!sum.matches);
    let f = patch(&original, 176, &sum.computed.to_le_bytes());
    assert!(Inspector::new(&f).unwrap().checksum().unwrap().matches);
    let excluded = patch(&f, 0x7af6, &[1, 2, 3, 4]);
    assert!(
        Inspector::new(&excluded)
            .unwrap()
            .checksum()
            .unwrap()
            .matches
    );
    for at in [0xa8, 178, 0x7afa, 33403] {
        assert!(
            !Inspector::new(&patch(&f, at, &[1]))
                .unwrap()
                .checksum()
                .unwrap()
                .matches
        );
    }
    assert!(
        Inspector::new(&file("X100F", 5660))
            .unwrap()
            .checksum()
            .is_none()
    );
}
#[test]
fn bounded_diffs_include_names_and_preserve_unknown_bytes() {
    let original = file("X-T3", 33404);
    let named = patch(&original, 31658 + 67, b"TEST\0");
    let changed = patch(&named, 31658 + 256 + 11, &[255]);
    let before = Inspector::new(&original).unwrap();
    let after = Inspector::new(&changed).unwrap();
    let diff = before.diff(&after).unwrap();
    assert_eq!(diff.len(), 2);
    assert!(matches!(&diff[0],Difference::Name{slot:1,after:Some(name),..} if name=="TEST"));
    assert!(
        matches!(&diff[1],Difference::Field{slot:2,after,..} if after.raw==255 && after.meaning.is_none())
    );
    assert!(after.slot(1).unwrap().to_string().contains("C1: TEST"));
    assert_eq!(
        after.inspect_look(2).unwrap().unresolved[&Setting::Sharpness],
        [255]
    );
    let unrelated = patch(&original, 500, &[1]);
    assert!(
        before
            .diff(&Inspector::new(&unrelated).unwrap())
            .unwrap()
            .is_empty()
    );
    let x100f = file("X100F", 5660);
    assert!(before.diff(&Inspector::new(&x100f).unwrap()).is_err());
    let invalid = patch(&original, 31658 + 67, &[0xff]);
    assert!(Inspector::new(&invalid).unwrap().slot(1).is_err());
}
fn gfx50r() -> SettingsFile {
    patch(&file("GFX 50R", 5660), 452, &[4])
}
#[test]
fn gfx50r_needs_its_model_size_and_settings_version() {
    let f = gfx50r();
    let reader = Inspector::new(&f).unwrap();
    assert_eq!(reader.layout(), Layout::GFX50R);
    assert!(reader.firmware_evidence().contains("3.11"));
    assert!(Inspector::new(&file("GFX 50R", 5660)).is_err());
    assert!(Inspector::new(&patch(&f, 452, &[5])).is_err());
    for model in ["GFX 50S", "GFX50R", "GFX 50R II"] {
        assert!(Inspector::new(&patch(&file(model, 5660), 452, &[4])).is_err());
    }
    assert!(Inspector::new(&patch(&file("GFX 50R", 5661), 452, &[4])).is_err());
    assert!(Inspector::new(&file("X100F", 5660)).unwrap().layout() == Layout::X100F);
}
#[test]
fn gfx50r_is_the_x100f_layout_with_color_chrome_before_grain() {
    let a = 3909 + 2 * 256;
    let mut f = gfx50r();
    for (at, raw) in [(a + 12, 2), (a + 13, 1), (a + 95, 1), (a + 7, 7)] {
        f = patch(&f, at, &[raw]);
    }
    let f = patch(&f, a + 69, b"SYNTHETIC NAME\0");
    let reader = Inspector::new(&f).unwrap();
    let slot = reader.slot(3).unwrap();
    assert_eq!(slot.name.as_deref(), Some("SYNTHETIC NAME"));
    let at = |setting| slot.fields.iter().find(|f| f.setting == setting).unwrap();
    assert_eq!(at(Setting::ColorChrome).offset, a + 12);
    assert_eq!(at(Setting::ColorChrome).meaning.as_deref(), Some("STRONG"));
    assert_eq!(at(Setting::Grain).offset, a + 13);
    assert_eq!(at(Setting::Grain).raw, 1);
    assert_eq!(at(Setting::SmoothSkin).meaning.as_deref(), Some("WEAK"));
    let look = reader.inspect_look(3).unwrap();
    assert_eq!(look.recipe.name, "SYNTHETIC NAME");
    assert_eq!(look.recipe.settings[&Setting::Color], Value::Integer(-2));
    assert!(look.unresolved.contains_key(&Setting::Grain));
    let strong = patch(&f, a + 95, &[2]);
    assert_eq!(
        Inspector::new(&strong)
            .unwrap()
            .inspect_look(3)
            .unwrap()
            .unresolved[&Setting::SmoothSkin],
        [2]
    );
    // A 26-byte name has no terminator before the next mapped field.
    let full = patch(&f, a + 69, &[b'N'; 26]);
    assert_eq!(
        Inspector::new(&full)
            .unwrap()
            .slot(3)
            .unwrap()
            .name
            .unwrap()
            .len(),
        26
    );
    assert!(
        Inspector::new(&patch(&f, a + 69, &[0xff]))
            .unwrap()
            .slot(3)
            .is_err()
    );
    let x100f = file("X100F", 5660);
    assert!(
        Inspector::new(&x100f)
            .unwrap()
            .slot(3)
            .unwrap()
            .name
            .is_none()
    );
}
#[test]
fn gfx50r_kelvin_slots_read_the_shared_shift() {
    let a = 3909;
    let f = patch(&patch(&gfx50r(), 676, &[7, 11]), a - 33, &[8]);
    let f = patch(&f, a - 32, &[12]);
    let look = Inspector::new(&f).unwrap().inspect_look(1).unwrap();
    assert_eq!(look.recipe.settings[&Setting::Kelvin], Value::Integer(4500));
    assert_eq!(
        look.recipe.settings[&Setting::WhiteBalanceRed],
        Value::Integer(2)
    );
    assert_eq!(
        look.recipe.settings[&Setting::WhiteBalanceBlue],
        Value::Integer(-2)
    );
    // The other modes' pairs are unmeasured, and so is index 12 off the GFX 50R.
    let daylight = patch(&f, a - 33, &[1]);
    let look = Inspector::new(&daylight).unwrap().inspect_look(1).unwrap();
    assert!(!look.recipe.settings.contains_key(&Setting::WhiteBalanceRed));
    assert!(!look.unresolved.contains_key(&Setting::WhiteBalanceRed));
    let out_of_range = patch(&f, 676, &[19]);
    let look = Inspector::new(&out_of_range)
        .unwrap()
        .inspect_look(1)
        .unwrap();
    assert_eq!(look.unresolved[&Setting::WhiteBalanceRed], [19]);
    let x100f = patch(&patch(&file("X100F", 5660), a - 33, &[8]), a - 32, &[12]);
    let look = Inspector::new(&x100f).unwrap().inspect_look(1).unwrap();
    assert_eq!(look.unresolved[&Setting::Kelvin], [12]);
    assert!(!look.recipe.settings.contains_key(&Setting::WhiteBalanceRed));
}
#[test]
fn gfx50r_upload_checksum_covers_the_settings_and_slots_only() {
    let f = gfx50r();
    let reader = Inspector::new(&f).unwrap();
    assert!(reader.checksum().is_none());
    // The settings version byte is the only nonzero byte summed.
    assert_eq!(
        reader.upload_checksum().unwrap(),
        UploadChecksum {
            stored: 0,
            computed: 4
        }
    );
    for (at, summed) in [
        (167, false),
        (168, true),
        (3107, true),
        (3719, true),
        (3720, false),
        (3867, false),
        (3868, true),
        (5659, true),
    ] {
        let sum = Inspector::new(&patch(&f, at, &[0xff]))
            .unwrap()
            .upload_checksum()
            .unwrap();
        assert_eq!(sum.computed, if summed { 4 + 0xff } else { 4 }, "{at}");
    }
    let stored = patch(&f, 3108, &[1, 2, 3, 4]);
    let sum = Inspector::new(&stored).unwrap().upload_checksum().unwrap();
    assert_eq!((sum.stored, sum.computed), (0x0403_0201, 4));
    for model in ["X100F", "X-T3"] {
        let len = if model == "X-T3" { 33404 } else { 5660 };
        assert!(
            Inspector::new(&file(model, len))
                .unwrap()
                .upload_checksum()
                .is_none()
        );
    }
}
