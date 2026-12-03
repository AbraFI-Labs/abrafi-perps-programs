use super::*;

const PAR: u64 = 1_000_000_000;
const ATOM: u128 = 1_000_000;

fn atoms(loss_atoms: u64, budget: u64, spent: u64, balance: u64) -> u64 {
    insurance_pay(u128::from(loss_atoms) * ATOM, budget, spent, balance, PAR)
        .unwrap()
        .atoms
}

#[test]
fn pays_the_smallest_of_loss_budget_left_and_balance() {
    assert_eq!(atoms(1, 50, 0, 100), 1, "one atom");
    assert_eq!(atoms(30, 50, 0, 100), 30, "the loss");
    assert_eq!(atoms(30, 50, 30, 100), 20, "the budget left");
    assert_eq!(atoms(30, 50, 0, 10), 10, "the balance");
    assert_eq!(atoms(30, 50, 50, 100), 0, "budget spent");
    assert_eq!(atoms(30, 50, 0, 0), 0, "fund empty");
    assert_eq!(atoms(0, 50, 0, 100), 0, "no loss");
    assert!(
        insurance_pay(ATOM, 10, 11, 100, PAR).is_err(),
        "spent above the budget is a broken invariant"
    );
    // A sub-atom loss costs one atom and is cleared exactly.
    assert_eq!(
        insurance_pay(1, 50, 0, 100, PAR).unwrap(),
        DuePayment { atoms: 1, usd: 1 }
    );
}

#[test]
fn pays_shares_at_the_rate() {
    // The settlement design's worked example 5: $27.50 at 1.05 is 26.190477
    // share atoms.
    let loss = 27_500_000 * ATOM;
    let p = insurance_pay(loss, u64::MAX, 0, u64::MAX, 1_050_000_000).unwrap();
    assert_eq!(
        p,
        DuePayment {
            atoms: 26_190_477,
            usd: loss
        }
    );
    // The budget binds: 20 share atoms left at 1.05 clear 21 USD atoms.
    let p = insurance_pay(loss, 50, 30, u64::MAX, 1_050_000_000).unwrap();
    assert_eq!(
        p,
        DuePayment {
            atoms: 20,
            usd: 21 * ATOM
        }
    );
    // The same budget after a fall to an Alarm read of 0.95 clears 19.
    let p = insurance_pay(loss, 50, 30, u64::MAX, 950_000_000).unwrap();
    assert_eq!(
        p,
        DuePayment {
            atoms: 20,
            usd: 19 * ATOM
        }
    );
}

proptest::proptest! {
    #[test]
    fn never_above_any_limit(
        loss in 0u64..u64::MAX / 2,
        budget in 0u64..,
        spent in 0u64..,
        balance in 0u64..,
        rate in 500_000_000u64..2_000_000_000,
    ) {
        proptest::prop_assume!(spent <= budget);
        let due = u128::from(loss) * ATOM;
        let pay = insurance_pay(due, budget, spent, balance, rate).unwrap();
        proptest::prop_assert!(pay.atoms <= budget - spent && pay.atoms <= balance);
        proptest::prop_assert!(pay.usd <= due);
        let value = crate::math::settlement_rate::shares_to_usd_ceil(u128::from(pay.atoms) * ATOM, rate).unwrap();
        proptest::prop_assert!(value >= pay.usd);
    }
}
