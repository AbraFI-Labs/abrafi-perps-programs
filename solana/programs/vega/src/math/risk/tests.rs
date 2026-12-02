use super::*;

// ── per-user and global notional caps ──

#[test]
fn test_per_user_cap_under_ok() {
    // Existing $3,000 + add $1,000 = $4,000 <= cap $5,000 => ok.
    assert!(check_per_user_cap(3_000_000_000, 1_000_000_000, 5_000_000_000).is_ok());
}

#[test]
fn test_per_user_cap_exactly_at_cap_ok() {
    assert!(check_per_user_cap(4_000_000_000, 1_000_000_000, 5_000_000_000).is_ok());
}

#[test]
fn test_per_user_cap_over_rejects() {
    // Existing $4,500 + add $1,000 = $5,500 > cap $5,000 => reject.
    assert!(check_per_user_cap(4_500_000_000, 1_000_000_000, 5_000_000_000).is_err());
}

#[test]
fn test_per_user_cap_zero_is_unlimited() {
    // cap == 0 => unlimited, even huge additions pass.
    assert!(check_per_user_cap(u64::MAX / 2, u64::MAX / 2, 0).is_ok());
}

// ── global OI cap (under / over / unlimited) ──

#[test]
fn test_global_oi_cap_under_ok() {
    assert!(check_global_oi_cap(800_000_000_000, 100_000_000_000, 1_000_000_000_000).is_ok());
}

#[test]
fn test_global_oi_cap_exactly_at_cap_ok() {
    assert!(check_global_oi_cap(900_000_000_000, 100_000_000_000, 1_000_000_000_000).is_ok());
}

#[test]
fn test_global_oi_cap_over_rejects() {
    assert!(check_global_oi_cap(950_000_000_000, 100_000_000_000, 1_000_000_000_000).is_err());
}

#[test]
fn test_global_oi_cap_zero_is_unlimited() {
    assert!(check_global_oi_cap(u64::MAX / 2, u64::MAX / 2, 0).is_ok());
}
