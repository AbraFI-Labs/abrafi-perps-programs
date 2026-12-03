//! `advance_liquidation_stage`: moves an open event between stages when the
//! condition of that transition holds, read from the event's fresh
//! snapshot and the live pending loss. The liquidation key signs.
//!
//! Transitions built so far (every other pair is refused, `StageConditions`; a source stage that is not the current
//! one is `WrongStage`). The core build (no `borrow-auction`) has no line, lot or sale: it refuses every pair into Repay, Sale or LenderLoss, and has the last row:
//!
//! | From → to | Condition |
//! |---|---|
//! | Reduce → Reduce | resumes reduction: health below the target and a held market whose demand had left its round; the demand is registered again |
//! | Reduce → Sale | flat, a cover ran since the last fill, the account is not a settled or secured loan (no loss pending and the loan within the counted collateral), and it is below maintenance with the loss counted, or the loss is one the line cannot cover |
//! | Reduce → Closed | a cover ran since the last fill, a loss is pending, and equity with the loss counted is at or above the target: a loss left by a pool shortage or a deferral stays pending for the ordinary cover; with positions open (full build only, the core build has no line or sale), a loss the line cannot cover is handed off to a forced uncovered-loss sale |
//! | Reduce → Repay | a cover ran since the last fill; flat, or at the target; the snapshot's debt > 0; a repayment would pay something (repayable cash and headroom); the repay setting on (margin events) |
//! | Repay → Reduce | below the target, and a loan-health event or positions still open (a flat margin event never returns) |
//! | Repay → Sale | flat; a cover and a repayment ran since the last fill, nothing repayable is left, the loan is not settled or secured, and a deficit remains, or the account is below maintenance, or the loss is one the line cannot cover |
//! | Repay → Closed | a repayment ran since the last fill; at the target; no pending loss; no deficit (debt settled or within the counted collateral) |
//! | Sale → Closed | no event lot open, no dues of restored collateral the trader can still pay (`RestoredClaimsDue`: what the insurance fund paid and loss ADL covered on the event and the loan the lenders wrote off, not yet paid back, while the trader holds collateral units; a lot sells them, or an unsellable mint is recovered for them and released), no recovered collateral still backing the event (`RecoveredUnitsBacking`: restore or release it first; a closed event can do neither), the line's live debt 0 or (collateral counted) within the haircut credit of a snapshot completed after the last purchase or recovery (`SnapshotExpired` for an older one), and no pending loss, or (flat) only a loss the last cover left for a pool shortage or a deferral with equity, the loss counted, at or above maintenance: a pool shortage alone never sells a healthy account's collateral, the loss stays pending for the ordinary cover |
//! | Sale → LenderLoss | no position left open in a market the escape released (`ReleasedPositionOpen`, as for every move into LenderLoss); flat, no event lot open, no pending loss, live debt > 0 and not within the haircut credit (a secured loan is never written off), no collateral units left at all (sellable mints sold; a mint recorded unsellable moved to its recovery vault by `recover_unsellable_collateral`), and no free cash left to repay it (`RepayDue` otherwise); with collateral counted, the snapshot completed after the last purchase or recovery (`SnapshotExpired`) |
//! | Sale → Insurance | no event lot open, a pending loss, no collateral units left at all (as Sale → LenderLoss); no position left open in a market the escape released (`ReleasedPositionOpen`); the sale-stage pause bit clear |
//! | Insurance → LossAdl | a pending loss, and insurance can pay no more: the event's budget spent or the fund empty; no position left open in a market the escape released (`ReleasedPositionOpen`); the `insurance` pause bit clear (loss ADL never runs ahead of insurance) |
//! | Insurance → LenderLoss, LossAdl → LenderLoss | as Sale → LenderLoss: insurance (or a deposit) paid the loss, the loan is left with no collateral and no free cash to repay it |
//! | Reduce → Insurance (core build only) | flat, a cover ran since the last fill, a pending loss, below maintenance with the loss counted, no event lot open and no collateral left; no position left open in a market the escape released (`ReleasedPositionOpen`) |
//!
//! The Sale stage is entered only flat (here and at begin), so a sale never
//! runs while positions can still lose: with positions open the event stays
//! in, or returns to, Reduce, or ends by the cure finish.
//!
//! Every Reduce exit to Sale or Closed also waits for a repayment that is due
//! (one would pay something now) and has not run since the last fill: losses
//! first, then the loan, then the sale or the close.
//!
//! "Due" and "repayable" are read without debt accounts: live cross cash and
//! the collateral list's locked proceeds, and the event snapshot's debt
//! (rebased by part 2 and by every repayment) without the interest bound.
//! Charging the bound would make a reservation alone look like debt forever
//! (the bound grows on R every second) while the live line may owe nothing,
//! and the repayment it then waits for would be refused for good; the
//! snapshot's debt is the line's at its last reading, so a deposit that
//! repaid the line since is cleared by refreshing the snapshot.
//!
//! Entering Sale and the hand-off are refused while the policy's sale-stage
//! pause bit is set (`StagePaused`); entering Repay while the repay bit is
//! set.
//!
//! A pool cash shortage alone never leads to a sale: with health at its
//! target it closes the event with the loss pending. The Sale exits wait for
//! every event lot to end and, except for a loan the counted collateral
//! secures or a healthy account's pool-short loss, for the collateral to run
//! out: sold, or recorded as unsellable and moved to its recovery vault, so
//! the trader never keeps collateral while its loan is written off or
//! insurance pays its loss. Nothing here can skip a sale that could still
//! happen.
//! At Insurance the fund pays the loss (`apply_liquidation_insurance`); an
//! event whose loss it paid in full finishes (flat and settled) or, with a
//! loan left and nothing to sell, moves to LenderLoss. At LossAdl winners'
//! profit covers the rest (`loss_adl`); with none left to take the event
//! waits with its residual.
//!
//! Leaving Reduce takes the event's demand off every round it still counts
//! on. Remaining accounts: one (`PerpMarket`, round) pair per market whose
//! demand moves (leaves, or for Reduce → Reduce, is registered again), in
//! the event's order; from Insurance, first, the pool's insurance fund at
//! its canonical address (`Binding`); from Sale, Insurance or LossAdl,
//! then, while the trader's debt marker is set, exactly vega-liquidity's
//! program, Vega's caller PDA, its config, the debt pool (writable) and the
//! line record (writable), none while it is clear (`DebtAccountsMismatch`).
//!
//! Settlement rate: the `rate` accounts (`settlement_rate`, the staking
//! vault, the sUSDaf mint) come after the fixed accounts. The step runs at
//! the protective reading: the guarded rate when Valid, the (lower) read in
//! Alarm; while Broken it refuses with `SettlementRateUnavailable` (8000)
//! and writes nothing. A refused rate account is `RateSourceInvalid` (9220),
//! an absent one 8000.
use crate::constants::{
    FUNDING_CASH_SEED, FUNDING_COLLATERAL_SEED, CASH_POOL_SEED, LIQUIDATION_POLICY_SEED,
    PROTOCOL_CONFIG_SEED, VEGA_STATE_SEED,
};
use crate::{
    clearing_core::ClearingError,
    errors::{LiquidationError, LiquidationRecoveryError, VegaError},
    events::LiquidationStageAdvanced,
    instructions::liquidation::event_steps::{
        fresh_equity, load_event, par_live_cash_exact, quote_repay, unconverted_snapshot_rate,
        released_leg_open, remove_all_demand, repay_enabled, snapshot_debt_now, snapshot_flat,
        store_event, unbacked_loss, RepayRead, DEMAND_REMOVAL_ACCOUNTS,
    },
    instructions::collateral::collateral_value::require_collateral_list,
    instructions::auction::liquidation_sale::{
        collateral_units_left, h_current, restored_claims_hold_the_event,
    },
    instructions::liquidation::finish_liquidation::{load_live_line, LoanFacts},
    instructions::liquidation::rate_paths::pending_loss_atoms,
    // The `__client_accounts_*` / `__cpi_client_accounts_*` modules Anchor
    // generates for the nested `rate` group must be in scope here.
    instructions::settlement::rate_accounts::{
        SettlementRateAccounts, SettlementRateAccountsBumps,
        __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
    },
    math::liquidation_shares::fee_free,
    instructions::liquidation::health_snapshot::require_cash,
    math::liquidation::liquidation_target,
    state::{
        config::{ProtocolConfig, PROTOCOL_CONFIG_VERSION},
        funding::{FundingCash, CashPool},
        liquidation_round_address, with_round, FundingCollateral, LiquidationEvent,
        LiquidationPolicy, LiquidationStage, LiquidationTrigger, PerpMarket, TraderAccount,
        VegaState, COVER_DEFERRED, COVER_NONE, COVER_POOL_SHORT, COVER_SALE_REQUIRED,
        PAUSE_INSURANCE, PAUSE_REDUCE, PAUSE_REPAY, PAUSE_SALE_STAGE,
    },
};
use anchor_lang::prelude::*;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct AdvanceLiquidationStage<'info> {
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
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// CHECK: the trader's open event, loaded and bound to the lock in the
    /// handler (`EventMismatch` otherwise).
    #[account(mut)]
    pub event: UncheckedAccount<'info>,
    /// The liquidation key.
    pub signer: Signer<'info>,
    /// The trader's collateral list: the proceeds held for a sale's
    /// repayment are not repayable.
    #[account(
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    /// The settlement rate the stage reads cash at.
    pub rate: SettlementRateAccounts<'info>,
}

/// The facts a transition is judged on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct StageFacts {
    /// Equity with the pending loss counted, exact units.
    pub equity: i128,
    pub mm: u128,
    pub target: u128,
    pub pending_loss: u64,
    pub flat: bool,
    /// The last cover's outcome since the last fill (`COVER_*`).
    pub cover_outcome: u8,
    /// A held market whose demand left its round (Reduce → Reduce).
    pub demand_missing: bool,
    /// The loan against the counted collateral (finish's rule).
    pub loan: LoanFacts,
    /// A leftover-cash repayment ran since the last fill.
    pub repaid_since_fill: bool,
    /// What a repayment would pay now (`event_steps::quote_repay` on the
    /// snapshot's debt), USDaf atoms; 0 while the repay setting is off.
    pub repay_now: u64,
    /// Repayable cash now, USDaf atoms.
    pub repayable: u64,
    /// The repayment applies (loan-health event, or the setting on).
    pub repay_enabled: bool,
    /// The event was begun on loan health.
    pub loan_health: bool,
    /// The event lists an open forced lot.
    pub lots_open: bool,
    /// The trader still holds collateral units of any mint (a mint recorded
    /// as unsellable counts until its units are moved to recovery).
    pub collateral_left: bool,
    /// What the line owes now, USDaf atoms (read for the Sale exits only).
    pub live_debt: u64,
    /// Collateral counts for margin, the snapshot's haircut credit was read
    /// after the last purchase, and it covers the live debt.
    pub live_debt_secured: bool,
    /// Insurance can pay no more: the event's budget is spent or the fund is
    /// empty (read for the Insurance exits only).
    pub insurance_exhausted: bool,
    /// Collateral a restore gave back still owes the insurance fund or the
    /// lenders for the event, and the trader still holds collateral units
    /// that could pay them (`restored_claims_hold_the_event`).
    pub restored_claims_held: bool,
    /// A record of collateral recovered for the event still backs it
    /// (`backing_records` > 0).
    pub units_backing: bool,
    /// A market the escape released still holds a position
    /// (`event_steps::released_leg_open`).
    pub released_open: bool,
}

impl StageFacts {
    /// No repayment is due, or one ran since the last fill.
    fn repay_settled(&self) -> bool {
        self.repay_now == 0 || self.repaid_since_fill
    }
}

/// Whether `from → to` starts selling collateral: entering Sale, or the
/// hand-off of a loss the line cannot cover to a forced sale while
/// positions stay open. The sale-stage pause bit stops both.
pub(crate) fn starts_a_sale(from: LiquidationStage, to: LiquidationStage, f: &StageFacts) -> bool {
    use LiquidationStage as S;
    match (from, to) {
        (_, S::Sale) => true,
        (S::Reduce, S::Closed) => !f.flat && f.cover_outcome == COVER_SALE_REQUIRED,
        _ => false,
    }
}

fn at_least(equity: i128, level: u128) -> bool {
    equity >= 0 && equity.unsigned_abs() >= level
}

/// A flat account at or above maintenance (the loss counted) whose pending
/// loss the last cover left for a pool shortage or a deferral: the loss
/// waits for the ordinary cover, never for a sale of the trader's
/// collateral. Read only by the Sale exit.
#[cfg(feature = "borrow-auction")]
pub(crate) fn healthy_pool_short_loss(f: &StageFacts) -> bool {
    f.flat
        && f.pending_loss > 0
        && matches!(f.cover_outcome, COVER_POOL_SHORT | COVER_DEFERRED)
        && at_least(f.equity, f.mm)
}

/// Whether `from → to` may happen on `f`: `StageConditions` for a pair not
/// built or a condition that does not hold.
pub(crate) fn check_transition(from: LiquidationStage, to: LiquidationStage, f: &StageFacts) -> Result<()> {
    use LiquidationStage as S;
    let covered_since_fill = f.cover_outcome != COVER_NONE;
    let ok = match (from, to) {
        (S::Reduce, S::Reduce) => f.demand_missing && !at_least(f.equity, f.target),
        #[cfg(feature = "borrow-auction")]
        (S::Reduce, S::Sale) => {
            // A covered loan within the counted collateral stays a secured
            // loan: the flat finish ends the event, nothing is sold. With
            // collateral not counted the loan itself is the sale target.
            let secured = f.pending_loss == 0 && f.loan.settled_or_secured();
            f.flat
                && covered_since_fill
                && f.repay_settled()
                && !secured
                && (!at_least(f.equity, f.mm)
                    || (f.pending_loss > 0 && f.cover_outcome == COVER_SALE_REQUIRED))
        }
        #[cfg(feature = "borrow-auction")]
        (S::Reduce, S::Repay) => {
            covered_since_fill
                && f.repay_enabled
                && (f.flat || at_least(f.equity, f.target))
                && f.loan.debt > 0
                && f.repayable > 0
                && f.repay_now > 0
        }
        // Reduction resumes below the target while positions are open; a
        // loan-health event also returns flat (its trigger is the loan).
        #[cfg(feature = "borrow-auction")]
        (S::Repay, S::Reduce) => (f.loan_health || !f.flat) && !at_least(f.equity, f.target),
        #[cfg(feature = "borrow-auction")]
        (S::Repay, S::Sale) => {
            let secured = f.pending_loss == 0 && f.loan.settled_or_secured();
            f.flat
                && covered_since_fill
                && f.repaid_since_fill
                && f.repayable == 0
                && !secured
                && (f.pending_loss == 0
                    || !at_least(f.equity, f.mm)
                    || f.cover_outcome == COVER_SALE_REQUIRED)
        }
        #[cfg(feature = "borrow-auction")]
        (S::Repay, S::Closed) => {
            f.repaid_since_fill
                && at_least(f.equity, f.target)
                && f.pending_loss == 0
                && f.loan.settled_or_secured()
        }
        (S::Reduce, S::Closed) => {
            covered_since_fill
                && f.repay_settled()
                && f.pending_loss > 0
                && at_least(f.equity, f.target)
                && match f.cover_outcome {
                    COVER_POOL_SHORT | COVER_DEFERRED => true,
                    // A flat account's uncovered loss is sold inside the
                    // event (Reduce → Sale); with positions open it is handed off.
                    #[cfg(feature = "borrow-auction")]
                    COVER_SALE_REQUIRED => !f.flat,
                    _ => false,
                }
        }
        // Every lot ended, the loan repaid or within the counted collateral,
        // and nothing pending but a loss a pool shortage or a deferral left
        // on a healthy account: the sale is done.
        #[cfg(feature = "borrow-auction")]
        (S::Sale, S::Closed) => {
            !f.lots_open
                && (f.live_debt == 0 || f.live_debt_secured)
                && (f.pending_loss == 0 || healthy_pool_short_loss(f))
        }
        // The collateral ran out before the loan was repaid: what the line
        // still owes beyond the trader's free cash is the lenders' loss (the
        // free cash is checked by the caller, `RepayDue`). A loan the
        // counted collateral secures is never written off.
        #[cfg(feature = "borrow-auction")]
        (S::Sale, S::LenderLoss) => {
            f.flat
                && !f.lots_open
                && f.pending_loss == 0
                && f.live_debt > 0
                && !f.live_debt_secured
                && !f.collateral_left
        }
        // The collateral ran out before the trading loss was paid.
        #[cfg(feature = "borrow-auction")]
        (S::Sale, S::Insurance) => !f.lots_open && f.pending_loss > 0 && !f.collateral_left,
        // Without the auction there is no sale: a flat account below
        // maintenance (the loss counted) whose loss the event cover left
        // goes from Reduce to the insurance fund. Nothing can be open or
        // left to sell, and a position the escape released must close first.
        #[cfg(not(feature = "borrow-auction"))]
        (S::Reduce, S::Insurance) => {
            f.flat
                && covered_since_fill
                && f.pending_loss > 0
                && !at_least(f.equity, f.mm)
                && !f.lots_open
                && !f.collateral_left
        }
        // Insurance paid what it could; the rest goes to loss ADL.
        (S::Insurance, S::LossAdl) => f.pending_loss > 0 && f.insurance_exhausted,
        // The loss is paid, but a loan is left with nothing to sell: as
        // from Sale, the lenders' loss once no free cash can repay it.
        #[cfg(feature = "borrow-auction")]
        (S::Insurance, S::LenderLoss) | (S::LossAdl, S::LenderLoss) => {
            f.flat
                && !f.lots_open
                && f.pending_loss == 0
                && f.live_debt > 0
                && !f.live_debt_secured
                && !f.collateral_left
        }
        _ => false,
    };
    require!(ok, LiquidationError::StageConditions);
    // Units a restore gave back after the fund, loss ADL or the lenders paid
    // for the event pay them back before the trader keeps any: the event
    // stays at Sale until a lot sells them, or they are recovered for those
    // dues and released to the held claim.
    require!(
        !(from == S::Sale && to == S::Closed && f.restored_claims_held),
        LiquidationRecoveryError::RestoredClaimsDue
    );
    // A closed event can neither restore nor release recovered units, and
    // the finish waits for both: closing first would lock the account for
    // good.
    require!(
        !(from == S::Sale && to == S::Closed && f.units_backing),
        LiquidationRecoveryError::RecoveredUnitsBacking
    );
    // A position left open in a market the escape released is the trader's
    // own and may still cover part of the loss or the loan: neither the
    // insurance fund, the winners nor the lenders pay while it is open.
    let pays_for_the_event = matches!(
        (from, to),
        (S::Sale, S::Insurance)
            | (S::Insurance, S::LossAdl)
            | (S::Sale, S::LenderLoss)
            | (S::Insurance, S::LenderLoss)
            | (S::LossAdl, S::LenderLoss)
    );
    // The core build's way into the insurance fund.
    #[cfg(not(feature = "borrow-auction"))]
    let pays_for_the_event = pays_for_the_event || (from, to) == (S::Reduce, S::Insurance);
    require!(
        !(f.released_open && pays_for_the_event),
        LiquidationRecoveryError::ReleasedPositionOpen
    );
    Ok(())
}

/// Registers the event's demand again on every held market whose demand
/// had left its round, one (`PerpMarket`, round) pair each in the event's
/// order. Returns how many markets it registered.
fn register_again(
    event: &mut LiquidationEvent,
    accounts: &[AccountInfo],
) -> Result<u8> {
    let pool = event.pool;
    let event_seq = event.event_seq;
    let held: Vec<(Pubkey, i128)> = event
        .snapshot
        .markets
        .iter()
        .map(|m| (m.market, m.quantity))
        .collect();
    require!(
        accounts.len() % DEMAND_REMOVAL_ACCOUNTS == 0,
        LiquidationError::DemandAccountsIncomplete
    );
    let mut pairs = accounts.chunks_exact(DEMAND_REMOVAL_ACCOUNTS);
    let mut count = 0u8;
    for entry in event.markets.iter_mut() {
        let size = held
            .iter()
            .find(|(m, _)| *m == entry.market)
            .map(|(_, q)| q.unsigned_abs())
            .unwrap_or(0);
        if entry.demand_counted || entry.released || size == 0 {
            continue;
        }
        let pair = pairs
            .next()
            .ok_or_else(|| error!(LiquidationError::DemandAccountsIncomplete))?;
        require!(
            pair[0].key() == entry.market && *pair[0].owner == crate::ID && !pair[0].is_writable,
            LiquidationError::RoundAccountMismatch
        );
        // The market account is read only to prove it is the event's.
        PerpMarket::try_deserialize(&mut pair[0].try_borrow_data()?.as_ref())?;
        let (round_key, _) = liquidation_round_address(&pool, &entry.market);
        require!(
            pair[1].key() == round_key && pair[1].is_writable,
            LiquidationError::RoundAccountMismatch
        );
        let remaining = u64::try_from(size).map_err(|_| overflow())?;
        let (joined, slot) = with_round(&pair[1], |round| {
            require!(
                round.pool == pool && round.perp_market == entry.market,
                LiquidationError::RoundAccountMismatch
            );
            let slot = round
                .sides
                .get_mut(usize::from(entry.side))
                .ok_or_else(overflow)?
                .register(event_seq, remaining)?;
            Ok((round.round_seq(), slot))
        })?;
        entry.remaining = remaining;
        entry.demand_counted = true;
        entry.demand_slot = slot;
        entry.joined_round_seq = joined;
        count = count.checked_add(1).ok_or_else(overflow)?;
    }
    require!(
        pairs.next().is_none(),
        LiquidationError::DemandAccountsIncomplete
    );
    Ok(count)
}

pub fn advance_liquidation_stage<'info>(
    ctx: Context<'_, '_, '_, 'info, AdvanceLiquidationStage<'info>>,
    epoch: u64,
    from: LiquidationStage,
    to: LiquidationStage,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let remaining = ctx.remaining_accounts;
    let a = ctx.accounts;
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let trader = a.trader_account.key();
    a.pool.require_binding(epoch, &root)?;
    require!(
        a.config.version == PROTOCOL_CONFIG_VERSION && a.policy.pool == pool,
        ClearingError::Binding
    );
    require_cash(&a.cash, &pool, epoch, &trader)?;
    require!(
        a.config.is_liquidation_signer(&a.signer.key()),
        LiquidationError::NotLiquidationKey
    );
    require!(!a.vega_state.global_pause, VegaError::Paused);
    require!(a.policy.enabled, LiquidationError::PolicyDisabled);
    let mut event = load_event(&a.event.to_account_info(), &trader, &pool, &a.cash)?;
    require!(event.stage == from, LiquidationError::WrongStage);
    if to == LiquidationStage::Reduce {
        require!(
            a.policy.pause_bits & PAUSE_REDUCE == 0,
            LiquidationError::StagePaused
        );
    }
    if to == LiquidationStage::Repay {
        require!(
            a.policy.pause_bits & PAUSE_REPAY == 0,
            LiquidationError::StagePaused
        );
    }
    require_collateral_list(&a.funding_collateral, pool, epoch, trader)?;
    let now = Clock::get()?.unix_timestamp;
    // Alarm runs at the (lower) read; Broken waits (`SettlementRateUnavailable`).
    let rate = a.rate.read(&root)?.protective()?;
    let equity = fresh_equity(&event, &a.config, &a.pool, &a.policy, &a.cash, now, rate)?;
    let d = &event.snapshot;
    let target = liquidation_target(d.mm, d.im, a.policy.target_health_bps)?;
    let demand_missing = event.markets.iter().any(|m| {
        !m.demand_counted
            && !m.released
            && d.markets
                .iter()
                .any(|s| s.market == m.market && s.quantity != 0)
    });
    let enabled = repay_enabled(&event, &a.policy);
    // The snapshot's debt in whole atoms, rounded up: any debt it records
    // counts.
    let debt_atoms = u64::try_from(d.debt.div_ceil(crate::math::liquidation::CASH_PER_ATOM))
        .map_err(|_| overflow())?;
    // The repayment gates value exactly as `repay_liquidation_loan` does
    // (one share per USD atom, the snapshot at its own rate, held proceeds
    // as atoms) until the loan path converts: a gate at the rate could ask
    // for a repayment the loan path then finds nothing to pay, and the
    // event would never leave the stage.
    let repay_equity = fresh_equity(
        &event,
        &a.config,
        &a.pool,
        &a.policy,
        &a.cash,
        now,
        unconverted_snapshot_rate(&event.snapshot),
    )?;
    let d = &event.snapshot;
    let quote = quote_repay(&RepayRead {
        snapshot: d,
        equity: repay_equity,
        target,
        cash: par_live_cash_exact(&a.cash)?,
        locked: a.funding_collateral.proceeds_locked_total()?,
        debt: debt_atoms,
        recognition: a.config.collateral_recognition,
    })?;
    // The Sale exits read the line live (after the demand pairs, while the
    // debt marker is set): the purchases repaid it since the snapshot.
    // From Insurance the fund comes first: its balance tells whether
    // insurance can pay more.
    let (remaining, insurance_exhausted) = if from == LiquidationStage::Insurance {
        let (fund_ai, rest) = remaining
            .split_first()
            .ok_or_else(|| error!(ClearingError::Binding))?;
        let fund = crate::instructions::liquidation::insurance_fund::read_pool_insurance_fund(
            fund_ai, &pool,
        )?;
        (rest, event.spent >= event.budget || fund.balance_tracked == 0)
    } else {
        (remaining, false)
    };
    let reads_line = matches!(
        from,
        LiquidationStage::Sale | LiquidationStage::Insurance | LiquidationStage::LossAdl
    );
    let (demand, live_debt, live_lender_loss) = if reads_line {
        let counted = event.markets.iter().filter(|m| m.demand_counted).count();
        let pairs = DEMAND_REMOVAL_ACCOUNTS.checked_mul(counted).ok_or_else(overflow)?;
        require!(remaining.len() >= pairs, LiquidationError::DemandAccountsIncomplete);
        let (demand, tail) = remaining.split_at(pairs);
        let line = load_live_line(
            tail,
            a.funding_collateral.has_debt,
            &a.vega_state.settlement_mint,
            &trader,
            now,
        )?;
        let lender_loss = line.as_ref().map(|l| l.lender_loss_recorded);
        (demand, line.map_or(0, |l| l.debt), lender_loss)
    } else {
        (remaining, 0, None)
    };
    let h_fresh = h_current(&event);
    if reads_line
        && matches!(to, LiquidationStage::Closed | LiquidationStage::LenderLoss)
        && d.collateral_counts
        && live_debt > 0
    {
        // The haircut credit is the snapshot's: it must postdate the last
        // purchase, which removed collateral.
        require!(h_fresh, LiquidationError::SnapshotExpired);
    }
    if reads_line && to == LiquidationStage::LenderLoss && live_debt > 0 {
        // Never write off what the trader can pay: free cash goes to the
        // loan first (`repay_liquidation_loan` runs in Sale).
        let c = &a.cash;
        let locked = a.funding_collateral.proceeds_locked_total()?;
        // At one share per USD atom, as the loan repayment takes it (an
        // unconverted site until the loan path converts).
        let free = fee_free(
            c.shares,
            c.usd_cash,
            c.carry,
            locked,
            0,
            crate::math::share_ledger::DEBT_POOL_RATE,
        )?;
        require!(free.usd_atoms == 0, LiquidationError::RepayDue);
    }
    let live_debt_secured = d.collateral_counts
        && h_fresh
        && crate::instructions::debt::debt_margin::atoms_to_cash(live_debt)? <= d.collateral_h;
    let facts = StageFacts {
        equity,
        mm: d.mm,
        target,
        // Collateral recovered for the event backs its loss first: the
        // stages after the sale wait only for the rest.
        pending_loss: unbacked_loss(pending_loss_atoms(&a.cash, rate)?, event.recovered_value),
        flat: snapshot_flat(&event),
        cover_outcome: event.cover_outcome,
        demand_missing,
        loan: LoanFacts {
            debt: snapshot_debt_now(&event, now)?,
            haircut_credit: d.collateral_h,
            counts: d.collateral_counts,
        },
        repaid_since_fill: event.repaid_since_fill,
        repay_now: if enabled { quote.pay } else { 0 },
        repayable: quote.repayable,
        repay_enabled: enabled,
        loan_health: event.trigger == LiquidationTrigger::LoanHealth,
        lots_open: !event.lots.is_empty(),
        collateral_left: collateral_units_left(&a.funding_collateral, &event),
        live_debt,
        live_debt_secured,
        insurance_exhausted,
        restored_claims_held: restored_claims_hold_the_event(
            &a.funding_collateral,
            &event,
            live_lender_loss,
        )?,
        units_backing: event.backing_records > 0,
        released_open: released_leg_open(&event),
    };
    if starts_a_sale(from, to, &facts) {
        require!(
            a.policy.pause_bits & PAUSE_SALE_STAGE == 0,
            LiquidationError::StagePaused
        );
    }
    if from == LiquidationStage::Sale && to == LiquidationStage::Insurance {
        require!(
            a.policy.pause_bits & PAUSE_SALE_STAGE == 0,
            LiquidationError::StagePaused
        );
    }
    // While insurance payouts are stopped the event waits at Insurance: loss
    // ADL never runs ahead of insurance.
    if from == LiquidationStage::Insurance && to == LiquidationStage::LossAdl {
        require!(
            a.policy.pause_bits & PAUSE_INSURANCE == 0,
            LiquidationError::StagePaused
        );
    }
    check_transition(from, to, &facts)?;
    // A hand-off is recorded when it happens: a later reducing fill of the
    // trader's own (which resets the cover outcome) must not turn it back
    // into an ordinary close.
    event.hand_off = from == LiquidationStage::Reduce
        && to == LiquidationStage::Closed
        && !facts.flat
        && facts.pending_loss > 0
        && facts.cover_outcome == crate::state::COVER_SALE_REQUIRED;
    let moved = if to == LiquidationStage::Reduce {
        register_again(&mut event, remaining)?
    } else {
        remove_all_demand(&mut event, demand, now)?
    };
    event.stage = to;
    event.last_progress_ts = now;
    store_event(&a.event.to_account_info(), &event)?;
    emit!(LiquidationStageAdvanced {
        trader_account: trader,
        event_seq: event.event_seq,
        from: from as u8,
        to: to as u8,
        equity,
        target,
        pending_loss: facts.pending_loss,
        cover_outcome: facts.cover_outcome,
        demand_markets: moved,
    });
    Ok(())
}

#[cfg(test)]
mod tests;
