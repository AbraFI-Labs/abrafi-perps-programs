use super::*;

const BOUND: StepBound = StepBound {
    max_step_bps: 100, // 1% per window
    step_window_s: 10,
    stale_reset_s: 3_600,
};

#[test]
fn allowance_is_zero_for_zero_inputs() {
    assert_eq!(allowed_step(0, 100, 10, 10), Some(0));
    assert_eq!(allowed_step(1_000_000, 0, 10, 10), Some(0));
}

#[test]
fn allowance_rounds_down() {
    // 99 * 100 / 10_000 = 0.99 -> 0.
    assert_eq!(allowed_step(99, 100, 1, 10), Some(0));
    // 100 * 100 / 10_000 = 1 exactly.
    assert_eq!(allowed_step(100, 100, 1, 10), Some(1));
    // 199 * 100 / 10_000 = 1.99 -> 1.
    assert_eq!(allowed_step(199, 100, 1, 10), Some(1));
}

#[test]
fn allowance_counts_whole_windows_with_a_floor_of_one() {
    // Less than one window still allows one window's step.
    assert_eq!(allowed_step(1_000_000, 100, 0, 10), Some(10_000));
    assert_eq!(allowed_step(1_000_000, 100, 9, 10), Some(10_000));
    assert_eq!(allowed_step(1_000_000, 100, 10, 10), Some(10_000));
    // 19 s is one whole window; 20 s is two.
    assert_eq!(allowed_step(1_000_000, 100, 19, 10), Some(10_000));
    assert_eq!(allowed_step(1_000_000, 100, 20, 10), Some(20_000));
}

#[test]
fn allowance_at_maximum_values() {
    // Largest product that can reach it on chain: elapsed at most u32::MAX.
    let a = allowed_step(u64::MAX, u16::MAX, u64::from(u32::MAX), 1).unwrap();
    assert_eq!(
        a,
        (u64::MAX as u128) * (u16::MAX as u128) * (u32::MAX as u128) / 10_000
    );
}

#[test]
fn allowance_overflow_and_zero_window_are_none() {
    assert_eq!(allowed_step(u64::MAX, u16::MAX, u64::MAX, 1), None);
    assert_eq!(allowed_step(1, 1, 1, 0), None);
}

#[test]
fn exactly_at_the_limit_passes_and_one_unit_over_fails() {
    let stored = 1_000_000;
    for (new, want) in [
        (1_010_000, StepCheck::Within),
        (1_010_001, StepCheck::Exceeded),
        (990_000, StepCheck::Within),
        (989_999, StepCheck::Exceeded),
        (stored, StepCheck::Within),
    ] {
        assert_eq!(check_step(stored, new, 1, BOUND), Some(want), "{new}");
    }
}

#[test]
fn allowance_grows_with_elapsed_windows() {
    assert_eq!(
        check_step(1_000_000, 1_020_000, 19, BOUND),
        Some(StepCheck::Exceeded)
    );
    assert_eq!(
        check_step(1_000_000, 1_020_000, 20, BOUND),
        Some(StepCheck::Within)
    );
    assert_eq!(
        check_step(1_000_000, 1_020_001, 20, BOUND),
        Some(StepCheck::Exceeded)
    );
}

#[test]
fn stale_reset_bypass_is_strict() {
    // Exactly stale_reset_s old: still bounded (360 windows -> 360%).
    assert_eq!(
        check_step(1_000_000, 10_000_000, 3_600, BOUND),
        Some(StepCheck::Exceeded)
    );
    // One second older: bypassed.
    assert_eq!(
        check_step(1_000_000, 10_000_000, 3_601, BOUND),
        Some(StepCheck::StaleReset)
    );
}

#[test]
fn disabled_and_first_publish_are_unbounded() {
    let off = StepBound {
        max_step_bps: 0,
        ..BOUND
    };
    assert_eq!(check_step(1, u64::MAX, 1, off), Some(StepCheck::Disabled));
    assert_eq!(
        check_step(0, u64::MAX, 1, BOUND),
        Some(StepCheck::FirstPublish)
    );
}

#[test]
fn check_at_maximum_values_does_not_overflow() {
    let wide = StepBound {
        max_step_bps: u16::MAX,
        step_window_s: 1,
        stale_reset_s: u32::MAX,
    };
    assert_eq!(
        check_step(u64::MAX, 0, u64::from(u32::MAX), wide),
        Some(StepCheck::Within)
    );
    assert_eq!(
        check_step(u64::MAX, 0, u64::MAX, wide),
        Some(StepCheck::StaleReset)
    );
}

#[test]
fn whole_hours_and_ring_slots() {
    assert!(is_whole_hour(0));
    assert!(is_whole_hour(3_600));
    assert!(is_whole_hour(-3_600));
    assert!(!is_whole_hour(3_599));
    assert!(!is_whole_hour(3_601));
    assert!(!is_whole_hour(-1));
    assert_eq!(premium_slot(0), 0);
    assert_eq!(premium_slot(3_600), 1);
    assert_eq!(premium_slot(47 * 3_600), 47);
    assert_eq!(premium_slot(48 * 3_600), 0);
    assert_eq!(premium_slot(49 * 3_600), 1);
    assert_eq!(premium_slot(-3_600), 47);
    // A realistic timestamp: 2026-11-07 00:00 UTC.
    let h = 1_793_923_200;
    assert_eq!(premium_slot(h), ((h / 3_600) % 48) as usize);
}

#[test]
fn consecutive_publishes_compound() {
    // Each publish is bounded against the last stored value, so two +1% steps
    // one window apart make +2.01% in total, more than a single 2-window +2%.
    let first = 1_010_000; // +1% of 1,000,000
    assert_eq!(
        check_step(1_000_000, first, 10, BOUND),
        Some(StepCheck::Within)
    );
    let second = 1_020_100; // +1% of 1,010,000
    assert_eq!(
        check_step(first, second, 10, BOUND),
        Some(StepCheck::Within)
    );
    // The same total in one publish after the same 20 s is over the bound.
    assert_eq!(
        check_step(1_000_000, second, 20, BOUND),
        Some(StepCheck::Exceeded)
    );
}
