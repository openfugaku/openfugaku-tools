//! The targets on the wires of one I2C controller, as a controller model sees
//! them: an address byte after a START or repeated START, then bytes written
//! or read until a STOP. Controller register models own timing, interrupts and
//! status; a bus owns which parts answer and what they reply.
use serde_json::Value;

/// Deadline token reserved by controllers that support timed target peripherals.
pub const TARGET_EVENT: u64 = 1 << 63;

/// Targets on the wires of one controller.
pub trait Bus: Send + 'static {
    /// The address byte of a START or repeated START; `false` is a NACK.
    fn start(&mut self, address: u16, read: bool) -> bool;
    /// A byte the controller transmitted to the addressed target. An error is
    /// a write the attached part does not model.
    fn write(&mut self, byte: u8) -> Result<(), String>;
    fn read(&mut self) -> Result<u8, String>;
    fn stop(&mut self);
    /// Advance peripherals with clocks or sideband outputs of their own.
    fn update_targets(&mut self, _cx: &mut crate::Cx<'_>, _conversion: bool) {}
    /// The next time `update_targets` has work that no data byte, STOP or
    /// scheduled target event brings: a scripted external input coming due, or
    /// now when a START changed an output.
    fn next_deadline(&self, _now: u64) -> Option<u64> {
        None
    }
    fn touch_panel(&self) -> Option<&(dyn crate::capability::TouchPanel + 'static)> {
        None
    }
    fn touch_panel_mut(&mut self) -> Option<&mut (dyn crate::capability::TouchPanel + 'static)> {
        None
    }
    fn proximity_input(&self) -> Option<&(dyn crate::capability::ProximityInput + 'static)> {
        None
    }
    fn proximity_input_mut(
        &mut self,
    ) -> Option<&mut (dyn crate::capability::ProximityInput + 'static)> {
        None
    }
    fn gravity_input(&self) -> Option<&(dyn crate::capability::GravityInput + 'static)> {
        None
    }
    fn gravity_input_mut(
        &mut self,
    ) -> Option<&mut (dyn crate::capability::GravityInput + 'static)> {
        None
    }
    fn save(&self) -> Value;
    fn restore(&mut self, value: &Value) -> Result<(), String>;
    /// Complete typed target state; targets without one refuse.
    fn checkpoint(&self) -> Result<crate::checkpoint::Checkpoint, String> {
        Err("I2C bus has no exact checkpoint implementation".into())
    }
    fn validate_checkpoint(&self, _: &crate::checkpoint::Checkpoint) -> Result<(), String> {
        Err("I2C bus has no exact checkpoint implementation".into())
    }
    fn restore_checkpoint(&mut self, _: &crate::checkpoint::Checkpoint) -> Result<(), String> {
        Err("I2C bus has no exact checkpoint implementation".into())
    }
}

/// One target part behind a bus's register-pointer protocol: a pointer byte
/// selects a register, then bytes move through consecutive registers.
pub trait Registers: Send {
    fn name(&self) -> &'static str;
    /// The register a pointer byte selects, after any device command it encodes.
    fn select(&mut self, byte: u8) -> u8 {
        byte
    }
    fn proximity_input(&self) -> Option<&(dyn crate::capability::ProximityInput + 'static)> {
        None
    }
    fn proximity_input_mut(
        &mut self,
    ) -> Option<&mut (dyn crate::capability::ProximityInput + 'static)> {
        None
    }
    fn touch_panel(&self) -> Option<&(dyn crate::capability::TouchPanel + 'static)> {
        None
    }
    fn touch_panel_mut(&mut self) -> Option<&mut (dyn crate::capability::TouchPanel + 'static)> {
        None
    }
    fn gravity_input(&self) -> Option<&(dyn crate::capability::GravityInput + 'static)> {
        None
    }
    fn gravity_input_mut(
        &mut self,
    ) -> Option<&mut (dyn crate::capability::GravityInput + 'static)> {
        None
    }
    /// A START or repeated START addressed this part.
    fn start(&mut self, _read: bool) {}
    /// The transaction that addressed this part ended: a STOP, or a repeated
    /// START to another address.
    fn stop(&mut self) {}
    fn update(&mut self, _cx: &mut crate::Cx<'_>, _conversion: bool) {}
    /// The next time `update` has work that no data byte, STOP or scheduled event brings.
    fn next_deadline(&self, _now: u64) -> Option<u64> {
        None
    }
    fn write(&mut self, register: u8, value: u8) -> Result<(), String>;
    fn read(&mut self, register: u8) -> Result<u8, String>;
    fn checkpoint(&self) -> Result<crate::checkpoint::Checkpoint, String> {
        Err(format!(
            "{} has no exact checkpoint implementation",
            self.name()
        ))
    }
    fn validate_checkpoint(&self, _: &crate::checkpoint::Checkpoint) -> Result<(), String> {
        Err(format!(
            "{} has no exact checkpoint implementation",
            self.name()
        ))
    }
    fn restore_checkpoint(&mut self, _: &crate::checkpoint::Checkpoint) -> Result<(), String> {
        Err(format!(
            "{} has no exact checkpoint implementation",
            self.name()
        ))
    }
    fn save(&self) -> Value;
    fn restore(&mut self, state: &Value) -> Result<(), String>;
}

/// Change one declared register value supplied by an attached I2C part.
///
/// Host input APIs use this to model external register changes; firmware still
/// observes the value only through ordinary I2C reads.
pub trait RegisterInput {
    fn set_register_input(&mut self, address: u16, register: u8, value: u16) -> Result<(), String>;
}
