//! Made-up scenes with a known answer: photographed, solved and compared with
//! the truth.
//!
//! Solving takes about 30 times as long without optimization, so the larger
//! scenes only run with `cargo test --release -p fujimod-pixel-shift`.

mod exposure;
mod lens_colors;
mod photosites;
mod scene;
mod solving;
