use super::*;
use crate::state::VaultLedger;

const R105: u64 = 1_050_000_000;
const ATOM: i128 = 1_000_000;

fn cash(shares: i128, usd: i128) -> FundingCash {
    FundingCash {
        shares,
        usd_cash: usd,
        ..Default::default()
    }
}

fn pool_of(c: &FundingCash) -> CashPool {
    CashPool {
        aggregate_shares: c.shares,
        aggregate_cash: c.usd_cash,
        ..Default::default()
    }
}

fn ledger(atoms: u64) -> VaultLedger {
    let mut l =
        VaultLedger::try_deserialize_unchecked(&mut vec![0u8; 8 + 1024].as_slice()).unwrap();
    l.total_deposited = atoms;
    l.total_claimed = atoms;
    l
}

#[test]
fn pending_loss_counts_shares_at_the_rate() {
    // A pure USD loss is rate-free: 27.5 USD atoms pend as 28 (rounded up).
    assert_eq!(
        pending_loss_atoms(&cash(0, -27 * ATOM - ATOM / 2), R105).unwrap(),
        28
    );
    // Shares beside a loss (a deposit while Broken) count at the rate:
    // 10 shares at 1.05 = 10.5 against a 12 loss leaves 1.5 → 2 atoms.
    assert_eq!(
        pending_loss_atoms(&cash(10 * ATOM, -12 * ATOM), R105).unwrap(),
        2
    );
    assert_eq!(pending_loss_atoms(&cash(10 * ATOM, 0), R105).unwrap(), 0);
    assert_eq!(
        live_cash_exact(&cash(10 * ATOM, 0), R105).unwrap(),
        10_500_000 * 1_000_000
    );
    // A shape no write produces is refused.
    assert!(pending_loss_atoms(&cash(0, 1), R105).is_err());
}

#[test]
fn usd_writes_keep_the_aggregates() {
    // The settlement design's worked example 5: 50 shares at 1.05 and a $80
    // debit: the shares clear $52.50 and $27.50 stays a USD loss.
    let mut c = cash(50 * ATOM, 0);
    let mut p = pool_of(&c);
    let n = apply_usd(&mut c, &mut p, -80 * ATOM, R105).unwrap();
    assert_eq!((c.shares, c.usd_cash), (0, -27 * ATOM - ATOM / 2));
    assert_eq!(n.usd_cleared, 52_500_000);
    assert_eq!(
        (p.aggregate_shares, p.aggregate_cash),
        (c.shares, c.usd_cash)
    );
    // Writing back the view unchanged changes nothing.
    let view = c.bucket().view(R105).unwrap();
    write_usd(&mut c, &mut p, view, R105).unwrap();
    assert_eq!((c.shares, c.usd_cash), (0, -27 * ATOM - ATOM / 2));
}

#[test]
fn insurance_credit_clears_usd_and_leaves_the_excess_free() {
    // 26.190477 atoms enter for a $27.50 loss: the mirror gains the atoms,
    // the bucket exactly the loss; no shares are created for the trader.
    let mut c = cash(0, -27 * ATOM - ATOM / 2);
    let mut p = pool_of(&c);
    let mut l = ledger(1_000);
    credit_usd_from_custody(&mut c, &mut p, &mut l, 26_190_477, 27_500_000, R105).unwrap();
    assert_eq!((c.shares, c.usd_cash), (0, 0));
    assert_eq!((p.aggregate_shares, p.aggregate_cash), (0, 0));
    assert_eq!(
        (l.total_deposited, l.total_claimed),
        (26_191_477, 26_191_477)
    );
}

#[test]
fn fee_debit_takes_shares_and_custody_together() {
    let mut c = cash(100 * ATOM, 0);
    let mut p = pool_of(&c);
    let mut l = ledger(100);
    debit_share_atoms(&mut c, &mut p, &mut l, 39).unwrap();
    assert_eq!(c.shares, 61 * ATOM);
    assert_eq!(p.aggregate_shares, 61 * ATOM);
    assert_eq!((l.total_deposited, l.total_claimed), (61, 61));
    // More than the bucket holds refuses, nothing written.
    assert!(debit_share_atoms(&mut c, &mut p, &mut l, 62).is_err());
    assert_eq!((c.shares, l.total_deposited), (61 * ATOM, 61));
}

#[test]
fn a_settled_loss_takes_its_negative_carry_with_it() {
    // A 10-unit USD loss with a carry of -5 (exact units) owed beside it.
    let mut c = FundingCash {
        carry: -5,
        ..cash(0, -10)
    };
    let mut p = CashPool {
        aggregate_carry: -5,
        ..pool_of(&c)
    };
    // The credit of the whole loss rounded up (11 units) at 1.05: the extra
    // unit normalises to no share, the carry would read as one atom pending.
    apply_usd(&mut c, &mut p, 11, R105).unwrap();
    assert_eq!((c.shares, c.usd_cash, c.carry), (0, 0, -5));
    assert_eq!(pending_loss_atoms(&c, R105).unwrap(), 1);
    clear_settled_carry(&mut c, &mut p, true).unwrap();
    assert_eq!((c.carry, p.aggregate_carry), (0, 0));
    assert_eq!(pending_loss_atoms(&c, R105).unwrap(), 0);
    // A loss still owed keeps its carry; so does an account that had none.
    let mut c = FundingCash {
        carry: -5,
        ..cash(0, -10)
    };
    let mut p = CashPool {
        aggregate_carry: -5,
        ..pool_of(&c)
    };
    clear_settled_carry(&mut c, &mut p, true).unwrap();
    assert_eq!(c.carry, -5);
    let mut c = FundingCash {
        carry: -5,
        ..cash(10 * ATOM, 0)
    };
    clear_settled_carry(&mut c, &mut p, false).unwrap();
    assert_eq!(c.carry, -5);
}

#[test]
fn without_a_reading_the_loss_is_never_understated() {
    // A mixed bucket (a deposit while Broken: shares beside a USD loss):
    // 10 shares beside a 12 loss. At 1.05 the loss is 1.5 → 2 atoms; with
    // the shares at 0 it is the whole 12.
    let mixed = cash(10 * ATOM, -12 * ATOM);
    assert_eq!(pending_loss_atoms(&mixed, R105).unwrap(), 2);
    assert_eq!(pending_loss_atoms_without_shares(&mixed).unwrap(), 12);
    // A split USD loss reads the same either way.
    let usd = cash(0, -27 * ATOM - ATOM / 2);
    assert_eq!(pending_loss_atoms_without_shares(&usd).unwrap(), pending_loss_atoms(&usd, R105).unwrap());
    // Shares alone are no loss.
    assert_eq!(pending_loss_atoms_without_shares(&cash(5 * ATOM, 0)).unwrap(), 0);
}

#[test]
fn sale_proceeds_absorb_a_usd_loss_at_the_rate() {
    // A forced lot's 30 share atoms onto a $21 USD loss at 1.05: the loss
    // takes ceil(21 / 1.05) = 20 shares, 10 stay the trader's; the mirror
    // rises by the 30 atoms and the pool's sums follow both parts.
    let mut c = cash(0, -21 * ATOM);
    let mut p = pool_of(&c);
    let mut l = ledger(100);
    let n = credit_shares_from_custody(&mut c, &mut p, &mut l, 30, R105).unwrap();
    assert_eq!((c.shares, c.usd_cash), (10 * ATOM, 0));
    assert_eq!(n.shares_debited, 20 * ATOM as u128);
    assert_eq!(n.usd_cleared, 21 * ATOM as u128);
    assert_eq!((p.aggregate_shares, p.aggregate_cash), (10 * ATOM, 0));
    assert_eq!((l.total_deposited, l.total_claimed), (130, 130));
    // Short of the loss: every share goes, the rest stays USD.
    let mut c = cash(0, -21 * ATOM);
    let mut p = pool_of(&c);
    let mut l = ledger(0);
    credit_shares_from_custody(&mut c, &mut p, &mut l, 10, R105).unwrap();
    assert_eq!((c.shares, c.usd_cash), (0, -21 * ATOM + 10 * ATOM + ATOM / 2));
    assert_eq!((p.aggregate_shares, p.aggregate_cash), (0, c.usd_cash));
    // No loss: the shares are credited one for one.
    let mut c = cash(5 * ATOM, 0);
    let mut p = pool_of(&c);
    let mut l = ledger(5);
    credit_shares_from_custody(&mut c, &mut p, &mut l, 7, R105).unwrap();
    assert_eq!((c.shares, c.usd_cash), (12 * ATOM, 0));
    assert_eq!(p.aggregate_shares, 12 * ATOM);
}

#[test]
fn sale_proceeds_that_clear_the_loss_take_its_negative_carry() {
    // A $21 USD loss with a carry of -5 (exact units) beside it; the forced
    // lot's 20 share atoms at 1.05 are exactly ceil(21 / 1.05): the bucket
    // is empty after, and the carry alone would read as one atom of loss.
    let mut c = FundingCash {
        carry: -5,
        ..cash(0, -21 * ATOM)
    };
    let mut p = CashPool {
        aggregate_carry: -5,
        ..pool_of(&c)
    };
    let mut l = ledger(0);
    credit_shares_from_custody(&mut c, &mut p, &mut l, 20, R105).unwrap();
    assert_eq!((c.shares, c.usd_cash, c.carry), (0, 0, 0));
    assert_eq!(p.aggregate_carry, 0);
    assert_eq!(pending_loss_atoms(&c, R105).unwrap(), 0);
    // Short of the loss: the loss and its carry stay owed.
    let mut c = FundingCash {
        carry: -5,
        ..cash(0, -21 * ATOM)
    };
    let mut p = CashPool {
        aggregate_carry: -5,
        ..pool_of(&c)
    };
    credit_shares_from_custody(&mut c, &mut p, &mut l, 10, R105).unwrap();
    assert_eq!((c.carry, p.aggregate_carry), (-5, -5));
    // No loss before the credit: the carry is left alone.
    let mut c = FundingCash {
        carry: -5,
        ..cash(5 * ATOM, 0)
    };
    let mut p = CashPool {
        aggregate_carry: -5,
        ..pool_of(&c)
    };
    credit_shares_from_custody(&mut c, &mut p, &mut l, 7, R105).unwrap();
    assert_eq!((c.carry, p.aggregate_carry), (-5, -5));
    // Locked proceeds' normalise: shares that clear a loss beside them take
    // the carry too.
    let mut c = FundingCash {
        carry: -5,
        ..cash(20 * ATOM, -21 * ATOM)
    };
    let mut p = CashPool {
        aggregate_carry: -5,
        ..pool_of(&c)
    };
    normalise_bucket(&mut c, &mut p, R105).unwrap();
    assert_eq!((c.shares, c.usd_cash, c.carry, p.aggregate_carry), (0, 0, 0, 0));
    assert_eq!(pending_loss_atoms(&c, R105).unwrap(), 0);
}

#[test]
fn normalise_bucket_clears_a_loss_beside_shares() {
    let mut c = cash(30 * ATOM, -21 * ATOM);
    let mut p = pool_of(&c);
    normalise_bucket(&mut c, &mut p, R105).unwrap();
    assert_eq!((c.shares, c.usd_cash), (10 * ATOM, 0));
    assert_eq!((p.aggregate_shares, p.aggregate_cash), (10 * ATOM, 0));
}

#[test]
fn normalise_into_snapshot_rebases_at_its_rate() {
    const R095: u64 = 950_000_000;
    // Exact units per USD atom.
    let exact = ATOM * crate::clearing::BASE_SCALE;
    // Taken at 1.05: 1,000 share atoms beside a 100-atom USD loss (950).
    let snapshot = || crate::state::SnapshotData {
        rate_at: R105,
        shares_at: 1_000 * ATOM,
        equity: 950 * exact,
        cash_at: 950 * exact,
        ..Default::default()
    };
    let mut d = snapshot();
    let mut c = cash(1_000 * ATOM, -100 * ATOM);
    let mut p = pool_of(&c);
    assert!(normalise_into_snapshot(&mut d, &mut c, &mut p, R095).unwrap());
    assert_eq!(c.usd_cash, 0, "the loss absorbed");
    // The shares at 0.95 (950 − 100 = 850) less the absorption's rounding:
    // the value left at 0.95, exactly.
    let left = live_cash_exact(&c, R095).unwrap();
    assert_eq!((d.rate_at, d.shares_at), (R095, c.shares));
    assert_eq!(d.equity, left);
    assert!(left <= 850 * exact && left > 849 * exact, "{left}");
    // `cash_at` takes the value change only (the rebase moves the equity).
    assert_eq!(d.cash_at, 950 * exact + (left - 850 * exact));
    // Nothing to absorb: the snapshot is untouched, even at another rate.
    let mut d = snapshot();
    let mut c = cash(1_000 * ATOM, 0);
    let mut p = pool_of(&c);
    assert!(!normalise_into_snapshot(&mut d, &mut c, &mut p, R095).unwrap());
    assert_eq!((d.rate_at, d.shares_at, d.equity, d.cash_at), (R105, 1_000 * ATOM, 950 * exact, 950 * exact));
}
