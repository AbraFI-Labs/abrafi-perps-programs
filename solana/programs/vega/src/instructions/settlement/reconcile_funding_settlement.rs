//! Brings a domain-2 trader's recorded uncovered loss, and so the pool's
//! pending-loss total, back in line with the trader's committed cash and
//! compartments.
//!
//! Paths that change cash without the settlement ledger leave the recorded
//! loss stale until the trader is next settled. Free USDaf is measured
//! against that total, so a
//! keeper bundles this instruction for every affected trader into the same
//! transaction. It moves no tokens and needs no signer; calling it twice
//! changes nothing.
//!
//! It also converts a bucket a deposit left split while the rate was Broken
//! (shares beside a USD loss), at a Valid reading of the settlement rate
//! group only: the bucket is normalised (`rate_paths::normalise_bucket`:
//! the loss takes `min(shares, ceil(L / R))` shares, rounded against the
//! trader, the pool's aggregates follow), so the shares that pay the loss
//! become free for the winners' claims without waiting for the loser's next
//! converting instruction, and the trader's `health_seq` advances (the
//! rounding is against the trader, so an earlier health snapshot no longer
//! holds). Nothing converts in Alarm, while Broken or before the rate
//! account is created, under the global pause, or while the account is held
//! before or locked in a liquidation event (the event's own steps convert
//! with the event snapshot rebased); then the loss is recomputed as without
//! a rate: a split bucket counts its whole USD loss.
use crate::constants::VEGA_STATE_SEED;
use crate::{
    errors::SettlementError,
    events::FundingSettlementReconciled,
    instructions::admin::clearing_funding_state::{
        bind_settlement, store_owned, FUNDING_CASH_SEED, CASH_POOL_SEED,
    },
    instructions::liquidation::rate_paths::normalise_bucket,
    instructions::settlement::rate_accounts::{
        SettlementRateAccounts, SettlementRateAccountsBumps, RATE_BROKEN,
        __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
    },
    math::share_ledger::{self, Normalised},
    state::{
        funding::{FundingCash, CashPool},
        trader_loss, VegaState,
    },
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct ReconcileFundingSettlement<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// Bound in the handler, as are the accounts below (9107 on any mismatch).
    /// Writable: a split bucket's normalisation moves the pool's aggregates.
    #[account(mut)]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(mut)]
    pub cash: Box<Account<'info, FundingCash>>,
    /// CHECK: the trader's funding portfolio, bound in `bind_settlement`.
    pub portfolio: UncheckedAccount<'info>,
    /// CHECK: the portfolio's compartment carry companion.
    pub compartment: UncheckedAccount<'info>,
    /// CHECK: the trader's settlement account, bound by `require_bound`.
    #[account(mut)]
    pub settlement: UncheckedAccount<'info>,
    /// CHECK: the pool's settlement ledger, bound by `require_bound`.
    #[account(mut)]
    pub settlement_ledger: UncheckedAccount<'info>,
    /// The sUSDaf settlement rate (`rate_accounts`): the root's canonical
    /// rate account (its address not yet created reads as no reading), the
    /// bound staking vault and sUSDaf mint. Read only.
    pub rate: SettlementRateAccounts<'info>,
}

// Needs no signer and is idempotent: normalises a split bucket at a Valid reading (outside a
// pause, hold or event), recomputes the trader's uncovered loss from committed cash and
// compartments, replaces the trader's recorded loss with it, and moves the pool's pending-loss
// total by the difference.
pub fn reconcile_funding_settlement(ctx: Context<ReconcileFundingSettlement>) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    let root = a.vega_state.key();
    let mint = a.vega_state.settlement_mint;
    let pool = a.pool.key();
    let epoch = a.pool.epoch;
    let trader = a.cash.trader_account;
    let pda = |seeds: &[&[u8]]| Pubkey::create_program_address(seeds, &crate::ID).ok();
    require!(
        a.pool.version == crate::state::funding::CASH_POOL_VERSION
            && a.pool.units == 1
            && a.pool.vega_state == root
            && a.pool.quote_mint == mint
            && pda(&[
                CASH_POOL_SEED,
                root.as_ref(),
                mint.as_ref(),
                &epoch.to_le_bytes(),
                &[a.pool.bump]
            ]) == Some(pool)
            && a.cash.version == crate::state::funding::FUNDING_CASH_VERSION
            && a.cash.units == 1
            && a.cash.epoch == epoch
            && a.cash.pool == pool
            && pda(&[
                FUNDING_CASH_SEED,
                pool.as_ref(),
                trader.as_ref(),
                &[a.cash.bump]
            ]) == Some(a.cash.key()),
        SettlementError::SettlementBinding
    );
    let mut bound = bind_settlement(
        pool,
        epoch,
        trader,
        &a.portfolio,
        &a.compartment,
        &a.settlement,
        &a.settlement_ledger,
    )?;
    let old = bound.settlement.recorded_loss;
    // The rate account is checked (canonical, or its address not created
    // yet) before the staking accounts are read; refused accounts are errors.
    let (valid, rate_state) = match a.rate.check_unread(&root)? {
        None => (None, RATE_BROKEN),
        Some(_) => {
            let read = a.rate.read(&root)?;
            (read.valid().ok(), read.state_code())
        }
    };
    // Only at a Valid reading, and only for an account no pause, hold or
    // event freezes, does the reconcile convert (the deposit still does in
    // Alarm). In Alarm the read may be a passing dip a conversion would lock in
    // against the trader; an event's snapshot values the shares it saw, so
    // only its own steps may convert (`normalise_into_snapshot`). Otherwise
    // a bucket holding shares beside a USD loss counts its whole USD loss:
    // netting the shares at par would free them for claims before they are
    // converted, and below par they are worth less than the loss.
    let now = Clock::get()?.unix_timestamp;
    let frozen = a.vega_state.global_pause || a.cash.held_or_locked(now);
    let rate = valid.filter(|_| !frozen);
    let normalised = match rate {
        Some(r) => {
            let before = (a.cash.shares, a.cash.usd_cash, a.cash.carry);
            let n = normalise_bucket(&mut a.cash, &mut a.pool, r)?;
            if (a.cash.shares, a.cash.usd_cash, a.cash.carry) != before {
                a.cash.bump_health_seq()?;
            }
            n
        }
        None => Normalised::default(),
    };
    let new = trader_loss(
        share_ledger::loss_view(&a.cash.bucket(), rate)?,
        a.cash.carry,
        &bound.portfolio,
        bound.carry.as_ref().map(|c| &c.isolated_carry),
        None,
    )?;
    bound.settlement.reconcile_loss(&mut bound.ledger, new)?;
    store_owned(&a.settlement, &*bound.settlement)?;
    store_owned(&a.settlement_ledger, &*bound.ledger)?;
    emit!(FundingSettlementReconciled {
        pool,
        trader_account: trader,
        old_loss: old,
        new_loss: new,
        pending_loss_total: bound.ledger.pending_loss_total,
        shares_debited: normalised.shares_debited,
        loss_cleared: normalised.usd_cleared,
        rate: rate.unwrap_or(0),
        rate_state,
    });
    Ok(())
}
