//! Lists a perp market on a domain-2 pool: its `PerpMarket` settings record,
//! its `FundingMarket` (funding index) and its `FundingBook` (aggregate open
//! interest), created together because the pooled fill needs all three.
//!
//! The pooled path has no vAMM, legacy funding or liquidation fee, so those
//! `PerpMarket` fields stay zero; the fill refuses a market where they are not.
//! The market's index and mark come from the vega-oracle feed it names; the
//! `PerpMarket.published_twap_*` fields stay zero.
//!
//! The listing also writes the market's trading rules (tick, minimum notional,
//! customer cap, fill band, IOC lifetime and designated maker rate) into the
//! rules region at the end of the `PerpMarket` allocation, with status Active
//! and no designated makers.
//!
//! Market names are unique per root: the listing creates the name's
//! `MarketNameReservation`, so a second listing of the same symbol fails when
//! that account already exists.
//!
//! A market is listed only once an ADL key has accepted the role
//! (`AdlKeyNotSet` otherwise): the funding crank has no other signer.
use crate::constants::{PERP_MARKET_SEED, VEGA_STATE_SEED};
use crate::{
    errors::{SettlementError, VegaError},
    events::FundingMarketListed,
    instructions::admin::clearing_funding_state::{
        supported_root, FundingAdmissionError, FUNDING_MARKET_SEED, CASH_POOL_SEED,
    },
    state::{
        funding::{FundingBook, FundingMarket, CashPool},
        market_rules::{self, DesignatedMaker, MarketRules, MarketStatus, MAX_DESIGNATED_MAKERS},
        MarketNameReservation, PerpMarket, VegaState, MARKET_NAME_SEED,
    },
};
use anchor_lang::prelude::*;

pub use crate::constants::FUNDING_BOOK_SEED;

/// The market settings the listing takes. Every other `PerpMarket` field is
/// fixed by the pooled model.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct FundingMarketParams {
    /// Market symbol, zero-padded; it is part of every signed order.
    pub name: [u8; 32],
    pub max_oi_per_side: u64,
    pub funding_period_secs: u32,
    pub taker_fee_ppm: u16,
    pub maker_fee_ppm: i16,
    /// Leverage ceiling in units of 1/10,000 (10,000 = 1x).
    pub max_leverage: u32,
    pub initial_margin_bps: u16,
    pub maintenance_margin_bps: u16,
    pub min_order_size: u64,
    /// Oracle confidence limit in bps of price; 0 uses the program default.
    pub oracle_max_conf_bps: u64,
    /// Oracle and MARK staleness limit in seconds; 0 uses the program default.
    pub oracle_max_staleness_secs: i64,
    /// Price grid step in price atoms: 1, 2 or 5 times a power of ten.
    pub tick_size: u64,
    /// Smallest order notional in USDaf atoms.
    pub min_notional: u64,
    /// One account's position cap as bps of `max_oi_per_side`; 0 = off.
    pub customer_cap_bps: u16,
    /// Largest distance of a fill price from the index, in bps.
    pub max_fill_deviation_bps: u16,
    /// Longest a signed IOC may stay fillable, in seconds.
    pub max_ioc_lifetime_secs: u32,
    /// Maker fee of a designated maker, in the unit of `maker_fee_ppm`;
    /// negative is a rebate.
    pub dmm_maker_fee_ppm: i16,
}

#[derive(Accounts)]
#[instruction(epoch: u64, market_index: u16, interval_end: i64, params: FundingMarketParams)]
pub struct ListFundingMarket<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        init,
        payer = payer,
        space = PerpMarket::LEN,
        seeds = [PERP_MARKET_SEED.as_ref(), market_index.to_le_bytes().as_ref()],
        bump,
    )]
    pub perp_market: Box<Account<'info, PerpMarket>>,
    /// CHECK: the market's vega-oracle price feed; owner, size, layout and
    /// exponent checked in the handler.
    pub oracle: UncheckedAccount<'info>,
    /// Writable: the pool counts its listed markets.
    #[account(
        mut,
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        init,
        payer = payer,
        space = FundingMarket::LEN,
        seeds = [FUNDING_MARKET_SEED, pool.key().as_ref(), perp_market.key().as_ref()],
        bump,
    )]
    pub funding_market: Box<Account<'info, FundingMarket>>,
    #[account(
        init,
        payer = payer,
        space = FundingBook::LEN,
        seeds = [FUNDING_BOOK_SEED, pool.key().as_ref(), perp_market.key().as_ref()],
        bump,
    )]
    pub book: Box<Account<'info, FundingBook>>,
    /// Fails to initialise when another market on this root has the same name.
    #[account(
        init,
        payer = payer,
        space = MarketNameReservation::LEN,
        seeds = [MARKET_NAME_SEED, vega_state.key().as_ref(), &MarketNameReservation::name_hash(&params.name)],
        bump,
    )]
    pub market_name: Box<Account<'info, MarketNameReservation>>,
    pub authority: Signer<'info>,
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
    /// CHECK: the pool's liquidation policy address (it may hold no
    /// account). While liquidation is enabled a new market starts
    /// reduce-only, so no position opens in it before it has a policy row.
    #[account(
        seeds = [crate::constants::LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump,
    )]
    pub liquidation_policy: UncheckedAccount<'info>,
}

/// Bounds the pooled fill and order validation rely on, checked at listing so
/// a listed market can always be traded.
pub(crate) fn validate_params(p: &FundingMarketParams) -> Result<()> {
    let end = p.name.iter().position(|b| *b == 0).unwrap_or(32);
    let symbol = std::str::from_utf8(&p.name[..end])
        .map_err(|_| error!(SettlementError::InvalidMarketListing))?;
    require!(
        crate::instructions::settlement::auth::order::validate_market_symbol(symbol).is_ok()
            && p.name[end..].iter().all(|b| *b == 0),
        SettlementError::InvalidMarketListing
    );
    require!(
        p.taker_fee_ppm <= 10_000
            && (-10_000..=10_000).contains(&p.maker_fee_ppm)
            && (p.maker_fee_ppm >= 0 || i32::from(p.taker_fee_ppm) >= -i32::from(p.maker_fee_ppm)),
        SettlementError::InvalidMarketListing
    );
    require!(
        (100..=10_000).contains(&p.initial_margin_bps)
            && p.maintenance_margin_bps > 0
            && p.maintenance_margin_bps <= p.initial_margin_bps,
        SettlementError::InvalidMarketListing
    );
    // The market margin must never be below the margin its leverage ceiling implies.
    require!(
        (10_000..=1_000_000).contains(&p.max_leverage)
            && u64::from(p.initial_margin_bps) * u64::from(p.max_leverage) >= 100_000_000,
        SettlementError::InvalidMarketListing
    );
    require!(
        p.funding_period_secs > 0 && p.min_order_size > 0 && p.max_oi_per_side > 0,
        SettlementError::InvalidMarketListing
    );
    require!(
        p.oracle_max_conf_bps <= 10_000 && p.oracle_max_staleness_secs >= 0,
        SettlementError::InvalidMarketListing
    );
    // A designated rate above the ordinary maker rate would penalise the
    // designated maker, and a rebate larger than the taker fee would not be
    // backed by the same fill's fee.
    require!(
        p.dmm_maker_fee_ppm <= p.maker_fee_ppm
            && i32::from(p.dmm_maker_fee_ppm) >= -i32::from(p.taker_fee_ppm),
        SettlementError::InvalidMarketListing
    );
    require!(
        listing_rules(p, 0).is_valid(),
        SettlementError::InvalidMarketListing
    );
    Ok(())
}

/// The rules a new listing starts with: Active, revision 0, no designated makers.
pub(crate) fn listing_rules(p: &FundingMarketParams, now: i64) -> MarketRules {
    MarketRules {
        status: MarketStatus::Active,
        status_changed_ts: now,
        tick: p.tick_size,
        min_notional: p.min_notional,
        customer_cap_bps: p.customer_cap_bps,
        max_fill_deviation_bps: p.max_fill_deviation_bps,
        max_ioc_lifetime_secs: p.max_ioc_lifetime_secs,
        dmm_maker_fee_ppm: p.dmm_maker_fee_ppm,
        revision: 0,
        fee_revision: 0,
        designated_count: 0,
        designated: [DesignatedMaker::default(); MAX_DESIGNATED_MAKERS],
        mm_window_base_bps: 0,
        mm_window_start_ts: 0,
    }
}

/// A vega-oracle `PriceFeed` in 6-decimal units. It need not hold a price
/// yet: the feed may not be publishing when the market is listed, and every
/// read checks freshness.
pub(crate) fn validate_oracle(oracle: &AccountInfo) -> Result<()> {
    require!(
        crate::oracle_feed::is_feed_account(oracle),
        VegaError::InvalidOracle
    );
    crate::oracle_feed::check_layout(&oracle.try_borrow_data()?)
}

/// `interval_end` is the genesis funding endpoint. It must be no later than now
/// and at most one funding period old: the fill accepts an index that old, and
/// `publish_funding_interval` continues from exactly `interval_end + period`.
pub fn list_funding_market(
    ctx: Context<ListFundingMarket>,
    epoch: u64,
    market_index: u16,
    interval_end: i64,
    params: FundingMarketParams,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    supported_root(&a.vega_state)?;
    require_keys_eq!(
        a.authority.key(),
        a.vega_state.authority,
        VegaError::Unauthorized
    );
    // Only the ADL key cranks funding, with no fallback. A market listed
    // before one has accepted could not be cranked, and one funding period
    // later its fills, and withdrawals by traders with a position in it, would
    // stop on the stale index. An accepted ADL key can never return to unset,
    // so every listed market has a key that can crank it.
    require!(
        a.vega_state.adl_key() != Pubkey::default(),
        VegaError::AdlKeyNotSet
    );
    let root = a.vega_state.key();
    require!(
        a.vega_state.bump == ctx.bumps.vega_state
            && a.pool.bump == ctx.bumps.pool
            && a.pool.version == crate::state::funding::CASH_POOL_VERSION
            && a.pool.units == 1
            && a.pool.epoch == epoch
            && a.pool.vega_state == root
            && a.pool.quote_mint == a.vega_state.settlement_mint,
        FundingAdmissionError::Binding
    );
    validate_params(&params)?;
    validate_oracle(&a.oracle)?;
    let period = i64::from(params.funding_period_secs);
    let now = Clock::get()?.unix_timestamp;
    let age = now
        .checked_sub(interval_end)
        .ok_or_else(|| error!(FundingAdmissionError::Interval))?;
    require!(age >= 0 && age <= period, FundingAdmissionError::Interval);

    let market = a.perp_market.key();
    a.perp_market.set_inner(PerpMarket {
        vega_state: root,
        market_index,
        name: params.name,
        oracle: a.oracle.key(),
        base_reserves: 0,
        quote_reserves: 0,
        sqrt_k: 0,
        last_mark_price: 0,
        oi_long: 0,
        oi_short: 0,
        max_oi_per_side: params.max_oi_per_side,
        last_funding_rate: 0,
        cumulative_funding_long: 0,
        cumulative_funding_short: 0,
        last_funding_update: 0,
        funding_period_secs: params.funding_period_secs,
        taker_fee_ppm: params.taker_fee_ppm,
        maker_fee_ppm: params.maker_fee_ppm,
        liquidation_fee_bps: 0,
        max_leverage: params.max_leverage,
        initial_margin_bps: params.initial_margin_bps,
        maintenance_margin_bps: params.maintenance_margin_bps,
        min_order_size: params.min_order_size,
        active: true,
        bump: ctx.bumps.perp_market,
        oracle_max_conf_bps: params.oracle_max_conf_bps,
        oracle_max_staleness_secs: params.oracle_max_staleness_secs,
        published_twap_6dec: 0,
        published_twap_ts: 0,
    });
    // `init` allocated the full length with a zero suffix; Anchor's exit
    // rewrites only the prefix, so these bytes are kept.
    let mut rules = listing_rules(&params, now);
    if crate::state::liquidation_policy::read_optional(&a.liquidation_policy)?
        .is_some_and(|p| p.enabled)
    {
        rules.status = MarketStatus::ReduceOnly;
    }
    market_rules::write_rules(
        &mut a.perp_market.to_account_info().try_borrow_mut_data()?,
        &rules,
    )?;
    a.pool.listed_markets = a
        .pool
        .listed_markets
        .checked_add(1)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;

    let pool = a.pool.key();
    a.funding_market.set_inner(FundingMarket {
        version: 2,
        units: 1,
        epoch,
        pool,
        perp_market: market,
        index_numerator: 0,
        sequence: 0,
        interval_end,
        bump: ctx.bumps.funding_market,
    });
    a.book.set_inner(FundingBook {
        version: 2,
        units: 1,
        epoch,
        pool,
        perp_market: market,
        quantity: 0,
        basis_numerator: 0,
        funding_basis_numerator: 0,
        bump: ctx.bumps.book,
    });

    a.market_name.set_inner(MarketNameReservation {
        vega_state: root,
        perp_market: market,
        bump: ctx.bumps.market_name,
    });

    emit!(FundingMarketListed {
        pool,
        perp_market: market,
        market_index,
        name: params.name,
        oracle: a.oracle.key(),
        funding_market: a.funding_market.key(),
        book: a.book.key(),
        epoch,
        interval_end,
        params,
        authority: a.authority.key(),
    });
    Ok(())
}

#[cfg(test)]
mod tests;
