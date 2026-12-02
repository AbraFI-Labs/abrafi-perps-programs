use super::*;
use crate::clearing_core::{OrderSlots, PositionEntry};

/// One hour before `order()`'s expiry.
const NOW: i64 = 2_000_000_000 - 3_600;
/// An OCO group id that carries `order()`'s expiry.
const GROUP: u64 = (2_000_000_000u64 << crate::clearing_lifecycle::OCO_EXPIRY_SHIFT) | 7;

fn order() -> SignedOrder {
    SignedOrder {
        market: "BTC-PERP".into(),
        side: SIDE_BUY,
        otype: OTYPE_LIMIT,
        limit_price: 100_000_000,
        trigger_price: 0,
        trigger_source: TRIGGER_SOURCE_NONE,
        trigger_direction: TRIGGER_DIRECTION_NONE,
        trigger_max_age_secs: 0,
        size: 10,
        tif: TIF_GTC,
        reduce_only: false,
        post_only: false,
        margin_mode: MARGIN_CROSS,
        leverage_bps: 200_000,
        initial_margin_bps: 0,
        client_order_id: 1,
        parent_order_id: 0,
        oco_group_id: 0,
        trader: Pubkey::new_from_array([1; 32]),
        account_index: 0,
        agent: Pubkey::new_from_array([2; 32]),
        nonce: 1,
        expiry: 2_000_000_000,
    }
}

/// Asserts that the reduce-only guard refused with `ReduceOnlyViolation`.
#[track_caller]
fn reduce_only_refused(r: Result<()>) {
    match r.unwrap_err() {
        anchor_lang::error::Error::AnchorError(e) => {
            assert_eq!(
                e.error_code_number,
                u32::from(SignedOrderError::ReduceOnlyViolation),
                "{}",
                e.error_name
            )
        }
        other => panic!("expected ReduceOnlyViolation, got {other:?}"),
    }
}

#[test]
fn isolated_schema_mandatory_tail_length() {
    assert_eq!(
        portfolio().try_to_vec().unwrap().len() + 8,
        clearing_core::CLEARING_PORTFOLIO_LEN
    );
}

#[test]
fn reduce_only_preserves_wide_quantity_domain_and_guards() {
    for quantity in [1, i128::from(u64::MAX), i128::from(u64::MAX) + 1, i128::MAX] {
        for sign in [1, -1] {
            let q = quantity * sign;
            let close = if q > 0 { SIDE_SELL } else { SIDE_BUY };
            let increase = if q > 0 { SIDE_BUY } else { SIDE_SELL };
            assert_reduce_only_quantity(true, q, close, 1).unwrap();
            reduce_only_refused(assert_reduce_only_quantity(true, q, close, 0));
            reduce_only_refused(assert_reduce_only_quantity(true, q, increase, 1));
            reduce_only_refused(assert_reduce_only_quantity(true, q, 2, 1));
            assert_eq!(
                assert_reduce_only_quantity(true, q, close, u64::MAX).is_ok(),
                quantity >= i128::from(u64::MAX)
            );
            assert_reduce_only_quantity(false, q, increase, u64::MAX).unwrap();
        }
    }
    for side in [SIDE_BUY, SIDE_SELL] {
        reduce_only_refused(assert_reduce_only_quantity(true, 0, side, 1));
        reduce_only_refused(assert_reduce_only_quantity(true, 1, side, 2));
        reduce_only_refused(assert_reduce_only_quantity(true, -1, side, 2));
    }
    // Pure guard boundary only: admission/accounting retain their own checks.
    assert_reduce_only_quantity(true, i128::MIN, SIDE_BUY, u64::MAX).unwrap();
    assert_reduce_only_quantity(false, i128::MIN, SIDE_SELL, 1).unwrap();
}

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

#[test]
fn retained_history_matches_surviving_order_digest_and_actual_fill() {
    let mut p = portfolio();
    let o = order();
    let staged = stage_order(&p, &o, 3, [7; 32]).unwrap();
    commit(&mut p, staged);
    crate::clearing_lifecycle::record(&mut p, &o, Pubkey::new_unique(), [7; 32], 3, NOW).unwrap();
    crate::clearing_lifecycle::validate(&p).unwrap();
    p.history[0].digest = [8; 32];
    assert!(
        crate::clearing_lifecycle::validate(&p).is_err(),
        "retained history digest must match surviving order"
    );
    p.history[0].digest = [7; 32];
    p.history[0].filled_size = 2;
    assert!(
        crate::clearing_lifecycle::validate(&p).is_err(),
        "retained history must preserve actual cumulative fill"
    );
    p.history[0].filled_size = 3;
    p.history[0].expiry -= 1;
    binding(
        crate::clearing_lifecycle::validate(&p),
        "retained history must carry the surviving order's expiry",
    );
    p.history[0].expiry += 1;
    // Pruning the entry once it expired leaves the slot's replay protection.
    crate::clearing_lifecycle::prune_expired(&mut p, o.expiry);
    assert_eq!(p.history_count, 0);
    assert_eq!(p.order_count, 1);
    assert_eq!(p.history_expiry_floor, o.expiry);
    clearing_core::validate_portfolio(&p).unwrap();
}

#[test]
fn retained_history_rejects_entries_at_or_below_the_floor() {
    let mut p = portfolio();
    let mut o = order();
    o.oco_group_id = GROUP;
    crate::clearing_lifecycle::record(&mut p, &o, Pubkey::new_unique(), [7; 32], 3, NOW).unwrap();
    p.history_expiry_floor = o.expiry - 1;
    crate::clearing_lifecycle::validate(&p).unwrap();
    p.history_expiry_floor = o.expiry;
    binding(
        crate::clearing_lifecycle::validate(&p),
        "an entry at the floor must have been pruned",
    );
}

#[test]
fn history_schema_and_retirement_matrix() {
    let mut p = portfolio();
    let mut o = order();
    o.oco_group_id = GROUP;
    crate::clearing_lifecycle::record(&mut p, &o, Pubkey::new_unique(), [7; 32], 3, NOW).unwrap();
    let e = p.history[0];
    for case in 0..13 {
        let mut q = portfolio();
        q.history_count = 1;
        q.history[0] = e;
        match case {
            0 => q.history_version = 0,
            1 => q.history_count = 33,
            2 => q.history[1] = e,
            3 => q.history[0].filled_size = 0,
            4 => q.history[0].side = 2,
            5 => q.history[0].parent_order_id = e.client_order_id,
            6 => {
                q.history_count = 2;
                q.history[1] = e;
                q.history[1].nonce += 1;
                q.history[1].oco_group_id = 0;
            }
            7 => {
                q.history_count = 2;
                q.history[1] = e;
                q.history[1].client_order_id += 1;
                q.history[1].oco_group_id = 0;
            }
            8 => {
                q.history_count = 2;
                q.history[1] = e;
                q.history[1].client_order_id += 1;
                q.history[1].nonce += 1;
            }
            9 => q.history_reserved[3] = 1,
            10 => q.history[0].oco_group_id += 1 << crate::clearing_lifecycle::OCO_EXPIRY_SHIFT,
            11 => q.history_expiry_floor = e.expiry,
            _ => q.history[0].client_order_id = 0,
        }
        binding(
            crate::clearing_lifecycle::validate(&q),
            &format!("schema case {case}"),
        );
    }
    // A cancel tombstone never drops an OCO entry; expiry does, and raises
    // the floor so the order is refused for good.
    crate::clearing_lifecycle::drop_cancelled(&mut p, u64::MAX, &[(o.agent, u64::MAX)]);
    assert_eq!(p.history[0], e);
    crate::clearing_lifecycle::prune_expired(&mut p, e.expiry - 1);
    assert_eq!(p.history_count, 1);
    crate::clearing_lifecycle::prune_expired(&mut p, e.expiry);
    assert_eq!(p.history_count, 0);
    assert!(p.history.iter().all(|x| *x == Default::default()));
    assert_eq!(p.history_expiry_floor, e.expiry);
    assert!(
        crate::clearing_lifecycle::record(&mut p, &o, Pubkey::new_unique(), [7; 32], 4, NOW)
            .is_err()
    );
}

/// Asserts that `r` is refused with `ClearingError::Binding`.
#[track_caller]
fn binding(r: Result<()>, label: &str) {
    match r.unwrap_err() {
        anchor_lang::error::Error::AnchorError(e) => assert_eq!(
            e.error_code_number,
            u32::from(crate::clearing_core::ClearingError::Binding),
            "{label}"
        ),
        other => panic!("{label}: expected Binding, got {other:?}"),
    }
}

fn commit(p: &mut ClearingPortfolio, staged: (usize, OrderConsumption)) {
    p.orders[staged.0] = staged.1;
    p.order_count = p.order_count.max((staged.0 + 1) as u8);
}

/// An IOC keeps its actual filled size and takes later fills up to its
/// signed size, each checked against the stated prior.
#[test]
fn ioc_partial_keeps_actual_fill_and_accumulates() {
    let mut p = portfolio();
    let mut o = order();
    o.tif = TIF_IOC;
    let staged = stage_order(&p, &o, 3, [7; 32]).unwrap();
    assert_eq!(staged.1.filled_size, 3);
    assert_eq!(staged.1.order_size, 10);
    commit(&mut p, staged);
    assert!(stage_order_at_prior(&p, &o, 1, [7; 32], 0).is_err());
    let staged = stage_order_at_prior(&p, &o, 7, [7; 32], 3).unwrap();
    assert_eq!(staged.1.filled_size, 10);
    commit(&mut p, staged);
    assert!(stage_order_at_prior(&p, &o, 1, [7; 32], 10).is_err());
    assert_eq!(p.orders[0].filled_size, 10);
}

#[test]
fn gtc_partial_checks_floor_and_identity_every_time() {
    let mut p = portfolio();
    let o = order();
    let staged = stage_order(&p, &o, 3, [7; 32]).unwrap();
    commit(&mut p, staged);
    assert_eq!(stage_order(&p, &o, 4, [7; 32]).unwrap().1.filled_size, 7);
    assert!(stage_order(&p, &o, 8, [7; 32]).is_err());
    assert!(stage_order(&p, &o, 1, [8; 32]).is_err());
    p.cancel_through = o.nonce;
    assert!(stage_order(&p, &o, 1, [7; 32]).is_err());
}

#[test]
fn fok_requires_full_first_fill() {
    let mut p = portfolio();
    let mut o = order();
    o.tif = TIF_FOK;
    assert!(stage_order(&p, &o, 3, [7; 32]).is_err());
    let staged = stage_order(&p, &o, 10, [7; 32]).unwrap();
    commit(&mut p, staged);
    assert!(stage_order(&p, &o, 1, [7; 32]).is_err());
}

#[test]
fn complete_registry_keeps_all_32_records() {
    let mut p = portfolio();
    let mut o = order();
    for nonce in 1..=32 {
        o.nonce = nonce;
        let staged = stage_order(&p, &o, 3, [7; 32]).unwrap();
        commit(&mut p, staged);
    }
    assert_eq!(p.order_count, 32);
    o.nonce = 33;
    assert!(stage_order(&p, &o, 1, [7; 32]).is_err());
    o.nonce = 1;
    assert_eq!(stage_order(&p, &o, 4, [7; 32]).unwrap().1.filled_size, 7);
    clearing_core::validate_portfolio(&p).unwrap();
}

#[test]
fn unsupported_signed_semantics_are_not_dropped() {
    // Synthetic pure admission fixture only; not a valid runtime market.
    let zero = vec![0; PerpMarket::LEN];
    let mut market = PerpMarket::try_deserialize_unchecked(&mut zero.as_slice()).unwrap();
    market.max_leverage = 200_000;
    market.initial_margin_bps = 500;
    let o = order();
    admit_semantics(&o, &market).unwrap();
    let mut changed = o.clone();
    changed.leverage_bps = 100_000;
    assert_eq!(admit_semantics(&changed, &market).unwrap(), 1000);
    let mut changed = o.clone();
    changed.margin_mode = MARGIN_ISOLATED;
    assert_eq!(admit_semantics(&changed, &market).unwrap(), 500);
    let mut changed = o.clone();
    changed.initial_margin_bps = 500;
    assert!(admit_semantics(&changed, &market).is_err());
    let mut changed = o.clone();
    changed.parent_order_id = 1;
    assert!(crate::clearing_lifecycle::record(
        &mut portfolio(),
        &changed,
        Pubkey::new_unique(),
        [7; 32],
        1,
        NOW
    )
    .is_err());
    let mut changed = o.clone();
    changed.oco_group_id = GROUP;
    let mut p = portfolio();
    crate::clearing_lifecycle::record(&mut p, &changed, Pubkey::new_unique(), [7; 32], 1, NOW)
        .unwrap();
    changed.nonce = 2;
    changed.client_order_id = 2;
    assert!(crate::clearing_lifecycle::record(
        &mut p,
        &changed,
        Pubkey::new_unique(),
        [8; 32],
        1,
        NOW
    )
    .is_err());
    for source in [
        TRIGGER_SOURCE_MARK,
        TRIGGER_SOURCE_INDEX,
        TRIGGER_SOURCE_LAST,
    ] {
        let mut changed = o.clone();
        changed.otype = OTYPE_STOP_LIMIT;
        changed.trigger_source = source;
        changed.trigger_price = 100_000_000;
        changed.trigger_direction = TRIGGER_DIRECTION_ABOVE;
        changed.trigger_max_age_secs = 1;
        validate_order(&changed, 1_800_000_000, 0).unwrap();
        // INDEX is now admitted, but no signed LAST semantics are dropped.
        assert_eq!(
            admit_semantics(&changed, &market).is_err(),
            source == TRIGGER_SOURCE_LAST
        );
    }
}

fn code(e: Error) -> u32 {
    match e {
        Error::AnchorError(a) => a.error_code_number,
        e => panic!("{e:?}"),
    }
}

#[test]
fn a_fill_must_name_the_stored_filled_size() {
    let replay = u32::from(SignedOrderError::FillReplay);
    let mut p = portfolio();
    let o = order();
    // Not recorded yet: only prior 0.
    assert_eq!(
        code(stage_order_at_prior(&p, &o, 3, [7; 32], 1).err().unwrap()),
        replay
    );
    let staged = stage_order_at_prior(&p, &o, 3, [7; 32], 0).unwrap();
    assert_eq!(staged.1.filled_size, 3);
    commit(&mut p, staged);
    // Recorded at 3: a resend (0), too low (2) or too high (4) is a replay.
    for prior in [0, 2, 4, u64::MAX] {
        assert_eq!(
            code(
                stage_order_at_prior(&p, &o, 1, [7; 32], prior)
                    .err()
                    .unwrap()
            ),
            replay,
            "{prior}"
        );
    }
    assert_eq!(
        stage_order_at_prior(&p, &o, 7, [7; 32], 3)
            .unwrap()
            .1
            .filled_size,
        10
    );
    // The prior check runs before order progress: at the right prior an
    // over-fill is still OverFill.
    assert_eq!(
        code(stage_order_at_prior(&p, &o, 8, [7; 32], 3).err().unwrap()),
        u32::from(SignedOrderError::OverFill)
    );
    // Identity and cancel-watermark refusals come first.
    let clearing_replay = u32::from(ClearingError::Replay);
    assert_eq!(
        code(stage_order_at_prior(&p, &o, 1, [8; 32], 0).err().unwrap()),
        clearing_replay
    );
    p.cancel_through = o.nonce;
    assert_eq!(
        code(stage_order_at_prior(&p, &o, 1, [7; 32], 3).err().unwrap()),
        clearing_replay
    );
}

#[test]
fn the_prior_check_matches_stage_order_when_the_prior_is_right() {
    let mut p = portfolio();
    let o = order();
    for (size, prior) in [(2, 0), (3, 2), (5, 5)] {
        let a = stage_order(&p, &o, size, [7; 32]).unwrap();
        let b = stage_order_at_prior(&p, &o, size, [7; 32], prior).unwrap();
        assert_eq!((a.0, a.1.filled_size), (b.0, b.1.filled_size));
        commit(&mut p, b);
    }
    assert_eq!(p.orders[0].filled_size, 10);
}

fn trader_account(owner: Pubkey, root: Pubkey, account_index: u16) -> TraderAccount {
    TraderAccount {
        owner,
        vega_state: root,
        bump: 0,
        account_index,
        copy_mandate: Pubkey::default(),
    }
}

/// `authenticate` binds the signed order to the trader account's index: an
/// order for one index is refused on another of the same owner's accounts
/// before any agent or nonce check.
#[test]
fn authenticate_refuses_an_order_for_another_account_index() {
    let o = order();
    let root = Pubkey::new_from_array([3; 32]);
    // Permission 0, so an order that passes the index check fails next on
    // the agent permission (Unsupported), never on the index.
    let auth = crate::state::root::AgentAuth {
        trader: o.trader,
        agent: o.agent,
        permissions: 0,
        expiry_ts: i64::MAX,
        reserved: [0; 8],
        active: true,
        bump: 0,
    };
    let (key, owner) = (Pubkey::new_unique(), crate::ID);
    let (mut lamports, mut data) = (0u64, Vec::<u8>::new());
    let nonce = AccountInfo::new(
        &key,
        false,
        false,
        &mut lamports,
        &mut data,
        &owner,
        false,
        0,
    );
    let code = |t: &TraderAccount, o: &SignedOrder| match authenticate(o, t, &auth, &nonce, root, 0)
        .unwrap_err()
    {
        anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
        other => panic!("unexpected {other:?}"),
    };
    let mismatch = u32::from(SignedOrderError::AccountIndexMismatch);
    assert_eq!(mismatch, 7425);
    for (account, signed) in [(1, 0), (0, 1), (u16::MAX, 0), (0, u16::MAX)] {
        let mut signed_order = o.clone();
        signed_order.account_index = signed;
        assert_eq!(
            code(&trader_account(o.trader, root, account), &signed_order),
            mismatch,
            "account {account}, order {signed}"
        );
    }
    for index in [0, 1, u16::MAX] {
        let mut signed_order = o.clone();
        signed_order.account_index = index;
        assert_eq!(
            code(&trader_account(o.trader, root, index), &signed_order),
            u32::from(ClearingError::Unsupported),
            "matching index {index} passes the index check"
        );
    }
}

/// A bound follower account admits only reduce-only orders, on either side
/// of a fill; an unbound account admits both. A passing order fails next on
/// the agent permission (Unsupported), so the code shows which check ran.
#[test]
fn a_bound_follower_admits_only_reduce_only_orders() {
    let o = order();
    let root = Pubkey::new_from_array([3; 32]);
    let auth = crate::state::root::AgentAuth {
        trader: o.trader,
        agent: o.agent,
        permissions: 0,
        expiry_ts: i64::MAX,
        reserved: [0; 8],
        active: true,
        bump: 0,
    };
    let (key, owner) = (Pubkey::new_unique(), crate::ID);
    let (mut lamports, mut data) = (0u64, Vec::<u8>::new());
    let nonce = AccountInfo::new(
        &key,
        false,
        false,
        &mut lamports,
        &mut data,
        &owner,
        false,
        0,
    );
    let refused = u32::from(SignedOrderError::FollowerOrderNotReduceOnly);
    assert_eq!(refused, 7426);
    let passed = u32::from(ClearingError::Unsupported);
    let bound = Pubkey::new_unique();
    for (binding, reduce_only, side, expected) in [
        (Pubkey::default(), false, SIDE_BUY, passed),
        (Pubkey::default(), true, SIDE_SELL, passed),
        (bound, false, SIDE_BUY, refused),
        (bound, false, SIDE_SELL, refused),
        (bound, true, SIDE_BUY, passed),
        (bound, true, SIDE_SELL, passed),
    ] {
        let mut t = trader_account(o.trader, root, o.account_index);
        t.copy_mandate = binding;
        let mut signed = o.clone();
        signed.reduce_only = reduce_only;
        signed.side = side;
        let got = match authenticate(&signed, &t, &auth, &nonce, root, 0).unwrap_err() {
            anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(
            got,
            expected,
            "bound {} reduce-only {reduce_only} side {side}",
            binding != Pubkey::default()
        );
    }
    // The index check runs first: a bound account named by another index's
    // order is refused for the index.
    let mut t = trader_account(o.trader, root, o.account_index.wrapping_add(1));
    t.copy_mandate = bound;
    let got = match authenticate(&o, &t, &auth, &nonce, root, 0).unwrap_err() {
        anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(got, u32::from(SignedOrderError::AccountIndexMismatch));
}

/// `authenticate` checks, in order, the account index (7425) and the
/// copy-only rule (7426), for both order kinds and a bound and an unbound
/// account; it reads no compliance state. An order that passes both fails
/// next on the agent permission (Unsupported).
#[test]
fn admission_checks_the_index_then_the_copy_binding() {
    let o = order();
    let root = Pubkey::new_from_array([3; 32]);
    let auth = crate::state::root::AgentAuth {
        trader: o.trader,
        agent: o.agent,
        permissions: 0,
        expiry_ts: i64::MAX,
        reserved: [0; 8],
        active: true,
        bump: 0,
    };
    let (key, owner) = (Pubkey::new_unique(), crate::ID);
    let (mut lamports, mut data) = (0u64, Vec::<u8>::new());
    let nonce = AccountInfo::new(
        &key,
        false,
        false,
        &mut lamports,
        &mut data,
        &owner,
        false,
        0,
    );
    let code = |t: &TraderAccount, o: &SignedOrder, now: i64| match authenticate(
        o, t, &auth, &nonce, root, now,
    )
    .unwrap_err()
    {
        anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
        other => panic!("unexpected {other:?}"),
    };
    let follower = u32::from(SignedOrderError::FollowerOrderNotReduceOnly);
    let passed = u32::from(ClearingError::Unsupported);
    let bound = Pubkey::new_unique();
    let mut cases = 0;
    for reduce_only in [false, true] {
        for binding in [Pubkey::default(), bound] {
            let mut t = trader_account(o.trader, root, o.account_index);
            t.copy_mandate = binding;
            let mut signed = o.clone();
            signed.reduce_only = reduce_only;
            let expected = if binding != Pubkey::default() && !reduce_only {
                follower
            } else {
                passed
            };
            let label = format!(
                "reduce-only {reduce_only} bound {}",
                binding != Pubkey::default()
            );
            assert_eq!(code(&t, &signed, 1_700_000_000), expected, "{label}");
            // Another index's order is refused for the index first.
            let mut other = signed.clone();
            other.account_index = o.account_index.wrapping_add(1);
            assert_eq!(
                code(&t, &other, 1_700_000_000),
                u32::from(SignedOrderError::AccountIndexMismatch),
                "{label}"
            );
            cases += 1;
        }
    }
    assert_eq!(cases, 2 * 2);
}

/// Source text with every inline `#[cfg(test)] mod … { … }` block removed.
fn without_test_modules(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("#[cfg(test)]") {
        out.push_str(&rest[..at]);
        let after = &rest[at..];
        let item_end = after.find(['{', ';']).unwrap_or(after.len());
        if !after[..item_end].contains("mod ") || after[item_end..].starts_with(';') {
            out.push_str("#[cfg(test)]");
            rest = &after["#[cfg(test)]".len()..];
            continue;
        }
        let mut depth = 0usize;
        let mut end = after.len();
        for (k, c) in after[item_end..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = item_end + k + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// Every non-test source file under `src`, by path relative to `src`, with
/// its inline test modules removed.
fn program_sources() -> Vec<(String, String)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut dirs = vec![root.clone()];
    let mut out = vec![];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            let rel = path
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .to_string();
            let test_file = rel.split('/').any(|part| part == "tests")
                || rel.ends_with("tests.rs")
                || rel.ends_with("_tests.rs");
            if !rel.ends_with(".rs") || test_file {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            out.push((rel, without_test_modules(&text)));
        }
    }
    out.sort();
    out
}

/// The copy-only rule lives in `authenticate` (also reached through
/// `admit_signed_party`), so it covers exactly the
/// paths that admit a signed order: the funding fill (both routes, and
/// the strategy fill through `settle_bound`), slice
/// makers and best orders, chunk makers and the liquidation fill's maker.
/// Liquidated accounts and ADL parties sign no order and never reach it.
/// Every file that verifies an order signature also authenticates the order,
/// so no path admits a signed order past the rule. A new call site changes
/// who the rule binds and must be reviewed here.
#[test]
fn copy_only_rule_call_sites_are_pinned() {
    let sources = program_sources();
    let calls = |pattern: &str| -> Vec<(String, usize)> {
        sources
            .iter()
            .filter_map(|(rel, text)| {
                let n = text
                    .lines()
                    .filter(|l| l.contains(pattern) && !l.contains("fn "))
                    .count();
                (n != 0).then(|| (rel.clone(), n))
            })
            .collect()
    };
    let owned = |list: &[(&str, usize)]| -> Vec<(String, usize)> {
        list.iter().map(|(f, n)| (f.to_string(), *n)).collect()
    };
    // `admit_signed_party` authenticates first, so its callers count too.
    let mut authenticated = calls("admission::authenticate(");
    for (f, n) in calls("admission::admit_signed_party(") {
        match authenticated.iter_mut().find(|(a, _)| *a == f) {
            Some((_, m)) => *m += n,
            None => authenticated.push((f, n)),
        }
    }
    authenticated.sort();
    assert_eq!(
        authenticated,
        owned(&[
            ("instructions/copy/copy_slice.rs", 1),
            ("instructions/copy/settle_copy_chunk.rs", 1),
            ("instructions/liquidation/liquidation_fill.rs", 1),
            ("instructions/settlement/clearing_funding_fill.rs", 1),
        ])
    );
    let mut verified: Vec<String> = [
        "verify_orders_prior(",
        "verify_clearing_order_single_prior(",
    ]
    .iter()
    .flat_map(|p| calls(p))
    .map(|(f, _)| f)
    // The verifiers themselves, one calling the other.
    .filter(|f| f != "instructions/settlement/auth/signed_fill.rs")
    .collect();
    verified.sort();
    verified.dedup();
    assert_eq!(
        verified,
        [
            "instructions/copy/copy_slice.rs",
            "instructions/liquidation/liquidation_fill.rs",
            "instructions/settlement/clearing_funding_fill.rs",
        ]
    );
    for f in &verified {
        assert!(
            authenticated.iter().any(|(a, _)| a == f),
            "{f} verifies a signed order without authenticating it"
        );
    }
}

/// `admit_signed_party` keeps the order the fill paths admitted each party
/// in before it was shared: authentication first (index, then agent), then
/// the order's semantics, then the post-only role. An order failing several
/// of them gets the first one's code.
#[test]
fn admit_signed_party_matches_inline_order() {
    let o = order();
    let root = Pubkey::new_from_array([3; 32]);
    let auth = crate::state::root::AgentAuth {
        trader: o.trader,
        agent: o.agent,
        permissions: 0,
        expiry_ts: i64::MAX,
        reserved: [0; 8],
        active: true,
        bump: 0,
    };
    let (key, owner) = (Pubkey::new_unique(), crate::ID);
    let (mut lamports, mut data) = (0u64, Vec::<u8>::new());
    let nonce = AccountInfo::new(
        &key,
        false,
        false,
        &mut lamports,
        &mut data,
        &owner,
        false,
        0,
    );
    let zero = vec![0u8; PerpMarket::LEN - 8];
    let market = <PerpMarket as AnchorDeserialize>::deserialize(&mut zero.as_slice()).unwrap();
    let code = |t: &TraderAccount, o: &SignedOrder, role: FillRole| {
        let shared = admit_signed_party(o, t, &auth, &nonce, root, &market, role, 0);
        let inline = authenticate(o, t, &auth, &nonce, root, 0)
            .and_then(|_| admit_semantics(o, &market))
            .and_then(|bps| assert_post_only_role(o.post_only, role).map(|_| bps));
        let num = |r: Result<u16>| match r.unwrap_err() {
            anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
            other => panic!("unexpected {other:?}"),
        };
        let (a, b) = (num(shared), num(inline));
        assert_eq!(a, b, "shared and inline admission differ");
        a
    };
    // A post-only taker order on another account index: the index first.
    let mut bad = o.clone();
    bad.post_only = true;
    bad.account_index = 1;
    assert_eq!(
        code(&trader_account(o.trader, root, 0), &bad, FillRole::Taker),
        u32::from(SignedOrderError::AccountIndexMismatch)
    );
    // The right index: the agent permission (authentication) still first.
    bad.account_index = 0;
    assert_eq!(
        code(&trader_account(o.trader, root, 0), &bad, FillRole::Taker),
        u32::from(ClearingError::Unsupported)
    );
    // Another root: the trader binding.
    assert_eq!(
        code(
            &trader_account(o.trader, Pubkey::new_unique(), 0),
            &bad,
            FillRole::Maker
        ),
        u32::from(ClearingError::Binding)
    );
}

/// Past authentication the shared admission keeps the inline order:
/// semantics before the post-only role, and the same effective rate.
#[test]
fn admit_signed_party_semantics_before_post_only() {
    let o = order();
    let root = Pubkey::new_from_array([3; 32]);
    let t = trader_account(o.trader, root, 0);
    let auth = crate::state::root::AgentAuth {
        trader: o.trader,
        agent: o.agent,
        permissions: agent::PERM_TRADE,
        expiry_ts: i64::MAX,
        reserved: [0; 8],
        active: true,
        bump: 0,
    };
    let (key, bump) = Pubkey::find_program_address(
        &[AGENT_NONCE_SEED, o.trader.as_ref(), o.agent.as_ref()],
        &crate::ID,
    );
    let mut data = vec![];
    AgentNonce {
        trader: o.trader,
        agent: o.agent,
        cancel_watermark: 0,
        bump,
        reserved: [0; 15],
    }
    .try_serialize(&mut data)
    .unwrap();
    let (owner, mut lamports) = (crate::ID, 0u64);
    let nonce = AccountInfo::new(
        &key,
        false,
        false,
        &mut lamports,
        &mut data,
        &owner,
        false,
        0,
    );
    let zero = vec![0u8; PerpMarket::LEN - 8];
    let mut market = <PerpMarket as AnchorDeserialize>::deserialize(&mut zero.as_slice()).unwrap();
    let both = |o: &SignedOrder, market: &PerpMarket, role: FillRole| {
        let shared = admit_signed_party(o, &t, &auth, &nonce, root, market, role, 0);
        let inline = authenticate(o, &t, &auth, &nonce, root, 0)
            .and_then(|_| admit_semantics(o, market))
            .and_then(|bps| assert_post_only_role(o.post_only, role).map(|_| bps));
        let num = |r: Result<u16>| match r {
            Ok(bps) => Ok(bps),
            Err(anchor_lang::error::Error::AnchorError(e)) => Err(e.error_code_number),
            Err(other) => panic!("unexpected {other:?}"),
        };
        let (a, b) = (num(shared), num(inline));
        assert_eq!(a, b, "shared and inline admission differ");
        a
    };
    let mut post = o.clone();
    post.post_only = true;
    // Authenticated; a market with no leverage cap fails the semantics
    // before the post-only taker is refused.
    assert_eq!(
        both(&post, &market, FillRole::Taker),
        Err(u32::from(SignedOrderError::LeverageAboveMarketMax))
    );
    market.max_leverage = 1_000_000;
    market.initial_margin_bps = 500;
    // Semantics pass: the post-only role decides.
    assert_eq!(
        both(&post, &market, FillRole::Taker),
        Err(u32::from(SignedOrderError::PostOnlyTookLiquidity))
    );
    let rate = both(&post, &market, FillRole::Maker).expect("a post-only maker");
    assert_eq!(both(&o, &market, FillRole::Taker), Ok(rate));
}
