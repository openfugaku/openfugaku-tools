//! Every firmware in the bundled catalog resolves through the shared open path
//! to the point just before execution, or stops at a named, expected gap.
//!
//! The plan reads no firmware bytes, so this runs without a firmware library.
//! A firmware that newly opens, or newly fails, changes the table below: a
//! body falling off the shared path fails here rather than at a camera.
use crate::support;
use fujimod_catalog_configuration::{RunEngine, RunInputs};
use fujimod_emulator_camera::{
    FirmwareChoice, Library, Request, Stage, StartupPath, open, open_unbooted, plan,
};

/// What the plan of one firmware reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expected {
    /// It plans through this startup path, and the open observes REC.
    Rec(StartupPath),
    /// It plans through this startup path; the firmware declares no REC
    /// readiness facts or has no located user profile to start past its
    /// first-start pages, so the open returns the camera before its first
    /// instruction.
    Started(StartupPath),
    /// It stops at a gap whose refusal contains this text.
    Gap(&'static str),
}

use Expected::{Gap, Rec, Started};
use StartupPath::{Application, Exr2, Xp5};

const NOT_A_CAMERA: &str = "cannot be opened as a camera";
const NO_XP5_INPUTS: &str = "declares no XP5 startup inputs yet";
const NO_DRAM: &str = "declares no DRAM address space";
const PLAN: &str = "starts from an application startup plan";
const NO_START: &str = "declares no start";

/// Every bundled firmware and what its plan reaches.
const EXPECTED: &[(&str, Expected)] = &[
    (
        "gfx100ii-250",
        Gap("no XP5 boot manifest is bundled for gfx100ii-250"),
    ),
    ("gfx100ii-251", Rec(Xp5)),
    ("gfx100rf-112", Gap(NO_XP5_INPUTS)),
    ("gfx100rf-114", Gap(NO_XP5_INPUTS)),
    ("gfx100s-213", Gap(PLAN)),
    ("gfx50r-311", Gap(PLAN)),
    ("gfx50sii-212", Gap(NO_START)),
    ("x100-211", Gap(NO_START)),
    ("x100f-212", Started(Application)),
    ("x100s-121", Started(Exr2)),
    ("x100t-111", Rec(Exr2)),
    ("x100v-301", Started(Application)),
    ("x100vi-131", Started(Xp5)),
    ("x20-103", Rec(Exr2)),
    ("x30-103", Rec(Exr2)),
    ("x70-110", Rec(Exr2)),
    ("xa1-150", Started(Exr2)),
    ("xa2-130", Started(Exr2)),
    ("xa3-222", Gap(NOT_A_CAMERA)),
    ("xe1-271", Gap(NO_START)),
    ("xe2-411", Rec(Exr2)),
    ("xe2s-111", Rec(Exr2)),
    ("xe3-132", Gap(NO_START)),
    ("xe4-201", Started(Application)),
    ("xe5-110", Gap(NO_DRAM)),
    ("xe5-111", Gap(NO_DRAM)),
    ("xe5-112", Rec(Xp5)),
    ("xh1-215", Started(Application)),
    ("xh2-530", Started(Xp5)),
    ("xh2-533", Started(Xp5)),
    ("xh2s-730", Rec(Xp5)),
    ("xm1-101", Started(Exr2)),
    ("xm1-120", Started(Exr2)),
    ("xm1-150", Rec(Exr2)),
    ("xm5-130", Started(Xp5)),
    ("xpro1-382", Gap(NO_START)),
    ("xpro2-511", Gap(PLAN)),
    ("xpro3-200", Gap(PLAN)),
    ("xq1-121", Started(Exr2)),
    ("xq2-101", Started(Exr2)),
    ("xs10-311", Started(Application)),
    ("xs20-330", Rec(Xp5)),
    ("xt1-552", Rec(Exr2)),
    ("xt10-131", Rec(Exr2)),
    ("xt2-441", Started(Application)),
    ("xt20-211", Started(Application)),
    ("xt3-511", Started(Application)),
    ("xt30-201", Started(Application)),
    ("xt30ii-204", Started(Application)),
    ("xt4-212", Started(Application)),
    ("xt5-431", Rec(Xp5)),
    ("xt5-432", Rec(Xp5)),
    ("xt50-132", Rec(Xp5)),
];

/// What one firmware's plan reaches, or its refusal.
fn reached(library: &Library, body: &str, firmware: &str) -> Result<Expected, String> {
    let request = Request::new(body, FirmwareChoice::Named(firmware.into()));
    let plan = plan(library, &request).map_err(|error| error.detail)?;
    assert_eq!(
        plan.firmware, firmware,
        "{body} {firmware} planned another firmware"
    );
    assert_eq!(
        plan.resolved.configuration.id, firmware,
        "{firmware} planned another run configuration"
    );
    // The session default can only ask for settings the firmware's record places.
    let resolved = &plan.resolved;
    let defaults = match &resolved.inputs {
        Some(RunInputs::Exr2(inputs)) => inputs.settings.as_ref(),
        _ => resolved
            .configuration
            .preset
            .as_ref()
            .and_then(|preset| preset.settings.as_ref()),
    };
    if let Some(defaults) = defaults.filter(|defaults| !defaults.requested.is_empty()) {
        let layout =
            resolved.reference.settings.as_ref().unwrap_or_else(|| {
                panic!("{firmware} asks for settings and has no settings record")
            });
        assert!(
            plan.path != Xp5 || layout.profile.is_some(),
            "{firmware} asks for settings and has no located user profile"
        );
        for (name, value) in &defaults.requested {
            assert!(
                layout
                    .settings
                    .get(name)
                    .is_some_and(|setting| setting.values.contains_key(value)),
                "{firmware} asks for {name}={value}, which its settings record does not hold"
            );
        }
    }
    Ok(match plan.rec_unobserved {
        None => Rec(plan.path),
        Some(_) => Started(plan.path),
    })
}

#[test]
fn every_catalog_firmware_plans_through_the_shared_path_or_names_its_gap() {
    let library = Library::without_directory().expect("bundled catalog");
    let mut seen = Vec::new();
    let mut wrong = Vec::new();
    for (id, expected) in EXPECTED {
        let firmware = library.firmware(id).expect("catalog firmware");
        seen.push(*id);
        let outcome = reached(&library, &firmware.body_id, id);
        let matches = match (expected, &outcome) {
            (Gap(text), Err(refusal)) => refusal.contains(text),
            (expected, Ok(reached)) => expected == reached,
            (_, Err(_)) => false,
        };
        eprintln!("{id}: {outcome:?}");
        if !matches {
            wrong.push(format!("{id}: expected {expected:?}, reached {outcome:?}"));
        }
    }
    assert!(wrong.is_empty(), "plans changed:\n{}", wrong.join("\n"));
    // Every catalog firmware has a row, so a new one must be placed.
    let mut catalog: Vec<String> = fujimod_catalog::ReferenceCatalog::bundled()
        .expect("bundled catalog")
        .firmware_ids()
        .map(str::to_owned)
        .collect();
    catalog.sort();
    let mut listed: Vec<String> = seen.iter().map(|id| (*id).to_owned()).collect();
    listed.sort();
    assert_eq!(listed, catalog, "the table lists every catalog firmware");
}

#[test]
fn a_body_opens_its_newest_firmware_and_names_refusals() {
    let library = Library::without_directory().expect("bundled catalog");
    let newest = plan(&library, &Request::new("xh2", FirmwareChoice::Newest)).unwrap();
    assert_eq!(newest.firmware, "xh2-533");
    let by_version = plan(
        &library,
        &Request::new("xh2s", FirmwareChoice::Named("7.30".into())),
    )
    .unwrap();
    assert_eq!(by_version.firmware, "xh2s-730");
    let refusal = |body: &str, firmware: FirmwareChoice| {
        plan(&library, &Request::new(body, firmware))
            .err()
            .expect("a refusal")
            .detail
    };
    assert_eq!(
        refusal("xh2s", FirmwareChoice::Named("xh2-530".into())),
        "xh2-530 is X-H2 firmware, not X-H2S"
    );
    assert!(
        refusal("xh2s", FirmwareChoice::Named("9.99".into()))
            .contains("body xh2s has no firmware 9.99; the catalog has 7.30")
    );
    assert!(refusal("x70", FirmwareChoice::Empty).contains("cannot start from an empty flash"));
    assert!(refusal("xa3", FirmwareChoice::Newest).contains("cannot be opened as a camera"));
    assert!(refusal("no-such-body", FirmwareChoice::Newest).contains("not in the catalog"));
}

const WITHOUT_USER_PROFILE: [(&str, &str); 3] = [
    ("x100vi", "x100vi-131"),
    ("xh2", "xh2-530"),
    ("xh2", "xh2-533"),
];

#[test]
fn a_firmware_without_a_user_profile_plans_an_unstarted_camera_and_refuses_settings() {
    let library = Library::without_directory().expect("bundled catalog");
    for (body, firmware) in WITHOUT_USER_PROFILE {
        let mut request = Request::new(body, FirmwareChoice::Named(firmware.into()));
        let reason = plan(&library, &request).unwrap().rec_unobserved.unwrap();
        assert!(reason.contains("no located user profile"), "{reason}");
        request.settings = [("setup".to_owned(), "done".to_owned())].into();
        let refused = plan(&library, &request).err().unwrap().detail;
        assert!(refused.contains("no located user profile"), "{refused}");
    }
    let located = Request::new("xh2s", FirmwareChoice::Named("xh2s-730".into()));
    assert_eq!(plan(&library, &located).unwrap().rec_unobserved, None);
}

#[test]
fn a_firmware_without_a_user_profile_opens_before_its_first_instruction() {
    for (body, firmware) in WITHOUT_USER_PROFILE {
        let Some(library) = support::library_for(firmware) else {
            eprintln!("skipped: firmware library has no {firmware} update");
            continue;
        };
        let mut request = Request::new(body, FirmwareChoice::Named(firmware.into()));
        request.engine = Some(RunEngine::Unicorn);
        let opened = open(&library, &support::state(), request.clone()).expect("stock open");
        assert_eq!(opened.stage, Stage::BootRom);
        assert!(opened.rec_unobserved.is_some());
        let executed: u64 = opened.session().board.instruction_counts().iter().sum();
        assert_eq!(executed, 0);
        // A checkpoint restores into this camera, whose caller did not ask for REC.
        let unbooted = open_unbooted(&library, request).expect("unbooted camera");
        assert_eq!(unbooted.rec_unobserved, None);
    }
}

#[test]
fn cards_are_accepted_by_the_slots_a_body_declares() {
    let library = Library::without_directory().expect("bundled catalog");
    let mut request = Request::new("x70", FirmwareChoice::Newest);
    request.cards.sd_card_2 = Some(Default::default());
    let refusal = plan(&library, &request).err().unwrap().detail;
    assert_eq!(
        refusal,
        "body x70 has no sd_card_2 slot; its slots: sd_card"
    );
    let mut request = Request::new("xh2s", FirmwareChoice::Newest);
    request.cards.cfexpress_card = Some(Default::default());
    assert_eq!(
        plan(&library, &request).err().unwrap().detail,
        "CFexpress is not modeled yet"
    );
    let mut request = Request::new("xt5", FirmwareChoice::Newest);
    request.cards.sd_card_2 = Some(Default::default());
    plan(&library, &request).expect("X-T5 has a second SD slot");
}

/// A camera description of `body` whose first SD card has these extra fields.
fn described_card(body: &str, card: serde_json::Value) -> Result<Request, String> {
    let camera = serde_json::from_value(serde_json::json!({ "body": body, "sd_card": card }))
        .map_err(|error| error.to_string())?;
    fujimod_emulator_camera::description::request(&camera, std::path::Path::new("."))
}

fn slow_card() -> serde_json::Value {
    serde_json::json!({
        "timing": {
            "seed": 3,
            "command_us": [20, 60],
            "read_access_us": [200, 900],
            "read_block_us": [12, 14],
            "write_block_us": [48, 52],
            "write_busy_us": [500, 4000],
        },
        "data_faults": [{"kind": "no_answer", "direction": "write", "after_transfers": 4}],
    })
}

#[test]
fn an_x_processor_5_sd_card_takes_a_timing_and_declared_faults() {
    let library = Library::without_directory().expect("bundled catalog");
    let request = described_card("xe5", slow_card()).unwrap();
    plan(&library, &request).expect("the X-E5's card takes a timing");
    let card = request.cards.sd_card.as_ref().unwrap();
    let timing = serde_json::to_value(&card.timing).unwrap();
    assert_eq!(timing["write_block_us"], serde_json::json!([48, 52]));
    assert_eq!(timing["gc_permille"], 0);
    assert_eq!(
        serde_json::to_value(&card.data_faults).unwrap(),
        serde_json::json!([{
            "kind": "no_answer", "direction": "write", "sector": null,
            "after_sectors": 0, "occurrences": 1, "after_transfers": 4,
        }])
    );
    // Without the fields the card answers as it always did.
    let plain = described_card("xe5", serde_json::json!({})).unwrap();
    let card = plain.cards.sd_card.as_ref().unwrap();
    assert!(card.timing.is_none() && card.data_faults.is_empty());
}

#[test]
fn the_example_card_timings_describe_an_x_processor_5_card() {
    let library = Library::without_directory().expect("bundled catalog");
    for text in [
        include_str!("../../../../examples/sd-card-timing/normal.json"),
        include_str!("../../../../examples/sd-card-timing/slow.json"),
        include_str!("../../../../examples/sd-card-timing/stalling.json"),
    ] {
        let timing: serde_json::Value = serde_json::from_str(text).unwrap();
        let request = described_card("xe5", serde_json::json!({ "timing": timing })).unwrap();
        plan(&library, &request).unwrap();
    }
}

#[test]
fn a_card_timing_or_fault_is_refused_where_it_would_do_nothing() {
    let library = Library::without_directory().expect("bundled catalog");
    for (body, processor) in [("x70", "EXR II"), ("xt4", "X-Processor 4")] {
        for field in ["timing", "data_faults"] {
            let mut card = serde_json::json!({});
            card[field] = slow_card()[field].clone();
            let request = described_card(body, card).unwrap();
            let refusal = plan(&library, &request).err().unwrap().detail;
            assert!(
                refusal.contains("X-Processor 5 only") && refusal.contains(processor),
                "{refusal}"
            );
        }
    }
    let mut absent = slow_card();
    absent["present"] = false.into();
    let request = described_card("xe5", absent).unwrap();
    let refusal = plan(&library, &request).err().unwrap().detail;
    assert!(refusal.contains("absent"), "{refusal}");
}

#[test]
fn a_lens_part_is_accepted_where_the_start_fits_it() {
    let library = Library::without_directory().expect("bundled catalog");
    let mut request = Request::new("xt5", FirmwareChoice::Newest);
    request.lens = Some("catalog/parts/xf70-300-lens".into());
    plan(&library, &request).expect("an X-Processor 5 start fits a lens part");
    let mut request = Request::new("xt4", FirmwareChoice::Newest);
    request.lens = Some("catalog/parts/xf70-300-lens".into());
    assert_eq!(
        plan(&library, &request).err().unwrap().detail,
        "a lens description is not modeled for X-Processor 4 yet"
    );
}
