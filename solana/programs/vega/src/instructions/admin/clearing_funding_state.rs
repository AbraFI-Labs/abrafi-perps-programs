//! The funding domain's state paths: the funding crank (`publish_funding_interval`),
//! the cash and portfolio constructors and the sUSDaf deposits. Funded fills live
//! in clearing_funding_fill and withdrawals in clearing_funding_withdrawal.
use crate::constants::{
    FUNDING_PORTFOLIO_SEED, PERP_MARKET_SEED, TRADER_SEED, VAULT_AUTHORITY_SEED, VAULT_LEDGER_SEED,
    VEGA_STATE_SEED,
};
use crate::state::funding::{FundingCash, FundingMarket, CashPool};
use crate::{
    errors::VegaError,
    state::{PerpMarket, VegaState},
};
use anchor_lang::prelude::*;

pub use crate::constants::FUNDING_MARKET_SEED;
pub use crate::constants::CASH_POOL_SEED;
#[error_code(offset = 7800)]
pub enum FundingAdmissionError {
    #[msg("Invalid funding domain, units, epoch or binding")]
    Binding,
    #[msg("Funding interval must be current, contiguous and unreplayed")]
    Interval,
    #[msg("Unsupported funding tracer obligations")]
    Obligations,
}

#[derive(Accounts)]
pub struct PublishFundingInterval<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [PERP_MARKET_SEED, &perp_market.market_index.to_le_bytes()],
        bump,
    )]
    pub perp_market: Box<Account<'info, PerpMarket>>,
    /// Writable: every publication advances `funding_publications`, which
    /// invalidates a health snapshot taken before it.
    #[account(
        mut,
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), pool.quote_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        mut,
        seeds = [FUNDING_MARKET_SEED, pool.key().as_ref(), perp_market.key().as_ref()],
        bump,
    )]
    pub funding_market: Box<Account<'info, FundingMarket>>,
    /// CHECK: the market's vega-oracle price feed; binding, owner, layout,
    /// time and confidence checked below.
    pub oracle: UncheckedAccount<'info>,
    pub authority: Signer<'info>,
}

/// The root is not paused, hard or soft.
pub(crate) fn supported_root(s: &VegaState) -> Result<()> {
    require!(!s.global_pause && !s.paused, VegaError::Paused);
    Ok(())
}

pub fn publish_funding_interval(
    ctx: Context<PublishFundingInterval>,
    epoch: u64,
    expected_sequence: u64,
    interval_end: i64,
    rate_millionths: i64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    crate::instructions::admin::clearing_funding_debt_domain_controls::g_roles(
        &ctx.accounts.to_account_infos(),
        Some(3),
    )?;
    require!(
        ctx.remaining_accounts.is_empty(),
        FundingAdmissionError::Binding
    );
    let a = ctx.accounts;
    // Only the global pause stops the crank. Every funding-index read
    // (snapshots, liquidation fills, ADL, reducing fills) needs an interval
    // closed within one period, and the soft pause stops no liquidation
    // stage, so it must not stop publication either.
    require!(!a.vega_state.global_pause, VegaError::Paused);
    // No fallback: while no ADL key has accepted, the crank stops.
    require!(
        a.vega_state.is_adl_signer(&a.authority.key()),
        VegaError::Unauthorized
    );
    let m = &a.perp_market;
    let p = &a.pool;
    let f = &mut a.funding_market;
    require!(
        a.vega_state.bump == ctx.bumps.vega_state
            && m.bump == ctx.bumps.perp_market
            && p.bump == ctx.bumps.pool
            && f.bump == ctx.bumps.funding_market
            && m.vega_state == a.vega_state.key()
            && p.vega_state == a.vega_state.key()
            && p.quote_mint == a.vega_state.settlement_mint
            && p.version == crate::state::funding::CASH_POOL_VERSION
            && p.units == 1
            && f.version == 2
            && f.units == 1
            && epoch == p.epoch
            && f.epoch == epoch
            && f.pool == p.key()
            && f.perp_market == m.key()
            && m.oracle == a.oracle.key(),
        FundingAdmissionError::Binding
    );
    require!(m.active, VegaError::MarketNotActive);
    crate::instructions::settlement::clearing_funding_fees::policy(
        &crate::instructions::settlement::clearing_funding_fees::FeeSchedule::ordinary(m),
    )?;
    require!(
        // Balanced domain2 fills preserve Q=0. Index-only publication does
        // not change exact aggregate custody; fresh observations serve health.
        m.base_reserves == 0
            && m.quote_reserves == 0
            && m.sqrt_k == 0
            && m.liquidation_fee_bps == 0
            && m.last_funding_rate == 0
            && m.last_funding_update == 0
            && m.cumulative_funding_long == 0
            && m.cumulative_funding_short == 0,
        FundingAdmissionError::Obligations
    );
    let now = Clock::get()?.unix_timestamp;
    let period = i64::from(m.funding_period_secs);
    // Same tolerances as every market price read: a stored 0 means the
    // program default, so a market listed with 0/0 can still be cranked.
    let staleness = crate::oracle::effective_max_staleness_secs(m.oracle_max_staleness_secs);
    let max_conf_bps = crate::oracle::effective_max_conf_bps(m.oracle_max_conf_bps);
    require!(
        period > 0
            && expected_sequence == f.sequence
            && f.interval_end.checked_add(period) == Some(interval_end)
            && interval_end <= now,
        FundingAdmissionError::Interval
    );
    require!(
        crate::oracle_feed::is_feed_account(&a.oracle),
        VegaError::InvalidOracle
    );
    // The interval closes at an index published at or after its end that is
    // still fresh now. A late crank is accepted, and missed intervals are
    // caught up one by one in order (contiguity above), because fills refuse
    // once the last closed interval is more than one period old: without a
    // late crank one missed window would halt the market for good. Each
    // catch-up interval uses the current index; the rate stays the keeper's.
    let price =
        crate::oracle_feed::read_index(&a.oracle.try_borrow_data()?, now, staleness, max_conf_bps)?;
    require!(
        price.publish_ts >= interval_end,
        FundingAdmissionError::Interval
    );
    let cap = crate::instructions::admin::clearing_funding_rate_cap::read(&m.to_account_info(), m)?
        .millionths;
    require!(
        (-cap..=cap).contains(&rate_millionths),
        FundingAdmissionError::Interval
    );
    let increment = i128::from(price.price)
        .checked_mul(i128::from(rate_millionths))
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let index = f
        .index_numerator
        .checked_add(increment)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let sequence = f
        .sequence
        .checked_add(1)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let publications = a
        .pool
        .funding_publications
        .checked_add(1)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let f = &mut a.funding_market;
    f.index_numerator = index;
    f.sequence = sequence;
    f.interval_end = interval_end;
    a.pool.funding_publications = publications;
    Ok(())
}

// Cash/carry belongs ONCE to a trader's cross compartment, never to a market.
// Opposing-sign cash/carry cannot be compared independently for health or payouts.
// A deposit credits sUSDaf shares to the cross cash only; isolated compartment
// cash and carry are read (for the loss it reconciles) and never credited here.
pub use crate::constants::FUNDING_CASH_SEED;
use crate::{
    clearing::BASE_SCALE, clearing_state::ClearingDepositError, errors::CollateralError,
    instructions::collateral::collateral_custody::require_settlement_asset,
    // The `__client_accounts_*` / `__cpi_client_accounts_*` modules Anchor
    // generates for the nested `rate` group must be in scope here.
    instructions::settlement::rate_accounts::{
        SettlementRateAccounts, SettlementRateAccountsBumps,
        __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
    },
    math::share_ledger,
    spl,
    state::*,
};

/// The deposit accounts of the public pooled deposit. The USDaf collateral
/// registry entry stands in place of the legacy collateral config.
#[derive(Accounts)]
pub struct PooledDepositFundingQuote<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// The settlement (USDaf) registry entry: status, caps, token program,
    /// precision and expected freeze authority of the quote.
    #[account(
        seeds = [COLLATERAL_ASSET_SEED, vega_state.key().as_ref(), quote_mint.key().as_ref()],
        bump,
    )]
    pub collateral_asset: Box<Account<'info, CollateralAsset>>,
    #[account(
        mut,
        seeds = [VAULT_LEDGER_SEED, quote_mint.key().as_ref()],
        bump,
        constraint = vault_ledger.vega_state == vega_state.key() @ ClearingDepositError::Binding,
        constraint = vault_ledger.mint == quote_mint.key() @ ClearingDepositError::Binding,
        constraint = vault_ledger.vault_authority == vault_authority.key() @ ClearingDepositError::Binding,
    )]
    pub vault_ledger: Box<Account<'info, VaultLedger>>,
    // Read-only on purpose: no native collateral claim is created or erased.
    #[account(
        seeds = [TRADER_SEED, owner.key().as_ref(), &trader_account.account_index.to_le_bytes()],
        bump,
        constraint = trader_account.owner == owner.key() @ ClearingDepositError::Binding,
        constraint = trader_account.vega_state == vega_state.key() @ ClearingDepositError::Binding,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        mut,
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), quote_mint.key().as_ref(), &pool.epoch.to_le_bytes()],
        bump,
        constraint = pool.vega_state == vega_state.key() @ ClearingDepositError::Binding,
        constraint = pool.quote_mint == quote_mint.key() @ ClearingDepositError::Binding,
        constraint = pool.vault_ledger == vault_ledger.key() @ ClearingDepositError::Binding,
        constraint = pool.vault_token_account == vault_token_account.key() @ ClearingDepositError::Binding,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump,
        constraint = cash.pool == pool.key() @ ClearingDepositError::Binding,
        constraint = cash.trader_account == trader_account.key() @ ClearingDepositError::Binding,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// CHECK: canonical key, supported program owner and initialized Mint layout checked below.
    #[account(address = vega_state.settlement_mint @ ClearingDepositError::CanonicalQuote)]
    pub quote_mint: AccountInfo<'info>,
    /// CHECK: canonical protocol vault authority PDA, no data required.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: AccountInfo<'info>,
    /// CHECK: bound pool address above; SPL owner, token mint and authority checked below.
    #[account(mut)]
    pub vault_token_account: AccountInfo<'info>,
    /// CHECK: SPL owner, token mint and owner signer checked below.
    #[account(mut)]
    pub trader_token_account: AccountInfo<'info>,
    /// CHECK: the settlement entry's token program (registry entries are classic SPL Token only).
    #[account(
        address = collateral_asset.token_program @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: AccountInfo<'info>,
    pub owner: Signer<'info>,
}

/// The public domain-2 deposit: the shared deposit accounts plus the trader's
/// portfolio, compartment companion and settlement account, the pool's
/// settlement ledger and the trader's collateral list (its debt marker). A
/// deposit can cover a pending loss, so the trader's recorded loss is
/// recomputed from the committed state and the pool ledger follows: the USDaf
/// it covers becomes free for the queue. A trader with debt-pool debt then
/// repays it from the rest of the deposit (`debt::deposit_repay`; the debt
/// accounts are the remaining accounts).
///
/// The four accounts are loaded in the handler, after the root's domain and
/// the deposit's own checks, so those refusals keep their order.
#[derive(Accounts)]
pub struct DepositFundingQuoteBound<'info> {
    pub deposit: PooledDepositFundingQuote<'info>,
    /// CHECK: the trader's funding portfolio, bound in `bind_settlement`.
    pub portfolio: UncheckedAccount<'info>,
    /// CHECK: the portfolio's compartment carry companion, checked by
    /// `compartments::load`.
    pub compartment: UncheckedAccount<'info>,
    /// CHECK: the trader's settlement account, bound by `require_bound`.
    #[account(mut)]
    pub settlement: UncheckedAccount<'info>,
    /// CHECK: the pool's settlement ledger, bound by `require_bound`.
    #[account(mut)]
    pub settlement_ledger: UncheckedAccount<'info>,
    /// CHECK: the trader's `FundingCollateral` (debt marker); canonical
    /// address and binding checked by `deposit_repay::plan_repay`.
    #[account(mut)]
    pub funding_collateral: UncheckedAccount<'info>,
    /// The settlement rate (read-only). A Broken reading still deposits: the
    /// shares are credited and nothing is converted.
    pub rate: SettlementRateAccounts<'info>,
    /// Holds the compliance attester whose approval the deposit needs.
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, deposit.vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    /// CHECK: the instructions sysvar, by address; read only through the
    /// checked loaders (`kyt_approval::require_approval`).
    #[account(address = anchor_lang::solana_program::sysvar::instructions::ID)]
    pub instructions_sysvar: UncheckedAccount<'info>,
    /// CHECK: the owner wallet's Vega compliance record address,
    /// derived and read by `require_unrestricted`.
    pub restriction: UncheckedAccount<'info>,
}

/// A Vega-owned account of type `T`, on the heap; any other owner or type is a
/// binding error.
#[inline(never)]
pub(crate) fn load_owned<T: AccountDeserialize>(ai: &AccountInfo) -> Result<Box<T>> {
    require!(
        *ai.owner == crate::ID,
        crate::errors::SettlementError::SettlementBinding
    );
    Ok(Box::new(
        T::try_deserialize(&mut ai.try_borrow_data()?.as_ref())
            .map_err(|_| error!(crate::errors::SettlementError::SettlementBinding))?,
    ))
}

/// Writes `value` back over the account it was loaded from.
pub(crate) fn store_owned<T: AccountSerialize>(ai: &AccountInfo, value: &T) -> Result<()> {
    let mut data = ai.try_borrow_mut_data()?;
    let mut out: &mut [u8] = &mut data;
    value.try_serialize(&mut out)
}

/// The settlement state a domain-2 trader's cash change must keep current.
pub(crate) struct BoundSettlement {
    pub(crate) settlement: Box<FundingSettlement>,
    pub(crate) ledger: Box<FundingSettlementLedger>,
    pub(crate) portfolio: Box<crate::state::funding::FundingPortfolio>,
    pub(crate) carry: Option<Box<crate::state::funding::FundingCompartmentCarry>>,
}

/// Loads and binds the trader's settlement account, the pool ledger, the
/// trader's portfolio and its compartment companion (9107 on any mismatch).
#[inline(never)]
pub(crate) fn bind_settlement(
    pool: Pubkey,
    epoch: u64,
    trader: Pubkey,
    portfolio: &AccountInfo,
    compartment: &AccountInfo,
    settlement: &AccountInfo,
    settlement_ledger: &AccountInfo,
) -> Result<BoundSettlement> {
    use crate::errors::SettlementError;
    let s: Box<FundingSettlement> = load_owned(settlement)?;
    s.require_bound(settlement.key(), pool, epoch, trader)?;
    let l: Box<FundingSettlementLedger> = load_owned(settlement_ledger)?;
    l.require_bound(settlement_ledger.key(), pool, epoch)?;
    let p: Box<crate::state::funding::FundingPortfolio> = load_owned(portfolio)?;
    let canonical = Pubkey::create_program_address(
        &[
            FUNDING_PORTFOLIO_SEED,
            pool.as_ref(),
            trader.as_ref(),
            &[p.state.bump],
        ],
        &crate::ID,
    );
    require!(
        (p.version == 2 || p.version == 3)
            && p.units == 1
            && p.epoch == epoch
            && p.state.pool == pool
            && p.state.trader_account == trader
            && portfolio.data_len() == crate::state::funding::FundingPortfolio::LEN
            && canonical.ok() == Some(portfolio.key()),
        SettlementError::SettlementBinding
    );
    let carry = crate::instructions::settlement::clearing_funding_isolated::load_read(
        compartment,
        &p,
        portfolio.key(),
    )
    .map_err(|_| error!(SettlementError::SettlementBinding))?;
    Ok(BoundSettlement {
        settlement: s,
        ledger: l,
        portfolio: p,
        carry,
    })
}

pub fn deposit_funding_quote<'info>(
    ctx: Context<'_, '_, '_, 'info, DepositFundingQuoteBound<'info>>,
    amount: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.deposit.vega_state.to_account_info())?;
    // The wallet's registry entry, then the compliance approval, before every
    // other check and any write (`KytAccounts::require`).
    let approval = {
        use crate::instructions::collateral::kyt_approval::*;
        let d = &ctx.accounts.deposit;
        KytAccounts {
            config: &ctx.accounts.config,
            instructions_sysvar: &ctx.accounts.instructions_sysvar,
            restriction: &ctx.accounts.restriction,
        }
        .require(
            &ApprovalRequest {
                action: KytAction::DepositQuote,
                owner: d.owner.key(),
                mint: d.vega_state.settlement_mint,
                amount,
                token_account: d.trader_token_account.key(),
            },
            Clock::get()?.unix_timestamp,
        )?
    };
    let b = ctx.accounts;
    let staged = deposit_admit(&mut b.deposit, &ctx.bumps.deposit, amount, &b.rate)?;
    let (read, rate) = (staged.read, staged.read.any());
    let d = &b.deposit;
    let mut bound = bind_settlement(
        d.pool.key(),
        d.pool.epoch,
        d.trader_account.key(),
        &b.portfolio,
        &b.compartment,
        &b.settlement,
        &b.settlement_ledger,
    )?;
    use crate::instructions::liquidation::collect_liquidation_fee_owed as fee_owed;
    let (debt_accounts, fee_accounts) = fee_owed::split_deposit_fee_accounts(
        ctx.remaining_accounts,
        crate::instructions::debt::deposit_repay::DEPOSIT_DEBT_ACCOUNTS,
    );
    // The debt repay is converted with the debt path; until then it takes
    // the normalised balance one share per USD atom. The fee owed pays at
    // the deposit's rate. While Broken neither pays (no conversion is
    // possible); their accounts are still checked.
    let repay_cash = match rate {
        Some(_) => staged.bucket.par()?,
        None => 0,
    };
    let plan = crate::instructions::debt::deposit_repay::plan_repay(
        &b.deposit,
        &b.funding_collateral,
        debt_accounts,
        amount,
        repay_cash,
    )?;
    // The core build has no credit line: `plan_repay` refused a debt
    // marker, so nothing is owed and no repayment CPI is compiled. Checked
    // before any token moves.
    #[cfg(not(feature = "borrow-auction"))]
    require!(plan.pay == 0, crate::errors::SettlementError::DebtAccountsMismatch);
    // After the loss and the line, the liquidation fee owed (never a reason
    // to refuse the deposit).
    let repaid_units = i128::from(plan.pay)
        .checked_mul(BASE_SCALE)
        .ok_or(VegaError::MathOverflow)?;
    let fee = fee_owed::plan_deposit_fee(
        fee_accounts,
        &b.deposit.vega_state.key(),
        &b.deposit.pool.key(),
        &b.deposit.vega_state.settlement_mint,
        &b.deposit.token_program.key(),
        &b.deposit.cash,
        amount
            .checked_sub(plan.pay)
            .ok_or(VegaError::MathOverflow)?,
        // The bucket after the line's repayment (at one share per USD atom
        // until the debt path converts): the fee is paid from its shares at
        // the deposit's rate.
        // The repayment never takes more than the bucket's par balance,
        // so it never takes shares the bucket does not hold.
        crate::math::share_ledger::Bucket {
            shares: {
                let left = staged
                    .bucket
                    .shares
                    .checked_sub(repaid_units)
                    .ok_or(VegaError::MathOverflow)?;
                require!(left >= 0, VegaError::MathOverflow);
                left
            },
            usd: staged.bucket.usd,
        },
        rate,
        read.state_code(),
        fee_owed::isolated_loss_left(&bound.portfolio),
        Clock::get()?.unix_timestamp,
    )?;
    let fee_pay = fee.as_ref().map_or(0, |f| f.pay);
    let obligations_paid = plan
        .pay
        .checked_add(fee_pay)
        .ok_or(VegaError::MathOverflow)?;
    // What the deposit must bring to clear the trader's USD loss, in share
    // units: `ceil(L / R)` less the shares already held (one share per USD
    // unit while Broken). Both exemptions below count it in share atoms.
    let stored = b.deposit.cash.bucket().check()?;
    let loss_shares = share_ledger::shares_to_clear(
        crate::state::exact_debt(stored.usd, b.deposit.cash.carry)?,
        stored.shares.unsigned_abs(),
        rate,
    )?;
    // The line repay is still counted one share per USD atom until the debt
    // path takes the rate; while Broken nothing is repaid, so nothing of the
    // line is exempt.
    let debt_exempt = if rate.is_some() { plan.debt } else { 0 };
    deposit_limits(
        &b.deposit,
        &staged,
        loss_shares,
        debt_exempt
            .checked_add(fee_pay)
            .ok_or(VegaError::MathOverflow)?,
        obligations_paid,
    )?;
    // The deposit less what repays the line and pays the fee owed is a
    // credit to any health snapshot; a repayment credits 0 (it lowers debt,
    // which the next snapshot reads). A credit never bumps `health_seq`.
    // Valued at the rate, rounded down; 0 while Broken (the conservative
    // side: a credit only ever raises a snapshot's health).
    let credit = match rate {
        Some(r) => share_ledger::shares_value(
            crate::instructions::debt::debt_margin::atoms_to_cash(
                amount.saturating_sub(obligations_paid),
            )?,
            r,
        )?,
        None => 0,
    };
    b.deposit.cash.add_quote_credit(credit)?;
    emit!(crate::events::QuoteDeposited {
        pool: b.deposit.pool.key(),
        trader_account: b.deposit.trader_account.key(),
        amount,
        shares: staged.credited.unsigned_abs(),
        usd_value: match rate {
            Some(r) => share_ledger::shares_value(staged.credited.unsigned_abs(), r)?,
            None => 0,
        },
        shares_debited: staged.normalised.shares_debited,
        loss_cleared: staged.normalised.usd_cleared,
        rate: rate.unwrap_or(0),
        rate_state: read.state_code(),
    });
    #[cfg(feature = "borrow-auction")]
    let (credited_units, normalised) = (staged.credited.unsigned_abs(), staged.normalised);
    deposit_apply(&mut b.deposit, staged, true)?;
    let loss = crate::state::trader_loss(
        share_ledger::loss_view(&b.deposit.cash.bucket(), rate)?,
        b.deposit.cash.carry,
        &bound.portfolio,
        bound.carry.as_ref().map(|c| &c.isolated_carry),
        None,
    )?;
    bound.settlement.reconcile_loss(&mut bound.ledger, loss)?;
    // Repays only from cash the loss left positive, so the loss above stands.
    // Skipped while Broken (the plan pays nothing then).
    #[cfg(feature = "borrow-auction")]
    if rate.is_some() {
        crate::instructions::debt::deposit_repay::repay_from_deposit(
            &mut b.deposit,
            &b.funding_collateral,
            debt_accounts,
            amount,
            plan,
            (credited_units, &normalised),
            ctx.bumps.deposit.vault_authority,
        )?;
    }
    if let Some(fee) = fee {
        let d = &mut b.deposit;
        fee_owed::pay_deposit_fee(
            fee,
            &mut d.cash,
            &mut d.pool,
            &mut d.vault_ledger,
            &d.token_program,
            &d.vault_token_account,
            &d.vault_authority,
            &d.quote_mint,
            ctx.bumps.deposit.vault_authority,
        )?;
    }
    store_owned(&b.settlement, &*bound.settlement)?;
    store_owned(&b.settlement_ledger, &*bound.ledger)?;
    approval.emit_used(b.deposit.trader_account.key())
}

/// A deposit's checked effects, staged before any CPI.
pub(crate) struct StagedDeposit {
    amount: u64,
    /// Share units credited (`amount × BASE_SCALE`, one per atom).
    credited: i128,
    /// The trader's cross bucket after the credit and, with a rate, the
    /// normalise (a USD loss absorbed at the rate).
    bucket: share_ledger::Bucket,
    normalised: share_ledger::Normalised,
    /// The deposit's one reading (Valid, or Alarm at the lower read; Broken
    /// credits shares only).
    read: crate::instructions::settlement::rate_accounts::RateRead,
    deposited: u64,
    claimed: u64,
    destination: u64,
}

/// Every check and all arithmetic of a deposit except the entry's status
/// and caps (`deposit_limits`, once the repayment is known); nothing is
/// written.
#[inline(never)]
fn deposit_admit(
    a: &mut PooledDepositFundingQuote,
    bumps: &PooledDepositFundingQuoteBumps,
    amount: u64,
    rate_accounts: &SettlementRateAccounts,
) -> Result<StagedDeposit> {
    supported_root(&a.vega_state)?;
    require!(
        a.pool.units == 1
            && a.cash.units == 1
            && a.cash.epoch == a.pool.epoch
            && a.pool.to_account_info().data_len() == crate::state::funding::CashPool::LEN
            && a.cash.to_account_info().data_len() == crate::state::funding::FundingCash::LEN
            && a.cash.carry.unsigned_abs() < BASE_SCALE as u128
            && a.pool.vault_token_account != Pubkey::default(),
        FundingAdmissionError::Binding
    );
    require!(
        a.vault_ledger.total_locked == 0
            && a.vault_ledger.total_claimed == a.vault_ledger.total_deposited,
        FundingAdmissionError::Obligations
    );
    require!(amount > 0, VegaError::ZeroAmount);
    require!(
        !a.vega_state.global_pause && !a.vega_state.paused,
        VegaError::Paused
    );
    require!(
        a.pool.version == crate::state::funding::CASH_POOL_VERSION
            && a.cash.version == crate::state::funding::FUNDING_CASH_VERSION,
        ClearingDepositError::Version
    );
    require!(
        a.vega_state.bump == bumps.vega_state
            && a.collateral_asset.bump == bumps.collateral_asset
            && a.vault_ledger.bump == bumps.vault_ledger
            && a.trader_account.bump == bumps.trader_account
            && a.pool.bump == bumps.pool
            && a.cash.bump == bumps.cash,
        ClearingDepositError::Binding
    );

    let fixed = a.to_account_infos();
    for (i, account) in fixed.iter().enumerate() {
        require!(
            !fixed[..i].iter().any(|other| other.key == account.key),
            ClearingDepositError::Binding
        );
        if account.key() != a.token_program.key() {
            require!(!account.executable, ClearingDepositError::Binding);
        }
    }
    for account in [
        &a.quote_mint,
        &a.trader_token_account,
        &a.vault_token_account,
    ] {
        spl::require_token_account_owned_by(account, a.token_program.key)?;
    }
    // The entry's precision (always 6 for the settlement entry, the scale of
    // `BASE_SCALE` below), token program, vault and freeze authority.
    require_settlement_asset(
        &a.collateral_asset,
        a.vega_state.key(),
        a.vega_state.settlement_mint,
        a.pool.vault_token_account,
        &a.quote_mint,
        &a.token_program,
        true,
    )?;
    for (account, authority) in [
        (&a.trader_token_account, a.owner.key()),
        (&a.vault_token_account, a.vault_authority.key()),
    ] {
        let data = account.try_borrow_data()?;
        require!(
            data.len() == 165 && data[108] == 1,
            ClearingDepositError::Binding
        );
        require!(
            spl::token_account_mint(&data)? == a.quote_mint.key(),
            VegaError::TokenMintMismatch
        );
        require!(
            spl::token_account_owner(&data)? == authority,
            VegaError::VaultAuthorityMismatch
        );
    }
    require!(
        a.trader_token_account.key() != a.vault_token_account.key(),
        ClearingDepositError::Binding
    );
    // Stage ALL arithmetic before CPI. Failures do not erase unknown claims.
    let delta = i128::from(amount)
        .checked_mul(BASE_SCALE)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    // Read after the deposit's own checks, so their refusals keep their order.
    let read = rate_accounts.read(&a.vega_state.key())?;
    let rate = read.any();
    // The deposit's atoms are shares one for one (no rate needed); a USD
    // loss is then absorbed at the rate, unless Broken (no conversion).
    let credited_bucket = a.cash.bucket().credit_shares(delta)?;
    let (bucket, normalised) = match rate {
        Some(r) => credited_bucket.normalise(r)?,
        None => (credited_bucket, share_ledger::Normalised::default()),
    };
    // The pool's two aggregates must take the change (`set_bucket`).
    bucket
        .shares
        .checked_sub(a.cash.shares)
        .and_then(|d| a.pool.aggregate_shares.checked_add(d))
        .zip(
            bucket
                .usd
                .checked_sub(a.cash.usd_cash)
                .and_then(|d| a.pool.aggregate_cash.checked_add(d)),
        )
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    // Additive top-up never normalizes account carry or aggregate carry; each
    // part of the balance stays exact at the carry scale.
    for part in [bucket.shares, bucket.usd] {
        part.checked_mul(BASE_SCALE)
            .and_then(|value| value.checked_add(a.cash.carry))
            .ok_or_else(|| error!(VegaError::MathOverflow))?;
    }
    let source = spl::token_account_amount(&a.trader_token_account.try_borrow_data()?)?;
    let destination = spl::token_account_amount(&a.vault_token_account.try_borrow_data()?)?;
    require!(source >= amount, ClearingDepositError::Binding);
    destination
        .checked_add(amount)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let deposited = a
        .vault_ledger
        .total_deposited
        .checked_add(amount)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let claimed = a
        .vault_ledger
        .total_claimed
        .checked_add(amount)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    Ok(StagedDeposit {
        amount,
        credited: delta,
        bucket,
        normalised,
        read,
        deposited,
        claimed,
        destination,
    })
}

/// The settlement entry's status and caps for a staged deposit whose
/// repayment of `debt` (USDaf atoms owed to the debt pool) will take `pay`
/// atoms back out of cash and custody.
///
/// A deposit no larger than what clears the trader's own uncovered cross
/// loss (`loss`, share units: the loss at the rate less the shares held)
/// plus that debt is always accepted: the entry's status and caps never keep
/// a loss uncovered or a debt unpaid. The loss is counted in whole sUSDaf
/// atoms rounded up, so a sub-atom loss can be cleared and the deposit leaves
/// less than one atom of free shares. Any larger deposit needs an Active
/// entry, and the caps bound what stays after the repayment: the venue cap
/// the custody mirror and the per-account cap this trader's shares, in whole
/// sUSDaf atoms (`u64::MAX`: no cap).
#[inline(never)]
fn deposit_limits(
    a: &PooledDepositFundingQuote,
    staged: &StagedDeposit,
    loss: u128,
    debt: u64,
    pay: u64,
) -> Result<()> {
    let overflow = || error!(VegaError::MathOverflow);
    let exempt = loss
        .div_ceil(BASE_SCALE as u128)
        .checked_add(u128::from(debt))
        .ok_or_else(overflow)?;
    if u128::from(staged.amount) <= exempt {
        return Ok(());
    }
    require!(
        a.collateral_asset.status == CollateralStatus::Active,
        CollateralError::AssetNotActive
    );
    let custody = staged.deposited.checked_sub(pay).ok_or_else(overflow)?;
    require!(
        custody <= a.collateral_asset.deposit_cap,
        CollateralError::DepositCapExceeded
    );
    if a.collateral_asset.max_per_account != u64::MAX {
        let account_cap = i128::from(a.collateral_asset.max_per_account)
            .checked_mul(BASE_SCALE)
            .ok_or_else(overflow)?;
        let paid = i128::from(pay)
            .checked_mul(BASE_SCALE)
            .ok_or_else(overflow)?;
        // In shares, so a deposit needs no rate: what the account holds
        // after the repayment.
        let shares = staged
            .bucket
            .shares
            .checked_sub(paid)
            .ok_or_else(overflow)?;
        require!(shares <= account_cap, CollateralError::AccountCapExceeded);
    }
    Ok(())
}

/// The transfer and the writes of a staged deposit. Domain-2 deposits keep the
/// custody mirror no larger than the tokens held, and check the vault received
/// exactly the amount credited.
#[inline(never)]
fn deposit_apply(
    a: &mut PooledDepositFundingQuote,
    staged: StagedDeposit,
    custody_checked: bool,
) -> Result<()> {
    let StagedDeposit {
        amount,
        bucket,
        deposited,
        credited: _,
        normalised: _,
        read: _,
        claimed,
        destination,
    } = staged;
    if custody_checked {
        require!(
            destination >= a.vault_ledger.total_deposited,
            crate::errors::SettlementError::CustodyMismatch
        );
    }
    spl::spl_transfer(
        &a.token_program,
        &a.trader_token_account,
        &a.vault_token_account,
        &a.owner.to_account_info(),
        amount,
    )?;
    if custody_checked {
        let received = spl::token_account_amount(&a.vault_token_account.try_borrow_data()?)?;
        require!(
            received == destination + amount,
            crate::errors::SettlementError::CustodyMismatch
        );
    }
    a.cash.set_bucket(&mut a.pool, bucket)?;
    a.vault_ledger.total_deposited = deposited;
    // Reserve the clearing claim: legacy ledger-only credit must not reuse it.
    a.vault_ledger.total_claimed = claimed;
    Ok(())
}
