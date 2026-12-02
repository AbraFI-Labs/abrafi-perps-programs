//! `apply_locked_proceeds`: pays what liquidation-lot purchases had to hold
//! back while vega-liquidity's liquidation repayment path was closed (its
//! liquidation switch off, or its debt path or the whole program paused).
//! Anyone may send it; it only moves the trader's locked cash to where the
//! purchases would have sent it.
//!
//! The locked proceeds of a mint and their split (loan part, auction fee)
//! live on the trader's collateral list, so they outlive the event: a flat
//! finish may end an event whose remaining obligations are covered by them,
//! and this instruction then runs with no event open (the canonical event
//! address must hold nothing, `EventMismatch`). With an event open it must be
//! at Sale (`WrongStage`), and the event's own locked parts are part of what
//! the list holds (`CustodyMismatch` otherwise).
//!
//! In order: the locked loan part repays the line (CPI `repay`, source
//! `Liquidation`; at most what the line owes now and what the trader's cash
//! holds), then the locked auction fee goes into the debt pool (CPI
//! `receive_auction_fee`). Each transfer is measured on both sides and booked
//! against the trader's cash, the pool's aggregate cash and the USDaf custody
//! mirror. A loan part the line no longer owes (a deposit repaid it since)
//! goes back to the trader's free cash. The lock is cleared (an entry the
//! sale had emptied is dropped, its rent back to the owner). With an event
//! open, the event's lot of the mint, when the address holds one, must be
//! that event's listed lot with its recorded rent payer
//! (`LotAccountMismatch`), and it is closed and taken off the event when it
//! is done (`liquidation_sale::liquidation_lot_done`). Health counts the
//! locked cash as the trader's until now, so applying it bumps `health_seq`.
//!
//! Checks, in order: the account constraints; funding domain; the global
//! pause (`Paused`); supported root, pool of `epoch`, cash and collateral
//! list bound (`Unsupported`, `Binding`, `CollateralBinding`); no account
//! passed twice (`Dependencies`), except the owner, the two rent payers and
//! the signer, which only receive lamports or sign and may be the same
//! wallet; the event as above; proceeds of `mint` locked
//! (`NoLockedProceeds`); the settlement rate (`RateSourceInvalid`;
//! `SettlementRateUnavailable` while Broken; Alarm runs at the read); the
//! lot as above; the repayment accounts canonical
//! (`LiquidityBinding`, `Dependencies`). vega-liquidity's refusals keep their
//! codes: while its path is still closed the repayment or the fee is refused
//! (`OnHold`, `Paused`) and nothing changes.
use crate::constants::{TRADER_SEED, VAULT_AUTHORITY_SEED, VAULT_LEDGER_SEED, VEGA_STATE_SEED};
use crate::instructions::settlement::rate_accounts::{
    SettlementRateAccounts, SettlementRateAccountsBumps,
    __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
};
use crate::{
    errors::{LiquidationError, SettlementError, VegaError},
    events::{DebtMarkerCleared, LockedProceedsApplied},
    instructions::admin::clearing_funding_state::{
        FundingAdmissionError, CASH_POOL_SEED, FUNDING_CASH_SEED,
    },
    instructions::auction::liquidation_sale::{
        end_event_lot, liquidation_lot_done, pay_auction_fee,
    },
    instructions::auction::{load_lot, uncovered_loss_atoms, LotCpi},
    instructions::collateral::collateral_custody::shrink_exact,
    instructions::collateral::collateral_value::require_collateral_list,
    instructions::debt::{
        debt_margin,
        deposit_repay::{
            book_repayment, check_repay_accounts, repay_amount, repay_line, RepayAccounts,
        },
    },
    instructions::liquidation::event_steps::{load_event, store_event},
    instructions::liquidation::health_snapshot::require_cash,
    state::{
        funding::{CashPool, FundingCash},
        liquidation_event_address, FundingCollateral, LiquidationStage, TraderAccount, VaultLedger,
        VegaState, FUNDING_COLLATERAL_SEED,
    },
};
use anchor_lang::prelude::*;
use vega_liquidity::constants::{COLLATERAL_LOT_SEED, VEGA_LIQUIDITY_CALLER_SEED};
use vega_liquidity::instructions::RepaySource;
use vega_liquidity::state::LotCloseReason;

#[derive(Accounts)]
#[instruction(epoch: u64, mint: Pubkey)]
pub struct ApplyLockedProceeds<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// The cash pool: its aggregate cash follows the payments.
    #[account(
        mut,
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        seeds = [TRADER_SEED, trader_account.owner.as_ref(), &trader_account.account_index.to_le_bytes()],
        bump = trader_account.bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    /// CHECK: the trader account's owner, who paid for the collateral list's
    /// entries; receives the rent of an entry the release empties.
    #[account(
        mut,
        address = trader_account.owner @ VegaError::Unauthorized,
    )]
    pub owner: UncheckedAccount<'info>,
    /// The trader's cross cash, which held the locked proceeds.
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// The trader's collateral list: the lock is released here.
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
    /// CHECK: the event's open lot of `mint`, at its canonical
    /// vega-liquidity address; owner, layout, trader and mint checked by
    /// `load_lot`, the event binding in the handler.
    #[account(
        mut,
        seeds = [COLLATERAL_LOT_SEED, trader_account.key().as_ref(), mint.as_ref()],
        bump,
        seeds::program = vega_liquidity::ID,
    )]
    pub collateral_lot: UncheckedAccount<'info>,
    /// CHECK: the payer the lot recorded at opening (checked in the
    /// handler); gets the lot's rent back when the lot is closed.
    #[account(mut)]
    pub lot_rent_payer: UncheckedAccount<'info>,
    /// CHECK: the pool's USDaf vault, owned by the vault authority.
    #[account(
        mut,
        address = pool.vault_token_account @ FundingAdmissionError::Binding,
    )]
    pub settlement_vault: UncheckedAccount<'info>,
    /// CHECK: the root's settlement mint.
    #[account(address = vega_state.settlement_mint @ FundingAdmissionError::Binding)]
    pub settlement_mint: UncheckedAccount<'info>,
    /// USDaf's custody mirror.
    #[account(
        mut,
        seeds = [VAULT_LEDGER_SEED, settlement_mint.key().as_ref()],
        bump = vault_ledger.bump,
        constraint = vault_ledger.vega_state == vega_state.key() @ FundingAdmissionError::Binding,
        constraint = vault_ledger.mint == settlement_mint.key() @ FundingAdmissionError::Binding,
        constraint = vault_ledger.vault_authority == vault_authority.key() @ FundingAdmissionError::Binding,
    )]
    pub vault_ledger: Box<Account<'info, VaultLedger>>,
    /// CHECK: canonical PDA that owns the USDaf vault and approves the pulls.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: UncheckedAccount<'info>,
    /// CHECK: USDaf's token program; must be the one vega-liquidity's config
    /// names (`check_repay_accounts`).
    pub token_program: UncheckedAccount<'info>,
    /// CHECK: Vega's data-less PDA that signs the CPIs.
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
    /// CHECK: vega-liquidity's config, checked by `check_repay_accounts`.
    pub liquidity_config: UncheckedAccount<'info>,
    /// CHECK: the debt pool of the USDaf mint; checked as the config.
    #[account(mut)]
    pub debt_pool: UncheckedAccount<'info>,
    /// CHECK: the debt pool's vault; checked as the config.
    #[account(mut)]
    pub pool_vault: UncheckedAccount<'info>,
    /// CHECK: the debt pool's repay pull authority; checked as the config.
    pub pull: UncheckedAccount<'info>,
    /// CHECK: the trader's line record; checked as the config.
    #[account(mut)]
    pub borrow_record: UncheckedAccount<'info>,
    /// CHECK: the line record's rent payer; checked as the config.
    #[account(mut)]
    pub record_rent_payer: UncheckedAccount<'info>,
    /// Anyone: applying locked proceeds only sends the trader's held cash
    /// where the purchase would have.
    pub signer: Signer<'info>,
    /// The settlement rate: the trader's bucket is normalised at it before
    /// the locked shares pay (a repayment: Alarm runs at the read, Broken
    /// refuses with `SettlementRateUnavailable`).
    pub rate: SettlementRateAccounts<'info>,
}

/// What the application paid and released, USDaf atoms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Applied {
    pub(crate) loan: u64,
    pub(crate) auction_fee: u64,
    pub(crate) released: u64,
}

/// Splits the locked parts: the loan part repays at most `repayable` (what
/// the line owes and cash allows), the fee at most `fee_cap` (what cash
/// allows after the repayment); the rest is released to free cash.
pub(crate) fn split_locked(
    loan_locked: u64,
    fee_locked: u64,
    repayable: u64,
    fee_cap: u64,
) -> Result<Applied> {
    let loan = loan_locked.min(repayable);
    let auction_fee = fee_locked.min(fee_cap);
    let released = loan_locked
        .checked_add(fee_locked)
        .and_then(|v| v.checked_sub(loan))
        .and_then(|v| v.checked_sub(auction_fee))
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    Ok(Applied {
        loan,
        auction_fee,
        released,
    })
}

pub fn apply_locked_proceeds<'info>(
    ctx: Context<'_, '_, '_, 'info, ApplyLockedProceeds<'info>>,
    epoch: u64,
    mint: Pubkey,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let vault_authority_bump = ctx.bumps.vault_authority;
    let caller_bump = ctx.bumps.liquidity_caller;
    let a = ctx.accounts;
    require!(!a.vega_state.global_pause, VegaError::Paused);
    let root = a.vega_state.key();
    let (pool, trader) = (a.pool.key(), a.trader_account.key());
    a.pool.require_binding(epoch, &root)?;
    require!(
        a.trader_account.vega_state == root,
        FundingAdmissionError::Binding
    );
    require_cash(&a.cash, &pool, epoch, &trader)?;
    require_collateral_list(&a.funding_collateral, pool, epoch, trader)?;
    require_distinct_apply(a)?;
    let event_ai = a.event.to_account_info();
    let (loan_locked, fee_locked) = a.funding_collateral.locked_parts(&mint)?;
    let held = loan_locked
        .checked_add(fee_locked)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let mut event = if a.cash.liquidation_event_seq == 0 {
        // The event finished with its obligations covered by these
        // proceeds: no event is open, and the address holds none.
        let (canonical, _) = liquidation_event_address(&trader);
        require!(
            event_ai.key() == canonical
                && *event_ai.owner == anchor_lang::system_program::ID
                && event_ai.data_is_empty(),
            LiquidationError::EventMismatch
        );
        None
    } else {
        let e = load_event(&event_ai, &trader, &pool, &a.cash)?;
        require!(
            e.stage == LiquidationStage::Sale,
            LiquidationError::WrongStage
        );
        Some(e)
    };
    require!(held > 0, LiquidationError::NoLockedProceeds);
    // A repayment reduces risk: Alarm runs at the (lower) read, Broken waits.
    let rate = a.rate.read(&root)?.protective()?;
    // The open event's lot of `mint`, when the address holds one: it must be
    // the event's (an earlier event's proceeds may be locked with no lot).
    let lot = match event.as_ref() {
        Some(e) => {
            let lot = load_lot(&a.collateral_lot, &trader, &mint)?;
            if let Some(l) = lot.as_ref() {
                require!(
                    l.liquidation_event == event_ai.key()
                        && e.lots
                            .iter()
                            .any(|x| x.lot == a.collateral_lot.key() && x.mint == mint)
                        && a.lot_rent_payer.key() == l.rent_payer,
                    LiquidationError::LotAccountMismatch
                );
            }
            // The event's own locked parts are part of what the entry holds.
            require!(
                e.sale.loan_locked <= loan_locked && e.sale.auction_fee_locked <= fee_locked,
                SettlementError::CustodyMismatch
            );
            lot.is_some()
        }
        None => false,
    };

    let (applied, debt_after) = pay_locked(
        a,
        loan_locked,
        fee_locked,
        rate,
        vault_authority_bump,
        caller_bump,
    )?;
    let (released, shrank) = a.funding_collateral.release_proceeds(&mint);
    require!(released == held, SettlementError::CustodyMismatch);
    let mut lot_closed = false;
    if let Some(e) = event.as_mut() {
        let overflow = || error!(VegaError::MathOverflow);
        let t = &mut e.totals;
        t.loan_repaid = t
            .loan_repaid
            .checked_add(applied.loan)
            .ok_or_else(overflow)?;
        t.sale_fees = t
            .sale_fees
            .checked_add(applied.auction_fee)
            .ok_or_else(overflow)?;
        e.sale.loan_locked = 0;
        e.sale.auction_fee_locked = 0;
        // What the line no longer owes is not due any more.
        e.sale.loan_due = e.sale.loan_due.min(debt_after);
        if lot {
            lot_closed = close_if_done(a, e, &mint, rate, caller_bump)?;
        }
    }
    if shrank {
        let len = FundingCollateral::space(a.funding_collateral.balances.len())?;
        shrink_exact(
            &a.funding_collateral.to_account_info(),
            &a.owner.to_account_info(),
            len,
        )?;
    }
    if let Some(mut e) = event {
        e.last_progress_ts = Clock::get()?.unix_timestamp;
        store_event(&event_ai, &e)?;
    }
    a.cash.bump_health_seq()?;
    emit!(LockedProceedsApplied {
        trader_account: trader,
        mint,
        loan_repaid: applied.loan,
        auction_fee_paid: applied.auction_fee,
        released: applied.released,
        lot_closed,
    });
    Ok(())
}

/// No account appears twice (`Dependencies`), except the owner, the lot's
/// and the line record's rent payers and the signer: each only receives
/// lamports or signs, so one wallet may fill several of these roles. Every
/// other account is also bound by its own seeds or by `check_repay_accounts`;
/// this makes the rule explicit before anything is read for writing.
fn require_distinct_apply(a: &ApplyLockedProceeds) -> Result<()> {
    let wallets = [
        a.owner.key(),
        a.lot_rent_payer.key(),
        a.record_rent_payer.key(),
        a.signer.key(),
    ];
    let bound = [
        a.vega_state.key(),
        a.pool.key(),
        a.trader_account.key(),
        a.cash.key(),
        a.funding_collateral.key(),
        a.event.key(),
        a.collateral_lot.key(),
        a.settlement_vault.key(),
        a.settlement_mint.key(),
        a.vault_ledger.key(),
        a.vault_authority.key(),
        a.token_program.key(),
        a.liquidity_caller.key(),
        a.liquidity_program.key(),
        a.liquidity_config.key(),
        a.debt_pool.key(),
        a.pool_vault.key(),
        a.pull.key(),
        a.borrow_record.key(),
        a.rate.settlement_rate.key(),
        a.rate.staking_vault.key(),
    ];
    for (i, k) in bound.iter().enumerate() {
        require!(
            !bound[..i].contains(k) && !wallets.contains(k),
            crate::clearing_core::ClearingError::Dependencies
        );
    }
    Ok(())
}

/// Repays the locked loan part (at most what the line owes and cash
/// allows) and pays the locked auction fee, booking each. Returns what was
/// paid and released, and what the line owes after.
#[inline(never)]
fn pay_locked<'info>(
    a: &mut ApplyLockedProceeds<'info>,
    loan_locked: u64,
    fee_locked: u64,
    rate: u64,
    vault_authority_bump: u8,
    caller_bump: u8,
) -> Result<(Applied, u64)> {
    let settlement_mint = a.vega_state.settlement_mint;
    let repay = RepayAccounts {
        program: &a.liquidity_program,
        caller: &a.liquidity_caller,
        config: &a.liquidity_config,
        debt_pool: &a.debt_pool,
        pool_vault: &a.pool_vault,
        pull: &a.pull,
        record: &a.borrow_record,
        rent_payer: &a.record_rent_payer,
        trader_account: a.trader_account.as_ref().as_ref(),
        vega_settlement_vault: &a.settlement_vault,
        settlement_mint: &a.settlement_mint,
        token_program: &a.token_program,
        vault_authority: &a.vault_authority,
    };
    let line = check_repay_accounts(&repay, &settlement_mint)?;
    // The locked proceeds are share atoms of the trader's own bucket, held
    // one per USD atom of the debt-pool dues they repay (the pool's unit
    // until it converts at the rate). A USD loss beside them is absorbed at
    // the rate first, so the repayment never turns the bucket into a loss.
    crate::instructions::liquidation::rate_paths::normalise_bucket(&mut a.cash, &mut a.pool, rate)?;
    let repayable = repay_amount(loan_locked, a.cash.bucket().par()?, a.cash.carry, line.debt)?;
    let loan = loan_locked.min(repayable);
    let mut debt_after = line.debt;
    if loan > 0 {
        let repaid = repay_line(
            &repay,
            &settlement_mint,
            line.caller_bump,
            vault_authority_bump,
            loan,
            line.debt,
            RepaySource::Liquidation,
        )?;
        book_repayment(&mut a.cash, &mut a.pool, &mut a.vault_ledger, loan)?;
        debt_after = repaid.debt_after;
        if !debt_margin::line_marks_debt(repaid.debt_after, repaid.reserved_after) {
            a.funding_collateral.has_debt = false;
            emit!(DebtMarkerCleared {
                pool: a.cash.pool,
                trader_account: a.cash.trader_account,
                record_closed: false,
            });
        }
    }
    let fee_cap = repay_amount(fee_locked, a.cash.bucket().par()?, a.cash.carry, u64::MAX)?;
    let applied = split_locked(loan_locked, fee_locked, loan, fee_cap)?;
    if applied.auction_fee > 0 {
        let lot_cpi = LotCpi {
            program: &a.liquidity_program,
            config: &a.liquidity_config,
            caller: &a.liquidity_caller,
            caller_bump,
        };
        pay_auction_fee(
            &repay.auction_fee_accounts(),
            &lot_cpi,
            applied.auction_fee,
            vault_authority_bump,
        )?;
        book_repayment(
            &mut a.cash,
            &mut a.pool,
            &mut a.vault_ledger,
            applied.auction_fee,
        )?;
    }
    Ok((applied, debt_after))
}

/// Closes the lot and takes it off the event when it is done; unsold units
/// go back to the trader's free collateral. Returns whether it closed.
#[inline(never)]
fn close_if_done<'info>(
    a: &mut ApplyLockedProceeds<'info>,
    event: &mut crate::state::LiquidationEvent,
    mint: &Pubkey,
    rate: u64,
    caller_bump: u8,
) -> Result<bool> {
    let trader = a.trader_account.key();
    let lot = load_lot(&a.collateral_lot, &trader, mint)?
        .ok_or_else(|| error!(LiquidationError::LotAccountMismatch))?;
    let loss = uncovered_loss_atoms(a.cash.bucket().view(rate)?, a.cash.carry)?;
    // The debt the dues compare with: what the line owes after the repayment
    // (`loan_due` was capped by it).
    let debt = event.sale.loan_due;
    if !liquidation_lot_done(&lot, loss, &event.sale, debt) {
        return Ok(false);
    }
    let rest = lot
        .remaining()
        .map_err(|_| error!(VegaError::MathOverflow))?;
    if rest > 0 {
        a.funding_collateral.unlock_from_lot(mint, rest)?;
    }
    LotCpi {
        program: &a.liquidity_program,
        config: &a.liquidity_config,
        caller: &a.liquidity_caller,
        caller_bump,
    }
    .close(
        &a.collateral_lot,
        &a.lot_rent_payer,
        lot.lot_id,
        LotCloseReason::Completed,
        false,
    )?;
    end_event_lot(event, &a.collateral_lot.key());
    Ok(true)
}

#[cfg(test)]
mod tests;
