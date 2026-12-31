//! Merges sets of pixel-shifted X-Trans photos into one picture with twice the
//! width and height, and the pictures of a focus stack into one that is sharp
//! everywhere.
//!
//! - [`solve`] registers the photos of a set and solves for the picture that
//!   explains all of them.
//! - [`stack`] puts pictures with a different focus together.
//! - The rest is the program: [`rafinfo`], [`shifts`], [`findsets`] and
//!   [`stacks`] find the sets among a card's photos and say what is wrong with
//!   an incomplete one; [`merge`] and [`files`] look after room, names and
//!   unfinished files; [`cli`] and [`ask`] talk to people.

pub mod ask;
pub mod cli;
pub mod files;
pub mod findsets;
pub mod merge;
pub mod picture;
pub mod rafinfo;
pub mod shifts;
pub mod solve;
pub mod stack;
pub mod stacks;
pub mod system;
pub mod talk;

/// What went wrong, in a sentence for people.
#[derive(Debug)]
pub struct Problem(pub String);

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for Problem {}

pub type Res<T> = Result<T, Problem>;

/// `Err(Problem(...))` with a format string.
#[macro_export]
macro_rules! problem {
    ($($a:tt)*) => { Err($crate::Problem(format!($($a)*))) };
}
