use super::*;

#[test]
fn locked_parts_repay_what_is_owed_and_release_the_rest() {
    // Everything payable: nothing released.
    assert_eq!(
        split_locked(500, 5, 500, 5).unwrap(),
        Applied { loan: 500, auction_fee: 5, released: 0 }
    );
    // A deposit repaid 200 of the loan since: 200 of the locked loan part
    // goes back to free cash.
    assert_eq!(
        split_locked(500, 5, 300, 5).unwrap(),
        Applied { loan: 300, auction_fee: 5, released: 200 }
    );
    // The line owes nothing: all of the loan part is released, the fee paid.
    assert_eq!(
        split_locked(500, 5, 0, 5).unwrap(),
        Applied { loan: 0, auction_fee: 5, released: 500 }
    );
    assert_eq!(split_locked(0, 0, 0, 0).unwrap(), Applied::default());
    assert!(split_locked(u64::MAX, 1, 0, 0).is_err(), "checked sum");
}
