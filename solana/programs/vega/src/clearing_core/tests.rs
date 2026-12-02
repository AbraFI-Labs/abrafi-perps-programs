use super::*;

const AGENT: Pubkey = Pubkey::new_from_array([2; 32]);
const DIGEST: [u8; 32] = [7; 32];
const SIZE: u64 = 10;
const EXPIRY: i64 = 2_000_000_000;

fn portfolio() -> ClearingPortfolio {
    let mut wire = vec![];
    for _ in 0..32 {
        OrderConsumption::default().serialize(&mut wire).unwrap();
    }
    ClearingPortfolio {
        version: 1,
        pool: Pubkey::new_from_array([3; 32]),
        trader_account: Pubkey::new_from_array([4; 32]),
        position_count: 0,
        positions: [PositionEntry::default(); 8],
        order_count: 0,
        orders: OrderSlots::deserialize(&mut wire.as_slice()).unwrap(),
        bump: 1,
        cancel_through: 0,
        history_version: crate::clearing_lifecycle::HISTORY_VERSION,
        history_expiry_floor: 0,
        history_reserved: [0; 8],
        history_count: 0,
        history: crate::clearing_lifecycle::HistorySlots::default(),
        margin_version: 1,
        position_initial_margin_bps: [0; 8],
        isolated_version: 1,
        position_margin_modes: [0; 8],
        isolated_cash_numerators: [0; 8],
        isolated_initial_margin_bps: [0; 8],
    }
}

/// `p` holding one order of `AGENT` at `nonce`, `filled` of it filled.
fn holding(nonce: u64, filled: u64) -> ClearingPortfolio {
    let mut p = portfolio();
    p.orders[0] = OrderConsumption {
        agent: AGENT,
        nonce,
        digest: DIGEST,
        filled_size: filled,
        order_size: SIZE,
        expiry: EXPIRY,
    };
    p.order_count = 1;
    p
}

#[track_caller]
fn refused(r: Result<(usize, u64)>, expected: ClearingError) {
    match r.unwrap_err() {
        anchor_lang::error::Error::AnchorError(e) => {
            assert_eq!(e.error_code_number, u32::from(expected), "{}", e.error_name)
        }
        other => panic!("expected {expected:?}, got {other:?}"),
    }
}

/// The read-only part of the fill's order-progress check, which the fill and
/// `settle_strategy_fill`'s pre-check share: a new order takes the next free
/// slot at 0 filled; a known order returns its slot and stored fill only when
/// its digest, size and expiry match; a nonce at or below the owner's
/// cancel-through is a replay whether known or not; a full registry refuses
/// only a new order. Nothing is written.
#[test]
fn order_prior_reads_the_stored_progress_and_refuses_what_the_fill_refuses() {
    // New order: the next free slot, nothing filled.
    assert_eq!(
        order_prior(&portfolio(), AGENT, 5, SIZE, EXPIRY, DIGEST).unwrap(),
        (0, 0)
    );
    assert_eq!(
        order_prior(&holding(5, 4), AGENT, 6, SIZE, EXPIRY, DIGEST).unwrap(),
        (1, 0)
    );
    // Same nonce of another agent is another order.
    let other = Pubkey::new_from_array([9; 32]);
    assert_eq!(
        order_prior(&holding(5, 4), other, 5, SIZE, EXPIRY, DIGEST).unwrap(),
        (1, 0)
    );
    // Known order: its slot and stored fill.
    let p = holding(5, 4);
    assert_eq!(
        order_prior(&p, AGENT, 5, SIZE, EXPIRY, DIGEST).unwrap(),
        (0, 4)
    );
    // Known order with another digest, size or expiry.
    refused(
        order_prior(&p, AGENT, 5, SIZE, EXPIRY, [8; 32]),
        ClearingError::Replay,
    );
    refused(
        order_prior(&p, AGENT, 5, SIZE + 1, EXPIRY, DIGEST),
        ClearingError::Replay,
    );
    refused(
        order_prior(&p, AGENT, 5, SIZE, EXPIRY + 1, DIGEST),
        ClearingError::Replay,
    );
    // Cancelled through the nonce: known or new, at or below the watermark.
    let mut cancelled = holding(5, 4);
    cancelled.cancel_through = 5;
    refused(
        order_prior(&cancelled, AGENT, 5, SIZE, EXPIRY, DIGEST),
        ClearingError::Replay,
    );
    refused(
        order_prior(&cancelled, AGENT, 3, SIZE, EXPIRY, DIGEST),
        ClearingError::Replay,
    );
    assert_eq!(
        order_prior(&cancelled, AGENT, 6, SIZE, EXPIRY, DIGEST).unwrap(),
        (1, 0)
    );
    // Full registry: a known order still reads, a new one is refused.
    let mut full = holding(5, 4);
    for i in 1..32 {
        full.orders[i] = OrderConsumption {
            nonce: 100 + i as u64,
            ..full.orders[0]
        };
    }
    full.order_count = 32;
    assert_eq!(
        order_prior(&full, AGENT, 5, SIZE, EXPIRY, DIGEST).unwrap(),
        (0, 4)
    );
    refused(
        order_prior(&full, AGENT, 6, SIZE, EXPIRY, DIGEST),
        ClearingError::Capacity,
    );
    // Reading changes nothing.
    let before = p.try_to_vec().unwrap();
    let _ = order_prior(&p, AGENT, 5, SIZE, EXPIRY, DIGEST);
    assert_eq!(p.try_to_vec().unwrap(), before);
}
