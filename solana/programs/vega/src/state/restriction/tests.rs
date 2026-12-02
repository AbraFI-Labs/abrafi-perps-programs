use super::*;
use crate::errors::ComplianceError;
use vega_compliance_reader::{
    offsets, LEVEL_FREEZE, RESTRICTION_DISCRIMINATOR, RESTRICTION_LEN, RESTRICTION_VERSION,
};

fn code(r: Result<()>) -> u32 {
    match r {
        Ok(()) => 0,
        Err(anchor_lang::error::Error::AnchorError(e)) => e.error_code_number,
        Err(e) => panic!("unexpected error {e:?}"),
    }
}

const BINDING: u32 = 9711;
const RESTRICTED: u32 = 9712;

fn record(wallet: &Pubkey, level: u8) -> Vec<u8> {
    let mut d = vec![0u8; RESTRICTION_LEN];
    d[..8].copy_from_slice(&RESTRICTION_DISCRIMINATOR);
    d[offsets::VERSION] = RESTRICTION_VERSION;
    d[offsets::WALLET..offsets::LEVEL].copy_from_slice(wallet.as_ref());
    d[offsets::LEVEL] = level;
    d[offsets::CASE_ID] = 7;
    d
}

fn run(key: &Pubkey, owner: &Pubkey, data: &[u8], wallet: &Pubkey) -> u32 {
    code(check(
        key,
        owner,
        data,
        wallet,
        &restriction_address(wallet),
    ))
}

#[test]
fn error_codes_are_the_reserved_ones() {
    assert_eq!(u32::from(ComplianceError::RestrictionBinding), BINDING);
    assert_eq!(u32::from(ComplianceError::WalletRestricted), RESTRICTED);
}

#[test]
fn address_is_the_registry_pda_of_the_wallet() {
    let wallet = Pubkey::new_unique();
    let (expected, _) = Pubkey::find_program_address(
        &[b"restriction", wallet.as_ref()],
        &VEGA_COMPLIANCE_PROGRAM_ID,
    );
    assert_eq!(restriction_address(&wallet), expected);
    assert_ne!(
        restriction_address(&wallet),
        restriction_address(&Pubkey::new_unique())
    );
}

#[test]
fn empty_address_is_unrestricted() {
    let wallet = Pubkey::new_unique();
    let pda = restriction_address(&wallet);
    assert_eq!(run(&pda, &system_program::ID, &[], &wallet), 0);
}

#[test]
fn random_empty_system_account_is_not_the_record() {
    // An empty account passes only at the wallet's own registry address.
    let wallet = Pubkey::new_unique();
    assert_eq!(
        run(&Pubkey::new_unique(), &system_program::ID, &[], &wallet),
        BINDING
    );
    // Another wallet's empty address does not stand in for this one.
    let other = restriction_address(&Pubkey::new_unique());
    assert_eq!(run(&other, &system_program::ID, &[], &wallet), BINDING);
    // Nor does the same seeds' address under another program.
    let (foreign, _) = Pubkey::find_program_address(&[b"restriction", wallet.as_ref()], &crate::ID);
    assert_eq!(run(&foreign, &system_program::ID, &[], &wallet), BINDING);
}

#[test]
fn non_canonical_bump_address_is_binding() {
    // The wallet's seeds under the registry with a lower, non-canonical bump
    // give a valid program address the registry would never use: it is not
    // the record, empty or not. Only the canonical (found) bump counts.
    let wallet = Pubkey::new_unique();
    let reg = VEGA_COMPLIANCE_PROGRAM_ID;
    let (canonical, bump) = Pubkey::find_program_address(&[b"restriction", wallet.as_ref()], &reg);
    let other = (0..bump)
        .rev()
        .find_map(|b| {
            Pubkey::create_program_address(&[b"restriction", wallet.as_ref(), &[b]], &reg).ok()
        })
        .expect("a lower bump that gives a program address");
    assert_ne!(other, canonical);
    assert_eq!(run(&other, &system_program::ID, &[], &wallet), BINDING);
    assert_eq!(
        run(&other, &reg, &record(&wallet, LEVEL_FREEZE), &wallet),
        BINDING
    );
}

#[test]
fn record_of_any_level_is_restricted() {
    let wallet = Pubkey::new_unique();
    let pda = restriction_address(&wallet);
    let reg = VEGA_COMPLIANCE_PROGRAM_ID;
    assert_eq!(
        run(&pda, &reg, &record(&wallet, LEVEL_FREEZE), &wallet),
        RESTRICTED
    );
    // A level this build does not know still refuses.
    assert_eq!(run(&pda, &reg, &record(&wallet, 2), &wallet), RESTRICTED);
    assert_eq!(run(&pda, &reg, &record(&wallet, 255), &wallet), RESTRICTED);
}

#[test]
fn record_at_another_address_is_binding_not_restricted() {
    // A valid record moved to an address that is not the wallet's PDA.
    let wallet = Pubkey::new_unique();
    let reg = VEGA_COMPLIANCE_PROGRAM_ID;
    assert_eq!(
        run(
            &Pubkey::new_unique(),
            &reg,
            &record(&wallet, LEVEL_FREEZE),
            &wallet
        ),
        BINDING
    );
}

#[test]
fn malformed_record_fails_closed() {
    let wallet = Pubkey::new_unique();
    let pda = restriction_address(&wallet);
    let reg = VEGA_COMPLIANCE_PROGRAM_ID;
    let good = record(&wallet, LEVEL_FREEZE);
    // System-owned with data.
    assert_eq!(run(&pda, &system_program::ID, &good, &wallet), BINDING);
    assert_eq!(run(&pda, &system_program::ID, &[0], &wallet), BINDING);
    // Owned by another program (Vega itself, a random one).
    assert_eq!(run(&pda, &crate::ID, &good, &wallet), BINDING);
    assert_eq!(run(&pda, &Pubkey::new_unique(), &good, &wallet), BINDING);
    // Registry-owned but empty, short or long.
    assert_eq!(run(&pda, &reg, &[], &wallet), BINDING);
    assert_eq!(
        run(&pda, &reg, &good[..RESTRICTION_LEN - 1], &wallet),
        BINDING
    );
    let mut long = good.clone();
    long.push(0);
    assert_eq!(run(&pda, &reg, &long, &wallet), BINDING);
    let mutate = |at: usize, v: u8| {
        let mut d = good.clone();
        d[at] = v;
        d
    };
    // Discriminator, version (an upgraded layout), wallet, level 0, case ID 0.
    assert_eq!(run(&pda, &reg, &mutate(0, good[0] ^ 1), &wallet), BINDING);
    assert_eq!(
        run(&pda, &reg, &mutate(offsets::VERSION, 2), &wallet),
        BINDING
    );
    assert_eq!(
        run(
            &pda,
            &reg,
            &mutate(offsets::WALLET, good[offsets::WALLET] ^ 1),
            &wallet
        ),
        BINDING
    );
    assert_eq!(
        run(&pda, &reg, &mutate(offsets::LEVEL, 0), &wallet),
        BINDING
    );
    assert_eq!(
        run(&pda, &reg, &mutate(offsets::CASE_ID, 0), &wallet),
        BINDING
    );
}

#[test]
fn record_of_another_wallet_at_this_address_is_binding() {
    let wallet = Pubkey::new_unique();
    let other = Pubkey::new_unique();
    let pda = restriction_address(&wallet);
    assert_eq!(
        run(
            &pda,
            &VEGA_COMPLIANCE_PROGRAM_ID,
            &record(&other, LEVEL_FREEZE),
            &wallet
        ),
        BINDING
    );
}

/// The status read used where a restricted wallet passes under a further
/// condition: false for the empty address, true for a record of any level,
/// and the same `RestrictionBinding` as the refusing read for anything else.
#[test]
fn status_read_matches_the_refusing_read() {
    let wallet = Pubkey::new_unique();
    let pda = restriction_address(&wallet);
    let reg = VEGA_COMPLIANCE_PROGRAM_ID;
    let status = |key: &Pubkey, owner: &Pubkey, data: &[u8]| {
        restricted(key, owner, data, &wallet, &pda).map_err(|e| match e {
            anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
            e => panic!("unexpected error {e:?}"),
        })
    };
    let system = anchor_lang::system_program::ID;
    assert_eq!(status(&pda, &system, &[]), Ok(false));
    assert_eq!(status(&pda, &reg, &record(&wallet, LEVEL_FREEZE)), Ok(true));
    assert_eq!(status(&pda, &reg, &record(&wallet, 255)), Ok(true));
    assert_eq!(
        status(&Pubkey::new_unique(), &reg, &record(&wallet, LEVEL_FREEZE)),
        Err(BINDING)
    );
    assert_eq!(status(&pda, &reg, &record(&wallet, LEVEL_FREEZE)[..10]), Err(BINDING));
}
