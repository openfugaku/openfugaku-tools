//! A two-channel stepper-motor driver on an X-Processor Pro serial port.
//!
//! The body sends the driver 16-bit words through the port's send register
//! +0x60, one word per transfer. A declared motor owns the words whose top
//! four bits equal its command nibble; in such a word bit 11 starts the motor
//! (clear stops it), bit 10 is the direction and bits 9..0 the step count, 0
//! for a run that lasts until a word without the start bit. Other words are
//! settings the driver keeps but the model does not interpret; they are
//! counted. Every other port register behaves as the [`DiscoveryPort`].
//!
//! The driver may share its port with another peer behind a chip select: it
//! then takes only the words sent while the port's select register +0x10
//! holds one of its declared select bits. Such a word completes at once and
//! reads back from +0x60 unchanged; every other word reaches the port's own
//! peer. The read-back of the driver's words is a declared law, not a
//! measurement.
//!
//! A counted move that arrives while a counted move runs waits for it: the
//! driver keeps the moves in order, and between two of them the busy output
//! reads low for one step period, so each move ends with a falling edge. A
//! run, or a word without the start bit, replaces the queued moves. The
//! queue is a declared law, inferred from a body that sends its first moves
//! back to back and then one move per busy edge.
//!
//! A motor may turn a two-phase position encoder: one Gray-code step of its
//! phases per declared number of motor steps, in the direction of travel. The
//! phases drive two GPIO input pads and reach the tick timer's encoder-input
//! channels through [`CounterInputs`]. The rest phase is the pads' reset
//! levels.
//!
//! Independently, a motor may deliver a pulse to a timer input every N
//! steps of travel in either direction. The divider uses cumulative steps
//! so neither a new command nor a checkpoint discards a partial pulse.
//!
//! A moving motor takes one step per declared step period. Its busy output,
//! a GPIO input pad of the body, reads high while it moves; its position
//! sensor, another input pad, changes level every declared number of steps;
//! its home sensor, a third, rises when the motor reaches a declared position
//! (forward steps from reset) and falls when it moves back before a second,
//! lower one, so the sensor has hysteresis. The pads reach external
//! interrupt lines through [`ExternalLines`]. The step period, the sensor
//! spacing, the home position and the pads' wiring are declared inputs, not
//! measurements; the command layout is the body's field table of the driver.
use crate::resets::{ExternalLines, LINES};
use crate::serial::DiscoveryPort;
use crate::timer::{CounterInputs, gray};
use fujimod_emulator_devices::{Cx, Device};
use fujimod_emulator_ip::socionext::gpio::SharedPins;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;

const SEND: u64 = 0x60;
/// Chip-select register of the port.
const SELECT: u64 = 0x10;
const NIBBLE: u32 = 0xf000;
const START: u32 = 1 << 11;
const REVERSE: u32 = 1 << 10;
const STEPS: u32 = 0x3ff;

/// A pad of the body that the driver drives: GPIO bank, pin and the external
/// interrupt line it reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pad {
    pub bank: usize,
    pub pin: usize,
    pub line: usize,
}

/// One motor channel of the driver.
#[derive(Clone, Debug)]
pub struct Motor {
    /// Top four bits of the words that command this motor.
    pub command: u16,
    /// Pad that reads high while the motor moves.
    pub busy: Option<Pad>,
    /// Position sensor pad and the steps between its level changes.
    pub sensor: Option<(Pad, u64)>,
    /// Home sensor.
    pub home: Option<Home>,
}

/// A home sensor with hysteresis: its pad rises when the position reaches
/// `rise` and falls when the position drops below `fall`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Home {
    pub pad: Pad,
    pub rise: i64,
    pub fall: i64,
}

/// A two-phase position encoder a motor turns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Encoder {
    /// GPIO bank and pin of phase A and of phase B.
    pub phases: [(usize, usize); 2],
    /// Motor steps per encoder edge.
    pub steps_per_edge: u64,
}

#[derive(Clone, Debug)]
pub struct Wiring {
    /// Base of the serial port the driver is attached to.
    pub base: u64,
    pub motors: Vec<Motor>,
}

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// Ticks per motor step.
    pub step: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MotorState {
    /// Tick of the next step while the motor moves.
    next: Option<u64>,
    /// Steps left of a counted move; `None` while moving means a run.
    remaining: Option<u64>,
    reverse: bool,
    /// Signed position in steps since reset.
    position: i64,
    steps: u64,
    starts: u64,
    /// Counted moves waiting for the current one: direction and steps.
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    queued: VecDeque<(bool, u64)>,
    /// The motor rests between two moves until `next`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    resting: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    motors: Vec<MotorState>,
    /// Words that command no declared motor.
    settings: u64,
}

struct StepCounter {
    motor: usize,
    channel: usize,
    steps_per_pulse: u64,
    inputs: CounterInputs,
}

pub struct StepperPort {
    port: DiscoveryPort,
    wiring: Wiring,
    timing: Timing,
    pins: SharedPins,
    lines: ExternalLines,
    /// Select bits of the driver on a shared port.
    select: Option<u32>,
    /// A motor's encoder: motor, wiring, rest phase and the timer connection.
    encoder: Option<(usize, Encoder, u8, CounterInputs)>,
    step_counters: Vec<StepCounter>,
    state: State,
}

impl StepperPort {
    pub fn new(
        wiring: Wiring,
        timing: Timing,
        pins: SharedPins,
        lines: ExternalLines,
    ) -> Result<Self, String> {
        let pad = |p: &Pad| p.bank < 16 && p.pin < 16 && p.line < LINES;
        let pads: Vec<Pad> = wiring
            .motors
            .iter()
            .flat_map(|m| {
                m.busy
                    .into_iter()
                    .chain(m.sensor.map(|(p, _)| p))
                    .chain(m.home.map(|h| h.pad))
            })
            .collect();
        let mut commands: Vec<u16> = wiring.motors.iter().map(|m| m.command).collect();
        commands.sort_unstable();
        commands.dedup();
        if wiring.motors.is_empty()
            || commands.len() != wiring.motors.len()
            || wiring.motors.iter().any(|m| m.command & 0x0fff != 0)
            || wiring
                .motors
                .iter()
                .any(|m| m.sensor.is_some_and(|(_, n)| n == 0))
            || wiring
                .motors
                .iter()
                .any(|m| m.home.is_some_and(|h| h.fall > h.rise))
            || !pads.iter().all(pad)
            || timing.step == 0
        {
            return Err("Invalid stepper driver wiring or timing".into());
        }
        let mut sorted: Vec<(usize, usize)> = pads.iter().map(|p| (p.bank, p.pin)).collect();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.len() != pads.len() {
            return Err("Invalid stepper driver wiring or timing".into());
        }
        for p in &pads {
            lines.connect(pins.clone(), p.line, p.bank, p.pin)?;
        }
        // A home sensor starts low unless position 0 has reached its rise.
        for h in wiring.motors.iter().filter_map(|m| m.home) {
            pins.lock()
                .unwrap()
                .set_input(h.pad.bank, h.pad.pin, 0 >= h.rise);
        }
        Ok(Self {
            port: DiscoveryPort::new(wiring.base)?,
            state: State {
                motors: vec![MotorState::default(); wiring.motors.len()],
                settings: 0,
            },
            wiring,
            timing,
            pins,
            lines,
            select: None,
            encoder: None,
            step_counters: Vec::new(),
        })
    }

    /// Connect a motor's unsigned travel pulses to a dedicated input.
    pub fn with_step_counter(
        mut self,
        motor: usize,
        channel: usize,
        steps_per_pulse: u64,
        inputs: CounterInputs,
    ) -> Result<Self, String> {
        if motor >= self.wiring.motors.len()
            || steps_per_pulse == 0
            || !inputs.has_pulse_input(channel)
            || self
                .step_counters
                .iter()
                .any(|c| c.channel == channel || c.motor == motor)
        {
            return Err("Invalid stepper travel counter wiring".into());
        }
        self.step_counters.push(StepCounter {
            motor,
            channel,
            steps_per_pulse,
            inputs,
        });
        Ok(self)
    }

    /// Let motor `motor` turn `encoder`, reporting its phases to `counter`.
    pub fn with_encoder(
        mut self,
        motor: usize,
        encoder: Encoder,
        counter: CounterInputs,
    ) -> Result<Self, String> {
        let [a, b] = encoder.phases;
        if motor >= self.wiring.motors.len()
            || encoder.steps_per_edge == 0
            || a == b
            || [a, b].iter().any(|&(bank, pin)| bank >= 16 || pin >= 16)
        {
            return Err("Invalid stepper driver encoder".into());
        }
        let levels = {
            let pins = self.pins.lock().unwrap();
            (pins.input(a.0, a.1), pins.input(b.0, b.1))
        };
        let rest = (0..4).find(|&p| gray(p) == levels).unwrap_or(0);
        counter.encoder_phase(rest)?;
        self.encoder = Some((motor, encoder, rest, counter));
        Ok(self)
    }

    /// Gray ordinal of the encoder at motor position `position`.
    fn encoder_phase(encoder: &Encoder, rest: u8, position: i64) -> u8 {
        let edges = position.div_euclid(encoder.steps_per_edge as i64);
        (i64::from(rest) + edges).rem_euclid(4) as u8
    }

    /// Share `port`, which carries another peer, behind the chip-select
    /// bits `select` of its register +0x10.
    pub fn sharing(mut self, port: DiscoveryPort, select: u32) -> Result<Self, String> {
        if select == 0 || port.base() != self.wiring.base {
            return Err("Invalid stepper driver chip select".into());
        }
        self.port = port;
        self.select = Some(select);
        Ok(self)
    }

    fn set_pad(&self, pad: Pad, high: bool) {
        self.pins.lock().unwrap().set_input(pad.bank, pad.pin, high);
    }

    fn command(&mut self, cx: &mut Cx<'_>, word: u32) {
        let Some(index) = self
            .wiring
            .motors
            .iter()
            .position(|m| u32::from(m.command) == word & NIBBLE)
        else {
            self.state.settings += 1;
            return;
        };
        let busy = self.wiring.motors[index].busy;
        let motor = &mut self.state.motors[index];
        let steps = u64::from(word & STEPS);
        if word & START != 0 && steps != 0 && motor.remaining.is_some() {
            motor.queued.push_back((word & REVERSE != 0, steps));
            return;
        }
        motor.queued.clear();
        motor.resting = false;
        if word & START == 0 {
            motor.next = None;
            motor.remaining = None;
        } else {
            motor.reverse = word & REVERSE != 0;
            motor.remaining = (steps != 0).then_some(steps);
            motor.next = cx.now().checked_add(self.timing.step);
            motor.starts += 1;
        }
        let moving = motor.next.is_some();
        if let Some(pad) = busy {
            self.set_pad(pad, moving);
        }
        self.lines.update(cx);
    }

    fn step(&mut self, cx: &mut Cx<'_>, index: usize) {
        let wiring = self.wiring.motors[index].clone();
        let period = self.timing.step;
        let motor = &mut self.state.motors[index];
        if motor.resting {
            // The rest between two moves ends: the queued move starts.
            motor.resting = false;
            motor.next = motor.next.and_then(|at| at.checked_add(period));
            motor.starts += 1;
            if let Some(pad) = wiring.busy {
                self.set_pad(pad, true);
            }
            self.lines.update(cx);
            return;
        }
        motor.steps += 1;
        let before = motor.position;
        motor.position += if motor.reverse { -1 } else { 1 };
        let after = motor.position;
        let done = match &mut motor.remaining {
            Some(left) => {
                *left -= 1;
                *left == 0
            }
            None => false,
        };
        let at = motor.next.and_then(|at| at.checked_add(period));
        motor.next = if !done {
            at
        } else if let Some((reverse, steps)) = motor.queued.pop_front() {
            motor.reverse = reverse;
            motor.remaining = Some(steps);
            motor.resting = true;
            at
        } else {
            motor.remaining = None;
            None
        };
        let steps = motor.steps;
        for counter in &self.step_counters {
            if counter.motor == index && steps.is_multiple_of(counter.steps_per_pulse) {
                counter.inputs.pulse(counter.channel);
            }
        }
        if let Some(h) = wiring.home {
            let high = self.pins.lock().unwrap().input(h.pad.bank, h.pad.pin);
            if !high && after >= h.rise {
                self.set_pad(h.pad, true);
            } else if high && after < h.fall {
                self.set_pad(h.pad, false);
            }
        }
        if let Some((pad, spacing)) = wiring.sensor
            && steps.is_multiple_of(spacing)
        {
            let high = self.pins.lock().unwrap().input(pad.bank, pad.pin);
            self.set_pad(pad, !high);
        }
        if let Some(pad) = wiring.busy
            && done
        {
            self.set_pad(pad, false);
        }
        if let Some((owner, encoder, rest, counter)) = &self.encoder
            && *owner == index
        {
            let phase = Self::encoder_phase(encoder, *rest, after);
            if phase != Self::encoder_phase(encoder, *rest, before) {
                let (high_a, high_b) = gray(phase);
                {
                    let mut pins = self.pins.lock().unwrap();
                    let [a, b] = encoder.phases;
                    pins.set_input(a.0, a.1, high_a);
                    pins.set_input(b.0, b.1, high_b);
                }
                if let Err(e) = counter.encoder_phase(phase) {
                    cx.fail(e);
                }
            }
        }
        self.lines.update(cx);
    }

    fn check(&self, state: &State) -> Result<(), String> {
        if state.motors.len() != self.wiring.motors.len()
            || state.motors.iter().any(|m| {
                m.next.is_none() && (m.remaining.is_some() || m.resting)
                    || m.remaining.is_none() && !m.queued.is_empty()
            })
        {
            return Err("Invalid stepper driver checkpoint".into());
        }
        Ok(())
    }
}

impl Device for StepperPort {
    fn name(&self) -> &'static str {
        "xpp-stepper-driver"
    }
    fn read(&mut self, cx: &mut Cx<'_>, address: u64, size: u8) -> u64 {
        self.port.read(cx, address, size)
    }
    fn write(&mut self, cx: &mut Cx<'_>, address: u64, size: u8, value: u64) {
        let send = size == 4 && address.wrapping_sub(self.wiring.base) == SEND;
        match self.select {
            Some(select) if send && self.port.register(SELECT) & select != 0 => {
                self.port.complete(value as u32);
                self.command(cx, value as u32 & 0xffff);
            }
            Some(_) => self.port.write(cx, address, size, value),
            None => {
                self.port.write(cx, address, size, value);
                if send {
                    self.command(cx, value as u32 & 0xffff);
                }
            }
        }
    }
    fn advance(&mut self, cx: &mut Cx<'_>) {
        let now = cx.now();
        for index in 0..self.state.motors.len() {
            while self.state.motors[index].next.is_some_and(|at| now >= at) {
                self.step(cx, index);
            }
        }
    }
    fn next_deadline(&self, _now: u64) -> Option<u64> {
        self.state.motors.iter().filter_map(|m| m.next).min()
    }
    fn pollable(&self, address: u64, size: u8) -> bool {
        self.port.pollable(address, size)
    }
    fn save(&self) -> Value {
        json!({ "port": self.port.save(), "state": self.state })
    }
    fn restore(&mut self, value: &Value) -> Result<(), String> {
        let state: State =
            serde_json::from_value(value["state"].clone()).map_err(|e| e.to_string())?;
        self.check(&state)?;
        self.port.restore(&value["port"])?;
        self.state = state;
        Ok(())
    }
    /// The port is a child.
    fn checkpoint(&self) -> Result<fujimod_emulator_devices::checkpoint::Checkpoint, String> {
        Ok(
            fujimod_emulator_devices::checkpoint::Checkpoint::encode(self.name(), &self.state)?
                .with_children(vec![self.port.checkpoint()?]),
        )
    }
    fn validate_checkpoint(
        &self,
        saved: &fujimod_emulator_devices::checkpoint::Checkpoint,
    ) -> Result<(), String> {
        if saved.children().len() != 1 || !saved.blobs().is_empty() {
            return Err("Stepper driver checkpoint parts differ".into());
        }
        let state: State = saved.decode(self.name())?;
        self.check(&state)?;
        self.port.validate_checkpoint(&saved.children()[0])
    }
    fn restore_checkpoint(
        &mut self,
        saved: &fujimod_emulator_devices::checkpoint::Checkpoint,
    ) -> Result<(), String> {
        self.validate_checkpoint(saved)?;
        self.state = saved.decode(self.name())?;
        self.port.restore_checkpoint(&saved.children()[0])
    }
    fn fingerprint(&self) -> Result<Value, String> {
        Ok(self.checkpoint()?.state())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_emulator_devices::test_host::{TestHost, advance, write};
    use fujimod_emulator_ip::socionext::gpio::Pins;

    const BASE: u64 = 0xfff2_c000;
    const BUSY: Pad = Pad {
        bank: 0,
        pin: 7,
        line: 7,
    };
    const SENSOR: Pad = Pad {
        bank: 0,
        pin: 3,
        line: 3,
    };

    fn driver() -> (StepperPort, SharedPins) {
        let pins = Pins::new([0; 16]);
        let driver = StepperPort::new(
            Wiring {
                base: BASE,
                motors: vec![
                    Motor {
                        command: 0x2000,
                        busy: Some(BUSY),
                        sensor: Some((SENSOR, 2)),
                        home: None,
                    },
                    Motor {
                        command: 0xa000,
                        busy: None,
                        sensor: None,
                        home: None,
                    },
                ],
            },
            Timing { step: 10 },
            pins.clone(),
            ExternalLines::default(),
        )
        .unwrap();
        (driver, pins)
    }
    fn level(pins: &SharedPins, pad: Pad) -> bool {
        pins.lock().unwrap().input(pad.bank, pad.pin)
    }

    #[test]
    fn a_counted_move_holds_busy_and_steps_the_sensor() {
        let (mut d, pins) = driver();
        let mut h = TestHost::new();
        // X100F 2.12 focus word 0x280e: start, forward, 14 steps.
        write(&mut d, &mut h, BASE + SEND, 0x280e);
        assert!(level(&pins, BUSY));
        assert_eq!(d.next_deadline(0), Some(10));
        advance(&mut d, &mut h, 20);
        assert!(level(&pins, SENSOR), "two steps change the sensor once");
        advance(&mut d, &mut h, 139);
        assert!(level(&pins, BUSY));
        advance(&mut d, &mut h, 140);
        assert!(!level(&pins, BUSY));
        assert_eq!(d.state.motors[0].position, 14);
        assert_eq!(d.next_deadline(140), None);
    }

    #[test]
    fn a_home_sensor_rises_at_its_position_and_falls_back_before_it() {
        const HOME: Pad = Pad {
            bank: 0,
            pin: 11,
            line: 11,
        };
        let pins = Pins::new([0; 16]);
        let lines = ExternalLines::default();
        let mut d = StepperPort::new(
            Wiring {
                base: BASE,
                motors: vec![Motor {
                    command: 0x2000,
                    busy: Some(BUSY),
                    sensor: None,
                    home: Some(Home {
                        pad: HOME,
                        rise: 3,
                        fall: 3,
                    }),
                }],
            },
            Timing { step: 10 },
            pins.clone(),
            lines.clone(),
        )
        .unwrap();
        let mut h = TestHost::new();
        assert!(
            !level(&pins, HOME),
            "position 0 is before the home position"
        );
        // Forward 4 steps: the sensor rises on the third.
        write(&mut d, &mut h, BASE + SEND, 0x2804);
        advance(&mut d, &mut h, 20);
        assert!(!level(&pins, HOME));
        advance(&mut d, &mut h, 30);
        assert!(level(&pins, HOME));
        assert_ne!(lines.levels() & 1 << HOME.line, 0);
        advance(&mut d, &mut h, 40);
        assert_eq!(d.state.motors[0].position, 4);
        // Back 2 steps: position 2 is before it again.
        write(&mut d, &mut h, BASE + SEND, 0x2c02);
        advance(&mut d, &mut h, 50);
        assert!(level(&pins, HOME), "position 3 still reads high");
        advance(&mut d, &mut h, 60);
        assert!(!level(&pins, HOME));
        assert_eq!(d.state.motors[0].position, 2);
    }

    #[test]
    fn a_home_sensor_falls_only_below_its_lower_position() {
        const HOME: Pad = Pad {
            bank: 0,
            pin: 11,
            line: 11,
        };
        let pins = Pins::new([0; 16]);
        let lines = ExternalLines::default();
        let mut d = StepperPort::new(
            Wiring {
                base: BASE,
                motors: vec![Motor {
                    command: 0x2000,
                    busy: Some(BUSY),
                    sensor: None,
                    home: Some(Home {
                        pad: HOME,
                        rise: 3,
                        fall: 2,
                    }),
                }],
            },
            Timing { step: 10 },
            pins.clone(),
            lines.clone(),
        )
        .unwrap();
        let mut h = TestHost::new();
        // Forward 4 steps: the sensor rises at position 3.
        write(&mut d, &mut h, BASE + SEND, 0x2804);
        advance(&mut d, &mut h, 30);
        assert!(level(&pins, HOME));
        advance(&mut d, &mut h, 40);
        // Back 4 steps: positions 3 and 2 still read high, 1 is below the fall.
        write(&mut d, &mut h, BASE + SEND, 0x2c04);
        advance(&mut d, &mut h, 60);
        assert_eq!(d.state.motors[0].position, 2);
        assert!(
            level(&pins, HOME),
            "position 2 has not dropped below the fall"
        );
        advance(&mut d, &mut h, 70);
        assert!(!level(&pins, HOME));
        assert_eq!(lines.levels() & 1 << HOME.line, 0);
        advance(&mut d, &mut h, 80);
        assert_eq!(d.state.motors[0].position, 0);
        // Forward to position 2: between the two positions it stays low.
        write(&mut d, &mut h, BASE + SEND, 0x2802);
        advance(&mut d, &mut h, 100);
        assert_eq!(d.state.motors[0].position, 2);
        assert!(!level(&pins, HOME), "position 2 has not reached the rise");
    }

    #[test]
    fn a_home_sensor_falls_at_or_before_it_rises() {
        let motor = Motor {
            command: 0x2000,
            busy: Some(BUSY),
            sensor: None,
            home: Some(Home {
                pad: Pad {
                    bank: 0,
                    pin: 11,
                    line: 11,
                },
                rise: 3,
                fall: 4,
            }),
        };
        assert!(
            StepperPort::new(
                Wiring {
                    base: BASE,
                    motors: vec![motor],
                },
                Timing { step: 10 },
                Pins::new([0; 16]),
                ExternalLines::default(),
            )
            .is_err()
        );
    }

    #[test]
    fn a_home_sensor_needs_its_own_pad() {
        let motor = Motor {
            command: 0x2000,
            busy: Some(BUSY),
            sensor: None,
            home: Some(Home {
                pad: BUSY,
                rise: 3,
                fall: 3,
            }),
        };
        assert!(
            StepperPort::new(
                Wiring {
                    base: BASE,
                    motors: vec![motor],
                },
                Timing { step: 10 },
                Pins::new([0; 16]),
                ExternalLines::default(),
            )
            .is_err()
        );
    }

    #[test]
    fn a_run_lasts_until_a_word_without_start() {
        let (mut d, pins) = driver();
        let mut h = TestHost::new();
        // 0x2c00: start, reverse, no count: a run.
        write(&mut d, &mut h, BASE + SEND, 0x2c00);
        advance(&mut d, &mut h, 1000);
        assert!(level(&pins, BUSY));
        assert_eq!(d.state.motors[0].position, -100);
        // 0x2402: start clear, the run stops.
        write(&mut d, &mut h, BASE + SEND, 0x2402);
        assert!(!level(&pins, BUSY));
        advance(&mut d, &mut h, 2000);
        assert_eq!(d.state.motors[0].steps, 100);
    }

    #[test]
    fn settings_and_other_motors_leave_motor_a_alone() {
        let (mut d, pins) = driver();
        let mut h = TestHost::new();
        for word in [0x0461, 0x1081, 0xd554, 0xa800] {
            write(&mut d, &mut h, BASE + SEND, word);
        }
        assert_eq!(d.state.settings, 3);
        assert!(!level(&pins, BUSY));
        assert_eq!(d.state.motors[1].starts, 1);
        advance(&mut d, &mut h, 100);
        assert_eq!(d.state.motors[1].position, 10);
    }

    #[test]
    fn busy_and_sensor_reach_their_external_lines() {
        let pins = Pins::new([0; 16]);
        let lines = ExternalLines::default();
        let mut d = StepperPort::new(
            Wiring {
                base: BASE,
                motors: vec![Motor {
                    command: 0x2000,
                    busy: Some(BUSY),
                    sensor: None,
                    home: None,
                }],
            },
            Timing { step: 10 },
            pins,
            lines.clone(),
        )
        .unwrap();
        let mut h = TestHost::new();
        write(&mut d, &mut h, BASE + SEND, 0x2801);
        assert_eq!(lines.levels(), 1 << BUSY.line);
        advance(&mut d, &mut h, 10);
        assert_eq!(lines.levels(), 0);
    }

    #[test]
    fn a_shared_port_routes_words_by_chip_select() {
        use crate::serial::{DiscoveryPort, PEER_REGISTERS, Peer};
        use fujimod_emulator_devices::test_host::read;
        let (d, pins) = driver();
        let mut registers = vec![0; PEER_REGISTERS];
        registers[0x41] = 0x5a;
        let port = DiscoveryPort::attached(BASE, Peer::Registers(registers)).unwrap();
        let mut d = d.sharing(port, 2).unwrap();
        let mut h = TestHost::new();
        // Select 1: the register-file peer answers 0x4100 with register 0x41.
        write(&mut d, &mut h, BASE + SELECT, 1);
        write(&mut d, &mut h, BASE + SEND, 0x4100);
        assert_eq!(read(&mut d, &mut h, BASE + SEND), 0x5a);
        // A motor A word under select 1 is the peer's, not the driver's.
        write(&mut d, &mut h, BASE + SEND, 0x2805);
        assert_eq!(d.state.motors[0].starts, 0);
        // Select 2: the driver takes the word, which reads back unchanged.
        write(&mut d, &mut h, BASE + SELECT, 2);
        write(&mut d, &mut h, BASE + SEND, 0x2805);
        assert_eq!(read(&mut d, &mut h, BASE + SEND), 0x2805);
        assert_eq!(read(&mut d, &mut h, BASE + 0x28) & 4, 4);
        assert!(level(&pins, BUSY));
        advance(&mut d, &mut h, 50);
        assert!(!level(&pins, BUSY));
        assert_eq!(d.state.motors[0].position, 5);
    }

    #[test]
    fn counted_moves_queue_and_each_ends_with_a_falling_busy_edge() {
        let pins = Pins::new([0; 16]);
        let lines = ExternalLines::default();
        let mut d = StepperPort::new(
            Wiring {
                base: BASE,
                motors: vec![Motor {
                    command: 0x2000,
                    busy: Some(BUSY),
                    sensor: None,
                    home: None,
                }],
            },
            Timing { step: 10 },
            pins.clone(),
            lines,
        )
        .unwrap();
        let mut h = TestHost::new();
        // Three moves of 3 steps sent back to back.
        for _ in 0..3 {
            write(&mut d, &mut h, BASE + SEND, 0x2803);
        }
        assert_eq!(d.state.motors[0].queued.len(), 2);
        let mut falls = 0;
        let mut was = level(&pins, BUSY);
        for now in (5..=200).step_by(5) {
            advance(&mut d, &mut h, now);
            let high = level(&pins, BUSY);
            falls += usize::from(was && !high);
            was = high;
        }
        assert_eq!(falls, 3);
        assert_eq!(d.state.motors[0].position, 9);
        assert_eq!(d.state.motors[0].starts, 3);
        // A word without the start bit drops what is queued.
        write(&mut d, &mut h, BASE + SEND, 0x2805);
        write(&mut d, &mut h, BASE + SEND, 0x2805);
        write(&mut d, &mut h, BASE + SEND, 0x2000);
        assert!(d.state.motors[0].queued.is_empty());
        assert!(!level(&pins, BUSY));
    }

    #[test]
    fn checkpoint_resumes_queued_moves() {
        use fujimod_emulator_devices::test_host::assert_exact_restore;
        let (mut d, _) = driver();
        let mut h = TestHost::new();
        for _ in 0..3 {
            write(&mut d, &mut h, BASE + SEND, 0x2803);
        }
        advance(&mut d, &mut h, 35);
        assert!(d.state.motors[0].resting);
        assert_exact_restore(&mut d, |d| {
            let mut h = TestHost::new();
            advance(d, &mut h, 120);
        });
    }

    #[test]
    fn an_encoder_follows_the_motor_into_its_pads_and_counter() {
        use crate::timer::{InputRule, TickTimers};
        let (d, pins) = driver();
        // Rest phase from the pads' levels: A high, B high is ordinal 2.
        pins.lock().unwrap().set_input(1, 0, true);
        pins.lock().unwrap().set_input(1, 1, true);
        let mut t = TickTimers::new(&[])
            .unwrap()
            .with_inputs(&[(0, InputRule::PhaseA), (9, InputRule::EveryEdge)])
            .unwrap();
        let encoder = Encoder {
            phases: [(1, 0), (1, 1)],
            steps_per_edge: 2,
        };
        let mut d = d.with_encoder(0, encoder, t.counter_inputs()).unwrap();
        t.access(0, 0, 4, true, 0xfdfe_0201).unwrap();
        let mut h = TestHost::new();
        // 12 steps forward: 6 edges.
        write(&mut d, &mut h, BASE + SEND, 0x280c);
        advance(&mut d, &mut h, 120);
        assert_eq!(t.count_at(9, 0), Some(6));
        assert_eq!(t.count_at(0, 0), Some(3));
        // Ordinal 2 + 6 = 0: both phases low.
        assert!(!pins.lock().unwrap().input(1, 0));
        assert!(!pins.lock().unwrap().input(1, 1));
        // 8 steps back: 4 more edges, phase A counts down twice.
        write(&mut d, &mut h, BASE + SEND, 0x2c08);
        advance(&mut d, &mut h, 220);
        assert_eq!(t.count_at(9, 0), Some(10));
        assert_eq!(t.count_at(0, 0), Some(1));
        let (d, _) = driver();
        assert!(
            d.with_encoder(2, encoder, TickTimers::new(&[]).unwrap().counter_inputs())
                .is_err()
        );
    }

    #[test]
    fn motor_travel_counts_independently_of_focus_and_survives_restore() {
        use crate::timer::{InputRule, TickTimers};
        let (driver, _) = driver();
        let mut timer = TickTimers::new(&[])
            .unwrap()
            .with_inputs(&[(9, InputRule::EveryEdge), (10, InputRule::Pulse)])
            .unwrap();
        let mut d = driver
            .with_encoder(
                0,
                Encoder {
                    phases: [(1, 0), (1, 1)],
                    steps_per_edge: 2,
                },
                timer.counter_inputs(),
            )
            .unwrap()
            .with_step_counter(1, 10, 2, timer.counter_inputs())
            .unwrap();
        let mut h = TestHost::new();
        // Both channels are running. One movement must not increment the other.
        timer.access(0, 0, 4, true, 0xf9ff_0600).unwrap();
        write(&mut d, &mut h, BASE + SEND, 0x2806);
        advance(&mut d, &mut h, 60);
        assert_eq!(timer.count_at(9, 60), Some(3));
        assert_eq!(timer.count_at(10, 60), Some(0));
        write(&mut d, &mut h, BASE + SEND, 0xa836);
        advance(&mut d, &mut h, 370);
        assert_eq!(timer.count_at(10, 370), Some(15));
        // A checkpoint one step into the divider must keep the pending half.
        let saved_driver = d.save();
        let saved_timer = timer.save();
        advance(&mut d, &mut h, 600);
        assert_eq!(timer.count_at(10, 600), Some(27));
        d.restore(&saved_driver).unwrap();
        timer.restore(&saved_timer).unwrap();
        let mut h = TestHost::new();
        advance(&mut d, &mut h, 380);
        assert_eq!(timer.count_at(10, 380), Some(16));
        advance(&mut d, &mut h, 600);
        assert_eq!(timer.count_at(10, 600), Some(27));
        write(&mut d, &mut h, BASE + SEND, 0xac40);
        advance(&mut d, &mut h, 1240);
        assert_eq!(timer.count_at(10, 1240), Some(59));
        assert_eq!(timer.count_at(9, 1240), Some(3));
    }

    #[test]
    fn a_travel_counter_needs_a_motor_a_divisor_and_its_own_input() {
        use crate::timer::{InputRule, TickTimers};
        let inputs = TickTimers::new(&[])
            .unwrap()
            .with_inputs(&[(9, InputRule::EveryEdge), (10, InputRule::Pulse)])
            .unwrap()
            .counter_inputs();
        for (motor, channel, divisor) in [(2, 10, 2), (1, 9, 2), (1, 10, 0), (1, 11, 2)] {
            assert!(
                driver()
                    .0
                    .with_step_counter(motor, channel, divisor, inputs.clone())
                    .is_err()
            );
        }
        let d = driver()
            .0
            .with_step_counter(1, 10, 2, inputs.clone())
            .unwrap();
        assert!(d.with_step_counter(0, 10, 2, inputs).is_err());
    }

    #[test]
    fn a_shared_port_needs_select_bits_and_the_same_base() {
        use crate::serial::DiscoveryPort;
        let (d, _) = driver();
        assert!(d.sharing(DiscoveryPort::new(BASE).unwrap(), 0).is_err());
        let (d, _) = driver();
        assert!(
            d.sharing(DiscoveryPort::new(BASE + 0x1000).unwrap(), 2)
                .is_err()
        );
    }

    #[test]
    fn invalid_wiring_refuses() {
        let pins = Pins::new([0; 16]);
        let motor = |command| Motor {
            command,
            busy: None,
            sensor: None,
            home: None,
        };
        for motors in [
            vec![],
            vec![motor(0x2001)],
            vec![motor(0x2000), motor(0x2000)],
        ] {
            assert!(
                StepperPort::new(
                    Wiring { base: BASE, motors },
                    Timing { step: 1 },
                    pins.clone(),
                    ExternalLines::default()
                )
                .is_err()
            );
        }
    }

    #[test]
    fn checkpoint_resumes_a_moving_motor() {
        use fujimod_emulator_devices::test_host::assert_exact_restore;
        let (mut d, _) = driver();
        let mut h = TestHost::new();
        write(&mut d, &mut h, BASE + SEND, 0x2c00);
        advance(&mut d, &mut h, 35);
        assert_exact_restore(&mut d, |d| {
            let mut h = TestHost::new();
            advance(d, &mut h, 90);
        });
    }
}
