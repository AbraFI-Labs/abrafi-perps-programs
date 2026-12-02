//! The leader side of copy settlement: the leader's signed order and its
//! digest, the markets its fill touches, the leader's cross equity that sizes
//! followers, and the leader's slice sequence.
use crate::{
    clearing_core::{complete_local_health, trusted_funded_market, ClearingError, TrustedMarket},
    errors::{CopyError, VegaError},
    instructions::collateral::collateral_value::{cross_equity, FillCollateral},
    instructions::settlement::auth::order::SignedOrder,
    instructions::settlement::auth::signed_fill::{expand_order, SignedOrderFields},
    instructions::settlement::clearing_funding_fill::{funding_domain_digest, SettleFundingFill},
    instructions::settlement::funded_health::index_for,
    math::clearing_funding::FundingCashState,
    state::{
        copy::{CopyLeader, COPY_LEADER_VERSION},
        FundingCash, FundingPortfolio, PerpMarket,
    },
};
use anchor_lang::prelude::*;

/// The leader's cross equity, cash units (USD / 10^12): cash with the
/// collateral credit its line recognizes and less what the line owes, plus
/// every position at its mark, less unsettled funding; rounded toward negative infinity so the equity is never
/// overstated (a larger equity makes followers smaller, so rounding down errs
/// toward larger copies by less than one cash unit). `side` is the leader's
/// side of the fill's collateral: 0 maker, 1 taker. The cash is the
/// leader's sUSDaf shares valued at the fill's settlement `rate`, rounded
/// down, plus any uncovered USD loss (`Bucket::view`), so followers are
/// sized on the leader's equity in dollars.
#[inline(never)]
pub(crate) fn leader_equity(
    p: &FundingPortfolio,
    cash: &FundingCash,
    rate: u64,
    margin: &FillCollateral,
    side: usize,
    markets: &[TrustedMarket],
    indices: &[(Pubkey, i128)],
) -> Result<i128> {
    let overflow = || error!(VegaError::MathOverflow);
    // The cash valued at the fill's rate (`Bucket::view`, rounded down).
    let cross = FundingCashState {
        cash_numerator: cash.bucket().view(rate)?,
        remainder: cash.carry,
    };
    let values = margin
        .values
        .get(side)
        .ok_or_else(|| error!(ClearingError::Dependencies))?;
    let line = margin
        .line
        .get(side)
        .ok_or_else(|| error!(ClearingError::Dependencies))?;
    let cross = cross_equity(cross, values, line)?;
    let h = complete_local_health(&p.state, cross.cash_numerator, markets, None)?;
    // Exact USD / 10^18, as the fill's health check compares it.
    let mut exact = h
        .equity
        .checked_mul(1_000_000)
        .and_then(|v| v.checked_add(cross.remainder))
        .ok_or_else(overflow)?;
    for (i, x) in p.state.positions[..usize::from(p.state.position_count)]
        .iter()
        .enumerate()
    {
        let f = indices
            .iter()
            .find(|(k, _)| *k == x.market)
            .ok_or_else(|| error!(ClearingError::Dependencies))?
            .1;
        let pending = f
            .checked_sub(p.entries[i])
            .and_then(|d| x.quantity.checked_mul(d))
            .ok_or_else(overflow)?;
        exact = exact.checked_sub(pending).ok_or_else(overflow)?;
    }
    Ok(exact.div_euclid(1_000_000))
}

/// Position of the current market's `FundingMarket` in the leader leg's
/// remaining accounts, as `settle_funding_fill_core` reads them on its
/// non-compartment route (the only one a copy instruction takes); the other
/// markets' triples follow it. Keep in step with that function.
pub(crate) const FUNDING_MARKET_AT: usize = 2;

/// The market's symbol as orders sign it: its name up to the first zero byte.
pub(crate) fn market_name(m: &PerpMarket) -> Result<String> {
    let end = m.name.iter().position(|b| *b == 0).unwrap_or(32);
    Ok(std::str::from_utf8(&m.name[..end])
        .map_err(|_| error!(ClearingError::Binding))?
        .to_owned())
}

/// The expanded order and its funding-domain digest, as the fill path signs
/// and verifies it.
pub(crate) fn signed_order(
    a: &SettleFundingFill,
    fields: &SignedOrderFields,
    trader: Pubkey,
    account_index: u16,
    agent: Pubkey,
) -> Result<(SignedOrder, [u8; 32])> {
    let name = market_name(&a.perp_market)?;
    let order = expand_order(fields, name, trader, account_index, agent);
    let digest = funding_domain_digest(
        &a.vega_state.to_account_info(),
        (&a.pool.key(), &a.pool),
        &a.perp_market.key(),
        &order,
    )?;
    Ok((order, digest))
}

/// Every market a leg touches, and each market's funding index.
pub(crate) type LoadedMarkets = (Vec<TrustedMarket>, Vec<(Pubkey, i128)>);

/// The current market first, then every other market of `union` read from
/// its (PerpMarket, oracle, FundingMarket) triple with the same checks as the
/// fill path.
#[allow(clippy::too_many_arguments)]
pub(crate) fn load_markets(
    current: TrustedMarket,
    index: i128,
    union: &[Pubkey],
    triples: &[AccountInfo],
    root: Pubkey,
    pool: Pubkey,
    epoch: u64,
    now: i64,
) -> Result<LoadedMarkets> {
    require!(
        triples.len() == union.len() * 3,
        ClearingError::Dependencies
    );
    let mut markets = Vec::with_capacity(union.len() + 1);
    let mut indices = Vec::with_capacity(union.len() + 1);
    markets.push(current);
    indices.push((current.key, index));
    for (expected, t) in union.iter().zip(triples.chunks_exact(3)) {
        require!(
            *expected == t[0].key()
                && *t[0].owner == crate::ID
                && !t[0].executable
                && !t[0].is_writable
                && !t[1].is_writable,
            ClearingError::Dependencies
        );
        let m = PerpMarket::try_deserialize(&mut t[0].try_borrow_data()?.as_ref())?;
        require!(
            m.base_reserves == 0 && m.quote_reserves == 0 && m.sqrt_k == 0,
            ClearingError::Unsupported
        );
        markets.push(trusted_funded_market(*expected, &m, &t[1], root, now)?);
        indices.push((
            *expected,
            index_for(&t[2], pool, *expected, epoch, now, m.funding_period_secs)?,
        ));
    }
    Ok((markets, indices))
}

/// The leader's next slice sequence. A new `CopyLeader` (all zero) is bound
/// here; an existing one must already be this root's and this leader's.
pub(crate) fn next_sequence(
    c: &mut CopyLeader,
    root: Pubkey,
    leader: Pubkey,
    bump: u8,
) -> Result<u64> {
    if c.version == 0 {
        c.version = COPY_LEADER_VERSION;
        c.vega_state = root;
        c.leader_trader_account = leader;
        c.last_sequence = 0;
        c.bump = bump;
    }
    require!(
        c.version == COPY_LEADER_VERSION
            && c.vega_state == root
            && c.leader_trader_account == leader
            && c.bump == bump,
        CopyError::RecordBinding
    );
    let next = c
        .last_sequence
        .checked_add(1)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    c.last_sequence = next;
    Ok(next)
}

#[cfg(test)]
mod tests;
