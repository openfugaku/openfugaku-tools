//! Declared I2C targets by seven-bit address, behind the register-pointer
//! protocol: after a write START, the first byte selects a register (through
//! the part's `select`, which decodes command bits and can apply side effects);
//! later written bytes and read bytes move through consecutive registers. A
//! read START keeps the pointer. Each target keeps its own pointer. A part
//! that is not a register file (`start`, `stop`) sees the transaction bounds
//! and keeps its own position.
//!
//! An address without a declared target is not acknowledged. A register a part
//! does not model refuses.
use fujimod_emulator_devices::parts::i2c::Bus;
use fujimod_emulator_devices::{
    Cx,
    capability::{ProximityInput, TouchPanel},
    checkpoint::Checkpoint,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// A part's registers as the pointer protocol reaches them.
pub trait Registers: Send {
    fn name(&self) -> &'static str;
    /// The register a pointer byte selects, after any device command it encodes.
    fn select(&mut self, byte: u8) -> u8 {
        byte
    }
    fn proximity_input(&self) -> Option<&(dyn ProximityInput + 'static)> {
        None
    }
    fn proximity_input_mut(&mut self) -> Option<&mut (dyn ProximityInput + 'static)> {
        None
    }
    fn touch_panel(&self) -> Option<&(dyn TouchPanel + 'static)> {
        None
    }
    fn touch_panel_mut(&mut self) -> Option<&mut (dyn TouchPanel + 'static)> {
        None
    }
    /// A START or repeated START addressed this part.
    fn start(&mut self, _read: bool) {}
    /// The transaction that addressed this part ended: a STOP, or a repeated
    /// START to another address.
    fn stop(&mut self) {}
    fn update(&mut self, _cx: &mut Cx<'_>, _conversion: bool) {}
    /// The next time `update` has work that no data byte, STOP or scheduled event brings.
    fn next_deadline(&self, _now: u64) -> Option<u64> {
        None
    }
    fn write(&mut self, register: u8, value: u8) -> Result<(), String>;
    fn read(&mut self, register: u8) -> Result<u8, String>;
    fn checkpoint(&self) -> Result<Checkpoint, String> {
        Err(format!(
            "{} has no exact checkpoint implementation",
            self.name()
        ))
    }
    fn validate_checkpoint(&self, _: &Checkpoint) -> Result<(), String> {
        Err(format!(
            "{} has no exact checkpoint implementation",
            self.name()
        ))
    }
    fn restore_checkpoint(&mut self, _: &Checkpoint) -> Result<(), String> {
        Err(format!(
            "{} has no exact checkpoint implementation",
            self.name()
        ))
    }
    fn save(&self) -> Value;
    fn restore(&mut self, state: &Value) -> Result<(), String>;
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pointer {
    register: u8,
    /// A pointer byte arrived since the last write START.
    selected: bool,
}

pub struct Target {
    pub address: u8,
    pub registers: Box<dyn Registers>,
}

pub struct Targets {
    targets: Vec<Target>,
    pointers: Vec<Pointer>,
    active: Option<usize>,
}

impl Targets {
    pub fn new(targets: Vec<Target>) -> Result<Self, String> {
        let mut addresses: Vec<u8> = targets.iter().map(|t| t.address).collect();
        addresses.sort_unstable();
        addresses.dedup();
        if addresses.len() != targets.len() || addresses.iter().any(|a| !(8..=0x77).contains(a)) {
            return Err("I2C targets need distinct seven-bit addresses 0x08..0x77".into());
        }
        Ok(Self {
            pointers: vec![Pointer::default(); targets.len()],
            targets,
            active: None,
        })
    }
    fn addressed(&mut self) -> Result<(&mut Target, &mut Pointer), String> {
        let index = self.active.ok_or("I2C byte without an addressed target")?;
        Ok((&mut self.targets[index], &mut self.pointers[index]))
    }
}

#[derive(Serialize, Deserialize)]
struct Saved {
    active: Option<usize>,
    pointers: Vec<Pointer>,
    addresses: Vec<u8>,
}

impl Targets {
    fn validate_saved(&self, saved: &Checkpoint) -> Result<Saved, String> {
        let state: Saved = saved.decode("i2c-targets")?;
        if state.pointers.len() != self.targets.len()
            || state
                .active
                .is_some_and(|index| index >= self.targets.len())
            || state
                .addresses
                .iter()
                .copied()
                .ne(self.targets.iter().map(|part| part.address))
            || saved.children().len() != self.targets.len()
        {
            return Err("I2C target wiring differs from checkpoint".into());
        }
        for (part, checkpoint) in self.targets.iter().zip(saved.children()) {
            part.registers.validate_checkpoint(checkpoint)?;
        }
        Ok(state)
    }
}
impl Bus for Targets {
    fn start(&mut self, address: u16, read: bool) -> bool {
        let addressed = self
            .targets
            .iter()
            .position(|t| u16::from(t.address) == address);
        if self.active != addressed {
            self.stop();
        }
        self.active = addressed;
        if let Some(index) = addressed {
            if !read {
                self.pointers[index].selected = false;
            }
            self.targets[index].registers.start(read);
        }
        self.active.is_some()
    }
    fn write(&mut self, byte: u8) -> Result<(), String> {
        let (target, pointer) = self.addressed()?;
        if !pointer.selected {
            pointer.register = target.registers.select(byte);
            pointer.selected = true;
            return Ok(());
        }
        target
            .registers
            .write(pointer.register, byte)
            .map_err(|e| format!("I2C target {:#04x}: {e}", target.address))?;
        pointer.register = pointer.register.wrapping_add(1);
        Ok(())
    }
    fn update_targets(&mut self, cx: &mut Cx<'_>, conversion: bool) {
        for target in &mut self.targets {
            target.registers.update(cx, conversion);
        }
    }
    fn proximity_input(&self) -> Option<&(dyn ProximityInput + 'static)> {
        Some(self)
    }
    fn proximity_input_mut(&mut self) -> Option<&mut (dyn ProximityInput + 'static)> {
        Some(self)
    }
    fn read(&mut self) -> Result<u8, String> {
        let (target, pointer) = self.addressed()?;
        let value = target
            .registers
            .read(pointer.register)
            .map_err(|e| format!("I2C target {:#04x}: {e}", target.address))?;
        pointer.register = pointer.register.wrapping_add(1);
        Ok(value)
    }
    fn stop(&mut self) {
        if let Some(index) = self.active.take() {
            self.targets[index].registers.stop();
        }
    }
    fn next_deadline(&self, now: u64) -> Option<u64> {
        self.targets
            .iter()
            .filter_map(|target| target.registers.next_deadline(now))
            .min()
    }
    fn touch_panel(&self) -> Option<&(dyn TouchPanel + 'static)> {
        self.targets
            .iter()
            .find_map(|target| target.registers.touch_panel())
    }
    fn touch_panel_mut(&mut self) -> Option<&mut (dyn TouchPanel + 'static)> {
        self.targets
            .iter_mut()
            .find_map(|target| target.registers.touch_panel_mut())
    }
    fn checkpoint(&self) -> Result<Checkpoint, String> {
        let children = self
            .targets
            .iter()
            .map(|t| t.registers.checkpoint())
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Checkpoint::encode(
            "i2c-targets",
            &Saved {
                active: self.active,
                pointers: self.pointers.clone(),
                addresses: self.targets.iter().map(|part| part.address).collect(),
            },
        )?
        .with_children(children))
    }
    fn validate_checkpoint(&self, saved: &Checkpoint) -> Result<(), String> {
        self.validate_saved(saved).map(|_| ())
    }
    fn restore_checkpoint(&mut self, saved: &Checkpoint) -> Result<(), String> {
        let state = self.validate_saved(saved)?;
        for (part, checkpoint) in self.targets.iter_mut().zip(saved.children()) {
            part.registers.restore_checkpoint(checkpoint)?;
        }
        self.active = state.active;
        self.pointers = state.pointers;
        Ok(())
    }
    fn save(&self) -> Value {
        json!({
            "active": self.active,
            "pointers": self.pointers,
            "targets": self.targets.iter().map(|t| t.registers.save()).collect::<Vec<_>>(),
        })
    }
    fn restore(&mut self, value: &Value) -> Result<(), String> {
        let active: Option<usize> =
            serde_json::from_value(value["active"].clone()).map_err(|e| e.to_string())?;
        let pointers: Vec<Pointer> =
            serde_json::from_value(value["pointers"].clone()).map_err(|e| e.to_string())?;
        let targets = value["targets"]
            .as_array()
            .ok_or("I2C targets checkpoint")?;
        if pointers.len() != self.targets.len()
            || targets.len() != self.targets.len()
            || active.is_some_and(|a| a >= self.targets.len())
        {
            return Err("I2C targets checkpoint does not match the declared targets".into());
        }
        for (target, state) in self.targets.iter_mut().zip(targets) {
            target.registers.restore(state)?;
        }
        self.pointers = pointers;
        self.active = active;
        Ok(())
    }
}

impl ProximityInput for Targets {
    fn admit_sample(&self, address: u8, sample: u16) -> Result<(), String> {
        self.targets
            .iter()
            .find(|target| target.address == address)
            .and_then(|target| target.registers.proximity_input())
            .ok_or_else(|| format!("I2C target {address:#04x} has no external proximity input"))?
            .admit_sample(address, sample)
    }

    fn set_sample(&mut self, cx: &mut Cx<'_>, address: u8, sample: u16) -> Result<(), String> {
        self.targets
            .iter_mut()
            .find(|target| target.address == address)
            .and_then(|target| target.registers.proximity_input_mut())
            .ok_or_else(|| format!("I2C target {address:#04x} has no external proximity input"))?
            .set_sample(cx, address, sample)
    }
}

/// Registers that read back what was written to them. A register never
/// written refuses a read; no reset value or part behavior is implied.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetainedRegisters {
    written: BTreeMap<u8, u8>,
}
impl Registers for RetainedRegisters {
    fn name(&self) -> &'static str {
        "retained-registers"
    }
    fn write(&mut self, register: u8, value: u8) -> Result<(), String> {
        self.written.insert(register, value);
        Ok(())
    }
    fn read(&mut self, register: u8) -> Result<u8, String> {
        self.written
            .get(&register)
            .copied()
            .ok_or_else(|| format!("register {register:#04x} was never written"))
    }
    fujimod_emulator_devices::checkpoint_fields!(written: BTreeMap<u8, u8>);
    fn save(&self) -> Value {
        serde_json::to_value(self).unwrap()
    }
    fn restore(&mut self, state: &Value) -> Result<(), String> {
        *self = serde_json::from_value(state.clone()).map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bus() -> Targets {
        Targets::new(vec![
            Target {
                address: 0x66,
                registers: Box::new(RetainedRegisters::default()),
            },
            Target {
                address: 0x68,
                registers: Box::new(RetainedRegisters::default()),
            },
        ])
        .unwrap()
    }

    #[test]
    fn declared_targets_answer_and_absent_addresses_are_not_acknowledged() {
        let mut bus = bus();
        assert!(!bus.start(0x6a, false));
        assert!(bus.write(0x12).is_err());
        assert!(bus.start(0x66, false));
        for byte in [0x10, 0xaa, 0xbb] {
            bus.write(byte).unwrap();
        }
        bus.stop();
        // Each target keeps its own pointer; a read START keeps it.
        assert!(bus.start(0x68, false));
        bus.write(0x10).unwrap();
        assert!(bus.start(0x66, false));
        bus.write(0x11).unwrap();
        assert!(bus.start(0x66, true));
        assert_eq!(bus.read().unwrap(), 0xbb);
        assert!(bus.read().unwrap_err().contains("never written"));
        assert!(bus.start(0x68, true));
        assert!(bus.read().unwrap_err().contains("0x68"));
    }

    #[test]
    fn a_part_sees_its_transactions_begin_and_end() {
        use std::sync::{Arc, Mutex};

        struct Bounds(Arc<Mutex<Vec<&'static str>>>);
        impl Registers for Bounds {
            fn name(&self) -> &'static str {
                "bounds"
            }
            fn start(&mut self, read: bool) {
                let bound = if read { "read" } else { "write" };
                self.0.lock().unwrap().push(bound);
            }
            fn stop(&mut self) {
                self.0.lock().unwrap().push("end");
            }
            fn write(&mut self, _: u8, _: u8) -> Result<(), String> {
                Ok(())
            }
            fn read(&mut self, _: u8) -> Result<u8, String> {
                Ok(0)
            }
            fn save(&self) -> Value {
                Value::Null
            }
            fn restore(&mut self, _: &Value) -> Result<(), String> {
                Ok(())
            }
        }

        let bounds = Arc::new(Mutex::new(Vec::new()));
        let mut bus = Targets::new(vec![
            Target {
                address: 0x24,
                registers: Box::new(Bounds(bounds.clone())),
            },
            Target {
                address: 0x66,
                registers: Box::new(RetainedRegisters::default()),
            },
        ])
        .unwrap();
        let mut seen = || std::mem::take(&mut *bounds.lock().unwrap());
        // A repeated START to the same address continues its transaction.
        assert!(bus.start(0x24, false));
        assert!(bus.start(0x24, true));
        bus.stop();
        bus.stop();
        assert_eq!(seen(), ["write", "read", "end"]);
        // One to another address, answered or not, ends it.
        for other in [0x66, 0x67] {
            bus.start(0x24, true);
            bus.start(other, false);
            assert_eq!(seen(), ["read", "end"]);
            bus.stop();
            assert!(seen().is_empty());
        }
    }

    #[test]
    fn targets_need_distinct_seven_bit_addresses_and_restore_their_state() {
        let retained = || Box::new(RetainedRegisters::default());
        assert!(
            Targets::new(vec![
                Target {
                    address: 0x66,
                    registers: retained()
                },
                Target {
                    address: 0x66,
                    registers: retained()
                },
            ])
            .is_err()
        );
        assert!(
            Targets::new(vec![Target {
                address: 0x78,
                registers: retained()
            }])
            .is_err()
        );
        let mut bus = bus();
        bus.start(0x66, false);
        bus.write(1).unwrap();
        bus.write(2).unwrap();
        let saved = bus.save();
        let mut other = self::bus();
        other.restore(&saved).unwrap();
        assert!(other.start(0x66, false));
        other.write(1).unwrap();
        other.start(0x66, true);
        assert_eq!(other.read().unwrap(), 2);
    }
}
