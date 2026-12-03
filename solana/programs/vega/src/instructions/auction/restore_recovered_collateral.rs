//! `restore_recovered_collateral`: collateral a liquidation event moved to a
//! mint's recovery vault (`recover_unsellable_collateral`) goes back to the
//! trader's collateral once the mint can be sold again. The liquidation key
//! signs.
//!
//! Every record still backing the event (units, no claimant) needs an exit
//! before the event can end (`RecoveredUnitsBacking`); this is the exit
//! while the mint sells, or while the trader owes nothing (the mint need
//! not sell then: the units are simply returned), whether or not a loss is
//! still backed (the trader may have paid it by a deposit, or its own queued
//! gain at the insurance step). Once the insurance fund or loss ADL has paid
//! on the event and not been paid back, it is the exit only while a loss is
//! still pending: the event goes back to Sale and the lot pays the loss and
//! then the fund before any surplus (below). With no loss pending the units
//! answer to the fund alone and leave only by a release to the event's held
//! claim, sellable or not (`ClaimedUnitsHeld`). Every unit of this event's record of the mint moves from the recovery
//! vault (signed by the ledger PDA, the vault's token owner) back to Vega's
//! collateral vault and the trader's collateral list (the entry
//! re-inserted, its rent paid by `payer`); the ledger, the record and the
//! entry's custody mirror follow, both vault balances measured; the
//! record's value leaves `recovered_value` and the record no longer backs
//! the event (`backing_records`); the mint leaves the event's
//! `recovered_mints` and `unsellable_mints` (and its unsold streak ends), so
//! the ordinary liquidation lot sells it and a later failure of that sale
//! can record it unsellable and recover it again. The haircut credit of the
//! event snapshot no longer reflects what is held (`sale.last_sale_ts` =
//! now) and `health_seq` advances.
//!
//! While the trader still owes anything the units can pay (a pending loss,
//! an isolated compartment with negative cash, which can still move to
//! cross cash, a debt marker on its line, or a loan the debt pool wrote off
//! for this event and has not recovered), the event goes back to Sale (the
//! only instruction that moves an event back to Sale from a later stage)
//! and the lot sells for the pending loss, the loan part, both sale fees
//! and then, in the order of the held claim (`held_sale_waterfall`): the
//! insurance fund's payments not yet paid back, the written-off loan
//! (`EventTotals::lender_loss_recorded` less what has been paid back,
//! returned to the pool by vega-liquidity's `recover_lender_loss`) and the
//! loss-ADL cover, both repayments into the insurance fund; what is left
//! stays the trader's (`liquidation_sale`). Owing nothing, the units are
//! simply the trader's again and the stage stays.
//!
//! Gated by Vega's global pause only (the soft pause, the policy's stage
//! bits and a disabled policy do not stop the release path of an open
//! event: the backed loss would otherwise keep the account locked). Moves
//! only what the record holds: a donation to the recovery vault stays there.
//!
//! Checks, in order: the account constraints (canonical root, config,
//! pool, policy, trader, cash, portfolio, collateral list, the registry entry of
//! `mint`, its vault, the vault authority; the mint the entry's; the entry's
//! token program); funding domain; pool, config, policy, trader and cash
//! bound, the portfolio this pool's and trader's (`Binding`); the
//! liquidation key (`NotLiquidationKey`); the global
//! pause (`Paused`); the trader's open event (`EventMismatch`) with the
//! sequence passed (`EventMismatch`) at Sale or a later stage
//! (`WrongStage`); the collateral list bound; the entry of
//! this root and `mint` (`CollateralBinding`), its mint account and
//! decimals (`InvalidMint`, `InvalidMintDecimals`); the ledger at its
//! canonical address for `mint` (`CollateralBinding`); the recovery vault a
//! token account of the mint owned by the ledger (`InvalidTokenAccount`,
//! `TokenMintMismatch`, `VaultAuthorityMismatch`) at the ledger's vault
//! address (`CollateralBinding`); the record at its canonical address for
//! this trader, event and mint (`CollateralBinding`) holding units with no
//! claimant (`NothingToRecover`); no event lot of the mint open
//! (`LotsStillOpen`) and no proceeds locked (`ProceedsLocked`); the
//! settlement rate (`RateSourceInvalid`; `SettlementRateUnavailable` while
//! Broken; Alarm runs at the read); not, with
//! no loss pending, anything the insurance fund paid or loss ADL covered on
//! the event and not paid back (`ClaimedUnitsHeld`: the units then leave
//! only by `release_recovered_backing`); the
//! remaining accounts, exactly the entry's price account (`OracleBinding`)
//! and the mint's auction market at its canonical vega-liquidity address
//! (`LiquidityBinding`; an empty address is no market), none repeated
//! (`Dependencies`); while the trader owes anything, the mint sellable now,
//! the market enabled and the price usable within the entry's staleness
//! limit (`MintStillUnsellable`);
//! a ninth mint on the list (`TooManyCollateralMints`); both vaults holding
//! at least their mirrors (`CustodyMismatch`).
use crate::constants::{
    CASH_POOL_SEED, FUNDING_CASH_SEED, FUNDING_COLLATERAL_SEED, FUNDING_PORTFOLIO_SEED,
    LIQUIDATION_POLICY_SEED, PROTOCOL_CONFIG_SEED, TRADER_SEED, VAULT_AUTHORITY_SEED,
    VEGA_STATE_SEED,
};
use crate::{
    clearing_core::ClearingError,
    errors::{
        CollateralAuctionError, CollateralError, LiquidationError, LiquidationRecoveryError,
        VegaError,
    },
    events::RecoveredCollateralRestored,
    instructions::auction::held_sale::{
        bind_record, bind_recovery, require_room_for_mint, return_units_to_trader, UnitsBack,
    },
    instructions::auction::{bound_market, read_price},
    instructions::collateral::collateral_value::require_collateral_list,
    instructions::liquidation::collect_liquidation_fee_owed::isolated_loss_left,
    instructions::liquidation::event_steps::{load_event, store_event},
    instructions::liquidation::rate_paths::pending_loss_atoms,
    instructions::liquidation::health_snapshot::require_cash,
    state::{
        check_mint_decimals,
        config::{ProtocolConfig, PROTOCOL_CONFIG_VERSION},
        funding::{CashPool, FundingCash, FundingPortfolio},
        CollateralAsset, CollateralRecovery, FundingCollateral, LiquidationEvent,
        LiquidationPolicy, LiquidationStage, RecoveredCollateral, TraderAccount, VegaState,
        COLLATERAL_ASSET_SEED,
    },
};
use crate::instructions::settlement::rate_accounts::{
    SettlementRateAccounts, SettlementRateAccountsBumps, __client_accounts_settlement_rate_accounts,
    __cpi_client_accounts_settlement_rate_accounts,
};
use anchor_lang::prelude::*;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

#[derive(Accounts)]
#[instruction(epoch: u64, event_seq: u64, mint: Pubkey)]
pub struct RestoreRecoveredCollateral<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    #[account(
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        seeds = [LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump = policy.bump,
    )]
    pub policy: Box<Account<'info, LiquidationPolicy>>,
    #[account(
        seeds = [TRADER_SEED, trader_account.owner.as_ref(), &trader_account.account_index.to_le_bytes()],
        bump = trader_account.bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    /// Writable: the restore advances `health_seq`.
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// The trader's portfolio: an isolated compartment with negative cash is
    /// a loss the units may still have to pay.
    #[account(
        seeds = [FUNDING_PORTFOLIO_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = portfolio.state.bump,
    )]
    pub portfolio: Box<Account<'info, FundingPortfolio>>,
    /// The trader's collateral list; grows when the mint's entry is back.
    #[account(
        mut,
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    /// CHECK: the trader's open event, loaded and bound to the lock in the
    /// handler (`EventMismatch` otherwise).
    #[account(mut)]
    pub event: UncheckedAccount<'info>,
    /// The registry entry of `mint`: its vault, decimals, token program, the
    /// price account and the custody mirror the units rejoin.
    #[account(
        mut,
        seeds = [COLLATERAL_ASSET_SEED, vega_state.key().as_ref(), mint.as_ref()],
        bump = collateral_asset.bump,
    )]
    pub collateral_asset: Box<Account<'info, CollateralAsset>>,
    /// CHECK: the entry's mint; owner and decimals checked in the handler.
    #[account(
        address = mint @ CollateralError::CollateralBinding,
    )]
    pub collateral_mint: UncheckedAccount<'info>,
    /// CHECK: the entry's vault, owned by the vault authority (checked in
    /// the handler by `token_amount`).
    #[account(
        mut,
        address = collateral_asset.vault @ CollateralError::CollateralBinding,
    )]
    pub collateral_vault: UncheckedAccount<'info>,
    /// CHECK: canonical PDA that owns the collateral vault.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: UncheckedAccount<'info>,
    /// The mint's recovery ledger; its address is checked in the handler
    /// (`CollateralBinding`). It signs the transfer out of its vault.
    #[account(mut)]
    pub recovery: Box<Account<'info, CollateralRecovery>>,
    /// CHECK: the ledger's token vault; its mint, owner and address checked
    /// in the handler.
    #[account(mut)]
    pub recovery_vault: UncheckedAccount<'info>,
    /// This event's record of the mint; its address is checked in the
    /// handler (`CollateralBinding`).
    #[account(mut)]
    pub recovered: Box<Account<'info, RecoveredCollateral>>,
    /// CHECK: the entry's token program (classic SPL Token).
    #[account(
        address = collateral_asset.token_program @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,
    /// The liquidation key.
    pub signer: Signer<'info>,
    /// Funds the collateral list's growth when the entry comes back.
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
    /// The settlement rate the trader's pending loss is read at: Alarm runs at
    /// the (lower) read; a Broken reading refuses (`SettlementRateUnavailable`).
    pub rate: SettlementRateAccounts<'info>,
}

pub fn restore_recovered_collateral<'info>(
    ctx: Context<'_, '_, '_, 'info, RestoreRecoveredCollateral<'info>>,
    epoch: u64,
    event_seq: u64,
    mint: Pubkey,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let remaining = ctx.remaining_accounts;
    let a = ctx.accounts;
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let trader = a.trader_account.key();
    a.pool.require_binding(epoch, &root)?;
    require!(
        a.config.version == PROTOCOL_CONFIG_VERSION
            && a.policy.pool == pool
            && a.trader_account.vega_state == root,
        ClearingError::Binding
    );
    require_cash(&a.cash, &pool, epoch, &trader)?;
    require!(
        a.portfolio.epoch == epoch
            && a.portfolio.state.pool == pool
            && a.portfolio.state.trader_account == trader,
        ClearingError::Binding
    );
    require!(
        a.config.is_liquidation_signer(&a.signer.key()),
        LiquidationError::NotLiquidationKey
    );
    require!(!a.vega_state.global_pause, VegaError::Paused);
    let event_ai = a.event.to_account_info();
    let mut event = load_event(&event_ai, &trader, &pool, &a.cash)?;
    require!(
        event.event_seq == event_seq,
        LiquidationError::EventMismatch
    );
    require!(restorable_stage(event.stage), LiquidationError::WrongStage);
    require_collateral_list(&a.funding_collateral, pool, epoch, trader)?;
    let recovery_before = bind_accounts(a, &trader, &pool, event_seq, &mint)?;
    require!(a.recovered.backing(), LiquidationError::NothingToRecover);
    require!(
        event.lots.iter().all(|l| l.mint != mint),
        LiquidationError::LotsStillOpen
    );
    require!(!event.sale.locked(), LiquidationError::ProceedsLocked);
    // Once the fund or loss ADL has paid on the event, the units answer to
    // them: with no loss pending a restore would hand the trader units only
    // the fund has a claim on, so they leave by a release (to the held
    // claim). With a loss pending the event goes back to Sale, and the lot
    // pays the loss and then the fund before any surplus.
    // The loss at the instruction's rate (Alarm at the read, Broken waits).
    let rate = a.rate.read(&a.vega_state.key())?.protective()?;
    let pending = pending_loss_atoms(&a.cash, rate)?;
    require!(
        !event.totals.units_held_for_claims(pending),
        LiquidationRecoveryError::ClaimedUnitsHeld
    );
    // The trader still owes something the units can pay (a pending loss, an
    // isolated loss that can still move to cross cash, its line, or a loan
    // the lenders wrote off and have not recovered): the mint must sell now,
    // the event goes back to Sale and a lot sells them. Owing nothing, the
    // units are simply the trader's again, sellable or not, and the stage
    // stays.
    let owes = pending > 0
        || isolated_loss_left(&a.portfolio)
        || a.funding_collateral.has_debt
        || event.totals.lender_loss_unrecovered() > 0;
    require_sellable_now(a, remaining, &mint, owes)?;
    require_room_for_mint(&a.funding_collateral, &mint)?;

    let now = Clock::get()?.unix_timestamp;
    let (units, value) = a.recovered.restore_out(now);
    return_units_to_trader(
        UnitsBack {
            root: a.vega_state.key(),
            token_program: &a.token_program.to_account_info(),
            collateral_mint: &a.collateral_mint.to_account_info(),
            collateral_vault: &a.collateral_vault.to_account_info(),
            vault_authority: a.vault_authority.key(),
            recovery_vault: &a.recovery_vault.to_account_info(),
            recovery: &mut a.recovery,
            collateral_asset: &mut a.collateral_asset,
            funding_collateral: &mut a.funding_collateral,
            payer: &a.payer.to_account_info(),
            system_program: &a.system_program.to_account_info(),
        },
        &mint,
        units,
        recovery_before,
    )?;
    let from_stage = event.stage;
    restore_on_event(&mut event, &mint, value, owes, now)?;
    store_event(&event_ai, &event)?;
    a.cash.bump_health_seq()?;
    emit!(RecoveredCollateralRestored {
        trader_account: trader,
        event_seq,
        mint,
        units,
        value,
        recovered_value_after: event.recovered_value,
        recovery_total: a.recovery.total_units,
        from_stage: from_stage as u8,
        to_stage: event.stage as u8,
    });
    Ok(())
}

/// The stages an event can hold recovered collateral in: from Sale, where
/// the recovery runs, to the end (Reduce and Repay come before any
/// recovery; a closed event has no account).
pub(crate) fn restorable_stage(stage: LiquidationStage) -> bool {
    matches!(
        stage,
        LiquidationStage::Sale
            | LiquidationStage::Insurance
            | LiquidationStage::LossAdl
            | LiquidationStage::LenderLoss
    )
}

/// The event's side of a restore: the record's value leaves
/// `recovered_value`, the record no longer backs the event
/// (`backing_records`), the mint leaves the recovered and unsellable lists
/// (its unsold streak ends), the snapshot's haircut credit is void
/// (`sale.last_sale_ts`) and progress is now. While the trader still owes
/// anything (`to_sale`) the event goes back to Sale; otherwise its stage
/// stays.
pub(crate) fn restore_on_event(
    event: &mut LiquidationEvent,
    mint: &Pubkey,
    value: u64,
    to_sale: bool,
    now: i64,
) -> Result<()> {
    event.recovered_value = event
        .recovered_value
        .checked_sub(value)
        .ok_or_else(overflow)?;
    event.backing_records = event.backing_records.checked_sub(1).ok_or_else(overflow)?;
    event.recovered_mints.retain(|m| m != mint);
    event.unsellable_mints.retain(|m| m != mint);
    if event.unsold_mint == *mint {
        event.unsold_lots = 0;
    }
    if to_sale {
        event.stage = LiquidationStage::Sale;
    }
    event.sale.last_sale_ts = now;
    event.last_progress_ts = now;
    Ok(())
}

/// The entry, the ledger, its vault and this event's record of `mint`, each
/// at its own address (module docs for the codes). Returns the recovery
/// vault's balance.
#[inline(never)]
fn bind_accounts(
    a: &RestoreRecoveredCollateral,
    trader: &Pubkey,
    pool: &Pubkey,
    event_seq: u64,
    mint: &Pubkey,
) -> Result<u64> {
    let root = a.vega_state.key();
    let asset = &a.collateral_asset;
    require!(
        asset.vega_state == root && asset.mint == *mint && *mint != a.vega_state.settlement_mint,
        CollateralError::CollateralBinding
    );
    require_keys_eq!(
        *a.collateral_mint.owner,
        asset.token_program,
        CollateralError::InvalidMint
    );
    check_mint_decimals(&a.collateral_mint.try_borrow_data()?, asset.decimals)?;
    let recovery_before = bind_recovery(
        &a.recovery.key(),
        &a.recovery,
        &a.recovery_vault,
        &root,
        mint,
        &a.token_program.key(),
    )?;
    bind_record(
        &a.recovered.key(),
        &a.recovered,
        pool,
        trader,
        event_seq,
        mint,
    )?;
    Ok(recovery_before)
}

/// The remaining accounts are exactly the entry's price account and the
/// mint's auction market, none repeated, and, while the trader `owes`
/// anything, the mint sells now: the market enabled and the price usable
/// within the entry's limits (`MintStillUnsellable` otherwise; a wrong
/// account keeps its own error).
#[inline(never)]
fn require_sellable_now<'info>(
    a: &RestoreRecoveredCollateral<'info>,
    remaining: &[AccountInfo<'info>],
    mint: &Pubkey,
    owes: bool,
) -> Result<()> {
    let [oracle, market] = remaining else {
        return err!(CollateralError::CollateralSetIncomplete);
    };
    let named: Vec<Pubkey> = a.to_account_infos().iter().map(|x| x.key()).collect();
    require!(
        oracle.key() != market.key()
            && !named.contains(&oracle.key())
            && !named.contains(&market.key()),
        ClearingError::Dependencies
    );
    require!(
        oracle.key() == a.collateral_asset.oracle
            && *oracle.owner == a.collateral_asset.oracle_owner,
        CollateralError::OracleBinding
    );
    let enabled = bound_market(market, mint, true)?.is_some_and(|m| m.enabled);
    if !owes {
        return Ok(());
    }
    let usable = match read_price(&a.collateral_asset, oracle) {
        Ok(_) => true,
        Err(e) if e == error!(CollateralAuctionError::AuctionPriceUnavailable) => false,
        Err(e) => return Err(e),
    };
    require!(
        enabled && usable,
        LiquidationRecoveryError::MintStillUnsellable
    );
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
