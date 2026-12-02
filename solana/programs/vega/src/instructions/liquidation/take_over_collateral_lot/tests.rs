use super::*;
use crate::state::{FundingCollateral, FundingCollateralBalance};

fn list(balances: Vec<FundingCollateralBalance>) -> FundingCollateral {
    FundingCollateral {
        version: 1,
        epoch: 0,
        pool: Pubkey::default(),
        trader_account: Pubkey::default(),
        bump: 0,
        has_debt: false,
        balances,
    }
}

#[test]
fn only_another_mints_lot_blocks_a_takeover() {
    let (a, b) = (Pubkey::new_unique(), Pubkey::new_unique());
    let entry = |mint, locked| FundingCollateralBalance {
        mint,
        amount: 10,
        locked_in_lot: locked,
        ..FundingCollateralBalance::default()
    };
    assert!(!other_lot_running(&list(vec![]), &a));
    assert!(!other_lot_running(&list(vec![entry(a, 10)]), &a), "the lot taken over itself");
    assert!(!other_lot_running(&list(vec![entry(a, 10), entry(b, 0)]), &a));
    assert!(other_lot_running(&list(vec![entry(a, 0), entry(b, 4)]), &a), "an uncovered-loss lot of another mint");
}
