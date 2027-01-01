//! XP5 input-capture banks.
//! Without a declared sequencer only disabled/reset and idle readback are
//! supported: active capture configuration refuses and no samples, cause bits
//! or deadlines are invented.
//!
//! With a declared sequencer, one channel runs the companion's position-sensor
//! word stream (X-T5 4.31: capture channel 2, `fa234adc -> ff928044`). The
//! companion core DMAs a 41-word table to the channel's transmit register on
//! every IBIS servo tick (M-core `0x3cd4`, DMA handle `0x4000d`), takes NVIC
//! line 62 (descriptor `0x31fb4`), acknowledges `+0xc & 0x10001` and reads one
//! 32-bit capture from `+0x10` per interrupt (handler `0x31e8`). The first
//! capture carries two 16-bit samples (high, low), the second carries one in
//! its low half; the servo (`0x284cc`) uses them as the three raw stage
//! position samples. The X-H2 5.30 companion runs the same table on capture
//! channel 5 (bank 1 index 0, `fa2340dc -> ff929004`, NVIC line 63, handler
//! `0x31f8`); its words differ from the X-T5's only in bits 31..29 (the X-T5
//! sets bit 31 on its send, sample and pin words, the X-H2 does not), so the
//! operation is bits 28..16. Word meanings below are inferred from those
//! tables, not from a datasheet:
//! - `0x06c1xxxx` sends one 16-bit word to the sensor (starts a sample frame),
//! - `0x06c2xxxx` clocks one 16-bit sample in (shifted into the capture word);
//!   the first one after a sent word reads axis 0, then axes 1 and 2,
//! - `0x0007xxxx` ends a segment: the capture word is latched after
//!   `latency_ns` and the channel interrupt is raised,
//! - every other word (pin and delay steps) is accepted without effect.
//!
//! The sensor is a stage-position model: each axis follows its commanded
//! position through a first-order lag (`position += (command - position) >>
//! lag_shift` per sample frame, at least one count) and reads back as `center - position`,
//! clamped to 16 bits. The command is the rest position from the wiring plus,
//! when `drive_channels` is declared, `drive_gain` times each axis coil's PWM
//! drive: the extended timer channel's compare in force (its fourth word, the
//! one the companion rewrites on every servo tick) minus half its period, so a
//! 50 % duty is zero drive and the sign is the direction of the coil current.
//! The third word is not a zero reference: the companion writes it only while
//! the channel is stopped, with the same value as the fourth (half the period
//! at PWM setup; the duty of that moment when it changes the PWM period, which
//! the X100VI companion does with the servo running), and it stays stale
//! between such writes. X-T5 4.31 sets up period 1744 and both words 872, so
//! there 872 is zero drive either way. This is a spring-like stage: a constant
//! coil drive holds a constant displacement.
//!
//! `drive_gain` has a floor the stage does not choose. The X100VI 1.31 companion
//! subtracts from every raw sample a filtered term proportional to that axis's own
//! coil drive before it uses the sample as a position: on the order of 9 raw counts
//! per PWM count on the two shift axes and 5 on the rotation axis at rest with the
//! default stabilizer parameters. To that firmware the stage moves by `drive_gain`
//! minus that term per PWM count, so a smaller `drive_gain` reads as a stage that
//! moves the wrong way.
use fujimod_emulator_devices::bus::InterruptLine;
use fujimod_emulator_devices::checkpoint::Checkpoint;
use fujimod_emulator_devices::xp5::pins::SharedPins;
use fujimod_emulator_devices::{
    Cx, Device,
    dma::{self, Direction},
};
use fujimod_emulator_ip::socionext::input_capture::Bank;
use fujimod_emulator_parts_memory_lcd::{memory_lcd, panel_word_stream};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// Most captures kept latched or in flight; a guest that never reads them refuses.
const CAPTURE_DEPTH: usize = 16;
/// Opcode of the word that ends a transmitted segment.
const SEGMENT_END_OPCODE: u16 = 0x0007;
/// A sample frame this long after the previous one starts a new settle window
/// (`settle_frames`). The X-T5 4.31 A53 reloads and restarts the companion core
/// at about 24.9 s; its servo then starts again after a pause far longer than
/// this, while the running servo samples every 62.5 us.
const SETTLE_GAP_NS: u64 = 50_000_000;

/// Immediate-acceptance transmit port for a channel without a sequencer.
pub struct TransmitSink;
impl dma::Port for TransmitSink {
    fn request(&self, direction: Direction, _burst: bool) -> Option<u64> {
        (direction == Direction::Transmit).then_some(0)
    }
    fn receive(&mut self, _now: u64, _bytes: u8) -> Result<u64, String> {
        Err("input-capture transmit sink cannot receive".into())
    }
    fn transmit(&mut self, _now: u64, _bytes: u8, _value: u64) -> Result<(), String> {
        // Immediate acceptance with no downstream effect is a session assumption.
        Ok(())
    }
}

/// Wiring of a memory-LCD panel peer fed by one capture channel's transmit
/// register. The declaration names the transmitted opcodes, the panel geometry
/// and the link's bit period, and the channel the stream arrives on. Selection
/// is a declared hardware input, not a guessed mux.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelOptions {
    /// Capture channel whose transmit register receives the panel word stream.
    pub channel: u8,
    /// Bit period of the panel link, in nanoseconds.
    pub bit_period_ns: u64,
    /// Whether the panel's selection input is asserted at reset.
    pub selected_at_reset: bool,
    /// Payload columns.
    pub columns: u16,
    /// Payload rows.
    pub rows: u16,
    /// Width of the row address in a row header's low bits: 8 or 9.
    pub address_bits: u8,
    /// Whether a set pixel bit reads white.
    pub one_is_white: bool,
    /// Initial state of every pixel bit.
    pub initial_high: bool,
    /// Opcodes whose low 16 bits are one panel payload word.
    pub payload_opcodes: Vec<u16>,
    /// Opcodes accepted as capture control words with no panel payload.
    pub control_opcodes: Vec<u16>,
    /// GIC line held while the channel's segment-end status is set. Absent
    /// leaves the status clear and the line unconnected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment_interrupt: Option<u32>,
    /// External edge the firmware waits for before each transfer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pacing: Option<PanelPacing>,
}

/// A free-running external signal on a GPIO pad. Each rising edge pulses `line`
/// while the pad's function selects its external interrupt input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelPacing {
    /// GIC line of the pad's rising edge.
    pub line: u32,
    /// GPIO port and pin of the pad.
    pub port: u8,
    pub pin: u8,
    /// Pad function that selects the external interrupt input.
    pub function: u32,
    /// Time between rising edges, in nanoseconds.
    pub period_ns: u64,
}
impl PanelPacing {
    fn routed(&self, pins: &SharedPins) -> bool {
        let register = usize::from(self.pin / 8) + 3;
        pins.read_registers(|r| {
            r.ports[usize::from(self.port)][register] >> ((self.pin % 8) * 2) & 3 == self.function
        })
    }
}

impl PanelOptions {
    fn validate(&self, channels: u8) -> Result<(), String> {
        let shared = |line: u32| (32..1020).contains(&line);
        if self.channel >= channels
            || self.segment_interrupt.is_some_and(|line| {
                !shared(line) || !self.control_opcodes.contains(&SEGMENT_END_OPCODE)
            })
            || self.pacing.as_ref().is_some_and(|p| {
                !shared(p.line) || p.port >= 20 || p.pin >= 16 || p.function > 3 || p.period_ns == 0
            })
        {
            return Err("invalid input-capture panel wiring".into());
        }
        Ok(())
    }
    fn peer(&self) -> memory_lcd::Options {
        memory_lcd::Options {
            columns: self.columns,
            rows: self.rows,
            address_bits: self.address_bits,
            one_is_white: self.one_is_white,
            initial_high: self.initial_high,
        }
    }
    fn stream(&self) -> panel_word_stream::Options {
        panel_word_stream::Options {
            payload_opcodes: self.payload_opcodes.clone(),
            control_opcodes: self.control_opcodes.clone(),
        }
    }
}

/// The panel channel's segment status and the position in its pacing signal.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PanelEvents {
    /// Status bit 0: a segment-end word has run and is not acknowledged.
    segment_ended: bool,
    irq_published: bool,
    /// Pacing period already seen while the pad is routed; `None` while it is not.
    pacing_period: Option<u64>,
}

/// DMA transmit port of a panel channel that reports its segment ends.
struct PanelPort {
    stream: panel_word_stream::Shared,
    events: Arc<Mutex<PanelEvents>>,
}
impl dma::Port for PanelPort {
    fn request(&self, direction: Direction, burst: bool) -> Option<u64> {
        self.stream.lock().ok()?.request(direction, burst)
    }
    fn receive(&mut self, now: u64, bytes: u8) -> Result<u64, String> {
        self.stream
            .lock()
            .map_err(|_| "input-capture panel poisoned")?
            .receive(now, bytes)
    }
    fn transmit(&mut self, now: u64, bytes: u8, value: u64) -> Result<(), String> {
        self.stream
            .lock()
            .map_err(|_| "input-capture panel poisoned")?
            .transmit(now, bytes, value)?;
        if value >> 16 == u64::from(SEGMENT_END_OPCODE) {
            self.events
                .lock()
                .map_err(|_| "input-capture panel poisoned")?
                .segment_ended = true;
        }
        Ok(())
    }
}

/// A capture channel's routed word stream and the memory LCD peer behind it.
struct Panel {
    options: PanelOptions,
    stream: panel_word_stream::Shared,
    events: Arc<Mutex<PanelEvents>>,
    pins: SharedPins,
}
impl Panel {
    fn port(&self) -> dma::SharedPort {
        if self.options.segment_interrupt.is_none() {
            return panel_word_stream::PanelStream::port(&self.stream);
        }
        Arc::new(Mutex::new(PanelPort {
            stream: self.stream.clone(),
            events: self.events.clone(),
        }))
    }
    fn publish(&self, cx: &mut Cx<'_>) -> Result<(), String> {
        let now = cx.now();
        self.stream
            .lock()
            .map_err(|_| "input-capture panel poisoned")?
            .advance(now)?;
        let mut events = self
            .events
            .lock()
            .map_err(|_| "input-capture panel poisoned")?;
        if let Some(line) = self.options.segment_interrupt
            && events.segment_ended != events.irq_published
        {
            events.irq_published = events.segment_ended;
            cx.set_irq(line, events.segment_ended);
        }
        if let Some(pacing) = &self.options.pacing {
            let period = pacing.routed(&self.pins).then_some(now / pacing.period_ns);
            if let (Some(seen), Some(period)) = (events.pacing_period, period)
                && period > seen
            {
                cx.set_irq(pacing.line, true);
                cx.set_irq(pacing.line, false);
            }
            events.pacing_period = period;
        }
        Ok(())
    }
    fn next_deadline(&self, now: u64) -> Option<u64> {
        let word = self.stream.lock().unwrap().next_deadline();
        let events = self.events.lock().unwrap();
        let interrupt = (self.options.segment_interrupt.is_some()
            && events.segment_ended != events.irq_published)
            .then_some(now);
        let pacing = self.options.pacing.as_ref().and_then(|pacing| {
            match (pacing.routed(&self.pins), events.pacing_period) {
                (true, Some(seen)) => (seen + 1).checked_mul(pacing.period_ns),
                (false, None) => None,
                // The pad's function changed: start or stop following the signal.
                _ => Some(now),
            }
        });
        [word, interrupt, pacing].into_iter().flatten().min()
    }
    fn validate_events(&self, events: &PanelEvents) -> Result<(), String> {
        if self.options.segment_interrupt.is_none()
            && (events.segment_ended || events.irq_published)
            || self.options.pacing.is_none() && events.pacing_period.is_some()
        {
            return Err("input-capture panel events differ from its wiring".into());
        }
        Ok(())
    }
    fn new(options: PanelOptions, channels: u8, pins: SharedPins) -> Result<Self, String> {
        options.validate(channels)?;
        let stream = panel_word_stream::PanelStream::shared(
            options.bit_period_ns,
            options.peer(),
            options.stream(),
        )?;
        // Selection is a declared hardware input; assert its declared reset level.
        stream
            .lock()
            .map_err(|_| "input-capture panel poisoned")?
            .select(0, options.selected_at_reset)?;
        Ok(Self {
            options,
            stream,
            events: Arc::default(),
            pins,
        })
    }
}

/// Wiring of a position-sensor sequencer channel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SequencerOptions {
    /// Capture channel whose transmit register receives the word stream.
    pub channel: u8,
    /// Companion NVIC line raised while a capture is latched.
    pub companion_irq_line: u32,
    /// Delay from the segment-end word to the latched capture.
    pub latency_ns: u64,
    /// Raw sample of each axis at stage position zero.
    pub center: [u16; 3],
    /// Commanded stage position of each axis, in raw counts from center.
    pub rest: [i32; 3],
    /// First-order lag of the stage: `position += (command - position) >> lag_shift`.
    pub lag_shift: u8,
    /// Extended-timer general channel whose PWM drives each axis's coil.
    #[serde(default)]
    pub drive_channels: Option<[u8; 3]>,
    /// Commanded displacement (raw counts) per PWM count of drive from a 50 % duty, per axis.
    #[serde(default)]
    pub drive_gain: [i32; 3],
    /// Host-time saving scenario: after this many sample frames the sensor stops
    /// answering (segment ends latch no capture) until a pause of at least 50 ms
    /// in the frames (a companion restart) opens a new window. The companion servo task then
    /// waits on its sample semaphore with its last, settled errors, as it did
    /// before this model existed. Not a hardware behavior; absent = always answer.
    #[serde(default)]
    pub settle_frames: Option<u64>,
}
/// The settle limit in force: the manifest option, or the host override
/// `XT5_IBIS_SETTLE_FRAMES=N` for quick development runs (read once). The override
/// is a host-time saving only, never hardware behavior; strict records leave it unset.
fn settle_limit(configured: Option<u64>) -> Option<u64> {
    static OVERRIDE: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    configured.or(*OVERRIDE.get_or_init(|| {
        std::env::var("XT5_IBIS_SETTLE_FRAMES")
            .ok()
            .and_then(|value| value.parse().ok())
    }))
}

impl SequencerOptions {
    fn validate(&self, channels: u64) -> Result<(), String> {
        if u64::from(self.channel) >= channels
            || self.latency_ns == 0
            || self.lag_shift > 15
            || self
                .drive_channels
                .is_some_and(|c| c.iter().any(|&n| n >= 6))
            || self.drive_channels.is_none() && self.drive_gain != [0; 3]
            || self.drive_gain.iter().any(|g| g.unsigned_abs() > 0x100)
        {
            return Err("invalid input-capture sequencer wiring".into());
        }
        if self.rest.iter().any(|r| r.unsigned_abs() > 0x8000) {
            return Err("input-capture sequencer rest position exceeds the sample range".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SequencerState {
    /// Samples shifted in since the last segment end.
    shift: u32,
    /// Samples read since the last command word (selects the axis).
    reads: u8,
    /// Last 16-bit word sent to the sensor.
    command: Option<u16>,
    /// Latched captures waiting for their latency: (due tick, value).
    in_flight: VecDeque<(u64, u32)>,
    /// Captures visible at `+0x10`, oldest first.
    ready: VecDeque<u32>,
    /// Stage position of each axis in raw counts from center.
    position: [i32; 3],
    irq_published: bool,
    words: u64,
    frames: u64,
    captures: u64,
    /// Frames since the current settle window opened, and the last frame's tick.
    #[serde(default)]
    window_frames: u64,
    #[serde(default)]
    last_frame: Option<u64>,
}

/// The sequencer state shared by the channel registers and its DMA port.
pub struct Sequencer {
    options: SequencerOptions,
    state: SequencerState,
    pwm: Option<crate::timer::PwmOutputs>,
}
impl Sequencer {
    pub fn new(
        options: SequencerOptions,
        channels: u64,
        pwm: Option<crate::timer::PwmOutputs>,
    ) -> Result<Self, String> {
        options.validate(channels)?;
        if options.drive_channels.is_some() && pwm.is_none() {
            return Err("input-capture sequencer drive needs the extended timer outputs".into());
        }
        Ok(Self {
            state: SequencerState {
                position: options.rest,
                ..Default::default()
            },
            options,
            pwm,
        })
    }
    /// The coil drive of an axis in half PWM counts: twice the compare in force minus
    /// the period, so a 50 % duty is zero drive whatever the period (an odd period has
    /// its zero between two counts).
    fn drive_halves(&self, axis: usize) -> i64 {
        match (&self.options.drive_channels, &self.pwm) {
            (Some(channels), Some(pwm)) => {
                let words = pwm.lock().unwrap()[usize::from(channels[axis])];
                2 * words[3] as i64 - words[1] as i64
            }
            _ => 0,
        }
    }
    /// The coil drive of an axis in whole PWM counts from a 50 % duty, towards zero.
    fn drive(&self, axis: usize) -> i64 {
        self.drive_halves(axis) / 2
    }
    fn command(&self, axis: usize) -> i32 {
        (self.options.rest[axis] as i64
            + self.options.drive_gain[axis] as i64 * self.drive_halves(axis) / 2)
            .clamp(-0x8000, 0x8000) as i32
    }
    /// What the stage is being told to do now, for a stopped-board observation: each axis's
    /// coil drive and the position that drive commands. Reading it changes nothing.
    fn stage(&self) -> serde_json::Value {
        serde_json::json!({
            "drive": [self.drive(0), self.drive(1), self.drive(2)],
            "command": [self.command(0), self.command(1), self.command(2)],
        })
    }
    fn sample(&self, axis: usize) -> u16 {
        (i32::from(self.options.center[axis]) - self.state.position[axis]).clamp(0, 0xffff) as u16
    }
    fn step_stage(&mut self) {
        for axis in 0..3 {
            let error = self.command(axis) - self.state.position[axis];
            // Round away from zero so the stage settles exactly on its command.
            let step = error >> self.options.lag_shift;
            self.state.position[axis] += if step == 0 { error.signum() } else { step };
        }
    }
    /// One word from the companion's DMA stream.
    fn word(&mut self, now: u64, word: u32) -> Result<(), String> {
        self.state.words += 1;
        match (word & 0x1fff_ffff) >> 16 {
            0x06c1 => {
                self.state.command = Some(word as u16);
                self.state.reads = 0;
            }
            0x06c2 => {
                let axis = usize::from(self.state.reads);
                if axis >= 3 {
                    return Err("position sensor read past its three axes".into());
                }
                if axis == 0 {
                    // One stage step per sample frame, before its first sample.
                    self.step_stage();
                    self.state.frames += 1;
                    if self
                        .state
                        .last_frame
                        .is_some_and(|at| now.saturating_sub(at) >= SETTLE_GAP_NS)
                    {
                        self.state.window_frames = 0;
                    }
                    self.state.window_frames += 1;
                    self.state.last_frame = Some(now);
                }
                self.state.reads += 1;
                self.state.shift = (self.state.shift << 16) | u32::from(self.sample(axis));
            }
            0x0007
                if settle_limit(self.options.settle_frames)
                    .is_some_and(|limit| self.state.window_frames > limit) =>
            {
                self.state.shift = 0;
            }
            0x0007 => {
                if self.state.in_flight.len() + self.state.ready.len() >= CAPTURE_DEPTH {
                    return Err("input-capture sequencer captures were not read".into());
                }
                let due = now
                    .checked_add(self.options.latency_ns)
                    .ok_or("input-capture sequencer deadline overflow")?;
                self.state
                    .in_flight
                    .push_back((due, std::mem::take(&mut self.state.shift)));
            }
            _ => {}
        }
        Ok(())
    }
    fn advance(&mut self, now: u64) {
        while self
            .state
            .in_flight
            .front()
            .is_some_and(|&(due, _)| due <= now)
        {
            let (_, value) = self.state.in_flight.pop_front().unwrap();
            self.state.ready.push_back(value);
            self.state.captures += 1;
        }
    }
    fn next(&self) -> Option<u64> {
        self.state.in_flight.front().map(|&(due, _)| due)
    }
    fn validate_state(&self, state: &SequencerState) -> Result<(), String> {
        if state.reads > 3
            || state.in_flight.len() + state.ready.len() > CAPTURE_DEPTH
            || state
                .in_flight
                .iter()
                .zip(state.in_flight.iter().skip(1))
                .any(|(a, b)| a.0 > b.0)
            || state.irq_published != (!state.ready.is_empty() && state.irq_published)
            || state.position.iter().any(|p| p.unsigned_abs() > 0x8000)
        {
            return Err("invalid input-capture sequencer checkpoint".into());
        }
        Ok(())
    }
}

/// DMA transmit port of a sequencer channel.
struct SequencerPort(Arc<Mutex<Sequencer>>);
impl dma::Port for SequencerPort {
    fn request(&self, direction: Direction, _burst: bool) -> Option<u64> {
        (direction == Direction::Transmit).then_some(0)
    }
    fn receive(&mut self, _now: u64, _bytes: u8) -> Result<u64, String> {
        Err("input-capture sequencer cannot receive".into())
    }
    fn transmit(&mut self, now: u64, bytes: u8, value: u64) -> Result<(), String> {
        if bytes != 4 || value >> 32 != 0 {
            return Err("input-capture sequencer takes 32-bit words".into());
        }
        self.0
            .lock()
            .map_err(|_| "input-capture sequencer poisoned")?
            .word(now, value as u32)
    }
}

struct Channel {
    options: SequencerOptions,
    engine: Arc<Mutex<Sequencer>>,
    interrupt: InterruptLine,
}

pub struct InputCapture {
    bank: Bank,
    sequencer: Option<Channel>,
    panel: Option<Panel>,
}
impl InputCapture {
    pub fn new(base: u64, channels: u8) -> Result<Self, String> {
        Ok(Self {
            bank: Bank::new(base, channels)?,
            sequencer: None,
            panel: None,
        })
    }
    /// A bank whose `options.channel` runs the position-sensor sequencer on companion `core`.
    pub fn with_sequencer(
        base: u64,
        channels: u8,
        options: SequencerOptions,
        core: usize,
        pwm: Option<crate::timer::PwmOutputs>,
    ) -> Result<Self, String> {
        let bank = Bank::new(base, channels)?;
        let engine = Arc::new(Mutex::new(Sequencer::new(
            options.clone(),
            channels.into(),
            pwm,
        )?));
        Ok(Self {
            bank,
            sequencer: Some(Channel {
                interrupt: InterruptLine::Core {
                    core,
                    line: options.companion_irq_line,
                },
                options,
                engine,
            }),
            panel: None,
        })
    }
    /// Route `options.channel`'s transmit register into a memory LCD panel peer.
    /// `pins` holds the function of the pad a declared pacing signal arrives on.
    pub fn with_panel(mut self, options: PanelOptions, pins: SharedPins) -> Result<Self, String> {
        self.panel = Some(Panel::new(options, self.bank.channels(), pins)?);
        Ok(self)
    }
    /// The DMA transmit port of `channel`: the sequencer or panel peer for its
    /// channel, otherwise an immediate-acceptance sink.
    pub fn transmit_port(&self, channel: u8) -> dma::SharedPort {
        if let Some(s) = &self.sequencer
            && s.options.channel == channel
        {
            return Arc::new(Mutex::new(SequencerPort(s.engine.clone())));
        }
        if let Some(p) = &self.panel
            && p.options.channel == channel
        {
            return p.port();
        }
        Arc::new(Mutex::new(TransmitSink))
    }
    fn sequencer_offset(&self, address: u64) -> Option<u64> {
        let s = self.sequencer.as_ref()?;
        let (channel, offset) = self.bank.channel_register(address)?;
        (channel == s.options.channel).then_some(offset)
    }
    fn panel_offset(&self, address: u64) -> Option<u64> {
        let p = self.panel.as_ref()?;
        let (channel, offset) = self.bank.channel_register(address)?;
        (channel == p.options.channel).then_some(offset)
    }
    fn publish(&self, cx: &mut Cx<'_>) {
        if let Some(s) = &self.sequencer {
            let mut e = s.engine.lock().unwrap();
            e.advance(cx.now());
            let high = !e.state.ready.is_empty();
            if high != e.state.irq_published {
                e.state.irq_published = high;
                if let Err(error) = s.interrupt.drive(cx, high) {
                    cx.fail(error);
                }
            }
        }
        if let Some(p) = &self.panel
            && let Err(error) = p.publish(cx)
        {
            cx.fail(error);
        }
    }
}
/// Checkpointed device state: the sequencer's wiring and state and, when
/// declared, the panel peer's wiring.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sequencer: Option<(SequencerOptions, SequencerState)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    panel: Option<(PanelOptions, PanelEvents)>,
}

impl Device for InputCapture {
    fn checkpoint(&self) -> Result<Checkpoint, String> {
        let sequencer = match &self.sequencer {
            None => None,
            Some(s) => {
                let e = s
                    .engine
                    .lock()
                    .map_err(|_| "input-capture sequencer poisoned")?;
                Some((s.options.clone(), e.state.clone()))
            }
        };
        let panel = match &self.panel {
            None => None,
            Some(p) => {
                let events = p
                    .events
                    .lock()
                    .map_err(|_| "input-capture panel poisoned")?;
                Some((p.options.clone(), events.clone()))
            }
        };
        let state = State { sequencer, panel };
        let mut children = vec![self.bank.checkpoint()?];
        if let Some(p) = &self.panel {
            children.push(
                p.stream
                    .lock()
                    .map_err(|_| "input-capture panel poisoned")?
                    .checkpoint()?,
            );
        }
        Ok(Checkpoint::encode(self.name(), &state)?.with_children(children))
    }
    fn validate_checkpoint(&self, saved: &Checkpoint) -> Result<(), String> {
        let (bank, panel) = match saved.children() {
            [bank] => (bank, None),
            [bank, panel] => (bank, Some(panel)),
            _ => {
                return Err(
                    "input-capture checkpoint requires a bank and at most one panel".into(),
                );
            }
        };
        if !saved.blobs().is_empty() {
            return Err("input-capture checkpoint has unexpected blobs".into());
        }
        self.bank.validate_checkpoint(bank)?;
        let state: State = saved.decode(self.name())?;
        match (&self.sequencer, &state.sequencer) {
            (None, None) => {}
            (Some(s), Some((options, seq_state))) => {
                if options != &s.options {
                    return Err("input-capture sequencer wiring differs".into());
                }
                s.engine
                    .lock()
                    .map_err(|_| "input-capture sequencer poisoned")?
                    .validate_state(seq_state)?;
            }
            _ => return Err("input-capture checkpoint wiring differs".into()),
        }
        match (&self.panel, &state.panel, panel) {
            (None, None, None) => Ok(()),
            (Some(p), Some((options, events)), Some(panel)) => {
                if options != &p.options {
                    return Err("input-capture panel wiring differs".into());
                }
                p.validate_events(events)?;
                p.stream
                    .lock()
                    .map_err(|_| "input-capture panel poisoned")?
                    .validate_checkpoint(panel)
            }
            _ => Err("input-capture checkpoint wiring differs".into()),
        }
    }
    fn restore_checkpoint(&mut self, saved: &Checkpoint) -> Result<(), String> {
        self.validate_checkpoint(saved)?;
        let state: State = saved.decode(self.name())?;
        if let (Some(s), Some((_, seq_state))) = (&self.sequencer, state.sequencer) {
            s.engine
                .lock()
                .map_err(|_| "input-capture sequencer poisoned")?
                .state = seq_state;
        }
        if let (Some(p), Some((_, events))) = (&self.panel, state.panel) {
            p.stream
                .lock()
                .map_err(|_| "input-capture panel poisoned")?
                .restore_checkpoint(&saved.children()[1])?;
            *p.events
                .lock()
                .map_err(|_| "input-capture panel poisoned")? = events;
        }
        self.bank.restore_checkpoint(&saved.children()[0])
    }
    fn name(&self) -> &'static str {
        "input-capture"
    }
    fn read(&mut self, cx: &mut Cx<'_>, address: u64, size: u8) -> u64 {
        let Some(idle) = self.bank.read_word(address, size) else {
            cx.unmodeled();
            return 0;
        };
        if self.bank.channel_register(address).is_none() {
            return u64::from(idle);
        }
        self.publish(cx);
        let value = match (self.sequencer_offset(address), &self.sequencer) {
            (Some(0xc), Some(s)) => u64::from(!s.engine.lock().unwrap().state.ready.is_empty()),
            // Reading the capture consumes it; the next one (if any) keeps the line high.
            (Some(0x10), Some(s)) => u64::from(
                s.engine
                    .lock()
                    .unwrap()
                    .state
                    .ready
                    .pop_front()
                    .unwrap_or(0),
            ),
            _ => u64::from(idle),
        };
        let value = match (self.panel_offset(address), &self.panel) {
            (Some(0xc), Some(p)) => u64::from(p.events.lock().unwrap().segment_ended),
            _ => value,
        };
        self.publish(cx);
        value
    }
    fn write(&mut self, cx: &mut Cx<'_>, address: u64, size: u8, value: u64) {
        if !self.bank.write_word(address, size, value) {
            cx.unmodeled();
        } else if let (Some(0xc), Some(p)) = (self.panel_offset(address), &self.panel)
            && value & 1 != 0
        {
            // The handler acknowledges the segment end by writing its status bit back.
            p.events.lock().unwrap().segment_ended = false;
        }
        if size == 4 && self.bank.channel_register(address).is_some() {
            // The capture FIFO, not a status acknowledgment, clears the line.
            self.publish(cx);
        }
    }
    fn advance(&mut self, cx: &mut Cx<'_>) {
        self.publish(cx);
    }
    fn next_deadline(&self, now: u64) -> Option<u64> {
        let sequencer = self
            .sequencer
            .as_ref()
            .and_then(|s| s.engine.lock().unwrap().next());
        let panel = self.panel.as_ref().and_then(|p| p.next_deadline(now));
        match (sequencer, panel) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
    fn pollable(&self, address: u64, size: u8) -> bool {
        self.bank.read_word(address, size).is_some() && self.sequencer_offset(address) != Some(0x10)
    }
    fn save(&self) -> serde_json::Value {
        let mut state = serde_json::json!({"control": self.bank.control()});
        if let Some(s) = &self.sequencer {
            let e = s.engine.lock().unwrap();
            state["options"] = serde_json::json!(s.options);
            state["state"] = serde_json::json!(e.state);
        }
        if let Some(p) = &self.panel {
            state["panel"] = serde_json::json!(p.options);
            state["panel_events"] = serde_json::json!(*p.events.lock().unwrap());
        }
        state
    }
    /// The checkpoint state; with a sequencer, the stage's present coil drive and commanded
    /// position (`stage`); and with a panel, the rows and updates it has received
    /// (`panel_received`). The drive is the extended timer's state, so the checkpoint omits it.
    fn diagnostic_state(&self) -> serde_json::Value {
        let mut state = self.save();
        if let Some(s) = &self.sequencer {
            state["stage"] = s.engine.lock().unwrap().stage();
        }
        if let Some(p) = &self.panel {
            let stream = p.stream.lock().unwrap();
            state["panel_received"] = serde_json::json!({
                "row_writes": stream.peer().row_writes(),
                "updates": stream.peer().updates(),
            });
        }
        state
    }
    fn restore(&mut self, state: &serde_json::Value) -> Result<(), String> {
        let control = state
            .get("control")
            .and_then(serde_json::Value::as_u64)
            .and_then(|control| u32::try_from(control).ok())
            .ok_or("invalid input-capture state")?;
        self.bank.restore_control(control)?;
        if let Some(s) = &self.sequencer {
            if state["options"] != serde_json::json!(s.options) {
                return Err("input-capture sequencer wiring differs".into());
            }
            let saved: SequencerState =
                serde_json::from_value(state["state"].clone()).map_err(|e| e.to_string())?;
            let mut e = s
                .engine
                .lock()
                .map_err(|_| "input-capture sequencer poisoned")?;
            e.validate_state(&saved)?;
            e.state = saved;
        }
        match &self.panel {
            None => Ok(()),
            Some(p) if state.get("panel") == Some(&serde_json::json!(p.options)) => {
                let events: PanelEvents = serde_json::from_value(state["panel_events"].clone())
                    .map_err(|e| e.to_string())?;
                p.validate_events(&events)?;
                *p.events
                    .lock()
                    .map_err(|_| "input-capture panel poisoned")? = events;
                Ok(())
            }
            Some(_) => Err("input-capture panel wiring differs".into()),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_emulator_devices::dma::Port;
    use fujimod_emulator_devices::test_host::recording::RecordingHost;
    use fujimod_emulator_devices::xp5::pins::Pins;
    use fujimod_emulator_ip::socionext::input_capture::{CHANNEL_STRIDE, CONTROL};
    #[test]
    fn bank_bounds_idle_readback_and_active_capture_refusal() {
        let mut host = RecordingHost::default();
        for (base, channels) in [(0xff928000, 5), (0xff929000, 3)] {
            let mut capture = InputCapture::new(base, channels).unwrap();
            for channel in 0..channels {
                let mut cx = Cx::new(&mut host, 4, 0, 0);
                let at = base + u64::from(channel) * 0x20;
                capture.write(&mut cx, at, 4, 0);
                capture.write(&mut cx, at + 0xc, 4, 0x10001);
                for offset in [0, 4, 0xc, 0x10] {
                    assert_eq!(capture.read(&mut cx, at + offset, 4), 0);
                }
                assert_eq!(cx.refusal(), None);
            }
            let mut cx = Cx::new(&mut host, 0, 0, 0);
            // Bank 0's first word past its channels is the control word.
            capture.read(&mut cx, base + u64::from(channels) * 0x20 + 4, 4);
            assert!(cx.is_unmodeled());
            let mut cx = Cx::new(&mut host, 0, 0, 0);
            capture.write(&mut cx, base, 4, 1);
            assert!(cx.is_unmodeled());
            let mut cx = Cx::new(&mut host, 0, 0, 0);
            capture.read(&mut cx, base, 8);
            assert!(cx.is_unmodeled());
            assert_eq!(capture.next_deadline(0), None);
            assert_eq!(capture.save(), serde_json::json!({ "control": 0 }));
        }
        assert!(host.events.is_empty());
        assert!(host.irqs.is_empty());
    }

    #[test]
    fn bank_control_bits_read_back_and_checkpoint() {
        let mut host = RecordingHost::default();
        for (base, channels) in [(0xff928000, 5), (0xff929000, 3)] {
            let mut capture = InputCapture::new(base, channels).unwrap();
            let control = base + CONTROL;
            let mut cx = Cx::new(&mut host, 0, 0, 0);
            assert_eq!(capture.read(&mut cx, control, 4), 0);
            // Set bit 7 and bit 0, then clear bit 7, as single-bit
            // read-modify-writes.
            for bit in [7, 0] {
                let value = capture.read(&mut cx, control, 4) | 1 << bit;
                capture.write(&mut cx, control, 4, value);
            }
            let value = capture.read(&mut cx, control, 4) & !(1 << 7);
            capture.write(&mut cx, control, 4, value);
            assert_eq!(capture.read(&mut cx, control, 4), 1);
            assert!(capture.pollable(control, 4));
            assert_eq!(cx.refusal(), None);
            assert!(!cx.is_unmodeled());

            let saved = capture.checkpoint().unwrap();
            let mut restored = InputCapture::new(base, channels).unwrap();
            restored.restore_checkpoint(&saved).unwrap();
            assert_eq!(restored.read(&mut cx, control, 4), 1);
            assert_eq!(capture.save(), serde_json::json!({ "control": 1 }));
            restored
                .restore(&serde_json::json!({ "control": 0x80 }))
                .unwrap();
            assert_eq!(restored.read(&mut cx, control, 4), 0x80);
            assert!(
                restored
                    .restore(&serde_json::json!({ "control": 0x100 }))
                    .is_err()
            );

            for (address, size, value) in [
                (control, 4, 0x100),
                (control, 2, 1),
                (control + 4, 4, 0),
                (control - 4, 4, 0),
            ] {
                let mut cx = Cx::new(&mut host, 0, 0, 0);
                capture.write(&mut cx, address, size, value);
                assert!(cx.is_unmodeled(), "{address:#x}/{size}={value:#x}");
            }
            for (address, size) in [(control, 8), (control + 4, 4)] {
                let mut cx = Cx::new(&mut host, 0, 0, 0);
                capture.read(&mut cx, address, size);
                assert!(cx.is_unmodeled(), "{address:#x}/{size}");
            }
            let mut cx = Cx::new(&mut host, 0, 0, 0);
            assert_eq!(capture.read(&mut cx, control, 4), 1);
        }
        assert!(host.events.is_empty());
        assert!(host.irqs.is_empty());
    }

    /// The X-T5 4.31 companion's per-tick table (M-core RAM `0x34adc`, 41 words).
    const TABLE: [u32; 41] = [
        0xc00e0000, 0x0004002a, 0xc0060000, 0xe0060000, 0x00040027, 0xc6c1e5dc, 0xe00e0000,
        0x00040001, 0xc00e0000, 0x0004002a, 0xc0060000, 0x00040027, 0xc6c1ffff, 0x00040001,
        0xc00e0000, 0x0004002a, 0xc0060000, 0x00040027, 0xc6c2ffff, 0x00040001, 0xc00e0000,
        0x0004002a, 0xc0060000, 0x00040027, 0xc6c2ffff, 0x00070000, 0xc0060000, 0xc0060000,
        0xc0060000, 0xc0060000, 0xc0060000, 0xc0060000, 0xc0060000, 0xc0060000, 0xc0060000,
        0x00040018, 0x00040027, 0xc6c2ffff, 0x00040001, 0xc00e0000, 0x00070000,
    ];
    const BASE: u64 = 0xff928000;
    const CHANNEL: u64 = BASE + 2 * 0x20;

    fn options(rest: [i32; 3], lag_shift: u8) -> SequencerOptions {
        SequencerOptions {
            channel: 2,
            companion_irq_line: 62,
            latency_ns: 1000,
            center: [0x8000, 0x8000, 0x8000],
            rest,
            lag_shift,
            drive_channels: None,
            drive_gain: [0; 3],
            settle_frames: None,
        }
    }

    fn stream(port: &dma::SharedPort, now: u64) {
        let mut port = port.lock().unwrap();
        for word in TABLE {
            port.transmit(now, 4, word.into()).unwrap();
        }
    }

    /// The companion handler: acknowledge, then read one capture.
    fn service(capture: &mut InputCapture, host: &mut RecordingHost) -> u32 {
        let mut cx = Cx::new(host, 4, 0, 0);
        let status = capture.read(&mut cx, CHANNEL + 0xc, 4);
        capture.write(&mut cx, CHANNEL + 0xc, 4, status & 0x10001);
        let value = capture.read(&mut cx, CHANNEL + 0x10, 4) as u32;
        capture.write(&mut cx, CHANNEL, 4, 0);
        assert_eq!(cx.refusal(), None);
        assert!(!cx.is_unmodeled());
        value
    }

    #[test]
    fn table_yields_two_captures_with_three_centered_samples() {
        let mut host = RecordingHost::default();
        let mut capture =
            InputCapture::with_sequencer(BASE, 5, options([0; 3], 2), 4, None).unwrap();
        let port = capture.transmit_port(2);
        stream(&port, 100);
        assert_eq!(capture.next_deadline(100), Some(1100));
        host.now = 1100;
        capture.advance(&mut Cx::new(&mut host, 4, 0, 0));
        assert_eq!(host.core_irqs, vec![(4, 62, true)]);
        assert_eq!(service(&mut capture, &mut host), 0x8000_8000);
        // The second capture keeps the line high.
        assert_eq!(host.core_irqs, vec![(4, 62, true)]);
        assert_eq!(service(&mut capture, &mut host) & 0xffff, 0x8000);
        assert_eq!(host.core_irqs, vec![(4, 62, true), (4, 62, false)]);
        assert_eq!(capture.next_deadline(1100), None);
    }

    /// The X-H2 5.30 companion's per-tick table (companion RAM `0x340dc`, 41 words).
    const XH2_TABLE: [u32; 41] = [
        0x000e0000, 0x0004002a, 0x00060000, 0x60060000, 0x00040027, 0x06c1e5dc, 0x600e0000,
        0x00040001, 0x000e0000, 0x0004002a, 0x00060000, 0x00040027, 0x06c1ffff, 0x00040001,
        0x000e0000, 0x0004002a, 0x00060000, 0x00040027, 0x06c2ffff, 0x00040001, 0x000e0000,
        0x0004002a, 0x00060000, 0x00040027, 0x06c2ffff, 0x00070000, 0x00060000, 0x00060000,
        0x00060000, 0x00060000, 0x00060000, 0x00060000, 0x00060000, 0x00060000, 0x00060000,
        0x00040018, 0x00040027, 0x06c2ffff, 0x00040001, 0x000e0000, 0x00070000,
    ];

    #[test]
    fn x_h2_table_differs_only_in_flag_bits_and_yields_the_same_captures() {
        assert!(
            TABLE
                .iter()
                .zip(XH2_TABLE)
                .all(|(t5, h2)| t5 & 0x1fff_ffff == h2 & 0x1fff_ffff)
        );
        assert_ne!(TABLE, XH2_TABLE);
        let frames = |table: [u32; 41]| {
            let mut sequencer = Sequencer::new(options([600, -300, 50], 1), 5, None).unwrap();
            sequencer.state.position = [0; 3];
            let mut captures = vec![];
            for tick in 0..8u64 {
                for word in table {
                    sequencer.word(tick * 10, word).unwrap();
                }
                sequencer.advance(tick * 10 + 1000);
                captures.extend(sequencer.state.ready.drain(..));
            }
            captures
        };
        let xh2 = frames(XH2_TABLE);
        assert_eq!(xh2.len(), 16);
        assert_eq!(xh2, frames(TABLE));
    }

    #[test]
    fn stage_follows_its_command_through_the_lag() {
        let mut host = RecordingHost::default();
        let mut sequencer = Sequencer::new(options([800, -400, 0], 1), 5, None).unwrap();
        sequencer.state.position = [0; 3];
        let mut seen = vec![];
        for tick in 0..20u64 {
            for word in TABLE {
                sequencer.word(tick * 10, word).unwrap();
            }
            sequencer.advance(tick * 10 + 1000);
            let first = sequencer.state.ready.pop_front().unwrap();
            sequencer.state.ready.pop_front().unwrap();
            seen.push((
                (first >> 16) as i32 - 0x8000,
                (first & 0xffff) as i32 - 0x8000,
            ));
        }
        // Samples read back as center - position and converge on the command.
        assert_eq!(seen[0], (-400, 200));
        assert!(
            seen.windows(2)
                .all(|w| w[1].0 <= w[0].0 && w[1].1 >= w[0].1)
        );
        assert_eq!(*seen.last().unwrap(), (-800, 400));
        let _ = &mut host;
    }

    #[test]
    fn stage_displacement_follows_the_coil_pwm_drive() {
        let pwm: crate::timer::PwmOutputs = Default::default();
        let mut wiring = options([0; 3], 0);
        wiring.drive_channels = Some([2, 4, 0]);
        wiring.drive_gain = [16, -8, 4];
        assert!(Sequencer::new(wiring.clone(), 5, None).is_err());
        let mut sequencer = Sequencer::new(wiring, 5, Some(pwm.clone())).unwrap();
        let frame = |sequencer: &mut Sequencer| {
            for word in TABLE {
                sequencer.word(0, word).unwrap();
            }
            sequencer.advance(1000);
            let first = sequencer.state.ready.pop_front().unwrap();
            let second = sequencer.state.ready.pop_front().unwrap();
            [(first >> 16) as u16, first as u16, second as u16]
        };
        // No period yet: no drive.
        assert_eq!(frame(&mut sequencer), [0x8000; 3]);
        // Zero drive: the compare in force is half the period.
        for n in [0, 2, 4] {
            pwm.lock().unwrap()[n] = [0, 1744, 872, 872];
        }
        assert_eq!(frame(&mut sequencer), [0x8000; 3]);
        pwm.lock().unwrap()[2][3] = 882; // +10 counts on axis 0
        pwm.lock().unwrap()[4][3] = 862; // -10 counts on axis 1
        pwm.lock().unwrap()[0][3] = 1743;
        assert_eq!(
            frame(&mut sequencer),
            [0x8000 - 160, 0x8000 - 80, 0x8000 - 3484]
        );
        // The observation reports the drive and the position it commands, not the lagging stage.
        assert_eq!(
            sequencer.stage(),
            serde_json::json!({"drive": [10, -10, 871], "command": [160, 80, 3484]})
        );
        // A new period moves zero drive to its half; the third word, last written while
        // the channel was stopped, is no reference (here it holds a saturated old duty).
        pwm.lock().unwrap()[2] = [242, 1449, 1448, 724];
        pwm.lock().unwrap()[4] = [483, 1449, 0, 725];
        pwm.lock().unwrap()[0] = [1449, 1449, 292, 1448];
        assert_eq!(
            frame(&mut sequencer),
            [0x8000 + 8, 0x8000 + 4, 0x8000 - 2894]
        );
        assert_eq!(
            sequencer.stage(),
            serde_json::json!({"drive": [0, 0, 723], "command": [-8, -4, 2894]})
        );
    }

    #[test]
    fn settled_sensor_stops_answering_after_its_frame_limit() {
        let mut wiring = options([0; 3], 2);
        wiring.settle_frames = Some(2);
        let mut sequencer = Sequencer::new(wiring, 5, None).unwrap();
        let mut captures = vec![];
        for tick in 0..4u64 {
            for word in TABLE {
                sequencer.word(tick * 100, word).unwrap();
            }
            sequencer.advance(tick * 100 + 1000);
            captures.push(sequencer.state.ready.drain(..).count());
        }
        assert_eq!(captures, [2, 2, 0, 0]);
        assert_eq!(sequencer.next(), None);
        // After a companion restart (a long pause) the sensor answers again.
        for tick in 0..3u64 {
            let at = SETTLE_GAP_NS + 400 + tick * 100;
            for word in TABLE {
                sequencer.word(at, word).unwrap();
            }
            sequencer.advance(at + 1000);
            captures.push(sequencer.state.ready.drain(..).count());
        }
        assert_eq!(captures, [2, 2, 0, 0, 2, 2, 0]);
    }

    #[test]
    fn checkpoint_round_trips_in_flight_and_ready_captures() {
        let mut host = RecordingHost::default();
        let mut capture =
            InputCapture::with_sequencer(BASE, 5, options([0; 3], 2), 4, None).unwrap();
        stream(&capture.transmit_port(2), 0);
        host.now = 1000;
        capture.advance(&mut Cx::new(&mut host, 4, 0, 0));
        stream(&capture.transmit_port(2), 1000);
        let saved = capture.checkpoint().unwrap();
        let mut fresh = InputCapture::with_sequencer(BASE, 5, options([0; 3], 2), 4, None).unwrap();
        fresh.restore_checkpoint(&saved).unwrap();
        assert_eq!(fresh.checkpoint().unwrap(), saved);
        assert_eq!(fresh.next_deadline(1000), Some(2000));
        let other = InputCapture::with_sequencer(BASE, 5, options([1, 0, 0], 2), 4, None).unwrap();
        assert!(other.validate_checkpoint(&saved).is_err());
        assert!(
            InputCapture::new(BASE, 5)
                .unwrap()
                .validate_checkpoint(&saved)
                .is_err()
        );
    }

    #[test]
    fn checkpoint_requires_the_same_bank_geometry_with_or_without_a_sequencer() {
        for sequencer in [false, true] {
            let bank = |base, channels| {
                if sequencer {
                    InputCapture::with_sequencer(base, channels, options([0; 3], 2), 4, None)
                } else {
                    InputCapture::new(base, channels)
                }
                .unwrap()
            };
            let saved = bank(BASE, 5).checkpoint().unwrap();
            assert!(bank(BASE, 5).validate_checkpoint(&saved).is_ok());
            for (base, channels) in [(BASE + 0x1000, 5), (BASE, 3)] {
                let mut different = bank(base, channels);
                assert_eq!(
                    different.restore_checkpoint(&saved).unwrap_err(),
                    "input-capture checkpoint wiring differs"
                );
            }
        }
    }

    #[test]
    fn unread_captures_and_bad_words_refuse() {
        let mut sequencer = Sequencer::new(options([0; 3], 2), 5, None).unwrap();
        let mut port = SequencerPort(Arc::new(Mutex::new(
            Sequencer::new(options([0; 3], 2), 5, None).unwrap(),
        )));
        assert!(port.transmit(0, 2, 0xc6c2).is_err());
        for _ in 0..CAPTURE_DEPTH {
            sequencer.word(0, 0x0007_0000).unwrap();
        }
        assert!(sequencer.word(0, 0x0007_0000).is_err());
        let mut reads = Sequencer::new(options([0; 3], 2), 5, None).unwrap();
        for _ in 0..3 {
            reads.word(0, 0xc6c2_ffff).unwrap();
        }
        assert!(reads.word(0, 0xc6c2_ffff).is_err());
        assert!(
            Sequencer::new(
                SequencerOptions {
                    channel: 5,
                    ..options([0; 3], 2)
                },
                5,
                None
            )
            .is_err()
        );
        assert!(
            InputCapture::new(BASE, 5)
                .unwrap()
                .transmit_port(2)
                .lock()
                .unwrap()
                .transmit(0, 4, 1)
                .is_ok()
        );
    }

    fn panel_options() -> PanelOptions {
        PanelOptions {
            channel: 1,
            bit_period_ns: 25,
            selected_at_reset: true,
            columns: 240,
            rows: 320,
            address_bits: 9,
            one_is_white: true,
            initial_high: false,
            payload_opcodes: vec![0x78c1, 0x78d1],
            control_opcodes: vec![0x0000, 0x0004, 0x0007, 0x6006, 0x600e, 0x6081],
            segment_interrupt: None,
            pacing: None,
        }
    }

    fn paced_panel(pins: &SharedPins) -> InputCapture {
        let options = PanelOptions {
            segment_interrupt: Some(150),
            pacing: Some(PanelPacing {
                line: 108,
                port: 11,
                pin: 3,
                function: 3,
                period_ns: 10_000,
            }),
            ..panel_options()
        };
        InputCapture::new(BASE, 5)
            .unwrap()
            .with_panel(options, pins.clone())
            .unwrap()
    }

    fn advance_to(capture: &mut InputCapture, host: &mut RecordingHost, now: u64) {
        host.now = now;
        capture.advance(&mut Cx::new(host, 4, 0, 0));
    }

    #[test]
    fn a_segment_end_word_holds_the_channel_interrupt_until_its_status_is_written_back() {
        let pins = Pins::shared();
        let mut host = RecordingHost::default();
        let mut capture = paced_panel(&pins);
        let status = BASE + CHANNEL_STRIDE + 0xc;
        let mut now = 0;
        beat(&mut capture, &mut host, &mut now, 0x0004_0065);
        assert!(host.irqs.is_empty());
        capture
            .transmit_port(1)
            .lock()
            .unwrap()
            .transmit(now, 4, 0x0007_0000)
            .unwrap();
        assert_eq!(capture.next_deadline(now), Some(now));
        // A checkpoint between the word and its interrupt keeps both.
        let saved = capture.checkpoint().unwrap();
        capture = paced_panel(&pins);
        capture.restore_checkpoint(&saved).unwrap();
        advance_to(&mut capture, &mut host, now);
        assert_eq!(host.irqs, [(150, true)]);
        assert_eq!(capture.next_deadline(now), None);
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        assert_eq!(capture.read(&mut cx, status, 4), 1);
        // Another channel's acknowledgement and a zero write leave it set.
        capture.write(&mut cx, status + CHANNEL_STRIDE, 4, 1);
        capture.write(&mut cx, status, 4, 0);
        assert_eq!(capture.read(&mut cx, status, 4), 1);
        capture.write(&mut cx, status, 4, 1);
        assert_eq!(capture.read(&mut cx, status, 4), 0);
        assert_eq!(cx.refusal(), None);
        assert_eq!(host.irqs, [(150, true), (150, false)]);
    }

    #[test]
    fn pacing_edges_reach_their_line_only_while_the_pad_selects_its_interrupt_input() {
        let pins = Pins::shared();
        let mut host = RecordingHost::default();
        let mut capture = paced_panel(&pins);
        let route = |function: u32| pins.lock().unwrap().ports[11].registers[3] = function << 6;
        assert_eq!(capture.next_deadline(25_000), None);
        advance_to(&mut capture, &mut host, 25_000);
        // Edges that passed before the pad was routed are not delivered.
        route(3);
        assert_eq!(capture.next_deadline(25_000), Some(25_000));
        advance_to(&mut capture, &mut host, 25_000);
        assert!(host.irqs.is_empty());
        assert_eq!(capture.next_deadline(25_000), Some(30_000));
        advance_to(&mut capture, &mut host, 30_000);
        assert_eq!(host.irqs, [(108, true), (108, false)]);
        assert_eq!(capture.next_deadline(30_000), Some(40_000));
        route(0);
        assert_eq!(capture.next_deadline(31_000), Some(31_000));
        advance_to(&mut capture, &mut host, 45_000);
        assert_eq!(host.irqs.len(), 2);
        assert_eq!(capture.next_deadline(45_000), None);
    }

    #[test]
    fn invalid_panel_lines_and_pads_refuse() {
        let pacing = |change: fn(&mut PanelPacing)| {
            let mut pacing = PanelPacing {
                line: 108,
                port: 11,
                pin: 3,
                function: 3,
                period_ns: 1,
            };
            change(&mut pacing);
            PanelOptions {
                pacing: Some(pacing),
                ..panel_options()
            }
        };
        let mut without_end = PanelOptions {
            segment_interrupt: Some(150),
            ..panel_options()
        };
        without_end.control_opcodes.retain(|&o| o != 7);
        for options in [
            PanelOptions {
                segment_interrupt: Some(31),
                ..panel_options()
            },
            without_end,
            pacing(|p| p.line = 1020),
            pacing(|p| p.port = 20),
            pacing(|p| p.pin = 16),
            pacing(|p| p.function = 4),
            pacing(|p| p.period_ns = 0),
        ] {
            assert!(
                InputCapture::new(BASE, 5)
                    .unwrap()
                    .with_panel(options, Pins::shared())
                    .is_err()
            );
        }
    }

    /// One DMA beat into the panel channel, then advance past its bit periods.
    fn beat(capture: &mut InputCapture, host: &mut RecordingHost, now: &mut u64, value: u32) {
        let port = capture.transmit_port(1);
        assert_eq!(
            port.lock().unwrap().request(Direction::Transmit, false),
            Some(0)
        );
        port.lock()
            .unwrap()
            .transmit(*now, 4, u64::from(value))
            .unwrap();
        *now += 25 * 16;
        host.now = *now;
        capture.advance(&mut Cx::new(host, 4, 0, 0));
    }

    #[test]
    fn panel_channel_routes_transmit_words_into_the_memory_lcd() {
        let mut host = RecordingHost::default();
        let mut capture = InputCapture::new(BASE, 5)
            .unwrap()
            .with_panel(panel_options(), Pins::shared())
            .unwrap();
        assert_eq!(capture.next_deadline(0), None);
        // A channel with neither a sequencer nor a panel keeps the documented sink.
        assert!(
            capture
                .transmit_port(2)
                .lock()
                .unwrap()
                .transmit(0, 4, 0x1234_0000)
                .is_ok()
        );
        let mut now = 0u64;
        for opcode in [0x6081u32, 0x0000, 0x6006, 0x0004] {
            beat(&mut capture, &mut host, &mut now, opcode << 16);
        }
        let word = u32::from(0x8000 | (1u16.reverse_bits() >> 7));
        for _ in 0..16 {
            beat(&mut capture, &mut host, &mut now, 0x78c1_0000 | word);
        }
        beat(&mut capture, &mut host, &mut now, 0x0007 << 16);
        beat(&mut capture, &mut host, &mut now, 0x78d1_0000);
        {
            let stream = capture.panel.as_ref().unwrap().stream.lock().unwrap();
            assert_eq!(stream.peer().row_writes(), 1);
            assert_eq!(stream.peer().updates(), 1);
            let raster = stream.peer().raster();
            for (column, value) in raster.iter().enumerate().take(240usize) {
                assert_eq!(
                    *value,
                    if word & (0x8000 >> (column % 16)) != 0 {
                        255
                    } else {
                        0
                    },
                    "column {column}"
                );
            }
        }
        assert_eq!(
            capture.diagnostic_state()["panel_received"],
            serde_json::json!({"row_writes": 1, "updates": 1})
        );
        // An undeclared opcode refuses without changing the peer.
        let before = capture.checkpoint().unwrap();
        assert!(
            capture
                .transmit_port(1)
                .lock()
                .unwrap()
                .transmit(now, 4, 0x1234_0000)
                .is_err()
        );
        assert_eq!(capture.checkpoint().unwrap(), before);
    }

    #[test]
    fn panel_checkpoint_round_trips_and_requires_the_same_wiring() {
        let mut host = RecordingHost::default();
        let mut capture = InputCapture::new(BASE, 5)
            .unwrap()
            .with_panel(panel_options(), Pins::shared())
            .unwrap();
        let mut now = 0u64;
        for opcode in [0x6081u32, 0x0000, 0x6006, 0x0004] {
            beat(&mut capture, &mut host, &mut now, opcode << 16);
        }
        // Leave one payload word in flight.
        capture
            .transmit_port(1)
            .lock()
            .unwrap()
            .transmit(
                now,
                4,
                0x78c1_0000 | u64::from(0x8000 | (1u16.reverse_bits() >> 7)),
            )
            .unwrap();
        let saved = capture.checkpoint().unwrap();
        let mut fresh = InputCapture::new(BASE, 5)
            .unwrap()
            .with_panel(panel_options(), Pins::shared())
            .unwrap();
        fresh.restore_checkpoint(&saved).unwrap();
        assert_eq!(fresh.checkpoint().unwrap(), saved);
        assert_eq!(fresh.next_deadline(now), Some(now + 25 * 16));
        let other = InputCapture::new(BASE, 5)
            .unwrap()
            .with_panel(
                PanelOptions {
                    channel: 0,
                    ..panel_options()
                },
                Pins::shared(),
            )
            .unwrap();
        assert!(other.validate_checkpoint(&saved).is_err());
        assert!(
            InputCapture::new(BASE, 5)
                .unwrap()
                .validate_checkpoint(&saved)
                .is_err()
        );
    }
}
