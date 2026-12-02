//! The external fee wallet: every protocol fee leaves the pool vault for
//! `ProtocolConfig.fee_wallet` in the instruction that books it.
//!
//! Fee maths is unchanged: the kernel and the claim and slice paths still add
//! each fee to the fee reserve (`VegaState.total_fees_collected`), which sits
//! inside the vault ledger's deposits and outside every trader's cash. At the
//! end of the instruction, after every check and write, `send_booked_fees`
//! sends exactly what this instruction added to the reserve, so the transfer
//! and its ledger entry commit together or not at all:
//!
//! - vault balance, `vault_ledger.total_deposited` and `total_claimed` each
//!   fall by the amount, and so does the reserve;
//! - the backing of trader cash (deposits less the reserve) is unchanged.
//!
//! When the stored wallet cannot receive (frozen, closed, re-owned to another
//! program or to a Vega or vega-liquidity authority), the fee stays in the
//! reserve and the instruction still settles (`FeesHeld`): a healthy trader
//! can always trade and close. A failed transfer could not be caught, so
//! usability is decided before the transfer, never by trying it. Anyone may
//! later send the held reserve (`send_held_fees`).
//!
//! The four fee accounts are optional as a group. A transaction near the
//! 64-account lock limit or the compute limit (a fill over many markets, a
//! full copy chunk, a fill with a cover) passes Vega's program id in all four
//! slots, which locks nothing more; its fees are then held the same way. The
//! settler passes them whenever they fit, so held fees are the exception.
//!
//! The wallet is a classic SPL Token account: the pool vault and the
//! settlement mint are classic SPL Token, so a Token-2022 account of that mint
//! cannot exist, and the amount received always equals the amount sent. Both
//! balances are still read before and after (`FeeTransferMismatch`).
use crate::constants::{
    COLLATERAL_RECOVERY_SEED, COLLATERAL_RECOVERY_VAULT_SEED, INSURANCE_FUND_AUTHORITY_SEED,
    VAULT_AUTHORITY_SEED,
};
use crate::{
    clearing_core::ClearingError,
    errors::{SettlementError, VegaError},
    events::FeesHeld,
    spl,
    state::{config::ProtocolConfig, funding::CashPool, VaultLedger, VegaState},
};
use anchor_lang::prelude::*;
use vega_liquidity::constants::{
    DEBT_POOL_SEED, POOL_AUTHORITY_SEED, POOL_VAULT_SEED, PULL_AUTHORITY_SEED,
    VEGA_LIQUIDITY_CALLER_SEED,
};

/// Offset of the state byte in a classic SPL token account
/// (0 uninitialised, 1 initialised, 2 frozen).
const TOKEN_ACCOUNT_STATE_OFFSET: usize = 108;
const TOKEN_ACCOUNT_INITIALIZED: u8 = 1;
/// Exact length of a classic SPL token account.
const TOKEN_ACCOUNT_LEN: usize = 165;

/// The accounts a fee transfer needs, appended to every instruction that
/// books protocol fees: all four, or none (Vega's program id in each slot,
/// and the fees are held). The pool vault and the wallet are bound to the
/// pool and the config by `bind`, before the handler writes anything.
#[derive(Accounts)]
pub struct FeeWalletAccounts<'info> {
    /// CHECK: the pool's USDaf vault; `bind` requires it to be
    /// `pool.vault_token_account`.
    #[account(mut)]
    pub vault_token_account: Option<UncheckedAccount<'info>>,
    /// CHECK: `bind` requires it to be `config.fee_wallet`; whether it can
    /// receive is checked before every transfer (`wallet_balance`).
    #[account(mut)]
    pub fee_wallet: Option<UncheckedAccount<'info>>,
    /// CHECK: Vega's token authority PDA, which owns the pool vault and signs
    /// the transfer; bound by its seeds.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: Option<UncheckedAccount<'info>>,
    /// CHECK: classic SPL Token only.
    #[account(
        address = spl::SPL_TOKEN_PROGRAM_ID @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: Option<UncheckedAccount<'info>>,
}

/// The four fee accounts when all were passed.
pub(crate) struct FeeTransferAccounts<'a, 'info> {
    vault_token_account: &'a UncheckedAccount<'info>,
    fee_wallet: &'a UncheckedAccount<'info>,
    vault_authority: &'a UncheckedAccount<'info>,
    token_program: &'a UncheckedAccount<'info>,
}

impl<'info> FeeWalletAccounts<'info> {
    /// All four accounts, `None` when none was passed. Some but not all is
    /// refused (`FeeWalletMismatch`) by `bind`.
    pub(crate) fn passed(&self) -> Option<FeeTransferAccounts<'_, 'info>> {
        Some(FeeTransferAccounts {
            vault_token_account: self.vault_token_account.as_ref()?,
            fee_wallet: self.fee_wallet.as_ref()?,
            vault_authority: self.vault_authority.as_ref()?,
            token_program: self.token_program.as_ref()?,
        })
    }

    fn count(&self) -> usize {
        usize::from(self.vault_token_account.is_some())
            + usize::from(self.fee_wallet.is_some())
            + usize::from(self.vault_authority.is_some())
            + usize::from(self.token_program.is_some())
    }

    /// Binds the passed wallet to the config and the vault to the pool and
    /// its ledger. Called before any write of the instruction. No accounts
    /// at all is allowed (the fees are then held); some but not all is not.
    pub(crate) fn bind(
        &self,
        config: &ProtocolConfig,
        pool: &CashPool,
        vault_ledger: &VaultLedger,
    ) -> Result<()> {
        let Some(f) = self.passed() else {
            require!(self.count() == 0, SettlementError::FeeWalletMismatch);
            return Ok(());
        };
        require_keys_eq!(
            f.fee_wallet.key(),
            config.fee_wallet,
            SettlementError::FeeWalletMismatch
        );
        require!(
            f.vault_token_account.key() == pool.vault_token_account
                && vault_ledger.vault_authority == f.vault_authority.key(),
            ClearingError::Binding
        );
        Ok(())
    }

    /// The keys of the passed accounts, for callers that refuse aliases
    /// between their fixed accounts and remaining accounts.
    pub(crate) fn keys(&self) -> Vec<Pubkey> {
        [
            &self.vault_token_account,
            &self.fee_wallet,
            &self.vault_authority,
            &self.token_program,
        ]
        .into_iter()
        .flatten()
        .map(|a| a.key())
        .collect()
    }
}

/// What a fee send did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FeeSend {
    /// Nothing was booked.
    Nothing,
    /// The amount reached the wallet.
    Sent(u64),
    /// The wallet could not receive; the amount stays in the reserve.
    Held(u64),
}

/// The keys a fee transfer is checked against besides its accounts.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FeeKeys {
    /// `config.fee_wallet`, the only destination.
    pub fee_wallet: Pubkey,
    pub root: Pubkey,
    pub config: Pubkey,
    /// The cash pool the fees were booked in; its insurance-fund authority
    /// is refused as a wallet owner.
    pub pool: Pubkey,
}

/// Whether `owner` is a key whose token accounts another Vega or
/// vega-liquidity ledger accounts for, or that only a program can sign
/// for: fees sent there would vanish into that ledger's surplus (or be
/// stuck), so such a wallet is refused (`require_valid_fee_wallet`) or held
/// (`wallet_balance`). The list is every token authority either program
/// signs with or records:
///
/// - Vega's vault authority (cash pool, collateral and auction-lot vaults),
///   its liquidity caller, the root and the config;
/// - the insurance-fund authority of `pool` (insurance vaults);
/// - the collateral-recovery ledger of the settlement mint (its recovery
///   vault's owner);
/// - vega-liquidity's debt pool of the mint, its pool authority (lending
///   vault) and its pull authority (repayments and auction fees).
///
/// An auction lot holds no tokens of its own: the lot's collateral stays in
/// Vega's collateral vault, owned by the vault authority. Each check derives
/// its PDA; this runs only for a non-zero fee with the fee accounts passed.
///
/// Only the pool the fees are booked in is checked: the insurance
/// authorities of other pools cannot be listed without the pools. Storing a
/// wallet owned by another pool's insurance authority is a config-authority
/// error the program does not catch; fees sent there would sit in that
/// pool's insurance vault.
fn protocol_owner(
    owner: &Pubkey,
    mint: &Pubkey,
    root: &Pubkey,
    config: &Pubkey,
    pool: Option<&Pubkey>,
    vault_authority: &Pubkey,
) -> bool {
    if [*vault_authority, *root, *config, Pubkey::default()].contains(owner) {
        return true;
    }
    let vega = |seeds: &[&[u8]]| Pubkey::find_program_address(seeds, &crate::ID).0;
    let liquidity = |seeds: &[&[u8]]| Pubkey::find_program_address(seeds, &vega_liquidity::ID).0;
    if pool.is_some_and(|p| *owner == vega(&[INSURANCE_FUND_AUTHORITY_SEED, p.as_ref()])) {
        return true;
    }
    if *owner == vega(&[VEGA_LIQUIDITY_CALLER_SEED])
        || *owner == vega(&[COLLATERAL_RECOVERY_SEED, root.as_ref(), mint.as_ref()])
    {
        return true;
    }
    let debt_pool = liquidity(&[DEBT_POOL_SEED, mint.as_ref()]);
    *owner == debt_pool
        || *owner == liquidity(&[POOL_AUTHORITY_SEED, debt_pool.as_ref()])
        || *owner == liquidity(&[PULL_AUTHORITY_SEED, debt_pool.as_ref()])
}

/// The token-account checks of a fee wallet that need no derivation: a
/// classic SPL Token account of exactly 165 bytes, initialised and not
/// frozen, of `mint`, and not `vault`. Its owner and balance when it passes.
fn wallet_shape(wallet: &AccountInfo, mint: &Pubkey, vault: &Pubkey) -> Option<(Pubkey, u64)> {
    if *wallet.owner != spl::SPL_TOKEN_PROGRAM_ID || wallet.key == vault {
        return None;
    }
    let d = wallet.try_borrow_data().ok()?;
    if d.len() != TOKEN_ACCOUNT_LEN || d[TOKEN_ACCOUNT_STATE_OFFSET] != TOKEN_ACCOUNT_INITIALIZED {
        return None;
    }
    if spl::token_account_mint(&d).ok()? != *mint {
        return None;
    }
    Some((spl::token_account_owner(&d).ok()?, spl::token_account_amount(&d).ok()?))
}

/// The wallet's balance when it can receive `mint` from `vault`, `None` when
/// it cannot: not a classic SPL Token account of exactly 165 bytes, not
/// initialised or frozen, another mint, the vault itself, or owned by a key
/// another Vega or vega-liquidity ledger accounts for (`protocol_owner`).
pub(crate) fn wallet_balance(
    wallet: &AccountInfo,
    mint: &Pubkey,
    vault: &Pubkey,
    vault_authority: &Pubkey,
    keys: &FeeKeys,
) -> Option<u64> {
    let (owner, amount) = wallet_shape(wallet, mint, vault)?;
    (!protocol_owner(&owner, mint, &keys.root, &keys.config, Some(&keys.pool), vault_authority))
        .then_some(amount)
}

/// Refuses a wallet `set_fee_wallet` or `initialize_vega` may not store
/// (`FeeWalletInvalid`): it must be able to receive now, its owner may not
/// be a protocol key (`protocol_owner`; the per-pool insurance authority is
/// checked at every send, where the pool is known), and it may not be one
/// of the known protocol vaults of the settlement mint (the debt pool's
/// lending vault, the recovery vault).
pub(crate) fn require_valid_fee_wallet(
    wallet: &AccountInfo,
    mint: &Pubkey,
    root: &Pubkey,
    config: &Pubkey,
) -> Result<()> {
    let (vault_authority, _) = Pubkey::find_program_address(&[VAULT_AUTHORITY_SEED], &crate::ID);
    let (owner, _) = wallet_shape(wallet, mint, &Pubkey::default())
        .ok_or_else(|| error!(SettlementError::FeeWalletInvalid))?;
    require!(
        !protocol_owner(&owner, mint, root, config, None, &vault_authority),
        SettlementError::FeeWalletInvalid
    );
    let (debt_pool, _) = Pubkey::find_program_address(&[DEBT_POOL_SEED, mint.as_ref()], &vega_liquidity::ID);
    let (lending_vault, _) =
        Pubkey::find_program_address(&[POOL_VAULT_SEED, debt_pool.as_ref()], &vega_liquidity::ID);
    let (recovery, _) = Pubkey::find_program_address(
        &[COLLATERAL_RECOVERY_SEED, root.as_ref(), mint.as_ref()],
        &crate::ID,
    );
    let (recovery_vault, _) =
        Pubkey::find_program_address(&[COLLATERAL_RECOVERY_VAULT_SEED, recovery.as_ref()], &crate::ID);
    require!(
        *wallet.key != lending_vault && *wallet.key != recovery_vault,
        SettlementError::FeeWalletInvalid
    );
    Ok(())
}

/// Sends `amount` of the fee reserve to the wallet, or holds it when the
/// wallet cannot receive. Call after every check and write of the
/// instruction; `amount` must be part of `vega_state.total_fees_collected`.
pub(crate) fn send_fees<'info>(
    accounts: &FeeWalletAccounts<'info>,
    vault_authority_bump: Option<u8>,
    keys: &FeeKeys,
    vega_state: &mut VegaState,
    vault_ledger: &mut VaultLedger,
    amount: u64,
) -> Result<FeeSend> {
    if amount == 0 {
        return Ok(FeeSend::Nothing);
    }
    require!(
        amount <= vega_state.total_fees_collected
            && vega_state.total_fees_collected <= vault_ledger.total_deposited,
        ClearingError::Health
    );
    let held = |vega_state: &VegaState| {
        emit!(FeesHeld {
            fee_wallet: keys.fee_wallet,
            amount,
            held: vega_state.total_fees_collected,
        });
        Ok(FeeSend::Held(amount))
    };
    let (Some(f), Some(vault_authority_bump)) = (accounts.passed(), vault_authority_bump) else {
        return held(vega_state);
    };
    let mint = vega_state.settlement_mint;
    let vault = f.vault_token_account.key();
    let authority = f.vault_authority.key();
    let wallet_info = f.fee_wallet.to_account_info();
    let Some(wallet_before) = wallet_balance(&wallet_info, &mint, &vault, &authority, keys) else {
        return held(vega_state);
    };
    let vault_info = f.vault_token_account.to_account_info();
    let vault_before = vault_balance(&vault_info, &mint, &authority)?;
    // The vault holds every deposit the ledger records (fees included)
    // before any of it leaves: a shortfall is a custody fault, never paid
    // out of other traders' USDaf.
    require!(
        vault_before >= vault_ledger.total_deposited,
        SettlementError::CustodyMismatch
    );
    let overflow = || error!(VegaError::MathOverflow);
    let fees = vega_state
        .total_fees_collected
        .checked_sub(amount)
        .ok_or_else(overflow)?;
    let deposited = vault_ledger
        .total_deposited
        .checked_sub(amount)
        .ok_or_else(overflow)?;
    let claimed = vault_ledger
        .total_claimed
        .checked_sub(amount)
        .ok_or_else(overflow)?;
    wallet_before.checked_add(amount).ok_or_else(overflow)?;
    spl::spl_transfer_signed(
        &f.token_program.to_account_info(),
        &vault_info,
        &wallet_info,
        &f.vault_authority.to_account_info(),
        amount,
        vault_authority_bump,
    )?;
    // The CPI updated both accounts' data in place: read them again.
    let vault_after = vault_balance(&vault_info, &mint, &authority)?;
    let wallet_after = spl::token_account_amount(&wallet_info.try_borrow_data()?)?;
    spl::require_exact_transfer((vault_before, vault_after), (wallet_before, wallet_after), amount)?;
    vega_state.total_fees_collected = fees;
    vault_ledger.total_deposited = deposited;
    vault_ledger.total_claimed = claimed;
    Ok(FeeSend::Sent(amount))
}

/// What the instruction added to the reserve since `before`, sent or held.
pub(crate) fn send_booked_fees<'info>(
    f: &FeeWalletAccounts<'info>,
    vault_authority_bump: Option<u8>,
    keys: &FeeKeys,
    vega_state: &mut VegaState,
    vault_ledger: &mut VaultLedger,
    before: u64,
) -> Result<FeeSend> {
    let booked = vega_state
        .total_fees_collected
        .checked_sub(before)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    send_fees(f, vault_authority_bump, keys, vega_state, vault_ledger, booked)
}

/// The pool vault's balance: a classic SPL token account of `mint` owned by
/// the vault authority.
fn vault_balance(vault: &AccountInfo, mint: &Pubkey, authority: &Pubkey) -> Result<u64> {
    spl::require_token_account_owned_by(vault, &spl::SPL_TOKEN_PROGRAM_ID)?;
    let d = vault.try_borrow_data()?;
    require!(
        d.len() == TOKEN_ACCOUNT_LEN
            && spl::token_account_mint(&d)? == *mint
            && spl::token_account_owner(&d)? == *authority,
        ClearingError::Binding
    );
    spl::token_account_amount(&d)
}

#[cfg(test)]
mod tests;
