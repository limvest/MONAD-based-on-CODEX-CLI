//! Fixed studio lighting on the mark's two surfaces, adapted to the terminal's background.

use crate::color::is_light;

/// How one of the mark's halves answers the lights.
struct Surface {
    key: [f64; 3],
    shadow: [f64; 3],
    fill: [f64; 3],
    rim: [f64; 3],
    highlight: [f64; 3],
}

pub(super) struct Lighting {
    background: [f64; 3],
    red: Surface,
    pale: Surface,
}

impl Lighting {
    /// `_fg` is unused: the mark keeps its own two colours on every theme. On a
    /// light background both are darkened so that neither half fades into the page.
    pub(super) fn terminal(_fg: (u8, u8, u8), bg: (u8, u8, u8)) -> Self {
        let background = [bg.0.into(), bg.1.into(), bg.2.into()];
        // Ink on paper: shaded areas thin out toward the page instead of darkening.
        let ink = |key: [f64; 3]| Surface {
            key,
            shadow: std::array::from_fn(|i| background[i] * 0.45 + key[i] * 0.55),
            fill: key,
            rim: key,
            highlight: key,
        };
        if is_light(bg) {
            Self {
                background,
                red: ink([188.0, 22.0, 30.0]),
                pale: ink([128.0, 128.0, 134.0]),
            }
        } else {
            Self {
                background,
                red: Surface {
                    key: [240.0, 45.0, 45.0],
                    shadow: [95.0, 12.0, 24.0],
                    fill: [165.0, 30.0, 40.0],
                    rim: [255.0, 120.0, 105.0],
                    highlight: [255.0, 236.0, 228.0],
                },
                pale: Surface {
                    key: [232.0, 232.0, 236.0],
                    shadow: [78.0, 82.0, 96.0],
                    fill: [140.0, 146.0, 160.0],
                    rim: [240.0, 244.0, 250.0],
                    highlight: [255.0, 255.0, 255.0],
                },
            }
        }
    }

    /// The colour of a point on the red half (`red`) or the pale half, facing `[nx, ny, nz]`.
    pub(super) fn shade(&self, red: bool, [nx, ny, nz]: [f64; 3], depth: f64, grain: f64) -> u32 {
        let surface = if red { &self.red } else { &self.pale };
        let diffuse = (nx * -0.410 + ny * -0.564 + nz * 0.718 + grain)
            .clamp(/*min*/ 0.0, /*max*/ 1.0);
        let bounce = (nx * 0.55 + ny * 0.2 - nz * 0.35).clamp(/*min*/ 0.0, /*max*/ 1.0)
            * (1.0 - diffuse)
            * 0.38;
        let edge = (1.0 - nz.clamp(/*min*/ -1.0, /*max*/ 1.0).abs()).powf(/*n*/ 2.4)
            * (nx * 0.85 - ny * 0.38).clamp(/*min*/ 0.0, /*max*/ 1.0)
            * 0.82;
        let gloss = (nx * -0.220 + ny * -0.302 + nz * 0.928)
            .clamp(/*min*/ 0.0, /*max*/ 1.0)
            .powi(/*n*/ 18)
            * 0.96;
        let base = (1.0 - bounce) * (1.0 - edge) * (1.0 - gloss);
        let gain = (0.90 + depth * 0.18).clamp(/*min*/ 0.68, /*max*/ 1.0);
        let rgb: [u8; 3] = std::array::from_fn(|i| {
            let value = surface.shadow[i] * (1.0 - diffuse) * base
                + surface.key[i] * diffuse * base
                + surface.fill[i] * bounce * (1.0 - edge) * (1.0 - gloss)
                + surface.rim[i] * edge * (1.0 - gloss)
                + surface.highlight[i] * gloss;
            (self.background[i] + (value - self.background[i]) * gain).round() as u8
        });
        u32::from_be_bytes([0, rgb[0], rgb[1], rgb[2]])
    }
}
