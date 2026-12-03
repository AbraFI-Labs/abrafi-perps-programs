//! `collect_liquidation_fee_owed`: pays the junior liquidation fee a
//! finished event left on the account (`FundingCash.liquidation_fee_owed`)
//! from the trader's free cash into the insurance fund.
//!
//! Without it a trader whose cash grew after the event (a gain paid, sale
//! proceeds) could never withdraw: withdrawals are refused while a fee is
//! owed, and only a deposit's waterfall would otherwise pay it.
//!
//! Anyone may call it, so the keeper can clear the fee once the account has
//! cash. The fee is junior: it ranks after every loss and the loan, and it
//! never makes an account less healthy than its trading allows. So it is
//! collected only from an account that holds no open position (cross or
//! isolated: `FeeCollectPositionsOpen`) and no isolated compartment with
//! negative cash, its position closed or not (`IsolatedLossFirst`: losses
//! first), is not locked in an event
//! (`EventLocked`; the finish collects it there) or held before one
//! (`LiquidationHold`), and only from free cash: cross cash less any pending
//! loss, the proceeds held for a sale's repayment and what the credit line
//! owes (`collect_fee_in_shares`, as the finish uses). The fee is USD; it is
//! paid in `ceil(fee / R)` whole sUSDaf share atoms at the settlement rate
//! (the read in Alarm; a Broken reading refuses with
//! `SettlementRateUnavailable`), never from the held shares. Nothing to
//! collect is `NothingToCollect`. The global pause stops it, and so does the
//! policy's insurance pause bit (`StagePaused`): the fee goes to the fund.
//!
//! The collected share atoms move from Vega's vault to the insurance vault
//! with `transfer_checked` signed by Vega's vault authority, both balances
//! measured (`InvalidTokenAccount` if either side moves by anything else);
//! they leave the trader's cash, the pool's aggregate cash and the custody
//! mirror together, and the fund books them as fee income. Classic SPL
//! Token only (the insurance vault's program; USDaf is a classic mint).
//! `health_seq` advances: the account's cash fell.
//!
//! Remaining accounts: while the trader's debt marker is set, exactly
//! vega-liquidity's program, Vega's caller PDA, its config, the debt pool
//! and the trader's line record (read only); none while it is clear
//! (`DebtAccountsMismatch`).
//!
//! Settlement rate: the `rate` accounts (`settlement_rate`, the staking
//! vault, the sUSDaf mint) come after the fixed accounts. The step runs at
//! the protective reading: the guarded rate when Valid, the (lower) read in
//! Alarm; while Broken it refuses with `SettlementRateUnavailable` (8000)
//! and writes nothing. A refused rate account is `RateSourceInvalid` (9220),
//! an absent one 8000.
use crate::constants::{
    CASH_POOL_SEED, FUNDING_CASH_SEED, FUNDING_COLLATERAL_SEED, FUNDING_PORTFOLIO_SEED,
    INSURANCE_FUND_SEED, LIQUIDATION_POLICY_SEED, VAULT_AUTHORITY_SEED, VAULT_LEDGER_SEED,
    VEGA_STATE_SEED,
};
use crate::instructions::liquidation::insurance_fund::{
    bind_pool_insurance_fund, move_shares_to_insurance, ToInsuranceVault,
};
use crate::{
    clearing_core::ClearingError,
    errors::{LiquidationError, LiquidationRecoveryError, SettlementError, VegaError},
    events::LiquidationFeeOwedPaid,
    instructions::collateral::collateral_value::require_collateral_list,
    instructions::debt::debt_margin,
    instructions::liquidation::finish_liquidation::{collect_fee_in_shares, FeeInShares},
    instructions::liquidation::rate_paths::debit_share_atoms,
    // The `__client_accounts_*` / `__cpi_client_accounts_*` modules Anchor
    // generates for the nested `rate` group must be in scope here.
    instructions::settlement::rate_accounts::{
        SettlementRateAccounts, SettlementRateAccountsBumps,
        __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
    },
    math::share_ledger::Bucket,
    instructions::liquidation::health_snapshot::require_cash,
    instructions::liquidation::insurance_fund::authority_key,
    spl,
    state::{
        funding::{CashPool, FundingCash, FundingPortfolio},
        FundingCollateral, InsuranceFund, LiquidationPolicy, TraderAccount, VaultLedger, VegaState,
        PAUSE_INSURANCE,
    },
};
use anchor_lang::prelude::*;
use vega_liquidity::constants::VEGA_LIQUIDITY_CALLER_SEED;

/// `LiquidationFeeOwedPaid::source` of a deposit's waterfall.
pub const FEE_OWED_FROM_DEPOSIT: u8 = 0;
/// `LiquidationFeeOwedPaid::source` of `collect_liquidation_fee_owed`.
pub const FEE_OWED_FROM_COLLECT: u8 = 1;
/// The line accounts the collect takes while the debt marker is set.
pub const COLLECT_LINE_ACCOUNTS: usize = 5;

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct CollectLiquidationFeeOwed<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// Writable: the collected fee leaves its aggregate cash.
    #[account(
        mut,
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        mut,
        seeds = [INSURANCE_FUND_SEED, pool.key().as_ref()],
        bump = fund.bump,
    )]
    pub fund: Box<Account<'info, InsuranceFund>>,
    /// The fee goes to insurance: the policy's insurance pause bit stops it.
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
    /// The trader's portfolio: the fee is collected only with no position.
    #[account(
        seeds = [FUNDING_PORTFOLIO_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump,
    )]
    pub portfolio: Box<Account<'info, FundingPortfolio>>,
    /// The trader's collateral list: its debt marker and the proceeds held
    /// for a sale's repayment.
    #[account(
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    /// The USDaf custody mirror; the collected fee leaves it.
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
    /// before the transfer.
    #[account(
        mut,
        address = pool.vault_token_account @ ClearingError::Binding,
    )]
    pub vault_token_account: UncheckedAccount<'info>,
    /// CHECK: Vega's token authority PDA; signs the transfer.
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
    /// CHECK: the insurance fund's vault; mint and owner checked before the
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

/// The accounts of one transfer of collected fee from Vega's USDaf vault to
/// the insurance vault.
pub(crate) struct FeeToInsurance<'a, 'info> {
    pub token_program: &'a AccountInfo<'info>,
    pub vault: &'a AccountInfo<'info>,
    pub vault_authority: &'a AccountInfo<'info>,
    pub settlement_mint: &'a AccountInfo<'info>,
    pub fund_vault: &'a AccountInfo<'info>,
    pub fund: &'a InsuranceFund,
}

/// Moves `amount` sUSDaf share atoms from Vega's vault to the insurance vault
/// (`insurance_fund::move_shares_to_insurance`).
pub(crate) fn move_fee_to_insurance(
    p: &FeeToInsurance,
    amount: u64,
    vault_authority_bump: u8,
) -> Result<()> {
    move_shares_to_insurance(
        &ToInsuranceVault {
            token_program: p.token_program,
            vault: p.vault,
            vault_authority: p.vault_authority,
            settlement_mint: p.settlement_mint,
            fund_vault: p.fund_vault,
            fund_authority: authority_key(p.fund)?,
        },
        amount,
        vault_authority_bump,
    )
}

/// What the trader's line owes now (USDaf atoms, rounded up), read from the
/// line accounts: exactly `COLLECT_LINE_ACCOUNTS` while the debt marker is
/// set, none while it is clear (`DebtAccountsMismatch`); each canonical for
/// the root's USDaf mint and the trader (`LiquidityBinding`).
fn live_debt(
    tail: &[AccountInfo],
    has_debt: bool,
    settlement_mint: &Pubkey,
    trader: &Pubkey,
    now: i64,
) -> Result<u64> {
    if !has_debt {
        require!(tail.is_empty(), SettlementError::DebtAccountsMismatch);
        return Ok(0);
    }
    let [program, caller, config, debt_pool, record] = tail else {
        return err!(SettlementError::DebtAccountsMismatch);
    };
    let (caller_key, _) = Pubkey::find_program_address(&[VEGA_LIQUIDITY_CALLER_SEED], &crate::ID);
    require!(
        program.key() == debt_margin::liquidity_program()
            && program.executable
            && caller.key() == caller_key,
        SettlementError::LiquidityBinding
    );
    let line = Box::new(debt_margin::load_line_accounts(
        settlement_mint,
        trader,
        &caller_key,
        config,
        debt_pool,
        record,
    )?);
    match line.record.as_ref() {
        Some(r) => debt_margin::current_owed(&line.config, &line.pool, r, now),
        None => Ok(0),
    }
}

/// Whether any isolated compartment of the portfolio, open or closed, has
/// negative cash: a loss that ranks before the liquidation fee.
pub(crate) fn isolated_loss_left(p: &FundingPortfolio) -> bool {
    let s = &p.state;
    let n = usize::from(s.position_count).min(s.positions.len());
    (0..n).any(|i| s.position_margin_modes[i] == 1 && s.isolated_cash_numerators[i] < 0)
}

/// Whether the portfolio holds no position (cross or isolated).
pub(crate) fn holds_no_position(p: &FundingPortfolio) -> bool {
    let s = &p.state;
    s.positions[..usize::from(s.position_count).min(s.positions.len())]
        .iter()
        .all(|x| x.quantity == 0)
}

pub fn collect_liquidation_fee_owed<'info>(
    ctx: Context<'_, '_, '_, 'info, CollectLiquidationFeeOwed<'info>>,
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
        a.fund.pool == pool && a.policy.pool == pool,
        ClearingError::Binding
    );
    require_cash(&a.cash, &pool, epoch, &trader)?;
    require_collateral_list(&a.funding_collateral, pool, epoch, trader)?;
    require!(
        a.portfolio.epoch == epoch
            && a.portfolio.state.pool == pool
            && a.portfolio.state.trader_account == trader,
        ClearingError::Binding
    );
    require!(!a.vega_state.global_pause, VegaError::Paused);
    require!(
        a.policy.pause_bits & PAUSE_INSURANCE == 0,
        LiquidationError::StagePaused
    );
    let now = Clock::get()?.unix_timestamp;
    // Inside an event the finish collects the fee, junior to the event.
    a.cash.require_not_held(now)?;
    require!(
        holds_no_position(&a.portfolio),
        LiquidationRecoveryError::FeeCollectPositionsOpen
    );
    // Losses first, isolated ones included: a compartment left with
    // negative cash (even with its position closed) is paid before the fee.
    require!(
        !isolated_loss_left(&a.portfolio),
        LiquidationRecoveryError::IsolatedLossFirst
    );
    let owed = a.cash.liquidation_fee_owed;
    require!(owed > 0, LiquidationRecoveryError::NothingToCollect);
    let debt = live_debt(
        remaining,
        a.funding_collateral.has_debt,
        &a.vega_state.settlement_mint,
        &trader,
        now,
    )?;
    // Alarm runs at the (lower) read; Broken waits (`SettlementRateUnavailable`).
    let read = a.rate.read(&root)?;
    let rate = read.protective()?;
    let fee = collect_fee_in_shares(
        &a.cash,
        owed,
        a.funding_collateral.proceeds_locked_total()?,
        debt,
        rate,
    )?;
    require!(fee.atoms > 0, LiquidationRecoveryError::NothingToCollect);
    move_fee_to_insurance(
        &FeeToInsurance {
            token_program: &a.token_program.to_account_info(),
            vault: &a.vault_token_account.to_account_info(),
            vault_authority: &a.vault_authority.to_account_info(),
            settlement_mint: &a.settlement_mint.to_account_info(),
            fund_vault: &a.fund_vault.to_account_info(),
            fund: &a.fund,
        },
        fee.atoms,
        vault_authority_bump,
    )?;
    debit_share_atoms(&mut a.cash, &mut a.pool, &mut a.vault_ledger, fee.atoms)?;
    a.fund.credit_fee(fee.atoms)?;
    a.cash.liquidation_fee_owed = fee.junior;
    a.cash.bump_health_seq()?;
    emit!(LiquidationFeeOwedPaid {
        trader_account: trader,
        pool,
        source: FEE_OWED_FROM_COLLECT,
        paid: fee.collected,
        owed_after: fee.junior,
        paid_shares: fee.atoms,
        rate,
        rate_state: read.state_code(),
    });
    Ok(())
}

/// Accounts a deposit takes, after its debt accounts, to pay the fee owed:
/// the pool's insurance fund (writable), its vault (writable) and the
/// pool's liquidation policy (its insurance pause bit).
pub const DEPOSIT_FEE_ACCOUNTS: usize = 3;

/// The deposit's fee step, worked out before any token moves.
pub(crate) struct DepositFee<'a, 'info> {
    pub fund_ai: &'a AccountInfo<'info>,
    pub fund_vault: &'a AccountInfo<'info>,
    pub fund: Box<InsuranceFund>,
    /// sUSDaf share atoms of the deposit that pay the fee owed.
    pub pay: u64,
    /// The USD atoms of the fee they pay, and what stays owed.
    pub collected: u64,
    pub junior: u64,
    /// The deposit's rate and its state, for the event.
    pub rate: u64,
    pub rate_state: u8,
}

/// Splits a deposit's remaining accounts into its debt accounts and its fee
/// accounts: the debt accounts are a multiple of the deposit's debt group
/// (8 or none), the fee accounts the last `DEPOSIT_FEE_ACCOUNTS` when given.
pub(crate) fn split_deposit_fee_accounts<'a, 'info>(
    remaining: &'a [AccountInfo<'info>],
    debt_group: usize,
) -> (&'a [AccountInfo<'info>], &'a [AccountInfo<'info>]) {
    if remaining.len() % debt_group == DEPOSIT_FEE_ACCOUNTS % debt_group
        && remaining.len() >= DEPOSIT_FEE_ACCOUNTS
    {
        remaining.split_at(remaining.len() - DEPOSIT_FEE_ACCOUNTS)
    } else {
        (remaining, &remaining[..0])
    }
}

/// The deposit waterfall's step after the loss and the line: the
/// liquidation fee owed (`fee_owed`, USD atoms) paid from the trader's free
/// value at `rate` (`after`: the bucket after the deposit, its normalise and
/// the line's repayment; `carry` its carry), in `ceil(fee / R)` whole share
/// atoms, at most `left` (the deposit's share atoms left after the line).
pub(crate) fn deposit_fee_pay(
    fee_owed: u64,
    left: u64,
    after: Bucket,
    carry: i128,
    rate: u64,
) -> Result<FeeInShares> {
    use crate::math::liquidation_shares::{fee_free, pay_fee_atoms};
    let free = fee_free(after.shares, after.usd, carry, 0, 0, rate)?;
    let collect = fee_owed.min(free.usd_atoms);
    let (atoms, collected) = pay_fee_atoms(collect, free.cap_atoms.min(left), rate)?;
    Ok(FeeInShares {
        atoms,
        collected,
        junior: fee_owed
            .checked_sub(collected)
            .ok_or_else(|| error!(VegaError::MathOverflow))?,
    })
}

/// Checks the fee accounts of a deposit (none, or the pool's insurance fund
/// and its vault, both writable, and the pool's liquidation policy at its
/// canonical address: anything else is `Binding`) and works out
/// what the deposit pays of the fee owed. A deposit is never refused for the
/// fee: it pays nothing while the trader is locked in an event (the finish
/// collects the fee there, junior to the event) or held before one (as the
/// collect refuses), while an isolated compartment still has negative cash
/// (losses first, `isolated_loss`), while the policy's insurance pause bit
/// is set (as the collect refuses), when the fee accounts are not given, when the insurance vault is frozen, or when the deposit's
/// token program is not classic SPL Token (the insurance vault's).
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_deposit_fee<'a, 'info>(
    accounts: &'a [AccountInfo<'info>],
    root: &Pubkey,
    pool: &Pubkey,
    settlement_mint: &Pubkey,
    token_program: &Pubkey,
    cash: &FundingCash,
    left: u64,
    after: Bucket,
    rate: Option<u64>,
    rate_state: u8,
    isolated_loss: bool,
    now: i64,
) -> Result<Option<DepositFee<'a, 'info>>> {
    let [fund_ai, fund_vault, policy_ai] = accounts else {
        require!(accounts.is_empty(), ClearingError::Binding);
        return Ok(None);
    };
    let fund = bind_pool_insurance_fund(fund_ai, fund_vault, pool, settlement_mint)?.fund;
    let (policy_key, _) = Pubkey::find_program_address(
        &[LIQUIDATION_POLICY_SEED, root.as_ref(), pool.as_ref()],
        &crate::ID,
    );
    require!(
        policy_ai.key() == policy_key && *policy_ai.owner == crate::ID,
        ClearingError::Binding
    );
    let policy = Box::new(
        LiquidationPolicy::try_deserialize(&mut policy_ai.try_borrow_data()?.as_ref())
            .map_err(|_| error!(ClearingError::Binding))?,
    );
    require!(policy.pool == *pool, ClearingError::Binding);
    let usable = policy.pause_bits & PAUSE_INSURANCE == 0
        && cash.liquidation_event_seq == 0
        && !cash.held(now)
        && !isolated_loss
        && *token_program == spl::SPL_TOKEN_PROGRAM_ID
        && *fund_vault.owner == spl::SPL_TOKEN_PROGRAM_ID
        && !crate::instructions::liquidation::apply_liquidation_insurance::token_frozen(
            &fund_vault.try_borrow_data()?,
        );
    // Without a reading (Broken) nothing converts, so nothing is paid.
    let owed = cash.liquidation_fee_owed;
    let fee = match rate {
        Some(r) if usable => deposit_fee_pay(owed, left, after, cash.carry, r)?,
        _ => FeeInShares {
            atoms: 0,
            collected: 0,
            junior: owed,
        },
    };
    Ok(Some(DepositFee {
        fund_ai,
        fund_vault,
        fund,
        pay: fee.atoms,
        collected: fee.collected,
        junior: fee.junior,
        rate: rate.unwrap_or(0),
        rate_state,
    }))
}

/// Pays the deposit's fee step: the share atoms move from Vega's vault to
/// the insurance vault (both sides measured), leave the trader's shares and
/// the custody mirror, and are booked as fee income of the fund; the fee
/// owed falls by the USD they paid.
#[allow(clippy::too_many_arguments)]
pub(crate) fn pay_deposit_fee<'info>(
    fee: DepositFee<'_, 'info>,
    cash: &mut FundingCash,
    pool: &mut CashPool,
    ledger: &mut VaultLedger,
    token_program: &AccountInfo<'info>,
    vault: &AccountInfo<'info>,
    vault_authority: &AccountInfo<'info>,
    settlement_mint: &AccountInfo<'info>,
    vault_authority_bump: u8,
) -> Result<()> {
    let DepositFee {
        fund_ai,
        fund_vault,
        mut fund,
        pay,
        collected,
        junior,
        rate,
        rate_state,
    } = fee;
    if pay == 0 {
        return Ok(());
    }
    move_fee_to_insurance(
        &FeeToInsurance {
            token_program,
            vault,
            vault_authority,
            settlement_mint,
            fund_vault,
            fund: &fund,
        },
        pay,
        vault_authority_bump,
    )?;
    debit_share_atoms(cash, pool, ledger, pay)?;
    fund.credit_fee(pay)?;
    crate::instructions::admin::clearing_funding_state::store_owned(fund_ai, &*fund)?;
    cash.liquidation_fee_owed = junior;
    emit!(LiquidationFeeOwedPaid {
        trader_account: cash.trader_account,
        pool: cash.pool,
        source: FEE_OWED_FROM_DEPOSIT,
        paid: collected,
        owed_after: junior,
        paid_shares: pay,
        rate,
        rate_state,
    });
    Ok(())
}

#[cfg(test)]
mod tests;
