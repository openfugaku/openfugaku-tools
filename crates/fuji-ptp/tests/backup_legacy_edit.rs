use fujimod_fuji_ptp::{
    backup::{SettingsFile, legacy::*},
    recipe::{Recipe, Setting, Value},
};
use std::collections::BTreeMap;
fn file(model: &str) -> SettingsFile {
    let len = if model == "X-T3" { 33404 } else { 5660 };
    let mut b = vec![0; len];
    b[..16].copy_from_slice(b"FUJIFILMX-BACKUP");
    b[16..20].copy_from_slice(b"0100");
    b[20..20 + model.len()].copy_from_slice(model.as_bytes());
    b[0x34..0x3a].copy_from_slice(b"SECRET");
    b[0x98..0x9c].copy_from_slice(&0xa8u32.to_le_bytes());
    b[0xa0..0xa4].copy_from_slice(&((len - 0xa8) as u32).to_le_bytes());
    b[500] = 173;
    let f = SettingsFile::parse(b).unwrap();
    if model == "X-T3" {
        let sum = Inspector::new(&f).unwrap().checksum().unwrap().computed;
        patch(&f, 176, &sum.to_le_bytes())
    } else {
        f
    }
}
fn patch(f: &SettingsFile, at: usize, bytes: &[u8]) -> SettingsFile {
    let mut b = f.bytes().to_vec();
    b[at..at + bytes.len()].copy_from_slice(bytes);
    SettingsFile::parse(b).unwrap()
}
fn edit(slot: u8, setting: Setting, value: Value) -> SlotEdit {
    SlotEdit {
        slot,
        setting,
        value,
    }
}
#[test]
fn review_apply_signed_values_and_unknown_bytes_are_exact() {
    for model in ["X100F", "X-T3"] {
        let f = file(model);
        let reader = Inspector::new(&f).unwrap();
        let edits = [
            edit(7, Setting::Color, Value::Integer(-2)),
            edit(1, Setting::Sharpness, Value::Integer(-4)),
            edit(7, Setting::Highlight, Value::HalfSteps(-4)),
            edit(7, Setting::NoiseReduction, Value::Integer(-3)),
        ];
        let plan = reader.plan_edits(&edits).unwrap();
        assert_eq!(plan.changes().len(), 4);
        let out = plan.apply(&f).unwrap();
        assert_eq!(f.bytes()[500], 173);
        assert_eq!(out.bytes()[500], 173);
        assert_eq!(out.body_identity(), f.body_identity());
        assert!(!format!("{plan:?}").contains("SECRET"));
        let result = Inspector::new(&out).unwrap().inspect_look(7).unwrap();
        assert_eq!(result.recipe.settings[&Setting::Color], Value::Integer(-2));
        assert_eq!(
            result.recipe.settings[&Setting::Highlight],
            Value::HalfSteps(-4)
        );
        if model == "X-T3" {
            assert!(Inspector::new(&out).unwrap().checksum().unwrap().matches);
            assert!(plan.checksum_change().is_some());
        } else {
            assert_eq!(plan.checksum_change(), None);
        }
        let changed: Vec<_> = f
            .bytes()
            .iter()
            .zip(out.bytes())
            .enumerate()
            .filter_map(|(i, (a, b))| (a != b).then_some(i))
            .collect();
        let expected: Vec<_> = plan
            .changes()
            .iter()
            .filter_map(|d| {
                if let Difference::Field { after, .. } = d {
                    Some(after.offset)
                } else {
                    None
                }
            })
            .collect();
        assert!(
            changed
                .iter()
                .all(|at| expected.contains(at) || (model == "X-T3" && (176..178).contains(at)))
        );
        for at in [0x34, 500] {
            assert!(plan.apply(&patch(&f, at, &[1])).is_err());
        }
    }
}
#[test]
fn grouped_dependencies_and_no_ops() {
    let f = patch(&file("X100F"), 3909, &[14]);
    let reader = Inspector::new(&f).unwrap();
    let color = edit(1, Setting::Color, Value::Integer(1));
    assert!(reader.plan_edits(std::slice::from_ref(&color)).is_err());
    let film = edit(1, Setting::FilmSimulation, Value::Choice("PROVIA".into()));
    let plan = reader.plan_edits(&[color, film]).unwrap();
    assert_eq!(plan.consequences(), [Consequence::FilmChanged { slot: 1 }]);
    let out = plan.apply(&f).unwrap();
    assert_eq!(
        Inspector::new(&out)
            .unwrap()
            .inspect_look(1)
            .unwrap()
            .recipe
            .settings[&Setting::Color],
        Value::Integer(1)
    );
    let plan = reader
        .plan_edits(&[edit(1, Setting::Color, Value::Integer(0))])
        .unwrap();
    assert!(plan.changes().is_empty());
    assert_eq!(plan.apply(&f).unwrap(), f);
    let recipe = Recipe {
        name: "descriptive name, not a rename".into(),
        settings: BTreeMap::from([(Setting::WhiteBalance, Value::Choice("SHADE".into()))]),
    };
    let plan = reader.plan_recipe(2, &recipe).unwrap();
    assert_eq!(
        plan.consequences(),
        [Consequence::WhiteBalanceChanged { slot: 2 }]
    );
    assert!(reader.plan_recipe(0, &Recipe::default()).is_err());
}
#[test]
fn unsupported_ambiguous_duplicate_and_invalid_edits_fail_atomically() {
    let f = file("X100F");
    let reader = Inspector::new(&f).unwrap();
    for (setting, value) in [
        (Setting::Highlight, Value::HalfSteps(1)),
        (Setting::Sharpness, Value::Integer(-5)),
        (Setting::Grain, Value::Choice("WEAK SMALL".into())),
        (Setting::Kelvin, Value::Integer(5050)),
        (Setting::FilmSimulation, Value::Choice("ETERNA".into())),
        (Setting::Clarity, Value::Integer(1)),
    ] {
        assert!(
            reader
                .plan_edits(&[
                    edit(1, Setting::Sharpness, Value::Integer(1)),
                    edit(2, setting, value)
                ])
                .is_err()
        );
    }
    let e = edit(1, Setting::Color, Value::Integer(-1));
    assert!(reader.plan_edits(&[e.clone(), e]).is_err());
    assert!(
        reader
            .plan_edits(&[edit(8, Setting::Color, Value::Integer(1))])
            .is_err()
    );
    let unknown = patch(&f, 3909 + 7, &[255]);
    assert!(
        Inspector::new(&unknown)
            .unwrap()
            .plan_edits(&[edit(1, Setting::Color, Value::Integer(0))])
            .is_err()
    );
    let bad = patch(&file("X-T3"), 500, &[2]);
    assert!(Inspector::new(&bad).unwrap().plan_edits(&[]).is_err());
}
#[test]
fn xt3_names_preserve_padding_and_require_explicit_bounded_ascii() {
    let base = file("X-T3");
    let mut bytes = base.bytes().to_vec();
    let at = 31658 + 67;
    bytes[at..at + 5].copy_from_slice(b"OLD\0Z");
    let f = SettingsFile::parse(bytes).unwrap();
    let sum = Inspector::new(&f).unwrap().checksum().unwrap().computed;
    let f = patch(&f, 176, &sum.to_le_bytes());
    let reader = Inspector::new(&f).unwrap();
    let plan = reader
        .plan_with_names(
            &[],
            &[NameEdit {
                slot: 1,
                name: "N".into(),
            }],
        )
        .unwrap();
    let out = plan.apply(&f).unwrap();
    assert_eq!(&out.bytes()[at..at + 5], b"N\0\0\0Z");
    assert!(Inspector::new(&out).unwrap().checksum().unwrap().matches);
    assert!(matches!(&plan.changes()[0],Difference::Name{after:Some(name),..}if name=="N"));
    for name in ["1234567890123456", "é", "a\nb", "a\0b"] {
        assert!(
            reader
                .plan_with_names(
                    &[],
                    &[NameEdit {
                        slot: 1,
                        name: name.into()
                    }]
                )
                .is_err()
        );
    }
    let empty = reader
        .plan_with_names(
            &[],
            &[NameEdit {
                slot: 1,
                name: String::new(),
            }],
        )
        .unwrap()
        .apply(&f)
        .unwrap();
    assert_eq!(
        Inspector::new(&empty)
            .unwrap()
            .slot(1)
            .unwrap()
            .name
            .as_deref(),
        Some("")
    );
    assert!(
        Inspector::new(&file("X100F"))
            .unwrap()
            .plan_with_names(
                &[],
                &[NameEdit {
                    slot: 1,
                    name: "TEST".into()
                }]
            )
            .is_err()
    );
}
fn gfx50r() -> SettingsFile {
    patch(&file("GFX 50R"), 452, &[4])
}
#[test]
fn gfx50r_edits_seal_the_candidate_whatever_the_source_stored() {
    let a = 3909 + 256;
    // A camera's own download after a restore: a stored sum the rule does not give.
    let f = patch(&gfx50r(), 3108, &[0xa9, 0x31, 0, 0]);
    let f = patch(&f, a - 32, &[10]);
    let reader = Inspector::new(&f).unwrap();
    let before = reader.upload_checksum().unwrap();
    assert_ne!(before.stored, before.computed);
    let plan = reader
        .plan_edits(&[
            edit(2, Setting::ColorChrome, Value::Choice("STRONG".into())),
            edit(2, Setting::Grain, Value::Choice("OFF".into())),
            edit(2, Setting::SmoothSkin, Value::Choice("WEAK".into())),
            edit(2, Setting::WhiteBalance, Value::Choice("KELVIN".into())),
            edit(2, Setting::Kelvin, Value::Integer(4500)),
            edit(2, Setting::Sharpness, Value::Integer(-4)),
        ])
        .unwrap();
    assert_eq!(plan.checksum_change(), None);
    let out = plan.apply(&f).unwrap();
    let after = Inspector::new(&out).unwrap().upload_checksum().unwrap();
    assert_eq!(after.stored, after.computed);
    assert_eq!(
        plan.upload_checksum_change(),
        Some((before.stored, after.stored))
    );
    assert_eq!(
        [
            out.bytes()[a + 12],
            out.bytes()[a + 13],
            out.bytes()[a + 95]
        ],
        [2, 2, 1]
    );
    assert_eq!(
        [out.bytes()[a - 33], out.bytes()[a - 32], out.bytes()[a + 9]],
        [8, 12, 8]
    );
    assert_eq!(out.bytes()[500], 173);
    assert_eq!(out.body_identity(), f.body_identity());
    assert!(!format!("{plan:?}").contains("SECRET"));
    let changed: Vec<_> = (0..5660)
        .filter(|at| f.bytes()[*at] != out.bytes()[*at])
        .collect();
    let mut expected = vec![3108, 3109, a - 33, a - 32, a + 9, a + 12, a + 13, a + 95];
    expected.sort_unstable();
    assert_eq!(changed, expected);
    assert!(plan.apply(&patch(&f, 500, &[1])).is_err());
    // A no-op still seals: the candidate is what a camera would accept.
    let plan = reader
        .plan_edits(&[edit(1, Setting::Sharpness, Value::Integer(4))])
        .unwrap();
    assert!(plan.changes().is_empty());
    let sum = Inspector::new(&plan.apply(&f).unwrap())
        .unwrap()
        .upload_checksum()
        .unwrap();
    assert_eq!(sum.stored, sum.computed);
}
#[test]
fn gfx50r_rejects_what_was_not_measured() {
    let f = patch(&gfx50r(), 3909 - 32, &[10]);
    let reader = Inspector::new(&f).unwrap();
    for bad in [
        edit(1, Setting::SmoothSkin, Value::Choice("STRONG".into())),
        edit(1, Setting::FilmSimulation, Value::Choice("ETERNA".into())),
        edit(1, Setting::WhiteBalanceRed, Value::Integer(2)),
        edit(1, Setting::Grain, Value::Choice("WEAK SMALL".into())),
    ] {
        assert!(reader.plan_edits(&[bad]).is_err());
    }
    let kelvin = |value| {
        reader.plan_edits(&[
            edit(1, Setting::WhiteBalance, Value::Choice("KELVIN".into())),
            edit(1, Setting::Kelvin, Value::Integer(value)),
        ])
    };
    assert!(kelvin(5000).is_ok());
    assert!(kelvin(4500).is_ok());
    assert!(kelvin(4800).is_err());
    let rename = [NameEdit {
        slot: 1,
        name: "NAME".into(),
    }];
    assert!(
        reader
            .plan_with_names(&[], &rename)
            .unwrap_err()
            .contains("unmeasured")
    );
    let x100f = file("X100F");
    let reader = Inspector::new(&x100f).unwrap();
    assert!(
        reader
            .plan_edits(&[edit(1, Setting::SmoothSkin, Value::Choice("WEAK".into()))])
            .is_err()
    );
    assert!(
        reader
            .plan_with_names(&[], &rename)
            .unwrap_err()
            .contains("X100F")
    );
}
