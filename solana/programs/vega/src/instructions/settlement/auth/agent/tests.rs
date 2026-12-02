use super::*;

fn pk(b: u8) -> Pubkey {
    Pubkey::new_from_array([b; 32])
}

/// Asserts that `r` failed with exactly `expected`.
#[track_caller]
fn err<T: std::fmt::Debug>(r: Result<T>, expected: VegaError) {
    match r.unwrap_err() {
        anchor_lang::error::Error::AnchorError(e) => {
            assert_eq!(e.error_code_number, u32::from(expected), "{}", e.error_name)
        }
        other => panic!("expected {expected:?}, got {other:?}"),
    }
}

#[test]
fn test_sanitize_trade_only_ok() {
    assert_eq!(
        sanitize_requested_permissions(PERM_TRADE).unwrap(),
        PERM_TRADE
    );
}

#[test]
fn test_sanitize_strips_unknown_bits() {
    // request trade + some unknown high bit -> only trade survives
    let req = PERM_TRADE | (1 << 5);
    assert_eq!(sanitize_requested_permissions(req).unwrap(), PERM_TRADE);
}

#[test]
fn test_sanitize_rejects_withdraw_bit() {
    let req = PERM_TRADE | PERM_WITHDRAW;
    err(
        sanitize_requested_permissions(req),
        VegaError::AgentWithdrawForbidden,
    );
}

#[test]
fn test_sanitize_requires_trade_bit() {
    // 0 (no trade) is meaningless
    err(
        sanitize_requested_permissions(0),
        VegaError::AgentPermissionMissing,
    );
}

/// `validate_agent_for_trade` with an active trade-only binding of
/// `trader`/`agent` expiring at `expiry`, checked at `now`.
fn check(
    active: bool,
    perms: u32,
    expiry: i64,
    order_trader: u8,
    order_agent: u8,
    now: i64,
) -> Result<()> {
    validate_agent_for_trade(
        active,
        &pk(0xAA),
        &pk(0xBB),
        perms,
        expiry,
        &pk(order_trader),
        &pk(order_agent),
        now,
    )
}

#[test]
fn test_validate_happy_path() {
    assert!(check(true, PERM_TRADE, 2_000, 0xAA, 0xBB, 1_000).is_ok());
    // One second before expiry still settles.
    assert!(check(true, PERM_TRADE, 1_001, 0xAA, 0xBB, 1_000).is_ok());
}

#[test]
fn test_validate_rejects_revoked() {
    err(
        check(false, PERM_TRADE, 2_000, 0xAA, 0xBB, 1_000),
        VegaError::AgentRevoked,
    );
}

#[test]
fn test_validate_rejects_trader_mismatch() {
    err(
        check(true, PERM_TRADE, 2_000, 0xCC, 0xBB, 1_000),
        VegaError::AgentTraderMismatch,
    );
}

#[test]
fn test_validate_rejects_agent_mismatch() {
    err(
        check(true, PERM_TRADE, 2_000, 0xAA, 0xDD, 1_000),
        VegaError::AgentMismatch,
    );
}

#[test]
fn test_validate_rejects_missing_trade_perm() {
    err(
        check(true, 0, 2_000, 0xAA, 0xBB, 1_000),
        VegaError::AgentPermissionMissing,
    );
}

#[test]
fn test_validate_rejects_expired() {
    // At and after the expiry.
    err(
        check(true, PERM_TRADE, 1_000, 0xAA, 0xBB, 1_000),
        VegaError::AgentExpired,
    );
    err(
        check(true, PERM_TRADE, 900, 0xAA, 0xBB, 1_000),
        VegaError::AgentExpired,
    );
}

/// An expiry of 0 no longer means "never": it reads as expired at any
/// positive time. `authorize_agent` never stores it.
#[test]
fn test_validate_expiry_zero_is_expired() {
    err(
        check(true, PERM_TRADE, 0, 0xAA, 0xBB, 1_000),
        VegaError::AgentExpired,
    );
    err(
        check(true, PERM_TRADE, 0, 0xAA, 0xBB, i64::MAX),
        VegaError::AgentExpired,
    );
}

#[test]
fn test_session_bounds() {
    let (trader, agent, now) = (pk(0xAA), pk(0xBB), 1_000_000);
    validate_agent_session(&trader, &agent, now + 1, now).unwrap();
    validate_agent_session(&trader, &agent, now + MAX_AGENT_SESSION_SECS, now).unwrap();
    for expiry in [
        0,
        -1,
        now - 1,
        now,
        now + MAX_AGENT_SESSION_SECS + 1,
        i64::MAX,
        i64::MIN,
    ] {
        err(
            validate_agent_session(&trader, &agent, expiry, now),
            VegaError::AgentExpiryInvalid,
        );
    }
    assert_eq!(MAX_AGENT_SESSION_SECS, 2_592_000);
}

#[test]
fn test_session_refuses_self_and_default_agent() {
    let (trader, now) = (pk(0xAA), 1_000_000);
    err(
        validate_agent_session(&trader, &trader, now + 60, now),
        VegaError::AgentKeyInvalid,
    );
    err(
        validate_agent_session(&trader, &Pubkey::default(), now + 60, now),
        VegaError::AgentKeyInvalid,
    );
    // The key check comes first, whatever the expiry.
    err(
        validate_agent_session(&trader, &trader, 0, now),
        VegaError::AgentKeyInvalid,
    );
}

/// `now + MAX` is computed with checked arithmetic: near the top of the i64
/// range it is refused, never wrapped into a past bound.
#[test]
fn test_session_bound_does_not_overflow() {
    let (trader, agent) = (pk(0xAA), pk(0xBB));
    err(
        validate_agent_session(&trader, &agent, i64::MAX, i64::MAX - 10),
        VegaError::MathOverflow,
    );
}

#[test]
fn test_authorised_watermark_is_monotonic_and_retired_is_final() {
    assert_eq!(authorised_watermark(0, 0).unwrap(), 0);
    assert_eq!(authorised_watermark(0, 7).unwrap(), 7);
    // Never moves down.
    assert_eq!(authorised_watermark(9, 7).unwrap(), 9);
    assert_eq!(authorised_watermark(9, 12).unwrap(), 12);
    // A revoked (retired) key can never be authorised again.
    err(authorised_watermark(u64::MAX, 0), VegaError::AgentRetired);
    err(
        authorised_watermark(u64::MAX, u64::MAX),
        VegaError::AgentRetired,
    );
    // A request that would itself retire the key is refused.
    err(authorised_watermark(0, u64::MAX), VegaError::AgentRetired);
    assert_eq!(authorised_watermark(0, u64::MAX - 1).unwrap(), u64::MAX - 1);
}
