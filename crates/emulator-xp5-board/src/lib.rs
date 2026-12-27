//! XP5 board assembly, and boot of a caller-described XP5 board on the emulator.
pub mod board;

/// Measured calibration of a body's card-RAW develop (its catalog record's
/// `picture_calibration` option: level gain and fitted quadratic shading field).
pub use fujimod_emulator_xp5_imaging::imaging::colour::CardRawCalibration;
pub mod boot;
pub mod definition;
pub mod keys;
pub mod ladder_controls;
pub mod ladders;
pub mod panel;
pub mod power_cycle;
pub mod session;
