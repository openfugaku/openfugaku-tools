//! The XP5 ProRes encoder (kind `xp5-prores`) at 0xffd18000.
//!
//! # Interface, from the GFX100RF 1.14 driver (0x14c08c4..0x14c2f70)
//!
//! | register | use |
//! |---|---|
//! | +0x00 | bit 0: reset, reads 1 until the reset is done |
//! | +0x04 | status, write one to clear: bit 0 encoder ready, bit 4 frame encoded, bit 8 decoder ready, bit 12 and bit 16 decoder events |
//! | +0x08 | interrupt enable, the layout of +0x04 |
//! | +0x0c | bit 0: idle |
//! | +0x14 | encode error bits 3..0 |
//! | +0x18 | bytes of the last encoded frame |
//! | +0x1c | 0 closed, 1 encoder, 2 decoder |
//! | +0x20 | bit 8 interlaced, bits 7..4 the profile: 0 HQ, 1 422, 2 LT, 3 Proxy |
//! | +0x24 | bit 0 start, bit 4 decode |
//! | +0x28, +0x2c | coded frame address, low word and bits 34..32 |
//! | +0x30, +0x34 | luma address |
//! | +0x38, +0x3c | chroma address |
//! | +0x48 | picture pitch in bytes |
//! | +0x50 | height << 16, width |
//! | +0x54 | encoder identifier, first character in the top byte |
//! | +0x5c | color primaries, transfer and matrix in bytes 3..1, frame rate code bits 7..4, aspect ratio bits 3..0 |
//!
//! Bit 0 says that the encoder takes a frame: setting the encoder mode raises
//! it, which the driver polls for and clears before it takes the interrupt,
//! and so does every coded frame. Its callback (0x14c2444) wakes the task that
//! starts the next frame. Each start codes one frame; the
//! interrupt handler (0x14c1710) reads the error word and the size. The close
//! writes mode 0 and waits for the idle bit; the driver leaves its handler
//! installed until then and expects no further event. Before it turns the
//! block's clock off (0x14c223c) the driver waits for the idle bit and writes
//! modes 2 and 0 without starting anything.
//!
//! # Limits
//!
//! The picture is the board's scene, as for the other movie encoders. The
//! sample layout of the guest's 10-bit input planes is not traced, so a run
//! without a scene stops instead of coding them. The decoder and interlaced
//! frames are not modelled, and +0x58 (the driver writes 0x10) is only stored.
//! The coded size follows Apple's published rates, not the hardware's rate
//! control.
use fujimod_emulator_devices::checkpoint::Checkpoint;
use fujimod_emulator_devices::graph::{DeviceGraph, DeviceWindow};
use fujimod_emulator_devices::{Cx, Device};
use fujimod_emulator_image_codecs::prores::{self, Config, Picture, Profile};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

use super::codec::{SceneSource, host_movie_422};

pub const BASE: u64 = 0xffd1_8000;
pub const SIZE: u64 = 0x1000;

const RESET: u64 = 0x00;
const STATUS: u64 = 0x04;
const ENABLE: u64 = 0x08;
const IDLE: u64 = 0x0c;
const ENCODE_ERROR: u64 = 0x14;
const CODED_SIZE: u64 = 0x18;
const MODE: u64 = 0x1c;
const FORMAT: u64 = 0x20;
const START: u64 = 0x24;
const OUTPUT: u64 = 0x28;
const LUMA: u64 = 0x30;
const CHROMA: u64 = 0x38;
const PITCH: u64 = 0x48;
const DIMENSIONS: u64 = 0x50;
const CREATOR: u64 = 0x54;
const UNKNOWN: u64 = 0x58;
const COLOR: u64 = 0x5c;

const READY: u32 = 1;
const ENCODED: u32 = 1 << 4;
const DECODER_READY: u32 = 1 << 8;
const STATUS_BITS: u32 = 0x1_1111;
const MODE_ENCODE: u32 = 1;
const MODE_DECODE: u32 = 2;
const INTERLACED: u32 = 1 << 8;
const DECODE: u32 = 1 << 4;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    /// Plain register words by offset; zero words are absent.
    words: BTreeMap<u64, u32>,
    /// `STATUS`: pending events.
    pending: u32,
    /// When the frame in flight is done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    due: Option<u64>,
    frames: u64,
}

pub struct Prores {
    irq: u32,
    ticks: u64,
    /// Host picture source; not part of the device state.
    scene: SceneSource,
    state: State,
}

impl Prores {
    pub fn new(irq: u32, ticks: u64, scene: SceneSource) -> Result<Self, String> {
        if !(32..1020).contains(&irq) || ticks == 0 {
            return Err("invalid XP5 ProRes interrupt or run_ticks".into());
        }
        Ok(Self {
            irq,
            ticks,
            scene,
            state: State::default(),
        })
    }
    fn word(&self, register: u64) -> u32 {
        self.state.words.get(&register).copied().unwrap_or(0)
    }
    fn set_word(&mut self, register: u64, value: u32) {
        if value == 0 {
            self.state.words.remove(&register);
        } else {
            self.state.words.insert(register, value);
        }
    }
    fn address(&self, register: u64) -> u64 {
        u64::from(self.word(register + 4) & 7) << 32 | u64::from(self.word(register))
    }
    fn update_irq(&self, cx: &mut Cx<'_>) {
        cx.set_irq(self.irq, self.state.pending & self.word(ENABLE) != 0);
    }
    fn config(&self) -> Result<Config, String> {
        let format = self.word(FORMAT);
        if format & INTERLACED != 0 {
            return Err("interlaced frames are not modelled".into());
        }
        let profile = match format >> 4 & 0xf {
            0 => Profile::Hq,
            1 => Profile::Standard,
            2 => Profile::Lt,
            3 => Profile::Proxy,
            other => return Err(format!("profile {other} is not modelled")),
        };
        let size = self.word(DIMENSIONS);
        let [color_primaries, transfer, matrix, rates] = self.word(COLOR).to_be_bytes();
        Ok(Config {
            width: (size & 0x3fff) as usize,
            height: (size >> 16 & 0x1fff) as usize,
            profile,
            creator: self.word(CREATOR).to_be_bytes(),
            aspect_ratio: rates & 0xf,
            frame_rate: rates >> 4,
            color_primaries,
            transfer,
            matrix,
        })
    }
    /// Code one frame and write it to the output address; its size in bytes.
    fn encode(&self, cx: &mut Cx<'_>) -> Result<u32, String> {
        let config = self.config()?;
        let (width, height) = (config.width, config.height);
        // The registers hold up to 16383x8191: refuse before a picture is rendered.
        prores::check_dimensions(width, height)?;
        let packed = (self.scene)(cx, width, height)
            .filter(|p| p.len() == width * height * 2)
            .ok_or("no scene picture, and the guest's 10-bit input is not modelled")?;
        let ten_bits = |v: u8| u16::from(v) << 2;
        let pairs = packed.as_chunks::<4>().0;
        let y: Vec<u16> = pairs
            .iter()
            .flat_map(|p| [ten_bits(p[0]), ten_bits(p[1])])
            .collect();
        let cb: Vec<u16> = pairs.iter().map(|p| ten_bits(p[2])).collect();
        let cr: Vec<u16> = pairs.iter().map(|p| ten_bits(p[3])).collect();
        let picture = Picture {
            y: &y,
            cb: &cb,
            cr: &cr,
        };
        let coded = prores::encode(&config, &picture)?;
        cx.ram_write(self.address(OUTPUT), &coded)?;
        u32::try_from(coded.len()).map_err(|e| e.to_string())
    }
    fn check(&self, state: &State) -> Result<(), String> {
        if state.pending & !STATUS_BITS != 0
            || state.words.keys().any(|r| *r >= SIZE || r % 4 != 0)
            || state.words.values().any(|v| *v == 0)
        {
            return Err("invalid XP5 ProRes state".into());
        }
        Ok(())
    }
}

impl Device for Prores {
    fn name(&self) -> &'static str {
        "xp5-prores"
    }
    fn read(&mut self, cx: &mut Cx<'_>, address: u64, size: u8) -> u64 {
        if size != 4 || address & 3 != 0 {
            cx.unmodeled();
            return 0;
        }
        u64::from(match address - BASE {
            RESET | START | ENCODE_ERROR => 0,
            STATUS => self.state.pending,
            IDLE => u32::from(self.state.due.is_none()),
            register
            @ (ENABLE | CODED_SIZE..=OUTPUT | 0x2c..=0x3c | PITCH | DIMENSIONS..=COLOR) => {
                self.word(register)
            }
            _ => {
                cx.unmodeled();
                0
            }
        })
    }
    fn write(&mut self, cx: &mut Cx<'_>, address: u64, size: u8, value: u64) {
        let Ok(value) = u32::try_from(value) else {
            return cx.unmodeled();
        };
        if size != 4 || address & 3 != 0 {
            return cx.unmodeled();
        }
        match address - BASE {
            RESET => {
                if value & 1 != 0 {
                    self.state = State::default();
                    self.update_irq(cx);
                }
            }
            STATUS => {
                self.state.pending &= !value;
                self.update_irq(cx);
            }
            ENABLE => {
                self.set_word(ENABLE, value);
                self.update_irq(cx);
            }
            MODE => {
                self.state.pending |= match value {
                    0 => 0,
                    MODE_ENCODE => READY,
                    MODE_DECODE => DECODER_READY,
                    _ => return cx.fail(format!("xp5-prores: mode {value} is not modelled")),
                };
                self.set_word(MODE, value);
                self.update_irq(cx);
            }
            START => {
                if value & 1 == 0 {
                    return;
                }
                if value & DECODE != 0 || self.word(MODE) != MODE_ENCODE {
                    return cx.fail("xp5-prores: start outside the encoder mode");
                }
                if self.state.due.is_some() {
                    return cx.fail("xp5-prores: start while a frame is in flight");
                }
                match cx.now().checked_add(self.ticks) {
                    Some(at) => self.state.due = Some(at),
                    None => cx.fail("xp5-prores deadline overflow"),
                }
            }
            register @ (FORMAT | OUTPUT | 0x2c | LUMA | 0x34 | CHROMA | 0x3c | PITCH
            | DIMENSIONS | CREATOR | UNKNOWN | COLOR) => self.set_word(register, value),
            _ => cx.unmodeled(),
        }
    }
    fn advance(&mut self, cx: &mut Cx<'_>) {
        if self.state.due.is_none_or(|at| at > cx.now()) {
            return;
        }
        self.state.due = None;
        let size = match self.encode(cx) {
            Ok(size) => size,
            Err(error) => return cx.fail(format!("xp5-prores: {error}")),
        };
        if self.state.frames == 0 {
            cx.log(&format!("xp5-prores: {:?}", self.config()));
        }
        self.state.frames += 1;
        self.set_word(CODED_SIZE, size);
        self.state.pending |= ENCODED | READY;
        self.update_irq(cx);
    }
    fn next_deadline(&self, _now: u64) -> Option<u64> {
        self.state.due
    }
    fn save(&self) -> Value {
        serde_json::to_value(&self.state).unwrap_or(Value::Null)
    }
    fn restore(&mut self, value: &Value) -> Result<(), String> {
        let state: State = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        self.check(&state)?;
        self.state = state;
        Ok(())
    }
    fn checkpoint(&self) -> Result<Checkpoint, String> {
        Checkpoint::encode(self.name(), &self.state)
    }
    fn validate_checkpoint(&self, saved: &Checkpoint) -> Result<(), String> {
        if !saved.children().is_empty() || !saved.blobs().is_empty() {
            return Err(format!("{} snapshot has unexpected parts", self.name()));
        }
        let state: State = saved.decode(self.name())?;
        self.check(&state)
    }
    fn restore_checkpoint(&mut self, saved: &Checkpoint) -> Result<(), String> {
        self.validate_checkpoint(saved)?;
        self.state = saved.decode(self.name())?;
        Ok(())
    }
    fn fingerprint(&self) -> Result<Value, String> {
        Ok(self.checkpoint()?.state())
    }
}

/// Kind `xp5-prores`: the window 0xffd18000..0xffd19000 with options `irq`
/// (the GIC INTID) and `run_ticks` (one frame).
pub fn register(bus: &mut DeviceGraph, window: &DeviceWindow) -> Result<(), String> {
    if window.base != BASE
        || window.size != SIZE
        || window
            .options
            .keys()
            .any(|key| !matches!(key.as_str(), "irq" | "run_ticks"))
    {
        return Err("invalid XP5 ProRes window or options".into());
    }
    let number = |key: &str| {
        window
            .options
            .get(key)
            .and_then(toml::Value::as_integer)
            .and_then(|n| u64::try_from(n).ok())
            .ok_or_else(|| format!("XP5 ProRes requires {key}"))
    };
    let irq = u32::try_from(number("irq")?).map_err(|e| e.to_string())?;
    let device = Prores::new(irq, number("run_ticks")?, host_movie_422)?;
    bus.register(BASE, SIZE, Box::new(device))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_emulator_devices::test_host::recording::RecordingHost;

    const RAM: u64 = 0x1_8000_0000;
    const OUT_AT: u64 = RAM + 0x1000;
    const IRQ: u32 = 211;
    const W: usize = 320;
    const H: usize = 240;

    fn gray(_: &Cx<'_>, width: usize, height: usize) -> Option<Vec<u8>> {
        Some(vec![128; width * height * 2])
    }
    fn host() -> RecordingHost {
        RecordingHost {
            ram: vec![0; 1 << 20],
            ram_base: RAM,
            ..RecordingHost::default()
        }
    }
    fn write(p: &mut Prores, h: &mut RecordingHost, register: u64, value: u32) -> Option<String> {
        let mut cx = Cx::new(h, 0, 0, 0);
        p.write(&mut cx, BASE + register, 4, value.into());
        cx.refusal().map(|r| format!("{r:?}"))
    }
    fn read(p: &mut Prores, h: &mut RecordingHost, register: u64) -> u32 {
        let mut cx = Cx::new(h, 0, 0, 0);
        let value = p.read(&mut cx, BASE + register, 4) as u32;
        assert_eq!(cx.refusal(), None, "{register:#x}");
        value
    }
    /// The driver's open (0x14c1954) for a small 422 HQ picture.
    fn open(p: &mut Prores, h: &mut RecordingHost) {
        for (register, value) in [
            (RESET, 1),
            (ENABLE, 0),
            (STATUS, STATUS_BITS),
            (DIMENSIONS, (H as u32) << 16 | W as u32),
            (CREATOR, 0x4655_4a49),
            (UNKNOWN, 0x10),
            (COLOR, 0x0101_0143),
            (FORMAT, 0),
            (PITCH, 0x400),
            (ENABLE, READY | ENCODED),
            (MODE, MODE_ENCODE),
        ] {
            assert_eq!(write(p, h, register, value), None, "{register:#x}");
        }
        assert_eq!(read(p, h, RESET), 0);
        assert_eq!(read(p, h, STATUS), READY);
        assert_eq!(write(p, h, STATUS, READY), None);
        assert_eq!(read(p, h, STATUS), 0);
    }
    /// The driver's frame start (0x14c1b54).
    fn start(p: &mut Prores, h: &mut RecordingHost) -> Option<String> {
        for (register, at) in [(OUTPUT, OUT_AT), (LUMA, RAM), (CHROMA, RAM)] {
            assert_eq!(write(p, h, register, at as u32), None);
            assert_eq!(write(p, h, register + 4, (at >> 32) as u32), None);
        }
        write(p, h, START, 1)
    }

    #[test]
    fn a_start_codes_one_frame_and_interrupts() {
        let (mut h, mut p) = (host(), Prores::new(IRQ, 1000, gray).unwrap());
        assert_eq!(read(&mut p, &mut h, IDLE), 1);
        open(&mut p, &mut h);
        assert_eq!(start(&mut p, &mut h), None);
        assert_eq!(read(&mut p, &mut h, IDLE), 0);
        assert!(start(&mut p, &mut h).is_some());
        h.now = p.next_deadline(h.now).unwrap();
        let mut cx = Cx::new(&mut h, 0, 0, 0);
        p.advance(&mut cx);
        assert_eq!(cx.refusal(), None);
        assert_eq!(h.irqs.last(), Some(&(IRQ, true)));
        assert_eq!(read(&mut p, &mut h, STATUS), ENCODED | READY);
        assert_eq!(read(&mut p, &mut h, ENCODE_ERROR), 0);
        let size = read(&mut p, &mut h, CODED_SIZE);
        let at = (OUT_AT - RAM) as usize;
        assert_eq!(h.ram[at..at + 4], size.to_be_bytes());
        assert_eq!(&h.ram[at + 4..at + 8], b"icpf");
        assert_eq!(&h.ram[at + 12..at + 16], b"FUJI");
        assert_eq!(write(&mut p, &mut h, STATUS, ENCODED | READY), None);
        assert_eq!(h.irqs.last(), Some(&(IRQ, false)));
        assert_eq!(write(&mut p, &mut h, MODE, 0), None);
        assert_eq!(read(&mut p, &mut h, IDLE), 1);
        assert_eq!(read(&mut p, &mut h, STATUS), 0);
    }

    #[test]
    fn a_frame_in_flight_survives_a_checkpoint() {
        let (mut h, mut p) = (host(), Prores::new(IRQ, 1000, gray).unwrap());
        open(&mut p, &mut h);
        assert_eq!(start(&mut p, &mut h), None);
        let saved = p.checkpoint().unwrap();
        let mut restored = Prores::new(IRQ, 1000, gray).unwrap();
        restored.restore_checkpoint(&saved).unwrap();
        assert_eq!(restored.next_deadline(0), p.next_deadline(0));
        assert_eq!(restored.save(), p.save());
    }

    /// The driver pulses the decoder mode before it stops the clock
    /// (0x14c223c); the encoder opens normally afterwards.
    #[test]
    fn a_decoder_mode_pulse_starts_nothing() {
        let (mut h, mut p) = (host(), Prores::new(IRQ, 1000, gray).unwrap());
        for mode in [MODE_DECODE, 0] {
            assert_eq!(write(&mut p, &mut h, MODE, mode), None);
            assert_eq!(read(&mut p, &mut h, IDLE), 1);
        }
        assert_eq!(read(&mut p, &mut h, STATUS), DECODER_READY);
        assert!(h.irqs.iter().all(|(_, high)| !high));
        assert_eq!(p.next_deadline(0), None);
        open(&mut p, &mut h);
    }

    #[test]
    fn a_size_the_codec_refuses_renders_and_writes_nothing() {
        fn never(_: &Cx<'_>, width: usize, height: usize) -> Option<Vec<u8>> {
            panic!("rendered {width}x{height}")
        }
        for (width, height) in [
            (0, 0),
            (14, 240),
            (320, 15),
            (321, 240),
            (8194, 240),
            (16382, 8191),
        ] {
            let (mut h, mut p) = (host(), Prores::new(IRQ, 1000, never).unwrap());
            h.ram.fill(0xa5);
            open(&mut p, &mut h);
            assert_eq!(
                write(&mut p, &mut h, DIMENSIONS, height << 16 | width),
                None
            );
            h.irqs.clear();
            assert_eq!(start(&mut p, &mut h), None);
            h.now = p.next_deadline(h.now).unwrap();
            let mut cx = Cx::new(&mut h, 0, 0, 0);
            p.advance(&mut cx);
            let refusal = format!("{:?}", cx.refusal().expect("refused"));
            assert!(refusal.contains(&format!("{width}x{height}")), "{refusal}");
            assert!(h.ram.iter().all(|byte| *byte == 0xa5));
            assert_eq!(read(&mut p, &mut h, STATUS), 0);
            assert_eq!(read(&mut p, &mut h, CODED_SIZE), 0);
            assert!(h.irqs.iter().all(|(_, high)| !high));
        }
    }

    #[test]
    fn unmodelled_work_is_refused() {
        let (mut h, mut p) = (host(), Prores::new(IRQ, 1000, gray).unwrap());
        assert!(write(&mut p, &mut h, MODE, 3).is_some());
        assert!(start(&mut p, &mut h).is_some());
        assert_eq!(write(&mut p, &mut h, MODE, MODE_DECODE), None);
        assert!(write(&mut p, &mut h, START, DECODE | 1).is_some());
        assert!(write(&mut p, &mut h, 0x60, 1).is_some());
    }
}
