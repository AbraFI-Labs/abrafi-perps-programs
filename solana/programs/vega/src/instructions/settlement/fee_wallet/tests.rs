use super::*;

fn key(n: u8) -> Pubkey {
    Pubkey::new_from_array([n; 32])
}

/// A classic SPL token account image: mint, owner, amount and state byte.
fn token(mint: Pubkey, owner: Pubkey, amount: u64, state: u8) -> Vec<u8> {
    let mut d = vec![0u8; TOKEN_ACCOUNT_LEN];
    d[..32].copy_from_slice(mint.as_ref());
    d[32..64].copy_from_slice(owner.as_ref());
    d[64..72].copy_from_slice(&amount.to_le_bytes());
    d[TOKEN_ACCOUNT_STATE_OFFSET] = state;
    d
}

fn info(k: Pubkey, program: Pubkey, data: Vec<u8>) -> AccountInfo<'static> {
    AccountInfo::new(
        Box::leak(Box::new(k)),
        false,
        true,
        Box::leak(Box::new(1_000_000)),
        Box::leak(data.into_boxed_slice()),
        Box::leak(Box::new(program)),
        false,
        0,
    )
}

const MINT: u8 = 1;
const VAULT: u8 = 2;
const VAULT_AUTHORITY: u8 = 3;
const WALLET: u8 = 4;
const OWNER: u8 = 5;

const ROOT: u8 = 20;
const CONFIG: u8 = 21;
const POOL: u8 = 22;

fn keys() -> FeeKeys {
    FeeKeys { fee_wallet: key(WALLET), root: key(ROOT), config: key(CONFIG), pool: key(POOL) }
}

fn balance(ai: &AccountInfo) -> Option<u64> {
    wallet_balance(ai, &key(MINT), &key(VAULT), &key(VAULT_AUTHORITY), &keys())
}

fn vega_pda(seeds: &[&[u8]]) -> Pubkey {
    Pubkey::find_program_address(seeds, &crate::ID).0
}

fn liquidity_pda(seeds: &[&[u8]]) -> Pubkey {
    Pubkey::find_program_address(seeds, &vega_liquidity::ID).0
}

/// Every token authority Vega or vega-liquidity signs with or records, for
/// the settlement mint `MINT`, root `ROOT` and pool `POOL`, by name.
fn protocol_owners() -> Vec<(&'static str, Pubkey)> {
    let mint = key(MINT);
    let debt_pool = liquidity_pda(&[DEBT_POOL_SEED, mint.as_ref()]);
    vec![
        ("vault authority (argument)", key(VAULT_AUTHORITY)),
        ("vault authority (seeds)", vega_pda(&[VAULT_AUTHORITY_SEED])),
        ("root", key(ROOT)),
        ("config", key(CONFIG)),
        ("default", Pubkey::default()),
        ("insurance-fund authority", vega_pda(&[INSURANCE_FUND_AUTHORITY_SEED, key(POOL).as_ref()])),
        ("liquidity caller", vega_pda(&[VEGA_LIQUIDITY_CALLER_SEED])),
        ("recovery ledger", vega_pda(&[COLLATERAL_RECOVERY_SEED, key(ROOT).as_ref(), mint.as_ref()])),
        ("debt pool", debt_pool),
        ("debt-pool authority", liquidity_pda(&[POOL_AUTHORITY_SEED, debt_pool.as_ref()])),
        ("debt-pool pull authority", liquidity_pda(&[PULL_AUTHORITY_SEED, debt_pool.as_ref()])),
    ]
}

/// A wallet owned by any protocol authority cannot receive fees: they would
/// land in another ledger's vault (or with a key only a program signs for).
#[test]
fn a_wallet_owned_by_a_protocol_authority_is_none() {
    // The vault authority is the seed-bound account the instruction passes
    // (here a stand-in key), so its derivation is not repeated.
    for (name, owner) in protocol_owners() {
        if name == "vault authority (seeds)" {
            continue;
        }
        let w = info(key(WALLET), spl::SPL_TOKEN_PROGRAM_ID, token(key(MINT), owner, 0, 1));
        assert_eq!(balance(&w), None, "{name}");
    }
    // Another pool's insurance authority is not this pool's: it is only
    // refused at the pool it belongs to.
    let other = vega_pda(&[INSURANCE_FUND_AUTHORITY_SEED, key(23).as_ref()]);
    let w = info(key(WALLET), spl::SPL_TOKEN_PROGRAM_ID, token(key(MINT), other, 5, 1));
    assert_eq!(balance(&w), Some(5));
}

#[test]
fn a_usable_wallet_reports_its_balance() {
    let w = info(key(WALLET), spl::SPL_TOKEN_PROGRAM_ID, token(key(MINT), key(OWNER), 77, 1));
    assert_eq!(balance(&w), Some(77));
}

#[test]
fn a_wallet_that_cannot_receive_is_none() {
    let ok = || token(key(MINT), key(OWNER), 0, 1);
    // Frozen, uninitialised.
    for state in [0u8, 2] {
        let w = info(key(WALLET), spl::SPL_TOKEN_PROGRAM_ID, token(key(MINT), key(OWNER), 0, state));
        assert_eq!(balance(&w), None, "state {state}");
    }
    // Another mint.
    let w = info(key(WALLET), spl::SPL_TOKEN_PROGRAM_ID, token(key(9), key(OWNER), 0, 1));
    assert_eq!(balance(&w), None);
    // Token-2022, the System program (a closed account), Vega itself.
    for program in [spl::SPL_TOKEN_2022_PROGRAM_ID, anchor_lang::system_program::ID, crate::ID] {
        let w = info(key(WALLET), program, ok());
        assert_eq!(balance(&w), None, "{program}");
    }
    // Wrong length (a Token-2022 account with extensions is longer).
    let mut long = ok();
    long.push(0);
    let w = info(key(WALLET), spl::SPL_TOKEN_PROGRAM_ID, long);
    assert_eq!(balance(&w), None);
    let w = info(key(WALLET), spl::SPL_TOKEN_PROGRAM_ID, vec![]);
    assert_eq!(balance(&w), None);
    // The pool vault itself, and an account owned by the vault authority.
    let w = info(key(VAULT), spl::SPL_TOKEN_PROGRAM_ID, ok());
    assert_eq!(balance(&w), None);
    let w = info(
        key(WALLET),
        spl::SPL_TOKEN_PROGRAM_ID,
        token(key(MINT), key(VAULT_AUTHORITY), 0, 1),
    );
    assert_eq!(balance(&w), None);
}

fn code<T: std::fmt::Debug>(r: Result<T>) -> u32 {
    match r {
        Err(Error::AnchorError(e)) => e.error_code_number,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_stored_wallet_must_be_usable_and_not_vega_owned() {
    let invalid = u32::from(SettlementError::FeeWalletInvalid);
    let (root, config) = (key(20), key(21));
    let check = |owner: Pubkey, state: u8, program: Pubkey| {
        let w = info(key(WALLET), program, token(key(MINT), owner, 0, state));
        require_valid_fee_wallet(&w, &key(MINT), &root, &config)
    };
    check(key(OWNER), 1, spl::SPL_TOKEN_PROGRAM_ID).unwrap();
    assert_eq!(code(check(key(OWNER), 2, spl::SPL_TOKEN_PROGRAM_ID)), invalid);
    assert_eq!(code(check(key(OWNER), 1, spl::SPL_TOKEN_2022_PROGRAM_ID)), invalid);
    let (vault_authority, _) = Pubkey::find_program_address(&[VAULT_AUTHORITY_SEED], &crate::ID);
    for owner in [vault_authority, root, config, Pubkey::default()] {
        assert_eq!(code(check(owner, 1, spl::SPL_TOKEN_PROGRAM_ID)), invalid, "{owner}");
    }
    let other_mint = info(key(WALLET), spl::SPL_TOKEN_PROGRAM_ID, token(key(9), key(OWNER), 0, 1));
    assert_eq!(code(require_valid_fee_wallet(&other_mint, &key(MINT), &root, &config)), invalid);
}

/// At store time every protocol authority but the per-pool insurance one
/// (checked at every send, where the pool is known) is refused as owner,
/// and so are the known protocol vaults of the mint by address.
#[test]
fn a_stored_wallet_is_not_a_protocol_vault() {
    let invalid = u32::from(SettlementError::FeeWalletInvalid);
    let (root, config, mint) = (key(ROOT), key(CONFIG), key(MINT));
    let store = |wallet: Pubkey, owner: Pubkey| {
        let w = info(wallet, spl::SPL_TOKEN_PROGRAM_ID, token(mint, owner, 0, 1));
        require_valid_fee_wallet(&w, &mint, &root, &config)
    };
    for (name, owner) in protocol_owners() {
        if name == "vault authority (argument)"
            || name == "insurance-fund authority"
            || name == "legacy insurance authority"
        {
            continue;
        }
        assert_eq!(code(store(key(WALLET), owner)), invalid, "{name}");
    }
    let debt_pool = liquidity_pda(&[DEBT_POOL_SEED, mint.as_ref()]);
    let lending_vault = liquidity_pda(&[POOL_VAULT_SEED, debt_pool.as_ref()]);
    let recovery = vega_pda(&[COLLATERAL_RECOVERY_SEED, root.as_ref(), mint.as_ref()]);
    let recovery_vault = vega_pda(&[COLLATERAL_RECOVERY_VAULT_SEED, recovery.as_ref()]);
    // Even with an ordinary owner recorded, the vault addresses are refused.
    assert_eq!(code(store(lending_vault, key(OWNER))), invalid);
    assert_eq!(code(store(recovery_vault, key(OWNER))), invalid);
    store(key(WALLET), key(OWNER)).unwrap();
}

