//! Forced liquidation lots: the collateral sale of an open liquidation event
//! at its Sale stage.
//!
//! **Opening** (`open_forced_collateral_sale` with kind `ForcedLiquidation`,
//! the liquidation key signing). The sale target is what the event still
//! owes after its positions are closed: the live pending loss, plus the loan
//! the collateral does not secure, plus both sale fees
//! (`math::liquidation::sale_target`, each fee rounded up on the loss and
//! loan part). A pending loss opens a lot only once the event's cover has
//! tried the credit line (`cover_outcome` set since begin or the last fill,
//! `EventCoverRequired`): the line pays before collateral is sold. The
//! pending loss counts, except one the last cover left for a pool shortage
//! or a deferral while the account, the loss counted, is at or above
//! maintenance margin: a pool shortage never sells a healthy account's
//! collateral (the event leaves Sale for Closed with the loss pending). The
//! loan part:
//!
//! - collateral not counted for margin: the whole loan (what the line owes
//!   now, read live);
//! - collateral counted: only the deficit above the snapshot's haircut
//!   credit H (`debt − H`, H rounded down). After a purchase H no longer
//!   reflects what is held, so the snapshot must have been completed after
//!   the last purchase (`SnapshotExpired`).
//!
//! A target of 0 is `SaleTargetMet`. The lot sells whatever it can toward
//! the target: unlike an uncovered-loss lot it is not refused when the
//! collateral cannot raise all of it; if the collateral runs out first, the
//! event goes on to the lender-loss stage. One forced lot of the trader at a
//! time, as for an uncovered-loss lot (`LotAlreadyOpen`, also while the
//! event still lists a lot). With collateral counted and a deficit to sell,
//! the auction market's maximum discount must be below the mint's haircut
//! (`DiscountNotBelowHaircut`): a purchase of value V at discount d repays
//! V(1 − d) and removes V(1 − h) of the haircut credit, so the deficit only
//! shrinks while d < h. The lot lives twice its auction market's ramp
//! (`event.sale.lot_expires_ts`); after that the liquidation key may cancel
//! it (`cancel_collateral_sale`, `Expired`). Mints go in the
//! order of their auction markets' sale priority: a higher-priority mint
//! with units, an enabled market and a usable price goes first
//! (`SaleOrder`). The soft pause is ignored under an event; the global pause,
//! a disabled policy and the policy's sale-stage pause bit stop it.
//!
//! Remaining accounts, in order: the trader's event (writable), the
//! liquidation policy; one (`CollateralAsset`, price account) pair per held
//! mint, sorted by mint, the sold one included; then the auction market of
//! each other held mint with units held, sorted by mint, at its canonical
//! vega-liquidity address (an address holding no account means no market).
//!
//! **Purchases** (`buy_collateral_lot` of such a lot). The payment (sUSDaf
//! share atoms, `ceil(price / R)`) is credited to the trader's shares as for
//! every lot, which pays the pending USD loss first (`ceil(L / R)` shares).
//! What is left pays the USD dues below in order (`split_proceeds`): each
//! `ceil(due / R)` share atoms while they last, the debt pool's (the loan
//! part, the auction fee, the written-off loan) one share atom per USD atom
//! until the pool converts at the rate; a due paid short is credited with
//! its atoms' value rounded down and the rest stays due. In order: the loan part (a
//! repayment by CPI with source `Liquidation`, at most what the line owes),
//! the sale liquidation fee (Vega's USDaf vault to the insurance vault), the
//! auction fee (into the debt pool by CPI), then, for collateral a restore
//! gave back to the trader after others paid for the event, in the order of
//! the held claim (`held_sale_waterfall`): what the insurance fund paid on
//! the event and has not been paid back (into the insurance vault, booked
//! as a repayment), the loan the debt pool wrote off for the event while its
//! collateral was held in recovery (into the debt pool by CPI,
//! `recover_lender_loss`), and what loss ADL covered (into the insurance
//! vault, a repayment: the winners' profit stood in for the fund); each is
//! part of the target with no fee on it. The rest stays as the trader's
//! cash. Each transfer is measured on both sides and booked against
//! the trader's cash, the pool's aggregate cash and the USDaf custody mirror
//! in the same instruction. While vega-liquidity's liquidation repayment
//! path is closed (its liquidation switch off, or its debt path or the whole
//! program paused) the purchase still completes: the loan part and the
//! auction fee stay in the trader's cash, locked on the lot's mint
//! (`proceeds_locked`, `event.sale.loan_locked` / `auction_fee_locked`)
//! until `apply_locked_proceeds` pays them, and the lot stays open until
//! then. A purchase sells only while the loss or the
//! loan part or a sale fee or a repayment is unpaid, and no more than the
//! loss, the loan part, the unpaid fees and the repayments need
//! (`SaleNotRequired`): both fees are part of
//! every forced lot's target and are raised after the loss and the loan.
//! Fees the collateral could not raise when the lot ends (sold out) are
//! waived. The lot completes (closed, unsold units unlocked, removed from
//! the event) once it sold out, raised its target, or left nothing of the
//! loss, the loan part and the fees to pay, and holds no locked proceeds.
//!
//! Remaining accounts after the buyer's restriction record: the event
//! (writable), the insurance fund (writable), its vault (writable), the
//! debt pool (writable), its vault (writable), its repay pull authority,
//! the trader's line record (writable; an empty account when there is
//! none) and that record's rent payer (writable).
use crate::errors::{LiquidationError, VegaError};
use crate::state::{FundingCollateral, LiquidationEvent};
use anchor_lang::prelude::*;

#[cfg(feature = "borrow-auction")]
use super::cancel_collateral_sale::CancelCollateralSale;
#[cfg(feature = "borrow-auction")]
use super::open_forced_collateral_sale::OpenForcedCollateralSale;
#[cfg(feature = "borrow-auction")]
use crate::instructions::liquidation::insurance_fund::{
    bind_pool_insurance_fund, move_shares_to_insurance, ToInsuranceVault,
};
#[cfg(feature = "borrow-auction")]
use crate::clearing_core::ClearingError;
#[cfg(feature = "borrow-auction")]
use crate::errors::{CollateralAuctionError, CollateralError, SettlementError};
#[cfg(feature = "borrow-auction")]
use crate::events::{CollateralSaleKind, CollateralSaleOpened};
#[cfg(feature = "borrow-auction")]
use crate::instructions::auction::bound_market;
#[cfg(feature = "borrow-auction")]
use crate::instructions::collateral::collateral_value::{read_quotes, require_collateral_list};
#[cfg(feature = "borrow-auction")]
use crate::instructions::liquidation::event_steps::{fresh_equity, load_event, store_event};
#[cfg(feature = "borrow-auction")]
use crate::math::liquidation::{sale_target, CASH_PER_ATOM};
#[cfg(feature = "borrow-auction")]
use crate::spl;
#[cfg(feature = "borrow-auction")]
use crate::state::funding::{CashPool, FundingCash};
#[cfg(feature = "borrow-auction")]
use crate::state::{
    EventLot, EventSale, InsuranceFund, LiquidationPolicy, LiquidationStage, VaultLedger,
    COVER_DEFERRED, COVER_NONE, COVER_POOL_SHORT, PAUSE_SALE_STAGE,
};
#[cfg(feature = "borrow-auction")]
use vega_liquidity::instructions::{
    OpenLotArgs, ReceiveAuctionFeeArgs, RecoverLenderLossArgs, RepaySource,
};
#[cfg(feature = "borrow-auction")]
use vega_liquidity::state::{CollateralLot, LotCloseReason, LotKind};
#[cfg(feature = "borrow-auction")]
use crate::constants::LIQUIDATION_POLICY_SEED;
#[cfg(feature = "borrow-auction")]
use crate::instructions::admin::clearing_funding_state::store_owned;
#[cfg(feature = "borrow-auction")]
use crate::instructions::auction::{load_lot, read_price, require_no_lot, LotCpi};
#[cfg(feature = "borrow-auction")]
use crate::instructions::debt::debt_margin;
#[cfg(feature = "borrow-auction")]
use crate::instructions::debt::deposit_repay::{
    book_repayment, check_repay_accounts, repay_amount, repay_line, Repaid, RepayAccounts,
    RepayLine,
};
#[cfg(feature = "borrow-auction")]
use crate::instructions::liquidation::health_snapshot::require_cash;
#[cfg(feature = "borrow-auction")]
use crate::instructions::liquidation::rate_paths::debit_share_atoms;
#[cfg(feature = "borrow-auction")]
use crate::state::config::ProtocolConfig;
#[cfg(feature = "borrow-auction")]
use vega_liquidity::constants::INTERFACE_VERSION;
#[cfg(feature = "borrow-auction")]
use crate::events::CollateralSaleCancelReason;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// Accounts a liquidation-lot open takes before the pairs.
#[cfg(feature = "borrow-auction")]
pub(crate) const OPEN_EVENT_ACCOUNTS: usize = 2;
/// Accounts a liquidation-lot purchase takes after the restriction record.
#[cfg(feature = "borrow-auction")]
pub(crate) const BUY_EVENT_ACCOUNTS: usize = 8;

/// The parts of a liquidation sale's base, USDaf atoms: the pending loss it
/// sells for and the loan part.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg(feature = "borrow-auction")]
pub(crate) struct SaleBase {
    pub(crate) loss: u64,
    pub(crate) loan: u64,
}

/// The loss a liquidation sale is for (`pending`, atoms: all of it, see the
/// module docs) and the loan part: the whole loan (`debt`, atoms) while
/// collateral does not count for margin, else `max(0, debt − H)` with the
/// haircut credit `h` (cash units) rounded down to atoms so the deficit is
/// not understated.
#[cfg(feature = "borrow-auction")]
pub(crate) fn sale_base(pending: u64, debt: u64, counts: bool, h: u128) -> Result<SaleBase> {
    let loss = pending;
    let loan = if counts {
        // Compared in u128: an H beyond u64 atoms secures any debt.
        let h_atoms = h / CASH_PER_ATOM;
        let owed = u128::from(debt);
        if owed > h_atoms {
            u64::try_from(owed - h_atoms).map_err(|_| overflow())?
        } else {
            0
        }
    } else {
        debt
    };
    Ok(SaleBase { loss, loan })
}

/// Whether the snapshot's haircut credit still reflects the collateral
/// held: no purchase ran, or the snapshot completed after the last one.
pub(crate) fn h_current(event: &LiquidationEvent) -> bool {
    event.sale.last_sale_ts == 0 || event.snapshot.completed_ts > event.sale.last_sale_ts
}

/// No two accounts the same (`Dependencies`), except price feeds (each
/// pair's second account), which several mints may share.
#[cfg(feature = "borrow-auction")]
fn require_distinct_open(
    named: &[AccountInfo],
    remaining: &[AccountInfo],
    pairs: usize,
) -> Result<()> {
    let is_feed = |i: usize| {
        i >= OPEN_EVENT_ACCOUNTS
            && i < OPEN_EVENT_ACCOUNTS + pairs
            && (i - OPEN_EVENT_ACCOUNTS) % 2 == 1
    };
    let keys: Vec<(Pubkey, bool)> = named
        .iter()
        .map(|x| (x.key(), false))
        .chain(
            remaining
                .iter()
                .enumerate()
                .map(|(i, x)| (x.key(), is_feed(i))),
        )
        .collect();
    for (i, (k, feed)) in keys.iter().enumerate() {
        require!(
            !keys[..i].iter().any(|(o, f)| o == k && !(*feed && *f)),
            ClearingError::Dependencies
        );
    }
    Ok(())
}

/// The policy at its canonical address for the root and pool, enabled and
/// with the sale-stage pause bit clear.
#[cfg(feature = "borrow-auction")]
fn load_sale_policy(
    ai: &AccountInfo,
    root: &Pubkey,
    pool: &Pubkey,
) -> Result<Box<LiquidationPolicy>> {
    let (key, _) = Pubkey::find_program_address(
        &[LIQUIDATION_POLICY_SEED, root.as_ref(), pool.as_ref()],
        &crate::ID,
    );
    require!(
        ai.key() == key && *ai.owner == crate::ID,
        ClearingError::Binding
    );
    let policy = Box::new(LiquidationPolicy::try_deserialize(
        &mut ai.try_borrow_data()?.as_ref(),
    )?);
    require!(policy.pool == *pool, ClearingError::Binding);
    require!(policy.enabled, LiquidationError::PolicyDisabled);
    require!(
        policy.pause_bits & PAUSE_SALE_STAGE == 0,
        LiquidationError::StagePaused
    );
    Ok(policy)
}

/// The policy at its canonical address for the root and pool (no gate).
#[cfg(feature = "borrow-auction")]
pub(crate) fn load_policy(
    ai: &AccountInfo,
    root: &Pubkey,
    pool: &Pubkey,
) -> Result<Box<LiquidationPolicy>> {
    let (key, _) = Pubkey::find_program_address(
        &[LIQUIDATION_POLICY_SEED, root.as_ref(), pool.as_ref()],
        &crate::ID,
    );
    require!(
        ai.key() == key && *ai.owner == crate::ID,
        ClearingError::Binding
    );
    let policy = Box::new(LiquidationPolicy::try_deserialize(
        &mut ai.try_borrow_data()?.as_ref(),
    )?);
    require!(policy.pool == *pool, ClearingError::Binding);
    Ok(policy)
}

/// The unsold streak after one more unsold life of `mint`: one more when
/// the last unsold lots were of the same mint, else a new streak of one.
#[cfg(feature = "borrow-auction")]
pub(crate) fn unsold_streak(last_mint: Pubkey, last: u8, mint: &Pubkey) -> Result<u8> {
    if last_mint == *mint {
        last.checked_add(1).ok_or_else(overflow)
    } else {
        Ok(1)
    }
}

/// The kind-1 open; the signer, the global pause and the kind were checked
/// by the caller. See the module docs.
#[cfg(feature = "borrow-auction")]
#[inline(never)]
pub(crate) fn open_liquidation_lot<'info>(
    a: &mut OpenForcedCollateralSale<'info>,
    remaining: &[AccountInfo<'info>],
    caller_bump: u8,
    epoch: u64,
    mint: Pubkey,
    rate: impl Fn() -> Result<u64>,
) -> Result<()> {
    let root = a.vega_state.key();
    let (pool, trader) = (a.pool.key(), a.trader_account.key());
    a.pool.require_binding(epoch, &root)?;
    require!(a.trader_account.vega_state == root, ClearingError::Binding);
    require_cash(&a.cash, &pool, epoch, &trader)?;
    require_collateral_list(&a.funding_collateral, pool, epoch, trader)?;
    let balances = a.funding_collateral.balances.clone();
    let pairs = balances.len().checked_mul(2).ok_or_else(overflow)?;
    let order_mints: Vec<Pubkey> = balances
        .iter()
        .filter(|b| b.mint != mint && b.amount > 0)
        .map(|b| b.mint)
        .collect();
    let pairs_end = OPEN_EVENT_ACCOUNTS + pairs;
    require!(
        remaining.len() == pairs_end + order_mints.len(),
        CollateralError::CollateralSetIncomplete
    );
    let mut named = a.to_account_infos();
    if a.payer.key() == a.authority.key() {
        if let Some(i) = named.iter().rposition(|x| x.key() == a.payer.key()) {
            named.remove(i);
        }
    }
    require_distinct_open(&named, remaining, pairs)?;
    let (event_ai, policy_ai) = (&remaining[0], &remaining[1]);
    let policy = load_sale_policy(policy_ai, &root, &pool)?;
    require!(event_ai.is_writable, LiquidationError::EventMismatch);
    let mut event = load_event(event_ai, &trader, &pool, &a.cash)?;
    require!(
        event.stage == LiquidationStage::Sale,
        LiquidationError::WrongStage
    );
    // One forced lot at a time: a lot locks units at opening, so nothing
    // locked means no lot of the trader is open.
    // The event's list holds that one lot, so it never outgrows its
    // capacity (`MAX_EVENT_LOTS`).
    require!(
        balances.iter().all(|b| b.locked_in_lot == 0) && event.lots.is_empty(),
        CollateralAuctionError::LotAlreadyOpen
    );
    require_no_lot(&a.collateral_lot)?;
    let now = Clock::get()?.unix_timestamp;

    // The rate after the event's own checks: Alarm runs at the read, Broken
    // waits (`SettlementRateUnavailable`).
    let t = open_target(a, &event, &policy, &trader, now, rate()?)?;
    let quantity = balances
        .iter()
        .find(|b| b.mint == mint)
        .ok_or_else(|| error!(CollateralError::InsufficientCollateral))?
        .unlocked()?;
    require!(quantity > 0, CollateralError::InsufficientCollateral);
    let q = check_sale_prices(
        a,
        &balances,
        &mint,
        &remaining[OPEN_EVENT_ACCOUNTS..],
        pairs,
        now,
    )?;
    let haircut_bps = q.haircut_bps;
    let price = q.price;
    // A deficit sale converges only while each purchase repays more than it
    // takes off the haircut credit (see the module docs).
    require!(
        !deficit_cannot_converge(
            event.snapshot.collateral_counts,
            t.loan,
            q.max_discount_bps,
            haircut_bps
        ),
        LiquidationError::DiscountNotBelowHaircut
    );
    let expires = lot_expiry(now, q.ramp_secs)?;

    a.funding_collateral.lock_in_lot(&mint, quantity)?;
    LotCpi {
        program: &a.liquidity_program,
        config: &a.liquidity_config,
        caller: &a.liquidity_caller,
        caller_bump,
    }
    .open(
        &a.payer.to_account_info(),
        &a.auction_market,
        &a.trader_account.to_account_info(),
        &a.collateral_lot,
        &a.system_program.to_account_info(),
        OpenLotArgs {
            interface_version: INTERFACE_VERSION,
            kind: LotKind::ForcedLiquidation,
            target_proceeds: t.target,
            quantity,
            min_price_6dec: 0,
            expiry_ts: 0,
            liquidation_event: event_ai.key(),
            haircut_bps,
        },
    )?;
    let lot = load_lot(&a.collateral_lot, &trader, &mint)?
        .ok_or_else(|| error!(SettlementError::LiquidityBinding))?;
    event.lots.push(EventLot {
        lot: a.collateral_lot.key(),
        mint,
    });
    event.sale = EventSale {
        loan_due: t.loan,
        liquidation_fee_due: t.liquidation_fee,
        auction_fee_due: t.auction_fee,
        last_sale_ts: event.sale.last_sale_ts,
        lot_expires_ts: expires,
        loan_locked: 0,
        auction_fee_locked: 0,
        lender_loss_due: t.lender_loss,
        insurance_due: t.insurance,
        adl_due: t.adl_cover,
    };
    event.last_progress_ts = now;
    store_event(event_ai, &event)?;
    emit!(CollateralSaleOpened {
        trader_account: trader,
        mint,
        kind: CollateralSaleKind::ForcedLiquidation,
        target: t.target,
        quantity,
        oracle_price: price,
        lot_id: lot.lot_id,
    });
    // As every sale open: a snapshot taken before it is void.
    a.cash.bump_health_seq()?;
    Ok(())
}

/// A pool-short or deferred loss is sold for only while the account, the
/// loss counted (`equity`, exact units), is below maintenance margin `mm`.
#[cfg(feature = "borrow-auction")]
pub(crate) fn loss_counts_below_mm(equity: i128, mm: u128) -> bool {
    equity < 0 || equity.unsigned_abs() < mm
}

/// Whether a deficit sale of a mint cannot shrink the deficit: collateral
/// counts for margin, a loan part is sold, and the auction's maximum
/// discount does not fit the mint's haircut (`discount_fits_haircut`).
#[cfg(feature = "borrow-auction")]
pub(crate) fn deficit_cannot_converge(
    counts: bool,
    loan: u64,
    max_discount_bps: u16,
    haircut_bps: u16,
) -> bool {
    counts
        && loan > 0
        && !crate::instructions::auction::discount_fits_haircut(max_discount_bps, haircut_bps)
}

/// When a liquidation lot opened at `now` with a ramp of `ramp_secs` may be
/// cancelled for expiry: the ramp to the maximum discount, then as long
/// again at it. vega-liquidity bounds the ramp (60 s to one day), so a lot
/// lives two minutes to two days.
#[cfg(feature = "borrow-auction")]
pub(crate) fn lot_expiry(now: i64, ramp_secs: u32) -> Result<i64> {
    i64::from(ramp_secs)
        .checked_mul(2)
        .and_then(|life| now.checked_add(life))
        .ok_or_else(overflow)
}

/// A liquidation lot's target and its parts, USDaf atoms.
#[cfg(feature = "borrow-auction")]
pub(crate) struct OpenTarget {
    pub(crate) target: u64,
    pub(crate) loan: u64,
    pub(crate) liquidation_fee: u64,
    pub(crate) auction_fee: u64,
    /// The written-off loan paid back to the debt pool after the fees and
    /// the insurance repayment.
    pub(crate) lender_loss: u64,
    /// The insurance fund's payments on the event not yet paid back.
    pub(crate) insurance: u64,
    /// The loss-ADL cover not yet paid into the insurance fund.
    pub(crate) adl_cover: u64,
}

/// The target from the live loss and the live line (`SaleTargetMet` at 0).
/// A pending loss needs the event cover to have run (`EventCoverRequired`);
/// a pool-short or deferred loss counts only below maintenance margin, read
/// from the fresh event snapshot. With collateral counted and a loan owed,
/// H is the snapshot's: valid now and completed after the last purchase
/// (`SnapshotExpired`).
#[cfg(feature = "borrow-auction")]
#[inline(never)]
fn open_target<'info>(
    a: &OpenForcedCollateralSale<'info>,
    event: &LiquidationEvent,
    policy: &LiquidationPolicy,
    trader: &Pubkey,
    now: i64,
    rate: u64,
) -> Result<Box<OpenTarget>> {
    event_sale_target(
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
        event,
        policy,
        trader,
        now,
    )
}

/// What the event's sale target reads besides the event and the policy.
#[cfg(feature = "borrow-auction")]
pub(crate) struct TargetReads<'a, 'info> {
    pub(crate) settlement_mint: Pubkey,
    pub(crate) config: &'a ProtocolConfig,
    pub(crate) pool: &'a CashPool,
    pub(crate) cash: &'a FundingCash,
    pub(crate) funding_collateral: &'a FundingCollateral,
    pub(crate) liquidity_config: &'a AccountInfo<'info>,
    pub(crate) debt_pool: &'a AccountInfo<'info>,
    pub(crate) borrow_record: &'a AccountInfo<'info>,
    /// The instruction's settlement rate: the loss and the snapshot's
    /// equity are read at it.
    pub(crate) rate: u64,
}

/// The event's sale target now, for a new liquidation lot or a lot the event
/// takes over (`open_target`'s rules, above).
#[inline(never)]
#[cfg(feature = "borrow-auction")]
pub(crate) fn event_sale_target<'info>(
    a: &TargetReads<'_, 'info>,
    event: &LiquidationEvent,
    policy: &LiquidationPolicy,
    trader: &Pubkey,
    now: i64,
) -> Result<Box<OpenTarget>> {
    let (caller_key, _) = Pubkey::find_program_address(
        &[vega_liquidity::constants::VEGA_LIQUIDITY_CALLER_SEED],
        &crate::ID,
    );
    let line = Box::new(debt_margin::load_line_accounts(
        &a.settlement_mint,
        trader,
        &caller_key,
        a.liquidity_config,
        a.debt_pool,
        a.borrow_record,
    )?);
    let debt = match line.record.as_ref() {
        Some(r) => debt_margin::current_owed(&line.config, &line.pool, r, now)?,
        None => 0,
    };
    let d = &event.snapshot;
    if d.collateral_counts && debt > 0 {
        fresh_equity(event, a.config, a.pool, policy, a.cash, now, a.rate)?;
        require!(h_current(event), LiquidationError::SnapshotExpired);
    }
    let pending = crate::instructions::liquidation::rate_paths::pending_loss_atoms(a.cash, a.rate)?;
    require!(
        pending == 0 || event.cover_outcome != COVER_NONE,
        LiquidationError::EventCoverRequired
    );
    let loss = if pending > 0 && matches!(event.cover_outcome, COVER_POOL_SHORT | COVER_DEFERRED) {
        let equity = fresh_equity(event, a.config, a.pool, policy, a.cash, now, a.rate)?;
        if loss_counts_below_mm(equity, d.mm) {
            pending
        } else {
            0
        }
    } else {
        pending
    };
    // Loan parts locked by an earlier sale already cover that much of the
    // debt: they repay it once `apply_locked_proceeds` runs, so no
    // collateral is sold for them again.
    let locked_loan = a.funding_collateral.locked_loan_total()?;
    let debt = debt
        .checked_sub(debt.min(locked_loan))
        .ok_or_else(overflow)?;
    let base = sale_base(loss, debt, d.collateral_counts, d.collateral_h)?;
    let t = sale_target(
        base.loss,
        base.loan,
        line.config.sale_liquidation_fee_bps,
        line.config.auction_fee_bps,
        LotKind::ForcedLiquidation,
    )?;
    // What others paid for the event while its collateral was held in
    // recovery, collateral a restore gave back to the trader pays back after
    // the loss, the loan and the fees, before any surplus stays with the
    // trader: the insurance fund's payments, the loan the debt pool wrote
    // off and the loss-ADL cover (only a restore brings an event back to
    // Sale after any of them). No fee is charged on them.
    let live_lender_loss = line.record.as_ref().map_or(0, |r| r.lender_loss_recorded);
    let lender_loss = lender_loss_repayment_due(event, live_lender_loss);
    let (insurance, adl_cover) = fund_repayment_dues(event);
    let target = t
        .target
        .checked_add(lender_loss)
        .and_then(|v| v.checked_add(insurance))
        .and_then(|v| v.checked_add(adl_cover))
        .ok_or_else(overflow)?;
    require!(target > 0, LiquidationError::SaleTargetMet);
    Ok(Box::new(OpenTarget {
        target,
        loan: base.loan,
        liquidation_fee: t.liquidation_fee,
        auction_fee: t.auction_fee,
        lender_loss,
        insurance,
        adl_cover,
    }))
}

/// What a liquidation lot of the event pays back into the insurance fund:
/// its payments and the loss-ADL cover not yet paid back. None once the
/// backing was released: the event's held claim carries both from then on,
/// and only a held sale pays them, so nothing is repaid twice.
pub(crate) fn fund_repayment_dues(event: &LiquidationEvent) -> (u64, u64) {
    if event.released() {
        return (0, 0);
    }
    (
        event.totals.insurance_unrepaid(),
        event.totals.adl_unrepaid(),
    )
}

/// What a liquidation lot of the event pays back to the debt pool for the
/// loan it wrote off, USDaf atoms: the event's unrecovered write-off, at
/// most what the trader's line record still shows written off
/// (`live_lender_loss`, vega-liquidity's `lender_loss_recorded`, the most
/// its `recover_lender_loss` accepts). The cap is a guard against that
/// repayment reverting the purchase: only Vega's own sales lower the
/// record, and they lower the event's figure with it, so the two agree in
/// practice. None once the backing was released: the held claim carries
/// the write-off from then on and a held sale pays it, so the lenders are
/// never paid it twice.
pub(crate) fn lender_loss_repayment_due(event: &LiquidationEvent, live_lender_loss: u64) -> u64 {
    if event.released() {
        return 0;
    }
    event.totals.lender_loss_unrecovered().min(live_lender_loss)
}

/// Lowers a liquidation sale's lender part to what the trader's line record
/// still shows written off (`lender_loss_recorded`): the rest is no longer
/// owed to the debt pool, so the purchase does not raise it, and the
/// waterfall passes the payment it would have taken to the loss-ADL cover
/// and then to the trader's surplus, in the held claim's order. Never
/// raises it.
#[cfg(feature = "borrow-auction")]
pub(crate) fn cap_lender_loss_due(sale: &mut EventSale, lender_loss_recorded: u64) {
    sale.lender_loss_due = sale.lender_loss_due.min(lender_loss_recorded);
}

/// What others paid for the event and collateral a restore gave back to the
/// trader still owes them, USDaf atoms: the insurance fund's payments and
/// the loss-ADL cover not yet paid back (`fund_repayment_dues`) and the loan
/// the debt pool wrote off and has not recovered. Only a restore brings an
/// event with any of them back to Sale. None once the backing was released:
/// the held claim carries all three from then on.
///
/// The lenders' part follows the lot's rule (`lender_loss_repayment_due`):
/// capped at `live_lender_loss`, the trader's line record's
/// `lender_loss_recorded`, when the caller read it, so the close never waits
/// for more than a lot may raise. A caller that holds no line record
/// (`None`: the debt marker is clear, so the line accounts are not passed)
/// uses the event's own figure, the stricter of the two.
pub(crate) fn restored_claim_dues(
    event: &LiquidationEvent,
    live_lender_loss: Option<u64>,
) -> Result<u64> {
    if event.released() {
        return Ok(0);
    }
    let (insurance, adl_cover) = fund_repayment_dues(event);
    let lenders = match live_lender_loss {
        Some(live) => lender_loss_repayment_due(event, live),
        None => event.totals.lender_loss_unrecovered(),
    };
    insurance
        .checked_add(adl_cover)
        .and_then(|v| v.checked_add(lenders))
        .ok_or_else(overflow)
}

/// Whether an event at Sale must not end yet: restored collateral still
/// owes others for it (`restored_claim_dues`) and the trader still holds
/// collateral units that could pay them (`collateral_units_left`). The exits
/// stay open: a liquidation lot sells a sellable mint for those dues, and an
/// unsellable one is recovered for them (`recover_unsellable_collateral`)
/// and released to the held claim after the hold.
pub(crate) fn restored_claims_hold_the_event(
    list: &FundingCollateral,
    event: &LiquidationEvent,
    live_lender_loss: Option<u64>,
) -> Result<bool> {
    Ok(restored_claim_dues(event, live_lender_loss)? > 0 && collateral_units_left(list, event))
}

/// Binds every pair, reads the sold mint's price (`AuctionPriceUnavailable`)
/// and market (`LiquidityBinding`), and checks the sale order
/// (`SaleOrder`). `rest` is the remaining accounts after the event and the
/// policy. Returns the sold entry's haircut and price and its auction
/// market's maximum discount and ramp.
#[cfg(feature = "borrow-auction")]
#[inline(never)]
fn check_sale_prices<'info>(
    a: &OpenForcedCollateralSale<'info>,
    balances: &[crate::state::FundingCollateralBalance],
    mint: &Pubkey,
    rest: &[AccountInfo<'info>],
    pairs: usize,
    now: i64,
) -> Result<SaleQuote> {
    let root = a.vega_state.key();
    let mints: Vec<Pubkey> = balances.iter().map(|b| b.mint).collect();
    let (pair_accounts, markets) = rest.split_at(pairs);
    read_quotes(root, &mints, pair_accounts, now)?;
    let i = mints
        .binary_search(mint)
        .map_err(|_| error!(CollateralError::InsufficientCollateral))?;
    let asset = Box::new(crate::state::CollateralAsset::try_deserialize(
        &mut pair_accounts[2 * i].try_borrow_data()?.as_ref(),
    )?);
    let price = read_price(&asset, &pair_accounts[2 * i + 1])?.price;
    let market = bound_market(&a.auction_market, mint, false)?
        .ok_or_else(|| error!(SettlementError::LiquidityBinding))?;
    require!(
        market.collateral_decimals == asset.decimals,
        SettlementError::LiquidityBinding
    );
    let order_mints = balances
        .iter()
        .filter(|b| b.mint != *mint && b.amount > 0)
        .map(|b| b.mint);
    for (m, ai) in order_mints.zip(markets) {
        let Some(other) = bound_market(ai, &m, true)? else {
            continue;
        };
        if !other.enabled || other.sale_priority <= market.sale_priority {
            continue;
        }
        let j = mints
            .binary_search(&m)
            .map_err(|_| error!(CollateralError::CollateralSetIncomplete))?;
        let entry = Box::new(crate::state::CollateralAsset::try_deserialize(
            &mut pair_accounts[2 * j].try_borrow_data()?.as_ref(),
        )?);
        // A higher-priority mint whose price is usable now is sold first.
        if read_price(&entry, &pair_accounts[2 * j + 1]).is_ok() {
            return err!(CollateralAuctionError::SaleOrder);
        }
    }
    Ok(SaleQuote {
        haircut_bps: asset.haircut_bps,
        price,
        max_discount_bps: market.max_discount_bps,
        ramp_secs: market.ramp_secs,
    })
}

/// What a liquidation-lot open read of the sold mint.
#[cfg(feature = "borrow-auction")]
struct SaleQuote {
    haircut_bps: u16,
    price: u64,
    max_discount_bps: u16,
    ramp_secs: u32,
}

/// What a liquidation-lot purchase checked before anything moved.
#[cfg(feature = "borrow-auction")]
pub(crate) struct LiquidationBuy {
    pub(crate) event: Box<LiquidationEvent>,
    /// What the line owes now (repayment reading).
    pub(crate) line: RepayLine,
    /// The insurance vault's token authority.
    pub(crate) fund_authority: Pubkey,
}

/// The remaining accounts of a liquidation-lot purchase (after the
/// restriction record), each bound before any token moves: the event is
/// the trader's open event at Sale and lists the lot (`EventMismatch`,
/// `WrongStage`, `LotAccountMismatch`); the insurance fund and vault are
/// the pool's (`Binding`); the repayment accounts are the canonical ones
/// (`LiquidityBinding`, `Dependencies`). No account repeats a named one or
/// another (`Dependencies`), except that the record's rent payer may be the
/// owner.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
#[cfg(feature = "borrow-auction")]
pub(crate) fn check_liquidation_buy<'info>(
    named: &[Pubkey],
    owner: &Pubkey,
    tail: &[AccountInfo<'info>],
    lot_key: &Pubkey,
    lot: &CollateralLot,
    trader: &Pubkey,
    pool: &Pubkey,
    cash: &FundingCash,
    repay: &RepayAccounts<'_, 'info>,
    settlement_mint: &Pubkey,
) -> Result<Box<LiquidationBuy>> {
    require!(
        tail.len() == BUY_EVENT_ACCOUNTS,
        SettlementError::DebtAccountsMismatch
    );
    let mut seen: Vec<Pubkey> = Vec::with_capacity(tail.len());
    for (i, ai) in tail.iter().enumerate() {
        let k = ai.key();
        let rent_payer_is_owner = i == BUY_EVENT_ACCOUNTS - 1 && k == *owner;
        require!(
            rent_payer_is_owner || (!named.contains(&k) && !seen.contains(&k)),
            ClearingError::Dependencies
        );
        seen.push(k);
    }
    let (event_ai, fund_ai, fund_vault) = (&tail[0], &tail[1], &tail[2]);
    require!(event_ai.is_writable, LiquidationError::EventMismatch);
    let mut event = load_event(event_ai, trader, pool, cash)?;
    require!(
        lot.liquidation_event == event_ai.key(),
        LiquidationError::LotAccountMismatch
    );
    require!(
        event.stage == LiquidationStage::Sale,
        LiquidationError::WrongStage
    );
    require!(
        event
            .lots
            .iter()
            .any(|l| l.lot == *lot_key && l.mint == lot.collateral_mint),
        LiquidationError::LotAccountMismatch
    );
    let fund_authority =
        bind_pool_insurance_fund(fund_ai, fund_vault, pool, settlement_mint)?.authority;
    let line = check_repay_accounts(repay, settlement_mint)?;
    // Before the purchase is sized (`sale_need`), so no collateral is
    // sold for a lender part the debt pool can no longer take.
    cap_lender_loss_due(&mut event.sale, line.lender_loss_recorded);
    Ok(Box::new(LiquidationBuy {
        event,
        line,
        fund_authority,
    }))
}

/// The most a purchase may still raise for the event: the loss, the loan
/// part (at most what the line owes), the unpaid fees and the repayments
/// to the insurance fund and the debt pool, capped by the
/// rest of the lot's target. The fees were set on the lot's base when it
/// opened, so they are raised even once the loss and the loan are paid.
#[cfg(feature = "borrow-auction")]
pub(crate) fn sale_need(
    loss: u64,
    sale: &EventSale,
    debt: u64,
    lot: &CollateralLot,
) -> Result<u64> {
    let need = loss
        .checked_add(sale.loan_due.min(debt))
        .and_then(|v| v.checked_add(sale.liquidation_fee_due))
        .and_then(|v| v.checked_add(sale.auction_fee_due))
        .and_then(|v| v.checked_add(sale.insurance_due))
        .and_then(|v| v.checked_add(sale.lender_loss_due))
        .and_then(|v| v.checked_add(sale.adl_due))
        .ok_or_else(overflow)?;
    // A lot never raises more than its target.
    let target_left = lot
        .target_proceeds
        .checked_sub(lot.proceeds_total)
        .unwrap_or(0);
    Ok(need.min(target_left))
}

/// How what is left of a payment after the loss is split. Every due is
/// USD; the payment is sUSDaf share atoms. The parts owed to the debt pool
/// (the loan part, the auction fee, the written-off loan) are paid one share
/// atom per USD atom, the pool's unit until it converts at the rate itself,
/// so for them the USD and the atoms are the same number. The others (the
/// liquidation fee, the insurance fund's payments, the loss-ADL cover) are
/// paid `ceil(due / R)` share atoms (`sale_shares::pay_in_order_at`); a part
/// paid short takes every atom left and is credited with their value
/// rounded down, and nothing after it (the surplus included) is paid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg(feature = "borrow-auction")]
pub(crate) struct Waterfall {
    /// USD atoms (= share atoms: a debt-pool due).
    pub(crate) loan: u64,
    /// USD atoms of the liquidation fee paid.
    pub(crate) liquidation_fee: u64,
    /// USD atoms (= share atoms: a debt-pool due).
    pub(crate) auction_fee: u64,
    /// USD atoms of the insurance fund's payments paid back into it.
    pub(crate) insurance: u64,
    /// USD atoms (= share atoms: a debt-pool due) of the written-off loan
    /// paid back to the debt pool.
    pub(crate) lender_loss: u64,
    /// USD atoms of the loss-ADL cover paid into the insurance fund.
    pub(crate) adl_cover: u64,
    /// Share atoms of the liquidation fee, the insurance repayment and the
    /// loss-ADL cover.
    pub(crate) liquidation_fee_atoms: u64,
    pub(crate) insurance_atoms: u64,
    pub(crate) adl_cover_atoms: u64,
    /// Share atoms left to the trader.
    pub(crate) surplus: u64,
    /// The loan part and the auction fee were locked, not paid: the
    /// liquidation repayment path was closed.
    pub(crate) locked: bool,
}

#[cfg(feature = "borrow-auction")]
impl Waterfall {
    /// Share atoms of the parts that leave the trader for someone else with
    /// nothing the trader owes lowered in return: the sale fees, the
    /// insurance fund's repayments, the written-off loan and the loss-ADL
    /// cover (`forced_purchase_kept`).
    pub(crate) fn atoms_to_others(&self) -> Result<u64> {
        self.liquidation_fee_atoms
            .checked_add(self.auction_fee)
            .and_then(|v| v.checked_add(self.insurance_atoms))
            .and_then(|v| v.checked_add(self.lender_loss))
            .and_then(|v| v.checked_add(self.adl_cover_atoms))
            .ok_or_else(overflow)
    }
}

/// Splits `rest` (share atoms: the payment less what the loss took) at
/// `rate`: the loan part (at most `repayable`, what the trader's shares and
/// the line allow), then the sale liquidation fee, then the auction fee,
/// then in the held claim's order (`held_sale_waterfall`) the insurance
/// fund's payments, the written-off loan paid back to the debt pool and the
/// loss-ADL cover, then the trader's surplus. Each due is paid only once
/// every earlier one is paid in full.
#[cfg(feature = "borrow-auction")]
pub(crate) fn split_proceeds(
    rest: u64,
    repayable: u64,
    sale: &EventSale,
    rate: u64,
) -> Result<Waterfall> {
    // The debt pool's dues at one share atom per USD atom until the pool
    // converts at the rate itself.
    let pool = crate::math::share_ledger::DEBT_POOL_RATE;
    let (parts, surplus) = crate::math::sale_shares::pay_in_order_at(
        rest,
        [
            (sale.loan_due.min(repayable), pool),
            (sale.liquidation_fee_due, rate),
            (sale.auction_fee_due, pool),
            (sale.insurance_due, rate),
            (sale.lender_loss_due, pool),
            (sale.adl_due, rate),
        ],
    )?;
    let [loan, liquidation_fee, auction_fee, insurance, lender_loss, adl_cover] = parts;
    Ok(Waterfall {
        loan: loan.usd,
        liquidation_fee: liquidation_fee.usd,
        auction_fee: auction_fee.usd,
        insurance: insurance.usd,
        lender_loss: lender_loss.usd,
        adl_cover: adl_cover.usd,
        liquidation_fee_atoms: liquidation_fee.atoms,
        insurance_atoms: insurance.atoms,
        adl_cover_atoms: adl_cover.atoms,
        surplus,
        locked: false,
    })
}

/// The split at one share per dollar, atom for atom: the oracle the tests
/// hold `split_proceeds` to at par.
#[cfg(test)]
#[cfg(feature = "borrow-auction")]
pub(crate) fn split_rest(rest: u64, repayable: u64, sale: &EventSale) -> Waterfall {
    let loan = rest.min(repayable).min(sale.loan_due);
    let left = rest - loan;
    let liquidation_fee = left.min(sale.liquidation_fee_due);
    let left = left - liquidation_fee;
    let auction_fee = left.min(sale.auction_fee_due);
    let left = left - auction_fee;
    let insurance = left.min(sale.insurance_due);
    let left = left - insurance;
    let lender_loss = left.min(sale.lender_loss_due);
    let left = left - lender_loss;
    let adl_cover = left.min(sale.adl_due);
    Waterfall {
        loan,
        liquidation_fee,
        auction_fee,
        insurance,
        lender_loss,
        adl_cover,
        liquidation_fee_atoms: liquidation_fee,
        insurance_atoms: insurance,
        adl_cover_atoms: adl_cover,
        surplus: left - adl_cover,
        locked: false,
    }
}

/// The accounts the waterfall moves money with.
#[cfg(feature = "borrow-auction")]
pub(crate) struct WaterfallAccounts<'a, 'info> {
    pub(crate) repay: RepayAccounts<'a, 'info>,
    pub(crate) fund: &'a AccountInfo<'info>,
    pub(crate) fund_vault: &'a AccountInfo<'info>,
    pub(crate) fund_authority: Pubkey,
    pub(crate) lot_cpi: LotCpi<'a, 'info>,
}

/// Pays the loan part, the two fees and the repayments to the insurance
/// fund and the debt pool out of `rest` share atoms at `rate`
/// (`split_proceeds`). Each part leaves Vega's vault and the trader's shares
/// and the custody mirror together: the debt pool's parts through
/// `book_repayment` (one share atom per USD atom until the pool converts),
/// the insurance fund's through `debit_share_atoms`. The trader's bucket
/// must be normalised (no USD loss beside shares) with at least `rest`
/// share atoms: the payment just credited. While the liquidation repayment
/// path is closed (`RepayLine::liquidation_path_open`) the loan part and
/// the auction fee are locked on `mint` instead (they stay in the trader's
/// shares; the dues fall as if paid). Returns the split and the repayment.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
#[cfg(feature = "borrow-auction")]
pub(crate) fn pay_waterfall<'info>(
    w: &WaterfallAccounts<'_, 'info>,
    cash: &mut FundingCash,
    pool: &mut CashPool,
    ledger: &mut VaultLedger,
    funding_collateral: &mut FundingCollateral,
    line: &RepayLine,
    sale: &mut EventSale,
    mint: &Pubkey,
    rest: u64,
    rate: u64,
    vault_authority_bump: u8,
) -> Result<(Waterfall, Repaid)> {
    let settlement_mint = w.repay.settlement_mint.key();
    // `recover_lender_loss` refuses more than the record shows written off.
    cap_lender_loss_due(sale, line.lender_loss_recorded);
    // What the trader's whole shares and the line allow (a repayment never
    // turns the bucket into a loss); the bucket holds no USD loss here.
    let repayable = repay_amount(rest, cash.bucket().par()?, cash.carry, line.debt)?;
    let mut split = split_proceeds(rest, repayable, sale, rate)?;
    let mut repaid = Repaid {
        debt_after: line.debt,
        reserved_after: line.reserved,
        ..Repaid::default()
    };
    if !line.liquidation_path_open && (split.loan > 0 || split.auction_fee > 0) {
        split.locked = true;
        lock_sale_proceeds(
            funding_collateral,
            sale,
            mint,
            split.loan,
            split.auction_fee,
        )?;
        emit!(crate::events::SaleProceedsLocked {
            trader_account: cash.trader_account,
            mint: *mint,
            loan: split.loan,
            auction_fee: split.auction_fee,
        });
    }
    if split.loan > 0 && !split.locked {
        repaid = repay_line(
            &w.repay,
            &settlement_mint,
            line.caller_bump,
            vault_authority_bump,
            split.loan,
            line.debt,
            RepaySource::Liquidation,
        )?;
        book_repayment(cash, pool, ledger, split.loan)?;
        sale.loan_due = sale.loan_due.checked_sub(split.loan).ok_or_else(overflow)?;
        if !debt_margin::line_marks_debt(repaid.debt_after, repaid.reserved_after) {
            funding_collateral.has_debt = false;
            emit!(crate::events::DebtMarkerCleared {
                pool: cash.pool,
                trader_account: cash.trader_account,
                record_closed: false,
            });
        }
    }
    if split.liquidation_fee_atoms > 0 {
        transfer_to_insurance(w, split.liquidation_fee_atoms, vault_authority_bump)?;
        debit_share_atoms(cash, pool, ledger, split.liquidation_fee_atoms)?;
        let mut fund = InsuranceFund::try_deserialize(&mut w.fund.try_borrow_data()?.as_ref())?;
        fund.credit_sale_fee(split.liquidation_fee_atoms)?;
        store_owned(w.fund, &fund)?;
    }
    sale.liquidation_fee_due = sale
        .liquidation_fee_due
        .checked_sub(split.liquidation_fee)
        .ok_or_else(overflow)?;
    if split.auction_fee > 0 && !split.locked {
        pay_auction_fee(
            &w.repay.auction_fee_accounts(),
            &w.lot_cpi,
            split.auction_fee,
            vault_authority_bump,
        )?;
        book_repayment(cash, pool, ledger, split.auction_fee)?;
        sale.auction_fee_due = sale
            .auction_fee_due
            .checked_sub(split.auction_fee)
            .ok_or_else(overflow)?;
    }
    // Never locked: the insurance vault is Vega's own.
    if split.insurance_atoms > 0 {
        repay_insurance_fund(
            w,
            cash,
            pool,
            ledger,
            split.insurance_atoms,
            vault_authority_bump,
        )?;
    }
    sale.insurance_due = sale
        .insurance_due
        .checked_sub(split.insurance)
        .ok_or_else(overflow)?;
    // Never locked: vega-liquidity takes it back under its debt pause and
    // with its liquidation switch off (only its program-wide pause stops
    // it, which stops the purchase too).
    if split.lender_loss > 0 {
        require!(line.record_exists, SettlementError::LiquidityBinding);
        pay_lender_loss(
            &w.repay,
            &w.lot_cpi,
            split.lender_loss,
            vault_authority_bump,
        )?;
        book_repayment(cash, pool, ledger, split.lender_loss)?;
        sale.lender_loss_due = sale
            .lender_loss_due
            .checked_sub(split.lender_loss)
            .ok_or_else(overflow)?;
    }
    if split.adl_cover_atoms > 0 {
        repay_insurance_fund(
            w,
            cash,
            pool,
            ledger,
            split.adl_cover_atoms,
            vault_authority_bump,
        )?;
    }
    sale.adl_due = sale
        .adl_due
        .checked_sub(split.adl_cover)
        .ok_or_else(overflow)?;
    Ok((split, repaid))
}

/// Pays `atoms` share atoms back into the insurance fund for what it paid
/// or loss ADL covered on the event: moved from Vega's vault to the
/// insurance vault (both balances measured), taken from the trader's shares
/// and the custody mirror together, and in the fund's ledger as a repayment
/// (`balance_tracked`, `repaid_total`, share atoms).
#[cfg(feature = "borrow-auction")]
fn repay_insurance_fund(
    w: &WaterfallAccounts,
    cash: &mut FundingCash,
    pool: &mut CashPool,
    ledger: &mut VaultLedger,
    atoms: u64,
    vault_authority_bump: u8,
) -> Result<()> {
    transfer_to_insurance(w, atoms, vault_authority_bump)?;
    debit_share_atoms(cash, pool, ledger, atoms)?;
    let mut fund = InsuranceFund::try_deserialize(&mut w.fund.try_borrow_data()?.as_ref())?;
    fund.credit_repayment(atoms)?;
    store_owned(w.fund, &fund)?;
    Ok(())
}

/// Holds `loan` and `auction_fee` (USDaf atoms) of the trader's cash for
/// a repayment the closed path refused: locked on `mint`, recorded on the
/// sale, the dues lowered as if paid (the cash is the trader's and cannot
/// leave while locked).
#[cfg(feature = "borrow-auction")]
pub(crate) fn lock_sale_proceeds(
    funding_collateral: &mut FundingCollateral,
    sale: &mut EventSale,
    mint: &Pubkey,
    loan: u64,
    auction_fee: u64,
) -> Result<()> {
    let total = loan.checked_add(auction_fee).ok_or_else(overflow)?;
    if total == 0 {
        return Ok(());
    }
    funding_collateral.lock_proceeds(mint, total, auction_fee)?;
    sale.loan_due = sale.loan_due.checked_sub(loan).ok_or_else(overflow)?;
    sale.auction_fee_due = sale
        .auction_fee_due
        .checked_sub(auction_fee)
        .ok_or_else(overflow)?;
    sale.loan_locked = sale.loan_locked.checked_add(loan).ok_or_else(overflow)?;
    sale.auction_fee_locked = sale
        .auction_fee_locked
        .checked_add(auction_fee)
        .ok_or_else(overflow)?;
    Ok(())
}

/// Moves `amount` USDaf atoms from Vega's vault to the insurance vault of
/// the waterfall's accounts (`transfer_to_insurance_vault`).
#[cfg(feature = "borrow-auction")]
fn transfer_to_insurance(
    w: &WaterfallAccounts,
    amount: u64,
    vault_authority_bump: u8,
) -> Result<()> {
    transfer_to_insurance_vault(
        &w.repay.auction_fee_accounts(),
        w.fund_vault,
        w.fund_authority,
        amount,
        vault_authority_bump,
    )
}

/// Moves `amount` sUSDaf share atoms from Vega's vault (`r.vega_settlement_vault`)
/// to the insurance vault `fund_vault` (owned by `fund_authority`):
/// `insurance_fund::move_shares_to_insurance`.
#[cfg(feature = "borrow-auction")]
pub(crate) fn transfer_to_insurance_vault<'info>(
    r: &AuctionFeeAccounts<'_, 'info>,
    fund_vault: &AccountInfo<'info>,
    fund_authority: Pubkey,
    amount: u64,
    vault_authority_bump: u8,
) -> Result<()> {
    move_shares_to_insurance(
        &ToInsuranceVault {
            token_program: r.token_program,
            vault: r.vega_settlement_vault,
            vault_authority: r.vault_authority,
            settlement_mint: r.settlement_mint,
            fund_vault,
            fund_authority,
        },
        amount,
        vault_authority_bump,
    )
}

/// The accounts a sale-fee transfer out of Vega's USDaf vault uses: the
/// debt pool, its vault and repay pull authority (the auction fee), the
/// trader account vega-liquidity books it against, and Vega's vault, the
/// USDaf mint, the token program and Vega's token authority.
#[cfg(feature = "borrow-auction")]
pub(crate) struct AuctionFeeAccounts<'a, 'info> {
    pub(crate) debt_pool: &'a AccountInfo<'info>,
    pub(crate) pool_vault: &'a AccountInfo<'info>,
    pub(crate) pull: &'a AccountInfo<'info>,
    pub(crate) trader_account: &'a AccountInfo<'info>,
    pub(crate) vega_settlement_vault: &'a AccountInfo<'info>,
    pub(crate) settlement_mint: &'a AccountInfo<'info>,
    pub(crate) token_program: &'a AccountInfo<'info>,
    pub(crate) vault_authority: &'a AccountInfo<'info>,
}

#[cfg(feature = "borrow-auction")]
impl<'a, 'info> RepayAccounts<'a, 'info> {
    /// The fee transfers' subset of a repayment's accounts.
    pub(crate) fn auction_fee_accounts(&self) -> AuctionFeeAccounts<'a, 'info> {
        AuctionFeeAccounts {
            debt_pool: self.debt_pool,
            pool_vault: self.pool_vault,
            pull: self.pull,
            trader_account: self.trader_account,
            vega_settlement_vault: self.vega_settlement_vault,
            settlement_mint: self.settlement_mint,
            token_program: self.token_program,
            vault_authority: self.vault_authority,
        }
    }
}

/// Pays `amount` USDaf atoms of auction fee into the debt pool by CPI
/// (`receive_auction_fee`, which pulls the amount Vega approves), then
/// requires Vega's vault to hold exactly `amount` less with no allowance
/// left, the pool's vault exactly `amount` more and its cash up by it
/// (`RepayMismatch`).
#[inline(never)]
#[cfg(feature = "borrow-auction")]
pub(crate) fn pay_auction_fee<'info>(
    r: &AuctionFeeAccounts<'_, 'info>,
    lot_cpi: &LotCpi<'_, 'info>,
    amount: u64,
    vault_authority_bump: u8,
) -> Result<()> {
    use anchor_lang::InstructionData;
    let settlement_mint = r.settlement_mint.key();
    let pool_before = debt_margin::load_pool(r.debt_pool, &settlement_mint)?;
    let vault_before = spl::token_account_amount(&r.vega_settlement_vault.try_borrow_data()?)?;
    let pool_vault_before = spl::token_account_amount(&r.pool_vault.try_borrow_data()?)?;
    spl::spl_approve_signed(
        r.token_program,
        r.vega_settlement_vault,
        r.pull,
        r.vault_authority,
        amount,
        vault_authority_bump,
    )?;
    // vega-liquidity's order after its config and Vega's caller.
    lot_cpi.invoke_with(
        &[
            (r.debt_pool.clone(), true, false),
            (r.pool_vault.clone(), true, false),
            (r.pull.clone(), false, false),
            (r.trader_account.clone(), false, false),
            (r.vega_settlement_vault.clone(), true, false),
            (r.settlement_mint.clone(), false, false),
            (r.token_program.clone(), false, false),
        ],
        vega_liquidity::instruction::ReceiveAuctionFee {
            args: ReceiveAuctionFeeArgs {
                interface_version: INTERFACE_VERSION,
                amount,
            },
        }
        .data(),
    )?;
    let data = r.vega_settlement_vault.try_borrow_data()?;
    let vault_after = spl::token_account_amount(&data)?;
    let delegate_left = spl::token_account_delegate(&data)?.is_some();
    drop(data);
    let pool_vault_after = spl::token_account_amount(&r.pool_vault.try_borrow_data()?)?;
    let pool_after = debt_margin::load_pool(r.debt_pool, &settlement_mint)?;
    require!(
        vault_before.checked_sub(amount) == Some(vault_after)
            && !delegate_left
            && pool_vault_before.checked_add(amount) == Some(pool_vault_after)
            && pool_before.cash.checked_add(amount) == Some(pool_after.cash),
        SettlementError::RepayMismatch
    );
    Ok(())
}

/// Whether a liquidation lot is done after a purchase: sold out, target
/// raised, or nothing of the loss, the loan part, the fees and the
/// repayments (insurance, written-off loan, loss-ADL cover) left to pay.
#[cfg(feature = "borrow-auction")]
pub(crate) fn liquidation_lot_done(
    lot: &CollateralLot,
    loss_after: u64,
    sale: &EventSale,
    debt_after: u64,
) -> bool {
    lot.quantity_sold == lot.quantity_locked
        || (lot.has_target() && lot.proceeds_total >= lot.target_proceeds)
        || (loss_after == 0
            && sale.loan_due.min(debt_after) == 0
            && sale.liquidation_fee_due == 0
            && sale.auction_fee_due == 0
            && sale.insurance_due == 0
            && sale.lender_loss_due == 0
            && sale.adl_due == 0)
}

/// Pays `amount` USDaf atoms of a loan the debt pool wrote off back into
/// it by CPI (`recover_lender_loss`, which pulls the amount Vega approves
/// and lowers the line record's written-off loss), then requires Vega's
/// vault to hold exactly `amount` less with no allowance left, the pool's
/// vault exactly `amount` more and its cash up by it (`RepayMismatch`).
#[inline(never)]
#[cfg(feature = "borrow-auction")]
pub(crate) fn pay_lender_loss<'info>(
    r: &RepayAccounts<'_, 'info>,
    lot_cpi: &LotCpi<'_, 'info>,
    amount: u64,
    vault_authority_bump: u8,
) -> Result<()> {
    use anchor_lang::InstructionData;
    let settlement_mint = r.settlement_mint.key();
    let pool_before = debt_margin::load_pool(r.debt_pool, &settlement_mint)?;
    let vault_before = spl::token_account_amount(&r.vega_settlement_vault.try_borrow_data()?)?;
    let pool_vault_before = spl::token_account_amount(&r.pool_vault.try_borrow_data()?)?;
    spl::spl_approve_signed(
        r.token_program,
        r.vega_settlement_vault,
        r.pull,
        r.vault_authority,
        amount,
        vault_authority_bump,
    )?;
    // vega-liquidity's order after its config and Vega's caller.
    lot_cpi.invoke_with(
        &[
            (r.debt_pool.clone(), true, false),
            (r.pool_vault.clone(), true, false),
            (r.pull.clone(), false, false),
            (r.trader_account.clone(), false, false),
            (r.record.clone(), true, false),
            (r.vega_settlement_vault.clone(), true, false),
            (r.settlement_mint.clone(), false, false),
            (r.token_program.clone(), false, false),
        ],
        vega_liquidity::instruction::RecoverLenderLoss {
            args: RecoverLenderLossArgs {
                interface_version: INTERFACE_VERSION,
                amount,
            },
        }
        .data(),
    )?;
    let data = r.vega_settlement_vault.try_borrow_data()?;
    let vault_after = spl::token_account_amount(&data)?;
    let delegate_left = spl::token_account_delegate(&data)?.is_some();
    drop(data);
    let pool_vault_after = spl::token_account_amount(&r.pool_vault.try_borrow_data()?)?;
    let pool_after = debt_margin::load_pool(r.debt_pool, &settlement_mint)?;
    require!(
        vault_before.checked_sub(amount) == Some(vault_after)
            && !delegate_left
            && pool_vault_before.checked_add(amount) == Some(pool_vault_after)
            && pool_before.cash.checked_add(amount) == Some(pool_after.cash),
        SettlementError::RepayMismatch
    );
    Ok(())
}

/// Whether the trader still holds collateral units of any mint. The Sale
/// exits to LenderLoss and Insurance and the lender-loss record wait for
/// none: a mint the event can sell is sold, and a mint recorded as
/// unsellable (`LiquidationEvent::unsellable_mints`) is moved to its
/// recovery vault first (`recover_unsellable_collateral`), so the trader
/// never keeps collateral while the lenders or the insurance fund take its
/// loss. The recovery moves only what covers the event's obligations at the
/// haircut value; the units of a recovered mint the trader still holds are
/// its surplus and do not count.
pub(crate) fn collateral_units_left(list: &FundingCollateral, event: &LiquidationEvent) -> bool {
    list.balances
        .iter()
        .any(|b| b.amount > 0 && !event.recovered(&b.mint))
}

/// Whether a lot opened at `opened_ts` could be bought from for its whole
/// life: purchases did not become possible again after it opened, neither
/// in vega-liquidity (`LiquidityConfig::auctions_resumed_ts`) nor in Vega
/// (`VegaState::global_unpaused_ts`). A lot cannot open while they are
/// impossible, so a later resumption means a pause or a switch-off fell
/// inside its life.
#[cfg(feature = "borrow-auction")]
pub(crate) fn purchasable_throughout(
    opened_ts: i64,
    auctions_resumed_ts: i64,
    vega_unpaused_ts: i64,
) -> bool {
    auctions_resumed_ts <= opened_ts && vega_unpaused_ts <= opened_ts
}

/// Takes `lot` off the event's list and clears what it still had to pay:
/// fees the collateral could not raise are waived.
#[cfg(feature = "borrow-auction")]
pub(crate) fn end_event_lot(event: &mut LiquidationEvent, lot: &Pubkey) {
    event.lots.retain(|l| l.lot != *lot);
    event.sale = EventSale {
        last_sale_ts: event.sale.last_sale_ts,
        ..EventSale::default()
    };
}

/// Cancels every open lot of the event at its end (cure or a flat finish),
/// each atomic with the finish: the unsold units go back to the trader's
/// free collateral and vega-liquidity closes the lot (`LiquidationEnded`),
/// rent to the payer it recorded. `accounts` holds, per open lot in the
/// event's list order, the lot (writable) and its rent payer (writable)
/// (`LotsStillOpen` if short, `LotAccountMismatch` for a lot not the
/// event's, of another trader or repeated). A lot whose proceeds are locked
/// closes too: the lock and its split stay on the collateral list. Returns
/// how many lots it cancelled.
#[inline(never)]
#[cfg(feature = "borrow-auction")]
pub(crate) fn cancel_event_lots<'info>(
    event: &mut LiquidationEvent,
    event_key: &Pubkey,
    trader: &Pubkey,
    funding_collateral: &mut FundingCollateral,
    accounts: &[AccountInfo<'info>],
    cpi: &LotCpi<'_, 'info>,
) -> Result<u8> {
    let lots = event.lots.clone();
    let mut count = 0u8;
    for (i, entry) in lots.iter().enumerate() {
        let lot_ai = &accounts[2 * i];
        let rent_payer = &accounts[2 * i + 1];
        let lot = load_lot(lot_ai, trader, &entry.mint)
            .map_err(|_| error!(LiquidationError::LotAccountMismatch))?
            .ok_or_else(|| error!(LiquidationError::LotAccountMismatch))?;
        require!(
            lot.liquidation_event == *event_key
                && lot.kind == LotKind::ForcedLiquidation
                && rent_payer.key() == lot.rent_payer,
            LiquidationError::LotAccountMismatch
        );
        // Locked proceeds stay on the collateral list with their split
        // (`apply_locked_proceeds` pays them without the lot), so the lot
        // closes with nothing held for it.
        let rest = lot.remaining().map_err(|_| overflow())?;
        if rest > 0 {
            funding_collateral.unlock_from_lot(&entry.mint, rest)?;
        }
        cpi.close(
            lot_ai,
            rent_payer,
            lot.lot_id,
            LotCloseReason::LiquidationEnded,
            false,
        )?;
        count = count.checked_add(1).ok_or_else(overflow)?;
    }
    event.lots.clear();
    event.sale = EventSale {
        last_sale_ts: event.sale.last_sale_ts,
        ..EventSale::default()
    };
    Ok(count)
}

/// The liquidation key's cancel of a liquidation lot
/// (`cancel_collateral_sale`), checked before anything is written; returns
/// the event with the lot taken off it, which the caller stores after the
/// close. `remaining` starts with the lot's event (writable; `EventMismatch`,
/// `LotAccountMismatch` for a lot it does not list). The lot holds no locked
/// proceeds (`ProceedsLocked`). Then by `reason`:
/// - `Expired`: the liquidation policy follows (`Binding`); the lot's life
///   has ended (`LotNotExpired`). A lot that sold nothing in its whole
///   life, at every discount up to the maximum, with purchases possible
///   throughout (`purchasable_throughout`), adds one to the mint's unsold
///   streak; once the streak reaches the policy's
///   `unsold_lots_before_unsellable` the mint is recorded as one the event
///   cannot sell. A lot that sold something ends the streak.
/// - `Unfillable`: the mint's `CollateralAsset`, its price account and its
///   auction market follow; the market is disabled or the price unusable now
///   (`CollateralSellable` otherwise). Nothing is recorded: the key reopens
///   once the mint sells again, or marks it (`mark_collateral_unsellable`).
/// - `TriggerCleared`: while the debt marker is set, the debt pool and the
///   line record follow; nothing of the loss, the loan part (at most what the
///   line owes) and the fees is left to raise (`TriggerNotCleared`).
/// - `CancelledByOwner`: `TriggerNotCleared`.
#[cfg(feature = "borrow-auction")]
#[inline(never)]
pub(crate) fn check_liquidation_cancel<'info>(
    a: &CancelCollateralSale<'info>,
    remaining: &[AccountInfo<'info>],
    lot: &CollateralLot,
    mint: &Pubkey,
    reason: CollateralSaleCancelReason,
    now: i64,
    rate: impl Fn() -> Result<u64>,
) -> Result<Box<LiquidationEvent>> {
    let event_ai = remaining
        .first()
        .ok_or_else(|| error!(LiquidationError::EventMismatch))?;
    require!(event_ai.is_writable, LiquidationError::EventMismatch);
    let trader = a.trader_account.key();
    let mut event = load_event(event_ai, &trader, &a.pool.key(), &a.cash)?;
    let lot_key = a.collateral_lot.key();
    require!(
        lot.liquidation_event == event_ai.key()
            && event
                .lots
                .iter()
                .any(|l| l.lot == lot_key && l.mint == *mint),
        LiquidationError::LotAccountMismatch
    );
    require!(!event.sale.locked(), LiquidationError::ProceedsLocked);
    let rest = &remaining[1..];
    match reason {
        CollateralSaleCancelReason::Expired => {
            let [policy_ai] = rest else {
                return err!(CollateralError::CollateralSetIncomplete);
            };
            let policy = load_policy(policy_ai, &a.vega_state.key(), &a.pool.key())?;
            require!(
                now >= event.sale.lot_expires_ts,
                LiquidationError::LotNotExpired
            );
            // Evidence only from a life that was purchasable throughout: a
            // vega-liquidity pause (or auctions switched off), Vega's
            // global pause lifted after the opening, or a recorded Broken
            // settlement rate inside it means some of it was not, so
            // nothing is counted and the key reopens with a fresh life.
            let config =
                debt_margin::load_config(&a.liquidity_config, &a.vega_state.settlement_mint)?;
            let rate_blocked = a
                .rate
                .blocks(&a.vega_state.key())?
                .blocked_since(false, lot.opened_ts);
            if lot.quantity_sold > 0 {
                if event.unsold_mint == *mint {
                    event.unsold_lots = 0;
                }
            } else if !rate_blocked
                && purchasable_throughout(
                    lot.opened_ts,
                    config.auctions_resumed_ts,
                    a.vega_state.global_unpaused_ts,
                )
            {
                // One unsold life could be bad luck; several in a row, each
                // reaching the maximum discount, mean nobody buys: the mint
                // is recorded unsellable and recovery takes over, so the
                // event never cycles through lots forever.
                let streak = unsold_streak(event.unsold_mint, event.unsold_lots, mint)?;
                event.unsold_mint = *mint;
                event.unsold_lots = streak;
                if streak >= policy.unsold_lots_before_unsellable {
                    event.record_unsellable(*mint)?;
                    emit!(crate::events::CollateralMarkedUnsellable {
                        trader_account: trader,
                        event_seq: event.event_seq,
                        mint: *mint,
                        reason: crate::events::UnsellableReason::ExpiredUnsold,
                    });
                }
            }
        }
        CollateralSaleCancelReason::Unfillable => {
            let [asset_ai, oracle, market_ai] = rest else {
                return err!(CollateralError::CollateralSetIncomplete);
            };
            // Converts nothing and reads no reading: the rate account is
            // only checked to be the root's.
            a.rate.check_unread(&a.vega_state.key())?;
            read_quotes(a.vega_state.key(), &[*mint], &rest[..2], now)?;
            let asset = Box::new(crate::state::CollateralAsset::try_deserialize(
                &mut asset_ai.try_borrow_data()?.as_ref(),
            )?);
            let usable = match read_price(&asset, oracle) {
                Ok(_) => true,
                Err(e) if e == error!(CollateralAuctionError::AuctionPriceUnavailable) => false,
                Err(e) => return Err(e),
            };
            let enabled = bound_market(market_ai, mint, true)?.is_some_and(|m| m.enabled);
            require!(!(enabled && usable), LiquidationError::CollateralSellable);
        }
        CollateralSaleCancelReason::TriggerCleared => {
            let debt = if a.funding_collateral.has_debt {
                let [debt_pool, record] = rest else {
                    return err!(SettlementError::DebtAccountsMismatch);
                };
                let (caller, _) = Pubkey::find_program_address(
                    &[vega_liquidity::constants::VEGA_LIQUIDITY_CALLER_SEED],
                    &crate::ID,
                );
                let line = Box::new(debt_margin::load_line_accounts(
                    &a.vega_state.settlement_mint,
                    &trader,
                    &caller,
                    &a.liquidity_config,
                    debt_pool,
                    record,
                )?);
                match line.record.as_ref() {
                    Some(r) => debt_margin::current_owed(&line.config, &line.pool, r, now)?,
                    None => 0,
                }
            } else {
                require!(rest.is_empty(), SettlementError::DebtAccountsMismatch);
                0
            };
            let loss = crate::instructions::auction::uncovered_loss_atoms(
                a.cash.bucket().view(rate()?)?,
                a.cash.carry,
            )?;
            require!(
                sale_need(loss, &event.sale, debt, lot)? == 0,
                CollateralAuctionError::TriggerNotCleared
            );
        }
        CollateralSaleCancelReason::CancelledByOwner => {
            return err!(CollateralAuctionError::TriggerNotCleared);
        }
    }
    end_event_lot(&mut event, &lot_key);
    event.last_progress_ts = now;
    Ok(event)
}

/// The lot accounts a finish passes, checked before anything is written:
/// two per open lot in the event's list order, each lot at the address the
/// event lists and none repeated (`LotsStillOpen` when short or extra,
/// `LotAccountMismatch` otherwise).
pub(crate) fn require_event_lot_accounts(
    event: &LiquidationEvent,
    accounts: &[AccountInfo],
) -> Result<()> {
    require!(
        accounts.len() == 2 * event.lots.len(),
        LiquidationError::LotsStillOpen
    );
    let mut seen: Vec<Pubkey> = Vec::with_capacity(event.lots.len());
    for (i, entry) in event.lots.iter().enumerate() {
        let lot_ai = &accounts[2 * i];
        require!(
            lot_ai.key() == entry.lot
                && lot_ai.is_writable
                && accounts[2 * i + 1].is_writable
                && !seen.contains(&lot_ai.key()),
            LiquidationError::LotAccountMismatch
        );
        seen.push(lot_ai.key());
    }
    Ok(())
}

// The sale's tests; the core build has no sale.
#[cfg(all(test, feature = "borrow-auction"))]
mod tests;
