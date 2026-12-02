//! Both sale fees on a forced uncovered-loss lot, as on every
//! forced lot: the sale liquidation fee to the insurance fund and the
//! auction fee to the debt pool, each `ceil(loss × bps / 10,000)` on the
//! loss the lot opened for (`open_forced_collateral_sale`), added to the
//! lot's target and recorded on the trader's cash account
//! (`FundingCash::forced_lot_liquidation_fee_due`,
//! `forced_lot_auction_fee_due`).
//!
//! A purchase's payment (sUSDaf share atoms) pays the loss first (it is
//! credited to the trader's shares, which absorb the USD loss at the rate);
//! what is left pays the sale liquidation fee (`ceil(fee / R)` share atoms
//! to the insurance fund), then the auction fee (to the debt pool, one share
//! atom per USD atom until the pool converts at the rate), then stays as
//! the trader's shares. The fee dues stay USD. Each fee leaves Vega's sUSDaf
//! settlement vault in share atoms, measured on both sides, and is booked
//! against the trader's shares, the pool's aggregate shares and the custody
//! mirror in the same instruction. While vega-liquidity
//! refuses the auction fee (its debt path or program paused, or its
//! liquidation switch off) the fee stays in the trader's cash, locked on the
//! lot's mint, until `apply_locked_proceeds` pays it. What the lot ends
//! without raising (sold out, cancelled or taken over) is waived: a fee never
//! creates a debt.
//!
//! While a fee is due, a purchase passes five fee accounts after its other
//! remaining accounts: the insurance fund (writable), its vault (writable),
//! the debt pool (writable), its vault (writable) and its repay pull
//! authority. The debt pool may repeat the one the debt marker's accounts
//! already name; nothing else may repeat (`Dependencies`).
use crate::instructions::admin::clearing_funding_state::store_owned;
use crate::instructions::liquidation::insurance_fund::bind_pool_insurance_fund;
use crate::{
    clearing_core::ClearingError,
    errors::{SettlementError, VegaError},
    events::SaleProceedsLocked,
    instructions::auction::liquidation_sale::{
        pay_auction_fee, transfer_to_insurance_vault, AuctionFeeAccounts, Waterfall,
    },
    instructions::auction::LotCpi,
    instructions::debt::debt_margin,
    instructions::debt::deposit_repay::book_repayment,
    instructions::liquidation::rate_paths::debit_share_atoms,
    math::sale_shares::{pay_in_order_at, DuePart},
    state::{
        funding::{CashPool, FundingCash},
        FundingCollateral, InsuranceFund, VaultLedger,
    },
};
use anchor_lang::prelude::*;
use vega_liquidity::constants::PULL_AUTHORITY_SEED;

/// The fee accounts a purchase passes while a fee is due.
pub(crate) const UNCOVERED_FEE_ACCOUNTS: usize = 5;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// The two fees the trader's open uncovered-loss lot still has to raise,
/// USDaf atoms.
pub(crate) fn fees_due(cash: &FundingCash) -> Result<u64> {
    cash.forced_lot_liquidation_fee_due
        .checked_add(cash.forced_lot_auction_fee_due)
        .ok_or_else(overflow)
}

/// Clears both dues: the lot ended, so what it did not raise is waived.
pub(crate) fn waive_fees(cash: &mut FundingCash) {
    cash.forced_lot_liquidation_fee_due = 0;
    cash.forced_lot_auction_fee_due = 0;
}

/// `rest` share atoms (the payment less what the loss took) split at
/// `rate` into the sale liquidation fee (`ceil(fee / R)` atoms; paid short,
/// it takes every atom left and is credited with their value rounded
/// down), then the auction fee
/// (owed to the debt pool: one share atom per USD atom until the pool
/// converts at the rate itself), each at most its due (USD atoms).
pub(crate) fn split_fees(
    rest: u64,
    liquidation_fee_due: u64,
    auction_fee_due: u64,
    rate: u64,
) -> Result<([DuePart; 2], u64)> {
    pay_in_order_at(
        rest,
        [
            (liquidation_fee_due, rate),
            (auction_fee_due, crate::math::share_ledger::DEBT_POOL_RATE),
        ],
    )
}

/// Splits the fee accounts off the end of `remaining` while a fee is due
/// (`DebtAccountsMismatch` when they cannot be there).
pub(crate) fn split_fee_tail<'b, 'info>(
    remaining: &'b [AccountInfo<'info>],
    due: bool,
) -> Result<(&'b [AccountInfo<'info>], &'b [AccountInfo<'info>])> {
    if !due {
        return Ok((remaining, &remaining[..0]));
    }
    let at = remaining
        .len()
        .checked_sub(UNCOVERED_FEE_ACCOUNTS)
        .ok_or_else(|| error!(SettlementError::DebtAccountsMismatch))?;
    Ok(remaining.split_at(at))
}

/// The fee accounts, bound before anything moves.
pub(crate) struct UncoveredFeeAccounts<'a, 'info> {
    pub(crate) fund: &'a AccountInfo<'info>,
    pub(crate) fund_vault: &'a AccountInfo<'info>,
    pub(crate) fund_authority: Pubkey,
    pub(crate) debt_pool: &'a AccountInfo<'info>,
    pub(crate) pool_vault: &'a AccountInfo<'info>,
    pub(crate) pull: &'a AccountInfo<'info>,
    /// vega-liquidity would take the auction fee now.
    pub(crate) path_open: bool,
}

/// Binds the fee accounts: none repeats a named account (`named`), another
/// remaining account (`earlier`) or another fee account, except that the
/// debt pool may be the debt pool `earlier` names (`Dependencies`); the
/// insurance fund is the pool's at its canonical address with that vault
/// and the USDaf mint (`Binding`); the debt pool is the USDaf one, the
/// vault its vault and the pull authority its own (`LiquidityBinding`); the
/// four written are writable (`Dependencies`). Reads whether vega-liquidity
/// takes the auction fee now from its config.
#[inline(never)]
pub(crate) fn check_fee_tail<'a, 'info>(
    named: &[Pubkey],
    earlier: &[AccountInfo<'info>],
    tail: &'a [AccountInfo<'info>],
    pool: &Pubkey,
    settlement_mint: &Pubkey,
    liquidity_config: &AccountInfo<'info>,
) -> Result<UncoveredFeeAccounts<'a, 'info>> {
    let [fund, fund_vault, debt_pool, pool_vault, pull] = tail else {
        return err!(SettlementError::DebtAccountsMismatch);
    };
    let earlier_keys: Vec<Pubkey> = earlier.iter().map(|x| x.key()).collect();
    for (i, ai) in tail.iter().enumerate() {
        let k = ai.key();
        let may_repeat = i == 2 && earlier_keys.contains(&k);
        require!(
            !named.contains(&k)
                && (may_repeat || !earlier_keys.contains(&k))
                && !tail[..i].iter().any(|x| x.key() == k),
            ClearingError::Dependencies
        );
    }
    require!(
        fund.is_writable && fund_vault.is_writable && debt_pool.is_writable && pool_vault.is_writable,
        ClearingError::Dependencies
    );
    let fund_authority =
        bind_pool_insurance_fund(fund, fund_vault, pool, settlement_mint)?.authority;
    let config = debt_margin::load_config(liquidity_config, settlement_mint)?;
    let debt = debt_margin::load_pool(debt_pool, settlement_mint)?;
    let (pull_key, _) = Pubkey::find_program_address(
        &[PULL_AUTHORITY_SEED, debt_pool.key().as_ref()],
        &debt_margin::liquidity_program(),
    );
    require!(
        debt.vault == pool_vault.key() && pull.key() == pull_key,
        SettlementError::LiquidityBinding
    );
    Ok(UncoveredFeeAccounts {
        fund,
        fund_vault,
        fund_authority,
        debt_pool,
        pool_vault,
        pull,
        path_open: config.require_debt_open().is_ok() && config.require_liquidation_use().is_ok(),
    })
}

/// The accounts of the purchase that moves the fees.
pub(crate) struct FeePayment<'a, 'info> {
    pub(crate) fees: &'a UncoveredFeeAccounts<'a, 'info>,
    pub(crate) trader_account: &'a AccountInfo<'info>,
    pub(crate) vega_settlement_vault: &'a AccountInfo<'info>,
    pub(crate) settlement_mint: &'a AccountInfo<'info>,
    pub(crate) token_program: &'a AccountInfo<'info>,
    pub(crate) vault_authority: &'a AccountInfo<'info>,
    pub(crate) lot_cpi: LotCpi<'a, 'info>,
}

/// Pays what the loss left of a payment (`rest`, share atoms) to the two
/// fees at `rate` (`split_fees`), in order, at most each due, each taken
/// from the trader's shares and the custody mirror together; the auction
/// fee is locked on `mint` instead while vega-liquidity refuses it. Lowers the dues by what
/// was raised. Returns the split (the loan part is always 0).
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn pay_uncovered_fees<'info>(
    p: &FeePayment<'_, 'info>,
    cash: &mut FundingCash,
    pool: &mut CashPool,
    ledger: &mut VaultLedger,
    funding_collateral: &mut FundingCollateral,
    mint: &Pubkey,
    rest: u64,
    rate: u64,
    vault_authority_bump: u8,
) -> Result<Waterfall> {
    let ([liquidation_fee, auction_fee], surplus) = split_fees(
        rest,
        cash.forced_lot_liquidation_fee_due,
        cash.forced_lot_auction_fee_due,
        rate,
    )?;
    let auction_fee = auction_fee.usd;
    let accounts = AuctionFeeAccounts {
        debt_pool: p.fees.debt_pool,
        pool_vault: p.fees.pool_vault,
        pull: p.fees.pull,
        trader_account: p.trader_account,
        vega_settlement_vault: p.vega_settlement_vault,
        settlement_mint: p.settlement_mint,
        token_program: p.token_program,
        vault_authority: p.vault_authority,
    };
    if liquidation_fee.atoms > 0 {
        transfer_to_insurance_vault(
            &accounts,
            p.fees.fund_vault,
            p.fees.fund_authority,
            liquidation_fee.atoms,
            vault_authority_bump,
        )?;
        debit_share_atoms(cash, pool, ledger, liquidation_fee.atoms)?;
        let mut fund = InsuranceFund::try_deserialize(&mut p.fees.fund.try_borrow_data()?.as_ref())?;
        fund.credit_sale_fee(liquidation_fee.atoms)?;
        store_owned(p.fees.fund, &fund)?;
        cash.forced_lot_liquidation_fee_due = cash
            .forced_lot_liquidation_fee_due
            .checked_sub(liquidation_fee.usd)
            .ok_or_else(overflow)?;
    }
    let locked = auction_fee > 0 && !p.fees.path_open;
    if auction_fee > 0 {
        if locked {
            // Held in the trader's cash for `apply_locked_proceeds`, as a
            // liquidation lot holds it: a fee with no loan part.
            funding_collateral.lock_proceeds(mint, auction_fee, auction_fee)?;
            emit!(SaleProceedsLocked {
                trader_account: cash.trader_account,
                mint: *mint,
                loan: 0,
                auction_fee,
            });
        } else {
            pay_auction_fee(&accounts, &p.lot_cpi, auction_fee, vault_authority_bump)?;
            book_repayment(cash, pool, ledger, auction_fee)?;
        }
        cash.forced_lot_auction_fee_due = cash
            .forced_lot_auction_fee_due
            .checked_sub(auction_fee)
            .ok_or_else(overflow)?;
    }
    Ok(Waterfall {
        loan: 0,
        liquidation_fee: liquidation_fee.usd,
        liquidation_fee_atoms: liquidation_fee.atoms,
        auction_fee,
        surplus,
        locked,
        ..Waterfall::default()
    })
}

#[cfg(test)]
mod tests;
