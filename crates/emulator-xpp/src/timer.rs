//! X-Processor Pro tick timer: 16 decrementing channels.
//!
//! Control word +0: bit `16 + n` clear selects channel `n`, bit `n` then
//! starts or stops it. Per-channel configuration words sit at `+0x10 + n*4`
//! and retain writes; bit 4 selects one-shot counting, which stops the channel
//! at its expiry (X-T20 2.11 kernel 0x59710 sets it for mode 1, and 0x5a1b4
//! then writes reload 0). Channel blocks at `+0x100 + n*0x10` hold the count,
//! the reload and two retained words. The counting law is the XP4 one.
//!
//! An external input counts pulses or the edges of a two-phase position
//! encoder instead of the clock while its configuration bit 16 is
//! clear (X100F 2.12 kernel 0x596ac: bit 16 set selects the internal clock,
//! and the input modes 0x5a4e4, 0x5a5b8 and 0x5a68c clear it). Starting the
//! channel keeps the count written at +0x100 + n*0x10; each input edge then
//! changes it by the channel's declared rule, and reading the count word
//! returns it. Which input pins a channel counts and its edge rule are
//! declared, not decoded from configuration bits 9..8 and 1..0; a compare
//! match raises nothing.
//!
//! A channel declared as a pulse output publishes its pulses while it runs on
//! the internal clock with bits 13..12 = 1 (kernel 0x5a348, the pulse mode:
//! reload period - 1, compare word +0x08 the duty): a pulse starts at each
//! expiry and lasts the duty's ticks. The pulses reach a pad through
//! [`PulseOutputs`]; which pad is declared.
use fujimod_emulator_xp4_io::interval_timers::Counter;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, OnceLock};

/// Register window size in bytes.
pub const WINDOW: u32 = 0x200;
const CHANNELS: usize = 16;
/// Configuration bit selecting one-shot counting.
const ONE_SHOT: u32 = 1 << 4;
/// Configuration bit selecting the internal clock; clear, an external input.
const INTERNAL_CLOCK: u32 = 1 << 16;

/// How an external input channel counts its edges.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InputRule {
    /// One count up per edge of either phase.
    EveryEdge,
    /// One count per edge of phase A, up when the encoder moves forward and
    /// down when it moves back: half the edges, signed.
    PhaseA,
    /// One count up per pulse on the channel's own input.
    Pulse,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InputChannel {
    channel: usize,
    rule: InputRule,
    running: bool,
    count: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InputState {
    /// The encoder's Gray-code phase, 0..3: (A, B) = 00, 10, 11, 01.
    phase: Option<u8>,
    channels: Vec<InputChannel>,
}

/// External devices report phases or pulses through this connection.
/// The timer owns the state and checkpoints it.
#[derive(Clone, Default)]
pub struct CounterInputs(Arc<Mutex<InputState>>);

impl CounterInputs {
    pub(crate) fn has_pulse_input(&self, channel: usize) -> bool {
        self.0
            .lock()
            .unwrap()
            .channels
            .iter()
            .any(|c| c.channel == channel && c.rule == InputRule::Pulse)
    }

    pub(crate) fn pulse(&self, channel: usize) {
        let mut state = self.0.lock().unwrap();
        if let Some(c) = state
            .channels
            .iter_mut()
            .find(|c| c.running && c.channel == channel && c.rule == InputRule::Pulse)
        {
            c.count = c.count.wrapping_add(1);
        }
    }

    /// The encoder now reads `phase` (0..3, Gray order). A change to a
    /// neighbouring phase is one edge; the first report sets the rest phase.
    pub fn encoder_phase(&self, phase: u8) -> Result<(), String> {
        if phase > 3 {
            return Err("Invalid encoder phase".into());
        }
        let mut state = self.0.lock().unwrap();
        let Some(old) = state.phase.replace(phase) else {
            return Ok(());
        };
        let step = phase.wrapping_sub(old) & 3;
        let forward = match step {
            0 => return Ok(()),
            1 => true,
            3 => false,
            _ => return Err("Encoder phase skipped an edge".into()),
        };
        // Phase A changes between ordinals 0/1 and 2/3.
        let a_changed = gray(old).0 != gray(phase).0;
        for c in state.channels.iter_mut().filter(|c| c.running) {
            c.count = match c.rule {
                InputRule::EveryEdge => c.count.wrapping_add(1),
                InputRule::PhaseA if a_changed && forward => c.count.wrapping_add(1),
                InputRule::PhaseA if a_changed => c.count.wrapping_sub(1),
                InputRule::PhaseA | InputRule::Pulse => c.count,
            };
        }
        Ok(())
    }
}

impl Serialize for CounterInputs {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.lock().unwrap().serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for CounterInputs {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        InputState::deserialize(deserializer).map(|s| Self(Arc::new(Mutex::new(s))))
    }
}

/// The schedule of a running pulse output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pulses {
    /// Tick of the next pulse start the timer has not reached.
    pub next: u64,
    /// Ticks from one pulse start to the next.
    pub period: u64,
    /// Ticks a pulse lasts.
    pub duty: u64,
    /// Start of the last pulse the timer passed, if it passed one.
    pub previous: Option<u64>,
}

/// The connection a pad receives to the timer's pulse-output channels. The
/// schedules derive from the timer's registers, so they are not checkpointed.
#[derive(Clone, Default)]
pub struct PulseOutputs(Arc<Mutex<Vec<Output>>>);

#[derive(Clone, Copy)]
struct Output {
    channel: usize,
    pulses: Option<Pulses>,
    previous: Option<u64>,
}

impl PulseOutputs {
    /// The schedule of output channel `channel` while it runs.
    pub fn pulses(&self, channel: usize) -> Option<Pulses> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .find(|o| o.channel == channel)
            .and_then(|o| o.pulses)
    }
    pub fn declares(&self, channel: usize) -> bool {
        self.0.lock().unwrap().iter().any(|o| o.channel == channel)
    }
}

/// Levels of phases A and B at Gray ordinal `phase`.
pub fn gray(phase: u8) -> (bool, bool) {
    match phase & 3 {
        0 => (false, false),
        1 => (true, false),
        2 => (true, true),
        _ => (false, true),
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TickTimers {
    counters: Vec<Counter>,
    irqs: Vec<Option<usize>>,
    configuration: Vec<u32>,
    retained: Vec<[u32; 2]>,
    // Repeated scheduler queries see the same minimum until a counter
    // starts, stops, reloads from a count write or expires.
    #[serde(skip)]
    next_event: OnceLock<Option<u64>>,
    /// External input channels shared with their physical sources.
    #[serde(default, skip_serializing_if = "CounterInputs::is_unused")]
    inputs: CounterInputs,
    /// Pulse-output channels; published after every change.
    #[serde(skip)]
    outputs: PulseOutputs,
}

impl CounterInputs {
    fn is_unused(&self) -> bool {
        *self.0.lock().unwrap() == InputState::default()
    }
}

impl TickTimers {
    pub fn new(routes: &[(usize, usize)]) -> Result<Self, String> {
        let mut irqs = vec![None; CHANNELS];
        for &(channel, irq) in routes {
            if channel >= CHANNELS || irqs[channel].replace(irq).is_some() {
                return Err("Invalid X-Processor Pro timer route".into());
            }
        }
        Ok(Self {
            counters: vec![Counter::default(); CHANNELS],
            irqs,
            configuration: vec![0; CHANNELS],
            retained: vec![[0; 2]; CHANNELS],
            next_event: OnceLock::new(),
            inputs: CounterInputs::default(),
            outputs: PulseOutputs::default(),
        })
    }
    /// Declare channels whose pulse output reaches a pad.
    pub fn with_outputs(self, channels: &[usize]) -> Result<Self, String> {
        let mut outputs = Vec::new();
        for &channel in channels {
            if channel >= CHANNELS || outputs.iter().any(|o: &Output| o.channel == channel) {
                return Err("Invalid X-Processor Pro timer pulse output".into());
            }
            outputs.push(Output {
                channel,
                pulses: None,
                previous: None,
            });
        }
        *self.outputs.0.lock().unwrap() = outputs;
        self.publish();
        Ok(self)
    }
    /// The connection a pad follows the pulse outputs through.
    pub fn pulse_outputs(&self) -> PulseOutputs {
        self.outputs.clone()
    }
    /// Whether channel `channel`'s pulses reach a pad.
    pub fn drives_pad(&self, channel: usize) -> bool {
        self.outputs.declares(channel)
    }
    /// Publish each pulse-output channel's schedule.
    fn publish(&self) {
        let mut outputs = self.outputs.0.lock().unwrap();
        for o in outputs.iter_mut() {
            let c = &self.counters[o.channel];
            let configuration = self.configuration[o.channel];
            let previous = o.previous;
            o.pulses = c
                .next
                .filter(|_| configuration & INTERNAL_CLOCK != 0 && (configuration >> 12) & 3 == 1)
                .map(|next| Pulses {
                    next,
                    period: u64::from(c.reload) + 1,
                    duty: u64::from(self.retained[o.channel][0]),
                    previous,
                });
        }
    }
    /// Declare channels that count external edges by `rule` while their
    /// internal clock bit is clear.
    pub fn with_inputs(self, inputs: &[(usize, InputRule)]) -> Result<Self, String> {
        let mut channels: Vec<InputChannel> = Vec::new();
        for &(channel, rule) in inputs {
            if channel >= CHANNELS || channels.iter().any(|c| c.channel == channel) {
                return Err("Invalid X-Processor Pro timer encoder input".into());
            }
            channels.push(InputChannel {
                channel,
                rule,
                running: false,
                count: 0,
            });
        }
        self.inputs.0.lock().unwrap().channels = channels;
        Ok(self)
    }
    /// The connection for encoder phases and travel pulses.
    pub fn counter_inputs(&self) -> CounterInputs {
        self.inputs.clone()
    }
    /// Take `state`'s values, keeping this model's encoder connection.
    pub fn adopt(&mut self, state: Self) -> Result<(), String> {
        self.check(&state)?;
        let inputs = std::mem::take(&mut *state.inputs.0.lock().unwrap());
        let link = self.inputs.clone();
        let outputs = self.outputs.clone();
        *self = Self {
            inputs: link,
            outputs,
            ..state
        };
        *self.inputs.0.lock().unwrap() = inputs;
        self.publish();
        Ok(())
    }
    /// Whether channel `n` counts an external input now.
    fn input_mode(&self, channel: usize) -> bool {
        self.configuration[channel] & INTERNAL_CLOCK == 0
            && self
                .inputs
                .0
                .lock()
                .unwrap()
                .channels
                .iter()
                .any(|c| c.channel == channel)
    }
    fn with_input<T>(&self, channel: usize, f: impl FnOnce(&mut InputChannel) -> T) -> Option<T> {
        let mut state = self.inputs.0.lock().unwrap();
        state
            .channels
            .iter_mut()
            .find(|c| c.channel == channel)
            .map(f)
    }
    pub fn save(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap()
    }
    pub fn restore(&mut self, value: &serde_json::Value) -> Result<(), String> {
        let state: Self = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        self.adopt(state)
    }
    /// Whether `state` is a possible state of these timers: same interrupt
    /// wiring, channel shape and enable/deadline agreement.
    pub fn check(&self, state: &Self) -> Result<(), String> {
        if state.irqs != self.irqs
            || state.counters.len() != CHANNELS
            || state.configuration.len() != CHANNELS
            || state.retained.len() != CHANNELS
            || state.counters.iter().any(|c| c.enabled != c.next.is_some())
            || {
                let declared = |s: &Self| {
                    s.inputs
                        .0
                        .lock()
                        .unwrap()
                        .channels
                        .iter()
                        .map(|c| (c.channel, c.rule))
                        .collect::<Vec<_>>()
                };
                declared(state) != declared(self)
            }
        {
            return Err("Invalid X-Processor Pro timer checkpoint".into());
        }
        Ok(())
    }
    pub fn next_event_tick(&self, _now: u64) -> Option<u64> {
        *self
            .next_event
            .get_or_init(|| self.counters.iter().filter_map(|c| c.next).min())
    }
    pub fn count_at(&self, channel: usize, now: u64) -> Option<u32> {
        if channel < CHANNELS && self.input_mode(channel) {
            return self.with_input(channel, |c| c.count);
        }
        self.counters.get(channel).map(|counter| counter.value(now))
    }
    pub fn irq(&self, channel: usize) -> Option<usize> {
        self.irqs.get(channel).copied().flatten()
    }
    pub fn next_of(&self, channel: usize) -> Option<u64> {
        self.counters.get(channel).and_then(|counter| counter.next)
    }
    /// Apply expiries already due on one channel without reporting its line.
    /// Used when a pulse that changed nothing is later allowed to matter again.
    pub fn catch_up(&mut self, channel: usize, now: u64) {
        let Some(counter) = self.counters.get_mut(channel) else {
            return;
        };
        if !counter.expire(now) {
            return;
        }
        if self.configuration[channel] & ONE_SHOT != 0 {
            counter.value = 0;
            counter.enabled = false;
            counter.next = None;
        }
    }
    pub fn next_interrupt_tick(&self, mut admits: impl FnMut(usize) -> bool) -> Option<u64> {
        self.counters
            .iter()
            .enumerate()
            .filter_map(|(n, c)| c.next.filter(|_| self.irqs[n].is_some_and(&mut admits)))
            .min()
    }
    pub fn tick(&mut self, now: u64) -> Vec<usize> {
        if self
            .next_event_tick(now)
            .is_none_or(|deadline| now < deadline)
        {
            return Vec::new();
        }
        self.next_event.take();
        let mut fired = Vec::new();
        let mut outputs = self.outputs.0.lock().unwrap();
        for (channel, c) in self.counters.iter_mut().enumerate() {
            let expiry = c.next;
            if !c.expire(now) {
                continue;
            }
            if let Some(o) = outputs.iter_mut().find(|o| o.channel == channel) {
                o.previous = expiry;
            }
            if self.configuration[channel] & ONE_SHOT != 0 {
                c.value = 0;
                c.enabled = false;
                c.next = None;
            }
            if let Some(irq) = self.irqs[channel] {
                fired.push(irq);
            }
        }
        drop(outputs);
        self.publish();
        fired
    }
    pub fn access(
        &mut self,
        now: u64,
        offset: u32,
        size: u32,
        write: bool,
        value: u32,
    ) -> Result<u32, String> {
        let result = self.register(now, offset, size, write, value);
        if write {
            self.publish();
        }
        result
    }
    fn register(
        &mut self,
        now: u64,
        offset: u32,
        size: u32,
        write: bool,
        value: u32,
    ) -> Result<u32, String> {
        if size != 4 || offset & 3 != 0 {
            return Err("X-Processor Pro timer needs aligned words".into());
        }
        match offset {
            0 => {
                if write {
                    self.next_event.take();
                    let select = !(value >> 16) & 0xffff;
                    for channel in 0..CHANNELS {
                        if select & (1 << channel) == 0 {
                            continue;
                        }
                        let start = value & (1 << channel) != 0;
                        if self.input_mode(channel) {
                            self.with_input(channel, |c| c.running = start);
                        } else {
                            self.counters[channel].enable(now, start);
                        }
                    }
                }
                let state = self.inputs.0.lock().unwrap();
                let inputs = state
                    .channels
                    .iter()
                    .filter(|c| c.running)
                    .fold(0, |bits, c| bits | 1 << c.channel);
                Ok(self
                    .counters
                    .iter()
                    .enumerate()
                    .fold(inputs, |bits, (i, c)| bits | (u32::from(c.enabled) << i)))
            }
            0x10..0x50 => {
                let word = &mut self.configuration[((offset - 0x10) / 4) as usize];
                if write {
                    *word = value;
                }
                Ok(*word)
            }
            0x100..WINDOW => {
                let channel = ((offset - 0x100) / 0x10) as usize;
                if offset & 0xc == 0 && self.input_mode(channel) {
                    return Ok(self
                        .with_input(channel, |c| {
                            if write {
                                c.count = value;
                            }
                            c.count
                        })
                        .unwrap_or(0));
                }
                let c = &mut self.counters[channel];
                match offset & 0xc {
                    0 => {
                        if write {
                            self.next_event.take();
                            c.load(now, value);
                        }
                        Ok(c.value(now))
                    }
                    4 => {
                        if write {
                            c.reload = value;
                        }
                        Ok(c.reload)
                    }
                    slot => {
                        let word = &mut self.retained[channel][((slot - 8) / 4) as usize];
                        if write {
                            *word = value;
                        }
                        Ok(*word)
                    }
                }
            }
            _ => Err(format!(
                "Unsupported X-Processor Pro timer offset {offset:#x}"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleared_high_bit_selects_a_channel_and_its_route_fires() {
        let mut t = TickTimers::new(&[(15, 63)]).unwrap();
        t.access(100, 0x1f0, 4, true, 9).unwrap();
        t.access(100, 0x1f4, 4, true, 9).unwrap();
        t.access(100, 0x4c, 4, true, 0x10000).unwrap();
        t.access(100, 0, 4, true, 0x7fff8000).unwrap();
        assert_eq!(t.access(100, 0x4c, 4, false, 0).unwrap(), 0x10000);
        assert_eq!(t.next_event_tick(100), Some(110));
        assert_eq!(t.access(105, 0x1f0, 4, false, 0).unwrap(), 4);
        assert_eq!(t.tick(110), vec![63]);
        // 0xfeff0100 selects only channel 8, leaving channel 15 running.
        t.access(110, 0, 4, true, 0xfeff0100).unwrap();
        assert_eq!(t.access(110, 0, 4, false, 0).unwrap(), 0x8100);
        t.access(110, 0, 4, true, 0x7fff0000).unwrap();
        assert_eq!(t.access(110, 0, 4, false, 0).unwrap(), 0x0100);
        t.access(110, 0x1f8, 4, true, 5).unwrap();
        assert_eq!(t.access(110, 0x1f8, 4, false, 0).unwrap(), 5);
        let mut resumed = TickTimers::new(&[(15, 63)]).unwrap();
        resumed.restore(&t.save()).unwrap();
        assert_eq!(resumed.save(), t.save());
        assert!(
            TickTimers::new(&[(15, 64)])
                .unwrap()
                .restore(&t.save())
                .is_err()
        );
        assert!(t.access(110, WINDOW, 4, false, 0).is_err());
        assert!(TickTimers::new(&[(16, 63)]).is_err());
    }

    #[test]
    fn encoder_input_channels_count_edges_while_the_clock_bit_is_clear() {
        let t = TickTimers::new(&[])
            .unwrap()
            .with_inputs(&[(0, InputRule::PhaseA), (9, InputRule::EveryEdge)])
            .unwrap();
        let mut t = t;
        let encoder = t.counter_inputs();
        encoder.encoder_phase(2).unwrap();
        // Kernel 0x5a5b8: input configuration (bit 16 clear), count 0, start.
        for (channel, block) in [(0u32, 0x100u32), (9, 0x190)] {
            t.access(0, 0x10 + 4 * channel, 4, true, 0x4c).unwrap();
            t.access(0, block, 4, true, 0).unwrap();
        }
        t.access(0, 0, 4, true, 0xfdfe_0201).unwrap();
        assert_eq!(t.access(0, 0, 4, false, 0).unwrap(), 0x201);
        assert_eq!(t.next_event_tick(0), None);
        // Five edges forward from phase 2: 3, 0, 1, 2, 3.
        for phase in [3, 0, 1, 2, 3] {
            encoder.encoder_phase(phase).unwrap();
        }
        assert_eq!(t.access(5, 0x190, 4, false, 0).unwrap(), 5);
        // Phase A changes on 2->3, 0->1 and 2->3.
        assert_eq!(t.access(5, 0x100, 4, false, 0).unwrap(), 3);
        // Back eight edges: every edge counts up, phase A down four times.
        for phase in [2, 1, 0, 3, 2, 1, 0, 3] {
            encoder.encoder_phase(phase).unwrap();
        }
        assert_eq!(t.count_at(9, 9), Some(13));
        assert_eq!(t.count_at(0, 9), Some(-1i32 as u32));
        // Stopped, the count holds.
        t.access(9, 0, 4, true, 0xfdfe_0000).unwrap();
        encoder.encoder_phase(0).unwrap();
        assert_eq!(t.count_at(9, 9), Some(13));
        assert!(encoder.encoder_phase(2).is_err());
        // A restore keeps the encoder's connection.
        let saved = t.save();
        let mut resumed = TickTimers::new(&[])
            .unwrap()
            .with_inputs(&[(0, InputRule::PhaseA), (9, InputRule::EveryEdge)])
            .unwrap();
        let link = resumed.counter_inputs();
        resumed.restore(&saved).unwrap();
        resumed.access(9, 0, 4, true, 0xfdff_0200).unwrap();
        link.encoder_phase(1).unwrap();
        assert_eq!(resumed.count_at(9, 9), Some(14));
        // Declared inputs must match.
        assert!(TickTimers::new(&[]).unwrap().restore(&saved).is_err());
        // With the clock bit set the channel counts the clock.
        t.access(9, 0x34, 4, true, 0x10000).unwrap();
        t.access(9, 0x190, 4, true, 7).unwrap();
        t.access(9, 0, 4, true, 0xfdff_0200).unwrap();
        assert_eq!(t.next_event_tick(9), Some(17));
    }

    #[test]
    fn travel_inputs_count_only_their_own_pulses_while_started() {
        let mut t = TickTimers::new(&[])
            .unwrap()
            .with_inputs(&[
                (9, InputRule::EveryEdge),
                (10, InputRule::Pulse),
                (11, InputRule::Pulse),
            ])
            .unwrap();
        let inputs = t.counter_inputs();
        t.access(0, 0x1a0, 4, true, u32::MAX).unwrap();
        inputs.pulse(10);
        assert_eq!(t.count_at(10, 0), Some(u32::MAX));
        t.access(0, 0, 4, true, 0xf1ff_0e00).unwrap();
        inputs.pulse(10);
        inputs.pulse(10);
        inputs.pulse(9);
        assert_eq!(t.count_at(10, 0), Some(1));
        assert_eq!(t.count_at(9, 0), Some(0));
        assert_eq!(t.count_at(11, 0), Some(0));
        assert_eq!(t.next_event_tick(0), None);
        t.access(0, 0, 4, true, 0xfbff_0000).unwrap();
        inputs.pulse(10);
        assert_eq!(t.count_at(10, 0), Some(1));
        // This channel also supplies ordinary clock delays between moves.
        t.access(0, 0x38, 4, true, 0x1001e).unwrap();
        t.access(0, 0x1a0, 4, true, 7).unwrap();
        t.access(0, 0, 4, true, 0xfbff_0400).unwrap();
        inputs.pulse(10);
        assert_eq!(t.next_event_tick(0), Some(8));
        assert!(t.tick(8).is_empty());
        t.access(8, 0x38, 4, true, 0xe).unwrap();
        assert_eq!(t.count_at(10, 8), Some(1));
    }

    #[test]
    fn cached_deadlines_follow_pulse_output_writes_and_expiry() {
        let mut t = TickTimers::new(&[]).unwrap().with_outputs(&[0]).unwrap();
        let pad = t.pulse_outputs();
        t.access(0, 0x10, 4, true, INTERNAL_CLOCK | 0x1000).unwrap();
        t.access(0, 0x100, 4, true, 9).unwrap();
        t.access(0, 0x104, 4, true, 9).unwrap();
        t.access(0, 0, 4, true, 0xfffe_0001).unwrap();
        assert_eq!(t.next_event_tick(0), Some(10));
        assert!(t.tick(2).is_empty());
        t.access(2, 0x100, 4, true, 4).unwrap();
        assert_eq!(t.next_event_tick(2), Some(7));
        assert_eq!(pad.pulses(0).unwrap().next, 7);
        assert!(t.tick(7).is_empty());
        assert_eq!(t.next_event_tick(7), Some(17));
        assert_eq!(pad.pulses(0).unwrap().previous, Some(7));
        t.access(8, 0, 4, true, 0xfffe_0000).unwrap();
        assert_eq!(t.next_event_tick(8), None);
        assert_eq!(pad.pulses(0), None);
    }

    #[test]
    fn one_shot_channel_fires_once_and_stops() {
        let mut t = TickTimers::new(&[(12, 60)]).unwrap();
        // Kernel 0x5a1b4 for mode 1: one-shot bit, count, reload 0, start.
        t.access(0, 0x40, 4, true, 0x10010).unwrap();
        t.access(0, 0x1c0, 4, true, 9).unwrap();
        t.access(0, 0x1c4, 4, true, 0).unwrap();
        assert_eq!(t.next_event_tick(0), None);
        t.access(0, 0, 4, true, 0xefff1000).unwrap();
        assert_eq!(t.next_event_tick(0), Some(10));
        assert_eq!(t.tick(12), vec![60]);
        assert_eq!(t.next_event_tick(12), None);
        assert_eq!(t.tick(20), Vec::<usize>::new());
        assert_eq!(t.access(20, 0, 4, false, 0).unwrap(), 0);
        assert_eq!(t.access(20, 0x1c0, 4, false, 0).unwrap(), 0);
        let mut resumed = TickTimers::new(&[(12, 60)]).unwrap();
        resumed.restore(&t.save()).unwrap();
        // A periodic channel (bit 4 clear) keeps its reload period.
        t.access(20, 0x40, 4, true, 0x10000).unwrap();
        t.access(20, 0x1c0, 4, true, 4).unwrap();
        t.access(20, 0x1c4, 4, true, 4).unwrap();
        t.access(20, 0, 4, true, 0xefff1000).unwrap();
        assert_eq!(t.tick(25), vec![60]);
        assert_eq!(t.next_event_tick(25), Some(30));
        assert!(t.tick(26).is_empty());
        assert_eq!(t.access(26, 0x1c0, 4, true, 9).unwrap(), 9);
        assert_eq!(t.next_event_tick(26), Some(36));
        t.restore(&resumed.save()).unwrap();
        assert_eq!(t.next_event_tick(26), None);
    }
}
