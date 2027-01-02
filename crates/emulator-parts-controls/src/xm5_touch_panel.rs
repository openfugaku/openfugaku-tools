//! Experimental X-M5 1.30 touchscreen register protocol.
//!
//! Stock guest probes established a 12-byte report at 0x03, two six-byte
//! records, IRQ 102 and inverted 720x480 logical coordinates. Down (0x00),
//! move (0x80), up (0x40) and unused (0xff) records were decoded by the guest.
//! Scan timing, report consumption and IRQ level are declared emulator choices,
//! not measurements of the physical controller. No hardware reset or power
//! semantics are modeled yet; only the observed zero writes are admitted.
//! Do not wire into the default body catalog before stock runtime validation.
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

pub const SCAN_NS: u64 = 10_000_000;
const CONTACTS: usize = 2;
/// Logical coordinate domain established by the X-M5 guest reports.
pub const WIDTH: u16 = 720;
pub const HEIGHT: u16 = 480;
const FIRST: u8 = 0x03;
const LAST: u8 = 0x0e;
const QUEUE_LIMIT: usize = 4096;
const UNUSED: [u8; 6] = [0xff, 0xff, 0xf0, 0xff, 0, 0];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    pub interrupt: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Contact {
    down: bool,
    x: u16,
    y: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Xm5TouchPanel {
    options: Options,
    contacts: [Contact; CONTACTS],
    planned: [bool; CONTACTS],
    inputs: VecDeque<ContactInput>,
    last_report: [u8; 12],
    waiting: bool,
    asserted: bool,
    next_scan: u64,
    // Consecutive report bytes read in the current read transaction.
    read_count: u8,
}

impl Xm5TouchPanel {
    pub fn new(options: Options) -> Self {
        let mut last_report = [0; 12];
        last_report[..6].copy_from_slice(&UNUSED);
        last_report[6..].copy_from_slice(&UNUSED);
        Self {
            options,
            contacts: [Contact::default(); CONTACTS],
            planned: [false; CONTACTS],
            inputs: VecDeque::new(),
            last_report,
            waiting: false,
            asserted: false,
            next_scan: 0,
            read_count: 0,
        }
    }

    fn plan<'a>(
        mut planned: [bool; CONTACTS],
        mut last: u64,
        script: impl IntoIterator<Item = &'a ContactInput>,
    ) -> Result<[bool; CONTACTS], String> {
        for e in script {
            if e.tick < last || e.contact >= CONTACTS || e.x >= WIDTH || e.y >= HEIGHT {
                return Err(
                    "X-M5 touch needs ordered ticks, contact 0 or 1, and 720x480 coordinates"
                        .into(),
                );
            }
            if (e.phase == Phase::Down) == planned[e.contact] {
                return Err("touch phase conflicts with contact state".into());
            }
            planned[e.contact] = e.phase != Phase::Up;
            last = e.tick;
        }
        Ok(planned)
    }

    fn admit(&self, now: u64, script: &[ContactInput]) -> Result<[bool; CONTACTS], String> {
        if script.len() > QUEUE_LIMIT.saturating_sub(self.inputs.len()) {
            return Err("touch contact script is full".into());
        }
        let last = self.inputs.back().map_or(now, |e| e.tick.max(now));
        Self::plan(self.planned, last, script)
    }

    fn record(id: usize, contact: Contact, phase: Phase) -> [u8; 6] {
        let x = WIDTH - 1 - contact.x;
        let y = HEIGHT - 1 - contact.y;
        let event = match phase {
            Phase::Down => 0x00,
            Phase::Move => 0x80,
            Phase::Up => 0x40,
        };
        [
            event | ((x >> 8) as u8),
            x as u8,
            ((id as u8) << 4) | ((y >> 8) as u8),
            y as u8,
            0,
            0,
        ]
    }

    fn latch(&mut self, now: u64) {
        if self.waiting || now < self.next_scan {
            return;
        }
        let Some(input) = self.inputs.front().copied().filter(|e| e.tick <= now) else {
            return;
        };
        self.inputs.pop_front();
        self.contacts[input.contact] = Contact {
            down: input.phase != Phase::Up,
            x: input.x,
            y: input.y,
        };
        // Serialize one scripted transition per report. Other down contacts
        // retain their coordinates. Never drop a down or up before it is read.
        for (id, contact) in self.contacts.iter().copied().enumerate() {
            let record = if id == input.contact {
                Self::record(id, contact, input.phase)
            } else if contact.down {
                Self::record(id, contact, Phase::Move)
            } else {
                UNUSED
            };
            self.last_report[id * 6..id * 6 + 6].copy_from_slice(&record);
        }
        self.waiting = true;
        self.next_scan = now.saturating_add(SCAN_NS);
        self.read_count = 0;
    }

    fn validate_state(&self, state: &Self) -> Result<(), String> {
        if state.options != self.options
            || state.contacts.iter().any(|c| c.x >= WIDTH || c.y >= HEIGHT)
            || state.inputs.len() > QUEUE_LIMIT
            || Self::plan(state.contacts.map(|c| c.down), 0, &state.inputs) != Ok(state.planned)
            || state.read_count > LAST - FIRST
            || (!state.waiting && state.read_count != 0)
        {
            return Err("invalid X-M5 touch panel checkpoint".into());
        }
        Ok(())
    }
}

impl Registers for Xm5TouchPanel {
    fn name(&self) -> &'static str {
        "xm5-touch-panel"
    }

    fn start(&mut self, _: bool) {
        self.read_count = 0;
    }

    fn stop(&mut self) {
        self.read_count = 0;
    }

    fn write(&mut self, register: u8, value: u8) -> Result<(), String> {
        match (register, value) {
            // These writes were observed after the synthetic interrupt.
            // No inferred reset or sleep action is performed.
            (0x00 | 0xff, 0) => Ok(()),
            _ => Err(format!(
                "unmodeled X-M5 touch write {register:#04x}={value:#04x}"
            )),
        }
    }

    fn read(&mut self, register: u8) -> Result<u8, String> {
        if !(FIRST..=LAST).contains(&register) {
            return Err(format!("unmodeled X-M5 touch register {register:#04x}"));
        }
        let value = self.last_report[usize::from(register - FIRST)];
        if self.waiting {
            if register == FIRST {
                self.read_count = 1;
            } else if register == FIRST + self.read_count && self.read_count != 0 {
                self.read_count += 1;
            } else {
                self.read_count = 0;
            }
            if self.read_count == LAST - FIRST + 1 {
                self.waiting = false;
                self.read_count = 0;
            }
        }
        Ok(value)
    }

    fn update(&mut self, cx: &mut Cx<'_>, _: bool) {
        // Publish the falling edge before another report can raise the line.
        if self.asserted && !self.waiting {
            self.asserted = false;
            // Even a slow reader must leave a distinct virtual edge.
            self.next_scan = self.next_scan.max(cx.now().saturating_add(1));
            cx.set_irq(self.options.interrupt, false);
            return;
        }
        self.latch(cx.now());
        if self.waiting && !self.asserted {
            self.asserted = true;
            cx.set_irq(self.options.interrupt, true);
        }
    }

    fn next_deadline(&self, now: u64) -> Option<u64> {
        if self.asserted != self.waiting {
            return Some(now);
        }
        if self.waiting {
            return None;
        }
        self.inputs
            .front()
            .map(|e| e.tick.max(self.next_scan).max(now))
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
        self.validate_state(&saved.decode(self.name())?)
    }
    fn restore_checkpoint(&mut self, saved: &Checkpoint) -> Result<(), String> {
        self.validate_checkpoint(saved)?;
        *self = saved.decode(self.name())?;
        Ok(())
    }
    fn save(&self) -> Value {
        serde_json::to_value(self).unwrap()
    }
    fn restore(&mut self, value: &Value) -> Result<(), String> {
        let state: Self = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        self.validate_state(&state)?;
        *self = state;
        Ok(())
    }
}

impl TouchPanel for Xm5TouchPanel {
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

    fn panel() -> Xm5TouchPanel {
        Xm5TouchPanel::new(Options { interrupt: 102 })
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

    fn advance(panel: &mut Xm5TouchPanel, host: &mut RecordingHost, now: u64) {
        host.now = now;
        panel.update(&mut Cx::new(host, 0, 0, 0), false);
    }

    fn read(panel: &mut Xm5TouchPanel) -> Vec<u8> {
        panel.start(false);
        assert_eq!(panel.select(FIRST), FIRST);
        panel.start(true);
        let report = (FIRST..=LAST).map(|reg| panel.read(reg).unwrap()).collect();
        panel.stop();
        report
    }

    #[test]
    fn stock_proven_down_move_up_packets_and_separate_irqs() {
        let mut panel = panel();
        let mut host = RecordingHost::default();
        panel
            .touch(
                0,
                &[
                    input(0, 0, Phase::Down, 125, 350),
                    input(1, 0, Phase::Move, 240, 200),
                    input(2, 0, Phase::Up, 240, 200),
                ],
            )
            .unwrap();
        for (n, expected) in [
            [0x02, 0x52, 0x00, 0x81, 0, 0],
            [0x81, 0xdf, 0x01, 0x17, 0, 0],
            [0x41, 0xdf, 0x01, 0x17, 0, 0],
        ]
        .iter()
        .enumerate()
        {
            let now = n as u64 * SCAN_NS;
            assert_eq!(panel.next_deadline(now), Some(now));
            advance(&mut panel, &mut host, now);
            assert_eq!(panel.next_deadline(now), None);
            let report = read(&mut panel);
            assert_eq!(&report[..6], expected);
            assert_eq!(&report[6..], &UNUSED);
            advance(&mut panel, &mut host, now);
        }
        assert_eq!(
            host.irqs,
            [
                (102, true),
                (102, false),
                (102, true),
                (102, false),
                (102, true),
                (102, false)
            ]
        );
        assert_eq!(panel.next_deadline(2 * SCAN_NS), None);
    }

    #[test]
    fn partial_read_does_not_ack_and_checkpoint_preserves_pending_report() {
        let mut panel = panel();
        let mut host = RecordingHost::default();
        panel.touch(0, &[input(0, 0, Phase::Down, 0, 0)]).unwrap();
        advance(&mut panel, &mut host, 0);
        panel.start(true);
        assert_eq!(panel.read(FIRST).unwrap(), 0x02);
        panel.stop();
        advance(&mut panel, &mut host, 1);
        assert_eq!(host.irqs, [(102, true)]);
        let saved = panel.checkpoint().unwrap();
        let mut restored = self::panel();
        restored.restore_checkpoint(&saved).unwrap();
        assert_eq!(panel, restored);
        assert_eq!(&read(&mut restored)[..6], &[0x02, 0xcf, 0x01, 0xdf, 0, 0]);
        advance(&mut restored, &mut host, 2);
        assert_eq!(host.irqs, [(102, true), (102, false)]);
    }

    #[test]
    fn second_contact_keeps_id_and_bounds_are_checked() {
        let mut panel = panel();
        let mut host = RecordingHost::default();
        assert!(
            panel
                .admit_touch(0, &[input(0, 2, Phase::Down, 0, 0)])
                .is_err()
        );
        assert!(
            panel
                .admit_touch(0, &[input(0, 0, Phase::Down, WIDTH, 0)])
                .is_err()
        );
        assert!(
            panel
                .admit_touch(0, &[input(0, 0, Phase::Up, 0, 0)])
                .is_err()
        );
        assert!(
            panel
                .admit_touch(1, &[input(0, 0, Phase::Down, 0, 0)])
                .is_err()
        );
        panel
            .touch(
                0,
                &[
                    input(0, 0, Phase::Down, 620, 80),
                    input(0, 1, Phase::Down, 100, 200),
                ],
            )
            .unwrap();
        advance(&mut panel, &mut host, 0);
        let _ = read(&mut panel);
        advance(&mut panel, &mut host, 0);
        advance(&mut panel, &mut host, SCAN_NS);
        assert_eq!(
            read(&mut panel),
            [0x80, 0x63, 0x01, 0x8f, 0, 0, 0x02, 0x6b, 0x11, 0x17, 0, 0]
        );
        assert!(panel.write(0x00, 0).is_ok());
        assert!(panel.write(0xff, 0).is_ok());
        assert!(panel.write(0xa5, 1).is_err());
        assert!(panel.read(0x02).is_err());
    }
}
