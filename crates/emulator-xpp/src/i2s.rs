//! DesignWare APB I2S controller (DW_apb_i2s), the camera's audio port.
//!
//! X-T20 2.11 drives it from 0xc53660..0xc54100, with instance `n` at
//! 0xfff1b000 + 0x1000*n. The offsets and values it writes are those of the
//! DesignWare controller, channel 0:
//!
//! | Offset               | Register                                                  |
//! | -------------------- | --------------------------------------------------------- |
//! | `000`, `004`, `008`  | `IER`, `IRER`, `ITER`: controller, receiver, transmitter  |
//! | `00c`, `010`         | `CER` clock enable, `CCR` clock configuration             |
//! | `014`, `018`         | `RXFFR`, `TXFFR`: empty the FIFOs                         |
//! | `020`, `024`         | `LRBR`/`LTHR`, `RRBR`/`RTHR`: left and right sample data  |
//! | `028`, `02c`         | `RER0`, `TER0`: channel enables                           |
//! | `030`, `034`         | `RCR0`, `TCR0`: word length; 1 to 5 is 12 to 32 bits      |
//! | `038`..`044`         | `ISR0`, `IMR0`, `ROR0`, `TOR0`: interrupts                |
//! | `048`..`054`         | `RFCR0`, `TFCR0`, `RFF0`, `TFF0`: channel FIFOs           |
//! | `1f4`                | `I2S_COMP_PARAM_1`; bit 4, the block makes its own clock  |
//!
//! Samples move by DMA: channel 3 of the PL330 stores one left and one right
//! sample per frame into `020` and `024`. The [`Port`] paces those transfers at
//! the sample rate, so a sound lasts its real time and the driver's "buffer
//! done" interrupts arrive at the rate its queue is filled for.
//!
//! Declared, not measured: the sample rate, and `1f4` bit 4 clear, for which the
//! driver leaves `CCR` alone. Received samples are silence, and transmitted
//! ones are counted. The X-H1 also primes the transmit FIFO from the CPU:
//! 2.15 at 0xc81630 writes stereo pairs and loops while ISR0 bit 4 is set.
//! Model a 16-frame FIFO for these writes, committing on the right sample.
//! The PL330 path accounts for elapsed sample time separately and never
//! queues its data a second time. The driver polls the FIFO status directly.

use fujimod_emulator_devices::checkpoint::Checkpoint;
use fujimod_emulator_devices::{Cx, Device};
use fujimod_emulator_ip_arm::pl330;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

/// Register window size in bytes.
pub const WINDOW: u64 = 0x1000;
const TRANSMITTER_ENABLE: u64 = 0x08;
const CLOCK_ENABLE: u64 = 0x0c;
const LEFT: u64 = 0x20;
const RIGHT: u64 = 0x24;
const RECEIVE_WORD: u64 = 0x30;
const TRANSMIT_WORD: u64 = 0x34;
const INTERRUPT_STATUS: u64 = 0x38;
const TRANSMIT_TRIGGER: u64 = 0x4c;
const FIFO_DEPTH: u64 = 16;
const COMPONENT: u64 = 0x1f4;
/// `ISR0`: the transmit FIFO is at or below its trigger level.
const TRANSMIT_EMPTY: u32 = 1 << 4;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    /// Stored registers; a zero word is absent.
    words: BTreeMap<u64, u32>,
    /// Samples transmitted, left and right counted apart.
    transmitted: u64,
    /// Remaining CPU-written stereo frames in units of 1/tick_hz of a frame.
    /// This retains fractional frames across reads, including frequent polls.
    #[serde(default)]
    tx_load: u64,
    #[serde(default)]
    tx_tick: u64,
}
impl State {
    fn word(&self, offset: u64) -> u32 {
        self.words.get(&offset).copied().unwrap_or(0)
    }
    /// Bytes a sample takes on the DMA side.
    fn sample_bytes(&self) -> u64 {
        let word = if self.word(TRANSMITTER_ENABLE) & 1 != 0 {
            TRANSMIT_WORD
        } else {
            RECEIVE_WORD
        };
        if matches!(self.word(word) & 7, 1 | 2) {
            2
        } else {
            4
        }
    }
}

/// The sample registers as the DMA controller reaches them.
#[derive(Clone)]
pub struct Port {
    base: u64,
    sample_rate_hz: u64,
    tick_hz: u64,
    state: Arc<Mutex<State>>,
}
impl Port {
    pub fn new(base: u64, sample_rate_hz: u64, tick_hz: u64) -> Result<Self, String> {
        if base & (WINDOW - 1) != 0 || !(8_000..=192_000).contains(&sample_rate_hz) || tick_hz == 0
        {
            return Err("Invalid DesignWare I2S base or clocks".into());
        }
        Ok(Self {
            base,
            sample_rate_hz,
            tick_hz,
            state: Arc::default(),
        })
    }
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// There is no interrupt sink. Settle the FIFO at each register access,
    /// before any change to the clock or transmitter enable.
    fn at(&self, now: u64) -> MutexGuard<'_, State> {
        let mut state = self.state();
        if state.tx_load != 0 {
            if state.word(0) & state.word(TRANSMITTER_ENABLE) & state.word(CLOCK_ENABLE) & 1 != 0 {
                let elapsed = now.saturating_sub(state.tx_tick);
                state.tx_load = state
                    .tx_load
                    .saturating_sub(elapsed.saturating_mul(self.sample_rate_hz));
            }
            state.tx_tick = if state.tx_load == 0 { 0 } else { now };
        }
        state
    }
}
impl pl330::Source for Port {
    fn contains(&self, address: u64, len: usize) -> bool {
        // A burst repeats one register, so its length does not move it.
        [LEFT, RIGHT].contains(&address.wrapping_sub(self.base)) && len <= WINDOW as usize
    }
    fn read(&self, _address: u64, len: usize) -> Result<Vec<u8>, String> {
        Ok(vec![0; len])
    }
    fn writable(&self) -> bool {
        true
    }
    fn write(&self, _address: u64, bytes: &[u8]) -> Result<(), String> {
        let mut state = self.state();
        state.transmitted += bytes.len() as u64 / state.sample_bytes();
        Ok(())
    }
    fn transfer_ticks(&self, bytes: u64) -> Option<u64> {
        let frames = bytes / (2 * self.state().sample_bytes());
        Some((frames * self.tick_hz).div_ceil(self.sample_rate_hz))
    }
}

pub struct Controller {
    port: Port,
}
impl Controller {
    pub fn new(port: Port) -> Self {
        Self { port }
    }
    fn stored(offset: u64) -> bool {
        matches!(offset, 0x00..=0x10 | 0x28..=0x34 | 0x3c | 0x48 | 0x4c) && offset & 3 == 0
    }
    fn decoded(&self, saved: &Checkpoint) -> Result<State, String> {
        let state: State = saved.decode(self.name())?;
        if !saved.blobs().is_empty()
            || state.tx_load > self.port.tick_hz.saturating_mul(FIFO_DEPTH)
            || state
                .words
                .iter()
                .any(|(&offset, &word)| !Self::stored(offset) || word == 0)
        {
            return Err("DesignWare I2S checkpoint differs".into());
        }
        Ok(state)
    }
}
impl Device for Controller {
    fn name(&self) -> &'static str {
        "designware-i2s"
    }
    fn read(&mut self, cx: &mut Cx<'_>, address: u64, size: u8) -> u64 {
        let state = self.port.at(cx.now());
        u64::from(match (address.wrapping_sub(self.port.base), size) {
            (offset, 4) if Self::stored(offset) => state.word(offset),
            (LEFT | RIGHT | 0x40 | 0x44 | COMPONENT, 4) => 0,
            (INTERRUPT_STATUS, 4) => {
                let level = state.tx_load.div_ceil(self.port.tick_hz);
                let trigger = u64::from(state.word(TRANSMIT_TRIGGER) & 0xf);
                if level <= trigger { TRANSMIT_EMPTY } else { 0 }
            }
            _ => {
                cx.unmodeled();
                0
            }
        })
    }
    fn write(&mut self, cx: &mut Cx<'_>, address: u64, size: u8, value: u64) {
        let mut state = self.port.at(cx.now());
        match (
            address.wrapping_sub(self.port.base),
            size,
            u32::try_from(value),
        ) {
            (offset, 4, Ok(value)) if Self::stored(offset) => {
                if value == 0 {
                    state.words.remove(&offset);
                } else {
                    state.words.insert(offset, value);
                }
            }
            (offset @ (LEFT | RIGHT), 4, Ok(_)) => {
                state.transmitted += 1;
                if offset == RIGHT {
                    state.tx_tick = cx.now();
                    let frame = self.port.tick_hz;
                    state.tx_load = state
                        .tx_load
                        .saturating_add(frame)
                        .min(frame.saturating_mul(FIFO_DEPTH));
                }
            }
            (0x18 | 0x54, 4, Ok(value)) => {
                if value & 1 != 0 {
                    state.tx_load = 0;
                    state.tx_tick = 0;
                }
            }
            (0x14 | 0x50, 4, Ok(_)) => {}
            _ => cx.unmodeled(),
        }
    }
    fn save(&self) -> Value {
        serde_json::to_value(&*self.port.state()).unwrap_or(Value::Null)
    }
    fn checkpoint(&self) -> Result<Checkpoint, String> {
        Checkpoint::encode(self.name(), &*self.port.state())
    }
    fn validate_checkpoint(&self, saved: &Checkpoint) -> Result<(), String> {
        self.decoded(saved).map(|_| ())
    }
    fn restore_checkpoint(&mut self, saved: &Checkpoint) -> Result<(), String> {
        *self.port.state() = self.decoded(saved)?;
        Ok(())
    }
    fn fingerprint(&self) -> Result<Value, String> {
        Ok(self.save())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_emulator_devices::test_host::{TestHost, assert_exact_restore, read, write};
    use fujimod_emulator_ip_arm::pl330::Source;

    const BASE: u64 = 0xfff1_b000;

    /// The driver's transmit set up for 16-bit stereo (0xc53d1c, 0xc53de4), then
    /// its start (0xc53fb0).
    fn playing(h: &mut TestHost) -> Controller {
        let mut d = Controller::new(Port::new(BASE, 48_000, 48_000_000).unwrap());
        for (offset, value) in [
            (0x00, 1),
            (0x0c, 0),
            (0x04, 0),
            (0x08, 0),
            (0x14, 1),
            (0x18, 1),
            (0x34, 2),
            (0x3c, 0),
            (0x4c, 3),
            (0x08, 1),
            (0x0c, 1),
        ] {
            write(&mut d, h, BASE + offset, value);
        }
        d
    }

    #[test]
    fn transfers_take_their_time_at_the_sample_rate() {
        let mut h = TestHost::new();
        let mut d = playing(&mut h);
        let port = d.port.clone();
        assert!(port.contains(BASE + LEFT, 2) && port.contains(BASE + RIGHT, 2));
        assert!(!port.contains(BASE + TRANSMIT_WORD, 4) && !port.contains(BASE, 4));
        // The driver's buffer: 240 frames of 16-bit stereo, 5 ms.
        assert_eq!(port.transfer_ticks(960), Some(240_000));
        port.write(BASE + LEFT, &[1, 2]).unwrap();
        port.write(BASE + RIGHT, &[3, 4]).unwrap();
        assert_eq!(d.save()["transmitted"], 2);
        assert_eq!(port.read(BASE + LEFT, 4).unwrap(), [0; 4], "silence");
        // 24-bit samples take 32-bit stores.
        write(&mut d, &mut h, BASE + TRANSMIT_WORD, 4);
        assert_eq!(port.transfer_ticks(1920), Some(240_000));

        let before = d.save();
        assert_exact_restore(&mut d, |d| {
            write(d, &mut TestHost::new(), BASE + TRANSMIT_WORD, 0);
        });
        assert_eq!(d.save(), before);
    }

    #[test]
    fn cpu_priming_crosses_the_trigger_and_drains_with_the_clock() {
        let mut h = TestHost::new();
        let mut d = playing(&mut h);
        for _ in 0..4 {
            write(&mut d, &mut h, BASE + LEFT, 0);
            assert_eq!(read(&mut d, &mut h, BASE + INTERRUPT_STATUS), 16);
            write(&mut d, &mut h, BASE + RIGHT, 0);
        }
        assert_eq!(read(&mut d, &mut h, BASE + INTERRUPT_STATUS), 0);
        h.now = 499;
        write(&mut d, &mut h, BASE + CLOCK_ENABLE, 0);
        h.now += 10_000;
        assert_eq!(read(&mut d, &mut h, BASE + INTERRUPT_STATUS), 0);
        write(&mut d, &mut h, BASE + CLOCK_ENABLE, 1);
        let saved = d.checkpoint().unwrap();
        h.now += 500;
        assert_eq!(read(&mut d, &mut h, BASE + INTERRUPT_STATUS), 0);
        h.now += 1;
        assert_eq!(read(&mut d, &mut h, BASE + INTERRUPT_STATUS), 16);
        d.restore_checkpoint(&saved).unwrap();
        h.now -= 1;
        assert_eq!(read(&mut d, &mut h, BASE + INTERRUPT_STATUS), 0);
        write(&mut d, &mut h, BASE + 0x54, 1);
        assert_eq!(read(&mut d, &mut h, BASE + INTERRUPT_STATUS), 16);
    }

    #[test]
    fn registers_read_back_and_unknown_ones_refuse() {
        let mut h = TestHost::new();
        let mut d = playing(&mut h);
        assert_eq!(read(&mut d, &mut h, BASE + 0x0c), 1);
        assert_eq!(read(&mut d, &mut h, BASE + TRANSMIT_WORD), 2);
        assert_eq!(read(&mut d, &mut h, BASE + COMPONENT) & 0x10, 0);
        for (offset, size) in [(0x60, 4), (0x1c8, 4), (0x00, 2)] {
            let mut cx = h.cx();
            d.write(&mut cx, BASE + offset, size, 1);
            assert!(cx.take_refusal().is_some(), "{offset:#x}");
        }
    }
}
