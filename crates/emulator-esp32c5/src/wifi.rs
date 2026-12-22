//! The Wi-Fi MAC: transmit queues, receive descriptor ring, address filters,
//! acknowledgments, the TSF counters and the air between stations. Espressif
//! publishes no register description; offsets carry the names of the driver
//! routines that use them. The receive header is esp_wifi_he_types.h
//! `esp_wifi_rxctrl_t` for MAC version 3.
use crate::{dma::Space, registers::Registers};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const MAC: u32 = 0x600a_4000;
/// hal_mac_set_bssid, hal_mac_set_addr: four interfaces, eight bytes each.
const BSSID: u32 = MAC;
const ADDRESS: u32 = MAC + 0x5c;
/// hal_mac_rx_enable bit 31, hal_mac_rx_set_dscr_reload bit 0.
const RX_CONTROL: u32 = MAC + 0x80;
const RX_BASE: u32 = MAC + 0x84;
const RX_NEXT: u32 = MAC + 0x88;
/// hal_mac_rx_get_last_dscr: low 20 bits here, the rest in RX_LAST_HIGH.
const RX_LAST: u32 = MAC + 0x8c;
const RX_LAST_HIGH: u32 = MAC + 0xc70;
/// hal_mac_rx_set_policy: one word per interface; hal_sniffer_enable drops
/// the address filters (bits 7 and 9) of the last and sets bit 17.
const RX_POLICY: u32 = MAC + 0xd8;
const INTERRUPT_ENABLE: u32 = MAC + 0xc40;
const INTERRUPT_RAW: u32 = MAC + 0xc44;
const INTERRUPT_STATUS: u32 = MAC + 0xc48;
const INTERRUPT_CLEAR: u32 = MAC + 0xc4c;
/// wDev_ProcessFiq.
const TX_COMPLETE: u32 = 1 << 7;
const RX_SUCCESS: u32 = 1 << 14;
/// hal_mac_get_txq_state, hal_mac_clr_txq_state for completed queues.
const TX_STATE_CLEAR: u32 = MAC + 0xcb4;
const TX_STATE: u32 = MAC + 0xcb8;
/// Queue registers: control words step down 16 bytes, blocks 120 bytes.
const QUEUES: u32 = 8;
const TX_CONTENTION: u32 = MAC + 0xd68;
const TX_START: u32 = MAC + 0xd6c;
const TX_PLCP1: u32 = MAC + 0x14b0;
const TX_RESULT: u32 = MAC + 0x1518;
/// hal_mac_get_txq_complete status codes.
const ACKNOWLEDGED: u32 = 0;
const ACK_TIMEOUT: u32 = 5;

/// hal_now and hal_get_tsf_time.
const NOW: u32 = 0x600a_d800;
const TSF_CONTROL: u32 = 0x600a_d814;
const TSF_LOAD: u32 = 0x600a_d818;
const TSF_VALUE: u32 = 0x600a_d820;

/// The receive control header ahead of every frame.
const HEADER: usize = 64;
const FCS: usize = 4;
/// Ahead of a frame to transmit.
const TX_HEADER: usize = 8;
const OWNER: u32 = 1 << 31;
const EOF: u32 = 1 << 30;
/// 802.11 timing in the 5 GHz band.
const SIFS_NS: u64 = 16_000;
const SLOT_NS: u64 = 9_000;
/// From the end of a frame to the end of its acknowledgment at 6 Mbit/s.
pub const ACK_NS: u64 = SIFS_NS + 44_000;

/// Legacy OFDM rates in Mbit/s by L-SIG code minus 8.
const OFDM: [u32; 8] = [48, 24, 12, 6, 54, 36, 18, 9];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rate {
    /// DSSS or CCK, in units of 100 kbit/s.
    Dsss(u32),
    /// Legacy OFDM Mbit/s.
    Ofdm(u32),
    /// 20 MHz HT with a long guard interval, by MCS.
    Ht(u32),
}

impl Rate {
    fn code(self) -> u8 {
        match self {
            Self::Dsss(rate) => match rate {
                10 => 0,
                20 => 1,
                55 => 2,
                _ => 3,
            },
            Self::Ofdm(rate) => 8 + OFDM.iter().position(|&known| known == rate).unwrap_or(3) as u8,
            Self::Ht(mcs) => mcs as u8,
        }
    }

    /// Time on air of a frame of `bytes` with its FCS.
    pub fn airtime_ns(self, bytes: usize) -> u64 {
        let bits = bytes as u64 * 8;
        let symbols = |preamble: u64, per_symbol: u64| {
            preamble + 4_000 * (16 + bits + 6).div_ceil(per_symbol)
        };
        match self {
            Self::Dsss(rate) => 192_000 + bits * 10_000 / u64::from(rate),
            Self::Ofdm(rate) => symbols(20_000, 4 * u64::from(rate)),
            Self::Ht(mcs) => symbols(
                36_000,
                [26, 52, 78, 104, 156, 208, 234, 260][mcs as usize & 7],
            ),
        }
    }
}

/// A frame on the air, without its FCS.
#[derive(Clone, Debug)]
pub struct Frame {
    /// When its last bit is on the air, in virtual nanoseconds.
    pub end: u64,
    pub mhz: u32,
    pub rate: Rate,
    pub rssi: i8,
    pub bytes: Vec<u8>,
}

struct Pending {
    queue: u32,
    frame: Frame,
    /// When the outcome is known to the transmitter.
    done: u64,
}

#[derive(Default)]
pub struct Wifi {
    /// Stations in range that acknowledge frames sent to them.
    pub stations: BTreeSet<[u8; 6]>,
    /// Everything transmitted, in order.
    pub sent: VecDeque<Frame>,
    /// Senders whose frames this chip acknowledged, with the time.
    pub acknowledged: VecDeque<(u64, [u8; 6])>,
    /// Frames lost because no receive descriptor was free.
    pub overruns: u64,
    incoming: VecDeque<Frame>,
    pending: BTreeMap<u32, Pending>,
    busy_until: u64,
    /// Next receive descriptor, and the last one filled.
    next: u32,
    last: u32,
    tsf_offset: [u64; 2],
}

impl Wifi {
    /// Put a frame from another station on the air.
    pub fn receive(&mut self, frame: Frame) {
        let group = frame.bytes.get(4).is_none_or(|byte| byte & 1 != 0);
        let done = frame.end + if group { 0 } else { ACK_NS };
        self.busy_until = self.busy_until.max(done);
        let at = self
            .incoming
            .partition_point(|queued| queued.end <= frame.end);
        self.incoming.insert(at, frame);
    }

    /// When the air is next idle, for a station that listens before it talks.
    pub fn busy_until(&self) -> u64 {
        self.busy_until
    }

    pub fn read(&self, address: u32, now: u64, regs: &Registers) -> Option<u32> {
        match address {
            INTERRUPT_STATUS => Some(regs.get(INTERRUPT_RAW) & regs.get(INTERRUPT_ENABLE)),
            NOW => Some((now / 1000) as u32),
            _ => None,
        }
    }

    pub fn write(
        &mut self,
        address: u32,
        value: u32,
        now: u64,
        mhz: u32,
        regs: &mut Registers,
        space: &Space<'_>,
    ) -> Result<(), String> {
        match address {
            INTERRUPT_CLEAR => regs.bits(INTERRUPT_RAW, value, false),
            TX_STATE_CLEAR => {
                regs.bits(TX_STATE, value, false);
                regs.set(TX_STATE_CLEAR, 0);
            }
            RX_BASE => {
                self.next = value;
                regs.set(RX_NEXT, value);
            }
            RX_CONTROL if value & 1 != 0 => {
                // Software linked descriptors after the one last filled.
                if self.next == 0 && self.last != 0 {
                    self.next = space.word(self.last + 8)?;
                    regs.set(RX_NEXT, self.next);
                }
                regs.bits(RX_CONTROL, 1, false);
            }
            TSF_CONTROL => {
                let micros = now / 1000;
                for (interface, offset) in self.tsf_offset.iter_mut().enumerate() {
                    if value & 1 << interface != 0 {
                        let tsf = micros.wrapping_add(*offset);
                        regs.set(TSF_VALUE, tsf as u32);
                        regs.set(TSF_VALUE + 4, (tsf >> 32) as u32);
                    }
                    if value & 0x20 << interface != 0 {
                        let load =
                            u64::from(regs.get(TSF_LOAD)) | u64::from(regs.get(TSF_LOAD + 4)) << 32;
                        *offset = load.wrapping_sub(micros);
                    }
                }
                regs.bits(TSF_CONTROL, 0xe0, false);
            }
            _ => {
                let below = TX_START.wrapping_sub(address);
                if below < 16 * QUEUES && below.is_multiple_of(16) && value >> 30 == 3 {
                    self.transmit(below / 16, now, mhz, regs, space)?;
                }
            }
        }
        Ok(())
    }

    fn transmit(
        &mut self,
        queue: u32,
        now: u64,
        mhz: u32,
        regs: &Registers,
        space: &Space<'_>,
    ) -> Result<(), String> {
        if self.pending.contains_key(&queue) {
            return Ok(());
        }
        // mac_tx_set_plcp0: the first descriptor, as an offset into HP SRAM.
        let mut descriptor = crate::machine::SRAM | regs.get(TX_START - 16 * queue) & 0xf_ffff;
        let mut bytes = Vec::new();
        while descriptor != 0 {
            let word = space.word(descriptor)?;
            let from = bytes.len();
            bytes.resize(from + (word >> 14 & 0x3fff) as usize, 0);
            space.read(space.word(descriptor + 4)?, &mut bytes[from..])?;
            if word & EOF != 0 {
                break;
            }
            descriptor = space.word(descriptor + 8)?;
        }
        // mac_tx_set_plcp1: rate [16:12], MPDU length with FCS [11:0].
        let plcp = regs.get(TX_PLCP1 - 120 * queue);
        let code = plcp >> 12 & 0x1f;
        let rate = match plcp >> 25 & 3 {
            0 if code >= 8 => Rate::Ofdm(OFDM[(code as usize - 8) & 7]),
            0 => Rate::Dsss([10, 20, 55, 110][code as usize & 3]),
            1 => Rate::Ht(code & 7),
            _ => {
                return Err(format!(
                    "Wi-Fi transmit format in PLCP1 {plcp:#x} is not modeled"
                ));
            }
        };
        if plcp >> 25 & 3 == 0 {
            let length = (plcp & 0xfff) as usize;
            // The buffer opens with eight bytes for the MAC: the same length first.
            let stated = bytes
                .get(..2)
                .map(|half| usize::from(half[0]) | usize::from(half[1]) << 8);
            if stated != Some(length) || length < FCS || TX_HEADER + length - FCS > bytes.len() {
                return Err(format!(
                    "Wi-Fi frame of {length} bytes, {stated:?} in its header, {} in memory",
                    bytes.len()
                ));
            }
            bytes.truncate(TX_HEADER + length - FCS);
            bytes.drain(..TX_HEADER);
        }
        if bytes.len() < 10 {
            return Err(format!("Wi-Fi transmit of a {} byte frame", bytes.len()));
        }
        // hal_mac_tx_config_edca: AIFSN [27:24], backoff slots [21:12].
        let contention = regs.get(TX_CONTENTION - 16 * queue);
        let slots = u64::from(contention >> 24 & 0xf) + u64::from(contention >> 12 & 0x3ff);
        let start = now.max(self.busy_until) + SIFS_NS + SLOT_NS * slots;
        let end = start + rate.airtime_ns(bytes.len() + FCS);
        let group = bytes[4] & 1 != 0;
        let done = if group { end } else { end + ACK_NS };
        self.busy_until = done;
        let frame = Frame {
            end,
            mhz,
            rate,
            rssi: 0,
            bytes,
        };
        self.pending.insert(queue, Pending { queue, frame, done });
        Ok(())
    }

    pub fn deadline(&self) -> Option<u64> {
        let sent = self.pending.values().map(|pending| pending.done).min();
        let received = self.incoming.front().map(|frame| frame.end);
        sent.into_iter().chain(received).min()
    }

    pub fn advance(
        &mut self,
        now: u64,
        mhz: u32,
        regs: &mut Registers,
        space: &Space<'_>,
    ) -> Result<(), String> {
        let done: Vec<u32> = self
            .pending
            .values()
            .filter(|p| p.done <= now)
            .map(|p| p.queue)
            .collect();
        for queue in done {
            let Some(Pending { frame, .. }) = self.pending.remove(&queue) else {
                continue;
            };
            let mut to = [0; 6];
            to.copy_from_slice(&frame.bytes[4..10]);
            let answered = to[0] & 1 != 0 || self.stations.contains(&to);
            let status = if answered { ACKNOWLEDGED } else { ACK_TIMEOUT };
            regs.set(TX_RESULT - 120 * queue, status << 12);
            regs.bits(TX_START - 16 * queue, 1 << 31, false);
            regs.bits(TX_STATE, 1 << queue, true);
            regs.bits(INTERRUPT_RAW, TX_COMPLETE, true);
            self.sent.push_back(frame);
        }
        while self.incoming.front().is_some_and(|frame| frame.end <= now) {
            let Some(frame) = self.incoming.pop_front() else {
                break;
            };
            if frame.mhz == mhz && regs.get(RX_CONTROL) >> 31 != 0 {
                self.deliver(&frame, regs, space)?;
            }
        }
        Ok(())
    }

    /// Interfaces whose filters pass this frame; bit 3 is the sniffer.
    fn matches(frame: &[u8], regs: &Registers) -> u8 {
        let address = |base: u32, interface: u32, valid: u32| {
            let low = regs.get(base + 8 * interface).to_le_bytes();
            let high = regs.get(base + 8 * interface + 4);
            let rest = high.to_le_bytes();
            (high & valid != 0).then_some([low[0], low[1], low[2], low[3], rest[0], rest[1]])
        };
        // The BSSID field depends on the To DS and From DS bits.
        let bssid = match frame[1] & 3 {
            0 => frame.get(16..22),
            1 => frame.get(4..10),
            2 => frame.get(10..16),
            _ => None,
        };
        let to = &frame[4..10];
        let mut matched = 0;
        for interface in 0..3 {
            let filtered = regs.get(RX_POLICY + 4 * interface) & 0x280 != 0;
            let ours = address(ADDRESS, interface, 1 << 16).is_some_and(|own| own == to);
            let known = address(BSSID, interface, 1 << 31)
                .is_some_and(|own| bssid.is_none_or(|bssid| own == bssid));
            if (ours || to[0] & 1 != 0) && (known || !filtered) {
                matched |= 1 << interface;
            }
        }
        if regs.get(RX_POLICY + 12) & 1 << 17 != 0 {
            matched |= 1 << 3;
        }
        matched
    }

    fn deliver(
        &mut self,
        frame: &Frame,
        regs: &mut Registers,
        space: &Space<'_>,
    ) -> Result<(), String> {
        if frame.bytes.len() < 10 {
            return Err(format!("received a {} byte Wi-Fi frame", frame.bytes.len()));
        }
        let matched = Self::matches(&frame.bytes, regs);
        let group = frame.bytes[4] & 1 != 0;
        // Control frames other than block acknowledgments solicit no ACK.
        if matched & 7 != 0 && !group && frame.bytes[0] & 0x0c != 0x04 && frame.bytes.len() >= 16 {
            let mut from = [0; 6];
            from.copy_from_slice(&frame.bytes[10..16]);
            self.acknowledged.push_back((frame.end, from));
        }
        if matched == 0 {
            return Ok(());
        }
        let mpdu = frame.bytes.len() + FCS;
        let mut data = vec![0; HEADER];
        data[0] = frame.rssi as u8;
        data[1] = frame.rate.code() & 0x1f;
        data[3] = matched << 4;
        if let Rate::Ht(mcs) = frame.rate {
            // HT-SIG: MCS and length; the L-SIG rate stays 6 Mbit/s.
            data[1] = 0xb;
            data[4..8].copy_from_slice(&(mcs | (mpdu as u32) << 8).to_le_bytes());
        }
        data[11] = u8::from(group) << 7;
        data[12..16].copy_from_slice(&((frame.end / 1000) as u32).to_le_bytes());
        data[20] = -96i8 as u8;
        data[28] = channel(frame.mhz);
        // wifi_types: 0 DSSS, 1 legacy OFDM, 2 HT.
        data[37] = match frame.rate {
            Rate::Dsss(_) => 0,
            Rate::Ofdm(_) => 1,
            Rate::Ht(_) => 2,
        } << 4;
        data[56..58].copy_from_slice(&(mpdu as u16).to_le_bytes());
        data[58..60].copy_from_slice(&(frame.bytes.len() as u16).to_le_bytes());
        data.extend_from_slice(&frame.bytes);
        data.extend_from_slice(&fcs(&frame.bytes).to_le_bytes());

        let mut rest = &data[..];
        let mut descriptor = self.next;
        while !rest.is_empty() {
            let word = if descriptor == 0 {
                0
            } else {
                space.word(descriptor)?
            };
            if word & OWNER == 0 {
                self.overruns += 1;
                return Ok(());
            }
            let count = ((word & 0x3fff) as usize).min(rest.len());
            space.write(space.word(descriptor + 4)?, &rest[..count])?;
            rest = &rest[count..];
            let eof = if rest.is_empty() { EOF } else { 0 };
            let done = word & !(OWNER | EOF | 0x3fff << 14) | (count as u32) << 14 | eof;
            space.set_word(descriptor, done)?;
            self.last = descriptor;
            descriptor = space.word(descriptor + 8)?;
        }
        self.next = descriptor;
        regs.set(RX_NEXT, self.next);
        regs.set(RX_LAST, self.last & 0xf_ffff);
        regs.set(RX_LAST_HIGH, self.last & 0xfff0_0000);
        regs.bits(INTERRUPT_RAW, RX_SUCCESS, true);
        Ok(())
    }

    pub fn interrupt(regs: &Registers) -> bool {
        regs.get(INTERRUPT_RAW) & regs.get(INTERRUPT_ENABLE) != 0
    }
}

/// Channel number of a 20 MHz center frequency.
pub fn channel(mhz: u32) -> u8 {
    match mhz {
        2484 => 14,
        ..=2483 => (mhz.saturating_sub(2407) / 5) as u8,
        _ => (mhz.saturating_sub(5000) / 5) as u8,
    }
}

/// The IEEE 802 CRC-32 that ends every frame.
fn fcs(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |crc, _| {
            crc >> 1 ^ if crc & 1 != 0 { 0xedb8_8320 } else { 0 }
        })
    })
}
