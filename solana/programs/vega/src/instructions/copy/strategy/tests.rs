//! The strategy account layout, the leader's state machine, the entry rule and
//! the role-key refusal, checked without a bank. The SBF behaviour is in
//! `tests/settlement/strategy.rs`.
use super::*;
use crate::instructions::copy::copy_mandate::CopyMode;
use crate::state::copy::Strategy;

fn code<T: std::fmt::Debug>(result: Result<T>) -> u32 {
    match result.expect_err("must reject") {
        anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
        other => panic!("unexpected error: {other:?}"),
    }
}

fn strategy() -> Strategy {
    Strategy {
        version: STRATEGY_VERSION,
        vega_state: Pubkey::new_from_array([1; 32]),
        leader: Pubkey::new_from_array([2; 32]),
        account_index: 0x0304,
        leader_trader_account: Pubkey::new_from_array([3; 32]),
        bump: 254,
        state: StrategyState::Paused,
        authority_paused: true,
        copy_allowed: true,
        fade_allowed: false,
        eligibility_version: 0x0506_0708,
        published_slot: 0x1111_2222_3333_4444,
        updated_slot: 0x5555_6666_7777_8888,
        reserved: [0; STRATEGY_RESERVED],
        runs: Default::default(),
    }
}

/// Indexers filter strategies with `getProgramAccounts` on these offsets.
#[test]
fn layout_length_and_field_offsets_are_pinned() {
    // 196 bytes, then the run table (`state/copy/tests.rs`).
    assert_eq!(Strategy::LEN, 348);
    let s = strategy();
    let mut bytes = Strategy::DISCRIMINATOR.to_vec();
    bytes.extend(s.try_to_vec().unwrap());
    assert_eq!(bytes.len(), Strategy::LEN);
    assert_eq!(bytes[8], STRATEGY_VERSION);
    assert_eq!(&bytes[9..41], &[1; 32]);
    assert_eq!(&bytes[41..73], &[2; 32], "leader at 41");
    assert_eq!(&bytes[73..75], &0x0304u16.to_le_bytes());
    assert_eq!(&bytes[75..107], &[3; 32], "leader trader account at 75");
    assert_eq!(bytes[107], 254);
    assert_eq!(bytes[108], 1, "state at 108 (Paused)");
    assert_eq!(&bytes[109..112], &[1, 1, 0], "hold, copy, fade");
    assert_eq!(&bytes[112..116], &0x0506_0708u32.to_le_bytes());
    assert_eq!(&bytes[116..124], &0x1111_2222_3333_4444u64.to_le_bytes());
    assert_eq!(&bytes[124..132], &0x5555_6666_7777_8888u64.to_le_bytes());
    assert!(bytes[132..].iter().all(|b| *b == 0));
}

#[test]
fn strategy_state_tags_are_pinned() {
    for (state, tag) in [
        (StrategyState::Live, 0u8),
        (StrategyState::Paused, 1),
        (StrategyState::WindingDown, 2),
    ] {
        assert_eq!(state.try_to_vec().unwrap(), [tag]);
    }
    assert!(StrategyState::try_from_slice(&[3]).is_err());
}

#[test]
fn address_is_the_leader_trader_account_under_the_strategy_seed() {
    let trader = Pubkey::new_unique();
    let (key, bump) = Strategy::find_address(&trader);
    assert_eq!(
        Pubkey::create_program_address(&[b"strategy", trader.as_ref(), &[bump]], &crate::ID)
            .unwrap(),
        key
    );
    assert_ne!(Strategy::find_address(&Pubkey::new_unique()).0, key);
}

/// Every (state, action) pair: only Live -> Paused, Paused -> Live and
/// Live/Paused -> WindingDown are allowed.
#[test]
fn leader_transitions_follow_the_table() {
    use LeaderAction::*;
    use StrategyState::*;
    let allowed = [
        (Live, Pause, Paused),
        (Paused, Resume, Live),
        (Live, Unpublish, WindingDown),
        (Paused, Unpublish, WindingDown),
    ];
    for from in [Live, Paused, WindingDown] {
        for action in [Pause, Resume, Unpublish] {
            match allowed.iter().find(|(f, a, _)| *f == from && *a == action) {
                Some((_, _, to)) => assert_eq!(leader_transition(from, action).unwrap(), *to),
                None => assert_eq!(
                    code(leader_transition(from, action)),
                    9601,
                    "{from:?} {action:?}"
                ),
            }
        }
    }
}

/// Entries need Live and no hold; the mode needs its own eligibility flag.
#[test]
fn entries_and_modes_truth_table() {
    for state in [
        StrategyState::Live,
        StrategyState::Paused,
        StrategyState::WindingDown,
    ] {
        for held in [false, true] {
            for (copy, fade) in [(false, false), (true, false), (false, true), (true, true)] {
                let s = Strategy {
                    state,
                    authority_paused: held,
                    copy_allowed: copy,
                    fade_allowed: fade,
                    ..strategy()
                };
                assert_eq!(s.accepts_entries(), state == StrategyState::Live && !held);
                assert_eq!(s.allows(CopyMode::Copy), copy);
                assert_eq!(s.allows(CopyMode::Fade), fade);
            }
        }
    }
}

fn root(authority: Pubkey, adl: Pubkey) -> VegaState {
    let mut root: VegaState =
        AnchorDeserialize::deserialize(&mut &vec![0u8; VegaState::LEN - 8][..]).unwrap();
    root.authority = authority;
    root.adl_authority = adl;
    root
}

fn config(settler: Pubkey) -> ProtocolConfig {
    ProtocolConfig {
        version: crate::state::PROTOCOL_CONFIG_VERSION,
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
    }
}

#[test]
fn protocol_role_keys_cannot_lead() {
    let (authority, settler, adl) = (
        Pubkey::new_unique(),
        Pubkey::new_unique(),
        Pubkey::new_unique(),
    );
    let r = root(authority, adl);
    let c = config(settler);
    for key in [authority, settler, adl] {
        assert_eq!(code(check_leader_role(&key, &r, &c)), 9602);
    }
    check_leader_role(&Pubkey::new_unique(), &r, &c).unwrap();
    // An unset ADL key is the default key, which refuses no real wallet.
    let unset = root(authority, Pubkey::default());
    check_leader_role(&Pubkey::new_unique(), &unset, &c).unwrap();
    // The pause key cannot lead either; unset, it refuses no wallet.
    let pause = Pubkey::new_unique();
    let with_pause = ProtocolConfig {
        pause_authority: pause,
        ..config(settler)
    };
    assert_eq!(code(check_leader_role(&pause, &r, &with_pause)), 9602);
    check_leader_role(&pause, &r, &c).unwrap();
    // Nor can the liquidation key; unset, it refuses no wallet.
    let liquidation = Pubkey::new_unique();
    let with_liquidation = ProtocolConfig {
        liquidation_authority: liquidation,
        ..config(settler)
    };
    assert_eq!(code(check_leader_role(&liquidation, &r, &with_liquidation)), 9602);
    check_leader_role(&liquidation, &r, &c).unwrap();
    // Nor can the compliance attester; unset, it refuses no wallet.
    let attester = Pubkey::new_unique();
    let with_attester = ProtocolConfig {
        compliance_attester: attester,
        ..config(settler)
    };
    assert_eq!(code(check_leader_role(&attester, &r, &with_attester)), 9602);
    check_leader_role(&attester, &r, &c).unwrap();
}

/// Counts writes (`=`, not `==`) of `.field` in `text`.
fn assignments(text: &str, field: &str) -> usize {
    text.match_indices(&format!(".{field}"))
        .filter(|(i, m)| {
            let rest = &text[i + m.len()..];
            let ident = rest
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
            let rest = rest.trim_start();
            !ident && rest.starts_with('=') && !rest.starts_with("==")
        })
        .count()
}

/// Whether `text` names the `Strategy` account type itself (not
/// `StrategyFill` or `PublishStrategy`).
fn names_strategy(text: &str) -> bool {
    let ident = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    text.match_indices("Strategy").any(|(i, m)| {
        !ident(text[..i].chars().next_back()) && !ident(text[i + m.len()..].chars().next())
    })
}

/// The match is textual: a file that names `Strategy` and assigns a field of
/// the same name on any struct counts. When the copy slice starts reading
/// the strategy it will name it too; give it an allow-list entry then if it
/// assigns such a field on another record.
///
/// Only this module writes a strategy's lifecycle, hold or eligibility, and
/// of its handlers only `set_strategy_authority_pause` changes the hold after
/// publishing; the config authority's context has no other writable account
/// and no handler here moves funds. The mandate module only reads a strategy.
#[test]
fn only_the_strategy_instructions_write_a_strategy() {
    const FIELDS: [&str; 5] = [
        "state",
        "authority_paused",
        "copy_allowed",
        "fade_allowed",
        "eligibility_version",
    ];
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut dirs = vec![root];
    let (mut scanned, mut writers) = (0, Vec::new());
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "tests" {
                    dirs.push(path);
                }
            } else if name.ends_with(".rs") && !name.ends_with("_tests.rs") && name != "tests.rs" {
                scanned += 1;
                let text = std::fs::read_to_string(&path).unwrap();
                let writes = FIELDS.iter().map(|f| assignments(&text, f)).sum::<usize>()
                    + text.matches("set_inner(Strategy").count();
                if names_strategy(&text) && writes > 0 {
                    writers.push(path.display().to_string());
                }
            }
        }
    }
    assert!(scanned > 100, "scanned only {scanned} source files");
    assert_eq!(writers.len(), 1, "{writers:?}");
    assert!(
        writers[0].ends_with("instructions/copy/strategy.rs"),
        "{writers:?}"
    );

    let source = include_str!("../strategy.rs");
    let body = |name: &str| {
        let start = source.find(&format!("pub fn {name}(")).unwrap();
        let rest = &source[start..];
        &rest[..rest.find("\n}\n").unwrap()]
    };
    assert_eq!(assignments(source, "authority_paused"), 1);
    assert_eq!(
        assignments(body("set_strategy_authority_pause"), "authority_paused"),
        1
    );
    assert_eq!(
        assignments(body("set_strategy_authority_pause"), "state"),
        0
    );
    for leader_only in ["set_strategy_paused", "unpublish_strategy"] {
        assert!(
            !body(leader_only).contains("authority_paused"),
            "{leader_only}"
        );
    }
    for name in [
        "copy_allowed",
        "fade_allowed",
        "eligibility_version",
        "leader",
    ] {
        assert_eq!(
            assignments(source, name),
            0,
            "{name} is written only at publish"
        );
    }
    let ctx = &source[source
        .find("pub struct SetStrategyAuthorityPause<'info>")
        .unwrap()..];
    let ctx = &ctx[..ctx.find("\n}\n").unwrap()];
    assert_eq!(
        ctx.matches("mut").count(),
        1,
        "only the strategy is writable"
    );
    for absent in ["token", "transfer", "invoke"] {
        assert!(!source.contains(absent), "no funds move: {absent}");
    }
    let mandate = include_str!("../copy_mandate.rs");
    assert_eq!(mandate.matches("Account<'info, Strategy>>").count(), 2);
    for field in FIELDS {
        assert_eq!(assignments(mandate, field), 0, "{field}");
    }
}

/// A bound follower account never leads, even revoked and flat; a released
/// (default) binding passes.
#[test]
fn a_bound_follower_cannot_lead() {
    require_not_follower(&Pubkey::default()).unwrap();
    assert_eq!(
        code(require_not_follower(&Pubkey::new_from_array([7; 32]))),
        9604
    );
}
