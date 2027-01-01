//! Declared opcode/payload capture words routed to a memory LCD link.
//!
//! A capture channel's transmit register receives 32-bit words from a DMA
//! engine. The declaration names the opcodes (the word's upper half) whose low
//! half is one panel payload word, and the opcodes accepted as capture control
//! words that carry no panel payload. Every other word refuses.
//!
//! This part owns no clock and no chip select: the link below it keeps the
//! payload framing, bit period and selection input, and the peer keeps the
//! raster. A connected controller (the capture channel or board) must drive
//! `advance` from `next_deadline` and supply `select`; nothing here infers a
//! clock, a physical panel identity, a mux, or an interrupt route.

use crate::memory_lcd::{MemoryLcd, Options as PeerOptions};
use crate::memory_lcd_link::Link;
use fujimod_emulator_devices::checkpoint::Checkpoint;
use fujimod_emulator_devices::dma::{self, Direction};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

/// Every accepted word is one 32-bit transmit beat.
const WORD_BYTES: u8 = 4;
/// Bound on each declared opcode list, so a declaration stays reviewable.
const MAX_OPCODES: usize = 32;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    /// Opcodes whose low 16 bits are one panel payload word.
    pub payload_opcodes: Vec<u16>,
    /// Opcodes accepted as capture control words with no panel payload.
    pub control_opcodes: Vec<u16>,
}

fn validate_options(options: &Options) -> Result<(), String> {
    if options.payload_opcodes.is_empty()
        || options.payload_opcodes.len() > MAX_OPCODES
        || options.control_opcodes.len() > MAX_OPCODES
    {
        return Err("panel word stream needs a bounded nonzero payload opcode list".into());
    }
    let mut seen = options.payload_opcodes.clone();
    seen.extend_from_slice(&options.control_opcodes);
    seen.sort_unstable();
    if seen.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err("panel word stream opcode lists must be disjoint".into());
    }
    Ok(())
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    words: u64,
    payloads: u64,
    controls: u64,
}

pub struct PanelStream {
    bit_period_ns: u64,
    options: Options,
    state: State,
    link: Link,
}

/// A stream shared by its controller and its DMA transmit port.
pub type Shared = Arc<Mutex<PanelStream>>;

impl PanelStream {
    pub fn new(bit_period_ns: u64, peer: PeerOptions, options: Options) -> Result<Self, String> {
        validate_options(&options)?;
        Ok(Self {
            bit_period_ns,
            options,
            state: State::default(),
            link: Link::new(bit_period_ns, peer)?,
        })
    }

    /// Build the shared stream a controller advances and a port transmits into.
    pub fn shared(
        bit_period_ns: u64,
        peer: PeerOptions,
        options: Options,
    ) -> Result<Shared, String> {
        Ok(Arc::new(Mutex::new(Self::new(
            bit_period_ns,
            peer,
            options,
        )?)))
    }

    /// The DMA transmit port of a shared stream.
    pub fn port(stream: &Shared) -> dma::SharedPort {
        // Unsized coercion from the concrete stream handle to the port handle.
        let shared: Shared = Arc::clone(stream);
        shared
    }

    /// Selection is a declared hardware input, not a guessed GPIO or mux.
    pub fn select(&mut self, now: u64, selected: bool) -> Result<(), String> {
        self.link.select(now, selected)
    }

    /// The declared bit period of the link.
    pub fn bit_period_ns(&self) -> u64 {
        self.bit_period_ns
    }

    /// The declared opcode lists.
    pub fn options(&self) -> &Options {
        &self.options
    }

    /// The link can take one more payload word now.
    pub fn ready(&self) -> bool {
        self.link.ready()
    }

    pub fn next_deadline(&self) -> Option<u64> {
        self.link.next_deadline()
    }

    /// Deliver any payload word whose bit periods have elapsed.
    pub fn advance(&mut self, now: u64) -> Result<bool, String> {
        self.link.advance(now)
    }

    /// One transmit beat: route a declared payload word, or accept a declared
    /// capture control word. An undeclared opcode refuses by name.
    pub fn word(&mut self, now: u64, bytes: u8, value: u64) -> Result<(), String> {
        if bytes != WORD_BYTES || value >> 32 != 0 {
            return Err("panel word stream takes 32-bit transmit words".into());
        }
        if self.state.words == u64::MAX {
            return Err("panel word stream word count overflow".into());
        }
        let opcode = (value >> 16) as u16;
        if self.options.payload_opcodes.contains(&opcode) {
            if self.state.payloads == u64::MAX {
                return Err("panel word stream payload count overflow".into());
            }
            self.link.transmit(now, value as u16)?;
            self.state.payloads += 1;
        } else if self.options.control_opcodes.contains(&opcode) {
            if self.state.controls == u64::MAX {
                return Err("panel word stream control count overflow".into());
            }
            self.state.controls += 1;
        } else {
            return Err(format!(
                "panel word stream opcode {opcode:#06x} is not declared"
            ));
        }
        self.state.words += 1;
        Ok(())
    }

    /// The peer raster. Peer memory, not evidence that a camera produced a frame.
    pub fn peer(&self) -> &MemoryLcd {
        self.link.peer()
    }

    pub fn checkpoint(&self) -> Result<Checkpoint, String> {
        Ok(Checkpoint::encode(
            "panel-word-stream",
            &(self.bit_period_ns, &self.options, &self.state),
        )?
        .with_children(vec![self.link.checkpoint()?]))
    }

    pub fn validate_checkpoint(&self, saved: &Checkpoint) -> Result<(), String> {
        let [link] = saved.children() else {
            return Err("panel word stream checkpoint requires one link".into());
        };
        if !saved.blobs().is_empty() {
            return Err("panel word stream checkpoint has unexpected blobs".into());
        }
        let (period, options, _): (u64, Options, State) = saved.decode("panel-word-stream")?;
        if period != self.bit_period_ns || options != self.options {
            return Err("panel word stream clock or opcode declaration differs".into());
        }
        self.link.validate_checkpoint(link)
    }

    pub fn restore_checkpoint(&mut self, saved: &Checkpoint) -> Result<(), String> {
        self.validate_checkpoint(saved)?;
        let (_, _, state): (u64, Options, State) = saved.decode("panel-word-stream")?;
        let mut restored = Link::new(self.bit_period_ns, self.peer().options().clone())?;
        restored.restore_checkpoint(&saved.children()[0])?;
        self.state = state;
        self.link = restored;
        Ok(())
    }
}

impl dma::Port for PanelStream {
    fn request(&self, direction: Direction, _burst: bool) -> Option<u64> {
        // No declared FIFO: the request line reflects the panel's own capacity,
        // so a controller waits instead of overrunning it.
        (direction == Direction::Transmit && self.ready()).then_some(0)
    }

    fn receive(&mut self, _now: u64, _bytes: u8) -> Result<u64, String> {
        Err("panel word stream cannot receive".into())
    }

    fn transmit(&mut self, now: u64, bytes: u8, value: u64) -> Result<(), String> {
        self.word(now, bytes, value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_emulator_devices::dma::Port;

    const PERIOD: u64 = 25;

    fn options() -> Options {
        Options {
            payload_opcodes: vec![0x78c1, 0x78d1],
            control_opcodes: vec![0x0000, 0x0004, 0x0007, 0x6006, 0x600e, 0x6081],
        }
    }

    fn peer() -> PeerOptions {
        PeerOptions {
            columns: 240,
            rows: 320,
            address_bits: 9,
            one_is_white: true,
            initial_high: false,
        }
    }

    fn header(row: u16) -> u16 {
        0x8000 | (row.reverse_bits() >> 7)
    }

    fn control(port: &dma::SharedPort, now: &mut u64, opcode: u16) {
        assert!(
            port.lock()
                .unwrap()
                .request(Direction::Transmit, false)
                .is_some()
        );
        port.lock()
            .unwrap()
            .transmit(*now, 4, u64::from(opcode) << 16)
            .unwrap();
        *now += PERIOD;
    }

    fn payload(stream: &Shared, port: &dma::SharedPort, now: &mut u64, value: u16) {
        assert!(
            port.lock()
                .unwrap()
                .request(Direction::Transmit, false)
                .is_some()
        );
        port.lock()
            .unwrap()
            .transmit(*now, 4, 0x78c1_0000 | u64::from(value))
            .unwrap();
        *now += PERIOD * 16;
        assert!(stream.lock().unwrap().advance(*now).unwrap());
    }

    #[test]
    fn control_words_never_reach_the_panel() {
        let mut stream = PanelStream::new(PERIOD, peer(), options()).unwrap();
        stream.select(0, true).unwrap();
        let before = stream.peer().checkpoint().unwrap();
        for opcode in [0x6081u16, 0x0000, 0x6006, 0x0004, 0x0007, 0x600e] {
            stream
                .word(0, 4, u64::from(opcode) << 16 | 0xff)
                .unwrap_or_else(|error| panic!("{opcode:#06x}: {error}"));
        }
        assert_eq!(stream.peer().checkpoint().unwrap(), before);
        assert_eq!(stream.state.controls, 6);
        assert_eq!(stream.state.payloads, 0);
        assert_eq!(stream.state.words, 6);
    }

    /// A synthesized packet with the observed framing: one reversed nine-bit row
    /// header then fifteen payload words per row, rows high to low, then an
    /// update terminator. Payload bits are row-derived so the raster is checked.
    #[test]
    fn a_complete_update_becomes_the_declared_raster() {
        let stream = PanelStream::shared(PERIOD, peer(), options()).unwrap();
        let port = PanelStream::port(&stream);
        stream.lock().unwrap().select(0, true).unwrap();
        let mut now = 0u64;
        for opcode in [0x6081u16, 0x0000, 0x6006, 0x0004] {
            control(&port, &mut now, opcode);
        }
        for row in (1u16..=320).rev() {
            let bits = header(row);
            payload(&stream, &port, &mut now, bits);
            for _ in 0..15 {
                payload(&stream, &port, &mut now, bits);
            }
        }
        control(&port, &mut now, 0x0007);
        // The declared terminator's payload word ends the update.
        assert!(
            port.lock()
                .unwrap()
                .request(Direction::Transmit, false)
                .is_some()
        );
        port.lock().unwrap().transmit(now, 4, 0x78d1_0000).unwrap();
        now += PERIOD * 16;
        assert!(stream.lock().unwrap().advance(now).unwrap());
        let stream = stream.lock().unwrap();
        assert_eq!(stream.peer().row_writes(), 320);
        assert_eq!(stream.peer().updates(), 1);
        assert_eq!(stream.peer().checkpoint().unwrap().blobs()[0].len(), 9600);
        let raster = stream.peer().raster();
        for row in 1u16..=320 {
            let bits = header(row);
            for column in 0..240usize {
                assert_eq!(
                    raster[usize::from(row - 1) * 240 + column],
                    if bits & (0x8000 >> (column % 16)) != 0 {
                        255
                    } else {
                        0
                    },
                    "row {row} column {column}"
                );
            }
        }
    }

    #[test]
    fn undeclared_opcodes_and_bad_widths_refuse_atomically() {
        let mut stream = PanelStream::new(PERIOD, peer(), options()).unwrap();
        stream.select(0, true).unwrap();
        let before = stream.checkpoint().unwrap();
        for (bytes, value) in [
            (4, 0x1234_8100u64),
            (8, 0x78c1_8100),
            (4, 0x1_0000_78c1_8100),
        ] {
            assert!(stream.word(0, bytes, value).is_err());
            assert_eq!(stream.checkpoint().unwrap(), before);
        }
        let mut part = PanelStream::new(PERIOD, peer(), options()).unwrap();
        assert!(part.receive(0, 4).is_err());
        assert_eq!(part.request(Direction::Receive, false), None);
    }

    #[test]
    fn selection_and_bit_periods_gate_payload_delivery() {
        let mut stream = PanelStream::new(PERIOD, peer(), options()).unwrap();
        assert_eq!(stream.request(Direction::Transmit, false), None);
        assert!(
            stream
                .word(0, 4, 0x78c1_0000 | u64::from(header(1)))
                .is_err()
        );
        stream.select(0, true).unwrap();
        assert_eq!(stream.request(Direction::Transmit, false), Some(0));
        stream
            .word(0, 4, 0x78c1_0000 | u64::from(header(1)))
            .unwrap();
        // A busy link refuses a second payload before its bit periods elapse.
        assert_eq!(stream.request(Direction::Transmit, false), None);
        assert_eq!(stream.next_deadline(), Some(PERIOD * 16));
        assert!(
            stream
                .word(0, 4, 0x78c1_0000 | u64::from(header(1)))
                .is_err()
        );
        assert!(!stream.advance(PERIOD * 16 - 1).unwrap());
        assert!(stream.advance(PERIOD * 16).unwrap());
        assert_eq!(stream.request(Direction::Transmit, false), Some(0));
    }

    #[test]
    fn checkpoint_resumes_a_pending_payload_exactly_once() {
        let mut stream = PanelStream::new(PERIOD, peer(), options()).unwrap();
        stream.select(0, true).unwrap();
        stream
            .word(0, 4, 0x78c1_0000 | u64::from(header(2)))
            .unwrap();
        stream.word(0, 4, 0x0004_0000).unwrap();
        let saved = stream.checkpoint().unwrap();
        let mut resumed = PanelStream::new(PERIOD, peer(), options()).unwrap();
        resumed.restore_checkpoint(&saved).unwrap();
        assert_eq!(resumed.next_deadline(), Some(PERIOD * 16));
        for stream in [&mut stream, &mut resumed] {
            assert!(stream.advance(PERIOD * 16).unwrap());
            assert!(!stream.advance(PERIOD * 16).unwrap());
        }
        assert_eq!(stream.checkpoint().unwrap(), resumed.checkpoint().unwrap());
        for different in [
            PanelStream::new(PERIOD + 1, peer(), options()).unwrap(),
            PanelStream::new(
                PERIOD,
                peer(),
                Options {
                    payload_opcodes: vec![0x78c1],
                    control_opcodes: vec![],
                },
            )
            .unwrap(),
        ] {
            let mut different = different;
            assert!(different.restore_checkpoint(&saved).is_err());
        }
    }

    #[test]
    fn declarations_must_be_bounded_and_disjoint() {
        assert!(PanelStream::new(PERIOD, peer(), options()).is_ok());
        let base = options();
        for broken in [
            Options {
                payload_opcodes: vec![],
                ..base.clone()
            },
            Options {
                control_opcodes: vec![0x78c1],
                ..base.clone()
            },
            Options {
                payload_opcodes: vec![0x78c1, 0x78c1],
                ..base.clone()
            },
            Options {
                payload_opcodes: (0..=MAX_OPCODES as u16).collect(),
                ..base.clone()
            },
        ] {
            assert!(PanelStream::new(PERIOD, peer(), broken).is_err());
        }
    }
}
