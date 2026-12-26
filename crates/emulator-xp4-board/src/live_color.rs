//! The X-Processor 4 live-view color unit's page (opt-in): words that read back
//! their last write, as register storage does, whose film law the MOVDC live
//! view is painted with (see
//! [`fujimod_emulator_xpp::development::live_view_color`] and
//! [`fujimod_emulator_xpp::development::live_view_toning`] for the words read).
//! The scene's sRGB bytes enter as 14-bit linear levels (declared: the scene's
//! linear level times 16383, as the declared sensor's still read-out reaches
//! the still law); the law's full-range Y, Cb, Cr leave as BT.601 limited range
//! (declared: the display's video conversion is the limited-range one). The law
//! is sampled into a colour cube, rebuilt after the page changes; the cube is
//! derived, not state.
use fujimod_emulator_devices::{Cx, Device};
use fujimod_emulator_imaging::color_cube::ColorCube;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The page's size in bytes.
pub const SIZE: u64 = 0x1000;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveColor {
    base: u64,
    /// Nonzero words by offset within the page.
    words: BTreeMap<u64, u32>,
    /// The cube of the current words, once asked for (`Some(None)`: no law).
    #[serde(skip)]
    cube: Option<Option<Arc<ColorCube>>>,
}

impl LiveColor {
    pub fn new(base: u64) -> Result<Self, String> {
        if !base.is_multiple_of(SIZE) || base + SIZE > 1 << 32 {
            return Err("Invalid XP4 live-view color page".into());
        }
        Ok(Self {
            base,
            words: BTreeMap::new(),
            cube: None,
        })
    }
    /// The cube of the programmed film law, or `None` while the page holds
    /// none.
    pub fn cube(&mut self) -> Option<Arc<ColorCube>> {
        if self.cube.is_none() {
            self.cube = Some(cube(&self.words).map(Arc::new));
        }
        self.cube.clone().flatten()
    }
    fn offset(&self, address: u64, size: u8) -> Option<u64> {
        let offset = address.checked_sub(self.base)?;
        (size != 0 && offset < SIZE && u64::from(size) <= 4 - (address & 3)).then_some(offset)
    }
    fn validate_self(&self, state: &Self) -> Result<(), String> {
        if state.base != self.base
            || state
                .words
                .iter()
                .any(|(&o, &v)| o & 3 != 0 || o >= SIZE || v == 0)
        {
            return Err("Invalid XP4 live-view color checkpoint".into());
        }
        Ok(())
    }
}

/// The cube of the page's words (offsets within the page), if they hold a law.
pub fn cube(words: &BTreeMap<u64, u32>) -> Option<ColorCube> {
    use fujimod_emulator_imaging::xtrans::srgb_to_linear;
    let law = fujimod_emulator_xpp::development::live_view_color(words).ok()?;
    let [tone_cb, tone_cr] = fujimod_emulator_xpp::development::live_view_toning(words);
    let level: [u16; 256] =
        std::array::from_fn(|v| (srgb_to_linear(v as u8) * 16383.0).round().min(16383.0) as u16);
    Some(ColorCube::build(|rgb| {
        let [y, cb, cr] = law.pixel(rgb.map(|v| level[usize::from(v)]));
        let (cb, cr) = (
            (f64::from(cb) + tone_cb).round() as i32,
            (f64::from(cr) + tone_cr).round() as i32,
        );
        let chroma = |c: i32| 128 + ((c.clamp(0, 255) - 128) * 224 + 127) / 255;
        [
            16 + (y.clamp(0, 255) * 219 + 127) / 255,
            chroma(cb),
            chroma(cr),
        ]
    }))
}

impl Device for LiveColor {
    fn future_deadline_is_stable(&self) -> bool {
        true
    }
    fn name(&self) -> &'static str {
        "xp4-live-view-color"
    }
    fn read(&mut self, cx: &mut Cx<'_>, address: u64, size: u8) -> u64 {
        let Some(offset) = self.offset(address, size) else {
            cx.unmodeled();
            return 0;
        };
        let word = u64::from(self.words.get(&(offset & !3)).copied().unwrap_or(0));
        (word >> ((offset & 3) * 8)) & ((1u64 << (u32::from(size) * 8)) - 1)
    }
    fn write(&mut self, cx: &mut Cx<'_>, address: u64, size: u8, value: u64) {
        let Some(offset) = self.offset(address, size) else {
            cx.unmodeled();
            return;
        };
        let at = offset & !3;
        let shift = (offset & 3) * 8;
        let mask = (((1u64 << (u32::from(size) * 8)) - 1) << shift) as u32;
        let old = self.words.get(&at).copied().unwrap_or(0);
        let merged = (old & !mask) | ((value << shift) as u32 & mask);
        if merged == old {
            return;
        }
        if merged == 0 {
            self.words.remove(&at);
        } else {
            self.words.insert(at, merged);
        }
        self.cube = None;
    }
    fn save(&self) -> Value {
        json!(self)
    }
    fn checkpoint(&self) -> Result<fujimod_emulator_devices::checkpoint::Checkpoint, String> {
        fujimod_emulator_devices::checkpoint::Checkpoint::encode(self.name(), self)
    }
    fn validate_checkpoint(
        &self,
        data: &fujimod_emulator_devices::checkpoint::Checkpoint,
    ) -> Result<(), String> {
        self.validate_self(&data.decode(self.name())?)
    }
    fn restore_checkpoint(
        &mut self,
        data: &fujimod_emulator_devices::checkpoint::Checkpoint,
    ) -> Result<(), String> {
        let saved: Self = data.decode(self.name())?;
        self.validate_self(&saved)?;
        *self = saved;
        Ok(())
    }
    fn restore(&mut self, value: &Value) -> Result<(), String> {
        let state: Self = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        self.validate_self(&state)?;
        *self = state;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_emulator_devices::test_host::recording::RecordingHost;

    const BASE: u64 = 0xfff6_8000;

    /// A programmed page: identity film matrix, straight curves over equal
    /// segments, the JFIF YCbCr matrix, no chroma matrix or bands.
    fn programmed() -> Vec<(u64, u32)> {
        let mut words = vec![(0x300, 0x400), (0x308, 0x400_0000), (0x314, 0x400)];
        words.extend([(0x400, 0x4444_4444), (0x404, 0x44)]);
        for slot in 0..3u64 {
            for i in 0..16u64 {
                let point = |n: u64| if n > 30 { 0 } else { (n * 16383 / 30) as u32 };
                let word = point(2 * i) | point(2 * i + 1) << 16;
                words.push((0x408 + 0x40 * slot + 4 * i, word));
            }
        }
        words.extend([
            (0x500, 0x0259_0132),
            (0x504, 0x75),
            (0x508, 0x1ead_1f53),
            (0x50c, 0x200),
            (0x510, 0x1e53_0200),
            (0x514, 0x1fad),
        ]);
        words
    }

    fn write(unit: &mut LiveColor, host: &mut RecordingHost, offset: u64, size: u8, value: u64) {
        unit.write(&mut Cx::new(host, 0, 0, 0), BASE + offset, size, value);
    }

    fn read(unit: &mut LiveColor, host: &mut RecordingHost, offset: u64, size: u8) -> u64 {
        unit.read(&mut Cx::new(host, 0, 0, 0), BASE + offset, size)
    }

    #[test]
    fn words_read_back_by_lane() {
        let (mut unit, mut host) = (LiveColor::new(BASE).unwrap(), RecordingHost::default());
        write(&mut unit, &mut host, 0x534, 4, 0x1fe1_0455);
        write(&mut unit, &mut host, 0x536, 2, 0x1f78);
        assert_eq!(read(&mut unit, &mut host, 0x534, 4), 0x1f78_0455);
        assert_eq!(read(&mut unit, &mut host, 0x535, 1), 0x04);
        write(&mut unit, &mut host, 0x534, 4, 0);
        assert!(unit.words.is_empty());
        assert!(LiveColor::new(BASE + 4).is_err());
    }

    #[test]
    fn the_cube_follows_the_programmed_words() {
        let (mut unit, mut host) = (LiveColor::new(BASE).unwrap(), RecordingHost::default());
        assert!(unit.cube().is_none());
        for (offset, value) in programmed() {
            write(&mut unit, &mut host, offset, 4, value.into());
        }
        let cube = unit.cube().unwrap();
        // Limited range: black and white at 16 and 235, greys neutral.
        assert_eq!(cube.sample([0, 0, 0]), [16, 128, 128]);
        assert_eq!(cube.sample([255, 255, 255]), [235, 128, 128]);
        assert_eq!(cube.sample([128, 128, 128])[1..], [128, 128]);
        // No chroma matrix (as ACROS programs a zero one) leaves only luma;
        // the identity keeps the law's chroma.
        assert_eq!(cube.sample([255, 0, 0])[1..], [128, 128]);
        write(&mut unit, &mut host, 0x534, 4, 0x400);
        write(&mut unit, &mut host, 0x538, 4, 0x400);
        let red = unit.cube().unwrap().sample([255, 0, 0]);
        assert!(red[2] > 200, "{red:?}");
        write(&mut unit, &mut host, 0x534, 4, 0);
        write(&mut unit, &mut host, 0x538, 4, 0);
        // ... and SEPIA's toning word tones every grey.
        write(&mut unit, &mut host, 0xca0, 4, 0x01cc_0233);
        let toned = unit.cube().unwrap().sample([128, 128, 128]);
        assert!(toned[1] < 128 && toned[2] > 128, "{toned:?}");
    }

    #[test]
    fn checkpoints_keep_the_page_and_drop_the_cube() {
        let (mut unit, mut host) = (LiveColor::new(BASE).unwrap(), RecordingHost::default());
        for (offset, value) in programmed() {
            write(&mut unit, &mut host, offset, 4, value.into());
        }
        let cube = unit.cube().unwrap();
        let saved = unit.checkpoint().unwrap();
        let mut restored = LiveColor::new(BASE).unwrap();
        restored.restore_checkpoint(&saved).unwrap();
        assert_eq!(restored.words, unit.words);
        assert_eq!(*restored.cube().unwrap(), *cube);
        let other = LiveColor::new(BASE + SIZE).unwrap();
        assert!(other.validate_checkpoint(&saved).is_err());
    }
}
