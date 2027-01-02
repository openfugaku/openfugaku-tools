//! A body's catalog ladders as the panel's ladder wiring.
//!
//! The bands, samples and evidence come from the body's physical-controls
//! record. The value each wire reads with no control held comes from the run:
//! an ADC ladder reads the ADC block input's sample on its channel, and a
//! register ladder reads the body's declared released value or, where the
//! body has none, the run configuration's ladder input. A ladder without a
//! key-free value, a control without an emulator key and a wire whose
//! resolution differs from the model's are refused, never approximated.
//!
//! The catalog's physical-controls schema has no field yet for contact sets
//! (two keys on one wire, or a key with a latched position), position-dial
//! bands, pad diagonals, command-dial wiring, push pads or switch bits. For a
//! body whose decode establishes them, `extension` adds them from the
//! board's own table below.

use crate::{keys::Key, ladders};
use fujimod_catalog_configuration::{
    RunInputs,
    application::{ApplicationBlockInput, ApplicationRunInputs},
};
use fujimod_catalog_controls::{ControlLadder, LadderWire, PhysicalControls};
use fujimod_catalog_resolution::ResolvedConfiguration;
use fujimod_emulator_devices::parts::pins::Pin;

/// Catalog control identities, including pad directions, and the emulator key
/// that presses each. A ladder rung on any other identity is refused.
const CONTROL_KEYS: [(&str, Key); 39] = [
    ("afon_button", Key::AfOn),
    ("fn_button", Key::Fn1),
    ("iso_button", Key::Iso),
    ("wb_button", Key::WhiteBalance),
    (
        "secondary_monitor_backlight_button",
        Key::SecondaryMonitorLight,
    ),
    ("movie_recording_button", Key::MovieRecord),
    ("menu_ok_button", Key::Menu),
    ("disp_back_bluetooth_button", Key::Back),
    ("disp_back_button", Key::Back),
    ("selector_up_button", Key::Up),
    ("selector_down_button", Key::Down),
    ("selector_left_button", Key::Left),
    ("selector_right_button", Key::Right),
    ("delete_button", Key::Delete),
    ("drive_button", Key::Drive),
    ("drive_delete_button", Key::Delete),
    ("view_mode_button", Key::ViewMode),
    ("fn1_button", Key::Fn1),
    ("fn2_button", Key::Fn2),
    ("fn3_button", Key::Fn3),
    ("fn4_button", Key::Fn4),
    ("fn5_button", Key::Fn5),
    ("fn6_button", Key::Fn6),
    ("bluetooth_button", Key::Bluetooth),
    ("quick_menu_button", Key::Quick),
    ("focus_stick.up", Key::StickUp),
    ("focus_stick.down", Key::StickDown),
    ("focus_stick.left", Key::StickLeft),
    ("focus_stick.right", Key::StickRight),
    ("focus_stick", Key::StickPush),
    ("playback_button", Key::Play),
    ("play_button", Key::Play),
    ("q_button", Key::Quick),
    ("ael_button", Key::AeLock),
    ("ae_lock_button", Key::AeLock),
    ("ael_afl_button", Key::AeLock),
    ("af_ae_lock_button", Key::AeLock),
    ("viewfinder_selector", Key::ViewMode),
    ("af_on_button", Key::AfOn),
];

/// The emulator key that presses a catalog control identity, if one exists.
pub fn key_for_control(control_id: &str) -> Option<Key> {
    CONTROL_KEYS
        .iter()
        .find(|(id, _)| *id == control_id)
        .map(|(_, key)| *key)
}

/// The resolved body's ladder wiring, or `None` when the body declares no
/// ladder.
pub fn ladders(resolved: &ResolvedConfiguration) -> Result<Option<ladders::Options>, String> {
    let body = &resolved.reference.body.id;
    let Some(document) = resolved.reference.physical_controls.as_ref() else {
        return Ok(None);
    };
    let controls = PhysicalControls::decode_document(document, body)?;
    controls.validate()?;
    if controls.ladders.is_empty() {
        return Ok(None);
    }
    let inputs = match resolved.inputs.as_ref() {
        Some(RunInputs::Xp5(inputs)) => inputs,
        _ => {
            return Err(format!(
                "body {body} declares ladders but the run has no XP5 inputs"
            ));
        }
    };
    let ladders = controls
        .ladders
        .iter()
        .map(|ladder| model_ladder(body, ladder, inputs))
        .collect::<Result<Vec<_>, _>>()?;
    let mut options = ladders::Options {
        ladders,
        dials: Vec::new(),
        coded_dials: Vec::new(),
        switches: Vec::new(),
        gpio_switches: Vec::new(),
        analog_selectors: Vec::new(),
        rear_dial: None,
        front_dial: None,
        fn_dial: None,
        gpio_keys: Vec::new(),
        coupled_contacts: Vec::new(),
    };
    extension(body, &mut options, inputs)?;
    options.validate()?;
    Ok(Some(options))
}

fn model_ladder(
    body: &str,
    ladder: &ControlLadder,
    inputs: &ApplicationRunInputs,
) -> Result<ladders::Ladder, String> {
    let wire = ladder.wire;
    let unmapped: Vec<&str> = ladder
        .rungs
        .iter()
        .map(|rung| rung.control_id.as_str())
        .filter(|id| key_for_control(id).is_none())
        .collect();
    if !unmapped.is_empty() {
        return Err(format!(
            "{body} {wire:?} rungs {} have no emulator key",
            unmapped.join(", ")
        ));
    }
    let wire = match wire {
        LadderWire::Adc { channel } => {
            let sample = adc_sample(inputs, channel)?;
            if ladder.released.is_some_and(|released| released != sample) {
                return Err(format!(
                    "{body} ADC ladder {channel} declares a released value other than the run's ADC sample {sample}"
                ));
            }
            if let Some(rung) = ladder.rungs.iter().find(|rung| rung.contains(sample)) {
                return Err(format!(
                    "{body} ADC channel {channel} sample {sample} holds {} from power-on",
                    rung.control_id
                ));
            }
            ladders::Wire::Adc { channel }
        }
        LadderWire::PowerControllerRegister { register } => {
            let supplied = inputs
                .ladders
                .iter()
                .find(|input| input.wire == wire)
                .map(|input| input.released);
            let released = match (ladder.released, supplied) {
                (Some(_), Some(_)) => {
                    return Err(format!(
                        "{body} register {register:#x} ladder has a released value from both the body and the run"
                    ));
                }
                (Some(released), None) | (None, Some(released)) => released,
                (None, None) => {
                    return Err(format!(
                        "{body} register {register:#x} ladder has no released value: the body declares none and the run supplies none"
                    ));
                }
            };
            ladders::Wire::PowerControllerRegister { register, released }
        }
    };
    Ok(ladders::Ladder {
        wire,
        levels: ladder.levels,
        rungs: ladder
            .rungs
            .iter()
            .map(|rung| ladders::Rung {
                key: key_for_control(&rung.control_id).expect("checked above"),
                band_low: rung.band_low,
                band_high: rung.band_high,
                sample: rung.sample,
                basis: rung.basis.clone(),
            })
            .collect(),
        sets: Vec::new(),
    })
}

/// Basis of every band the X-T5 table below declares.
const XT5_BANDS: &str = "X-T5 4.31 factory key-band table: configuration store halfwords read through \
0x14951b0 (factory page of the stock update, XOR 0xff), for the scanner rows of table 0x1c09ca8 and the \
ladder callbacks that accept combined presses. The sample is the band midpoint.";

fn midpoint(low: u16, high: u16) -> u16 {
    low + (high - low) / 2
}

fn positions(entries: &[(&str, &[&str], u16, u16, bool)]) -> Vec<ladders::Position> {
    entries
        .iter()
        .map(|&(label, aliases, low, high, contact)| ladders::Position {
            label: label.into(),
            aliases: aliases.iter().map(|alias| (*alias).to_owned()).collect(),
            band_low: low,
            band_high: high,
            sample: midpoint(low, high),
            contact,
        })
        .collect()
}

/// The board's table of decoded controls the catalog cannot yet express, by
/// body. Bodies without an entry are unchanged.
fn extension(
    body: &str,
    options: &mut ladders::Options,
    inputs: &ApplicationRunInputs,
) -> Result<(), String> {
    match body {
        "xt5" => xt5_extension(options),
        "x100vi" => x100vi_extension(options, inputs),
        "xe5" => xe5_extension(options),
        "xh2" => xh2_extension(options),
        "xh2s" => xh2s_extension(options, adc_sample(inputs, 3)?),
        "xs20" => xs20_extension(options, adc_sample(inputs, 8)?),
        "xm5" => xm5_extension(options, adc_sample(inputs, 7)?),
        "xt50" => xt50_extension(options),
        "gfx100ii" => {
            let fn_ladder = options
                .ladders
                .iter_mut()
                .find(|ladder| ladder.wire == (ladders::Wire::Adc { channel: 13 }))
                .ok_or("GFX 100 II Fn1 and Fn2 share the ADC 13 ladder")?;
            for (keys, band_low, band_high, sample) in [
                ([Key::Fn1, Key::Fn2], 2326, 2617, 2471),
                ([Key::Fn1, Key::Fn3], 1880, 2101, 1990),
                ([Key::Fn2, Key::Fn3], 789, 1879, 1400),
            ] {
                fn_ladder.sets.push(ladders::ContactSet {
                    keys: keys.to_vec(),
                    position: None,
                    band_low,
                    band_high,
                    sample,
                    basis: "GFX 100 II 2.51 ADC 13 factory band; stock replay reported \
                            both keys on press and release."
                        .into(),
                });
            }
            options.front_dial = Some(ladders::QuadratureDial {
                outputs: ladders::QuadratureOutputs::Adc { channels: [1, 2] },
                rest_phase: 3,
                edge_period_ms: 35,
                edges_per_step: -1,
                basis: "GFX 100 II 2.51 records 0x1dcc150/178 use mode 1 in 0x1502a68, \
                        comparing ADC 1/2 with hysteresis thresholds 2560/1536. A stock \
                        replay from phase 3 emitted key 37 on 3->1 and 36 on 3->2, \
                        one event per Gray edge in both directions."
                    .into(),
            });
            options.rear_dial = Some(ladders::CommandDial::Quadrature(ladders::QuadratureDial {
                outputs: ladders::QuadratureOutputs::Gpio {
                    pins: [Pin { port: 0, pin: 15 }, Pin { port: 0, pin: 12 }],
                },
                rest_phase: 3,
                edge_period_ms: 35,
                edges_per_step: -1,
                basis: "GFX 100 II 2.51 rear encoder record 0x1dcc100 samples GPIO \
                        0.15 and 0.12 (phase high and low bits). With GPIO 0.10 idle, \
                        stock emitted key 34 on 3->1 and 33 on 3->2, one per Gray edge."
                    .into(),
            }));
            let idle = adc_sample(inputs, 11)?;
            if !(3751..=4095).contains(&idle) {
                return Err(format!(
                    "GFX 100 II ADC 11 starts with a contact held: {idle}"
                ));
            }
            let front_ladder = options
                .ladders
                .iter_mut()
                .find(|ladder| ladder.wire == (ladders::Wire::Adc { channel: 11 }))
                .ok_or("GFX 100 II Fn5 and front dial press share the ADC 11 ladder")?;
            front_ladder.rungs.push(ladders::Rung {
                key: Key::FrontPush,
                band_low: 2102,
                band_high: 2325,
                sample: 2213,
                basis: "GFX 100 II 2.51 row 26 (CMD2_PUSH) reads ADC 11 in 0x014fe3c0. \
                        Factory tags 0x3903/0x3901 bound the standalone press. Stock \
                        replay observed key 38 press at 2213 and release at 4095."
                    .into(),
            });
            for (keys, band_low, band_high, sample) in [
                ([Key::Fn5, Key::Fn6], 2326, 2617, 2471),
                ([Key::Fn5, Key::FrontPush], 1880, 2101, 1990),
                ([Key::Fn6, Key::FrontPush], 100, 1879, 1400),
            ] {
                front_ladder.sets.push(ladders::ContactSet {
                    keys: keys.to_vec(),
                    position: None,
                    band_low,
                    band_high,
                    sample,
                    basis: "GFX 100 II 2.51 ADC 11 factory band; stock replay reported \
                            both keys on press and release."
                        .into(),
                });
            }
            options.gpio_keys.push(ladders::GpioKey {
                key: Key::AfOn,
                pin: Pin { port: 0, pin: 14 },
                active_high: false,
                basis: "GFX 100 II 2.51 scanner row 28 reports key 18 on active-low \
                        GPIO 0.14. Stock names event 0x2028 KEY_FUNC_AF_ON."
                    .into(),
            });
            options.gpio_keys.push(ladders::GpioKey {
                key: Key::RearPush,
                pin: Pin { port: 0, pin: 13 },
                active_high: false,
                basis: "GFX 100 II 2.51 scanner row 27 (CMD_PUSH) compares GPIO 0.13 \
                        to the released level 1. A strict stock replay observed key 35 \
                        press at level 0 and release at level 1."
                    .into(),
            });
            let idle = adc_sample(inputs, 3)?;
            let mut exposure = positions(&[
                ("P", &[], 1391, 1789, false),
                ("S", &[], 993, 1390, false),
                ("A", &[], 593, 992, false),
                ("M", &[], 100, 592, false),
                ("C1", &[], 3875, 4095, false),
                ("C2", &[], 3438, 3874, false),
                ("C3", &[], 3013, 3437, false),
                ("C4", &[], 2599, 3012, false),
                ("C5", &[], 2192, 2598, false),
                ("C6", &[], 1790, 2191, false),
            ]);
            let initial = exposure
                .iter_mut()
                .find(|position| (position.band_low..=position.band_high).contains(&idle))
                .ok_or_else(|| {
                    format!("GFX 100 II exposure mode dial cannot start at ADC sample {idle}")
                })?;
            initial.sample = idle;
            options.dials.push(ladders::PositionDial {
                name: "exposure".into(),
                aliases: vec!["mode_dial".into()],
                channel: 3,
                positions: exposure,
                basis: "GFX 100 II 2.51 scanner rows 13-22 name ADC 3. Type 1 reads factory \
                        bands from tags 0x36f8..0x371e and compares the ADC cache at 0x21fbe06. \
                        Physical keys 57-66 follow P/S/A/M/C1-C6."
                    .into(),
            });
            let idle = adc_sample(inputs, 5)?;
            let mut mode = positions(&[
                ("STILL", &[], 3751, 4095, false),
                ("MOVIE", &[], 3067, 3750, true),
            ]);
            let initial = mode
                .iter_mut()
                .find(|position| (position.band_low..=position.band_high).contains(&idle))
                .ok_or_else(|| {
                    format!("GFX100 II STILL/MOVIE switch cannot start at ADC sample {idle}")
                })?;
            initial.sample = idle;
            options.dials.push(ladders::PositionDial {
                name: "mode".into(),
                aliases: vec!["still_movie_mode_switch".into()],
                channel: 5,
                positions: mode,
                basis: "GFX100 II 2.51 row 23 calls 0x14fe5c4, which reads ADC 5. With no buttons \
                        held, factory tags 0x3857/55 give MOVIE and 0x385b/59 give STILL."
                    .into(),
            });
            let ladder = options
                .ladders
                .iter_mut()
                .find(|ladder| ladder.wire == (ladders::Wire::Adc { channel: 5 }))
                .ok_or("GFX100 II STILL/MOVIE switch shares the ADC 5 DELETE ladder")?;
            ladder.sets.push(ladders::ContactSet {
                keys: vec![Key::Delete],
                position: Some("MOVIE".into()),
                band_low: 1880,
                band_high: 2101,
                sample: 1990,
                basis:
                    "Factory tags 0x3847/45 assert both row 23 and row 25, checked in stock REC."
                        .into(),
            });
            for (keys, position, low, high, basis) in [
                (
                    &[Key::Drive][..],
                    Some("MOVIE"),
                    2326,
                    2617,
                    "Factory tags 0x384f/4d assert rows 23 and 24.",
                ),
                (
                    &[Key::Drive, Key::Delete],
                    None,
                    1701,
                    1879,
                    "Factory tags 0x3843/41 assert rows 24 and 25.",
                ),
                (
                    &[Key::Drive, Key::Delete],
                    Some("MOVIE"),
                    100,
                    1700,
                    "Factory tags 0x383f/3d assert rows 23, 24 and 25.",
                ),
            ] {
                ladder.sets.push(ladders::ContactSet {
                    keys: keys.to_vec(),
                    position: position.map(str::to_owned),
                    band_low: low,
                    band_high: high,
                    sample: midpoint(low, high),
                    basis: basis.into(),
                });
            }
            let idle = adc_sample(inputs, 12)?;
            // The lower three bands encode Fn4 held, not alternate idle levels.
            let mut focus = positions(&[
                ("S", &["AF-S"], 3067, 3750, true),
                ("C", &["AF-C"], 3751, 4095, false),
                ("M", &["MF"], 2471, 3066, true),
            ]);
            let initial = focus
                .iter_mut()
                .find(|position| (position.band_low..=position.band_high).contains(&idle))
                .ok_or_else(|| {
                    format!("GFX100 II focus selector cannot start at ADC sample {idle}")
                })?;
            initial.sample = idle;
            options.dials.push(ladders::PositionDial {
                name: "focus".into(),
                aliases: vec!["focus_mode_selector".into(), "af".into()],
                channel: 12,
                positions: focus,
                basis: "GFX100 II 2.51 scanner rows 10/11/12 read ADC 12 through callbacks \
                        0x14fe75c/0x14fe6ec/0x14fe67c. Factory bands were checked against \
                        the configuration page and each position accepted in stock REC."
                    .into(),
            });
            let fn4 = options
                .ladders
                .iter_mut()
                .find(|ladder| ladder.wire == (ladders::Wire::Adc { channel: 12 }))
                .ok_or("GFX 100 II Fn4 shares the ADC 12 focus selector")?;
            for (position, band_low, band_high, sample) in
                [("S", 1880, 2101, 1990), ("M", 100, 1879, 1400)]
            {
                fn4.sets.push(ladders::ContactSet {
                    keys: vec![Key::Fn4],
                    position: Some(position.into()),
                    band_low,
                    band_high,
                    sample,
                    basis: "GFX 100 II 2.51 exact replay reports Fn4 and the selected \
                            focus position together in this factory band."
                        .into(),
                });
            }
            let rear_ladder = options
                .ladders
                .iter_mut()
                .find(|ladder| ladder.wire == (ladders::Wire::Adc { channel: 6 }))
                .ok_or("GFX 100 II AE-L, Q and stick share the ADC 6 ladder")?;
            for (keys, band_low, band_high, sample) in [
                ([Key::AeLock, Key::Quick], 2326, 2617, 2471),
                ([Key::AeLock, Key::StickPush], 1880, 2101, 1990),
                ([Key::Quick, Key::StickPush], 100, 1879, 1400),
            ] {
                rear_ladder.sets.push(ladders::ContactSet {
                    keys: keys.to_vec(),
                    position: None,
                    band_low,
                    band_high,
                    sample,
                    basis: "GFX 100 II 2.51 ADC 6 factory band; stock replay reported \
                            both contacts on press and release."
                        .into(),
                });
            }
            // 2.51 reports ADC 14 directions only while the ADC 6 contact
            // predicate (0x14ff970) is active; the contact alone is stick push.
            options.coupled_contacts.extend(
                [
                    Key::StickUp,
                    Key::StickDown,
                    Key::StickLeft,
                    Key::StickRight,
                ]
                .map(|key| (key, Key::StickPush)),
            );
            Ok(())
        }
        _ => Ok(()),
    }
}

const XM5_GPIO: &str = "X-M5 1.30 scanner row 45 (physical key 89, K_Q): kind 2, source 13 = port 0 pin 13, \
pressed level 0 (the row's upper field), as for the X-S20's GPIO rows; control-ids.generated.json";

const XM5_DIAL: &str = "X-M5 1.30 scanner rows 32 to 43 (physical keys 164 to 175, kind 1) read ADC 7; each row's \
band is a pair of halfwords of the factory configuration page read through the stock tag reader 0x15a6404, \
tags 0x36a0..0x36cf (low at the row's lower tag, high at its upper tag), dumped in the emulator after a strict boot. \
Labels follow the rows' UI events 12292 (AUTO), 12298 (P), 12299 (S), 12300 (A), 12302 (M), 12308 to 12310 \
(C1 to C3), 12311 (C4), 12318 (FILTER) and 12304 (F); Vlog (event 12305) is assigned by elimination, as on the X-S20.";

const XM5_FILM: &str = "X-M5 1.30 scanner rows 20 to 31 (physical keys 27 to 38, kind 5) share the callback \
ui_sample_film_selector 0x151738c: it reads ADC channels 5, 6, 8 and 9 and compares each with factory tag 0x3834 \
(2048) plus or minus half of tag 0x38d0 (1024), the threshold falling on the side of the channel's level at the \
current position, so a channel reads high above 2560 and low below 1536. The twelve-entry table 0x1af5560 gives \
each physical key's four levels (bytes +4..+7, channels 5, 6, 8, 9) in their order around the dial; a key is \
accepted at once from a neighbor in the table and otherwise after tag 0x3805 (100) samples, and debounced over \
tag byte 0x3804 (2) samples. Labels follow the rows' UI events 20540 + k for the k-th film of the owner's manual \
(PROVIA/STANDARD at 20540 to C at 20551), checked on the REC screen in the emulator. The channels read 0 (low) and \
4095 (high), the ADC's rails, outside both thresholds. The firmware's selector state starts at physical key 34 \
(PROVIA/STANDARD, all four low), the body's power-on pose.";

/// The X-M5's Q key is a push contact on a GPIO pad (its scanner row has a pin
/// source, not an ADC channel or a callback); its mode dial is twelve bands on ADC 7 and
/// its film simulation dial a four-channel code on ADC 5, 6, 8 and 9.
fn xm5_extension(options: &mut ladders::Options, initial_mode: u16) -> Result<(), String> {
    options.gpio_keys = vec![
        ladders::GpioKey {
            key: Key::Quick,
            pin: Pin { port: 0, pin: 13 },
            active_high: false,
            basis: XM5_GPIO.into(),
        },
        ladders::GpioKey {
            key: Key::FrontPush,
            pin: Pin { port: 0, pin: 14 },
            active_high: false,
            basis: "X-M5 1.30 scanner row 46 (physical 0x51, CMD2_PUSH, callback 0x1517354) reads \
GPIO pin word 0x0e (0.14) while encoder record 2 is idle; a strict boot delivered physical 81 pressed \
when 0.14 went low and released when it went high."
                .into(),
        },
    ];
    let mut mode = positions(&[
        ("AUTO", &[], 100, 460, false),
        ("P", &[], 461, 767, false),
        ("S", &[], 768, 1071, false),
        ("A", &[], 1072, 1374, false),
        ("M", &[], 1375, 1677, false),
        ("C1", &[], 1678, 1981, false),
        ("C2", &[], 1982, 2289, false),
        ("C3", &[], 2290, 2601, false),
        ("C4", &[], 2602, 2919, false),
        ("FILTER", &[], 2920, 3244, false),
        ("F", &["MOVIE"], 3245, 3578, false),
        ("Vlog", &[], 3579, 4095, false),
    ]);
    // The body's ADC sample on channel 7 is the dial's pose at power-on.
    if let Some(position) = mode
        .iter_mut()
        .find(|position| (position.band_low..=position.band_high).contains(&initial_mode))
    {
        position.sample = initial_mode;
    }
    options.dials.push(ladders::PositionDial {
        name: "mode".into(),
        aliases: vec!["mode_dial".into()],
        channel: 7,
        positions: mode,
        basis: XM5_DIAL.into(),
    });
    let film = [
        ("PROVIA/STANDARD", [false, false, false, false]),
        ("C", [false, true, false, false]),
        ("FS3", [true, true, false, true]),
        ("FS2", [false, true, true, false]),
        ("FS1", [false, false, true, false]),
        ("ACROS", [true, false, true, false]),
        ("NOSTALGIC Neg.", [false, true, false, true]),
        ("CLASSIC Neg.", [false, false, false, true]),
        ("REALA ACE", [false, false, true, true]),
        ("CLASSIC CHROME", [true, true, false, false]),
        ("ASTIA/SOFT", [true, false, false, false]),
        ("Velvia/VIVID", [true, false, true, true]),
    ];
    options.coded_dials.push(ladders::CodedDial {
        name: "film".into(),
        aliases: vec!["film_simulation_dial".into()],
        channels: vec![5, 6, 8, 9],
        low: 0,
        high: 4095,
        positions: film
            .iter()
            .map(|(label, levels)| ladders::CodedPosition {
                label: (*label).into(),
                aliases: Vec::new(),
                levels: levels.to_vec(),
            })
            .collect(),
        basis: XM5_FILM.into(),
    });
    // The command dials are the encoder scanner's (FUN_0151a064, three 0x28-byte entries at
    // 0x1e25f88, count 0x1af5840): two sample a Gray pair on GPIO pin words 9 and 10 (port 0,
    // pins 9 and 10, sampler mode 0 of FUN_0151ac30) for physical 0x4f and 0x50 (events 71 and
    // 70, beside CMD2_PUSH at 69): the front dial. The third reads ADC 13 in sixteen bands
    // (100..351 up to 3686..4095, FUN_0151aec0) for physical 0x66 and 0x67 (events 38 and 39),
    // the layout of the X-S20's ADC wheels: the rear dial.
    options.front_dial = Some(ladders::QuadratureDial {
        outputs: ladders::QuadratureOutputs::Gpio {
            pins: [Pin { port: 0, pin: 9 }, Pin { port: 0, pin: 10 }],
        },
        rest_phase: 3,
        edge_period_ms: 50,
        edges_per_step: 4,
        basis: "X-M5 1.30 encoder entries 0x1e25f88 and 0x1e25fb0 (descriptor 0x1e25d30, sampler mode \
0): phase = level(0.9) << 1 | level(0.10) from pin words 9 and 10 at 0x1e25db8, scanned every 1.5 ms. \
The descriptor's callback 0x151b2d8 steps a state machine (handlers at 0x1e25f60) that reports \
through 0x15195d0 on reaching phase 0: on a strict boot, 3, 2, 0, 1, 3 at 50 ms per edge gave \
physical 0x4f and 3, 1, 0, 2, 3 gave 0x50, once each, so a detent is one Gray cycle back to rest."
            .into(),
    });
    options.rear_dial = Some(ladders::CommandDial::Quadrature(ladders::QuadratureDial {
        outputs: ladders::QuadratureOutputs::Wheel {
            channel: 13,
            low: 240,
            high: 4080,
            detent: 240,
        },
        rest_phase: 3,
        edge_period_ms: 40,
        edges_per_step: -1,
        basis: "X-M5 1.30 encoder record 1 (0x1e25fd8, descriptor 0x1e25dc0, mode 1): ADC 13 in \
sixteen bands (table at 0x1e25e20: 100..351, 352..585, .. 3421..3685, 3686..4095), reporting \
physical 0x66 and 0x67 (events 38 and 39); levels 240 + 240k fall in band k."
            .into(),
    }));
    Ok(())
}

const XS20_GPIO: &str = "X-S20 3.30 scanner row with a GPIO source (kind 2, source = port << 16 | pin, \
pressed level 0 as for the X-T5's FUNC_REC row); control-ids.generated.json";

/// The X-S20's push contacts on GPIO pads: the scanner rows whose source is a
/// pin, not an ADC channel.
fn xs20_extension(options: &mut ladders::Options, initial_mode: u16) -> Result<(), String> {
    let stick = options
        .ladders
        .iter_mut()
        .find(|ladder| ladder.wire == ladders::Wire::Adc { channel: 14 })
        .ok_or("the X-S20 catalog ladders lack ADC 14")?;
    // Scanner rows 27, 29, 31 and 32 (physical 37, 35, 36 and 34), bands from
    // the configuration halfwords at their tags, which tile the range with the
    // catalog's four directions.
    for (key, low, high) in [
        (Key::StickUpRight, 0, 1232),
        (Key::StickUpLeft, 1233, 1449),
        (Key::StickDownRight, 1690, 1930),
        (Key::StickDownLeft, 2221, 2605),
    ] {
        stick.rungs.push(ladders::Rung {
            key,
            band_low: low,
            band_high: high,
            sample: midpoint(low, high),
            basis: "X-S20 3.30 8DIR diagonal rows of the scanner table; bands read from the \
configuration blob after a strict boot."
                .into(),
        });
    }
    // Scanner rows 4 to 15 (physical 44 to 55) read ADC 8. Labels follow the
    // rows' UI events: PROGRAM, SHUTTER, APERTURE, MANUAL, C1 to C3, then the
    // C4, FILTER and MOVIE events. AUTO (event 12292) and Vlog (event 12305) were assigned by
    // elimination and then confirmed on the shooting screen of a strict boot (the AUTO icon and
    // the Vlog movie screen); F did not change the screen within 2 guest seconds.
    let mut mode = positions(&[
        ("AUTO", &[], 100, 460, false),
        ("Vlog", &[], 461, 767, false),
        ("F", &["MOVIE"], 768, 1071, false),
        ("FILTER", &[], 1072, 1374, false),
        ("C4", &[], 1375, 1677, false),
        ("C3", &[], 1678, 1981, false),
        ("C2", &[], 1982, 2289, false),
        ("C1", &[], 2290, 2601, false),
        ("M", &[], 2602, 2919, false),
        ("A", &[], 2920, 3244, false),
        ("S", &[], 3245, 3578, false),
        ("P", &[], 3579, 4095, false),
    ]);
    if let Some(position) = mode
        .iter_mut()
        .find(|position| (position.band_low..=position.band_high).contains(&initial_mode))
    {
        position.sample = initial_mode;
    }
    // The front dial is the two ADC channels 1 and 2 as a Gray-code pair: stepping channel 1
    // first reaches the key handler as physical 43 (CMD2_R) and channel 2 first as 42
    // (CMD2_L), observed on a strict boot. The firmware delivers a step only when the pair
    // lands on an even state (both channels equal), so one detent is two Gray edges from the
    // rest phase 3; single edges alternated between a step and nothing. Pairs at edge periods
    // from 10 ms to 200 ms all decode the same way.
    options.front_dial = Some(ladders::QuadratureDial {
        outputs: ladders::QuadratureOutputs::Adc { channels: [1, 2] },
        rest_phase: 3,
        edge_period_ms: 50,
        edges_per_step: -2,
        basis: "X-S20 3.30 front dial: ADC 1 and 2 stepped as a Gray pair reach the key handler as physical 43 and 42 (events 70 and 69) once per two edges, on phases 0 and 3, at periods from 10 ms to 200 ms."
            .into(),
    });
    // The rear dial is ADC channel 3 alone, read as a wheel. The firmware sums the change
    // between samples and delivers one step each time the sum passes about 238 counts
    // (carrying the remainder, steps spaced 237.7 counts apart on average over a 32-count
    // walk), physical 40 (CMD_LEFT) for a rise and 41 (CMD_RIGHT) for a fall; 256-count
    // detents drifted ahead and gave a double step about every 13 presses. The ring is 3840
    // counts around, so a jump from 3840 to the lowest detent is one rise, and levels 0 and
    // 4095 are ignored. The model steps 240 counts per detent over 240 to 3840 (16 detents),
    // wrapping.
    options.rear_dial = Some(ladders::CommandDial::Quadrature(ladders::QuadratureDial {
        outputs: ladders::QuadratureOutputs::Wheel {
            channel: 3,
            low: 240,
            high: 4080,
            detent: 240,
        },
        rest_phase: 3,
        edge_period_ms: 40,
        edges_per_step: -1,
        basis: "X-S20 3.30 rear dial: ADC 3 read as a wheel; steps of 240 counts reach the key handler as physical 40 (rise) and 41 (fall) around a 3840-count ring, and levels 0 and 4095 are ignored (strict boot sweeps of ADC 3)."
            .into(),
    }));
    // The Fn dial is ADC channel 9, read the same way as the rear dial. Dial record 0 of the
    // poller 0x0140ae04 (records at 0x01c456f0) reports physical 38 (rise) and 39 (fall)
    // through descriptor 0x01c45590: ADC 9 in 16 bands, the layout of the rear dial's
    // descriptor 0x01c453b0 on ADC 3. A strict boot delivered physical 38 when ADC 9 moved
    // by whole steps.
    options.fn_dial = Some(ladders::QuadratureDial {
        outputs: ladders::QuadratureOutputs::Wheel {
            channel: 9,
            low: 240,
            high: 4080,
            detent: 240,
        },
        rest_phase: 3,
        edge_period_ms: 40,
        edges_per_step: -1,
        basis: "X-S20 3.30 Fn dial: dial record 0 of the poller 0x0140ae04 reports physical 38 (rise) and 39 (fall) from ADC 9 through a 16-band descriptor laid out like the rear dial's on ADC 3; wheel parameters as the rear dial."
            .into(),
    });
    // Row 0 (physical 12, UI POWER) reads ((byte [0x01c44931] ^ 4) >> 2) & 1, byte 1 of the
    // two-byte value the power-controller query 0x013d7808(0) fills into 0x01c44930: held while
    // register 0x00 bit 10 is clear, the X-H2's decode. A strict boot confirms it: OFF
    // releases the POWER key (physical 12) at the key handler and ON presses it.
    options.switches = vec![ladders::RegisterSwitch {
        name: "power".into(),
        register: 0x00,
        bit: 10,
        set: "OFF".into(),
        clear: "ON".into(),
        basis: "X-S20 3.30 scanner row 0 (physical 12, UI POWER) reader 0x01407698 reads ((byte [0x01c44931] ^ 4) >> 2) & 1; the byte comes from the power-controller query 0x013d7808(0) into 0x01c44930, so register 0x00 bit 10 as on the X-H2."
            .into(),
    }];
    options.dials.push(ladders::PositionDial {
        name: "mode".into(),
        aliases: vec!["mode_dial".into()],
        channel: 8,
        positions: mode,
        basis: "X-S20 3.30 scanner rows 4 to 15 (physical 44 to 55) read ADC 8; bands from the \
configuration blob after a strict boot."
            .into(),
    });
    let gpio = |key, port, pin, row: &str| ladders::GpioKey {
        key,
        pin: Pin { port, pin },
        active_high: false,
        basis: format!("{row}: {XS20_GPIO}"),
    };
    options.gpio_keys = vec![
        gpio(
            Key::MovieRecord,
            0,
            13,
            "row 21, physical 57, event 96 (KEY_FUNC_REC), GPIO 0.13",
        ),
        gpio(
            Key::Iso,
            0,
            14,
            "row 3, physical 56, event 97 (KEY_FUNC_ISO), GPIO 0.14",
        ),
        gpio(
            Key::Fn1,
            5,
            7,
            "row 20 (FUNCTION), physical 20, source 0x50007, GPIO 5.7",
        ),
        gpio(
            Key::Quick,
            5,
            8,
            "row 22 (K_Q), physical 17, source 0x50008, GPIO 5.8",
        ),
        // Which lever position pulls the pad low is not in the code; the row
        // reports POP while it is low, so the model holds it low while raised.
        gpio(
            Key::FlashPopUp,
            0,
            8,
            "row 45, physical 58, event 22 (POP), GPIO 0.8",
        ),
    ];
    Ok(())
}

const XT50_GPIO: &str = "X-T50 1.32 scanner row 74 (physical key 85, FUNCTION2, event 8255): kind 2, source \
983048 = 0xf0008 = port 15 pin 8, upper field 0 (the kind 2 branch at 0x14f7fe4 posts the row while the pin equals \
the upper field), so the Fn2 contact is active low; control-ids.generated.json";

const XT50_REAR_PRESS: &str = "X-T50 1.32 scanner row 91 (physical key 104, CMD_PUSH, event 37) callback \
0x14f7670 returns 1 while the word at 0x217489c is zero and GPIO 0.13 reads 0: it calls the pin reader 0x1474f18 \
with selector 0xd (port 0 pin 13) and compares with zero. Active low; the gate word 0x217489c is the encoder's \
busy state on this body and is zero at the run's power-on.";

const XT50_FRONT_PRESS: &str = "X-T50 1.32 scanner row 70 (physical key 81, CMD2_PUSH, event 69) callback \
0x14f834c calls 0x14fb170(2) and, when that returns zero, reads GPIO 0.14 through the pin reader 0x1474f18 with \
selector 0xe and compares with zero. Active low.";

const XT50_FOCUS: &str = "X-T50 1.32 scanner rows 71, 72 and 73 (physical keys 83, 82 and 84; MF_AF_C, MF_AF_A and \
MF_AF_M) share the callback 0x14f7a04, which reads two 12-bit samples: 0x21744f0 (channel 8) and 0x21744f2 \
(channel 9). It compares each with cfg_u16_read 0x3834 (2048) plus or minus half of 0x38d0 (1024) and 0x3836 \
(2048) plus or minus half of 0x38d2 (1024), so a channel reads high above 2560 and low below 1536. The callback \
remembers the key it last accepted at 0x1d4db44 and biases its comparisons on it: ROW 71 (C) accepts channel 8 \
not above 2560 with channel 9 not above 2560, ROW 72 (S) accepts channel 8 above 2560 with channel 9 below 1536, \
and ROW 73 (M) accepts channel 8 not above 2560 with channel 9 above 2560. With the (channel 8, channel 9) codes \
S = high/low, C = low/low and M = low/high each scan pass reports exactly its own key, and the rails high/high \
report none, so the model's low 0 and high 4095 select those three positions.";

const XT50_DIALS: &str = "X-T50 1.32 scanner rows 29..48 and 49..65 (kind 1, ADC channels 7 and 13, table \
0x1d4cbc0): each row names two configuration offsets, read through cfg_u16_read 0x158435c as inclusive band \
low/high, and the row's debug key in control-ids.generated.json names the exposure compensation or shutter speed \
stop it carries (E-D=0, E-D-0.3 .. E-D-3.0, E-D=C, E-D+3.0 .. E-D+0.3; S-A, S-1/4000 .. S-1/1, S-T, S-B). \
The samples are the band midpoints; the body's idle samples (4095 on both channels) read the neutral 0 stop \
and A. Row 55 (physical key 65, event 12328, band 2423..2663 between 1/125 and 1/250) has no debug key and no \
X-T50 catalog shutter position: it is declared as 180 so the dial's bands cover the channel.";

const XT50_FILM: &str = "X-T50 1.32 scanner rows 17..28 (kind 1, ADC channel 3, table 0x1d4cbc0): \
twelve inclusive bands from the row configuration tags, 0..503 (row 17), 504..835 (row 18), 836..1164 (row 19), \
1165..1492 (row 20), 1493..1821 (row 21), 1822..2153 (row 22), 2154..2489 (row 23), 2490..2830 (row 24), \
2831..3179 (row 25), 3180..3537 (row 26), 3538..3906 (row 27), 3907..4095 (row 28). The scanner translates the \
rows' physical keys 27, 36, 35, 34, 33, 32, 31, 30, 38, 29, 28 and 37 to UI events 20543, 20542, 20541, 20540, \
20551, 20550, 20549, 20548, 20547, 20546, 20545 and 20544 (control-ids.generated.json). \
ui_apply_film_dial_selection 0x140ee20 calls ui_effective_film_dial_key 0x140cb3c (event list at 0x16e11a8) and \
maps the events to MODE_FSIM values through ui_input_set_fsim 0x13d836c (stores 0x28948dc): event 20540=0 \
MODE_FSIM_STD (PROVIA), 20541=3 F2 (Velvia), 20542=1 F1b (ASTIA), 20543=13 CLASSIC_CHROME, 20544=22 REALA, \
20545=19 SUPERIA (CLASSIC Neg.), 20546=21 AMERICAN_NEW_COLOR (NOSTALGIC Neg.), 20547=saved \
UI_SETP_FSIM_DIAL_ACROS, 20548=saved FS1, 20549=saved FS2, 20550=saved FS3, 20551=saved UI_SETP_FILM_SIM \
(C). fuji_film_name 0x12045d4 names the MODE_FSIM enum (MODE_FSIM_STD=0, F1b=1, F2=3, CLASSIC_CHROME=13, \
ACROS_N=14, SUPERIA=19, AMERICAN_NEW_COLOR=21, REALA=22); the firmware name/value table is at 0x350a188. \
Strict emulator probe of 2026-12-20 with a placeholder film dial: active MODE_FSIM at 0x28948dc read 13 at \
band 0, 1 at band 1, 3 at band 2, 0 at band 3, 0 at C (saved UI_SETP_FILM_SIM default), 7 at FS3, 12 at FS2, \
11 at FS1, 14 at ACROS, 21 at band 9, 19 at band 10 and 22 at the idle band 11 (ADC 4001..4095, row 28). \
The body's idle sample 4095 reads REALA ACE.";

const XT50_AUTO_LEVER: &str = "X-T50 1.32 auto mode selector lever: scanner rows 67 and 68 (physical keys 299 and 300,\n\
events 8226 (0x2022 AUTO) and 8227 (0x2023 manual)) are kind 2 with source 983047 = 0xf0007 (port 15 pin 7)\n\
and upper fields 1 and 0, so the scanner posts row 67 while GPIO 15.7 reads high and row 68 while it reads low:\n\
the lever is one pad, not two contacts (control-ids.generated.json). Probe 222 of 2026-12-20: GPIO 15.7 low\n\
gives record mode 0x21 (PROGRAM, the manual P/S/A/M position) and high gives record mode 1 (SR AUTO).\n\
fujimod/catalog/bodies/xt50/body.json declares the pad's reset level low, so the body powers on in manual.";

const XT50_FLASH_LEVER: &str = "X-T50 1.32 flash pop-up lever: scanner row 69 (physical key 78, POP, event 22) is kind 2 with\n\
source 851973 = 0xd0005 (port 13 pin 5) and upper field 1, so the scanner posts the row while GPIO 13.5 reads\n\
high. Probe A17 of 2026-12-20: the pad low reads flash_pop_status 1 (POPDOWN), flash kind 0, single pattern 5\n\
(OFF) and TTL 0; the pad high restores the raised, TTL pose. body.json declares the pad's reset level low, so\n\
the body powers on with the flash lowered.";

const XT50_REAR_COUNT: &str = "X-T50 1.32 rear command dial: 0x14f8b98, called from the scanner pass 0x14f8d2c, reads\n\
power-controller register 0x36 through serial_register_read_cached 0x14c86f8 and takes the low nibble as a\n\
signed step count (bits 2..0 magnitude, bit 3 sign; 0x14f8c2c). For each step it posts physical key 0x66\n\
(102, CMD_LEFT) or 0x67 (103, CMD_RIGHT) pressed through the key-event entry 0x14f83ac, then reloads the busy\n\
word 0x217489c that the rear-press callback 0x14f7670 tests. Configuration byte 0x3809 bit 3 inverts the\n\
direction (0x14f8c3c); it is 0 in the default page, so a positive count posts 0x66. The X-E5 1.12 wires the\n\
same register and layout (0x1525ae0).";

const XT50_FRONT_GRAY: &str = "X-T50 1.32 front command dial: dial_poll 0x14fa818 walks the two scanner records at\n\
0x1d4dc00 and 0x1d4dc28 (stride 0x28), whose physical keys are 0x4f (79) and 0x50 (80); both name the sample\n\
descriptor 0x1d4db48 (mode 0 at +0x38) whose 0x1d4dbb0 pair word reads pins 9 and 10 (port 0 pins 9 and 10)\n\
through gpio_pin_read 0x1474f18 inside key_dial_sample_phases 0x14fb3e4: phase = level(0.9) << 1 |\n\
level(0.10) (0x14fb440..0x14fb44c). The record callback 0x14fba8c runs the phase state machine at 0x1d4dbd8\n\
(0x14fbad0, 0x14fbbbc, 0x14fbbf8, 0x14fbd08, 0x14fbdc4) which reports physical 0x4f or 0x50 through 0x14fbc80;\n\
the generated event translation sends them to event 71 (CMD2_R) and 70 (CMD2_L). The pads read high at rest\n\
(phase 3), the X-E5 1.12 and X-M5 1.30 front-dial layout on the same two pins. Strict probe probeF-dials of\n\
2026-12-21: the cycle 3, 1, 0, 2, 3 posted physical 79 and the cycle 3, 2, 0, 1, 3 posted 80, so a positive\n\
detent (FRONT+, the CMD2_R key 79 that the X-S20 3.30 and X-M5 1.30 name increase) steps the phase backwards:\n\
edges_per_step -4. At 2 ms per edge both detents reached the key handler once each.";

/// The X-T50's ADC 1, 2 and 11 push-button wires, the focus-stick diagonals and
/// the focus-mode selector's two-channel code. The catalog carries one rung per
/// control held alone; the combined presses and the diagonal stick directions
/// are added here. The auto mode selector lever and the flash pop-up lever are
/// the body's two single-pad switches, and the command dials are the counted
/// power-controller register and the Gray pair on GPIO 0.9 and 0.10.
fn xt50_extension(options: &mut ladders::Options) -> Result<(), String> {
    fn ladder(options: &mut ladders::Options, channel: u8) -> Result<&mut ladders::Ladder, String> {
        options
            .ladders
            .iter_mut()
            .find(|ladder| ladder.wire == ladders::Wire::Adc { channel })
            .ok_or_else(|| format!("the X-T50 catalog ladders lack ADC {channel}"))
    }
    let set = |keys: &[Key], low: u16, high: u16, basis: String| ladders::ContactSet {
        keys: keys.to_vec(),
        position: None,
        band_low: low,
        band_high: high,
        sample: midpoint(low, high),
        basis,
    };
    let rung = |key, low, high, basis: &str| ladders::Rung {
        key,
        band_low: low,
        band_high: high,
        sample: midpoint(low, high),
        basis: basis.into(),
    };
    // ADC 1: DRIVE/PLAY/Q callback 0x14f7870 accepts three shared bands (tags
    // 0x3841..0x384f) beside the three exclusive catalog rungs.
    ladder(options, 1)?.sets.extend([
        set(
            &[Key::Delete, Key::Quick],
            1701,
            1879,
            "Callback 0x14f7870: DRIVE reads tags 0x3843 (1701) low and 0x3841 (1879) high, and K_Q accepts the \
same pair (0x14f78fc, 0x14f796c), so 1701..1879 is DRIVE+Q; control-ids.generated.json".into(),
        ),
        set(
            &[Key::Play, Key::Quick],
            1880,
            2101,
            "Callback 0x14f7870: K_PLAY reads tags 0x3847 (1880) low and 0x3845 (2101) high, and K_Q accepts the \
same pair (0x14f78d8, 0x14f7948), so 1880..2101 is PLAY+Q; control-ids.generated.json".into(),
        ),
        set(
            &[Key::Delete, Key::Play],
            2326,
            2617,
            "Callback 0x14f7870: DRIVE reads tags 0x384f (2326) low and 0x384d (2617) high, and K_PLAY accepts \
the same pair (0x14f78d8, 0x14f7948), so 2326..2617 is DRIVE+PLAY; control-ids.generated.json".into(),
        ),
    ]);
    // ADC 2: MENU/OK, DISP/BACK and the AE-L button share tags 0x38ad..0x38bb.
    // The focus-stick press (physical key 0x5d) accepts only the low band
    // 0..788; the high bands belong to physical key 0x5a (AE-L).
    ladder(options, 2)?.sets.extend([
        set(
            &[Key::Menu, Key::AeLock],
            1701,
            1879,
            "Callback 0x14f76a4: EXE_M (physical key 0x5b) reads tags 0x38af (1701) low and 0x38ad (1879) high, and the AE-L key (physical key 0x5a) accepts the same pair (0x14f7834, 0x14f7848), so 1701..1879 is MENU+AE-L; control-ids.generated.json".into(),
        ),
        set(
            &[Key::Menu, Key::Back],
            1880,
            2101,
            "Callback 0x14f76a4: EXE_M reads tags 0x38b3 (1880) low and 0x38b1 (2101) high, and DISP_B accepts the same pair (0x14f7700, 0x14f77c4), so 1880..2101 is MENU+BACK; control-ids.generated.json".into(),
        ),
        set(
            &[Key::Back, Key::AeLock],
            2326,
            2617,
            "Callback 0x14f76a4: DISP_B reads tags 0x38bb (2326) low and 0x38b9 (2617) high, and the AE-L key accepts the same pair (0x14f7810, 0x14f7820), so 2326..2617 is BACK+AE-L; control-ids.generated.json"
                .into(),
        ),
    ]);
    // ADC 14: the four focus-stick diagonals, scanner rows 83..90.
    ladder(options, 14)?.rungs.extend([
        rung(
            Key::StickDownLeft,
            2326,
            2617,
            "X-T50 1.32 scanner row 85 (physical 96, 8DIR_L_D, event 65) names configuration offsets 14455 (0x3877, \
halfword 2326) and 14453 (0x3875, halfword 2617) against scanner source 14.",
        ),
        rung(
            Key::StickDownRight,
            1767,
            2101,
            "X-T50 1.32 scanner row 87 (physical 98, 8DIR_R_D, event 63) names configuration offsets 14447 (0x386f, \
halfword 1767) and 14445 (0x386d, halfword 2101) against scanner source 14.",
        ),
        rung(
            Key::StickUpLeft,
            1253,
            1442,
            "X-T50 1.32 scanner row 89 (physical 100, 8DIR_L_U, event 67) names configuration offsets 14439 (0x3867, \
halfword 1253) and 14437 (0x3865, halfword 1442) against scanner source 14.",
        ),
        rung(
            Key::StickUpRight,
            1109,
            1252,
            "X-T50 1.32 scanner row 90 (physical 101, 8DIR_R_U, event 61) names configuration offsets 14435 (0x3863, \
halfword 1109) and 14433 (0x3861, halfword 1252) against scanner source 14.",
        ),
    ]);
    options.gpio_keys = vec![
        ladders::GpioKey {
            key: Key::Fn2,
            pin: Pin { port: 15, pin: 8 },
            active_high: false,
            basis: XT50_GPIO.into(),
        },
        ladders::GpioKey {
            key: Key::RearPush,
            pin: Pin { port: 0, pin: 13 },
            active_high: false,
            basis: XT50_REAR_PRESS.into(),
        },
        ladders::GpioKey {
            key: Key::FrontPush,
            pin: Pin { port: 0, pin: 14 },
            active_high: false,
            basis: XT50_FRONT_PRESS.into(),
        },
    ];
    options.coded_dials.push(ladders::CodedDial {
        name: "focus".into(),
        aliases: vec!["focus_mode_selector".into(), "af".into()],
        channels: vec![8, 9],
        low: 0,
        high: 4095,
        positions: vec![
            ladders::CodedPosition {
                label: "S".into(),
                aliases: vec!["AF-S".into()],
                levels: vec![true, false],
            },
            ladders::CodedPosition {
                label: "C".into(),
                aliases: vec!["AF-C".into()],
                levels: vec![false, false],
            },
            ladders::CodedPosition {
                label: "M".into(),
                aliases: vec!["MF".into()],
                levels: vec![false, true],
            },
        ],
        basis: XT50_FOCUS.into(),
    });
    // Two more latched position dials: exposure compensation on ADC 7 and shutter
    // speed on ADC 13 (scanner rows 29..48 and 49..65).
    let dial = |name: &str,
                aliases: &[&str],
                channel,
                entries: &[(&str, &[&str], u16, u16, bool)],
                basis: &str| {
        ladders::PositionDial {
            name: name.into(),
            aliases: aliases.iter().map(|alias| (*alias).to_owned()).collect(),
            channel,
            positions: positions(entries),
            basis: basis.into(),
        }
    };
    options.dials.extend([
        dial(
            "ev",
            &["exposure", "exposure_compensation_dial"],
            7,
            &[
                ("0", &["=0", "−0"], 3992, 4095, false),
                ("-0.3", &["−0.3", "-1/3"], 3783, 3991, false),
                ("-0.7", &["−0.7", "-2/3"], 3576, 3782, false),
                ("-1", &["−1"], 3369, 3575, false),
                ("-1.3", &["−1.3", "-1 1/3"], 3163, 3368, false),
                ("-1.7", &["−1.7", "-1 2/3"], 2957, 3162, false),
                ("-2", &["−2"], 2751, 2956, false),
                ("-2.3", &["−2.3", "-2 1/3"], 2547, 2750, false),
                ("-2.7", &["−2.7", "-2 2/3"], 2342, 2546, false),
                ("-3", &["−3"], 2138, 2341, false),
                ("C", &[], 1934, 2137, false),
                ("+3", &[], 1730, 1933, false),
                ("+2.7", &["+2 2/3"], 1526, 1729, false),
                ("+2.3", &["+2 1/3"], 1323, 1525, false),
                ("+2", &[], 1119, 1322, false),
                ("+1.7", &["+1 2/3"], 915, 1118, false),
                ("+1.3", &["+1 1/3"], 712, 914, false),
                ("+1", &[], 507, 711, false),
                ("+0.7", &["+2/3"], 303, 506, false),
                ("+0.3", &["+1/3"], 100, 302, false),
            ],
            XT50_DIALS,
        ),
        dial(
            "ss",
            &["shutter", "shutter_speed_dial"],
            13,
            &[
                ("A", &["AUTO"], 3957, 4095, false),
                ("4000", &["1/4000"], 3683, 3956, false),
                ("2000", &["1/2000"], 3418, 3682, false),
                ("1000", &["1/1000"], 3160, 3417, false),
                ("500", &["1/500"], 2909, 3159, false),
                ("250", &["1/250"], 2664, 2908, false),
                ("180", &["1/180"], 2423, 2663, false),
                ("125", &["1/125"], 2187, 2422, false),
                ("60", &["1/60"], 1953, 2186, false),
                ("30", &["1/30"], 1721, 1952, false),
                ("15", &["1/15"], 1492, 1720, false),
                ("8", &["1/8"], 1262, 1491, false),
                ("4", &["1/4"], 1033, 1261, false),
                ("2", &["1/2"], 803, 1032, false),
                ("1", &["1S", "1 sec"], 571, 802, false),
                ("T", &[], 336, 570, false),
                ("B", &[], 100, 335, false),
            ],
            XT50_DIALS,
        ),
        dial(
            "film",
            &["fsim", "film_simulation", "film_simulation_dial"],
            3,
            &[
                ("reala_ace", &["REALA ACE", "REALA"], 3907, 4095, false),
                (
                    "classic_neg",
                    &["CLASSIC Neg.", "CLASSIC Neg"],
                    3538,
                    3906,
                    false,
                ),
                (
                    "nostalgic_neg",
                    &["NOSTALGIC Neg.", "NOSTALGIC Neg"],
                    3180,
                    3537,
                    false,
                ),
                ("acros", &["ACROS"], 2831, 3179, false),
                ("FS1", &[], 2490, 2830, false),
                ("FS2", &[], 2154, 2489, false),
                ("FS3", &[], 1822, 2153, false),
                ("C (Custom)", &["C", "Custom"], 1493, 1821, false),
                (
                    "provia",
                    &["PROVIA/STANDARD", "PROVIA", "STD"],
                    1165,
                    1492,
                    false,
                ),
                (
                    "velvia",
                    &["Velvia/VIVID", "VELVIA", "VIVID"],
                    836,
                    1164,
                    false,
                ),
                ("astia", &["ASTIA/SOFT", "ASTIA", "SOFT"], 504, 835, false),
                (
                    "classic_chrome",
                    &["CLASSIC CHROME", "Classic Chrome", "CHROME"],
                    0,
                    503,
                    false,
                ),
            ],
            XT50_FILM,
        ),
    ]);
    // The auto mode selector lever (GPIO 15.7) and the flash pop-up lever
    // (GPIO 13.5) are each one pad whose level the scanner reads as two rows.
    options.gpio_switches = vec![
        ladders::GpioSwitch {
            name: "auto".into(),
            pin: Pin { port: 15, pin: 7 },
            high: "AUTO".into(),
            low: "manual".into(),
            initial: "manual".into(),
            basis: XT50_AUTO_LEVER.into(),
        },
        ladders::GpioSwitch {
            name: "flash".into(),
            pin: Pin { port: 13, pin: 5 },
            high: "raised".into(),
            low: "lowered".into(),
            initial: "lowered".into(),
            basis: XT50_FLASH_LEVER.into(),
        },
    ];
    // The rear dial is the power controller's counted register 0x36 and the
    // front dial the Gray pair on GPIO 0.9 and 0.10.
    options.rear_dial = Some(ladders::CommandDial::Counting(ladders::CountingDial {
        register: 0x36,
        front_high_nibble: false,
        basis: XT50_REAR_COUNT.into(),
    }));
    options.front_dial = Some(ladders::QuadratureDial {
        outputs: ladders::QuadratureOutputs::Gpio {
            pins: [Pin { port: 0, pin: 9 }, Pin { port: 0, pin: 10 }],
        },
        rest_phase: 3,
        edge_period_ms: 2,
        edges_per_step: -4,
        basis: XT50_FRONT_GRAY.into(),
    });
    Ok(())
}

const XE5_BANDS: &str = "X-E5 1.12 factory key-band table: configuration store halfwords read through \
0x15b5a64 (factory page of the stock update, XOR 0xff), for the scanner rows of table 0x1e02e70 and the \
ladder callbacks that accept combined presses. The sample is the band midpoint.";

fn xe5_extension(options: &mut ladders::Options) -> Result<(), String> {
    let adc = |channel| move |wire: ladders::Wire| wire == ladders::Wire::Adc { channel };
    fn ladder<'a>(
        options: &'a mut ladders::Options,
        is: &dyn Fn(ladders::Wire) -> bool,
    ) -> Result<&'a mut ladders::Ladder, String> {
        options
            .ladders
            .iter_mut()
            .find(|ladder| is(ladder.wire))
            .ok_or_else(|| "the catalog ladders lack a wire the board table extends".to_owned())
    }
    let rung = |key, low, high| ladders::Rung {
        key,
        band_low: low,
        band_high: high,
        sample: midpoint(low, high),
        basis: XE5_BANDS.into(),
    };
    let set = |keys: &[Key], position: Option<&str>, low, high| ladders::ContactSet {
        keys: keys.to_vec(),
        position: position.map(str::to_owned),
        band_low: low,
        band_high: high,
        sample: midpoint(low, high),
        basis: XE5_BANDS.into(),
    };
    // Focus-stick diagonals (scanner rows 77, 79, 81, 82 of table 0x1e02e70, kind 1, source 14).
    ladder(options, &adc(14))?.rungs.extend([
        rung(Key::StickUpRight, 0, 1260),
        rung(Key::StickUpLeft, 1261, 1450),
        rung(Key::StickDownRight, 1775, 2107),
        rung(Key::StickDownLeft, 2330, 2620),
    ]);
    // Front control lever (ADC 11, callback 0x1523ff4):
    // - phys 0x53 (EVF_OVF, tags 0x389b..0x3899 = 2326..3066): toward grip (Surround View / Aspect Ratio)
    // - phys 0x54 (ND, tags 0x3897..0x3895 = 1880..2325): toward lens (Digital Tele-conv. / FS Recipe)
    ladder(options, &adc(11))?.rungs.extend([
        rung(Key::LeverGrip, 2326, 3066),
        rung(Key::LeverLens, 1880, 2325),
    ]);
    // ADC 1 combined presses (callback 0x1523e60, tags 0x3841..0x384f).
    ladder(options, &adc(1))?.sets.extend([
        set(&[Key::Play, Key::Delete], None, 2326, 2617),
        set(&[Key::Play, Key::Quick], None, 1880, 2101),
        set(&[Key::Delete, Key::Quick], None, 1701, 1879),
    ]);
    // ADC 2 combined presses (callback 0x1523c94, tags 0x38ad..0x38bb); focus_stick push (0..1700) is exclusive.
    ladder(options, &adc(2))?.sets.extend([
        set(&[Key::Back, Key::AeLock], None, 2326, 2617),
        set(&[Key::Back, Key::Menu], None, 1880, 2101),
        set(&[Key::AeLock, Key::Menu], None, 1701, 1879),
    ]);
    let dial =
        |name: &str, aliases: &[&str], channel, entries: &[(&str, &[&str], u16, u16, bool)]| {
            ladders::PositionDial {
                name: name.into(),
                aliases: aliases.iter().map(|alias| (*alias).to_owned()).collect(),
                channel,
                positions: positions(entries),
                basis: XE5_BANDS.into(),
            }
        };
    options.dials = vec![
        // Film simulation dial: scanner rows 17..26 (physical 0x1b..0x26, callback 0x1524820, tags 0x36a0..0x36c6).
        dial(
            "film",
            &["fsim", "film_simulation"],
            3,
            &[
                ("FS2", &[], 1, 613, false),
                ("FS1", &[], 614, 1022, false),
                ("ACROS", &[], 1023, 1430, false),
                ("REALA ACE", &["REALA"], 1431, 1838, false),
                ("CLASSIC CHROME", &["CHROME"], 1839, 2247, false),
                ("ASTIA/SOFT", &["ASTIA", "SOFT"], 2248, 2655, false),
                ("Velvia/VIVID", &["VELVIA", "VIVID"], 2656, 3065, false),
                (
                    "PROVIA/STANDARD",
                    &["PROVIA", "STANDARD", "STD"],
                    3066,
                    3475,
                    false,
                ),
                ("C", &[], 3476, 3886, false),
                ("FS3", &[], 3887, 4095, false),
            ],
        ),
        // Exposure compensation dial: scanner rows 27..46 (physical 0x27..0x3a, callback 0x152448c, tags 0x36f8..0x3746).
        dial(
            "ev",
            &["exposure"],
            7,
            &[
                ("0", &[], 3992, 4095, false),
                ("-0.3", &["-1/3"], 3783, 3991, false),
                ("-0.7", &["-2/3"], 3576, 3782, false),
                ("-1", &["−1"], 3369, 3575, false),
                ("-1.3", &["-1 1/3"], 3163, 3368, false),
                ("-1.7", &["-1 2/3"], 2957, 3162, false),
                ("-2", &["−2"], 2751, 2956, false),
                ("-2.3", &["-2 1/3"], 2547, 2750, false),
                ("-2.7", &["-2 2/3"], 2342, 2546, false),
                ("-3", &["−3"], 2138, 2341, false),
                ("C", &[], 1934, 2137, false),
                ("+3", &[], 1730, 1933, false),
                ("+2.7", &["+2 2/3"], 1526, 1729, false),
                ("+2.3", &["+2 1/3"], 1323, 1525, false),
                ("+2", &[], 1119, 1322, false),
                ("+1.7", &["+1 2/3"], 915, 1118, false),
                ("+1.3", &["+1 1/3"], 712, 914, false),
                ("+1", &[], 507, 711, false),
                ("+0.7", &["+2/3"], 303, 506, false),
                ("+0.3", &["+1/3"], 100, 302, false),
            ],
        ),
        // Focus mode selector: scanner rows 88..90 (physical 0x56..0x58, callback 0x1523bd0, tags 0x38e9..0x38f3).
        dial(
            "focus",
            &["af"],
            9,
            &[
                ("S", &["AF-S"], 2618, 3066, false),
                ("C", &["AF-C"], 3751, 4095, false),
                ("M", &["MF"], 3067, 3750, false),
            ],
        ),
        // Shutter speed dial: scanner rows 47..64 (physical 0x3b..0x4c, callback 0x1524148, tags 0x3748..0x378e).
        dial(
            "ss",
            &["shutter"],
            13,
            &[
                ("P", &[], 3965, 4095, false),
                ("A", &["AUTO"], 3705, 3964, false),
                ("4000", &["1/4000"], 3454, 3704, false),
                ("2000", &["1/2000"], 3210, 3453, false),
                ("1000", &["1/1000"], 2973, 3209, false),
                ("500", &["1/500"], 2741, 2972, false),
                ("250", &["1/250"], 2514, 2740, false),
                ("180", &["1/180", "180X"], 2290, 2513, false),
                ("125", &["1/125"], 2070, 2289, false),
                ("60", &["1/60"], 1852, 2069, false),
                ("30", &["1/30"], 1636, 1851, false),
                ("15", &["1/15"], 1421, 1635, false),
                ("8", &["1/8"], 1206, 1420, false),
                ("4", &["1/4"], 991, 1205, false),
                ("2", &["1/2"], 775, 990, false),
                ("1", &["1S"], 557, 774, false),
                ("T", &[], 337, 556, false),
                ("B", &[], 100, 336, false),
            ],
        ),
    ];
    options.switches = vec![ladders::RegisterSwitch {
        name: "power".into(),
        register: 0x00,
        bit: 10,
        set: "OFF".into(),
        clear: "ON".into(),
        basis:
            "Scanner row 14 (physical 0x18, UI POWER) callback 0x1523510 reads ((byte [0x1e02df9] ^ 4) >> 2) & 1, \
the copy of power-controller register 0x00 that 0x1525a6c refreshes each scan."
                .into(),
    }];
    options.rear_dial = Some(ladders::CommandDial::Counting(ladders::CountingDial {
        front_high_nibble: false,
        register: 0x36,
        basis:
            "0x1525ae0 reads power-controller register 0x36 each scan through 0x14f3a70: bits 2..0 \
count, bit 3 sign, emitting CMD_RIGHT (physical 0x6b) and CMD_LEFT (0x6a)."
                .into(),
    }));
    options.front_dial = Some(ladders::QuadratureDial {
        outputs: ladders::QuadratureOutputs::Gpio {
            pins: [Pin { port: 0, pin: 9 }, Pin { port: 0, pin: 10 }],
        },
        rest_phase: 3,
        edge_period_ms: 2,
        // One detent is the full cycle from rest back to rest. The firmware posts one key per
        // cycle, on reaching phase 0: single edges posted a key only every fourth step and
        // left the dial resting off phase 3.
        edges_per_step: 4,
        basis:
            "Sampler 0x152835c: phase = level(0.9) << 1 | level(0.10), idle 3; transition table \
0x1e04150. On a strict boot the cycle 3, 2, 0, 1, 3 reached the key handler once, as physical \
0x50 on reaching phase 0, and 3, 1, 0, 2, 3 once as 0x51 (0x1528c30 -> 0x1526c90)."
                .into(),
    });
    options.gpio_keys = vec![
        ladders::GpioKey {
            key: Key::RearPush,
            pin: Pin { port: 0, pin: 13 },
            active_high: false,
            basis:
                "Scanner row 73 (physical 0x6c, CMD_PUSH, callback 0x1524dd0) reads GPIO 0.13 low."
                    .into(),
        },
        ladders::GpioKey {
            key: Key::FrontPush,
            pin: Pin { port: 0, pin: 14 },
            active_high: false,
            basis:
                "Scanner row 66 (physical 0x52, CMD2_PUSH, callback 0x1525214) reads GPIO 0.14 low."
                    .into(),
        },
    ];
    Ok(())
}

const XH2_BANDS: &str = "X-H2 5.30 factory key-band table: configuration halfwords read through 0x149b0e0, \
dumped in the emulator from configuration RAM 0x27008000 + offset. The sample is the band midpoint.";

fn xh2_extension(options: &mut ladders::Options) -> Result<(), String> {
    let lever = options
        .ladders
        .iter_mut()
        .find(|ladder| ladder.wire == ladders::Wire::Adc { channel: 14 })
        .ok_or("the X-H2 catalog ladders lack ADC 14")?;
    // Focus-lever diagonals: table 0x1c520a8 rows for physical 0x2d..0x30
    // (8DIR_R_U, 8DIR_R_D, 8DIR_L_U, 8DIR_L_D), decoder 0x140b6f8.
    let rung = |key, low, high| ladders::Rung {
        key,
        band_low: low,
        band_high: high,
        sample: midpoint(low, high),
        basis: XH2_BANDS.into(),
    };
    lever.rungs.extend([
        rung(Key::StickUpRight, 100, 1230),
        rung(Key::StickUpLeft, 1231, 1447),
        rung(Key::StickDownRight, 1689, 1929),
        rung(Key::StickDownLeft, 2220, 2605),
    ]);
    // Every tilt also closes the lever's common contact on GPIO 15.6 (the StickPush pad below).
    // X-H2 5.33 lever poll 0x14028a8 (ADC 14 cached at 0x2078af4 by 0x1401f30 in the same pass,
    // pad read through 0x14026fc = 0x138331c(0xf0006) == 0): a band with the contact closed goes
    // to state 2 (0x1402bf8), a band without it to state 3 (0x1403164), the contact alone to state
    // 5. The lever rows (0x2a/0x2c/0x30/0x2b/0x2e/0x29/0x2f/0x2d, reader 0x1400ba4) report a
    // direction only in state 2 and the push (0x28) only in state 5, so a tilt that leaves the pad
    // open is never reported.
    let tilts: Vec<Key> = lever.rungs.iter().map(|rung| rung.key).collect();
    options
        .coupled_contacts
        .extend(tilts.into_iter().map(|key| (key, Key::StickPush)));
    // Mode dial: scanner rows for physical 49..61 read ADC 3 against
    // configuration halfwords 14072..14122 (UI MMOD_P .. FILTER).
    options.dials = vec![ladders::PositionDial {
        name: "mode".into(),
        aliases: vec![],
        channel: 3,
        positions: positions(&[
            ("P", &[], 100, 462, false),
            ("S", &[], 463, 768, false),
            ("A", &[], 769, 1072, false),
            ("M", &[], 1073, 1374, false),
            ("C1", &[], 1375, 1677, false),
            ("C2", &[], 1678, 1981, false),
            ("C3", &[], 1982, 2289, false),
            ("C4", &[], 2290, 2600, false),
            ("C5", &[], 2601, 2918, false),
            ("C6", &[], 2919, 3243, false),
            ("C7", &[], 3244, 3576, false),
            ("F", &["MOVIE"], 3577, 3921, false),
            ("FILTER", &[], 3922, 4095, false),
        ]),
        basis: XH2_BANDS.into(),
    }];
    // The body's command dials are the encoder scanner's (0x1404d78 in 5.33, table 0x1c50fd0,
    // dials 0 and 1 of the code map 0x14025e0). Power-controller register 0x41 is NOT them: the
    // 5.33 handler 0x14028a8 reports its counts as dials 2 and 3 (physical 0x99/0x9a and
    // 0x9c/0x9d) and reads it only while 0x0e bit 12 is set (gate 0x13cedd8), the bit with which
    // the controller reports the vertical battery grip; with it set the power poll 0x13d1290
    // takes the grip's power path (0x13d1378), and the grip's batteries are absent.
    let dial = |outputs, edges_per_step, basis: &str| ladders::QuadratureDial {
        outputs,
        rest_phase: 3,
        edge_period_ms: 50,
        edges_per_step,
        basis: basis.into(),
    };
    options.rear_dial = Some(ladders::CommandDial::Quadrature(dial(
        ladders::QuadratureOutputs::Gpio {
            pins: [Pin { port: 9, pin: 12 }, Pin { port: 9, pin: 13 }],
        },
        4,
        "X-H2 5.33 encoder scanner 0x1404d78, rows 0x8b/0x8c (table 0x1c50fd0, descriptor \
0x1c50f40): sampler 0x1405890 mode 0 reads phase = GPIO 9.12 << 1 | GPIO 9.13 (pin words 0x9000c, \
0x9000d at 0x1c50fc0; the same words sit at 0x1c52fc0 in 5.30 and 0x1c39b38 in 5.20). Transition \
table 0x1c50f98 reports only on reaching phase 0: from 2 physical 0x8c, from 1 physical 0x8b, so \
phase 3 to 2 to 0 to 1 to 3 is one 0x8c detent.",
    )));
    options.front_dial = Some(dial(
        ladders::QuadratureOutputs::Adc { channels: [1, 2] },
        -1,
        "X-H2 5.33 encoder scanner 0x1404d78, rows 0x8d/0x8e (descriptor 0x1c50e68): sampler \
0x1405890 mode 1 reads phase = (ADC1 > 2048) << 1 | (ADC2 > 2048) (channels and thresholds at \
0x1c50f08, 0x1c50f38). Transition table 0x1c50ed8 reports every edge; phase 3 to 1 is physical \
0x8e.",
    ));
    options.gpio_keys = vec![
        ladders::GpioKey {
            key: Key::StickPush,
            pin: Pin { port: 15, pin: 6 },
            active_high: false,
            basis: "X-H2 focus-lever common contact: the lever poll (5.30 0x140b6f8, 5.33 \
0x14028a8) reads GPIO 15.6 through 0x138331c(0xf0006). Low with ADC 14 centred is the push (state \
5, physical 0x28); low with an ADC 14 band is that tilt (state 2). Every tilt closes it too \
(coupled contacts). Pressed = low."
                .into(),
        },
        ladders::GpioKey {
            key: Key::AfOn,
            pin: Pin { port: 15, pin: 7 },
            active_high: false,
            basis:
                "X-H2 5.30 scanner row 25 (UI event 8233, KEY_FUNC_AF_ON in the key-name switch \
0x1141ee4) reads GPIO 15.7 low."
                    .into(),
        },
    ];
    Ok(())
}

fn xh2s_extension(options: &mut ladders::Options, initial_mode: u16) -> Result<(), String> {
    let stick = options
        .ladders
        .iter_mut()
        .find(|ladder| ladder.wire == ladders::Wire::Adc { channel: 14 })
        .ok_or("the X-H2S catalog ladders lack ADC 14")?;
    for (key, low, high) in [
        (Key::StickUpRight, 100, 1230),
        (Key::StickDownRight, 1689, 1929),
        (Key::StickUpLeft, 1231, 1447),
        (Key::StickDownLeft, 2220, 2605),
    ] {
        stick.rungs.push(ladders::Rung {
            key,
            band_low: low,
            band_high: high,
            sample: midpoint(low, high),
            basis: "Factory thresholds tested by the ADC14 stick decode table at 0x1f6dcb0.".into(),
        });
    }
    options
        .coupled_contacts
        .extend(stick.rungs.iter().map(|rung| (rung.key, Key::StickPush)));

    let mut mode = positions(&[
        ("P", &[], 100, 462, false),
        ("S", &[], 463, 768, false),
        ("A", &[], 769, 1072, false),
        ("M", &[], 1073, 1374, false),
        ("C1", &[], 1375, 1677, false),
        ("C2", &[], 1678, 1981, false),
        ("C3", &[], 1982, 2289, false),
        ("C4", &[], 2290, 2600, false),
        ("C5", &[], 2601, 2918, false),
        ("C6", &[], 2919, 3243, false),
        ("C7", &[], 3244, 3576, false),
        ("F", &["MOVIE"], 3577, 3921, false),
        ("FILTER", &[], 3922, 4095, false),
    ]);
    // Installing the switch panel replays its initial pose. Keep the run's
    // declared level for that pose, including the stock Movie sample 3774.
    if let Some(position) = mode
        .iter_mut()
        .find(|position| (position.band_low..=position.band_high).contains(&initial_mode))
    {
        position.sample = initial_mode;
    }
    options.dials.push(ladders::PositionDial {
        name: "mode".into(),
        aliases: vec!["mode_dial".into()],
        channel: 3,
        positions: mode,
        basis: "ADC3 factory thresholds, configuration offsets 0x36f8..0x372a, in physical scanner order 49..61.".into(),
    });

    let dial = |channels, edges_per_step, basis: &str| ladders::QuadratureDial {
        outputs: ladders::QuadratureOutputs::Adc { channels },
        rest_phase: 3,
        edge_period_ms: 50,
        edges_per_step,
        basis: basis.into(),
    };
    // Match one stock firmware event per scripted step. The front emits
    // on each transition and the rear emits once per full cycle.
    options.front_dial = Some(dial(
        [1, 2],
        -1,
        "Encoder sampler 0x172d364 reads ADC1/2. Phase 3 to 1 emits CMD2_RIGHT (0x45).",
    ));
    options.rear_dial = Some(ladders::CommandDial::Quadrature(dial(
        [8, 9],
        4,
        "Encoder sampler 0x172d364 reads ADC8/9. Phase 3 to 2 to 0 to 1 to 3 emits CMDL_RIGHT (0x27).",
    )));

    options.gpio_keys.extend([
        ladders::GpioKey {
            key: Key::MovieRecord,
            pin: Pin { port: 0, pin: 13 },
            active_high: false,
            basis: "Physical scanner code 63 (FUNC_REC) reads GPIO 0.13 active low.".into(),
        },
        ladders::GpioKey {
            key: Key::Iso,
            pin: Pin { port: 0, pin: 14 },
            active_high: false,
            basis: "The X-H2S ISO contact is GPIO 0.14, active low.".into(),
        },
    ]);
    Ok(())
}

const X100VI_BANDS: &str = "Band of the X100VI 1.31 default configuration page, read in the emulator from \
configuration RAM 0x7508000 after cfg_initialize; research/x100vi-131/ui-path.md, physical controls.";

fn x100vi_extension(
    options: &mut ladders::Options,
    inputs: &ApplicationRunInputs,
) -> Result<(), String> {
    let menu = options
        .ladders
        .iter_mut()
        .find(|ladder| ladder.wire == ladders::Wire::Adc { channel: 11 })
        .ok_or("the X100VI catalog ladders lack ADC 11")?;
    // MENU/OK callback 0x14dcce0 and DISP/BACK callback 0x14dcbb8 both accept
    // [cfg3925, cfg3923] = 1887..2111, the two keys held together.
    menu.sets.push(ladders::ContactSet {
        keys: vec![Key::Menu, Key::Back],
        position: None,
        band_low: 1887,
        band_high: 2111,
        sample: midpoint(1887, 2111),
        basis: X100VI_BANDS.into(),
    });
    let dial = |pins: [Pin; 2], basis: &str| ladders::QuadratureDial {
        outputs: ladders::QuadratureOutputs::Gpio { pins },
        rest_phase: 0,
        edge_period_ms: 2,
        edges_per_step: 1,
        basis: basis.into(),
    };
    options.rear_dial = Some(ladders::CommandDial::Quadrature(dial(
        [Pin { port: 5, pin: 7 }, Pin { port: 5, pin: 9 }],
        "Scanner codes 0x7f/0x80 (UI 0x26/0x27) read GPIO 5.7 and 5.9; cfg3805 bit 3 sets the \
direction. Both pads idle low.",
    )));
    options.front_dial = Some(dial(
        [Pin { port: 5, pin: 8 }, Pin { port: 13, pin: 5 }],
        "Scanner codes 0x82/0x83 (UI 0x46/0x47) read GPIO 5.8 and 13.5; cfg3805 bit 2 sets the \
direction. Both pads idle low.",
    ));
    // Command-dial presses: scanner ids 0x81 (callback 0x14dc8ac) and 0x7a (callback
    // 0x14dc8e4) read GPIO 0.13 and 0.14 through 0x146c808 and report pressed on a low level.
    options.gpio_keys = vec![
        ladders::GpioKey {
            key: Key::RearPush,
            pin: Pin { port: 0, pin: 13 },
            active_high: false,
            basis: "X100VI 1.31 scanner id 0x81 (callback 0x14dc8ac) reads GPIO 0.13 low; \
pressing it in playback zooms into the picture (FOCUS CHECK / CMD_PUSH)."
                .into(),
        },
        ladders::GpioKey {
            key: Key::FrontPush,
            pin: Pin { port: 0, pin: 14 },
            active_high: false,
            basis: "X100VI 1.31 scanner id 0x7a (callback 0x14dc8e4) reads GPIO 0.14 low; \
pressing it switches the front command dial function and holding opens COMMAND DIAL SETTING \
(CMD2_PUSH)."
                .into(),
        },
    ];
    // Aperture ring (ADC 3) and exposure compensation dial (ADC 7): scanner rows 71..90 and
    // 12..31, thresholds from the configuration halfwords the rows name (1.31 default page).
    let mut dial = |name: &str, aliases: &[&str], channel: u8, entries: &[(&str, u16, u16)]| {
        let idle = adc_sample(inputs, channel)?;
        let mut positions = positions(
            &entries
                .iter()
                .map(|&(label, low, high)| (label, &[][..], low, high, false))
                .collect::<Vec<_>>(),
        );
        // Installing the panel replays the initial pose: keep the run's declared level.
        if let Some(position) = positions
            .iter_mut()
            .find(|position| (position.band_low..=position.band_high).contains(&idle))
        {
            position.sample = idle;
        }
        options.dials.push(ladders::PositionDial {
            name: name.into(),
            aliases: aliases.iter().map(|alias| (*alias).to_owned()).collect(),
            channel,
            positions,
            basis: "Scanner rows 71..90 (aperture ring, ADC 3) and 12..31 (exposure compensation, ADC 7): \
thresholds are the u16 pairs the rows name in the official 1.31 default configuration page (read in the emulator \
from configuration RAM 0x7508000 after cfg_initialize; all 40 band rows match), read by the \
scanner against the ADC channel. Only the labelled debug keys (I-M_*, E-D*) come from the catalog; \
unlabelled steps use the standard third-stop series and are not measured."
                .into(),
        });
        Ok::<(), String>(())
    };
    dial(
        "aperture",
        &["aperture_ring", "ring"],
        3,
        &[
            ("A", 0, 300),
            ("16", 301, 505),
            ("14", 506, 709),
            ("13", 710, 914),
            ("11", 915, 1118),
            ("10", 1119, 1322),
            ("9", 1323, 1526),
            ("8", 1527, 1730),
            ("7.1", 1731, 1934),
            ("6.3", 1935, 2139),
            ("5.6", 2140, 2343),
            ("5", 2344, 2548),
            ("4.5", 2549, 2754),
            ("4", 2755, 2959),
            ("3.6", 2960, 3166),
            ("3.2", 3167, 3373),
            ("2.8", 3374, 3580),
            ("2.5", 3581, 3788),
            ("2.2", 3789, 3997),
            ("2", 3998, 4095),
        ],
    )?;
    dial(
        "ev",
        &["exposure"],
        7,
        &[
            ("C", 100, 300),
            ("+3", 301, 505),
            ("+2.7", 506, 709),
            ("+2.3", 710, 914),
            ("+2", 915, 1118),
            ("+1.7", 1119, 1322),
            ("+1.3", 1323, 1526),
            ("+1", 1527, 1730),
            ("+0.7", 1731, 1934),
            ("+0.3", 1935, 2139),
            ("0", 2140, 2343),
            ("-0.3", 2344, 2548),
            ("-0.7", 2549, 2754),
            ("-1", 2755, 2959),
            ("-1.3", 2960, 3166),
            ("-1.7", 3167, 3373),
            ("-2", 3374, 3580),
            ("-2.3", 3581, 3788),
            ("-2.7", 3789, 3997),
            ("-3", 3998, 4095),
        ],
    )?;
    // Focus-mode selector (S/C/M lever) and Q share ADC 2: the 1.31 scanner rows 100..102
    // (MF_AF_C, MF_AF_A, MF_AF_M) and 104 (Q) are callbacks 0x14dcee8, 0x14dce78, 0x14dce08 and
    // 0x14dcd74, which all compare the u16 in ADC slot 0x20dec68 + 2*2 with halfword pairs of
    // the 1.31 default configuration page. Q is accepted from 0 to 2489, so each
    // lever position owns two bands, with and without Q held.
    let quick = options
        .ladders
        .iter_mut()
        .find(|ladder| ladder.wire == ladders::Wire::Adc { channel: 2 })
        .ok_or("the X100VI catalog ladders lack ADC 2")?;
    quick.sets.extend([
        // [cfg38b5, cfg38b3] (row 101, MF_AF_A) and [cfg38b1, cfg38af] (row 102, MF_AF_M).
        ladders::ContactSet {
            keys: vec![Key::Quick],
            position: Some("S".into()),
            band_low: 1887,
            band_high: 2111,
            sample: midpoint(1887, 2111),
            basis: X100VI_FOCUS_BANDS.into(),
        },
        ladders::ContactSet {
            keys: vec![Key::Quick],
            position: Some("M".into()),
            band_low: 0,
            band_high: 1886,
            sample: midpoint(0, 1886),
            basis: X100VI_FOCUS_BANDS.into(),
        },
    ]);
    // Without Q: [cfg38c9, cfg38c7] is C, [cfg38c5, cfg38c3] is S (MF_AF_A) and
    // [cfg38c1, cfg38bf] is M. C is the lever position whose Q band is the catalog rung.
    let idle = adc_sample(inputs, 2)?;
    let mut positions = positions(&[
        ("M", &["MF"], 2490, 3110, true),
        ("S", &["AF-S"], 3111, 3834, true),
        ("C", &["AF-C"], 3835, 4095, false),
    ]);
    if let Some(position) = positions
        .iter_mut()
        .find(|position| (position.band_low..=position.band_high).contains(&idle))
    {
        position.sample = idle;
    }
    options.dials.push(ladders::PositionDial {
        name: "focus".into(),
        aliases: vec!["af".into(), "focus_mode".into()],
        channel: 2,
        positions,
        basis: X100VI_FOCUS_BANDS.into(),
    });
    // Fn1 shares ADC 4 with AEL/AFL and DRIVE, and Fn2 shares ADC 9 with the viewfinder selector.
    // Both callbacks of a pair accept its band. AEL/AFL with DRIVE is not wired.
    for (channel, keys, band_low, band_high, source) in [
        (
            4,
            [Key::Fn1, Key::AeLock],
            2343,
            2638,
            "Band [cfg38e1, cfg38df] of scanner rows 99 and 108",
        ),
        (
            4,
            [Key::Fn1, Key::Delete],
            1887,
            2111,
            "Band [cfg38d9, cfg38d7] of scanner rows 99 and 109",
        ),
        (
            9,
            [Key::Fn2, Key::ViewMode],
            2343,
            2638,
            "Band [cfg3909, cfg3907] of scanner rows 111 and 113",
        ),
    ] {
        let ladder = options
            .ladders
            .iter_mut()
            .find(|ladder| ladder.wire == ladders::Wire::Adc { channel })
            .ok_or_else(|| format!("the X100VI catalog ladders lack ADC {channel}"))?;
        ladder.sets.push(ladders::ContactSet {
            keys: keys.to_vec(),
            position: None,
            band_low,
            band_high,
            sample: midpoint(band_low, band_high),
            basis: format!(
                "{source} in the X100VI 1.31 default configuration page, read in the emulator from \
configuration RAM 0x7508000 after cfg_initialize."
            ),
        });
    }
    Ok(())
}

const X100VI_FOCUS_BANDS: &str = "X100VI 1.31 scanner rows 100..102 (focus-mode selector) and 104 (Q), \
callbacks 0x14dcee8, 0x14dce78, 0x14dce08 and 0x14dcd74 read ADC slot 0x20dec68 + 2*2 against \
cfg_u16_read halfword pairs 0x38af..0x38c9 of the official 1.31 default configuration page (read in the \
emulator from configuration RAM 0x7508000 after cfg_initialize): \
M 2490..3110 and 0..1886, S 3111..3834 and 1887..2111, C 3835..4095 and 2112..2489, the second band of \
each with Q held. The sample is the band midpoint, or the run's ADC sample for the stock position.";

fn xt5_extension(options: &mut ladders::Options) -> Result<(), String> {
    let adc = |channel| move |wire: ladders::Wire| wire == ladders::Wire::Adc { channel };
    let register = |number| move |wire: ladders::Wire| matches!(wire, ladders::Wire::PowerControllerRegister { register, .. } if register == number);
    fn ladder<'a>(
        options: &'a mut ladders::Options,
        is: &dyn Fn(ladders::Wire) -> bool,
    ) -> Result<&'a mut ladders::Ladder, String> {
        options
            .ladders
            .iter_mut()
            .find(|ladder| is(ladder.wire))
            .ok_or_else(|| "the catalog ladders lack a wire the board table extends".to_owned())
    }
    let rung = |key, low, high| ladders::Rung {
        key,
        band_low: low,
        band_high: high,
        sample: midpoint(low, high),
        basis: XT5_BANDS.into(),
    };
    let set = |keys: &[Key], position: Option<&str>, low, high| ladders::ContactSet {
        keys: keys.to_vec(),
        position: position.map(str::to_owned),
        band_low: low,
        band_high: high,
        sample: midpoint(low, high),
        basis: XT5_BANDS.into(),
    };
    // Focus-lever diagonals (scanner rows 88..95, reader 0x14073cc).
    ladder(options, &adc(14))?.rungs.extend([
        rung(Key::StickDownLeft, 2326, 2617),
        rung(Key::StickDownRight, 1767, 2101),
        rung(Key::StickUpLeft, 1253, 1442),
        rung(Key::StickUpRight, 1109, 1252),
    ]);
    // ADC 1: DELETE (0..788) is exclusive, so no set names it.
    ladder(options, &adc(1))?.sets.extend([
        set(&[Key::Fn2, Key::AfOn], None, 2326, 2617),
        set(&[Key::Fn2, Key::ViewMode], None, 1880, 2101),
        set(&[Key::AfOn, Key::ViewMode], None, 1701, 1879),
    ]);
    // ADC 2: Fn1 and Q share the wire with the STILL/MOVIE lever (row 7).
    ladder(options, &adc(2))?.sets.extend([
        set(&[Key::Fn1], Some("MOVIE"), 2326, 2617),
        set(&[Key::Quick], Some("MOVIE"), 1880, 2101),
        set(&[Key::Fn1, Key::Quick], None, 1701, 1879),
        set(&[Key::Fn1, Key::Quick], Some("MOVIE"), 100, 1700),
    ]);
    // ADC 11: PLAY shares the wire with the focus-mode selector; its catalog
    // rung is PLAY with the selector at C.
    ladder(options, &adc(11))?.sets.extend([
        set(&[Key::Play], Some("S"), 1880, 2101),
        set(&[Key::Play], Some("M"), 1701, 1879),
    ]);
    ladder(options, &register(0x34))?.sets.extend([
        set(&[Key::Back, Key::AeLock], None, 583, 655),
        set(&[Key::Back, Key::Menu], None, 472, 526),
        set(&[Key::AeLock, Key::Menu], None, 427, 471),
    ]);
    ladder(options, &register(0x35))?.sets.extend([
        set(&[Key::Down, Key::Left], None, 583, 655),
        set(&[Key::Down, Key::Right], None, 472, 526),
        set(&[Key::Left, Key::Up], None, 316, 348),
        set(&[Key::Right, Key::Up], None, 283, 315),
    ]);
    let dial =
        |name: &str, aliases: &[&str], channel, entries: &[(&str, &[&str], u16, u16, bool)]| {
            ladders::PositionDial {
                name: name.into(),
                aliases: aliases.iter().map(|alias| (*alias).to_owned()).collect(),
                channel,
                positions: positions(entries),
                basis: XT5_BANDS.into(),
            }
        };
    options.dials = vec![
        dial(
            "drive",
            &[],
            3,
            &[
                ("PANO", &["PANORAMA"], 100, 842, false),
                ("ADV", &[], 843, 1424, false),
                ("BKT", &[], 1425, 2006, false),
                ("CH", &[], 2007, 2594, false),
                ("CL", &[], 2595, 3194, false),
                ("S", &[], 3195, 3812, false),
                ("HDR", &[], 3813, 4095, false),
            ],
        ),
        dial(
            "ev",
            &["exposure"],
            7,
            &[
                ("-3", &[], 3992, 4095, false),
                ("-2.7", &["-2 2/3"], 3783, 3991, false),
                ("-2.3", &["-2 1/3"], 3576, 3782, false),
                ("-2", &[], 3369, 3575, false),
                ("-1.7", &["-1 2/3"], 3163, 3368, false),
                ("-1.3", &["-1 1/3"], 2957, 3162, false),
                ("-1", &[], 2751, 2956, false),
                ("-0.7", &["-2/3"], 2547, 2750, false),
                ("-0.3", &["-1/3"], 2342, 2546, false),
                ("0", &[], 2138, 2341, false),
                ("+0.3", &["+1/3"], 1934, 2137, false),
                ("+0.7", &["+2/3"], 1730, 1933, false),
                ("+1", &[], 1526, 1729, false),
                ("+1.3", &["+1 1/3"], 1323, 1525, false),
                ("+1.7", &["+1 2/3"], 1119, 1322, false),
                ("+2", &[], 915, 1118, false),
                ("+2.3", &["+2 1/3"], 712, 914, false),
                ("+2.7", &["+2 2/3"], 507, 711, false),
                ("+3", &[], 303, 506, false),
                ("C", &[], 100, 302, false),
            ],
        ),
        dial(
            "mode",
            &["lever"],
            2,
            &[
                ("MOVIE", &[], 3067, 3750, true),
                ("STILL", &[], 3751, 4095, false),
            ],
        ),
        dial(
            "focus",
            &["af"],
            11,
            &[
                ("M", &["MF"], 2618, 3066, true),
                ("S", &["AF-S"], 3067, 3750, true),
                ("C", &["AF-C"], 3751, 4095, false),
            ],
        ),
        // Labels 125..160 and C are marked as guesses in the decode.
        dial(
            "iso",
            &[],
            12,
            &[
                ("A", &["AUTO"], 4005, 4095, false),
                ("C", &["CMD", "COMMAND"], 3823, 4004, false),
                ("12800", &[], 3642, 3822, false),
                ("10000", &[], 3462, 3641, false),
                ("8000", &[], 3282, 3461, false),
                ("6400", &[], 3102, 3281, false),
                ("5000", &[], 2924, 3101, false),
                ("4000", &[], 2745, 2923, false),
                ("3200", &[], 2567, 2744, false),
                ("2500", &[], 2389, 2566, false),
                ("2000", &[], 2212, 2388, false),
                ("1600", &[], 2034, 2211, false),
                ("1250", &[], 1857, 2033, false),
                ("1000", &[], 1680, 1856, false),
                ("800", &[], 1503, 1679, false),
                ("640", &[], 1326, 1502, false),
                ("500", &[], 1149, 1325, false),
                ("400", &[], 972, 1148, false),
                ("320", &[], 795, 971, false),
                ("250", &[], 618, 794, false),
                ("200", &[], 441, 617, false),
                ("160", &[], 263, 440, false),
                ("125", &[], 100, 262, false),
            ],
        ),
        // Shutter speeds: a number N below 1 s is 1/N; "1" is one second.
        dial(
            "ss",
            &["shutter"],
            13,
            &[
                ("A", &["AUTO"], 3957, 4095, false),
                ("8000", &["1/8000"], 3683, 3956, false),
                ("4000", &["1/4000"], 3418, 3682, false),
                ("2000", &["1/2000"], 3160, 3417, false),
                ("1000", &["1/1000"], 2909, 3159, false),
                ("500", &["1/500"], 2664, 2908, false),
                ("250", &["1/250"], 2423, 2663, false),
                ("125", &["1/125"], 2187, 2422, false),
                ("60", &["1/60"], 1953, 2186, false),
                ("30", &["1/30"], 1721, 1952, false),
                ("15", &["1/15"], 1492, 1720, false),
                ("8", &["1/8"], 1262, 1491, false),
                ("4", &["1/4"], 1033, 1261, false),
                ("2", &["1/2"], 803, 1032, false),
                ("1", &["1S"], 571, 802, false),
                ("T", &[], 336, 570, false),
                ("B", &[], 100, 335, false),
            ],
        ),
    ];
    // Row 0 reads POWER held while register 0x00 bit 10 is clear; that set
    // means OFF is a guess of the decode.
    options.switches = vec![ladders::RegisterSwitch {
        name: "power".into(),
        register: 0x00,
        bit: 10,
        set: "OFF".into(),
        clear: "ON".into(),
        basis:
            "Scanner row 0 (physical 0x0c, UI POWER) reads ((byte [0x1c09c99] ^ 4) >> 2) & 1, the \
copy of power-controller register 0x00 that 0x1407d2c refreshes each scan."
                .into(),
    }];
    options.rear_dial = Some(ladders::CommandDial::Counting(ladders::CountingDial {
        front_high_nibble: false,
        register: 0x36,
        basis:
            "0x1407d2c reads power-controller register 0x36 each scan through 0x13d5834: bits 2..0 \
count, bit 3 sign. The firmware never writes it, so the controller clears the count on read."
                .into(),
    }));
    options.front_dial = Some(ladders::QuadratureDial {
        outputs: ladders::QuadratureOutputs::Gpio {
            pins: [Pin { port: 0, pin: 9 }, Pin { port: 0, pin: 10 }],
        },
        rest_phase: 3,
        edge_period_ms: 2,
        edges_per_step: 1,
        basis:
            "Sampler 0x140a5bc: phase = level(0.9) << 1 | level(0.10), idle 3; transition table \
0x1c0af58 steps 3, 2, 0, 1, 3 for CMD2_R (physical 0x8e) and 3, 1, 0, 2, 3 for CMD2_L (0x8f)."
                .into(),
    });
    options.gpio_keys = vec![
        ladders::GpioKey {
            key: Key::RearPush,
            pin: Pin { port: 0, pin: 13 },
            active_high: false,
            basis: "Scanner row 97 (physical 0x1e, UI 0x25) reads GPIO 0.13 low.".into(),
        },
        ladders::GpioKey {
            key: Key::FrontPush,
            pin: Pin { port: 0, pin: 14 },
            active_high: false,
            basis: "Scanner row 98 (physical 0x1f, UI 0x44) reads GPIO 0.14 low.".into(),
        },
    ];
    Ok(())
}

/// Catalog identities of the board table's controls that are not a catalog
/// rung: pad diagonals, dial pushes, latched dials and switches, by body.
fn extension_ids(
    body: &str,
) -> (
    &'static [(Key, &'static str, &'static str)],
    &'static [(&'static str, &'static str)],
) {
    match body {
        "xm5" => (
            &[
                (Key::Quick, "quick_menu_button", "Q (quick menu) button"),
                (
                    Key::FrontPush,
                    "front_command_dial.press",
                    "Front command dial press",
                ),
            ],
            &[("mode", "mode_dial"), ("film", "film_simulation_dial")],
        ),
        "xs20" => (
            &[
                (
                    Key::StickUpLeft,
                    "focus_stick.up_left",
                    "Focus stick up-left",
                ),
                (
                    Key::StickUpRight,
                    "focus_stick.up_right",
                    "Focus stick up-right",
                ),
                (
                    Key::StickDownLeft,
                    "focus_stick.down_left",
                    "Focus stick down-left",
                ),
                (
                    Key::StickDownRight,
                    "focus_stick.down_right",
                    "Focus stick down-right",
                ),
                (
                    Key::MovieRecord,
                    "movie_recording_button",
                    "Movie recording button",
                ),
                (Key::Iso, "iso_button", "ISO button"),
                (Key::Fn1, "fn_button", "Fn button"),
                (Key::Quick, "q_button", "Q button"),
                (Key::FlashPopUp, "flash_pop_up_lever", "Flash pop-up lever"),
            ],
            &[("mode", "mode_dial"), ("power", "on_off_switch")],
        ),
        "xt5" => (
            &[
                (
                    Key::StickUpLeft,
                    "focus_stick.up_left",
                    "Focus stick up-left",
                ),
                (
                    Key::StickUpRight,
                    "focus_stick.up_right",
                    "Focus stick up-right",
                ),
                (
                    Key::StickDownLeft,
                    "focus_stick.down_left",
                    "Focus stick down-left",
                ),
                (
                    Key::StickDownRight,
                    "focus_stick.down_right",
                    "Focus stick down-right",
                ),
                (
                    Key::RearPush,
                    "rear_command_dial.press",
                    "Rear command dial press",
                ),
                (
                    Key::FrontPush,
                    "front_command_dial.press",
                    "Front command dial press",
                ),
                (
                    Key::LeverGrip,
                    "control_lever.toward_grip",
                    "Control lever toward grip",
                ),
                (
                    Key::LeverLens,
                    "control_lever.toward_lens",
                    "Control lever toward lens",
                ),
            ],
            &[
                ("drive", "drive_dial"),
                ("ev", "exposure_compensation_dial"),
                ("mode", "still_movie_mode_dial"),
                ("focus", "focus_mode_selector"),
                ("iso", "sensitivity_dial"),
                ("ss", "shutter_speed_dial"),
                ("power", "power_switch"),
            ],
        ),
        "x100vi" => (
            &[
                (
                    Key::RearPush,
                    "rear_command_dial.press",
                    "Rear command dial press",
                ),
                (
                    Key::FrontPush,
                    "front_command_dial.press",
                    "Front command dial press",
                ),
            ],
            &[
                ("aperture", "aperture_ring"),
                ("ev", "exposure_compensation_dial"),
                ("focus", "focus_mode_selector"),
            ],
        ),
        "xh2" => (
            &[
                (
                    Key::StickUpLeft,
                    "focus_stick.up_left",
                    "Focus stick up-left",
                ),
                (
                    Key::StickUpRight,
                    "focus_stick.up_right",
                    "Focus stick up-right",
                ),
                (
                    Key::StickDownLeft,
                    "focus_stick.down_left",
                    "Focus stick down-left",
                ),
                (
                    Key::StickDownRight,
                    "focus_stick.down_right",
                    "Focus stick down-right",
                ),
                (Key::StickPush, "focus_stick", "Focus stick press"),
                (Key::AfOn, "afon_button", "AF-ON button"),
            ],
            &[("mode", "mode_dial")],
        ),
        "xh2s" => (
            &[
                (
                    Key::MovieRecord,
                    "movie_recording_button",
                    "Movie recording button",
                ),
                (Key::Iso, "iso_button", "ISO button"),
                (
                    Key::StickUpLeft,
                    "focus_stick.up_left",
                    "Focus stick up-left",
                ),
                (
                    Key::StickUpRight,
                    "focus_stick.up_right",
                    "Focus stick up-right",
                ),
                (
                    Key::StickDownLeft,
                    "focus_stick.down_left",
                    "Focus stick down-left",
                ),
                (
                    Key::StickDownRight,
                    "focus_stick.down_right",
                    "Focus stick down-right",
                ),
            ],
            &[("mode", "mode_dial")],
        ),
        "xe5" => (
            &[
                (
                    Key::StickUpLeft,
                    "focus_stick.up_left",
                    "Focus stick up-left",
                ),
                (
                    Key::StickUpRight,
                    "focus_stick.up_right",
                    "Focus stick up-right",
                ),
                (
                    Key::StickDownLeft,
                    "focus_stick.down_left",
                    "Focus stick down-left",
                ),
                (
                    Key::StickDownRight,
                    "focus_stick.down_right",
                    "Focus stick down-right",
                ),
                (
                    Key::RearPush,
                    "rear_command_dial.press",
                    "Rear command dial press",
                ),
                (
                    Key::FrontPush,
                    "front_command_dial.press",
                    "Front command dial press",
                ),
                (
                    Key::LeverGrip,
                    "control_lever.toward_grip",
                    "Control lever toward grip",
                ),
                (
                    Key::LeverLens,
                    "control_lever.toward_lens",
                    "Control lever toward lens",
                ),
            ],
            &[
                ("film", "film_simulation_dial"),
                ("ev", "exposure_compensation_dial"),
                ("focus", "focus_mode_selector"),
                ("ss", "shutter_speed_dial"),
                ("power", "power_switch"),
            ],
        ),
        "xt50" => (
            &[
                (
                    Key::StickUpLeft,
                    "focus_stick.up_left",
                    "Focus stick up-left",
                ),
                (
                    Key::StickUpRight,
                    "focus_stick.up_right",
                    "Focus stick up-right",
                ),
                (
                    Key::StickDownLeft,
                    "focus_stick.down_left",
                    "Focus stick down-left",
                ),
                (
                    Key::StickDownRight,
                    "focus_stick.down_right",
                    "Focus stick down-right",
                ),
                (Key::Fn2, "fn2_button", "Fn2 button"),
                (Key::AfOn, "af_on_button", "AFON button"),
                (
                    Key::RearPush,
                    "rear_command_dial.press",
                    "Rear command dial press",
                ),
                (
                    Key::FrontPush,
                    "front_command_dial.press",
                    "Front command dial press",
                ),
            ],
            &[
                ("auto", "auto_mode_selector_lever"),
                ("ev", "exposure_compensation_dial"),
                ("film", "film_simulation_dial"),
                ("flash", "flash_pop_up_lever"),
                ("focus", "focus_mode_selector"),
                ("ss", "shutter_speed_dial"),
            ],
        ),
        "gfx100ii" => (
            &[
                (Key::AfOn, "afon_button", "AF-ON button"),
                (
                    Key::RearPush,
                    "rear_command_dial.press",
                    "Rear command dial press",
                ),
                (
                    Key::FrontPush,
                    "front_command_dial.press",
                    "Front command dial press",
                ),
            ],
            &[
                ("exposure", "mode_dial"),
                ("focus", "focus_mode_selector"),
                ("mode", "still_movie_mode_switch"),
            ],
        ),
        _ => (&[], &[]),
    }
}

/// Catalog identities and labels of the resolved body's ladder controls.
pub fn panel_names(resolved: &ResolvedConfiguration) -> Result<crate::panel::Names, String> {
    let body = &resolved.reference.body.id;
    let document = resolved
        .reference
        .physical_controls
        .as_ref()
        .ok_or_else(|| format!("body {body} has no physical controls"))?;
    let controls = PhysicalControls::decode_document(document, body)?;
    let label = |id: &str| -> Result<String, String> {
        let (control, direction) = id.split_once('.').map_or((id, None), |(c, d)| (c, Some(d)));
        let name = &controls
            .controls
            .get(control)
            .ok_or_else(|| format!("{body} catalog has no control {control}"))?
            .name;
        Ok(match direction {
            Some(direction) => format!("{name} {direction}"),
            None => name.clone(),
        })
    };
    let mut keys = std::collections::BTreeMap::new();
    for rung in controls.ladders.iter().flat_map(|ladder| &ladder.rungs) {
        if let Some(key) = key_for_control(&rung.control_id) {
            keys.insert(key, (rung.control_id.clone(), label(&rung.control_id)?));
        }
    }
    let (extra_keys, positions) = extension_ids(body);
    for &(key, id, name) in extra_keys {
        keys.insert(key, (id.to_owned(), name.to_owned()));
    }
    let positions = positions
        .iter()
        .map(|&(model, id)| Ok((model.to_owned(), (id.to_owned(), label(id)?))))
        .collect::<Result<_, String>>()?;
    let shutter = match controls.controls.get("shutter_button") {
        Some(control)
            if matches!(
                body.as_str(),
                "xt50" | "xt5" | "x100vi" | "xh2" | "xh2s" | "xs20" | "xe5" | "xm5" | "gfx100ii"
            ) =>
        {
            Some((
                ("shutter_button".to_owned(), control.name.clone()),
                // S1 (half press) on GPIO 0.0 and S2 on 0.1, both active low.
                [Pin { port: 0, pin: 0 }, Pin { port: 0, pin: 1 }],
            ))
        }
        _ => None,
    };
    let dial = |id: &str| -> Result<Option<(String, String)>, String> {
        Ok(match controls.controls.contains_key(id) {
            true => Some((id.to_owned(), label(id)?)),
            false => None,
        })
    };
    let eye_sensor = match dial("eye_sensor")? {
        Some(names) => proximity_target(resolved)?.map(|target| (names, target)),
        None => None,
    };
    let touch_screen = match controls.controls.iter().find(|(_, control)| {
        matches!(
            control.behavior,
            Some(fujimod_catalog_controls::ControlBehavior::Touch)
        )
    }) {
        Some((id, control)) => {
            touch_panel_target(resolved)?.map(|target| ((id.clone(), control.name.clone()), target))
        }
        None => None,
    };
    let lens_aperture_ring = lens_ring(&controls, &positions);
    Ok(crate::panel::Names {
        keys,
        positions,
        shutter,
        eye_sensor,
        touch_screen,
        lens_aperture_ring,
        rear_dial: dial("rear_command_dial")?,
        front_dial: dial("front_command_dial")?,
        fn_dial: dial("fn_dial")?,
    })
}

/// The ring whose catalog positions set a mounted lens's aperture ring, unless a body dial
/// already owns that control.
fn lens_ring(
    controls: &PhysicalControls,
    dials: &std::collections::BTreeMap<String, (String, String)>,
) -> Option<crate::panel::LensRing> {
    use fujimod_catalog_controls::{ControlBehavior, ControlMotion, InputBinding};
    controls.controls.iter().find_map(|(id, control)| {
        let Some(ControlBehavior::Ring {
            motion: ControlMotion::Positions { positions },
            ..
        }) = &control.behavior
        else {
            return None;
        };
        let bound: Vec<(String, u16)> = positions
            .iter()
            .filter_map(|position| match &position.key {
                Some(InputBinding::LensApertureRing { value }) => {
                    Some((position.id.clone(), *value))
                }
                _ => None,
            })
            .collect();
        (!bound.is_empty() && !dials.values().any(|(owner, _)| owner == id)).then(|| {
            crate::panel::LensRing {
                id: id.clone(),
                label: control.name.clone(),
                positions: bound,
                node: None,
            }
        })
    })
}

/// The control bus (named by its block base, as the session names device nodes) and target
/// address of the body's proximity sensor, if one is wired.
fn proximity_target(resolved: &ResolvedConfiguration) -> Result<Option<(String, u8)>, String> {
    use fujimod_catalog::{assembly::PeripheralPart, reference::PartModel};
    let selection = &resolved.reference;
    let mut targets = selection.body.wiring.iter().filter(|wire| {
        selection.parts.iter().any(|part| {
            part.id == wire.target_id
                && matches!(
                    part.model,
                    PartModel::Peripheral {
                        interface: PeripheralPart::Tmd2772Proximity
                    }
                )
        })
    });
    let Some(wire) = targets.next() else {
        return Ok(None);
    };
    if targets.next().is_some() {
        return Err(format!(
            "body {} wires more than one proximity sensor",
            selection.body.id
        ));
    }
    let bus = selection
        .soc
        .blocks
        .iter()
        .find(|block| block.id == wire.source_id)
        .ok_or_else(|| format!("proximity sensor bus {} is not a block", wire.source_id))?;
    let address = wire
        .address
        .ok_or_else(|| format!("proximity sensor wire from {} has no address", bus.id))?;
    Ok(Some((format!("{:#x}", bus.base), address)))
}

/// The control bus (named by its block base) that carries the body's touch panel
/// controller, and the panel's width and height, if one is wired.
fn touch_panel_target(
    resolved: &ResolvedConfiguration,
) -> Result<Option<(String, u16, u16)>, String> {
    use fujimod_catalog::{assembly::PeripheralPart, reference::PartModel};
    let selection = &resolved.reference;
    let mut targets = selection.body.wiring.iter().filter_map(|wire| {
        selection.parts.iter().find_map(|part| match part.model {
            PartModel::Peripheral {
                interface: PeripheralPart::HidTouchPanel { width, height, .. },
            } if part.id == wire.target_id => Some((wire, width, height)),
            _ => None,
        })
    });
    let Some((wire, width, height)) = targets.next() else {
        return Ok(None);
    };
    if targets.next().is_some() {
        return Err(format!(
            "body {} wires more than one touch panel",
            selection.body.id
        ));
    }
    let bus = selection
        .soc
        .blocks
        .iter()
        .find(|block| block.id == wire.source_id)
        .ok_or_else(|| format!("touch panel bus {} is not a block", wire.source_id))?;
    Ok(Some((format!("{:#x}", bus.base), width, height)))
}

/// The run's sample on one channel of its single ADC block input.
fn adc_sample(inputs: &ApplicationRunInputs, channel: u8) -> Result<u16, String> {
    let mut adc = inputs.blocks.iter().filter_map(|block| match block {
        ApplicationBlockInput::Adc { samples, .. } => Some(samples),
        _ => None,
    });
    let samples = match (adc.next(), adc.next()) {
        (Some(samples), None) => samples,
        (None, _) => return Err("ADC ladders need the run's ADC block input".into()),
        (Some(_), Some(_)) => {
            return Err("ADC ladders need exactly one ADC block input in the run".into());
        }
    };
    samples
        .get(usize::from(channel))
        .copied()
        .ok_or_else(|| format!("the run's ADC input has no sample for ladder channel {channel}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xt5() -> ResolvedConfiguration {
        ResolvedConfiguration::bundled("xt5-431").unwrap()
    }

    fn inputs(resolved: &mut ResolvedConfiguration) -> &mut ApplicationRunInputs {
        match resolved.inputs.as_mut() {
            Some(RunInputs::Xp5(inputs)) => inputs,
            _ => panic!("X-T5 run has XP5 inputs"),
        }
    }

    #[test]
    fn xt5_ladders_become_the_ladder_wiring() {
        let options = ladders(&xt5()).unwrap().unwrap();
        let wires: Vec<_> = options.ladders.iter().map(|ladder| ladder.wire).collect();
        assert_eq!(
            wires,
            [
                ladders::Wire::Adc { channel: 1 },
                ladders::Wire::Adc { channel: 2 },
                ladders::Wire::Adc { channel: 14 },
                ladders::Wire::PowerControllerRegister {
                    register: 0x34,
                    released: 1023
                },
                ladders::Wire::PowerControllerRegister {
                    register: 0x35,
                    released: 1023
                },
                ladders::Wire::Adc { channel: 11 },
            ]
        );
        // 19 catalog rungs plus the four focus-lever diagonals of the board table.
        assert_eq!(
            options
                .ladders
                .iter()
                .map(|ladder| ladder.rungs.len())
                .sum::<usize>(),
            23
        );
        let rung = |key: Key| {
            options
                .ladders
                .iter()
                .flat_map(|ladder| &ladder.rungs)
                .find(|rung| rung.key == key)
                .map(|rung| (rung.band_low, rung.band_high, rung.sample))
                .unwrap()
        };
        // MENU/OK alone is 527..582; 0..200 on the same register is the focus-stick press.
        assert_eq!(rung(Key::Menu), (527, 582, 554));
        assert_eq!(rung(Key::StickPush), (0, 200, 100));
        assert_eq!(rung(Key::Back), (768, 933, 850));
        assert_eq!(rung(Key::Up), (377, 420, 398));
        assert_eq!(rung(Key::Play), (2102, 2325, 2213));
    }

    #[test]
    fn x100vi_ladders_wire_its_buttons_stick_and_dials() {
        let options = ladders(&ResolvedConfiguration::bundled("x100vi-131").unwrap())
            .unwrap()
            .unwrap();
        let rung = |key: Key| {
            options
                .ladders
                .iter()
                .flat_map(|ladder| &ladder.rungs)
                .find(|rung| rung.key == key)
                .map(|rung| (rung.band_low, rung.band_high))
                .unwrap()
        };
        assert_eq!(rung(Key::Menu), (3111, 3834));
        assert_eq!(rung(Key::Back), (2112, 2342));
        assert_eq!(rung(Key::StickUp), (1438, 1679));
        assert_eq!(rung(Key::StickDown), (3053, 3765));
        assert_eq!(rung(Key::Fn1), (3111, 3834));
        assert_eq!(rung(Key::Fn2), (3111, 3834));
        let pairs = |channel| {
            options
                .ladders
                .iter()
                .find(|ladder| ladder.wire == ladders::Wire::Adc { channel })
                .unwrap()
                .sets
                .iter()
                .map(|set| (set.keys.as_slice(), set.band_low, set.band_high))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            pairs(4),
            [
                (&[Key::Fn1, Key::AeLock][..], 2343, 2638),
                (&[Key::Fn1, Key::Delete][..], 1887, 2111),
            ]
        );
        assert_eq!(pairs(9), [(&[Key::Fn2, Key::ViewMode][..], 2343, 2638)]);
        assert!(matches!(
            options.rear_dial,
            Some(ladders::CommandDial::Quadrature(_))
        ));
        assert!(options.front_dial.is_some());
        let gpio_pin = |key: Key| {
            options
                .gpio_keys
                .iter()
                .find(|entry| entry.key == key)
                .map(|entry| (entry.pin, entry.active_high))
                .unwrap()
        };
        assert_eq!(gpio_pin(Key::RearPush), (Pin { port: 0, pin: 13 }, false));
        assert_eq!(gpio_pin(Key::FrontPush), (Pin { port: 0, pin: 14 }, false));
        let dial = |name: &str| options.dials.iter().find(|dial| dial.name == name).unwrap();
        let (ring, ev) = (dial("aperture"), dial("ev"));
        assert_eq!((ring.channel, ring.positions.len()), (3, 20));
        assert_eq!((ev.channel, ev.positions.len()), (7, 20));
        // The focus-mode selector shares ADC 2 with Q: three positions, Q read in each.
        let focus = dial("focus");
        assert_eq!((focus.channel, focus.positions.len()), (2, 3));
        let quick = options
            .ladders
            .iter()
            .find(|ladder| ladder.wire == ladders::Wire::Adc { channel: 2 })
            .unwrap();
        assert_eq!(quick.sets.len(), 2);
        // Bands tile 0..=4095 (EV from 100) without gaps and hold their samples.
        for dial in [ring, ev] {
            for pair in dial.positions.windows(2) {
                assert_eq!(pair[0].band_high + 1, pair[1].band_low);
            }
            for position in &dial.positions {
                assert!((position.band_low..=position.band_high).contains(&position.sample));
            }
            assert_eq!(dial.positions.last().unwrap().band_high, 4095);
        }
    }

    #[test]
    fn every_mapped_identity_is_a_catalog_control() {
        let bodies = [
            ("xt5-431", "xt5"),
            ("xt50-132", "xt50"),
            ("xh2-530", "xh2"),
            ("xh2-533", "xh2"),
            ("xh2s-730", "xh2s"),
            ("xe5-112", "xe5"),
            ("xs20-330", "xs20"),
            ("x100vi-131", "x100vi"),
            ("gfx100ii-251", "gfx100ii"),
        ]
        .map(|(configuration, body)| {
            let document = ResolvedConfiguration::bundled(configuration)
                .unwrap()
                .reference
                .physical_controls
                .unwrap();
            PhysicalControls::decode_document(&document, body).unwrap()
        });
        for (id, _) in CONTROL_KEYS {
            assert!(
                bodies.iter().any(|controls| controls.control(id).is_ok()),
                "{id} is no body's catalog control"
            );
        }
    }

    #[test]
    fn xe5_ladders_become_the_ladder_wiring() {
        let resolved = ResolvedConfiguration::bundled("xe5-112").unwrap();
        let options = ladders(&resolved).unwrap().unwrap();
        let channels: Vec<u8> = options
            .ladders
            .iter()
            .filter_map(|ladder| match ladder.wire {
                ladders::Wire::Adc { channel } => Some(channel),
                _ => None,
            })
            .collect();
        assert_eq!(channels, [1, 2, 8, 11, 14]);
        // 14 catalog rungs plus 4 focus-stick diagonals and 2 control-lever pulls.
        assert_eq!(
            options
                .ladders
                .iter()
                .map(|ladder| ladder.rungs.len())
                .sum::<usize>(),
            20
        );
        let rung = |key: Key| {
            options
                .ladders
                .iter()
                .flat_map(|ladder| &ladder.rungs)
                .find(|rung| rung.key == key)
                .map(|rung| (rung.band_low, rung.band_high, rung.sample))
                .unwrap()
        };
        assert_eq!(rung(Key::StickPush), (0, 1700, 850));
        assert_eq!(rung(Key::Bluetooth), (2102, 3066, 2584));
        assert_eq!(rung(Key::LeverGrip), (2326, 3066, 2696));
        assert_eq!(rung(Key::LeverLens), (1880, 2325, 2102));
        assert_eq!(rung(Key::StickUpRight), (0, 1260, 630));
        assert_eq!(rung(Key::StickUpLeft), (1261, 1450, 1355));
        assert_eq!(rung(Key::StickDownRight), (1775, 2107, 1941));
        assert_eq!(rung(Key::StickDownLeft), (2330, 2620, 2475));
        assert_eq!(options.dials.len(), 4);
        assert_eq!(options.switches.len(), 1);
        assert!(matches!(
            options.rear_dial,
            Some(ladders::CommandDial::Counting(_))
        ));
        assert!(options.front_dial.is_some());
        assert_eq!(options.gpio_keys.len(), 2);
        let names = panel_names(&resolved).unwrap();
        assert!(names.shutter.is_some());
        assert!(names.rear_dial.is_some());
        assert!(names.front_dial.is_some());
        assert_eq!(names.positions.len(), 5);
    }

    #[test]
    fn xs20_ladders_become_the_ladder_wiring() {
        let options = ladders(&ResolvedConfiguration::bundled("xs20-330").unwrap())
            .unwrap()
            .unwrap();
        let wires: Vec<_> = options.ladders.iter().map(|ladder| ladder.wire).collect();
        assert_eq!(
            wires,
            [
                ladders::Wire::Adc { channel: 5 },
                ladders::Wire::Adc { channel: 13 },
                ladders::Wire::Adc { channel: 14 }
            ]
        );
        let rung = |key: Key| {
            options
                .ladders
                .iter()
                .flat_map(|ladder| &ladder.rungs)
                .find(|rung| rung.key == key)
                .map(|rung| (rung.band_low, rung.band_high, rung.sample))
                .unwrap()
        };
        assert_eq!(rung(Key::Play), (3095, 3734, 3414));
        assert_eq!(rung(Key::Delete), (2635, 3094, 2864));
        assert_eq!(rung(Key::AeLock), (2117, 2343, 2230));
        assert_eq!(rung(Key::AfOn), (0, 893, 446));
        assert_eq!(options.front_dial.as_ref().unwrap().edges_per_step, -2);
        assert!(matches!(
            options.fn_dial.as_ref().unwrap().outputs,
            ladders::QuadratureOutputs::Wheel { channel: 9, .. }
        ));
        let Some(ladders::CommandDial::Quadrature(rear)) = &options.rear_dial else {
            panic!("the X-S20 rear dial is a wheel on ADC 3");
        };
        assert_eq!(
            rear.outputs,
            ladders::QuadratureOutputs::Wheel {
                channel: 3,
                low: 240,
                high: 4080,
                detent: 240
            }
        );
        assert_eq!(options.switches.len(), 1);
        assert_eq!(rung(Key::StickPush), (2394, 3459, 2926));
        let names = panel_names(&ResolvedConfiguration::bundled("xs20-330").unwrap()).unwrap();
        assert!(names.shutter.is_some());
        assert_eq!(names.positions["mode"].0, "mode_dial");
        assert_eq!(names.positions["power"].0, "on_off_switch");
        assert_eq!(names.keys[&Key::Iso].0, "iso_button");
        assert_eq!(rung(Key::StickDownLeft), (2221, 2605, 2413));
        let mode = options
            .dials
            .iter()
            .find(|dial| dial.name == "mode")
            .unwrap();
        assert_eq!(mode.channel, 8);
        assert_eq!(mode.positions.len(), 12);
        assert_eq!(rung(Key::Menu), (0, 961, 480));
        let pins: Vec<_> = options
            .gpio_keys
            .iter()
            .map(|gpio| (gpio.key, gpio.pin.port, gpio.pin.pin, gpio.active_high))
            .collect();
        assert_eq!(
            pins,
            [
                (Key::MovieRecord, 0, 13, false),
                (Key::Iso, 0, 14, false),
                (Key::Fn1, 5, 7, false),
                (Key::Quick, 5, 8, false),
                (Key::FlashPopUp, 0, 8, false),
            ]
        );
    }

    #[test]
    fn xm5_ladders_become_the_ladder_wiring() {
        let options = ladders(&ResolvedConfiguration::bundled("xm5-130").unwrap())
            .unwrap()
            .unwrap();
        let channels: Vec<_> = options.ladders.iter().map(|ladder| ladder.wire).collect();
        assert_eq!(
            channels,
            [1, 2, 3, 14].map(|channel| ladders::Wire::Adc { channel })
        );
        let rung = |key: Key| {
            options
                .ladders
                .iter()
                .flat_map(|ladder| &ladder.rungs)
                .find(|rung| rung.key == key)
                .map(|rung| (rung.band_low, rung.band_high, rung.sample))
                .unwrap()
        };
        assert_eq!(rung(Key::Delete), (2618, 3066, 2842));
        assert_eq!(rung(Key::Play), (3067, 3750, 3408));
        assert_eq!(rung(Key::Menu), (2618, 3066, 2842));
        assert_eq!(rung(Key::Back), (3067, 3750, 3408));
        assert_eq!(rung(Key::AeLock), (3067, 3750, 3408));
        assert_eq!(rung(Key::StickDown), (1443, 1766, 1604));
        assert_eq!(rung(Key::StickLeft), (2102, 2325, 2213));
        assert_eq!(rung(Key::StickRight), (2618, 3066, 2842));
        assert_eq!(rung(Key::StickUp), (3067, 3750, 3408));
        assert_eq!(rung(Key::StickPush), (0, 788, 394));
        let pins: Vec<_> = options
            .gpio_keys
            .iter()
            .map(|gpio| (gpio.key, gpio.pin.port, gpio.pin.pin, gpio.active_high))
            .collect();
        assert_eq!(
            pins,
            [(Key::Quick, 0, 13, false), (Key::FrontPush, 0, 14, false)]
        );
        // The film simulation dial: a four-channel code on ADC 5, 6, 8 and 9,
        // twelve distinct codes in their order around the dial; the run's
        // power-on samples (all low) read PROVIA/STANDARD.
        let film = &options.coded_dials[0];
        assert_eq!(
            (film.name.as_str(), film.aliases.as_slice()),
            ("film", &["film_simulation_dial".to_owned()][..])
        );
        assert_eq!(film.channels, [5, 6, 8, 9]);
        assert_eq!(film.positions.len(), 12);
        let codes: std::collections::BTreeSet<_> =
            film.positions.iter().map(|p| p.levels.clone()).collect();
        assert_eq!(codes.len(), 12);
        let mut resolved = ResolvedConfiguration::bundled("xm5-130").unwrap();
        let run = inputs(&mut resolved);
        let adc: Vec<u16> = (0..15)
            .map(|channel| adc_sample(run, channel).unwrap())
            .collect();
        assert_eq!(film.position_at(&adc).unwrap().label, "PROVIA/STANDARD");
        // The mode dial: twelve bands on ADC 7 that tile 100..=4095; the run's
        // sample of 4095 holds the last one.
        let mode = options
            .dials
            .iter()
            .find(|dial| dial.name == "mode")
            .unwrap();
        assert_eq!(mode.channel, 7);
        assert_eq!(mode.aliases, ["mode_dial"]);
        let bands: Vec<_> = mode
            .positions
            .iter()
            .map(|position| {
                (
                    position.label.as_str(),
                    position.band_low,
                    position.band_high,
                )
            })
            .collect();
        assert_eq!(bands.len(), 12);
        assert_eq!(bands[0], ("AUTO", 100, 460));
        assert_eq!(bands[1], ("P", 461, 767));
        assert_eq!(bands[10], ("F", 3245, 3578));
        assert_eq!(bands[11], ("Vlog", 3579, 4095));
        assert!(bands.windows(2).all(|pair| pair[0].2 + 1 == pair[1].1));
        let boot = mode
            .positions
            .iter()
            .find(|position| position.sample == 4095)
            .unwrap();
        assert_eq!(boot.label, "Vlog");
        // The shutter's half and full presses are GPIO pads 0.0 and 0.1.
        let names = panel_names(&ResolvedConfiguration::bundled("xm5-130").unwrap()).unwrap();
        assert_eq!(
            names.shutter.unwrap().1,
            [Pin { port: 0, pin: 0 }, Pin { port: 0, pin: 1 }]
        );
        assert_eq!(names.positions["mode"].0, "mode_dial");
        assert_eq!(names.positions["film"].0, "film_simulation_dial");
    }

    #[test]
    fn coded_dials_refuse_repeated_codes_and_shared_channels() {
        let options = ladders(&ResolvedConfiguration::bundled("xm5-130").unwrap())
            .unwrap()
            .unwrap();
        let mut repeated = options.clone();
        repeated.coded_dials[0].positions[1].levels = vec![false; 4];
        assert!(
            repeated
                .validate()
                .unwrap_err()
                .contains("a code of its own")
        );
        let mut shared = options.clone();
        shared.coded_dials[0].channels[0] = 2;
        assert!(
            shared
                .validate()
                .unwrap_err()
                .contains("already carries a control")
        );
        let mut mismatched = options;
        mismatched.coded_dials[0].positions[0].levels.pop();
        assert!(
            mismatched
                .validate()
                .unwrap_err()
                .contains("one level per channel")
        );
    }

    #[test]
    fn xh2_ladders_become_the_ladder_wiring() {
        let options = ladders(&ResolvedConfiguration::bundled("xh2-530").unwrap())
            .unwrap()
            .unwrap();
        let wires: Vec<_> = options.ladders.iter().map(|ladder| ladder.wire).collect();
        assert_eq!(
            wires,
            [
                ladders::Wire::Adc { channel: 6 },
                ladders::Wire::Adc { channel: 5 },
                ladders::Wire::Adc { channel: 13 },
                ladders::Wire::Adc { channel: 14 }
            ]
        );
        let rung = |key: Key| {
            options
                .ladders
                .iter()
                .flat_map(|ladder| &ladder.rungs)
                .find(|rung| rung.key == key)
                .map(|rung| (rung.band_low, rung.band_high, rung.sample))
                .unwrap()
        };
        assert_eq!(rung(Key::Menu), (0, 782, 391));
        assert_eq!(rung(Key::Back), (2637, 3102, 2869));
        assert_eq!(rung(Key::Up), (1448, 1688, 1568));
        assert_eq!(rung(Key::Right), (1930, 2219, 2074));
        assert_eq!(rung(Key::Left), (2606, 3041, 2823));
        assert_eq!(rung(Key::Down), (3042, 3719, 3380));
        assert_eq!(rung(Key::Quick), (3103, 3776, 3439));
        assert_eq!(rung(Key::Play), (3103, 3776, 3439));
        assert_eq!(rung(Key::AeLock), (2117, 2344, 2230));
        assert_eq!(rung(Key::StickUpRight), (100, 1230, 665));
        assert_eq!(options.dials.len(), 1);
        assert_eq!(options.dials[0].positions.len(), 13);
        let pins: Vec<_> = options
            .gpio_keys
            .iter()
            .map(|key| (key.pin.port, key.pin.pin, key.active_high))
            .collect();
        assert!(pins.contains(&(15, 6, false)));
        assert!(pins.contains(&(15, 7, false)));
        assert!(!pins.contains(&(0, 13, false)) && !pins.contains(&(0, 14, false)));
    }

    #[test]
    fn gfx100ii_focus_selector_keeps_the_starting_adc_sample() {
        for (idle, expected) in [(4095, [3408, 4095, 2768]), (2500, [3408, 3923, 2500])] {
            let mut resolved = ResolvedConfiguration::bundled("gfx100ii-251").unwrap();
            for input in &mut inputs(&mut resolved).blocks {
                if let ApplicationBlockInput::Adc { samples, .. } = input {
                    samples[12] = idle;
                }
            }
            let options = ladders(&resolved).unwrap().unwrap();
            let focus = options
                .dials
                .iter()
                .find(|dial| dial.name == "focus")
                .unwrap();
            assert_eq!(focus.channel, 12);
            for ((position, label), sample) in
                focus.positions.iter().zip(["S", "C", "M"]).zip(expected)
            {
                assert_eq!((position.label.as_str(), position.sample), (label, sample));
            }
            assert_eq!(
                panel_names(&resolved).unwrap().positions["focus"].0,
                "focus_mode_selector"
            );
        }
    }

    #[test]
    fn xe5_focus_mode_selector_is_a_position_dial_on_adc_9() {
        let options = ladders(&ResolvedConfiguration::bundled("xe5-112").unwrap())
            .unwrap()
            .unwrap();
        let focus = options
            .dials
            .iter()
            .find(|dial| dial.name == "focus")
            .unwrap();
        assert_eq!(focus.channel, 9);
        let labels: Vec<&str> = focus
            .positions
            .iter()
            .map(|position| position.label.as_str())
            .collect();
        assert_eq!(labels, ["S", "C", "M"]);
        for position in &focus.positions {
            assert!((position.band_low..=position.band_high).contains(&position.sample));
        }
        assert!(
            extension_ids("xe5")
                .1
                .contains(&("focus", "focus_mode_selector"))
        );
    }

    #[test]
    fn xe5_front_dial_detent_is_one_full_encoder_cycle() {
        let options = ladders(&ResolvedConfiguration::bundled("xe5-112").unwrap())
            .unwrap()
            .unwrap();
        let front = options.front_dial.as_ref().expect("front encoder");
        assert_eq!(
            front.outputs,
            ladders::QuadratureOutputs::Gpio {
                pins: [Pin { port: 0, pin: 9 }, Pin { port: 0, pin: 10 }]
            }
        );
        // The firmware posts one key per cycle 3, 2, 0, 1, 3, so a detent that is fewer
        // edges would post nothing or leave the dial off its rest phase.
        assert_eq!((front.rest_phase, front.edges_per_step), (3, 4));
    }

    #[test]
    fn xh2_command_dials_are_the_body_encoders_not_the_grip_register() {
        // Every X-H2 release keeps the encoder tables (5.20, 5.30, 5.33): the dials never
        // go through power-controller register 0x41, whose reads need 0x0e bit 12 (the
        // vertical grip) and send the power poll down the grip's battery path.
        for firmware in ["xh2-530", "xh2-533"] {
            let options = ladders(&ResolvedConfiguration::bundled(firmware).unwrap())
                .unwrap()
                .unwrap();
            let Some(ladders::CommandDial::Quadrature(rear)) = &options.rear_dial else {
                panic!("{firmware}: the rear dial is not the GPIO encoder");
            };
            assert_eq!(
                rear.outputs,
                ladders::QuadratureOutputs::Gpio {
                    pins: [Pin { port: 9, pin: 12 }, Pin { port: 9, pin: 13 }]
                }
            );
            // One detent is the full cycle 3, 2, 0, 1, 3 (physical 0x8c on reaching 0).
            assert_eq!((rear.rest_phase, rear.edges_per_step), (3, 4));
            let front = options.front_dial.as_ref().expect("front encoder");
            assert_eq!(
                front.outputs,
                ladders::QuadratureOutputs::Adc { channels: [1, 2] }
            );
            // The front table reports each edge; 3 to 1 is physical 0x8e.
            assert_eq!((front.rest_phase, front.edges_per_step), (3, -1));
            // Neither encoder shares a pad or channel with a key.
            assert!(options.gpio_keys.iter().all(|key| key.pin.port != 9));
            assert!(
                options
                    .ladders
                    .iter()
                    .all(|ladder| !matches!(ladder.wire, ladders::Wire::Adc { channel: 1 | 2 }))
            );
        }
    }

    #[test]
    fn xh2s_ladders_become_the_ladder_wiring() {
        let options = ladders(&ResolvedConfiguration::bundled("xh2s-730").unwrap())
            .unwrap()
            .unwrap();
        let wires = options
            .ladders
            .iter()
            .map(|ladder| ladder.wire)
            .collect::<Vec<_>>();
        assert_eq!(
            wires,
            [5, 6, 11, 12, 13, 14].map(|channel| ladders::Wire::Adc { channel }),
        );
    }

    #[test]
    fn xh2s_iso_contact_is_wired() {
        let resolved = ResolvedConfiguration::bundled("xh2s-730").unwrap();
        let options = ladders(&resolved).unwrap().unwrap();
        let names = panel_names(&resolved).unwrap();
        assert_eq!(names.keys[&Key::Iso].0, "iso_button");
        let iso = options
            .gpio_keys
            .iter()
            .find(|key| key.key == Key::Iso)
            .unwrap();
        assert_eq!((iso.pin.port, iso.pin.pin, iso.active_high), (0, 14, false));
    }

    #[test]
    fn xh2s_shutter_contacts_are_wired() {
        let resolved = ResolvedConfiguration::bundled("xh2s-730").unwrap();
        let names = panel_names(&resolved).unwrap();
        assert_eq!(
            names.shutter.unwrap().1,
            [Pin { port: 0, pin: 0 }, Pin { port: 0, pin: 1 }]
        );
        let controls = resolved.reference.physical_controls.unwrap();
        assert_eq!(
            controls["controls"]["shutter_button"]["connection_ids"],
            serde_json::json!(["controls-gpio-0-0", "controls-gpio-0-1"])
        );
    }

    #[test]
    fn a_register_ladder_needs_one_released_value() {
        let mut resolved = xt5();
        inputs(&mut resolved)
            .ladders
            .retain(|input| input.wire != LadderWire::PowerControllerRegister { register: 0x35 });
        let error = ladders(&resolved).unwrap_err();
        assert!(
            error.contains("register 0x35 ladder has no released value"),
            "{error}"
        );

        let mut resolved = xt5();
        let mut document = resolved.reference.physical_controls.take().unwrap();
        document["ladders"][3]["released"] = serde_json::json!(1000);
        resolved.reference.physical_controls = Some(document);
        let error = ladders(&resolved).unwrap_err();
        assert!(error.contains("from both the body and the run"), "{error}");
    }

    #[test]
    fn rungs_without_an_emulator_key_and_foreign_resolutions_are_refused() {
        let mut resolved = xt5();
        let mut document = resolved.reference.physical_controls.take().unwrap();
        document["ladders"][0]["rungs"][0]["control_id"] = serde_json::json!("rear_command_dial");
        resolved.reference.physical_controls = Some(document.clone());
        let error = ladders(&resolved).unwrap_err();
        assert!(
            error.contains("rear_command_dial have no emulator key"),
            "{error}"
        );

        // A 10-bit register ladder declared with 12-bit resolution is not the model's wire.
        let mut document = xt5().reference.physical_controls.unwrap();
        document["ladders"][3]["levels"] = serde_json::json!(4096);
        resolved.reference.physical_controls = Some(document);
        let error = ladders(&resolved).unwrap_err();
        assert!(error.contains("the model reads 1024"), "{error}");
    }

    #[test]
    fn an_adc_sample_inside_a_band_holds_that_control() {
        let mut resolved = xt5();
        for block in &mut inputs(&mut resolved).blocks {
            if let ApplicationBlockInput::Adc { samples, .. } = block {
                samples[14] = 1604;
            }
        }
        let error = ladders(&resolved).unwrap_err();
        assert!(
            error.contains("channel 14 sample 1604 holds focus_stick.up"),
            "{error}"
        );
    }

    #[test]
    fn xt50_ladders_become_the_ladder_wiring() {
        let resolved = ResolvedConfiguration::bundled("xt50-132").unwrap();
        let options = ladders(&resolved).unwrap().unwrap();
        let wires: Vec<_> = options.ladders.iter().map(|ladder| ladder.wire).collect();
        assert_eq!(
            wires,
            [1, 2, 11, 14].map(|channel| ladders::Wire::Adc { channel })
        );
        // 13 catalog rungs plus the four focus-stick diagonals of the board table.
        assert_eq!(
            options
                .ladders
                .iter()
                .map(|ladder| ladder.rungs.len())
                .sum::<usize>(),
            17
        );
        let rung = |key: Key| {
            options
                .ladders
                .iter()
                .flat_map(|ladder| &ladder.rungs)
                .find(|rung| rung.key == key)
                .map(|rung| (rung.band_low, rung.band_high, rung.sample))
                .unwrap()
        };
        assert_eq!(rung(Key::Quick), (2102, 2325, 2213));
        assert_eq!(rung(Key::Delete), (2618, 3066, 2842));
        assert_eq!(rung(Key::Play), (3067, 3750, 3408));
        assert_eq!(rung(Key::Menu), (2102, 2325, 2213));
        assert_eq!(rung(Key::StickPush), (0, 788, 394));
        assert_eq!(rung(Key::AeLock), (2618, 3066, 2842));
        assert_eq!(rung(Key::Back), (3067, 3750, 3408));
        assert_eq!(rung(Key::Fn1), (3067, 3750, 3408));
        assert_eq!(rung(Key::AfOn), (2326, 3066, 2696));
        assert_eq!(rung(Key::StickUp), (1443, 1766, 1604));
        assert_eq!(rung(Key::StickRight), (2102, 2325, 2213));
        assert_eq!(rung(Key::StickLeft), (2618, 3066, 2842));
        assert_eq!(rung(Key::StickDown), (3067, 3750, 3408));
        assert_eq!(rung(Key::StickDownLeft), (2326, 2617, 2471));
        assert_eq!(rung(Key::StickDownRight), (1767, 2101, 1934));
        assert_eq!(rung(Key::StickUpLeft), (1253, 1442, 1347));
        assert_eq!(rung(Key::StickUpRight), (1109, 1252, 1180));
        // Three combined presses on each of the two push-button wires.
        let sets = |channel: u8| {
            options
                .ladders
                .iter()
                .find(|ladder| ladder.wire == ladders::Wire::Adc { channel })
                .unwrap()
                .sets
                .len()
        };
        assert_eq!((sets(1), sets(2), sets(11), sets(14)), (3, 3, 0, 0));
        let pins: Vec<_> = options
            .gpio_keys
            .iter()
            .map(|gpio| (gpio.key, gpio.pin.port, gpio.pin.pin, gpio.active_high))
            .collect();
        assert_eq!(
            pins,
            [
                (Key::Fn2, 15, 8, false),
                (Key::RearPush, 0, 13, false),
                (Key::FrontPush, 0, 14, false),
            ]
        );
        // The focus-mode selector: a two-channel code on ADC 8 and 9 whose
        // power-on samples (channel 8 high, 9 low) read AF-S.
        let focus = &options.coded_dials[0];
        assert_eq!(
            (focus.name.as_str(), focus.channels.as_slice()),
            ("focus", &[8, 9][..])
        );
        let codes: Vec<(&str, &[bool])> = focus
            .positions
            .iter()
            .map(|position| (position.label.as_str(), position.levels.as_slice()))
            .collect();
        assert_eq!(
            codes,
            [
                ("S", &[true, false][..]),
                ("C", &[false, false][..]),
                ("M", &[false, true][..]),
            ]
        );
        let mut run = ResolvedConfiguration::bundled("xt50-132").unwrap();
        let adc: Vec<u16> = (0..15)
            .map(|channel| adc_sample(inputs(&mut run), channel).unwrap())
            .collect();
        assert_eq!(focus.position_at(&adc).unwrap().label, "S");
        // Three latched position dials: exposure compensation on ADC 7, shutter
        // speed on ADC 13 and film simulation on ADC 3. No switches and no
        // command-dial encoder were located.
        let dials: Vec<(&str, u8, usize)> = options
            .dials
            .iter()
            .map(|dial| (dial.name.as_str(), dial.channel, dial.positions.len()))
            .collect();
        assert_eq!(dials, [("ev", 7, 20), ("ss", 13, 17), ("film", 3, 12)]);
        let band = |dial: &str, label: &str| {
            let found = options
                .dials
                .iter()
                .find(|item| item.name == dial)
                .unwrap()
                .positions
                .iter()
                .find(|position| position.label == label)
                .unwrap();
            (found.band_low, found.band_high, found.sample)
        };
        assert_eq!(band("ev", "0"), (3992, 4095, 4043));
        assert_eq!(band("ev", "-3"), (2138, 2341, 2239));
        assert_eq!(band("ev", "+3"), (1730, 1933, 1831));
        assert_eq!(band("ev", "C"), (1934, 2137, 2035));
        assert_eq!(band("ss", "A"), (3957, 4095, 4026));
        assert_eq!(band("ss", "4000"), (3683, 3956, 3819));
        assert_eq!(band("ss", "250"), (2664, 2908, 2786));
        assert_eq!(band("ss", "1"), (571, 802, 686));
        assert_eq!(band("ss", "T"), (336, 570, 453));
        assert_eq!(band("ss", "B"), (100, 335, 217));
        assert_eq!(band("film", "reala_ace"), (3907, 4095, 4001));
        assert_eq!(band("film", "classic_neg"), (3538, 3906, 3722));
        assert_eq!(band("film", "nostalgic_neg"), (3180, 3537, 3358));
        assert_eq!(band("film", "acros"), (2831, 3179, 3005));
        assert_eq!(band("film", "FS1"), (2490, 2830, 2660));
        assert_eq!(band("film", "FS2"), (2154, 2489, 2321));
        assert_eq!(band("film", "FS3"), (1822, 2153, 1987));
        assert_eq!(band("film", "C (Custom)"), (1493, 1821, 1657));
        assert_eq!(band("film", "provia"), (1165, 1492, 1328));
        assert_eq!(band("film", "velvia"), (836, 1164, 1000));
        assert_eq!(band("film", "astia"), (504, 835, 669));
        assert_eq!(band("film", "classic_chrome"), (0, 503, 251));
        // The body's idle samples read 0 on ADC 7, A on ADC 13 and REALA ACE on ADC 3.
        assert!(options.switches.is_empty());
        let switches: Vec<_> = options
            .gpio_switches
            .iter()
            .map(|switch| {
                (
                    switch.name.as_str(),
                    switch.pin.port,
                    switch.pin.pin,
                    switch.high.as_str(),
                    switch.low.as_str(),
                    switch.initial.as_str(),
                )
            })
            .collect();
        assert_eq!(
            switches,
            [
                ("auto", 15, 7, "AUTO", "manual", "manual"),
                ("flash", 13, 5, "raised", "lowered", "lowered"),
            ]
        );
        // The rear dial is the power controller's counted register 0x36 and the
        // front dial the Gray pair on GPIO 0.9 and 0.10, as on the X-E5.
        match options.rear_dial.as_ref().unwrap() {
            ladders::CommandDial::Counting(dial) => {
                assert_eq!((dial.register, dial.front_high_nibble), (0x36, false));
            }
            other => panic!("the X-T50 rear dial is not counted: {other:?}"),
        }
        let front = options.front_dial.as_ref().unwrap();
        assert_eq!(
            front.outputs,
            ladders::QuadratureOutputs::Gpio {
                pins: [Pin { port: 0, pin: 9 }, Pin { port: 0, pin: 10 }]
            }
        );
        // A positive detent is the cycle 3, 1, 0, 2, 3, the one probeF-dials saw post
        // physical 79 (CMD2_R): the X-M5's FRONT+ key.
        assert_eq!((front.rest_phase, front.edges_per_step), (3, -4));
        let names = panel_names(&ResolvedConfiguration::bundled("xt50-132").unwrap()).unwrap();
        assert_eq!(
            names.shutter.unwrap().1,
            [Pin { port: 0, pin: 0 }, Pin { port: 0, pin: 1 }]
        );
        assert_eq!(names.positions["focus"].0, "focus_mode_selector");
        assert_eq!(names.positions["ev"].0, "exposure_compensation_dial");
        assert_eq!(names.positions["ss"].0, "shutter_speed_dial");
        assert_eq!(names.positions["film"].0, "film_simulation_dial");
        assert_eq!(names.positions["auto"].0, "auto_mode_selector_lever");
        assert_eq!(names.positions["flash"].0, "flash_pop_up_lever");
        assert_eq!(names.keys[&Key::AfOn].0, "af_on_button");
        assert_eq!(names.keys[&Key::Quick].0, "quick_menu_button");
        assert_eq!(names.keys[&Key::Fn1].0, "fn1_button");
        assert_eq!(names.keys[&Key::Fn2].0, "fn2_button");
        assert_eq!(names.keys[&Key::AeLock].0, "ae_lock_button");
        assert_eq!(names.keys[&Key::RearPush].0, "rear_command_dial.press");
        assert_eq!(names.keys[&Key::FrontPush].0, "front_command_dial.press");
        assert!(
            extension_ids("xt50")
                .1
                .contains(&("focus", "focus_mode_selector"))
        );
        assert!(
            extension_ids("xt50")
                .1
                .contains(&("ev", "exposure_compensation_dial"))
        );
        assert!(
            extension_ids("xt50")
                .1
                .contains(&("ss", "shutter_speed_dial"))
        );
        assert!(
            extension_ids("xt50")
                .1
                .contains(&("film", "film_simulation_dial"))
        );
    }

    #[test]
    fn bodies_without_ladders_have_no_ladder_model() {
        let mut resolved = xt5();
        let mut document = resolved.reference.physical_controls.take().unwrap();
        document.as_object_mut().unwrap().remove("ladders");
        resolved.reference.physical_controls = Some(document);
        assert!(ladders(&resolved).unwrap().is_none());
    }
}
