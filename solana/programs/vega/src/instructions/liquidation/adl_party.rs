//! What position ADL and loss ADL read of a counterparty or winner: its
//! position in the ADL'd market (live, at the current mark, funding owed
//! counted), its equity and maintenance margin, and its ADL score
//! `U / equity` (both exact units).
//!
//! The party is read whole when that fits the transaction's account limit:
//! its other markets (mark feed and funding index each), its collateral
//! pairs while collateral counts and its line accounts while its line is
//! read, as an ordinary fill reads a party (`rank_whole`). A party too large
//! for that is read through its own fresh `HealthSnapshot` (a party held
//! before or locked in a liquidation of its own is refused before it is
//! read). A snapshot must be complete, taken under the current risk settings and
//! funding publications, younger than the policy's maximum age and in the
//! current UTC hour, and the account must not have changed since
//! (`health_seq`); the ADL'd leg must be listed as a cross leg of the live
//! size, its market's funding interval unchanged and its mark within the
//! policy row's band of the snapshot's anchor. Its equity is the snapshot's,
//! with credits and debits since added (`event_steps::snapshot_equity`) and
//! the ADL'd leg moved from its anchor to the current mark.
//!
//! ADL reads no compliance state or registry record: a restricted wallet's
//! exposure is closed or levied like any other (owner decision: funding,
//! liquidation and ADL keep running for a restricted wallet).
use crate::{
    clearing::BASE_SCALE,
    clearing_core::{complete_local_health, market_union, position, PositionEntry, TrustedMarket},
    errors::{LiquidationError, VegaError},
    instructions::collateral::collateral_value::{cross_equity, FillCollateral},
    instructions::liquidation::begin_liquidation::within_band,
    instructions::liquidation::event_steps::snapshot_equity,
    instructions::liquidation::health_snapshot::snapshot_address,
    instructions::liquidation::liquidation_fill::no_collateral,
    instructions::settlement::auth::order::MARGIN_CROSS,
    instructions::settlement::clearing_funding_fill::push_other_markets,
    math::clearing_funding::FundingCashState,
    math::liquidation::{adl_score, equity_with_leg_at, position_upnl},
    state::{
        config::ProtocolConfig,
        funding::{FundingCash, CashPool, FundingPortfolio},
        FundingCollateral, HealthSnapshot, LiquidationPolicy, PolicyMarket,
        SnapshotMarket, HEALTH_SNAPSHOT_VERSION, SNAPSHOT_COMPLETE,
    },
};
use anchor_lang::prelude::*;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// The party's live leg in the ADL'd market.
#[derive(Clone, Copy)]
pub(crate) struct PartyLeg {
    pub entry: PositionEntry,
    /// The funding index the position last settled at.
    pub entry_index: i128,
    /// Unrealized profit at the current mark less funding owed, exact units.
    pub upnl: i128,
}

/// The party's leg in `market`: held (`AdlIneligible` when flat), cross
/// (`AdlIneligible` for an isolated leg: ADL takes cross exposure only),
/// valued at `mark` with the market's funding index `index`.
pub(crate) fn party_leg(
    portfolio: &FundingPortfolio,
    market: &Pubkey,
    mark: u64,
    index: i128,
) -> Result<PartyLeg> {
    let p = &portfolio.state;
    let slot = p.positions[..usize::from(p.position_count)]
        .iter()
        .position(|x| x.market == *market && x.quantity != 0)
        .ok_or_else(|| error!(LiquidationError::AdlIneligible))?;
    require!(
        p.position_margin_modes[slot] == MARGIN_CROSS,
        LiquidationError::AdlIneligible
    );
    let entry = position(p, *market);
    let entry_index = portfolio.entries[slot];
    let upnl = position_upnl(entry.quantity, entry.basis_numerator, mark, index, entry_index)?;
    Ok(PartyLeg {
        entry,
        entry_index,
        upnl,
    })
}

/// What the order check and the event record of a party.
#[derive(Clone, Copy)]
pub(crate) struct PartyRank {
    pub leg: PartyLeg,
    /// Equity now and the maintenance margin, exact units.
    pub equity: i128,
    pub mm: u128,
    pub score: u128,
}

/// The inputs a party's snapshot is checked against.
pub(crate) struct SnapshotReads<'a> {
    pub config: &'a ProtocolConfig,
    pub pool: &'a CashPool,
    /// The pool's address.
    pub pool_key: Pubkey,
    pub policy: &'a LiquidationPolicy,
    pub row: &'a PolicyMarket,
    pub market: Pubkey,
    pub mark: u64,
    /// The ADL'd market's funding interval number now.
    pub funding_sequence: u64,
    pub now: i64,
    /// The step's settlement rate (the party's snapshot equity is adjusted
    /// to it).
    pub rate: u64,
}

/// What the ADL'd leg of a snapshot is checked against.
#[derive(Clone, Copy)]
pub(crate) struct LegCheck {
    pub market: Pubkey,
    pub mark: u64,
    pub funding_sequence: u64,
    pub band_bps: u16,
}

impl SnapshotReads<'_> {
    fn leg_check(&self) -> LegCheck {
        LegCheck {
            market: self.market,
            mark: self.mark,
            funding_sequence: self.funding_sequence,
            band_bps: self.row.snapshot_price_band_bps,
        }
    }
}

/// The ADL'd leg as the snapshot lists it: a cross leg of the live size
/// (`SnapshotMismatch`), its funding interval unchanged
/// (`SnapshotSettingsChanged`) and its anchor within the band of the mark
/// (`SnapshotPriceMoved`).
fn snapshot_leg(legs: &[SnapshotMarket], r: &LegCheck, live: i128) -> Result<SnapshotMarket> {
    let leg = *legs
        .iter()
        .find(|m| m.market == r.market)
        .ok_or_else(|| error!(LiquidationError::SnapshotMismatch))?;
    require!(
        leg.cross && leg.quantity == live,
        LiquidationError::SnapshotMismatch
    );
    require!(
        leg.funding_sequence == r.funding_sequence,
        LiquidationError::SnapshotSettingsChanged
    );
    require!(
        within_band(r.mark, leg.anchor_mark, r.band_bps),
        LiquidationError::SnapshotPriceMoved
    );
    Ok(leg)
}

/// The rank of a party read through its own `HealthSnapshot` at the
/// canonical address of `trader` (`load_health_snapshot`); a stale one as
/// `snapshot_equity` refuses it.
pub(crate) fn rank_by_health_snapshot(
    ai: &AccountInfo,
    trader: &Pubkey,
    cash: &FundingCash,
    leg: PartyLeg,
    r: &SnapshotReads,
) -> Result<PartyRank> {
    let s = load_health_snapshot(ai, trader, &r.pool_key)?;
    let exact = snapshot_equity(&s.data, r.config, r.pool, r.policy, cash, r.now, r.rate)?;
    rank_from(&s.data.markets, exact, s.data.mm, leg, &r.leg_check())
}

/// `trader`'s own complete `HealthSnapshot` in `pool`, at its canonical
/// address: another address, trader or pool is `SnapshotMismatch`; a
/// missing or incomplete snapshot is `MakerSnapshotRequired`. Its freshness
/// is the caller's to check (`snapshot_equity`).
pub(crate) fn load_health_snapshot(
    ai: &AccountInfo,
    trader: &Pubkey,
    pool: &Pubkey,
) -> Result<Box<HealthSnapshot>> {
    require!(
        ai.key() == snapshot_address(trader),
        LiquidationError::SnapshotMismatch
    );
    require!(
        *ai.owner == crate::ID && !ai.data_is_empty(),
        LiquidationError::MakerSnapshotRequired
    );
    let s = Box::new(HealthSnapshot::try_deserialize(
        &mut ai.try_borrow_data()?.as_ref(),
    )?);
    require!(
        s.version == HEALTH_SNAPSHOT_VERSION
            && s.trader_account == *trader
            && s.pool == *pool,
        LiquidationError::SnapshotMismatch
    );
    require!(
        s.data.parts_done == SNAPSHOT_COMPLETE,
        LiquidationError::MakerSnapshotRequired
    );
    Ok(s)
}

fn rank_from(legs: &[SnapshotMarket], equity_exact: i128, mm: u128, leg: PartyLeg, r: &LegCheck) -> Result<PartyRank> {
    let s = snapshot_leg(legs, r, leg.entry.quantity)?;
    let equity = equity_with_leg_at(equity_exact, s.quantity, r.mark, s.anchor_mark)?;
    rank_of(leg, equity, mm)
}

fn rank_of(leg: PartyLeg, equity: i128, mm: u128) -> Result<PartyRank> {
    let score = adl_score(leg.upnl, equity)?.ok_or_else(|| error!(LiquidationError::AdlIneligible))?;
    Ok(PartyRank { leg, equity, mm, score })
}

/// The party's whole read, as the remaining accounts carry it: one
/// (`PerpMarket`, mark feed, `FundingMarket`) triple per other market it
/// holds, sorted by market, then its collateral pairs (sorted by mint) while
/// collateral counts, then vega-liquidity's config, debt pool and its
/// borrow record while its line is read.
pub(crate) struct WholeLayout {
    pub union: Vec<Pubkey>,
    pub triples: usize,
    pub margin: usize,
}

impl WholeLayout {
    pub fn len(&self) -> usize {
        self.triples + self.margin
    }
}

pub(crate) fn whole_layout(
    config: &ProtocolConfig,
    portfolio: &FundingPortfolio,
    collateral: &FundingCollateral,
    traded: Pubkey,
) -> Result<WholeLayout> {
    let union = market_union(&portfolio.state, &portfolio.state, traded)?;
    let none = no_collateral();
    let c = FillCollateral::new(config.collateral_margin, config.collateral_recognition, collateral, &none);
    let pairs = c.mints.len().checked_mul(2).ok_or_else(overflow)?;
    let debt = if c.line_read[0] { 3 } else { 0 };
    Ok(WholeLayout {
        triples: union.len().checked_mul(3).ok_or_else(overflow)?,
        union,
        margin: pairs.checked_add(debt).ok_or_else(overflow)?,
    })
}

/// What a whole read is bound to.
pub(crate) struct WholeReads<'a> {
    pub root: Pubkey,
    pub pool_key: Pubkey,
    pub epoch: u64,
    pub now: i64,
    pub settlement_mint: Pubkey,
    pub config: &'a ProtocolConfig,
    pub trader: Pubkey,
    /// The ADL'd market at its trusted mark, and its funding index.
    pub current: TrustedMarket,
    pub index: i128,
    /// The step's settlement rate: the party's shares are valued at it.
    pub rate: u64,
}

/// The rank of a party read whole: its cross cash with collateral credit
/// and line debt (`cross_equity`), every leg at its trusted mark less the
/// funding each owes (as the shared fill health reads it), and its
/// maintenance margin. Every market, pair and line account is checked as an
/// ordinary fill checks them.
#[inline(never)]
pub(crate) fn rank_whole(
    r: &WholeReads,
    portfolio: &FundingPortfolio,
    cash: &FundingCash,
    collateral: &FundingCollateral,
    layout: &WholeLayout,
    accounts: &[AccountInfo],
    leg: PartyLeg,
) -> Result<PartyRank> {
    require!(accounts.len() == layout.len(), LiquidationError::MakerSnapshotRequired);
    let (triples, margin) = accounts.split_at(layout.triples);
    let mut markets = vec![r.current];
    let mut indices = vec![(r.current.key, r.index)];
    push_other_markets(r.root, r.pool_key, r.epoch, r.now, &layout.union, triples, &mut markets, &mut indices)?;
    let none = no_collateral();
    let mut c = Box::new(FillCollateral::new(
        r.config.collateral_margin,
        r.config.collateral_recognition,
        collateral,
        &none,
    ));
    c.load(r.root, r.settlement_mint, [r.trader, r.trader], margin, r.now)?;
    let cross = cross_equity(
        FundingCashState {
            cash_numerator: cash.bucket().view(r.rate)?,
            remainder: cash.carry,
        },
        &c.values[0],
        &c.line[0],
    )?;
    let h = complete_local_health(&portfolio.state, cross.cash_numerator, &markets, None)?;
    let mut equity = h
        .equity
        .checked_mul(BASE_SCALE)
        .and_then(|e| e.checked_add(cross.remainder))
        .ok_or_else(overflow)?;
    let p = &portfolio.state;
    for (i, x) in p.positions[..usize::from(p.position_count)].iter().enumerate() {
        let f = indices
            .iter()
            .find(|(k, _)| *k == x.market)
            .ok_or_else(|| error!(crate::clearing_core::ClearingError::Dependencies))?
            .1;
        let owed = f
            .checked_sub(portfolio.entries[i])
            .and_then(|d| x.quantity.checked_mul(d))
            .ok_or_else(overflow)?;
        equity = equity.checked_sub(owed).ok_or_else(overflow)?;
    }
    let mm = u128::try_from(h.maintenance_margin)
        .ok()
        .and_then(|m| m.checked_mul(BASE_SCALE.unsigned_abs()))
        .ok_or_else(overflow)?;
    rank_of(leg, equity, mm)
}

/// The party is not the liquidated trader's wallet (which covers every
/// sub-account of it).
pub(crate) fn require_other_wallet(owner: &Pubkey, victim_owner: &Pubkey) -> Result<()> {
    require!(owner != victim_owner, LiquidationError::AdlIneligible);
    Ok(())
}

/// The ranking window an ADL pick belongs to: the market's round interval
/// at `now`. Scores are re-taken each window: the order of picks holds
/// within one, and a new window starts the ranking afresh, so a price move
/// between picks never leaves the rest of the ranking out of reach, and a
/// party passed over in one window (its snapshot void, say) stays eligible
/// in the next.
pub(crate) fn adl_window(now: i64, round_interval_secs: u32) -> Result<i64> {
    require!(round_interval_secs > 0, LiquidationError::PolicyValueInvalid);
    Ok(now.div_euclid(i64::from(round_interval_secs)))
}

#[cfg(test)]
mod tests;
