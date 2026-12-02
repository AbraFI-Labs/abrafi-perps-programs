use crate::{
    instructions::copy::{copy_config::*, copy_mandate::*},
    state::copy::*,
    state::ProtocolConfig,
};
use anchor_lang::prelude::*;

const NOW: i64 = 1_800_000_000;
const DOMAIN: u8 = 3;
const SLOT: u64 = 4_242;

fn owner() -> Pubkey {
    Pubkey::new_from_array([0xAA; 32])
}

fn args(version: u32) -> CopyMandateArgs {
    let mut markets = [0; 32];
    markets[0] = 0b101;
    CopyMandateArgs {
        owner_index: 0,
        leader: Pubkey::new_from_array([0xBB; 32]),
        leader_index: 0,
        accounting_version: DOMAIN,
        version,
        mode: CopyMode::Copy,
        markets,
        entry_tolerance_bps: 50,
        exit_tolerance_bps: 100,
        budget: 4_000_000_000,
        max_position_notional: 20_000_000_000,
        expiry_ts: NOW + 86_400,
        termination: CopyTermination::Keep,
        strategy_version: 1,
    }
}

fn stored(a: &CopyMandateArgs) -> CopyMandate {
    CopyMandate {
        vega_state: Pubkey::new_from_array([1; 32]),
        accounting_version: a.accounting_version,
        owner: owner(),
        owner_index: a.owner_index,
        trader_account: Pubkey::new_from_array([2; 32]),
        leader: a.leader,
        leader_index: a.leader_index,
        leader_trader_account: Pubkey::new_from_array([3; 32]),
        version: a.version,
        mode: a.mode,
        markets: a.markets,
        entry_tolerance_bps: a.entry_tolerance_bps,
        exit_tolerance_bps: a.exit_tolerance_bps,
        budget: a.budget,
        max_position_notional: a.max_position_notional,
        expiry_ts: a.expiry_ts,
        revoked_at_slot: 0,
        bump: 255,
        cumulative_pnl: 0,
        activation_version: 1,
        last_sequence: 0,
        open_notional: 0,
        turnover_window_start: 0,
        turnover_used: 0,
        skipped_count: 0,
        last_skipped_sequence: 0,
        termination: a.termination,
        strategy_version: a.strategy_version,
        activated_slot: 0,
        reserved: [0; COPY_MANDATE_RESERVED],
    }
}

fn code(result: Result<()>) -> u32 {
    match result.expect_err("must reject") {
        anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
        other => panic!("unexpected error: {other:?}"),
    }
}

fn create(a: &CopyMandateArgs) -> Result<()> {
    check_terms(&owner(), a, DOMAIN, None, NOW)
}

fn replace(previous: &CopyMandate, a: &CopyMandateArgs) -> Result<()> {
    check_terms(&owner(), a, DOMAIN, Some(previous), NOW)
}

#[test]
fn layout_len_matches_serialized_size() {
    let m = stored(&args(1));
    assert_eq!(m.try_to_vec().unwrap().len() + 8, CopyMandate::LEN);
}

#[test]
fn create_accepts_version_one_on_the_live_domain() {
    create(&args(1)).unwrap();
}

#[test]
fn create_rejects_a_wrong_domain() {
    for domain in [0, 1, 2, 4] {
        let a = CopyMandateArgs {
            accounting_version: domain,
            ..args(1)
        };
        assert_eq!(code(create(&a)), 9001, "domain {domain}");
    }
}

#[test]
fn create_rejects_any_version_but_one() {
    for version in [0, 2, u32::MAX] {
        assert_eq!(code(create(&args(version))), 9002, "version {version}");
    }
}

#[test]
fn any_existing_indices_are_accepted() {
    for (owner_index, leader_index) in [(0, 0), (1, 0), (0, 3), (9, 19), (u16::MAX, u16::MAX)] {
        create(&CopyMandateArgs {
            owner_index,
            leader_index,
            ..args(1)
        })
        .unwrap_or_else(|e| panic!("{owner_index}/{leader_index}: {e:?}"));
    }
}

#[test]
fn self_copy_compares_wallets() {
    // The same wallet is refused whichever of its accounts follows or leads.
    for (owner_index, leader_index) in [(0, 0), (1, 0), (0, 1), (2, 5)] {
        assert_eq!(
            code(create(&CopyMandateArgs {
                leader: owner(),
                owner_index,
                leader_index,
                ..args(1)
            })),
            9004,
            "{owner_index}/{leader_index}"
        );
    }
}

#[test]
fn terms_must_be_bounded() {
    assert_eq!(
        code(create(&CopyMandateArgs {
            markets: [0; 32],
            ..args(1)
        })),
        9005
    );
    assert_eq!(
        code(create(&CopyMandateArgs {
            entry_tolerance_bps: 10_001,
            ..args(1)
        })),
        9006
    );
    assert_eq!(
        code(create(&CopyMandateArgs {
            exit_tolerance_bps: 10_001,
            ..args(1)
        })),
        9006
    );
    create(&CopyMandateArgs {
        entry_tolerance_bps: 10_000,
        exit_tolerance_bps: 10_000,
        ..args(1)
    })
    .unwrap();
    assert_eq!(
        code(create(&CopyMandateArgs {
            budget: 0,
            ..args(1)
        })),
        9007
    );
    assert_eq!(
        code(create(&CopyMandateArgs {
            max_position_notional: 0,
            ..args(1)
        })),
        9007
    );
    assert_eq!(
        code(create(&CopyMandateArgs {
            expiry_ts: NOW,
            ..args(1)
        })),
        9008
    );
    assert_eq!(
        code(create(&CopyMandateArgs {
            expiry_ts: NOW - 1,
            ..args(1)
        })),
        9008
    );
}

#[test]
fn replace_takes_exactly_the_next_version() {
    let first = stored(&args(1));
    replace(&first, &args(2)).unwrap();
    for version in [1, 3] {
        assert_eq!(
            code(replace(&first, &args(version))),
            9002,
            "version {version}"
        );
    }
    let last = stored(&args(u32::MAX));
    assert_eq!(code(replace(&last, &args(u32::MAX))), 9002);
}

#[test]
fn an_active_mandate_changes_protections_but_keeps_mode_and_budget() {
    let first = stored(&args(1));
    let mut markets = [0; 32];
    markets[3] = 1;
    replace(
        &first,
        &CopyMandateArgs {
            markets,
            entry_tolerance_bps: 25,
            exit_tolerance_bps: 30,
            max_position_notional: 1,
            expiry_ts: NOW + 1,
            ..args(2)
        },
    )
    .unwrap();
    assert_eq!(
        code(replace(
            &first,
            &CopyMandateArgs {
                mode: CopyMode::Fade,
                ..args(2)
            }
        )),
        9009
    );
    assert_eq!(
        code(replace(
            &first,
            &CopyMandateArgs {
                budget: 1,
                ..args(2)
            }
        )),
        9009
    );
}

#[test]
fn a_revoked_or_expired_mandate_restarts_with_new_mode_and_budget() {
    let restart = CopyMandateArgs {
        mode: CopyMode::Fade,
        budget: 1,
        ..args(2)
    };
    let revoked = CopyMandate {
        revoked_at_slot: 7,
        ..stored(&args(1))
    };
    replace(&revoked, &restart).unwrap();
    let expired = CopyMandate {
        expiry_ts: NOW,
        ..stored(&args(1))
    };
    replace(&expired, &restart).unwrap();
}

#[test]
fn is_active_until_expiry_or_revocation() {
    let m = stored(&args(1));
    assert!(m.is_active(NOW));
    assert!(!m.is_active(m.expiry_ts));
    assert!(!CopyMandate {
        revoked_at_slot: 1,
        ..stored(&args(1))
    }
    .is_active(NOW));
}

/// A mandate is data, not a key: no withdrawal, transfer, mint, stake or vault
/// deposit context may take one. The settlement path that checks mandates
/// must be added here explicitly: `follower.rs` loads one mandate per
/// follower group for the copy chunk (`settle_copy_chunk.rs`), and no copy
/// instruction moves a token. `copy_config.rs` may name a mandate
/// only in the exact `exceeds_ceilings` signature, which reads its terms.
#[test]
fn only_the_mandate_instructions_accept_a_copy_mandate_account() {
    const VERDICT: &str = "pub(crate) fn exceeds_ceilings(
    config: &CopyConfig,
    mandate: &crate::state::copy::CopyMandate,
) -> bool {";
    let word = |text: &str| {
        text.match_indices("CopyMandate")
            .filter(|(i, m)| {
                let ident = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
                !ident(text[..*i].chars().next_back()) && !ident(text[i + m.len()..].chars().next())
            })
            .count()
    };
    let mut dirs = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
    let (mut scanned, mut users) = (0, Vec::new());
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                dirs.push(path);
            } else if name.ends_with(".rs")
                && !name.ends_with("_tests.rs")
                && !(name == "tests.rs" && path.to_string_lossy().contains("instructions/copy/"))
                && name != "copy_mandate.rs"
                && !path.ends_with("instructions/copy/follower.rs")
                && !path.ends_with("state/copy.rs")
            {
                scanned += 1;
                let mut text = std::fs::read_to_string(&path).unwrap();
                if name == "copy_config.rs" {
                    assert_eq!(text.matches(VERDICT).count(), 1, "exact verdict signature");
                    text = text.replacen(VERDICT, "", 1);
                }
                if word(&text) > 0 {
                    users.push(path.display().to_string());
                }
            }
        }
    }
    // The tree holds about 150 non-test source files after the legacy
    // removal; the floor only proves the walk reached the whole crate.
    assert!(scanned > 100, "scanned only {scanned} source files");
    assert!(
        users.is_empty(),
        "CopyMandate used outside copy_mandate.rs: {users:?}"
    );
    let follower = include_str!("../../instructions/copy/follower.rs");
    assert_eq!(
        follower.matches("Account<'info, CopyMandate>>").count(),
        1,
        "one mandate per follower"
    );
    let chunk = include_str!("../../instructions/copy/settle_copy_chunk.rs");
    let open = include_str!("../../instructions/copy/copy_slice.rs");
    let strategy_fill = include_str!("../../instructions/copy/settle_strategy_fill.rs");
    for source in [chunk, open, strategy_fill] {
        assert!(!source.contains("Account<'info, CopyMandate>>"));
    }
    for source in [chunk, open, strategy_fill, follower] {
        for token_path in ["token::", "token_interface", "spl::", "transfer_checked"] {
            assert!(
                !source.contains(token_path),
                "the copy path moves no token: {token_path}"
            );
        }
    }
    // state/copy.rs only declares the account; it must not grow an instruction context.
    assert!(!include_str!("../../state/copy.rs").contains("'info"));
    assert!(!include_str!("../../instructions/copy/copy_config.rs")
        .contains("Account<'info, CopyMandate>"));
    let source = include_str!("../../instructions/copy/copy_mandate.rs");
    // Create and replace take the mandate and, when rebinding, the account's
    // bound mandate; revoke and release take one mandate each.
    assert_eq!(source.matches("Account<'info, CopyMandate>>").count(), 6);
    for (context, count) in [
        ("pub struct CreateCopyMandate<'info>", 2),
        ("pub struct ReplaceCopyMandate<'info>", 2),
        ("pub struct RevokeCopyMandate<'info>", 1),
        ("pub struct ReleaseFollowerAccount<'info>", 1),
    ] {
        let body = &source[source.find(context).unwrap()..];
        let body = &body[..body.find("\n}\n").unwrap()];
        assert_eq!(
            body.matches("Account<'info, CopyMandate>>").count(),
            count,
            "{context}"
        );
    }
}

// ── Revocation ──

/// Revokes with the version the owner sees.
fn revoke_now(m: &mut CopyMandate, slot: u64) -> Result<()> {
    let version = m.version;
    revoke(m, version, slot)
}

#[test]
fn a_revoke_naming_another_version_is_refused_unchanged() {
    let mut m = stored(&args(3));
    let before = m.try_to_vec().unwrap();
    for stale in [0, 2, 4, u32::MAX] {
        assert_eq!(code(revoke(&mut m, stale, 7)), 9012, "expected {stale}");
        assert_eq!(m.try_to_vec().unwrap(), before);
    }
    revoke(&mut m, 3, 7).unwrap();
    assert_eq!((m.version, m.revoked_at_slot), (4, 7));
    // Already revoked wins over a version mismatch.
    assert_eq!(code(revoke(&mut m, 3, 8)), 9010);
}

#[test]
fn revoke_stops_the_mandate_and_advances_the_version() {
    let mut m = stored(&args(3));
    revoke_now(&mut m, 42).unwrap();
    assert_eq!((m.version, m.revoked_at_slot), (4, 42));
    assert!(!m.is_active(NOW));
    // Nothing else changes: stop-and-keep touches no term.
    let untouched = CopyMandate {
        version: 4,
        revoked_at_slot: 42,
        ..stored(&args(3))
    };
    assert_eq!(m.try_to_vec().unwrap(), untouched.try_to_vec().unwrap());
}

#[test]
fn a_second_revoke_is_refused_and_changes_nothing() {
    let mut m = stored(&args(1));
    revoke_now(&mut m, 10).unwrap();
    let before = m.try_to_vec().unwrap();
    assert_eq!(code(revoke_now(&mut m, 11)), 9010);
    assert_eq!(m.try_to_vec().unwrap(), before);
}

#[test]
fn revoke_at_slot_zero_still_records_a_revocation() {
    let mut m = stored(&args(1));
    revoke_now(&mut m, 0).unwrap();
    assert_eq!(m.revoked_at_slot, 1);
    assert_eq!(code(revoke_now(&mut m, 0)), 9010);
}

#[test]
fn an_expired_mandate_can_still_be_revoked() {
    let mut m = CopyMandate {
        expiry_ts: NOW - 1,
        ..stored(&args(1))
    };
    revoke_now(&mut m, 5).unwrap();
    assert_eq!((m.version, m.revoked_at_slot), (2, 5));
}

#[test]
fn revoke_at_the_last_version_is_refused_unchanged() {
    let mut m = stored(&args(u32::MAX));
    let before = m.try_to_vec().unwrap();
    assert_eq!(code(revoke_now(&mut m, 5)), 9002);
    assert_eq!(m.try_to_vec().unwrap(), before);
}

#[test]
fn a_replacement_signed_before_the_revoke_cannot_land_after_it() {
    let mut m = stored(&args(1));
    revoke_now(&mut m, 9).unwrap();
    // Signed against version 1, so it names version 2: the revocation took it.
    assert_eq!(code(replace(&m, &args(2))), 9002);
    // The restart takes the version after the revocation, and may change mode
    // and budget because the mandate is stopped.
    let restart = CopyMandateArgs {
        mode: CopyMode::Fade,
        budget: 1,
        ..args(3)
    };
    replace(&m, &restart).unwrap();
    m.cumulative_pnl = -7_000;
    m.replace_terms(&restart, DOMAIN, NOW, SLOT);
    assert_eq!(
        (m.version, m.revoked_at_slot, m.mode, m.budget),
        (3, 0, CopyMode::Fade, 1)
    );
    assert_eq!(
        (m.activation_version, m.cumulative_pnl),
        (3, 0),
        "a restart is a new subscription"
    );
    assert!(m.is_active(NOW));
}

// ── Copy ceilings ──

fn ceilings() -> CopyCeilings {
    CopyCeilings::default()
}

fn terms_code(c: &CopyCeilings, entry: u16, exit: u16, notional: u64) -> Option<u32> {
    match check_ceiling_terms(c, entry, exit, notional) {
        Ok(()) => None,
        Err(anchor_lang::error::Error::AnchorError(e)) => Some(e.error_code_number),
        Err(other) => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn every_ceiling_off_accepts_any_terms() {
    let c = ceilings();
    assert_eq!(
        c,
        CopyCeilings {
            max_entry_tolerance_bps: 0,
            max_exit_tolerance_bps: 0,
            max_signal_age_ms: 0,
            max_order_notional: 0,
            max_market_exposure: 0,
            max_total_exposure: 0,
            turnover_limit: 0,
            turnover_window_secs: 0,
            max_followers_per_slice: 0,
            max_bbo_spread_bps: 0,
            max_slice_band_bps: 0,
            slice_lifetime_slots: 0,
        }
    );
    assert_eq!(terms_code(&c, 10_000, 10_000, u64::MAX), None);
    assert_eq!(terms_code(&c, 0, 0, 1), None);
}

#[test]
fn entry_tolerance_ceiling_at_boundary() {
    let c = CopyCeilings {
        max_entry_tolerance_bps: 50,
        ..ceilings()
    };
    assert_eq!(terms_code(&c, 49, 10_000, u64::MAX), None);
    assert_eq!(terms_code(&c, 50, 10_000, u64::MAX), None);
    assert_eq!(terms_code(&c, 51, 0, 1), Some(9011));
}

#[test]
fn exit_tolerance_ceiling_at_boundary() {
    let c = CopyCeilings {
        max_exit_tolerance_bps: 75,
        ..ceilings()
    };
    assert_eq!(terms_code(&c, 10_000, 74, u64::MAX), None);
    assert_eq!(terms_code(&c, 10_000, 75, u64::MAX), None);
    assert_eq!(terms_code(&c, 0, 76, 1), Some(9011));
}

#[test]
fn market_and_total_exposure_ceilings_bound_the_position_limit() {
    for c in [
        CopyCeilings {
            max_market_exposure: 1_000,
            ..ceilings()
        },
        CopyCeilings {
            max_total_exposure: 1_000,
            ..ceilings()
        },
        CopyCeilings {
            max_market_exposure: 1_000,
            max_total_exposure: 5_000,
            ..ceilings()
        },
        CopyCeilings {
            max_market_exposure: 5_000,
            max_total_exposure: 1_000,
            ..ceilings()
        },
    ] {
        assert_eq!(terms_code(&c, 10_000, 10_000, 999), None, "{c:?}");
        assert_eq!(terms_code(&c, 10_000, 10_000, 1_000), None, "{c:?}");
        assert_eq!(terms_code(&c, 0, 0, 1_001), Some(9011), "{c:?}");
    }
    let top = CopyCeilings {
        max_market_exposure: u64::MAX,
        max_total_exposure: u64::MAX,
        ..ceilings()
    };
    assert_eq!(terms_code(&top, 0, 0, u64::MAX), None);
}

#[test]
fn fill_time_ceilings_do_not_bound_mandate_terms() {
    let c = CopyCeilings {
        max_signal_age_ms: 1,
        max_order_notional: 1,
        turnover_limit: 1,
        turnover_window_secs: 1,
        max_followers_per_slice: 1,
        ..ceilings()
    };
    assert_eq!(terms_code(&c, 10_000, 10_000, u64::MAX), None);
}

fn config(c: CopyCeilings) -> CopyConfig {
    CopyConfig {
        version: COPY_CONFIG_VERSION,
        vega_state: Pubkey::new_from_array([1; 32]),
        bump: 254,
        ceilings: c,
        reserved: [0; COPY_CONFIG_RESERVED],
    }
}

#[test]
fn create_and_replace_terms_above_a_ceiling_are_refused() {
    let a = args(1);
    let tight = config(CopyCeilings {
        max_entry_tolerance_bps: a.entry_tolerance_bps - 1,
        ..ceilings()
    });
    assert_eq!(code(check_args(&tight, &a)), 9011);
    let at = config(CopyCeilings {
        max_entry_tolerance_bps: a.entry_tolerance_bps,
        max_exit_tolerance_bps: a.exit_tolerance_bps,
        max_market_exposure: a.max_position_notional,
        max_total_exposure: a.max_position_notional,
        ..ceilings()
    });
    check_args(&at, &a).unwrap();
    let r = CopyMandateArgs {
        max_position_notional: a.max_position_notional + 1,
        ..args(2)
    };
    assert_eq!(code(check_args(&at, &r)), 9011);
}

#[test]
fn a_ceiling_lowered_after_create_binds_the_stored_mandate() {
    let m = stored(&args(1));
    let open = config(ceilings());
    assert!(!exceeds_ceilings(&open, &m));
    let at = config(CopyCeilings {
        max_market_exposure: m.max_position_notional,
        ..ceilings()
    });
    assert!(!exceeds_ceilings(&at, &m));
    // A verdict, not an error: the slice skips this follower and goes on.
    let lowered = config(CopyCeilings {
        max_market_exposure: m.max_position_notional - 1,
        ..ceilings()
    });
    assert!(exceeds_ceilings(&lowered, &m));
    let lowered = config(CopyCeilings {
        max_exit_tolerance_bps: m.exit_tolerance_bps - 1,
        ..ceilings()
    });
    assert!(exceeds_ceilings(&lowered, &m));
    let lowered = config(CopyCeilings {
        max_total_exposure: m.max_position_notional - 1,
        ..ceilings()
    });
    assert!(exceeds_ceilings(&lowered, &m));
}

#[test]
fn ceiling_settings_are_validated() {
    validate_ceilings(&ceilings()).unwrap();
    validate_ceilings(&CopyCeilings {
        max_entry_tolerance_bps: 10_000,
        max_exit_tolerance_bps: 10_000,
        ..ceilings()
    })
    .unwrap();
    assert_eq!(
        code(validate_ceilings(&CopyCeilings {
            max_entry_tolerance_bps: 10_001,
            ..ceilings()
        })),
        9500
    );
    assert_eq!(
        code(validate_ceilings(&CopyCeilings {
            max_exit_tolerance_bps: 10_001,
            ..ceilings()
        })),
        9500
    );
    assert_eq!(
        code(validate_ceilings(&CopyCeilings {
            turnover_limit: 1,
            ..ceilings()
        })),
        9500
    );
    assert_eq!(
        code(validate_ceilings(&CopyCeilings {
            turnover_window_secs: 1,
            ..ceilings()
        })),
        9500
    );
    validate_ceilings(&CopyCeilings {
        turnover_limit: 1,
        turnover_window_secs: 1,
        ..ceilings()
    })
    .unwrap();
    validate_ceilings(&CopyCeilings {
        max_signal_age_ms: u64::MAX,
        max_order_notional: u64::MAX,
        max_market_exposure: u64::MAX,
        max_total_exposure: u64::MAX,
        turnover_limit: u64::MAX,
        turnover_window_secs: u32::MAX,
        max_followers_per_slice: u16::MAX,
        ..ceilings()
    })
    .unwrap();
}

#[test]
fn set_copy_config_refuses_spread_or_band_above_10000() {
    validate_ceilings(&CopyCeilings {
        max_bbo_spread_bps: 10_000,
        max_slice_band_bps: 10_000,
        slice_lifetime_slots: MAX_SLICE_LIFETIME_SLOTS,
        ..ceilings()
    })
    .unwrap();
    for c in [
        CopyCeilings {
            max_bbo_spread_bps: 10_001,
            ..ceilings()
        },
        CopyCeilings {
            max_slice_band_bps: 10_001,
            ..ceilings()
        },
        CopyCeilings {
            max_bbo_spread_bps: u16::MAX,
            max_slice_band_bps: u16::MAX,
            ..ceilings()
        },
    ] {
        assert_eq!(code(validate_ceilings(&c)), 9500, "{c:?}");
    }
}

#[test]
fn set_copy_config_caps_the_slice_lifetime_at_1500_slots() {
    assert_eq!(MAX_SLICE_LIFETIME_SLOTS, 1_500);
    for ok in [0, 1, 150, 1_500] {
        validate_ceilings(&CopyCeilings {
            slice_lifetime_slots: ok,
            ..ceilings()
        })
        .unwrap();
    }
    for over in [1_501, u32::MAX] {
        assert_eq!(
            code(validate_ceilings(&CopyCeilings {
                slice_lifetime_slots: over,
                ..ceilings()
            })),
            9500,
            "{over}"
        );
    }
}

// ── Layouts and addresses ──

#[test]
fn copy_config_layout() {
    assert_eq!(CopyCeilings::SIZE, ceilings().try_to_vec().unwrap().len());
    let c = config(CopyCeilings {
        max_followers_per_slice: 3,
        ..ceilings()
    });
    assert_eq!(c.try_to_vec().unwrap().len() + 8, CopyConfig::LEN);
    assert_eq!(CopyConfig::LEN, 156);
    assert_eq!(COPY_CONFIG_SEED, b"copy_config");
}

#[test]
fn protocol_config_grows_by_the_copy_pause_byte() {
    let c = ProtocolConfig {
        version: crate::state::PROTOCOL_CONFIG_VERSION,
        settler: Pubkey::new_unique(),
        pending_settler: Pubkey::default(),
        proposer: Pubkey::default(),
        bump: 255,
        collateral_margin: false,
        copy_paused: true,
        pending_authority: Pubkey::default(),
        collateral_recognition: 0,
        reassess_health_bps: 0,
        sale_for_uncovered_loss: true,
        trader_account_cap: crate::state::config::INITIAL_TRADER_ACCOUNT_CAP,
        pause_authority: Pubkey::default(),
        pending_pause: Pubkey::default(),
        pause_proposer: Pubkey::default(),
        pending_adl: Pubkey::default(),
        adl_proposer: Pubkey::default(),
        fee_wallet: Pubkey::default(),
        maintenance_raise_step_bps: 0,
        maintenance_raise_window_secs: 86_400,
        min_restricted_secs: 3_600,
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
    };
    let bytes = c.try_to_vec().unwrap();
    assert_eq!(bytes.len() + 8, ProtocolConfig::LEN);
    // pending_authority (32 bytes) follows the copy pause byte; the four
    // credit-line setting bytes, the two trader-account cap bytes, the three
    // pause keys (96 bytes), the pending ADL key
    // with its proposer, the fee wallet, the maintenance-raise step, window
    // and minimum and the two loan-health counters (109 bytes), then the
    // liquidation key with its rotation (96 bytes), the risk epoch (8), the
    // cap peak (2) and the compliance attester with its rotation (96) follow it.
    assert_eq!(
        bytes[bytes.len() - 446],
        1,
        "copy_paused precedes pending_authority"
    );
}

fn strategy_fill() -> StrategyFill {
    StrategyFill {
        version: STRATEGY_FILL_VERSION,
        vega_state: Pubkey::new_unique(),
        leader_trader_account: Pubkey::new_unique(),
        leader_order_digest: [9; 32],
        perp_market: Pubkey::new_unique(),
        market_index: u16::MAX,
        side: crate::instructions::settlement::auth::order::SIDE_SELL,
        order_total: u64::MAX,
        cumulative_filled: u64::MAX,
        copied_through: u64::MAX,
        run_position_before: i128::MIN,
        run_equity_before: i128::MAX,
        run_notional: u128::MAX,
        run_first_ts: i64::MIN,
        run_first_slot: u64::MAX,
        fill_count: u32::MAX,
        maker_filled: u64::MAX,
        taker_filled: u64::MAX,
        first_slot: 1,
        last_slot: u64::MAX,
        status: StrategyFillStatus::Expired,
        bump: 255,
        run_blocked_quantity: u64::MAX,
        unrecorded_quantity: u64::MAX,
        first_prior_filled: u64::MAX,
        run_exit_held_quantity: u64::MAX,
        reserved: [0; STRATEGY_FILL_RESERVED],
        run_ordinal: 0,
    }
}

#[test]
fn strategy_fill_layout_and_address() {
    let f = strategy_fill();
    assert_eq!(f.try_to_vec().unwrap().len() + 8, StrategyFill::LEN);
    assert_eq!(StrategyFill::LEN, 310);
    assert_eq!(STRATEGY_FILL_SEED, b"strategy_fill");
    let (leader, digest) = (Pubkey::new_unique(), [7u8; 32]);
    let expected =
        Pubkey::find_program_address(&[b"strategy_fill", leader.as_ref(), &digest], &crate::ID);
    assert_eq!(StrategyFill::find_address(&leader, &digest), expected);
    assert_ne!(
        StrategyFill::find_address(&leader, &[8; 32]).0,
        expected.0,
        "one record per order"
    );
    assert_ne!(
        StrategyFill::find_address(&Pubkey::new_unique(), &digest).0,
        expected.0,
        "one record per leader"
    );
    // The status tag is the variant index (append-only).
    for (status, tag) in [
        (StrategyFillStatus::Open, 0u8),
        (StrategyFillStatus::Filled, 1),
        (StrategyFillStatus::Cancelled, 2),
        (StrategyFillStatus::Expired, 3),
    ] {
        assert_eq!(status.try_to_vec().unwrap(), vec![tag]);
    }
}

#[test]
fn copy_position_layout_address_and_pnl() {
    let p = CopyPosition {
        version: COPY_POSITION_VERSION,
        mandate: Pubkey::new_unique(),
        trader_account: Pubkey::new_unique(),
        market_index: 7,
        attributed_quantity: -5,
        realized_pnl: 100,
        fees: -30,
        funding: -1,
        last_slot: 3,
        bump: 254,
        activation_version: 2,
        open_notional: u64::MAX,
        reserved: [0; COPY_POSITION_RESERVED],
    };
    assert_eq!(p.try_to_vec().unwrap().len() + 8, CopyPosition::LEN);
    assert_eq!(CopyPosition::LEN, 220);
    assert_eq!(COPY_POSITION_SEED, b"copy_position");
    assert_eq!(p.cumulative_pnl(2), Some(69));
    assert_eq!(
        CopyPosition {
            realized_pnl: i128::MAX,
            fees: 1,
            ..p
        }
        .cumulative_pnl(2),
        None
    );
    // A record from another activation is informational history: it counts 0.
    assert_eq!(p.cumulative_pnl(1), Some(0));
    assert_eq!(p.cumulative_pnl(3), Some(0));
    assert_eq!(
        CopyPosition {
            realized_pnl: i128::MAX,
            fees: 1,
            ..p
        }
        .cumulative_pnl(3),
        Some(0)
    );
    let mandate = Pubkey::new_unique();
    let expected = Pubkey::find_program_address(
        &[b"copy_position", mandate.as_ref(), &7u16.to_le_bytes()],
        &crate::ID,
    );
    assert_eq!(CopyPosition::find_address(&mandate, 7), expected);
    assert_ne!(
        CopyPosition::find_address(&mandate, 8).0,
        expected.0,
        "one per market"
    );
    assert_ne!(
        CopyPosition::find_address(&Pubkey::new_unique(), 7).0,
        expected.0,
        "one per mandate"
    );
    // The market index is little-endian, as in the mandate seeds.
    let be = Pubkey::find_program_address(
        &[b"copy_position", mandate.as_ref(), &7u16.to_be_bytes()],
        &crate::ID,
    );
    assert_ne!(be.0, expected.0);
}

// ── Subscription P&L and activation ──

#[test]
fn mandate_layout_keeps_its_length_and_new_fields_sit_in_the_old_reserved_bytes() {
    assert_eq!(
        CopyMandate::LEN,
        375,
        "LEN unchanged by carving the reserved bytes"
    );
    assert_eq!(COPY_MANDATE_RESERVED, 51);
    // An account written before the carve had zeros from offset 247 to the end;
    // read now, that is P&L 0, activation version 0, no slice progress, `Keep`
    // and strategy version 0.
    let m = CopyMandate {
        cumulative_pnl: 0,
        activation_version: 0,
        strategy_version: 0,
        ..stored(&args(1))
    };
    let bytes = m.try_to_vec().unwrap();
    assert!(bytes[247 - 8..].iter().all(|b| *b == 0));
    let m = CopyMandate {
        cumulative_pnl: -1,
        activation_version: 0x0102_0304,
        last_sequence: 0x1111_2222_3333_4444,
        open_notional: 0x5555_6666_7777_8888,
        turnover_window_start: -2,
        turnover_used: 0x0909_0909_0909_0909,
        skipped_count: 0x0a0b_0c0d,
        last_skipped_sequence: 0x0e0e_0e0e_0e0e_0e0e,
        termination: CopyTermination::Close,
        strategy_version: 0x0f0f_1010,
        activated_slot: 0x1212_1313_1414_1515,
        ..stored(&args(1))
    };
    let bytes = m.try_to_vec().unwrap();
    assert_eq!(&bytes[247 - 8..247 - 8 + 16], &(-1i128).to_le_bytes());
    assert_eq!(&bytes[263 - 8..267 - 8], &0x0102_0304u32.to_le_bytes());
    // The slice's progress fields, in the order they were carved.
    assert_eq!(
        &bytes[267 - 8..275 - 8],
        &0x1111_2222_3333_4444u64.to_le_bytes()
    );
    assert_eq!(
        &bytes[275 - 8..283 - 8],
        &0x5555_6666_7777_8888u64.to_le_bytes()
    );
    assert_eq!(&bytes[283 - 8..291 - 8], &(-2i64).to_le_bytes());
    assert_eq!(
        &bytes[291 - 8..299 - 8],
        &0x0909_0909_0909_0909u64.to_le_bytes()
    );
    assert_eq!(&bytes[299 - 8..303 - 8], &0x0a0b_0c0du32.to_le_bytes());
    assert_eq!(
        &bytes[303 - 8..311 - 8],
        &0x0e0e_0e0e_0e0e_0e0eu64.to_le_bytes()
    );
    // The follower's termination choice and the strategy eligibility version.
    assert_eq!(bytes[311 - 8], 1, "Close");
    assert_eq!(&bytes[312 - 8..316 - 8], &0x0f0f_1010u32.to_le_bytes());
    // The slot the current subscription started at.
    assert_eq!(
        &bytes[316 - 8..324 - 8],
        &0x1212_1313_1414_1515u64.to_le_bytes()
    );
    assert!(bytes[324 - 8..].iter().all(|b| *b == 0));
    assert_eq!(bytes.len() + 8, CopyMandate::LEN);
}

#[test]
fn activation_clears_the_copied_exposure_but_keeps_the_cursor_and_turnover() {
    let mut m = CopyMandate {
        cumulative_pnl: -5,
        last_sequence: 9,
        open_notional: 1_000,
        turnover_window_start: 77,
        turnover_used: 400,
        ..stored(&args(1))
    };
    m.activate(3, SLOT);
    assert_eq!(
        (
            m.cumulative_pnl,
            m.activation_version,
            m.open_notional,
            m.activated_slot
        ),
        (0, 3, 0, SLOT)
    );
    assert_eq!(
        (m.last_sequence, m.turnover_window_start, m.turnover_used),
        (9, 77, 400)
    );
}

/// Entries copy only leader runs that start after the subscription does:
/// the slot is set when a mandate is created and when it restarts, and a
/// replacement that does not restart keeps it.
#[test]
fn activated_slot_is_set_on_create_and_on_restart_and_kept_on_plain_replace() {
    let m = created(&args(1));
    assert_eq!(m.activated_slot, SLOT);
    // An edit of an active mandate keeps the subscription and its slot.
    let mut edited = m.clone();
    edited.replace_terms(
        &CopyMandateArgs {
            entry_tolerance_bps: 10,
            ..args(2)
        },
        DOMAIN,
        NOW,
        SLOT + 50,
    );
    assert_eq!(
        (edited.activation_version, edited.activated_slot),
        (1, SLOT)
    );
    // A revoked mandate restarts on replacement: a new subscription slot.
    let mut revoked = CopyMandate {
        revoked_at_slot: 7,
        ..m.clone()
    };
    revoked.replace_terms(&args(3), DOMAIN, NOW, SLOT + 90);
    assert_eq!(
        (revoked.activation_version, revoked.activated_slot),
        (3, SLOT + 90)
    );
}

#[test]
fn a_mandate_grants_exactly_the_markets_whose_bits_are_set() {
    let mut markets = [0u8; 32];
    markets[0] = 0b0000_0101; // markets 0 and 2
    markets[31] = 0b1000_0000; // market 255
    let m = CopyMandate {
        markets,
        ..stored(&args(1))
    };
    for (index, allowed) in [
        (0u16, true),
        (1, false),
        (2, true),
        (8, false),
        (254, false),
        (255, true),
        (256, false),
        (u16::MAX, false),
    ] {
        assert_eq!(m.allows_market(index), allowed, "market {index}");
    }
}

#[test]
fn copy_leader_layout_and_address() {
    let c = CopyLeader {
        version: COPY_LEADER_VERSION,
        vega_state: Pubkey::new_unique(),
        leader_trader_account: Pubkey::new_unique(),
        last_sequence: u64::MAX,
        bump: 255,
        reserved: [0; COPY_LEADER_RESERVED],
    };
    assert_eq!(c.try_to_vec().unwrap().len() + 8, CopyLeader::LEN);
    assert_eq!(CopyLeader::LEN, 114);
    assert_eq!(COPY_LEADER_SEED, b"copy_leader");
    let leader = Pubkey::new_unique();
    let expected = Pubkey::find_program_address(&[b"copy_leader", leader.as_ref()], &crate::ID);
    assert_eq!(CopyLeader::find_address(&leader), expected);
    assert_ne!(
        CopyLeader::find_address(&Pubkey::new_unique()).0,
        expected.0,
        "one per leader"
    );
}

#[test]
fn strategy_fill_and_copy_position_place_the_run_fields() {
    assert_eq!(STRATEGY_FILL_RESERVED, 4);
    assert_eq!(COPY_POSITION_RESERVED, 60);
    // `run_exit_held_quantity` is the last field before the reserved bytes,
    // which stay zero; the run's ordinal follows them.
    let f = StrategyFill {
        run_exit_held_quantity: 0xa5,
        run_ordinal: 0xb6,
        ..strategy_fill()
    };
    let bytes = f.try_to_vec().unwrap();
    let at = StrategyFill::LEN - 8 - 8 - STRATEGY_FILL_RESERVED - 8;
    assert_eq!(bytes[at..at + 8], 0xa5u64.to_le_bytes());
    let reserved = at + 8..at + 8 + STRATEGY_FILL_RESERVED;
    assert!(bytes[reserved.clone()].iter().all(|b| *b == 0));
    assert_eq!(bytes[reserved.end..], 0xb6u64.to_le_bytes());
}

/// The mandate as `create_copy_mandate` leaves it: terms, then activation.
fn created(a: &CopyMandateArgs) -> CopyMandate {
    let mut m = CopyMandate {
        cumulative_pnl: 0,
        activation_version: 0,
        ..stored(a)
    };
    m.set_terms(a, DOMAIN);
    m.activate(a.version, SLOT);
    m
}

#[test]
fn create_starts_the_subscription_at_version_one_with_no_pnl() {
    let m = created(&args(1));
    assert_eq!(
        (m.cumulative_pnl, m.activation_version, m.version),
        (0, 1, 1)
    );
}

#[test]
fn replace_while_active_keeps_pnl_and_activation() {
    let mut m = created(&args(1));
    m.cumulative_pnl = -7_000;
    m.replace_terms(
        &CopyMandateArgs {
            entry_tolerance_bps: 10,
            ..args(2)
        },
        DOMAIN,
        NOW,
        SLOT,
    );
    assert_eq!((m.version, m.entry_tolerance_bps), (2, 10));
    assert_eq!((m.cumulative_pnl, m.activation_version), (-7_000, 1));
}

#[test]
fn renewing_an_expired_mandate_on_the_same_mode_and_budget_restarts() {
    let mut m = created(&args(1));
    m.cumulative_pnl = 5;
    m.expiry_ts = NOW - 1;
    m.replace_terms(
        &CopyMandateArgs {
            entry_tolerance_bps: 1,
            ..args(2)
        },
        DOMAIN,
        NOW,
        SLOT,
    );
    assert_eq!(
        (m.cumulative_pnl, m.activation_version, m.version),
        (0, 2, 2)
    );
}

/// A renewal after expiry starts a new subscription at its own slot, on the
/// same mode and budget as on a new budget (or mode), so a run that began
/// while the mandate was expired is before it. An edit that keeps the
/// mandate expired keeps the subscription.
#[test]
fn renewing_after_expiry_always_starts_at_the_renewal_slot() {
    let mut m = created(&args(1));
    m.expiry_ts = NOW - 1;
    let mut same = m.clone();
    same.replace_terms(&args(2), DOMAIN, NOW, SLOT + 77);
    assert!(same.is_active(NOW), "renewed");
    assert_eq!(
        (same.activation_version, same.activated_slot),
        (2, SLOT + 77)
    );
    let mut edited = m.clone();
    edited.cumulative_pnl = 5;
    edited.replace_terms(
        &CopyMandateArgs {
            expiry_ts: NOW - 1,
            exit_tolerance_bps: 1,
            ..args(2)
        },
        DOMAIN,
        NOW,
        SLOT + 77,
    );
    assert!(!edited.is_active(NOW), "still expired");
    assert_eq!(
        (
            edited.activation_version,
            edited.activated_slot,
            edited.cumulative_pnl,
            edited.exit_tolerance_bps
        ),
        (1, SLOT, 5, 1)
    );
    let mut budget = m.clone();
    budget.replace_terms(
        &CopyMandateArgs {
            budget: 1,
            ..args(2)
        },
        DOMAIN,
        NOW,
        SLOT + 77,
    );
    assert_eq!(
        (budget.activation_version, budget.activated_slot),
        (2, SLOT + 77)
    );
}

#[test]
fn renewing_an_expired_mandate_with_a_new_mode_or_budget_restarts() {
    for (label, renewal) in [
        (
            "budget",
            CopyMandateArgs {
                budget: 1,
                ..args(2)
            },
        ),
        (
            "mode",
            CopyMandateArgs {
                mode: CopyMode::Fade,
                ..args(2)
            },
        ),
    ] {
        let mut m = created(&args(1));
        m.cumulative_pnl = 5;
        m.expiry_ts = NOW;
        replace(&m, &renewal).unwrap();
        m.replace_terms(&renewal, DOMAIN, NOW, SLOT);
        assert_eq!((m.cumulative_pnl, m.activation_version), (0, 2), "{label}");
    }
    // At the expiry instant the mandate is stopped; one second before, it is
    // active and the change is refused (9009), so no restart is possible.
    let m = CopyMandate {
        expiry_ts: NOW + 1,
        ..created(&args(1))
    };
    assert_eq!(
        code(replace(
            &m,
            &CopyMandateArgs {
                budget: 1,
                ..args(2)
            }
        )),
        9009
    );
}

#[test]
fn restart_after_revoke_resets_pnl_and_starts_a_new_activation() {
    let mut m = created(&args(1));
    m.cumulative_pnl = -7_000;
    revoke_now(&mut m, 9).unwrap();
    assert_eq!(
        (m.version, m.activation_version, m.cumulative_pnl),
        (2, 1, -7_000),
        "revoke alone resets nothing"
    );
    let restart = CopyMandateArgs {
        mode: CopyMode::Fade,
        ..args(3)
    };
    replace(&m, &restart).unwrap();
    m.replace_terms(&restart, DOMAIN, NOW, SLOT);
    assert_eq!(
        (
            m.version,
            m.revoked_at_slot,
            m.activation_version,
            m.cumulative_pnl
        ),
        (3, 0, 3, 0)
    );
}

#[test]
fn a_holding_from_an_earlier_activation_counts_as_none() {
    let mut m = created(&args(1));
    let p = CopyPosition {
        version: COPY_POSITION_VERSION,
        mandate: Pubkey::new_unique(),
        trader_account: Pubkey::new_unique(),
        market_index: 0,
        attributed_quantity: -4_000,
        realized_pnl: 0,
        fees: 0,
        funding: 0,
        last_slot: 0,
        bump: 255,
        activation_version: m.activation_version,
        open_notional: 0,
        reserved: [0; COPY_POSITION_RESERVED],
    };
    assert_eq!(p.attributed_for(m.activation_version), -4_000);
    // An active replacement keeps the attribution.
    m.replace_terms(&args(2), DOMAIN, NOW, SLOT);
    assert_eq!(p.attributed_for(m.activation_version), -4_000);
    // Revoke and restart: the old holding is the follower's own now.
    revoke_now(&mut m, 9).unwrap();
    m.replace_terms(&args(4), DOMAIN, NOW, SLOT);
    assert_eq!(m.activation_version, 4);
    assert_eq!(p.attributed_for(m.activation_version), 0);
    // A record from an unknown (newer) activation is not trusted either.
    assert_eq!(
        CopyPosition {
            activation_version: 5,
            ..p
        }
        .attributed_for(4),
        0
    );
    // An exit sized on a stale record exits nothing.
    let none =
        crate::math::copy::exit_quantity(p.attributed_for(4), crate::math::copy::ExitShare::All, 1)
            .unwrap();
    assert_eq!(none, 0);
}

// ── Leader strategy checks ──

fn strategy(state: StrategyState, held: bool, copy: bool, fade: bool) -> Strategy {
    Strategy {
        version: STRATEGY_VERSION,
        vega_state: Pubkey::new_from_array([1; 32]),
        leader: Pubkey::new_from_array([0xBB; 32]),
        account_index: 0,
        leader_trader_account: Pubkey::new_from_array([3; 32]),
        bump: 254,
        state,
        authority_paused: held,
        copy_allowed: copy,
        fade_allowed: fade,
        eligibility_version: STRATEGY_FIRST_ELIGIBILITY_VERSION,
        published_slot: 10,
        updated_slot: 10,
        reserved: [0; STRATEGY_RESERVED],
        runs: Default::default(),
    }
}

fn live() -> Strategy {
    strategy(StrategyState::Live, false, true, true)
}

#[test]
fn a_new_subscription_needs_the_strategy_live_unheld_and_allowing_the_mode() {
    for mode in [CopyMode::Copy, CopyMode::Fade] {
        let a = CopyMandateArgs { mode, ..args(1) };
        check_strategy(&live(), &a).unwrap();
        for state in [StrategyState::Paused, StrategyState::WindingDown] {
            for held in [false, true] {
                assert_eq!(
                    code(check_strategy(&strategy(state, held, true, true), &a)),
                    9013
                );
            }
        }
        assert_eq!(
            code(check_strategy(
                &strategy(StrategyState::Live, true, true, true),
                &a
            )),
            9013,
            "held by the config authority"
        );
    }
    let copy_only = strategy(StrategyState::Live, false, true, false);
    let fade_only = strategy(StrategyState::Live, false, false, true);
    let neither = strategy(StrategyState::Live, false, false, false);
    let copy = args(1);
    let fade = CopyMandateArgs {
        mode: CopyMode::Fade,
        ..args(1)
    };
    check_strategy(&copy_only, &copy).unwrap();
    check_strategy(&fade_only, &fade).unwrap();
    assert_eq!(code(check_strategy(&copy_only, &fade)), 9014);
    assert_eq!(code(check_strategy(&fade_only, &copy)), 9014);
    assert_eq!(code(check_strategy(&neither, &copy)), 9014);
    assert_eq!(code(check_strategy(&neither, &fade)), 9014);
    // A strategy that is not live refuses before the mode is looked at.
    assert_eq!(
        code(check_strategy(
            &strategy(StrategyState::Paused, false, false, false),
            &copy
        )),
        9013
    );
}

#[test]
fn a_new_subscription_names_the_eligibility_version_in_force() {
    for version in [0, 2, u32::MAX] {
        let a = CopyMandateArgs {
            strategy_version: version,
            ..args(1)
        };
        assert_eq!(code(check_strategy(&live(), &a)), 9015, "{version}");
    }
    let mut s = live();
    s.eligibility_version = 7;
    let a = CopyMandateArgs {
        strategy_version: 7,
        ..args(1)
    };
    check_strategy(&s, &a).unwrap();
}

/// Every strategy shape that takes no entries in the mandate's mode (Copy),
/// with the error a refused replacement gets.
fn closed_shapes() -> Vec<(Strategy, u32)> {
    let mut shapes = vec![(strategy(StrategyState::Live, false, false, true), 9014)];
    for state in [StrategyState::Paused, StrategyState::WindingDown] {
        for held in [false, true] {
            shapes.push((strategy(state, held, true, true), 9013));
        }
    }
    shapes.push((strategy(StrategyState::Live, true, true, true), 9013));
    shapes
}

#[test]
fn widening_is_any_more_entry_exposure_and_nothing_else() {
    let m = stored(&args(1));
    let same = args(2);
    assert!(!widens_entries(&m, &same));
    let mut extra = same.markets;
    extra[3] |= 1;
    let mut fewer = same.markets;
    fewer[0] &= !1;
    let wider: [(&str, CopyMandateArgs); 6] = [
        (
            "mode",
            CopyMandateArgs {
                mode: CopyMode::Fade,
                ..same.clone()
            },
        ),
        (
            "market",
            CopyMandateArgs {
                markets: extra,
                ..same.clone()
            },
        ),
        (
            "budget",
            CopyMandateArgs {
                budget: m.budget + 1,
                ..same.clone()
            },
        ),
        (
            "position limit",
            CopyMandateArgs {
                max_position_notional: m.max_position_notional + 1,
                ..same.clone()
            },
        ),
        (
            "entry tolerance",
            CopyMandateArgs {
                entry_tolerance_bps: m.entry_tolerance_bps + 1,
                ..same.clone()
            },
        ),
        (
            "expiry",
            CopyMandateArgs {
                expiry_ts: m.expiry_ts + 1,
                ..same.clone()
            },
        ),
    ];
    for (label, a) in &wider {
        assert!(widens_entries(&m, a), "{label}");
    }
    let narrower: [(&str, CopyMandateArgs); 8] = [
        (
            "market removed",
            CopyMandateArgs {
                markets: fewer,
                ..same.clone()
            },
        ),
        (
            "budget",
            CopyMandateArgs {
                budget: m.budget - 1,
                ..same.clone()
            },
        ),
        (
            "position limit",
            CopyMandateArgs {
                max_position_notional: m.max_position_notional - 1,
                ..same.clone()
            },
        ),
        (
            "entry tolerance",
            CopyMandateArgs {
                entry_tolerance_bps: m.entry_tolerance_bps - 1,
                ..same.clone()
            },
        ),
        (
            "expiry",
            CopyMandateArgs {
                expiry_ts: m.expiry_ts - 1,
                ..same.clone()
            },
        ),
        (
            "exit tolerance up",
            CopyMandateArgs {
                exit_tolerance_bps: 10_000,
                ..same.clone()
            },
        ),
        (
            "exit tolerance down",
            CopyMandateArgs {
                exit_tolerance_bps: 0,
                ..same.clone()
            },
        ),
        (
            "termination",
            CopyMandateArgs {
                termination: CopyTermination::Close,
                ..same.clone()
            },
        ),
    ];
    for (label, a) in &narrower {
        assert!(!widens_entries(&m, a), "{label}");
    }
}

#[test]
fn a_running_subscription_is_narrowed_in_every_state_but_widened_only_while_entries_are_taken() {
    let running = stored(&args(1));
    let narrow = CopyMandateArgs {
        entry_tolerance_bps: 10,
        exit_tolerance_bps: 500,
        termination: CopyTermination::Close,
        ..args(2)
    };
    let mut extra = narrow.markets;
    extra[1] |= 1;
    let wide = CopyMandateArgs {
        markets: extra,
        expiry_ts: running.expiry_ts + 1,
        ..args(2)
    };
    check_replace_strategy(&live(), &running, &narrow, NOW).unwrap();
    check_replace_strategy(&live(), &running, &wide, NOW).unwrap();
    for (s, refusal) in closed_shapes() {
        check_replace_strategy(&s, &running, &narrow, NOW).unwrap();
        assert_eq!(
            code(check_replace_strategy(&s, &running, &wide, NOW)),
            refusal
        );
    }
    // It keeps the eligibility version it started under, even if another is in force.
    let mut s = live();
    s.eligibility_version = 2;
    check_replace_strategy(&s, &running, &narrow, NOW).unwrap();
    let moved = CopyMandateArgs {
        strategy_version: 2,
        ..narrow.clone()
    };
    assert_eq!(
        code(check_replace_strategy(&s, &running, &moved, NOW)),
        9015
    );
    for (s, _) in closed_shapes() {
        assert_eq!(
            code(check_replace_strategy(&s, &running, &moved, NOW)),
            9015
        );
    }
}

#[test]
fn resuming_a_revoked_or_expired_subscription_needs_the_strategy_checks() {
    let revoked = CopyMandate {
        revoked_at_slot: 9,
        version: 2,
        ..stored(&args(1))
    };
    let expired = CopyMandate {
        expiry_ts: NOW,
        ..stored(&args(1))
    };
    for (previous, next) in [(revoked, args(3)), (expired, args(2))] {
        assert!(previous.resumes(&next, NOW));
        check_replace_strategy(&live(), &previous, &next, NOW).unwrap();
        for (s, refusal) in closed_shapes() {
            assert_eq!(
                code(check_replace_strategy(&s, &previous, &next, NOW)),
                refusal
            );
        }
        let mut s = live();
        s.eligibility_version = 2;
        assert_eq!(
            code(check_replace_strategy(&s, &previous, &next, NOW)),
            9015
        );
        let at_two = CopyMandateArgs {
            strategy_version: 2,
            ..next
        };
        check_replace_strategy(&s, &previous, &at_two, NOW).unwrap();
    }
}

/// An expired mandate still mirrors exits, so while the strategy takes no
/// entries it may change its exit terms if it stays expired.
#[test]
fn an_expired_mandate_edits_its_exit_terms_while_it_stays_expired() {
    let expired = CopyMandate {
        expiry_ts: NOW - 10,
        cumulative_pnl: -5,
        ..stored(&args(1))
    };
    let edit = CopyMandateArgs {
        expiry_ts: NOW - 10,
        exit_tolerance_bps: 900,
        termination: CopyTermination::Close,
        ..args(2)
    };
    assert!(!expired.resumes(&edit, NOW));
    replace(&expired, &edit).unwrap();
    for (s, _) in closed_shapes() {
        check_replace_strategy(&s, &expired, &edit, NOW).unwrap();
    }
    check_replace_strategy(&live(), &expired, &edit, NOW).unwrap();
    // It stays expired and keeps its subscription: P&L and attribution.
    let mut m = expired.clone();
    m.replace_terms(&edit, DOMAIN, NOW, SLOT);
    assert!(!m.is_active(NOW));
    assert_eq!(
        (m.cumulative_pnl, m.activation_version, m.exit_tolerance_bps),
        (-5, 1, 900)
    );
    // Moving the expiry later is refused: still in the past by the terms
    // check, in the future (a resume) by the strategy check.
    let later_past = CopyMandateArgs {
        expiry_ts: NOW - 5,
        ..edit.clone()
    };
    assert_eq!(code(replace(&expired, &later_past)), 9008);
    let resumed = CopyMandateArgs {
        expiry_ts: NOW + 60,
        ..edit.clone()
    };
    for (s, refusal) in closed_shapes() {
        assert_eq!(
            code(check_replace_strategy(&s, &expired, &resumed, NOW)),
            refusal
        );
    }
    // A revoked mandate always resumes, so it cannot use this.
    let revoked = CopyMandate {
        revoked_at_slot: 3,
        ..expired.clone()
    };
    assert_eq!(code(replace(&revoked, &edit)), 9008);
    // Nor can a create.
    assert_eq!(
        code(create(&CopyMandateArgs {
            expiry_ts: NOW - 10,
            ..args(1)
        })),
        9008
    );
}

#[test]
fn termination_and_strategy_version_are_terms_set_by_create_and_replace() {
    let mut m = created(&args(1));
    assert_eq!(
        (m.termination, m.strategy_version),
        (CopyTermination::Keep, 1)
    );
    let close = CopyMandateArgs {
        termination: CopyTermination::Close,
        ..args(2)
    };
    m.replace_terms(&close, DOMAIN, NOW, SLOT);
    assert_eq!(m.termination, CopyTermination::Close);
    assert_eq!(
        m.activation_version, 1,
        "a termination change keeps the subscription"
    );
    // Borsh tags are pinned (append-only), and an unknown tag does not decode.
    assert_eq!(CopyTermination::Keep.try_to_vec().unwrap(), [0]);
    assert_eq!(CopyTermination::Close.try_to_vec().unwrap(), [1]);
    assert!(CopyTermination::try_from_slice(&[2]).is_err());
    let mut bytes = args(1).try_to_vec().unwrap();
    // The termination tag sits just before the trailing u32 strategy version.
    let at = bytes.len() - 5;
    assert_eq!(bytes[at], 0);
    bytes[at] = 2;
    assert!(CopyMandateArgs::try_from_slice(&bytes).is_err());
}

/// An edit that keeps an expired mandate expired cannot change mode or
/// budget: only a resume may, and a resume with a new one restarts.
#[test]
fn an_edit_that_stays_expired_keeps_mode_and_budget() {
    let expired = CopyMandate {
        expiry_ts: NOW - 10,
        cumulative_pnl: -800,
        open_notional: 70,
        ..stored(&args(1))
    };
    let stay = CopyMandateArgs {
        expiry_ts: NOW - 10,
        ..args(2)
    };
    for (label, a) in [
        (
            "mode",
            CopyMandateArgs {
                mode: CopyMode::Fade,
                ..stay.clone()
            },
        ),
        (
            "budget up",
            CopyMandateArgs {
                budget: expired.budget + 1,
                ..stay.clone()
            },
        ),
        (
            "budget down",
            CopyMandateArgs {
                budget: expired.budget - 1,
                ..stay.clone()
            },
        ),
    ] {
        assert_eq!(code(replace(&expired, &a)), 9009, "{label}");
    }
    // Exit terms change; then a renewal with a new mode and budget on a live
    // strategy restarts the subscription.
    let edit = CopyMandateArgs {
        exit_tolerance_bps: 900,
        ..stay.clone()
    };
    replace(&expired, &edit).unwrap();
    check_replace_strategy(&live(), &expired, &edit, NOW).unwrap();
    let mut m = expired.clone();
    m.replace_terms(&edit, DOMAIN, NOW, SLOT);
    assert_eq!(
        (m.activation_version, m.cumulative_pnl, m.open_notional),
        (1, -800, 70)
    );
    let renew = CopyMandateArgs {
        mode: CopyMode::Fade,
        budget: 9_000_000_000,
        ..args(3)
    };
    replace(&m, &renew).unwrap();
    check_replace_strategy(&live(), &m, &renew, NOW).unwrap();
    m.replace_terms(&renew, DOMAIN, NOW, SLOT);
    assert!(m.is_active(NOW));
    assert_eq!(
        (
            m.mode,
            m.activation_version,
            m.cumulative_pnl,
            m.open_notional
        ),
        (CopyMode::Fade, 3, 0, 0),
        "a new activation: earlier holdings no longer count"
    );
}

/// The budget-only variant across a strategy pause and resume: a lower budget
/// cannot be slipped in while the mandate stays expired during the pause, and
/// the renewal after the resume restarts.
#[test]
fn a_budget_change_across_a_pause_takes_a_restart() {
    let expired = CopyMandate {
        expiry_ts: NOW - 10,
        cumulative_pnl: -800,
        ..stored(&args(1))
    };
    let lower = CopyMandateArgs {
        expiry_ts: NOW - 10,
        budget: expired.budget - 1,
        ..args(2)
    };
    assert_eq!(code(replace(&expired, &lower)), 9009);
    // During the pause a renewal is refused by the strategy check.
    let renew = CopyMandateArgs {
        budget: expired.budget - 1,
        ..args(2)
    };
    let paused = strategy(StrategyState::Paused, false, true, true);
    replace(&expired, &renew).unwrap();
    assert_eq!(
        code(check_replace_strategy(&paused, &expired, &renew, NOW)),
        9013
    );
    // After the resume it is accepted and restarts.
    check_replace_strategy(&live(), &expired, &renew, NOW).unwrap();
    let mut m = expired.clone();
    m.replace_terms(&renew, DOMAIN, NOW, SLOT);
    assert_eq!(
        (m.budget, m.activation_version, m.cumulative_pnl),
        (expired.budget - 1, 2, 0)
    );
}

fn key(b: u8) -> Pubkey {
    Pubkey::new_from_array([b; 32])
}

fn revoked(a: &CopyMandateArgs) -> CopyMandate {
    CopyMandate {
        revoked_at_slot: SLOT,
        ..stored(a)
    }
}

fn rebind_code(bound: Pubkey, passed: Option<(Pubkey, &CopyMandate)>) -> Option<u32> {
    check_rebind(bound, passed).err().map(|e| match e {
        anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
        other => panic!("unexpected error: {other:?}"),
    })
}

/// The binding a new subscription may take: a free account with no mandate
/// passed, or the bound mandate itself once revoked. An expired but unrevoked
/// mandate still owns the account.
#[test]
fn rebind_needs_a_free_account_or_the_revoked_bound_mandate() {
    let active = stored(&args(1));
    let expired = CopyMandate {
        expiry_ts: NOW - 1,
        ..stored(&args(1))
    };
    let stopped = revoked(&args(1));
    let free = Pubkey::default();
    // First follow (or after a release).
    assert_eq!(rebind_code(free, None), None);
    assert_eq!(rebind_code(free, Some((key(7), &stopped))), Some(9000));
    // Bound: the bound mandate must be passed, at its address, and revoked.
    assert_eq!(rebind_code(key(7), Some((key(7), &stopped))), None);
    assert_eq!(rebind_code(key(7), None), Some(9000));
    assert_eq!(rebind_code(key(7), Some((key(8), &stopped))), Some(9000));
    assert_eq!(rebind_code(key(7), Some((key(7), &active))), Some(9017));
    assert_eq!(rebind_code(key(7), Some((key(7), &expired))), Some(9017));
}

/// A replacement against the account's binding: not resuming (must already be
/// the binding), resuming the bound mandate (kept), resuming onto another
/// binding (rebind) and resuming onto a free account (rebind).
#[test]
fn replace_binding_resume_cases() {
    let me = key(7);
    let other = key(8);
    let free = Pubkey::default();
    // Already the binding: kept, resuming or not, with no flat check.
    assert_eq!(
        replace_binding(false, me, me).unwrap(),
        ReplaceBinding::Keep
    );
    assert_eq!(replace_binding(true, me, me).unwrap(), ReplaceBinding::Keep);
    // Resuming onto another binding or a free account rebinds.
    assert_eq!(
        replace_binding(true, other, me).unwrap(),
        ReplaceBinding::Rebind
    );
    assert_eq!(
        replace_binding(true, free, me).unwrap(),
        ReplaceBinding::Rebind
    );
    // Not resuming and not the binding: refused.
    for bound in [other, free] {
        assert_eq!(code(replace_binding(false, bound, me).map(|_| ())), 9017);
    }
}

/// Release needs the mandate ended: revoked, or past its expiry (the expiry
/// instant itself counts as ended, as `is_active` treats it).
#[test]
fn ended_mandate_table() {
    let base = stored(&args(1));
    let cases = [
        (0, NOW + 1, false),
        (0, NOW, true),
        (0, NOW - 1, true),
        (SLOT, NOW + 1, true),
        (SLOT, NOW - 1, true),
    ];
    for (revoked_at_slot, expiry_ts, ended) in cases {
        let m = CopyMandate {
            revoked_at_slot,
            expiry_ts,
            ..base.clone()
        };
        assert_eq!(
            mandate_ended(&m, NOW),
            ended,
            "{revoked_at_slot}/{expiry_ts}"
        );
    }
}

fn entry(quantity: i128) -> crate::clearing_core::PositionEntry {
    crate::clearing_core::PositionEntry {
        market: key(9),
        quantity,
        basis_numerator: 0,
        funding_index: 0,
    }
}

fn flat_code(
    version: u8,
    composite: bool,
    count: u8,
    positions: &[crate::clearing_core::PositionEntry],
) -> Option<u32> {
    check_flat_positions(version, composite, count, positions)
        .err()
        .map(|e| match e {
            anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
            other => panic!("unexpected error: {other:?}"),
        })
}

/// The flat scan: every recorded position exactly zero, cross or isolated
/// (one array), dust included; version 3 only for release.
#[test]
fn flat_scan_table() {
    let none = [entry(0); 8];
    let mut long = none;
    long[2] = entry(5_000_000);
    let mut short = none;
    short[7] = entry(-1);
    let mut dust = none;
    dust[0] = entry(1);
    // Empty and all-zero portfolios are flat in both versions where allowed.
    for (version, composite) in [(2, false), (2, true), (3, true)] {
        assert_eq!(flat_code(version, composite, 0, &none), None);
        assert_eq!(flat_code(version, composite, 8, &none), None);
        assert_eq!(flat_code(version, composite, 3, &long), Some(9018));
        assert_eq!(flat_code(version, composite, 8, &short), Some(9018));
        assert_eq!(flat_code(version, composite, 1, &dust), Some(9018));
    }
    // Entries past `position_count` are not positions.
    assert_eq!(flat_code(2, false, 2, &long), None);
    // Following needs version 2, whatever is held.
    assert_eq!(flat_code(3, false, 0, &none), Some(9019));
    assert_eq!(flat_code(3, false, 3, &long), Some(9019));
    // Unknown versions and a count above the array are binding errors
    // (ClearingError::Binding).
    let binding = u32::from(crate::clearing_core::ClearingError::Binding);
    for version in [0, 1, 4] {
        assert_eq!(flat_code(version, true, 0, &none), Some(binding));
    }
    assert_eq!(flat_code(2, true, 9, &none), Some(binding));
}

/// The follower flat check (`require_flat`) reads the pool's epoch from the
/// pool account itself. That is sound only while a root has exactly one
/// cash pool: `initialize_cash_pool` must stay the only path that
/// creates a `CashPool` or the `["vault", mint]` ledger (whose seeds have
/// no epoch, so it exists once per mint), and neither may ever be closed. A
/// second creation path or a close would let a client pass another epoch's
/// empty portfolio as proof of flatness.
#[test]
fn one_cash_pool_per_root_is_kept() {
    const POOL_SEED: [&str; 2] = ["CASH_POOL_SEED", "b\"cash_pool\""];
    const VAULT_SEED: [&str; 2] = ["VAULT_LEDGER_SEED", "b\"vault\","];
    let mut dirs = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
    let (mut scanned, mut pool_inits, mut vault_inits) = (0, Vec::new(), Vec::new());
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "tests" {
                    dirs.push(path);
                }
                continue;
            }
            if !name.ends_with(".rs") || name.ends_with("_tests.rs") || name == "tests.rs" {
                continue;
            }
            scanned += 1;
            let text = std::fs::read_to_string(&path).unwrap();
            let shown = path.display().to_string();
            // Every `#[account(..)]` block with the field it constrains.
            let mut rest = text.as_str();
            while let Some(at) = rest.find("#[account(") {
                let block_start = &rest[at..];
                let mut depth = 0usize;
                let mut end = 0;
                for (i, c) in block_start.char_indices() {
                    match c {
                        '(' => depth += 1,
                        ')' => {
                            depth -= 1;
                            if depth == 0 {
                                end = i;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                let block = &block_start[..end];
                let after = &block_start[end..];
                let field = after
                    .lines()
                    .find(|l| l.trim_start().starts_with("pub "))
                    .unwrap_or_default();
                let creates = block.contains("init");
                if creates
                    && (POOL_SEED.iter().any(|s| block.contains(s))
                        || block.contains("CashPool::LEN"))
                {
                    pool_inits.push(shown.clone());
                }
                if creates
                    && (VAULT_SEED.iter().any(|s| block.contains(s))
                        || block.contains("VaultLedger::LEN"))
                {
                    vault_inits.push(shown.clone());
                }
                if block.contains("close") {
                    assert!(
                        !field.contains("CashPool>") && !field.contains("VaultLedger>"),
                        "a cash pool or vault ledger is closed in {shown}: {field}"
                    );
                }
                rest = &block_start[end..];
            }
            for closing in ["pool.close(", "vault_ledger.close(", "ledger.close("] {
                assert!(!text.contains(closing), "{closing} in {shown}");
            }
            // No hand-made creation of either account: the signer seeds of a
            // manual create sit just before the call, so the 15 lines before
            // each one must not name a pool or vault seed.
            let lines: Vec<&str> = text.lines().collect();
            for (i, line) in lines.iter().enumerate() {
                if ["create_account(", "allocate(", "assign(", "create_pda("]
                    .iter()
                    .any(|m| line.contains(m))
                {
                    let window = lines[i.saturating_sub(15)..=i].join("\n");
                    assert!(
                        !POOL_SEED.iter().any(|s| window.contains(s))
                            && !VAULT_SEED.iter().any(|s| window.contains(s)),
                        "manual creation next to a pool or vault seed in {shown}:{}",
                        i + 1
                    );
                }
            }
        }
    }
    assert!(scanned > 100, "scanned only {scanned} source files");
    for inits in [&pool_inits, &vault_inits] {
        assert_eq!(inits.len(), 1, "{inits:?}");
        assert!(
            inits[0].ends_with("instructions/admin/initialize_cash_pool.rs"),
            "{inits:?}"
        );
    }
}
