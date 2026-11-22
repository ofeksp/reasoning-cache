//! The one rule for "a similarity score meets a threshold" (D49 b).
//!
//! Paper §2.1: `load` searches layers for a match and `do` dispatches through the
//! function registry by description similarity; the paper gives no threshold and no
//! rounding rule. D12 (`load`) and D13 (registries) make the thresholds configurable;
//! both compare through [`meets_threshold`], and nothing else compares a score with a
//! threshold.

/// How far below a threshold a cosine score may fall and still count as meeting it
/// (D49 b): `4 × f32::EPSILON` ≈ 4.8e-7.
///
/// Unit vectors whose exact cosine sits on a threshold come out a few f32 ULPs low after
/// rounding (e.g. 0.49999997 for an exact 0.5, 0.99999994 for an exact self-match), so a
/// strict comparison would turn those into misses. The tolerance is far below any
/// meaningful difference in similarity: a score 1e-4 below the threshold still misses.
pub const SCORE_TOLERANCE: f32 = 4.0 * f32::EPSILON;

/// Whether `score` meets the inclusive threshold `min_score`, allowing
/// [`SCORE_TOLERANCE`] for f32 rounding (D49 b; used by D12 `load` and D13 `resolve`).
///
/// A NaN score or threshold never meets it.
///
/// ```
/// use arc_core::meets_threshold;
///
/// assert!(meets_threshold(0.5, 0.5));
/// assert!(meets_threshold(0.499_999_97, 0.5)); // one ULP low
/// assert!(!meets_threshold(0.4999, 0.5));
/// assert!(!meets_threshold(f32::NAN, 0.0));
/// ```
pub fn meets_threshold(score: f32, min_score: f32) -> bool {
    score + SCORE_TOLERANCE >= min_score
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inclusive_with_tolerance() {
        assert!(meets_threshold(0.5, 0.5));
        assert!(meets_threshold(0.6, 0.5));
        assert!(meets_threshold(f32::from_bits(0x3eff_ffff), 0.5));
        assert!(meets_threshold(1.0_f32.next_down(), 1.0));
        // A few ULPs low still hits; well below misses.
        let mut s = 1.0_f32;
        for _ in 0..4 {
            s = s.next_down();
        }
        assert!(meets_threshold(s, 1.0));
        assert!(!meets_threshold(1.0 - 1e-4, 1.0));
        assert!(!meets_threshold(0.5 - 1e-4, 0.5));
        assert!(!meets_threshold(-1.0, -0.9999));
        assert!(meets_threshold(-1.0, -1.0));
    }

    #[test]
    fn exactly_the_tolerance_below_hits() {
        // 0.5 - 2^-21 and its sum with the tolerance are exact in f32, so this pins
        // the comparison as inclusive (`>=`), and one ULP lower misses.
        let edge = 0.5 - SCORE_TOLERANCE;
        assert_eq!(edge + SCORE_TOLERANCE, 0.5);
        assert!(meets_threshold(edge, 0.5));
        assert!(!meets_threshold(edge.next_down(), 0.5));
    }

    #[test]
    fn nan_never_meets() {
        for min in [-1.0, 0.0, 0.5, 1.0] {
            assert!(!meets_threshold(f32::NAN, min));
        }
        for score in [-1.0, 0.0, 1.0] {
            assert!(!meets_threshold(score, f32::NAN));
        }
    }

    const _: () = assert!(SCORE_TOLERANCE > 0.0 && SCORE_TOLERANCE < 1e-6);
}
