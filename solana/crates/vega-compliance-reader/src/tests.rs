use super::*;
use proptest::prelude::*;

const REGISTRY: Key = [9; 32];
const PDA: Key = [7; 32];
const WALLET: Key = [5; 32];
const OTHER: Key = [0xee; 32];
const CASE: CaseId = [0xab; 16];

/// A valid record for `wallet`, every informational field set.
pub(crate) fn record(wallet: &Key, level: u8, case_id: &CaseId) -> Vec<u8> {
    let mut d = vec![0u8; RESTRICTION_LEN];
    d[..8].copy_from_slice(&RESTRICTION_DISCRIMINATOR);
    d[offsets::VERSION] = RESTRICTION_VERSION;
    d[offsets::WALLET..offsets::LEVEL].copy_from_slice(wallet);
    d[offsets::LEVEL] = level;
    d[offsets::CASE_ID..offsets::SET_BY].copy_from_slice(case_id);
    d[offsets::SET_BY..offsets::SET_SLOT].copy_from_slice(&[3; 32]);
    d[offsets::SET_SLOT..offsets::SET_TS].copy_from_slice(&77u64.to_le_bytes());
    d[offsets::SET_TS..offsets::BUMP].copy_from_slice(&(-5i64).to_le_bytes());
    d[offsets::BUMP] = 254;
    d
}

fn read(key: &Key, owner: &Key, data: &[u8]) -> Result<Status, ReadError> {
    read_restriction(AccountView { key, owner, data }, &PDA, &WALLET, &REGISTRY)
}

#[test]
fn layout_constants_are_pinned() {
    assert_eq!(RESTRICTION_LEN, 139);
    assert_eq!(offsets::VERSION, 8);
    assert_eq!(offsets::WALLET, 9);
    assert_eq!(offsets::LEVEL, 41);
    assert_eq!(offsets::CASE_ID, 42);
    assert_eq!(offsets::SET_BY, offsets::CASE_ID + CASE_ID_LEN);
    assert_eq!(offsets::SET_SLOT, 90);
    assert_eq!(offsets::SET_TS, 98);
    assert_eq!(offsets::BUMP, 106);
    assert_eq!(offsets::RESERVED, 107);
    assert_eq!(RESTRICTION_SEED, b"restriction");
    assert_eq!(LEVEL_FREEZE, 1);
}

#[test]
fn an_empty_system_address_is_not_restricted() {
    assert_eq!(
        read(&PDA, &SYSTEM_PROGRAM_ID, &[]),
        Ok(Status::NotRestricted)
    );
}

#[test]
fn a_freeze_record_is_restricted_with_its_case() {
    let d = record(&WALLET, LEVEL_FREEZE, &CASE);
    assert_eq!(
        read(&PDA, &REGISTRY, &d),
        Ok(Status::Restricted {
            level: Level::Freeze,
            case_id: CASE
        })
    );
    assert!(read(&PDA, &REGISTRY, &d).unwrap().is_restricted());
    assert!(!Status::NotRestricted.is_restricted());
}

#[test]
fn an_unknown_level_is_still_a_restriction() {
    let d = record(&WALLET, 2, &CASE);
    assert_eq!(
        read(&PDA, &REGISTRY, &d),
        Ok(Status::Restricted {
            level: Level::Unknown(2),
            case_id: CASE
        })
    );
    let d = record(&WALLET, u8::MAX, &CASE);
    assert!(read(&PDA, &REGISTRY, &d).unwrap().is_restricted());
}

#[test]
fn the_address_is_checked_before_anything_else() {
    // Another wallet's PDA, even an empty one, never reads as "no entry".
    assert_eq!(
        read(&OTHER, &SYSTEM_PROGRAM_ID, &[]),
        Err(ReadError::Address)
    );
    let d = record(&WALLET, LEVEL_FREEZE, &CASE);
    assert_eq!(read(&OTHER, &REGISTRY, &d), Err(ReadError::Address));
}

#[test]
fn each_malformed_record_is_refused_with_its_reason() {
    let good = record(&WALLET, LEVEL_FREEZE, &CASE);
    assert_eq!(
        read(&PDA, &SYSTEM_PROGRAM_ID, &good),
        Err(ReadError::SystemOwnedWithData)
    );
    assert_eq!(
        read(&PDA, &SYSTEM_PROGRAM_ID, &[0]),
        Err(ReadError::SystemOwnedWithData)
    );
    assert_eq!(read(&PDA, &OTHER, &good), Err(ReadError::Owner));
    assert_eq!(read(&PDA, &OTHER, &[]), Err(ReadError::Owner));
    assert_eq!(read(&PDA, &REGISTRY, &[]), Err(ReadError::Length));
    assert_eq!(
        read(&PDA, &REGISTRY, &good[..RESTRICTION_LEN - 1]),
        Err(ReadError::Length)
    );
    let mut long = good.clone();
    long.push(0);
    assert_eq!(read(&PDA, &REGISTRY, &long), Err(ReadError::Length));

    let mut d = good.clone();
    d[0] ^= 1;
    assert_eq!(read(&PDA, &REGISTRY, &d), Err(ReadError::Discriminator));
    let mut d = good.clone();
    d[offsets::VERSION] = 2;
    assert_eq!(read(&PDA, &REGISTRY, &d), Err(ReadError::Version));
    let mut d = good.clone();
    d[offsets::VERSION] = 0;
    assert_eq!(read(&PDA, &REGISTRY, &d), Err(ReadError::Version));
    assert_eq!(
        read(&PDA, &REGISTRY, &record(&OTHER, LEVEL_FREEZE, &CASE)),
        Err(ReadError::Wallet)
    );
    assert_eq!(
        read(&PDA, &REGISTRY, &record(&WALLET, 0, &CASE)),
        Err(ReadError::Level)
    );
    assert_eq!(
        read(&PDA, &REGISTRY, &record(&WALLET, LEVEL_FREEZE, &[0; 16])),
        Err(ReadError::CaseId)
    );
}

#[test]
fn informational_fields_do_not_change_the_reading() {
    let base = record(&WALLET, LEVEL_FREEZE, &CASE);
    let want = read(&PDA, &REGISTRY, &base);
    for i in offsets::SET_BY..RESTRICTION_LEN {
        let mut d = base.clone();
        d[i] ^= 0xff;
        assert_eq!(read(&PDA, &REGISTRY, &d), want, "byte {i}");
    }
}

#[test]
fn level_and_case_helpers() {
    assert!(is_settable_level(LEVEL_FREEZE));
    for b in [0u8, 2, 3, u8::MAX] {
        assert!(!is_settable_level(b));
    }
    assert_eq!(Level::from_byte(0), None);
    assert_eq!(Level::from_byte(1), Some(Level::Freeze));
    assert_eq!(Level::from_byte(9), Some(Level::Unknown(9)));
    for b in 1..=u8::MAX {
        assert_eq!(Level::from_byte(b).unwrap().byte(), b);
    }
    assert!(!is_valid_case_id(&[0; 16]));
    let mut one = [0u8; 16];
    one[15] = 1;
    assert!(is_valid_case_id(&one));
}

proptest! {
    /// No account other than an empty system-owned one at the expected
    /// address ever reads as "not restricted".
    #[test]
    fn only_an_empty_system_account_is_unrestricted(
        key in prop::array::uniform32(any::<u8>()),
        owner_pick in 0u8..3,
        other_owner in prop::array::uniform32(any::<u8>()),
        data in prop::collection::vec(any::<u8>(), 0..300),
        wallet in prop::array::uniform32(any::<u8>()),
        use_pda in any::<bool>(),
    ) {
        let key = if use_pda { PDA } else { key };
        let owner = match owner_pick { 0 => SYSTEM_PROGRAM_ID, 1 => REGISTRY, _ => other_owner };
        let r = read_restriction(AccountView { key: &key, owner: &owner, data: &data }, &PDA, &wallet, &REGISTRY);
        if r == Ok(Status::NotRestricted) {
            prop_assert_eq!(key, PDA);
            prop_assert_eq!(owner, SYSTEM_PROGRAM_ID);
            prop_assert!(data.is_empty());
        }
    }

    /// Any record the program could write reads back exactly.
    #[test]
    fn a_written_record_round_trips(
        wallet in prop::array::uniform32(any::<u8>()),
        level in 1u8..=u8::MAX,
        case_id in prop::array::uniform16(any::<u8>()).prop_filter("non-zero", |c| c.iter().any(|b| *b != 0)),
    ) {
        let d = record(&wallet, level, &case_id);
        let r = read_restriction(AccountView { key: &PDA, owner: &REGISTRY, data: &d }, &PDA, &wallet, &REGISTRY);
        prop_assert_eq!(r, Ok(Status::Restricted { level: Level::from_byte(level).unwrap(), case_id }));
    }

    /// Flipping any byte of the checked header refuses or keeps a
    /// restriction; it never yields "not restricted".
    #[test]
    fn a_corrupted_header_never_unrestricts(i in 0usize..offsets::SET_BY, mask in 1u8..=u8::MAX) {
        let mut d = record(&WALLET, LEVEL_FREEZE, &CASE);
        d[i] ^= mask;
        let r = read(&PDA, &REGISTRY, &d);
        prop_assert_ne!(r, Ok(Status::NotRestricted));
        if i < offsets::LEVEL {
            prop_assert!(r.is_err());
        }
    }
}
