//! The MONAD mark: a disc split by an S-curve into two interlocking halves, one red
//! and one pale. A narrow groove along the curve keeps the halves apart, so each
//! reads as its own piece once the mark has depth.
//!
//! Coordinates are the mark's own: the disc has radius 1 around the origin and `y`
//! grows downward, as on screen.

/// Half the width of the groove between the two halves. Wide enough to stay open
/// at terminal resolution, where the whole mark is about fifty dots across.
const GROOVE: f64 = 0.055;
/// The S-curve is two half-circles of this radius, one above the centre and one below.
const LOBE: f64 = 0.5;

/// Distance from `(x, y)` to the half of the circle around `(0, center_y)` that lies
/// on the side where `x * side` is positive.
fn half_circle_distance(x: f64, y: f64, center_y: f64, side: f64) -> f64 {
    if x * side >= 0.0 {
        (x.hypot(y - center_y) - LOBE).abs()
    } else {
        // Past the ends of the arc, the nearest point is one of its two ends.
        x.hypot(y - (center_y - LOBE))
            .min(x.hypot(y - (center_y + LOBE)))
    }
}

/// Whether `(x, y)` is on the mark: inside the disc and not in the groove.
pub(super) fn contains(x: f64, y: f64) -> bool {
    // The curve bulges left in the upper half and right in the lower half.
    let curve = half_circle_distance(x, y, -LOBE, -1.0).min(half_circle_distance(x, y, LOBE, 1.0));
    x.hypot(y) <= 1.0 && curve >= GROOVE
}

/// Whether `(x, y)` belongs to the red half: the right side, plus the upper lobe
/// that reaches into the left, minus the lower lobe that the pale half reaches into.
pub(super) fn is_red(x: f64, y: f64) -> bool {
    let upper_lobe = x.hypot(y + LOBE) < LOBE;
    let lower_lobe = x.hypot(y - LOBE) < LOBE;
    upper_lobe || (x > 0.0 && !lower_lobe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_follow_the_logo() {
        // Red: right of centre, and the head that swells into the upper left.
        assert!(is_red(0.6, 0.0));
        assert!(is_red(-0.2, -0.5));
        assert!(is_red(0.5, -0.6));
        // Pale: left of centre, and the head that swells into the lower right.
        assert!(!is_red(-0.6, 0.0));
        assert!(!is_red(0.2, 0.5));
        assert!(!is_red(-0.5, 0.6));
    }

    #[test]
    fn halves_are_equal_and_swap_under_a_half_turn() {
        let samples = (-50..=50).flat_map(|row| (-50..=50).map(move |column| (column, row)));
        let (mut red, mut pale) = (0, 0);
        for (column, row) in samples {
            let (x, y) = (f64::from(column) / 50.0, f64::from(row) / 50.0);
            if !contains(x, y) {
                // The groove and the outside look the same from both sides.
                assert!(!contains(-x, -y));
                continue;
            }
            assert_ne!(is_red(x, y), is_red(-x, -y), "({x}, {y})");
            if is_red(x, y) {
                red += 1;
            } else {
                pale += 1;
            }
        }
        assert_eq!(red, pale);
    }

    #[test]
    fn groove_separates_the_halves_but_not_the_rim() {
        assert!(!contains(0.0, 0.0)); // the curve passes through the centre
        assert!(!contains(-0.5, -0.5)); // leftmost point of the upper lobe
        assert!(!contains(0.5, 0.5)); // rightmost point of the lower lobe
        assert!(contains(0.9, 0.0) && contains(-0.9, 0.0));
        assert!(!contains(1.01, 0.0));
    }
}
