use super::*;
use proptest::prelude::*;

const PAR: u64 = RATE_SCALE;
const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;
const O: u64 = 1_000_000;

fn settings() -> GuardSettings {
    GuardSettings::DEFAULT
}

#[test]
fn approved_defaults() {
    let s = GuardSettings::DEFAULT;
    assert_eq!(
        (
            s.max_growth_bps_per_year,
            s.max_step_bps,
            s.min_refresh_secs,
            s.max_drop_bps
        ),
        (2_500, 50, 3_600, 100)
    );
    assert!(s.is_valid());
}

/// A setting above 10,000 bps is refused; 0 and 10,000 are accepted.
#[test]
fn settings_bounds() {
    let ok = |g: u16, st: u16, d: u16| {
        GuardSettings {
            max_growth_bps_per_year: g,
            max_step_bps: st,
            min_refresh_secs: 0,
            max_drop_bps: d,
        }
        .is_valid()
    };
    assert!(ok(0, 0, 0));
    assert!(ok(10_000, 10_000, 10_000));
    assert!(!ok(10_001, 0, 0));
    assert!(!ok(0, 10_001, 0));
    assert!(!ok(0, 0, 10_001));
    assert!(GuardSettings {
        min_refresh_secs: u32::MAX,
        ..settings()
    }
    .is_valid());
}

/// No supply, no balance, a reading out of range.
#[test]
fn broken_readings() {
    assert_eq!(read_rate(100, 0, O), Err(Broken::NoSupply));
    assert_eq!(read_rate(0, 0, O), Err(Broken::NoSupply));
    assert_eq!(read_rate(0, 100, O), Err(Broken::NoBalance));
    // Without the offset u64::MAX per share overflows the u64 rate.
    assert_eq!(read_rate(u64::MAX, 1, 0), Err(Broken::OutOfRange));
    // With the offset the same vault reads (u64::MAX + 10^6) / (1 + 10^6).
    assert_eq!(read_rate(u64::MAX, 1, O), Err(Broken::OutOfRange));
    // A reading that floors to 0: one atom against the largest supply.
    assert_eq!(read_rate(1, u64::MAX, O), Err(Broken::OutOfRange));
    // The largest representable reading.
    assert!(read_rate(u64::MAX / 1_000, 1_000_000_000, O).is_ok());
    assert_eq!(classify(PAR, 0, 100), Err(Broken::NoAnchor));
    assert_eq!(classify(0, PAR, 100), Err(Broken::OutOfRange));
}

#[test]
fn the_offset_moves_the_rate_toward_par() {
    // 2 USDaf per share without the offset; with it, (2e6 + 1e6) / (1e6 + 1e6).
    assert_eq!(read_rate(2_000_000, 1_000_000, 0), Ok(2 * PAR));
    assert_eq!(read_rate(2_000_000, 1_000_000, O), Ok(1_500_000_000));
    // Rounded down: (1 + 1e6) / (2 + 1e6).
    assert_eq!(read_rate(1, 2, O), Ok(999_999_000));
}

/// The floor at 1 % of 1.047413367 is 1.036939234.
#[test]
fn floor_valid_and_alarm() {
    let anchor = 1_047_413_367;
    assert_eq!(drop_floor(anchor, 100), 1_036_939_234);
    // Exactly at the floor is Valid, the rate is the reading.
    let r = classify(1_036_939_234, anchor, 100).unwrap();
    assert_eq!(
        (r.state, r.rate, r.floor),
        (RateState::Valid, 1_036_939_234, 1_036_939_234)
    );
    // One unit below is Alarm, the rate is still the reading.
    let r = classify(1_036_939_233, anchor, 100).unwrap();
    assert_eq!((r.state, r.rate), (RateState::Alarm, 1_036_939_233));
    // Above the anchor the rate is the anchor.
    let r = classify(1_155_000_000, anchor, 100).unwrap();
    assert_eq!((r.state, r.rate), (RateState::Valid, anchor));
    // A drop of 0: any reading below the anchor is an Alarm.
    assert_eq!(
        classify(anchor - 1, anchor, 0).unwrap().state,
        RateState::Alarm
    );
    assert_eq!(classify(anchor, anchor, 0).unwrap().state, RateState::Valid);
    // A drop of 100 %: never an Alarm.
    assert_eq!(drop_floor(anchor, 10_000), 0);
    assert_eq!(classify(1, anchor, 10_000).unwrap().state, RateState::Valid);
    // Above 100 % counts as 100 %.
    assert_eq!(drop_floor(anchor, u16::MAX), 0);
    // The floor rounds up: 999 × 0.99 = 989.01 → 990.
    assert_eq!(drop_floor(999, 100), 990);
}

/// Example 10: a 5 % removal (the mainnet cap) is an Alarm; 0.6 % twice
/// is Valid then Alarm, because the floor is measured from the anchor.
#[test]
fn yield_removals() {
    let (vault, supply) = (12_166_067_822_855u64, 11_615_345_146_030u64);
    let anchor = read_rate(vault, supply, O).unwrap();
    let after = |v: u64| classify(read_rate(v, supply, O).unwrap(), anchor, 100).unwrap();
    // Exactly 1 % of the vault removed reads at the floor's edge.
    let one = after(vault - vault / 100);
    assert_eq!(one.state, RateState::Valid);
    assert_eq!((one.read, one.floor), (1_036_939_234, 1_036_939_234));
    let five = after(vault - vault / 20);
    assert_eq!((five.state, five.read), (RateState::Alarm, 995_042_703));
    let v1 = vault - vault * 6 / 1_000;
    assert_eq!(after(v1).state, RateState::Valid);
    // A second 0.6 % removal crosses the floor.
    let v2 = v1 - v1 * 6 / 1_000;
    assert_eq!(after(v2).state, RateState::Alarm);
}

/// Example 8: a +10 % jump is held at the anchor; one hour later the
/// growth cap binds (1.050029965).
#[test]
fn a_jump_is_bounded_by_growth() {
    let anchor = 1_050_000_000;
    let r = refresh(1_155_000_000, anchor, anchor, 0, 0, &settings(), HOUR).unwrap();
    assert_eq!((r.anchor_after, r.anchor_ts_after), (1_050_029_965, HOUR));
    assert_eq!(r.reading.rate, anchor);
}

/// Example 9 and the kept growth clock: after a flat week the next refresh
/// recognises a 0.2 % lump at once (the reading binds).
#[test]
fn a_weekly_lump_is_recognised_after_a_flat_week() {
    let anchor = 1_050_000_000;
    let lump = 1_052_100_000;
    // Hourly refreshes while flat do not move the anchor or its clock.
    let mut last = 0;
    for h in 1..=(7 * 24) {
        let r = refresh(anchor, anchor, anchor, 0, last, &settings(), h * HOUR).unwrap();
        assert_eq!((r.anchor_after, r.anchor_ts_after), (anchor, 0));
        last = h * HOUR;
    }
    let now = last + HOUR;
    let r = refresh(lump, anchor, anchor, 0, last, &settings(), now).unwrap();
    assert_eq!(r.anchor_after, lump);
    // The clock advances only by the allowance used (2,100,000 above
    // 1.05 at 25 %/yr: 252,288 s), from the week-bounded start.
    let start = now - 7 * DAY;
    assert_eq!(r.anchor_ts_after, start + 252_288);
}

/// A growth-bound rise spends exactly the allowance it used: one hour's
/// growth from a one-hour clock leaves the clock at now.
#[test]
fn a_growth_bound_rise_spends_its_whole_allowance() {
    let r = refresh(2 * PAR, PAR, PAR, 0, 0, &settings(), HOUR).unwrap();
    assert_eq!((r.anchor_after, r.anchor_ts_after), (PAR + 28_538, HOUR));
    // A rise bound by the reading spends less and keeps the rest.
    let r = refresh(PAR + 1, PAR, PAR, 0, 0, &settings(), HOUR).unwrap();
    assert_eq!((r.anchor_after, r.anchor_ts_after), (PAR + 1, 1));
}

/// The allowance a flat anchor accumulates is capped at a week: after a
/// year flat, a jump rises by a week of growth, not by the whole step cap.
#[test]
fn the_allowance_is_capped_at_a_week() {
    let r = refresh(
        2 * PAR,
        PAR,
        PAR,
        0,
        365 * DAY - HOUR,
        &settings(),
        365 * DAY,
    )
    .unwrap();
    let week = u128::from(PAR) * 2_500 * u128::from(MAX_GROWTH_CREDIT_SECS)
        / (10_000 * u128::from(YEAR_SECS));
    assert_eq!(u128::from(r.anchor_after), u128::from(PAR) + week);
}

/// The step cap, the growth cap and the reading each bind.
#[test]
fn the_smallest_bound_wins() {
    let s = settings();
    // Step: a week of growth allows 0.48 %, a 0.1 % step binds.
    let small_step = GuardSettings {
        max_step_bps: 10,
        ..s
    };
    let r = refresh(2 * PAR, PAR, PAR, 0, 0, &small_step, 365 * DAY).unwrap();
    assert_eq!(r.anchor_after, 1_001_000_000);
    // Growth: one hour allows 25 % × 1/8760.
    let r = refresh(2 * PAR, PAR, PAR, 0, 0, &s, HOUR).unwrap();
    assert_eq!(r.anchor_after, PAR + 28_538);
    // Reading: a small rise inside both caps.
    let r = refresh(PAR + 1_000, PAR, PAR, 0, 0, &s, 365 * DAY).unwrap();
    assert_eq!(r.anchor_after, PAR + 1_000);
}

/// A reading below the anchor never lowers it; in Alarm it stays too.
#[test]
fn a_refresh_never_lowers() {
    let s = settings();
    let r = refresh(PAR - 1, PAR, PAR, 0, 0, &s, DAY).unwrap();
    assert_eq!(
        (r.anchor_after, r.anchor_ts_after, r.reading.state),
        (PAR, 0, RateState::Valid)
    );
    let r = refresh(PAR / 2, PAR, PAR, 0, 0, &s, DAY).unwrap();
    assert_eq!(
        (r.anchor_after, r.reading.state, r.reading.rate),
        (PAR, RateState::Alarm, PAR / 2)
    );
}

/// A step or growth of 0 freezes the anchor.
#[test]
fn zero_step_or_growth_never_rises() {
    for s in [
        GuardSettings {
            max_step_bps: 0,
            ..settings()
        },
        GuardSettings {
            max_growth_bps_per_year: 0,
            ..settings()
        },
    ] {
        let r = refresh(2 * PAR, PAR, PAR, 0, 0, &s, 365 * DAY).unwrap();
        assert_eq!((r.anchor_after, r.anchor_ts_after), (PAR, 0));
    }
}

/// Too soon, a clock behind either time, an unset anchor.
#[test]
fn refresh_refusals() {
    let s = settings();
    assert_eq!(
        refresh(PAR, PAR, PAR, 0, 0, &s, HOUR - 1),
        Err(RefreshError::TooSoon)
    );
    assert!(refresh(PAR, PAR, PAR, 0, 0, &s, HOUR).is_ok());
    // The interval runs from the last refresh, not from the anchor's move.
    assert_eq!(
        refresh(PAR, PAR, PAR, 0, 10 * HOUR, &s, 11 * HOUR - 1),
        Err(RefreshError::TooSoon)
    );
    assert_eq!(
        refresh(PAR, PAR, PAR, 100, 0, &s, 99),
        Err(RefreshError::ClockBehind)
    );
    assert_eq!(
        refresh(PAR, PAR, PAR, 0, 100, &s, 99),
        Err(RefreshError::ClockBehind)
    );
    assert_eq!(
        refresh(PAR, 0, 0, 0, 0, &s, DAY),
        Err(RefreshError::NoAnchor)
    );
    // A minimum of 0 allows a refresh in the same second, which cannot rise.
    let z = GuardSettings {
        min_refresh_secs: 0,
        ..s
    };
    assert_eq!(
        refresh(2 * PAR, PAR, PAR, 5, 5, &z, 5)
            .unwrap()
            .anchor_after,
        PAR
    );
}

/// Extreme values neither panic nor overflow.
#[test]
fn extremes() {
    let s = GuardSettings {
        max_growth_bps_per_year: 10_000,
        max_step_bps: 10_000,
        min_refresh_secs: 0,
        max_drop_bps: 10_000,
    };
    // The oldest clock gives a week of allowance at 100 %/yr.
    let r = refresh(
        u64::MAX,
        u64::MAX / 2,
        u64::MAX / 2,
        i64::MIN,
        i64::MIN,
        &s,
        i64::MAX,
    )
    .unwrap();
    let a = u128::from(u64::MAX / 2);
    let week = a * 10_000 * u128::from(MAX_GROWTH_CREDIT_SECS) / (10_000 * u128::from(YEAR_SECS));
    assert_eq!(u128::from(r.anchor_after), a + week);
    // The credited week moves the anchor time forward from the oldest clock
    // without overflowing.
    assert!(r.anchor_ts_after > i64::MIN);
    let r = refresh(u64::MAX, u64::MAX, u64::MAX, 0, 0, &s, i64::MAX).unwrap();
    assert_eq!(r.anchor_after, u64::MAX);
    assert_eq!(drop_floor(u64::MAX, 0), u64::MAX);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(5_000))]

    /// Randomized guard: across a random sequence of readings and times the
    /// anchor never falls, never rises above a reading, never rises by more
    /// than the step or the growth since it last moved, and the rate used is
    /// never above the reading nor (when Valid) above the anchor.
    #[test]
    fn prop_guard_sequence(
        start in 1u64..=10 * PAR,
        steps in proptest::collection::vec((0u64..=3 * PAR, 0i64..=3 * DAY), 1..40),
        growth in 0u16..=10_000,
        step in 0u16..=10_000,
        drop in 0u16..=10_000,
        min_refresh in 0u32..=(2 * DAY as u32),
    ) {
        let s = GuardSettings { max_growth_bps_per_year: growth, max_step_bps: step, min_refresh_secs: min_refresh, max_drop_bps: drop };
        let (mut anchor, mut anchor_ts, mut last, mut now) = (start, 0i64, 0i64, 0i64);
        for (read, dt) in steps {
            now += dt;
            let read = read.max(1);
            if let Ok(c) = classify(read, anchor, drop) {
                prop_assert!(c.rate <= c.read);
                if c.state == RateState::Valid { prop_assert!(c.rate <= anchor); prop_assert!(c.read >= c.floor); }
                else { prop_assert!(c.read < c.floor); }
            }
            match refresh(read, anchor, start, anchor_ts, last, &s, now) {
                Ok(r) => {
                    prop_assert!(r.anchor_after >= anchor);
                    if r.anchor_after > anchor {
                        prop_assert!(r.anchor_after <= read);
                        prop_assert_eq!(r.reading.state, RateState::Valid);
                        let step_cap = u128::from(anchor) * u128::from(10_000 + u64::from(step)) / 10_000;
                        prop_assert!(u128::from(r.anchor_after) <= step_cap);
                        let credit = anchor_ts.max(now - MAX_GROWTH_CREDIT_SECS as i64);
                        let grown = u128::from(start) * u128::from(growth) * now.abs_diff(credit) as u128 / (10_000 * u128::from(YEAR_SECS));
                        prop_assert!(u128::from(r.anchor_after) <= u128::from(anchor) + grown);
                        prop_assert!(r.anchor_ts_after > credit && r.anchor_ts_after <= now);
                        // Linear in the base: the whole rise so far is at most the
                        // base's growth over the clock's position, never compounded.
                        let path = u128::from(start) * u128::from(growth) * r.anchor_ts_after as u128 / (10_000 * u128::from(YEAR_SECS));
                        prop_assert!(u128::from(r.anchor_after) <= u128::from(start) + path);
                    } else {
                        prop_assert_eq!(r.anchor_ts_after, anchor_ts);
                    }
                    anchor = r.anchor_after;
                    anchor_ts = r.anchor_ts_after;
                    last = now;
                }
                Err(e) => {
                    prop_assert_eq!(e, RefreshError::TooSoon);
                    prop_assert!(now.abs_diff(last) < u64::from(min_refresh));
                }
            }
        }
    }

    #[test]
    fn prop_read_rate_matches_the_formula(balance in 1u64.., supply in 1u64.., offset in 0u64..=1_000_000_000) {
        let want = (u128::from(balance) + u128::from(offset)) * 1_000_000_000 / (u128::from(supply) + u128::from(offset));
        match read_rate(balance, supply, offset) {
            Ok(r) => prop_assert_eq!(u128::from(r), want),
            Err(e) => { prop_assert_eq!(e, Broken::OutOfRange); prop_assert!(want == 0 || want > u128::from(u64::MAX)); }
        }
    }

    /// Tiny donations refreshed every hour cannot delay a weekly lump: after
    /// 72 hours or more of 1-10 unit rises, a 0.2 % lump is recognised at the
    /// next refresh, exactly as after a flat history.
    #[test]
    fn prop_tiny_rises_do_not_spend_the_allowance(
        hours in 72usize..=168,
        bumps in proptest::collection::vec(1u64..=10, 168),
    ) {
        let s = GuardSettings::DEFAULT;
        let start = 1_050_000_000u64;
        let (mut anchor, mut anchor_ts, mut last) = (start, 0i64, 0i64);
        let mut read = start;
        for (h, bump) in bumps.iter().take(hours).enumerate() {
            read += bump;
            let now = (h as i64 + 1) * HOUR;
            let r = refresh(read, anchor, start, anchor_ts, last, &s, now).unwrap();
            anchor = r.anchor_after;
            anchor_ts = r.anchor_ts_after;
            last = now;
        }
        let lump = anchor + anchor / 500;
        let r = refresh(lump, anchor, start, anchor_ts, last, &s, last + HOUR).unwrap();
        prop_assert_eq!(r.anchor_after, lump);
    }
}

/// A year of hourly refreshes against a reading that is always far above
/// the anchor ends at most 25 % up (the approved yearly growth), not the
/// compounded e^0.25 − 1 ≈ 28.4 %.
#[test]
fn a_year_of_hourly_refreshes_grows_at_most_25_percent() {
    let s = settings();
    let start = PAR;
    let (mut anchor, mut anchor_ts, mut last) = (start, 0i64, 0i64);
    for h in 1..=8_760i64 {
        let now = h * HOUR;
        let r = refresh(u64::MAX / 4, anchor, start, anchor_ts, last, &s, now).unwrap();
        anchor = r.anchor_after;
        anchor_ts = r.anchor_ts_after;
        last = now;
    }
    // 25 % of the start, less at most one unit of rounding per refresh.
    assert!(anchor <= start + start / 4, "{anchor}");
    assert!(anchor >= start + start / 4 - 8_760, "{anchor}");
}
