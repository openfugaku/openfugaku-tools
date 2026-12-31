//! Two-contact touch panel controller that speaks HID over I2C framing: the
//! host reads the input register by a plain read transaction (no register
//! pointer) and writes commands to the HID command register.
//!
//! **Input reports.** A read returns the latched report from its first byte:
//! a little-endian length that counts itself, the report ID `0x01`, a 16-bit
//! time stamp, the record count in bits 4:0 of byte 5 (bit 5, large object, is
//! never set), a two-bit report counter in bits 7:6 of byte 6, then one
//! ten-byte record per contact: object type 0, then tip (bit 7), event (bits
//! 6:5: 1 touch-down, 2 move, 3 lift-off, 0 unchanged) and contact ID (bits
//! 4:0), then X and Y as little-endian words, then pressure, major, minor and
//! orientation, which read zero. This is the touch report layout Linux's
//! `cyttsp5` driver decodes. A read with no latched report returns the empty
//! report, length zero. Bytes past the report's length read zero. Each report
//! is returned by one read transaction: a read that stops early drops the rest.
//!
//! **Interrupt.** The line is asserted while a report is latched and released
//! when a read transaction addresses the part.
//!
//! **Commands.** The only command modeled is HID SET_POWER (`05 00 state 08`:
//! command register 5, state 0 on or 1 sleep). Asleep, the panel latches no
//! reports and drops a latched one; a contact still held on wake is reported
//! as a touch-down. No command response report is produced. Any other write
//! refuses, including one that a STOP or repeated START cuts short.
//!
//! **Contacts.** Scripted contacts are external inputs in panel coordinates. A
//! report is latched when the contacts differ from what the last report said,
//! no report is latched or being read, and one scan period has passed since
//! the previous report. A scripted touch-down or lift waits until the report
//! of that contact's previous change has been latched, so a reader slower than
//! the script still sees each of them; moves in between coalesce.
//!
//! The scan period (10 ms), the time-stamp unit (100 us of virtual time), the
//! zero padding, the dropped rest of a short read and the sleep behavior are
//! declared model inputs, not measured on a part. The reset input is not
//! modeled: the part is out of reset from the start, awake, and never produces
//! a reset report.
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
const STAMP_NS: u64 = 100_000;
const CONTACTS: usize = 2;
const HEADER_BYTES: usize = 7;
const RECORD_BYTES: usize = 10;
const TOUCH_REPORT_ID: u8 = 0x01;
const COMMAND_REGISTER: [u8; 2] = [0x05, 0x00];
const SET_POWER: u8 = 0x08;
const QUEUE_LIMIT: usize = 4096;

const EVENT_TOUCH_DOWN: u8 = 1;
const EVENT_MOVE: u8 = 2;
const EVENT_LIFT_OFF: u8 = 3;

/// How a body mounts and wires the panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    /// Interrupt line the part drives.
    pub interrupt: u32,
    /// Contact coordinate domain: X in `0..width`, Y in `0..height`.
    pub width: u16,
    pub height: u16,
    /// The panel is mounted turned by 180 degrees: a contact at (x, y) is
    /// reported as (`width` - x, `height` - y).
    pub rotated: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Contact {
    down: bool,
    x: u16,
    y: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Transfer {
    Idle,
    /// Command bytes received since the write START.
    Command(Vec<u8>),
    /// The report a read transaction returns and the next byte's index.
    Report(Vec<u8>, usize),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HidTouchPanel {
    options: Options,
    awake: bool,
    /// The contacts on the panel now.
    contacts: [Contact; CONTACTS],
    /// The contacts as the last latched report described them.
    reported: [Contact; CONTACTS],
    /// Whether each contact is down after the queued script.
    planned: [bool; CONTACTS],
    inputs: VecDeque<ContactInput>,
    latched: Option<Vec<u8>>,
    latched_at: Option<u64>,
    transfer: Transfer,
    asserted: bool,
    counter: u8,
    /// A write the part does not model, refused at the next update.
    refusal: Option<String>,
}

impl HidTouchPanel {
    pub fn new(options: Options) -> Result<Self, String> {
        if options.width == 0 || options.height == 0 {
            return Err("touch panel needs a coordinate domain".into());
        }
        Ok(Self {
            options,
            awake: true,
            contacts: [Contact::default(); CONTACTS],
            reported: [Contact::default(); CONTACTS],
            planned: [false; CONTACTS],
            inputs: VecDeque::new(),
            latched: None,
            latched_at: None,
            transfer: Transfer::Idle,
            asserted: false,
            counter: 0,
            refusal: None,
        })
    }

    fn admit(&self, now: u64, script: &[ContactInput]) -> Result<[bool; CONTACTS], String> {
        if self.inputs.len() + script.len() > QUEUE_LIMIT {
            return Err("touch contact script is full".into());
        }
        let last = self.inputs.back().map_or(now, |e| e.tick.max(now));
        self.plan(self.planned, last, script)
    }

    /// Which contacts are down after `script`, which starts with the contacts in
    /// `planned` down and at time `last` or later.
    fn plan<'a>(
        &self,
        mut planned: [bool; CONTACTS],
        mut last: u64,
        script: impl IntoIterator<Item = &'a ContactInput>,
    ) -> Result<[bool; CONTACTS], String> {
        for e in script {
            if e.tick < last
                || e.contact >= CONTACTS
                || e.x >= self.options.width
                || e.y >= self.options.height
            {
                return Err(format!(
                    "touch needs ordered future ticks, contact 0 or 1 and coordinates inside \
                     {}x{}",
                    self.options.width, self.options.height
                ));
            }
            if (e.phase == Phase::Down) == planned[e.contact] {
                return Err("touch phase conflicts with the scripted contact state".into());
            }
            planned[e.contact] = e.phase != Phase::Up;
            last = e.tick;
        }
        Ok(planned)
    }

    fn dirty(&self) -> bool {
        (0..CONTACTS).any(|i| {
            let (now, before) = (self.contacts[i], self.reported[i]);
            now.down != before.down || now.down && now != before
        })
    }

    /// Apply the scripted inputs that are due, then latch a report if one is owed.
    fn step(&mut self, now: u64) {
        while let Some(input) = self.inputs.front().copied() {
            let contact = &mut self.contacts[input.contact];
            let unreported = contact.down != self.reported[input.contact].down;
            if input.tick > now || self.awake && unreported && input.phase != Phase::Move {
                break;
            }
            *contact = Contact {
                down: input.phase != Phase::Up,
                x: input.x,
                y: input.y,
            };
            self.inputs.pop_front();
        }
        if !self.awake {
            return;
        }
        let due = self.latched_at.is_none_or(|at| at + SCAN_NS <= now);
        if self.latched.is_none() && self.transfer == Transfer::Idle && self.dirty() && due {
            self.latched = Some(self.report(now));
            self.latched_at = Some(now);
            self.reported = self.contacts;
        }
    }

    fn report(&mut self, now: u64) -> Vec<u8> {
        let mut records = Vec::new();
        for (id, (contact, before)) in self.contacts.iter().zip(&self.reported).enumerate() {
            let event = match (before.down, contact.down) {
                (false, false) => continue,
                (false, true) => EVENT_TOUCH_DOWN,
                (true, false) => EVENT_LIFT_OFF,
                (true, true) if contact != before => EVENT_MOVE,
                (true, true) => 0,
            };
            let (x, y) = if self.options.rotated {
                (
                    self.options.width - contact.x,
                    self.options.height - contact.y,
                )
            } else {
                (contact.x, contact.y)
            };
            let mut record = [0u8; RECORD_BYTES];
            record[1] = u8::from(contact.down) << 7 | event << 5 | id as u8;
            record[2..4].copy_from_slice(&x.to_le_bytes());
            record[4..6].copy_from_slice(&y.to_le_bytes());
            records.push(record);
        }
        let length = (HEADER_BYTES + RECORD_BYTES * records.len()) as u16;
        let mut report = Vec::with_capacity(usize::from(length));
        report.extend(length.to_le_bytes());
        report.push(TOUCH_REPORT_ID);
        report.extend(((now / STAMP_NS) as u16).to_le_bytes());
        report.push(records.len() as u8);
        report.push(self.counter << 6);
        self.counter = (self.counter + 1) & 3;
        report.extend(records.iter().flatten());
        report
    }

    fn command(&mut self, bytes: &[u8]) -> Result<(), String> {
        let expected = [COMMAND_REGISTER[0], COMMAND_REGISTER[1], 0, SET_POWER];
        let index = bytes.len() - 1;
        let known = match index {
            2 => bytes[2] <= 1,
            0 | 1 | 3 => bytes[index] == expected[index],
            _ => false,
        };
        if !known {
            return Err(format!(
                "touch panel command {bytes:02x?} is not HID SET_POWER on or sleep"
            ));
        }
        if index == 3 {
            self.awake = bytes[2] == 0;
            if !self.awake {
                self.latched = None;
                self.reported = [Contact::default(); CONTACTS];
            }
        }
        Ok(())
    }

    /// A write transaction ends; one that is not a whole command is refused at
    /// the next update.
    fn end_command(&mut self) {
        if let Transfer::Command(bytes) = &self.transfer
            && bytes.len() < 4
        {
            self.refusal = Some(format!(
                "touch panel write {bytes:02x?} is not a complete HID command"
            ));
        }
        self.transfer = Transfer::Idle;
    }

    fn validate_state(&self, state: &Self) -> Result<(), String> {
        let inside =
            |contact: &Contact| contact.x < self.options.width && contact.y < self.options.height;
        let report = |bytes: &Vec<u8>| bytes.len() <= HEADER_BYTES + CONTACTS * RECORD_BYTES;
        if state.options != self.options
            || !state.contacts.iter().chain(&state.reported).all(inside)
            || state.inputs.len() > QUEUE_LIMIT
            || self.plan(state.contacts.map(|contact| contact.down), 0, &state.inputs)
                != Ok(state.planned)
            || state.counter > 3
            || !state.latched.as_ref().is_none_or(report)
            || !match &state.transfer {
                Transfer::Idle => true,
                Transfer::Command(bytes) => bytes.len() <= 4,
                Transfer::Report(bytes, _) => report(bytes),
            }
            || (!state.awake && state.latched.is_some())
        {
            return Err("invalid touch panel checkpoint".into());
        }
        Ok(())
    }
}

impl Registers for HidTouchPanel {
    fn name(&self) -> &'static str {
        "hid-touch-panel"
    }
    fn start(&mut self, read: bool) {
        self.end_command();
        self.transfer = if read {
            Transfer::Report(self.latched.take().unwrap_or_else(|| vec![0, 0]), 0)
        } else {
            Transfer::Command(Vec::new())
        };
    }
    fn stop(&mut self) {
        self.end_command();
    }
    /// The first byte of a write transaction; it is command data like the rest.
    fn select(&mut self, byte: u8) -> u8 {
        if let Err(reason) = self.write(0, byte) {
            self.refusal = Some(reason);
        }
        0
    }
    fn write(&mut self, _: u8, value: u8) -> Result<(), String> {
        let Transfer::Command(bytes) = &mut self.transfer else {
            return Err("touch panel byte written outside a write transaction".into());
        };
        bytes.push(value);
        let bytes = bytes.clone();
        let result = self.command(&bytes);
        if result.is_err() {
            self.transfer = Transfer::Idle;
        }
        result
    }
    fn read(&mut self, _: u8) -> Result<u8, String> {
        let Transfer::Report(bytes, next) = &mut self.transfer else {
            return Err("touch panel byte read outside a read transaction".into());
        };
        let value = bytes.get(*next).copied().unwrap_or(0);
        *next += 1;
        Ok(value)
    }
    fn update(&mut self, cx: &mut Cx<'_>, _conversion: bool) {
        if let Some(reason) = self.refusal.take() {
            cx.unsupported(reason);
        }
        self.step(cx.now());
        let asserted = self.latched.is_some();
        if asserted != self.asserted {
            self.asserted = asserted;
            cx.set_irq(self.options.interrupt, asserted);
        }
    }
    fn next_deadline(&self, now: u64) -> Option<u64> {
        if self.refusal.is_some() || self.asserted != self.latched.is_some() {
            return Some(now);
        }
        let input = self.inputs.front().map(|input| input.tick);
        if !self.awake {
            return input;
        }
        if self.latched.is_some() || self.transfer != Transfer::Idle {
            return None;
        }
        if self.dirty() {
            return Some(self.latched_at.map_or(now, |at| at + SCAN_NS));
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

impl TouchPanel for HidTouchPanel {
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
mod tests {
    use super::*;
    use fujimod_emulator_devices::test_host::recording::RecordingHost;

    const LINE: u32 = 102;

    fn panel(rotated: bool) -> HidTouchPanel {
        HidTouchPanel::new(Options {
            interrupt: LINE,
            width: 960,
            height: 640,
            rotated,
        })
        .unwrap()
    }
    fn input(tick: u64, contact: usize, phase: Phase, x: u16, y: u16) -> ContactInput {
        ContactInput {
            tick,
            contact,
            phase,
            x,
            y,
        }
    }
    fn update(panel: &mut HidTouchPanel, host: &mut RecordingHost, now: u64) {
        host.now = now;
        panel.update(&mut Cx::new(host, 0, 0, 0), false);
    }
    fn read(panel: &mut HidTouchPanel, host: &mut RecordingHost, bytes: usize) -> Vec<u8> {
        panel.start(true);
        let report = (0..bytes).map(|_| panel.read(0).unwrap()).collect();
        let now = host.now;
        update(panel, host, now);
        panel.stop();
        update(panel, host, now);
        report
    }
    fn command(panel: &mut HidTouchPanel, bytes: &[u8]) -> Result<(), String> {
        panel.start(false);
        panel.select(bytes[0]);
        let result = bytes[1..].iter().try_for_each(|byte| panel.write(1, *byte));
        panel.stop();
        result
    }

    #[test]
    fn a_tap_is_a_touch_down_report_and_a_lift_off_report_with_an_interrupt_each() {
        let mut host = RecordingHost::default();
        let mut panel = panel(false);
        assert_eq!(read(&mut panel, &mut host, 4), [0, 0, 0, 0], "empty report");
        assert_eq!(panel.next_deadline(0), None);
        panel
            .touch(
                1_000,
                &[
                    input(5_000, 0, Phase::Down, 300, 200),
                    input(5_000 + SCAN_NS, 0, Phase::Up, 300, 200),
                ],
            )
            .unwrap();
        assert_eq!(panel.next_deadline(1_000), Some(5_000));
        update(&mut panel, &mut host, 4_999);
        assert!(host.irqs.is_empty());
        update(&mut panel, &mut host, 5_000);
        assert_eq!(host.irqs, [(LINE, true)]);
        assert_eq!(panel.next_deadline(5_000), None, "waits for the reader");

        // The reader takes longer than the tap lasts and still sees both edges.
        host.now = 5_000 + 3 * SCAN_NS;
        let down = read(&mut panel, &mut host, 26);
        assert_eq!(down[..3], [17, 0, 1]);
        assert_eq!(down[5..7], [1, 0]);
        assert_eq!(down[7..13], [0, 0x80 | 1 << 5, 0x2c, 0x01, 200, 0]);
        assert!(down[13..].iter().all(|byte| *byte == 0));
        assert_eq!(
            host.irqs,
            [(LINE, true), (LINE, false), (LINE, true)],
            "the lift is latched once the touch-down has been read"
        );
        let up = read(&mut panel, &mut host, 26);
        assert_eq!(up[5..7], [1, 1 << 6]);
        assert_eq!(up[7..13], [0, 3 << 5, 0x2c, 0x01, 200, 0]);
        assert_eq!(host.irqs.len(), 4);
        assert_eq!(panel.next_deadline(host.now), None);
        assert_eq!(read(&mut panel, &mut host, 2), [0, 0]);
    }

    #[test]
    fn two_contacts_report_by_id_moves_coalesce_and_a_rotated_panel_mirrors_both_axes() {
        let mut host = RecordingHost::default();
        let mut panel = panel(true);
        panel
            .touch(
                0,
                &[
                    input(0, 0, Phase::Down, 0, 0),
                    input(0, 1, Phase::Down, 959, 639),
                    input(1, 1, Phase::Move, 900, 600),
                    input(2, 1, Phase::Move, 800, 500),
                ],
            )
            .unwrap();
        update(&mut panel, &mut host, 0);
        let first = read(&mut panel, &mut host, 27);
        assert_eq!(first[..2], [27, 0]);
        assert_eq!(first[5], 2);
        assert_eq!(first[7..13], [0, 0x80 | 1 << 5, 0xc0, 0x03, 0x80, 0x02]);
        assert_eq!(first[17..23], [0, 0x80 | 1 << 5 | 1, 1, 0, 1, 0]);
        // Both moves fall inside one scan period and arrive as one report.
        assert_eq!(panel.next_deadline(0), Some(1));
        update(&mut panel, &mut host, 2);
        assert_eq!(panel.next_deadline(2), Some(SCAN_NS));
        update(&mut panel, &mut host, SCAN_NS - 1);
        assert_eq!(host.irqs.len(), 2);
        update(&mut panel, &mut host, SCAN_NS);
        let moved = read(&mut panel, &mut host, 27);
        assert_eq!(moved[3..5], [100, 0], "time stamp in 100 us units");
        assert_eq!(moved[8], 0x80, "contact 0 is unchanged");
        assert_eq!(moved[17..23], [0, 0x80 | 2 << 5 | 1, 160, 0, 140, 0]);
    }

    #[test]
    fn sleep_stops_reports_and_a_held_contact_is_a_touch_down_after_wake() {
        let mut host = RecordingHost::default();
        let mut panel = panel(false);
        panel.touch(0, &[input(0, 0, Phase::Down, 10, 20)]).unwrap();
        update(&mut panel, &mut host, 0);
        assert_eq!(host.irqs, [(LINE, true)]);
        command(&mut panel, &[0x05, 0x00, 0x01, 0x08]).unwrap();
        update(&mut panel, &mut host, 1);
        assert_eq!(host.irqs, [(LINE, true), (LINE, false)]);
        assert_eq!(read(&mut panel, &mut host, 2), [0, 0]);
        panel
            .touch(
                1,
                &[
                    input(2, 0, Phase::Up, 10, 20),
                    input(3, 0, Phase::Down, 30, 40),
                ],
            )
            .unwrap();
        update(&mut panel, &mut host, 3);
        assert_eq!(panel.next_deadline(3), None);
        assert_eq!(host.irqs.len(), 2);
        command(&mut panel, &[0x05, 0x00, 0x00, 0x08]).unwrap();
        update(&mut panel, &mut host, SCAN_NS);
        assert_eq!(host.irqs.len(), 3);
        let report = read(&mut panel, &mut host, 17);
        assert_eq!(report[7..13], [0, 0x80 | 1 << 5, 30, 0, 40, 0]);
    }

    #[test]
    fn unmodeled_writes_and_scripts_refuse() {
        let mut host = RecordingHost::default();
        let mut panel = panel(false);
        assert!(command(&mut panel, &[0x05, 0x00, 0x02, 0x08]).is_err());
        assert!(command(&mut panel, &[0x05, 0x00, 0x00, 0x04]).is_err());
        assert!(command(&mut panel, &[0x05, 0x00, 0x00, 0x08, 0x00]).is_err());
        assert!(panel.refusal.is_none());
        // A wrong first byte and a short command have no error path on the
        // bus; the next update refuses them.
        for bytes in [&[0x04u8][..], &[0x05, 0x00]] {
            let _ = command(&mut panel, bytes);
            assert!(panel.refusal.is_some());
            assert_eq!(panel.next_deadline(7), Some(7));
            update(&mut panel, &mut host, 7);
            assert!(panel.refusal.is_none());
        }
        // Selecting a register for a combined read is not modeled either.
        panel.start(false);
        panel.select(0x05);
        panel.write(1, 0x00).unwrap();
        panel.start(true);
        assert!(panel.refusal.take().is_some());
        panel.stop();
        assert!(panel.refusal.is_none(), "a read is not a cut-short command");
        assert!(panel.read(0).is_err());
        assert!(panel.write(0, 0).is_err());

        let down = input(10, 0, Phase::Down, 0, 0);
        assert!(panel.admit_touch(11, &[down]).is_err(), "past tick");
        assert!(
            panel
                .admit_touch(0, &[input(10, 2, Phase::Down, 0, 0)])
                .is_err()
        );
        assert!(
            panel
                .admit_touch(0, &[input(10, 0, Phase::Down, 960, 0)])
                .is_err()
        );
        assert!(
            panel
                .admit_touch(0, &[input(10, 0, Phase::Up, 0, 0)])
                .is_err()
        );
        assert!(panel.admit_touch(0, &[down, down]).is_err());
        assert!(panel.admit_touch(0, &[down]).is_ok());
        assert!(panel.inputs.is_empty(), "admission queues nothing");
        assert!(
            HidTouchPanel::new(Options {
                interrupt: LINE,
                width: 0,
                height: 640,
                rotated: false
            })
            .is_err()
        );
    }

    #[test]
    fn a_checkpoint_restores_the_latched_report_and_the_queued_script() {
        let mut host = RecordingHost::default();
        let mut panel = panel(false);
        panel
            .touch(
                0,
                &[
                    input(0, 0, Phase::Down, 1, 2),
                    input(SCAN_NS, 0, Phase::Up, 1, 2),
                ],
            )
            .unwrap();
        update(&mut panel, &mut host, 0);
        let saved = panel.checkpoint().unwrap();
        let mut restored = self::panel(false);
        restored.restore_checkpoint(&saved).unwrap();
        assert!(self::panel(true).validate_checkpoint(&saved).is_err());
        for (path, value) in [
            ("/inputs/0/x", serde_json::json!(960)),
            ("/inputs/0/contact", serde_json::json!(2)),
            ("/inputs/0/phase", serde_json::json!("Down")),
            ("/planned/0", serde_json::json!(true)),
        ] {
            let mut damaged = panel.save();
            *damaged.pointer_mut(path).unwrap() = value;
            assert!(self::panel(false).restore(&damaged).is_err(), "{path}");
        }
        let mut json = self::panel(false);
        json.restore(&panel.save()).unwrap();
        host.now = SCAN_NS;
        for panel in [&mut panel, &mut restored, &mut json] {
            let mut host = RecordingHost {
                now: SCAN_NS,
                ..Default::default()
            };
            assert_eq!(read(panel, &mut host, 17)[7..9], [0, 0x80 | 1 << 5]);
            assert_eq!(read(panel, &mut host, 17)[7..9], [0, 3 << 5]);
        }
        assert_eq!(panel, restored);
        assert_eq!(panel, json);
    }
}
