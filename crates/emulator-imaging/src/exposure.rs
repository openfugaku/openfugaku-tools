//! The sensor calibration, exposure and aperture that radiometric sensor input reads.
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Calibration {
    pub full_scale: u16,
    pub reference_white: [u16; 3],
    pub saturation_lux_seconds: f64,
    pub color_sample_weights: [u8; 3],
    /// Linear sRGB to white-balanced sensor RGB response, row by row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_matrix: Option<[f64; 9]>,
}
impl Calibration {
    pub fn validate(self) -> Result<Self, String> {
        if self.full_scale == 0
            || self.reference_white.contains(&0)
            || !self.saturation_lux_seconds.is_finite()
            || self.saturation_lux_seconds <= 0.
            || self.color_sample_weights.contains(&0)
            || self
                .response_matrix
                .is_some_and(|matrix| matrix.iter().any(|v| !v.is_finite()))
        {
            return Err("invalid radiometric sensor calibration".into());
        }
        Ok(self)
    }
}
/// ADC response for a declared sRGB input without an optical exposure model.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NormalizedRgb {
    pub full_scale: u16,
    pub reference_white: [u16; 3],
    pub color_sample_weights: [u8; 3],
}

impl NormalizedRgb {
    pub fn validate(self) -> Result<Self, String> {
        if self.full_scale == 0
            || self.reference_white.contains(&0)
            || self.color_sample_weights.contains(&0)
        {
            return Err("invalid normalized RGB sensor response".into());
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Exposure {
    pub seconds: f64,
    pub analog_gain: f64,
}
pub type ExposureHandle = Arc<Mutex<Exposure>>;
impl Exposure {
    /// The exposure that renders a scene at its nominal level ("E_ref"): 1/125 s at unity
    /// analog gain, the aperture not modelled. Scene models scale their signal by
    /// [`Exposure::relative`].
    pub const REFERENCE: Self = Self {
        seconds: 1. / 125.,
        analog_gain: 1.,
    };
    /// This exposure over [`Exposure::REFERENCE`] (seconds x gain), or 1 while either factor is
    /// unset (zero, negative or not finite), so a sensor that has not been programmed yet
    /// renders at the reference level.
    pub fn relative(self) -> f64 {
        let valid = |v: f64| v.is_finite() && v > 0.;
        if !valid(self.seconds) || !valid(self.analog_gain) {
            return 1.;
        }
        (self.seconds * self.analog_gain) / (Self::REFERENCE.seconds * Self::REFERENCE.analog_gain)
    }
}

/// The middle of the exposure of picture line `line`, in lines of the timing generator from the
/// start of the frame's read-out, for an X-Trans CMOS 5 HR `readout` (sensor register 0x01) of
/// `lines` lines a frame with its shutter and front registers.
///
/// X-T5 4.32: the contrast AF places the statistics of an AF area in the lens scan by the time its
/// middle line is exposed: that line's read-out (0x2fbd86c) less half the exposure time [0x44a446c]
/// (0x2fae258). A count of the shutter register is 2 lines, and 4 in the readouts with bit 5: at
/// 1/8000 s the firmware takes 887 us, and 432 - 2 x 142 lines of 6 us (readout 7) or 3156 - 4 x
/// 720 lines of 3.17 us (readout 35) are 888 and 874 us. The front register's value stands for as
/// many lines each, plus 31: the picture (geometry table 0x3381c50) starts at line 467 for 218 in
/// readout 1, at 899 for 217 in readout 35 and at 0 to 2 for 0.
pub fn exposed_line(readout: u8, lines: f64, shutter: f64, front: f64, line: f64) -> f64 {
    let count = if readout & 0x20 == 0 { 2. } else { 4. };
    let front = if front > 0. { count * front + 31. } else { 0. };
    front + line - (lines - count * shutter) / 2.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_exposure_is_one_at_the_reference_and_while_unset() {
        assert_eq!(Exposure::default().relative(), 1.);
        assert_eq!(Exposure::REFERENCE.relative(), 1.);
        let doubled = Exposure {
            seconds: 1. / 125.,
            analog_gain: 2.,
        };
        assert!((doubled.relative() - 2.).abs() < 1e-12);
        let half = Exposure {
            seconds: 1. / 250.,
            analog_gain: 1.,
        };
        assert!((half.relative() - 0.5).abs() < 1e-12);
    }
}
