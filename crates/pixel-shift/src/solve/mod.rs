//! Merges pixel-shifted X-Trans RAFs by solving for the picture that explains
//! every photosite of every frame.
//!
//! - Model: raw = gain(frame, color) * (picture blurred by the 1 px aperture
//!   and a small round lens blur) read at the photosite's place.
//! - Solve: least squares with noise weights plus a penalty on squared second
//!   differences, each color by itself, conjugate gradients in tiles.
//! - The picture is solved in units of a smooth "expected size of detail" map,
//!   so one penalty weight fits bright and dark parts without steps.

pub mod auto;
pub mod blur;
pub mod command;
pub mod fft2;
pub mod frames;
pub mod fringes;
pub mod job;
pub mod lens;
pub mod merge;
pub mod places;
pub mod recompress;
pub mod register;
pub mod samples;
pub mod solver;
pub mod tile;
pub mod unsteady;
pub mod warp;
