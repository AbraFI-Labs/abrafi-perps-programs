use super::*;

fn portfolio() -> FundingPortfolio {
    FundingPortfolio::try_deserialize_unchecked(
        &mut vec![0u8; 8 + FundingPortfolio::LEN].as_slice(),
    )
    .unwrap()
}

#[test]
fn a_position_of_any_size_keeps_the_fee_from_being_collected_by_anyone() {
    let mut p = portfolio();
    assert!(holds_no_position(&p), "no position");
    p.state.position_count = 1;
    p.state.positions[0].quantity = 0;
    assert!(holds_no_position(&p), "a closed slot holds nothing");
    p.state.positions[0].quantity = -1;
    assert!(!holds_no_position(&p), "a short of one unit");
    p.state.positions[0].quantity = 0;
    p.state.positions[7].quantity = 5;
    assert!(holds_no_position(&p), "only the counted slots are read");
    p.state.position_count = 8;
    assert!(!holds_no_position(&p));
    // A count past the array never reads out of bounds.
    p.state.position_count = u8::MAX;
    assert!(!holds_no_position(&p));
}

#[test]
fn the_deposit_pays_the_fee_from_what_it_brought_at_the_rate() {
    use crate::math::share_ledger::Bucket;
    let atom: i128 = 1_000_000;
    let after = Bucket { shares: 100 * atom, usd: 0 };
    // At par: 30 owed, 50 deposit atoms left: pays 30.
    let f = deposit_fee_pay(30, 50, after, 0, 1_000_000_000).unwrap();
    assert_eq!(f, FeeInShares { atoms: 30, collected: 30, junior: 0 });
    // At 1.05: $30 costs ceil(28.571429) = 29 atoms.
    let f = deposit_fee_pay(30, 50, after, 0, 1_050_000_000).unwrap();
    assert_eq!(f, FeeInShares { atoms: 29, collected: 30, junior: 0 });
    // Only 10 deposit atoms left: they pay floor(10 × 1.05) = 10 USD atoms.
    let f = deposit_fee_pay(30, 10, after, 0, 1_050_000_000).unwrap();
    assert_eq!(f, FeeInShares { atoms: 10, collected: 10, junior: 20 });
    // A loss left after the deposit pays nothing.
    let loss = Bucket { shares: 0, usd: -atom };
    assert_eq!(deposit_fee_pay(30, 50, loss, 0, 1_050_000_000).unwrap().atoms, 0);
}

#[test]
fn sources_are_distinct() {
    assert_ne!(FEE_OWED_FROM_DEPOSIT, FEE_OWED_FROM_COLLECT);
}
