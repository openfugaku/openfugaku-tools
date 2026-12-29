//! Functional SPI4 focus pulse-end and home sensor for virtual optics.
//!
//! Speed. Before each batch of pulses (command 0x2...) the firmware gives the motor driver a
//! 16-bit cycle: command 0x10LL its low byte, 0x12HH its high byte. The larger the cycle, the
//! slower the motor. X100VI 1.31 speeds up through 750, 395, 313, 259, 235, 209 and 193 in
//! batches of 12 pulses and keeps 179 in batches of 16. A pulse takes the cycle times
//! [`CYCLE_CLOCKS`] here, 119 us at 179. That is calibrated, not documented: with it AF-S
//! locks at every subject distance, while at half the time per pulse the firmware does not refill
//! the queue in time and at twice the time or more some scans end on the wrong place. The scene
//! needs detail all over the AF frame for that. A single edge (the colour bars) spreads into the
//! neighbouring focus cells when it is far out of focus, and some scans take that for the peak.
use fujimod_emulator_devices::checkpoint::Checkpoint;
use fujimod_emulator_devices::xp5::pins::PulseBatch;
use fujimod_emulator_devices::{Cx, Device};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// The driver clock, and its clocks in one unit of the cycle of a pulse (module notes).
const DRIVER_HZ: u64 = 24_000_000;
const CYCLE_CLOCKS: u64 = 16;
/// The legs [`Path`] keeps: 60 ms at full speed, longer than a sensor frame.
const KEPT_LEGS: usize = 32;

/// One batch of the motor's path: its pulses, from `from` in the direction of `step`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Leg {
    batch: PulseBatch,
    from: i32,
    step: i32,
}
impl Leg {
    fn new(from: i32, word: u16, start: u64, end: u64) -> Self {
        Self {
            batch: PulseBatch {
                start,
                end,
                pulses: u32::from(word & 0x3ff),
            },
            from,
            step: if word & 0x400 != 0 { -1 } else { 1 },
        }
    }
    fn position(&self, now: u64) -> i32 {
        self.from + self.step * self.batch.sent(now) as i32
    }
}
/// The recent path of the focus motor, for readers outside the bus (the virtual focus of the
/// image models).
#[derive(Clone, Default)]
pub struct Path(Arc<Mutex<VecDeque<Leg>>>);
impl Path {
    /// The motor position in pulses from home at board time `now`, which may lie a sensor frame
    /// back: focus statistics see the lens at the exposure of their lines.
    pub fn position(&self, now: u64) -> i32 {
        let legs = self.0.lock().unwrap();
        legs.iter()
            .rfind(|leg| leg.batch.start <= now)
            .or(legs.front())
            .map_or(0, |leg| leg.position(now))
    }
}
#[derive(Serialize, Deserialize)]
struct Motion {
    generation: u64,
    armed: bool,
    position: i32,
    /// The queued batches: the pulse word, and in the high half the cycle it runs at.
    batches: VecDeque<u32>,
    /// The cycle the driver was given last.
    #[serde(default)]
    cycle: u16,
    /// What [`Path`] shows: the last legs, the newest one running while `armed`.
    #[serde(default)]
    path: VecDeque<Leg>,
}
impl Default for Motion {
    fn default() -> Self {
        Self {
            generation: 0,
            armed: false,
            position: 8,
            batches: VecDeque::new(),
            cycle: 0,
            path: VecDeque::new(),
        }
    }
}
impl Motion {
    /// Gives a motion without a path (a new one, or a checkpoint that predates the path) the leg
    /// it is on: at rest, or the batch in progress, whose times are not known.
    fn with_path(mut self) -> Self {
        if self.path.is_empty() {
            let running = self.batches.front().filter(|_| self.armed);
            let word = running.map_or(0, |batch| *batch as u16);
            self.path.push_back(Leg::new(self.position, word, 0, 0));
        }
        self
    }
}
pub struct Focus {
    serial: crate::serial_sink::Sink,
    pins: fujimod_emulator_devices::xp5::pins::SharedPins,
    motion: Motion,
    path: Path,
}
impl Focus {
    pub fn new(
        serial: crate::serial_sink::Sink,
        pins: fujimod_emulator_devices::xp5::pins::SharedPins,
    ) -> Self {
        let focus = Self {
            serial,
            pins,
            motion: Motion::default().with_path(),
            path: Path::default(),
        };
        focus.publish_path();
        focus
    }
    /// The motor's recent path.
    pub fn path(&self) -> Path {
        self.path.clone()
    }
    fn publish_path(&self) {
        self.path.0.lock().unwrap().clone_from(&self.motion.path);
    }
    /// The time of a batch of pulses at the driver's `cycle` (module notes).
    fn duration_ns(pulses: u64, cycle: u64) -> u64 {
        if cycle == 0 {
            // No speed was given: a functional time that lets the firmware drain the batch.
            return (10_000 + pulses * 20) * 1000;
        }
        (pulses * cycle * CYCLE_CLOCKS * 1_000_000_000).div_ceil(DRIVER_HZ)
    }
    fn schedule(&mut self, cx: &mut Cx<'_>) {
        let batch = *self
            .motion
            .batches
            .front()
            .expect("empty focus pulse queue");
        self.motion.armed = true;
        let duration = Self::duration_ns(u64::from(batch & 0x3ff), u64::from(batch >> 16));
        let (start, end) = (cx.now(), cx.now() + duration);
        let leg = Leg::new(self.motion.position, batch as u16, start, end);
        if self.motion.path.len() == KEPT_LEGS {
            self.motion.path.pop_front();
        }
        self.motion.path.push_back(leg);
        self.publish_path();
        self.pins.lock().unwrap().focus_batch = Some(leg.batch);
        cx.schedule(end, self.motion.generation | (1 << 63));
    }
    /// Ends the running batch with the pulses it has sent by board time `now`.
    fn end_batch(&mut self, now: u64) {
        self.motion.armed = false;
        let leg = self.motion.path.back_mut().expect("empty focus path");
        leg.batch.pulses = leg.batch.sent(now);
        leg.batch.end = leg.batch.end.min(now);
        self.motion.position = leg.position(now);
        let mut pins = self.pins.lock().unwrap();
        pins.focus_pulses = pins.focus_pulses.wrapping_add(u64::from(leg.batch.pulses));
        pins.focus_batch = None;
        drop(pins);
        self.publish_path();
    }
}
impl Device for Focus {
    fn name(&self) -> &'static str {
        "virtual-audio-spi"
    }
    fn read(&mut self, cx: &mut Cx<'_>, offset: u64, size: u8) -> u64 {
        self.serial.read(cx, offset, size)
    }
    fn write(&mut self, cx: &mut Cx<'_>, offset: u64, size: u8, value: u64) {
        self.serial.write(cx, offset, size, value);
        let offset = offset.wrapping_sub(self.serial.base());
        let word = value as u16;
        if offset != 8 || size != 4 {
            return;
        }
        match word & 0xff00 {
            0x1000 => self.motion.cycle = self.motion.cycle & 0xff00 | word & 0xff,
            0x1200 => self.motion.cycle = self.motion.cycle & 0xff | word << 8,
            _ => {}
        }
        if word & 0xf000 != 0x2000 {
            return;
        }
        // 164779c fields b/c/d, table1ba1a52: enable11/direction10/count0..9.
        if word & 0x800 == 0 {
            self.motion.generation = self.motion.generation.wrapping_add(1);
            if self.motion.armed {
                self.end_batch(cx.now());
            }
            self.motion.batches.clear();
            return;
        }
        // Stock finite sequences queue an enabled zero after the last batch.
        // It ends new pulses without canceling the outstanding end interrupt.
        // Initial2c00 likewise has no finite batch to complete.
        if word & 0x3ff == 0 {
            return;
        }
        if self.motion.batches.len() >= 0x44 {
            cx.fail("focus pulse queue exceeds stock capacity");
            return;
        }
        self.motion
            .batches
            .push_back(u32::from(self.motion.cycle) << 16 | u32::from(word));
        if !self.motion.armed {
            self.motion.generation = self.motion.generation.wrapping_add(1);
            self.schedule(cx);
        }
        cx.log(&format!("virtual focus pulse batch {word:04x}"));
    }
    fn event(&mut self, cx: &mut Cx<'_>, token: u64) {
        if token & (1 << 63) == 0 {
            self.serial.event(cx, token);
            return;
        }
        if !self.motion.armed || token & !(1 << 63) != self.motion.generation {
            return;
        }
        let batch = self
            .motion
            .batches
            .pop_front()
            .expect("empty focus pulse queue");
        let word = batch as u16;
        self.end_batch(cx.now());
        // Input34/resource8 is GPIO0.8. Functional home threshold at0;
        // logical10/selectorB9 is GPIO1.9 -> IRQ127 ->16419c4(data0).
        let mut pins = self.pins.lock().unwrap();
        let home = self.motion.position > 0;
        pins.set_input(0, 8, home);
        // B7/B8 descriptors are level-triggered, unlike pulse-end B9.
        // Keep opposite home conditions asserted; stock unregisters each
        // one-shot callback. A high/low pulse is lost before IRQ acceptance.
        pins.set_input(2, 8, home);
        pins.set_input(1, 8, !home);
        cx.set_irq(108, home);
        cx.set_irq(124, !home);
        pins.set_input(1, 9, true);
        cx.set_irq(127, true);
        cx.set_irq(127, false);
        pins.set_input(1, 9, false);
        drop(pins);
        cx.log(&format!(
            "virtual focus batch {word:04x} complete IRQ127 position{}",
            self.motion.position
        ));
        if !self.motion.batches.is_empty() {
            self.schedule(cx);
        }
    }
    fn checkpoint(&self) -> Result<Checkpoint, String> {
        Ok(Checkpoint::encode(self.name(), &self.motion)?
            .with_children(vec![self.serial.checkpoint()?]))
    }
    fn validate_checkpoint(&self, saved: &Checkpoint) -> Result<(), String> {
        let _: Motion = saved.decode(self.name())?;
        let [serial] = saved.children() else {
            return Err("missing serial motion state".into());
        };
        self.serial.validate_checkpoint(serial)
    }
    fn restore_checkpoint(&mut self, saved: &Checkpoint) -> Result<(), String> {
        self.validate_checkpoint(saved)?;
        self.serial.restore_checkpoint(&saved.children()[0])?;
        self.motion = saved.decode::<Motion>(self.name())?.with_path();
        self.publish_path();
        Ok(())
    }
    fn save(&self) -> Value {
        serde_json::json!({"serial": self.serial.save(), "focus": self.motion})
    }
    fn restore(&mut self, value: &Value) -> Result<(), String> {
        let motion: Motion = serde_json::from_value(value["focus"].clone())
            .map_err(|e| format!("invalid focus checkpoint: {e}"))?;
        self.serial.restore(&value["serial"])?;
        self.motion = motion.with_path();
        self.publish_path();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_emulator_devices::test_host::recording::RecordingHost;

    const BASE: u64 = 0xff914000;

    fn command(focus: &mut Focus, host: &mut RecordingHost, words: &[u64]) {
        for word in words {
            focus.write(&mut Cx::new(host, 0, 0, 0), BASE + 8, 4, *word);
        }
    }
    /// Delivers the end of the running batch and returns its time.
    fn end_batch(focus: &mut Focus, host: &mut RecordingHost) -> u64 {
        let (_, at, token) = *host.events.last().unwrap();
        host.now = at;
        focus.event(&mut Cx::new(host, 0, 0, 0), token);
        at
    }

    /// The motor path (the virtual focus input) follows the pulses of each batch at the cycle the
    /// batch was queued with, also in the past, and so do the pins' pulse count and a restored
    /// checkpoint.
    #[test]
    fn path_and_pulse_count_follow_batches_at_their_cycle() {
        let pins = fujimod_emulator_devices::xp5::pins::Pins::shared();
        let mut focus = Focus::new(crate::serial_sink::Sink::new(BASE), pins.clone());
        let path = focus.path();
        let mut host = RecordingHost::default();
        let rest = path.position(0);
        host.now = 1_000_000;
        // 12 pulses forward at cycle 750, then 6 back at cycle 179.
        command(
            &mut focus,
            &mut host,
            &[0x10ee, 0x1202, 0x280c, 0x10b3, 0x1200, 0x2c06],
        );
        assert_eq!(path.position(1_000_000), rest);
        assert_eq!(path.position(4_000_000), rest + 6);
        assert_eq!(pins.lock().unwrap().focus_pulses_at(4_000_000), 6);
        assert_eq!(end_batch(&mut focus, &mut host), 7_000_000);
        assert_eq!(path.position(7_000_000), rest + 12);
        assert_eq!(path.position(7_358_000), rest + 9);
        // An image of the scene from before the turn still sees the lens where it was.
        assert_eq!(path.position(4_000_000), rest + 6);
        assert_eq!(pins.lock().unwrap().focus_pulses_at(7_358_000), 15);

        let mut restored = Focus::new(crate::serial_sink::Sink::new(BASE), pins.clone());
        restored.restore(&focus.save()).unwrap();
        assert_eq!(restored.path().position(7_358_000), rest + 9);
        let mut binary = Focus::new(crate::serial_sink::Sink::new(BASE), pins.clone());
        binary
            .restore_checkpoint(&focus.checkpoint().unwrap())
            .unwrap();
        assert_eq!(binary.path().position(7_358_000), rest + 9);

        assert_eq!(end_batch(&mut focus, &mut host), 7_716_000);
        assert_eq!(path.position(u64::MAX), rest + 6);
        assert_eq!(pins.lock().unwrap().focus_pulses_at(u64::MAX), 18);
    }

    /// Switching the driver off stops the motor where it is; the batch's end does not come.
    #[test]
    fn disabling_the_driver_keeps_the_pulses_already_sent() {
        let pins = fujimod_emulator_devices::xp5::pins::Pins::shared();
        let mut focus = Focus::new(crate::serial_sink::Sink::new(BASE), pins.clone());
        let mut host = RecordingHost::default();
        let rest = focus.path().position(0);
        command(&mut focus, &mut host, &[0x10ee, 0x1202, 0x280c]);
        host.now = 2_000_000;
        command(&mut focus, &mut host, &[0x2000]);
        assert_eq!(focus.path().position(u64::MAX), rest + 4);
        end_batch(&mut focus, &mut host);
        assert_eq!(focus.path().position(u64::MAX), rest + 4);
        assert_eq!(pins.lock().unwrap().focus_pulses_at(u64::MAX), 4);
    }

    /// A checkpoint without a path or cycles still ends its batch and keeps its position.
    #[test]
    fn a_checkpoint_without_a_path_restores_its_position() {
        let pins = fujimod_emulator_devices::xp5::pins::Pins::shared();
        let mut focus = Focus::new(crate::serial_sink::Sink::new(BASE), pins.clone());
        let mut host = RecordingHost::default();
        command(&mut focus, &mut host, &[0x2810]);
        assert_eq!(host.events.last().unwrap().1, 10_320_000);
        let mut saved = focus.save();
        let motion = saved["focus"].as_object_mut().unwrap();
        motion.insert("position".into(), 300.into());
        motion.remove("path").unwrap();
        motion.remove("cycle").unwrap();
        let mut restored = Focus::new(crate::serial_sink::Sink::new(BASE), pins);
        restored.restore(&saved).unwrap();
        end_batch(&mut restored, &mut host);
        assert_eq!(restored.path().position(u64::MAX), 316);
    }
}
