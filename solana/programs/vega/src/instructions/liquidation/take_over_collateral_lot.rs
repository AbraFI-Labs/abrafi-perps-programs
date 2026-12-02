//! `take_over_collateral_lot`: an open liquidation event at its Sale stage
//! takes over the trader's running uncovered-loss (kind 0) or voluntary
//! (kind 2) lot of `mint`, so an existing lot never blocks the liquidation's
//! sale. The liquidation key signs.
//!
//! vega-liquidity turns the lot into a liquidation lot of the event
//! (`convert_lot`): its opening time and curve are kept, so the discount
//! ramp does not restart, and a voluntary limit price and expiry are
//! dropped. The lot's new target is what a new liquidation lot would get
//! (`liquidation_sale::event_sale_target`): the live pending loss, the loan
//! beyond the counted collateral and beyond loan parts already held as
//! locked proceeds, and both sale fees on them, each rounded up, plus what
//! the event still owes back to the insurance fund and the debt pool for
//! restored collateral. The lot
//! counts it on top of what it has already raised. The trader's other
//! unlocked units of `mint` are locked into the lot too, as a new
//! liquidation lot locks the whole free balance. From then on the lot is the
//! event's: its purchases pay the event's waterfall, and the finish or the
//! key's cancels end it. An uncovered-loss lot's own sale fees still due are
//! replaced by the event's (they were on the same loss).
//!
//! One forced lot of the event at a time, as for a new liquidation lot: the
//! event must list no lot (`LotAlreadyOpen`). A trader's other voluntary
//! lots cannot fill while the account is locked, and are taken over one
//! after another, or cancelled by the key.
//!
//! The soft pause is not read: it never stops a liquidation stage. No price
//! is read either (the lot keeps selling at the oracle price less its
//! discount at each purchase), so a stale feed never stops a takeover.
//!
//! Checks, in order: the account constraints (canonical root, config, pool,
//! policy, trader, cash, collateral list, Vega's caller PDA, vega-liquidity's
//! program, the lot at its canonical vega-liquidity address and owned by
//! it); funding domain; the liquidation key (`NotLiquidationKey`); the
//! global pause (`Paused`); pool, config, policy and trader bound
//! (`Binding`); policy enabled (`PolicyDisabled`); the sale-stage pause bit
//! clear (`StagePaused`); the trader's open event (`EventMismatch`) at Sale
//! (`WrongStage`); the collateral list bound; a kind-0 or kind-2 lot of the
//! trader and `mint` (`NoLotToTakeOver`); its lock matching the lot
//! (`LiquidityBinding`); no event lot listed (`LotAlreadyOpen`); the
//! settlement rate (`RateSourceInvalid`; `SettlementRateUnavailable` while
//! Broken; Alarm runs at the read); the target
//! (`EventCoverRequired`, `SnapshotExpired`, `SaleTargetMet` as for a new
//! liquidation lot); with collateral counted and a loan part, the lot's
//! maximum discount below its haircut (`DiscountNotBelowHaircut`). Then the
//! lock, the CPI `convert_lot` (vega-liquidity's refusals keep their codes)
//! and `CollateralSaleTakenOver`.
use crate::constants::{
    FUNDING_CASH_SEED, FUNDING_COLLATERAL_SEED, CASH_POOL_SEED, LIQUIDATION_POLICY_SEED,
    PROTOCOL_CONFIG_SEED, TRADER_SEED, VEGA_STATE_SEED,
};
use crate::{
    clearing_core::ClearingError,
    errors::{CollateralAuctionError, LiquidationError, SettlementError, VegaError},
    events::{CollateralSaleKind, CollateralSaleTakenOver},
    instructions::auction::buy_collateral_lot::require_lock_matches,
    instructions::auction::liquidation_sale::{
        deficit_cannot_converge, event_sale_target, lot_expiry, TargetReads,
    },
    instructions::auction::uncovered_fees::waive_fees,
    instructions::auction::{load_lot, LotCpi},
    instructions::collateral::collateral_value::require_collateral_list,
    instructions::liquidation::event_steps::{load_event, store_event},
    instructions::liquidation::health_snapshot::require_cash,
    state::{
        config::{ProtocolConfig, PROTOCOL_CONFIG_VERSION},
        funding::{FundingCash, CashPool},
        EventLot, EventSale, FundingCollateral, LiquidationPolicy, LiquidationStage,
        TraderAccount, VegaState, PAUSE_SALE_STAGE,
    },
};
use crate::instructions::settlement::rate_accounts::{
    SettlementRateAccounts, SettlementRateAccountsBumps, __client_accounts_settlement_rate_accounts,
    __cpi_client_accounts_settlement_rate_accounts,
};
use anchor_lang::prelude::*;
use anchor_lang::InstructionData;
use vega_liquidity::constants::{COLLATERAL_LOT_SEED, INTERFACE_VERSION, VEGA_LIQUIDITY_CALLER_SEED};
use vega_liquidity::instructions::ConvertLotArgs;
use vega_liquidity::state::LotKind;

#[derive(Accounts)]
#[instruction(epoch: u64, mint: Pubkey)]
pub struct TakeOverCollateralLot<'info> {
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
    /// The trader's cross cash (the pending loss in the target). Writable:
    /// the takeover advances `health_seq` and clears an uncovered-loss lot's
    /// own fee dues.
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// The trader's collateral list; the rest of the mint is locked here.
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
    /// CHECK: vega-liquidity's config; checked by
    /// `debt_margin::load_line_accounts` (canonical, naming Vega's caller).
    pub liquidity_config: UncheckedAccount<'info>,
    /// CHECK: the debt pool of the USDaf mint; checked by
    /// `debt_margin::load_line_accounts`.
    pub debt_pool: UncheckedAccount<'info>,
    /// CHECK: the trader's line record (an empty account when there is
    /// none); checked by `debt_margin::load_line_accounts`.
    pub borrow_record: UncheckedAccount<'info>,
    /// CHECK: Vega's data-less PDA that signs the CPI.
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
    /// CHECK: the trader's lot of `mint` at its canonical vega-liquidity
    /// address; read by `load_lot` (an empty address is no lot,
    /// `NoLotToTakeOver`; any other owner `LiquidityBinding`), converted by
    /// vega-liquidity.
    #[account(
        mut,
        seeds = [COLLATERAL_LOT_SEED, trader_account.key().as_ref(), mint.as_ref()],
        bump,
        seeds::program = vega_liquidity::ID,
    )]
    pub collateral_lot: UncheckedAccount<'info>,
    /// The liquidation key.
    pub signer: Signer<'info>,
    /// The settlement rate the event's sale target reads the loss and the
    /// snapshot's equity at: Alarm runs at the (lower) read; a Broken reading
    /// refuses (`SettlementRateUnavailable`).
    pub rate: SettlementRateAccounts<'info>,
}

pub fn take_over_collateral_lot<'info>(
    ctx: Context<'_, '_, '_, 'info, TakeOverCollateralLot<'info>>,
    epoch: u64,
    mint: Pubkey,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let caller_bump = ctx.bumps.liquidity_caller;
    let a = ctx.accounts;
    require!(
        a.config.is_liquidation_signer(&a.signer.key()),
        LiquidationError::NotLiquidationKey
    );
    require!(!a.vega_state.global_pause, VegaError::Paused);
    let root = a.vega_state.key();
    let (pool, trader) = (a.pool.key(), a.trader_account.key());
    a.pool.require_binding(epoch, &root)?;
    require!(
        a.config.version == PROTOCOL_CONFIG_VERSION
            && a.policy.pool == pool
            && a.trader_account.vega_state == root,
        ClearingError::Binding
    );
    require_cash(&a.cash, &pool, epoch, &trader)?;
    require!(a.policy.enabled, LiquidationError::PolicyDisabled);
    require!(
        a.policy.pause_bits & PAUSE_SALE_STAGE == 0,
        LiquidationError::StagePaused
    );
    let event_ai = a.event.to_account_info();
    let mut event = load_event(&event_ai, &trader, &pool, &a.cash)?;
    require!(event.stage == LiquidationStage::Sale, LiquidationError::WrongStage);
    require_collateral_list(&a.funding_collateral, pool, epoch, trader)?;
    let lot = load_lot(&a.collateral_lot, &trader, &mint)?
        .filter(|l| l.kind != LotKind::ForcedLiquidation)
        .ok_or_else(|| error!(CollateralAuctionError::NoLotToTakeOver))?;
    require_lock_matches(&a.funding_collateral, &mint, &lot)?;
    require!(event.lots.is_empty(), CollateralAuctionError::LotAlreadyOpen);
    // One forced lot of the trader at a time: while another mint's units sit
    // in a lot (an uncovered-loss lot still raising its fees), a voluntary
    // lot is not taken over beside it. The uncovered-loss lot itself is
    // always taken over (it is the forced one), so the key never waits.
    require!(
        lot.kind != LotKind::Voluntary || !other_lot_running(&a.funding_collateral, &mint),
        CollateralAuctionError::LotAlreadyOpen
    );
    let rate = a.rate.read(&root)?.protective()?;
    let now = Clock::get()?.unix_timestamp;
    let t = event_sale_target(
        &TargetReads {
            settlement_mint: a.vega_state.settlement_mint,
            config: &a.config,
            pool: &a.pool,
            cash: &a.cash,
            funding_collateral: &a.funding_collateral,
            liquidity_config: &a.liquidity_config,
            debt_pool: &a.debt_pool,
            borrow_record: &a.borrow_record,
            rate,
        },
        &event,
        &a.policy,
        &trader,
        now,
    )?;
    require!(
        !deficit_cannot_converge(event.snapshot.collateral_counts, t.loan, lot.max_discount_bps, lot.haircut_bps),
        LiquidationError::DiscountNotBelowHaircut
    );
    let overflow = || error!(VegaError::MathOverflow);
    let free = a
        .funding_collateral
        .balances
        .iter()
        .find(|b| b.mint == mint)
        .map(|b| b.unlocked())
        .transpose()?
        .unwrap_or(0);
    if free > 0 {
        a.funding_collateral.lock_in_lot(&mint, free)?;
    }
    let quantity = lot.quantity_locked.checked_add(free).ok_or_else(overflow)?;
    let target_proceeds = lot.proceeds_total.checked_add(t.target).ok_or_else(overflow)?;
    let cpi = LotCpi {
        program: &a.liquidity_program,
        config: &a.liquidity_config,
        caller: &a.liquidity_caller,
        caller_bump,
    };
    cpi.invoke_with(
        &[(a.collateral_lot.to_account_info(), true, false)],
        vega_liquidity::instruction::ConvertLot {
            args: ConvertLotArgs {
                interface_version: INTERFACE_VERSION,
                lot_id: lot.lot_id,
                liquidation_event: event_ai.key(),
                target_proceeds,
                quantity,
            },
        }
        .data(),
    )?;
    if lot.kind == LotKind::ForcedUncoveredLoss {
        // The event's fees on the same loss replace the lot's own.
        waive_fees(&mut a.cash);
    }
    event.lots.push(EventLot {
        lot: a.collateral_lot.key(),
        mint,
    });
    event.sale = EventSale {
        loan_due: t.loan,
        liquidation_fee_due: t.liquidation_fee,
        auction_fee_due: t.auction_fee,
        last_sale_ts: event.sale.last_sale_ts,
        lot_expires_ts: lot_expiry(now, lot.ramp_secs)?,
        loan_locked: 0,
        auction_fee_locked: 0,
        lender_loss_due: t.lender_loss,
        insurance_due: t.insurance,
        adl_due: t.adl_cover,
    };
    event.last_progress_ts = now;
    store_event(&event_ai, &event)?;
    emit!(CollateralSaleTakenOver {
        trader_account: trader,
        event_seq: event.event_seq,
        mint,
        lot_id: lot.lot_id,
        from_kind: CollateralSaleKind::from(lot.kind),
        target: t.target,
        quantity,
        quantity_added: free,
    });
    // As every sale open: a snapshot taken before it is void.
    a.cash.bump_health_seq()?;
    Ok(())
}

/// Whether units of a mint other than `mint` sit in a lot of the trader.
pub(crate) fn other_lot_running(list: &crate::state::FundingCollateral, mint: &Pubkey) -> bool {
    list.balances.iter().any(|b| b.mint != *mint && b.locked_in_lot > 0)
}

#[cfg(test)]
mod tests;
