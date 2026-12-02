//! `withdraw_funding_collateral`: the trader owner takes a non-USDaf registry
//! token back from its vault, in any entry status.
//!
//! Refused while the trader has an uncovered (pending) loss: that collateral
//! is what a later borrow or sale would cover the loss with. Units an open
//! auction lot holds (`locked_in_lot`) never leave this way; they still count
//! in full toward margin until a buyer takes them. While
//! `ProtocolConfig.collateral_margin` is on and the trader has an open
//! position, the collateral counts toward margin, so the trader's cross
//! equity must still cover the initial margin of every position with the
//! withdrawn amount taken out. Otherwise the token counts 0 and taking it out
//! cannot change any health check, so none is made.
//!
//! A trader with debt-pool debt (`FundingCollateral::has_debt`) is checked
//! the same way whatever the switch, with the debt counted as a liability.
//! While `ProtocolConfig.collateral_recognition` is on, the collateral left
//! counts at most the trader's credit line (`math::collateral::recognized`).
//!
//! Remaining accounts, only when collateral counts or the trader has debt:
//! one (PerpMarket, oracle, FundingMarket) triple per position, sorted by
//! market; when collateral counts, one (CollateralAsset, oracle) pair per
//! other held mint, sorted by mint, then the withdrawn mint's price account
//! (its entry is the instruction's own `collateral_asset`); then, when the
//! trader's line record is needed (`debt_margin::line_required`: debt, or
//! recognition on and collateral counting), vega-liquidity's config, debt
//! pool and the trader's borrow record. Otherwise none (9218).
use crate::constants::{
    FUNDING_PORTFOLIO_SEED, TRADER_SEED, VAULT_AUTHORITY_SEED, VEGA_STATE_SEED,
};
use crate::{
    clearing_core::ClearingError,
    errors::{CollateralError, SettlementError, VegaError},
    events::FundingCollateralWithdrawn,
    instructions::admin::clearing_funding_state::{
        supported_root, FundingAdmissionError, FUNDING_CASH_SEED, CASH_POOL_SEED,
    },
    instructions::collateral::collateral_custody::{
        distinct_accounts, require_collateral_binding, resize_exact, token_amount,
    },
    instructions::collateral::collateral_value::{
        balance_values, read_collateral_price, read_quotes, withdrawal_collateral, CollateralQuote,
    },
    instructions::debt::debt_margin,
    instructions::settlement::clearing_funding_isolated as compartments,
    instructions::settlement::funded_health::{
        initial_margin_health, require_withdrawal_portfolio, MarketReads,
    },
    // The `__client_accounts_*` / `__cpi_client_accounts_*` modules Anchor
    // generates for the nested `rate` group must be in scope here.
    instructions::settlement::rate_accounts::{
        RateRead, SettlementRateAccounts, SettlementRateAccountsBumps,
        __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
    },
    math::clearing_funding::FundingCashState,
    math::share_ledger,
    spl,
    state::{
        check_mint_decimals,
        funding::{FundingCash, CashPool, FundingPortfolio},
        trader_loss, CollateralAsset, FundingCollateral, ProtocolConfig, TraderAccount, VegaState,
        COLLATERAL_ASSET_SEED, FUNDING_COLLATERAL_SEED, PROTOCOL_CONFIG_SEED,
    },
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct WithdrawFundingCollateral<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [TRADER_SEED, owner.key().as_ref(), &trader_account.account_index.to_le_bytes()],
        bump = trader_account.bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    #[account(
        seeds = [FUNDING_PORTFOLIO_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = portfolio.state.bump,
    )]
    pub portfolio: Box<Account<'info, FundingPortfolio>>,
    /// CHECK: the portfolio's compartment carry companion, checked by `compartments::load_read`.
    pub compartment: UncheckedAccount<'info>,
    #[account(
        mut,
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    #[account(
        mut,
        seeds = [COLLATERAL_ASSET_SEED, vega_state.key().as_ref(), mint.key().as_ref()],
        bump = collateral_asset.bump,
    )]
    pub collateral_asset: Box<Account<'info, CollateralAsset>>,
    /// CHECK: the entry's mint; owner, decimals and freeze authority re-checked in the handler.
    pub mint: UncheckedAccount<'info>,
    /// CHECK: must be the entry's vault, owned by the vault authority.
    #[account(
        mut,
        address = collateral_asset.vault @ CollateralError::CollateralBinding,
    )]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: canonical PDA that owns the vault and signs the transfer.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: UncheckedAccount<'info>,
    /// CHECK: the owner's token account of the mint; checked in the handler.
    #[account(mut)]
    pub trader_token_account: UncheckedAccount<'info>,
    /// CHECK: must be the entry's token program (classic SPL Token).
    #[account(
        address = collateral_asset.token_program @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,
    /// Signs, and receives the rent of a balance entry that reaches zero.
    #[account(mut)]
    pub owner: Signer<'info>,
    pub system_program: Program<'info, System>,
    /// Holds the collateral-margin switch.
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    /// The settlement rate (read-only): a Valid reading is needed only when
    /// the margin check runs (collateral counts or the trader has debt).
    pub rate: SettlementRateAccounts<'info>,
    /// CHECK: the instructions sysvar, by address; read only through the
    /// checked loaders (`kyt_approval::require_approval`).
    #[account(address = anchor_lang::solana_program::sysvar::instructions::ID)]
    pub instructions_sysvar: UncheckedAccount<'info>,
    /// CHECK: the owner wallet's Vega compliance record address,
    /// derived and read by `require_unrestricted`.
    pub restriction: UncheckedAccount<'info>,
}

// Owner-signed non-USDaf withdrawal, refused while paused or while the trader has an
// uncovered loss; margin is rechecked only when collateral counts or the trader has debt.
// Both token balances must move by exactly the amount sent.
pub fn withdraw_funding_collateral<'info>(
    ctx: Context<'_, '_, '_, 'info, WithdrawFundingCollateral<'info>>,
    epoch: u64,
    amount: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    // The wallet's Vega compliance entry, then the compliance approval,
    // before every other check and any write (`KytAccounts::require`). The
    // approval's mint is the collateral entry's (its seeds bind the two).
    let approval = {
        use crate::instructions::collateral::kyt_approval::*;
        let a = &ctx.accounts;
        KytAccounts {
            config: &a.config,
            instructions_sysvar: &a.instructions_sysvar,
            restriction: &a.restriction,
        }
        .require(
            &ApprovalRequest {
                action: KytAction::WithdrawCollateral,
                owner: a.owner.key(),
                mint: a.mint.key(),
                amount,
                token_account: a.trader_token_account.key(),
            },
            Clock::get()?.unix_timestamp,
        )?
    };
    // Refused while the account is held for liquidation or locked in an
    // event: the action would bump `health_seq` (or add risk).
    ctx.accounts.cash.require_not_held(Clock::get()?.unix_timestamp)?;
    // A liquidation fee still owed is paid before anything is withdrawn.
    ctx.accounts.cash.require_no_fee_owed()?;
    let a = ctx.accounts;
    // Both pauses and the root's obligations, as for the USDaf withdrawal.
    supported_root(&a.vega_state)?;
    require_collateral_binding(
        &a.vega_state,
        &a.pool,
        &a.trader_account,
        a.owner.key(),
        &a.funding_collateral,
        &a.collateral_asset,
        epoch,
    )?;
    let (pool, trader) = (a.pool.key(), a.trader_account.key());
    require!(
        a.cash.version == crate::state::funding::FUNDING_CASH_VERSION
            && a.cash.units == 1
            && a.cash.epoch == epoch
            && a.cash.pool == pool
            && a.cash.trader_account == trader
            && (a.portfolio.version == 2 || a.portfolio.version == 3)
            && a.portfolio.units == 1
            && a.portfolio.epoch == epoch
            && a.portfolio.state.pool == pool
            && a.portfolio.state.trader_account == trader,
        FundingAdmissionError::Binding
    );
    require!(amount > 0, VegaError::ZeroAmount);
    let asset = &a.collateral_asset;
    let mint = asset.mint;
    // Only the part no auction lot holds can leave (`CollateralLocked`).
    a.funding_collateral.require_unlocked(&mint, amount)?;
    let carry = compartments::load_read(&a.compartment, &a.portfolio, a.portfolio.key())?;
    let read = a.rate.read(&a.vega_state.key())?;
    // A split balance has a loss only in its USD part, so the loss needs no
    // rate; with one (Valid or the Alarm read) shares beside a loss net.
    let loss = trader_loss(
        share_ledger::loss_view(&a.cash.bucket(), read.any())?,
        a.cash.carry,
        &a.portfolio,
        carry.as_ref().map(|c| &c.isolated_carry),
        None,
    )?;
    require!(loss == 0, CollateralError::CollateralLockedByLoss);
    let mut accounts = a.to_account_infos();
    accounts.extend(ctx.remaining_accounts.iter().cloned());
    distinct_accounts(&accounts, &asset.token_program)?;
    margin_after(a, ctx.remaining_accounts, carry.as_deref(), mint, amount, &read)?;
    require_keys_eq!(
        *a.mint.owner,
        asset.token_program,
        CollateralError::InvalidMint
    );
    // Precision only: a changed freeze authority stops deposits, never withdrawals.
    check_mint_decimals(&a.mint.try_borrow_data()?, asset.decimals)?;
    let before = token_amount(
        &a.vault,
        &asset.token_program,
        mint,
        a.vault_authority.key(),
    )?;
    let destination = token_amount(
        &a.trader_token_account,
        &asset.token_program,
        mint,
        a.owner.key(),
    )?;
    require!(
        before >= asset.total_deposited,
        SettlementError::CustodyMismatch
    );
    let total = asset
        .total_deposited
        .checked_sub(amount)
        .ok_or_else(|| error!(SettlementError::CustodyMismatch))?;
    let vault_after = before
        .checked_sub(amount)
        .ok_or_else(|| error!(SettlementError::CustodyMismatch))?;
    let destination_after = destination
        .checked_add(amount)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;

    // Updated in place: a later failure reverts the whole instruction.
    let shrank = a.funding_collateral.debit(mint, amount)?;
    let balance = a.funding_collateral.balance(&mint);
    spl::transfer_checked_signed(
        &a.token_program.to_account_info(),
        &a.vault.to_account_info(),
        &a.mint.to_account_info(),
        &a.trader_token_account.to_account_info(),
        &a.vault_authority.to_account_info(),
        amount,
        asset.decimals,
        ctx.bumps.vault_authority,
    )?;
    require!(
        token_amount(
            &a.vault,
            &asset.token_program,
            mint,
            a.vault_authority.key()
        )? == vault_after
            && token_amount(
                &a.trader_token_account,
                &asset.token_program,
                mint,
                a.owner.key()
            )? == destination_after,
        SettlementError::CustodyMismatch
    );
    if shrank {
        let len = FundingCollateral::space(a.funding_collateral.balances.len())?;
        resize_exact(
            &a.funding_collateral.to_account_info(),
            &a.owner.to_account_info(),
            &a.system_program.to_account_info(),
            len,
        )?;
    }
    a.collateral_asset.total_deposited = total;
    emit!(FundingCollateralWithdrawn {
        owner: a.owner.key(),
        trader_account: trader,
        pool,
        mint,
        amount,
        balance,
        total_deposited: total,
    });
    // Can worsen health: any health snapshot taken before it is void.
    a.cash.bump_health_seq()?;
    approval.emit_used(trader)
}

/// While collateral counts or the trader has debt-pool debt, cross equity
/// with `amount` of `mint` taken out and the debt charged still covers the
/// initial margin of every position. Otherwise the withdrawal takes no
/// remaining accounts and needs no check.
#[inline(never)]
fn margin_after(
    a: &WithdrawFundingCollateral,
    remaining: &[AccountInfo],
    carry: Option<&crate::state::funding::FundingCompartmentCarry>,
    mint: Pubkey,
    amount: u64,
    read: &RateRead,
) -> Result<()> {
    let p = &a.portfolio;
    let list = withdrawal_collateral(a.config.collateral_margin, p, &a.funding_collateral);
    let has_debt = a.funding_collateral.has_debt;
    if list.is_empty() && !has_debt {
        // The token counts 0 (switch off, or no open position).
        require!(
            remaining.is_empty(),
            CollateralError::CollateralSetIncomplete
        );
        return Ok(());
    }
    // The check values the trader's shares: a Valid reading (Alarm 8001,
    // Broken 8000).
    let rate = read.valid()?;
    // Validate before using the count for any slice/index.
    require_withdrawal_portfolio(p, carry)?;
    let markets_end = 3 * usize::from(p.state.position_count);
    require!(remaining.len() >= markets_end, ClearingError::Dependencies);
    let now = Clock::get()?.unix_timestamp;
    let tail = &remaining[markets_end..];
    let list = &list;
    // While collateral counts: the other held mints' pairs, then the
    // withdrawn mint's price account. Then the debt accounts.
    let (values, debt_accounts) = if list.is_empty() {
        (Vec::new(), tail)
    } else {
        let others: Vec<Pubkey> = list.iter().map(|b| b.mint).filter(|m| *m != mint).collect();
        let split = others.len() * 2 + 1;
        require!(
            tail.len() >= split,
            CollateralError::CollateralSetIncomplete
        );
        let (pairs, oracle) = tail[..split].split_at(others.len() * 2);
        let mut quotes = read_quotes(a.vega_state.key(), &others, pairs, now)?;
        let oracle = &oracle[0];
        require!(
            !oracle.is_writable && !oracle.is_signer && !oracle.executable,
            ClearingError::Dependencies
        );
        let asset = &a.collateral_asset;
        quotes.push(CollateralQuote {
            mint,
            decimals: asset.decimals,
            haircut_bps: asset.haircut_bps,
            share_bps: asset.max_account_share_bps,
            price: read_collateral_price(asset, oracle, now)?,
        });
        quotes.sort_by_key(|q| q.mint);
        (
            balance_values(&quotes, list, Some((mint, amount)))?,
            &tail[split..],
        )
    };
    // Without a required record any trailing account is refused (9218).
    let recognition = a.config.collateral_recognition;
    let [line] = debt_margin::read_debts(
        &a.vega_state.settlement_mint,
        [(
            a.trader_account.key(),
            debt_margin::line_required(has_debt, !list.is_empty(), recognition),
        )],
        recognition,
        debt_accounts,
        now,
    )?;
    initial_margin_health(
        a.vega_state.key(),
        a.pool.key(),
        p,
        FundingCashState {
            cash_numerator: a.cash.bucket().view(rate)?,
            remainder: a.cash.carry,
        },
        carry,
        &remaining[..markets_end],
        &values,
        &line,
        true,
        MarketReads::ReadOnly,
        now,
    )
}
