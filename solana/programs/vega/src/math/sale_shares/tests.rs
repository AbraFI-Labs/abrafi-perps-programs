use super::*;

const PAR: u64 = 1_000_000_000;

#[test]
fn payment_is_whole_atoms_rounded_up() {
    // The worked example: $8,820 at 1.0512345 is 8,390.135598 shares.
    assert_eq!(
        payment_shares(8_820_000_000, 1_051_234_500).unwrap(),
        8_390_135_598
    );
    // At par the payment is the cost.
    assert_eq!(payment_shares(8_820_000_000, PAR).unwrap(), 8_820_000_000);
    // A one-atom cost at a rate above 1 still costs one whole atom.
    assert_eq!(payment_shares(1, 1_050_000_000).unwrap(), 1);
    assert_eq!(payment_shares(0, 1_050_000_000).unwrap(), 0);
    assert!(payment_shares(5, 0).is_err());
}

#[test]
fn dues_in_order_at_par_match_the_atom_waterfall() {
    // Proceeds 100 against dues 30, 50, 40: 30, 50, 20 (short), nothing left.
    let (parts, surplus) = pay_in_order(100, [30, 50, 40], PAR).unwrap();
    assert_eq!(
        parts.map(|p| (p.atoms, p.usd)),
        [(30, 30), (50, 50), (20, 20)]
    );
    assert_eq!(surplus, 0);
    // Dues below the proceeds leave a surplus to the trader.
    let (parts, surplus) = pay_in_order(100, [10, 0, 5], PAR).unwrap();
    assert_eq!(parts.map(|p| p.atoms), [10, 0, 5]);
    assert_eq!(surplus, 85);
}

#[test]
fn dues_in_order_at_a_rate() {
    // At 1.05: a 21-atom due takes 20 atoms; the next 21-atom due finds 10
    // atoms left, worth 10.5 → 10 USD atoms paid, 11 still owed.
    let (parts, surplus) = pay_in_order(30, [21, 21], 1_050_000_000).unwrap();
    assert_eq!(parts[0], DuePart { atoms: 20, usd: 21 });
    assert_eq!(parts[1], DuePart { atoms: 10, usd: 10 });
    assert_eq!(surplus, 0);
    // Proceeds short of the first due: it is paid in part, the rest
    // stays owed and later dues get nothing.
    let (parts, surplus) = pay_in_order(5, [21, 3], 1_050_000_000).unwrap();
    assert_eq!(parts, [DuePart { atoms: 5, usd: 5 }, DuePart::default()]);
    assert_eq!(surplus, 0);
}

#[test]
fn a_short_due_below_par_keeps_the_leftover_atoms() {
    // At 0.95, 21 atoms are worth 19.95: the short 30-atom due (insurance)
    // is credited 19 USD atoms and takes all 21 atoms; the atom it could not
    // be credited with stays with it, the later due (lenders, 100) gets
    // nothing and the trader nothing.
    let r = 950_000_000;
    let (parts, surplus) = pay_in_order(21, [30, 100], r).unwrap();
    assert_eq!(parts, [DuePart { atoms: 21, usd: 19 }, DuePart::default()]);
    assert_eq!(surplus, 0);
    // One atom worth 0.95 is credited nothing but still goes to the due.
    let (parts, surplus) = pay_in_order(1, [21, 3], r).unwrap();
    assert_eq!(parts, [DuePart { atoms: 1, usd: 0 }, DuePart::default()]);
    assert_eq!(surplus, 0);
    // A par due after a short due at the rate is still not paid.
    let (parts, surplus) = pay_in_order_at(21, [(30, r), (3, PAR)]).unwrap();
    assert_eq!(parts, [DuePart { atoms: 21, usd: 19 }, DuePart::default()]);
    assert_eq!(surplus, 0);
    // Every due paid in full: the trader gets what is left.
    let (parts, surplus) = pay_in_order(40, [30, 3], r).unwrap();
    assert_eq!(
        parts,
        [DuePart { atoms: 32, usd: 30 }, DuePart { atoms: 4, usd: 3 }]
    );
    assert_eq!(surplus, 4);
    // At or above par a short due takes every atom left, as before.
    let (parts, surplus) = pay_in_order(21, [30, 3], 1_050_000_000).unwrap();
    assert_eq!(parts[0], DuePart { atoms: 21, usd: 22 });
    assert_eq!(surplus, 0);
}

proptest::proptest! {
    #[test]
    fn parts_and_surplus_sum_to_the_proceeds(
        proceeds in 0u64..1_000_000_000_000,
        d0 in 0u64..1_000_000_000_000,
        d1 in 0u64..1_000_000_000_000,
        d2 in 0u64..1_000_000_000_000,
        rate in 500_000_000u64..2_000_000_000,
    ) {
        let (parts, surplus) = pay_in_order(proceeds, [d0, d1, d2], rate).unwrap();
        let sum: u64 = parts.iter().map(|p| p.atoms).sum::<u64>() + surplus;
        proptest::prop_assert_eq!(sum, proceeds);
        for (p, d) in parts.iter().zip([d0, d1, d2]) {
            proptest::prop_assert!(p.usd <= d);
        }
        // At par the split is the atom waterfall exactly.
        let (par, rest) = pay_in_order(proceeds, [d0, d1, d2], PAR).unwrap();
        let mut left = proceeds;
        for (p, d) in par.iter().zip([d0, d1, d2]) {
            let take = left.min(d);
            proptest::prop_assert_eq!((p.atoms, p.usd), (take, take));
            left -= take;
        }
        proptest::prop_assert_eq!(rest, left);
    }
}

#[test]
fn pool_dues_at_par_beside_dues_at_a_rate() {
    // A liquidation waterfall at 1.05: the loan (pool, par) 10, the
    // liquidation fee (rate) 21, the auction fee (pool, par) 4. Proceeds 40:
    // 10 + 20 + 4 atoms, 6 atoms left to the trader.
    let r = 1_050_000_000;
    let (parts, surplus) = pay_in_order_at(40, [(10, PAR), (21, r), (4, PAR)]).unwrap();
    assert_eq!(
        parts,
        [
            DuePart { atoms: 10, usd: 10 },
            DuePart { atoms: 20, usd: 21 },
            DuePart { atoms: 4, usd: 4 },
        ]
    );
    assert_eq!(surplus, 6);
    // A par due is always paid atom for atom, in part too.
    let (parts, surplus) = pay_in_order_at(25, [(10, PAR), (21, r), (4, PAR)]).unwrap();
    assert_eq!(parts[0], DuePart { atoms: 10, usd: 10 });
    assert_eq!(parts[1], DuePart { atoms: 15, usd: 15 });
    assert_eq!(parts[2], DuePart::default());
    assert_eq!(surplus, 0);
}

#[test]
fn atoms_value_rounds_down_and_debited_atoms_round_up() {
    assert_eq!(atoms_value(10, 1_050_000_000).unwrap(), 10);
    assert_eq!(atoms_value(20, 1_050_000_000).unwrap(), 21);
    assert_eq!(atoms_value(7, PAR).unwrap(), 7);
    assert_eq!(atoms_value(0, 1_050_000_000).unwrap(), 0);
    let atom = crate::clearing::BASE_SCALE.unsigned_abs();
    assert_eq!(debited_atoms(0, 5).unwrap(), 0);
    assert_eq!(debited_atoms(1, 5).unwrap(), 1);
    assert_eq!(debited_atoms(atom, 5).unwrap(), 1);
    assert_eq!(debited_atoms(atom + 1, 5).unwrap(), 2);
    // Never more than the payment (older shares absorbed the rest).
    assert_eq!(debited_atoms(9 * atom, 5).unwrap(), 5);
}

proptest::proptest! {
    #[test]
    fn mixed_rates_conserve_the_proceeds(
        proceeds in 0u64..1_000_000_000_000,
        d in proptest::array::uniform6(0u64..1_000_000_000_000),
        rate in 500_000_000u64..2_000_000_000,
    ) {
        let dues = [(d[0], PAR), (d[1], rate), (d[2], PAR), (d[3], rate), (d[4], PAR), (d[5], rate)];
        let (parts, surplus) = pay_in_order_at(proceeds, dues).unwrap();
        let sum: u64 = parts.iter().map(|p| p.atoms).sum::<u64>() + surplus;
        proptest::prop_assert_eq!(sum, proceeds);
        for (p, (due, r)) in parts.iter().zip(dues) {
            proptest::prop_assert!(p.usd <= due);
            // The USD a part pays is never worth more than its atoms.
            proptest::prop_assert!(p.usd <= atoms_value(p.atoms, r).unwrap());
            if r == PAR {
                proptest::prop_assert_eq!(p.atoms, p.usd);
            }
            // A part paid in full moves the least whole atoms worth it; a
            // short part every atom left (checked below).
            if p.usd == due {
                proptest::prop_assert_eq!(p.atoms, payment_shares(p.usd, r).unwrap());
            }
        }
        // A short due takes every atom left: the trader is paid only once
        // every due is in full.
        if let Some(i) = parts.iter().zip(dues).position(|(p, (due, _))| p.usd < due) {
            let before: u64 = parts[..i].iter().map(|p| p.atoms).sum();
            proptest::prop_assert_eq!(parts[i].atoms, proceeds - before);
            proptest::prop_assert_eq!(surplus, 0);
            // At or above par the short part is still the least atoms
            // worth what it was credited (identical to the capped fee).
            if dues[i].1 >= PAR {
                proptest::prop_assert_eq!(parts[i].atoms, payment_shares(parts[i].usd, dues[i].1).unwrap());
            }
        }
        // A later due is paid only once every earlier one is in full.
        let mut short = false;
        for (p, (due, _)) in parts.iter().zip(dues) {
            if short {
                proptest::prop_assert_eq!(p.atoms, 0);
            }
            if p.usd < due {
                short = true;
            }
        }
    }
}

proptest::proptest! {
    /// `payment_shares` is the least whole number of share atoms worth at
    /// least the cost at the rate (never a free or an under-paid lot), and
    /// the cost itself at par.
    #[test]
    fn payment_is_the_least_atoms_worth_the_cost(
        cost in 0u64..1_000_000_000_000_000,
        rate in 1u64..10_000_000_000,
    ) {
        let atoms = payment_shares(cost, rate).unwrap();
        let worth = |a: u64| u128::from(a) * u128::from(rate);
        let owed = u128::from(cost) * 1_000_000_000;
        proptest::prop_assert!(worth(atoms) >= owed);
        if atoms > 0 {
            proptest::prop_assert!(worth(atoms - 1) < owed);
        }
        proptest::prop_assert_eq!(atoms == 0, cost == 0);
        proptest::prop_assert_eq!(payment_shares(cost, PAR).unwrap(), cost);
    }
}

#[test]
fn payment_overflow_and_extremes_are_refused_not_wrapped() {
    // The largest cost at the smallest rate does not fit u64 share atoms.
    assert!(payment_shares(u64::MAX, 1).is_err());
    // At a very high rate a large cost is a small payment, still at least 1.
    assert_eq!(payment_shares(1, u64::MAX).unwrap(), 1);
    assert_eq!(payment_shares(u64::MAX, PAR).unwrap(), u64::MAX);
}
