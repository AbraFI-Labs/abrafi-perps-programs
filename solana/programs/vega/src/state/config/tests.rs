use super::*;

#[test]
fn size_and_version_are_pinned() {
    assert_eq!(ProtocolConfig::LEN, 553);
    assert_eq!(PROTOCOL_CONFIG_VERSION, 13);
}

#[test]
fn maintenance_raise_step_bounds() {
    assert_eq!(INITIAL_MAINTENANCE_RAISE_STEP_BPS, 0);
    assert!(ProtocolConfig::maintenance_raise_step_valid(0));
    assert!(ProtocolConfig::maintenance_raise_step_valid(MAX_MAINTENANCE_RAISE_STEP_BPS));
    assert!(!ProtocolConfig::maintenance_raise_step_valid(MAX_MAINTENANCE_RAISE_STEP_BPS + 1));
    assert!(!ProtocolConfig::maintenance_raise_step_valid(u16::MAX));
}

#[test]
fn trader_account_cap_constants_are_pinned() {
    assert_eq!(INITIAL_TRADER_ACCOUNT_CAP, 10);
    assert_eq!(MAX_TRADER_ACCOUNT_CAP, 20);
    const { assert!(INITIAL_TRADER_ACCOUNT_CAP <= MAX_TRADER_ACCOUNT_CAP) };
}

#[test]
fn credit_line_settings_and_cap_round_trip_at_the_end() {
    let c = ProtocolConfig {
        version: PROTOCOL_CONFIG_VERSION,
        settler: Pubkey::new_unique(),
        pending_settler: Pubkey::default(),
        proposer: Pubkey::default(),
        bump: 254,
        collateral_margin: false,
        copy_paused: false,
        pending_authority: Pubkey::default(),
        collateral_recognition: COLLATERAL_RECOGNITION_LINE_CAPPED,
        reassess_health_bps: 0x0102,
        sale_for_uncovered_loss: true,
        trader_account_cap: 0x0a0b,
        pause_authority: Pubkey::new_from_array([0xD1; 32]),
        pending_pause: Pubkey::new_from_array([0xD2; 32]),
        pause_proposer: Pubkey::new_from_array([0xD3; 32]),
        pending_adl: Pubkey::new_from_array([0xE1; 32]),
        adl_proposer: Pubkey::new_from_array([0xE2; 32]),
        fee_wallet: Pubkey::new_from_array([0xF1; 32]),
        maintenance_raise_step_bps: 0x0304,
        maintenance_raise_window_secs: 0x0506_0708,
        min_restricted_secs: 0x090a_0b0c,
        unthresholded_assets: 0x1122,
        loan_health_pools: 0x33,
        liquidation_authority: Pubkey::new_from_array([0xA1; 32]),
        pending_liquidation: Pubkey::new_from_array([0xA2; 32]),
        liquidation_proposer: Pubkey::new_from_array([0xA3; 32]),
        risk_epoch: 0x0102_0304_0506_0708,
        trader_account_cap_peak: 10,
        compliance_attester: Pubkey::new_from_array([0xB1; 32]),
        pending_compliance_attester: Pubkey::new_from_array([0xB2; 32]),
        compliance_attester_proposer: Pubkey::new_from_array([0xB3; 32]),
    };
    let mut data = Vec::new();
    c.try_serialize(&mut data).unwrap();
    assert_eq!(data.len(), ProtocolConfig::LEN);
    assert_eq!(&data[140..146], &[1, 0x02, 0x01, 1, 0x0b, 0x0a]);
    // The pause key and its pending rotation follow the cap, in order (the
    // retired compliance key's three fields are gone).
    assert_eq!(&data[146..178], &[0xD1; 32]);
    assert_eq!(&data[178..210], &[0xD2; 32]);
    assert_eq!(&data[210..242], &[0xD3; 32]);
    // The pending ADL rotation, then the fee wallet, the maintenance-raise
    // step, the raise window, the restricted minimum and the loan-health
    // counters.
    assert_eq!(&data[242..274], &[0xE1; 32]);
    assert_eq!(&data[274..306], &[0xE2; 32]);
    assert_eq!(&data[306..338], &[0xF1; 32]);
    assert_eq!(&data[338..340], &0x0304u16.to_le_bytes());
    assert_eq!(&data[340..344], &0x0506_0708u32.to_le_bytes());
    assert_eq!(&data[344..348], &0x090a_0b0cu32.to_le_bytes());
    assert_eq!(&data[348..350], &0x1122u16.to_le_bytes());
    assert_eq!(data[350], 0x33);
    // The liquidation key, its pending rotation and the risk epoch follow,
    // with no padding.
    assert_eq!(&data[351..383], &[0xA1; 32]);
    assert_eq!(&data[383..415], &[0xA2; 32]);
    assert_eq!(&data[415..447], &[0xA3; 32]);
    assert_eq!(&data[447..455], &0x0102_0304_0506_0708u64.to_le_bytes());
    // The cap's peak, then the compliance attester and its pending rotation
    // close the layout.
    assert_eq!(&data[455..457], &10u16.to_le_bytes());
    assert_eq!(&data[457..489], &[0xB1; 32]);
    assert_eq!(&data[489..521], &[0xB2; 32]);
    assert_eq!(&data[521..553], &[0xB3; 32]);
    let back = ProtocolConfig::try_deserialize(&mut data.as_slice()).unwrap();
    assert_eq!(back.collateral_recognition, 1);
    assert_eq!(back.reassess_health_bps, 0x0102);
    assert!(back.sale_for_uncovered_loss);
    assert_eq!(back.trader_account_cap, 0x0a0b);
    assert_eq!(back.pause_authority, Pubkey::new_from_array([0xD1; 32]));
    assert_eq!(back.pending_pause, Pubkey::new_from_array([0xD2; 32]));
    assert_eq!(back.pause_proposer, Pubkey::new_from_array([0xD3; 32]));
    assert_eq!(back.pending_adl, Pubkey::new_from_array([0xE1; 32]));
    assert_eq!(back.fee_wallet, Pubkey::new_from_array([0xF1; 32]));
    assert_eq!(back.maintenance_raise_step_bps, 0x0304);
    assert_eq!(back.maintenance_raise_window_secs, 0x0506_0708);
    assert_eq!(back.min_restricted_secs, 0x090a_0b0c);
    assert_eq!(back.liquidation_key(), Pubkey::new_from_array([0xA1; 32]));
    assert_eq!(back.risk_epoch, 0x0102_0304_0506_0708);
    assert_eq!(back.unthresholded_assets, 0x1122);
    assert_eq!(back.loan_health_pools, 0x33);
    assert_eq!(back.compliance_attester, Pubkey::new_from_array([0xB1; 32]));
    assert_eq!(
        back.pending_role(Role::ComplianceAttester),
        (
            Pubkey::new_from_array([0xB2; 32]),
            Pubkey::new_from_array([0xB3; 32])
        )
    );
    // A shorter account is not read: a fresh deployment, with no migration
    // of older layouts.
    assert!(ProtocolConfig::try_deserialize(&mut &data[..ProtocolConfig::LEN - 1]).is_err());
}

/// The liquidation key has no fallback: unset, it matches no signer, the
/// default key included.
#[test]
fn liquidation_key_has_no_fallback() {
    let mut c = config_with(Pubkey::new_unique(), Pubkey::default());
    assert_eq!(c.liquidation_key(), Pubkey::default());
    assert!(!c.is_liquidation_signer(&Pubkey::default()));
    assert!(!c.is_liquidation_signer(&c.settler.clone()));
    let k = Pubkey::new_unique();
    c.liquidation_authority = k;
    assert!(c.is_liquidation_signer(&k));
    assert!(!c.is_liquidation_signer(&Pubkey::new_unique()));
}

/// The risk epoch only moves forward and never wraps.
#[test]
fn risk_epoch_bump_is_checked() {
    let mut c = config_with(Pubkey::new_unique(), Pubkey::default());
    c.bump_risk_epoch().unwrap();
    assert_eq!(c.risk_epoch, 1);
    c.risk_epoch = u64::MAX;
    assert!(c.bump_risk_epoch().is_err());
    assert_eq!(c.risk_epoch, u64::MAX);
}

#[test]
fn role_tags_are_pinned() {
    assert_eq!(Role::Settler.try_to_vec().unwrap(), vec![0]);
    assert_eq!(Role::Pause.try_to_vec().unwrap(), vec![1]);
    assert_eq!(Role::Adl.try_to_vec().unwrap(), vec![2]);
    assert_eq!(Role::Liquidation.try_to_vec().unwrap(), vec![3]);
    assert_eq!(Role::ComplianceAttester.try_to_vec().unwrap(), vec![4]);
    // There is no sixth role (the treasury and compliance roles were removed).
    assert!(Role::try_from_slice(&[5]).is_err());
}

#[test]
fn pause_scope_tags_are_pinned() {
    assert_eq!(ProtocolPauseScope::Global.try_to_vec().unwrap(), vec![0]);
    assert_eq!(ProtocolPauseScope::Soft.try_to_vec().unwrap(), vec![1]);
    assert_eq!(ProtocolPauseScope::Copy.try_to_vec().unwrap(), vec![2]);
}

#[test]
fn credit_line_settings_bounds() {
    assert!(ProtocolConfig::credit_line_settings_valid(0, 0));
    assert!(ProtocolConfig::credit_line_settings_valid(1, 10_000));
    assert!(!ProtocolConfig::credit_line_settings_valid(2, 0));
    assert!(!ProtocolConfig::credit_line_settings_valid(u8::MAX, 0));
    assert!(!ProtocolConfig::credit_line_settings_valid(0, 10_001));
    assert!(!ProtocolConfig::credit_line_settings_valid(0, u16::MAX));
}

fn config_with(settler: Pubkey, pause: Pubkey) -> ProtocolConfig {
    ProtocolConfig {
        version: PROTOCOL_CONFIG_VERSION,
        settler,
        pending_settler: Pubkey::default(),
        proposer: Pubkey::default(),
        bump: 255,
        collateral_margin: false,
        copy_paused: false,
        pending_authority: Pubkey::default(),
        collateral_recognition: 0,
        reassess_health_bps: 0,
        sale_for_uncovered_loss: true,
        trader_account_cap: INITIAL_TRADER_ACCOUNT_CAP,
        pause_authority: pause,
        pending_pause: Pubkey::default(),
        pause_proposer: Pubkey::default(),
        pending_adl: Pubkey::default(),
        adl_proposer: Pubkey::default(),
        fee_wallet: Pubkey::default(),
        maintenance_raise_step_bps: 0,
        maintenance_raise_window_secs: 0,
        min_restricted_secs: 0,
        unthresholded_assets: 0,
        loan_health_pools: 0,
        liquidation_authority: Pubkey::default(),
        pending_liquidation: Pubkey::default(),
        liquidation_proposer: Pubkey::default(),
        risk_epoch: 0,
        trader_account_cap_peak: 10,
        compliance_attester: Pubkey::default(),
        pending_compliance_attester: Pubkey::default(),
        compliance_attester_proposer: Pubkey::default(),
    }
}

/// All six keys stay distinct: each role key must differ from the config
/// authority and the four other roles; an unset role refuses no real key.
#[test]
fn role_keys_are_distinct_both_ways() {
    let [authority, adl, settler, pause, fresh, liquidation, attester] =
        [1u8, 2, 3, 5, 6, 8, 9].map(|b| Pubkey::new_from_array([b; 32]));
    let mut c = config_with(settler, pause);
    c.liquidation_authority = liquidation;
    c.compliance_attester = attester;
    // Every role against every key: only its own current key and a fresh key
    // are allowed.
    for role in [
        Role::Settler,
        Role::Pause,
        Role::Adl,
        Role::Liquidation,
        Role::ComplianceAttester,
    ] {
        let own = match role {
            Role::Settler => settler,
            Role::Pause => pause,
            Role::Adl => adl,
            Role::Liquidation => liquidation,
            Role::ComplianceAttester => attester,
        };
        for key in [authority, adl, settler, pause, fresh, liquidation, attester] {
            let allowed = key == own || key == fresh;
            assert_eq!(
                c.role_key_is_distinct(role, &key, &authority, &adl),
                allowed,
                "{role:?} {key}"
            );
        }
    }
    // No pause key yet: the checks compare with the default key.
    let unset = config_with(settler, Pubkey::default());
    assert!(unset.role_key_is_distinct(Role::Settler, &fresh, &authority, &adl));
    assert!(unset.role_key_is_distinct(Role::Pause, &fresh, &authority, &adl));
    // Nor with an unset ADL key.
    let none = Pubkey::default();
    assert!(c.role_key_is_distinct(Role::Settler, &fresh, &authority, &none));
    assert!(c.role_key_is_distinct(Role::Adl, &fresh, &authority, &none));
    // The liquidation key may never be the config authority.
    assert!(!c.role_key_is_distinct(Role::Liquidation, &authority, &authority, &adl));
    // Nor may the attester; an unset attester refuses no real key.
    assert!(!c.role_key_is_distinct(Role::ComplianceAttester, &authority, &authority, &adl));
    assert!(unset.role_key_is_distinct(Role::ComplianceAttester, &fresh, &authority, &adl));
    assert!(unset.role_key_is_distinct(Role::Liquidation, &fresh, &authority, &adl));
}

#[test]
fn pending_roles_are_kept_apart_and_cleared_together() {
    let mut c = config_with(Pubkey::new_unique(), Pubkey::default());
    let roles = [
        Role::Settler,
        Role::Pause,
        Role::Adl,
        Role::Liquidation,
        Role::ComplianceAttester,
    ];
    for (i, role) in roles.iter().enumerate() {
        let b = i as u8 + 1;
        c.set_pending_role(
            *role,
            Pubkey::new_from_array([b; 32]),
            Pubkey::new_from_array([b + 10; 32]),
        );
    }
    for (i, role) in roles.iter().enumerate() {
        let b = i as u8 + 1;
        assert_eq!(
            c.pending_role(*role),
            (
                Pubkey::new_from_array([b; 32]),
                Pubkey::new_from_array([b + 10; 32])
            )
        );
    }
    c.clear_role_proposals();
    for role in roles {
        assert_eq!(
            c.pending_role(role),
            (Pubkey::default(), Pubkey::default())
        );
    }
}

/// An agent may be no role key: every held role key and every pending
/// proposal (config authority included) counts, a fresh key does not, and
/// an unset role (the default key) never makes the default key a role key.
#[test]
fn role_and_pending_keys_are_recognised() {
    let k = |b: u8| Pubkey::new_from_array([b; 32]);
    let [authority, adl, settler, pause, liquidation, attester] = [1u8, 2, 4, 6, 7, 8].map(k);
    let mut c = config_with(settler, pause);
    c.liquidation_authority = liquidation;
    c.compliance_attester = attester;
    let fresh = k(99);
    for key in [authority, adl, settler, pause, liquidation, attester] {
        assert!(c.is_role_or_pending_key(&key, &authority, &adl), "{key}");
    }
    assert!(!c.is_role_or_pending_key(&fresh, &authority, &adl));
    // Each pending proposal, one at a time.
    for (i, role) in [
        Role::Settler,
        Role::Pause,
        Role::Adl,
        Role::Liquidation,
        Role::ComplianceAttester,
    ]
    .into_iter()
    .enumerate()
    {
        let pending = k(20 + i as u8);
        assert!(!c.is_role_or_pending_key(&pending, &authority, &adl));
        c.set_pending_role(role, pending, authority);
        assert!(c.is_role_or_pending_key(&pending, &authority, &adl), "{role:?}");
    }
    let successor = k(30);
    assert!(!c.is_role_or_pending_key(&successor, &authority, &adl));
    c.pending_authority = successor;
    assert!(c.is_role_or_pending_key(&successor, &authority, &adl));
    // The fee wallet is not a role key.
    c.fee_wallet = k(40);
    assert!(!c.is_role_or_pending_key(&k(40), &authority, &adl));
    // Unset roles: the default key is never reported, real keys still are.
    let none = Pubkey::default();
    let unset = config_with(settler, none);
    assert!(!unset.is_role_or_pending_key(&none, &authority, &none));
    assert!(unset.is_role_or_pending_key(&settler, &authority, &none));
    assert!(!unset.is_role_or_pending_key(&fresh, &authority, &none));
}

/// The loan-health counter moves by one on a change in or out of the
/// counted set, never below 0.
#[test]
fn track_unthresholded_moves_by_one_and_never_below_zero() {
    let zeros = vec![0u8; ProtocolConfig::LEN];
    let mut c = ProtocolConfig::try_deserialize_unchecked(&mut zeros.as_slice()).unwrap();
    c.track_unthresholded(false, false).unwrap();
    assert_eq!(c.unthresholded_assets, 0);
    c.track_unthresholded(false, true).unwrap();
    c.track_unthresholded(false, true).unwrap();
    assert_eq!(c.unthresholded_assets, 2);
    c.track_unthresholded(true, true).unwrap();
    assert_eq!(c.unthresholded_assets, 2);
    c.track_unthresholded(true, false).unwrap();
    c.track_unthresholded(true, false).unwrap();
    assert_eq!(c.unthresholded_assets, 0);
    assert_eq!(
        c.track_unthresholded(true, false).unwrap_err(),
        crate::errors::VegaError::MathOverflow.into()
    );
    c.unthresholded_assets = u16::MAX;
    assert_eq!(
        c.track_unthresholded(false, true).unwrap_err(),
        crate::errors::VegaError::MathOverflow.into()
    );
}
