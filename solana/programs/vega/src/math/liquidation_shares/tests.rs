use super::*;
use crate::clearing::BASE_SCALE;
use crate::errors::{SettlementRateError, VegaError};

const PAR: u64 = 1_000_000_000;
const ATOM: u128 = BASE_SCALE as u128;

fn usd_atoms(a: u128) -> u128 {
    a * ATOM
}

#[test]
fn pay_due_at_par_is_whole_atoms_up() {
    // A due of 2.5 atoms costs 3 atoms and is paid in full.
    let due = usd_atoms(2) + ATOM / 2;
    let p = pay_due(due, 10, PAR).unwrap();
    assert_eq!(p, DuePayment { atoms: 3, usd: due });
    // A due of exactly 4 atoms costs 4.
    assert_eq!(
        pay_due(usd_atoms(4), 10, PAR).unwrap(),
        DuePayment {
            atoms: 4,
            usd: usd_atoms(4)
        }
    );
}

#[test]
fn pay_due_example_5_insurance() {
    // The settlement design's worked example 5: a $27.50 loss at R = 1.05
    // costs 26.190477 shares and the bucket absorbs exactly $27.50.
    let loss = usd_atoms(27_500_000);
    let p = pay_due(loss, u64::MAX, 1_050_000_000).unwrap();
    assert_eq!(p.atoms, 26_190_477);
    assert_eq!(p.usd, loss);
}

#[test]
fn pay_due_capped_pays_floor_value() {
    // 10 atoms available at 1.05 against a $27.50 due: the 10 atoms pay
    // floor(10 × 1.05) = 10.5 atoms of USD, never more than the due.
    let p = pay_due(usd_atoms(27_500_000), 10, 1_050_000_000).unwrap();
    assert_eq!(p.atoms, 10);
    assert_eq!(p.usd, usd_atoms(10) + ATOM / 2);
    // Capped exactly at the full cost pays the whole due.
    let full = pay_due(usd_atoms(27_500_000), u64::MAX, 1_050_000_000)
        .unwrap()
        .atoms;
    assert_eq!(
        pay_due(usd_atoms(27_500_000), full, 1_050_000_000).unwrap(),
        DuePayment {
            atoms: full,
            usd: usd_atoms(27_500_000)
        }
    );
}

#[test]
fn pay_due_sub_atom_costs_one_atom() {
    // One cash unit (1e-12 USD) due at 1.05 costs one whole atom.
    assert_eq!(
        pay_due(1, 5, 1_050_000_000).unwrap(),
        DuePayment { atoms: 1, usd: 1 }
    );
    // At an Alarm read of 0.95 too.
    assert_eq!(
        pay_due(1, 5, 950_000_000).unwrap(),
        DuePayment { atoms: 1, usd: 1 }
    );
}

#[test]
fn pay_due_zero_and_bad_rate() {
    assert_eq!(pay_due(0, 5, 1_050_000_000).unwrap(), DuePayment::default());
    assert_eq!(
        pay_due(usd_atoms(5), 0, 1_050_000_000).unwrap(),
        DuePayment::default()
    );
    assert_eq!(
        pay_due(usd_atoms(5), 5, 0).unwrap_err(),
        error!(SettlementRateError::ShareConversion)
    );
}

#[test]
fn pay_due_property() {
    // Deterministic pseudo-random sweep: USD paid never exceeds the due,
    // the atoms are worth at least the USD paid, never exceed the cap and
    // never exceed ceil(due / R) whole atoms.
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for _ in 0..20_000 {
        let due = u128::from(next() % 1_000_000_000_000) * u128::from(next() % 1_000 + 1);
        let cap = next() % 2_000_000;
        let rate = 500_000_000 + next() % 1_500_000_000;
        let p = pay_due(due, cap, rate).unwrap();
        assert!(p.usd <= due);
        assert!(p.atoms <= cap);
        let full = crate::math::share_ledger::fee_atoms(due, rate).unwrap();
        assert!(p.atoms <= full);
        let value =
            crate::math::share_ledger::shares_value(u128::from(p.atoms) * ATOM, rate).unwrap();
        if p.atoms == full {
            assert_eq!(p.usd, due);
            // The whole atoms are worth at least the due (rounded up).
            assert!(
                crate::math::settlement_rate::shares_to_usd_ceil(u128::from(p.atoms) * ATOM, rate)
                    .unwrap()
                    >= due
            );
        } else {
            assert_eq!(p.usd, value.min(due));
        }
    }
}

#[test]
fn budget_left_usd_at_par_and_rate() {
    assert_eq!(budget_left_usd(1_000, 400, PAR).unwrap(), 600);
    // 600 share atoms at 1.05 are worth 630 USD atoms; at 0.95, 570.
    assert_eq!(budget_left_usd(1_000, 400, 1_050_000_000).unwrap(), 630);
    assert_eq!(budget_left_usd(1_000, 400, 950_000_000).unwrap(), 570);
    // Rounded down: 3 atoms at 1.0512345 are worth 3.1537035 atoms.
    assert_eq!(budget_left_usd(3, 0, 1_051_234_500).unwrap(), 3);
    assert_eq!(budget_left_usd(5, 5, 1_050_000_000).unwrap(), 0);
}

#[test]
fn budget_left_usd_spent_above_budget_refuses() {
    assert_eq!(
        budget_left_usd(5, 6, PAR).unwrap_err(),
        error!(VegaError::MathOverflow)
    );
}

#[test]
fn fee_free_at_par_matches_the_atoms_rule() {
    // 100 atoms of shares, 10 locked, 20 owed to the line: 70 USD atoms
    // free, 90 whole share atoms payable.
    let shares = (100 * ATOM) as i128;
    let f = fee_free(shares, 0, 0, 10, 20, PAR).unwrap();
    assert_eq!(
        f,
        FeeFree {
            usd_atoms: 70,
            cap_atoms: 90
        }
    );
}

#[test]
fn fee_free_excludes_locked_shares() {
    // 100 share atoms at 1.05 (105 USD atoms), 10 locked (worth 10.5 USD
    // atoms, counted up), 20 USD atoms owed: floor(105 − 10.5 − 20) = 74.
    let shares = (100 * ATOM) as i128;
    let f = fee_free(shares, 0, 0, 10, 20, 1_050_000_000).unwrap();
    assert_eq!(
        f,
        FeeFree {
            usd_atoms: 74,
            cap_atoms: 90
        }
    );
    // A USD loss beside the shares (a deposit while Broken) is netted.
    let f = fee_free(shares, -((50 * ATOM) as i128), 0, 0, 0, 1_050_000_000).unwrap();
    assert_eq!(f.usd_atoms, 55);
    // Negative carry nets too; everything locked leaves nothing.
    let f = fee_free(shares, 0, -1, 100, 0, 1_050_000_000).unwrap();
    assert_eq!(
        f,
        FeeFree {
            usd_atoms: 0,
            cap_atoms: 0
        }
    );
    // A fee paid from the cap never reaches the locked shares.
    let f = fee_free(shares + 1, 0, 0, 10, 0, 1_050_000_000).unwrap();
    assert_eq!(f.cap_atoms, 90);
}

#[test]
fn fee_free_refuses_unsplit_buckets() {
    assert_eq!(
        fee_free(-1, 0, 0, 0, 0, PAR).unwrap_err(),
        error!(SettlementRateError::UnsplitBalance)
    );
    assert_eq!(
        fee_free(0, 1, 0, 0, 0, PAR).unwrap_err(),
        error!(SettlementRateError::UnsplitBalance)
    );
}

#[test]
fn a_capped_fee_moves_only_the_atoms_it_collects() {
    const R095: u64 = 950_000_000;
    // Due 1 USD atom with one share atom available at 0.95: the atom is worth
    // 0.95, under one USD atom, so nothing is collected and nothing moves
    // (it used to take the atom for no USD).
    assert_eq!(pay_fee_atoms(1, 1, R095).unwrap(), (0, 0));
    // Due 21 atoms, 21 available at 0.95: they are worth 19.95, so 19 USD
    // atoms are collected and only ceil(19 / 0.95) = 20 atoms move.
    assert_eq!(pay_fee_atoms(21, 21, R095).unwrap(), (20, 19));
    // In full: ceil(due / R) whole atoms for the whole due.
    assert_eq!(pay_fee_atoms(21, 23, R095).unwrap(), (23, 21));
    assert_eq!(pay_fee_atoms(5, 10, 1_050_000_000).unwrap(), (5, 5));
    // Nothing due or nothing to pay with.
    assert_eq!(pay_fee_atoms(0, 10, R095).unwrap(), (0, 0));
    assert_eq!(pay_fee_atoms(10, 0, R095).unwrap(), (0, 0));
    // At par a capped payment collects exactly its atoms.
    assert_eq!(pay_fee_atoms(10, 4, PAR).unwrap(), (4, 4));
}

#[test]
fn pay_fee_atoms_never_pays_more_value_than_it_collects_plus_one_atom() {
    for rate in [500_000_000u64, 950_000_000, PAR, 1_050_000_000, 2_000_000_000] {
        for due in [1u64, 2, 7, 21, 1_000, 999_999] {
            for cap in [0u64, 1, 2, 5, 20, 21, 22, 1_000, 2_000_000] {
                let (atoms, collected) = pay_fee_atoms(due, cap, rate).unwrap();
                assert!(atoms <= cap && collected <= due);
                assert_eq!(atoms == 0, collected == 0, "{due} {cap} {rate}");
                if atoms > 0 {
                    // The atoms are worth at least what they collect, and
                    // one atom fewer would not pay it.
                    let value = crate::math::share_ledger::atoms_value_floor(atoms, rate).unwrap();
                    assert!(value >= u128::from(collected) * ATOM || collected == due);
                    let less = crate::math::share_ledger::atoms_value_ceil(atoms - 1, rate).unwrap();
                    assert!(less < u128::from(collected) * ATOM, "{due} {cap} {rate}");
                }
            }
        }
    }
}

#[test]
fn the_maths_refuse_overflow_with_its_error() {
    // A conversion that overflows is `ShareConversion`.
    assert_eq!(
        pay_due(u128::MAX, u64::MAX, 1).unwrap_err(),
        error!(SettlementRateError::ShareConversion)
    );
    assert_eq!(
        budget_left_usd(1, 2, PAR).unwrap_err(),
        error!(VegaError::MathOverflow)
    );
    assert_eq!(
        crate::math::health_snapshot::rate_adjustment(i128::MAX, 1, u64::MAX).unwrap_err(),
        error!(VegaError::MathOverflow)
    );
}
