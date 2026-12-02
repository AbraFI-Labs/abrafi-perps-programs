//! `apply_liquidation_insurance`: the insurance fund pays a liquidation
//! event's trading loss that the trader's cash, credit line and collateral
//! left unpaid, within the event's budget. The liquidation key signs.
//!
//! In order: the trader's own queued gain is applied first (it cancels the
//! trader's claim against its own loss and moves no pool cash, as the event
//! cover does); then the fund pays the pending USD loss `L` in
//! `ceil(L / R)` whole sUSDaf share atoms at the settlement rate, at most
//! the event's unspent budget and the fund's balance (both share atoms).
//! The payment moves from the insurance vault to Vega's vault, signed by
//! the fund's authority PDA, measured on both sides. The custody mirror
//! rises by the atoms; the trader's USD loss falls by exactly `L` (by the
//! atoms' value rounded down when capped), so the sub-atom excess stays
//! free in the pool and no share is credited to the trader. The fund's
//! ledger falls by the atoms (`balance_tracked`, `open_budget_total`) and
//! records them (`paid_total`); the event records the atoms (`spent`,
//! `insurance_paid_shares`) and the USD (`insurance_paid`). The rate is the
//! guarded one, or the read in Alarm; a Broken reading refuses
//! (`SettlementRateUnavailable`).
//!
//! It pays only the trading loss: never the line's principal, interest or
//! reservation fee, nor any liquidation fee. With nothing to pay and no own
//! gain to apply it is refused (`NothingToInsure`), so a no-op never counts
//! as progress.
//!
//! Neither the payment nor the applied gain reads the event's snapshot:
//! both only raise health, so they are recorded as a quote credit
//! (`FundingCash::quote_credit_total`), which every snapshot reader adds.
//! The event snapshot is then rebased at this step's rate on the shares
//! held after it, so each share stays valued once. A snapshot past its
//! hour never stops insurance. The soft pause is not
//! read; the global pause, a disabled policy and the policy's `insurance`
//! pause bit stop it.
//!
//! Checks, in order: the account constraints (canonical root, config,
//! pool, policy, fund, trader, cash, the pool's USDaf vault, the fund's
//! vault and authority, the USDaf mint, the classic SPL Token program);
//! funding domain; the liquidation key (`NotLiquidationKey`); the global
//! pause (`Paused`); pool, config, policy, fund and trader bound
//! (`Binding`); policy enabled (`PolicyDisabled`); the `insurance` pause bit
//! clear (`StagePaused`); the trader's open event (`EventMismatch`) at the
//! Insurance stage (`WrongStage`); no position left open in a market the
//! escape released (`ReleasedPositionOpen`); the fund enabled (`InsuranceDisabled`, a
//! guard: it cannot be disabled while the policy is enabled); the rate
//! accounts read (`RateSourceInvalid` 9220; Broken or absent
//! `SettlementRateUnavailable` 8000); the
//! settlement account, ledger, portfolio and companion bound
//! (`bind_settlement`); something to pay or apply (`NothingToInsure`); the
//! fund's vault not frozen (`InsuranceVaultFrozen`: fails closed, the event
//! waits at Insurance until the mint's freeze authority thaws it).
//!
//! Collateral recovered for the event (`recovered_value`) backs the loss
//! first: the fund pays only the part it does not back
//! (`unbacked_loss_units`), so no loss is covered both by the fund
//! and by recovered units.
//!
//! Once that backing was released (`release_recovered_backing`), every
//! payment also raises the event's held claim (`insurance_owed`), so a
//! later sale of any of the held units pays the fund back first, up to
//! everything it paid on the event. The held claim is then the one
//! remaining account (writable, `recovery_claims`); before a release there
//! is none (`HeldClaimMismatch` otherwise).
//!
//! Settlement rate: the `rate` accounts (`settlement_rate`, the staking
//! vault, the sUSDaf mint) come after the fixed accounts. The step runs at
//! the protective reading: the guarded rate when Valid, the (lower) read in
//! Alarm; while Broken it refuses with `SettlementRateUnavailable` (8000)
//! and writes nothing. A refused rate account is `RateSourceInvalid` (9220),
//! an absent one 8000.
use crate::constants::{
    FUNDING_CASH_SEED, CASH_POOL_SEED, INSURANCE_FUND_AUTHORITY_SEED, INSURANCE_FUND_SEED,
    LIQUIDATION_POLICY_SEED, PROTOCOL_CONFIG_SEED, TRADER_SEED, VAULT_AUTHORITY_SEED,
    VAULT_LEDGER_SEED, VEGA_STATE_SEED,
};
use crate::instructions::liquidation::recovery_claims::{load_held_claim, store_held_claim};
use crate::{
    clearing_core::ClearingError,
    errors::{LiquidationError, VegaError},
    events::LiquidationInsurancePaid,
    instructions::admin::clearing_funding_state::{bind_settlement, store_owned},
    instructions::collateral::collateral_custody::token_amount,
    instructions::debt::cover_pending_loss::net_own_gain,
    instructions::debt::debt_margin::atoms_to_cash,
    instructions::liquidation::event_steps::{
        load_event, released_leg_open, store_event,
    },
    instructions::liquidation::health_snapshot::require_cash,
    math::clearing_funding::FundingCashState,
    spl,
    state::{
        config::{ProtocolConfig, PROTOCOL_CONFIG_VERSION},
        funding::{CashPool, FundingCash},
        parse_mint, trader_loss, InsuranceFund, LiquidationPolicy, LiquidationStage, TraderAccount,
        VaultLedger, VegaState, PAUSE_INSURANCE,
    },
};
use crate::instructions::liquidation::rate_paths::{
    credit_usd_from_custody, pending_loss_atoms, usd_state, write_usd,
};
// The `__client_accounts_*` / `__cpi_client_accounts_*` modules Anchor
// generates for the nested `rate` group must be in scope here.
use crate::instructions::settlement::rate_accounts::{
    SettlementRateAccounts, SettlementRateAccountsBumps, __client_accounts_settlement_rate_accounts,
    __cpi_client_accounts_settlement_rate_accounts,
};
use crate::math::liquidation_shares::{pay_due, DuePayment};
use anchor_lang::prelude::*;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct ApplyLiquidationInsurance<'info> {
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
    /// Writable: the payment and the applied gain raise its aggregate cash.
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
    #[account(
        mut,
        seeds = [INSURANCE_FUND_SEED, pool.key().as_ref()],
        bump = fund.bump,
    )]
    pub fund: Box<Account<'info, InsuranceFund>>,
    #[account(
        seeds = [TRADER_SEED, trader_account.owner.as_ref(), &trader_account.account_index.to_le_bytes()],
        bump = trader_account.bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// CHECK: the trader's funding portfolio, bound by `bind_settlement`.
    pub portfolio: UncheckedAccount<'info>,
    /// CHECK: the portfolio's compartment carry companion, bound by
    /// `bind_settlement`.
    pub compartment: UncheckedAccount<'info>,
    /// CHECK: the trader's settlement account (its queued own gain, its
    /// recorded loss), bound by `bind_settlement`.
    #[account(mut)]
    pub settlement: UncheckedAccount<'info>,
    /// CHECK: the pool's settlement ledger, bound by `bind_settlement`.
    #[account(mut)]
    pub settlement_ledger: UncheckedAccount<'info>,
    /// CHECK: the trader's open event, loaded and bound to the lock in the
    /// handler (`EventMismatch` otherwise).
    #[account(mut)]
    pub event: UncheckedAccount<'info>,
    /// The USDaf custody mirror; the payment enters it.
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
    /// by the measured transfer.
    #[account(
        mut,
        address = pool.vault_token_account @ ClearingError::Binding,
    )]
    pub vault_token_account: UncheckedAccount<'info>,
    /// CHECK: Vega's token authority PDA, the owner of its USDaf vault.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: UncheckedAccount<'info>,
    /// CHECK: the insurance fund's vault; mint and owner checked by the
    /// measured transfer.
    #[account(
        mut,
        address = fund.vault @ ClearingError::Binding,
    )]
    pub fund_vault: UncheckedAccount<'info>,
    /// CHECK: data-less PDA that owns the fund's vault and signs the payment.
    #[account(
        seeds = [INSURANCE_FUND_AUTHORITY_SEED, pool.key().as_ref()],
        bump = fund.authority_bump,
    )]
    pub fund_authority: UncheckedAccount<'info>,
    /// CHECK: the root's USDaf mint (also the fund's).
    #[account(
        address = vega_state.settlement_mint @ VegaError::TokenMintMismatch,
        constraint = fund.mint == settlement_mint.key() @ VegaError::TokenMintMismatch,
    )]
    pub settlement_mint: UncheckedAccount<'info>,
    /// CHECK: classic SPL Token only (both vaults are created under it).
    #[account(
        address = spl::SPL_TOKEN_PROGRAM_ID @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,
    /// The liquidation key.
    pub signer: Signer<'info>,
    /// The settlement rate the payment converts at.
    pub rate: SettlementRateAccounts<'info>,
}

/// What the fund pays for an unbacked loss of `loss` (USD, cash units) at
/// `rate`: `ceil(loss / R)` whole share atoms, at most the event's unspent
/// budget and the fund's balance (both share atoms). Paid in full, the
/// trader's bucket absorbs exactly the loss and the sub-atom excess (at
/// most one atom: the one rounding in the trader's favour's place, so a
/// sub-atom loss never strands the event) stays free in the pool; capped,
/// the atoms clear their value rounded down.
pub(crate) fn insurance_pay(
    loss: u128,
    budget: u64,
    spent: u64,
    balance: u64,
    rate: u64,
) -> Result<DuePayment> {
    let left = budget.checked_sub(spent).ok_or_else(overflow)?;
    pay_due(loss, left.min(balance), rate)
}

/// The unbacked part of the live loss, cash units: the bucket's loss at
/// `rate` (whole cash units; a sub-unit negative carry beside it is cleared
/// with it, `clear_settled_carry`, rather than paid as one more unit that
/// would normalise into a share) less what the event's recovered
/// collateral backs (USD atoms).
pub(crate) fn unbacked_loss_units(cash: &FundingCash, recovered_value: u64, rate: u64) -> Result<u128> {
    let scale = crate::clearing::BASE_SCALE.unsigned_abs();
    let loss = cash.bucket().view(rate)?.min(0).unsigned_abs();
    let backed = u128::from(recovered_value)
        .checked_mul(scale)
        .ok_or_else(overflow)?;
    Ok(loss - loss.min(backed))
}

/// Moves `amount` USDaf atoms from the insurance vault to Vega's USDaf
/// vault, signed by the fund's authority PDA; both balances must move by
/// exactly `amount` (`InvalidTokenAccount`).
fn transfer_payment(a: &ApplyLiquidationInsurance, amount: u64) -> Result<()> {
    // A frozen vault cannot pay: refused with its own code, so the keeper
    // sees why the event waits at Insurance (the mint's freeze authority
    // must thaw it).
    require!(
        !token_frozen(&a.fund_vault.try_borrow_data()?),
        LiquidationError::InsuranceVaultFrozen
    );
    let program = a.token_program.key();
    let mint = a.settlement_mint.key();
    let (decimals, _) = parse_mint(&a.settlement_mint.try_borrow_data()?)?;
    let fund_vault = a.fund_vault.to_account_info();
    let vault = a.vault_token_account.to_account_info();
    let fund_before = token_amount(&fund_vault, &program, mint, a.fund_authority.key())?;
    let vault_before = token_amount(&vault, &program, mint, a.vault_authority.key())?;
    let pool = a.pool.key();
    let seeds: &[&[u8]] = &[
        INSURANCE_FUND_AUTHORITY_SEED,
        pool.as_ref(),
        &[a.fund.authority_bump],
    ];
    spl::transfer_checked_signed_by(
        &a.token_program.to_account_info(),
        &fund_vault,
        &a.settlement_mint.to_account_info(),
        &vault,
        &a.fund_authority.to_account_info(),
        amount,
        decimals,
        seeds,
    )?;
    let fund_after = token_amount(&fund_vault, &program, mint, a.fund_authority.key())?;
    let vault_after = token_amount(&vault, &program, mint, a.vault_authority.key())?;
    require!(
        fund_before.checked_sub(fund_after) == Some(amount)
            && vault_after.checked_sub(vault_before) == Some(amount),
        VegaError::InvalidTokenAccount
    );
    Ok(())
}

/// Byte of an SPL token account's state (0 uninitialized, 1 initialized,
/// 2 frozen).
const TOKEN_STATE_OFFSET: usize = 108;
const TOKEN_STATE_FROZEN: u8 = 2;

/// Whether a classic SPL token account's data says it is frozen.
pub(crate) fn token_frozen(data: &[u8]) -> bool {
    data.get(TOKEN_STATE_OFFSET) == Some(&TOKEN_STATE_FROZEN)
}

pub fn apply_liquidation_insurance<'info>(
    ctx: Context<'_, '_, '_, 'info, ApplyLiquidationInsurance<'info>>,
    epoch: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let remaining = ctx.remaining_accounts;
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
            && a.fund.pool == pool
            && a.trader_account.vega_state == root,
        ClearingError::Binding
    );
    require_cash(&a.cash, &pool, epoch, &trader)?;
    require!(a.policy.enabled, LiquidationError::PolicyDisabled);
    require!(
        a.policy.pause_bits & PAUSE_INSURANCE == 0,
        LiquidationError::StagePaused
    );
    let event_ai = a.event.to_account_info();
    let mut event = load_event(&event_ai, &trader, &pool, &a.cash)?;
    require!(
        event.stage == LiquidationStage::Insurance,
        LiquidationError::WrongStage
    );
    // The trader's own open leg in a released market may still cover part
    // of the loss: the fund waits until it is closed or the event ends.
    require!(
        !released_leg_open(&event),
        crate::errors::LiquidationRecoveryError::ReleasedPositionOpen
    );
    require!(a.fund.enabled, LiquidationError::InsuranceDisabled);
    // Alarm runs at the (lower) read; Broken waits (`SettlementRateUnavailable`).
    let read = a.rate.read(&root)?;
    let rate = read.protective()?;
    let held_claim = load_held_claim(remaining, &event, &trader, &pool)?;
    let mut bound = bind_settlement(
        pool,
        epoch,
        trader,
        &a.portfolio,
        &a.compartment,
        &a.settlement,
        &a.settlement_ledger,
    )?;

    // The trader's own queued gain first, as the event cover applies it.
    // USD on USD: the netting works on the bucket's value at the rate and
    // the change is written back normalised (the pool's aggregates follow
    // through `set_bucket`, so the netting's own aggregate copy is unused).
    let had_loss = crate::instructions::liquidation::rate_paths::live_cash_exact(&a.cash, rate)? < 0;
    let mut cash: FundingCashState = usd_state(&a.cash, rate)?;
    // The whole cash units owed; a sub-unit carry beside them is cleared
    // as dust after the credits (`clear_settled_carry`), never netted as one
    // more unit that would normalise into a share.
    let owed = cash.cash_numerator.min(0).unsigned_abs();
    let mut unused_aggregate = 0i128;
    let netted = net_own_gain(
        true,
        &mut bound.settlement,
        &mut bound.ledger,
        &mut cash,
        &mut unused_aggregate,
        owed,
    )?;
    write_usd(&mut a.cash, &mut a.pool, cash.cash_numerator, rate)?;

    // Collateral recovered for the event backs the loss first: insurance
    // pays only what it does not, so no loss is covered twice.
    let pay = insurance_pay(
        unbacked_loss_units(&a.cash, event.recovered_value, rate)?,
        event.budget,
        event.spent,
        a.fund.balance_tracked,
        rate,
    )?;
    // A loss of only a sub-unit carry (no USD left to pay) is cleared as
    // dust below: that is progress too.
    let dust_only = a.cash.usd_cash >= 0 && a.cash.carry < 0 && had_loss;
    require!(
        netted > 0 || pay.atoms > 0 || dust_only,
        LiquidationError::NothingToInsure
    );
    // The USD the fund paid, whole atoms rounded up (in the fund's favour):
    // what the event records and a held claim owes back.
    let paid_usd = u64::try_from(pay.usd.div_ceil(atoms_to_cash(1)?)).map_err(|_| overflow())?;
    if pay.atoms > 0 {
        a.fund.debit_payment(pay.atoms)?;
        transfer_payment(a, pay.atoms)?;
        // The atoms enter the custody mirror; the trader's USD loss falls by
        // the USD they cleared, never more (the excess is free pool shares).
        credit_usd_from_custody(
            &mut a.cash,
            &mut a.pool,
            &mut a.vault_ledger,
            pay.atoms,
            pay.usd,
            rate,
        )?;
    }
    // The loss cleared in full: its sub-unit carry with it.
    crate::instructions::liquidation::rate_paths::clear_settled_carry(&mut a.cash, &mut a.pool, had_loss)?;
    // Both only raise health: a credit every snapshot reader adds.
    let credit = netted.checked_add(pay.usd).ok_or_else(overflow)?;
    a.cash.add_quote_credit(credit)?;
    let carry = bound.carry.as_ref().map(|c| &c.isolated_carry);
    let loss_after = trader_loss(
        a.cash.bucket().view(rate)?,
        a.cash.carry,
        &bound.portfolio,
        carry,
        None,
    )?;
    bound.settlement.reconcile_loss(&mut bound.ledger, loss_after)?;
    store_owned(&a.settlement, &*bound.settlement)?;
    store_owned(&a.settlement_ledger, &*bound.ledger)?;

    let applied = u64::try_from(netted / atoms_to_cash(1)?).map_err(|_| overflow())?;
    // After a release every payment is owed back out of the held units.
    let released_insured = event.toward_released_claims(paid_usd);
    if let Some((claim_ai, mut claim)) = held_claim {
        event.totals.released_insured = event
            .totals
            .released_insured
            .checked_add(released_insured)
            .ok_or_else(overflow)?;
        claim.add_insurance(released_insured)?;
        store_held_claim(claim_ai, &claim)?;
    }
    event.spent = event.spent.checked_add(pay.atoms).ok_or_else(overflow)?;
    event.totals.insurance_paid = event.totals.insurance_paid.checked_add(paid_usd).ok_or_else(overflow)?;
    event.totals.insurance_paid_shares = event
        .totals
        .insurance_paid_shares
        .checked_add(pay.atoms)
        .ok_or_else(overflow)?;
    event.totals.own_gain_applied = event.totals.own_gain_applied.checked_add(applied).ok_or_else(overflow)?;
    let now = Clock::get()?.unix_timestamp;
    // The credits enter the snapshot through its counters (USD); its shares
    // are valued at this step's rate from here on.
    event.snapshot.rebase_rate(rate)?;
    event.snapshot.shares_at = a.cash.shares;
    event.last_progress_ts = now;
    store_event(&event_ai, &event)?;
    emit!(LiquidationInsurancePaid {
        trader_account: trader,
        event_seq: event.event_seq,
        paid: pay.atoms,
        own_gain_applied: applied,
        pending_loss_after: pending_loss_atoms(&a.cash, rate)?,
        budget_left: event.budget.checked_sub(event.spent).ok_or_else(overflow)?,
        fund_balance: a.fund.balance_tracked,
        released_insured,
        paid_usd,
        rate,
        rate_state: read.state_code(),
    });
    Ok(())
}

#[cfg(test)]
mod tests;
