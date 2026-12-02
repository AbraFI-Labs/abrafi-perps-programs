use super::*;
use crate::math::liquidation::position_upnl;

/// The shift lowers the profit by exactly the amount for a long and a
/// short winner, at any mark, and never changes the size.
#[test]
fn loss_adl_entry_shift_is_exact_for_both_sides() {
    let m = Pubkey::new_unique();
    for (q, basis) in [(3i128, 3 * 100_000_000_000), (-3, -3 * 120_000_000_000)] {
        let e = PositionEntry {
            market: m,
            quantity: q,
            basis_numerator: basis,
            funding_index: 0,
        };
        for amount in [1u64, 7, 1_000_000] {
            let n = shifted(e, loss_adl_basis_shift(amount).unwrap()).unwrap();
            assert_eq!(n.quantity, q);
            for mark in [90_000_000_000u64, 110_000_000_000, 130_000_000_000] {
                let before = position_upnl(q, e.basis_numerator, mark, 5, 2).unwrap();
                let after = position_upnl(q, n.basis_numerator, mark, 5, 2).unwrap();
                assert_eq!(before - after, i128::from(amount) * 1_000_000_000_000, "q {q} amount {amount} mark {mark}");
            }
        }
    }
    let e = PositionEntry {
        market: m,
        quantity: 1,
        basis_numerator: i128::MAX,
        funding_index: 0,
    };
    assert!(shifted(e, 1).is_err(), "never wraps");
}

/// The fixed lock count is the instruction's named accounts plus Vega's
/// program and the compute budget program: a wrong count would send a
/// winner that fits whole through its snapshot, or one that does not
/// whole.
#[test]
fn fixed_keys_are_the_named_accounts_plus_two_programs() {
    use anchor_lang::ToAccountMetas;
    let k = Pubkey::new_unique();
    let named = crate::accounts::LossAdl {
        vega_state: k,
        config: k,
        pool: k,
        policy: k,
        perp_market: k,
        book: k,
        oracle: k,
        safety_feed: k,
        funding_market: k,
        event: k,
        trader_account: k,
        cash: k,
        portfolio: k,
        compartment: k,
        settlement: k,
        settlement_ledger: k,
        winner_trader_account: k,
        winner_cash: k,
        winner_portfolio: k,
        winner_collateral: k,
        winner_health: k,
        signer: k,
        rate: crate::accounts::SettlementRateAccounts {
            settlement_rate: k,
            staking_vault: k,
            susdaf_mint: k,
        },
    }
    .to_account_metas(None)
    .len();
    assert_eq!(named, 25);
    assert_eq!(LOSS_ADL_FIXED_KEYS, named + 2);
}

/// A levy moves a winner's basis toward the mark but never to 0 or past
/// it: a long's basis only rises; a short's may rise to just below 0 and
/// no further.
#[test]
fn a_levy_never_takes_the_basis_to_zero_or_past_it() {
    let m = Pubkey::new_unique();
    let e = |q: i128, basis: i128| PositionEntry {
        market: m,
        quantity: q,
        basis_numerator: basis,
        funding_index: 0,
    };
    let short = e(-1, -100);
    assert!(levy_keeps_basis_side(short, shifted(short, 99).unwrap()));
    assert!(
        !levy_keeps_basis_side(short, shifted(short, 100).unwrap()),
        "basis 0 under an open short"
    );
    assert!(
        !levy_keeps_basis_side(short, shifted(short, 101).unwrap()),
        "past 0"
    );
    let long = e(2, 200);
    assert!(levy_keeps_basis_side(long, shifted(long, 1_000).unwrap()));
}

/// Realized P&L after a levy, long and short (the integration test
/// `realized_pnl_after_a_loss_adl_levy_is_exact` runs the long on the
/// bank): a partial close of `c` of `q` removes `trunc(B' × c / q)` of the
/// levied basis `B'` and realizes `−c × p − removed` (signed delta `c`),
/// the full close realizes the rest, and together they realize exactly the
/// levy less than the same closes without it.
#[test]
fn realized_pnl_after_a_levy_is_exact_for_both_sides() {
    use crate::clearing::{apply_leg, CashPosition};
    let m = Pubkey::new_unique();
    for (q, basis, price) in [
        (4i128, 4 * 100_000_007i128, 115_000_003i128),
        (-4, -4 * 120_000_011, 101_000_013),
    ] {
        let amount = 100u64;
        let entry = PositionEntry { market: m, quantity: q, basis_numerator: basis, funding_index: 0 };
        let levied = shifted(entry, loss_adl_basis_shift(amount).unwrap()).unwrap();
        assert!(levy_keeps_basis_side(entry, levied));
        let close = |b: i128| {
            let mut p = CashPosition { cash_numerator: 0, quantity: q, basis_numerator: b };
            let mut total = 0i128;
            for c in [-q.signum(), -q + q.signum()] {
                let old = p;
                let (next, realized) = apply_leg(p, c, price).unwrap();
                let removed = if old.quantity + c == 0 {
                    old.basis_numerator
                } else {
                    old.basis_numerator * c.abs() / old.quantity.abs()
                };
                assert_eq!(realized, -c * price - removed, "q {q} close {c}");
                assert_eq!(next.basis_numerator, old.basis_numerator - removed, "q {q} close {c}: basis left");
                total += realized;
                p = next;
            }
            assert_eq!((p.quantity, p.basis_numerator), (0, 0), "q {q}: flat");
            total
        };
        assert_eq!(
            close(basis) - close(levied.basis_numerator),
            loss_adl_basis_shift(amount).unwrap(),
            "q {q}: the levy lowers the realized P&L by exactly its shift"
        );
    }
}
