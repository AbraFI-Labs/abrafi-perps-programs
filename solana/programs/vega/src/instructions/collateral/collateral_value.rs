//! Reads a trader's non-USDaf collateral for a cross margin check.
//!
//! The caller passes one (`CollateralAsset`, price account) pair per mint the
//! trader holds, in mint order, after its market accounts. The pairs must be
//! exactly the trader's collateral list: a submitter cannot leave a token out
//! to make a trader look less healthy. Each token counts its haircut value
//! (`math::collateral`) toward cross equity only, for initial and maintenance
//! margin alike; it never becomes cash, free USDaf or solvency-floor backing.
use crate::{
    clearing_core::ClearingError,
    errors::{CollateralError, VegaError},
    instructions::debt::debt_margin::{line_required, read_debts, LineMargin},
    instructions::settlement::clearing_funding_isolated::exact,
    math::borrow::own_cash,
    math::clearing_funding::FundingCashState,
    math::collateral::{collateral_credit, token_value, CollateralValue},
    oracle_feed::read_index_unless_ahead,
    state::{
        funding::FundingPortfolio, oracle_owner_allowed, CollateralAsset, FundingCollateral,
        FundingCollateralBalance, COLLATERAL_ASSET_SEED, COLLATERAL_ASSET_VERSION,
        FUNDING_COLLATERAL_VERSION,
    },
};
use anchor_lang::prelude::*;

/// What one registry entry contributes: its precision, haircut, concentration
/// share and usable price (`None` counts the token as 0).
#[derive(Clone, Copy, Debug)]
pub(crate) struct CollateralQuote {
    pub(crate) mint: Pubkey,
    pub(crate) decimals: u8,
    pub(crate) haircut_bps: u16,
    pub(crate) share_bps: u16,
    pub(crate) price: Option<u64>,
}

/// The price of an entry's token, or `None` when it has none to count.
///
/// A Disabled entry and a 10000 haircut count 0 whatever the price, so only
/// the price account's key is checked for them. Otherwise the account must be
/// the entry's, owned by the entry's (allowed) owner program and not
/// executable, and must be a vega-oracle feed (`oracle_feed`); a stale or too
/// uncertain index, an index stamped after `now`, or a zero, sourceless or
/// above-bound price, is `None`.
///
/// A future stamp counts 0 here, unlike a market feed, which refuses it: a
/// collateral price that is not usable right now only stops the token
/// counting as margin, so it must not refuse the trader's fill or withdrawal
/// for the few seconds until the cluster clock reaches the stamp.
pub(crate) fn read_collateral_price(
    asset: &CollateralAsset,
    oracle: &AccountInfo,
    now: i64,
) -> Result<Option<u64>> {
    if !entry_counts(asset) {
        require_keys_eq!(oracle.key(), asset.oracle, CollateralError::OracleBinding);
        return Ok(None);
    }
    require!(
        oracle_owner_allowed(&asset.oracle_owner),
        CollateralError::OracleOwnerNotAllowed
    );
    require!(
        oracle.key() == asset.oracle && *oracle.owner == asset.oracle_owner && !oracle.executable,
        CollateralError::OracleBinding
    );
    match read_index_unless_ahead(
        &oracle.try_borrow_data()?,
        now,
        i64::from(asset.max_staleness_secs),
        u64::from(asset.max_conf_bps),
    ) {
        Ok(index) => Ok(index.map(|i| i.price)),
        Err(e) if no_usable_price(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether an entry's token can count at all (`CollateralAsset::counts`).
pub(crate) fn entry_counts(asset: &CollateralAsset) -> bool {
    asset.counts()
}

/// `asset`'s quote at a price the caller has already read and checked
/// (`None`, so 0, when the entry counts nothing).
#[cfg(feature = "borrow-auction")]
pub(crate) fn quote_at(asset: &CollateralAsset, price: u64) -> CollateralQuote {
    CollateralQuote {
        mint: asset.mint,
        decimals: asset.decimals,
        haircut_bps: asset.haircut_bps,
        share_bps: asset.max_account_share_bps,
        price: entry_counts(asset).then_some(price),
    }
}

/// Price-account states that mean "no price right now", as opposed to an
/// account that is not a price account at all.
pub(crate) fn no_usable_price(e: &Error) -> bool {
    let Error::AnchorError(a) = e else {
        return false;
    };
    [
        VegaError::OracleStale,
        VegaError::OracleConfidenceTooWide,
        VegaError::OracleSanityFailed,
    ]
    .into_iter()
    .any(|v| a.error_code_number == u32::from(v))
}

/// A trader's collateral list belongs to this pool, epoch and trader account
/// (its address is checked by the caller's seeds).
pub(crate) fn require_collateral_list(
    list: &FundingCollateral,
    pool: Pubkey,
    epoch: u64,
    trader: Pubkey,
) -> Result<()> {
    require!(
        list.version == FUNDING_COLLATERAL_VERSION
            && list.epoch == epoch
            && list.pool == pool
            && list.trader_account == trader,
        CollateralError::CollateralBinding
    );
    Ok(())
}

/// Every mint in either sorted list, sorted and without repeats.
pub(crate) fn union_mints(
    a: &[FundingCollateralBalance],
    b: &[FundingCollateralBalance],
) -> Vec<Pubkey> {
    let mut out: Vec<Pubkey> = Vec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        let next = match (a.get(i), b.get(j)) {
            (Some(x), Some(y)) if x.mint < y.mint => {
                i += 1;
                x.mint
            }
            (Some(x), Some(y)) if x.mint > y.mint => {
                j += 1;
                y.mint
            }
            (Some(x), Some(_)) => {
                i += 1;
                j += 1;
                x.mint
            }
            (Some(x), None) => {
                i += 1;
                x.mint
            }
            (None, Some(y)) => {
                j += 1;
                y.mint
            }
            // Not reached: the loop runs while either list has a mint left.
            (None, None) => break,
        };
        if out.last() != Some(&next) {
            out.push(next);
        }
    }
    out
}

/// Reads one (`CollateralAsset`, price account) pair per mint of `mints`
/// (sorted, no repeats), in that order. The pairs must be exactly those mints'
/// canonical entries (`CollateralSetIncomplete` otherwise), passed read-only.
/// A price that cannot be used now counts the token as 0.
pub(crate) fn read_quotes(
    root: Pubkey,
    mints: &[Pubkey],
    pairs: &[AccountInfo],
    now: i64,
) -> Result<Vec<CollateralQuote>> {
    read_quotes_priced(root, mints, pairs, now).map(|(quotes, _)| quotes)
}

/// As `read_quotes`, also returning whether every token that would count if
/// priced (not Disabled, haircut below 100%) has a usable price now. The
/// credit-line release refuses (`PriceUnavailable`) when one has not, once
/// every market account is bound too: counting such a token as 0 would judge
/// the release on a price nobody can see.
pub(crate) fn read_quotes_priced(
    root: Pubkey,
    mints: &[Pubkey],
    pairs: &[AccountInfo],
    now: i64,
) -> Result<(Vec<CollateralQuote>, bool)> {
    require!(
        pairs.len() == mints.len() * 2,
        CollateralError::CollateralSetIncomplete
    );
    let mut all_priced = true;
    let mut out = Vec::with_capacity(mints.len());
    for (mint, pair) in mints.iter().zip(pairs.chunks_exact(2)) {
        for ai in pair {
            require!(
                !ai.is_writable && !ai.is_signer && !ai.executable,
                ClearingError::Dependencies
            );
        }
        require!(
            *pair[0].owner == crate::ID && pair[0].data_len() == CollateralAsset::LEN,
            CollateralError::CollateralBinding
        );
        let asset = CollateralAsset::try_deserialize(&mut pair[0].try_borrow_data()?.as_ref())?;
        // The entry's own stored bump (canonical: set by its `init`) gives the
        // address for this root and mint; any other account is not the
        // trader's entry for this mint.
        let key = Pubkey::create_program_address(
            &[
                COLLATERAL_ASSET_SEED,
                root.as_ref(),
                mint.as_ref(),
                &[asset.bump],
            ],
            &crate::ID,
        )
        .map_err(|_| error!(CollateralError::CollateralSetIncomplete))?;
        require_keys_eq!(pair[0].key(), key, CollateralError::CollateralSetIncomplete);
        require!(
            asset.version == COLLATERAL_ASSET_VERSION
                && asset.vega_state == root
                && asset.mint == *mint,
            CollateralError::CollateralBinding
        );
        let price = read_collateral_price(&asset, &pair[1], now)?;
        all_priced &= price.is_some() || !entry_counts(&asset);
        out.push(CollateralQuote {
            mint: *mint,
            decimals: asset.decimals,
            haircut_bps: asset.haircut_bps,
            share_bps: asset.max_account_share_bps,
            price,
        });
    }
    Ok((out, all_priced))
}

/// The value of each balance at its quote. `removed` takes an amount of one
/// mint out first (a collateral withdrawal is checked as if already done).
pub(crate) fn balance_values(
    quotes: &[CollateralQuote],
    balances: &[FundingCollateralBalance],
    removed: Option<(Pubkey, u64)>,
) -> Result<Vec<CollateralValue>> {
    let mut out = Vec::with_capacity(balances.len());
    for b in balances {
        let q = quotes
            .binary_search_by(|q| q.mint.cmp(&b.mint))
            .map(|i| quotes[i])
            .map_err(|_| error!(CollateralError::CollateralSetIncomplete))?;
        let amount = match removed {
            Some((mint, taken)) if mint == b.mint => b
                .amount
                .checked_sub(taken)
                .ok_or_else(|| error!(CollateralError::InsufficientCollateral))?,
            _ => b.amount,
        };
        out.push(CollateralValue {
            value: token_value(amount, q.decimals, q.price, q.haircut_bps)?,
            share_bps: q.share_bps,
        });
    }
    Ok(out)
}

/// The collateral credit H, in cash units, of a trader whose cross cash is
/// `cross` and whose line owes `debt` (cash units; 0 when no line record is
/// read). The share base counts only own cash (`math::borrow::own_cash`), so
/// USDaf drawn on the line never raises H.
pub(crate) fn cross_credit(
    cross: FundingCashState,
    values: &[CollateralValue],
    debt: u128,
) -> Result<u128> {
    if values.is_empty() {
        return Ok(0);
    }
    collateral_credit(values, own_cash(exact(cross)?, debt))
}

/// `cross` with the collateral credit the trader's line recognizes added
/// (`LineMargin::recognized`) and everything the line owes taken off: the
/// equity copy every cross health check compares with initial or maintenance
/// margin. Never stored. With recognition off and no record read this is
/// cash plus the whole collateral credit, as before the credit line.
pub(crate) fn cross_equity(
    cross: FundingCashState,
    values: &[CollateralValue],
    line: &LineMargin,
) -> Result<FundingCashState> {
    let credit = line.recognized(cross_credit(cross, values, line.debt)?)?;
    let net = i128::try_from(credit)
        .ok()
        .zip(i128::try_from(line.debt).ok())
        .and_then(|(credit, debt)| credit.checked_sub(debt))
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    Ok(FundingCashState {
        cash_numerator: cross
            .cash_numerator
            .checked_add(net)
            .ok_or_else(|| error!(VegaError::MathOverflow))?,
        remainder: cross.remainder,
    })
}

/// Both sides' margin inputs besides cash in a pair fill: the union of their
/// collateral mints (the pairs the fill takes), each side's balances and
/// values once read, and each side's line. The collateral part is empty
/// while collateral does not count for margin, so the fill then takes no
/// pairs; a side's line record is read whenever it can change that side's
/// result (`debt_margin::line_required`).
#[derive(Default)]
pub(crate) struct FillCollateral {
    pub(crate) mints: Vec<Pubkey>,
    pub(crate) balances: [Vec<FundingCollateralBalance>; 2],
    pub(crate) values: [Vec<CollateralValue>; 2],
    /// Whether each side's line record is read.
    pub(crate) line_read: [bool; 2],
    /// `ProtocolConfig.collateral_recognition` in force.
    pub(crate) recognition: u8,
    /// Each side's line (`LineMargin::none` when its record is not read).
    pub(crate) line: [LineMargin; 2],
}

/// Whether a fill-path margin check (a pair fill, a copy leg, a strategy
/// fill) reads this trader's line record: `debt_margin::line_required`, with
/// the trader's collateral counting while `counts` (`collateral_margin`) is
/// on and it holds any. The copy chunk's shared tail marks parties with this
/// same predicate, so a leg always finds the records it reads.
pub(crate) fn reads_line(c: &FundingCollateral, counts: bool, recognition: u8) -> bool {
    line_required(c.has_debt, counts && !c.balances.is_empty(), recognition)
}

impl FillCollateral {
    // With the collateral switch off, drops the non-USDaf balances (so no price pairs are read);
    // a side's line record is still read while it has debt (`reads_line`), since debt counts
    // against health either way.
    pub(crate) fn new(
        counts: bool,
        recognition: u8,
        maker: &FundingCollateral,
        taker: &FundingCollateral,
    ) -> Self {
        let read = |c: &FundingCollateral| reads_line(c, counts, recognition);
        let base = Self {
            line_read: [read(maker), read(taker)],
            recognition,
            line: [LineMargin::none(recognition); 2],
            ..Self::default()
        };
        if !counts {
            return base;
        }
        Self {
            mints: union_mints(&maker.balances, &taker.balances),
            balances: [maker.balances.clone(), taker.balances.clone()],
            ..base
        }
    }

    /// Reads both sides' values from the collateral pairs at the start of
    /// `tail`, then their lines from the debt accounts after them
    /// (`debt_margin::read_debts`, maker first).
    pub(crate) fn load(
        &mut self,
        root: Pubkey,
        settlement_mint: Pubkey,
        traders: [Pubkey; 2],
        tail: &[AccountInfo],
        now: i64,
    ) -> Result<()> {
        let split = self
            .mints
            .len()
            .checked_mul(2)
            .ok_or_else(|| error!(VegaError::MathOverflow))?;
        require!(
            tail.len() >= split,
            CollateralError::CollateralSetIncomplete
        );
        let (pairs, debt_accounts) = tail.split_at(split);
        let quotes = read_quotes(root, &self.mints, pairs, now)?;
        for side in 0..2 {
            self.values[side] = balance_values(&quotes, &self.balances[side], None)?;
        }
        self.line = read_debts(
            &settlement_mint,
            [
                (traders[0], self.line_read[0]),
                (traders[1], self.line_read[1]),
            ],
            self.recognition,
            debt_accounts,
            now,
        )?;
        Ok(())
    }
}

/// The balances that count toward a withdrawal's margin check: none while
/// the switch is off, and none for a flat trader without debt-pool debt (the
/// required margin is 0, so collateral cannot change the outcome; a broken
/// price feed then never blocks such a trader). Those cases take no pairs.
pub(crate) fn withdrawal_collateral(
    counts: bool,
    p: &FundingPortfolio,
    list: &FundingCollateral,
) -> Vec<FundingCollateralBalance> {
    // A flat trader with debt-pool debt still needs equity for the debt, so
    // their collateral counts too.
    if counts && (p.state.position_count > 0 || list.has_debt) {
        list.balances.to_vec()
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests;
