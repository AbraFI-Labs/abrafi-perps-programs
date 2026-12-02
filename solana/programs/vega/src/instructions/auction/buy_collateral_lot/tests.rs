use super::*;
use vega_liquidity::auction_math::quote_lot;

/// The payment for any quantity, at any point of the ramp, is at least the
/// haircut value of the units: the discount is clamped at the haircut and
/// both roundings go against the buyer, so a voluntary sale never lowers
/// the trader's equity.
#[test]
fn payment_covers_the_haircut_value_across_the_ramp() {
    let prices = [1u64, 7, 98_000_000, 50_000_000_000, 1_000_000_000_000_000];
    let quantities = [1u64, 3, 52, 999_999, 1_000_000, 123_456_789_012];
    for decimals in [0u8, 6, 8, 9] {
        for haircut in [0u16, 1, 200, 1_500, 2_000, 9_999, 10_000] {
            for max_discount in [0u16, 1_500, 2_000] {
                for elapsed in [0i64, 1, 959, 960, 3_600, 7_199, 7_200, 100_000] {
                    for &price in &prices {
                        for &q in &quantities {
                            let quote = quote_lot(
                                price,
                                0,
                                elapsed,
                                max_discount,
                                7_200,
                                haircut,
                                q,
                                None,
                                decimals,
                            );
                            let Ok(quote) = quote else { continue };
                            let floor = haircut_value_ceil(q, decimals, haircut, price).unwrap();
                            assert!(
                                quote.cost >= floor,
                                "q {q} price {price} dec {decimals} haircut {haircut} \
                                 max {max_discount} t {elapsed}: {} < {floor}",
                                quote.cost
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn haircut_value_rounds_up_against_the_purchase() {
    // 11 units of a 6-decimal token at $98 with no haircut: 1,078 atoms.
    assert_eq!(haircut_value_ceil(11, 6, 0, 98_000_000).unwrap(), 1_078);
    // A 20% haircut: 862.4 rounds up to 863.
    assert_eq!(haircut_value_ceil(11, 6, 2_000, 98_000_000).unwrap(), 863);
    // A full haircut is worth nothing.
    assert_eq!(haircut_value_ceil(11, 6, 10_000, 98_000_000).unwrap(), 0);
    // One atom of a pricey 9-decimal token is still at least one atom.
    assert_eq!(haircut_value_ceil(1, 9, 0, 1).unwrap(), 1);
    assert!(haircut_value_ceil(1, 6, 10_001, 1).is_err());
}

/// Cash units of `usd` whole dollars.
fn cash_usd(usd: u128) -> u128 {
    usd * 1_000_000 * 1_000_000
}

/// The under-covered voluntary example: collateral worth 7,840 against
/// 9,000 owed. Selling 10 units at $98 repays 980 (8,020 owed) and leaves
/// 7,056: the gap shrinks from 1,160 to 964, so the sale passes. With the
/// 980 paying a pending loss instead, nothing is repaid and the gap grows to
/// 1,944: refused. An uncovered-loss sale keeps the strict rule.
#[test]
fn a_voluntary_sale_may_narrow_but_never_widen_an_existing_gap() {
    let c = cash_usd;
    let vol = LotKind::Voluntary;
    let forced = LotKind::ForcedUncoveredLoss;
    assert!(debt_stays_secured(vol, c(7_840), c(9_000), c(7_056), c(8_020)).unwrap());
    assert!(!debt_stays_secured(vol, c(7_840), c(9_000), c(7_056), c(9_000)).unwrap());
    // An unchanged gap passes; one cash unit wider does not.
    assert!(debt_stays_secured(vol, c(100), c(200), c(50), c(150)).unwrap());
    assert!(!debt_stays_secured(vol, c(100), c(200), c(50), c(150) + 1).unwrap());
    // Covered before, short after: refused for both kinds.
    assert!(!debt_stays_secured(vol, c(10), c(5), c(4), c(5)).unwrap());
    assert!(!debt_stays_secured(forced, c(10), c(5), c(4), c(5)).unwrap());
    // Covered after: both kinds pass, an exact cover included.
    assert!(debt_stays_secured(forced, c(10), c(5), c(5), c(5)).unwrap());
    assert!(debt_stays_secured(vol, 0, 0, 0, 0).unwrap());
    // The uncovered-loss sale may not narrow a gap.
    assert!(!debt_stays_secured(forced, c(7_840), c(9_000), c(7_056), c(8_020)).unwrap());
}

// ── What a forced purchase leaves with the trader ──

/// Every part of the payment that pays someone other than the trader's own
/// loss or loan leaves its cash: the two sale fees, the insurance fund's
/// payments paid back, the written-off loan and the loss-ADL cover. A
/// restored liquidation lot that pays all of them keeps only the loss and
/// the loan part.
#[test]
fn forced_purchase_kept_excludes_every_repayment_to_others() {
    let fees = Waterfall {
        loan: 100,
        liquidation_fee: 10,
        auction_fee: 5,
        insurance: 300,
        lender_loss: 40,
        adl_cover: 25,
        liquidation_fee_atoms: 10,
        insurance_atoms: 300,
        adl_cover_atoms: 25,
        surplus: 0,
        locked: false,
    };
    // Payment 1_000: loss 520, then the waterfall above.
    assert_eq!(
        forced_purchase_kept(1_000, &fees).unwrap(),
        1_000 - 10 - 5 - 300 - 40 - 25
    );
    // At a rate the share atoms count, not the USD dues: at 1.05 the
    // liquidation fee of 21 USD took 20 atoms, the insurance 105 USD took
    // 100 atoms; the debt pool's parts are atom for atom.
    let at_rate = Waterfall {
        liquidation_fee: 21,
        liquidation_fee_atoms: 20,
        insurance: 105,
        insurance_atoms: 100,
        auction_fee: 5,
        lender_loss: 7,
        ..Waterfall::default()
    };
    assert_eq!(
        forced_purchase_kept(500, &at_rate).unwrap(),
        500 - 20 - 100 - 5 - 7
    );
    // Nothing but the loss: everything kept.
    assert_eq!(
        forced_purchase_kept(700, &Waterfall::default()).unwrap(),
        700
    );
    // Parts above the payment cannot happen; refused rather than wrapped.
    assert!(forced_purchase_kept(10, &fees).is_err());
}

/// The seller's snapshot price is read only from a snapshot of the current
/// layout, this trader and this pool: another version or length, another
/// pool or another trader is `SnapshotMismatch` (9955), never read as no
/// snapshot (a price of 0, which would leave only the current price). A
/// snapshot without the token is 0.
#[test]
fn snapshot_price_refuses_a_snapshot_it_cannot_read() {
    use crate::state::{HealthSnapshot, SnapshotData, SnapshotMint, HEALTH_SNAPSHOT_VERSION};
    use anchor_lang::AccountSerialize;
    let (trader, pool, mint) = (
        Pubkey::new_unique(),
        Pubkey::new_unique(),
        Pubkey::new_unique(),
    );
    let (key, _) = Pubkey::find_program_address(
        &[crate::constants::HEALTH_SNAPSHOT_SEED, trader.as_ref()],
        &crate::ID,
    );
    let price_of = |version: u8, len_delta: isize, of_pool: Pubkey, of_trader: Pubkey, held: Pubkey| {
        let mut data = SnapshotData::default();
        data.mints = vec![SnapshotMint {
            mint: held,
            price: 42,
            ..SnapshotMint::default()
        }];
        let s = HealthSnapshot {
            version,
            bump: 1,
            trader_account: of_trader,
            pool: of_pool,
            payer: Pubkey::new_unique(),
            data,
        };
        let mut bytes = Vec::new();
        s.try_serialize(&mut bytes).unwrap();
        let len = (HealthSnapshot::LEN as isize + len_delta) as usize;
        bytes.resize(len, 0);
        let (mut lamports, owner) = (1u64, crate::ID);
        let info = AccountInfo::new(
            &key,
            false,
            false,
            &mut lamports,
            &mut bytes,
            &owner,
            false,
            0,
        );
        snapshot_price(&info, &trader, &pool, &mint).map_err(|e| match e {
            Error::AnchorError(a) => a.error_code_number,
            other => panic!("{other:?}"),
        })
    };
    let mismatch = Err(u32::from(crate::errors::LiquidationError::SnapshotMismatch));
    let v = HEALTH_SNAPSHOT_VERSION;
    assert_eq!(price_of(v, 0, pool, trader, mint), Ok(42));
    assert_eq!(price_of(v, 0, pool, trader, Pubkey::new_unique()), Ok(0), "token not held");
    assert_eq!(price_of(v - 1, 0, pool, trader, mint), mismatch);
    assert_eq!(price_of(v + 1, 0, pool, trader, mint), mismatch);
    assert_eq!(price_of(v, 1, pool, trader, mint), mismatch);
    assert_eq!(price_of(v, -1, pool, trader, mint), mismatch);
    assert_eq!(price_of(v, 0, Pubkey::new_unique(), trader, mint), mismatch, "another pool");
    assert_eq!(price_of(v, 0, pool, Pubkey::new_unique(), mint), mismatch, "another trader");
}
