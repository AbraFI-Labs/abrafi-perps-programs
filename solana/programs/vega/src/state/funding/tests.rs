use super::*;
use crate::math::share_ledger::Bucket;

#[test]
fn layouts_are_pinned() {
    let mut data = Vec::new();
    FundingCash::default().try_serialize(&mut data).unwrap();
    assert_eq!(data.len(), FundingCash::LEN);
    assert_eq!(FundingCash::LEN, 339);
    assert_eq!(FUNDING_CASH_VERSION, 3);
    let mut data = Vec::new();
    CashPool::default().try_serialize(&mut data).unwrap();
    assert_eq!(data.len(), CashPool::LEN);
    assert_eq!(CashPool::LEN, 214);
    assert_eq!(CASH_POOL_VERSION, 4);
}

/// The new fields are appended: every older offset is unchanged.
#[test]
fn share_fields_are_appended() {
    let c = FundingCash {
        usd_cash: -7,
        shares: 0x0102_0304,
        ..FundingCash::default()
    };
    let mut data = Vec::new();
    c.try_serialize(&mut data).unwrap();
    assert_eq!(&data[82..98], &(-7i128).to_le_bytes());
    assert_eq!(&data[323..339], &0x0102_0304i128.to_le_bytes());
    let p = CashPool {
        aggregate_shares: 9,
        ..CashPool::default()
    };
    let mut data = Vec::new();
    p.try_serialize(&mut data).unwrap();
    assert_eq!(&data[198..214], &9i128.to_le_bytes());
}

fn pool_with(cash: &[&FundingCash]) -> CashPool {
    CashPool {
        aggregate_shares: cash.iter().map(|c| c.shares).sum(),
        aggregate_cash: cash.iter().map(|c| c.usd_cash).sum(),
        ..CashPool::default()
    }
}

fn sums_match(pool: &CashPool, cash: &[&FundingCash]) {
    assert_eq!(
        pool.aggregate_shares,
        cash.iter().map(|c| c.shares).sum::<i128>()
    );
    assert_eq!(
        pool.aggregate_cash,
        cash.iter().map(|c| c.usd_cash).sum::<i128>()
    );
    for c in cash {
        assert!(c.shares >= 0 && c.usd_cash <= 0);
        assert!(c.shares == 0 || c.usd_cash == 0);
    }
}

/// A par write splits the balance (positive to shares, negative to USD),
/// keeps both pool sums equal to the accounts' and leaves the par sum to
/// the path, in either order of the two writes.
#[test]
fn par_writes_keep_aggregates_in_either_order() {
    for (start, next) in [
        (0i128, 50i128),
        (50, 20),
        (20, -30),
        (-30, -5),
        (-5, 40),
        (40, 40),
    ] {
        for cash_first in [true, false] {
            let other = FundingCash {
                shares: 100,
                ..FundingCash::default()
            };
            let mut c = FundingCash::default();
            let mut pool = pool_with(&[&other]);
            c.set_par_balance(&mut pool, start).unwrap();
            pool.set_par_aggregate(100 + start).unwrap();
            sums_match(&pool, &[&other, &c]);
            assert_eq!(c.par_balance().unwrap(), start);
            let par = pool.par_aggregate().unwrap() + (next - start);
            if cash_first {
                c.set_par_balance(&mut pool, next).unwrap();
                pool.set_par_aggregate(par).unwrap();
            } else {
                pool.set_par_aggregate(par).unwrap();
                c.set_par_balance(&mut pool, next).unwrap();
            }
            sums_match(&pool, &[&other, &c]);
            assert_eq!(c.par_balance().unwrap(), next);
            assert_eq!(pool.par_aggregate().unwrap(), 100 + next);
        }
    }
}

/// An incremental update of `aggregate_cash` (as the ADL and insurance
/// paths make) combined with a re-split keeps the sums too.
#[test]
fn incremental_aggregate_and_resplit_commute() {
    let mut c = FundingCash {
        usd_cash: -10,
        ..FundingCash::default()
    };
    let mut pool = pool_with(&[&c]);
    pool.aggregate_cash += 25;
    c.set_par_balance(&mut pool, 15).unwrap();
    sums_match(&pool, &[&c]);
    assert_eq!(c.shares, 15);
}

/// A split balance rewritten unchanged keeps every byte (no production path
/// leaves an unsplit balance, so a rewrite of what a path read is a no-op);
/// a changed balance is split.
#[test]
fn unchanged_split_balance_rewrites_to_the_same_bytes() {
    for b in [-7i128, 0, 12] {
        let split = crate::math::share_ledger::split_par(b);
        let mut c = FundingCash {
            usd_cash: split.usd,
            shares: split.shares,
            ..FundingCash::default()
        };
        let mut pool = pool_with(&[&c]);
        let (before, pool_before) = (c.clone(), pool.clone());
        c.set_par_balance(&mut pool, b).unwrap();
        assert_eq!((c.shares, c.usd_cash), (before.shares, before.usd_cash));
        assert_eq!(
            (pool.aggregate_shares, pool.aggregate_cash),
            (pool_before.aggregate_shares, pool_before.aggregate_cash)
        );
    }
    let mut c = FundingCash {
        shares: 12,
        ..FundingCash::default()
    };
    let mut pool = pool_with(&[&c]);
    c.set_par_balance(&mut pool, -3).unwrap();
    pool.aggregate_cash -= 15;
    assert_eq!((c.shares, c.usd_cash), (0, -3));
    sums_match(&pool, &[&c]);
}

/// Overflow refuses with `MathOverflow`, never wraps.
#[test]
fn par_accessors_are_checked() {
    let c = FundingCash {
        usd_cash: -1,
        shares: i128::MIN,
        ..FundingCash::default()
    };
    let overflow: Error = crate::errors::VegaError::MathOverflow.into();
    assert_eq!(c.par_balance().unwrap_err(), overflow);
    let mut pool = CashPool {
        aggregate_shares: i128::MAX,
        ..CashPool::default()
    };
    let mut c = FundingCash::default();
    assert_eq!(c.set_par_balance(&mut pool, 1).unwrap_err(), overflow);
    let mut pool = CashPool {
        aggregate_shares: i128::MIN,
        ..CashPool::default()
    };
    assert_eq!(pool.set_par_aggregate(1).unwrap_err(), overflow);
    assert!(pool.par_aggregate().is_ok());
}

#[test]
fn health_seq_bump_never_wraps() {
    let mut c = FundingCash::default();
    c.bump_health_seq().unwrap();
    assert_eq!(c.health_seq, 1);
    c.health_seq = u64::MAX;
    assert!(c.bump_health_seq().is_err());
    assert_eq!(c.health_seq, u64::MAX);
}

#[test]
fn credits_are_monotonic_and_checked() {
    let mut c = FundingCash::default();
    c.add_quote_credit(1).unwrap();
    c.add_quote_credit(0).unwrap();
    c.add_collateral_credit(5).unwrap();
    assert_eq!((c.quote_credit_total, c.collateral_credit_total, c.health_seq), (1, 5, 0));
    c.quote_credit_total = u128::MAX;
    assert!(c.add_quote_credit(1).is_err());
    c.collateral_credit_total = u128::MAX;
    assert!(c.add_collateral_credit(1).is_err());
}

#[test]
fn hold_boundary_and_lock() {
    let mut c = FundingCash { hold_until_ts: 100, ..FundingCash::default() };
    assert!(c.held(99));
    assert!(!c.held(100));
    assert_eq!(
        c.require_not_held(99).unwrap_err(),
        crate::errors::LiquidationError::LiquidationHold.into()
    );
    c.require_not_held(100).unwrap();
    c.liquidation_event_seq = 3;
    assert_eq!(
        c.require_not_held(1_000).unwrap_err(),
        crate::errors::LiquidationError::EventLocked.into()
    );
    // Held and locked: the lock is reported.
    assert_eq!(
        c.require_not_held(99).unwrap_err(),
        crate::errors::LiquidationError::EventLocked.into()
    );
    // Never held: 0 means none.
    assert!(!FundingCash::default().held_or_locked(0));
}

#[test]
fn adl_taken_records_pack_add_follow_and_free() {
    let mut c = FundingCash::default();
    assert_eq!(c.adl_taken_total(), 0);
    c.add_adl_taken(3, 100).unwrap();
    c.add_adl_taken(3, 20).unwrap();
    c.add_adl_taken(0, 7).unwrap();
    assert_eq!((c.adl_taken_in(3), c.adl_taken_in(0), c.adl_taken_in(9)), (120, 7, 0));
    assert_eq!(c.adl_taken_total(), 127);
    // Market 3 halves: 60 leaves; then closes: the rest leaves, the record frees.
    assert_eq!(c.follow_adl_taken(3, 10, 5).unwrap(), 60);
    assert_eq!(c.follow_adl_taken(3, 5, 0).unwrap(), 60);
    assert_eq!(c.adl_record(0), AdlTaken::default(), "freed");
    for m in 10..17 {
        c.add_adl_taken(m, 1).unwrap();
    }
    assert!(c.add_adl_taken(99, 1).is_err(), "eight records at most");
    assert!(c.add_adl_taken(0, u64::MAX).is_err(), "never wraps");
}

/// Ending a lock records when; the unblocked time is the later of the lock's
/// end and the hold's, never past `now`.
#[test]
fn lock_end_and_unblocked_time() {
    let mut c = FundingCash {
        liquidation_event_seq: 4,
        ..FundingCash::default()
    };
    assert_eq!(c.unblocked_ts(100), 0, "never locked or held");
    c.end_lock(50);
    assert_eq!((c.liquidation_event_seq, c.unlocked_ts), (0, 50));
    assert_eq!(c.unblocked_ts(100), 50, "the lock's end");
    c.hold_until_ts = 80;
    assert_eq!(c.unblocked_ts(100), 80, "a later hold's end");
    assert_eq!(c.unblocked_ts(80), 80, "the hold ends exactly now");
    c.hold_until_ts = 200;
    assert_eq!(
        c.unblocked_ts(100),
        100,
        "a hold still running: clamped to now"
    );
    c.hold_until_ts = 10;
    assert_eq!(c.unblocked_ts(100), 50, "an earlier hold changes nothing");
}

/// `set_bucket` moves each part's change into its own aggregate, so the
/// pool's sums stay exact at a rate (no par re-split), and refuses an
/// impossible shape before writing anything.
#[test]
fn set_bucket_keeps_both_aggregates() {
    use crate::math::share_ledger::Bucket;
    let mut a = FundingCash {
        shares: 900,
        ..FundingCash::default()
    };
    let b = FundingCash {
        usd_cash: -50,
        ..FundingCash::default()
    };
    let mut pool = pool_with(&[&a, &b]);
    // A loss absorbed at a rate: 100 shares leave, nothing USD remains.
    a.set_bucket(
        &mut pool,
        Bucket {
            shares: 800,
            usd: 0,
        },
    )
    .unwrap();
    sums_match(&pool, &[&a, &b]);
    // Shares beside a loss (what a deposit leaves while Broken) are written as is.
    a.set_bucket(
        &mut pool,
        Bucket {
            shares: 10,
            usd: -7,
        },
    )
    .unwrap();
    assert_eq!((pool.aggregate_shares, pool.aggregate_cash), (10, -57));
    let before = (a.shares, a.usd_cash, pool.aggregate_shares, pool.aggregate_cash);
    for bad in [Bucket { shares: -1, usd: 0 }, Bucket { shares: 0, usd: 1 }] {
        let e = a.set_bucket(&mut pool, bad).unwrap_err();
        assert_eq!(
            e,
            error!(crate::errors::SettlementRateError::UnsplitBalance)
        );
        assert_eq!(
            (
                a.shares,
                a.usd_cash,
                pool.aggregate_shares,
                pool.aggregate_cash
            ),
            before
        );
    }
    // A pool whose shares would go below zero is corrupted.
    let mut thin = CashPool {
        aggregate_shares: 5,
        ..CashPool::default()
    };
    let mut c = FundingCash {
        shares: 10,
        ..FundingCash::default()
    };
    assert_eq!(
        c.set_bucket(&mut thin, Bucket { shares: 0, usd: 0 })
            .unwrap_err(),
        error!(crate::errors::SettlementRateError::UnsplitBalance)
    );
    assert_eq!((c.shares, thin.aggregate_shares), (10, 5));
}

/// A withdrawal's totals follow both parts of the bucket change, as
/// `set_bucket` writes them: a split bucket normalised and debited moves the
/// pool's shares and USD by exactly the bucket's own changes, and shares
/// below zero (a corrupted pool) are refused.
#[test]
fn totals_with_bucket_follow_both_parts() {
    let pool = CashPool {
        aggregate_shares: 100,
        aggregate_cash: -40,
        aggregate_carry: 3,
        ..CashPool::default()
    };
    // Stored {shares 30, usd -20}; normalised at the rate to {shares 9,
    // usd 0} and 5 withdrawn: the pool loses 26 shares and 20 of USD loss.
    let c = FundingCash {
        shares: 30,
        usd_cash: -20,
        ..FundingCash::default()
    };
    let t = pool
        .totals_with_bucket(&c, Bucket { shares: 4, usd: 0 })
        .unwrap();
    assert_eq!((t.shares, t.usd, t.carry), (74, -20, 3));
    // The same as writing the bucket.
    let (mut p2, mut c2) = (pool.clone(), c.clone());
    c2.set_bucket(&mut p2, Bucket { shares: 4, usd: 0 }).unwrap();
    assert_eq!((p2.aggregate_shares, p2.aggregate_cash), (t.shares, t.usd));
    let thin = CashPool {
        aggregate_shares: 20,
        ..CashPool::default()
    };
    assert_eq!(
        thin.totals_with_bucket(&c, Bucket { shares: 0, usd: 0 })
            .unwrap_err(),
        error!(crate::errors::SettlementRateError::UnsplitBalance)
    );
}

/// A converting path's totals are written as computed; shares below zero
/// (a corrupted pool) are refused and nothing is written.
#[test]
fn store_totals_refuses_negative_shares() {
    let mut pool = CashPool {
        aggregate_shares: 10,
        aggregate_cash: -4,
        aggregate_carry: 3,
        ..CashPool::default()
    };
    let t = crate::math::share_ledger::PoolTotals {
        shares: 0,
        usd: 7,
        carry: -2,
    };
    pool.store_totals(t).unwrap();
    let totals = |p: &CashPool| (p.aggregate_shares, p.aggregate_cash, p.aggregate_carry);
    assert_eq!(totals(&pool), (0, 7, -2));
    let before = totals(&pool);
    assert_eq!(
        pool.store_totals(crate::math::share_ledger::PoolTotals {
            shares: -1,
            usd: 0,
            carry: 0
        })
        .unwrap_err(),
        error!(crate::errors::SettlementRateError::UnsplitBalance)
    );
    assert_eq!(totals(&pool), before);
}
