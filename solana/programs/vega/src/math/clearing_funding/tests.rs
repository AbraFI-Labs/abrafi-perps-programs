use super::*;
use crate::clearing::{
    apply_pair, apply_pair_priced, CashPosition, ClearingError, MarketTotals, PricedPairTransition,
    BASE_SCALE,
};
use proptest::prelude::*;

// Test-only independent census: cash is an account/compartment vector, while
// positions and indices are market vectors. No per-position cash replicas.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Book {
    cash: [FundingCashState; 4],
    positions: [[FundingPosition; 4]; 2],
    markets: [FundingMarketTotals; 2],
    indices: [FundingIndex; 2],
    totals: FundingTotals,
    custody: i128,
}

impl Book {
    fn new() -> Self {
        Self {
            cash: [FundingCashState {
                cash_numerator: 10_000_000,
                remainder: 0,
            }; 4],
            positions: [[FundingPosition::default(); 4]; 2],
            markets: [FundingMarketTotals::default(); 2],
            indices: [FundingIndex::default(); 2],
            totals: FundingTotals {
                cash_numerator: 40_000_000,
                remainder: 0,
            },
            custody: 40_000_000 * 1_000_000,
        }
    }

    fn census(&self) {
        assert_eq!(
            self.totals.cash_numerator,
            self.cash.iter().map(|c| c.cash_numerator).sum::<i128>()
        );
        assert_eq!(
            self.totals.remainder,
            self.cash.iter().map(|c| c.remainder).sum::<i128>()
        );
        let mut basis = 0;
        let mut pending = 0;
        for m in 0..2 {
            let p = &self.positions[m];
            let t = self.markets[m];
            assert_eq!(
                t.clearing.quantity,
                p.iter().map(|p| p.quantity).sum::<i128>()
            );
            assert_eq!(
                t.clearing.basis_numerator,
                p.iter().map(|p| p.basis_numerator).sum::<i128>()
            );
            assert_eq!(
                t.funding_basis_numerator,
                p.iter()
                    .map(|p| p.quantity * p.entry.numerator)
                    .sum::<i128>()
            );
            basis += t.clearing.basis_numerator;
            pending += t.clearing.quantity * self.indices[m].numerator - t.funding_basis_numerator;
        }
        assert_eq!(
            (self.totals.cash_numerator - basis) * 1_000_000 + self.totals.remainder - pending,
            self.custody
        );
    }

    fn interval(&mut self, market: usize, price: u64, rate: i64) {
        self.indices[market] = self.indices[market].accrue(price, rate).unwrap();
        self.census();
    }

    fn trade(&mut self, m: usize, buy: usize, sell: usize, q: i128, price: i128) {
        let old = self.clone();
        let next = apply_funded_pair(
            FundedPairState {
                buyer_cash: self.cash[buy],
                buyer_position: self.positions[m][buy],
                seller_cash: self.cash[sell],
                seller_position: self.positions[m][sell],
                market: self.markets[m],
                totals: self.totals,
            },
            self.indices[m],
            q,
            price,
        )
        .unwrap();
        self.cash[buy] = next.buyer_cash;
        self.cash[sell] = next.seller_cash;
        self.positions[m][buy] = next.buyer_position;
        self.positions[m][sell] = next.seller_position;
        self.markets[m] = next.market;
        self.totals = next.totals;
        // Independent exact account-value oracle, including signed basis
        // removal and full-old-q funding, not the implementation's sync.
        for (a, d) in [(buy, q), (sell, -q)] {
            let p = old.positions[m][a];
            let closed = if p.quantity.signum() == d.signum() {
                0
            } else {
                p.quantity.abs().min(d.abs())
            };
            let removed = if closed == 0 {
                0
            } else if closed == p.quantity.abs() {
                p.basis_numerator
            } else {
                p.basis_numerator * closed / p.quantity.abs()
            };
            let realized = p.quantity.signum() * closed * price - removed;
            let exact = old.cash[a].cash_numerator * 1_000_000 + old.cash[a].remainder
                - p.quantity * (self.indices[m].numerator - p.entry.numerator)
                + realized * 1_000_000;
            assert_eq!(
                self.cash[a].cash_numerator * 1_000_000 + self.cash[a].remainder,
                exact
            );
            assert_eq!(self.positions[m][a].quantity, p.quantity + d);
            assert_eq!(
                self.positions[m][a].basis_numerator,
                p.basis_numerator - removed + (d + p.quantity.signum() * closed) * price
            );
            assert_eq!(self.positions[m][a].entry, self.indices[m]);
            assert!(self.cash[a].remainder.abs() < 1_000_000);
        }
        for a in 0..4 {
            if a != buy && a != sell {
                assert_eq!(self.cash[a], old.cash[a]);
                assert_eq!(self.positions[m][a], old.positions[m][a]);
            }
            assert_eq!(self.positions[1 - m][a], old.positions[1 - m][a]);
        }
        assert_eq!(self.markets[1 - m], old.markets[1 - m]);
        self.census();
    }
}

#[test]
fn aggregate_signed_three_party_partial_increase_flip_census() {
    for rate in [-1000, 1000] {
        let mut b = Book::new();
        b.trade(0, 0, 1, 3, 600_001); // A/X
        b.interval(0, 700_003, rate);
        b.trade(0, 2, 0, 1, 800_007); // Y/A partial; X absent
        b.trade(0, 0, 2, 2, 500_003); // increase at same F (no double funding)
        b.interval(0, 900_011, -rate);
        b.trade(0, 2, 0, 7, 700_009); // flip, whole old q sync
        b.interval(0, 300_013, rate);
        b.trade(0, 1, 2, 3, 700_009); // previously absent X finally syncs
    }
}

#[test]
fn aggregate_fractional_debt_flat_reopen_zero_quantity() {
    let mut b = Book::new();
    b.cash = [FundingCashState::default(); 4];
    b.totals = FundingTotals::default();
    b.custody = 0;
    b.trade(0, 0, 1, 1, 600_001);
    b.interval(0, 600_001, 1);
    b.trade(0, 1, 0, 1, 600_001);
    assert_eq!(b.positions[0][0].quantity, 0);
    assert_eq!(
        (b.cash[0].cash_numerator, b.cash[0].remainder),
        (0, -600_001)
    );
    let flat_cash = b.cash;
    b.interval(0, 200_000_000_000, 1000);
    b.trade(0, 0, 1, 1, 600_001); // zero old q must not accrue, reset debt or snapshot
    assert_eq!(b.cash, flat_cash);
    b.interval(0, 600_001, 1);
    b.trade(0, 1, 0, 1, 600_001);
    assert_eq!(
        (b.cash[0].cash_numerator, b.cash[0].remainder),
        (-1, -200_002)
    );
    assert_eq!(
        (b.cash[1].cash_numerator, b.cash[1].remainder),
        (1, 200_002)
    );
}

#[test]
fn aggregate_same_account_multimarket_cash_carry_owned_once() {
    let mut b = Book::new();
    b.cash = [FundingCashState::default(); 4];
    b.totals = FundingTotals::default();
    b.custody = 0;
    b.trade(0, 0, 1, 1, 600_001);
    b.trade(1, 0, 2, 1, 600_001);
    b.interval(0, 600_001, 1);
    b.trade(0, 1, 0, 1, 600_001);
    assert_eq!(b.cash[0].remainder, -600_001);
    b.interval(1, 400_001, 1);
    b.trade(1, 2, 0, 1, 600_001);
    assert_eq!((b.cash[0].cash_numerator, b.cash[0].remainder), (-1, -2));
    assert_eq!(b.positions[0][0].quantity, 0);
    assert_eq!(b.positions[1][0].quantity, 0);
    for n in 0..80usize {
        let m = n % 2;
        b.interval(m, 700_001 + n as u64, if n % 3 == 0 { -1 } else { 1 });
        b.trade(
            m,
            n % 4,
            (n + 1) % 4,
            (n % 5 + 1) as i128,
            500_003 + n as i128,
        );
    }
}

#[test]
fn aggregate_isolated_compartments_do_not_share_or_reset_carry() {
    // Slots 0 and 3 model the same owner in separate isolated compartments.
    // Identity binding is caller-owned; each slot has its own cash/carry.
    let mut b = Book::new();
    b.cash = [FundingCashState::default(); 4];
    b.cash[3].cash_numerator = 7;
    b.totals = FundingTotals {
        cash_numerator: 7,
        remainder: 0,
    };
    b.custody = 7_000_000;
    b.trade(0, 0, 1, 1, 600_001);
    b.trade(0, 3, 2, 1, 600_001);
    b.interval(0, 600_001, 1);
    b.trade(0, 1, 0, 1, 600_001);
    let first_compartment = b.cash[0];
    assert_eq!(first_compartment.remainder, -600_001);
    assert_eq!(b.cash[3].cash_numerator, 7);
    b.trade(0, 2, 3, 1, 600_001);
    assert_eq!(b.cash[0], first_compartment);
    assert_eq!(
        (b.cash[3].cash_numerator, b.cash[3].remainder),
        (6, 399_999)
    );
    b.interval(0, 900_007, -1);
    b.trade(0, 3, 2, 1, 600_001);
    assert_eq!(b.cash[0], first_compartment);
    assert_eq!(
        (b.cash[3].cash_numerator, b.cash[3].remainder),
        (6, 399_999)
    );
}

#[test]
fn aggregate_second_leg_refusals_leave_all_inputs_unchanged() {
    use crate::clearing::ClearingError;
    let mut state = FundedPairState::default();
    state.buyer_position.quantity = 1;
    state.buyer_position.basis_numerator = 1;
    state.seller_position.quantity = i128::MAX;
    state.seller_position.basis_numerator = i128::MAX;
    let funding_overflow = (
        state,
        FundingIndex { numerator: 2 },
        FundedPairError::Funding(FundingError::Overflow),
    );
    state.seller_position.quantity = 1;
    state.seller_position.basis_numerator = -1;
    let invalid_second_fill = (
        state,
        FundingIndex { numerator: 600_001 },
        FundedPairError::Clearing(ClearingError::InvalidPosition),
    );
    state.seller_position.basis_numerator = 3;
    state.seller_cash.cash_numerator = i128::MIN;
    let overflow_second_fill = (
        state,
        FundingIndex { numerator: 1 },
        FundedPairError::Clearing(ClearingError::Overflow),
    );
    for (state, index, error) in [funding_overflow, invalid_second_fill, overflow_second_fill] {
        let inputs = (state, index, 1, 1);
        let saved = inputs;
        // The first leg has a genuine funding change before the second refuses.
        let first = FundingState {
            position: CashPosition {
                quantity: 1,
                basis_numerator: 1,
                cash_numerator: 0,
            },
            ..Default::default()
        }
        .sync(index)
        .unwrap();
        assert_ne!(first.remainder, 0);
        let result =
            std::panic::catch_unwind(|| apply_funded_pair(inputs.0, inputs.1, inputs.2, inputs.3));
        assert_eq!(result.unwrap(), Err(error));
        assert_eq!(inputs, saved);
    }
}

#[test]
fn aggregate_bounds_refuse_even_if_later_leg_would_cancel() {
    use crate::clearing::ClearingError;
    let overflow = FundedPairError::Funding(FundingError::Overflow);
    let mut cases = Vec::new();
    let mut s = FundedPairState::default();
    s.buyer_position.quantity = -1;
    s.buyer_position.basis_numerator = -1;
    s.totals.cash_numerator = i128::MAX;
    cases.push(("C sync", s, 1_000_000, 1, 1, overflow));
    s.totals.cash_numerator = 0;
    s.totals.remainder = i128::MAX;
    cases.push(("R sync", s, 1, 1, 1, overflow));
    s = FundedPairState::default();
    s.buyer_position.quantity = 1;
    s.buyer_position.basis_numerator = 1;
    s.market.funding_basis_numerator = i128::MAX;
    cases.push(("H sync", s, 1, 1, 1, overflow));
    s = FundedPairState::default();
    cases.push(("H fill product", s, i128::MAX, 2, 1, overflow));
    s.market.funding_basis_numerator = i128::MAX;
    cases.push(("H fill sum", s, 1, 1, 1, overflow));
    s = FundedPairState::default();
    s.buyer_position.quantity = -1;
    s.buyer_position.basis_numerator = -3;
    s.seller_position.quantity = 1;
    s.seller_position.basis_numerator = 1;
    s.totals.cash_numerator = i128::MAX;
    cases.push((
        "C fill",
        s,
        0,
        1,
        2,
        FundedPairError::Clearing(ClearingError::Overflow),
    ));
    s.totals.cash_numerator = 0;
    s.market.clearing.basis_numerator = i128::MAX;
    cases.push((
        "B fill",
        s,
        0,
        1,
        2,
        FundedPairError::Clearing(ClearingError::Overflow),
    ));
    for (label, s, f, q, price, expected) in cases {
        let inputs = (s, FundingIndex { numerator: f }, q, price);
        let saved = inputs;
        let result =
            std::panic::catch_unwind(|| apply_funded_pair(inputs.0, inputs.1, inputs.2, inputs.3));
        assert_eq!(result.unwrap(), Err(expected), "{label}");
        assert_eq!(inputs, saved, "{label}");
    }
}

#[test]
fn aggregate_absent_counterparty_real_pair() {
    let zero = FundingIndex::default();
    let mut state = FundedPairState::default();
    state.buyer_cash.cash_numerator = 10;
    state.seller_cash.cash_numerator = 20;
    state.totals.cash_numerator = 60; // includes absent Y's 30
    let ax = apply_funded_pair(state, zero, 1, 600_001).unwrap();
    let x = (ax.seller_cash, ax.seller_position);
    let first = zero.accrue(600_001, 1).unwrap();
    let ya = apply_funded_pair(
        FundedPairState {
            buyer_cash: FundingCashState {
                cash_numerator: 30,
                ..Default::default()
            },
            buyer_position: FundingPosition::default(),
            seller_cash: ax.buyer_cash,
            seller_position: ax.buyer_position,
            market: ax.market,
            totals: ax.totals,
        },
        first,
        1,
        600_001,
    )
    .unwrap();
    assert_eq!(
        ya.totals.cash_numerator,
        ya.buyer_cash.cash_numerator + ya.seller_cash.cash_numerator + x.0.cash_numerator
    );
    assert_eq!(
        ya.totals.remainder,
        ya.buyer_cash.remainder + ya.seller_cash.remainder + x.0.remainder
    );
    assert_eq!(ya.market.funding_basis_numerator, 600_001);
    assert_eq!(
        ya.market.funding_basis_numerator,
        ya.buyer_position.quantity * ya.buyer_position.entry.numerator
            + ya.seller_position.quantity * ya.seller_position.entry.numerator
            + x.1.quantity * x.1.entry.numerator
    );
    assert_eq!(
        (ya.totals.cash_numerator - ya.market.clearing.basis_numerator) * 1_000_000
            + ya.totals.remainder
            - (ya.market.clearing.quantity * first.numerator - ya.market.funding_basis_numerator),
        60_000_000
    );
    assert_eq!(x, (ax.seller_cash, ax.seller_position));
}

#[test]
fn nonzero_cash_normalization_matches_exact_signed_value() {
    for cash in [-5, 0, 5] {
        for quantity in [-3, -1, 0, 1, 3] {
            let mut state = FundingState::default();
            state.position.cash_numerator = cash;
            state.position.quantity = quantity;
            let mut index = FundingIndex::default();
            let mut exact = cash * 1_000_000;
            for rate in [1, 1, -1, -1, -1, 1] {
                index = index.accrue(600_001, rate).unwrap();
                exact -= quantity * 600_001 * i128::from(rate);
                state = state.sync(index).unwrap();
                assert_eq!(state.position.cash_numerator, exact / 1_000_000);
                assert_eq!(state.remainder, exact % 1_000_000);
                assert_eq!(state.sync(index).unwrap(), state);
            }
        }
    }
}

#[test]
fn real_close_flat_sync_and_reopen_preserve_fractional_debt() {
    use crate::clearing::{apply_pair, MarketTotals};
    let open = apply_pair(
        CashPosition::default(),
        CashPosition::default(),
        MarketTotals::default(),
        0,
        1,
        600_001,
    )
    .unwrap();
    let first = FundingIndex::default().accrue(600_001, 1).unwrap();
    let mut a = FundingState::default();
    let mut b = FundingState::default();
    a.position = open.buyer;
    b.position = open.seller;
    a = a.sync(first).unwrap();
    b = b.sync(first).unwrap();
    assert_eq!(a.remainder, -600_001);
    assert_eq!(b.remainder, 600_001);
    let closed = apply_pair(b.position, a.position, open.market, 0, 1, 600_001).unwrap();
    a.position = closed.seller;
    b.position = closed.buyer;
    let flat_index = first.accrue(200_000_000_000, 1000).unwrap();
    a = a.sync(flat_index).unwrap();
    b = b.sync(flat_index).unwrap();
    assert_eq!(a.position.quantity, 0);
    assert_eq!(a.remainder, -600_001);
    assert_eq!(a.sync(flat_index).unwrap(), a);
    let reopened = apply_pair(a.position, b.position, closed.market, 0, 1, 600_001).unwrap();
    a.position = reopened.buyer;
    b.position = reopened.seller;
    let last = flat_index.accrue(600_001, 1).unwrap();
    a = a.sync(last).unwrap();
    b = b.sync(last).unwrap();
    assert_eq!((a.position.cash_numerator, a.remainder), (-1, -200_002));
    assert_eq!((b.position.cash_numerator, b.remainder), (1, 200_002));
    assert_eq!(a.sync(last).unwrap(), a);
}

#[test]
fn whole_old_quantity_sync_precedes_real_partial_increase_and_flip() {
    use crate::clearing::{apply_pair, MarketTotals};
    for (increase, fill, next_q, expected_cash) in [
        (false, 500_000, 500_000, -200_000_000_000_000),
        (true, 1_000_000, 2_000_000, -500_000_000_000_000),
        (false, 1_500_000, -500_000, 0),
    ] {
        let open = apply_pair(
            CashPosition::default(),
            CashPosition::default(),
            MarketTotals::default(),
            0,
            1_000_000,
            100_000_000_000,
        )
        .unwrap();
        let first = FundingIndex::default()
            .accrue(100_000_000_000, 1000)
            .unwrap();
        let mut a = FundingState::default();
        let mut b = FundingState::default();
        a.position = open.buyer;
        b.position = open.seller;
        a = a.sync(first).unwrap();
        b = b.sync(first).unwrap();
        assert_eq!(a.position.cash_numerator, -100_000_000_000_000);
        assert_eq!(b.position.cash_numerator, 100_000_000_000_000);
        let (buyer, seller) = if increase {
            (a.position, b.position)
        } else {
            (b.position, a.position)
        };
        let changed = apply_pair(buyer, seller, open.market, 0, fill, 100_000_000_000).unwrap();
        (a.position, b.position) = if increase {
            (changed.buyer, changed.seller)
        } else {
            (changed.seller, changed.buyer)
        };
        assert_eq!(a.position.quantity, next_q);
        assert_eq!(a.sync(first).unwrap(), a);
        let second = first.accrue(200_000_000_000, 1000).unwrap();
        a = a.sync(second).unwrap();
        b = b.sync(second).unwrap();
        assert_eq!(a.position.cash_numerator, expected_cash);
        assert_eq!(b.position.cash_numerator, -expected_cash);
        assert_eq!(
            a.position.cash_numerator + b.position.cash_numerator,
            changed.total_cash_numerator
        );
    }
}

#[test]
fn sync_intermediate_overflows_refuse_without_changing_snapshots() {
    // Even q=0 cannot excuse an unrepresentable index difference; even
    // division/cancellation that would make a final value fit cannot excuse
    // overflowing a specified financial intermediate.
    let cases = [
        ("difference", 0, 0, 0, i128::MIN, i128::MAX),
        ("negative difference", 0, 0, 0, i128::MAX, i128::MIN),
        ("quantity negation", i128::MIN, 0, 0, 0, 0),
        ("product", i128::MAX, 0, 0, 0, 2),
        ("carry sum", -1, 0, 1, 0, i128::MAX),
        ("positive cash", -1, i128::MAX, 0, 0, 1_000_000),
        ("negative cash", 1, i128::MIN, 0, 0, 1_000_000),
        ("cash before normalization", -1, i128::MAX, -1, 0, 1_000_002),
    ];
    let mut failures = Vec::new();
    for (label, quantity, cash_numerator, remainder, entry, current) in cases {
        let state = FundingState {
            position: CashPosition {
                quantity,
                cash_numerator,
                basis_numerator: 0,
            },
            entry: FundingIndex { numerator: entry },
            remainder,
        };
        let index = FundingIndex { numerator: current };
        let saved = (state, index);
        let result = std::panic::catch_unwind(|| state.sync(index));
        if !matches!(result, Ok(Err(FundingError::Overflow))) {
            failures.push(label);
        }
        assert_eq!((state, index), saved);
    }
    assert!(failures.is_empty(), "missing checked refusal: {failures:?}");
}

#[test]
fn index_overflow_refuses_without_changing_input() {
    for (numerator, rate) in [(i128::MAX, 1), (i128::MIN, -1)] {
        let index = FundingIndex { numerator };
        assert_eq!(index.accrue(1, rate), Err(FundingError::Overflow));
        assert_eq!(index.numerator, numerator);
    }
}

#[test]
fn invalid_intervals_refuse_without_changing_index() {
    let index = FundingIndex::default().accrue(42, 1000).unwrap();
    let saved = index;
    for (price, rate) in [
        (0, 0),
        (0, 1000),
        (1, 1001),
        (1, -1001),
        (1, i64::MIN),
        (1, i64::MAX),
    ] {
        assert_eq!(
            index.accrue(price, rate),
            Err(FundingError::InvalidInterval)
        );
        assert_eq!(index, saved);
    }
    assert_eq!(index.accrue(u64::MAX, 0).unwrap(), index);
}

#[test]
fn fractional_carry_survives_split_sync_and_sign_reversal() {
    for quantity in [-1, 1] {
        let state = FundingState {
            position: CashPosition {
                quantity,
                ..CashPosition::default()
            },
            ..FundingState::default()
        };
        let first = FundingIndex::default().accrue(600_001, 1).unwrap();
        let second = first.accrue(600_001, 1).unwrap();
        let partial = state.sync(first).unwrap();
        assert_eq!(partial.remainder, -quantity * 600_001);
        let split = partial.sync(second).unwrap();
        assert_eq!(split, state.sync(second).unwrap());
        assert_eq!(split.position.cash_numerator, -quantity);
        assert_eq!(split.remainder, -quantity * 200_002);
        let reversed = second.accrue(1_400_003, -1).unwrap();
        let final_state = split.sync(reversed).unwrap();
        assert_eq!(final_state, state.sync(reversed).unwrap());
        assert_eq!(final_state.position.cash_numerator, 0);
        assert_eq!(final_state.remainder, quantity * 200_001);
    }
}

#[test]
fn changing_price_and_signed_rates_retain_each_interval() {
    for (quantity, rate, expected) in [
        (1_000_000, 1000, -300_000_000_000_000),
        (-1_000_000, 1000, 300_000_000_000_000),
        (1_000_000, -1000, 300_000_000_000_000),
        (-1_000_000, -1000, -300_000_000_000_000),
    ] {
        let first = FundingIndex::default()
            .accrue(100_000_000_000, rate)
            .unwrap();
        let second = first.accrue(200_000_000_000, rate).unwrap();
        let state = FundingState {
            position: CashPosition {
                quantity,
                ..CashPosition::default()
            },
            ..FundingState::default()
        };
        let split = state.sync(first).unwrap().sync(second).unwrap();
        let once = state.sync(second).unwrap();
        assert_eq!(split, once);
        assert_eq!(once.position.cash_numerator, expected);
        assert_eq!(once.sync(second).unwrap(), once);
    }
}

#[test]
fn one_base_100k_ten_bps_is_100_usd() {
    let index = FundingIndex::default()
        .accrue(100_000_000_000, 1000)
        .unwrap();
    let state = FundingState {
        position: CashPosition {
            quantity: 1_000_000,
            basis_numerator: 100_000_000_000_000_000,
            ..CashPosition::default()
        },
        ..FundingState::default()
    };
    let paid = state.sync(index).unwrap();
    assert_eq!(paid.position.cash_numerator, -100_000_000_000_000);
    assert_eq!(paid.remainder, 0);
    assert_eq!(paid.entry, index);
}

// ---- Two-price pairs: each leg at its own price, the gap returned to the caller ----

const P100K: i128 = 100_000_000_000;

fn usd(value: i128) -> i128 {
    value * 1_000_000 * BASE_SCALE
}

fn held(cash: i128, quantity: i128, entry: i128) -> CashPosition {
    CashPosition {
        cash_numerator: cash,
        quantity,
        basis_numerator: quantity * entry,
    }
}

// (name, buyer, seller, market, total cash, quantity): one coherent two-account book per case.
// The buyer holds a 2.0 short and the seller a 2.0 long, both entered at 100k, so buying
// 0.5 / 2.0 / 3.0 is a partial close / full close / flip for both legs.
fn fixtures() -> [(
    &'static str,
    CashPosition,
    CashPosition,
    MarketTotals,
    i128,
    i128,
); 4] {
    let short = held(usd(20_000), -2 * BASE_SCALE, P100K);
    let long = held(usd(20_000), 2 * BASE_SCALE, P100K);
    let held_market = MarketTotals {
        quantity: 0,
        basis_numerator: short.basis_numerator + long.basis_numerator,
    };
    let flat = held(usd(20_000), 0, 0);
    [
        (
            "open",
            flat,
            flat,
            MarketTotals::default(),
            usd(40_000),
            BASE_SCALE,
        ),
        (
            "partial close",
            short,
            long,
            held_market,
            usd(40_000),
            BASE_SCALE / 2,
        ),
        (
            "full close",
            short,
            long,
            held_market,
            usd(40_000),
            2 * BASE_SCALE,
        ),
        (
            "flip",
            short,
            long,
            held_market,
            usd(40_000),
            3 * BASE_SCALE,
        ),
    ]
}

fn custody(t: &PricedPairTransition) -> i128 {
    t.pair.total_cash_numerator - t.pair.market.basis_numerator
}

#[test]
fn priced_pair_at_equal_prices_matches_apply_pair() {
    for (name, buyer, seller, market, cash, q) in fixtures() {
        for p in [1, P100K, 105_000_000_000, 95_000_000_001] {
            let plain = apply_pair(buyer, seller, market, cash, q, p).unwrap();
            let priced = apply_pair_priced(buyer, seller, market, cash, q, p, p).unwrap();
            assert_eq!(priced.pair, plain, "{name} at {p}");
            assert_eq!(priced.price_gap_numerator, 0, "{name} at {p}");
        }
    }
}

#[test]
fn priced_pair_gap_is_quantity_times_price_difference() {
    let flat = CashPosition::default();
    let q = 1_000_000;
    let (high, low) = (100_040_000_000, 100_000_000_000);
    let up = apply_pair_priced(flat, flat, MarketTotals::default(), 0, q, high, low).unwrap();
    assert_eq!(up.price_gap_numerator, 40_000_000 * 1_000_000);
    let down = apply_pair_priced(flat, flat, MarketTotals::default(), 0, q, low, high).unwrap();
    assert_eq!(down.price_gap_numerator, -(40_000_000 * 1_000_000));
    // Each leg is at its own price.
    assert_eq!(up.pair.buyer.basis_numerator, q * high);
    assert_eq!(up.pair.seller.basis_numerator, -q * low);
    assert_eq!(up.pair.market.quantity, 0);
}

#[test]
fn priced_pair_custody_moves_by_the_gap() {
    for (name, buyer, seller, market, cash, q) in fixtures() {
        let before = cash - market.basis_numerator;
        for (pb, ps) in [
            (100_040_000_000, P100K),
            (P100K, 100_100_000_000),
            (110_000_000_000, 90_000_000_000),
            (90_000_000_000, 110_000_000_000),
        ] {
            let t = apply_pair_priced(buyer, seller, market, cash, q, pb, ps).unwrap();
            assert_eq!(t.price_gap_numerator, q * (pb - ps), "{name}");
            assert_eq!(
                custody(&t),
                before - t.price_gap_numerator,
                "{name} {pb}/{ps}"
            );
            // The pool total moves only by the two legs' realized amounts.
            assert_eq!(
                t.pair.total_cash_numerator - cash,
                t.pair.buyer_realized_numerator + t.pair.seller_realized_numerator
            );
            assert_eq!(t.pair.buyer.quantity - buyer.quantity, q, "{name}");
            assert_eq!(t.pair.seller.quantity - seller.quantity, -q, "{name}");
            assert_eq!(t.pair.market.quantity, market.quantity, "{name}");
            if name != "open" {
                // Both legs close (or flip) against their 100k entry: both realize P&L.
                assert_eq!(
                    t.pair.buyer_realized_numerator,
                    (P100K - pb) * q.min(2 * BASE_SCALE)
                );
                assert_eq!(
                    t.pair.seller_realized_numerator,
                    (ps - P100K) * q.min(2 * BASE_SCALE)
                );
            }
        }
    }
}

// A buyer of 1.0 at the slice price 100,040 is filled 0.6 against a seller at 100,000 and 0.4
// against a maker at 100,100: the gaps cancel and every quantity nets to zero.
#[test]
fn priced_pair_slice_with_crossing_and_maker_nets_to_zero_gap() {
    let start = held(usd(50_000), 0, 0);
    let slice = 100_040_000_000;
    let cross = apply_pair_priced(
        start,
        start,
        MarketTotals::default(),
        usd(150_000),
        600_000,
        slice,
        P100K,
    )
    .unwrap();
    let maker = apply_pair_priced(
        cross.pair.buyer,
        start,
        cross.pair.market,
        cross.pair.total_cash_numerator,
        400_000,
        slice,
        100_100_000_000,
    )
    .unwrap();
    assert_eq!(cross.price_gap_numerator + maker.price_gap_numerator, 0);
    let buyer = maker.pair.buyer;
    assert_eq!(buyer.quantity, BASE_SCALE);
    assert_eq!(buyer.basis_numerator, BASE_SCALE * slice);
    assert_eq!(
        buyer.quantity + cross.pair.seller.quantity + maker.pair.seller.quantity,
        0
    );
    assert_eq!(maker.pair.market.quantity, 0);
    assert_eq!(custody(&maker), usd(150_000));
}

#[test]
fn priced_pair_refuses_a_non_positive_price_on_either_side() {
    let flat = CashPosition::default();
    let m = MarketTotals::default();
    for (pb, ps) in [(0, P100K), (P100K, 0), (-1, P100K), (P100K, -1), (0, 0)] {
        assert_eq!(
            apply_pair_priced(flat, flat, m, 0, BASE_SCALE, pb, ps),
            Err(ClearingError::InvalidFill)
        );
    }
    assert_eq!(
        apply_pair_priced(flat, flat, m, 0, 0, P100K, P100K),
        Err(ClearingError::InvalidFill)
    );
}

#[test]
fn priced_pair_boundary_values() {
    let flat = CashPosition::default();
    let m = MarketTotals::default();
    // One atom, one price micro-unit apart.
    let t = apply_pair_priced(flat, flat, m, 0, 1, 2, 1).unwrap();
    assert_eq!(t.price_gap_numerator, 1);
    assert_eq!(custody(&t), -1);
    // The largest supported quantity and price.
    let (q, p) = (1_000_000_000_000i128, 1_000_000_000_000_000i128);
    let t = apply_pair_priced(flat, flat, m, 0, q, p, 1).unwrap();
    assert_eq!(t.price_gap_numerator, q * (p - 1));
    let t = apply_pair_priced(flat, flat, m, 0, q, 1, p).unwrap();
    assert_eq!(t.price_gap_numerator, -q * (p - 1));
    assert_eq!(custody(&t), q * (p - 1));
    // A product beyond i128 refuses rather than wraps, on either leg.
    let huge = i128::MAX / 2;
    assert_eq!(
        apply_pair_priced(flat, flat, m, 0, huge, 3, 1),
        Err(ClearingError::Overflow)
    );
    assert_eq!(
        apply_pair_priced(flat, flat, m, 0, huge, 1, 3),
        Err(ClearingError::Overflow)
    );
}

// Cash within this distance of an i128 bound can overflow when a leg's realized P&L
// (at most about 2 × 10^27 here) is added; anything further away cannot.
const EDGE: i128 = 10_000_000_000_000_000_000_000_000_000;

// Mostly moderate cash, so the identity is exercised, with a share near either i128 bound,
// so the refusal path runs too.
fn cash_value() -> impl Strategy<Value = i128> {
    prop_oneof![
        4 => -1_000_000_000_000_000_000_000_000i128..=1_000_000_000_000_000_000_000_000,
        1 => (i128::MAX - EDGE)..=i128::MAX,
        1 => i128::MIN..=(i128::MIN + EDGE),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2048, ..ProptestConfig::default() })]

    #[test]
    fn priced_pair_conserves_custody_with_the_gap(
        qb in -1_000_000_000_000i128..=1_000_000_000_000,
        qs in -1_000_000_000_000i128..=1_000_000_000_000,
        eb in 1i128..=1_000_000_000_000_000,
        es in 1i128..=1_000_000_000_000_000,
        cb in cash_value(),
        cs in cash_value(),
        total in cash_value(),
        q in 1i128..=1_000_000_000_000,
        pb in 1i128..=1_000_000_000_000_000,
        ps in 1i128..=1_000_000_000_000_000,
    ) {
        let buyer = held(cb, qb, eb);
        let seller = held(cs, qs, es);
        let market = MarketTotals {
            quantity: qb + qs,
            basis_numerator: buyer.basis_numerator + seller.basis_numerator,
        };
        match apply_pair_priced(buyer, seller, market, total, q, pb, ps) {
            Ok(t) => {
                prop_assert_eq!(t.price_gap_numerator, q * (pb - ps));
                // Custody (total cash minus market basis) moves by minus the gap; written as
                // differences so the check itself cannot overflow at edge cash values.
                prop_assert_eq!(
                    (t.pair.total_cash_numerator - total)
                        - (t.pair.market.basis_numerator - market.basis_numerator),
                    -t.price_gap_numerator
                );
                prop_assert_eq!(t.pair.buyer.quantity, qb + q);
                prop_assert_eq!(t.pair.seller.quantity, qs - q);
                prop_assert_eq!(t.pair.market.quantity, market.quantity);
                prop_assert_eq!(
                    t.pair.market.basis_numerator,
                    t.pair.buyer.basis_numerator + t.pair.seller.basis_numerator
                );
            }
            Err(e) => {
                // A refusal is either cash plus realized P&L passing a bound (only possible
                // near one) or a partial close's `basis × closed` product leaving i128.
                prop_assert_eq!(e, ClearingError::Overflow);
                let near_bound = |v: i128| v > i128::MAX - EDGE || v < i128::MIN + EDGE;
                let wide_close = |p: CashPosition| p.basis_numerator.checked_mul(q).is_none();
                prop_assert!(
                    near_bound(cb)
                        || near_bound(cs)
                        || near_bound(total)
                        || wide_close(buyer)
                        || wide_close(seller)
                );
            }
        }
    }
}

// Realized P&L that would carry a leg's cash or the pool total past an i128 bound is refused.
#[test]
fn priced_pair_refuses_cash_and_pool_overflow() {
    let m = MarketTotals {
        quantity: 0,
        basis_numerator: 0,
    };
    // A short entered at 100k closes at 90k for a gain; a long at 100k closes at 90k for a
    // loss, and a long at 80k for a gain.
    let short = |cash| held(cash, -BASE_SCALE, P100K);
    let long = |cash| held(cash, BASE_SCALE, P100K);
    let cheap_long = |cash| held(cash, BASE_SCALE, 80_000_000_000);
    let close = 90_000_000_000;
    let ok = apply_pair_priced(short(0), long(0), m, 0, BASE_SCALE, close, close).unwrap();
    assert!(ok.pair.buyer_realized_numerator > 0 && ok.pair.seller_realized_numerator < 0);
    for (buyer, seller, total) in [
        (short(i128::MAX), long(0), 0),
        (short(0), long(i128::MIN), 0),
        (short(0), cheap_long(0), i128::MAX),
    ] {
        assert_eq!(
            apply_pair_priced(buyer, seller, m, total, BASE_SCALE, close, close),
            Err(ClearingError::Overflow)
        );
    }
}

fn funded_fixtures() -> [(FundedPairState, i128); 4] {
    let f = FundingIndex {
        numerator: 7_000_003,
    };
    fixtures().map(|(_, buyer, seller, market, cash, q)| {
        let split = |c: CashPosition| {
            (
                FundingCashState {
                    cash_numerator: c.cash_numerator,
                    remainder: 0,
                },
                FundingPosition {
                    quantity: c.quantity,
                    basis_numerator: c.basis_numerator,
                    entry: f,
                },
            )
        };
        let (buyer_cash, buyer_position) = split(buyer);
        let (seller_cash, seller_position) = split(seller);
        (
            FundedPairState {
                buyer_cash,
                buyer_position,
                seller_cash,
                seller_position,
                market: FundingMarketTotals {
                    clearing: market,
                    funding_basis_numerator: (buyer.quantity + seller.quantity) * f.numerator,
                },
                totals: FundingTotals {
                    cash_numerator: cash,
                    remainder: 0,
                },
            },
            q,
        )
    })
}

#[test]
fn funded_priced_pair_at_equal_prices_matches_apply_funded_pair() {
    let current = FundingIndex {
        numerator: 7_000_003 + 100_000_000_000 * 1000,
    };
    for (state, q) in funded_fixtures() {
        for p in [1, P100K, 105_000_000_000] {
            let plain = apply_funded_pair(state, current, q, p).unwrap();
            let (priced, gap) = apply_funded_pair_priced(state, current, q, p, p).unwrap();
            assert_eq!(priced, plain);
            assert_eq!(gap, 0);
            // The funding basis depends on quantity and index only, not on either price.
            let (apart, gap) =
                apply_funded_pair_priced(state, current, q, p + 40_000_000, p).unwrap();
            assert_eq!(gap, q * 40_000_000);
            assert_eq!(
                apart.market.funding_basis_numerator,
                plain.market.funding_basis_numerator
            );
            assert_eq!(apart.buyer_position.entry, plain.buyer_position.entry);
            assert_eq!(
                (apart.totals.cash_numerator - apart.market.clearing.basis_numerator)
                    - (plain.totals.cash_numerator - plain.market.clearing.basis_numerator),
                -gap
            );
        }
    }
    let (state, q) = funded_fixtures()[0];
    assert_eq!(
        apply_funded_pair_priced(state, current, q, P100K, 0),
        Err(FundedPairError::Clearing(ClearingError::InvalidFill))
    );
}
