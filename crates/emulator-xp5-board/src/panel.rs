//! A body's ladder controls as switch-panel circuits, so hosts press, hold,
//! set and turn them through the session like every other body.
//!
//! Each wire becomes one circuit over every control that reads it. A case
//! lists the level the wire presents for one combination of held keys and
//! latched positions; a combination without a declared band has no case and
//! is refused. Rungs, contact sets and position bands come from the body's
//! [`crate::ladders::Options`]; the level a wire reads with nothing held comes
//! from the run.
use std::collections::BTreeMap;

use crate::{
    keys::Key,
    ladders::{CommandDial, Ladder, Options, PositionDial, StackedDial, Wire},
};
use fujimod_emulator_devices::parts::{
    pins::Pin,
    switch_panel::{Case, Circuit, Control, Signal, Spec},
};
use fujimod_emulator_session::contact_driver::{
    self, Actuator, ControlChoice, ControlInput, Interface, Pose,
};

/// Highest value a power-controller ladder register reads.
const REGISTER_MASK: u16 = 0x3ff;

/// The session nodes the panel drives.
pub struct Nodes {
    pub adc: String,
    pub gpio: String,
    /// The SPI controller node and attachment index of the power controller.
    pub power: (String, usize),
    /// The rear and front command dials' encoder nodes, for quadrature dials.
    pub rear_dial: Option<String>,
    pub front_dial: Option<String>,
    pub fn_dial: Option<String>,
}

/// Catalog identities and labels of the body's controls.
pub struct Names {
    pub keys: BTreeMap<Key, (String, String)>,
    /// Latched dials and switches by model name.
    pub positions: BTreeMap<String, (String, String)>,
    /// The shutter button and its half- and full-press pads.
    pub shutter: Option<((String, String), [Pin; 2])>,
    /// The eye sensor control and the control bus node and target address of its proximity
    /// sensor.
    pub eye_sensor: Option<((String, String), (String, u8))>,
    /// The touch screen control and its panel: the control bus node that carries the touch
    /// controller, and the panel's width and height.
    pub touch_screen: Option<((String, String), (String, u16, u16))>,
    /// The mounted lens's aperture ring, when the catalog binds its positions.
    pub lens_aperture_ring: Option<LensRing>,
    pub rear_dial: Option<(String, String)>,
    pub front_dial: Option<(String, String)>,
    pub fn_dial: Option<(String, String)>,
}

/// A ring control whose positions set the mounted lens's aperture ring.
pub struct LensRing {
    pub id: String,
    pub label: String,
    /// Each position and the F-number in tenths it sets (`0` is A).
    pub positions: Vec<(String, u16)>,
    /// The session node whose device carries the mounted lens; `connect`
    /// resolves it, and the panel has no ring without one.
    pub node: Option<String>,
}

/// What a running session reads to start the panel.
pub struct Idle<'a> {
    /// The ADC's current samples.
    pub adc: &'a [u16],
    /// The power controller's current value of a register.
    pub register: &'a dyn Fn(u8) -> Result<u16, String>,
    /// The level a GPIO input pad currently presents.
    pub gpio: &'a dyn Fn(Pin) -> Result<bool, String>,
}

pub use fujimod_emulator_session::inputs::Panel;

const RELEASED: &str = "released";
const PRESSED: &str = "pressed";

fn named(names: &BTreeMap<Key, (String, String)>, key: Key) -> Result<&(String, String), String> {
    names
        .get(&key)
        .ok_or_else(|| format!("{key:?} has no catalog control"))
}

fn button(id: &str, label: &str) -> Control {
    Control {
        id: id.into(),
        label: label.into(),
        kind: "button".into(),
        positions: vec![RELEASED.into(), PRESSED.into()],
        initial: RELEASED.into(),
        unavailable: None,
    }
}

/// The value a ladder reads for the held keys while its dial is at `position`.
fn level(ladder: &Ladder, held: &[Key], dial: Option<&DialPosition>, idle: u16) -> Option<u16> {
    if held.is_empty() {
        return Some(dial.map_or(idle, |p| p.sample));
    }
    let contact = dial.filter(|p| p.contact).map(|p| p.label.as_str());
    if contact.is_none() && held.len() == 1 {
        return ladder
            .rungs
            .iter()
            .find(|r| r.key == held[0])
            .map(|r| r.sample);
    }
    ladder
        .sets
        .iter()
        .find(|set| {
            set.position.as_deref() == contact
                && set.keys.len() == held.len()
                && set.keys.iter().all(|k| held.contains(k))
        })
        .map(|set| set.sample)
}

struct DialPosition {
    label: String,
    sample: u16,
    contact: bool,
}

fn dial_positions(dial: &PositionDial) -> Vec<DialPosition> {
    dial.positions
        .iter()
        .map(|p| DialPosition {
            label: p.label.clone(),
            sample: p.sample,
            contact: p.contact,
        })
        .collect()
}

fn dial_control(dial: &PositionDial, names: &Names, idle: u16) -> Result<Control, String> {
    let (id, label) = names
        .positions
        .get(&dial.name)
        .ok_or_else(|| format!("dial {} has no catalog control", dial.name))?;
    let initial = dial
        .positions
        .iter()
        .find(|p| (p.band_low..=p.band_high).contains(&idle))
        .ok_or_else(|| format!("{id} reads {idle}, outside every position"))?;
    Ok(Control {
        id: id.clone(),
        label: label.clone(),
        kind: "dial".into(),
        positions: dial.positions.iter().map(|p| p.label.clone()).collect(),
        initial: initial.label.clone(),
        unavailable: None,
    })
}

/// One wire's circuit: every key on it and the dial sharing it.
fn ladder_circuit(
    ladder: &Ladder,
    options: &Options,
    names: &Names,
    nodes: &Nodes,
    idle: &Idle<'_>,
    controls: &mut Vec<Control>,
) -> Result<Circuit, String> {
    let mut keys: Vec<Key> = ladder.rungs.iter().map(|r| r.key).collect();
    let coupled: Vec<_> = options
        .coupled_contacts
        .iter()
        .copied()
        .filter(|(_, contact)| keys.contains(contact))
        .collect();
    for &(key, _) in &coupled {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let (dial, released, signal): (Option<&PositionDial>, u16, Box<dyn Fn(u16) -> Signal>) =
        match ladder.wire {
            Wire::Adc { channel } => {
                let idle = *idle
                    .adc
                    .get(usize::from(channel))
                    .ok_or_else(|| format!("the ADC has no channel {channel}"))?;
                let node = nodes.adc.clone();
                (
                    options.dials.iter().find(|d| d.channel == channel),
                    idle,
                    Box::new(move |value| Signal::Analog {
                        node: node.clone(),
                        channel: usize::from(channel),
                        value,
                    }),
                )
            }
            Wire::PowerControllerRegister { register, released } => {
                let (node, route) = nodes.power.clone();
                (
                    None,
                    released,
                    Box::new(move |value| Signal::SerialStatus {
                        node: node.clone(),
                        route,
                        register,
                        mask: REGISTER_MASK,
                        value,
                    }),
                )
            }
        };
    let mut ids = Vec::new();
    for (index, &key) in keys.iter().enumerate() {
        let (id, label) = named(&names.keys, key)?;
        if index < ladder.rungs.len() {
            controls.push(button(id, label));
        }
        ids.push(id.clone());
    }
    let positions = match dial {
        Some(dial) => {
            controls.push(dial_control(dial, names, released)?);
            ids.push(controls.last().unwrap().id.clone());
            dial_positions(dial).into_iter().map(Some).collect()
        }
        None => vec![None],
    };
    if keys.len() > 12 {
        return Err("a ladder with more than 12 keys has too many contact combinations".into());
    }
    let mut cases = Vec::new();
    for position in &positions {
        for held_mask in 0u32..1 << keys.len() {
            let held: Vec<Key> = (0..keys.len())
                .filter(|i| held_mask & (1 << i) != 0)
                .map(|i| keys[i])
                .collect();
            let contacts: Vec<Key> = ladder
                .rungs
                .iter()
                .map(|rung| rung.key)
                .filter(|key| {
                    held.contains(key)
                        || coupled
                            .iter()
                            .any(|(held_key, contact)| contact == key && held.contains(held_key))
                })
                .collect();
            let Some(value) = level(ladder, &contacts, position.as_ref(), released) else {
                continue;
            };
            let mut pose: Vec<String> = (0..keys.len())
                .map(|i| {
                    if held_mask & (1 << i) != 0 {
                        PRESSED
                    } else {
                        RELEASED
                    }
                    .into()
                })
                .collect();
            if let Some(position) = position {
                pose.push(position.label.clone());
            }
            cases.push(Case {
                positions: pose,
                signals: vec![signal(value)],
            });
        }
    }
    Ok(Circuit {
        controls: ids,
        cases,
    })
}

/// The circuit of two dials on one shaft: every pair of positions sets both wires.
fn stacked_circuit(
    stack: &StackedDial,
    options: &Options,
    names: &Names,
    nodes: &Nodes,
    idle: &Idle<'_>,
    controls: &mut Vec<Control>,
) -> Result<Circuit, String> {
    let find = |name: &str| -> Result<(&PositionDial, u16), String> {
        let dial = options
            .dials
            .iter()
            .find(|dial| dial.name == name)
            .ok_or_else(|| format!("dial {name} is not declared"))?;
        let sample = *idle
            .adc
            .get(usize::from(dial.channel))
            .ok_or_else(|| format!("the ADC has no channel {}", dial.channel))?;
        Ok((dial, sample))
    };
    let (base, base_sample) = find(&stack.base)?;
    let (dial, dial_sample) = find(&stack.dial)?;
    let base_control = dial_control(base, names, base_sample)?;
    let mut control = dial_control(dial, names, dial_sample)?;
    let count = dial.positions.len();
    // `dial_control` names the band the wire reads; the position is that band turned on by the
    // base's steps.
    let start = |control: &Control| {
        control
            .positions
            .iter()
            .position(|label| *label == control.initial)
            .unwrap()
    };
    control.initial = dial.positions[(start(&control) + stack.steps[start(&base_control)]) % count]
        .label
        .clone();
    let reads = |dial: &PositionDial, band: usize| Signal::Analog {
        node: nodes.adc.clone(),
        channel: usize::from(dial.channel),
        value: dial.positions[band].sample,
    };
    let mut cases = Vec::new();
    for (at, base_position) in base.positions.iter().enumerate() {
        for (turned, position) in dial.positions.iter().enumerate() {
            cases.push(Case {
                positions: vec![base_position.label.clone(), position.label.clone()],
                signals: vec![
                    reads(base, at),
                    reads(dial, (turned + count - stack.steps[at]) % count),
                ],
            });
        }
    }
    let circuit = Circuit {
        controls: vec![base_control.id.clone(), control.id.clone()],
        cases,
    };
    controls.extend([base_control, control]);
    Ok(circuit)
}

/// Compile the body's ladder controls for a session with `nodes`, starting
/// from the levels the run reads in `idle`.
pub fn compile(
    options: &Options,
    names: &Names,
    nodes: &Nodes,
    idle: &Idle<'_>,
    ticks_per_second: u64,
) -> Result<Panel, String> {
    let mut controls = Vec::new();
    let mut circuits = Vec::new();
    for ladder in &options.ladders {
        circuits.push(ladder_circuit(
            ladder,
            options,
            names,
            nodes,
            idle,
            &mut controls,
        )?);
    }
    for dial in &options.dials {
        if options.ladders.iter().any(|l| {
            l.wire
                == Wire::Adc {
                    channel: dial.channel,
                }
        }) || options
            .stacked_dials
            .iter()
            .any(|stack| [&stack.dial, &stack.base].contains(&&dial.name))
        {
            continue;
        }
        let sample = *idle
            .adc
            .get(usize::from(dial.channel))
            .ok_or_else(|| format!("the ADC has no channel {}", dial.channel))?;
        let control = dial_control(dial, names, sample)?;
        circuits.push(Circuit {
            controls: vec![control.id.clone()],
            cases: dial
                .positions
                .iter()
                .map(|p| Case {
                    positions: vec![p.label.clone()],
                    signals: vec![Signal::Analog {
                        node: nodes.adc.clone(),
                        channel: usize::from(dial.channel),
                        value: p.sample,
                    }],
                })
                .collect(),
        });
        controls.push(control);
    }
    for stack in &options.stacked_dials {
        circuits.push(stacked_circuit(
            stack,
            options,
            names,
            nodes,
            idle,
            &mut controls,
        )?);
    }
    for dial in &options.coded_dials {
        let (id, label) = names
            .positions
            .get(&dial.name)
            .ok_or_else(|| format!("dial {} has no catalog control", dial.name))?;
        let initial = dial
            .position_at(idle.adc)
            .ok_or_else(|| format!("{id} reads no position on ADC channels {:?}", dial.channels))?;
        controls.push(Control {
            id: id.clone(),
            label: label.clone(),
            kind: "dial".into(),
            positions: dial.positions.iter().map(|p| p.label.clone()).collect(),
            initial: initial.label.clone(),
            unavailable: None,
        });
        circuits.push(Circuit {
            controls: vec![id.clone()],
            cases: dial
                .positions
                .iter()
                .map(|p| Case {
                    positions: vec![p.label.clone()],
                    signals: dial
                        .channels
                        .iter()
                        .zip(&p.levels)
                        .map(|(&channel, &high)| Signal::Analog {
                            node: nodes.adc.clone(),
                            channel: usize::from(channel),
                            value: if high { dial.high } else { dial.low },
                        })
                        .collect(),
                })
                .collect(),
        });
    }
    for selector in &options.analog_selectors {
        let (id, label) = names
            .positions
            .get(&selector.name)
            .ok_or_else(|| format!("selector {} has no catalog control", selector.name))?;
        let samples: Vec<_> = selector
            .channels
            .iter()
            .map(|&channel| {
                idle.adc
                    .get(usize::from(channel))
                    .copied()
                    .ok_or_else(|| format!("missing ADC {channel} for {}", selector.name))
            })
            .collect::<Result<_, _>>()?;
        let initial = selector
            .positions
            .iter()
            .find(|position| position.samples == samples)
            .ok_or_else(|| {
                format!(
                    "{} has no position for initial samples {samples:?}",
                    selector.name
                )
            })?;
        controls.push(Control {
            id: id.clone(),
            label: label.clone(),
            kind: "switch".into(),
            positions: selector.positions.iter().map(|p| p.label.clone()).collect(),
            initial: initial.label.clone(),
            unavailable: None,
        });
        circuits.push(Circuit {
            controls: vec![id.clone()],
            cases: selector
                .positions
                .iter()
                .map(|position| Case {
                    positions: vec![position.label.clone()],
                    signals: selector
                        .channels
                        .iter()
                        .zip(&position.samples)
                        .map(|(&channel, &value)| Signal::Analog {
                            node: nodes.adc.clone(),
                            channel: usize::from(channel),
                            value,
                        })
                        .collect(),
                })
                .collect(),
        });
    }
    for switch in &options.switches {
        let (id, label) = names
            .positions
            .get(&switch.name)
            .ok_or_else(|| format!("switch {} has no catalog control", switch.name))?;
        let bit = 1u16 << switch.bit;
        let set = (idle.register)(switch.register)? & bit != 0;
        let (node, route) = nodes.power.clone();
        controls.push(Control {
            id: id.clone(),
            label: label.clone(),
            kind: "switch".into(),
            positions: vec![switch.clear.clone(), switch.set.clone()],
            initial: if set {
                switch.set.clone()
            } else {
                switch.clear.clone()
            },
            unavailable: None,
        });
        circuits.push(Circuit {
            controls: vec![id.clone()],
            cases: [(&switch.clear, 0), (&switch.set, bit)]
                .into_iter()
                .map(|(position, value)| Case {
                    positions: vec![position.clone()],
                    signals: vec![Signal::SerialStatus {
                        node: node.clone(),
                        route,
                        register: switch.register,
                        mask: bit,
                        value,
                    }],
                })
                .collect(),
        });
    }
    let gpio = |pin: Pin, high: bool| Signal::Gpio {
        node: nodes.gpio.clone(),
        pin,
        high,
    };
    for key in &options.gpio_keys {
        let (id, label) = named(&names.keys, key.key)?;
        controls.push(button(id, label));
        // Keys that also close this pad (coupled contacts): the pad is active while any of the
        // circuit's keys is held.
        let mut ids = vec![id.clone()];
        for &(source, _) in options
            .coupled_contacts
            .iter()
            .filter(|(_, contact)| *contact == key.key)
        {
            ids.push(named(&names.keys, source)?.0.clone());
        }
        let cases = (0u32..1 << ids.len())
            .map(|held| Case {
                positions: (0..ids.len())
                    .map(|i| {
                        if held & (1 << i) != 0 {
                            PRESSED
                        } else {
                            RELEASED
                        }
                        .into()
                    })
                    .collect(),
                signals: vec![gpio(
                    key.pin,
                    if held != 0 {
                        key.active_high
                    } else {
                        !key.active_high
                    },
                )],
            })
            .collect();
        circuits.push(Circuit {
            controls: ids,
            cases,
        });
    }
    for switch in &options.gpio_switches {
        let (id, label) = names
            .positions
            .get(&switch.name)
            .ok_or_else(|| format!("switch {} has no catalog control", switch.name))?;
        controls.push(Control {
            id: id.clone(),
            label: label.clone(),
            kind: "dial".into(),
            positions: vec![switch.low.clone(), switch.high.clone()],
            initial: switch.initial.clone(),
            unavailable: None,
        });
        circuits.push(Circuit {
            controls: vec![id.clone()],
            cases: [(false, &switch.low), (true, &switch.high)]
                .into_iter()
                .map(|(level, position)| Case {
                    positions: vec![position.clone()],
                    signals: vec![gpio(switch.pin, level)],
                })
                .collect(),
        });
    }
    if let Some(((id, label), [half, full])) = &names.shutter {
        controls.push(Control {
            id: id.clone(),
            label: label.clone(),
            kind: "shutter".into(),
            positions: vec![RELEASED.into(), "half".into(), "full".into()],
            initial: RELEASED.into(),
            unavailable: None,
        });
        circuits.push(Circuit {
            controls: vec![id.clone()],
            cases: [
                (RELEASED, true, true),
                ("half", false, true),
                ("full", false, false),
            ]
            .into_iter()
            .map(|(position, half_high, full_high)| Case {
                positions: vec![position.into()],
                signals: vec![gpio(*half, half_high), gpio(*full, full_high)],
            })
            .collect(),
        });
    }
    if let Some(((id, label), (bus, address))) = &names.eye_sensor {
        controls.push(Control {
            id: id.clone(),
            label: label.clone(),
            kind: "switch".into(),
            positions: vec!["away".into(), "near".into()],
            initial: "away".into(),
            unavailable: None,
        });
        circuits.push(Circuit {
            controls: vec![id.clone()],
            // Simulate the endpoints of the 10-bit proximity ADC range.
            // The firmware programs its own thresholds on the attached part.
            cases: [("away", 0), ("near", 1023)]
                .into_iter()
                .map(|(position, sample)| Case {
                    positions: vec![position.into()],
                    signals: vec![Signal::Proximity {
                        node: bus.clone(),
                        address: *address,
                        sample,
                    }],
                })
                .collect(),
        });
    }
    if let Some(LensRing {
        id,
        label,
        positions,
        node: Some(node),
    }) = &names.lens_aperture_ring
    {
        // The ring starts at A, as the lens model powers on.
        let initial = positions
            .iter()
            .find(|(_, f_tenths)| *f_tenths == 0)
            .ok_or_else(|| format!("{id} has no A position"))?;
        controls.push(Control {
            id: id.clone(),
            label: label.clone(),
            kind: "ring".into(),
            positions: positions.iter().map(|(p, _)| p.clone()).collect(),
            initial: initial.0.clone(),
            unavailable: None,
        });
        circuits.push(Circuit {
            controls: vec![id.clone()],
            cases: positions
                .iter()
                .map(|(position, f_tenths)| Case {
                    positions: vec![position.clone()],
                    signals: vec![Signal::LensApertureRing {
                        node: node.clone(),
                        value: *f_tenths,
                    }],
                })
                .collect(),
        });
    }
    // Firmware scanner records are not located for these controls, so a
    // press holds for a few key scans instead of waiting for an acknowledgment.
    let hold_ticks = (ticks_per_second / 10).max(1);
    let mut catalog = Vec::new();
    let mut actuators = Vec::new();
    for control in &controls {
        let momentary = matches!(control.kind.as_str(), "button" | "shutter");
        catalog.push(ControlInput {
            id: control.id.clone(),
            label: control.label.clone(),
            kind: control.kind.clone(),
            supported: true,
            unavailable: None,
            positions: (!momentary).then(|| {
                control
                    .positions
                    .iter()
                    .map(|p| ControlChoice {
                        id: p.clone(),
                        label: p.clone(),
                    })
                    .collect()
            }),
            initial: (!momentary).then(|| control.initial.clone()),
            power_on_position: None,
            relative: None,
            width: None,
            height: None,
            stages: (control.kind == "shutter").then(|| {
                control.positions[1..]
                    .iter()
                    .map(|p| ControlChoice {
                        id: p.clone(),
                        label: p.clone(),
                    })
                    .collect()
            }),
        });
        actuators.push(Actuator {
            id: control.id.clone(),
            momentary,
            states: control
                .positions
                .iter()
                .map(|p| Pose {
                    position: p.clone(),
                    ready: Vec::new(),
                    expected: Vec::new(),
                    hold_ticks: if momentary { hold_ticks } else { 0 },
                })
                .collect(),
        });
    }
    let mut interfaces = Vec::new();
    let mut rotary = |names: &Option<(String, String)>,
                      node: Option<&String>,
                      edges_per_step: i32|
     -> Result<(), String> {
        let (Some((id, label)), Some(node)) = (names, node) else {
            return Ok(());
        };
        catalog.push(ControlInput {
            id: id.clone(),
            label: label.clone(),
            kind: "rotary".into(),
            supported: true,
            unavailable: None,
            positions: None,
            initial: None,
            power_on_position: None,
            relative: Some(true),
            width: None,
            height: None,
            stages: None,
        });
        interfaces.push(Interface::Rotary {
            id: id.clone(),
            node: node.clone(),
            edges_per_step,
        });
        Ok(())
    };
    match &options.rear_dial {
        Some(CommandDial::Counting(dial)) => {
            rotary(&names.rear_dial, Some(&nodes.power.0), 1)?;
            // The front dial shares the register: its detents arrive as
            // multiples of FRONT_EDGES so the controller can tell them apart.
            if dial.front_high_nibble {
                rotary(
                    &names.front_dial,
                    Some(&nodes.power.0),
                    crate::board::serial::FRONT_EDGES,
                )?;
            }
        }
        Some(CommandDial::Quadrature(dial)) => rotary(
            &names.rear_dial,
            nodes.rear_dial.as_ref(),
            dial.edges_per_step,
        )?,
        None => {}
    }
    if let Some(dial) = &options.front_dial {
        rotary(
            &names.front_dial,
            nodes.front_dial.as_ref(),
            dial.edges_per_step,
        )?;
    }
    if let Some(dial) = &options.fn_dial {
        rotary(&names.fn_dial, nodes.fn_dial.as_ref(), dial.edges_per_step)?;
    }
    if let Some(((id, label), (node, width, height))) = &names.touch_screen {
        catalog.push(ControlInput {
            id: id.clone(),
            label: label.clone(),
            kind: "touch".into(),
            supported: true,
            unavailable: None,
            positions: None,
            initial: None,
            power_on_position: None,
            relative: None,
            width: Some(*width),
            height: Some(*height),
            stages: None,
        });
        interfaces.push(Interface::Touch {
            id: id.clone(),
            node: node.clone(),
            width: *width,
            height: *height,
            offsets: [0, 0],
        });
    }
    Ok(Panel {
        wiring: Spec { controls, circuits },
        confirmation: contact_driver::Spec {
            poll_ticks: (ticks_per_second / 1000).max(1),
            max_phase_ticks: ticks_per_second * 3,
            catalog,
            actuators,
            interfaces,
        },
    })
}

/// Connect the body's ladder controls to an opened XP5 session: compile the
/// panel from the run's current levels, install it and its input driver, and
/// send `inputs`' key edges and positions to it.
pub fn connect(
    session: &mut fujimod_emulator_session::Session,
    inputs: &mut crate::session::Inputs,
    options: Options,
    mut names: Names,
    gpio: String,
    ticks_per_second: u64,
) -> Result<(), String> {
    use fujimod_emulator_devices::capability::ProximityInput;
    use fujimod_emulator_xp5_io::spi::Spi;

    // The eye control needs proximity input on the sensor's bus target, which only a sensor
    // with a wired interrupt offers; without one the body keeps a fixed empty finder.
    if let Some((_, (bus, address))) = &names.eye_sensor {
        let wired = session.nodes.get(bus).is_some_and(|&node| {
            session
                .board
                .inspect_capability::<dyn ProximityInput, _>(node, |input| {
                    input.admit_sample(*address, 0)
                })
                .is_ok()
        });
        if !wired {
            names.eye_sensor = None;
        }
    }
    // The aperture ring belongs to the lens mount's device.
    if let Some(ring) = &mut names.lens_aperture_ring {
        use fujimod_emulator_devices::capability::LensApertureRing;
        let mut mounts = session.nodes.iter().filter(|&(_, &node)| {
            session
                .board
                .inspect_capability::<dyn LensApertureRing, _>(node, |ring| ring.aperture_ring())
                .is_ok()
        });
        ring.node = mounts.next().map(|(name, _)| name.clone());
        if mounts.next().is_some() {
            return Err("more than one XP5 lens mount offers an aperture ring".into());
        }
    }
    let adc = format!("{:#x}", fujimod_emulator_xp5_io::adc::BASE);
    let mut power: Option<(usize, String, usize)> = None;
    for (name, &id) in &session.nodes {
        if let Ok(Some(route)) = session
            .board
            .with_device::<Spi, _>(id, |spi| spi.part_route("power-controller"))
        {
            match &power {
                Some((other, ..)) if *other != id => {
                    return Err("more than one XP5 power controller is attached".into());
                }
                Some(_) => {}
                None => power = Some((id, name.clone(), route)),
            }
        }
    }
    let (_, node, route) =
        power.ok_or("the XP5 board has no power controller for its ladder controls")?;
    let power = (node, route);
    let nodes = Nodes {
        adc: adc.clone(),
        gpio,
        power,
        rear_dial: matches!(options.rear_dial, Some(CommandDial::Quadrature(_)))
            .then(|| crate::boot::REAR_DIAL_NODE.to_owned()),
        front_dial: options
            .front_dial
            .is_some()
            .then(|| crate::boot::FRONT_DIAL_NODE.to_owned()),
        fn_dial: options
            .fn_dial
            .is_some()
            .then(|| crate::boot::FN_DIAL_NODE.to_owned()),
    };
    let samples = session.adc_samples(&adc)?;
    let spi = session.node(&nodes.power.0)?;
    let route = nodes.power.1;
    let board = &session.board;
    let register = |register: u8| -> Result<u16, String> {
        board.inspect_capability::<dyn fujimod_emulator_devices::capability::SerialStatus, _>(
            spi,
            |serial| serial.status_value(route, register),
        )
    };
    let panel = compile(
        &options,
        &names,
        &nodes,
        &Idle {
            adc: &samples,
            register: &register,
            gpio: &|pin| inputs.gpio_level(usize::from(pin.port), usize::from(pin.pin)),
        },
        ticks_per_second,
    )?;
    session.install_panel(panel)?;
    inputs.use_panel(crate::session::PanelInputs {
        options,
        names,
        ticks_per_second,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_catalog_resolution::ResolvedConfiguration;
    use fujimod_emulator_devices::parts::switch_panel::SwitchPanel;

    fn xt5() -> Panel {
        let resolved = ResolvedConfiguration::bundled("xt5-431").unwrap();
        let options = crate::ladder_controls::ladders(&resolved).unwrap().unwrap();
        let names = crate::ladder_controls::panel_names(&resolved).unwrap();
        // The run's idle ADC levels: every dial at its stock position, every ladder released.
        let mut adc = vec![4095u16; 15];
        adc[3] = 3500;
        adc[7] = 2200;
        adc[12] = 4050;
        adc[13] = 4000;
        let nodes = Nodes {
            adc: "adc".into(),
            gpio: "gpio".into(),
            power: ("spi".into(), 2),
            rear_dial: None,
            front_dial: Some("front-dial".into()),
            fn_dial: None,
        };
        compile(
            &options,
            &names,
            &nodes,
            &Idle {
                adc: &adc,
                register: &|_| Ok(0),
                gpio: &|_| Ok(true),
            },
            1_000_000_000,
        )
        .unwrap()
    }

    fn xh2s(adc3: u16) -> Panel {
        let mut resolved = ResolvedConfiguration::bundled("xh2s-730").unwrap();
        // The mode-dial level is a run input: pose the run at `adc3`, as a Movie start does.
        let Some(fujimod_catalog_configuration::RunInputs::Xp5(inputs)) = resolved.inputs.as_mut()
        else {
            panic!("the X-H2S run has XP5 inputs");
        };
        for block in &mut inputs.blocks {
            if let fujimod_catalog_configuration::application::ApplicationBlockInput::Adc {
                samples,
                ..
            } = block
            {
                samples[3] = adc3;
            }
        }
        let options = crate::ladder_controls::ladders(&resolved).unwrap().unwrap();
        let names = crate::ladder_controls::panel_names(&resolved).unwrap();
        let mut adc = [4095; 15];
        adc[3] = adc3;
        let nodes = Nodes {
            adc: "adc".into(),
            gpio: "gpio".into(),
            power: ("spi".into(), 0),
            rear_dial: Some("rear-dial".into()),
            front_dial: Some("front-dial".into()),
            fn_dial: None,
        };
        compile(
            &options,
            &names,
            &nodes,
            &Idle {
                adc: &adc,
                register: &|_| Ok(0),
                gpio: &|_| Ok(true),
            },
            1_000_000_000,
        )
        .unwrap()
    }

    fn analog(channel: usize, value: u16) -> Signal {
        Signal::Analog {
            node: "adc".into(),
            channel,
            value,
        }
    }

    #[test]
    fn xh2s_buttons_use_catalog_ladders_and_the_record_pad() {
        let switches = SwitchPanel::new(xh2s(3774).wiring).unwrap();
        for (id, channel, sample) in [
            ("menu_ok_button", 6, 391),
            ("disp_back_button", 6, 2869),
            ("quick_menu_button", 6, 3439),
            ("ael_button", 6, 2230),
            ("playback_button", 5, 3439),
            ("af_on_button", 11, 2869),
            ("fn1_button", 12, 2869),
            ("fn2_button", 12, 2230),
            ("fn3_button", 11, 2230),
            ("wb_button", 12, 3439),
            ("secondary_monitor_backlight_button", 5, 391),
        ] {
            let pressed = switches.transition(id, "pressed").unwrap();
            assert!(
                pressed
                    .signals()
                    .unwrap()
                    .contains(&analog(channel, sample)),
                "{id}"
            );
            let released = pressed.transition(id, "released").unwrap();
            assert!(
                released.signals().unwrap().contains(&analog(channel, 4095)),
                "{id}"
            );
        }
        let record_pad = |high| Signal::Gpio {
            node: "gpio".into(),
            pin: Pin { port: 0, pin: 13 },
            high,
        };
        let pressed = switches
            .transition("movie_recording_button", "pressed")
            .unwrap();
        assert!(pressed.signals().unwrap().contains(&record_pad(false)));
        assert!(switches.signals().unwrap().contains(&record_pad(true)));
    }

    #[test]
    fn gfx100ii_shutter_stages_drive_both_active_low_contacts() {
        let resolved = ResolvedConfiguration::bundled("gfx100ii-251").unwrap();
        let options = crate::ladder_controls::ladders(&resolved).unwrap().unwrap();
        let names = crate::ladder_controls::panel_names(&resolved).unwrap();
        let nodes = Nodes {
            adc: "adc".into(),
            gpio: "gpio".into(),
            power: ("spi".into(), 0),
            rear_dial: None,
            front_dial: None,
            fn_dial: None,
        };
        let panel = compile(
            &options,
            &names,
            &nodes,
            &Idle {
                adc: &[4095; 15],
                register: &|_| Ok(0),
                gpio: &|_| Ok(true),
            },
            1_000_000_000,
        )
        .unwrap();
        let mut shutter = SwitchPanel::new(panel.wiring).unwrap();
        for (position, levels) in [
            ("released", [true, true]),
            ("half", [false, true]),
            ("full", [false, false]),
            ("half", [false, true]),
            ("released", [true, true]),
        ] {
            shutter = shutter.transition("shutter_button", position).unwrap();
            let signals = shutter.signals().unwrap();
            for (pin, high) in (0..2).zip(levels) {
                assert!(
                    signals.contains(&Signal::Gpio {
                        node: "gpio".into(),
                        pin: Pin { port: 0, pin },
                        high,
                    }),
                    "{position}: GPIO 0.{pin}"
                );
            }
        }
    }

    #[test]
    fn xh2s_iso_and_shutter_drive_the_active_low_contacts() {
        let switches = SwitchPanel::new(xh2s(3774).wiring).unwrap();
        let gpio = |pin, high| Signal::Gpio {
            node: "gpio".into(),
            pin: Pin { port: 0, pin },
            high,
        };
        let iso = switches.transition("iso_button", "pressed").unwrap();
        assert!(iso.signals().unwrap().contains(&gpio(14, false)));
        let released = iso.transition("iso_button", "released").unwrap();
        assert!(released.signals().unwrap().contains(&gpio(14, true)));
        let mut shutter = released;
        for (position, half_high, full_high) in [
            ("half", false, true),
            ("full", false, false),
            ("released", true, true),
        ] {
            shutter = shutter.transition("shutter_button", position).unwrap();
            let signals = shutter.signals().unwrap();
            assert!(signals.contains(&gpio(0, half_high)), "{position}");
            assert!(signals.contains(&gpio(1, full_high)), "{position}");
        }
    }

    #[test]
    fn xh2s_stick_closes_two_wires_until_released() {
        let switches = SwitchPanel::new(xh2s(3774).wiring).unwrap();
        for (direction, sample) in [
            ("up", 1568),
            ("down", 3380),
            ("left", 2823),
            ("right", 2074),
            ("up_left", 1339),
            ("up_right", 665),
            ("down_left", 2412),
            ("down_right", 1809),
        ] {
            let id = format!("focus_stick.{direction}");
            let tilting = switches.transition(&id, "pressed").unwrap();
            let levels = tilting.signals().unwrap();
            assert!(
                levels.contains(&analog(11, 3439)) && levels.contains(&analog(14, sample)),
                "{id}"
            );
            assert!(tilting.transition("af_on_button", "pressed").is_err());
            let centered = tilting.transition(&id, "released").unwrap();
            let levels = centered.signals().unwrap();
            assert!(
                levels.contains(&analog(11, 4095)) && levels.contains(&analog(14, 4095)),
                "{id}"
            );
        }
        let push = switches.transition("focus_stick", "pressed").unwrap();
        let levels = push.signals().unwrap();
        assert!(levels.contains(&analog(11, 3439)) && levels.contains(&analog(14, 4095)));
        let tilting = push.transition("focus_stick.up", "pressed").unwrap();
        let still_tilting = tilting.transition("focus_stick", "released").unwrap();
        assert!(still_tilting.signals().unwrap().contains(&analog(11, 3439)));
    }

    #[test]
    fn xh2s_mode_dial_latches_all_catalog_positions() {
        let switches = SwitchPanel::new(xh2s(3774).wiring).unwrap();
        assert_eq!(switches.positions()["mode_dial"], "F");
        assert!(switches.signals().unwrap().contains(&analog(3, 3774)));
        for (position, sample) in [
            ("P", 281),
            ("S", 615),
            ("A", 920),
            ("M", 1223),
            ("C1", 1526),
            ("C2", 1829),
            ("C3", 2135),
            ("C4", 2445),
            ("C5", 2759),
            ("C6", 3081),
            ("C7", 3410),
            ("F", 3774),
            ("FILTER", 4008),
        ] {
            let dial = switches.transition("mode_dial", position).unwrap();
            assert!(
                dial.signals().unwrap().contains(&analog(3, sample)),
                "{position}"
            );
            let menu = dial.transition("menu_ok_button", "pressed").unwrap();
            assert!(
                menu.signals().unwrap().contains(&analog(3, sample)),
                "{position}"
            );
        }
        assert!(switches.transition("mode_dial", "C8").is_err());
    }

    #[test]
    fn xh2s_dial_steps_match_the_stock_decoder() {
        let panel = xh2s(3774);
        let dials: Vec<_> = panel
            .confirmation
            .interfaces
            .iter()
            .map(|interface| match interface {
                Interface::Rotary {
                    id,
                    node,
                    edges_per_step,
                } => (id.as_str(), node.as_str(), *edges_per_step),
                _ => panic!("only command dials are interfaces"),
            })
            .collect();
        assert_eq!(
            dials,
            [
                ("rear_command_dial", "rear-dial", 4),
                ("front_command_dial", "front-dial", -1),
            ]
        );
    }

    #[test]
    fn xm5_aperture_ring_positions_set_the_mounted_lens_ring() {
        let resolved = ResolvedConfiguration::bundled("xm5-130").unwrap();
        let options = crate::ladder_controls::ladders(&resolved).unwrap().unwrap();
        let mut names = crate::ladder_controls::panel_names(&resolved).unwrap();
        let ring = names.lens_aperture_ring.as_mut().unwrap();
        assert_eq!(ring.id, "aperture_ring");
        assert_eq!(ring.positions.len(), 29);
        let nodes = Nodes {
            adc: "adc".into(),
            gpio: "gpio".into(),
            power: ("spi".into(), 0),
            rear_dial: None,
            front_dial: None,
            fn_dial: None,
        };
        // The body's power-on samples: mode dial at its stock position, film dial at PROVIA.
        let idle = Idle {
            gpio: &|_| Ok(false),
            adc: &[
                2713, 4095, 4095, 4095, 4095, 0, 0, 4095, 0, 0, 4095, 4095, 4095, 4095, 4095,
            ],
            register: &|_| Ok(0),
        };
        // Without a lens mount node the body has no ring control.
        let panel = compile(&options, &names, &nodes, &idle, 1_000_000_000).unwrap();
        assert!(
            !panel
                .wiring
                .controls
                .iter()
                .any(|c| c.id == "aperture_ring")
        );
        names.lens_aperture_ring.as_mut().unwrap().node = Some("lens".into());
        let panel = compile(&options, &names, &nodes, &idle, 1_000_000_000).unwrap();
        let switches = SwitchPanel::new(panel.wiring.clone()).unwrap();
        assert_eq!(switches.positions()["aperture_ring"], "A");
        let stop = switches.transition("aperture_ring", "2.8").unwrap();
        assert!(stop.signals().unwrap().contains(&Signal::LensApertureRing {
            node: "lens".into(),
            value: 28
        }));
    }

    #[test]
    fn bodies_with_an_eye_control_declare_its_two_poses() {
        for firmware in ["xe5-112", "xh2s-730", "xs20-330", "xt5-432"] {
            let resolved = ResolvedConfiguration::bundled(firmware).unwrap();
            let controls = resolved.reference.physical_controls.as_ref().unwrap();
            let positions = controls["controls"]["eye_sensor"]["positions"]
                .as_array()
                .unwrap();
            assert_eq!(
                positions
                    .iter()
                    .map(|pose| pose["id"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                ["away", "near"]
            );
            let options = crate::ladder_controls::ladders(&resolved).unwrap().unwrap();
            let names = crate::ladder_controls::panel_names(&resolved).unwrap();
            let nodes = Nodes {
                adc: "adc".into(),
                gpio: "gpio".into(),
                power: ("spi".into(), 0),
                rear_dial: None,
                front_dial: None,
                fn_dial: None,
            };
            let panel = compile(
                &options,
                &names,
                &nodes,
                &Idle {
                    adc: &[4095; 15],
                    register: &|_| Ok(0),
                    gpio: &|_| Ok(true),
                },
                1_000_000_000,
            )
            .unwrap();
            let switches = SwitchPanel::new(panel.wiring).unwrap();
            assert_eq!(switches.positions()["eye_sensor"], "away");
            let near = switches.transition("eye_sensor", "near").unwrap();
            assert!(near.signals().unwrap().contains(&Signal::Proximity {
                node: "0xff925000".into(),
                address: 0x39,
                sample: 1023,
            }));
            assert!(near.transition("eye_sensor", "invalid").is_err());
            assert!(
                panel
                    .confirmation
                    .actuators
                    .iter()
                    .any(|actuator| actuator.id == "eye_sensor")
            );
        }
    }

    #[test]
    fn xt5_controls_compile_to_one_panel() {
        let panel = xt5();
        let switches = SwitchPanel::new(panel.wiring.clone()).unwrap();
        let menu = switches.transition("menu_ok_button", "pressed").unwrap();
        assert!(menu.signals().unwrap().contains(&Signal::SerialStatus {
            node: "spi".into(),
            route: 2,
            register: 0x34,
            mask: 0x3ff,
            value: 554,
        }));
        // MENU with BACK is a declared contact set; MENU with PLAY is on another wire.
        let both = menu
            .transition("disp_back_bluetooth_button", "pressed")
            .unwrap();
        assert!(both.signals().unwrap().iter().any(|s| matches!(
            s,
            Signal::SerialStatus {
                register: 0x34,
                value: 499,
                ..
            }
        )));
        let ev = switches
            .transition("exposure_compensation_dial", "+1")
            .unwrap();
        assert!(ev.signals().unwrap().contains(&Signal::Analog {
            node: "adc".into(),
            channel: 7,
            value: 1627
        }));
        assert_eq!(switches.positions()["drive_dial"], "S");
        assert_eq!(switches.positions()["power_switch"], "ON");
        let full = switches.transition("shutter_button", "full").unwrap();
        assert!(full.signals().unwrap().contains(&Signal::Gpio {
            node: "gpio".into(),
            pin: Pin { port: 0, pin: 1 },
            high: false
        }));
        // Two selector directions without a declared set are refused.
        let up = switches
            .transition("selector_up_button", "pressed")
            .unwrap();
        assert!(up.transition("selector_down_button", "pressed").is_err());
        let ids: Vec<_> = panel
            .confirmation
            .interfaces
            .iter()
            .map(|i| i.id().to_owned())
            .collect();
        assert_eq!(
            ids,
            ["rear_command_dial", "front_command_dial", "lcd_touchscreen"]
        );
    }

    #[test]
    fn xh2_controls_compile_to_one_panel() {
        let resolved = ResolvedConfiguration::bundled("xh2-530").unwrap();
        let options = crate::ladder_controls::ladders(&resolved).unwrap().unwrap();
        let names = crate::ladder_controls::panel_names(&resolved).unwrap();
        let nodes = Nodes {
            adc: "adc".into(),
            gpio: "gpio".into(),
            power: ("spi".into(), 0),
            rear_dial: Some("rear-dial".into()),
            front_dial: Some("front-dial".into()),
            fn_dial: None,
        };
        let panel = compile(
            &options,
            &names,
            &nodes,
            &Idle {
                adc: &[4095; 15],
                register: &|_| Ok(0),
                gpio: &|_| Ok(true),
            },
            1_000_000_000,
        )
        .unwrap();
        let switches = SwitchPanel::new(panel.wiring.clone()).unwrap();
        let analog = |channel, value| Signal::Analog {
            node: "adc".into(),
            channel,
            value,
        };
        let menu = switches.transition("menu_ok_button", "pressed").unwrap();
        assert!(menu.signals().unwrap().contains(&analog(6, 391)));
        let back = switches.transition("disp_back_button", "pressed").unwrap();
        assert!(back.signals().unwrap().contains(&analog(6, 2869)));
        // MENU/OK with DISP/BACK has no declared band on ADC 6.
        assert!(menu.transition("disp_back_button", "pressed").is_err());
        for (id, value) in [
            ("selector_up_button", 1568),
            ("selector_right_button", 2074),
            ("selector_left_button", 2823),
            ("selector_down_button", 3380),
        ] {
            let pressed = switches.transition(id, "pressed").unwrap();
            assert!(
                pressed.signals().unwrap().contains(&analog(13, value)),
                "{id}"
            );
        }
        // S1 on GPIO 0.0 and S2 on 0.1, both active low; a full press holds S1 too.
        let pad = |pin, high| Signal::Gpio {
            node: "gpio".into(),
            pin: Pin { port: 0, pin },
            high,
        };
        let half = switches.transition("shutter_button", "half").unwrap();
        let signals = half.signals().unwrap();
        assert!(signals.contains(&pad(0, false)) && signals.contains(&pad(1, true)));
        let full = half.transition("shutter_button", "full").unwrap();
        let signals = full.signals().unwrap();
        assert!(signals.contains(&pad(0, false)) && signals.contains(&pad(1, false)));
        // The focus lever: every tilt presents its ADC 14 band AND closes the common contact on
        // GPIO 15.6 (the firmware reports a direction only with both); the push closes the
        // contact with ADC 14 at rest; releasing everything opens it again.
        let lever = |high| Signal::Gpio {
            node: "gpio".into(),
            pin: Pin { port: 15, pin: 6 },
            high,
        };
        assert!(switches.signals().unwrap().contains(&lever(true)));
        for (id, value) in [
            ("focus_stick.up", 1568),
            ("focus_stick.right", 2074),
            ("focus_stick.left", 2823),
            ("focus_stick.down", 3380),
        ] {
            let tilted = switches.transition(id, "pressed").unwrap();
            let signals = tilted.signals().unwrap();
            assert!(signals.contains(&analog(14, value)), "{id}");
            assert!(
                signals.contains(&lever(false)),
                "{id} leaves the lever contact open"
            );
            let released = tilted.transition(id, "released").unwrap();
            let signals = released.signals().unwrap();
            assert!(
                signals.contains(&analog(14, 4095)) && signals.contains(&lever(true)),
                "{id}"
            );
        }
        let push = switches.transition("focus_stick", "pressed").unwrap();
        let signals = push.signals().unwrap();
        assert!(signals.contains(&lever(false)) && signals.contains(&analog(14, 4095)));
        // The command dials are the body's own encoders (rear GPIO 9.12/9.13,
        // front ADC 1/2), not the power controller: its register 0x41 holds the
        // vertical grip's dials, read only while 0x0e bit 12 reports the grip.
        let dials: Vec<_> = panel
            .confirmation
            .interfaces
            .iter()
            .map(|interface| match interface {
                Interface::Rotary {
                    id,
                    node,
                    edges_per_step,
                } => (id.as_str(), node.as_str(), *edges_per_step),
                _ => panic!("unexpected interface"),
            })
            .collect();
        assert_eq!(
            dials,
            [
                ("rear_command_dial", "rear-dial", 4),
                ("front_command_dial", "front-dial", -1),
            ]
        );
    }

    /// The X-S20's hand-arranged panel places every control that is not mechanical, but the
    /// touch screen, and each one it binds outside the known unwired controls is an input its
    /// session offers.
    #[test]
    fn xs20_body_panel_binds_session_inputs() {
        let resolved = ResolvedConfiguration::bundled("xs20-330").unwrap();
        let options = crate::ladder_controls::ladders(&resolved).unwrap().unwrap();
        let names = crate::ladder_controls::panel_names(&resolved).unwrap();
        let mut adc = vec![4095u16; 15];
        for dial in &options.dials {
            adc[dial.channel as usize] = dial.positions[0].sample;
        }
        let nodes = Nodes {
            adc: "adc".into(),
            gpio: "gpio".into(),
            power: ("spi".into(), 2),
            rear_dial: Some("rear-dial".into()),
            front_dial: Some("front-dial".into()),
            fn_dial: Some("fn-dial".into()),
        };
        let panel = compile(
            &options,
            &names,
            &nodes,
            &Idle {
                adc: &adc,
                register: &|_| Ok(0),
                gpio: &|_| Ok(true),
            },
            1_000_000_000,
        )
        .unwrap();
        let offered: std::collections::BTreeSet<_> = panel
            .confirmation
            .catalog
            .iter()
            .map(|input| input.id.as_str())
            .collect();
        let layout: serde_json::Value = serde_json::from_str(include_str!(
            "../../../packages/emulator-ui/src/panels/xs20.json"
        ))
        .unwrap();
        fn bound(node: &serde_json::Value, ids: &mut Vec<String>) {
            if node["kind"] == "control"
                && let Some(id) = node["id"].as_str()
            {
                ids.push(id.to_owned());
            }
            if let Some(bindings) = node["bindings"].as_object() {
                ids.extend(
                    bindings
                        .values()
                        .filter_map(|id| id.as_str().map(str::to_owned)),
                );
            }
            for child in node["children"].as_array().into_iter().flatten() {
                bound(child, ids);
            }
        }
        let mut ids = Vec::new();
        for node in layout["layout"].as_array().unwrap() {
            bound(node, &mut ids);
        }
        assert_eq!(ids.len(), 25);
        // The panel draws these disabled. The aperture ring is offered only once a session
        // mounts a lens; the Bluetooth key has no located wiring.
        let unwired = std::collections::BTreeSet::from(["aperture_ring", "bluetooth_button"]);
        let missing: std::collections::BTreeSet<_> = ids
            .iter()
            .map(String::as_str)
            .filter(|id| !offered.contains(id))
            .collect();
        assert_eq!(missing, unwired);
    }

    #[test]
    fn xs20_touch_screen_is_a_touch_input_on_its_panel_bus() {
        let resolved = ResolvedConfiguration::bundled("xs20-330").unwrap();
        let options = crate::ladder_controls::ladders(&resolved).unwrap().unwrap();
        let names = crate::ladder_controls::panel_names(&resolved).unwrap();
        assert_eq!(
            names.touch_screen,
            Some((
                ("touch_screen".into(), "Touch screen".into()),
                ("0xff926000".into(), 960, 640)
            ))
        );
        let mut adc = vec![4095u16; 15];
        for dial in &options.dials {
            adc[dial.channel as usize] = dial.positions[0].sample;
        }
        let nodes = Nodes {
            adc: "adc".into(),
            gpio: "gpio".into(),
            power: ("spi".into(), 2),
            rear_dial: None,
            front_dial: None,
            fn_dial: None,
        };
        let idle = Idle {
            adc: &adc,
            register: &|_| Ok(0),
            gpio: &|_| Ok(true),
        };
        let panel = compile(&options, &names, &nodes, &idle, 1_000_000_000).unwrap();
        let input = panel
            .confirmation
            .catalog
            .iter()
            .find(|input| input.id == "touch_screen")
            .unwrap();
        assert_eq!(
            (
                input.kind.as_str(),
                input.supported,
                input.width,
                input.height
            ),
            ("touch", true, Some(960), Some(640))
        );
        assert!(
            panel
                .confirmation
                .interfaces
                .iter()
                .any(|interface| matches!(
                    interface,
                    Interface::Touch { id, node, width: 960, height: 640, offsets: [0, 0] }
                        if id == "touch_screen" && node == "0xff926000"
                ))
        );
        // A body that wires no touch controller offers no touch input.
        let other = ResolvedConfiguration::bundled("xh2s-730").unwrap();
        assert!(
            crate::ladder_controls::panel_names(&other)
                .unwrap()
                .touch_screen
                .is_none()
        );
    }

    #[test]
    fn x100vi_controls_compile_to_one_panel() {
        let resolved = ResolvedConfiguration::bundled("x100vi-131").unwrap();
        let options = crate::ladder_controls::ladders(&resolved).unwrap().unwrap();
        let names = crate::ladder_controls::panel_names(&resolved).unwrap();
        let nodes = Nodes {
            adc: "adc".into(),
            gpio: "gpio".into(),
            power: ("spi".into(), 0),
            rear_dial: Some("rear-dial".into()),
            front_dial: Some("front-dial".into()),
            fn_dial: None,
        };
        let panel = compile(
            &options,
            &names,
            &nodes,
            &Idle {
                adc: &[4095; 15],
                register: &|_| Ok(0),
                gpio: &|_| Ok(true),
            },
            1_000_000_000,
        )
        .unwrap();
        let switches = SwitchPanel::new(panel.wiring.clone()).unwrap();
        let menu = switches.transition("menu_ok_button", "pressed").unwrap();
        assert!(menu.signals().unwrap().contains(&Signal::Analog {
            node: "adc".into(),
            channel: 11,
            value: 3472
        }));
        let both = menu.transition("disp_back_button", "pressed").unwrap();
        assert!(both.signals().unwrap().contains(&Signal::Analog {
            node: "adc".into(),
            channel: 11,
            value: 1999
        }));
        let up = switches.transition("focus_stick.up", "pressed").unwrap();
        assert!(up.signals().unwrap().contains(&Signal::Analog {
            node: "adc".into(),
            channel: 14,
            value: 1558
        }));
        // Each pair in both press orders, with either button released first.
        for (one, other, channel, one_alone, other_alone, together) in [
            ("fn1_button", "af_ae_lock_button", 4, 3472, 2874, 2490),
            ("fn1_button", "drive_delete_button", 4, 3472, 2227, 1999),
            ("fn2_button", "viewfinder_selector", 9, 3472, 2874, 2490),
        ] {
            let reads = |switches: &SwitchPanel, value| {
                switches.signals().unwrap().contains(&Signal::Analog {
                    node: "adc".into(),
                    channel,
                    value,
                })
            };
            for (first, second, first_alone, second_alone) in [
                (one, other, one_alone, other_alone),
                (other, one, other_alone, one_alone),
            ] {
                let single = switches.transition(first, "pressed").unwrap();
                assert!(reads(&single, first_alone), "{first}");
                let both = single.transition(second, "pressed").unwrap();
                assert!(reads(&both, together), "{first} with {second}");
                let left = both.transition(second, "released").unwrap();
                assert!(reads(&left, first_alone), "{second} released");
                let left = both.transition(first, "released").unwrap();
                assert!(reads(&left, second_alone), "{first} released");
                let none = left.transition(second, "released").unwrap();
                assert!(reads(&none, 4095), "both released");
            }
        }
        // AEL/AFL with DRIVE has no wired level, with or without Fn1.
        let lock = switches.transition("af_ae_lock_button", "pressed").unwrap();
        assert!(lock.transition("drive_delete_button", "pressed").is_err());
        let lock = lock.transition("fn1_button", "pressed").unwrap();
        assert!(lock.transition("drive_delete_button", "pressed").is_err());
        let half = switches.transition("shutter_button", "half").unwrap();
        assert!(half.signals().unwrap().contains(&Signal::Gpio {
            node: "gpio".into(),
            pin: Pin { port: 0, pin: 0 },
            high: false
        }));
        let rear_push = switches
            .transition("rear_command_dial.press", "pressed")
            .unwrap();
        assert!(rear_push.signals().unwrap().contains(&Signal::Gpio {
            node: "gpio".into(),
            pin: Pin { port: 0, pin: 13 },
            high: false
        }));
        let front_push = switches
            .transition("front_command_dial.press", "pressed")
            .unwrap();
        assert!(front_push.signals().unwrap().contains(&Signal::Gpio {
            node: "gpio".into(),
            pin: Pin { port: 0, pin: 14 },
            high: false
        }));
        let dials: Vec<_> = panel
            .confirmation
            .interfaces
            .iter()
            .map(|interface| match interface {
                Interface::Rotary { id, node, .. } => (id.as_str(), node.as_str()),
                _ => panic!("only command dials are interfaces"),
            })
            .collect();
        assert_eq!(
            dials,
            [
                ("rear_command_dial", "rear-dial"),
                ("front_command_dial", "front-dial")
            ]
        );
    }

    /// Decode the two wires as the X100VI 1.31 firmware does (0x14ddd24, 0x14dc094, 0x14dc0c8).
    #[test]
    fn x100vi_sensitivity_dial_turns_with_the_shutter_dial() {
        // The labels of physical keys 44..=59 and 60..=82, in the firmware's table order.
        const SHUTTER: [&str; 16] = [
            "B", "T", "1", "2", "4", "8", "15", "30", "60", "125", "250", "500", "1000", "2000",
            "4000", "A",
        ];
        const ISO: [&str; 23] = [
            "4000", "3200", "2500", "2000", "1600", "1250", "1000", "800", "640", "500", "400",
            "320", "250", "200", "160", "125", "A", "C", "12800", "10000", "8000", "6400", "5000",
        ];
        // The lowest sample of each band in the 1.31 default configuration page (tags 0x36a2 and
        // 0x374a, every fourth byte), copied from configuration RAM and not from the board table.
        const SHUTTER_FROM: [u16; 16] = [
            100, 327, 564, 798, 1030, 1261, 1493, 1725, 1959, 2195, 2434, 2677, 2925, 3179, 3439,
            3708,
        ];
        const ISO_FROM: [u16; 23] = [
            100, 250, 421, 591, 761, 931, 1101, 1271, 1440, 1610, 1780, 1950, 2120, 2291, 2461,
            2632, 2803, 2975, 3147, 3320, 3493, 3666, 3840,
        ];
        let resolved = ResolvedConfiguration::bundled("x100vi-131").unwrap();
        let options = crate::ladder_controls::ladders(&resolved).unwrap().unwrap();
        let names = crate::ladder_controls::panel_names(&resolved).unwrap();
        let nodes = Nodes {
            adc: "adc".into(),
            gpio: "gpio".into(),
            power: ("spi".into(), 0),
            rear_dial: Some("rear-dial".into()),
            front_dial: Some("front-dial".into()),
            fn_dial: None,
        };
        let start = |adc: &[u16]| {
            let idle = Idle {
                adc,
                register: &|_| Ok(0),
                gpio: &|_| Ok(true),
            };
            compile(&options, &names, &nodes, &idle, 1_000_000_000).unwrap()
        };
        // The scanner's band number, from 1, of the sample a channel reads.
        let band = |switches: &SwitchPanel, wire: usize, from: &[u16]| {
            let sample = switches
                .signals()
                .unwrap()
                .into_iter()
                .find_map(|signal| match signal {
                    Signal::Analog { channel, value, .. } if channel == wire => Some(value),
                    _ => None,
                })
                .unwrap();
            assert!((from[0]..=4095).contains(&sample));
            from.partition_point(|&low| low <= sample)
        };
        let decoded = |switches: &SwitchPanel| {
            let shutter = band(switches, 13, &SHUTTER_FROM);
            let mut iso = band(switches, 12, &ISO_FROM) + shutter - usize::from(shutter != 16);
            if iso > 23 {
                iso -= 23;
            }
            (SHUTTER[shutter - 1], ISO[iso - 1])
        };
        // A run that starts at other samples starts at the positions the firmware reads there.
        let mut adc = [4095; 15];
        adc[13] = 2314;
        let panel = start(&adc);
        let initial = |id: &str| {
            let dial = panel
                .confirmation
                .catalog
                .iter()
                .find(|control| control.id == id);
            dial.unwrap().initial.clone().unwrap()
        };
        assert_eq!(initial("shutter_speed_dial"), "125");
        assert_eq!(initial("sensitivity_dial"), "640");
        let switches = SwitchPanel::new(panel.wiring.clone()).unwrap();
        assert_eq!(decoded(&switches), ("125", "640"));

        let panel = start(&[4095; 15]);
        // Panels step through the positions in this order, so neighbors on the dial are adjacent.
        let dial = panel
            .confirmation
            .catalog
            .iter()
            .find(|c| c.id == "sensitivity_dial");
        let steps = dial.unwrap().positions.as_ref().unwrap();
        assert_eq!(
            steps.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            [&ISO[16..], &ISO[..16]].concat()
        );
        let mut switches = SwitchPanel::new(panel.wiring).unwrap();
        assert_eq!(decoded(&switches), ("A", "125"));
        for shutter in SHUTTER {
            // Turning the shutter dial leaves the sensitivity where it was.
            let (_, before) = decoded(&switches);
            switches = switches.transition("shutter_speed_dial", shutter).unwrap();
            assert_eq!(decoded(&switches), (shutter, before));
            for iso in ISO {
                switches = switches.transition("sensitivity_dial", iso).unwrap();
                assert_eq!(decoded(&switches), (shutter, iso));
            }
        }
    }

    #[test]
    fn xe5_controls_compile_to_one_panel() {
        let resolved = ResolvedConfiguration::bundled("xe5-112").unwrap();
        let options = crate::ladder_controls::ladders(&resolved).unwrap().unwrap();
        let names = crate::ladder_controls::panel_names(&resolved).unwrap();
        let nodes = Nodes {
            adc: "adc".into(),
            gpio: "gpio".into(),
            power: ("spi".into(), 0),
            rear_dial: None,
            front_dial: Some("front-dial".into()),
            fn_dial: None,
        };
        let panel = compile(
            &options,
            &names,
            &nodes,
            &Idle {
                adc: &[4095; 15],
                register: &|_| Ok(0),
                gpio: &|_| Ok(true),
            },
            1_000_000_000,
        )
        .unwrap();
        let switches = SwitchPanel::new(panel.wiring.clone()).unwrap();
        let menu = switches.transition("menu_ok_button", "pressed").unwrap();
        assert!(menu.signals().unwrap().contains(&analog(2, 2213)));
        let both = menu.transition("disp_back_button", "pressed").unwrap();
        assert!(both.signals().unwrap().contains(&analog(2, 1990)));
        let stick = switches.transition("focus_stick", "pressed").unwrap();
        assert!(stick.signals().unwrap().contains(&analog(2, 850)));
        let bt = switches.transition("bluetooth_button", "pressed").unwrap();
        assert!(bt.signals().unwrap().contains(&analog(8, 2584)));
        assert!(
            switches
                .transition("front_command_dial.press", "pressed")
                .is_ok()
        );
        assert!(
            switches
                .transition("rear_command_dial.press", "pressed")
                .is_ok()
        );
        let grip = switches
            .transition("control_lever.toward_grip", "pressed")
            .unwrap();
        assert!(grip.signals().unwrap().contains(&analog(11, 2696)));
        let lens = switches
            .transition("control_lever.toward_lens", "pressed")
            .unwrap();
        assert!(lens.signals().unwrap().contains(&analog(11, 2102)));
        let film = switches
            .transition("film_simulation_dial", "CLASSIC CHROME")
            .unwrap();
        assert!(film.signals().unwrap().contains(&analog(3, 2043)));
        let ev = switches
            .transition("exposure_compensation_dial", "+1")
            .unwrap();
        assert!(ev.signals().unwrap().contains(&analog(7, 609)));
        let focus = switches.transition("focus_mode_selector", "S").unwrap();
        assert!(focus.signals().unwrap().contains(&analog(9, 2842)));
        let ss = switches.transition("shutter_speed_dial", "125").unwrap();
        assert!(ss.signals().unwrap().contains(&analog(13, 2179)));
        assert_eq!(switches.positions()["power_switch"], "ON");
        let full = switches.transition("shutter_button", "full").unwrap();
        assert!(full.signals().unwrap().contains(&Signal::Gpio {
            node: "gpio".into(),
            pin: Pin { port: 0, pin: 1 },
            high: false,
        }));
        let dials: Vec<_> = panel
            .confirmation
            .interfaces
            .iter()
            .map(|interface| match interface {
                Interface::Rotary {
                    id,
                    node,
                    edges_per_step,
                } => (id.as_str(), node.as_str(), *edges_per_step),
                _ => panic!("only command dials are interfaces"),
            })
            .collect();
        assert_eq!(
            dials,
            [
                ("rear_command_dial", "spi", 1),
                ("front_command_dial", "front-dial", 4)
            ]
        );
    }
}
