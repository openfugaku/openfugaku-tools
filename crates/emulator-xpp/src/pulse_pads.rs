//! GPIO input pads that follow tick timer pulse outputs.
//!
//! Each declared output is a timer channel whose pulses reach a pad of the
//! body: the pad leaves its rest level at each pulse start for the pulse's duty
//! and returns to it, and reaches its external interrupt line through
//! [`ExternalLines`]. The pulses come from the timer through
//! [`PulseOutputs`]; which pad a channel reaches is declared, not decoded. The
//! rest level is the pad's declared reset level.
use crate::resets::{ExternalLines, LINES};
use crate::stepper::Pad;
use crate::timer::PulseOutputs;
use fujimod_emulator_devices::{Cx, Device};
use fujimod_emulator_ip::socionext::gpio::SharedPins;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PadState {
    /// Start of the last pulse the pad followed.
    last: Option<u64>,
    /// Tick the pad returns to its rest level while a pulse is active.
    active_until: Option<u64>,
    pulses: u64,
}

pub struct PulsePads {
    outputs: Vec<(usize, Pad)>,
    timer: PulseOutputs,
    pins: SharedPins,
    lines: ExternalLines,
    /// Each output's pad level between pulses.
    rest: Vec<bool>,
    state: Vec<PadState>,
}

impl PulsePads {
    pub fn new(
        outputs: Vec<(usize, Pad)>,
        timer: PulseOutputs,
        pins: SharedPins,
        lines: ExternalLines,
    ) -> Result<Self, String> {
        if outputs.is_empty()
            || outputs
                .iter()
                .any(|(c, p)| !timer.declares(*c) || p.bank >= 16 || p.pin >= 16 || p.line >= LINES)
        {
            return Err("Invalid timer pulse pads".into());
        }
        for (_, p) in &outputs {
            lines.connect(pins.clone(), p.line, p.bank, p.pin)?;
        }
        let rest = {
            let pins = pins.lock().unwrap();
            outputs
                .iter()
                .map(|(_, p)| pins.input(p.bank, p.pin))
                .collect()
        };
        Ok(Self {
            rest,
            state: vec![PadState::default(); outputs.len()],
            outputs,
            timer,
            pins,
            lines,
        })
    }

    /// Start of the next pulse output `n` has not followed: the last pulse
    /// the timer passed, else its next one, else (the timer not yet past the
    /// pulse the pad followed) one period after it.
    fn due(&self, n: usize) -> Option<u64> {
        let pulses = self.timer.pulses(self.outputs[n].0)?;
        let last = self.state[n].last;
        match pulses.previous {
            Some(previous) if last.is_none_or(|l| previous > l) => Some(previous),
            _ if last.is_none_or(|l| pulses.next > l) => Some(pulses.next),
            _ => last.and_then(|l| l.checked_add(pulses.period)),
        }
    }

    fn set(&self, n: usize, active: bool) {
        let pad = self.outputs[n].1;
        self.pins
            .lock()
            .unwrap()
            .set_input(pad.bank, pad.pin, self.rest[n] != active);
    }
}

impl Device for PulsePads {
    fn name(&self) -> &'static str {
        "xpp-pulse-pads"
    }
    fn read(&mut self, cx: &mut Cx<'_>, _address: u64, _size: u8) -> u64 {
        cx.unmodeled();
        0
    }
    fn write(&mut self, cx: &mut Cx<'_>, _address: u64, _size: u8, _value: u64) {
        cx.unmodeled();
    }
    fn advance(&mut self, cx: &mut Cx<'_>) {
        let now = cx.now();
        for n in 0..self.outputs.len() {
            loop {
                let fall = self.state[n].active_until.filter(|&t| t <= now);
                let start = self.due(n).filter(|&t| t <= now);
                match (fall, start) {
                    (Some(f), s) if s.is_none_or(|s| f <= s) => {
                        self.state[n].active_until = None;
                        self.set(n, false);
                    }
                    (_, Some(s)) => {
                        let duty = self
                            .timer
                            .pulses(self.outputs[n].0)
                            .map_or(1, |p| p.duty.max(1));
                        self.state[n].last = Some(s);
                        self.state[n].pulses += 1;
                        self.state[n].active_until = Some(s.saturating_add(duty));
                        self.set(n, true);
                    }
                    _ => break,
                }
                self.lines.update(cx);
            }
        }
    }
    fn next_deadline(&self, _now: u64) -> Option<u64> {
        (0..self.outputs.len())
            .flat_map(|n| [self.state[n].active_until, self.due(n)])
            .flatten()
            .min()
    }
    fn save(&self) -> Value {
        serde_json::to_value(&self.state).unwrap()
    }
    fn restore(&mut self, value: &Value) -> Result<(), String> {
        let state: Vec<PadState> =
            serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        if state.len() != self.outputs.len() {
            return Err("Invalid timer pulse pads checkpoint".into());
        }
        self.state = state;
        Ok(())
    }
    fn checkpoint(&self) -> Result<fujimod_emulator_devices::checkpoint::Checkpoint, String> {
        fujimod_emulator_devices::checkpoint::Checkpoint::encode(self.name(), &self.state)
    }
    fn validate_checkpoint(
        &self,
        saved: &fujimod_emulator_devices::checkpoint::Checkpoint,
    ) -> Result<(), String> {
        if !saved.children().is_empty() || !saved.blobs().is_empty() {
            return Err("Timer pulse pads checkpoint parts differ".into());
        }
        let state: Vec<PadState> = saved.decode(self.name())?;
        if state.len() != self.outputs.len() {
            return Err("Invalid timer pulse pads checkpoint".into());
        }
        Ok(())
    }
    fn restore_checkpoint(
        &mut self,
        saved: &fujimod_emulator_devices::checkpoint::Checkpoint,
    ) -> Result<(), String> {
        self.validate_checkpoint(saved)?;
        self.state = saved.decode(self.name())?;
        Ok(())
    }
    fn fingerprint(&self) -> Result<Value, String> {
        Ok(self.checkpoint()?.state())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timer::TickTimers;
    use fujimod_emulator_devices::test_host::{TestHost, advance};
    use fujimod_emulator_ip::socionext::gpio::Pins;

    const PAD: Pad = Pad {
        bank: 0,
        pin: 3,
        line: 3,
    };

    /// Kernel 0x5a348 on channel 8: pulse mode, period 100, duty 10, start.
    fn start(t: &mut TickTimers, now: u64) {
        t.access(now, 0x30, 4, true, 0x15000).unwrap();
        t.access(now, 0x180, 4, true, 100).unwrap();
        t.access(now, 0x184, 4, true, 99).unwrap();
        t.access(now, 0x188, 4, true, 10).unwrap();
        t.access(now, 0, 4, true, 0xfeff_0100).unwrap();
    }

    #[test]
    fn a_pad_follows_each_pulse_of_its_channel() {
        let mut t = TickTimers::new(&[]).unwrap().with_outputs(&[8]).unwrap();
        let pins = Pins::new([0; 16]);
        let lines = ExternalLines::default();
        let mut d = PulsePads::new(
            vec![(8, PAD)],
            t.pulse_outputs(),
            pins.clone(),
            lines.clone(),
        )
        .unwrap();
        let mut h = TestHost::new();
        assert_eq!(d.next_deadline(0), None);
        start(&mut t, 0);
        let first = d.next_deadline(0).unwrap();
        assert_eq!(first, 101);
        // The pad before the timer at the first pulse.
        advance(&mut d, &mut h, first);
        t.tick(first);
        assert!(pins.lock().unwrap().input(0, 3));
        assert_eq!(lines.levels(), 1 << PAD.line);
        advance(&mut d, &mut h, first + 10);
        assert!(!pins.lock().unwrap().input(0, 3));
        // Before the timer reaches its expiry the pad predicts the next pulse.
        assert_eq!(d.next_deadline(first + 10), Some(first + 100));
        // The timer before the pad at the second.
        t.tick(first + 100);
        advance(&mut d, &mut h, first + 100);
        assert_eq!(d.state[0].pulses, 2);
        // Stopping the channel stops the pulses.
        t.access(first + 105, 0, 4, true, 0xfeff_0000).unwrap();
        advance(&mut d, &mut h, first + 300);
        assert_eq!(d.state[0].pulses, 2);
        assert!(!pins.lock().unwrap().input(0, 3));
    }

    #[test]
    fn a_pad_resting_high_reads_low_during_each_pulse() {
        let mut t = TickTimers::new(&[]).unwrap().with_outputs(&[8]).unwrap();
        let mut levels = [0; 16];
        levels[PAD.bank] = 1 << PAD.pin;
        let pins = Pins::new(levels);
        let mut d = PulsePads::new(
            vec![(8, PAD)],
            t.pulse_outputs(),
            pins.clone(),
            ExternalLines::default(),
        )
        .unwrap();
        let mut h = TestHost::new();
        let high = || pins.lock().unwrap().input(PAD.bank, PAD.pin);
        assert!(high());
        start(&mut t, 0);
        let first = d.next_deadline(0).unwrap();
        t.tick(first);
        advance(&mut d, &mut h, first);
        assert!(!high());
        // Stopped during a pulse, the pad still returns to its rest level.
        t.access(first + 5, 0, 4, true, 0xfeff_0000).unwrap();
        advance(&mut d, &mut h, first + 10);
        assert!(high());
        advance(&mut d, &mut h, first + 300);
        assert!(high());
        assert_eq!(d.state[0].pulses, 1);
    }

    #[test]
    fn a_pad_needs_a_declared_output() {
        let t = TickTimers::new(&[]).unwrap().with_outputs(&[8]).unwrap();
        let pins = Pins::new([0; 16]);
        assert!(
            PulsePads::new(
                vec![(7, PAD)],
                t.pulse_outputs(),
                pins.clone(),
                ExternalLines::default()
            )
            .is_err()
        );
        assert!(PulsePads::new(vec![], t.pulse_outputs(), pins, ExternalLines::default()).is_err());
    }
}
