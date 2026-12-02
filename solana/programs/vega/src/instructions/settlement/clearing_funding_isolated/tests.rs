use super::*;
#[test]
fn exact_transfer_preserves_opposing_signs_and_one_unit() {
    let a = FundingCashState {
        cash_numerator: 1,
        remainder: -1,
    };
    let b = FundingCashState {
        cash_numerator: -1,
        remainder: 1,
    };
    let (a, b) = transfer(a, b, 1).unwrap();
    assert_eq!((a.cash_numerator, a.remainder), (0, 999998));
    assert_eq!((b.cash_numerator, b.remainder), (0, -999998));
    assert!(exact(FundingCashState {
        cash_numerator: i128::MAX,
        remainder: 0
    })
    .is_err());
}

#[test]
fn exact_release_wide_product_and_fractional_residue() {
    assert_eq!(
        release(i128::MAX, 2, 3).unwrap(),
        113427455640312821154458202477256070484
    );
    assert_eq!(release(1_000_001, 1, 3).unwrap(), 333333);
}

#[test]
fn companion_wire_contract() {
    use anchor_lang::{AccountSerialize, Discriminator};
    let p = FundingCompartmentCarry {
        version: 1,
        units: 1,
        epoch: 7,
        pool: Pubkey::new_unique(),
        trader_account: Pubkey::new_unique(),
        portfolio: Pubkey::new_unique(),
        isolated_carry: [0; 8],
        bump: 253,
    };
    let mut wire = vec![];
    p.try_serialize(&mut wire).unwrap();
    assert_eq!(wire.len(), 243);
    assert_eq!(
        FundingCompartmentCarry::DISCRIMINATOR,
        &[222, 183, 58, 150, 146, 33, 21, 190]
    );
    assert_eq!(wire[242], 253);
}
