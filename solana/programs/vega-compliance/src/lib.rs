//! vega-compliance: one record per restricted wallet at
//! `["restriction", wallet]`, holding the restriction level (FREEZE only
//! for now) and an opaque case ID. Only the compliance authority sets or
//! clears a record; clearing closes it, so "no record" means "not
//! restricted". Other programs (Vega) read the records as raw bytes through
//! `vega-compliance-reader`, without a CPI. There is no pause: the
//! compliance authority must be able to act during an incident.
//! Entry points only; logic lives in `instructions/`.

use anchor_lang::prelude::*;

pub mod constants;
pub mod errors;
pub mod events;
pub mod instructions;
pub mod state;

use instructions::*;

include!(concat!(env!("OUT_DIR"), "/declare_id.rs"));

#[program]
pub mod vega_compliance {
    use super::*;

    /// Creates the config with the admin, the compliance authority and the
    /// guardian: three different keys. Signed by the program upgrade
    /// authority.
    pub fn initialize_registry(
        ctx: Context<InitializeRegistry>,
        admin: Pubkey,
        compliance_authority: Pubkey,
        guardian: Pubkey,
    ) -> Result<()> {
        initialize_registry_handler(ctx, admin, compliance_authority, guardian)
    }

    /// The admin proposes a new admin; the default key cancels.
    pub fn propose_registry_admin(
        ctx: Context<ProposeRegistryAdmin>,
        new_admin: Pubkey,
    ) -> Result<()> {
        propose_registry_admin_handler(ctx, new_admin)
    }

    /// The proposed admin accepts.
    pub fn accept_registry_admin(ctx: Context<AcceptRegistryAdmin>) -> Result<()> {
        accept_registry_admin_handler(ctx)
    }

    /// The admin proposes a new compliance authority; the default key cancels.
    pub fn propose_compliance_authority(
        ctx: Context<ProposeComplianceAuthority>,
        new_authority: Pubkey,
    ) -> Result<()> {
        propose_compliance_authority_handler(ctx, new_authority)
    }

    /// The proposed compliance authority accepts.
    pub fn accept_compliance_authority(ctx: Context<AcceptComplianceAuthority>) -> Result<()> {
        accept_compliance_authority_handler(ctx)
    }

    /// The admin proposes a new guardian; the default key cancels.
    pub fn propose_guardian(ctx: Context<ProposeGuardian>, new_guardian: Pubkey) -> Result<()> {
        propose_guardian_handler(ctx, new_guardian)
    }

    /// The proposed guardian accepts.
    pub fn accept_guardian(ctx: Context<AcceptGuardian>) -> Result<()> {
        accept_guardian_handler(ctx)
    }

    /// The guardian removes the compliance authority and its nominee in one
    /// step; nobody sets or clears until the admin installs a new key.
    pub fn revoke_compliance_authority(ctx: Context<RevokeComplianceAuthority>) -> Result<()> {
        revoke_compliance_authority_handler(ctx)
    }

    /// The compliance authority restricts `wallet` (level FREEZE) under
    /// `case_id`, creating or updating its record. With
    /// `expected_previous`, the record must hold that case (compare-and-set).
    pub fn set_restriction(
        ctx: Context<SetRestriction>,
        wallet: Pubkey,
        level: u8,
        case_id: [u8; 16],
        expected_previous: Option<[u8; 16]>,
    ) -> Result<()> {
        set_restriction_handler(ctx, wallet, level, case_id, expected_previous)
    }

    /// The compliance authority lifts `wallet`'s restriction under
    /// `expected_case_id`, closing its record and sending the rent to
    /// `rent_receiver`.
    pub fn clear_restriction(
        ctx: Context<ClearRestriction>,
        wallet: Pubkey,
        expected_case_id: [u8; 16],
    ) -> Result<()> {
        clear_restriction_handler(ctx, wallet, expected_case_id)
    }
}
