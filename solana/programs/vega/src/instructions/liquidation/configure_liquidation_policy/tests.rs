use super::*;

#[test]
fn update_tags_are_append_only() {
    let g = crate::state::LiquidationPolicy::new(Pubkey::default(), Pubkey::default(), 0).global();
    let cases = [
        (LiquidationPolicyUpdate::SetGlobal(g), 0u8),
        (
            LiquidationPolicyUpdate::SetMarket(PolicyMarket::default()),
            1,
        ),
        (
            LiquidationPolicyUpdate::RemoveMarket {
                market: Pubkey::default(),
            },
            2,
        ),
        (
            LiquidationPolicyUpdate::SetPauseBits { set: 1, clear: 0 },
            3,
        ),
        (LiquidationPolicyUpdate::SetEnabled { enabled: true }, 4),
    ];
    for (u, tag) in cases {
        assert_eq!(u.try_to_vec().unwrap()[0], tag);
        assert_eq!(u.kind(), tag);
    }
}

#[test]
fn round_address_is_bound_to_pool_and_market() {
    let (p, m) = (Pubkey::new_unique(), Pubkey::new_unique());
    assert_ne!(round_address(&p, &m).0, round_address(&m, &p).0);
    assert_eq!(round_address(&p, &m), round_address(&p, &m));
}

#[test]
fn enabling_is_allowed_once_every_stage_is_built() {
    // Every stage has its exit (the held sale was the last); the integration
    // test `enable_after_every_stage_exists` enables on chain. The guard's
    // code stays declared and pinned.
    let complete = LIQUIDATION_STAGES_COMPLETE;
    assert!(complete);
    assert_eq!(
        u32::from(LiquidationError::LiquidationStagesIncomplete),
        9970
    );
}
