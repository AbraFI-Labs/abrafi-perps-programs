//! Read-only health inputs shared by the pooled fill and both withdrawals:
//! the funded portfolio check, each market's admitted funding index, and the
//! withdrawal initial-margin check. Kept outside any one instruction file so
//! no instruction imports another instruction's helpers.
use crate::clearing::BASE_SCALE;
use crate::clearing_core::{
    checked, trusted_funded_market, validate_portfolio, ClearingError, TrustedMarket,
};
use crate::errors::VegaError;
use crate::instructions::admin::clearing_funding_state::{
    FundingAdmissionError, FUNDING_MARKET_SEED,
};
use crate::instructions::collateral::collateral_value::cross_equity;
use crate::instructions::debt::debt_margin::LineMargin;
use crate::instructions::settlement::auth::order::MARGIN_CROSS;
use crate::instructions::settlement::clearing_funding_isolated as compartments;
use crate::math::clearing_funding::FundingCashState;
use crate::math::collateral::CollateralValue;
use crate::math::ssort::SSort as _;
use crate::state::funding::{FundingMarket, FundingPortfolio};
use crate::state::PerpMarket;
use anchor_lang::prelude::*;
#[cfg(feature = "borrow-auction")]
use crate::state::funding::FundingCompartmentCarry;

pub(crate) fn validate_funded(p: &FundingPortfolio) -> Result<()> {
    validate_portfolio(&p.state)?;
    // Refuse the entire isolated state, not just the incoming order's flag.
    require!(
        p.state
            .position_margin_modes
            .iter()
            .all(|m| *m == MARGIN_CROSS),
        ClearingError::Unsupported
    );
    require!(
        p.entries[usize::from(p.state.position_count)..]
            .iter()
            .all(|f| *f == 0),
        ClearingError::Binding
    );
    Ok(())
}

// Derives the canonical funding-market PDA for (pool, market), so a caller cannot substitute
// another market's index, and refuses an index older than one funding period or stamped after now.
pub(crate) fn index_for(
    account: &AccountInfo,
    pool: Pubkey,
    market: Pubkey,
    epoch: u64,
    now: i64,
    period: u32,
) -> Result<i128> {
    let canonical = Pubkey::find_program_address(
        &[FUNDING_MARKET_SEED, pool.as_ref(), market.as_ref()],
        &crate::ID,
    );
    admitted_index(account, canonical, pool, market, epoch, now, period)
}

/// Reads one market's admitted funding index from the account at the
/// canonical `(key, bump)`.
fn admitted_index(
    account: &AccountInfo,
    (key, bump): (Pubkey, u8),
    pool: Pubkey,
    market: Pubkey,
    epoch: u64,
    now: i64,
    period: u32,
) -> Result<i128> {
    require!(
        account.key() == key
            && *account.owner == crate::ID
            && !account.executable
            && !account.is_writable,
        ClearingError::Binding
    );
    require!(account.data_len() == 115, ClearingError::Binding);
    let f = FundingMarket::try_deserialize(&mut account.try_borrow_data()?.as_ref())?;
    require!(
        f.version == 2
            && f.units == 1
            && f.epoch == epoch
            && f.pool == pool
            && f.perp_market == market
            && f.bump == bump,
        FundingAdmissionError::Binding
    );
    // One coherent admitted index per market, bounded by its cadence; no stale
    // zero-index substitute. An unpublished genesis endpoint may be one period old.
    let age = now
        .checked_sub(f.interval_end)
        .ok_or_else(|| error!(FundingAdmissionError::Interval))?;
    require!(
        period > 0 && age >= 0 && age <= i64::from(period),
        FundingAdmissionError::Interval
    );
    Ok(f.index_numerator)
}

/// A portfolio a withdrawal may read: valid, and cross-only unless its
/// compartment companion was loaded.
#[cfg(feature = "borrow-auction")]
pub(crate) fn require_withdrawal_portfolio(
    p: &FundingPortfolio,
    companion: Option<&FundingCompartmentCarry>,
) -> Result<()> {
    validate_portfolio(&p.state)?;
    if companion.is_none() {
        validate_funded(p)?;
    }
    Ok(())
}

/// No account is passed twice, across `named` and the margin accounts
/// `remaining` (one (PerpMarket, oracle, FundingMarket) triple per position,
/// then (CollateralAsset, price account) pairs), except that a price feed may
/// repeat another price feed: a market and a collateral token may share one
/// feed. Every other key appears once, and never in a feed's slot either. A
/// feed is only read, and each is bound by key and owner to the market or
/// registry entry that names it, so a repeat cannot stand in for another
/// account.
pub(crate) fn require_distinct_except_feeds(
    named: &[AccountInfo],
    remaining: &[AccountInfo],
    positions: usize,
) -> Result<()> {
    let markets_end = 3 * positions;
    let is_feed = |i: usize| {
        if i < markets_end {
            i % 3 == 1
        } else {
            (i - markets_end) % 2 == 1
        }
    };
    let keys: Vec<(Pubkey, bool)> = named
        .iter()
        .map(|x| (x.key(), false))
        .chain(
            remaining
                .iter()
                .enumerate()
                .map(|(i, x)| (x.key(), is_feed(i))),
        )
        .collect();
    for (i, (k, feed)) in keys.iter().enumerate() {
        require!(
            !keys[..i].iter().any(|(o, f)| o == k && !(*feed && *f)),
            ClearingError::Dependencies
        );
    }
    Ok(())
}

/// How `initial_margin_health` reads the market triples.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MarketReads {
    /// The withdrawals: every triple account read-only, and a market price
    /// or funding index that cannot be used now refuses.
    ReadOnly,
    /// `cover_pending_loss` and `release_credit_line`, either of which may be
    /// bundled after a fill that marks the filled market writable for the
    /// whole transaction: a writable PerpMarket or oracle is accepted (key,
    /// owner, signer and executable checks and every binding stay). A price
    /// or funding index that cannot be used now (`price_unavailable`) is
    /// returned only after every triple is bound, so a malformed later
    /// triple still refuses with its own error. The FundingMarket stays
    /// read-only (`index_for`): a fill reads it so.
    Cover,
}

/// The market price and funding index errors that mean "no usable value
/// now" (stale, too wide, implausible, or a funding interval
/// out of date), as opposed to a wrong account. Matched by enum and code
/// (name and number), so an error of another enum, or one renumbered
/// later, can never pass as one.
pub(crate) fn price_unavailable(e: &Error) -> bool {
    let Error::AnchorError(x) = e else {
        return false;
    };
    [
        VegaError::OracleStale.into(),
        VegaError::OracleConfidenceTooWide.into(),
        VegaError::OracleSanityFailed.into(),
        VegaError::InvalidOracle.into(),
        Error::from(FundingAdmissionError::Interval),
    ]
    .into_iter()
    .any(|known: Error| is_error(x, known))
}

/// `x` is exactly `known`: the same error name and code.
pub(crate) fn is_error(x: &anchor_lang::error::AnchorError, known: Error) -> bool {
    matches!(known, Error::AnchorError(k) if k.error_code_number == x.error_code_number && k.error_name == x.error_name)
}

/// One position's market reads: the trusted market and its funding index.
/// `Ok(None)` (cover only) when a price or index cannot be used now, which
/// is recorded in `deferred`; any other error is returned at once.
fn read_market(
    reads: MarketReads,
    deferred: &mut Option<Error>,
    trusted: Result<TrustedMarket>,
    index: impl FnOnce() -> Result<i128>,
) -> Result<Option<(TrustedMarket, i128)>> {
    if reads == MarketReads::ReadOnly {
        let t = trusted?;
        return Ok(Some((t, index()?)));
    }
    // Both reads run, so the funding market is bound even when the price
    // cannot be used.
    let index = index();
    match (trusted, index) {
        (Ok(t), Ok(f)) => Ok(Some((t, f))),
        (t, f) => {
            for e in [t.err(), f.err()].into_iter().flatten() {
                if !price_unavailable(&e) {
                    return Err(e);
                }
                deferred.get_or_insert(e);
            }
            Ok(None)
        }
    }
}

/// Every cross and isolated position at initial margin, after a withdrawal
/// leaving cross cash `cash`. Shared by both withdrawals; `cover_pending_loss`
/// and `release_credit_line` read `cross_initial_margin` directly. Cross
/// equity also counts the trader's collateral
/// `values`, capped by the trader's `line` (`LineMargin::recognized`), and
/// takes off everything the line owes; an
/// isolated position is backed only by its own compartment. With
/// `isolated_too` false only cross positions are required to meet initial
/// margin (the line backs cross margin alone); isolated legs are still read
/// and bound.
/// `triples` holds one (PerpMarket, oracle, FundingMarket) per position,
/// sorted by market, read as `reads` says.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn initial_margin_health(
    root: Pubkey,
    pool: Pubkey,
    p: &Account<FundingPortfolio>,
    cash: FundingCashState,
    companion: Option<&crate::state::funding::FundingCompartmentCarry>,
    triples: &[AccountInfo],
    values: &[CollateralValue],
    line: &LineMargin,
    isolated_too: bool,
    reads: MarketReads,
    now: i64,
) -> Result<()> {
    let m = cross_initial_margin(
        root,
        pool,
        p,
        cash,
        companion,
        triples,
        values,
        line,
        isolated_too,
        reads,
        now,
    )?;
    require!(m.equity >= m.required, ClearingError::Health);
    Ok(())
}

/// Cross equity, the cross initial margin it is compared with, and the
/// cross maintenance margin, all in exact units (cash units × `BASE_SCALE`,
/// carry included). Each margin is rounded up against the trader.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CrossMargin {
    pub(crate) equity: i128,
    pub(crate) required: i128,
    /// Cross maintenance margin at each market's maintenance rate (no
    /// signed floor: the floor only raises initial margin).
    pub(crate) maintenance: i128,
}

/// The values `initial_margin_health` compares (and the cross maintenance
/// margin), without the cross comparison (an isolated leg below its own
/// margin still refuses with `Health` when `isolated_too`), so a caller can
/// report them.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn cross_initial_margin(
    root: Pubkey,
    pool: Pubkey,
    p: &Account<FundingPortfolio>,
    cash: FundingCashState,
    companion: Option<&crate::state::funding::FundingCompartmentCarry>,
    triples: &[AccountInfo],
    values: &[CollateralValue],
    line: &LineMargin,
    isolated_too: bool,
    reads: MarketReads,
    now: i64,
) -> Result<CrossMargin> {
    let count = usize::from(p.state.position_count);
    require!(triples.len() == 3 * count, ClearingError::Dependencies);
    let mut ordered: Vec<usize> = (0..count).collect();
    ordered.ssort_by_key(|i| p.state.positions[*i].market.to_bytes());
    // Collateral backs cross equity only; an isolated position stands on its
    // own compartment below.
    let mut sum = CrossMargin {
        equity: compartments::exact(cross_equity(cash, values, line)?)?,
        required: 0,
        maintenance: 0,
    };
    let mut deferred = None;
    for (i, triple) in ordered.into_iter().zip(triples.chunks_exact(3)) {
        let x = &p.state.positions[i];
        for ai in triple {
            require!(
                (reads == MarketReads::Cover || !ai.is_writable) && !ai.is_signer && !ai.executable,
                ClearingError::Dependencies
            );
        }
        require!(
            triple[0].key() == x.market && *triple[0].owner == crate::ID,
            ClearingError::Dependencies
        );
        let m = PerpMarket::try_deserialize(&mut triple[0].try_borrow_data()?.as_ref())?;
        require!(
            m.base_reserves == 0 && m.quote_reserves == 0 && m.sqrt_k == 0,
            ClearingError::Unsupported
        );
        let read = read_market(
            reads,
            &mut deferred,
            trusted_funded_market(x.market, &m, &triple[1], root, now),
            || {
                index_for(
                    &triple[2],
                    pool,
                    x.market,
                    p.epoch,
                    now,
                    m.funding_period_secs,
                )
            },
        )?;
        let Some((trusted, f)) = read else { continue };
        let pnl = checked(
            checked(
                checked(x.quantity.checked_mul(i128::from(trusted.mark)))?
                    .checked_sub(x.basis_numerator),
            )?
            .checked_mul(BASE_SCALE),
        )?;
        let pending = checked(
            x.quantity
                .checked_mul(checked(f.checked_sub(p.entries[i]))?),
        )?;
        let delta = checked(pnl.checked_sub(pending))?;
        let cross_mode = p.state.position_margin_modes[i] == 0;
        let floor = if cross_mode {
            p.state.position_initial_margin_bps[i]
        } else {
            p.state.isolated_initial_margin_bps[i]
        };
        let notional =
            checked(checked(x.quantity.checked_abs())?.checked_mul(i128::from(trusted.mark)))?;
        let (need, leg_maintenance) = leg_margins(
            notional,
            floor,
            trusted.initial_bps,
            trusted.maintenance_bps,
            cross_mode,
        )?;
        sum.add_leg(cross_mode, delta, need, leg_maintenance)?;
        if !cross_mode && isolated_too {
            let c = companion.ok_or(error!(ClearingError::Binding))?;
            let value = compartments::exact(FundingCashState {
                cash_numerator: p.state.isolated_cash_numerators[i],
                remainder: c.isolated_carry[i],
            })?;
            require!(
                checked(value.checked_add(delta))? >= need,
                ClearingError::Health
            );
        }
    }
    if let Some(e) = deferred {
        return Err(e);
    }
    Ok(sum)
}

impl CrossMargin {
    /// Adds one leg (its P&L less pending funding `delta`, initial margin
    /// `need`, maintenance `leg_maintenance`, from `leg_margins`) to the
    /// cross totals; an isolated leg adds nothing: its own compartment
    /// backs it.
    fn add_leg(
        &mut self,
        cross: bool,
        delta: i128,
        need: i128,
        leg_maintenance: i128,
    ) -> Result<()> {
        if cross {
            self.equity = checked(self.equity.checked_add(delta))?;
            self.required = checked(self.required.checked_add(need))?;
            self.maintenance = checked(self.maintenance.checked_add(leg_maintenance))?;
        }
        Ok(())
    }
}

/// One leg's initial margin and its cross maintenance margin, exact units,
/// each `notional × bps / 10,000` rounded up against the trader: initial at
/// the larger of the signed floor and the market's rate; maintenance at the
/// market's rate (no floor), and 0 for an isolated leg, which its own
/// compartment backs.
pub(crate) fn leg_margins(
    notional: i128,
    floor: u16,
    initial_bps: u16,
    maintenance_bps: u16,
    cross: bool,
) -> Result<(i128, i128)> {
    let margin_at = |bps: u16| -> Result<i128> {
        let numerator = checked(notional.checked_mul(i128::from(bps)))?;
        checked((checked(numerator.checked_add(9999))? / 10000).checked_mul(BASE_SCALE))
    };
    let maintenance = if cross {
        margin_at(maintenance_bps)?
    } else {
        0
    };
    Ok((margin_at(floor.max(initial_bps))?, maintenance))
}

// Inline, not `funded_health/tests.rs`: a directory under `instructions/`
// is an instruction domain to the handler inventory test.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        instructions::settlement::auth::order::OrderError,
        instructions::settlement::auth::settle_order::SignedOrderError,
    };

    /// Exactly these errors of the market price and funding index reads are
    /// "no usable value now" (a cover lends nothing and succeeds); everything
    /// else, including other enums' errors at the same number, refuses.
    #[test]
    fn price_unavailable_is_pinned_to_typed_errors() {
        let yes: Vec<Error> = vec![
            VegaError::OracleStale.into(),
            VegaError::OracleConfidenceTooWide.into(),
            VegaError::OracleSanityFailed.into(),
            VegaError::InvalidOracle.into(),
            FundingAdmissionError::Interval.into(),
        ];
        for e in &yes {
            assert!(price_unavailable(e), "{e:?}");
        }
        let no: Vec<Error> = vec![
            ClearingError::Health.into(),
            ClearingError::Binding.into(),
            ClearingError::Dependencies.into(),
            ClearingError::Unsupported.into(),
            VegaError::MarketNotActive.into(),
            VegaError::MathOverflow.into(),
            // No longer returned by any price read.
            VegaError::OracleNotTrading.into(),
            FundingAdmissionError::Binding.into(),
            OrderError::InvalidTriggerSource.into(),
            SignedOrderError::TriggerOracleStale.into(),
            SignedOrderError::OrderRecordMismatch.into(),
            ProgramError::InvalidAccountData.into(),
        ];
        for e in &no {
            assert!(!price_unavailable(e), "{e:?}");
        }
        // Defence in depth (every enum has its own code range now): an error
        // of another enum carrying an oracle error's number is not one.
        for known in &yes {
            let Error::AnchorError(k) = known else {
                unreachable!()
            };
            let other = anchor_lang::error::AnchorError {
                error_name: format!("Other{}", k.error_name),
                error_code_number: k.error_code_number,
                error_msg: k.error_msg.clone(),
                error_origin: None,
                compared_values: None,
            };
            assert!(
                !price_unavailable(&Error::AnchorError(Box::new(other))),
                "{}",
                k.error_name
            );
        }
    }

    /// Price feeds may repeat each other; no other key may repeat, in any
    /// slot, feeds' included.
    #[test]
    fn only_price_feeds_may_repeat() {
        let keys: Vec<Pubkey> = (0..8).map(|_| Pubkey::new_unique()).collect();
        let owner = Pubkey::new_unique();
        let check = |named: &[usize], remaining: &[usize], positions: usize| {
            let mut lamports = vec![0u64; named.len() + remaining.len()];
            let mut data: Vec<Vec<u8>> = vec![vec![]; named.len() + remaining.len()];
            let idx: Vec<usize> = named.iter().chain(remaining).copied().collect();
            let infos: Vec<AccountInfo> = lamports
                .iter_mut()
                .zip(data.iter_mut())
                .zip(&idx)
                .map(|((l, d), i)| {
                    AccountInfo::new(&keys[*i], false, false, l, d, &owner, false, 0)
                })
                .collect();
            let (n, r) = infos.split_at(named.len());
            require_distinct_except_feeds(n, r, positions).map(|_| ())
        };
        let deps = |r: Result<()>| match r {
            Err(Error::AnchorError(x)) => x.error_code_number,
            other => panic!("{other:?}"),
        };
        let dependencies = u32::from(ClearingError::Dependencies);
        // One triple (market 2, feed 3, funding 4), one pair (asset 5, feed 6).
        check(&[0, 1], &[2, 3, 4, 5, 6], 1).unwrap();
        // The market's feed shared with the collateral token.
        check(&[0, 1], &[2, 3, 4, 5, 3], 1).unwrap();
        // Any other repeat.
        assert_eq!(deps(check(&[0, 1], &[2, 3, 2, 5, 6], 1)), dependencies);
        assert_eq!(deps(check(&[0, 1], &[2, 3, 4, 5, 2], 1)), dependencies);
        assert_eq!(deps(check(&[0, 1], &[2, 3, 4, 3, 6], 1)), dependencies);
        assert_eq!(deps(check(&[0, 1], &[2, 0, 4, 5, 6], 1)), dependencies);
        assert_eq!(deps(check(&[0, 0], &[], 0)), dependencies);
        // A flat trader: only pairs.
        check(&[0], &[5, 6, 7, 6], 0).unwrap();
        assert_eq!(deps(check(&[0], &[5, 6, 6], 0)), dependencies);
    }

    /// Cross maintenance margin, leg by leg: the market's rate on the
    /// notional, rounded up to the whole cash unit, never the signed floor;
    /// an isolated leg adds none. One cross leg of 105,000 (mark × quantity
    /// = 105,000,000,000,000 numerator units) at 300 bps and one isolated leg.
    #[test]
    fn cross_maintenance_counts_cross_legs_at_the_market_rate_rounded_up() {
        let notional = 105_000_000_000_000i128;
        let (im, mm) = leg_margins(notional, 1_000, 500, 300, true).unwrap();
        assert_eq!(
            im,
            notional * 1_000 / 10_000 * BASE_SCALE,
            "floor raises IM"
        );
        assert_eq!(mm, notional * 300 / 10_000 * BASE_SCALE, "no floor on MM");
        let (iso_im, iso_mm) = leg_margins(notional, 0, 500, 300, false).unwrap();
        assert_eq!(iso_im, notional * 500 / 10_000 * BASE_SCALE);
        assert_eq!(iso_mm, 0, "an isolated leg adds no cross maintenance");
        // Round up: 1 unit × 300 bps = 0.03 -> 1 cash unit.
        assert_eq!(
            leg_margins(1, 0, 500, 300, true).unwrap(),
            (BASE_SCALE, BASE_SCALE)
        );
        assert_eq!(leg_margins(0, 0, 500, 300, true).unwrap(), (0, 0));
        // 10,001 × 300 / 10,000 = 300.03 -> 301.
        assert_eq!(
            leg_margins(10_001, 0, 0, 300, true).unwrap().1,
            301 * BASE_SCALE
        );
        // Summed as `cross_initial_margin` sums them: one cross leg and one
        // isolated leg give the cross leg's maintenance only, rounded up.
        let mut sum = CrossMargin {
            equity: 10,
            required: 0,
            maintenance: 0,
        };
        sum.add_leg(true, -3, im, mm).unwrap();
        sum.add_leg(false, -1_000, iso_im, iso_mm).unwrap();
        assert_eq!(
            sum,
            CrossMargin {
                equity: 7,
                required: im,
                maintenance: 3_150_000_000_000 * BASE_SCALE,
            }
        );
        // An isolated leg's maintenance never enters, even if passed.
        sum.add_leg(false, 0, 1, 1).unwrap();
        assert_eq!(sum.maintenance, 3_150_000_000_000 * BASE_SCALE);
        let (_, odd) = leg_margins(10_001, 0, 0, 300, true).unwrap();
        let mut one = CrossMargin {
            equity: 0,
            required: 0,
            maintenance: 0,
        };
        one.add_leg(true, 0, 0, odd).unwrap();
        assert_eq!(one.maintenance, 301 * BASE_SCALE, "rounded up");
    }

    fn read(
        reads: MarketReads,
        deferred: &mut Option<Error>,
        trusted: Result<TrustedMarket>,
        index: Result<i128>,
    ) -> Result<bool> {
        read_market(reads, deferred, trusted, || index).map(|r| r.is_some())
    }

    fn trusted() -> TrustedMarket {
        TrustedMarket {
            key: Pubkey::new_unique(),
            mark: 105_000_000_000,
            mark_publish_time: 0,
            index: 105_000_000_000,
            index_publish_time: 0,
            initial_bps: 500,
            maintenance_bps: 300,
        }
    }

    fn code(e: Error) -> u32 {
        match e {
            Error::AnchorError(x) => x.error_code_number,
            e => panic!("{e:?}"),
        }
    }

    /// For the cover, a price that cannot be used is kept until every market is
    /// bound: a malformed funding market of the same or a later position still
    /// refuses with its own error. The withdrawals keep returning the first error.
    #[test]
    fn cover_reads_bind_every_market_before_a_price_is_unavailable() {
        let stale = || Err(error!(VegaError::OracleStale));
        let binding = || Err(error!(ClearingError::Binding));
        // Read-only: the first error, as before.
        let mut d = None;
        assert_eq!(
            code(read(MarketReads::ReadOnly, &mut d, stale(), binding()).unwrap_err()),
            u32::from(VegaError::OracleStale)
        );
        assert!(d.is_none());
        // Cover, one market: stale price, malformed funding market -> Binding.
        let mut d = None;
        assert_eq!(
            code(read(MarketReads::Cover, &mut d, stale(), binding()).unwrap_err()),
            u32::from(ClearingError::Binding)
        );
        // Cover, two markets: the first is stale (kept), the second malformed.
        let mut d = None;
        assert!(!read(MarketReads::Cover, &mut d, stale(), Ok(0)).unwrap());
        assert!(d.as_ref().is_some_and(price_unavailable));
        assert_eq!(
            code(read(MarketReads::Cover, &mut d, Ok(trusted()), binding()).unwrap_err()),
            u32::from(ClearingError::Binding)
        );
        // Cover: a stale funding interval after a usable price is kept too, and
        // the first unavailable error is the one reported.
        let mut d = None;
        assert!(!read(
            MarketReads::Cover,
            &mut d,
            Ok(trusted()),
            Err(error!(FundingAdmissionError::Interval))
        )
        .unwrap());
        assert!(!read(MarketReads::Cover, &mut d, stale(), Ok(0)).unwrap());
        assert_eq!(code(d.unwrap()), u32::from(FundingAdmissionError::Interval));
        // Both usable: read.
        let mut d = None;
        assert!(read(MarketReads::Cover, &mut d, Ok(trusted()), Ok(7)).unwrap());
        assert!(d.is_none());
    }
}
