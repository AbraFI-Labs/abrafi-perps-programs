//! The accounts after the parties' own accounts in a fill that settles more
//! than one pair (a copy chunk, a group fill), shared by every leg: one
//! (PerpMarket, oracle, FundingMarket) triple per market other than the
//! traded one that any party with a leg holds, sorted; while collateral
//! margin is on, one (CollateralAsset, price) pair per non-USDaf mint any
//! such party holds, sorted by mint; and while any such party's line record
//! is needed (`debt_margin::line_required`: its debt marker is set, or
//! collateral recognition is on and its collateral counts), vega-liquidity's
//! config and debt pool, then each such party's borrow record in party
//! order. Exactly these; each leg then reads the part its two parties need,
//! with the fill path's checks. For a single pair the tail is the same
//! accounts in the same order as a pair fill takes them.
use crate::{
    clearing_core::ClearingError,
    instructions::collateral::collateral_value::{reads_line, union_mints},
    math::ssort::SSort as _,
    state::FundingCollateral,
};
use anchor_lang::prelude::*;

/// A tail split into its parts, with the markets, mints and marked parties
/// it was checked against.
pub(crate) struct Tail<'info> {
    markets: Vec<Pubkey>,
    triples: &'info [AccountInfo<'info>],
    mints: Vec<Pubkey>,
    pairs: &'info [AccountInfo<'info>],
    debt: &'info [AccountInfo<'info>],
    pub(crate) marked: Vec<Pubkey>,
}

/// A party with a leg: trader account, portfolio and collateral list.
pub(crate) type TailParty<'a> = (
    Pubkey,
    &'a crate::clearing_core::ClearingPortfolio,
    &'a FundingCollateral,
);

/// Splits `tail` for `parties` around market `current`; a tail of any other
/// length than theirs fails with `wrong_length`.
pub(crate) fn shared_tail_with<'info>(
    tail: &'info [AccountInfo<'info>],
    current: Pubkey,
    (collateral_margin, recognition): (bool, u8),
    parties: &[TailParty],
    wrong_length: fn() -> Error,
) -> Result<Tail<'info>> {
    let mut markets: Vec<Pubkey> = vec![];
    let mut mints: Vec<Pubkey> = vec![];
    let mut marked = vec![];
    for (trader, p, c) in parties {
        let held = &p.positions[..usize::from(p.position_count).min(p.positions.len())];
        markets.extend(held.iter().map(|x| x.market).filter(|m| *m != current));
        if collateral_margin {
            mints.extend(c.balances.iter().map(|b| b.mint));
        }
        if reads_line(c, collateral_margin, recognition) {
            marked.push(*trader);
        }
    }
    markets.ssort();
    markets.dedup();
    mints.ssort();
    mints.dedup();
    let debt = if marked.is_empty() {
        0
    } else {
        2 + marked.len()
    };
    let expected = markets
        .len()
        .checked_mul(3)
        .and_then(|n| n.checked_add(mints.len().checked_mul(2)?))
        .and_then(|n| n.checked_add(debt));
    if expected != Some(tail.len()) {
        return Err(wrong_length());
    }
    let (triples, rest) = tail.split_at(markets.len() * 3);
    let (pairs, debt) = rest.split_at(mints.len() * 2);
    for (m, t) in markets.iter().zip(triples.chunks_exact(3)) {
        require_keys_eq!(*m, t[0].key(), ClearingError::Dependencies);
    }
    Ok(Tail {
        markets,
        triples,
        mints,
        pairs,
        debt,
        marked,
    })
}

impl<'info> Tail<'info> {
    /// The triples of `union` and the margin accounts (collateral pairs,
    /// then debt accounts) of a leg between parties `m` and `t`, as the fill
    /// path takes them for that pair.
    pub(crate) fn leg(
        &self,
        union: &[Pubkey],
        m: (Pubkey, &FundingCollateral),
        t: (Pubkey, &FundingCollateral),
        (collateral_margin, recognition): (bool, u8),
    ) -> Result<(Vec<AccountInfo<'info>>, Vec<AccountInfo<'info>>)> {
        let missing = || error!(ClearingError::Dependencies);
        let mut triples = Vec::with_capacity(union.len() * 3);
        for u in union {
            let i = self.markets.binary_search(u).map_err(|_| missing())?;
            triples.extend_from_slice(&self.triples[i * 3..i * 3 + 3]);
        }
        let mut margin = vec![];
        if collateral_margin {
            for mint in union_mints(&m.1.balances, &t.1.balances) {
                let i = self.mints.binary_search(&mint).map_err(|_| missing())?;
                margin.extend_from_slice(&self.pairs[i * 2..i * 2 + 2]);
            }
        }
        let reads = |c: &FundingCollateral| reads_line(c, collateral_margin, recognition);
        if reads(m.1) || reads(t.1) {
            margin.extend_from_slice(&self.debt[..2]);
            for (trader, c) in [m, t] {
                if reads(c) {
                    let i = self
                        .marked
                        .iter()
                        .position(|x| *x == trader)
                        .ok_or_else(missing)?;
                    margin.push(self.debt[2 + i].clone());
                }
            }
        }
        Ok((triples, margin))
    }
}

#[cfg(test)]
mod tests;
