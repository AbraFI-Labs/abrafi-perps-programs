use super::*;

fn code<T: std::fmt::Debug>(r: Result<T>) -> u32 {
    match r {
        Err(Error::AnchorError(e)) => e.error_code_number,
        other => panic!("{other:?}"),
    }
}

fn rules() -> MarketRules {
    MarketRules {
        status: MarketStatus::Active,
        status_changed_ts: 1,
        tick: 10_000,
        min_notional: 10_000_000,
        customer_cap_bps: 2_000,
        max_fill_deviation_bps: 500,
        max_ioc_lifetime_secs: 60,
        dmm_maker_fee_ppm: -50,
        revision: 0,
        fee_revision: 0,
        designated_count: 0,
        designated: [DesignatedMaker::default(); MAX_DESIGNATED_MAKERS],
        mm_window_base_bps: 0,
        mm_window_start_ts: 0,
    }
}

fn key(n: u8) -> Pubkey {
    Pubkey::new_from_array([n; 32])
}

#[test]
fn status_matrix_by_authority() {
    use MarketStatus::*;
    let all = [Active, ReduceOnly, Halted];
    for old in all {
        for new in all {
            if old == new {
                continue;
            }
            // The config authority may move a market anywhere.
            assert!(status_change_allowed(false, old, new), "{old:?}->{new:?}");
            // The pause key only towards Halted.
            let stricter = matches!(
                (old, new),
                (Active, ReduceOnly) | (Active, Halted) | (ReduceOnly, Halted)
            );
            assert_eq!(
                status_change_allowed(true, old, new),
                stricter,
                "{old:?}->{new:?}"
            );
        }
    }
}

#[test]
fn designated_makers_add_update_and_remove_packed() {
    let mut r = rules();
    for n in 1..=4u8 {
        apply_designated(&mut r, key(n), u64::from(n) * 100, true).unwrap();
    }
    assert_eq!(r.designated_count, 4);
    // A fifth maker does not fit.
    assert_eq!(
        code(apply_designated(&mut r, key(5), 1, true)),
        u32::from(MarketRulesError::TooManyDesignatedMakers)
    );
    // Updating a listed maker at the limit still works.
    apply_designated(&mut r, key(4), 9, true).unwrap();
    assert_eq!(r.designated_maker(&key(4)).unwrap().allocation_notional, 9);
    // Removing from the middle keeps the list packed and the tail zero.
    apply_designated(&mut r, key(2), 0, false).unwrap();
    assert_eq!(r.designated_count, 3);
    let keys: Vec<_> = r.designated.iter().map(|d| d.trader_account).collect();
    assert_eq!(keys, vec![key(1), key(3), key(4), Pubkey::default()]);
    assert_eq!(r.designated[3], DesignatedMaker::default());
    assert!(MarketRules::decode(&r.encode().unwrap()).is_some());
    // A removed maker can be added again, at the end.
    apply_designated(&mut r, key(2), 7, true).unwrap();
    assert_eq!(r.designated[3].trader_account, key(2));
    // Remove every entry, last one included.
    for n in [1u8, 2, 3, 4] {
        apply_designated(&mut r, key(n), 0, false).unwrap();
    }
    assert_eq!(r.designated_count, 0);
    assert!(r.designated.iter().all(|d| *d == DesignatedMaker::default()));
}

#[test]
fn designated_maker_refusals() {
    let mut r = rules();
    let invalid = u32::from(MarketRulesError::InvalidMarketRules);
    assert_eq!(code(apply_designated(&mut r, key(1), 0, false)), invalid);
    assert_eq!(code(apply_designated(&mut r, Pubkey::default(), 5, true)), invalid);
    assert_eq!(r, rules(), "a refusal leaves the rules unchanged");
    apply_designated(&mut r, key(1), 0, true).unwrap();
    assert_eq!(r.designated_maker(&key(1)).unwrap().allocation_notional, 0);
}

#[test]
fn risk_update_is_checked_as_a_listing() {
    let mut market = PerpMarket::deserialize(&mut vec![0u8; PerpMarket::LEN].as_slice()).unwrap();
    market.name[..8].copy_from_slice(b"BTC-PERP");
    market.funding_period_secs = 3_600;
    let ok = MarketRiskUpdate {
        max_leverage: 200_000,
        initial_margin_bps: 500,
        maintenance_margin_bps: 250,
        max_oi_per_side: 1_000_000_000_000,
        taker_fee_ppm: 350,
        maker_fee_ppm: 150,
        dmm_maker_fee_ppm: -50,
        min_order_size: 100,
        tick_size: 10_000,
        min_notional: 10_000_000,
        customer_cap_bps: 2_000,
        max_fill_deviation_bps: 500,
        max_ioc_lifetime_secs: 60,
        oracle_max_conf_bps: 0,
        oracle_max_staleness_secs: 0,
    };
    assert!(validate_params(&as_listing(&market, &ok)).is_ok());
    let listing = u32::from(SettlementError::InvalidMarketListing);
    for bad in [
        MarketRiskUpdate { tick_size: 3, ..ok },
        MarketRiskUpdate { min_notional: 0, ..ok },
        MarketRiskUpdate { dmm_maker_fee_ppm: 151, ..ok },
        MarketRiskUpdate { dmm_maker_fee_ppm: -351, ..ok },
        MarketRiskUpdate { taker_fee_ppm: 10_001, ..ok },
        MarketRiskUpdate { maintenance_margin_bps: 501, ..ok },
        MarketRiskUpdate { min_order_size: 0, ..ok },
        MarketRiskUpdate { max_ioc_lifetime_secs: 0, ..ok },
    ] {
        assert_eq!(code(validate_params(&as_listing(&market, &bad))), listing, "{bad:?}");
    }
    // The market's own name and period are what the listing check sees.
    market.funding_period_secs = 0;
    assert_eq!(code(validate_params(&as_listing(&market, &ok))), listing);
}

const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;

fn limits(step_bps: u16) -> LiveChangeLimits {
    LiveChangeLimits { step_bps, window_secs: DAY as u32, min_restricted_secs: HOUR as u32 }
}

/// Rules in `status` since `since`, with the raise window (`base`, `start`).
fn at(status: MarketStatus, since: i64, base: u16, start: i64) -> MarketRules {
    MarketRules {
        status,
        status_changed_ts: since,
        mm_window_base_bps: base,
        mm_window_start_ts: start,
        ..rules()
    }
}

/// The live-change policy, one update at a time: a maintenance-margin raise
/// within the step and every other field change live; a larger raise needs
/// reduce-only or halted for the minimum time; a tick or lot change needs
/// halted for the minimum time. Old and new are (mm, tick, lot).
#[test]
fn live_change_policy_boundaries() {
    use MarketStatus::{Active, Halted, ReduceOnly};
    let mm_refused = u32::from(MarketRulesError::MaintenanceRaiseNeedsRestrictedMarket);
    let grid_refused = u32::from(MarketRulesError::GridChangeNeedsHaltedMarket);
    let too_short = u32::from(MarketRulesError::MarketRestrictedTooShort);
    let now = 10 * DAY;
    let old = (500, 100, 1_000);
    // Restricted long enough (exactly the minimum) unless `since` says otherwise.
    let long = now - HOUR;
    let check = |status, step, new| live_change_allowed(&at(status, long, 0, 0), limits(step), now, old, new);
    // Equal, a cut, any cut: live.
    check(Active, 0, old).unwrap();
    check(Active, 0, (499, 100, 1_000)).unwrap();
    check(Active, 0, (1, 100, 1_000)).unwrap();
    // A raise with step 0: refused while active, allowed restricted.
    assert_eq!(code(check(Active, 0, (501, 100, 1_000))), mm_refused);
    check(ReduceOnly, 0, (501, 100, 1_000)).unwrap();
    check(Halted, 0, (501, 100, 1_000)).unwrap();
    // A raise at the step and one above it.
    check(Active, 25, (525, 100, 1_000)).unwrap();
    assert_eq!(code(check(Active, 25, (526, 100, 1_000))), mm_refused);
    check(ReduceOnly, 25, (10_000, 100, 1_000)).unwrap();
    // Tick or lot: only while halted, whichever way and however small.
    for new in [(500, 50, 1_000), (500, 200, 1_000), (500, 100, 999), (500, 100, 2_000)] {
        assert_eq!(code(check(Active, 10_000, new)), grid_refused, "{new:?}");
        assert_eq!(code(check(ReduceOnly, 10_000, new)), grid_refused, "{new:?}");
        check(Halted, 0, new).unwrap();
    }
    // One refused field refuses the whole update; the grid is checked first.
    assert_eq!(code(check(Active, 0, (600, 50, 1_000))), grid_refused);
    assert_eq!(code(check(ReduceOnly, 0, (600, 50, 1_000))), grid_refused);
    check(Halted, 0, (600, 50, 2_000)).unwrap();
    // u16 bounds do not wrap.
    let edge = |step, old, new| live_change_allowed(&at(Active, long, 0, 0), limits(step), now, old, new);
    edge(0, (u16::MAX, 1, 1), (0, 1, 1)).unwrap();
    assert_eq!(code(edge(u16::MAX - 1, (0, 1, 1), (u16::MAX, 1, 1))), mm_refused);
    // Restricted one second short of the minimum: a larger raise and a grid
    // change are refused; at the minimum both pass (above).
    let short = |status, new| live_change_allowed(&at(status, now - HOUR + 1, 0, 0), limits(25), now, old, new);
    assert_eq!(code(short(ReduceOnly, (600, 100, 1_000))), too_short);
    assert_eq!(code(short(Halted, (600, 100, 1_000))), too_short);
    assert_eq!(code(short(Halted, (500, 50, 1_000))), too_short);
    // Within the step a just-restricted market changes like an active one.
    short(ReduceOnly, (525, 100, 1_000)).unwrap();
    // A status changed in this very second (same transaction).
    let same_tx = live_change_allowed(&at(ReduceOnly, now, 0, 0), limits(25), now, old, (600, 100, 1_000));
    assert_eq!(code(same_tx), too_short);
}

/// Raises add up within the window: each is measured against the margin
/// when the window opened, not against the last update.
#[test]
fn live_raises_add_up_within_the_window() {
    use MarketStatus::{Active, ReduceOnly};
    let exceeded = u32::from(MarketRulesError::MaintenanceRaiseWindowExceeded);
    let mm_refused = u32::from(MarketRulesError::MaintenanceRaiseNeedsRestrictedMarket);
    let t0 = 10 * DAY;
    let step = limits(25);
    let active = |base, start| at(Active, 0, base, start);
    // No window yet: the first raise opens one at the current margin.
    assert_eq!(
        live_change_allowed(&active(0, 0), step, t0, (500, 1, 1), (525, 1, 1)).unwrap(),
        (500, t0)
    );
    // An update that raises nothing (fees only, or a cut) opens no window,
    // so no window can start at a time no raise chose.
    assert_eq!(
        live_change_allowed(&active(0, 0), step, t0, (500, 1, 1), (500, 1, 1)).unwrap(),
        (500, 0)
    );
    assert_eq!(
        live_change_allowed(&active(0, 0), step, t0, (500, 1, 1), (450, 1, 1)).unwrap(),
        (450, 0)
    );
    // A window that has closed stays closed on such an update.
    assert_eq!(
        live_change_allowed(&active(500, t0), step, t0 + DAY, (525, 1, 1), (525, 1, 1)).unwrap(),
        (525, 0)
    );
    // So two full raises cannot straddle a window's end: after a fee-only
    // update at t0, a full raise one second before t0 + DAY opens its own
    // window, and a second full raise at t0 + DAY is still inside it.
    let w = live_change_allowed(&active(0, 0), step, t0, (500, 1, 1), (500, 1, 1)).unwrap();
    let w = live_change_allowed(
        &active(w.0, w.1),
        step,
        t0 + DAY - 1,
        (500, 1, 1),
        (525, 1, 1),
    )
    .unwrap();
    assert_eq!(w, (500, t0 + DAY - 1));
    assert_eq!(
        code(live_change_allowed(
            &active(w.0, w.1),
            step,
            t0 + DAY,
            (525, 1, 1),
            (550, 1, 1)
        )),
        exceeded
    );
    // Four 25 bps steps in one transaction: only the first fits.
    let mut mm = 500;
    let (mut base, mut start) = (0, 0);
    let mut refused = 0;
    for _ in 0..4 {
        match live_change_allowed(&active(base, start), step, t0, (mm, 1, 1), (mm + 25, 1, 1)) {
            Ok(w) => {
                (base, start) = w;
                mm += 25;
            }
            Err(e) => {
                assert_eq!(code::<()>(Err(e)), exceeded);
                refused += 1;
            }
        }
    }
    assert_eq!((mm, refused), (525, 3));
    // Split into smaller steps it still adds up: 10 + 10 + 5 fit, 1 more does not.
    let w = live_change_allowed(&active(500, t0), step, t0 + 1, (500, 1, 1), (510, 1, 1)).unwrap();
    let w = live_change_allowed(&active(w.0, w.1), step, t0 + 2, (510, 1, 1), (520, 1, 1)).unwrap();
    let w = live_change_allowed(&active(w.0, w.1), step, t0 + 3, (520, 1, 1), (525, 1, 1)).unwrap();
    assert_eq!(w, (500, t0 + 3), "each raise moves the start, the base stays");
    assert_eq!(code(live_change_allowed(&active(w.0, w.1), step, t0 + 4, (525, 1, 1), (526, 1, 1))), exceeded);
    // A cut and a raise back stay within the window's base.
    let w = live_change_allowed(&active(500, t0), step, t0 + 5, (525, 1, 1), (450, 1, 1)).unwrap();
    live_change_allowed(&active(w.0, w.1), step, t0 + 6, (450, 1, 1), (475, 1, 1)).unwrap();
    // A single raise above the step is still refused per update, even when
    // the window's base is above it.
    assert_eq!(code(live_change_allowed(&active(500, t0), step, t0 + 7, (450, 1, 1), (476, 1, 1))), mm_refused);
    // One second before the window closes: still counted; at its end a new
    // window opens at the current margin and another step fits.
    let last = t0 + DAY - 1;
    assert_eq!(code(live_change_allowed(&active(500, t0), step, last, (525, 1, 1), (530, 1, 1))), exceeded);
    assert_eq!(
        live_change_allowed(&active(500, t0), step, t0 + DAY, (525, 1, 1), (550, 1, 1)).unwrap(),
        (525, t0 + DAY)
    );
    // A raise above the step under a long enough restriction reopens the
    // window at the new margin, so the next live step counts from there.
    let restricted = at(ReduceOnly, t0 - DAY, 500, t0);
    assert_eq!(
        live_change_allowed(&restricted, step, t0 + 10, (525, 1, 1), (900, 1, 1)).unwrap(),
        (900, t0 + 10)
    );
    live_change_allowed(&active(900, t0 + 10), step, t0 + 11, (900, 1, 1), (925, 1, 1)).unwrap();
    assert_eq!(code(live_change_allowed(&active(900, t0 + 10), step, t0 + 12, (925, 1, 1), (926, 1, 1))), exceeded);
}

/// The timing setter's bounds.
#[test]
fn market_change_timing_bounds() {
    use crate::state::config::*;
    let ok = |w, m| ProtocolConfig::market_change_timing_valid(w, m);
    assert!(ok(INITIAL_MAINTENANCE_RAISE_WINDOW_SECS, INITIAL_MIN_RESTRICTED_SECS));
    assert!(ok(MIN_MAINTENANCE_RAISE_WINDOW_SECS, MIN_MIN_RESTRICTED_SECS));
    assert!(ok(MAX_MAINTENANCE_RAISE_WINDOW_SECS, MAX_MIN_RESTRICTED_SECS));
    assert!(!ok(MIN_MAINTENANCE_RAISE_WINDOW_SECS - 1, 3_600));
    assert!(!ok(MAX_MAINTENANCE_RAISE_WINDOW_SECS + 1, 3_600));
    assert!(!ok(86_400, MIN_MIN_RESTRICTED_SECS - 1));
    assert!(!ok(86_400, MAX_MIN_RESTRICTED_SECS + 1));
    assert!(!ok(0, 0));
}

/// After a cut, the window's base follows the margin down: raises back are
/// limited to one step above the lowest margin the window has seen, however
/// they are split.
#[test]
fn a_cut_lowers_the_window_base() {
    use MarketStatus::Active;
    let exceeded = u32::from(MarketRulesError::MaintenanceRaiseWindowExceeded);
    let t0 = 10 * DAY;
    let step = limits(25);
    let active = |w: (u16, i64)| at(Active, 0, w.0, w.1);
    // Window opens at 500; a 25 bps raise, then a cut to 400.
    let w = live_change_allowed(&active((0, 0)), step, t0, (500, 1, 1), (525, 1, 1)).unwrap();
    assert_eq!(w, (500, t0));
    let w = live_change_allowed(&active(w), step, t0 + 1, (525, 1, 1), (400, 1, 1)).unwrap();
    assert_eq!(w, (400, t0), "the base follows the cut, the start stays");
    // Chained raises back: 400 -> 425 fits; 425 -> 426 does not, nor does a
    // smaller split; one step above the cut is the ceiling.
    let w = live_change_allowed(&active(w), step, t0 + 2, (400, 1, 1), (410, 1, 1)).unwrap();
    let w = live_change_allowed(&active(w), step, t0 + 3, (410, 1, 1), (425, 1, 1)).unwrap();
    assert_eq!(w, (400, t0 + 3));
    assert_eq!(code(live_change_allowed(&active(w), step, t0 + 4, (425, 1, 1), (426, 1, 1))), exceeded);
    assert_eq!(code(live_change_allowed(&active(w), step, t0 + 4, (425, 1, 1), (450, 1, 1))), exceeded);
    // A second, smaller cut lowers it again; a cut above the base keeps it.
    let w2 = live_change_allowed(&active(w), step, t0 + 5, (425, 1, 1), (390, 1, 1)).unwrap();
    assert_eq!(w2, (390, t0 + 3));
    let w3 = live_change_allowed(&active(w), step, t0 + 5, (425, 1, 1), (410, 1, 1)).unwrap();
    assert_eq!(w3, (400, t0 + 3));
    // A first update that is a cut opens no window; the next raise opens
    // one at the cut margin.
    assert_eq!(
        live_change_allowed(&active((0, 0)), step, t0, (500, 1, 1), (450, 1, 1)).unwrap(),
        (450, 0)
    );
    assert_eq!(
        live_change_allowed(&active((450, 0)), step, t0 + 1, (450, 1, 1), (475, 1, 1)).unwrap(),
        (450, t0 + 1)
    );
    // The window still closes on time: a full window after the latest
    // raise (t0 + 3) a new one opens at the current margin; a second
    // earlier it is still open.
    assert_eq!(
        code(live_change_allowed(&active(w), step, t0 + 3 + DAY - 1, (425, 1, 1), (450, 1, 1))),
        exceeded
    );
    assert_eq!(
        live_change_allowed(&active(w), step, t0 + 3 + DAY, (425, 1, 1), (450, 1, 1)).unwrap(),
        (425, t0 + 3 + DAY)
    );
}

/// `update_market_risk` reads the live-change settings only from a current
/// config with every setting in bounds.
#[test]
fn live_change_config_must_be_current_and_in_bounds() {
    use crate::state::config::*;
    let mut c = ProtocolConfig::try_deserialize_unchecked(&mut &[0u8; ProtocolConfig::LEN][..]).unwrap();
    c.version = PROTOCOL_CONFIG_VERSION;
    c.maintenance_raise_step_bps = INITIAL_MAINTENANCE_RAISE_STEP_BPS;
    c.maintenance_raise_window_secs = INITIAL_MAINTENANCE_RAISE_WINDOW_SECS;
    c.min_restricted_secs = INITIAL_MIN_RESTRICTED_SECS;
    assert!(live_change_config_valid(&c));
    let refused = |f: &dyn Fn(&mut ProtocolConfig)| {
        let mut bad = c.clone();
        f(&mut bad);
        !live_change_config_valid(&bad)
    };
    assert!(refused(&|c| c.version = PROTOCOL_CONFIG_VERSION - 1));
    assert!(refused(&|c| c.version = PROTOCOL_CONFIG_VERSION + 1));
    assert!(refused(&|c| c.maintenance_raise_window_secs = 0));
    assert!(refused(&|c| c.maintenance_raise_window_secs = MIN_MAINTENANCE_RAISE_WINDOW_SECS - 1));
    assert!(refused(&|c| c.maintenance_raise_window_secs = MAX_MAINTENANCE_RAISE_WINDOW_SECS + 1));
    assert!(refused(&|c| c.min_restricted_secs = 0));
    assert!(refused(&|c| c.min_restricted_secs = MIN_MIN_RESTRICTED_SECS - 1));
    assert!(refused(&|c| c.min_restricted_secs = MAX_MIN_RESTRICTED_SECS + 1));
    assert!(refused(&|c| c.maintenance_raise_step_bps = MAX_MAINTENANCE_RAISE_STEP_BPS + 1));
    // The bounds themselves are accepted.
    let mut edge = c.clone();
    edge.maintenance_raise_window_secs = MIN_MAINTENANCE_RAISE_WINDOW_SECS;
    edge.min_restricted_secs = MAX_MIN_RESTRICTED_SECS;
    edge.maintenance_raise_step_bps = MAX_MAINTENANCE_RAISE_STEP_BPS;
    assert!(live_change_config_valid(&edge));
}

/// Two raises may not add up to more than one step within any window: an
/// accepted raise moves the window's start to its own time (the base stays),
/// so the window closes only after a full window with no raise. The straddle
/// (a small raise when the window opens, the rest of the step one second
/// before it would have closed, then a full step one second later) is refused.
#[test]
fn raises_cannot_straddle_a_window_end() {
    use MarketStatus::Active;
    let exceeded = u32::from(MarketRulesError::MaintenanceRaiseWindowExceeded);
    let t0 = 10 * DAY;
    let step = limits(25);
    let active = |w: (u16, i64)| at(Active, 0, w.0, w.1);
    // 500 -> 501 opens the window at t0; 501 -> 525 one second before
    // t0 + DAY fits (one step above the base) and restarts the window.
    let w = live_change_allowed(&active((0, 0)), step, t0, (500, 1, 1), (501, 1, 1)).unwrap();
    assert_eq!(w, (500, t0));
    let w = live_change_allowed(&active(w), step, t0 + DAY - 1, (501, 1, 1), (525, 1, 1)).unwrap();
    assert_eq!(w, (500, t0 + DAY - 1), "the base stays, the start moves to the raise");
    // One second later: 525 -> 550 would be 49 bps above 501 within two
    // seconds; refused, and refused for a whole window after the last raise.
    assert_eq!(code(live_change_allowed(&active(w), step, t0 + DAY, (525, 1, 1), (550, 1, 1))), exceeded);
    assert_eq!(code(live_change_allowed(&active(w), step, t0 + 2 * DAY - 2, (525, 1, 1), (526, 1, 1))), exceeded);
    // A quiet full window after the last raise: a new step is accepted,
    // measured from the current margin.
    assert_eq!(
        live_change_allowed(&active(w), step, t0 + 2 * DAY - 1, (525, 1, 1), (550, 1, 1)).unwrap(),
        (525, t0 + 2 * DAY - 1)
    );
}

/// One full step at once is accepted; a cut inside the window keeps the
/// start (only a raise moves it) and lowers the base; an update that raises
/// nothing never restarts the window.
#[test]
fn only_a_raise_restarts_the_window() {
    use MarketStatus::Active;
    let exceeded = u32::from(MarketRulesError::MaintenanceRaiseWindowExceeded);
    let t0 = 10 * DAY;
    let step = limits(25);
    let active = |w: (u16, i64)| at(Active, 0, w.0, w.1);
    let w = live_change_allowed(&active((0, 0)), step, t0, (500, 1, 1), (525, 1, 1)).unwrap();
    assert_eq!(w, (500, t0), "one full step");
    // A cut at t0 + 10: base follows down, start stays at t0.
    let w = live_change_allowed(&active(w), step, t0 + 10, (525, 1, 1), (480, 1, 1)).unwrap();
    assert_eq!(w, (480, t0));
    // A fee-only update keeps the window as it is.
    assert_eq!(
        live_change_allowed(&active(w), step, t0 + 20, (480, 1, 1), (480, 1, 1)).unwrap(),
        (480, t0)
    );
    // A raise back within the step moves the start.
    let w = live_change_allowed(&active(w), step, t0 + 30, (480, 1, 1), (505, 1, 1)).unwrap();
    assert_eq!(w, (480, t0 + 30));
    assert_eq!(code(live_change_allowed(&active(w), step, t0 + DAY + 29, (505, 1, 1), (506, 1, 1))), exceeded);
    // The window opened at t0 has no say any more: it closes a full window
    // after the last raise (t0 + 30), not after t0.
    assert_eq!(
        live_change_allowed(&active(w), step, t0 + DAY + 30, (505, 1, 1), (530, 1, 1)).unwrap(),
        (505, t0 + DAY + 30)
    );
}
