use super::*;

const PAR: u64 = crate::math::share_ledger::PAR;
const R105: u64 = 1_050_000_000;

fn par_split(rest: u64, l: u64, a: u64) -> (u64, u64) {
    let ([x, y], surplus) = split_fees(rest, l, a, PAR).unwrap();
    // At par the parts are atom for atom and sum with the surplus.
    assert_eq!((x.atoms, y.atoms), (x.usd, y.usd));
    assert_eq!(x.atoms + y.atoms + surplus, rest);
    (x.usd, y.usd)
}

#[test]
fn fees_follow_the_loss_in_order() {
    // Nothing left after the loss: nothing paid.
    assert_eq!(par_split(0, 5, 7), (0, 0));
    // The liquidation fee first, then the auction fee.
    assert_eq!(par_split(3, 5, 7), (3, 0));
    assert_eq!(par_split(5, 5, 7), (5, 0));
    assert_eq!(par_split(6, 5, 7), (5, 1));
    // Both paid, the rest is surplus.
    assert_eq!(par_split(20, 5, 7), (5, 7));
    // Either due 0.
    assert_eq!(par_split(4, 0, 7), (0, 4));
    assert_eq!(par_split(4, 5, 0), (4, 0));
    assert_eq!(par_split(u64::MAX, u64::MAX, u64::MAX), (u64::MAX, 0));
}

#[test]
fn liquidation_fee_converts_auction_fee_stays_par() {
    // At 1.05 a 21-atom liquidation fee takes 20 share atoms; the auction
    // fee (the debt pool's) takes its 7 atoms one for one; 3 atoms remain.
    let ([l, a], surplus) = split_fees(30, 21, 7, R105).unwrap();
    assert_eq!((l.atoms, l.usd, a.atoms, a.usd, surplus), (20, 21, 7, 7, 3));
    // Short of the liquidation fee: paid in part at the value of its atoms
    // rounded down (10 atoms = 10.5 USD atoms → 10), nothing to the auction
    // fee, the rest of the fee stays due in USD.
    let ([l, a], surplus) = split_fees(10, 21, 7, R105).unwrap();
    assert_eq!((l.atoms, l.usd, a.atoms, surplus), (10, 10, 0, 0));
    // Below par (an Alarm read of 0.95) a fee costs more atoms.
    let ([l, _], _) = split_fees(100, 19, 0, 950_000_000).unwrap();
    assert_eq!((l.atoms, l.usd), (20, 19));
    // A bad rate converts nothing.
    assert!(split_fees(10, 1, 0, 0).is_err());
}

#[test]
fn kind0_fees_round_up_one_atom() {
    use crate::math::liquidation::sale_target;
    use vega_liquidity::state::LotKind;
    let t = sale_target(1, 0, 1, 1, LotKind::ForcedUncoveredLoss).unwrap();
    assert_eq!((t.target, t.liquidation_fee, t.auction_fee), (3, 1, 1));
    let t = sale_target(10_000, 0, 200, 0, LotKind::ForcedUncoveredLoss).unwrap();
    assert_eq!((t.target, t.liquidation_fee, t.auction_fee), (10_200, 200, 0));
    // A base at the u64 maximum overflows the target, never wraps.
    assert!(sale_target(u64::MAX, 0, 10_000, 0, LotKind::ForcedUncoveredLoss).is_err());
}

proptest::proptest! {
    #[test]
    fn split_never_exceeds_rest_or_dues(
        rest in 0u64..1_000_000_000_000_000,
        l in 0u64..1_000_000_000_000_000,
        a in 0u64..1_000_000_000_000_000,
        rate in 500_000_000u64..2_000_000_000,
    ) {
        let ([x, y], surplus) = split_fees(rest, l, a, rate).unwrap();
        proptest::prop_assert!(x.usd <= l && y.usd <= a);
        proptest::prop_assert_eq!(u128::from(x.atoms) + u128::from(y.atoms) + u128::from(surplus), u128::from(rest));
        // The auction fee is paid only once the liquidation fee is, atom
        // for atom.
        proptest::prop_assert!(y.atoms == 0 || x.usd == l);
        proptest::prop_assert_eq!(y.atoms, y.usd);
    }
}
