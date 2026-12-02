//! Pays the head of a pool's pending-gain queue from free sUSDaf shares.
//!
//! First in, first out is enforced here, not trusted to the caller: only the
//! account holding the ledger's head ticket can be paid, and the cursor moves
//! on only when that ticket is fully paid. Payment is internal bookkeeping
//! into the trader's cross shares, after the entry's fee part, which is booked
//! to the fee reserve (`total_fees_collected`, whole share atoms) and sent on
//! to the fee wallet in the same instruction; the trader's part leaves the
//! vault only on withdrawal. The queue is USD; it is paid at the instruction's
//! settlement rate (`share_ledger::fee_payable`, `gain_shares`), which must be
//! Valid: a payout at a rate below the guard's floor could pay out at a wrong
//! rate (`SettlementRateAlarm`; Broken is `SettlementRateUnavailable`). When
//! the ticket leaves, the holder's overflow, if any, joins the back of the
//! queue with a fresh ticket. A holder who owes a loss is paid the same way,
//! from free shares (the payment then covers the loss at the rate); the head
//! is netted against that loss without free shares only while
//! `policy::NET_LOSS_AGAINST_OWN_GAIN` is on.
use crate::constants::{FUNDING_PORTFOLIO_SEED, VAULT_LEDGER_SEED, VEGA_STATE_SEED};
use crate::{
    clearing_core::ClearingError,
    errors::{SettlementError, VegaError},
    events::PendingGainClaimed,
    instructions::admin::clearing_funding_state::{FUNDING_CASH_SEED, CASH_POOL_SEED},
    instructions::settlement::clearing_funding_isolated as compartments,
    instructions::settlement::fee_wallet::{
        send_booked_fees, FeeKeys, FeeWalletAccounts, FeeWalletAccountsBumps,
        __client_accounts_fee_wallet_accounts, __cpi_client_accounts_fee_wallet_accounts,
    },
    instructions::settlement::policy::NET_LOSS_AGAINST_OWN_GAIN,
    instructions::settlement::rate_accounts::{
        SettlementRateAccounts, SettlementRateAccountsBumps,
        __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
    },
    math::share_ledger::{self, Bucket, PoolTotals},
    state::{
        exact_debt,
        funding::{CashPool, FundingCash, FundingPortfolio},
        trader_loss, FundingSettlement, FundingSettlementLedger, HeadPaid, PayInto, ProtocolConfig,
        VaultLedger, VegaState, PROTOCOL_CONFIG_SEED,
    },
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct ClaimPendingGain<'info> {
    /// Writable: a paid fee part is added to `total_fees_collected`.
    #[account(
        mut,
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
        constraint = config.settler != Pubkey::default()
            && settler.key() == config.settler
            @ SettlementError::UnauthorizedSubmitter,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    #[account(
        mut,
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    /// Canonical address and binding checked by `require_bound` (9107), as for
    /// the settlement, cash, portfolio and compartment accounts below.
    #[account(mut)]
    pub settlement_ledger: Box<Account<'info, FundingSettlementLedger>>,
    #[account(mut)]
    pub settlement: Box<Account<'info, FundingSettlement>>,
    #[account(mut)]
    pub cash: Box<Account<'info, FundingCash>>,
    /// The head holder's positions, for the loss of their isolated compartments.
    pub portfolio: Box<Account<'info, FundingPortfolio>>,
    /// CHECK: the portfolio's compartment carry companion, checked by
    /// `compartments::load` (an empty system account for a version-2 portfolio).
    pub compartment: UncheckedAccount<'info>,
    /// Writable: a paid fee part leaves the vault for the fee wallet.
    #[account(
        mut,
        seeds = [VAULT_LEDGER_SEED, vega_state.settlement_mint.as_ref()],
        bump,
    )]
    pub vault_ledger: Box<Account<'info, VaultLedger>>,
    pub settler: Signer<'info>,
    /// The pool vault, the fee wallet, the vault authority and SPL Token.
    pub fees: FeeWalletAccounts<'info>,
    /// The sUSDaf settlement rate (`SettlementRate`, the staking vault, the
    /// sUSDaf mint), read-only; a Valid reading is required.
    pub rate: SettlementRateAccounts<'info>,
}

/// The trader's cash, portfolio and compartment companion belong to `pool` and
/// `trader`, at their canonical addresses; returns the compartment carry.
#[inline(never)]
pub(crate) fn bind_trader_state(
    pool: Pubkey,
    epoch: u64,
    trader: Pubkey,
    cash: &Account<FundingCash>,
    portfolio: &Account<FundingPortfolio>,
    compartment: &AccountInfo,
) -> Result<Option<Box<crate::state::funding::FundingCompartmentCarry>>> {
    let pda = |seeds: &[&[u8]]| Pubkey::create_program_address(seeds, &crate::ID).ok();
    require!(
        cash.version == crate::state::funding::FUNDING_CASH_VERSION
            && cash.units == 1
            && cash.epoch == epoch
            && cash.pool == pool
            && cash.trader_account == trader
            && cash.carry.unsigned_abs() < crate::clearing::BASE_SCALE as u128
            && pda(&[
                FUNDING_CASH_SEED,
                pool.as_ref(),
                trader.as_ref(),
                &[cash.bump]
            ]) == Some(cash.key())
            && (portfolio.version == 2 || portfolio.version == 3)
            && portfolio.units == 1
            && portfolio.epoch == epoch
            && portfolio.state.pool == pool
            && portfolio.state.trader_account == trader
            && portfolio.to_account_info().data_len()
                == crate::state::funding::FundingPortfolio::LEN
            && pda(&[
                FUNDING_PORTFOLIO_SEED,
                pool.as_ref(),
                trader.as_ref(),
                &[portfolio.state.bump]
            ]) == Some(portfolio.key()),
        SettlementError::SettlementBinding
    );
    compartments::load_read(compartment, portfolio, portfolio.key())
        .map_err(|_| error!(SettlementError::SettlementBinding))
}

/// The claim's netting step: with `net` on, nets the loss the head holder
/// owes (exact, carry included, rounded up) against the head's trader part
/// with no free USDaf, moving it into `cash` and the pool `aggregate`; the
/// fee part is never netted, it is owed to the fee reserve. Off, nets
/// nothing. Returns the netted amount. Taking the switch as an argument keeps
/// both settings testable.
pub(crate) fn net_head_loss(
    net: bool,
    settlement: &mut FundingSettlement,
    ledger: &mut FundingSettlementLedger,
    cash: &mut i128,
    carry: i128,
    aggregate: &mut i128,
) -> Result<u128> {
    if !net {
        return Ok(0);
    }
    let overflow = || error!(VegaError::MathOverflow);
    let netted = settlement.net_head(ledger, crate::state::exact_debt(*cash, carry)?)?;
    let n = i128::try_from(netted).map_err(|_| overflow())?;
    *cash = cash.checked_add(n).ok_or_else(overflow)?;
    *aggregate = aggregate.checked_add(n).ok_or_else(overflow)?;
    Ok(netted)
}

/// Settler only; refused under the global pause. The soft pause does not
/// apply: paying an owed gain adds no risk, and reductions settle under it too.
/// The head holder's recorded loss is recomputed first, from their committed
/// cash and compartments, so free USDaf is measured against current claims.
pub fn claim_pending_gain(ctx: Context<ClaimPendingGain>, epoch: u64) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    require!(!a.vega_state.global_pause, VegaError::Paused);
    let root = a.vega_state.key();
    let pool = a.pool.key();
    require!(
        a.vega_state.bump == ctx.bumps.vega_state
            && a.pool.bump == ctx.bumps.pool
            && a.vault_ledger.bump == ctx.bumps.vault_ledger
            && a.pool.version == crate::state::funding::CASH_POOL_VERSION
            && a.pool.units == 1
            && a.pool.epoch == epoch
            && a.pool.vega_state == root
            && a.pool.quote_mint == a.vega_state.settlement_mint
            && a.pool.vault_ledger == a.vault_ledger.key()
            && a.vault_ledger.vega_state == root
            && a.vault_ledger.mint == a.pool.quote_mint
            && a.vault_ledger.total_locked == 0
            && a.vault_ledger.total_claimed == a.vault_ledger.total_deposited,
        ClearingError::Binding
    );
    a.fees.bind(&a.config, &a.pool, &a.vault_ledger)?;
    let fees_before = a.vega_state.total_fees_collected;
    let trader = a.settlement.trader_account;
    a.settlement
        .require_bound(a.settlement.key(), pool, epoch, trader)?;
    a.settlement_ledger
        .require_bound(a.settlement_ledger.key(), pool, epoch)?;
    let companion = bind_trader_state(pool, epoch, trader, &a.cash, &a.portfolio, &a.compartment)?;
    let carry = companion.as_ref().map(|c| &c.isolated_carry);
    let rate = a.rate.read(&root)?.valid()?;
    let mut settlement = (**a.settlement).clone();
    let mut ledger = (**a.settlement_ledger).clone();
    let ticket = ledger.head_ticket;
    let (trader_part, fee_part) = settlement
        .head(&ledger)
        .ok_or_else(|| error!(SettlementError::NotQueueHead))?;
    let overflow = || error!(VegaError::MathOverflow);
    let stored = a.cash.bucket();
    let claim = claim_at_rate(
        &mut settlement,
        &mut ledger,
        ClaimInputs {
            stored,
            carry: a.cash.carry,
            compartment_loss: trader_loss(0, 0, &a.portfolio, carry, None)?,
            pool: a.pool.totals(),
            deposited: a.vault_ledger.total_deposited,
            fees: a.vega_state.total_fees_collected,
            rate,
        },
    )?;
    let head = trader_part.checked_add(fee_part).ok_or_else(overflow)?;
    let trader_paid = claim.paid.trader()?;
    let cleared = claim
        .netted
        .checked_add(claim.paid.fee.usd)
        .and_then(|v| v.checked_add(trader_paid))
        .ok_or_else(overflow)?;
    emit!(PendingGainClaimed {
        pool,
        trader_account: settlement.trader_account,
        ticket,
        paid: cleared,
        remaining: head.checked_sub(cleared).ok_or_else(overflow)?,
        head_ticket: ledger.head_ticket,
        fee_paid: claim.paid.fee.usd,
        rate,
        fee_atoms: claim.paid.fee.atoms,
        paid_shares: claim.paid.cross.credit,
        loss_shares: claim.loss_shares,
    });
    a.vega_state.total_fees_collected = claim.fees;
    // A claim only raises the trader's value: a credit to any health
    // snapshot, never a `health_seq` bump (queued gains count nothing in
    // health). Valued at the rate, rounded down on both sides.
    let credited = claim
        .bucket
        .view(rate)?
        .checked_sub(stored.view(rate)?)
        .ok_or_else(overflow)?;
    if credited > 0 {
        a.cash.add_quote_credit(credited.unsigned_abs())?;
    }
    a.cash.store_bucket(claim.bucket)?;
    a.pool.store_totals(claim.totals)?;
    a.settlement.set_inner(settlement);
    a.settlement_ledger.set_inner(ledger);
    send_booked_fees(
        &a.fees,
        ctx.bumps.fees.vault_authority,
        &FeeKeys {
            fee_wallet: a.config.fee_wallet,
            root: a.vega_state.key(),
            config: a.config.key(),
            pool: a.pool.key(),
        },
        &mut a.vega_state,
        &mut a.vault_ledger,
        fees_before,
    )?;
    Ok(())
}

/// What a claim reads besides the queue.
pub(crate) struct ClaimInputs {
    /// The holder's cross bucket as stored (shares beside a USD loss are
    /// accepted: a deposit leaves that while the rate is Broken).
    pub(crate) stored: Bucket,
    pub(crate) carry: i128,
    /// The uncovered loss of the holder's isolated compartments (USD).
    pub(crate) compartment_loss: u128,
    /// The pool's aggregates as stored.
    pub(crate) pool: PoolTotals,
    /// Custody mirror and fee reserve (share atoms).
    pub(crate) deposited: u64,
    pub(crate) fees: u64,
    pub(crate) rate: u64,
}

/// What a claim writes.
#[derive(Debug)]
pub(crate) struct ClaimOutcome {
    pub(crate) bucket: Bucket,
    pub(crate) totals: PoolTotals,
    pub(crate) fees: u64,
    pub(crate) paid: HeadPaid,
    pub(crate) netted: u128,
    /// Shares the holder's USD loss took (before and after the payment).
    pub(crate) loss_shares: u128,
}

/// The claim's money path at `rate`, on copies of the queue:
/// 1. the holder's bucket is normalised (a USD loss beside shares is
///    absorbed, rounding against the holder);
/// 2. the netting step (only under the netting policy);
/// 3. the recorded loss is recomputed, so the free shares are measured
///    against current claims;
/// 4. the head is paid from the free shares (`FundingSettlement::pay_head`):
///    the fee part's whole atoms to the reserve, the trader part as shares;
/// 5. the shares paid absorb the holder's remaining USD loss, if any, and
///    the recorded loss is recomputed again.
///
/// Refuses `NoFreeUsdaf` when the head is not empty and nothing was
/// cleared, and `SolvencyFloor` when the reserve would pass the mirror.
pub(crate) fn claim_at_rate(
    settlement: &mut FundingSettlement,
    ledger: &mut FundingSettlementLedger,
    i: ClaimInputs,
) -> Result<ClaimOutcome> {
    let overflow = || error!(VegaError::MathOverflow);
    let ticket = ledger.head_ticket;
    let (trader_part, fee_part) = settlement
        .head(ledger)
        .ok_or_else(|| error!(SettlementError::NotQueueHead))?;
    let (bucket, first) = i.stored.normalise(i.rate)?;
    // The netting step works on the USD loss; what it nets is a credit.
    let mut usd = bucket.usd;
    let mut ignored = 0i128;
    let netted = net_head_loss(
        NET_LOSS_AGAINST_OWN_GAIN,
        settlement,
        ledger,
        &mut usd,
        i.carry,
        &mut ignored,
    )?;
    let netted_usd = usd.checked_sub(bucket.usd).ok_or_else(overflow)?;
    let (bucket, second) = bucket.apply(netted_usd, i.rate)?;
    let loss = |b: &Bucket| -> Result<u128> {
        exact_debt(share_ledger::loss_view(b, None)?, i.carry)?
            .checked_add(i.compartment_loss)
            .ok_or_else(overflow)
    };
    settlement.reconcile_loss(ledger, loss(&bucket)?)?;
    let totals = |b: &Bucket| -> Result<PoolTotals> {
        Ok(PoolTotals {
            shares: i
                .pool
                .shares
                .checked_add(b.shares.checked_sub(i.stored.shares).ok_or_else(overflow)?)
                .ok_or_else(overflow)?,
            usd: i
                .pool
                .usd
                .checked_add(b.usd.checked_sub(i.stored.usd).ok_or_else(overflow)?)
                .ok_or_else(overflow)?,
            carry: i.pool.carry,
        })
    };
    let paid = if ledger.head_ticket == ticket {
        let free = share_ledger::free_shares(
            i.deposited,
            i.fees,
            totals(&bucket)?,
            ledger.pending_loss_total,
            ledger.open_residual,
            i.rate,
        )?;
        settlement.pay_head(ledger, free, i.rate, PayInto::Shares)?
    } else {
        HeadPaid::default()
    };
    let head = trader_part.checked_add(fee_part).ok_or_else(overflow)?;
    require!(
        head == 0 || netted != 0 || paid.fee.usd != 0 || paid.trader()? != 0,
        SettlementError::NoFreeUsdaf
    );
    let fees = i.fees.checked_add(paid.fee.atoms).ok_or_else(overflow)?;
    require!(fees <= i.deposited, SettlementError::SolvencyFloor);
    let credited = i128::try_from(paid.cross.credit).map_err(|_| overflow())?;
    let (bucket, third) = bucket.credit_shares(credited)?.normalise(i.rate)?;
    settlement.reconcile_loss(ledger, loss(&bucket)?)?;
    let totals = totals(&bucket)?;
    require!(
        totals.shares >= 0,
        crate::errors::SettlementRateError::UnsplitBalance
    );
    Ok(ClaimOutcome {
        bucket,
        totals,
        fees,
        paid,
        netted,
        loss_shares: first
            .shares_debited
            .checked_add(second.shares_debited)
            .and_then(|v| v.checked_add(third.shares_debited))
            .ok_or_else(overflow)?,
    })
}

#[cfg(test)]
mod tests;
