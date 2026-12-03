use super::*;

fn consent() -> BorrowConsent {
    BorrowConsent {
        version: BORROW_CONSENT_VERSION,
        bump: 255,
        vega_state: Pubkey::new_unique(),
        trader_account: Pubkey::new_unique(),
        owner: Pubkey::new_unique(),
        authorized_limit: 1_000,
        updated_ts: 0,
        expires_ts: 0,
        seq: 1,
        cash_pool: Pubkey::default(),
    }
}

#[test]
fn size_is_pinned() {
    assert_eq!(BorrowConsent::LEN, 8 + 1 + 1 + 32 * 3 + 8 + 8 + 8 + 8 + 32);
    assert_eq!(BorrowConsent::LEN, 170);
    assert_eq!(BORROW_CONSENT_VERSION, 4);
}

#[test]
fn no_expiry_never_expires() {
    let c = consent();
    assert!(!c.expired(i64::MIN) && !c.expired(0) && !c.expired(i64::MAX));
}

#[test]
fn the_expiry_second_is_expired() {
    let c = BorrowConsent {
        expires_ts: 1_000,
        ..consent()
    };
    assert!(!c.expired(999));
    assert!(c.expired(1_000));
    assert!(c.expired(1_001));
}

#[test]
fn the_limit_expiry_and_seq_round_trip_at_their_offsets() {
    let c = BorrowConsent {
        authorized_limit: 0x1112_1314_1516_1718,
        expires_ts: 0x0102_0304_0506_0708,
        seq: 0x2122_2324_2526_2728,
        cash_pool: Pubkey::new_from_array([0x31; 32]),
        ..consent()
    };
    let mut data = Vec::new();
    c.try_serialize(&mut data).unwrap();
    assert_eq!(data.len(), BorrowConsent::LEN);
    // discriminator 8, version 1, bump 1, three keys 96: A at 106.
    assert_eq!(&data[106..114], &0x1112_1314_1516_1718u64.to_le_bytes());
    assert_eq!(&data[122..130], &0x0102_0304_0506_0708i64.to_le_bytes());
    assert_eq!(
        &data[BorrowConsent::LEN - 40..BorrowConsent::LEN - 32],
        &0x2122_2324_2526_2728u64.to_le_bytes()
    );
    assert_eq!(&data[BorrowConsent::LEN - 32..], &[0x31; 32]);
    assert_eq!(
        BorrowConsent::try_deserialize(&mut data.as_slice()).unwrap(),
        c
    );
}

#[test]
fn a_line_belongs_to_the_first_pool_that_uses_it() {
    let (one, two) = (Pubkey::new_unique(), Pubkey::new_unique());
    let mut c = consent();
    // Unbound: any pool may use it; the first use binds it.
    assert!(c.allows_pool(&one) && c.allows_pool(&two));
    assert!(c.bind_pool(&one), "first use binds");
    assert_eq!(c.cash_pool, one);
    assert!(!c.bind_pool(&one), "already bound: nothing to write");
    assert!(c.allows_pool(&one));
    assert!(!c.allows_pool(&two), "another pool is not allowed");
    // A rebind (the caller found the line empty) moves it.
    assert!(c.bind_pool(&two));
    assert_eq!(c.cash_pool, two);
    assert!(!c.allows_pool(&one));
}
