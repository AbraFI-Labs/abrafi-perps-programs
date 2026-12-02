use super::*;
use crate::test_support::info;
use settlement_rate::layout::{MINT_LEN, SPL_TOKEN_PROGRAM_ID, TOKEN_ACCOUNT_LEN};

pub(crate) fn code(e: Error) -> u32 {
    match e {
        Error::AnchorError(a) => a.error_code_number,
        Error::ProgramError(p) => panic!("unexpected program error {p:?}"),
    }
}

pub(crate) fn token_program() -> Pubkey {
    Pubkey::new_from_array(SPL_TOKEN_PROGRAM_ID)
}

pub(crate) const STATE: Pubkey = Pubkey::new_from_array([1; 32]);
pub(crate) const USDAF: Pubkey = Pubkey::new_from_array([2; 32]);
pub(crate) const VAULT: Pubkey = Pubkey::new_from_array([3; 32]);
pub(crate) const SUSDAF: Pubkey = Pubkey::new_from_array([4; 32]);

pub(crate) fn mint_data(authority: Option<Pubkey>, supply: u64, decimals: u8) -> Vec<u8> {
    let mut d = vec![0u8; MINT_LEN];
    if let Some(a) = authority {
        d[..4].copy_from_slice(&1u32.to_le_bytes());
        d[4..36].copy_from_slice(a.as_ref());
    }
    d[36..44].copy_from_slice(&supply.to_le_bytes());
    d[44] = decimals;
    d[45] = 1;
    d
}

pub(crate) fn vault_data(mint: Pubkey, owner: Pubkey, amount: u64) -> Vec<u8> {
    let mut d = vec![0u8; TOKEN_ACCOUNT_LEN];
    d[..32].copy_from_slice(mint.as_ref());
    d[32..64].copy_from_slice(owner.as_ref());
    d[64..72].copy_from_slice(&amount.to_le_bytes());
    d[108] = 1;
    d
}

/// A bound rate account at `anchor`, settings at the approved defaults.
pub(crate) fn rate(anchor: u64) -> SettlementRate {
    SettlementRate {
        version: SETTLEMENT_RATE_VERSION,
        bump: 255,
        staking_program: crate::constants::SUSDAF_PROGRAM_ID,
        staking_state: STATE,
        usdaf_mint: USDAF,
        staking_vault: VAULT,
        susdaf_mint: SUSDAF,
        offset: 1_000_000,
        anchor,
        anchor_ts: 0,
        growth_base: anchor,
        max_growth_bps_per_year: 2_500,
        max_step_bps: 50,
        min_refresh_secs: 3_600,
        max_drop_bps: 100,
        last_read: anchor,
        last_read_ts: 0,
        alarm: false,
        broken_since_ts: 0,
        broken_ended_ts: 0,
        not_valid_since_ts: 0,
        not_valid_ended_ts: 0,
        reserved: [0; 24],
    }
}

fn encoded(r: &SettlementRate) -> Vec<u8> {
    let mut b = vec![];
    r.try_serialize(&mut b).unwrap();
    b
}

fn root() -> Pubkey {
    Pubkey::new_from_array([0x77; 32])
}

fn canonical(r: &mut SettlementRate) -> Pubkey {
    let (key, bump) =
        Pubkey::find_program_address(&[SETTLEMENT_RATE_SEED, root().as_ref()], &crate::ID);
    r.bump = bump;
    key
}

#[test]
fn len_is_the_serialized_size() {
    assert_eq!(encoded(&rate(1)).len(), SettlementRate::LEN);
    assert_eq!(SettlementRate::LEN, 285);
}

#[test]
fn shared_constants_match_the_program() {
    assert_eq!(
        SPL_TOKEN_PROGRAM_ID,
        crate::spl::SPL_TOKEN_PROGRAM_ID.to_bytes()
    );
    assert_eq!(
        Pubkey::new_from_array(settlement_rate::layout::ASSOCIATED_TOKEN_PROGRAM_ID),
        anchor_lang::pubkey!("ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL")
    );
    // The canonical vault of the mainnet staking state is the recorded vault.
    let state = anchor_lang::pubkey!("DgxFn9RHndaPdRx9y7LC6XBTbVWQzhqWYGc1oxi5T3Ed");
    let usdaf = anchor_lang::pubkey!("usdajSQuzPmUpxHwRRk6ybYTYSgdhqUNhqDLLaaBULP");
    assert_eq!(
        crate::instructions::admin::settlement_rate::canonical_vault(&state, &usdaf),
        anchor_lang::pubkey!("FJJPuLnJZRi7kBXzX6PttpFm9z7CSU2zQZWt9esbmvFe")
    );
    let hash = solana_sha256_hasher::hash(b"account:ProgramState").to_bytes();
    assert_eq!(
        &hash[..8],
        &settlement_rate::layout::STAKING_STATE_DISCRIMINATOR
    );
    assert_eq!(
        crate::constants::SUSDAF_PROGRAM_ID.to_string(),
        "99ZRn7SKrbSz5Koaa29bG5Wce8dQF3rkEG7LFNKPnXf8"
    );
}

#[test]
fn load_checked_accepts_the_canonical_account() {
    let mut r = rate(1_000_000_000);
    let key = canonical(&mut r);
    let a = info(key, crate::ID, encoded(&r));
    let got = SettlementRate::load_checked(&a, &root()).unwrap();
    assert_eq!(got.anchor, 1_000_000_000);
}

/// Another root's address, another owner, a wrong length,
/// discriminator or version; an account not created yet.
#[test]
fn load_checked_refusals() {
    let mut r = rate(1_000_000_000);
    let key = canonical(&mut r);
    let other_root = Pubkey::new_from_array([0x78; 32]);
    let a = info(key, crate::ID, encoded(&r));
    assert_eq!(
        code(SettlementRate::load_checked(&a, &other_root).unwrap_err()),
        9220
    );
    let wrong_owner = info(key, Pubkey::new_from_array([5; 32]), encoded(&r));
    assert_eq!(
        code(SettlementRate::load_checked(&wrong_owner, &root()).unwrap_err()),
        9220
    );
    let mut short = encoded(&r);
    short.pop();
    assert_eq!(
        code(SettlementRate::load_checked(&info(key, crate::ID, short), &root()).unwrap_err()),
        9220
    );
    let mut bad_disc = encoded(&r);
    bad_disc[0] ^= 1;
    assert_eq!(
        code(SettlementRate::load_checked(&info(key, crate::ID, bad_disc), &root()).unwrap_err()),
        9220
    );
    let mut v2 = r.clone();
    v2.version = 2;
    assert_eq!(
        code(
            SettlementRate::load_checked(&info(key, crate::ID, encoded(&v2)), &root()).unwrap_err()
        ),
        9220
    );
    // A non-canonical bump gives another address.
    let mut bumped = r.clone();
    bumped.bump = bumped.bump.wrapping_sub(1);
    assert_eq!(
        code(
            SettlementRate::load_checked(&info(key, crate::ID, encoded(&bumped)), &root())
                .unwrap_err()
        ),
        9220
    );
    // Not initialised.
    let empty = info(key, anchor_lang::system_program::ID, vec![]);
    assert_eq!(
        code(SettlementRate::load_checked(&empty, &root()).unwrap_err()),
        8000
    );
    // An empty account at any other key is the wrong account, not an
    // unbound rate.
    let empty_elsewhere = info(
        Pubkey::new_from_array([0x42; 32]),
        anchor_lang::system_program::ID,
        vec![],
    );
    assert_eq!(
        code(SettlementRate::load_checked(&empty_elsewhere, &root()).unwrap_err()),
        9220
    );
    // A system-owned account with data is not "uninitialised".
    let funded = info(key, anchor_lang::system_program::ID, vec![1]);
    assert_eq!(
        code(SettlementRate::load_checked(&funded, &root()).unwrap_err()),
        9220
    );
}

fn vault(amount: u64) -> AccountInfo<'static> {
    info(VAULT, token_program(), vault_data(USDAF, STATE, amount))
}

fn mint(supply: u64) -> AccountInfo<'static> {
    info(SUSDAF, token_program(), mint_data(Some(STATE), supply, 6))
}

/// The live mainnet values give 1.047413367.
#[test]
fn read_valid_alarm_and_broken() {
    let r = rate(1_047_413_367);
    let got = r
        .read(&vault(12_166_067_822_855), &mint(11_615_345_146_030))
        .unwrap();
    assert_eq!(
        (got.read, got.rate, got.state),
        (
            1_047_413_367,
            1_047_413_367,
            settlement_rate::guard::RateState::Valid
        )
    );
    // A 5 % removal: Alarm at the reading.
    let got = r
        .read(
            &vault(12_166_067_822_855 - 608_303_391_142),
            &mint(11_615_345_146_030),
        )
        .unwrap();
    assert_eq!(got.state, settlement_rate::guard::RateState::Alarm);
    // No supply, no balance.
    assert_eq!(code(r.read(&vault(10), &mint(0)).unwrap_err()), 8000);
    assert_eq!(code(r.read(&vault(0), &mint(10)).unwrap_err()), 8000);
}

/// Through Vega, each refused source is 9220; a frozen
/// vault still reads.
#[test]
fn read_refuses_unbound_accounts() {
    let r = rate(1_000_000_000);
    let other = Pubkey::new_from_array([9; 32]);
    let token_2022 = crate::spl::SPL_TOKEN_2022_PROGRAM_ID;
    let cases: Vec<(AccountInfo<'static>, AccountInfo<'static>)> = vec![
        (
            info(other, token_program(), vault_data(USDAF, STATE, 1)),
            mint(1),
        ),
        (
            info(VAULT, token_2022, vault_data(USDAF, STATE, 1)),
            mint(1),
        ),
        (
            info(VAULT, token_program(), vault_data(SUSDAF, STATE, 1)),
            mint(1),
        ),
        (
            info(VAULT, token_program(), vault_data(USDAF, other, 1)),
            mint(1),
        ),
        (
            vault(1),
            info(other, token_program(), mint_data(Some(STATE), 1, 6)),
        ),
        (
            vault(1),
            info(SUSDAF, token_2022, mint_data(Some(STATE), 1, 6)),
        ),
        (
            vault(1),
            info(SUSDAF, token_program(), mint_data(Some(STATE), 1, 9)),
        ),
        // The mint authority moved away from the staking state.
        (
            vault(1),
            info(SUSDAF, token_program(), mint_data(Some(other), 1, 6)),
        ),
        (
            vault(1),
            info(SUSDAF, token_program(), mint_data(None, 1, 6)),
        ),
    ];
    for (i, (v, m)) in cases.iter().enumerate() {
        assert_eq!(code(r.read(v, m).unwrap_err()), 9220, "case {i}");
    }
    let mut frozen = vault_data(USDAF, STATE, 1_000_000);
    frozen[108] = 2;
    assert!(r
        .read(&info(VAULT, token_program(), frozen), &mint(1_000_000))
        .is_ok());
}

/// `try_read` returns a Broken reading instead of refusing it, and still
/// refuses an unbound account.
#[test]
fn try_read_returns_broken() {
    let r = rate(1_000_000_000);
    assert_eq!(
        r.try_read(&vault(10), &mint(0)).unwrap(),
        Err(settlement_rate::guard::Broken::NoSupply)
    );
    assert_eq!(
        r.try_read(&vault(0), &mint(10)).unwrap(),
        Err(settlement_rate::guard::Broken::NoBalance)
    );
    assert!(r
        .try_read(&vault(1_000_000), &mint(1_000_000))
        .unwrap()
        .is_ok());
    let other = info(
        Pubkey::new_from_array([9; 32]),
        token_program(),
        vault_data(USDAF, STATE, 1),
    );
    assert_eq!(code(r.try_read(&other, &mint(1)).unwrap_err()), 9220);
}

/// A block starts at its first recorded reading and ends at the first
/// recorded reading outside it; a reading that changes nothing is reported.
#[test]
fn rate_marks_record_each_block_once() {
    use settlement_rate::guard::RateState::{Alarm, Valid};
    let mut r = rate(1);
    assert!(!r.note_state(Some(Valid), 10));
    assert_eq!(r.blocks(), RateBlocks::default());
    // Broken at 100: both blocks start.
    assert!(r.note_state(None, 100));
    assert!(!r.note_state(None, 150));
    assert_eq!((r.broken_since_ts, r.not_valid_since_ts), (100, 100));
    // Alarm at 200: Broken is over, not-Valid goes on.
    assert!(r.note_state(Some(Alarm), 200));
    assert_eq!((r.broken_since_ts, r.broken_ended_ts), (0, 200));
    assert_eq!((r.not_valid_since_ts, r.not_valid_ended_ts), (100, 0));
    assert!(!r.note_state(Some(Alarm), 250));
    // Valid at 300: everything is over.
    assert!(r.note_state(Some(Valid), 300));
    assert_eq!(
        r.blocks(),
        RateBlocks {
            broken_since_ts: 0,
            broken_ended_ts: 200,
            not_valid_since_ts: 0,
            not_valid_ended_ts: 300,
        }
    );
    // The marks survive a round trip and keep the account's length.
    let b = encoded(&r);
    assert_eq!(b.len(), SettlementRate::LEN);
    let back = SettlementRate::try_deserialize(&mut &b[..]).unwrap();
    assert_eq!(back.blocks(), r.blocks());
}

/// The curve restarts at the recorded end, at `now` while a block's end is
/// not recorded, and never for a class the sale does not wait for.
#[test]
fn rate_marks_give_the_time_buyers_came_back() {
    let none = RateBlocks::default();
    assert_eq!(none.unblocked_ts(false, 500), 0);
    assert!(!none.blocked_since(true, 0));
    let alarm_over = RateBlocks {
        not_valid_ended_ts: 300,
        ..RateBlocks::default()
    };
    // A voluntary lot waited for the Alarm, a forced one did not.
    assert_eq!(alarm_over.unblocked_ts(true, 500), 300);
    assert_eq!(alarm_over.unblocked_ts(false, 500), 0);
    assert!(alarm_over.blocked_since(true, 299));
    assert!(!alarm_over.blocked_since(true, 300));
    assert!(!alarm_over.blocked_since(false, 0));
    let broken_now = RateBlocks {
        broken_since_ts: 400,
        not_valid_since_ts: 400,
        ..RateBlocks::default()
    };
    assert_eq!(broken_now.unblocked_ts(false, 500), 500);
    assert_eq!(broken_now.unblocked_ts(true, 500), 500);
    assert!(broken_now.blocked_since(false, 450));
}
