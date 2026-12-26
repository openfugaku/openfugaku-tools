//! A sampled color law from sRGB bytes to Y, Cb, Cr, read back by trilinear
//! interpolation: the stand-in for a programmed processor's per-pixel color
//! when evaluating that law at every pixel of every frame would be too slow.
//! The cube is derived from the law alone and is never device state.

/// Spacing of the nodes in sRGB byte steps; 255 is a multiple of it.
const STEP: usize = 5;
/// Nodes per axis, at 0, 5, ..., 255.
const NODES: usize = 255 / STEP + 1;

/// Y, Cb, Cr of the law at every node, `r + NODES * (g + NODES * b)`.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorCube {
    nodes: Vec<[i16; 3]>,
}

impl ColorCube {
    /// The cube of `law`, evaluated at each node (each output clamped to
    /// the i16 range).
    pub fn build(law: impl Fn([u8; 3]) -> [i32; 3]) -> Self {
        let mut nodes = Vec::with_capacity(NODES.pow(3));
        for b in 0..NODES {
            for g in 0..NODES {
                for r in 0..NODES {
                    let rgb = [r, g, b].map(|v| (v * STEP) as u8);
                    nodes.push(law(rgb).map(|v| v.clamp(-32768, 32767) as i16));
                }
            }
        }
        Self { nodes }
    }
    /// The law at `rgb`, interpolated between the eight nodes around it and
    /// rounded; exact at the nodes.
    pub fn sample(&self, rgb: [u8; 3]) -> [i32; 3] {
        let cell = rgb.map(|v| {
            let v = usize::from(v);
            let i = (v / STEP).min(NODES - 2);
            (i, (v - i * STEP) as i32)
        });
        let mut sum = [0i32; 3];
        for corner in 0..8 {
            let mut weight = 1;
            let mut index = 0;
            let mut scale = 1;
            for (axis, &(i, f)) in cell.iter().enumerate() {
                let high = corner >> axis & 1 == 1;
                weight *= if high { f } else { STEP as i32 - f };
                index += (i + usize::from(high)) * scale;
                scale *= NODES;
            }
            if weight != 0 {
                let node = self.nodes[index];
                for (s, v) in sum.iter_mut().zip(node) {
                    *s += weight * i32::from(v);
                }
            }
        }
        let total = (STEP as i32).pow(3);
        sum.map(|s| (s + total / 2).div_euclid(total))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_at_nodes_and_linear_between() {
        let law = |[r, g, b]: [u8; 3]| [i32::from(r), 2 * i32::from(g) - 100, -i32::from(b)];
        let cube = ColorCube::build(law);
        for rgb in [
            [0, 0, 0],
            [255, 255, 255],
            [5, 130, 250],
            [3, 17, 254],
            [255, 1, 128],
        ] {
            assert_eq!(cube.sample(rgb), law(rgb), "{rgb:?}");
        }
    }

    #[test]
    fn interpolates_a_curved_law_within_its_cell() {
        let law = |[r, _, _]: [u8; 3]| [i32::from(r) * i32::from(r) / 255, 0, 0];
        let cube = ColorCube::build(law);
        for r in 0..=255u8 {
            assert!(
                (cube.sample([r, 0, 0])[0] - law([r, 0, 0])[0]).abs() <= 2,
                "{r}"
            );
        }
    }
}
