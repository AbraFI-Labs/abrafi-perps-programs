use super::*;

const MAKER_PRICE: u64 = 100_100_000_000;
const PEER_PRICE: u64 = 100_040_000_000;

#[test]
fn a_buying_maker_pays_its_own_price_and_the_taker_sells_at_the_peer_price() {
    assert_eq!(
        leg_prices(SIDE_BUY, MAKER_PRICE, PEER_PRICE),
        (MAKER_PRICE, PEER_PRICE)
    );
}

#[test]
fn a_selling_maker_receives_its_own_price_and_the_taker_buys_at_the_peer_price() {
    assert_eq!(
        leg_prices(SIDE_SELL, MAKER_PRICE, PEER_PRICE),
        (PEER_PRICE, MAKER_PRICE)
    );
}

#[test]
fn equal_prices_route_identically_on_either_side() {
    for side in [SIDE_BUY, SIDE_SELL] {
        assert_eq!(
            leg_prices(side, PEER_PRICE, PEER_PRICE),
            (PEER_PRICE, PEER_PRICE)
        );
    }
}

// ── The kernel's own guard on the second price ──

/// A program-owned account of type `T` with zeroed fields, alive for the
/// test: the guard refuses before any field is read.
fn zeroed_account<T>() -> Account<'static, T>
where
    T: AccountSerialize + AccountDeserialize + Owner + Clone + anchor_lang::Discriminator,
{
    let mut data = vec![0u8; 20_000];
    data[..8].copy_from_slice(T::DISCRIMINATOR);
    let key: &'static Pubkey = Box::leak(Box::new(Pubkey::new_unique()));
    let owner: &'static Pubkey = Box::leak(Box::new(T::owner()));
    let lamports: &'static mut u64 = Box::leak(Box::new(1_000_000_000));
    let data: &'static mut [u8] = Box::leak(data.into_boxed_slice());
    let ai: &'static AccountInfo<'static> = Box::leak(Box::new(AccountInfo::new(
        key, false, true, lamports, data, owner, false, 0,
    )));
    Account::try_from(ai).unwrap()
}

fn phases() -> crate::instructions::settlement::settlement_phases::PhaseState {
    let settlement = zeroed_account::<FundingSettlement>();
    let ledger = zeroed_account::<FundingSettlementLedger>();
    *crate::instructions::settlement::settlement_phases::PhaseState::boxed(
        &settlement,
        &settlement,
        &ledger,
        0,
        0,
        crate::math::share_ledger::PAR,
    )
}

/// Only a copy leg may price its two slots apart or charge its maker slot as
/// a taker: a signed fill is refused with `Unsupported` before any account
/// is read.
#[test]
fn the_kernel_refuses_a_second_price_or_taker_role_outside_a_copy_leg() {
    let current = TrustedMarket {
        key: Pubkey::new_unique(),
        mark: PEER_PRICE,
        mark_publish_time: 0,
        index: PEER_PRICE,
        index_publish_time: 0,
        initial_bps: 500,
        maintenance_bps: 300,
    };
    let base = ExecutionFields {
        size: 1,
        price: MAKER_PRICE,
        peer_price: MAKER_PRICE,
        maker_fee_role: FeeRole::Maker,
        maker_side: SIDE_BUY,
        maker_mode: MARGIN_CROSS,
        peer_mode: MARGIN_CROSS,
        maker_im_bps: 0,
        peer_im_bps: 0,
    };
    for fields in [
        ExecutionFields {
            peer_price: PEER_PRICE,
            ..base
        },
        ExecutionFields {
            maker_fee_role: FeeRole::Taker,
            ..base
        },
    ] {
        let (mut vega_state, mut perp_market) = (
            zeroed_account::<VegaState>(),
            zeroed_account::<PerpMarket>(),
        );
        let (mut maker_cash, mut taker_cash) = (
            zeroed_account::<FundingCash>(),
            zeroed_account::<FundingCash>(),
        );
        let (mut maker_portfolio, mut taker_portfolio) = (
            zeroed_account::<FundingPortfolio>(),
            zeroed_account::<FundingPortfolio>(),
        );
        let (mut pool, mut book, vault_ledger) = (
            zeroed_account::<CashPool>(),
            zeroed_account::<FundingBook>(),
            zeroed_account::<VaultLedger>(),
        );
        let mut a = FundedPairAccounts {
            vega_state: &mut vega_state,
            perp_market: &mut perp_market,
            maker_cash: &mut maker_cash,
            maker_portfolio: &mut maker_portfolio,
            taker_cash: &mut taker_cash,
            taker_portfolio: &mut taker_portfolio,
            pool: &mut pool,
            book: &mut book,
            vault_ledger: &vault_ledger,
        };
        let mut ph = phases();
        let before = ph.ledger.clone();
        let r = execute_funded_kernel(
            &mut a,
            fields,
            &[],
            3,
            false,
            current,
            &[],
            &[],
            0,
            None,
            None,
            ExecutionMode::PairSigned(&mut ph),
        );
        assert_eq!(r.err().unwrap(), error!(ClearingError::Unsupported));
        assert_eq!(ph.ledger, before);
    }
}

/// A slot is retired only when its order can never fill again: expired at
/// or before now, at or below the cancel-through nonce, or at or below its
/// own agent's watermark. A live slot stays, partly filled or not, and
/// another agent's watermark does not reach it.
#[test]
fn only_slots_that_can_never_fill_again_are_retirable() {
    let agent = Pubkey::new_unique();
    let other = Pubkey::new_unique();
    let slot = |nonce: u64, expiry: i64, filled: u64| OrderConsumption {
        agent,
        nonce,
        digest: [0; 32],
        filled_size: filled,
        order_size: 10,
        expiry,
    };
    let now = 1_000;
    // Live, partly filled: kept.
    assert!(!slot_retirable(&slot(5, now + 1, 4), now, 0, &[]));
    // Expired, at and before now.
    assert!(slot_retirable(&slot(5, now, 4), now, 0, &[]));
    assert!(slot_retirable(&slot(5, now - 1, 10), now, 0, &[]));
    // Cancel-through, inclusive.
    assert!(slot_retirable(&slot(5, now + 1, 0), now, 5, &[]));
    assert!(!slot_retirable(&slot(6, now + 1, 0), now, 5, &[]));
    // The slot's own agent's watermark, inclusive; another agent's does not
    // apply.
    assert!(slot_retirable(&slot(7, now + 1, 0), now, 0, &[(agent, 7)]));
    assert!(!slot_retirable(&slot(8, now + 1, 0), now, 0, &[(agent, 7)]));
    assert!(!slot_retirable(&slot(7, now + 1, 0), now, 0, &[(other, 9)]));
}

#[test]
fn an_isolated_open_or_increase_is_refused_while_isolated_opens_are_off() {
    let code = |e: anchor_lang::error::Error| match e {
        anchor_lang::error::Error::AnchorError(a) => a.error_code_number,
        other => panic!("unexpected error {other:?}"),
    };
    let err = require_isolated_opens_allowed(false, MARGIN_ISOLATED, true).unwrap_err();
    assert_eq!(code(err), 9972);
}

#[test]
fn reducing_an_isolated_position_and_any_cross_leg_stay_allowed() {
    assert!(require_isolated_opens_allowed(false, MARGIN_ISOLATED, false).is_ok());
    assert!(require_isolated_opens_allowed(false, MARGIN_CROSS, true).is_ok());
    assert!(require_isolated_opens_allowed(false, MARGIN_CROSS, false).is_ok());
}

#[test]
fn isolated_opens_pass_when_the_pool_allows_them() {
    assert!(require_isolated_opens_allowed(true, MARGIN_ISOLATED, true).is_ok());
    assert!(!crate::state::funding::CashPool::default().isolated_opens_enabled);
}

fn anchor_code(r: Result<impl std::fmt::Debug>) -> u32 {
    match r {
        Err(Error::AnchorError(e)) => e.error_code_number,
        other => panic!("expected an Anchor error, got {other:?}"),
    }
}

fn zeroed<T: AnchorDeserialize>(len: usize) -> T {
    let zero = vec![0u8; len];
    T::deserialize(&mut zero.as_slice()).unwrap()
}

/// The settler binding every settler-submitted fill shares: an unset
/// settler admits no one (not even the default key), and only the
/// configured key passes.
#[test]
fn require_settler_default_and_mismatch() {
    let unauthorized = u32::from(crate::errors::SettlementError::UnauthorizedSubmitter);
    assert_eq!(unauthorized, 9100);
    let mut config: ProtocolConfig = zeroed(ProtocolConfig::LEN - 8);
    assert_eq!(config.settler, Pubkey::default());
    for key in [Pubkey::default(), Pubkey::new_unique()] {
        assert!(!is_settler(&config, &key));
        assert_eq!(anchor_code(require_settler(&config, &key)), unauthorized, "unset settler");
    }
    let settler = Pubkey::new_unique();
    config.settler = settler;
    assert!(is_settler(&config, &settler));
    require_settler(&config, &settler).unwrap();
    for key in [Pubkey::default(), Pubkey::new_unique(), config.liquidation_authority] {
        assert_eq!(anchor_code(require_settler(&config, &key)), unauthorized, "{key}");
    }
}

/// The market name a signed order carries: the bytes up to the first zero,
/// valid UTF-8, with nothing but zeros after them; anything else is
/// `Binding`, on the ordinary and the liquidation fill alike.
#[test]
fn market_name_mismatch_refused() {
    let binding = u32::from(ClearingError::Binding);
    let mut m: PerpMarket = zeroed(PerpMarket::LEN - 8);
    let named = |m: &mut PerpMarket, bytes: &[u8]| {
        m.name = [0; 32];
        m.name[..bytes.len()].copy_from_slice(bytes);
    };
    named(&mut m, b"SOL-PERP");
    assert_eq!(market_name(&m).unwrap(), "SOL-PERP");
    named(&mut m, &[b'A'; 32]);
    assert_eq!(market_name(&m).unwrap(), "A".repeat(32));
    // Bytes after the terminator: the name is not canonical.
    named(&mut m, b"SOL\0PERP");
    assert_eq!(anchor_code(market_name(&m)), binding);
    named(&mut m, &[0xff, 0xfe]);
    assert_eq!(anchor_code(market_name(&m)), binding);
}

// ── Entry notional of a maker judged on its snapshot ──

fn leg(market: u8, quantity: i128, basis: i128) -> PositionEntry {
    PositionEntry {
        market: Pubkey::new_from_array([market; 32]),
        quantity,
        basis_numerator: basis,
        funding_index: 0,
    }
}

#[test]
fn entry_notional_after_replaces_the_traded_leg_and_sums_every_other() {
    let held = [leg(1, 5, 500), leg(2, -3, -900), leg(3, 2, 40)];
    // The traded leg (market 2) grows to -4 at basis -1_300.
    assert_eq!(
        entry_notional_after(&held, leg(2, -4, -1_300)).unwrap(),
        500 + 1_300 + 40
    );
    // A leg not held yet is added.
    assert_eq!(
        entry_notional_after(&held, leg(9, 1, 70)).unwrap(),
        500 + 900 + 40 + 70
    );
    // A closed traded leg counts nothing.
    assert_eq!(entry_notional_after(&held, leg(1, 0, 0)).unwrap(), 900 + 40);
    // A flat maker opening: only the new leg.
    assert_eq!(entry_notional_after(&[], leg(4, -2, -250)).unwrap(), 250);
}

#[test]
fn entry_notional_after_refuses_an_overflowing_sum() {
    let held = [leg(1, 1, i128::MAX)];
    assert!(entry_notional_after(&held, leg(2, 1, 1)).is_err());
    assert!(entry_notional_after(&[], leg(2, -1, i128::MIN)).is_err());
}

/// A snapshot maker already in eight markets cannot open a ninth (the
/// whole read's `Capacity`); a held market grows and any leg closes.
#[test]
fn a_snapshot_maker_in_eight_markets_cannot_open_a_ninth() {
    let held: Vec<PositionEntry> = (1..=8).map(|m| leg(m, 1, 10)).collect();
    let code = |r: Result<()>| match r {
        Err(Error::AnchorError(e)) => e.error_code_number,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        code(require_snapshot_maker_room(&held, leg(9, 1, 10))),
        u32::from(ClearingError::Capacity)
    );
    require_snapshot_maker_room(&held, leg(3, 2, 20)).unwrap();
    require_snapshot_maker_room(&held, leg(9, 0, 0)).unwrap();
    require_snapshot_maker_room(&held[..7], leg(9, 1, 10)).unwrap();
}
