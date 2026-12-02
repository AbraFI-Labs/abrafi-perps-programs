//! Actual generated-entry GOVERNANCE controls. No copied authorization predicate.
//! Every success-capable case first proves a Config positive with K set, and then
//! checks K/random/Treasury/unsigned refusal on a fresh valid synthetic genesis.
//! A debt-domain (3) root is refused by every control's domain guard.
use super::*;
use crate::instructions::admin::clearing_funding_debt_domain_controls_tests::protocol_config_info;

fn successor() -> Pubkey {
    // Public deterministic test identity, not a signing key.
    Pubkey::new_from_array([91; 32])
}

#[derive(Clone, Copy)]
enum Governance {
    FundingPauses,
    FundingRootPaused,
    ConfigAuthority,
}

impl Governance {
    fn name(self) -> &'static str {
        match self {
            Self::FundingPauses => "set_funding_pauses",
            Self::FundingRootPaused => "set_funding_root_paused",
            Self::ConfigAuthority => "set_config_authority",
        }
    }

    fn domains(self) -> &'static [u8] {
        match self {
            Self::FundingPauses | Self::FundingRootPaused | Self::ConfigAuthority => &[2],
        }
    }

    fn accounts(self, f: &Genesis, actor: Pubkey) -> Vec<AccountInfo<'static>> {
        match self {
            // The proposal goes to the root's ProtocolConfig; the root is read only.
            Self::ConfigAuthority => vec![
                f.root.clone(),
                protocol_config_info(&f.root, Pubkey::default()),
                signed(actor),
            ],
            _ => vec![wr(&f.root), signed(actor)],
        }
    }

    fn payload(self, f: &Genesis) -> Vec<u8> {
        match self {
            Self::FundingPauses => bytes((true, true)),
            Self::FundingRootPaused => bytes(true),
            Self::ConfigAuthority => bytes((successor(), f.config)),
        }
    }

    fn changes(self, f: &Genesis) -> Vec<(Pubkey, Vec<u8>)> {
        if let Self::ConfigAuthority = self {
            // Only the pending key changes; `accept_config_authority` rotates the root.
            let config = protocol_config_info(&f.root, Pubkey::default());
            let data = patched::<crate::state::config::ProtocolConfig>(&config, |c| {
                c.pending_authority = successor()
            });
            return vec![(config.key(), data)];
        }
        let data = patched::<VegaState>(&f.root, |v| match self {
            Self::FundingPauses => {
                v.paused = true;
                v.global_pause = true;
            }
            Self::FundingRootPaused => v.paused = true,
            Self::ConfigAuthority => unreachable!(),
        });
        vec![(f.root.key(), data)]
    }
}

fn governance_case(op: Governance) {
    let _clock = clock(NOW);
    for &domain in op.domains() {
        let control = Genesis::new(domain, true, 50);
        if let Governance::ConfigAuthority = op {
            // The proposal writes only the ProtocolConfig, which is outside the
            // genesis set: the whole genesis stays byte-identical.
            let a = op.accounts(&control, control.config);
            let all_before = fixtures::envelope(&control.all());
            assert_eq!(entry(op.name(), &a, &op.payload(&control)), Ok(()));
            assert_eq!(fixtures::envelope(&control.all()), all_before);
            let [(key, data)] = &op.changes(&control)[..] else {
                panic!("one change")
            };
            assert_eq!(
                (a[1].key(), a[1].try_borrow_data().unwrap().to_vec()),
                (*key, data.clone())
            );
        } else {
            succeeds(
                &control,
                op.name(),
                &op.accounts(&control, control.config),
                &op.payload(&control),
                &op.changes(&control),
            );
        }
        let f = Genesis::new(domain, true, 50);
        for actor in [f.keeper, Pubkey::new_unique(), f.treasury] {
            refuses(
                &f,
                op.name(),
                &op.accounts(&f, actor),
                &op.payload(&f),
                unauthorized(),
            );
        }
        let mut a = op.accounts(&f, f.config);
        let at = a.len() - 1;
        a[at].is_signer = false;
        refuses(&f, op.name(), &a, &op.payload(&f), unsigned());
    }
}

#[test]
fn governance_funding_pauses() {
    governance_case(Governance::FundingPauses);
}

#[test]
fn governance_funding_root_paused() {
    governance_case(Governance::FundingRootPaused);
}

#[test]
fn governance_config_authority_domain2() {
    governance_case(Governance::ConfigAuthority);
}

#[test]
fn governance_pauses_unpause_remains_config() {
    let _clock = clock(NOW);
    // The legacy domain-0/1 `set_paused` was removed; the pooled pauses remain.
    let op = Governance::FundingPauses;
    let f = Genesis::new(2, true, 50);
    let a = op.accounts(&f, f.config);
    succeeds(&f, op.name(), &a, &op.payload(&f), &op.changes(&f));
    let payload = bytes((false, false));
    refuses(
        &f,
        op.name(),
        &op.accounts(&f, f.keeper),
        &payload,
        unauthorized(),
    );
    // Lifting the global pause records when (the lot curves restart).
    let expected = patched::<VegaState>(&f.root, |v| {
        v.paused = false;
        v.global_pause = false;
        v.global_unpaused_ts = NOW;
    });
    succeeds(&f, op.name(), &a, &payload, &[(f.root.key(), expected)]);
}

#[test]
fn governance_refuses_a_debt_domain_root() {
    // Domain 3, which no instruction creates, is refused by every control's
    // first guard, before any authority check.
    let version: ProgramError =
        anchor_lang::error::Error::from(crate::accounting_version::AccountingVersionError::Version)
            .into();
    for op in [
        Governance::FundingPauses,
        Governance::FundingRootPaused,
        Governance::ConfigAuthority,
    ] {
        let f = Genesis::new(3, true, 50);
        refuses(
            &f,
            op.name(),
            &op.accounts(&f, f.config),
            &op.payload(&f),
            version.clone(),
        );
    }
}

/// `propose_role(Adl, key)` signed by `authority`, then `accept_role(Adl)`
/// signed by `key`, through the generated entry on the same ProtocolConfig.
fn rotate_adl(
    f: &Genesis,
    config: &AccountInfo<'static>,
    authority: Pubkey,
    key: Pubkey,
) -> anchor_lang::solana_program::entrypoint::ProgramResult {
    use crate::state::config::Role;
    entry(
        "propose_role",
        &[f.root.clone(), config.clone(), signed(authority)],
        &bytes((Role::Adl, key)),
    )?;
    entry(
        "accept_role",
        &[wr(&f.root), config.clone(), signed(key)],
        &bytes(Role::Adl),
    )
}

#[test]
fn governance_rotation_to_keeper_then_successor_uses_real_interval_entry() {
    let _clock = clock(83);
    // The ADL role moves in two steps (the config authority proposes, the
    // new key accepts) and the funding-interval publisher follows it. There
    // is no fallback: before the first accept, the config authority is
    // refused too. The config and settler keys are refused as ADL keys (the
    // roles stay separate).
    let op = Publisher::FundingInterval;
    let f = op.genesis(2, false);
    let config = protocol_config_info(&f.root, Pubkey::default());
    let settler = crate::state::config::ProtocolConfig::try_deserialize(
        &mut &config.try_borrow_data().unwrap()[..],
    )
    .unwrap()
    .settler;
    refuses(
        &f,
        op.name(),
        &op.accounts(&f, f.config),
        &op.payload(),
        unauthorized(),
    );
    let conflict: ProgramError =
        anchor_lang::error::Error::from(crate::errors::SettlementError::AuthorityRoleConflict)
            .into();
    assert_eq!(
        rotate_adl(&f, &config, f.config, f.config),
        Err(conflict.clone())
    );
    assert_eq!(rotate_adl(&f, &config, f.config, settler), Err(conflict));
    // Only the config authority proposes.
    assert_eq!(
        rotate_adl(&f, &config, f.keeper, f.keeper),
        Err(unauthorized())
    );
    assert_eq!(read::<VegaState>(&f.root).adl_authority, Pubkey::default());
    rotate_adl(&f, &config, f.config, f.keeper).unwrap();
    assert_eq!(read::<VegaState>(&f.root).adl_authority, f.keeper);
    refuses(
        &f,
        op.name(),
        &op.accounts(&f, f.config),
        &op.payload(),
        unauthorized(),
    );
    succeeds(
        &f,
        op.name(),
        &op.accounts(&f, f.keeper),
        &op.payload(),
        &op.changes(&f),
    );
    rotate_adl(&f, &config, f.config, successor()).unwrap();
    assert_eq!(read::<VegaState>(&f.root).adl_authority, successor());
    // The replaced keeper is refused before any interval check.
    refuses(
        &f,
        op.name(),
        &op.accounts(&f, f.keeper),
        &op.payload(),
        unauthorized(),
    );
    // The successor publishes a market's first interval.
    let g = op.genesis(2, false);
    let config = protocol_config_info(&g.root, Pubkey::default());
    rotate_adl(&g, &config, g.config, successor()).unwrap();
    succeeds(
        &g,
        op.name(),
        &op.accounts(&g, successor()),
        &op.payload(),
        &op.changes(&g),
    );
}
