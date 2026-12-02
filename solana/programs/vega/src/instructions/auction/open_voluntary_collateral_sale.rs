//! `open_voluntary_collateral_sale`: the trader's owner puts some of a
//! non-USDaf collateral up for auction, for example to raise USDaf to repay
//! the credit line. Vega locks the units in the trader's collateral list and
//! opens a voluntary lot in vega-liquidity by CPI; buyers take it later at
//! the oracle price less the lot's rising discount.
//!
//! Owner only: an agent key cannot sell the trader's collateral. Refused under
//! the global pause; the soft pause does not block it, since a sale only
//! reduces risk. Refused while the trader has a pending (uncovered) loss,
//! cross or isolated: a forced sale opens one lot per trader at a time and
//! none while any lot of the trader is open, so an owner who could open a
//! lot during a loss could keep reopening lots nobody buys and hold the
//! forced sale back indefinitely. The owner covers the loss first (a
//! deposit) or leaves it to the forced sale. A lot opened before the loss
//! arose is the liquidation key's to cancel (`cancel_collateral_sale`).
//! The collateral may be in any registry status: selling a token only
//! lowers the trader's exposure to it. The locked units still count in full
//! for health until a buyer takes them, and no withdrawal or second lot can
//! use them.
//!
//! Any owner may sell, healthy or not, so no health test is made here: each
//! purchase pays at least the haircut value of the units it takes and must
//! leave the credit line's debt covered by the collateral that stays
//! (`buy_collateral_lot`).
//!
//! vega-liquidity checks its own pauses, auction flag, the market of the
//! mint, and that a non-zero expiry is in the future; its refusals fail this
//! instruction with their own codes.
use crate::constants::{FUNDING_PORTFOLIO_SEED, TRADER_SEED, VEGA_STATE_SEED};
use crate::{
    errors::{CollateralAuctionError, SettlementError, VegaError},
    events::{CollateralSaleKind, CollateralSaleOpened},
    instructions::admin::clearing_funding_state::{
        FundingAdmissionError, FUNDING_CASH_SEED, CASH_POOL_SEED,
    },
    instructions::auction::{load_lot, require_auction_config, require_no_lot, LotCpi},
    instructions::collateral::collateral_custody::require_collateral_binding,
    instructions::settlement::clearing_funding_isolated as compartments,
    state::{
        funding::{FundingCash, CashPool, FundingPortfolio},
        trader_loss, CollateralAsset, FundingCollateral, TraderAccount, VegaState,
        COLLATERAL_ASSET_SEED, FUNDING_COLLATERAL_SEED,
    },
};
use crate::instructions::settlement::rate_accounts::{
    SettlementRateAccounts, SettlementRateAccountsBumps, __client_accounts_settlement_rate_accounts,
    __cpi_client_accounts_settlement_rate_accounts,
};
use anchor_lang::prelude::*;
use vega_liquidity::constants::{
    AUCTION_MARKET_SEED, COLLATERAL_LOT_SEED, INTERFACE_VERSION, VEGA_LIQUIDITY_CALLER_SEED,
};
use vega_liquidity::instructions::OpenLotArgs;
use vega_liquidity::state::LotKind;

#[derive(Accounts)]
#[instruction(epoch: u64, mint: Pubkey)]
pub struct OpenVoluntaryCollateralSale<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// The seller: its address is derived from the signing owner, so only
    /// the owner (never an agent key) can name it.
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
    /// The trader's cross cash, whose negative part is a pending loss.
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// The trader's portfolio: the isolated compartments' losses.
    #[account(
        seeds = [FUNDING_PORTFOLIO_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = portfolio.state.bump,
    )]
    pub portfolio: Box<Account<'info, FundingPortfolio>>,
    /// CHECK: the portfolio's compartment carry companion, checked by `compartments::load_read`.
    pub compartment: UncheckedAccount<'info>,
    /// The trader's collateral list in this pool; the lock is written here.
    #[account(
        mut,
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    /// The registry entry of `mint` (its haircut is snapshotted in the lot).
    #[account(
        seeds = [COLLATERAL_ASSET_SEED, vega_state.key().as_ref(), mint.as_ref()],
        bump = collateral_asset.bump,
    )]
    pub collateral_asset: Box<Account<'info, CollateralAsset>>,
    /// Signs, and pays the lot's rent, which returns to it when the lot closes.
    #[account(mut)]
    pub owner: Signer<'info>,
    /// CHECK: Vega's data-less PDA that signs the CPI; vega-liquidity accepts
    /// only the caller its config names (checked here before the CPI too).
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
    /// CHECK: vega-liquidity's config; checked by `require_auction_config`.
    pub liquidity_config: UncheckedAccount<'info>,
    /// CHECK: the auction market of `mint`, at its canonical vega-liquidity
    /// address and owned by vega-liquidity; vega-liquidity reads it as its
    /// market and refuses it while disabled.
    #[account(
        mut,
        seeds = [AUCTION_MARKET_SEED, mint.as_ref()],
        bump,
        seeds::program = vega_liquidity::ID,
        owner = vega_liquidity::ID @ SettlementError::LiquidityBinding,
    )]
    pub auction_market: UncheckedAccount<'info>,
    /// CHECK: the lot's canonical vega-liquidity address for this trader and
    /// mint; it must hold no account (`require_no_lot`), and vega-liquidity
    /// creates the lot there.
    #[account(
        mut,
        seeds = [COLLATERAL_LOT_SEED, trader_account.key().as_ref(), mint.as_ref()],
        bump,
        seeds::program = vega_liquidity::ID,
    )]
    pub collateral_lot: UncheckedAccount<'info>,
    pub system_program: Program<'info, System>,
    /// The settlement rate the no-loss check reads the cash at. A voluntary
    /// sale is the owner's choice and can wait: it needs a Valid reading
    /// (`SettlementRateAlarm` in Alarm, `SettlementRateUnavailable` while
    /// Broken).
    pub rate: SettlementRateAccounts<'info>,
    /// CHECK: the owner wallet's Vega compliance record address,
    /// derived and read by `require_unrestricted`.
    pub restriction: UncheckedAccount<'info>,
}

/// Locks `quantity` raw units of `mint` and opens a voluntary lot of them.
/// `min_price_6dec` (USD per whole token, 6 decimals; 0 = none) and
/// `expiry_ts` (unix seconds; 0 = none) pass through to the lot.
///
/// Checks, in order: the owner and the other account constraints; funding
/// domain; global pause (`Paused`); supported root (`Unsupported`); pool of
/// `epoch`, trader of the owner, collateral list and registry entry bound
/// (`Binding`, `CollateralBinding`), and `mint` not the USDaf settlement
/// entry (`SettlementAssetRoute`); cash and portfolio of this pool, epoch
/// and trader (`Binding`); `quantity` above 0 (`ZeroAmount`); a Valid
/// settlement rate (`RateSourceInvalid`, `SettlementRateAlarm`,
/// `SettlementRateUnavailable`); the compartment
/// companion canonical (`Binding`); no pending loss, cross or isolated
/// (`PendingLossOpen`); held (`InsufficientCollateral`) and not already
/// locked (`CollateralLocked`); vega-liquidity's config canonical and naming
/// Vega's caller (`LiquidityBinding`); no lot open for this trader and mint
/// (`LotAlreadyOpen`). Then the lock, the CPI `open_lot` (kind Voluntary,
/// target 0, the entry's current haircut) and `CollateralSaleOpened`.
pub fn open_voluntary_collateral_sale(
    ctx: Context<OpenVoluntaryCollateralSale>,
    epoch: u64,
    mint: Pubkey,
    quantity: u64,
    min_price_6dec: u64,
    expiry_ts: i64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    // Refused while the account is held for liquidation or locked in an
    // event: the action would bump `health_seq` (or add risk).
    ctx.accounts.cash.require_not_held(Clock::get()?.unix_timestamp)?;
    let a = ctx.accounts;
    require!(!a.vega_state.global_pause, VegaError::Paused);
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
    // The owner's own choice: a restricted wallet starts nothing. A loss
    // that needs a sale goes to a forced sale, which reads no restriction.
    crate::state::restriction::require_unrestricted(&a.restriction, &a.owner.key())?;
    require!(quantity > 0, VegaError::ZeroAmount);
    let rate = a.rate.read(&a.vega_state.key())?.valid()?;
    let carry = compartments::load_read(&a.compartment, &a.portfolio, a.portfolio.key())?;
    let loss = trader_loss(
        a.cash.bucket().view(rate)?,
        a.cash.carry,
        &a.portfolio,
        carry.as_ref().map(|c| &c.isolated_carry),
        None,
    )?;
    require!(loss == 0, CollateralAuctionError::PendingLossOpen);
    a.funding_collateral.require_unlocked(&mint, quantity)?;
    require_auction_config(
        &a.liquidity_config,
        &a.vega_state.settlement_mint,
        &a.liquidity_caller.key(),
    )?;
    require_no_lot(&a.collateral_lot)?;

    a.funding_collateral.lock_in_lot(&mint, quantity)?;
    let cpi = LotCpi {
        program: &a.liquidity_program,
        config: &a.liquidity_config,
        caller: &a.liquidity_caller,
        caller_bump: ctx.bumps.liquidity_caller,
    };
    cpi.open(
        &a.owner.to_account_info(),
        &a.auction_market,
        &a.trader_account.to_account_info(),
        &a.collateral_lot,
        &a.system_program.to_account_info(),
        OpenLotArgs {
            interface_version: INTERFACE_VERSION,
            kind: LotKind::Voluntary,
            target_proceeds: 0,
            quantity,
            min_price_6dec,
            expiry_ts,
            liquidation_event: Pubkey::default(),
            haircut_bps: a.collateral_asset.haircut_bps,
        },
    )?;
    let lot = load_lot(&a.collateral_lot, &a.trader_account.key(), &mint)?
        .ok_or_else(|| error!(SettlementError::LiquidityBinding))?;
    emit!(CollateralSaleOpened {
        trader_account: a.trader_account.key(),
        mint,
        kind: CollateralSaleKind::Voluntary,
        target: 0,
        quantity,
        oracle_price: 0,
        lot_id: lot.lot_id,
    });
    // Can worsen health: any health snapshot taken before it is void.
    a.cash.bump_health_seq()?;
    Ok(())
}
