//! `finish_liquidation`: ends an open liquidation event once one of its end
//! conditions holds. Anyone may call it, so a cured account is never left
//! locked by an idle keeper.
//!
//! Conditions, read from the event's fresh snapshot (credits since added)
//! and the live pending loss:
//! - cure: equity at or above the target, no pending loss;
//! - flat and settled or secured: every position closed, no pending loss,
//!   and the line's live debt at most the collateral's haircut credit (a
//!   loan within its collateral stays a secured loan, never a reason to keep
//!   the lock);
//! - the stage machine already closed the event (hand-off, or a loss left
//!   pending only by a pool shortage).
//!
//! At Sale, a cure or flat finish also waits while collateral a restore
//! gave back still owes the insurance fund or the lenders for the event and
//! the trader holds units that could pay them (`RestoredClaimsDue`, as
//! Sale → Closed): a lot sells them, or an unsellable mint is recovered for
//! those dues and released to the held claim.
//!
//! A cure or flat finish waits for a leftover-cash repayment that is due (one
//! would pay something now) and has not run since the last fill
//! (`RepayDue`): losses, then the loan, then the finish.
//!
//! Finishing takes the event's demand off every round it still counts on,
//! returns the unspent insurance budget, and settles the liquidation fee:
//! this event's accrued per-fill fee and any junior fee an earlier event
//! left (`liquidation_fee_owed`), both USD. The part the trader's free
//! value covers (its shares at the settlement rate less any pending loss,
//! the shares held for a sale (valued up) and what the line owes; the loan
//! ranks first) is paid in `ceil(fee / R)` whole sUSDaf share atoms, never
//! more than the shares outside the held proceeds (`pay_fee_atoms`), moved from
//! Vega's vault to the insurance vault, measured on both sides; the rest is
//! the junior `liquidation_fee_owed` (USD). The rate is the guarded one, or
//! the read in Alarm; a Broken reading refuses the finish
//! (`SettlementRateUnavailable`). Both transfers to insurance accept the
//! classic SPL Token program only: sUSDaf is a classic SPL mint and the
//! insurance vault is created under that program. A flat account's
//! funded reservation R is released back to the debt pool (nothing can draw
//! on it once the account is unlocked with no position), and the debt marker
//! is cleared when the line then owes nothing. The lock is cleared,
//! `health_seq` advances (so no snapshot taken before can open a new event)
//! and the event closes, rent to its payer.
//!
//! Sale proceeds locked while vega-liquidity's liquidation repayment path
//! was closed already cover the loan parts they hold: the flat finish counts
//! only the debt beyond them, so an event whose remaining obligations are
//! all covered by locked proceeds finishes and unlocks the trader without
//! waiting for vega-liquidity's admin. The proceeds stay locked on the
//! collateral list with their loan/fee split (`FundingCollateralBalance::
//! fee_locked`), and `apply_locked_proceeds` pays them once the path
//! reopens, with the event gone. Where the locked parts do not cover the
//! debt (and the counted collateral does not secure the rest), the finish is
//! refused (`TargetNotReached`).
//!
//! A cure or flat finish cancels every open event lot in the same
//! instruction: its unsold units go back to the trader's free collateral and
//! vega-liquidity closes it (`LiquidationEnded`), rent to the payer it
//! recorded; a lot whose proceeds are locked closes too, the lock staying on
//! the collateral list. Every open lot must be passed in the event's order
//! (`LotsStillOpen`), each the event's own and passed once
//! (`LotAccountMismatch`). A stage-Closed event has no open lot.
//!
//! Remaining accounts: one (`PerpMarket`, round) pair per market the event
//! still counts demand on, in the event's order; then, while the trader's
//! debt marker is set, exactly vega-liquidity's program, Vega's caller PDA,
//! its config, the debt pool (writable) and the trader's line record
//! (writable), none of them while it is clear (`DebtAccountsMismatch`);
//! then, while the event has open lots: when the marker is clear,
//! vega-liquidity's program, Vega's caller PDA and its config; and per open
//! lot, in the event's order, the lot (writable) and its rent payer
//! (writable).
//!
//! Settlement rate: the `rate` accounts (`settlement_rate`, the staking
//! vault, the sUSDaf mint) come after the fixed accounts. The step runs at
//! the protective reading: the guarded rate when Valid, the (lower) read in
//! Alarm; while Broken it refuses with `SettlementRateUnavailable` (8000)
//! and writes nothing. A refused rate account is `RateSourceInvalid` (9220),
//! an absent one 8000.
use crate::constants::{
    FUNDING_CASH_SEED, FUNDING_COLLATERAL_SEED, CASH_POOL_SEED, INSURANCE_FUND_SEED,
    LIQUIDATION_POLICY_SEED, PROTOCOL_CONFIG_SEED, VAULT_AUTHORITY_SEED, VAULT_LEDGER_SEED,
    VEGA_STATE_SEED,
};
use crate::{
    clearing_core::ClearingError,
    errors::{LiquidationError, LiquidationRecoveryError, SettlementError, VegaError},
    events::LiquidationClosed,
    instructions::auction::liquidation_sale::{
        h_current, require_event_lot_accounts, restored_claims_hold_the_event,
    },
    instructions::collateral::collateral_value::require_collateral_list,
    instructions::debt::debt_margin::{self, atoms_to_cash, LineAccounts},
    instructions::liquidation::event_steps::{
        fee_due_after_event, fresh_equity, load_event, par_live_cash_exact, quote_repay, unconverted_snapshot_rate, remove_all_demand, repay_enabled, require_distinct_but_rent_payers,
        snapshot_flat, unbacked_loss, RepayRead, DEMAND_REMOVAL_ACCOUNTS,
    },
    instructions::liquidation::health_snapshot::require_cash,
    instructions::liquidation::insurance_fund::authority_key,
    instructions::liquidation::rate_paths::{
        debit_share_atoms, pending_loss_atoms, without_rate_mint,
    },
    // The `__client_accounts_*` / `__cpi_client_accounts_*` modules Anchor
    // generates for the nested `rate` group must be in scope here.
    instructions::settlement::rate_accounts::{
        SettlementRateAccounts, SettlementRateAccountsBumps,
        __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
    },
    math::liquidation::{liquidation_target, CARRIED_BUDGET_NONE},
    math::liquidation_shares::fee_free,
    spl,
    state::{
        config::{ProtocolConfig, PROTOCOL_CONFIG_VERSION},
        funding::{CashPool, FundingCash},
        FundingCollateral, InsuranceFund, LiquidationEvent, LiquidationPolicy, LiquidationStage,
        TraderAccount, VaultLedger, VegaState,
    },
};
use crate::instructions::liquidation::insurance_fund::{move_shares_to_insurance, ToInsuranceVault};
use crate::utils::close::close_account;
use anchor_lang::prelude::*;
use vega_liquidity::constants::VEGA_LIQUIDITY_CALLER_SEED;

// The lot cancel and the line release on a finish: the full build's only
// (the core build opens no lot and has no line).
#[cfg(feature = "borrow-auction")]
use crate::{
    events::{DebtMarkerCleared, LiquidationReservationReleased},
    instructions::auction::liquidation_sale::cancel_event_lots,
    instructions::auction::{require_auction_config, LotCpi},
    instructions::debt::credit_line::LineCpi,
};

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// Why the event ended (`LiquidationClosed::reason`). Append-only.
pub const FINISH_CURED: u8 = 0;
pub const FINISH_FLAT: u8 = 1;
pub const FINISH_STAGE_CLOSED: u8 = 2;

/// The line accounts a finish takes while the debt marker is set.
pub const FINISH_LINE_ACCOUNTS: usize = 5;
/// With open lots and the marker clear: vega-liquidity's program, Vega's
/// caller PDA and vega-liquidity's config, for the lot cancels.
pub const FINISH_LOT_CPI_ACCOUNTS: usize = 3;

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct FinishLiquidation<'info> {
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
    /// Writable: a collected fee leaves its aggregate cash.
    #[account(
        mut,
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        seeds = [LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump = policy.bump,
    )]
    pub policy: Box<Account<'info, LiquidationPolicy>>,
    /// Writable: the event's unspent budget leaves its open budgets.
    #[account(
        mut,
        seeds = [INSURANCE_FUND_SEED, pool.key().as_ref()],
        bump = fund.bump,
    )]
    pub fund: Box<Account<'info, InsuranceFund>>,
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// CHECK: the trader's open event, loaded and bound to the lock in the
    /// handler, so a closed or another event is `EventMismatch`.
    #[account(mut)]
    pub event: UncheckedAccount<'info>,
    /// CHECK: receives the event's rent; must be the event's payer, checked
    /// in the handler against the loaded event.
    #[account(mut)]
    pub payer: UncheckedAccount<'info>,
    /// The trader's collateral list: its debt marker and the proceeds held
    /// for a sale's repayment.
    #[account(
        mut,
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    /// The USDaf custody mirror; a collected fee leaves it.
    #[account(
        mut,
        seeds = [VAULT_LEDGER_SEED, vega_state.settlement_mint.as_ref()],
        bump,
        constraint = vault_ledger.vega_state == vega_state.key() @ ClearingError::Binding,
        constraint = vault_ledger.mint == vega_state.settlement_mint @ ClearingError::Binding,
        constraint = vault_ledger.vault_authority == vault_authority.key() @ ClearingError::Binding,
    )]
    pub vault_ledger: Box<Account<'info, VaultLedger>>,
    /// CHECK: Vega's pooled USDaf vault (the pool's); mint and owner checked
    /// before a transfer.
    #[account(
        mut,
        address = pool.vault_token_account @ ClearingError::Binding,
    )]
    pub vault_token_account: UncheckedAccount<'info>,
    /// CHECK: Vega's token authority PDA; signs the fee transfer.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: UncheckedAccount<'info>,
    /// CHECK: the root's USDaf mint (also the fund's).
    #[account(
        address = vega_state.settlement_mint @ VegaError::TokenMintMismatch,
        constraint = fund.mint == settlement_mint.key() @ VegaError::TokenMintMismatch,
    )]
    pub settlement_mint: UncheckedAccount<'info>,
    /// CHECK: the insurance fund's vault; mint and owner checked before a
    /// transfer.
    #[account(
        mut,
        address = fund.vault @ ClearingError::Binding,
    )]
    pub fund_vault: UncheckedAccount<'info>,
    /// CHECK: classic SPL Token only (the insurance vault's program).
    #[account(
        address = spl::SPL_TOKEN_PROGRAM_ID @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,
    /// The settlement rate the fee converts at.
    pub rate: SettlementRateAccounts<'info>,
}

/// The loan of a flat account with no loss pending, as the end conditions
/// see it: `debt` (cash units, interest bound included) against the
/// collateral's haircut credit `haircut_credit`, which secures it only while
/// collateral counts for margin (`counts`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LoanFacts {
    pub debt: u128,
    pub haircut_credit: u128,
    pub counts: bool,
}

impl LoanFacts {
    /// Nothing owed, or a loan within the counted haircut credit: it stays
    /// a secured loan and is never a reason to keep the lock or to sell.
    /// With collateral not counted no loan is secured: it is sold (the
    /// whole loan is the sale target).
    pub(crate) fn settled_or_secured(&self) -> bool {
        self.debt == 0 || (self.counts && self.debt <= self.haircut_credit)
    }
}

/// Which end condition holds, or `TargetNotReached`.
pub(crate) fn finish_reason(
    stage: LiquidationStage,
    equity: i128,
    target: u128,
    pending_loss: u64,
    flat: bool,
    loan: LoanFacts,
) -> Result<u8> {
    if stage == LiquidationStage::Closed {
        return Ok(FINISH_STAGE_CLOSED);
    }
    if pending_loss == 0 {
        if equity >= 0 && equity.unsigned_abs() >= target {
            return Ok(FINISH_CURED);
        }
        if flat && loan.settled_or_secured() {
            return Ok(FINISH_FLAT);
        }
    }
    err!(LiquidationError::TargetNotReached)
}

/// The trader's line, read live from the finish's line accounts (absent
/// while the debt marker is clear: the line then owes nothing and holds no
/// reservation).
// The core build constructs `LiveLine` only as `None` (no line accounts),
// so its fields are never read there.
#[cfg_attr(not(feature = "borrow-auction"), allow(dead_code))]
pub(crate) struct LiveLine {
    pub(crate) caller_bump: u8,
    /// What the line owes now, USDaf atoms (rounded up).
    pub(crate) debt: u64,
    pub(crate) reserved: u64,
    /// What the line record still shows written off (0 without a record).
    pub(crate) lender_loss_recorded: u64,
}

/// The line accounts after the demand pairs: exactly
/// `FINISH_LINE_ACCOUNTS` while the debt marker is set, none while it is
/// clear (`DebtAccountsMismatch`). Each is the canonical one for the root's
/// USDaf mint and the trader, and the two the release writes are writable
/// (`LiquidityBinding`, `Dependencies`).
pub(crate) fn load_live_line(
    tail: &[AccountInfo],
    has_debt: bool,
    settlement_mint: &Pubkey,
    trader: &Pubkey,
    now: i64,
) -> Result<Option<LiveLine>> {
    if !has_debt {
        require!(tail.is_empty(), SettlementError::DebtAccountsMismatch);
        return Ok(None);
    }
    let [program, caller, config, debt_pool, record] = tail else {
        return err!(SettlementError::DebtAccountsMismatch);
    };
    let (caller_key, caller_bump) =
        Pubkey::find_program_address(&[VEGA_LIQUIDITY_CALLER_SEED], &crate::ID);
    require!(
        program.key() == debt_margin::liquidity_program()
            && program.executable
            && caller.key() == caller_key,
        SettlementError::LiquidityBinding
    );
    require!(
        debt_pool.is_writable && record.is_writable,
        ClearingError::Dependencies
    );
    let accounts: Box<LineAccounts> = Box::new(debt_margin::load_line_accounts(
        settlement_mint,
        trader,
        &caller_key,
        config,
        debt_pool,
        record,
    )?);
    let (debt, reserved) = match accounts.record.as_ref() {
        Some(r) => (
            debt_margin::current_owed(&accounts.config, &accounts.pool, r, now)?,
            r.reserved,
        ),
        None => (0, 0),
    };
    Ok(Some(LiveLine {
        caller_bump,
        debt,
        reserved,
        lender_loss_recorded: accounts
            .record
            .as_ref()
            .map_or(0, |r| r.lender_loss_recorded),
    }))
}

/// A liquidation fee collected in shares: the share atoms moved, the USD
/// atoms of the fee they paid, and the junior rest (USD atoms).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FeeInShares {
    pub atoms: u64,
    pub collected: u64,
    pub junior: u64,
}

/// Pays `due` (USD atoms) of liquidation fee out of the trader's free value
/// at `rate`: at most the free value (`fee_free`: shares at `R` less any
/// loss, the held proceeds valued up and the line's `debt` USD atoms), in
/// `ceil(fee / R)` whole share atoms, never more than the shares outside
/// the held proceeds. The USD paid is the whole collected part when its
/// atoms are paid in full, else their value rounded down to a USD atom;
/// the rest of `due` is junior (against the trader).
pub(crate) fn collect_fee_in_shares(
    cash: &FundingCash,
    due: u64,
    locked: u64,
    debt: u64,
    rate: u64,
) -> Result<FeeInShares> {
    let free = fee_free(cash.shares, cash.usd_cash, cash.carry, locked, debt, rate)?;
    let collect = due.min(free.usd_atoms);
    let (atoms, collected) =
        crate::math::liquidation_shares::pay_fee_atoms(collect, free.cap_atoms, rate)?;
    Ok(FeeInShares {
        atoms,
        collected,
        junior: due.checked_sub(collected).ok_or_else(overflow)?,
    })
}

/// Moves `amount` sUSDaf share atoms of the collected fee from Vega's vault to the
/// insurance vault (`insurance_fund::move_shares_to_insurance`).
fn transfer_fee(a: &FinishLiquidation, amount: u64, vault_authority_bump: u8) -> Result<()> {
    move_shares_to_insurance(
        &ToInsuranceVault {
            token_program: &a.token_program.to_account_info(),
            vault: &a.vault_token_account.to_account_info(),
            vault_authority: &a.vault_authority.to_account_info(),
            settlement_mint: &a.settlement_mint.to_account_info(),
            fund_vault: &a.fund_vault.to_account_info(),
            fund_authority: authority_key(&a.fund)?,
        },
        amount,
        vault_authority_bump,
    )
}

pub fn finish_liquidation<'info>(
    ctx: Context<'_, '_, '_, 'info, FinishLiquidation<'info>>,
    epoch: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let remaining = ctx.remaining_accounts;
    let vault_authority_bump = ctx.bumps.vault_authority;
    let a = ctx.accounts;
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let trader = a.trader_account.key();
    a.pool.require_binding(epoch, &root)?;
    require!(
        a.config.version == PROTOCOL_CONFIG_VERSION
            && a.policy.pool == pool
            && a.fund.pool == pool,
        ClearingError::Binding
    );
    require_cash(&a.cash, &pool, epoch, &trader)?;
    // Finishing may move the accrued fee: the global pause stops it.
    require!(!a.vega_state.global_pause, VegaError::Paused);
    let mut event: Box<LiquidationEvent> =
        load_event(&a.event.to_account_info(), &trader, &pool, &a.cash)?;
    require!(
        a.payer.key() == event.payer,
        LiquidationError::EventMismatch
    );
    require_collateral_list(&a.funding_collateral, pool, epoch, trader)?;
    let now = Clock::get()?.unix_timestamp;
    // Alarm runs at the (lower) read; Broken waits (`SettlementRateUnavailable`).
    let read = a.rate.read(&root)?;
    let rate = read.protective()?;

    let counted = event.markets.iter().filter(|m| m.demand_counted).count();
    let pairs = DEMAND_REMOVAL_ACCOUNTS
        .checked_mul(counted)
        .ok_or_else(overflow)?;
    require!(
        remaining.len() >= pairs,
        LiquidationError::DemandAccountsIncomplete
    );
    let (demand, tail) = remaining.split_at(pairs);
    let has_debt = a.funding_collateral.has_debt;
    // With open lots: the line accounts (marker set), else vega-liquidity's
    // program, Vega's caller and its config for the lot CPIs; then two per
    // lot. Checked before the duplicate check, so a repeated lot is named.
    // The core build opens no lot, so an event with lots (state a full
    // build wrote) is refused before anything is read or written.
    #[cfg(not(feature = "borrow-auction"))]
    require!(event.lots.is_empty(), LiquidationError::LotsStillOpen);
    #[cfg(not(feature = "borrow-auction"))]
    let (line_tail, lot_accounts) = (tail, &tail[..0]);
    #[cfg(feature = "borrow-auction")]
    let (line_tail, lot_prefix, lot_accounts) = if event.lots.is_empty() {
        (tail, &tail[..0], &tail[..0])
    } else {
        let line_len = if has_debt { FINISH_LINE_ACCOUNTS } else { 0 };
        let prefix = if has_debt { 0 } else { FINISH_LOT_CPI_ACCOUNTS };
        require!(
            tail.len() >= line_len + prefix,
            LiquidationError::LotsStillOpen
        );
        let (line_tail, rest) = tail.split_at(line_len);
        let (prefix, lots) = rest.split_at(prefix);
        (line_tail, prefix, lots)
    };
    require_event_lot_accounts(&event, lot_accounts)?;
    require_distinct_but_rent_payers(
        &without_rate_mint(a.to_account_infos(), &a.rate),
        remaining,
        lot_accounts.len(),
    )?;
    let settlement_mint = a.vega_state.settlement_mint;
    let line = load_live_line(
        line_tail,
        has_debt,
        &settlement_mint,
        &trader,
        now,
    )?;
    // The core build has no credit line (nothing it runs sets the debt
    // marker), so a line is refused here, before the fee transfer, and no
    // line CPI is compiled.
    #[cfg(not(feature = "borrow-auction"))]
    require!(line.is_none(), SettlementError::DebtOutstanding);
    let live_debt = line.as_ref().map_or(0, |l| l.debt);
    let locked = a.funding_collateral.proceeds_locked_total()?;
    // The loan parts of sale proceeds locked while vega-liquidity's path was
    // closed are already set aside for the line: what they cover is not an
    // obligation still to meet, and `apply_locked_proceeds` pays it later,
    // with or without the event.
    let uncovered_debt = live_debt
        .checked_sub(live_debt.min(a.funding_collateral.locked_loan_total()?))
        .ok_or_else(overflow)?;
    let flat = snapshot_flat(&event);

    // A loss that collateral recovered for this event backs is neither paid
    // nor dropped: the account stays locked until it is paid (a deposit) or
    // the recovered units are claimed for it, so no later event, cover or
    // insurance pays a loss those units already back.
    let pending = pending_loss_atoms(&a.cash, rate)?;
    require!(
        pending.min(event.recovered_value) == 0,
        LiquidationError::RecoveredLossPending
    );
    // Every recovered unit leaves through its own exit (a restore or the
    // release) before the event ends: units no record names a claimant for
    // would otherwise stay in the recovery vault for good.
    require!(
        event.backing_records == 0,
        LiquidationRecoveryError::RecoveredUnitsBacking
    );
    // A stage-Closed event is not judged on its snapshot again: the stage
    // step checked it when it closed the event, and a Closed event cannot
    // leave Closed, so a second check could only strand it.
    let reason = if event.stage == LiquidationStage::Closed {
        // A hand-off closes the event so the key opens the uncovered-loss
        // lot while the account is still locked: only then does that open
        // ignore the soft pause. Under the soft pause the finish waits for
        // the lot, or an outsider could unlock the account and defer the
        // sale until the pause ends.
        // Recorded when the stage step closed it as a hand-off; an event
        // closed after its sale has no lot to wait for.
        let hand_off = event.hand_off && pending_loss_atoms(&a.cash, rate)? > 0;
        let lot_open = a.funding_collateral.balances.iter().any(|b| b.locked_in_lot > 0);
        require!(
            !(hand_off && a.vega_state.paused && !lot_open),
            LiquidationError::HandOffSalePending
        );
        FINISH_STAGE_CLOSED
    } else {
        // As Sale → Closed: collateral a restore gave back after the fund,
        // loss ADL or the lenders paid for the event pays them back first,
        // so neither a cure nor a flat finish ends the event while the
        // trader still holds units that could.
        require!(
            !(event.stage == LiquidationStage::Sale
                && restored_claims_hold_the_event(
                    &a.funding_collateral,
                    &event,
                    line.as_ref().map(|l| l.lender_loss_recorded),
                )?),
            LiquidationRecoveryError::RestoredClaimsDue
        );
        let equity = fresh_equity(&event, &a.config, &a.pool, &a.policy, &a.cash, now, rate)?;
        let d = &event.snapshot;
        let target = liquidation_target(d.mm, d.im, a.policy.target_health_bps)?;
        let reason = finish_reason(
            event.stage,
            equity,
            target,
            unbacked_loss(pending_loss_atoms(&a.cash, rate)?, event.recovered_value),
            flat,
            LoanFacts {
                debt: atoms_to_cash(uncovered_debt)?,
                // After a purchase the snapshot's credit counts collateral
                // since sold: it secures nothing until a newer snapshot.
                haircut_credit: if h_current(&event) { d.collateral_h } else { 0 },
                counts: d.collateral_counts,
            },
        )?;
        // Losses, then the loan, then the finish: a repayment that would pay
        // something now runs first.
        if repay_enabled(&event, &a.policy) && !event.repaid_since_fill {
            // Valued as `repay_liquidation_loan` values (one share per USD
            // atom, the snapshot at its own rate) until the loan path
            // converts, so the finish never waits for a repayment the loan
            // path finds nothing to pay.
            let repay_equity = fresh_equity(
                &event,
                &a.config,
                &a.pool,
                &a.policy,
                &a.cash,
                now,
                unconverted_snapshot_rate(d),
            )?;
            let due = quote_repay(&RepayRead {
                snapshot: d,
                equity: repay_equity,
                target,
                cash: par_live_cash_exact(&a.cash)?,
                locked,
                debt: live_debt,
                recognition: a.config.collateral_recognition,
            })?;
            require!(due.pay == 0, LiquidationError::RepayDue);
        }
        reason
    };

    // A cure or a flat finish ends the sale: every open lot is cancelled and
    // its units unlocked in this instruction. A stage-Closed event has none.
    // The core build refused open lots above, so it compiles no lot CPI.
    #[cfg(not(feature = "borrow-auction"))]
    let lots_cancelled = 0;
    #[cfg(feature = "borrow-auction")]
    let lots_cancelled = if event.lots.is_empty() {
        0
    } else {
        require!(reason != FINISH_STAGE_CLOSED, LiquidationError::LotsStillOpen);
        let (program, caller, config) = if has_debt {
            (&line_tail[0], &line_tail[1], &line_tail[2])
        } else {
            let [program, caller, config] = lot_prefix else {
                return err!(LiquidationError::LotsStillOpen);
            };
            require!(
                program.key() == debt_margin::liquidity_program() && program.executable,
                SettlementError::LiquidityBinding
            );
            (program, caller, config)
        };
        let (caller_key, caller_bump) =
            Pubkey::find_program_address(&[VEGA_LIQUIDITY_CALLER_SEED], &crate::ID);
        require!(caller.key() == caller_key, SettlementError::LiquidityBinding);
        require_auction_config(config, &settlement_mint, &caller_key)?;
        let event_key = a.event.key();
        cancel_event_lots(
            &mut event,
            &event_key,
            &trader,
            &mut a.funding_collateral,
            lot_accounts,
            &LotCpi {
                program,
                config,
                caller,
                caller_bump,
            },
        )?
    };
    remove_all_demand(&mut event, demand, now)?;
    let unspent = event.budget.checked_sub(event.spent).ok_or_else(overflow)?;
    a.fund.open_budget_total = a
        .fund
        .open_budget_total
        .checked_sub(unspent)
        .ok_or_else(overflow)?;

    // The per-fill fee and an earlier event's junior fee (USD): collected
    // from free value in whole share atoms, the rest junior.
    let due = fee_due_after_event(a.cash.liquidation_fee_owed, &event.totals)?;
    let fee = collect_fee_in_shares(&a.cash, due, locked, uncovered_debt, rate)?;
    if fee.atoms > 0 {
        transfer_fee(a, fee.atoms, vault_authority_bump)?;
        // The atoms leave the trader's shares and the custody mirror
        // together; the fund books them as fee income.
        debit_share_atoms(&mut a.cash, &mut a.pool, &mut a.vault_ledger, fee.atoms)?;
        a.fund.credit_fee(fee.atoms)?;
    }
    event.totals.fees_collected_shares = event
        .totals
        .fees_collected_shares
        .checked_add(fee.atoms)
        .ok_or_else(overflow)?;
    a.cash.liquidation_fee_owed = fee.junior;

    // A flat account's reservation goes back to the pool: unlocked, nothing
    // can draw on it. "Flat" is the snapshot's, which leaves out a market
    // the escape released, so a position still open there does not keep
    // the reservation. The core build has no line (no debt marker can be
    // set; refused above), so it compiles no line CPI.
    #[cfg(feature = "borrow-auction")]
    if let Some(l) = line.as_ref() {
        let [program, caller, config, debt_pool, record] = line_tail else {
            return err!(SettlementError::DebtAccountsMismatch);
        };
        let mut reserved_after = l.reserved;
        if flat && l.reserved > 0 {
            let cpi = LineCpi {
                program,
                config,
                caller,
                caller_bump: l.caller_bump,
                debt_pool,
                trader_account: AsRef::<AccountInfo>::as_ref(&*a.trader_account),
                borrow_record: record,
            };
            cpi.release(l.reserved)?;
            cpi.require_reserved(0)?;
            reserved_after = 0;
        }
        let after = debt_margin::load_line_accounts(
            &settlement_mint,
            &trader,
            &caller.key(),
            config,
            debt_pool,
            record,
        )?;
        let debt_after = match after.record.as_ref() {
            Some(r) => debt_margin::current_owed(&after.config, &after.pool, r, now)?,
            None => 0,
        };
        let marker_cleared = !debt_margin::line_marks_debt(debt_after, reserved_after);
        if marker_cleared {
            a.funding_collateral.has_debt = false;
            emit!(DebtMarkerCleared {
                pool,
                trader_account: trader,
                record_closed: after.record.is_none(),
            });
        }
        if reserved_after != l.reserved {
            emit!(LiquidationReservationReleased {
                trader_account: trader,
                event_seq: event.event_seq,
                released: l.reserved,
                debt_after,
                marker_cleared,
            });
        }
    }

    // An account that ends its liquidation owing no loss (cured, flat, or
    // closed by the stage machine with nothing pending): any budget a
    // stranded event once carried no longer applies to a later event.
    if reason != FINISH_STAGE_CLOSED || pending_loss_atoms(&a.cash, rate)? == 0 {
        a.cash.carried_budget = CARRIED_BUDGET_NONE;
    }
    a.cash.end_lock(now);
    a.cash.bump_health_seq()?;
    emit!(LiquidationClosed {
        trader_account: trader,
        pool,
        event_seq: event.event_seq,
        reason,
        stage: event.stage as u8,
        budget_returned: unspent,
        fees_collected: fee.collected,
        fees_junior: fee.junior,
        losses_realized: event.totals.losses_realized,
        residual: event.totals.residual,
        lots_cancelled,
        fees_collected_shares: fee.atoms,
        rate,
        rate_state: read.state_code(),
    });
    close_account(&a.event.to_account_info(), &a.payer.to_account_info())
}

#[cfg(test)]
mod tests;
