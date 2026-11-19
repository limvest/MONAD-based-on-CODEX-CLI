//! Cached signed distance field of the mark, preserving its groove.

use std::sync::LazyLock;

use super::mark;

pub(super) const GRID: usize = 160;
pub(super) const EXTENT: f64 = 1.08;
pub(super) const STEP: f64 = EXTENT * 2.0 / (GRID - 1) as f64;
// The renderer blends between two fields as it turns. Ours is one mark, so both
// ends of the blend are the same shape and only its bevel breathes.
pub(super) static FIELDS: LazyLock<[Vec<f32>; 2]> = LazyLock::new(|| {
    let field = field();
    [field.clone(), field]
});

/// The signed distance to the mark's edge at every grid point: positive inside.
fn field() -> Vec<f32> {
    let mut inside = vec![false; GRID * GRID];
    for row in 0..GRID {
        let y = row as f64 * STEP - EXTENT;
        for column in 0..GRID {
            let x = column as f64 * STEP - EXTENT;
            inside[row * GRID + column] = mark::contains(x, y);
        }
    }
    let mut distance = vec![GRID as f32; GRID * GRID];
    for row in 1..GRID - 1 {
        for column in 1..GRID - 1 {
            let i = row * GRID + column;
            if [i - 1, i + 1, i - GRID, i + GRID]
                .into_iter()
                .any(|j| inside[i] != inside[j])
            {
                distance[i] = 0.5;
            }
        }
    }
    for reverse in [false, true] {
        for row in 1..GRID - 1 {
            for column in 1..GRID - 1 {
                let i = if reverse {
                    (GRID - 1 - row) * GRID + GRID - 1 - column
                } else {
                    row * GRID + column
                };
                let neighbors = if reverse {
                    [i + 1, i + GRID, i + GRID - 1, i + GRID + 1]
                } else {
                    [i - 1, i - GRID, i - GRID - 1, i - GRID + 1]
                };
                let value = neighbors
                    .into_iter()
                    .zip([1.0, 1.0, std::f64::consts::SQRT_2, std::f64::consts::SQRT_2])
                    .fold(f64::from(distance[i]), |d, (j, step)| {
                        d.min(f64::from(distance[j]) + step)
                    });
                distance[i] = value as f32;
            }
        }
    }
    for (i, distance) in distance.iter_mut().enumerate() {
        *distance = (f64::from(*distance) * STEP * if inside[i] { 1.0 } else { -1.0 }) as f32;
    }
    distance
}
