//! Pure, finite funding arithmetic; not a handler or backing certificate.
//!
//! `FundingIndex` is a price-weighted index whose exact integer numerator is
//! denominated in (USD/base) / 10^12. One explicitly admitted interval adds
//! `price_micro * rate_millionths`, with price in USD/base / 10^6 and the rate
//! within the market's governed funding cap. No division occurs during accrual.
//! The private index has only a zero/default baseline, never an implicit
//! conversion from legacy dimensionless cumulative rates.
//!
//! For the WHOLE old signed quantity q (base / 10^6), sync computes
//! `g = -q * (current - entry)` in USD / 10^18. Positive rates debit longs and
//! credit shorts; negative rates reverse that sign. Existing clearing cash is
//! USD / 10^12. Its exact funded value is cash + remainder / 10^6 in those cash
//! numerator units. Signed division/remainder truncate toward zero, followed
//! by sign normalization across the cash/remainder boundary. No fractional
//! credit or debt is discarded: |remainder| < 10^6, with the sign of nonzero
//! cash (either sign when cash is zero). This is a sync postcondition; replacing
//! position after a fill can require normalization on the next sync.
//!
//! All financial intermediates use checked i128, including index difference,
//! negation, product, carry addition and cash addition BEFORE normalization.
//! An unrepresentable intermediate refuses even if algebraic reordering could
//! yield a representable final value. Copy inputs remain unchanged on refusal.
//!
//! Composition: sync each old state at the same admitted index BEFORE changing
//! quantity via `clearing::apply_pair`; feed its positions into apply_pair and
//! replace only the returned positions in the same funding states. Preserve the
//! private snapshot and carry through increase, partial close, flip, flat and
//! reopen. For a new flat state, sync to the admitted index before opening.
//! Do not reset the state to Default when flat. Each successful sync advances
//! the snapshot once; repeated sync at the same index adds no funding.
//!
//! `apply_funded_pair` provides the finite Copy-in/complete-return composition.
//! Account/compartment cash+carry is separate from per-market quantity/basis/entry.
//! It maintains market H=sum(q*f) in USD/10^18 and Q/B in clearing units, and
//! global C (USD/10^12) and R=sum(account carry) (USD/10^18), by touched deltas.
//! For a complete census, exact custody is
//! `(C - sum(B))*10^6 + R - sum(Q*F-H)`. Balanced pair fills preserve Q; no
//! assumption about an absent account's cash or snapshot replaces its aggregate.
//! Conservation across index accrual requires a complete balanced book (Q=0)
//! or an explicit protocol counter-account; unbalanced/vAMM books are unqualified.
//!
//! The caller still owns coherent market/version/epoch and distinct participant
//! bindings, interval admission, sourcing, authentication and durable commit.
//! FundingState remains a one-position arithmetic adapter, NOT a persisted
//! portfolio. Never duplicate cash/carry per market, or reset them when flat.
//! No cadence, smoothing, migration, solvency, fees or payout policy is added;
//! legacy helpers, rate production, account layouts and activation remain intact.
//! Durable versioned snapshots, handler admission/health/backing and compiled
//! qualification remain separate gates. Finite census tests are arithmetic
//! evidence, NOT a global-solvency certificate or G3/activation approval.

use crate::clearing::CashPosition;

/// Opaque price-weighted numerator, (USD/base) / 10^12; Default is zero only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FundingIndex {
    // Restored only by the crate's authenticated units=1/epoch-bound handler.
    pub(crate) numerator: i128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FundingError {
    Overflow,
    InvalidInterval,
}

impl FundingIndex {
    /// Accrue exactly one caller-admitted interval; positive micro-price and
    /// the existing signed rate cap are checked here, not scheduler admission.
    #[cfg(test)]
    pub fn accrue(self, price_micro: u64, rate_millionths: i64) -> Result<Self, FundingError> {
        let cap = crate::math::funding::max_funding_rate_6dec();
        if price_micro == 0 || !(-cap..=cap).contains(&rate_millionths) {
            return Err(FundingError::InvalidInterval);
        }
        let increment = i128::from(price_micro)
            .checked_mul(i128::from(rate_millionths))
            .ok_or(FundingError::Overflow)?;
        Ok(Self {
            numerator: self
                .numerator
                .checked_add(increment)
                .ok_or(FundingError::Overflow)?,
        })
    }
}

/// Copy snapshot of clearing cash/position plus private entry and exact dust.
/// Default is a fresh, flat, zero-index baseline, never legacy conversion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FundingState {
    /// Existing clearing representation. Replace from apply_pair only AFTER sync;
    /// retain this funding state rather than recreating it on close/reopen.
    pub position: CashPosition,
    entry: FundingIndex,
    remainder: i128,
}

impl FundingState {
    /// Settle the whole old signed quantity, retain normalized USD/10^18 dust,
    /// then advance entry once. No caller snapshot changes on checked refusal.
    pub fn sync(mut self, current: FundingIndex) -> Result<Self, FundingError> {
        let delta = current
            .numerator
            .checked_sub(self.entry.numerator)
            .ok_or(FundingError::Overflow)?;
        let funding = self
            .position
            .quantity
            .checked_neg()
            .and_then(|q| q.checked_mul(delta))
            .and_then(|g| g.checked_add(self.remainder))
            .ok_or(FundingError::Overflow)?;
        self.position.cash_numerator = self
            .position
            .cash_numerator
            .checked_add(funding / 1_000_000)
            .ok_or(FundingError::Overflow)?;
        self.remainder = funding % 1_000_000;
        if self.position.cash_numerator > 0 && self.remainder < 0 {
            self.position.cash_numerator = self
                .position
                .cash_numerator
                .checked_sub(1)
                .ok_or(FundingError::Overflow)?;
            self.remainder = self
                .remainder
                .checked_add(1_000_000)
                .ok_or(FundingError::Overflow)?;
        } else if self.position.cash_numerator < 0 && self.remainder > 0 {
            self.position.cash_numerator = self
                .position
                .cash_numerator
                .checked_add(1)
                .ok_or(FundingError::Overflow)?;
            self.remainder = self
                .remainder
                .checked_sub(1_000_000)
                .ok_or(FundingError::Overflow)?;
        }
        self.entry = current;
        Ok(self)
    }
}

/// One account/isolated compartment owns cash and carry ONCE across its markets.
/// Not serialized; caller authenticates identity and supplies distinct parties.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FundingCashState {
    pub cash_numerator: i128,
    pub(crate) remainder: i128,
}

/// One market's position, deliberately containing no account cash or carry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FundingPosition {
    pub quantity: i128,
    pub basis_numerator: i128,
    pub(crate) entry: FundingIndex,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FundingMarketTotals {
    pub clearing: crate::clearing::MarketTotals,
    /// H=sum(q*f), USD / 10^18, including absent accounts.
    pub funding_basis_numerator: i128,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FundingTotals {
    /// C, USD / 10^12, across accounts/compartments counted once.
    pub cash_numerator: i128,
    /// R=sum(account signed carry), USD / 10^18; not normalized globally.
    pub remainder: i128,
}

/// Copy-in, complete-return boundary; no partial updates escape on refusal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FundedPairState {
    pub buyer_cash: FundingCashState,
    pub buyer_position: FundingPosition,
    pub seller_cash: FundingCashState,
    pub seller_position: FundingPosition,
    pub market: FundingMarketTotals,
    pub totals: FundingTotals,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FundedPairError {
    Funding(FundingError),
    Clearing(crate::clearing::ClearingError),
}

#[cfg(test)]
pub fn apply_funded_pair(
    state: FundedPairState,
    current: FundingIndex,
    quantity: i128,
    price_micro: i128,
) -> Result<FundedPairState, FundedPairError> {
    apply_funded_pair_priced(state, current, quantity, price_micro, price_micro).map(|(s, _)| s)
}

/// `apply_funded_pair` with each leg at its own price (`clearing::apply_pair_priced`); also
/// returns the pair's price gap. Funding sync and the funding basis H move by quantity × index
/// only, so they are the same at any pair of prices.
pub fn apply_funded_pair_priced(
    mut state: FundedPairState,
    current: FundingIndex,
    quantity: i128,
    buyer_price_micro: i128,
    seller_price_micro: i128,
) -> Result<(FundedPairState, i128), FundedPairError> {
    let pack = |cash: FundingCashState, position: FundingPosition| FundingState {
        position: CashPosition {
            cash_numerator: cash.cash_numerator,
            quantity: position.quantity,
            basis_numerator: position.basis_numerator,
        },
        entry: position.entry,
        remainder: cash.remainder,
    };
    let mut buyer = pack(state.buyer_cash, state.buyer_position)
        .sync(current)
        .map_err(FundedPairError::Funding)?;
    let mut seller = pack(state.seller_cash, state.seller_position)
        .sync(current)
        .map_err(FundedPairError::Funding)?;
    // Only touched deltas enter the global ledger; absent cash/carry/H survives.
    let overflow = FundedPairError::Funding(FundingError::Overflow);
    for (old_cash, old_position, synced) in [
        (state.buyer_cash, state.buyer_position, buyer),
        (state.seller_cash, state.seller_position, seller),
    ] {
        let cash_delta = synced
            .position
            .cash_numerator
            .checked_sub(old_cash.cash_numerator)
            .ok_or(overflow)?;
        let carry_delta = synced
            .remainder
            .checked_sub(old_cash.remainder)
            .ok_or(overflow)?;
        state.totals.cash_numerator = state
            .totals
            .cash_numerator
            .checked_add(cash_delta)
            .ok_or(overflow)?;
        state.totals.remainder = state
            .totals
            .remainder
            .checked_add(carry_delta)
            .ok_or(overflow)?;
        let h_delta = current
            .numerator
            .checked_sub(old_position.entry.numerator)
            .and_then(|d| old_position.quantity.checked_mul(d))
            .ok_or(overflow)?;
        state.market.funding_basis_numerator = state
            .market
            .funding_basis_numerator
            .checked_add(h_delta)
            .ok_or(overflow)?;
    }
    let crate::clearing::PricedPairTransition {
        pair: fill,
        price_gap_numerator,
    } = crate::clearing::apply_pair_priced(
        buyer.position,
        seller.position,
        state.market.clearing,
        state.totals.cash_numerator,
        quantity,
        buyer_price_micro,
        seller_price_micro,
    )
    .map_err(FundedPairError::Clearing)?;
    for (old, new) in [(buyer.position, fill.buyer), (seller.position, fill.seller)] {
        let h_delta = new
            .quantity
            .checked_sub(old.quantity)
            .and_then(|d| d.checked_mul(current.numerator))
            .ok_or(overflow)?;
        state.market.funding_basis_numerator = state
            .market
            .funding_basis_numerator
            .checked_add(h_delta)
            .ok_or(overflow)?;
    }
    buyer.position = fill.buyer;
    seller.position = fill.seller;
    state.buyer_cash = FundingCashState {
        cash_numerator: buyer.position.cash_numerator,
        remainder: buyer.remainder,
    };
    state.seller_cash = FundingCashState {
        cash_numerator: seller.position.cash_numerator,
        remainder: seller.remainder,
    };
    state.buyer_position = FundingPosition {
        quantity: buyer.position.quantity,
        basis_numerator: buyer.position.basis_numerator,
        entry: buyer.entry,
    };
    state.seller_position = FundingPosition {
        quantity: seller.position.quantity,
        basis_numerator: seller.position.basis_numerator,
        entry: seller.entry,
    };
    state.market.clearing = fill.market;
    state.totals.cash_numerator = fill.total_cash_numerator;
    Ok((state, price_gap_numerator))
}

#[cfg(test)]
mod tests;
