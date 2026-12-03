//! `repay_liquidation_loan`: inside a liquidation event, the USDaf left
//! after every loss and the kept cash pays down the trader's credit line
//! (losses first, then the loan). The liquidation key signs.
//!
//! When: in Reduce once a cover ran since the last fill and the account is
//! flat or at its target, or in Repay: a margin event there needs the
//! policy's `repay_from_leftover_on_margin`; a loan-health event always
//! repays. In Sale and LenderLoss (flat) it always repays, whatever the
//! setting: the trader's free cash, a sale's surplus included, pays the loan
//! before any of it is written off as the lenders' loss.
//!
//! How much (`event_steps::quote_repay`): `min(debt, repayable, headroom)`,
//! whole USDaf atoms, rounded down. The debt is what the line owes now, read
//! from the record as vega-liquidity's `repay` sizes it. Repayable is live
//! cross cash less the pending loss, the proceeds held for a sale's
//! repayment and the kept cash (the unrealized loss and the target while
//! positions are open; nothing when flat); queued gain is not cash. A
//! repayment of 0 is refused (`NothingToRepay`), so a resend changes
//! nothing.
//!
//! Before the quote the trader's bucket is normalised at the settlement rate
//! (the protective rate; nothing while Broken): a USD loss beside shares,
//! which a deposit made while the rate was Broken leaves, is absorbed at the
//! rate, so the shares left over count as cash here as they do in the
//! lender-loss gate. A normalisation that changes the bucket rebases the
//! event snapshot at that rate first (`normalise_into_snapshot`), as every
//! write into it does. The repayment itself still takes one share atom per
//! USD atom until the debt pool converts.
//!
//! The payment goes through vega-liquidity's `repay` with its liquidation
//! source, which its debt pause and liquidation switch gate; the vault, the
//! record and the split are re-read afterwards (`deposit_repay::repay_line`).
//! The repaid atoms leave the trader's cash, the pool's aggregate cash and
//! the vault ledger together; the debt marker is cleared when the line then
//! owes nothing and holds no reservation.
//!
//! The effect goes into the event's snapshot as a rebase, without advancing
//! `health_seq`: equity becomes the snapshot's equity now (credits and the
//! interest bound folded in), less what the repayment took from recognized
//! collateral; the counters are marked now; the debt, principal and
//! reservation are the record's after the payment.
use crate::constants::{
    FUNDING_CASH_SEED, FUNDING_COLLATERAL_SEED, CASH_POOL_SEED, LIQUIDATION_POLICY_SEED,
    PROTOCOL_CONFIG_SEED, VAULT_AUTHORITY_SEED, VAULT_LEDGER_SEED, VEGA_STATE_SEED,
};
use crate::{
    clearing_core::ClearingError,
    errors::{LiquidationError, VegaError},
    events::{DebtMarkerCleared, LiquidationLoanRepaid},
    instructions::collateral::collateral_value::require_collateral_list,
    instructions::debt::debt_margin,
    instructions::debt::deposit_repay::{
        book_repayment, check_repay_accounts, repay_line, RepayAccounts,
    },
    instructions::liquidation::event_steps::{
        counters_now, fresh_equity, fresh_equity_gross, par_live_cash_exact, load_event,
        quote_repay, rebase_after_repay, repay_enabled, snapshot_flat, store_event,
        unconverted_snapshot_rate, RepayRead,
    },
    instructions::liquidation::health_snapshot::require_cash,
    instructions::liquidation::rate_paths::{normalise_into_snapshot, without_rate_mint},
    math::liquidation::liquidation_target,
    state::{
        config::{ProtocolConfig, PROTOCOL_CONFIG_VERSION},
        funding::{FundingCash, CashPool},
        FundingCollateral, LiquidationEvent, LiquidationPolicy, LiquidationStage,
        LiquidationTrigger, TraderAccount, VaultLedger, VegaState, COVER_NONE, PAUSE_REPAY,
    },
};
use crate::instructions::settlement::rate_accounts::{
    SettlementRateAccounts, SettlementRateAccountsBumps, __client_accounts_settlement_rate_accounts,
    __cpi_client_accounts_settlement_rate_accounts,
};
use anchor_lang::prelude::*;
use vega_liquidity::constants::VEGA_LIQUIDITY_CALLER_SEED;
use vega_liquidity::instructions::RepaySource;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct RepayLiquidationLoan<'info> {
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
    /// Writable: the repaid atoms leave its aggregate cash.
    #[account(
        mut,
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &epoch.to_le_bytes()],
        bump = pool.bump,
        constraint = pool.vault_ledger == vault_ledger.key() @ ClearingError::Binding,
        constraint = pool.vault_token_account == vault_token_account.key() @ ClearingError::Binding,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        seeds = [LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump = policy.bump,
    )]
    pub policy: Box<Account<'info, LiquidationPolicy>>,
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// The trader's collateral list: its debt marker and the proceeds held
    /// for a sale's repayment.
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
    /// The USDaf custody mirror; the repaid atoms leave it.
    #[account(
        mut,
        seeds = [VAULT_LEDGER_SEED, vega_state.settlement_mint.as_ref()],
        bump,
        constraint = vault_ledger.vega_state == vega_state.key() @ ClearingError::Binding,
        constraint = vault_ledger.mint == vega_state.settlement_mint @ ClearingError::Binding,
        constraint = vault_ledger.vault_authority == vault_authority.key() @ ClearingError::Binding,
    )]
    pub vault_ledger: Box<Account<'info, VaultLedger>>,
    /// CHECK: Vega's pooled USDaf vault, bound to the pool above and to
    /// vega-liquidity's config by `check_repay_accounts`.
    #[account(mut)]
    pub vault_token_account: UncheckedAccount<'info>,
    /// CHECK: Vega's token authority PDA; approves the pull for the payment.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: UncheckedAccount<'info>,
    /// CHECK: the root's USDaf mint.
    #[account(
        address = vega_state.settlement_mint @ VegaError::TokenMintMismatch,
    )]
    pub settlement_mint: UncheckedAccount<'info>,
    /// CHECK: vega-liquidity's settlement token program, checked by
    /// `check_repay_accounts`.
    #[account(executable)]
    pub token_program: UncheckedAccount<'info>,
    /// CHECK: Vega's data-less PDA that signs the repay CPI.
    #[account(
        seeds = [VEGA_LIQUIDITY_CALLER_SEED],
        bump,
    )]
    pub liquidity_caller: UncheckedAccount<'info>,
    /// CHECK: the vega-liquidity program of this build (`check_repay_accounts`).
    pub liquidity_program: UncheckedAccount<'info>,
    /// CHECK: vega-liquidity's config (`check_repay_accounts`).
    pub liquidity_config: UncheckedAccount<'info>,
    /// CHECK: the debt pool of the USDaf mint (`check_repay_accounts`).
    #[account(mut)]
    pub debt_pool: UncheckedAccount<'info>,
    /// CHECK: the debt pool's vault (`check_repay_accounts`).
    #[account(mut)]
    pub pool_vault: UncheckedAccount<'info>,
    /// CHECK: the pool's repay pull authority (`check_repay_accounts`).
    pub repay_pull: UncheckedAccount<'info>,
    /// CHECK: the trader's line record (`check_repay_accounts`).
    #[account(mut)]
    pub borrow_record: UncheckedAccount<'info>,
    /// CHECK: the record's rent payer, which vega-liquidity's `repay` names
    /// (`check_repay_accounts`).
    #[account(mut)]
    pub rent_payer: UncheckedAccount<'info>,
    /// The liquidation key.
    pub signer: Signer<'info>,
    /// The settlement rate a USD loss beside the trader's shares is absorbed
    /// at before the repayment (Alarm at the lower read). While Broken the
    /// bucket is left as it is and the repayment runs at par as before;
    /// refused accounts are `RateSourceInvalid`.
    pub rate: SettlementRateAccounts<'info>,
}

/// Whether the repayment may run in `stage`: Repay, Reduce once a cover
/// ran since the last fill and the account is flat or at its target, or
/// Sale, Insurance, LossAdl and LenderLoss while flat (`WrongStage`
/// otherwise). Free cash beside a loan after the sale (a deposit whose own
/// repayment could not run while the debt path was paused) repays it here,
/// so the event never waits for the trader to act.
pub(crate) fn require_repay_stage(
    stage: LiquidationStage,
    cover_outcome: u8,
    flat: bool,
    at_target: bool,
) -> Result<()> {
    let ok = match stage {
        LiquidationStage::Repay => true,
        LiquidationStage::Reduce => cover_outcome != COVER_NONE && (flat || at_target),
        LiquidationStage::Sale
        | LiquidationStage::Insurance
        | LiquidationStage::LossAdl
        | LiquidationStage::LenderLoss => flat,
        _ => false,
    };
    require!(ok, LiquidationError::WrongStage);
    Ok(())
}

/// Whether the policy's leftover-cash setting governs this stage. From the
/// sale on the trader's free cash always pays the loan first, so nothing it
/// could pay is written off.
pub(crate) fn repay_setting_applies(stage: LiquidationStage) -> bool {
    !matches!(
        stage,
        LiquidationStage::Sale
            | LiquidationStage::Insurance
            | LiquidationStage::LossAdl
            | LiquidationStage::LenderLoss
    )
}

/// No account is passed twice (`Dependencies`): the repayment writes
/// several of them, and an alias would book one write over another.
fn require_distinct(a: &RepayLiquidationLoan) -> Result<()> {
    let keys = without_rate_mint(a.to_account_infos(), &a.rate);
    for (i, k) in keys.iter().enumerate() {
        require!(
            !keys[..i].iter().any(|x| x.key == k.key),
            ClearingError::Dependencies
        );
    }
    Ok(())
}

pub fn repay_liquidation_loan<'info>(
    ctx: Context<'_, '_, '_, 'info, RepayLiquidationLoan<'info>>,
    epoch: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let caller_bump = ctx.bumps.liquidity_caller;
    let vault_authority_bump = ctx.bumps.vault_authority;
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
    require!(
        a.policy.pause_bits & PAUSE_REPAY == 0,
        LiquidationError::StagePaused
    );
    let mut event: Box<LiquidationEvent> =
        load_event(&a.event.to_account_info(), &trader, &pool, &a.cash)?;
    require!(
        repay_enabled(&event, &a.policy) || !repay_setting_applies(event.stage),
        LiquidationError::RepayDisabled
    );
    let now = Clock::get()?.unix_timestamp;
    let mut equity = fresh_equity(&event, &a.config, &a.pool, &a.policy, &a.cash, now, unconverted_snapshot_rate(&event.snapshot))?;
    let mut gross = fresh_equity_gross(&event, &a.config, &a.pool, &a.policy, &a.cash, now, unconverted_snapshot_rate(&event.snapshot))?;
    let target = liquidation_target(
        event.snapshot.mm,
        event.snapshot.im,
        a.policy.target_health_bps,
    )?;
    let flat = snapshot_flat(&event);
    require_repay_stage(
        event.stage,
        event.cover_outcome,
        flat,
        equity >= 0 && equity.unsigned_abs() >= target,
    )?;
    require_collateral_list(&a.funding_collateral, pool, epoch, trader)?;
    require_distinct(a)?;

    let vault = a.vault_token_account.to_account_info();
    let mint = a.settlement_mint.to_account_info();
    let token_program = a.token_program.to_account_info();
    let vault_authority = a.vault_authority.to_account_info();
    let trader_ai = AsRef::<AccountInfo>::as_ref(&*a.trader_account).clone();
    let program = a.liquidity_program.to_account_info();
    let caller = a.liquidity_caller.to_account_info();
    let config_ai = a.liquidity_config.to_account_info();
    let debt_pool = a.debt_pool.to_account_info();
    let pool_vault = a.pool_vault.to_account_info();
    let pull = a.repay_pull.to_account_info();
    let record = a.borrow_record.to_account_info();
    let rent_payer = a.rent_payer.to_account_info();
    let accounts = RepayAccounts {
        program: &program,
        caller: &caller,
        config: &config_ai,
        debt_pool: &debt_pool,
        pool_vault: &pool_vault,
        pull: &pull,
        record: &record,
        rent_payer: &rent_payer,
        trader_account: &trader_ai,
        vega_settlement_vault: &vault,
        settlement_mint: &mint,
        token_program: &token_program,
        vault_authority: &vault_authority,
    };
    let settlement_mint = a.vega_state.settlement_mint;
    let line = check_repay_accounts(&accounts, &settlement_mint)?;
    require!(
        line.caller_bump == caller_bump,
        crate::errors::SettlementError::LiquidityBinding
    );
    // A USD loss beside shares (a deposit made while the rate was Broken
    // credits shares without normalising) is absorbed at the rate first, as
    // the lender-loss gate measures it, so the shares left over repay the
    // loan rather than stay with the trader while the lenders write it off.
    // While Broken nothing is normalised: the gate waits for a reading.
    // A normalisation that changed the bucket rebases the event snapshot
    // at its rate, so the quote and the rebase below read the equity it
    // leaves (the stage gate above read it before).
    if let Some(rate) = a.rate.read(&root)?.loss_read_rate()? {
        if normalise_into_snapshot(&mut event.snapshot, &mut a.cash, &mut a.pool, rate)? {
            let at = event.snapshot.rate_at;
            equity = fresh_equity(&event, &a.config, &a.pool, &a.policy, &a.cash, now, at)?;
            gross = fresh_equity_gross(&event, &a.config, &a.pool, &a.policy, &a.cash, now, at)?;
        }
    }
    let quote = quote_repay(&RepayRead {
        snapshot: &event.snapshot,
        equity,
        target,
        cash: par_live_cash_exact(&a.cash)?,
        locked: a.funding_collateral.proceeds_locked_total()?,
        debt: line.debt,
        recognition: a.config.collateral_recognition,
    })?;
    require!(quote.pay > 0, LiquidationError::NothingToRepay);

    let repaid = repay_line(
        &accounts,
        &settlement_mint,
        line.caller_bump,
        vault_authority_bump,
        quote.pay,
        line.debt,
        RepaySource::Liquidation,
    )?;
    book_repayment(&mut a.cash, &mut a.pool, &mut a.vault_ledger, quote.pay)?;
    let marker_cleared = a.funding_collateral.has_debt
        && !debt_margin::line_marks_debt(repaid.debt_after, repaid.reserved_after);
    if marker_cleared {
        a.funding_collateral.has_debt = false;
        emit!(DebtMarkerCleared {
            pool,
            trader_account: trader,
            record_closed: !line.record_exists,
        });
    }

    rebase_after_repay(
        &mut event.snapshot,
        gross,
        counters_now(&a.cash),
        now,
        &quote,
        repaid.debt_after,
        repaid.principal_after,
        repaid.reserved_after,
    )?;
    // The repayment is still at one share per USD atom (the snapshot's own
    // rate, no adjustment): the snapshot values the shares left.
    event.snapshot.shares_at = a.cash.shares;
    event.totals.loan_repaid = event
        .totals
        .loan_repaid
        .checked_add(quote.pay)
        .ok_or_else(overflow)?;
    if event.trigger == LiquidationTrigger::LoanHealth {
        // A repayment beyond the deficit leaves none.
        event.totals.loan_deficit -= event.totals.loan_deficit.min(quote.pay);
    }
    event.repaid_since_fill = true;
    event.last_progress_ts = now;
    store_event(&a.event.to_account_info(), &event)?;
    emit!(LiquidationLoanRepaid {
        trader_account: trader,
        event_seq: event.event_seq,
        paid: quote.pay,
        fee_paid: repaid.fee_paid,
        interest_paid: repaid.interest_paid,
        principal_paid: repaid.principal_paid,
        debt_after: repaid.debt_after,
        reserved_after: repaid.reserved_after,
        repayable: quote.repayable,
        kept: quote.kept,
        equity_after: event.snapshot.equity,
        marker_cleared,
    });
    Ok(())
}

#[cfg(test)]
mod tests;
