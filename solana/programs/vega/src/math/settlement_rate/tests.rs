use super::*;
use settlement_rate::guard::classify;

fn code(e: Error) -> u32 {
    match e {
        Error::AnchorError(a) => a.error_code_number,
        Error::ProgramError(p) => panic!("unexpected program error {p:?}"),
    }
}

/// As a path sees them: Valid passes both gates; an Alarm
/// refuses a trading path (8001) and gives the reading to a risk-reducing
/// one (`RateRead::protective` takes `reading.rate`).
#[test]
fn which_paths_run_on_which_reading() {
    let anchor = 1_047_413_367;
    let at_floor = classify(1_036_939_234, anchor, 100).unwrap();
    assert_eq!(require_valid(&at_floor).unwrap(), 1_036_939_234);
    let above = classify(1_100_000_000, anchor, 100).unwrap();
    assert_eq!(require_valid(&above).unwrap(), anchor);
    assert_eq!(above.rate, anchor);
    let below = classify(1_036_939_233, anchor, 100).unwrap();
    assert_eq!(code(require_valid(&below).unwrap_err()), 8001);
    assert_eq!(below.rate, 1_036_939_233);
}

#[test]
fn conversions_map_failures_to_share_conversion() {
    assert_eq!(
        usd_to_shares_ceil(105_000_000, 1_060_000_000).unwrap(),
        99_056_604
    );
    assert_eq!(
        usd_to_shares_floor(105_000_000, 1_060_000_000).unwrap(),
        99_056_603
    );
    assert_eq!(
        shares_to_usd_floor(1_000_000_000, 1_047_413_367).unwrap(),
        1_047_413_367
    );
    assert_eq!(
        shares_to_usd_ceil(476_190_477, 1_050_000_000).unwrap(),
        500_000_001
    );
    assert_eq!(code(usd_to_shares_ceil(1, 0).unwrap_err()), 8002);
    assert_eq!(code(usd_to_shares_floor(u128::MAX, 1).unwrap_err()), 8002);
    assert_eq!(code(shares_to_usd_floor(u128::MAX, 2).unwrap_err()), 8002);
    assert_eq!(code(shares_to_usd_ceil(1, 0).unwrap_err()), 8002);
    assert_eq!(RATE_SCALE, 1_000_000_000);
}
