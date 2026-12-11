//! Small pure layout helpers shared by the dashboard and table views.
//!
//! The core problem both views share: a row of fixed-width columns must
//! fit the panel exactly — never overflowing into overlap, never
//! leaving ragged right edges — while respecting per-column minimums
//! when that is possible.

/// Distribute `available` pixels over columns with the given `desired`
/// and `mins` widths (all slices the same length; missing mins default
/// to 0).
///
/// * If the desired widths fit, they are returned unchanged (extra
///   space is the caller's to use or leave empty).
/// * Otherwise widths shrink proportionally, but columns never go below
///   their minimum while other columns still have slack to give up.
/// * If even the minimums don't fit, everything scales down
///   proportionally so the sum is exactly `available`.
pub fn allocate_column_widths(desired: &[f32], mins: &[f32], available: f32) -> Vec<f32> {
    let n = desired.len();
    if n == 0 {
        return Vec::new();
    }
    if available <= 0.0 {
        return vec![0.0; n];
    }
    let min_at = |i: usize| mins.get(i).copied().unwrap_or(0.0).max(0.0);
    let total: f32 = desired.iter().sum();
    if total <= available || total <= 0.0 {
        return desired.to_vec();
    }

    // Shrink unlocked columns proportionally to their desired widths.
    // Any column that would drop below its minimum gets locked at that
    // minimum and the remaining space is redistributed among the rest,
    // until every column is at or above its minimum (or all locked).
    let mut widths = desired.to_vec();
    let mut locked = vec![false; n];
    for _ in 0..=n {
        let locked_sum: f32 = widths
            .iter()
            .zip(&locked)
            .filter(|(_, is_locked)| **is_locked)
            .map(|(w, _)| *w)
            .sum();
        let unlocked_total: f32 = desired
            .iter()
            .zip(&locked)
            .filter(|(_, is_locked)| !**is_locked)
            .map(|(d, _)| *d)
            .sum();
        if unlocked_total <= 0.0 {
            break;
        }
        let scale = (available - locked_sum).max(0.0) / unlocked_total;
        let mut newly_locked = false;
        for i in 0..n {
            if locked[i] {
                continue;
            }
            let candidate = desired[i] * scale;
            if candidate < min_at(i) {
                widths[i] = min_at(i);
                locked[i] = true;
                newly_locked = true;
            } else {
                widths[i] = candidate;
            }
        }
        if !newly_locked {
            break;
        }
    }

    // If even the locked minimums overflow, scale everything to fit.
    let sum: f32 = widths.iter().sum();
    if sum > available && sum > 0.0 {
        let s = available / sum;
        widths.iter_mut().for_each(|w| *w *= s);
    }
    widths
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sum(widths: &[f32]) -> f32 {
        widths.iter().sum()
    }

    #[test]
    fn fits_unchanged_when_desired_fit() {
        let widths = allocate_column_widths(&[100.0, 200.0], &[50.0, 50.0], 1000.0);
        assert_eq!(widths, vec![100.0, 200.0]);
    }

    #[test]
    fn shrinks_proportionally_to_available() {
        let widths = allocate_column_widths(&[100.0, 100.0], &[0.0, 0.0], 100.0);
        assert!((sum(&widths) - 100.0).abs() < 0.01, "{widths:?}");
        assert!((widths[0] - 50.0).abs() < 0.01);
    }

    #[test]
    fn respects_minimums_when_feasible() {
        // First column insists on 80; the second absorbs the rest.
        let widths = allocate_column_widths(&[100.0, 100.0], &[80.0, 10.0], 100.0);
        assert!((widths[0] - 80.0).abs() < 0.01, "{widths:?}");
        assert!((widths[1] - 20.0).abs() < 0.01, "{widths:?}");
        assert!((sum(&widths) - 100.0).abs() < 0.01);
    }

    #[test]
    fn scales_below_minimums_when_infeasible() {
        let widths = allocate_column_widths(&[50.0, 50.0], &[40.0, 40.0], 60.0);
        assert!((sum(&widths) - 60.0).abs() < 0.01, "{widths:?}");
        assert!(widths.iter().all(|w| *w < 40.0));
    }

    #[test]
    fn empty_and_zero_available() {
        assert!(allocate_column_widths(&[], &[], 100.0).is_empty());
        assert_eq!(
            allocate_column_widths(&[10.0, 20.0], &[], 0.0),
            vec![0.0, 0.0]
        );
    }
}
