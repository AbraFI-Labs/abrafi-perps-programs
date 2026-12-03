//! `cancel_collateral_sale`: ends an open lot before it sold out, releasing
//! its unsold units back to the trader's free collateral, and closes the lot
//! in vega-liquidity by CPI with its rent back to the payer recorded at
//! opening.
//!
//! The owner cancels a voluntary lot at any time (`CancelledByOwner`),
//! except while the Vega compliance program restricts the owner's wallet
//! (`WalletRestricted`, like every instruction the wallet signs). The
//! liquidation key may cancel a voluntary lot too, with the same reason,
//! while the trader's loss needs a forced sale (the cover's classification
//! is `SaleRequired` now, `SaleNotRequired` otherwise), or while the trader
//! is locked in a liquidation event (no accounts needed): a lot the owner
//! opened before the loss (the open refuses during one), at a price no
//! buyer meets, must not hold back the forced sale, which opens only while
//! no lot of the trader is open. The key may also cancel a voluntary lot
//! past its expiry (`expiry_ts` set and reached), which no buyer can take
//! any more, so its units are not left locked until the owner acts.
//!
//! The liquidation key cancels an uncovered-loss lot only when its trigger
//! has gone, never because nobody bought (a forced lot is not restarted for
//! lack of bids):
//!
//! - `TriggerCleared`: the trader's uncovered loss (`uncovered_loss_atoms`,
//!   the cross loss `cover_pending_loss` covers, as the purchase caps by)
//!   is 0, or below what the lot still has to raise. In the second case the
//!   loss changed since the opening (a deposit paid part of it); the keeper
//!   reopens with the current loss. Given the classification accounts, it is
//!   also cleared when the cover's classification now leaves nothing, or
//!   less than the lot still has to raise, to sell (`classification_clears`):
//!   the line could cover what the lot would sell (only pool cash or a
//!   protocol limit holds it back), and a pool shortage never forces a sale.
//!   A missing input (an unusable price, the soft pause) never clears it.
//! - `Unfillable`: only once the lot's discount ramp has ended (before
//!   that a deeper discount may still make it fillable, and the forced open
//!   tested the full discount), at the current price and the full discount,
//!   neither one raw unit nor the whole quantity the rest of the target
//!   (capped by the loss) needs can be sold with the credit line's debt
//!   still covered by the collateral held (`no_fill_passes`), so purchases
//!   are refused (`WouldUnsecureDebt`). Both ends are tried because the
//!   last unit may overshoot the loss and its cash then counts again; a lot
//!   the forced open would accept is therefore never unfillable, so the key
//!   cannot open, cancel and reopen in a loop. The loss stays pending with
//!   nothing locked.
//!
//! Anything else is `TriggerNotCleared`. The owner can never cancel a forced
//! lot, and no other key either kind (`NotLiquidationKey`).
//!
//! The liquidation key cancels a liquidation lot (`ForcedLiquidation`) so it
//! never holds its event for good: `Expired` once its life has ended,
//! `Unfillable` while its mint's auction market is disabled or its price
//! unusable, `TriggerCleared` once nothing is left for it to raise; never
//! while it holds locked proceeds (`ProceedsLocked`). The lot leaves the
//! event's list in the same instruction (`liquidation_sale::check_liquidation_cancel`).
//! Refused while no buyer could take the lot (`require_purchases_possible`:
//! Vega's global pause, `Paused`; vega-liquidity's pauses or auction flag
//! off, `AuctionsClosed`): a lot that found no buyer while purchases were
//! impossible is no evidence against its mint, and the lot simply waits for
//! the pause to end. The other kinds are not pause-gated: their cancels only
//! release collateral. The liquidation key is `ProtocolConfig::liquidation_authority`
//! (`NotLiquidationKey` for any other signer of a forced cancel or a
//! non-owner voluntary cancel). Locked sale proceeds are held on the
//! trader's collateral list with their loan/fee split, not by a lot, so a
//! close never waits for them (a liquidation lot's own lock still refuses
//! the key's cancel, `ProceedsLocked`).
//!
//! Remaining accounts:
//! - the owner's cancel, and the liquidation key's cancel of an expired
//!   voluntary lot: none;
//! - the classification (the liquidation key's voluntary cancel, and
//!   optionally `TriggerCleared`): the root's `ProtocolConfig`, the
//!   trader's settlement account, portfolio and compartment companion, its
//!   borrow consent (canonical address, an empty account when there is
//!   none), vega-liquidity's debt pool and the trader's line record; then
//!   the market triples as the
//!   cover takes them, or none (a health read then refuses,
//!   `CollateralSetIncomplete`); then, while collateral counts for margin,
//!   every held mint's (`CollateralAsset`, price account) pair, sorted;
//! - a liquidation lot: its event (writable); for `Unfillable` then the
//!   mint's `CollateralAsset`, its price account and its auction market; for
//!   `TriggerCleared`, while the debt marker is set, the debt pool and the
//!   trader's line record;
//! - `Unfillable`: the lot mint's `CollateralAsset` and its price account;
//!   then, while the trader's debt marker is set, one
//!   (`CollateralAsset`, price account) pair per other held mint, sorted by
//!   mint, and the debt pool and the trader's line record (as the
//!   uncovered-loss purchase takes them).
use crate::constants::{TRADER_SEED, VEGA_STATE_SEED};
use crate::instructions::settlement::rate_accounts::{
    RateRead, SettlementRateAccounts, SettlementRateAccountsBumps,
    __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
};
use crate::{
    clearing_core::ClearingError,
    errors::{
        CollateralAuctionError, CollateralError, LiquidationError, SettlementError, VegaError,
    },
    events::{CollateralSaleCancelReason, CollateralSaleCancelled},
    instructions::admin::clearing_funding_state::{
        FundingAdmissionError, CASH_POOL_SEED, FUNDING_CASH_SEED,
    },
    instructions::auction::buy_collateral_lot::require_lock_matches,
    instructions::auction::liquidation_sale::check_liquidation_cancel,
    instructions::auction::sale_trigger::{split_health, SaleTrigger, SaleVerdict},
    instructions::auction::{
        line_debt, load_lot, lot_curve_start, no_fill_passes, ramp_done, read_price,
        require_purchases_possible, uncovered_fees, uncovered_loss_atoms, LotCpi,
    },
    instructions::collateral::collateral_value::{quote_at, read_quotes},
    instructions::copy::follower::boxed,
    instructions::debt::cover_outcome::CoverOutcome,
    instructions::debt::credit_line::bind_line_root,
    instructions::liquidation::event_steps::store_event,
    instructions::settlement::claim_pending_gain::bind_trader_state,
    instructions::settlement::funded_health::require_distinct_except_feeds,
    math::clearing_funding::FundingCashState,
    state::{
        funding::{CashPool, FundingCash, FundingPortfolio},
        CollateralAsset, FundingCollateral, FundingSettlement, ProtocolConfig, TraderAccount,
        VegaState, BORROW_CONSENT_SEED, FUNDING_COLLATERAL_SEED, PROTOCOL_CONFIG_SEED,
    },
};
use anchor_lang::prelude::*;
use vega_liquidity::auction_math::{discount_bps, need_quantity, unit_price_6dec};
use vega_liquidity::constants::{COLLATERAL_LOT_SEED, VEGA_LIQUIDITY_CALLER_SEED};
use vega_liquidity::state::{CollateralLot, LotKind};

/// Accounts `Unfillable` takes before the other mints' pairs, and after
/// them while the debt marker is set.
const UNFILLABLE_LOT_ACCOUNTS: usize = 2;
const UNFILLABLE_DEBT_ACCOUNTS: usize = 2;
/// The classification's fixed accounts, before the triples and pairs.
const TRIGGER_ACCOUNTS: usize = 7;

#[derive(Accounts)]
#[instruction(epoch: u64, mint: Pubkey)]
pub struct CancelCollateralSale<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// The root's protocol config: its liquidation key cancels forced lots.
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    #[account(
        seeds = [TRADER_SEED, trader_account.owner.as_ref(), &trader_account.account_index.to_le_bytes()],
        bump = trader_account.bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    /// The trader's cross cash, whose negative part is the loss a forced lot
    /// was opened for. Writable: an uncovered-loss lot's sale fees due are
    /// cleared (waived) when it is cancelled.
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// The trader's collateral list in this pool; the lock is released here.
    #[account(
        mut,
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    /// Who cancels: the trader account's owner for a voluntary lot, the
    /// liquidation key (`ProtocolConfig::liquidation_authority`; no fallback
    /// while unset) for a forced one.
    pub authority: Signer<'info>,
    /// CHECK: receives the lot's rent; vega-liquidity requires the payer it
    /// recorded at opening.
    #[account(mut)]
    pub rent_payer: UncheckedAccount<'info>,
    /// CHECK: Vega's data-less PDA that signs the CPI; vega-liquidity accepts
    /// only the caller its config names (checked here before the CPI too).
    #[account(
        seeds = [VEGA_LIQUIDITY_CALLER_SEED],
        bump,
    )]
    pub liquidity_caller: UncheckedAccount<'info>,
    /// CHECK: the vega-liquidity program of this build.
    #[account(
        address = vega_liquidity::ID @ SettlementError::LiquidityBinding,
        executable,
    )]
    pub liquidity_program: UncheckedAccount<'info>,
    /// CHECK: vega-liquidity's config; checked in the handler (`load_config`, its caller).
    pub liquidity_config: UncheckedAccount<'info>,
    /// CHECK: the lot's canonical vega-liquidity address for this trader and
    /// mint; owner, layout, trader and mint checked by `load_lot`.
    #[account(
        mut,
        seeds = [COLLATERAL_LOT_SEED, trader_account.key().as_ref(), mint.as_ref()],
        bump,
        seeds::program = vega_liquidity::ID,
    )]
    pub collateral_lot: UncheckedAccount<'info>,
    /// The settlement rate the trader's cash is read at where a cancel reads
    /// it (the key's classification, the loss, the fill test). Alarm runs at
    /// the (lower) read; such a read while Broken refuses
    /// (`SettlementRateUnavailable`). The owner's cancel of its own voluntary
    /// lot and the key's cancel of an expired voluntary lot or one on a
    /// locked account read no value: they check only that this is the
    /// root's rate account or its address not created yet
    /// (`RateSourceInvalid` otherwise), never the staking accounts.
    pub rate: SettlementRateAccounts<'info>,
    /// CHECK: the owner wallet's Vega compliance record address,
    /// derived and read by `require_unrestricted` when the owner cancels;
    /// not read when the liquidation key signs.
    pub restriction: UncheckedAccount<'info>,
}

/// Cancels the open lot of `mint` for `reason`, unlocking its unsold units.
///
/// Checks, in order: the account constraints; funding domain; supported
/// root, pool of `epoch`, trader, cash and collateral list bound
/// (`Unsupported`, `Binding`, `CollateralBinding`); vega-liquidity's config
/// canonical and naming Vega's caller, a lot of this trader and mint at
/// the address, and the trader's lock on the mint equal to the lot's unsold
/// units (`LiquidityBinding`); then by the lot's kind. The settlement rate
/// accounts are checked by the branch that uses them: a branch that values
/// the cash reads them (`RateSourceInvalid`; `SettlementRateUnavailable`
/// when absent or Broken) and runs in Alarm at the read; a liquidation
/// lot's `Expired` cancel loads only the rate account's recorded marks; its
/// `Unfillable` cancel and the voluntary branches that read no value check
/// only the rate account (`RateSourceInvalid`, an absent one accepted):
/// - voluntary: `reason` is `CancelledByOwner` (`TriggerNotCleared`); the
///   signer is the owner, with no remaining accounts
///   (`CollateralSetIncomplete`), or the liquidation key (`NotLiquidationKey`
///   for any other signer), with no remaining accounts once the lot has
///   expired, else the classification accounts and a sale required now
///   (`SaleNotRequired`);
/// - uncovered loss: the signer is the liquidation key (`NotLiquidationKey`);
///   `reason` is `TriggerCleared` or `Unfillable` and its condition holds
///   (`TriggerNotCleared`), its accounts as the module docs say
///   (`CollateralSetIncomplete`, `CollateralBinding`, `OracleBinding`,
///   `LiquidityBinding`, `DebtAccountsMismatch`), and for `Unfillable` the
///   price usable now (`AuctionPriceUnavailable`);
/// - liquidation: the signer is the liquidation key (`NotLiquidationKey`),
///   purchases are possible (`Paused`, `AuctionsClosed`) and
///   `check_liquidation_cancel`'s conditions hold.
///
/// Then the unsold units are unlocked, the CPI `close_lot` runs
/// (vega-liquidity's refusals keep their codes), and
/// `CollateralSaleCancelled` is emitted.
pub fn cancel_collateral_sale<'info>(
    ctx: Context<'_, '_, 'info, 'info, CancelCollateralSale<'info>>,
    epoch: u64,
    mint: Pubkey,
    reason: CollateralSaleCancelReason,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    let remaining = ctx.remaining_accounts;
    bind_line_root(
        &a.vega_state,
        &a.pool,
        &a.trader_account,
        &a.funding_collateral,
        epoch,
    )?;
    let (pool, trader) = (a.pool.key(), a.trader_account.key());
    require!(
        a.cash.version == crate::state::funding::FUNDING_CASH_VERSION
            && a.cash.units == 1
            && a.cash.epoch == epoch
            && a.cash.pool == pool
            && a.cash.trader_account == trader,
        FundingAdmissionError::Binding
    );
    // Loaded once, on the heap: the Unfillable rule reads its pause clock.
    let liquidity = Box::new(crate::instructions::debt::debt_margin::load_config(
        &a.liquidity_config,
        &a.vega_state.settlement_mint,
    )?);
    require!(
        liquidity.vega_caller == a.liquidity_caller.key(),
        SettlementError::LiquidityBinding
    );
    let lot = load_lot(&a.collateral_lot, &trader, &mint)?
        .ok_or_else(|| error!(SettlementError::LiquidityBinding))?;
    require_lock_matches(&a.funding_collateral, &mint, &lot)?;
    // Read once, and only by a cancel that values the cash: the owner's
    // cancel of its voluntary lot and the key's cancel of an expired or
    // locked one read no rate (they only check the rate account), so a
    // Broken reading or a staking migration never holds them.
    let read_cell = core::cell::OnceCell::new();
    let read = || -> Result<&RateRead> {
        if let Some(r) = read_cell.get() {
            return Ok(r);
        }
        let r = a.rate.read(&a.vega_state.key())?;
        Ok(read_cell.get_or_init(|| r))
    };
    let rate = || read()?.protective();
    let now = Clock::get()?.unix_timestamp;
    // No fallback: while no liquidation key has accepted, only the owner
    // cancels.
    let by_adl_key = a.config.is_liquidation_signer(&a.authority.key());
    let mut by_liquidation_key = false;
    let mut event = None;
    match lot.kind {
        LotKind::Voluntary => {
            require!(
                reason == CollateralSaleCancelReason::CancelledByOwner,
                CollateralAuctionError::TriggerNotCleared
            );
            if a.authority.key() == a.trader_account.owner {
                crate::state::restriction::require_unrestricted(
                    &a.restriction,
                    &a.trader_account.owner,
                )?;
                require!(
                    remaining.is_empty(),
                    CollateralError::CollateralSetIncomplete
                );
                a.rate.check_unread(&a.vega_state.key())?;
            } else {
                require!(by_adl_key, LiquidationError::NotLiquidationKey);
                // A locked account's voluntary lot cannot fill and would hold
                // back the event's forced lot: the key cancels it.
                if (lot.expiry_ts > 0 && now >= lot.expiry_ts) || a.cash.liquidation_event_seq != 0
                {
                    require!(
                        remaining.is_empty(),
                        CollateralError::CollateralSetIncomplete
                    );
                    a.rate.check_unread(&a.vega_state.key())?;
                } else {
                    let verdict = classify(a, remaining, now, rate()?)?;
                    require!(verdict.sale() > 0, CollateralAuctionError::SaleNotRequired);
                }
                by_liquidation_key = true;
            }
        }
        LotKind::ForcedUncoveredLoss => {
            require!(by_adl_key, LiquidationError::NotLiquidationKey);
            // What the lot still raises for: the loss and its sale fees
            // due. A loss paid other than by the lot (a deposit, a draw)
            // leaves less than the lot's rest, which clears it; fees left
            // after the lot itself paid the loss keep it selling.
            let fees = uncovered_fees::fees_due(&a.cash)?;
            let r = rate()?;
            let loss = uncovered_loss_atoms(a.cash.bucket().view(r)?, a.cash.carry)?
                .checked_add(fees)
                .ok_or_else(|| error!(VegaError::MathOverflow))?;
            let cleared = match reason {
                CollateralSaleCancelReason::CancelledByOwner
                | CollateralSaleCancelReason::Expired => false,
                CollateralSaleCancelReason::TriggerCleared => {
                    let by_loss = trigger_cleared(&lot, loss);
                    if remaining.is_empty() {
                        by_loss
                    } else {
                        let verdict = classify(a, remaining, now, r)?;
                        by_loss || classification_clears(&lot, &verdict, fees)
                    }
                }
                CollateralSaleCancelReason::Unfillable => {
                    let unblocked = read()?.blocks.unblocked_ts(false, now);
                    unfillable(
                        a, remaining, &lot, &mint, &liquidity, loss, now, r, unblocked,
                    )?
                }
            };
            require!(cleared, CollateralAuctionError::TriggerNotCleared);
            // What the lot did not raise of its sale fees is waived.
            uncovered_fees::waive_fees(&mut a.cash);
        }
        // A liquidation lot ends with its event (sold, or cancelled by the
        // event's finish), or by the liquidation key when it cannot sell or
        // has nothing left to raise, so no lot holds the event for good.
        LotKind::ForcedLiquidation => {
            require!(by_adl_key, LiquidationError::NotLiquidationKey);
            require_purchases_possible(&a.vega_state, &a.liquidity_config.to_account_info())?;
            event = Some(check_liquidation_cancel(
                a, remaining, &lot, &mint, reason, now, rate,
            )?);
            by_liquidation_key = true;
        }
    }

    let remaining_units = lot
        .remaining()
        .map_err(|_| error!(VegaError::MathOverflow))?;
    // A lot sold out to its last unit has nothing locked left, and its entry
    // may be gone with the units.
    if remaining_units > 0 {
        a.funding_collateral
            .unlock_from_lot(&mint, remaining_units)?;
    }
    // Only a liquidation lot's own proceeds can be locked, and its cancel is
    // refused while they are (`check_liquidation_cancel`); a lock an earlier
    // event left on the mint is held by the collateral list, not the lot.
    let proceeds_locked = false;
    let cpi = LotCpi {
        program: &a.liquidity_program,
        config: &a.liquidity_config,
        caller: &a.liquidity_caller,
        caller_bump: ctx.bumps.liquidity_caller,
    };
    cpi.close(
        &a.collateral_lot,
        &a.rent_payer,
        lot.lot_id,
        reason.into(),
        proceeds_locked,
    )?;
    if let Some(e) = event.as_ref() {
        store_event(&remaining[0], e)?;
    }
    emit!(CollateralSaleCancelled {
        trader_account: trader,
        mint,
        lot_id: lot.lot_id,
        reason,
        quantity_unlocked: remaining_units,
        by_liquidation_key,
    });
    Ok(())
}

/// The loss the lot was opened for is gone (`loss_atoms` is 0), or is now
/// below what the lot still has to raise, so the lot no longer matches it.
pub(crate) fn trigger_cleared(lot: &CollateralLot, loss_atoms: u64) -> bool {
    loss_atoms == 0 || loss_atoms < lot.target_proceeds.saturating_sub(lot.proceeds_total)
}

/// The cover's classification now says the line or the pool state leaves
/// nothing, or less than the lot still has to raise, to sell: the cover
/// would draw, net or grow the line first (`None`); nothing is owed or all
/// was borrowed; only pool cash, the minimum draw or the per-record cap
/// holds the line back (a pool shortage never forces a sale); forced sales
/// are switched off for an account above maintenance; or `SaleRequired` for
/// less than the rest of the target. An outcome that only means an input is
/// missing (an unusable price, the soft pause, a switched-off reassessment, a
/// line refusal, a line in another pool) does not clear the lot: the
/// forced open would refuse on such data too, and the lot keeps selling.
pub(crate) fn classification_clears(lot: &CollateralLot, verdict: &SaleVerdict, fees: u64) -> bool {
    use crate::events::CoverDeferReason as D;
    match verdict.outcome {
        None
        | Some(CoverOutcome::Covered)
        | Some(CoverOutcome::Borrowed { .. })
        | Some(CoverOutcome::PoolShort { .. }) => true,
        Some(CoverOutcome::Deferred {
            reason: D::BelowMinimumDraw | D::LineCap | D::SaleDisabled,
            ..
        }) => true,
        // The lot's rest includes its sale fees due (`fees`).
        Some(CoverOutcome::SaleRequired { sale, .. }) => {
            u128::from(sale) + u128::from(fees)
                < u128::from(lot.target_proceeds.saturating_sub(lot.proceeds_total))
        }
        Some(CoverOutcome::Deferred { .. }) | Some(CoverOutcome::PriceUnavailable) => false,
    }
}

/// The cover's classification of the trader now, from the classification
/// accounts (module docs), each bound here: the config at its canonical
/// address, the settlement account, portfolio and companion to this pool,
/// epoch and trader, the consent at its canonical address; vega-liquidity's
/// accounts and the margin accounts are bound as the cover binds them. No account may repeat a named one or another (price feeds may).
#[inline(never)]
fn classify<'info>(
    a: &CancelCollateralSale<'info>,
    remaining: &'info [AccountInfo<'info>],
    now: i64,
    rate: u64,
) -> Result<SaleVerdict> {
    require!(
        remaining.len() >= TRIGGER_ACCOUNTS,
        CollateralError::CollateralSetIncomplete
    );
    let (fixed, health) = remaining.split_at(TRIGGER_ACCOUNTS);
    let [config_ai, settlement_ai, portfolio_ai, compartment, consent, debt_pool, record] = fixed
    else {
        return err!(CollateralError::CollateralSetIncomplete);
    };
    let root = a.vega_state.key();
    let (pool, trader, epoch) = (a.pool.key(), a.trader_account.key(), a.pool.epoch);
    let config = boxed::<ProtocolConfig>(config_ai)?;
    let config_key = Pubkey::create_program_address(
        &[PROTOCOL_CONFIG_SEED, root.as_ref(), &[config.bump]],
        &crate::ID,
    )
    .map_err(|_| error!(ClearingError::Binding))?;
    require_keys_eq!(config_ai.key(), config_key, ClearingError::Binding);
    let settlement = boxed::<FundingSettlement>(settlement_ai)?;
    settlement.require_bound(settlement_ai.key(), pool, epoch, trader)?;
    let portfolio = boxed::<FundingPortfolio>(portfolio_ai)?;
    let companion = bind_trader_state(pool, epoch, trader, &a.cash, &portfolio, compartment)?;
    let (consent_key, _) = Pubkey::find_program_address(
        &[BORROW_CONSENT_SEED, root.as_ref(), trader.as_ref()],
        &crate::ID,
    );
    require_keys_eq!(consent.key(), consent_key, ClearingError::Binding);
    let pairs = if config.collateral_margin {
        2 * a.funding_collateral.balances.len()
    } else {
        0
    };
    let positions = usize::from(portfolio.state.position_count);
    let (markets_end, markets_omitted) = split_health(health.len(), positions, pairs)?;
    // The rent payer may be the signer (a key that paid for its own lot):
    // that key is then counted once.
    let mut named = a.to_account_infos();
    if a.rent_payer.key() == a.authority.key() {
        if let Some(i) = named.iter().rposition(|x| x.key() == a.rent_payer.key()) {
            named.remove(i);
        }
    }
    // The config is also named in the context (the key check reads it):
    // the classification's copy must be that same account.
    require_keys_eq!(config_ai.key(), a.config.key(), ClearingError::Binding);
    named.extend(fixed[1..].iter().cloned());
    require_distinct_except_feeds(&named, health, markets_end / 3)?;
    SaleTrigger {
        root: &a.vega_state,
        config: &config,
        pool: &a.pool,
        trader: &a.trader_account,
        settlement: &settlement,
        cash: &a.cash,
        portfolio: &portfolio,
        carry: companion.as_deref(),
        collateral: &a.funding_collateral,
        consent,
        liquidity_config: &a.liquidity_config,
        debt_pool,
        borrow_record: record,
        caller: a.liquidity_caller.key(),
        rate,
        snapshot: None,
    }
    .judge(health, markets_omitted, now)
}

/// Whether no purchase of the lot can pass now (`no_fill_passes` at the
/// current price and, once the ramp has ended, the full discount: neither
/// one raw unit nor the whole need keeps the line's debt covered). Never
/// before the ramp ends (`ramp_done`, from `lot_curve_start`: a pause that
/// blocked every buyer restarts it). With the debt marker clear the line owes
/// nothing and every fill passes.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn unfillable<'info>(
    a: &CancelCollateralSale<'info>,
    remaining: &[AccountInfo<'info>],
    lot: &CollateralLot,
    mint: &Pubkey,
    liquidity: &vega_liquidity::state::LiquidityConfig,
    loss_atoms: u64,
    now: i64,
    rate: u64,
    rate_unblocked_ts: i64,
) -> Result<bool> {
    let list = &a.funding_collateral;
    let others: Vec<Pubkey> = list
        .balances
        .iter()
        .map(|b| b.mint)
        .filter(|m| m != mint)
        .collect();
    let tail = if list.has_debt {
        2 * others.len() + UNFILLABLE_DEBT_ACCOUNTS
    } else {
        0
    };
    require!(
        remaining.len() == UNFILLABLE_LOT_ACCOUNTS + tail,
        CollateralError::CollateralSetIncomplete
    );
    let root = a.vega_state.key();
    // The registry binding of the margin reads; the entry is then read from
    // the bound account.
    read_quotes(root, &[*mint], &remaining[..2], now)?;
    let asset = CollateralAsset::try_deserialize(&mut remaining[0].try_borrow_data()?.as_ref())?;
    if !list.has_debt || loss_atoms == 0 {
        return Ok(false);
    }
    // While the discount still ramps, a lot that cannot be filled now may be
    // filled later at a deeper discount, and the forced open tested the full
    // one; claiming it unfillable then would let the key cancel and reopen,
    // restarting the ramp, in a loop.
    // The ramp counts from the curve's start: after a pause that blocked
    // every buyer it ramps again from 0, and the lot is not unfillable
    // before it reaches its full discount once more.
    let start = lot_curve_start(
        lot.opened_ts,
        liquidity,
        &a.vega_state,
        rate_unblocked_ts,
        now,
    );
    if !ramp_done(start, lot.ramp_secs, now)? {
        return Ok(false);
    }
    let price = read_price(&asset, &remaining[1])?.price;
    let unit = unit_price_6dec(
        price,
        discount_bps(
            start,
            now,
            lot.max_discount_bps,
            lot.ramp_secs,
            lot.haircut_bps,
        ),
    )?;
    let available = lot
        .remaining()
        .map_err(|_| error!(VegaError::MathOverflow))?;
    let left = lot
        .target_proceeds
        .saturating_sub(lot.proceeds_total)
        .min(loss_atoms);
    if need_quantity(left, available, unit, lot.collateral_decimals)? == 0 {
        return Ok(false);
    }
    let pairs_end = UNFILLABLE_LOT_ACCOUNTS + 2 * others.len();
    let mut quotes = read_quotes(
        root,
        &others,
        &remaining[UNFILLABLE_LOT_ACCOUNTS..pairs_end],
        now,
    )?;
    quotes.push(quote_at(&asset, price));
    quotes.sort_by_key(|q| q.mint);
    let debt = line_debt(
        &a.vega_state.settlement_mint,
        a.trader_account.key(),
        &a.liquidity_config,
        &remaining[pairs_end],
        &remaining[pairs_end + 1],
        now,
    )?;
    no_fill_passes(
        &quotes,
        &list.balances,
        FundingCashState {
            cash_numerator: a.cash.bucket().view(rate)?,
            remainder: a.cash.carry,
        },
        *mint,
        lot.collateral_decimals,
        available,
        unit,
        left,
        debt,
    )
}

#[cfg(test)]
mod tests;
