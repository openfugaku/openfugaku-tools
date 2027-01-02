//! The in-body stabilizer on its serial port and ready line, as X-H1 2.15
//! talks to it.
//!
//! The ready line: the IS controller (0xccb1e4) turns the stabilizer on by
//! driving GPIO bank 15 bits 0 and 1 high (resources 0xf0000, 0xf0001) and
//! posts BIS on to biscom. Then it arms external interrupt source 0x55
//! (table 0xfb1c20: line 9) and waits up to 550 timer ticks for the
//! stabilizer to pull its ready pin, bank 0 bit 9, low; the handler 0xcc4d54
//! accepts after ten low reads. On timeout it turns the stabilizer off again
//! and reports the BIS communication error. Only after the ready line falls
//! does the controller queue commands on the serial link.
//!
//! The link: biscom's link layer (0xcc92d8, table 0x101318c) moves one
//! 4-byte frame per exchange through the PL330, storing into +0x60 and
//! loading from +0x64 of serial port 4, like the lens link
//! ([`crate::lens`]). Frames are those of [`crate::xlink`]. Each command is
//! a message frame, a timer wait, an acknowledge frame and a timer wait. The
//! body checks the stabilizer's word in the message frame (0xcc8958): a
//! message whose command is the body's previous command, or 0 before the
//! first reply. It checks the word in the acknowledge frame (0xcc8ddc): an
//! acknowledge of the body's current command with bits 16-19 clear. The
//! data of each command's reply is declared; commands the declaration does
//! not answer are answered with 0 and counted.
//!
//! The reply to command 0xc0 starts a read session, as on the lens link
//! (X-T2 4.41's data session): one transaction later, after the
//! acknowledge frame, the body sends a request frame (0xcc46e8: page number
//! 1, 0x800 zero bytes and 0x5a) and reads 0x803 bytes back: a 2-byte
//! header, the page and the 8-bit sum of header and page (0xcc4768 checks
//! it). What the pages hold is not known; this stabilizer has none and
//! answers the first request with the end header 0xffff, which ends the
//! session (0xcc98bc(1)). The link then carries word frames again.
//!
//! Command 0xc0 also starts the stabilizer: the IS controller sends it with
//! data 4 (0xccb148, biscom message 0x18fa) and then waits up to 5000 timer
//! ticks for the ready pin to read high (source 0x55 armed for the other
//! level, handler 0xcc4d24, ten high reads, then 0xccd278 posts 0x18a7). A
//! timeout there is the BIS communication error too.
//!
//! From the second start on, the body then hands data back (X-H1 0xccb2fc,
//! once its flag 0x121ad46 is set): commands 0x18 (block count, block size
//! and sum flag) and 0xb0 open a write session of the packets described for
//! the loader below, without the ready edges. The body takes the ready edge
//! that ends the start only after the last packet: an earlier one leaves its
//! controller running with the session open, and no later command goes out.
//! So the declared release delay has to cover both sessions, about 40 ms.
//! What the blocks hold is not known and nothing is kept.
//!
//! A declared loader adds the flash programming a firmware update uses
//! (X-H1 2.15's updater, static analysis, not measured). Power applied while
//! the declared boot-select output is high starts the loader instead of the
//! application. When the output falls the application starts, as from power
//! on: a normal start drops it two ticks after power. The body
//! wants one rising ready edge after each step: the first complete frame,
//! the frame that opens a write session, and each write packet whose reply
//! is not the end header 0xff00. The loader holds the line low for the
//! declared busy ticks and then raises it. Packets are 2 bytes of block
//! number, 0x800 bytes and one byte, both ways:
//!
//! - Command 0xc0 opens a read session on the region its data selects. The
//!   stabilizer sends blocks 0..n-1, then 0xffff, which ends the session.
//! - Commands 0x18 (block count, block size and sum flag), 0xc8 and 0xc9
//!   (address, high and low half) open a write session. The body sends
//!   block k, the stabilizer answers with the block it wants next: k+1,
//!   after the last block 0xffff (block 0 again, written last), then 0xff00,
//!   which ends the session. Its last byte is 0x5a. A block out of order,
//!   with a wrong sum or for an undeclared region is refused.
//!
//! Regions a selector reads keep what was written to them; they start as
//! zeros, a declared content.
//!
//! This model follows the declared power output. A declared number of ticks
//! after the output goes high, it pulls the ready pin low. A declared number
//! of ticks after it receives command 0xc0, it releases the pin high. When
//! the power goes off, it releases the pin high and forgets the link, which
//! the body opens anew at the next power-on. Both delays are model choices,
//! not measurements. The power output is
//! sampled once per poll period. Frames of other lengths are unmodeled.
use crate::resets::ExternalLines;
use crate::serial::DiscoveryPort;
use crate::xlink::{ACK, command, is_message, seal};
use fujimod_emulator_devices::{Cx, Device};
use fujimod_emulator_ip::socionext::gpio::SharedPins;
use fujimod_emulator_ip_arm::pl330;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

const ENABLE: u64 = 0x08;
const TRANSFER: u64 = 0x4c;
const TRANSMIT: u64 = 0x60;
const RECEIVE: u64 = 0x64;
/// The command whose reply starts a read session.
const READ_SESSION: u32 = 0xc0;
const PAGE_BYTES: usize = 0x800;
const PACKET_BYTES: usize = 2 + PAGE_BYTES + 1;
/// Block count, block size and sum flag of the write session to come.
const WRITE_LAYOUT: u32 = 0x18;
/// High and low half of its address; the low half opens the session.
const WRITE_HIGH: u32 = 0xc8;
const WRITE_SESSION: u32 = 0xc9;
/// Opens the application's write session.
const RESTORE_SESSION: u32 = 0xb0;
/// Block numbers that end a session: the last request, and the end of a
/// write session.
const LAST: u16 = 0xffff;
const END: u16 = 0xff00;
/// What the body checks at the end of a write reply (0xcc84bc).
const TRAILER: u8 = 0x5a;

/// The layout word of `blocks` summed blocks of [`PAGE_BYTES`].
fn layout(blocks: u16) -> u16 {
    1 << 15 | (PAGE_BYTES.trailing_zeros() as u16) << 11 | blocks
}
fn sum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |sum, byte| sum.wrapping_add(*byte))
}

/// One flash region the loader programs, and the selector of command 0xc0
/// that reads it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Region {
    pub address: u32,
    pub blocks: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<u8>,
}
/// The declared flash loader.
#[derive(Clone, Debug)]
pub struct Loader {
    /// The body's boot-select output (bank, register, bit): high selects the
    /// loader at power-on.
    pub select: (usize, usize, usize),
    /// Ticks the ready line stays low after each step.
    pub busy: u64,
    pub regions: Vec<Region>,
}

/// Where the stabilizer sits: its serial port, the body's power output
/// (bank, register, bit), the ready pin (bank, pin) and its external line.
#[derive(Clone, Debug)]
pub struct Wiring {
    pub base: u64,
    pub power: (usize, usize, usize),
    pub ready: (usize, usize),
    pub line: usize,
}
/// Declared delays, in ticks.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// From power-on until the ready line falls.
    pub ready: u64,
    /// From command 0xc0 until the ready line rises.
    pub release: u64,
    /// Between samples of the power output.
    pub poll: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Session {
    /// Sends `block` of the region, or the end header when there is none.
    Read { region: Option<usize>, block: u16 },
    /// Takes `block` of `blocks`, for a loader region or the application.
    Write {
        region: Option<usize>,
        blocks: u16,
        block: u16,
    },
}
impl Session {
    /// The number of the packet the stabilizer sends in this exchange.
    fn header(self, regions: &[Region]) -> u16 {
        match self {
            Self::Read {
                region: Some(region),
                block,
            } if block < regions[region].blocks => block,
            Self::Read { .. } => LAST,
            Self::Write { block: LAST, .. } => END,
            Self::Write { blocks, block, .. } if block + 1 < blocks => block + 1,
            Self::Write { .. } => LAST,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Link {
    acknowledge: bool,
    word: u32,
    reply: u32,
    sequence: u32,
    sent: u32,
    /// The packet session that follows the next acknowledge frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opening: Option<Session>,
    /// The session packets belong to now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session: Option<Session>,
    /// Layout and address high half of the next write session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    layout: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    high: Option<u16>,
    transmitted: Vec<u8>,
    out: Vec<u8>,
    received: usize,
    busy: bool,
    /// A frame ended before its transmit store landed.
    closing: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    poll_at: u64,
    powered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ready_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    release_at: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    unknown: BTreeMap<u32, u64>,
    /// The loader runs, not the application.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    loader: bool,
    /// The loader has raised the ready line for its first frame.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    started: bool,
    /// What the readable regions hold, by region.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    flash: BTreeMap<usize, Vec<u8>>,
    /// Blocks written, by region.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    written: BTreeMap<usize, u64>,
}

/// The link state shared by the port and the PL330, which reaches the
/// port's data registers through this window.
#[derive(Clone)]
pub struct StabilizerLink {
    base: u64,
    link: Arc<Mutex<Link>>,
}
impl StabilizerLink {
    pub fn new(base: u64) -> Result<Self, String> {
        if base & 0xfff != 0 {
            return Err("Invalid stabilizer port base".into());
        }
        Ok(Self {
            base,
            link: Arc::default(),
        })
    }
}
impl pl330::Source for StabilizerLink {
    fn contains(&self, address: u64, _len: usize) -> bool {
        address == self.base + TRANSMIT || address == self.base + RECEIVE
    }
    fn read(&self, address: u64, len: usize) -> Result<Vec<u8>, String> {
        if address != self.base + RECEIVE {
            return Err("Stabilizer port load from the transmit register".into());
        }
        let mut link = self.link.lock().map_err(|_| "Stabilizer link poisoned")?;
        let start = link.received;
        link.received += len;
        Ok((start..start + len)
            .map(|i| link.out.get(i).copied().unwrap_or(0))
            .collect())
    }
    fn writable(&self) -> bool {
        true
    }
    fn write(&self, address: u64, bytes: &[u8]) -> Result<(), String> {
        if address != self.base + TRANSMIT {
            return Err("Stabilizer port store into the receive register".into());
        }
        let mut link = self.link.lock().map_err(|_| "Stabilizer link poisoned")?;
        link.transmitted.extend_from_slice(bytes);
        Ok(())
    }
}

pub struct Stabilizer {
    port: DiscoveryPort,
    link: Arc<Mutex<Link>>,
    line: Line,
    replies: BTreeMap<u32, u16>,
    loader: Option<Loader>,
    timing: Timing,
    wiring: Wiring,
    pins: SharedPins,
    lines: ExternalLines,
}
impl Stabilizer {
    pub fn new(
        link: &StabilizerLink,
        replies: BTreeMap<u32, u16>,
        timing: Timing,
        wiring: Wiring,
        pins: SharedPins,
        lines: ExternalLines,
    ) -> Result<Self, String> {
        let pin = |(port, pin): (usize, usize)| port < 16 && pin < 16;
        if link.base != wiring.base
            || replies.keys().any(|id| *id >= 0x200)
            || !pin((wiring.power.0, wiring.power.2))
            || wiring.power.1 >= 5
            || !pin(wiring.ready)
            || timing.ready == 0
            || timing.release == 0
            || timing.poll == 0
        {
            return Err("Invalid stabilizer replies, wiring or timing".into());
        }
        lines.connect(pins.clone(), wiring.line, wiring.ready.0, wiring.ready.1)?;
        pins.lock().map_err(|_| "GPIO pins poisoned")?.set_input(
            wiring.ready.0,
            wiring.ready.1,
            true,
        );
        Ok(Self {
            port: DiscoveryPort::new(wiring.base)?,
            link: link.link.clone(),
            line: Line {
                poll_at: timing.poll,
                ..Line::default()
            },
            replies,
            loader: None,
            timing,
            wiring,
            pins,
            lines,
        })
    }
    /// Adds the declared flash loader.
    pub fn with_loader(mut self, loader: Loader) -> Result<Self, String> {
        let selectors: BTreeSet<_> = loader.regions.iter().filter_map(|r| r.selector).collect();
        if loader.select.0 >= 16
            || loader.select.1 >= 5
            || loader.select.2 >= 16
            || loader.busy == 0
            || loader.regions.is_empty()
            || loader
                .regions
                .iter()
                .any(|r| r.blocks == 0 || r.blocks >= 0x800)
            || selectors.iter().any(|selector| *selector >= 16)
            || selectors.len()
                != loader
                    .regions
                    .iter()
                    .filter(|r| r.selector.is_some())
                    .count()
        {
            return Err("Invalid stabilizer loader regions, wiring or timing".into());
        }
        self.line.flash = loader
            .regions
            .iter()
            .enumerate()
            .filter(|(_, r)| r.selector.is_some())
            .map(|(at, r)| (at, vec![0; usize::from(r.blocks) * PAGE_BYTES]))
            .collect();
        self.loader = Some(loader);
        Ok(self)
    }
    fn regions(&self) -> &[Region] {
        self.loader.as_ref().map_or(&[], |loader| &loader.regions)
    }
    fn output(&self, (port, register, bit): (usize, usize, usize)) -> bool {
        self.pins.lock().unwrap().register(port, register) >> bit & 1 != 0
    }
    fn power(&self) -> bool {
        self.output(self.wiring.power)
    }
    /// Boot select chooses the loader.
    fn selected(&self) -> bool {
        self.loader
            .as_ref()
            .is_some_and(|loader| self.output(loader.select))
    }
    /// The controller stops: the link is idle and the ready line high.
    fn reset(&mut self, cx: &mut Cx<'_>, link: &mut Link) {
        self.line.ready_at = None;
        self.line.release_at = None;
        self.line.loader = false;
        self.line.started = false;
        *link = Link::default();
        self.set_ready(cx, true);
    }
    /// A loader step ends: the ready line is low until the busy ticks pass.
    fn step(&mut self, cx: &mut Cx<'_>) {
        let Some(busy) = self.loader.as_ref().map(|loader| loader.busy) else {
            return;
        };
        self.set_ready(cx, false);
        self.line.release_at = cx.now().checked_add(busy);
    }
    fn set_ready(&mut self, cx: &mut Cx<'_>, high: bool) {
        let (port, pin) = self.wiring.ready;
        self.pins.lock().unwrap().set_input(port, pin, high);
        self.lines.update(cx);
    }
    fn begin(&self, link: &mut Link) {
        link.transmitted.clear();
        link.received = 0;
        link.busy = true;
        link.out = match link.session {
            None => link.word.to_be_bytes().to_vec(),
            Some(session) => {
                let mut out = session.header(self.regions()).to_be_bytes().to_vec();
                match session {
                    Session::Read {
                        region: Some(region),
                        block,
                    } if block < self.regions()[region].blocks => {
                        let start = usize::from(block) * PAGE_BYTES;
                        out.extend_from_slice(&self.line.flash[&region][start..start + PAGE_BYTES]);
                    }
                    _ => out.resize(2 + PAGE_BYTES, 0),
                }
                out.push(match session {
                    Session::Read { .. } => sum(&out),
                    Session::Write { .. } => TRAILER,
                });
                out
            }
        };
    }
    fn end(&mut self, cx: &mut Cx<'_>, link: &mut Link) {
        link.busy = false;
        if link.transmitted.len() < link.out.len() && link.received == link.out.len() {
            link.closing = true;
            return;
        }
        self.close(cx, link);
    }
    /// A packet is complete: keep a written block and advance the session.
    fn close_packet(&mut self, cx: &mut Cx<'_>, link: &mut Link, session: Session) {
        if link.received != PACKET_BYTES || link.transmitted.len() != PACKET_BYTES {
            return cx.unmodeled();
        }
        let header = session.header(self.regions());
        let next = match session {
            Session::Read { region, block } => (header != LAST).then_some(Session::Read {
                region,
                block: block + 1,
            }),
            Session::Write {
                region,
                blocks,
                block,
            } => {
                let packet = &link.transmitted;
                if u16::from_be_bytes([packet[0], packet[1]]) != block
                    || packet[PACKET_BYTES - 1] != sum(&packet[..PACKET_BYTES - 1])
                {
                    return cx.fail("Stabilizer write packet out of order or with a wrong sum");
                }
                // The packet numbered 0xffff carries block 0 again.
                let at = usize::from(if block == LAST { 0 } else { block }) * PAGE_BYTES;
                if let Some(flash) = region.and_then(|region| self.line.flash.get_mut(&region)) {
                    flash[at..at + PAGE_BYTES].copy_from_slice(&packet[2..2 + PAGE_BYTES]);
                }
                if let Some(region) = region {
                    *self.line.written.entry(region).or_default() += 1;
                }
                if header != END && self.line.loader {
                    self.step(cx);
                }
                (header != END).then_some(Session::Write {
                    region,
                    blocks,
                    block: header,
                })
            }
        };
        link.session = next;
        if next.is_none() {
            link.acknowledge = false;
            link.word = 0;
        }
    }
    /// The session a command opens, or None when the command opens none.
    fn opens(&mut self, cx: &mut Cx<'_>, link: &mut Link, id: u32, data: u16) -> Option<Session> {
        match id {
            READ_SESSION => {
                let selector = Some((data & 0xf) as u8);
                Some(Session::Read {
                    region: self.regions().iter().position(|r| r.selector == selector),
                    block: 0,
                })
            }
            WRITE_LAYOUT => {
                link.layout = Some(data);
                None
            }
            WRITE_HIGH if self.line.loader => {
                link.high = Some(data);
                None
            }
            RESTORE_SESSION if !self.line.loader => match link.layout.take() {
                Some(declared) if declared == layout(declared & 0x7ff) && declared & 0x7ff > 1 => {
                    Some(Session::Write {
                        region: None,
                        blocks: declared & 0x7ff,
                        block: 0,
                    })
                }
                _ => {
                    cx.fail("Stabilizer write session without its layout");
                    None
                }
            },
            WRITE_SESSION if self.line.loader => {
                let (Some(high), Some(declared)) = (link.high.take(), link.layout.take()) else {
                    cx.fail("Stabilizer write session without its layout and address");
                    return None;
                };
                let address = u32::from(high) << 16 | u32::from(data);
                let blocks = declared & 0x7ff;
                let region = self
                    .regions()
                    .iter()
                    .position(|r| r.address == address && (1..=r.blocks).contains(&blocks));
                match region {
                    Some(region) if declared == layout(blocks) => Some(Session::Write {
                        region: Some(region),
                        blocks,
                        block: 0,
                    }),
                    _ => {
                        cx.fail("Stabilizer write session for an undeclared region");
                        None
                    }
                }
            }
            _ => None,
        }
    }
    /// The body's frame is complete: prepare the stabilizer's next word.
    fn close(&mut self, cx: &mut Cx<'_>, link: &mut Link) {
        link.closing = false;
        if let Some(session) = link.session {
            return self.close_packet(cx, link, session);
        }
        let Ok(bytes) = <[u8; 4]>::try_from(link.transmitted.as_slice()) else {
            cx.unmodeled();
            return;
        };
        let word = u32::from_be_bytes(bytes);
        cx.record(fujimod_emulator_devices::Record::new(
            "X-Processor Pro stabilizer frame",
            [
                ("body", fujimod_emulator_devices::Value::hex(word.into())),
                (
                    "stabilizer",
                    fujimod_emulator_devices::Value::hex(link.word.into()),
                ),
                ("tick", fujimod_emulator_devices::Value::int(cx.now())),
            ],
        ));
        if !link.acknowledge {
            link.sent = link.word;
            let received = if is_message(word) { word } else { 0 };
            let mut ack = ACK | command(received) << 6;
            if link.sent != 0 {
                ack |= link.sequence << 24;
                link.sequence = (link.sequence + 1) & 7;
            }
            link.reply = 0;
            if received != 0 {
                let id = command(received);
                if id == READ_SESSION && self.line.powered && !self.line.loader {
                    self.line.release_at = cx.now().checked_add(self.timing.release);
                }
                let opening = self.opens(cx, link, id, (received >> 16) as u16);
                link.opening = opening.or(link.opening);
                let declared = match opening {
                    Some(Session::Read {
                        region: Some(region),
                        ..
                    }) => Some(layout(self.regions()[region].blocks)),
                    _ => self.replies.get(&id).copied(),
                };
                let data = declared.map_or_else(
                    || {
                        *self.line.unknown.entry(id).or_default() += 1;
                        0
                    },
                    u32::from,
                );
                link.reply = seal(data << 16 | id << 6);
            }
            link.word = seal(ack);
            link.acknowledge = true;
        } else {
            link.word = link.reply;
            link.acknowledge = false;
            // The reply to the opening command has gone out: packets follow.
            if is_message(link.sent)
                && matches!(
                    command(link.sent),
                    READ_SESSION | WRITE_SESSION | RESTORE_SESSION
                )
            {
                link.session = link.opening.take();
                if self.line.loader && matches!(link.session, Some(Session::Write { .. })) {
                    self.step(cx);
                }
            }
            link.sent = 0;
        }
        if self.line.loader && !self.line.started {
            // The loader reports ready once the body has started the link.
            self.line.started = true;
            self.step(cx);
        }
    }
    fn check(&self, link: &Link, line: &Line) -> Result<(), String> {
        if !line.poll_at.is_multiple_of(self.timing.poll) || link.sequence > 7 {
            return Err("Invalid stabilizer checkpoint".into());
        }
        let regions = self.regions();
        let session = |session: &Option<Session>| match session {
            None
            | Some(Session::Read { region: None, .. } | Session::Write { region: None, .. }) => {
                true
            }
            Some(Session::Read {
                region: Some(region),
                ..
            }) => line.flash.contains_key(region),
            Some(Session::Write {
                region: Some(region),
                blocks,
                ..
            }) => regions
                .get(*region)
                .is_some_and(|r| (1..=r.blocks).contains(blocks)),
        };
        let flash = |(at, bytes): (&usize, &Vec<u8>)| {
            regions
                .get(*at)
                .is_some_and(|r| bytes.len() == usize::from(r.blocks) * PAGE_BYTES)
        };
        if !session(&link.session)
            || !session(&link.opening)
            || line.loader && self.loader.is_none()
            || line.flash.keys().ne(self.line.flash.keys())
            || !line.flash.iter().all(flash)
        {
            return Err("Stabilizer checkpoint does not fit the declared loader".into());
        }
        Ok(())
    }
}
impl Device for Stabilizer {
    fn name(&self) -> &'static str {
        "xpp-stabilizer"
    }
    fn read(&mut self, cx: &mut Cx<'_>, address: u64, size: u8) -> u64 {
        match address.wrapping_sub(self.wiring.base) {
            TRANSMIT | RECEIVE => {
                cx.unmodeled();
                0
            }
            _ => self.port.read(cx, address, size),
        }
    }
    fn write(&mut self, cx: &mut Cx<'_>, address: u64, size: u8, value: u64) {
        let offset = address.wrapping_sub(self.wiring.base);
        if matches!(offset, TRANSMIT | RECEIVE) {
            return cx.unmodeled();
        }
        self.port.write(cx, address, size, value);
        if size != 4 {
            return;
        }
        let link = self.link.clone();
        let mut link = link.lock().unwrap();
        match offset {
            ENABLE if value & 1 != 0 => *link = Link::default(),
            TRANSFER if value & 3 == 3 && link.closing => cx.fail(
                "Stabilizer transfer started before the previous frame's transmit store landed",
            ),
            TRANSFER if value & 3 == 3 && !link.busy => self.begin(&mut link),
            TRANSFER if value & 3 == 0 && link.busy => self.end(cx, &mut link),
            _ => {}
        }
    }
    fn advance(&mut self, cx: &mut Cx<'_>) {
        let link = self.link.clone();
        let mut link = link.lock().unwrap();
        if link.closing && link.transmitted.len() >= link.out.len() {
            self.close(cx, &mut link);
        }
        let now = cx.now();
        if now >= self.line.poll_at {
            self.line.poll_at = (now / self.timing.poll + 1) * self.timing.poll;
            match (self.power(), self.line.powered) {
                (true, false) => {
                    self.line.powered = true;
                    self.line.loader = self.selected();
                    self.line.ready_at = now.checked_add(self.timing.ready);
                }
                // Boot select fell: the application starts afresh.
                (true, true) if self.line.loader && !self.selected() => {
                    self.reset(cx, &mut link);
                    self.line.ready_at = now.checked_add(self.timing.ready);
                }
                (false, true) => {
                    self.line.powered = false;
                    self.reset(cx, &mut link);
                }
                _ => {}
            }
        }
        drop(link);
        if self.line.ready_at.is_some_and(|at| now >= at) {
            self.line.ready_at = None;
            self.set_ready(cx, false);
        }
        if self.line.release_at.is_some_and(|at| now >= at) {
            self.line.release_at = None;
            self.set_ready(cx, true);
        }
    }
    fn next_deadline(&self, now: u64) -> Option<u64> {
        let closing = self.link.lock().unwrap().closing;
        [
            closing.then(|| now + 1),
            Some(self.line.poll_at),
            self.line.ready_at,
            self.line.release_at,
        ]
        .into_iter()
        .flatten()
        .min()
    }
    fn pollable(&self, address: u64, size: u8) -> bool {
        self.port.pollable(address, size)
    }
    fn save(&self) -> Value {
        json!({
            "port": self.port.save(),
            "link": &*self.link.lock().unwrap(),
            "line": self.line,
        })
    }
    fn restore(&mut self, value: &Value) -> Result<(), String> {
        let link: Link =
            serde_json::from_value(value["link"].clone()).map_err(|e| e.to_string())?;
        let line: Line =
            serde_json::from_value(value["line"].clone()).map_err(|e| e.to_string())?;
        self.check(&link, &line)?;
        self.port.restore(&value["port"])?;
        *self.link.lock().map_err(|_| "Stabilizer link poisoned")? = link;
        self.line = line;
        Ok(())
    }
    /// The port is a child; the link shared with the PL330 source is restored
    /// in place.
    fn checkpoint(&self) -> Result<fujimod_emulator_devices::checkpoint::Checkpoint, String> {
        let link = self.link.lock().map_err(|_| "Stabilizer link poisoned")?;
        Ok(fujimod_emulator_devices::checkpoint::Checkpoint::encode(
            self.name(),
            &(&*link, &self.line),
        )?
        .with_children(vec![self.port.checkpoint()?]))
    }
    fn validate_checkpoint(
        &self,
        saved: &fujimod_emulator_devices::checkpoint::Checkpoint,
    ) -> Result<(), String> {
        if saved.children().len() != 1 || !saved.blobs().is_empty() {
            return Err("Stabilizer checkpoint parts differ".into());
        }
        let (link, line): (Link, Line) = saved.decode(self.name())?;
        self.check(&link, &line)?;
        self.port.validate_checkpoint(&saved.children()[0])
    }
    fn restore_checkpoint(
        &mut self,
        saved: &fujimod_emulator_devices::checkpoint::Checkpoint,
    ) -> Result<(), String> {
        self.validate_checkpoint(saved)?;
        let (link, line): (Link, Line) = saved.decode(self.name())?;
        self.port.restore_checkpoint(&saved.children()[0])?;
        *self.link.lock().map_err(|_| "Stabilizer link poisoned")? = link;
        self.line = line;
        Ok(())
    }
    fn fingerprint(&self) -> Result<Value, String> {
        Ok(self.checkpoint()?.state())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xlink::checksum;
    use fujimod_emulator_devices::test_host::{TestHost, advance, write};
    use fujimod_emulator_ip::socionext::gpio::{Gpio, Pins};
    use fujimod_emulator_ip_arm::pl330::Source;

    const GPIO: u64 = 0xfff0_c000;
    const BASE: u64 = 0xfff2_c000;
    /// Bank 15 register 0, bits 0 and 1 with their write-enable mask.
    const POWER: u64 = GPIO + 15 * 0x40;

    fn stabilizer(poll: u64) -> (Stabilizer, SharedPins) {
        let pins = Pins::new([1 << 9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let link = StabilizerLink::new(BASE).unwrap();
        let model = Stabilizer::new(
            &link,
            BTreeMap::from([(0x28, 0x1234)]),
            Timing {
                ready: 100,
                release: 50,
                poll,
            },
            Wiring {
                base: BASE,
                power: (15, 0, 0),
                ready: (0, 9),
                line: 9,
            },
            pins.clone(),
            ExternalLines::default(),
        )
        .unwrap();
        (model, pins)
    }
    fn data(model: &Stabilizer) -> StabilizerLink {
        StabilizerLink {
            base: BASE,
            link: model.link.clone(),
        }
    }
    /// One exchange: the body's word out, the stabilizer's word back.
    fn transfer(model: &mut Stabilizer, h: &mut TestHost, body: u32) -> u32 {
        let data = data(model);
        write(model, h, BASE + TRANSFER, 3);
        data.write(BASE + TRANSMIT, &body.to_be_bytes()).unwrap();
        let back = data.read(BASE + RECEIVE, 4).unwrap();
        write(model, h, BASE + TRANSFER, 0);
        u32::from_be_bytes(back.try_into().unwrap())
    }
    /// What 0xcc8958 accepts in a message frame after the body sent
    /// `previous`.
    fn header_reply_accepted(word: u32, previous: u32) -> bool {
        word & 1 == 0
            && word >> 1 & 0x1f == checksum(word)
            && word & 0x8000 == 0
            && command(word) != 0xf
            && command(word) == command(previous)
    }
    /// What 0xcc8ddc accepts in an acknowledge frame for `current`.
    fn status_reply_accepted(word: u32, current: u32) -> bool {
        word & 1 == 0
            && word >> 1 & 0x1f == checksum(word)
            && word & 0x8000 != 0
            && word & 0xf800_0000 == 0x0800_0000
            && word & 0x000f_0000 == 0
            && command(word) == command(current)
    }

    #[test]
    fn power_on_pulls_the_ready_line_low_until_power_off() {
        let (mut model, pins) = stabilizer(10);
        let mut gpio = Gpio::new(GPIO, pins.clone()).unwrap();
        let mut h = TestHost::new();
        let ready = |pins: &SharedPins| pins.lock().unwrap().input(0, 9);
        advance(&mut model, &mut h, 10);
        assert!(ready(&pins));
        // 0xccb1e4: resources 0xf0000 and 0xf0001 high.
        write(&mut gpio, &mut h, POWER, 0x3_0003);
        advance(&mut model, &mut h, 20);
        assert_eq!(model.next_deadline(20), Some(30));
        advance(&mut model, &mut h, 119);
        assert!(ready(&pins));
        advance(&mut model, &mut h, 120);
        assert!(!ready(&pins));
        advance(&mut model, &mut h, 500);
        assert!(!ready(&pins));
        // 0xccaf84: both low again.
        write(&mut gpio, &mut h, POWER, 0x3_0000);
        advance(&mut model, &mut h, 510);
        assert!(ready(&pins));
        assert_eq!(model.line.ready_at, None);
    }

    #[test]
    fn every_word_passes_the_bodys_header_and_status_checks() {
        let (mut model, _) = stabilizer(10);
        let mut h = TestHost::new();
        let first = seal(0x28 << 6);
        let second = seal(0xa0 << 6);
        // First command: nothing came before, so the stabilizer sends 0.
        let word = transfer(&mut model, &mut h, first);
        assert_eq!(word, 0);
        assert!(header_reply_accepted(word, 0));
        // 0xcc9ff8: the body's acknowledge echoes the stabilizer's command 0.
        let word = transfer(&mut model, &mut h, seal(ACK));
        assert!(status_reply_accepted(word, first));
        // Second command: the reply to the first, with its declared data.
        let word = transfer(&mut model, &mut h, second);
        assert!(header_reply_accepted(word, first));
        assert_eq!(word >> 16, 0x1234);
        let word = transfer(&mut model, &mut h, seal(ACK | 0x28 << 6));
        assert!(status_reply_accepted(word, second));
        // An undeclared command is answered with 0 and counted.
        let word = transfer(&mut model, &mut h, seal(0x30 << 6));
        assert!(header_reply_accepted(word, second));
        assert_eq!(word >> 16, 0);
        assert_eq!(model.line.unknown.get(&0xa0), Some(&1));
    }

    #[test]
    fn the_reply_to_0xc0_starts_a_read_session_without_pages() {
        let (mut model, _) = stabilizer(10);
        let mut h = TestHost::new();
        transfer(&mut model, &mut h, seal(0xc0 << 6));
        transfer(&mut model, &mut h, seal(ACK));
        // The reply to 0xc0 goes out, then the session starts after its ack.
        let word = transfer(&mut model, &mut h, seal(0x28 << 6));
        assert_eq!(command(word), 0xc0);
        transfer(&mut model, &mut h, seal(ACK | 0xc0 << 6));
        assert!(model.link.lock().unwrap().session.is_some());
        // 0xcc46e8's request: page 1, 0x800 zero bytes and 0x5a.
        let data = data(&model);
        let mut request = vec![0, 1];
        request.resize(2 + PAGE_BYTES, 0);
        request.push(0x5a);
        write(&mut model, &mut h, BASE + TRANSFER, 3);
        data.write(BASE + TRANSMIT, &request).unwrap();
        let page = data.read(BASE + RECEIVE, request.len()).unwrap();
        write(&mut model, &mut h, BASE + TRANSFER, 0);
        // 0xcc4768: the sum of header and page follows the page.
        assert_eq!(page[..2], [0xff, 0xff]);
        let sum = page[..2 + PAGE_BYTES]
            .iter()
            .fold(0u8, |s, b| s.wrapping_add(*b));
        assert_eq!(page[2 + PAGE_BYTES], sum);
        assert!(model.link.lock().unwrap().session.is_none());
        // Word frames again.
        assert_eq!(transfer(&mut model, &mut h, seal(0x28 << 6)), 0);
    }

    #[test]
    fn command_0xc0_releases_the_ready_line_after_its_delay() {
        let (mut model, pins) = stabilizer(10);
        let mut gpio = Gpio::new(GPIO, pins.clone()).unwrap();
        let mut h = TestHost::new();
        let ready = |pins: &SharedPins| pins.lock().unwrap().input(0, 9);
        write(&mut gpio, &mut h, POWER, 0x3_0003);
        advance(&mut model, &mut h, 10);
        advance(&mut model, &mut h, 110);
        assert!(!ready(&pins));
        // 0xccb148: command 0xc0 with data 4.
        h.now = 200;
        transfer(&mut model, &mut h, seal(4 << 16 | 0xc0 << 6));
        advance(&mut model, &mut h, 249);
        assert!(!ready(&pins));
        advance(&mut model, &mut h, 250);
        assert!(ready(&pins));
    }

    #[test]
    fn power_off_forgets_the_link() {
        let (mut model, pins) = stabilizer(10);
        let mut gpio = Gpio::new(GPIO, pins).unwrap();
        let mut h = TestHost::new();
        write(&mut gpio, &mut h, POWER, 0x3_0003);
        advance(&mut model, &mut h, 10);
        transfer(&mut model, &mut h, seal(0x28 << 6));
        transfer(&mut model, &mut h, seal(ACK));
        write(&mut gpio, &mut h, POWER, 0x3_0000);
        advance(&mut model, &mut h, 20);
        // The body opens the link anew and expects 0 before the first reply.
        assert_eq!(transfer(&mut model, &mut h, seal(0x28 << 6)), 0);
    }

    #[test]
    fn a_frame_of_another_length_is_unmodeled() {
        let (mut model, _) = stabilizer(10);
        let mut h = TestHost::new();
        let data = data(&model);
        write(&mut model, &mut h, BASE + TRANSFER, 3);
        data.write(BASE + TRANSMIT, &[1, 2, 3, 4, 5]).unwrap();
        data.read(BASE + RECEIVE, 5).unwrap();
        let mut cx = h.cx();
        model.write(&mut cx, BASE + TRANSFER, 4, 0);
        assert_eq!(cx.refusal(), Some("unmodeled register"));
    }

    #[test]
    fn checkpoint_resumes_a_pending_ready_edge_and_the_link() {
        use fujimod_emulator_devices::test_host::assert_exact_restore;
        let (mut model, pins) = stabilizer(10);
        let mut gpio = Gpio::new(GPIO, pins).unwrap();
        let mut h = TestHost::new();
        write(&mut gpio, &mut h, POWER, 0x3_0003);
        advance(&mut model, &mut h, 10);
        transfer(&mut model, &mut h, seal(0x28 << 6));
        let link = data(&model);
        let saved = assert_exact_restore(&mut model, |d| {
            let mut h = TestHost::new();
            advance(d, &mut h, 200);
        });
        // The source handle still reaches the restored link.
        assert!(Arc::ptr_eq(&link.link, &model.link));
        let (slower, _) = stabilizer(7);
        assert!(slower.validate_checkpoint(&saved).is_err());
    }

    /// One packet each way.
    fn packet(model: &mut Stabilizer, h: &mut TestHost, number: u16, page: &[u8]) -> Vec<u8> {
        let data = data(model);
        let mut out = number.to_be_bytes().to_vec();
        out.extend_from_slice(page);
        out.resize(2 + PAGE_BYTES, 0);
        out.push(sum(&out));
        write(model, h, BASE + TRANSFER, 3);
        data.write(BASE + TRANSMIT, &out).unwrap();
        let back = data.read(BASE + RECEIVE, PACKET_BYTES).unwrap();
        write(model, h, BASE + TRANSFER, 0);
        back
    }
    /// A command, its poll, then the dummy command and poll that collect its
    /// reply.
    fn send(model: &mut Stabilizer, h: &mut TestHost, id: u32, value: u32) -> u32 {
        transfer(model, h, seal(value << 16 | id << 6));
        transfer(model, h, seal(ACK));
        let reply = transfer(model, h, 0);
        transfer(model, h, seal(ACK | id << 6));
        assert_eq!(command(reply), id);
        reply >> 16
    }

    #[test]
    fn the_loader_programs_a_region_that_reads_back() {
        const BUSY: u64 = 40;
        let (model, pins) = stabilizer(10);
        let mut model = model
            .with_loader(Loader {
                select: (13, 0, 10),
                busy: BUSY,
                regions: vec![Region {
                    address: 0xa_2000,
                    blocks: 2,
                    selector: Some(4),
                }],
            })
            .unwrap();
        let mut gpio = Gpio::new(GPIO, pins.clone()).unwrap();
        let mut h = TestHost::new();
        let ready = |pins: &SharedPins| pins.lock().unwrap().input(0, 9);
        // One rising edge follows a step, after the busy ticks.
        let edge = |model: &mut Stabilizer, h: &mut TestHost, pins: &SharedPins| {
            assert!(!ready(pins));
            let at = h.now + BUSY;
            advance(model, h, at - 1);
            assert!(!ready(pins));
            advance(model, h, at);
            assert!(ready(pins));
            h.now = at;
        };
        // Boot select stays high: the loader starts, not the application.
        write(&mut gpio, &mut h, GPIO + 13 * 0x40, 1 << 26 | 1 << 10);
        write(&mut gpio, &mut h, POWER, 0x3_0003);
        advance(&mut model, &mut h, 10);
        advance(&mut model, &mut h, 110);
        h.now = 110;
        assert!(model.line.loader);
        transfer(&mut model, &mut h, seal(0x8020 << 16 | 0xa0 << 6));
        edge(&mut model, &mut h, &pins);
        transfer(&mut model, &mut h, seal(ACK));
        assert_eq!(send(&mut model, &mut h, WRITE_LAYOUT, layout(2).into()), 0);
        assert_eq!(send(&mut model, &mut h, WRITE_HIGH, 0xa), 0);
        assert!(ready(&pins));
        assert_eq!(send(&mut model, &mut h, WRITE_SESSION, 0x2000), 0);
        edge(&mut model, &mut h, &pins);
        let blocks = [[0x11; PAGE_BYTES], [0x22; PAGE_BYTES]];
        for (number, page, next) in [(0, 0, 1), (1, 1, LAST), (LAST, 0, END)] {
            let back = packet(&mut model, &mut h, number, &blocks[page]);
            assert_eq!(back[..2], next.to_be_bytes());
            assert_eq!(back[PACKET_BYTES - 1], TRAILER);
            if next != END {
                edge(&mut model, &mut h, &pins);
            }
        }
        assert!(ready(&pins));
        // The same region through its selector, and the end header.
        assert_eq!(
            send(&mut model, &mut h, READ_SESSION, 4),
            u32::from(layout(2))
        );
        for (number, page) in [
            (0, &blocks[0][..]),
            (1, &blocks[1][..]),
            (LAST, &[0; PAGE_BYTES]),
        ] {
            let back = packet(&mut model, &mut h, 0, &[]);
            assert_eq!(back[..2], number.to_be_bytes());
            assert_eq!(&back[2..2 + PAGE_BYTES], page);
            assert_eq!(back[PACKET_BYTES - 1], sum(&back[..PACKET_BYTES - 1]));
        }
        assert!(model.link.lock().unwrap().session.is_none());
    }

    #[test]
    fn the_application_takes_the_blocks_the_body_hands_back() {
        let (mut model, pins) = stabilizer(10);
        let mut gpio = Gpio::new(GPIO, pins.clone()).unwrap();
        let mut h = TestHost::new();
        write(&mut gpio, &mut h, POWER, 0x3_0003);
        advance(&mut model, &mut h, 10);
        assert_eq!(send(&mut model, &mut h, WRITE_LAYOUT, layout(3).into()), 0);
        assert_eq!(send(&mut model, &mut h, RESTORE_SESSION, 0), 0);
        let page = [0x5c; PAGE_BYTES];
        let ready = pins.lock().unwrap().input(0, 9);
        for (number, next) in [(0, 1), (1, 2), (2, LAST), (LAST, END)] {
            let back = packet(&mut model, &mut h, number, &page);
            assert_eq!(back[..2], u16::to_be_bytes(next));
            assert_eq!(back[PACKET_BYTES - 1], TRAILER);
            // The application gives no ready edge per packet.
            assert_eq!(pins.lock().unwrap().input(0, 9), ready);
        }
        // Commands go through again.
        assert_eq!(send(&mut model, &mut h, 0x29, 0), 0);
    }

    #[test]
    #[should_panic(expected = "without its layout")]
    fn a_write_session_needs_its_layout() {
        let (mut model, pins) = stabilizer(10);
        let mut gpio = Gpio::new(GPIO, pins).unwrap();
        let mut h = TestHost::new();
        write(&mut gpio, &mut h, POWER, 0x3_0003);
        advance(&mut model, &mut h, 10);
        send(&mut model, &mut h, RESTORE_SESSION, 0);
    }

    #[test]
    fn a_boot_select_that_falls_starts_the_application() {
        let (model, pins) = stabilizer(10);
        let region = Region {
            address: 0x1_0000,
            blocks: 1,
            selector: None,
        };
        let mut model = model
            .with_loader(Loader {
                select: (13, 0, 10),
                busy: 40,
                regions: vec![region],
            })
            .unwrap();
        let mut gpio = Gpio::new(GPIO, pins.clone()).unwrap();
        let mut h = TestHost::new();
        let ready = || pins.lock().unwrap().input(0, 9);
        write(&mut gpio, &mut h, GPIO + 13 * 0x40, 1 << 26 | 1 << 10);
        write(&mut gpio, &mut h, POWER, 0x3_0003);
        advance(&mut model, &mut h, 10);
        advance(&mut model, &mut h, 110);
        assert!(model.line.loader && !ready());
        // Even after the loader has started, the application starts afresh.
        write(&mut gpio, &mut h, GPIO + 13 * 0x40, 1 << 26);
        advance(&mut model, &mut h, 120);
        assert!(!model.line.loader && ready());
        advance(&mut model, &mut h, 220);
        assert!(!model.line.loader && !ready());
    }
}
