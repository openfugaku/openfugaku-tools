//! Sensor image formation: exposure sampling of scene frames, thin-lens optical
//! projection, the virtual focus of a mounted lens and radiometric rendering
//! through the programmed film.
pub mod exposure;
pub mod lens_focus;
pub mod optics;
mod parallel;
pub mod radiometric;
