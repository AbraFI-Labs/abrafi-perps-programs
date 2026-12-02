//! Signed clearing arithmetic shared by the funding-domain settlement, claim and margin code.
//! Handler-specific authentication, health, custody and cutover limits are in
//! `clearing_core`; this arithmetic alone is not payout or release approval.
//!
//! Representation: quantity is signed six-decimal base atoms; price is positive
//! USD micro-units per base. Cash and signed entry basis retain the exact integer
//! numerator `base_atoms * price_micro` (USD / 10^12). Thus a quote micro-unit
//! deposited into canonical cash is multiplied by BASE_SCALE exactly once. A
//! quote deposit must NOT also be valued as an independent token claim. Native
//! collateral stays in mint atoms; VaultLedger.total_claimed retains its separate
//! anti-duplicate-deposit meaning. This module does not modify either ledger.
//!
//! No division truncates cash. Partial reductions remove proportional basis with
//! signed division toward zero, retaining the remainder in the open position;
//! the final close/flip consumes all remaining old basis. A later token boundary
//! must retain fractional cash, never silently drop debt or round a payout up.
//! For a coherent two-sided book, Q=sum(quantity)=0 and B=sum(basis_numerator):
//! `custody_numerator = total_cash_numerator - B`. At any common mark P this is
//! also `sum(cash + quantity * P - basis)`. Pair realization need not sum to zero.
//!
//! This bounded transition does not authenticate identities, aggregate history,
//! deposits, markets, versions or solvency. The future caller must supply distinct
//! authenticated traders in one coherent market, sync funding, charge funded fees,
//! apply complete local health/risk checks, preserve replay protection, and commit
//! both legs and aggregates atomically. Cash here is the account-wide snapshot;
//! quantity/basis are for ONE market. The pool cash aggregate is updated only by
//! this fill's realized deltas, so unrelated accounts/markets remain untouched.
//! There is no funding, fee, withdrawal, native conversion, default, migration or
//! global-solvency certificate implemented here. This is not payment approval.
//!
//! All financial arithmetic is checked i128. Unrepresentable intermediates refuse
//! even if an algebraically reordered result could fit. No state is mutated on
//! error: the API consumes Copy snapshots and returns one complete transition.

/// Base atoms per base unit. Price is USD micro-units per base unit.
pub const BASE_SCALE: i128 = 1_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CashPosition {
    pub cash_numerator: i128,
    pub quantity: i128,
    pub basis_numerator: i128,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MarketTotals {
    pub quantity: i128,
    pub basis_numerator: i128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairTransition {
    pub buyer: CashPosition,
    pub seller: CashPosition,
    pub market: MarketTotals,
    pub total_cash_numerator: i128,
    pub buyer_realized_numerator: i128,
    pub seller_realized_numerator: i128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClearingError {
    Overflow,
    InvalidFill,
    InvalidPosition,
}

/// A pair whose buyer and seller legs were applied at their own prices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PricedPairTransition {
    pub pair: PairTransition,
    /// `quantity × (buyer_price − seller_price)`, signed, in cash numerator units.
    pub price_gap_numerator: i128,
}

// One fill on one market; the caller must supply two distinct authenticated traders. Market
// quantity is untouched because the legs net to zero; the pool cash total moves only by the two
// legs' realized amounts.
#[cfg(test)]
pub fn apply_pair(
    buyer: CashPosition,
    seller: CashPosition,
    market: MarketTotals,
    total_cash_numerator: i128,
    quantity: i128,
    price_micro: i128,
) -> Result<PairTransition, ClearingError> {
    apply_pair_priced(
        buyer,
        seller,
        market,
        total_cash_numerator,
        quantity,
        price_micro,
        price_micro,
    )
    .map(|t| t.pair)
}

/// `apply_pair` with the buyer's leg at `buyer_price_micro` and the seller's at
/// `seller_price_micro`. Each leg realizes and moves basis exactly as a one-price fill at its
/// own price, so for every leg `realized − Δbasis = −quantity_delta × price`. Summed over the
/// pair, custody `total_cash − market.basis` falls by exactly `price_gap_numerator`: a positive
/// gap (buyer paid more than the seller received) is value the caller must hold for the venue,
/// a negative gap is value the caller must fund. With equal prices the gap is zero and this is
/// `apply_pair`.
pub fn apply_pair_priced(
    buyer: CashPosition,
    seller: CashPosition,
    market: MarketTotals,
    total_cash_numerator: i128,
    quantity: i128,
    buyer_price_micro: i128,
    seller_price_micro: i128,
) -> Result<PricedPairTransition, ClearingError> {
    if quantity <= 0 || buyer_price_micro <= 0 || seller_price_micro <= 0 {
        return Err(ClearingError::InvalidFill);
    }
    let (next_buyer, buyer_realized) = apply_leg(buyer, quantity, buyer_price_micro)?;
    let (next_seller, seller_realized) = apply_leg(
        seller,
        quantity.checked_neg().ok_or(ClearingError::Overflow)?,
        seller_price_micro,
    )?;
    let basis_delta = next_buyer
        .basis_numerator
        .checked_sub(buyer.basis_numerator)
        .and_then(|d| {
            next_seller
                .basis_numerator
                .checked_sub(seller.basis_numerator)
                .and_then(|s| d.checked_add(s))
        })
        .ok_or(ClearingError::Overflow)?;
    let realized = buyer_realized
        .checked_add(seller_realized)
        .ok_or(ClearingError::Overflow)?;
    // Both prices are positive, so their difference cannot overflow.
    let price_gap_numerator = quantity
        .checked_mul(buyer_price_micro - seller_price_micro)
        .ok_or(ClearingError::Overflow)?;
    Ok(PricedPairTransition {
        pair: PairTransition {
            buyer: next_buyer,
            seller: next_seller,
            market: MarketTotals {
                quantity: market.quantity,
                basis_numerator: market
                    .basis_numerator
                    .checked_add(basis_delta)
                    .ok_or(ClearingError::Overflow)?,
            },
            total_cash_numerator: total_cash_numerator
                .checked_add(realized)
                .ok_or(ClearingError::Overflow)?,
            buyer_realized_numerator: buyer_realized,
            seller_realized_numerator: seller_realized,
        },
        price_gap_numerator,
    })
}

pub(crate) fn apply_leg(
    old: CashPosition,
    delta: i128,
    price: i128,
) -> Result<(CashPosition, i128), ClearingError> {
    if old.quantity.signum() != old.basis_numerator.signum() {
        return Err(ClearingError::InvalidPosition);
    }
    let quantity = old
        .quantity
        .checked_add(delta)
        .ok_or(ClearingError::Overflow)?;
    let notional = delta.checked_mul(price).ok_or(ClearingError::Overflow)?;
    let (basis_numerator, realized) =
        if old.quantity == 0 || old.quantity.signum() == delta.signum() {
            (
                old.basis_numerator
                    .checked_add(notional)
                    .ok_or(ClearingError::Overflow)?,
                0,
            )
        } else if quantity == 0 {
            (
                0,
                notional
                    .checked_neg()
                    .and_then(|v| v.checked_sub(old.basis_numerator))
                    .ok_or(ClearingError::Overflow)?,
            )
        } else if old.quantity.signum() == quantity.signum() {
            let closed = delta.checked_abs().ok_or(ClearingError::Overflow)?;
            let old_abs = old.quantity.checked_abs().ok_or(ClearingError::Overflow)?;
            let removed = old
                .basis_numerator
                .checked_mul(closed)
                .and_then(|v| v.checked_div(old_abs))
                .ok_or(ClearingError::Overflow)?;
            (
                old.basis_numerator
                    .checked_sub(removed)
                    .ok_or(ClearingError::Overflow)?,
                notional
                    .checked_neg()
                    .and_then(|v| v.checked_sub(removed))
                    .ok_or(ClearingError::Overflow)?,
            )
        } else {
            // A flip consumes all old basis, then opens the residual at this fill.
            (
                quantity.checked_mul(price).ok_or(ClearingError::Overflow)?,
                old.quantity
                    .checked_mul(price)
                    .and_then(|v| v.checked_sub(old.basis_numerator))
                    .ok_or(ClearingError::Overflow)?,
            )
        };
    Ok((
        CashPosition {
            cash_numerator: old
                .cash_numerator
                .checked_add(realized)
                .ok_or(ClearingError::Overflow)?,
            quantity,
            basis_numerator,
        },
        realized,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Test-only dollar literals; production inputs are already typed/scaled.
    fn dollars(value: i128) -> i128 {
        value * 1_000_000 * BASE_SCALE
    }

    fn deposit(value: i128) -> CashPosition {
        CashPosition {
            cash_numerator: dollars(value),
            ..CashPosition::default()
        }
    }

    // Closing a 100k long against a 110k short at 105k pays both 5k: pair realization need not net
    // to zero, yet total cash minus market basis still equals custody.
    #[test]
    fn recovery_clearing_both_winners() {
        let custody = dollars(80_000);
        let ax = apply_pair(
            deposit(20_000),
            deposit(20_000),
            MarketTotals::default(),
            custody,
            BASE_SCALE,
            100_000_000_000,
        )
        .unwrap();
        let yb = apply_pair(
            deposit(20_000),
            deposit(20_000),
            ax.market,
            ax.total_cash_numerator,
            BASE_SCALE,
            110_000_000_000,
        )
        .unwrap();
        let ba = apply_pair(
            yb.seller,
            ax.buyer,
            yb.market,
            yb.total_cash_numerator,
            BASE_SCALE,
            105_000_000_000,
        )
        .unwrap();
        assert_eq!(ba.buyer_realized_numerator, dollars(5_000));
        assert_eq!(ba.seller_realized_numerator, dollars(5_000));
        assert_eq!(ba.buyer, deposit(25_000));
        assert_eq!(ba.seller, deposit(25_000));
        assert_eq!(ba.market.quantity, ax.seller.quantity + yb.buyer.quantity);
        assert_eq!(
            ba.market.basis_numerator,
            ax.seller.basis_numerator + yb.buyer.basis_numerator
        );
        assert_eq!(ba.total_cash_numerator - ba.market.basis_numerator, custody);
        assert_eq!(ax.seller.cash_numerator, dollars(20_000));
        assert_eq!(yb.buyer.cash_numerator, dollars(20_000));
    }

    #[test]
    fn recovery_clearing_partial_basis_remainder() {
        // Reachable mixed-entry basis: 1 atom @ 2, then 2 @ 4 => 3 atoms, basis 10.
        // All values here are exact numerators, deliberately below one quote atom.
        let first = apply_pair(
            CashPosition::default(),
            CashPosition::default(),
            MarketTotals::default(),
            0,
            1,
            2,
        )
        .unwrap();
        let added = apply_pair(
            first.buyer,
            first.seller,
            first.market,
            first.total_cash_numerator,
            2,
            4,
        )
        .unwrap();
        assert_eq!(added.buyer.basis_numerator, 10);
        assert_eq!(added.seller.basis_numerator, -10);
        let mut long = added.buyer;
        let mut short = added.seller;
        let mut market = added.market;
        let mut cash = added.total_cash_numerator;
        for (remaining, basis, pnl) in [(2, 7, 1), (1, 4, 1), (0, 0, 0)] {
            let next = apply_pair(short, long, market, cash, 1, 4).unwrap();
            long = next.seller;
            short = next.buyer;
            market = next.market;
            cash = next.total_cash_numerator;
            assert_eq!((long.quantity, long.basis_numerator), (remaining, basis));
            assert_eq!(
                (short.quantity, short.basis_numerator),
                (-remaining, -basis)
            );
            assert_eq!(
                (
                    next.seller_realized_numerator,
                    next.buyer_realized_numerator
                ),
                (pnl, -pnl)
            );
            assert_eq!(cash - market.basis_numerator, 0);
        }
        assert_eq!(long.cash_numerator, 2);
        assert_eq!(short.cash_numerator, -2); // debt and sub-micro cash are retained
        let once = apply_pair(
            added.seller,
            added.buyer,
            added.market,
            added.total_cash_numerator,
            3,
            4,
        )
        .unwrap();
        assert_eq!((once.buyer, once.seller), (short, long));
    }

    // A fill larger than the open position consumes all old basis, keeps the realized loss as
    // negative cash (an uncovered loss), and opens the residual at the fill price.
    #[test]
    fn recovery_clearing_flip_preserves_debt_and_new_basis() {
        let long = CashPosition {
            cash_numerator: 0,
            quantity: 3,
            basis_numerator: 10,
        };
        let short = CashPosition {
            cash_numerator: 0,
            quantity: -3,
            basis_numerator: -10,
        };
        let flipped = apply_pair(short, long, MarketTotals::default(), 0, 5, 4).unwrap();
        assert_eq!(
            flipped.buyer,
            CashPosition {
                cash_numerator: -2,
                quantity: 2,
                basis_numerator: 8
            }
        );
        assert_eq!(
            flipped.seller,
            CashPosition {
                cash_numerator: 2,
                quantity: -2,
                basis_numerator: -8
            }
        );
        assert_eq!(
            (
                flipped.buyer_realized_numerator,
                flipped.seller_realized_numerator
            ),
            (-2, 2)
        );
        let closed = apply_pair(
            flipped.seller,
            flipped.buyer,
            flipped.market,
            flipped.total_cash_numerator,
            2,
            4,
        )
        .unwrap();
        assert_eq!(closed.buyer_realized_numerator, 0);
        assert_eq!(closed.seller_realized_numerator, 0);
        assert_eq!(closed.buyer.cash_numerator, 2);
        assert_eq!(closed.seller.cash_numerator, -2);
        assert_eq!(closed.market, MarketTotals::default());
        assert_eq!(closed.total_cash_numerator, 0);
    }

    // Non-positive size or price, and a position whose quantity and basis signs disagree, are
    // refused before any arithmetic.
    #[test]
    fn recovery_clearing_refuses_invalid_inputs() {
        let flat = CashPosition::default();
        for (quantity, price) in [(0, 1), (-1, 1), (i128::MIN, 1), (1, 0), (1, -1)] {
            assert_eq!(
                apply_pair(flat, flat, MarketTotals::default(), 0, quantity, price),
                Err(ClearingError::InvalidFill)
            );
        }
        for (quantity, basis) in [(0, 1), (0, -1), (1, -1), (-1, 1), (1, 0), (-1, 0)] {
            let malformed = CashPosition {
                quantity,
                basis_numerator: basis,
                cash_numerator: 0,
            };
            assert_eq!(
                apply_pair(malformed, flat, MarketTotals::default(), 0, 1, 1),
                Err(ClearingError::InvalidPosition)
            );
            assert_eq!(
                apply_pair(flat, malformed, MarketTotals::default(), 0, 1, 1),
                Err(ClearingError::InvalidPosition)
            );
        }
    }

    // Every overflow point (open, add, partial-close product, leg cash, pool total, market basis)
    // returns Overflow instead of wrapping.
    #[test]
    fn recovery_clearing_overflow_is_atomic() {
        let flat = CashPosition::default();
        let market = MarketTotals::default();
        assert_eq!(
            apply_pair(flat, flat, market, 0, i128::MAX, 2),
            Err(ClearingError::Overflow)
        );
        let max_quantity = CashPosition {
            quantity: i128::MAX,
            basis_numerator: 1,
            ..flat
        };
        assert_eq!(
            apply_pair(max_quantity, flat, market, 0, 1, 1),
            Err(ClearingError::Overflow)
        );
        let min_quantity = CashPosition {
            quantity: i128::MIN,
            basis_numerator: -1,
            ..flat
        };
        assert_eq!(
            apply_pair(min_quantity, flat, market, 0, 1, 1),
            Err(ClearingError::Overflow)
        );
        let max_basis = CashPosition {
            quantity: 1,
            basis_numerator: i128::MAX,
            ..flat
        };
        assert_eq!(
            apply_pair(max_basis, flat, market, 0, 1, 1),
            Err(ClearingError::Overflow)
        );
        let partial_product = CashPosition {
            quantity: 3,
            basis_numerator: i128::MAX,
            ..flat
        };
        assert_eq!(
            apply_pair(flat, partial_product, market, 0, 2, 1),
            Err(ClearingError::Overflow)
        );
        let winner_short = CashPosition {
            quantity: -1,
            basis_numerator: -3,
            ..flat
        };
        let winner_long = CashPosition {
            quantity: 1,
            basis_numerator: 1,
            ..flat
        };
        assert_eq!(
            apply_pair(
                CashPosition {
                    cash_numerator: i128::MAX,
                    ..winner_short
                },
                winner_long,
                market,
                0,
                1,
                2
            ),
            Err(ClearingError::Overflow)
        );
        let loser_long = CashPosition {
            quantity: 1,
            basis_numerator: 3,
            cash_numerator: i128::MIN,
        };
        let snapshots = (winner_short, loser_long, market);
        assert_eq!(
            apply_pair(winner_short, loser_long, market, 0, 1, 2),
            Err(ClearingError::Overflow)
        );
        assert_eq!((winner_short, loser_long, market), snapshots); // seller fails after buyer calculation
        assert_eq!(
            apply_pair(winner_short, winner_long, market, i128::MAX, 1, 2),
            Err(ClearingError::Overflow)
        );
        assert_eq!(
            apply_pair(
                winner_short,
                winner_long,
                MarketTotals {
                    basis_numerator: i128::MAX,
                    ..market
                },
                0,
                1,
                2
            ),
            Err(ClearingError::Overflow)
        );
    }

    #[test]
    fn recovery_clearing_bounded_histories_conserve() {
        use rand::{rngs::StdRng, Rng, SeedableRng};
        let mut rng = StdRng::seed_from_u64(0xC1EA_1234);
        let mut accounts = [deposit(20_000); 16];
        let custody = accounts.iter().map(|a| a.cash_numerator).sum::<i128>();
        let mut cash = custody;
        let mut market = MarketTotals::default();
        for _ in 0..4_000 {
            let buy = rng.gen_range(0, accounts.len());
            let sell = (buy + rng.gen_range(1, accounts.len())) % accounts.len();
            let size = rng.gen_range(1, 2 * BASE_SCALE);
            let price = rng.gen_range(1, 110_000_000_000i128);
            let next =
                apply_pair(accounts[buy], accounts[sell], market, cash, size, price).unwrap();
            accounts[buy] = next.buyer;
            accounts[sell] = next.seller;
            market = next.market;
            cash = next.total_cash_numerator;
            assert_eq!(
                market.quantity,
                accounts.iter().map(|a| a.quantity).sum::<i128>()
            );
            assert_eq!(market.quantity, 0);
            assert_eq!(
                market.basis_numerator,
                accounts.iter().map(|a| a.basis_numerator).sum::<i128>()
            );
            assert_eq!(
                cash,
                accounts.iter().map(|a| a.cash_numerator).sum::<i128>()
            );
            assert_eq!(cash - market.basis_numerator, custody);
            assert_eq!(
                accounts
                    .iter()
                    .map(|a| a.cash_numerator + a.quantity * price - a.basis_numerator)
                    .sum::<i128>(),
                custody
            );
        }
        // Close the complete remaining book at one mark, without resetting debt.
        while let Some(buy) = accounts.iter().position(|a| a.quantity < 0) {
            let sell = accounts.iter().position(|a| a.quantity > 0).unwrap();
            let size = (-accounts[buy].quantity).min(accounts[sell].quantity);
            let next = apply_pair(
                accounts[buy],
                accounts[sell],
                market,
                cash,
                size,
                105_000_000_000,
            )
            .unwrap();
            accounts[buy] = next.buyer;
            accounts[sell] = next.seller;
            market = next.market;
            cash = next.total_cash_numerator;
            assert_eq!(cash - market.basis_numerator, custody);
        }
        assert!(accounts
            .iter()
            .all(|a| a.quantity == 0 && a.basis_numerator == 0));
        assert_eq!(market, MarketTotals::default());
        assert_eq!(cash, custody);
        assert_eq!(
            accounts.iter().map(|a| a.cash_numerator).sum::<i128>(),
            custody
        );
    }

    // A closes by selling to Y while X's short stays untouched until X later closes against Y;
    // cash minus basis equals custody after every step.
    #[test]
    fn recovery_clearing_three_party_cash_and_basis() {
        let a = deposit(20_000);
        let x = deposit(20_000);
        let y = deposit(20_000);
        let custody = dollars(60_000);
        let first = apply_pair(
            a,
            x,
            MarketTotals::default(),
            custody,
            BASE_SCALE,
            100_000_000_000,
        )
        .unwrap();
        let x_untouched = first.seller;
        let second = apply_pair(
            y,
            first.buyer,
            first.market,
            first.total_cash_numerator,
            BASE_SCALE,
            105_000_000_000,
        )
        .unwrap();
        assert_eq!(second.seller.cash_numerator, dollars(25_000));
        assert_eq!(second.seller_realized_numerator, dollars(5_000));
        assert_eq!(second.seller.quantity, 0);
        assert_eq!(second.seller.basis_numerator, 0);
        assert_eq!(
            x_untouched,
            CashPosition {
                cash_numerator: dollars(20_000),
                quantity: -BASE_SCALE,
                basis_numerator: -dollars(100_000)
            }
        );
        assert_eq!(second.buyer.basis_numerator, dollars(105_000));
        assert_eq!(second.market.quantity, 0);
        assert_eq!(second.market.basis_numerator, dollars(5_000));
        assert_eq!(
            second.total_cash_numerator - second.market.basis_numerator,
            custody
        );
        let final_close = apply_pair(
            x_untouched,
            second.buyer,
            second.market,
            second.total_cash_numerator,
            BASE_SCALE,
            105_000_000_000,
        )
        .unwrap();
        assert_eq!(final_close.buyer.cash_numerator, dollars(15_000));
        assert_eq!(final_close.buyer_realized_numerator, -dollars(5_000));
        assert_eq!(final_close.seller.cash_numerator, dollars(20_000));
        assert_eq!(final_close.market, MarketTotals::default());
        assert_eq!(final_close.total_cash_numerator, custody);
        assert_eq!(
            second.seller.cash_numerator
                + final_close.buyer.cash_numerator
                + final_close.seller.cash_numerator,
            custody
        );
    }
}
