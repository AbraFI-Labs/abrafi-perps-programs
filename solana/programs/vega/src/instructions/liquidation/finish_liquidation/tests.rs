use super::*;

const MM_TARGET: u128 = 1_000;

fn no_loan() -> LoanFacts {
    LoanFacts::default()
}

fn loan(debt: u128, haircut_credit: u128, counts: bool) -> LoanFacts {
    LoanFacts {
        debt,
        haircut_credit,
        counts,
    }
}

#[test]
fn cure_at_the_target_and_not_one_below() {
    let r = |equity| finish_reason(LiquidationStage::Reduce, equity, MM_TARGET, 0, false, no_loan());
    assert_eq!(r(1_000).unwrap(), FINISH_CURED);
    assert!(r(999).is_err());
    assert!(r(-1).is_err());
}

#[test]
fn a_pending_loss_blocks_the_cure_and_the_flat_finish() {
    assert!(finish_reason(LiquidationStage::Reduce, 5_000, MM_TARGET, 1, false, no_loan()).is_err());
    assert!(finish_reason(LiquidationStage::Sale, 0, 0, 1, true, no_loan()).is_err());
}

#[test]
fn flat_and_settled_finishes() {
    // Flat with nothing owed: finishes even below 0 equity is impossible
    // here, but the flat rule does not read equity.
    assert_eq!(
        finish_reason(LiquidationStage::Sale, -1, 0, 0, true, no_loan()).unwrap(),
        FINISH_FLAT
    );
}

#[test]
fn flat_with_a_secured_loan_finishes_and_an_unsecured_one_does_not() {
    // Flat: target 0, but a loan keeps margin equity below 0.
    let r = |l| finish_reason(LiquidationStage::Sale, -500, 0, 0, true, l);
    assert_eq!(r(loan(500, 500, true)).unwrap(), FINISH_FLAT);
    assert!(r(loan(501, 500, true)).is_err());
    // Collateral not counted for margin: no loan is secured, however much
    // collateral the account holds; the loan is sold instead.
    assert!(r(loan(500, 500, false)).is_err());
    assert!(r(loan(1, u128::MAX, false)).is_err());
    // Not flat: the loan cannot finish an event with positions below target.
    assert!(finish_reason(LiquidationStage::Reduce, -500, 0, 0, false, loan(0, 0, true)).is_err());
}

#[test]
fn a_stage_closed_event_finishes() {
    assert_eq!(
        finish_reason(LiquidationStage::Closed, -1, MM_TARGET, 7, false, loan(9, 0, false)).unwrap(),
        FINISH_STAGE_CLOSED
    );
}

#[test]
fn settled_or_secured_rule() {
    assert!(no_loan().settled_or_secured());
    assert!(loan(0, 0, false).settled_or_secured());
    assert!(loan(10, 10, true).settled_or_secured());
    assert!(!loan(11, 10, true).settled_or_secured());
    assert!(!loan(10, 10, false).settled_or_secured());
}

/// One share atom, cash-scale units.
const SHARE_ATOM: i128 = 1_000_000;
const PAR: u64 = 1_000_000_000;

fn holding(shares_atoms: i128, usd_atoms: i128) -> FundingCash {
    FundingCash {
        shares: shares_atoms * SHARE_ATOM,
        usd_cash: usd_atoms * SHARE_ATOM,
        ..Default::default()
    }
}

fn fee(c: &FundingCash, due: u64, locked: u64, debt: u64, rate: u64) -> FeeInShares {
    collect_fee_in_shares(c, due, locked, debt, rate).unwrap()
}

#[test]
fn the_fee_comes_only_from_value_left_after_losses_locked_proceeds_and_the_debt() {
    // 100 share atoms at par, 30 owed, 20 held for a sale: 50 free.
    let f = fee(&holding(100, 0), 100, 20, 30, PAR);
    assert_eq!(f, FeeInShares { atoms: 50, collected: 50, junior: 50 });
    // Exactly used up, or a pending loss: nothing free.
    assert_eq!(fee(&holding(50, 0), 40, 20, 30, PAR).atoms, 0);
    assert_eq!(fee(&holding(0, -1), 40, 0, 0, PAR), FeeInShares { atoms: 0, collected: 0, junior: 40 });
}

#[test]
fn fee_settlement_all_part_or_none_collectable() {
    assert_eq!(fee(&holding(100, 0), 40, 0, 0, PAR), FeeInShares { atoms: 40, collected: 40, junior: 0 });
    assert_eq!(fee(&holding(100, 0), 40, 0, 75, PAR), FeeInShares { atoms: 25, collected: 25, junior: 15 });
    assert_eq!(fee(&holding(10, 0), 40, 0, 10, PAR), FeeInShares { atoms: 0, collected: 0, junior: 40 });
}

#[test]
fn the_fee_is_paid_in_whole_share_atoms_at_the_rate() {
    // $40 at 1.05: ceil(38.095238) = 39 whole atoms, the fee paid in full.
    let f = fee(&holding(100, 0), 40, 0, 0, 1_050_000_000);
    assert_eq!(f, FeeInShares { atoms: 39, collected: 40, junior: 0 });
    // 10 share atoms at 1.05 are worth 10.5: 10 USD atoms collected, the
    // rest junior (USD).
    let f = fee(&holding(10, 0), 100, 0, 0, 1_050_000_000);
    assert_eq!(f, FeeInShares { atoms: 10, collected: 10, junior: 90 });
    // In Alarm at 0.95: $40 costs ceil(42.105263) = 43 atoms.
    let f = fee(&holding(100, 0), 40, 0, 0, 950_000_000);
    assert_eq!(f, FeeInShares { atoms: 43, collected: 40, junior: 0 });
    // The held shares are never spent: 10 held of 10 leaves nothing.
    assert_eq!(fee(&holding(10, 0), 5, 10, 0, 1_050_000_000).atoms, 0);
    // A fee below one atom costs one whole atom.
    let mut c = holding(5, 0);
    c.liquidation_fee_owed = 1;
    assert_eq!(fee(&c, 1, 0, 0, 1_050_000_000), FeeInShares { atoms: 1, collected: 1, junior: 0 });
}
