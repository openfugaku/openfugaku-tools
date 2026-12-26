//! The physical lens wires: focus and aperture as the lens unit drives them,
//! and the focus-axis position its motor reports.
use std::sync::{Arc, Mutex, OnceLock};

/// The lens focus distance the image projection reads.
pub type FocusHandle = Arc<Mutex<f64>>;
/// The lens aperture the exposure reads.
pub type ApertureHandle = Arc<Mutex<f64>>;

/// The focus motor of a mounted interchangeable lens.
pub struct FocusMotor {
    /// The motor position, in lens units, at a board time.
    pub position: Box<dyn Fn(u64) -> f64 + Send + Sync>,
    /// The low and high end of the travel, in lens units.
    pub travel: [f64; 2],
    /// Diameter of the blur circle at a defocus of the whole travel, when the lens gives one.
    pub defocus_circle_um: Option<u32>,
}
/// The focus motor on a lens mount; unset while the mount is empty.
pub type FocusMotorHandle = Arc<OnceLock<FocusMotor>>;

/// The focus-axis motor position.
#[derive(Clone, Default)]
pub struct Position(Arc<Mutex<i64>>);
impl Position {
    pub fn value(&self) -> i64 {
        *self.0.lock().unwrap()
    }
    pub fn publish(&self, value: i64) {
        *self.0.lock().unwrap() = value;
    }
}
