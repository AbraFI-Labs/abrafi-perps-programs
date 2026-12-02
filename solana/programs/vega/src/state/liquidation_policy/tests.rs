use super::*;
use proptest::prelude::*;

fn row(market: Pubkey) -> PolicyMarket {
    PolicyMarket {
        market,
        fee_bps: 100,
        depth_share_bps: 2_500,
        slippage_bps: 250,
        safety_divergence_bps: 250,
        snapshot_price_band_bps: 125,
        round_interval_secs: 10,
        rounds_before_position_adl: 60,
        max_round_notional: 0,
        safety_feed: Pubkey::new_from_array([9; 32]),
        weekly_window_applies: 1,
    }
}

const MM: u16 = 500;
fn oracle() -> Pubkey {
    Pubkey::new_from_array([8; 32])
}

#[test]
fn layout_is_pinned() {
    let mut p = LiquidationPolicy::new(Pubkey::new_unique(), Pubkey::new_unique(), 7);
    for _ in 0..MAX_POLICY_MARKETS {
        p.upsert(row(Pubkey::new_unique())).unwrap();
    }
    // At capacity the serialized policy fills the account exactly.
    let mut data = Vec::new();
    p.try_serialize(&mut data).unwrap();
    assert_eq!(data.len(), LiquidationPolicy::LEN);
    assert_eq!(PolicyMarket::LEN, 91);
    assert_eq!(LiquidationPolicy::LEN, 8 + 153 + 4 + 91 * 64);
}

/// Only a lift of the sale-stage bit stamps `sale_unpaused_ts`: setting it,
/// clearing it while clear, or changing another bit leaves it alone.
#[test]
fn only_a_sale_stage_lift_stamps_the_time() {
    let mut p = LiquidationPolicy::new(Pubkey::default(), Pubkey::default(), 0);
    let other = PAUSE_SALE_STAGE << 1;
    p.set_pause_bits(0, PAUSE_SALE_STAGE, 10);
    assert_eq!(p.sale_unpaused_ts, 0, "cleared while clear");
    p.set_pause_bits(PAUSE_SALE_STAGE | other, 0, 20);
    assert_eq!(
        (p.pause_bits, p.sale_unpaused_ts),
        (PAUSE_SALE_STAGE | other, 0),
        "set"
    );
    p.set_pause_bits(0, other, 30);
    assert_eq!(p.sale_unpaused_ts, 0, "another bit lifted");
    p.set_pause_bits(0, PAUSE_SALE_STAGE, 40);
    assert_eq!(
        (p.pause_bits, p.sale_unpaused_ts),
        (0, 40),
        "the sale stage lifted"
    );
    p.set_pause_bits(PAUSE_SALE_STAGE, PAUSE_SALE_STAGE, 50);
    assert_eq!(
        (p.pause_bits, p.sale_unpaused_ts),
        (0, 40),
        "set and cleared at once: was not paused"
    );
    p.set_pause_bits(PAUSE_SALE_STAGE, 0, 60);
    p.set_pause_bits(PAUSE_SALE_STAGE, PAUSE_SALE_STAGE, 70);
    assert_eq!(
        (p.pause_bits, p.sale_unpaused_ts),
        (0, 70),
        "set and cleared while paused: lifted"
    );
}

/// Only a lift of the reduce-stage bit stamps `reduce_unpaused_ts`, alone
/// or with the sale-stage bit; setting it or lifting another bit does not.
#[test]
fn only_a_reduce_stage_lift_stamps_its_time() {
    let mut p = LiquidationPolicy::new(Pubkey::default(), Pubkey::default(), 0);
    p.set_pause_bits(0, PAUSE_REDUCE, 10);
    assert_eq!(p.reduce_unpaused_ts, 0, "cleared while clear");
    p.set_pause_bits(PAUSE_REDUCE | PAUSE_SALE_STAGE, 0, 20);
    assert_eq!(p.reduce_unpaused_ts, 0, "set");
    p.set_pause_bits(0, PAUSE_SALE_STAGE, 30);
    assert_eq!((p.reduce_unpaused_ts, p.sale_unpaused_ts), (0, 30), "the sale stage lifted");
    p.set_pause_bits(PAUSE_SALE_STAGE, PAUSE_REDUCE | PAUSE_SALE_STAGE, 40);
    assert_eq!(
        (p.pause_bits, p.reduce_unpaused_ts, p.sale_unpaused_ts),
        (0, 40, 30),
        "the reduce stage lifted; the sale stage was clear"
    );
}

/// A row's session: the policy's window and reopen delay when the window
/// applies to it, always open when it does not (crypto liquidates 24/7).
#[test]
fn a_rows_session_follows_its_window_flag() {
    let p = LiquidationPolicy::new(Pubkey::default(), Pubkey::default(), 0);
    // Saturday 12:00 UTC, inside the default window: the Unix epoch was a
    // Thursday, so Monday 00:00 is 3 days before it.
    let saturday = 2 * 86_400 + 12 * 3_600;
    let equity = row(Pubkey::new_unique());
    let crypto = PolicyMarket { weekly_window_applies: 0, ..equity };
    assert_eq!(equity.session(&p, saturday).unwrap(), crate::math::liquidation::Session::Window);
    assert_eq!(crypto.session(&p, saturday).unwrap(), crate::math::liquidation::Session::Open);
    assert_eq!(equity.window(&p), Some((p.weekly_window_start, p.weekly_window_end)));
    assert_eq!(crypto.window(&p), None);
}

#[test]
fn defaults_follow_the_design() {
    let p = LiquidationPolicy::new(Pubkey::default(), Pubkey::default(), 0);
    assert!(!p.enabled);
    assert_eq!(p.target_health_bps, 10_000);
    assert_eq!(p.weekly_window_start, 4 * 86_400 + 21 * 3_600);
    assert_eq!(p.weekly_window_end, 6 * 86_400 + 23 * 3_600);
    assert_eq!(p.reopen_delay_secs, 300);
    assert_eq!(p.escape_after_secs, 604_800);
    assert_eq!(p.begin_part2_max_slots, 2);
    assert_eq!(p.snapshot_max_age_secs, 10);
    assert!(p.repay_from_leftover_on_margin);
    assert!(!p.takeover_enabled);
    assert_eq!(p.event_insurance_share_bps, 0);
    assert_eq!(p.feed_silent_secs, 3_600, "an hour");
    assert_eq!(p.unsold_lots_before_unsellable, 3, "three unsold lots");
    assert_eq!(p.sale_unpaused_ts, 0, "never lifted");
    assert_eq!(p.reduce_unpaused_ts, 0, "never lifted");
    check_global(&p.global(), &[row(Pubkey::new_unique())]).unwrap();
}

fn invalid(r: Result<()>) {
    let e = r.unwrap_err();
    assert_eq!(e, LiquidationError::PolicyValueInvalid.into());
}

#[test]
fn global_bounds() {
    let base = LiquidationPolicy::new(Pubkey::default(), Pubkey::default(), 0).global();
    let rows = [row(Pubkey::new_unique())];
    let cases: Vec<(&str, LiquidationGlobalParams)> = vec![
        (
            "target above the buffer",
            LiquidationGlobalParams {
                target_health_bps: 20_001,
                ..base
            },
        ),
        (
            "target below MM",
            LiquidationGlobalParams {
                target_health_bps: 9_999,
                ..base
            },
        ),
        (
            "target 0",
            LiquidationGlobalParams {
                target_health_bps: 0,
                ..base
            },
        ),
        (
            "close order",
            LiquidationGlobalParams {
                close_order: 2,
                ..base
            },
        ),
        (
            "share",
            LiquidationGlobalParams {
                event_insurance_share_bps: 10_001,
                ..base
            },
        ),
        (
            "start week",
            LiquidationGlobalParams {
                weekly_window_start: SECONDS_PER_WEEK,
                ..base
            },
        ),
        (
            "end week",
            LiquidationGlobalParams {
                weekly_window_end: SECONDS_PER_WEEK,
                ..base
            },
        ),
        (
            "empty",
            LiquidationGlobalParams {
                weekly_window_end: base.weekly_window_start,
                ..base
            },
        ),
        (
            "window > 3 days",
            LiquidationGlobalParams {
                weekly_window_end: (base.weekly_window_start + MAX_WEEKLY_WINDOW_SECS + 1)
                    % SECONDS_PER_WEEK,
                ..base
            },
        ),
        (
            "wrapped long window",
            LiquidationGlobalParams {
                weekly_window_start: 10,
                weekly_window_end: 5,
                ..base
            },
        ),
        (
            "delay",
            LiquidationGlobalParams {
                reopen_delay_secs: 86_401,
                ..base
            },
        ),
        (
            "escape low",
            LiquidationGlobalParams {
                escape_after_secs: 86_399,
                ..base
            },
        ),
        (
            "escape high",
            LiquidationGlobalParams {
                escape_after_secs: MAX_ESCAPE_AFTER_SECS + 1,
                ..base
            },
        ),
        (
            "N 0",
            LiquidationGlobalParams {
                begin_part2_max_slots: 0,
                ..base
            },
        ),
        (
            "N 33",
            LiquidationGlobalParams {
                begin_part2_max_slots: 33,
                ..base
            },
        ),
        (
            "age 0",
            LiquidationGlobalParams {
                snapshot_max_age_secs: 0,
                ..base
            },
        ),
        (
            "age 61",
            LiquidationGlobalParams {
                snapshot_max_age_secs: 61,
                ..base
            },
        ),
        (
            "age > interval",
            LiquidationGlobalParams {
                snapshot_max_age_secs: 11,
                ..base
            },
        ),
        (
            "hold below max age",
            LiquidationGlobalParams {
                max_hold_secs: 9,
                ..base
            },
        ),
        (
            "hold above six ages",
            LiquidationGlobalParams {
                max_hold_secs: 61,
                ..base
            },
        ),
        (
            "default divergence 0",
            LiquidationGlobalParams {
                default_safety_divergence_bps: 0,
                ..base
            },
        ),
        (
            "default divergence 10,000",
            LiquidationGlobalParams {
                default_safety_divergence_bps: 10_000,
                ..base
            },
        ),
        (
            "default band 0",
            LiquidationGlobalParams {
                default_snapshot_price_band_bps: 0,
                ..base
            },
        ),
        (
            "feed silent below an hour",
            LiquidationGlobalParams {
                feed_silent_secs: MIN_FEED_SILENT_SECS - 1,
                ..base
            },
        ),
        (
            "feed silent above a week",
            LiquidationGlobalParams {
                feed_silent_secs: MAX_FEED_SILENT_SECS + 1,
                ..base
            },
        ),
        (
            "unsold lots 0",
            LiquidationGlobalParams {
                unsold_lots_before_unsellable: 0,
                ..base
            },
        ),
        (
            "unsold lots above the maximum",
            LiquidationGlobalParams {
                unsold_lots_before_unsellable: MAX_UNSOLD_LOTS_BEFORE_UNSELLABLE + 1,
                ..base
            },
        ),
    ];
    for (label, g) in cases {
        assert!(check_global(&g, &rows).is_err(), "{label}");
        invalid(check_global(&g, &rows));
    }
    // Boundaries that pass.
    for g in [
        LiquidationGlobalParams {
            target_health_bps: 10_000,
            ..base
        },
        LiquidationGlobalParams {
            target_health_bps: 20_000,
            ..base
        },
        LiquidationGlobalParams {
            escape_after_secs: 0,
            ..base
        },
        LiquidationGlobalParams {
            escape_after_secs: 86_400,
            ..base
        },
        LiquidationGlobalParams {
            escape_after_secs: MAX_ESCAPE_AFTER_SECS,
            ..base
        },
        LiquidationGlobalParams {
            begin_part2_max_slots: 32,
            ..base
        },
        LiquidationGlobalParams {
            reopen_delay_secs: 86_400,
            ..base
        },
        LiquidationGlobalParams {
            weekly_window_end: (base.weekly_window_start + MAX_WEEKLY_WINDOW_SECS)
                % SECONDS_PER_WEEK,
            ..base
        },
        LiquidationGlobalParams {
            weekly_window_start: SECONDS_PER_WEEK - 10,
            weekly_window_end: 10,
            ..base
        },
        LiquidationGlobalParams {
            feed_silent_secs: MAX_FEED_SILENT_SECS,
            ..base
        },
    ] {
        check_global(&g, &rows).unwrap();
    }
    // Window ends near the top of u32 are refused, never overflow.
    for (start, end) in [(0, u32::MAX), (u32::MAX, 0), (u32::MAX, u32::MAX - 1)] {
        invalid(check_global(
            &LiquidationGlobalParams {
                weekly_window_start: start,
                weekly_window_end: end,
                ..base
            },
            &rows,
        ));
    }
    check_global(
        &LiquidationGlobalParams {
            max_hold_secs: 10,
            ..base
        },
        &rows,
    )
    .unwrap();
    check_global(
        &LiquidationGlobalParams {
            max_hold_secs: 60,
            ..base
        },
        &rows,
    )
    .unwrap();
    // An age of 60 needs every round interval at least 60.
    let slow = [PolicyMarket {
        round_interval_secs: 60,
        ..row(Pubkey::new_unique())
    }];
    check_global(
        &LiquidationGlobalParams {
            snapshot_max_age_secs: 60,
            max_hold_secs: 60,
            ..base
        },
        &slow,
    )
    .unwrap();
}

#[test]
fn market_bounds() {
    let r = row(Pubkey::new_unique());
    check_market(&r, MM, &oracle(), 60, 10).unwrap();
    let cases = [
        ("fee = MM", PolicyMarket { fee_bps: MM, ..r }),
        ("window flag 2", PolicyMarket { weekly_window_applies: 2, ..r }),
        ("window flag 255", PolicyMarket { weekly_window_applies: 255, ..r }),
        (
            "depth 0",
            PolicyMarket {
                depth_share_bps: 0,
                ..r
            },
        ),
        (
            "depth 10,001",
            PolicyMarket {
                depth_share_bps: 10_001,
                ..r
            },
        ),
        (
            "slippage 0",
            PolicyMarket {
                slippage_bps: 0,
                ..r
            },
        ),
        (
            "slippage = MM",
            PolicyMarket {
                slippage_bps: MM,
                ..r
            },
        ),
        (
            "divergence 0",
            PolicyMarket {
                safety_divergence_bps: 0,
                ..r
            },
        ),
        (
            "divergence = MM",
            PolicyMarket {
                safety_divergence_bps: MM,
                ..r
            },
        ),
        (
            "band 0",
            PolicyMarket {
                snapshot_price_band_bps: 0,
                ..r
            },
        ),
        (
            "band > MM",
            PolicyMarket {
                snapshot_price_band_bps: MM + 1,
                ..r
            },
        ),
        (
            "interval < age",
            PolicyMarket {
                round_interval_secs: 9,
                ..r
            },
        ),
        (
            "interval > hour",
            PolicyMarket {
                round_interval_secs: 3_601,
                ..r
            },
        ),
        (
            "rounds 0",
            PolicyMarket {
                rounds_before_position_adl: 0,
                ..r
            },
        ),
        (
            "ADL wait > day",
            PolicyMarket {
                rounds_before_position_adl: 8_641,
                ..r
            },
        ),
        (
            "rounds overflow",
            PolicyMarket {
                rounds_before_position_adl: u32::MAX,
                round_interval_secs: 3_600,
                ..r
            },
        ),
        (
            "tiny notional cap",
            PolicyMarket {
                max_round_notional: MIN_MAX_ROUND_NOTIONAL - 1,
                ..r
            },
        ),
        (
            "no safety feed",
            PolicyMarket {
                safety_feed: Pubkey::default(),
                ..r
            },
        ),
        (
            "safety = mark feed",
            PolicyMarket {
                safety_feed: oracle(),
                ..r
            },
        ),
        (
            "safety = market",
            PolicyMarket {
                safety_feed: r.market,
                ..r
            },
        ),
        (
            "no market",
            PolicyMarket {
                market: Pubkey::default(),
                ..r
            },
        ),
    ];
    for (label, bad) in cases {
        assert!(
            check_market(&bad, MM, &oracle(), 60, 10).is_err(),
            "{label}"
        );
    }
    invalid(check_market(&r, 0, &oracle(), 60, 10));
    // The max age may not exceed the market's own oracle staleness.
    check_market(&r, MM, &oracle(), 10, 10).unwrap();
    invalid(check_market(&r, MM, &oracle(), 9, 10));
    // Boundaries that pass.
    for ok in [
        PolicyMarket {
            fee_bps: MM - 1,
            ..r
        },
        PolicyMarket { fee_bps: 0, ..r },
        PolicyMarket {
            depth_share_bps: 10_000,
            ..r
        },
        PolicyMarket {
            snapshot_price_band_bps: MM,
            ..r
        },
        PolicyMarket {
            round_interval_secs: 3_600,
            rounds_before_position_adl: 24,
            ..r
        },
        PolicyMarket {
            rounds_before_position_adl: 8_640,
            ..r
        },
        PolicyMarket {
            max_round_notional: MIN_MAX_ROUND_NOTIONAL,
            ..r
        },
        PolicyMarket {
            weekly_window_applies: 0,
            ..r
        },
    ] {
        check_market(&ok, MM, &oracle(), 60, 10).unwrap();
    }
}

#[test]
fn market_rows_capped_at_64_and_removal_keeps_order() {
    let mut p = LiquidationPolicy::new(Pubkey::default(), Pubkey::default(), 0);
    let keys: Vec<Pubkey> = (0..65).map(|_| Pubkey::new_unique()).collect();
    for k in &keys[..64] {
        p.upsert(row(*k)).unwrap();
    }
    invalid(p.upsert(row(keys[64])));
    // An update of a listed row needs no free slot.
    p.upsert(PolicyMarket {
        fee_bps: 1,
        ..row(keys[5])
    })
    .unwrap();
    assert_eq!(p.row(&keys[5]).unwrap().fee_bps, 1);
    p.remove(&keys[0]).unwrap();
    assert_eq!(p.markets.len(), 63);
    assert_eq!(p.rows()[0].market, keys[1]);
    assert_eq!(p.rows()[62].market, keys[63]);
    assert_eq!(
        p.remove(&keys[64]).unwrap_err(),
        LiquidationError::MarketNotInPolicy.into()
    );
}

#[test]
fn enabled_policy_keeps_a_market() {
    let mut p = LiquidationPolicy::new(Pubkey::default(), Pubkey::default(), 0);
    let (a, b) = (Pubkey::new_unique(), Pubkey::new_unique());
    p.upsert(row(a)).unwrap();
    p.upsert(row(b)).unwrap();
    p.enabled = true;
    p.remove(&a).unwrap();
    invalid(p.remove(&b));
    p.enabled = false;
    p.remove(&b).unwrap();
    assert!(p.markets.is_empty());
}

#[test]
fn revision_never_wraps() {
    let mut p = LiquidationPolicy::new(Pubkey::default(), Pubkey::default(), 0);
    p.bump_revision().unwrap();
    assert_eq!(p.revision, 1);
    p.revision = u64::MAX;
    assert!(p.bump_revision().is_err());
}

proptest! {
    /// A global setting that passes the bounds always leaves an open
    /// session each week (liquidation can never be closed for good).
    #[test]
    fn accepted_windows_leave_time_open(start in 0u32..SECONDS_PER_WEEK, len in 1u32..SECONDS_PER_WEEK, delay in 0u32..=90_000) {
        let base = LiquidationPolicy::new(Pubkey::default(), Pubkey::default(), 0).global();
        let g = LiquidationGlobalParams {
            weekly_window_start: start,
            weekly_window_end: (start + len) % SECONDS_PER_WEEK,
            reopen_delay_secs: delay,
            ..base
        };
        if check_global(&g, &[]).is_ok() {
            let open = (0..SECONDS_PER_WEEK as i64).step_by(3_600).any(|t| {
                crate::math::liquidation::weekly_session(t, g.weekly_window_start, g.weekly_window_end, g.reopen_delay_secs)
                    == Ok(crate::math::liquidation::Session::Open)
            });
            prop_assert!(open);
        }
    }
}
