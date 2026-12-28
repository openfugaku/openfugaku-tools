//! The encode half of the movie codec: one picture in, one access unit out.

use super::*;
use fujimod_emulator_image_codecs::h264::{self, Codec as Encoder, Config};

pub(super) const ENCODE_MODE: u32 = 1;
const WIDTH: u64 = 0xe00;
const HEIGHT: u64 = 0xe04;
const FRAME_RATE: u64 = 0xe0c;
const IDR_INTERVAL: u64 = 0xe14;
const TARGET_RATE: u64 = 0xe20;
const PROFILE: u64 = 0xe30;
const LEVEL: u64 = 0xe34;
/// Mode words of the progressive packed input, as on the EXR II codec, and
/// the High profile the library asks for. Other values are not modeled.
const MODE: [(u64, u32); 9] = [
    (0xe18, 0),
    (0xe1c, 0),
    (PROFILE, 100),
    (0xe38, 0x8000),
    (0xe3c, 0),
    (0xe40, 0),
    (0xe44, 4),
    (0xe48, 0x400),
    (0xea0, 0x100),
];
/// Starting quantizer of the software rate control.
const START_QP: u8 = 30;
/// Ticks of a pause or a finish: the EXR II model's.
const NOTICE_TICKS: u64 = 2;

pub(super) const PICTURE_ENCODED: u32 = 1 << 12;
pub(super) const PAUSED: u32 = 1 << 14;
pub(super) const FINISHED: u32 = 1 << 15;

/// A coded picture waiting for its completion time.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Coded {
    pub deadline: u64,
    /// Address and length of each part, in stream order.
    pub writes: Vec<(u64, usize)>,
    window: usize,
    offset: u64,
    events: u32,
    bits: u32,
}
impl Coded {
    /// A split picture must fit in two distinct spans of address space.
    fn valid_writes(&self) -> bool {
        if !self.writes.iter().all(|&(address, n)| {
            n > 0 && n.is_multiple_of(4) && address.checked_add(n as u64).is_some()
        }) {
            return false;
        }
        match self.writes.as_slice() {
            [_] => true,
            &[(a, n), (b, m)] => a + n as u64 <= b || b + m as u64 <= a,
            _ => false,
        }
    }

    /// Reserve only fully consumed windows. A release while the picture
    /// is in flight applies to the next use. A halt cancels the reservation.
    fn reserve(&self, released: &mut [bool; 2], reserved: bool) {
        for (available, bit) in released.iter_mut().zip(WINDOW_USED) {
            if self.events & bit != 0 {
                *available = !reserved;
            }
        }
    }
}

/// The encode session's checkpointed state.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Session {
    pub config: Option<Config>,
    pub coded: Option<Coded>,
    /// Pictures coded since the last IDR.
    group: usize,
    /// A pause or finish to report, and when.
    pub notice: Option<(u64, u32)>,
    /// A finish that waits for the picture in flight.
    finish: bool,
}
impl Session {
    pub fn deadline(&self) -> Option<u64> {
        let coded = self.coded.as_ref().map(|coded| coded.deadline);
        coded.into_iter().chain(self.notice.map(|n| n.0)).min()
    }
    pub fn valid(&self, payload: usize, history: &[usize]) -> bool {
        self.config.map_or(
            self.group == 0 && self.coded.is_none() && self.notice.is_none(),
            |c| {
                c.validate().is_ok()
                    && (1..=c.gop).contains(&self.group)
                    && history.len() == self.group
                    && history.iter().all(|&len| len == c.frame_bytes())
            },
        ) && (!self.finish || self.coded.is_some())
            && self.coded.as_ref().is_none_or(|coded| {
                self.notice.is_none()
                    && coded.valid_writes()
                    && coded.window <= 1
                    && coded.offset.is_multiple_of(4)
                    && coded.offset < 1 << 28
                    && coded.bits != 0
                    && coded.bits.is_multiple_of(8)
                    && (coded.bits as usize / 8).next_multiple_of(4) == payload
                    && coded.events & PICTURE_ENCODED != 0
                    && coded.events & !(PICTURE_ENCODED | WINDOW_USED[0] | WINDOW_USED[1]) == 0
                    && coded
                        .writes
                        .iter()
                        .try_fold(0usize, |sum, w| sum.checked_add(w.1))
                        == Some(payload)
            })
            && self
                .notice
                .is_none_or(|(_, event)| matches!(event, PAUSED | FINISHED))
    }
}

impl Codec {
    /// An aborted picture may already be a reference inside the host
    /// encoder, but its bytes never reached the stream. Start afresh.
    pub(super) fn reset_encode(&mut self) {
        if let Some(coded) = &self.state.session.coded {
            coded.reserve(&mut self.state.released, false);
        }
        self.state.session = Session::default();
        self.history.clear();
        self.state.history_truncated = false;
        self.parameters = Arc::from([]);
        self.encoder = None;
    }

    fn encoder_config(&self) -> Result<Config, String> {
        if let Some((offset, _)) = MODE.iter().find(|(o, value)| self.word(*o) != *value) {
            return Err(format!(
                "movie encode mode +{offset:#x} = {:#x} is not modeled",
                self.word(*offset)
            ));
        }
        let config = Config {
            width: self.word(WIDTH) as usize,
            height: self.word(HEIGHT) as usize,
            frames_per_second: match self.word(FRAME_RATE) {
                23 => 24,
                29 => 30,
                59 => 60,
                rate => rate,
            },
            // Decimal kB/s gives 35.76 and 99.336 Mbit/s for the 4470
            // and 12417 written in the 36 and 100 Mbit/s modes.
            bitrate: self
                .word(TARGET_RATE)
                .checked_mul(8_000)
                .ok_or("movie encode rate overflow")?,
            max_qp: START_QP,
            gop: self.word(IDR_INTERVAL) as usize,
            level_idc: u8::try_from(self.word(LEVEL)).map_err(|_| "movie encode level range")?,
        };
        config.validate()?;
        Ok(config)
    }
    pub(super) fn start_encode(&mut self, cx: &mut Cx<'_>) -> Result<(), String> {
        if self.state.mode == DECODE_MODE {
            return Err("movie encode started in a decode session".into());
        }
        if self.state.session.deadline().is_some() {
            return Err("movie encode started while the codec is busy".into());
        }
        if self.word(HALT) & HALT_REQUEST != 0 {
            return Err("movie encode started while the codec is halted".into());
        }
        if self.word(STREAM_CONTROL) & STREAM_ENABLE == 0 {
            return Err("movie encode started without its stream".into());
        }
        let config = self.encoder_config()?;
        if self.state.session.config.is_some_and(|c| c != config) {
            return Err("movie encode setup changed within a session".into());
        }
        let source = u64::from(self.word(PICTURE));
        let packed = cx.ram_bytes(source, config.width * config.height * 2)?;
        let mut planar: Arc<[u8]> = h264::planar_420(config.width, config.height, &packed)?.into();
        // A still scene repeats its picture; keep one copy.
        if let Some(last) = self.history.last().filter(|last| ***last == *planar) {
            planar = last.clone();
        }
        // Every group starts a fresh encoder, so its pictures alone rebuild it.
        let new_group = self.state.session.group == config.gop;
        // Publish the new reference picture only once its entire payload
        // fits. On refusal the old history can still rebuild the encoder.
        let mut encoder = if new_group {
            Encoder::software_high(config, &[])?
        } else if let Some(encoder) = self.encoder.take() {
            encoder
        } else {
            if self.state.history_truncated {
                return Err("movie sequence is too long to rebuild its encoder".into());
            }
            Encoder::software_high(config, &self.history)?
        };
        let encoded = encoder.encode(config, &planar)?;
        let (mut payload, parameters) = h264::transport_frame(&encoded, &self.parameters)?;
        let bits = u32::try_from(payload.len() * 8).map_err(|_| "movie picture size overflow")?;
        payload.resize(payload.len().next_multiple_of(4), 0);
        let coded = self.placed(cx, payload.len(), config, bits)?;
        coded.reserve(&mut self.state.released, true);
        if new_group {
            self.history.clear();
            self.state.history_truncated = false;
            self.state.session.group = 0;
        }
        self.encoder = Some(encoder);
        self.parameters = parameters.into();
        self.remember(planar);
        self.picture = payload.into();
        self.state.mode = ENCODE_MODE;
        self.state.session.config = Some(config);
        self.state.session.group += 1;
        self.state.session.coded = Some(coded);
        Ok(())
    }
    /// Where the next `length` stream bytes go.
    fn placed(
        &self,
        cx: &Cx<'_>,
        length: usize,
        config: Config,
        bits: u32,
    ) -> Result<Coded, String> {
        let samples = (config.width * config.height) as u64;
        let mut coded = Coded {
            deadline: cx
                .now()
                .checked_add(samples.div_ceil(self.samples_per_tick))
                .ok_or("movie codec deadline overflow")?,
            writes: Vec::new(),
            window: self.state.window,
            offset: self.state.offset,
            events: PICTURE_ENCODED,
            bits,
        };
        let mut remaining = length as u64;
        while remaining > 0 {
            let window = coded.window;
            let (base, size) = STREAM[window];
            let size = u64::from(self.word(size)) & 0xfff_ffff;
            if !self.state.released[window] || coded.events & WINDOW_USED[window] != 0 {
                return Err("movie stream window has not been released".into());
            }
            if coded.offset >= size || !size.is_multiple_of(4) || coded.writes.len() == 2 {
                return Err("movie stream window is too small".into());
            }
            let part = remaining.min(size - coded.offset);
            let address = u64::from(self.word(base)) + coded.offset;
            // Refuse an unmapped destination before accepting the work.
            cx.ram_bytes(address, part as usize)?;
            coded.writes.push((address, part as usize));
            remaining -= part;
            coded.offset += part;
            if coded.offset == size {
                coded.events |= WINDOW_USED[window];
                coded.window ^= 1;
                coded.offset = 0;
            }
        }
        if !coded.valid_writes() {
            return Err("movie encode stream writes overlap".into());
        }
        Ok(coded)
    }
    fn notify(&mut self, now: u64, event: u32) -> Result<(), String> {
        let due = now
            .checked_add(NOTICE_TICKS)
            .ok_or("movie codec deadline overflow")?;
        self.state.session.notice = Some((due, event));
        Ok(())
    }
    pub(super) fn pause_encode(&mut self, cx: &mut Cx<'_>) -> Result<(), String> {
        if self.state.session.config.is_none() {
            cx.unsupported("pausing without an encode session is not modeled");
            return Ok(());
        }
        if self.state.session.deadline().is_some() {
            cx.unsupported("pausing a movie picture in flight is not modeled");
            return Ok(());
        }
        self.notify(cx.now(), PAUSED)
    }
    pub(super) fn finish_encode(&mut self, cx: &mut Cx<'_>) -> Result<(), String> {
        if self.state.session.config.is_none() {
            cx.unsupported("finishing without an encode session is not modeled");
            return Ok(());
        }
        if self.state.session.notice.is_some() {
            return Err("movie encode finished while the codec is busy".into());
        }
        if self.state.session.coded.is_some() {
            self.state.session.finish = true;
            return Ok(());
        }
        self.notify(cx.now(), FINISHED)
    }
    pub(super) fn advance_encode(&mut self, cx: &mut Cx<'_>) {
        let now = cx.now();
        if let Some(coded) = self
            .state
            .session
            .coded
            .take_if(|coded| now >= coded.deadline)
        {
            let payload = std::mem::replace(&mut self.picture, Arc::from([]));
            let mut at = 0;
            for &(address, length) in &coded.writes {
                if let Err(error) = cx.ram_write(address, &payload[at..at + length]) {
                    return cx.fail(format!("movie stream write failed: {error}"));
                }
                at += length;
            }
            self.state.window = coded.window;
            self.state.offset = coded.offset;
            self.set(CODED_BITS[0], coded.bits & 0xffff);
            self.set(CODED_BITS[1], coded.bits >> 16);
            self.state.pictures += 1;
            self.state.stream_bytes += u64::from(coded.bits / 8);
            self.raise(cx, coded.events);
            if std::mem::take(&mut self.state.session.finish)
                && let Err(error) = self.notify(now, FINISHED)
            {
                cx.fail(error);
            }
        }
        if let Some((_, event)) = self.state.session.notice.take_if(|n| now >= n.0) {
            if event == FINISHED {
                self.reset_encode();
            }
            self.raise(cx, event);
        }
    }
}
