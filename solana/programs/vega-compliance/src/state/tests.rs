use super::*;
use crate::constants::{REGISTRY_CONFIG_SEED, RESTRICTION_SEED};
use anchor_lang::{AccountSerialize, Discriminator};
use vega_compliance_reader::{
    offsets, read_restriction, AccountView, Level, Status, RESTRICTION_DISCRIMINATOR,
    SYSTEM_PROGRAM_ID,
};

#[test]
fn account_sizes_are_pinned() {
    assert_eq!(RegistryConfig::LEN, 202);
    assert_eq!(RegistryConfig::LEN, 8 + RegistryConfig::INIT_SPACE);
    assert_eq!(Restriction::LEN, 139);
    assert_eq!(Restriction::LEN, 8 + Restriction::INIT_SPACE);
}

#[test]
fn array_lengths_match_the_reader_crate() {
    let r = restriction();
    assert_eq!(r.case_id.len(), vega_compliance_reader::CASE_ID_LEN);
    assert_eq!(r.reserved.len(), vega_compliance_reader::RESERVED_LEN);
}

#[test]
fn seeds_are_pinned() {
    assert_eq!(REGISTRY_CONFIG_SEED, b"registry_config");
    assert_eq!(RESTRICTION_SEED, b"restriction");
}

fn restriction() -> Restriction {
    Restriction {
        version: 1,
        wallet: Pubkey::new_unique(),
        level: 1,
        case_id: [0x11; 16],
        set_by: Pubkey::new_unique(),
        set_slot: 0x0102_0304_0506_0708,
        set_ts: -0x0102_0304_0506_0708,
        bump: 253,
        reserved: [0; 32],
    }
}

fn config() -> RegistryConfig {
    RegistryConfig {
        version: 1,
        admin: Pubkey::new_unique(),
        pending_admin: Pubkey::new_unique(),
        compliance_authority: Pubkey::new_unique(),
        pending_compliance_authority: Pubkey::new_unique(),
        bump: 254,
        guardian: Pubkey::new_unique(),
        pending_guardian: Pubkey::new_unique(),
    }
}

#[test]
fn serialized_size_equals_len() {
    let mut buf = Vec::new();
    config().try_serialize(&mut buf).unwrap();
    assert_eq!(buf.len(), RegistryConfig::LEN);
    let mut buf = Vec::new();
    restriction().try_serialize(&mut buf).unwrap();
    assert_eq!(buf.len(), Restriction::LEN);
}

#[test]
fn config_offsets_are_pinned() {
    let c = config();
    let mut buf = Vec::new();
    c.try_serialize(&mut buf).unwrap();
    assert_eq!(&buf[..8], RegistryConfig::DISCRIMINATOR);
    assert_eq!(buf[8], 1);
    assert_eq!(&buf[9..41], c.admin.as_ref());
    assert_eq!(&buf[41..73], c.pending_admin.as_ref());
    assert_eq!(&buf[73..105], c.compliance_authority.as_ref());
    assert_eq!(&buf[105..137], c.pending_compliance_authority.as_ref());
    assert_eq!(buf[137], 254);
    assert_eq!(&buf[138..170], c.guardian.as_ref());
    assert_eq!(&buf[170..202], c.pending_guardian.as_ref());
}

#[test]
fn a_key_may_hold_or_be_nominated_for_one_role_only() {
    let c = config();
    for (key, own) in [
        (c.admin, Role::Admin),
        (c.pending_admin, Role::Admin),
        (c.compliance_authority, Role::ComplianceAuthority),
        (c.pending_compliance_authority, Role::ComplianceAuthority),
        (c.guardian, Role::Guardian),
        (c.pending_guardian, Role::Guardian),
    ] {
        for role in [Role::Admin, Role::ComplianceAuthority, Role::Guardian] {
            assert_eq!(c.conflicts(&key, role), role != own, "{key} as {role:?}");
        }
    }
    let fresh = Pubkey::new_unique();
    for role in [Role::Admin, Role::ComplianceAuthority, Role::Guardian] {
        assert!(!c.conflicts(&fresh, role));
    }
    // An empty slot (the default key) never conflicts: a revoked authority
    // or a missing nomination is not a key.
    let empty = RegistryConfig {
        compliance_authority: Pubkey::default(),
        pending_compliance_authority: Pubkey::default(),
        pending_admin: Pubkey::default(),
        pending_guardian: Pubkey::default(),
        ..config()
    };
    assert!(!empty.conflicts(&Pubkey::default(), Role::Admin));
}

/// The Anchor struct and the shared reader agree on every byte.
#[test]
fn restriction_layout_matches_the_reader_crate() {
    assert_eq!(Restriction::DISCRIMINATOR, RESTRICTION_DISCRIMINATOR);
    let r = restriction();
    let mut buf = Vec::new();
    r.try_serialize(&mut buf).unwrap();
    assert_eq!(&buf[..8], RESTRICTION_DISCRIMINATOR);
    assert_eq!(buf[offsets::VERSION], r.version);
    assert_eq!(&buf[offsets::WALLET..offsets::LEVEL], r.wallet.as_ref());
    assert_eq!(buf[offsets::LEVEL], r.level);
    assert_eq!(&buf[offsets::CASE_ID..offsets::SET_BY], &r.case_id);
    assert_eq!(&buf[offsets::SET_BY..offsets::SET_SLOT], r.set_by.as_ref());
    assert_eq!(
        &buf[offsets::SET_SLOT..offsets::SET_TS],
        &r.set_slot.to_le_bytes()
    );
    assert_eq!(
        &buf[offsets::SET_TS..offsets::BUMP],
        &r.set_ts.to_le_bytes()
    );
    assert_eq!(buf[offsets::BUMP], r.bump);
    assert_eq!(&buf[offsets::RESERVED..], &[0u8; 32]);

    // The reader accepts exactly what the program writes.
    let wallet = r.wallet.to_bytes();
    let (pda, _) = Pubkey::find_program_address(&[RESTRICTION_SEED, &wallet], &crate::ID);
    let got = read_restriction(
        AccountView {
            key: &pda.to_bytes(),
            owner: &crate::ID.to_bytes(),
            data: &buf,
        },
        &pda.to_bytes(),
        &wallet,
        &crate::ID.to_bytes(),
    );
    assert_eq!(
        got,
        Ok(Status::Restricted {
            level: Level::Freeze,
            case_id: r.case_id
        })
    );
    assert_eq!(
        anchor_lang::system_program::ID.to_bytes(),
        SYSTEM_PROGRAM_ID
    );
}
