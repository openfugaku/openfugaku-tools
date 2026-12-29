//! Virtual focus of a mounted interchangeable lens ([`fujimod_emulator_imaging::focus`]) on
//! an exposure: the picture blurs with the distance of the lens's focus motor from the
//! position at which the scene is in focus. The scene's focus and the size of the blur are
//! declared, not measured optics, so the f-number and the field illumination stay out of it.
use super::exposure::ExposedFrame;
use super::optics::Projection;
use fujimod_emulator_devices::parts::optics::FocusMotorHandle;
use fujimod_emulator_imaging::{
    focus::{APS_C_WIDTH_UM, SceneFocus, motor_defocus},
    optics::{Illumination, Spec},
};
use std::sync::Arc;

pub struct LensFocus {
    motor: FocusMotorHandle,
    projection: Arc<Projection>,
}
impl LensFocus {
    pub fn new(motor: FocusMotorHandle) -> Result<Self, String> {
        // The projection supplies its box point spread. `shift_for_circle` inverts its
        // thin-lens law, so the focal length and subject distance cancel.
        let projection = Projection::new(
            Spec {
                focus: "mounted-lens".into(),
                focal_length_mm: 50.,
                subject_distance_mm: 10_000.,
                sensor_width_mm: APS_C_WIDTH_UM / 1000.,
                relative_illumination: Illumination::Uniform,
            },
            Default::default(),
        )?;
        Ok(Self {
            motor,
            projection: Arc::new(projection),
        })
    }
    /// The projection an exposure with a sampled focus is read out through.
    pub fn projection(&self) -> &Arc<Projection> {
        &self.projection
    }
    /// Sample the lens for an exposure taken at board time `now` of a scene in focus at
    /// `scene`. Returns the projection of a defocused picture; without a lens, without a
    /// scene focus and in focus, the exposure and its picture stay as they are.
    pub fn expose(
        &self,
        frame: &mut ExposedFrame,
        now: u64,
        scene: Option<SceneFocus>,
    ) -> Option<&Arc<Projection>> {
        let blur = motor_defocus(self.motor.get()?, now, scene?).blur;
        if blur == 0. {
            return None;
        }
        let diameter = blur * APS_C_WIDTH_UM / 1000.;
        frame.focus_shift_mm = Some(
            self.projection
                .shift_for_circle(diameter, frame.aperture_squared),
        );
        Some(&self.projection)
    }
}
