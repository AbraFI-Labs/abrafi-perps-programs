//! Booked native quote withdrawals; pending funding is read-only health, not cash.
//! Only cash is withdrawable: an unpaid pending gain is not cash and does not
//! count toward withdrawal health, and cash held back for a repayment due from
//! a collateral sale (`FundingCollateralBalance::proceeds_locked`, summed over
//! the trader's entries) is not withdrawable either. While
//! `ProtocolConfig.collateral_margin` is on, non-USDaf collateral counts
//! toward the cross initial-margin check after the withdrawal of a trader
//! with an open position, but it never backs the solvency floor, which keeps
//! every remaining positive cash balance backed by custody.
use crate::constants::{
    FUNDING_PORTFOLIO_SEED, TRADER_SEED, VAULT_AUTHORITY_SEED, VAULT_LEDGER_SEED, VEGA_STATE_SEED,
};
use crate::{
    clearing::BASE_SCALE,
    math::clearing_funding::FundingCashState,
    state::funding::FundingPortfolio,
    instructions::settlement::clearing_funding_isolated as compartments,
    instructions::admin::clearing_funding_state::*,
    clearing_core::{checked, ClearingError},
    instructions::collateral::collateral_value::{balance_values, read_quotes, require_collateral_list, withdrawal_collateral},
    instructions::settlement::funded_health::{initial_margin_health, MarketReads, validate_funded},
    instructions::debt::debt_margin,
    // The `__client_accounts_*` / `__cpi_client_accounts_*` modules Anchor
    // generates for the nested `rate` group must be in scope here.
    instructions::settlement::rate_accounts::{
        RateRead, SettlementRateAccounts, SettlementRateAccountsBumps,
        __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
    },
    math::share_ledger::{self, Bucket},
    errors::{CollateralAuctionError, CollateralError, VegaError},
    spl,
    state::*,
};
use anchor_lang::prelude::*;

/// The withdrawal accounts of the public pooled withdrawal. The USDaf
/// collateral registry entry stands in place of the legacy collateral config.
#[derive(Accounts)]
pub struct PooledWithdrawFundingQuote<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// The settlement (USDaf) registry entry; withdrawals are allowed in every status.
    #[account(
        seeds = [COLLATERAL_ASSET_SEED, vega_state.key().as_ref(), quote_mint.key().as_ref()],
        bump,
    )]
    pub collateral_asset: Box<Account<'info, CollateralAsset>>,
    #[account(
        mut,
        seeds = [VAULT_LEDGER_SEED, quote_mint.key().as_ref()],
        bump,
    )]
    pub vault_ledger: Box<Account<'info, VaultLedger>>,
    #[account(
        seeds = [TRADER_SEED, owner.key().as_ref(), &trader_account.account_index.to_le_bytes()],
        bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        mut,
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), quote_mint.key().as_ref(), &pool.epoch.to_le_bytes()],
        bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// CHECK: the settlement entry's mint, checked by admission.
    pub quote_mint: AccountInfo<'info>,
    /// CHECK: the program's token authority PDA, bound by its seeds; it
    /// holds no data and signs the transfer out of the pool vault.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: AccountInfo<'info>,
    /// CHECK: exact pool-bound classic quote custody checked below.
    #[account(mut)]
    pub vault_token_account: AccountInfo<'info>,
    /// CHECK: initialized classic quote destination owned by original signer.
    #[account(mut)]
    pub trader_token_account: AccountInfo<'info>,
    /// CHECK: the settlement entry's token program (registry entries are classic SPL Token only).
    #[account(
        address = collateral_asset.token_program @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: AccountInfo<'info>,
    pub owner: Signer<'info>,
    #[account(
        seeds = [FUNDING_PORTFOLIO_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump,
    )]
    pub portfolio: Box<Account<'info, FundingPortfolio>>,
}

/// The public withdrawal: the shared withdrawal accounts plus the pool's
/// settlement ledger, which the solvency floor reads, and the withdrawer's
/// settlement account, whose recorded loss is refreshed before the floor is
/// applied.
#[derive(Accounts)]
pub struct WithdrawFundingQuoteBound<'info> {
    pub withdrawal: PooledWithdrawFundingQuote<'info>,
    /// Canonical address and binding checked by `require_bound` (9107), as for
    /// the settlement account.
    #[account(mut)]
    pub settlement_ledger: Box<Account<'info, crate::state::FundingSettlementLedger>>,
    #[account(mut)]
    pub settlement: Box<Account<'info, crate::state::FundingSettlement>>,
    /// The withdrawer's non-USDaf collateral list, which counts toward the
    /// cross margin left after the withdrawal.
    #[account(
        seeds = [FUNDING_COLLATERAL_SEED, withdrawal.pool.key().as_ref(), withdrawal.trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    /// Holds the collateral-margin switch.
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, withdrawal.vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    /// The settlement rate (read-only): needs a Valid reading unless the
    /// account is flat and owes nothing (`no_rate_needed`).
    pub rate: SettlementRateAccounts<'info>,
    /// CHECK: the instructions sysvar, by address; read only through the
    /// checked loaders (`kyt_approval::require_approval`).
    #[account(address = anchor_lang::solana_program::sysvar::instructions::ID)]
    pub instructions_sysvar: UncheckedAccount<'info>,
    /// CHECK: the owner wallet's Vega compliance record address,
    /// derived and read by `require_unrestricted`.
    pub restriction: UncheckedAccount<'info>,
}

/// How a withdrawal values the trader's shares: `value` is the rate for
/// health and the view (`None`: the account is flat and owes nothing, so
/// nothing is valued), `floor` the rate the solvency floor converts the
/// pool's USD claims at (the Valid rate, the Alarm read, or the anchor when
/// Broken: those claims are carry and stale-loss residue only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WithdrawalRate {
    pub value: Option<u64>,
    pub floor: u64,
}

/// A withdrawal needs no rate when the account has no
/// position, no debt marker, no USD loss, no queued pending gain or recorded
/// loss and nothing locked: there is nothing to value but its own shares.
pub(crate) fn no_rate_needed(
    portfolio: &FundingPortfolio,
    cash: &crate::state::funding::FundingCash,
    settlement: &crate::state::FundingSettlement,
    list: &FundingCollateral,
) -> bool {
    portfolio.state.position_count == 0
        && !list.has_debt
        && cash.usd_cash == 0
        && settlement.slot_count == 0
        && settlement.overflow == 0
        && settlement.overflow_fee == 0
        && settlement.recorded_loss == 0
        && list
            .balances
            .iter()
            .all(|b| b.locked_in_lot == 0 && b.proceeds_locked == 0 && b.fee_locked == 0)
}

/// The withdrawal's rate: a Valid reading; otherwise, only in the no-rate
/// case, none (Alarm: `SettlementRateAlarm`, Broken:
/// `SettlementRateUnavailable` when the rate is needed).
pub(crate) fn withdrawal_rate(read: &RateRead, no_rate: bool) -> Result<WithdrawalRate> {
    match read.valid() {
        Ok(r) => Ok(WithdrawalRate {
            value: Some(r),
            floor: r,
        }),
        Err(e) if !no_rate => Err(e),
        Err(_) => Ok(WithdrawalRate {
            value: None,
            floor: read.any().unwrap_or(read.anchor),
        }),
    }
}

#[inline(never)]
fn admission(
    a: &PooledWithdrawFundingQuote,
    b: &PooledWithdrawFundingQuoteBumps,
    epoch: u64,
    remaining: &[AccountInfo],
) -> Result<()> {
    supported_root(&a.vega_state)?;
    let root = a.vega_state.key();
    let mint = a.quote_mint.key();
    require!(
        a.vega_state.bump == b.vega_state
            && a.collateral_asset.bump == b.collateral_asset
            && a.vault_ledger.bump == b.vault_ledger
            && a.trader_account.bump == b.trader_account
            && a.pool.bump == b.pool
            && a.cash.bump == b.cash
            && a.portfolio.state.bump == b.portfolio
            && mint == a.vega_state.settlement_mint
            && a.vault_ledger.vega_state == root
            && a.vault_ledger.mint == mint
            && a.vault_ledger.vault_authority == a.vault_authority.key()
            && a.trader_account.vega_state == root
            && a.trader_account.owner == a.owner.key()
            && a.pool.vega_state == root
            && a.pool.quote_mint == mint
            && a.pool.vault_ledger == a.vault_ledger.key()
            && a.pool.vault_token_account == a.vault_token_account.key()
            && a.pool.vault_token_account != Pubkey::default()
            && a.cash.pool == a.pool.key()
            && a.cash.trader_account == a.trader_account.key()
            && a.portfolio.state.pool == a.pool.key()
            && a.portfolio.state.trader_account == a.trader_account.key(),
        ClearingError::Binding
    );
    require!(
        a.pool.version == crate::state::funding::CASH_POOL_VERSION
            && a.cash.version == crate::state::funding::FUNDING_CASH_VERSION
            && (a.portfolio.version == 2 || a.portfolio.version == 3)
            && a.pool.units == 1
            && a.cash.units == 1
            && a.portfolio.units == 1
            && a.pool.epoch == epoch
            && a.cash.epoch == epoch
            && a.portfolio.epoch == epoch
            && a.pool.to_account_info().data_len() == crate::state::funding::CashPool::LEN
            && a.cash.to_account_info().data_len() == crate::state::funding::FundingCash::LEN
            && a.portfolio.to_account_info().data_len() == crate::state::funding::FundingPortfolio::LEN
            && a.cash.carry.unsigned_abs() < BASE_SCALE as u128,
        ClearingError::Binding
    );
    require!(
        a.vault_ledger.total_locked == 0
            && a.vault_ledger.total_claimed == a.vault_ledger.total_deposited,
        FundingAdmissionError::Obligations
    );
    // All fixed and dependency identities must be distinct, even shared oracles.
    let fixed = a.to_account_infos();
    let mut keys = Vec::with_capacity(fixed.len() + remaining.len());
    for (key, executable) in fixed
        .iter()
        .map(|ai| (ai.key(), ai.executable))
        .chain(remaining.iter().map(|ai| (ai.key(), ai.executable)))
    {
        require!(!keys.contains(&key), ClearingError::Dependencies);
        keys.push(key);
        if key != a.token_program.key() {
            require!(!executable, ClearingError::Binding);
        }
    }
    for ai in [
        &a.quote_mint,
        &a.vault_token_account,
        &a.trader_token_account,
    ] {
        spl::require_token_account_owned_by(ai, a.token_program.key)?;
    }
    crate::instructions::collateral::collateral_custody::require_settlement_asset(
        &a.collateral_asset,
        root,
        a.vega_state.settlement_mint,
        a.pool.vault_token_account,
        &a.quote_mint,
        &a.token_program,
        false,
    )
}

#[inline(never)]
fn token_balance(ai: &AccountInfo, mint: Pubkey, authority: Pubkey) -> Result<u64> {
    let data = ai.try_borrow_data()?;
    require!(data.len() == 165 && data[108] == 1, ClearingError::Binding);
    require!(
        spl::token_account_mint(&data)? == mint,
        VegaError::TokenMintMismatch
    );
    require!(
        spl::token_account_owner(&data)? == authority,
        VegaError::VaultAuthorityMismatch
    );
    spl::token_account_amount(&data)
}

/// No replacement/synchronization: every CROSS and isolated leg requires IM.
/// Remaining accounts: the compartment companion (version-3 portfolio), one
/// (PerpMarket, oracle, FundingMarket) triple per position sorted by market,
/// then one (CollateralAsset, oracle) pair per held collateral mint when
/// collateral counts (`withdrawal_collateral`), none otherwise, then, while
/// the withdrawer's line record is needed (`debt_margin::line_required`: the
/// debt marker is set, or recognition is on and collateral counts here),
/// vega-liquidity's config, debt pool and the withdrawer's borrow record
/// (`debt_margin::read_debts`). The reservation is pool money, never the
/// trader's cash, so it is never withdrawable; it only caps how much of the
/// collateral counts.
#[inline(never)]
fn withdrawal_health(
    a: &PooledWithdrawFundingQuote,
    remaining: &[AccountInfo],
    cash: i128,
    collateral: &[FundingCollateralBalance],
    (has_debt, recognition): (bool, u8),
) -> Result<()> {
    let p = &a.portfolio;
    let offset = if p.version == 3 { 1 } else { 0 };
    // Validate before using the count for any slice/index.
    crate::clearing_core::validate_portfolio(&p.state)?;
    let markets_end = offset + 3 * usize::from(p.state.position_count);
    require!(remaining.len() >= markets_end, ClearingError::Dependencies);
    let companion = if offset == 1 {
        compartments::load(&remaining[0], p, p.key(), false)?
    } else {
        validate_funded(p)?;
        None
    };
    let now = Clock::get()?.unix_timestamp;
    let mints: Vec<Pubkey> = collateral.iter().map(|b| b.mint).collect();
    let tail = &remaining[markets_end..];
    let split = mints.len().checked_mul(2).ok_or(error!(VegaError::MathOverflow))?;
    require!(tail.len() >= split, CollateralError::CollateralSetIncomplete);
    let (pairs, debt_accounts) = tail.split_at(split);
    let quotes = read_quotes(a.vega_state.key(), &mints, pairs, now)?;
    let values = balance_values(&quotes, collateral, None)?;
    // Without a required record any trailing account is refused (9218).
    let [line] = debt_margin::read_debts(
        &a.vega_state.settlement_mint,
        [(
            a.trader_account.key(),
            debt_margin::line_required(has_debt, !collateral.is_empty(), recognition),
        )],
        recognition,
        debt_accounts,
        now,
    )?;
    initial_margin_health(
        a.vega_state.key(),
        a.pool.key(),
        p,
        FundingCashState { cash_numerator: cash, remainder: a.cash.carry },
        companion.as_deref(),
        &remaining[offset..markets_end],
        &values,
        &line,
        true,
        MarketReads::ReadOnly,
        now,
    )
}

// Owner-signed USDaf withdrawal from booked cash only, refused while paused. Initial margin
// (debt included) must hold afterwards; the trader's recorded loss is refreshed, the pool's
// solvency floor checked, and the vault must drop by exactly the amount sent.
pub fn withdraw_funding_quote<'info>(
    ctx: Context<'_, '_, '_, 'info, WithdrawFundingQuoteBound<'info>>,
    epoch: u64,
    amount: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.withdrawal.vega_state.to_account_info())?;
    // The wallet's registry entry, then the compliance approval, before every
    // other check and any write (`KytAccounts::require`).
    let approval = {
        use crate::instructions::collateral::kyt_approval::*;
        let w = &ctx.accounts.withdrawal;
        KytAccounts {
            config: &ctx.accounts.config,
            instructions_sysvar: &ctx.accounts.instructions_sysvar,
            restriction: &ctx.accounts.restriction,
        }
        .require(
            &ApprovalRequest {
                action: KytAction::WithdrawQuote,
                owner: w.owner.key(),
                mint: w.vega_state.settlement_mint,
                amount,
                token_account: w.trader_token_account.key(),
            },
            Clock::get()?.unix_timestamp,
        )?
    };
    // Refused while the account is held for liquidation or locked in an
    // event: the action would bump `health_seq` (or add risk).
    ctx.accounts.withdrawal.cash.require_not_held(Clock::get()?.unix_timestamp)?;
    // A liquidation fee still owed is paid before anything is withdrawn.
    ctx.accounts.withdrawal.cash.require_no_fee_owed()?;
    let a = ctx.accounts;
    let (pool, pool_epoch) = (a.withdrawal.pool.key(), a.withdrawal.pool.epoch);
    // The epoch argument is checked against the pool by the shared admission.
    a.settlement_ledger.require_bound(a.settlement_ledger.key(), pool, pool_epoch)?;
    a.settlement.require_bound(a.settlement.key(), pool, pool_epoch, a.withdrawal.trader_account.key())?;
    require_collateral_list(&a.funding_collateral, pool, pool_epoch, a.withdrawal.trader_account.key())?;
    let own = [
        a.settlement_ledger.key(),
        a.settlement.key(),
        a.funding_collateral.key(),
        a.config.key(),
        a.instructions_sysvar.key(),
        a.restriction.key(),
    ];
    require!(
        ctx.remaining_accounts.iter().all(|x| !own.contains(x.key)),
        ClearingError::Dependencies
    );
    let mut settlement = (**a.settlement).clone();
    let mut ledger = (**a.settlement_ledger).clone();
    let collateral = withdrawal_collateral(a.config.collateral_margin, &a.withdrawal.portfolio, &a.funding_collateral);
    let line = (a.funding_collateral.has_debt, a.config.collateral_recognition);
    let proceeds_locked = a.funding_collateral.proceeds_locked_total()?;
    let no_rate = no_rate_needed(&a.withdrawal.portfolio, &a.withdrawal.cash, &settlement, &a.funding_collateral);
    withdraw_core(&mut a.withdrawal, &ctx.bumps.withdrawal, epoch, amount, ctx.remaining_accounts, Some((&mut settlement, &mut ledger)), &collateral, line, proceeds_locked, (&a.rate, no_rate))?;
    **a.settlement = settlement;
    **a.settlement_ledger = ledger;
    // Can worsen health: any health snapshot taken before it is void.
    a.withdrawal.cash.bump_health_seq()?;
    approval.emit_used(a.withdrawal.trader_account.key())
}

/// The withdrawer's uncovered loss from the committed cash, portfolio and (for a
/// version-3 portfolio, the first remaining account) compartment companion.
#[inline(never)]
fn own_loss(
    a: &PooledWithdrawFundingQuote,
    remaining: &[AccountInfo],
    bucket: &Bucket,
    rate: Option<u64>,
) -> Result<u128> {
    let p = &a.portfolio;
    let carry = if p.version == 3 {
        let ai = remaining.first().ok_or_else(|| error!(ClearingError::Dependencies))?;
        compartments::load_read(ai, p, p.key())?
    } else {
        None
    };
    crate::state::trader_loss(
        share_ledger::loss_view(bucket, rate)?,
        a.cash.carry,
        p,
        carry.as_ref().map(|c| &c.isolated_carry),
        None,
    )
}

#[inline(never)]
fn withdraw_core(
    a: &mut PooledWithdrawFundingQuote,
    bumps: &PooledWithdrawFundingQuoteBumps,
    epoch: u64,
    amount: u64,
    remaining: &[AccountInfo],
    settlement: Option<(&mut crate::state::FundingSettlement, &mut crate::state::FundingSettlementLedger)>,
    collateral: &[FundingCollateralBalance],
    line: (bool, u8),
    proceeds_locked: u64,
    (rate_accounts, no_rate): (&SettlementRateAccounts, bool),
) -> Result<()> {
    admission(a, bumps, epoch, remaining)?;
    require!(amount > 0, VegaError::ZeroAmount);
    // Read after the withdrawal's own checks, so their refusals keep their order.
    let read = rate_accounts.read(&a.vega_state.key())?;
    let rate = withdrawal_rate(&read, no_rate)?;
    // The atoms sent are the shares debited, one for one, with no rounding.
    let delta = checked(i128::from(amount).checked_mul(BASE_SCALE))?;
    // With a rate, a USD loss beside shares (what a deposit leaves while the
    // rate is Broken) is absorbed first, so only the shares left after the
    // loss, and above any locked proceeds, can leave.
    let (before, normalised) = match rate.value {
        Some(r) => a.cash.bucket().normalise(r)?,
        None => (a.cash.bucket().check()?, share_ledger::Normalised::default()),
    };
    let next = before.debit_shares(delta)?;
    // What is left, valued at the rate (rounded down), still covers the
    // account's carry, as the cash claim did before shares.
    let value = share_ledger::loss_view(&next, rate.value)?;
    require!(
        checked(
            value
                .checked_mul(BASE_SCALE)
                .and_then(|v| v.checked_add(a.cash.carry))
        )? >= 0,
        ClearingError::Health
    );
    // Shares held for a sale's repayment stay.
    let held = checked(i128::from(proceeds_locked).checked_mul(BASE_SCALE))?;
    let free = checked(before.shares.checked_sub(held))?.max(0);
    require!(free >= delta, CollateralAuctionError::CollateralLocked);
    withdrawal_health(a, remaining, value, collateral, line)?;
    // The pool as the write below leaves it: the debit and the
    // withdrawer's own normalisation, which `reconcile_loss` already takes
    // out of `pending_loss_total`.
    let totals_after = a.pool.totals_with_bucket(&a.cash, next)?;
    let source = token_balance(
        &a.vault_token_account,
        a.quote_mint.key(),
        a.vault_authority.key(),
    )?;
    let destination = token_balance(&a.trader_token_account, a.quote_mint.key(), a.owner.key())?;
    require!(source >= amount, ClearingError::Health);
    require!(source - amount >= a.vega_state.total_fees_collected, ClearingError::Health);
    destination
        .checked_add(amount)
        .ok_or(error!(VegaError::MathOverflow))?;
    let deposited = a
        .vault_ledger
        .total_deposited
        .checked_sub(amount)
        .ok_or(error!(ClearingError::Health))?;
    let claimed = a
        .vault_ledger
        .total_claimed
        .checked_sub(amount)
        .ok_or(error!(ClearingError::Health))?;
    require!(deposited >= a.vega_state.total_fees_collected, ClearingError::Health);
    let floored = settlement.is_some();
    if let Some((s, l)) = settlement {
        // The mirror never exceeds the tokens actually held.
        require!(source >= a.vault_ledger.total_deposited, crate::errors::SettlementError::CustodyMismatch);
        // The withdrawer's own recorded loss is brought up to date first, so
        // the floor decides on the true value even when a path that ignores
        // the ledger left it stale. A withdrawal never makes the withdrawer's
        // cash negative, so the refreshed value holds after it too.
        s.reconcile_loss(l, own_loss(a, remaining, &before, rate.value)?)?;
        crate::state::require_solvency_floor(
            deposited,
            a.vega_state.total_fees_collected,
            totals_after,
            l.pending_loss_total,
            rate.floor,
        )?;
    }
    spl::spl_transfer_signed(
        &a.token_program,
        &a.vault_token_account,
        &a.trader_token_account,
        &a.vault_authority,
        amount,
        bumps.vault_authority,
    )?;
    if floored {
        let after = token_balance(&a.vault_token_account, a.quote_mint.key(), a.vault_authority.key())?;
        require!(after == source - amount, crate::errors::SettlementError::CustodyMismatch);
    }
    a.cash.set_bucket(&mut a.pool, next)?;
    a.vault_ledger.total_deposited = deposited;
    a.vault_ledger.total_claimed = claimed;
    let usd_value = match rate.value {
        Some(r) => share_ledger::shares_value(delta.unsigned_abs(), r)?,
        None => 0,
    };
    emit!(crate::events::QuoteWithdrawn {
        pool: a.pool.key(),
        trader_account: a.trader_account.key(),
        amount,
        shares: delta.unsigned_abs(),
        usd_value,
        shares_debited: normalised.shares_debited,
        loss_cleared: normalised.usd_cleared,
        rate: rate.value.unwrap_or(0),
        rate_state: read.state_code(),
    });
    Ok(())
}

#[cfg(test)]
mod tests;
