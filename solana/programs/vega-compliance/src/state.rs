//! Account layouts. Borsh-packed: the 8-byte discriminator, `version`, then
//! the fields in the order below. Readers (Vega) read `Restriction` at the
//! fixed offsets of `vega-compliance-reader`; `state/tests.rs` pins this
//! struct to them, so a field change is a new version, never an in-place edit.
//! Array lengths are literals so the IDL build resolves them; the tests pin
//! them to the crate's `CASE_ID_LEN` and `RESERVED_LEN`.

use anchor_lang::prelude::*;
use vega_compliance_reader::RESTRICTION_LEN;

/// Global config, seeds `["registry_config"]`. One per program; never closed.
#[account]
#[derive(InitSpace, Debug, PartialEq, Eq)]
pub struct RegistryConfig {
    /// Layout version; 1.
    pub version: u8,
    /// Rotates itself, the compliance authority and the guardian. Meant to
    /// be a timelocked Squads multisig; the program cannot see the timelock.
    pub admin: Pubkey,
    /// Nominee of a two-step admin rotation; `Pubkey::default()` = none.
    pub pending_admin: Pubkey,
    /// The only key that sets or clears restrictions (the admin backend's
    /// signer). `Pubkey::default()` after the guardian revokes it: nobody
    /// writes until the admin's rotation installs a new key.
    pub compliance_authority: Pubkey,
    /// Nominee of a two-step compliance-authority rotation;
    /// `Pubkey::default()` = none. Voided when the admin rotates, so an
    /// outgoing admin's nomination cannot be accepted later.
    pub pending_compliance_authority: Pubkey,
    /// Canonical bump of this PDA.
    pub bump: u8,
    /// Removes the compliance authority in one step during an incident
    /// (`revoke_compliance_authority`) and can do nothing else. Held apart
    /// from the admin backend (a cold key or its own Squads).
    pub guardian: Pubkey,
    /// Nominee of a two-step guardian rotation; `Pubkey::default()` = none.
    /// Voided when the admin rotates.
    pub pending_guardian: Pubkey,
}

/// The three roles of the config. A key may hold, or be nominated for, one
/// of them only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Admin,
    ComplianceAuthority,
    Guardian,
}

impl RegistryConfig {
    /// discriminator + version + admin + pending_admin + compliance_authority
    /// + pending_compliance_authority + bump + guardian + pending_guardian.
    pub const LEN: usize = 8 + 1 + 32 + 32 + 32 + 32 + 1 + 32 + 32;

    /// Whether `key` holds or is nominated for a role other than `role`.
    /// An empty slot (`Pubkey::default()`) is no key and never conflicts.
    pub fn conflicts(&self, key: &Pubkey, role: Role) -> bool {
        let others: [Pubkey; 4] = match role {
            Role::Admin => [
                self.compliance_authority,
                self.pending_compliance_authority,
                self.guardian,
                self.pending_guardian,
            ],
            Role::ComplianceAuthority => [
                self.admin,
                self.pending_admin,
                self.guardian,
                self.pending_guardian,
            ],
            Role::Guardian => [
                self.admin,
                self.pending_admin,
                self.compliance_authority,
                self.pending_compliance_authority,
            ],
        };
        *key != Pubkey::default() && others.contains(key)
    }
}

/// One restricted wallet, seeds `["restriction", wallet]`. No account means
/// no restriction: `clear_restriction` closes it.
#[account]
#[derive(InitSpace, Debug, PartialEq, Eq)]
pub struct Restriction {
    /// Layout version; 1.
    pub version: u8,
    /// The restricted wallet (also the seed).
    pub wallet: Pubkey,
    /// The reader's `LEVEL_FREEZE` (1) is the only value written today; never 0.
    pub level: u8,
    /// Opaque case reference from the admin (16 bytes, never all zeros, never
    /// personal data: the account is public).
    pub case_id: [u8; 16],
    /// Compliance authority that wrote the current case.
    pub set_by: Pubkey,
    pub set_slot: u64,
    /// Cluster unix time of the write.
    pub set_ts: i64,
    /// Canonical bump of this PDA.
    pub bump: u8,
    /// Zero; room for later fields under a new version.
    pub reserved: [u8; 32],
}

impl Restriction {
    pub const LEN: usize = RESTRICTION_LEN;
}

#[cfg(test)]
mod tests;
