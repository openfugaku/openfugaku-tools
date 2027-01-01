//! First-generation EXR image output: the packed 4:2:2 image resizer.
pub mod construct;
pub mod resizer;
pub use resizer::ExrResizer;

#[cfg(test)]
mod tests;
