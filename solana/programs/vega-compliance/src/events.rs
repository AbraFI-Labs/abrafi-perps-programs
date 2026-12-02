//! Events for indexing and the admin's drift check. Account state is
//! authoritative.

use anchor_lang::prelude::*;

#[event]
pub struct RegistryInitialized {
    pub admin: Pubkey,
    pub compliance_authority: Pubkey,
    pub guardian: Pubkey,
}

/// `proposed == Pubkey::default()` cancels a pending proposal.
#[event]
pub struct RegistryAdminProposed {
    pub current: Pubkey,
    pub proposed: Pubkey,
}

/// `dropped_compliance_nominee` and `dropped_guardian_nominee` are the
/// outgoing admin's nominations voided by the rotation (`Pubkey::default()`
/// if none).
#[event]
pub struct RegistryAdminRotated {
    pub old_admin: Pubkey,
    pub new_admin: Pubkey,
    pub dropped_compliance_nominee: Pubkey,
    pub dropped_guardian_nominee: Pubkey,
}

/// `proposed == Pubkey::default()` cancels a pending proposal.
#[event]
pub struct ComplianceAuthorityProposed {
    pub current: Pubkey,
    pub proposed: Pubkey,
}

#[event]
pub struct ComplianceAuthorityRotated {
    pub old_authority: Pubkey,
    pub new_authority: Pubkey,
}

/// The guardian removed the compliance authority (`revoked_authority`,
/// `Pubkey::default()` if it was already empty) and its pending nominee
/// (`dropped_nominee`). Nobody can write until the admin installs a new key.
#[event]
pub struct ComplianceAuthorityRevoked {
    pub guardian: Pubkey,
    pub revoked_authority: Pubkey,
    pub dropped_nominee: Pubkey,
}

/// `proposed == Pubkey::default()` cancels a pending proposal.
#[event]
pub struct GuardianProposed {
    pub current: Pubkey,
    pub proposed: Pubkey,
}

#[event]
pub struct GuardianRotated {
    pub old_guardian: Pubkey,
    pub new_guardian: Pubkey,
}

/// A new record (`previous_case_id == None`) or a replaced case.
#[event]
pub struct RestrictionSet {
    pub wallet: Pubkey,
    pub level: u8,
    pub case_id: [u8; 16],
    pub previous_case_id: Option<[u8; 16]>,
    pub authority: Pubkey,
    pub slot: u64,
}

#[event]
pub struct RestrictionCleared {
    pub wallet: Pubkey,
    pub level: u8,
    pub case_id: [u8; 16],
    pub authority: Pubkey,
    pub rent_receiver: Pubkey,
    pub slot: u64,
}
