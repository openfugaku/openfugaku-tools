//! Two-contact touch panel controller with one-byte commands on an I2C bus:
//! the first byte of a write names a command, a write command takes the bytes
//! after it, and a read returns the answer to the last command named.
//!
//! **Reads.** `0x10` answers two status bytes: the number of contacts down,
//! then flags, which read zero (a host treats bits 4:3 as an error). `0x11`
//! answers one seven-byte contact record; the next read of `0x11` answers the
//! second record, and a read of `0x10` starts again at the first. A record is
//! a flag byte with contact down in bit 7 and the contact ID, 1 or 2, in bits
//! 3:0, then X and Y as little-endian words, then two bytes that read zero.
//! With one contact down the first record is that contact and the second is
//! empty; otherwise the records are contacts 1 and 2 in order, and a contact
//! that lifted keeps its ID and last position. `0x12` answers a counter that
//! advances on every read, which a host uses to see that the part is alive.
//! A read of `0x10` or `0x11` with no new report answers from the last one
//! taken.
//!
//! **Writes.** `0x01` and `0x02` take one byte each, 1 on or 0 off; with
//! either off the panel raises no report, and turning either off drops the
//! waiting report and the last one taken. The configuration commands
//! `0x03..=0x08`, `0x0a`, `0x30` (30 bytes), `0xf4` and `0xf5` (two bytes
//! each) and `0xf6`, which names the read command that follows, are accepted
//! and change nothing here; of their values only that of `0xf6` is checked.
//! Any other command, length or on/off value refuses.
//!
//! **Interrupt.** The line is asserted when a report is ready and released
//! when a read of `0x10` takes it.
//!
//! **Contacts.** Scripted contacts are external inputs in panel coordinates. A
//! report is ready when the contacts differ from what the last report said, no
//! report is waiting, and one scan period has passed since the previous one. A
//! scripted touch-down or lift waits until the report of that contact's
//! previous change is ready, so a reader slower than the script still sees
//! each of them; moves in between coalesce.
//!
//! These are declared model inputs, not measured on a part: the scan period
//! (10 ms), the zero bytes, the position a lifted contact keeps, the
//! counter's step, that a read of `0x10` releases the line, that an unread
//! report holds back the next one, that either command alone stops reports,
//! and what off does to the reports.
//!
//! The reset input is not modeled: the part is out of reset and on from the
//! start, and gives no interrupt after a reset. A host that stops the panel by
//! reset alone therefore leaves it reporting. A contact made then holds the
//! line, and no further edge comes until the host reads `0x10` or turns the
//! panel off.
use crate::contacts::{self, CONTACTS, Contact, QUEUE_LIMIT};
use fujimod_emulator_devices::{
    Cx,
    capability::TouchPanel,
    checkpoint::Checkpoint,
    parts::{
        i2c::Registers,
        touch_input::{ContactInput, Phase},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;

/// Virtual nanoseconds between two reports.
pub const SCAN_NS: u64 = 10_000_000;
const RECORD_BYTES: usize = 7;
const STATUS: u8 = 0x10;
const CONTACT: u8 = 0x11;
const ALIVE: u8 = 0x12;
const CONTACT_DOWN: u8 = 0x80;

/// Data bytes a command takes in a write, or `None` for a command the part does not model.
fn write_length(command: u8) -> Option<usize> {
    match command {
        STATUS | CONTACT | ALIVE => Some(0),
        0x01..=0x08 | 0x0a | 0xf6 => Some(1),
        0xf4 | 0xf5 => Some(2),
        0x30 => Some(30),
        _ => None,
    }
}

/// How a body wires the panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    /// Interrupt line the part drives.
    pub interrupt: u32,
    /// Contact coordinate domain: X in `0..width`, Y in `0..height`.
    pub width: u16,
    pub height: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    down: u8,
    records: [[u8; RECORD_BYTES]; CONTACTS],
}

impl Report {
    fn new(contacts: &[Contact; CONTACTS], before: &[Contact; CONTACTS]) -> Self {
        let mut records = [[0; RECORD_BYTES]; CONTACTS];
        for (id, (contact, before)) in contacts.iter().zip(before).enumerate() {
            if contact.down || before.down {
                let flag = if contact.down { CONTACT_DOWN } else { 0 };
                records[id][0] = flag | (id as u8 + 1);
                records[id][1..3].copy_from_slice(&contact.x.to_le_bytes());
                records[id][3..5].copy_from_slice(&contact.y.to_le_bytes());
            }
        }
        let down = contacts.iter().filter(|contact| contact.down).count() as u8;
        if down == 1 {
            let held = usize::from(contacts[1].down);
            records = [records[held], [0; RECORD_BYTES]];
        }
        Self { down, records }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Transfer {
    Idle,
    /// A write transaction and the data bytes it has carried after its command.
    Write(usize),
    /// The answer a read transaction returns and the next byte's index.
    Read(Vec<u8>, usize),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterTouchPanel {
    options: Options,
    /// The on/off values of commands `0x01` and `0x02`.
    on: [bool; 2],
    /// The contacts on the panel now.
    contacts: [Contact; CONTACTS],
    /// The contacts as the last ready report described them.
    reported: [Contact; CONTACTS],
    /// Whether each contact is down after the queued script.
    planned: [bool; CONTACTS],
    inputs: VecDeque<ContactInput>,
    /// A report the host has not taken yet.
    ready: Option<Report>,
    ready_at: Option<u64>,
    /// The report the host took last.
    taken: Report,
    /// The record the next read of `0x11` answers.
    record: usize,
    /// The last command a write named.
    command: Option<u8>,
    transfer: Transfer,
    asserted: bool,
    alive: u8,
    /// A write the part does not model, refused at the next update.
    refusal: Option<String>,
}

impl RegisterTouchPanel {
    pub fn new(options: Options) -> Result<Self, String> {
        if options.width == 0 || options.height == 0 {
            return Err("touch panel needs a coordinate domain".into());
        }
        Ok(Self {
            options,
            on: [true; 2],
            contacts: [Contact::default(); CONTACTS],
            reported: [Contact::default(); CONTACTS],
            planned: [false; CONTACTS],
            inputs: VecDeque::new(),
            ready: None,
            ready_at: None,
            taken: Report::default(),
            record: 0,
            command: None,
            transfer: Transfer::Idle,
            asserted: false,
            alive: 0,
            refusal: None,
        })
    }

    fn reporting(&self) -> bool {
        self.on == [true; 2]
    }

    fn admit(&self, now: u64, script: &[ContactInput]) -> Result<[bool; CONTACTS], String> {
        if self.inputs.len() + script.len() > QUEUE_LIMIT {
            return Err("touch contact script is full".into());
        }
        let last = self.inputs.back().map_or(now, |e| e.tick.max(now));
        contacts::plan(self.size(), self.planned, last, script)
    }

    fn size(&self) -> (u16, u16) {
        (self.options.width, self.options.height)
    }

    fn dirty(&self) -> bool {
        (0..CONTACTS).any(|i| {
            let (now, before) = (self.contacts[i], self.reported[i]);
            now.down != before.down || now.down && now != before
        })
    }

    /// Apply the scripted inputs that are due, then make a report ready if one is owed.
    fn step(&mut self, now: u64) {
        let reporting = self.reporting();
        while let Some(input) = self.inputs.front().copied() {
            let contact = &mut self.contacts[input.contact];
            let unreported = contact.down != self.reported[input.contact].down;
            if input.tick > now || reporting && unreported && input.phase != Phase::Move {
                break;
            }
            *contact = Contact {
                down: input.phase != Phase::Up,
                x: input.x,
                y: input.y,
            };
            self.inputs.pop_front();
        }
        let due = self.ready_at.is_none_or(|at| at + SCAN_NS <= now);
        if reporting && self.ready.is_none() && self.dirty() && due {
            self.ready = Some(Report::new(&self.contacts, &self.reported));
            self.ready_at = Some(now);
            self.reported = self.contacts;
        }
    }

    /// The bytes a read transaction answers for the last command.
    fn answer(&mut self) -> Vec<u8> {
        match self.command {
            Some(STATUS) => {
                self.taken = self.ready.take().unwrap_or(self.taken);
                self.record = 0;
                vec![self.taken.down, 0]
            }
            Some(CONTACT) => {
                let record = self.taken.records[self.record];
                self.record = (self.record + 1) % CONTACTS;
                record.to_vec()
            }
            Some(ALIVE) => {
                self.alive = self.alive.wrapping_add(1);
                vec![self.alive]
            }
            _ => Vec::new(),
        }
    }

    /// The bytes the read transaction that `answer` began last returns.
    fn answered(&self) -> Vec<u8> {
        match self.command {
            Some(STATUS) => vec![self.taken.down, 0],
            Some(CONTACT) => self.taken.records[(self.record + CONTACTS - 1) % CONTACTS].to_vec(),
            Some(ALIVE) => vec![self.alive],
            _ => Vec::new(),
        }
    }

    /// Whether the panel can make this report.
    fn reports(&self, report: &Report) -> bool {
        let record = |index: usize, id: usize, down: bool| {
            let [flag, xl, xh, yl, yh, 0, 0] = report.records[index] else {
                return false;
            };
            flag == if down { CONTACT_DOWN } else { 0 } | (id as u8 + 1)
                && u16::from_le_bytes([xl, xh]) < self.options.width
                && u16::from_le_bytes([yl, yh]) < self.options.height
        };
        let empty = |index: usize| report.records[index] == [0; RECORD_BYTES];
        match report.down {
            0 => (0..CONTACTS).all(|id| empty(id) || record(id, id, false)),
            1 => (0..CONTACTS).any(|id| record(0, id, true)) && empty(1),
            2 => (0..CONTACTS).all(|id| record(id, id, true)),
            _ => false,
        }
    }

    /// A write transaction ends; one that did not carry its command's data is
    /// refused at the next update.
    fn end_write(&mut self) {
        if let Transfer::Write(bytes) = self.transfer
            && let Some(command) = self.command
            && write_length(command).is_some_and(|length| length != bytes)
        {
            self.refusal = Some(format!(
                "touch panel command {command:#04x} ended after {bytes} data bytes"
            ));
        }
        self.transfer = Transfer::Idle;
    }

    fn validate_state(&self, state: &Self) -> Result<(), String> {
        let inside =
            |contact: &Contact| contact.x < self.options.width && contact.y < self.options.height;
        let report = |report: &Report| self.reports(report);
        let down = state.contacts.map(|contact| contact.down);
        if state.options != self.options
            || !state.contacts.iter().chain(&state.reported).all(inside)
            || state.inputs.len() > QUEUE_LIMIT
            || contacts::plan(self.size(), down, 0, &state.inputs) != Ok(state.planned)
            || !state.ready.iter().chain([&state.taken]).all(report)
            || state.record >= CONTACTS
            || state
                .ready_at
                .is_some_and(|at| at.checked_add(SCAN_NS).is_none())
            || state
                .command
                .is_some_and(|command| write_length(command).is_none())
            || (!state.reporting() && state.ready.is_some())
            || !match &state.transfer {
                Transfer::Idle => true,
                Transfer::Write(bytes) => {
                    *bytes <= state.command.and_then(write_length).unwrap_or(0)
                }
                Transfer::Read(bytes, next) => *bytes == state.answered() && *next <= bytes.len(),
            }
        {
            return Err("invalid touch panel checkpoint".into());
        }
        Ok(())
    }
}

impl Registers for RegisterTouchPanel {
    fn name(&self) -> &'static str {
        "register-touch-panel"
    }
    fn start(&mut self, read: bool) {
        self.end_write();
        self.transfer = if read {
            Transfer::Read(self.answer(), 0)
        } else {
            self.command = None;
            Transfer::Write(0)
        };
    }
    fn stop(&mut self) {
        self.end_write();
    }
    /// The first byte of a write transaction names the command.
    fn select(&mut self, byte: u8) -> u8 {
        if write_length(byte).is_some() {
            self.command = Some(byte);
        } else {
            self.refusal = Some(format!("touch panel command {byte:#04x} is not modeled"));
        }
        byte
    }
    fn write(&mut self, _: u8, value: u8) -> Result<(), String> {
        let (Transfer::Write(bytes), Some(command)) = (&mut self.transfer, self.command) else {
            return Err("touch panel data written without a command".into());
        };
        let known = match command {
            0x01 | 0x02 => value <= 1,
            0xf6 => (STATUS..=ALIVE).contains(&value),
            _ => true,
        };
        if !known || write_length(command).is_none_or(|length| *bytes >= length) {
            self.transfer = Transfer::Idle;
            return Err(format!(
                "touch panel command {command:#04x} does not take {value:#04x} here"
            ));
        }
        *bytes += 1;
        if let 0x01 | 0x02 = command {
            self.on[usize::from(command - 1)] = value == 1;
            if value == 0 {
                self.ready = None;
                self.reported = [Contact::default(); CONTACTS];
                self.taken = Report::default();
                self.record = 0;
            }
        }
        Ok(())
    }
    fn read(&mut self, _: u8) -> Result<u8, String> {
        let Transfer::Read(bytes, next) = &mut self.transfer else {
            return Err("touch panel byte read outside a read transaction".into());
        };
        let value = bytes.get(*next).copied().ok_or_else(|| {
            format!(
                "touch panel read passes the {} bytes command {:02x?} answers",
                bytes.len(),
                self.command
            )
        })?;
        *next += 1;
        Ok(value)
    }
    fn update(&mut self, cx: &mut Cx<'_>, _conversion: bool) {
        if let Some(reason) = self.refusal.take() {
            cx.unsupported(reason);
        }
        // A taken report releases the line before the next one asserts it, so an
        // edge-triggered host sees both.
        if self.asserted && self.ready.is_none() {
            self.asserted = false;
            cx.set_irq(self.options.interrupt, false);
        }
        self.step(cx.now());
        if !self.asserted && self.ready.is_some() {
            self.asserted = true;
            cx.set_irq(self.options.interrupt, true);
        }
    }
    fn next_deadline(&self, now: u64) -> Option<u64> {
        if self.refusal.is_some() || self.asserted != self.ready.is_some() {
            return Some(now);
        }
        let input = self.inputs.front().map(|input| input.tick);
        if !self.reporting() {
            return input;
        }
        if self.ready.is_some() {
            return None;
        }
        if self.dirty() {
            return Some(self.ready_at.map_or(now, |at| at + SCAN_NS));
        }
        input
    }
    fn touch_panel(&self) -> Option<&(dyn TouchPanel + 'static)> {
        Some(self)
    }
    fn touch_panel_mut(&mut self) -> Option<&mut (dyn TouchPanel + 'static)> {
        Some(self)
    }
    fn checkpoint(&self) -> Result<Checkpoint, String> {
        Checkpoint::encode(self.name(), self)
    }
    fn validate_checkpoint(&self, saved: &Checkpoint) -> Result<(), String> {
        let state: Self = saved.decode(self.name())?;
        self.validate_state(&state)
    }
    fn restore_checkpoint(&mut self, saved: &Checkpoint) -> Result<(), String> {
        self.validate_checkpoint(saved)?;
        *self = saved.decode(self.name())?;
        Ok(())
    }
    fn save(&self) -> Value {
        serde_json::to_value(self).unwrap()
    }
    fn restore(&mut self, state: &Value) -> Result<(), String> {
        let restored: Self = serde_json::from_value(state.clone()).map_err(|e| e.to_string())?;
        self.validate_state(&restored)?;
        *self = restored;
        Ok(())
    }
}

impl TouchPanel for RegisterTouchPanel {
    fn touch_period(&self) -> Result<u64, String> {
        Ok(SCAN_NS)
    }
    fn admit_touch(&self, now: u64, script: &[ContactInput]) -> Result<(), String> {
        self.admit(now, script).map(|_| ())
    }
    fn touch(&mut self, now: u64, script: &[ContactInput]) -> Result<(), String> {
        self.planned = self.admit(now, script)?;
        self.inputs.extend(script);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
