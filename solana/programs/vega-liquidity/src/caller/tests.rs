use super::*;
use crate::state::{DebtParams, LineParams};

fn config(vega_caller: Pubkey) -> LiquidityConfig {
    LiquidityConfig {
        version: 1,
        bump: 0,
        admin: Pubkey::default(),
        pending_admin: Pubkey::default(),
        pause_authority: Pubkey::default(),
        pending_pause_authority: Pubkey::default(),
        treasury: Pubkey::default(),
        pending_treasury: Pubkey::default(),
        settlement_mint: Pubkey::default(),
        settlement_token_program: Pubkey::default(),
        vega_caller,
        vega_vault_authority: Pubkey::default(),
        vega_settlement_vault: Pubkey::default(),
        interface_version: 1,
        global_paused: false,
        debt_paused: false,
        auction_paused: false,
        borrow_enabled: false,
        auction_enabled: false,
        liquidation_use_enabled: false,
        debt_params: DebtParams::default(),
        auto_repay_enabled: false,
        reserve_enabled: false,
        settle_reassess_enabled: true,
        line_params: LineParams::default(),
        sale_liquidation_fee_bps: 0,
        auction_fee_bps: 0,
        auctions_resumed_ts: 0,
        reserved: [0; 94],
    }
}

fn check(config: &LiquidityConfig, key: Pubkey, signer: bool) -> Result<()> {
    let mut lamports = 0u64;
    let mut data: [u8; 0] = [];
    let owner = Pubkey::default();
    let info = AccountInfo::new(
        &key,
        signer,
        false,
        &mut lamports,
        &mut data,
        &owner,
        false,
        0,
    );
    require_vega_caller(config, &info)
}

fn is_invalid_caller(r: Result<()>) -> bool {
    matches!(r, Err(Error::AnchorError(e)) if e.error_code_number == u32::from(LiquidityError::InvalidCaller))
}

#[test]
fn caller_is_the_vega_pda() {
    let expected = Pubkey::find_program_address(&[b"liquidity_caller"], &VEGA_PROGRAM_ID).0;
    assert_eq!(vega_caller_address(), expected);
    // A program other than Vega deriving the same seeds gets another address.
    let other = Pubkey::find_program_address(&[b"liquidity_caller"], &Pubkey::new_unique()).0;
    assert_ne!(other, expected);
    assert_eq!(
        vega_vault_authority_address(),
        Pubkey::find_program_address(&[b"vault_authority"], &VEGA_PROGRAM_ID).0
    );
}

#[test]
fn only_the_signed_stored_caller_passes() {
    let caller = vega_caller_address();
    let c = config(caller);
    check(&c, caller, true).unwrap();
    assert!(is_invalid_caller(check(&c, caller, false)));
    assert!(is_invalid_caller(check(&c, Pubkey::new_unique(), true)));
    let other_pda = Pubkey::find_program_address(&[b"liquidity_caller"], &Pubkey::new_unique()).0;
    assert!(is_invalid_caller(check(&c, other_pda, true)));
}

#[test]
fn unset_caller_refuses_everyone() {
    let c = config(Pubkey::default());
    assert!(is_invalid_caller(check(&c, Pubkey::default(), true)));
}

#[test]
fn vega_program_id_is_the_build_peer() {
    // Test builds take Vega's ID from Anchor.toml [programs.localnet].
    if option_env!("VEGA_PROGRAM_ID").is_none() {
        assert_eq!(
            VEGA_PROGRAM_ID.to_string(),
            "9yk3GrWUGTwZarPLoH9gEywgs2Cmd3UoVUph3FsQJSrh"
        );
    }
}

#[test]
fn trader_account_discriminator_is_vegas() {
    let h = solana_sdk::hash::hash(b"account:TraderAccount");
    assert_eq!(h.to_bytes()[..8], VEGA_TRADER_ACCOUNT_DISCRIMINATOR);
}

fn trader_check(owner: Pubkey, data: &mut [u8]) -> Result<()> {
    let key = Pubkey::new_unique();
    let mut lamports = 1u64;
    let info = AccountInfo::new(&key, false, false, &mut lamports, data, &owner, false, 0);
    require_vega_trader_account(&info)
}

fn is_invalid_trader(r: Result<()>) -> bool {
    matches!(r, Err(Error::AnchorError(e)) if e.error_code_number == u32::from(LiquidityError::InvalidTraderAccount))
}

#[test]
fn only_a_vega_trader_account_passes() {
    let good = || {
        let mut d = vec![0u8; VEGA_TRADER_ACCOUNT_LEN];
        d[..8].copy_from_slice(&VEGA_TRADER_ACCOUNT_DISCRIMINATOR);
        d
    };
    trader_check(VEGA_PROGRAM_ID, &mut good()).unwrap();
    // Another owner, even with the same bytes.
    assert!(is_invalid_trader(trader_check(
        Pubkey::new_unique(),
        &mut good()
    )));
    assert!(is_invalid_trader(trader_check(crate::ID, &mut good())));
    // Another Vega account type (wrong discriminator).
    let mut d = good();
    d[0] ^= 1;
    assert!(is_invalid_trader(trader_check(VEGA_PROGRAM_ID, &mut d)));
    // Wrong size, either way.
    let mut short = good();
    short.pop();
    assert!(is_invalid_trader(trader_check(VEGA_PROGRAM_ID, &mut short)));
    let mut long = good();
    long.push(0);
    assert!(is_invalid_trader(trader_check(VEGA_PROGRAM_ID, &mut long)));
    assert!(is_invalid_trader(trader_check(VEGA_PROGRAM_ID, &mut [])));
}

fn kind_check(owner: Pubkey, data: &mut [u8]) -> Result<()> {
    let key = Pubkey::new_unique();
    let mut lamports = 1u64;
    let info = AccountInfo::new(&key, false, false, &mut lamports, data, &owner, false, 0);
    require_vega_trader_account_kind(&info)
}

#[test]
fn repay_trader_check_ignores_the_size() {
    let disc = || {
        let mut d = vec![0u8; 8];
        d.copy_from_slice(&VEGA_TRADER_ACCOUNT_DISCRIMINATOR);
        d
    };
    // Any size with Vega's owner and discriminator passes.
    for len in [
        8,
        VEGA_TRADER_ACCOUNT_LEN - 1,
        VEGA_TRADER_ACCOUNT_LEN,
        VEGA_TRADER_ACCOUNT_LEN + 100,
    ] {
        let mut d = disc();
        d.resize(len, 0);
        kind_check(VEGA_PROGRAM_ID, &mut d).unwrap();
    }
    // Owner and discriminator still matter.
    let mut d = disc();
    d.resize(VEGA_TRADER_ACCOUNT_LEN, 0);
    assert!(is_invalid_trader(kind_check(Pubkey::new_unique(), &mut d)));
    d[0] ^= 1;
    assert!(is_invalid_trader(kind_check(VEGA_PROGRAM_ID, &mut d)));
    assert!(is_invalid_trader(kind_check(
        VEGA_PROGRAM_ID,
        &mut [0u8; 7]
    )));
}

#[test]
fn collateral_asset_discriminator_is_vegas() {
    let h = solana_sdk::hash::hash(b"account:CollateralAsset");
    assert_eq!(h.to_bytes()[..8], VEGA_COLLATERAL_ASSET_DISCRIMINATOR);
}

fn haircut_of(key: Pubkey, owner: Pubkey, data: &mut [u8], mint: &Pubkey) -> Result<Option<u16>> {
    let mut lamports = 1u64;
    let info = AccountInfo::new(&key, false, false, &mut lamports, data, &owner, false, 0);
    vega_collateral_haircut(&info, mint)
}

fn is_invalid_entry(r: Result<Option<u16>>) -> bool {
    matches!(r, Err(Error::AnchorError(e)) if e.error_code_number == u32::from(LiquidityError::InvalidCollateralEntry))
}

#[test]
fn the_registered_haircut_is_read_only_from_the_canonical_entry() {
    let mint = Pubkey::new_unique();
    let key = vega_collateral_asset_address(&mint);
    let entry = |haircut: u16| {
        let mut d = vec![0u8; VEGA_COLLATERAL_ASSET_LEN];
        d[..8].copy_from_slice(&VEGA_COLLATERAL_ASSET_DISCRIMINATOR);
        d[VEGA_COLLATERAL_ASSET_HAIRCUT_OFFSET..VEGA_COLLATERAL_ASSET_HAIRCUT_OFFSET + 2]
            .copy_from_slice(&haircut.to_le_bytes());
        d
    };
    assert_eq!(haircut_of(key, VEGA_PROGRAM_ID, &mut entry(2_500), &mint).unwrap(), Some(2_500));
    // Nothing registered: a system-owned empty account at the address.
    assert_eq!(
        haircut_of(key, anchor_lang::system_program::ID, &mut [], &mint).unwrap(),
        None
    );
    // Another address, even holding a real entry (another mint's).
    let other = vega_collateral_asset_address(&Pubkey::new_unique());
    assert!(is_invalid_entry(haircut_of(other, VEGA_PROGRAM_ID, &mut entry(2_500), &mint)));
    assert!(is_invalid_entry(haircut_of(Pubkey::new_unique(), anchor_lang::system_program::ID, &mut [], &mint)));
    // The right address with another owner, size or discriminator.
    assert!(is_invalid_entry(haircut_of(key, crate::ID, &mut entry(2_500), &mint)));
    assert!(is_invalid_entry(haircut_of(key, anchor_lang::system_program::ID, &mut entry(2_500), &mint)));
    let mut short = entry(2_500);
    short.pop();
    assert!(is_invalid_entry(haircut_of(key, VEGA_PROGRAM_ID, &mut short, &mint)));
    let mut wrong = entry(2_500);
    wrong[0] ^= 1;
    assert!(is_invalid_entry(haircut_of(key, VEGA_PROGRAM_ID, &mut wrong, &mint)));
}
