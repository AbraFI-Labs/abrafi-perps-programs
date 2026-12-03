use super::*;

#[test]
fn sizes_match_the_layouts() {
    assert_eq!(
        CollateralRecovery::LEN,
        8 + CollateralRecovery::default().try_to_vec().unwrap().len()
    );
    assert_eq!(
        RecoveredCollateral::LEN,
        8 + RecoveredCollateral::default().try_to_vec().unwrap().len()
    );
    assert_eq!(
        HeldClaim::LEN,
        8 + HeldClaim::default().try_to_vec().unwrap().len()
    );
    // The SDK pins these.
    assert_eq!((RecoveredCollateral::LEN, HeldClaim::LEN), (220, 213));
}

#[test]
fn a_held_sale_opens_sells_out_and_clears() {
    let mut r = RecoveredCollateral {
        units: 10,
        unvalued_units: 4,
        value: 77,
        ..Default::default()
    };
    assert!(!r.sale_open());
    r.open_sale(100, 1_000, 3_600, 2_000, 9);
    assert!(r.sale_open());
    assert_eq!(
        (
            r.sale_opened_ts,
            r.sale_max_discount_bps,
            r.sale_ramp_secs,
            r.sale_haircut_bps,
            r.sale_decimals
        ),
        (100, 1_000, 3_600, 2_000, 9)
    );
    // Unvalued units go first; the sale stays open while units are left.
    assert!(!r.sell_out(3, 30).unwrap());
    assert_eq!(
        (r.units, r.unvalued_units, r.sold_units, r.proceeds),
        (7, 1, 3, 30)
    );
    assert!(r.sale_open());
    assert!(!r.sell_out(6, 60).unwrap());
    assert_eq!((r.units, r.unvalued_units), (1, 0));
    // The last unit empties the record and clears the sale.
    assert!(r.sell_out(1, 11).unwrap());
    assert_eq!(
        (r.units, r.value, r.sold_units, r.proceeds),
        (0, 0, 10, 101)
    );
    assert!(!r.sale_open());
    assert_eq!(r.sale_ramp_secs, 0);
    // Never more than the record holds.
    assert!(r.sell_out(1, 1).is_err());
    r.units = 2;
    r.open_sale(5, 1, 1, 1, 1);
    r.clear_sale();
    assert_eq!(
        (
            r.sale_opened_ts,
            r.sale_max_discount_bps,
            r.sale_ramp_secs,
            r.sale_haircut_bps,
            r.sale_decimals
        ),
        (0, 0, 0, 0, 0)
    );
}

#[test]
fn owed_now_caps_the_lenders_at_the_live_record() {
    let c = HeldClaim {
        insurance_owed: 100,
        lender_owed: 50,
        adl_owed: 30,
        ..Default::default()
    };
    assert_eq!(c.owed_now(u64::MAX).unwrap(), 180);
    assert_eq!(c.owed_now(50).unwrap(), 180);
    assert_eq!(c.owed_now(20).unwrap(), 150);
    assert_eq!(c.owed_now(0).unwrap(), 130);
    let huge = HeldClaim {
        insurance_owed: u64::MAX,
        adl_owed: 1,
        ..Default::default()
    };
    assert!(huge.owed_now(0).is_err());
    // A sale of the whole need settles it, the overshoot to the trader.
    let mut d = c.clone();
    let split = d.take_sale(185, 50, PAR).unwrap();
    assert_eq!(
        (
            split.insurance,
            split.lenders,
            split.adl_cover,
            split.trader
        ),
        (100, 50, 30, 5)
    );
    assert!(d.settled());
    assert_eq!(d.owed_now(50).unwrap(), 0);
}

#[test]
fn moves_add_up_and_overflow_is_refused() {
    let mut l = CollateralRecovery::default();
    l.record_in(5).unwrap();
    l.record_in(7).unwrap();
    assert_eq!((l.total_units, l.total_moved), (12, 12));
    l.total_units = u64::MAX;
    assert!(l.record_in(1).is_err());
    let mut r = RecoveredCollateral::default();
    r.record_in(3, 10).unwrap();
    r.record_in(4, 20).unwrap();
    assert_eq!((r.units, r.last_ts), (7, 20));
    r.units = u64::MAX;
    assert!(r.record_in(1, 30).is_err());
}

#[test]
fn a_restore_empties_the_record_and_the_ledger_gives_back_exactly() {
    let mut l = CollateralRecovery::default();
    l.record_in(10).unwrap();
    l.record_out(4).unwrap();
    assert_eq!((l.total_units, l.total_moved), (6, 10), "moved in stays a lifetime total");
    assert!(l.record_out(7).is_err(), "never below zero");
    let mut r = RecoveredCollateral::default();
    r.record_in(9, 5).unwrap();
    r.record_unvalued(2).unwrap();
    r.record_value(300).unwrap();
    assert!(r.backing());
    assert_eq!(r.restore_out(77), (9, 300));
    assert_eq!((r.units, r.unvalued_units, r.value, r.restored_ts), (0, 0, 0, 77));
    assert!(!r.backing());
    r.record_in(1, 80).unwrap();
    r.claimant = CLAIMANT_INSURANCE;
    assert!(!r.backing(), "a released record no longer backs the loss");
    r.value = u64::MAX;
    assert!(r.record_value(1).is_err());
}

fn owed(insurance: u64, lenders: u64, adl: u64) -> HeldClaim {
    HeldClaim {
        insurance_owed: insurance,
        lender_owed: lenders,
        lender_loss_share: lenders,
        adl_owed: adl,
        ..Default::default()
    }
}

const PAR: u64 = crate::math::share_ledger::PAR;
const R105: u64 = 1_050_000_000;

/// A split at par: every part's share atoms are its USD.
fn split(insurance: u64, lenders: u64, adl_cover: u64, trader: u64) -> HeldSaleSplit {
    HeldSaleSplit {
        insurance,
        lenders,
        adl_cover,
        insurance_atoms: insurance,
        adl_cover_atoms: adl_cover,
        trader,
    }
}

/// At 1.05 the insurance fund's dues convert and the lenders' stay atom for
/// atom; the claim records both units (the worked example's shape: the shares
/// raised pay USD dues).
#[test]
fn a_held_sale_at_a_rate_pays_each_due_in_shares() {
    let mut c = owed(42, 10, 21);
    let s = c.take_sale(100, u64::MAX, R105).unwrap();
    assert_eq!((s.insurance, s.insurance_atoms), (42, 40));
    assert_eq!(s.lenders, 10);
    assert_eq!((s.adl_cover, s.adl_cover_atoms, s.trader), (21, 20, 30));
    assert_eq!(s.insurance_atoms + s.lenders + s.adl_cover_atoms + s.trader, 100);
    assert!(c.settled());
    assert_eq!(
        (c.insurance_repaid, c.insurance_repaid_shares, c.lenders_repaid_shares),
        (42, 40, 10)
    );
    assert_eq!((c.adl_repaid, c.adl_repaid_shares, c.trader_paid), (21, 20, 30));
    // Short: the fund's due is paid in part at the atoms' value
    // rounded down; the rest stays owed in USD, the later dues get nothing.
    let mut c = owed(42, 10, 21);
    let s = c.take_sale(30, u64::MAX, R105).unwrap();
    assert_eq!((s.insurance, s.insurance_atoms, s.lenders, s.trader), (31, 30, 0, 0));
    assert_eq!(c.insurance_owed, 11);
    // Below par (an Alarm read of 0.95) the same dues cost more shares.
    let mut c = owed(19, 0, 0);
    let s = c.take_sale(25, 0, 950_000_000).unwrap();
    assert_eq!((s.insurance, s.insurance_atoms, s.trader), (19, 20, 5));
    // A bad rate converts nothing.
    assert!(owed(1, 0, 0).take_sale(5, 0, 0).is_err());
}

#[test]
fn held_sale_pays_insurance_lenders_adl_cover_then_the_trader() {
    // Enough for everyone: each capped by what it is owed.
    assert_eq!(
        held_sale_waterfall(1_000, &owed(300, 200, 0), PAR).unwrap(),
        split(300, 200, 0, 500)
    );
    // Short proceeds: insurance first, then the lenders, nothing left.
    assert_eq!(
        held_sale_waterfall(250, &owed(300, 200, 0), PAR).unwrap(),
        split(250, 0, 0, 0)
    );
    assert_eq!(
        held_sale_waterfall(400, &owed(300, 200, 0), PAR).unwrap(),
        split(300, 100, 0, 0)
    );
    // Nothing paid by the fund: the lenders come first.
    assert_eq!(
        held_sale_waterfall(400, &owed(0, 200, 0), PAR).unwrap(),
        split(0, 200, 0, 200)
    );
    assert_eq!(
        held_sale_waterfall(0, &owed(300, 200, 70), PAR).unwrap(),
        HeldSaleSplit::default()
    );
    // The fund paid 30 and loss ADL 70 of a loss of 100: a sale of 100 all
    // goes to the fund, nothing to the trader.
    let s = held_sale_waterfall(100, &owed(30, 0, 70), PAR).unwrap();
    assert_eq!(s, split(30, 0, 70, 0));
    assert_eq!(s.to_insurance().unwrap(), 100);
    // The fund paid 10 and ADL 50: of a sale of 100 the fund takes 60 and
    // the trader 40.
    let s = held_sale_waterfall(100, &owed(10, 0, 50), PAR).unwrap();
    assert_eq!((s.to_insurance().unwrap(), s.trader), (60, 40));
    // The lenders rank before the ADL-covered share.
    assert_eq!(
        held_sale_waterfall(100, &owed(10, 80, 50), PAR).unwrap(),
        split(10, 80, 10, 0)
    );
}

/// Mint A valued 400 and mint B unpriced back a loss of 1,000; the fund
/// paid all of it. Whichever record sells, the fund is paid back from it:
/// B's units selling for 600 pay the fund 600 and the trader nothing.
#[test]
fn an_unpriced_record_pays_the_shared_claim() {
    let mut c = owed(1_000, 0, 0);
    assert_eq!(c.take_sale(600, 0, PAR).unwrap(), split(600, 0, 0, 0));
    assert_eq!(
        (c.insurance_owed, c.insurance_repaid, c.trader_paid),
        (400, 600, 0)
    );
    // A then sells for 500: the fund takes the 400 left, the trader 100.
    assert_eq!(c.take_sale(500, 0, PAR).unwrap(), split(400, 0, 0, 100));
    assert!(c.settled());
    assert_eq!((c.insurance_repaid, c.trader_paid), (1_000, 100));
}

/// A and B each valued 500 with a claim of 1,000 between them: A sells for
/// 200 and B for 800. The fund is paid back in full and the trader gets
/// nothing, in either order.
#[test]
fn records_selling_apart_from_their_value_pay_the_whole_claim() {
    for sales in [[200, 800], [800, 200]] {
        let mut c = owed(1_000, 0, 0);
        let paid: Vec<HeldSaleSplit> = sales.iter().map(|p| c.take_sale(*p, 0, PAR).unwrap()).collect();
        assert_eq!(paid.iter().map(|s| s.insurance).sum::<u64>(), 1_000);
        assert_eq!(paid.iter().map(|s| s.trader).sum::<u64>(), 0);
        assert!(c.settled());
    }
}

#[test]
fn the_lenders_take_no_more_than_the_line_record_still_shows() {
    // Owed 300 to the lenders, but the line record shows only 120 written
    // off: the rest was recovered elsewhere and is never paid twice.
    let mut c = owed(0, 300, 0);
    assert_eq!(c.take_sale(500, 120, PAR).unwrap(), split(0, 120, 0, 380));
    assert_eq!(
        (c.lender_owed, c.lenders_repaid, c.lender_loss_share),
        (0, 120, 300)
    );
    // A later sale pays the lenders nothing more.
    assert_eq!(c.take_sale(50, 1_000, PAR).unwrap(), split(0, 0, 0, 50));
}

#[test]
fn the_claim_grows_with_each_payment_and_only_a_sale_lowers_it() {
    let mut c = HeldClaim::default();
    c.add_insurance(100).unwrap();
    c.add_adl(40).unwrap();
    c.add_lender_loss(25).unwrap();
    c.add_lender_loss(5).unwrap();
    assert_eq!(
        (
            c.insurance_owed,
            c.adl_owed,
            c.lender_owed,
            c.lender_loss_share
        ),
        (100, 40, 30, 30)
    );
    c.insurance_owed = u64::MAX;
    assert!(c.add_insurance(1).is_err());
    c.insurance_owed = 100;
    c.records_left = 1;
    c.record_emptied().unwrap();
    assert!(c.record_emptied().is_err(), "never below zero");
}

#[test]
fn held_sales_never_pay_more_than_owed_and_always_sum() {
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for _ in 0..2_000 {
        let mut cap = || {
            let v = next();
            v >> (v % 64)
        };
        let (i, l, a, live) = (cap(), cap(), cap(), cap());
        let mut c = owed(i, l, a);
        let before = c.clone();
        let mut paid = HeldSaleSplit::default();
        for _ in 0..4 {
            let p = (next() >> 3) >> (next() % 61);
            let s = c.take_sale(p, live, PAR).unwrap();
            assert_eq!(
                u128::from(s.insurance_atoms)
                    + u128::from(s.lenders)
                    + u128::from(s.adl_cover_atoms)
                    + u128::from(s.trader),
                u128::from(p)
            );
            assert!(
                s.trader == 0 || c.settled(),
                "the trader is paid only once every claim is used up"
            );
            paid.insurance += s.insurance;
            paid.lenders += s.lenders;
            paid.adl_cover += s.adl_cover;
        }
        assert!(paid.insurance <= before.insurance_owed);
        assert!(paid.lenders <= before.lender_owed.min(live));
        assert!(paid.adl_cover <= before.adl_owed);
        assert_eq!(
            (c.insurance_repaid, c.lenders_repaid, c.adl_repaid),
            (paid.insurance, paid.lenders, paid.adl_cover)
        );
        assert_eq!(c.insurance_owed + c.insurance_repaid, before.insurance_owed);
        assert!(c.lender_owed + c.lenders_repaid <= c.lender_loss_share);
    }
}
