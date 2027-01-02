//! Caller-described XP5 graphs shared by language bindings.
use crate::{board, boot, session::Inputs};
use fujimod_catalog_configuration::RunEngine;
use fujimod_emulator::board::{InterruptMap, InterruptRegisters, aprofile, bus::Mode, factory};
use fujimod_emulator_cpu::{Model, arm64};
use fujimod_emulator_devices::graph::DeviceWindow;
use fujimod_emulator_ip_arm::gicv3::Gic;
use fujimod_emulator_xp5_display::display;
use fujimod_emulator_xp5_io::mailbox;
use fujimod_emulator_xp5_storage::{flash_storage, nand_storage};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

/// The flash-storage window's `medium` option selects the backing device
/// enum; serial-NAND (X-E5) is die-backed and takes no seeds.
pub fn storage_medium(windows: &[DeviceWindow]) -> String {
    windows
        .iter()
        .find(|w| w.kind == "flash-storage")
        .and_then(|w| w.options.get("medium"))
        .and_then(toml::Value::as_str)
        .unwrap_or("nor")
        .to_owned()
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Entry {
    Rom,
    Loader,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "lowercase")]
pub enum Definition {
    Xp5 {
        boot_entry: Entry,
        windows: Vec<DeviceWindow>,
        /// The body's physical controls; without them inputs are refused.
        #[serde(default)]
        controls: Option<fujimod_emulator_session::inputs::Panel>,
        storage: Option<String>,
        #[serde(default)]
        sd: Vec<board::sd::MediaInputs>,
        companion: Option<Companion>,
        displays: Vec<Display>,
        interrupts: Option<Interrupts>,
        aprofile: Vec<(usize, aprofile::Config)>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Companion {
    processor: usize,
    request: u32,
    control: u32,
    reply: u32,
    status: u32,
    fault: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Display {
    base: u64,
    period_ns: Option<u64>,
    raw_formats: [Option<String>; 4],
    #[serde(default)]
    converted_osd: display::ConvertedOsd,
}
impl Display {
    fn config(self) -> Result<(u64, display::Config), String> {
        let mut config = display::Config {
            period_ns: self.period_ns,
            converted_osd: self.converted_osd,
            ..Default::default()
        };
        for (format, source) in config.raw_formats.iter_mut().zip(self.raw_formats) {
            *format = source
                .as_deref()
                .map(fujimod_framebuffer::raster::PixelOrder::parse)
                .transpose()?;
        }
        Ok((self.base, config))
    }
}

#[derive(Deserialize)]
#[serde(tag = "bank", rename_all = "kebab-case", deny_unknown_fields)]
pub enum InterruptWrite {
    Distributor {
        offset: u64,
        size: u8,
        value: u64,
    },
    Redistributor {
        core: usize,
        offset: u64,
        size: u8,
        value: u64,
    },
    System {
        core: usize,
        register: String,
        value: u64,
    },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interrupts {
    affinities: Vec<u32>,
    lines: usize,
    distributor: u64,
    redistributor: u64,
    stride: u64,
    /// The implemented Security states; one unless declared as two.
    #[serde(default)]
    security_states: fujimod_emulator_devices::gic::SecurityStates,
    initial: Vec<InterruptWrite>,
}
impl Interrupts {
    fn open(self) -> Result<InterruptMap, String> {
        let cores = self.affinities.len();
        let mut gic = Gic::new(self.affinities, self.lines, self.security_states)?;
        for write in self.initial {
            match write {
                InterruptWrite::Distributor {
                    offset,
                    size,
                    value,
                } => {
                    gic.distributor(offset, size, Some(value))?;
                }
                InterruptWrite::Redistributor {
                    core,
                    offset,
                    size,
                    value,
                } => {
                    gic.redistributor(core, offset, size, Some(value))?;
                }
                InterruptWrite::System {
                    core,
                    register,
                    value,
                } => {
                    gic.system(
                        core,
                        arm64::system_register(&register)?.encoding()?,
                        Some(value),
                    )?;
                }
            }
        }
        Ok(InterruptMap {
            gic: Box::new(gic),
            cores,
            registers: InterruptRegisters::GicV3 {
                distributor: self.distributor,
                redistributor: self.redistributor,
                stride: self.stride,
            },
        })
    }
}

impl Definition {
    /// Open declared devices through the standard XP5 board constructor.
    /// Assets have already passed the caller's size/hash identity checks.
    pub fn open(
        self,
        graph: factory::Graph,
        assets: &BTreeMap<String, Vec<u8>>,
        engine: RunEngine,
        mode: Mode,
        definition: serde_json::Value,
    ) -> Result<(fujimod_emulator_session::Session, Inputs), String> {
        let execution_options = definition
            .get("execution_options")
            .map(|value| serde_json::from_value::<factory::ExecutionOptions>(value.clone()))
            .transpose()
            .map_err(|error| error.to_string())?
            .unwrap_or_default();
        let Self::Xp5 {
            boot_entry: _,
            windows,
            controls,
            storage,
            sd,
            companion,
            displays,
            interrupts,
            aprofile,
        } = self;
        if companion.as_ref().is_some_and(|c| {
            graph
                .processors
                .get(c.processor)
                .is_none_or(|p| p.model != Model::CortexM4)
        }) {
            return Err("XP5 companion must name a declared M-profile processor".into());
        }
        let pins = fujimod_emulator_devices::xp5::pins::Pins::shared();
        let medium = storage_medium(&windows);
        let storage = storage
            .map(|name| {
                let bytes = assets
                    .get(&name)
                    .ok_or_else(|| format!("Missing XP5 storage asset {name}"))?;
                match medium.as_str() {
                    "nor" => flash_storage::Storage::new(bytes.clone())
                        .map(|s| flash_storage::Medium::Nor(Arc::new(Mutex::new(s)))),
                    "serial-nand" => nand_storage::NandStorage::new(bytes.clone())
                        .map(|s| flash_storage::Medium::Nand(Arc::new(Mutex::new(s)))),
                    other => Err(format!("unknown flash storage medium {other}")),
                }
            })
            .transpose()?;
        let resources = board::Resources {
            sd: board::sd::resolve(sd, assets)?,
            counting_dial: None,
            adc_samples: None,
            pins,
            storage,
            serial_hold: None,
            film_lut: Default::default(),
            card_raw_calibration: None,
            alarm_controller: None,
            power_resource: None,
            clocks: fujimod_emulator_devices::xp5::panel_clocks::Clocks::new(),
            companion: companion.map(|c| board::Companion {
                pins: mailbox::Pins {
                    companion: c.processor,
                    request: c.request,
                    control: c.control,
                    reply: c.reply,
                    status: c.status,
                    fault: c.fault,
                },
                channel: mailbox::Channel::default(),
            }),
            displays: displays
                .into_iter()
                .map(Display::config)
                .collect::<Result<_, _>>()?,
            pwm: Default::default(),
            power: None,
        };
        let (mut session, inputs) = boot::open(boot::OpenOptions {
            definition,
            mode,
            processors: graph,
            windows,
            imaging_view: None,
            dials: Default::default(),
            resources,
            engine,
            execution_policy: fujimod_emulator_cpu::ExecutionPolicy::Exact,
            execution_options,
            interrupts: interrupts.map(Interrupts::open).transpose()?,
            aprofile,
            images: vec![],
            scene: None,
            windows_as: None,
            epoch: None,
        })?;
        if let Some(panel) = controls {
            session.install_panel(panel)?;
        }
        Ok((session, inputs))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Synthetic fixture: one button that pulls GPIO 0.2 low while pressed.
    fn panel() -> serde_json::Value {
        let gpio = |high: bool| json!({"kind":"gpio","node":"0xff90b000","pin":{"port":0,"pin":2},"high":high});
        json!({
            "wiring":{
                "controls":[{"id":"menu_ok_button","label":"MENU/OK","kind":"button",
                    "positions":["released","pressed"],"initial":"released","unavailable":null}],
                "circuits":[{"controls":["menu_ok_button"],"cases":[
                    {"positions":["released"],"signals":[gpio(true)]},
                    {"positions":["pressed"],"signals":[gpio(false)]}]}]},
            "confirmation":{"poll_ticks":1,"max_phase_ticks":1000,
                "catalog":[{"id":"menu_ok_button","label":"MENU/OK","kind":"button","supported":true}],
                "actuators":[{"id":"menu_ok_button","momentary":true,"states":[
                    {"position":"released","ready":[],"expected":[],"hold_ticks":1},
                    {"position":"pressed","ready":[],"expected":[],"hold_ticks":1}]}]}})
    }

    fn specification() -> serde_json::Value {
        json!({"kind":"xp5","boot_entry":"rom",
            "windows":[{"kind":"gpio","base":0xff90b000u64,"size":0x1000,"options":{}}],
            "controls":panel(),
            "storage":null,"companion":null,"displays":[],"interrupts":null,"aprofile":[]})
    }
    fn graph() -> factory::Graph {
        graph_at(0x3cd)
    }
    fn graph_at(pstate: u64) -> factory::Graph {
        serde_json::from_value(json!({"processors":[{"model":"armv8a","released":true,
            "registers":[["Pc",0x10000],["Pstate",pstate],
                [{"Arm64System":{"op0":3,"op1":6,"crn":1,"crm":1,"op2":0}},0x401],
                [{"Arm64System":{"op0":3,"op1":4,"crn":1,"crm":1,"op2":0}},0x80000000u64],
                [{"X":1},0x11000]],"mprofile":null,"rprofile":null}],
            "ram":[{"base":0x10000,"size":0x10000}],
            "mappings":[{"core":0,"address":0x10000,"physical":0x10000,"size":0x10000,"permissions":7}],
            "dma_mappings":[{"address":0x10000,"physical":0x10000,"size":0x10000,"permissions":3}],
            "peripherals":[{"core":0,"address":0xff90b000u64,"physical":0xff90b000u64,"size":0x1000}],
            "decoders":[],"instructions_per_tick":[1,1]})).unwrap()
    }

    fn open_with_execution_options(
        options: serde_json::Value,
    ) -> Result<fujimod_emulator_session::Session, String> {
        open_graph_with_execution_options(graph(), options)
    }

    fn open_graph_with_execution_options(
        graph: factory::Graph,
        options: serde_json::Value,
    ) -> Result<fujimod_emulator_session::Session, String> {
        let spec = specification();
        let definition: Definition = serde_json::from_value(spec.clone()).unwrap();
        let (session, _) = definition.open(
            graph,
            &BTreeMap::new(),
            RunEngine::Unicorn,
            Mode::Strict,
            json!({"devices": spec, "execution_options": options}),
        )?;
        Ok(session)
    }

    #[test]
    fn keep_device_records_requires_a_boolean() {
        for bad in [
            json!(null),
            json!(0),
            json!(1),
            json!("false"),
            json!([]),
            json!({}),
        ] {
            let error = open_with_execution_options(json!({"keep_device_records": bad}))
                .err()
                .unwrap();
            assert!(
                error.contains("keep_device_records") && error.contains("boolean"),
                "{error}"
            );
        }
    }

    #[test]
    fn execution_options_control_device_records_and_snapshot_import() {
        // Durable ARMv8-A state covers EL0 and EL1, so these boards start at EL1h.
        let open = |options| open_graph_with_execution_options(graph_at(0x3c5), options).unwrap();
        let kept = open(json!({}));
        let discarded = open(json!({"keep_device_records": false}));
        assert!(kept.board.device_records().is_ok());
        assert_eq!(
            discarded.board.device_records().unwrap_err(),
            "this board was created with keep_device_records = false: device records are not kept"
        );
        let state = discarded.board.complete_state().unwrap();
        assert_eq!(state.to_json()["records"], "not_kept");

        for (source, receiver) in [(&kept, &discarded), (&discarded, &kept)] {
            let bytes = source.checkpoint(None).unwrap().export().unwrap();
            let error = receiver.import_snapshot(&bytes).err().unwrap();
            assert!(error.contains("keep_device_records"), "{error}");
        }
    }

    #[test]
    fn execution_options_survive_definition_reopening() {
        for poll_loops in [false, true] {
            let session = open_with_execution_options(json!({
                "unicorn_workers": false, "poll_loops": poll_loops
            }))
            .unwrap();
            assert_eq!(session.board.poll_loops(), poll_loops);
            let declared = session.definition.clone();
            drop(session);
            let definition: Definition =
                serde_json::from_value(declared["devices"].clone()).unwrap();
            let (reopened, _) = definition
                .open(
                    graph(),
                    &BTreeMap::new(),
                    RunEngine::Unicorn,
                    Mode::Strict,
                    declared.clone(),
                )
                .unwrap();
            assert_eq!(reopened.board.poll_loops(), poll_loops);
            assert_eq!(
                reopened.definition["execution_options"],
                declared["execution_options"]
            );
        }
    }

    #[test]
    fn declared_xp5_graph_runs_at_el3_and_drives_physical_inputs() {
        let value = specification();
        let definition: Definition = serde_json::from_value(value.clone()).unwrap();
        let (mut session, inputs) = definition
            .open(
                graph(),
                &BTreeMap::new(),
                RunEngine::Unicorn,
                Mode::Strict,
                value,
            )
            .unwrap();
        let code: Vec<u8> = [0xd5384240u32, 0xb9000020, 0x14000000]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        session.board.write_physical(0x10000, &code).unwrap();
        inputs.gpio(&mut session, 0, 7, true).unwrap();
        assert!(
            inputs.gpio_level(0, 2).unwrap(),
            "released button idles high"
        );
        session
            .contact_input("menu_ok_button", None, false)
            .unwrap();
        assert_eq!(
            session
                .board
                .read_register(0, fujimod_emulator_cpu::Register::Pstate)
                .unwrap(),
            0x3cd
        );
        session.board.run_for_instructions(4, 100).unwrap();
        let mut actual = [0; 4];
        session.board.read_physical(0x11000, &mut actual).unwrap();
        assert_eq!(u32::from_le_bytes(actual), 12);
        assert!(inputs.gpio_level(0, 7).unwrap());
        inputs.gpio(&mut session, 0, 7, false).unwrap();
        assert!(!inputs.gpio_level(0, 7).unwrap());
    }

    #[test]
    fn a_card_change_drives_only_its_own_slots_detect_pad() {
        const SLOTS: [u64; 2] = [0xffd0_0000, 0xffd0_4000];
        let mut value = specification();
        // The second slot's pad is active high.
        for (base, port, pin, active_high) in [(SLOTS[0], 11, 12, false), (SLOTS[1], 9, 3, true)] {
            value["windows"].as_array_mut().unwrap().push(json!({
                "kind":"sdhci","base":base,"size":0x1e0,"options":{
                    "detect_gpio":{"port":port,"pin":pin,"active_high":active_high},
                    "controller":{"base":base,"protocol":"sdhc","transfer_ticks":4,
                        "clock_ticks":2,"rca":1,"ram_bytes":0x1_0000_0000u64}}}));
        }
        value["sd"] = SLOTS
            .map(|base| {
                json!({"base":base,"files":[],"present":true,"protected":false,"format":{
                    "sectors":0x80_0000,"max_dirty_sectors":65536,"partition_start":8192,
                    "sectors_per_cluster":64,"label":"CARD"}})
            })
            .into();
        let (mut session, inputs) = open(value).unwrap();
        let slots = SLOTS.map(|base| format!("{base:#x}"));
        let pads = |inputs: &Inputs| {
            [(11, 12), (9, 3)].map(|(port, pin)| inputs.gpio_level(port, pin).unwrap())
        };
        let others = |inputs: &Inputs| {
            (0..20)
                .map(|port| {
                    let own = match port {
                        11 => 1 << 12,
                        9 => 1 << 3,
                        _ => 0,
                    };
                    inputs.gpio_input_levels(port).unwrap() | own
                })
                .collect::<Vec<_>>()
        };
        let idle = others(&inputs);
        assert_eq!(pads(&inputs), [false, true]);
        // Taking a card out moves its pad, and only that one.
        session.card_contacts(&slots[0], false, false).unwrap();
        assert_eq!(pads(&inputs), [true, true]);
        let out = session.checkpoint(None).unwrap();
        // The lock switch is not on a pad.
        let medium = session.card_medium(&slots[0]).unwrap();
        session.insert_card(&slots[0], medium, true, true).unwrap();
        assert_eq!(pads(&inputs), [false, true]);
        assert_eq!(others(&inputs), idle);
        let medium = session.card_medium(&slots[1]).unwrap();
        session
            .insert_card(&slots[1], medium, false, false)
            .unwrap();
        assert_eq!(pads(&inputs), [false, false]);
        assert_eq!(others(&inputs), idle);
        // A saved state brings back the contact and the pad together.
        session.restore(&out).unwrap();
        assert_eq!(pads(&inputs), [true, true]);
        assert!(!session.card_state(&slots[0]).unwrap().present);
        assert!(session.card_state(&slots[1]).unwrap().present);
    }

    const DETECT_SLOTS: [(u64, u8, u8, bool); 2] =
        [(0xffd0_0000, 11, 12, false), (0xffd0_4000, 9, 3, true)];

    /// Two slots with their own detect pads, the second one active high.
    fn two_slots(present: [bool; 2]) -> serde_json::Value {
        let mut value = specification();
        value["sd"] = json!([]);
        for ((base, port, pin, active_high), present) in DETECT_SLOTS.into_iter().zip(present) {
            value["windows"].as_array_mut().unwrap().push(json!({
                "kind":"sdhci","base":base,"size":0x1e0,"options":{
                    "detect_gpio":{"port":port,"pin":pin,"active_high":active_high},
                    "controller":{"base":base,"protocol":"sdhc","transfer_ticks":4,
                        "clock_ticks":2,"rca":1,"ram_bytes":0x1_0000_0000u64}}}));
            value["sd"].as_array_mut().unwrap().push(json!({
                "base":base,"files":[],"present":present,"protected":false,"format":{
                    "sectors":0x80_0000,"max_dirty_sectors":65536,"partition_start":8192,
                    "sectors_per_cluster":64,"label":"CARD"}}));
        }
        value
    }

    /// A core at EL1, the level a portable state can hold.
    fn open_two_slots(present: [bool; 2]) -> (fujimod_emulator_session::Session, Inputs) {
        let (session, inputs) = open(two_slots(present)).unwrap();
        session
            .board
            .write_register(0, fujimod_emulator_cpu::Register::Pstate, 0x3c5)
            .unwrap();
        (session, inputs)
    }

    fn detect_pads(inputs: &Inputs) -> [bool; 2] {
        DETECT_SLOTS.map(|(_, port, pin, _)| {
            inputs
                .gpio_level(usize::from(port), usize::from(pin))
                .unwrap()
        })
    }

    /// The state an earlier build saved after a card change: it moved only the
    /// contacts, and the pads stayed as the board was built.
    fn saved_with_unmoved_pads(start: [bool; 2], change: [bool; 2]) -> Vec<u8> {
        let (session, inputs) = open_two_slots(start);
        let built = detect_pads(&inputs);
        for ((base, ..), present) in DETECT_SLOTS.into_iter().zip(change) {
            session.contacts[&format!("{base:#x}")].set(present, false);
        }
        assert_eq!(detect_pads(&inputs), built);
        session.checkpoint(None).unwrap().export().unwrap()
    }

    #[test]
    fn a_loaded_state_whose_card_was_taken_out_moves_its_detect_pad() {
        for (left, pads) in [
            ([false, true], [true, true]),
            ([true, false], [false, false]),
            ([false, false], [true, false]),
        ] {
            let saved = saved_with_unmoved_pads([true, true], left);
            let (mut session, inputs) = open_two_slots([true, true]);
            let point = session.import_snapshot(&saved).unwrap();
            session.restore(&point).unwrap();
            assert_eq!(detect_pads(&inputs), pads);
            for ((base, ..), present) in DETECT_SLOTS.into_iter().zip(left) {
                let state = session.card_state(&format!("{base:#x}")).unwrap();
                assert_eq!(state.present, present);
            }
        }
    }

    #[test]
    fn a_loaded_state_whose_card_was_put_in_moves_its_detect_pad() {
        let saved = saved_with_unmoved_pads([false, false], [true, false]);
        let (mut session, inputs) = open_two_slots([false, false]);
        assert_eq!(detect_pads(&inputs), [true, false]);
        let point = session.import_snapshot(&saved).unwrap();
        session.restore(&point).unwrap();
        assert_eq!(detect_pads(&inputs), [false, false]);
    }

    #[test]
    fn a_state_whose_pads_and_contacts_agree_is_unchanged_by_loading() {
        for change in [[true, false], [false, false], [false, true]] {
            let (mut source, inputs) = open_two_slots([true, false]);
            for ((base, ..), present) in DETECT_SLOTS.into_iter().zip(change) {
                source
                    .card_contacts(&format!("{base:#x}"), present, false)
                    .unwrap();
            }
            let pads = detect_pads(&inputs);
            let saved = source.checkpoint(None).unwrap().export().unwrap();
            let (mut session, inputs) = open_two_slots([true, false]);
            let point = session.import_snapshot(&saved).unwrap();
            session.restore(&point).unwrap();
            assert_eq!(detect_pads(&inputs), pads);
            assert!(session.checkpoint(None).unwrap().export().unwrap() == saved);
        }
    }

    #[test]
    fn a_keyframe_of_the_same_session_keeps_a_pad_the_host_set_by_hand() {
        let (mut session, inputs) = open_two_slots([true, true]);
        inputs.gpio(&mut session, 11, 12, true).unwrap();
        let keyframe = session.checkpoint(None).unwrap();
        inputs.gpio(&mut session, 11, 12, false).unwrap();
        session.restore(&keyframe).unwrap();
        assert_eq!(detect_pads(&inputs), [true, true]);
    }

    fn open(
        value: serde_json::Value,
    ) -> Result<(fujimod_emulator_session::Session, Inputs), String> {
        let definition: Definition =
            serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        definition.open(
            graph(),
            &BTreeMap::new(),
            RunEngine::Unicorn,
            Mode::Strict,
            value,
        )
    }

    #[test]
    fn a_body_without_declared_controls_refuses_inputs() {
        let mut none = specification();
        none.as_object_mut().unwrap().remove("controls");
        let (mut session, inputs) = open(none).unwrap();
        let error = inputs
            .key(&mut session, 0, crate::session::Key::Menu, true)
            .unwrap_err();
        assert!(error.contains("no physical controls"), "{error}");
        assert!(
            session
                .contact_input("menu_ok_button", None, false)
                .is_err()
        );
    }

    #[test]
    fn missing_storage_and_non_companion_processor_refuse_before_execution() {
        let mut value = specification();
        value["storage"] = json!("flash");
        let definition: Definition = serde_json::from_value(value.clone()).unwrap();
        assert!(
            definition
                .open(
                    graph(),
                    &BTreeMap::new(),
                    RunEngine::Unicorn,
                    Mode::Strict,
                    value
                )
                .err()
                .unwrap()
                .contains("Missing XP5 storage asset")
        );
        let mut value = specification();
        value["companion"] =
            json!({"processor":0,"request":1,"control":2,"reply":3,"status":4,"fault":5});
        let definition: Definition = serde_json::from_value(value.clone()).unwrap();
        assert!(
            definition
                .open(
                    graph(),
                    &BTreeMap::new(),
                    RunEngine::Unicorn,
                    Mode::Strict,
                    value
                )
                .err()
                .unwrap()
                .contains("M-profile processor")
        );
    }
}
