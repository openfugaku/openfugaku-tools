//! One-word, timed transmit link to a memory LCD peer.
//!
//! A controller supplies selection and a complete 16-bit payload. The link
//! delivers it after sixteen declared bit periods, with no queue or inferred
//! clock. Controllers must advance due work before changing selection or
//! sending another word. Capture instructions and interrupt routing are not
//! interpreted here.

use crate::memory_lcd::{MemoryLcd, Options as PeerOptions};
use fujimod_emulator_devices::checkpoint::Checkpoint;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    word: u16,
    due: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    selected: bool,
    last_tick: u64,
    pending: Option<Pending>,
}

pub struct Link {
    bit_period_ns: u64,
    state: State,
    peer: MemoryLcd,
}

impl Link {
    pub fn new(bit_period_ns: u64, peer: PeerOptions) -> Result<Self, String> {
        if bit_period_ns == 0 || bit_period_ns.checked_mul(16).is_none() {
            return Err("memory LCD link requires a bounded nonzero bit period".into());
        }
        Ok(Self {
            bit_period_ns,
            state: State::default(),
            peer: MemoryLcd::new(peer)?,
        })
    }

    fn validate_tick(&self, now: u64) -> Result<(), String> {
        if now < self.state.last_tick {
            return Err("memory LCD link virtual time moved backwards".into());
        }
        Ok(())
    }

    /// Selection is a declared hardware input, not a guessed GPIO or mux.
    pub fn select(&mut self, now: u64, selected: bool) -> Result<(), String> {
        self.validate_tick(now)?;
        if self.state.pending.is_some() {
            return Err("memory LCD link cannot change selection during a word".into());
        }
        self.state.selected = selected;
        self.state.last_tick = now;
        Ok(())
    }

    /// Observational readiness. Due work still needs an explicit advance.
    pub fn ready(&self) -> bool {
        self.state.selected && self.state.pending.is_none()
    }

    pub fn next_deadline(&self) -> Option<u64> {
        self.state.pending.as_ref().map(|pending| pending.due)
    }

    /// Preflight and hold one payload; no peer state changes before its deadline.
    pub fn transmit(&mut self, now: u64, word: u16) -> Result<(), String> {
        self.validate_tick(now)?;
        if !self.ready() {
            return Err("memory LCD link is unselected or busy".into());
        }
        self.peer.validate_word(word)?;
        let due = now
            .checked_add(self.bit_period_ns * 16)
            .ok_or("memory LCD link deadline overflow")?;
        self.state.pending = Some(Pending { word, due });
        self.state.last_tick = now;
        Ok(())
    }

    /// Return true only when a held word actually reaches the peer.
    pub fn advance(&mut self, now: u64) -> Result<bool, String> {
        self.validate_tick(now)?;
        let delivered = self
            .state
            .pending
            .as_ref()
            .is_some_and(|pending| pending.due <= now);
        if delivered {
            self.peer
                .write_word(self.state.pending.as_ref().unwrap().word)?;
            self.state.pending = None;
        }
        self.state.last_tick = now;
        Ok(delivered)
    }

    /// Peer inspection does not deliver pending words.
    pub fn peer(&self) -> &MemoryLcd {
        &self.peer
    }

    pub fn checkpoint(&self) -> Result<Checkpoint, String> {
        Ok(
            Checkpoint::encode("memory-lcd-link", &(self.bit_period_ns, &self.state))?
                .with_children(vec![self.peer.checkpoint()?]),
        )
    }

    pub fn validate_checkpoint(&self, saved: &Checkpoint) -> Result<(), String> {
        let [peer] = saved.children() else {
            return Err("memory LCD link checkpoint requires one peer".into());
        };
        if !saved.blobs().is_empty() {
            return Err("memory LCD link checkpoint has unexpected blobs".into());
        }
        let (period, state): (u64, State) = saved.decode("memory-lcd-link")?;
        if period != self.bit_period_ns
            || state.pending.as_ref().is_some_and(|pending| {
                !state.selected
                    || pending.due <= state.last_tick
                    || pending.due - state.last_tick > period * 16
            })
        {
            return Err("memory LCD link checkpoint state or clock differs".into());
        }
        self.peer.validate_checkpoint(peer)?;
        if let Some(pending) = &state.pending {
            // A held word is valid in the context of the peer state it will be
            // written into, so probe that restored state, not this link's peer.
            let mut probe = MemoryLcd::new(self.peer.options().clone())?;
            probe.restore_checkpoint(peer)?;
            probe.validate_word(pending.word)?;
        }
        Ok(())
    }

    pub fn restore_checkpoint(&mut self, saved: &Checkpoint) -> Result<(), String> {
        self.validate_checkpoint(saved)?;
        let (_, state): (u64, State) = saved.decode("memory-lcd-link")?;
        self.peer.restore_checkpoint(&saved.children()[0])?;
        self.state = state;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link() -> Link {
        Link::new(
            10,
            PeerOptions {
                columns: 16,
                rows: 1,
                address_bits: 9,
                one_is_white: true,
                initial_high: false,
            },
        )
        .unwrap()
    }

    #[test]
    fn delivery_requires_selection_and_sixteen_bit_periods() {
        let mut link = link();
        assert!(!link.ready());
        assert!(link.transmit(0, 0x8100).is_err());
        link.select(0, true).unwrap();
        link.transmit(20, 0x8100).unwrap();
        assert_eq!(link.next_deadline(), Some(180));
        let held = link.checkpoint().unwrap();
        assert!(!link.ready());
        assert_eq!(link.peer().raster(), vec![0; 16]);
        assert_eq!(link.checkpoint().unwrap(), held);
        assert!(link.transmit(20, 0xffff).is_err());
        assert!(link.select(20, false).is_err());
        assert!(!link.advance(179).unwrap());
        assert!(link.advance(180).unwrap());
        assert!(link.ready());
        link.transmit(180, 0xffff).unwrap();
        assert_eq!(link.peer().raster(), vec![0; 16]);
        assert!(link.advance(340).unwrap());
        assert_eq!(link.peer().raster(), vec![255; 16]);
        assert_eq!(link.next_deadline(), None);
        assert!(!link.advance(500).unwrap());
    }

    #[test]
    fn scheduler_frequency_does_not_change_delivery() {
        let mut frequent = link();
        let mut sparse = link();
        for link in [&mut frequent, &mut sparse] {
            link.select(0, true).unwrap();
            link.transmit(0, 0x8100).unwrap();
        }
        for now in 0..160 {
            assert!(!frequent.advance(now).unwrap());
        }
        frequent.advance(160).unwrap();
        sparse.advance(160).unwrap();
        assert_eq!(frequent.checkpoint().unwrap(), sparse.checkpoint().unwrap());
    }

    #[test]
    fn pending_and_partial_row_checkpoints_resume_exactly_once() {
        let mut original = link();
        original.select(0, true).unwrap();
        original.transmit(0, 0x8100).unwrap();
        original.advance(160).unwrap();
        original.transmit(160, 0x8001).unwrap();
        original.advance(200).unwrap();
        let saved = original.checkpoint().unwrap();
        let mut resumed = link();
        resumed.restore_checkpoint(&saved).unwrap();
        assert_eq!(resumed.next_deadline(), Some(320));
        for link in [&mut original, &mut resumed] {
            assert!(link.advance(320).unwrap());
            assert!(!link.advance(320).unwrap());
            link.transmit(320, 0).unwrap();
            link.advance(480).unwrap();
        }
        assert_eq!(
            original.checkpoint().unwrap(),
            resumed.checkpoint().unwrap()
        );
        assert_eq!(resumed.peer().raster()[0], 255);
        assert_eq!(resumed.peer().raster()[15], 255);
    }

    #[test]
    fn bad_payload_time_and_overflow_refuse_atomically() {
        let mut link = link();
        link.select(10, true).unwrap();
        let before = link.checkpoint().unwrap();
        for (now, word) in [(9, 0x8100), (10, 0x8000), (u64::MAX, 0x8100)] {
            assert!(link.transmit(now, word).is_err());
            assert_eq!(link.checkpoint().unwrap(), before);
        }
        assert!(link.advance(9).is_err());
        assert_eq!(link.checkpoint().unwrap(), before);
        for period in [0, u64::MAX] {
            assert!(Link::new(period, link.peer().options().clone()).is_err());
        }
    }

    #[test]
    fn malformed_restore_does_not_change_live_peer_or_link() {
        let mut link = link();
        link.select(10, true).unwrap();
        let before = link.checkpoint().unwrap();
        for state in [
            State {
                selected: false,
                last_tick: 10,
                pending: Some(Pending {
                    word: 0x8100,
                    due: 170,
                }),
            },
            State {
                selected: true,
                last_tick: 10,
                pending: Some(Pending {
                    word: 0x8100,
                    due: 10,
                }),
            },
            State {
                selected: true,
                last_tick: 10,
                pending: Some(Pending {
                    word: 0x8100,
                    due: 171,
                }),
            },
            State {
                selected: true,
                last_tick: 10,
                pending: Some(Pending {
                    word: 0x8000,
                    due: 170,
                }),
            },
        ] {
            let invalid = Checkpoint::encode("memory-lcd-link", &(10u64, state))
                .unwrap()
                .with_children(vec![link.peer().checkpoint().unwrap()]);
            assert!(link.restore_checkpoint(&invalid).is_err());
            assert_eq!(link.checkpoint().unwrap(), before);
        }
        let wrong_clock = Checkpoint::encode("memory-lcd-link", &(11u64, State::default()))
            .unwrap()
            .with_children(vec![link.peer().checkpoint().unwrap()]);
        assert!(link.restore_checkpoint(&wrong_clock).is_err());
        assert_eq!(link.checkpoint().unwrap(), before);
        let missing_peer =
            Checkpoint::encode("memory-lcd-link", &(10u64, State::default())).unwrap();
        assert!(link.restore_checkpoint(&missing_peer).is_err());
        assert_eq!(link.checkpoint().unwrap(), before);
        let invalid_peer = link
            .peer()
            .checkpoint()
            .unwrap()
            .with_blobs(vec![vec![0u8].into()]);
        let invalid_child = Checkpoint::encode("memory-lcd-link", &(10u64, State::default()))
            .unwrap()
            .with_children(vec![invalid_peer]);
        assert!(link.restore_checkpoint(&invalid_child).is_err());
        assert_eq!(link.checkpoint().unwrap(), before);
    }

    #[test]
    fn full_raster_is_delivered_through_individual_word_deadlines() {
        let mut link = Link::new(
            25,
            PeerOptions {
                columns: 240,
                rows: 320,
                address_bits: 9,
                one_is_white: true,
                initial_high: false,
            },
        )
        .unwrap();
        link.select(0, true).unwrap();
        let mut now = 0;
        for row in (1u16..=320).rev() {
            let words = std::iter::once(0x8000 | (row.reverse_bits() >> 7))
                .chain(std::iter::repeat_n(row, 15));
            for word in words {
                link.transmit(now, word).unwrap();
                now += 400;
                assert_eq!(link.next_deadline(), Some(now));
                assert!(!link.advance(now - 1).unwrap());
                assert!(link.advance(now).unwrap());
            }
        }
        link.transmit(now, 0).unwrap();
        link.advance(now + 400).unwrap();
        link.select(now + 400, false).unwrap();
        assert!(!link.ready());
        assert_eq!(link.next_deadline(), None);
        let raster = link.peer().raster();
        for row in 1u16..=320 {
            for column in 0..240 {
                assert_eq!(
                    raster[usize::from(row - 1) * 240 + column],
                    if row & (0x8000 >> (column % 16)) != 0 {
                        255
                    } else {
                        0
                    }
                );
            }
        }
        assert_eq!(link.peer().checkpoint().unwrap().blobs()[0].len(), 9600);
    }
}
