//! A USDaf deposit of a trader with a credit line pays, in this order
//! (PRD :720; a stage gets nothing until the one before it is clear):
//!
//! 1. a new realized loss: the deposit is first credited to cross cash,
//!    which covers any pending loss (negative cash) and fee shortfall, as
//!    every deposit does;
//! 2. the line: of the deposit, the whole USDaf atoms that left positive
//!    cash repay vega-liquidity by CPI in the same instruction, which books
//!    them as reservation fee, then interest, then principal;
//! 3. only the rest stays as free cash.
//!
//! Repaying lowers cash and what the line owes by the same amount, so the
//! trader's equity and margin do not change. Consumed capacity C does not
//! fall (a repaid line stays used) and the line record is never closed: the
//! repayment is refused (`RepayMismatch`) if the record is gone afterwards.
//!
//! Which traders must take this path is decided by the debt marker
//! (`FundingCollateral::has_debt`: the line record owes principal, interest
//! or reservation fee, or holds a reservation; `debt_margin::line_marks_debt`),
//! so leaving the debt accounts out cannot skip the repayment: while it is
//! set, the deposit's remaining accounts must be exactly, in order:
//!
//! 0. the vega-liquidity program (executable, this build's ID);
//! 1. Vega's caller PDA `["liquidity_caller"]`;
//! 2. vega-liquidity's config;
//! 3. the debt pool of the USDaf mint (writable);
//! 4. the pool's vault (writable);
//! 5. the pool's repay pull authority `["pull_authority", debt_pool]`;
//! 6. the trader's line record (writable; its empty address only for a
//!    marker that predates the record);
//! 7. the record's rent payer (writable; vega-liquidity's `repay` names it;
//!    it may be the depositing owner, whose consent paid for the record).
//!
//! While the marker is clear none may be given. A deposit that leaves the
//! line owing nothing and holding no reservation clears the marker (as a
//! release to nothing does). The marker is only ever set on the collateral
//! list of the cash pool the line is bound to (`BorrowConsent::
//! cash_pool`; every other pool's reserve, draw and release is refused),
//! so a deposit in another pool finds it clear and may not take the debt
//! accounts: only the line's own pool repays it.
//!
//! The repayment is not paused by vega-liquidity's pauses (a trader may
//! always repay); it runs only where Vega's deposit itself runs (global and
//! soft pause clear, the USDaf entry's freeze authority unchanged). Like the
//! part that covers a pending loss, the part that repays the line is exempt
//! from the settlement entry's status and caps: `plan_repay` works it out
//! before the transfer so the deposit's limits apply only to what stays as
//! free cash (`clearing_funding_state::deposit_limits`).
use crate::errors::SettlementError;
use crate::instructions::admin::clearing_funding_state::{load_owned, PooledDepositFundingQuote};
use crate::instructions::collateral::collateral_value::require_collateral_list;
use crate::state::{FundingCollateral, FUNDING_COLLATERAL_SEED};
use anchor_lang::prelude::*;
#[cfg(feature = "borrow-auction")]
use crate::errors::VegaError;
#[cfg(feature = "borrow-auction")]
use crate::events::{DebtMarkerCleared, DepositRepaidDebt};
#[cfg(feature = "borrow-auction")]
use crate::instructions::admin::clearing_funding_state::store_owned;
#[cfg(feature = "borrow-auction")]
use crate::spl;
#[cfg(feature = "borrow-auction")]
use crate::state::funding::{FundingCash, CashPool};
#[cfg(feature = "borrow-auction")]
use crate::state::VaultLedger;
#[cfg(feature = "borrow-auction")]
use vega_liquidity::constants::{INTERFACE_VERSION, PULL_AUTHORITY_SEED, VEGA_LIQUIDITY_CALLER_SEED};
#[cfg(feature = "borrow-auction")]
use vega_liquidity::instructions::{RepayArgs, RepaySource};
#[cfg(feature = "borrow-auction")]
use crate::clearing::BASE_SCALE;
#[cfg(feature = "borrow-auction")]
use crate::clearing_core::ClearingError;
#[cfg(feature = "borrow-auction")]
use crate::instructions::debt::debt_margin;
#[cfg(feature = "borrow-auction")]
use vega_liquidity::state::DebtPool;

/// Number of debt accounts a deposit of a trader with the marker takes.
pub(crate) const DEPOSIT_DEBT_ACCOUNTS: usize = 8;

/// Whole USDaf atoms of the deposit available to repay debt: the deposit,
/// capped by the positive whole atoms of cross cash after it. One cash unit
/// is held back when the carry is negative, so cash never turns into a loss.
#[cfg(feature = "borrow-auction")]
pub(crate) fn repayable_atoms(amount: u64, cash_numerator: i128, carry: i128) -> Result<u64> {
    let usable = cash_numerator
        .checked_sub(i128::from(carry < 0))
        .ok_or(VegaError::MathOverflow)?;
    if usable <= 0 {
        return Ok(0);
    }
    let atoms = u64::try_from(usable / BASE_SCALE).map_err(|_| error!(VegaError::MathOverflow))?;
    Ok(amount.min(atoms))
}

/// USDaf atoms a deposit of `amount` pays to the line that owes `owed`
/// (principal, interest and reservation fee, rounded up): what cash left
/// positive after the loss (`repayable_atoms`), at most `owed`.
#[cfg(feature = "borrow-auction")]
pub(crate) fn repay_amount(
    amount: u64,
    cash_numerator: i128,
    carry: i128,
    owed: u64,
) -> Result<u64> {
    Ok(repayable_atoms(amount, cash_numerator, carry)?.min(owed))
}

/// What a deposit will do about the trader's debt, worked out before any
/// token moves so the entry's caps can exempt the repayment.
pub(crate) struct RepayPlan {
    /// The trader's `FundingCollateral` (its debt marker). This and the
    /// line fields below are read only by the repayment, which the audit
    /// build does not have.
    #[cfg_attr(not(feature = "borrow-auction"), allow(dead_code))]
    list: Box<FundingCollateral>,
    /// What the line owes to now: principal, interest and reservation fee,
    /// rounded up (USDaf atoms; 0 without the marker or the record).
    pub(crate) debt: u64,
    /// The line's funded reservation R (USDaf atoms; 0 as for `debt`).
    #[cfg_attr(not(feature = "borrow-auction"), allow(dead_code))]
    reserved: u64,
    /// The line record exists.
    #[cfg_attr(not(feature = "borrow-auction"), allow(dead_code))]
    record_exists: bool,
    /// USDaf atoms of the deposit that repay the line.
    pub(crate) pay: u64,
    /// Bump of Vega's caller PDA, which signs the repay CPI.
    #[cfg_attr(not(feature = "borrow-auction"), allow(dead_code))]
    caller_bump: u8,
}

/// Checks the debt accounts and works out the repayment of a deposit of
/// `amount` that leaves cross cash at `cash_after` (carry unchanged). Runs
/// before the transfer; nothing is written. See the module docs.
#[inline(never)]
pub(crate) fn plan_repay<'info>(
    d: &PooledDepositFundingQuote<'info>,
    list_ai: &AccountInfo<'info>,
    remaining: &[AccountInfo<'info>],
    // Only a repayment reads these; the core build has none.
    #[cfg_attr(not(feature = "borrow-auction"), allow(unused_variables))] amount: u64,
    #[cfg_attr(not(feature = "borrow-auction"), allow(unused_variables))] cash_after: i128,
) -> Result<RepayPlan> {
    let pool = d.pool.key();
    let trader = d.trader_account.key();
    let list: Box<FundingCollateral> = load_owned(list_ai)?;
    let canonical = Pubkey::create_program_address(
        &[
            FUNDING_COLLATERAL_SEED,
            pool.as_ref(),
            trader.as_ref(),
            &[list.bump],
        ],
        &crate::ID,
    );
    require!(
        canonical.ok() == Some(list_ai.key()) && list_ai.is_writable,
        SettlementError::SettlementBinding
    );
    require_collateral_list(&list, pool, d.pool.epoch, trader)?;
    if !list.has_debt {
        require!(remaining.is_empty(), SettlementError::DebtAccountsMismatch);
        return Ok(RepayPlan {
            list,
            debt: 0,
            reserved: 0,
            record_exists: false,
            pay: 0,
            caller_bump: 0,
        });
    }
    // The core build has no credit line, so nothing it runs sets the
    // marker: a marker a full build left refuses the deposit, before any
    // token moves.
    #[cfg(not(feature = "borrow-auction"))]
    return err!(SettlementError::DebtAccountsMismatch);
    #[cfg(feature = "borrow-auction")]
    return plan_line_repay(d, list, list_ai, remaining, amount, cash_after);
}

/// `plan_repay` for a trader whose debt marker is set: the line accounts
/// checked and the repayment worked out.
#[cfg(feature = "borrow-auction")]
fn plan_line_repay<'info>(
    d: &PooledDepositFundingQuote<'info>,
    list: Box<FundingCollateral>,
    list_ai: &AccountInfo<'info>,
    remaining: &[AccountInfo<'info>],
    amount: u64,
    cash_after: i128,
) -> Result<RepayPlan> {
    require!(
        remaining.len() == DEPOSIT_DEBT_ACCOUNTS,
        SettlementError::DebtAccountsMismatch
    );
    let [program, caller, config_ai, pool_ai, pool_vault, pull, record_ai, rent_payer] = remaining
    else {
        return err!(SettlementError::DebtAccountsMismatch);
    };
    // No debt account repeats another, or any deposit account, except that
    // the rent payer may be the depositing owner: the owner's consent pays
    // for its line record, and only ever receives lamports on a close.
    let mut keys: Vec<Pubkey> = d.to_account_infos().iter().map(|x| x.key()).collect();
    keys.push(list_ai.key());
    let rent_payer_is_owner = rent_payer.key() == d.owner.key();
    keys.extend(
        remaining[..DEPOSIT_DEBT_ACCOUNTS - 1]
            .iter()
            .map(|x| x.key()),
    );
    if !rent_payer_is_owner {
        keys.push(rent_payer.key());
    }
    for (i, k) in keys.iter().enumerate() {
        require!(!keys[..i].contains(k), ClearingError::Dependencies);
    }
    let line = check_repay_accounts(
        &RepayAccounts {
            program,
            caller,
            config: config_ai,
            debt_pool: pool_ai,
            pool_vault,
            pull,
            record: record_ai,
            rent_payer,
            trader_account: &d.trader_account.to_account_info(),
            vega_settlement_vault: &d.vault_token_account,
            settlement_mint: &d.quote_mint,
            token_program: &d.token_program,
            vault_authority: &d.vault_authority,
        },
        &d.vega_state.settlement_mint,
    )?;
    let pay = repay_amount(amount, cash_after, d.cash.carry, line.debt)?;
    Ok(RepayPlan {
        list,
        debt: line.debt,
        reserved: line.reserved,
        record_exists: line.record_exists,
        pay,
        caller_bump: line.caller_bump,
    })
}

/// Runs after the deposit has been credited (`deposit_apply`) and the loss
/// reconciled: repays `plan.pay` by CPI and books it. See the module docs.
/// `list_ai` and `remaining` are the accounts `plan_repay` checked.
#[cfg(feature = "borrow-auction")]
#[inline(never)]
pub(crate) fn repay_from_deposit<'info>(
    d: &mut PooledDepositFundingQuote<'info>,
    list_ai: &AccountInfo<'info>,
    remaining: &[AccountInfo<'info>],
    amount: u64,
    plan: RepayPlan,
    (credited, normalised): (u128, &crate::math::share_ledger::Normalised),
    vault_authority_bump: u8,
) -> Result<()> {
    let RepayPlan {
        mut list,
        debt,
        reserved,
        record_exists,
        pay,
        caller_bump,
    } = plan;
    if !list.has_debt {
        return Ok(());
    }
    let [program, caller, config_ai, pool_ai, pool_vault, pull, record_ai, rent_payer] = remaining
    else {
        return err!(SettlementError::DebtAccountsMismatch);
    };
    let (pool, trader) = (d.pool.key(), d.trader_account.key());
    let overflow = || error!(VegaError::MathOverflow);
    // The USD loss the deposit's shares cleared at the rate (the deposit's
    // normalise); the repayment below only takes the shares left after it.
    let loss_covered = normalised.usd_cleared;
    let mut repaid = Repaid {
        debt_after: debt,
        reserved_after: reserved,
        ..Repaid::default()
    };
    if pay > 0 {
        repaid = repay_line(
            &RepayAccounts {
                program,
                caller,
                config: config_ai,
                debt_pool: pool_ai,
                pool_vault,
                pull,
                record: record_ai,
                rent_payer,
                trader_account: &d.trader_account.to_account_info(),
                vega_settlement_vault: &d.vault_token_account,
                settlement_mint: &d.quote_mint,
                token_program: &d.token_program,
                vault_authority: &d.vault_authority,
            },
            &d.vega_state.settlement_mint,
            caller_bump,
            vault_authority_bump,
            pay,
            debt,
            RepaySource::TraderUsdaf,
        )?;
        book_repayment(&mut d.cash, &mut d.pool, &mut d.vault_ledger, pay)?;
    }
    let Repaid {
        fee_paid,
        interest_paid,
        principal_paid,
        debt_after,
        reserved_after,
        ..
    } = repaid;
    if !debt_margin::line_marks_debt(debt_after, reserved_after) {
        list.has_debt = false;
        emit!(DebtMarkerCleared {
            pool,
            trader_account: trader,
            record_closed: !record_exists,
        });
        store_owned(list_ai, &*list)?;
    }
    // In shares: credited, less what the loss took, less what the line got
    // (one share per USD atom until the debt path takes the rate). Shares
    // held before the deposit (beside a USD loss a deposit left while the
    // rate was Broken) also pay the loss and the line, so the deposit may
    // add no free shares at all: 0, not an underflow.
    let scale = BASE_SCALE as u128;
    let paid_units = u128::from(pay).checked_mul(scale).ok_or_else(overflow)?;
    let free_added = credited
        .saturating_sub(normalised.shares_debited)
        .saturating_sub(paid_units);
    emit!(DepositRepaidDebt {
        pool,
        trader_account: trader,
        deposit: amount,
        loss_covered,
        interest_paid,
        principal_paid,
        free_added,
        debt_after,
        record_closed: !record_exists,
        fee_paid,
    });
    Ok(())
}

/// vega-liquidity's accounts for one line repayment, with Vega's USDaf
/// vault, mint, token program and vault authority that fund it. Shared by
/// the deposit and the voluntary collateral sale, so both repay the same
/// way.
#[cfg(feature = "borrow-auction")]
pub(crate) struct RepayAccounts<'a, 'info> {
    pub(crate) program: &'a AccountInfo<'info>,
    pub(crate) caller: &'a AccountInfo<'info>,
    pub(crate) config: &'a AccountInfo<'info>,
    pub(crate) debt_pool: &'a AccountInfo<'info>,
    pub(crate) pool_vault: &'a AccountInfo<'info>,
    pub(crate) pull: &'a AccountInfo<'info>,
    pub(crate) record: &'a AccountInfo<'info>,
    pub(crate) rent_payer: &'a AccountInfo<'info>,
    pub(crate) trader_account: &'a AccountInfo<'info>,
    pub(crate) vega_settlement_vault: &'a AccountInfo<'info>,
    pub(crate) settlement_mint: &'a AccountInfo<'info>,
    pub(crate) token_program: &'a AccountInfo<'info>,
    pub(crate) vault_authority: &'a AccountInfo<'info>,
}

/// The trader's line as a repayment reads it, before any write.
#[derive(Clone, Copy, Debug, Default)]
#[cfg(feature = "borrow-auction")]
pub(crate) struct RepayLine {
    /// What the line owes to now (principal, interest, reservation fee,
    /// each rounded up), USDaf atoms; 0 without a record.
    pub(crate) debt: u64,
    /// The funded reservation R (0 without a record).
    pub(crate) reserved: u64,
    pub(crate) record_exists: bool,
    /// What the line record still shows written off for the trader's
    /// liquidations, USDaf atoms (0 without a record): the most
    /// vega-liquidity's `recover_lender_loss` accepts.
    pub(crate) lender_loss_recorded: u64,
    /// Bump of Vega's caller PDA, which signs the repay CPI.
    pub(crate) caller_bump: u8,
    /// vega-liquidity would accept a liquidation's repayment and auction fee
    /// now: not paused (globally or its debt path) and its liquidation
    /// switch on (`LiquidityConfig::require_debt_open`,
    /// `require_liquidation_use`).
    pub(crate) liquidation_path_open: bool,
}

/// Every account a repayment passes is the canonical one for `settlement_mint`
/// and the trader (`LiquidityBinding`), and the four it writes are writable
/// (`Dependencies`). Reads what the line owes now exactly as
/// vega-liquidity's `repay` will size it. Nothing is written.
#[inline(never)]
#[cfg(feature = "borrow-auction")]
pub(crate) fn check_repay_accounts(
    a: &RepayAccounts,
    settlement_mint: &Pubkey,
) -> Result<RepayLine> {
    let trader = a.trader_account.key();
    let config = debt_margin::load_config(a.config, settlement_mint)?;
    let debt_pool = debt_margin::load_pool(a.debt_pool, settlement_mint)?;
    let record = debt_margin::load_record(a.record, &a.debt_pool.key(), &trader)?;
    let (caller_key, caller_bump) =
        Pubkey::find_program_address(&[VEGA_LIQUIDITY_CALLER_SEED], &crate::ID);
    let pull_key = Pubkey::find_program_address(
        &[PULL_AUTHORITY_SEED, a.debt_pool.key().as_ref()],
        &debt_margin::liquidity_program(),
    )
    .0;
    require!(
        a.program.key() == debt_margin::liquidity_program()
            && a.program.executable
            && a.caller.key() == caller_key
            && config.vega_caller == caller_key
            && config.vega_settlement_vault == a.vega_settlement_vault.key()
            && config.settlement_token_program == a.token_program.key()
            && debt_pool.vault == a.pool_vault.key()
            && a.pull.key() == pull_key
            && record
                .as_ref()
                .is_none_or(|r| r.rent_payer == a.rent_payer.key()),
        SettlementError::LiquidityBinding
    );
    require!(
        a.debt_pool.is_writable
            && a.pool_vault.is_writable
            && a.record.is_writable
            && a.rent_payer.is_writable,
        ClearingError::Dependencies
    );
    let now = Clock::get()?.unix_timestamp;
    let (debt, reserved) = match record.as_ref() {
        Some(r) => (
            debt_margin::current_owed(&config, &debt_pool, r, now)?,
            r.reserved,
        ),
        None => (0, 0),
    };
    Ok(RepayLine {
        debt,
        reserved,
        record_exists: record.is_some(),
        lender_loss_recorded: record.as_ref().map_or(0, |r| r.lender_loss_recorded),
        caller_bump,
        liquidation_path_open: config.require_debt_open().is_ok()
            && config.require_liquidation_use().is_ok(),
    })
}

/// What one repayment paid and left: the split vega-liquidity booked, and
/// what the line owes and holds reserved afterwards.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg(feature = "borrow-auction")]
pub(crate) struct Repaid {
    pub(crate) fee_paid: u64,
    pub(crate) interest_paid: u64,
    pub(crate) principal_paid: u64,
    pub(crate) debt_after: u64,
    pub(crate) reserved_after: u64,
    /// Drawn principal P left on the record.
    pub(crate) principal_after: u64,
}

/// Repays `pay` (> 0, at most `debt`, what the line owed before) from
/// Vega's USDaf vault by CPI with `source` (the trader's own repayment,
/// `TraderUsdaf`, or a liquidation's, `Liquidation`, which vega-liquidity
/// gates on its debt pause and liquidation switch), and re-reads what the
/// CPI changed: exactly `pay` left the vault, the allowance is spent, the
/// record still exists (a line record is never closed) and owes exactly
/// `pay` less, booked whole as fee, interest and principal (`RepayMismatch`
/// otherwise). The caller books the cash, pool and vault-ledger side
/// (`book_repayment`). `a` must have passed `check_repay_accounts`.
#[inline(never)]
#[cfg(feature = "borrow-auction")]
pub(crate) fn repay_line<'info>(
    a: &RepayAccounts<'_, 'info>,
    settlement_mint: &Pubkey,
    caller_bump: u8,
    vault_authority_bump: u8,
    pay: u64,
    debt: u64,
    source: RepaySource,
) -> Result<Repaid> {
    let overflow = || error!(VegaError::MathOverflow);
    let trader = a.trader_account.key();
    let pool_before = debt_margin::load_pool(a.debt_pool, settlement_mint)?;
    let vault_before = spl::token_account_amount(&a.vega_settlement_vault.try_borrow_data()?)?;
    spl::spl_approve_signed(
        a.token_program,
        a.vega_settlement_vault,
        a.pull,
        a.vault_authority,
        pay,
        vault_authority_bump,
    )?;
    repay_cpi(a, caller_bump, pay, source)?;
    let data = a.vega_settlement_vault.try_borrow_data()?;
    require_vault_repaid(
        vault_before,
        spl::token_account_amount(&data)?,
        spl::token_account_delegate(&data)?.is_some(),
        pay,
    )?;
    drop(data);
    let pool_now: DebtPool = debt_margin::load_pool(a.debt_pool, settlement_mint)?;
    let record_now = debt_margin::load_record(a.record, &a.debt_pool.key(), &trader)?
        .ok_or_else(|| error!(SettlementError::RepayMismatch))?;
    // The CPI accrued the pool and the record to now, so this is the same
    // reading `check_repay_accounts` made, after the payment.
    let debt_after = pool_now.record_owed(&record_now)?;
    require_debt_repaid(debt, debt_after, pay)?;
    // The split is what vega-liquidity booked, not a copy of its rule.
    let paid = |after: u64, before: u64| after.checked_sub(before).ok_or_else(overflow);
    let fee_paid = paid(pool_now.total_fee_repaid, pool_before.total_fee_repaid)?;
    let interest_paid = paid(
        pool_now.total_interest_repaid,
        pool_before.total_interest_repaid,
    )?;
    let principal_paid = paid(
        pool_now.total_repaid_principal,
        pool_before.total_repaid_principal,
    )?;
    require_repay_split(fee_paid, interest_paid, principal_paid, pay)?;
    Ok(Repaid {
        fee_paid,
        interest_paid,
        principal_paid,
        debt_after,
        reserved_after: record_now.reserved,
        principal_after: record_now.principal_outstanding,
    })
}

/// The repaid atoms leave the trader's cross cash, the pool's aggregate
/// cash and the USDaf custody mirror together.
#[cfg(feature = "borrow-auction")]
pub(crate) fn book_repayment(
    cash: &mut FundingCash,
    pool: &mut CashPool,
    ledger: &mut VaultLedger,
    pay: u64,
) -> Result<()> {
    let overflow = || error!(VegaError::MathOverflow);
    let units = i128::from(pay)
        .checked_mul(BASE_SCALE)
        .ok_or_else(overflow)?;
    let balance = cash
        .par_balance()?
        .checked_sub(units)
        .ok_or_else(overflow)?;
    cash.set_par_balance(pool, balance)?;
    let aggregate = pool
        .par_aggregate()?
        .checked_sub(units)
        .ok_or_else(overflow)?;
    pool.set_par_aggregate(aggregate)?;
    ledger.total_deposited = ledger
        .total_deposited
        .checked_sub(pay)
        .ok_or_else(overflow)?;
    ledger.total_claimed = ledger.total_claimed.checked_sub(pay).ok_or_else(overflow)?;
    Ok(())
}

/// USDaf atoms paid into Vega's vault that become the trader's cross cash,
/// on a caller's working copy of the cash and the pool's aggregate cash
/// (cash units), for a step that writes them back itself: both and the
/// custody mirror (deposited and claimed) rise by `atoms`. One share atom
/// per USD atom: the cover's draw, until the debt pool converts at the rate.
#[cfg(feature = "borrow-auction")]
pub(crate) fn book_cash_credit_to(
    cash: &mut i128,
    aggregate: &mut i128,
    ledger: &mut VaultLedger,
    atoms: u64,
) -> Result<()> {
    let overflow = || error!(VegaError::MathOverflow);
    let units = i128::from(atoms)
        .checked_mul(BASE_SCALE)
        .ok_or_else(overflow)?;
    *cash = cash.checked_add(units).ok_or_else(overflow)?;
    *aggregate = aggregate.checked_add(units).ok_or_else(overflow)?;
    ledger.total_deposited = ledger
        .total_deposited
        .checked_add(atoms)
        .ok_or_else(overflow)?;
    ledger.total_claimed = ledger
        .total_claimed
        .checked_add(atoms)
        .ok_or_else(overflow)?;
    Ok(())
}

/// The repayment: Vega's caller PDA signs (vega-liquidity checks the
/// signature itself, so the caller's meta is marked signer here, as for the
/// borrow); the pull authority spends the allowance just approved.
#[inline(never)]
#[cfg(feature = "borrow-auction")]
fn repay_cpi<'info>(
    a: &RepayAccounts<'_, 'info>,
    caller_bump: u8,
    pay: u64,
    source: RepaySource,
) -> Result<()> {
    use anchor_lang::{InstructionData, ToAccountInfos, ToAccountMetas};
    let accounts = vega_liquidity::cpi::accounts::Repay {
        config: a.config.clone(),
        vega_caller: a.caller.clone(),
        debt_pool: a.debt_pool.clone(),
        pool_vault: a.pool_vault.clone(),
        repay_pull: a.pull.clone(),
        trader_account: a.trader_account.clone(),
        borrow_record: a.record.clone(),
        rent_payer: a.rent_payer.clone(),
        vega_settlement_vault: a.vega_settlement_vault.clone(),
        settlement_mint: a.settlement_mint.clone(),
        token_program: a.token_program.clone(),
    };
    let mut metas = accounts.to_account_metas(None);
    for m in metas.iter_mut().filter(|m| m.pubkey == a.caller.key()) {
        m.is_signer = true;
    }
    let ix = anchor_lang::solana_program::instruction::Instruction {
        program_id: debt_margin::liquidity_program(),
        accounts: metas,
        data: vega_liquidity::instruction::Repay {
            args: RepayArgs {
                interface_version: INTERFACE_VERSION,
                max_amount: pay,
                source,
            },
        }
        .data(),
    };
    let mut infos = accounts.to_account_infos();
    infos.push(a.program.clone());
    let seeds: &[&[u8]] = &[VEGA_LIQUIDITY_CALLER_SEED, &[caller_bump]];
    anchor_lang::solana_program::program::invoke_signed(&ix, &infos, &[seeds]).map_err(Into::into)
}

/// After the repay CPI, Vega's vault holds exactly `pay` atoms less and no
/// allowance is left (`RepayMismatch`). A backstop: vega-liquidity pulls
/// exactly the approved amount, so it never fails while that holds.
#[cfg(feature = "borrow-auction")]
pub(crate) fn require_vault_repaid(
    vault_before: u64,
    vault_after: u64,
    delegate_left: bool,
    pay: u64,
) -> Result<()> {
    let expected = vault_before
        .checked_sub(pay)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    require!(
        vault_after == expected && !delegate_left,
        SettlementError::RepayMismatch
    );
    Ok(())
}

/// After the repay CPI, the line owes exactly `pay` less: principal,
/// interest and reservation fee together (`RepayMismatch`). `pay` never
/// exceeds what it owed (`plan_repay`); a backstop like the others.
#[cfg(feature = "borrow-auction")]
pub(crate) fn require_debt_repaid(debt: u64, debt_after: u64, pay: u64) -> Result<()> {
    require!(
        debt.checked_sub(pay) == Some(debt_after),
        SettlementError::RepayMismatch
    );
    Ok(())
}

/// vega-liquidity booked all of `pay` as reservation fee, interest and
/// principal (`RepayMismatch`). A backstop like the others.
#[cfg(feature = "borrow-auction")]
pub(crate) fn require_repay_split(
    fee_paid: u64,
    interest_paid: u64,
    principal_paid: u64,
    pay: u64,
) -> Result<()> {
    require!(
        fee_paid
            .checked_add(interest_paid)
            .and_then(|v| v.checked_add(principal_paid))
            == Some(pay),
        SettlementError::RepayMismatch
    );
    Ok(())
}

// The repayment under test is built only with the line.
#[cfg(all(test, feature = "borrow-auction"))]
mod tests;
