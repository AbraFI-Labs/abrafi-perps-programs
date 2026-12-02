use super::*;

#[test]
fn band_boundary() {
    // 50 bps of 1,000,000 is 5,000.
    assert!(within_band(1_005_000, 1_000_000, 50));
    assert!(within_band(995_000, 1_000_000, 50));
    assert!(!within_band(1_005_001, 1_000_000, 50));
    assert!(!within_band(994_999, 1_000_000, 50));
    assert!(within_band(7, 7, 0));
    assert!(!within_band(8, 7, 0));
    // No overflow at the extremes.
    assert!(within_band(u64::MAX, u64::MAX, 0));
    assert!(!within_band(u64::MAX, 1, 10_000));
}
