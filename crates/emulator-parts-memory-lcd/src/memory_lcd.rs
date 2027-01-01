//! Write-only, line-addressed monochrome memory LCD words.
//!
//! Each row starts with a write bit and a reversed, one-based row address of
//! the declared width, followed by MSB-first pixel words. A zero header ends an update.
//! Geometry and pixel polarity are constructor inputs, not a silicon identity.
//! This peer does not model a controller clock, selection wiring, or analog LCD
//! behavior; the connected controller owns those.

use fujimod_emulator_devices::checkpoint::Checkpoint;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    pub columns: u16,
    pub rows: u16,
    /// Width of the row address in the header's low bits: 8 or 9.
    pub address_bits: u8,
    pub one_is_white: bool,
    pub initial_high: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialRow {
    row: u16,
    words: Vec<u16>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    partial: Option<PartialRow>,
    /// Packed MSB-first pixel bytes in addressed-row order.
    #[serde(skip)]
    pixels: Vec<u8>,
    row_writes: u64,
    updates: u64,
    dirty: bool,
}

pub struct MemoryLcd {
    options: Options,
    state: State,
}

impl MemoryLcd {
    pub fn new(options: Options) -> Result<Self, String> {
        if options.columns == 0
            || options.columns > 1024
            || !options.columns.is_multiple_of(16)
            || !(8..=9).contains(&options.address_bits)
            || !(1..1 << options.address_bits).contains(&options.rows)
        {
            return Err(
                "memory LCD geometry requires 16-bit rows and eight- or nine-bit addresses".into(),
            );
        }
        Ok(Self {
            state: State {
                partial: None,
                pixels: vec![
                    if options.initial_high { 255 } else { 0 };
                    usize::from(options.columns / 8) * usize::from(options.rows)
                ],
                row_writes: 0,
                updates: 0,
                dirty: false,
            },
            options,
        })
    }

    fn words_per_row(&self) -> usize {
        usize::from(self.options.columns / 16)
    }

    fn row_address(&self, word: u16) -> Result<u16, String> {
        let mask = (1 << self.options.address_bits) - 1;
        if word & !mask != 0x8000 {
            return Err("unsupported memory LCD row header".into());
        }
        let row = (word & mask).reverse_bits() >> (16 - self.options.address_bits);
        if !(1..=self.options.rows).contains(&row) {
            return Err("memory LCD row address is outside its raster".into());
        }
        Ok(row)
    }

    /// Preflight a word without changing the row, raster, or update count.
    pub fn validate_word(&self, word: u16) -> Result<(), String> {
        if self.state.partial.is_none() && word != 0 {
            self.row_address(word)?;
        }
        if self.state.partial.is_none() && word == 0 && self.state.updates == u64::MAX {
            return Err("memory LCD update count overflow".into());
        }
        if self
            .state
            .partial
            .as_ref()
            .is_some_and(|row| row.words.len() + 1 == self.words_per_row())
            && self.state.row_writes == u64::MAX
        {
            return Err("memory LCD row count overflow".into());
        }
        Ok(())
    }

    /// Accept a word already delivered by a modeled transmit-only controller.
    /// A partial row never changes visible pixels.
    pub fn write_word(&mut self, word: u16) -> Result<(), String> {
        self.validate_word(word)?;
        if let Some(row) = &mut self.state.partial {
            row.words.push(word);
            if row.words.len() == usize::from(self.options.columns / 16) {
                let row = self.state.partial.take().unwrap();
                let stride = usize::from(self.options.columns / 8);
                let start = usize::from(row.row - 1) * stride;
                for (index, word) in row.words.into_iter().enumerate() {
                    self.state.pixels[start + index * 2..start + index * 2 + 2]
                        .copy_from_slice(&word.to_be_bytes());
                }
                self.state.row_writes += 1;
                self.state.dirty = true;
            }
        } else if word == 0 {
            self.state.updates += 1;
            self.state.dirty = false;
        } else {
            self.state.partial = Some(PartialRow {
                row: self.row_address(word)?,
                words: Vec::new(),
            });
        }
        Ok(())
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    /// Complete rows written since reset. Observational.
    pub fn row_writes(&self) -> u64 {
        self.state.row_writes
    }

    /// Update terminators seen since reset. Observational.
    pub fn updates(&self) -> u64 {
        self.state.updates
    }

    /// Grayscale raster with the declared one-bit polarity. This is peer memory,
    /// not evidence that a camera's main display controller produced a frame.
    pub fn raster(&self) -> Vec<u8> {
        self.state
            .pixels
            .iter()
            .flat_map(|byte| {
                (0..8).map(move |bit| {
                    if (byte & (0x80 >> bit) != 0) == self.options.one_is_white {
                        255
                    } else {
                        0
                    }
                })
            })
            .collect()
    }

    pub fn validate_state(&self, options: &Options, state: &State) -> Result<(), String> {
        if options != &self.options
            || state.pixels.len() != self.state.pixels.len()
            || state.partial.as_ref().is_some_and(|row| {
                !(1..=self.options.rows).contains(&row.row)
                    || row.words.len() >= self.words_per_row()
            })
            || (state.dirty && state.row_writes == 0)
        {
            return Err("memory LCD state or wiring differs".into());
        }
        Ok(())
    }

    pub fn restore(&mut self, options: &Options, state: State) -> Result<(), String> {
        self.validate_state(options, &state)?;
        self.state = state;
        Ok(())
    }

    pub fn options(&self) -> &Options {
        &self.options
    }

    pub fn checkpoint(&self) -> Result<Checkpoint, String> {
        Ok(
            Checkpoint::encode("memory-lcd", &(&self.options, &self.state))?
                .with_blobs(vec![self.state.pixels.clone().into()]),
        )
    }

    pub fn validate_checkpoint(&self, saved: &Checkpoint) -> Result<(), String> {
        if !saved.children().is_empty() || saved.blobs().len() != 1 {
            return Err("memory LCD checkpoint requires one raster blob".into());
        }
        let (options, mut state): (Options, State) = saved.decode("memory-lcd")?;
        state.pixels = saved.blobs()[0].to_vec();
        self.validate_state(&options, &state)
    }

    pub fn restore_checkpoint(&mut self, saved: &Checkpoint) -> Result<(), String> {
        self.validate_checkpoint(saved)?;
        let (options, mut state): (Options, State) = saved.decode("memory-lcd")?;
        state.pixels = saved.blobs()[0].to_vec();
        self.restore(&options, state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Options {
        Options {
            columns: 32,
            rows: 3,
            address_bits: 9,
            one_is_white: true,
            initial_high: false,
        }
    }

    fn header(row: u16) -> u16 {
        0x8000 | (row.reverse_bits() >> 7)
    }

    #[test]
    fn preflight_and_partial_rows_do_not_change_pixels() {
        let mut lcd = MemoryLcd::new(options()).unwrap();
        let initial = lcd.state().clone();
        lcd.validate_word(header(3)).unwrap();
        assert_eq!(lcd.state(), &initial);
        lcd.write_word(header(3)).unwrap();
        lcd.write_word(0x8001).unwrap();
        assert_eq!(lcd.raster(), vec![0; 96]);
        lcd.write_word(1).unwrap();
        assert_eq!(lcd.state.row_writes, 1);
        assert_eq!(lcd.raster()[64], 255);
        assert_eq!(lcd.raster()[79], 255);
        assert_eq!(lcd.raster()[95], 255);
        assert_eq!(lcd.state.updates, 0);
        lcd.write_word(0).unwrap();
        assert_eq!(lcd.state.updates, 1);
        assert!(!lcd.state.dirty);
    }

    #[test]
    fn rows_may_be_updated_out_of_order_or_repeated() {
        let mut lcd = MemoryLcd::new(options()).unwrap();
        for (row, word) in [(3, 0xffff), (1, 0x8000), (3, 0)] {
            for word in [header(row), word, 0] {
                lcd.write_word(word).unwrap();
            }
        }
        assert_eq!(lcd.state.row_writes, 3);
        assert_eq!(lcd.raster().iter().filter(|&&p| p == 255).count(), 1);
        assert_eq!(lcd.raster()[0], 255);
    }

    #[test]
    fn zero_pixel_word_is_not_an_update_terminator() {
        let mut lcd = MemoryLcd::new(options()).unwrap();
        for word in [header(1), 0, 0] {
            lcd.write_word(word).unwrap();
        }
        assert_eq!(lcd.state.row_writes, 1);
        assert_eq!(lcd.state.updates, 0);
        lcd.write_word(0).unwrap();
        assert_eq!(lcd.state.updates, 1);
    }

    #[test]
    fn malformed_header_refuses_without_state_changes() {
        let mut lcd = MemoryLcd::new(options()).unwrap();
        for word in [0x8000, header(4), 0x8201, 0x4001, 0xffff] {
            let before = lcd.state().clone();
            assert!(lcd.write_word(word).is_err());
            assert_eq!(lcd.state(), &before);
        }
    }

    #[test]
    fn polarity_is_an_explicit_peer_input() {
        let mut input = options();
        input.one_is_white = false;
        let lcd = MemoryLcd::new(input).unwrap();
        assert_eq!(lcd.raster(), vec![255; 96]);
    }

    #[test]
    fn partial_row_resumes_and_wiring_changes_refuse() {
        let mut lcd = MemoryLcd::new(options()).unwrap();
        lcd.write_word(header(2)).unwrap();
        lcd.write_word(0x8000).unwrap();
        let mut restored = MemoryLcd::new(options()).unwrap();
        restored
            .restore(lcd.options(), lcd.state().clone())
            .unwrap();
        for part in [&mut lcd, &mut restored] {
            part.write_word(1).unwrap();
            part.write_word(0).unwrap();
        }
        assert_eq!(restored.state(), lcd.state());
        assert_eq!(restored.raster(), lcd.raster());
        let mut changed = options();
        changed.one_is_white = false;
        assert!(restored.restore(&changed, lcd.state().clone()).is_err());
    }

    #[test]
    fn invalid_saved_state_refuses_atomically() {
        let mut lcd = MemoryLcd::new(options()).unwrap();
        let before = lcd.state().clone();
        let mut bad = before.clone();
        bad.pixels.pop();
        assert!(lcd.restore(&options(), bad).is_err());
        let mut bad = before.clone();
        bad.partial = Some(PartialRow {
            row: 0,
            words: vec![],
        });
        assert!(lcd.restore(&options(), bad).is_err());
        let mut bad = before.clone();
        bad.partial = Some(PartialRow {
            row: 1,
            words: vec![0; 2],
        });
        assert!(lcd.restore(&options(), bad).is_err());
        assert_eq!(lcd.state(), &before);
    }

    #[test]
    fn binary_checkpoint_resumes_without_embedding_raster_in_metadata() {
        let mut lcd = MemoryLcd::new(options()).unwrap();
        lcd.write_word(header(2)).unwrap();
        lcd.write_word(0x8000).unwrap();
        let saved = lcd.checkpoint().unwrap();
        assert_eq!(saved.blobs().len(), 1);
        assert!(
            serde_json::to_value(lcd.state())
                .unwrap()
                .get("pixels")
                .is_none()
        );
        let mut restored = MemoryLcd::new(options()).unwrap();
        restored.restore_checkpoint(&saved).unwrap();
        assert_eq!(restored.state(), lcd.state());
        for part in [&mut lcd, &mut restored] {
            part.write_word(1).unwrap();
            part.write_word(0).unwrap();
        }
        assert_eq!(restored.state(), lcd.state());
        let bad = saved.with_blobs(vec![vec![0].into()]);
        let before = restored.state().clone();
        assert!(restored.restore_checkpoint(&bad).is_err());
        assert_eq!(restored.state(), &before);
    }

    #[test]
    fn initial_memory_is_a_declared_input_not_an_inferred_reset() {
        let mut input = options();
        input.initial_high = true;
        let lcd = MemoryLcd::new(input).unwrap();
        assert_eq!(lcd.raster(), vec![255; 96]);
    }

    #[test]
    fn a_complete_240_by_320_update_retains_every_addressed_row() {
        let mut lcd = MemoryLcd::new(Options {
            columns: 240,
            rows: 320,
            address_bits: 9,
            one_is_white: true,
            initial_high: false,
        })
        .unwrap();
        for row in (1..=320).rev() {
            lcd.write_word(header(row)).unwrap();
            for _ in 0..15 {
                lcd.write_word(0xffff).unwrap();
            }
        }
        assert_eq!(lcd.state.row_writes, 320);
        assert_eq!(lcd.state.updates, 0);
        assert_eq!(lcd.raster(), vec![255; 240 * 320]);
        lcd.write_word(0).unwrap();
        assert_eq!(lcd.state.updates, 1);
        assert_eq!(lcd.checkpoint().unwrap().blobs()[0].len(), 9600);
    }

    #[test]
    fn eight_bit_row_headers_address_their_own_rows() {
        let declared = Options {
            columns: 16,
            rows: 128,
            address_bits: 8,
            one_is_white: true,
            initial_high: false,
        };
        let mut lcd = MemoryLcd::new(declared.clone()).unwrap();
        // Row 1 is 0x8080 and row 128 is 0x8001: the write bit, then eight reversed address bits.
        for (word, row) in [(0x8080, 1), (0x8040, 2), (0x8001, 128)] {
            lcd.write_word(word).unwrap();
            lcd.write_word(0xffff).unwrap();
            assert_eq!(lcd.raster()[(row - 1) * 16..row * 16], [255; 16]);
        }
        assert_eq!(lcd.raster().iter().filter(|&&p| p == 255).count(), 48);
        for word in [0x8000, 0x8081, 0x8100] {
            assert!(lcd.write_word(word).is_err());
        }
        for (rows, address_bits) in [(256, 8), (1, 7), (1, 10)] {
            assert!(
                MemoryLcd::new(Options {
                    rows,
                    address_bits,
                    ..declared.clone()
                })
                .is_err()
            );
        }
    }

    #[test]
    fn counters_cannot_wrap_or_partially_accept_a_word() {
        let mut lcd = MemoryLcd::new(options()).unwrap();
        lcd.state.updates = u64::MAX;
        let before = lcd.state.clone();
        assert!(lcd.write_word(0).is_err());
        assert_eq!(lcd.state, before);
        lcd.state.updates = 0;
        lcd.write_word(header(1)).unwrap();
        lcd.write_word(0x8000).unwrap();
        lcd.state.row_writes = u64::MAX;
        let before = lcd.state.clone();
        assert!(lcd.write_word(0).is_err());
        assert_eq!(lcd.state, before);
    }

    #[test]
    fn geometry_is_bounded_and_word_aligned() {
        for (columns, rows) in [(0, 1), (17, 1), (1040, 1), (16, 0), (16, 512)] {
            assert!(
                MemoryLcd::new(Options {
                    columns,
                    rows,
                    address_bits: 9,
                    one_is_white: true,
                    initial_high: false,
                })
                .is_err()
            );
        }
    }
}
