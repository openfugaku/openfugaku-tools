//! Checked board wiring for I2C controllers and their declared targets.
use fujimod_emulator_devices::parts::i2c::Registers;
use fujimod_emulator_ip::socionext::i2c::{Controller, Options};
use fujimod_emulator_parts_controls::hid_touch_panel::{self, HidTouchPanel};
use fujimod_emulator_parts_controls::xm5_touch_panel::{self, Xm5TouchPanel};
use fujimod_emulator_parts_io::i2c::{RetainedRegisters, Target, Targets};
use fujimod_emulator_parts_io::{
    lsm6ds_i2c::Lsm6ds, power_controller::FuelGauge, tmd2772::Proximity,
};
use serde::Deserialize;
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wiring {
    interrupt: u32,
    byte_ns: u64,
    #[serde(default)]
    targets: Vec<Connection>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Connection {
    address: u8,
    part: Part,
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum Part {
    FuelGauge,
    RetainedRegisters,
    Tmd2772Proximity {
        interrupt: Option<u32>,
    },
    /// LSM6DS-class accelerometer; `acceleration` is a declared raw sample (x, y, z), default zero.
    #[serde(alias = "lsm6ds-configuration-registers")]
    Lsm6ds {
        #[serde(default)]
        acceleration: [i16; 3],
    },
    /// Touch panel controller with HID over I2C framing and its interrupt line.
    HidTouchPanel(hid_touch_panel::Options),
    /// Experimental X-M5 register-pointer touch target (manifest opt-in only).
    Xm5TouchPanel(xm5_touch_panel::Options),
}

pub fn build(base: u64, size: u64, options: &toml::Table) -> Result<Controller<Targets>, String> {
    if size != 0x1000 {
        return Err("I2C controller window must be 0x1000 bytes".into());
    }
    let wiring: Wiring = toml::Value::Table(options.clone())
        .try_into()
        .map_err(|e| format!("I2C wiring: {e}"))?;
    let mut lines = BTreeSet::from([wiring.interrupt]);
    for connection in &wiring.targets {
        let line = match connection.part {
            Part::Tmd2772Proximity { interrupt } => interrupt,
            Part::HidTouchPanel(options) => Some(options.interrupt),
            Part::Xm5TouchPanel(options) => Some(options.interrupt),
            _ => None,
        };
        if let Some(line) = line
            && (!(32..1020).contains(&line) || !lines.insert(line))
        {
            return Err("I2C target needs a distinct shared interrupt line".into());
        }
    }
    let panels = wiring.targets.iter();
    if panels
        .filter(|connection| {
            matches!(
                connection.part,
                Part::HidTouchPanel(_) | Part::Xm5TouchPanel(_)
            )
        })
        .count()
        > 1
    {
        return Err("an I2C controller carries at most one touch panel".into());
    }
    let targets = wiring
        .targets
        .into_iter()
        .map(|connection| {
            Ok(Target {
                address: connection.address,
                registers: match connection.part {
                    Part::HidTouchPanel(options) => {
                        Box::new(HidTouchPanel::new(options)?) as Box<dyn Registers>
                    }
                    Part::Xm5TouchPanel(options) => Box::new(Xm5TouchPanel::new(options)),
                    Part::FuelGauge => Box::new(FuelGauge::new()),
                    Part::RetainedRegisters => Box::new(RetainedRegisters::default()),
                    Part::Tmd2772Proximity { interrupt: None } => Box::new(Proximity::default()),
                    Part::Tmd2772Proximity {
                        interrupt: Some(line),
                    } => Box::new(Proximity::with_interrupt(line)),
                    Part::Lsm6ds { acceleration } => Box::new(Lsm6ds::new(acceleration)),
                },
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Controller::new(
        Options {
            base,
            irq: wiring.interrupt,
            byte_ns: wiring.byte_ns,
        },
        Targets::new(targets)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(text: &str) -> toml::Table {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn experimental_xm5_panel_is_opt_in_and_has_a_distinct_irq() {
        use fujimod_emulator_devices::Device;
        let wiring = "interrupt = 290\nbyte_ns = 25000\n[[targets]]\naddress = 0x20\npart = { kind = 'xm5-touch-panel', interrupt = 102 }";
        let controller = build(0xff926000, 0x1000, &options(wiring)).unwrap();
        assert!(controller.touch_panel().is_some());
        assert!(build(0xff926000, 0x1000, &options(&wiring.replace("102", "290"))).is_err());
        let duplicate = format!(
            "{wiring}\n[[targets]]\naddress = 0x24\npart = {{ kind = 'hid-touch-panel', interrupt = 103, width = 960, height = 640, rotated = false }}"
        );
        assert!(build(0xff926000, 0x1000, &options(&duplicate)).is_err());
    }

    #[test]
    fn target_interrupt_wiring_admits_only_the_declared_proximity_sample() {
        use fujimod_emulator_devices::Device;

        let wiring = "interrupt = 289\nbyte_ns = 1\n\
            [[targets]]\naddress = 0x39\npart = { kind = 'tmd2772-proximity', interrupt = 122 }";
        let controller = build(0xff925000, 0x1000, &options(wiring)).unwrap();
        let input = controller.proximity_input().unwrap();
        assert!(input.admit_sample(0x39, 1023).is_ok());
        assert!(input.admit_sample(0x36, 1023).is_err());
        assert!(input.admit_sample(0x39, 1024).is_err());
        assert!(build(0xff925000, 0x1000, &options(&wiring.replace("122", "289"))).is_err());
    }

    #[test]
    fn a_wired_touch_panel_takes_scripted_contacts_and_needs_its_interrupt_line() {
        use fujimod_emulator_devices::Device;
        use fujimod_emulator_devices::parts::touch_input::{ContactInput, Phase};

        let wiring = "interrupt = 290\nbyte_ns = 1\n[[targets]]\naddress = 0x24\n\
            part = { kind = 'hid-touch-panel', interrupt = 102, width = 960, height = 640, \
            rotated = true }";
        let mut controller = build(0xff926000, 0x1000, &options(wiring)).unwrap();
        let contact = |x| ContactInput {
            tick: 5,
            contact: 0,
            phase: Phase::Down,
            x,
            y: 0,
        };
        assert_eq!(controller.next_deadline(0), None);
        let panel = controller.touch_panel_mut().unwrap();
        assert!(panel.admit_touch(0, &[contact(960)]).is_err());
        panel.touch(0, &[contact(959)]).unwrap();
        assert_eq!(controller.next_deadline(0), Some(5));
        assert!(
            build(0xff926000, 0x1000, &options(&wiring.replace("102", "290"))).is_err(),
            "the controller's own line"
        );
        assert!(
            build(
                0xff926000,
                0x1000,
                &options(&wiring.replace("interrupt = 102, ", ""))
            )
            .is_err()
        );
        let plain = "interrupt = 290\nbyte_ns = 1";
        assert!(
            build(0xff926000, 0x1000, &options(plain))
                .unwrap()
                .touch_panel()
                .is_none()
        );
    }

    /// A tap read through the controller's registers, with every byte command
    /// completed by its own event and the panel woken only by its deadlines.
    #[test]
    fn a_tap_reaches_the_controller_registers_with_an_interrupt_for_each_report() {
        use fujimod_emulator_devices::parts::touch_input::{ContactInput, Phase};
        use fujimod_emulator_devices::test_host::recording::RecordingHost;
        use fujimod_emulator_devices::{Cx, Device};

        const BASE: u64 = 0xff92_6000;
        const PANEL: u32 = 102;
        const TAP: u64 = 5_000;
        let wiring = "interrupt = 290\nbyte_ns = 10\n[[targets]]\naddress = 0x24\n\
            part = { kind = 'hid-touch-panel', interrupt = 102, width = 960, height = 640, \
            rotated = false }";
        let mut controller = build(BASE, 0x1000, &options(wiring)).unwrap();
        let mut host = RecordingHost::default();
        let settle = |controller: &mut Controller<Targets>, host: &mut RecordingHost| {
            while let Some(at) = controller
                .next_deadline(host.now)
                .filter(|&at| at <= host.now)
            {
                let mut cx = Cx::new(host, 0, 0, 0);
                controller.advance(&mut cx);
                assert_eq!(cx.refusal(), None);
                assert_ne!(controller.next_deadline(host.now), Some(at), "no progress");
            }
        };
        let put = |controller: &mut Controller<Targets>,
                   host: &mut RecordingHost,
                   offset: u64,
                   value: u64| {
            let mut cx = Cx::new(host, 0, 0, 0);
            controller.write(&mut cx, BASE + offset, 1, value);
            assert_eq!(cx.refusal(), None);
            if let Some((_, at, token)) = host.events.pop() {
                host.now = at;
                let mut cx = Cx::new(host, 0, 0, 0);
                controller.event(&mut cx, token);
                assert_eq!(cx.refusal(), None);
            }
            settle(controller, host);
        };
        let read_report = |controller: &mut Controller<Targets>, host: &mut RecordingHost| {
            put(controller, host, 0x10, 0x24 << 1 | 1);
            put(controller, host, 0x04, 0x52);
            let addressed = panel_levels(host);
            let report: Vec<u64> = (0..26)
                .map(|index| {
                    let acknowledge = if index < 25 { 0x08 } else { 0 };
                    put(controller, host, 0x04, 0x52 | acknowledge);
                    controller.read(&mut Cx::new(host, 0, 0, 0), BASE + 0x10, 1)
                })
                .collect();
            assert_eq!(panel_levels(host), addressed, "one report for one read");
            put(controller, host, 0x04, 0x42);
            (addressed, report)
        };
        fn panel_levels(host: &RecordingHost) -> Vec<bool> {
            let panel = host.irqs.iter().filter(|(line, _)| *line == PANEL);
            panel.map(|(_, level)| *level).collect()
        }

        put(&mut controller, &mut host, 0x08, 0x2c);
        let contact = |tick, phase| ContactInput {
            tick,
            contact: 0,
            phase,
            x: 300,
            y: 200,
        };
        let script = [contact(TAP, Phase::Down), contact(TAP + 1, Phase::Up)];
        controller
            .touch_panel_mut()
            .unwrap()
            .touch(0, &script)
            .unwrap();
        assert_eq!(controller.next_deadline(0), Some(TAP));
        host.now = TAP;
        settle(&mut controller, &mut host);
        assert_eq!(panel_levels(&host), [true]);

        let (addressed, down) = read_report(&mut controller, &mut host);
        assert_eq!(addressed, [true, false], "released by the address byte");
        assert_eq!(down[..3], [17, 0, 1]);
        assert_eq!(down[7..13], [0, 0xa0, 0x2c, 1, 200, 0]);
        // The lift waits for the next scan.
        assert_eq!(panel_levels(&host), [true, false]);
        host.now = controller.next_deadline(host.now).unwrap();
        assert_eq!(host.now, TAP + hid_touch_panel::SCAN_NS);
        settle(&mut controller, &mut host);
        let (addressed, up) = read_report(&mut controller, &mut host);
        assert_eq!(addressed, [true, false, true, false]);
        assert_eq!(up[7..13], [0, 0x60, 0x2c, 1, 200, 0]);
        assert_eq!(controller.next_deadline(host.now), None);
    }

    #[test]
    fn declared_targets_take_their_part_kinds_and_unknown_fields_refuse() {
        let wiring = "interrupt = 289\nbyte_ns = 1000000\n\
            [[targets]]\naddress = 0x36\npart = { kind = 'fuel-gauge' }\n\
            [[targets]]\naddress = 0x39\npart = { kind = 'tmd2772-proximity' }\n\
            [[targets]]\naddress = 0x66\npart = { kind = 'retained-registers' }\n\
            [[targets]]\naddress = 0x6a\npart = { kind = 'lsm6ds', acceleration = [1, 2, 3] }\n";
        assert!(build(0xff925000, 0x1000, &options(wiring)).is_ok());
        let catalog_lsm = "interrupt = 289\nbyte_ns = 1\n\
            [[targets]]\naddress = 0x6a\npart = { kind = 'lsm6ds-configuration-registers' }\n";
        let controller = build(0xff925000, 0x1000, &options(catalog_lsm)).unwrap();
        assert!(fujimod_emulator_devices::Device::gravity_input(&controller).is_some());
        assert!(build(0xff925000, 0x2000, &options(wiring)).is_err());
        assert!(
            build(
                0xff926000,
                0x1000,
                &options("interrupt = 290\nbyte_ns = 1000000")
            )
            .is_ok()
        );
        assert!(build(0xff926000, 0x1000, &options("interrupt = 290")).is_err());
        assert!(
            build(
                0xff926000,
                0x1000,
                &options("interrupt = 290\nbyte_ns = 1\n[[targets]]\naddress = 0x6a\npart = { kind = 'accelerometer' }")
            )
            .is_err()
        );
        assert!(
            build(
                0xff926000,
                0x1000,
                &options("interrupt = 290\nbyte_ns = 1\n[[targets]]\naddress = 0x66\npart = { kind = 'retained-registers' }\n[[targets]]\naddress = 0x66\npart = { kind = 'retained-registers' }")
            )
            .is_err()
        );
    }
}
