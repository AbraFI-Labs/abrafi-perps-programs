use super::*;

/// The triples are either all there or all left out (then only with
/// positions to leave out); any other count is refused.
#[test]
fn the_market_triples_are_all_there_or_all_left_out() {
    assert_eq!(split_health(3 + 4, 1, 4).unwrap(), (3, false));
    assert_eq!(split_health(4, 1, 4).unwrap(), (0, true));
    assert_eq!(split_health(4, 0, 4).unwrap(), (0, false));
    assert_eq!(split_health(24 + 16, 8, 16).unwrap(), (24, false));
    assert_eq!(split_health(16, 8, 16).unwrap(), (0, true));
    for (len, positions, pairs) in [(5, 1, 4), (3, 1, 4), (6, 1, 4), (0, 0, 2), (2, 1, 0)] {
        assert!(
            split_health(len, positions, pairs).is_err(),
            "{len} {positions} {pairs}"
        );
    }
    assert_eq!(split_health(3, 1, 0).unwrap(), (3, false));
    assert_eq!(split_health(0, 1, 0).unwrap(), (0, true));
}
