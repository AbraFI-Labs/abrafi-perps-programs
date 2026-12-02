use super::*;
use crate::state::{PendingGainSlot, FUNDING_SETTLEMENT_VERSION, MAX_PENDING_GAIN_SLOTS};

const S: i128 = crate::clearing::BASE_SCALE;

/// A head holder (ticket 1) whose entry has `amount` trader part and `fee`
/// fee part, and the ledger with that entry as its only one.
fn head(amount: i128, fee: i128) -> (FundingSettlement, FundingSettlementLedger) {
    let mut slots = [PendingGainSlot::default(); MAX_PENDING_GAIN_SLOTS];
    slots[0] = PendingGainSlot {
        ticket: 1,
        amount: amount as u128,
        fee: fee as u128,
    };
    (
        FundingSettlement {
            version: FUNDING_SETTLEMENT_VERSION,
            units: 1,
            epoch: 7,
            pool: Pubkey::default(),
            trader_account: Pubkey::new_unique(),
            recorded_loss: 0,
            slot_count: 1,
            slots,
            overflow: 0,
            overflow_fee: 0,
            bump: 255,
        },
        FundingSettlementLedger {
            version: FUNDING_SETTLEMENT_VERSION,
            units: 1,
            epoch: 7,
            pool: Pubkey::default(),
            pending_gain_total: (amount + fee) as u128,
            pending_loss_total: 0,
            next_ticket: 2,
            head_ticket: 1,
            bump: 255,
            open_residual: 0,
            closed_residual: 0,
            closed_residual_shares: 0,
        },
    )
}

#[test]
fn with_the_switch_off_the_claim_nets_nothing() {
    let (mut s, mut l) = head(5 * S, 2 * S);
    let (s0, l0) = (s.clone(), l.clone());
    let (mut cash, mut agg) = (-S, 50 * S);
    let netted = net_head_loss(false, &mut s, &mut l, &mut cash, 0, &mut agg).unwrap();
    assert_eq!(netted, 0);
    assert_eq!((s, l, cash, agg), (s0, l0, -S, 50 * S));
}

#[test]
fn with_the_switch_on_the_claim_nets_the_trader_part_never_the_fee() {
    let (mut s, mut l) = head(5 * S, 2 * S);
    let (mut cash, mut agg) = (-S, 50 * S);
    let netted = net_head_loss(true, &mut s, &mut l, &mut cash, 0, &mut agg).unwrap();
    assert_eq!(netted, S as u128);
    assert_eq!(
        s.slots[0],
        PendingGainSlot {
            ticket: 1,
            amount: (4 * S) as u128,
            fee: (2 * S) as u128
        }
    );
    assert_eq!(
        (l.pending_gain_total, l.head_ticket, cash, agg),
        ((6 * S) as u128, 1, 0, 51 * S)
    );
}

#[test]
fn with_the_switch_on_the_claim_rounds_a_carried_debt_up() {
    let (mut s, mut l) = head(5 * S, 0);
    // Owes 1 unit and one carry unit: 1 S + 1 cash units are netted.
    let (mut cash, mut agg) = (-S, 50 * S);
    let netted = net_head_loss(true, &mut s, &mut l, &mut cash, -1, &mut agg).unwrap();
    assert_eq!(netted, (S + 1) as u128);
    assert_eq!((cash, agg), (1, 51 * S + 1));
    assert_eq!(s.slots[0].amount, (4 * S - 1) as u128);
}

#[test]
fn with_the_switch_on_a_head_netted_to_zero_leaves_the_queue() {
    let (mut s, mut l) = head(3 * S, 0);
    let (mut cash, mut agg) = (-5 * S, 50 * S);
    let netted = net_head_loss(true, &mut s, &mut l, &mut cash, 0, &mut agg).unwrap();
    assert_eq!(netted, (3 * S) as u128);
    assert_eq!(
        (s.slot_count, l.head_ticket, l.pending_gain_total, cash, agg),
        (0, 2, 0, -2 * S, 53 * S)
    );
}

// ---- The claim at a settlement rate ----

mod at_a_rate {
    use super::*;
    use crate::math::share_ledger::{Bucket, PoolTotals};

    const R105: u64 = 1_050_000_000;
    const D: i128 = 1_000_000 * S;

    /// The holder of a `gain` (trader part) and `fee` head, with `stored`
    /// as its bucket, in a pool whose other balances hold `other` shares
    /// and whose custody is `custody` atoms.
    fn inputs(stored: Bucket, other: i128, custody: u64) -> ClaimInputs {
        ClaimInputs {
            stored,
            carry: 0,
            compartment_loss: 0,
            pool: PoolTotals {
                shares: stored.shares + other,
                usd: stored.usd,
                carry: 0,
            },
            deposited: custody,
            fees: 0,
            rate: R105,
        }
    }

    /// Design §10 example 3 shape at 1.05: a queued $105 with a $5 fee part
    /// and free shares. The fee part pays ceil(5 / 1.05) = 4.761905 whole
    /// atoms to the reserve first; they are worth $5.00000025, and the
    /// $0.00000025 above the fee comes out of the trader part, which pays
    /// floor(104.99999975 / 1.05) = 99.999999761904 shares. The head as a
    /// whole costs floor(110 / 1.05) shares.
    #[test]
    fn pays_shares_and_fee_atoms() {
        let (mut s, mut l) = head(105 * D, 5 * D);
        // 1,000 free shares: custody 1,000 atoms × 10^6, nothing claimed.
        let out =
            claim_at_rate(&mut s, &mut l, inputs(Bucket::default(), 0, 1_000_000_000)).unwrap();
        assert_eq!(out.paid.fee.atoms, 4_761_905);
        assert_eq!(out.fees, 4_761_905);
        assert_eq!(out.paid.rounding, 250_000);
        let paid = 99_999_999_761_904;
        assert_eq!(
            out.bucket,
            Bucket {
                shares: paid,
                usd: 0
            }
        );
        assert_eq!(paid + 4_761_905 * S, 110 * D * 1_000_000_000 / R105 as i128);
        assert_eq!(out.totals.shares, paid);
        assert_eq!(l.pending_gain_total, 0);
        assert!(out.paid.popped);
    }

    /// A holder with shares beside a USD loss (left by a deposit while
    /// Broken) is normalised first: the loss takes ceil(L / R) shares, and
    /// what is left is the holder's balance; the recorded loss is 0.
    #[test]
    fn claim_normalises_first() {
        let (mut s, mut l) = head(21 * D, 0);
        let stored = Bucket {
            shares: 10 * D,
            usd: -(21 * D / 2),
        };
        let out = claim_at_rate(&mut s, &mut l, inputs(stored, 0, 1_000_000_000)).unwrap();
        // $10.50 takes 10 shares; the $21 gain pays 20 shares.
        assert_eq!(out.loss_shares, 10 * D as u128);
        assert_eq!(
            out.bucket,
            Bucket {
                shares: 20 * D,
                usd: 0
            }
        );
        assert_eq!(s.recorded_loss, 0);
        assert_eq!(out.totals.usd, 0);
    }

    /// A holder who owes a loss beyond its shares is paid the same way; the
    /// paid shares absorb the loss at the rate.
    #[test]
    fn a_payment_covers_the_holders_loss() {
        let (mut s, mut l) = head(21 * D, 0);
        let stored = Bucket {
            shares: 0,
            usd: -(21 * D / 2),
        };
        let out = claim_at_rate(&mut s, &mut l, inputs(stored, 0, 1_000_000_000)).unwrap();
        assert_eq!(out.paid.cross.credit, 20 * D as u128);
        assert_eq!(
            out.bucket,
            Bucket {
                shares: 10 * D,
                usd: 0
            }
        );
        assert_eq!(out.loss_shares, 10 * D as u128);
        assert_eq!(s.recorded_loss, 0);
    }

    /// A head that is all fee: the reserve receives its whole atoms; with no
    /// whole atom free nothing is paid (`NoFreeUsdaf`).
    #[test]
    fn a_fee_only_head() {
        let (mut s, mut l) = head(0, 2 * S);
        let out = claim_at_rate(&mut s, &mut l, inputs(Bucket::default(), 0, 10)).unwrap();
        assert_eq!((out.fees, out.paid.fee.usd), (2, 2 * S as u128));
        let (mut s, mut l) = head(0, 2 * S);
        // Every atom backs another balance.
        let e = claim_at_rate(&mut s, &mut l, inputs(Bucket::default(), 10 * S, 10)).unwrap_err();
        assert_eq!(e, error!(SettlementError::NoFreeUsdaf));
    }

    /// A pool whose stored shares are fewer than the holder's (a corrupted
    /// pool): the holder's loss takes its 10 shares, which would leave the
    /// pool's shares below zero, so the claim is refused (`UnsplitBalance`)
    /// instead of writing negative totals.
    #[test]
    fn a_pool_short_of_the_holders_shares_is_refused() {
        let (mut s, mut l) = head(0, 2 * S);
        let stored = Bucket {
            shares: 10 * D,
            usd: -(21 * D / 2),
        };
        let mut i = inputs(stored, 0, 1_000_000_000);
        i.pool.shares = 5 * D;
        let e = claim_at_rate(&mut s, &mut l, i).unwrap_err();
        assert_eq!(
            e,
            error!(crate::errors::SettlementRateError::UnsplitBalance)
        );
    }

    /// E25 at the claim: fewer free shares than the gain needs pays every
    /// free share and leaves the rest queued, reduced by their value.
    #[test]
    fn a_partial_claim() {
        let (mut s, mut l) = head(105 * D, 0);
        // 10 free shares.
        let out = claim_at_rate(&mut s, &mut l, inputs(Bucket::default(), 0, 10_000_000)).unwrap();
        assert_eq!(out.bucket.shares, 10 * D);
        assert_eq!(s.slots[0].amount, (105 * D - 21 * D / 2) as u128);
        assert!(!out.paid.popped);
    }
}
