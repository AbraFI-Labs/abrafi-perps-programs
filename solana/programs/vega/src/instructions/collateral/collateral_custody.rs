//! Checks and account resizing shared by the registry-bound collateral routes.
use crate::errors::{CollateralError, VegaError};
use crate::spl;
use crate::state::{
    check_mint_decimals, oracle_owner_allowed, screen_mint, CollateralAsset,
    COLLATERAL_ASSET_VERSION,
};
use anchor_lang::prelude::*;
use anchor_lang::system_program;
#[cfg(feature = "borrow-auction")]
use crate::state::{FundingCollateral, TraderAccount, VegaState, FUNDING_COLLATERAL_VERSION};
#[cfg(feature = "borrow-auction")]
use crate::clearing_state::ClearingDepositError;
#[cfg(feature = "borrow-auction")]
use crate::instructions::admin::clearing_funding_state::FundingAdmissionError;
#[cfg(feature = "borrow-auction")]
use crate::state::funding::CashPool;

/// The settlement (USDaf) entry still describes this pool's USDaf: same root
/// and mint, the pool's vault, the passed token program, and a mint whose
/// owner and precision match the entry. A `deposit` also needs the entry's
/// expected freeze authority; withdrawals and payouts do not, so a changed
/// freeze authority never traps deposited USDaf. Status is the caller's rule.
pub(crate) fn require_settlement_asset(
    asset: &CollateralAsset,
    root: Pubkey,
    settlement_mint: Pubkey,
    pool_vault: Pubkey,
    mint: &AccountInfo,
    token_program: &AccountInfo,
    deposit: bool,
) -> Result<()> {
    require!(
        asset.version == COLLATERAL_ASSET_VERSION
            && asset.vega_state == root
            && asset.mint == settlement_mint
            && mint.key() == settlement_mint
            && asset.vault == pool_vault,
        CollateralError::CollateralBinding
    );
    require_keys_eq!(
        token_program.key(),
        asset.token_program,
        VegaError::InvalidTokenProgram
    );
    require_keys_eq!(
        *mint.owner,
        asset.token_program,
        CollateralError::InvalidMint
    );
    let data = mint.try_borrow_data()?;
    if deposit {
        screen_mint(&data, asset.decimals, asset.freeze_authority)
    } else {
        check_mint_decimals(&data, asset.decimals).map(|_| ())
    }
}

/// Raw amount of an initialised, unfrozen token account of `token_program`
/// holding `mint` and owned by `owner`.
pub(crate) fn token_amount(
    ai: &AccountInfo,
    token_program: &Pubkey,
    mint: Pubkey,
    owner: Pubkey,
) -> Result<u64> {
    spl::require_token_account_owned_by(ai, token_program)?;
    let data = ai.try_borrow_data()?;
    require!(
        data.len() == spl::SPL_TOKEN_ACCOUNT_MIN_LEN && data[108] == 1,
        VegaError::InvalidTokenAccount
    );
    require_keys_eq!(
        spl::token_account_mint(&data)?,
        mint,
        VegaError::TokenMintMismatch
    );
    require_keys_eq!(
        spl::token_account_owner(&data)?,
        owner,
        VegaError::VaultAuthorityMismatch
    );
    spl::token_account_amount(&data)
}

/// Resizes a Vega-owned account to `new_len` and leaves it holding exactly the
/// rent-exempt minimum for that size: a larger account is topped up by
/// `payer`, a smaller one returns its excess lamports to `payer`.
#[cfg(feature = "borrow-auction")]
pub(crate) fn resize_exact<'info>(
    account: &AccountInfo<'info>,
    payer: &AccountInfo<'info>,
    system: &AccountInfo<'info>,
    new_len: usize,
) -> Result<()> {
    let need = Rent::get()?.minimum_balance(new_len);
    let have = account.lamports();
    if need > have {
        system_program::transfer(
            CpiContext::new(
                system.clone(),
                system_program::Transfer {
                    from: payer.clone(),
                    to: account.clone(),
                },
            ),
            need - have,
        )?;
    }
    account.resize(new_len)?;
    // The owner pays every growth, so a shrink returns every lamport above rent
    // (including any sent to the account by others) to the owner.
    return_excess(account, payer, need, have)
}

/// `resize_exact` for a list that only shrinks, which needs no system
/// program: every lamport above the new rent goes to `receiver`, the owner
/// who paid for the entries (`resize_exact`'s rule). Growth is refused.
#[cfg(feature = "borrow-auction")]
pub(crate) fn shrink_exact<'info>(
    account: &AccountInfo<'info>,
    receiver: &AccountInfo<'info>,
    new_len: usize,
) -> Result<()> {
    require!(
        new_len <= account.data_len(),
        crate::errors::SettlementError::CustodyMismatch
    );
    let need = Rent::get()?.minimum_balance(new_len);
    let have = account.lamports();
    account.resize(new_len)?;
    return_excess(account, receiver, need, have)
}

#[cfg(feature = "borrow-auction")]
fn return_excess(account: &AccountInfo, to: &AccountInfo, need: u64, have: u64) -> Result<()> {
    if have > need {
        let excess = have - need;
        **account.try_borrow_mut_lamports()? = need;
        let after = to
            .lamports()
            .checked_add(excess)
            .ok_or_else(|| error!(VegaError::MathOverflow))?;
        **to.try_borrow_mut_lamports()? = after;
    }
    Ok(())
}

/// No account key appears twice, and only the token and system programs may
/// be executable.
#[cfg(feature = "borrow-auction")]
pub(crate) fn distinct_accounts(accounts: &[AccountInfo], token_program: &Pubkey) -> Result<()> {
    for (i, a) in accounts.iter().enumerate() {
        require!(
            !accounts[..i].iter().any(|b| b.key == a.key),
            CollateralError::CollateralBinding
        );
        require!(
            !a.executable || a.key == token_program || *a.key == system_program::ID,
            CollateralError::CollateralBinding
        );
    }
    Ok(())
}

/// Creates a token account at the PDA `vault` (signed by `seeds`, bump
/// included) for `mint` under `token_program`, its token owner `owner`.
/// Lamports sent to the address beforehand are kept (topped up to rent), so
/// a donation cannot block the creation. The address must hold no data and
/// belong to the system program (`CollateralBinding`).
pub(crate) fn create_token_vault<'info>(
    vault: &AccountInfo<'info>,
    mint: &AccountInfo<'info>,
    token_program: &AccountInfo<'info>,
    payer: &AccountInfo<'info>,
    system: &AccountInfo<'info>,
    seeds: &[&[u8]],
    owner: &Pubkey,
) -> Result<()> {
    use anchor_lang::solana_program::{
        instruction::{AccountMeta, Instruction},
        program::{invoke, invoke_signed},
        system_instruction,
    };
    require!(
        *vault.owner == system_program::ID && vault.data_is_empty(),
        CollateralError::CollateralBinding
    );
    let len = spl::SPL_TOKEN_ACCOUNT_MIN_LEN;
    let rent = Rent::get()?.minimum_balance(len);
    let have = vault.lamports();
    if have == 0 {
        invoke_signed(
            &system_instruction::create_account(payer.key, vault.key, rent, len as u64, token_program.key),
            &[payer.clone(), vault.clone(), system.clone()],
            &[seeds],
        )?;
    } else {
        if have < rent {
            invoke(
                &system_instruction::transfer(payer.key, vault.key, rent - have),
                &[payer.clone(), vault.clone(), system.clone()],
            )?;
        }
        invoke_signed(
            &system_instruction::allocate(vault.key, len as u64),
            &[vault.clone(), system.clone()],
            &[seeds],
        )?;
        invoke_signed(
            &system_instruction::assign(vault.key, token_program.key),
            &[vault.clone(), system.clone()],
            &[seeds],
        )?;
    }
    invoke(
        &Instruction {
            program_id: token_program.key(),
            accounts: vec![
                AccountMeta::new(vault.key(), false),
                AccountMeta::new_readonly(mint.key(), false),
            ],
            data: spl::encode_initialize_account3_data(owner),
        },
        &[vault.clone(), mint.clone()],
    )?;
    Ok(())
}

/// Classic SPL Token only: a Token-2022 program or mint is refused by name.
pub(crate) fn require_classic_mint(mint: &AccountInfo, token_program: &AccountInfo) -> Result<()> {
    require!(
        token_program.key() == spl::SPL_TOKEN_PROGRAM_ID
            && token_program.executable
            && *mint.owner != spl::SPL_TOKEN_2022_PROGRAM_ID,
        CollateralError::UnsupportedTokenProgram
    );
    require_keys_eq!(
        *mint.owner,
        spl::SPL_TOKEN_PROGRAM_ID,
        CollateralError::InvalidMint
    );
    Ok(())
}

/// The price account an entry names: owned by an allowed program, matching the
/// entry's owner, not executable, and fresh within the entry's tolerances.
/// Returns the index read, whatever the entry's status or haircut.
pub(crate) fn require_fresh_oracle(
    entry: &CollateralAsset,
    oracle: &AccountInfo,
) -> Result<crate::oracle_feed::FeedIndex> {
    require!(
        oracle_owner_allowed(&entry.oracle_owner),
        CollateralError::OracleOwnerNotAllowed
    );
    require!(
        oracle.key() == entry.oracle && *oracle.owner == entry.oracle_owner && !oracle.executable,
        CollateralError::OracleBinding
    );
    crate::oracle_feed::read_index(
        &oracle.try_borrow_data()?,
        Clock::get()?.unix_timestamp,
        i64::from(entry.max_staleness_secs),
        u64::from(entry.max_conf_bps),
    )
}

/// The trader's collateral list belongs to this root, pool, epoch and trader,
/// and the pool is the root's USDaf pool for `epoch`.
#[cfg(feature = "borrow-auction")]
pub(crate) fn require_collateral_binding(
    root: &Account<VegaState>,
    pool: &Account<CashPool>,
    trader: &Account<TraderAccount>,
    owner: Pubkey,
    list: &Account<FundingCollateral>,
    asset: &Account<CollateralAsset>,
    epoch: u64,
) -> Result<()> {
    require!(
        pool.version == crate::state::funding::CASH_POOL_VERSION
            && pool.units == 1
            && pool.epoch == epoch
            && pool.vega_state == root.key()
            && pool.quote_mint == root.settlement_mint,
        FundingAdmissionError::Binding
    );
    require!(
        trader.owner == owner && trader.vega_state == root.key(),
        ClearingDepositError::Binding
    );
    require!(
        list.version == FUNDING_COLLATERAL_VERSION
            && list.epoch == epoch
            && list.pool == pool.key()
            && list.trader_account == trader.key()
            && asset.version == COLLATERAL_ASSET_VERSION
            && asset.vega_state == root.key(),
        CollateralError::CollateralBinding
    );
    require!(
        !asset.is_settlement(root.settlement_mint),
        CollateralError::SettlementAssetRoute
    );
    Ok(())
}
