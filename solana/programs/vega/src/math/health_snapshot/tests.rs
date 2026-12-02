use super::*;
use crate::state::config::{COLLATERAL_RECOGNITION_LINE_CAPPED, COLLATERAL_RECOGNITION_OFF};
use proptest::prelude::*;

#[test]
fn divergence_boundary() {
    // 1% band: 100 bps of 1,000,000 is 10,000.
    assert!(divergence_ok(1_000_000, 1_010_000, 100));
    assert!(divergence_ok(1_000_000, 990_000, 100));
    assert!(!divergence_ok(1_000_000, 1_010_001, 100));
    assert!(!divergence_ok(0, 0, 100));
    assert!(!divergence_ok(1, 0, 10_000));
    assert!(divergence_ok(u64::MAX, u64::MAX, 0));
}

#[test]
fn upnl_matches_the_reader_formula() {
    // Long 2 units bought at 100 (basis 200), mark 110: +20 × BASE_SCALE.
    assert_eq!(leg_upnl(2, 200, 0, 110).unwrap(), 20 * BASE_SCALE);
    // Short: -2 at basis -200, price 110 → -20.
    assert_eq!(leg_upnl(-2, -200, 0, 110).unwrap(), -20 * BASE_SCALE);
    assert_eq!(leg_upnl(1, 0, 5, 0).unwrap(), -5);
    assert!(leg_upnl(i128::MAX, 0, 0, 2).is_err());
}

#[test]
fn mm_lower_rounds_down() {
    // notional 3 × 333 = 999; 999 × 5 / 10,000 = 0 (floor).
    assert_eq!(mm_lower_bound(3, 333, 5).unwrap(), 0);
    assert_eq!(
        mm_lower_bound(-10_000, 100, 500).unwrap(),
        50_000 * BASE_SCALE
    );
}

#[test]
fn hold_boundary() {
    assert!(hold_due(9, 10));
    assert!(!hold_due(10, 10));
    // The trader-favourable price is used per leg.
    let bound = equity_upper_bound(0, &[(-5, 3), (2, -7)], 0).unwrap();
    assert_eq!(bound, 5);
    assert_eq!(equity_upper_bound(1, &[], 2).unwrap(), 3);
}

fn base(recognition: u8, principal: u64, reserved: u64) -> CreditBase {
    CreditBase {
        values: vec![CollateralValue {
            value: 0,
            share_bps: 10_000,
        }],
        own_cash: 0,
        principal,
        reserved,
        recognition,
    }
}

#[test]
fn collateral_credit_value() {
    // 1 token (6 decimals) at $100, band 1%, haircut 10%: 100 × 0.99 × 0.9 = 89.1 USD.
    let b = base(COLLATERAL_RECOGNITION_OFF, 0, 0);
    let (credit, value) =
        collateral_deposit_credit(&b, 0, 1_000_000, 6, 100_000_000, 1_000, 100).unwrap();
    assert_eq!(credit, value);
    assert_eq!(
        credit,
        token_value(1_000_000, 6, Some(99_000_000), 1_000).unwrap()
    );
    // Under the line cap only the increase in min(H, P + R) counts: P + R = 10 atoms.
    let capped = base(COLLATERAL_RECOGNITION_LINE_CAPPED, 4, 6);
    let (credit, _) =
        collateral_deposit_credit(&capped, 0, 1_000_000, 6, 100_000_000, 1_000, 100).unwrap();
    assert_eq!(credit, 10 * BASE_SCALE as u128);
    // A full band or haircut credits 0.
    let (credit, _) =
        collateral_deposit_credit(&b, 0, 1_000_000, 6, 100_000_000, 10_000, 0).unwrap();
    assert_eq!(credit, 0);
    let (credit, _) =
        collateral_deposit_credit(&b, 0, 1_000_000, 6, 100_000_000, 0, 10_000).unwrap();
    assert_eq!(credit, 0);
    // A token not in the snapshot (bad index) refuses.
    assert!(collateral_deposit_credit(&b, 1, 1, 6, 1, 0, 0).is_err());
}

/// A deposit credit's share base is own cash only: the same cross cash
/// counts in full while the trader owes nothing, and not at all once the
/// line's debt reaches it.
#[test]
fn deposit_credit_counts_own_cash_only() {
    use crate::math::borrow::own_cash;
    let usd = 1_000_000 * BASE_SCALE as u128;
    // 100 USD of a token capped at half the base, and 400 USD of cross cash.
    let cash_exact = 400 * usd as i128 * BASE_SCALE;
    let at = |debt: u128| CreditBase {
        values: vec![CollateralValue {
            value: 100 * usd,
            share_bps: 5_000,
        }],
        own_cash: own_cash(cash_exact, debt),
        principal: 0,
        reserved: 0,
        recognition: COLLATERAL_RECOGNITION_OFF,
    };
    // Adds 100 USD of value (1 token at $100, no band, no haircut).
    let add = |b: &CreditBase| {
        collateral_deposit_credit(b, 0, 1_000_000, 6, 100_000_000, 0, 0)
            .unwrap()
            .0
    };
    // No debt: own cash 400 lifts the cap above both values, so the deposit
    // counts whole.
    assert_eq!(add(&at(0)), 100 * usd);
    // Debt 360: own cash 40, caps 70 → 120: the deposit counts 50.
    assert_eq!(add(&at(360 * usd)), 50 * usd);
    // Debt 400: no own cash, caps 50 → 100: 50 again, from a lower base.
    assert_eq!(add(&at(400 * usd)), 50 * usd);
}

proptest! {
    /// The hold bound is never below the equity at either price, whatever
    /// the collateral and debt under the line cap.
    #[test]
    fn hold_bound_never_below_equity(
        cash in -1_000_000_000i128..1_000_000_000,
        legs in proptest::collection::vec((-1_000_000i128..1_000_000, 1u64..1_000_000, 1u64..1_000_000, -1_000_000i128..1_000_000), 0..8),
        h in 0u128..1_000_000_000, p in 0u64..1_000_000, r in 0u64..1_000_000, extra_debt in 0u128..1_000_000,
        pick in proptest::collection::vec(any::<bool>(), 8),
    ) {
        let mut pairs = Vec::new();
        let mut equity = cash;
        for (i, (q, mark, safety, basis)) in legs.iter().enumerate() {
            let at_mark = leg_upnl(*q, *basis, 0, *mark).unwrap();
            let at_safety = leg_upnl(*q, *basis, 0, *safety).unwrap();
            pairs.push((at_mark, at_safety));
            equity += if pick[i] { at_mark } else { at_safety };
        }
        let collateral = recognized(h, p, r, COLLATERAL_RECOGNITION_LINE_CAPPED).unwrap() as i128;
        let debt = (u128::from(p) * BASE_SCALE as u128 + extra_debt) as i128;
        let true_equity = equity + collateral - debt;
        let bound = equity_upper_bound(cash, &pairs, i128::from(r) * BASE_SCALE).unwrap();
        prop_assert!(bound >= true_equity);
    }

    /// Repeated deposits never credit more than one deposit of the total,
    /// and the credit never exceeds the deposit's banded haircut value.
    #[test]
    fn deposit_credits_compose(amounts in proptest::collection::vec(1u64..10_000_000, 1..6), price in 1u64..1_000_000_000, haircut in 0u16..10_000, band in 0u16..5_000, p in 0u64..1_000_000_000, r in 0u64..1_000_000_000, capped in any::<bool>()) {
        let recognition = if capped { COLLATERAL_RECOGNITION_LINE_CAPPED } else { COLLATERAL_RECOGNITION_OFF };
        let mut b = base(recognition, p, r);
        let mut total_credit = 0u128;
        for a in &amounts {
            let (credit, value) = collateral_deposit_credit(&b, 0, *a, 6, price, haircut, band).unwrap();
            total_credit += credit;
            b.values[0].value = value;
        }
        let total: u64 = amounts.iter().sum();
        let one = collateral_deposit_credit(&base(recognition, p, r), 0, total, 6, price, haircut, band).unwrap().0;
        // Floors per deposit can only lower the sum.
        prop_assert!(total_credit <= one);
        let banded = (u128::from(price) * u128::from(10_000 - band) / 10_000) as u64;
        prop_assert!(total_credit <= token_value(total, 6, Some(banded), haircut).unwrap());
    }
}

fn counters(q: u128, c: u128, d: u128) -> SnapshotCounters {
    SnapshotCounters {
        quote_credit: q,
        collateral_credit: c,
        quote_debit: d,
    }
}

#[test]
fn adjusted_equity_without_changes_is_the_snapshot() {
    let at = counters(5, 6, 7);
    assert_eq!(adjusted_equity(-123, at, at, 0, 0).unwrap(), -123);
    assert_eq!(adjusted_equity(-123, at, at, 1_000, 0).unwrap(), -123);
    assert_eq!(adjusted_equity(-123, at, at, 0, 60).unwrap(), -123);
}

#[test]
fn adjusted_equity_adds_credits_and_subtracts_the_debit() {
    let at = counters(10, 20, 30);
    let now = counters(13, 25, 37);
    // (3 + 5 − 7) cash units, each 10^6 exact units.
    assert_eq!(adjusted_equity(1_000, at, now, 0, 0).unwrap(), 1_000 + 1_000_000);
    let debit_only = counters(10, 20, 31);
    assert_eq!(adjusted_equity(0, at, debit_only, 0, 0).unwrap(), -1_000_000);
}

#[test]
fn adjusted_equity_charges_interest_rounded_up() {
    use vega_liquidity::constants::SECONDS_PER_YEAR;
    // One year at the 100% maximum doubles nothing: it charges the whole debt.
    let year = i64::try_from(SECONDS_PER_YEAR).unwrap();
    assert_eq!(interest_bound(1_000_000, year).unwrap(), 1_000_000);
    // One second on one cash unit rounds up to one.
    assert_eq!(interest_bound(1, 1).unwrap(), 1);
    assert_eq!(interest_bound(0, 100).unwrap(), 0);
    assert_eq!(interest_bound(100, 0).unwrap(), 0);
    assert_eq!(interest_bound(100, -5).unwrap(), 0);
    let at = counters(0, 0, 0);
    assert_eq!(adjusted_equity(0, at, at, 1, 1).unwrap(), -1_000_000);
}

#[test]
fn adjusted_equity_refuses_a_counter_below_its_mark() {
    let at = counters(10, 0, 0);
    assert!(adjusted_equity(0, at, counters(9, 0, 0), 0, 0).is_err());
    assert!(adjusted_equity(0, counters(0, 0, 1), counters(0, 0, 0), 0, 0).is_err());
    let max = counters(u128::MAX, 0, 0);
    assert!(adjusted_equity(0, counters(0, 0, 0), max, 0, 0).is_err());
    assert!(interest_bound(u128::MAX, i64::MAX).is_err());
    assert!(adjusted_equity(i128::MIN, at, at, 1, 1).is_err());
}

proptest! {
    #[test]
    fn adjusted_equity_is_never_above_the_snapshot_plus_credits(
        e in -1_000_000_000_000i128..1_000_000_000_000i128,
        q in 0u64..1_000_000_000, c in 0u64..1_000_000_000, d in 0u64..1_000_000_000,
        owed in 0u64..1_000_000_000_000, elapsed in 0i64..120,
    ) {
        let at = counters(1, 2, 3);
        let now = counters(1 + u128::from(q), 2 + u128::from(c), 3 + u128::from(d));
        let got = adjusted_equity(e, at, now, u128::from(owed), elapsed).unwrap();
        let upper = e + (i128::from(q) + i128::from(c) - i128::from(d)) * BASE_SCALE;
        prop_assert!(got <= upper);
        let charged = upper - got;
        prop_assert_eq!(charged % BASE_SCALE, 0);
    }
}

fn leg(quantity: i128, basis: i128, anchor: u64, im: u128, mm: u128) -> SnapshotLeg {
    SnapshotLeg {
        quantity,
        notional: quantity.unsigned_abs() * u128::from(anchor),
        im_req: im,
        mm_req: mm,
        upnl: leg_upnl(quantity, basis, 0, anchor).unwrap(),
    }
}

#[test]
fn delta_reduces_equity_by_the_price_gap() {
    // Long 10 bought at 100 (basis 1,000), anchor 90: uPnL -100.
    let old = leg(10, 1_000, 90, 90 * BASE_SCALE.unsigned_abs(), 45 * BASE_SCALE.unsigned_abs());
    // Sell 4 at 88: realized (88 - 100) × 4 = -48 into cash; rest basis 600.
    let new = reduced_leg(old, 6, 600, 90).unwrap();
    assert_eq!(new.upnl, -60 * BASE_SCALE);
    assert_eq!(new.im_req, 54 * BASE_SCALE.unsigned_abs());
    let (e, im, mm) = equity_after_reduction(
        (0, 90 * BASE_SCALE.unsigned_abs(), 45 * BASE_SCALE.unsigned_abs()),
        old,
        new,
        -48 * BASE_SCALE,
        0,
    )
    .unwrap();
    // 4 × (88 − 90) = −8: the gap between the fill and the anchor.
    assert_eq!(e, -8 * BASE_SCALE);
    assert_eq!(im, 54 * BASE_SCALE.unsigned_abs());
    assert_eq!(mm, 27 * BASE_SCALE.unsigned_abs());
    // At the anchor price the equity does not move; above it, it rises.
    let plain = leg(10, 1_000, 90, 0, 0);
    let rest = reduced_leg(plain, 6, 600, 90).unwrap();
    let (at, _, _) =
        equity_after_reduction((0, 0, 0), plain, rest, -40 * BASE_SCALE, 0).unwrap();
    assert_eq!(at, 0);
}

#[test]
fn delta_short_and_full_close() {
    let old = leg(-5, -500, 110, 10, 5);
    let half = reduced_leg(old, -2, -200, 110).unwrap();
    assert_eq!(half.upnl, leg_upnl(-2, -200, 0, 110).unwrap());
    assert_eq!(half.quantity, -2);
    assert_eq!(reduced_leg(old, 0, 0, 110).unwrap(), SnapshotLeg::default());
}

#[test]
fn delta_requirements_round_up() {
    // 7 × 2 / 3 = 4.67 → 5; 1 × 2 / 3 → 1.
    let old = leg(3, 0, 1, 7, 1);
    let new = reduced_leg(old, 2, 0, 1).unwrap();
    assert_eq!((new.im_req, new.mm_req), (5, 1));
}

#[test]
fn delta_refuses_an_increase() {
    let old = leg(3, 0, 1, 0, 0);
    assert!(reduced_leg(old, 4, 0, 1).is_err());
    assert!(reduced_leg(old, -1, 0, 1).is_err());
    assert!(reduced_leg(leg(0, 0, 1, 0, 0), 0, 0, 1).is_err());
}

#[test]
fn delta_charges_collateral_share_when_cash_falls() {
    let s = BASE_SCALE;
    let c = |before: i128, delta: i128, shares: &[u16], recognized: u128| {
        collateral_share_charge(before, delta, 0, shares, recognized).unwrap()
    };
    // Cash that rose, a token at no cap, or nothing recognized: no charge.
    assert_eq!(c(20 * s, 10 * s, &[5_000], 100), 0);
    assert_eq!(c(20 * s, -10 * s, &[10_000], 100), 0);
    assert_eq!(c(20 * s, -10 * s, &[5_000], 0), 0);
    assert_eq!(c(20 * s, -10 * s, &[], 100), 0);
    // A share of the positive-cash fall, per capped token.
    assert_eq!(c(20 * s, -10 * s, &[5_000], 100), 5 * s);
    assert_eq!(c(20 * s, -10 * s, &[5_000, 10_000, 2_000], 100), 7 * s);
    // Only positive cash is in the base: a fall below zero counts to zero.
    assert_eq!(c(4 * s, -10 * s, &[5_000], 100), 2 * s);
    assert_eq!(c(-1 * s, -10 * s, &[5_000], 100), 0);
    // Rounded up to whole cash units; capped at the recognized collateral.
    assert_eq!(c(20 * s, -3, &[5_000], 100), s);
    assert_eq!(c(20 * s, -10 * s, &[9_999, 9_999], 3), 3 * s);
}

/// Cash the line lent is not in the share base, so its fall charges
/// nothing: only a fall of own cash (cash above the debt) does.
#[test]
fn delta_charges_only_the_own_cash_fall() {
    let s = BASE_SCALE;
    let c = |before: i128, delta: i128, debt: u128| {
        collateral_share_charge(before, delta, debt, &[5_000], 100).unwrap()
    };
    // Cash 20 of which 20 borrowed: no own cash, no charge.
    assert_eq!(c(20 * s, -10 * s, 20), 0);
    // Cash 20, debt 15: own cash falls 5 → 0, half of it charged (rounded up).
    assert_eq!(c(20 * s, -10 * s, 15), 3 * s);
    // Cash 20, debt 5: own cash falls the whole 10.
    assert_eq!(c(20 * s, -10 * s, 5), 5 * s);
    // A debt too large for exact units fails closed.
    assert!(collateral_share_charge(s, -s, u128::MAX, &[5_000], 100).is_err());
}

/// A liquidation fill that closes a position into negative cash on an
/// account whose collateral has no share cap: the counted collateral is
/// unchanged, so the snapshot keeps it (the old bound took the whole cash
/// fall off it).
#[test]
fn a_fall_into_negative_cash_keeps_uncapped_collateral() {
    let s = BASE_SCALE;
    // Cash 1,000 falls by 8,000 on a 100%-share token: nothing charged.
    assert_eq!(collateral_share_charge(1_000 * s, -8_000 * s, 0, &[10_000], 9_000).unwrap(), 0);
    // At a 50% share only half the 1,000 of positive cash it had is charged.
    assert_eq!(
        collateral_share_charge(1_000 * s, -8_000 * s, 0, &[5_000], 9_000).unwrap(),
        500 * s
    );
}

#[test]
fn delta_overflow_fails_closed() {
    let old = leg(2, 0, 1, 0, 0);
    let new = reduced_leg(old, 1, 0, 1).unwrap();
    assert!(equity_after_reduction((i128::MAX, 0, 0), old, new, 1, 0).is_err());
    assert!(equity_after_reduction((i128::MIN, 0, 0), old, new, 0, 0).is_err());
    assert!(reduced_leg(leg(2, 0, 1, 0, 0), 1, i128::MIN, u64::MAX).is_err());
}

proptest! {
    /// Reducing by deltas never shows more equity, or less requirement, than
    /// valuing the rest afresh at the anchor with a requirement linear in size.
    #[test]
    fn prop_delta_is_conservative(
        size in 1i128..1_000_000,
        cut in 0i128..1_000_000,
        entry in 1u64..1_000_000,
        anchor in 1u64..1_000_000,
        fill in 1u64..1_000_000,
        rate in 1u128..10_000,
    ) {
        let cut = cut % size;
        let rest = size - cut;
        let basis = size * i128::from(entry);
        let req = |q: i128| (q.unsigned_abs() * u128::from(anchor) * rate) / 10_000;
        let old = leg(size, basis, anchor, req(size), req(size));
        let rest_basis = basis * rest / size;
        let realized = (cut * i128::from(fill) - (basis - rest_basis)) * BASE_SCALE;
        let new = reduced_leg(old, rest, rest_basis, anchor).unwrap();
        let (e, im, _) = equity_after_reduction((old.upnl, req(size), req(size)), old, new, realized, 0).unwrap();
        let fresh = leg_upnl(rest, rest_basis, 0, anchor).unwrap() + realized;
        prop_assert!(e <= fresh);
        prop_assert!(im >= req(rest));
    }
}

#[test]
fn rate_adjustment_against_the_trader() {
    // 100 shares (cash scale) at 1.05 then 1.00: a $5 fall, charged.
    let shares = 100 * 1_000_000_000_000i128;
    assert_eq!(rate_adjustment(shares, 1_050_000_000, 1_000_000_000).unwrap(), -5 * 1_000_000_000_000_000_000);
    // The rise back credits the same $5.
    assert_eq!(rate_adjustment(shares, 1_000_000_000, 1_050_000_000).unwrap(), 5 * 1_000_000_000_000_000_000);
    // One share unit, one rate step: the fall rounds up to one exact unit
    // per 1,000 (1 × 1 / 1,000 → 1), the rise rounds down to 0.
    assert_eq!(rate_adjustment(1, 1_000_000_001, 1_000_000_000).unwrap(), -1);
    assert_eq!(rate_adjustment(1, 1_000_000_000, 1_000_000_001).unwrap(), 0);
    // Nothing held or no change: nothing.
    assert_eq!(rate_adjustment(0, 0, 1_050_000_000).unwrap(), 0);
    assert_eq!(rate_adjustment(shares, 1_050_000_000, 1_050_000_000).unwrap(), 0);
    // Shares held without a recorded rate, or negative shares: refused.
    assert!(rate_adjustment(shares, 0, 1_050_000_000).is_err());
    assert!(rate_adjustment(-1, 1_000_000_000, 1_050_000_000).is_err());
}
